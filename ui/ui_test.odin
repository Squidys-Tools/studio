package main

import "api"
import "core:math"
import "core:path/filepath"
import "core:testing"

FPS :: 24.0

@(private = "file")
near :: proc(t: ^testing.T, got, want: f64, loc := #caller_location) {
	testing.expectf(t, abs(got - want) < 1e-9, "got %v, want %v", got, want, loc = loc)
}

@(test)
frames_and_timecodes :: proc(t: ^testing.T) {
	testing.expect_value(t, timecode(0, FPS), "0:00:00")
	testing.expect_value(t, timecode(23, FPS), "0:00:23")
	testing.expect_value(t, timecode(24 * 61 + 5, FPS), "1:01:05")
	testing.expect_value(t, frame_count(34, FPS), 816)
	// A film shorter than a frame still has one to show.
	testing.expect_value(t, frame_count(0.001, FPS), 1)
}

@(test)
the_view_stays_in_the_film :: proc(t: ^testing.T) {
	testing.expect_value(t, view_clamp({-3, 10}, 34, FPS), Timeline_View{0, 10})
	testing.expect_value(t, view_clamp({30, 10}, 34, FPS), Timeline_View{24, 10})
	testing.expect_value(t, view_clamp({5, 90}, 34, FPS), view_all(34))
	// Zooming in stops at a few frames, or at the whole of a film shorter than that.
	near(t, view_zoom({0, 10}, 1e-6, 0.5, 34, FPS).span, CLOSEST / FPS)
	near(t, view_zoom({0, 0.1}, 0.5, 0.5, 0.1, FPS).span, 0.1)
}

@(test)
zooming_keeps_the_time_under_the_pointer :: proc(t: ^testing.T) {
	for at in ([?]f64{0, 0.25, 0.7, 1}) {
		before := Timeline_View{10, 8}
		after := view_zoom(before, 0.5, at, 34, FPS)
		near(t, after.span, 4)
		near(t, after.start + at * after.span, before.start + at * before.span)
	}
}

@(test)
revealing_moves_the_view_only_when_it_must :: proc(t: ^testing.T) {
	v := Timeline_View{10, 5}
	testing.expect_value(t, view_reveal(v, 12, 34, FPS), v)
	for time in ([?]f64{0, 3, 9.99, 15.1, 34}) {
		moved := view_reveal(v, time, 34, FPS)
		testing.expectf(t, time >= moved.start && time <= moved.start + moved.span, "%v is out of %v", time, moved)
		near(t, moved.span, v.span)
	}
}

@(test)
ruler_labels_have_room :: proc(t: ^testing.T) {
	for px := 0.05; px < 5000; px *= 1.3 {
		step, minor := ruler_step(px, FPS, 64)
		testing.expectf(t, step * px >= 64 || step == 1800, "%v px/s: a label every %v s", px, step)
		testing.expect(t, minor >= 1)
		// Labels stand on whole frames, or their timecodes would lie.
		near(t, step * FPS, math.round(step * FPS))
	}
}

@(test)
overlapping_actions_get_rows :: proc(t: ^testing.T) {
	rows, fit := pack_rows([][2]f32{{0, 50}, {10, 30}, {35, 60}, {40, 45}, {70, 80}}, 2, 5)
	testing.expect_value(t, rows[0], 0)
	testing.expect_value(t, rows[1], 1)
	testing.expect_value(t, rows[2], 1)
	// No row has room for the fourth, so it shares the last without its label.
	testing.expect_value(t, fit[3], false)
	testing.expect_value(t, rows[3], 1)
	testing.expect_value(t, rows[4], 0)
	testing.expect(t, fit[0] && fit[1] && fit[2] && fit[4])
}

@(test)
the_shot_at_a_time :: proc(t: ^testing.T) {
	shots := []api.Shot_Span{{id = "a", start = 0, end = 2}, {id = "b", start = 2, end = 3.5}, {id = "c", start = 3.5, end = 9}}
	testing.expect_value(t, shot_at(shots, 0), 0)
	testing.expect_value(t, shot_at(shots, 1.99), 0)
	testing.expect_value(t, shot_at(shots, 2 - 1e-12), 1)
	testing.expect_value(t, shot_at(shots, 100), 2)
}

