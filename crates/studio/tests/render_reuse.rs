//! A video rendered again reuses the segments that did not change, and what it writes is
//! what a render from nothing writes. Skipped only when ffmpeg is not on PATH.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use film::Film;
use studio::render::{RenderArgs, RenderHooks, Rendered, TwinSource, parse_args, render_film};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Three seconds, so three segments, with film grain so no two frames are alike. The
/// copy's toast shows from the `save` key press in the last second.
const FILM: &str = r##"{
    "id": "reuse",
    "duration": 3,
    "base": {
        "camera.focalLength": 50,
        "camera.distance": 1800,
        "camera.elevation": 60,
        "camera.azimuth": 0,
        "camera.roll": 0,
        "camera.target": [720, 450],
        "dof.focusDistance": 1800,
        "dof.blur": 0,
        "light.centre": [720, 450],
        "light.sigma": 900,
        "light.edge": 0.8,
        "light.peak": 1,
        "grade.exposure": 1,
        "grade.bloom": 0,
        "grade.shoulder": 1,
        "grade.vignette": 0,
        "grade.grain": 0.05,
        "grade.fade": 0,
        "window.subpixel": 1,
        "window.glassSheen": 0,
        "window.lift": 0,
        "twinTime": "t"
    },
    "shots": [
        { "id": "first", "start": 0 },
        { "id": "second", "start": 1, "set": { "grade.exposure": 1.1 } },
        { "id": "third", "start": 2 }
    ],
    "script": { "actions": [{ "id": "save", "at": 2.25, "do": "key", "key": "s" }] },
    "cues": [{ "at": 0.5, "track": "ticks", "gain": 0.5 }]
}"##;

