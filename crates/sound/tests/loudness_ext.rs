use sound::loudness::{Loudness, LoudnessMeter, k_weighting_biquads, measure_loudness};

const FS: u32 = 48000;

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}, tolerance {tolerance}"
    );
}

/// In-phase stereo tone segments at per-channel peak levels, continuous in phase.
fn stereo_tones(segments: &[(f64, f64)], freq: f64, sample_rate: u32) -> [Vec<f32>; 2] {
    let total: usize = segments
        .iter()
        .map(|(seconds, _)| (seconds * sample_rate as f64).round() as usize)
        .sum();
    let mut left = vec![0.0; total];
    let mut right = vec![0.0; total];
    let mut offset = 0usize;
    for (seconds, dbfs) in segments {
        let amp = 10f64.powf(dbfs / 20.0);
        let length = (seconds * sample_rate as f64).round() as usize;
        for i in 0..length {
            let sample = amp
                * (2.0 * std::f64::consts::PI * freq * (offset + i) as f64 / sample_rate as f64)
                    .sin();
            left[offset + i] = sample as f32;
            right[offset + i] = sample as f32;
        }
        offset += length;
    }
    [left, right]
}

fn push_and_read(left: &[f32], right: &[f32], sample_rate: u32) -> Loudness {
    let mut meter = LoudnessMeter::new(2, sample_rate);
    meter.push(&vec![left.to_vec(), right.to_vec()]).unwrap();
    meter.read()
}

fn measure_tones(segments: &[(f64, f64)]) -> Loudness {
    let [left, right] = stereo_tones(segments, 1000.0, FS);
    push_and_read(&left, &right, FS)
}

fn response_db(coeffs: &([f64; 3], [f64; 3]), freq: f64, sample_rate: u32) -> f64 {
    let w = 2.0 * std::f64::consts::PI * freq / sample_rate as f64;
    let num_re = coeffs.0[0] + coeffs.0[1] * w.cos() + coeffs.0[2] * (2.0 * w).cos();
    let num_im = -(coeffs.0[1] * w.sin() + coeffs.0[2] * (2.0 * w).sin());
    let den_re = 1.0 + coeffs.1[1] * w.cos() + coeffs.1[2] * (2.0 * w).cos();
    let den_im = -(coeffs.1[1] * w.sin() + coeffs.1[2] * (2.0 * w).sin());
    20.0 * (num_re.hypot(num_im) / den_re.hypot(den_im)).log10()
}

#[test]
fn derivation_keeps_response_consistent_at_44_1khz() {
    for freq in [1000.0, 10000.0] {
        let (shelf48, hp48) = k_weighting_biquads(FS);
        let (shelf44, hp44) = k_weighting_biquads(44100);
        let r48 = response_db(&shelf48, freq, FS) + response_db(&hp48, freq, FS);
        let r44 = response_db(&shelf44, freq, 44100) + response_db(&hp44, freq, 44100);
        close(r44, r48, 0.01);
    }
}

#[test]
fn ebu_tech_3341_integrated_cases() {
    let loudness = measure_tones(&[(20.0, -23.0)]);
    close(loudness.momentary, -23.0, 0.1);
    close(loudness.short_term, -23.0, 0.1);
    close(loudness.integrated, -23.0, 0.1);
    close(measure_tones(&[(20.0, -33.0)]).integrated, -33.0, 0.1);
    close(
        measure_tones(&[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)]).integrated,
        -23.0,
        0.1,
    );
    close(
        measure_tones(&[
            (10.0, -72.0),
            (10.0, -36.0),
            (60.0, -23.0),
            (10.0, -36.0),
            (10.0, -72.0),
        ])
        .integrated,
        -23.0,
        0.1,
    );
    close(
        measure_tones(&[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)]).integrated,
        -23.0,
        0.1,
    );
    close(
        measure_tones(&[(60.0, -23.0), (40.0, -34.0)]).integrated,
        -25.0,
        0.1,
    );
}

