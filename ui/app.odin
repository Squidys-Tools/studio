package main

import "api"
import "core:encoding/json"
import "core:fmt"
import "core:math"
import "core:mem/virtual"
import "core:path/filepath"
import "core:strings"
import "core:time"
import "gfx"

Options :: struct {
	film:     string, // relative to the root, or absolute
	root:     string, // absolute
	pipe:     string,
	studio:   string,
	software: bool,
	at:       f64,
}

// The open film. What the server said about it lives in `memory`.
Film :: struct {
	path:     string, // empty when none is open
	title:    string,
	copy:     string, // the copy it films; empty for none
	duration: f64,
	fps:      f64,
	frames:   int,
	timeline: api.Timeline_Result,
	memory:   virtual.Arena,
	loaded:   bool, // it has a timeline
	problem:  string, // why its file does not load as it is now
}

Status :: enum {
	Starting,
	Ready,
	Stopped,
}

// The requests out on the control connection, one of a kind at a time.
Ask :: enum {
	Project,
	Timeline,
	Look,
	Sound,
	Edit,
}

Menu :: enum {
	None,
	Films,
	Copies,
}

App :: struct {
	options:        Options,
	link:           ^Link,
	status:         Status,
	trouble:        string, // why there is no server
	pending:        [Ask]u64, // the request's id, or 0

	project:        api.Project_List,
	project_memory: virtual.Arena,
	project_known:  bool,
	project_stale:  bool,

	film:           Film,
	revision:       int, // goes up when the film, its content or its copy changes
	timeline_stale: bool,
	changed_at:     f64, // when the film's file last changed
	frame:          int, // the playhead
	pass:           Pass,
	held:           bool, // the timeline is being dragged
	view:           Timeline_View,

	look:           api.Look_Frame,
	look_memory:    virtual.Arena,
	look_for:       [2]int, // the revision and frame `look` shows
	look_asked:     [2]int,

	cache:          Frame_Cache,
	shown:          Frame_Key, // the frame on screen, `has_shown` once there is one
	has_shown:      bool,
	frame_size:     [2]int, // how big a full frame is wanted, device px
	size_seen_at:   f64,
	target:         Frame_Key,
	moved_at:       f64,
	busy:           bool,
	busy_since:     f64,
	asked_at:       f64,
	full_seconds:   f64,
	frame_error:    string, // why the target does not render
	error_for:      Frame_Key,

	player:         Player,
	sound_stale:    bool,
	mixing:         bool, // a `sound.bounce` job is out
	silent:         bool, // never ask for sound

	editor:         Editor,

	menu:           Menu,
	menu_choice:    int, // the row the keys are on
	inspector_at:   f32, // how far it is scrolled
	started:        time.Tick,
}

now :: proc(app: ^App) -> f64 {
	return time.duration_seconds(time.tick_since(app.started))
}

app_init :: proc(app: ^App, options: Options) {
	app.options = options
	app.started = time.tick_now()
	app.link = link_start(options.pipe, options.studio, options.root)
}

// Start over with a new server after the last one stopped.
app_reconnect :: proc(app: ^App) {
	link_stop(app.link)
	app.link = link_start(app.options.pipe, app.options.studio, app.options.root)
	app.status, app.pending, app.busy, app.mixing = .Starting, {}, false, false
	editor_drop(&app.editor)
}

ask :: proc(app: ^App, what: Ask, method: string, params: any) {
	if id, ok := api.send(&app.link.control, method, params); ok {
		app.pending[what] = id
	}
	// Otherwise the server is gone, and the reader says so.
}

open_film :: proc(app: ^App, path: string) {
	item: api.Film_Item
	for f in app.project.films {
		if f.path == path {
			item = f
		}
	}
	title := item.title
	if title == "" {
		title = strings.trim_suffix(filepath.base(path), ".film.json")
	}
	old := app.film
	app.film = {
		path  = strings.clone(path),
		title = strings.clone(title),
		copy  = strings.clone(item.copy.? or_else ""),
	}
	delete(old.path)
	delete(old.title)
	delete(old.copy)
	delete(old.problem)
	virtual.arena_destroy(&old.memory)
	play_stop(app)
	editor_reset(&app.editor)
	app.pending[.Edit] = 0 // what it says is about the last film
	sound_unload(&app.player.sound)
	app.frame, app.view, app.has_shown, app.look, app.look_for = 0, {}, false, {}, {}
	content_changed(app)
	app.changed_at = min(f64)
}

