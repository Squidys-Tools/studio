//! `studio call`: CLI parity (each film method's `text` is what `film` prints for the same
//! command), exit codes, and a job method waiting for its job.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const STUDIO: &str = env!("CARGO_BIN_EXE_studio");

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(tag: &str) -> Temp {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("studio-call-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Temp(dir)
}

fn inkling() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/film/inkling.film.json")
}

/// Run studio in `dir`: exit code and stdout.
fn studio(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(STUDIO)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
    )
}

fn call(dir: &Path, method: &str, params: Value) -> (i32, Value) {
    let root = dir.to_str().unwrap();
    let (code, out) = studio(dir, &["call", method, &params.to_string(), "--root", root]);
    let v = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{method}: {e}: {out}"));
    (code, v)
}

/// `film <args>` in one directory and `studio call <method>` in another holding the same
/// files: the result's text is the command's output, or for a failure, the error's
/// message is.
fn same(cli_dir: &Path, api_dir: &Path, film_args: &[&str], method: &str, params: Value) {
    let mut args = vec!["film"];
    args.extend_from_slice(film_args);
    let (cli_code, printed) = studio(cli_dir, &args);
    let (code, v) = call(api_dir, method, params.clone());
    let text = if code == 0 {
        v["text"].as_str().unwrap().to_string()
    } else {
        format!("{}\n", v["message"].as_str().unwrap())
    };
    assert_eq!(text, printed, "film {film_args:?} vs {method} {params}");
    // A failure is a failure both ways; a result can be one `film` exits 1 for (problems
    // found, films differ, a write that adds a problem).
    if code != 0 {
        assert_eq!((cli_code, code), (1, 1), "{method} {params}: {v}");
    }
}

