//! Software-rendered golden-image tests. Set `STUDIO_UPDATE_STAGE_GOLDENS=1` and run
//! `cargo test --release -p stage --test golden` to regenerate `fixtures/stage/*.png`.

use film::{Anchors, Film, FPS, state_at};
use stage::{Lift, MAX_LIFTS, Options, Pass, Rain, Splash, Stage, StageState, Streak};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stage")
}

fn film() -> Film {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/film/inkling.film.json");
    Film::from_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn write_png(path: PathBuf, width: u32, height: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(rgba).unwrap();
}

fn read_png(path: PathBuf) -> Vec<u8> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut out = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut out).unwrap();
    out
}

fn render_at(stage: &mut Stage, film: &Film, t: f64, pass: Pass) -> Vec<u8> {
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let frame = state_at(film, t, &params, &Anchors::default()).unwrap();
    stage.render_pass(&StageState::from(&frame), pass).unwrap()
}

fn compare(name: &str, got: &[u8], width: u32, height: u32) {
    let path = fixture_root().join(name);
    if std::env::var_os("STUDIO_UPDATE_STAGE_GOLDENS").is_some() || !path.exists() {
        write_png(path, width, height, got);
        return;
    }
    let want = read_png(path);
    assert_eq!(want.len(), got.len(), "{name} size");
    let mut max_diff = 0u8;
    let mut different = 0usize;
    for (&a, &b) in want.iter().zip(got) {
        let diff = a.abs_diff(b);
        max_diff = max_diff.max(diff);
        if diff > 3 { different += 1; }
    }
    assert!(different <= want.len() / 500, "{name}: {different} bytes differ by >3 (max {max_diff})");
}

#[test]
fn inkling_frames_and_passes_match_goldens() {
    std::fs::create_dir_all(fixture_root()).unwrap();
    let (w, h) = (96, 54);
    let mut stage = Stage::new(w, h, Options { taps: 16, msaa: 1, software: true }).unwrap();
    let film = film();
    for t in [0.0, 6.0, 20.0, 33.0] {
        let got = render_at(&mut stage, &film, t, Pass::Final);
        compare(&format!("inkling-t{}.png", t as u32), &got, w, h);
        if t == 33.0 {
            let maxc = got.chunks_exact(4).map(|p| p[..3].iter().copied().max().unwrap()).max().unwrap();
            assert!(maxc < 20, "t=33 fade should be near black, max {maxc}");
        }
    }
    for pass in [Pass::Scene, Pass::Depth, Pass::Coc, Pass::Dof, Pass::Bloom] {
        let got = render_at(&mut stage, &film, 0.0, pass);
        compare(&format!("pass-{pass:?}.png").to_lowercase(), &got, w, h);
    }
}

#[test]
fn inkling_title_and_focus_invariants() {
    let (w, h) = (96, 54);
    let mut stage = Stage::new(w, h, Options { taps: 16, msaa: 1, software: true }).unwrap();
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut title_time = None;
    for i in 0..(film.duration * FPS as f64) as u64 {
        let t = i as f64 / FPS as f64;
        if !state_at(&film, t, &params, &Anchors::default()).unwrap().titles.is_empty() {
            title_time = Some(t);
            break;
        }
    }
    let t = title_time.expect("inkling has a title");
    let frame = state_at(&film, t, &params, &Anchors::default()).unwrap();
    assert!(!frame.titles.is_empty());
    let pixels = render_at(&mut stage, &film, t, Pass::Final);
    assert!(pixels.chunks_exact(4).any(|p| p[..3].iter().map(|&c| u32::from(c)).sum::<u32>() > 30));
}

