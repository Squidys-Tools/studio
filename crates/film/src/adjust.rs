//! `film adjust`: give frame state fields new values at one time by changing the one
//! written value behind each, so that dragging the camera edits the film a person wrote.
//!
//! Which value that is: the shot's `set`, or the nearer pose of its `move` (or its
//! `pose`), or the base for what belongs to the whole film. A number is replaced, a
//! `$param` changes the param, and any other expression gets a trailing `+ n`. The value
//! to write is solved for, so moves and modifiers between it and the screen are allowed.

use crate::cli::{Failure, Loaded, need, num};
use crate::doc::{Doc, Step, display_in};
use crate::eval::{Anchors, move_k, state_at};
use crate::expr::{self, Expr};
use crate::model::{Fields, Film, SCALARS, VECTORS, suggest};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// What to write for a knob's number.
enum Write {
    Number,
    /// This expression, plus the number.
    Plus(String),
}

/// The one number that a field's value at a time hangs on.
struct Knob {
    steps: Vec<Step>,
    write: Write,
    at: f64,
    range: Option<(f64, f64)>,
}

impl Knob {
    fn value(&self, x: f64) -> Value {
        match &self.write {
            Write::Number => number(x),
            Write::Plus(head) if x == 0.0 => json!(head),
            Write::Plus(head) => {
                json!(format!("{head} {} {}", if x < 0.0 { '-' } else { '+' }, number(x.abs())))
            }
        }
    }
}