set_copy :: proc(app: ^App, path: string) {
	if app.film.copy != path {
		delete(app.film.copy)
		app.film.copy = strings.clone(path)
		app.revision += 1
		app.player.blocked = nil
	}
}

// The film's file changed, or another film is open: everything about it is asked for again.
@(private = "file")
content_changed :: proc(app: ^App) {
	app.revision += 1
	app.changed_at = now(app)
	app.timeline_stale = true
	app.sound_stale = !app.silent
	app.player.blocked = nil
}

go_to :: proc(app: ^App, frame: int) {
	if app.film.loaded {
		app.frame = clamp(frame, 0, app.film.frames - 1)
		app.view = view_reveal(app.view, f64(app.frame) / app.film.fps, app.film.duration, app.film.fps)
	}
}

// Go to the start of the shot `by` shots on. Going back from inside a shot goes to its start.
go_to_shot :: proc(app: ^App, by: int) {
	shots := app.film.timeline.shots
	if len(shots) == 0 {
		return
	}
	first_frame :: proc(app: ^App, shot: api.Shot_Span) -> int {
		return int(math.ceil(shot.start * app.film.fps - 1e-6))
	}
	at := shot_at(shots, f64(app.frame) / app.film.fps)
	to := at + by
	if by < 0 && app.frame > first_frame(app, shots[at]) {
		to = at
	}
	if to >= len(shots) {
		go_to(app, app.film.frames - 1)
	} else {
		go_to(app, first_frame(app, shots[max(to, 0)]))
	}
}

// ---------------------------------------------------------------- what the server says

app_receive :: proc(app: ^App, r: ^gfx.Renderer) {
	for message in take_messages(app.link) {
		switch m in message {
		case Connected:
			app.status = .Ready
			app.project_stale = true
			if app.film.path != "" {
				content_changed(app)
			}
		case Failed:
			app.status = .Stopped
			delete(app.trouble)
			app.trouble = m.reason
		case Gone:
			app.status = .Stopped
			delete(app.trouble)
			app.trouble = strings.clone("The studio server stopped.")
		case Line:
			receive_line(app, m.bytes)
			delete(m.bytes)
		case Frame_Done:
			receive_frame(app, r, m)
			frame_done_delete(m)
		}
	}
}

@(private = "file")
receive_line :: proc(app: ^App, line: []byte) {
	header, ok := api.parse_header(line)
	if !ok {
		return
	}
	if header.method == "event" {
		event, _ := api.parse_event(line)
		switch event.kind {
		case "job.done", "job.failed", "job.cancelled":
			// The only job this connection starts, one at a time. Its last event can come
			// before the answer to the request.
			receive_sound(app, event)
		case "film.changed":
			if film, _ := event.film.?; film == app.film.path {
				content_changed(app)
			}
			// Its title or length may be new too.
			app.project_stale = true
		}
		return
	}
	id := header.id.? or_else 0
	for what in Ask {
		if app.pending[what] != id || id == 0 {
			continue
		}
		app.pending[what] = 0
		switch what {
		case .Project:
			receive_project(app, line)
		case .Timeline:
			receive_timeline(app, line)
		case .Look:
			receive_look(app, line)
		case .Edit:
			edit_receive(app, line)
		case .Sound:
			_, error := api.parse_result(line, api.Job_Started, context.temp_allocator)
			if error != "" {
				app.mixing = false
				play_sound_ready(app)
			}
		}
		return
	}
}

// Read an answer into a new arena, which takes the place of `memory` if it is a result.
@(private = "file")
receive :: proc(line: []byte, memory: ^virtual.Arena, $Result: typeid) -> (result: Result, error: string) {
	fresh: virtual.Arena
	result, error = api.parse_result(line, Result, virtual.arena_allocator(&fresh))
	if error != "" {
		error = strings.clone(error)
		virtual.arena_destroy(&fresh)
		return
	}
	virtual.arena_destroy(memory)
	memory^ = fresh
	return
}

