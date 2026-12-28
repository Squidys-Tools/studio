//! `studio copy <in.html> <out-dir> <width> <height> <scale>`: renders a copy's layer set.

use anyrender::{AntiAliasing, PaintScene as _};
use blitz_dom::{CssErrorKind, CssParseError, LocalName, NodeId, local_name};
use blitz_paint::{PaintFilter, PaintedNode, paint_scene_filtered};
use peniko::Fill;
use peniko::kurbo::Rect;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, create_dir_all};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use style::computed_values::overflow_x::T as Overflow;
use style::values::computed::Contain;
use style::values::generics::color::GenericColor;
use style::values::specified::box_::DisplayInside;
use style_traits::ToCss as _;

use crate::effects;
use crate::raster::{Raster, load_document, write_png};

#[derive(Clone)]
pub struct AnchorLayer {
    pub name: String,
    pub id: u16,
    pub(crate) node: NodeId,
    pub raster: Raster,
    pub border_box: [f64; 4],
    pub clip: [f64; 4],
}

#[derive(Clone)]
pub struct CopyRender {
    pub color: Raster,
    pub base: Raster,
    pub anchors: Vec<AnchorLayer>,
    /// One anchor id per pixel, in row-major order. Zero means base.
    pub ids: Arc<Vec<u16>>,
    /// One byte of glyph coverage per pixel, in row-major order.
    pub text: Arc<Vec<u8>>,
    /// `[kind, x0, y0, x1, y1]` rows in device px, for `twin diff`.
    pub regions: Vec<(String, u32, u32, u32, u32)>,
    pub width: u32,
    pub height: u32,
    pub layout_ms: u128,
}

/// One dropped-CSS error reported by `studio copy check`. `count` is the number of
/// identical occurrences collapsed into this entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssCheckError {
    pub source: String,
    pub line: u32,
    pub column: u32,
    pub selector: Option<String>,
    pub property: Option<String>,
    pub value: Option<String>,
    pub declaration: String,
    pub reason: String,
    pub count: u32,
}

/// One anchor-overpaint warning. `overlap_px` is the mismatching anchor area attributed
/// to the later non-anchored element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverpaintWarning {
    pub anchor: String,
    pub element: String,
    pub overlap_px: u32,
    pub count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub errors: Vec<CssCheckError>,
    pub warnings: Vec<OverpaintWarning>,
    pub notes: Vec<CssCheckError>,
}

impl CheckReport {
    pub fn error_count(&self) -> u32 {
        self.errors.iter().map(|e| e.count).sum()
    }

    pub fn warning_count(&self) -> u32 {
        self.warnings.iter().map(|w| w.count).sum()
    }

    pub fn note_count(&self) -> u32 {
        self.notes.iter().map(|n| n.count).sum()
    }
}

struct CheckPaintData {
    painted: Vec<PaintedNode>,
    anchored: HashSet<NodeId>,
    painting: HashSet<NodeId>,
    labels: HashMap<NodeId, String>,
}

struct RenderedCopy {
    copy: CopyRender,
    assets: Vec<PathBuf>,
    document: blitz_html::HtmlDocument,
    check_paint: CheckPaintData,
    css_errors: Vec<CssParseError>,
    ignored_errors: Vec<CssCheckError>,
    style_positions: HashMap<NodeId, StyleContentPosition>,
}

fn valid_anchor_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| !c.is_control() && c != '/' && c != '\\')
}

fn discover_anchors(document: &blitz_html::HtmlDocument) -> Vec<(NodeId, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (node_id, node) in document.tree().iter() {
        let Some(name) = node.attr(LocalName::from("data-anchor")) else {
            continue;
        };
        if !valid_anchor_name(name) {
            panic!("invalid data-anchor name {name:?}");
        }
        if !seen.insert(name.to_string()) {
            panic!("duplicate data-anchor name {name:?}");
        }
        out.push((node_id, name.to_string()));
    }
    out
}

fn paint_layer(
    document: &mut blitz_html::HtmlDocument,
    scale: f32,
    width: u32,
    height: u32,
    filter: PaintFilter,
    probe_nodes: &[NodeId],
    white: bool,
    under: Option<&Raster>,
) -> (Raster, Vec<PaintedNode>) {
    let mut painted = Vec::new();
    let rgba = effects::rasterize(
        width,
        height,
        under.map(|raster| raster.rgba.as_slice()),
        |scene| {
            if white {
                scene.fill(
                    Fill::NonZero,
                    Default::default(),
                    blitz_dom::util::Color::WHITE,
                    Default::default(),
                    &Rect::new(0.0, 0.0, width as f64, height as f64),
                    AntiAliasing::Enabled,
                );
            }
            painted = paint_scene_filtered(
                scene,
                document.as_mut(),
                scale as f64,
                width,
                height,
                0,
                0,
                filter,
                probe_nodes,
            );
        },
    );
    (
        Raster {
            rgba: Arc::new(rgba),
            width,
            height,
            layout_ms: 0,
        },
        painted,
    )
}

fn rect_array(rect: peniko::kurbo::Rect) -> [f64; 4] {
    [rect.x0, rect.y0, rect.x1, rect.y1]
}

fn fallback_geometry(
    document: &blitz_html::HtmlDocument,
    node_id: NodeId,
    scale: f32,
    width: u32,
    height: u32,
) -> ([f64; 4], [f64; 4]) {
    let scale = f64::from(scale);
    let border_box = document
        .get_client_bounding_rect(node_id)
        .map_or([0.0; 4], |r| {
            [
                r.x * scale,
                r.y * scale,
                (r.x + r.width) * scale,
                (r.y + r.height) * scale,
            ]
        });
    (border_box, [0.0, 0.0, width as f64, height as f64])
}

#[allow(clippy::too_many_arguments)]
fn push_region(
    regions: &mut Vec<(String, u32, u32, u32, u32)>,
    kind: &str,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    width: u32,
    height: u32,
) {
    let x0 = x0.floor().clamp(0.0, width as f64) as u32;
    let y0 = y0.floor().clamp(0.0, height as f64) as u32;
    let x1 = x1.ceil().clamp(0.0, width as f64) as u32;
    let y1 = y1.ceil().clamp(0.0, height as f64) as u32;
    if x1 > x0 && y1 > y0 {
        regions.push((kind.to_string(), x0, y0, x1, y1));
    }
}

fn region_probe_nodes(document: &blitz_html::HtmlDocument) -> Vec<NodeId> {
    document
        .tree()
        .iter()
        .filter_map(|(node_id, node)| {
            let element = node.element_data()?;
            let tag = &element.name.local;
            let region_element = *tag == local_name!("img")
                || *tag == local_name!("canvas")
                || *tag == local_name!("svg")
                || *tag == local_name!("input")
                || *tag == local_name!("textarea");
            (region_element || node.flags.is_inline_root()).then_some(node_id)
        })
        .collect()
}

