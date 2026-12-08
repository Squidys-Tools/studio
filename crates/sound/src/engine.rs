use crate::automation::{camera_speed_curve, pull_curves, sample_curve, swell_curves};
use crate::params::resolve_sound_params;
use film::{Anchors, Film, Problem, eval::CueOut};
use std::collections::BTreeMap;

/// Samples of an automation lane over `[t0, t1]`, endpoints inclusive. Keys per track:
/// pull — `cutoff`, `air`, `gain`, `unit`, `cameraSpeed`; swell — `cutoff`, `gain`,
/// `openness`/`unit`. Unknown keys give an empty array.
pub fn automation(
    film: &Film,
    overrides: &BTreeMap<String, f64>,
    anchors: &Anchors,
    track: &str,
    key: &str,
    t0: f64,
    t1: f64,
    n: usize,
) -> Result<Vec<f32>, Problem> {
    let params = resolve_sound_params(film, overrides);
    let mut curve: Option<Vec<f32>> = None;
    if track == "pull" {
        let curves = pull_curves(film, &params, anchors)?;
        curve = match key {
            "cutoff" => Some(curves.frequency_hz),
            "air" => Some(curves.air_hz),
            "gain" => Some(curves.gain),
            "unit" => Some(curves.unit),
            _ => None,
        };
    } else if track == "swell" {
        let (curves, unit) = swell_curves(film, &params, anchors)?;
        curve = match key {
            "cutoff" => Some(curves.frequency_hz),
            "gain" => Some(curves.gain),
            "openness" | "unit" => Some(unit),
            _ => None,
        };
    }
    if curve.is_none() && key == "cameraSpeed" {
        curve = Some(camera_speed_curve(film, &params, anchors)?);
    }
    let Some(curve) = curve else {
        return Ok(Vec::new());
    };
    if n == 0 {
        return Ok(Vec::new());
    }
    Ok(sample_curve(&curve, film.duration, t0, t1, n))
}

/// Film times of the cues on one track, sorted — the markers a timeline draws.
pub fn cue_times(cues: &[CueOut], duration: f64, track: &str) -> Vec<f64> {
    let mut times: Vec<f64> = cues
        .iter()
        .filter(|cue| cue.track == track && cue.at >= 0.0 && cue.at <= duration)
        .map(|cue| cue.at)
        .collect();
    times.sort_by(f64::total_cmp);
    times
}
