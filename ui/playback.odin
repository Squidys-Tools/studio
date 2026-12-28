package main

import "core:fmt"
import "core:math"
import "core:strings"
import "gfx"
import SDL "vendor:sdl3"

// The film time now, from when it was last known. Between looks it runs on the computer's
// clock, because a sound card reports its place only in steps.
Clock :: struct {
	film: f64, // s
	at:   f64, // s, as `now` gives it
}

clock_time :: proc(c: Clock, now: f64) -> f64 {
	return c.film + now - c.at
}

// Bring the clock to what is heard: a little at a time, so the picture does not stutter, or
// at once when it is far off.
clock_follow :: proc(c: Clock, heard, now: f64) -> Clock {
	FAR :: 0.1
	t := clock_time(c, now)
	off := heard - t
	return {heard if abs(off) > FAR else t + off * 0.05, now}
}

// How many frames ahead of the playhead to have ready.
AHEAD :: 48

// Which frame to ask for while playing, as an offset into `have`, which says for the
// playhead's frame and those after it whether they are ready; -1 for none. `lead` is how
// many frames play while one renders. When that is more than one, take only every
// `lead`th, so those come in time and at an even pace, and the rest with time to spare.
next_play_frame :: proc(have: []bool, frame: int, lead: int) -> int {
	// Where nothing would come in time, a late frame still beats none.
	start := max(min(lead, len(have) - 1), 0)
	for i in start ..< len(have) {
		if !have[i] && (frame + i) % max(lead, 1) == 0 {
			return i
		}
	}
	for i in start ..< len(have) {
		if !have[i] {
			return i
		}
	}
	return -1
}

// ---------------------------------------------------------------- sound

// A mix in memory, and where in it the sound card is.
Sound :: struct {
	stream:     ^SDL.AudioStream, // nil without a mix or a sound card
	samples:    []byte,
	spec:       SDL.AudioSpec,
	buffer:     f64, // s the sound card takes at a time
	from:       f64, // film time of the first sample queued
	queued:     int, // bytes
	taken:      int, // of them, when last seen to grow
	taken_at:   f64,
	no_card:    bool,
}

@(private = "file")
bytes_per_second :: proc(s: ^Sound) -> int {
	return int(SDL.AUDIO_FRAMESIZE(s.spec)) * int(s.spec.freq)
}

// Take a mix from a WAV in place of the last one.
sound_load :: proc(s: ^Sound, path: string) {
	sound_unload(s)
	if s.no_card {
		return
	}
	if !SDL.InitSubSystem({.AUDIO}) {
		s.no_card = true
		return
	}
	data: [^]u8
	length: u32
	if !SDL.LoadWAV(strings.clone_to_cstring(path, context.temp_allocator), &s.spec, &data, &length) {
		return
	}
	s.stream = SDL.OpenAudioDeviceStream(SDL.AUDIO_DEVICE_DEFAULT_PLAYBACK, &s.spec, nil, nil)
	if s.stream == nil {
		// Playing is still worth it without.
		SDL.free(data)
		s.no_card = true
		return
	}
	s.samples = data[:length]
	card: SDL.AudioSpec
	frames: i32
	if SDL.GetAudioDeviceFormat(SDL.GetAudioStreamDevice(s.stream), &card, &frames) && card.freq > 0 {
		s.buffer = f64(frames) / f64(card.freq)
	}
}

sound_unload :: proc(s: ^Sound) {
	if s.stream != nil {
		SDL.DestroyAudioStream(s.stream)
		SDL.free(raw_data(s.samples))
	}
	s^ = {
		no_card = s.no_card,
	}
}

sound_play :: proc(s: ^Sound, from, now: f64, muted: bool) {
	if s.stream == nil {
		return
	}
	_ = SDL.ClearAudioStream(s.stream)
	size := int(SDL.AUDIO_FRAMESIZE(s.spec))
	start := clamp(int(from * f64(s.spec.freq)) * size, 0, len(s.samples))
	rest := s.samples[start:]
	s.from, s.queued, s.taken, s.taken_at = from, len(rest), 0, now
	_ = SDL.PutAudioStreamData(s.stream, raw_data(rest), i32(len(rest)))
	_ = SDL.FlushAudioStream(s.stream)
	sound_mute(s, muted)
	_ = SDL.ResumeAudioStreamDevice(s.stream)
}

