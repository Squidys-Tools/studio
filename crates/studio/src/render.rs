//! `studio render`: offline film rendering through the D3D11 stage and ffmpeg.

use film::{Anchors, Film, FPS, script_at, state_at};
use stage::{Options, Pass, Stage, StageState};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::play::{CopyPlayer, CopyProfile};
use crate::raster::{Raster, write_png};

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
    pub warp: bool,
    pub pass: Pass,
    pub params: BTreeMap<String, f64>,
}

pub struct EncodePlan {
    pub width: u32,
    pub height: u32,
    pub from: f64,
    pub seconds: f64,
    pub prores: bool,
    pub wav_path: Option<String>,
    pub out_path: String,
}

pub fn ffmpeg_args(plan: &EncodePlan) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
        "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(),
        "-s".into(), format!("{}x{}", plan.width, plan.height),
        "-r".into(), FPS.to_string(), "-i".into(), "pipe:0".into(),
    ];
    if let Some(wav) = &plan.wav_path {
        if plan.from > 0.0 { args.extend(["-ss".into(), plan.from.to_string()]); }
        args.extend(["-i".into(), wav.clone(), "-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into()]);
    } else {
        args.extend(["-map".into(), "0:v:0".into()]);
    }
    // D3D readback is already top-row-first, so unlike WebGL this chain has no vflip.
    args.extend(["-vf".into(), "scale=out_color_matrix=bt709".into()]);
    if plan.prores {
        args.extend([
            "-c:v".into(), "prores_ks".into(), "-profile:v".into(), "4".into(),
            "-pix_fmt".into(), "yuv444p10le".into(), "-bsf:v".into(),
            "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709".into(),
        ]);
        if plan.wav_path.is_some() { args.extend(["-c:a".into(), "pcm_s24le".into()]); }
    } else {
        args.extend([
            "-c:v".into(), "libx264".into(), "-preset".into(), "medium".into(), "-crf".into(), "14".into(),
            "-pix_fmt".into(), "yuv420p".into(), "-profile:v".into(), "high".into(), "-bsf:v".into(),
            "h264_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1".into(),
        ]);
        if plan.wav_path.is_some() { args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "320k".into()]); }
        args.extend(["-movflags".into(), "+faststart".into()]);
    }
    args.extend(["-t".into(), plan.seconds.to_string(), plan.out_path.clone()]);
    args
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
        warp: false, pass: Pass::Final, params: BTreeMap::new(),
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
            "--warp" => out.warp = true,
            "--silent" => out.silent = true,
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
enum Twin {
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

impl Twin {
    fn load(path: Option<&Path>) -> Result<Self, String> {
        let Some(path) = path else { return Ok(Twin::None) };
        if path.extension().and_then(|e| e.to_str()) == Some("png") {
            let img = image::open(path).map_err(|e| format!("read twin png: {e}"))?.to_rgba8();
            let (width, height) = (img.width(), img.height());
            return Ok(Twin::Still(Raster { rgba: Arc::new(img.into_raw()), width, height, layout_ms: 0 }));
        }
        Ok(Twin::Copy(Box::new(CopyPlayer::load(path, TWIN_WIDTH, TWIN_HEIGHT, TWIN_SCALE))))
    }

    /// The anchors film expressions read: the copy's, as last laid out.
    fn anchors(&self) -> Anchors {
        match self {
            Twin::Copy(player) => player.anchors(),
            _ => Anchors::default(),
        }
    }

    fn frame(&mut self, film: &Film, frame: &film::Frame, params: &BTreeMap<String, f64>) -> Result<Option<Raster>, String> {
        match self {
            Twin::None => Ok(None),
            Twin::Still(raster) => Ok(Some(raster.clone())),
            Twin::Copy(player) => {
                let script = script_at(film, frame.t, params, &player.anchors()).map_err(|e| e.to_string())?;
                Ok(Some(player.frame(frame, &script)))
            }
        }
    }

    fn copy_profile(&self) -> CopyProfile {
        match self {
            Twin::Copy(player) => player.profile,
            _ => CopyProfile::default(),
        }
    }
}

const TWIN_WIDTH: u32 = 1440;
const TWIN_HEIGHT: u32 = 900;
const TWIN_SCALE: f32 = 2.0;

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
    let params = film.resolve_params(&args.params).map_err(|e| e.to_string())?;
    let (width, height) = args.size;
    let mut stage = Stage::new(width, height, Options { taps: args.taps, msaa: 4, warp: args.warp }).map_err(|e| e.to_string())?;

    let mut twin = Twin::load(args.twin.as_deref())?;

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
    let mut mixed: Option<PathBuf> = None;
    if video && !args.silent && args.audio.is_none() {
        let started = Instant::now();
        let mix = sound::render_film_audio(&film, &params, &twin.anchors()).map_err(|e| e.to_string())?;
        let path = std::env::temp_dir().join(format!("studio-render-{}.wav", std::process::id()));
        sound::write_wav(&path, &mix)?;
        eprintln!("mixed sound in {:.1}s", started.elapsed().as_secs_f64());
        mixed = Some(path);
    }
    let audio = if args.silent { None } else { args.audio.clone().or_else(|| mixed.clone()) };

