use crate::prng::create_prng;

// Stems are synthesised in plain arithmetic rather than a graph of parallel browser nodes.
// Values stored in channels are f32, as they were in Float32Array; arithmetic between a
// load and a store is f64, matching JavaScript's number arithmetic in the source.

pub const SAMPLE_RATE: u32 = 48000;

pub type Channels = Vec<Vec<f32>>;

pub fn make_channels(count: usize, frames: usize) -> Channels {
    vec![vec![0.0; frames]; count]
}

/// Adds `source` into `target` scaled, channel by channel. Mono sources feed every channel.
pub fn mix_into(target: &mut Channels, source: &Channels, scale: f64, offset_frames: usize) {
    for c in 0..target.len() {
        let input = &source[c.min(source.len() - 1)];
        let end = (input.len() + offset_frames).min(target[c].len());
        for i in offset_frames..end {
            target[c][i] = (target[c][i] as f64 + input[i - offset_frames] as f64 * scale) as f32;
        }
    }
}

/// polyBLEP sawtooth: band-limited, so a 55 Hz voice doesn't spray aliasing into the
/// filter's resonance. Frequencies here are static or glide slowly.
pub fn render_saw(frames: usize, frequency: f64, sample_rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let dt = frequency / sample_rate as f64;
    let mut phase = 0.0;
    for item in &mut out {
        let mut value = 2.0 * phase - 1.0;
        if phase < dt {
            let t = phase / dt;
            value -= t + t - t * t - 1.0;
        } else if phase > 1.0 - dt {
            let t = (phase - 1.0) / dt;
            value -= t * t + t + t + 1.0;
        }
        *item = value as f32;
        phase += dt;
        if phase >= 1.0 {
            phase -= 1.0;
        }
    }
    out
}

/// Triangle from integrated polyBLEP square, leaky so DC can't walk.
pub fn render_triangle(frames: usize, frequency: f64, sample_rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let dt = frequency / sample_rate as f64;
    let mut phase = 0.0;
    let mut integrator = 0.0;
    let leak = 0.996;
    let norm = 4.0 * dt;
    for item in &mut out {
        let mut square = if phase < 0.5 { 1.0 } else { -1.0 };
        if phase < dt {
            let t = phase / dt;
            square -= t + t - t * t - 1.0;
        } else if phase > 1.0 - dt {
            let t = (phase - 1.0) / dt;
            square -= t * t + t + t + 1.0;
        }
        let shifted = (phase + 0.5) % 1.0;
        if shifted < dt {
            let t = shifted / dt;
            square += t + t - t * t - 1.0;
        } else if shifted > 1.0 - dt {
            let t = (shifted - 1.0) / dt;
            square += t * t + t + t + 1.0;
        }
        integrator = integrator * leak + square * norm;
        *item = (integrator * 1.6) as f32;
        phase += dt;
        if phase >= 1.0 {
            phase -= 1.0;
        }
    }
    out
}

/// Sine with a linear frequency glide over the whole render, phase continuous.
pub fn render_glide(frames: usize, from_hz: f64, to_hz: f64, sample_rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let mut phase = 0.0;
    for (i, item) in out.iter_mut().enumerate() {
        let hz = from_hz + ((to_hz - from_hz) * i as f64) / frames as f64;
        phase += hz / sample_rate as f64;
        *item = (2.0 * std::f64::consts::PI * phase).sin() as f32;
    }
    out
}

/// Seeded white noise.
pub fn render_noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    let mut random = create_prng(seed);
    for item in &mut out {
        *item = (random.next() * 2.0 - 1.0) as f32;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiquadKind {
    Lowpass,
    Highpass,
    Bandpass,
}

#[derive(Clone, Copy, Debug)]
pub struct BiquadCoefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// RBJ cookbook biquad coefficients, as the Web Audio specification defines them.
pub fn biquad_coefficients(
    kind: BiquadKind,
    frequency: f64,
    q: f64,
    sample_rate: u32,
) -> BiquadCoefficients {
    let w0 = 2.0 * std::f64::consts::PI * frequency / sample_rate as f64;
    let alpha = w0.sin() / (2.0 * q);
    let cosw = w0.cos();
    let a0 = 1.0 + alpha;
    match kind {
        BiquadKind::Lowpass => {
            let b0 = (1.0 - cosw) / 2.0;
            BiquadCoefficients {
                b0: b0 / a0,
                b1: (1.0 - cosw) / a0,
                b2: b0 / a0,
                a1: (-2.0 * cosw) / a0,
                a2: (1.0 - alpha) / a0,
            }
        }
        BiquadKind::Highpass => {
            let b0 = (1.0 + cosw) / 2.0;
            BiquadCoefficients {
                b0: b0 / a0,
                b1: -(1.0 + cosw) / a0,
                b2: b0 / a0,
                a1: (-2.0 * cosw) / a0,
                a2: (1.0 - alpha) / a0,
            }
        }
        BiquadKind::Bandpass => BiquadCoefficients {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cosw) / a0,
            a2: (1.0 - alpha) / a0,
        },
    }
}