sound_stop :: proc(s: ^Sound) {
	if s.stream != nil {
		_ = SDL.PauseAudioStreamDevice(s.stream)
		_ = SDL.ClearAudioStream(s.stream)
	}
	s.queued = 0
}

sound_mute :: proc(s: ^Sound, muted: bool) {
	if s.stream != nil {
		_ = SDL.SetAudioStreamGain(s.stream, 0 if muted else 1)
	}
}

// The film time coming out of the speakers. Not `ok` when there is no telling: no sound, its
// end, or a sound card that stopped taking any.
sound_heard :: proc(s: ^Sound, now: f64) -> (t: f64, ok: bool) {
	STALLED :: 0.5
	if s.stream == nil || s.queued == 0 {
		return 0, false
	}
	left := int(SDL.GetAudioStreamQueued(s.stream))
	if left <= 0 {
		return 0, false
	}
	if taken := s.queued - left; taken != s.taken {
		s.taken, s.taken_at = taken, now
	} else if now - s.taken_at > STALLED {
		return 0, false
	}
	// What the card took last is still on its way out.
	return s.from + max(f64(s.taken) / f64(bytes_per_second(s)) - s.buffer, 0), true
}

// ---------------------------------------------------------------- playing

Player :: struct {
	on:         bool,
	waiting:    bool, // for the sound, before it starts
	holding:    bool, // the playhead is being dragged
	loop:       bool,
	muted:      bool,
	clock:      Clock,
	frame:      int, // where it put the playhead; anywhere else, someone moved it
	blocked:    Maybe(int), // the first frame known not to render
	seconds:    f64, // what a frame takes to come, lately
	sound:      Sound,
	// The pictures shown, to say how many a second.
	shown:      Frame_Key,
	count:      int,
	counted_at: f64,
	rate:       int,
}

play_toggle :: proc(app: ^App) {
	p := &app.player
	if p.on {
		play_stop(app)
		return
	}
	if !app.film.loaded || app.status != .Ready {
		return
	}
	if app.frame >= app.film.frames - 1 {
		app.frame = 0
	}
	p.on, p.holding, p.blocked = true, false, nil
	p.count, p.counted_at, p.rate = 0, now(app), 0
	p.waiting = app.mixing || app.sound_stale
	play_from(app)
}

play_stop :: proc(app: ^App) {
	app.player.on = false
	sound_stop(&app.player.sound)
}

// Play from where the playhead is.
play_from :: proc(app: ^App) {
	p := &app.player
	t := f64(app.frame) / app.film.fps
	p.frame = app.frame
	p.clock = {t, now(app)}
	if !p.waiting {
		sound_play(&p.sound, t, p.clock.at, p.muted)
	}
}

play_mute :: proc(app: ^App) {
	app.player.muted = !app.player.muted
	sound_mute(&app.player.sound, app.player.muted)
}

// The mix came, or will not.
play_sound_ready :: proc(app: ^App) {
	p := &app.player
	if p.on {
		if !p.waiting {
			// It plays on from here in the new mix.
			app.frame = p.frame
		}
		p.waiting = false
		play_from(app)
	}
}

// Move the playhead to where the film has played to. Returns the seconds until the next
// frame is due, or a negative number.
play_update :: proc(app: ^App) -> (wait: f64) {
	p := &app.player
	if !p.on {
		return -1
	}
	if app.status != .Ready || !app.film.loaded {
		play_stop(app)
		return -1
	}
	if app.held {
		if !p.holding {
			p.holding = true
			sound_stop(&p.sound)
		}
		return -1
	}
	if p.holding || app.frame != p.frame {
		p.holding, p.blocked = false, nil
		p.count, p.counted_at, p.rate = 0, now(app), 0
		play_from(app)
	}
	if p.waiting {
		return -1 // the mix wakes it
	}
	film := &app.film
	at := now(app)
	if heard, ok := sound_heard(&p.sound, at); ok {
		p.clock = clock_follow(p.clock, heard, at)
	}
	t := clock_time(p.clock, at)
	frame := int(t * film.fps + 1e-6)
	if blocked, is := p.blocked.?; is && frame >= blocked && blocked < film.frames {
		// Rest on it, so the window says why.
		app.frame = blocked
		play_stop(app)
		return -1
	}
	if frame >= film.frames {
		if !p.loop {
			app.frame = film.frames - 1
			play_stop(app)
			return -1
		}
		app.frame, frame = 0, 0
		play_from(app)
		t = 0
	}
	if frame != app.frame {
		go_to(app, frame)
	}
	p.frame = app.frame
	if at - p.counted_at >= 1 {
		p.rate = int(math.round(f64(p.count) / (at - p.counted_at)))
		p.count, p.counted_at = 0, at
	}
	return max(f64(frame + 1) / film.fps - t, 0.001)
}

