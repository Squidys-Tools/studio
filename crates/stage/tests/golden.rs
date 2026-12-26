//! Software-rendered golden-image tests. Set `STUDIO_UPDATE_STAGE_GOLDENS=1` and run
//! `cargo test --release -p stage --test golden` to regenerate `fixtures/stage/*.png`.

use film::{Anchors, Film, FPS, state_at};
use stage::{Options, Pass, Stage, StageState};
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
