//! studio's API methods in-process, on fixture films and copies: `copy.frame` and
//! `stage.frame` (the same pixels as the CLI, files and players reused, a changed film not
//! served stale), and the jobs `copy.sequence`, `render.start` and `sound.bounce` (done,
//! cancelled mid-job, failed on bad input).

use api::{ErrorObject, Session};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use studio::methods::frames::{Players, Stages};

const STUDIO: &str = env!("CARGO_BIN_EXE_studio");

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            std::fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// A temp root with the fixture copies in `copies/` and films in `films/`.
fn root(tag: &str) -> Temp {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "studio-methods-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    copy_dir(&fixtures.join("copies"), &dir.join("copies"));
    copy_dir(&fixtures.join("film"), &dir.join("films"));
    Temp(dir)
}

fn session(root: &Path) -> Arc<Session> {
    Session::new(root, Arc::new(studio::methods::registry()))
}

/// Call a method; a job is waited for and its result returned.
fn call(s: &Arc<Session>, method: &str, params: Value) -> Result<Value, ErrorObject> {
    match api::call::call(s, method, params) {
        api::call::Outcome::Ok(v) => Ok(v),
        api::call::Outcome::Failed(e) => Err(e),
    }
}

fn ok(s: &Arc<Session>, method: &str, params: Value) -> Value {
    call(s, method, params.clone()).unwrap_or_else(|e| panic!("{method} {params}: {e:?}"))
}

fn fails(s: &Arc<Session>, method: &str, params: Value) -> ErrorObject {
    match call(s, method, params.clone()) {
        Ok(v) => panic!("{method} {params} answered {v}"),
        Err(e) => e,
    }
}

/// Run studio in `dir`; its stdout.
fn cli(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(STUDIO)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "studio {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn pixels(path: &Path) -> image::RgbaImage {
    image::open(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .to_rgba8()
}

fn same_bytes(a: &Path, b: &Path) {
    let (a_bytes, b_bytes) = (std::fs::read(a).unwrap(), std::fs::read(b).unwrap());
    assert!(
        a_bytes == b_bytes,
        "{} and {} differ ({} and {} bytes)",
        a.display(),
        b.display(),
        a_bytes.len(),
        b_bytes.len()
    );
}

fn mtime(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

/// Give an asset a distinctly newer mtime, so a stat hot path cannot miss the edit
/// because two writes landed in one filesystem timestamp tick.
fn stamp_newer(path: &Path, newer_by_secs: u64) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(newer_by_secs))
        .unwrap();
}

fn write_stamped(path: &Path, bytes: &[u8], newer_by_secs: u64) {
    std::fs::write(path, bytes).unwrap();
    stamp_newer(path, newer_by_secs);
}

fn write_png_size(path: &Path, rgba: [u8; 4], width: u32, height: u32, newer_by_secs: u64) {
    image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
        .save(path)
        .unwrap();
    stamp_newer(path, newer_by_secs);
}

fn write_png(path: &Path, rgba: [u8; 4], newer_by_secs: u64) {
    write_png_size(path, rgba, 10, 10, newer_by_secs);
}

fn write_asset_copy(dir: &Path) {
    let html = r#"<!doctype html>
<html><head><link rel="stylesheet" href="asset.css"></head>
<body><div id="swatch"></div><img id="pic" src="asset.png"></body></html>
"#;
    let css = br#"@import "imported.css";
html, body { margin: 0; width: 80px; height: 60px; background: white; }
#swatch { position: absolute; left: 0; top: 0; width: 10px; height: 10px; }
#pic { position: absolute; left: 20px; top: 0; width: 10px; height: 10px; }
"#;
    let imported = br#"#swatch { background: rgb(200,0,0); }
"#;
    write_stamped(&dir.join("copies/asset.html"), html.as_bytes(), 1);
    write_stamped(&dir.join("copies/asset.css"), css, 1);
    write_stamped(&dir.join("copies/imported.css"), imported, 1);
    write_png(&dir.join("copies/asset.png"), [0, 0, 220, 255], 1);
}

fn asset_frame_params(t: f64) -> Value {
    json!({"copy": "copies/asset.html", "film": "films/animated.film.json", "t": t,
           "width": 80, "height": 60, "scale": 1})
}

