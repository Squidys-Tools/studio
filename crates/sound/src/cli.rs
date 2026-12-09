use crate::{render_film_audio, write_wav};
use film::{Anchors, Film};
use std::collections::BTreeMap;
use std::path::Path;

const USAGE: &str = "usage: studio sound <film.json> <out.wav> [--stems <dir>]\n       studio sound compare <ref.wav|ref-dir> <cand.wav|cand-dir> [--json out.json] [--all-windows]";

pub fn run(args: &[String]) -> i32 {
    if args.first().is_some_and(|arg| arg == "compare") {
        return crate::compare::run(&args[1..]);
    }
    if args.len() < 2 {
        eprintln!("{USAGE}");
        return 2;
    }
    let film_path = &args[0];
    let out_path = &args[1];
    let mut stems_dir: Option<&str> = None;
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--stems" && i + 1 < args.len() {
            stems_dir = Some(args[i + 1].as_str());
            i += 2;
        } else {
            eprintln!("{USAGE}");
            return 2;
        }
    }
    match render_to_files(film_path, out_path, stems_dir) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(error) => {
            eprintln!("sound: {error}");
            1
        }
    }
}

fn render_to_files(
    film_path: &str,
    out_path: &str,
    stems_dir: Option<&str>,
) -> Result<String, String> {
    let text = std::fs::read_to_string(film_path).map_err(|e| format!("{film_path}: {e}"))?;
    let film = Film::from_json(&text).map_err(|e| format!("{film_path}: {e}"))?;
    let bounced = bounce(&film, film_path, Path::new(out_path), stems_dir.map(Path::new))?;
    Ok(bounce_line(&bounced))
}

/// What `studio sound` measured in the mix it wrote.
#[derive(Clone, Copy, Debug)]
pub struct Bounced {
    /// Seconds of sound.
    pub duration: f64,
    /// Integrated loudness in LUFS.
    pub integrated: f64,
    /// True peak in dBTP.
    pub true_peak: f64,
}

/// The line `studio sound` prints, without its newline.
pub fn bounce_line(b: &Bounced) -> String {
    format!(
        "{:.3} s, {:.1} LUFS integrated, {:.1} dBTP true peak",
        b.duration, b.integrated, b.true_peak
    )
}

/// Mix `film` (named `film_name` in errors) to the WAV `out`, and with `stems`, each stem
/// and the reverb return to a WAV in that directory.
pub fn bounce(
    film: &Film,
    film_name: &str,
    out: &Path,
    stems: Option<&Path>,
) -> Result<Bounced, String> {
    let params = crate::resolve_sound_params(film, &BTreeMap::new());
    let anchors = Anchors {
        lenient: true,
        ..Anchors::default()
    };
    let mix =
        render_film_audio(film, &params, &anchors).map_err(|e| format!("{film_name}: {e}"))?;
    write_wav(out, &mix)?;
    if let Some(dir) = stems {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (stem, channels) in &mix.stems {
            let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
            crate::render::write_channels_wav(
                dir.join(format!("{}.wav", stem.as_str())),
                &refs,
                mix.sample_rate,
            )?;
        }
        let refs: Vec<&[f32]> = mix.reverb.iter().map(Vec::as_slice).collect();
        crate::render::write_channels_wav(dir.join("reverb.wav"), &refs, mix.sample_rate)?;
    }
    let loudness = crate::loudness::measure_loudness(
        &vec![mix.left.clone(), mix.right.clone()],
        mix.sample_rate,
    );
    Ok(Bounced {
        duration: mix.duration(),
        integrated: loudness.integrated,
        true_peak: loudness.true_peak,
    })
}
