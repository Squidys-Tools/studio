//! CSS that real app UI uses and stock Blitz drops. Each case failed on the bake-off and is
//! fixed in our Blitz fork (vendor/blitz, branch `studio`), so copies need no rule for it.
//! Run with `cargo test --release`; the debug build of layout is too slow to be useful.

use std::path::Path;
use studio::raster::{Raster, render};

fn fixture(name: &str, w: u32, h: u32) -> Raster {
    render(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/renderer")
            .join(name),
        w,
        h,
        1.0,
    )
}

fn near(p: [u8; 4], rgb: [u8; 3]) -> bool {
    p[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 24)
}

fn count(r: &Raster, x0: u32, y0: u32, x1: u32, y1: u32, f: impl Fn([u8; 4]) -> bool) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| f(r.pixel(x, y)))
        .count()
}

fn dark(p: [u8; 4]) -> bool {
    p[..3].iter().all(|&c| c < 128)
}

fn mean_partial_coverage(
    r: &Raster,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    light_text: bool,
) -> (f32, usize) {
    let mut sum = 0.0;
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = r.pixel(x, y);
            let coverage = if light_text {
                (f32::from(p[0]) - 17.0) / (255.0 - 17.0)
            } else {
                (255.0 - f32::from(p[0])) / (255.0 - 17.0)
            };
            if (0.05..0.95).contains(&coverage) {
                sum += coverage;
                n += 1;
            }
        }
    }
    (if n == 0 { 0.0 } else { sum / n as f32 }, n)
}

#[test]
fn text_mask_gamma_matches_skia_on_windows() {
    let r = fixture("text-gamma.html", 320, 120);
    let (light, light_n) = mean_partial_coverage(&r, 0, 0, 320, 60, true);
    let (dark, dark_n) = mean_partial_coverage(&r, 0, 60, 320, 120, false);
    assert!(
        light_n > 500 && dark_n > 500,
        "enough antialiased pixels: {light_n}, {dark_n}"
    );
    // Skia's sRGB mask correction lifts white-on-dark half-coverage toward 0.74;
    // the glyph-edge distribution puts its mean around 0.65. Linear coverage is near 0.51.
    assert!(
        (0.60..=0.72).contains(&light),
        "white-on-dark partial coverage: {light}"
    );
    // Its contrast term keeps black-on-white close to linear, slightly thinner at
    // partial coverages (around 0.48 here, versus the same uncorrected 0.51).
    assert!(
        (0.43..=0.53).contains(&dark),
        "dark-on-light partial coverage: {dark}"
    );
}

#[test]
fn svg_paint_comes_from_css() {
    let r = fixture("svg-paint.html", 200, 40);
    assert!(
        near(r.pixel(20, 20), [0xe0, 0x30, 0x30]),
        "class fill: {:?}",
        r.pixel(20, 20)
    );
    assert!(
        near(r.pixel(70, 4), [0x30, 0x30, 0xe0]),
        "class stroke: {:?}",
        r.pixel(70, 4)
    );
    assert!(
        near(r.pixel(70, 20), [0xff, 0xff, 0xff]),
        "fill:none: {:?}",
        r.pixel(70, 20)
    );
    assert!(
        near(r.pixel(120, 20), [0xe0, 0x90, 0x00]),
        "descendant rule: {:?}",
        r.pixel(120, 20)
    );
    assert!(
        near(r.pixel(170, 20), [0x30, 0xa0, 0x30]),
        "attribute: {:?}",
        r.pixel(170, 20)
    );
}

#[test]
fn buttons_use_border_box_sizing() {
    let r = fixture("button-box-sizing.html", 60, 50);
    let blue = [0x30, 0x30, 0xe0];
    // Chromium's UA stylesheet makes buttons border-box, so the 36px height includes
    // the UA padding and the following block starts at y=36.
    assert!(near(r.pixel(20, 36), blue), "at y=36: {:?}", r.pixel(20, 36));
    assert!(
        near(r.pixel(20, 35), [0xe0, 0x30, 0x30]),
        "button ends at y=36: {:?}",
        r.pixel(20, 35)
    );
}

#[test]
fn text_overflow_ellipsis() {
    let r = fixture("text-overflow.html", 120, 110);
    // A clipped W fills the top of the line at the clip edge; an ellipsis sits on the baseline.
    assert!(
        count(&r, 86, 42, 100, 52, dark) > 0,
        "control: clipped W reaches the edge"
    );
    assert_eq!(
        count(&r, 86, 2, 100, 12, dark),
        0,
        "no glyph tops at the edge of the ellipsis box"
    );
    assert!(count(&r, 70, 14, 100, 22, dark) > 0, "dots on the baseline");
    // Chromium draws the ellipsis in the block container's style, not the cut run's.
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    assert!(
        count(&r, 88, 94, 100, 102, dark) > 0,
        "black dots after a red run"
    );
    assert_eq!(
        count(&r, 88, 80, 100, 104, red),
        0,
        "no red in the ellipsis"
    );
}

