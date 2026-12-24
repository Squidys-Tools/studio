use crate::beds::{render_pull_window, render_room_window, render_swell_window};
use crate::cues::{render_cue_window, render_swell_cue_window};
use crate::dsp::{BiquadKind, Channels, SAMPLE_RATE, make_channels, mix_into};
use crate::impulse::{REVERB_SECONDS, reverb_impulse};
use crate::mixer::{apply_gain_pan, clip_curve};
use crate::nodes::{DynamicsCompressor, convolve_normalized, process_biquad, process_wave_shaper};
use crate::params::{VOICED_STEMS, VoicedStem, db_to_gain};
use film::{Anchors, Film, Problem, cues};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

/// Extra seconds rendered after the film's end so the reverb tail and limiter release land.
pub const TAIL_SECONDS: f64 = REVERB_SECONDS + 0.5;

/// Seconds synthesised before a requested span and then dropped: the reverb's length, so
/// every echo that reaches the span is there, and time for the filters and compressors
/// to settle into the state a mix of the whole film would be in.
pub const PREROLL_SECONDS: f64 = REVERB_SECONDS + 4.5;

pub struct Mix {
    pub sample_rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// Pre-fader stereo stems at film length, so a UI can drive level/pan/mute/solo later.
    pub stems: BTreeMap<VoicedStem, Channels>,
    /// Wet-only reverb return, post-fader and pan, with the tail.
    pub reverb: Channels,
}

impl Mix {
    pub fn channels(&self) -> Channels {
        vec![self.left.clone(), self.right.clone()]
    }
    pub fn duration(&self) -> f64 {
        self.left.len() as f64 / self.sample_rate as f64
    }
}

fn render_stem(
    stem: VoicedStem,
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    cue_list: &[film::eval::CueOut],
    window: Range<usize>,
) -> Result<Channels, Problem> {
    match stem {
        VoicedStem::Ticks | VoicedStem::Keys | VoicedStem::Ink => Ok(render_cue_window(
            stem,
            cue_list,
            film.duration,
            &film.id,
            SAMPLE_RATE,
            window,
        )),
        VoicedStem::Pull => render_pull_window(film, params, anchors, SAMPLE_RATE, window),
        VoicedStem::Swell => {
            let mut bed =
                render_swell_window(film, params, anchors, SAMPLE_RATE, window.clone())?;
            let hits = render_swell_cue_window(
                cue_list,
                film.duration,
                &film.id,
                params.get("swellPitch").copied().unwrap_or(55.0),
                SAMPLE_RATE,
                window,
            );
            mix_into(&mut bed, &hits, 1.0, 0);
            Ok(bed)
        }
        VoicedStem::Room => Ok(render_room_window(film, params, SAMPLE_RATE, window)),
    }
}

/// Synthesises every stem — pure arithmetic, deterministic in any host.
pub fn render_all_stems(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    cue_list: &[film::eval::CueOut],
) -> Result<BTreeMap<VoicedStem, Channels>, Problem> {
    render_window_stems(film, params, anchors, cue_list, 0..usize::MAX)
}

fn render_window_stems(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    cue_list: &[film::eval::CueOut],
    window: Range<usize>,
) -> Result<BTreeMap<VoicedStem, Channels>, Problem> {
    let mut stems = BTreeMap::new();
    for stem in VOICED_STEMS {
        let channels = render_stem(stem, film, params, anchors, cue_list, window.clone())?;
        stems.insert(stem, channels);
    }
    Ok(stems)
}

/// Every stem post-fader and pan, summed: the dry pre-master signal.
fn sum_post_fader(
    stems: &BTreeMap<VoicedStem, Channels>,
    params: &BTreeMap<String, f64>,
) -> Channels {
    let frames = stems.values().next().map_or(0, |s| s[0].len());
    let mut sum = make_channels(2, frames);
    for stem in VOICED_STEMS {
        let Some(channels) = stems.get(&stem) else {
            continue;
        };
        let key = stem.as_str();
        let [left, right] = apply_gain_pan(
            channels,
            db_to_gain(params.get(&format!("{key}Level")).copied().unwrap_or(0.0)),
            params.get(&format!("{key}Pan")).copied().unwrap_or(0.0),
        );
        mix_into(&mut sum, &vec![left, right], 1.0, 0);
    }
    sum
}

/// Every stem's post-fader send contribution, summed: the reverb's input, pre-pan.
fn reverb_input(
    stems: &BTreeMap<VoicedStem, Channels>,
    params: &BTreeMap<String, f64>,
) -> Channels {
    let frames = stems.values().next().map_or(0, |s| s[0].len());
    let mut sum = make_channels(2, frames);
    for stem in VOICED_STEMS {
        let Some(channels) = stems.get(&stem) else {
            continue;
        };
        let key = stem.as_str();
        let scale = db_to_gain(params.get(&format!("{key}Level")).copied().unwrap_or(0.0))
            * params.get(&format!("{key}Send")).copied().unwrap_or(0.0);
        if scale != 0.0 {
            mix_into(&mut sum, channels, scale, 0);
        }
    }
    sum
}

