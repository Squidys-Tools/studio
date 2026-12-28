// The UI's Vulkan renderer: a list of quads per frame, drawn with one pipeline to a window
// or, for a screenshot, to an image. It needs Vulkan 1.3, as the film's stage does.
package gfx

import "base:runtime"
import "core:dynlib"
import "core:fmt"
import "core:slice"
import "core:strings"
import SDL "vendor:sdl3"
import vk "vendor:vulkan"

// What the window or the screenshot holds. Not an sRGB format, because quads blend on
// encoded values, as CSS does.
FORMAT :: vk.Format.B8G8R8A8_UNORM

// Frames the CPU may record ahead of the GPU.
FRAMES :: 2

Buffer :: struct {
	handle: vk.Buffer,
	memory: vk.DeviceMemory,
	size:   int,
	mapped: [^]byte,
}

// What one frame in flight owns, reusable once its fence signals.
Frame :: struct {
	pool:      vk.CommandPool,
	cmd:       vk.CommandBuffer,
	done:      vk.Fence,
	acquired:  vk.Semaphore,
	instances: Buffer,
	// Freed when the frame is done, because the GPU may still read them.
	buffers:   [dynamic]Buffer,
	textures:  [dynamic]Texture,
}

Target :: struct {
	image: vk.Image,
	view:  vk.ImageView,
	// Signalled when the image is drawn, for the present that shows it.
	drawn: vk.Semaphore,
}

Renderer :: struct {
	library:         dynlib.Library,
	instance:        vk.Instance,
	messenger:       vk.DebugUtilsMessengerEXT,
	physical:        vk.PhysicalDevice,
	adapter:         string,
	device:          vk.Device,
	family:          u32,
	queue:           vk.Queue,
	set_layout:      vk.DescriptorSetLayout,
	pipeline_layout: vk.PipelineLayout,
	pipeline:        vk.Pipeline,
	sampler:         vk.Sampler,
	frames:          [FRAMES]Frame,
	frame:           int,
	window:          ^SDL.Window, // nil when drawing to an image
	surface:         vk.SurfaceKHR,
	swapchain:       vk.SwapchainKHR,
	targets:         [dynamic]Target,
	offscreen:       vk.DeviceMemory,
	width, height:   int,
	stale:           bool, // the swapchain no longer fits the window
	uploads:         [dynamic]Upload,
	quads:           [dynamic]Quad,
	batches:         [dynamic]Batch,
	clips:           [dynamic][4]f32,
	atlas:           Atlas,
}

@(private)
validation_problems: int

// How many problems the validation layers reported.
problems :: proc() -> int {
	return validation_problems
}

@(private)
check :: proc(result: vk.Result, what: string, loc := #caller_location) {
	if result != .SUCCESS {
		fmt.panicf("vulkan: %s: %v", what, result, loc = loc)
	}
}

@(private)
on_message :: proc "system" (
	severity: vk.DebugUtilsMessageSeverityFlagsEXT,
	types: vk.DebugUtilsMessageTypeFlagsEXT,
	data: ^vk.DebugUtilsMessengerCallbackDataEXT,
	user: rawptr,
) -> b32 {
	context = runtime.default_context()
	validation_problems += 1
	fmt.eprintfln("vulkan: %s", data.pMessage)
	return false
}

