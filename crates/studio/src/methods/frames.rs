//! `copy.frame` and `stage.frame`: one frame as a PNG under `.scratch/api/` in the root,
//! named by a hash of everything that made it, so asking again reuses the file. Copy
//! players and stages stay loaded in the session, so scrubbing pays for their setup once.

use crate::copy::CopyRender;
use super::scratch;
use crate::copy_assets::{CopyAssets, FileStat};
use crate::play::CopyPlayer;
use crate::raster::encode_png;
use crate::render::{self, RenderArgs, RenderHooks, Twin, TWIN_HEIGHT, TWIN_SCALE, TWIN_WIDTH};
use api::{Ctx, Failure, Registry, Session};
use film::Anchors;
use film::cli::Loaded;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

// ---------------------------------------------------------------- shared

/// A path the client gave, relative to the root, that must name a file; its bytes.
pub(crate) fn read_input(session: &Session, name: &str) -> Result<(PathBuf, Vec<u8>), Failure> {
    let path = session.resolve(name);
    let bytes = std::fs::read(&path).map_err(|e| Failure::new(format!("{name}: {e}")))?;
    Ok((path, bytes))
}

/// The film named `name`, as the session has it parsed.
pub(crate) fn film_of(session: &Session, name: &str) -> Result<Arc<Loaded>, Failure> {
    let (_, loaded) = session.film(name)?;
    film::cli::need(&loaded.film).map_err(|e| Failure::new(format!("{name}: {e}")))?;
    Ok(loaded)
}

pub(crate) fn film(loaded: &Loaded) -> &film::Film {
    loaded.film.as_ref().expect("film_of checked it loads")
}

pub(crate) fn check_time(t: f64) -> Result<f64, Failure> {
    if t.is_finite() {
        Ok(t)
    } else {
        Err(Failure::new(format!("t must be a time in seconds, not {t}")))
    }
}

/// Everything that made a frame, hashed into its file name. Each part is length-prefixed,
/// so no two different lists of parts hash the same bytes.
pub(super) struct Key(Vec<u8>);

impl Key {
    pub(super) fn new(kind: &str) -> Key {
        let mut key = Key(Vec::new());
        // A new build may paint differently.
        key.str(kind).str(api::COMMIT);
        key
    }

    pub(super) fn bytes(&mut self, b: &[u8]) -> &mut Key {
        self.0.extend((b.len() as u64).to_le_bytes());
        self.0.extend(b);
        self
    }

    pub(super) fn str(&mut self, s: &str) -> &mut Key {
        self.bytes(s.as_bytes())
    }

    pub(super) fn num(&mut self, v: f64) -> &mut Key {
        self.bytes(&v.to_bits().to_le_bytes())
    }

    /// 128 bits as hex: two independently seeded hashes.
    pub(super) fn hex(&self) -> String {
        let hash = |seed: u64| {
            foldhash::quality::FixedState::with_seed(seed).hash_one(self.0.as_slice())
        };
        format!("{:016x}{:016x}", hash(0x5354_5544_494f_0003), hash(0x5354_5544_494f_0004))
    }
}

/// Where frames go: `.scratch/api/` in the root.
pub(super) fn frames_dir(session: &Session) -> Result<PathBuf, Failure> {
    let dir = session.root().join(".scratch").join("api");
    std::fs::create_dir_all(&dir).map_err(|e| Failure::new(format!("{}: {e}", dir.display())))?;
    Ok(dir)
}

/// Write `bytes` to `path` whole: to a partial file first, then renamed, so a reader never
/// sees half a file.
pub(super) fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, bytes)
        .and_then(|()| std::fs::rename(&partial, path))
        .map_err(|e| Failure::new(format!("{}: {e}", path.display())))
}


/// The asset manifest for one copy at one viewport. Resources can depend on media and
/// container queries, so the size is part of the identity just as it is for the player.
fn copy_assets(
    dir: &Path,
    path: &Path,
    html: &[u8],
    (width, height, scale): (u32, u32, f32),
) -> CopyAssets {
    let mut key = Key::new("copy.assets");
    key.str(&path.to_string_lossy()).bytes(html);
    key.num(f64::from(width)).num(f64::from(height)).num(f64::from(scale));
    CopyAssets::load(dir.join(format!("copy-assets-{}.json", key.hex())))
}

