//! `studio render`: offline film rendering through the stage and ffmpeg.

use film::eval::TitleState;
use film::{Anchors, Film, FPS, script_at, state_at};
use stage::{Lift, Options, Pass, Rain, Stage, StageState};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::play::{CopyPlayer, CopyProfile, LiftedLayer};
use crate::rain::Rainfall;
use crate::raster::{Raster, write_png};
use crate::reuse::{FrameHasher, Key, SEGMENT_FRAMES, Segments};

pub struct RenderArgs {
    pub film: PathBuf,
    pub out: PathBuf,
    pub from: f64,
    pub to: Option<f64>,
    pub at: Option<f64>,
    pub size: (u32, u32),
    pub twin: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    /// Video without a sound track.
    pub silent: bool,
    pub taps: usize,
    /// Render on the CPU, with a software Vulkan driver.
    pub software: bool,
    pub pass: Pass,
    pub params: BTreeMap<String, f64>,
    /// See-through round the window: a `.mov` with alpha, or PNGs with it.
    pub transparent: bool,
    /// Where a video keeps what it encoded, so the next render redraws only what changed
    /// (see `crate::reuse`). `None` renders in one pass and keeps nothing.
    pub cache: Option<PathBuf>,
}

/// Where `studio render` keeps its cache, from the directory it runs in.
pub const CACHE_DIR: &str = ".scratch/render-cache";

