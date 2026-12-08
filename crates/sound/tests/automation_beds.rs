mod common;

use common::{anchors, test_film};
use film::Film;
use sound::automation::{
    CONTROL_RATE, audio_probe, camera_speed_curve, curve_length, follow_asymmetric, pull_curves,
    sample_curve, swell_curves, swell_openness_curve, time_at,
};
use sound::beds::{render_pull_stem, render_room_stem, render_swell_stem};
use sound::dsp::{BiquadKind, SAMPLE_RATE, filter_constant};
use sound::engine::automation;
use sound::params::resolve_sound_params;
use std::collections::BTreeMap;

fn crossing(curve: &[f32], threshold: f32, rising: bool) -> f64 {
    for i in CONTROL_RATE as usize..curve.len() {
        if (rising && curve[i] >= threshold) || (!rising && curve[i] <= threshold) {
            return (i - CONTROL_RATE as usize) as f64 / CONTROL_RATE as f64;
        }
    }
    f64::INFINITY
}
fn step_up(seconds: f64) -> Vec<f32> {
    let mut target = vec![0.0; (seconds * CONTROL_RATE as f64).round() as usize];
    target[CONTROL_RATE as usize..].fill(1.0);
    target
}
fn step_down(seconds: f64) -> Vec<f32> {
    let mut target = vec![1.0; (seconds * CONTROL_RATE as f64).round() as usize];
    target[CONTROL_RATE as usize..].fill(0.0);
    target
}

#[test]
fn follow_asymmetric_reference_timing_and_steady_state() {
    let up = follow_asymmetric(&step_up(4.0), 0.333 / 3.0, 2.0 / 3.0, 0.0);
    assert!(crossing(&up, 0.95, true) > 0.2);
    assert!(crossing(&up, 0.95, true) < 0.45);
    let down = follow_asymmetric(&step_down(8.0), 0.333 / 3.0, 2.0 / 3.0, 1.0);
    assert!(crossing(&down, 0.05, false) > 1.6);
    assert!(crossing(&down, 0.05, false) < 2.6);

    let up = follow_asymmetric(&step_up(6.0), 0.333 / 3.0, 2.0 / 3.0, 0.0);
    let down = follow_asymmetric(&step_down(6.0), 0.333 / 3.0, 2.0 / 3.0, 1.0);
    assert!(crossing(&up, 0.5, true) < crossing(&down, 0.5, false) / 3.0);

    let out = follow_asymmetric(&vec![0.4; CONTROL_RATE as usize], 0.1, 0.1, 0.4);
    assert!((out.last().unwrap() - 0.4).abs() < 1e-4);
}

fn params() -> BTreeMap<String, f64> {
    let film = test_film();
    resolve_sound_params(&film, &BTreeMap::new())
}

#[test]
fn pull_curves_ride_the_camera() {
    let film = test_film();
    let anchors = anchors();
    let params = params();
    let curves = pull_curves(&film, &params, &anchors).unwrap();
    let length = curve_length(film.duration);
    for i in 0..length {
        let t = time_at(i, length, film.duration);
        if t > 0.5 && t < 3.5 {
            assert!(
                (curves.frequency_hz[i] - 70.0).abs() < 0.05,
                "t {t}: {}",
                curves.frequency_hz[i]
            );
        }
    }

    let mut peak = 0.0f32;
    let mut peak_time = 0.0;
    for i in 0..length {
        if curves.frequency_hz[i] > peak {
            peak = curves.frequency_hz[i];
            peak_time = time_at(i, length, film.duration);
        }
    }
    let cutoff = params["pullCutoff"] as f32;
    assert!(peak > cutoff * 0.5);
    assert!(peak <= cutoff * 1.001);
    assert!(peak_time > 4.0 && peak_time < 12.5, "peak time {peak_time}");
    for hz in &curves.frequency_hz {
        assert!(*hz >= 69.9 && *hz <= cutoff * 1.001);
    }

    let at =
        |t: f64| curves.frequency_hz[((t / film.duration) * (length - 1) as f64).round() as usize];
    assert!(at(13.0) > at(11.0) * 0.5);
    assert!((at(31.5) - 70.0).abs() < 0.5, "at31.5 {}", at(31.5));

    let speed = camera_speed_curve(&film, &params, &anchors).unwrap();
    let speed_at = |t: f64| speed[((t / film.duration) * (length - 1) as f64).round() as usize];
    assert_eq!(speed_at(2.0), 0.0);
    assert_eq!(speed_at(20.0), 0.0);
    assert!(speed_at(8.0) > 100.0);

    let again = pull_curves(&film, &params, &anchors).unwrap();
    assert_eq!(curves.frequency_hz, again.frequency_hz);
    assert_eq!(curves.gain, again.gain);
}

