//! `check` must say where a film is broken and what was probably meant, in one line each.

use film::{Anchors, Film, check, state_at};
use std::collections::BTreeMap;

const BASE: &str = r#""base": {
    "camera.focalLength": 50, "camera.distance": 1000, "camera.elevation": 60,
    "camera.azimuth": 0, "camera.roll": 0, "camera.target": [720, 450],
    "dof.focusDistance": "focus(window.lift)", "dof.blur": 0,
    "light.centre": [720, 450], "light.sigma": 600, "light.edge": 0.9, "light.peak": 1.1,
    "grade.exposure": 1, "grade.bloom": 0, "grade.shoulder": 0.5, "grade.vignette": 0,
    "grade.grain": 0, "grade.fade": 0, "window.subpixel": 1, "window.glassSheen": 0,
    "window.lift": 30, "twinTime": "t"
  }"#;

fn film(rest: &str) -> Film {
    let src = format!(r#"{{ "id": "f", "duration": 4, {BASE}, {rest} }}"#);
    Film::from_json(&src).unwrap_or_else(|p| panic!("{p}"))
}

fn lines(film: &Film, anchors: Option<&Anchors>) -> Vec<String> {
    check(film, anchors)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn names_the_value_and_suggests_the_fix() {
    let f = film(
        r#""params": { "pushDistance": { "value": 340, "min": 200, "max": 700 } },
        "poses": { "hero": { "camera.distance": "$pushDistanse" } },
        "shots": [
          { "id": "a", "start": 0, "move": { "from": "heroo", "to": "hero", "k": "u" } }
        ]"#,
    );
    // One check reports every problem: a broken shot does not hide a broken pose.
    assert_eq!(
        lines(&f, None),
        [
            "shots.a.move: no pose `heroo` (did you mean `hero`?)",
            "poses.hero[\"camera.distance\"]: no param `$pushDistanse` (did you mean `pushDistance`?)",
        ]
    );
    let f = film(
        r#""params": { "pushDistance": { "value": 340, "min": 200, "max": 700 } },
        "poses": { "hero": { "camera.distance": "$pushDistanse" } },
        "shots": [ { "id": "a", "start": 0, "pose": "hero",
          "set": { "camera.roll": "inOutCubc(u)", "dof.blur": "lerp(1, 2)" } } ]"#,
    );
    assert_eq!(
        lines(&f, None),
        [
            "poses.hero[\"camera.distance\"]: no param `$pushDistanse` (did you mean `pushDistance`?)",
        ]
    );
}

#[test]
fn reports_cycles_bad_calls_and_structure() {
    let f = film(
        r#""shots": [ { "id": "a", "start": 0,
          "set": { "camera.roll": "inOutCubc(u)", "dof.blur": "lerp(1, 2)",
                   "camera.distance": "dof.focusDistance * 2" } } ]"#,
    );
    let got = lines(&f, None);
    assert_eq!(
        got[0],
        "shots.a.set[\"camera.distance\"]: cycle: shots.a.set[\"camera.distance\"] -> base[\"dof.focusDistance\"] -> shots.a.set[\"camera.distance\"]"
    );
    let f =
        film(r#""shots": [ { "id": "a", "start": 0, "set": { "camera.roll": "inOutCubc(u)" } } ]"#);
    assert_eq!(
        lines(&f, None),
        ["shots.a.set[\"camera.roll\"]: unknown function `inOutCubc` (did you mean `inOutCubic`?)"]
    );
    let f = film(r#""shots": [ { "id": "a", "start": 1 }, { "id": "b", "start": 0.5 } ]"#);
    assert_eq!(
        lines(&f, None),
        [
            "shots.a.start: the first shot starts at 0",
            "shots.a.start: 1 is not before the next shot or the end (0.5)",
        ]
    );
}

#[test]
fn load_errors_are_located_too() {
    let src = format!(
        r#"{{ "id": "f", "duration": 4, {BASE},
        "shots": [ {{ "id": "a", "start": 0, "set": {{ "camera.distanc": 3 }} }} ] }}"#
    );
    assert_eq!(
        Film::from_json(&src).unwrap_err().to_string(),
        "shots.a.set[\"camera.distanc\"]: not a frame state field (did you mean `camera.distance`?)"
    );
    let src = format!(
        r#"{{ "id": "f", "duration": 4, {BASE},
        "shots": [ {{ "id": "a", "start": 0, "set": {{ "camera.roll": "1 +" }} }} ] }}"#
    );
    assert_eq!(
        Film::from_json(&src).unwrap_err().to_string(),
        "shots.a.set[\"camera.roll\"]: expected a value (it ends early: a `$name` written in a shell may have been expanded away; single-quote it) in `1 +` at column 4"
    );
}

