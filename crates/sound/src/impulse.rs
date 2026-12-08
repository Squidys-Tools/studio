use crate::prng::create_prng;

pub const REVERB_SECONDS: f64 = 5.5;

// The room's impulse: stereo noise decaying as (1 − t/T)^3.2, true zero at the tail so the
// convolution ends without a click — the polynomial decay the mixer's insert strip shows.
pub fn impulse_samples(frames: usize, channels: &mut [Vec<f32>; 2], seed: u32) {
    for (c, channel) in channels.iter_mut().enumerate() {
        let mut random = create_prng(seed.wrapping_add((c as u32).wrapping_mul(0x9e3779b9)));
        for i in 0..frames {
            let noise = random.next() * 2.0 - 1.0;
            // Dividing by frames − 1 lands the last sample on exactly zero.
            let u = i as f64 / (frames - 1) as f64;
            channel[i] = (noise * (1.0 - u).powf(3.2)) as f32;
        }
    }
}

pub fn impulse_buffer(seconds: f64, seed: u32, sample_rate: u32) -> [Vec<f32>; 2] {
    let frames = (seconds * sample_rate as f64).round() as usize;
    let mut channels = [vec![0.0; frames], vec![0.0; frames]];
    impulse_samples(frames, &mut channels, seed);
    channels
}

pub fn reverb_impulse(sample_rate: u32) -> [Vec<f32>; 2] {
    impulse_buffer(REVERB_SECONDS, 11, sample_rate)
}

/// Seconds until the impulse's mean-square energy in a 50 ms window falls below `floor`
/// times its first window's — the decay time a test can hold the envelope to.
pub fn impulse_decay_seconds(channel: &[f32], sample_rate: u32, floor: f64) -> f64 {
    let window = (0.05 * sample_rate as f64).round() as usize;
    let mut first = 0.0;
    for item in channel.iter().take(window) {
        first += (*item as f64) * (*item as f64);
    }
    let mut start = window;
    while start + window <= channel.len() {
        let mut energy = 0.0;
        for item in &channel[start..start + window] {
            energy += (*item as f64) * (*item as f64);
        }
        if energy / first < floor {
            return start as f64 / sample_rate as f64;
        }
        start += window;
    }
    channel.len() as f64 / sample_rate as f64
}
