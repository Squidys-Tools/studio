//! The Vulkan plumbing under the stage: one device with one graphics queue, and images,
//! buffers and pipelines that free themselves. Work is recorded into one command buffer
//! and `submit` waits for it, so nothing here is ever freed or rewritten while in use.

use crate::stage::StageError;
use ash::vk;
use std::ffi::{CStr, c_void};
use std::sync::Arc;

pub type Result<T> = std::result::Result<T, StageError>;

/// Constant-buffer registers `b0` and `b1`, as `shaders/build.sh` binds them.
pub const UNIFORM_BINDINGS: u32 = 2;
/// Texture register `t0`, the first of `TEXTURE_BINDINGS`.
pub const TEXTURE_BINDING: u32 = 10;
pub const TEXTURE_BINDINGS: u32 = 3;
/// Sampler register `s0`.
pub const SAMPLER_BINDING: u32 = 20;

impl From<vk::Result> for StageError {
    fn from(error: vk::Result) -> Self {
        StageError(format!("Vulkan: {error}"))
    }
}

pub struct Gpu {
    // The loaded library; `instance` and `device` call into it, so it is dropped last.
    _entry: ash::Entry,
    instance: ash::Instance,
    pub device: ash::Device,
    memory: vk::PhysicalDeviceMemoryProperties,
    pub limits: vk::PhysicalDeviceLimits,
    pub anisotropy: bool,
    physical: vk::PhysicalDevice,
    queue: vk::Queue,
    pool: vk::CommandPool,
    commands: vk::CommandBuffer,
    fence: vk::Fence,
    /// The adapter's name, PCI ids and memory, for the log.
    pub adapter: String,
    pub software: bool,
}

/// How good a device type is for rendering; lower is better.
fn rank(kind: vk::PhysicalDeviceType) -> u32 {
    match kind {
        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
        vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
        vk::PhysicalDeviceType::CPU => 3,
        _ => 4,
    }
}

struct Candidate {
    physical: vk::PhysicalDevice,
    props: vk::PhysicalDeviceProperties,
    family: u32,
}

/// The best device that can run the stage: Vulkan 1.3 and a graphics queue. With
/// `software`, only a CPU driver; without, one is the last resort.
fn choose(instance: &ash::Instance, software: bool) -> Result<Candidate> {
    let mut best: Option<Candidate> = None;
    let mut seen = Vec::new();
    for physical in unsafe { instance.enumerate_physical_devices()? } {
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let name = props.device_name_as_c_str().unwrap_or(c"?").to_string_lossy();
        let (major, minor) = (vk::api_version_major(props.api_version), vk::api_version_minor(props.api_version));
        seen.push(format!("{name} (Vulkan {major}.{minor})"));
        if props.api_version < vk::API_VERSION_1_3 || (software && props.device_type != vk::PhysicalDeviceType::CPU) {
            continue;
        }
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let Some(family) = families.iter().position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS)) else {
            continue;
        };
        if best.as_ref().is_none_or(|b| rank(props.device_type) < rank(b.props.device_type)) {
            best = Some(Candidate { physical, props, family: family as u32 });
        }
    }
    let seen = if seen.is_empty() { "none".to_string() } else { seen.join(", ") };
    best.ok_or_else(|| {
        StageError(if software {
            format!("no software Vulkan 1.3 driver (found: {seen}); install Mesa's lavapipe, see README.md")
        } else {
            format!("no graphics adapter with Vulkan 1.3 (found: {seen}); update its driver, or install Mesa's lavapipe, see README.md")
        })
    })
}

struct Opened {
    device: ash::Device,
    chosen: Candidate,
    anisotropy: bool,
    pool: vk::CommandPool,
    commands: vk::CommandBuffer,
    fence: vk::Fence,
}

