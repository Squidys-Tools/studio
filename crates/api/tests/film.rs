//! Every `film.*` method in-process, on copies of the fixture films, and the session's film
//! cache: parsed once, parsed again when the file changes, `film.changed` to every client.

mod common;

use common::{Client, FILMS, session, temp_root};
use serde_json::json;

fn film(name: &str) -> String {
    format!("films/{name}")
}

#[test]
fn every_film_method_on_every_fixture_film() {
    let root = temp_root("methods");
    let s = session(&root, api::standard());
    let c = Client::new(&s);
    for name in FILMS {
        let f = film(name);
        let show = c.ok("film.show", json!({"film": f}));
        assert!(
            show["text"].as_str().unwrap().contains("parts: "),
            "{name}: {show}"
        );
        assert!(show.get("values").is_none());
        let base = c.ok("film.show", json!({"film": f, "paths": ["base"]}));
        assert_eq!(base["values"][0]["path"], "base");
        assert!(base["values"][0]["value"].is_object(), "{name}");

        let tl = c.ok("film.timeline", json!({"film": f}));
        let shots = tl["shots"].as_array().unwrap();
        assert!(!shots.is_empty(), "{name}");
        assert_eq!(shots[0]["start"], 0.0, "{name}");
        assert_eq!(tl["duration"], shots.last().unwrap()["end"], "{name}");
        assert_eq!(tl["fps"], 24.0, "{name}");
        assert!(tl["text"].as_str().unwrap().contains("shots:\n"), "{name}");

        let look = c.ok("film.look", json!({"film": f, "t": [0, 1.5]}));
        let frames = look["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 2, "{name}");
        assert_eq!(frames[1]["t"], 1.5);
        assert!(frames[0]["values"]["camera.distance"].is_number(), "{name}");
        assert!(
            look["text"].as_str().unwrap().starts_with("t=0 shot="),
            "{name}"
        );

        let check = c.ok("film.check", json!({"film": f}));
        assert_eq!(check["ok"], true, "{name}: {check}");
        assert_eq!(check["text"], "ok\n");

        let same = c.ok("film.diff", json!({"a": f, "b": f}));
        assert_eq!(same, json!({"text": "same\n", "same": true}));

        let params = c.ok("film.params", json!({"film": f}));
        assert!(params["params"].is_object(), "{name}");

        let dry = c.ok(
            "film.shift",
            json!({"film": f, "t": 1, "by": 0.5, "dry": true}),
        );
        assert_eq!(dry["written"], false, "{name}");
        assert!(
            dry["text"]
                .as_str()
                .unwrap()
                .starts_with("dry run, nothing written\n"),
            "{name}: {dry}"
        );
    }
}

#[test]
fn look_picks_fields_and_reads_the_script() {
    let root = temp_root("look");
    let s = session(&root, api::standard());
    let c = Client::new(&s);
    let look = c.ok(
        "film.look",
        json!({"film": film("inkling.film.json"), "t": 12.5, "fields": ["camera", "script"]}),
    );
    let frame = &look["frames"][0];
    let values = frame["values"].as_object().unwrap();
    assert!(
        values.keys().all(|k| k.starts_with("camera.")),
        "{values:?}"
    );
    assert!(values.contains_key("camera.target.x") && values.contains_key("camera.target.y"));
    assert!(frame["script"].is_object(), "{frame}");
    assert!(frame["titles"].as_array().unwrap().is_empty());
}

#[test]
fn apply_writes_answers_with_problems_and_tells_every_client() {
    let root = temp_root("apply");
    let s = session(&root, api::standard());
    let mut a = Client::new(&s);
    let mut b = Client::new(&s);
    let f = film("inkling.film.json");
    let w = a.ok(
        "film.apply",
        json!({"film": f, "ops": {"set": "base.dof.blur", "value": 0.01}}),
    );
    assert_eq!(w["written"], true, "{w}");
    assert!(
        w["text"]
            .as_str()
            .unwrap()
            .starts_with("wrote inkling.film.json\n"),
        "{w}"
    );
    assert_eq!(w["problems"], json!([]));
    for c in [&mut a, &mut b] {
        let e = c.next();
        assert_eq!(e["method"], "event");
        assert_eq!(e["params"], json!({"kind": "film.changed", "film": f}));
        assert!(c.quiet(), "one film.changed per write");
    }
    // The cache has the new film.
    let shown = a.ok("film.show", json!({"film": f, "paths": ["base.dof.blur"]}));
    assert_eq!(shown["values"][0]["value"], 0.01);
    // A dry run writes nothing and tells no one.
    let w = a.ok(
        "film.apply",
        json!({"film": f, "ops": [{"set": "base.dof.blur", "value": 0.02}], "dry": true}),
    );
    assert_eq!(w["written"], false);
    assert!(a.quiet() && b.quiet());
    // A write that would add a problem is refused: code 1, the problems in `data`.
    let e = a.err(
        "film.apply",
        json!({"film": f, "ops": {"set": "shots.found.pose", "value": "nope"}}),
    );
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("refused, nothing written:"), "{e:?}");
    let problems = &e.data.unwrap()["problems"];
    assert_eq!(problems[0]["at"], "shots.found", "{problems}");
    // Forced, it writes and lists the new problem.
    let w = a.ok(
        "film.apply",
        json!({"film": f, "ops": {"set": "shots.found.pose", "value": "nope"}, "force": true}),
    );
    assert_eq!(w["written"], true);
    assert_eq!(w["newProblems"][0]["at"], "shots.found", "{w}");
    let check = a.ok("film.check", json!({"film": f}));
    assert_eq!(check["ok"], false);
    assert_eq!(check["problems"][0]["at"], "shots.found");
    // Bad ops answer as `film apply` does.
    let e = a.err("film.apply", json!({"film": f, "ops": {"bogus": 1}}));
    assert!(e.message.contains("unknown key `bogus`"), "{e:?}");
    // Ops as text, one per line.
    let w = a.ok(
        "film.apply",
        json!({"film": f, "ops": "{\"set\":\"shots.found.pose\",\"value\":\"hero\"}\n", "force": true}),
    );
    assert_eq!(w["written"], true, "{w}");
}

