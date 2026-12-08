use film::{Anchors, Film};
use serde_json::Value;
use sound::automation::follow_asymmetric;
use sound::dsp::{
    BiquadKind, SAMPLE_RATE, apply_gain_curve, render_glide, render_noise, render_saw,
    render_triangle,
};
use sound::impulse::impulse_buffer;
use sound::loudness::{LoudnessMeter, measure_loudness};
use sound::mixer::{apply_gain_pan, audibility_matrix, clip_curve, gain_pan_factors};
use sound::nodes::{
    DynamicsCompressor, convolve_normalized, process_wave_shaper, stereo_pan,
    wave_shaper_curve_value,
};
use sound::params::{
    VOICED_STEMS, VoicedStem, mixer_param, resolve_sound_params, sound_param_defaults,
};
use sound::prng::{create_prng, hash_seed};
use sound::render::render_film_audio;
use sound::wav::{decode_wav_header, encode_wav};
use std::collections::{BTreeMap, BTreeSet};

fn golden() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/sound/pure.golden.json")).unwrap()
}
fn numbers(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}
fn assert_close(actual: &[f32], expected: &[f64], tolerance: f64) {
    assert_eq!(actual.len(), expected.len());
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!(
            ((*a as f64) - e).abs() <= tolerance,
            "index {i}: actual {a} expected {e}"
        );
    }
}

#[test]
fn pure_math_matches_typescript_golden() {
    let g = golden();
    let mut random = create_prng(g["prngSeed"].as_u64().unwrap() as u32);
    let prng_values: Vec<f64> = (0..16).map(|_| random.next()).collect();
    for (a, e) in prng_values.iter().zip(numbers(&g["prngValues"])) {
        assert!((a - e).abs() < 1e-15, "prng mismatch {a} != {e}");
    }
    for pair in g["hashSeeds"].as_array().unwrap() {
        assert_eq!(
            hash_seed(pair[0].as_str().unwrap()),
            pair[1].as_u64().unwrap() as u32
        );
    }
    assert_close(
        &render_saw(96, 55.0, SAMPLE_RATE)[..32],
        &numbers(&g["saw55"]),
        2e-6,
    );
    assert_close(
        &render_triangle(96, 55.0, SAMPLE_RATE)[..32],
        &numbers(&g["triangle55"]),
        2e-6,
    );
    assert_close(
        &render_glide(64, 100.0, 200.0, SAMPLE_RATE)[..32],
        &numbers(&g["glide"]),
        2e-6,
    );
    assert_close(&render_noise(32, 77), &numbers(&g["noise"]), 2e-6);
    let impulse = impulse_buffer(64.0 / 48000.0, 11, SAMPLE_RATE);
    assert_close(&impulse[0][..32], &numbers(&g["impulse64"][0]), 2e-6);
    assert_close(&impulse[1][..32], &numbers(&g["impulse64"][1]), 2e-6);
    let mut target = vec![0.0; 96];
    for i in 20..96 {
        target[i] = 1.0;
    }
    assert_close(
        &follow_asymmetric(&target, 0.1, 0.8, 0.0),
        &numbers(&g["follow"]),
        2e-6,
    );
    let pcm = [0.0, 0.25, -0.5, 0.9999999, 1.0, -1.0, f32::NAN];
    let bytes = encode_wav(&[&pcm], 48000);
    let expected: Vec<u8> = g["wavMonoBytes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as u8)
        .collect();
    assert_eq!(bytes, expected);
}

#[test]
fn follow_asymmetric_rises_fast_and_falls_slowly() {
    let mut target = vec![0.0; 240 * 4];
    for i in 48..target.len() {
        target[i] = 1.0;
    }
    let out = follow_asymmetric(&target, 0.333 / 3.0, 2.0 / 3.0, 0.0);
    let t95 = (0..out.len()).find(|&i| i >= 48 && out[i] >= 0.95).unwrap() - 48;
    assert!((0.2 * 240.0..=0.45 * 240.0).contains(&(t95 as f64)));
    let mut falling = vec![1.0; 240 * 4];
    for i in 48..falling.len() {
        falling[i] = 0.0;
    }
    let out = follow_asymmetric(&falling, 0.333 / 3.0, 2.0 / 3.0, 1.0);
    let t5 = (0..out.len()).find(|&i| i >= 48 && out[i] <= 0.05).unwrap() - 48;
    assert!((1.6 * 240.0..=2.6 * 240.0).contains(&(t5 as f64)));
}

#[test]
fn cue_scheduling_sorts_filters_seeds_and_defaults_gain() {
    let cues = vec![
        film::eval::CueOut {
            at: 2.0,
            track: "ticks".into(),
            note: None,
            gain: Some(0.5),
        },
        film::eval::CueOut {
            at: 1.0,
            track: "ticks".into(),
            note: None,
            gain: None,
        },
        film::eval::CueOut {
            at: -0.1,
            track: "ticks".into(),
            note: None,
            gain: None,
        },
        film::eval::CueOut {
            at: 1.5,
            track: "keys".into(),
            note: None,
            gain: None,
        },
    ];
    let hits = sound::cues::schedule_cues(&cues, 3.0, "film", VoicedStem::Ticks);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].at, 1.0);
    assert_eq!(hits[0].gain, 1.0);
    assert_eq!(hits[1].gain, 0.5);
    assert_ne!(hits[0].seed, hits[1].seed);
    assert_eq!(hits[0].seed, hash_seed("film:ticks:0"));
    assert_eq!(
        sound::engine::cue_times(&cues, 3.0, "ticks"),
        vec![1.0, 2.0]
    );
    assert_eq!(sound::engine::cue_times(&cues, 3.0, "keys"), vec![1.5]);
    assert!(sound::engine::cue_times(&cues, 3.0, "room").is_empty());
}

