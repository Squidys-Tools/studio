use crate::dsp::{BiquadKind, Channels};
use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;

// Offline models of the Web Audio nodes the TS engine used. The pure synth already uses
// the spec's biquad coefficients; this module holds the graph nodes whose behavior is more
// than a coefficient formula: convolution normalisation, dynamics compression, waveshaping,
// panning and gain.

pub fn process_biquad(
    input: &[f32],
    kind: BiquadKind,
    frequency: f64,
    q: f64,
    sample_rate: u32,
) -> Vec<f32> {
    // Web Audio's lowpass and highpass read Q in decibels. Chromium normalizes the
    // frequency before evaluating the cookbook and multiplies by 1/a0 rather than dividing;
    // keeping that operation order matters when the goal is a deep null.
    let normalized_frequency = frequency / (0.5 * sample_rate as f64);
    let resonance = 10.0f64.powf(q / 20.0);
    let theta = std::f64::consts::PI * normalized_frequency;
    let alpha = theta.sin() / (2.0 * resonance);
    let cosw = theta.cos();
    let (b0, b1, b2, a0, a1, a2) = match kind {
        BiquadKind::Lowpass => {
            let beta = (1.0 - cosw) / 2.0;
            (
                beta,
                2.0 * beta,
                beta,
                1.0 + alpha,
                -2.0 * cosw,
                1.0 - alpha,
            )
        }
        BiquadKind::Highpass => {
            let beta = (1.0 + cosw) / 2.0;
            (
                beta,
                -2.0 * beta,
                beta,
                1.0 + alpha,
                -2.0 * cosw,
                1.0 - alpha,
            )
        }
        // Only lowpass and highpass read Q in decibels; bandpass reads it as linear.
        BiquadKind::Bandpass => {
            let alpha = theta.sin() / (2.0 * q);
            (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha)
        }
    };
    let a0_inverse = 1.0 / a0;
    let c = crate::dsp::BiquadCoefficients {
        b0: b0 * a0_inverse,
        b1: b1 * a0_inverse,
        b2: b2 * a0_inverse,
        a1: a1 * a0_inverse,
        a2: a2 * a0_inverse,
    };
    let mut out = vec![0.0; input.len()];
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0, 0.0, 0.0);
    for (i, item) in out.iter_mut().enumerate() {
        let x = input[i] as f64;
        let y = c.b0 * x + c.b1 * x1 + c.b2 * x2 - c.a1 * y1 - c.a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        *item = y as f32;
    }
    out
}

/// Chromium/Web Audio convolver normalization: RMS power, empirical −58 calibration,
/// sample-rate compensation, with a silence floor.
pub fn convolver_normalization_scale(impulse: &Channels, sample_rate: u32) -> f32 {
    let channels = impulse.len() as f64;
    let length = impulse.first().map_or(0, Vec::len) as f64;
    let mut power = impulse
        .iter()
        .flatten()
        .fold(0.0f64, |s, x| s + (*x as f64) * (*x as f64));
    power = (power / (channels * length)).sqrt();
    if !power.is_finite() || power < 0.000125 {
        power = 0.000125;
    }
    let mut scale = 1.0 / power;
    scale *= 10.0f64.powf(-58.0 * 0.05);
    scale *= 44100.0 / sample_rate as f64;
    if impulse.len() == 4 {
        scale *= 0.5;
    }
    scale as f32
}

fn convolve_channel(input: &[f32], impulse: &[f32]) -> Vec<f32> {
    if input.is_empty() || impulse.is_empty() {
        return Vec::new();
    }
    let len = input.len() + impulse.len() - 1;
    let fft_len = len.next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);
    let mut a = vec![Complex32::ZERO; fft_len];
    let mut b = vec![Complex32::ZERO; fft_len];
    for (i, x) in input.iter().enumerate() {
        a[i].re = *x;
    }
    for (i, x) in impulse.iter().enumerate() {
        b[i].re = *x;
    }
    fft.process(&mut a);
    fft.process(&mut b);
    for i in 0..fft_len {
        a[i] *= b[i];
    }
    ifft.process(&mut a);
    // rustfft's inverse is unscaled.
    let scale = 1.0 / fft_len as f32;
    a[..len].iter().map(|x| x.re * scale).collect()
}

