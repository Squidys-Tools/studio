//! `film`: read, check and edit a film from the command line. Every command prints a
//! few compact lines; every write is checked first and refused if it adds a problem.

use crate::doc::{Doc, Step, cli_value, compact, display_in};
use crate::eval::{Anchors, check, cues, script_at, state_at, timings};
use crate::model::{FPS, Film, SCALARS, TITLE_STYLES, TRACKS, VECTORS, suggest};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const USAGE: &str = "\
usage: film <command> <film.json> ...
read:
  show <film> [path]           outline, or one part as JSON (path: poses.hero, shots.found, cues.3)
  timeline <film>              shots, script actions and cues with resolved times
  look <film> <t>[,<t>...] [field-prefix...]   frame state at times
  check <film>                 every problem, one per line; `ok` if none, then what changed on
                               screen since the last clean check
  diff <a> <b>                 what differs between two films, as frames and cues
edit as JSON ops:
  apply <film> '<ops>' [--dry] [--force]   ops: {\"set\":path,\"value\":v} {\"add\":path,\"value\":v} {\"rm\":path}
                               {\"shift\":t,\"by\":s}; cues[track=ticks,gain=0.9] in a set or rm path picks every match
moving time:
  shift <film> <t> <seconds>   move everything at or after t later (or earlier, if negative)
edit with verbs:
  set <film> <where> key=value...    unset <film> <where> key...    rm <film> <where>
  add <film> shot|pose|param|cue|title|action [name] key=value...
  add <film> cue track=T from=A to=B every=S [gain=G note=N]     a series of cues, A to B inclusive
  batch <film> '<lines>'|@file|-     verb commands and shift lines without the film, one per line, all or none
  where: film base mod def pose:NAME shot:ID shot:ID:def param:NAME cue:N action:N|ID title:SHOT:N
         cues:key=value,...   every cue that matches; at=A..B matches resolved times
tools:
  fmt <film>                   rewrite the file in the standard layout
  dump <film> [all|<t>,...]    the resolved film as JSON: params, shots, actions, cues, frames";

const COMMANDS: [&str; 15] = [
    "show", "timeline", "look", "check", "diff", "apply", "set", "unset", "add", "rm", "shift",
    "batch", "fmt", "dump", "help",
];

static OUT: Mutex<String> = Mutex::new(String::new());

/// Every command prints through here, so a run's whole output can be logged.
fn say(s: impl AsRef<str>) {
    let mut o = OUT.lock().unwrap_or_else(|e| e.into_inner());
    o.push_str(s.as_ref().trim_end_matches('\n'));
    o.push('\n');
}

pub fn run(args: &[String]) -> i32 {
    let code = dispatch(args);
    let out = std::mem::take(&mut *OUT.lock().unwrap_or_else(|e| e.into_inner()));
    print!("{out}");
    log_call(args, code, &out);
    code
}

fn dispatch(args: &[String]) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        say(USAGE);
        return 2;
    };
    let result = match cmd.as_str() {
        "show" => show(rest),
        "timeline" => timeline(rest),
        "look" => look(rest),
        "check" => check_cmd(rest),
        "diff" => diff_cmd(rest),
        "apply" => apply_cmd(rest),
        "set" | "unset" | "add" | "rm" => verb_cmd(cmd, rest),
        "shift" => shift_cmd(rest),
        "batch" => batch_cmd(rest),
        "fmt" => fmt_cmd(rest),
        "dump" => dump_cmd(rest),
        "help" | "--help" | "-h" => {
            say(USAGE);
            return 0;
        }
        other => Err(format!(
            "no command `{other}`{}\n{USAGE}",
            suggest(other, COMMANDS)
        )),
    };
    match result {
        Ok(code) => code,
        Err(msg) => {
            say(msg);
            1
        }
    }
}

/// When a `film-log` folder sits beside the binary, append one JSON line per run: the
/// arguments, exit code and output. Bake-offs use it to count calls and mistakes.
fn log_call(args: &[String], code: i32, out: &str) {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("film-log")))
    else {
        return;
    };
    if !dir.is_dir() {
        return;
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let cwd = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let line = json!({ "ms": ms, "cwd": cwd, "args": args, "code": code, "out": out });
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("calls.jsonl"))
    {
        let _ = std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes());
    }
}

type Res = Result<i32, String>;

