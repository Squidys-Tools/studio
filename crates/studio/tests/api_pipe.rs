//! End to end: `studio serve` on a pipe of its own, two clients, a film read, an apply
//! that tells both, a job with progress, a copy frame asked for twice, a sequence job, a
//! cancel, and `server.shutdown` ending the process. Also `--stdio`.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
#[cfg(unix)]
use tokio::net::UnixStream as Conn;
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient as Conn};

const STUDIO: &str = env!("CARGO_BIN_EXE_studio");

/// The server this test started; killed if the test fails before it exits.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unique(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("studio-test-{tag}-{}-{nanos}", std::process::id())
}

fn write_frames(dir: &Path, n: u8, shift: u8) {
    std::fs::create_dir_all(dir).unwrap();
    for i in 0..n {
        let v = (i + shift) * 20;
        image::RgbaImage::from_pixel(540, 60, image::Rgba([v, v, v, 255]))
            .save(dir.join(format!("{i:05}.png")))
            .unwrap();
    }
}

struct Client {
    lines: tokio::io::Lines<tokio::io::BufReader<ReadHalf<Conn>>>,
    write: WriteHalf<Conn>,
    next_id: u64,
}

#[cfg(unix)]
async fn open(pipe: &str) -> Conn {
    Conn::connect(pipe).await.unwrap_or_else(|e| panic!("{pipe}: {e}"))
}

#[cfg(windows)]
async fn open(pipe: &str) -> Conn {
    // The server makes the next pipe instance just after each connect; wait for it.
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(c) => return c,
            Err(e) if e.raw_os_error() == Some(231) && tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => panic!("{pipe}: {e}"),
        }
    }
}

impl Client {
    async fn connect(pipe: &str) -> Client {
        let conn = open(pipe).await;
        let (read, write) = tokio::io::split(conn);
        Client {
            lines: tokio::io::BufReader::new(read).lines(),
            write,
            next_id: 0,
        }
    }

