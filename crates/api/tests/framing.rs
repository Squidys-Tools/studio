//! JSON-RPC framing: every error code, notifications, and a malformed line not ending the
//! client's session.

mod common;

use api::rpc::{self, FAILED, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR};
use common::{Client, session, temp_root};
use serde_json::{Value, json};

fn answer(line: Option<String>) -> Value {
    serde_json::from_str(&line.expect("an answer")).unwrap()
}

#[test]
fn parse_reads_requests_and_notifications() {
    let r = rpc::parse(r#"{"jsonrpc":"2.0","id":7,"method":"api.version"}"#).unwrap();
    assert_eq!(r.id, Some(json!(7)));
    assert_eq!(r.method, "api.version");
    assert_eq!(r.params, json!({}));
    let n = rpc::parse(r#"{"jsonrpc":"2.0","method":"jobs.list","params":{}}"#).unwrap();
    assert_eq!(n.id, None);
    let s = rpc::parse(r#"{"jsonrpc":"2.0","id":"a","method":"x","params":null}"#).unwrap();
    assert_eq!(s.id, Some(json!("a")));
}

#[test]
fn every_error_code_and_its_id() {
    let cases: [(&str, i64, Value); 8] = [
        ("{not json", PARSE_ERROR, Value::Null),
        ("[1,2]", INVALID_REQUEST, Value::Null),
        ("42", INVALID_REQUEST, Value::Null),
        (
            r#"{"id":1,"method":"api.version"}"#,
            INVALID_REQUEST,
            json!(1),
        ),
        (r#"{"jsonrpc":"2.0","id":2}"#, INVALID_REQUEST, json!(2)),
        (
            r#"{"jsonrpc":"2.0","id":{"x":1},"method":"api.version"}"#,
            INVALID_REQUEST,
            Value::Null,
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"method":"api.version","params":5}"#,
            INVALID_REQUEST,
            json!(3),
        ),
        (
            r#"{"jsonrpc":"2.0","id":4,"method":"film.lok","params":{}}"#,
            METHOD_NOT_FOUND,
            json!(4),
        ),
    ];
    let root = temp_root("codes");
    let s = session(&root, api::standard());
    let c = Client::new(&s);
    for (line, code, id) in cases {
        let a = answer(s.handle_line(c.id, line));
        assert_eq!(a["jsonrpc"], "2.0", "{line}: {a}");
        assert_eq!(a["error"]["code"], code, "{line}: {a}");
        assert_eq!(a["id"], id, "{line}: {a}");
        assert!(a.get("result").is_none(), "{line}: {a}");
    }
    // An unknown method suggests the near one.
    let a = answer(s.handle_line(c.id, r#"{"jsonrpc":"2.0","id":4,"method":"film.lok"}"#));
    assert!(
        a["error"]["message"]
            .as_str()
            .unwrap()
            .contains("film.look"),
        "{a}"
    );
    // Params that do not match the schema: missing, unknown and mistyped fields.
    for params in [
        json!({}),
        json!({"film": "films/inkling.film.json", "t": 1, "colour": 2}),
        json!({"film": "films/inkling.film.json", "t": "soon"}),
        json!([1, 2]),
    ] {
        let line = json!({"jsonrpc":"2.0","id":5,"method":"film.look","params":params}).to_string();
        let a = answer(s.handle_line(c.id, &line));
        assert_eq!(a["error"]["code"], INVALID_PARAMS, "{params}: {a}");
    }
    // A command that runs and fails: code 1, the message `film` prints.
    let line = json!({"jsonrpc":"2.0","id":6,"method":"film.look",
        "params":{"film":"films/inkling.film.json","t":3,"fields":["camera,titles"]}})
    .to_string();
    let a = answer(s.handle_line(c.id, &line));
    assert_eq!(a["error"]["code"], FAILED, "{a}");
    assert!(
        a["error"]["message"]
            .as_str()
            .unwrap()
            .contains("give prefixes as separate words"),
        "{a}"
    );
}

#[test]
fn notifications_get_no_answer_and_a_bad_line_does_not_end_the_session() {
    let root = temp_root("notify");
    let s = session(&root, api::standard());
    let mut c = Client::new(&s);
    // A notification runs but is not answered, even when it fails.
    assert!(
        s.handle_line(c.id, r#"{"jsonrpc":"2.0","method":"jobs.list"}"#)
            .is_none()
    );
    assert!(
        s.handle_line(c.id, r#"{"jsonrpc":"2.0","method":"nope"}"#)
            .is_none()
    );
    assert!(c.quiet());
    // A malformed line is answered, and the next request still works.
    let a = answer(s.handle_line(c.id, "}}}"));
    assert_eq!(a["error"]["code"], PARSE_ERROR);
    let a = answer(s.handle_line(c.id, r#"{"jsonrpc":"2.0","id":"v","method":"api.version"}"#));
    assert_eq!(a["id"], "v");
    assert_eq!(a["result"]["version"], 1);
    assert!(
        a["result"]["text"]
            .as_str()
            .unwrap()
            .starts_with("studio api 1")
    );
}

#[test]
fn events_are_notifications_named_event() {
    let line = rpc::notification(
        "event",
        &api::Event::JobProgress {
            job: 3,
            done: 120,
            of: 816,
        },
    );
    assert_eq!(
        line,
        r#"{"jsonrpc":"2.0","method":"event","params":{"kind":"job.progress","job":3,"done":120,"of":816}}"#
    );
}

#[test]
fn the_schema_covers_every_method_and_event() {
    let reg = api::standard();
    let schema = reg.schema();
    for m in reg.methods() {
        let entry = &schema["methods"][m.name];
        assert!(
            entry["params"].is_object() || entry["params"].is_boolean(),
            "{}",
            m.name
        );
        assert!(entry["result"].is_object(), "{}", m.name);
    }
    let text = schema.to_string();
    for kind in [
        "job.progress",
        "job.done",
        "job.failed",
        "job.cancelled",
        "film.changed",
    ] {
        assert!(
            text.contains(&format!("\"{kind}\"")),
            "{kind} missing from the schema"
        );
    }
    // Every reference resolves inside the document.
    let defs = schema["$defs"].as_object().unwrap();
    for (i, _) in text.match_indices("\"$ref\":\"#/$defs/") {
        let rest = &text[i + "\"$ref\":\"#/$defs/".len()..];
        let name = &rest[..rest.find('"').unwrap()];
        assert!(defs.contains_key(name), "unresolved $ref {name}");
    }
}