/// Build Chromium's region map from layout, using geometry recorded during the full paint so
/// transforms apply to image and text regions as they do on screen.
fn collect_regions(
    document: &blitz_html::HtmlDocument,
    painted: &[PaintedNode],
    scale: f32,
    width: u32,
    height: u32,
) -> Vec<(String, u32, u32, u32, u32)> {
    let scale_f = f64::from(scale);
    let mut regions = Vec::new();
    let probe = |node_id| painted.iter().find(|p| p.node == node_id).copied();
    for (node_id, node) in document.tree().iter() {
        let Some(element) = node.element_data() else {
            continue;
        };
        let tag = &element.name.local;
        let kind = if *tag == local_name!("img") {
            Some("image")
        } else if *tag == local_name!("canvas") {
            Some("canvas")
        } else if *tag == local_name!("svg") {
            Some("svg")
        } else if *tag == local_name!("input") || *tag == local_name!("textarea") {
            Some("text")
        } else {
            None
        };
        if let Some(kind) = kind {
            if let Some(painted) = probe(node_id) {
                push_region(
                    &mut regions,
                    kind,
                    painted.border_box.x0,
                    painted.border_box.y0,
                    painted.border_box.x1,
                    painted.border_box.y1,
                    width,
                    height,
                );
            } else if let Some(rect) = document.get_client_bounding_rect(node_id) {
                push_region(
                    &mut regions,
                    kind,
                    rect.x * scale_f,
                    rect.y * scale_f,
                    (rect.x + rect.width) * scale_f,
                    (rect.y + rect.height) * scale_f,
                    width,
                    height,
                );
            }
        }

        if !node.flags.is_inline_root() {
            continue;
        }
        let Some(text_layout) = element.inline_layout_data.as_deref() else {
            continue;
        };
        if text_layout.text.trim().is_empty() {
            continue;
        }
        let Some(border_rect) = document.get_client_bounding_rect(node_id) else {
            continue;
        };
        let layout = node.final_layout();
        if let Some(painted) = probe(node_id) {
            let origin_x = (f64::from(layout.border.left)
                + f64::from(layout.padding.left)
                + f64::from(text_layout.content_box_subpixel_offset.x))
                * scale_f;
            let origin_y = (f64::from(layout.border.top)
                + f64::from(layout.padding.top)
                + f64::from(text_layout.content_box_subpixel_offset.y)
                + f64::from(text_layout.block_offset))
                * scale_f;
            for line in text_layout.layout.lines() {
                let metrics = line.metrics();
                let local = Rect::new(
                    origin_x + f64::from(metrics.inline_min_coord),
                    origin_y + f64::from(metrics.content_block_min_coord),
                    origin_x + f64::from(metrics.inline_max_coord),
                    origin_y + f64::from(metrics.content_block_max_coord),
                );
                let rect = painted.transform.transform_rect_bbox(local);
                push_region(
                    &mut regions,
                    "text",
                    rect.x0,
                    rect.y0,
                    rect.x1,
                    rect.y1,
                    width,
                    height,
                );
            }
            continue;
        }
        let origin_x = (border_rect.x
            + f64::from(layout.border.left)
            + f64::from(layout.padding.left)
            + f64::from(text_layout.content_box_subpixel_offset.x))
            * scale_f;
        let origin_y = (border_rect.y
            + f64::from(layout.border.top)
            + f64::from(layout.padding.top)
            + f64::from(text_layout.content_box_subpixel_offset.y)
            + f64::from(text_layout.block_offset))
            * scale_f;
        for line in text_layout.layout.lines() {
            let metrics = line.metrics();
            push_region(
                &mut regions,
                "text",
                origin_x + f64::from(metrics.inline_min_coord),
                origin_y + f64::from(metrics.content_block_min_coord),
                origin_x + f64::from(metrics.inline_max_coord),
                origin_y + f64::from(metrics.content_block_max_coord),
                width,
                height,
            );
        }
    }
    regions
}

fn element_label(element: &blitz_dom::ElementData) -> String {
    let mut label = element.name.local.to_string();
    if let Some(id) = element.attr(local_name!("id")) {
        label.push('#');
        label.push_str(id);
    }
    if let Some(class) = element.attr(local_name!("class")) {
        for class in class.split_ascii_whitespace().take(2) {
            label.push('.');
            label.push_str(class);
        }
    }
    label
}

fn node_is_within_tree(
    document: &blitz_html::HtmlDocument,
    mut node: NodeId,
    ancestor: NodeId,
) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = document.tree()[node].parent else {
            return false;
        };
        node = parent;
    }
}

/// Whether an element plausibly paints pixels of its own (not merely children). This is a
/// paint-time filter for attribution, not a second ordering/clip walk: the paint walk's
/// recorded order and transformed geometry decide the overlap.
fn element_may_paint(node: &blitz_dom::Node) -> bool {
    let Some(element) = node.element_data() else {
        return false;
    };
    let tag = &element.name.local;
    if [
        local_name!("img"),
        local_name!("canvas"),
        local_name!("svg"),
        local_name!("input"),
        local_name!("textarea"),
        local_name!("select"),
        local_name!("video"),
        local_name!("iframe"),
    ]
    .contains(tag)
    {
        return true;
    }
    if node.flags.is_inline_root()
        && element
            .inline_layout_data
            .as_deref()
            .is_some_and(|text| !text.text.trim().is_empty())
    {
        return true;
    }
    let Some(styles) = node.primary_styles() else {
        return false;
    };
    let background = styles.get_background();
    if background.background_color != GenericColor::TRANSPARENT_BLACK {
        return true;
    }
    if background
        .background_image
        .0
        .iter()
        .any(|image| !matches!(image, style::values::computed::Image::None))
    {
        return true;
    }
    if !styles.get_effects().box_shadow.0.is_empty() {
        return true;
    }
    let border = styles.get_border();
    let widths = node.final_layout().border;
    if (widths.top > 0.0 && !border.border_top_style.none_or_hidden())
        || (widths.right > 0.0 && !border.border_right_style.none_or_hidden())
        || (widths.bottom > 0.0 && !border.border_bottom_style.none_or_hidden())
        || (widths.left > 0.0 && !border.border_left_style.none_or_hidden())
    {
        return true;
    }
    let outline = styles.get_outline();
    !outline.outline_style.none_or_hidden() && outline.outline_width.0.to_f32_px() > 0.0
}

#[derive(Clone, Copy)]
struct StyleContentPosition {
    line: u32,
    column: u32,
}

struct InlineStyleBlock {
    content: String,
    position: StyleContentPosition,
}

fn ascii_at(bytes: &[u8], offset: usize, text: &[u8]) -> bool {
    bytes
        .get(offset..offset.saturating_add(text.len()))
        .is_some_and(|slice| slice.eq_ignore_ascii_case(text))
}

fn is_tag_delimiter(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b'/' | b'>')
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in bytes.iter().copied().enumerate().skip(start) {
        if let Some(quoted) = quote {
            if byte == quoted {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some(index);
        }
    }
    None
}