#[test]
fn every_film_method_says_what_the_film_command_prints() {
    let (a, b) = (temp("parity-cli"), temp("parity-api"));
    let (a, b) = (a.0.as_path(), b.0.as_path());
    for dir in [a, b] {
        for name in ["f.json", "g.json"] {
            std::fs::copy(inkling(), dir.join(name)).unwrap();
        }
    }
    let f = |extra: Value| {
        let mut p = json!({"film": "f.json"});
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        p
    };
    same(a, b, &["show", "f.json"], "film.show", f(json!({})));
    same(
        a,
        b,
        &["show", "f.json", "base", "poses.hero"],
        "film.show",
        f(json!({"paths": ["base", "poses.hero"]})),
    );
    same(
        a,
        b,
        &["show", "f.json", "shots.found"],
        "film.show",
        f(json!({"paths": ["shots.found"]})),
    );
    same(
        a,
        b,
        &["show", "f.json", "cues[track=ticks]"],
        "film.show",
        f(json!({"paths": ["cues[track=ticks]"]})),
    );
    same(
        a,
        b,
        &["show", "f.json", "fps"],
        "film.show",
        f(json!({"paths": ["fps"]})),
    );
    same(a, b, &["timeline", "f.json"], "film.timeline", f(json!({})));
    same(
        a,
        b,
        &["look", "f.json", "12.5,20"],
        "film.look",
        f(json!({"t": [12.5, 20]})),
    );
    same(
        a,
        b,
        &[
            "look",
            "f.json",
            "0,5,10.25,33",
            "camera",
            "titles",
            "script",
        ],
        "film.look",
        f(json!({"t": [0, 5, 10.25, 33], "fields": ["camera", "titles", "script"]})),
    );
    same(
        a,
        b,
        &["look", "f.json", "3", "camera,titles"],
        "film.look",
        f(json!({"t": 3, "fields": ["camera,titles"]})),
    );
    same(a, b, &["check", "f.json"], "film.check", f(json!({})));
    same(
        a,
        b,
        &["diff", "f.json", "g.json"],
        "film.diff",
        json!({"a": "f.json", "b": "g.json"}),
    );
    let op = r#"[{"set":"cues[track=ticks,gain=0.9].gain","value":0.8},{"set":"base.dof.blur","value":0.01}]"#;
    same(
        a,
        b,
        &["apply", "f.json", op, "--dry"],
        "film.apply",
        f(json!({"ops": serde_json::from_str::<Value>(op).unwrap(), "dry": true})),
    );
    same(
        a,
        b,
        &["apply", "f.json", op],
        "film.apply",
        f(json!({"ops": serde_json::from_str::<Value>(op).unwrap()})),
    );
    let bad = r#"{"set":"shots.found.pose","value":"nope"}"#;
    same(
        a,
        b,
        &["apply", "f.json", bad],
        "film.apply",
        f(json!({"ops": serde_json::from_str::<Value>(bad).unwrap()})),
    );
    same(
        a,
        b,
        &["apply", "f.json", bad, "--force"],
        "film.apply",
        f(json!({"ops": serde_json::from_str::<Value>(bad).unwrap(), "force": true})),
    );
    same(a, b, &["check", "f.json"], "film.check", f(json!({})));
    let fix = r#"{"set":"shots.found.pose","value":"hero"}"#;
    same(
        a,
        b,
        &["apply", "f.json", fix, "--force"],
        "film.apply",
        f(json!({"ops": serde_json::from_str::<Value>(fix).unwrap(), "force": true})),
    );
    same(
        a,
        b,
        &["diff", "f.json", "g.json"],
        "film.diff",
        json!({"a": "f.json", "b": "g.json"}),
    );
    same(
        a,
        b,
        &["shift", "g.json", "14.9", "3"],
        "film.shift",
        json!({"film": "g.json", "t": 14.9, "by": 3}),
    );
    same(
        a,
        b,
        &["shift", "g.json", "20", "1", "--dry"],
        "film.shift",
        json!({"film": "g.json", "t": 20, "by": 1, "dry": true}),
    );
    same(
        a,
        b,
        &["shift", "g.json", "--", "30", "-0.5"],
        "film.shift",
        json!({"film": "g.json", "t": 30, "by": -0.5}),
    );
    // Both sides edited their files the same way.
    for name in ["f.json", "g.json"] {
        assert_eq!(
            std::fs::read_to_string(a.join(name)).unwrap(),
            std::fs::read_to_string(b.join(name)).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn call_exit_codes() {
    let t = temp("codes");
    let dir = t.0.as_path();
    std::fs::copy(inkling(), dir.join("f.json")).unwrap();
    let root = dir.to_str().unwrap();
    // Success, with --text printing just the text.
    let (code, out) = studio(
        dir,
        &[
            "call",
            "film.look",
            r#"{"film":"f.json","t":12.5}"#,
            "--root",
            root,
            "--text",
        ],
    );
    assert_eq!(code, 0);
    assert!(out.starts_with("t=12.5 shot="), "{out}");
    // Params from a file.
    std::fs::write(dir.join("p.json"), r#"{"film":"f.json"}"#).unwrap();
    let (code, out) = studio(dir, &["call", "film.check", "@p.json", "--text"]);
    assert_eq!((code, out.as_str()), (0, "ok\n"));
    // The command fails: 1 and the error object.
    let (code, v) = call(
        dir,
        "film.show",
        json!({"film": "f.json", "paths": ["fps"]}),
    );
    assert_eq!(code, 1);
    assert_eq!(v["code"], 1);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .starts_with("fps: nothing there"),
        "{v}"
    );
    // Bad usage: 2.
    assert_eq!(studio(dir, &["call"]).0, 2);
    assert_eq!(studio(dir, &["call", "film.look", "{nope"]).0, 2);
    let (code, v) = call(dir, "film.lok", json!({}));
    assert_eq!((code, v["code"].as_i64()), (2, Some(-32601)));
    let (code, v) = call(dir, "film.look", json!({"film": "f.json"}));
    assert_eq!((code, v["code"].as_i64()), (2, Some(-32602)));
    // `api methods` and `api schema`.
    let (code, out) = studio(dir, &["api", "methods"]);
    assert_eq!(code, 0);
    for m in [
        "api.version",
        "film.look",
        "jobs.cancel",
        "server.shutdown",
        "twin.score",
    ] {
        assert!(out.contains(m), "{m}: {out}");
    }
    let (code, out) = studio(dir, &["api", "schema"]);
    assert_eq!(code, 0);
    let schema: Value = serde_json::from_str(&out).unwrap();
    assert!(schema["methods"]["twin.score"]["jobResult"].is_object());
    assert_eq!(schema["methods"]["twin.score"]["job"], true);
}

/// Uniform frames, big enough for the built-in crops (they reach x=528, y=50).
pub fn write_frames(dir: &Path, n: u8, shift: u8) {
    std::fs::create_dir_all(dir).unwrap();
    for i in 0..n {
        let v = (i + shift) * 20;
        image::RgbaImage::from_pixel(540, 60, image::Rgba([v, v, v, 255]))
            .save(dir.join(format!("{i:05}.png")))
            .unwrap();
    }
}

#[test]
fn a_job_method_waits_for_its_job_and_prints_the_twin_score_json() {
    let t = temp("twin");
    let dir = t.0.as_path();
    write_frames(&dir.join("ref"), 6, 0);
    write_frames(&dir.join("cand"), 6, 1);
    let (code, v) = call(
        dir,
        "twin.score",
        json!({"reference": "ref", "candidate": "cand", "crops": ["spot=0,0,1,1"]}),
    );
    assert_eq!(code, 0, "{v}");
    // The same facts `studio twin score` prints.
    let out = Command::new(STUDIO)
        .args(["twin", "score", "ref", "cand", "--crop", "spot=0,0,1,1"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let mut cli: Value = serde_json::from_slice(&out.stdout).unwrap();
    cli["text"] = String::from_utf8(out.stderr).unwrap().into();
    assert_eq!(v, cli);
    assert_eq!(v["whole"]["bestOffset"], -1);
    assert_eq!(v["frames"]["compared"], 6);
    // A failing job: 1 and the error.
    let (code, v) = call(
        dir,
        "twin.score",
        json!({"reference": "nowhere", "candidate": "cand"}),
    );
    assert_eq!(code, 1, "{v}");
    assert!(v["message"].as_str().unwrap().contains("nowhere"), "{v}");
}

/// A line with its times (`"fooMs":12` and ` in 1.2s`) as T, so two runs compare.
fn untimed(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = ["Ms\":", " in "]
        .iter()
        .filter_map(|m| rest.find(m).map(|i| i + m.len()))
        .min()
    {
        out.push_str(&rest[..i]);
        out.push('T');
        rest = rest[i..].trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    }
    out + rest
}

#[test]
fn every_job_method_says_what_its_command_prints() {
    let t = temp("jobs");
    let dir = t.0.as_path();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    for name in ["animated.html", "play.html", "assets/animated-dot.png"] {
        let to = dir.join("copies").join(name);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(fixtures.join("copies").join(name), to).unwrap();
    }
    for name in ["animated.film.json", "copy-play.film.json"] {
        std::fs::copy(fixtures.join("film").join(name), dir.join(name)).unwrap();
    }
    let root = dir.to_str().unwrap();
    let text = |method: &str, params: Value| {
        let (code, out) = studio(dir, &["call", method, &params.to_string(), "--root", root, "--text"]);
        assert_eq!(code, 0, "{method}: {out}");
        out
    };
    let cases: [(&[&str], &str, Value); 4] = [
        (
            &["copy", "copies/animated.html", "a", "200", "100", "2", "--film",
              "animated.film.json", "--frames", "30", "--fps", "30", "--crop", "0,0,100,50"],
            "copy.sequence",
            json!({"copy": "copies/animated.html", "film": "animated.film.json", "frames": 30,
                   "fps": 30, "width": 200, "height": 100, "scale": 2, "out": "b",
                   "crop": [0, 0, 100, 50]}),
        ),
        (
            &["render", "copy-play.film.json", "f", "--size", "64x36", "--to", "0.1",
              "--software", "--taps", "8", "--twin", "copies/play.html"],
            "render.start",
            json!({"film": "copy-play.film.json", "out": "f", "size": [64, 36], "to": 0.1,
                   "software": true, "taps": 8, "twin": "copies/play.html"}),
        ),
        (
            &["render", "copy-play.film.json", "v.mp4", "--size", "64x36", "--to", "0.1",
              "--software", "--taps", "8"],
            "render.start",
            json!({"film": "copy-play.film.json", "out": "v.mp4", "size": [64, 36],
                   "to": 0.1, "software": true, "taps": 8}),
        ),
        (
            &["sound", "copy-play.film.json", "s.wav"],
            "sound.bounce",
            json!({"film": "copy-play.film.json", "out": "s.wav"}),
        ),
    ];
    for (args, method, params) in cases {
        let (code, printed) = studio(dir, args);
        assert_eq!(code, 0, "{args:?}");
        assert_eq!(untimed(&text(method, params)), untimed(&printed), "{method}");
    }
    assert_eq!(
        std::fs::read_dir(dir.join("a")).unwrap().count(),
        std::fs::read_dir(dir.join("b")).unwrap().count()
    );
    // A failed job: 1 and its error, as the command says it.
    let (code, v) = call(
        dir,
        "render.start",
        json!({"film": "copy-play.film.json", "out": "odd.mp4", "size": [63, 36], "software": true}),
    );
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["message"], "H.264 needs an even width and height, not 63x36");
}