/// Stereo convolution normalized as ConvolverNode does. Stereo input/response convolve
/// left-to-left and right-to-right; mono responses are duplicated by the node model.
pub fn convolve_normalized(input: &Channels, impulse: &Channels, sample_rate: u32) -> Channels {
    let scale = convolver_normalization_scale(impulse, sample_rate);
    let response: Channels = impulse
        .iter()
        .map(|channel| {
            channel
                .iter()
                .map(|x| ((*x as f64) * scale as f64) as f32)
                .collect()
        })
        .collect();
    let mono_response = response.len() == 1;
    (0..input.len().max(response.len()).min(2))
        .map(|c| {
            let source = &input[c.min(input.len() - 1)];
            let ir = &response[if mono_response {
                0
            } else {
                c.min(response.len() - 1)
            }];
            convolve_channel(source, ir)
        })
        .collect()
}

fn linear_to_db(x: f32) -> f32 {
    20.0 * x.log10()
}
fn db_to_linear(x: f32) -> f32 {
    10.0f32.powf(x / 20.0)
}
fn finite(x: f32, default: f32) -> f32 {
    if x.is_finite() { x } else { default }
}

/// Chromium's stereo-linked DynamicsCompressorNode processing model, including the 6 ms
/// lookahead, soft-knee static curve, attack/release envelope and automatic makeup gain.
pub struct DynamicsCompressor {
    sample_rate: f32,
    threshold: f32,
    knee: f32,
    ratio: f32,
    attack: f32,
    release: f32,
    detector_average: f32,
    compressor_gain: f32,
    metering_gain: f32,
    pre_delay: [[f32; 1024]; 2],
    pre_delay_read: usize,
    pre_delay_write: usize,
    db_max_attack_compression_diff: f32,
    slope: f32,
    linear_threshold: f32,
    db_threshold: f32,
    db_knee: f32,
    knee_threshold: f32,
    db_knee_threshold: f32,
    db_yknee_threshold: f32,
    knee_shape: f32,
}

impl DynamicsCompressor {
    pub fn new(
        sample_rate: u32,
        threshold: f32,
        knee: f32,
        ratio: f32,
        attack: f32,
        release: f32,
    ) -> Self {
        let frames = (0.006 * sample_rate as f32) as usize;
        let mut this = Self {
            sample_rate: sample_rate as f32,
            threshold,
            knee,
            ratio,
            attack,
            release,
            detector_average: 0.0,
            compressor_gain: 1.0,
            metering_gain: 1.0,
            pre_delay: [[0.0; 1024]; 2],
            pre_delay_read: 0,
            pre_delay_write: frames.min(1023),
            db_max_attack_compression_diff: -1.0,
            slope: -1.0,
            linear_threshold: -1.0,
            db_threshold: -1.0,
            db_knee: -1.0,
            knee_threshold: -1.0,
            db_knee_threshold: -1.0,
            db_yknee_threshold: -1.0,
            knee_shape: -1.0,
        };
        this.update_static_curve_parameters();
        this
    }

    fn knee_curve(&self, x: f32, k: f32) -> f32 {
        if x < self.linear_threshold {
            x
        } else {
            self.linear_threshold
                + (1.0 - ((-k * (x - self.linear_threshold)) as f64).exp() as f32) / k
        }
    }

    fn saturate(&self, x: f32, k: f32) -> f32 {
        if x < self.knee_threshold {
            self.knee_curve(x, k)
        } else {
            let db_x = linear_to_db(x);
            let db_y = self.db_yknee_threshold + self.slope * (db_x - self.db_knee_threshold);
            db_to_linear(db_y)
        }
    }

    fn k_at_slope(&self, desired_slope: f32) -> f32 {
        let db_x = self.db_threshold + self.db_knee;
        let x = db_to_linear(db_x);
        let mut x2 = 1.0;
        let mut db_x2 = 0.0;
        if x >= self.linear_threshold {
            x2 = x * 1.001;
            db_x2 = linear_to_db(x2);
        }
        let (mut min_k, mut max_k, mut k) = (0.1f32, 10000.0f32, 5.0f32);
        for _ in 0..15 {
            let mut slope = 1.0;
            if x >= self.linear_threshold {
                let db_y = linear_to_db(self.knee_curve(x, k));
                let db_y2 = linear_to_db(self.knee_curve(x2, k));
                slope = (db_y2 - db_y) / (db_x2 - db_x);
            }
            if slope < desired_slope {
                max_k = k
            } else {
                min_k = k
            }
            k = (min_k * max_k).sqrt();
        }
        k
    }

