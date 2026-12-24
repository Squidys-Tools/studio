use film::{Anchors, Film, Problem, state_at};
use std::collections::BTreeMap;

// The score's continuous motion, as pure curves over film time. Control rate is high
// enough that the automation is zipperless.
pub const CONTROL_RATE: u32 = 240;

pub fn curve_length(duration: f64) -> usize {
    (duration * CONTROL_RATE as f64).ceil() as usize + 1
}

/// Control-rate times for a curve of `length` points spanning `duration`, endpoints exact.
pub fn time_at(index: usize, length: usize, duration: f64) -> f64 {
    index as f64 / (length - 1) as f64 * duration
}

/// `value` at each control-rate time of a film-long curve, evaluated on every core: these
/// curves span the whole film even when only a short span is mixed, and each point reads
/// only the film.
fn sample_film(
    duration: f64,
    value: impl Fn(f64) -> Result<f32, Problem> + Sync,
) -> Result<Vec<f32>, Problem> {
    let length = curve_length(duration);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = length.div_ceil(threads);
    let mut out = vec![0.0; length];
    std::thread::scope(|scope| {
        let value = &value;
        let workers: Vec<_> = out
            .chunks_mut(chunk)
            .enumerate()
            .map(|(n, points)| {
                scope.spawn(move || {
                    for (i, point) in points.iter_mut().enumerate() {
                        *point = value(time_at(n * chunk + i, length, duration))?;
                    }
                    Ok(())
                })
            })
            .collect();
        // Joined in film order, so a bad film reports its earliest problem.
        workers.into_iter().try_for_each(|worker| {
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    })?;
    Ok(out)
}

/// One-pole follower at control rate: fast when the target rises, slow when it falls.
/// Taus are for ~95% settling in three time constants.
pub fn follow_asymmetric(
    target: &[f32],
    attack_tau: f64,
    release_tau: f64,
    initial: f64,
) -> Vec<f32> {
    let mut out = vec![0.0; target.len()];
    let dt = 1.0 / CONTROL_RATE as f64;
    let mut value = initial;
    for (i, item) in out.iter_mut().enumerate() {
        let goal = target[i] as f64;
        let tau = if goal > value {
            attack_tau
        } else {
            release_tau
        };
        value = goal + (value - goal) * (-dt / tau).exp();
        *item = value as f32;
    }
    out
}

const PULL_ATTACK: f64 = 0.333 / 3.0;
const PULL_RELEASE: f64 = 2.0 / 3.0;
const SWELL_TAU: f64 = 0.9;

fn camera_position(frame: &film::Frame) -> [f64; 3] {
    let elevation = frame.get("camera.elevation").to_radians();
    let azimuth = frame.get("camera.azimuth").to_radians();
    let distance = frame.get("camera.distance");
    let ground = elevation.cos() * distance;
    [
        frame.get("camera.target.x") - 720.0 + azimuth.sin() * ground,
        elevation.sin() * distance,
        frame.get("camera.target.y") - 450.0 + azimuth.cos() * ground,
    ]
}

/// Camera speed in pt/s, central difference over one frame.
pub fn camera_speed(
    film: &Film,
    t: f64,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<f64, Problem> {
    let dt = 1.0 / film::FPS;
    let a = camera_position(&state_at(film, t - dt / 2.0, params, anchors)?);
    let b = camera_position(&state_at(film, t + dt / 2.0, params, anchors)?);
    Ok(((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt() / dt)
}

/// Raw camera speed in pt/s, sampled at control rate across the film.
pub fn camera_speed_curve(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<Vec<f32>, Problem> {
    sample_film(film.duration, |t| {
        Ok(camera_speed(film, t, params, anchors)? as f32)
    })
}

/// Camera speed normalised to the film's fastest move and slew-limited. Values under
/// 1e-4 snap exactly to zero so the pull is silent when the camera rests.
fn camera_unit_curve(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<Vec<f32>, Problem> {
    let speed = camera_speed_curve(film, params, anchors)?;
    let fastest = speed.iter().fold(0.0f32, |m, v| m.max(*v));
    let mut target = vec![0.0; speed.len()];
    if fastest > 0.0 {
        for i in 0..speed.len() {
            target[i] = speed[i] / fastest;
        }
    }
    let mut followed = follow_asymmetric(&target, PULL_ATTACK, PULL_RELEASE, 0.0);
    for item in &mut followed {
        if *item < 1e-4 {
            *item = 0.0;
        }
    }
    Ok(followed)
}

#[derive(Clone, Debug)]
pub struct BedCurves {
    pub frequency_hz: Vec<f32>,
    pub gain: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct PullCurves {
    pub frequency_hz: Vec<f32>,
    pub gain: Vec<f32>,
    pub air_hz: Vec<f32>,
    pub unit: Vec<f32>,
}

/// Cutoff sweeps exponentially from the resting 70 Hz up to the cutoff param; air noise
/// tracks it from 100 Hz up to the air param. Gain rides the same follower.
pub fn pull_curves(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<PullCurves, Problem> {
    let unit = camera_unit_curve(film, params, anchors)?;
    let max_hz = 71.0f64.max(params.get("pullCutoff").copied().unwrap_or(450.0));
    let air_max = 101.0f64.max(params.get("pullAir").copied().unwrap_or(400.0));
    let length = unit.len();
    let mut frequency_hz = vec![0.0; length];
    let mut air_hz = vec![0.0; length];
    let mut gain = vec![0.0; length];
    for i in 0..length {
        let u = unit[i] as f64;
        frequency_hz[i] = (70.0 * (max_hz / 70.0).powf(u)) as f32;
        air_hz[i] = (100.0 * (air_max / 100.0).powf(u)) as f32;
        gain[i] = u.powf(1.5) as f32;
    }
    Ok(PullCurves {
        frequency_hz,
        gain,
        air_hz,
        unit,
    })
}

/// How open the swell is: a slow film-long climb plus the titles' opacity, slewed so the
/// opening is always gradual.
pub fn swell_openness_curve(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<Vec<f32>, Problem> {
    let target = sample_film(film.duration, |t| {
        let state = state_at(film, t, params, anchors)?;
        let titles = state
            .titles
            .iter()
            .fold(0.0f64, |m, title| m.max(title.opacity));
        let progress = (t / film.duration).min(1.0).powi(2);
        Ok((0.45 * progress + 0.7 * titles).min(1.0) as f32)
    })?;
    Ok(follow_asymmetric(&target, SWELL_TAU, SWELL_TAU, 0.0))
}

/// The swell's low pass sweeps from a resting 90 Hz up to the cutoff param as it opens.
pub fn swell_curves(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<(BedCurves, Vec<f32>), Problem> {
    let unit = swell_openness_curve(film, params, anchors)?;
    let max_hz = 91.0f64.max(params.get("swellCutoff").copied().unwrap_or(800.0));
    let length = unit.len();
    let mut frequency_hz = vec![0.0; length];
    let mut gain = vec![0.0; length];
    for i in 0..length {
        let u = unit[i] as f64;
        frequency_hz[i] = (90.0 * (max_hz / 90.0).powf(u)) as f32;
        gain[i] = u.powf(1.3) as f32;
    }
    Ok((BedCurves { frequency_hz, gain }, unit))
}

/// Linear-interpolated samples of a control-rate curve, endpoints inclusive.
pub fn sample_curve(curve: &[f32], duration: f64, t0: f64, t1: f64, n: usize) -> Vec<f32> {
    let mut out = vec![0.0; n];
    for (i, item) in out.iter_mut().enumerate() {
        let t = t0 + (t1 - t0) * i as f64 / (n - 1).max(1) as f64;
        let position = t / duration * (curve.len() - 1) as f64;
        let index = position.floor().clamp(0.0, (curve.len() - 2) as f64) as usize;
        let frac = (position - index as f64).clamp(0.0, 1.0);
        *item = (curve[index] as f64 * (1.0 - frac) + curve[index + 1] as f64 * frac) as f32;
    }
    out
}

/// A hash of everything outside the sound params that the beds can hear: camera motion,
/// which drives the pull, and title opacity, which opens the swell.
pub fn audio_probe(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<u32, Problem> {
    let unit = {
        // cameraUnitCurve is private in TS but this is the same follower it hashes.
        let speed = camera_speed_curve(film, params, anchors)?;
        let fastest = speed.iter().fold(0.0f32, |m, v| m.max(*v));
        let mut target = vec![0.0; speed.len()];
        if fastest > 0.0 {
            for i in 0..speed.len() {
                target[i] = speed[i] / fastest;
            }
        }
        let mut followed = follow_asymmetric(&target, PULL_ATTACK, PULL_RELEASE, 0.0);
        for item in &mut followed {
            if *item < 1e-4 {
                *item = 0.0;
            }
        }
        followed
    };
    let openness = swell_openness_curve(film, params, anchors)?;
    let step = (unit.len() as f64 / (film.duration * 24.0))
        .floor()
        .max(1.0) as usize;
    let mut hash = 0x811c9dc5u32;
    let mut mix = |value: f32| {
        hash ^= (value as f64 * 1000.0).round() as i32 as u32;
        hash = hash.wrapping_mul(0x01000193);
    };
    for i in (0..unit.len()).step_by(step) {
        mix(unit[i]);
    }
    for i in (0..openness.len()).step_by(step) {
        mix(openness[i]);
    }
    Ok(hash)
}
