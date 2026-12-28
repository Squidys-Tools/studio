//! Film-script playback on one loaded copy.
//!
//! Copies have no scripts, so this player declares the state the film reached at one
//! time in the DOM and lets ordinary copy CSS do the rest. It mutates the same
//! document for every frame and only repaints when that applied state changed.

use blitz_dom::{local_name, ns, qual_name, LocalName, NodeId, QualName, ScrollBehavior};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::copy::{
    measure_anchor_boxes, record_document_color, render_document_color, render_document_copy,
    render_document_lifted, CopyRender,
};
use crate::raster::{AssetLog, Raster, load_document};

/// Length of the visual press after a click fires: a visible pressed beat, not a
/// physical input model.
pub const PRESS_SECONDS: f64 = 0.12;

/// Cumulative timing and repaint counters for one copy player.
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyProfile {
    pub frames: u64,
    pub applies: u64,
    pub paints: u64,
    /// Repaints whose recorded commands matched the last rasterized paint, so they reused
    /// its raster instead of rasterizing.
    pub reused: u64,
    pub apply: Duration,
    pub layout: Duration,
    pub paint: Duration,
}

fn qname(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn css_num(v: f64) -> String {
    let mut s = format!("{v:.5}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

/// Custom properties the copy reads with `var(--name)`, from its HTML and its local
/// stylesheets. Time vars change every frame, so the player sets (and hashes) only the
/// ones a copy reads; otherwise no frame after the first could reuse a raster.
fn read_vars(input: &Path, html: &str) -> BTreeSet<String> {
    let mut sources = vec![html.to_string()];
    for part in html.split("href=").skip(1) {
        let quote = part.chars().next();
        let Some(q @ ('"' | '\'')) = quote else { continue };
        let Some(href) = part[1..].split(q).next() else { continue };
        if href.ends_with(".css") && !href.contains("://") {
            let path = input.parent().unwrap_or(Path::new(".")).join(href);
            if let Ok(css) = std::fs::read_to_string(path) {
                sources.push(css);
            }
        }
    }
    let mut out = BTreeSet::new();
    for source in &sources {
        for part in source.split("var(").skip(1) {
            let name: String = part
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if name.starts_with("--") {
                out.insert(name);
            }
        }
    }
    out
}

fn since_var(id: &str) -> String {
    format!("--since-{id}")
}

fn applied_hash(frame: &film::Frame, script: &film::ScriptState, reads: &BTreeSet<String>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if reads.contains("--t") {
        frame.get("twinTime").to_bits().hash(&mut h);
    }
    for (id, at) in &script.fired_actions {
        id.hash(&mut h);
        if reads.contains(&since_var(id)) {
            (frame.t - at).to_bits().hash(&mut h);
        }
    }
    for (target, text) in &script.typed {
        target.hash(&mut h);
        text.hash(&mut h);
    }
    for (target, scroll) in &script.scroll {
        target.hash(&mut h);
        scroll.to_bits().hash(&mut h);
    }
    if let Some(click) = active_click(script, frame.t) {
        click.target.hash(&mut h);
        click.at.to_bits().hash(&mut h);
    }
    script.route.hash(&mut h);
    h.finish()
}

fn active_click<'a>(script: &'a film::ScriptState, t: f64) -> Option<&'a film::ClickState> {
    script
        .clicks
        .iter()
        .rev()
        .find(|click| t >= click.at && t < click.at + PRESS_SECONDS)
}

fn scan_anchor(document: &blitz_html::HtmlDocument, name: &str) -> Option<NodeId> {
    document.tree().iter().find_map(|(id, node)| {
        (node.attr(LocalName::from("data-anchor")) == Some(name)).then_some(id)
    })
}

fn copy_anchor_boxes(copy: &CopyRender) -> BTreeMap<String, ([f64; 4], [f64; 4])> {
    copy.anchors
        .iter()
        .map(|anchor| (anchor.name.clone(), (anchor.border_box, anchor.clip)))
        .collect()
}

struct TypedBaseline {
    input: bool,
    original: String,
}

struct SpriteFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

struct SpriteSheet {
    anchor: String,
    node: NodeId,
    frames: Vec<SpriteFrame>,
    fps: f64,
    /// Sheet cell per timeline frame; without one, timeline frame n is cell n.
    map: Option<Vec<usize>>,
    /// Cell box relative to the anchor's border box, in CSS px (x, y, width, height).
    /// Without one, a cell covers the border box exactly.
    bounds: Option<[f64; 4]>,
    /// Whether the copy shows the anchor in its current state; see `sprite_shown`.
    shown: bool,
}

/// Decodes `data-sprite-map`: comma-separated sheet cells, one per timeline frame, where
/// `c*n` repeats cell c n times and `a-b` counts from a to b inclusive in either direction.
fn decode_sprite_map(value: &str) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for part in value.split(',').map(str::trim) {
        let int = |v: &str| v.trim().parse::<usize>().map_err(|_| format!("bad map entry {part:?}"));
        if let Some((cell, count)) = part.split_once('*') {
            let (cell, count) = (int(cell)?, int(count)?);
            if count == 0 {
                return Err(format!("map entry {part:?} repeats zero times"));
            }
            out.extend(std::iter::repeat_n(cell, count));
        } else if let Some((a, b)) = part.split_once('-') {
            let (a, b) = (int(a)?, int(b)?);
            if a <= b {
                out.extend(a..=b);
            } else {
                out.extend((b..=a).rev());
            }
        } else {
            out.push(int(part)?);
        }
    }
    if out.is_empty() {
        return Err("empty map".into());
    }
    Ok(out)
}

