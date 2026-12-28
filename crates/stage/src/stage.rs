//! The Vulkan film renderer: the physical stage into a half-float scene target, then
//! depth of field, bloom and the final grade as fullscreen passes.

use crate::geometry::{self, GeometryGroup, Vertex, WindowGeometry};
use crate::gpu::{Blend, Buffer, Gpu, Image, PipelineSpec, Pipelines};
use crate::lens::{self, CameraPose};
use crate::math::{self, FAR_DISTANCE_PT, MAX_BLUR_FRACT, MM_PER_PT, SENSOR_WIDTH_MM, TAPS_FULL};
use crate::rain::{self, MAX_RAIN, Rain};
use ash::vk;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub taps: usize,
    pub msaa: u32,
    /// Render on the CPU, with a software Vulkan driver, even where there is a GPU.
    pub software: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            taps: TAPS_FULL,
            msaa: 4,
            software: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Scene,
    Depth,
    Coc,
    Dof,
    Bloom,
    Final,
}

impl Pass {
    pub fn parse(name: &str) -> Option<Pass> {
        match name {
            "scene" => Some(Pass::Scene),
            "depth" => Some(Pass::Depth),
            "coc" => Some(Pass::Coc),
            "dof" => Some(Pass::Dof),
            "bloom" => Some(Pass::Bloom),
            "final" => Some(Pass::Final),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StageState {
    pub camera: CameraPose,
    pub focus_distance: f64,
    pub blur: f64,
    pub light_centre: (f64, f64),
    pub light_sigma: f64,
    pub light_edge: f64,
    pub light_peak: f64,
    pub exposure: f64,
    pub bloom: f64,
    pub shoulder: f64,
    pub vignette: f64,
    pub grain: f64,
    pub fade: f64,
    pub subpixel: f64,
    pub glass_sheen: f64,
    pub lift: f64,
    pub frame: u64,
    /// Leave everything round the window see-through: no ground, and the final pass in
    /// straight alpha. Only the final pass can.
    pub transparent: bool,
}

impl From<&film::Frame> for StageState {
    fn from(frame: &film::Frame) -> Self {
        let get = |path| frame.get(path);
        StageState {
            camera: CameraPose {
                focal_length: get("camera.focalLength"),
                distance: get("camera.distance"),
                elevation: get("camera.elevation"),
                azimuth: get("camera.azimuth"),
                roll: get("camera.roll"),
                target: (get("camera.target.x"), get("camera.target.y")),
            },
            focus_distance: get("dof.focusDistance"),
            blur: get("dof.blur"),
            light_centre: (get("light.centre.x"), get("light.centre.y")),
            light_sigma: get("light.sigma"),
            light_edge: get("light.edge"),
            light_peak: get("light.peak"),
            exposure: get("grade.exposure"),
            bloom: get("grade.bloom"),
            shoulder: get("grade.shoulder"),
            vignette: get("grade.vignette"),
            grain: get("grade.grain"),
            fade: get("grade.fade"),
            subpixel: get("window.subpixel"),
            glass_sheen: get("window.glassSheen"),
            lift: get("window.lift"),
            frame: frame.frame,
            transparent: false,
        }
    }
}

/// An element of the twin raised off the window.
pub struct Lift {
    /// Premultiplied, sRGB-encoded RGBA: a crop of the twin holding the element alone.
    pub rgba: Vec<u8>,
    /// The crop's place and size in twin pixels.
    pub origin: [u32; 2],
    pub size: [u32; 2],
    /// The element's border box in twin pixels, `[left, top, right, bottom]`, for its shadow.
    pub border_box: [f64; 4],
    /// How far above the window it floats, in pt.
    pub height: f64,
}

#[derive(Debug)]
pub struct StageError(pub(crate) String);

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for StageError {}
fn err<T>(msg: impl Into<String>) -> Result<T, StageError> {
    Err(StageError(msg.into()))
}

const HALF: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const BYTES: vk::Format = vk::Format::R8G8B8A8_UNORM;
const TWIN: vk::Format = vk::Format::R8G8B8A8_SRGB;
/// Every Vulkan driver has it as a depth target.
const DEPTH: vk::Format = vk::Format::D32_SFLOAT;
/// How many raised elements one frame can hold.
pub const MAX_LIFTS: usize = 8;
/// More than the draws of one frame, each with a descriptor set and up to two uniform slots:
/// three for each raised element over the others, and one more for each in a transparent
/// frame's matte.
const DRAWS: u32 = 29 + 4 * MAX_LIFTS as u32;
/// The largest uniform block is the scene's 44 floats.
const UNIFORM_BYTES: usize = 44 * size_of::<f32>();

/// A shader compiled by `shaders/build.sh`.
macro_rules! spv {
    ($name:literal) => {
        include_bytes!(concat!("../shaders/spv/", $name, ".spv"))
    };
}

struct Targets {
    /// The multisampled scene, resolved into `scene`; none when the scene has one sample.
    scene_msaa: Option<Image>,
    depth: Image,
    scene: Image,
    coc: Image,
    depth_viz: Image,
    coc_viz: Image,
    dof: Image,
    bloom_quarter: Image,
    bloom_eighth: Image,
    bloom_sixteenth: Image,
    bloom_eighth_up: Image,
    bloom_out: Image,
    final_u8: Image,
}

/// Where a transparent frame's coverage is drawn, in alpha: made for the first one.
struct Matte {
    /// Resolved into `image`; none when the scene has one sample.
    msaa: Option<Image>,
    image: Image,
}

/// What the scene draws.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    /// The whole frame's light, and the lens distance.
    Scene,
    /// The same without the ground's light, which leaves only its distance for the lens.
    Window,
    /// How much of each pixel `Window` covers.
    Matte,
}

struct Mesh {
    vertices: Buffer,
    indices: Buffer,
}

struct Shaders {
    surface: vk::Pipeline,
    edge: vk::Pipeline,
    window: vk::Pipeline,
    shadow: vk::Pipeline,
    lift: vk::Pipeline,
    lift_distance: vk::Pipeline,
    rain: vk::Pipeline,
    coc: vk::Pipeline,
    depth_viz: vk::Pipeline,
    coc_viz: vk::Pipeline,
    dof: vk::Pipeline,
    bloom_prefilter: vk::Pipeline,
    bloom_down: vk::Pipeline,
    bloom_up: vk::Pipeline,
    final_grade: vk::Pipeline,
    copy: vk::Pipeline,
    ground_distance: vk::Pipeline,
    matte_ground: vk::Pipeline,
    matte_edge: vk::Pipeline,
    matte_window: vk::Pipeline,
    matte_lift: vk::Pipeline,
    matte_rain: vk::Pipeline,
    dof_matte: vk::Pipeline,
    final_matte: vk::Pipeline,
}

/// Uniform blocks for one frame, handed out front to back.
struct Uniforms {
    buffer: Buffer,
    stride: usize,
    next: usize,
}

impl Uniforms {
    fn push(&mut self, values: &[f32]) -> vk::DescriptorBufferInfo {
        let offset = self.next * self.stride;
        self.next += 1;
        self.buffer.write(offset, values);
        block(&self.buffer, offset, size_of_val(values))
    }
}

fn block(buffer: &Buffer, offset: usize, bytes: usize) -> vk::DescriptorBufferInfo {
    vk::DescriptorBufferInfo { buffer: buffer.buffer, offset: offset as u64, range: bytes as u64 }
}

pub struct Stage {
    width: u32,
    height: u32,
    targets: Targets,
    matte: Option<Matte>,
    samples: vk::SampleCountFlags,
    surface: Mesh,
    window: Mesh,
    window_geometry: WindowGeometry,
    /// The unit square raised elements and their shadows are drawn on.
    quad: Mesh,
    lifts: Vec<(Lift, Image)>,
    rain: Rain,
    /// Rain's quads, rewritten each frame, and their indices, which never change.
    drops: Mesh,
    shaders: Shaders,
    pipelines: Pipelines,
    uniforms: Uniforms,
    taps: Buffer,
    linear_sampler: vk::Sampler,
    aniso_sampler: vk::Sampler,
    placeholder: Image,
    twin: Option<Image>,
    titles: Image,
    upload: Option<Buffer>,
    readback: Buffer,
    // Everything above holds it too; the last one to go closes the device.
    gpu: Arc<Gpu>,
}

fn srgb_hex(hex: &str) -> [f32; 3] {
    let value = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap();
    let mut out = [0.0; 3];
    for (i, channel) in out.iter_mut().enumerate() {
        let byte = ((value >> (16 - i * 8)) & 0xff) as f32 / 255.0;
        *channel = if byte <= 0.04045 {
            byte / 12.92
        } else {
            ((byte + 0.055) / 1.055).powf(2.4)
        };
    }
    out
}

impl Stage {
    pub fn new(width: u32, height: u32, options: Options) -> Result<Stage, StageError> {
        if width == 0 || height == 0 {
            return err("stage size must be nonzero");
        }
        if options.taps == 0 || options.taps > TAPS_FULL {
            return err(format!("taps must be 1..{TAPS_FULL}"));
        }
        let gpu = Gpu::new(options.software)?;
        // stderr, because `studio serve --stdio` keeps stdout for the protocol.
        let kind = if gpu.software { "software" } else { "hardware" };
        eprintln!("stage {width}x{height} on {kind} adapter: {}", gpu.adapter);
        let blit = vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
        if !gpu.supports(TWIN, blit) {
            return err(format!("{} cannot make mips of an sRGB image", gpu.adapter));
        }

        let samples = gpu.sample_count(options.msaa);
        let mut pipelines = Pipelines::new(&gpu, DRAWS)?;
        let shaders = create_shaders(&mut pipelines, options.taps, samples)?;
        let linear_sampler = pipelines.sampler(None)?;
        let aniso = gpu.anisotropy.then(|| gpu.limits.max_sampler_anisotropy.min(8.0));
        let aniso_sampler = pipelines.sampler(aniso)?;
        let (surface_vertices, surface_indices) = geometry::create_surface_geometry();
        let window_geometry = geometry::create_window_geometry();
        let texture = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let one = vk::SampleCountFlags::TYPE_1;
        let stride = UNIFORM_BYTES.next_multiple_of(gpu.limits.min_uniform_buffer_offset_alignment as usize);
        let bytes = width as usize * height as usize * 4;

        let mut stage = Stage {
            width,
            height,
            targets: create_targets(&gpu, width, height, samples)?,
            matte: None,
            samples,
            surface: create_mesh(&gpu, &surface_vertices, &surface_indices)?,
            window: create_mesh(&gpu, &window_geometry.vertices, &window_geometry.indices)?,
            window_geometry,
            quad: create_mesh(&gpu, &geometry::QUAD_VERTICES, &geometry::QUAD_INDICES)?,
            lifts: Vec::new(),
            rain: Rain::default(),
            drops: create_drops(&gpu)?,
            shaders,
            uniforms: Uniforms {
                buffer: Buffer::new(&gpu, stride * 2 * DRAWS as usize, vk::BufferUsageFlags::UNIFORM_BUFFER)?,
                stride,
                next: 0,
            },
            taps: Buffer::with_data(&gpu, &tap_values(options.taps), vk::BufferUsageFlags::UNIFORM_BUFFER)?,
            linear_sampler,
            aniso_sampler,
            pipelines,
            placeholder: Image::new(&gpu, (1, 1), 1, BYTES, one, texture)?,
            twin: None,
            titles: Image::new(&gpu, (width, height), 1, BYTES, one, texture)?,
            upload: None,
            readback: Buffer::new(&gpu, bytes, vk::BufferUsageFlags::TRANSFER_DST)?,
            gpu,
        };
        stage.fill_upload(&[12, 11, 10, 255])?;
        stage.copy_upload(&stage.placeholder)?;
        stage.set_titles(None)?;
        Ok(stage)
    }

    /// The graphics adapter this stage renders on, as it was logged.
    pub fn adapter(&self) -> &str {
        &self.gpu.adapter
    }

    pub fn set_twin(&mut self, rgba: &[u8], width: u32, height: u32) -> Result<(), StageError> {
        if width != 2880 || height != 1800 {
            return err(format!("the twin texture must be 2880×1800 (1440×900 at scale 2), got {width}×{height}"));
        }
        if rgba.len() != width as usize * height as usize * 4 {
            return err("twin rgba length does not match its size");
        }
        self.fill_upload(rgba)?;
        let twin = match self.twin.take() {
            Some(twin) => twin,
            None => {
                let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC;
                let levels = width.max(height).ilog2() + 1;
                Image::new(&self.gpu, (width, height), levels, TWIN, vk::SampleCountFlags::TYPE_1, usage)?
            }
        };
        self.copy_upload(&twin)?;
        self.twin = Some(twin);
        Ok(())
    }

    pub fn clear_twin(&mut self) {
        self.twin = None;
    }

    /// The elements the next frames draw raised off the window; empty for none. A crop
    /// whose pixels are unchanged is not uploaded again.
    pub fn set_lifts(&mut self, lifts: Vec<Lift>) -> Result<(), StageError> {
        if lifts.len() > MAX_LIFTS {
            return err(format!("at most {MAX_LIFTS} elements can be raised at once, not {}", lifts.len()));
        }
        let mut old = std::mem::take(&mut self.lifts);
        for lift in lifts {
            let [width, height] = lift.size;
            if width == 0 || height == 0 || lift.rgba.len() != width as usize * height as usize * 4 {
                return err("a raised element's pixels do not match its size");
            }
            let same = old.iter().position(|(o, _)| o.size == lift.size && o.rgba == lift.rgba);
            let image = match same {
                Some(i) => old.swap_remove(i).1,
                None => {
                    let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC;
                    let levels = width.max(height).ilog2() + 1;
                    let image = Image::new(&self.gpu, (width, height), levels, BYTES, vk::SampleCountFlags::TYPE_1, usage)?;
                    self.fill_upload(&lift.rgba)?;
                    self.copy_upload(&image)?;
                    image
                }
            };
            self.lifts.push((lift, image));
        }
        // Lowest first, so each is drawn over those under it.
        self.lifts.sort_by(|a, b| a.0.height.total_cmp(&b.0.height));
        Ok(())
    }

    /// The drops and splashes the next frames draw; empty for none.
    pub fn set_rain(&mut self, rain: Rain) -> Result<(), StageError> {
        if rain.streaks.len() + rain.splashes.len() > MAX_RAIN {
            return err(format!("at most {MAX_RAIN} drops and splashes can be drawn at once"));
        }
        self.rain = rain;
        Ok(())
    }

    /// Upload premultiplied, sRGB-encoded RGBA titles at the output size. `None` clears them.
    pub fn set_titles(&mut self, rgba: Option<&[u8]>) -> Result<(), StageError> {
        let len = self.width as usize * self.height as usize * 4;
        match rgba {
            Some(data) if data.len() != len => {
                return err(format!("titles must be {}×{} RGBA, {} bytes", self.width, self.height, len));
            }
            Some(data) => self.fill_upload(data)?,
            None => self.fill_upload(&vec![0; len])?,
        }
        self.copy_upload(&self.titles)
    }

    fn fill_upload(&mut self, data: &[u8]) -> Result<(), StageError> {
        if self.upload.as_ref().is_none_or(|b| b.size < data.len()) {
            self.upload = None;
            self.upload = Some(Buffer::new(&self.gpu, data.len(), vk::BufferUsageFlags::TRANSFER_SRC)?);
        }
        self.upload.as_mut().unwrap().write(0, data);
        Ok(())
    }

    /// Replace `image` with the upload buffer's pixels and make its mips from them.
    fn copy_upload(&self, image: &Image) -> Result<(), StageError> {
        use vk::ImageLayout as L;
        let gpu = &self.gpu;
        let upload = self.upload.as_ref().unwrap();
        gpu.submit(|commands| {
            gpu.transition(commands, image, 0..image.levels, L::UNDEFINED, L::TRANSFER_DST_OPTIMAL);
            let copy = vk::BufferImageCopy::default()
                .image_subresource(image.layers(0))
                .image_extent(vk::Extent3D { width: image.width, height: image.height, depth: 1 });
            unsafe { gpu.device.cmd_copy_buffer_to_image(commands, upload.buffer, image.image, L::TRANSFER_DST_OPTIMAL, &[copy]) };
            let corner = |level: u32| vk::Offset3D {
                x: (image.width >> level).max(1) as i32,
                y: (image.height >> level).max(1) as i32,
                z: 1,
            };
            for level in 1..image.levels {
                gpu.transition(commands, image, level - 1..level, L::TRANSFER_DST_OPTIMAL, L::TRANSFER_SRC_OPTIMAL);
                let blit = vk::ImageBlit::default()
                    .src_subresource(image.layers(level - 1))
                    .src_offsets([vk::Offset3D::default(), corner(level - 1)])
                    .dst_subresource(image.layers(level))
                    .dst_offsets([vk::Offset3D::default(), corner(level)]);
                unsafe {
                    gpu.device.cmd_blit_image(commands, image.image, L::TRANSFER_SRC_OPTIMAL, image.image, L::TRANSFER_DST_OPTIMAL, &[blit], vk::Filter::LINEAR);
                }
            }
            if image.levels > 1 {
                gpu.transition(commands, image, 0..image.levels - 1, L::TRANSFER_SRC_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL);
            }
            gpu.transition(commands, image, image.levels - 1..image.levels, L::TRANSFER_DST_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL);
            Ok(())
        })
    }

    pub fn render(&mut self, state: &StageState) -> Result<Vec<u8>, StageError> {
        self.render_pass(state, Pass::Final)
    }

    pub fn render_pass(&mut self, state: &StageState, pass: Pass) -> Result<Vec<u8>, StageError> {
        if state.transparent {
            if pass != Pass::Final {
                return err("only the final pass can be transparent");
            }
            if self.matte.is_none() {
                self.matte = Some(create_matte(&self.gpu, self.width, self.height, self.samples)?);
            }
        }
        self.pipelines.reset_sets()?;
        self.uniforms.next = 0;
        let gpu = self.gpu.clone();
        gpu.submit(|commands| self.record(commands, state, pass))?;
        Ok(self.readback.read())
    }

    pub fn window_geometry(&self) -> &WindowGeometry {
        &self.window_geometry
    }

    /// The whole frame, ending with the pass's pixels in the readback buffer.
    fn record(&mut self, commands: vk::CommandBuffer, state: &StageState, pass: Pass) -> Result<(), StageError> {
        if state.transparent {
            self.record_scene(commands, state, Layer::Matte)?;
            self.record_scene(commands, state, Layer::Window)?;
        } else {
            self.record_scene(commands, state, Layer::Scene)?;
        }
        // Made before a transparent frame is recorded.
        let matte = self.matte.as_ref().filter(|_| state.transparent).map(|m| &m.image);

        let mut post = Post {
            gpu: &self.gpu,
            commands,
            pipelines: &self.pipelines,
            uniforms: &mut self.uniforms,
            taps: &self.taps,
            sampler: self.linear_sampler,
        };
        let (t, shaders) = (&self.targets, &self.shaders);
        let (width, height) = (self.width as f32, self.height as f32);
        let texel = |image: &Image| [1.0 / image.width as f32, 1.0 / image.height as f32];
        let focus = state.focus_distance as f32;
        let focal_mm = state.camera.focal_length as f32;
        let focal_pt = (state.camera.focal_length / MM_PER_PT) as f32;
        let aperture = state.blur as f32;
        let px_per_mm = (self.width as f64 / SENSOR_WIDTH_MM) as f32;
        let max_coc = (MAX_BLUR_FRACT * self.height as f64) as f32;
        let lens = [focus, focal_pt, focal_mm, aperture, px_per_mm, max_coc, 1.0 / width, 1.0 / height];

        match pass {
            Pass::Scene => {}
            Pass::Depth => post.run(shaders.depth_viz, &t.depth_viz, &[&t.scene], &[focus])?,
            Pass::Coc => {
                post.run(shaders.coc, &t.coc, &[&t.scene], &lens)?;
                post.run(shaders.coc_viz, &t.coc_viz, &[&t.coc], &[])?;
            }
            Pass::Dof | Pass::Bloom | Pass::Final => match matte {
                Some(matte) => post.run(shaders.dof_matte, &t.dof, &[&t.scene, matte], &lens)?,
                None => post.run(shaders.dof, &t.dof, &[&t.scene], &lens)?,
            },
        }
        if matches!(pass, Pass::Bloom | Pass::Final) {
            let [x, y] = texel(&t.dof);
            post.run(shaders.bloom_prefilter, &t.bloom_quarter, &[&t.dof], &[x, y, 1.0, 0.5])?;
            post.run(shaders.bloom_down, &t.bloom_eighth, &[&t.bloom_quarter], &texel(&t.bloom_quarter))?;
            post.run(shaders.bloom_down, &t.bloom_sixteenth, &[&t.bloom_eighth], &texel(&t.bloom_eighth))?;
            post.run(shaders.bloom_up, &t.bloom_eighth_up, &[&t.bloom_sixteenth, &t.bloom_eighth], &texel(&t.bloom_sixteenth))?;
            post.run(shaders.bloom_up, &t.bloom_out, &[&t.bloom_eighth_up, &t.bloom_quarter], &texel(&t.bloom_eighth))?;
        }
        let shown = match pass {
            Pass::Scene => &t.scene,
            Pass::Depth => &t.depth_viz,
            Pass::Coc => &t.coc_viz,
            Pass::Dof => &t.dof,
            Pass::Bloom => &t.bloom_out,
            Pass::Final => &t.final_u8,
        };
        if pass == Pass::Final {
            let grade = [
                width,
                height,
                state.exposure as f32,
                state.bloom as f32,
                state.shoulder as f32,
                state.vignette as f32,
                state.grain as f32,
                state.fade as f32,
                state.frame as f32,
            ];
            let shader = if state.transparent { shaders.final_matte } else { shaders.final_grade };
            post.run(shader, &t.final_u8, &[&t.dof, &t.bloom_out, &self.titles], &grade)?;
        } else {
            post.run(shaders.copy, &t.final_u8, &[shown], &[])?;
        }

        use vk::ImageLayout as L;
        self.gpu.transition(commands, &t.final_u8, 0..1, L::SHADER_READ_ONLY_OPTIMAL, L::TRANSFER_SRC_OPTIMAL);
        let copy = vk::BufferImageCopy::default()
            .image_subresource(t.final_u8.layers(0))
            .image_extent(vk::Extent3D { width: self.width, height: self.height, depth: 1 });
        let to_host = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        unsafe {
            let device = &self.gpu.device;
            device.cmd_copy_image_to_buffer(commands, t.final_u8.image, L::TRANSFER_SRC_OPTIMAL, self.readback.buffer, &[copy]);
            device.cmd_pipeline_barrier2(commands, &vk::DependencyInfo::default().memory_barriers(&to_host));
        }
        Ok(())
    }

    /// Surface, window rim and window cap, then what is raised off the window and the
    /// rain, into `layer`'s target.
    fn record_scene(&mut self, commands: vk::CommandBuffer, state: &StageState, layer: Layer) -> Result<(), StageError> {
        use vk::ImageLayout as L;
        let device = &self.gpu.device;
        let t = &self.targets;
        let (msaa, target, background) = match layer {
            Layer::Scene | Layer::Window => (t.scene_msaa.as_ref(), &t.scene, [0.0, 0.0, 0.0, FAR_DISTANCE_PT]),
            Layer::Matte => {
                let matte = self.matte.as_ref().expect("made before a transparent frame");
                (matte.msaa.as_ref(), &matte.image, [0.0; 4])
            }
        };
        let drawn = msaa.unwrap_or(target);
        self.gpu.transition(commands, drawn, 0..1, L::UNDEFINED, L::COLOR_ATTACHMENT_OPTIMAL);
        self.gpu.transition(commands, &t.depth, 0..1, L::UNDEFINED, L::DEPTH_ATTACHMENT_OPTIMAL);
        let mut color = vk::RenderingAttachmentInfo::default()
            .image_view(drawn.view)
            .image_layout(L::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: background } });
        if msaa.is_some() {
            self.gpu.transition(commands, target, 0..1, L::UNDEFINED, L::COLOR_ATTACHMENT_OPTIMAL);
            color = color
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .resolve_mode(vk::ResolveModeFlags::AVERAGE)
                .resolve_image_view(target.view)
                .resolve_image_layout(L::COLOR_ATTACHMENT_OPTIMAL);
        }
        let colors = [color];
        let depth = vk::RenderingAttachmentInfo::default()
            .image_view(t.depth.view)
            .image_layout(L::DEPTH_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::DONT_CARE)
            .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });

        let scene = self.uniforms.push(&scene_constants(state, self.width, self.height));
        let surface = object_constants(None, srgb_hex("0f0e0d"), [state.lift as f32, 0.0, 0.0, 0.0]);
        let edge = object_constants(Some(state.lift), srgb_hex("1a1816"), [0.0; 4]);
        let window = object_constants(Some(state.lift), [1.0; 3], [state.subpixel as f32, state.glass_sheen as f32, 0.0, 0.0]);
        let twin = self.twin.as_ref().unwrap_or(&self.placeholder);
        let [cap, rim] = self.window_geometry.groups;
        let whole = GeometryGroup { start: 0, count: (self.surface.indices.size / size_of::<u32>()) as u32, material_index: 0 };
        let s = &self.shaders;
        // The matte keeps only alpha. The window's shaders put the lens distance there,
        // which clamps to 1 in the matte's bytes; a raised element and a drop put their
        // opacity there.
        let (ground, rim_shader, cap_shader, lift_shader, rain_shader) = match layer {
            Layer::Scene => (s.surface, s.edge, s.window, s.lift, s.rain),
            Layer::Window => (s.ground_distance, s.edge, s.window, s.lift, s.rain),
            Layer::Matte => (s.matte_ground, s.matte_edge, s.matte_window, s.matte_lift, s.matte_rain),
        };
        let draws = [
            (ground, &self.surface, whole, surface),
            (rim_shader, &self.window, rim, edge),
            (cap_shader, &self.window, cap, window),
        ];
        begin(&self.gpu, commands, (self.width, self.height), &colors, Some(&depth));
        for (pipeline, mesh, group, object) in draws {
            let object = self.uniforms.push(&object);
            // Only the window's cap reads the texture.
            let set = self.pipelines.set(&[scene, object], &[twin.view], self.aniso_sampler)?;
            unsafe {
                device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, pipeline);
                device.cmd_bind_descriptor_sets(commands, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[set], &[]);
                device.cmd_bind_vertex_buffers(commands, 0, &[mesh.vertices.buffer], &[0]);
                device.cmd_bind_index_buffer(commands, mesh.indices.buffer, 0, vk::IndexType::UINT32);
                device.cmd_draw_indexed(commands, group.count, 1, group.start, 0, 0);
            }
        }
        // Every shadow falls on the window before any element is drawn over it. A shadow
        // only darkens, and an element's distance covers nothing, so the matte has neither.
        let lit = layer != Layer::Matte;
        let shadows = self.lifts.iter().filter(|_| lit).map(|(lift, _)| {
            (self.shaders.shadow, self.placeholder.view, shadow_constants(lift, state.lift))
        });
        let raised = self.lifts.iter().flat_map(|(lift, image)| {
            [(lift_shader, false), (self.shaders.lift_distance, true)]
                .into_iter()
                .filter(move |&(_, distance)| lit || !distance)
                .map(|(pipeline, distance)| (pipeline, image.view, lift_constants(lift, state, distance)))
        });
        for (pipeline, view, object) in shadows.chain(raised) {
            let object = self.uniforms.push(&object);
            let set = self.pipelines.set(&[scene, object], &[view], self.aniso_sampler)?;
            unsafe {
                device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, pipeline);
                device.cmd_bind_descriptor_sets(commands, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[set], &[]);
                device.cmd_bind_vertex_buffers(commands, 0, &[self.quad.vertices.buffer], &[0]);
                device.cmd_bind_index_buffer(commands, self.quad.indices.buffer, 0, vk::IndexType::UINT32);
                device.cmd_draw_indexed(commands, geometry::QUAD_INDICES.len() as u32, 1, 0, 0, 0);
            }
        }
        // Rain last: everything solid hides what falls behind it.
        let view = rain::View {
            lens: lens::pose_position(&state.camera),
            focus: state.focus_distance,
            focal_length_mm: state.camera.focal_length,
            aperture: state.blur,
            width: self.width,
            height: self.height,
        };
        let quads = rain::vertices(&self.rain, &view);
        if !quads.is_empty() {
            self.drops.vertices.write(0, &quads);
            let object = self.uniforms.push(&[0.0; 24]);
            let set = self.pipelines.set(&[scene, object], &[self.placeholder.view], self.linear_sampler)?;
            unsafe {
                device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, rain_shader);
                device.cmd_bind_descriptor_sets(commands, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[set], &[]);
                device.cmd_bind_vertex_buffers(commands, 0, &[self.drops.vertices.buffer], &[0]);
                device.cmd_bind_index_buffer(commands, self.drops.indices.buffer, 0, vk::IndexType::UINT32);
                device.cmd_draw_indexed(commands, (quads.len() / 4 * 6) as u32, 1, 0, 0, 0);
            }
        }
        unsafe { device.cmd_end_rendering(commands) };
        self.gpu.transition(commands, target, 0..1, L::COLOR_ATTACHMENT_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL);
        Ok(())
    }
}