#[test]
fn anchors_resolve_from_boxes_json_and_are_checked() {
    let f = film(
        r#""shots": [ { "id": "a", "start": 0,
          "set": { "camera.target": "@hero-card", "light.centre.x": "@hero-card.left" } } ]"#,
    );
    let boxes = r#"{ "width": 2880, "height": 1800,
      "anchors": { "hero-card": { "id": 1, "borderBox": [100, 200, 300, 600], "clip": [0, 0, 2880, 1800] } } }"#;
    let anchors = Anchors::from_boxes_json(boxes, 2.0).unwrap();
    let params = BTreeMap::new();
    let frame = state_at(&f, 1.0, &params, &anchors).unwrap();
    assert_eq!(frame.get("camera.target.x"), 100.0);
    assert_eq!(frame.get("camera.target.y"), 200.0);
    assert_eq!(frame.get("light.centre.x"), 50.0);
    assert!(lines(&f, Some(&anchors)).is_empty());

    let f =
        film(r#""shots": [ { "id": "a", "start": 0, "set": { "camera.target": "@hero-crad" } } ]"#);
    assert_eq!(
        lines(&f, Some(&anchors)),
        [
            "shots.a.set[\"camera.target\"]: no anchor `@hero-crad` in the copy (did you mean `hero-card`?)"
        ]
    );
    // Without a copy loaded, anchors are not checked.
    assert!(lines(&f, None).is_empty());
}

#[test]
fn lifts_are_evaluated_per_shot() {
    let f = film(
        r#""shots": [ { "id": "a", "start": 0, "defs": { "rise": "10 * t" },
          "lifts": [ { "anchor": "hero-card", "height": "rise" } ] }, { "id": "b", "start": 2 } ]"#,
    );
    let at = |t| state_at(&f, t, &BTreeMap::new(), &Anchors::default()).unwrap().lifts;
    assert_eq!(at(1.5), [film::LiftState { anchor: "hero-card".into(), height: 15.0 }]);
    assert!(at(3.0).is_empty());

    let boxes = r#"{ "width": 2880, "height": 1800,
      "anchors": { "hero-card": { "id": 1, "borderBox": [100, 200, 300, 600], "clip": [0, 0, 2880, 1800] } } }"#;
    let anchors = Anchors::from_boxes_json(boxes, 2.0).unwrap();
    assert!(lines(&f, Some(&anchors)).is_empty());
    let f = film(r#""shots": [ { "id": "a", "start": 0, "lifts": [ { "anchor": "hero-crad", "height": 1 } ] } ]"#);
    assert_eq!(
        lines(&f, Some(&anchors)),
        ["shots.a.lifts[0].anchor: no anchor `hero-crad` in the copy (did you mean `hero-card`?)"]
    );

    let src = format!(
        r#"{{ "id": "f", "duration": 4, {BASE},
        "shots": [ {{ "id": "a", "start": 0, "lifts": [ {{ "anchor": "x", "high": 1 }} ] }} ] }}"#
    );
    let error = Film::from_json(&src).unwrap_err().to_string();
    assert!(error.contains("high"), "{error}");
}

#[test]
fn rain_is_evaluated_per_shot_and_stays_between_0_and_1() {
    let f = film(r#""shots": [ { "id": "a", "start": 0, "rain": "t - 1" }, { "id": "b", "start": 3 } ]"#);
    let at = |t| state_at(&f, t, &BTreeMap::new(), &Anchors::default()).unwrap().rain;
    assert_eq!([at(0.5), at(1.5), at(2.5), at(3.5)], [0.0, 0.5, 1.0, 0.0]);
}
