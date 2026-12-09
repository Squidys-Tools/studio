//! `studio twin`: scores a render against a reference screenshot.
//!   diff <reference.png> <candidate.png> <heatmap.png> [scale] [--regions regions.json]  -> one JSON line
//!   sheet <out.png> <cols> <cell-width> <font.ttf> (<label> <image.png|->)...
//! Mismatch: per-pixel YIQ delta (pixelmatch's metric) over threshold 0.1, at full resolution.
//! SSIM: luma, box-downsampled by `scale` (4 = back to 1x CSS px), 8x8 windows, stride 4.
//! With regions, a pixel inside an image region matches if any candidate pixel within
//! IMAGE_SHIFT_PX matches it: renderers snap and resample photos differently by a pixel or two,
//! which is invisible but floods a per-pixel metric on detailed photos.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use image::{Rgba, RgbaImage, imageops};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_YIQ_DELTA: f64 = 35215.0;
const THRESHOLD: f64 = 0.1;
const IMAGE_SHIFT_PX: i64 = 2;
const IMAGE: u8 = 1;

fn load(path: &str) -> RgbaImage {
    image::open(path)
        .unwrap_or_else(|e| panic!("open {path}: {e}"))
        .to_rgba8()
}

/// Composites over white, which is what both renderers paint under the page.
fn rgb(p: &Rgba<u8>) -> (f64, f64, f64) {
    let a = p[3] as f64 / 255.0;
    let blend = |c: u8| 255.0 + (c as f64 - 255.0) * a;
    (blend(p[0]), blend(p[1]), blend(p[2]))
}

fn yiq_delta(a: &Rgba<u8>, b: &Rgba<u8>) -> f64 {
    let (r1, g1, b1) = rgb(a);
    let (r2, g2, b2) = rgb(b);
    let y = |r: f64, g: f64, b: f64| r * 0.29889531 + g * 0.58662247 + b * 0.11448223;
    let i = |r: f64, g: f64, b: f64| r * 0.59597799 - g * 0.27417610 - b * 0.32180189;
    let q = |r: f64, g: f64, b: f64| r * 0.21147017 - g * 0.52261711 + b * 0.31114694;
    let dy = y(r1, g1, b1) - y(r2, g2, b2);
    let di = i(r1, g1, b1) - i(r2, g2, b2);
    let dq = q(r1, g1, b1) - q(r2, g2, b2);
    0.5053 * dy * dy + 0.299 * di * di + 0.1957 * dq * dq
}

fn luma_downsampled(img: &RgbaImage, s: u32) -> (Vec<f64>, u32, u32) {
    let (w, h) = (img.width() / s, img.height() / s);
    let mut out = vec![0.0; (w * h) as usize];
    out.par_chunks_mut(w as usize)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                let mut sum = 0.0;
                for dy in 0..s {
                    for dx in 0..s {
                        let (r, g, b) = rgb(img.get_pixel(x as u32 * s + dx, y as u32 * s + dy));
                        sum += 0.299 * r + 0.587 * g + 0.114 * b;
                    }
                }
                *v = sum / (s * s) as f64;
            }
        });
    (out, w, h)
}

fn ssim(a: &[f64], b: &[f64], w: u32, h: u32) -> f64 {
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let win = 8u32;
    let k = (win * win) as f64;
    let ys: Vec<u32> = (0..h.saturating_sub(win)).step_by(4).collect();
    let (sum, n) = ys
        .par_iter()
        .map(|&y0| {
            let mut sum = 0.0;
            let mut n = 0usize;
            for x0 in (0..w.saturating_sub(win)).step_by(4) {
                let (mut ma, mut mb) = (0.0, 0.0);
                for y in y0..y0 + win {
                    for x in x0..x0 + win {
                        let i = (y * w + x) as usize;
                        ma += a[i];
                        mb += b[i];
                    }
                }
                ma /= k;
                mb /= k;
                let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
                for y in y0..y0 + win {
                    for x in x0..x0 + win {
                        let i = (y * w + x) as usize;
                        va += (a[i] - ma).powi(2);
                        vb += (b[i] - mb).powi(2);
                        cov += (a[i] - ma) * (b[i] - mb);
                    }
                }
                va /= k - 1.0;
                vb /= k - 1.0;
                cov /= k - 1.0;
                sum += ((2.0 * ma * mb + c1) * (2.0 * cov + c2))
                    / ((ma * ma + mb * mb + c1) * (va + vb + c2));
                n += 1;
            }
            (sum, n)
        })
        .reduce(|| (0.0, 0), |x, y| (x.0 + y.0, x.1 + y.1));
    sum / n as f64
}