/// The convolution return: summed sends through the normalized impulse, then the 5.2 kHz low pass.
fn render_reverb_stem(input: &Channels, frames: usize, sample_rate: u32) -> Channels {
    let impulse = reverb_impulse(sample_rate);
    let impulse_channels: Channels = impulse.to_vec();
    let convolved = convolve_normalized(input, &impulse_channels, sample_rate);
    convolved
        .iter()
        .map(|channel| {
            let mut padded = vec![0.0; frames];
            let n = channel.len().min(frames);
            padded[..n].copy_from_slice(&channel[..n]);
            process_biquad(&padded, BiquadKind::Lowpass, 5200.0, 1.0, sample_rate)
        })
        .collect()
}

/// The master chain: high pass, glue compressor, makeup gain, limiter, clipper.
fn render_master_pass(
    pre_master: Channels,
    params: &BTreeMap<String, f64>,
    sample_rate: u32,
) -> Channels {
    let mut out: Channels = pre_master
        .iter()
        .map(|channel| process_biquad(channel, BiquadKind::Highpass, 22.0, 1.0, sample_rate))
        .collect();
    let mut glue = DynamicsCompressor::new(sample_rate, -26.0, 12.0, 1.6, 0.003, 0.25);
    out = glue.process(&out);
    let master = db_to_gain(params.get("masterGain").copied().unwrap_or(11.8));
    for channel in &mut out {
        for sample in channel {
            *sample = (*sample as f64 * master) as f32;
        }
    }
    let mut limiter = DynamicsCompressor::new(sample_rate, -1.3, 0.0, 20.0, 0.0005, 0.08);
    out = limiter.process(&out);
    let curve = clip_curve();
    out.iter()
        .map(|channel| process_wave_shaper(channel, &curve))
        .collect()
}

/// The full offline render: film + resolved params + resolved cues to stems, reverb and master.
pub fn render_film_audio(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
) -> Result<Mix, Problem> {
    let end = film.duration + TAIL_SECONDS;
    render_film_audio_span(film, params, anchors, 0.0, end)
}

/// The mix from `from` to `to` film seconds, as `render_film_audio` has it there, without
/// synthesising the film around it. Every channel of the result starts at `from`; stems
/// stop at the film's end.
pub fn render_film_audio_span(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    from: f64,
    to: f64,
) -> Result<Mix, Problem> {
    let samples = |t: f64| (t * SAMPLE_RATE as f64).round() as usize;
    let total = ((film.duration + TAIL_SECONDS) * SAMPLE_RATE as f64).ceil() as usize;
    let film_end = (film.duration * SAMPLE_RATE as f64).ceil() as usize;
    let end = samples(to).min(total);
    let first = samples(from).min(end);
    // Filter coefficients change every 64 samples and the compressors every 32, counted
    // from where they start, so start on the grid a whole mix uses.
    let start = first.saturating_sub(samples(PREROLL_SECONDS)).min(film_end) / 64 * 64;

    let cue_list = cues(film, params, anchors)?;
    let mut stems = render_window_stems(film, params, anchors, &cue_list, start..end)?;
    let wet_input = reverb_input(&stems, params);
    let wet_convolved = render_reverb_stem(&wet_input, end - start, SAMPLE_RATE);

    let dry = sum_post_fader(&stems, params);
    let mut wet_applied = apply_gain_pan(
        &wet_convolved,
        db_to_gain(params.get("reverbLevel").copied().unwrap_or(-2.5)),
        params.get("reverbPan").copied().unwrap_or(0.0),
    )
    .to_vec();
    let mut pre_master = make_channels(2, end - start);
    mix_into(&mut pre_master, &dry, 1.0, 0);
    mix_into(&mut pre_master, &wet_applied, 1.0, 0);
    let mut master = render_master_pass(pre_master, params, SAMPLE_RATE);

    let preroll = first - start;
    let channels = stems.values_mut().flatten();
    for channel in channels.chain(&mut master).chain(&mut wet_applied) {
        channel.drain(..preroll.min(channel.len()));
    }
    let right = master.pop().unwrap_or_default();
    let left = master.pop().unwrap_or_default();
    Ok(Mix {
        sample_rate: SAMPLE_RATE,
        left,
        right,
        stems,
        reverb: wet_applied,
    })
}

pub fn encode_mix_wav(mix: &Mix) -> Vec<u8> {
    crate::wav::encode_wav(&[&mix.left, &mix.right], mix.sample_rate)
}

pub fn write_wav(path: impl AsRef<Path>, mix: &Mix) -> Result<(), String> {
    std::fs::write(path.as_ref(), encode_mix_wav(mix))
        .map_err(|e| format!("{}: {e}", path.as_ref().display()))
}

pub fn write_channels_wav(
    path: impl AsRef<Path>,
    channels: &[&[f32]],
    sample_rate: u32,
) -> Result<(), String> {
    std::fs::write(path.as_ref(), crate::wav::encode_wav(channels, sample_rate))
        .map_err(|e| format!("{}: {e}", path.as_ref().display()))
}
