package main

import "api"
import "core:math"
import "core:testing"

@(private = "file")
SHOTS := [?]api.Shot_Span{{"a", 0, 4}, {"b", 4, 9.5}, {"c", 9.5, 14.9}}

@(private = "file")
near :: proc(t: ^testing.T, got, want: f64, within := 1e-9, loc := #caller_location) {
	testing.expectf(t, abs(got - want) <= within, "got %v, want %v", got, want, loc = loc)
}

@(test)
an_edge_stops_a_frame_short_of_its_neighbours :: proc(t: ^testing.T) {
	trim := Trim{on = true, shot = 1, from = 4}
	// Never later than the frame it is for, or the shot would start one on.
	for at := -3.0; at < 20; at += 0.137 {
		to := trim_to(SHOTS[:], trim, at, FPS)
		frame := math.round(to * FPS)
		testing.expect(t, to <= frame / FPS && frame / FPS - to < 1e-4)
		testing.expect(t, frame >= 1 && frame <= 9.5 * FPS - 1)
	}
	near(t, trim_to(SHOTS[:], trim, 5, FPS), 5)
	// With what follows moving along, only what comes before is in the way, and it goes by
	// whole frames from where it was.
	trim = {on = true, ripple = true, shot = 2, from = 9.5}
	near(t, trim_to(SHOTS[:], trim, 30.01, FPS), 30)
	near(t, trim_to(SHOTS[:], trim, 0, FPS), 4.0417, 1e-3)
	// The film's end goes as far as it likes.
	trim = {on = true, shot = 3, from = 14.9}
	near(t, trim_to(SHOTS[:], trim, 100, FPS), 100)
	near(t, trim_to(SHOTS[:], trim, 0, FPS), 9.5416)
}

@(test)
a_trim_shows_what_its_ops_do :: proc(t: ^testing.T) {
	shots, duration := trimmed(SHOTS[:], 14.9, {})
	testing.expect_value(t, shots[1], SHOTS[1])
	near(t, duration, 14.9)

	trim := Trim{on = true, shot = 1, from = 4, to = 5}
	shots, duration = trimmed(SHOTS[:], 14.9, trim)
	testing.expect_value(t, shots[0].end, 5)
	testing.expect_value(t, shots[1], api.Shot_Span{"b", 5, 9.5})
	near(t, duration, 14.9)
	testing.expect_value(t, trim_ops(SHOTS[:], trim), `{"set":"shots[1].start","value":5}`)

	trim.ripple = true
	shots, duration = trimmed(SHOTS[:], 14.9, trim)
	testing.expect_value(t, shots[1], api.Shot_Span{"b", 5, 10.5})
	testing.expect_value(t, shots[2].start, 10.5)
	near(t, duration, 15.9)
	testing.expect_value(t, trim_ops(SHOTS[:], trim), `{"shift":4,"by":1}`)

	trim = {on = true, shot = 3, from = 14.9, to = 12}
	shots, duration = trimmed(SHOTS[:], 14.9, trim)
	testing.expect_value(t, shots[2].end, 12)
	near(t, duration, 12)
	testing.expect_value(t, trim_ops(SHOTS[:], trim), `{"set":"duration","value":12}`)
}

@(test)
a_drag_undoes_in_one_go :: proc(t: ^testing.T) {
	first := `[{"rm":"poses.a.x"},{"set":"poses.a.y","value":3}]`
	// Later in the same drag, the same places: what undoes the first change undoes them all.
	testing.expect_value(t, join_undo(`[{"set":"poses.a.x","value":7}]`, first, context.temp_allocator), first)
	// Another place as well: its undo comes first, because it was changed last.
	testing.expect_value(
		t,
		join_undo(`[{"set":"poses.b.x","value":7}]`, first, context.temp_allocator),
		`[{"set":"poses.b.x","value":7},{"rm":"poses.a.x"},{"set":"poses.a.y","value":3}]`,
	)
}

