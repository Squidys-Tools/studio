//! The jobs `copy.sequence`, `render.start` and `sound.bounce`: `studio copy --frames`,
//! `studio render` and `studio sound`, running the same code, with progress per frame.
//! A cancel stops a sequence or a render between frames.

use super::frames::{
    check_time, film, film_of, frames_dir, parse_pass, read_input, write_whole,
};
use super::scratch;
use crate::reuse::Key;
use crate::render::{self, RenderArgs, RenderHooks, TwinSource};
use crate::sequence::{self, Duplicates, SequenceReport, SequenceRequest};
use api::{Failure, JobCtx, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

// ---------------------------------------------------------------- copy.sequence

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopySequenceParams {
    /// The copy's HTML, relative to the root.
    pub copy: String,
    /// The film to play on it.
    pub film: String,
    /// How many frames, the first at film time 0.
    pub frames: u32,
    /// Frames per second of film time.
    pub fps: f64,
    /// The viewport in CSS px.
    pub width: u32,
    pub height: u32,
    /// Device px per CSS px.
    pub scale: f32,
    /// The directory for `NNNNN.png` and `manifest.json`, relative to the root.
    pub out: String,
    /// Write only this region, `[x, y, width, height]` in CSS px, as `--crop`.
    #[serde(default)]
    pub crop: Option<[f64; 4]>,
    /// Write only the first frame of each distinct raster, as `--unique`.
    #[serde(default)]
    pub unique: bool,
}

/// What `studio copy --frames` prints, with `text`: that line.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CopySequence {
    pub text: String,
    #[serde(flatten)]
    pub report: SequenceReport,
}

fn copy_sequence(job: &JobCtx, p: CopySequenceParams) -> Result<CopySequence, Failure> {
    let start = Instant::now();
    let session = job.session();
    let (copy, _) = read_input(session, &p.copy)?;
    let loaded = film_of(session, &p.film)?;
    let req = SequenceRequest {
        copy,
        out: session.resolve(&p.out),
        width: p.width,
        height: p.height,
        scale: p.scale,
        count: p.frames,
        fps: p.fps,
        crop: p.crop,
        duplicates: if p.unique { Duplicates::Skip } else { Duplicates::Link },
    };
    let report = sequence::play_sequence(&req, film(&loaded), start, &mut |done, of| {
        job.progress(u64::from(done), u64::from(of))
    })?;
    Ok(CopySequence {
        text: format!("{}\n", sequence::report_line(&report)),
        report,
    })
}

// ---------------------------------------------------------------- render.start

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderParams {
    /// The film, relative to the root.
    pub film: String,
    /// `.mp4` (H.264) or `.mov` (ProRes 4444), a `.png` with `at`, or else a directory of
    /// `NNNNN.png`; relative to the root.
    pub out: String,
    /// What the window shows: a copy's HTML, played at the film's time, or a PNG.
    #[serde(default)]
    pub twin: Option<String>,
    /// `[width, height]` in px; 3840×2160 by default.
    #[serde(default)]
    pub size: Option<[u32; 2]>,
    /// Film seconds to start at; 0 by default.
    #[serde(default)]
    pub from: Option<f64>,
    /// Film seconds to stop at; the film's end by default.
    #[serde(default)]
    pub to: Option<f64>,
    /// One frame, at this film time.
    #[serde(default)]
    pub at: Option<f64>,
    /// A WAV for the video's sound instead of the film's own mix.
    #[serde(default)]
    pub audio: Option<String>,
    /// Video without a sound track.
    #[serde(default)]
    pub silent: bool,
    /// Depth-of-field taps, 1 to 256 (the default).
    #[serde(default)]
    pub taps: Option<usize>,
    /// Render on the CPU, with a software Vulkan driver, instead of the GPU.
    #[serde(default)]
    pub software: bool,
    /// One pass of each frame: `scene`, `depth`, `coc`, `dof`, `bloom` or `final`.
    #[serde(default)]
    pub pass: Option<String>,
    /// Film params to set, by name, as `--param name=value`.
    #[serde(default)]
    pub params: BTreeMap<String, f64>,
    /// Whether a video reuses what an earlier render under this root encoded, and keeps
    /// what it encodes; true by default. False renders every frame, as `--no-cache`.
    #[serde(default)]
    pub cache: Option<bool>,
}

/// What `studio render` prints, with `text`: that line.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Rendered {
    pub text: String,
    pub frames: u64,
    /// Frames of a video taken from an earlier render instead of being drawn again.
    pub reused: u64,
    pub seconds: f64,
    /// The output, as given.
    pub out: String,
}