/// Start drawing into attachments of `size`. World space is Y-up and so is the projection,
/// but Vulkan's clip space is Y-down, so the viewport is flipped: the top row comes first,
/// and every shader sees the same coordinates it did under Direct3D.
fn begin(gpu: &Gpu, commands: vk::CommandBuffer, (width, height): (u32, u32), colors: &[vk::RenderingAttachmentInfo], depth: Option<&vk::RenderingAttachmentInfo>) {
    let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } };
    let mut info = vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(colors);
    if let Some(depth) = depth {
        info = info.depth_attachment(depth);
    }
    let viewport = vk::Viewport { x: 0.0, y: height as f32, width: width as f32, height: -(height as f32), min_depth: 0.0, max_depth: 1.0 };
    unsafe {
        gpu.device.cmd_begin_rendering(commands, &info);
        gpu.device.cmd_set_viewport(commands, 0, &[viewport]);
        gpu.device.cmd_set_scissor(commands, 0, &[area]);
    }
}

/// Records fullscreen passes: each draws one target from finished ones.
struct Post<'a> {
    gpu: &'a Gpu,
    commands: vk::CommandBuffer,
    pipelines: &'a Pipelines,
    uniforms: &'a mut Uniforms,
    taps: &'a Buffer,
    sampler: vk::Sampler,
}