fn pixel(path: &Path, x: u32, y: u32) -> [u8; 4] {
    pixels(path).get_pixel(x, y).0
}

/// Wait for the job to end: the job's last event.
fn job_end(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>, job: u64) -> Value {
    loop {
        let line = rx.blocking_recv().expect("the session hung up");
        let msg: Value = serde_json::from_str(&line).unwrap();
        let e = &msg["params"];
        if e["job"] == job && e["kind"] != "job.progress" {
            return e.clone();
        }
    }
}

/// Start a job and cancel it at once: its status and its last event.
fn start_and_cancel(s: &Arc<Session>, method: &str, params: Value) -> (String, Value) {
    let (client, mut rx) = s.connect();
    let started = s.call(client, method, params).unwrap();
    let job = started["job"].as_u64().unwrap();
    let status = s.jobs().cancel(job, Duration::from_secs(60)).unwrap();
    (status.name().to_string(), job_end(&mut rx, job))
}

// ---------------------------------------------------------------- copy.frame

#[test]
fn copy_frame_tracks_stylesheet_and_image_changes() {
    let t = root("copy-assets");
    let dir = t.0.as_path();
    write_asset_copy(dir);
    let s = session(dir);
    let params = json!({"copy": "copies/asset.html", "width": 80, "height": 60, "scale": 1});

    let first = ok(&s, "copy.frame", params.clone());
    assert_eq!(first["reused"], false, "{first}");
    let first_path = dir.join(first["path"].as_str().unwrap());
    assert_eq!(pixel(&first_path, 5, 5), [200, 0, 0, 255]);
    assert_eq!(pixel(&first_path, 25, 5), [0, 0, 220, 255]);
    assert_eq!(ok(&s, "copy.frame", params.clone())["reused"], true);

    // The dependency list is cache metadata too: a fresh session still reuses the frame.
    let fresh_session = session(dir);
    assert_eq!(ok(&fresh_session, "copy.frame", params.clone())["reused"], true);

    let css = std::fs::read_to_string(dir.join("copies/imported.css"))
        .unwrap()
        .replace("rgb(200,0,0)", "rgb(0,160,0)");
    write_stamped(&dir.join("copies/imported.css"), css.as_bytes(), 10);
    let css_changed = ok(&s, "copy.frame", params.clone());
    assert_eq!(css_changed["reused"], false, "{css_changed}");
    assert_ne!(css_changed["path"], first["path"]);
    let css_path = dir.join(css_changed["path"].as_str().unwrap());
    assert_eq!(pixel(&css_path, 5, 5), [0, 160, 0, 255]);
    assert_eq!(pixel(&css_path, 25, 5), [0, 0, 220, 255]);
    assert_eq!(ok(&s, "copy.frame", params.clone())["reused"], true);

    write_png(&dir.join("copies/asset.png"), [220, 180, 0, 255], 20);
    let image_changed = ok(&s, "copy.frame", params);
    assert_eq!(image_changed["reused"], false, "{image_changed}");
    assert_ne!(image_changed["path"], css_changed["path"]);
    let image_path = dir.join(image_changed["path"].as_str().unwrap());
    assert_eq!(pixel(&image_path, 5, 5), [0, 160, 0, 255]);
    assert_eq!(pixel(&image_path, 25, 5), [220, 180, 0, 255]);
}

#[test]
fn stage_frame_tracks_twin_asset_changes() {
    let t = root("stage-assets");
    let dir = t.0.as_path();
    write_asset_copy(dir);
    let s = session(dir);
    let params = json!({"film": "films/animated.film.json", "t": 0.2, "size": [64, 36],
                        "twin": "copies/asset.html", "software": true, "taps": 1});

    let first = ok(&s, "stage.frame", params.clone());
    assert_eq!(first["reused"], false, "{first}");
    assert_eq!(ok(&s, "stage.frame", params.clone())["reused"], true);

    // The whole page, as the swatch covers less than a pixel of this small frame.
    let css = "html, body { background: rgb(0,160,0) !important; }";
    write_stamped(&dir.join("copies/imported.css"), css.as_bytes(), 10);
    let changed = ok(&s, "stage.frame", params);
    assert_eq!(changed["reused"], false, "{changed}");
    assert_ne!(changed["path"], first["path"]);
    assert!(
        pixels(&dir.join(changed["path"].as_str().unwrap()))
            != pixels(&dir.join(first["path"].as_str().unwrap()))
    );
}

