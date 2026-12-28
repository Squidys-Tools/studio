//! `film`: read, check and edit a film from the command line. Every command prints a
//! few compact lines; every write is checked first and refused if it adds a problem.

use crate::adjust::adjust;
use crate::doc::{Doc, Step, compact, display_in};
use crate::eval::{Anchors, check, cues, script_at, state_at, timings};
use crate::eval::{ScriptState, TitleState};
use crate::model::{FPS, Film, Param, Problem, SCALARS, VECTORS, suggest};
use crate::undo::undo_ops;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
usage: film <command> <film.json> ...   (`film help` prints the whole guide)
read:
  show <film> [path...]        outline, or parts as JSON: poses.hero, shots.found, cues.3,
                               cues[track=ticks], script.actions[do=pointer]
  timeline <film>              shots, script actions and cues with resolved times
  look <film> <t>[,<t>...] [field-prefix...]   frame state at times
  check <film>                 every problem, one per line; `ok` if none, then what changed on
                               screen since the last clean check
  diff <a> <b>                 what differs between two films, as frames and cues
edit:
  apply <film> <ops> [--dry] [--force]   ops as JSON inline, @file, or - for stdin:
      {\"set\":path,\"value\":v} {\"add\":path,\"value\":v} {\"rm\":path} {\"shift\":t,\"by\":s}
      a path can pick items by what they are: cues[track=ticks,gain=0.9],
      script.actions[do=pointer,at=20..21]
  shift <film> <t> <seconds> [--dry]     move everything at or after t later (earlier if negative)
  adjust <film> <t> <field>=<value>... [--dry]   make the frame at t read so, by changing the
                               pose, shot, param or base value behind each field
tools:
  fmt <film>                   rewrite the file in the standard layout
  dump <film> [all|<t>,...]    the resolved film as JSON: params, shots, actions, cues, frames";

/// The whole guide, for `film help`.
const GUIDE: &str = include_str!("../../../docs/film-cli.md");

const COMMANDS: [&str; 11] = [
    "show", "timeline", "look", "check", "diff", "apply", "shift", "adjust", "fmt", "dump", "help",
];

const OPS_HELP: &str = "ops: {\"set\":path,\"value\":v} {\"add\":path,\"value\":v} {\"rm\":path} {\"shift\":t,\"by\":s}";

fn say(s: impl AsRef<str>) {
    println!("{}", s.as_ref().trim_end_matches('\n'));
}

/// What a command prints, built up line by line as `say` would print it, so the command
/// API can return the same text the command line prints.
#[derive(Default)]
struct Out(String);

impl Out {
    fn say(&mut self, s: impl AsRef<str>) {
        self.0.push_str(s.as_ref().trim_end_matches('\n'));
        self.0.push('\n');
    }
}

/// A command that could not run: the message `film` prints for it, and the problems
/// behind it when there are some (a write refused because it would add them).
#[derive(Clone, Debug)]
pub struct Failure {
    pub msg: String,
    pub problems: Vec<Problem>,
}

impl From<String> for Failure {
    fn from(msg: String) -> Failure {
        Failure {
            msg,
            problems: Vec::new(),
        }
    }
}

impl From<&str> for Failure {
    fn from(msg: &str) -> Failure {
        msg.to_string().into()
    }
}

impl From<Failure> for String {
    fn from(f: Failure) -> String {
        f.msg
    }
}

pub fn run(args: &[String]) -> i32 {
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
        "shift" => shift_cmd(rest),
        "adjust" => adjust_cmd(rest),
        "fmt" => fmt_cmd(rest),
        "dump" => dump_cmd(rest),
        "help" | "--help" | "-h" => {
            say(GUIDE);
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

/// A film file as read: its text, its JSON, and the film, or why it does not load.
pub struct Loaded {
    pub text: String,
    pub doc: Doc,
    pub film: Result<Film, Problem>,
}

pub fn load(path: &str) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let doc = Doc::parse(&text)?;
    let film = Film::from_json(&text);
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

/// The film, or why it does not load.
pub fn need(film: &Result<Film, Problem>) -> Result<&Film, String> {
    film.as_ref()
        .map_err(|e| format!("the film does not load: {e}"))
}

// ---------------------------------------------------------------- reading

/// The value at a path. A path that names nothing says what is there instead.
fn lookup(doc: &Doc, p: &str) -> Result<Value, String> {
    let found = doc.resolve(p).and_then(|steps| match doc.get(&steps) {
        Some(v) => Ok(v.clone()),
        None => {
            let parent = &steps[..steps.len().saturating_sub(1)];
            let above = doc.get(parent);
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
                format!("`{}`", display_in(doc, parent))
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
            Err(format!("{}: nothing there{has}", display_in(doc, &steps)))
        }
    });
    found.map_err(|e| format!("{e}{}", place_hint(doc, p)))
}

fn show(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let loaded = load(path)?;
    print!("{}", show_film(&loaded, rest)?.text);
    Ok(0)
}

/// What `film show` prints, and the values at the paths it was given.
pub struct Shown {
    pub text: String,
    /// Each path with its value; a filter gives one per item it picks. `None` for the
    /// outline.
    pub values: Option<Vec<(String, Value)>>,
}

/// `film show`: the outline, or the values at `paths`.
pub fn show_film(loaded: &Loaded, rest: &[String]) -> Result<Shown, Failure> {
    let mut o = Out::default();
    if !rest.is_empty() {
        // One plain path prints as the file writes it; several, or a filter, one per line.
        let mut items = Vec::new();
        let mut labelled = rest.len() > 1;
        for p in rest {
            match expand_filter(&loaded.doc, p)? {
                Some(paths) => {
                    labelled = true;
                    for q in paths.into_iter().rev() {
                        let v = lookup(&loaded.doc, &q)?;
                        items.push((q, v));
                    }
                }
                None => items.push((p.clone(), lookup(&loaded.doc, p)?)),
            }
        }
        for (p, v) in &items {
            if labelled {
                o.say(format!("{p}: {}", compact(v)));
            } else if v.is_object() {
                let mut doc = Doc { root: v.clone() };
                doc.sort_shots();
                o.say(doc.text());
            } else {
                o.say(compact(v));
            }
        }
        return Ok(Shown {
            text: o.0,
            values: Some(items),
        });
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
    o.say(out);
    Ok(Shown {
        text: o.0,
        values: None,
    })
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
    print!("{}", timeline_of(&loaded)?.text);
    Ok(0)
}

/// A shot's resolved span.
pub struct ShotSpan {
    pub id: String,
    pub start: f64,
    pub end: f64,
}

/// A script action at its resolved times; `index` is its place in `script.actions`.
pub struct ActionSpan {
    pub index: usize,
    pub kind: String,
    pub id: Option<String>,
    pub at: f64,
    pub end: f64,
}

/// A cue of the film at its resolved time; `index` is its place in `cues`.
pub struct CueTime {
    pub index: usize,
    pub at: f64,
    pub track: String,
    pub note: Option<String>,
    pub gain: Option<f64>,
}

/// What `film timeline` prints, and the resolved times it prints.
pub struct Timeline {
    pub text: String,
    pub shots: Vec<ShotSpan>,
    pub actions: Vec<ActionSpan>,
    pub cues: Vec<CueTime>,
}

/// `film timeline`: shots, script actions and cues with resolved times.
pub fn timeline_of(loaded: &Loaded) -> Result<Timeline, Failure> {
    let film = need(&loaded.film)?;
    let params = params_of(film);
    let anchors = lenient();
    let (cue_times, action_times) = timings(film, &params, &anchors).map_err(|p| p.to_string())?;
    let data = Timeline {
        text: String::new(),
        shots: film
            .shots
            .iter()
            .map(|s| ShotSpan {
                id: s.id.clone(),
                start: s.start,
                end: s.end,
            })
            .collect(),
        actions: action_times
            .iter()
            .enumerate()
            .map(|(i, (at, end))| ActionSpan {
                index: i,
                kind: raw_str(
                    loaded
                        .doc
                        .root
                        .get("script")
                        .and_then(|s| s.get("actions"))
                        .and_then(|a| a.get(i))
                        .and_then(|a| a.get("do")),
                ),
                id: film.actions[i].id.clone(),
                at: *at,
                end: *end,
            })
            .collect(),
        cues: film
            .cues
            .iter()
            .zip(&cue_times)
            .enumerate()
            .map(|(i, (c, at))| CueTime {
                index: i,
                at: *at,
                track: c.track.clone(),
                note: c.note.clone(),
                gain: c.gain,
            })
            .collect(),
    };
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
        if !shot.lifts.is_empty() {
            let names: Vec<&str> = shot.lifts.iter().map(|l| l.anchor.as_str()).collect();
            write!(extra, " lifts {}", names.join(" ")).unwrap();
        }
        if shot.rain.is_some() {
            extra.push_str(" rain");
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
    let mut o = Out::default();
    o.say(out);
    Ok(Timeline { text: o.0, ..data })
}

fn look(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let (times, prefixes) = rest
        .split_first()
        .ok_or("usage: look <film> <t>[,<t>...] [field-prefix...]")?;
    check_prefixes(prefixes)?;
    let loaded = load(path)?;
    print!("{}", look_at(&loaded, times, prefixes)?.text);
    Ok(0)
}

/// The frame state `film look` prints for one time: the fields the prefixes pick, the
/// titles if they pick titles, and the script state if they name it.
pub struct Looked {
    pub t: f64,
    pub shot: String,
    pub values: BTreeMap<String, f64>,
    pub titles: Vec<TitleState>,
    pub script: Option<ScriptState>,
}

/// What `film look` prints, and the frames it prints.
pub struct Look {
    pub text: String,
    pub frames: Vec<Looked>,
}

/// Field prefixes `look` takes: a field, `titles` or `script`.
pub fn check_prefixes(prefixes: &[String]) -> Result<(), String> {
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
    Ok(())
}

/// `film look`: the frame state at each of the comma-separated `times`, limited to the
/// fields the prefixes pick.
pub fn look_at(loaded: &Loaded, times: &str, prefixes: &[String]) -> Result<Look, Failure> {
    check_prefixes(prefixes)?;
    let film = need(&loaded.film)?;
    let params = params_of(film);
    let anchors = lenient();
    let want = |name: &str| prefixes.is_empty() || prefixes.iter().any(|p| name.starts_with(p));
    let mut out = String::new();
    let mut frames = Vec::new();
    for t in times.split(',') {
        let t: f64 = t
            .trim()
            .parse()
            .map_err(|_| format!("`{t}` is not a time in seconds"))?;
        let frame = state_at(film, t, &params, &anchors).map_err(|p| p.to_string())?;
        let mut values = BTreeMap::new();
        write!(out, "t={} shot={}", num(frame.t), frame.shot).unwrap();
        for path in SCALARS {
            let (vector, axis) = match path.rsplit_once('.') {
                Some((v, a)) if VECTORS.contains(&v) => (Some(v), a),
                _ => (None, ""),
            };
            match vector {
                Some(v) if axis == "x" && want(v) => {
                    let y = format!("{v}.y");
                    write!(
                        out,
                        " {v}=[{}, {}]",
                        num(frame.get(path)),
                        num(frame.get(&y))
                    )
                    .unwrap();
                    values.insert(path.to_string(), frame.get(path));
                    values.insert(y.clone(), frame.get(&y));
                }
                Some(_) => {}
                None if want(path) => {
                    write!(out, " {path}={}", num(frame.get(path))).unwrap();
                    values.insert(path.to_string(), frame.get(path));
                }
                None => {}
            }
        }
        let mut titles = Vec::new();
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
            titles = frame.titles.clone();
        }
        let mut script = None;
        if prefixes.iter().any(|p| "script".starts_with(p.as_str())) {
            let s = script_at(film, frame.t, &params, &anchors).map_err(|p| p.to_string())?;
            if let Some([x, y]) = s.pointer {
                write!(out, " pointer=[{}, {}]", num(x), num(y)).unwrap();
            }
            for (target, text) in &s.typed {
                write!(out, " typed {target}=\"{text}\"").unwrap();
            }
            if !s.fired.is_empty() {
                write!(out, " fired: {}", s.fired.join(", ")).unwrap();
            }
            script = Some(s);
        }
        out.push('\n');
        frames.push(Looked {
            t: frame.t,
            shot: frame.shot.clone(),
            values,
            titles,
            script,
        });
    }
    let mut o = Out::default();
    o.say(out);
    Ok(Look { text: o.0, frames })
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
    let checked = check_film(path, &loaded);
    print!("{}", checked.text);
    Ok(if checked.ok { 0 } else { 1 })
}

/// What `film check` prints, and the problems it found.
pub struct Checked {
    pub text: String,
    pub ok: bool,
    pub problems: Vec<Problem>,
}

/// `film check`: every problem, or `ok` and what changed on screen since the last clean
/// check. A clean check is remembered beside the film (see `last_clean`).
pub fn check_film(path: &str, loaded: &Loaded) -> Checked {
    let mut o = Out::default();
    let film = match &loaded.film {
        Ok(f) => f,
        Err(e) => {
            o.say(e.to_string());
            return Checked {
                text: o.0,
                ok: false,
                problems: vec![e.clone()],
            };
        }
    };
    let problems = check(film, None);
    if !problems.is_empty() {
        for p in &problems {
            o.say(p.to_string());
        }
        return Checked {
            text: o.0,
            ok: false,
            problems,
        };
    }
    o.say("ok");
    let before = std::fs::read_to_string(last_clean(path)).ok();
    if let Some(before) = before.filter(|b| *b != loaded.text)
        && let Ok(old) = Film::from_json(&before)
        && let Ok(old_doc) = Doc::parse(&before)
    {
        o.say("since the last clean check:");
        match effect((&old, &old_doc.root), (film, &loaded.doc.root), 10) {
            Ok(lines) if lines.is_empty() => o.say("  no on-screen change"),
            Ok(lines) => lines.iter().for_each(|l| o.say(format!("  {l}"))),
            Err(e) => o.say(format!("  (cannot compare: {e})")),
        }
    }
    remember_clean(path, &loaded.text);
    Checked {
        text: o.0,
        ok: true,
        problems: Vec::new(),
    }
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
    let film = need(&loaded.film)?;
    let params = params_of(film);
    let anchors = lenient();
    let (_, action_times) = timings(film, &params, &anchors).map_err(|p| p.to_string())?;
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
                    |f| json!({ "t": f.t, "shot": f.shot, "values": f.values, "titles": f.titles, "lifts": f.lifts, "rain": f.rain }),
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
    let (la, lb) = (load(a)?, load(b)?);
    let diffed = diff_films(&la, &lb)?;
    print!("{}", diffed.text);
    Ok(if diffed.same { 0 } else { 1 })
}

/// What `film diff` prints.
pub struct Diffed {
    pub text: String,
    pub same: bool,
}

/// `film diff`: what differs between two films, as a viewer would see it.
pub fn diff_films(la: &Loaded, lb: &Loaded) -> Result<Diffed, Failure> {
    let fa = need(&la.film)?;
    let fb = need(&lb.film)?;
    let lines = effect((fa, &la.doc.root), (fb, &lb.doc.root), usize::MAX)?;
    let mut o = Out::default();
    if lines.is_empty() {
        o.say("same");
        return Ok(Diffed {
            text: o.0,
            same: true,
        });
    }
    for l in lines {
        o.say(l);
    }
    Ok(Diffed {
        text: o.0,
        same: false,
    })
}

// ---------------------------------------------------------------- effect

/// What changes between two films, as a viewer would see it: params, shot timing,
/// every frame state field, titles, cues and the script. At most `limit` lines.
fn effect(
    (a, ra): (&Film, &Value),
    (b, rb): (&Film, &Value),
    limit: usize,
) -> Result<Vec<String>, String> {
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
    // Each title that looks different, and over which span.
    let mut title_spans: Vec<(String, f64, f64)> = Vec::new();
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
            for x in tb.iter().chain(&ta) {
                if ta.contains(x) && tb.contains(x) {
                    continue;
                }
                let name = x.rsplitn(3, ' ').last().unwrap_or("").to_string();
                match title_spans.iter_mut().find(|e| e.0 == name) {
                    Some(e) => e.2 = t,
                    None => title_spans.push((name, t, t)),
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
    // Fields that change over the same span share a line, each with its largest change:
    // `23–25.17 changed by up to: camera.distance -38.4, ...`.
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
        out.push(format!(
            "{} changed by up to: {}",
            span_text(*x, *y),
            items.join(", ")
        ));
    }
    if more > 0 {
        out.push(format!("... and {more} more spans (film diff for all)"));
    }
    if !title_spans.is_empty() {
        let items: Vec<String> = title_spans
            .iter()
            .map(|(name, x, y)| format!("{name} {}", span_text(*x, *y)))
            .collect();
        out.push(format!("titles: {}", items.join(", ")));
    }
    out.extend(script_changes((a, ra), (b, rb))?);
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
        // Cues of one sound moved by one amount share an entry: old times → new times.
        let mut runs: Vec<(String, f64, Vec<f64>)> = Vec::new();
        for (s, t, d) in moved {
            let k = if s.starts_with("keys") {
                "keys (from typing)".to_string()
            } else {
                s
            };
            match runs.iter_mut().find(|r| r.0 == k && (r.1 - d).abs() < 1e-9) {
                Some(r) => r.2.push(t),
                None => runs.push((k, d, vec![t])),
            }
        }
        let items: Vec<String> = runs
            .into_iter()
            .map(|(k, d, ts)| {
                let to = ts.iter().map(|t| t + d).collect();
                format!("{k} {} → {}", times_text(ts), times_text(to))
            })
            .collect();
        out.push(format!("cues moved: {}", items.join("; ")));
    }
    if !gone.is_empty() {
        out.push(format!("cues removed: {}", grouped(plain(&gone))));
    }
    Ok(out)
}

/// One script action as the report names it.
struct Act {
    kind: String,
    id: Option<String>,
    keys: Vec<(String, String)>,
    at: f64,
    end: f64,
}

impl Act {
    fn when(&self) -> String {
        if self.end > self.at + 1e-9 {
            format!("{}–{}", num(self.at), num(self.end))
        } else {
            num(self.at)
        }
    }

    /// `type harbor`, `click @card`: its kind and what tells it apart.
    fn name(&self) -> String {
        let tell = self.id.clone().or_else(|| {
            ["target", "key", "hash", "url"]
                .iter()
                .find_map(|k| self.keys.iter().find(|(x, _)| x == k))
                .map(|(_, v)| v.trim_matches('"').to_string())
        });
        match tell {
            Some(t) => format!("{} {t}", self.kind),
            None => self.kind.clone(),
        }
    }

    fn keys_text(&self) -> String {
        self.keys.iter().map(|(k, v)| format!(" {k}={v}")).collect()
    }
}

fn acts(film: &Film, raw: &Value) -> Result<Vec<Act>, String> {
    let (_, times) = timings(film, &params_of(film), &lenient()).map_err(|p| p.to_string())?;
    let raw = raw
        .get("script")
        .and_then(|s| s.get("actions"))
        .and_then(Value::as_array);
    Ok(times
        .iter()
        .enumerate()
        .map(|(i, (at, end))| {
            let item = raw.and_then(|x| x.get(i));
            let keys = item
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(k, _)| !matches!(k.as_str(), "at" | "id" | "do"))
                .map(|(k, v)| (k.clone(), compact(v)))
                .collect();
            Act {
                kind: raw_str(item.and_then(|x| x.get("do"))),
                id: item
                    .and_then(|x| x.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                keys,
                at: *at,
                end: *end,
            }
        })
        .collect())
}

/// Script actions that differ, action by action: when each happens and what it does.
fn script_changes(
    (a, ra): (&Film, &Value),
    (b, rb): (&Film, &Value),
) -> Result<Vec<String>, String> {
    let (mut xa, mut xb) = (acts(a, ra)?, acts(b, rb)?);
    xa.sort_by(|x, y| x.at.total_cmp(&y.at));
    xb.sort_by(|x, y| x.at.total_cmp(&y.at));
    let same_time = |x: &Act, y: &Act| (x.at - y.at).abs() < 1e-9 && (x.end - y.end).abs() < 1e-9;
    let same_deed = |x: &Act, y: &Act| x.kind == y.kind && x.id == y.id && x.keys == y.keys;
    let mut left: Vec<&Act> = xa.iter().collect();
    let mut new: Vec<&Act> = Vec::new();
    for y in &xb {
        match left.iter().position(|x| same_deed(x, y) && same_time(x, y)) {
            Some(i) => {
                left.remove(i);
            }
            None => new.push(y),
        }
    }
    // Pair what is left: by id, then the same action at another time, then the same kind
    // in time order.
    let by_id = |x: &Act, y: &Act| x.id.is_some() && x.id == y.id;
    let by_kind = |x: &Act, y: &Act| x.kind == y.kind;
    let passes: [&dyn Fn(&Act, &Act) -> bool; 3] = [&by_id, &same_deed, &by_kind];
    let mut pairs: Vec<(&Act, &Act)> = Vec::new();
    for pass in passes {
        new.retain(|y| match left.iter().position(|x| pass(x, y)) {
            Some(i) => {
                pairs.push((left.remove(i), y));
                false
            }
            None => true,
        });
    }
    let mut moved = Vec::new();
    let mut changed = Vec::new();
    for (x, y) in pairs {
        if same_deed(x, y) {
            moved.push(format!("{} {}→{}", y.name(), x.when(), y.when()));
            continue;
        }
        let mut what = vec![if same_time(x, y) {
            y.when()
        } else {
            format!("{}→{}", x.when(), y.when())
        }];
        if x.kind != y.kind {
            what.push(format!("do {}→{}", x.kind, y.kind));
        }
        if x.id != y.id {
            let id = |a: &Act| a.id.clone().unwrap_or_else(|| "none".into());
            what.push(format!("id {}→{}", id(x), id(y)));
        }
        for (k, v) in &y.keys {
            match x.keys.iter().find(|(q, _)| q == k) {
                Some((_, old)) if old == v => {}
                Some((_, old)) => what.push(format!("{k} {old}→{v}")),
                None => what.push(format!("+{k}={v}")),
            }
        }
        for (k, _) in x
            .keys
            .iter()
            .filter(|(k, _)| !y.keys.iter().any(|(q, _)| q == k))
        {
            what.push(format!("-{k}"));
        }
        changed.push(format!("{} {}", y.name(), what.join(", ")));
    }
    let mut out = Vec::new();
    for (label, items) in [
        ("changed", changed),
        ("moved", moved),
        (
            "added",
            new.iter()
                .map(|y| format!("{} {}{}", y.name(), y.when(), y.keys_text()))
                .collect(),
        ),
        (
            "removed",
            left.iter()
                .map(|x| format!("{} {}", x.name(), x.when()))
                .collect(),
        ),
    ] {
        if !items.is_empty() {
            out.push(format!("script {label}: {}", items.join("; ")));
        }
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

/// A list whose items a path can pick by what they are.
#[derive(Clone, Copy, PartialEq)]
enum List {
    Cues,
    Actions,
}

impl List {
    fn path(self) -> &'static str {
        match self {
            List::Cues => "cues",
            List::Actions => "script.actions",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            List::Cues => "cue",
            List::Actions => "action",
        }
    }

    fn keys(self) -> &'static [&'static str] {
        match self {
            List::Cues => &["at", "track", "gain", "note"],
            List::Actions => &[
                "at", "end", "do", "id", "to", "duration", "target", "text", "cps", "key", "url",
                "title", "by", "hash",
            ],
        }
    }
}

/// `cues[track=ticks,gain=0.9].gain` or `script.actions[do=pointer,at=20..21].to`: the
/// list, the filter and the rest of the path. `None` for a plain path.
fn split_filter(path: &str) -> Option<(List, &str, &str)> {
    for list in [List::Cues, List::Actions] {
        let Some(inner) = path
            .strip_prefix(list.path())
            .and_then(|r| r.strip_prefix('['))
        else {
            continue;
        };
        let mut depth = 0;
        for (i, c) in inner.char_indices() {
            match c {
                '[' => depth += 1,
                ']' if depth == 0 => {
                    let filter = &inner[..i];
                    return filter
                        .contains('=')
                        .then_some((list, filter, &inner[i + 1..]));
                }
                ']' => depth -= 1,
                _ => {}
            }
        }
    }
    None
}

/// Split at the commas outside brackets: `do=pointer,to=[320,380]`.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut from) = (0, 0);
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out
}

/// Whether a value as written is what a filter gives: numbers within 1e-6, strings
/// ignoring spaces, lists item by item.
fn same_value(have: &Value, want: &Value) -> bool {
    match (have, want) {
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-6,
            _ => false,
        },
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_value(x, y))
        }
        (Value::String(a), Value::String(b)) => a.replace(' ', "") == b.replace(' ', ""),
        (Value::String(a), b) => a.replace(' ', "") == compact(b).replace(' ', ""),
        _ => have == want,
    }
}

