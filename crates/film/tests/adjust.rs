//! `film adjust`, and the ops every write gives to undo it.

use film::cli::{Loaded, Ops, adjust_film, apply_ops, shift_film};
use film::doc::Doc;
use film::{Anchors, Film, state_at};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const INKLING: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/film/inkling.film.json");

fn load(text: &str) -> Loaded {
    Loaded {
        text: text.into(),
        doc: Doc::parse(text).unwrap(),
        film: Film::from_json(text),
    }
}

struct File(std::path::PathBuf);

impl File {
    fn new(name: &str) -> File {
        let dir = std::env::temp_dir().join(format!("film-adjust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = File(dir.join(name));
        std::fs::write(&f.0, load(&std::fs::read_to_string(INKLING).unwrap()).doc.text()).unwrap();
        f
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
    fn text(&self) -> String {
        std::fs::read_to_string(&self.0).unwrap()
    }
    fn loaded(&self) -> Loaded {
        load(&self.text())
    }
    fn get(&self, path: &str) -> Value {
        let doc = self.loaded().doc;
        doc.get(&doc.resolve(path).unwrap()).cloned().unwrap_or(Value::Null)
    }
    fn look(&self, t: f64, field: &str) -> f64 {
        let film = self.loaded().film.unwrap();
        let params = film.resolve_params(&BTreeMap::new()).unwrap();
        let anchors = Anchors { lenient: true, ..Anchors::default() };
        state_at(&film, t, &params, &anchors).unwrap().get(field)
    }
    fn apply(&self, ops: &Value) -> Vec<Value> {
        let ops = Ops::parse(&ops.to_string()).unwrap();
        apply_ops(self.path(), &self.loaded(), &ops, false, true)
            .unwrap_or_else(|e| panic!("{}", e.msg))
            .undo
    }
    fn adjust(&self, t: f64, values: &[(&str, f64)]) -> Result<Vec<Value>, String> {
        let before = self.text();
        let asked = values.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let (c, got) = adjust_film(self.path(), &self.loaded(), t, &asked, false).map_err(|e| e.msg)?;
        for (k, v) in &got {
            assert_eq!(*v, self.look(t, k), "{k}");
        }
        // Undone, the file is byte for byte what it was; undoing that adjusts it again.
        let after = self.text();
        let redo = self.apply(&json!(c.undo));
        assert_eq!(self.text(), before);
        self.apply(&json!(redo));
        assert_eq!(self.text(), after);
        Ok(c.undo)
    }
    fn near(&self, t: f64, field: &str, want: f64) {
        let got = self.look(t, field);
        assert!((got - want).abs() <= 1e-3 * want.abs().max(1.0), "{field} at {t}: {got}, not {want}");
    }
}

#[test]
fn a_number_in_the_nearer_pose_is_replaced_through_moves_and_modifiers() {
    let f = File::new("pose");
    // Late in `capture`, the move has arrived at the capture pose.
    f.adjust(13.0, &[("camera.distance", 800.0), ("camera.azimuth", -30.0)]).unwrap();
    f.near(13.0, "camera.distance", 800.0);
    f.near(13.0, "camera.azimuth", -30.0);
    // `value - 4 * t` and `value - 0.12 * t` are taken into account.
    assert_eq!(f.get("poses.capture.camera.distance"), json!(852));
    assert_eq!(f.get("poses.capture.camera.azimuth"), json!(-28.44));
    // Early in `describe`, the move is still near where it came from.
    f.adjust(15.0, &[("camera.distance", 700.0)]).unwrap();
    f.near(15.0, "camera.distance", 700.0);
    assert_eq!(f.get("poses.describe.camera.distance"), json!(580));
    assert_ne!(f.get("poses.capture.camera.distance"), json!(852));
}

#[test]
fn a_vector_stays_a_vector() {
    let f = File::new("vector");
    f.adjust(13.0, &[("camera.target.x", 600.0), ("camera.target.y", 300.0)]).unwrap();
    assert_eq!(f.get("poses.capture.camera.target"), json!([600, 300]));
    // Written for the first time, the two members make one vector.
    f.apply(&json!({ "rm": "poses.describe.camera.target" }));
    f.adjust(19.0, &[("camera.target.x", 610.0), ("camera.target.y", 310.0)]).unwrap();
    assert_eq!(f.get("poses.describe.camera.target"), json!([610, 310]));
    f.apply(&json!({ "rm": "poses.describe.camera.target" }));
    f.adjust(19.0, &[("camera.target.x", 610.0)]).unwrap();
    assert_eq!(f.get(r#"poses.describe["camera.target.x"]"#), json!(610));
    f.near(19.0, "camera.target.y", 300.0);
    // A name for both axes is opened up, and its expression kept.
    f.apply(&json!([
        { "rm": r#"poses.describe["camera.target.x"]"# },
        { "set": "poses.describe.camera.target", "value": "hero.camera.target" },
    ]));
    f.adjust(19.0, &[("camera.target.y", 260.0)]).unwrap();
    assert_eq!(
        f.get("poses.describe.camera.target"),
        json!(["hero.camera.target.x", "hero.camera.target.y + 9"])
    );
}

#[test]
fn a_param_changes_within_its_range() {
    let f = File::new("param");
    f.adjust(9.4, &[("camera.elevation", 61.5)]).unwrap();
    assert_eq!(f.get("params.wideElevation.value"), json!(61.5));
    assert_eq!(f.get("poses.wide.camera.elevation"), json!("$wideElevation"));
    f.adjust(9.4, &[("camera.elevation", 89.0)]).unwrap();
    assert_eq!(f.get("params.wideElevation.value"), json!(75));
    f.near(9.4, "camera.elevation", 75.0);
    let over = BTreeMap::from([("camera.elevation".to_string(), 20.0)]);
    let (c, _) = adjust_film(f.path(), &f.loaded(), 9.4, &over, true).unwrap_or_else(|e| panic!("{}", e.msg));
    assert!(c.text.contains("not 20; $wideElevation goes from 40 to 75"), "{}", c.text);
    // What belongs to the whole film changes for the whole film.
    f.adjust(9.4, &[("grade.exposure", 0.9), ("grade.grain", 0.1)]).unwrap();
    assert_eq!(f.get("params.exposure.value"), json!(0.9));
    assert_eq!(f.get("base.grade.grain"), json!(0.1));
}

#[test]
fn an_inherited_field_is_written_in_the_pose_in_view() {
    let f = File::new("inherited");
    f.adjust(19.5, &[("camera.elevation", 70.0)]).unwrap();
    assert_eq!(f.get("poses.describe.camera.elevation"), json!(70));
    assert_eq!(f.get("params.wideElevation.value"), json!(58));
}

#[test]
fn an_expression_gets_a_trailing_number() {
    let f = File::new("tail");
    f.adjust(30.0, &[("camera.roll", -2.0)]).unwrap();
    assert_eq!(f.get("poses.hero.camera.roll"), json!("$wideRoll + 1"));
    f.adjust(30.0, &[("camera.roll", -3.0)]).unwrap();
    assert_eq!(f.get("poses.hero.camera.roll"), json!("$wideRoll"));
    f.adjust(30.0, &[("camera.roll", -3.0)]).unwrap();
    // The shot's own expression reads the pose it neighbours: the pose changes, so the
    // cut to the next shot stays smooth.
    let kept = f.get(r#"shots.blot.set["camera.target.x"]"#);
    f.adjust(2.0, &[("camera.target.x", 40.0)]).unwrap();
    assert_eq!(f.get(r#"shots.blot.set["camera.target.x"]"#), kept);
    f.near(2.0, "camera.target.x", 40.0);
    f.near(3.999, "camera.target.x", f.look(4.0, "camera.target.x"));
}

#[test]
fn a_shot_without_a_pose_gets_its_own_value() {
    let f = File::new("own");
    f.apply(&json!({ "rm": "shots.describe.move" }));
    f.adjust(16.0, &[("camera.focalLength", 35.0)]).unwrap();
    assert_eq!(f.get("shots.describe.set.camera.focalLength"), json!(35));
    assert_eq!(f.look(12.0, "camera.focalLength"), 33.0);
}

#[test]
fn what_cannot_be_adjusted_is_said_and_nothing_is_written() {
    let f = File::new("refused");
    f.apply(&json!({ "set": "modifiers.camera.roll", "value": "value * 0 + 1" }));
    let before = f.text();
    for (t, field, v, says) in [
        (1.0, "camera.roll", 5.0, "camera.roll cannot be 5 at 1 s by changing poses.blot"),
        (1.0, "camera.rol", 5.0, "did you mean"),
        (40.0, "camera.roll", 5.0, "outside the film"),
        (1.0, "camera.target", 5.0, "not a number in the frame state"),
    ] {
        let e = f.adjust(t, &[(field, v)]).unwrap_err();
        assert!(e.contains(says), "{e}");
        assert_eq!(f.text(), before);
    }
}

#[test]
fn undo_puts_back_exactly_what_was_there() {
    let f = File::new("undo");
    let first = f.text();
    for ops in [
        json!({ "set": "shots.found.start", "value": 20.5 }),
        json!({ "set": "shots.found.start", "value": 3 }),
        json!([{ "shift": 9, "by": 2.5 }, { "set": "duration", "value": 36.5 }]),
        json!([{ "shift": 14.9, "by": -4 }]),
        json!({ "rm": "shots.capture" }),
        json!({ "rm": "shots.capture.name" }),
        json!({ "add": "cues", "value": { "at": 3, "track": "ticks" } }),
        json!({ "rm": "poses.wide.camera.roll" }),
        json!({ "set": "poses.new.camera.roll", "value": 2 }),
        json!({ "set": "poses['odd \"name']", "value": {} }),
        json!([{ "rm": "params.exposure" }, { "set": "defs.a", "value": "1 + 1" }]),
        json!({ "set": "script.actions[3].at", "value": 14 }),
    ] {
        let undo = f.apply(&ops);
        let after = f.text();
        assert_ne!(after, first, "{ops}");
        let redo = f.apply(&json!(undo));
        assert_eq!(f.text(), first, "{ops}\n{undo:?}");
        f.apply(&json!(redo));
        assert_eq!(f.text(), after, "{ops}\n{redo:?}");
        std::fs::write(&f.0, &first).unwrap();
    }
    // Only what changed is named.
    let undo = f.apply(&json!({ "set": "poses.hero.camera.distance", "value": 300 }));
    assert_eq!(
        json!(undo),
        json!([{ "set": "poses.hero[\"camera.distance\"]", "value": "$pushDistance" }])
    );
    let c = shift_film(f.path(), &f.loaded(), 25.0, 1.0, false, false).unwrap_or_else(|e| panic!("{}", e.msg));
    assert!(!c.undo.is_empty());
}
