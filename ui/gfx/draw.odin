package gfx

import "core:mem"
import "core:slice"
import vk "vendor:vulkan"

// sRGB with straight alpha, as CSS writes it.
Color :: [4]u8

// x, y, width and height in px, from the top left.
Rect :: struct {
	x, y, w, h: f32,
}

Kind :: enum {
	Box,
	Glyph,
	Image,
	Line,
}

// One instance as shaders/quad.vert.hlsl reads it.
@(private)
Quad :: struct {
	rect:   Rect,
	uv:     [4]f32,
	clip:   [4]f32,
	fill:   Color,
	edge:   Color,
	radius: f32,
	border: f32,
	soft:   f32,
	kind:   f32,
}

// Quads in a row that read the same texture.
@(private)
Batch :: struct {
	set:   vk.DescriptorSet,
	first: int,
	count: int,
}

Texture :: struct {
	width, height: int,
	image:         vk.Image,
	memory:        vk.DeviceMemory,
	view:          vk.ImageView,
	pool:          vk.DescriptorPool,
	set:           vk.DescriptorSet,
}

// Pixels on their way to a texture; they go up when the next frame is drawn.
@(private)
Upload :: struct {
	texture:    Texture,
	staging:    Buffer,
	x, y, w, h: int,
	fresh:      bool, // the texture has held nothing yet
}

// A texture of `pixels`: RGBA rows, or coverage bytes for `.R8_UNORM`.
texture_create :: proc(r: ^Renderer, width, height: int, pixels: []byte, format := vk.Format.R8G8B8A8_UNORM) -> (t: Texture) {
	t.width, t.height = width, height
	t.image, t.memory, t.view = make_image(r, format, width, height, {.SAMPLED, .TRANSFER_DST})
	size := vk.DescriptorPoolSize {
		type            = .SAMPLED_IMAGE,
		descriptorCount = 1,
	}
	sampler := vk.DescriptorPoolSize {
		type            = .SAMPLER,
		descriptorCount = 1,
	}
	sizes := [2]vk.DescriptorPoolSize{size, sampler}
	check(
		vk.CreateDescriptorPool(
			r.device,
			&{sType = .DESCRIPTOR_POOL_CREATE_INFO, maxSets = 1, poolSizeCount = len(sizes), pPoolSizes = raw_data(&sizes)},
			nil,
			&t.pool,
		),
		"make a descriptor pool",
	)
	check(
		vk.AllocateDescriptorSets(
			r.device,
			&{sType = .DESCRIPTOR_SET_ALLOCATE_INFO, descriptorPool = t.pool, descriptorSetCount = 1, pSetLayouts = &r.set_layout},
			&t.set,
		),
		"make a descriptor set",
	)
	info := vk.DescriptorImageInfo {
		imageView   = t.view,
		imageLayout = .SHADER_READ_ONLY_OPTIMAL,
	}
	vk.UpdateDescriptorSets(
		r.device,
		1,
		&vk.WriteDescriptorSet{sType = .WRITE_DESCRIPTOR_SET, dstSet = t.set, descriptorCount = 1, descriptorType = .SAMPLED_IMAGE, pImageInfo = &info},
		0,
		nil,
	)
	upload(r, t, 0, 0, width, height, pixels, true)
	return
}

@(private)
upload :: proc(r: ^Renderer, t: Texture, x, y, w, h: int, pixels: []byte, fresh := false) {
	staging := make_buffer(r, len(pixels), {.TRANSFER_SRC})
	mem.copy_non_overlapping(staging.mapped, raw_data(pixels), len(pixels))
	append(&r.uploads, Upload{t, staging, x, y, w, h, fresh})
}

// Let go of a texture once no frame in flight reads it. Call it between frames.
texture_destroy :: proc(r: ^Renderer, t: Texture) {
	#reverse for u, i in r.uploads {
		if u.texture.image == t.image {
			// It was never drawn, so its pixels need not go up.
			destroy_buffer(r, u.staging)
			ordered_remove(&r.uploads, i)
		}
	}
	// The last frame drawn may still read it, and those before it end first.
	append(&r.frames[(r.frame + FRAMES - 1) % FRAMES].textures, t)
}

@(private)
destroy_texture_now :: proc(r: ^Renderer, t: Texture) {
	vk.DestroyDescriptorPool(r.device, t.pool, nil)
	vk.DestroyImageView(r.device, t.view, nil)
	vk.DestroyImage(r.device, t.image, nil)
	vk.FreeMemory(r.device, t.memory, nil)
}