impl Post<'_> {
    fn run(&mut self, pipeline: vk::Pipeline, target: &Image, inputs: &[&Image], values: &[f32]) -> Result<(), StageError> {
        use vk::ImageLayout as L;
        let mut constants = [0.0f32; 16];
        constants[..values.len()].copy_from_slice(values);
        let constants = self.uniforms.push(&constants);
        let views: Vec<_> = inputs.iter().map(|i| i.view).collect();
        // Only depth of field reads the taps.
        let set = self.pipelines.set(&[constants, block(self.taps, 0, self.taps.size)], &views, self.sampler)?;
        self.gpu.transition(self.commands, target, 0..1, L::UNDEFINED, L::COLOR_ATTACHMENT_OPTIMAL);
        let colors = [vk::RenderingAttachmentInfo::default()
            .image_view(target.view)
            .image_layout(L::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)];
        begin(self.gpu, self.commands, (target.width, target.height), &colors, None);
        unsafe {
            let device = &self.gpu.device;
            device.cmd_bind_pipeline(self.commands, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_bind_descriptor_sets(self.commands, vk::PipelineBindPoint::GRAPHICS, self.pipelines.layout, 0, &[set], &[]);
            device.cmd_draw(self.commands, 3, 1, 0, 0);
            device.cmd_end_rendering(self.commands);
        }
        self.gpu.transition(self.commands, target, 0..1, L::COLOR_ATTACHMENT_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL);
        Ok(())
    }
}

