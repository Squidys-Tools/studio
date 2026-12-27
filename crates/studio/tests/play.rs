//! Pixel behavior of film-script playback on a copy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use studio::play::CopyPlayer;
use studio::raster::Raster;

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn film() -> film::Film {
    let src =
        std::fs::read_to_string(fixture_root().join("fixtures/film/copy-play.film.json")).unwrap();
    film::Film::from_json(&src).unwrap()
}

fn eval(
    player: &CopyPlayer,
    film: &film::Film,
    params: &BTreeMap<String, f64>,
    t: f64,
) -> (film::Frame, film::ScriptState) {
    let anchors = player.anchors();
    (
        film::state_at(film, t, params, &anchors).unwrap(),
        film::script_at(film, t, params, &anchors).unwrap(),
    )
}

fn player() -> (CopyPlayer, film::Film, BTreeMap<String, f64>) {
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/play.html"),
        300,
        240,
        1.0,
    );
    (player, film, params)
}

fn frame_at(
    player: &mut CopyPlayer,
    film: &film::Film,
    params: &BTreeMap<String, f64>,
    t: f64,
) -> Raster {
    let (frame, script) = eval(player, film, params, t);
    player.frame(&frame, &script)
}

fn near(p: [u8; 4], rgb: [u8; 3]) -> bool {
    p[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 24)
}

fn count(r: &Raster, x0: u32, y0: u32, x1: u32, y1: u32, f: impl Fn([u8; 4]) -> bool) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| f(r.pixel(x, y)))
        .count()
}

fn dark(p: [u8; 4]) -> bool {
    p[..3].iter().all(|&c| c < 90)
}

#[test]
fn hover_press_and_pointer_reach_the_button() {
    let (mut player, film, params) = player();
    let hover = frame_at(&mut player, &film, &params, 0.6);
    assert!(
        near(hover.pixel(30, 45), [240, 130, 20]),
        "hover color: {:?}",
        hover.pixel(30, 45)
    );
    let button = player.anchors().boxes["button"];
    let px = ((button[0] + button[2]) / 2.0).round() as u32;
    let py = ((button[1] + button[3]) / 2.0).round() as u32;
    let tip_x = px + 4;
    let tip_y = py + 1;
    let tip = count(&hover, tip_x - 2, tip_y - 2, tip_x + 3, tip_y + 3, dark);
    assert!(
        tip > 0,
        "arrow tip at the hotspot offset from the pointer position ({tip_x},{tip_y})"
    );

    let press = frame_at(&mut player, &film, &params, 0.85);
    assert!(
        near(press.pixel(30, 45), [150, 20, 20]),
        "pressed color: {:?}",
        press.pixel(30, 45)
    );
    let after = frame_at(&mut player, &film, &params, 1.0);
    assert!(
        near(after.pixel(30, 45), [240, 130, 20]),
        "press window ends: {:?}",
        after.pixel(30, 45)
    );
}

#[test]
fn parked_pointer_draws_an_arrow_without_hovering() {
    let src = std::fs::read_to_string(fixture_root().join("fixtures/film/copy-play.film.json"))
        .unwrap()
        .replace("    \"pointer\": [10, 10],", "    \"pointer\": [30, 30],");
    assert!(src.contains("\"pointer\": [30, 30]"));
    let film = film::Film::from_json(&src).unwrap();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/play.html"),
        300,
        240,
        1.0,
    );

    let parked = frame_at(&mut player, &film, &params, 0.0);
    assert!(
        near(parked.pixel(80, 30), [40, 110, 220]),
        "parked pointer does not hover the button: {:?}",
        parked.pixel(80, 30)
    );
    assert!(
        !player.debug_state()["anchor-class:button"].contains("is-hover"),
        "parked pointer leaves the hover class unset: {}",
        player.debug_state()["anchor-class:button"]
    );
    assert!(
        count(&parked, 30, 30, 52, 62, dark) > 0,
        "the parked pointer still draws its arrow"
    );

    let moved = frame_at(&mut player, &film, &params, 0.6);
    assert!(
        near(moved.pixel(80, 30), [240, 130, 20]),
        "the first pointer move starts hover input: {:?}",
        moved.pixel(80, 30)
    );
}

