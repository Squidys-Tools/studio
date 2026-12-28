package main

import "api"
import "core:fmt"
import "core:math"
import "core:slice"
import "gfx"

// The stretch of film the timeline shows, in seconds.
Timeline_View :: struct {
	start: f64,
	span:  f64,
}

// No closer than this many frames across the timeline.
CLOSEST :: 12

timecode :: proc(frame: int, fps: f64) -> string {
	per_second := max(int(math.round(fps)), 1)
	seconds := frame / per_second
	return fmt.tprintf("%d:%02d:%02d", seconds / 60, seconds % 60, frame % per_second)
}

frame_count :: proc(duration, fps: f64) -> int {
	return max(int(math.round(duration * fps)), 1)
}

view_all :: proc(duration: f64) -> Timeline_View {
	return {0, duration}
}

// Keep the view inside the film.
view_clamp :: proc(v: Timeline_View, duration, fps: f64) -> Timeline_View {
	span := clamp(v.span, min(CLOSEST / fps, duration), duration)
	return {clamp(v.start, 0, duration - span), span}
}

// Zoom by `factor`, keeping the time under the pointer (0 to 1 across the view) in place.
view_zoom :: proc(v: Timeline_View, factor, at: f64, duration, fps: f64) -> Timeline_View {
	span := clamp(v.span * factor, min(CLOSEST / fps, duration), duration)
	return view_clamp({v.start + at * (v.span - span), span}, duration, fps)
}

// Move the view just enough to show `t`.
view_reveal :: proc(v: Timeline_View, t, duration, fps: f64) -> Timeline_View {
	v := v
	margin := v.span * 0.04
	if t < v.start + margin {
		v.start = t - margin
	} else if t > v.start + v.span - margin {
		v.start = t + margin - v.span
	}
	return view_clamp(v, duration, fps)
}

// The seconds between ruler labels, so they stand at least `room` px apart: whole frames
// when zoomed in, then round numbers of seconds. `minor` divides it into ticks.
ruler_step :: proc(px_per_second, fps, room: f64) -> (step: f64, minor: int) {
	Step :: struct {
		seconds: f64,
		minor:   int,
	}
	steps := [?]Step{{1 / fps, 1}, {2 / fps, 2}, {4 / fps, 4}, {fps / 2 / fps, 6}, {1, 4}, {2, 4}, {5, 5}, {10, 5}, {15, 3}, {30, 6}, {60, 6}, {120, 4}, {300, 5}, {600, 5}}
	for s in steps {
		if s.seconds * px_per_second >= room {
			return s.seconds, s.minor
		}
	}
	return 1800, 6
}

// Give spans rows so none overlap in a row, first row that fits. `spans` are x0 and x1 in
// order of x0. A span that no row has room for goes in the last, and does not `fit`.
pack_rows :: proc(spans: [][2]f32, rows: int, gap: f32, allocator := context.temp_allocator) -> (row: []int, fit: []bool) {
	row = make([]int, len(spans), allocator)
	fit = make([]bool, len(spans), allocator)
	ends := make([]f32, rows, context.temp_allocator)
	for &e in ends {
		e = min(f32)
	}
	for span, i in spans {
		row[i] = rows - 1
		for end, at in ends {
			if span[0] >= end + gap {
				row[i], fit[i] = at, true
				break
			}
		}
		ends[row[i]] = max(ends[row[i]], span[1])
	}
	return
}

// The shot showing at `t`; the last one that started.
shot_at :: proc(shots: []api.Shot_Span, t: f64) -> int {
	found := 0
	for shot, i in shots {
		// A frame's time and a shot's start can differ in the last bit.
		if shot.start <= t + 1e-6 {
			found = i
		}
	}
	return found
}

// ---------------------------------------------------------------- drawing

GUTTER :: 76
RULER :: 26
SHOT_ROW :: 32
ACTION_ROW :: 20
ACTION_ROWS :: 3
CUE_ROW :: 14

// The film's sound tracks that have cues, in the order they first sound.
tracks_of :: proc(cues: []api.Cue_Time) -> []string {
	tracks := make([dynamic]string, context.temp_allocator)
	for cue in cues {
		if !slice.contains(tracks[:], cue.track) {
			append(&tracks, cue.track)
		}
	}
	return tracks[:]
}

timeline_height :: proc(film: ^Film) -> f32 {
	height: f32 = RULER + SHOT_ROW + 10
	if len(film.timeline.actions) > 0 {
		height += ACTION_ROWS * ACTION_ROW + 8
	}
	if tracks := tracks_of(film.timeline.cues); len(tracks) > 0 {
		height += f32(len(tracks)) * CUE_ROW + 8
	}
	return height
}