// Make a renderer for `window`, or, without one, for a `width` by `height` image. `validate`
// turns on the validation layers. On failure `error` says what is missing.
create :: proc(window: ^SDL.Window, width, height: int, validate: bool) -> (r: ^Renderer, error: string) {
	r = new(Renderer)
	r.window, r.width, r.height = window, width, height
	LIBRARY :: "vulkan-1.dll" when ODIN_OS == .Windows else "libvulkan.so.1"
	found: bool
	if r.library, found = dynlib.load_library(LIBRARY); !found {
		return nil, "There is no Vulkan driver on this computer. Install your graphics card's driver."
	}
	get_instance_proc, _ := dynlib.symbol_address(r.library, "vkGetInstanceProcAddr")
	vk.load_proc_addresses_global(get_instance_proc)

	extensions := make([dynamic]cstring, context.temp_allocator)
	if window != nil {
		count: SDL.Uint32
		names := SDL.Vulkan_GetInstanceExtensions(&count)
		append(&extensions, ..names[:count])
	}
	layers: []cstring
	if validate {
		append(&extensions, vk.EXT_DEBUG_UTILS_EXTENSION_NAME)
		layers = slice.clone([]cstring{"VK_LAYER_KHRONOS_validation"}, context.temp_allocator)
	}
	result := vk.CreateInstance(
		&{
			sType = .INSTANCE_CREATE_INFO,
			pApplicationInfo = &{sType = .APPLICATION_INFO, pApplicationName = "studio", apiVersion = vk.API_VERSION_1_3},
			enabledExtensionCount = u32(len(extensions)),
			ppEnabledExtensionNames = raw_data(extensions),
			enabledLayerCount = u32(len(layers)),
			ppEnabledLayerNames = raw_data(layers),
		},
		nil,
		&r.instance,
	)
	if result != .SUCCESS {
		return nil, fmt.aprintf("Vulkan does not start: %v", result)
	}
	vk.load_proc_addresses_instance(r.instance)
	if validate {
		check(
			vk.CreateDebugUtilsMessengerEXT(
				r.instance,
				&{
					sType = .DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
					messageSeverity = {.WARNING, .ERROR},
					messageType = {.GENERAL, .VALIDATION, .PERFORMANCE},
					pfnUserCallback = on_message,
				},
				nil,
				&r.messenger,
			),
			"make the validation messenger",
		)
	}
	if window != nil && !SDL.Vulkan_CreateSurface(window, r.instance, nil, &r.surface) {
		return nil, fmt.aprintf("Vulkan cannot draw to the window: %s", SDL.GetError())
	}
	if !pick_device(r) {
		return nil, "No graphics driver here has Vulkan 1.3. Update your graphics card's driver."
	}
	make_device(r)
	make_pipeline(r)
	for &f in r.frames {
		check(
			vk.CreateCommandPool(r.device, &{sType = .COMMAND_POOL_CREATE_INFO, flags = {.TRANSIENT}, queueFamilyIndex = r.family}, nil, &f.pool),
			"make a command pool",
		)
		check(
			vk.AllocateCommandBuffers(
				r.device,
				&{sType = .COMMAND_BUFFER_ALLOCATE_INFO, commandPool = f.pool, level = .PRIMARY, commandBufferCount = 1},
				&f.cmd,
			),
			"make a command buffer",
		)
		check(vk.CreateFence(r.device, &{sType = .FENCE_CREATE_INFO, flags = {.SIGNALED}}, nil, &f.done), "make a fence")
		check(vk.CreateSemaphore(r.device, &{sType = .SEMAPHORE_CREATE_INFO}, nil, &f.acquired), "make a semaphore")
	}
	if window == nil {
		make_offscreen(r)
	} else {
		make_swapchain(r)
	}
	atlas_init(r)
	return r, ""
}

destroy :: proc(r: ^Renderer) {
	vk.DeviceWaitIdle(r.device)
	for u in r.uploads {
		destroy_buffer(r, u.staging)
	}
	atlas_destroy(r)
	for &f in r.frames {
		release(r, &f)
		destroy_buffer(r, f.instances)
		vk.DestroyFence(r.device, f.done, nil)
		vk.DestroySemaphore(r.device, f.acquired, nil)
		vk.DestroyCommandPool(r.device, f.pool, nil)
		delete(f.buffers)
		delete(f.textures)
	}
	destroy_targets(r)
	if r.swapchain != 0 {
		vk.DestroySwapchainKHR(r.device, r.swapchain, nil)
	}
	vk.DestroyPipeline(r.device, r.pipeline, nil)
	vk.DestroyPipelineLayout(r.device, r.pipeline_layout, nil)
	vk.DestroyDescriptorSetLayout(r.device, r.set_layout, nil)
	vk.DestroySampler(r.device, r.sampler, nil)
	vk.DestroyDevice(r.device, nil)
	if r.surface != 0 {
		vk.DestroySurfaceKHR(r.instance, r.surface, nil)
	}
	if r.messenger != 0 {
		vk.DestroyDebugUtilsMessengerEXT(r.instance, r.messenger, nil)
	}
	vk.DestroyInstance(r.instance, nil)
	dynlib.unload_library(r.library)
	delete(r.targets)
	delete(r.uploads)
	delete(r.quads)
	delete(r.batches)
	delete(r.clips)
	delete(r.adapter)
	free(r)
}