    fn update_static_curve_parameters(&mut self) -> f32 {
        if self.threshold != self.db_threshold
            || self.knee != self.db_knee
            || self.ratio != 1.0 / self.slope
        {
            self.db_threshold = self.threshold;
            self.linear_threshold = db_to_linear(self.threshold);
            self.db_knee = self.knee;
            self.slope = 1.0 / self.ratio;
            let k = self.k_at_slope(1.0 / self.ratio);
            self.db_knee_threshold = self.threshold + self.knee;
            self.knee_threshold = db_to_linear(self.db_knee_threshold);
            self.db_yknee_threshold = linear_to_db(self.knee_curve(self.knee_threshold, k));
            self.knee_shape = k;
        }
        self.knee_shape
    }

    /// Processes stereo input in place length-for-length. The first 6 ms are lookahead delay.
    pub fn process(&mut self, input: &Channels) -> Channels {
        let frames_to_process = input.first().map_or(0, Vec::len);
        let mut output = vec![vec![0.0; frames_to_process], vec![0.0; frames_to_process]];
        if frames_to_process == 0 {
            return output;
        }
        let k = self.update_static_curve_parameters();
        let linear_post_gain = (1.0 / self.saturate(1.0, k)).powf(0.6);
        let attack_frames = self.attack.max(0.001) * self.sample_rate;
        let release_frames = self.sample_rate * self.release;
        let sat_release_frames = 0.0025 * self.sample_rate;

        const Z1: f32 = 0.09;
        const Z2: f32 = 0.16;
        const Z3: f32 = 0.42;
        const Z4: f32 = 0.98;
        let a_base = 0.9999999999999998 * Z1 + 1.8432219684323923e-16 * Z2
            - 1.9373394351676423e-16 * Z3
            + 8.824516011816245e-18 * Z4;
        let b_base = -1.5788320352845888 * Z1 + 2.3305837032074286 * Z2 - 0.9141194204840429 * Z3
            + 0.1623677525612032 * Z4;
        let c_base = 0.5334142869106424 * Z1 - 1.272736789213631 * Z2 + 0.9258856042207512 * Z3
            - 0.18656310191776226 * Z4;
        let d_base = 0.08783463138207234 * Z1 - 0.1694162967925622 * Z2 + 0.08588057951595272 * Z3
            - 0.00429891410546283 * Z4;
        let e_base = -0.042416883008123074 * Z1 + 0.1115693827987602 * Z2
            - 0.09764676325265872 * Z3
            + 0.028494263462021576 * Z4;
        let (a, b, c, d, e) = (
            release_frames * a_base,
            release_frames * b_base,
            release_frames * c_base,
            release_frames * d_base,
            release_frames * e_base,
        );

        let metering_release_k = 1.0 - (-1.0 / (0.325 * self.sample_rate)).exp();
        let mut frame_index = 0usize;
        while frame_index < frames_to_process {
            self.detector_average = finite(self.detector_average, 1.0);
            let desired_gain = self.detector_average;
            let scaled_desired_gain = desired_gain.asin() / std::f32::consts::FRAC_PI_2;
            let is_releasing = scaled_desired_gain > self.compressor_gain;
            let mut db_compression_diff;
            if scaled_desired_gain == 0.0 {
                db_compression_diff = if is_releasing { -1.0 } else { 1.0 };
            } else {
                db_compression_diff = linear_to_db(self.compressor_gain / scaled_desired_gain);
            }
            let envelope_rate;
            if is_releasing {
                self.db_max_attack_compression_diff = -1.0;
                db_compression_diff = finite(db_compression_diff, -1.0).clamp(-12.0, 0.0);
                let x = 0.25 * (db_compression_diff + 12.0);
                let x2 = x * x;
                let calc_release_frames = a + b * x + c * x2 + d * x2 * x + e * x2 * x2;
                let db_per_frame = 5.0 / calc_release_frames;
                envelope_rate = db_to_linear(db_per_frame);
            } else {
                db_compression_diff = finite(db_compression_diff, 1.0);
                if self.db_max_attack_compression_diff == -1.0
                    || self.db_max_attack_compression_diff < db_compression_diff
                {
                    self.db_max_attack_compression_diff = db_compression_diff;
                }
                let db_eff_atten_diff = self.db_max_attack_compression_diff.max(0.5);
                let x = 0.25 / db_eff_atten_diff;
                envelope_rate = 1.0 - x.powf(1.0 / attack_frames);
            }

            let loop_frames = 32usize.min(frames_to_process - frame_index);
            for _ in 0..loop_frames {
                let mut compressor_input = 0.0f32;
                for channel in 0..2 {
                    let source = input[channel][frame_index];
                    self.pre_delay[channel][self.pre_delay_write] = source;
                    compressor_input = compressor_input.max(source.abs());
                }
                let abs_input = compressor_input.abs();
                let shaped_input = self.saturate(abs_input, k);
                let attenuation = if abs_input <= 0.0001 {
                    1.0
                } else {
                    shaped_input / abs_input
                };
                let db_attenuation = (-linear_to_db(attenuation)).max(2.0);
                let db_per_frame = db_attenuation / sat_release_frames;
                let sat_release_rate = db_to_linear(db_per_frame) - 1.0;
                let rate = if attenuation > self.detector_average {
                    sat_release_rate
                } else {
                    1.0
                };
                self.detector_average += (attenuation - self.detector_average) * rate;
                self.detector_average = self.detector_average.min(1.0);
                self.detector_average = finite(self.detector_average, 1.0);

                if envelope_rate < 1.0 {
                    self.compressor_gain +=
                        (scaled_desired_gain - self.compressor_gain) * envelope_rate;
                } else {
                    self.compressor_gain *= envelope_rate;
                    self.compressor_gain = self.compressor_gain.min(1.0);
                }
                let post_warp_gain = (std::f32::consts::FRAC_PI_2 * self.compressor_gain).sin();
                let total_gain = linear_post_gain * post_warp_gain;
                let db_real_gain = linear_to_db(post_warp_gain);
                if db_real_gain < self.metering_gain {
                    self.metering_gain = db_real_gain;
                } else {
                    self.metering_gain += (db_real_gain - self.metering_gain) * metering_release_k;
                }
                for channel in 0..2 {
                    output[channel][frame_index] =
                        self.pre_delay[channel][self.pre_delay_read] * total_gain;
                }
                frame_index += 1;
                self.pre_delay_read = (self.pre_delay_read + 1) & 1023;
                self.pre_delay_write = (self.pre_delay_write + 1) & 1023;
            }
        }
        output
    }
}

