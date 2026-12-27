//! `studio render --renderer bloodshot`: the same film, filmed by Bloodshot
//! (<https://github.com/anomalyco/bloodshot>) instead of the Vulkan stage.
//!
//! studio plays the copy and evaluates the film as always, writes what each frame shows into a
//! job folder, and runs `bloodshot/studio_stage.blood` on it, which draws the stage in a GPU
//! kernel and raises the shot's `lifts` off the window as separate layers. The sound mix and
//! the final encode are studio's own. See `docs/bloodshot.md`.

use film::{Anchors, FPS, Film, script_at, state_at};
use stage::StageState;
use stage::math::{MAX_BLUR_FRACT, MM_PER_PT, SENSOR_WIDTH_MM, filmic_shoulder};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::play::LiftedFrame;
use crate::raster::Raster;
use crate::render::{
    EncodePlan, Encoder, RenderArgs, RenderHooks, Rendered, STOPPED, Scratch, TWIN_HEIGHT, TWIN_SCALE,
    TWIN_WIDTH, Twin, ffmpeg_args, frame_range, mix_sound,
};

const STAGE_SOURCE: &str = include_str!("../bloodshot/studio_stage.blood");
/// Depth of field taps in the stage kernel. The Vulkan stage takes 256 over a whole frame.
const KERNEL_TAPS: usize = 96;
/// Room kept round a raised element for what it paints outside its box, in copy pt.
const LIFT_MARGIN: f64 = 24.0;
/// Numbers per frame in frames.png.
const COLUMNS: usize = 37;

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// A Bloodshot checkout with its toolchain set up.
    pub checkout: PathBuf,
    /// Shutter samples per frame; more than 1 gives motion blur.
    pub shutter: u32,
}

impl Options {
    /// `--renderer`, `--bloodshot` and `--shutter`. `None` is the Vulkan stage.
    pub fn from_flags(renderer: &str, checkout: Option<PathBuf>, shutter: u32) -> Result<Option<Self>, String> {
        match renderer {
            "vulkan" if checkout.is_none() && shutter == 1 => Ok(None),
            "vulkan" => Err("--bloodshot and --shutter need --renderer bloodshot".into()),
            "bloodshot" => {
                if !(1..=16).contains(&shutter) {
                    return Err("--shutter must be 1 to 16".into());
                }
                let checkout = checkout
                    .or_else(|| std::env::var_os("STUDIO_BLOODSHOT").map(PathBuf::from))
                    .ok_or("--renderer bloodshot needs --bloodshot <checkout> or STUDIO_BLOODSHOT")?;
                Ok(Some(Options { checkout, shutter }))
            }
            other => Err(format!("unknown renderer {other:?}: use vulkan or bloodshot")),
        }
    }
}

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The film camera as rays, in the stage's world (pt, y up, origin at the window centre).
struct View {
    eye: V3,
    right: V3,
    up: V3,
    fwd: V3,
    tanx: f64,
    tany: f64,
    width: f64,
    height: f64,
}

impl View {
    fn new(state: &StageState, width: u32, height: u32) -> View {
        let m = stage::lens::view_matrix(&state.camera, state.lift).0;
        let tanx = SENSOR_WIDTH_MM / 2.0 / state.camera.focal_length;
        View {
            eye: stage::lens::pose_position(&state.camera),
            right: [m[0], m[4], m[8]],
            up: [m[1], m[5], m[9]],
            fwd: [-m[2], -m[6], -m[10]],
            tanx,
            tany: tanx * f64::from(height) / f64::from(width),
            width: f64::from(width),
            height: f64::from(height),
        }
    }

    /// Output px of a world point; `None` behind the camera.
    fn project(&self, point: V3) -> Option<[f64; 2]> {
        let v = sub(point, self.eye);
        let z = dot(v, self.fwd);
        (z > 1.0).then(|| {
            let x = dot(v, self.right) / (z * self.tanx);
            let y = dot(v, self.up) / (z * self.tany);
            [(x + 1.0) / 2.0 * self.width, (1.0 - y) / 2.0 * self.height]
        })
    }