pub struct EncodePlan {
    pub width: u32,
    pub height: u32,
    /// Seconds into the WAV where the video's sound starts.
    pub from: f64,
    pub seconds: f64,
    pub prores: bool,
    /// Keep the frames' alpha, which only ProRes can.
    pub alpha: bool,
    pub wav_path: Option<String>,
    pub out_path: String,
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

const GLOBAL_ARGS: [&str; 4] = ["-hide_banner", "-loglevel", "error", "-y"];

/// The stage's frames, piped in.
fn input_args(plan: &EncodePlan) -> Vec<String> {
    let size = format!("{}x{}", plan.width, plan.height);
    strings(&["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &size, "-r", &FPS.to_string(), "-i", "pipe:0"])
}

/// The sound input, if any, and which streams the output takes.
fn map_args(plan: &EncodePlan) -> Vec<String> {
    let Some(wav) = &plan.wav_path else { return strings(&["-map", "0:v:0"]) };
    let mut args = Vec::new();
    if plan.from > 0.0 { args.extend(["-ss".into(), plan.from.to_string()]); }
    args.extend(strings(&["-i", wav, "-map", "0:v:0", "-map", "1:a:0"]));
    args
}

fn video_args(prores: bool, alpha: bool) -> Vec<String> {
    // The stage's frames are already top-row-first, so unlike WebGL this chain has no vflip.
    let mut args = strings(&["-vf", "scale=out_color_matrix=bt709"]);
    if prores {
        args.extend(strings(&[
            "-c:v", "prores_ks", "-profile:v", "4", "-pix_fmt", if alpha { "yuva444p10le" } else { "yuv444p10le" }, "-bsf:v",
            "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        ]));
    } else {
        args.extend(strings(&[
            "-c:v", "libx264", "-preset", "medium", "-crf", "14", "-pix_fmt", "yuv420p", "-profile:v", "high",
            "-bsf:v", "h264_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1",
        ]));
    }
    args
}

fn audio_args(plan: &EncodePlan) -> Vec<String> {
    match &plan.wav_path {
        None => Vec::new(),
        Some(_) if plan.prores => strings(&["-c:a", "pcm_s24le"]),
        Some(_) => strings(&["-c:a", "aac", "-b:a", "320k"]),
    }
}

/// The output's length and path, after what the container wants.
fn output_args(plan: &EncodePlan) -> Vec<String> {
    let mut args = if plan.prores { Vec::new() } else { strings(&["-movflags", "+faststart"]) };
    args.extend(["-t".into(), plan.seconds.to_string(), plan.out_path.clone()]);
    args
}

/// Encode piped frames and the sound into the finished video, in one pass.
pub fn ffmpeg_args(plan: &EncodePlan) -> Vec<String> {
    [strings(&GLOBAL_ARGS), input_args(plan), map_args(plan), video_args(plan.prores, plan.alpha), audio_args(plan), output_args(plan)]
        .concat()
}

/// Encode piped frames alone into one segment of the video.
fn segment_args(plan: &EncodePlan, out: &Path) -> Vec<String> {
    let mut args = [strings(&GLOBAL_ARGS), input_args(plan), strings(&["-map", "0:v:0"]), video_args(plan.prores, plan.alpha)].concat();
    args.push(out.to_string_lossy().into_owned());
    args
}

/// Join the segments `list` names, without encoding them again, and add the sound.
fn join_args(plan: &EncodePlan, list: &Path) -> Vec<String> {
    let input = strings(&["-f", "concat", "-safe", "0", "-i", &list.to_string_lossy()]);
    [strings(&GLOBAL_ARGS), input, map_args(plan), strings(&["-c:v", "copy"]), audio_args(plan), output_args(plan)].concat()
}

pub fn frame_range(from: f64, to: Option<f64>, duration: f64) -> Result<(u64, u64), String> {
    if from < 0.0 { return Err("--from must not be negative".into()); }
    let to = to.unwrap_or(duration);
    if to <= from { return Err(format!("--to must be after --from (got {from}s to {to}s)")); }
    let first = (from * FPS as f64).round() as u64;
    let end = ((to * FPS as f64).round() as u64).min((duration * FPS as f64).round() as u64);
    if end <= first { return Err("nothing to render: the range is outside or empty within the film".into()); }
    Ok((first, end - first))
}

pub fn parse_args(args: &[String]) -> Result<RenderArgs, String> {
    if args.len() < 2 { return Err("missing film or output".into()); }
    let mut out = RenderArgs {
        film: args[0].clone().into(), out: args[1].clone().into(), from: 0.0, to: None, at: None,
        size: (3840, 2160), twin: None, audio: None, silent: false, taps: stage::math::TAPS_FULL,
        software: false, pass: Pass::Final, params: BTreeMap::new(), transparent: false, cache: Some(CACHE_DIR.into()),
    };
    let mut i = 2;
    while i < args.len() {
        let flag = args[i].as_str();
        i += 1;
        let mut value = |name| -> Result<String, String> {
            let v = args.get(i).cloned().ok_or_else(|| format!("{name} needs a value"))?;
            i += 1;
            Ok(v)
        };
        match flag {
            "--from" => out.from = value(flag)?.parse().map_err(|_| "--from must be a number")?,
            "--to" => out.to = Some(value(flag)?.parse().map_err(|_| "--to must be a number")?),
            "--at" => out.at = Some(value(flag)?.parse().map_err(|_| "--at must be a number")?),
            "--size" => {
                let v = value(flag)?;
                let (w, h) = v.split_once(['x', 'X']).ok_or("--size must be WxH")?;
                out.size = (w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?);
            }
            "--twin" => out.twin = Some(value(flag)?.into()),
            "--audio" => out.audio = Some(value(flag)?.into()),
            "--taps" => out.taps = value(flag)?.parse().map_err(|_| "--taps must be a number")?,
            "--software" => out.software = true,
            "--cache" => out.cache = Some(value(flag)?.into()),
            "--no-cache" => out.cache = None,
            "--silent" => out.silent = true,
            "--transparent" => out.transparent = true,
            "--pass" => out.pass = Pass::parse(&value(flag)?).ok_or("unknown --pass")?,
            "--param" => {
                let v = value(flag)?;
                let (k, n) = v.split_once('=').ok_or("--param must be k=v")?;
                out.params.insert(k.into(), n.parse().map_err(|_| "--param value must be a number")?);
            }
            other => return Err(format!("unknown flag: {other}")),
        }
    }
    Ok(out)
}


/// What the window shows: nothing (the dead-glass placeholder), a still image, or a copy
/// played at each frame's film time.
pub enum Twin<'a> {
    None,
    Still(Raster),
    /// With `anchors`, the film reads those instead of the copy's as last laid out, so a
    /// player that already played other frames gives what a fresh one gives.
    Copy { player: &'a mut CopyPlayer, anchors: Option<Anchors> },
}

/// A twin as `--twin` names it, loaded and owned.
pub enum TwinSource {
    None,
    Still(Raster),
    Copy(Box<CopyPlayer>),
}

#[derive(Default)]
struct RenderProfile {
    uploads: u64,
    state: Duration,
    copy: Duration,
    upload: Duration,
    titles: Duration,
    stage: Duration,
    write: Duration,
    encode_wait: Duration,
}

impl TwinSource {
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let Some(path) = path else { return Ok(TwinSource::None) };
        if is_png(path) {
            return Ok(TwinSource::Still(load_still(path)?));
        }
        Ok(TwinSource::Copy(Box::new(CopyPlayer::load(path, TWIN_WIDTH, TWIN_HEIGHT, TWIN_SCALE))))
    }

    pub fn twin(&mut self) -> Twin<'_> {
        match self {
            TwinSource::None => Twin::None,
            TwinSource::Still(raster) => Twin::Still(raster.clone()),
            TwinSource::Copy(player) => Twin::Copy { player, anchors: None },
        }
    }
}

/// Whether `--twin` names a still image rather than a copy.
pub fn is_png(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("png")
}

pub fn load_still(path: &Path) -> Result<Raster, String> {
    let img = image::open(path).map_err(|e| format!("read twin png: {e}"))?.to_rgba8();
    let (width, height) = (img.width(), img.height());
    Ok(Raster { rgba: Arc::new(img.into_raw()), width, height, layout_ms: 0 })
}

impl Twin<'_> {
    /// The anchors film expressions read: the copy's, as last laid out.
    fn anchors(&self) -> Anchors {
        match self {
            Twin::Copy { anchors: Some(anchors), .. } => anchors.clone(),
            Twin::Copy { player, .. } => player.anchors(),
            _ => Anchors::default(),
        }
    }

    /// The window's picture, and the elements the shot's `lifts` raise off it. A still or
    /// absent twin has nothing to raise.
    fn frame(
        &mut self,
        film: &Film,
        frame: &film::Frame,
        params: &BTreeMap<String, f64>,
    ) -> Result<(Option<Raster>, Vec<Lift>), String> {
        let anchors = self.anchors();
        match self {
            Twin::None => Ok((None, Vec::new())),
            Twin::Still(raster) => Ok((Some(raster.clone()), Vec::new())),
            Twin::Copy { player, .. } => {
                let script = script_at(film, frame.t, params, &anchors).map_err(|e| e.to_string())?;
                let (names, heights): (Vec<String>, Vec<f64>) = frame
                    .lifts
                    .iter()
                    .filter(|l| l.height > MIN_LIFT)
                    .map(|l| (l.anchor.clone(), l.height))
                    .unzip();
                if names.is_empty() {
                    return Ok((Some(player.frame(frame, &script)), Vec::new()));
                }
                let split = player.frame_lifted(frame, &script, &names)?;
                let lifts = split
                    .layers
                    .iter()
                    .zip(heights)
                    // An element that is not on screen has no box.
                    .filter(|(layer, _)| layer.border_box[2] > layer.border_box[0])
                    .map(|(layer, height)| cut_out(layer, height))
                    .collect();
                Ok((Some(split.window), lifts))
            }
        }
    }

    fn copy_profile(&self) -> CopyProfile {
        match self {
            Twin::Copy { player, .. } => player.profile,
            _ => CopyProfile::default(),
        }
    }
}

/// A lift lower than this, in pt, is drawn as part of the window.
const MIN_LIFT: f64 = 0.05;
/// Room kept round a raised element for what it paints outside its box, in copy pt.
const LIFT_MARGIN: f64 = 24.0;

/// Where to cut a raised element out of its full-size layer: `[x, y, width, height]` in
/// device px, with even sides.
fn lift_crop(border_box: [f64; 4], width: u32, height: u32) -> [u32; 4] {
    let margin = LIFT_MARGIN * f64::from(TWIN_SCALE);
    let edge = |v: f64, max: u32| v.clamp(0.0, f64::from(max)) as u32;
    let x = edge((border_box[0] - margin).floor(), width - 2);
    let y = edge((border_box[1] - margin).floor(), height - 2);
    let w = (edge((border_box[2] + margin).ceil(), width).saturating_sub(x).max(2) + 1) & !1;
    let h = (edge((border_box[3] + margin).ceil(), height).saturating_sub(y).max(2) + 1) & !1;
    [x, y, w.min(width - x), h.min(height - y)]
}

fn cut_out(layer: &LiftedLayer, height: f64) -> Lift {
    let raster = &layer.raster;
    let [x, y, w, h] = lift_crop(layer.border_box, raster.width, raster.height);
    let rgba = (y..y + h)
        .flat_map(|row| {
            let at = ((row * raster.width + x) * 4) as usize;
            &raster.rgba[at..at + w as usize * 4]
        })
        .copied()
        .collect();
    Lift { rgba, origin: [x, y], size: [w, h], border_box: layer.border_box, height }
}

pub const TWIN_WIDTH: u32 = 1440;
pub const TWIN_HEIGHT: u32 = 900;
pub const TWIN_SCALE: f32 = 2.0;
pub(crate) const STAGE_MSAA: u32 = 4;

/// What a render its caller stopped fails with.
pub const STOPPED: &str = "the render was stopped";

/// What a render tells its caller while it runs.
pub struct RenderHooks<'a> {
    /// After each frame is written: frames done and of how many. False stops the render.
    pub frame: &'a mut dyn FnMut(u64, u64) -> bool,
    /// A line `studio render` prints to stderr, without its newline.
    pub note: &'a mut dyn FnMut(&str),
}

impl RenderHooks<'_> {
    /// Hooks that say nothing and never stop the render, for `f` to render with.
    pub fn quiet<R>(f: impl FnOnce(RenderHooks) -> R) -> R {
        f(RenderHooks { frame: &mut |_, _| true, note: &mut |_| {} })
    }
}

pub struct Rendered {
    pub frames: u64,
    /// Frames taken from an earlier render's cache instead of being drawn and encoded.
    pub reused: u64,
    pub seconds: f64,
    /// The `STUDIO_RENDER_PROFILE` summary, printed after the result line.
    pub profile: Option<String>,
}

/// The line `studio render` prints when it is done, without its newline.
pub fn rendered_line(frames: u64, seconds: f64, out: &str) -> String {
    format!("rendered {frames} frame{} in {seconds:.1}s to {out}", if frames == 1 { "" } else { "s" })
}

/// The `ffmpeg` this render spawned. Unless it finished, dropping it kills that process
/// and removes what it wrote, so a render that fails or is stopped leaves no file that
/// looks complete.
struct Encoder {
    child: Child,
    out: PathBuf,
    finished: bool,
}

impl Encoder {
    /// Run `ffmpeg` with `args`, which write `out`.
    fn spawn(args: Vec<String>, out: PathBuf, stdin: Stdio) -> Result<Encoder, String> {
        let child = Command::new("ffmpeg").args(args).stdin(stdin).spawn()
            .map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
        Ok(Encoder { child, out, finished: false })
    }