// The frame to play at `index`: at full size where the machine keeps up with those.
@(private = "file")
play_key :: proc(app: ^App, index: int) -> Frame_Key {
	full := Frame_Key{app.revision, index, app.pass, app.frame_size, true}
	return full if app.full_seconds > 0 && app.full_seconds < FAST else preview_key(full)
}

// Show the newest frame that is ready for where the film is, and choose the next to ask for.
play_frames :: proc(app: ^App) -> (key: Frame_Key, ask: bool) {
	p := &app.player
	ready :: proc(app: ^App, index: int) -> (key: Frame_Key, ok: bool) {
		full := Frame_Key{app.revision, index, app.pass, app.frame_size, true}
		if full in app.cache.frames {
			return full, true
		}
		return preview_key(full), preview_key(full) in app.cache.frames
	}
	for index := app.frame; index >= max(app.frame - AHEAD, 0); index -= 1 {
		if best, ok := ready(app, index); ok {
			app.shown, app.has_shown = best, true
			break
		}
	}
	if app.shown != p.shown {
		p.shown = app.shown
		p.count += 1
	}
	if app.busy || app.frame_size.x <= 0 {
		return
	}

	size := play_key(app, 0).size
	room := CACHE_BYTES / 2 / (size.x * size.y * 4)
	ahead := make([dynamic]bool, context.temp_allocator)
	for i in 0 ..< clamp(room, 2, AHEAD) {
		index := app.frame + i
		if index >= app.film.frames {
			if !p.loop {
				break
			}
			index %= app.film.frames
		}
		if blocked, is := p.blocked.?; is && index >= blocked {
			break
		}
		_, ok := ready(app, index)
		append(&ahead, ok)
	}
	// The frame on show can only be made ready before it starts.
	lead := 0 if p.waiting else max(int(math.ceil(p.seconds * app.film.fps)), 1)
	next := next_play_frame(ahead[:], app.frame, lead)
	if next < 0 {
		return
	}
	return play_key(app, (app.frame + next) % app.film.frames), true
}

// Note what a frame took to come, sooner when it was slow than when it was quick.
play_took :: proc(p: ^Player, seconds: f64) {
	p.seconds += (seconds - p.seconds) * (0.5 if seconds > p.seconds else 0.15)
}

// ---------------------------------------------------------------- controls

// Play, loop and sound, for the transport.
play_button :: proc(ui: ^Ui, app: ^App, rect: Rect) {
	if icon_button(ui, "play", rect, .Pause if app.player.on else .Play) {
		play_toggle(app)
	}
}

play_options :: proc(ui: ^Ui, app: ^App, loop, sound: Rect) {
	p := &app.player
	if icon_button(ui, "loop", loop, .Loop, on = p.loop) {
		p.loop = !p.loop
	}
	if icon_button(ui, "sound", sound, .Muted if p.muted else .Sound) {
		play_mute(app)
	}
}

// What the top bar says while playing.
play_status :: proc(app: ^App) -> (text: string, color: gfx.Color, ok: bool) {
	p := &app.player
	switch {
	case !p.on || p.holding:
		return
	case p.waiting:
		return "Mixing the sound…", ACCENT, true
	case p.rate == 0:
		return "Playing", ACCENT, true
	}
	return fmt.tprintf("Playing, %d fps", p.rate), ACCENT, true
}
