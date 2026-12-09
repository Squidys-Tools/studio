//! Frame sequences: per-frame files, the dedupe manifest and crops.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use studio::play::CopyPlayer;
use studio::raster::Raster;
use studio::sequence::{
    Duplicates, SequenceOptions, device_crop, frame_name, parse_crop, render_sequence,
};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_film(name: &str) -> film::Film {
    let src = std::fs::read_to_string(fixture_root().join("fixtures/film").join(name)).unwrap();
    film::Film::from_json(&src).unwrap()
}

/// The animated fixture: sprites change at frames 6, 12 and 18 and a panel opens at 24.
fn animated(scale: f32) -> (CopyPlayer, film::Film) {
    let player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/animated.html"),
        200,
        100,
        scale,
    );
    (player, load_film("animated.film.json"))
}

fn play_fixture() -> (CopyPlayer, film::Film) {
    let player = CopyPlayer::load(
        &fixture_root().join("fixtures/copies/play.html"),
        300,
        240,
        1.0,
    );
    (player, load_film("copy-play.film.json"))
}

/// What the player shows at each frame, evaluated the way the sequence evaluates it.
fn expected_frames(mut player: CopyPlayer, film: &film::Film, count: u32, fps: f64) -> Vec<Raster> {
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let anchors = player.anchors();
    (0..count)
        .map(|index| {
            let at = f64::from(index) / fps;
            let frame = film::state_at(film, at, &params, &anchors).unwrap();
            let script = film::script_at(film, at, &params, &anchors).unwrap();
            player.frame(&frame, &script)
        })
        .collect()
}

fn scratch(name: &str) -> PathBuf {
    let dir = fixture_root().join(".scratch/tests/sequence").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn decode(path: &Path) -> (u32, u32, Vec<u8>) {
    let image = image::open(path)
        .unwrap_or_else(|e| panic!("decode {}: {e}", path.display()))
        .to_rgba8();
    (image.width(), image.height(), image.into_raw())
}

fn manifest_frames(out: &Path) -> (manifest::Manifest, Vec<String>) {
    let text = std::fs::read_to_string(out.join("manifest.json")).unwrap();
    manifest::parse(&text)
}

/// The manifest is flat JSON; read the fields the tests check without a JSON dependency.
mod manifest {
    pub struct Manifest {
        pub count: usize,
        pub unique: usize,
        pub width: u32,
        pub height: u32,
        pub crop: String,
    }

    fn field<'a>(text: &'a str, name: &str) -> &'a str {
        let start = text
            .find(&format!("\"{name}\":"))
            .unwrap_or_else(|| panic!("no {name}"))
            + name.len()
            + 3;
        let rest = &text[start..];
        let end = if rest.starts_with('[') {
            rest.find(']').unwrap() + 1
        } else {
            rest.find([',', '\n']).unwrap()
        };
        rest[..end].trim()
    }

    pub fn parse(text: &str) -> (Manifest, Vec<String>) {
        let frames = field(text, "frames");
        let frames = frames[1..frames.len() - 1]
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_matches('"').to_string())
            .collect();
        (
            Manifest {
                count: field(text, "count").parse().unwrap(),
                unique: field(text, "unique").parse().unwrap(),
                width: field(text, "width").parse().unwrap(),
                height: field(text, "height").parse().unwrap(),
                crop: field(text, "crop").to_string(),
            },
            frames,
        )
    }
}

fn opts(count: u32, duplicates: Duplicates, workers: usize) -> SequenceOptions {
    SequenceOptions {
        count,
        fps: 24.0,
        crop: None,
        duplicates,
        workers,
    }
}

#[test]
fn every_frame_file_holds_the_players_pixels_and_repeats_share_one_encode() {
    let out = scratch("linked");
    let (mut player, film) = animated(1.0);
    let stats = render_sequence(
        &mut player,
        &film,
        1.0,
        &out,
        &opts(48, Duplicates::Link, 2),
    )
    .unwrap();
    let (expected_player, film) = animated(1.0);
    let expected = expected_frames(expected_player, &film, 48, 24.0);
    let distinct: HashSet<&[u8]> = expected.iter().map(|r| r.rgba.as_slice()).collect();
    assert_eq!(
        stats.unique as usize,
        distinct.len(),
        "one encode per distinct raster"
    );
    assert!(
        stats.unique < 24,
        "48 frames with five visible changes dedupe: {}",
        stats.unique
    );

    let (manifest, frames) = manifest_frames(&out);
    assert_eq!(
        (manifest.count, manifest.unique),
        (48, stats.unique as usize)
    );
    assert_eq!(
        (manifest.width, manifest.height, manifest.crop.as_str()),
        (200, 100, "null")
    );
    assert_eq!(frames.len(), 48);
    let files: HashSet<&String> = frames.iter().collect();
    assert_eq!(
        files.len(),
        stats.unique as usize,
        "the manifest names one file per distinct raster"
    );
    for (index, raster) in expected.iter().enumerate() {
        let own = decode(&out.join(frame_name(index as u32)));
        let mapped = decode(&out.join(&frames[index]));
        assert_eq!((own.0, own.1), (raster.width, raster.height));
        assert!(
            own.2 == *raster.rgba,
            "frame {index} file differs from the player"
        );
        assert!(
            mapped.2 == *raster.rgba,
            "frame {index} manifest file differs from the player"
        );
        // The manifest names the first frame that showed these pixels.
        let first = expected.iter().position(|r| r.rgba == raster.rgba).unwrap();
        assert_eq!(frames[index], frame_name(first as u32));
    }
}