// ---------------------------------------------------------------- copy players

/// A copy's HTML, by path and size, as one cached player plays it.
#[derive(Clone, PartialEq)]
struct PlayerKey {
    path: PathBuf,
    width: u32,
    height: u32,
    scale: u32,
}

/// A local file a player loaded, with the stat that says whether it changed.
#[derive(Clone, PartialEq)]
struct AssetWatch {
    path: PathBuf,
    stat: FileStat,
}

impl AssetWatch {
    fn scan(files: Vec<PathBuf>) -> Vec<AssetWatch> {
        files
            .into_iter()
            .map(|path| AssetWatch { stat: FileStat::of(&path), path })
            .collect()
    }

    fn changed(&self) -> bool {
        FileStat::of(&self.path) != self.stat
    }
}

pub(crate) struct Player {
    /// A hash of the HTML it was loaded from; a copy changed on disk loads again.
    html: String,
    /// Stats of the assets it has fetched; when one changes on disk it loads again.
    assets: Vec<AssetWatch>,
    pub(crate) player: CopyPlayer,
    /// The anchors the copy measured at load, which `studio copy --at` and `studio render
    /// --at` give the film, so a player that played other frames still gives their frame.
    pub(crate) anchors: Anchors,
}

/// Work for a player's thread.
type Task = Box<dyn FnOnce(&mut Option<Player>) + Send>;

/// The session's copy players, by (copy, width, height, scale). A Blitz document cannot
/// move between threads, so each player lives on a thread of its own and work is sent to
/// it. Each holds a laid-out document and its last rasters, so only the last `PLAYERS`
/// used are kept; dropping one's sender ends its thread.
#[derive(Default)]
pub struct Players {
    slots: Mutex<VecDeque<(PlayerKey, mpsc::Sender<Task>)>>,
    loads: Arc<AtomicU64>,
}

const PLAYERS: usize = 4;

fn panic_text(panic: &(dyn std::any::Any + Send), what: &str) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| format!("the {what} panicked"))
}

impl Players {
    /// How many times a player was loaded, for tests to tell a cached one from a new one.
    pub fn loads(&self) -> u64 {
        self.loads.load(Ordering::SeqCst)
    }

    /// Run `f` on the player for this copy and size, on its thread, loading it first if
    /// there is none or its HTML changed. Other copies' players stay usable while it runs.
    pub(crate) fn with<T: Send + 'static>(
        &self,
        path: &Path,
        html: &[u8],
        (width, height, scale): (u32, u32, f32),
        f: impl FnOnce(&mut Player) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let key = PlayerKey {
            path: path.to_path_buf(),
            width,
            height,
            scale: scale.to_bits(),
        };
        let tx = {
            let mut slots = self.slots.lock().unwrap();
            let tx = match slots.iter().position(|(k, _)| *k == key) {
                Some(i) => slots.remove(i).unwrap().1,
                None => {
                    let (tx, rx) = mpsc::channel::<Task>();
                    std::thread::Builder::new()
                        .name(format!("copy player {}", path.display()))
                        .spawn(move || {
                            let mut player = None;
                            for task in rx {
                                task(&mut player);
                            }
                        })
                        .map_err(|e| Failure::new(format!("start a copy player: {e}")))?;
                    tx
                }
            };
            slots.push_back((key, tx.clone()));
            while slots.len() > PLAYERS {
                slots.pop_front();
            }
            tx
        };
        let hash = Key::new("html").bytes(html).hex();
        let path = path.to_path_buf();
        let loads = self.loads.clone();
        let (done, answer) = mpsc::channel();
        let task: Task = Box::new(move |slot: &mut Option<Player>| {
            let out = catch_unwind(AssertUnwindSafe(|| {
                if slot.as_ref().is_none_or(|p| {
                    p.html != hash || p.assets.iter().any(AssetWatch::changed)
                }) {
                    // Let the old document go before loading the new one.
                    drop(slot.take());
                    let player = CopyPlayer::load(&path, width, height, scale);
                    loads.fetch_add(1, Ordering::SeqCst);
                    let anchors = player.anchors();
                    let assets = AssetWatch::scan(player.asset_files());
                    *slot = Some(Player { html: hash, assets, player, anchors });
                }
                let out = f(slot.as_mut().unwrap());
                if let Some(player) = slot.as_mut() {
                    // Playback can make the document fetch more files; watch those too.
                    player.assets = AssetWatch::scan(player.player.asset_files());
                }
                out
            }));
            let out = out.unwrap_or_else(|panic| {
                // A player that panicked mid-frame is in no known state; load it again.
                *slot = None;
                Err(Failure::new(panic_text(panic.as_ref(), "copy player")))
            });
            let _ = done.send(out);
        });
        tx.send(task)
            .map_err(|_| Failure::new("the copy player stopped"))?;
        answer
            .recv()
            .map_err(|_| Failure::new("the copy player stopped"))?
    }
}