#[test]
fn mixer_gain_pan_and_audibility_are_exact() {
    let center = gain_pan_factors(1, 1.0, 0.0);
    assert!((center[0] - 0.5f64.sqrt()).abs() < 1e-15);
    assert!((center[1] - 0.5f64.sqrt()).abs() < 1e-15);
    let hard_left = gain_pan_factors(1, 1.0, -1.0);
    assert!((hard_left[0] - 1.0).abs() < 1e-15 && hard_left[1].abs() < 1e-15);
    let hard_right = gain_pan_factors(1, 1.0, 1.0);
    assert!(hard_right[0].abs() < 1e-15 && (hard_right[1] - 1.0).abs() < 1e-15);
    assert_eq!(gain_pan_factors(2, 0.5, 0.25), [0.5 * 0.75, 0.5]);
    let input = vec![vec![1.0; 4]];
    let panned = apply_gain_pan(&input, 0.5, 0.0);
    assert!((panned[0][0] as f64 - 0.5 * 0.5f64.sqrt()).abs() < 1e-7);
    for pan in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        let [l, r] = gain_pan_factors(1, 1.0, pan);
        assert!((l * l + r * r - 1.0).abs() < 1e-14, "pan {pan}");
    }
    let stereo = apply_gain_pan(&vec![vec![0.25; 2], vec![0.75; 2]], 0.8, 0.0);
    assert!((stereo[0][0] - 0.2).abs() < 1e-7);
    assert!((stereo[1][0] - 0.6).abs() < 1e-7);

    let muted = BTreeSet::from(["keys".to_string()]);
    let empty = BTreeSet::new();
    let matrix = audibility_matrix(&muted, &empty);
    assert_eq!(matrix["keys"], 0.0);
    assert_eq!(matrix["ink"], 1.0);
    let solo = BTreeSet::from(["ink".to_string()]);
    let matrix = audibility_matrix(&muted, &solo);
    assert_eq!(matrix["ink"], 1.0);
    assert_eq!(matrix["keys"], 0.0);
    assert_eq!(matrix["reverb"], 0.0);
    let solo_key = BTreeSet::from(["keys".to_string()]);
    assert_eq!(audibility_matrix(&muted, &solo_key)["keys"], 1.0);
}

