use crate::dsp::Channels;
use std::sync::LazyLock;

// ITU-R BS.1770-4 / EBU R128 loudness: analog-prototype K weighting, 100 ms frames,
// 400 ms gating blocks at 75% overlap, 3 s range windows, absolute/relative gates, and
// BS.1770's 12-tap 4× true-peak interpolator.
#[derive(Clone, Copy, Debug)]
pub struct Loudness {
    pub integrated: f64,
    pub momentary: f64,
    pub short_term: f64,
    pub true_peak: f64,
    pub range: f64,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            integrated: f64::NEG_INFINITY,
            momentary: f64::NEG_INFINITY,
            short_term: f64::NEG_INFINITY,
            true_peak: f64::NEG_INFINITY,
            range: f64::NEG_INFINITY,
        }
    }
}

pub type BiquadCoefficients = ([f64; 3], [f64; 3]);

pub fn k_weighting_biquads(sample_rate: u32) -> (BiquadCoefficients, BiquadCoefficients) {
    let f0 = 1681.974450955533;
    let gain = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (std::f64::consts::PI * f0 / sample_rate as f64).tan();
    let vh = 10.0f64.powf(gain / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = (
        [
            (vh + vb * k / q + k * k) / a0,
            (2.0 * (k * k - vh)) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        [1.0, (2.0 * (k * k - 1.0)) / a0, (1.0 - k / q + k * k) / a0],
    );
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (std::f64::consts::PI * f0 / sample_rate as f64).tan();
    let a0 = 1.0 + k / q + k * k;
    let highpass = (
        [1.0, -2.0, 1.0],
        [1.0, (2.0 * (k * k - 1.0)) / a0, (1.0 - k / q + k * k) / a0],
    );
    (shelf, highpass)
}

const TRUE_PEAK_PHASES: [[f64; 12]; 4] = [
    [
        0.001708984375,
        0.010986328125,
        -0.0196533203125,
        0.033203125,
        -0.0594482421875,
        0.1373291015625,
        0.97216796875,
        -0.102294921875,
        0.047607421875,
        -0.026611328125,
        0.014892578125,
        -0.00830078125,
    ],
    [
        -0.0291748046875,
        0.029296875,
        -0.0517578125,
        0.089111328125,
        -0.16650390625,
        0.465087890625,
        0.77978515625,
        -0.2003173828125,
        0.1015625,
        -0.0582275390625,
        0.0330810546875,
        -0.0189208984375,
    ],
    [
        -0.0189208984375,
        0.0330810546875,
        -0.0582275390625,
        0.1015625,
        -0.2003173828125,
        0.77978515625,
        0.465087890625,
        -0.16650390625,
        0.089111328125,
        -0.0517578125,
        0.029296875,
        -0.0291748046875,
    ],
    [
        -0.00830078125,
        0.014892578125,
        -0.026611328125,
        0.047607421875,
        -0.102294921875,
        0.97216796875,
        0.1373291015625,
        -0.0594482421875,
        0.033203125,
        -0.0196533203125,
        0.010986328125,
        0.001708984375,
    ],
];

const BIN_LU: f64 = 0.01;
const BIN_COUNT: usize = 11000;
static BIN_ENERGIES: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..BIN_COUNT)
        .map(|bin| 10.0f64.powf((-70.0 + (bin as f64 + 0.5) * BIN_LU + 0.691) / 10.0))
        .collect()
});
const ABSOLUTE_GATE_ENERGY: f64 = 1.1720232976457085e-7;

fn energy_bin(energy: f64) -> usize {
    let bin = ((-0.691 + 10.0 * energy.log10() + 70.0) / BIN_LU).floor() as i32;
    bin.clamp(0, BIN_COUNT as i32 - 1) as usize
}
fn loudness(energy: f64) -> f64 {
    if energy > 0.0 {
        -0.691 + 10.0 * energy.log10()
    } else {
        f64::NEG_INFINITY
    }
}
fn channel_weight(channel_count: usize, index: usize) -> f64 {
    if index <= 2 {
        1.0
    } else if channel_count <= 5 {
        1.41
    } else if index <= 5 {
        1.41
    } else {
        0.0
    }
}

