package main

import "api"
import "core:c"
import "core:os"
import "core:strings"
import "core:sync"
import "core:thread"
import "core:time"
import "gfx"
import stbi "vendor:stb/image"

// What the stage can show: the finished frame, or one pass on the way to it.
Pass :: enum {
	Final,
	Scene,
	Depth,
	CoC,
	DoF,
	Bloom,
}

PASS_NAMES := [Pass]string {
	.Final = "final",
	.Scene = "scene",
	.Depth = "depth",
	.CoC   = "coc",
	.DoF   = "dof",
	.Bloom = "bloom",
}

// Scrubbing shows small frames with a rougher blur, and stopping sharpens the one it
// stopped on. One size for every window, because the server keeps a stage per size.
PREVIEW :: [2]int{960, 540}
PREVIEW_TAPS :: 32

// How long the playhead rests before its frame is rendered in full. Longer while the mouse
// is down, since it is about to move again and a full frame holds up the next preview.
SETTLE :: 0.12
SETTLE_HELD :: 0.4

// When full frames come this fast, previews gain nothing.
FAST :: 0.04

// How often the frame on show is asked for again, in case the copy it films changed. The
// server says when a film changes but not when a copy does; asking for a frame that is
// still current costs it a few file stats.
RECHECK :: 1.0

// GPU memory for frames already seen.
CACHE_BYTES :: 512 * 1024 * 1024

// A frame, by everything that made it. `revision` stands for the film's and copy's content.
Frame_Key :: struct {
	revision: int,
	index:    int,
	pass:     Pass,
	size:     [2]int,
	full:     bool,
}

Frame_Request :: struct {
	key:      Frame_Key,
	film:     string,
	copy:     string, // empty for none
	t:        f64,
	software: bool,
	// The file already on show. If the server names it again, nothing changed.
	have:     string,
}

Frame_Done :: struct {
	key:       Frame_Key,
	path:      string,
	pixels:    []byte, // RGBA; nil when unchanged or failed
	size:      [2]int,
	unchanged: bool,
	error:     string,
	seconds:   f64,
}

// The thread that asks for frames and decodes them.
Frame_Worker :: struct {
	client:  api.Client,
	thread:  ^thread.Thread,
	lock:    sync.Mutex,
	ready:   sync.Cond,
	request: Maybe(Frame_Request), // under `lock`
	stop:    bool, // under `lock`
}

worker_start :: proc(link: ^Link) {
	link.worker.thread = thread.create_and_start_with_poly_data(link, worker_run)
}

worker_stop :: proc(link: ^Link) {
	w := &link.worker
	sync.lock(&w.lock)
	w.stop = true
	sync.unlock(&w.lock)
	sync.cond_signal(&w.ready)
	thread.join(w.thread)
}

// Hand the worker a request, which it frees. It takes one at a time.
worker_ask :: proc(link: ^Link, request: Frame_Request) {
	w := &link.worker
	r := request
	r.film, r.copy, r.have = strings.clone(r.film), strings.clone(r.copy), strings.clone(r.have)
	sync.lock(&w.lock)
	w.request = r
	sync.unlock(&w.lock)
	sync.cond_signal(&w.ready)
}

@(private = "file")
worker_run :: proc(link: ^Link) {
	w := &link.worker
	for {
		sync.lock(&w.lock)
		for w.request == nil && !w.stop {
			sync.cond_wait(&w.ready, &w.lock)
		}
		if w.stop {
			sync.unlock(&w.lock)
			return
		}
		request := w.request.?
		w.request = nil
		sync.unlock(&w.lock)

		done, gone := fetch(link, request)
		delete(request.film)
		delete(request.copy)
		delete(request.have)
		free_all(context.temp_allocator)
		if gone {
			// The control connection's reader reports it.
			return
		}
		post(link, done)
	}
}

@(private = "file")
fetch :: proc(link: ^Link, request: Frame_Request) -> (done: Frame_Done, gone: bool) {
	started := time.tick_now()
	done.key = request.key
	params := api.Stage_Frame_Params {
		film     = request.film,
		t        = request.t,
		size     = {u32(request.key.size.x), u32(request.key.size.y)},
		software = request.software,
	}
	if request.copy != "" {
		params.twin = request.copy
	}
	if request.key.pass != .Final {
		params.pass = PASS_NAMES[request.key.pass]
	}
	if !request.key.full {
		params.taps = PREVIEW_TAPS
	}
	frame: api.Stage_Frame
	error: string
	frame, error, gone = api.call(&link.worker.client, api.STAGE_FRAME, params, api.Stage_Frame, context.temp_allocator)
	if gone {
		return
	}
	if error != "" {
		done.error = strings.clone(error)
		return
	}
	done.path = strings.clone(frame.path)
	done.unchanged = frame.path == request.have
	if !done.unchanged {
		full := frame.path
		if !os.is_absolute_path(full) {
			full = strings.concatenate({link.root, "/", frame.path}, context.temp_allocator)
		}
		data, err := os.read_entire_file(full, context.temp_allocator)
		w, h, channels: c.int
		pixels: [^]byte
		if err == nil {
			pixels = stbi.load_from_memory(raw_data(data), c.int(len(data)), &w, &h, &channels, 4)
		}
		if pixels == nil {
			done.error = strings.concatenate({"The frame's file does not open: ", full})
			return
		}
		done.pixels = pixels[:int(w) * int(h) * 4]
		done.size = {int(w), int(h)}
	}
	// What a frame the server had to render costs, not one it had on disk.
	done.seconds = 0 if frame.reused else time.duration_seconds(time.tick_since(started))
	return
}

