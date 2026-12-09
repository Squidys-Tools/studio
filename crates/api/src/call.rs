//! `studio call <method> [params]`: one command in a fresh in-process session. A job
//! method waits for its job, with progress on stderr, and prints the job's result.

use crate::rpc::{ErrorObject, FAILED, INTERNAL_ERROR};
use crate::session::{Event, Session};
use serde_json::Value;

/// Exit codes: 0 success, 1 the command failed, 2 bad usage.
pub enum Outcome {
    Ok(Value),
    Failed(ErrorObject),
}

/// Run `method` and, for a job, wait for it to end.
pub fn call(session: &std::sync::Arc<Session>, method: &str, params: Value) -> Outcome {
    let (client, mut rx) = session.connect();
    let job = session.registry().get(method).is_some_and(|m| m.job);
    let started = match session.call(client, method, params) {
        Ok(v) => v,
        Err(e) => return Outcome::Failed(e),
    };
    if !job {
        return Outcome::Ok(started);
    }
    let Some(id) = started.get("job").and_then(Value::as_u64) else {
        return Outcome::Ok(started);
    };
    while let Some(line) = rx.blocking_recv() {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Ok(event) = serde_json::from_value::<Event>(msg["params"].clone()) else {
            continue;
        };
        match event {
            Event::JobProgress { job, done, of } if job == id => {
                eprintln!("job {id}: {done}/{of}");
            }
            Event::JobDone { job, result } if job == id => return Outcome::Ok(result),
            Event::JobFailed { job, error } if job == id => return Outcome::Failed(error),
            Event::JobCancelled { job } if job == id => {
                return Outcome::Failed(ErrorObject::new(FAILED, format!("job {id} cancelled")));
            }
            _ => {}
        }
    }
    Outcome::Failed(ErrorObject::new(
        INTERNAL_ERROR,
        "the job ended without a result",
    ))
}