    /// Wait for it to write its file. Close its stdin first.
    fn finish(&mut self) -> Result<(), String> {
        let status = self.child.wait().map_err(|e| format!("wait ffmpeg: {e}"))?;
        if !status.success() { return Err(format!("ffmpeg exited with {status}")); }
        self.finished = true;
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // `ffmpeg` can be a launcher, as Chocolatey's and Scoop's are: killing it alone would
        // leave the real one writing the file. Its children go first, while it still runs.
        #[cfg(windows)]
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &self.child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Windows won't remove a file until the process that had it open is fully gone, which
        // can be a moment after it was killed.
        for _ in 0..100 {
            match std::fs::remove_file(&self.out) {
                Err(e) if cfg!(windows) && e.kind() != std::io::ErrorKind::NotFound => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                _ => break,
            }
        }
    }
}

/// Files a render made, removed when it is dropped unless kept.
#[derive(Default)]
struct Scratch {
    files: Vec<PathBuf>,
    keep: bool,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.keep {
            for f in &self.files {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

/// A temp path for a render's sound mix: one per render, so renders in one process (jobs
/// in `studio serve`) don't share it.
fn mix_path() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("studio-render-{}-{n}.wav", std::process::id()))
}

pub fn run(args: &[String]) {
    if let Err(error) = run_result(args) {
        eprintln!("render: {error}");
        std::process::exit(1);
    }
}

fn run_result(args: &[String]) -> Result<(), String> {
    if args.len() < 2 { return Err("usage: studio render <film.json> <out> [options]".into()); }
    let args = parse_args(args)?;
    let source = std::fs::read_to_string(&args.film).map_err(|e| format!("read {}: {e}", args.film.display()))?;
    let film = Film::from_json(&source).map_err(|e| e.to_string())?;
    let mut twin = None;
    let (twin_slot, twin_path) = (&mut twin, args.twin.clone());
    let rendered = render_film(
        &film,
        &args,
        move || Ok(twin_slot.insert(TwinSource::load(twin_path.as_deref())?).twin()),
        RenderHooks {
            frame: &mut |done, of| {
                eprint!("\rrender frame {done}/{of}");
                if done == of {
                    eprintln!();
                }
                true
            },
            note: &mut |line| eprintln!("{line}"),
        },
    )?;
    println!("{}", rendered_line(rendered.frames, rendered.seconds, &args.out.display().to_string()));
    if let Some(profile) = rendered.profile {
        eprintln!("{profile}");
    }
    Ok(())
}

/// Everything one frame's stage pass reads.
pub(crate) struct Inputs {
    pub(crate) state: StageState,
    pub(crate) twin: Option<Raster>,
    pub(crate) lifts: Vec<Lift>,
    pub(crate) rain: Rain,
    pub(crate) titles: Vec<TitleState>,
}

/// Works out each frame of one render and draws it on the stage.
struct Frames<'a> {
    film: &'a Film,
    params: &'a BTreeMap<String, f64>,
    rainfall: Rainfall,
    size: (u32, u32),
    pass: Pass,
    transparent: bool,
    /// The twin and titles the stage holds.
    uploaded: Option<Arc<Vec<u8>>>,
    titles_key: Option<String>,
    profile: RenderProfile,
    profile_frames: bool,
}

impl Frames<'_> {
    /// Play the film and its copy at one frame. Frames must be asked for in order, since
    /// the film reads the anchors the copy last laid out.
    fn inputs(&mut self, twin: &mut Twin, frame_index: u64) -> Result<Inputs, String> {
        let t = frame_index as f64 / FPS as f64;
        let state_start = Instant::now();
        let frame = state_at(self.film, t, self.params, &twin.anchors()).map_err(|e| e.to_string())?;
        let state_elapsed = state_start.elapsed();
        self.profile.state += state_elapsed;
        let copy_start = Instant::now();
        let (raster, lifts) = twin.frame(self.film, &frame, self.params)?;
        let copy_elapsed = copy_start.elapsed();
        self.profile.copy += copy_elapsed;
        if self.profile_frames {
            let (state_ms, copy_ms) = (state_elapsed.as_secs_f64() * 1000.0, copy_elapsed.as_secs_f64() * 1000.0);
            eprintln!("profile frame {frame_index}: stateMs={state_ms:.2} copyMs={copy_ms:.2}");
        }
        let rain = self.rainfall.frame(frame_index, frame.rain, frame.get("window.lift"), &lifts);
        let state = StageState { transparent: self.transparent, ..StageState::from(&frame) };
        Ok(Inputs { state, twin: raster, lifts, rain, titles: frame.titles })
    }

