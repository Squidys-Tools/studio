use crate::automation::{pull_curves, swell_curves};
use crate::dsp::{
    BiquadKind, Channels, SAMPLE_RATE, apply_gain_curve_at, filter_with_curve_at, make_channels,
    mix_into, render_noise, render_saw, render_triangle,
};
use crate::prng::hash_seed;
use film::{Anchors, Film, Problem};
use std::collections::BTreeMap;
use std::ops::Range;

// The beds never stop running; their curves decide what is audible. Pull follows the
// camera's speed, swell opens toward the title, room tone sits under everything.
fn cents(hz: f64, ct: f64) -> f64 {
    hz * 2.0f64.powf(ct / 1200.0)
}

/// Stereo-spread helper: a mono layer into a stereo bed with an equal-power pan offset.
fn layer(input: Vec<f32>, pan: f64) -> Channels {
    if pan == 0.0 {
        return vec![input];
    }
    let angle = (pan + 1.0) / 2.0 * (std::f64::consts::PI / 2.0);
    let left_gain = angle.cos();
    let right_gain = angle.sin();
    let mut left = vec![0.0; input.len()];
    let mut right = vec![0.0; input.len()];
    for i in 0..input.len() {
        left[i] = (input[i] as f64 * left_gain) as f32;
        right[i] = (input[i] as f64 * right_gain) as f32;
    }
    vec![left, right]
}

fn scaled(input: &[f32], scale: f64) -> Vec<f32> {
    input.iter().map(|x| (*x as f64 * scale) as f32).collect()
}

fn looped(input: &[f32], range: Range<usize>) -> Vec<f32> {
    range.map(|i| input[i % input.len()]).collect()
}

/// An oscillator has to run from the film's start to have the right phase, so render it
/// up to the window's end and drop what is before the window.
fn from(mut rendered: Vec<f32>, start: usize) -> Vec<f32> {
    rendered.drain(..start);
    rendered
}

/// The samples of a film-long bed that `window` covers.
fn clip(window: Range<usize>, total: usize) -> Range<usize> {
    window.start.min(total)..window.end.min(total)
}

/// Pull: two detuned saws at the pitch with a triangle an octave up and a sine sub an
/// octave below, through a low pass whose cutoff rides the camera's speed.
pub fn render_pull_stem(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    sample_rate: u32,
) -> Result<Channels, Problem> {
    render_pull_window(film, params, anchors, sample_rate, 0..usize::MAX)
}

/// The samples of the pull stem in `window`, which starts on a multiple of 64.
pub(crate) fn render_pull_window(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    sample_rate: u32,
    window: Range<usize>,
) -> Result<Channels, Problem> {
    let total = (film.duration * sample_rate as f64).ceil() as usize;
    let Range { start, end } = clip(window, total);
    let frames = end - start;
    let curves = pull_curves(film, params, anchors)?;

    let pitch = params.get("pullPitch").copied().unwrap_or(55.0);
    let detune = params.get("pullDetune").copied().unwrap_or(5.0);
    let q = params.get("pullResonance").copied().unwrap_or(2.5);

    let mut tonal = make_channels(2, frames);
    for (ct, pan) in [(-detune, -0.25), (detune, 0.25)] {
        let saw = from(render_saw(end, cents(pitch, ct), sample_rate), start);
        let saw = scaled(&saw, 0.18);
        mix_into(&mut tonal, &layer(saw, pan), 1.0, 0);
    }

    let octave = scaled(
        &from(render_triangle(end, pitch * 2.0, sample_rate), start),
        params.get("pullOctave").copied().unwrap_or(0.6) * 0.18,
    );
    mix_into(&mut tonal, &vec![octave.clone(), octave], 1.0, 0);
    let sub = from(render_glide_sine(end, pitch / 2.0, sample_rate), start);
    let sub_scaled = scaled(&sub, params.get("pullSub").copied().unwrap_or(0.6) * 0.5);
    mix_into(&mut tonal, &vec![sub_scaled.clone(), sub_scaled], 1.0, 0);

    let lowpassed: Channels = tonal
        .iter()
        .map(|channel| {
            filter_with_curve_at(
                channel,
                BiquadKind::Lowpass,
                (&curves.frequency_hz[..]).into(),
                q,
                sample_rate,
                64,
                start,
                total,
            )
        })
        .collect();

    // The air layer: decorrelated stereo noise through its own tracking low pass.
    let mut bed = make_channels(2, frames);
    mix_into(&mut bed, &lowpassed, 1.0, 0);
    for channel_index in 0..2usize {
        let noise = looped(
            &render_noise(
                4 * sample_rate as usize,
                hash_seed("noise:pull-air")
                    .wrapping_add((channel_index as u32).wrapping_mul(0x9e37)),
            ),
            start..end,
        );
        let air = scaled(
            &filter_with_curve_at(
                &noise,
                BiquadKind::Lowpass,
                (&curves.air_hz[..]).into(),
                0.8,
                sample_rate,
                64,
                start,
                total,
            ),
            0.16,
        );
        for i in 0..frames {
            bed[channel_index][i] = (bed[channel_index][i] as f64 + air[i] as f64) as f32;
        }
    }

    Ok(bed
        .iter()
        .map(|channel| apply_gain_curve_at(channel, (&curves.gain[..]).into(), start, total))
        .collect())
}