@(private)
release :: proc(r: ^Renderer, f: ^Frame) {
	for b in f.buffers {
		destroy_buffer(r, b)
	}
	for t in f.textures {
		destroy_texture_now(r, t)
	}
	clear(&f.buffers)
	clear(&f.textures)
}

// ---------------------------------------------------------------- drawing

// Draw only inside `rect`, and inside any clip around it, until `pop_clip`.
push_clip :: proc(r: ^Renderer, rect: Rect) {
	outer := clip_now(r)
	append(
		&r.clips,
		[4]f32{max(outer[0], rect.x), max(outer[1], rect.y), min(outer[2], rect.x + rect.w), min(outer[3], rect.y + rect.h)},
	)
}

pop_clip :: proc(r: ^Renderer) {
	pop(&r.clips)
}

@(private)
clip_now :: proc(r: ^Renderer) -> [4]f32 {
	return r.clips[len(r.clips) - 1] if len(r.clips) > 0 else {0, 0, f32(r.width), f32(r.height)}
}

@(private)
push :: proc(r: ^Renderer, set: vk.DescriptorSet, q: Quad) {
	q := q
	q.clip = clip_now(r)
	reach := q.soft + 1
	if q.rect.x - reach >= q.clip[2] ||
	   q.rect.y - reach >= q.clip[3] ||
	   q.rect.x + q.rect.w + reach <= q.clip[0] ||
	   q.rect.y + q.rect.h + reach <= q.clip[1] {
		return
	}
	last := len(r.batches) - 1
	// Only glyphs and images read a texture, so anything else joins the batch before it.
	reads := q.kind == f32(Kind.Glyph) || q.kind == f32(Kind.Image)
	if last < 0 || (reads && r.batches[last].set != set) {
		append(&r.batches, Batch{set = set, first = len(r.quads)})
		last += 1
	}
	r.batches[last].count += 1
	append(&r.quads, q)
}

// A box with rounded corners, a border inside its edge, and with `soft` an edge that fades
// over that many px each way, for a shadow.
box :: proc(r: ^Renderer, rect: Rect, fill: Color, radius: f32 = 0, border: f32 = 0, edge: Color = {}, soft: f32 = 0) {
	push(r, r.atlas.texture.set, Quad{rect = rect, fill = fill, edge = edge, radius = radius, border = border, soft = soft, kind = f32(Kind.Box)})
}

image :: proc(r: ^Renderer, rect: Rect, t: Texture, radius: f32 = 0, opacity: f32 = 1) {
	push(r, t.set, Quad{rect = rect, uv = {0, 0, 1, 1}, fill = {255, 255, 255, u8(opacity * 255 + 0.5)}, radius = radius, kind = f32(Kind.Image)})
}

// A line with round ends.
line :: proc(r: ^Renderer, a, b: [2]f32, width: f32, color: Color) {
	half := width / 2
	x, y := min(a.x, b.x) - half, min(a.y, b.y) - half
	rect := Rect{x, y, max(a.x, b.x) + half - x, max(a.y, b.y) + half - y}
	push(r, r.atlas.texture.set, Quad{rect = rect, uv = {a.x, a.y, b.x, b.y}, fill = color, radius = half, kind = f32(Kind.Line)})
}

// ---------------------------------------------------------------- frames

// Start a frame. False when there is nothing to draw to: the window is minimized. Quads
// drawn from here on show when `end` is called.
begin :: proc(r: ^Renderer) -> bool {
	f := &r.frames[r.frame]
	check(vk.WaitForFences(r.device, 1, &f.done, true, max(u64)), "wait for a frame")
	release(r, f)
	if r.window != nil && (r.stale || r.width == 0 || r.height == 0) {
		vk.DeviceWaitIdle(r.device)
		make_swapchain(r)
	}
	clear(&r.quads)
	clear(&r.batches)
	clear(&r.clips)
	return r.width > 0 && r.height > 0
}

// The window changed size, so the next frame needs a new swapchain.
resized :: proc(r: ^Renderer) {
	r.stale = true
}