#[test]
fn text_overflow_ellipsis_rtl() {
    // Under direction:rtl the ellipsis goes at the left, the end edge.
    let r = fixture("text-overflow-rtl.html", 120, 110);
    assert!(
        count(&r, 0, 42, 22, 54, dark) > 0,
        "control: clipped W reaches the left edge"
    );
    assert_eq!(
        count(&r, 0, 2, 22, 14, dark),
        0,
        "no glyph tops under the ellipsis"
    );
    assert!(
        count(&r, 0, 15, 22, 21, dark) > 0,
        "dots on the baseline at the left"
    );
    assert_eq!(
        count(&r, 0, 82, 22, 95, dark),
        0,
        "clamp: no i stems under the ellipsis"
    );
    assert!(
        count(&r, 0, 95, 22, 101, dark) > 0,
        "clamp: dots at the left"
    );
}

#[test]
fn text_overflow_strings() {
    // "--" sits at mid-height, an ellipsis on the baseline. One value is the end side's; two
    // values are the left and right sides' (Chromium drops the two-value form, Firefox keeps it).
    let r = fixture("text-overflow-string.html", 120, 150);
    for (what, x0, y) in [
        ("string", 76, 0),
        ("two values, ltr", 76, 40),
        ("two values, rtl", 0, 80),
    ] {
        assert!(
            count(&r, x0, y + 11, x0 + 24, y + 16, dark) > 0,
            "{what}: dashes"
        );
        assert_eq!(
            count(&r, x0, y + 17, x0 + 24, y + 21, dark),
            0,
            "{what}: nothing on the baseline"
        );
        assert_eq!(
            count(&r, x0, y + 2, x0 + 24, y + 9, dark),
            0,
            "{what}: no glyph tops"
        );
    }
    // A clamp line that fits still ends in an ellipsis.
    assert!(count(&r, 76, 136, 100, 140, dark) > 0, "clamp: dots");
    assert_eq!(count(&r, 78, 128, 100, 135, dark), 0, "clamp: no dashes");
}

#[test]
fn line_clamp_limits_lines() {
    let r = fixture("line-clamp.html", 220, 100);
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    assert!(
        red(r.pixel(100, 52)),
        "next block starts after two 24px lines: {:?}",
        r.pixel(100, 52)
    );
    assert!(!red(r.pixel(100, 30)));
    assert!(
        near(r.pixel(100, 75), [0xff, 0xff, 0xff]),
        "nothing past the clamp"
    );
}

#[test]
fn line_clamp_counts_lines_through_nested_blocks() {
    let r = fixture("line-clamp-nested.html", 120, 300);
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    // Each clamp ends at the box that holds its last line, which keeps its bottom padding and border.
    let rows = [
        ("two paragraphs", 72),
        ("wrapper", 133),
        ("exact fit", 185),
        ("three paragraphs", 237),
        ("empty block", 289),
    ];
    for (case, y) in rows {
        assert!(
            red(r.pixel(110, y)) && !red(r.pixel(110, y - 2)),
            "{case}: next block at {y}"
        );
    }
    assert!(
        near(r.pixel(50, 131), [0x30, 0x30, 0xe0]),
        "wrapper: bottom border"
    );
    assert!(
        count(&r, 64, 64, 80, 67, dark) > 0,
        "two paragraphs: dots after line 3"
    );
    assert!(
        count(&r, 24, 116, 40, 119, dark) > 0,
        "wrapper: dots after line 2"
    );
    assert_eq!(
        count(&r, 24, 175, 40, 180, dark),
        0,
        "exact fit: no dots when nothing follows"
    );
    assert!(
        count(&r, 24, 229, 40, 232, dark) > 0,
        "three paragraphs: dots after line 2"
    );
    assert!(
        count(&r, 24, 281, 40, 284, dark) > 0,
        "empty block: an in-flow box follows the exact fit"
    );
}

#[test]
fn line_clamp_hides_atoms_past_the_cut() {
    let r = fixture("line-clamp-atoms.html", 120, 100);
    let blue = |p| near(p, [0x30, 0x30, 0xe0]);
    for (kind, y) in [("ellipsis", 0), ("clamp", 40)] {
        assert!(
            count(&r, 12, y + 4, 30, y + 18, blue) > 0,
            "{kind}: the box before the cut paints"
        );
        assert_eq!(
            count(&r, 77, y + 3, 95, y + 12, blue),
            0,
            "{kind}: the atom past the cut is hidden"
        );
    }
    // As in Chromium, lines past a clamp still paint; only the box's height stops at the clamp.
    assert!(
        count(&r, 0, 66, 20, 83, dark) > 0,
        "line past the clamp: glyphs"
    );
    assert!(
        count(&r, 23, 67, 41, 82, blue) > 0,
        "line past the clamp: box"
    );
}

#[test]
fn aspect_ratio_sizes_flex_and_grid_containers() {
    // 40px wide at 2/3 gives 60px tall; inkling's X-post media boxes are grids sized this way.
    let r = fixture("aspect-ratio.html", 150, 70);
    for (kind, x) in [("grid", 20), ("flex", 70), ("block", 120)] {
        assert!(
            near(r.pixel(x, 50), [0xe0, 0x30, 0x30]),
            "{kind}: {:?}",
            r.pixel(x, 50)
        );
        assert!(
            near(r.pixel(x, 65), [0xff, 0xff, 0xff]),
            "{kind} overshoots: {:?}",
            r.pixel(x, 65)
        );
    }
}