impl Gpu {
    pub fn new(software: bool) -> Result<Arc<Gpu>> {
        // SAFETY: loading the system's Vulkan loader runs its initialisers, nothing of ours.
        let entry = unsafe { ash::Entry::load() }
            .map_err(|e| StageError(format!("load Vulkan: {e} (is a graphics driver installed?)")))?;
        let app = vk::ApplicationInfo::default().application_name(c"studio").api_version(vk::API_VERSION_1_3);
        let instance = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)? };
        // Everything the device needs, or the instance freed again.
        let made = Gpu::open(&instance, software).inspect_err(|_| unsafe { instance.destroy_instance(None) })?;
        let Opened { device, chosen: Candidate { physical, props, family }, anisotropy, pool, commands, fence } = made;
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };

        let local: u64 = memory.memory_heaps_as_slice()
            .iter()
            .filter(|h| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|h| h.size)
            .sum();
        let adapter = format!(
            "{} (vendor {:04x}, device {:04x}, driver {:x}, {} MiB device memory)",
            props.device_name_as_c_str().unwrap_or(c"unknown").to_string_lossy(),
            props.vendor_id,
            props.device_id,
            props.driver_version,
            local / (1024 * 1024),
        );
        let queue = unsafe { device.get_device_queue(family, 0) };
        Ok(Arc::new(Gpu {
            _entry: entry,
            instance,
            device,
            memory,
            limits: props.limits,
            anisotropy,
            physical,
            queue,
            pool,
            commands,
            fence,
            adapter,
            software: props.device_type == vk::PhysicalDeviceType::CPU,
        }))
    }

    fn open(instance: &ash::Instance, software: bool) -> Result<Opened> {
        let chosen = choose(instance, software)?;
        let supported = unsafe { instance.get_physical_device_features(chosen.physical) };
        let anisotropy = supported.sampler_anisotropy == vk::TRUE;
        let features = vk::PhysicalDeviceFeatures::default().sampler_anisotropy(anisotropy);
        // Both are required of every Vulkan 1.3 driver.
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true);
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(chosen.family).queue_priorities(&[1.0])];
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_features(&features)
            .push_next(&mut features13);
        let device = unsafe { instance.create_device(chosen.physical, &info, None)? };
        let mut pool = vk::CommandPool::null();
        let made = (|| unsafe {
            let info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(chosen.family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            pool = device.create_command_pool(&info, None)?;
            let info = vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1);
            let commands = device.allocate_command_buffers(&info)?[0];
            Ok((commands, device.create_fence(&vk::FenceCreateInfo::default(), None)?))
        })();
        match made {
            Ok((commands, fence)) => Ok(Opened { device, chosen, anisotropy, pool, commands, fence }),
            Err(e) => {
                unsafe {
                    device.destroy_command_pool(pool, None);
                    device.destroy_device(None);
                }
                Err(vk::Result::into(e))
            }
        }
    }

    /// The highest sample count up to `wanted` that colour and depth targets both take.
    pub fn sample_count(&self, wanted: u32) -> vk::SampleCountFlags {
        let supported = self.limits.framebuffer_color_sample_counts & self.limits.framebuffer_depth_sample_counts;
        let mut n = wanted.max(1).next_power_of_two().min(64);
        while n > 1 && (n > wanted || !supported.contains(vk::SampleCountFlags::from_raw(n))) {
            n /= 2;
        }
        vk::SampleCountFlags::from_raw(n)
    }

    pub fn supports(&self, format: vk::Format, wanted: vk::FormatFeatureFlags) -> bool {
        let props = unsafe { self.instance.get_physical_device_format_properties(self.physical, format) };
        props.optimal_tiling_features.contains(wanted)
    }

    fn allocate(&self, needs: vk::MemoryRequirements, choices: &[vk::MemoryPropertyFlags]) -> Result<vk::DeviceMemory> {
        let types = self.memory.memory_types_as_slice();
        let index = choices
            .iter()
            .find_map(|&want| {
                (0..types.len()).find(|&i| needs.memory_type_bits & (1 << i) != 0 && types[i].property_flags.contains(want))
            })
            .ok_or_else(|| StageError("the graphics adapter has no suitable memory".into()))?;
        let info = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(index as u32);
        Ok(unsafe { self.device.allocate_memory(&info, None)? })
    }

    /// Record commands with `record`, run them and wait until they have finished.
    pub fn submit(&self, record: impl FnOnce(vk::CommandBuffer) -> Result<()>) -> Result<()> {
        let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        unsafe {
            self.device.begin_command_buffer(self.commands, &begin)?;
            record(self.commands)?;
            self.device.end_command_buffer(self.commands)?;
            self.device.reset_fences(&[self.fence])?;
            let commands = [self.commands];
            self.device.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(&commands)], self.fence)?;
            self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        Ok(())
    }

    /// Move `levels` of `image` between layouts, ordering all work before against all after.
    pub fn transition(&self, commands: vk::CommandBuffer, image: &Image, levels: std::ops::Range<u32>, from: vk::ImageLayout, to: vk::ImageLayout) {
        let barrier = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
            .old_layout(from)
            .new_layout(to)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image.image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: image.aspect,
                base_mip_level: levels.start,
                level_count: levels.len() as u32,
                base_array_layer: 0,
                layer_count: 1,
            })];
        unsafe { self.device.cmd_pipeline_barrier2(commands, &vk::DependencyInfo::default().image_memory_barriers(&barrier)) };
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// A 2D image, its memory and a view of all its levels.
pub struct Image {
    gpu: Arc<Gpu>,
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    aspect: vk::ImageAspectFlags,
    pub width: u32,
    pub height: u32,
    pub levels: u32,
}