    fn draw(&mut self, stage: &mut Stage, inputs: Inputs) -> Result<Vec<u8>, String> {
        let Inputs { state, twin, lifts, rain, titles } = inputs;
        let (width, height) = self.size;
        let mut upload_ms = 0.0;
        // The player hands back the same buffer while the copy is unchanged; upload only new ones.
        if let Some(raster) = twin
            // By value: splitting off raised elements composes a new buffer every frame.
            && self.uploaded.as_ref() != Some(&raster.rgba)
        {
            let upload_start = Instant::now();
            stage.set_twin(&raster.rgba, raster.width, raster.height).map_err(|e| e.to_string())?;
            let upload_elapsed = upload_start.elapsed();
            upload_ms = upload_elapsed.as_secs_f64() * 1000.0;
            self.profile.upload += upload_elapsed;
            self.profile.uploads += 1;
            self.uploaded = Some(raster.rgba);
        }
        // Every frame, so a reused stage does not keep another render's.
        stage.set_rain(rain).map_err(|e| e.to_string())?;
        let lift_start = Instant::now();
        stage.set_lifts(lifts).map_err(|e| e.to_string())?;
        self.profile.upload += lift_start.elapsed();
        let titles_start = Instant::now();
        let key = crate::titles::key(&titles, width, height);
        if self.titles_key.as_ref() != Some(&key) {
            let raster = crate::titles::render(&titles, width, height);
            stage.set_titles(raster.as_ref().map(|r| r.rgba.as_slice())).map_err(|e| e.to_string())?;
            self.titles_key = Some(key);
        }
        self.profile.titles += titles_start.elapsed();
        let stage_start = Instant::now();
        let pixels = stage.render_pass(&state, self.pass).map_err(|e| e.to_string());
        let stage_elapsed = stage_start.elapsed();
        self.profile.stage += stage_elapsed;
        if self.profile_frames {
            let stage_ms = stage_elapsed.as_secs_f64() * 1000.0;
            eprintln!("profile frame {}: uploadMs={upload_ms:.2} stageMs={stage_ms:.2}", state.frame);
        }
        pixels
    }
}