/// A number as briefly as it reads exactly enough: `340`, `0.72`, `19.9167`.
/// Seconds to the hundredth: frame times are 1/24 s apart.
fn secs(x: f64) -> String {
    let s = format!("{x:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Three significant digits: how big a change is, not its exact value.
fn sig(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let digits = (2 - x.abs().log10().floor() as i32).max(0) as usize;
    let s = format!("{x:.digits$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

pub fn num(x: f64) -> String {
    if (x - x.round()).abs() < 1e-9 {
        return format!("{}", x.round() as i64);
    }
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct Loaded {
    text: String,
    doc: Doc,
    film: Result<Film, String>,
}

fn load(path: &str) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let doc = Doc::parse(&text)?;
    let film = Film::from_json(&text).map_err(|p| p.to_string());
    Ok(Loaded { text, doc, film })
}

fn film_arg(args: &[String]) -> Result<(&str, &[String]), String> {
    args.split_first()
        .map(|(f, r)| (f.as_str(), r))
        .ok_or_else(|| "missing <film.json>".into())
}

fn params_of(film: &Film) -> BTreeMap<String, f64> {
    film.resolve_params(&BTreeMap::new()).unwrap_or_default()
}

fn lenient() -> Anchors {
    Anchors {
        lenient: true,
        ..Anchors::default()
    }
}

fn need(film: Result<Film, String>) -> Result<Film, String> {
    film.map_err(|e| format!("the film does not load: {e}"))
}

// ---------------------------------------------------------------- reading

fn show(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let loaded = load(path)?;
    if let Some(p) = rest.first() {
        let found = loaded
            .doc
            .resolve(p)
            .and_then(|steps| match loaded.doc.get(&steps) {
                Some(v) => Ok(v.clone()),
                None => {
                    let parent = &steps[..steps.len().saturating_sub(1)];
                    let above = loaded.doc.get(parent);
                    // Field keys are flat: `base.dof` shows every `dof.*` key.
                    if let (Some(Value::Object(m)), Some(Step::Key(k))) = (above, steps.last()) {
                        let pre = format!("{k}.");
                        let sub: Map<String, Value> = m
                            .iter()
                            .filter(|(x, _)| x.starts_with(&pre))
                            .map(|(x, v)| (x.clone(), v.clone()))
                            .collect();
                        if !sub.is_empty() {
                            return Ok(Value::Object(sub));
                        }
                    }
                    let what = if parent.is_empty() {
                        "the film".to_string()
                    } else {
                        format!("`{}`", display_in(&loaded.doc, parent))
                    };
                    let has = match above {
                        Some(Value::Object(m)) if m.is_empty() => format!("; {what} is empty"),
                        Some(Value::Object(m)) => format!(
                            "; {what} has {}",
                            m.keys().cloned().collect::<Vec<_>>().join(", ")
                        ),
                        Some(Value::Array(a)) => format!("; {what} has {} items", a.len()),
                        _ => String::new(),
                    };
                    Err(format!(
                        "{}: nothing there{has}",
                        display_in(&loaded.doc, &steps)
                    ))
                }
            });
        let value = found.map_err(|e| format!("{e}{}", place_hint(&loaded.doc, p)))?;
        let mut doc = Doc { root: value };
        if !doc.root.is_object() {
            say(compact(&doc.root));
        } else {
            doc.sort_shots();
            say(doc.text());
        }
        return Ok(0);
    }
    let r = &loaded.doc.root;
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut out = format!(
        "{} \"{}\" {}s\n",
        s("id"),
        s("title"),
        r.get("duration").map(compact).unwrap_or_default()
    );
    if let Some(Value::Object(params)) = r.get("params") {
        let items: Vec<String> = params
            .iter()
            .map(|(k, p)| {
                let g = |f: &str| p.get(f).map(compact).unwrap_or_default();
                format!("{k} {} [{}..{}]", g("value"), g("min"), g("max"))
            })
            .collect();
        writeln!(out, "params: {}", items.join(", ")).unwrap();
    }
    if let Some(Value::Object(defs)) = r.get("defs") {
        let items: Vec<String> = defs
            .iter()
            .map(|(k, v)| format!("{k}={}", compact(v)))
            .collect();
        writeln!(out, "defs: {}", items.join(", ")).unwrap();
    }
    if let Some(Value::Object(poses)) = r.get("poses") {
        let items: Vec<String> = poses
            .iter()
            .map(|(k, p)| match p.get("extends").and_then(Value::as_str) {
                Some(parent) => format!("{k} < {parent}"),
                None => k.clone(),
            })
            .collect();
        writeln!(out, "poses: {}", items.join(", ")).unwrap();
    }
    if let Some(Value::Object(m)) = r.get("modifiers") {
        let items: Vec<String> = m
            .iter()
            .map(|(k, v)| format!("{k}: {}", compact(v)))
            .collect();
        writeln!(out, "modifiers: {}", items.join(", ")).unwrap();
    }
    if let Some(Value::Array(shots)) = r.get("shots") {
        let items: Vec<String> = shots
            .iter()
            .map(|sh| {
                format!(
                    "{} {}",
                    sh.get("id").and_then(Value::as_str).unwrap_or("?"),
                    sh.get("start").map(compact).unwrap_or_default()
                )
            })
            .collect();
        writeln!(out, "shots: {}", items.join(", ")).unwrap();
    }
    let count = |v: Option<&Value>| v.and_then(Value::as_array).map_or(0, Vec::len);
    writeln!(
        out,
        "cues: {}, script actions: {}",
        count(r.get("cues")),
        count(r.get("script").and_then(|s| s.get("actions")))
    )
    .unwrap();
    if let Err(e) = &loaded.film {
        writeln!(out, "does not load: {e}").unwrap();
    }
    if let Value::Object(m) = r {
        let parts = [
            "base",
            "params",
            "defs",
            "poses",
            "shots",
            "modifiers",
            "cues",
            "script",
        ];
        let absent: Vec<&str> = parts.into_iter().filter(|k| !m.contains_key(*k)).collect();
        write!(
            out,
            "parts: {}",
            m.keys().cloned().collect::<Vec<_>>().join(", ")
        )
        .unwrap();
        if !absent.is_empty() {
            write!(out, " (none yet: {})", absent.join(", ")).unwrap();
        }
        out.push('\n');
    }
    out.push_str("(`show <film> <path>` prints any part: base, poses.hero, shots.found, cues.3)");
    say(out);
    Ok(0)
}

/// For a path that names nothing, where its last name does exist: `pushDistance` is
/// `params.pushDistance`, `enter` is `script.actions.enter`.
fn place_hint(doc: &Doc, path: &str) -> String {
    let name = path.rsplit('.').next().unwrap_or(path);
    let r = &doc.root;
    let mut places = Vec::new();
    for top in ["params", "poses", "defs", "base", "modifiers"] {
        if r.get(top).and_then(|m| m.get(name)).is_some() {
            places.push(format!("{top}.{name}"));
        }
    }
    let ids = |list: Option<&Value>, prefix: &str, places: &mut Vec<String>| {
        for item in list.and_then(Value::as_array).into_iter().flatten() {
            if item.get("id").and_then(Value::as_str) == Some(name) {
                places.push(format!("{prefix}.{name}"));
            }
        }
    };
    ids(r.get("shots"), "shots", &mut places);
    ids(
        r.get("script").and_then(|s| s.get("actions")),
        "script.actions",
        &mut places,
    );
    places.retain(|p| p != path);
    if places.is_empty() {
        String::new()
    } else {
        format!(" (did you mean {}?)", places.join(" or "))
    }
}

fn raw_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(v) => compact(v),
        None => String::new(),
    }
}

fn timeline(args: &[String]) -> Res {
    let (path, _) = film_arg(args)?;
    let loaded = load(path)?;
    let film = need(loaded.film)?;
    let params = params_of(&film);
    let anchors = lenient();
    let (cue_times, action_times) = timings(&film, &params, &anchors).map_err(|p| p.to_string())?;
    let mut out = format!(
        "{} {}s, {} frames at {} fps\nshots:\n",
        film.id,
        num(film.duration),
        film.frame_count(),
        FPS
    );
    let raw_shots = loaded.doc.root.get("shots").and_then(Value::as_array);
    for (i, shot) in film.shots.iter().enumerate() {
        let raw = raw_shots.and_then(|s| s.get(i));
        let what = match raw {
            Some(r) if r.get("pose").is_some() => format!("pose {}", raw_str(r.get("pose"))),
            Some(r) if r.get("move").is_some() => {
                let m = &r["move"];
                format!(
                    "move {}→{} k={}",
                    raw_str(m.get("from")),
                    raw_str(m.get("to")),
                    raw_str(m.get("k"))
                )
            }
            _ => "base".into(),
        };
        let mut extra = String::new();
        if let Some(set) = raw.and_then(|r| r.get("set")).and_then(Value::as_object) {
            let items: Vec<String> = set
                .iter()
                .map(|(k, v)| format!("{k}={}", raw_str(Some(v))))
                .collect();
            write!(extra, " set {}", items.join(" ")).unwrap();
        }
        if !shot.titles.is_empty() {
            write!(extra, " titles {}", shot.titles.len()).unwrap();
        }
        writeln!(
            out,
            " {} {}–{} {what}{extra}",
            shot.id,
            num(shot.start),
            num(shot.end)
        )
        .unwrap();
    }
    let raw_actions = loaded
        .doc
        .root
        .get("script")
        .and_then(|s| s.get("actions"))
        .and_then(Value::as_array);
    if !film.actions.is_empty() {
        out.push_str("script:\n");
    }
    for (i, (at, end)) in action_times.iter().enumerate() {
        let raw = raw_actions.and_then(|a| a.get(i));
        let mut desc = String::new();
        if let Some(Value::Object(m)) = raw {
            for (k, v) in m {
                if k == "at" || k == "id" || k == "do" {
                    continue;
                }
                write!(desc, " {k}={}", compact(v)).unwrap();
            }
        }
        let id = film.actions[i]
            .id
            .as_ref()
            .map(|id| format!(" id={id}"))
            .unwrap_or_default();
        let when = if end > at {
            format!("{}–{}", num(*at), num(*end))
        } else {
            num(*at)
        };
        let expr = match raw.and_then(|r| r.get("at")) {
            Some(Value::String(s)) => format!(" (at {s})"),
            _ => String::new(),
        };
        writeln!(
            out,
            " [{i}] {when} {}{desc}{id}{expr}",
            raw_str(raw.and_then(|r| r.get("do")))
        )
        .unwrap();
    }
    if !film.cues.is_empty() {
        out.push_str("cues:\n");
    }
    let raw_cues = loaded.doc.root.get("cues").and_then(Value::as_array);
    let cue_line = |i: usize| {
        let c = &film.cues[i];
        let mut s = c.track.clone();
        if let Some(n) = &c.note {
            write!(s, " {n}").unwrap();
        }
        if let Some(g) = c.gain {
            write!(s, " gain {}", num(g)).unwrap();
        }
        s
    };
    let literal = |i: usize| {
        raw_cues
            .and_then(|c| c.get(i))
            .and_then(|c| c.get("at"))
            .is_some_and(Value::is_number)
    };
    let mut i = 0;
    while i < film.cues.len() {
        // Runs of identical cues at an even spacing print as one line.
        let mut j = i + 1;
        if literal(i) {
            while j < film.cues.len()
                && literal(j)
                && cue_line(j) == cue_line(i)
                && (j == i + 1
                    || ((cue_times[j] - cue_times[j - 1]) - (cue_times[i + 1] - cue_times[i]))
                        .abs()
                        < 1e-6)
            {
                j += 1;
            }
        }
        if j - i >= 3 {
            writeln!(
                out,
                " [{i}-{}] {}..{} every {} {}",
                j - 1,
                num(cue_times[i]),
                num(cue_times[j - 1]),
                num(cue_times[i + 1] - cue_times[i]),
                cue_line(i)
            )
            .unwrap();
            i = j;
        } else {
            let expr = match raw_cues.and_then(|c| c.get(i)).and_then(|c| c.get("at")) {
                Some(Value::String(s)) => format!(" (at {s})"),
                _ => String::new(),
            };
            writeln!(out, " [{i}] {} {}{expr}", num(cue_times[i]), cue_line(i)).unwrap();
            i += 1;
        }
    }
    let all = cues(&film, &params, &anchors).map_err(|p| p.to_string())?;
    let keys: Vec<f64> = all
        .iter()
        .filter(|c| c.track == "keys")
        .map(|c| c.at)
        .collect();
    if let (Some(a), Some(b)) = (keys.first(), keys.last()) {
        writeln!(
            out,
            " + {} keys cues from typing and key presses, {}–{}",
            keys.len(),
            num(*a),
            num(*b)
        )
        .unwrap();
    }
    say(out);
    Ok(0)
}

fn look(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let (times, prefixes) = rest
        .split_first()
        .ok_or("usage: look <film> <t>[,<t>...] [field-prefix...]")?;
    for p in prefixes {
        let known = SCALARS
            .iter()
            .chain(VECTORS)
            .any(|f| f.starts_with(p.as_str()))
            || "titles".starts_with(p.as_str())
            || "script".starts_with(p.as_str());
        if !known {
            return Err(format!(
                "`{p}` matches no field; give prefixes as separate words: camera dof light grade window twinTime titles script"
            ));
        }
    }
    let film = need(load(path)?.film)?;
    let params = params_of(&film);
    let anchors = lenient();
    let want = |name: &str| prefixes.is_empty() || prefixes.iter().any(|p| name.starts_with(p));
    let mut out = String::new();
    for t in times.split(',') {
        let t: f64 = t
            .trim()
            .parse()
            .map_err(|_| format!("`{t}` is not a time in seconds"))?;
        let frame = state_at(&film, t, &params, &anchors).map_err(|p| p.to_string())?;
        write!(out, "t={} shot={}", num(frame.t), frame.shot).unwrap();
        for path in SCALARS {
            let (vector, axis) = match path.rsplit_once('.') {
                Some((v, a)) if VECTORS.contains(&v) => (Some(v), a),
                _ => (None, ""),
            };
            match vector {
                Some(v) if axis == "x" && want(v) => write!(
                    out,
                    " {v}=[{}, {}]",
                    num(frame.get(path)),
                    num(frame.get(&format!("{v}.y")))
                )
                .unwrap(),
                Some(_) => {}
                None if want(path) => write!(out, " {path}={}", num(frame.get(path))).unwrap(),
                None => {}
            }
        }
        if want("titles") {
            for title in &frame.titles {
                write!(
                    out,
                    " title \"{}\" {} opacity={}",
                    title.text,
                    title.style,
                    num(title.opacity)
                )
                .unwrap();
            }
        }
        if prefixes.iter().any(|p| "script".starts_with(p.as_str())) {
            let s = script_at(&film, frame.t, &params, &anchors).map_err(|p| p.to_string())?;
            if let Some([x, y]) = s.pointer {
                write!(out, " pointer=[{}, {}]", num(x), num(y)).unwrap();
            }
            for (target, text) in &s.typed {
                write!(out, " typed {target}=\"{text}\"").unwrap();
            }
            if !s.fired.is_empty() {
                write!(out, " fired: {}", s.fired.join(", ")).unwrap();
            }
        }
        out.push('\n');
    }
    say(out);
    Ok(0)
}

/// The last version of a film that `film` saw check clean, kept in `.film/` beside it, so
/// `check` can say what an edit made with any tool changed on screen.
fn last_clean(path: &str) -> PathBuf {
    let p = Path::new(path);
    p.parent()
        .unwrap_or(Path::new(""))
        .join(".film")
        .join(p.file_name().unwrap_or_default())
}

fn remember_clean(path: &str, text: &str) {
    let snap = last_clean(path);
    if let Some(dir) = snap.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(snap, text);
}

fn check_cmd(args: &[String]) -> Res {
    let (path, _) = film_arg(args)?;
    let loaded = load(path)?;
    let film = match loaded.film {
        Ok(f) => f,
        Err(e) => {
            say(e);
            return Ok(1);
        }
    };
    let problems = check(&film, None);
    if !problems.is_empty() {
        for p in &problems {
            say(p.to_string());
        }
        return Ok(1);
    }
    say("ok");
    let before = std::fs::read_to_string(last_clean(path)).ok();
    if let Some(before) = before.filter(|b| *b != loaded.text)
        && let Ok(old) = Film::from_json(&before)
    {
        say("since the last clean check:");
        match effect(&old, &film, 10) {
            Ok(lines) if lines.is_empty() => say("  no on-screen change"),
            Ok(lines) => lines.iter().for_each(|l| say(format!("  {l}"))),
            Err(e) => say(format!("  (cannot compare: {e})")),
        }
    }
    remember_clean(path, &loaded.text);
    Ok(0)
}

fn fmt_cmd(args: &[String]) -> Res {
    let (path, _) = film_arg(args)?;
    let loaded = load(path)?;
    let text = loaded.doc.text();
    if text == loaded.text {
        say("already formatted");
    } else {
        std::fs::write(path, &text).map_err(|e| format!("{path}: {e}"))?;
        say(format!("formatted {}", file_name(path)));
    }
    Ok(0)
}

/// The film as resolved numbers, for tools: params, shot spans, action times, every cue
/// (typing's `keys` cues too), and the frame state at the given times or every frame.
fn dump_cmd(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let loaded = load(path)?;
    let film = need(loaded.film)?;
    let params = params_of(&film);
    let anchors = lenient();
    let (_, action_times) = timings(&film, &params, &anchors).map_err(|p| p.to_string())?;
    let raw_actions = loaded
        .doc
        .root
        .get("script")
        .and_then(|s| s.get("actions"))
        .and_then(Value::as_array);
    let actions: Vec<Value> = action_times
        .iter()
        .enumerate()
        .map(|(i, (at, end))| {
            let raw = raw_actions.and_then(|a| a.get(i));
            let mut m = Map::new();
            for (k, v) in raw.and_then(Value::as_object).into_iter().flatten() {
                if k != "at" {
                    m.insert(k.clone(), v.clone());
                }
            }
            m.insert("at".into(), json!(at));
            m.insert("end".into(), json!(end));
            Value::Object(m)
        })
        .collect();
    let all_cues = cues(&film, &params, &anchors).map_err(|p| p.to_string())?;
    let times: Vec<f64> = match rest.first().map(String::as_str) {
        None => Vec::new(),
        Some("all") => (0..=film.frame_count()).map(|f| f as f64 / FPS).collect(),
        Some(list) => list
            .split(',')
            .map(|t| t.trim().parse().map_err(|_| format!("`{t}` is not a time")))
            .collect::<Result<_, _>>()?,
    };
    let frames = times
        .iter()
        .map(|t| {
            state_at(&film, *t, &params, &anchors)
                .map(
                    |f| json!({ "t": f.t, "shot": f.shot, "values": f.values, "titles": f.titles }),
                )
                .map_err(|p| p.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let out = json!({
        "duration": film.duration,
        "params": params,
        "shots": film.shots.iter().map(|s| json!({ "id": s.id, "start": s.start, "end": s.end })).collect::<Vec<_>>(),
        "actions": actions,
        "cues": all_cues,
        "frames": frames,
    });
    say(out.to_string());
    Ok(0)
}

fn diff_cmd(args: &[String]) -> Res {
    let [a, b, ..] = args else {
        return Err("usage: diff <a.json> <b.json>".into());
    };
    let fa = need(load(a)?.film)?;
    let fb = need(load(b)?.film)?;
    let lines = effect(&fa, &fb, usize::MAX)?;
    if lines.is_empty() {
        say("same");
        return Ok(0);
    }
    for l in lines {
        say(l);
    }
    Ok(1)
}

// ---------------------------------------------------------------- effect

/// What changes between two films, as a viewer would see it: params, shot timing,
/// every frame state field, titles, cues and the script. At most `limit` lines.
pub fn effect(a: &Film, b: &Film, limit: usize) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let pa = params_of(a);
    let pb = params_of(b);
    let anchors = lenient();
    if a.duration != b.duration {
        out.push(format!("duration {}→{}", num(a.duration), num(b.duration)));
    }
    let mut params = Vec::new();
    for (k, p) in &b.params {
        match a.params.get(k) {
            None => params.push(format!(
                "+{k} {} [{}..{}]",
                num(p.value),
                num(p.min),
                num(p.max)
            )),
            Some(old) if old != p => {
                let mut s = k.clone();
                for (name, x, y) in [
                    ("", old.value, p.value),
                    ("min ", old.min, p.min),
                    ("max ", old.max, p.max),
                ] {
                    if x != y {
                        write!(s, " {name}{}→{}", num(x), num(y)).unwrap();
                    }
                }
                if old.label != p.label || old.unit != p.unit || old.step != p.step {
                    s.push_str(" (label/unit/step)");
                }
                params.push(s);
            }
            _ => {}
        }
    }
    for k in a.params.keys().filter(|k| !b.params.contains_key(*k)) {
        params.push(format!("-{k}"));
    }
    if !params.is_empty() {
        out.push(format!("params: {}", params.join(", ")));
    }
    let mut shots = Vec::new();
    for s in &b.shots {
        match a.shots.iter().find(|o| o.id == s.id) {
            None => shots.push(format!("+{} {}–{}", s.id, num(s.start), num(s.end))),
            Some(o) if o.start != s.start || o.end != s.end => shots.push(format!(
                "{} {}–{} → {}–{}",
                s.id,
                num(o.start),
                num(o.end),
                num(s.start),
                num(s.end)
            )),
            _ => {}
        }
    }
    for o in a
        .shots
        .iter()
        .filter(|o| !b.shots.iter().any(|s| s.id == o.id))
    {
        shots.push(format!("-{}", o.id));
    }
    if !shots.is_empty() {
        out.push(format!("shots: {}", shots.join(", ")));
    }
    // A new or moved shot boundary where the camera or light jumps reads as a cut.
    for (i, s) in b.shots.iter().enumerate().skip(1) {
        let prev = &b.shots[i - 1].id;
        let same = a.shots.iter().enumerate().skip(1).any(|(j, o)| {
            o.id == s.id && a.shots[j - 1].id == *prev && (o.start - s.start).abs() < 1e-9
        });
        if same {
            continue;
        }
        let jumps = cut_at(b, &pb, s.start)?;
        if !jumps.is_empty() {
            out.push(format!(
                "cut at {} ({prev}→{}): {}",
                secs(s.start),
                s.id,
                jumps.join(", ")
            ));
        }
    }
    // Every frame, both films.
    let frames = a.frame_count().max(b.frame_count());
    struct Span {
        first: f64,
        last: f64,
        delta: f64,
        at: f64,
    }
    let mut spans: BTreeMap<&str, Span> = BTreeMap::new();
    let mut title_span: Option<(f64, f64, Vec<String>)> = None;
    let mut script_span: Option<(f64, f64, Vec<String>)> = None;
    for f in 0..=frames {
        let t = f as f64 / FPS;
        let sa = state_at(a, t, &pa, &anchors).map_err(|p| p.to_string())?;
        let sb = state_at(b, t, &pb, &anchors).map_err(|p| p.to_string())?;
        for path in SCALARS {
            let (x, y) = (sa.get(path), sb.get(path));
            let d = y - x;
            if d.abs() > 1e-6 * x.abs().max(1.0) {
                let span = spans.entry(path).or_insert(Span {
                    first: t,
                    last: t,
                    delta: 0.0,
                    at: t,
                });
                span.last = t;
                if d.abs() > span.delta.abs() {
                    span.delta = d;
                    span.at = t;
                }
            }
        }
        let titles = |s: &crate::eval::Frame| -> Vec<String> {
            s.titles
                .iter()
                .map(|x| format!("\"{}\" {} {}", x.text, x.style, num(x.opacity)))
                .collect()
        };
        let (ta, tb) = (titles(&sa), titles(&sb));
        if ta != tb {
            let names: Vec<String> = tb
                .iter()
                .chain(&ta)
                .filter(|x| !(ta.contains(x) && tb.contains(x)))
                .map(|x| x.rsplitn(3, ' ').last().unwrap_or("").to_string())
                .collect();
            let e = title_span.get_or_insert((t, t, Vec::new()));
            e.1 = t;
            for n in names {
                if !e.2.contains(&n) {
                    e.2.push(n);
                }
            }
        }
        let ca = script_at(a, t, &pa, &anchors).map_err(|p| p.to_string())?;
        let cb = script_at(b, t, &pb, &anchors).map_err(|p| p.to_string())?;
        if ca != cb {
            let mut what = Vec::new();
            if ca.pointer != cb.pointer {
                what.push("pointer".to_string());
            }
            if ca.typed != cb.typed {
                what.push("typing".to_string());
            }
            if ca.scroll != cb.scroll {
                what.push("scroll".to_string());
            }
            if ca.fired != cb.fired {
                what.push("fired actions".to_string());
            }
            let e = script_span.get_or_insert((t, t, Vec::new()));
            e.1 = t;
            for w in what {
                if !e.2.contains(&w) {
                    e.2.push(w);
                }
            }
        }
    }
    let span_text = |a: f64, b: f64| {
        if (a - b).abs() < 1e-9 {
            format!("at {}", secs(a))
        } else {
            format!("{}–{}", secs(a), secs(b))
        }
    };
    // Fields that change over the same span share a line: `23–25.17: camera.distance -38.4, ...`.
    let mut groups: Vec<((f64, f64), Vec<String>)> = Vec::new();
    for (path, s) in &spans {
        let sign = if s.delta > 0.0 { "+" } else { "" };
        let item = format!("{path} {sign}{}", sig(s.delta));
        // Spans within half a second of each other read as the same change.
        let near = |a: f64, b: f64| (a - b).abs() <= 0.5;
        match groups
            .iter_mut()
            .find(|((x, y), _)| near(*x, s.first) && near(*y, s.last))
        {
            Some(((x, y), items)) => {
                *x = x.min(s.first);
                *y = y.max(s.last);
                items.push(item);
            }
            None => groups.push(((s.first, s.last), vec![item])),
        }
    }
    groups.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
    let budget = limit.saturating_sub(out.len()).max(3);
    let more = groups.len().saturating_sub(budget);
    for ((x, y), items) in groups.iter().take(budget) {
        out.push(format!("{}: {}", span_text(*x, *y), items.join(", ")));
    }
    if more > 0 {
        out.push(format!("... and {more} more spans (film diff for all)"));
    }
    if let Some((x, y, names)) = title_span {
        out.push(format!("titles {}: {}", span_text(x, y), names.join(", ")));
    }
    if let Some((x, y, what)) = script_span {
        out.push(format!("script {}: {}", span_text(x, y), what.join(", ")));
    }
    // A cue is its sound (track, note, gain) at a time; one whose time alone changed moved.
    let sound = |c: &crate::eval::CueOut| {
        let mut s = c.track.clone();
        if let Some(n) = &c.note {
            write!(s, " {n}").unwrap();
        }
        if let Some(g) = c.gain {
            write!(s, " gain {}", num(g)).unwrap();
        }
        s
    };
    let ca: Vec<(String, f64)> = cues(a, &pa, &anchors)
        .map_err(|p| p.to_string())?
        .iter()
        .map(|c| (sound(c), c.at))
        .collect();
    let cb: Vec<(String, f64)> = cues(b, &pb, &anchors)
        .map_err(|p| p.to_string())?
        .iter()
        .map(|c| (sound(c), c.at))
        .collect();
    let same_time = |x: f64, y: f64| (x - y).abs() < 1e-9;
    let mut gone: Vec<&(String, f64)> = Vec::new();
    let mut added: Vec<&(String, f64)> = cb.iter().collect();
    for c in &ca {
        match added.iter().position(|x| x.0 == c.0 && same_time(x.1, c.1)) {
            Some(i) => {
                added.remove(i);
            }
            None => gone.push(c),
        }
    }
    // Pair what is left: the same sound at another time moved; the same track and note at
    // the same time changed its gain.
    // Pair by time order within each sound, so a run of cues that all moved pairs up.
    gone.sort_by(|a, b| a.1.total_cmp(&b.1));
    added.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut moved: Vec<(String, f64, f64)> = Vec::new();
    gone.retain(|g| match added.iter().position(|x| x.0 == g.0) {
        Some(i) => {
            let to = added.remove(i);
            moved.push((g.0.clone(), g.1, to.1 - g.1));
            false
        }
        None => true,
    });
    let voice = |s: &str| s.split(" gain ").next().unwrap_or(s).to_string();
    let gain = |s: &str| s.split(" gain ").nth(1).unwrap_or("none").to_string();
    let mut changed: Vec<(String, f64)> = Vec::new();
    gone.retain(|g| {
        match added
            .iter()
            .position(|x| voice(&x.0) == voice(&g.0) && same_time(x.1, g.1))
        {
            Some(i) => {
                let to = added.remove(i);
                changed.push((
                    format!("{} gain {}→{}", voice(&g.0), gain(&g.0), gain(&to.0)),
                    g.1,
                ));
                false
            }
            None => true,
        }
    });
    // Every cue is listed; cues of one sound share an entry, and even runs of times read
    // `15..17.5 every 0.5`. Typing's own `keys` cues share one entry.
    // Items are (sound, what follows the times, time).
    let grouped = |items: Vec<(String, String, f64)>| -> String {
        let mut groups: Vec<(String, String, Vec<f64>)> = Vec::new();
        for (k, tail, t) in items {
            let k = if k.starts_with("keys") {
                "keys (from typing)".to_string()
            } else {
                k
            };
            match groups.iter_mut().find(|g| g.0 == k && g.1 == tail) {
                Some(g) => g.2.push(t),
                None => groups.push((k, tail, vec![t])),
            }
        }
        groups
            .into_iter()
            .map(|(k, tail, ts)| format!("{k} at {}{tail}", times_text(ts)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let plain = |v: &[&(String, f64)]| {
        v.iter()
            .map(|(s, t)| (s.clone(), String::new(), *t))
            .collect()
    };
    if !changed.is_empty() {
        let items = changed
            .into_iter()
            .map(|(s, t)| (s, String::new(), t))
            .collect();
        out.push(format!("cues changed: {}", grouped(items)));
    }
    if !added.is_empty() {
        out.push(format!("cues added: {}", grouped(plain(&added))));
    }
    if !moved.is_empty() {
        let items = moved
            .into_iter()
            .map(|(s, t, d)| {
                (
                    s,
                    format!(" by {}{}", if d < 0.0 { "" } else { "+" }, num(d)),
                    t,
                )
            })
            .collect();
        out.push(format!("cues moved: {}", grouped(items)));
    }
    if !gone.is_empty() {
        out.push(format!("cues removed: {}", grouped(plain(&gone))));
    }
    Ok(out)
}

/// Times, sorted, with each even run of three or more written `a..b every s`.
fn times_text(mut ts: Vec<f64>) -> String {
    ts.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    let mut i = 0;
    while i < ts.len() {
        let mut j = i + 1;
        if i + 1 < ts.len() {
            let step = ts[i + 1] - ts[i];
            while j + 1 < ts.len() && step > 1e-9 && ((ts[j + 1] - ts[j]) - step).abs() < 1e-6 {
                j += 1;
            }
            if j - i >= 2 {
                out.push(format!(
                    "{}..{} every {}",
                    num(ts[i]),
                    num(ts[j]),
                    num(step)
                ));
                i = j + 1;
                continue;
            }
        }
        out.push(num(ts[i]));
        i += 1;
    }
    out.join(", ")
}

/// Camera and light fields that jump at `t`: the step from the frame before is many times
/// the step before that, and big enough to see.
fn cut_at(film: &Film, params: &BTreeMap<String, f64>, t: f64) -> Result<Vec<String>, String> {
    let anchors = lenient();
    let dt = 1.0 / FPS;
    if t < 2.0 * dt {
        return Ok(Vec::new());
    }
    let at = |x: f64| state_at(film, x, params, &anchors).map_err(|p| p.to_string());
    let (s0, s1, s2) = (at(t - 2.0 * dt)?, at(t - dt)?, at(t)?);
    let mut jumps = Vec::new();
    for path in SCALARS {
        if !(path.starts_with("camera.") || path.starts_with("light.")) {
            continue;
        }
        let (x0, x1, x2) = (s0.get(path), s1.get(path), s2.get(path));
        let (before, step) = ((x1 - x0).abs(), (x2 - x1).abs());
        if step > 4.0 * before && step > 0.005 * x1.abs().max(1.0) {
            jumps.push(format!("{path} {}→{}", sig(x1), sig(x2)));
        }
    }
    Ok(jumps)
}

// ---------------------------------------------------------------- writing

#[derive(Debug)]
enum Edit {
    Set(String, Value),
    Add(String, Value),
    Rm(String),
    /// Move everything at or after the first time by the second.
    Shift(f64, f64),
}

impl Edit {
    fn describe(&self) -> String {
        match self {
            Edit::Set(p, v) => format!("set {p} {}", compact(v)),
            Edit::Add(p, v) => format!("add {p} {}", compact(v)),
            Edit::Rm(p) => format!("rm {p}"),
            Edit::Shift(t, by) => format!("shift {} {}", num(*t), num(*by)),
        }
    }
}

/// `cues[track=ticks,gain=0.9].gain` names that key on every matching cue: the paths, one
/// per cue, highest index first so removals do not move the ones still to come.
fn expand_cue_filter(doc: &Doc, path: &str) -> Result<Option<Vec<String>>, String> {
    let Some(inner) = path.strip_prefix("cues[") else {
        return Ok(None);
    };
    let Some((filter, rest)) = inner.split_once(']') else {
        return Ok(None);
    };
    if !filter.contains('=') {
        return Ok(None);
    }
    let mut picked = match_cues(doc, filter)?;
    picked.reverse();
    Ok(Some(
        picked
            .into_iter()
            .map(|i| format!("cues.{i}{rest}"))
            .collect(),
    ))
}

/// Apply edits in order; returns a note for each shift.
fn apply_edits(doc: &mut Doc, edits: &[Edit]) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for (n, edit) in edits.iter().enumerate() {
        let fail = |e: String| {
            if edits.len() == 1 {
                e
            } else {
                format!("edit {} ({}): {e}", n + 1, edit.describe())
            }
        };
        let paths = |doc: &Doc, p: &str| -> Result<Vec<String>, String> {
            Ok(expand_cue_filter(doc, p)?.unwrap_or_else(|| vec![p.to_string()]))
        };
        match edit {
            Edit::Set(p, v) => {
                for p in paths(doc, p).map_err(fail)? {
                    let steps = doc.resolve(&p).map_err(fail)?;
                    doc.set(&steps, v.clone()).map_err(fail)?;
                }
            }
            Edit::Add(p, v) => {
                if expand_cue_filter(doc, p).map_err(fail)?.is_some() {
                    return Err(fail(
                        "a cue filter picks cues to set or remove; add to `cues`".into(),
                    ));
                }
                let steps = doc.resolve(p).map_err(fail)?;
                doc.insert(&steps, v.clone()).map_err(fail)?;
            }
            Edit::Rm(p) => {
                for p in paths(doc, p).map_err(fail)? {
                    let steps = doc.resolve(&p).map_err(fail)?;
                    doc.remove(&steps).map_err(fail)?;
                }
            }
            Edit::Shift(t0, by) => {
                let n = shift_root(&mut doc.root, *t0, *by);
                notes.push(format!(
                    "shift {} by {}: {} shot starts, {} cue and action times, {} time expressions{} moved",
                    num(*t0),
                    num(*by),
                    n[0],
                    n[1],
                    n[2],
                    if n[3] > 0 { ", and the duration" } else { "" }
                ));
            }
        }
        doc.sort_shots();
    }
    Ok(notes)
}

struct WriteOpts {
    dry: bool,
    force: bool,
}

fn split_flags(args: &[String]) -> (Vec<String>, WriteOpts) {
    let mut opts = WriteOpts {
        dry: false,
        force: false,
    };
    let rest = args
        .iter()
        .filter(|a| match a.as_str() {
            "--dry" => {
                opts.dry = true;
                false
            }
            "--force" => {
                opts.force = true;
                false
            }
            _ => true,
        })
        .cloned()
        .collect();
    (rest, opts)
}

/// Apply, load, check against the film as it was, and write only if nothing new broke.
fn commit(path: &str, loaded: Loaded, edits: &[Edit], opts: &WriteOpts) -> Res {
    let mut doc = loaded.doc;
    let notes =
        apply_edits(&mut doc, edits).map_err(|e| format!("refused, nothing written: {e}"))?;
    let text = doc.text();
    let before = loaded
        .film
        .as_ref()
        .map(|f| check(f, None))
        .unwrap_or_default();
    let before: Vec<String> = match &loaded.film {
        Ok(_) => before.iter().map(ToString::to_string).collect(),
        Err(e) => vec![e.clone()],
    };
    let (after_film, after) = match Film::from_json(&text) {
        Ok(f) => {
            let problems: Vec<String> = check(&f, None).iter().map(ToString::to_string).collect();
            (Some(f), problems)
        }
        Err(p) => (None, vec![p.to_string()]),
    };
    let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
    if !new.is_empty() && !opts.force {
        let mut msg = String::from("refused, nothing written:");
        for p in &new {
            write!(msg, "\n{p}").unwrap();
        }
        return Err(msg);
    }
    let mut out = String::new();
    if text == loaded.text {
        out.push_str("no change to the file\n");
    } else if opts.dry {
        out.push_str("dry run, nothing written\n");
    } else {
        std::fs::write(path, &text).map_err(|e| format!("{path}: {e}"))?;
        let _ = writeln!(out, "wrote {}", file_name(path));
    }
    for n in notes {
        let _ = writeln!(out, "  {n}");
    }
    // A lone shift says why anything did not simply move with it.
    if let ([Edit::Shift(t0, by)], Ok(a), Some(b)) = (edits, &loaded.film, &after_film) {
        for l in shift_report(a, b, &doc.root, *t0, *by) {
            let _ = writeln!(out, "  {l}");
        }
    }
    match (&loaded.film, &after_film) {
        (Ok(a), Some(b)) => match effect(a, b, 10) {
            Ok(lines) => {
                if lines.is_empty() && text != loaded.text {
                    out.push_str("no on-screen change\n");
                }
                for l in lines {
                    let _ = writeln!(out, "  {l}");
                }
            }
            // A film with problems cannot be played through; that must not fail the write.
            Err(_) => out.push_str("  (on-screen changes show once the film checks clean)\n"),
        },
        (Err(_), Some(_)) => out.push_str("the film loads now\n"),
        _ => {}
    }
    if after.is_empty() {
        out.push_str("check: ok");
        if !opts.dry {
            remember_clean(path, &text);
        }
    } else {
        let _ = write!(out, "check: {} problem(s)", after.len());
        if new.is_empty() {
            out.push_str(", none new");
        }
        for p in after.iter().take(5) {
            let _ = write!(out, "\n  {p}");
        }
    }
    say(out);
    // A write that adds no problem succeeds, even while older ones remain.
    Ok(if new.is_empty() { 0 } else { 1 })
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

// ---------------------------------------------------------------- JSON ops

fn apply_cmd(args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let [path, ops, ..] = args.as_slice() else {
        return Err("usage: apply <film> '<ops>' (ops: one op or a list; `-` reads stdin)".into());
    };
    let src = if ops == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| e.to_string())?;
        s
    } else if let Some(file) = ops.strip_prefix('@') {
        std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?
    } else {
        ops.clone()
    };
    let edits = parse_ops(&src)?;
    let loaded = load(path)?;
    commit(path, loaded, &edits, &opts)
}

fn parse_ops(src: &str) -> Result<Vec<Edit>, String> {
    let trimmed = src.trim();
    // A JSON list, one op, or one op per line.
    let values: Vec<Value> = match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(items)) => items,
        Ok(v) => vec![v],
        Err(e) => {
            let lines: Result<Vec<Value>, _> = trimmed
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(serde_json::from_str::<Value>)
                .collect();
            lines.map_err(|_| format!("ops are not JSON: {e}"))?
        }
    };
    values
        .iter()
        .enumerate()
        .map(|(n, v)| {
            parse_op(v).map_err(|e| {
                format!(
                    "op {} {}: {e}\nops: {{\"set\":path,\"value\":v}} {{\"add\":path,\"value\":v}} {{\"rm\":path}}",
                    n + 1,
                    compact(v)
                )
            })
        })
        .collect()
}

fn parse_op(v: &Value) -> Result<Edit, String> {
    let m = v.as_object().ok_or("an op is an object")?;
    let path = |k: &str| -> Result<String, String> {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("`{k}` takes a path string"))
    };
    let value = || {
        m.get("value")
            .cloned()
            .ok_or("missing \"value\"".to_string())
    };
    for k in m.keys() {
        if !["set", "add", "rm", "value", "shift", "by"].contains(&k.as_str()) {
            return Err(format!(
                "unknown key `{k}`{}",
                suggest(k, ["set", "add", "rm", "value", "shift", "by"])
            ));
        }
    }
    if let Some(t0) = m.get("shift") {
        let secs = |v: Option<&Value>| v.and_then(Value::as_f64);
        return match (secs(Some(t0)), secs(m.get("by"))) {
            (Some(t0), Some(by)) => Ok(Edit::Shift(t0, by)),
            _ => Err("a shift is {\"shift\": <time>, \"by\": <seconds>}".into()),
        };
    }
    if m.contains_key("set") {
        Ok(Edit::Set(path("set")?, value()?))
    } else if m.contains_key("add") {
        Ok(Edit::Add(path("add")?, value()?))
    } else if m.contains_key("rm") {
        Ok(Edit::Rm(path("rm")?))
    } else {
        Err("no `set`, `add` or `rm`".into())
    }
}
// ---------------------------------------------------------------- verbs

#[derive(Clone, Copy, PartialEq)]
enum Where<'a> {
    Film,
    Base,
    Mod,
    Defs,
    Pose(&'a str),
    Shot(&'a str),
    ShotDefs(&'a str),
    Param(&'a str),
    Cue(&'a str),
    Action(&'a str),
    Title(&'a str, &'a str),
}

const WHERE_HELP: &str = "where: film base mod def pose:NAME shot:ID shot:ID:def param:NAME cue:N action:N|ID title:SHOT:N";

fn parse_where(s: &str) -> Result<Where<'_>, String> {
    let parts: Vec<&str> = s.split(':').collect();
    Ok(match parts.as_slice() {
        ["film"] => Where::Film,
        ["base"] => Where::Base,
        ["mod" | "modifiers"] => Where::Mod,
        ["def" | "defs"] => Where::Defs,
        ["pose", n] => Where::Pose(n),
        ["shot", n] => Where::Shot(n),
        ["shot", n, "def" | "defs"] => Where::ShotDefs(n),
        ["param", n] => Where::Param(n),
        ["cue", n] => Where::Cue(n),
        ["action", n] => Where::Action(n),
        ["title", shot, n] => Where::Title(shot, n),
        _ => return Err(format!("`{s}` is not a place. {WHERE_HELP}")),
    })
}

fn where_path(w: Where) -> String {
    match w {
        Where::Film => String::new(),
        Where::Base => "base".into(),
        Where::Mod => "modifiers".into(),
        Where::Defs => "defs".into(),
        Where::Pose(n) => format!("poses[\"{n}\"]"),
        Where::Shot(n) => format!("shots[\"{n}\"]"),
        Where::ShotDefs(n) => format!("shots[\"{n}\"].defs"),
        Where::Param(n) => format!("params[\"{n}\"]"),
        Where::Cue(n) => format!("cues.{n}"),
        Where::Action(n) => format!("script.actions[\"{n}\"]"),
        Where::Title(s, n) => format!("shots[\"{s}\"].titles.{n}"),
    }
}

fn join(base: &str, key: &str) -> String {
    let k = format!("[\"{key}\"]");
    if base.is_empty() {
        k
    } else {
        format!("{base}{k}")
    }
}

const STRING_KEYS: &[&str] = &[
    "id", "name", "pose", "from", "extends", "label", "unit", "track", "note", "text", "style",
    "do", "target", "key", "url", "title", "hash",
];

fn is_field(k: &str) -> bool {
    SCALARS.contains(&k) || VECTORS.contains(&k)
}

fn field_hint(k: &str, keys: &[&str]) -> String {
    let all = keys
        .iter()
        .copied()
        .chain(SCALARS.iter().copied())
        .chain(VECTORS.iter().copied());
    suggest(k, all)
}

fn typed(w: Where, key: &str, raw: &str) -> Value {
    let stringy = STRING_KEYS.contains(&key) || (key == "to" && matches!(w, Where::Shot(_)));
    if stringy {
        Value::String(raw.to_string())
    } else {
        cli_value(raw)
    }
}

fn split_kv(arg: &str) -> Result<(&str, &str), String> {
    arg.split_once('=')
        .ok_or_else(|| format!("`{arg}` is not key=value"))
}

/// The document path for `key` at `w`, and any edits needed first (turning a held pose
/// into a move).
fn key_path(doc: &Doc, w: Where, key: &str) -> Result<(String, Vec<Edit>), String> {
    let base = where_path(w);
    let mut pre = Vec::new();
    let path = match w {
        Where::Film => {
            const K: &[&str] = &["id", "title", "duration"];
            if !K.contains(&key) {
                return Err(format!(
                    "film keys: id, title, duration{}",
                    suggest(key, K.iter().copied())
                ));
            }
            key.to_string()
        }
        Where::Base | Where::Mod => {
            if !is_field(key) {
                return Err(format!(
                    "`{key}` is not a frame state field{}",
                    field_hint(key, &[])
                ));
            }
            join(&base, key)
        }
        Where::Pose(_) => {
            if !is_field(key) && key != "extends" {
                return Err(format!(
                    "pose keys: extends or a frame state field{}",
                    field_hint(key, &["extends"])
                ));
            }
            join(&base, key)
        }
        Where::Defs | Where::ShotDefs(_) => join(&base, key),
        Where::Shot(id) => {
            const K: &[&str] = &["start", "name", "pose", "from", "to", "k"];
            match key {
                "start" | "name" | "pose" => join(&base, key),
                "from" | "to" | "k" => {
                    let steps = doc.resolve(&base)?;
                    let shot = doc.get(&steps);
                    if let Some(pose) = shot.and_then(|s| s.get("pose")).and_then(Value::as_str) {
                        pre.push(Edit::Rm(join(&base, "pose")));
                        pre.push(Edit::Set(
                            join(&base, "move"),
                            json!({ "from": pose, "to": pose, "k": "u" }),
                        ));
                    } else if shot.and_then(|s| s.get("move")).is_none() {
                        return Err(format!(
                            "shot `{id}` has no move; give from=, to= and k= together, or pose="
                        ));
                    }
                    format!("{base}.move.{key}")
                }
                k if is_field(k) => format!("{base}.set[\"{k}\"]"),
                k => {
                    return Err(format!(
                        "shot keys: start, name, pose, from, to, k, or a frame state field to set{}",
                        field_hint(k, K)
                    ));
                }
            }
        }
        Where::Param(_) => {
            const K: &[&str] = &["value", "min", "max", "step", "label", "unit"];
            if !K.contains(&key) {
                return Err(format!(
                    "param keys: value, min, max, step, label, unit{}",
                    suggest(key, K.iter().copied())
                ));
            }
            join(&base, key)
        }
        Where::Cue(_) => {
            const K: &[&str] = &["at", "track", "gain", "note"];
            if !K.contains(&key) {
                return Err(format!(
                    "cue keys: at, track, gain, note{}",
                    suggest(key, K.iter().copied())
                ));
            }
            join(&base, key)
        }
        Where::Title(..) => {
            const K: &[&str] = &["text", "opacity", "style"];
            if !K.contains(&key) {
                return Err(format!(
                    "title keys: text, opacity, style{}",
                    suggest(key, K.iter().copied())
                ));
            }
            join(&base, key)
        }
        Where::Action(_) => join(&base, key),
    };
    Ok((path, pre))
}

fn verb_cmd(cmd: &str, args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let (path, rest) = film_arg(&args)?;
    let loaded = load(path)?;
    let edits = verb_edits(&loaded.doc, cmd, rest)?;
    commit(path, loaded, &edits, &opts)
}

/// The indexes of the cues a filter like `track=ticks,gain=0.9` or `at=15..18` picks.
/// `at` compares resolved times; other keys compare the value as written.
fn match_cues(doc: &Doc, filter: &str) -> Result<Vec<usize>, String> {
    let film = Film::from_json(&doc.text()).map_err(|p| format!("the film does not load: {p}"))?;
    let (times, _) = timings(&film, &params_of(&film), &lenient()).map_err(|p| p.to_string())?;
    let raw = doc
        .root
        .get("cues")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut tests = Vec::new();
    for kv in filter.split(',').filter(|s| !s.trim().is_empty()) {
        let (k, v) = split_kv(kv.trim())?;
        if !["at", "track", "gain", "note"].contains(&k) {
            return Err(format!(
                "cues can be picked by at, track, gain or note{}",
                suggest(k, ["at", "track", "gain", "note"])
            ));
        }
        tests.push((k.to_string(), v.to_string()));
    }
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let picked: Vec<usize> = (0..raw.len().min(times.len()))
        .filter(|&i| {
            tests.iter().all(|(k, v)| {
                if k == "at" {
                    return match v.split_once("..") {
                        Some((a, b)) => match (a.parse::<f64>(), b.parse::<f64>()) {
                            (Ok(a), Ok(b)) => times[i] >= a - 1e-6 && times[i] <= b + 1e-6,
                            _ => false,
                        },
                        None => v.parse().is_ok_and(|x: f64| close(x, times[i])),
                    };
                }
                match (raw[i].get(k), v.parse::<f64>()) {
                    (Some(Value::Number(n)), Ok(x)) => n.as_f64().is_some_and(|n| close(n, x)),
                    (Some(Value::String(s)), _) => s == v,
                    _ => false,
                }
            })
        })
        .collect();
    if picked.is_empty() {
        return Err(format!("no cue matches `{filter}`"));
    }
    Ok(picked)
}

fn verb_edits(doc: &Doc, cmd: &str, rest: &[String]) -> Result<Vec<Edit>, String> {
    // `cues:FILTER` is the same edit at every matching cue.
    if let Some((w, tail)) = rest.split_first()
        && let Some(filter) = w.strip_prefix("cues:")
        && cmd != "add"
    {
        let mut picked = match_cues(doc, filter)?;
        if cmd == "rm" {
            picked.reverse();
        }
        let mut edits = Vec::new();
        for i in picked {
            let mut args = vec![format!("cue:{i}")];
            args.extend(tail.iter().cloned());
            edits.extend(verb_edits(doc, cmd, &args)?);
        }
        return Ok(edits);
    }
    let mut edits = Vec::new();
    match cmd {
        "set" => {
            let (w, kvs) = rest.split_first().ok_or(format!(
                "usage: set <film> <where> key=value... ({WHERE_HELP})"
            ))?;
            let w = parse_where(w)?;
            if kvs.is_empty() {
                return Err("set needs at least one key=value".into());
            }
            let mut converted = false;
            for kv in kvs {
                let (k, v) = split_kv(kv)?;
                let (p, pre) = key_path(doc, w, k)?;
                if !converted {
                    converted = !pre.is_empty();
                    edits.extend(pre);
                }
                // Holding a pose replaces the shot's move.
                if k == "pose"
                    && matches!(w, Where::Shot(_))
                    && doc
                        .resolve(&where_path(w))
                        .ok()
                        .and_then(|s| doc.get(&s).cloned())
                        .is_some_and(|s| s.get("move").is_some())
                {
                    edits.push(Edit::Rm(format!("{}.move", where_path(w))));
                }
                edits.push(Edit::Set(p, typed(w, k, v)));
            }
        }
        "unset" => {
            let (w, keys) = rest
                .split_first()
                .ok_or(format!("usage: unset <film> <where> key... ({WHERE_HELP})"))?;
            let w = parse_where(w)?;
            for k in keys {
                let (p, _) = key_path(doc, w, k)?;
                edits.push(Edit::Rm(p));
            }
        }
        "rm" => {
            let [w] = rest else {
                return Err(format!("usage: rm <film> <where> ({WHERE_HELP})"));
            };
            let w = parse_where(w)?;
            if matches!(w, Where::Film | Where::Base) {
                return Err("cannot remove the film or its base".into());
            }
            edits.push(Edit::Rm(where_path(w)));
        }
        "add" => {
            let (kind, rest) = rest
                .split_first()
                .ok_or("usage: add <film> shot|pose|param|cue|title|action [name] key=value...")?;
            let named = |rest: &[String]| -> Result<(String, Vec<String>), String> {
                match rest.split_first() {
                    Some((n, kvs)) if !n.contains('=') => Ok((n.clone(), kvs.to_vec())),
                    _ => Err(format!("add {kind} needs a name first")),
                }
            };
            match kind.as_str() {
                "shot" => {
                    let (id, kvs) = named(rest)?;
                    let mut shot = Map::new();
                    shot.insert("id".into(), Value::String(id.clone()));
                    let mut mv = Map::new();
                    let mut set = Map::new();
                    for kv in &kvs {
                        let (k, v) = split_kv(kv)?;
                        let w = Where::Shot(&id);
                        match k {
                            "start" | "name" | "pose" => {
                                shot.insert(k.into(), typed(w, k, v));
                            }
                            "from" | "to" | "k" => {
                                mv.insert(k.into(), typed(w, k, v));
                            }
                            k if is_field(k) => {
                                set.insert(k.into(), cli_value(v));
                            }
                            k => {
                                return Err(format!(
                                    "shot keys: start, name, pose, from, to, k, or a frame state field{}",
                                    field_hint(k, &["start", "name", "pose", "from", "to", "k"])
                                ));
                            }
                        }
                    }
                    if !shot.contains_key("start") {
                        return Err("add shot needs start=".into());
                    }
                    if !mv.is_empty() {
                        if mv.len() != 3 {
                            return Err("a move needs from=, to= and k=".into());
                        }
                        shot.insert("move".into(), Value::Object(mv));
                    }
                    if !set.is_empty() {
                        shot.insert("set".into(), Value::Object(set));
                    }
                    edits.push(Edit::Add("shots".into(), Value::Object(shot)));
                }
                "pose" => {
                    let (name, kvs) = named(rest)?;
                    if doc.root.get("poses").and_then(|p| p.get(&name)).is_some() {
                        return Err(format!("pose `{name}` exists; use set pose:{name}"));
                    }
                    let mut pose = Map::new();
                    for kv in &kvs {
                        let (k, v) = split_kv(kv)?;
                        if !is_field(k) && k != "extends" {
                            return Err(format!(
                                "pose keys: extends or a frame state field{}",
                                field_hint(k, &["extends"])
                            ));
                        }
                        pose.insert(k.into(), typed(Where::Pose(&name), k, v));
                    }
                    edits.push(Edit::Set(format!("poses[\"{name}\"]"), Value::Object(pose)));
                }
                "param" => {
                    let (name, kvs) = named(rest)?;
                    let mut p = Map::new();
                    for kv in &kvs {
                        let (k, v) = split_kv(kv)?;
                        key_path(doc, Where::Param(&name), k)?;
                        p.insert(k.into(), typed(Where::Param(&name), k, v));
                    }
                    for k in ["value", "min", "max"] {
                        if !p.contains_key(k) {
                            return Err(format!(
                                "add param needs value=, min= and max= (missing {k}=)"
                            ));
                        }
                    }
                    edits.push(Edit::Set(format!("params[\"{name}\"]"), Value::Object(p)));
                }
                "cue" => {
                    let mut c = Map::new();
                    let mut series = [None; 3];
                    for kv in rest {
                        let (k, v) = split_kv(kv)?;
                        if let Some(n) = ["from", "to", "every"].iter().position(|x| *x == k) {
                            let x: f64 = v
                                .parse()
                                .map_err(|_| format!("{k}= takes a number of seconds"))?;
                            series[n] = Some(x);
                            continue;
                        }
                        key_path(doc, Where::Cue("0"), k)?;
                        c.insert(k.into(), typed(Where::Cue("0"), k, v));
                    }
                    if series.iter().any(Option::is_some) {
                        let [Some(from), Some(to), Some(every)] = series else {
                            return Err("a cue series needs from=, to= and every=".into());
                        };
                        if every <= 0.0 || to < from || c.contains_key("at") {
                            return Err("a cue series runs from= to= (inclusive) every= seconds, without at=".into());
                        }
                        if !c.contains_key("track") {
                            return Err(format!(
                                "add cue needs track= (tracks: {})",
                                TRACKS.join(", ")
                            ));
                        }
                        let n = ((to - from) / every + 1e-6).floor() as usize;
                        for i in 0..=n {
                            let at = ((from + every * i as f64) * 1e6).round() / 1e6;
                            let mut cue = Map::new();
                            cue.insert("at".into(), json!(at));
                            cue.extend(c.clone());
                            edits.push(Edit::Add("cues".into(), Value::Object(cue)));
                        }
                        return Ok(edits);
                    }
                    if !c.contains_key("at") || !c.contains_key("track") {
                        return Err(format!(
                            "add cue needs at= and track= (tracks: {})",
                            TRACKS.join(", ")
                        ));
                    }
                    edits.push(Edit::Add("cues".into(), Value::Object(c)));
                }
                "title" => {
                    let (shot, kvs) = named(rest)?;
                    let mut t = Map::new();
                    for kv in &kvs {
                        let (k, v) = split_kv(kv)?;
                        key_path(doc, Where::Title(&shot, "0"), k)?;
                        t.insert(k.into(), typed(Where::Title(&shot, "0"), k, v));
                    }
                    for k in ["text", "opacity", "style"] {
                        if !t.contains_key(k) {
                            return Err(format!(
                                "add title needs text=, opacity= and style= (styles: {})",
                                TITLE_STYLES.join(", ")
                            ));
                        }
                    }
                    edits.push(Edit::Add(
                        format!("shots[\"{shot}\"].titles"),
                        Value::Object(t),
                    ));
                }
                "action" => {
                    let mut a = Map::new();
                    for kv in rest {
                        let (k, v) = split_kv(kv)?;
                        a.insert(k.into(), typed(Where::Action("0"), k, v));
                    }
                    if !a.contains_key("at") || !a.contains_key("do") {
                        return Err(
                            "add action needs at= and do= (pointer, click, type, key, capture, scroll, navigate)"
                                .into(),
                        );
                    }
                    edits.push(Edit::Add("script.actions".into(), Value::Object(a)));
                }
                other => {
                    return Err(format!(
                        "cannot add `{other}`{}; add shot|pose|param|cue|title|action",
                        suggest(other, ["shot", "pose", "param", "cue", "title", "action"])
                    ));
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(edits)
}

// ---------------------------------------------------------------- batches

/// Split a line like a shell would: spaces separate, quotes group.
fn words(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut any = false;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err(format!("unclosed quote in `{line}`"));
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// `batch <film> <lines>`: verb commands without the film, one per line, applied together.
fn batch_cmd(args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let [path, src, ..] = args.as_slice() else {
        return Err(
            "usage: batch <film> '<lines>' | @file | -   (one verb command per line, without the film)"
                .into(),
        );
    };
    let text = read_arg(src)?;
    let loaded = load(path)?;
    let mut doc = Doc {
        root: loaded.doc.root.clone(),
    };
    let mut edits = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let w = words(line)?;
        let Some((cmd, rest)) = w.split_first() else {
            continue;
        };
        if !["set", "unset", "add", "rm", "shift"].contains(&cmd.as_str()) {
            return Err(format!(
                "line {}: `{cmd}` is not set, unset, add, rm or shift; nothing written",
                n + 1
            ));
        }
        // Each line sees the lines before it, so a later line can name what an earlier added.
        let these = if cmd == "shift" {
            match rest {
                [t0, by] => match (t0.parse::<f64>(), by.parse::<f64>()) {
                    (Ok(t0), Ok(by)) => vec![Edit::Shift(t0, by)],
                    _ => {
                        return Err(format!(
                            "line {}: shift <t> <seconds>; nothing written",
                            n + 1
                        ));
                    }
                },
                _ => {
                    return Err(format!(
                        "line {}: shift <t> <seconds>; nothing written",
                        n + 1
                    ));
                }
            }
        } else {
            verb_edits(&doc, cmd, rest)
                .map_err(|e| format!("line {} ({line}): {e}; nothing written", n + 1))?
        };
        apply_edits(&mut doc, &these)
            .map_err(|e| format!("line {} ({line}): {e}; nothing written", n + 1))?;
        edits.extend(these);
    }
    commit(path, loaded, &edits, &opts)
}

fn read_arg(src: &str) -> Result<String, String> {
    if src == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| e.to_string())?;
        Ok(s)
    } else if let Some(file) = src.strip_prefix('@') {
        std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))
    } else {
        Ok(src.to_string())
    }
}

// ---------------------------------------------------------------- shift

/// Shift the literal times in `ramp(t, a, b)`, `progress(t, a, b)`, `min(t, a)` and
/// `max(t, a)` that are at or after `t0`. Also returns how many such calls it found, so a
/// caller can tell whether `t` is read anywhere else.
fn shift_literals(src: &str, t0: f64, by: f64) -> (String, usize) {
    let mut out = String::new();
    let mut calls = 0;
    let mut rest = src;
    'scan: while !rest.is_empty() {
        let prev_ident = out
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '$');
        for name in ["ramp(", "progress(", "min(", "max("] {
            if !rest.starts_with(name) || prev_ident {
                continue;
            }
            let body = &rest[name.len()..];
            let mut depth = 0;
            let mut end = None;
            let mut commas = Vec::new();
            for (i, c) in body.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        end = Some(i);
                        break;
                    }
                    ')' => depth -= 1,
                    ',' if depth == 0 => commas.push(i),
                    _ => {}
                }
            }
            if let Some(end) = end {
                let mut args = Vec::new();
                let mut from = 0;
                for &c in commas.iter().chain([end].iter()) {
                    args.push(body[from..c].trim());
                    from = c + 1;
                }
                let literal: Option<Vec<f64>> =
                    args[1..].iter().map(|a| a.parse::<f64>().ok()).collect();
                if let Some(literal) = literal.filter(|l| args[0] == "t" && !l.is_empty()) {
                    let shifted: Vec<String> = literal
                        .iter()
                        .map(|&x| num(if x >= t0 - 1e-9 { x + by } else { x }))
                        .collect();
                    write!(out, "{name}t, {})", shifted.join(", ")).unwrap();
                    calls += 1;
                    rest = &body[end + 1..];
                    continue 'scan;
                }
            }
            out.push_str(name);
            rest = body;
            continue 'scan;
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    (out, calls)
}

/// Whether an expression reads `t` other than in a call `shift` moves.
fn reads_free_t(src: &str) -> bool {
    let mut uses = 0;
    let mut word = String::new();
    for c in src.chars().chain([' ']) {
        if c.is_alphanumeric() || c == '_' || c == '.' || c == '$' {
            word.push(c);
        } else {
            if word == "t" {
                uses += 1;
            }
            word.clear();
        }
    }
    // `t - shots.found.start` counts time from a shot, which moves with it.
    let tight: String = src.chars().filter(|c| !c.is_whitespace()).collect();
    let relative = tight
        .match_indices("t-shots.")
        .filter(|(i, _)| {
            tight[..*i]
                .chars()
                .last()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$'))
        })
        .count();
    uses > shift_literals(src, f64::INFINITY, 0.0).1 + relative
}

fn shift_value(v: &mut Value, t0: f64, by: f64, count: &mut usize) {
    match v {
        Value::String(s) => {
            let (next, _) = shift_literals(s, t0, by);
            if next != *s {
                *s = next;
                *count += 1;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| shift_value(x, t0, by, count)),
        Value::Object(m) => m.values_mut().for_each(|x| shift_value(x, t0, by, count)),
        _ => {}
    }
}

/// Move everything at or after `t0` by `by` seconds: shot starts, literal cue and action
/// times, the duration, and literal times in time expressions. Returns how many of each
/// moved: shot starts, cue and action times, expressions, and the duration.
fn shift_root(root: &mut Value, t0: f64, by: f64) -> [usize; 4] {
    let bump = |v: &mut Value, n: &mut usize| {
        if let Some(x) = v.as_f64().filter(|x| *x >= t0 - 1e-9) {
            *v = json!(((x + by) * 1e6).round() / 1e6);
            *n += 1;
        }
    };
    let (mut shots, mut times, mut exprs, mut dur) = (0, 0, 0, 0);
    for shot in root
        .get_mut("shots")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(s) = shot.get_mut("start") {
            bump(s, &mut shots);
        }
    }
    for item in root
        .get_mut("cues")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(at) = item.get_mut("at") {
            bump(at, &mut times);
        }
    }
    for item in root
        .get_mut("script")
        .and_then(|s| s.get_mut("actions"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(at) = item.get_mut("at") {
            bump(at, &mut times);
        }
    }
    if let Some(d) = root.get_mut("duration") {
        bump(d, &mut dur);
    }
    shift_value(root, t0, by, &mut exprs);
    [shots, times, exprs, dur]
}

fn shift_summary(n: [usize; 4], old: &Film, new: &Film) -> String {
    let duration = if n[3] > 0 {
        format!("; duration {}→{}", num(old.duration), num(new.duration))
    } else {
        String::new()
    };
    format!(
        "moved {} shot starts, {} cue and action times, {} time expressions{duration}; times written as expressions follow what they read",
        n[0], n[1], n[2]
    )
}

/// Expressions that read `t` outside the calls `shift` moves, with the field each sets
/// (`*` when it can set any field): these keep running on film time after a shift.
fn t_readers(root: &Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut fields = |place: String, m: Option<&Value>| {
        for (k, v) in m.and_then(Value::as_object).into_iter().flatten() {
            if let Value::String(s) = v
                && reads_free_t(s)
            {
                out.push((format!("{place}[\"{k}\"]"), k.clone(), s.clone()));
            }
        }
    };
    fields("base".into(), root.get("base"));
    fields("modifiers".into(), root.get("modifiers"));
    for (name, p) in root
        .get("poses")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        fields(format!("poses.{name}"), Some(p));
    }
    for (i, s) in root
        .get("shots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let id = s
            .get("id")
            .and_then(Value::as_str)
            .map_or(i.to_string(), str::to_string);
        fields(format!("shots.{id}.set"), s.get("set"));
    }
    for (i, s) in root
        .get("shots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let id = s
            .get("id")
            .and_then(Value::as_str)
            .map_or(i.to_string(), str::to_string);
        if let Some(Value::String(k)) = s.get("move").and_then(|m| m.get("k"))
            && reads_free_t(k)
        {
            out.push((format!("shots.{id}.move.k"), "*".into(), k.clone()));
        }
    }
    for (k, v) in root
        .get("defs")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let Value::String(s) = v
            && reads_free_t(s)
        {
            out.push((format!("defs.{k}"), "*".into(), s.clone()));
        }
    }
    out
}

/// After a shift, compare frames: those after the shift point should be the old frames,
/// later, and those before it unchanged. Say plainly why anything is not.
fn shift_report(old: &Film, new: &Film, root: &Value, t0: f64, by: f64) -> Vec<String> {
    let (pa, pb) = (params_of(old), params_of(new));
    let anchors = lenient();
    let mut out = Vec::new();
    let want = |x: f64| if x >= t0 - 1e-9 { x + by } else { x };
    if let (Ok((ca, aa)), Ok((cb, ab))) = (timings(old, &pa, &anchors), timings(new, &pb, &anchors))
    {
        let raw_cues = root.get("cues").and_then(Value::as_array);
        for (i, (x, y)) in ca.iter().zip(&cb).enumerate() {
            if (want(*x) - y).abs() > 1e-6 {
                let at = raw_str(raw_cues.and_then(|c| c.get(i)).and_then(|c| c.get("at")));
                out.push(format!(
                    "cues[{i}] did not follow: {}→{} (at {at})",
                    num(*x),
                    num(*y)
                ));
            }
        }
        for (i, (x, y)) in aa.iter().zip(&ab).enumerate() {
            if (want(x.0) - y.0).abs() > 1e-6 {
                out.push(format!(
                    "script.actions[{i}] did not follow: {}→{}",
                    num(x.0),
                    num(y.0)
                ));
            }
        }
    }
    // Per field: (smallest, largest) difference after the shift point; first and last
    // time it differs before it.
    let mut after: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    let mut before: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    for f in 0..=new.frame_count() {
        let t = f as f64 / FPS;
        let (src, late) = if t >= t0 + by.max(0.0) - 1e-9 {
            (t - by, true)
        } else if t < t0 + by.min(0.0) {
            (t, false)
        } else {
            continue;
        };
        if src < 0.0 || src > old.duration {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            state_at(old, src, &pa, &anchors),
            state_at(new, t, &pb, &anchors),
        ) else {
            continue;
        };
        let mut note = |p: &'static str, d: f64| {
            if late {
                let e = after.entry(p).or_insert((d, d));
                e.0 = e.0.min(d);
                e.1 = e.1.max(d);
            } else {
                let e = before.entry(p).or_insert((t, t));
                e.1 = t;
            }
        };
        for p in SCALARS {
            let (x, y) = (a.get(p), b.get(p));
            if (x - y).abs() > 1e-6 * x.abs().max(1.0) {
                note(p, y - x);
            }
        }
        let shown = |fr: &crate::eval::Frame| -> Vec<String> {
            fr.titles
                .iter()
                .map(|x| format!("{} {}", x.text, num(x.opacity)))
                .collect()
        };
        if shown(&a) != shown(&b) {
            note("titles", 0.0);
        }
    }
    let field_of = |p: &str| -> String {
        match p.rsplit_once('.') {
            Some((v, "x" | "y")) if VECTORS.contains(&v) => v.to_string(),
            _ => p.to_string(),
        }
    };
    // A shot's own expressions matter only if the shot runs past the shift point.
    let early: Vec<String> = new
        .shots
        .iter()
        .filter(|s| s.end <= t0 + by.max(0.0) + 1e-9)
        .map(|s| format!("shots.{}.", s.id))
        .collect();
    let readers: Vec<_> = t_readers(root)
        .into_iter()
        .filter(|(at, _, _)| !early.iter().any(|e| at.starts_with(e.as_str())))
        .collect();
    let mut clock = Vec::new();
    let mut film_time: Vec<String> = Vec::new();
    let mut derived = Vec::new();
    for (p, (lo, hi)) in &after {
        if (lo - by).abs() < 1e-6 && (hi - by).abs() < 1e-6 {
            clock.push(*p);
            continue;
        }
        let f = field_of(p);
        let src: Vec<String> = readers
            .iter()
            .filter(|(_, rf, _)| *rf == f || rf == "*")
            .map(|(at, _, e)| format!("{at} `{e}`"))
            .collect();
        if src.is_empty() {
            derived.push(*p);
        } else {
            let line = format!("{p}: {}", src.join(", "));
            if !film_time.contains(&line) {
                film_time.push(line);
            }
        }
    }
    if !clock.is_empty() {
        out.push(format!(
            "{} reads t itself, so it shows film time: {}{} s against the same picture before (its literal times moved)",
            clock.join(", "),
            if by < 0.0 { "" } else { "+" },
            num(by)
        ));
    }
    if !film_time.is_empty() {
        out.push(
            "after the shift point these keep running on film time, because they read t (usually right for slow drift; edit them if a motion must restart):"
                .into(),
        );
        out.extend(film_time.into_iter().map(|l| format!("  {l}")));
    }
    if !derived.is_empty() {
        out.push(format!(
            "  and what is computed from them: {}",
            derived.join(", ")
        ));
    }
    if !before.is_empty() {
        let straddle: Vec<String> = old
            .shots
            .iter()
            .filter(|s| s.start < t0 - 1e-9 && s.end > t0 - 1e-9)
            .filter_map(|s| {
                new.shots
                    .iter()
                    .find(|n| n.id == s.id && (n.end - s.end).abs() > 1e-9)
                    .map(|n| format!("shot {} now ends at {}", n.id, num(n.end)))
            })
            .collect();
        let spans: Vec<String> = before
            .iter()
            .map(|(p, (a, b))| format!("{p} {}–{}", secs(*a), secs(*b)))
            .collect();
        let why = if straddle.is_empty() {
            String::new()
        } else {
            format!(
                " ({}; what reads its end or length moved with it)",
                straddle.join(", ")
            )
        };
        out.push(format!(
            "also changed before {}: {}{why}",
            num(t0),
            spans.join(", ")
        ));
    }
    out
}

