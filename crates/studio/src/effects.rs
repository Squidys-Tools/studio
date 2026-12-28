//! CSS `filter` and `backdrop-filter`.
//!
//! The rasterizer's anyrender backend draws neither: its filters need Vello CPU's
//! single-threaded dispatcher and take one primitive, and it ignores backdrop filters. So
//! studio records the paint, rasterizes each filtered group (or what is behind a backdrop
//! filter) on its own, runs the whole filter list on those pixels, and draws the result back
//! as an image. A paint without filters is replayed as it was recorded.
//!
//! Like Chromium, filters work on sRGB values and `blur()` takes a standard deviation. A
//! backdrop filter reads what its nearest isolating ancestor has painted so far, clipped to
//! the element's border box and mirrored at that box's edges.

use anyrender::filters::FilterEffect;
use anyrender::recording::{LayerCommand, RenderCommand, Scene};
use anyrender::{AntiAliasing, Filter, Paint, PaintScene, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use peniko::kurbo::{Affine, BezPath, PathEl, Rect, Shape};
use peniko::{Blob, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat};
use rayon::prelude::*;
use std::sync::Arc;

/// Rasterize what `paint` draws into premultiplied RGBA.
///
/// `under` is a frame of the same size that lies beneath the paint without being part of its
/// output: a lifted layer's backdrop filters read the window it was lifted off.
pub(crate) fn rasterize(
    width: u32,
    height: u32,
    under: Option<&[u8]>,
    paint: impl FnOnce(&mut Scene),
) -> Vec<u8> {
    let mut scene = Scene::new();
    paint(&mut scene);
    if scene.commands.iter().any(has_effect) {
        let frame = Frame {
            bounds: Rect::new(0.0, 0.0, width.into(), height.into()),
            under: under.map(|rgba| (rgba, width)),
        };
        draw(
            &compose(&scene.commands, &frame),
            width,
            height,
            Affine::IDENTITY,
        )
    } else {
        draw(&scene.commands, width, height, Affine::IDENTITY)
    }
}

fn has_effect(command: &RenderCommand) -> bool {
    matches!(command, RenderCommand::PushLayer(layer)
        if layer.filter.is_some() || layer.backdrop_filter.is_some())
}

fn draw(commands: &[RenderCommand], width: u32, height: u32, transform: Affine) -> Vec<u8> {
    render_to_buffer::<VelloCpuImageRenderer, _>(
        |painter| replay(commands, transform, painter),
        width,
        height,
    )
}

/// [`Scene::replay`], except that a recorded rectangle goes back to the painter as a
/// rectangle, which it fills and clips with more cheaply than a path.
fn replay(commands: &[RenderCommand], transform: Affine, painter: &mut impl PaintScene) {
    for command in commands {
        match command {
            RenderCommand::PushClipLayer(c) if as_rect(&c.clip).is_some() => {
                painter.push_clip_layer(c.fill, transform * c.transform, &as_rect(&c.clip).unwrap())
            }
            RenderCommand::Fill(c) if as_rect(&c.shape).is_some() => painter.fill(
                c.fill,
                transform * c.transform,
                c.brush.as_ref(),
                c.brush_transform,
                &as_rect(&c.shape).unwrap(),
                c.anti_aliasing,
            ),
            _ => Scene {
                tolerance: 0.1,
                commands: vec![command.clone()],
            }
            .replay(painter, transform),
        }
    }
}

/// The rectangle a path was made from by [`Rect`]'s own `path_elements`.
fn as_rect(path: &BezPath) -> Option<Rect> {
    match path.elements() {
        &[
            PathEl::MoveTo(a),
            PathEl::LineTo(b),
            PathEl::LineTo(c),
            PathEl::LineTo(d),
            PathEl::ClosePath,
        ] if a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x => {
            Some(Rect::new(a.x, a.y, c.x, c.y))
        }
        _ => None,
    }
}

struct Frame<'a> {
    bounds: Rect,
    under: Option<(&'a [u8], u32)>,
}

/// A layer that is still open in the composed commands.
struct Open {
    /// Where its content starts. `None` for a clip, which does not isolate what it holds.
    group: Option<usize>,
}

/// Rewrite `commands` so that no layer carries a filter.
fn compose(commands: &[RenderCommand], frame: &Frame) -> Vec<RenderCommand> {
    let mut out: Vec<RenderCommand> = Vec::with_capacity(commands.len());
    let mut open: Vec<Open> = Vec::new();
    let mut i = 0;
    while i < commands.len() {
        match &commands[i] {
            RenderCommand::PushLayer(layer) => {
                // An empty clip layer straight after a backdrop filter's layer is the shape
                // the backdrop shows through, such as a rounded border box.
                let shape = match (
                    &layer.backdrop_filter,
                    commands.get(i + 1),
                    commands.get(i + 2),
                ) {
                    (
                        Some(_),
                        Some(RenderCommand::PushClipLayer(c)),
                        Some(RenderCommand::PopLayer),
                    ) => Some((c.clip.clone(), c.transform)),
                    _ => None,
                };
                let content = i + 1 + if shape.is_some() { 2 } else { 0 };
                let backdrop = layer.backdrop_filter.as_deref().and_then(|filter| {
                    let (clip, transform) =
                        shape.unwrap_or_else(|| (layer.clip.clone(), layer.transform));
                    backdrop(&out, &open, frame, filter, clip, transform)
                });
                out.push(RenderCommand::PushLayer(LayerCommand {
                    filter: None,
                    backdrop_filter: None,
                    ..layer.clone()
                }));
                open.push(Open {
                    group: Some(out.len()),
                });
                out.extend(backdrop.into_iter().flatten());
                if let Some(filter) = &layer.filter {
                    let end = matching_pop(commands, i);
                    out.extend(filtered(&commands[content..end], layer, filter, frame));
                    out.push(RenderCommand::PopLayer);
                    open.pop();
                    i = end + 1;
                } else {
                    i = content;
                }
                continue;
            }
            RenderCommand::PushMaskLayer(_) => {
                out.push(commands[i].clone());
                open.push(Open {
                    group: Some(out.len()),
                });
            }
            RenderCommand::PushClipLayer(_) => {
                out.push(commands[i].clone());
                open.push(Open { group: None });
            }
            RenderCommand::PopLayer => {
                out.push(RenderCommand::PopLayer);
                open.pop();
            }
            other => out.push(other.clone()),
        }
        i += 1;
    }
    out
}

fn matching_pop(commands: &[RenderCommand], push: usize) -> usize {
    let mut depth = 0;
    for (i, command) in commands.iter().enumerate().skip(push) {
        match command {
            RenderCommand::PushLayer(_)
            | RenderCommand::PushClipLayer(_)
            | RenderCommand::PushMaskLayer(_) => depth += 1,
            RenderCommand::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    commands.len()
}

/// The commands that draw the filtered content of one layer.
fn filtered(
    content: &[RenderCommand],
    layer: &LayerCommand,
    filter: &Filter,
    frame: &Frame,
) -> Vec<RenderCommand> {
    let coeffs = layer.transform.as_coeffs();
    let effects = scaled(filter, coeffs);
    let pad = effects.iter().map(reach).sum::<f64>().ceil();
    // A filtered group is a backdrop root, and reaches as far as its filter can throw pixels
    // back into the frame.
    let inner = Frame {
        bounds: frame.bounds.inflate(pad, pad),
        under: None,
    };
    let content = compose(content, &inner);
    let clip = layer
        .transform
        .transform_rect_bbox(layer.clip.bounding_box());
    let source = content_bounds(&content).intersect(clip);
    if source.is_zero_area() {
        return Vec::new();
    }
    let region = source
        .inflate(pad, pad)
        .intersect(clip)
        .intersect(inner.bounds)
        .expand();
    let Some(mut pixels) = Pixels::render(&content, region, None) else {
        return Vec::new();
    };
    pixels.apply(&effects, Edge::Transparent);
    vec![pixels.draw_at(region)]
}

/// The commands that draw what is behind a backdrop filter, filtered and clipped to `clip`.
fn backdrop(
    out: &[RenderCommand],
    open: &[Open],
    frame: &Frame,
    filter: &Filter,
    clip: BezPath,
    transform: Affine,
) -> Option<Vec<RenderCommand>> {
    let region = transform
        .transform_rect_bbox(clip.bounding_box())
        .expand()
        .intersect(frame.bounds.expand());
    if region.is_zero_area() {
        return None;
    }
    // The nearest isolating ancestor's content so far, with the clips inside it closed.
    let group = open.iter().rposition(|layer| layer.group.is_some());
    let start = group.and_then(|at| open[at].group).unwrap_or(0);
    let clips = open.len() - group.map_or(0, |at| at + 1);
    let mut behind = out[start..].to_vec();
    behind.extend(std::iter::repeat_n(RenderCommand::PopLayer, clips));
    let under = frame.under.filter(|_| group.is_none());
    let mut pixels = Pixels::render(&behind, region, under)?;
    pixels.apply(&scaled(filter, transform.as_coeffs()), Edge::Mirror);
    Some(vec![
        RenderCommand::PushClipLayer(anyrender::recording::ClipCommand {
            fill: Fill::NonZero,
            transform,
            clip,
        }),
        pixels.draw_at(region),
        RenderCommand::PopLayer,
    ])
}

/// The filter's effects in order, with their lengths taken through the layer's transform.
fn scaled(filter: &Filter, [a, b, c, d, _, _]: [f64; 6]) -> Vec<FilterEffect> {
    let scale = (a * d - b * c).abs().sqrt() as f32;
    filter
        .nodes()
        .iter()
        .map(|node| {
            let mut effect = node.effect.clone();
            match &mut effect {
                FilterEffect::GaussianBlur(blur) => {
                    blur.std_deviation_x *= scale;
                    blur.std_deviation_y *= scale;
                }
                FilterEffect::DropShadow(shadow) => {
                    let (x, y) = (f64::from(shadow.dx), f64::from(shadow.dy));
                    shadow.dx = (a * x + c * y) as f32;
                    shadow.dy = (b * x + d * y) as f32;
                    shadow.std_deviation_x *= scale;
                    shadow.std_deviation_y *= scale;
                }
                _ => {}
            }
            effect
        })
        .collect()
}

/// How far an effect can move a pixel.
fn reach(effect: &FilterEffect) -> f64 {
    let rect = effect.expansion_rect();
    rect.x0.abs().max(rect.x1).max(rect.y0.abs()).max(rect.y1)
}

/// A box holding everything `commands` draw, in scene coordinates.
fn content_bounds(commands: &[RenderCommand]) -> Rect {
    let mut bounds: Option<Rect> = None;
    let mut add = |rect: Rect| {
        bounds = Some(bounds.map_or(rect, |b| b.union(rect)));
    };
    for command in commands {
        match command {
            RenderCommand::Fill(c) => {
                add(c.transform.transform_rect_bbox(c.shape.bounding_box()));
            }
            RenderCommand::Stroke(c) => {
                let reach = c.style.width * c.style.miter_limit.max(1.0);
                add(c
                    .transform
                    .transform_rect_bbox(c.shape.bounding_box().inflate(reach, reach)));
            }
            RenderCommand::GlyphRun(c) => {
                let size = f64::from(c.font_size) * 1.5;
                let glyphs = c.glyph_transform.unwrap_or_default();
                for glyph in &c.glyphs {
                    let at = peniko::kurbo::Point::new(glyph.x.into(), glyph.y.into());
                    let em = glyphs.transform_rect_bbox(Rect::new(-size, -size, size, size));
                    add(c.transform.transform_rect_bbox(em + at.to_vec2()));
                }
            }
            RenderCommand::BoxShadow(c) => {
                let reach = c.spread.abs() + 3.0 * c.std_dev;
                add(c
                    .transform
                    .transform_rect_bbox((c.box_shape.rect + c.offset).inflate(reach, reach)));
            }
            _ => {}
        }
    }
    bounds.unwrap_or(Rect::ZERO)
}

#[derive(Clone, Copy)]
enum Edge {
    /// Past the edge there is nothing, as around a filtered element.
    Transparent,
    /// Past the edge the picture repeats backwards, as around a backdrop.
    Mirror,
}

/// Premultiplied RGBA in 0..=255.
struct Pixels {
    data: Vec<[f32; 4]>,
    width: usize,
    height: usize,
}

impl Pixels {
    /// Rasterize the part of `commands` inside `region`, over that part of `under`.
    fn render(
        commands: &[RenderCommand],
        region: Rect,
        under: Option<(&[u8], u32)>,
    ) -> Option<Self> {
        let limit = f64::from(u16::MAX);
        let (width, height) = (region.width().min(limit), region.height().min(limit));
        if width < 1.0 || height < 1.0 {
            return None;
        }
        let (width, height) = (width as usize, height as usize);
        let move_to_origin = Affine::translate((-region.x0, -region.y0));
        let rgba = draw(commands, width as u32, height as u32, move_to_origin);
        let mut data: Vec<[f32; 4]> = rgba
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2], p[3]].map(f32::from))
            .collect();
        if let Some((under, under_width)) = under {
            let under_height = under.len() / 4 / under_width as usize;
            for (i, pixel) in data.iter_mut().enumerate() {
                let x = region.x0 as i64 + (i % width) as i64;
                let y = region.y0 as i64 + (i / width) as i64;
                if x < 0 || y < 0 || x >= i64::from(under_width) || y >= under_height as i64 {
                    continue;
                }
                let at = (y as usize * under_width as usize + x as usize) * 4;
                let rest = 1.0 - pixel[3] / 255.0;
                for (channel, value) in pixel.iter_mut().enumerate() {
                    *value += f32::from(under[at + channel]) * rest;
                }
            }
        }
        Some(Self {
            data,
            width,
            height,
        })
    }

    /// The command that draws these pixels with their corner at `region`'s.
    fn draw_at(&self, region: Rect) -> RenderCommand {
        let rgba: Vec<u8> = self
            .data
            .iter()
            .flat_map(|p| p.map(|v| (v + 0.5).clamp(0.0, 255.0) as u8))
            .collect();
        let image = ImageData {
            data: Blob::new(Arc::new(rgba)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width: self.width as u32,
            height: self.height as u32,
        };
        let mut brush = ImageBrush::new(image);
        brush.sampler.quality = peniko::ImageQuality::Low;
        RenderCommand::Fill(anyrender::recording::FillCommand {
            fill: Fill::NonZero,
            transform: Affine::IDENTITY,
            brush: Paint::Image(brush),
            brush_transform: Some(Affine::translate((region.x0, region.y0))),
            shape: Rect::from_origin_size(region.origin(), (self.width as f64, self.height as f64))
                .to_path(0.1),
            anti_aliasing: AntiAliasing::Enabled,
        })
    }

    fn apply(&mut self, effects: &[FilterEffect], edge: Edge) {
        for effect in effects {
            match effect {
                FilterEffect::GaussianBlur(blur) => {
                    self.blur(blur.std_deviation_x, blur.std_deviation_y, edge);
                }
                FilterEffect::ColorMatrix(matrix) => self.color_matrix(&matrix.0),
                FilterEffect::DropShadow(shadow) => {
                    let color = shadow.color.components;
                    let dx = shadow.dx.round() as i64;
                    let dy = shadow.dy.round() as i64;
                    let (width, height) = (self.width as i64, self.height as i64);
                    let mut cast = Self {
                        data: (0..self.data.len() as i64)
                            .map(|i| {
                                let (x, y) = (i % width - dx, i / width - dy);
                                if x < 0 || y < 0 || x >= width || y >= height {
                                    return [0.0; 4];
                                }
                                let alpha = self.data[(y * width + x) as usize][3] * color[3];
                                [color[0] * alpha, color[1] * alpha, color[2] * alpha, alpha]
                            })
                            .collect(),
                        width: self.width,
                        height: self.height,
                    };
                    cast.blur(
                        shadow.std_deviation_x,
                        shadow.std_deviation_y,
                        Edge::Transparent,
                    );
                    for (pixel, shadow) in self.data.iter_mut().zip(&cast.data) {
                        let rest = 1.0 - pixel[3] / 255.0;
                        for (value, shadow) in pixel.iter_mut().zip(shadow) {
                            *value += shadow * rest;
                        }
                    }
                }
                // The CSS filter functions make nothing else.
                _ => {}
            }
        }
    }

    /// A 4x5 matrix over unpremultiplied channels in 0..=1.
    fn color_matrix(&mut self, m: &[f32; 20]) {
        self.data.par_iter_mut().for_each(|pixel| {
            let alpha = pixel[3] / 255.0;
            let unpremultiply = if alpha > 0.0 { 1.0 / pixel[3] } else { 0.0 };
            let c = [
                pixel[0] * unpremultiply,
                pixel[1] * unpremultiply,
                pixel[2] * unpremultiply,
                alpha,
            ];
            let out: [f32; 4] = std::array::from_fn(|row| {
                let r = &m[row * 5..row * 5 + 5];
                (r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3] * c[3] + r[4]).clamp(0.0, 1.0)
            });
            let premultiply = out[3] * 255.0;
            *pixel = [
                out[0] * premultiply,
                out[1] * premultiply,
                out[2] * premultiply,
                premultiply,
            ];
        });
    }

    fn blur(&mut self, sigma_x: f32, sigma_y: f32, edge: Edge) {
        let Self {
            data,
            width,
            height,
        } = self;
        let (width, height) = (*width, *height);
        let horizontal = Blur::new(sigma_x);
        data.par_chunks_mut(width)
            .for_each(|row| horizontal.line(row, edge));
        let vertical = Blur::new(sigma_y);
        let mut columns = vec![[0.0; 4]; data.len()];
        columns
            .par_chunks_mut(height)
            .enumerate()
            .for_each(|(x, column)| {
                for (y, pixel) in column.iter_mut().enumerate() {
                    *pixel = data[y * width + x];
                }
                vertical.line(column, edge);
            });
        data.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = columns[x * height + y];
            }
        });
    }
}

