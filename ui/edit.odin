package main

import "api"
import "core:encoding/json"
import "core:fmt"
import "core:math"
import "core:strconv"
import "core:strings"

// Changing the film. Every change is a request to the server, which writes the film's file
// and answers with the ops that undo it; the window then shows the film as it now is.

// A change asked for. An adjustment gives fields of one frame new values, and the server
// finds what in the film to write (`film.adjust`).
Edit :: struct {
	kind:    enum {
		Adjust,
		Apply,
		Undo,
		Redo,
	},
	gesture: int, // changes made in one go, such as a drag, undo in one go
	frame:   int,
	fields:  [3]Field_Value,
	count:   int,
	ops:     string, // for Apply, owned
	note:    string, // for Apply, owned: what to say once it is done
}

Field_Value :: struct {
	name:  string, // interned
	value: f64,
}

// Ops that take the film back, or forward again.
Undo_Step :: struct {
	ops:     string,
	gesture: int,
}

// The start of a shot, or the end of the film, being dragged along the timeline.
Trim :: struct {
	on:     bool,
	sent:   bool, // let go; shown until the film comes back changed
	shot:   int, // whose start it is; one past the last for the film's end
	from:   f64, // s
	to:     f64,
	ripple: bool, // everything after moves along
	grip:   f64, // s from the pointer to the edge
}

// A number being typed over.
Typing :: struct {
	field: string, // empty when none is
	frame: int,
	text:  [24]u8,
	len:   int,
	caret: int,
	all:   bool, // all of it is selected
}

Editor :: struct {
	queue:      [dynamic]Edit, // not sent yet
	out:        Edit, // sent and not answered, while `pending[.Edit]`
	undo, redo: [dynamic]Undo_Step,
	gesture:    int,
	names:      strings.Intern,

	// What the changed fields read, until `look` says the same.
	values:     map[string]f64,
	values_at:  int, // the frame they are for

	grabbed:    bool, // a drag has begun to change something
	ready:      bool, // and `at` holds where it is
	at:         [3]f64, // the dragged values, unrounded
	mouse:      [2]f32, // where the drag has been taken into account to
	sliding:    bool, // the drag on the picture slides the camera instead of turning it
	wheel_at:   f64, // when the wheel last moved the camera
	wheel_for:  int, // in which frame
	wheel_to:   f64, // to what distance
	dragging:   bool, // something is being dragged now
	trim:       Trim,
	typing:     Typing,

	message:    string, // owned
	message_at: f64,
	message_is: enum {
		Note,
		Trouble,
	},
}

UNDO_STEPS :: 200
MESSAGE_SECONDS :: 6.0

// Forget everything about the film.
editor_reset :: proc(e: ^Editor) {
	editor_drop(e)
	steps_clear(&e.undo)
	steps_clear(&e.redo)
}

// Let go of whatever is under way.
editor_drop :: proc(e: ^Editor) {
	for edit in e.queue {
		edit_delete(edit)
	}
	clear(&e.queue)
	clear(&e.values)
	e.trim, e.typing, e.grabbed, e.ready, e.wheel_at = {}, {}, false, false, 0
	say(e, "", 0)
}

editor_destroy :: proc(e: ^Editor) {
	editor_reset(e)
	edit_delete(e.out)
	delete(e.queue)
	delete(e.undo)
	delete(e.redo)
	delete(e.values)
	delete(e.message)
	if e.names.entries != nil {
		strings.intern_destroy(&e.names)
	}
}

@(private = "file")
edit_delete :: proc(edit: Edit) {
	delete(edit.ops)
	delete(edit.note)
}

@(private = "file")
steps_clear :: proc(steps: ^[dynamic]Undo_Step) {
	for step in steps {
		delete(step.ops)
	}
	clear(steps)
}

@(private = "file")
intern :: proc(e: ^Editor, name: string) -> string {
	if e.names.entries == nil {
		strings.intern_init(&e.names)
	}
	out, _ := strings.intern_get(&e.names, name)
	return out
}

// Say something in the top bar for a while.
@(private = "file")
say :: proc(e: ^Editor, text: string, now: f64, trouble := false) {
	delete(e.message)
	e.message, e.message_at = strings.clone(text), now
	e.message_is = .Trouble if trouble else .Note
}

// ---------------------------------------------------------------- asking for changes