#[test]
fn params_defaults_and_classification_match_the_mixer_shape() {
    let defaults = sound_param_defaults();
    for stem in VOICED_STEMS {
        for suffix in ["Level", "Pan", "Send"] {
            assert!(defaults.contains_key(&format!("{}{suffix}", stem.as_str())));
        }
    }
    assert!(defaults.contains_key("reverbLevel"));
    assert!(defaults.contains_key("reverbPan"));
    assert_eq!(defaults["masterGain"], 11.8);
    assert!(mixer_param("masterGain"));
    assert!(mixer_param("inkLevel"));
    assert!(mixer_param("reverbPan"));
    assert!(mixer_param("pullSend"));
    assert!(!mixer_param("pullCutoff"));
    let json = include_str!("../../../fixtures/film/inkling.film.json");
    let film = Film::from_json(json).unwrap();
    let resolved = resolve_sound_params(&film, &BTreeMap::new());
    assert_eq!(resolved["pullCutoff"], 450.0);
    let mut overrides = BTreeMap::new();
    overrides.insert("pullCutoff".to_string(), 900.0);
    assert_eq!(resolve_sound_params(&film, &overrides)["pullCutoff"], 900.0);
}

#[test]
fn wav_header_layout_is_pcm_for_stereo_and_extensible_beyond_it() {
    let zero = [0.0f32; 2];
    let stereo = encode_wav(&[&zero, &zero], 48000);
    let header = decode_wav_header(&stereo).unwrap();
    assert_eq!(
        (
            header.channels,
            header.sample_rate,
            header.bits_per_sample,
            header.format_tag
        ),
        (2, 48000, 24, 1)
    );
    assert_eq!(stereo.len(), 44 + 2 * 2 * 3);
    let surround: Vec<&[f32]> = [
        &zero[..],
        &zero[..],
        &zero[..],
        &zero[..],
        &zero[..],
        &zero[..],
    ]
    .into();
    let bytes = encode_wav(&surround, 48000);
    let header = decode_wav_header(&bytes).unwrap();
    assert_eq!(header.format_tag, 0xfffe);
    assert_eq!(header.channel_mask, 0x3f);
}