    /// Where the ray through output px meets the plane `y`, if it does.
    fn hit(&self, px: [f64; 2], y: f64) -> Option<V3> {
        let nx = px[0] / self.width * 2.0 - 1.0;
        let ny = 1.0 - px[1] / self.height * 2.0;
        let dir: V3 = std::array::from_fn(|i| {
            self.fwd[i] + self.right[i] * nx * self.tanx + self.up[i] * ny * self.tany
        });
        let t = (y - self.eye[1]) / dir[1];
        (dir[1] < -1e-6 && t > 0.0).then(|| std::array::from_fn(|i| self.eye[i] + dir[i] * t))
    }

    /// The part of the window the frame shows, as `[u0, v0, u1, v1]` of the twin.
    fn window_region(&self, lift: f64) -> [f64; 4] {
        let mut region = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for i in 0..=8 {
            for j in 0..=8 {
                let px = [self.width * f64::from(i) / 8.0, self.height * f64::from(j) / 8.0];
                let Some(p) = self.hit(px, lift) else { return [0.0, 0.0, 1.0, 1.0] };
                let (u, v) = ((p[0] + 720.0) / 1440.0, (p[2] + 450.0) / 900.0);
                region = [region[0].min(u), region[1].min(v), region[2].max(u), region[3].max(v)];
            }
        }
        region
    }

    /// Signed thin-lens circle of confusion at `point`, in output px (`stage::math::coc_px`).
    fn coc(&self, state: &StageState, point: V3) -> f64 {
        let v = sub(point, self.eye);
        stage::math::coc_px(stage::math::CocInput {
            lens_distance_pt: dot(v, v).sqrt(),
            focus_distance_pt: state.focus_distance,
            focal_length_mm: state.camera.focal_length,
            aperture: state.blur,
            frame_width_px: self.width as u32,
            frame_height_px: self.height as u32,
        })
    }
}

/// `[u0, v0, du, dv]` of the twin to hand the kernel: everything any of `regions` shows,
/// with a margin for blur.
fn crop(regions: &[[f64; 4]]) -> [f64; 4] {
    let mut all = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for r in regions {
        all = [all[0].min(r[0]), all[1].min(r[1]), all[2].max(r[2]), all[3].max(r[3])];
    }
    let axis = |lo: f64, hi: f64| {
        let margin = (hi - lo) * 0.05;
        let lo = (lo - margin).clamp(0.0, 0.98);
        let hi = (hi + margin).clamp(lo + 0.02, 1.0);
        (lo, hi - lo)
    };
    let (u0, du) = axis(all[0], all[2]);
    let (v0, dv) = axis(all[1], all[3]);
    [u0, v0, du, dv]
}