// Draw the frame's quads over `background` and show it.
end :: proc(r: ^Renderer, background: Color) {
	f := &r.frames[r.frame]
	index: u32
	if r.window != nil {
		result := vk.AcquireNextImageKHR(r.device, r.swapchain, max(u64), f.acquired, 0, &index)
		if result == .ERROR_OUT_OF_DATE_KHR {
			// Nothing was acquired; the caller draws again with a new swapchain.
			r.stale = true
			return
		}
		if result == .SUBOPTIMAL_KHR {
			r.stale = true
		} else {
			check(result, "get an image to draw to")
		}
	}
	target := r.targets[index]
	check(vk.ResetFences(r.device, 1, &f.done), "reset a fence")
	check(vk.ResetCommandPool(r.device, f.pool, {}), "reset a command pool")
	check(vk.BeginCommandBuffer(f.cmd, &{sType = .COMMAND_BUFFER_BEGIN_INFO, flags = {.ONE_TIME_SUBMIT}}), "begin a frame")
	atlas_upload(r)
	record_uploads(r, f)

	if len(r.quads) > 0 {
		size := len(r.quads) * size_of(Quad)
		if f.instances.size < size {
			destroy_buffer(r, f.instances)
			f.instances = make_buffer(r, size * 2, {.VERTEX_BUFFER})
		}
		mem.copy_non_overlapping(f.instances.mapped, raw_data(r.quads), size)
	}

	barrier(f.cmd, target.image, .UNDEFINED, .COLOR_ATTACHMENT_OPTIMAL, {.COLOR_ATTACHMENT_OUTPUT}, {}, {.COLOR_ATTACHMENT_OUTPUT}, {.COLOR_ATTACHMENT_WRITE})
	area := vk.Rect2D {
		extent = {u32(r.width), u32(r.height)},
	}
	clear_to: vk.ClearValue
	for c, i in background {
		clear_to.color.float32[i] = f32(c) / 255
	}
	vk.CmdBeginRendering(
		f.cmd,
		&{
			sType = .RENDERING_INFO,
			renderArea = area,
			layerCount = 1,
			colorAttachmentCount = 1,
			pColorAttachments = &vk.RenderingAttachmentInfo {
				sType = .RENDERING_ATTACHMENT_INFO,
				imageView = target.view,
				imageLayout = .COLOR_ATTACHMENT_OPTIMAL,
				loadOp = .CLEAR,
				storeOp = .STORE,
				clearValue = clear_to,
			},
		},
	)
	if len(r.quads) > 0 {
		size := [2]f32{f32(r.width), f32(r.height)}
		offset: vk.DeviceSize
		vk.CmdBindPipeline(f.cmd, .GRAPHICS, r.pipeline)
		vk.CmdSetViewport(f.cmd, 0, 1, &vk.Viewport{width = size.x, height = size.y, maxDepth = 1})
		vk.CmdSetScissor(f.cmd, 0, 1, &area)
		vk.CmdPushConstants(f.cmd, r.pipeline_layout, {.VERTEX}, 0, size_of(size), &size)
		vk.CmdBindVertexBuffers(f.cmd, 0, 1, &f.instances.handle, &offset)
		for &b in r.batches {
			vk.CmdBindDescriptorSets(f.cmd, .GRAPHICS, r.pipeline_layout, 0, 1, &b.set, 0, nil)
			vk.CmdDraw(f.cmd, 4, u32(b.count), 0, u32(b.first))
		}
	}
	vk.CmdEndRendering(f.cmd)
	last: vk.ImageLayout = .PRESENT_SRC_KHR if r.window != nil else .TRANSFER_SRC_OPTIMAL
	barrier(f.cmd, target.image, .COLOR_ATTACHMENT_OPTIMAL, last, {.COLOR_ATTACHMENT_OUTPUT}, {.COLOR_ATTACHMENT_WRITE}, {.ALL_COMMANDS}, {.MEMORY_READ})
	check(vk.EndCommandBuffer(f.cmd), "record a frame")

	windowed: u32 = 1 if r.window != nil else 0
	check(
		vk.QueueSubmit2(
			r.queue,
			1,
			&vk.SubmitInfo2 {
				sType = .SUBMIT_INFO_2,
				waitSemaphoreInfoCount = windowed,
				pWaitSemaphoreInfos = &vk.SemaphoreSubmitInfo{sType = .SEMAPHORE_SUBMIT_INFO, semaphore = f.acquired, stageMask = {.COLOR_ATTACHMENT_OUTPUT}},
				commandBufferInfoCount = 1,
				pCommandBufferInfos = &vk.CommandBufferSubmitInfo{sType = .COMMAND_BUFFER_SUBMIT_INFO, commandBuffer = f.cmd},
				signalSemaphoreInfoCount = windowed,
				pSignalSemaphoreInfos = &vk.SemaphoreSubmitInfo{sType = .SEMAPHORE_SUBMIT_INFO, semaphore = target.drawn, stageMask = {.ALL_COMMANDS}},
			},
			f.done,
		),
		"draw a frame",
	)
	if r.window != nil {
		result := vk.QueuePresentKHR(
			r.queue,
			&{
				sType = .PRESENT_INFO_KHR,
				waitSemaphoreCount = 1,
				pWaitSemaphores = &target.drawn,
				swapchainCount = 1,
				pSwapchains = &r.swapchain,
				pImageIndices = &index,
			},
		)
		if result == .ERROR_OUT_OF_DATE_KHR || result == .SUBOPTIMAL_KHR {
			r.stale = true
		} else {
			check(result, "show a frame")
		}
	}
	r.frame = (r.frame + 1) % FRAMES
}