#[test]
fn copy_frame_tracks_sprite_sheet_changes() {
    let t = root("sprite-assets");
    let dir = t.0.as_path();
    let s = session(dir);
    let params = json!({"copy": "copies/animated.html", "film": "films/animated.film.json", "t": 0.2,
                        "width": 200, "height": 100, "scale": 1});

    let first = ok(&s, "copy.frame", params.clone());
    assert_eq!(first["reused"], false, "{first}");
    assert_eq!(ok(&s, "copy.frame", params.clone())["reused"], true);

    write_png_size(&dir.join("copies/assets/animated-dot.png"), [220, 180, 0, 255], 80, 20, 10);
    let changed = ok(&s, "copy.frame", params);
    assert_eq!(changed["reused"], false, "{changed}");
    assert_ne!(changed["path"], first["path"]);
    assert!(
        pixels(&dir.join(changed["path"].as_str().unwrap()))
            != pixels(&dir.join(first["path"].as_str().unwrap()))
    );
}

#[test]
fn copy_frame_reloads_a_cached_player_when_an_asset_changes() {
    let t = root("player-assets");
    let dir = t.0.as_path();
    write_asset_copy(dir);
    let s = session(dir);
    let players = s.extra::<Players>();

    let first = ok(&s, "copy.frame", asset_frame_params(0.2));
    assert_eq!(first["reused"], false, "{first}");
    assert_eq!(players.loads(), 1);
    assert_eq!(pixel(&dir.join(first["path"].as_str().unwrap()), 5, 5), [200, 0, 0, 255]);

    let css = std::fs::read_to_string(dir.join("copies/imported.css"))
        .unwrap()
        .replace("rgb(200,0,0)", "rgb(0,160,0)");
    write_stamped(&dir.join("copies/imported.css"), css.as_bytes(), 10);

    // Another film time cannot reuse the first frame file; a second load is the cached
    // player noticing the changed stylesheet.
    let changed = ok(&s, "copy.frame", asset_frame_params(1.5));
    assert_eq!(changed["reused"], false, "{changed}");
    assert_eq!(players.loads(), 2);
    assert_eq!(pixel(&dir.join(changed["path"].as_str().unwrap()), 5, 5), [0, 160, 0, 255]);
}

