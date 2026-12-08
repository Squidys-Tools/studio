use crate::dsp::Channels;
use crate::loudness::{k_weighting_biquads, measure_loudness};
use crate::measure::fft_in_place;
use crate::wav::read_wav;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;
use serde::Serialize;
use std::path::Path;

const FLOOR_DB: f64 = -300.0;

fn db20(linear: f64) -> f64 {
    if linear > 0.0 {
        20.0 * linear.log10()
    } else {
        FLOOR_DB
    }
}

fn db10(power: f64) -> f64 {
    if power > 0.0 {
        10.0 * power.log10()
    } else {
        FLOOR_DB
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowComparison {
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub reference_rms_dbfs: f64,
    pub candidate_rms_dbfs: f64,
    pub residual_rms_dbfs: f64,
    pub residual_peak_dbfs: f64,
    /// Residual RMS minus reference RMS in this window; more negative is a deeper null.
    pub null_db: f64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BandComparison {
    pub center_hz: f64,
    pub reference_db: f64,
    pub candidate_db: f64,
    /// Candidate band energy minus reference band energy, in dB.
    pub delta_db: f64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessCurvePoint {
    pub t: f64,
    pub reference: f64,
    pub candidate: f64,
    /// Candidate minus reference short-term loudness, in LU.
    pub delta: f64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessComparison {
    pub reference_integrated_lufs: f64,
    pub candidate_integrated_lufs: f64,
    pub delta_integrated_lu: f64,
    pub reference_true_peak_dbtp: f64,
    pub candidate_true_peak_dbtp: f64,
    pub delta_true_peak_db: f64,
    pub short_term_delta_rms_lu: f64,
    pub short_term_delta_max_abs_lu: f64,
    pub short_term_delta_max_abs_at_seconds: f64,
    pub short_term_curve: Vec<LoudnessCurvePoint>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub reference_path: String,
    pub candidate_path: String,
    pub sample_rate: u32,
    pub channels: usize,
    pub reference_frames: usize,
    pub candidate_frames: usize,
    /// Positive means the candidate is delayed relative to the reference by this many samples.
    pub offset_samples: i32,
    pub offset_seconds: f64,
    pub overlap_frames: usize,
    pub overlap_seconds: f64,
    pub reference_rms_dbfs: f64,
    pub reference_peak_dbfs: f64,
    pub candidate_rms_dbfs: f64,
    pub candidate_peak_dbfs: f64,
    pub residual_rms_dbfs: f64,
    pub residual_peak_dbfs: f64,
    /// Residual RMS minus reference RMS; more negative is a deeper null.
    pub null_db: f64,
    pub loudness: LoudnessComparison,
    pub bands: Vec<BandComparison>,
    pub windows: Vec<WindowComparison>,
}

fn mono_downmix(channels: &Channels) -> Vec<f32> {
    let frames = channels.first().map_or(0, Vec::len);
    let mut out = vec![0.0; frames];
    for i in 0..frames {
        let mut sum = 0.0;
        for channel in channels {
            sum += channel[i];
        }
        out[i] = sum / channels.len().max(1) as f32;
    }
    out
}

/// Cross-correlation lag for `sum reference[n] * candidate[n + lag]`. Positive lag means
/// the candidate is late. The FFT evaluates every integral lag; ties on periodic material
/// resolve to the smallest absolute lag so an exact zero-offset match never reports a period.
fn find_offset(reference: &Channels, candidate: &Channels) -> Result<i32, String> {
    let reference_mono = mono_downmix(reference);
    let candidate_mono = mono_downmix(candidate);
    let n = reference_mono.len();
    let m = candidate_mono.len();
    if n == 0 || m == 0 {
        return Ok(0);
    }
    let convolution_len = n + m - 1;
    let fft_len = convolution_len.next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);
    let mut a = vec![Complex32::ZERO; fft_len];
    let mut b = vec![Complex32::ZERO; fft_len];
    for (i, sample) in reference_mono.iter().enumerate() {
        a[n - 1 - i].re = *sample;
    }
    for (i, sample) in candidate_mono.iter().enumerate() {
        b[i].re = *sample;
    }
    fft.process(&mut a);
    fft.process(&mut b);
    for i in 0..fft_len {
        a[i] *= b[i];
    }
    ifft.process(&mut a);
    let scale = 1.0 / fft_len as f32;

    let shorter = n.min(m);
    let min_overlap = (shorter / 4).clamp(1, 4800);
    let n_i64 = n as i64;
    let m_i64 = m as i64;
    let mut best_lag = 0i64;
    let mut best = 0.0f64;
    let mut have_best = false;
    for lag in -(n_i64 - 1)..=(m_i64 - 1) {
        let reference_start = if lag < 0 { -lag } else { 0 } as usize;
        let candidate_start = if lag > 0 { lag } else { 0 } as usize;
        let overlap = n
            .saturating_sub(reference_start)
            .min(m.saturating_sub(candidate_start));
        if overlap < min_overlap {
            continue;
        }
        let index = (lag + n_i64 - 1) as usize;
        let correlation = (a[index].re * scale) as f64;
        let tolerance = best.abs() * 0.00001 + 1e-12;
        if !have_best
            || correlation > best + tolerance
            || ((correlation - best).abs() <= tolerance && lag.abs() < best_lag.abs())
        {
            have_best = true;
            best = correlation;
            best_lag = lag;
        }
    }
    i32::try_from(best_lag).map_err(|_| "cross-correlation lag does not fit i32".to_string())
}

fn slice_channels(channels: &Channels, start: usize, frames: usize) -> Channels {
    channels
        .iter()
        .map(|channel| channel[start..start + frames].to_vec())
        .collect()
}

fn stats(channels: &Channels, start: usize, frames: usize) -> (f64, f64) {
    let mut sum_squares = 0.0;
    let mut peak = 0.0f64;
    let mut count = 0usize;
    for channel in channels {
        let end = (start + frames).min(channel.len());
        for sample in &channel[start.min(channel.len())..end] {
            let x = (*sample as f64).abs();
            peak = peak.max(x);
            sum_squares += x * x;
            count += 1;
        }
    }
    let rms = if count > 0 {
        (sum_squares / count as f64).sqrt()
    } else {
        0.0
    };
    (rms, peak)
}

fn residual_stats(
    reference: &Channels,
    candidate: &Channels,
    start: usize,
    frames: usize,
) -> (f64, f64) {
    let mut sum_squares = 0.0;
    let mut peak = 0.0f64;
    let mut count = 0usize;
    for channel in 0..reference.len() {
        let end = (start + frames).min(reference[channel].len());
        for i in start.min(reference[channel].len())..end {
            let x = (reference[channel][i] - candidate[channel][i]) as f64;
            peak = peak.max(x.abs());
            sum_squares += x * x;
            count += 1;
        }
    }
    let rms = if count > 0 {
        (sum_squares / count as f64).sqrt()
    } else {
        0.0
    };
    (rms, peak)
}

fn windows(reference: &Channels, candidate: &Channels, sample_rate: u32) -> Vec<WindowComparison> {
    let frames = reference.first().map_or(0, Vec::len);
    let window = (sample_rate as f64 * 0.1).round() as usize;
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < frames {
        let length = window.min(frames - start);
        let (reference_rms, _) = stats(reference, start, length);
        let (candidate_rms, _) = stats(candidate, start, length);
        let (residual_rms, residual_peak) = residual_stats(reference, candidate, start, length);
        let reference_db = db20(reference_rms);
        out.push(WindowComparison {
            start_seconds: start as f64 / sample_rate as f64,
            end_seconds: (start + length) as f64 / sample_rate as f64,
            reference_rms_dbfs: reference_db,
            candidate_rms_dbfs: db20(candidate_rms),
            residual_rms_dbfs: db20(residual_rms),
            residual_peak_dbfs: db20(residual_peak),
            null_db: if residual_rms == 0.0 && reference_rms == 0.0 {
                FLOOR_DB
            } else {
                db20(residual_rms) - reference_db
            },
        });
        start += length;
    }
    out
}

fn filter_direct(input: &[f64], coefficients: &([f64; 3], [f64; 3])) -> Vec<f64> {
    let (b, a) = coefficients;
    let mut out = vec![0.0; input.len()];
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for (i, item) in out.iter_mut().enumerate() {
        let x = input[i];
        let y = b[0] * x + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        *item = y;
    }
    out
}

/// BS.1770 short-term loudness every 100 ms, computed the same way as inkling's
/// mix-check page: K-weighted mean square over the three seconds ending at each point.
fn short_term_curves(
    reference: &Channels,
    candidate: &Channels,
    sample_rate: u32,
) -> (Vec<LoudnessCurvePoint>, f64, f64, f64) {
    fn weighted_squares(channels: &Channels, sample_rate: u32) -> Vec<f64> {
        let (shelf, highpass) = k_weighting_biquads(sample_rate);
        let frames = channels.first().map_or(0, Vec::len);
        let mut squares = vec![0.0; frames];
        for channel in channels {
            let input: Vec<f64> = channel.iter().map(|x| *x as f64).collect();
            let shelved = filter_direct(&input, &shelf);
            let weighted = filter_direct(&shelved, &highpass);
            for (i, value) in weighted.iter().enumerate() {
                squares[i] += value * value;
            }
        }
        squares
    }
    fn curve(squares: &[f64], sample_rate: u32, hop: usize) -> Vec<(usize, f64)> {
        let mut prefix = vec![0.0; squares.len() + 1];
        for i in 0..squares.len() {
            prefix[i + 1] = prefix[i] + squares[i];
        }
        let window = (3.0 * sample_rate as f64).round() as usize;
        let mut out = Vec::new();
        let mut end = hop;
        while end <= squares.len() {
            let start = end.saturating_sub(window);
            let length = end - start;
            let energy = if length > 0 {
                (prefix[end] - prefix[start]) / length as f64
            } else {
                0.0
            };
            let loudness = if energy > 0.0 {
                -0.691 + 10.0 * energy.log10()
            } else {
                -70.0
            };
            out.push((end, loudness));
            end += hop;
        }
        out
    }

    let hop = (0.1 * sample_rate as f64).round() as usize;
    let reference_curve = curve(&weighted_squares(reference, sample_rate), sample_rate, hop);
    let candidate_curve = curve(&weighted_squares(candidate, sample_rate), sample_rate, hop);
    let mut points = Vec::new();
    let mut sum_delta_squares = 0.0;
    let mut max_abs = 0.0f64;
    let mut max_at = 0.0f64;
    for ((end, reference), (_, candidate)) in reference_curve.iter().zip(candidate_curve.iter()) {
        let delta = candidate - reference;
        let t = *end as f64 / sample_rate as f64;
        sum_delta_squares += delta * delta;
        if delta.abs() > max_abs {
            max_abs = delta.abs();
            max_at = t;
        }
        points.push(LoudnessCurvePoint {
            t,
            reference: *reference,
            candidate: *candidate,
            delta,
        });
    }
    let rms = if points.is_empty() {
        0.0
    } else {
        (sum_delta_squares / points.len() as f64).sqrt()
    };
    (points, rms, max_abs, max_at)
}

fn loudness_comparison(
    reference: &Channels,
    candidate: &Channels,
    sample_rate: u32,
) -> LoudnessComparison {
    let reference_loudness = measure_loudness(reference, sample_rate);
    let candidate_loudness = measure_loudness(candidate, sample_rate);
    let (curve, delta_rms, delta_max_abs, delta_max_at) =
        short_term_curves(reference, candidate, sample_rate);
    let finite = |x: f64| if x.is_finite() { x } else { FLOOR_DB };
    LoudnessComparison {
        reference_integrated_lufs: finite(reference_loudness.integrated),
        candidate_integrated_lufs: finite(candidate_loudness.integrated),
        delta_integrated_lu: finite(candidate_loudness.integrated)
            - finite(reference_loudness.integrated),
        reference_true_peak_dbtp: finite(reference_loudness.true_peak),
        candidate_true_peak_dbtp: finite(candidate_loudness.true_peak),
        delta_true_peak_db: finite(candidate_loudness.true_peak)
            - finite(reference_loudness.true_peak),
        short_term_delta_rms_lu: delta_rms,
        short_term_delta_max_abs_lu: delta_max_abs,
        short_term_delta_max_abs_at_seconds: delta_max_at,
        short_term_curve: curve,
    }
}

const BAND_CENTERS: [f64; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

fn band_powers_db(channels: &Channels, sample_rate: u32) -> Vec<f64> {
    let frames = channels.first().map_or(0, Vec::len);
    if frames == 0 {
        return vec![FLOOR_DB; BAND_CENTERS.len()];
    }
    let size = frames.next_power_of_two();
    let mut real = vec![0.0; size];
    let mut imag = vec![0.0; size];
    for i in 0..frames {
        let mut sample = 0.0;
        for channel in channels {
            sample += channel[i] as f64;
        }
        sample /= channels.len() as f64;
        let hann = 0.5
            * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / (frames - 1).max(1) as f64).cos());
        real[i] = sample * hann;
    }
    fft_in_place(&mut real, &mut imag);
    let bin_hz = sample_rate as f64 / size as f64;
    BAND_CENTERS
        .iter()
        .map(|center| {
            let low = center / std::f64::consts::SQRT_2;
            let high = (center * std::f64::consts::SQRT_2).min(sample_rate as f64 / 2.0);
            let first = (low / bin_hz).ceil() as usize;
            let last = ((high / bin_hz).floor() as usize).min(size / 2);
            let mut power = 0.0;
            for bin in first..=last {
                if bin == 0 || bin >= real.len() / 2 {
                    continue;
                }
                power += real[bin] * real[bin] + imag[bin] * imag[bin];
            }
            db10(power)
        })
        .collect()
}

fn band_comparison(
    reference: &Channels,
    candidate: &Channels,
    sample_rate: u32,
) -> Vec<BandComparison> {
    let reference = band_powers_db(reference, sample_rate);
    let candidate = band_powers_db(candidate, sample_rate);
    BAND_CENTERS
        .iter()
        .enumerate()
        .map(|(i, center)| BandComparison {
            center_hz: *center,
            reference_db: reference[i],
            candidate_db: candidate[i],
            delta_db: candidate[i] - reference[i],
        })
        .collect()
}

/// Compares two already-decoded channel sets. The residual and loudness metrics use the
/// overlapping region after the cross-correlation offset has been applied.
pub fn compare_channels(
    reference_path: &str,
    candidate_path: &str,
    reference: &Channels,
    candidate: &Channels,
    sample_rate: u32,
) -> Result<Comparison, String> {
    if reference.is_empty() || candidate.is_empty() || reference.len() != candidate.len() {
        return Err("channel counts differ or are zero".into());
    }
    if reference.iter().any(|c| c.len() != reference[0].len())
        || candidate.iter().any(|c| c.len() != candidate[0].len())
    {
        return Err("channels within one file have different lengths".into());
    }
    let offset = find_offset(reference, candidate)?;
    let reference_frames = reference[0].len();
    let candidate_frames = candidate[0].len();
    let reference_start = if offset < 0 { (-offset) as usize } else { 0 };
    let candidate_start = if offset > 0 { offset as usize } else { 0 };
    let overlap = reference_frames
        .saturating_sub(reference_start)
        .min(candidate_frames.saturating_sub(candidate_start));
    if overlap == 0 {
        return Err(format!("no overlapping audio at offset {offset}"));
    }
    let reference_aligned = slice_channels(reference, reference_start, overlap);
    let candidate_aligned = slice_channels(candidate, candidate_start, overlap);
    let (reference_rms, reference_peak) = stats(&reference_aligned, 0, overlap);
    let (candidate_rms, candidate_peak) = stats(&candidate_aligned, 0, overlap);
    let (residual_rms, residual_peak) =
        residual_stats(&reference_aligned, &candidate_aligned, 0, overlap);
    let reference_db = db20(reference_rms);
    Ok(Comparison {
        reference_path: reference_path.to_string(),
        candidate_path: candidate_path.to_string(),
        sample_rate,
        channels: reference.len(),
        reference_frames,
        candidate_frames,
        offset_samples: offset,
        offset_seconds: offset as f64 / sample_rate as f64,
        overlap_frames: overlap,
        overlap_seconds: overlap as f64 / sample_rate as f64,
        reference_rms_dbfs: reference_db,
        reference_peak_dbfs: db20(reference_peak),
        candidate_rms_dbfs: db20(candidate_rms),
        candidate_peak_dbfs: db20(candidate_peak),
        residual_rms_dbfs: db20(residual_rms),
        residual_peak_dbfs: db20(residual_peak),
        null_db: if residual_rms == 0.0 && reference_rms == 0.0 {
            FLOOR_DB
        } else {
            db20(residual_rms) - reference_db
        },
        loudness: loudness_comparison(&reference_aligned, &candidate_aligned, sample_rate),
        bands: band_comparison(&reference_aligned, &candidate_aligned, sample_rate),
        windows: windows(&reference_aligned, &candidate_aligned, sample_rate),
    })
}

pub fn compare_wav_paths(reference: &Path, candidate: &Path) -> Result<Comparison, String> {
    let reference_wav = read_wav(reference)?;
    let candidate_wav = read_wav(candidate)?;
    if reference_wav.sample_rate != candidate_wav.sample_rate {
        return Err(format!(
            "sample rates differ: {} vs {}",
            reference_wav.sample_rate, candidate_wav.sample_rate
        ));
    }
    compare_channels(
        &reference.display().to_string(),
        &candidate.display().to_string(),
        &reference_wav.channels,
        &candidate_wav.channels,
        reference_wav.sample_rate,
    )
}

fn fmt(value: f64, digits: usize) -> String {
    if value <= FLOOR_DB + 1.0 {
        "-inf".to_string()
    } else {
        format!("{value:.digits$}")
    }
}

fn signed(value: f64, digits: usize) -> String {
    if value <= FLOOR_DB + 1.0 {
        "-inf".to_string()
    } else {
        format!("{value:+.digits$}")
    }
}

pub fn print_file_report(comparison: &Comparison, all_windows: bool) {
    println!(
        "{} -> {}",
        comparison.reference_path, comparison.candidate_path
    );
    println!(
        "offset {:+} samples ({:+.3} ms), overlap {:.3} s of {:.3}/{:.3} s",
        comparison.offset_samples,
        comparison.offset_seconds * 1000.0,
        comparison.overlap_seconds,
        comparison.reference_frames as f64 / comparison.sample_rate as f64,
        comparison.candidate_frames as f64 / comparison.sample_rate as f64,
    );
    println!("\nlevel                    reference   candidate       delta");
    println!(
        "integrated LUFS  {:>12}  {:>12}  {:>12}",
        fmt(comparison.loudness.reference_integrated_lufs, 2),
        fmt(comparison.loudness.candidate_integrated_lufs, 2),
        signed(comparison.loudness.delta_integrated_lu, 3),
    );
    println!(
        "true peak dBTP   {:>12}  {:>12}  {:>12}",
        fmt(comparison.loudness.reference_true_peak_dbtp, 2),
        fmt(comparison.loudness.candidate_true_peak_dbtp, 2),
        signed(comparison.loudness.delta_true_peak_db, 3),
    );
    println!(
        "short-term delta: {:.3} LU RMS, {:.3} LU max abs at {:.1} s",
        comparison.loudness.short_term_delta_rms_lu,
        comparison.loudness.short_term_delta_max_abs_lu,
        comparison.loudness.short_term_delta_max_abs_at_seconds,
    );
    println!("\nresidual                 absolute    reference   null depth");
    println!(
        "RMS              {:>10} dBFS {:>10} dBFS {:>10} dB",
        fmt(comparison.residual_rms_dbfs, 2),
        fmt(comparison.reference_rms_dbfs, 2),
        fmt(comparison.null_db, 2),
    );
    println!(
        "peak             {:>10} dBFS {:>10} dBFS",
        fmt(comparison.residual_peak_dbfs, 2),
        fmt(comparison.reference_peak_dbfs, 2),
    );
    println!("\noctave-band energy delta (candidate − reference)");
    println!("centre       ref dB      cand dB      delta dB");
    for band in &comparison.bands {
        let centre = if band.center_hz >= 1000.0 {
            format!("{}k", band.center_hz / 1000.0)
        } else {
            format!("{}", band.center_hz)
        };
        println!(
            "{centre:>7} {:>11} {:>11} {:>12}",
            fmt(band.reference_db, 1),
            fmt(band.candidate_db, 1),
            signed(band.delta_db, 2),
        );
    }

    let active: Vec<&WindowComparison> = comparison
        .windows
        .iter()
        .filter(|window| window.reference_rms_dbfs > -100.0)
        .collect();
    let mut ranked = if active.is_empty() {
        comparison.windows.iter().collect()
    } else {
        active
    };
    ranked.sort_by(|a, b| {
        b.residual_rms_dbfs
            .partial_cmp(&a.residual_rms_dbfs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let shown = 10.min(comparison.windows.len());
    if all_windows {
        println!("\n100 ms windows");
    } else {
        println!("\nworst active 100 ms windows by residual RMS");
    }
    println!("start s   ref RMS   resid RMS   resid peak     null dB");
    if all_windows {
        for window in &comparison.windows {
            println!(
                "{:7.1} {:>11} {:>11} {:>12} {:>10}",
                window.start_seconds,
                fmt(window.reference_rms_dbfs, 1),
                fmt(window.residual_rms_dbfs, 1),
                fmt(window.residual_peak_dbfs, 1),
                fmt(window.null_db, 1),
            );
        }
    } else {
        for window in ranked.into_iter().take(shown) {
            println!(
                "{:7.1} {:>11} {:>11} {:>12} {:>10}",
                window.start_seconds,
                fmt(window.reference_rms_dbfs, 1),
                fmt(window.residual_rms_dbfs, 1),
                fmt(window.residual_peak_dbfs, 1),
                fmt(window.null_db, 1),
            );
        }
    }
}

pub fn worst_band(comparison: &Comparison) -> Option<&BandComparison> {
    comparison
        .bands
        .iter()
        .max_by(|a, b| a.delta_db.abs().total_cmp(&b.delta_db.abs()))
}

fn band_name(hz: f64) -> String {
    if hz >= 1000.0 {
        format!("{}k", hz / 1000.0)
    } else {
        format!("{hz}")
    }
}

pub fn print_directory_table(comparisons: &[Comparison]) {
    println!(
        "{:<10} {:>7} {:>10} {:>10} {:>9} {:>8} {:>8}  worst band",
        "stem", "offset", "res RMS", "res peak", "null dB", "ΔLUFS", "ΔdBTP"
    );
    for comparison in comparisons {
        let stem = Path::new(&comparison.reference_path)
            .file_stem()
            .and_then(|x| x.to_str())
            .unwrap_or("?");
        let band = worst_band(comparison);
        println!(
            "{:<10} {:>7} {:>10} {:>10} {:>9} {:>8} {:>8}  {}",
            stem,
            comparison.offset_samples,
            fmt(comparison.residual_rms_dbfs, 1),
            fmt(comparison.residual_peak_dbfs, 1),
            fmt(comparison.null_db, 1),
            signed(comparison.loudness.delta_integrated_lu, 2),
            signed(comparison.loudness.delta_true_peak_db, 2),
            band.map_or("-".to_string(), |band| format!(
                "{} {} dB",
                band_name(band.center_hz),
                signed(band.delta_db, 1)
            )),
        );
    }
    println!("\nworst 100 ms windows:");
    for comparison in comparisons {
        let stem = Path::new(&comparison.reference_path)
            .file_stem()
            .and_then(|x| x.to_str())
            .unwrap_or("?");
        if let Some(window) = comparison
            .windows
            .iter()
            .filter(|window| window.reference_rms_dbfs > -100.0)
            .max_by(|a, b| a.residual_rms_dbfs.total_cmp(&b.residual_rms_dbfs))
            .or_else(|| {
                comparison
                    .windows
                    .iter()
                    .max_by(|a, b| a.residual_rms_dbfs.total_cmp(&b.residual_rms_dbfs))
            })
        {
            println!(
                "  {:<10} {:.1} s: null {}, residual {} dBFS RMS / {} dBFS peak",
                stem,
                window.start_seconds,
                fmt(window.null_db, 1),
                fmt(window.residual_rms_dbfs, 1),
                fmt(window.residual_peak_dbfs, 1),
            );
        }
    }
}

fn wav_files_in(dir: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("wav"))
        {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ComparisonSet<'a> {
    reference: &'a str,
    candidate: &'a str,
    comparisons: &'a [Comparison],
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!(
            "usage: studio sound compare <ref.wav|ref-dir> <cand.wav|cand-dir> [--json out.json] [--all-windows]"
        );
        return 2;
    }
    let reference = Path::new(&args[0]);
    let candidate = Path::new(&args[1]);
    let mut json_out: Option<&str> = None;
    let mut all_windows = false;
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--json" && i + 1 < args.len() {
            json_out = Some(args[i + 1].as_str());
            i += 2;
        } else if args[i] == "--all-windows" {
            all_windows = true;
            i += 1;
        } else {
            eprintln!(
                "usage: studio sound compare <ref.wav|ref-dir> <cand.wav|cand-dir> [--json out.json] [--all-windows]"
            );
            return 2;
        }
    }

    let result = (|| -> Result<Vec<Comparison>, String> {
        if reference.is_dir() || candidate.is_dir() {
            if !reference.is_dir() || !candidate.is_dir() {
                return Err(
                    "both compare inputs must be directories, or both must be files".into(),
                );
            }
            let reference_files = wav_files_in(reference)?;
            let candidate_files = wav_files_in(candidate)?;
            let mut comparisons = Vec::new();
            for reference_file in &reference_files {
                let Some(name) = reference_file.file_name() else {
                    continue;
                };
                let candidate_file = candidate.join(name);
                if candidate_files.iter().any(|path| path == &candidate_file) {
                    comparisons.push(compare_wav_paths(reference_file, &candidate_file)?);
                }
            }
            if comparisons.is_empty() {
                return Err("the two directories have no WAV names in common".into());
            }
            Ok(comparisons)
        } else {
            Ok(vec![compare_wav_paths(reference, candidate)?])
        }
    })();

    match result {
        Ok(comparisons) => {
            if comparisons.len() == 1 && !reference.is_dir() {
                print_file_report(&comparisons[0], all_windows);
            } else {
                print_directory_table(&comparisons);
                if all_windows {
                    for comparison in &comparisons {
                        println!();
                        print_file_report(comparison, true);
                    }
                }
            }
            if let Some(path) = json_out {
                let set = ComparisonSet {
                    reference: &args[0],
                    candidate: &args[1],
                    comparisons: &comparisons,
                };
                let write = serde_json::to_string_pretty(&set)
                    .map_err(|e| e.to_string())
                    .and_then(|json| {
                        std::fs::write(path, json).map_err(|e| format!("{path}: {e}"))
                    });
                match write {
                    Ok(()) => println!("\njson -> {path}"),
                    Err(error) => {
                        eprintln!("sound compare: {error}");
                        return 1;
                    }
                }
            }
            0
        }
        Err(error) => {
            eprintln!("sound compare: {error}");
            1
        }
    }
}
