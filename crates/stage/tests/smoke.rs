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
    }
}

#[test]
fn warp_renders_final_frame() {
    let mut stage = Stage::new(160, 90, Options { taps: 8, msaa: 1, warp: true }).unwrap();
    let pixels = stage.render_pass(&state(0), Pass::Final).unwrap();
    for p in [[-720.0,0.0,-450.0],[720.0,0.0,-450.0],[720.0,0.0,450.0],[-720.0,0.0,450.0],[0.0,0.0,0.0]] { eprintln!("proj {p:?} {:?}", stage::lens::project(&state(0).camera, 160.0/90.0, 0.0, p)); }
    assert_eq!(pixels.len(), 160 * 90 * 4);
    let maxc = pixels.chunks_exact(4).map(|p| p[..3].iter().copied().max().unwrap()).max().unwrap();
    let lit = pixels.chunks_exact(4).filter(|p| p[..3].iter().any(|v| *v > 0)).count();
    eprintln!("maxc {maxc} lit {lit} center {:?}", &pixels[(45*160+80)*4..(45*160+80)*4+4]);
    let file = std::fs::File::create("../../.scratch/stage/smoke.png").unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 160, 90);
    enc.set_color(png::ColorType::Rgba); enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&pixels).unwrap();
    assert!(pixels.chunks_exact(4).any(|p| p[..3].iter().map(|&c| u32::from(c)).sum::<u32>() > 20));
    assert!(pixels.chunks_exact(4).all(|p| p[3] == 255));
}