#[test]
fn copy_frame_is_the_cli_frame_reused_and_never_stale() {
    let t = root("copy-frame");
    let dir = t.0.as_path();
    let s = session(dir);
    let players = s.extra::<Players>();
    let params = |t: f64| {
        json!({"copy": "copies/play.html", "film": "films/copy-play.film.json", "t": t,
               "width": 300, "height": 240, "scale": 1})
    };

    let first = ok(&s, "copy.frame", params(1.0));
    assert_eq!(first["reused"], false, "{first}");
    let path = first["path"].as_str().unwrap().to_string();
    assert!(path.starts_with(".scratch/api/copy-") && path.ends_with(".png"), "{path}");
    assert_eq!(first["text"], format!("wrote {path}\n"));
    assert_eq!((first["width"].as_u64(), first["height"].as_u64()), (Some(300), Some(240)));
    assert_eq!(players.loads(), 1);
    let written = mtime(&dir.join(&path));

    // The same request: the same file, not painted again.
    let again = ok(&s, "copy.frame", params(1.0));
    assert_eq!(again["reused"], true);
    assert_eq!(again["path"], first["path"]);
    assert_eq!(again["text"], format!("reused {path}\n"));
    assert_eq!(again["boxes"], first["boxes"]);
    assert_eq!(mtime(&dir.join(&path)), written);

    // Scrubbing: another time is another file from the same player.
    let later = ok(&s, "copy.frame", params(2.0));
    assert_eq!(later["reused"], false);
    assert_ne!(later["path"], first["path"]);
    assert_eq!(players.loads(), 1);

    // The same pixels and boxes as `studio copy --film --at`, though this player played
    // another frame first.
    cli(
        dir,
        &["copy", "copies/play.html", "cli", "300", "240", "1", "--film",
          "films/copy-play.film.json", "--at", "2"],
    );
    assert!(pixels(&dir.join(later["path"].as_str().unwrap())) == pixels(&dir.join("cli/color.png")));
    let boxes: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("cli/boxes.json")).unwrap())
            .unwrap();
    let anchors = later["boxes"]["anchors"].as_array().unwrap();
    assert_eq!(anchors.len(), boxes["anchors"].as_object().unwrap().len());
    for a in anchors {
        let cli = &boxes["anchors"][a["name"].as_str().unwrap()];
        assert_eq!(a["id"], cli["id"]);
        for field in ["borderBox", "clip"] {
            for i in 0..4 {
                let (x, y) = (a[field][i].as_f64().unwrap(), cli[field][i].as_f64().unwrap());
                assert!((x - y).abs() <= 0.0005, "{field}: {a} vs {cli}");
            }
        }
    }
    assert_eq!(later["boxes"]["regions"], boxes["regions"]);

    // A film changed on disk is a new frame, not the old file.
    let film = dir.join("films/copy-play.film.json");
    let text = std::fs::read_to_string(&film).unwrap();
    std::fs::write(&film, text.replace("\"Copy playback fixture\"", "\"Copy playback, again\"")).unwrap();
    let changed = ok(&s, "copy.frame", params(1.0));
    assert_eq!(changed["reused"], false);
    assert_ne!(changed["path"], first["path"]);

    // A copy changed on disk loads again.
    let html = dir.join("copies/play.html");
    let mut copy = std::fs::read_to_string(&html).unwrap();
    copy.push_str("\n<!-- changed -->\n");
    std::fs::write(&html, copy).unwrap();
    let reloaded = ok(&s, "copy.frame", params(1.0));
    assert_eq!(reloaded["reused"], false);
    assert_eq!(players.loads(), 2);

    // Without a film: the copy as it loads, as `studio copy` paints it.
    let still = ok(&s, "copy.frame", json!({"copy": "copies/animated.html", "width": 200, "height": 100, "scale": 2}));
    assert_eq!((still["width"].as_u64(), still["height"].as_u64()), (Some(400), Some(200)));
    cli(dir, &["copy", "copies/animated.html", "still", "200", "100", "2"]);
    assert!(pixels(&dir.join(still["path"].as_str().unwrap())) == pixels(&dir.join("still/color.png")));

    // Bad input fails with what is wrong.
    let e = fails(&s, "copy.frame", json!({"copy": "copies/nope.html", "width": 10, "height": 10, "scale": 1}));
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("copies/nope.html: "), "{e:?}");
    let e = fails(&s, "copy.frame", json!({"copy": "copies/play.html", "t": 1, "width": 10, "height": 10, "scale": 1}));
    assert_eq!(e.message, "t needs a film to play");
    let e = fails(&s, "copy.frame", json!({"copy": "copies/play.html", "width": 0, "height": 10, "scale": 1}));
    assert_eq!(e.code, 1, "{e:?}");
    let e = fails(&s, "copy.frame", json!({"copy": "copies/play.html", "film": "films/nope.json", "width": 10, "height": 10, "scale": 1}));
    assert!(e.message.starts_with("films/nope.json: "), "{e:?}");
}

// ---------------------------------------------------------------- stage.frame