/// Whether the copy currently shows a sprite anchor: neither it nor an ancestor is
/// `display: none` or fully transparent, and its parent is visible (playback hides the
/// anchor itself). A sprite plays only while shown; its own frames carry any fade.
fn sprite_shown(document: &blitz_html::HtmlDocument, node: NodeId) -> bool {
    use style::properties::generated::longhands::visibility::computed_value::T as Visibility;
    let tree = document.tree();
    let Some(parent) = tree[node].parent else { return false };
    match tree[parent].primary_styles() {
        Some(styles) if styles.get_inherited_box().visibility == Visibility::Visible => {}
        _ => return false,
    }
    let mut at = Some(node);
    while let Some(id) = at {
        let Some(styles) = tree[id].primary_styles() else { return false };
        if styles.get_box().display.is_none() || styles.get_effects().opacity <= 0.0 {
            return false;
        }
        at = tree[id].parent;
    }
    true
}

fn premultiply(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        px[0] = ((u32::from(px[0]) * a + 127) / 255) as u8;
        px[1] = ((u32::from(px[1]) * a + 127) / 255) as u8;
        px[2] = ((u32::from(px[2]) * a + 127) / 255) as u8;
    }
}

/// Declarative per-anchor sprite sheets ("Animated elements" in docs/copy-format.md).
/// Playback swaps the cell by twin time and composites it over the cached copy paint, so an
/// animated element never dirties the DOM paint.
fn load_sprite_sheets(input: &Path, document: &blitz_html::HtmlDocument, assets: &AssetLog) -> Vec<SpriteSheet> {
    let mut out = Vec::new();
    for (node, data) in document.tree().iter() {
        let Some(sheet_path) = data.attr(LocalName::from("data-sprite-sheet")) else { continue };
        let anchor = data
            .attr(LocalName::from("data-anchor"))
            .unwrap_or_else(|| panic!("sprite sheet node {node:?} needs data-anchor"))
            .to_string();
        let num = |name: &str| {
            data.attr(LocalName::from(name))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or_else(|| panic!("sprite sheet {anchor:?} needs numeric {name}"))
        };
        let (cols, rows) = (num("data-sprite-cols"), num("data-sprite-rows"));
        let fps = data
            .attr(LocalName::from("data-sprite-fps"))
            .map(|v| {
                v.parse::<f64>()
                    .ok()
                    .filter(|fps| *fps > 0.0)
                    .unwrap_or_else(|| panic!("sprite sheet {anchor:?} has a bad data-sprite-fps {v:?}"))
            })
            .unwrap_or(24.0);
        let map = data.attr(LocalName::from("data-sprite-map")).map(|value| {
            decode_sprite_map(value).unwrap_or_else(|e| panic!("sprite sheet {anchor:?} data-sprite-map: {e}"))
        });
        let bounds = data.attr(LocalName::from("data-sprite-bounds")).map(|value| {
            let v = value
                .split_whitespace()
                .map(|n| n.parse::<f64>().ok().filter(|n| n.is_finite()))
                .collect::<Option<Vec<_>>>()
                .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0)
                .unwrap_or_else(|| {
                    panic!("sprite sheet {anchor:?} data-sprite-bounds wants x y width height, got {value:?}")
                });
            [v[0], v[1], v[2], v[3]]
        });
        let path = input.parent().unwrap_or(Path::new(".")).join(sheet_path);
        assets.insert(std::path::absolute(&path).unwrap_or_else(|_| path.clone()));
        let image = image::open(&path)
            .unwrap_or_else(|e| panic!("read sprite sheet {}: {e}", path.display()))
            .to_rgba8();
        let cell_w = image.width() / cols;
        let cell_h = image.height() / rows;
        assert!(cell_w > 0 && cell_h > 0 && cell_w * cols == image.width() && cell_h * rows == image.height(),
            "sprite sheet {} does not divide evenly into {cols}x{rows}", path.display());
        let mut frames = Vec::new();
        for index in 0..cols * rows {
            let x0 = (index % cols) * cell_w;
            let y0 = (index / cols) * cell_h;
            let mut rgba = vec![0u8; (cell_w * cell_h * 4) as usize];
            for y in 0..cell_h {
                let src = (((y0 + y) * image.width() + x0) * 4) as usize;
                let dst = ((y * cell_w) * 4) as usize;
                let len = (cell_w * 4) as usize;
                rgba[dst..dst + len].copy_from_slice(&image.as_raw()[src..src + len]);
            }
            premultiply(&mut rgba);
            frames.push(SpriteFrame { width: cell_w, height: cell_h, rgba });
        }
        if let Some(map) = &map {
            assert!(
                map.iter().all(|&index| index < frames.len()),
                "sprite sheet {anchor:?} map references a frame outside the sheet"
            );
        }
        out.push(SpriteSheet { anchor, node, frames, fps, map, bounds, shown: false });
    }
    out
}