const COPY: &str = r##"<!doctype html><html><head><style>
    html, body { margin: 0; width: 1440px; height: 900px; background: #234; }
    .toast { display: none; position: absolute; left: 400px; top: 300px; width: 640px; height: 300px; background: #e64; }
    .did-save .toast { display: block; }
</style></head><body><div class="toast"></div></body></html>"##;

fn render(dir: &Path, film: &str, out: &str, cache: Option<&str>) -> Rendered {
    render_as(dir, film, out, cache, false)
}

fn render_as(dir: &Path, film: &str, out: &str, cache: Option<&str>, transparent: bool) -> Rendered {
    let film_path = dir.join("reuse.film.json");
    std::fs::write(&film_path, film).unwrap();
    let mut args: RenderArgs = parse_args(&["reuse.film.json".into(), out.into()]).unwrap();
    args.film = film_path;
    args.out = dir.join(out);
    args.size = (64, 36);
    args.taps = 1;
    args.software = true;
    args.cache = cache.map(|name| dir.join(name));
    args.transparent = transparent;
    let mut twin = TwinSource::load(Some(&dir.join("copy.html"))).unwrap();
    let film = Film::from_json(film).unwrap();
    let mut progress = Vec::new();
    let rendered = render_film(
        &film,
        &args,
        || Ok(twin.twin()),
        RenderHooks {
            frame: &mut |done, of| {
                progress.push((done, of));
                true
            },
            note: &mut |_| {},
        },
    )
    .unwrap();
    assert_eq!(progress, (1..=72).map(|done| (done, 72)).collect::<Vec<_>>(), "{out}");
    assert_eq!(rendered.frames, 72);
    rendered
}

/// The decoded frames of one stream, with their timestamps.
fn decoded(path: &Path, stream: &str) -> String {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", stream, "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn assert_same(a: &Path, b: &Path) {
    for stream in ["0:v", "0:a"] {
        assert!(decoded(a, stream) == decoded(b, stream), "{stream} of {a:?} and {b:?} differ");
    }
}

fn frame_count(path: &Path) -> usize {
    decoded(path, "0:v").lines().filter(|l| !l.starts_with('#')).count()
}

#[test]
fn a_video_rendered_again_redraws_only_what_changed() {
    let found = Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status();
    if found.is_err() {
        eprintln!("skipping a_video_rendered_again_redraws_only_what_changed: ffmpeg must be on PATH");
        return;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let temp = Temp(std::env::temp_dir().join(format!("studio-render-reuse-{}-{nanos}", std::process::id())));
    let dir = temp.0.as_path();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("copy.html"), COPY).unwrap();

    for ext in ["mp4", "mov"] {
        let out = |name: &str| format!("{name}.{ext}");
        let cache = format!("cache-{ext}");
        let cache = Some(cache.as_str());
        let first = render(dir, FILM, &out("first"), cache);
        assert_eq!(first.reused, 0);
        assert_eq!(frame_count(&dir.join(out("first"))), 72);
        let again = render(dir, FILM, &out("again"), cache);
        assert_eq!(again.reused, 72);
        assert_same(&dir.join(out("first")), &dir.join(out("again")));

        // One shot changed: its second is drawn again, the others are not.
        let film = FILM.replace(r#""grade.exposure": 1.1"#, r#""grade.exposure": 1.3"#);
        let edited = render(dir, &film, &out("edited"), cache);
        assert_eq!(edited.reused, 48);
        let fresh_cache = format!("fresh-{ext}");
        assert_eq!(render(dir, &film, &out("fresh"), Some(&fresh_cache)).reused, 0);
        assert_same(&dir.join(out("edited")), &dir.join(out("fresh")));
        assert!(decoded(&dir.join(out("edited")), "0:v") != decoded(&dir.join(out("first")), "0:v"));
    }

    // A copy edit that only shows late in the film leaves the seconds before it.
    let cache = Some("cache-mp4");
    std::fs::write(dir.join("copy.html"), COPY.replace("#e64", "#6e4")).unwrap();
    assert_eq!(render(dir, FILM, "recoloured.mp4", cache).reused, 48);
    assert_eq!(render(dir, FILM, "recoloured-fresh.mp4", Some("fresh-copy")).reused, 0);
    assert_same(&dir.join("recoloured.mp4"), &dir.join("recoloured-fresh.mp4"));

    // Without a cache nothing is reused.
    assert_eq!(render(dir, FILM, "uncached.mp4", None).reused, 0);
    assert_eq!(frame_count(&dir.join("uncached.mp4")), 72);
}

/// The alpha of one decoded frame's corner and centre.
fn alpha(path: &Path, frame: usize) -> (u8, u8) {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:v", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .unwrap();
    assert!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    let pixels = &out.stdout[frame * 64 * 36 * 4..];
    (pixels[3], pixels[(18 * 64 + 32) * 4 + 3])
}

#[test]
fn a_transparent_video_keeps_its_alpha_through_the_cache() {
    let found = Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status();
    if found.is_err() {
        eprintln!("skipping a_transparent_video_keeps_its_alpha_through_the_cache: ffmpeg must be on PATH");
        return;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let temp = Temp(std::env::temp_dir().join(format!("studio-render-clear-{}-{nanos}", std::process::id())));
    let dir = temp.0.as_path();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("copy.html"), COPY).unwrap();
    // Far enough back to see round the window.
    let film = FILM
        .replace(r#""camera.distance": 1800"#, r#""camera.distance": 4000"#)
        .replace(r#""dof.focusDistance": 1800"#, r#""dof.focusDistance": 4000"#)
        .replace(r#""window.lift": 0"#, r#""window.lift": 40"#);
    let cache = Some("cache");

    // An opaque render's segments are never taken for a transparent one's.
    assert_eq!(render(dir, &film, "opaque.mov", cache).reused, 0);
    assert_eq!(render_as(dir, &film, "first.mov", cache, true).reused, 0);
    assert_eq!(render_as(dir, &film, "again.mov", cache, true).reused, 72);
    assert_same(&dir.join("first.mov"), &dir.join("again.mov"));
    for frame in [0, 30, 71] {
        assert_eq!(alpha(&dir.join("again.mov"), frame), (0, 255), "frame {frame}");
        assert_eq!(alpha(&dir.join("opaque.mov"), frame), (255, 255), "frame {frame}");
    }
}