/// The film's frame and script at `t` on a cached player, as `studio copy --at` plays it.
fn play_at(film: &film::Film, t: f64, p: &mut Player) -> Result<CopyRender, Failure> {
    let params = film.resolve_params(&BTreeMap::new()).map_err(|e| e.to_string())?;
    let frame = film::state_at(film, t, &params, &p.anchors).map_err(|e| e.to_string())?;
    let script = film::script_at(film, t, &params, &p.anchors).map_err(|e| e.to_string())?;
    Ok(p.player.frame_layers(&frame, &script))
}

// ---------------------------------------------------------------- stages

/// Everything `Stage::new` takes, as one cached stage renders with it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct StageKey {
    width: u32,
    height: u32,
    taps: usize,
    msaa: u32,
    software: bool,
}

#[derive(Default)]
struct StageSlot {
    stage: Option<stage::Stage>,
}

/// The session's stages, by (width, height, taps, msaa, software). A stage may move between
/// threads but renders one frame at a time, so each has a mutex: one caller at a time, on
/// whatever thread that caller is. Each stage holds a device, shaders and render targets,
/// so only the last `STAGES` used are kept.
#[derive(Default)]
pub struct Stages {
    slots: Mutex<VecDeque<(StageKey, Arc<Mutex<StageSlot>>)>>,
    creations: AtomicU64,
}

const STAGES: usize = 2;

impl Stages {
    /// How many times a stage was made, for tests to tell a cached one from a new one.
    pub fn creations(&self) -> u64 {
        self.creations.load(Ordering::SeqCst)
    }

    /// Run `f` on the stage for these options, making it first if there is none. An error
    /// or panic drops it: render errors do not say which stage call failed, so it may be
    /// mid-pass and the next call makes a new one.
    pub(crate) fn with<T>(
        &self,
        (width, height, taps, msaa, software): (u32, u32, usize, u32, bool),
        f: impl FnOnce(&mut stage::Stage) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let key = StageKey { width, height, taps, msaa, software };
        let (slot, evicted) = {
            let mut slots = self.slots.lock().unwrap();
            let slot = match slots.iter().position(|(k, _)| *k == key) {
                Some(i) => slots.remove(i).unwrap().1,
                None => Arc::new(Mutex::new(StageSlot::default())),
            };
            slots.push_back((key, slot.clone()));
            let mut evicted = Vec::new();
            while slots.len() > STAGES {
                if let Some((_, slot)) = slots.pop_front() {
                    evicted.push(slot);
                }
            }
            (slot, evicted)
        };
        drop(evicted);

        let mut slot = slot.lock().unwrap();
        let out = catch_unwind(AssertUnwindSafe(|| -> Result<T, Failure> {
            if slot.stage.is_none() {
                slot.stage = Some(
                    stage::Stage::new(width, height, stage::Options { taps, msaa, software })
                        .map_err(|e| Failure::new(e.to_string()))?,
                );
                self.creations.fetch_add(1, Ordering::SeqCst);
            }
            f(slot.stage.as_mut().unwrap())
        }));
        let out = match out {
            Ok(out) => out,
            Err(panic) => Err(Failure::new(panic_text(panic.as_ref(), "stage"))),
        };
        if out.is_err() {
            slot.stage = None;
        }
        out
    }
}