/// Swell: detuned saws at the pitch and a fifth up, low-passed, opening slowly as the
/// film approaches the title.
pub fn render_swell_stem(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    sample_rate: u32,
) -> Result<Channels, Problem> {
    render_swell_window(film, params, anchors, sample_rate, 0..usize::MAX)
}

/// The samples of the swell bed in `window`, which starts on a multiple of 64.
pub(crate) fn render_swell_window(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    sample_rate: u32,
    window: Range<usize>,
) -> Result<Channels, Problem> {
    let total = (film.duration * sample_rate as f64).ceil() as usize;
    let Range { start, end } = clip(window, total);
    let frames = end - start;
    let (curves, _) = swell_curves(film, params, anchors)?;

    let pitch = params.get("swellPitch").copied().unwrap_or(55.0);
    let detune = params.get("swellDetune").copied().unwrap_or(6.0);

    let mut sum = make_channels(2, frames);
    for (ratio, pan, gain) in [(1.0, -0.2, 0.2), (1.0, 0.2, 0.2), (1.4983, 0.0, 0.16)] {
        let ct = if pan < 0.0 {
            -detune
        } else if pan > 0.0 {
            detune
        } else {
            0.0
        };
        let saw = from(render_saw(end, cents(pitch * ratio, ct), sample_rate), start);
        let saw = scaled(&saw, gain);
        mix_into(&mut sum, &layer(saw, pan), 1.0, 0);
    }

    let lowpassed: Channels = sum
        .iter()
        .map(|channel| {
            filter_with_curve_at(
                channel,
                BiquadKind::Lowpass,
                (&curves.frequency_hz[..]).into(),
                0.7,
                sample_rate,
                64,
                start,
                total,
            )
        })
        .collect();
    Ok(lowpassed
        .iter()
        .map(|channel| apply_gain_curve_at(channel, (&curves.gain[..]).into(), start, total))
        .collect())
}

/// Room tone: decorrelated stereo noise under a biquad low pass, very quiet, always on.
pub fn render_room_stem(film: &Film, params: &BTreeMap<String, f64>, sample_rate: u32) -> Channels {
    render_room_window(film, params, sample_rate, 0..usize::MAX)
}

/// The samples of the room tone in `window`, which starts on a multiple of 64.
pub(crate) fn render_room_window(
    film: &Film,
    params: &BTreeMap<String, f64>,
    sample_rate: u32,
    window: Range<usize>,
) -> Channels {
    let total = (film.duration * sample_rate as f64).ceil() as usize;
    let window = clip(window, total);
    let cutoff = params.get("roomCutoff").copied().unwrap_or(320.0);
    (0..2usize)
        .map(|channel| {
            let noise = looped(
                &render_noise(
                    4 * sample_rate as usize,
                    hash_seed("noise:room").wrapping_add((channel as u32).wrapping_mul(0x9e37)),
                ),
                window.clone(),
            );
            scaled(
                &filter_with_curve_at(
                    &noise,
                    BiquadKind::Lowpass,
                    cutoff.into(),
                    0.4,
                    sample_rate,
                    64,
                    window.start,
                    total,
                ),
                0.09,
            )
        })
        .collect()
}

/// A plain sine at a static frequency, rendered through the glide helper's exact path.
fn render_glide_sine(frames: usize, frequency: f64, sample_rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let mut phase = 0.0;
    for item in &mut out {
        *item = (2.0 * std::f64::consts::PI * phase).sin() as f32;
        phase += frequency / sample_rate as f64;
    }
    out
}

pub const DEFAULT_RATE: u32 = SAMPLE_RATE;