#[test]
fn ebu_case_6_channel_weighting() {
    fn tone(dbfs: f64, seconds: f64) -> Vec<f32> {
        let amp = 10f64.powf(dbfs / 20.0);
        (0..(seconds * FS as f64).round() as usize)
            .map(|i| {
                (amp * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / FS as f64).sin()) as f32
            })
            .collect()
    }
    let channels = vec![
        tone(-28.0, 20.0),
        tone(-28.0, 20.0),
        tone(-24.0, 20.0),
        tone(-30.0, 20.0),
        tone(-30.0, 20.0),
    ];
    close(measure_loudness(&channels, FS).integrated, -23.0, 0.1);
}

#[test]
fn ebu_short_term_and_momentary_cases() {
    let mut segments = Vec::new();
    for _ in 0..5 {
        segments.push((1.34, -20.0));
        segments.push((1.66, -30.0));
    }
    close(measure_tones(&segments).short_term, -23.0, 0.1);

    let mut segments = Vec::new();
    for _ in 0..25 {
        segments.push((0.18, -20.0));
        segments.push((0.22, -30.0));
    }
    let [left, right] = stereo_tones(&segments, 1000.0, FS);
    let mut meter = LoudnessMeter::new(2, FS);
    let frame = (FS / 10) as usize;
    let mut reads = 0;
    for start in (0..=left.len().saturating_sub(frame)).step_by(frame) {
        meter
            .push(&vec![
                left[start..start + frame].to_vec(),
                right[start..start + frame].to_vec(),
            ])
            .unwrap();
        if start >= FS as usize {
            close(meter.read().momentary, -23.0, 0.1);
            reads += 1;
        }
    }
    assert!(reads > 50);
}

#[test]
fn ebu_tech_3342_loudness_range_cases() {
    for (segments, expected) in [
        (vec![(20.0, -20.0), (20.0, -30.0)], 10.0),
        (vec![(20.0, -20.0), (20.0, -15.0)], 5.0),
        (vec![(20.0, -40.0), (20.0, -20.0)], 20.0),
        (
            vec![
                (20.0, -50.0),
                (20.0, -35.0),
                (20.0, -20.0),
                (20.0, -35.0),
                (20.0, -50.0),
            ],
            15.0,
        ),
    ] {
        close(measure_tones(&segments).range, expected, 1.0);
    }
    close(measure_tones(&[(20.0, -23.0)]).range, 0.0, 0.1);
}

fn true_peak_of(freq_div: f64, amplitude: f64, phase_deg: f64) -> f64 {
    let freq = FS as f64 / freq_div;
    let length = (0.5 * FS as f64).round() as usize;
    let fade = (0.01 * FS as f64).round() as usize;
    let phase = phase_deg.to_radians();
    let mut data = vec![0.0; length];
    for i in 0..length {
        let mut taper = 1.0;
        if i < fade {
            taper = i as f64 / fade as f64
        }
        if i >= length - fade {
            taper = (length - i) as f64 / fade as f64
        }
        data[i] = (amplitude
            * (2.0 * std::f64::consts::PI * freq * i as f64 / FS as f64 + phase).sin()
            * taper) as f32;
    }
    push_and_read(&data, &data.clone(), FS).true_peak
}

#[test]
fn true_peak_ebu_cases() {
    for (freq_div, amplitude, phase) in [
        (4.0, 0.5, 0.0),
        (4.0, 0.5, 45.0),
        (6.0, 0.5, 60.0),
        (8.0, 0.5, 67.5),
    ] {
        let peak = true_peak_of(freq_div, amplitude, phase);
        assert!(peak <= -6.0 + 0.2 && peak >= -6.0 - 0.4, "peak {peak}");
    }
    let peak = true_peak_of(4.0, 1.41, 45.0);
    assert!(peak <= 3.0 + 0.2 && peak >= 3.0 - 0.4, "peak {peak}");
}