/// What the render cache holds apart: everything all frames of a render share.
fn cache_kind(plan: &EncodePlan, args: &RenderArgs, adapter: &str) -> Result<Key, String> {
    let version = Command::new("ffmpeg").arg("-version").stdin(Stdio::null()).output()
        .map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
    let mut key = Key::new("render.segment");
    key.bytes(&version.stdout).str(adapter);
    key.str(&segment_args(plan, Path::new("segment")).join("\n"));
    key.str(&format!("{:?}", (args.taps, STAGE_MSAA, args.software, args.pass)));
    Ok(key)
}

/// Encode the video in segments, taking the ones an earlier render left in `dir`, then
/// join them with the sound. Gives how many frames were reused.
#[allow(clippy::too_many_arguments)]
fn encode_reusing(
    dir: &Path,
    plan: &EncodePlan,
    args: &RenderArgs,
    stage: &mut Stage,
    twin: &mut Twin,
    frames: &mut Frames,
    (first, count): (u64, u64),
    on_frame: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<u64, String> {
    let ext = if plan.prores { "mov" } else { "mp4" };
    let mut segments = Segments::open(dir, ext, cache_kind(plan, args, stage.adapter())?)?;
    let mut hasher = FrameHasher::default();
    // Encoders still writing, each with where its segment goes. One may finish while the
    // next segment is drawn.
    let mut pending: VecDeque<(Encoder, PathBuf)> = VecDeque::new();
    let settle = |(mut encoder, path): (Encoder, PathBuf), profile: &mut RenderProfile| -> Result<(), String> {
        let wait_start = Instant::now();
        encoder.finish()?;
        profile.encode_wait += wait_start.elapsed();
        if let Err(e) = std::fs::rename(&encoder.out, &path) {
            let _ = std::fs::remove_file(&encoder.out);
            // Another render may have made the same segment first.
            if !path.is_file() { return Err(format!("write {}: {e}", path.display())); }
        }
        Ok(())
    };

    let mut paths = Vec::new();
    let (mut done, mut reused) = (0, 0);
    let end = first + count;
    let mut start = first;
    while start < end {
        let stop = ((start / SEGMENT_FRAMES + 1) * SEGMENT_FRAMES).min(end);
        let mut inputs = Vec::new();
        let mut hashes = Vec::new();
        for index in start..stop {
            let mut frame = frames.inputs(twin, index)?;
            hashes.push(hasher.hash(&mut frame));
            inputs.push(frame);
        }
        let path = segments.path(&hashes);
        if segments.hit(&path) {
            for _ in start..stop {
                reused += 1;
                done += 1;
                if !on_frame(done, count) { return Err(STOPPED.into()); }
            }
        } else {
            let partial = segments.partial();
            let mut encoder = Encoder::spawn(segment_args(plan, &partial), partial, Stdio::piped())?;
            let mut stdin = encoder.child.stdin.take().ok_or("ffmpeg stdin")?;
            for frame in inputs {
                let pixels = frames.draw(stage, frame)?;
                let write_start = Instant::now();
                stdin.write_all(&pixels).map_err(|e| format!("write ffmpeg stdin: {e}"))?;
                frames.profile.write += write_start.elapsed();
                done += 1;
                if !on_frame(done, count) { return Err(STOPPED.into()); }
            }
            drop(stdin);
            pending.push_back((encoder, path.clone()));
            if pending.len() > 1 {
                settle(pending.pop_front().expect("two are pending"), &mut frames.profile)?;
            }
        }
        paths.push(path);
        start = stop;
    }
    for encoder in pending {
        settle(encoder, &mut frames.profile)?;
    }

    let list = segments.list(&paths)?;
    let _list = Scratch { files: vec![list.clone()], keep: false };
    let wait_start = Instant::now();
    Encoder::spawn(join_args(plan, &list), args.out.clone(), Stdio::null())?.finish()?;
    frames.profile.encode_wait += wait_start.elapsed();
    segments.trim();
    Ok(reused)
}

/// Render `film` as `args` say, writing `args.out`. `twin` gives what the window shows; it
/// is asked for once the stage is made.
pub fn render_film<'t>(
    film: &Film,
    args: &RenderArgs,
    twin: impl FnOnce() -> Result<Twin<'t>, String>,
    hooks: RenderHooks,
) -> Result<Rendered, String> {
    render_film_inner(film, args, None, twin, hooks)
}