struct ChannelState {
    weight: f64,
    s1: f64,
    s2: f64,
    r1: f64,
    r2: f64,
    ring: [f64; 24],
    index: usize,
    max: f64,
}

pub struct LoudnessMeter {
    sample_rate: u32,
    frame_size: usize,
    channel_count: usize,
    frame_energies: [f64; 30],
    block_histogram: Vec<usize>,
    short_histogram: Vec<usize>,
    channels: Vec<ChannelState>,
    frame_index: usize,
    frame_fill: usize,
    frames_completed: usize,
    frame_energy: f64,
    sum4: f64,
    sum30: f64,
    shelf: BiquadCoefficients,
    highpass: BiquadCoefficients,
}

impl LoudnessMeter {
    pub fn new(channel_count: usize, sample_rate: u32) -> Self {
        let (shelf, highpass) = k_weighting_biquads(sample_rate);
        Self {
            sample_rate,
            frame_size: ((sample_rate as f64 * 100.0) / 1000.0).round().max(1.0) as usize,
            channel_count,
            frame_energies: [0.0; 30],
            block_histogram: vec![0; BIN_COUNT],
            short_histogram: vec![0; BIN_COUNT],
            channels: (0..channel_count)
                .map(|c| ChannelState {
                    weight: channel_weight(channel_count, c),
                    s1: 0.0,
                    s2: 0.0,
                    r1: 0.0,
                    r2: 0.0,
                    ring: [0.0; 24],
                    index: 0,
                    max: 0.0,
                })
                .collect(),
            frame_index: 0,
            frame_fill: 0,
            frames_completed: 0,
            frame_energy: 0.0,
            sum4: 0.0,
            sum30: 0.0,
            shelf,
            highpass,
        }
    }

    fn complete_frame(&mut self, energy: f64) {
        self.sum30 += energy - self.frame_energies[self.frame_index];
        self.sum4 += energy - self.frame_energies[(self.frame_index + 26) % 30];
        self.frame_energies[self.frame_index] = energy;
        self.frames_completed += 1;
        if self.frames_completed >= 4 {
            let block = self.sum4 / (4.0 * self.frame_size as f64);
            if block >= ABSOLUTE_GATE_ENERGY {
                self.block_histogram[energy_bin(block)] += 1;
            }
        }
        if self.frames_completed >= 30 {
            let short = self.sum30 / (30.0 * self.frame_size as f64);
            if short >= ABSOLUTE_GATE_ENERGY {
                self.short_histogram[energy_bin(short)] += 1;
            }
        }
        self.frame_index = (self.frame_index + 1) % 30;
        self.frame_fill = 0;
    }

    pub fn push(&mut self, arrays: &Channels) -> Result<(), String> {
        if arrays.len() != self.channel_count || arrays.iter().any(|c| c.len() != arrays[0].len()) {
            return Err("loudness meter: channel count or lengths differ".into());
        }
        let (shb, sha) = self.shelf;
        let (hpb, hpa) = self.highpass;
        for i in 0..arrays[0].len() {
            let mut weighted_squares = 0.0;
            for c in 0..self.channel_count {
                let input = arrays[c][i] as f64;
                let ch = &mut self.channels[c];
                let shelf_out = shb[0] * input + ch.s1;
                ch.s1 = shb[1] * input - sha[1] * shelf_out + ch.s2;
                ch.s2 = shb[2] * input - sha[2] * shelf_out;
                let out = shelf_out + ch.r1;
                ch.r1 = hpb[1] * shelf_out - hpa[1] * out + ch.r2;
                ch.r2 = shelf_out - hpa[2] * out;
                weighted_squares += ch.weight * out * out;
                ch.ring[ch.index] = input;
                ch.ring[ch.index + 12] = input;
                for taps in TRUE_PEAK_PHASES {
                    let mut acc = 0.0;
                    for tap in 0..12 {
                        acc += taps[tap] * ch.ring[ch.index + 12 - tap];
                    }
                    ch.max = ch.max.max(acc.abs());
                }
                ch.index = (ch.index + 1) % 12;
            }
            self.frame_energy += weighted_squares;
            self.frame_fill += 1;
            if self.frame_fill == self.frame_size {
                let energy = self.frame_energy;
                self.complete_frame(energy);
                self.frame_energy = 0.0;
            }
        }
        Ok(())
    }