const KINDS: [&str; 5] = ["box", "image", "canvas", "svg", "text"];

/// regions.json is `[["text", x0, y0, x1, y1], ...]` in device px. Later kinds in KINDS win
/// where regions overlap: text sits on top of what it labels.
fn label_map(path: &str, w: u32, h: u32) -> Vec<u8> {
    let raw = std::fs::read_to_string(path).expect("regions");
    let mut labels = vec![0u8; (w * h) as usize];
    let mut rects: Vec<(u8, u32, u32, u32, u32)> = Vec::new();
    for item in raw.split('[').filter(|s| s.contains('"')) {
        let item = item.trim_end_matches([']', ',', ' ']);
        let mut parts = item.split(',');
        let kind = parts.next().unwrap_or("").trim().trim_matches('"');
        let nums: Vec<u32> = parts
            .filter_map(|p| p.trim().trim_end_matches(']').parse().ok())
            .collect();
        if let (Some(k), [x0, y0, x1, y1]) =
            (KINDS.iter().position(|n| *n == kind), nums.as_slice())
        {
            rects.push((k as u8, *x0, *y0, (*x1).min(w), (*y1).min(h)));
        }
    }
    rects.sort_by_key(|r| r.0);
    for (k, x0, y0, x1, y1) in rects {
        for y in y0..y1 {
            labels[(y * w + x0) as usize..(y * w + x1) as usize].fill(k);
        }
    }
    labels
}

fn diff(reference: &str, candidate: &str, heatmap: &str, s: u32, regions: Option<&str>) {
    let a = load(reference);
    let b = load(candidate);
    if a.dimensions() != b.dimensions() {
        println!(
            "{{\"error\":\"size mismatch\",\"reference\":[{},{}],\"candidate\":[{},{}]}}",
            a.width(),
            a.height(),
            b.width(),
            b.height()
        );
        std::process::exit(1);
    }
    let (w, h) = a.dimensions();
    let limit = MAX_YIQ_DELTA * THRESHOLD * THRESHOLD;
    let labels = regions.map(|path| label_map(path, w, h));
    let deltas: Vec<f64> = (0..h)
        .into_par_iter()
        .flat_map_iter(|y| {
            let (a, b, labels) = (&a, &b, &labels);
            (0..w).map(move |x| {
                let d = yiq_delta(a.get_pixel(x, y), b.get_pixel(x, y));
                if d <= limit
                    || labels
                        .as_ref()
                        .is_none_or(|l| l[(y * w + x) as usize] != IMAGE)
                {
                    return d;
                }
                let mut best = d;
                for dy in -IMAGE_SHIFT_PX..=IMAGE_SHIFT_PX {
                    for dx in -IMAGE_SHIFT_PX..=IMAGE_SHIFT_PX {
                        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                        if nx >= 0 && ny >= 0 && nx < w as i64 && ny < h as i64 {
                            best = best.min(yiq_delta(
                                a.get_pixel(x, y),
                                b.get_pixel(nx as u32, ny as u32),
                            ));
                        }
                    }
                }
                best
            })
        })
        .collect();
    let bad = deltas.iter().filter(|d| **d > limit).count();
    let mean = deltas.iter().sum::<f64>() / deltas.len() as f64 / MAX_YIQ_DELTA;

    // Heatmap at 1/s: dimmed grey reference, red where any pixel in the block is over
    // threshold, brighter for larger deltas.
    let (hw, hh) = (w / s, h / s);
    let mut heat = RgbaImage::new(hw, hh);
    let mut bad_blocks = 0u64;
    for y in 0..hh {
        for x in 0..hw {
            let mut worst = 0.0f64;
            let mut lum = 0.0;
            for dy in 0..s {
                for dx in 0..s {
                    let (px, py) = (x * s + dx, y * s + dy);
                    worst = worst.max(deltas[(py * w + px) as usize]);
                    let (r, g, b) = rgb(a.get_pixel(px, py));
                    lum += 0.299 * r + 0.587 * g + 0.114 * b;
                }
            }
            let grey = (lum / (s * s) as f64 * 0.35 + 40.0) as u8;
            let px = if worst > limit {
                bad_blocks += 1;
                let t = (worst / MAX_YIQ_DELTA).sqrt().clamp(0.0, 1.0);
                Rgba([(160.0 + 95.0 * t) as u8, (30.0 * (1.0 - t)) as u8, 20, 255])
            } else {
                Rgba([grey, grey, grey, 255])
            };
            heat.put_pixel(x, y, px);
        }
    }
    heat.save(heatmap).expect("save heatmap");
    let (la, lw, lh) = luma_downsampled(&a, s);
    let (lb, _, _) = luma_downsampled(&b, s);
    let score = ssim(&la, &lb, lw, lh);
    // Per kind: share of the frame it covers, % of its own pixels over threshold, and its
    // share of all mismatching pixels.
    let by_kind = labels.map(|labels| {
        let mut area = [0u64; 5];
        let mut miss = [0u64; 5];
        for (i, d) in deltas.iter().enumerate() {
            let k = labels[i] as usize;
            area[k] += 1;
            if *d > limit {
                miss[k] += 1;
            }
        }
        let total = (w as f64) * (h as f64);
        let parts: Vec<String> = KINDS
            .iter()
            .enumerate()
            .map(|(k, name)| {
                format!(
                    "\"{name}\":{{\"areaPct\":{:.2},\"mismatchPct\":{:.3},\"shareOfMismatch\":{:.1}}}",
                    100.0 * area[k] as f64 / total,
                    if area[k] > 0 { 100.0 * miss[k] as f64 / area[k] as f64 } else { 0.0 },
                    if bad > 0 { 100.0 * miss[k] as f64 / bad as f64 } else { 0.0 }
                )
            })
            .collect();
        format!(",\"byKind\":{{{}}}", parts.join(","))
    });
    println!(
        "{{\"width\":{w},\"height\":{h},\"mismatchPct\":{:.4},\"mismatchBlocksPct\":{:.4},\"meanDelta\":{:.6},\"ssim\":{:.5}{}}}",
        100.0 * bad as f64 / (w as f64 * h as f64),
        100.0 * bad_blocks as f64 / (hw as f64 * hh as f64),
        mean,
        score,
        by_kind.unwrap_or_default()
    );
}