/// The indexes of the items a filter picks. `at` (and an action's `end`) compare resolved
/// times, and `A..B` is a range; other keys compare the value as written.
fn match_items(doc: &Doc, list: List, filter: &str) -> Result<Vec<usize>, String> {
    let film = Film::from_json(&doc.text()).map_err(|p| format!("the film does not load: {p}"))?;
    let (cue_times, action_times) =
        timings(&film, &params_of(&film), &lenient()).map_err(|p| p.to_string())?;
    let raw = match list {
        List::Cues => doc.root.get("cues"),
        List::Actions => doc.root.get("script").and_then(|s| s.get("actions")),
    }
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default();
    let time = |i: usize, k: &str| match (list, k) {
        (List::Cues, _) => cue_times[i],
        (List::Actions, "end") => action_times[i].1,
        (List::Actions, _) => action_times[i].0,
    };
    let count = match list {
        List::Cues => cue_times.len(),
        List::Actions => action_times.len(),
    };
    let mut tests = Vec::new();
    for kv in split_top(filter) {
        let kv = kv.trim();
        if kv.is_empty() {
            continue;
        }
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("`{kv}` is not key=value"))?;
        let (k, v) = (k.trim(), v.trim());
        if !list.keys().contains(&k) {
            return Err(format!(
                "{}s can be picked by {}{}",
                list.noun(),
                list.keys().join(", "),
                suggest(k, list.keys().iter().copied())
            ));
        }
        tests.push((k, v));
    }
    let timed = |k: &str| k == "at" || (k == "end" && list == List::Actions);
    let pass = |i: usize, k: &str, v: &str| -> bool {
        if timed(k) {
            let t = time(i, k);
            return match v.split_once("..") {
                Some((a, b)) => match (a.parse::<f64>(), b.parse::<f64>()) {
                    (Ok(a), Ok(b)) => t >= a - 1e-6 && t <= b + 1e-6,
                    _ => false,
                },
                None => v.parse().is_ok_and(|x: f64| (x - t).abs() < 1e-6),
            };
        }
        let want = serde_json::from_str::<Value>(v).unwrap_or_else(|_| Value::String(v.into()));
        raw[i].get(k).is_some_and(|have| same_value(have, &want))
    };
    let n = raw.len().min(count);
    let picked: Vec<usize> = (0..n)
        .filter(|&i| tests.iter().all(|(k, v)| pass(i, k, v)))
        .collect();
    if picked.is_empty() {
        // Say where the ones that match all but the time are.
        let near: Vec<f64> = (0..n)
            .filter(|&i| tests.iter().all(|(k, v)| timed(k) || pass(i, k, v)))
            .map(|i| time(i, "at"))
            .collect();
        let hint = if tests.iter().any(|(k, _)| timed(k)) && !near.is_empty() {
            format!(
                "; but for the time it would pick those at {}",
                times_text(near)
            )
        } else {
            String::new()
        };
        return Err(format!(
            "no {} matches `{filter}`{hint} (`film timeline` lists them all)",
            list.noun()
        ));
    }
    Ok(picked)
}