#[test]
fn stage_frame_is_the_render_frame_and_is_reused() {
    let t = root("stage-frame");
    let dir = t.0.as_path();
    let s = session(dir);
    let params = json!({"film": "films/copy-play.film.json", "t": 1.5, "size": [160, 90],
                        "twin": "copies/play.html", "software": true, "taps": 8});
    let first = ok(&s, "stage.frame", params.clone());
    assert_eq!(first["reused"], false, "{first}");
    let path = first["path"].as_str().unwrap();
    assert!(path.starts_with(".scratch/api/stage-"), "{path}");
    cli(
        dir,
        &["render", "films/copy-play.film.json", "cli.png", "--size", "160x90", "--software",
          "--taps", "8", "--at", "1.5", "--twin", "copies/play.html"],
    );
    assert!(pixels(&dir.join(path)) == pixels(&dir.join("cli.png")));
    let again = ok(&s, "stage.frame", params);
    assert_eq!((&again["reused"], &again["path"]), (&json!(true), &first["path"]));

    // One pass of it.
    let depth = ok(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1.5,
        "size": [160, 90], "pass": "depth", "software": true, "taps": 8}));
    cli(
        dir,
        &["render", "films/copy-play.film.json", "depth.png", "--size", "160x90", "--software",
          "--taps", "8", "--at", "1.5", "--pass", "depth"],
    );
    assert!(pixels(&dir.join(depth["path"].as_str().unwrap())) == pixels(&dir.join("depth.png")));

    let e = fails(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1,
        "size": [16, 9], "pass": "glow", "software": true}));
    assert!(e.message.starts_with("no pass `glow`"), "{e:?}");
    let e = fails(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1,
        "size": [0, 9], "software": true}));
    assert_eq!(e.code, 1, "{e:?}");
    // Nothing half-written is left behind.
    let left: Vec<_> = std::fs::read_dir(dir.join(".scratch/api"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("partial"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn stage_frame_reuses_a_stage_without_leaking_frames_titles_or_twins() {
    let t = root("stage-cache");
    let dir = t.0.as_path();
    let s = session(dir);
    let stages = s.extra::<Stages>();
    let params = |film: &str, t: f64, twin: Option<&str>| {
        let mut p = json!({"film": film, "t": t, "size": [160, 90], "software": true, "taps": 8});
        if let Some(twin) = twin {
            p.as_object_mut().unwrap().insert("twin".into(), json!(twin));
        }
        p
    };

    // t=A, t=B, then t=A again with its cached PNG deleted: all one stage.
    let a = params("films/copy-play.film.json", 1.5, Some("copies/play.html"));
    let first = ok(&s, "stage.frame", a.clone());
    assert_eq!(stages.creations(), 1);
    let b = ok(&s, "stage.frame", params("films/copy-play.film.json", 2.0, Some("copies/play.html")));
    assert_eq!(b["reused"], false);
    assert_eq!(stages.creations(), 1);
    std::fs::remove_file(dir.join(first["path"].as_str().unwrap())).unwrap();
    let again = ok(&s, "stage.frame", a);
    assert_eq!(again["reused"], false);
    assert_eq!(stages.creations(), 1);
    cli(
        dir,
        &["render", "films/copy-play.film.json", "cli-a.png", "--size", "160x90", "--software",
          "--taps", "8", "--at", "1.5", "--twin", "copies/play.html"],
    );
    same_bytes(&dir.join(again["path"].as_str().unwrap()), &dir.join("cli-a.png"));

    // Another film, with titles and no twin, through the same stage. That the window shows
    // dead glass rather than the earlier twin proves the twin was reset.
    let titled = ok(&s, "stage.frame", params("films/inkling.film.json", 27.0, None));
    assert_eq!(titled["reused"], false);
    assert_eq!(stages.creations(), 1);
    cli(
        dir,
        &["render", "films/inkling.film.json", "cli-titled.png", "--size", "160x90",
          "--software", "--taps", "8", "--at", "27"],
    );
    same_bytes(&dir.join(titled["path"].as_str().unwrap()), &dir.join("cli-titled.png"));

    // A film with no titles through the same stage: the titled frame's overlay is gone.
    let plain = ok(&s, "stage.frame", params("films/copy-play.film.json", 0.75, None));
    assert_eq!(stages.creations(), 1);
    cli(
        dir,
        &["render", "films/copy-play.film.json", "cli-plain.png", "--size", "160x90", "--software",
          "--taps", "8", "--at", "0.75"],
    );
    same_bytes(&dir.join(plain["path"].as_str().unwrap()), &dir.join("cli-plain.png"));

    // A different twin through the same stage.
    let html = std::fs::read_to_string(dir.join("copies/play.html")).unwrap();
    std::fs::write(
        dir.join("copies/other.html"),
        html.replacen("background: white", "background: rgb(255,240,120)", 1),
    )
    .unwrap();
    let other = ok(
        &s,
        "stage.frame",
        params("films/copy-play.film.json", 1.5, Some("copies/other.html")),
    );
    assert_eq!(stages.creations(), 1);
    cli(
        dir,
        &["render", "films/copy-play.film.json", "cli-other.png", "--size", "160x90", "--software",
          "--taps", "8", "--at", "1.5", "--twin", "copies/other.html"],
    );
    same_bytes(&dir.join(other["path"].as_str().unwrap()), &dir.join("cli-other.png"));
}

#[test]
fn stage_frame_drops_a_failed_stage() {
    let t = root("stage-cache-failure");
    let dir = t.0.as_path();
    let s = session(dir);
    let stages = s.extra::<Stages>();
    let valid = json!({"film": "films/copy-play.film.json", "t": 1.5, "size": [160, 90],
        "twin": "copies/play.html", "software": true, "taps": 8});
    let first = ok(&s, "stage.frame", valid.clone());
    assert_eq!(stages.creations(), 1);

    // A still twin at the wrong size fails after the cached stage has started rendering.
    image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]))
        .save(dir.join("copies/bad.png"))
        .unwrap();
    let e = fails(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1.5,
        "size": [160, 90], "twin": "copies/bad.png", "software": true, "taps": 8}));
    assert!(e.message.contains("the twin texture must be 2880×1800"), "{e:?}");
    assert_eq!(stages.creations(), 1);

    std::fs::remove_file(dir.join(first["path"].as_str().unwrap())).unwrap();
    let rebuilt = ok(&s, "stage.frame", valid);
    assert_eq!(rebuilt["reused"], false);
    assert_eq!(stages.creations(), 2);
}