/// A whole number is written without a point.
fn number(x: f64) -> Value {
    if x == x.trunc() && x.abs() < 1e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// `x` to as many decimals as matter beside something as big as `scale`.
fn round(x: f64, scale: f64) -> f64 {
    let size = x.abs().max(scale.abs()).max(1e-3);
    let decimals = (4 - size.log10().floor() as i32).clamp(0, 6);
    let p = 10f64.powi(decimals);
    (x * p).round() / p
}

fn key(k: &str) -> Step {
    Step::Key(k.into())
}

/// `camera.target.x` as (`camera.target`, 0).
fn vector_of(field: &str) -> Option<(&str, usize)> {
    let (parent, axis) = field.rsplit_once('.')?;
    let axis = ["x", "y"].iter().position(|a| *a == axis)?;
    VECTORS.contains(&parent).then_some((parent, axis))
}

/// The JSON behind `field` in the fields map at `at`: its steps, and the value there.
/// A vector written as one name is opened up into its two members first.
fn written(doc: &mut Doc, at: &[Step], field: &str) -> Result<Option<(Vec<Step>, Value)>, String> {
    let mut steps = at.to_vec();
    steps.push(key(field));
    if let Some(v) = doc.get(&steps) {
        let v = v.clone();
        return Ok(Some((steps, v)));
    }
    let Some((parent, axis)) = vector_of(field) else {
        return Ok(None);
    };
    *steps.last_mut().unwrap() = key(parent);
    match doc.get(&steps).cloned() {
        None => return Ok(None),
        Some(Value::Array(_)) => {}
        Some(Value::String(s)) => {
            if !matches!(expr::parse(&s), Ok(Expr::Path(_) | Expr::Anchor(_, None))) {
                return Err(format!(
                    "{} is one expression for both axes, `{s}`; write it as [x, y] to adjust it",
                    display_in(doc, &steps)
                ));
            }
            let s = s.trim();
            doc.set(&steps, json!([format!("{s}.x"), format!("{s}.y")]))?;
        }
        Some(v) => return Err(format!("{}: not a vector: {v}", display_in(doc, &steps))),
    }
    steps.push(Step::Index(axis));
    let v = doc.get(&steps).cloned().unwrap_or(Value::Null);
    Ok(Some((steps, v)))
}

/// Split a trailing `+ 3` or `- 3` off an expression: `$roll - 1` is (`$roll`, -1).
fn split_tail(src: &str) -> (String, f64) {
    let src = src.trim();
    if let Some(i) = src.rfind(['+', '-']) {
        let (head, tail) = (src[..i].trim(), src[i + 1..].trim());
        // The sign is the last thing done only when what is before it stands alone.
        if let Ok(n) = tail.parse::<f64>()
            && tail.starts_with(|c: char| c.is_ascii_digit())
            && expr::parse(head).is_ok()
        {
            return (head.into(), if src[i..].starts_with('-') { -n } else { n });
        }
    }
    (src.into(), 0.0)
}

/// The knob inside the value at `steps`.
fn knob_in(film: &Film, steps: Vec<Step>, v: &Value) -> Result<Knob, String> {
    let plain = |steps, at| Knob {
        steps,
        write: Write::Number,
        at,
        range: None,
    };
    let src = match v {
        Value::Number(n) => return Ok(plain(steps, n.as_f64().unwrap_or(0.0))),
        Value::String(s) => s,
        _ => return Err(format!("{}: not a number or an expression", crate::doc::display(&steps))),
    };
    match expr::parse(src) {
        Ok(Expr::Num(n)) => return Ok(plain(steps, n)),
        Ok(Expr::Param(p)) if film.params.contains_key(&p) => {
            let param = &film.params[&p];
            return Ok(Knob {
                steps: vec![key("params"), key(&p), key("value")],
                write: Write::Number,
                at: param.value,
                range: Some((param.min, param.max)),
            });
        }
        _ => {}
    }
    let (head, at) = split_tail(src);
    Ok(Knob {
        steps,
        write: Write::Plus(head),
        at,
        range: None,
    })
}

/// The pose whose own `field` an expression reads, as `blot.camera.distance + 6 * u` does.
fn pose_read(film: &Film, src: &Value, field: &str) -> Option<String> {
    let e = expr::parse(src.as_str()?).ok()?;
    let mut names = Vec::new();
    expr::visit(&e, &mut names);
    names.into_iter().find_map(|(_, name, _)| {
        let (pose, rest) = name.split_once('.')?;
        (rest == field && film.poses.contains_key(pose)).then(|| pose.to_string())
    })
}

/// The knob of `field` in a pose. A pose that inherits the field gets its own value, so
/// the poses it extends stay as they are.
fn pose_knob(film: &Film, doc: &mut Doc, pose: &str, field: &str, now: f64) -> Result<Knob, String> {
    let at = [key("poses"), key(pose)];
    match written(doc, &at, field)? {
        Some((steps, v)) => knob_in(film, steps, &v),
        None => Ok(own(&at, field, now)),
    }
}

fn own(at: &[Step], field: &str, now: f64) -> Knob {
    let mut steps = at.to_vec();
    steps.push(key(field));
    Knob {
        steps,
        write: Write::Number,
        at: now,
        range: None,
    }
}

/// The knobs to try for `field`, best first.
fn knobs(film: &Film, doc: &mut Doc, t: f64, field: &str, now: f64) -> Result<Vec<Knob>, String> {
    let index = film.shot_index(t).ok_or("the film has no shots")?;
    let shot = &film.shots[index];
    let set = [key("shots"), Step::Index(index), key("set")];
    if let Some((steps, v)) = written(doc, &set, field)? {
        let mut out = Vec::new();
        // The neighbouring shots move from and to the same pose, so changing it keeps the
        // cut smooth where a `+ n` here would make it jump.
        if let Some(pose) = pose_read(film, &v, field) {
            out.push(pose_knob(film, doc, &pose, field, now)?);
        }
        out.push(knob_in(film, steps, &v)?);
        return Ok(out);
    }
    let sets = |fields: &Fields| fields.contains_key(field);
    let framing = ["camera.", "dof.", "light."].iter().any(|p| field.starts_with(p));
    if !framing
        && !film.poses.values().any(|(_, f)| sets(f))
        && !film.shots.iter().any(|s| sets(&s.set))
        && let Some((steps, v)) = written(doc, &[key("base")], field)?
    {
        return Ok(vec![knob_in(film, steps, &v)?]);
    }
    Ok(vec![match &shot.mov {
        Some(m) => {
            let k = move_k(film, t, &params(film), &anchors()).map_err(|p| p.to_string())?;
            let pose = if k < 0.5 { &m.from } else { &m.to };
            pose_knob(film, doc, pose, field, now)?
        }
        None => own(&set, field, now),
    }])
}

fn params(film: &Film) -> BTreeMap<String, f64> {
    film.resolve_params(&BTreeMap::new()).unwrap_or_default()
}

fn anchors() -> Anchors {
    Anchors {
        lenient: true,
        ..Anchors::default()
    }
}

fn film_of(doc: &Doc) -> Result<Film, String> {
    Film::from_json(&doc.root.to_string()).map_err(|p| p.to_string())
}

fn value_at(film: &Film, t: f64, field: &str) -> Result<f64, String> {
    state_at(film, t, &params(film), &anchors())
        .map(|f| f.get(field))
        .map_err(|p| p.to_string())
}

/// What an adjustment did: the new document, a line for each value it wrote, and what
/// each field asked for is now.
pub(crate) struct Adjusted {
    pub doc: Doc,
    pub notes: Vec<String>,
    pub values: BTreeMap<String, f64>,
}

/// Write whatever makes `field` read `want` at `t`; the place it was written.
fn adjust_one(doc: &mut Doc, t: f64, field: &str, want: f64) -> Result<Vec<Step>, String> {
    let film = film_of(doc)?;
    let now = value_at(&film, t, field)?;
    let start = doc.root.clone();
    let mut why = String::new();
    for knob in knobs(&film, doc, t, field, now)? {
        // Finding the knobs may have opened up vectors; keep only this one's.
        let opened = std::mem::replace(&mut doc.root, start.clone());
        if let Some((Step::Index(_), vector)) = knob.steps.split_last() {
            let whole = Doc { root: opened.clone() }.get(vector).cloned();
            doc.set(vector, whole.unwrap_or(Value::Null))?;
        }
        match turn(doc, &knob, t, field, want) {
            Ok(()) => return Ok(knob.steps),
            Err(e) if why.is_empty() => why = e,
            Err(_) => {}
        }
        doc.root = opened;
    }
    Err(why)
}

/// Solve for the knob's number, and write it.
fn turn(doc: &mut Doc, knob: &Knob, t: f64, field: &str, want: f64) -> Result<(), String> {
    let mut read = |x: f64| -> Result<f64, String> {
        doc.set(&knob.steps, knob.value(x))?;
        value_at(&film_of(doc)?, t, field)
    };
    let off = |v: f64| (v - want).abs() / want.abs().max(1.0);
    let mut a = (knob.at, read(knob.at)?);
    if off(a.1) <= 1e-9 {
        return Ok(());
    }
    let step = want - a.1;
    let mut b = (a.0 + step, read(a.0 + step)?);
    for _ in 0..24 {
        if off(b.1) <= 1e-9 || b.1 == a.1 {
            break;
        }
        let next = b.0 + (want - b.1) * (b.0 - a.0) / (b.1 - a.1);
        a = b;
        b = (next, read(next)?);
    }
    if b.1.is_nan() || off(b.1) > 1e-6 {
        return Err(format!(
            "{field} cannot be {} at {} s by changing {}",
            num(want),
            num(t),
            display_in(doc, &knob.steps)
        ));
    }
    let mut x = round(b.0, want);
    if let Some((min, max)) = knob.range {
        x = x.clamp(min, max);
    }
    read(x).map(|_| ())
}

/// `film adjust`: make each field in `values` read as given at `t`.
pub(crate) fn adjust(
    loaded: &Loaded,
    t: f64,
    values: &BTreeMap<String, f64>,
) -> Result<Adjusted, Failure> {
    let film = need(&loaded.film)?;
    if !t.is_finite() || t < 0.0 || t > film.duration {
        return Err(format!("{} s is outside the film (0 to {})", num(t), num(film.duration)).into());
    }
    if values.is_empty() {
        return Err("no values to adjust".into());
    }
    for (field, v) in values {
        if !SCALARS.contains(&field.as_str()) {
            return Err(format!(
                "`{field}` is not a number in the frame state{}",
                suggest(field, SCALARS.iter().copied())
            )
            .into());
        }
        if !v.is_finite() {
            return Err(format!("{field}: not a finite number").into());
        }
    }
    let mut doc = Doc {
        root: loaded.doc.root.clone(),
    };
    let mut places = Vec::new();
    for (field, want) in values {
        places.push(adjust_one(&mut doc, t, field, *want)?);
    }
    let params_changed: Vec<Option<String>> = places
        .iter()
        .map(|steps| match steps.as_slice() {
            [Step::Key(k), Step::Key(name), _] if k == "params" => Some(name.clone()),
            _ => None,
        })
        .collect();
    fold_vectors(&loaded.doc, &mut doc, &mut places);
    let film = film_of(&doc)?;
    let after = state_at(&film, t, &params(&film), &anchors())
        .map_err(|p| p.to_string())?;
    let mut notes: Vec<String> = Vec::new();
    for steps in &places {
        let was = loaded.doc.get(steps);
        let is = doc.get(steps);
        if was != is {
            let line = format!(
                "{} = {}{}",
                display_in(&doc, steps),
                is.map(crate::doc::compact).unwrap_or_default(),
                was.map_or(" (new)".into(), |w| format!(" (was {})", crate::doc::compact(w)))
            );
            if !notes.contains(&line) {
                notes.push(line);
            }
        }
    }
    let mut got = BTreeMap::new();
    for ((field, want), param) in values.iter().zip(&params_changed) {
        let v = after.get(field);
        if (v - want).abs() > 1e-3 * want.abs().max(0.01) {
            let why = match param {
                Some(name) => {
                    let p = &film.params[name];
                    format!("; ${name} goes from {} to {}", num(p.min), num(p.max))
                }
                None => String::new(),
            };
            notes.push(format!("{field} is {}, not {}{why}", num(v), num(*want)));
        }
        got.insert(field.clone(), v);
    }
    Ok(Adjusted {
        doc,
        notes,
        values: got,
    })
}

/// Two members of a vector written side by side for the first time become one `[x, y]`.
fn fold_vectors(before: &Doc, doc: &mut Doc, places: &mut [Vec<Step>]) {
    for vector in VECTORS {
        let member = |axis: &str| key(&format!("{vector}.{axis}"));
        let Some(x) = places.iter().find(|p| p.last() == Some(&member("x"))).cloned() else {
            continue;
        };
        let at = &x[..x.len() - 1];
        let mut y = at.to_vec();
        y.push(member("y"));
        if !places.contains(&y) || before.get(&x).is_some() || before.get(&y).is_some() {
            continue;
        }
        let mut whole = at.to_vec();
        whole.push(key(vector));
        let Some(Value::Object(m)) = steps_mut(doc, at) else {
            continue;
        };
        let get = |k: &str| m.get(&format!("{vector}.{k}")).cloned();
        let (Some(vx), Some(vy)) = (get("x"), get("y")) else {
            continue;
        };
        if !(vx.is_number() && vy.is_number()) {
            continue;
        }
        let (kx, ky) = (format!("{vector}.x"), format!("{vector}.y"));
        *m = std::mem::take(m)
            .into_iter()
            .filter(|(k, _)| *k != ky)
            .map(|(k, v)| {
                if k == kx {
                    (vector.to_string(), json!([vx, vy]))
                } else {
                    (k, v)
                }
            })
            .collect::<Map<_, _>>();
        for p in places.iter_mut() {
            if *p == x || *p == y {
                *p = whole.clone();
            }
        }
    }
}

fn steps_mut<'d>(doc: &'d mut Doc, steps: &[Step]) -> Option<&'d mut Value> {
    let mut node = &mut doc.root;
    for s in steps {
        node = match s {
            Step::Key(k) => node.get_mut(k.as_str())?,
            Step::Index(i) => node.get_mut(*i)?,
        };
    }
    Some(node)
}