#[test]
fn web_audio_nodes_match_known_analytic_responses() {
    use sound::dsp::biquad_coefficients;
    let c = biquad_coefficients(
        BiquadKind::Lowpass,
        1000.0,
        std::f64::consts::FRAC_1_SQRT_2,
        48000,
    );
    let w = 2.0 * std::f64::consts::PI * 1000.0 / 48000.0;
    let (zr, zi) = (w.cos(), -w.sin());
    let (z2r, z2i) = (zr * zr - zi * zi, 2.0 * zr * zi);
    let nr = c.b0 + c.b1 * zr + c.b2 * z2r;
    let ni = c.b1 * zi + c.b2 * z2i;
    let dr = 1.0 + c.a1 * zr + c.a2 * z2r;
    let di = c.a1 * zi + c.a2 * z2i;
    let mag =
        ((nr * dr + ni * di).powi(2) + (ni * dr - nr * di).powi(2)).sqrt() / (dr * dr + di * di);
    assert!((mag - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);

    let input = vec![vec![1.0, 0.0, 0.0, 0.0], vec![0.0; 4]];
    let impulse = vec![vec![0.5, 0.25], vec![0.0; 2]];
    let out = convolve_normalized(&input, &impulse, 48000);
    assert_eq!(out[0].len(), 5);
    assert!((out[0][0] as f64 / out[0][1] as f64 - 2.0).abs() < 1e-6);

    let mono = vec![vec![1.0; 4]];
    let center = stereo_pan(&mono, 0.0);
    assert!((center[0][0] as f64 - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-7);
    let hard = stereo_pan(&mono, -1.0);
    assert_eq!(hard[0][0], 1.0);
    assert_eq!(hard[1][0], 0.0);

    let curve = vec![-0.5f32, -0.25, 0.25, 0.5];
    assert_eq!(wave_shaper_curve_value(-1.0, &curve), -0.5);
    assert!((wave_shaper_curve_value(0.0, &curve) - 0.0).abs() < 1e-7);
    let clip = clip_curve();
    assert_eq!(
        process_wave_shaper(&[2.0], &clip)[0],
        sound::mixer::CLIP_CEILING as f32
    );

    let quiet = vec![vec![0.01; 4800], vec![0.01; 4800]];
    let mut comp = DynamicsCompressor::new(48000, -20.0, 0.0, 4.0, 0.003, 0.1);
    let out = comp.process(&quiet);
    assert!(out[0].iter().all(|x| x.is_finite()));
}

fn sine_channel(frames: usize, hz: f64, gain_db: f64, sample_rate: u32) -> Vec<f32> {
    let gain = 10f64.powf(gain_db / 20.0);
    (0..frames)
        .map(|i| {
            ((2.0 * std::f64::consts::PI * hz * i as f64 / sample_rate as f64).sin() * gain) as f32
        })
        .collect()
}

#[test]
fn loudness_matches_reference_cases_and_streaming_invariance() {
    let rate = 48000u32;
    let sine = sine_channel(rate as usize * 10, 997.0, -23.0, rate);
    let stereo = vec![sine.clone(), sine.clone()];
    let loudness = measure_loudness(&stereo, rate);
    assert!(
        (loudness.integrated + 23.0).abs() < 0.15,
        "integrated {}",
        loudness.integrated
    );
    let mono = measure_loudness(&vec![sine.clone()], rate);
    assert!((mono.integrated - loudness.integrated + 3.0).abs() < 0.05);
    let silence = measure_loudness(
        &vec![vec![0.0; rate as usize * 2], vec![0.0; rate as usize * 2]],
        rate,
    );
    assert_eq!(silence.integrated, f64::NEG_INFINITY);

    let mut one = LoudnessMeter::new(2, rate);
    one.push(&stereo).unwrap();
    let mut blocks = LoudnessMeter::new(2, rate);
    for block in stereo[0].chunks(997).zip(stereo[1].chunks(997)) {
        blocks
            .push(&vec![block.0.to_vec(), block.1.to_vec()])
            .unwrap();
    }
    assert!((one.read().integrated - blocks.read().integrated).abs() < 1e-9);
    assert!(measure_loudness(&stereo, 44100).integrated.is_finite());
}

#[test]
fn k_weighting_coefficients_match_published_bs1770_tables() {
    let (shelf, highpass) = sound::loudness::k_weighting_biquads(48000);
    let b = [1.53512485958697, -2.69169618940638, 1.19839281085285];
    let a = [-1.69065929318241, 0.73248077421585];
    for i in 0..3 {
        assert!((shelf.0[i] - b[i]).abs() < 1e-12);
    }
    for i in 0..2 {
        assert!((shelf.1[i + 1] - a[i]).abs() < 1e-12);
    }
    assert!((highpass.1[1] + 1.99004745483398).abs() < 1e-12);
    assert!((highpass.1[2] - 0.99007225036621).abs() < 1e-12);
    assert_eq!(highpass.0, [1.0, -2.0, 1.0]);
}

#[test]
fn gain_curves_are_interpolated_at_control_rate() {
    let input = vec![1.0f32; 480];
    let curve = [0.0f32, 1.0, 0.0];
    let out = apply_gain_curve(&input, (&curve[..]).into());
    assert_eq!(out[0], 0.0);
    assert!((out[240] as f64 - 1.0).abs() < 1e-6);
    assert!(out[120] > 0.45 && out[120] < 0.55);
}

#[test]
fn inkling_render_meets_mastering_targets_and_is_deterministic() {
    let film = Film::from_json(include_str!("../../../fixtures/film/inkling.film.json")).unwrap();
    let params = resolve_sound_params(&film, &BTreeMap::new());
    let anchors = Anchors {
        lenient: true,
        ..Anchors::default()
    };
    let mix = render_film_audio(&film, &params, &anchors).unwrap();
    let loudness = measure_loudness(&vec![mix.left.clone(), mix.right.clone()], mix.sample_rate);
    assert!(
        (loudness.integrated + 16.0).abs() < 1.0,
        "integrated {} LUFS",
        loudness.integrated
    );
    assert!(
        loudness.true_peak < -1.0,
        "true peak {} dBTP",
        loudness.true_peak
    );
    assert!(
        loudness.range >= 8.0 && loudness.range <= 11.0,
        "range {} LU",
        loudness.range
    );
    println!(
        "inkling loudness: {:.3} LUFS, {:.3} dBTP, {:.2} LU",
        loudness.integrated, loudness.true_peak, loudness.range
    );
    let second = render_film_audio(&film, &params, &anchors).unwrap();
    assert_eq!(mix.left, second.left);
    assert_eq!(mix.right, second.right);
    assert_eq!(mix.stems.len(), 6);
    assert!(mix.stems.contains_key(&VoicedStem::Pull));
}