#[derive(Clone, Copy)]
pub enum Control<'a> {
    Constant(f64),
    Curve(&'a [f32]),
}

impl<'a> From<f64> for Control<'a> {
    fn from(value: f64) -> Self {
        Self::Constant(value)
    }
}

impl<'a> From<&'a [f32]> for Control<'a> {
    fn from(value: &'a [f32]) -> Self {
        Self::Curve(value)
    }
}

#[derive(Default)]
struct BiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

/// Filters `input` with a biquad whose parameters follow control-rate curves. Constant-Q;
/// the frequency curve is in Hz. Coefficients refresh every `control_frames` samples.
pub fn filter_with_curve(
    input: &[f32],
    kind: BiquadKind,
    frequency_curve: Control<'_>,
    q: f64,
    sample_rate: u32,
    control_frames: usize,
) -> Vec<f32> {
    let total = input.len();
    let (curve, rate) = (frequency_curve, sample_rate);
    filter_with_curve_at(input, kind, curve, q, rate, control_frames, 0, total)
}

/// `filter_with_curve` for a slice that starts `offset` samples into a signal `total`
/// samples long, which the curve spans. `offset` must be a multiple of `control_frames`.
#[allow(clippy::too_many_arguments)]
pub fn filter_with_curve_at(
    input: &[f32],
    kind: BiquadKind,
    frequency_curve: Control<'_>,
    q: f64,
    sample_rate: u32,
    control_frames: usize,
    offset: usize,
    total: usize,
) -> Vec<f32> {
    let mut out = vec![0.0; input.len()];
    let mut state = BiquadState::default();
    let curve_value = |index: usize| match frequency_curve {
        Control::Constant(value) => value,
        Control::Curve(curve) => {
            curve[(((offset + index) as f64 / total as f64) * curve.len() as f64)
                .floor()
                .min((curve.len() - 1) as f64) as usize] as f64
        }
    };
    let mut coefficients = biquad_coefficients(kind, curve_value(0), q, sample_rate);
    for (i, item) in out.iter_mut().enumerate() {
        if i % control_frames == 0 {
            coefficients = biquad_coefficients(kind, curve_value(i), q, sample_rate);
        }
        let x = input[i] as f64;
        let y = coefficients.b0 * x + coefficients.b1 * state.x1 + coefficients.b2 * state.x2
            - coefficients.a1 * state.y1
            - coefficients.a2 * state.y2;
        state.x2 = state.x1;
        state.x1 = x;
        state.y2 = state.y1;
        state.y1 = y;
        *item = y as f32;
    }
    out
}

/// Filters with a constant frequency and the default 64-sample control block.
pub fn filter_constant(
    input: &[f32],
    kind: BiquadKind,
    frequency: f64,
    q: f64,
    sample_rate: u32,
) -> Vec<f32> {
    filter_with_curve(
        input,
        kind,
        Control::Constant(frequency),
        q,
        sample_rate,
        64,
    )
}

/// Multiplies a channel by a control-rate gain curve (or a constant), linearly interpolated
/// so the 240 Hz control rate can't step.
pub fn apply_gain_curve(input: &[f32], gain: Control<'_>) -> Vec<f32> {
    apply_gain_curve_at(input, gain, 0, input.len())
}

/// `apply_gain_curve` for a slice that starts `offset` samples into a signal `total`
/// samples long, which the curve spans.
pub fn apply_gain_curve_at(
    input: &[f32],
    gain: Control<'_>,
    offset: usize,
    total: usize,
) -> Vec<f32> {
    let mut out = vec![0.0; input.len()];
    match gain {
        Control::Constant(value) => {
            for (i, item) in out.iter_mut().enumerate() {
                *item = (input[i] as f64 * value) as f32;
            }
        }
        Control::Curve(curve) => {
            for (i, item) in out.iter_mut().enumerate() {
                let position = ((offset + i) as f64 / total as f64) * (curve.len() - 1) as f64;
                let index = position.floor().min((curve.len() - 2) as f64) as usize;
                let frac = position - index as f64;
                let g = curve[index] as f64 * (1.0 - frac) + curve[index + 1] as f64 * frac;
                *item = (input[i] as f64 * g) as f32;
            }
        }
    }
    out
}