fn kernel_row(state: &StageState, view: &View) -> [f32; COLUMNS] {
    let mut row = [0.0f32; COLUMNS];
    let mut put = |at: usize, values: &[f64]| {
        for (i, value) in values.iter().enumerate() {
            row[at + i] = *value as f32;
        }
    };
    put(4, &view.eye);
    put(7, &view.right);
    put(10, &view.up);
    put(13, &view.fwd);
    put(16, &[view.tanx, view.tany, state.lift, state.focus_distance]);
    put(20, &[state.camera.focal_length / MM_PER_PT, state.camera.focal_length, state.blur]);
    put(23, &[state.light_centre.0 - 720.0, state.light_centre.1 - 450.0, state.light_sigma]);
    put(26, &[state.light_edge, state.light_peak, state.exposure, state.shoulder]);
    put(30, &[state.vignette, state.grain, state.fade, state.subpixel, state.glass_sheen]);
    put(35, &[state.frame as f64, KERNEL_TAPS as f64]);
    row
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// Part of a raised layer: straight-alpha RGBA, already lit and graded as the window is.
struct Cutout {
    rgba: Vec<u8>,
    /// Device px of the copy.
    origin: [u32; 2],
    size: [u32; 2],
}

/// Cut `layer` out round its element and light it where it floats, `height` pt over the window.
fn cutout(layer: &Raster, border_box: [f64; 4], state: &StageState, view: &View, height: f64) -> Cutout {
    let scale = f64::from(TWIN_SCALE);
    let margin = LIFT_MARGIN * scale;
    let edge = |v: f64, max: u32| v.clamp(0.0, f64::from(max)) as u32;
    let x0 = edge((border_box[0] - margin).floor(), layer.width - 2);
    let y0 = edge((border_box[1] - margin).floor(), layer.height - 2);
    // Even sizes, so any video codec takes them.
    let w = (edge((border_box[2] + margin).ceil(), layer.width).saturating_sub(x0).max(2) + 1) & !1;
    let h = (edge((border_box[3] + margin).ceil(), layer.height).saturating_sub(y0).max(2) + 1) & !1;
    let (w, h) = (w.min(layer.width - x0), h.min(layer.height - y0));

    let linear: [f64; 256] = std::array::from_fn(|i| srgb_to_linear(i as f64 / 255.0));
    let encode: Vec<u8> =
        (0..=4096).map(|i| (linear_to_srgb(f64::from(i) / 4096.0) * 255.0).round() as u8).collect();
    // The light changes slowly, so it is worked out on a coarse grid and blended.
    const STEP: u32 = 16;
    let (gw, gh) = (w / STEP + 2, h / STEP + 2);
    let y = state.lift + height;
    let light: Vec<[f64; 2]> = (0..gh)
        .flat_map(|j| (0..gw).map(move |i| (i, j)))
        .map(|(i, j)| {
            let p = [
                f64::from(x0 + i * STEP) / scale - 720.0,
                y,
                f64::from(y0 + j * STEP) / scale - 450.0,
            ];
            let (dx, dz) =
                (p[0] - (state.light_centre.0 - 720.0), p[2] - (state.light_centre.1 - 450.0));
            let glow = (-(dx * dx + dz * dz) / (2.0 * state.light_sigma * state.light_sigma)).exp();
            let pool = state.light_edge + (state.light_peak - state.light_edge) * glow;
            let to_eye = sub(view.eye, p);
            let fresnel = (1.0 - to_eye[1] / dot(to_eye, to_eye).sqrt()).clamp(0.0, 1.0).powi(4);
            let vignette = view.project(p).map_or(1.0, |px| {
                let qx = (px[0] / view.width - 0.5) * (view.width / view.height);
                let qy = px[1] / view.height - 0.5;
                let t = ((qx.hypot(qy) * 2.0 - 0.5) / 0.55).clamp(0.0, 1.0);
                1.0 - state.vignette * t * t * (3.0 - 2.0 * t)
            });
            [pool, fresnel * state.glass_sheen * vignette]
        })
        .collect();

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        for col in 0..w {
            let at = (((y0 + row) * layer.width + x0 + col) * 4) as usize;
            let pixel = &layer.rgba[at..at + 4];
            let alpha = pixel[3];
            if alpha == 0 {
                continue;
            }
            let (gx, gy) = (col / STEP, row / STEP);
            let (fx, fy) = (
                f64::from(col % STEP) / f64::from(STEP),
                f64::from(row % STEP) / f64::from(STEP),
            );
            let grid = |i: u32, j: u32, k: usize| light[(j * gw + i) as usize][k];
            let blend = |k: usize| {
                let top = grid(gx, gy, k) * (1.0 - fx) + grid(gx + 1, gy, k) * fx;
                let bottom = grid(gx, gy + 1, k) * (1.0 - fx) + grid(gx + 1, gy + 1, k) * fx;
                top * (1.0 - fy) + bottom * fy
            };
            let (pool, sheen) = (blend(0), blend(1));
            let out = (((row * w) + col) * 4) as usize;
            for c in 0..3 {
                let straight = (u32::from(pixel[c]) * 255 + u32::from(alpha) / 2) / u32::from(alpha);
                let lit = (linear[straight.min(255) as usize] * pool + sheen * pool) * state.exposure;
                let graded = filmic_shoulder(lit, state.shoulder).clamp(0.0, 1.0);
                let shown = f64::from(encode[(graded * 4096.0) as usize]) * (1.0 - state.fade);
                rgba[out + c] = shown.round() as u8;
            }
            rgba[out + 3] = alpha;
        }
    }
    Cutout { rgba, origin: [x0, y0], size: [w, h] }
}