/// The paths a filtered path names, highest index first so removals do not move the ones
/// still to come. `None` for a plain path.
fn expand_filter(doc: &Doc, path: &str) -> Result<Option<Vec<String>>, String> {
    let Some((list, filter, rest)) = split_filter(path) else {
        return Ok(None);
    };
    let mut picked = match_items(doc, list, filter)?;
    picked.reverse();
    Ok(Some(
        picked
            .into_iter()
            .map(|i| format!("{}.{i}{rest}", list.path()))
            .collect(),
    ))
}

/// Keys whose string values are names or text, not expressions.
const NAME_KEYS: &[&str] = &[
    "id", "name", "pose", "from", "extends", "label", "unit", "track", "note", "text", "style",
    "do", "target", "key", "url", "title", "hash",
];

/// A path step after `at`: `.key`, or `["camera.distance"]` for a flat field key.
fn join(at: &str, key: &str) -> String {
    if key.contains('.') {
        format!("{at}[\"{key}\"]")
    } else if at.is_empty() {
        key.to_string()
    } else {
        format!("{at}.{key}")
    }
}

/// Every expression inside an added value, as `path = expr`.
fn expressions_in(v: &Value, at: &str, parent: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let name = NAME_KEYS.contains(&k.as_str()) || (k == "to" && parent == "move");
                if !(name && x.is_string()) {
                    expressions_in(x, &join(at, k), k, out);
                }
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                expressions_in(x, &format!("{at}[{i}]"), parent, out);
            }
        }
        Value::String(s) => out.push(format!("{at} = {s}")),
        _ => {}
    }
}

