//! `studio raster <in.html> <out.png> <width> <height> <scale>`: renders the viewport of a
//! static HTML copy with Blitz on the CPU.

use crate::effects;
use anyrender::{AntiAliasing, PaintScene as _};
use blitz_dom::{util::Color, DocumentConfig};
use blitz_html::HtmlDocument;
use blitz_net::Provider;
use blitz_paint::paint_scene;
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use peniko::kurbo::Rect;
use peniko::Fill;
use std::collections::BTreeSet;
use std::{
    fs::File,
    io::BufWriter,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone)]
pub struct Raster {
    pub rgba: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub layout_ms: u128,
}

impl Raster {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        self.rgba[i..i + 4].try_into().unwrap()
    }
}

/// The local files Blitz has tried to fetch for one document, successes and failures
/// alike: a missing file is still a dependency because creating it changes the frame.
#[derive(Default)]
pub(crate) struct AssetLog {
    files: Mutex<BTreeSet<PathBuf>>,
}

impl AssetLog {
    pub(crate) fn insert(&self, path: PathBuf) {
        self.files.lock().unwrap().insert(path);
    }

    pub(crate) fn files(&self) -> Vec<PathBuf> {
        self.files.lock().unwrap().iter().cloned().collect()
    }
}

/// A `blitz-net` provider that records every `file:` request at the point Blitz makes
/// it. This observes the document's real resource graph rather than guessing at URLs in
/// its HTML or CSS.
struct TrackingProvider {
    inner: Arc<Provider>,
    assets: Arc<AssetLog>,
}

impl NetProvider for TrackingProvider {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        if request.url.scheme() == "file"
            && let Ok(path) = request.url.to_file_path()
        {
            self.assets.insert(path);
        }
        self.inner.fetch(doc_id, request, handler);
    }
}

pub(crate) struct LoadedDocument {
    pub document: HtmlDocument,
    pub html: String,
    pub layout_ms: u128,
    pub assets: Arc<AssetLog>,
}

/// Parse a copy, load its asynchronous resources and resolve style and layout once.
pub(crate) fn load_document(input: &Path, width: u32, height: u32, scale: f32) -> LoadedDocument {
    let input = std::path::absolute(input).expect("input path");
    let html =
        std::fs::read_to_string(&input).unwrap_or_else(|e| panic!("read {}: {e}", input.display()));
    let base = url::Url::from_file_path(&input)
        .expect("file url")
        .to_string();
    // blitz-net spawns its fetches on the ambient Tokio runtime.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio");
    let _guard = runtime.enter();
    let start = Instant::now();
    let inner_net = Arc::new(Provider::new(None));
    let assets = Arc::new(AssetLog::default());
    let net = Arc::new(TrackingProvider { inner: Arc::clone(&inner_net), assets: Arc::clone(&assets) });
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;

    let mut document = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            base_url: Some(base),
            net_provider: Some(net),
            viewport: Some(Viewport::new(pw, ph, scale, ColorScheme::Light)),
            font_ctx: crate::fonts::context(),
            ..Default::default()
        },
    );
    // Images, fonts and stylesheets arrive asynchronously; resolve until the queue drains.
    loop {
        document.resolve(0.0);
        if inner_net.is_empty() {
            break;
        }
        std::thread::yield_now();
    }
    document.as_mut().resolve(0.0);
    let layout_ms = start.elapsed().as_millis();
    LoadedDocument {
        document,
        html,
        layout_ms,
        assets,
    }
}

/// `width`/`height` are CSS px; the output is `width * scale` by `height * scale` device px.
pub fn render(input: &Path, width: u32, height: u32, scale: f32) -> Raster {
    let pw = (width as f32 * scale) as u32;
    let ph = (height as f32 * scale) as u32;
    let LoadedDocument {
        mut document,
        layout_ms,
        ..
    } = load_document(input, width, height, scale);
    let rgba = effects::rasterize(
        pw,
        ph,
        None,
        |scene| {
            scene.fill(
                Fill::NonZero,
                Default::default(),
                Color::WHITE,
                Default::default(),
                &Rect::new(0.0, 0.0, pw as f64, ph as f64),
                AntiAliasing::Enabled,
            );
            paint_scene(scene, document.as_mut(), scale as f64, pw, ph, 0, 0);
        },
    );
    Raster {
        rgba: Arc::new(rgba),
        width: pw,
        height: ph,
        layout_ms,
    }
}

pub fn write_png(raster: &Raster, out: &Path) {
    write_png_at(raster, out, png::Compression::default());
}

pub fn write_png_at(raster: &Raster, out: &Path, compression: png::Compression) {
    let file = BufWriter::new(File::create(out).expect("create png"));
    let mut encoder = png::Encoder::new(file, raster.width, raster.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(compression);
    let mut writer = encoder.write_header().expect("png header");
    writer
        .write_image_data(raster.rgba.as_slice())
        .expect("png data");
    writer.finish().expect("png finish");
}

/// PNG bytes for a raster at the given compression effort. Pixels are the same at every level.
pub fn encode_png(raster: &Raster, compression: png::Compression) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, raster.width, raster.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(compression);
    let mut writer = encoder.write_header().expect("png header");
    writer
        .write_image_data(raster.rgba.as_slice())
        .expect("png data");
    writer.finish().expect("png finish");
    bytes
}

pub fn run(args: &[String]) {
    if args.len() != 5 {
        eprintln!("usage: studio raster <in.html> <out.png> <width> <height> <scale>");
        std::process::exit(2);
    }
    let start = Instant::now();
    let raster = render(
        Path::new(&args[0]),
        args[2].parse().expect("width"),
        args[3].parse().expect("height"),
        args[4].parse().expect("scale"),
    );
    write_png(&raster, Path::new(&args[1]));
    println!(
        "{{\"layoutMs\":{},\"totalMs\":{},\"width\":{},\"height\":{}}}",
        raster.layout_ms,
        start.elapsed().as_millis(),
        raster.width,
        raster.height
    );
}
