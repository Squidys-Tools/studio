//! `studio copy <in.html> <out-dir> <width> <height> <scale>`: renders a copy's layer set.

use anyrender::{AntiAliasing, PaintScene as _, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{LocalName, NodeId, local_name};
use blitz_paint::{PaintFilter, PaintedNode, paint_scene_filtered};
use peniko::Fill;
use peniko::kurbo::Rect;
use std::collections::HashSet;
use std::fs::{File, create_dir_all};
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use crate::raster::{Raster, load_document, write_png};

pub struct AnchorLayer {
    pub name: String,
    pub id: u16,
    pub raster: Raster,
    pub border_box: [f64; 4],
    pub clip: [f64; 4],
}

pub struct CopyRender {
    pub color: Raster,
    pub base: Raster,
    pub anchors: Vec<AnchorLayer>,
    /// One anchor id per pixel, in row-major order. Zero means base.
    pub ids: Vec<u16>,
    /// One byte of glyph coverage per pixel, in row-major order.
    pub text: Vec<u8>,
    /// `[kind, x0, y0, x1, y1]` rows in device px, for `twin diff`.
    pub regions: Vec<(String, u32, u32, u32, u32)>,
    pub width: u32,
    pub height: u32,
    pub layout_ms: u128,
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
) -> (Raster, Vec<PaintedNode>) {
    let mut painted = Vec::new();
    let rgba = render_to_buffer::<VelloCpuImageRenderer, _>(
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
        width,
        height,
    );
    (
        Raster {
            rgba,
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

/// Render all layers of one copy. `width`/`height` are CSS px; outputs are device px.
pub fn render(input: &Path, width: u32, height: u32, scale: f32) -> CopyRender {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let loaded = load_document(input, width, height, scale);
    let mut document = loaded.document;
    let discovered = discover_anchors(&document);
    let anchor_nodes: Vec<NodeId> = discovered.iter().map(|(id, _)| *id).collect();
    let mut probe_nodes = region_probe_nodes(&document);
    for node in &anchor_nodes {
        if !probe_nodes.contains(node) {
            probe_nodes.push(*node);
        }
    }

    let (color, painted) = paint_layer(
        &mut document,
        scale,
        pw,
        ph,
        PaintFilter::All,
        &probe_nodes,
        true,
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
        &mut document,
        scale,
        pw,
        ph,
        PaintFilter::Except(anchor_nodes.clone()),
        &[],
        true,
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
            &mut document,
            scale,
            pw,
            ph,
            PaintFilter::Only {
                anchor: *node_id,
                others,
            },
            &[],
            false,
        )
        .0;
        let name = discovered
            .iter()
            .find(|(id, _)| id == node_id)
            .map(|(_, name)| name.clone())
            .expect("anchor name");
        let (border_box, clip) = probe_by_node(*node_id).map_or_else(
            || fallback_geometry(&document, *node_id, scale, pw, ph),
            |p| (rect_array(p.border_box), rect_array(p.clip)),
        );
        anchors.push(AnchorLayer {
            name,
            id: anchor_id,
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

    let text_raster = paint_layer(
        &mut document,
        scale,
        pw,
        ph,
        PaintFilter::TextOnly,
        &[],
        false,
    )
    .0;
    let text = text_raster
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect();
    let regions = collect_regions(&document, &painted, scale, pw, ph);

    CopyRender {
        color,
        base,
        anchors,
        ids,
        text,
        regions,
        width: pw,
        height: ph,
        layout_ms: loaded.layout_ms,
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
        &copy.text,
    );
    std::fs::write(out.join("boxes.json"), boxes_json(copy)).expect("write boxes.json");
}

pub fn run(args: &[String]) {
    if args.len() != 5 {
        eprintln!("usage: studio copy <in.html> <out-dir> <width> <height> <scale>");
        std::process::exit(2);
    }
    let start = Instant::now();
    let copy = render(
        Path::new(&args[0]),
        args[2].parse().expect("width"),
        args[3].parse().expect("height"),
        args[4].parse().expect("scale"),
    );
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