/// Render on an existing stage, whose size and options must match `args`.
pub(crate) fn render_film_with_stage<'t>(
    film: &Film,
    args: &RenderArgs,
    stage: &mut Stage,
    twin: impl FnOnce() -> Result<Twin<'t>, String>,
    hooks: RenderHooks,
) -> Result<Rendered, String> {
    render_film_inner(film, args, Some(stage), twin, hooks)
}

fn render_film_inner<'t>(
    film: &Film,
    args: &RenderArgs,
    stage: Option<&mut Stage>,
    twin: impl FnOnce() -> Result<Twin<'t>, String>,
    hooks: RenderHooks,
) -> Result<Rendered, String> {
    let RenderHooks { frame: on_frame, note } = hooks;
    let params = film.resolve_params(&args.params).map_err(|e| e.to_string())?;
    let (width, height) = args.size;
    if args.transparent {
        if args.out.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            return Err("H.264 has no alpha: a transparent video needs a .mov (ProRes 4444)".into());
        }
        if args.pass != Pass::Final {
            return Err("only the final pass can be transparent".into());
        }
    }
    let mut owned = None;
    let stage = match stage {
        Some(stage) => stage,
        None => owned.insert(
            Stage::new(width, height, Options { taps: args.taps, msaa: STAGE_MSAA, software: args.software })
                .map_err(|e| e.to_string())?,
        ),
    };

    let mut twin = twin()?;
    // A reused stage may still hold another render's twin. A present twin is rewritten
    // before the first frame; none must mean the placeholder, not that twin.
    if matches!(twin, Twin::None) {
        stage.clear_twin();
    }

    let (first, frames) = if let Some(at) = args.at {
        if at < 0.0 { return Err("--at must not be negative".into()); }
        ((at * FPS as f64).round() as u64, 1)
    } else {
        frame_range(args.from, args.to, film.duration)?
    };
    let start = Instant::now();
    let ext = args.out.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let single_png = ext == "png";
    let video = ext == "mp4" || ext == "mov";
    if single_png && args.at.is_none() { return Err("a .png output needs --at".into()); }
    if ext == "mp4" && (width % 2 == 1 || height % 2 == 1) {
        return Err(format!("H.264 needs an even width and height, not {width}x{height}"));
    }

    // Video carries the film's own mix unless --audio names a WAV or --silent drops it.
    // The mix is only the rendered frames' span; a WAV from --audio runs from film time 0.
    let clip_from = first as f64 / FPS as f64;
    let clip_to = (first + frames) as f64 / FPS as f64;
    let mut scratch = Scratch::default();
    let mut mixed: Option<PathBuf> = None;
    if video && !args.silent && args.audio.is_none() {
        let started = Instant::now();
        // With the sound defaults underneath, as `studio sound` mixes: `params` holds only
        // the film's own, and synthesis alone would leave every fader up and nothing in the
        // reverb.
        let mix_params = sound::resolve_sound_params(film, &args.params);
        let mix = sound::render_film_audio_span(film, &mix_params, &twin.anchors(), clip_from, clip_to)
            .map_err(|e| e.to_string())?;
        let path = mix_path();
        scratch.files.push(path.clone());
        sound::write_wav(&path, &mix)?;
        note(&format!("mixed sound in {:.1}s", started.elapsed().as_secs_f64()));
        mixed = Some(path);
    }
    let audio = if args.silent { None } else { args.audio.clone().or_else(|| mixed.clone()) };
    let asked = Instant::now();
    let rainfall = Rainfall::prepare(film, &params, &twin.anchors(), first, frames)?;
    if rainfall.any() {
        note(&format!("worked out the rain in {:.1}s", asked.elapsed().as_secs_f64()));
    }

    let mut playback = Frames {
        film,
        params: &params,
        rainfall,
        size: (width, height),
        pass: args.pass,
        transparent: args.transparent,
        uploaded: None,
        titles_key: None,
        profile: RenderProfile::default(),
        profile_frames: std::env::var("STUDIO_RENDER_PROFILE").is_ok_and(|v| v == "frames"),
    };

    let mut written = 0u64;
    let mut reused = 0u64;
    if video {
        let plan = EncodePlan {
            width, height, seconds: frames as f64 / FPS as f64, prores: ext == "mov", alpha: args.transparent,
            from: if mixed.is_some() { 0.0 } else { clip_from },
            wav_path: audio.as_ref().map(|p| p.to_string_lossy().into_owned()),
            out_path: args.out.to_string_lossy().into_owned(),
        };
        if let Some(dir) = &args.cache {
            reused = encode_reusing(dir, &plan, args, &mut *stage, &mut twin, &mut playback, (first, frames), on_frame)?;
            written = frames;
            if reused > 0 {
                note(&format!("reused {reused} of {frames} frames from an earlier render"));
            }
        } else {
            let mut encoder = Encoder::spawn(ffmpeg_args(&plan), args.out.clone(), Stdio::piped())?;
            let mut stdin = encoder.child.stdin.take().ok_or("ffmpeg stdin")?;
            for index in 0..frames {
                let inputs = playback.inputs(&mut twin, first + index)?;
                let pixels = playback.draw(&mut *stage, inputs)?;
                let write_start = Instant::now();
                stdin.write_all(&pixels).map_err(|e| format!("write ffmpeg stdin: {e}"))?;
                playback.profile.write += write_start.elapsed();
                written += 1;
                if !on_frame(index + 1, frames) {
                    return Err(STOPPED.into());
                }
            }
            drop(stdin);
            let wait_start = Instant::now();
            encoder.finish()?;
            playback.profile.encode_wait += wait_start.elapsed();
        }
        drop(scratch);
    } else {
        // Frames written to a directory are removed again if the render stops or fails.
        let mut frames_written = Scratch::default();
        if !single_png { std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?; }
        for index in 0..frames {
            let inputs = playback.inputs(&mut twin, first + index)?;
            let pixels = playback.draw(&mut *stage, inputs)?;
            let path = if single_png { args.out.clone() } else { args.out.join(format!("{index:05}.png")) };
            let write_start = Instant::now();
            write_png(&Raster { rgba: Arc::new(pixels), width, height, layout_ms: 0 }, &path);
            playback.profile.write += write_start.elapsed();
            frames_written.files.push(path);
            written += 1;
            if !on_frame(index + 1, frames) {
                return Err(STOPPED.into());
            }
        }
        frames_written.keep = true;
    }
    let profile = playback.profile;
    let seconds = start.elapsed().as_secs_f64();
    let profile = std::env::var_os("STUDIO_RENDER_PROFILE").is_some().then(|| {
        let copy = twin.copy_profile();
        format!(
            "render profile: {{\"stateMs\":{:.2},\"copyApplies\":{},\"copyPaints\":{},\"copyMs\":{:.2},\"copyApplyMs\":{:.2},\"copyLayoutMs\":{:.2},\"copyPaintMs\":{:.2},\"uploads\":{},\"uploadMs\":{:.2},\"titlesMs\":{:.2},\"stageMs\":{:.2},\"writeMs\":{:.2},\"encodeWaitMs\":{:.2}}}",
            profile.state.as_secs_f64() * 1000.0,
            copy.applies,
            copy.paints,
            profile.copy.as_secs_f64() * 1000.0,
            copy.apply.as_secs_f64() * 1000.0,
            copy.layout.as_secs_f64() * 1000.0,
            copy.paint.as_secs_f64() * 1000.0,
            profile.uploads,
            profile.upload.as_secs_f64() * 1000.0,
            profile.titles.as_secs_f64() * 1000.0,
            profile.stage.as_secs_f64() * 1000.0,
            profile.write.as_secs_f64() * 1000.0,
            profile.encode_wait.as_secs_f64() * 1000.0,
        )
    });
    Ok(Rendered { frames: written, reused, seconds, profile })
}
