use studio::render::{EncodePlan, ffmpeg_args, frame_range};

fn plan(wav: Option<&str>, prores: bool) -> EncodePlan {
    EncodePlan {
        width: 3840,
        height: 2160,
        from: 2.0,
        seconds: 4.0,
        prores,
        alpha: false,
        wav_path: wav.map(str::to_string),
        out_path: if prores { "out.mov" } else { "out.mp4" }.into(),
    }
}

#[test]
fn ffmpeg_h264_exact_shape_without_vflip() {
    let args = ffmpeg_args(&plan(Some("sound.wav"), false));
    let joined = args.join(" ");
    assert!(joined.contains("-f rawvideo -pix_fmt rgba -s 3840x2160 -r 24 -i pipe:0 -ss 2 -i sound.wav"));
    assert!(joined.contains("-map 0:v:0 -map 1:a:0 -vf scale=out_color_matrix=bt709"));
    assert!(joined.contains("-c:v libx264 -preset medium -crf 14 -pix_fmt yuv420p -profile:v high"));
    assert!(joined.contains("h264_metadata=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1"));
    assert!(joined.contains("-c:a aac -b:a 320k -movflags +faststart -t 4 out.mp4"));
    assert!(!args.iter().any(|a| a.contains("vflip")));
}

#[test]
fn ffmpeg_prores_and_optional_audio() {
    let args = ffmpeg_args(&plan(Some("sound.wav"), true)).join(" ");
    assert!(args.contains("-c:v prores_ks -profile:v 4 -pix_fmt yuv444p10le"));
    assert!(args.contains("prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709"));
    assert!(args.contains("-c:a pcm_s24le"));
    let silent = ffmpeg_args(&plan(None, false));
    assert!(!silent.iter().any(|a| a == "1:a:0" || a == "aac" || a == "sound.wav"));
    assert!(!silent.iter().any(|a| a.contains("vflip")));
}

#[test]
fn frame_ranges_are_half_open_and_clamped() {
    assert_eq!(frame_range(0.0, Some(1.0), 10.0).unwrap(), (0, 24));
    assert_eq!(frame_range(1.0 / 24.0, Some(2.0), 10.0).unwrap(), (1, 47));
    assert_eq!(frame_range(0.0, None, 1.0).unwrap(), (0, 24));
    assert!(frame_range(9.9, None, 1.0).is_err());
    assert_eq!(frame_range(0.99, None, 1.0).unwrap_err(), "nothing to render: the range is outside or empty within the film");
    assert!(frame_range(-0.1, None, 1.0).is_err());
    assert!(frame_range(2.0, Some(1.0), 10.0).is_err());
}

#[test]
fn ffmpeg_transparent_keeps_alpha() {
    let mut plan = plan(None, true);
    plan.alpha = true;
    assert!(ffmpeg_args(&plan).join(" ").contains("-c:v prores_ks -profile:v 4 -pix_fmt yuva444p10le"));
}