// Give fields of `frame` new values. Asked again in the same gesture before the last went
// out, only the newest goes.
edit_adjust :: proc(app: ^App, frame: int, values: ..Field_Value) {
	e := &app.editor
	edit := Edit {
		kind    = .Adjust,
		gesture = e.gesture,
		frame   = frame,
		count   = len(values),
	}
	for v, i in values {
		edit.fields[i] = {intern(e, v.name), v.value}
	}
	if n := len(e.queue); n > 0 && e.queue[n - 1].kind == .Adjust && e.queue[n - 1].gesture == e.gesture {
		e.queue[n - 1] = edit
	} else {
		append(&e.queue, edit)
	}
}

edit_apply :: proc(app: ^App, ops, note: string) {
	app.editor.gesture += 1
	append(&app.editor.queue, Edit{kind = .Apply, gesture = app.editor.gesture, ops = strings.clone(ops), note = strings.clone(note)})
}

edit_undo :: proc(app: ^App) {
	append(&app.editor.queue, Edit{kind = .Undo})
}

edit_redo :: proc(app: ^App) {
	append(&app.editor.queue, Edit{kind = .Redo})
}

// Whether a change is on its way to the film, or its result on the way back.
editing :: proc(app: ^App) -> bool {
	return len(app.editor.queue) > 0 || app.pending[.Edit] != 0
}

// Send the next change, unless the last is still out: each is made to the film the one
// before it left.
edit_send :: proc(app: ^App) {
	e := &app.editor
	for len(e.queue) > 0 && app.pending[.Edit] == 0 {
		edit := e.queue[0]
		ordered_remove(&e.queue, 0)
		if edit.kind == .Undo || edit.kind == .Redo {
			steps := &e.undo if edit.kind == .Undo else &e.redo
			if len(steps) == 0 {
				continue
			}
			edit.ops = pop(steps).ops
		}
		edit_delete(e.out)
		e.out = edit
		if edit.kind == .Adjust {
			values := make(map[string]f64, context.temp_allocator)
			for f in edit.fields[:edit.count] {
				values[f.name] = f.value
			}
			t := f64(edit.frame) / app.film.fps
			ask(app, .Edit, api.FILM_ADJUST, api.Adjust_Params{film = app.film.path, t = t, values = values})
		} else {
			// Going back is never refused, even to a film that had a problem.
			back := edit.kind != .Apply
			ask(app, .Edit, api.FILM_APPLY, api.Apply_Params{film = app.film.path, ops = json.String(edit.ops), force = back})
		}
		return
	}
}

edit_receive :: proc(app: ^App, line: []byte) {
	e := &app.editor
	kind := e.out.kind
	text, undo, error: string
	values: map[string]f64
	if kind == .Adjust {
		result: api.Adjust_Result
		result, error = api.parse_result(line, api.Adjust_Result, context.temp_allocator)
		text, undo, values = result.text, result.undo, result.values
	} else {
		result: api.Write_Result
		result, error = api.parse_result(line, api.Write_Result, context.temp_allocator)
		text, undo = result.text, result.undo
	}
	if error != "" {
		say(e, refusal(error), now(app), trouble = true)
		for edit in e.queue {
			edit_delete(edit)
		}
		clear(&e.queue)
		clear(&e.values)
		e.trim = {}
		return
	}
	if e.values_at != e.out.frame {
		clear(&e.values)
	}
	for name, value in values {
		e.values[intern(e, name)] = value
	}
	e.values_at = e.out.frame
	switch kind {
	case .Adjust:
		say(e, report(text), now(app))
	case .Apply:
		say(e, e.out.note, now(app))
	case .Undo:
		say(e, "Undone", now(app))
	case .Redo:
		say(e, "Done again", now(app))
	}
	if undo == "" {
		return
	}
	switch kind {
	case .Undo:
		append(&e.redo, Undo_Step{strings.clone(undo), 0})
	case .Redo:
		append(&e.undo, Undo_Step{strings.clone(undo), 0})
	case .Adjust, .Apply:
		steps_clear(&e.redo)
		if n := len(e.undo); n > 0 && e.undo[n - 1].gesture == e.out.gesture {
			last := &e.undo[n - 1]
			joined := join_undo(undo, last.ops)
			delete(last.ops)
			last.ops = joined
		} else {
			append(&e.undo, Undo_Step{strings.clone(undo), e.out.gesture})
		}
		if len(e.undo) > UNDO_STEPS {
			delete(e.undo[0].ops)
			ordered_remove(&e.undo, 0)
		}
	}
}

