use crate::dsp::{
    BiquadKind, Channels, SAMPLE_RATE, filter_constant, mix_into, render_glide, render_noise,
};
use crate::params::VoicedStem;
use crate::prng::{create_prng, hash_seed};
use film::eval::CueOut;
use std::ops::Range;

// Transient voices for the film's cues, in pure arithmetic. Each hit renders into the stem
// at its cue time; per-hit variation comes from a PRNG seeded by the hit index.
#[derive(Clone, Debug)]
pub struct Hit {
    pub at: f64,
    pub gain: f64,
    pub seed: u32,
    pub index: usize,
    pub note: Option<String>,
}

/// The cues for one stem, sorted, inside the film. `cues` is the film core's resolved cue list.
pub fn schedule_cues(cues: &[CueOut], duration: f64, film_id: &str, track: VoicedStem) -> Vec<Hit> {
    let mut selected: Vec<CueOut> = cues
        .iter()
        .filter(|cue| cue.track == track.as_str() && cue.at >= 0.0 && cue.at <= duration)
        .cloned()
        .collect();
    selected.sort_by(|a, b| a.at.total_cmp(&b.at));
    selected
        .into_iter()
        .enumerate()
        .map(|(index, cue)| Hit {
            at: cue.at,
            gain: cue.gain.unwrap_or(1.0),
            index,
            note: cue.note,
            seed: hash_seed(&format!("{}:{}:{index}", film_id, track.as_str())),
        })
        .collect()
}

/// Attack/decay linear envelope, zero outside.
fn envelope(frames: usize, attack: f64, decay: f64, sample_rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let attack_frames = (attack * sample_rate as f64).round().max(1.0) as usize;
    let decay_frames = (decay * sample_rate as f64).round().max(1.0) as usize;
    for (i, item) in out.iter_mut().enumerate() {
        *item = if i < attack_frames {
            (i as f64 / attack_frames as f64) as f32
        } else {
            (1.0 - (i - attack_frames) as f64 / decay_frames as f64).max(0.0) as f32
        };
    }
    out
}

fn shaped(wave: &[f32], shape: &[f32], scale: f64) -> Vec<f32> {
    let n = wave.len().min(shape.len());
    (0..n)
        .map(|i| (wave[i] as f64 * shape[i] as f64 * scale) as f32)
        .collect()
}

fn pan_mono(input: Vec<f32>, pan: f64) -> Channels {
    if pan == 0.0 {
        return vec![input];
    }
    let angle = (pan + 1.0) / 2.0 * (std::f64::consts::PI / 2.0);
    let (left_gain, right_gain) = (angle.cos(), angle.sin());
    let mut left = vec![0.0; input.len()];
    let mut right = vec![0.0; input.len()];
    for i in 0..input.len() {
        left[i] = (input[i] as f64 * left_gain) as f32;
        right[i] = (input[i] as f64 * right_gain) as f32;
    }
    vec![left, right]
}

fn sum_parts(parts: &[Vec<f32>], length: usize) -> Vec<f32> {
    let mut out = vec![0.0; length];
    for part in parts {
        for i in 0..part.len() {
            out[i] = (out[i] as f64 + part[i] as f64) as f32;
        }
    }
    out
}

/// Tick: a filtered noise burst with alternating band centres, over a knock that falls
/// from 600 to 180 Hz.
fn voice_tick(hit: &Hit) -> Channels {
    let mut random = create_prng(hit.seed);
    let rate = SAMPLE_RATE;
    let burst_frames = (0.06 * rate as f64).round() as usize;
    let even = hit.index % 2 == 0;
    let (band_hz, band_q) = if even { (3500.0, 9.0) } else { (2900.0, 14.0) };
    let mut burst = render_noise(burst_frames, hit.seed);
    burst = filter_constant(
        &burst,
        BiquadKind::Highpass,
        1400.0,
        std::f64::consts::FRAC_1_SQRT_2,
        rate,
    );
    burst = filter_constant(&burst, BiquadKind::Bandpass, band_hz, band_q, rate);
    burst = shaped(&burst, &envelope(burst_frames, 0.0015, 0.035, rate), 2.2);

    let knock_frames = (0.12 * rate as f64).round() as usize;
    let mut knock = render_glide(knock_frames, 600.0 + random.next() * 40.0, 180.0, rate);
    knock = shaped(&knock, &envelope(knock_frames, 0.002, 0.075, rate), 0.25);

    let mut out = sum_parts(&[burst, knock], knock_frames);
    for item in &mut out {
        *item = (*item as f64 * hit.gain) as f32;
    }
    pan_mono(out, (random.next() - 0.5) * 0.16)
}

