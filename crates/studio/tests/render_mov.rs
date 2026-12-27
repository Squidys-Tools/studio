//! A tiny ProRes `.mov` rendered through `render_film`, probed with the ffmpeg tools a
//! render depends on. Skipped only when those tools are not on PATH.

use film::Film;
use serde_json::Value;
use stage::Pass;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use studio::render::{RenderArgs, RenderHooks, Twin, render_film};

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp() -> Temp {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("studio-render-mov-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Temp(dir)
}

fn on_path(exe: &str) -> bool {
    match Command::new(exe)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!("run {exe}: {e}"),
    }
}

fn number(v: &Value) -> f64 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_f64())
        .unwrap()
}

/// The sound of `path` as interleaved stereo samples.
fn samples(path: &std::path::Path) -> Vec<f32> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:a", "-f", "f32le", "-ac", "2", "-ar", "48000", "-"])
        .output()
        .unwrap();
    assert!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

#[test]
fn tiny_mov_is_prores_4444_with_bt709_sound() {
    if !on_path("ffmpeg") || !on_path("ffprobe") {
        eprintln!(
            "skipping tiny_mov_is_prores_4444_with_bt709_sound: ffmpeg and ffprobe must be on PATH"
        );
        return;
    }
    let t = temp();
    let dir = t.0.as_path();
    let film_path = dir.join("tiny.film.json");
    std::fs::write(
        &film_path,
        r##"{
        "id": "tiny-mov",
        "duration": 0.25,
        "base": {
            "camera.focalLength": 50,
            "camera.distance": 1000,
            "camera.elevation": 50,
            "camera.azimuth": 0,
            "camera.roll": 0,
            "camera.target": [32, 18],
            "dof.focusDistance": 900,
            "dof.blur": 0,
            "light.centre": [32, 18],
            "light.sigma": 500,
            "light.edge": 0.8,
            "light.peak": 1,
            "grade.exposure": 1,
            "grade.bloom": 0,
            "grade.shoulder": 1,
            "grade.vignette": 0,
            "grade.grain": 0,
            "grade.fade": 0,
            "window.subpixel": 1,
            "window.glassSheen": 0,
            "window.lift": 0,
            "twinTime": "t"
        },
        "shots": [{ "id": "still", "start": 0 }],
        "cues": [{ "at": 0.05, "track": "ticks", "gain": 0.5 }]
    }"##,
    )
    .unwrap();
    let film = Film::from_json(&std::fs::read_to_string(&film_path).unwrap()).unwrap();
    let out = dir.join("tiny.mov");
    let args = RenderArgs {
        film: film_path,
        out: out.clone(),
        from: 0.0,
        to: None,
        at: None,
        size: (64, 36),
        twin: None,
        audio: None,
        silent: false,
        taps: 8,
        software: true,
        pass: Pass::Final,
        params: Default::default(),
        bloodshot: None,
    };
    let rendered =
        RenderHooks::quiet(|hooks| render_film(&film, &args, || Ok(Twin::None), hooks)).unwrap();
    assert_eq!(rendered.frames, 6);

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        probe.status.success(),
        "ffprobe: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let probe: Value = serde_json::from_slice(&probe.stdout).unwrap();
    assert_eq!(probe["format"]["format_name"], "mov,mp4,m4a,3gp,3g2,mj2");
    assert!((number(&probe["format"]["duration"]) - 0.25).abs() < 0.001);
    let streams = probe["streams"].as_array().unwrap();
    let video = streams.iter().find(|s| s["codec_type"] == "video").unwrap();
    assert_eq!(video["codec_name"], "prores");
    assert_eq!(video["profile"], "4444");
    // FFmpeg decodes the 4444 codec tags (`ap4h`/`ap4x`) as 12-bit even though
    // `prores_ks` encodes them from 10-bit input.
    assert_eq!(video["pix_fmt"], "yuv444p12le");
    assert_eq!(
        (video["width"].as_u64(), video["height"].as_u64()),
        (Some(64), Some(36))
    );
    assert_eq!(video["r_frame_rate"], "24/1");
    assert_eq!(video["avg_frame_rate"], "24/1");
    assert_eq!(video["nb_frames"], "6");
    assert!((number(&video["duration"]) - 0.25).abs() < 0.001);
    // The colour tags are in the ProRes frames, where older ffprobes (6.1, which Ubuntu 24.04
    // has) do not look.
    if !video["color_space"].is_null() {
        assert_eq!(video["color_range"], "tv");
        assert_eq!(video["color_space"], "bt709");
        assert_eq!(video["color_transfer"], "bt709");
        assert_eq!(video["color_primaries"], "bt709");
    }
    let audio = streams
        .iter()
        .find(|s| s["codec_type"] == "audio")
        .expect("film sound");
    assert_eq!(audio["codec_name"], "pcm_s24le");
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(audio["channels"], 2);
    assert_eq!(audio["bits_per_sample"], 24);

    // The video sounds as `studio sound` mixes the film, mixer defaults and reverb too.
    let wav = dir.join("tiny.wav");
    sound::cli::bounce(&film, "tiny", &wav, None).unwrap();
    let (video, bounced) = (samples(&out), samples(&wav));
    assert_eq!(video.len(), 12000 * 2);
    let worst = video
        .iter()
        .zip(&bounced)
        .fold(0.0f32, |worst, (a, b)| worst.max((a - b).abs()));
    assert!(worst < 1e-5, "differs from `studio sound` by {worst}");
}