#[test]
fn swell_curves_open_toward_the_title_gradually() {
    let film = test_film();
    let params = params();
    let openness = swell_openness_curve(&film, &params, &anchors()).unwrap();
    let length = curve_length(film.duration);
    let mut peak = 0.0f32;
    let mut peak_time = 0.0;
    for i in 0..length {
        if openness[i] > peak {
            peak = openness[i];
            peak_time = time_at(i, length, film.duration);
        }
    }
    assert!(peak > 0.5);
    assert!(
        peak_time > 25.0 && peak_time < 31.0,
        "peak time {peak_time}"
    );

    let (curves, _) = swell_curves(&film, &params, &anchors()).unwrap();
    let mut steepest = 0.0f32;
    for i in 1..curves.gain.len() {
        steepest = steepest.max((curves.gain[i] - curves.gain[i - 1]) * CONTROL_RATE as f32);
    }
    assert!(steepest < 1.2, "steepest {steepest}");
}

#[test]
fn sample_curve_endpoints_interpolation_and_length() {
    let curve: Vec<f32> = (0..241).map(|i| i as f32 / 240.0).collect();
    let samples = sample_curve(&curve, 1.0, 0.0, 1.0, 3);
    assert!((samples[0] - 0.0).abs() < 1e-5);
    assert!((samples[2] - 1.0).abs() < 1e-5);
    let samples = sample_curve(&curve, 1.0, 0.1, 0.2, 11);
    assert!((samples[5] - 0.15).abs() < 0.01);
    assert_eq!(sample_curve(&vec![0.0; 10], 1.0, 0.0, 1.0, 7).len(), 7);
}

#[test]
fn audio_probe_moves_only_with_camera_or_title_inputs() {
    // The synthetic storyboard interpolates target and distance along the same linear path,
    // so a distance scale is exactly normalised away. The real trailer's pull also changes
    // elevation and azimuth, which is the camera-path shape the probe exists to capture.
    let film = Film::from_json(include_str!("../../../fixtures/film/inkling.film.json")).unwrap();
    let params = resolve_sound_params(&film, &BTreeMap::new());
    let base = audio_probe(&film, &params, &anchors()).unwrap();
    let mut moved = params.clone();
    *moved.get_mut("pullDistance").unwrap() += 200.0;
    let probe_moved = audio_probe(&film, &moved, &anchors()).unwrap();
    assert_ne!(probe_moved, base);
    for key in [
        "ticksLevel",
        "masterGain",
        "pullPitch",
        "swellCutoff",
        "roomCutoff",
        "keysSend",
    ] {
        let mut changed = params.clone();
        *changed.get_mut(key).unwrap() += 1.0;
        assert_eq!(
            audio_probe(&film, &changed, &anchors()).unwrap(),
            base,
            "{key}"
        );
    }
    assert_eq!(audio_probe(&film, &params, &anchors()).unwrap(), base);
}

#[test]
fn automation_export_matches_lane_contract() {
    let film = test_film();
    let empty = BTreeMap::new();
    let samples = automation(&film, &empty, &anchors(), "pull", "cutoff", 4.0, 12.0, 9).unwrap();
    assert_eq!(samples.len(), 9);
    assert!(
        samples[0] < 120.0 && samples[0] >= 69.0,
        "first {}",
        samples[0]
    );
    assert!(
        automation(&film, &empty, &anchors(), "room", "cutoff", 0.0, 1.0, 8)
            .unwrap()
            .is_empty()
    );
    assert!(
        automation(&film, &empty, &anchors(), "pull", "bogus", 0.0, 1.0, 8)
            .unwrap()
            .is_empty()
    );
    let samples = automation(
        &film,
        &empty,
        &anchors(),
        "pull",
        "cameraSpeed",
        6.0,
        8.0,
        5,
    )
    .unwrap();
    assert_eq!(samples.len(), 5);
    assert!(samples.iter().fold(0.0f32, |m, x| m.max(*x)) > 0.0);
}

