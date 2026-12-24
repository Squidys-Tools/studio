//! Jobs: long work on worker threads. Each has an id, a kind (its method), a status and
//! progress, and reports to the client that started it through events.

use crate::registry::Failure;
use crate::rpc::{ErrorObject, INTERNAL_ERROR};
use crate::session::{ClientId, Event, Session};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

/// A job as `jobs.list` shows it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct JobInfo {
    pub id: u64,
    pub kind: String,
    pub status: Status,
    pub done: u64,
    pub of: u64,
}

struct Progress {
    status: Status,
    done: u64,
    of: u64,
    /// The last progress event sent, in hundredths, so a long job sends about a hundred.
    sent: Option<u64>,
}

struct JobState {
    id: u64,
    kind: String,
    owner: ClientId,
    cancel: AtomicBool,
    progress: Mutex<Progress>,
    ended: Condvar,
}

impl JobState {
    fn info(&self) -> JobInfo {
        let p = self.progress.lock().unwrap();
        JobInfo {
            id: self.id,
            kind: self.kind.clone(),
            status: p.status,
            done: p.done,
            of: p.of,
        }
    }
}

/// What a running job sees: its id, whether it was cancelled, and a way to report
/// progress.
pub struct JobCtx {
    pub id: u64,
    session: Arc<Session>,
    state: Arc<JobState>,
    /// Test hook: `STUDIO_API_TEST_JOB_STEP_MS` slows every progress step, so a test can
    /// cancel a job before it ends. Unset in normal use.
    step_delay: Option<Duration>,
}

impl JobCtx {
    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    pub fn cancelled(&self) -> bool {
        self.state.cancel.load(Ordering::SeqCst)
    }

    /// Report `done` of `of` steps. Returns false once the job is cancelled, so the work
    /// can stop. Safe to call from any thread.
    pub fn progress(&self, done: u64, of: u64) -> bool {
        if let Some(d) = self.step_delay {
            std::thread::sleep(d);
        }
        // Steps may finish on several threads in any order; what is sent only grows, and
        // is sent under the lock so it goes out in order.
        let mut p = self.state.progress.lock().unwrap();
        p.done = p.done.max(done);
        p.of = of;
        let hundredths = if of == 0 { 100 } else { p.done * 100 / of };
        if p.sent.is_none_or(|s| hundredths > s) {
            p.sent = Some(hundredths);
            self.session.emit_to(
                self.state.owner,
                &Event::JobProgress {
                    job: self.id,
                    done: p.done,
                    of: p.of,
                },
            );
        }
        drop(p);
        !self.cancelled()
    }
}

#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    table: Mutex<BTreeMap<u64, Arc<JobState>>>,
}

impl Jobs {
    /// Start `work` on a worker thread for `owner`; returns the job id at once.
    pub fn start(
        &self,
        session: &Arc<Session>,
        kind: &str,
        owner: ClientId,
        work: impl FnOnce(&JobCtx) -> Result<Value, Failure> + Send + 'static,
    ) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let state = Arc::new(JobState {
            id,
            kind: kind.to_string(),
            owner,
            cancel: AtomicBool::new(false),
            progress: Mutex::new(Progress {
                status: Status::Running,
                done: 0,
                of: 0,
                sent: None,
            }),
            ended: Condvar::new(),
        });
        self.table.lock().unwrap().insert(id, state.clone());
        let step_delay = std::env::var("STUDIO_API_TEST_JOB_STEP_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .map(Duration::from_millis);
        let cx = JobCtx {
            id,
            session: session.clone(),
            state,
            step_delay,
        };
        std::thread::Builder::new()
            .name(format!("job {id} {kind}"))
            .spawn(move || {
                let outcome = catch_unwind(AssertUnwindSafe(|| work(&cx)));
                let (status, event) = match outcome {
                    Ok(Ok(result)) => (Status::Done, Event::JobDone { job: id, result }),
                    Ok(Err(_)) if cx.cancelled() => {
                        (Status::Cancelled, Event::JobCancelled { job: id })
                    }
                    Ok(Err(f)) => (
                        Status::Failed,
                        Event::JobFailed {
                            job: id,
                            error: f.into(),
                        },
                    ),
                    Err(panic) => {
                        let msg = panic
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| "the job panicked".into());
                        (
                            Status::Failed,
                            Event::JobFailed {
                                job: id,
                                error: ErrorObject::new(INTERNAL_ERROR, msg),
                            },
                        )
                    }
                };
                // The last event goes out before the status changes, so a client that
                // cancels sees `job.cancelled` before the answer to `jobs.cancel`. Both
                // happen under the lock, so whoever has the event and asks for the
                // status waits for the new one.
                let mut p = cx.state.progress.lock().unwrap();
                cx.session.emit_to(cx.state.owner, &event);
                p.status = status;
                drop(p);
                cx.state.ended.notify_all();
            })
            .expect("spawn a job thread");
        id
    }

    pub fn list(&self) -> Vec<JobInfo> {
        self.table
            .lock()
            .unwrap()
            .values()
            .map(|j| j.info())
            .collect()
    }

    /// Ask a job to stop and wait up to `wait` for it to; its status then, or `None` if
    /// there is no such job.
    pub fn cancel(&self, id: u64, wait: Duration) -> Option<Status> {
        let job = self.table.lock().unwrap().get(&id).cloned()?;
        job.cancel.store(true, Ordering::SeqCst);
        Some(Self::wait(&job, Instant::now() + wait))
    }

    /// Cancel every running job and wait for them to stop; the ids cancelled.
    pub fn cancel_all(&self, wait: Duration) -> Vec<u64> {
        let running: Vec<Arc<JobState>> = self
            .table
            .lock()
            .unwrap()
            .values()
            .filter(|j| j.progress.lock().unwrap().status == Status::Running)
            .cloned()
            .collect();
        for j in &running {
            j.cancel.store(true, Ordering::SeqCst);
        }
        let until = Instant::now() + wait;
        for j in &running {
            Self::wait(j, until);
        }
        running.iter().map(|j| j.id).collect()
    }

    fn wait(job: &JobState, until: Instant) -> Status {
        let mut p = job.progress.lock().unwrap();
        while p.status == Status::Running {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            p = job.ended.wait_timeout(p, left).unwrap().0;
        }
        p.status
    }
}