/// The depth-of-field spiral, in the room `TAPS_FULL` taps take.
fn tap_values(taps: usize) -> Vec<f32> {
    let mut data = vec![0.0f32; TAPS_FULL * 4];
    for i in 0..taps {
        let (x, y) = math::golden_tap(i, taps);
        data[i * 4] = x as f32;
        // Texture v grows downward; the GL tap spiral's y grows upward.
        data[i * 4 + 1] = -(y as f32);
        data[i * 4 + 2] = (x * x + y * y).sqrt() as f32;
    }
    data
}

fn scene_constants(state: &StageState, width: u32, height: u32) -> [f32; 44] {
    let aspect = width as f64 / height as f64;
    let (view, projection) = lens::shader_matrices(&state.camera, aspect, state.lift);
    let lens_position = lens::pose_position(&state.camera);
    let mut values = [0.0f32; 44];
    values[..16].copy_from_slice(&view);
    values[16..32].copy_from_slice(&projection);
    values[32] = (state.light_centre.0 - 720.0) as f32;
    values[33] = (state.light_centre.1 - 450.0) as f32;
    values[34] = state.light_sigma as f32;
    values[36] = state.light_edge as f32;
    values[37] = state.light_peak as f32;
    values[40] = lens_position[0] as f32;
    values[41] = lens_position[1] as f32;
    values[42] = lens_position[2] as f32;
    values
}