fn render_start(job: &JobCtx, p: RenderParams) -> Result<Rendered, Failure> {
    let session = job.session();
    let loaded = film_of(session, &p.film)?;
    if let Some(t) = p.at {
        check_time(t)?;
    }
    let twin_path = p
        .twin
        .as_deref()
        .map(|name| read_input(session, name).map(|(path, _)| path))
        .transpose()?;
    let args = RenderArgs {
        film: session.resolve(&p.film),
        out: session.resolve(&p.out),
        from: p.from.unwrap_or(0.0),
        to: p.to,
        at: p.at,
        size: p.size.map_or((3840, 2160), |[w, h]| (w, h)),
        twin: twin_path.clone(),
        audio: p.audio.as_deref().map(|a| session.resolve(a)),
        silent: p.silent,
        taps: p.taps.unwrap_or(stage::math::TAPS_FULL),
        software: p.software,
        pass: parse_pass(p.pass.as_deref())?,
        params: p.params.clone(),
        cache: p.cache.unwrap_or(true).then(|| session.root().join(render::CACHE_DIR)),
    };
    // A fresh player, as `studio render` loads one: a render plays every frame in order,
    // and holding a cached player that long would keep `copy.frame` waiting.
    let mut twin = None;
    let twin_slot = &mut twin;
    let rendered = render::render_film(
        film(&loaded),
        &args,
        move || Ok(twin_slot.insert(TwinSource::load(twin_path.as_deref())?).twin()),
        RenderHooks {
            frame: &mut |done, of| job.progress(done, of),
            note: &mut |_| {},
        },
    )?;
    Ok(Rendered {
        text: format!(
            "{}\n",
            render::rendered_line(rendered.frames, rendered.seconds, &p.out)
        ),
        frames: rendered.frames,
        reused: rendered.reused,
        seconds: rendered.seconds,
        out: p.out,
    })
}

// ---------------------------------------------------------------- sound.bounce

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BounceParams {
    /// The film, relative to the root.
    pub film: String,
    /// The WAV to write, relative to the root. Without one it goes under `.scratch/api`, and
    /// a film that has not changed is not mixed again.
    #[serde(default)]
    pub out: Option<String>,
    /// A directory for each stem's WAV and the reverb return's, as `--stems`.
    #[serde(default)]
    pub stems: Option<String>,
}

/// What `studio sound` prints, with `text`: that line.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Bounced {
    pub text: String,
    /// The WAV, relative to the root unless `out` was not.
    pub path: String,
    /// Whether the file was already there from the same request.
    pub reused: bool,
    /// Seconds of sound.
    pub duration: f64,
    /// Integrated loudness in LUFS.
    pub integrated: f64,
    /// True peak in dBTP.
    pub true_peak: f64,
}

fn sound_bounce(job: &JobCtx, p: BounceParams) -> Result<Bounced, Failure> {
    let session = job.session();
    let loaded = film_of(session, &p.film)?;
    // The mix is one step; a cancel stops it only before it starts.
    if !job.progress(0, 1) {
        return Err("the bounce was stopped".into());
    }
    let mix = |out: &Path| -> Result<Bounced, Failure> {
        let stems = p.stems.as_deref().map(|s| session.resolve(s));
        let b = sound::cli::bounce(film(&loaded), &p.film, out, stems.as_deref())?;
        Ok(Bounced {
            text: format!("{}\n", sound::cli::bounce_line(&b)),
            path: String::new(),
            reused: false,
            duration: b.duration,
            integrated: b.integrated,
            true_peak: b.true_peak,
        })
    };
    let done = match &p.out {
        Some(out) => Bounced { path: out.clone(), ..mix(&session.resolve(out))? },
        None => {
            let dir = frames_dir(session)?;
            let mut key = Key::new("sound.bounce");
            key.str(&loaded.text);
            let wav = dir.join(format!("sound-{}.wav", key.hex()));
            // The facts are written last, so with them the WAV is whole. Stems go where the
            // request says, so they are written every time.
            let facts = wav.with_extension("json");
            let had = std::fs::read(&facts).ok().and_then(|b| serde_json::from_slice(&b).ok());
            match had {
                Some(done) if wav.is_file() && p.stems.is_none() => {
                    scratch::used(&wav);
                    Bounced { reused: true, ..done }
                }
                _ => {
                    let partial = dir.join(format!("sound-{}.{}.partial.wav", key.hex(), job.id));
                    let done = Bounced { path: session.film_name(&wav), ..mix(&partial)? };
                    std::fs::rename(&partial, &wav)
                        .map_err(|e| Failure::new(format!("{}: {e}", wav.display())))?;
                    write_whole(&facts, &serde_json::to_vec(&done).map_err(|e| e.to_string())?)?;
                    scratch::wrote(&dir);
                    done
                }
            }
        }
    };
    job.progress(1, 1);
    Ok(done)
}

pub fn add(r: &mut Registry) {
    r.add_job(
        "copy.sequence",
        "play a film on a copy and write a PNG per frame (`studio copy --frames`)",
        copy_sequence,
    );
    r.add_job(
        "render.start",
        "render a film through the stage to video or PNGs (`studio render`)",
        render_start,
    );
    r.add_job(
        "sound.bounce",
        "mix a film's sound to a WAV, and its stems (`studio sound`)",
        sound_bounce,
    );
}