impl Image {
    pub fn new(gpu: &Arc<Gpu>, (width, height): (u32, u32), levels: u32, format: vk::Format, samples: vk::SampleCountFlags, usage: vk::ImageUsageFlags) -> Result<Image> {
        let max = gpu.limits.max_image_dimension2_d;
        if width > max || height > max {
            return Err(StageError(format!("{width}×{height} is larger than the graphics adapter's {max}×{max} images")));
        }
        let aspect = if usage.contains(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT) {
            vk::ImageAspectFlags::DEPTH
        } else {
            vk::ImageAspectFlags::COLOR
        };
        // Filled in as they are made, so an error on the way frees what there is.
        let mut out = Image {
            gpu: gpu.clone(),
            image: vk::Image::null(),
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            aspect,
            width,
            height,
            levels,
        };
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(levels)
            .array_layers(1)
            .samples(samples)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage);
        unsafe {
            out.image = gpu.device.create_image(&info, None)?;
            let needs = gpu.device.get_image_memory_requirements(out.image);
            out.memory = gpu.allocate(needs, &[vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::empty()])?;
            gpu.device.bind_image_memory(out.image, out.memory, 0)?;
            let view = vk::ImageViewCreateInfo::default()
                .image(out.image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: aspect,
                    base_mip_level: 0,
                    level_count: levels,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            out.view = gpu.device.create_image_view(&view, None)?;
        }
        Ok(out)
    }