#[test]
fn stage_frame_drops_a_panicked_stage() {
    let t = root("stage-cache-panic");
    let dir = t.0.as_path();
    let s = session(dir);
    let stages = s.extra::<Stages>();
    let valid = json!({"film": "films/copy-play.film.json", "t": 1.5, "size": [160, 90],
        "software": true, "taps": 8});
    let first = ok(&s, "stage.frame", valid.clone());
    assert_eq!(stages.creations(), 1);

    // Make the output's partial path a directory. `write_png` panics on it after rendering,
    // which must drop the stage rather than reuse whatever state the render left behind.
    let path = first["path"].as_str().unwrap();
    std::fs::remove_file(dir.join(path)).unwrap();
    let partial = path.replace(".png", ".partial.png");
    std::fs::create_dir(dir.join(&partial)).unwrap();
    let e = fails(&s, "stage.frame", valid.clone());
    assert!(e.message.contains("create png"), "{e:?}");
    assert_eq!(stages.creations(), 1);

    std::fs::remove_dir(dir.join(&partial)).unwrap();
    let rebuilt = ok(&s, "stage.frame", valid);
    assert_eq!(rebuilt["reused"], false);
    assert_eq!(stages.creations(), 2);
}

#[test]
fn stage_frame_cache_is_bounded_and_keyed_by_stage_options() {
    let t = root("stage-cache-bound");
    let dir = t.0.as_path();
    let s = session(dir);
    let stages = s.extra::<Stages>();
    let frame = |taps: u32, t: f64| {
        json!({"film": "films/copy-play.film.json", "t": t, "size": [16, 9],
            "software": true, "taps": taps})
    };

    // Three different sets of stage options exceed the two-stage bound, evicting taps 1.
    assert_eq!(ok(&s, "stage.frame", frame(1, 0.0))["reused"], false);
    assert_eq!(stages.creations(), 1);
    assert_eq!(ok(&s, "stage.frame", frame(2, 0.0))["reused"], false);
    assert_eq!(stages.creations(), 2);
    assert_eq!(ok(&s, "stage.frame", frame(3, 0.0))["reused"], false);
    assert_eq!(stages.creations(), 3);

    // A new output file for taps 2 reuses its stage; taps 1 was evicted and is rebuilt.
    assert_eq!(ok(&s, "stage.frame", frame(2, 0.1))["reused"], false);
    assert_eq!(stages.creations(), 3);
    assert_eq!(ok(&s, "stage.frame", frame(1, 0.1))["reused"], false);
    assert_eq!(stages.creations(), 4);
}

// ---------------------------------------------------------------- jobs