#[test]
fn true_peak_intersample_overshoot() {
    let freq = FS as f64 / 4.0;
    let length = (0.25 * FS as f64).round() as usize;
    let data: Vec<f32> = (0..length)
        .map(|i| {
            (2.0 * std::f64::consts::PI * freq * i as f64 / FS as f64 + std::f64::consts::FRAC_PI_4)
                .sin() as f32
        })
        .collect();
    let sample_peak = data.iter().fold(0.0f64, |m, x| m.max((*x as f64).abs()));
    close(sample_peak, std::f64::consts::FRAC_1_SQRT_2, 1e-6);
    let true_peak = push_and_read(&data, &data.clone(), FS).true_peak;
    close(true_peak - 20.0 * sample_peak.log10(), 3.01, 0.3);
}

#[test]
fn meter_behavior_reset_errors_and_partial_frames() {
    let [left, _unused_right] = stereo_tones(&[(20.0, -23.0)], 1000.0, FS);
    let stereo = push_and_read(&left, &left.clone(), FS);
    let mono = measure_loudness(&vec![left.clone()], FS);
    close(stereo.integrated, -23.0, 0.1);
    close(mono.integrated, -26.0, 0.1);
    close(stereo.integrated - mono.integrated, 3.0, 0.05);

    let [left44, right44] = stereo_tones(&[(20.0, -23.0)], 1000.0, 44100);
    close(
        push_and_read(&left44, &right44, 44100).integrated,
        -23.0,
        0.1,
    );

    let silence = push_and_read(&vec![0.0; FS as usize], &vec![0.0; FS as usize], FS);
    for value in [
        silence.integrated,
        silence.momentary,
        silence.short_term,
        silence.true_peak,
        silence.range,
    ] {
        assert_eq!(value, f64::NEG_INFINITY);
    }
    let mut fresh = LoudnessMeter::new(2, FS);
    let empty = fresh.read();
    for value in [
        empty.integrated,
        empty.momentary,
        empty.short_term,
        empty.true_peak,
        empty.range,
    ] {
        assert_eq!(value, f64::NEG_INFINITY);
    }

    let [left5, right5] = stereo_tones(&[(5.0, -20.0)], 1000.0, FS);
    fresh.push(&vec![left5.clone(), right5.clone()]).unwrap();
    assert_ne!(fresh.read().integrated, f64::NEG_INFINITY);
    fresh.reset();
    assert_eq!(fresh.read().integrated, f64::NEG_INFINITY);
    fresh.push(&vec![left5.clone(), right5.clone()]).unwrap();
    close(
        fresh.read().integrated,
        push_and_read(&left5, &right5, FS).integrated,
        1e-9,
    );

    assert!(
        LoudnessMeter::new(2, FS)
            .push(&vec![vec![0.0; 100], vec![0.0; 99]])
            .is_err()
    );
    let [leftp, rightp] = stereo_tones(&[(20.03, -23.0)], 1000.0, FS);
    close(push_and_read(&leftp, &rightp, FS).integrated, -23.0, 0.1);
}

#[test]
fn arbitrary_block_sizes_are_bit_identical() {
    let [left, right] = stereo_tones(&[(10.0, -23.0), (5.0, -30.0), (10.0, -18.0)], 1000.0, FS);
    let whole = push_and_read(&left, &right, FS);
    let mut meter = LoudnessMeter::new(2, FS);
    let mut offset = 0usize;
    for size in [1usize, 7, 4799, 4800, 4801, 100000, 13] {
        let end = (offset + size).min(left.len());
        meter
            .push(&vec![
                left[offset..end].to_vec(),
                right[offset..end].to_vec(),
            ])
            .unwrap();
        offset = end;
    }
    meter
        .push(&vec![left[offset..].to_vec(), right[offset..].to_vec()])
        .unwrap();
    let chunked = meter.read();
    assert_eq!(chunked.momentary, whole.momentary);
    assert_eq!(chunked.short_term, whole.short_term);
    close(chunked.integrated, whole.integrated, 1e-9);
    close(chunked.range, whole.range, 1e-9);
    assert_eq!(chunked.true_peak, whole.true_peak);
}
