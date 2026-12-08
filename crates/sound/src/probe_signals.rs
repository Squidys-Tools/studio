use crate::dsp::Channels;

// Deterministic probe signals shared by the Chromium fixture tests and the manual
// fixture-candidate renderer. They mirror tools/reference/sound-chromium-page.ts exactly.

fn stereo(frames: usize, mut fill: impl FnMut(usize) -> [f32; 2]) -> Channels {
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    for i in 0..frames {
        let [l, r] = fill(i);
        left[i] = l;
        right[i] = r;
    }
    vec![left, right]
}

fn xorshift_noise(seed: u32) -> impl FnMut() -> f32 {
    let mut state = seed;
    move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state as f32 / 4294967296.0) * 2.0 - 1.0
    }
}

pub fn compressor_probe_input() -> Channels {
    stereo(48000, |i| {
        let t = i as f64 / 48000.0;
        let amp = if t < 0.2 {
            0.08
        } else if t < 0.55 {
            1.35
        } else if t < 0.8 {
            0.25
        } else {
            0.9
        };
        [
            (amp * (2.0 * std::f64::consts::PI * 440.0 * t).sin()) as f32,
            (0.72 * amp * (2.0 * std::f64::consts::PI * 330.0 * t + 0.4).sin()) as f32,
        ]
    })
}

pub fn limiter_probe_input() -> Channels {
    stereo(24000, |i| {
        let t = i as f64 / 48000.0;
        let burst = if (0.1..0.15).contains(&t) || (0.3..0.33).contains(&t) {
            2.4
        } else {
            0.18
        };
        let click = if i == 9600 { 1.5 } else { 0.0 };
        [
            (burst * (2.0 * std::f64::consts::PI * 700.0 * t).sin() + click) as f32,
            (burst * 0.8 * (2.0 * std::f64::consts::PI * 510.0 * t + 0.2).sin() - click * 0.7)
                as f32,
        ]
    })
}

pub fn convolver_probe_input() -> Channels {
    let mut noise_l = xorshift_noise(12345);
    let mut noise_r = xorshift_noise(67890);
    stereo(48000, |i| {
        let t = i as f64 / 48000.0;
        let burst = if t < 0.12 { (-t * 30.0).exp() } else { 0.0 };
        let click_l = if i == 9600 {
            0.8
        } else if i == 16800 {
            -0.6
        } else {
            0.0
        };
        let click_r = if i == 12000 {
            -0.7
        } else if i == 19200 {
            0.5
        } else {
            0.0
        };
        [
            (burst * noise_l() as f64 + click_l) as f32,
            (burst * noise_r() as f64 + click_r) as f32,
        ]
    })
}

pub fn noise_probe_input(frames: usize) -> Channels {
    let mut noise_l = xorshift_noise(24680);
    let mut noise_r = xorshift_noise(13579);
    stereo(frames, |_| [0.55 * noise_l(), 0.55 * noise_r()])
}

pub fn shaper_probe_input() -> Channels {
    stereo(12000, |i| {
        let t = i as f64 / 48000.0;
        let x = 1.4 * (t / 0.25) * (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
        [x as f32, (-0.9 * x) as f32]
    })
}