fn draw_text(img: &mut RgbaImage, font: &FontVec, text: &str, x: f32, y: f32, size: f32) {
    let scaled = font.as_scaled(PxScale::from(size));
    let mut caret = x;
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        let glyph = id.with_scale_and_position(size, ab_glyph::point(caret, y + scaled.ascent()));
        caret += scaled.h_advance(id);
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, c| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && (px as u32) < img.width() && (py as u32) < img.height() {
                    let p = img.get_pixel_mut(px as u32, py as u32);
                    for k in 0..3 {
                        p[k] = (p[k] as f32 * (1.0 - c) + 235.0 * c) as u8;
                    }
                }
            });
        }
    }
}

fn sheet(out: &str, cols: u32, cell_w: u32, font_path: &str, cells: &[(String, String)]) {
    let font = FontVec::try_from_vec(std::fs::read(font_path).expect("font")).expect("parse font");
    let label_h = 34u32;
    let gap = 8u32;
    let thumbs: Vec<(String, RgbaImage)> = cells
        .par_iter()
        .map(|(label, path)| {
            let img = if path == "-" || !std::path::Path::new(path).exists() {
                RgbaImage::from_pixel(cell_w, cell_w * 5 / 8, Rgba([40, 20, 20, 255]))
            } else {
                let img = load(path);
                let h = (img.height() as u64 * cell_w as u64 / img.width() as u64) as u32;
                imageops::resize(&img, cell_w, h, imageops::FilterType::Triangle)
            };
            (label.clone(), img)
        })
        .collect();
    let cell_h = thumbs.iter().map(|(_, t)| t.height()).max().unwrap_or(0) + label_h;
    let rows = (thumbs.len() as u32).div_ceil(cols);
    let mut canvas = RgbaImage::from_pixel(
        cols * cell_w + (cols + 1) * gap,
        rows * cell_h + (rows + 1) * gap,
        Rgba([18, 18, 20, 255]),
    );
    for (i, (label, thumb)) in thumbs.iter().enumerate() {
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        let (x, y) = (gap + c * (cell_w + gap), gap + r * (cell_h + gap));
        draw_text(
            &mut canvas,
            &font,
            label,
            x as f32 + 4.0,
            y as f32 + 6.0,
            22.0,
        );
        imageops::overlay(&mut canvas, thumb, x as i64, (y + label_h) as i64);
    }
    canvas.save(out).expect("save sheet");
}