@(private)
barrier :: proc(
	cmd: vk.CommandBuffer,
	image: vk.Image,
	from, to: vk.ImageLayout,
	src: vk.PipelineStageFlags2,
	wrote: vk.AccessFlags2,
	dst: vk.PipelineStageFlags2,
	reads: vk.AccessFlags2,
) {
	vk.CmdPipelineBarrier2(
		cmd,
		&{
			sType = .DEPENDENCY_INFO,
			imageMemoryBarrierCount = 1,
			pImageMemoryBarriers = &vk.ImageMemoryBarrier2 {
				sType = .IMAGE_MEMORY_BARRIER_2,
				srcStageMask = src,
				srcAccessMask = wrote,
				dstStageMask = dst,
				dstAccessMask = reads,
				oldLayout = from,
				newLayout = to,
				srcQueueFamilyIndex = vk.QUEUE_FAMILY_IGNORED,
				dstQueueFamilyIndex = vk.QUEUE_FAMILY_IGNORED,
				image = image,
				subresourceRange = WHOLE,
			},
		},
	)
}

@(private)
record_uploads :: proc(r: ^Renderer, f: ^Frame) {
	for u in r.uploads {
		from: vk.ImageLayout = .UNDEFINED if u.fresh else .SHADER_READ_ONLY_OPTIMAL
		barrier(f.cmd, u.texture.image, from, .TRANSFER_DST_OPTIMAL, {.FRAGMENT_SHADER, .TRANSFER}, {}, {.TRANSFER}, {.TRANSFER_WRITE})
		vk.CmdCopyBufferToImage(
			f.cmd,
			u.staging.handle,
			u.texture.image,
			.TRANSFER_DST_OPTIMAL,
			1,
			&vk.BufferImageCopy {
				imageSubresource = {aspectMask = {.COLOR}, layerCount = 1},
				imageOffset = {i32(u.x), i32(u.y), 0},
				imageExtent = {u32(u.w), u32(u.h), 1},
			},
		)
		barrier(f.cmd, u.texture.image, .TRANSFER_DST_OPTIMAL, .SHADER_READ_ONLY_OPTIMAL, {.TRANSFER}, {.TRANSFER_WRITE}, {.FRAGMENT_SHADER}, {.SHADER_SAMPLED_READ})
		append(&f.buffers, u.staging)
	}
	clear(&r.uploads)
}

// The last frame drawn without a window, as RGBA rows.
read_pixels :: proc(r: ^Renderer, allocator := context.allocator) -> []byte {
	assert(r.window == nil)
	check(vk.DeviceWaitIdle(r.device), "finish drawing")
	size := r.width * r.height * 4
	b := make_buffer(r, size, {.TRANSFER_DST})
	defer destroy_buffer(r, b)
	f := &r.frames[r.frame]
	check(vk.ResetCommandPool(r.device, f.pool, {}), "reset a command pool")
	check(vk.BeginCommandBuffer(f.cmd, &{sType = .COMMAND_BUFFER_BEGIN_INFO, flags = {.ONE_TIME_SUBMIT}}), "begin a copy")
	vk.CmdCopyImageToBuffer(
		f.cmd,
		r.targets[0].image,
		.TRANSFER_SRC_OPTIMAL,
		b.handle,
		1,
		&vk.BufferImageCopy{imageSubresource = {aspectMask = {.COLOR}, layerCount = 1}, imageExtent = {u32(r.width), u32(r.height), 1}},
	)
	check(vk.EndCommandBuffer(f.cmd), "record a copy")
	check(
		vk.QueueSubmit2(
			r.queue,
			1,
			&vk.SubmitInfo2 {
				sType = .SUBMIT_INFO_2,
				commandBufferInfoCount = 1,
				pCommandBufferInfos = &vk.CommandBufferSubmitInfo{sType = .COMMAND_BUFFER_SUBMIT_INFO, commandBuffer = f.cmd},
			},
			0,
		),
		"copy the frame",
	)
	check(vk.DeviceWaitIdle(r.device), "finish the copy")
	pixels := slice.clone(b.mapped[:size], allocator)
	for i := 0; i < size; i += 4 {
		pixels[i], pixels[i + 2] = pixels[i + 2], pixels[i]
	}
	return pixels
}