    fn integrated(&self) -> f64 {
        let mut count = 0usize;
        let mut sum = 0.0;
        for bin in 0..BIN_COUNT {
            let n = self.block_histogram[bin];
            count += n;
            sum += n as f64 * BIN_ENERGIES[bin];
        }
        if count == 0 {
            return f64::NEG_INFINITY;
        }
        let gate = sum / count as f64 * 0.1;
        let mut count = 0usize;
        let mut sum = 0.0;
        for bin in 0..BIN_COUNT {
            if BIN_ENERGIES[bin] > gate {
                let n = self.block_histogram[bin];
                count += n;
                sum += n as f64 * BIN_ENERGIES[bin];
            }
        }
        if count == 0 {
            f64::NEG_INFINITY
        } else {
            loudness(sum / count as f64)
        }
    }

    fn range(&self) -> f64 {
        let mut count = 0usize;
        let mut sum = 0.0;
        for bin in 0..BIN_COUNT {
            let n = self.short_histogram[bin];
            count += n;
            sum += n as f64 * BIN_ENERGIES[bin];
        }
        if count == 0 {
            return f64::NEG_INFINITY;
        }
        let gate = sum / count as f64 * 0.01;
        let mut low_bin = 0usize;
        while low_bin < BIN_COUNT && BIN_ENERGIES[low_bin] < gate {
            low_bin += 1
        }
        let gated_count: usize = self.short_histogram[low_bin..].iter().sum();
        if gated_count == 0 {
            return f64::NEG_INFINITY;
        }
        let low_rank = ((gated_count - 1) as f64 * 0.1).round() as usize;
        let high_rank = ((gated_count - 1) as f64 * 0.95).round() as usize;
        let (mut low, mut high, mut cumulative) = (-1i32, -1i32, 0usize);
        for bin in low_bin..BIN_COUNT {
            cumulative += self.short_histogram[bin];
            if low < 0 && cumulative > low_rank {
                low = bin as i32
            }
            if cumulative > high_rank {
                high = bin as i32;
                break;
            }
        }
        if low < 0 || high < 0 {
            f64::NEG_INFINITY
        } else {
            (high - low) as f64 * BIN_LU
        }
    }

    pub fn read(&self) -> Loudness {
        Loudness {
            momentary: loudness(self.sum4 / (4.0 * self.frame_size as f64)),
            short_term: loudness(self.sum30 / (30.0 * self.frame_size as f64)),
            integrated: self.integrated(),
            true_peak: {
                let peak = self.channels.iter().fold(0.0f64, |m, c| m.max(c.max));
                if peak > 0.0 {
                    20.0 * peak.log10()
                } else {
                    f64::NEG_INFINITY
                }
            },
            range: self.range(),
        }
    }

    pub fn reset(&mut self) {
        let channels = self.channel_count;
        let rate = self.sample_rate;
        *self = Self::new(channels, rate);
    }
}

pub fn measure_loudness(channels: &Channels, sample_rate: u32) -> Loudness {
    let mut meter = LoudnessMeter::new(channels.len(), sample_rate);
    meter.push(channels).expect("matching loudness channels");
    meter.read()
}