// Let go of what stood in for the film's own state, once that is known again.
edit_settle :: proc(app: ^App) {
	if editing(app) {
		return
	}
	if app.look_for == {app.revision, app.frame} {
		clear(&app.editor.values)
	}
	if app.editor.trim.sent && !app.timeline_stale && app.pending[.Timeline] == 0 {
		app.editor.trim = {}
	}
}

// The ops that undo both of two changes, `last` made after `first`, given what undoes each.
// While something is dragged both set the same places, and `first` alone does.
join_undo :: proc(last, first: string, allocator := context.allocator) -> string {
	places :: proc(ops: string) -> map[string]bool {
		out := make(map[string]bool, context.temp_allocator)
		value, _ := json.parse_string(ops, allocator = context.temp_allocator)
		list, _ := value.(json.Array)
		for op in list {
			for key, place in op.(json.Object) or_else nil {
				if text, ok := place.(json.String); ok && key != "value" {
					out[text] = true
				}
			}
		}
		return out
	}
	covered := places(first)
	for place in places(last) {
		if place not_in covered {
			return strings.concatenate({last[:len(last) - 1], ",", first[1:]}, allocator)
		}
	}
	return strings.clone(first, allocator)
}

// The line of a `film adjust` report worth reading: a value that stopped short, or else what
// was written.
report :: proc(text: string) -> string {
	first: string
	more := 0
	rest := text
	for l in strings.split_lines_iterator(&rest) {
		if !strings.has_prefix(l, "  ") {
			continue
		}
		if strings.contains(l, ", not ") {
			return l[2:]
		}
		if first == "" {
			first = l[2:]
		} else {
			more += 1
		}
	}
	if was := strings.index(first, " (was "); was >= 0 {
		first = first[:was]
	}
	first = strings.trim_suffix(first, " (new)")
	return fmt.tprintf("%s and %d more", first, more) if more > 0 else first
}

// Why the server refused, without the line that says it did.
refusal :: proc(error: string) -> string {
	_, _, why := strings.partition(error, "refused, nothing written:")
	why = strings.trim_space(why if why != "" else error)
	line, _, _ := strings.partition(why, "\n")
	return line
}

// ---------------------------------------------------------------- the camera

@(private = "file")
RAD :: math.PI / 180.0

// What a value may be, and how a drag changes it: by a share of itself, or by steps. `per`
// is for one px.
Field_Range :: struct {
	min, max: f64,
	per:      f64,
	share:    bool,
}

field_range :: proc(name: string) -> Field_Range {
	switch name {
	case "camera.distance":
		return {10, 20000, 0.005, true}
	case "camera.focalLength":
		return {8, 400, 0.004, true}
	case "camera.elevation":
		return {1, 89.9, 0.25, false}
	case "camera.azimuth", "camera.roll":
		return {-3600, 3600, 0.25, false}
	case "camera.target.x", "camera.target.y", "light.centre.x", "light.centre.y":
		return {-20000, 20000, 1, false}
	case "dof.focusDistance", "light.sigma":
		return {1, 40000, 0.005, true}
	case "dof.blur", "grade.grain", "window.glassSheen":
		return {0, 10, 0.01, true}
	case "window.lift":
		return {-2000, 2000, 0.5, false}
	case "grade.vignette", "grade.fade", "window.subpixel":
		return {0, 1, 0.005, false}
	}
	return {0, 20, 0.005, false}
}

// `value` after a drag of `by` px.
dragged :: proc(name: string, value: f64, by: f64) -> f64 {
	r := field_range(name)
	out := value + by * r.per
	if r.share {
		// From nothing, a share of it gets nowhere.
		out = value + by * r.per * max(abs(value), 0.05)
	}
	return clamp(out, r.min, r.max)
}

// To as many places as the window shows.
rounded :: proc(v: f64) -> f64 {
	places: f64 = 1000 if abs(v) < 10 else 10
	return math.round(v * places) / places
}

// Turn the camera so the picture follows a pointer that moved `by` px.
orbit :: proc(azimuth, elevation: f64, by: [2]f64) -> (f64, f64) {
	return dragged("camera.azimuth", azimuth, -by.x), dragged("camera.elevation", elevation, by.y)
}

View_Pose :: struct {
	azimuth, elevation, roll: f64, // degrees
	distance, focal_length:   f64, // pt, mm
}

