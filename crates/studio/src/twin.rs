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

pub fn run(args: &[String]) {
    match args.first().map(String::as_str) {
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
                "usage: studio twin diff <ref> <cand> <heatmap> [scale] [--regions r.json] | sheet <out> <cols> <cell-w> <font> (<label> <img>)..."
            );
            std::process::exit(2);
        }
    }
}