/// One scored crop, in 1x CSS px. `width` and `height` follow the CLI's
/// `name=x,y,w,h` form; the built-ins are the tight boxes ending at (48,50) and
/// (528,48) in the inkling frame.
#[derive(Clone, Debug)]
pub struct CropSpec {
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl CropSpec {
    fn device_rect(&self, scale: f64, width: u32, height: u32) -> Result<(u32, u32, u32, u32), String> {
        let x0 = (self.x * scale).round() as i64;
        let y0 = (self.y * scale).round() as i64;
        let x1 = ((self.x + self.width) * scale).round() as i64;
        let y1 = ((self.y + self.height) * scale).round() as i64;
        if x0 < 0 || y0 < 0 || x1 > width as i64 || y1 > height as i64 || x1 <= x0 || y1 <= y0 {
            return Err(format!(
                "crop {} is outside the frame: css {}x{}+{}+{} at scale {} on {}x{}",
                self.name, self.width, self.height, self.x, self.y, scale, width, height
            ));
        }
        Ok((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
    }

    fn bounds_json(&self) -> String {
        format!(
            "[{},{},{},{}]",
            json_number(self.x),
            json_number(self.y),
            json_number(self.x + self.width),
            json_number(self.y + self.height)
        )
    }
}

pub fn parse_crop(text: &str) -> Result<CropSpec, String> {
    let (name, values) = text
        .split_once('=')
        .ok_or_else(|| format!("crop {text:?} needs the form name=x,y,w,h"))?;
    if name.is_empty() {
        return Err("crop name is empty".into());
    }
    let parts: Vec<&str> = values.split(',').collect();
    if parts.len() != 4 {
        return Err(format!("crop {text:?} needs the form name=x,y,w,h"));
    }
    let mut out = Vec::new();
    for part in parts {
        out.push(part.parse::<f64>().map_err(|_| format!("crop {text:?} has a non-numeric bound"))?);
    }
    if out.iter().any(|v| !v.is_finite()) || out[2] <= 0.0 || out[3] <= 0.0 {
        return Err(format!("crop {text:?} needs finite positive width and height"));
    }
    Ok(CropSpec {
        name: name.into(),
        x: out[0],
        y: out[1],
        width: out[2],
        height: out[3],
    })
}

pub fn builtin_crops() -> Vec<CropSpec> {
    vec![
        CropSpec { name: "blot".into(), x: 8.0, y: 10.0, width: 40.0, height: 40.0 },
        CropSpec { name: "eyes".into(), x: 504.0, y: 24.0, width: 24.0, height: 24.0 },
    ]
}

#[derive(Clone, Debug)]
pub struct FrameError {
    pub frame: usize,
    pub error: f64,
}

#[derive(Clone, Debug)]
pub struct OffsetError {
    pub offset: i32,
    pub frames: usize,
    pub mean: f64,
}

#[derive(Clone, Debug)]
pub struct MetricSummary {
    pub mean: f64,
    pub worst: FrameError,
    pub frames_over_10: usize,
    pub top5: Vec<FrameError>,
    pub best_offset: i32,
    pub offsets: Vec<OffsetError>,
}

#[derive(Clone, Debug)]
pub struct ScoreReport {
    pub reference_frames: usize,
    pub candidate_frames: usize,
    pub compared_frames: usize,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub whole: MetricSummary,
    pub crops: BTreeMap<String, (CropSpec, MetricSummary)>,
}

fn frame_files(dir: &str) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read frame directory {dir}: {e}"))?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "png"))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no PNG frames in {dir}"));
    }
    Ok(files)
}

fn load_score_frame(path: &Path) -> Result<RgbaImage, String> {
    image::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))
        .map(|image| image.to_rgba8())
}

fn frame_number(path: &Path, fallback: usize) -> usize {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.parse().ok())
        .unwrap_or(fallback)
}

