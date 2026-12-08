use crate::params::VOICED_STEMS;
use std::collections::{BTreeMap, BTreeSet};

// The mixer strip shape: level × audibility (mute/solo) × pan, sends tapped post-fader
// post-mute pre-pan into the convolution return, then the master chain.

/// The ceiling as a WaveShaper curve over input −1…1: identity inside ±ceiling, hard outside.
pub const CLIP_CEILING: f64 = 0.831763771102671; // 10^(-1.6/20)
pub const CLIP_POINTS: usize = 1025;

pub fn clip_curve() -> Vec<f32> {
    (0..CLIP_POINTS)
        .map(|i| {
            let x = (i as f64 / (CLIP_POINTS - 1) as f64) * 2.0 - 1.0;
            x.clamp(-CLIP_CEILING, CLIP_CEILING) as f32
        })
        .collect()
}

pub fn audibility_matrix(
    muted: &BTreeSet<String>,
    soloed: &BTreeSet<String>,
) -> BTreeMap<String, f64> {
    let mut matrix = BTreeMap::new();
    for stem in VOICED_STEMS {
        let name = stem.as_str().to_string();
        let audible = if !soloed.is_empty() {
            soloed.contains(&name)
        } else {
            !muted.contains(&name)
        };
        matrix.insert(name, if audible { 1.0 } else { 0.0 });
    }
    let name = "reverb".to_string();
    let audible = if !soloed.is_empty() {
        soloed.contains(&name)
    } else {
        !muted.contains(&name)
    };
    matrix.insert(name, if audible { 1.0 } else { 0.0 });
    matrix
}

/// Per-channel linear factors of a fader-and-pan position: mono pans equal-power, stereo
/// balances linearly, so a centred stereo stem is unchanged at pan 0. This is the offline
/// mixer law the TS render used; the spec-model StereoPanner lives in nodes.rs.
pub fn gain_pan_factors(input_channels: usize, gain: f64, pan: f64) -> [f64; 2] {
    if input_channels == 1 {
        let angle = (pan + 1.0) / 2.0 * (std::f64::consts::PI / 2.0);
        [angle.cos() * gain, angle.sin() * gain]
    } else {
        [(1.0 - pan).min(1.0) * gain, (1.0 + pan).min(1.0) * gain]
    }
}

/// Fader position and pan applied to mono or stereo samples.
pub fn apply_gain_pan(input: &[Vec<f32>], gain: f64, pan: f64) -> [Vec<f32>; 2] {
    let frames = input.first().map_or(0, Vec::len);
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    let [left_gain, right_gain] = gain_pan_factors(input.len(), gain, pan);
    if input.len() == 1 {
        let channel = &input[0];
        for i in 0..frames {
            left[i] = (channel[i] as f64 * left_gain) as f32;
            right[i] = (channel[i] as f64 * right_gain) as f32;
        }
    } else {
        for i in 0..frames {
            left[i] = (input[0][i] as f64 * left_gain) as f32;
            right[i] = (input[1][i] as f64 * right_gain) as f32;
        }
    }
    [left, right]
}
