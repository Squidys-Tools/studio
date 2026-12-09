//! The session: the project root, the clients connected to it, the films it has parsed,
//! and its jobs. One `studio serve` process has one session; `studio call` makes a fresh
//! one per command.

use crate::jobs::Jobs;
use crate::registry::{Ctx, Failure, Registry};
use crate::rpc::{self, ErrorObject, INTERNAL_ERROR, METHOD_NOT_FOUND};
use film::cli::Loaded;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc, watch};

/// Events go out as notifications with method `event`; `kind` says which.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind")]
pub enum Event {
    /// A job's progress: `done` of `of` steps.
    #[serde(rename = "job.progress")]
    JobProgress { job: u64, done: u64, of: u64 },
    /// A job finished; `result` is its method's job result.
    #[serde(rename = "job.done")]
    JobDone { job: u64, result: Value },
    /// A job failed.
    #[serde(rename = "job.failed")]
    JobFailed { job: u64, error: ErrorObject },
    /// A job stopped because it was cancelled.
    #[serde(rename = "job.cancelled")]
    JobCancelled { job: u64 },
    /// A film changed: on disk, or by an apply from any client. Sent to every client.
    #[serde(rename = "film.changed")]
    FilmChanged { film: String },
}

pub type ClientId = u64;

/// When a film file was last seen, to tell when it changes.
#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// A failure reading or writing the film at `path`, naming it as the client did
/// (`name: ...`), as the CLI names the path it was given.
fn as_named(mut f: Failure, path: &Path, name: &str) -> Failure {
    if let Some(rest) = path
        .to_str()
        .and_then(|p| f.message.strip_prefix(p))
        .and_then(|r| r.strip_prefix(": "))
    {
        f.message = format!("{name}: {rest}");
    }
    f
}

fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(Stamp {
        modified: m.modified().ok(),
        len: m.len(),
    })
}

struct FilmEntry {
    stamp: Option<Stamp>,
    loaded: Arc<Loaded>,
}

pub struct Session {
    root: PathBuf,
    registry: Arc<Registry>,
    clients: Mutex<HashMap<ClientId, mpsc::UnboundedSender<String>>>,
    next_client: AtomicU64,
    films: Mutex<HashMap<PathBuf, FilmEntry>>,
    jobs: Jobs,
    /// State that methods outside this crate keep, one value per type.
    extras: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    shutdown_pending: AtomicBool,
    shutdown: watch::Sender<bool>,
}

impl Session {
    pub fn new(root: impl Into<PathBuf>, registry: Arc<Registry>) -> Arc<Session> {
        Arc::new(Session {
            root: root.into(),
            registry,
            clients: Mutex::new(HashMap::new()),
            next_client: AtomicU64::new(0),
            films: Mutex::new(HashMap::new()),
            jobs: Jobs::default(),
            extras: Mutex::new(HashMap::new()),
            shutdown_pending: AtomicBool::new(false),
            shutdown: watch::channel(false).0,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// The session's one value of type `T`, made with `T::default()` the first time it is
    /// asked for. Methods outside this crate keep their caches here, such as studio's copy
    /// players.
    pub fn extra<T: Any + Send + Sync + Default>(&self) -> Arc<T> {
        let mut extras = self.extras.lock().unwrap();
        let value = extras
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Arc::new(T::default()))
            .clone();
        value.downcast::<T>().expect("one value per type")
    }

    // ------------------------------------------------------------ clients and events

    /// A new client; what is sent to it arrives on the receiver, one line each.
    pub fn connect(&self) -> (ClientId, mpsc::UnboundedReceiver<String>) {
        let id = self.next_client.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = mpsc::unbounded_channel();
        self.clients.lock().unwrap().insert(id, tx);
        (id, rx)
    }

    pub fn disconnect(&self, client: ClientId) {
        self.clients.lock().unwrap().remove(&client);
    }

    /// Drop every client, so their writers finish what is queued and end.
    pub fn disconnect_all(&self) {
        self.clients.lock().unwrap().clear();
    }

    pub fn send(&self, client: ClientId, line: String) {
        if let Some(tx) = self.clients.lock().unwrap().get(&client) {
            let _ = tx.send(line);
        }
    }

    pub fn emit_to(&self, client: ClientId, event: &Event) {
        self.send(client, rpc::notification("event", event));
    }

    pub fn broadcast(&self, event: &Event) {
        let line = rpc::notification("event", event);
        for tx in self.clients.lock().unwrap().values() {
            let _ = tx.send(line.clone());
        }
    }

    // ------------------------------------------------------------ requests

    /// Handle one line from a client: the response line, or `None` for a notification.
    pub fn handle_line(self: &Arc<Self>, client: ClientId, line: &str) -> Option<String> {
        match rpc::parse(line) {
            Err((id, e)) => Some(rpc::response(&id, &Err(e))),
            Ok(req) => {
                let result = self.call(client, &req.method, req.params);
                req.id.map(|id| rpc::response(&id, &result))
            }
        }
    }

    /// Run one method for a client.
    pub fn call(
        self: &Arc<Self>,
        client: ClientId,
        method: &str,
        params: Value,
    ) -> Result<Value, ErrorObject> {
        let Some(m) = self.registry.get(method) else {
            let names = self.registry.methods().map(|m| m.name);
            return Err(ErrorObject::new(
                METHOD_NOT_FOUND,
                format!(
                    "no method `{method}`{}",
                    film::model::suggest(method, names)
                ),
            ));
        };
        let cx = Ctx {
            session: self,
            client,
        };
        match catch_unwind(AssertUnwindSafe(|| m.call(&cx, params))) {
            Ok(r) => r,
            Err(panic) => {
                let msg = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "the handler panicked".into());
                Err(ErrorObject::new(INTERNAL_ERROR, msg))
            }
        }
    }

    // ------------------------------------------------------------ shutdown

    /// `server.shutdown` asks for it; the server stops once the answer is sent.
    pub fn request_shutdown(&self) {
        self.shutdown_pending.store(true, Ordering::SeqCst);
    }

    pub fn shutdown_pending(&self) -> bool {
        self.shutdown_pending.load(Ordering::SeqCst)
    }

    /// Tell the server to stop now.
    pub fn signal_shutdown(&self) {
        self.shutdown_pending.store(true, Ordering::SeqCst);
        self.shutdown.send_replace(true);
    }

    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    // ------------------------------------------------------------ films

    /// A path as given, relative to the root unless absolute.
    pub fn resolve(&self, name: &str) -> PathBuf {
        let p = Path::new(name);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        }
    }

