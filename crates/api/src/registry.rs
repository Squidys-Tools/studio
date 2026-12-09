//! The method registry: each method's name, description, params and result types, and
//! handler. The schema comes from the same types the handlers use.

use crate::jobs::JobCtx;
use crate::rpc::{ErrorObject, FAILED, INVALID_PARAMS};
use crate::session::{ClientId, Session};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A command that ran and failed: the message the CLI would print, and structured detail.
#[derive(Clone, Debug)]
pub struct Failure {
    pub message: String,
    pub data: Option<Value>,
}

impl Failure {
    pub fn new(message: impl Into<String>) -> Failure {
        Failure {
            message: message.into(),
            data: None,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::new(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Failure {
        Failure::new(message)
    }
}

impl From<film::cli::Failure> for Failure {
    fn from(f: film::cli::Failure) -> Failure {
        let data = (!f.problems.is_empty()).then(|| {
            let problems: Vec<Value> = f
                .problems
                .iter()
                .map(|p| json!({"at": p.at, "msg": p.msg}))
                .collect();
            json!({ "problems": problems })
        });
        Failure {
            message: f.msg,
            data,
        }
    }
}

impl From<Failure> for ErrorObject {
    fn from(f: Failure) -> ErrorObject {
        ErrorObject {
            code: FAILED,
            message: f.message,
            data: f.data,
        }
    }
}

/// What a handler sees: the session and the client that called.
pub struct Ctx<'a> {
    pub session: &'a Arc<Session>,
    pub client: ClientId,
}

/// Params for a method that takes none.
#[derive(Debug, Default, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

/// What a job method returns at once: the job's id. The job reports through events.
#[derive(Debug, Serialize, serde::Deserialize, JsonSchema)]
pub struct JobStarted {
    pub text: String,
    pub job: u64,
}

type Handler = Arc<dyn Fn(&Ctx, Value) -> Result<Value, ErrorObject> + Send + Sync>;
type SchemaFn = fn(&mut SchemaGenerator) -> Schema;

pub struct Method {
    pub name: &'static str,
    pub description: &'static str,
    /// A job method returns `{job}` at once and ends with a `job.done` event carrying a
    /// result of type `job_result`.
    pub job: bool,
    params: SchemaFn,
    result: SchemaFn,
    job_result: Option<SchemaFn>,
    handler: Handler,
}

impl Method {
    pub fn call(&self, cx: &Ctx, params: Value) -> Result<Value, ErrorObject> {
        (self.handler)(cx, params)
    }
}

fn schema_of<T: JsonSchema>(g: &mut SchemaGenerator) -> Schema {
    g.subschema_for::<T>()
}

fn params_of<P: DeserializeOwned>(params: Value) -> Result<P, ErrorObject> {
    serde_json::from_value(params).map_err(|e| ErrorObject::new(INVALID_PARAMS, e.to_string()))
}

fn result_of<R: Serialize>(r: R) -> Result<Value, ErrorObject> {
    serde_json::to_value(r).map_err(|e| ErrorObject::new(crate::rpc::INTERNAL_ERROR, e.to_string()))
}

#[derive(Default)]
pub struct Registry {
    methods: BTreeMap<&'static str, Method>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }

    /// A method that runs and answers.
    pub fn add<P, R, F>(&mut self, name: &'static str, description: &'static str, f: F)
    where
        P: DeserializeOwned + JsonSchema,
        R: Serialize + JsonSchema,
        F: Fn(&Ctx, P) -> Result<R, Failure> + Send + Sync + 'static,
    {
        let handler: Handler = Arc::new(move |cx: &Ctx, params: Value| {
            let p = params_of::<P>(params)?;
            result_of(f(cx, p).map_err(ErrorObject::from)?)
        });
        self.methods.insert(
            name,
            Method {
                name,
                description,
                job: false,
                params: schema_of::<P>,
                result: schema_of::<R>,
                job_result: None,
                handler,
            },
        );
    }

    /// A method that starts a job on a worker thread and answers with its id at once. The
    /// job reports progress through its `JobCtx` and ends with one of `job.done`,
    /// `job.failed` or `job.cancelled`.
    pub fn add_job<P, R, F>(&mut self, name: &'static str, description: &'static str, f: F)
    where
        P: DeserializeOwned + JsonSchema + Send + 'static,
        R: Serialize + JsonSchema,
        F: Fn(&JobCtx, P) -> Result<R, Failure> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        let handler: Handler = Arc::new(move |cx: &Ctx, params: Value| {
            let p = params_of::<P>(params)?;
            let f = f.clone();
            let id = cx
                .session
                .jobs()
                .start(cx.session, name, cx.client, move |job| {
                    f(job, p).and_then(|r| result_of(r).map_err(|e| Failure::new(e.message)))
                });
            result_of(JobStarted {
                text: format!("job {id} started: {name}\n"),
                job: id,
            })
        });
        self.methods.insert(
            name,
            Method {
                name,
                description,
                job: true,
                params: schema_of::<P>,
                result: schema_of::<JobStarted>,
                job_result: Some(schema_of::<R>),
                handler,
            },
        );
    }

    pub fn get(&self, name: &str) -> Option<&Method> {
        self.methods.get(name)
    }

    /// Every method, by name.
    pub fn methods(&self) -> impl Iterator<Item = &Method> {
        self.methods.values()
    }

    /// The JSON Schema for every method's params and result, every event, and errors.
    pub fn schema(&self) -> Value {
        let mut g = schemars::generate::SchemaSettings::draft2020_12().into_generator();
        let mut methods = serde_json::Map::new();
        for m in self.methods.values() {
            let mut entry = serde_json::Map::new();
            entry.insert("description".into(), json!(m.description));
            entry.insert("job".into(), json!(m.job));
            entry.insert("params".into(), (m.params)(&mut g).to_value());
            entry.insert("result".into(), (m.result)(&mut g).to_value());
            if let Some(r) = m.job_result {
                entry.insert("jobResult".into(), r(&mut g).to_value());
            }
            methods.insert(m.name.into(), Value::Object(entry));
        }
        let event = g.subschema_for::<crate::session::Event>().to_value();
        let error = g.subschema_for::<ErrorObject>().to_value();
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "studio command API",
            "description": "JSON-RPC 2.0, one object per line. Each method's params and result; events arrive as notifications with method `event` and these params; a failed request answers with this error.",
            "version": crate::VERSION,
            "methods": methods,
            "event": event,
            "error": error,
            "$defs": g.take_definitions(true),
        })
    }
}