/// A one-dimensional Gaussian blur, as Skia and the SVG specification approximate it.
enum Blur {
    None,
    /// Small deviations are convolved with the Gaussian itself.
    Kernel(Vec<f32>),
    /// Larger ones are three box blurs, each reaching `(before, after)`.
    Boxes([(usize, usize); 3]),
}

impl Blur {
    fn new(sigma: f32) -> Self {
        if sigma <= 0.0 || !sigma.is_finite() {
            Self::None
        } else if sigma < 2.0 {
            let radius = (3.0 * sigma).ceil() as i32;
            let mut kernel: Vec<f32> = (-radius..=radius)
                .map(|x| (-(x * x) as f32 / (2.0 * sigma * sigma)).exp())
                .collect();
            let sum: f32 = kernel.iter().sum();
            kernel.iter_mut().for_each(|weight| *weight /= sum);
            Self::Kernel(kernel)
        } else {
            // https://drafts.fxtf.org/filter-effects/#feGaussianBlurElement
            let size =
                (sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize;
            let half = size / 2;
            Self::Boxes(if size % 2 == 1 {
                [(half, half); 3]
            } else {
                [(half, half - 1), (half - 1, half), (half, half)]
            })
        }
    }

    fn line(&self, line: &mut [[f32; 4]], edge: Edge) {
        let reach = match self {
            Self::None => return,
            Self::Kernel(kernel) => kernel.len() / 2,
            Self::Boxes(boxes) => boxes.iter().map(|(before, after)| before + after).sum(),
        };
        let length = line.len() as i64;
        // The line with `reach` pixels of edge on each side.
        let mut source: Vec<[f32; 4]> = (-(reach as i64)..length + reach as i64)
            .map(|i| match edge {
                _ if (0..length).contains(&i) => line[i as usize],
                Edge::Transparent => [0.0; 4],
                Edge::Mirror => {
                    let i = i.rem_euclid(2 * length);
                    line[i.min(2 * length - 1 - i) as usize]
                }
            })
            .collect();
        match self {
            Self::None => {}
            Self::Kernel(kernel) => {
                for (i, pixel) in line.iter_mut().enumerate() {
                    let mut sum = [0.0; 4];
                    for (weight, sample) in kernel.iter().zip(&source[i..]) {
                        for channel in 0..4 {
                            sum[channel] += weight * sample[channel];
                        }
                    }
                    *pixel = sum;
                }
            }
            Self::Boxes(boxes) => {
                let mut blurred = vec![[0.0; 4]; source.len()];
                for &(before, after) in boxes {
                    let scale = 1.0 / (before + after + 1) as f32;
                    // A running sum of `source[i - before..=i + after]`.
                    let mut sum = [0.0f32; 4];
                    for sample in source.iter().take(after) {
                        for channel in 0..4 {
                            sum[channel] += sample[channel];
                        }
                    }
                    for (i, pixel) in blurred.iter_mut().enumerate() {
                        if let Some(entering) = source.get(i + after) {
                            for channel in 0..4 {
                                sum[channel] += entering[channel];
                            }
                        }
                        if i > before {
                            for channel in 0..4 {
                                sum[channel] -= source[i - before - 1][channel];
                            }
                        }
                        *pixel = sum.map(|v| v * scale);
                    }
                    std::mem::swap(&mut source, &mut blurred);
                }
                line.copy_from_slice(&source[reach..reach + line.len()]);
            }
        }
    }
}