fn object_constants(lift: Option<f64>, color: [f32; 3], params: [f32; 4]) -> [f32; 24] {
    let mut values = [0.0f32; 24];
    // Row-vector translation matrix. The window vertices already extrude downward from y=0.
    values[0] = 1.0;
    values[5] = 1.0;
    values[10] = 1.0;
    values[15] = 1.0;
    if let Some(lift) = lift {
        values[13] = lift as f32;
    }
    values[16..19].copy_from_slice(&color);
    values[19] = 1.0;
    values[20..24].copy_from_slice(&params);
    values
}

/// The twin's pixels per pt.
const TWIN_SCALE: f64 = 2.0;

/// Object constants that lay the unit square over `[x, z, width, depth]` pt at height `y`.
fn quad_constants(rect: [f64; 4], y: f64, color: [f32; 4], params: [f32; 4]) -> [f32; 24] {
    let mut values = [0.0f32; 24];
    values[0] = rect[2] as f32;
    values[5] = 1.0;
    values[10] = rect[3] as f32;
    values[12] = rect[0] as f32;
    values[13] = y as f32;
    values[14] = rect[1] as f32;
    values[15] = 1.0;
    values[16..20].copy_from_slice(&color);
    values[20..24].copy_from_slice(&params);
    values
}

fn lift_constants(lift: &Lift, state: &StageState, distance: bool) -> [f32; 24] {
    let [x, y] = lift.origin.map(f64::from);
    let [w, h] = lift.size.map(f64::from);
    quad_constants(
        [x / TWIN_SCALE - 720.0, y / TWIN_SCALE - 450.0, w / TWIN_SCALE, h / TWIN_SCALE],
        state.lift + lift.height,
        [x as f32, y as f32, w as f32, h as f32],
        [state.subpixel as f32, state.glass_sheen as f32, f32::from(u8::from(distance)), 0.0],
    )
}