#[test]
fn placeholders_paint() {
    let r = fixture("placeholder.html", 220, 230);
    let grey = |p| near(p, [0x80, 0x80, 0x80]);
    assert!(count(&r, 0, 0, 200, 40, grey) > 0, "textarea placeholder");
    assert!(count(&r, 0, 60, 200, 100, grey) > 0, "input placeholder");
    assert_eq!(
        count(&r, 0, 120, 50, 160, grey),
        0,
        "centred placeholder: nothing at the left"
    );
    assert!(
        count(&r, 70, 120, 130, 160, grey) > 0,
        "centred placeholder: in the middle"
    );
    assert_eq!(
        count(&r, 0, 180, 100, 220, grey),
        0,
        "RTL placeholder: nothing at the left"
    );
    assert!(
        count(&r, 130, 180, 200, 220, grey) > 0,
        "RTL placeholder: at the right"
    );
}

#[test]
fn input_values_follow_text_align() {
    let r = fixture("input-align.html", 220, 180);
    assert!(count(&r, 0, 0, 40, 40, dark) > 0, "start: at the left");
    assert_eq!(
        count(&r, 0, 60, 40, 100, dark),
        0,
        "centred: nothing at the left"
    );
    assert!(
        count(&r, 70, 60, 150, 100, dark) > 0,
        "centred: in the middle"
    );
    assert_eq!(
        count(&r, 0, 120, 40, 160, dark),
        0,
        "end: nothing at the left"
    );
    assert!(count(&r, 160, 120, 220, 160, dark) > 0, "end: at the right");
}

fn x_extent(r: &Raster, x0: u32, y0: u32, x1: u32, y1: u32, f: impl Fn([u8; 4]) -> bool) -> Option<(u32, u32)> {
    let mut minmax: Option<(u32, u32)> = None;
    for y in y0..y1 {
        for x in x0..x1 {
            if f(r.pixel(x, y)) {
                minmax = Some(match minmax {
                    Some((min, max)) => (min.min(x), max.max(x)),
                    None => (x, x),
                });
            }
        }
    }
    minmax
}

fn copy_fixture(name: &str, w: u32, h: u32) -> studio::copy::CopyRender {
    studio::copy::render(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/renderer")
            .join(name),
        w,
        h,
        1.0,
    )
}

fn anchor<'a>(copy: &'a studio::copy::CopyRender, name: &str) -> &'a studio::copy::AnchorLayer {
    copy.anchors.iter().find(|a| a.name == name).expect(name)
}

fn id_at(copy: &studio::copy::CopyRender, x: u32, y: u32) -> u16 {
    copy.ids[(y * copy.width + x) as usize]
}

fn composed_pixel(copy: &studio::copy::CopyRender, x: u32, y: u32) -> [u8; 4] {
    let mut out = copy.base.pixel(x, y);
    for layer in &copy.anchors {
        let src = layer.raster.pixel(x, y);
        let sa = src[3] as u16;
        for c in 0..3 {
            out[c] = (src[c] as u16 + (out[c] as u16 * (255 - sa) + 127) / 255).min(255) as u8;
        }
        out[3] = (sa + (out[3] as u16 * (255 - sa) + 127) / 255).min(255) as u8;
    }
    out
}

#[test]
fn copy_layers_partition_identify_and_compose() {
    let copy = copy_fixture("copy-layers.html", 180, 100);
    assert_eq!(
        copy.anchors
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["card", "badge"]
    );
    let card = anchor(&copy, "card");
    let badge = anchor(&copy, "badge");
    assert_eq!(card.border_box, [80.0, 15.0, 140.0, 45.0]);

    // The card's transformed ancestor also has opacity: its layer is premultiplied alpha.
    let (x, y) = (135, 35);
    assert!(
        near(copy.color.pixel(x, y), [90, 90, 230]),
        "color: {:?}",
        copy.color.pixel(x, y)
    );
    assert!(
        near(copy.base.pixel(x, y), [255, 255, 255]),
        "base omits the anchor: {:?}",
        copy.base.pixel(x, y)
    );
    assert!(
        near(card.raster.pixel(x, y), [39, 39, 179]),
        "premultiplied card: {:?}",
        card.raster.pixel(x, y)
    );
    assert!(
        card.raster.pixel(x, y)[3].abs_diff(204) <= 2,
        "ancestor opacity: {:?}",
        card.raster.pixel(x, y)
    );
    assert_eq!(
        card.raster.pixel(5, 5),
        [0, 0, 0, 0],
        "transparent elsewhere"
    );

    let (bx, by) = (125, 85);
    assert!(
        near(badge.raster.pixel(bx, by), [48, 160, 48]),
        "badge: {:?}",
        badge.raster.pixel(bx, by)
    );
    assert_eq!(copy.base.pixel(bx, by), [255, 255, 255, 255]);
    assert_eq!(id_at(&copy, x, y), card.id);
    assert_eq!(id_at(&copy, bx, by), badge.id);
    assert_eq!(id_at(&copy, 5, 5), 0);

    assert!(
        copy.text[(20 * copy.width + 82) as usize] > 0,
        "glyph coverage"
    );
    assert_eq!(
        copy.text[(y * copy.width + x) as usize],
        0,
        "no coverage away from glyphs"
    );

    for (x, y) in [(x, y), (bx, by), (20, 15), (5, 5)] {
        let expected = copy.color.pixel(x, y);
        let actual = composed_pixel(&copy, x, y);
        for c in 0..4 {
            assert!(
                actual[c].abs_diff(expected[c]) <= 2,
                "compose at {x},{y}: {actual:?} != {expected:?}"
            );
        }
    }
}

