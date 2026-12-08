use crate::dsp::Channels;

// Sample-domain measurement behind meters(), spectrum() while paused, and render-time
// statistics. Linear peak/RMS first; conversion to dBFS happens only at the meter edge.
pub const METER_WINDOW: f64 = 0.3;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinearStats {
    pub peak: f64,
    pub rms: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelMeter {
    pub peak: f64,
    pub rms: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meter {
    pub peak: f64,
    pub rms: f64,
    pub left: ChannelMeter,
    pub right: ChannelMeter,
}

fn frame_window(
    length: usize,
    sample_rate: u32,
    at_seconds: f64,
    window_seconds: f64,
) -> (usize, usize) {
    let end = ((at_seconds * sample_rate as f64).round() as usize).min(length);
    let start = end.saturating_sub((window_seconds * sample_rate as f64).round() as usize);
    (start, end.saturating_sub(start))
}

/// Peak and RMS of every channel summed, over `frames` from `start`. Linear, not dB.
pub fn window_stats(channels: &[Vec<f32>], start: usize, frames: usize) -> LinearStats {
    let mut peak = 0.0f64;
    let mut sum_squares = 0.0f64;
    let mut count = 0usize;
    for channel in channels {
        let end = (start + frames).min(channel.len());
        for i in start..end {
            let value = (channel[i] as f64).abs();
            peak = peak.max(value);
            sum_squares += value * value;
            count += 1;
        }
    }
    LinearStats {
        peak,
        rms: if count > 0 {
            (sum_squares / count as f64).sqrt()
        } else {
            0.0
        },
    }
}

/// One channel's peak and RMS over `frames` from `start`. Linear, not dB.
pub fn channel_stats(channel: &[f32], start: usize, frames: usize) -> LinearStats {
    let mut peak = 0.0f64;
    let mut sum_squares = 0.0f64;
    let end = (start + frames).min(channel.len());
    for i in start..end {
        let value = (channel[i] as f64).abs();
        peak = peak.max(value);
        sum_squares += value * value;
    }
    let count = end.saturating_sub(start);
    LinearStats {
        peak,
        rms: if count > 0 {
            (sum_squares / count as f64).sqrt()
        } else {
            0.0
        },
    }
}

fn to_db(linear: f64) -> f64 {
    if linear > 0.0 {
        20.0 * linear.log10()
    } else {
        -90.0
    }
}

/// Stereo meter in dBFS from two channels' linear stats, combined and per side.
pub fn meter_from_channel_stats(left: LinearStats, right: LinearStats, scale: f64) -> Meter {
    let channel = |stats: LinearStats| ChannelMeter {
        peak: to_db(stats.peak * scale),
        rms: to_db(stats.rms * scale),
    };
    Meter {
        peak: to_db(left.peak.max(right.peak) * scale),
        rms: to_db(((left.rms * left.rms + right.rms * right.rms) / 2.0).sqrt() * scale),
        left: channel(left),
        right: channel(right),
    }
}

/// Meter in dBFS over the window ending at the playhead. `scale` applies the fader.
pub fn meter_at(
    channels: &Channels,
    sample_rate: u32,
    at_seconds: f64,
    scale: f64,
    window_seconds: f64,
) -> Meter {
    let length = channels.first().map_or(0, Vec::len);
    let (start, frames) = frame_window(length, sample_rate, at_seconds, window_seconds);
    let silent = ChannelMeter {
        peak: -90.0,
        rms: -90.0,
    };
    if frames == 0 || channels.is_empty() {
        return Meter {
            peak: -90.0,
            rms: -90.0,
            left: silent,
            right: silent,
        };
    }
    let left = channel_stats(&channels[0], start, frames);
    let right = channel_stats(channels.get(1).unwrap_or(&channels[0]), start, frames);
    meter_from_channel_stats(left, right, scale)
}

/// Peak/RMS over the whole buffer in dBFS — the render statistics.
pub fn buffer_stats(channels: &Channels) -> Meter {
    let stats = window_stats(channels, 0, channels.first().map_or(0, Vec::len));
    Meter {
        peak: to_db(stats.peak),
        rms: to_db(stats.rms),
        left: ChannelMeter {
            peak: to_db(stats.peak),
            rms: to_db(stats.rms),
        },
        right: ChannelMeter {
            peak: to_db(stats.peak),
            rms: to_db(stats.rms),
        },
    }
}

/// Iterative radix-2 FFT, in place, with real and imaginary parts in separate arrays.
pub fn fft_in_place(real: &mut [f64], imag: &mut [f64]) {
    assert_eq!(real.len(), imag.len());
    let n = real.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while bit != 0 && j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            real.swap(i, j);
            imag.swap(i, j);
        }
    }
    let mut size = 2usize;
    while size <= n {
        let half = size / 2;
        let step = -2.0 * std::f64::consts::PI / size as f64;
        for start in (0..n).step_by(size) {
            for k in 0..half {
                let angle = step * k as f64;
                let cos = angle.cos();
                let sin = angle.sin();
                let a = start + k;
                let b = a + half;
                let re = real[b] * cos - imag[b] * sin;
                let im = real[b] * sin + imag[b] * cos;
                real[b] = real[a] - re;
                imag[b] = imag[a] - im;
                real[a] += re;
                imag[a] += im;
            }
        }
        size *= 2;
    }
}

/// dB magnitudes of a Hann-windowed FFT of raw channels summed to mono, over `frames`
/// from `start` in samples.
pub fn spectrum_of_channels(
    channels: &[Vec<f32>],
    start: usize,
    frames: usize,
    bins: usize,
) -> Vec<f32> {
    let size = bins * 2;
    let mut real = vec![0.0; size];
    let mut imag = vec![0.0; size];
    let count = frames.min(size);
    for i in 0..count {
        let mut sample = 0.0f64;
        for channel in channels {
            sample += channel.get(start + i).copied().unwrap_or(0.0) as f64;
        }
        let hann = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / (size - 1) as f64).cos());
        real[i] = sample / channels.len() as f64 * hann;
    }
    fft_in_place(&mut real, &mut imag);
    (0..bins)
        .map(|i| {
            let magnitude = real[i].hypot(imag[i]) / size as f64;
            to_db(magnitude * 4.0) as f32
        })
        .collect()
}

/// dB magnitudes of a Hann-windowed FFT of the buffer summed to mono at the window
/// ending at the playhead.
pub fn spectrum_at(
    channels: &Channels,
    sample_rate: u32,
    at_seconds: f64,
    window_seconds: f64,
    bins: usize,
) -> Vec<f32> {
    let length = channels.first().map_or(0, Vec::len);
    let (start, frames) = frame_window(length, sample_rate, at_seconds, window_seconds);
    spectrum_of_channels(channels, start, frames, bins)
}

/// Whole-buffer spectrum convenience used by probes.
pub fn spectrum(channels: &Channels) -> Vec<f32> {
    let frames = channels.first().map_or(0, Vec::len);
    spectrum_of_channels(channels, 0, frames, 1024)
}