#[test]
fn copy_sequence_writes_what_the_cli_writes_and_stops_when_cancelled() {
    let t = root("sequence");
    let dir = t.0.as_path();
    let s = session(dir);
    let done = ok(&s, "copy.sequence", json!({"copy": "copies/animated.html",
        "film": "films/animated.film.json", "frames": 30, "fps": 30, "width": 200,
        "height": 100, "scale": 1, "out": "api", "crop": [0, 0, 100, 50], "unique": true}));
    let line = cli(dir, &["copy", "copies/animated.html", "cli", "200", "100", "1", "--film",
        "films/animated.film.json", "--frames", "30", "--fps", "30", "--crop", "0,0,100,50",
        "--unique"]);
    let mut printed: Value = serde_json::from_str(&line).unwrap();
    let mut result = done.clone();
    let text = result.as_object_mut().unwrap().remove("text").unwrap();
    assert_eq!(serde_json::from_str::<Value>(text.as_str().unwrap()).unwrap(), result);
    for v in [&mut printed, &mut result] {
        for (k, n) in v.as_object_mut().unwrap() {
            if k.ends_with("Ms") {
                *n = json!(0);
            }
        }
    }
    assert_eq!(result, printed);
    assert_eq!((done["frames"].as_u64(), done["unique"].as_u64()), (Some(30), Some(4)));
    let files = |d: &str| {
        let mut names: Vec<String> = std::fs::read_dir(dir.join(d))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(files("api"), files("cli"));
    assert_eq!(files("api").len(), 5, "4 distinct frames and the manifest");
    for f in files("api") {
        assert_eq!(std::fs::read(dir.join("api").join(&f)).unwrap(), std::fs::read(dir.join("cli").join(&f)).unwrap(), "{f}");
    }

    // Cancelled between frames: it says so, and leaves no manifest.
    let (status, end) = start_and_cancel(&s, "copy.sequence", json!({"copy": "copies/play.html",
        "film": "films/copy-play.film.json", "frames": 2000, "fps": 30, "width": 300,
        "height": 240, "scale": 1, "out": "cancelled"}));
    assert_eq!(status, "cancelled");
    assert_eq!(end["kind"], "job.cancelled", "{end}");
    assert!(!dir.join("cancelled/manifest.json").exists());
    assert!(!dir.join("cancelled/01999.png").exists());

    // Bad input fails the job.
    let e = fails(&s, "copy.sequence", json!({"copy": "copies/play.html",
        "film": "films/copy-play.film.json", "frames": 3, "fps": 0, "width": 300,
        "height": 240, "scale": 1, "out": "bad"}));
    assert_eq!((e.code, e.message.as_str()), (1, "--fps must be positive, got 0"));
    let e = fails(&s, "copy.sequence", json!({"copy": "copies/nope.html",
        "film": "films/copy-play.film.json", "frames": 3, "fps": 4, "width": 300,
        "height": 240, "scale": 1, "out": "bad"}));
    assert!(e.message.starts_with("copies/nope.html: "), "{e:?}");
}

fn masked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(" in ") {
        out.push_str(&rest[..i + 4]);
        rest = &rest[i + 4..];
        let end = rest.find('s').unwrap_or(rest.len());
        out.push('T');
        rest = &rest[end..];
    }
    out + rest
}

