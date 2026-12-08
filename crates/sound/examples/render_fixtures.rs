use sound::dsp::{BiquadKind, Channels, SAMPLE_RATE};
use sound::impulse::reverb_impulse;
use sound::mixer::clip_curve;
use sound::nodes::{DynamicsCompressor, convolve_normalized, process_biquad, process_wave_shaper};
use sound::probe_signals::{
    compressor_probe_input, convolver_probe_input, limiter_probe_input, noise_probe_input,
    shaper_probe_input,
};
use sound::wav::encode_float_wav;
use std::path::Path;

fn write(out: &Path, name: &str, channels: &Channels) {
    let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    std::fs::write(out.join(name), encode_float_wav(&refs, SAMPLE_RATE)).unwrap();
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| ".scratch/sound-rust-fixtures".into());
    let out = Path::new(&out);
    std::fs::create_dir_all(out).unwrap();

    let input = compressor_probe_input();
    let mut glue = DynamicsCompressor::new(SAMPLE_RATE, -26.0, 12.0, 1.6, 0.003, 0.25);
    write(out, "compressor.wav", &glue.process(&input));

    let input = limiter_probe_input();
    let mut limiter = DynamicsCompressor::new(SAMPLE_RATE, -1.3, 0.0, 20.0, 0.0005, 0.08);
    write(out, "limiter.wav", &limiter.process(&input));

    let input = convolver_probe_input();
    let impulse = reverb_impulse(SAMPLE_RATE).to_vec();
    write(
        out,
        "convolver.wav",
        &convolve_normalized(&input, &impulse, SAMPLE_RATE),
    );

    let input = noise_probe_input(24000);
    let high: Channels = input
        .iter()
        .map(|channel| process_biquad(channel, BiquadKind::Highpass, 22.0, 1.0, SAMPLE_RATE))
        .collect();
    let both: Channels = high
        .iter()
        .map(|channel| process_biquad(channel, BiquadKind::Lowpass, 5200.0, 1.0, SAMPLE_RATE))
        .collect();
    write(out, "biquads.wav", &both);

    let input = shaper_probe_input();
    let curve = clip_curve();
    let shaped: Channels = input
        .iter()
        .map(|channel| process_wave_shaper(channel, &curve))
        .collect();
    write(out, "waveshaper.wav", &shaped);

    println!("fixture candidates -> {}", out.display());
}