// ---------------------------------------------------------------- copy.frame

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyFrameParams {
    /// The copy's HTML, relative to the root.
    pub copy: String,
    /// A film to play on the copy. Without one, the copy as it loads.
    #[serde(default)]
    pub film: Option<String>,
    /// Film time in seconds; 0 by default. Needs a film.
    #[serde(default)]
    pub t: Option<f64>,
    /// The viewport in CSS px.
    pub width: u32,
    pub height: u32,
    /// Device px per CSS px.
    pub scale: f32,
}

/// An anchor's boxes in device px, as `boxes.json` has them.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnchorBox {
    pub name: String,
    pub id: u16,
    /// `[x0, y0, x1, y1]` from sub-pixel layout.
    pub border_box: [f64; 4],
    /// The clip its ancestors apply, `[x0, y0, x1, y1]`.
    pub clip: [f64; 4],
}

/// `boxes.json`: the frame's size in device px, its anchors in paint order, and the
/// `[kind, x0, y0, x1, y1]` regions `twin diff` reads.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CopyBoxes {
    pub width: u32,
    pub height: u32,
    pub anchors: Vec<AnchorBox>,
    pub regions: Vec<(String, u32, u32, u32, u32)>,
}

impl CopyBoxes {
    fn of(copy: &CopyRender) -> CopyBoxes {
        CopyBoxes {
            width: copy.width,
            height: copy.height,
            anchors: copy
                .anchors
                .iter()
                .map(|a| AnchorBox {
                    name: a.name.clone(),
                    id: a.id,
                    border_box: a.border_box,
                    clip: a.clip,
                })
                .collect(),
            regions: copy.regions.clone(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CopyFrame {
    pub text: String,
    /// The PNG, relative to the root: the copy's color layer, as `studio copy` writes
    /// `color.png`.
    pub path: String,
    /// Its size in device px.
    pub width: u32,
    pub height: u32,
    pub boxes: CopyBoxes,
    /// Whether the file was already there from the same request.
    pub reused: bool,
}

pub(super) fn frame_text(reused: bool, path: &str) -> String {
    format!("{} {path}\n", if reused { "reused" } else { "wrote" })
}

fn copy_frame(cx: &Ctx, p: CopyFrameParams) -> Result<CopyFrame, Failure> {
    let session = cx.session;
    if p.width == 0 || p.height == 0 {
        return Err("width and height must be at least 1 CSS px".into());
    }
    if !(p.scale.is_finite() && p.scale > 0.0) {
        return Err(Failure::new(format!("scale must be positive, not {}", p.scale)));
    }
    let (path, html) = read_input(session, &p.copy)?;
    let film = match &p.film {
        Some(name) => Some(film_of(session, name)?),
        None if p.t.is_some() => return Err("t needs a film to play".into()),
        None => None,
    };
    let t = check_time(p.t.unwrap_or(0.0))?;
    let dir = frames_dir(session)?;
    let assets = copy_assets(&dir, &path, &html, (p.width, p.height, p.scale));
    let key_for = |fingerprint: &str| {
        let mut key = Key::new("copy.frame");
        key.str(&path.to_string_lossy()).bytes(&html);
        key.str(fingerprint);
        key.num(f64::from(p.width)).num(f64::from(p.height)).num(f64::from(p.scale));
        match &film {
            Some(loaded) => key.str(&loaded.text).num(t),
            None => key.str(""),
        };
        key
    };
    let paths_for = |key: &Key| {
        let name = format!("copy-{}", key.hex());
        let png = dir.join(format!("{name}.png"));
        let sidecar = dir.join(format!("{name}.json"));
        let rel = session.film_name(&png);
        (png, sidecar, rel)
    };
    let mut key = key_for(assets.fingerprint());
    let (mut png, mut sidecar, mut rel) = paths_for(&key);

    // The sidecar is written last, so with it the PNG is whole. Without a complete asset
    // list there may be dependencies this key has never included, so there is no reuse.
    if assets.complete()
        && let Some(boxes) = std::fs::read(&sidecar)
            .ok()
            .and_then(|b| serde_json::from_slice::<CopyBoxes>(&b).ok())
        && png.is_file()
    {
        scratch::used(&png);
        return Ok(CopyFrame {
            text: frame_text(true, &rel),
            path: rel,
            width: boxes.width,
            height: boxes.height,
            boxes,
            reused: true,
        });
    }
    let (copy, loaded_assets) = match &film {
        Some(loaded) => {
            let loaded = loaded.clone();
            let players = session.extra::<Players>();
            players.with(&path, &html, (p.width, p.height, p.scale), move |player| {
                let copy = play_at(self::film(&loaded), t, player)?;
                Ok((copy, player.player.asset_files()))
            })?
        }
        None => crate::copy::render_with_assets(&path, p.width, p.height, p.scale),
    };
    let updated = assets.update(loaded_assets);
    if updated.fingerprint() != assets.fingerprint() {
        key = key_for(updated.fingerprint());
        (png, sidecar, rel) = paths_for(&key);
    }
    let boxes = CopyBoxes::of(&copy);
    write_whole(&png, &encode_png(&copy.color, png::Compression::Fast))?;
    write_whole(&sidecar, &serde_json::to_vec(&boxes).map_err(|e| e.to_string())?)?;
    scratch::wrote(&dir);
    Ok(CopyFrame {
        text: frame_text(false, &rel),
        path: rel,
        width: copy.width,
        height: copy.height,
        boxes,
        reused: false,
    })
}

// ---------------------------------------------------------------- stage.frame

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StageFrameParams {
    /// The film, relative to the root.
    pub film: String,
    /// Film time in seconds; the frame nearest it, as `studio render --at` takes it.
    pub t: f64,
    /// `[width, height]` in px.
    pub size: [u32; 2],
    /// What the window shows: a copy's HTML, played at the film's time, or a PNG.
    /// Without one, the dead-glass placeholder.
    #[serde(default)]
    pub twin: Option<String>,
    /// One pass of the frame: `scene`, `depth`, `coc`, `dof`, `bloom` or `final` (the
    /// default).
    #[serde(default)]
    pub pass: Option<String>,
    /// Depth-of-field taps, 1 to 256 (the default).
    #[serde(default)]
    pub taps: Option<usize>,
    /// Render on the CPU, with a software Vulkan driver, instead of the GPU.
    #[serde(default)]
    pub software: bool,
    /// Film params to set, by name, as `--param name=value`.
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct StageFrame {
    pub text: String,
    /// The PNG, relative to the root.
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Whether the file was already there from the same request.
    pub reused: bool,
}

pub(crate) fn parse_pass(pass: Option<&str>) -> Result<stage::Pass, Failure> {
    match pass {
        None => Ok(stage::Pass::Final),
        Some(name) => stage::Pass::parse(name).ok_or_else(|| {
            Failure::new(format!(
                "no pass `{name}`: scene, depth, coc, dof, bloom or final"
            ))
        }),
    }
}

fn stage_frame(cx: &Ctx, p: StageFrameParams) -> Result<StageFrame, Failure> {
    let session = cx.session;
    let t = check_time(p.t)?;
    let pass = parse_pass(p.pass.as_deref())?;
    let loaded = film_of(session, &p.film)?;
    let twin = p.twin.as_deref().map(|name| read_input(session, name)).transpose()?;
    let taps = p.taps.unwrap_or(stage::math::TAPS_FULL);
    let [width, height] = p.size;
    let dir = frames_dir(session)?;
    let twin_assets = match &twin {
        Some((path, bytes)) if !render::is_png(path) => Some(copy_assets(
            &dir,
            path,
            bytes,
            (TWIN_WIDTH, TWIN_HEIGHT, TWIN_SCALE),
        )),
        _ => None,
    };
    let key_for = |fingerprint: &str| {
        let mut key = Key::new("stage.frame");
        key.str(&loaded.text).num(t).num(f64::from(width)).num(f64::from(height));
        match &twin {
            Some((path, bytes)) => {
                key.str(&path.to_string_lossy()).bytes(bytes).str(fingerprint);
            }
            None => {
                key.str("");
            }
        };
        key.str(p.pass.as_deref().unwrap_or("final")).num(taps as f64).num(f64::from(u8::from(p.software)));
        for (name, value) in &p.params {
            key.str(name).num(*value);
        }
        key
    };
    let paths_for = |key: &Key| {
        let png = dir.join(format!("stage-{}.png", key.hex()));
        let rel = session.film_name(&png);
        (png, rel)
    };
    let fingerprint = twin_assets.as_ref().map(|assets| assets.fingerprint()).unwrap_or("");
    let mut key = key_for(fingerprint);
    let initial_name = format!("stage-{}", key.hex());
    let (mut png, mut rel) = paths_for(&key);
    let assets_complete = twin_assets.as_ref().is_none_or(|assets| assets.complete());
    if assets_complete && png.is_file() {
        scratch::used(&png);
        return Ok(StageFrame { text: frame_text(true, &rel), path: rel, width, height, reused: true });
    }

    // `studio render <film> <out.png> --at t`, into a partial file renamed when whole.
    let partial = dir.join(format!("{initial_name}.partial.png"));
    let args = RenderArgs {
        film: session.resolve(&p.film),
        out: partial.clone(),
        from: 0.0,
        to: None,
        at: Some(t),
        size: (width, height),
        twin: None,
        audio: None,
        silent: true,
        taps,
        software: p.software,
        pass,
        params: p.params.clone(),
    };
    let stage_key = (width, height, taps, render::STAGE_MSAA, p.software);
    let stages = session.extra::<Stages>();
    let mut loaded_assets = None;
    match &twin {
        None => {
            stages.with(stage_key, |stage| {
                RenderHooks::quiet(|hooks| {
                    render::render_film_with_stage(film(&loaded), &args, stage, || Ok(Twin::None), hooks)
                })?;
                Ok(())
            })?;
        }
        Some((path, _)) if render::is_png(path) => {
            let still = render::load_still(path)?;
            stages.with(stage_key, |stage| {
                RenderHooks::quiet(|hooks| {
                    render::render_film_with_stage(film(&loaded), &args, stage, move || {
                        Ok(Twin::Still(still))
                    }, hooks)
                })?;
                Ok(())
            })?;
        }
        Some((path, html)) => {
            let players = session.extra::<Players>();
            let film_loaded = loaded.clone();
            let files = players.with(path, html, (TWIN_WIDTH, TWIN_HEIGHT, TWIN_SCALE), move |p| {
                let twin = Twin::Copy { player: &mut p.player, anchors: Some(p.anchors.clone()) };
                stages.with(stage_key, move |stage| {
                    RenderHooks::quiet(|hooks| {
                        render::render_film_with_stage(film(&film_loaded), &args, stage, move || {
                            Ok(twin)
                        }, hooks)
                    })?;
                    Ok(())
                })?;
                Ok(p.player.asset_files())
            })?;
            loaded_assets = Some(files);
        }
    }
    if let (Some(assets), Some(files)) = (twin_assets.as_ref(), loaded_assets) {
        let before = assets.fingerprint().to_string();
        let updated = assets.update(files);
        if updated.fingerprint() != before.as_str() {
            key = key_for(updated.fingerprint());
            (png, rel) = paths_for(&key);
        }
    }
    std::fs::rename(&partial, &png).map_err(|e| Failure::new(format!("{}: {e}", png.display())))?;
    scratch::wrote(&dir);
    Ok(StageFrame { text: frame_text(false, &rel), path: rel, width, height, reused: false })
}

pub fn add(r: &mut Registry) {
    r.add(
        "copy.frame",
        "one frame of a copy, at a film time, as a PNG under .scratch/api",
        copy_frame,
    );
    r.add(
        "stage.frame",
        "one film frame from the stage, or one pass of it, as a PNG under .scratch/api",
        stage_frame,
    );
}
