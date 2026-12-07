//! `film`: read, check and edit a film from the command line. Every command prints a
//! few compact lines; every write is checked first and refused if it adds a problem.

use crate::doc::{Doc, cli_value, compact, display_in};
use crate::eval::{Anchors, check, cues, script_at, state_at, timings};
use crate::model::{FPS, Film, SCALARS, TITLE_STYLES, TRACKS, VECTORS, suggest};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

const USAGE: &str = "\
usage: film <command> <film.json> ...
read:
  show <film> [path]           outline, or one part as JSON (path: poses.hero, shots.found, cues.3)
  timeline <film>              shots, script actions and cues with resolved times
  look <film> <t>[,<t>...] [field-prefix...]   frame state at times
  check <film>                 every problem, one per line; `ok` if none
  diff <a> <b>                 what differs between two films, as frames and cues
edit as JSON ops:
  apply <film> '<ops>' [--dry] [--force]   ops: {\"set\":path,\"value\":v} {\"add\":path,\"value\":v} {\"rm\":path}
edit with verbs:
  set <film> <where> key=value...    unset <film> <where> key...
  add <film> shot|pose|param|cue|title|action [name] key=value...    rm <film> <where>
  where: film base mod def pose:NAME shot:ID shot:ID:def param:NAME cue:N action:N|ID title:SHOT:N";

pub fn run(args: &[String]) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        println!("{USAGE}");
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
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            return 0;
        }
        other => Err(format!(
            "no command `{other}`{}\n{USAGE}",
            suggest(
                other,
                [
                    "show", "timeline", "look", "check", "diff", "apply", "set", "unset", "add",
                    "rm"
                ]
            )
        )),
    };
    match result {
        Ok(code) => code,
        Err(msg) => {
            println!("{msg}");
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
        let steps = loaded.doc.resolve(p)?;
        let value = loaded
            .doc
            .get(&steps)
            .ok_or_else(|| format!("{}: nothing there", display_in(&loaded.doc, &steps)))?;
        let mut doc = Doc {
            root: value.clone(),
        };
        if !doc.root.is_object() {
            println!("{}", compact(&doc.root));
        } else {
            doc.sort_shots();
            print!("{}", doc.text());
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
    out.push_str("(`show <film> <path>` prints any part: base, poses.hero, shots.found, cues.3)");
    println!("{out}");
    Ok(0)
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
        if !shot.set.is_empty() {
            let keys: Vec<&str> = raw
                .and_then(|r| r.get("set"))
                .and_then(Value::as_object)
                .map(|m| m.keys().map(String::as_str).collect())
                .unwrap_or_default();
            write!(extra, " set {}", keys.join(",")).unwrap();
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
    print!("{out}");
    Ok(0)
}

fn look(args: &[String]) -> Res {
    let (path, rest) = film_arg(args)?;
    let (times, prefixes) = rest
        .split_first()
        .ok_or("usage: look <film> <t>[,<t>...] [field-prefix...]")?;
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
    print!("{out}");
    Ok(0)
}

fn check_cmd(args: &[String]) -> Res {
    let (path, _) = film_arg(args)?;
    let film = match load(path)?.film {
        Ok(f) => f,
        Err(e) => {
            println!("{e}");
            return Ok(1);
        }
    };
    let problems = check(&film, None);
    if problems.is_empty() {
        println!("ok");
        return Ok(0);
    }
    for p in &problems {
        println!("{p}");
    }
    Ok(1)
}

fn diff_cmd(args: &[String]) -> Res {
    let [a, b, ..] = args else {
        return Err("usage: diff <a.json> <b.json>".into());
    };
    let fa = need(load(a)?.film)?;
    let fb = need(load(b)?.film)?;
    let lines = effect(&fa, &fb, usize::MAX)?;
    if lines.is_empty() {
        println!("same");
        return Ok(0);
    }
    for l in lines {
        println!("{l}");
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
    let cue_key = |c: &crate::eval::CueOut| {
        let mut s = format!("{} {}", c.track, num(c.at));
        if let Some(n) = &c.note {
            write!(s, " {n}").unwrap();
        }
        if let Some(g) = c.gain {
            write!(s, " gain {}", num(g)).unwrap();
        }
        s
    };
    let ca: Vec<String> = cues(a, &pa, &anchors)
        .map_err(|p| p.to_string())?
        .iter()
        .map(cue_key)
        .collect();
    let cb: Vec<String> = cues(b, &pb, &anchors)
        .map_err(|p| p.to_string())?
        .iter()
        .map(cue_key)
        .collect();
    let mut gone: Vec<&String> = Vec::new();
    let mut rest_b: Vec<&String> = cb.iter().collect();
    for c in &ca {
        match rest_b.iter().position(|x| *x == c) {
            Some(i) => {
                rest_b.remove(i);
            }
            None => gone.push(c),
        }
    }
    let list = |v: &[&String]| {
        let mut s: Vec<String> = v.iter().take(8).map(|x| x.to_string()).collect();
        if v.len() > 8 {
            s.push(format!("+{} more", v.len() - 8));
        }
        s.join(", ")
    };
    if !rest_b.is_empty() {
        out.push(format!("cues added: {}", list(&rest_b)));
    }
    if !gone.is_empty() {
        out.push(format!("cues removed: {}", list(&gone)));
    }
    Ok(out)
}

// ---------------------------------------------------------------- writing

#[derive(Debug)]
enum Edit {
    Set(String, Value),
    Add(String, Value),
    Rm(String),
}

impl Edit {
    fn describe(&self) -> String {
        match self {
            Edit::Set(p, v) => format!("set {p} {}", compact(v)),
            Edit::Add(p, v) => format!("add {p} {}", compact(v)),
            Edit::Rm(p) => format!("rm {p}"),
        }
    }
}

fn apply_edits(doc: &mut Doc, edits: &[Edit]) -> Result<(), String> {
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
                let steps = doc.resolve(p).map_err(fail)?;
                doc.set(&steps, v.clone()).map_err(fail)?;
            }
            Edit::Add(p, v) => {
                let steps = doc.resolve(p).map_err(fail)?;
                doc.insert(&steps, v.clone()).map_err(fail)?;
            }
            Edit::Rm(p) => {
                let steps = doc.resolve(p).map_err(fail)?;
                doc.remove(&steps).map_err(fail)?;
            }
        }
        doc.sort_shots();
    }
    Ok(())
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
    match (&loaded.film, &after_film) {
        (Ok(a), Some(b)) => match effect(a, b, 10) {
            Ok(lines) => {
                if lines.is_empty() && text != loaded.text {
                    out.push_str("no visible change\n");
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
    } else {
        let _ = write!(out, "check: {} problem(s)", after.len());
        for p in after.iter().take(5) {
            let _ = write!(out, "\n  {p}");
        }
    }
    println!("{out}");
    Ok(if after.is_empty() { 0 } else { 1 })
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
        if !["set", "add", "rm", "value"].contains(&k.as_str()) {
            return Err(format!(
                "unknown key `{k}`{}",
                suggest(k, ["set", "add", "rm", "value"])
            ));
        }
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

fn verb_edits(doc: &Doc, cmd: &str, rest: &[String]) -> Result<Vec<Edit>, String> {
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
                    for kv in rest {
                        let (k, v) = split_kv(kv)?;
                        key_path(doc, Where::Cue("0"), k)?;
                        c.insert(k.into(), typed(Where::Cue("0"), k, v));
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