fn pointer_sprite(scale: f32) -> SpriteFrame {
    let width = (22.0 * scale).ceil().max(1.0) as u32;
    let height = (32.0 * scale).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).expect("pointer pixmap");
    let s = scale;
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(4.5 * s, 1.5 * s);
    path.line_to(4.5 * s, 27.5 * s);
    path.line_to(10.0 * s, 22.5 * s);
    path.line_to(13.8 * s, 31.0 * s);
    path.line_to(17.3 * s, 29.2 * s);
    path.line_to(13.5 * s, 21.0 * s);
    path.line_to(21.0 * s, 20.5 * s);
    path.close();
    let path = path.finish().expect("pointer path");
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    let stroke = tiny_skia::Stroke {
        width: 2.0 * s,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, tiny_skia::Transform::identity(), None);
    paint.set_color_rgba8(0, 0, 0, 255);
    pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
    SpriteFrame { width, height, rgba: pixmap.data().to_vec() }
}

fn sample_sprite(frame: &SpriteFrame, x: f64, y: f64) -> [u16; 4] {
    let get = |x: i32, y: i32| -> [u16; 4] {
        if x < 0 || y < 0 || x >= frame.width as i32 || y >= frame.height as i32 {
            return [0; 4];
        }
        let i = ((y as u32 * frame.width + x as u32) * 4) as usize;
        let px = &frame.rgba[i..i + 4];
        [px[0] as u16, px[1] as u16, px[2] as u16, px[3] as u16]
    };
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let a = get(x0, y0);
    let b = get(x0 + 1, y0);
    let c = get(x0, y0 + 1);
    let d = get(x0 + 1, y0 + 1);
    let mut out = [0u16; 4];
    for ch in 0..4 {
        let top = a[ch] as f64 * (1.0 - fx) + b[ch] as f64 * fx;
        let bottom = c[ch] as f64 * (1.0 - fx) + d[ch] as f64 * fx;
        out[ch] = (top * (1.0 - fy) + bottom * fy).round() as u16;
    }
    out
}

