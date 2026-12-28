//! Evaluating a film: the frame state at a time, the cue list, the script's state, and a
//! check that runs every frame so a broken film fails before a render does.

use crate::expr::{self, Expr, FUNCTIONS, Value};
use crate::model::{
    ActionKind, FPS, Film, Move, Problem, SCALARS, Shot, TITLE_STYLES, TRACKS, VECTORS, suggest,
};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::PI;

type R<T> = Result<T, Problem>;

fn fail<T>(msg: impl Into<String>) -> R<T> {
    Err(Problem {
        at: String::new(),
        msg: msg.into(),
    })
}

/// Anchor boxes in twin CSS px, `[left, top, right, bottom]`.
#[derive(Clone, Debug, Default)]
pub struct Anchors {
    pub boxes: BTreeMap<String, [f64; 4]>,
    /// Answer every name with an empty box; `check` uses it when no copy is loaded.
    pub lenient: bool,
}

pub const ANCHOR_FIELDS: &[&str] = &[
    "x", "y", "left", "top", "right", "bottom", "width", "height",
];

impl Anchors {
    /// Reads `anchors.*.borderBox` from a `studio copy` boxes.json, rendered at `scale`.
    pub fn from_boxes_json(src: &str, scale: f64) -> Result<Anchors, String> {
        let v: serde_json::Value = serde_json::from_str(src).map_err(|e| e.to_string())?;
        let mut boxes = BTreeMap::new();
        for (name, anchor) in v["anchors"]
            .as_object()
            .ok_or("boxes.json has no `anchors`")?
        {
            let b = anchor["borderBox"]
                .as_array()
                .filter(|b| b.len() == 4)
                .ok_or_else(|| format!("anchor `{name}` has no borderBox"))?;
            let n = |i: usize| b[i].as_f64().unwrap_or(0.0) / scale;
            boxes.insert(name.clone(), [n(0), n(1), n(2), n(3)]);
        }
        Ok(Anchors {
            boxes,
            lenient: false,
        })
    }

    fn get(&self, name: &str, field: Option<&str>) -> R<Value> {
        let b = match self.boxes.get(name) {
            Some(b) => *b,
            None if self.lenient => [0.0; 4],
            None => {
                return fail(format!(
                    "no anchor `@{name}` in the copy{}",
                    suggest(name, self.boxes.keys().map(String::as_str))
                ));
            }
        };
        let [l, t, r, bottom] = b;
        Ok(match field {
            None => Value::Vec2((l + r) / 2.0, (t + bottom) / 2.0),
            Some("x") => Value::Num((l + r) / 2.0),
            Some("y") => Value::Num((t + bottom) / 2.0),
            Some("left") => Value::Num(l),
            Some("top") => Value::Num(t),
            Some("right") => Value::Num(r),
            Some("bottom") => Value::Num(bottom),
            Some("width") => Value::Num(r - l),
            Some("height") => Value::Num(bottom - t),
            Some(other) => {
                return fail(format!(
                    "anchors have no `.{other}`{}",
                    suggest(other, ANCHOR_FIELDS.iter().copied())
                ));
            }
        })
    }
}

#[derive(Clone, Copy)]
struct Time {
    t: f64,
    shot: usize,
    u: f64,
    local: f64,
    duration: f64,
}

pub struct Ctx<'f> {
    film: &'f Film,
    params: &'f BTreeMap<String, f64>,
    anchors: &'f Anchors,
    time: Option<Time>,
    cache: RefCell<HashMap<String, Value>>,
    stack: RefCell<Vec<(String, String)>>,
}

impl<'f> Ctx<'f> {
    fn new(
        film: &'f Film,
        params: &'f BTreeMap<String, f64>,
        anchors: &'f Anchors,
        time: Option<Time>,
    ) -> Self {
        Ctx {
            film,
            params,
            anchors,
            time,
            cache: RefCell::default(),
            stack: RefCell::default(),
        }
    }