    let mut uploaded: Option<Arc<Vec<u8>>> = None;
    let mut titles_key = None;
    let mut profile = RenderProfile::default();
    let profile_frames = std::env::var("STUDIO_RENDER_PROFILE").is_ok_and(|v| v == "frames");
    let mut render_one = |stage: &mut Stage, frame_index: u64| -> Result<Vec<u8>, String> {
        let t = frame_index as f64 / FPS as f64;
        let state_start = Instant::now();
        let frame = state_at(&film, t, &params, &twin.anchors()).map_err(|e| e.to_string())?;
        let state_elapsed = state_start.elapsed();
        let state_ms = state_elapsed.as_secs_f64() * 1000.0;
        profile.state += state_elapsed;
        // The player hands back the same buffer while the copy is unchanged; upload only new ones.
        let copy_start = Instant::now();
        let raster = twin.frame(&film, &frame, &params)?;
        let copy_elapsed = copy_start.elapsed();
        let copy_ms = copy_elapsed.as_secs_f64() * 1000.0;
        profile.copy += copy_elapsed;
        let mut upload_ms = 0.0;
        if let Some(raster) = raster
            && !uploaded.as_ref().is_some_and(|last| Arc::ptr_eq(last, &raster.rgba))
        {
            let upload_start = Instant::now();
            stage.set_twin(&raster.rgba, raster.width, raster.height).map_err(|e| e.to_string())?;
            let upload_elapsed = upload_start.elapsed();
            upload_ms = upload_elapsed.as_secs_f64() * 1000.0;
            profile.upload += upload_elapsed;
            profile.uploads += 1;
            uploaded = Some(raster.rgba);
        }
        let titles_start = Instant::now();
        let key = crate::titles::key(&frame.titles, width, height);
        if titles_key.as_ref() != Some(&key) {
            let titles = crate::titles::render(&frame.titles, width, height);
            stage.set_titles(titles.as_ref().map(|r| r.rgba.as_slice())).map_err(|e| e.to_string())?;
            titles_key = Some(key);
        }
        profile.titles += titles_start.elapsed();
        let stage_start = Instant::now();
        let pixels = stage.render_pass(&StageState::from(&frame), args.pass).map_err(|e| e.to_string());
        let stage_elapsed = stage_start.elapsed();
        let stage_ms = stage_elapsed.as_secs_f64() * 1000.0;
        profile.stage += stage_elapsed;
        if profile_frames {
            eprintln!("profile frame {frame_index}: stateMs={state_ms:.2} copyMs={copy_ms:.2} uploadMs={upload_ms:.2} stageMs={stage_ms:.2}");
        }
        pixels
    };

    let mut written = 0u64;
    if video {
        let plan = EncodePlan {
            width, height, from: args.from, seconds: frames as f64 / FPS as f64, prores: ext == "mov",
            wav_path: audio.as_ref().map(|p| p.to_string_lossy().into_owned()),
            out_path: args.out.to_string_lossy().into_owned(),
        };
        let mut child = Command::new("ffmpeg").args(ffmpeg_args(&plan)).stdin(Stdio::piped()).spawn()
            .map_err(|e| format!("spawn ffmpeg on PATH: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("ffmpeg stdin")?;
        for index in 0..frames {
            let pixels = render_one(&mut stage, first + index)?;
            let write_start = Instant::now();
            stdin.write_all(&pixels).map_err(|e| format!("write ffmpeg stdin: {e}"))?;
            profile.write += write_start.elapsed();
            written += 1;
            eprint!("\rrender frame {}/{}", index + 1, frames);
        }
        drop(stdin);
        eprintln!();
        let wait_start = Instant::now();
        let status = child.wait().map_err(|e| format!("wait ffmpeg: {e}"))?;
        profile.encode_wait += wait_start.elapsed();
        if let Some(path) = &mixed { let _ = std::fs::remove_file(path); }
        if !status.success() { return Err(format!("ffmpeg exited with {status}")); }
    } else {
        if !single_png { std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?; }
        for index in 0..frames {
            let pixels = render_one(&mut stage, first + index)?;
            let path = if single_png { args.out.clone() } else { args.out.join(format!("{index:05}.png")) };
            let write_start = Instant::now();
            write_png(&Raster { rgba: Arc::new(pixels), width, height, layout_ms: 0 }, &path);
            profile.write += write_start.elapsed();
            written += 1;
            eprint!("\rrender frame {}/{}", index + 1, frames);
        }
        eprintln!();
    }
    println!("rendered {written} frame{} in {:.1}s to {}", if written == 1 { "" } else { "s" }, start.elapsed().as_secs_f64(), args.out.display());
    if std::env::var_os("STUDIO_RENDER_PROFILE").is_some() {
        let copy = twin.copy_profile();
        eprintln!(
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
        );
    }
    Ok(())
}