fn peak_in(channels: &[Vec<f32>], t0: f64, t1: f64) -> f32 {
    let mut peak = 0.0f32;
    for channel in channels {
        let end = ((t1 * SAMPLE_RATE as f64).round() as usize).min(channel.len());
        for i in (t0 * SAMPLE_RATE as f64).round() as usize..end {
            peak = peak.max(channel[i].abs());
        }
    }
    peak
}

#[test]
fn pull_bed_is_silent_at_rest_loud_during_move_and_deterministic() {
    let film = test_film();
    let params = params();
    let stem = render_pull_stem(&film, &params, &anchors(), SAMPLE_RATE).unwrap();
    assert_eq!(peak_in(&stem, 0.5, 3.5), 0.0);
    assert!(peak_in(&stem, 6.0, 11.0) > 0.1);
    assert!(peak_in(&stem, 13.0, 16.0) < 1e-3);
    assert_eq!(peak_in(&stem, 17.0, 20.0), 0.0);
    let again = render_pull_stem(&film, &params, &anchors(), SAMPLE_RATE).unwrap();
    assert_eq!(stem, again);

    let hf = filter_constant(
        &stem[0],
        BiquadKind::Highpass,
        300.0,
        std::f64::consts::FRAC_1_SQRT_2,
        SAMPLE_RATE,
    );
    let energy = |t0: f64, t1: f64| {
        ((t0 * SAMPLE_RATE as f64).round() as usize..(t1 * SAMPLE_RATE as f64).round() as usize)
            .map(|i| (hf[i] as f64).powi(2))
            .sum::<f64>()
    };
    assert!(energy(6.0, 8.0) > energy(4.2, 5.0) * 10.0);

    let mut bright_params = params.clone();
    bright_params.insert("pullCutoff".into(), 5000.0);
    let dark = pull_curves(&film, &params, &anchors()).unwrap();
    let bright = pull_curves(&film, &bright_params, &anchors()).unwrap();
    let dark_peak = dark.frequency_hz.iter().fold(0.0f32, |m, x| m.max(*x));
    let bright_peak = bright.frequency_hz.iter().fold(0.0f32, |m, x| m.max(*x));
    assert!(dark_peak > 400.0);
    assert!(bright_peak > dark_peak * 5.0);
    assert!((dark.frequency_hz[0] - 70.0).abs() < 0.05);
}

#[test]
fn swell_and_room_beds_have_their_reference_shapes() {
    let film = test_film();
    let params = params();
    let stem = render_swell_stem(&film, &params, &anchors(), SAMPLE_RATE).unwrap();
    let energy = |t0: f64, t1: f64| {
        ((t0 * SAMPLE_RATE as f64).round() as usize..(t1 * SAMPLE_RATE as f64).round() as usize)
            .map(|i| (stem[0][i] as f64).powi(2))
            .sum::<f64>()
    };
    assert!(energy(27.0, 31.0) > energy(1.0, 5.0) * 2.0);
    assert!(peak_in(&stem, 0.0, 32.0) > 0.01);
    assert_eq!(
        stem,
        render_swell_stem(&film, &params, &anchors(), SAMPLE_RATE).unwrap()
    );

    let room = render_room_stem(&film, &params, SAMPLE_RATE);
    assert_eq!(room.len(), 2);
    assert!(peak_in(&room, 1.0, 3.0) > 0.001);
    assert!(peak_in(&room, 1.0, 3.0) < 0.2);
    assert!(peak_in(&room, 28.0, 31.0) > 0.001);
    assert_ne!(room[0], room[1]);
    assert_eq!(room, render_room_stem(&film, &params, SAMPLE_RATE));
}