@(test)
which_frame_to_ask_for :: proc(t: ^testing.T) {
	full := Frame_Key{1, 300, .Final, {1920, 1080}, true}
	moved := Frame_State {
		target   = full,
		now      = 10,
		moved_at = 10,
	}

	// A preview at once, then the full frame when the playhead has rested.
	key, ask, wait := next_frame(moved)
	testing.expect(t, ask)
	testing.expect_value(t, key, preview_key(full))
	rested := moved
	rested.have_preview = true
	_, ask, wait = next_frame(rested)
	testing.expect(t, !ask)
	near(t, wait, SETTLE)
	rested.now += SETTLE + 0.001
	key, ask, _ = next_frame(rested)
	testing.expect(t, ask)
	testing.expect_value(t, key, full)
	// Longer with the mouse still down.
	rested.held = true
	_, ask, _ = next_frame(rested)
	testing.expect(t, !ask)

	// No previews where full frames are quick.
	quick := moved
	quick.full_seconds = FAST / 2
	key, ask, _ = next_frame(quick)
	testing.expect(t, ask)
	testing.expect_value(t, key, full)

	// One request at a time, and none before the stage has a size.
	busy := moved
	busy.busy = true
	_, ask, wait = next_frame(busy)
	testing.expect(t, !ask && wait < 0)
	unsized := moved
	unsized.target.size = {}
	_, ask, _ = next_frame(unsized)
	testing.expect(t, !ask)

	// The frame on show is asked for again now and then, in case its copy changed.
	shown := moved
	shown.have_full, shown.asked_at = true, 9.5
	_, ask, wait = next_frame(shown)
	testing.expect(t, !ask)
	near(t, wait, RECHECK - 0.5)
	shown.now = 9.5 + RECHECK
	key, ask, _ = next_frame(shown)
	testing.expect(t, ask)
	testing.expect_value(t, key, full)
}

@(test)
the_clock_follows_the_sound :: proc(t: ^testing.T) {
	c := Clock{10, 100}
	near(t, clock_time(c, 101.5), 11.5)
	// A sound card that says it is a little behind, in steps, is caught up with smoothly:
	// time never stands still or goes back.
	last := clock_time(c, 100)
	for i in 1 ..= 600 {
		now := 100 + f64(i) / 60
		heard := math.floor((10 + (now - 100) - 0.04) / 0.02) * 0.02
		c = clock_follow(c, heard, now)
		time := clock_time(c, now)
		testing.expectf(t, time > last && time - last < 2.0 / 60, "%v after %v", time, last)
		last = time
	}
	testing.expectf(t, abs(last - 19.95) < 0.015, "%v", last)
	// Far off, it jumps.
	near(t, clock_time(clock_follow(c, 3, 200), 200), 3)
}

@(test)
which_frame_to_play_next :: proc(t: ^testing.T) {
	have: [8]bool
	// Before it starts, the one on show; after that, the next.
	testing.expect_value(t, next_play_frame(have[:], 100, 0), 0)
	testing.expect_value(t, next_play_frame(have[:], 100, 1), 1)
	have[1] = true
	testing.expect_value(t, next_play_frame(have[:], 100, 1), 2)

	// Where three frames play while one renders, every third, and never one that would come
	// too late. The rest once those are ready.
	have = {}
	testing.expect_value(t, next_play_frame(have[:], 99, 3), 3)
	testing.expect_value(t, next_play_frame(have[:], 100, 3), 5)
	have[5] = true
	testing.expect_value(t, next_play_frame(have[:], 100, 3), 3)

	for &h in have {
		h = true
	}
	testing.expect_value(t, next_play_frame(have[:], 100, 1), -1)
	// Too slow to have anything in time, and past the film's end.
	have = {}
	testing.expect_value(t, next_play_frame(have[:], 100, 20), 7)
	testing.expect_value(t, next_play_frame(nil, 100, 1), -1)
}

@(test)
fields_read_as_words :: proc(t: ^testing.T) {
	testing.expect_value(t, field_label("focusDistance"), "Focus distance")
	testing.expect_value(t, field_label("x"), "X")
	testing.expect_value(t, number(0), "0")
	testing.expect_value(t, number(-0.00001), "0")
	testing.expect_value(t, number(1.5), "1.5")
	testing.expect_value(t, number(100), "100")
	testing.expect_value(t, number(1234.56), "1234.6")
}

@(test)
films_are_named_from_the_root :: proc(t: ^testing.T) {
	root, err := filepath.join({ODIN_ROOT, "somewhere"}, context.temp_allocator)
	testing.expect(t, err == nil)
	inside, _ := filepath.join({root, "films", "a.film.json"}, context.temp_allocator)
	name := film_path(inside, root)
	defer delete(name)
	testing.expect_value(t, name, "films/a.film.json")
	// One outside keeps its whole path, also when the root's name begins its own.
	beside, _ := filepath.join({ODIN_ROOT, "somewhere-else", "b.film.json"}, context.temp_allocator)
	outside := film_path(beside, root)
	defer delete(outside)
	testing.expect(t, filepath.is_abs(outside))
}

@(test)
arguments :: proc(t: ^testing.T) {
	args, error := parse_args({"--software", "a.film.json", "--at", "12.5", "--size", "1440x900"})
	defer delete(args.root)
	defer delete(args.film)
	testing.expect_value(t, error, "")
	testing.expect_value(t, args.at, 12.5)
	testing.expect_value(t, args.size, [2]int{1440, 900})
	testing.expect_value(t, args.film, "a.film.json")
	testing.expect(t, args.software)
	for bad in ([?][]string{{"--at"}, {"--at", "soon"}, {"--size", "1440"}, {"--size", "10x10"}, {"--what"}, {"a", "b"}}) {
		_, error = parse_args(bad)
		testing.expectf(t, error != "", "%v should be refused", bad)
	}
}