#[test]
fn copy_nested_and_clipped_anchors() {
    let copy = copy_fixture("copy-nested.html", 160, 160);
    let outer = anchor(&copy, "outer");
    let inner = anchor(&copy, "inner");
    let inside = anchor(&copy, "inside");

    // Nested anchors are separate layers: the outer layer keeps its own background under the
    // cut-out inner anchor, and the inner layer paints only the inner box.
    assert!(
        near(outer.raster.pixel(95, 55), [48, 48, 224]),
        "outer under inner: {:?}",
        outer.raster.pixel(95, 55)
    );
    assert!(
        near(inner.raster.pixel(95, 55), [48, 160, 48]),
        "inner: {:?}",
        inner.raster.pixel(95, 55)
    );
    assert_eq!(inner.raster.pixel(20, 20), [0, 0, 0, 0]);
    assert_eq!(copy.base.pixel(20, 20), [255, 255, 255, 255]);
    assert_eq!(id_at(&copy, 95, 55), inner.id);
    assert_eq!(id_at(&copy, 20, 20), outer.id);

    assert_eq!(inside.border_box, [10.0, 110.0, 90.0, 130.0]);
    assert_eq!(inside.clip, [10.0, 110.0, 50.0, 140.0]);
    assert!(
        near(inside.raster.pixel(45, 115), [224, 144, 0]),
        "inside clip: {:?}",
        inside.raster.pixel(45, 115)
    );
    assert_eq!(inside.raster.pixel(55, 115), [0, 0, 0, 0], "clipped away");
    assert_eq!(id_at(&copy, 45, 115), inside.id);
    assert_eq!(id_at(&copy, 55, 115), 0);
}

#[test]
fn copy_inline_anchor_filters_glyph_runs() {
    let copy = copy_fixture("copy-inline.html", 200, 60);
    let word = anchor(&copy, "word");
    let yellow = |p| near(p, [0xe0, 0x90, 0x00]);
    let red = |p| near(p, [0xe0, 0x30, 0x30]);
    let all = |r: &Raster, f: fn([u8; 4]) -> bool| count(r, 0, 0, copy.width, copy.height, f);

    assert_eq!(
        all(&copy.base, yellow),
        0,
        "base removes the inline background"
    );
    assert_eq!(all(&copy.base, red), 0, "base removes the inline glyphs");
    assert!(all(&copy.base, dark) > 0, "base keeps the unanchored words");
    assert!(
        all(&word.raster, yellow) > 0,
        "anchor keeps the inline background"
    );
    assert!(all(&word.raster, red) > 0, "anchor keeps the inline glyphs");
    assert_eq!(
        word.raster.pixel(20, 17),
        [0, 0, 0, 0],
        "before is not in the anchor"
    );
    assert_eq!(
        word.raster.pixel(120, 17),
        [0, 0, 0, 0],
        "after is not in the anchor"
    );

    let x = word.border_box[0] as u32 + 1;
    let y = word.border_box[1] as u32 + 1;
    assert_eq!(id_at(&copy, x, y), word.id);
    let expected = copy.color.pixel(x, y);
    let actual = composed_pixel(&copy, x, y);
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= 2,
            "compose at {x},{y}: {actual:?} != {expected:?}"
        );
    }
}

fn check_fixture(name: &str, w: u32, h: u32) -> studio::copy::CheckReport {
    studio::copy::check(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/renderer")
            .join(name),
        w,
        h,
        1.0,
    )
}

#[test]
fn has_selector_matches_descendants_children_and_siblings() {
    let r = fixture("has-selector.html", 80, 100);
    assert!(
        near(r.pixel(10, 10), [0x30, 0x30, 0xe0]),
        "child: {:?}",
        r.pixel(10, 10)
    );
    assert!(
        near(r.pixel(10, 35), [0x30, 0xa0, 0x30]),
        "descendant: {:?}",
        r.pixel(10, 35)
    );
    assert!(
        near(r.pixel(10, 60), [0xe0, 0x90, 0x00]),
        "sibling: {:?}",
        r.pixel(10, 60)
    );
    assert!(
        near(r.pixel(10, 85), [0xe0, 0x30, 0x30]),
        "no match: {:?}",
        r.pixel(10, 85)
    );
}