    fn shot(&self) -> Option<&'f Shot> {
        self.time.map(|time| &self.film.shots[time.shot])
    }

    /// Evaluate once per frame and remember; a key already being evaluated is a cycle.
    fn memo(&self, key: String, label: String, f: impl FnOnce() -> R<Value>) -> R<Value> {
        if let Some(v) = self.cache.borrow().get(&key) {
            return Ok(*v);
        }
        if let Some(i) = self.stack.borrow().iter().position(|(k, _)| *k == key) {
            // Internal steps (labelled with a leading space) are left out of the chain.
            let mut chain: Vec<String> = self.stack.borrow()[i..]
                .iter()
                .map(|(_, l)| l.clone())
                .filter(|l| !l.starts_with(' '))
                .collect();
            chain.push(chain[0].clone());
            return Err(Problem {
                at: chain[0].clone(),
                msg: format!("cycle: {}", chain.join(" -> ")),
            });
        }
        self.stack.borrow_mut().push((key.clone(), label.clone()));
        let r = f();
        self.stack.borrow_mut().pop();
        let r = r.map_err(|mut p| {
            if p.at.is_empty() && !label.starts_with(' ') {
                p.at = label;
            }
            p
        });
        if let Ok(v) = r {
            self.cache.borrow_mut().insert(key, v);
        }
        r
    }

    pub fn eval(&self, e: &Expr, value: Option<f64>) -> R<Value> {
        let num = |e: &Expr| self.eval(e, value).and_then(|v| v.num().or_else(fail));
        match e {
            Expr::Num(n) => Ok(Value::Num(*n)),
            Expr::Param(p) => match self.params.get(p) {
                Some(v) => Ok(Value::Num(*v)),
                None => fail(format!(
                    "no param `${p}`{}",
                    suggest(p, self.params.keys().map(String::as_str))
                )),
            },
            Expr::Anchor(name, field) => self.anchors.get(name, field.as_deref()),
            Expr::Neg(e) => Ok(match self.eval(e, value)? {
                Value::Num(n) => Value::Num(-n),
                Value::Vec2(x, y) => Value::Vec2(-x, -y),
            }),
            Expr::Bin(op, a, b) => {
                expr::binary(*op, self.eval(a, value)?, self.eval(b, value)?).or_else(fail)
            }
            Expr::Vec2(a, b) => Ok(Value::Vec2(num(a)?, num(b)?)),
            Expr::Member(e, field) => match self.eval(e, value)? {
                Value::Vec2(x, y) => Ok(Value::Num(if *field == "x" { x } else { y })),
                Value::Num(_) => fail("a vector field got a number; use [x, y] or a vector"),
            },
            Expr::Call(name, args) => {
                let arity = FUNCTIONS.iter().find(|(n, _)| n == name).map(|(_, a)| *a);
                match arity {
                    None => fail(format!(
                        "unknown function `{name}`{}",
                        suggest(name, FUNCTIONS.iter().map(|(n, _)| *n))
                    )),
                    Some(a) if a != args.len() => fail(format!(
                        "`{name}` takes {a} argument(s), got {}",
                        args.len()
                    )),
                    Some(_) if name == "focus" => self.focus(num(&args[0])?),
                    Some(_) => {
                        let values = args
                            .iter()
                            .map(|a| self.eval(a, value))
                            .collect::<R<Vec<_>>>()?;
                        expr::call(name, &values).or_else(fail)
                    }
                }
            }
            Expr::Path(p) => self.path(p, value),
        }
    }

    fn path(&self, p: &[String], value: Option<f64>) -> R<Value> {
        let first = p[0].as_str();
        let film = self.film;
        if p.len() == 1 {
            match (first, self.time) {
                ("value", _) if value.is_some() => return Ok(Value::Num(value.unwrap())),
                ("value", _) => return fail("`value` exists only in modifiers"),
                ("pi", _) => return Ok(Value::Num(PI)),
                ("t" | "u" | "local" | "duration", None) => {
                    return fail(format!(
                        "`{first}` is not available here; times in cues and the script are fixed"
                    ));
                }
                ("t", Some(time)) => return Ok(Value::Num(time.t)),
                ("u", Some(time)) => return Ok(Value::Num(time.u)),
                ("local", Some(time)) => return Ok(Value::Num(time.local)),
                ("duration", Some(time)) => return Ok(Value::Num(time.duration)),
                _ => {}
            }
            if let Some(shot) = self.shot()
                && let Some(e) = shot.defs.get(first)
            {
                return self.memo(
                    format!("shotdef:{first}"),
                    format!("shots.{}.defs.{first}", shot.id),
                    || self.eval(e, None),
                );
            }
            if let Some(e) = film.defs.get(first) {
                return self.memo(format!("def:{first}"), format!("defs.{first}"), || {
                    self.eval(e, None)
                });
            }
            let mut names: Vec<&str> = vec!["t", "u", "local", "duration", "pi"];
            names.extend(film.defs.keys().map(String::as_str));
            if let Some(shot) = self.shot() {
                names.extend(shot.defs.keys().map(String::as_str));
            }
            return fail(format!("unknown name `{first}`{}", suggest(first, names)));
        }
        let rest = p[1..].join(".");
        if film.poses.contains_key(first) {
            if VECTORS.contains(&rest.as_str()) {
                let x = self
                    .pose_value(first, &format!("{rest}.x"))?
                    .num()
                    .or_else(fail)?;
                let y = self
                    .pose_value(first, &format!("{rest}.y"))?
                    .num()
                    .or_else(fail)?;
                return Ok(Value::Vec2(x, y));
            }
            if SCALARS.contains(&rest.as_str()) {
                return self.pose_value(first, &rest);
            }
            return fail(format!(
                "`{rest}` is not a frame state field{}",
                suggest(&rest, SCALARS.iter().chain(VECTORS).copied())
            ));
        }
        if first == "shots" && p.len() == 3 {
            let Some(shot) = film.shots.iter().find(|s| s.id == p[1]) else {
                return fail(format!(
                    "no shot `{}`{}",
                    p[1],
                    suggest(&p[1], film.shots.iter().map(|s| s.id.as_str()))
                ));
            };
            return match p[2].as_str() {
                "start" => Ok(Value::Num(shot.start)),
                "end" => Ok(Value::Num(shot.end)),
                "duration" => Ok(Value::Num(shot.end - shot.start)),
                other => fail(format!(
                    "shots have `start`, `end` and `duration`, not `{other}`"
                )),
            };
        }
        if first == "script" && p.len() == 3 {
            let Some(action) = film.actions.iter().find(|a| a.id.as_deref() == Some(&p[1])) else {
                return fail(format!(
                    "no script action with id `{}`{}",
                    p[1],
                    suggest(&p[1], film.actions.iter().filter_map(|a| a.id.as_deref()))
                ));
            };
            let at = self
                .memo(
                    format!("script:{}", p[1]),
                    format!("script.{}.at", p[1]),
                    || self.eval(&action.at, None),
                )?
                .num()
                .or_else(fail)?;
            return match p[2].as_str() {
                "at" => Ok(Value::Num(at)),
                "end" => Ok(Value::Num(at + span(&action.kind))),
                other => fail(format!("script actions have `at` and `end`, not `{other}`")),
            };
        }
        let path = p.join(".");
        if self.time.is_none() {
            return fail(format!("`{path}` is frame state; it is not available here"));
        }
        if VECTORS.contains(&path.as_str()) {
            let x = self.state(&format!("{path}.x"))?;
            let y = self.state(&format!("{path}.y"))?;
            return Ok(Value::Vec2(x, y));
        }
        if SCALARS.contains(&path.as_str()) {
            return self.state(&path).map(Value::Num);
        }
        let mut names: Vec<&str> = SCALARS.iter().chain(VECTORS).copied().collect();
        names.extend(film.poses.keys().map(String::as_str));
        fail(format!("unknown name `{path}`{}", suggest(&path, names)))
    }

    /// The key as written in whichever pose of the `extends` chain sets `path`.
    fn pose_key<'p>(&self, pose: &str, path: &'p str) -> &'p str {
        let mut name = pose;
        for _ in 0..=self.film.poses.len() {
            let Some((extends, fields)) = self.film.poses.get(name) else {
                break;
            };
            if fields.contains_key(path) {
                return fields.written(path);
            }
            let Some(parent) = extends.as_deref() else {
                break;
            };
            name = parent;
        }
        path
    }

    fn pose_expr(&self, pose: &str, path: &str) -> Option<&'f Expr> {
        let mut name = pose;
        for _ in 0..=self.film.poses.len() {
            let (extends, fields) = self.film.poses.get(name)?;
            if let Some(e) = fields.get(path) {
                return Some(e);
            }
            name = extends.as_deref()?;
        }
        None
    }

    /// A pose's field, or the base value when neither it nor what it extends sets one.
    fn pose_value(&self, pose: &str, path: &str) -> R<Value> {
        match self.pose_expr(pose, path) {
            Some(e) => self.memo(
                format!("pose:{pose}:{path}"),
                format!("poses.{pose}[\"{}\"]", self.pose_key(pose, path)),
                || self.eval(e, None),
            ),
            None => self.base_value(path),
        }
    }

    fn base_value(&self, path: &str) -> R<Value> {
        let Some(e) = self.film.base.get(path) else {
            return fail(format!("base has no `{path}`"));
        };
        self.memo(
            format!("base:{path}"),
            format!("base[\"{}\"]", self.film.base.written(path)),
            || self.eval(e, None),
        )
    }

    fn moves(&self, shot: &Shot, path: &str) -> bool {
        shot.mov.as_ref().is_some_and(|m| {
            self.pose_expr(&m.from, path).is_some() || self.pose_expr(&m.to, path).is_some()
        })
    }

    /// How far along its move the shot is.
    fn k(&self, shot: &Shot, m: &Move) -> R<f64> {
        self.memo("k".into(), format!("shots.{}.move.k", shot.id), || self.eval(&m.k, None))?
            .num()
            .or_else(fail)
    }

    /// The final value of one scalar of the frame state.
    fn state(&self, path: &str) -> R<f64> {
        let shot = self.shot().expect("state needs a time");
        let raw = self.memo(format!("raw:{path}"), format!(" state {path}"), || {
            if let Some(e) = shot.set.get(path) {
                return self.memo(
                    format!("set:{path}"),
                    format!("shots.{}.set[\"{}\"]", shot.id, shot.set.written(path)),
                    || self.eval(e, None),
                );
            }
            if self.moves(shot, path) {
                let m = shot.mov.as_ref().unwrap();
                let a = self.pose_value(&m.from, path)?.num().or_else(fail)?;
                let b = self.pose_value(&m.to, path)?.num().or_else(fail)?;
                let k = self.k(shot, m)?;
                return Ok(Value::Num(expr::lerp(a, b, k)));
            }
            self.base_value(path)
        })?;
        let raw = raw.num().or_else(fail)?;
        match self.film.modifiers.get(path) {
            None => Ok(raw),
            Some(m) => self
                .memo(
                    format!("mod:{path}"),
                    format!("modifiers[\"{}\"]", self.film.modifiers.written(path)),
                    || self.eval(m, Some(raw)),
                )?
                .num()
                .or_else(fail),
        }
    }

    /// Lens-to-target distance in pt, with the target `lift` pt off the surface.
    fn focus(&self, lift: f64) -> R<Value> {
        let s = |p: &str| self.state(p);
        let camera = Camera {
            elevation: s("camera.elevation")?,
            azimuth: s("camera.azimuth")?,
            distance: s("camera.distance")?,
            target: (s("camera.target.x")?, s("camera.target.y")?),
        };
        Ok(Value::Num(focus_for(&camera, lift)))
    }
}

