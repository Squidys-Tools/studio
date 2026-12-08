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
    let params = crate::resolve_sound_params(&film, &BTreeMap::new());
    let anchors = Anchors {
        lenient: true,
        ..Anchors::default()
    };
    let mix =
        render_film_audio(&film, &params, &anchors).map_err(|e| format!("{film_path}: {e}"))?;
    write_wav(out_path, &mix)?;
    if let Some(dir) = stems_dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
        for (stem, channels) in &mix.stems {
            let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
            crate::render::write_channels_wav(
                Path::new(dir).join(format!("{}.wav", stem.as_str())),
                &refs,
                mix.sample_rate,
            )?;
        }
        let refs: Vec<&[f32]> = mix.reverb.iter().map(Vec::as_slice).collect();
        crate::render::write_channels_wav(
            Path::new(dir).join("reverb.wav"),
            &refs,
            mix.sample_rate,
        )?;
    }
    let loudness = crate::loudness::measure_loudness(
        &vec![mix.left.clone(), mix.right.clone()],
        mix.sample_rate,
    );
    Ok(format!(
        "{:.3} s, {:.1} LUFS integrated, {:.1} dBTP true peak",
        mix.duration(),
        loudness.integrated,
        loudness.true_peak
    ))
}
