//! HTML title cards for the stage. Titles are premultiplied RGBA at output size, with
//! each baseline placed at the slot fractions used by the original Canvas2D renderer.

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_paint::paint_scene;
use film::eval::TitleState;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::raster::{Raster, load_document};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn style(style: &str, height: u32) -> (f64, f64, &'static str, u32, &'static str) {
    let h = height as f64;
    match style {
        "headline" => (0.48 * h, 0.05 * h, "DM Sans", 600, "#f6f0e7"),
        "url" => (0.56 * h, 0.032 * h, "DM Mono", 500, "#f0643c"),
        _ => (0.64 * h, 0.028 * h, "DM Sans", 500, "#e5ddd2"),
    }
}

// The title fonts ship inside the binary, so `studio render` works from any directory.
const DM_SANS: &[u8] = include_bytes!("../../../fixtures/fonts/dm-sans.ttf");
const DM_MONO: &[u8] = include_bytes!("../../../fixtures/fonts/dm-mono-500.woff2");

/// A private temp directory holding the fonts, where each title page is written.
fn title_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("studio-titles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(dir.join("dm-sans.ttf"), DM_SANS).ok()?;
        std::fs::write(dir.join("dm-mono-500.woff2"), DM_MONO).ok()?;
        Some(dir)
    })
    .as_deref()
}

fn fonts_css() -> &'static str {
    "@font-face{font-family:'DM Sans';src:url('dm-sans.ttf') format('truetype');font-weight:100 900}\
     @font-face{font-family:'DM Mono';src:url('dm-mono-500.woff2') format('woff2');font-weight:500}"
}

pub fn html(titles: &[TitleState], width: u32, height: u32) -> String {
    let mut groups: Vec<(&str, Vec<&TitleState>)> = Vec::new();
    for title in titles {
        if let Some((_, lines)) = groups.iter_mut().find(|(s, _)| *s == title.style) {
            lines.push(title);
        } else {
            groups.push((&title.style, vec![title]));
        }
    }
    let mut body = String::new();
    for (name, lines) in groups {
        let (slot, px, family, weight, color) = style(name, height);
        let count = lines.len();
        for (index, title) in lines.iter().enumerate() {
            // Extra lines of one style stack upward at 1.3em. Each line is preceded by an
            // empty inline-block strut: its baseline is its bottom edge, so the text baseline
            // lands exactly at the requested y.
            let baseline = slot - (count - 1 - index) as f64 * 1.3 * px;
            body.push_str(&format!(
                "<div style='position:absolute;inset:0;text-align:center'>\
                 <span style='display:inline-block;width:0;height:{baseline:.3}px;vertical-align:baseline'></span>\
                 <span style='display:inline-block;max-width:{maxw:.1}px;font:{weight} {px:.3}px {family};line-height:1.3;color:{color};opacity:{opacity:.4};white-space:pre-wrap'>{text}</span>\
                 </div>",
                maxw = width as f64 * 0.86,
                opacity = title.opacity,
                text = escape(&title.text),
            ));
        }
    }
    format!(
        "<!doctype html><html><head><meta charset='utf-8'><style>{}html,body{{margin:0;width:{}px;height:{}px;overflow:hidden;background:transparent}}</style></head><body>{}</body></html>",
        fonts_css(),
        width,
        height,
        body
    )
}

fn visible(titles: &[TitleState]) -> impl Iterator<Item = &TitleState> {
    titles.iter().filter(|t| t.opacity > 0.0 && !t.text.is_empty())
}

/// What a title render depends on; equal keys give equal rasters.
pub fn key(titles: &[TitleState], width: u32, height: u32) -> String {
    let mut key = format!("{width}x{height}");
    for title in visible(titles) {
        key.push_str(&format!("|{}:{:.4}:{}", title.style, title.opacity, title.text));
    }
    key
}

/// Render titles at output size on a transparent background. No visible title returns
/// `None`, letting the stage keep its cleared titles texture.
pub fn render(titles: &[TitleState], width: u32, height: u32) -> Option<Raster> {
    let titles: Vec<TitleState> = visible(titles).cloned().collect();
    if titles.is_empty() {
        return None;
    }
    let path = title_dir()?.join(format!("titles-{width}x{height}.html"));
    std::fs::write(&path, html(&titles, width, height)).ok()?;
    let mut document = load_document(&path, width, height, 1.0).document;
    let rgba = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| {
            paint_scene(scene, document.as_mut(), 1.0, width, height, 0, 0);
        },
        width,
        height,
    );
    Some(Raster {
        rgba: std::sync::Arc::new(rgba),
        width,
        height,
        layout_ms: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_strut_places_glyph_ink_at_the_slot() {
        let height = 200;
        let baseline = (height as f64 * 0.48).round() as u32;
        let titles = [TitleState { text: "HHH".into(), opacity: 1.0, style: "headline".into() }];
        let raster = render(&titles, 300, height).unwrap();
        let mut rows = Vec::new();
        for y in 0..height {
            if (0..300).any(|x| raster.pixel(x, y)[3] > 0) {
                rows.push(y);
            }
        }
        assert!(!rows.is_empty());
        assert!(rows.iter().any(|&y| y < baseline));
        assert!(rows.iter().all(|&y| y < baseline + 2), "ink rows {rows:?}, baseline {baseline}");
    }
}