/// What a run of edits did beyond what shows on screen.
#[derive(Default)]
struct Applied {
    /// What each shift moved.
    notes: Vec<String>,
    /// Expressions written, and what each replaced: `path = expr (was old)`.
    exprs: Vec<String>,
}

/// Apply edits in order, each seeing the ones before it.
fn apply_edits(doc: &mut Doc, edits: &[Edit]) -> Result<Applied, String> {
    let mut done = Applied::default();
    for (n, edit) in edits.iter().enumerate() {
        let fail = |e: String| {
            if edits.len() == 1 {
                e
            } else {
                format!("edit {} ({}): {e}", n + 1, edit.describe())
            }
        };
        match edit {
            Edit::Set(p, v) => {
                let picked = expand_filter(doc, p).map_err(fail)?;
                let many = picked.as_ref().map_or(1, Vec::len);
                let mut olds = Vec::new();
                for q in picked.unwrap_or_else(|| vec![p.clone()]) {
                    let steps = doc.resolve(&q).map_err(fail)?;
                    let shown = display_in(doc, &steps);
                    let old = doc.set(&steps, v.clone()).map_err(fail)?;
                    olds.push((shown, old));
                }
                // A number shows on screen; an expression may not change what is there.
                let wordy = |x: &Option<Value>| x.as_ref().is_some_and(Value::is_string);
                if v.is_string() || olds.iter().any(|(_, o)| wordy(o)) {
                    let new = raw_str(Some(v));
                    let differ: Vec<_> =
                        olds.iter().filter(|(_, o)| o.as_ref() != Some(v)).collect();
                    if many > 1 && !differ.is_empty() {
                        done.exprs
                            .push(format!("{p} = {new} ({} of {many})", differ.len()));
                    } else {
                        for (shown, old) in differ {
                            let was = match old {
                                Some(o) => format!(" (was {})", raw_str(Some(o))),
                                None => " (new)".into(),
                            };
                            done.exprs.push(format!("{shown} = {new}{was}"));
                        }
                    }
                }
            }
            Edit::Add(p, v) => {
                let steps = match expand_filter(doc, p).map_err(fail)? {
                    Some(paths) if paths.len() == 1 => doc.resolve(&paths[0]).map_err(fail)?,
                    Some(paths) => {
                        return Err(fail(format!(
                            "`{p}` picks {} items; add appends to a list, or inserts before the one item a path names",
                            paths.len()
                        )));
                    }
                    None => doc.resolve(p).map_err(fail)?,
                };
                let item = match steps.last() {
                    Some(Step::Index(_)) => steps.clone(),
                    _ => {
                        let len = doc
                            .get(&steps)
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len);
                        let mut s = steps.clone();
                        s.push(Step::Index(len));
                        s
                    }
                };
                doc.insert(&steps, v.clone()).map_err(fail)?;
                let parent = match steps.last() {
                    Some(Step::Key(k)) => k.as_str(),
                    _ => "",
                };
                expressions_in(v, &display_in(doc, &item), parent, &mut done.exprs);
            }
            Edit::Rm(p) => {
                let picked = expand_filter(doc, p).map_err(fail)?;
                for q in picked.unwrap_or_else(|| vec![p.clone()]) {
                    let steps = doc.resolve(&q).map_err(fail)?;
                    doc.remove(&steps).map_err(fail)?;
                }
            }
            Edit::Shift(t0, by) => {
                let moved = shift_root(&mut doc.root, *t0, *by);
                done.notes.extend(moved.lines(*t0, *by));
            }
        }
        doc.sort_shots();
    }
    Ok(done)
}