#[test]
fn unscripted_pointer_draws_no_arrow() {
    let src = std::fs::read_to_string(fixture_root().join("fixtures/film/copy-play.film.json"))
        .unwrap()
        .replace("    \"pointer\": [10, 10],\n", "");
    assert!(!src.contains("\"pointer\": [10, 10]"));
    let film = film::Film::from_json(&src).unwrap();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/play.html"),
        300,
        240,
        1.0,
    );
    let frame = frame_at(&mut player, &film, &params, 0.0);
    assert_eq!(
        count(&frame, 151, 118, 159, 126, dark),
        0,
        "no arrow before the film places a pointer"
    );
}

#[test]
fn typed_prefix_grows() {
    let (mut player, film, params) = player();
    let one = frame_at(&mut player, &film, &params, 1.2);
    let four = frame_at(&mut player, &film, &params, 1.5);
    let one_n = count(&one, 27, 74, 160, 92, dark);
    let four_n = count(&four, 27, 74, 160, 92, dark);
    assert!(
        four_n > one_n + 8,
        "typed pixels grow from one to four characters: {one_n} -> {four_n}"
    );
}

#[test]
fn scroll_moves_list_contents() {
    let (mut player, film, params) = player();
    let before = frame_at(&mut player, &film, &params, 2.3);
    let after = frame_at(&mut player, &film, &params, 3.1);
    assert!(
        near(before.pixel(30, 114), [255, 230, 230]),
        "first row before scroll: {:?}",
        before.pixel(30, 114)
    );
    assert!(
        near(after.pixel(30, 114), [230, 230, 255]),
        "third row after a 48px scroll: {:?}",
        after.pixel(30, 114)
    );
}

#[test]
fn fired_action_route_and_time_reach_copy_css() {
    let (mut player, film, params) = player();
    let before = frame_at(&mut player, &film, &params, 3.3);
    assert!(
        near(before.pixel(200, 30), [255, 255, 255]),
        "toast absent before save: {:?}",
        before.pixel(200, 30)
    );
    let after = frame_at(&mut player, &film, &params, 3.5);
    assert!(
        near(after.pixel(200, 30), [20, 150, 70]),
        "toast present after save: {:?}",
        after.pixel(200, 30)
    );
    let routed = frame_at(&mut player, &film, &params, 4.5);
    assert!(
        near(routed.pixel(198, 108), [20, 20, 20]),
        "data-route reaches css: {:?}",
        routed.pixel(198, 108)
    );

    let t0 = frame_at(&mut player, &film, &params, 0.0);
    let t2 = frame_at(&mut player, &film, &params, 2.0);
    assert!(
        near(t0.pixel(196, 78), [190, 40, 190]),
        "mover at t=0: {:?}",
        t0.pixel(196, 78)
    );
    assert!(
        !near(t2.pixel(196, 78), [190, 40, 190]),
        "mover leaves its t=0 position: {:?}",
        t2.pixel(196, 78)
    );
    assert!(
        near(t2.pixel(232, 78), [190, 40, 190]),
        "mover follows --t: {:?}",
        t2.pixel(232, 78)
    );
}

#[test]
fn cache_reuses_raster_for_camera_only_motion() {
    let (mut player, film, params) = player();
    let (mut frame, script) = eval(&player, &film, &params, 0.6);
    let first = player.frame(&frame, &script);
    assert_eq!(player.color_renders, 1);
    *frame.values.get_mut("camera.distance").unwrap() += 100.0;
    *frame.values.get_mut("camera.azimuth").unwrap() += 4.0;
    let cached = player.frame(&frame, &script);
    assert_eq!(
        player.color_renders, 1,
        "camera-only motion repaints nothing"
    );
    assert!(Arc::ptr_eq(&first.rgba, &cached.rgba));

    let (frame, script) = eval(&player, &film, &params, 0.61);
    player.frame(&frame, &script);
    assert_eq!(player.color_renders, 2, "copy motion repaints once");
}