#[test]
fn an_adjusted_frame_reads_as_asked_and_its_undo_goes_back_through_apply() {
    let root = temp_root("adjust");
    let s = session(&root, api::standard());
    let mut a = Client::new(&s);
    let f = film("inkling.film.json");
    let look = |a: &mut Client| a.ok("film.look", json!({"film": f, "t": 13, "fields": ["camera"]}))["frames"][0]["values"].clone();
    let before = look(&mut a);
    let values = json!({"camera.distance": 700, "camera.target.x": 640});
    let dry = a.ok("film.adjust", json!({"film": f, "t": 13, "values": values, "dry": true}));
    assert_eq!(dry["written"], false);
    assert_eq!(dry["values"], json!({"camera.distance": 700.0, "camera.target.x": 640.0}));
    assert!(a.quiet());
    let w = a.ok("film.adjust", json!({"film": f, "t": 13, "values": values}));
    assert_eq!(w["written"], true);
    assert_eq!(a.next()["params"]["kind"], "film.changed");
    assert_eq!(look(&mut a)["camera.distance"], 700.0);
    let w = a.ok("film.apply", json!({"film": f, "ops": w["undo"]}));
    assert_eq!(a.next()["params"]["kind"], "film.changed");
    assert_eq!(look(&mut a), before);
    // And the undo of that does it again.
    a.ok("film.apply", json!({"film": f, "ops": w["undo"]}));
    assert_eq!(a.next()["params"]["kind"], "film.changed");
    assert_eq!(look(&mut a)["camera.distance"], 700.0);
    let e = a.err("film.adjust", json!({"film": f, "t": 13, "values": {"camera.zoom": 2}}));
    assert_eq!(e.code, 1);
    assert!(e.message.contains("camera.zoom"), "{e:?}");
}

#[test]
fn a_film_changed_on_disk_is_parsed_again_and_announced() {
    let root = temp_root("disk");
    let s = session(&root, api::standard());
    let mut a = Client::new(&s);
    let f = film("animated.film.json");
    let before = a.ok("film.show", json!({"film": f, "paths": ["duration"]}));
    // Another tool edits the file.
    let path = root.join(&f);
    let text = std::fs::read_to_string(&path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let old = doc["duration"].as_f64().unwrap();
    let edited = text.replacen(
        &format!("\"duration\": {}", before["values"][0]["value"]),
        &format!("\"duration\": {}", old + 1.0),
        1,
    );
    assert_ne!(edited, text, "the fixture writes duration as expected");
    std::fs::write(&path, edited).unwrap();
    let after = a.ok("film.show", json!({"film": f, "paths": ["duration"]}));
    assert_eq!(after["values"][0]["value"].as_f64().unwrap(), old + 1.0);
    assert_eq!(
        a.next()["params"],
        json!({"kind": "film.changed", "film": f})
    );
    // The watcher finds changes without a request.
    s.watch_films(std::time::Duration::from_millis(20));
    // A tick later than the last edit: this one is the same length, and Windows' file times
    // can be 16 ms apart.
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&path, text).unwrap();
    assert_eq!(
        a.next()["params"],
        json!({"kind": "film.changed", "film": f})
    );
    s.signal_shutdown();
}

#[test]
fn a_missing_film_fails_with_the_cli_message() {
    let root = temp_root("missing");
    let s = session(&root, api::standard());
    let c = Client::new(&s);
    // Named as the client named it, as `film check films/none.json` in the root says.
    let e = c.err("film.check", json!({"film": "films/none.json"}));
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("films/none.json: "), "{e:?}");
    let e = c.err(
        "film.apply",
        json!({"film": "films/none.json", "ops": {"set": "base.dof.blur", "value": 0.01}}),
    );
    assert_eq!(e.code, 1);
    assert!(e.message.starts_with("films/none.json: "), "{e:?}");
}

#[test]
fn a_bad_time_says_what_a_time_is() {
    let root = temp_root("bad-time");
    let s = session(&root, api::standard());
    let c = Client::new(&s);
    let e = c.err("film.look", json!({"film": "films/none.json", "t": "soon"}));
    assert_eq!(e.code, -32602);
    assert!(
        e.message.contains("a time in seconds, or a list of them"),
        "{e:?}"
    );
}