struct WriteOpts {
    dry: bool,
    force: bool,
}

/// `--dry` and `--force` anywhere; a bare `--` is dropped, so `-- -0.5` reads as a number.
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
            "--" => false,
            _ => true,
        })
        .cloned()
        .collect();
    (rest, opts)
}

/// What reports have already said about a film, kept beside its last clean copy, so a note
/// that holds for the whole film is said once.
fn said_path(path: &str) -> PathBuf {
    last_clean(path).with_extension("said")
}

/// What `film apply` and `film shift` print, whether the file was written, and the
/// problems the film has after the edits (`new` are those it did not have before).
pub struct Committed {
    pub text: String,
    pub written: bool,
    pub problems: Vec<Problem>,
    pub new: Vec<Problem>,
    /// Ops that take the film back to what it was.
    pub undo: Vec<Value>,
}

/// What a write's report says beyond what was written.
#[derive(Clone, Copy)]
enum Tell {
    /// What changed on screen, found by playing both films through.
    Effect,
    /// What a lone shift left behind.
    Shift(f64, f64),
    Nothing,
}

/// Apply, load, check against the film as it was, and write only if nothing new broke.
fn commit(
    path: &str,
    loaded: &Loaded,
    edits: &[Edit],
    opts: &WriteOpts,
) -> Result<Committed, Failure> {
    let mut doc = Doc {
        root: loaded.doc.root.clone(),
    };
    let applied =
        apply_edits(&mut doc, edits).map_err(|e| format!("refused, nothing written: {e}"))?;
    let tell = match edits {
        [Edit::Shift(t0, by)] => Tell::Shift(*t0, *by),
        _ => Tell::Effect,
    };
    write_doc(path, loaded, doc, &applied, tell, opts)
}

