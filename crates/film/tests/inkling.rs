//! The data-only port of inkling's trailer must reproduce inkling's closure-based film
//! (`tools/reference/film-golden.ts` samples it) at every sampled time, with default and
//! overridden params, and the same cue list.

use film::{check, cues, script_at, state_at, Anchors, Film};
use serde_json::Value;
use std::collections::BTreeMap;

fn fixture(name: &str) -> String {
    let path = format!("{}/../../fixtures/film/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn inkling() -> Film {
    Film::from_json(&fixture("inkling.film.json")).unwrap_or_else(|p| panic!("{p}"))
}

const FIELDS: &[(&str, &str)] = &[
    ("camera.focalLength", "/camera/focalLength"),
    ("camera.distance", "/camera/distance"),
    ("camera.elevation", "/camera/elevation"),
    ("camera.azimuth", "/camera/azimuth"),
    ("camera.roll", "/camera/roll"),
    ("camera.target.x", "/camera/target/x"),
    ("camera.target.y", "/camera/target/y"),
    ("dof.focusDistance", "/dof/focusDistance"),
    ("dof.blur", "/dof/blur"),
    ("light.centre.x", "/light/centre/x"),
    ("light.centre.y", "/light/centre/y"),
    ("light.sigma", "/light/sigma"),
    ("light.edge", "/light/edge"),
    ("light.peak", "/light/peak"),
    ("grade.exposure", "/grade/exposure"),
    ("grade.bloom", "/grade/bloom"),
    ("grade.shoulder", "/grade/shoulder"),
    ("grade.vignette", "/grade/vignette"),
    ("grade.grain", "/grade/grain"),
    ("grade.fade", "/grade/fade"),
    ("window.subpixel", "/window/subpixel"),
    ("window.glassSheen", "/window/glassSheen"),
    ("window.lift", "/window/lift"),
    ("twinTime", "/twinTime"),
];

fn compare(film: &Film, samples: &[Value], params: &BTreeMap<String, f64>) {
    let anchors = Anchors::default();
    for sample in samples {
        let t = sample["t"].as_f64().unwrap();
        let frame = state_at(film, t, params, &anchors).unwrap_or_else(|p| panic!("t={t}: {p}"));
        assert_eq!(
            frame.shot,
            sample["shot"].as_str().unwrap(),
            "shot at t={t}"
        );
        for (path, pointer) in FIELDS {
            let want = sample.pointer(pointer).and_then(Value::as_f64).unwrap();
            let got = frame.get(path);
            assert!(
                (got - want).abs() <= 1e-9 * want.abs().max(1.0),
                "{path} at t={t}: got {got}, want {want}"
            );
        }
        let titles = sample["titles"].as_array().unwrap();
        assert_eq!(frame.titles.len(), titles.len(), "titles at t={t}");
        for (got, want) in frame.titles.iter().zip(titles) {
            assert_eq!(got.text, want["text"].as_str().unwrap());
            assert_eq!(got.style, want["style"].as_str().unwrap());
            assert!((got.opacity - want["opacity"].as_f64().unwrap()).abs() < 1e-12);
        }
    }
}

#[test]
fn matches_inkling_frame_for_frame() {
    let golden: Value = serde_json::from_str(&fixture("inkling.golden.json")).unwrap();
    let film = inkling();
    let defaults = film.resolve_params(&BTreeMap::new()).unwrap();
    let samples = golden["defaults"].as_array().unwrap();
    assert!(samples.len() > 250);
    compare(&film, samples, &defaults);

    let overrides: BTreeMap<String, f64> =
        serde_json::from_value(golden["overrides"].clone()).unwrap();
    let params = film.resolve_params(&overrides).unwrap();
    compare(&film, golden["overridden"].as_array().unwrap(), &params);
}

#[test]
fn cues_match_inkling_including_typed_keys() {
    let golden: Value = serde_json::from_str(&fixture("inkling.golden.json")).unwrap();
    let film = inkling();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let key = |at: f64, track: &str, note: Option<&str>| {
        (
            format!("{at:.9}"),
            track.to_string(),
            note.map(str::to_string),
        )
    };
    let mut got: Vec<_> = cues(&film, &params, &Anchors::default())
        .unwrap()
        .iter()
        .map(|c| (key(c.at, &c.track, c.note.as_deref()), c.gain))
        .collect();
    let mut want: Vec<_> = golden["cues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                key(
                    c["at"].as_f64().unwrap(),
                    c["track"].as_str().unwrap(),
                    c["note"].as_str(),
                ),
                c["gain"].as_f64(),
            )
        })
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g.0, w.0);
        assert!(
            (g.1.unwrap() - w.1.unwrap()).abs() < 1e-12,
            "gain of {:?}",
            g.0
        );
    }
}

#[test]
fn the_port_checks_clean() {
    let problems = check(&inkling(), None);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn script_state_follows_the_director() {
    let film = inkling();
    let params = film.resolve_params(&BTreeMap::new()).unwrap();
    let at = |t: f64| script_at(&film, t, &params, &Anchors::default()).unwrap();
    // The first key lands the moment typing starts; five keys in by 16.3.
    assert_eq!(at(15.9).typed["@search-field"], "i");
    assert_eq!(at(16.35).typed["@search-field"], "in th");
    assert_eq!(at(20.0).typed["@search-field"], "in the rain");
    assert_eq!(
        at(16.0).fired,
        ["capture https://tides.example/harbor", "click @search-pill"]
    );
    assert!(at(17.5).fired.contains(&"key Enter".to_string()));
    assert!(!at(15.8).fired_actions.contains_key("query"));
    assert_eq!(at(15.9).fired_actions["query"], 15.9);
    assert_eq!(at(14.8).clicks.len(), 1);
    assert_eq!(at(14.8).clicks[0].target, "@search-pill");
    assert_eq!(at(14.8).clicks[0].at, 14.7);
    assert_eq!(at(20.0).route.as_deref(), Some("results"));
    // The arrow starts at the viewport centre, so the first move leaves from there.
    assert_eq!(at(0.0).pointer, Some([720.0, 450.0]));
    assert!(!at(0.0).pointer_input);
    assert!(!at(0.5).pointer_input);
    assert!(at(0.6).pointer_input);
    // Moves end exactly on their target; the next starts where the last one reached.
    assert_eq!(at(12.2).pointer, Some([500.0, 230.0]));
    let mid = at(14.2).pointer.unwrap();
    assert!((mid[0] - 670.5).abs() < 1e-9 && (mid[1] - 133.0).abs() < 1e-9);
}