/// The shadow lies on the window, a little toward the bottom edge from the element: wider and
/// softer the higher it floats, and gone as it lands.
fn shadow_constants(lift: &Lift, window: f64) -> [f32; 24] {
    let [l, t, r, b] = lift.border_box.map(|v| v / TWIN_SCALE);
    let (half_x, half_z) = ((r - l) / 2.0, (b - t) / 2.0);
    let centre = [l + half_x - 720.0, t + half_z - 450.0 + lift.height * 0.35];
    let penumbra = 6.0 + lift.height * 0.6;
    let strength = 0.6 * (lift.height / 24.0).clamp(0.0, 1.0);
    let (reach_x, reach_z) = (half_x + penumbra, half_z + penumbra);
    quad_constants(
        [centre[0] - reach_x, centre[1] - reach_z, reach_x * 2.0, reach_z * 2.0],
        window,
        [centre[0] as f32, centre[1] as f32, half_x as f32, half_z as f32],
        [penumbra as f32, strength as f32, 0.0, 0.0],
    )
}

fn create_shaders(pipelines: &mut Pipelines, taps: usize, samples: vk::SampleCountFlags) -> Result<Shaders, StageError> {
    let mut scene = |label, fragment: &[u8], blend| {
        pipelines.pipeline(&PipelineSpec { label, vertex: spv!("scene.vert"), fragment, target: HALF, scene: Some((DEPTH, samples)), constant: None, blend })
    };
    let surface = scene("surface", spv!("surface.frag"), Blend::Replace)?;
    let edge = scene("edge", spv!("edge.frag"), Blend::Replace)?;
    let window = scene("window", spv!("window.frag"), Blend::Replace)?;
    let shadow = scene("shadow", spv!("shadow.frag"), Blend::Shade)?;
    let lift = scene("lift", spv!("lift.frag"), Blend::Over)?;
    let lift_distance = scene("lift distance", spv!("lift.frag"), Blend::Distance)?;
    let ground_distance = scene("ground distance", spv!("surface.frag"), Blend::Distance)?;
    let rain = pipelines.pipeline(&PipelineSpec {
        label: "rain", vertex: spv!("rain.vert"), fragment: spv!("rain.frag"), target: HALF, scene: Some((DEPTH, samples)), constant: None, blend: Blend::Over,
    })?;
    let mut matte = |label, vertex: &[u8], fragment: &[u8], blend| {
        pipelines.pipeline(&PipelineSpec { label, vertex, fragment, target: BYTES, scene: Some((DEPTH, samples)), constant: None, blend })
    };
    let matte_ground = matte("matte ground", spv!("scene.vert"), spv!("surface.frag"), Blend::Hide)?;
    let matte_edge = matte("matte edge", spv!("scene.vert"), spv!("edge.frag"), Blend::Replace)?;
    let matte_window = matte("matte window", spv!("scene.vert"), spv!("window.frag"), Blend::Replace)?;
    let matte_lift = matte("matte lift", spv!("scene.vert"), spv!("lift.frag"), Blend::Cover)?;
    let matte_rain = matte("matte rain", spv!("rain.vert"), spv!("rain.frag"), Blend::Cover)?;
    let mut post = |label, fragment: &[u8], target, constant| {
        pipelines.pipeline(&PipelineSpec { label, vertex: spv!("post.vert"), fragment, target, scene: None, constant, blend: Blend::Replace })
    };
    Ok(Shaders {
        surface,
        edge,
        window,
        shadow,
        lift,
        lift_distance,
        rain,
        coc: post("coc", spv!("coc.frag"), HALF, None)?,
        depth_viz: post("depth viz", spv!("depth_viz.frag"), HALF, None)?,
        coc_viz: post("coc viz", spv!("coc_viz.frag"), HALF, None)?,
        dof: post("depth of field", spv!("dof.frag"), HALF, Some(taps as u32))?,
        bloom_prefilter: post("bloom prefilter", spv!("bloom_prefilter.frag"), HALF, None)?,
        bloom_down: post("bloom down", spv!("bloom_down.frag"), HALF, None)?,
        bloom_up: post("bloom up", spv!("bloom_up.frag"), HALF, None)?,
        final_grade: post("final", spv!("final.frag"), BYTES, None)?,
        copy: post("copy", spv!("copy.frag"), BYTES, None)?,
        ground_distance,
        matte_ground,
        matte_edge,
        matte_window,
        matte_lift,
        matte_rain,
        dof_matte: post("depth of field with matte", spv!("dof_matte.frag"), HALF, Some(taps as u32))?,
        final_matte: post("final with matte", spv!("final_matte.frag"), BYTES, None)?,
    })
}

