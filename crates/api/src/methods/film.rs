//! `film.*`: the `film` command's commands, on films the session caches. Each result's
//! `text` is what the `film` command prints, because both run the same code.

use crate::registry::{Ctx, Failure, Registry};
use film::cli;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A problem with a film, located by the path of the value that failed.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Problem {
    pub at: String,
    pub msg: String,
}

fn problems(ps: &[film::Problem]) -> Vec<Problem> {
    ps.iter()
        .map(|p| Problem {
            at: p.at.clone(),
            msg: p.msg.clone(),
        })
        .collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmParams {
    /// The film's path, relative to the root.
    pub film: String,
}

// ---------------------------------------------------------------- show

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowParams {
    pub film: String,
    /// Dotted paths, as `film show` takes them: `base`, `poses.hero`, `cues[track=ticks]`.
    /// Without any, the outline.
    #[serde(default)]
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PathValue {
    pub path: String,
    pub value: Value,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ShowResult {
    pub text: String,
    /// The value at each path; a filter gives one per item it picks. Absent for the
    /// outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<PathValue>>,
}

// ---------------------------------------------------------------- timeline

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ShotSpan {
    pub id: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ActionSpan {
    /// Its place in `script.actions`.
    pub index: usize,
    #[serde(rename = "do")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub at: f64,
    pub end: f64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CueTime {
    /// Its place in `cues`.
    pub index: usize,
    pub at: f64,
    pub track: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TimelineResult {
    pub text: String,
    /// The film's length in seconds.
    pub duration: f64,
    /// Frames per second: frame `i` shows time `i / fps`.
    pub fps: f64,
    pub shots: Vec<ShotSpan>,
    pub actions: Vec<ActionSpan>,
    /// The film's own cues; the `keys` cues typing adds are in `text`.
    pub cues: Vec<CueTime>,
}

// ---------------------------------------------------------------- look

/// One time in seconds, or several.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged, expecting = "a time in seconds, or a list of them")]
pub enum Times {
    One(f64),
    Many(Vec<f64>),
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookParams {
    pub film: String,
    pub t: Times,
    /// Field prefixes, as `film look` takes them: `camera`, `dof`, `titles`, `script`.
    /// Without any, every field and the titles.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Title {
    pub text: String,
    pub opacity: f64,
    pub style: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ScriptAt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<[f64; 2]>,
    pub typed: BTreeMap<String, String>,
    pub scroll: BTreeMap<String, f64>,
    /// Instant events that have fired, in time order: `click save`, `key Enter`.
    pub fired: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LookFrame {
    pub t: f64,
    pub shot: String,
    /// Flat field paths (`camera.distance`, `camera.target.x`) to values.
    pub values: BTreeMap<String, f64>,
    pub titles: Vec<Title>,
    /// The script's state, when `fields` names `script`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<ScriptAt>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LookResult {
    pub text: String,
    pub frames: Vec<LookFrame>,
}

// ---------------------------------------------------------------- check, diff

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CheckResult {
    pub text: String,
    pub ok: bool,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffParams {
    pub a: String,
    pub b: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiffResult {
    pub text: String,
    /// Nothing differs on screen or in sound.
    pub same: bool,
}

// ---------------------------------------------------------------- apply, shift

/// One edit, as in docs/film-cli.md: `{set, value}`, `{add, value}`, `{rm}` or
/// `{shift, by}`.
#[allow(dead_code)]
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
struct Op {
    set: Option<String>,
    add: Option<String>,
    rm: Option<String>,
    value: Option<Value>,
    shift: Option<f64>,
    by: Option<f64>,
}

/// One op, a list of them applied in order, or ops as text (one per line).
#[allow(dead_code)]
#[derive(JsonSchema)]
#[serde(untagged)]
enum OpsSchema {
    One(Op),
    Many(Vec<Op>),
    Text(String),
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyParams {
    pub film: String,
    /// Parsed by the film code, so a bad op is answered as `film apply` answers it.
    #[schemars(with = "OpsSchema")]
    pub ops: Value,
    /// Preview; write nothing.
    #[serde(default)]
    pub dry: bool,
    /// Write even if it adds problems.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShiftParams {
    pub film: String,
    /// Everything at or after this time moves.
    pub t: f64,
    /// Seconds to move it; negative moves earlier.
    pub by: f64,
    #[serde(default)]
    pub dry: bool,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WriteResult {
    pub text: String,
    /// Whether the file was written.
    pub written: bool,
    /// Every problem the film has after the edits.
    pub problems: Vec<Problem>,
    /// Those it did not have before (written only with `force`).
    #[serde(rename = "newProblems")]
    pub new_problems: Vec<Problem>,
    /// Ops for `film.apply`, as text, that take the film back to what it was before. Empty
    /// when nothing changed.
    pub undo: String,
}

// ---------------------------------------------------------------- adjust

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjustParams {
    pub film: String,
    /// The time in seconds the values are for.
    pub t: f64,
    /// Flat field paths, as `film.look` gives them, to the values they should have at `t`.
    pub values: BTreeMap<String, f64>,
    /// Preview; write nothing.
    #[serde(default)]
    pub dry: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct AdjustResult {
    pub text: String,
    /// Whether the file was written.
    pub written: bool,
    /// What each field reads at `t` now; a param at the end of its range stops short.
    pub values: BTreeMap<String, f64>,
    /// Ops for `film.apply`, as text, that take the film back to what it was before. Empty
    /// when nothing changed.
    pub undo: String,
}

// ---------------------------------------------------------------- params

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ParamInfo {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub label: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ParamsResult {
    pub text: String,
    pub params: BTreeMap<String, ParamInfo>,
}

/// Text rather than JSON, so a client that keeps maps in no order gives back every key in
/// its place.
fn undo(ops: &[Value]) -> String {
    match ops {
        [] => String::new(),
        ops => Value::from(ops).to_string(),
    }
}

fn written(c: cli::Committed) -> (WriteResult, bool) {
    let w = c.written;
    (
        WriteResult {
            text: c.text,
            written: c.written,
            problems: problems(&c.problems),
            new_problems: problems(&c.new),
            undo: undo(&c.undo),
        },
        w,
    )
}

pub fn add(r: &mut Registry) {
    r.add(
        "film.show",
        "the film's outline, or the values at paths (`film show`)",
        |cx: &Ctx, p: ShowParams| {
            let (_, loaded) = cx.session.film(&p.film)?;
            let shown = cli::show_film(&loaded, &p.paths.unwrap_or_default())?;
            Ok::<_, Failure>(ShowResult {
                text: shown.text,
                values: shown.values.map(|vs| {
                    vs.into_iter()
                        .map(|(path, value)| PathValue { path, value })
                        .collect()
                }),
            })
        },
    );
    r.add(
        "film.timeline",
        "shots, script actions and cues with resolved times (`film timeline`)",
        |cx: &Ctx, p: FilmParams| {
            let (_, loaded) = cx.session.film(&p.film)?;
            let t = cli::timeline_of(&loaded)?;
            let film = cli::need(&loaded.film)?;
            Ok::<_, Failure>(TimelineResult {
                text: t.text,
                duration: film.duration,
                fps: film::FPS,
                shots: t
                    .shots
                    .into_iter()
                    .map(|s| ShotSpan {
                        id: s.id,
                        start: s.start,
                        end: s.end,
                    })
                    .collect(),
                actions: t
                    .actions
                    .into_iter()
                    .map(|a| ActionSpan {
                        index: a.index,
                        kind: a.kind,
                        id: a.id,
                        at: a.at,
                        end: a.end,
                    })
                    .collect(),
                cues: t
                    .cues
                    .into_iter()
                    .map(|c| CueTime {
                        index: c.index,
                        at: c.at,
                        track: c.track,
                        note: c.note,
                        gain: c.gain,
                    })
                    .collect(),
            })
        },
    );
    r.add(
        "film.look",
        "the frame state at times (`film look`)",
        |cx: &Ctx, p: LookParams| {
            let fields = p.fields.unwrap_or_default();
            // As `film look` does: the field prefixes are checked before the film is read.
            cli::check_prefixes(&fields)?;
            let (_, loaded) = cx.session.film(&p.film)?;
            let times = match p.t {
                Times::One(t) => vec![t],
                Times::Many(ts) => ts,
            };
            let times: Vec<String> = times.iter().map(f64::to_string).collect();
            let look = cli::look_at(&loaded, &times.join(","), &fields)?;
            Ok::<_, Failure>(LookResult {
                text: look.text,
                frames: look
                    .frames
                    .into_iter()
                    .map(|f| LookFrame {
                        t: f.t,
                        shot: f.shot,
                        values: f.values,
                        titles: f
                            .titles
                            .into_iter()
                            .map(|t| Title {
                                text: t.text,
                                opacity: t.opacity,
                                style: t.style,
                            })
                            .collect(),
                        script: f.script.map(|s| ScriptAt {
                            pointer: s.pointer,
                            typed: s.typed,
                            scroll: s.scroll,
                            fired: s.fired,
                            route: s.route,
                        }),
                    })
                    .collect(),
            })
        },
    );
    r.add(
        "film.check",
        "every problem, or ok and what changed since the last clean check (`film check`)",
        |cx: &Ctx, p: FilmParams| {
            let (path, loaded) = cx.session.film(&p.film)?;
            let c = cli::check_film(&path, &loaded);
            Ok::<_, Failure>(CheckResult {
                text: c.text,
                ok: c.ok,
                problems: problems(&c.problems),
            })
        },
    );
    r.add(
        "film.diff",
        "what differs between two films, as frames and cues (`film diff`)",
        |cx: &Ctx, p: DiffParams| {
            let (_, a) = cx.session.film(&p.a)?;
            let (_, b) = cx.session.film(&p.b)?;
            let d = cli::diff_films(&a, &b)?;
            Ok::<_, Failure>(DiffResult {
                text: d.text,
                same: d.same,
            })
        },
    );
    r.add(
        "film.apply",
        "apply JSON ops, check, and write unless it adds a problem (`film apply`)",
        |cx: &Ctx, p: ApplyParams| {
            let src = match &p.ops {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let ops = cli::Ops::parse(&src)?;
            cx.session.write_film(&p.film, |path, loaded| {
                Ok(written(cli::apply_ops(path, loaded, &ops, p.dry, p.force)?))
            })
        },
    );
    r.add(
        "film.shift",
        "move everything at or after t by some seconds (`film shift`)",
        |cx: &Ctx, p: ShiftParams| {
            cx.session.write_film(&p.film, |path, loaded| {
                Ok(written(cli::shift_film(
                    path, loaded, p.t, p.by, p.dry, p.force,
                )?))
            })
        },
    );
    r.add(
        "film.adjust",
        "make the frame at t read as given, by changing the values behind it (`film adjust`)",
        |cx: &Ctx, p: AdjustParams| {
            cx.session.write_film(&p.film, |path, loaded| {
                let (c, values) = cli::adjust_film(path, loaded, p.t, &p.values, p.dry)?;
                let written = c.written;
                let result = AdjustResult {
                    text: c.text,
                    written,
                    values,
                    undo: undo(&c.undo),
                };
                Ok((result, written))
            })
        },
    );
    r.add(
        "film.params",
        "the film's params with their ranges",
        |cx: &Ctx, p: FilmParams| {
            let (_, loaded) = cx.session.film(&p.film)?;
            let list = cli::params_list(&loaded)?;
            Ok::<_, Failure>(ParamsResult {
                text: list.text,
                params: list
                    .params
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            ParamInfo {
                                value: v.value,
                                min: v.min,
                                max: v.max,
                                step: v.step,
                                unit: v.unit,
                                label: v.label,
                            },
                        )
                    })
                    .collect(),
            })
        },
    );
}
