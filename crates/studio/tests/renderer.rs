//! CSS that real app UI uses and stock Blitz drops. Each case failed on the bake-off and is
//! fixed in our Blitz fork (vendor/blitz, branch `studio`), so copies need no rule for it.
//! Run with `cargo test --release`; the debug build of layout is too slow to be useful.

use std::path::Path;
use studio::raster::{Raster, render};

fn fixture(name: &str, w: u32, h: u32) -> Raster {
    render(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/renderer").join(name), w, h, 1.0)
}

fn near(p: [u8; 4], rgb: [u8; 3]) -> bool {
    p[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 24)
}

fn count(r: &Raster, x0: u32, y0: u32, x1: u32, y1: u32, f: impl Fn([u8; 4]) -> bool) -> usize {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| f(r.pixel(x, y))).count()
}

fn dark(p: [u8; 4]) -> bool {
    p[..3].iter().all(|&c| c < 128)
}

#[test]
fn svg_paint_comes_from_css() {
    let r = fixture("svg-paint.html", 200, 40);
    assert!(near(r.pixel(20, 20), [0xe0, 0x30, 0x30]), "class fill: {:?}", r.pixel(20, 20));
    assert!(near(r.pixel(70, 4), [0x30, 0x30, 0xe0]), "class stroke: {:?}", r.pixel(70, 4));
    assert!(near(r.pixel(70, 20), [0xff, 0xff, 0xff]), "fill:none: {:?}", r.pixel(70, 20));
    assert!(near(r.pixel(120, 20), [0xe0, 0x90, 0x00]), "descendant rule: {:?}", r.pixel(120, 20));
    assert!(near(r.pixel(170, 20), [0x30, 0xa0, 0x30]), "attribute: {:?}", r.pixel(170, 20));
}

#[test]
fn text_overflow_ellipsis() {
    let r = fixture("text-overflow.html", 120, 110);
    // A clipped W fills the top of the line at the clip edge; an ellipsis sits on the baseline.
    assert!(count(&r, 86, 42, 100, 52, dark) > 0, "control: clipped W reaches the edge");
    assert_eq!(count(&r, 86, 2, 100, 12, dark), 0, "no glyph tops at the edge of the ellipsis box");
    assert!(count(&r, 70, 14, 100, 22, dark) > 0, "dots on the baseline");
    // Chromium draws the ellipsis in the block container's style, not the cut run's.
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    assert!(count(&r, 88, 94, 100, 102, dark) > 0, "black dots after a red run");
    assert_eq!(count(&r, 88, 80, 100, 104, red), 0, "no red in the ellipsis");
}

#[test]
fn text_overflow_ellipsis_rtl() {
    // Under direction:rtl the ellipsis goes at the left, the end edge.
    let r = fixture("text-overflow-rtl.html", 120, 110);
    assert!(count(&r, 0, 42, 22, 54, dark) > 0, "control: clipped W reaches the left edge");
    assert_eq!(count(&r, 0, 2, 22, 14, dark), 0, "no glyph tops under the ellipsis");
    assert!(count(&r, 0, 15, 22, 21, dark) > 0, "dots on the baseline at the left");
    assert_eq!(count(&r, 0, 82, 22, 95, dark), 0, "clamp: no i stems under the ellipsis");
    assert!(count(&r, 0, 95, 22, 101, dark) > 0, "clamp: dots at the left");
}

#[test]
fn text_overflow_strings() {
    // "--" sits at mid-height, an ellipsis on the baseline. One value is the end side's; two
    // values are the left and right sides' (Chromium drops the two-value form, Firefox keeps it).
    let r = fixture("text-overflow-string.html", 120, 150);
    for (what, x0, y) in [("string", 76, 0), ("two values, ltr", 76, 40), ("two values, rtl", 0, 80)] {
        assert!(count(&r, x0, y + 11, x0 + 24, y + 16, dark) > 0, "{what}: dashes");
        assert_eq!(count(&r, x0, y + 17, x0 + 24, y + 21, dark), 0, "{what}: nothing on the baseline");
        assert_eq!(count(&r, x0, y + 2, x0 + 24, y + 9, dark), 0, "{what}: no glyph tops");
    }
    // A clamp line that fits still ends in an ellipsis.
    assert!(count(&r, 76, 136, 100, 140, dark) > 0, "clamp: dots");
    assert_eq!(count(&r, 78, 128, 100, 135, dark), 0, "clamp: no dashes");
}

