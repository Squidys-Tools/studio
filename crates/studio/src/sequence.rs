//! `studio copy <in.html> <out-dir> <width> <height> <scale> --film <film.json> --frames <n>
//! --fps <fps> [--crop x,y,w,h] [--unique]`: plays a film on a copy and writes a numbered
//! PNG per frame.
//!
//! The calling thread plays and composites frames while worker threads encode and write
//! PNGs. A frame whose output pixels match an earlier frame is encoded once, and
//! `manifest.json` maps every frame to the file that holds its pixels. See "Frame sequences"
//! in docs/copy-format.md.

use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::play::CopyPlayer;
use crate::raster::{Raster, encode_png};

/// Sequence frames are scratch for scorers and contact sheets, so they trade file size for
/// encode time; see "Frame sequences" in docs/copy-format.md.
pub const COMPRESSION: png::Compression = png::Compression::Fast;

/// What happens to the file of a frame whose pixels an earlier frame already holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Duplicates {
    /// Write `NNNNN.png` for every frame, as a hard link to the first file with the same
    /// pixels (a copy where the file system has no hard links).
    Link,
    /// Write only the first frame of each distinct raster; `manifest.json` names the rest.
    Skip,
}

#[derive(Clone, Debug)]
pub struct SequenceOptions {
    pub count: u32,
    pub fps: f64,
    /// Output region in CSS px (x, y, width, height); see `device_crop`.
    pub crop: Option<[f64; 4]>,
    pub duplicates: Duplicates,
    /// Encoder threads. 0 encodes on the calling thread.
    pub workers: usize,
}

/// Counters and wall-clock phase totals for one sequence. Encode and write times are
/// summed over worker threads, so they can exceed the sequence's wall time.
#[derive(Clone, Debug, Default)]
pub struct SequenceStats {
    pub frames: u32,
    pub unique: u32,
    /// Rasterized repaints, and repaints whose recording matched the last raster.
    pub paints: u64,
    pub reused: u64,
    /// Output file size in device px, after any crop.
    pub width: u32,
    pub height: u32,
    pub play: Duration,
    pub pixels: Duration,
    pub encode: Duration,
    pub write: Duration,
    pub link: Duration,
}

struct Job {
    raster: Raster,
    path: PathBuf,
}

#[derive(Default)]
struct WorkerTotals {
    encode: Duration,
    write: Duration,
}

/// A CSS px region (x, y, width, height) as whole device px (x0, y0, x1, y1): scaled,
/// rounded outward and clamped to the frame.
pub fn device_crop(
    crop: [f64; 4],
    scale: f32,
    width: u32,
    height: u32,
) -> Result<[u32; 4], String> {
    let [x, y, w, h] = crop;
    if !crop.iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 {
        return Err(format!(
            "--crop wants x,y,width,height with a positive size, got {crop:?}"
        ));
    }
    let s = f64::from(scale);
    let x0 = (x * s).floor().clamp(0.0, f64::from(width)) as u32;
    let y0 = (y * s).floor().clamp(0.0, f64::from(height)) as u32;
    let x1 = ((x + w) * s).ceil().clamp(0.0, f64::from(width)) as u32;
    let y1 = ((y + h) * s).ceil().clamp(0.0, f64::from(height)) as u32;
    if x1 <= x0 || y1 <= y0 {
        return Err(format!(
            "--crop {crop:?} lies outside the {width}x{height} device px frame"
        ));
    }
    Ok([x0, y0, x1, y1])
}

fn crop_raster(raster: &Raster, [x0, y0, x1, y1]: [u32; 4]) -> Raster {
    if [x0, y0, x1, y1] == [0, 0, raster.width, raster.height] {
        return raster.clone();
    }
    let row = ((x1 - x0) * 4) as usize;
    let mut rgba = Vec::with_capacity(row * (y1 - y0) as usize);
    for y in y0..y1 {
        let start = ((y * raster.width + x0) * 4) as usize;
        rgba.extend_from_slice(&raster.rgba[start..start + row]);
    }
    Raster {
        rgba: Arc::new(rgba),
        width: x1 - x0,
        height: y1 - y0,
        layout_ms: raster.layout_ms,
    }
}

/// 128-bit content key of a raster: two independently seeded 64-bit hashes of its size
/// and pixels. Frames share a file only when their keys match.
fn content_key(raster: &Raster) -> u128 {
    let hash = |seed: u64| {
        foldhash::quality::FixedState::with_seed(seed).hash_one((
            raster.width,
            raster.height,
            raster.rgba.as_slice(),
        ))
    };
    (u128::from(hash(0x5354_5544_494f_0001)) << 64) | u128::from(hash(0x5354_5544_494f_0002))
}