#[test]
fn time_alone_repaints_only_a_copy_that_reads_it() {
    let (mut player, film, params) = player();
    let (mut frame, script) = eval(&player, &film, &params, 0.6);
    player.frame(&frame, &script);
    *frame.values.get_mut("twinTime").unwrap() += 0.5;
    player.frame(&frame, &script);
    assert_eq!(player.color_renders, 2, "play.html reads --t, so time repaints it");

    let html = std::fs::read_to_string(fixture_root().join("fixtures/copies/play.html")).unwrap();
    let still = html.replace("transform: translateX(calc(var(--t) * 18px));", "");
    assert_ne!(html, still);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("play-still.html");
    std::fs::write(&path, still).unwrap();
    let mut player = CopyPlayer::load(&path, 300, 240, 1.0);
    let (mut frame, script) = eval(&player, &film, &params, 0.6);
    player.frame(&frame, &script);
    *frame.values.get_mut("twinTime").unwrap() += 0.5;
    player.frame(&frame, &script);
    assert_eq!(player.color_renders, 1, "a copy that never reads --t is not repainted for time");
}

#[test]
fn time_that_no_longer_changes_the_paint_reuses_the_last_raster() {
    let html = std::fs::read_to_string(fixture_root().join("fixtures/copies/play.html")).unwrap();
    // The mover slides for one second of twin time, then rests while `--t` keeps changing.
    let settles = html.replace("translateX(calc(var(--t) * 18px))", "translateX(calc(min(var(--t), 1) * 18px))");
    assert_ne!(html, settles);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("play-settles.html");
    std::fs::write(&path, settles).unwrap();
    let (_, film, params) = player();
    let mut player = CopyPlayer::load(&path, 300, 240, 1.0);
    let (mut frame, script) = eval(&player, &film, &params, 0.6);
    let mut at = |player: &mut CopyPlayer, twin: f64| {
        *frame.values.get_mut("twinTime").unwrap() = twin;
        player.frame(&frame, &script)
    };
    let moving = at(&mut player, 0.5);
    let rested = at(&mut player, 2.0);
    assert_eq!(player.profile.paints, 2, "motion rasterizes");
    assert!(moving.rgba != rested.rgba);
    let later = at(&mut player, 3.0);
    assert_eq!((player.profile.paints, player.profile.reused), (2, 1), "a settled paint is recorded, not rasterized");
    assert!(Arc::ptr_eq(&rested.rgba, &later.rgba), "the reused raster is the same upload");

    // The reused raster is exactly what a fresh rasterization gives.
    let mut fresh = CopyPlayer::load(&path, 300, 240, 1.0);
    assert!(at(&mut fresh, 3.0).rgba == later.rgba);
    assert_eq!(fresh.profile.reused, 0);
}

#[test]
#[ignore = "timing measurement, not a correctness test"]
fn measure_frame_cache_cost_at_1440x900_scale2() {
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/play.html"),
        1440,
        900,
        2.0,
    );
    let (mut frame, script) = eval(&player, &film, &params, 0.6);
    let miss_start = std::time::Instant::now();
    player.frame(&frame, &script);
    let miss = miss_start.elapsed();

    *frame.values.get_mut("camera.distance").unwrap() += 100.0;
    let hit_start = std::time::Instant::now();
    player.frame(&frame, &script);
    let hit = hit_start.elapsed();
    println!("1440x900 scale2 frame: miss={miss:?} cache-hit={hit:?}");
}


fn inkling_player() -> (CopyPlayer, film::Film, BTreeMap<String, f64>) {
    let src = std::fs::read_to_string(fixture_root().join("fixtures/film/inkling.film.json")).unwrap();
    let film = film::Film::from_json(&src).unwrap();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let player = CopyPlayer::load(
        &fixture_root().join("copies/inkling/index.html"),
        1440,
        900,
        0.5,
    );
    (player, film, params)
}

fn apply_inkling(
    player: &mut CopyPlayer,
    film: &film::Film,
    params: &BTreeMap<String, f64>,
    t: f64,
) {
    let (frame, script) = eval(player, film, params, t);
    player.frame(&frame, &script);
}

