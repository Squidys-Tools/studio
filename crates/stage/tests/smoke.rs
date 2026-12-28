use stage::{Options, Pass, Stage, StageState};
use stage::lens::CameraPose;

fn state(frame: u64) -> StageState {
    StageState {
        camera: CameraPose {
            focal_length: 50.0,
            distance: 1150.0,
            elevation: 58.0,
            azimuth: -16.0,
            roll: 0.0,
            target: (720.0, 450.0),
        },
        focus_distance: 1150.0,
        blur: 0.05,
        light_centre: (720.0, 450.0),
        light_sigma: 700.0,
        light_edge: 0.35,
        light_peak: 1.15,
        exposure: 1.0,
        bloom: 0.18,
        shoulder: 0.22,
        vignette: 0.28,
        grain: 0.035,
        fade: 0.0,
        subpixel: 0.85,
        glass_sheen: 0.08,
        lift: 0.0,
        frame,
        transparent: false,
    }
}

#[test]
fn software_renders_final_frame() {
    let mut stage = Stage::new(160, 90, Options { taps: 8, msaa: 1, software: true }).unwrap();
    let adapter = stage.adapter();
    assert!(adapter.contains("vendor ") && !adapter.contains('\0'), "{adapter}");
    let pixels = stage.render_pass(&state(0), Pass::Final).unwrap();
    assert_eq!(pixels.len(), 160 * 90 * 4);
    assert!(pixels.chunks_exact(4).any(|p| p[..3].iter().map(|&c| u32::from(c)).sum::<u32>() > 20));
    assert!(pixels.chunks_exact(4).all(|p| p[3] == 255));
}