@(private = "file")
receive_project :: proc(app: ^App, line: []byte) {
	project, error := receive(line, &app.project_memory, api.Project_List)
	defer delete(error)
	if error != "" {
		return
	}
	app.project, app.project_known = project, true
	for film in project.films {
		if film.path == app.film.path && film.problem == nil && film.title != app.film.title {
			delete(app.film.title)
			app.film.title = strings.clone(film.title)
		}
	}
	if app.options.film != "" && app.film.path == "" {
		open_film(app, app.options.film)
	}
}

@(private = "file")
receive_timeline :: proc(app: ^App, line: []byte) {
	film := &app.film
	timeline, error := receive(line, &film.memory, api.Timeline_Result)
	delete(film.problem)
	film.problem = error
	if error != "" {
		// Keep showing the film as it last loaded.
		return
	}
	first := !film.loaded
	whole := app.view.span >= film.duration
	film.timeline, film.loaded = timeline, true
	film.duration, film.fps = timeline.duration, timeline.fps
	film.frames = frame_count(film.duration, film.fps)
	app.view = view_all(film.duration) if first || whole else view_clamp(app.view, film.duration, film.fps)
	if first && app.options.at > 0 {
		app.frame = int(math.round(app.options.at * film.fps))
		app.options.at = 0
	}
	app.frame = clamp(app.frame, 0, film.frames - 1)
}

@(private = "file")
receive_sound :: proc(app: ^App, event: api.Event) {
	app.mixing = false
	if app.sound_stale {
		return // the film changed since; the next mix is asked for already
	}
	result, _ := event.result.(json.Object)
	if path, ok := result["path"].(json.String); ok {
		sound_load(&app.player.sound, server_path(app.link, path))
	}
	// Without a mix the film plays silent.
	play_sound_ready(app)
}

@(private = "file")
receive_look :: proc(app: ^App, line: []byte) {
	look, error := receive(line, &app.look_memory, api.Look_Result)
	defer delete(error)
	// Also when it failed, so it is not asked for again until something changes.
	app.look_for = app.look_asked
	if error == "" && len(look.frames) > 0 {
		app.look = look.frames[0]
	}
}

@(private = "file")
receive_frame :: proc(app: ^App, r: ^gfx.Renderer, done: Frame_Done) {
	app.busy = false
	playing := app.player.on && !app.held
	if done.key.revision != app.revision {
		// While something is dragged the film changes faster than frames come. One of the
		// film a moment ago still beats one from before that.
		newer := !app.has_shown || done.key.revision > app.shown.revision
		if !playing && newer && done.pixels != nil && done.key.index == app.frame && done.key.pass == app.pass {
			cache_put(&app.cache, r, done.key, gfx.texture_create(r, done.size.x, done.size.y, done.pixels), done.path)
			app.shown, app.has_shown = done.key, true
			cache_drop_before(&app.cache, r, app.revision, app.shown)
		}
		return
	}
	if playing {
		play_took(&app.player, now(app) - app.busy_since)
	}
	if done.error != "" && playing {
		// It stops when it gets there.
		app.player.blocked = min(done.key.index, app.player.blocked.? or_else done.key.index)
		return
	}
	if done.error != "" {
		delete(app.frame_error)
		app.frame_error = strings.clone(done.error)
		app.error_for = app.target
		return
	}
	if done.key.full && done.seconds > 0 {
		app.full_seconds = done.seconds
	}
	key := done.key
	if done.unchanged {
		return
	}
	if _, had := cache_get(&app.cache, key); had {
		// Asked again and it came out different: the copy it films changed, so every other
		// frame seen so far is out of date too.
		app.revision += 1
		app.target.revision = app.revision
		key.revision = app.revision
	}
	cache_put(&app.cache, r, key, gfx.texture_create(r, done.size.x, done.size.y, done.pixels), done.path)
	// While scrubbing, a frame that is a little behind is better than none. A preview of a
	// frame already sharp is not.
	sharp := app.has_shown && app.shown.full && app.shown.revision == key.revision && app.shown.index == app.target.index
	// Playing, a frame waits for its turn.
	if !playing && key.pass == app.pass && !(sharp && app.shown.pass == key.pass && !key.full) {
		app.shown, app.has_shown = key, true
	}
	cache_drop_before(&app.cache, r, app.revision, app.shown)
}

// ---------------------------------------------------------------- what to ask it