#[test]
fn a_raised_element_floats_over_the_window_with_a_shadow() {
    let (w, h) = (320, 180);
    let mut stage = Stage::new(w, h, Options { taps: 16, msaa: 4, software: true }).unwrap();
    stage.set_twin(&vec![160; 2880 * 1800 * 4], 2880, 1800).unwrap();
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut state = StageState::from(&state_at(&film, 12.0, &params, &Anchors::default()).unwrap());
    state.blur = 0.0;
    state.grain = 0.0;
    let flat = stage.render(&state).unwrap();

    // A red 400 x 300 pt element in the middle of the window.
    let lift = |height| Lift {
        rgba: [200, 0, 0, 255].repeat(800 * 600),
        origin: [1040, 600],
        size: [800, 600],
        border_box: [1040.0, 600.0, 1840.0, 1200.0],
        height,
    };
    stage.set_lifts(vec![lift(80.0)]).unwrap();
    let raised = stage.render(&state).unwrap();
    let pixels = || flat.chunks_exact(4).zip(raised.chunks_exact(4));
    let red = pixels().filter(|(_, r)| r[0] > 60 && r[1] < 20).count();
    assert!(red > 500, "the raised element is not drawn: {red} red pixels");
    let shaded = pixels()
        .filter(|(f, r)| r[1] > 20 && u16::from(r[1]) + 8 < u16::from(f[1]))
        .count();
    assert!(shaded > 100, "no shadow on the window: {shaded} darkened pixels");

    stage.set_lifts(Vec::new()).unwrap();
    assert!(stage.render(&state).unwrap() == flat, "a cleared element is still drawn");
    assert!(stage.set_lifts((0..=MAX_LIFTS).map(|_| lift(1.0)).collect()).is_err());
}

#[test]
fn a_raised_elements_soft_edge_adds_only_its_share() {
    let (w, h) = (160, 90);
    let mut stage = Stage::new(w, h, Options { taps: 16, msaa: 4, software: true }).unwrap();
    stage.set_twin(&vec![60; 2880 * 1800 * 4], 2880, 1800).unwrap();
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut state = StageState::from(&state_at(&film, 12.0, &params, &Anchors::default()).unwrap());
    state.blur = 0.0;
    state.grain = 0.0;
    let bare = stage.render(&state).unwrap();
    // White at one step of alpha, premultiplied, as an antialiased edge or a glow ends.
    stage
        .set_lifts(vec![Lift {
            rgba: [1, 1, 1, 1].repeat(800 * 600),
            origin: [1040, 600],
            size: [800, 600],
            border_box: [1040.0, 600.0, 1040.0, 600.0],
            height: 20.0,
        }])
        .unwrap();
    let faint = stage.render(&state).unwrap();
    let most = bare.iter().zip(&faint).map(|(b, f)| b.abs_diff(*f)).max().unwrap();
    // One step of white in linear light is a few steps of sRGB on a dark window.
    assert!(most <= 8, "an all but invisible element changes pixels by {most}");
}

#[test]
fn rain_falls_behind_and_in_front_of_a_raised_element() {
    let (w, h) = (320, 180);
    let mut stage = Stage::new(w, h, Options { taps: 16, msaa: 4, software: true }).unwrap();
    stage.set_twin(&vec![60; 2880 * 1800 * 4], 2880, 1800).unwrap();
    let film = film();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let mut state = StageState::from(&state_at(&film, 12.0, &params, &Anchors::default()).unwrap());
    state.blur = 0.0;
    state.grain = 0.0;
    // A 400 x 300 pt element over the middle of the window, 80 pt up.
    stage
        .set_lifts(vec![Lift {
            rgba: [40, 40, 40, 255].repeat(800 * 600),
            origin: [1040, 600],
            size: [800, 600],
            border_box: [1040.0, 600.0, 1840.0, 1200.0],
            height: 80.0,
        }])
        .unwrap();
    let dry = stage.render(&state).unwrap();
    let mut changed = |rain: Rain| {
        stage.set_rain(rain).unwrap();
        let wet = stage.render(&state).unwrap();
        dry.chunks_exact(4).zip(wet.chunks_exact(4)).filter(|(d, w)| w[2] > d[2].saturating_add(8)).count()
    };
    let under = state.lift + 20.0;
    let over = state.lift + 140.0;
    let ring = |y| Rain { splashes: vec![Splash { centre: [0.0, y, 0.0], radius: 60.0, alpha: 1.0 }], streaks: vec![] };
    let drop = |y| Rain { streaks: vec![Streak { tail: [0.0, y + 60.0, 0.0], head: [0.0, y, 0.0], alpha: 1.0 }], splashes: vec![] };
    assert_eq!(changed(ring(under)), 0, "a splash under the element shows through it");
    assert!(changed(ring(over)) > 20, "a splash over the element is not drawn");
    assert!(changed(drop(over)) > 10, "a drop over the element is not drawn");
    assert_eq!(changed(Rain::default()), 0, "cleared rain is still drawn");
}