// Draw the timeline and scrub it. Returns the frame the pointer dragged the playhead to.
timeline :: proc(ui: ^Ui, app: ^App, rect: Rect) -> (scrubbed: Maybe(int)) {
	film := &app.film
	tl := &film.timeline
	area := rect
	gutter := cut_left(&area, GUTTER)
	cut_right(&area, 16)
	view := &app.view
	// While an edge is dragged, everything stands where letting go would put it.
	trim := app.editor.trim
	shots, duration := trimmed(tl.shots, film.duration, trim)
	moved :: proc(trim: Trim, t: f64) -> f64 {
		return t + trim.to - trim.from if trim.on && trim.ripple && t >= trim.from - 1e-9 else t
	}
	px := f64(area.w) / view.span
	x_of :: proc(area: Rect, view: Timeline_View, t: f64) -> f32 {
		return area.x + f32((t - view.start) / view.span) * area.w
	}

	// A little past both ends, so the first and last frames are easy to reach.
	reach := Rect{area.x - 12, rect.y, area.w + 24, rect.h}
	lit := -1
	// The edges come first, because they lie on what scrubs.
	if app.status == .Ready && contains(reach, ui.input.mouse) || ui.active != 0 {
		t := view.start + f64((ui.input.mouse.x - area.x) / area.w) * view.span
		for i in 1 ..= len(tl.shots) {
			edge := tl.shots[i].start if i < len(tl.shots) else film.duration
			at := edge
			if trim.shot == i && trim.on {
				at = trim.to
			}
			if trim_edge(ui, app, i, edge, {x_of(area, view^, at) - 5, rect.y + RULER, 10, SHOT_ROW}, t) {
				lit = i
			}
		}
		trim = app.editor.trim
		shots, duration = trimmed(tl.shots, film.duration, trim)
	}
	on := interact(ui, id("timeline"), reach)
	if on.hover && ui.input.wheel != {} {
		if ui.input.zoom {
			at := f64((ui.input.mouse.x - area.x) / area.w)
			view^ = view_zoom(view^, math.pow(0.85, f64(ui.input.wheel.y)), clamp(at, 0, 1), film.duration, film.fps)
		} else {
			by := ui.input.wheel.x if ui.input.wheel.x != 0 else -ui.input.wheel.y
			view^ = view_clamp({view.start + f64(by) * view.span * 0.08, view.span}, film.duration, film.fps)
		}
		px = f64(area.w) / view.span
	}
	under := view.start + f64((ui.input.mouse.x - area.x) / area.w) * view.span
	under_frame := clamp(int(math.round(under * film.fps)), 0, film.frames - 1)
	app.held = on.held
	if on.held && under_frame != app.frame {
		scrubbed = under_frame
	}

	clip(ui, reach)
	y := rect.y

	// The ruler.
	step, minor := ruler_step(px, film.fps, 64)
	small := step / f64(minor)
	for i := int(math.floor(view.start / small)); f64(i) * small <= view.start + view.span + 1e-9; i += 1 {
		t := f64(i) * small
		if t < 0 || t > duration + 1e-9 {
			continue
		}
		x := x_of(area, view^, t)
		major := i % minor == 0
		tick: f32 = 6 if major else 3
		box(ui, {x, y + RULER - tick, 1, tick}, BORDER_STRONG if major else BORDER)
		if major {
			name := timecode(int(math.round(t * film.fps)), film.fps)
			if step >= 1 {
				name = name[:len(name) - 3] // whole seconds need no frames
			}
			width := text_width(ui, .Mono, TEXT_XS, name) + 1
			head := x_of(area, view^, f64(app.frame) / film.fps)
			if x + 5 + width <= reach.x + reach.w && (x + 5 > head + 6 || x + 5 + width < head - 6) {
				label(ui, {x + 5, y + 4, width, RULER - 10}, name, FAINT, TEXT_XS, .Mono)
			}
		}
	}
	y += RULER

	// Shots.
	now := shot_at(tl.shots, f64(app.frame) / film.fps)
	for shot, i in shots {
		x0, x1 := x_of(area, view^, shot.start), x_of(area, view^, shot.end)
		block := Rect{x0 + 1, y + 2, max(x1 - x0 - 2, 1), SHOT_ROW - 4}
		current := i == now
		box(ui, block, SELECTION if current else RAISED, 5)
		// The name stays in sight when the shot starts left of the view.
		name := block
		cut_left(&name, max(area.x - block.x, 0) + 9)
		cut_right(&name, 4)
		if name.w > 14 {
			label(ui, name, shot.id, INK_STRONG if current else INK_SOFT, TEXT_SM, .Sans_Medium)
		}
	}
	if lit > 0 {
		at := shots[lit].start if lit < len(shots) else duration
		x := x_of(area, view^, at)
		box(ui, {x - 1, y + 2, 2, SHOT_ROW - 4}, ACCENT_STRONG, 1)
		if trim.on {
			// Where it is now, and by how much it moved.
			by := int(math.round((trim.to - trim.from) * film.fps))
			text := fmt.tprintf("%s  %+d f", timecode(int(math.round(at * film.fps)), film.fps), by)
			width := text_width(ui, .Mono, TEXT_XS, text) + 13
			tag := Rect{clamp(x - width / 2, reach.x, reach.x + reach.w - width), rect.y + 3, width, RULER - 6}
			box(ui, tag, RAISED, 5, ACCENT)
			label(ui, tag, text, INK_STRONG, TEXT_XS, .Mono, .Center)
		}
	}
	unclip(ui)
	lane_label(ui, gutter, y, SHOT_ROW, "Shots")
	clip(ui, reach)
	y += SHOT_ROW + 8

	// What happens in the app.
	if len(tl.actions) > 0 {
		Bar :: struct {
			action: int,
			x0, x1: f32,
			name:   string,
		}
		bars := make([]Bar, len(tl.actions), context.temp_allocator)
		for action, i in tl.actions {
			name := action.id.? or_else action.do_
			x0 := x_of(area, view^, moved(trim, action.at))
			bars[i] = {i, x0, max(x_of(area, view^, moved(trim, action.at) + action.end - action.at), x0 + 5), name}
		}
		slice.sort_by(bars, proc(a, b: Bar) -> bool {return a.x0 < b.x0})
		spans := make([][2]f32, len(bars), context.temp_allocator)
		for bar, i in bars {
			spans[i] = {bar.x0, bar.x1 + 5 + text_width(ui, .Sans, TEXT_XS, bar.name)}
		}
		rows, fit := pack_rows(spans, ACTION_ROWS, 8)
		for bar, i in bars {
			middle := y + f32(rows[i]) * ACTION_ROW + ACTION_ROW / 2
			box(ui, {bar.x0, middle - 2.5, bar.x1 - bar.x0, 5}, MUTED, 2.5)
			if fit[i] {
				label(ui, {bar.x1 + 5, middle - 8, 200, 16}, bar.name, MUTED, TEXT_XS)
			}
		}
		unclip(ui)
		lane_label(ui, gutter, y, ACTION_ROW, "Script")
		clip(ui, reach)
		y += ACTION_ROWS * ACTION_ROW + 8
	}

	// Sounds, a row to a track.
	for track, i in tracks_of(tl.cues) {
		color := TRACK_COLORS[i % len(TRACK_COLORS)]
		for cue in tl.cues {
			if cue.track != track {
				continue
			}
			// Louder is taller. A cue without a gain plays at 1.
			tall := clamp(f32(cue.gain.? or_else 1), 0.25, 1) * (CUE_ROW - 4)
			box(ui, {x_of(area, view^, moved(trim, cue.at)) - 1, y + (CUE_ROW - tall) / 2, 2, tall}, color, 1)
		}
		unclip(ui)
		lane_label(ui, gutter, y, CUE_ROW, field_label(track))
		clip(ui, reach)
		y += CUE_ROW
	}

	// Where a click would go, and the playhead.
	bottom := rect.y + rect.h - 6
	if on.hover && !on.held && ui.cursor == .Arrow {
		x := x_of(area, view^, f64(under_frame) / film.fps)
		box(ui, {x, rect.y + RULER, 1, bottom - rect.y - RULER}, fade(INK, 0.22 * on.glow))
	}
	x := x_of(area, view^, f64(app.frame) / film.fps)
	box(ui, {x - 0.75, rect.y + 12, 1.5, bottom - rect.y - 12}, ACCENT_STRONG)
	box(ui, {x - 5, rect.y + 6, 10, 14}, ACCENT_STRONG, 4)
	unclip(ui)

	// How much of the film is in view, when not all of it is.
	if view.span < film.duration - 1e-9 {
		track := Rect{area.x, rect.y + rect.h - 4, area.w, 2}
		box(ui, track, BORDER, 1)
		box(
			ui,
			{track.x + f32(view.start / film.duration) * track.w, track.y, max(f32(view.span / film.duration) * track.w, 8), 2},
			FAINT,
			1,
		)
	}
	return
}

@(private = "file")
lane_label :: proc(ui: ^Ui, gutter: Rect, y, h: f32, name: string) {
	label(ui, {gutter.x + 16, y, gutter.w - 24, h}, name, FAINT, TEXT_XS, gfx.Font.Sans)
}