/// Keys: a keystroke — a short filtered click over a soft low blip.
fn voice_key(hit: &Hit) -> Channels {
    let mut random = create_prng(hit.seed);
    let rate = SAMPLE_RATE;
    let click_frames = (0.02 * rate as f64).round() as usize;
    let mut click = render_noise(click_frames, hit.seed);
    click = filter_constant(
        &click,
        BiquadKind::Bandpass,
        2700.0 + random.next() * 500.0,
        2.5,
        rate,
    );
    click = shaped(&click, &envelope(click_frames, 0.001, 0.008, rate), 0.5);

    let blip_frames = (0.05 * rate as f64).round() as usize;
    let mut blip = render_glide(blip_frames, 210.0 + random.next() * 40.0, 160.0, rate);
    blip = shaped(&blip, &envelope(blip_frames, 0.003, 0.028, rate), 0.35);

    let delay = (0.002 * rate as f64).round() as usize;
    let mut out = vec![0.0; blip.len() + delay];
    for i in 0..click.len() {
        out[i] = (out[i] as f64 + click[i] as f64) as f32;
    }
    for i in 0..blip.len() {
        out[i + delay] = (out[i + delay] as f64 + blip[i] as f64) as f32;
    }
    for item in &mut out {
        *item = (*item as f64 * hit.gain) as f32;
    }
    pan_mono(out, (random.next() - 0.5) * 0.12)
}

/// Ink: a card landing in the library — a plop, not a splash.
fn voice_ink(hit: &Hit) -> Channels {
    let mut random = create_prng(hit.seed);
    let rate = SAMPLE_RATE;
    let detune = 0.94 + random.next() * 0.12;

    let plip_frames = (0.3 * rate as f64).round() as usize;
    let mut plip = render_glide(plip_frames, 300.0 * detune, 140.0, rate);
    plip = shaped(&plip, &envelope(plip_frames, 0.004, 0.13, rate), 0.48);

    let body_frames = (0.45 * rate as f64).round() as usize;
    let mut body = render_glide(body_frames, 92.0, 66.0, rate);
    body = shaped(&body, &envelope(body_frames, 0.008, 0.26, rate), 0.34);

    let splash_frames = (0.05 * rate as f64).round() as usize;
    let mut splash = render_noise(splash_frames, hit.seed ^ 0x5f3a);
    splash = filter_constant(&splash, BiquadKind::Lowpass, 500.0, 0.9, rate);
    splash = shaped(&splash, &envelope(splash_frames, 0.004, 0.028, rate), 0.12);

    let body_len = body.len();
    let mut out = sum_parts(&[plip, body, splash], body_len);
    for item in &mut out {
        *item = (*item as f64 * hit.gain * 0.55) as f32;
    }
    pan_mono(out, (random.next() - 0.5) * 0.1)
}