#[test]
fn inkling_copy_follows_the_trailer_script() {
    let (mut player, film, params) = inkling_player();

    apply_inkling(&mut player, &film, &params, 13.0);
    let state = player.debug_state();
    assert!(
        state["root-class"].split_whitespace().any(|class| class == "did-capture"),
        "capture did-class at 13s: {}",
        state["root-class"]
    );
    let landed = player.anchors().boxes["landed-card"];
    assert!(
        landed[2] > landed[0] + 100.0 && landed[3] > landed[1] + 80.0,
        "landed card has a real box after capture: {landed:?}"
    );

    apply_inkling(&mut player, &film, &params, 16.75);
    let state = player.debug_state();
    assert_eq!(state["typed:@search-field"], "in the ra");
    let field = player.anchors().boxes["search-field"];
    assert!(
        field[2] > field[0] + 250.0 && field[3] > field[1] + 10.0,
        "expanded search field box: {field:?}"
    );

    apply_inkling(&mut player, &film, &params, 18.0);
    let state = player.debug_state();
    assert_eq!(state["typed:@search-field"], "in the rain");
    assert_eq!(state.get("route").map(String::as_str), Some("results"));
    for id in ["did-query", "did-enter", "did-results"] {
        assert!(
            state["root-class"].split_whitespace().any(|class| class == id),
            "{id} at 18s: {}",
            state["root-class"]
        );
    }
    for name in ["results-grid", "hero-card"] {
        let box_ = player.anchors().boxes[name];
        assert!(
            box_[2] > box_[0] && box_[3] > box_[1],
            "{name} has a nonzero results box: {box_:?}"
        );
    }

    apply_inkling(&mut player, &film, &params, 21.2);
    let state = player.debug_state();
    assert!(
        state["anchor-class:hero-card"].split_whitespace().any(|class| class == "is-hover"),
        "hero hit chain is hovered at the film's park point: {}",
        state["anchor-class:hero-card"]
    );
}

/// Sheet cells playback shows for (ink-blot, search-eyes) at film time t; None while hidden.
fn inkling_cells(
    player: &mut CopyPlayer,
    film: &film::Film,
    params: &BTreeMap<String, f64>,
    t: f64,
) -> (Option<usize>, Option<usize>) {
    let (frame, script) = eval(player, film, params, t);
    player.frame(&frame, &script);
    let twin = frame.get("twinTime");
    (player.debug_sprite_cell("ink-blot", twin), player.debug_sprite_cell("search-eyes", twin))
}

#[test]
fn inkling_mascot_sprites_follow_their_visible_clock() {
    let (mut player, film, params) = inkling_player();
    let mut cells = |t: f64| inkling_cells(&mut player, &film, &params, t);
    let (m0, e0) = cells(0.0);
    let (m1, _) = cells(1.0);
    let (m2, _) = cells(2.0);
    let (m6, _) = cells(6.0);
    let (m10, e10) = cells(10.0);
    assert!(m0.is_some() && m0 != m1 && m1 != m2, "the mascot wakes on the opening macro shot");
    assert_eq!(m6, m10, "the real sidebar mascot sleeps while no live canvas is visible");
    assert_eq!((e0, e10), (None, None), "the eyes are not shown before the search click");
    let (m15, e15) = cells(15.0);
    let (m20, e20) = cells(20.0);
    assert!(m15 != m20, "the live search eyes wake the shared mascot clock");
    assert!(e15.is_some() && e15 != e20, "the eyes play once the search field is shown");
}

#[test]
fn inkling_sprite_sheets_cover_the_whole_trailer() {
    let (player, film, params) = inkling_player();
    let frames = (film.duration * 24.0).round() as usize;
    let last_twin = (0..=frames)
        .map(|n| eval(&player, &film, &params, n as f64 / 24.0).0.get("twinTime"))
        .fold(0.0, f64::max);
    for anchor in ["ink-blot", "search-eyes"] {
        let (len, fps) = player.debug_sprite_timeline(anchor).expect(anchor);
        let needed = (last_twin * fps + 1e-6).floor() as usize + 1;
        assert!(len >= needed, "{anchor} covers {len} frames, the trailer needs {needed}: it would freeze");
    }
}

fn animated() -> (CopyPlayer, film::Film, BTreeMap<String, f64>) {
    let src = std::fs::read_to_string(fixture_root().join("fixtures/film/animated.film.json")).unwrap();
    let film = film::Film::from_json(&src).unwrap();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let player = CopyPlayer::load(&fixture_root().join("fixtures/copies/animated.html"), 200, 100, 1.0);
    (player, film, params)
}