fn create_mesh(gpu: &Arc<Gpu>, vertices: &[Vertex], indices: &[u32]) -> Result<Mesh, StageError> {
    Ok(Mesh {
        vertices: Buffer::with_data(gpu, vertices, vk::BufferUsageFlags::VERTEX_BUFFER)?,
        indices: Buffer::with_data(gpu, indices, vk::BufferUsageFlags::INDEX_BUFFER)?,
    })
}

fn create_drops(gpu: &Arc<Gpu>) -> Result<Mesh, StageError> {
    let indices: Vec<u32> = (0..MAX_RAIN as u32).flat_map(|quad| geometry::QUAD_INDICES.map(|i| quad * 4 + i)).collect();
    Ok(Mesh {
        vertices: Buffer::new(gpu, MAX_RAIN * 4 * size_of::<Vertex>(), vk::BufferUsageFlags::VERTEX_BUFFER)?,
        indices: Buffer::with_data(gpu, &indices, vk::BufferUsageFlags::INDEX_BUFFER)?,
    })
}

fn create_matte(gpu: &Arc<Gpu>, width: u32, height: u32, samples: vk::SampleCountFlags) -> Result<Matte, StageError> {
    use vk::ImageUsageFlags as Usage;
    let one = vk::SampleCountFlags::TYPE_1;
    let size = (width, height);
    Ok(Matte {
        msaa: (samples != one).then(|| Image::new(gpu, size, 1, BYTES, samples, Usage::COLOR_ATTACHMENT)).transpose()?,
        image: Image::new(gpu, size, 1, BYTES, one, Usage::COLOR_ATTACHMENT | Usage::SAMPLED)?,
    })
}