// The best adapter with Vulkan 1.3 that can draw to the window: a graphics card before a
// processor's own graphics, and those before a software driver.
@(private)
pick_device :: proc(r: ^Renderer) -> bool {
	count: u32
	vk.EnumeratePhysicalDevices(r.instance, &count, nil)
	devices := make([]vk.PhysicalDevice, count, context.temp_allocator)
	vk.EnumeratePhysicalDevices(r.instance, &count, raw_data(devices))
	best := 0
	for device in devices[:count] {
		properties: vk.PhysicalDeviceProperties
		vk.GetPhysicalDeviceProperties(device, &properties)
		if properties.apiVersion < vk.API_VERSION_1_3 || (r.window != nil && !has_swapchain(device)) {
			continue
		}
		score: int
		#partial switch properties.deviceType {
		case .DISCRETE_GPU:
			score = 4
		case .INTEGRATED_GPU:
			score = 3
		case .VIRTUAL_GPU:
			score = 2
		case:
			score = 1
		}
		if score <= best {
			continue
		}
		family, ok := graphics_family(r, device)
		if !ok {
			continue
		}
		best = score
		r.physical, r.family = device, family
		delete(r.adapter)
		r.adapter = strings.clone_from_cstring(cstring(raw_data(properties.deviceName[:])))
	}
	return best > 0
}

@(private)
has_swapchain :: proc(device: vk.PhysicalDevice) -> bool {
	count: u32
	vk.EnumerateDeviceExtensionProperties(device, nil, &count, nil)
	extensions := make([]vk.ExtensionProperties, count, context.temp_allocator)
	vk.EnumerateDeviceExtensionProperties(device, nil, &count, raw_data(extensions))
	for &e in extensions[:count] {
		if cstring(raw_data(e.extensionName[:])) == vk.KHR_SWAPCHAIN_EXTENSION_NAME {
			return true
		}
	}
	return false
}

@(private)
graphics_family :: proc(r: ^Renderer, device: vk.PhysicalDevice) -> (family: u32, ok: bool) {
	count: u32
	vk.GetPhysicalDeviceQueueFamilyProperties(device, &count, nil)
	families := make([]vk.QueueFamilyProperties, count, context.temp_allocator)
	vk.GetPhysicalDeviceQueueFamilyProperties(device, &count, raw_data(families))
	for f, i in families[:count] {
		if .GRAPHICS not_in f.queueFlags {
			continue
		}
		presents: b32 = true
		if r.surface != 0 {
			vk.GetPhysicalDeviceSurfaceSupportKHR(device, u32(i), r.surface, &presents)
		}
		if presents {
			return u32(i), true
		}
	}
	return 0, false
}

@(private)
make_device :: proc(r: ^Renderer) {
	priority: f32 = 1
	extension: cstring = vk.KHR_SWAPCHAIN_EXTENSION_NAME
	features := vk.PhysicalDeviceVulkan13Features {
		sType            = .PHYSICAL_DEVICE_VULKAN_1_3_FEATURES,
		synchronization2 = true,
		dynamicRendering = true,
	}
	check(
		vk.CreateDevice(
			r.physical,
			&{
				sType = .DEVICE_CREATE_INFO,
				pNext = &features,
				queueCreateInfoCount = 1,
				pQueueCreateInfos = &vk.DeviceQueueCreateInfo {
					sType = .DEVICE_QUEUE_CREATE_INFO,
					queueFamilyIndex = r.family,
					queueCount = 1,
					pQueuePriorities = &priority,
				},
				enabledExtensionCount = 1 if r.window != nil else 0,
				ppEnabledExtensionNames = &extension,
			},
			nil,
			&r.device,
		),
		"open the graphics device",
	)
	vk.load_proc_addresses_device(r.device)
	vk.GetDeviceQueue(r.device, r.family, 0, &r.queue)
}