/// The parts of a camera pose that place the lens.
pub struct Camera {
    pub elevation: f64,
    pub azimuth: f64,
    pub distance: f64,
    pub target: (f64, f64),
}

const RAD: f64 = PI / 180.0;

/// The lens in world space: Y up, the window in the XZ plane, a twin point at
/// X = x − 720, Z = y − 450.
pub fn camera_position(c: &Camera) -> [f64; 3] {
    let elevation = c.elevation * RAD;
    let azimuth = c.azimuth * RAD;
    let ground = elevation.cos() * c.distance;
    [
        c.target.0 - 720.0 + azimuth.sin() * ground,
        elevation.sin() * c.distance,
        c.target.1 - 450.0 + azimuth.cos() * ground,
    ]
}

pub fn focus_for(c: &Camera, lift: f64) -> f64 {
    let [x, y, z] = camera_position(c);
    let (tx, ty, tz) = (c.target.0 - 720.0, lift, c.target.1 - 450.0);
    ((x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2)).sqrt()
}

fn span(kind: &ActionKind) -> f64 {
    match kind {
        ActionKind::Pointer { duration, .. } | ActionKind::Scroll { duration, .. } => *duration,
        ActionKind::Type { text, cps, .. } => text.chars().count() as f64 / cps,
        _ => 0.0,
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct TitleState {
    pub text: String,
    pub opacity: f64,
    pub style: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct LiftState {
    pub anchor: String,
    pub height: f64,
}

/// Everything one frame needs, as flat paths (`camera.distance`, `camera.target.x`).
#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    pub t: f64,
    pub frame: u64,
    pub shot: String,
    pub values: BTreeMap<&'static str, f64>,
    pub titles: Vec<TitleState>,
    pub lifts: Vec<LiftState>,
    /// How hard it is raining, from 0 to 1.
    pub rain: f64,
    /// Paths the shot sets or moves, rather than inherits from the base.
    pub driven: Vec<String>,
}

impl Frame {
    pub fn get(&self, path: &str) -> f64 {
        self.values[path]
    }
}

/// The names a frame at `t` can read.
fn frame_ctx<'f>(
    film: &'f Film,
    t: f64,
    params: &'f BTreeMap<String, f64>,
    anchors: &'f Anchors,
) -> R<Ctx<'f>> {
    let Some(index) = film.shot_index(t.clamp(0.0, film.duration)) else {
        return fail("the film has no shots");
    };
    let time = t.clamp(0.0, film.duration);
    let shot = &film.shots[index];
    let duration = shot.end - shot.start;
    let local = time - shot.start;
    let u = if duration > 0.0 {
        (local / duration).min(1.0)
    } else {
        1.0
    };
    Ok(Ctx::new(
        film,
        params,
        anchors,
        Some(Time {
            t: time,
            shot: index,
            u,
            local,
            duration,
        }),
    ))
}

