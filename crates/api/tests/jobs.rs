//! The job system in-process, with a job made for the test: ids, progress events, the one
//! final event, `jobs.list`, `jobs.cancel`, and `server.shutdown` cancelling what runs.

mod common;

use api::{Failure, JobCtx, Registry};
use common::{Client, session, temp_root};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
struct CountParams {
    /// Steps to count.
    n: u64,
    /// Fail at the end instead of answering.
    #[serde(default)]
    fail: bool,
    /// Wait this long at each step.
    #[serde(default)]
    step_ms: u64,
}

#[derive(Serialize, JsonSchema)]
struct Counted {
    text: String,
    n: u64,
}

fn registry() -> Registry {
    let mut r = api::standard();
    r.add_job(
        "test.count",
        "count to n",
        |job: &JobCtx, p: CountParams| {
            for i in 1..=p.n {
                std::thread::sleep(Duration::from_millis(p.step_ms));
                if !job.progress(i, p.n) {
                    return Err(Failure::new("stopped"));
                }
            }
            if p.fail {
                return Err(Failure::new("counted, then failed"));
            }
            Ok(Counted {
                text: format!("counted to {}\n", p.n),
                n: p.n,
            })
        },
    );
    r
}

#[test]
fn a_job_answers_at_once_reports_progress_and_ends_once() {
    let root = temp_root("job");
    let s = session(&root, registry());
    let mut a = Client::new(&s);
    let b = Client::new(&s);
    let started = a.ok("test.count", json!({"n": 5}));
    let id = started["job"].as_u64().unwrap();
    assert_eq!(started["text"], format!("job {id} started: test.count\n"));
    let events = a.events_until("job.done");
    let progress: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "job.progress")
        .collect();
    assert_eq!(progress.len(), 5, "{events:?}");
    assert_eq!(
        progress[4],
        &json!({"kind": "job.progress", "job": id, "done": 5, "of": 5})
    );
    let done = events.last().unwrap();
    assert_eq!(done["result"], json!({"text": "counted to 5\n", "n": 5}));
    // Only the client that started it hears about it.
    let mut b = b;
    assert!(b.quiet());
    let list = a.ok("jobs.list", json!({}));
    assert_eq!(
        list["jobs"],
        json!([{"id": id, "kind": "test.count", "status": "done", "done": 5, "of": 5}])
    );
    assert_eq!(list["text"], format!("{id} test.count done 5/5\n"));
}

#[test]
fn a_failing_job_ends_with_job_failed() {
    let root = temp_root("fail");
    let s = session(&root, registry());
    let mut a = Client::new(&s);
    let id = a.ok("test.count", json!({"n": 2, "fail": true}))["job"].clone();
    let events = a.events_until("job.failed");
    let last = events.last().unwrap();
    assert_eq!(last["job"], id);
    assert_eq!(
        last["error"],
        json!({"code": 1, "message": "counted, then failed"})
    );
    assert_eq!(a.ok("jobs.list", json!({}))["jobs"][0]["status"], "failed");
}

#[test]
fn cancel_stops_a_job_and_says_so_first() {
    let root = temp_root("cancel");
    let s = session(&root, registry());
    let mut a = Client::new(&s);
    let id = a.ok("test.count", json!({"n": 100000, "step_ms": 5}))["job"]
        .as_u64()
        .unwrap();
    // Wait until it is running.
    assert_eq!(a.next()["params"]["kind"], "job.progress");
    let r = a.ok("jobs.cancel", json!({"job": id}));
    assert_eq!(
        r,
        json!({"text": format!("job {id} cancelled\n"), "status": "cancelled"})
    );
    let events = a.events_until("job.cancelled");
    assert_eq!(
        events.last().unwrap(),
        &json!({"kind": "job.cancelled", "job": id})
    );
    assert_eq!(
        a.ok("jobs.list", json!({}))["jobs"][0]["status"],
        "cancelled"
    );
    // Cancelling an unknown job fails.
    let e = a.err("jobs.cancel", json!({"job": 999}));
    assert_eq!((e.code, e.message.as_str()), (1, "no job 999"));
}

#[test]
fn shutdown_cancels_running_jobs_first() {
    let root = temp_root("shutdown");
    let s = session(&root, registry());
    let mut a = Client::new(&s);
    let id = a.ok("test.count", json!({"n": 100000, "step_ms": 5}))["job"]
        .as_u64()
        .unwrap();
    assert_eq!(a.next()["params"]["kind"], "job.progress");
    assert!(!s.shutdown_pending());
    let r = a.ok("server.shutdown", json!({}));
    assert_eq!(r["cancelled"], json!([id]));
    assert!(s.shutdown_pending());
    a.events_until("job.cancelled");
}

#[test]
fn methods_lists_jobs_and_the_schema_has_their_results() {
    let reg = registry();
    let schema = reg.schema();
    assert_eq!(schema["methods"]["test.count"]["job"], true);
    assert!(schema["methods"]["test.count"]["jobResult"].is_object());
    let text = api::methods::core::methods_text(&reg);
    assert!(
        text.contains("test.count") && text.contains("(job)"),
        "{text}"
    );
}