/// Swell cues: "root" enters slow and early, "found" is the quiet resolve bloom.
fn voice_swell(hit: &Hit, pitch: f64) -> Channels {
    let mut random = create_prng(hit.seed);
    let rate = SAMPLE_RATE;
    let root = hit.note.as_deref() != Some("found");
    let sine_at = |frames: usize, hz: f64, scale: f64, random: &mut crate::prng::Prng| {
        let mut out = vec![0.0; frames];
        let mut phase = random.next();
        for item in &mut out {
            *item = ((2.0 * std::f64::consts::PI * phase).sin() * scale) as f32;
            phase += hz / rate as f64;
        }
        out
    };

    if root {
        let frames = (12.0 * rate as f64).round() as usize;
        let mut env = vec![0.0; frames];
        let attack = (3.6 * rate as f64).round() as usize;
        let release = (2.8 * rate as f64).round() as usize;
        for i in 0..frames {
            let rise = (i as f64 / attack as f64).min(1.0);
            let fall = ((frames - i) as f64 / release as f64).clamp(0.0, 1.0);
            env[i] = (rise * rise * fall) as f32;
        }
        let parts = [
            sine_at(frames, pitch, 0.07, &mut random),
            sine_at(frames, pitch * 2.0, 0.022, &mut random),
            sine_at(frames, pitch * 1.4983, 0.016, &mut random),
        ];
        let mut out = sum_parts(&parts, frames);
        for i in 0..frames {
            out[i] = (out[i] as f64 * env[i] as f64 * hit.gain) as f32;
        }
        return pan_mono(out, (random.next() - 0.5) * 0.08);
    }

    let frames = (4.6 * rate as f64).round() as usize;
    let env = envelope(frames, 1.15, 3.4, rate);
    let parts = [
        sine_at(frames, pitch * 2.0, 0.09, &mut random),
        sine_at(frames, pitch * 2.9966, 0.065, &mut random),
        sine_at(frames, pitch * 4.0, 0.032, &mut random),
    ];
    let mut out = sum_parts(&parts, frames);
    for i in 0..frames {
        out[i] = (out[i] as f64 * env[i] as f64 * hit.gain) as f32;
    }
    pan_mono(out, (random.next() - 0.5) * 0.12)
}

/// Mixes the voices of `hits` into the `window` of a film-long stem. A voice that began
/// before the window contributes what is left of it.
fn place_hits(
    hits: Vec<Hit>,
    voice: impl Fn(&Hit) -> Channels,
    duration: f64,
    sample_rate: u32,
    window: Range<usize>,
) -> Channels {
    let total = (duration * sample_rate as f64).ceil() as usize;
    let (start, end) = (window.start.min(total), window.end.min(total));
    let mut stereo = vec![vec![0.0; end - start], vec![0.0; end - start]];
    for hit in hits {
        let at = (hit.at * sample_rate as f64).round() as usize;
        if at >= end {
            continue;
        }
        let mut samples = voice(&hit);
        let skip = start.saturating_sub(at);
        for channel in &mut samples {
            channel.drain(..skip.min(channel.len()));
        }
        mix_into(&mut stereo, &samples, 1.0, at.saturating_sub(start));
    }
    stereo
}

/// Renders one cue stem in pure arithmetic: every hit of its voice at its film time.
pub fn render_cue_stem(
    track: VoicedStem,
    cues: &[CueOut],
    duration: f64,
    film_id: &str,
    sample_rate: u32,
) -> Channels {
    render_cue_window(track, cues, duration, film_id, sample_rate, 0..usize::MAX)
}

/// The samples of a cue stem in `window`.
pub(crate) fn render_cue_window(
    track: VoicedStem,
    cues: &[CueOut],
    duration: f64,
    film_id: &str,
    sample_rate: u32,
    window: Range<usize>,
) -> Channels {
    let voice: fn(&Hit) -> Channels = match track {
        VoicedStem::Ticks => voice_tick,
        VoicedStem::Keys => voice_key,
        VoicedStem::Ink => voice_ink,
        _ => |_| vec![Vec::new()],
    };
    let hits = schedule_cues(cues, duration, film_id, track);
    place_hits(hits, voice, duration, sample_rate, window)
}

/// The swell stem's cue hits: root and resolve voices mixed over the continuous bed.
pub fn render_swell_cues(
    cues: &[CueOut],
    duration: f64,
    film_id: &str,
    pitch: f64,
    sample_rate: u32,
) -> Channels {
    render_swell_cue_window(cues, duration, film_id, pitch, sample_rate, 0..usize::MAX)
}

/// The samples of the swell's cue hits in `window`.
pub(crate) fn render_swell_cue_window(
    cues: &[CueOut],
    duration: f64,
    film_id: &str,
    pitch: f64,
    sample_rate: u32,
    window: Range<usize>,
) -> Channels {
    let hits = schedule_cues(cues, duration, film_id, VoicedStem::Swell);
    let voice = |hit: &Hit| voice_swell(hit, pitch);
    place_hits(hits, voice, duration, sample_rate, window)
}