// How far to move what the camera looks at so that the picture follows a pointer that moved
// `by`, in shares of the picture's width. The camera is a 36 mm wide one over a level
// window, as crates/stage/src/lens.rs has it.
pan :: proc(pose: View_Pose, by: [2]f64) -> [2]f64 {
	wide := 2 * pose.distance * 18 / pose.focal_length
	roll, azimuth := pose.roll * RAD, pose.azimuth * RAD
	right := by.x * math.cos(roll) + by.y * math.sin(roll)
	up := by.x * math.sin(roll) - by.y * math.cos(roll)
	// The window lies away from the camera, so up the picture is further along it.
	away := up / max(math.sin(pose.elevation * RAD), 0.1)
	return {
		-wide * (right * math.cos(azimuth) - away * math.sin(azimuth)),
		wide * (right * math.sin(azimuth) + away * math.cos(azimuth)),
	}
}

// What a field reads at the playhead, with changes on their way.
field_value :: proc(app: ^App, name: string) -> f64 {
	if app.editor.values_at == app.frame {
		if value, ok := app.editor.values[name]; ok {
			return value
		}
	}
	return app.look.values[name]
}

// Whether `field_value` is about the frame at the playhead.
@(private = "file")
values_known :: proc(app: ^App) -> bool {
	return app.look_for == {app.revision, app.frame} || (editing(app) && app.editor.values_at == app.frame)
}

// Follow a drag that changes `fields`: true when the pointer moved, with how far and with
// `editor.at` holding the values as they are now. The first few px of it may still be a click.
@(private = "file")
drag_fields :: proc(ui: ^Ui, app: ^App, on: Interaction, fields: []string) -> (by: [2]f64, moved: bool) {
	SLOP :: 3
	e := &app.editor
	mouse := ui.input.mouse
	if on.pressed {
		play_stop(app)
		e.grabbed, e.ready, e.mouse = false, false, mouse
	}
	if !on.held {
		return
	}
	if !e.grabbed {
		if max(abs(mouse.x - e.mouse.x), abs(mouse.y - e.mouse.y)) < SLOP {
			return
		}
		e.grabbed = true
		e.gesture += 1
		e.mouse = mouse
	}
	e.dragging = true
	if !e.ready {
		if !values_known(app) {
			return
		}
		for f, i in fields {
			e.at[i] = field_value(app, f)
		}
		e.ready, e.mouse = true, mouse
		return
	}
	step := mouse - e.mouse
	if step == {} {
		return
	}
	e.mouse = mouse
	return {f64(step.x), f64(step.y)} * (0.1 if ui.input.shift && len(fields) == 1 else 1), true
}

// Move the camera with the pointer on the picture: a drag turns it, a drag with Shift or the
// middle button slides it along, and the wheel brings it closer.
picture_controls :: proc(ui: ^Ui, app: ^App, picture: Rect) {
	e := &app.editor
	on := interact(ui, id("picture"), picture, middle = true)
	if on.pressed {
		e.sliding = ui.input.shift || ui.input.middle
	}
	if on.held || on.hover {
		ui.cursor = .Move
	}
	if e.sliding {
		fields := [?]string{"camera.target.x", "camera.target.y"}
		if by, moved := drag_fields(ui, app, on, fields[:]); moved {
			pose := View_Pose {
				azimuth      = field_value(app, "camera.azimuth"),
				elevation    = field_value(app, "camera.elevation"),
				roll         = field_value(app, "camera.roll"),
				distance     = field_value(app, "camera.distance"),
				focal_length = max(field_value(app, "camera.focalLength"), 1),
			}
			to := pan(pose, by / f64(picture.w))
			e.at.x, e.at.y = e.at.x + to.x, e.at.y + to.y
			edit_adjust(app, app.frame, {fields[0], rounded(e.at.x)}, {fields[1], rounded(e.at.y)})
		}
	} else {
		fields := [?]string{"camera.azimuth", "camera.elevation"}
		if by, moved := drag_fields(ui, app, on, fields[:]); moved {
			e.at.x, e.at.y = orbit(e.at.x, e.at.y, by)
			edit_adjust(app, app.frame, {fields[0], rounded(e.at.x)}, {fields[1], rounded(e.at.y)})
		}
	}

	if on.hover && !on.held && ui.input.wheel.y != 0 {
		// Turns of the wheel in quick succession are one change.
		APART :: 0.6
		at := now(app)
		if at - e.wheel_at > APART || app.frame != e.wheel_for {
			if !values_known(app) {
				return
			}
			play_stop(app)
			e.gesture += 1
			e.wheel_to = field_value(app, "camera.distance")
		}
		e.wheel_at, e.wheel_for = at, app.frame
		r := field_range("camera.distance")
		e.wheel_to = clamp(e.wheel_to * math.pow(0.92, f64(ui.input.wheel.y)), r.min, r.max)
		edit_adjust(app, app.frame, {"camera.distance", rounded(e.wheel_to)})
	}
}

