//! The command API (docs/api.md): every studio command as a name, JSON params and a JSON
//! result, shared by the UI and agents. JSON-RPC 2.0 over a named pipe (`studio serve`),
//! stdio, or in-process (`studio call`).

pub mod call;
pub mod jobs;
pub mod methods;
pub mod odin;
pub mod registry;
pub mod rpc;
pub mod serve;
pub mod session;

pub use jobs::{JobCtx, JobInfo, Status};
pub use registry::{Ctx, Failure, JobStarted, NoParams, Registry};
pub use rpc::ErrorObject;
pub use session::{ClientId, Event, Session};

use std::path::PathBuf;
use std::sync::Arc;

/// The API version `api.version` reports.
pub const VERSION: u32 = 1;

/// The commit studio was built from, as `api.version` reports it.
pub const COMMIT: &str = env!("STUDIO_COMMIT");

/// The methods this crate provides: `api.*`, `server.shutdown`, `jobs.*`, `film.*` and
/// `project.list`.
pub fn standard() -> Registry {
    let mut r = Registry::new();
    methods::core::add(&mut r);
    methods::film::add(&mut r);
    methods::project::add(&mut r);
    r
}

const USAGE: &str = "\
usage:
  studio serve [--pipe <name>] [--stdio] [--root <dir>]
  studio call <method> [<params> | @file.json | -] [--root <dir>] [--text]
  studio api methods | schema | odin";

/// Pull `--root <dir>` out of the args; the current directory by default.
fn take_root(args: &mut Vec<String>) -> Result<PathBuf, String> {
    match args.iter().position(|a| a == "--root") {
        Some(i) if i + 1 < args.len() => {
            let dir = args.remove(i + 1);
            args.remove(i);
            Ok(PathBuf::from(dir))
        }
        Some(_) => Err("--root needs a directory".into()),
        None => std::env::current_dir().map_err(|e| e.to_string()),
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != flag);
    args.len() != before
}

fn usage(msg: &str) -> i32 {
    eprintln!("{msg}\n{USAGE}");
    2
}

/// `studio serve|call|api ...` with the given methods. Returns the exit code.
pub fn run(cmd: &str, args: &[String], registry: Registry) -> i32 {
    let mut args = args.to_vec();
    let registry = Arc::new(registry);
    match cmd {
        "serve" => {
            let root = match take_root(&mut args) {
                Ok(r) => r,
                Err(e) => return usage(&e),
            };
            let stdio = take_flag(&mut args, "--stdio");
            let pipe = match args.iter().position(|a| a == "--pipe") {
                Some(i) if i + 1 < args.len() => {
                    let name = args.remove(i + 1);
                    args.remove(i);
                    Some(name)
                }
                Some(_) => return usage("--pipe needs a name"),
                None => None,
            };
            if let Some(extra) = args.first() {
                return usage(&format!("serve: unknown argument `{extra}`"));
            }
            let session = Session::new(root, registry);
            match serve::serve(session, &serve::pipe_path(pipe.as_deref()), stdio) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("studio serve: {e}");
                    1
                }
            }
        }
        "call" => {
            let root = match take_root(&mut args) {
                Ok(r) => r,
                Err(e) => return usage(&e),
            };
            let text_only = take_flag(&mut args, "--text");
            let (method, params) = match args.as_slice() {
                [m] => (m.clone(), "{}".to_string()),
                [m, p] => {
                    let src = if p == "-" {
                        let mut s = String::new();
                        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)
                        {
                            return usage(&format!("stdin: {e}"));
                        }
                        s
                    } else if let Some(file) = p.strip_prefix('@') {
                        match std::fs::read_to_string(file) {
                            Ok(s) => s,
                            Err(e) => return usage(&format!("{file}: {e}")),
                        }
                    } else {
                        p.clone()
                    };
                    (m.clone(), src)
                }
                _ => return usage("call: give a method and at most one params argument"),
            };
            let params: serde_json::Value = match serde_json::from_str(&params) {
                Ok(v) => v,
                Err(e) => return usage(&format!("params are not JSON: {e}")),
            };
            let session = Session::new(root, registry);
            match call::call(&session, &method, params) {
                call::Outcome::Ok(v) => {
                    match (text_only, v.get("text").and_then(|t| t.as_str())) {
                        (true, Some(t)) => print!("{t}"),
                        _ => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
                    }
                    0
                }
                call::Outcome::Failed(e) => {
                    println!("{}", serde_json::to_string_pretty(&e).unwrap());
                    match e.code {
                        rpc::METHOD_NOT_FOUND | rpc::INVALID_PARAMS => 2,
                        _ => 1,
                    }
                }
            }
        }
        "api" => match args.as_slice() {
            [what] if what == "methods" => {
                print!("{}", methods::core::methods_text(&registry));
                0
            }
            [what] if what == "schema" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&registry.schema()).unwrap()
                );
                0
            }
            [what] if what == "odin" => {
                print!("{}", odin::client_types(&registry.schema()));
                0
            }
            _ => usage("api: methods, schema or odin"),
        },
        other => usage(&format!("no command `{other}`")),
    }
}
