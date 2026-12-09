//! Shared by the API's in-process tests: a session on a temp root holding copies of the
//! fixture films, and a way to wait for what a client is sent.

#![allow(dead_code)]

use api::{ClientId, Registry, Session};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

pub const FILMS: [&str; 3] = [
    "inkling.film.json",
    "animated.film.json",
    "copy-play.film.json",
];

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/film")
        .join(name)
}

/// A temp directory, removed when dropped.
pub struct TempRoot(PathBuf);

impl std::ops::Deref for TempRoot {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fresh directory holding copies of the fixture films under `films/`.
pub fn temp_root(tag: &str) -> TempRoot {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("studio-api-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("films")).unwrap();
    for f in FILMS {
        std::fs::copy(fixture(f), dir.join("films").join(f)).unwrap();
    }
    TempRoot(dir)
}

pub struct Client {
    pub session: Arc<Session>,
    pub id: ClientId,
    pub rx: UnboundedReceiver<String>,
}

impl Client {
    pub fn new(session: &Arc<Session>) -> Client {
        let (id, rx) = session.connect();
        Client {
            session: session.clone(),
            id,
            rx,
        }
    }

    /// Call and unwrap the result.
    pub fn ok(&self, method: &str, params: Value) -> Value {
        self.session
            .call(self.id, method, params)
            .unwrap_or_else(|e| panic!("{method}: {e:?}"))
    }

    pub fn err(&self, method: &str, params: Value) -> api::ErrorObject {
        match self.session.call(self.id, method, params) {
            Ok(v) => panic!("{method} should fail, got {v}"),
            Err(e) => e,
        }
    }

    /// The next line sent to this client, as JSON; panics after 30 s.
    pub fn next(&mut self) -> Value {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let line = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(30), self.rx.recv()).await })
            .expect("nothing sent within 30 s")
            .expect("the client was dropped");
        serde_json::from_str(&line).unwrap()
    }

    /// Events until one of `kind`, returning all of them.
    pub fn events_until(&mut self, kind: &str) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            let msg = self.next();
            assert_eq!(msg["method"], "event", "{msg}");
            let done = msg["params"]["kind"] == kind;
            out.push(msg["params"].clone());
            if done {
                return out;
            }
        }
    }

    /// Nothing waiting for this client.
    pub fn quiet(&mut self) -> bool {
        self.rx.try_recv().is_err()
    }
}

pub fn session(root: &Path, registry: Registry) -> Arc<Session> {
    Session::new(root, Arc::new(registry))
}