#[test]
fn container_queries_and_units_use_laid_out_content_box() {
    let r = fixture("container-query.html", 240, 210);
    let green = [0x30, 0xa0, 0x30];
    // The inline-size container's content box is 180px wide (200px border box less
    // 10px padding each side), so 50cqw is 90px and the min-width query matches.
    assert!(
        near(r.pixel(95, 20), green),
        "unit width/query match: {:?}",
        r.pixel(95, 20)
    );
    assert!(
        near(r.pixel(105, 20), [0xe0, 0x30, 0x30]),
        "50cqw ends at 90px: {:?}",
        r.pixel(105, 20)
    );
    assert!(
        near(r.pixel(20, 25), green),
        "query height overrides 20px: {:?}",
        r.pixel(20, 25)
    );
    // container-type:size exposes the block axis too.
    assert!(
        near(r.pixel(20, 125), green),
        "size container height query: {:?}",
        r.pixel(20, 125)
    );
    // Without an eligible ancestor, container units use the small viewport size: 20cqw
    // in a 240px viewport is 48px.
    assert!(
        near(r.pixel(47, 185), [0x30, 0x30, 0xe0]),
        "cqw viewport fallback inside: {:?}",
        r.pixel(47, 185)
    );
    assert!(
        near(r.pixel(49, 185), [0xff, 0xff, 0xff]),
        "cqw viewport fallback end: {:?}",
        r.pixel(49, 185)
    );
}