fn mean_abs_rgb(a: &RgbaImage, b: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
    let stride = a.width() as usize * 4;
    let (ar, br) = (a.as_raw(), b.as_raw());
    let mut sum = 0u64;
    for y in y0..y1 {
        let row = y as usize * stride;
        for x in x0..x1 {
            let at = row + x as usize * 4;
            for channel in 0..3 {
                sum += (ar[at + channel] as i32 - br[at + channel] as i32).unsigned_abs() as u64;
            }
        }
    }
    let pixels = u64::from(x1 - x0) * u64::from(y1 - y0);
    sum as f64 / (pixels * 3) as f64
}

fn pair_scores(
    reference: &Path,
    candidate: &Path,
    crops: &[CropSpec],
    scale: f64,
) -> Result<Vec<f64>, String> {
    let a = load_score_frame(reference)?;
    let b = load_score_frame(candidate)?;
    if a.dimensions() != b.dimensions() {
        return Err(format!(
            "size mismatch: {} is {}x{}, {} is {}x{}",
            reference.display(),
            a.width(),
            a.height(),
            candidate.display(),
            b.width(),
            b.height()
        ));
    }
    let (w, h) = a.dimensions();
    let mut out = Vec::with_capacity(crops.len() + 1);
    out.push(mean_abs_rgb(&a, &b, 0, 0, w, h));
    for crop in crops {
        let (x0, y0, x1, y1) = crop.device_rect(scale, w, h)?;
        out.push(mean_abs_rgb(&a, &b, x0, y0, x1, y1));
    }
    Ok(out)
}

fn summarize_metric(series: &BTreeMap<i32, Vec<FrameError>>) -> Result<MetricSummary, String> {
    let aligned = series
        .get(&0)
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| "offset 0 compares no frames".to_string())?;
    let mean = aligned.iter().map(|row| row.error).sum::<f64>() / aligned.len() as f64;
    let mut ordered = aligned.clone();
    ordered.sort_by(|a, b| b.error.total_cmp(&a.error).then(a.frame.cmp(&b.frame)));
    let worst = ordered[0].clone();
    let top5 = ordered.into_iter().take(5).collect();
    let frames_over_10 = aligned.iter().filter(|row| row.error > 10.0).count();

    let mut offsets = Vec::new();
    for (&offset, rows) in series {
        if rows.is_empty() {
            continue;
        }
        offsets.push(OffsetError {
            offset,
            frames: rows.len(),
            mean: rows.iter().map(|row| row.error).sum::<f64>() / rows.len() as f64,
        });
    }
    let mut best = offsets
        .first()
        .ok_or_else(|| "no frame offsets compare any frames".to_string())?;
    for candidate in &offsets[1..] {
        let better = candidate.mean < best.mean - 1e-12
            || ((candidate.mean - best.mean).abs() <= 1e-12
                && (candidate.offset.abs() < best.offset.abs()
                    || (candidate.offset.abs() == best.offset.abs() && candidate.offset < best.offset)));
        if better {
            best = candidate;
        }
    }
    Ok(MetricSummary {
        mean,
        worst,
        frames_over_10,
        top5,
        best_offset: best.offset,
        offsets,
    })
}

fn manifest_scale(reference_dir: &str) -> Option<f64> {
    let text = std::fs::read_to_string(Path::new(reference_dir).join("manifest.json")).ok()?;
    let at = text.find("\"scale\"")?;
    let mut rest = text[at + "\"scale\"".len()..].trim_start();
    rest = rest.strip_prefix(':')?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok().filter(|scale| *scale > 0.0)
}

/// Scores two frame sequences. Crop coordinates are CSS px multiplied by `scale`; pass
/// `None` to use `<reference-dir>/manifest.json`'s scale, defaulting to 1. An offset of
/// +1 compares reference frame i with candidate frame i+1.
pub fn score_sequences(
    reference_dir: &str,
    candidate_dir: &str,
    crops: &[CropSpec],
    scale: Option<f64>,
) -> Result<ScoreReport, String> {
    score_sequences_with(reference_dir, candidate_dir, crops, scale, &|_, _| true)
}