// ---------------------------------------------------------------- numbers

// A number of the frame state, set by dragging it sideways or by typing over it. It ends at
// `right`; returns where it starts.
number_field :: proc(ui: ^Ui, app: ^App, name: string, right, y, h: f32) -> (left: f32) {
	PAD :: 4
	e := &app.editor
	value := field_value(app, name)
	text := number(value)
	if e.typing.field == name {
		text = string(e.typing.text[:e.typing.len])
		width := max(text_width(ui, .Mono, TEXT_SM, text) + 2 * PAD + 2, 44)
		rect := Rect{right - width + PAD, y + 1, width, h - 2}
		if ui.input.pressed && !contains(rect, ui.input.mouse) {
			typing_done(app)
		}
		if contains(rect, ui.input.mouse) {
			ui.cursor = .Text
		}
		box(ui, rect, RAISED, 4, ACCENT)
		end := rect.x + rect.w - PAD
		if e.typing.all && text != "" {
			w := text_width(ui, .Mono, TEXT_SM, text)
			box(ui, {end - w - 1, rect.y + 3, w + 2, rect.h - 6}, SELECTION, 2)
		} else {
			after := text_width(ui, .Mono, TEXT_SM, text[e.typing.caret:])
			box(ui, {end - after - 0.5, rect.y + 4, 1, rect.h - 8}, INK_STRONG)
		}
		label(ui, {rect.x, rect.y, rect.w - PAD + 1, rect.h}, text, INK_STRONG, TEXT_SM, .Mono, .Right)
		return rect.x
	}
	width := text_width(ui, .Mono, TEXT_SM, text) + 1
	rect := Rect{right - width - PAD, y + 1, width + 2 * PAD, h - 2}
	on := interact(ui, id(name), rect)
	if on.hover || on.held {
		ui.cursor = .Sideways
	}
	box(ui, rect, fade(HOVER, on.glow), 4)
	label(ui, {right - width, rect.y, width, rect.h}, text, INK_STRONG if on.held else INK, TEXT_SM, .Mono)
	if by, moved := drag_fields(ui, app, on, {name}); moved {
		e.at.x = dragged(name, e.at.x, by.x)
		edit_adjust(app, app.frame, {name, rounded(e.at.x)})
	}
	if on.clicked && !e.grabbed {
		typing_start(app, name, text)
	}
	return rect.x
}

typing_start :: proc(app: ^App, name, text: string) {
	t := &app.editor.typing
	t^ = {
		field = intern(&app.editor, name),
		frame = app.frame,
		all   = true,
	}
	t.len = copy(t.text[:], text)
	t.caret = t.len
}

// Put typed characters in at the caret, those that numbers are made of.
typing_insert :: proc(t: ^Typing, text: string) {
	for c in transmute([]u8)text {
		c := c
		switch c {
		case '0' ..= '9', '.', '-', '+', 'e':
		case ',':
			c = '.'
		case:
			continue
		}
		if t.all {
			t.len, t.caret, t.all = 0, 0, false
		}
		if t.len == len(t.text) {
			return
		}
		copy(t.text[t.caret + 1:], t.text[t.caret:t.len])
		t.text[t.caret] = c
		t.caret += 1
		t.len += 1
	}
}

Typing_Key :: enum {
	Left,
	Right,
	Home,
	End,
	Back,
	Delete,
}

typing_key :: proc(t: ^Typing, key: Typing_Key) {
	if t.all && (key == .Back || key == .Delete) {
		t.len, t.caret, t.all = 0, 0, false
		return
	}
	at := t.caret
	switch key {
	case .Left:
		t.caret = 0 if t.all else max(at - 1, 0)
	case .Right:
		t.caret = t.len if t.all else min(at + 1, t.len)
	case .Home:
		t.caret = 0
	case .End:
		t.caret = t.len
	case .Back, .Delete:
		if key == .Back {
			at -= 1
		}
		if at >= 0 && at < t.len {
			copy(t.text[at:], t.text[at + 1:t.len])
			t.len -= 1
			t.caret = at
		}
	}
	t.all = false
}

typing_stop :: proc(app: ^App) {
	app.editor.typing = {}
}