// Ask for whatever the screen lacks. Returns the seconds until it should be called again
// even if nothing happens, or a negative number.
app_ask :: proc(app: ^App) -> f64 {
	if app.status != .Ready {
		return -1
	}
	// What a change in the film only might have changed waits until no more follow.
	QUIET :: 0.7
	wait := app.changed_at + QUIET - now(app)
	quiet := wait <= 0
	return soonest(ask_all(app, quiet), -1 if quiet else wait)
}

@(private = "file")
ask_all :: proc(app: ^App, quiet: bool) -> f64 {
	if app.project_stale && app.pending[.Project] == 0 && (quiet || !app.project_known) {
		app.project_stale = false
		ask(app, .Project, api.PROJECT_LIST, api.No_Params{})
	}
	film := &app.film
	if film.path == "" {
		return -1
	}
	if app.timeline_stale && app.pending[.Timeline] == 0 {
		app.timeline_stale = false
		ask(app, .Timeline, api.FILM_TIMELINE, api.Film_Params{film = film.path})
	}
	if !film.loaded {
		return -1
	}
	edit_send(app)
	edit_settle(app)
	t := f64(app.frame) / film.fps
	wanted := [2]int{app.revision, app.frame}
	if app.look_for != wanted && app.pending[.Look] == 0 {
		app.look_asked = wanted
		ask(app, .Look, api.FILM_LOOK, api.Look_Params{film = film.path, t = json.Float(t)})
	}

	if app.sound_stale && !app.mixing && app.pending[.Sound] == 0 && (quiet || app.player.on) {
		app.sound_stale, app.mixing = false, true
		ask(app, .Sound, api.SOUND_BOUNCE, api.Bounce_Params{film = film.path})
	}

	at := now(app)
	if app.player.on && !app.held {
		key, wanted := play_frames(app)
		if wanted {
			ask_frame(app, key, at)
		}
		return -1
	}
	target := Frame_Key{app.revision, app.frame, app.pass, app.frame_size, true}
	if target != app.target {
		app.target, app.moved_at, app.asked_at = target, at, 0
	}
	full, have_full := cache_get(&app.cache, target)
	_, have_preview := cache_get(&app.cache, preview_key(target))
	if have_full {
		app.shown, app.has_shown = target, true
	} else if have_preview {
		app.shown, app.has_shown = preview_key(target), true
	}
	if app.frame_error != "" && app.error_for == target {
		// It failed; asking again says the same until something changes.
		return -1
	}
	key, now_, wait := next_frame(
		{
			target = target,
			have_full = have_full,
			have_preview = have_preview,
			busy = app.busy,
			held = app.held || app.editor.dragging,
			now = at,
			moved_at = app.moved_at,
			asked_at = app.asked_at,
			full_seconds = app.full_seconds,
		},
	)
	if !now_ {
		return wait
	}
	if key.full {
		app.asked_at = at
	}
	ask_frame(app, key, at, full.path if have_full else "")
	return -1
}

@(private = "file")
ask_frame :: proc(app: ^App, key: Frame_Key, at: f64, have := "") {
	app.busy, app.busy_since = true, at
	t := f64(key.index) / app.film.fps
	worker_ask(app.link, {key, app.film.path, app.film.copy, t, app.options.software, have})
}

// Whether the screen shows all it will for where the playhead is, for a screenshot.
app_settled :: proc(app: ^App) -> bool {
	if app.status == .Stopped {
		return true
	}
	if app.status == .Starting || !app.project_known || app.project_stale || app.timeline_stale || app.pending != {} {
		return false
	}
	if app.film.path == "" || (app.film.problem != "" && !app.film.loaded) {
		return true
	}
	failed := app.frame_error != "" && app.error_for == app.target
	return app.film.loaded && app.look_for == {app.revision, app.frame} && (failed || (app.has_shown && app.shown == app.target))
}

app_error :: proc(app: ^App) -> string {
	switch {
	case app.status == .Stopped:
		return app.trouble
	case app.film.problem != "":
		return app.film.problem
	case app.frame_error != "" && app.error_for == app.target:
		return app.frame_error
	}
	return ""
}

copy_name :: proc(app: ^App) -> string {
	if app.film.copy == "" {
		return "nothing"
	}
	for c in app.project.copies {
		if c.path == app.film.copy {
			return c.name
		}
	}
	return app.film.copy
}

duration_text :: proc(seconds: f64) -> string {
	whole := int(math.round(seconds))
	return fmt.tprintf("%d:%02d", whole / 60, whole % 60)
}