/// The WaveShaper curve lookup: input −1…+1 maps across the curve with linear interpolation.
pub fn wave_shaper_curve_value(input: f32, curve: &[f32]) -> f32 {
    let virtual_index = 0.5 * (input as f64 + 1.0) * (curve.len() - 1) as f64;
    if virtual_index < 0.0 {
        curve[0]
    } else if virtual_index >= (curve.len() - 1) as f64 {
        curve[curve.len() - 1]
    } else {
        let index1 = virtual_index as usize;
        let index2 = index1 + 1;
        let f = virtual_index - index1 as f64;
        ((1.0 - f) * curve[index1] as f64 + f * curve[index2] as f64) as f32
    }
}

/// The shaping pass with oversample="none", which is what the score's clipper uses.
pub fn process_wave_shaper(input: &[f32], curve: &[f32]) -> Vec<f32> {
    input
        .iter()
        .map(|x| wave_shaper_curve_value(*x, curve))
        .collect()
}

/// Chromium's StereoPannerNode model. Mono is equal-power; stereo keeps the side being
/// panned toward intact and equal-power pans the opposite side into it.
pub fn stereo_pan(input: &Channels, pan: f64) -> [Vec<f32>; 2] {
    let frames = input.first().map_or(0, Vec::len);
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    let pan = pan.clamp(-1.0, 1.0);
    if input.len() == 1 {
        let angle = (pan * 0.5 + 0.5) * std::f64::consts::FRAC_PI_2;
        let gl = angle.cos();
        let gr = angle.sin();
        for i in 0..frames {
            left[i] = (input[0][i] as f64 * gl) as f32;
            right[i] = (input[0][i] as f64 * gr) as f32;
        }
    } else {
        let angle = (if pan <= 0.0 { pan + 1.0 } else { pan }) * std::f64::consts::FRAC_PI_2;
        let gl = angle.cos();
        let gr = angle.sin();
        for i in 0..frames {
            if pan <= 0.0 {
                left[i] = (input[0][i] as f64 + input[1][i] as f64 * gl) as f32;
                right[i] = (input[1][i] as f64 * gr) as f32;
            } else {
                left[i] = (input[0][i] as f64 * gl) as f32;
                right[i] = (input[1][i] as f64 + input[0][i] as f64 * gr) as f32;
            }
        }
    }
    [left, right]
}