#[test]
fn render_start_renders_as_the_cli_does_and_a_cancel_leaves_no_video() {
    let t = root("render");
    let dir = t.0.as_path();
    let s = session(dir);
    let done = ok(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "api", "size": [64, 36], "to": 0.1, "twin": "copies/play.html",
        "software": true, "taps": 8}));
    let line = cli(dir, &["render", "films/copy-play.film.json", "cli", "--size", "64x36",
        "--to", "0.1", "--twin", "copies/play.html", "--software", "--taps", "8"]);
    assert_eq!(masked(done["text"].as_str().unwrap()), masked(&line.replace("to cli", "to api")));
    let frames = done["frames"].as_u64().unwrap();
    assert_eq!(frames, (0.1 * film::FPS).round() as u64, "{done}");
    assert_eq!(std::fs::read_dir(dir.join("cli")).unwrap().count() as u64, frames);
    for i in 0..frames {
        let f = format!("{i:05}.png");
        assert!(pixels(&dir.join("api").join(&f)) == pixels(&dir.join("cli").join(&f)), "{f}");
    }

    // A short video through ffmpeg, with the film's sound.
    let video = ok(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "short.mp4", "size": [64, 36], "to": 0.1, "software": true, "taps": 8}));
    assert_eq!(video["frames"].as_u64(), Some(frames), "{video}");
    assert!(std::fs::metadata(dir.join("short.mp4")).unwrap().len() > 0);
    assert_eq!(video["reused"].as_u64(), Some(0), "{video}");
    // Again, and the video comes from what the first one encoded under the root.
    let again = json!({"film": "films/copy-play.film.json", "out": "again.mp4", "size": [64, 36],
        "to": 0.1, "software": true, "taps": 8});
    assert_eq!(ok(&s, "render.start", again.clone())["reused"].as_u64(), Some(frames));
    let mut uncached = again;
    uncached["cache"] = json!(false);
    assert_eq!(ok(&s, "render.start", uncached)["reused"].as_u64(), Some(0));

    // Cancelled: ffmpeg is stopped and what it wrote is gone.
    let (status, end) = start_and_cancel(&s, "render.start", json!({"film": "films/inkling.film.json",
        "out": "cancelled.mp4", "size": [64, 36], "software": true, "taps": 8, "silent": true}));
    assert_eq!(status, "cancelled");
    assert_eq!(end["kind"], "job.cancelled", "{end}");
    assert!(!dir.join("cancelled.mp4").exists());
    // No segment it had only half encoded is left behind.
    let half = std::fs::read_dir(dir.join(".scratch/render-cache")).unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("partial-"))
        .count();
    assert_eq!(half, 0);
    // Frames written to a directory go too.
    let (status, _) = start_and_cancel(&s, "render.start", json!({"film": "films/inkling.film.json",
        "out": "frames", "size": [64, 36], "software": true, "taps": 8}));
    assert_eq!(status, "cancelled");
    assert_eq!(std::fs::read_dir(dir.join("frames")).unwrap().count(), 0);

    // Bad input fails the job with what the CLI says.
    let e = fails(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "odd.mp4", "size": [63, 36], "software": true}));
    assert_eq!((e.code, e.message.as_str()), (1, "H.264 needs an even width and height, not 63x36"));
    let e = fails(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "x.png", "size": [64, 36], "software": true}));
    assert_eq!(e.message, "a .png output needs --at");
    let e = fails(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "x", "pass": "glow"}));
    assert!(e.message.starts_with("no pass `glow`"), "{e:?}");
}

#[test]
fn sound_bounce_mixes_what_the_cli_mixes() {
    let t = root("sound");
    let dir = t.0.as_path();
    let s = session(dir);
    let done = ok(&s, "sound.bounce", json!({"film": "films/copy-play.film.json",
        "out": "api.wav", "stems": "stems"}));
    let line = cli(dir, &["sound", "films/copy-play.film.json", "cli.wav"]);
    assert_eq!(done["text"], line);
    assert_eq!(std::fs::read(dir.join("api.wav")).unwrap(), std::fs::read(dir.join("cli.wav")).unwrap());
    assert_eq!((&done["path"], &done["reused"]), (&json!("api.wav"), &json!(false)));
    assert!(dir.join("stems/reverb.wav").is_file());
    assert!(done["duration"].as_f64().unwrap() > 0.0);

    // Without a place for it, it is mixed once and again only when the film changes.
    let scratch = json!({"film": "films/copy-play.film.json"});
    let first = ok(&s, "sound.bounce", scratch.clone());
    let path = first["path"].as_str().unwrap();
    assert!(path.starts_with(".scratch/api/sound-"), "{path}");
    assert_eq!(first["reused"], false);
    assert_eq!(first["text"], line);
    assert_eq!(std::fs::read(dir.join(path)).unwrap(), std::fs::read(dir.join("cli.wav")).unwrap());
    let again = ok(&s, "sound.bounce", scratch.clone());
    assert_eq!(again["reused"], true);
    assert_eq!((&again["path"], &again["text"]), (&first["path"], &first["text"]));
    let film = dir.join("films/copy-play.film.json");
    let edited = std::fs::read_to_string(&film).unwrap() + "\n";
    std::fs::write(&film, edited).unwrap();
    let changed = ok(&s, "sound.bounce", scratch);
    assert_eq!(changed["reused"], false);
    assert_ne!(changed["path"], first["path"]);

    let e = fails(&s, "sound.bounce", json!({"film": "films/nope.json", "out": "x.wav"}));
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("films/nope.json: "), "{e:?}");
}