@(test)
only_the_newest_change_of_a_drag_waits :: proc(t: ^testing.T) {
	app: App
	defer editor_destroy(&app.editor)
	e := &app.editor
	edit_adjust(&app, 5, {"camera.roll", 1})
	edit_adjust(&app, 5, {"camera.roll", 2})
	testing.expect_value(t, len(e.queue), 1)
	testing.expect_value(t, e.queue[0].fields[0].value, 2)
	e.gesture += 1
	edit_adjust(&app, 5, {"camera.roll", 3})
	edit_undo(&app)
	edit_adjust(&app, 5, {"camera.roll", 4})
	testing.expect_value(t, len(e.queue), 4)
}

@(test)
reports_and_refusals_are_one_line :: proc(t: ^testing.T) {
	testing.expect_value(
		t,
		report("wrote a.film.json\n  poses.a[\"camera.roll\"] = 2 (was 1)\n  params.b.value = 3 (new)\ncheck: ok\n"),
		`poses.a["camera.roll"] = 2 and 1 more`,
	)
	testing.expect_value(
		t,
		report("wrote a.film.json\n  params.b.value = 75 (was 60)\n  camera.elevation is 75, not 80\ncheck: ok\n"),
		"camera.elevation is 75, not 80",
	)
	testing.expect_value(t, report("no change to the file\ncheck: ok\n"), "")
	testing.expect_value(t, refusal("refused, nothing written:\nduration: must be positive\nshots: none"), "duration: must be positive")
	testing.expect_value(t, refusal("no such film"), "no such film")
}

// Where a point of the window shows, in shares of the picture's width from its middle.
@(private = "file")
project :: proc(pose: View_Pose, target, point: [2]f64) -> [2]f64 {
	RAD :: math.PI / 180.0
	sa, ca := math.sin(pose.azimuth * RAD), math.cos(pose.azimuth * RAD)
	se, ce := math.sin(pose.elevation * RAD), math.cos(pose.elevation * RAD)
	sr, cr := math.sin(pose.roll * RAD), math.cos(pose.roll * RAD)
	off := point - target
	right := off.x * ca - off.y * sa
	away := -off.x * sa - off.y * ca
	up, depth := away * se, pose.distance + away * ce
	x, y := right * cr + up * sr, -right * sr + up * cr
	return {x, -y} * pose.focal_length / 36 / depth
}

@(test)
the_picture_follows_a_sliding_pointer :: proc(t: ^testing.T) {
	for pose in ([?]View_Pose{{0, 90, 0, 900, 50}, {-16, 58, 0, 900, 33}, {30, 40, -12, 300, 85}, {200, 70, 25, 1200, 24}}) {
		by := [2]f64{0.002, -0.001}
		target := [2]f64{700, 400}
		// What was in the middle ends up under the pointer.
		at := project(pose, target + pan(pose, by), target)
		near(t, at.x, by.x, 1e-5)
		near(t, at.y, by.y, 1e-5)
	}
}

@(test)
drags_stay_in_range :: proc(t: ^testing.T) {
	near(t, dragged("camera.elevation", 80, 1000), 89.9)
	near(t, dragged("camera.distance", 900, -1000), 10)
	testing.expect(t, dragged("dof.blur", 0, 10) > 0)
	azimuth, elevation := orbit(-16, 50, {40, 20})
	near(t, azimuth, -26)
	near(t, elevation, 55)
}

@(test)
typing_edits_a_number :: proc(t: ^testing.T) {
	typed :: proc(p: ^Typing) -> string {
		return string(p.text[:p.len])
	}
	p := Typing{all = true}
	p.len = copy(p.text[:], "898")
	p.caret = 3
	typing_insert(&p, "x1,25")
	testing.expect_value(t, typed(&p), "1.25")
	typing_key(&p, .Left)
	typing_key(&p, .Back)
	testing.expect_value(t, typed(&p), "1.5")
	typing_key(&p, .Home)
	typing_insert(&p, "-")
	typing_key(&p, .Delete)
	testing.expect_value(t, typed(&p), "-.5")
	typing_key(&p, .End)
	typing_key(&p, .Delete)
	testing.expect_value(t, typed(&p), "-.5")
	typing_insert(&p, "0000000000000000000000000000000000")
	testing.expect_value(t, p.len, len(p.text))
	p.all = true
	typing_key(&p, .Back)
	testing.expect_value(t, typed(&p), "")
}