#[test]
fn rerendering_into_an_old_sequence_never_writes_through_its_links() {
    let out = scratch("rerun");
    // The first run leaves most frames hard-linked to a few files.
    let (mut player, film) = animated(1.0);
    render_sequence(
        &mut player,
        &film,
        1.0,
        &out,
        &opts(48, Duplicates::Link, 2),
    )
    .unwrap();
    // The second run writes in frame order on this thread, so a write through an old link
    // would deterministically clobber an earlier frame.
    let (mut player, film) = play_fixture();
    render_sequence(
        &mut player,
        &film,
        1.0,
        &out,
        &opts(48, Duplicates::Link, 0),
    )
    .unwrap();
    let (expected_player, film) = play_fixture();
    let expected = expected_frames(expected_player, &film, 48, 24.0);
    for (index, raster) in expected.iter().enumerate() {
        let (w, h, rgba) = decode(&out.join(frame_name(index as u32)));
        assert_eq!((w, h), (300, 240));
        assert!(
            rgba == *raster.rgba,
            "frame {index} after rerender differs from the player"
        );
    }
}

#[test]
fn unique_mode_writes_only_first_frames_and_drops_stale_duplicates() {
    let out = scratch("unique");
    let (mut player, film) = animated(1.0);
    render_sequence(
        &mut player,
        &film,
        1.0,
        &out,
        &opts(48, Duplicates::Link, 2),
    )
    .unwrap();
    let (mut player, film) = animated(1.0);
    let stats = render_sequence(
        &mut player,
        &film,
        1.0,
        &out,
        &opts(48, Duplicates::Skip, 2),
    )
    .unwrap();
    let (_, frames) = manifest_frames(&out);
    let pngs: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".png"))
        .collect();
    assert_eq!(pngs.len(), stats.unique as usize, "{pngs:?}");
    let named: HashSet<&String> = frames.iter().collect();
    assert!(pngs.iter().all(|png| named.contains(png)));
    let (expected_player, film) = animated(1.0);
    for (index, raster) in expected_frames(expected_player, &film, 48, 24.0)
        .iter()
        .enumerate()
    {
        assert!(
            decode(&out.join(&frames[index])).2 == *raster.rgba,
            "frame {index}"
        );
    }
}

#[test]
fn crop_writes_the_css_region_in_device_px_and_dedupes_on_it() {
    let out = scratch("crop");
    let (mut player, film) = animated(2.0);
    // The badge panel's corner of the copy, CSS 100,30 to 200,70.
    let crop = parse_crop("100,30,100,40").unwrap();
    let options = SequenceOptions {
        crop: Some(crop),
        ..opts(48, Duplicates::Link, 2)
    };
    let stats = render_sequence(&mut player, &film, 2.0, &out, &options).unwrap();
    assert_eq!((stats.width, stats.height), (200, 80));
    let (manifest, frames) = manifest_frames(&out);
    assert_eq!(manifest.crop, "[200,60,200,80]");
    let (expected_player, film) = animated(2.0);
    let expected = expected_frames(expected_player, &film, 48, 24.0);
    let cut = |r: &Raster| -> Vec<u8> {
        (60..140)
            .flat_map(|y| {
                r.rgba[((y * r.width + 200) * 4) as usize..((y * r.width + 400) * 4) as usize]
                    .to_vec()
            })
            .collect()
    };
    let distinct: HashSet<Vec<u8>> = expected.iter().map(cut).collect();
    assert_eq!(stats.unique as usize, distinct.len());
    for (index, raster) in expected.iter().enumerate() {
        let (w, h, rgba) = decode(&out.join(frame_name(index as u32)));
        assert_eq!((w, h), (200, 80));
        assert!(
            rgba == cut(raster),
            "frame {index} crop differs from the player region"
        );
        assert!(decode(&out.join(&frames[index])).2 == rgba);
    }
}

#[test]
fn crops_round_outward_clamp_to_the_frame_and_reject_empty_regions() {
    assert_eq!(
        device_crop([10.0, 20.0, 30.0, 40.0], 2.0, 2880, 1800),
        Ok([20, 40, 80, 120])
    );
    assert_eq!(
        device_crop([0.3, 0.3, 1.0, 1.0], 1.5, 100, 100),
        Ok([0, 0, 2, 2])
    );
    assert!(
        device_crop([2000.0, 0.0, 10.0, 10.0], 2.0, 2880, 1800).is_err(),
        "outside the frame"
    );
    assert!(
        device_crop([0.0, 0.0, 0.0, 10.0], 2.0, 2880, 1800).is_err(),
        "empty"
    );
    assert!(device_crop([f64::NAN, 0.0, 1.0, 1.0], 2.0, 2880, 1800).is_err());
    assert_eq!(
        device_crop([-10.0, 850.0, 100.0, 100.0], 2.0, 2880, 1800),
        Ok([0, 1700, 180, 1800])
    );
    assert_eq!(parse_crop(" 1, 2.5 ,3,4").unwrap(), [1.0, 2.5, 3.0, 4.0]);
    assert!(parse_crop("1,2,3").is_err());
    assert!(parse_crop("1,2,3,x").is_err());
}
