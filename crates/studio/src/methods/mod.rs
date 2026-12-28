//! The command API methods that need studio's renderer and scorers, added to the API
//! crate's own: `copy.frame` and `stage.frame` (frames.rs), the jobs `copy.sequence`,
//! `render.start` and `sound.bounce` (work.rs), and `twin.score` here.

pub mod frames;
mod scratch;
pub mod work;

use crate::twin;
use api::{Failure, JobCtx, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Every method: the API crate's and studio's.
pub fn registry() -> Registry {
    let mut r = api::standard();
    add(&mut r);
    r
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TwinScoreParams {
    /// The reference frames: a directory of PNGs, relative to the root.
    pub reference: String,
    /// The candidate frames, as numbered as the reference.
    pub candidate: String,
    /// Extra crops `name=x,y,w,h` in CSS px, as `studio twin score --crop`; one named as a
    /// built-in (`blot`, `eyes`) replaces it.
    #[serde(default)]
    pub crops: Vec<String>,
    /// Device px per CSS px; by default the reference's manifest.json scale, else 1.
    #[serde(default)]
    pub scale: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FrameError {
    pub frame: usize,
    pub error: f64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct OffsetError {
    pub offset: i32,
    pub frames: usize,
    pub mean: f64,
}

/// Mean absolute RGB error (0 to 255) over the frames, at offset 0 unless said.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Metric {
    pub mean: f64,
    pub worst: FrameError,
    pub frames_over10: usize,
    pub top5: Vec<FrameError>,
    pub best_offset: i32,
    pub offsets: Vec<OffsetError>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FrameCounts {
    pub reference: usize,
    pub candidate: usize,
    pub compared: usize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CropScore {
    /// `[x0, y0, x1, y1]` in CSS px.
    pub css_bounds: [f64; 4],
    pub score: Metric,
}

/// The `studio twin score` JSON, with `text`: the summary it prints to stderr.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TwinScore {
    pub text: String,
    pub frames: FrameCounts,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// `candidateIndex-referenceIndex`: offset +1 compares reference frame i with
    /// candidate frame i+1.
    pub offset_convention: String,
    pub whole: Metric,
    pub crops: BTreeMap<String, CropScore>,
}

fn twin_score(job: &JobCtx, p: TwinScoreParams) -> Result<TwinScore, Failure> {
    let mut crops = twin::builtin_crops();
    for text in &p.crops {
        let crop = twin::parse_crop(text)?;
        crops.retain(|c| c.name != crop.name);
        crops.push(crop);
    }
    let root = job.session().root();
    let dir = |d: &str| root.join(d).to_string_lossy().into_owned();
    let report = twin::score_sequences_with(
        &dir(&p.reference),
        &dir(&p.candidate),
        &crops,
        p.scale,
        &|done, of| job.progress(done as u64, of as u64),
    )?;
    // The same JSON the command prints, so the two cannot drift apart.
    let mut score: serde_json::Value =
        serde_json::from_str(&twin::score_json(&report)).map_err(|e| e.to_string())?;
    score["text"] = twin::score_summary(&report).into();
    serde_json::from_value(score).map_err(|e| Failure::new(e.to_string()))
}

pub fn add(r: &mut Registry) {
    frames::add(r);
    work::add(r);
    r.add_job(
        "twin.score",
        "score a candidate frame sequence against a reference (`studio twin score`)",
        twin_score,
    );
}