/// Source-over composite one premultiplied sprite at a fractional device-pixel position.
/// Only device pixels inside `clip` (x0, y0, x1, y1, rounded to whole pixels) are touched.
fn composite_sprite(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    frame: &SpriteFrame,
    [x, y, width, height]: [f64; 4],
    clip: [f64; 4],
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let x0 = x.floor().max(clip[0].round()).max(0.0) as u32;
    let y0 = y.floor().max(clip[1].round()).max(0.0) as u32;
    let x1 = (x + width).ceil().min(clip[2].round()).min(dw as f64).max(0.0) as u32;
    let y1 = (y + height).ceil().min(clip[3].round()).min(dh as f64).max(0.0) as u32;
    for dy in y0..y1 {
        for dx in x0..x1 {
            let sx = ((dx as f64 + 0.5 - x) * frame.width as f64 / width) - 0.5;
            let sy = ((dy as f64 + 0.5 - y) * frame.height as f64 / height) - 0.5;
            if sx < -0.5 || sy < -0.5 || sx > frame.width as f64 - 0.5 || sy > frame.height as f64 - 0.5 {
                continue;
            }
            let src = sample_sprite(frame, sx, sy);
            let sa = src[3] as u32;
            if sa == 0 { continue; }
            let i = ((dy * dw + dx) * 4) as usize;
            let inv = 255 - sa;
            for ch in 0..4 {
                let s = src[ch] as u32;
                let d = dst[i + ch] as u32;
                dst[i + ch] = ((s * 255 + d * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// One anchor raised off the window.
pub struct LiftedLayer {
    /// Premultiplied, at full copy size; transparent outside the anchor.
    pub raster: Raster,
    /// The anchor's border box in device px.
    pub border_box: [f64; 4],
}

/// A frame split into what stays on the window and what is raised off it.
pub struct LiftedFrame {
    pub window: Raster,
    /// In the order the names were asked for.
    pub layers: Vec<LiftedLayer>,
}

type LiftedPaint = (Vec<String>, Raster, Vec<(NodeId, Raster)>);

/// Plays film script state on one already parsed copy.
///
/// `frame()` intentionally returns only the composited copy raster; the film renderer
/// can wrap it as its twin source. `frame_layers()` is the expensive inspection path
/// used by `studio copy` and tests that need anchor/id/text layers.
pub struct CopyPlayer {
    document: blitz_html::HtmlDocument,
    assets: Arc<AssetLog>,
    width: u32,
    height: u32,
    scale: f32,
    layout_ms: u128,
    root: NodeId,
    anchors: film::Anchors,
    anchor_boxes_device: BTreeMap<String, ([f64; 4], [f64; 4])>,
    pointer: SpriteFrame,
    sprites: Vec<SpriteSheet>,
    composite_key: Option<u64>,
    composite_cache: Option<Raster>,
    last_pointer: Option<[f64; 2]>,
    last_pointer_input: bool,
    applied_key: Option<u64>,
    color_cache: Option<Raster>,
    /// The recorded commands of the last rasterized color paint and its raster.
    painted: Option<(anyrender::Scene, Raster)>,
    layers_cache: Option<CopyRender>,
    lifted_cache: Option<LiftedPaint>,
    pub color_renders: usize,
    pub layer_renders: usize,
    pub profile: CopyProfile,
    class_baselines: HashMap<NodeId, String>,
    applied_classes: HashMap<NodeId, BTreeSet<String>>,
    since_vars: BTreeSet<String>,
    /// Custom properties the copy reads; see `read_vars`.
    reads: BTreeSet<String>,
    route: Option<String>,
    typed: HashMap<String, (NodeId, TypedBaseline)>,
    typed_values: HashMap<String, String>,
    caret_nodes: HashMap<String, NodeId>,
    scroll_nodes: HashMap<String, NodeId>,
}

impl CopyPlayer {
    pub fn load(input: &Path, width: u32, height: u32, scale: f32) -> Self {
        let loaded = load_document(input, width, height, scale);
        let assets = loaded.assets.clone();
        let reads = read_vars(input, &loaded.html);
        let mut document = loaded.document;
        let root = document.root_element().id;
        let mut sprites = load_sprite_sheets(input, &document, &assets);
        if !sprites.is_empty() {
            // The anchor stays laid out (and probed) but paints nothing of its own; its
            // children still paint unless they inherit the hidden visibility.
            let mut mutator = document.mutate();
            for sprite in &sprites {
                mutator.set_style_property(sprite.node, "visibility", "hidden");
            }
        }
        let pointer = pointer_sprite(scale);
        document.resolve(0.0);
        let boxes = measure_anchor_boxes(&mut document, width, height, scale);
        for sprite in &mut sprites {
            sprite.shown = sprite_shown(&document, sprite.node);
        }
        let anchors = film::Anchors {
            boxes: boxes.clone()
                .into_iter()
                .map(|(name, (border, _clip))| (name, border.map(|v| v / f64::from(scale))))
                .collect(),
            lenient: false,
        };
        Self {
            document,
            assets,
            width,
            height,
            scale,
            layout_ms: loaded.layout_ms,
            root,
            anchor_boxes_device: boxes,
            pointer,
            sprites,
            composite_key: None,
            composite_cache: None,
            last_pointer: None,
            last_pointer_input: false,
            anchors,
            applied_key: None,
            color_cache: None,
            painted: None,
            layers_cache: None,
            lifted_cache: None,
            color_renders: 0,
            layer_renders: 0,
            profile: CopyProfile::default(),
            class_baselines: HashMap::new(),
            applied_classes: HashMap::new(),
            since_vars: BTreeSet::new(),
            reads,
            route: None,
            typed: HashMap::new(),
            typed_values: HashMap::new(),
            caret_nodes: HashMap::new(),
            scroll_nodes: HashMap::new(),
        }
    }

    /// Every local file this document has fetched so far, including files playback
    /// caused it to fetch after the first load.
    pub(crate) fn asset_files(&self) -> Vec<PathBuf> {
        self.assets.files()
    }

    /// Copy-relative anchor boxes in CSS px. `@name` reads and pointer targeting use
    /// the same boxes, so selector and anchor targeting agree.
    pub fn anchors(&self) -> film::Anchors {
        self.anchors.clone()
    }

    /// Render the composited copy raster for one film frame.
    pub fn frame(&mut self, frame: &film::Frame, script: &film::ScriptState) -> Raster {
        self.profile.frames += 1;
        let key = applied_hash(frame, script, &self.reads);
        self.ensure_applied(key, frame, script);
        if self.color_cache.is_none() {
            let paint_start = Instant::now();
            // Film-time vars keep changing after the CSS they drive has settled. Recording
            // is cheap next to rasterizing, and equal commands give equal pixels.
            let (scene, boxes) = record_document_color(&mut self.document, self.width, self.height, self.scale);
            let raster = match &self.painted {
                Some((last, raster)) if *last == scene => {
                    self.profile.reused += 1;
                    raster.clone()
                }
                _ => {
                    let (raster, _) = render_document_color(
                        &mut self.document,
                        self.width,
                        self.height,
                        self.scale,
                        self.layout_ms,
                    );
                    self.profile.paints += 1;
                    self.color_renders += 1;
                    self.painted = Some((scene, raster.clone()));
                    raster
                }
            };
            self.profile.paint += paint_start.elapsed();
            self.update_anchor_boxes(boxes);
            self.color_cache = Some(raster);
        }
        let base = self.color_cache.as_ref().unwrap().clone();
        self.compose_overlays(frame, script, base)
    }

    /// Render one film frame with the anchors `names` split off the window. Sprites go with
    /// the layer that holds their element, and the pointer with the layer it is over, so
    /// stacking every layer back on the window gives [`Self::frame`].
    pub fn frame_lifted(
        &mut self,
        frame: &film::Frame,
        script: &film::ScriptState,
        names: &[String],
    ) -> Result<LiftedFrame, String> {
        // Applies the state and refreshes anchor boxes and sprite visibility.
        self.frame(frame, script);
        if self.lifted_cache.as_ref().is_none_or(|(cached, ..)| cached != names) {
            let paint_start = Instant::now();
            let (window, layers) =
                render_document_lifted(&mut self.document, self.width, self.height, self.scale, names)?;
            self.profile.paint += paint_start.elapsed();
            self.lifted_cache = Some((names.to_vec(), window, layers));
        }
        let (_, window, layers) = self.lifted_cache.as_ref().unwrap();
        let (width, height) = (window.width, window.height);
        let boxes: Vec<[f64; 4]> = names
            .iter()
            .map(|name| self.anchor_boxes_device.get(name).map_or([0.0; 4], |(border, _)| *border))
            .collect();
        let mut base = window.rgba.as_ref().clone();
        let mut lifted: Vec<Vec<u8>> = layers.iter().map(|(_, raster)| raster.rgba.as_ref().clone()).collect();
        let twin_time = frame.get("twinTime");
        for sprite in self.sprites.iter().filter(|sprite| sprite.shown) {
            let Some((rect, clip)) = self.sprite_placement(sprite) else { continue };
            let cell = &sprite.frames[Self::sprite_cell(sprite, twin_time)];
            let home = layers.iter().position(|(node, _)| self.is_within(sprite.node, *node));
            let target = match home {
                Some(i) => &mut lifted[i],
                None => &mut base,
            };
            composite_sprite(target, width, height, cell, rect, clip);
        }
        if let Some(pointer) = script.pointer {
            let scale = f64::from(self.scale);
            let [x, y] = [pointer[0] * scale, pointer[1] * scale];
            let over = boxes.iter().rposition(|b| x >= b[0] && x < b[2] && y >= b[1] && y < b[3]);
            let target = match over {
                Some(i) => &mut lifted[i],
                None => &mut base,
            };
            composite_sprite(
                target,
                width,
                height,
                &self.pointer,
                [x, y, f64::from(self.pointer.width), f64::from(self.pointer.height)],
                [0.0, 0.0, f64::from(width), f64::from(height)],
            );
        }
        let raster = |rgba| Raster { rgba: Arc::new(rgba), width, height, layout_ms: 0 };
        Ok(LiftedFrame {
            window: raster(base),
            layers: lifted
                .into_iter()
                .zip(boxes)
                .map(|(rgba, border_box)| LiftedLayer { raster: raster(rgba), border_box })
                .collect(),
        })
    }

    fn is_within(&self, mut node: NodeId, ancestor: NodeId) -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            match self.document.get_node(node).and_then(|n| n.parent) {
                Some(parent) => node = parent,
                None => return false,
            }
        }
    }

    /// Render the full copy layer set for one film frame.
    pub fn frame_layers(&mut self, frame: &film::Frame, script: &film::ScriptState) -> CopyRender {
        self.profile.frames += 1;
        let key = applied_hash(frame, script, &self.reads);
        self.ensure_applied(key, frame, script);
        if self.layers_cache.is_none() {
            let paint_start = Instant::now();
            let painted = render_document_copy(
                &mut self.document,
                self.width,
                self.height,
                self.scale,
                self.layout_ms,
            );
            self.profile.paint += paint_start.elapsed();
            self.profile.paints += 1;
            let copy = painted.copy;
            self.update_anchor_boxes(copy_anchor_boxes(&copy));
            self.color_cache = Some(copy.color.clone());
            self.layers_cache = Some(copy);
            self.layer_renders += 1;
        }
        let mut out = self.layers_cache.as_ref().unwrap().clone();
        out.color = self.compose_overlays(frame, script, out.color);
        out
    }

    fn update_anchor_boxes(&mut self, boxes: BTreeMap<String, ([f64; 4], [f64; 4])>) {
        // Boxes change only on a repaint, after styles resolved for the applied state, which
        // is also all that sprite visibility depends on.
        for sprite in &mut self.sprites {
            sprite.shown = sprite_shown(&self.document, sprite.node);
        }
        self.anchor_boxes_device = boxes.clone();
        self.anchors = film::Anchors {
            boxes: boxes
                .into_iter()
                .map(|(name, (border, _clip))| (name, border.map(|v| v / f64::from(self.scale))))
                .collect(),
            lenient: false,
        };
    }

    /// DOM state used by integration tests to verify that film playback reached the copy.
    #[doc(hidden)]
    pub fn debug_state(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let root_node = &self.document.tree()[self.root];
        out.insert(
            "root-class".into(),
            root_node.attr(LocalName::from("class")).unwrap_or("").to_string(),
        );
        if let Some(route) = root_node.attr(LocalName::from("data-route")) {
            out.insert("route".into(), route.to_string());
        }
        for (target, value) in &self.typed_values {
            out.insert(format!("typed:{target}"), value.clone());
        }
        for (_id, node) in self.document.tree().iter() {
            if let Some(anchor) = node.attr(LocalName::from("data-anchor")) {
                out.insert(
                    format!("anchor-class:{anchor}"),
                    node.attr(LocalName::from("class")).unwrap_or("").to_string(),
                );
            }
        }
        out
    }

    /// Sheet cell for a twin time: timeline frame floor(t * fps), through the map, held at
    /// the last frame once the timeline ends.
    fn sprite_cell(sheet: &SpriteSheet, twin_time: f64) -> usize {
        // The epsilon keeps t = n / fps on frame n despite float rounding.
        let index = (twin_time * sheet.fps + 1e-6).floor().max(0.0) as usize;
        match &sheet.map {
            Some(map) => map[index.min(map.len() - 1)],
            None => index.min(sheet.frames.len() - 1),
        }
    }

    /// Device-pixel placement (x, y, width, height) and clip of one sheet's cell.
    fn sprite_placement(&self, sheet: &SpriteSheet) -> Option<([f64; 4], [f64; 4])> {
        let (border, clip) = self.anchor_boxes_device.get(&sheet.anchor).copied()?;
        let s = f64::from(self.scale);
        let rect = match sheet.bounds {
            Some([x, y, w, h]) => [border[0] + x * s, border[1] + y * s, w * s, h * s],
            None => [border[0], border[1], border[2] - border[0], border[3] - border[1]],
        };
        Some((rect, clip))
    }

    /// The sheet cell playback shows for an anchor at a twin time in the current applied
    /// state, or None while the copy hides the anchor. Read after `frame`.
    #[doc(hidden)]
    pub fn debug_sprite_cell(&self, anchor: &str, twin_time: f64) -> Option<usize> {
        let sheet = self.sprites.iter().find(|sheet| sheet.anchor == anchor)?;
        sheet.shown.then(|| Self::sprite_cell(sheet, twin_time))
    }

    /// Timeline frames an anchor's sheet covers before it holds its last cell, and its fps.
    #[doc(hidden)]
    pub fn debug_sprite_timeline(&self, anchor: &str) -> Option<(usize, f64)> {
        let sheet = self.sprites.iter().find(|sheet| sheet.anchor == anchor)?;
        Some((sheet.map.as_ref().map_or(sheet.frames.len(), Vec::len), sheet.fps))
    }

    fn overlay_key(&self, frame: &film::Frame, script: &film::ScriptState, base: &Raster) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        Arc::as_ptr(&base.rgba).hash(&mut h);
        if let Some(pointer) = script.pointer {
            pointer[0].to_bits().hash(&mut h);
            pointer[1].to_bits().hash(&mut h);
        }
        let twin_time = frame.get("twinTime");
        for sprite in &self.sprites {
            sprite.anchor.hash(&mut h);
            sprite.shown.hash(&mut h);
            if !sprite.shown {
                continue;
            }
            Self::sprite_cell(sprite, twin_time).hash(&mut h);
            if let Some((rect, clip)) = self.sprite_placement(sprite) {
                for v in rect.iter().chain(&clip) {
                    v.to_bits().hash(&mut h);
                }
            }
        }
        h.finish()
    }

    /// Composite copy-owned animated sprites and the film pointer over the cached copy paint.
    /// These pixels change at pointer/frame rate; the DOM paint below them does not.
    fn compose_overlays(&mut self, frame: &film::Frame, script: &film::ScriptState, base: Raster) -> Raster {
        if script.pointer.is_none() && self.sprites.is_empty() {
            return base;
        }
        let key = self.overlay_key(frame, script, &base);
        if self.composite_key == Some(key)
            && let Some(cached) = &self.composite_cache
        {
            return cached.clone();
        }
        let mut rgba = base.rgba.as_ref().clone();
        let twin_time = frame.get("twinTime");
        for sprite in self.sprites.iter().filter(|sprite| sprite.shown) {
            let Some((rect, clip)) = self.sprite_placement(sprite) else { continue };
            let cell = &sprite.frames[Self::sprite_cell(sprite, twin_time)];
            composite_sprite(&mut rgba, base.width, base.height, cell, rect, clip);
        }
        // Like the twin's arrow, the sprite's top-left corner sits at the pointer, so the
        // visible tip is 4.5, 1.5 px inside it.
        if let Some(pointer) = script.pointer {
            let scale = f64::from(self.scale);
            composite_sprite(
                &mut rgba,
                base.width,
                base.height,
                &self.pointer,
                [
                    pointer[0] * scale,
                    pointer[1] * scale,
                    f64::from(self.pointer.width),
                    f64::from(self.pointer.height),
                ],
                [0.0, 0.0, f64::from(base.width), f64::from(base.height)],
            );
        }
        let out = Raster { rgba: Arc::new(rgba), width: base.width, height: base.height, layout_ms: base.layout_ms };
        self.composite_key = Some(key);
        self.composite_cache = Some(out.clone());
        out
    }

    fn target_node(&mut self, target: &str) -> NodeId {
        let found = if let Some(anchor) = target.strip_prefix('@') {
            scan_anchor(&self.document, anchor)
        } else {
            self.document
                .query_selector(target)
                .unwrap_or_else(|err| panic!("invalid film target selector {target:?}: {err:?}"))
        };
        found.unwrap_or_else(|| panic!("film target {target:?} is not in the copy"))
    }

    fn ensure_applied(&mut self, key: u64, frame: &film::Frame, script: &film::ScriptState) {
        let state_changed = self.applied_key != Some(key);
        let pointer_changed = self.last_pointer != script.pointer
            || self.last_pointer_input != script.pointer_input;
        if !state_changed && !pointer_changed {
            return;
        }
        let mut repaint = false;
        if state_changed {
            let apply_start = Instant::now();
            self.apply_state(frame, script);
            self.profile.apply += apply_start.elapsed();
            self.profile.applies += 1;
            self.applied_key = Some(key);
            repaint = true;
        }
        if state_changed || pointer_changed {
            repaint |= self.apply_interaction(frame, script);
            self.last_pointer = script.pointer;
            self.last_pointer_input = script.pointer_input;
        }
        if repaint {
            self.color_cache = None;
            self.layers_cache = None;
            self.lifted_cache = None;
        }
    }

    fn resolve_document(&mut self) {
        let layout_start = Instant::now();
        self.document.resolve(0.0);
        self.profile.layout += layout_start.elapsed();
    }

    fn apply_state(&mut self, frame: &film::Frame, script: &film::ScriptState) {
        let twin_time = frame.get("twinTime");
        self.sync_root(twin_time, frame.t, script);
        self.sync_typed(script);
        self.resolve_document();
        self.sync_scroll(script);
    }

    /// Hit-test the pointer and press target, then sync hover/active classes. Returns
    /// whether any class actually changed; moving inside one element repaints nothing.
    fn apply_interaction(&mut self, frame: &film::Frame, script: &film::ScriptState) -> bool {
        let active = active_click(script, frame.t).cloned();
        let hit_chain = if script.pointer_input {
            script.pointer.map(|pointer| {
                self.document
                    .elements_from_point(pointer[0] as f32, pointer[1] as f32)
            })
        } else {
            None
        };
        let active_chain = active.as_ref().map(|click| {
            let target = self.target_node(&click.target);
            let Some(rect) = self.document.get_client_bounding_rect(target) else {
                return Vec::new();
            };
            let x = (rect.x + rect.width / 2.0) as f32;
            let y = (rect.y + rect.height / 2.0) as f32;
            self.document.elements_from_point(x, y)
        });
        let changed = self.sync_classes(script, hit_chain.as_deref(), active_chain.as_deref());
        if changed {
            self.resolve_document();
        }
        changed
    }

    fn sync_root(&mut self, twin_time: f64, frame_t: f64, script: &film::ScriptState) {
        let root = self.root;
        let current: BTreeMap<String, String> = script
            .fired_actions
            .iter()
            .map(|(id, at)| (since_var(id), css_num((frame_t - at).max(0.0))))
            .filter(|(name, _)| self.reads.contains(name))
            .collect();
        let old: Vec<String> = self
            .since_vars
            .iter()
            .filter(|name| !current.contains_key(*name))
            .cloned()
            .collect();
        let route = script.route.clone();
        let route_changed = route != self.route;
        let mut mutator = self.document.mutate();
        if self.reads.contains("--t") {
            mutator.set_style_property(root, "--t", &css_num(twin_time));
        }
        for (name, value) in current {
            mutator.set_style_property(root, &name, &value);
        }
        for name in old {
            mutator.remove_style_property(root, &name);
        }
        if route_changed {
            if let Some(route) = route.clone() {
                mutator.set_attribute(root, qname("data-route"), &route);
            } else {
                mutator.clear_attribute(root, qname("data-route"));
            }
        }
        drop(mutator);
        self.since_vars = script
            .fired_actions
            .keys()
            .map(|id| since_var(id))
            .filter(|name| self.reads.contains(name))
            .collect();
        self.route = route;
    }

    fn inner_html(document: &blitz_html::HtmlDocument, node_id: NodeId) -> String {
        document.tree()[node_id]
            .children
            .iter()
            .map(|child| document.tree()[*child].outer_html())
            .collect()
    }

    fn typed_node(&mut self, target: &str) -> (NodeId, bool, String) {
        if let Some((node, baseline)) = self.typed.get(target) {
            return (*node, baseline.input, baseline.original.clone());
        }
        let node = self.target_node(target);
        let element = self.document.tree()[node].element_data();
        // Layout only constructs an input editor after the control becomes visible. A
        // copy may legitimately hide its typed target until a click, so input-ness has
        // to come from the markup rather than from whether that editor exists yet.
        let input = element.is_some_and(|el| {
            el.name.local == local_name!("textarea")
                || (el.name.local == local_name!("input")
                    && matches!(
                        el.attr(local_name!("type")),
                        None | Some("text" | "password" | "email" | "number" | "search" | "tel" | "url")
                    ))
        });
        let original = if input {
            element
                .and_then(|el| el.text_input_data())
                .map(|data| data.editor.text().to_string())
                .or_else(|| element.and_then(|el| el.attr(local_name!("value"))).map(str::to_string))
                .unwrap_or_default()
        } else {
            Self::inner_html(&self.document, node)
        };
        self.typed.insert(
            target.to_string(),
            (
                node,
                TypedBaseline {
                    input,
                    original: original.clone(),
                },
            ),
        );
        (node, input, original)
    }

    fn sync_typed(&mut self, script: &film::ScriptState) {
        let desired: BTreeMap<String, String> = script.typed.clone();
        let mut targets: BTreeSet<String> = self.typed.keys().cloned().collect();
        targets.extend(desired.keys().cloned());
        self.caret_nodes.clear();
        for target in targets {
            let (node, input, original) = self.typed_node(&target);
            if let Some(prefix) = desired.get(&target) {
                if self.typed_values.get(&target) != Some(prefix) {
                    let mut mutator = self.document.mutate();
                    if input {
                        mutator.set_attribute(node, qual_name!("value"), prefix);
                    } else {
                        mutator.set_inner_html(node, "");
                        let text = mutator.create_text_node(prefix);
                        mutator.append_children(node, &[text]);
                    }
                    mutator.set_style_property(
                        node,
                        "--caret",
                        &prefix.chars().count().to_string(),
                    );
                    self.typed_values.insert(target.clone(), prefix.clone());
                }
                self.caret_nodes.insert(target.clone(), node);
            } else {
                if self.typed_values.remove(&target).is_some() {
                    let mut mutator = self.document.mutate();
                    if input {
                        mutator.set_attribute(node, qual_name!("value"), &original);
                    } else {
                        mutator.set_inner_html(node, &original);
                    }
                    mutator.remove_style_property(node, "--caret");
                }
                self.typed.remove(&target);
            }
        }
    }

    fn sync_scroll(&mut self, script: &film::ScriptState) {
        let mut targets: BTreeSet<String> = self.scroll_nodes.keys().cloned().collect();
        targets.extend(script.scroll.keys().cloned());
        for target in targets {
            let node = match self.scroll_nodes.get(&target).copied() {
                Some(node) => node,
                None => {
                    let node = self.target_node(&target);
                    self.scroll_nodes.insert(target.clone(), node);
                    node
                }
            };
            let offset_y = script.scroll.get(&target).copied().unwrap_or(0.0);
            self.document
                .scroll_to(node, 0.0, offset_y, ScrollBehavior::Instant);
        }
    }

    fn baseline_class(&mut self, node: NodeId) -> String {
        if let Some(class) = self.class_baselines.get(&node) {
            return class.clone();
        }
        let class = self.document.tree()[node]
            .attr(LocalName::from("class"))
            .unwrap_or("")
            .to_string();
        self.class_baselines.insert(node, class.clone());
        class
    }

    fn sync_classes(
        &mut self,
        script: &film::ScriptState,
        hit_chain: Option<&[NodeId]>,
        active_chain: Option<&[NodeId]>,
    ) -> bool {
        let mut desired: HashMap<NodeId, BTreeSet<String>> = HashMap::new();
        let did: BTreeSet<String> = script
            .fired_actions
            .keys()
            .map(|id| format!("did-{id}"))
            .collect();
        if !did.is_empty() {
            desired.insert(self.root, did);
        }
        for (_, node) in self.caret_nodes.iter() {
            desired
                .entry(*node)
                .or_default()
                .insert("is-focused".into());
        }
        if let Some(hit_chain) = hit_chain {
            for hit in hit_chain {
                desired.entry(*hit).or_default().insert("is-hover".into());
            }
        }
        if let Some(active_chain) = active_chain {
            for hit in active_chain {
                desired.entry(*hit).or_default().insert("is-active".into());
            }
        }

        let mut nodes: BTreeSet<NodeId> = self.applied_classes.keys().copied().collect();
        nodes.extend(desired.keys().copied());
        let mut updates = Vec::new();
        for node in nodes {
            let baseline = self.baseline_class(node);
            let dynamic = desired.get(&node).cloned().unwrap_or_default();
            let mut tokens: Vec<String> = baseline
                .split_ascii_whitespace()
                .map(str::to_string)
                .collect();
            for class in dynamic.iter() {
                if !tokens.iter().any(|token| token == class) {
                    tokens.push(class.clone());
                }
            }
            let class_attr = tokens.join(" ");
            let unchanged = self.document.tree()[node]
                .attr(LocalName::from("class"))
                .unwrap_or("")
                == class_attr;
            updates.push((node, class_attr, dynamic, unchanged));
        }
        {
            let mut mutator = self.document.mutate();
            for (node, class_attr, _, unchanged) in &updates {
                if *unchanged {
                    continue;
                }
                if class_attr.is_empty() {
                    mutator.clear_attribute(*node, qual_name!("class"));
                } else {
                    mutator.set_attribute(*node, qual_name!("class"), class_attr);
                }
            }
        }
        let changed = updates.iter().any(|(_, _, _, unchanged)| !unchanged);
        self.applied_classes = updates
            .into_iter()
            .filter_map(|(node, _, dynamic, _)| (!dynamic.is_empty()).then_some((node, dynamic)))
            .collect();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::decode_sprite_map;

    #[test]
    fn sprite_maps_decode_runs() {
        assert_eq!(decode_sprite_map("0-3,7*3,2,9-7").unwrap(), [0, 1, 2, 3, 7, 7, 7, 2, 9, 8, 7]);
        assert_eq!(decode_sprite_map(" 4 , 5 ").unwrap(), [4, 5]);
        assert!(decode_sprite_map("").is_err());
        assert!(decode_sprite_map("1,x").is_err());
        assert!(decode_sprite_map("3*0").is_err());
    }
}