/// `score_sequences`, calling `progress(done, of)` as frame pairs are scored, from any
/// thread. It stops with an error when `progress` returns false.
pub fn score_sequences_with(
    reference_dir: &str,
    candidate_dir: &str,
    crops: &[CropSpec],
    scale: Option<f64>,
    progress: &(dyn Fn(usize, usize) -> bool + Sync),
) -> Result<ScoreReport, String> {
    let reference = frame_files(reference_dir)?;
    let candidate = frame_files(candidate_dir)?;
    let scale = scale.or_else(|| manifest_scale(reference_dir)).unwrap_or(1.0);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(format!("scale must be positive, got {scale}"));
    }
    let first_a = load_score_frame(&reference[0])?;
    let first_b = load_score_frame(&candidate[0])?;
    if first_a.dimensions() != first_b.dimensions() {
        return Err(format!(
            "sequence size mismatch: reference is {}x{}, candidate is {}x{}",
            first_a.width(),
            first_a.height(),
            first_b.width(),
            first_b.height()
        ));
    }
    let (width, height) = first_a.dimensions();
    for crop in crops {
        crop.device_rect(scale, width, height)?;
    }

    let mut by_offset: BTreeMap<i32, Vec<(usize, Vec<f64>)>> = BTreeMap::new();
    let overlap = |offset: i32| {
        (0..reference.len())
            .filter(|ri| (0..candidate.len() as i64).contains(&(*ri as i64 + i64::from(offset))))
            .count()
    };
    let total: usize = (-3..=3).map(overlap).sum();
    let done = std::sync::atomic::AtomicUsize::new(0);
    for offset in -3..=3 {
        let mut pairs = Vec::new();
        for (ri, reference_path) in reference.iter().enumerate() {
            let ci = ri as i64 + i64::from(offset);
            if ci >= 0 && (ci as usize) < candidate.len() {
                pairs.push((ri, ci as usize, reference_path, &candidate[ci as usize]));
            }
        }
        let scored: Vec<Result<(usize, Vec<f64>), String>> = pairs
            .par_iter()
            .map(|(ordinal, _, reference_path, candidate_path)| {
                let scores = pair_scores(reference_path, candidate_path, crops, scale)
                    .map(|scores| (frame_number(reference_path, *ordinal), scores))?;
                let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if progress(n, total) {
                    Ok(scores)
                } else {
                    Err("cancelled".to_string())
                }
            })
            .collect();
        let mut rows = Vec::with_capacity(scored.len());
        for row in scored {
            rows.push(row?);
        }
        rows.sort_by_key(|(frame, _)| *frame);
        by_offset.insert(offset, rows);
    }

    let metric_count = crops.len() + 1;
    let mut summaries = Vec::with_capacity(metric_count);
    for metric in 0..metric_count {
        let mut series = BTreeMap::new();
        for (&offset, rows) in &by_offset {
            series.insert(
                offset,
                rows.iter()
                    .map(|(frame, scores)| FrameError { frame: *frame, error: scores[metric] })
                    .collect::<Vec<_>>(),
            );
        }
        summaries.push(summarize_metric(&series)?);
    }
    let whole = summaries.remove(0);
    let crops = crops
        .iter()
        .cloned()
        .zip(summaries)
        .map(|(crop, summary)| (crop.name.clone(), (crop, summary)))
        .collect();
    let compared = by_offset.get(&0).map_or(0, Vec::len);
    Ok(ScoreReport {
        reference_frames: reference.len(),
        candidate_frames: candidate.len(),
        compared_frames: compared,
        width,
        height,
        scale,
        whole,
        crops,
    })
}

fn json_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn json_number(v: f64) -> String {
    format!("{v:.6}")
}

fn frame_error_json(row: &FrameError) -> String {
    format!("{{\"frame\":{},\"error\":{}}}", row.frame, json_number(row.error))
}