#[test]
fn line_clamp_limits_lines() {
    let r = fixture("line-clamp.html", 220, 100);
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    assert!(red(r.pixel(100, 52)), "next block starts after two 24px lines: {:?}", r.pixel(100, 52));
    assert!(!red(r.pixel(100, 30)));
    assert!(near(r.pixel(100, 75), [0xff, 0xff, 0xff]), "nothing past the clamp");
}

#[test]
fn line_clamp_counts_lines_through_nested_blocks() {
    let r = fixture("line-clamp-nested.html", 120, 300);
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    // Each clamp ends at the box that holds its last line, which keeps its bottom padding and border.
    let rows =
        [("two paragraphs", 72), ("wrapper", 133), ("exact fit", 185), ("three paragraphs", 237), ("empty block", 289)];
    for (case, y) in rows {
        assert!(red(r.pixel(110, y)) && !red(r.pixel(110, y - 2)), "{case}: next block at {y}");
    }
    assert!(near(r.pixel(50, 131), [0x30, 0x30, 0xe0]), "wrapper: bottom border");
    assert!(count(&r, 64, 64, 80, 67, dark) > 0, "two paragraphs: dots after line 3");
    assert!(count(&r, 24, 116, 40, 119, dark) > 0, "wrapper: dots after line 2");
    assert_eq!(count(&r, 24, 175, 40, 180, dark), 0, "exact fit: no dots when nothing follows");
    assert!(count(&r, 24, 229, 40, 232, dark) > 0, "three paragraphs: dots after line 2");
    assert!(count(&r, 24, 281, 40, 284, dark) > 0, "empty block: an in-flow box follows the exact fit");
}

#[test]
fn line_clamp_hides_atoms_past_the_cut() {
    let r = fixture("line-clamp-atoms.html", 120, 100);
    let blue = |p| near(p, [0x30, 0x30, 0xe0]);
    for (kind, y) in [("ellipsis", 0), ("clamp", 40)] {
        assert!(count(&r, 12, y + 4, 30, y + 18, blue) > 0, "{kind}: the box before the cut paints");
        assert_eq!(count(&r, 77, y + 3, 95, y + 12, blue), 0, "{kind}: the atom past the cut is hidden");
    }
    // As in Chromium, lines past a clamp still paint; only the box's height stops at the clamp.
    assert!(count(&r, 0, 66, 20, 83, dark) > 0, "line past the clamp: glyphs");
    assert!(count(&r, 23, 67, 41, 82, blue) > 0, "line past the clamp: box");
}

#[test]
fn aspect_ratio_sizes_flex_and_grid_containers() {
    // 40px wide at 2/3 gives 60px tall; inkling's X-post media boxes are grids sized this way.
    let r = fixture("aspect-ratio.html", 150, 70);
    for (kind, x) in [("grid", 20), ("flex", 70), ("block", 120)] {
        assert!(near(r.pixel(x, 50), [0xe0, 0x30, 0x30]), "{kind}: {:?}", r.pixel(x, 50));
        assert!(near(r.pixel(x, 65), [0xff, 0xff, 0xff]), "{kind} overshoots: {:?}", r.pixel(x, 65));
    }
}

#[test]
fn placeholders_paint() {
    let r = fixture("placeholder.html", 220, 230);
    let grey = |p| near(p, [0x80, 0x80, 0x80]);
    assert!(count(&r, 0, 0, 200, 40, grey) > 0, "textarea placeholder");
    assert!(count(&r, 0, 60, 200, 100, grey) > 0, "input placeholder");
    assert_eq!(count(&r, 0, 120, 50, 160, grey), 0, "centred placeholder: nothing at the left");
    assert!(count(&r, 70, 120, 130, 160, grey) > 0, "centred placeholder: in the middle");
    assert_eq!(count(&r, 0, 180, 100, 220, grey), 0, "RTL placeholder: nothing at the left");
    assert!(count(&r, 130, 180, 200, 220, grey) > 0, "RTL placeholder: at the right");
}

#[test]
fn input_values_follow_text_align() {
    let r = fixture("input-align.html", 220, 180);
    assert!(count(&r, 0, 0, 40, 40, dark) > 0, "start: at the left");
    assert_eq!(count(&r, 0, 60, 40, 100, dark), 0, "centred: nothing at the left");
    assert!(count(&r, 70, 60, 150, 100, dark) > 0, "centred: in the middle");
    assert_eq!(count(&r, 0, 120, 40, 160, dark), 0, "end: nothing at the left");
    assert!(count(&r, 160, 120, 220, 160, dark) > 0, "end: at the right");
}