    async fn send_line(&mut self, line: &str) {
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(60), self.lines.next_line())
            .await
            .expect("nothing within 60 s")
            .unwrap()
            .expect("the server hung up");
        serde_json::from_str(&line).unwrap()
    }

    /// Send a request; its answer, and the events that came before it.
    async fn request(&mut self, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send_line(&req.to_string()).await;
        let mut events = Vec::new();
        loop {
            let msg = self.next().await;
            if msg["method"] == "event" {
                events.push(msg["params"].clone());
            } else {
                assert_eq!(msg["id"], id, "{msg}");
                return (msg, events);
            }
        }
    }

    async fn result(&mut self, method: &str, params: Value) -> (Value, Vec<Value>) {
        let (msg, events) = self.request(method, params).await;
        assert!(msg.get("error").is_none(), "{method}: {msg}");
        (msg["result"].clone(), events)
    }

    /// Events until one of `kind`.
    async fn events_until(&mut self, kind: &str) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            let msg = self.next().await;
            assert_eq!(msg["method"], "event", "{msg}");
            out.push(msg["params"].clone());
            if msg["params"]["kind"] == kind {
                return out;
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn serve_two_clients_over_a_pipe() {
    let root = Temp(std::env::temp_dir().join(unique("root")));
    std::fs::create_dir_all(&root.0).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/film/inkling.film.json"),
        root.0.join("f.json"),
    )
    .unwrap();
    write_frames(&root.0.join("ref"), 6, 0);
    write_frames(&root.0.join("cand"), 6, 1);
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    std::fs::copy(fixtures.join("copies/play.html"), root.0.join("play.html")).unwrap();
    std::fs::copy(
        fixtures.join("film/copy-play.film.json"),
        root.0.join("play.json"),
    )
    .unwrap();

    let name = unique("pipe");
    let child = Command::new(STUDIO)
        .args(["serve", "--pipe", &name, "--root", root.0.to_str().unwrap()])
        // Each job step waits 50 ms, so the job below is still running when it is cancelled.
        .env("STUDIO_API_TEST_JOB_STEP_MS", "50")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    let mut first = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let pipe = api::serve::pipe_path(Some(&name));
    assert_eq!(first.trim_end(), pipe);

    let mut a = Client::connect(&pipe).await;
    let mut b = Client::connect(&pipe).await;

    // A film read.
    let (look, _) = a
        .result("film.look", json!({"film": "f.json", "t": [12.5]}))
        .await;
    assert!(
        look["text"].as_str().unwrap().starts_with("t=12.5 shot="),
        "{look}"
    );
    assert_eq!(look["frames"][0]["t"], 12.5);

    // A malformed line is answered and the connection goes on.
    a.send_line("{oops").await;
    let err = a.next().await;
    assert_eq!(err["error"]["code"], -32700, "{err}");
    assert_eq!(err["id"], Value::Null);
    let (v, _) = a.result("api.version", json!({})).await;
    assert_eq!(v["version"], 1);

    // An apply tells both clients.
    let (w, events) = a
        .result(
            "film.apply",
            json!({"film": "f.json", "ops": {"set": "base.dof.blur", "value": 0.01}}),
        )
        .await;
    assert_eq!(w["written"], true, "{w}");
    let changed = json!({"kind": "film.changed", "film": "f.json"});
    assert_eq!(events, vec![changed.clone()]);
    assert_eq!(b.next().await["params"], changed);

    // A job: answered at once, then progress, then done.
    let (started, _) = a
        .result(
            "twin.score",
            json!({"reference": "ref", "candidate": "cand"}),
        )
        .await;
    let job = started["job"].as_u64().unwrap();
    let events = a.events_until("job.done").await;
    let progress: Vec<&Value> = events
        .iter()
        .filter(|e| e["kind"] == "job.progress")
        .collect();
    // 6 frames each, offsets -3..3: 6+5+5+4+4+3+3 pairs, scored on several threads; what
    // is reported only grows, and ends at all of them.
    assert!(progress.len() >= 2, "{events:?}");
    let dones: Vec<u64> = progress
        .iter()
        .map(|e| e["done"].as_u64().unwrap())
        .collect();
    assert!(dones.windows(2).all(|w| w[0] < w[1]), "{dones:?}");
    assert_eq!(
        progress.last().unwrap(),
        &&json!({"kind": "job.progress", "job": job, "done": 30, "of": 30})
    );
    let done = events.last().unwrap();
    assert_eq!(done["job"], job);
    assert_eq!(done["result"]["frames"]["compared"], 6);
    assert_eq!(done["result"]["whole"]["bestOffset"], -1);
    assert!(
        done["result"]["text"]
            .as_str()
            .unwrap()
            .starts_with("twin score: whole mean")
    );

    // A copy frame, and the same again: the same file, reused.
    let frame = json!({"copy": "play.html", "film": "play.json", "t": 1.0, "width": 300,
                       "height": 240, "scale": 1});
    let (first, _) = a.result("copy.frame", frame.clone()).await;
    assert_eq!(first["reused"], false, "{first}");
    let path = first["path"].as_str().unwrap();
    assert!(root.0.join(path).is_file(), "{path}");
    let (again, _) = a.result("copy.frame", frame).await;
    assert_eq!((&again["reused"], &again["path"]), (&json!(true), &first["path"]));

    // A short studio job: progress per frame, then its result.
    let (started, _) = b
        .result(
            "copy.sequence",
            json!({"copy": "play.html", "film": "play.json", "frames": 4, "fps": 4,
                   "width": 300, "height": 240, "scale": 1, "out": "seq"}),
        )
        .await;
    let seq = started["job"].as_u64().unwrap();
    let events = b.events_until("job.done").await;
    assert_eq!(
        events.iter().filter(|e| e["kind"] == "job.progress").count(),
        4,
        "{events:?}"
    );
    let done = events.last().unwrap();
    assert_eq!(done["job"], seq);
    assert_eq!(done["result"]["frames"], 4);
    assert!(root.0.join("seq/manifest.json").is_file());

    // A cancel: the job says so before the answer.
    let (started, _) = a
        .result(
            "twin.score",
            json!({"reference": "ref", "candidate": "cand"}),
        )
        .await;
    let job2 = started["job"].as_u64().unwrap();
    let (cancelled, events) = a.result("jobs.cancel", json!({"job": job2})).await;
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    assert_eq!(
        events.last().unwrap(),
        &json!({"kind": "job.cancelled", "job": job2})
    );
    assert!(events.iter().all(|e| e["job"] == job2));

    // Every client sees every job; only the starter heard its events.
    let (list, events) = b.result("jobs.list", json!({})).await;
    assert!(events.is_empty(), "{events:?}");
    let statuses: Vec<(u64, String)> = list["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| {
            (
                j["id"].as_u64().unwrap(),
                j["status"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        statuses,
        vec![
            (job, "done".into()),
            (seq, "done".into()),
            (job2, "cancelled".into())
        ]
    );

    // Shutdown: answered, then the process ends and both connections close.
    let (bye, _) = b.result("server.shutdown", json!({})).await;
    assert_eq!(bye["text"], "shutting down\n");
    for c in [&mut a, &mut b] {
        let end = tokio::time::timeout(Duration::from_secs(30), c.lines.next_line())
            .await
            .expect("the connection stays open");
        assert!(matches!(end, Ok(None) | Err(_)), "{end:?}");
    }
    let status = tokio::task::spawn_blocking(move || {
        let status = server.0.wait().unwrap();
        (status, server)
    })
    .await
    .unwrap()
    .0;
    assert!(status.success(), "{status}");
}

#[test]
fn stdio_serves_one_client_and_ends_with_stdin() {
    let root = Temp(std::env::temp_dir().join(unique("stdio")));
    std::fs::create_dir_all(&root.0).unwrap();
    let name = unique("stdio-pipe");
    let child = Command::new(STUDIO)
        .args([
            "serve",
            "--stdio",
            "--pipe",
            &name,
            "--root",
            root.0.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    // With --stdio the pipe name goes to stderr; stdout carries only the protocol.
    let mut first = String::new();
    BufReader::new(server.0.stderr.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert_eq!(first.trim_end(), api::serve::pipe_path(Some(&name)));
    let mut stdin = server.0.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"jobs.list"}}"#).unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"jobs.list"}}"#).unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"api.version"}}"#
    )
    .unwrap();
    stdin.flush().unwrap();
    let mut out = BufReader::new(server.0.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let first: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        first,
        json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "no jobs\n", "jobs": []}})
    );
    line.clear();
    out.read_line(&mut line).unwrap();
    let second: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        second["id"], 2,
        "the notification is not answered: {second}"
    );
    // Closing stdin ends the server.
    drop(stdin);
    let status = server.0.wait().unwrap();
    assert!(status.success(), "{status}");
}