    /// How events name a film: its path relative to the root, with `/`.
    pub fn film_name(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        rel.to_string_lossy().replace('\\', "/")
    }

    fn path_str(path: &Path) -> Result<&str, Failure> {
        path.to_str()
            .ok_or_else(|| Failure::new(format!("{}: not a UTF-8 path", path.display())))
    }

    /// The film in `films` at `path`, parsed again if its file changed since.
    fn entry(
        &self,
        films: &mut MutexGuard<HashMap<PathBuf, FilmEntry>>,
        path: &Path,
    ) -> Result<Arc<Loaded>, Failure> {
        let now = stamp(path);
        if let Some(e) = films.get(path)
            && now.is_some()
            && e.stamp == now
        {
            return Ok(e.loaded.clone());
        }
        let had = films.remove(path).is_some();
        let loaded = Arc::new(film::cli::load(Self::path_str(path)?)?);
        films.insert(
            path.to_path_buf(),
            FilmEntry {
                stamp: now,
                loaded: loaded.clone(),
            },
        );
        if had {
            self.broadcast(&Event::FilmChanged {
                film: self.film_name(path),
            });
        }
        Ok(loaded)
    }

    /// The film named `name` (relative to the root), parsed once and again when its file
    /// changes. Also returns its path as the film functions take it.
    pub fn film(&self, name: &str) -> Result<(String, Arc<Loaded>), Failure> {
        let path = self.resolve(name);
        let mut films = self.films.lock().unwrap();
        let loaded = self
            .entry(&mut films, &path)
            .map_err(|f| as_named(f, &path, name))?;
        Ok((Self::path_str(&path)?.to_string(), loaded))
    }

    /// Run a write on the film named `name`, holding the cache while it runs. When it
    /// writes the file (`written` true), the film is parsed again and every client hears
    /// `film.changed`.
    pub fn write_film<T>(
        &self,
        name: &str,
        write: impl FnOnce(&str, &Loaded) -> Result<(T, bool), Failure>,
    ) -> Result<T, Failure> {
        let path = self.resolve(name);
        let mut films = self.films.lock().unwrap();
        let (out, written) = self
            .entry(&mut films, &path)
            .and_then(|loaded| write(Self::path_str(&path)?, &loaded))
            .map_err(|f| as_named(f, &path, name))?;
        if written {
            films.remove(&path);
            // A film that no longer parses as JSON is dropped; the next read says why.
            let _ = self.entry(&mut films, &path);
            self.broadcast(&Event::FilmChanged {
                film: self.film_name(&path),
            });
        }
        Ok(out)
    }

    /// Check the films this session has parsed for changes on disk every `every`, on a
    /// thread of its own, until the server stops. A changed film is parsed again and
    /// every client hears `film.changed`.
    pub fn watch_films(self: &Arc<Self>, every: Duration) {
        let session = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("film watcher".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(every);
                    let Some(s) = session.upgrade() else { return };
                    if *s.shutdown.borrow() {
                        return;
                    }
                    let mut films = s.films.lock().unwrap();
                    let changed: Vec<PathBuf> = films
                        .iter()
                        .filter(|(p, e)| stamp(p) != e.stamp)
                        .map(|(p, _)| p.clone())
                        .collect();
                    for path in changed {
                        // `entry` parses it again and sends `film.changed`; a film that no
                        // longer reads is dropped, and said once.
                        if s.entry(&mut films, &path).is_err() {
                            s.broadcast(&Event::FilmChanged {
                                film: s.film_name(&path),
                            });
                        }
                    }
                }
            })
            .expect("spawn the film watcher");
    }
}