/// Check a changed document against the film as it was, and write it if nothing new broke.
fn write_doc(
    path: &str,
    loaded: &Loaded,
    doc: Doc,
    applied: &Applied,
    tell: Tell,
    opts: &WriteOpts,
) -> Result<Committed, Failure> {
    let text = doc.text();
    let (after_film, after_problems) = match Film::from_json(&text) {
        Ok(f) => {
            let problems = check(&f, None);
            (Some(f), problems)
        }
        Err(p) => (None, vec![p]),
    };
    let after: Vec<String> = after_problems.iter().map(ToString::to_string).collect();
    // Which of them are new only matters when there are some.
    let before: Vec<String> = match &loaded.film {
        _ if after.is_empty() => Vec::new(),
        Ok(f) => check(f, None).iter().map(ToString::to_string).collect(),
        Err(e) => vec![e.to_string()],
    };
    let new_problems: Vec<Problem> = after_problems
        .iter()
        .filter(|p| !before.contains(&p.to_string()))
        .cloned()
        .collect();
    let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
    if !new.is_empty() && !opts.force {
        let mut msg = String::from("refused, nothing written:");
        for p in &new {
            write!(msg, "\n{p}").unwrap();
        }
        return Err(Failure {
            msg,
            problems: new_problems,
        });
    }
    let mut out = String::new();
    let mut written = false;
    if text == loaded.text {
        out.push_str("no change to the file\n");
    } else if opts.dry {
        out.push_str("dry run, nothing written\n");
    } else {
        std::fs::write(path, &text).map_err(|e| format!("{path}: {e}"))?;
        written = true;
        writeln!(out, "wrote {}", file_name(path)).unwrap();
    }
    for n in &applied.notes {
        writeln!(out, "  {n}").unwrap();
    }
    const SHOWN: usize = 8;
    for e in applied.exprs.iter().take(SHOWN) {
        writeln!(out, "  written: {e}").unwrap();
    }
    if applied.exprs.len() > SHOWN {
        writeln!(
            out,
            "  ... and {} more expressions written",
            applied.exprs.len() - SHOWN
        )
        .unwrap();
    }
    match (&loaded.film, &after_film, tell) {
        // A lone shift says what did not simply move with it; the rest moved as listed.
        (Ok(a), Some(b), Tell::Shift(t0, by)) => {
            let (always, notes) = shift_report(a, b, &doc.root, t0, by);
            for l in always {
                writeln!(out, "  {l}").unwrap();
            }
            let said = std::fs::read_to_string(said_path(path)).unwrap_or_default();
            let mut fresh = String::new();
            let mut repeats = 0;
            for block in notes {
                // What is computed from the readers depends on the shift; the readers do not.
                let known = block
                    .iter()
                    .filter(|l| !l.starts_with(DERIVED))
                    .all(|l| said.lines().any(|s| s == l));
                if known {
                    repeats += 1;
                    continue;
                }
                for l in block {
                    writeln!(out, "  {l}").unwrap();
                    writeln!(fresh, "{l}").unwrap();
                }
            }
            if repeats > 0 {
                out.push_str("  (what reads t is as reported before)\n");
            }
            if !fresh.is_empty() {
                let file = said_path(path);
                if let Some(dir) = file.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(file, format!("{said}{fresh}"));
            }
        }
        (Ok(a), Some(b), Tell::Effect) => match effect((a, &loaded.doc.root), (b, &doc.root), 10) {
            Ok(lines) => {
                if lines.is_empty() && text != loaded.text {
                    out.push_str("  no on-screen change\n");
                }
                for l in lines {
                    writeln!(out, "  {l}").unwrap();
                }
            }
            // A film with problems cannot be played through; that must not fail the write.
            Err(_) => out.push_str("  (on-screen changes show once the film checks clean)\n"),
        },
        (Err(_), Some(_), _) => out.push_str("the film loads now\n"),
        _ => {}
    }
    if after.is_empty() {
        out.push_str("check: ok");
        if !opts.dry {
            remember_clean(path, &text);
        }
    } else {
        write!(out, "check: {} problem(s)", after.len()).unwrap();
        if new.is_empty() {
            out.push_str(", none new");
        }
        for p in after.iter().take(5) {
            write!(out, "\n  {p}").unwrap();
        }
    }
    let mut o = Out::default();
    o.say(out);
    Ok(Committed {
        text: o.0,
        written,
        problems: after_problems,
        new: new_problems,
        undo: undo_ops(&loaded.doc, &doc),
    })
}