pub fn frame_name(index: u32) -> String {
    format!("{index:05}.png")
}

/// Replace `path` with fresh bytes. The old file is removed first, so a hard link left by
/// an earlier run never carries these bytes into another frame's file.
fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    remove_if_present(path)?;
    std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("remove {}: {e}", path.display())),
        _ => Ok(()),
    }
}

fn encode_job(job: &Job, totals: &mut WorkerTotals) -> Result<(), String> {
    let start = Instant::now();
    let bytes = encode_png(&job.raster, COMPRESSION);
    let encoded = Instant::now();
    replace_file(&job.path, &bytes)?;
    totals.encode += encoded - start;
    totals.write += encoded.elapsed();
    Ok(())
}

fn worker(jobs: &Mutex<Receiver<Job>>) -> Result<WorkerTotals, String> {
    let mut totals = WorkerTotals::default();
    loop {
        // A poisoned lock means another worker panicked; that panic surfaces at join.
        let job = match jobs.lock() {
            Ok(rx) => rx.recv(),
            Err(_) => return Ok(totals),
        };
        let Ok(job) = job else { return Ok(totals) };
        encode_job(&job, &mut totals)?;
    }
}

fn manifest_json(
    files: &[u32],
    opts: &SequenceOptions,
    stats: &SequenceStats,
    crop: Option<[u32; 4]>,
) -> String {
    let crop = crop.map_or("null".to_string(), |[x0, y0, x1, y1]| {
        format!("[{x0},{y0},{},{}]", x1 - x0, y1 - y0)
    });
    let frames = files
        .iter()
        .map(|file| format!("\"{}\"", frame_name(*file)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\n  \"count\":{},\n  \"unique\":{},\n  \"fps\":{},\n  \"width\":{},\n  \"height\":{},\n  \"crop\":{},\n  \"links\":{},\n  \"frames\":[{}]\n}}\n",
        files.len(),
        stats.unique,
        opts.fps,
        stats.width,
        stats.height,
        crop,
        opts.duplicates == Duplicates::Link,
        frames
    )
}

/// Play `film` on `player` for `opts.count` frames at `opts.fps` and write them to `out`.
pub fn render_sequence(
    player: &mut CopyPlayer,
    film: &film::Film,
    scale: f32,
    out: &Path,
    opts: &SequenceOptions,
) -> Result<SequenceStats, String> {
    render_sequence_with(player, film, scale, out, opts, &mut |_, _| true)
}

/// What a sequence its caller stopped fails with.
pub const STOPPED: &str = "the sequence was stopped";

/// `render_sequence`, telling `on_frame(done, of)` as frames are played. When it answers
/// false, the sequence waits for the frames already played to be written and fails with
/// `STOPPED`, leaving no `manifest.json`.
pub fn render_sequence_with(
    player: &mut CopyPlayer,
    film: &film::Film,
    scale: f32,
    out: &Path,
    opts: &SequenceOptions,
    on_frame: &mut dyn FnMut(u32, u32) -> bool,
) -> Result<SequenceStats, String> {
    if !(opts.fps.is_finite() && opts.fps > 0.0) {
        return Err(format!("--fps must be positive, got {}", opts.fps));
    }
    std::fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    // An earlier run's manifest would describe files this run is about to replace.
    remove_if_present(&out.join("manifest.json"))?;
    let params = film
        .resolve_params(&BTreeMap::new())
        .map_err(|e| e.to_string())?;
    // Like a single `--at` frame, the film reads the anchors the copy measured at load.
    let anchors = player.anchors();
    let (paints_before, reused_before) = (player.profile.paints, player.profile.reused);
    let mut stats = SequenceStats {
        frames: opts.count,
        ..Default::default()
    };
    let mut files: Vec<u32> = Vec::with_capacity(opts.count as usize);
    let mut seen: HashMap<u128, u32> = HashMap::new();
    let mut crop = None;
    // The raster the last frame came from and its file. Holding it keeps its allocation
    // alive, so pointer equality below cannot match a reused address.
    let mut prev: Option<(Raster, u32)> = None;
    let mut totals = WorkerTotals::default();
    let mut stopped = false;

    let played = std::thread::scope(|scope| -> Result<(), String> {
        let (tx, rx): (SyncSender<Job>, Receiver<Job>) = sync_channel(opts.workers.max(1) * 2);
        let rx = Arc::new(Mutex::new(rx));
        let handles: Vec<_> = (0..opts.workers)
            .map(|_| {
                let rx = Arc::clone(&rx);
                scope.spawn(move || worker(&rx))
            })
            .collect();
        drop(rx);
        let mut send_failed = false;
        let mut first_error = None;
        for index in 0..opts.count {
            if index > 0 && !on_frame(index, opts.count) {
                stopped = true;
                break;
            }
            let play_start = Instant::now();
            let at = f64::from(index) / opts.fps;
            let frame = film::state_at(film, at, &params, &anchors).map_err(|e| e.to_string())?;
            let script = film::script_at(film, at, &params, &anchors).map_err(|e| e.to_string())?;
            let raster = player.frame(&frame, &script);
            stats.play += play_start.elapsed();
            // The player hands back the same raster while nothing on screen changed.
            if let Some((p, file)) = &prev
                && Arc::ptr_eq(&p.rgba, &raster.rgba)
            {
                files.push(*file);
                continue;
            }
            let pixels_start = Instant::now();
            let region = match (opts.crop, crop) {
                (Some(_), Some(region)) => region,
                (Some(css), None) => {
                    *crop.insert(device_crop(css, scale, raster.width, raster.height)?)
                }
                (None, _) => [0, 0, raster.width, raster.height],
            };
            let pixels = crop_raster(&raster, region);
            stats.width = pixels.width;
            stats.height = pixels.height;
            let key = content_key(&pixels);
            stats.pixels += pixels_start.elapsed();
            let file = *seen.entry(key).or_insert(index);
            if file == index {
                let job = Job {
                    raster: pixels,
                    path: out.join(frame_name(index)),
                };
                if opts.workers == 0 {
                    encode_job(&job, &mut totals)?;
                } else if tx.send(job).is_err() {
                    send_failed = true;
                    break;
                }
            }
            files.push(file);
            prev = Some((raster, file));
        }
        drop(tx);
        for handle in handles {
            match handle.join() {
                Ok(Ok(worker)) => {
                    totals.encode += worker.encode;
                    totals.write += worker.write;
                }
                Ok(Err(e)) => {
                    first_error.get_or_insert(e);
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        match first_error {
            Some(e) => Err(e),
            None if send_failed => Err("frame encoders stopped early".into()),
            None => Ok(()),
        }
    });
    played?;
    if stopped {
        return Err(STOPPED.into());
    }
    on_frame(opts.count, opts.count);
    stats.encode = totals.encode;
    stats.write = totals.write;
    stats.unique = seen.len() as u32;
    stats.paints = player.profile.paints - paints_before;
    stats.reused = player.profile.reused - reused_before;

    // Duplicates last: every file they point at is complete once the workers joined.
    let link_start = Instant::now();
    for (index, file) in files.iter().enumerate() {
        let index = index as u32;
        if *file == index {
            continue;
        }
        let path = out.join(frame_name(index));
        remove_if_present(&path)?;
        if opts.duplicates == Duplicates::Link {
            let source = out.join(frame_name(*file));
            if std::fs::hard_link(&source, &path).is_err() {
                std::fs::copy(&source, &path)
                    .map_err(|e| format!("copy {} to {}: {e}", source.display(), path.display()))?;
            }
        }
    }
    stats.link = link_start.elapsed();

    let manifest = out.join("manifest.json");
    let partial = out.join("manifest.json.partial");
    std::fs::write(&partial, manifest_json(&files, opts, &stats, crop))
        .map_err(|e| format!("write {}: {e}", partial.display()))?;
    std::fs::rename(&partial, &manifest)
        .map_err(|e| format!("write {}: {e}", manifest.display()))?;
    Ok(stats)
}

pub const USAGE: &str = "usage: studio copy <in.html> <out-dir> <width> <height> <scale> --film <film.json> --frames <n> --fps <fps> [--crop x,y,w,h] [--unique]";

pub fn parse_crop(value: &str) -> Result<[f64; 4], String> {
    let parts: Vec<f64> = value
        .split(',')
        .map(|v| {
            v.trim()
                .parse::<f64>()
                .map_err(|_| format!("--crop wants x,y,width,height in CSS px, got {value:?}"))
        })
        .collect::<Result<_, _>>()?;
    <[f64; 4]>::try_from(parts)
        .map_err(|_| format!("--crop wants x,y,width,height in CSS px, got {value:?}"))
}

/// Encoder threads: enough to keep up with playback without taking the whole machine.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1).clamp(1, 4))
}

fn run_result(args: &[String]) -> Result<String, String> {
    let start = Instant::now();
    if args.len() < 5 {
        return Err(USAGE.into());
    }
    let input = Path::new(&args[0]);
    let out = Path::new(&args[1]);
    let width: u32 = args[2]
        .parse()
        .map_err(|_| format!("bad width {:?}", args[2]))?;
    let height: u32 = args[3]
        .parse()
        .map_err(|_| format!("bad height {:?}", args[3]))?;
    let scale: f32 = args[4]
        .parse()
        .map_err(|_| format!("bad scale {:?}", args[4]))?;
    let (mut film_path, mut count, mut fps, mut crop) = (None, None, None, None);
    let mut duplicates = Duplicates::Link;
    let mut rest = args[5..].iter();
    while let Some(flag) = rest.next() {
        let mut value = || {
            rest.next()
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--film" => film_path = Some(value()?.clone()),
            "--frames" => {
                count = Some(
                    value()?
                        .parse::<u32>()
                        .map_err(|_| "--frames wants a frame count")?,
                )
            }
            "--fps" => {
                fps = Some(
                    value()?
                        .parse::<f64>()
                        .map_err(|_| "--fps wants a number")?,
                )
            }
            "--crop" => crop = Some(parse_crop(value()?)?),
            "--unique" => duplicates = Duplicates::Skip,
            other => return Err(format!("unknown option {other:?}\n{USAGE}")),
        }
    }
    let (Some(film_path), Some(count), Some(fps)) = (film_path, count, fps) else {
        return Err(USAGE.into());
    };
    let film_text =
        std::fs::read_to_string(&film_path).map_err(|e| format!("read {film_path}: {e}"))?;
    let film = film::Film::from_json(&film_text).map_err(|e| e.to_string())?;
    let req = SequenceRequest {
        copy: input.to_path_buf(),
        out: out.to_path_buf(),
        width,
        height,
        scale,
        count,
        fps,
        crop,
        duplicates,
    };
    let report = play_sequence(&req, &film, start, &mut |_, _| true)?;
    Ok(report_line(&report))
}

/// What `studio copy --frames` prints: counts, sizes in device px, and times in ms.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceReport {
    pub frames: u32,
    pub total_ms: u64,
    /// Rasterized repaints, and repaints whose recording matched the last raster.
    pub paints: u64,
    /// The copy's size in CSS px.
    pub width: u32,
    pub height: u32,
    pub reused: u64,
    /// Distinct rasters, each written once.
    pub unique: u32,
    /// The files' size in device px, after any crop.
    pub out_width: u32,
    pub out_height: u32,
    pub workers: usize,
    pub load_ms: u64,
    pub play_ms: u64,
    pub pixels_ms: u64,
    pub encode_ms: u64,
    pub write_ms: u64,
    pub link_ms: u64,
}

/// One `studio copy --frames` run: the copy, where its frames go, and how to play it.
pub struct SequenceRequest {
    pub copy: PathBuf,
    pub out: PathBuf,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub count: u32,
    pub fps: f64,
    pub crop: Option<[f64; 4]>,
    pub duplicates: Duplicates,
}

fn ms(d: Duration) -> u64 {
    d.as_millis() as u64
}

/// Load the copy, play `film` on it as `req` says and write its frames. `start` is when
/// the run began, for `totalMs` and `loadMs`; `on_frame` is told each frame, as
/// `render_sequence_with` tells it.
pub fn play_sequence(
    req: &SequenceRequest,
    film: &film::Film,
    start: Instant,
    on_frame: &mut dyn FnMut(u32, u32) -> bool,
) -> Result<SequenceReport, String> {
    let mut player = CopyPlayer::load(&req.copy, req.width, req.height, req.scale);
    let load_ms = ms(start.elapsed());
    let workers = default_workers();
    let opts = SequenceOptions {
        count: req.count,
        fps: req.fps,
        crop: req.crop,
        duplicates: req.duplicates,
        workers,
    };
    let stats = render_sequence_with(&mut player, film, req.scale, &req.out, &opts, on_frame)?;
    Ok(SequenceReport {
        frames: stats.frames,
        total_ms: ms(start.elapsed()),
        paints: stats.paints,
        width: req.width,
        height: req.height,
        reused: stats.reused,
        unique: stats.unique,
        out_width: stats.width,
        out_height: stats.height,
        workers,
        load_ms,
        play_ms: ms(stats.play),
        pixels_ms: ms(stats.pixels),
        encode_ms: ms(stats.encode),
        write_ms: ms(stats.write),
        link_ms: ms(stats.link),
    })
}

/// The line `studio copy --frames` prints for a report, without its newline.
pub fn report_line(report: &SequenceReport) -> String {
    serde_json::to_string(report).expect("a report is JSON")
}

pub fn run(args: &[String]) {
    match run_result(args) {
        Ok(line) => println!("{line}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}
