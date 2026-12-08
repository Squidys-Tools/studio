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
    let tip = count(&hover, px - 2, py - 2, px + 3, py + 3, dark);
    assert!(tip > 0, "arrow tip around the pointer position ({px},{py})");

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

#[test]
fn inkling_mascot_sprites_follow_their_visible_clock() {
    let (player, _film, _params) = inkling_player();
    let mascot = |t: f64| player.debug_sprite_index("ink-blot", t).unwrap();
    assert!(mascot(0.0) != mascot(1.0), "mascot wakes on the opening macro shot");
    assert!(mascot(1.0) != mascot(2.0), "mascot keeps moving through the opening wake");
    assert_eq!(
        mascot(6.0),
        mascot(10.0),
        "the real sidebar mascot is asleep while no live canvas is visible"
    );
    assert!(
        mascot(15.0) != mascot(20.0),
        "the live search eyes wake the shared mascot clock"
    );

    let eyes = |t: f64| player.debug_sprite_index("search-eyes", t).unwrap();
    assert_eq!(eyes(0.0), eyes(14.0), "eyes have no visible rest animation before search opens");
    assert!(
        eyes(15.0) != eyes(16.5),
        "eyes move once the search field is visible and typing has begun"
    );
}