frame_done_delete :: proc(done: Frame_Done) {
	delete(done.path)
	delete(done.error)
	if done.pixels != nil {
		stbi.image_free(raw_data(done.pixels))
	}
}

// ---------------------------------------------------------------- what to ask for

// What decides the next frame to ask for.
Frame_State :: struct {
	target:       Frame_Key, // the full frame that should be on show
	have_full:    bool,
	have_preview: bool,
	busy:         bool, // a request is out
	held:         bool, // the mouse is down on the timeline
	now:          f64, // s
	moved_at:     f64, // when the target last changed
	asked_at:     f64, // when the target was last asked for in full
	full_seconds: f64, // what the last full frame took to render; 0 when unknown
}

preview_key :: proc(full: Frame_Key) -> Frame_Key {
	key := full
	key.full, key.size = false, PREVIEW
	return key
}

// The frame to ask for now, if any; otherwise `wait` is the seconds until that can change by
// itself, or negative when only something new can change it.
next_frame :: proc(s: Frame_State) -> (key: Frame_Key, ask: bool, wait: f64) {
	switch {
	case s.busy || s.target.size.x <= 0 || s.target.size.y <= 0:
		return {}, false, -1
	case s.have_full:
		wait = s.asked_at + RECHECK - s.now
	case s.full_seconds > 0 && s.full_seconds < FAST:
		wait = 0
	case !s.have_preview:
		return preview_key(s.target), true, 0
	case:
		wait = s.moved_at + (SETTLE_HELD if s.held else SETTLE) - s.now
	}
	return s.target, wait <= 0, max(wait, 0)
}

// ---------------------------------------------------------------- frames seen

Cached_Frame :: struct {
	texture: gfx.Texture,
	path:    string,
	used:    u64,
}

Frame_Cache :: struct {
	frames: map[Frame_Key]Cached_Frame,
	bytes:  int,
	clock:  u64,
}

cache_get :: proc(cache: ^Frame_Cache, key: Frame_Key) -> (frame: ^Cached_Frame, ok: bool) {
	frame, ok = &cache.frames[key]
	if ok {
		cache.clock += 1
		frame.used = cache.clock
	}
	return
}

// Keep a frame, letting go of the least recently shown ones over the budget.
cache_put :: proc(cache: ^Frame_Cache, r: ^gfx.Renderer, key: Frame_Key, texture: gfx.Texture, path: string) {
	cache_drop(cache, r, key)
	cache.clock += 1
	cache.frames[key] = {texture, strings.clone(path), cache.clock}
	cache.bytes += texture.width * texture.height * 4
	for cache.bytes > CACHE_BYTES && len(cache.frames) > 1 {
		oldest: Frame_Key
		used := max(u64)
		for k, f in cache.frames {
			if f.used < used {
				oldest, used = k, f.used
			}
		}
		cache_drop(cache, r, oldest)
	}
}

cache_drop :: proc(cache: ^Frame_Cache, r: ^gfx.Renderer, key: Frame_Key) {
	frame, ok := cache.frames[key]
	if !ok {
		return
	}
	cache.bytes -= frame.texture.width * frame.texture.height * 4
	gfx.texture_destroy(r, frame.texture)
	delete(frame.path)
	delete_key(&cache.frames, key)
}

// Let go of every frame made from content before `revision`, but `keep`, which stays on
// show until its replacement comes.
cache_drop_before :: proc(cache: ^Frame_Cache, r: ^gfx.Renderer, revision: int, keep: Frame_Key) {
	old := make([dynamic]Frame_Key, context.temp_allocator)
	for key in cache.frames {
		if key.revision < revision && key != keep {
			append(&old, key)
		}
	}
	for key in old {
		cache_drop(cache, r, key)
	}
}

cache_clear :: proc(cache: ^Frame_Cache, r: ^gfx.Renderer) {
	for _, frame in cache.frames {
		gfx.texture_destroy(r, frame.texture)
		delete(frame.path)
	}
	delete(cache.frames)
	cache^ = {}
}
