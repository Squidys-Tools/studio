//! A film as data. JSON on disk; every value is a number, an expression string, or a
//! two-element array for vectors. Keys into the frame state are flat dotted paths.

use crate::expr::{self, Expr};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub const FPS: f64 = 24.0;

/// Every scalar in the frame state. Vectors are split into `.x` and `.y`.
pub const SCALARS: &[&str] = &[
    "camera.focalLength",
    "camera.distance",
    "camera.elevation",
    "camera.azimuth",
    "camera.roll",
    "camera.target.x",
    "camera.target.y",
    "dof.focusDistance",
    "dof.blur",
    "light.centre.x",
    "light.centre.y",
    "light.sigma",
    "light.edge",
    "light.peak",
    "grade.exposure",
    "grade.bloom",
    "grade.shoulder",
    "grade.vignette",
    "grade.grain",
    "grade.fade",
    "window.subpixel",
    "window.glassSheen",
    "window.lift",
    "twinTime",
];
pub const VECTORS: &[&str] = &["camera.target", "light.centre"];
pub const TRACKS: &[&str] = &["ticks", "keys", "ink", "pull", "swell", "room"];
pub const TITLE_STYLES: &[&str] = &["headline", "url", "caption"];

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum RawValue {
    Num(f64),
    Expr(String),
    Vec(Vec<RawValue>),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Param {
    #[serde(default)]
    pub label: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFilm {
    id: String,
    #[serde(default)]
    title: String,
    duration: f64,
    #[serde(default)]
    params: BTreeMap<String, Param>,
    #[serde(default)]
    defs: BTreeMap<String, RawValue>,
    base: BTreeMap<String, RawValue>,
    #[serde(default)]
    modifiers: BTreeMap<String, RawValue>,
    #[serde(default)]
    poses: BTreeMap<String, BTreeMap<String, RawValue>>,
    shots: Vec<RawShot>,
    #[serde(default)]
    cues: Vec<RawCue>,
    #[serde(default)]
    script: RawScript,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawShot {
    id: String,
    #[serde(default)]
    name: Option<String>,
    start: f64,
    #[serde(default)]
    pose: Option<String>,
    #[serde(default, rename = "move")]
    mov: Option<RawMove>,
    #[serde(default)]
    defs: BTreeMap<String, RawValue>,
    #[serde(default)]
    set: BTreeMap<String, RawValue>,
    #[serde(default)]
    titles: Vec<RawTitle>,
    #[serde(default)]
    lifts: Vec<RawLift>,
    rain: Option<RawValue>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMove {
    from: String,
    to: String,
    k: RawValue,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTitle {
    text: String,
    opacity: RawValue,
    style: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLift {
    anchor: String,
    height: RawValue,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCue {
    at: RawValue,
    track: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    gain: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScript {
    #[serde(default)]
    pointer: Option<RawValue>,
    #[serde(default)]
    actions: Vec<RawAction>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAction {
    #[serde(default)]
    id: Option<String>,
    at: RawValue,
    #[serde(rename = "do")]
    kind: String,
    #[serde(default)]
    to: Option<RawValue>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    cps: Option<f64>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    by: Option<f64>,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default = "yes")]
    cues: bool,
}

fn yes() -> bool {
    true
}

/// Scalar path to expression, remembering which vectors were written whole, so errors
/// can name the key as written (`camera.target`, not `camera.target.x`).
#[derive(Clone, Debug, Default)]
pub struct Fields {
    pub exprs: BTreeMap<String, Expr>,
    pub whole: BTreeSet<String>,
}

impl std::ops::Deref for Fields {
    type Target = BTreeMap<String, Expr>;
    fn deref(&self) -> &Self::Target {
        &self.exprs
    }
}

impl Fields {
    /// The key the author wrote for `path`.
    pub fn written<'a>(&self, path: &'a str) -> &'a str {
        match path.rsplit_once('.') {
            Some((parent, "x" | "y")) if self.whole.contains(parent) => parent,
            _ => path,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Move {
    pub from: String,
    pub to: String,
    pub k: Expr,
}

#[derive(Clone, Debug)]
pub struct Title {
    pub text: String,
    pub opacity: Expr,
    pub style: String,
}

/// Raises a copy's `data-anchor` element off the window by `height` pt.
#[derive(Clone, Debug)]
pub struct Lift {
    pub anchor: String,
    pub height: Expr,
}

#[derive(Clone, Debug)]
pub struct Shot {
    pub id: String,
    pub name: String,
    pub start: f64,
    /// The next shot's start, or the film's duration.
    pub end: f64,
    pub mov: Option<Move>,
    pub defs: BTreeMap<String, Expr>,
    pub set: Fields,
    pub titles: Vec<Title>,
    pub lifts: Vec<Lift>,
    /// How hard it rains over the window, from 0 to 1.
    pub rain: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct Cue {
    pub at: Expr,
    pub track: String,
    pub note: Option<String>,
    pub gain: Option<f64>,
}

#[derive(Clone, Debug)]
pub enum ActionKind {
    Pointer {
        to: Expr,
        duration: f64,
    },
    Click {
        target: String,
    },
    Type {
        target: String,
        text: String,
        cps: f64,
    },
    Key {
        key: String,
    },
    Capture {
        url: String,
        title: String,
    },
    Scroll {
        target: String,
        by: f64,
        duration: f64,
    },
    Navigate {
        hash: String,
    },
}

#[derive(Clone, Debug)]
pub struct Action {
    pub id: Option<String>,
    pub at: Expr,
    pub kind: ActionKind,
    /// Typing and keys make `keys` cues unless this is off.
    pub cues: bool,
}

#[derive(Clone, Debug)]
pub struct Film {
    pub id: String,
    pub title: String,
    pub duration: f64,
    pub params: BTreeMap<String, Param>,
    pub defs: BTreeMap<String, Expr>,
    pub base: Fields,
    pub modifiers: Fields,
    /// Pose name to (`extends`, fields by state path).
    pub poses: BTreeMap<String, (Option<String>, Fields)>,
    pub shots: Vec<Shot>,
    pub cues: Vec<Cue>,
    pub pointer: Option<Expr>,
    pub actions: Vec<Action>,
}

/// A load or check error, located by the path of the value that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub at: String,
    pub msg: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.at, self.msg)
    }
}

fn problem(at: impl Into<String>, msg: impl Into<String>) -> Problem {
    Problem {
        at: at.into(),
        msg: msg.into(),
    }
}

fn compile_value(raw: &RawValue, at: &str) -> Result<Expr, Problem> {
    match raw {
        RawValue::Num(n) => Ok(Expr::Num(*n)),
        RawValue::Expr(s) => expr::parse(s).map_err(|e| problem(at, e.to_string())),
        RawValue::Vec(items) => match items.as_slice() {
            [x, y] => Ok(Expr::Vec2(
                Box::new(compile_value(x, at)?),
                Box::new(compile_value(y, at)?),
            )),
            _ => Err(problem(at, "a vector needs exactly two values")),
        },
    }
}

/// Suggest the closest of `options` for a misspelt `name`.
pub fn suggest<'a>(name: &str, options: impl IntoIterator<Item = &'a str>) -> String {
    let best = options
        .into_iter()
        .map(|o| (distance(name, o), o))
        .min_by_key(|(d, _)| *d);
    match best {
        Some((d, o)) if d <= name.len().max(3) / 3 + 1 => format!(" (did you mean `{o}`?)"),
        _ => String::new(),
    }
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Flatten `path: value` into scalar paths, splitting vector fields into `.x` and `.y`.
fn compile_fields(raw: &BTreeMap<String, RawValue>, at: &str) -> Result<Fields, Problem> {
    let mut out = BTreeMap::new();
    let mut whole = BTreeSet::new();
    for (key, value) in raw {
        let here = format!("{at}[\"{key}\"]");
        let expr = compile_value(value, &here)?;
        if VECTORS.contains(&key.as_str()) {
            whole.insert(key.clone());
            let (x, y) = match expr {
                Expr::Vec2(x, y) => (*x, *y),
                other => (
                    Expr::Member(Box::new(other.clone()), "x"),
                    Expr::Member(Box::new(other), "y"),
                ),
            };
            out.insert(format!("{key}.x"), x);
            out.insert(format!("{key}.y"), y);
        } else if SCALARS.contains(&key.as_str()) {
            out.insert(key.clone(), expr);
        } else {
            let all = SCALARS.iter().chain(VECTORS).copied();
            return Err(problem(
                here,
                format!("not a frame state field{}", suggest(key, all)),
            ));
        }
    }
    Ok(Fields { exprs: out, whole })
}

fn compile_defs(
    raw: &BTreeMap<String, RawValue>,
    at: &str,
) -> Result<BTreeMap<String, Expr>, Problem> {
    raw.iter()
        .map(|(k, v)| Ok((k.clone(), compile_value(v, &format!("{at}.{k}"))?)))
        .collect()
}

impl Film {
    pub fn from_json(src: &str) -> Result<Film, Problem> {
        let raw: RawFilm = serde_json::from_str(src).map_err(|e| problem("film", e.to_string()))?;
        let mut shots = Vec::new();
        for (i, s) in raw.shots.iter().enumerate() {
            let at = format!("shots.{}", s.id);
            let end = raw.shots.get(i + 1).map_or(raw.duration, |n| n.start);
            let mov = match (&s.pose, &s.mov) {
                (Some(_), Some(_)) => {
                    return Err(problem(at, "a shot has a `pose` or a `move`, not both"));
                }
                (Some(p), None) => Some(Move {
                    from: p.clone(),
                    to: p.clone(),
                    k: Expr::Num(0.0),
                }),
                (None, Some(m)) => Some(Move {
                    from: m.from.clone(),
                    to: m.to.clone(),
                    k: compile_value(&m.k, &format!("{at}.move.k"))?,
                }),
                (None, None) => None,
            };
            let titles = s
                .titles
                .iter()
                .enumerate()
                .map(|(j, t)| {
                    Ok(Title {
                        text: t.text.clone(),
                        opacity: compile_value(&t.opacity, &format!("{at}.titles[{j}].opacity"))?,
                        style: t.style.clone(),
                    })
                })
                .collect::<Result<_, Problem>>()?;
            let lifts = s
                .lifts
                .iter()
                .enumerate()
                .map(|(j, l)| {
                    Ok(Lift {
                        anchor: l.anchor.clone(),
                        height: compile_value(&l.height, &format!("{at}.lifts[{j}].height"))?,
                    })
                })
                .collect::<Result<_, Problem>>()?;
            let rain = s.rain.as_ref().map(|r| compile_value(r, &format!("{at}.rain"))).transpose()?;
            shots.push(Shot {
                id: s.id.clone(),
                name: s.name.clone().unwrap_or_else(|| s.id.clone()),
                start: s.start,
                end,
                mov,
                defs: compile_defs(&s.defs, &format!("{at}.defs"))?,
                set: compile_fields(&s.set, &format!("{at}.set"))?,
                titles,
                lifts,
                rain,
            });
        }
        let mut poses = BTreeMap::new();
        for (name, fields) in &raw.poses {
            let mut fields = fields.clone();
            let extends = match fields.remove("extends") {
                None => None,
                Some(RawValue::Expr(parent)) => Some(parent),
                Some(_) => {
                    return Err(problem(
                        format!("poses.{name}.extends"),
                        "must name another pose",
                    ));
                }
            };
            poses.insert(
                name.clone(),
                (extends, compile_fields(&fields, &format!("poses.{name}"))?),
            );
        }
        let cues = raw
            .cues
            .iter()
            .enumerate()
            .map(|(i, c)| {
                Ok(Cue {
                    at: compile_value(&c.at, &format!("cues[{i}].at"))?,
                    track: c.track.clone(),
                    note: c.note.clone(),
                    gain: c.gain,
                })
            })
            .collect::<Result<_, Problem>>()?;
        let actions = raw
            .script
            .actions
            .iter()
            .enumerate()
            .map(|(i, a)| compile_action(a, &format!("script.actions[{i}]")))
            .collect::<Result<_, Problem>>()?;
        Ok(Film {
            id: raw.id,
            title: raw.title,
            duration: raw.duration,
            params: raw.params,
            defs: compile_defs(&raw.defs, "defs")?,
            base: compile_fields(&raw.base, "base")?,
            modifiers: compile_fields(&raw.modifiers, "modifiers")?,
            poses,
            shots,
            cues,
            pointer: raw
                .script
                .pointer
                .as_ref()
                .map(|p| compile_value(p, "script.pointer"))
                .transpose()?,
            actions,
        })
    }

    pub fn shot_index(&self, t: f64) -> Option<usize> {
        if self.shots.is_empty() {
            return None;
        }
        Some(
            self.shots
                .iter()
                .position(|s| t >= s.start && t < s.end)
                .unwrap_or(self.shots.len() - 1),
        )
    }

    pub fn frame_count(&self) -> usize {
        (self.duration * FPS).round() as usize
    }

    /// Defaults with `overrides` applied. Unknown names are an error, not a silent no-op.
    pub fn resolve_params(
        &self,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, f64>, Problem> {
        for key in overrides.keys() {
            if !self.params.contains_key(key) {
                return Err(problem(
                    format!("params.{key}"),
                    format!(
                        "no such param{}",
                        suggest(key, self.params.keys().map(String::as_str))
                    ),
                ));
            }
        }
        Ok(self
            .params
            .iter()
            .map(|(k, p)| (k.clone(), overrides.get(k).copied().unwrap_or(p.value)))
            .collect())
    }
}

fn compile_action(a: &RawAction, at: &str) -> Result<Action, Problem> {
    let need = |v: Option<&String>, field: &str| {
        v.cloned()
            .ok_or_else(|| problem(at, format!("`{}` needs `{field}`", a.kind)))
    };
    let need_num = |v: Option<f64>, field: &str| {
        v.ok_or_else(|| problem(at, format!("`{}` needs `{field}`", a.kind)))
    };
    // A key another kind of action takes would be silently ignored here.
    let takes: &[&str] = match a.kind.as_str() {
        "pointer" => &["to", "duration"],
        "click" => &["target"],
        "type" => &["target", "text", "cps"],
        "key" => &["key"],
        "capture" => &["url", "title"],
        "scroll" => &["target", "by", "duration"],
        "navigate" => &["hash"],
        _ => &[],
    };
    let present = [
        ("to", a.to.is_some()),
        ("duration", a.duration.is_some()),
        ("target", a.target.is_some()),
        ("text", a.text.is_some()),
        ("cps", a.cps.is_some()),
        ("key", a.key.is_some()),
        ("url", a.url.is_some()),
        ("title", a.title.is_some()),
        ("by", a.by.is_some()),
        ("hash", a.hash.is_some()),
    ];
    if let Some((stray, _)) = present
        .iter()
        .find(|(k, here)| *here && !takes.is_empty() && !takes.contains(k))
    {
        return Err(problem(
            format!("{at}.{stray}"),
            format!(
                "a `{}` action has no `{stray}` (it takes {})",
                a.kind,
                takes.join(", ")
            ),
        ));
    }
    let kind = match a.kind.as_str() {
        "pointer" => ActionKind::Pointer {
            to: compile_value(
                a.to.as_ref()
                    .ok_or_else(|| problem(at, "`pointer` needs `to`"))?,
                &format!("{at}.to"),
            )?,
            duration: a.duration.unwrap_or(0.0),
        },
        "click" => ActionKind::Click {
            target: need(a.target.as_ref(), "target")?,
        },
        "type" => ActionKind::Type {
            target: need(a.target.as_ref(), "target")?,
            text: need(a.text.as_ref(), "text")?,
            cps: need_num(a.cps, "cps")?,
        },
        "key" => ActionKind::Key {
            key: need(a.key.as_ref(), "key")?,
        },
        "capture" => ActionKind::Capture {
            url: need(a.url.as_ref(), "url")?,
            title: a.title.clone().unwrap_or_default(),
        },
        "scroll" => ActionKind::Scroll {
            target: need(a.target.as_ref(), "target")?,
            by: need_num(a.by, "by")?,
            duration: a.duration.unwrap_or(0.0),
        },
        "navigate" => ActionKind::Navigate {
            hash: need(a.hash.as_ref(), "hash")?,
        },
        other => {
            let kinds = [
                "pointer", "click", "type", "key", "capture", "scroll", "navigate",
            ];
            return Err(problem(
                format!("{at}.do"),
                format!("unknown action `{other}`{}", suggest(other, kinds)),
            ));
        }
    };
    Ok(Action {
        id: a.id.clone(),
        at: compile_value(&a.at, &format!("{at}.at"))?,
        kind,
        cues: a.cues,
    })
}
