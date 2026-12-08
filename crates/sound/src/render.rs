use crate::beds::{render_pull_stem, render_room_stem, render_swell_stem};
use crate::cues::{render_cue_stem, render_swell_cues};
use crate::dsp::{BiquadKind, Channels, SAMPLE_RATE, make_channels, mix_into};
use crate::impulse::{REVERB_SECONDS, reverb_impulse};
use crate::mixer::{apply_gain_pan, clip_curve};
use crate::nodes::{DynamicsCompressor, convolve_normalized, process_biquad, process_wave_shaper};
use crate::params::{VOICED_STEMS, VoicedStem, db_to_gain};
use film::{Anchors, Film, Problem, cues};
use std::collections::BTreeMap;
use std::path::Path;

/// Extra seconds rendered after the film's end so the reverb tail and limiter release land.
pub const TAIL_SECONDS: f64 = REVERB_SECONDS + 0.5;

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
) -> Result<Channels, Problem> {
    match stem {
        VoicedStem::Ticks | VoicedStem::Keys | VoicedStem::Ink => Ok(render_cue_stem(
            stem,
            cue_list,
            film.duration,
            &film.id,
            SAMPLE_RATE,
        )),
        VoicedStem::Pull => render_pull_stem(film, params, anchors, SAMPLE_RATE),
        VoicedStem::Swell => {
            let mut bed = render_swell_stem(film, params, anchors, SAMPLE_RATE)?;
            let hits = render_swell_cues(
                cue_list,
                film.duration,
                &film.id,
                params.get("swellPitch").copied().unwrap_or(55.0),
                SAMPLE_RATE,
            );
            mix_into(&mut bed, &hits, 1.0, 0);
            Ok(bed)
        }
        VoicedStem::Room => Ok(render_room_stem(film, params, SAMPLE_RATE)),
    }
}

/// Synthesises every stem — pure arithmetic, deterministic in any host.
pub fn render_all_stems(
    film: &Film,
    params: &BTreeMap<String, f64>,
    anchors: &Anchors,
    cue_list: &[film::eval::CueOut],
) -> Result<BTreeMap<VoicedStem, Channels>, Problem> {
    let mut stems = BTreeMap::new();
    for stem in VOICED_STEMS {
        stems.insert(stem, render_stem(stem, film, params, anchors, cue_list)?);
    }
    Ok(stems)
}

/// Every stem post-fader and pan, summed: the dry pre-master signal.
fn sum_post_fader(
    stems: &BTreeMap<VoicedStem, Channels>,
    film: &Film,
    params: &BTreeMap<String, f64>,
) -> Channels {
    let frames = (film.duration * SAMPLE_RATE as f64).ceil() as usize;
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
    film: &Film,
    params: &BTreeMap<String, f64>,
) -> Channels {
    let frames = (film.duration * SAMPLE_RATE as f64).ceil() as usize;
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
fn render_reverb_stem(input: &Channels, film: &Film, sample_rate: u32) -> Channels {
    let impulse = reverb_impulse(sample_rate);
    let impulse_channels: Channels = impulse.to_vec();
    let convolved = convolve_normalized(input, &impulse_channels, sample_rate);
    let frames = ((film.duration + TAIL_SECONDS) * sample_rate as f64).ceil() as usize;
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
    let cue_list = cues(film, params, anchors)?;
    let stems = render_all_stems(film, params, anchors, &cue_list)?;
    let wet_input = reverb_input(&stems, film, params);
    let wet_convolved = render_reverb_stem(&wet_input, film, SAMPLE_RATE);

    let dry = sum_post_fader(&stems, film, params);
    let wet_applied = apply_gain_pan(
        &wet_convolved,
        db_to_gain(params.get("reverbLevel").copied().unwrap_or(-2.5)),
        params.get("reverbPan").copied().unwrap_or(0.0),
    );
    let frames = ((film.duration + TAIL_SECONDS) * SAMPLE_RATE as f64).ceil() as usize;
    let mut pre_master = make_channels(2, frames);
    mix_into(&mut pre_master, &dry, 1.0, 0);
    mix_into(&mut pre_master, &wet_applied.to_vec(), 1.0, 0);
    let master = render_master_pass(pre_master, params, SAMPLE_RATE);
    Ok(Mix {
        sample_rate: SAMPLE_RATE,
        left: master[0].clone(),
        right: master[1].clone(),
        stems,
        reverb: wet_applied.to_vec(),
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
