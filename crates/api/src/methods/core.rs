//! `api.*`, `server.*` and `jobs.*`: the API about itself.

use crate::jobs::{JobInfo, Status};
use crate::registry::{Ctx, Failure, NoParams, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write as _;
use std::time::Duration;

/// How long `jobs.cancel` and `server.shutdown` wait for a job to stop.
const CANCEL_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Version {
    pub text: String,
    /// The API version; methods are added within a version, never changed.
    pub version: u32,
    /// The commit studio was built from.
    pub commit: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct MethodInfo {
    pub name: String,
    pub description: String,
    /// Whether it starts a job.
    pub job: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Methods {
    /// One line per method: its name and what it does.
    pub text: String,
    pub methods: Vec<MethodInfo>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SchemaResult {
    pub text: String,
    /// The JSON Schema: `methods.<name>.params|result|jobResult`, `event`, `error`, `$defs`.
    pub schema: Value,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Shutdown {
    pub text: String,
    /// The jobs it cancelled.
    pub cancelled: Vec<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct JobList {
    /// One line per job: id, kind, status, progress.
    pub text: String,
    pub jobs: Vec<JobInfo>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelParams {
    /// The job's id.
    pub job: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Cancelled {
    pub text: String,
    /// Its status once it stopped, or `running` if it has not stopped within 30 s.
    pub status: Status,
}

/// What `api.methods` and `studio api methods` print.
pub fn methods_text(registry: &Registry) -> String {
    let width = registry.methods().map(|m| m.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for m in registry.methods() {
        let job = if m.job { " (job)" } else { "" };
        writeln!(out, "{:width$}  {}{job}", m.name, m.description).unwrap();
    }
    out
}

pub fn add(r: &mut Registry) {
    r.add(
        "api.version",
        "the API version and the commit studio was built from",
        |_: &Ctx, _: NoParams| {
            let commit = env!("STUDIO_COMMIT").to_string();
            Ok::<_, Failure>(Version {
                text: format!("studio api {} ({commit})\n", crate::VERSION),
                version: crate::VERSION,
                commit,
            })
        },
    );
    r.add(
        "api.methods",
        "every method with what it does",
        |cx: &Ctx, _: NoParams| {
            let reg = cx.session.registry();
            Ok::<_, Failure>(Methods {
                text: methods_text(reg),
                methods: reg
                    .methods()
                    .map(|m| MethodInfo {
                        name: m.name.into(),
                        description: m.description.into(),
                        job: m.job,
                    })
                    .collect(),
            })
        },
    );
    r.add(
        "api.schema",
        "the JSON Schema of every method's params and result, and of events",
        |cx: &Ctx, _: NoParams| {
            let reg = cx.session.registry();
            let count = reg.methods().count();
            Ok::<_, Failure>(SchemaResult {
                text: format!(
                    "schema for {count} methods and their events (`studio api schema` prints it)\n"
                ),
                schema: reg.schema(),
            })
        },
    );
    r.add(
        "server.shutdown",
        "cancel running jobs, answer, and stop the server",
        |cx: &Ctx, _: NoParams| {
            let cancelled = cx.session.jobs().cancel_all(CANCEL_WAIT);
            cx.session.request_shutdown();
            let mut text = String::from("shutting down");
            if !cancelled.is_empty() {
                let ids: Vec<String> = cancelled.iter().map(u64::to_string).collect();
                write!(text, "; cancelled job {}", ids.join(", ")).unwrap();
            }
            text.push('\n');
            Ok::<_, Failure>(Shutdown { text, cancelled })
        },
    );
    r.add(
        "jobs.list",
        "every job of this session: id, kind, status and progress",
        |cx: &Ctx, _: NoParams| {
            let jobs = cx.session.jobs().list();
            let mut text = String::new();
            if jobs.is_empty() {
                text.push_str("no jobs\n");
            }
            for j in &jobs {
                writeln!(
                    text,
                    "{} {} {} {}/{}",
                    j.id,
                    j.kind,
                    j.status.name(),
                    j.done,
                    j.of
                )
                .unwrap();
            }
            Ok::<_, Failure>(JobList { text, jobs })
        },
    );
    r.add(
        "jobs.cancel",
        "stop a job and wait for it to stop",
        |cx: &Ctx, p: CancelParams| {
            let status = cx
                .session
                .jobs()
                .cancel(p.job, CANCEL_WAIT)
                .ok_or_else(|| Failure::new(format!("no job {}", p.job)))?;
            Ok::<_, Failure>(Cancelled {
                text: format!("job {} {}\n", p.job, status.name()),
                status,
            })
        },
    );
}