const CELLS: [[u8; 3]; 4] = [[220, 40, 40], [40, 180, 60], [40, 80, 220], [128, 128, 128]];

#[test]
fn animated_elements_play_their_map_only_while_shown() {
    let (mut player, film, params) = animated();
    let mut last: Option<Raster> = None;
    let mut rasters = 0;
    for n in 0..48 {
        let t = n as f64 / 24.0;
        let r = frame_at(&mut player, &film, &params, t);
        // spin: map 0*6,1*6,2*6,3 over a 20x20 anchor at (20, 20), then rests on cell 3.
        let spin = CELLS[(n / 6).min(3)];
        assert!(near(r.pixel(30, 30), spin), "spin at frame {n}: {:?}", r.pixel(30, 30));
        assert_eq!(player.debug_sprite_cell("spin", t), Some((n / 6).min(3)));
        // The anchor's own black paint never shows under the sprite's transparent margin.
        assert!(near(r.pixel(21, 21), [255, 255, 255]), "spin margin at frame {n}");

        // badge: inside a panel that is display: none until the film's `open` at 1 s; its
        // cells sit 30px right of the anchor box at (110, 40) and count down 3-0.
        let open = t >= 1.0;
        assert_eq!(player.debug_sprite_cell("badge", t).is_some(), open, "badge shown at frame {n}");
        let badge = r.pixel(150, 50);
        if open {
            assert!(near(badge, CELLS[3 - n.min(3)]), "badge at frame {n}: {badge:?}");
            assert!(near(r.pixel(120, 50), [250, 240, 200]), "badge anchor paints nothing of its own");
        } else {
            assert!(near(badge, [255, 255, 255]), "hidden badge at frame {n}: {badge:?}");
        }

        // The stage uploads only when the raster pointer changes: same cells, same raster.
        if last.as_ref().is_none_or(|prev| !Arc::ptr_eq(&prev.rgba, &r.rgba)) {
            rasters += 1;
        }
        last = Some(r);
    }
    assert_eq!(player.color_renders, 2, "sprites never repaint the DOM; only `open` does");
    assert_eq!(player.profile.paints, 2);
    // spin changes at frames 6, 12 and 18; the panel opens at frame 24, where badge shows 3.
    assert_eq!(rasters, 5, "one upload per visible change");
}

/// What `--renderer bloodshot` relies on: the raised elements stacked back on the window
/// give the frame, sprites, typed text and pointer included. A raised element is drawn over
/// the rest, so the toast that overlaps the search bar is raised with it, above it.
#[test]
fn lifted_layers_stack_back_into_the_frame() {
    let (mut player, film, params) = inkling_player();
    for (t, names) in [(16.75, vec!["search-bar", "capture-toast"]), (21.2, vec!["hero-card", "search-bar"])] {
        let (frame, script) = eval(&player, &film, &params, t);
        let whole = player.frame(&frame, &script);
        let names: Vec<String> = names.into_iter().map(String::from).collect();
        let split = player.frame_lifted(&frame, &script, &names).unwrap();
        assert_eq!(split.layers.len(), names.len());
        let mut stacked = split.window.rgba.as_ref().clone();
        for layer in &split.layers {
            let b = layer.border_box;
            assert!(b[2] > b[0] && b[3] > b[1], "layer box at {t}s: {b:?}");
            for (under, over) in stacked.chunks_exact_mut(4).zip(layer.raster.rgba.chunks_exact(4)) {
                let keep = 255 - u32::from(over[3]);
                for c in 0..4 {
                    under[c] = (u32::from(over[c]) + (u32::from(under[c]) * keep + 127) / 255).min(255) as u8;
                }
            }
        }
        assert_ne!(split.window.rgba.as_ref(), whole.rgba.as_ref(), "nothing was lifted at {t}s");
        let off = stacked.iter().zip(whole.rgba.iter()).filter(|(a, b)| a.abs_diff(**b) > 3).count();
        assert!(off * 1000 < stacked.len(), "{off} channels differ at {t}s");
    }
    let (frame, script) = eval(&player, &film, &params, 21.2);
    let error = player.frame_lifted(&frame, &script, &["no-such".to_string()]).err().unwrap();
    assert!(error.contains("no-such"), "{error}");
}
