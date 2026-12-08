use sound::measure::{fft_in_place, meter_at, spectrum_at, window_stats};

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}"
    );
}

#[test]
fn window_stats_measures_only_the_window() {
    let mut channel = vec![0.0f32; 1000];
    channel[..100].fill(0.1);
    channel[500..600].fill(0.8);
    channel[900..].fill(0.01);
    let stats = window_stats(&[channel.clone()], 480, 160);
    close(stats.peak, 0.8, 1e-5);
    assert!(stats.rms > 0.3);
    let before = window_stats(&[channel], 0, 100);
    close(before.peak, 0.1, 1e-5);
}

#[test]
fn window_stats_averages_channel_power() {
    let a = vec![0.5f32; 100];
    let b = vec![0.5f32; 100];
    let mono = window_stats(&[a.clone()], 0, 100);
    let stereo = window_stats(&[a, b], 0, 100);
    close(stereo.rms, mono.rms, 1e-12);
    close(stereo.peak, 0.5, 1e-12);
}

#[test]
fn fft_puts_a_pure_tone_in_its_bin() {
    let size = 2048usize;
    let bin = 32usize;
    let mut real = vec![0.0; size];
    let mut imag = vec![0.0; size];
    for i in 0..size {
        real[i] = (2.0 * std::f64::consts::PI * bin as f64 * i as f64 / size as f64).cos();
    }
    fft_in_place(&mut real, &mut imag);
    let mut peak_bin = 0usize;
    let mut peak = 0.0f64;
    for i in 0..size / 2 {
        let magnitude = real[i].hypot(imag[i]);
        if magnitude > peak {
            peak = magnitude;
            peak_bin = i;
        }
    }
    assert_eq!(peak_bin, bin);
}

#[test]
fn spectrum_reads_the_window_at_the_playhead() {
    let sample_rate = 48000u32;
    let length = sample_rate as usize * 2;
    let mut channel = vec![0.0f32; length];
    for i in sample_rate as usize..length {
        channel[i] =
            (2.0 * std::f64::consts::PI * 440.0 * i as f64 / sample_rate as f64).sin() as f32 * 0.8;
    }
    let buffer = vec![channel];
    let early = spectrum_at(&buffer, sample_rate, 0.5, 0.3, 1024);
    let late = spectrum_at(&buffer, sample_rate, 1.9, 0.3, 1024);
    let peak = |bins: &[f32]| bins.iter().fold(f32::NEG_INFINITY, |m, x| m.max(*x));
    assert!(
        peak(&late) > peak(&early) + 20.0,
        "early {} late {}",
        peak(&early),
        peak(&late)
    );
}

#[test]
fn meter_at_reports_each_channel_and_power_combined_rms() {
    let left = vec![0.5f32; 48000];
    let right = vec![0.125f32; 48000];
    let meter = meter_at(&vec![left, right], 48000, 0.9, 1.0, 0.3);
    close(meter.left.peak, 20.0 * 0.5f64.log10(), 0.1);
    close(meter.right.peak, 20.0 * 0.125f64.log10(), 0.1);
    close(meter.left.rms, meter.left.peak, 1e-5);
    close(meter.peak, meter.left.peak, 1e-5);

    let left = vec![0.5f32; 48000];
    let right = vec![0.5f32; 48000];
    let meter = meter_at(&vec![left, right], 48000, 0.9, 1.0, 0.3);
    close(meter.rms, 20.0 * 0.5f64.log10(), 0.1);
}

#[test]
fn a_silent_channel_reads_its_own_silence() {
    let left = vec![0.5f32; 48000];
    let right = vec![0.0f32; 48000];
    let meter = meter_at(&vec![left, right], 48000, 0.9, 1.0, 0.3);
    close(meter.left.peak, 20.0 * 0.5f64.log10(), 0.1);
    assert_eq!(meter.right.peak, -90.0);
    close(meter.peak, meter.left.peak, 1e-5);
}