fn create_targets(gpu: &Arc<Gpu>, width: u32, height: u32, samples: vk::SampleCountFlags) -> Result<Targets, StageError> {
    use vk::ImageUsageFlags as Usage;
    let one = vk::SampleCountFlags::TYPE_1;
    // A target `1/part` of the size, which later passes sample.
    let part = |part: u32| {
        Image::new(gpu, (width.div_ceil(part), height.div_ceil(part)), 1, HALF, one, Usage::COLOR_ATTACHMENT | Usage::SAMPLED)
    };
    let size = (width, height);
    Ok(Targets {
        scene_msaa: (samples != one).then(|| Image::new(gpu, size, 1, HALF, samples, Usage::COLOR_ATTACHMENT)).transpose()?,
        depth: Image::new(gpu, size, 1, DEPTH, samples, Usage::DEPTH_STENCIL_ATTACHMENT)?,
        scene: part(1)?,
        coc: part(1)?,
        depth_viz: part(1)?,
        coc_viz: part(1)?,
        dof: part(1)?,
        bloom_quarter: part(4)?,
        bloom_eighth: part(8)?,
        bloom_sixteenth: part(16)?,
        bloom_eighth_up: part(8)?,
        bloom_out: part(4)?,
        final_u8: Image::new(gpu, size, 1, BYTES, one, Usage::COLOR_ATTACHMENT | Usage::SAMPLED | Usage::TRANSFER_SRC)?,
    })
}