// Take what was typed as the field's value.
typing_done :: proc(app: ^App) {
	t := app.editor.typing
	typing_stop(app)
	text := string(t.text[:t.len])
	if t.field == "" || text == "" {
		return
	}
	value, ok := strconv.parse_f64(text)
	if !ok || math.is_nan(value) || math.is_inf(value) {
		say(&app.editor, fmt.tprintf("%s is not a number", text), now(app), trouble = true)
		return
	}
	if t.frame == app.frame && text == number(field_value(app, t.field)) {
		return
	}
	r := field_range(t.field)
	app.editor.gesture += 1
	edit_adjust(app, t.frame, {t.field, clamp(value, r.min, r.max)})
}

// ---------------------------------------------------------------- cuts

// The shots and the film's length as a drag of an edge would leave them.
trimmed :: proc(shots: []api.Shot_Span, duration: f64, trim: Trim, allocator := context.temp_allocator) -> ([]api.Shot_Span, f64) {
	out := make([]api.Shot_Span, len(shots), allocator)
	copy(out, shots)
	if !trim.on || trim.shot > len(shots) {
		return out, duration
	}
	if trim.shot > 0 {
		out[trim.shot - 1].end = trim.to
	}
	if trim.shot == len(shots) {
		return out, trim.to
	}
	out[trim.shot].start = trim.to
	if !trim.ripple {
		return out, duration
	}
	by := trim.to - trim.from
	out[trim.shot].end += by
	for &shot in out[trim.shot + 1:] {
		shot.start += by
		shot.end += by
	}
	return out, duration + by
}

// Where a dragged edge may go, leaving the shots beside it at least a frame: onto a frame,
// or by whole frames when everything after it moves along.
trim_to :: proc(shots: []api.Shot_Span, trim: Trim, t, fps: f64) -> f64 {
	NEAR :: 1e-3
	low := shots[trim.shot - 1].start + 1 / fps
	high := max(f64)
	if trim.shot < len(shots) && !trim.ripple {
		high = shots[trim.shot].end - 1 / fps
	}
	from := trim.from if trim.ripple else 0
	frame := math.round((clamp(t, low, max(low, high)) - from) * fps)
	if from + frame / fps < low - NEAR {
		frame += 1
	}
	if from + frame / fps > high + NEAR {
		frame -= 1
	}
	if trim.ripple {
		return from + math.round(frame / fps * 1e4) / 1e4
	}
	// Written to four places, and no later than the frame, which would start it one on.
	return math.floor(frame / fps * 1e4 + 1e-6) / 1e4
}

// The ops that leave the film as the drag shows it.
trim_ops :: proc(shots: []api.Shot_Span, trim: Trim) -> string {
	switch {
	case trim.shot == len(shots):
		return fmt.tprintf(`{{"set":"duration","value":%v}}`, trim.to)
	case trim.ripple:
		return fmt.tprintf(`{{"shift":%v,"by":%v}}`, trim.from, math.round((trim.to - trim.from) * 1e4) / 1e4)
	}
	return fmt.tprintf(`{{"set":"shots[%d].start","value":%v}}`, trim.shot, trim.to)
}

// Take hold of the edge between two shots, or the film's end, and let it go. `t` is the time
// under the pointer. True while it has the pointer.
trim_edge :: proc(ui: ^Ui, app: ^App, shot: int, edge: f64, grip: Rect, t: f64) -> (lit: bool) {
	trim := &app.editor.trim
	on := interact(ui, id("edge", shot), grip)
	if on.hover || on.held {
		ui.cursor, lit = .Sideways, true
	}
	if on.pressed {
		play_stop(app)
		trim^ = {
			shot = shot,
			from = edge,
			to   = edge,
			grip = edge - t,
		}
	}
	if !on.held || trim.sent || trim.shot != shot {
		return
	}
	shots := app.film.timeline.shots
	app.editor.dragging = true
	trim.ripple = ui.input.shift && shot < len(shots)
	trim.to = trim_to(shots, trim^, t + trim.grip, app.film.fps)
	trim.on = abs(trim.to - trim.from) * app.film.fps > 0.5
	if !ui.input.released {
		return
	}
	if !trim.on {
		trim^ = {}
		return
	}
	trim.sent = true
	at := timecode(int(math.round(trim.to * app.film.fps)), app.film.fps)
	note := fmt.tprintf("The film ends at %s", at) if shot == len(shots) else fmt.tprintf("%s starts at %s", shots[shot].id, at)
	edit_apply(app, trim_ops(shots, trim^), note)
	return
}
