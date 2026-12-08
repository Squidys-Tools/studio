use film::{Anchors, Film, cues};
use sound::compare::compare_channels;
use sound::dsp::{BiquadKind, Channels, SAMPLE_RATE};
use sound::impulse::reverb_impulse;
use sound::mixer::clip_curve;
use sound::nodes::{DynamicsCompressor, convolve_normalized, process_biquad, process_wave_shaper};
use sound::params::{VoicedStem, resolve_sound_params};
use sound::probe_signals::{
    compressor_probe_input, convolver_probe_input, limiter_probe_input, noise_probe_input,
    shaper_probe_input,
};
use sound::render::render_all_stems;
use sound::wav::read_wav;
use std::collections::BTreeMap;
use std::path::Path;

fn fixture(name: &str) -> Channels {
    read_wav(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/sound/chromium")
            .join(name),
    )
    .unwrap_or_else(|error| panic!("{name}: {error}"))
    .channels
}

fn assert_chromium_null(name: &str, candidate: &Channels, residual_rms_dbfs: f64, null_db: f64) {
    let reference = fixture(name);
    let comparison = compare_channels(name, "rust", &reference, candidate, SAMPLE_RATE).unwrap();
    assert_eq!(comparison.offset_samples, 0, "{name}: offset is not zero");
    assert!(
        comparison.residual_rms_dbfs <= residual_rms_dbfs,
        "{name}: residual RMS {:.1} dBFS, null {:.1} dB (limit {residual_rms_dbfs}/{null_db})",
        comparison.residual_rms_dbfs,
        comparison.null_db,
    );
    assert!(
        comparison.null_db <= null_db,
        "{name}: residual RMS {:.1} dBFS, null {:.1} dB (limit {residual_rms_dbfs}/{null_db})",
        comparison.residual_rms_dbfs,
        comparison.null_db,
    );
}

#[test]
fn compressor_matches_chromium() {
    let input = compressor_probe_input();
    let mut glue = DynamicsCompressor::new(SAMPLE_RATE, -26.0, 12.0, 1.6, 0.003, 0.25);
    assert_chromium_null("compressor.wav", &glue.process(&input), -120.0, -120.0);
}

#[test]
fn limiter_matches_chromium() {
    let input = limiter_probe_input();
    let mut limiter = DynamicsCompressor::new(SAMPLE_RATE, -1.3, 0.0, 20.0, 0.0005, 0.08);
    assert_chromium_null("limiter.wav", &limiter.process(&input), -140.0, -140.0);
}

#[test]
fn convolver_matches_chromium() {
    let input = convolver_probe_input();
    let impulse = reverb_impulse(SAMPLE_RATE).to_vec();
    let out = convolve_normalized(&input, &impulse, SAMPLE_RATE);
    assert_chromium_null("convolver.wav", &out, -110.0, -85.0);
}

#[test]
fn biquads_match_chromium() {
    let input = noise_probe_input(24000);
    let high: Channels = input
        .iter()
        .map(|channel| process_biquad(channel, BiquadKind::Highpass, 22.0, 1.0, SAMPLE_RATE))
        .collect();
    let out: Channels = high
        .iter()
        .map(|channel| process_biquad(channel, BiquadKind::Lowpass, 5200.0, 1.0, SAMPLE_RATE))
        .collect();
    assert_chromium_null("biquads.wav", &out, -80.0, -65.0);
}

#[test]
fn waveshaper_matches_chromium() {
    let input = shaper_probe_input();
    let curve = clip_curve();
    let out: Channels = input
        .iter()
        .map(|channel| process_wave_shaper(channel, &curve))
        .collect();
    assert_chromium_null("waveshaper.wav", &out, -135.0, -135.0);
}

fn stem_slice(stem: VoicedStem, start_seconds: f64, seconds: f64) -> Channels {
    let text = include_str!("../../../fixtures/film/inkling.film.json");
    let film = Film::from_json(text).unwrap();
    let params = resolve_sound_params(&film, &BTreeMap::new());
    let anchors = Anchors {
        lenient: true,
        ..Anchors::default()
    };
    let cue_list = cues(&film, &params, &anchors).unwrap();
    let stems = render_all_stems(&film, &params, &anchors, &cue_list).unwrap();
    let channels = stems.get(&stem).unwrap();
    let start = (start_seconds * SAMPLE_RATE as f64).round() as usize;
    let frames = (seconds * SAMPLE_RATE as f64).round() as usize;
    channels
        .iter()
        .map(|channel| channel[start..start + frames].to_vec())
        .collect()
}

#[test]
fn trailer_stem_slices_match_chromium() {
    let pull = stem_slice(VoicedStem::Pull, 4.0, 0.5);
    assert_chromium_null("pull-slice.wav", &pull, -130.0, -100.0);
    let swell = stem_slice(VoicedStem::Swell, 26.5, 0.5);
    assert_chromium_null("swell-slice.wav", &swell, -130.0, -100.0);
}