/// How far the shot at `t` is along its move: 0 at `from`, 1 at `to`, and 0 without one.
pub(crate) fn move_k(
    film: &Film,
    t: f64,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> R<f64> {
    let cx = frame_ctx(film, t, params, anchors)?;
    let shot = cx.shot().expect("a frame is in a shot");
    shot.mov.as_ref().map_or(Ok(0.0), |m| cx.k(shot, m))
}

pub fn state_at(
    film: &Film,
    t: f64,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> R<Frame> {
    let cx = frame_ctx(film, t, params, anchors)?;
    let shot = cx.shot().expect("a frame is in a shot");
    let time = t.clamp(0.0, film.duration);
    let mut values = BTreeMap::new();
    for path in SCALARS {
        values.insert(*path, cx.state(path)?);
    }
    let titles = shot
        .titles
        .iter()
        .enumerate()
        .map(|(j, title)| {
            let opacity = cx
                .memo(
                    format!("title:{j}"),
                    format!("shots.{}.titles[{j}].opacity", shot.id),
                    || cx.eval(&title.opacity, None),
                )?
                .num()
                .or_else(fail)?;
            Ok(TitleState {
                text: title.text.clone(),
                opacity,
                style: title.style.clone(),
            })
        })
        .collect::<R<_>>()?;
    let lifts = shot
        .lifts
        .iter()
        .enumerate()
        .map(|(j, lift)| {
            let height = cx
                .memo(
                    format!("lift:{j}"),
                    format!("shots.{}.lifts[{j}].height", shot.id),
                    || cx.eval(&lift.height, None),
                )?
                .num()
                .or_else(fail)?;
            Ok(LiftState {
                anchor: lift.anchor.clone(),
                height,
            })
        })
        .collect::<R<_>>()?;
    let rain = match &shot.rain {
        Some(rain) => cx
            .memo("rain".into(), format!("shots.{}.rain", shot.id), || cx.eval(rain, None))?
            .num()
            .or_else(fail)?
            .clamp(0.0, 1.0),
        None => 0.0,
    };
    let driven = SCALARS
        .iter()
        .filter(|p| shot.set.contains_key(**p) || cx.moves(shot, p))
        .map(|p| p.to_string())
        .collect();
    Ok(Frame {
        t: time,
        frame: (time * FPS).round() as u64,
        shot: shot.id.clone(),
        values,
        titles,
        lifts,
        rain,
        driven,
    })
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CueOut {
    pub at: f64,
    pub track: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<f64>,
}

/// The film's cues plus a `keys` cue for every typed character and pressed key, sorted.
pub fn cues(film: &Film, params: &BTreeMap<String, f64>, anchors: &Anchors) -> R<Vec<CueOut>> {
    let cx = Ctx::new(film, params, anchors, None);
    let mut out = Vec::new();
    for (i, cue) in film.cues.iter().enumerate() {
        let at = cx
            .memo(format!("cue:{i}"), format!("cues[{i}].at"), || {
                cx.eval(&cue.at, None)
            })?
            .num()
            .or_else(fail)?;
        out.push(CueOut {
            at,
            track: cue.track.clone(),
            note: cue.note.clone(),
            gain: cue.gain,
        });
    }
    for (i, action) in film.actions.iter().enumerate() {
        if !action.cues {
            continue;
        }
        let at = || {
            cx.memo(
                format!("action:{i}"),
                format!("script.actions[{i}].at"),
                || cx.eval(&action.at, None),
            )?
            .num()
            .or_else(fail)
        };
        match &action.kind {
            ActionKind::Type { text, cps, .. } => {
                let at = at()?;
                for (index, c) in text.chars().enumerate() {
                    out.push(CueOut {
                        at: at + index as f64 / cps,
                        track: "keys".into(),
                        note: Some(if c == ' ' {
                            "space".into()
                        } else {
                            c.to_string()
                        }),
                        // A fixed jitter, so a run of keystrokes is not a machine gun.
                        gain: Some(0.7 + ((index * 7919) % 5) as f64 * 0.06),
                    });
                }
            }
            ActionKind::Key { key } => out.push(CueOut {
                at: at()?,
                track: "keys".into(),
                note: Some(key.to_lowercase()),
                gain: Some(1.0),
            }),
            _ => {}
        }
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(out)
}

/// Cue times, then `(start, end)` per script action, both in film order.
pub type Timings = (Vec<f64>, Vec<(f64, f64)>);

/// When each cue and each script action happens.
pub fn timings(film: &Film, params: &BTreeMap<String, f64>, anchors: &Anchors) -> R<Timings> {
    let cx = Ctx::new(film, params, anchors, None);
    let cues = film
        .cues
        .iter()
        .enumerate()
        .map(|(i, cue)| {
            cx.memo(format!("cue:{i}"), format!("cues[{i}].at"), || {
                cx.eval(&cue.at, None)
            })?
            .num()
            .or_else(fail)
        })
        .collect::<R<_>>()?;
    let actions = film
        .actions
        .iter()
        .enumerate()
        .map(|(i, action)| {
            let at = cx
                .memo(
                    format!("action:{i}"),
                    format!("script.actions[{i}].at"),
                    || cx.eval(&action.at, None),
                )?
                .num()
                .or_else(fail)?;
            Ok((at, at + span(&action.kind)))
        })
        .collect::<R<_>>()?;
    Ok((cues, actions))
}

/// A click that has fired, with the target as written (`@anchor` or selector).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ClickState {
    pub target: String,
    pub at: f64,
}

/// What the copy shows at `t` because of the script: pointer, typed text, scroll offsets,
/// the discrete actions that have fired, and the times at which every id'd action fired.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct ScriptState {
    pub pointer: Option<[f64; 2]>,
    /// Whether the pointer has produced mouse input. A film's parked starting pointer is
    /// visual only; the first emitted move is what starts hover hit-testing in the app.
    pub pointer_input: bool,
    pub typed: BTreeMap<String, String>,
    pub scroll: BTreeMap<String, f64>,
    /// Human-readable instant events (`click save`, `key Enter`, ...), in time order.
    pub fired: Vec<String>,
    /// Id'd actions that have fired, id to its resolved time. Continuous actions are here
    /// from their start, while they are still moving or typing.
    pub fired_actions: BTreeMap<String, f64>,
    /// Clicks that have fired. The copy player uses these for the press window.
    pub clicks: Vec<ClickState>,
    /// The latest navigated hash, without `#` unless the film wrote it with one.
    pub route: Option<String>,
}

pub fn script_at(
    film: &Film,
    t: f64,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> R<ScriptState> {
    let cx = Ctx::new(film, params, anchors, None);
    let vec2 = |e: &Expr, label: String| -> R<[f64; 2]> {
        match cx.eval(e, None).map_err(|mut p| {
            p.at = label.clone();
            p
        })? {
            Value::Vec2(x, y) => Ok([x, y]),
            Value::Num(_) => Err(Problem {
                at: label,
                msg: "expected a point: [x, y] or an @anchor".into(),
            }),
        }
    };
    let mut timed = Vec::new();
    for (i, action) in film.actions.iter().enumerate() {
        let at = cx
            .memo(
                format!("action:{i}"),
                format!("script.actions[{i}].at"),
                || cx.eval(&action.at, None),
            )?
            .num()
            .or_else(fail)?;
        timed.push((at, i, action));
    }
    timed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut state = ScriptState {
        pointer: film
            .pointer
            .as_ref()
            .map(|p| vec2(p, "script.pointer".into()))
            .transpose()?,
        ..Default::default()
    };
    let eased = |elapsed: f64, duration: f64| {
        let u = if duration <= 0.0 {
            1.0
        } else {
            expr::clamp01(elapsed / duration)
        };
        expr::in_out_cubic(u)
    };
    let pointers: Vec<_> = timed
        .iter()
        .filter(|(_, _, a)| matches!(a.kind, ActionKind::Pointer { .. }))
        .collect();
    for (n, (at, i, action)) in pointers.iter().enumerate() {
        if *at > t {
            break;
        }
        let ActionKind::Pointer { to, duration } = &action.kind else {
            unreachable!()
        };
        let to = vec2(to, format!("script.actions[{i}].to"))?;
        let from = state.pointer.unwrap_or(to);
        // The next move starts from wherever this one has reached by then. The recorder
        // hit-tests once the interpolated input has moved more than 0.05 CSS px, and
        // hover then persists.
        let until = pointers.get(n + 1).map_or(t, |next| next.0.min(t));
        let k = eased(until - at, *duration);
        if (to[0] - from[0]).hypot(to[1] - from[1]) * k > 0.05 {
            state.pointer_input = true;
        }
        state.pointer = Some([expr::lerp(from[0], to[0], k), expr::lerp(from[1], to[1], k)]);
    }
    for (at, _, action) in &timed {
        let elapsed = t - at;
        if elapsed >= 0.0
            && let Some(id) = &action.id
        {
            state.fired_actions.insert(id.clone(), *at);
        }
        match &action.kind {
            ActionKind::Type { target, text, cps } => {
                let due = if elapsed < 0.0 || *cps <= 0.0 {
                    0
                } else {
                    text.chars()
                        .count()
                        .min((elapsed * cps + 1.0).floor() as usize)
                };
                if due > 0 {
                    state
                        .typed
                        .insert(target.clone(), text.chars().take(due).collect());
                }
            }
            ActionKind::Scroll {
                target,
                by,
                duration,
            } if elapsed >= 0.0 => {
                *state.scroll.entry(target.clone()).or_default() += by * eased(elapsed, *duration);
            }
            ActionKind::Click { target } if elapsed >= 0.0 => {
                state.fired.push(format!("click {target}"));
                state.clicks.push(ClickState {
                    target: target.clone(),
                    at: *at,
                });
            }
            ActionKind::Key { key } if elapsed >= 0.0 => state.fired.push(format!("key {key}")),
            ActionKind::Capture { url, .. } if elapsed >= 0.0 => {
                state.fired.push(format!("capture {url}"))
            }
            ActionKind::Navigate { hash } if elapsed >= 0.0 => {
                state.fired.push(format!("navigate {hash}"));
                state.route = Some(hash.clone());
            }
            _ => {}
        }
    }
    Ok(state)
}

/// Every problem in a film: structure, names, and then every frame evaluated. With no
/// anchors, `@names` are not checked and read as empty boxes.
pub fn check(film: &Film, anchors: Option<&Anchors>) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut add = |at: String, msg: String| out.push(Problem { at, msg });
    if film.duration <= 0.0 {
        add("duration".into(), "must be positive".into());
    }
    for (name, p) in &film.params {
        if p.min.partial_cmp(&p.max) != Some(std::cmp::Ordering::Less) {
            add(format!("params.{name}"), "min must be below max".into());
        } else if !(p.min..=p.max).contains(&p.value) {
            add(
                format!("params.{name}.value"),
                format!("{} is outside {}..{}", p.value, p.min, p.max),
            );
        }
    }
    let missing: Vec<&str> = SCALARS
        .iter()
        .filter(|p| !film.base.contains_key(**p))
        .copied()
        .collect();
    if !missing.is_empty() {
        add("base".into(), format!("missing {}", missing.join(", ")));
    }
    match film.shots.first() {
        None => add("shots".into(), "a film needs at least one shot".into()),
        Some(first) if first.start != 0.0 => add(
            format!("shots.{}.start", first.id),
            "the first shot starts at 0".into(),
        ),
        _ => {}
    }
    let mut ids = BTreeSet::new();
    for shot in &film.shots {
        if !ids.insert(shot.id.as_str()) {
            add(format!("shots.{}", shot.id), "duplicate shot id".into());
        }
        if shot.end <= shot.start {
            add(
                format!("shots.{}.start", shot.id),
                format!(
                    "{} is not before the next shot or the end ({})",
                    shot.start, shot.end
                ),
            );
        }
        if let Some(m) = &shot.mov {
            for pose in [&m.from, &m.to] {
                if !film.poses.contains_key(pose) {
                    add(
                        format!("shots.{}.move", shot.id),
                        format!(
                            "no pose `{pose}`{}",
                            suggest(pose, film.poses.keys().map(String::as_str))
                        ),
                    );
                }
            }
        }
        for (j, title) in shot.titles.iter().enumerate() {
            if !TITLE_STYLES.contains(&title.style.as_str()) {
                add(
                    format!("shots.{}.titles[{j}].style", shot.id),
                    format!(
                        "`{}` is not one of {}{}",
                        title.style,
                        TITLE_STYLES.join(", "),
                        suggest(&title.style, TITLE_STYLES.iter().copied())
                    ),
                );
            }
        }
        for (j, lift) in shot.lifts.iter().enumerate() {
            let Some(anchors) = anchors.filter(|a| !a.lenient) else { break };
            if !anchors.boxes.contains_key(&lift.anchor) {
                add(
                    format!("shots.{}.lifts[{j}].anchor", shot.id),
                    format!(
                        "no anchor `{}` in the copy{}",
                        lift.anchor,
                        suggest(&lift.anchor, anchors.boxes.keys().map(String::as_str))
                    ),
                );
            }
        }
    }
    for (name, (extends, _)) in &film.poses {
        let mut seen = BTreeSet::from([name.as_str()]);
        let mut next = extends.as_deref();
        while let Some(parent) = next {
            if !film.poses.contains_key(parent) {
                add(
                    format!("poses.{name}.extends"),
                    format!(
                        "no pose `{parent}`{}",
                        suggest(parent, film.poses.keys().map(String::as_str))
                    ),
                );
                break;
            }
            if !seen.insert(parent) {
                add(format!("poses.{name}.extends"), "extends itself".into());
                break;
            }
            next = film.poses[parent].0.as_deref();
        }
        if [
            "camera", "dof", "light", "grade", "window", "shots", "script",
        ]
        .contains(&name.as_str())
            || film.defs.contains_key(name)
        {
            add(
                format!("poses.{name}"),
                "pose names must not shadow state groups, `shots`, `script` or defs".into(),
            );
        }
    }
    for (i, cue) in film.cues.iter().enumerate() {
        if !TRACKS.contains(&cue.track.as_str()) {
            add(
                format!("cues[{i}].track"),
                format!(
                    "`{}` is not one of {}{}",
                    cue.track,
                    TRACKS.join(", "),
                    suggest(&cue.track, TRACKS.iter().copied())
                ),
            );
        }
    }
    let mut action_ids = BTreeSet::new();
    for (i, action) in film.actions.iter().enumerate() {
        if let Some(id) = &action.id
            && !action_ids.insert(id.as_str())
        {
            add(
                format!("script.actions[{i}].id"),
                format!("duplicate id `{id}`"),
            );
        }
    }

    let lenient = Anchors {
        lenient: true,
        ..Default::default()
    };
    let anchors = anchors.unwrap_or(&lenient);
    let params = match film.resolve_params(&BTreeMap::new()) {
        Ok(p) => p,
        Err(p) => {
            out.push(p);
            return out;
        }
    };
    let mut seen: BTreeSet<(String, String)> =
        out.iter().map(|p| (p.at.clone(), p.msg.clone())).collect();
    let mut note = |p: Problem, out: &mut Vec<Problem>| {
        if seen.insert((p.at.clone(), p.msg.clone())) {
            out.push(p);
        }
    };
    // Every frame and a sample just inside each shot's end, where an ease that is not
    // clamped would show.
    let mut times: Vec<f64> = (0..film.frame_count()).map(|f| f as f64 / FPS).collect();
    times.extend(film.shots.iter().map(|s| (s.end - 1e-6).max(s.start)));
    for t in times {
        if let Err(p) = state_at(film, t, &params, anchors) {
            note(p, &mut out);
        }
        if out.len() >= 20 {
            return out;
        }
    }
    if let Err(p) = cues(film, &params, anchors) {
        note(p, &mut out);
    }
    if let Err(p) = script_at(film, film.duration, &params, anchors) {
        note(p, &mut out);
    }
    out
}
