//! The `film` command line, run as a process on a copy of the inkling fixture.

use std::path::PathBuf;
use std::process::Command;

fn copy(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("film-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("f.json");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/film/inkling.film.json"
        ),
        &path,
    )
    .unwrap();
    path
}

fn film(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_film"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn show_names_what_is_there_when_a_path_is_not() {
    let f = copy("show");
    let f = f.to_str().unwrap();
    let (code, out) = film(&["show", f, "fps"]);
    assert_eq!(code, 1);
    assert!(
        out.contains("fps: nothing there; the film has id, title, duration"),
        "{out}"
    );
    // Field keys are flat, so a prefix shows every key under it.
    let (code, out) = film(&["show", f, "base.dof"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("\"dof.blur\"") && out.contains("\"dof.focusDistance\""),
        "{out}"
    );
}

#[test]
fn a_shift_op_and_a_shift_line_move_what_the_shift_command_moves() {
    let a = copy("shift-a");
    let b = copy("shift-b");
    let c = copy("shift-c");
    let (a, b, c) = (
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        c.to_str().unwrap(),
    );
    assert_eq!(film(&["shift", a, "14.9", "3"]).0, 0);
    assert_eq!(film(&["apply", b, r#"{"shift": 14.9, "by": 3}"#]).0, 0);
    assert_eq!(film(&["batch", c, "shift 14.9 3"]).0, 0);
    let read = |p: &str| std::fs::read_to_string(p).unwrap();
    assert_eq!(read(a), read(b));
    assert_eq!(read(a), read(c));
    // Modifiers that read t keep film time, and the report says which, not the clock.
    let (_, out) = film(&["shift", a, "20", "1", "--dry"]);
    assert!(
        out.contains("modifiers[\"camera.distance\"] `value - 4 * t`"),
        "{out}"
    );
    assert!(out.contains("twinTime reads t itself"), "{out}");
}

#[test]
fn a_cue_filter_in_an_op_path_edits_every_match_and_the_report_lists_them_all() {
    let f = copy("filter");
    let f = f.to_str().unwrap();
    let (code, out) = film(&[
        "apply",
        f,
        r#"{"set": "cues[track=ticks,gain=0.9].gain", "value": 0.8}"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("cues changed: ticks gain 0.9→0.8 at 0.4..6 every 0.8"),
        "{out}"
    );
    let (code, out) = film(&["apply", f, r#"{"rm": "cues[track=ticks,gain=0.8]"}"#]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("cues removed: ticks gain 0.8 at 0.4..6 every 0.8"),
        "{out}"
    );
    assert!(!out.contains("more"), "{out}");
}

#[test]
fn look_refuses_a_prefix_that_matches_nothing() {
    let f = copy("look");
    let (code, out) = film(&["look", f.to_str().unwrap(), "3", "camera,titles"]);
    assert_eq!(code, 1);
    assert!(out.contains("give prefixes as separate words"), "{out}");
}