/// `shift <film> <t> <seconds>`: everything at or after `t` moves by `seconds`, then it
/// says what did not simply move with it, and why.
fn shift_cmd(args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let [path, t0, by, ..] = args.as_slice() else {
        return Err("usage: shift <film> <t> <seconds> [--dry]".into());
    };
    let t0: f64 = t0.parse().map_err(|_| format!("`{t0}` is not a time"))?;
    let by: f64 = by.parse().map_err(|_| format!("`{by}` is not seconds"))?;
    let loaded = load(path)?;
    let old = need(loaded.film)?;
    let mut root = loaded.doc.root.clone();
    let n = shift_root(&mut root, t0, by);
    let mut doc = Doc { root };
    doc.sort_shots();
    let text = doc.text();
    let new = Film::from_json(&text).map_err(|p| format!("refused, nothing written: {p}"))?;
    let before: Vec<String> = check(&old, None).iter().map(ToString::to_string).collect();
    let after: Vec<String> = check(&new, None).iter().map(ToString::to_string).collect();
    let fresh: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
    if !fresh.is_empty() && !opts.force {
        let mut msg = String::from("refused, nothing written:");
        for p in &fresh {
            write!(msg, "\n{p}").unwrap();
        }
        return Err(msg);
    }
    let mut out = String::new();
    if opts.dry {
        out.push_str("dry run, nothing written\n");
    } else {
        std::fs::write(path, &text).map_err(|e| format!("{path}: {e}"))?;
        writeln!(out, "wrote {}", file_name(path)).unwrap();
    }
    writeln!(out, "  {}", shift_summary(n, &old, &new)).unwrap();
    for l in shift_report(&old, &new, &doc.root, t0, by) {
        writeln!(out, "  {l}").unwrap();
    }
    if after.is_empty() {
        out.push_str("check: ok");
        if !opts.dry {
            remember_clean(path, &text);
        }
    } else {
        write!(out, "check: {} problem(s)", after.len()).unwrap();
        for p in after.iter().take(5) {
            write!(out, "\n  {p}").unwrap();
        }
    }
    say(out);
    Ok(if fresh.is_empty() { 0 } else { 1 })
}
