//! The `film` command line, run as a process on a copy of the inkling fixture.

use std::path::PathBuf;
use std::process::Command;

fn copy(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("film-cli-{name}-{}", std::process::id()));
    // A process id comes round again, and the CLI keeps what it has already reported in
    // `.film/` beside the film: an earlier run's notes would read as said before.
    let _ = std::fs::remove_dir_all(&dir);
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
fn a_shift_op_moves_what_the_shift_command_moves_and_says_what_reads_t_once() {
    let a = copy("shift-a");
    let b = copy("shift-b");
    let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
    let (code, out) = film(&["shift", a, "14.9", "3"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(film(&["apply", b, r#"{"shift": 14.9, "by": 3}"#]).0, 0);
    let read = |p: &str| std::fs::read_to_string(p).unwrap();
    assert_eq!(read(a), read(b));
    // It lists what moved, with the new times.
    assert!(
        out.contains("shot starts: describe 14.9→17.9, found 19.9→22.9, black 25.2→28.2"),
        "{out}"
    );
    assert!(out.contains("duration 34→37"), "{out}");
    // Modifiers that read t keep film time, and the report says which, not the clock.
    assert!(
        out.contains("modifiers[\"camera.distance\"] `value - 4 * t`"),
        "{out}"
    );
    assert!(out.contains("twinTime reads t itself"), "{out}");
    // Said once: the next shift only says it is as before.
    let (_, out) = film(&["shift", a, "20", "1", "--dry"]);
    assert!(!out.contains("value - 4 * t"), "{out}");
    assert!(out.contains("as reported before"), "{out}");
    // `--` before a negative number is fine.
    let (code, out) = film(&["shift", a, "--", "30", "-0.5", "--dry"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("duration 37→36.5"), "{out}");
}

#[test]
fn an_action_filter_picks_actions_by_what_they_are() {
    let f = copy("actions");
    let f = f.to_str().unwrap();
    let (code, out) = film(&[
        "apply",
        f,
        r#"[{"set": "script.actions[do=pointer,to=[304,363]].duration", "value": 1.8},
            {"set": "script.actions[do=pointer,at=19.4].to", "value": [320, 380]}]"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(
            "script changed: pointer 19.4–21→19.4–21.2, to [304, 363]→[320, 380], duration 1.6→1.8"
        ),
        "{out}"
    );
    let (code, out) = film(&["show", f, "script.actions[do=key]"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with("script.actions.6: {"), "{out}");
    // A miss says where the near ones are.
    let (code, out) = film(&["apply", f, r#"{"rm": "script.actions[do=pointer,at=19]"}"#]);
    assert_eq!(code, 1);
    assert!(
        out.contains("no action matches `do=pointer,at=19`; but for the time it would pick those at 0.5, 11.2, 13.7, 19.4, 21.8"),
        "{out}"
    );
}

#[test]
fn an_expression_that_changes_no_value_still_shows_as_written() {
    let f = copy("exprs");
    let f = f.to_str().unwrap();
    let (code, out) = film(&[
        "apply",
        f,
        r#"[{"set": "params.push", "value": {"label": "Push", "value": 6, "min": 0, "max": 20, "step": 1, "unit": "pt"}},
            {"set": "shots.blot.set.camera.distance", "value": "blot.camera.distance + $push - $push * inOutCubic(u)"},
            {"add": "cues", "value": {"at": "shots.found.start + 0.5", "track": "room", "gain": 0.3}}]"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("written: shots.blot.set[\"camera.distance\"] = blot.camera.distance + $push - $push * inOutCubic(u) (was blot.camera.distance + 6 - 6 * inOutCubic(u))"),
        "{out}"
    );
    assert!(
        out.contains("written: cues[27].at = shots.found.start + 0.5"),
        "{out}"
    );
}

#[test]
fn moved_cues_and_actions_show_their_new_times() {
    let f = copy("moves");
    let f = f.to_str().unwrap();
    let (code, out) = film(&[
        "apply",
        f,
        r#"[{"shift": 14.9, "by": 3}, {"set": "base.dof.blur", "value": 0.01}]"#,
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains(
            "cues moved: ticks gain 0.55 15.3..17.4 every 0.7, 23.5 → 18.3..20.4 every 0.7, 26.5"
        ),
        "{out}"
    );
    assert!(
        out.contains("script moved: type query 15.9–17→18.9–20; navigate results 17.1→20.1; key enter 17.5→20.5"),
        "{out}"
    );
    assert!(out.contains("changed by up to:"), "{out}");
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