fn metric_json(metric: &MetricSummary) -> String {
    let top5 = metric.top5.iter().map(frame_error_json).collect::<Vec<_>>().join(",");
    let offsets = metric
        .offsets
        .iter()
        .map(|row| {
            format!(
                "{{\"offset\":{},\"frames\":{},\"mean\":{}}}",
                row.offset,
                row.frames,
                json_number(row.mean)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"mean\":{},\"worst\":{},\"framesOver10\":{},\"top5\":[{}],\"bestOffset\":{},\"offsets\":[{}]}}",
        json_number(metric.mean),
        frame_error_json(&metric.worst),
        metric.frames_over_10,
        top5,
        metric.best_offset,
        offsets
    )
}

/// The `studio twin score` JSON line.
pub fn score_json(report: &ScoreReport) -> String {
    let crops = report
        .crops
        .values()
        .map(|(crop, metric)| {
            format!(
                "\"{}\":{{\"cssBounds\":{},\"score\":{}}}",
                json_escape(&crop.name),
                crop.bounds_json(),
                metric_json(metric)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"frames\":{{\"reference\":{},\"candidate\":{},\"compared\":{}}},\"width\":{},\"height\":{},\"scale\":{},\"offsetConvention\":\"candidateIndex-referenceIndex\",\"whole\":{},\"crops\":{{{}}}}}",
        report.reference_frames,
        report.candidate_frames,
        report.compared_frames,
        report.width,
        report.height,
        json_number(report.scale),
        metric_json(&report.whole),
        crops
    )
}

fn print_score(report: &ScoreReport) {
    println!("{}", score_json(report));
    eprint!("{}", score_summary(report));
}

/// The summary lines `studio twin score` prints to stderr.
pub fn score_summary(report: &ScoreReport) -> String {
    let mut out = format!(
        "twin score: whole mean {:.3}, worst {:.3} at frame {}, {}/{} frames over 10, best offset {:+}\n",
        report.whole.mean,
        report.whole.worst.error,
        report.whole.worst.frame,
        report.whole.frames_over_10,
        report.compared_frames,
        report.whole.best_offset
    );
    for (name, (_, metric)) in &report.crops {
        out.push_str(&format!(
            "  {name}: mean {:.3}, worst {:.3} at frame {}, {} over 10, best offset {:+}\n",
            metric.mean, metric.worst.error, metric.worst.frame, metric.frames_over_10, metric.best_offset
        ));
    }
    out
}

fn parse_score_args(args: &[String]) -> Result<(Vec<CropSpec>, Option<f64>), String> {
    let mut crops = builtin_crops();
    let mut scale = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--scale" => {
                let value = args.get(i + 1).ok_or("--scale needs a value")?;
                scale = Some(value.parse::<f64>().map_err(|_| format!("bad --scale {value:?}"))?);
                i += 2;
            }
            "--crop" => {
                i += 1;
                let start = i;
                while i < args.len() && !args[i].starts_with("--") {
                    i += 1;
                }
                if i == start {
                    return Err("--crop needs at least one name=x,y,w,h value".into());
                }
                for text in &args[start..i] {
                    let crop = parse_crop(text)?;
                    crops.retain(|existing| existing.name != crop.name);
                    crops.push(crop);
                }
            }
            flag => return Err(format!("unknown twin score option {flag:?}")),
        }
    }
    Ok((crops, scale))
}

fn score_run(args: &[String]) {
    if args.len() < 2 {
        eprintln!("usage: studio twin score <reference-dir> <copy-frames-dir> [--crop name=x,y,w,h ...] [--scale n]");
        std::process::exit(2);
    }
    let (crops, scale) = match parse_score_args(&args[2..]) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("twin score: {error}");
            std::process::exit(2);
        }
    };
    match score_sequences(&args[0], &args[1], &crops, scale) {
        Ok(report) => print_score(&report),
        Err(error) => {
            println!("{{\"error\":\"{}\"}}", json_escape(&error));
            std::process::exit(1);
        }
    }
}

pub fn run(args: &[String]) {
    match args.first().map(String::as_str) {
        Some("score") => score_run(&args[1..]),
        Some("diff") if args.len() >= 4 => {
            let regions = args
                .iter()
                .position(|a| a == "--regions")
                .and_then(|i| args.get(i + 1));
            let scale = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(4);
            diff(
                &args[1],
                &args[2],
                &args[3],
                scale,
                regions.map(String::as_str),
            )
        }
        Some("sheet") if args.len() >= 5 => {
            let cells: Vec<(String, String)> = args[5..]
                .chunks(2)
                .map(|c| {
                    (
                        c[0].clone(),
                        c.get(1).cloned().unwrap_or_else(|| "-".into()),
                    )
                })
                .collect();
            sheet(
                &args[1],
                args[2].parse().unwrap(),
                args[3].parse().unwrap(),
                &args[4],
                &cells,
            )
        }
        _ => {
            eprintln!(
                "usage: studio twin diff <ref> <cand> <heatmap> [scale] [--regions r.json] | score <reference-dir> <copy-frames-dir> [--crop name=x,y,w,h ...] [--scale n] | sheet <out> <cols> <cell-w> <font> (<label> <img>)..."
            );
            std::process::exit(2);
        }
    }
}