/// Print a write's report; a write that adds no problem succeeds, even while older ones
/// remain.
fn report(c: Committed) -> Res {
    print!("{}", c.text);
    Ok(if c.new.is_empty() { 0 } else { 1 })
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
        return Err(format!(
            "usage: apply <film> <ops> [--dry] [--force]   (one op or a list, inline, @file or - for stdin)\n{OPS_HELP}"
        ));
    };
    let edits = Ops::parse(&read_arg(ops)?)?;
    let loaded = load(path)?;
    report(apply_ops(path, &loaded, &edits, opts.dry, opts.force)?)
}

/// Edits parsed from JSON ops (see `film help`), ready to apply.
pub struct Ops(Vec<Edit>);

impl Ops {
    /// One JSON op, a JSON list of them, or one op per line.
    pub fn parse(src: &str) -> Result<Ops, String> {
        parse_ops(src).map(Ops)
    }
}

/// `film apply`: apply the ops to the film at `path` (as `loaded`), check, and write
/// unless `dry`, or unless it adds a problem and not `force`.
pub fn apply_ops(
    path: &str,
    loaded: &Loaded,
    ops: &Ops,
    dry: bool,
    force: bool,
) -> Result<Committed, Failure> {
    commit(path, loaded, &ops.0, &WriteOpts { dry, force })
}

/// `film shift`: move everything at or after `t0` by `by` seconds.
pub fn shift_film(
    path: &str,
    loaded: &Loaded,
    t0: f64,
    by: f64,
    dry: bool,
    force: bool,
) -> Result<Committed, Failure> {
    if let Err(e) = &loaded.film {
        return Err(format!("the film does not load: {e}").into());
    }
    commit(path, loaded, &[Edit::Shift(t0, by)], &WriteOpts { dry, force })
}

/// `film adjust`: make fields of the frame at `t` read as given, by changing the values
/// behind them. Also gives what each field reads now.
pub fn adjust_film(
    path: &str,
    loaded: &Loaded,
    t: f64,
    values: &BTreeMap<String, f64>,
    dry: bool,
) -> Result<(Committed, BTreeMap<String, f64>), Failure> {
    let done = adjust(loaded, t, values)?;
    let applied = Applied {
        notes: done.notes,
        ..Applied::default()
    };
    let opts = WriteOpts { dry, force: false };
    // Asked for many times a second while something is dragged, so it does not play the
    // film through to say what changed.
    let c = write_doc(path, loaded, done.doc, &applied, Tell::Nothing, &opts)?;
    Ok((c, done.values))
}

/// The film's params, as `film.params` gives them.
pub struct ParamList {
    pub text: String,
    pub params: BTreeMap<String, Param>,
}

/// Each param, one per line: `name value [min..max] step s unit u "label"`.
pub fn params_list(loaded: &Loaded) -> Result<ParamList, Failure> {
    let film = need(&loaded.film)?;
    let mut o = Out::default();
    if film.params.is_empty() {
        o.say("no params");
    }
    for (k, p) in &film.params {
        let mut line = format!("{k} {} [{}..{}]", num(p.value), num(p.min), num(p.max));
        if let Some(s) = p.step {
            write!(line, " step {}", num(s)).unwrap();
        }
        if let Some(u) = &p.unit {
            write!(line, " unit {u}").unwrap();
        }
        if !p.label.is_empty() {
            write!(line, " \"{}\"", p.label).unwrap();
        }
        o.say(line);
    }
    Ok(ParamList {
        text: o.0,
        params: film.params.clone(),
    })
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
            parse_op(v).map_err(|e| format!("op {} {}: {e}\n{OPS_HELP}", n + 1, compact(v)))
        })
        .collect()
}

fn parse_op(v: &Value) -> Result<Edit, String> {
    const KEYS: [&str; 6] = ["set", "add", "rm", "value", "shift", "by"];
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
        if !KEYS.contains(&k.as_str()) {
            return Err(format!("unknown key `{k}`{}", suggest(k, KEYS)));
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
        Err("no `set`, `add`, `rm` or `shift`".into())
    }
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

/// Shift the literal times inside expressions; each one changed is `path = new`.
fn shift_value(v: &mut Value, at: &str, t0: f64, by: f64, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            let (next, _) = shift_literals(s, t0, by);
            if next != *s {
                out.push(format!("{at} = {next}"));
                *s = next;
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter_mut().enumerate() {
                let here = match x.get("id").and_then(Value::as_str) {
                    Some(id) => join(at, id),
                    None => format!("{at}[{i}]"),
                };
                shift_value(x, &here, t0, by, out);
            }
        }
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                shift_value(x, &join(at, k), t0, by, out);
            }
        }
        _ => {}
    }
}

