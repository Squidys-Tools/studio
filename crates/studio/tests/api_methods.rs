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
use studio::methods::frames::Players;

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

fn mtime(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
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
                        "twin": "copies/play.html", "warp": true, "taps": 8});
    let first = ok(&s, "stage.frame", params.clone());
    assert_eq!(first["reused"], false, "{first}");
    let path = first["path"].as_str().unwrap();
    assert!(path.starts_with(".scratch/api/stage-"), "{path}");
    cli(
        dir,
        &["render", "films/copy-play.film.json", "cli.png", "--size", "160x90", "--warp",
          "--taps", "8", "--at", "1.5", "--twin", "copies/play.html"],
    );
    assert!(pixels(&dir.join(path)) == pixels(&dir.join("cli.png")));
    let again = ok(&s, "stage.frame", params);
    assert_eq!((&again["reused"], &again["path"]), (&json!(true), &first["path"]));

    // One pass of it.
    let depth = ok(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1.5,
        "size": [160, 90], "pass": "depth", "warp": true, "taps": 8}));
    cli(
        dir,
        &["render", "films/copy-play.film.json", "depth.png", "--size", "160x90", "--warp",
          "--taps", "8", "--at", "1.5", "--pass", "depth"],
    );
    assert!(pixels(&dir.join(depth["path"].as_str().unwrap())) == pixels(&dir.join("depth.png")));

    let e = fails(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1,
        "size": [16, 9], "pass": "glow", "warp": true}));
    assert!(e.message.starts_with("no pass `glow`"), "{e:?}");
    let e = fails(&s, "stage.frame", json!({"film": "films/copy-play.film.json", "t": 1,
        "size": [0, 9], "warp": true}));
    assert_eq!(e.code, 1, "{e:?}");
    // Nothing half-written is left behind.
    let left: Vec<_> = std::fs::read_dir(dir.join(".scratch/api"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("partial"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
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
        "warp": true, "taps": 8}));
    let line = cli(dir, &["render", "films/copy-play.film.json", "cli", "--size", "64x36",
        "--to", "0.1", "--twin", "copies/play.html", "--warp", "--taps", "8"]);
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
        "out": "short.mp4", "size": [64, 36], "to": 0.1, "warp": true, "taps": 8}));
    assert_eq!(video["frames"].as_u64(), Some(frames), "{video}");
    assert!(std::fs::metadata(dir.join("short.mp4")).unwrap().len() > 0);

    // Cancelled: ffmpeg is stopped and what it wrote is gone.
    let (status, end) = start_and_cancel(&s, "render.start", json!({"film": "films/inkling.film.json",
        "out": "cancelled.mp4", "size": [64, 36], "warp": true, "taps": 8, "silent": true}));
    assert_eq!(status, "cancelled");
    assert_eq!(end["kind"], "job.cancelled", "{end}");
    assert!(!dir.join("cancelled.mp4").exists());
    // Frames written to a directory go too.
    let (status, _) = start_and_cancel(&s, "render.start", json!({"film": "films/inkling.film.json",
        "out": "frames", "size": [64, 36], "warp": true, "taps": 8}));
    assert_eq!(status, "cancelled");
    assert_eq!(std::fs::read_dir(dir.join("frames")).unwrap().count(), 0);

    // Bad input fails the job with what the CLI says.
    let e = fails(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "odd.mp4", "size": [63, 36], "warp": true}));
    assert_eq!((e.code, e.message.as_str()), (1, "H.264 needs an even width and height, not 63x36"));
    let e = fails(&s, "render.start", json!({"film": "films/copy-play.film.json",
        "out": "x.png", "size": [64, 36], "warp": true}));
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
    assert!(dir.join("stems/reverb.wav").is_file());
    assert!(done["duration"].as_f64().unwrap() > 0.0);
    let e = fails(&s, "sound.bounce", json!({"film": "films/nope.json", "out": "x.wav"}));
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("films/nope.json: "), "{e:?}");
}