    /// One level of the image, for a copy or blit.
    pub fn layers(&self, level: u32) -> vk::ImageSubresourceLayers {
        vk::ImageSubresourceLayers { aspect_mask: self.aspect, mip_level: level, base_array_layer: 0, layer_count: 1 }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.gpu.device.destroy_image_view(self.view, None);
            self.gpu.device.destroy_image(self.image, None);
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}

/// A buffer the CPU can always reach.
pub struct Buffer {
    gpu: Arc<Gpu>,
    pub buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: *mut c_void,
    pub size: usize,
}

// SAFETY: `mapped` points into memory this buffer owns; writes to it need `&mut self`.
unsafe impl Send for Buffer {}

impl Buffer {
    pub fn new(gpu: &Arc<Gpu>, size: usize, usage: vk::BufferUsageFlags) -> Result<Buffer> {
        let mut out = Buffer {
            gpu: gpu.clone(),
            buffer: vk::Buffer::null(),
            memory: vk::DeviceMemory::null(),
            mapped: std::ptr::null_mut(),
            size,
        };
        let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let cached = coherent | vk::MemoryPropertyFlags::HOST_CACHED;
        // Reading uncached memory back is very slow, so ask for cached memory for that.
        let choices: &[_] = if usage.contains(vk::BufferUsageFlags::TRANSFER_DST) {
            &[cached, coherent]
        } else {
            &[coherent]
        };
        unsafe {
            out.buffer = gpu.device.create_buffer(&vk::BufferCreateInfo::default().size(size as u64).usage(usage), None)?;
            let needs = gpu.device.get_buffer_memory_requirements(out.buffer);
            out.memory = gpu.allocate(needs, choices)?;
            gpu.device.bind_buffer_memory(out.buffer, out.memory, 0)?;
            out.mapped = gpu.device.map_memory(out.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?;
        }
        Ok(out)
    }

    pub fn with_data<T: Copy>(gpu: &Arc<Gpu>, data: &[T], usage: vk::BufferUsageFlags) -> Result<Buffer> {
        let mut out = Buffer::new(gpu, size_of_val(data), usage)?;
        out.write(0, data);
        Ok(out)
    }

    pub fn write<T: Copy>(&mut self, offset: usize, data: &[T]) {
        let bytes = size_of_val(data);
        assert!(offset + bytes <= self.size, "write past the end of a buffer");
        // SAFETY: the range is inside the mapping, and `submit` never returns with work running.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), self.mapped.cast::<u8>().add(offset), bytes) };
    }

    pub fn read(&self) -> Vec<u8> {
        // SAFETY: as in `write`.
        unsafe { std::slice::from_raw_parts(self.mapped.cast::<u8>(), self.size).to_vec() }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            self.gpu.device.destroy_buffer(self.buffer, None);
            // Freeing mapped memory unmaps it.
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}

/// What makes one pipeline different from the others.
pub struct PipelineSpec<'a> {
    pub label: &'a str,
    pub vertex: &'a [u8],
    pub fragment: &'a [u8],
    pub target: vk::Format,
    /// The depth format and sample count of a scene pipeline, which also reads mesh
    /// vertices; a fullscreen pass has none.
    pub scene: Option<(vk::Format, vk::SampleCountFlags)>,
    /// The value of the fragment shader's constant 0, if it has one.
    pub constant: Option<u32>,
    pub blend: Blend,
}

/// How a pipeline's output meets what the target holds. The scene target keeps lens distance
/// in alpha, so the see-through draws write colour and distance apart.
#[derive(Clone, Copy, PartialEq)]
pub enum Blend {
    /// Replace all four channels; a scene pipeline tests and writes depth.
    Replace,
    /// Premultiplied colour over what is there, keeping its distance.
    Over,
    /// Write only alpha, the distance, and depth.
    Distance,
    /// Darken the colour by the output's alpha, ignoring depth.
    Shade,
    /// Premultiplied, over what is there in all four channels, keeping its depth. Builds
    /// the matte of a transparent render.
    Cover,
    /// Write depth alone, to hide what is behind from the matte.
    Hide,
}

/// The descriptor layout every shader shares, its pool, the samplers and the pipelines.
pub struct Pipelines {
    gpu: Arc<Gpu>,
    set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    samplers: Vec<vk::Sampler>,
    pipelines: Vec<vk::Pipeline>,
}

impl Pipelines {
    /// `draws` is the most descriptor sets one frame takes.
    pub fn new(gpu: &Arc<Gpu>, draws: u32) -> Result<Pipelines> {
        let mut out = Pipelines {
            gpu: gpu.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pool: vk::DescriptorPool::null(),
            samplers: Vec::new(),
            pipelines: Vec::new(),
        };
        let kinds = [
            (0, UNIFORM_BINDINGS, vk::DescriptorType::UNIFORM_BUFFER),
            (TEXTURE_BINDING, TEXTURE_BINDINGS, vk::DescriptorType::SAMPLED_IMAGE),
            (SAMPLER_BINDING, 1, vk::DescriptorType::SAMPLER),
        ];
        let bindings: Vec<_> = kinds
            .iter()
            .flat_map(|&(first, count, kind)| {
                (first..first + count).map(move |binding| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(kind)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                })
            })
            .collect();
        let sizes = kinds.map(|(_, count, ty)| vk::DescriptorPoolSize { ty, descriptor_count: count * draws });
        unsafe {
            out.set_layout = gpu.device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let layouts = [out.set_layout];
            out.layout = gpu.device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)?;
            out.pool = gpu.device.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(draws).pool_sizes(&sizes), None)?;
        }
        Ok(out)
    }

    pub fn sampler(&mut self, anisotropy: Option<f32>) -> Result<vk::Sampler> {
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .anisotropy_enable(anisotropy.is_some())
            .max_anisotropy(anisotropy.unwrap_or(1.0))
            .max_lod(vk::LOD_CLAMP_NONE);
        let sampler = unsafe { self.gpu.device.create_sampler(&info, None)? };
        self.samplers.push(sampler);
        Ok(sampler)
    }

    pub fn pipeline(&mut self, spec: &PipelineSpec) -> Result<vk::Pipeline> {
        let device = &self.gpu.device;
        let module = |spv: &[u8]| -> Result<vk::ShaderModule> {
            let code = ash::util::read_spv(&mut std::io::Cursor::new(spv)).map_err(|e| StageError(format!("{} shader: {e}", spec.label)))?;
            Ok(unsafe { device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)? })
        };
        let vertex = module(spec.vertex)?;
        let fragment = match module(spec.fragment) {
            Ok(m) => m,
            Err(e) => {
                unsafe { device.destroy_shader_module(vertex, None) };
                return Err(e);
            }
        };

        const MAIN: &CStr = c"main";
        let constant = spec.constant.unwrap_or(0).to_ne_bytes();
        let entries = [vk::SpecializationMapEntry { constant_id: 0, offset: 0, size: 4 }];
        let constants = vk::SpecializationInfo::default().map_entries(&entries).data(&constant);
        let mut fragment_stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(fragment).name(MAIN);
        if spec.constant.is_some() {
            fragment_stage = fragment_stage.specialization_info(&constants);
        }
        let stages = [
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vertex).name(MAIN),
            fragment_stage,
        ];

        let vertex_buffers = [vk::VertexInputBindingDescription { binding: 0, stride: size_of::<crate::geometry::Vertex>() as u32, input_rate: vk::VertexInputRate::VERTEX }];
        let attribute = |location, format, offset| vk::VertexInputAttributeDescription { location, binding: 0, format, offset };
        let attributes = [
            attribute(0, vk::Format::R32G32B32_SFLOAT, 0),
            attribute(1, vk::Format::R32G32B32_SFLOAT, 12),
            attribute(2, vk::Format::R32G32_SFLOAT, 24),
        ];
        let mut input = vk::PipelineVertexInputStateCreateInfo::default();
        if spec.scene.is_some() {
            input = input.vertex_binding_descriptions(&vertex_buffers).vertex_attribute_descriptions(&attributes);
        }
        let (depth_format, samples) = spec.scene.unwrap_or((vk::Format::UNDEFINED, vk::SampleCountFlags::TYPE_1));

        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(samples);
        let in_scene = spec.scene.is_some();
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(in_scene && spec.blend != Blend::Shade)
            .depth_write_enable(in_scene && matches!(spec.blend, Blend::Replace | Blend::Distance | Blend::Hide))
            .depth_compare_op(match spec.blend {
                Blend::Replace | Blend::Hide => vk::CompareOp::LESS,
                // Raised elements at one height overlap; the later one wins.
                _ => vk::CompareOp::LESS_OR_EQUAL,
            });
        let rgb = vk::ColorComponentFlags::R | vk::ColorComponentFlags::G | vk::ColorComponentFlags::B;
        let attachment = vk::PipelineColorBlendAttachmentState::default();
        let blends = [match spec.blend {
            Blend::Replace => attachment.color_write_mask(vk::ColorComponentFlags::RGBA),
            Blend::Distance => attachment.color_write_mask(vk::ColorComponentFlags::A),
            Blend::Hide => attachment.color_write_mask(vk::ColorComponentFlags::empty()),
            Blend::Cover => attachment
                .color_write_mask(vk::ColorComponentFlags::RGBA)
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD),
            Blend::Over | Blend::Shade => attachment
                .color_write_mask(rgb)
                .blend_enable(true)
                .src_color_blend_factor(if spec.blend == Blend::Over { vk::BlendFactor::ONE } else { vk::BlendFactor::ZERO })
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD),
        }];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blends);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let formats = [spec.target];
        let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats).depth_attachment_format(depth_format);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .push_next(&mut rendering);
        let made = unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) };
        unsafe {
            device.destroy_shader_module(vertex, None);
            device.destroy_shader_module(fragment, None);
        }
        let pipeline = made.map_err(|(_, e)| StageError(format!("{} pipeline: {e}", spec.label)))?[0];
        self.pipelines.push(pipeline);
        Ok(pipeline)
    }

    /// Take back every set, before a new frame.
    pub fn reset_sets(&self) -> Result<()> {
        Ok(unsafe { self.gpu.device.reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty())? })
    }

    /// A descriptor set for one draw: `b0..`, `t0..` and `s0`.
    pub fn set(&self, uniforms: &[vk::DescriptorBufferInfo], textures: &[vk::ImageView], sampler: vk::Sampler) -> Result<vk::DescriptorSet> {
        let layouts = [self.set_layout];
        let info = vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.pool).set_layouts(&layouts);
        let set = unsafe { self.gpu.device.allocate_descriptor_sets(&info)? }[0];
        let images: Vec<_> = textures
            .iter()
            .map(|&view| vk::DescriptorImageInfo::default().image_view(view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL))
            .collect();
        let samplers = [vk::DescriptorImageInfo::default().sampler(sampler)];
        // Consecutive bindings of one kind can be written together.
        let mut writes = vec![
            vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::UNIFORM_BUFFER).buffer_info(uniforms),
            vk::WriteDescriptorSet::default().dst_set(set).dst_binding(SAMPLER_BINDING).descriptor_type(vk::DescriptorType::SAMPLER).image_info(&samplers),
        ];
        if !images.is_empty() {
            writes.push(vk::WriteDescriptorSet::default().dst_set(set).dst_binding(TEXTURE_BINDING).descriptor_type(vk::DescriptorType::SAMPLED_IMAGE).image_info(&images));
        }
        unsafe { self.gpu.device.update_descriptor_sets(&writes, &[]) };
        Ok(set)
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        unsafe {
            for &pipeline in &self.pipelines {
                self.gpu.device.destroy_pipeline(pipeline, None);
            }
            for &sampler in &self.samplers {
                self.gpu.device.destroy_sampler(sampler, None);
            }
            self.gpu.device.destroy_descriptor_pool(self.pool, None);
            self.gpu.device.destroy_pipeline_layout(self.layout, None);
            self.gpu.device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