/// Straight alpha from a premultiplied raster.
fn straight(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for p in out.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

/// A lossless video written frame by frame through `ffmpeg`.
struct Video {
    child: Child,
    stdin: Option<ChildStdin>,
    path: PathBuf,
}

impl Video {
    fn create(path: PathBuf, width: u32, height: u32, codec: &[&str]) -> Result<Video, String> {
        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
            .arg(format!("{width}x{height}"))
            .args(["-r", &FPS.to_string(), "-i", "pipe:0"])
            .args(codec)
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
        let stdin = child.stdin.take();
        Ok(Video { child, stdin, path })
    }

    fn write(&mut self, rgba: &[u8]) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("ffmpeg stdin is closed")?;
        stdin.write_all(rgba).map_err(|e| format!("write {}: {e}", self.path.display()))
    }

    fn finish(mut self) -> Result<(), String> {
        drop(self.stdin.take());
        let status = self.child.wait().map_err(|e| format!("wait ffmpeg: {e}"))?;
        status.success().then_some(()).ok_or_else(|| format!("ffmpeg failed on {}", self.path.display()))
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        if self.stdin.take().is_some() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

const RGB_LOSSLESS: &[&str] = &["-c:v", "libx264rgb", "-preset", "ultrafast", "-qp", "0"];
const ALPHA_LOSSLESS: &[&str] = &["-c:v", "qtrle"];

/// The job folder, removed when the render ends. `STUDIO_BLOODSHOT_KEEP` keeps it.
struct JobDir(PathBuf);

impl JobDir {
    fn create() -> Result<JobDir, String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("studio-bloodshot-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| format!("make {}: {e}", path.display()))?;
        Ok(JobDir(path))
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        if std::env::var_os("STUDIO_BLOODSHOT_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Copy the stage film into the checkout and compile it, returning the program.
fn build_stage(checkout: &Path) -> Result<PathBuf, String> {
    static BUILD: Mutex<()> = Mutex::new(());
    let _one_at_a_time = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    if cfg!(windows) {
        return Err("the Bloodshot renderer is not set up for Windows yet".into());
    }
    if !checkout.join("scripts/bloodshot").is_file() {
        return Err(format!("{} is not a Bloodshot checkout", checkout.display()));
    }
    let checkout = std::fs::canonicalize(checkout).map_err(|e| e.to_string())?;
    let studies = checkout.join("src/examples/studies");
    let source = studies.join("studio_stage.blood");
    let binary = checkout.join("target/studio_stage");
    if std::fs::read_to_string(&source).is_ok_and(|s| s == STAGE_SOURCE) && binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&studies).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&binary);
    std::fs::write(&source, STAGE_SOURCE).map_err(|e| format!("write {}: {e}", source.display()))?;
    let built = Command::new(checkout.join("scripts/bloodshot"))
        .args(["build", "studio_stage"])
        .current_dir(&checkout)
        .output()
        .map_err(|e| format!("run scripts/bloodshot: {e}"))?;
    if !built.status.success() || !binary.is_file() {
        return Err(format!(
            "Bloodshot could not build the stage film:\n{}{}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        ));
    }
    Ok(binary)
}

/// Run the built stage film on `job`. `alive` is asked a few times a second; false stops it.
fn film_job(
    options: &Options,
    binary: &Path,
    job: &Path,
    out: &Path,
    alive: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let checkout = std::fs::canonicalize(&options.checkout).map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    command.arg("-o").arg(out).args(["--backend", "ffmpeg"]);
    if options.shutter > 1 {
        command.args(["--shutter-samples", &options.shutter.to_string()]);
    }
    command.current_dir(&checkout).env("STUDIO_JOB", job).stdout(Stdio::null()).stderr(Stdio::piped());
    if std::env::var_os("FONTCONFIG_FILE").is_none() {
        command.env("FONTCONFIG_FILE", checkout.join("scripts/fonts-linux.conf"));
    }
    let mut child = command.spawn().map_err(|e| format!("run {}: {e}", binary.display()))?;
    let mut stderr = child.stderr.take().ok_or("stage film stderr")?;
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("wait Bloodshot: {e}"))? {
            break status;
        }
        if !alive() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(STOPPED.into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let errors = errors.join().unwrap_or_default();
    if !status.success() || !out.is_file() {
        let tail: Vec<&str> = errors.lines().rev().take(20).collect();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        return Err(format!("Bloodshot failed ({status}):\n{tail}"));
    }
    Ok(())
}

struct Planned {
    state: StageState,
    shot: String,
    heights: BTreeMap<String, f64>,
    titles: Vec<film::eval::TitleState>,
}

pub(crate) fn render(
    film: &Film,
    args: &RenderArgs,
    options: &Options,
    mut twin: Twin,
    hooks: RenderHooks,
) -> Result<Rendered, String> {
    let RenderHooks { frame: on_frame, note } = hooks;
    if args.pass != stage::Pass::Final {
        return Err("--pass needs the Vulkan renderer".into());
    }
    let params = film.resolve_params(&args.params).map_err(|e| e.to_string())?;
    let (width, height) = args.size;
    if width % 2 == 1 || height % 2 == 1 {
        return Err(format!("the Bloodshot renderer needs an even width and height, not {width}x{height}"));
    }
    let (first, frames) = match args.at {
        Some(at) if at < 0.0 => return Err("--at must not be negative".into()),
        Some(at) => ((at * FPS as f64).round() as u64, 1),
        None => frame_range(args.from, args.to, film.duration)?,
    };
    let start = Instant::now();
    let ext = args.out.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let single_png = ext == "png";
    let video = ext == "mp4" || ext == "mov";
    if single_png && args.at.is_none() {
        return Err("a .png output needs --at".into());
    }
    let binary = build_stage(&options.checkout)?;
    let anchors = match &twin {
        Twin::None => return Err("the Bloodshot renderer needs --twin".into()),
        Twin::Copy { anchors: Some(anchors), .. } => anchors.clone(),
        Twin::Copy { player, .. } => player.anchors(),
        Twin::Still(_) => Anchors::default(),
    };

    let mut scratch = Scratch::default();
    let mixed = if video && !args.silent && args.audio.is_none() {
        Some(mix_sound(film, args, &anchors, first, frames, &mut scratch, note)?)
    } else {
        None
    };
    let job = JobDir::create()?;
    let dir = &job.0;

    // The camera and light of every frame first: the twin's crop looks at its neighbours.
    let mut planned = Vec::with_capacity(frames as usize);
    for index in 0..frames {
        let t = (first + index) as f64 / FPS as f64;
        let frame = state_at(film, t, &params, &anchors).map_err(|e| e.to_string())?;
        planned.push(Planned {
            state: StageState::from(&frame),
            shot: frame.shot.clone(),
            heights: frame.lifts.iter().map(|l| (l.anchor.clone(), l.height.max(0.0))).collect(),
            titles: frame.titles.clone(),
        });
    }
    let names: Vec<String> = {
        let mut names: Vec<String> = planned.iter().flat_map(|p| p.heights.keys().cloned()).collect();
        names.sort();
        names.dedup();
        names
    };
    if !names.is_empty() && !matches!(twin, Twin::Copy { .. }) {
        return Err("the film lifts elements, which needs a copy as --twin".into());
    }
    let views: Vec<View> = planned.iter().map(|p| View::new(&p.state, width, height)).collect();
    let regions: Vec<[f64; 4]> =
        views.iter().zip(&planned).map(|(v, p)| v.window_region(p.state.lift)).collect();

    let twin_size = ((TWIN_WIDTH as f32 * TWIN_SCALE) as u32, (TWIN_HEIGHT as f32 * TWIN_SCALE) as u32);
    let twin_size = match &twin {
        Twin::Still(raster) => (raster.width & !1, raster.height & !1),
        _ => twin_size,
    };
    let mut twin_video = Video::create(dir.join("twin.mp4"), twin_size.0, twin_size.1, RGB_LOSSLESS)?;
    let titled = planned.iter().any(|p| crate::titles::render(&p.titles, width, height).is_some());
    let mut title_video = titled
        .then(|| Video::create(dir.join("titles.mov"), width, height, ALPHA_LOSSLESS))
        .transpose()?;
    let blank_titles = vec![0u8; if titled { (width * height * 4) as usize } else { 0 }];
    let mut title_cache: Option<(String, Vec<u8>)> = None;

    let mut cutouts: Vec<Vec<Option<Cutout>>> = names.iter().map(|_| Vec::new()).collect();
    let mut numbers = String::new();
    let mut pixels = Vec::with_capacity(planned.len() * COLUMNS * 4);
    for (k, plan) in planned.iter().enumerate() {
        let t = (first + k as u64) as f64 / FPS as f64;
        let frame = state_at(film, t, &params, &anchors).map_err(|e| e.to_string())?;
        let active: Vec<String> = plan
            .heights
            .iter()
            .filter(|(_, h)| **h > 0.05)
            .map(|(name, _)| name.clone())
            .collect();
        let mut lifted = None;
        let window = match &mut twin {
            Twin::None => unreachable!("checked above"),
            Twin::Still(raster) => raster.clone(),
            Twin::Copy { player, .. } => {
                let script = script_at(film, frame.t, &params, &anchors).map_err(|e| e.to_string())?;
                if active.is_empty() {
                    player.frame(&frame, &script)
                } else {
                    let LiftedFrame { window, layers } = player.frame_lifted(&frame, &script, &active)?;
                    lifted = Some(layers);
                    window
                }
            }
        };
        if (window.width, window.height) == twin_size {
            twin_video.write(&window.rgba)?;
        } else {
            let row = window.width as usize * 4;
            let cut: Vec<u8> = window
                .rgba
                .chunks_exact(row)
                .take(twin_size.1 as usize)
                .flat_map(|line| &line[..twin_size.0 as usize * 4])
                .copied()
                .collect();
            twin_video.write(&cut)?;
        }
        if let Some(out) = &mut title_video {
            let key = crate::titles::key(&plan.titles, width, height);
            if title_cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
                let rgba = crate::titles::render(&plan.titles, width, height)
                    .map_or_else(|| blank_titles.clone(), |r| straight(&r.rgba));
                title_cache = Some((key, rgba));
            }
            out.write(&title_cache.as_ref().unwrap().1)?;
        }
        for (layer, name) in names.iter().enumerate() {
            let cut = active.iter().position(|a| a == name).map(|i| {
                let layer = &lifted.as_ref().unwrap()[i];
                cutout(&layer.raster, layer.border_box, &plan.state, &views[k], plan.heights[name])
            });
            cutouts[layer].push(cut);
        }

        // Frames the shutter may reach: the neighbours in the same shot.
        let lo = if k > 0 && planned[k - 1].shot == plan.shot { k - 1 } else { k };
        let hi = if k + 1 < planned.len() && planned[k + 1].shot == plan.shot { k + 1 } else { k };
        let [u0, v0, du, dv] = crop(&regions[lo..=hi]);
        let mut row = kernel_row(&plan.state, &views[k]);
        for (i, value) in [u0, v0, du, dv].into_iter().enumerate() {
            row[i] = value as f32;
        }
        pixels.extend(row.iter().flat_map(|v| v.to_le_bytes()));
        let bloom = (plan.state.bloom * 0.5).max(0.0);
        numbers.push_str(&format!("{bloom:.5} {lo} {hi} {u0:.7} {v0:.7} {du:.7} {dv:.7}\n"));
        // The copy frames are the first half of the work; Bloodshot is the rest.
        if !on_frame((k as u64 + 1) / 2, frames) {
            return Err(STOPPED.into());
        }
    }
    twin_video.finish()?;
    if let Some(out) = title_video {
        out.finish()?;
    }

    // Each layer's video is one size, its largest cutout; smaller ones sit in its top left.
    let mut sizes = Vec::new();
    for (layer, list) in cutouts.iter().enumerate() {
        let size = list
            .iter()
            .flatten()
            .fold([2u32, 2], |a, c| [a[0].max(c.size[0]), a[1].max(c.size[1])]);
        let mut out =
            Video::create(dir.join(format!("lift{layer}.mov")), size[0], size[1], ALPHA_LOSSLESS)?;
        let mut canvas = vec![0u8; (size[0] * size[1] * 4) as usize];
        for cut in list {
            canvas.fill(0);
            if let Some(cut) = cut {
                let row = cut.size[0] as usize * 4;
                for (y, line) in cut.rgba.chunks_exact(row).enumerate() {
                    let at = y * size[0] as usize * 4;
                    canvas[at..at + row].copy_from_slice(line);
                }
            }
            out.write(&canvas)?;
        }
        out.finish()?;
        sizes.push(size);
    }

    let mut lift_lines = String::new();
    for (k, plan) in planned.iter().enumerate() {
        for (layer, name) in names.iter().enumerate() {
            let Some(cut) = &cutouts[layer][k] else {
                lift_lines.push_str("0 0 0 1 0 1 1 0 1 0 0 0 0 0 ");
                continue;
            };
            let numbers = lift_numbers(&views[k], &plan.state, plan.heights[name], cut.origin, sizes[layer]);
            lift_lines.push_str("1 ");
            for value in numbers {
                lift_lines.push_str(&format!("{value:.3} "));
            }
        }
        lift_lines.push('\n');
    }

    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(dir.join(name), bytes).map_err(|e| format!("write {name}: {e}"))
    };
    write("job.txt", format!("{width} {height} {frames} {} {}\n", names.len(), u8::from(titled)).as_bytes())?;
    write("frames.txt", numbers.as_bytes())?;
    write("lifts.txt", lift_lines.as_bytes())?;
    image::RgbaImage::from_raw(COLUMNS as u32, frames as u32, pixels)
        .ok_or("frames.png size")?
        .save(dir.join("frames.png"))
        .map_err(|e| format!("write frames.png: {e}"))?;
    note(&format!("prepared {frames} frames in {:.1}s", start.elapsed().as_secs_f64()));

    let filmed = dir.join("filmed.rgb.mov");
    let filming = Instant::now();
    film_job(options, &binary, dir, &filmed, &mut || on_frame(frames / 2, frames))?;
    note(&format!("Bloodshot filmed them in {:.1}s", filming.elapsed().as_secs_f64()));

    if video {
        let plan = EncodePlan {
            width,
            height,
            seconds: frames as f64 / FPS as f64,
            prores: ext == "mov",
            from: if mixed.is_some() { 0.0 } else { first as f64 / FPS as f64 },
            wav_path: (!args.silent)
                .then(|| args.audio.clone().or(mixed))
                .flatten()
                .map(|p| p.to_string_lossy().into_owned()),
            out_path: args.out.to_string_lossy().into_owned(),
        };
        // studio's own encode settings, reading Bloodshot's lossless frames instead of a pipe.
        let mut ffmpeg = ffmpeg_args(&plan);
        let from = ffmpeg.iter().position(|a| a == "-f").ok_or("ffmpeg input")?;
        let to = ffmpeg.iter().position(|a| a == "pipe:0").ok_or("ffmpeg input")?;
        ffmpeg.splice(from..=to, ["-i".to_string(), filmed.to_string_lossy().into_owned()]);
        let child = Command::new("ffmpeg").args(ffmpeg).spawn().map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
        Encoder::new(child, args.out.clone()).wait()?;
    } else {
        let target = if single_png {
            args.out.clone()
        } else {
            std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?;
            args.out.join("%05d.png")
        };
        let status = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&filmed)
            .args(if single_png { &["-frames:v", "1", "-update", "1"][..] } else { &["-start_number", "0"][..] })
            .arg(&target)
            .status()
            .map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
        if !status.success() {
            return Err(format!("ffmpeg exited with {status}"));
        }
    }
    if !on_frame(frames, frames) {
        return Err(STOPPED.into());
    }
    Ok(Rendered { frames, seconds: start.elapsed().as_secs_f64(), profile: None })
}

/// The thirteen numbers after the flag in lifts.txt: where the layer video's corners land,
/// its blur, and the shadow it throws on the window.
fn lift_numbers(
    view: &View,
    state: &StageState,
    height: f64,
    origin: [u32; 2],
    size: [u32; 2],
) -> [f64; 13] {
    let scale = f64::from(TWIN_SCALE);
    let x0 = f64::from(origin[0]) / scale - 720.0;
    let z0 = f64::from(origin[1]) / scale - 450.0;
    let (x1, z1) = (x0 + f64::from(size[0]) / scale, z0 + f64::from(size[1]) / scale);
    let y = state.lift + height;
    let mut out = [0.0; 13];
    for (i, (x, z)) in [(x0, z0), (x1, z0), (x1, z1), (x0, z1)].into_iter().enumerate() {
        let px = view.project([x, y, z]).unwrap_or([-10.0, -10.0]);
        out[i * 2] = px[0];
        out[i * 2 + 1] = px[1];
    }
    let centre = [(x0 + x1) / 2.0, y, (z0 + z1) / 2.0];
    let below = [centre[0], state.lift, centre[2] + height * 0.35];
    let (top, down) = (view.project(centre), view.project(below));
    // Output px per pt at the layer.
    let px_per_pt = view.project([centre[0] + 1.0, y, centre[2]]).zip(top).map_or(1.0, |(a, b)| {
        (a[0] - b[0]).hypot(a[1] - b[1])
    });
    let max_blur = MAX_BLUR_FRACT * view.height;
    out[8] = (view.coc(state, centre).abs() * 0.5).min(max_blur);
    if let (Some(top), Some(down)) = (top, down) {
        out[9] = down[0] - top[0];
        out[10] = down[1] - top[1];
    }
    out[11] = (6.0 + height * 0.6) * px_per_pt;
    out[12] = 0.6 * (height / 24.0).min(1.0) * (1.0 - state.fade);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use stage::lens::CameraPose;
    use std::sync::Arc;

    fn state() -> StageState {
        let camera = CameraPose {
            focal_length: 50.0,
            distance: 2400.0,
            elevation: 55.0,
            azimuth: -20.0,
            roll: 3.0,
            target: (600.0, 420.0),
        };
        StageState {
            camera,
            focus_distance: stage::lens::focus_distance(&camera, 8.0),
            blur: 1.0,
            light_centre: (720.0, 450.0),
            light_sigma: 600.0,
            light_edge: 0.5,
            light_peak: 1.0,
            exposure: 1.0,
            bloom: 0.0,
            shoulder: 0.2,
            vignette: 0.3,
            grain: 0.0,
            fade: 0.0,
            subpixel: 0.0,
            glass_sheen: 0.0,
            lift: 8.0,
            frame: 0,
        }
    }

    #[test]
    fn view_projects_like_the_stage_camera() {
        let state = state();
        let view = View::new(&state, 1920, 1080);
        for point in [[0.0, 8.0, 0.0], [-700.0, 8.0, -400.0], [310.0, 60.0, 222.0]] {
            let ndc = stage::lens::project(&state.camera, 1920.0 / 1080.0, state.lift, point);
            let px = view.project(point).unwrap();
            assert!((px[0] - (ndc[0] + 1.0) * 960.0).abs() < 1e-6, "{px:?} {ndc:?}");
            assert!((px[1] - (1.0 - ndc[1]) * 540.0).abs() < 1e-6, "{px:?} {ndc:?}");
            let back = view.hit(px, point[1]).unwrap();
            assert!(sub(back, point).iter().all(|d| d.abs() < 1e-6), "{back:?} {point:?}");
        }
    }

    #[test]
    fn the_crop_holds_every_region_and_stays_on_the_window() {
        let [u0, v0, du, dv] = crop(&[[0.2, 0.3, 0.4, 0.5], [0.3, 0.1, 0.6, 0.4]]);
        assert!(u0 <= 0.2 && u0 + du >= 0.6 && v0 <= 0.1 && v0 + dv >= 0.5);
        let [u0, v0, du, dv] = crop(&[[-3.0, -2.0, 4.0, 5.0]]);
        assert_eq!([u0, v0, du, dv], [0.0, 0.0, 1.0, 1.0]);
        let [u0, _, du, _] = crop(&[[2.0, 0.0, 3.0, 1.0]]);
        assert!(u0 >= 0.0 && du > 0.0 && u0 + du <= 1.0);
    }

    #[test]
    fn flags_pick_the_renderer() {
        assert_eq!(Options::from_flags("vulkan", None, 1), Ok(None));
        assert!(Options::from_flags("vulkan", None, 4).is_err());
        assert!(Options::from_flags("bloodshot", Some("b".into()), 0).is_err());
        assert!(Options::from_flags("metal", None, 1).is_err());
        let chosen = Options::from_flags("bloodshot", Some("b".into()), 4).unwrap().unwrap();
        assert_eq!(chosen, Options { checkout: "b".into(), shutter: 4 });
    }

    #[test]
    fn a_cutout_keeps_alpha_and_covers_the_element() {
        let (w, h) = (400u32, 300u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 100..140 {
            for x in 120..220 {
                rgba[((y * w + x) * 4) as usize..][..4].copy_from_slice(&[100, 50, 25, 128]);
            }
        }
        let layer = Raster { rgba: Arc::new(rgba), width: w, height: h, layout_ms: 0 };
        let mut state = state();
        state.light_edge = 1.0;
        state.shoulder = 0.0;
        state.vignette = 0.0;
        let view = View::new(&state, 1920, 1080);
        let cut = cutout(&layer, [120.0, 100.0, 220.0, 140.0], &state, &view, 10.0);
        assert_eq!(cut.origin, [72, 52]);
        assert_eq!(cut.size, [196, 136]);
        let at = (((120 - cut.origin[1]) * cut.size[0] + (150 - cut.origin[0])) * 4) as usize;
        let straight_colour = [199u8, 100, 50];
        for c in 0..3 {
            assert!(cut.rgba[at + c].abs_diff(straight_colour[c]) <= 2, "{:?}", &cut.rgba[at..at + 4]);
        }
        assert_eq!(cut.rgba[at + 3], 128);
        assert_eq!(cut.rgba[..4], [0, 0, 0, 0]);
    }
}