/// An action as a shift report names it: its kind and its id or target.
fn action_name(item: &Value) -> String {
    let kind = raw_str(item.get("do"));
    let tell = ["id", "target", "key", "hash", "url"]
        .iter()
        .find_map(|k| item.get(*k).and_then(Value::as_str));
    match tell {
        Some(t) => format!("{kind} {t}"),
        None => kind,
    }
}

/// What a shift moved, by its old times.
#[derive(Default)]
struct Shifted {
    shots: Vec<(String, f64)>,
    cues: Vec<f64>,
    actions: Vec<(String, f64)>,
    /// `path = new expression`.
    exprs: Vec<String>,
    duration: Option<f64>,
}

impl Shifted {
    /// A few lines: each shot start, the cue and action times as they are now, and each
    /// expression it rewrote.
    fn lines(&self, t0: f64, by: f64) -> Vec<String> {
        let sign = if by < 0.0 { "" } else { "+" };
        let mut out = vec![format!("shift {} by {sign}{}:", num(t0), num(by))];
        if !self.shots.is_empty() {
            let items: Vec<String> = self
                .shots
                .iter()
                .map(|(id, s)| format!("{id} {}→{}", num(*s), num(s + by)))
                .collect();
            out.push(format!("  shot starts: {}", items.join(", ")));
        }
        if !self.cues.is_empty() {
            let now = self.cues.iter().map(|t| t + by).collect();
            out.push(format!(
                "  {} cues written as numbers, now at {}",
                self.cues.len(),
                times_text(now)
            ));
        }
        if !self.actions.is_empty() {
            let items: Vec<String> = self
                .actions
                .iter()
                .map(|(name, t)| format!("{name} {}→{}", num(*t), num(t + by)))
                .collect();
            out.push(format!("  actions: {}", items.join(", ")));
        }
        const SHOWN: usize = 6;
        if !self.exprs.is_empty() {
            let more = self.exprs.len().saturating_sub(SHOWN);
            out.push(format!(
                "  time expressions: {}{}",
                self.exprs[..self.exprs.len().min(SHOWN)].join("; "),
                if more > 0 {
                    format!("; and {more} more")
                } else {
                    String::new()
                }
            ));
        }
        if let Some(d) = self.duration {
            out.push(format!("  duration {}→{}", num(d), num(d + by)));
        }
        if out.len() == 1 {
            out[0].push_str(" nothing is written at or after it");
        }
        out
    }
}

/// Move everything at or after `t0` by `by` seconds: shot starts, literal cue and action
/// times, the duration, and literal times in time expressions.
fn shift_root(root: &mut Value, t0: f64, by: f64) -> Shifted {
    let mut moved = Shifted::default();
    let bump = |v: &mut Value| -> Option<f64> {
        let x = v.as_f64().filter(|x| *x >= t0 - 1e-9)?;
        *v = json!(((x + by) * 1e6).round() / 1e6);
        Some(x)
    };
    for shot in root
        .get_mut("shots")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let id = raw_str(shot.get("id"));
        if let Some(x) = shot.get_mut("start").and_then(bump) {
            moved.shots.push((id, x));
        }
    }
    for item in root
        .get_mut("cues")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(x) = item.get_mut("at").and_then(bump) {
            moved.cues.push(x);
        }
    }
    for item in root
        .get_mut("script")
        .and_then(|s| s.get_mut("actions"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let name = action_name(item);
        if let Some(x) = item.get_mut("at").and_then(bump) {
            moved.actions.push((name, x));
        }
    }
    moved.duration = root.get_mut("duration").and_then(bump);
    shift_value(root, "", t0, by, &mut moved.exprs);
    moved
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

const DERIVED: &str = "  and what is computed from them: ";

/// After a shift, compare frames: those after the shift point should be the old frames,
/// later, and those before it unchanged. Say plainly why anything is not: first what is
/// about this shift, then notes about the film as a whole (what reads `t`), in blocks a
/// caller can say once.
fn shift_report(
    old: &Film,
    new: &Film,
    root: &Value,
    t0: f64,
    by: f64,
) -> (Vec<String>, Vec<Vec<String>>) {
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
    let mut notes = Vec::new();
    if !clock.is_empty() {
        notes.push(vec![format!(
            "{} reads t itself, so after a shift point it shows film time, not the moved picture's (its literal times moved)",
            clock.join(", ")
        )]);
    }
    if !film_time.is_empty() || !derived.is_empty() {
        let mut block = vec![
            "after a shift point these keep running on film time, because they read t (usually right for slow drift; edit them if a motion must restart):"
                .to_string(),
        ];
        block.extend(film_time.into_iter().map(|l| format!("  {l}")));
        if !derived.is_empty() {
            block.push(format!("{DERIVED}{}", derived.join(", ")));
        }
        notes.push(block);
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
    (out, notes)
}

/// `shift <film> <t> <seconds>`: the shift op on its own.
fn adjust_cmd(args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let usage = "usage: adjust <film> <t> <field>=<value>... [--dry]";
    let [path, t, pairs @ ..] = args.as_slice() else {
        return Err(usage.into());
    };
    let t: f64 = t.parse().map_err(|_| format!("`{t}` is not a time"))?;
    let values = pairs
        .iter()
        .map(|p| {
            let (field, v) = p.split_once('=').ok_or(usage)?;
            let v = v.trim().parse().map_err(|_| format!("`{v}` is not a number"))?;
            Ok((field.trim().to_string(), v))
        })
        .collect::<Result<BTreeMap<String, f64>, String>>()?;
    let loaded = load(path)?;
    let (c, _) = adjust_film(path, &loaded, t, &values, opts.dry)?;
    report(c)
}

fn shift_cmd(args: &[String]) -> Res {
    let (args, opts) = split_flags(args);
    let [path, t0, by, ..] = args.as_slice() else {
        return Err("usage: shift <film> <t> <seconds> [--dry] [--force]".into());
    };
    let t0: f64 = t0.parse().map_err(|_| format!("`{t0}` is not a time"))?;
    let by: f64 = by.parse().map_err(|_| format!("`{by}` is not seconds"))?;
    let loaded = load(path)?;
    report(shift_film(path, &loaded, t0, by, opts.dry, opts.force)?)
}