#[test]
fn container_query_fixture_has_no_dropped_css() {
    let report = check_fixture("container-query.html", 240, 210);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn inline_size_containers_do_not_answer_block_axis_queries_or_cqh() {
    let r = fixture("container-query-axes.html", 240, 240);
    let red = [0xe0, 0x30, 0x30];
    let green = [0x30, 0xa0, 0x30];
    let blue = [0x30, 0x30, 0xe0];
    let white = [0xff, 0xff, 0xff];
    assert!(near(r.pixel(10, 10), green), "min-height falls through to the outer size container: {:?}", r.pixel(10, 10));
    assert!(near(r.pixel(10, 90), red), "min-height does not match the inline-size container: {:?}", r.pixel(10, 90));
    assert!(near(r.pixel(5, 35), blue), "nested 50cqh inside the outer size container: {:?}", r.pixel(5, 35));
    assert!(near(r.pixel(5, 65), white), "nested 50cqh ends at half of 80px: {:?}", r.pixel(5, 65));
    assert!(near(r.pixel(5, 160), blue), "50cqh without a block-axis container uses the viewport: {:?}", r.pixel(5, 160));
    assert!(near(r.pixel(5, 215), blue), "50cqh viewport fallback reaches 220px: {:?}", r.pixel(5, 215));
    assert!(near(r.pixel(5, 225), white), "50cqh viewport fallback ends at 220px: {:?}", r.pixel(5, 225));
}

#[test]
fn container_query_axes_css_is_supported() {
    let report = check_fixture("container-query-axes.html", 240, 240);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn container_type_size_excludes_contents_from_auto_size() {
    let r = fixture("container-size-containment.html", 120, 90);
    // The child is laid out and overflows, but the container's automatic content
    // height is zero, so the following block starts after only the 20px of padding.
    assert!(
        near(r.pixel(50, 25), [0x30, 0xa0, 0x30]),
        "after block at y=20: {:?}",
        r.pixel(50, 25)
    );
}

#[test]
fn container_type_size_excludes_flex_contents_from_auto_size() {
    let r = fixture("container-flex-containment.html", 240, 190);
    let red = [0xe0, 0x30, 0x30];
    let white = [0xff, 0xff, 0xff];
    // container-type:size excludes the 80x50 child in both row-main/cross and
    // column-main/cross axes, leaving only the 10px padding on each side.
    for (x, y) in [(95, 5), (5, 65), (215, 5), (125, 65)] {
        assert!(
            near(r.pixel(x, y), white),
            "size containment at ({x}, {y}): {:?}",
            r.pixel(x, y)
        );
    }
    // Inline-size containment affects only the horizontal axis: the automatic
    // height still includes the child in both flex directions.
    for (x, y) in [(95, 105), (215, 105)] {
        assert!(
            near(r.pixel(x, y), white),
            "inline containment at ({x}, {y}): {:?}",
            r.pixel(x, y)
        );
    }
    for (x, y) in [(5, 165), (125, 165)] {
        assert!(
            near(r.pixel(x, y), red),
            "block size still automatic at ({x}, {y}): {:?}",
            r.pixel(x, y)
        );
    }
}

#[test]
fn container_size_containment_css_is_supported() {
    let report = check_fixture("container-size-containment.html", 120, 90);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn text_wrap_balance_rebreaks_to_even_lines() {
    let r = fixture("text-wrap-balance.html", 180, 70);
    // At 13ch the greedy first line is "aaaaaaaa bbbb". Balancing keeps two lines
    // but narrows the break width, making the first line just "aaaaaaaa".
    assert!(
        count(&r, 100, 2, 150, 18, dark) > 0,
        "greedy control has bbbb on line one"
    );
    assert_eq!(
        count(&r, 100, 52, 150, 68, dark),
        0,
        "balanced first line ends after aaaaaaaa"
    );
    assert!(
        count(&r, 4, 52, 90, 68, dark) > 0,
        "balanced first line still has aaaaaaaa"
    );
}

#[test]
fn text_wrap_balance_aligns_in_the_full_available_width() {
    let r = fixture("text-wrap-balance-align.html", 320, 180);
    for (kind, reference_y, balanced_y) in [
        ("center first line", 0, 30),
        ("center second line", 10, 40),
        ("right first line", 60, 90),
        ("right second line", 70, 100),
        ("justified first line", 120, 150),
    ] {
        let reference = x_extent(&r, 0, reference_y, 320, reference_y + 10, dark).unwrap();
        let balanced = x_extent(&r, 0, balanced_y, 320, balanced_y + 10, dark).unwrap();
        assert!(
            reference.0.abs_diff(balanced.0) <= 1 && reference.1.abs_diff(balanced.1) <= 1,
            "{kind}: balanced extent {balanced:?} != reference extent {reference:?}"
        );
    }
}

#[test]
fn text_wrap_balance_aligns_within_float_narrowed_line_boxes() {
    let r = fixture("text-wrap-balance-float.html", 320, 120);
    for (reference_y, balanced_y) in [(0, 30), (10, 40)] {
        let reference = x_extent(&r, 0, reference_y, 320, reference_y + 10, dark).unwrap();
        let balanced = x_extent(&r, 0, balanced_y, 320, balanced_y + 10, dark).unwrap();
        assert!(
            reference.0.abs_diff(balanced.0) <= 1 && reference.1.abs_diff(balanced.1) <= 1,
            "line beside a float: balanced extent {balanced:?} != reference extent {reference:?}"
        );
    }
    for (reference_y, floated_box_y) in [(60, 90), (70, 100)] {
        let reference = x_extent(&r, 0, reference_y, 320, reference_y + 10, dark).unwrap();
        let floated_box = x_extent(&r, 0, floated_box_y, 320, floated_box_y + 10, dark).unwrap();
        assert_eq!(floated_box, reference, "a floated box in the text opts out of balancing");
    }
}

#[test]
fn text_wrap_balance_css_is_supported() {
    let report = check_fixture("text-wrap-balance.html", 180, 70);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn webkit_box_line_clamp_css_is_supported() {
    let report = check_fixture("line-clamp.html", 220, 100);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn copy_check_reports_dropped_css() {
    let report = check_fixture("copy-check-css.html", 160, 100);
    let findings = report
        .errors
        .iter()
        .map(|e| {
            (
                e.source.as_str(),
                e.line,
                e.column,
                e.selector.as_deref(),
                e.property.as_deref(),
                e.value.as_deref(),
                e.reason.as_str(),
                e.count,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        findings,
        [
            (
                "style=\"\"",
                1,
                14,
                None,
                Some("inline-made-up"),
                Some("1px"),
                "unsupported property",
                2
            ),
            (
                "<style>",
                5,
                3,
                Some(".card"),
                Some("not-a-real-property"),
                Some("blur(4px)"),
                "unsupported property",
                1
            ),
            (
                "<style>",
                6,
                3,
                Some(".card"),
                Some("height"),
                Some("banana"),
                "invalid value",
                1
            ),
            ("<style>", 12, 1, None, None, None, "invalid rule", 1),
            (
                "computed",
                0,
                0,
                Some("div.size"),
                Some("contain"),
                Some("size"),
                "size containment is unsupported outside block and flex layout",
                1
            ),
            // Block and flex layout honour size containment; grid does not.
            (
                "computed",
                0,
                0,
                Some("div.grid-query"),
                Some("container-type"),
                Some("inline-size"),
                "size containment is unsupported outside block and flex layout",
                1
            ),
        ]
    );
    assert!(report.warnings.is_empty());
    let text = studio::copy::check_text(&report);
    assert!(text.contains(
        "error style=\"\":1:14 inline-made-up: 1px dropped: unsupported property ×2
"
    ));
    assert!(text.ends_with(
        "copy check: 7 errors, 0 warnings, 0 notes
"
    ));
    // A rule prelude is reported whole, not split at its pseudo-element's colons.
    assert!(
        text.contains(
            "error <style>:12:1 .card::-webkit-made-up dropped: invalid rule
"
        ),
        "{text}"
    );
    let json = studio::copy::check_json(&report);
    assert!(json.starts_with("{\"errors\":[{"));
    assert!(json.ends_with("\"summary\":{\"errors\":7,\"warnings\":0,\"notes\":0}}"));
}

#[test]
fn copy_check_resize_none_is_a_note_even_on_a_textarea() {
    // Blitz paints no resize grip, so only a value that makes Chromium paint one is an error.
    let report = check_fixture("copy-check-resize.html", 240, 120);
    let props = |findings: &[studio::copy::CssCheckError]| {
        findings
            .iter()
            .map(|f| (f.property.clone(), f.value.clone()))
            .collect::<Vec<_>>()
    };
    let resize = |value: &str| (Some("resize".to_string()), Some(value.to_string()));
    assert_eq!(props(&report.notes), vec![resize("none")], "{report:?}");
    assert_eq!(
        props(&report.errors),
        vec![resize("vertical")],
        "{report:?}"
    );
}

#[test]
fn copy_check_reports_static_frame_drop_as_note() {
    let report = check_fixture("copy-check-note.html", 120, 60);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.error_count(), 0);
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    assert_eq!(report.note_count(), 1);
    let note = &report.notes[0];
    assert_eq!(note.property.as_deref(), Some("scroll-padding-block"));
    assert_eq!(note.value.as_deref(), Some("28px"));
    let text = studio::copy::check_text(&report);
    assert!(
        text.contains(
            "note <style>:4:3 .card { scroll-padding-block: 28px } dropped: unsupported property\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with("copy check: 0 errors, 0 warnings, 1 note\n"),
        "{text}"
    );
    let json = studio::copy::check_json(&report);
    assert!(json.contains("\"notes\":[{"), "{json}");
    assert!(
        json.ends_with("\"summary\":{\"errors\":0,\"warnings\":0,\"notes\":1}}"),
        "{json}"
    );
}

#[test]
fn copy_check_keeps_pixel_changing_drop_as_error() {
    let report = check_fixture("copy-check-error.html", 120, 60);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert_eq!(report.error_count(), 1);
    assert_eq!(
        report.errors[0].property.as_deref(),
        Some("content-visibility")
    );
    assert_eq!(report.errors[0].value.as_deref(), Some("hidden"));
    assert!(
        studio::copy::check_text(&report).ends_with("copy check: 1 error, 0 warnings, 0 notes\n")
    );
}

#[test]
fn copy_check_reports_style_lines_in_html_file() {
    let report = check_fixture("copy-check-lines.html", 120, 60);
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    assert_eq!((report.notes[0].line, report.notes[0].column), (8, 3));
    assert!(
        studio::copy::check_text(&report)
            .contains("note <style>:8:3 .line { scroll-padding-block: 8px }")
    );
}

#[test]
fn copy_check_collapses_identical_stylesheets_at_first_location() {
    let report = check_fixture("copy-check-duplicate.html", 120, 60);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    let note = &report.notes[0];
    assert_eq!(note.count, 2);
    assert_eq!((note.line, note.column), (4, 3));
    assert!(studio::copy::check_text(&report).contains(
        "note <style>:4:3 .card { scroll-padding-block: 8px } dropped: unsupported property ×2\n"
    ));
}

#[test]
fn copy_check_reports_anchor_overpaint() {
    let report = check_fixture("copy-check-overpaint.html", 180, 140);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    let warning = &report.warnings[0];
    assert_eq!(warning.anchor, "search");
    assert_eq!(warning.element, "div#overlay");
    assert_eq!(warning.overlap_px, 600);
    assert_eq!(warning.count, 1);
}

#[test]
fn visibility_hidden_paints_visible_descendants_and_keeps_geometry() {
    let copy = copy_fixture("visibility-descendant.html", 240, 120);
    // The hidden element's own background, border and text do not paint.
    let own = count(&copy.color, 120, 20, 208, 88, |p| {
        near(p, [0, 0, 255]) || near(p, [255, 0, 0]) || dark(p)
    });
    assert_eq!(own, 0, "hidden element painted {own} own pixels");
    // Its visibility: visible child does, under the ancestor's transform.
    let child = count(&copy.color, 120, 20, 208, 88, |p| near(p, [0, 170, 0]));
    assert!(child >= 30 * 30 - 60, "visible child painted {child} px");
    assert_eq!(count(&copy.color, 0, 0, 120, 120, |p| near(p, [0, 170, 0])), 0);
    // The anchor's box is where the element is laid out on screen, transform included.
    assert_eq!(anchor(&copy, "sprite").border_box, [120.0, 20.0, 208.0, 88.0]);
}

#[test]
fn anchor_boxes_keep_sub_pixel_layout() {
    // Device px at scale 2: CSS (100, 24.71875) 22 x 22.5625, the parent's translate included.
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/renderer/subpixel-anchor.html");
    let copy = studio::copy::render(&path, 200, 80, 2.0);
    assert_eq!(anchor(&copy, "eyes").border_box, [200.0, 49.4375, 244.0, 94.5625]);
}

fn fixture_at(name: &str, w: u32, h: u32, scale: f32) -> Raster {
    render(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/renderer")
            .join(name),
        w,
        h,
        scale,
    )
}

/// Where the pixel's colour changes along a column (`x` fixed) or a row (`y` fixed).
fn edges(r: &Raster, along: impl Iterator<Item = (u32, u32)>) -> Vec<u32> {
    let mut edges = Vec::new();
    let mut previous = None;
    for (i, (x, y)) in along.enumerate() {
        let p = r.pixel(x, y);
        if previous.is_some_and(|q| q != p) {
            edges.push(i as u32);
        }
        previous = Some(p);
    }
    edges
}

#[test]
fn boxes_snap_to_device_pixels() {
    // Expected values are Electron 45's (Chromium) pixels at device scale factor 2, where this
    // fixture renders pixel-identical. Rounded to whole CSS px, the bands would end at 20 and 42
    // and the columns at 14 and 30, and the 0.5px border would round away.
    let r = fixture_at("subpixel-layout.html", 60, 60, 2.0);
    assert_eq!(edges(&r, (0..94).map(|y| (10, y))), [21, 41, 62]);
    assert_eq!(edges(&r, (0..70).map(|x| (x, 85))), [15, 29, 44, 58]);
    // The bordered box: 1 device px of border on every side, rows 97..108 and columns 4..26.
    assert_eq!(edges(&r, (94..112).map(|y| (10, y))), [3, 4, 13, 14]);
    assert_eq!(edges(&r, (0..32).map(|x| (x, 100))), [4, 5, 25, 26]);
    assert_eq!(r.pixel(4, 97), [0, 0, 0, 255]);
    assert_eq!(r.pixel(10, 102), [255, 255, 0, 255]);
}

/// The first device row with ink, and the ink's mean x, in a cell of `subpixel-text.html`.
fn ink(r: &Raster, x0: u32, y0: u32) -> (u32, f64) {
    let (mut top, mut mass, mut moment) = (None, 0.0, 0.0);
    for y in y0..y0 + 40 {
        for x in x0..x0 + 100 {
            let v = 255.0 - f64::from(r.pixel(x, y)[0]);
            if v > 0.0 {
                top.get_or_insert(y - y0);
                mass += v;
                moment += v * f64::from(x - x0);
            }
        }
    }
    (top.expect("ink"), moment / mass)
}

#[test]
fn text_paints_from_sub_pixel_layout() {
    // Measured in Electron 45 at device scale factor 2: the ink starts at rows 6, 7, 7 and 8 for
    // tops of 0, 0.25, 0.5 and 0.75px, and lefts of 0.25 and 0.75px move it by 0.5 and 1.5 device
    // px. Layout rounded to whole CSS px gives rows 6, 6, 8, 8 and moves of 0 and 2.
    // Off Windows, Liberation Sans stands in for Arial; its capitals are one row shorter here.
    let short = u32::from(!cfg!(windows));
    let r = fixture_at("subpixel-text.html", 260, 60, 2.0);
    let tops: Vec<u32> = [0, 120, 240, 360]
        .iter()
        .map(|&x| ink(&r, x, 0).0)
        .collect();
    assert_eq!(tops, [6, 7, 7, 8].map(|row| row + short));
    let (_, rest) = ink(&r, 0, 60);
    for (x0, moved) in [(120, 0.5), (240, 1.5)] {
        let (top, x) = ink(&r, x0, 60);
        assert_eq!(top, 6 + short);
        assert!(
            (x - rest - moved).abs() < 0.1,
            "ink at left {x0} moved {} device px",
            x - rest
        );
    }
}

fn assert_pixels(r: &Raster, scale: u32, expected: &[((u32, u32), [u8; 3])]) {
    for &((x, y), rgb) in expected {
        let p = r.pixel(x * scale, y * scale);
        assert!(
            p[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 3),
            "({x}, {y}) at {scale}x is {p:?}, Chromium's is {rgb:?}"
        );
    }
}

#[test]
fn filters_draw_as_chromium_draws_them() {
    // Chromium's pixels. Stock Blitz drew every one of these sharp and in its own color.
    for (scale, halo, under_shadow, child) in [(1, 119, 35, 208), (2, 123, 23, 206)] {
        let r = fixture_at("filter.html", 320, 200, scale as f32);
        let blue = if scale == 1 { 20 } else { 11 };
        assert_pixels(
            &r,
            scale,
            &[
                // blur() at the box's edge and past it.
                ((20, 50), [halo; 3]),
                ((14, 50), [213; 3]),
                // The box shadow and the overflowing child blur with their element.
                ((130, 62), [under_shadow; 3]),
                ((175, 35), [blue, blue, child]),
                // brightness(0.5) saturate(1.4), in that order.
                ((240, 40), [17, 63, 126]),
                // drop-shadow() takes the element's color when it names none.
                ((60, 150), [0, 170, 0]),
                // Outside a box that is scaled up, with a blur scaled up with it.
                ((145, 130), [204, 0, 0]),
                ((90, 130), [255; 3]),
            ],
        );
    }
}

#[test]
fn backdrop_filters_blur_what_is_behind_the_border_box() {
    let r = fixture("backdrop-filter.html", 320, 200);
    assert_pixels(
        &r,
        1,
        &[
            // Outside the rounded corner the stripes stay sharp.
            ((22, 22), [0; 3]),
            ((75, 60), [132; 3]),
            ((85, 60), [123; 3]),
            ((32, 60), [118; 3]),
            // blur(20px) brightness(0.8) under a translucent blue.
            ((240, 60), [76, 76, 140]),
            ((184, 60), [61, 61, 125]),
            // A translucent ancestor's own layer is all its child sees: nothing.
            ((75, 150), [255; 3]),
            ((85, 150), [0; 3]),
        ],
    );
}

#[test]
fn a_lifted_backdrop_filter_still_blurs_the_window_under_it() {
    let copy = copy_fixture("backdrop-filter.html", 320, 200);
    for (x, y) in [(75, 60), (85, 60), (32, 60), (22, 22)] {
        let (whole, layered) = (copy.color.pixel(x, y), composed_pixel(&copy, x, y));
        assert!(
            whole.iter().zip(layered).all(|(a, b)| a.abs_diff(b) <= 3),
            "({x}, {y}): the frame has {whole:?}, its layers {layered:?}"
        );
    }
}