fn find_style_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    while index + 7 < bytes.len() {
        if bytes[index] == b'<'
            && bytes.get(index + 1) == Some(&b'/')
            && ascii_at(bytes, index + 2, b"style")
            && is_tag_delimiter(bytes[index + 7])
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn normalize_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn html_line_column(html: &str, offset: usize) -> StyleContentPosition {
    let prefix = &html[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32 + 1;
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let column = html[line_start..offset]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum::<u32>()
        + 1;
    StyleContentPosition { line, column }
}

fn scan_inline_style_blocks(html: &str) -> Vec<InlineStyleBlock> {
    let bytes = html.as_bytes();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index + 6 < bytes.len() {
        if bytes[index] == b'<'
            && ascii_at(bytes, index + 1, b"style")
            && is_tag_delimiter(bytes[index + 6])
            && let Some(open_end) = find_tag_end(bytes, index + 6)
        {
            let content_start = open_end + 1;
            let content_end = find_style_end(bytes, content_start).unwrap_or(bytes.len());
            blocks.push(InlineStyleBlock {
                content: normalize_newlines(&html[content_start..content_end]),
                position: html_line_column(html, content_start),
            });
            index = content_end;
            continue;
        }
        index += 1;
    }
    blocks
}

/// Map each DOM `<style>` node to the start of its text in the HTML file. The
/// exact-text scan skips `<style>`-looking text in scripts and comments; the
/// positional fallback keeps malformed copies diagnostic rather than panicking.
fn inline_style_positions(
    html: &str,
    document: &blitz_html::HtmlDocument,
) -> HashMap<NodeId, StyleContentPosition> {
    let blocks = scan_inline_style_blocks(html);
    let mut positions = HashMap::new();
    let mut next_block = 0;
    for (node_id, node) in document.tree().iter() {
        let Some(element) = node.element_data() else {
            continue;
        };
        if element.name.local != local_name!("style") {
            continue;
        }
        let content = normalize_newlines(&node.text_content());
        let exact = (next_block..blocks.len()).find(|&index| blocks[index].content == content);
        let index = exact.or_else(|| (next_block < blocks.len()).then_some(next_block));
        if let Some(index) = index {
            positions.insert(node_id, blocks[index].position);
            next_block = index + 1;
        }
    }
    positions
}

#[derive(Clone, Copy)]
enum StaticNoteRule {
    Always,
    AccentColor,
    ContainIntrinsicSize,
    ContentVisibility,
    FontSynthesis,
    Resize,
    ScrollbarGutter,
    WillChange,
}

/// Properties whose absence cannot change the single static frame a copy renders.
/// This is deliberately an explicit allow-list, not a support heuristic: unlisted
/// properties remain errors. Contextual rules only return a note when they can
/// prove the static-frame effect is absent; otherwise they conservatively error.
const STATIC_FRAME_NOTES: &[(&str, StaticNoteRule)] = &[
    ("accent-color", StaticNoteRule::AccentColor), // Only form controls paint an accent color.
    ("animation", StaticNoteRule::Always), // Copies carry motion in frame variables, so CSS animations are inert.
    ("animation-delay", StaticNoteRule::Always), // Animation timing cannot alter one unanimated frame.
    ("animation-direction", StaticNoteRule::Always), // Animation direction cannot alter one unanimated frame.
    ("animation-duration", StaticNoteRule::Always), // Animation timing cannot alter one unanimated frame.
    ("animation-fill-mode", StaticNoteRule::Always), // Copies pin animated state explicitly instead of using fill mode.
    ("animation-iteration-count", StaticNoteRule::Always), // Repetition cannot alter one unanimated frame.
    ("animation-name", StaticNoteRule::Always), // Copies carry motion in frame variables, so keyframes are inert.
    ("animation-play-state", StaticNoteRule::Always), // Play state cannot alter one unanimated frame.
    ("animation-timing-function", StaticNoteRule::Always), // Easing cannot alter one unanimated frame.
    ("app-region", StaticNoteRule::Always), // Drag regions are window interaction chrome, not page paint.
    ("-webkit-app-region", StaticNoteRule::Always), // Drag regions are window interaction chrome, not page paint.
    (
        "contain-intrinsic-size",
        StaticNoteRule::ContainIntrinsicSize,
    ), // Only size-contained or skipped content can use it.
    ("content-visibility", StaticNoteRule::ContentVisibility), // Only values that skip or contain matched content can paint differently.
    ("cursor", StaticNoteRule::Always), // The cursor is input feedback outside the page raster.
    ("font-synthesis", StaticNoteRule::FontSynthesis), // Only the initial value is guaranteed not to change synthesis.
    ("overscroll-behavior", StaticNoteRule::Always), // Scroll chaining is interaction behavior, not paint.
    ("overscroll-behavior-block", StaticNoteRule::Always), // Scroll chaining is interaction behavior, not paint.
    ("overscroll-behavior-inline", StaticNoteRule::Always), // Scroll chaining is interaction behavior, not paint.
    ("overscroll-behavior-x", StaticNoteRule::Always), // Scroll chaining is interaction behavior, not paint.
    ("overscroll-behavior-y", StaticNoteRule::Always), // Scroll chaining is interaction behavior, not paint.
    ("pointer-events", StaticNoteRule::Always), // Hit testing does not change painted pixels.
    ("resize", StaticNoteRule::Resize), // `none` paints no grip; other values only on a resizable box.
    ("scroll-behavior", StaticNoteRule::Always), // Smooth versus instant scrolling is motion outside a still frame.
    ("scroll-padding", StaticNoteRule::Always), // Snap padding only affects scroll positioning, not fixed-frame paint.
    ("scroll-padding-block", StaticNoteRule::Always), // Snap padding only affects scroll positioning, not fixed-frame paint.
    ("scroll-padding-inline", StaticNoteRule::Always), // Snap padding only affects scroll positioning, not fixed-frame paint.
    ("scrollbar-gutter", StaticNoteRule::ScrollbarGutter), // `auto` is initial; `stable` reserves layout space and stays an error.
    ("touch-action", StaticNoteRule::Always), // Touch gesture routing is input behavior, not paint.
    ("transition", StaticNoteRule::Always), // Copies carry motion in frame variables, so CSS transitions are inert.
    ("transition-delay", StaticNoteRule::Always), // Transition timing cannot alter one unanimated frame.
    ("transition-duration", StaticNoteRule::Always), // Transition timing cannot alter one unanimated frame.
    ("transition-property", StaticNoteRule::Always), // Choosing transition properties cannot alter one unanimated frame.
    ("transition-timing-function", StaticNoteRule::Always), // Easing cannot alter one unanimated frame.
    ("user-select", StaticNoteRule::Always), // Selection behavior does not paint an unselected frame.
    ("-webkit-user-select", StaticNoteRule::Always), // Selection behavior does not paint an unselected frame.
    ("will-change", StaticNoteRule::WillChange), // Non-stacking hints are optimization-only; transform-like hints stay errors.
];

fn simple_class_selector(selector: Option<&str>) -> Option<&str> {
    let class = selector?.strip_prefix('.')?;
    (!class.is_empty()
        && class
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then_some(class)
}

fn simple_class_nodes(
    document: &blitz_html::HtmlDocument,
    selector: Option<&str>,
) -> Option<Vec<NodeId>> {
    let class = simple_class_selector(selector)?;
    let nodes = document
        .tree()
        .iter()
        .filter_map(|(node_id, node)| {
            let element = node.element_data()?;
            let matches = element
                .attr(local_name!("class"))
                .is_some_and(|classes| classes.split_ascii_whitespace().any(|c| c == class));
            matches.then_some(node_id)
        })
        .collect();
    Some(nodes)
}

fn simple_selector_matches_no_elements(
    document: &blitz_html::HtmlDocument,
    selector: Option<&str>,
) -> bool {
    simple_class_nodes(document, selector).is_some_and(|nodes| nodes.is_empty())
}

fn is_accent_control(element: &blitz_dom::ElementData) -> bool {
    let tag = &element.name.local;
    if *tag == local_name!("progress") || *tag == local_name!("select") {
        return true;
    }
    if *tag != local_name!("input") {
        return false;
    }
    element.attr(local_name!("type")).is_some_and(|kind| {
        kind.eq_ignore_ascii_case("checkbox")
            || kind.eq_ignore_ascii_case("radio")
            || kind.eq_ignore_ascii_case("range")
    })
}

fn subtree_has_accent_control(document: &blitz_html::HtmlDocument, root: NodeId) -> bool {
    let mut stack = vec![root];
    while let Some(node_id) = stack.pop() {
        let node = &document.tree()[node_id];
        if node.element_data().is_some_and(is_accent_control) {
            return true;
        }
        stack.extend(node.children.iter().copied());
    }
    false
}

fn accent_color_cannot_paint(document: &blitz_html::HtmlDocument, selector: Option<&str>) -> bool {
    let Some(nodes) = simple_class_nodes(document, selector) else {
        return false;
    };
    nodes
        .iter()
        .all(|node_id| !subtree_has_accent_control(document, *node_id))
}

fn resize_cannot_paint(
    document: &blitz_html::HtmlDocument,
    selector: Option<&str>,
    value: Option<&str>,
) -> bool {
    // Blitz paints no resize grip, so a dropped `resize: none` renders as Chromium does.
    if value.is_some_and(|value| value.trim().eq_ignore_ascii_case("none")) {
        return true;
    }
    let Some(nodes) = simple_class_nodes(document, selector) else {
        return false;
    };
    nodes.iter().all(|node_id| {
        let node = &document.tree()[*node_id];
        let Some(element) = node.element_data() else {
            return true;
        };
        if element.name.local == local_name!("textarea")
            || element.name.local == local_name!("iframe")
        {
            return false;
        }
        let Some(styles) = node.primary_styles() else {
            return false;
        };
        let box_style = styles.get_box();
        matches!(box_style.overflow_x, Overflow::Visible)
            && matches!(box_style.overflow_y, Overflow::Visible)
    })
}

fn font_synthesis_is_initial(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    if value.trim().eq_ignore_ascii_case("initial") {
        return true;
    }
    let mut weight = false;
    let mut style = false;
    let mut small_caps = false;
    let mut position = false;
    for token in value.split_whitespace() {
        if token.eq_ignore_ascii_case("weight") && !weight {
            weight = true;
        } else if token.eq_ignore_ascii_case("style") && !style {
            style = true;
        } else if token.eq_ignore_ascii_case("small-caps") && !small_caps {
            small_caps = true;
        } else if token.eq_ignore_ascii_case("position") && !position {
            position = true;
        } else {
            return false;
        }
    }
    weight && style && small_caps && position
}

fn static_frame_note(document: &blitz_html::HtmlDocument, error: &CssCheckError) -> bool {
    let Some(property) = error.property.as_deref() else {
        return false;
    };
    let Some((_, rule)) = STATIC_FRAME_NOTES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(property))
    else {
        return false;
    };
    let selector = error.selector.as_deref();
    let value = error.value.as_deref();
    match rule {
        StaticNoteRule::Always => true,
        StaticNoteRule::AccentColor => accent_color_cannot_paint(document, selector),
        StaticNoteRule::ContainIntrinsicSize => {
            simple_selector_matches_no_elements(document, selector)
        }
        StaticNoteRule::ContentVisibility => {
            if value.is_some_and(|value| value.trim().eq_ignore_ascii_case("visible")) {
                true
            } else if value.is_some_and(|value| {
                value.trim().eq_ignore_ascii_case("auto")
                    || value.trim().eq_ignore_ascii_case("hidden")
            }) {
                simple_selector_matches_no_elements(document, selector)
            } else {
                false
            }
        }
        StaticNoteRule::FontSynthesis => font_synthesis_is_initial(value),
        StaticNoteRule::Resize => resize_cannot_paint(document, selector, value),
        StaticNoteRule::ScrollbarGutter => value.is_some_and(|value| {
            value.trim().eq_ignore_ascii_case("auto")
                || value.trim().eq_ignore_ascii_case("initial")
        }),
        StaticNoteRule::WillChange => value.is_some_and(|value| {
            value.split(',').all(|part| {
                let part = part.trim();
                part.eq_ignore_ascii_case("auto")
                    || part.eq_ignore_ascii_case("scroll-position")
                    || part.eq_ignore_ascii_case("contents")
            })
        }),
    }
}

fn unsupported_error(
    document: &blitz_html::HtmlDocument,
    node_id: NodeId,
    property: &str,
    value: String,
    reason: &str,
) -> Option<CssCheckError> {
    let node = &document.tree()[node_id];
    let element = node.element_data()?;
    Some(CssCheckError {
        source: "computed".into(),
        line: 0,
        column: 0,
        selector: Some(element_label(element)),
        property: Some(property.into()),
        value: Some(value.clone()),
        declaration: format!("{property}: {value}"),
        reason: reason.into(),
        count: 1,
    })
}

/// Parsed properties that the renderer is known to ignore. Keep this list small and
/// shrink it as Blitz implements the feature; it is not a heuristic support matrix.
fn unsupported_computed_errors(document: &blitz_html::HtmlDocument) -> Vec<CssCheckError> {
    let mut out = Vec::new();
    for (node_id, node) in document.tree().iter() {
        if node.element_data().is_none() {
            continue;
        }
        let Some(styles) = node.primary_styles() else {
            continue;
        };
        let box_style = styles.get_box();
        if box_style.offset_path != style::values::computed::OffsetPath::none()
            && let Some(error) = unsupported_error(
                document,
                node_id,
                "offset-path",
                box_style.offset_path.to_css_string(),
                "unsupported property in Blitz",
            )
        {
            out.push(error);
        }
        // Taffy applies size containment, explicit or implied by `container-type`, only in
        // block and flex layout.
        let size_containment = Contain::SIZE | Contain::INLINE_SIZE | Contain::BLOCK_SIZE;
        let contained_by = if box_style.contain.intersects(size_containment) {
            Some(("contain", box_style.contain.to_css_string()))
        } else if box_style.container_type.is_size_container_type() {
            Some(("container-type", box_style.container_type.to_css_string()))
        } else {
            None
        };
        let display = box_style.display;
        let laid_out_with_containment = display.is_none()
            || matches!(
                display.inside(),
                DisplayInside::Flow | DisplayInside::FlowRoot | DisplayInside::Flex
            );
        if let Some((property, value)) = contained_by
            && !laid_out_with_containment
            && let Some(error) = unsupported_error(
                document,
                node_id,
                property,
                value,
                "size containment is unsupported outside block and flex layout",
            )
        {
            out.push(error);
        }
    }
    out
}

fn dedupe_css_errors(errors: Vec<CssCheckError>) -> Vec<CssCheckError> {
    let mut out: Vec<CssCheckError> = Vec::new();
    let mut positions = HashMap::<_, usize>::new();
    for error in errors {
        // Location is diagnostic, not identity: frozen app captures often repeat the same
        // generated stylesheet in several `<style>` elements, where the same declaration
        // appears at different stylesheet-relative offsets but is one finding for a human.
        let key = (
            error.source.clone(),
            error.selector.clone(),
            error.property.clone(),
            error.value.clone(),
            error.declaration.clone(),
            error.reason.clone(),
        );
        if let Some(index) = positions.get(&key).copied() {
            out[index].count += error.count;
            if (error.line, error.column) < (out[index].line, out[index].column) {
                out[index].line = error.line;
                out[index].column = error.column;
            }
        } else {
            positions.insert(key, out.len());
            out.push(error);
        }
    }
    out
}

fn dedupe_warnings(warnings: Vec<OverpaintWarning>) -> Vec<OverpaintWarning> {
    let mut out: Vec<OverpaintWarning> = Vec::new();
    let mut positions = HashMap::<_, usize>::new();
    for warning in warnings {
        let key = (
            warning.anchor.clone(),
            warning.element.clone(),
            warning.overlap_px,
        );
        if let Some(index) = positions.get(&key).copied() {
            out[index].count += 1;
        } else {
            positions.insert(key, out.len());
            out.push(warning);
        }
    }
    out
}

fn anchor_boxes_from_painted(
    document: &blitz_html::HtmlDocument,
    discovered: Vec<(NodeId, String)>,
    painted: &[PaintedNode],
    scale: f32,
    width: u32,
    height: u32,
) -> BTreeMap<String, ([f64; 4], [f64; 4])> {
    discovered
        .into_iter()
        .map(|(node_id, name)| {
            let boxen = painted.iter().find(|p| p.node == node_id).map_or_else(
                || fallback_geometry(document, node_id, scale, width, height),
                |p| (unrounded_border_box(document, node_id, p, scale), rect_array(p.clip)),
            );
            (name, boxen)
        })
        .collect()
}

/// An anchor's border box from its unrounded layout, in device px.
///
/// Layout snaps every box to whole device px down the tree (`round(abs + location) -
/// round(abs)` in device px), as a browser snaps box edges at paint. An anchor stands for
/// where the app has the element: the film's targets are the app's own
/// `getBoundingClientRect`, which keeps sub-pixel layout, and a sprite sheet places recorded
/// frames against the box. At scale 2, an element laid out at y 24.72 paints from device y 49
/// (CSS 24.5); its anchor box starts at 49.44. The probe's transform maps the snapped box at
/// the local origin, so the unrounded box is that box moved by what snapping took off the
/// absolute position.
fn unrounded_border_box(
    document: &blitz_html::HtmlDocument,
    node_id: NodeId,
    painted: &PaintedNode,
    scale: f32,
) -> [f64; 4] {
    let tree = document.tree();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut current = Some(node_id);
    while let Some(id) = current {
        let location = tree[id].unrounded_layout().location;
        x += location.x;
        y += location.y;
        current = tree[id].layout_parent.get();
    }
    let size = tree[node_id].unrounded_layout().size;
    let s = f64::from(scale);
    let snap = |v: f32| (v * scale).round() / scale;
    let (dx, dy) = (f64::from(x - snap(x)), f64::from(y - snap(y)));
    let local = Rect::new(
        dx * s,
        dy * s,
        (dx + f64::from(size.width)) * s,
        (dy + f64::from(size.height)) * s,
    );
    rect_array(painted.transform.transform_rect_bbox(local))
}

/// Paint the full-color frame of an already laid-out document, measuring anchors with
/// the same paint walk. Boxes are device px.
pub(crate) fn render_document_color(
    document: &mut blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
    layout_ms: u128,
) -> (Raster, BTreeMap<String, ([f64; 4], [f64; 4])>) {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let discovered = discover_anchors(document);
    let probe_nodes: Vec<NodeId> = discovered.iter().map(|(id, _)| *id).collect();
    let (mut raster, painted) = paint_layer(
        document,
        scale,
        pw,
        ph,
        PaintFilter::All,
        &probe_nodes,
        true,
        None,
    );
    raster.layout_ms = layout_ms;
    let boxes = anchor_boxes_from_painted(document, discovered, &painted, scale, pw, ph);
    (raster, boxes)
}

/// Record the commands `render_document_color` would rasterize, measuring anchors with
/// the same walk. Equal recordings of one document rasterize to the same pixels, so a
/// player can skip a repaint whose recording matches the one it last rasterized.
pub(crate) fn record_document_color(
    document: &mut blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
) -> (anyrender::Scene, BTreeMap<String, ([f64; 4], [f64; 4])>) {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let discovered = discover_anchors(document);
    let probe_nodes: Vec<NodeId> = discovered.iter().map(|(id, _)| *id).collect();
    let mut scene = anyrender::Scene::new();
    // The same white ground `paint_layer` lays under a full-color frame.
    scene.fill(
        Fill::NonZero,
        Default::default(),
        blitz_dom::util::Color::WHITE,
        Default::default(),
        &Rect::new(0.0, 0.0, pw as f64, ph as f64),
        AntiAliasing::Enabled,
    );
    let painted = paint_scene_filtered(
        &mut scene,
        document.as_mut(),
        scale as f64,
        pw,
        ph,
        0,
        0,
        PaintFilter::All,
        &probe_nodes,
    );
    let boxes = anchor_boxes_from_painted(document, discovered, &painted, scale, pw, ph);
    (scene, boxes)
}

/// Measure each anchor with the same transformed paint geometry `boxes.json` uses.
/// The document must already be resolved. Boxes are device px.
pub(crate) fn measure_anchor_boxes(
    document: &mut blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
) -> BTreeMap<String, ([f64; 4], [f64; 4])> {
    render_document_color(document, width, height, scale, 0).1
}

pub(crate) struct PaintedCopy {
    pub(crate) copy: CopyRender,
    painted: Vec<PaintedNode>,
    anchor_nodes: Vec<NodeId>,
}

/// The copy split for a renderer that raises `names` off the window: the frame without
/// those anchors' subtrees, and each one alone, premultiplied, at full frame size. A
/// raised anchor nested in another raised one is only in its own layer.
pub(crate) fn render_document_lifted(
    document: &mut blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
    names: &[String],
) -> Result<(Raster, Vec<(NodeId, Raster)>), String> {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let anchors = discover_anchors(document);
    let nodes = names
        .iter()
        .map(|name| {
            anchors
                .iter()
                .find(|(_, anchor)| anchor == name)
                .map(|(node, _)| *node)
                .ok_or_else(|| format!("the copy has no data-anchor {name:?} to lift"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let except = PaintFilter::Except(nodes.clone());
    let window = paint_layer(document, scale, pw, ph, except, &[], true, None).0;
    let layers = nodes
        .iter()
        .map(|&node| {
            let others = nodes.iter().copied().filter(|other| *other != node).collect();
            let filter = PaintFilter::Only { anchor: node, others };
            let (layer, _) =
                paint_layer(document, scale, pw, ph, filter, &[], false, Some(&window));
            (node, layer)
        })
        .collect();
    Ok((window, layers))
}

/// Render all layers of an already loaded and laid-out copy. `width`/`height` are CSS px;
/// outputs are device px.
pub(crate) fn render_document_copy(
    document: &mut blitz_html::HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
    layout_ms: u128,
) -> PaintedCopy {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let discovered = discover_anchors(document);
    let anchor_nodes: Vec<NodeId> = discovered.iter().map(|(id, _)| *id).collect();
    let mut probe_nodes = region_probe_nodes(document);
    for node in &anchor_nodes {
        if !probe_nodes.contains(node) {
            probe_nodes.push(*node);
        }
    }
    for (node_id, node) in document.tree().iter() {
        if node.element_data().is_some() && !probe_nodes.contains(&node_id) {
            probe_nodes.push(node_id);
        }
    }

    let (color, painted) = paint_layer(
        document,
        scale,
        pw,
        ph,
        PaintFilter::All,
        &probe_nodes,
        true,
        None,
    );

    // `painted` is in paint order. Anchors that were entirely culled keep discovery order at the end.
    let mut ordered_nodes = Vec::new();
    for painted_node in &painted {
        if anchor_nodes.contains(&painted_node.node) && !ordered_nodes.contains(&painted_node.node)
        {
            ordered_nodes.push(painted_node.node);
        }
    }
    for node in &anchor_nodes {
        if !ordered_nodes.contains(node) {
            ordered_nodes.push(*node);
        }
    }
    if ordered_nodes.len() > u16::MAX as usize {
        panic!(
            "at most {} anchors can be represented in the id layer",
            u16::MAX
        );
    }

    let base = paint_layer(
        document,
        scale,
        pw,
        ph,
        PaintFilter::Except(anchor_nodes.clone()),
        &[],
        true,
        None,
    )
    .0;

    let probe_by_node = |node_id| painted.iter().find(|p| p.node == node_id).copied();
    let mut anchors = Vec::new();
    for (index, node_id) in ordered_nodes.iter().enumerate() {
        let anchor_id = index as u16 + 1;
        let others: Vec<NodeId> = anchor_nodes
            .iter()
            .copied()
            .filter(|node| node != node_id)
            .collect();
        let raster = paint_layer(
            document,
            scale,
            pw,
            ph,
            PaintFilter::Only {
                anchor: *node_id,
                others,
            },
            &[],
            false,
            Some(&base),
        )
        .0;
        let name = discovered
            .iter()
            .find(|(id, _)| id == node_id)
            .map(|(_, name)| name.clone())
            .expect("anchor name");
        let (border_box, clip) = probe_by_node(*node_id).map_or_else(
            || fallback_geometry(document, *node_id, scale, pw, ph),
            |p| (unrounded_border_box(document, *node_id, &p, scale), rect_array(p.clip)),
        );
        anchors.push(AnchorLayer {
            name,
            id: anchor_id,
            node: *node_id,
            raster,
            border_box,
            clip,
        });
    }

    let pixel_count = (pw * ph) as usize;
    let mut ids = vec![0u16; pixel_count];
    for anchor in &anchors {
        for (i, pixel) in anchor.raster.rgba.as_chunks::<4>().0.iter().enumerate() {
            if pixel[3] != 0 {
                ids[i] = anchor.id;
            }
        }
    }

    let text_only = PaintFilter::TextOnly;
    let text_raster = paint_layer(document, scale, pw, ph, text_only, &[], false, None).0;
    let text: Vec<u8> = text_raster
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect();
    let regions = collect_regions(document, &painted, scale, pw, ph);

    let copy = CopyRender {
        color,
        base,
        anchors,
        ids: Arc::new(ids),
        text: Arc::new(text),
        regions,
        width: pw,
        height: ph,
        layout_ms,
    };
    PaintedCopy {
        copy,
        painted,
        anchor_nodes,
    }
}

/// Render all layers of one copy. `width`/`height` are CSS px; outputs are device px.
fn render_inner(input: &Path, width: u32, height: u32, scale: f32) -> RenderedCopy {
    let loaded = load_document(input, width, height, scale);
    let asset_log = loaded.assets;
    let html = loaded.html;
    let layout_ms = loaded.layout_ms;
    let mut document = loaded.document;
    let PaintedCopy {
        copy,
        painted,
        anchor_nodes,
    } = render_document_copy(&mut document, width, height, scale, layout_ms);
    let assets = asset_log.files();

    let mut anchored = HashSet::new();
    let mut painting = HashSet::new();
    let mut labels = HashMap::new();
    for (node_id, node) in document.tree().iter() {
        let Some(element) = node.element_data() else {
            continue;
        };
        labels.insert(node_id, element_label(element));
        if anchor_nodes
            .iter()
            .any(|anchor| node_is_within_tree(&document, node_id, *anchor))
        {
            anchored.insert(node_id);
        }
        if element_may_paint(node) {
            painting.insert(node_id);
        }
    }
    let css_errors = document.css_parse_errors();
    let ignored_errors = unsupported_computed_errors(&document);
    let style_positions = inline_style_positions(&html, &document);

    RenderedCopy {
        copy,
        assets,
        document,
        check_paint: CheckPaintData {
            painted,
            anchored,
            painting,
            labels,
        },
        css_errors,
        ignored_errors,
        style_positions,
    }
}

pub fn render(input: &Path, width: u32, height: u32, scale: f32) -> CopyRender {
    render_inner(input, width, height, scale).copy
}

pub(crate) fn render_with_assets(
    input: &Path,
    width: u32,
    height: u32,
    scale: f32,
) -> (CopyRender, Vec<PathBuf>) {
    let rendered = render_inner(input, width, height, scale);
    (rendered.copy, rendered.assets)
}

fn style_source_node(source: &str) -> Option<NodeId> {
    let id = source.strip_prefix("<style:")?.strip_suffix('>')?;
    id.parse::<u64>().ok().map(NodeId::from_u64)
}

fn css_check_error(
    error: &CssParseError,
    style_positions: &HashMap<NodeId, StyleContentPosition>,
) -> CssCheckError {
    let reason = match error.kind {
        CssErrorKind::UnsupportedProperty => "unsupported property",
        CssErrorKind::InvalidValue => "invalid value",
        CssErrorKind::UnsupportedSelector => "unsupported selector",
        CssErrorKind::UnsupportedRule => "unsupported rule",
        CssErrorKind::InvalidRule => "invalid rule",
        CssErrorKind::UnsupportedDescriptor => "unsupported descriptor",
    };
    let mut out = CssCheckError {
        source: error.source.clone(),
        line: error.line,
        column: error.column,
        selector: error.selector.clone(),
        property: error.property.clone(),
        value: error.value.clone(),
        declaration: error.declaration.clone(),
        reason: reason.into(),
        count: 1,
    };
    if let Some(node_id) = style_source_node(&out.source) {
        out.source = "<style>".into();
        if let Some(position) = style_positions.get(&node_id)
            && out.line != 0
        {
            let stylesheet_line = out.line - 1;
            out.line = position.line + stylesheet_line;
            if stylesheet_line == 0 {
                out.column = position.column + out.column.saturating_sub(1);
            }
        }
    }
    out
}

fn compose_over(mut dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = src[3] as u16;
    for c in 0..3 {
        dst[c] = (src[c] as u16 + (dst[c] as u16 * (255 - sa) + 127) / 255).min(255) as u8;
    }
    dst[3] = (sa + (dst[3] as u16 * (255 - sa) + 127) / 255).min(255) as u8;
    dst
}

fn composed_pixels(copy: &CopyRender) -> Vec<[u8; 4]> {
    let mut out: Vec<[u8; 4]> = copy.base.rgba.as_chunks::<4>().0.to_vec();
    for layer in &copy.anchors {
        for (dst, src) in out.iter_mut().zip(layer.raster.rgba.as_chunks::<4>().0) {
            if src[3] != 0 {
                *dst = compose_over(*dst, *src);
            }
        }
    }
    out
}

fn visibly_different(a: [u8; 4], b: [u8; 4]) -> bool {
    // Layer compositing is byte arithmetic and differs from the direct raster by a few
    // units at antialiased edges even when the partition is correct. Eight is well above
    // that noise and far below a real cover by ordinary UI paint.
    a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 8)
}

fn rect_contains_pixel(rect: Rect, x: u32, y: u32) -> bool {
    let x = x as f64 + 0.5;
    let y = y as f64 + 0.5;
    x >= rect.x0 && x < rect.x1 && y >= rect.y0 && y < rect.y1
}

fn overpaint_warnings(copy: &CopyRender, data: &CheckPaintData) -> Vec<OverpaintWarning> {
    let composed = composed_pixels(copy);
    let width = copy.width;
    let mut warnings = Vec::new();
    for anchor in &copy.anchors {
        let Some(anchor_pos) = data
            .painted
            .iter()
            .position(|painted| painted.node == anchor.node)
        else {
            continue;
        };
        let mismatching: Vec<usize> = anchor
            .raster
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter_map(|(index, anchor_pixel)| {
                if anchor_pixel[3] != 0
                    && visibly_different(composed[index], copy.color.rgba.as_chunks::<4>().0[index])
                {
                    Some(index)
                } else {
                    None
                }
            })
            .collect();
        if mismatching.is_empty() {
            continue;
        }

        // Attribute each mismatching anchor pixel to the first later-painted element that
        // covers it, walking backwards through the paint walk's order. Then report the
        // element responsible for the largest part of the covered area. This keeps a small
        // absolutely-positioned child from hiding the fact that its parent's background
        // covers the rest of the anchor.
        let mut unattributed = mismatching;
        let mut attributed: Vec<(NodeId, usize)> = Vec::new();
        for candidate in data.painted.iter().skip(anchor_pos + 1).rev() {
            if data.anchored.contains(&candidate.node) || !data.painting.contains(&candidate.node) {
                continue;
            }
            let mut overlap = 0usize;
            unattributed.retain(|index| {
                let x = (*index as u32) % width;
                let y = (*index as u32) / width;
                if rect_contains_pixel(candidate.paint_box, x, y) {
                    overlap += 1;
                    false
                } else {
                    true
                }
            });
            if overlap != 0 {
                attributed.push((candidate.node, overlap));
            }
            if unattributed.is_empty() {
                break;
            }
        }
        if let Some((node, overlap)) = attributed.iter().max_by_key(|(_, overlap)| *overlap) {
            let element = data
                .labels
                .get(node)
                .cloned()
                .unwrap_or_else(|| "element".into());
            warnings.push(OverpaintWarning {
                anchor: anchor.name.clone(),
                element,
                overlap_px: *overlap as u32,
                count: 1,
            });
        }
    }
    warnings
}

/// Check one copy for CSS the renderer drops and for anchors later base paint covers.
pub fn check(input: &Path, width: u32, height: u32, scale: f32) -> CheckReport {
    let RenderedCopy {
        copy,
        assets: _,
        document,
        check_paint,
        css_errors,
        ignored_errors,
        style_positions,
    } = render_inner(input, width, height, scale);
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    for error in css_errors
        .iter()
        .map(|error| css_check_error(error, &style_positions))
        .chain(ignored_errors)
    {
        if static_frame_note(&document, &error) {
            notes.push(error);
        } else {
            errors.push(error);
        }
    }
    CheckReport {
        errors: dedupe_css_errors(errors),
        warnings: dedupe_warnings(overpaint_warnings(&copy, &check_paint)),
        notes: dedupe_css_errors(notes),
    }
}

fn count_suffix(count: u32) -> String {
    if count > 1 {
        format!(" ×{count}")
    } else {
        String::new()
    }
}

fn css_finding_line(severity: &str, error: &CssCheckError) -> String {
    let location = if error.line == 0 {
        error.source.clone()
    } else {
        format!("{}:{}:{}", error.source, error.line, error.column)
    };
    let declaration = if let (Some(property), Some(value)) = (&error.property, &error.value) {
        format!("{property}: {value}")
    } else {
        error.declaration.clone()
    };
    let context = error
        .selector
        .as_ref()
        .map_or(declaration.clone(), |selector| {
            format!("{selector} {{ {declaration} }}")
        });
    format!(
        "{severity} {location} {context} dropped: {}{}",
        error.reason,
        count_suffix(error.count)
    )
}

fn warning_line(warning: &OverpaintWarning) -> String {
    format!(
        "warn anchor {:?} painted over by {} ({} px){}",
        warning.anchor,
        warning.element,
        warning.overlap_px,
        count_suffix(warning.count)
    )
}

fn plural(count: u32, one: &str, many: &str) -> String {
    format!("{} {}", count, if count == 1 { one } else { many })
}

pub fn check_text(report: &CheckReport) -> String {
    let mut out = String::new();
    for error in &report.errors {
        out.push_str(&css_finding_line("error", error));
        out.push('\n');
    }
    for warning in &report.warnings {
        out.push_str(&warning_line(warning));
        out.push('\n');
    }
    for note in &report.notes {
        out.push_str(&css_finding_line("note", note));
        out.push('\n');
    }
    out.push_str(&format!(
        "copy check: {}, {}, {}\n",
        plural(report.error_count(), "error", "errors"),
        plural(report.warning_count(), "warning", "warnings"),
        plural(report.note_count(), "note", "notes")
    ));
    out
}

fn push_json_field(fields: &mut Vec<String>, name: &str, value: impl AsRef<str>) {
    fields.push(format!(
        "{}:{}",
        json_string(name),
        json_string(value.as_ref())
    ));
}

fn check_error_json(error: &CssCheckError) -> String {
    let mut fields = Vec::new();
    push_json_field(&mut fields, "source", &error.source);
    fields.push(format!(
        "\"line\":{},\"column\":{}",
        error.line, error.column
    ));
    if let Some(selector) = &error.selector {
        push_json_field(&mut fields, "selector", selector);
    }
    if let Some(property) = &error.property {
        push_json_field(&mut fields, "property", property);
    }
    if let Some(value) = &error.value {
        push_json_field(&mut fields, "value", value);
    }
    push_json_field(&mut fields, "declaration", &error.declaration);
    push_json_field(&mut fields, "reason", &error.reason);
    fields.push(format!("\"count\":{}", error.count));
    format!("{{{}}}", fields.join(","))
}

pub fn check_json(report: &CheckReport) -> String {
    let errors = report
        .errors
        .iter()
        .map(check_error_json)
        .collect::<Vec<_>>()
        .join(",");
    let warnings = report
        .warnings
        .iter()
        .map(|warning| {
            format!(
                "{{\"anchor\":{},\"element\":{},\"overlapPx\":{},\"count\":{}}}",
                json_string(&warning.anchor),
                json_string(&warning.element),
                warning.overlap_px,
                warning.count
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let notes = report
        .notes
        .iter()
        .map(check_error_json)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"errors\":[{}],\"warnings\":[{}],\"notes\":[{}],\"summary\":{{\"errors\":{},\"warnings\":{},\"notes\":{}}}}}",
        errors,
        warnings,
        notes,
        report.error_count(),
        report.warning_count(),
        report.note_count()
    )
}

fn run_check(args: &[String]) {
    let mut json = false;
    let mut positional = Vec::new();
    for arg in args {
        if arg == "--json" {
            json = true;
        } else {
            positional.push(arg.as_str());
        }
    }
    if positional.len() != 1 && positional.len() != 4 {
        eprintln!("usage: studio copy check <in.html> [width height scale] [--json]");
        std::process::exit(2);
    }
    let report = check(
        Path::new(positional[0]),
        positional
            .get(1)
            .map_or(1440, |v| v.parse().expect("width")),
        positional
            .get(2)
            .map_or(900, |v| v.parse().expect("height")),
        positional.get(3).map_or(1.0, |v| v.parse().expect("scale")),
    );
    if json {
        println!("{}", check_json(&report));
    } else {
        print!("{}", check_text(&report));
    }
    if report.error_count() != 0 {
        std::process::exit(1);
    }
}

fn write_png_data(
    out: &Path,
    width: u32,
    height: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
) {
    let file = BufWriter::new(File::create(out).expect("create png"));
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(data).expect("png data");
    writer.finish().expect("png finish");
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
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
    out.push('"');
    out
}

fn number(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v:.3}")
    }
}

fn rect_json(rect: [f64; 4]) -> String {
    format!(
        "[{},{},{},{}]",
        number(rect[0]),
        number(rect[1]),
        number(rect[2]),
        number(rect[3])
    )
}

pub fn boxes_json(copy: &CopyRender) -> String {
    let anchors = copy
        .anchors
        .iter()
        .map(|anchor| {
            format!(
                "    {}:{{\"id\":{},\"borderBox\":{},\"clip\":{}}}",
                json_string(&anchor.name),
                anchor.id,
                rect_json(anchor.border_box),
                rect_json(anchor.clip)
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let regions = copy
        .regions
        .iter()
        .map(|(kind, x0, y0, x1, y1)| format!("  [{},{x0},{y0},{x1},{y1}]", json_string(kind)))
        .collect::<Vec<_>>()
        .join(",\n");
    format!(
        "{{\n  \"width\":{},\n  \"height\":{},\n  \"anchors\":{{\n{}\n  }},\n  \"regions\":[\n{}\n  ]\n}}\n",
        copy.width, copy.height, anchors, regions
    )
}

pub fn write_copy(copy: &CopyRender, out: &Path) {
    create_dir_all(out.join("anchor")).expect("create output");
    write_png(&copy.color, &out.join("color.png"));
    write_png(&copy.base, &out.join("base.png"));
    for anchor in &copy.anchors {
        write_png(
            &anchor.raster,
            &out.join("anchor").join(format!("{}.png", anchor.name)),
        );
    }

    let id_bytes: Vec<u8> = copy.ids.iter().flat_map(|id| id.to_be_bytes()).collect();
    write_png_data(
        &out.join("id.png"),
        copy.width,
        copy.height,
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        &id_bytes,
    );
    write_png_data(
        &out.join("text.png"),
        copy.width,
        copy.height,
        png::ColorType::Grayscale,
        png::BitDepth::Eight,
        copy.text.as_slice(),
    );
    std::fs::write(out.join("boxes.json"), boxes_json(copy)).expect("write boxes.json");
}

pub fn run(args: &[String]) {
    if args.first().map(String::as_str) == Some("check") {
        run_check(&args[1..]);
        return;
    }
    if args.iter().any(|arg| arg == "--frames") {
        crate::sequence::run(args);
        return;
    }
    if args.len() != 5 && args.len() != 9 {
        eprintln!(
            "usage: studio copy <in.html> <out-dir> <width> <height> <scale> [--film <film.json> --at <t>]\n       {}",
            crate::sequence::USAGE
        );
        std::process::exit(2);
    }
    let start = Instant::now();
    let input = Path::new(&args[0]);
    let width = args[2].parse().expect("width");
    let height = args[3].parse().expect("height");
    let scale = args[4].parse().expect("scale");
    let copy = if args.len() == 5 {
        render(input, width, height, scale)
    } else {
        if args[5] != "--film" || args[7] != "--at" {
            eprintln!(
                "usage: studio copy <in.html> <out-dir> <width> <height> <scale> [--film <film.json> --at <t>]"
            );
            std::process::exit(2);
        }
        let film_text = std::fs::read_to_string(&args[6]).expect("read film");
        let film = film::Film::from_json(&film_text).expect("load film");
        let at = args[8].parse().expect("film time");
        let mut player = crate::play::CopyPlayer::load(input, width, height, scale);
        let anchors = player.anchors();
        let params = film
            .resolve_params(&std::collections::BTreeMap::new())
            .expect("film params");
        let frame = film::state_at(&film, at, &params, &anchors).expect("film frame");
        let script = film::script_at(&film, at, &params, &anchors).expect("film script");
        player.frame_layers(&frame, &script)
    };
    write_copy(&copy, Path::new(&args[1]));
    println!(
        "{{\"layoutMs\":{},\"totalMs\":{},\"width\":{},\"height\":{},\"anchors\":{}}}",
        copy.layout_ms,
        start.elapsed().as_millis(),
        copy.width,
        copy.height,
        copy.anchors.len()
    );
}