@(private)
make_pipeline :: proc(r: ^Renderer) {
	check(
		vk.CreateSampler(
			r.device,
			&{
				sType = .SAMPLER_CREATE_INFO,
				magFilter = .LINEAR,
				minFilter = .LINEAR,
				addressModeU = .CLAMP_TO_EDGE,
				addressModeV = .CLAMP_TO_EDGE,
				addressModeW = .CLAMP_TO_EDGE,
			},
			nil,
			&r.sampler,
		),
		"make the sampler",
	)
	bindings := [2]vk.DescriptorSetLayoutBinding {
		{binding = 0, descriptorType = .SAMPLED_IMAGE, descriptorCount = 1, stageFlags = {.FRAGMENT}},
		{binding = 1, descriptorType = .SAMPLER, descriptorCount = 1, stageFlags = {.FRAGMENT}, pImmutableSamplers = &r.sampler},
	}
	check(
		vk.CreateDescriptorSetLayout(
			r.device,
			&{sType = .DESCRIPTOR_SET_LAYOUT_CREATE_INFO, bindingCount = len(bindings), pBindings = raw_data(&bindings)},
			nil,
			&r.set_layout,
		),
		"make the descriptor layout",
	)
	push := vk.PushConstantRange {
		stageFlags = {.VERTEX},
		size       = size_of([2]f32),
	}
	check(
		vk.CreatePipelineLayout(
			r.device,
			&{
				sType = .PIPELINE_LAYOUT_CREATE_INFO,
				setLayoutCount = 1,
				pSetLayouts = &r.set_layout,
				pushConstantRangeCount = 1,
				pPushConstantRanges = &push,
			},
			nil,
			&r.pipeline_layout,
		),
		"make the pipeline layout",
	)

	shader :: proc(r: ^Renderer, code: []byte) -> (module: vk.ShaderModule) {
		// SPIR-V is a list of words, and #load gives bytes at any address.
		words := make([]u32, len(code) / 4, context.temp_allocator)
		copy(slice.to_bytes(words), code)
		check(
			vk.CreateShaderModule(r.device, &{sType = .SHADER_MODULE_CREATE_INFO, codeSize = len(code), pCode = raw_data(words)}, nil, &module),
			"load a shader",
		)
		return
	}
	vertex := shader(r, #load("shaders/spv/quad.vert.spv"))
	fragment := shader(r, #load("shaders/spv/quad.frag.spv"))
	defer vk.DestroyShaderModule(r.device, vertex, nil)
	defer vk.DestroyShaderModule(r.device, fragment, nil)
	stages := [2]vk.PipelineShaderStageCreateInfo {
		{sType = .PIPELINE_SHADER_STAGE_CREATE_INFO, stage = {.VERTEX}, module = vertex, pName = "main"},
		{sType = .PIPELINE_SHADER_STAGE_CREATE_INFO, stage = {.FRAGMENT}, module = fragment, pName = "main"},
	}
	attributes := [6]vk.VertexInputAttributeDescription {
		{location = 0, format = .R32G32B32A32_SFLOAT, offset = u32(offset_of(Quad, rect))},
		{location = 1, format = .R32G32B32A32_SFLOAT, offset = u32(offset_of(Quad, uv))},
		{location = 2, format = .R32G32B32A32_SFLOAT, offset = u32(offset_of(Quad, clip))},
		{location = 3, format = .R8G8B8A8_UNORM, offset = u32(offset_of(Quad, fill))},
		{location = 4, format = .R8G8B8A8_UNORM, offset = u32(offset_of(Quad, edge))},
		{location = 5, format = .R32G32B32A32_SFLOAT, offset = u32(offset_of(Quad, radius))},
	}
	dynamic_states := [2]vk.DynamicState{.VIEWPORT, .SCISSOR}
	format := FORMAT
	rendering := vk.PipelineRenderingCreateInfo {
		sType                   = .PIPELINE_RENDERING_CREATE_INFO,
		colorAttachmentCount    = 1,
		pColorAttachmentFormats = &format,
	}
	check(
		vk.CreateGraphicsPipelines(
			r.device,
			0,
			1,
			&vk.GraphicsPipelineCreateInfo {
				sType = .GRAPHICS_PIPELINE_CREATE_INFO,
				pNext = &rendering,
				stageCount = len(stages),
				pStages = raw_data(&stages),
				pVertexInputState = &{
					sType = .PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
					vertexBindingDescriptionCount = 1,
					pVertexBindingDescriptions = &vk.VertexInputBindingDescription{stride = size_of(Quad), inputRate = .INSTANCE},
					vertexAttributeDescriptionCount = len(attributes),
					pVertexAttributeDescriptions = raw_data(&attributes),
				},
				pInputAssemblyState = &{sType = .PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, topology = .TRIANGLE_STRIP},
				pViewportState = &{sType = .PIPELINE_VIEWPORT_STATE_CREATE_INFO, viewportCount = 1, scissorCount = 1},
				pRasterizationState = &{sType = .PIPELINE_RASTERIZATION_STATE_CREATE_INFO, polygonMode = .FILL, lineWidth = 1},
				pMultisampleState = &{sType = .PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, rasterizationSamples = {._1}},
				pColorBlendState = &{
					sType = .PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
					attachmentCount = 1,
					pAttachments = &vk.PipelineColorBlendAttachmentState {
						blendEnable = true,
						srcColorBlendFactor = .ONE,
						dstColorBlendFactor = .ONE_MINUS_SRC_ALPHA,
						colorBlendOp = .ADD,
						srcAlphaBlendFactor = .ONE,
						dstAlphaBlendFactor = .ONE_MINUS_SRC_ALPHA,
						alphaBlendOp = .ADD,
						colorWriteMask = {.R, .G, .B, .A},
					},
				},
				pDynamicState = &{
					sType = .PIPELINE_DYNAMIC_STATE_CREATE_INFO,
					dynamicStateCount = len(dynamic_states),
					pDynamicStates = raw_data(&dynamic_states),
				},
				layout = r.pipeline_layout,
			},
			nil,
			&r.pipeline,
		),
		"make the pipeline",
	)
}

@(private)
allocate :: proc(r: ^Renderer, need: vk.MemoryRequirements, want: vk.MemoryPropertyFlags) -> (memory: vk.DeviceMemory) {
	properties: vk.PhysicalDeviceMemoryProperties
	vk.GetPhysicalDeviceMemoryProperties(r.physical, &properties)
	for type, i in properties.memoryTypes[:properties.memoryTypeCount] {
		if need.memoryTypeBits & (1 << u32(i)) == 0 || !(want <= type.propertyFlags) {
			continue
		}
		check(
			vk.AllocateMemory(r.device, &{sType = .MEMORY_ALLOCATE_INFO, allocationSize = need.size, memoryTypeIndex = u32(i)}, nil, &memory),
			"allocate graphics memory",
		)
		return
	}
	fmt.panicf("vulkan: no memory that is %v", want)
}

// A buffer the CPU writes or reads and the GPU copies from, to or draws from.
@(private)
make_buffer :: proc(r: ^Renderer, size: int, usage: vk.BufferUsageFlags) -> (b: Buffer) {
	b.size = size
	check(vk.CreateBuffer(r.device, &{sType = .BUFFER_CREATE_INFO, size = vk.DeviceSize(size), usage = usage}, nil, &b.handle), "make a buffer")
	need: vk.MemoryRequirements
	vk.GetBufferMemoryRequirements(r.device, b.handle, &need)
	b.memory = allocate(r, need, {.HOST_VISIBLE, .HOST_COHERENT})
	check(vk.BindBufferMemory(r.device, b.handle, b.memory, 0), "bind a buffer")
	check(vk.MapMemory(r.device, b.memory, 0, vk.DeviceSize(size), {}, cast(^rawptr)&b.mapped), "map a buffer")
	return
}

@(private)
destroy_buffer :: proc(r: ^Renderer, b: Buffer) {
	vk.DestroyBuffer(r.device, b.handle, nil)
	vk.FreeMemory(r.device, b.memory, nil)
}

@(private)
make_image :: proc(r: ^Renderer, format: vk.Format, width, height: int, usage: vk.ImageUsageFlags) -> (image: vk.Image, memory: vk.DeviceMemory, view: vk.ImageView) {
	check(
		vk.CreateImage(
			r.device,
			&{
				sType = .IMAGE_CREATE_INFO,
				imageType = .D2,
				format = format,
				extent = {u32(width), u32(height), 1},
				mipLevels = 1,
				arrayLayers = 1,
				samples = {._1},
				tiling = .OPTIMAL,
				usage = usage,
			},
			nil,
			&image,
		),
		"make an image",
	)
	need: vk.MemoryRequirements
	vk.GetImageMemoryRequirements(r.device, image, &need)
	memory = allocate(r, need, {.DEVICE_LOCAL})
	check(vk.BindImageMemory(r.device, image, memory, 0), "bind an image")
	view = make_view(r, image, format)
	return
}

@(private)
make_view :: proc(r: ^Renderer, image: vk.Image, format: vk.Format) -> (view: vk.ImageView) {
	check(
		vk.CreateImageView(
			r.device,
			&{sType = .IMAGE_VIEW_CREATE_INFO, image = image, viewType = .D2, format = format, subresourceRange = WHOLE},
			nil,
			&view,
		),
		"make an image view",
	)
	return
}

@(private)
WHOLE :: vk.ImageSubresourceRange {
	aspectMask = {.COLOR},
	levelCount = 1,
	layerCount = 1,
}

@(private)
make_offscreen :: proc(r: ^Renderer) {
	t: Target
	t.image, r.offscreen, t.view = make_image(r, FORMAT, r.width, r.height, {.COLOR_ATTACHMENT, .TRANSFER_SRC})
	append(&r.targets, t)
}

@(private)
make_swapchain :: proc(r: ^Renderer) {
	caps: vk.SurfaceCapabilitiesKHR
	check(vk.GetPhysicalDeviceSurfaceCapabilitiesKHR(r.physical, r.surface, &caps), "ask about the window")
	extent := caps.currentExtent
	if extent.width == max(u32) {
		// The window takes its size from the swapchain, as on Wayland.
		w, h: i32
		SDL.GetWindowSizeInPixels(r.window, &w, &h)
		extent.width = clamp(u32(w), caps.minImageExtent.width, caps.maxImageExtent.width)
		extent.height = clamp(u32(h), caps.minImageExtent.height, caps.maxImageExtent.height)
	}
	r.width, r.height = int(extent.width), int(extent.height)
	r.stale = false
	if r.width == 0 || r.height == 0 {
		// Minimized: there is nothing to draw to.
		return
	}
	count := caps.minImageCount + 1
	if caps.maxImageCount > 0 {
		count = min(count, caps.maxImageCount)
	}
	alpha := vk.CompositeAlphaFlagKHR.OPAQUE
	if alpha not_in caps.supportedCompositeAlpha {
		alpha = .INHERIT
	}
	old := r.swapchain
	check(
		vk.CreateSwapchainKHR(
			r.device,
			&{
				sType = .SWAPCHAIN_CREATE_INFO_KHR,
				surface = r.surface,
				minImageCount = count,
				imageFormat = FORMAT,
				imageColorSpace = .SRGB_NONLINEAR,
				imageExtent = extent,
				imageArrayLayers = 1,
				imageUsage = {.COLOR_ATTACHMENT},
				preTransform = caps.currentTransform,
				compositeAlpha = {alpha},
				presentMode = .FIFO,
				clipped = true,
				oldSwapchain = old,
			},
			nil,
			&r.swapchain,
		),
		"make the swapchain",
	)
	destroy_targets(r)
	vk.DestroySwapchainKHR(r.device, old, nil)
	vk.GetSwapchainImagesKHR(r.device, r.swapchain, &count, nil)
	images := make([]vk.Image, count, context.temp_allocator)
	vk.GetSwapchainImagesKHR(r.device, r.swapchain, &count, raw_data(images))
	for image in images {
		t := Target {
			image = image,
			view  = make_view(r, image, FORMAT),
		}
		check(vk.CreateSemaphore(r.device, &{sType = .SEMAPHORE_CREATE_INFO}, nil, &t.drawn), "make a semaphore")
		append(&r.targets, t)
	}
}

@(private)
destroy_targets :: proc(r: ^Renderer) {
	for t in r.targets {
		vk.DestroyImageView(r.device, t.view, nil)
		vk.DestroySemaphore(r.device, t.drawn, nil)
	}
	if r.offscreen != 0 {
		vk.DestroyImage(r.device, r.targets[0].image, nil)
		vk.FreeMemory(r.device, r.offscreen, nil)
	}
	clear(&r.targets)
}
