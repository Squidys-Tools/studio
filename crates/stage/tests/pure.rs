use stage::geometry::*;
use stage::lens::*;
use stage::math::*;

fn close(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() <= tolerance, "got {got}, want {want}");
}

fn pose() -> CameraPose {
    CameraPose { focal_length: 50.0, distance: 1150.0, elevation: 58.0, azimuth: -16.0, roll: 0.0, target: (720.0, 450.0) }
}

#[test]
fn coc_matches_thin_lens_contract() {
    let base = CocInput { lens_distance_pt: 1000.0, focus_distance_pt: 1000.0, focal_length_mm: 50.0, aperture: 0.05, frame_width_px: 3840, frame_height_px: 2160 };
    assert_eq!(coc_px(base), 0.0);
    assert_eq!(coc_px(CocInput { aperture: 0.9, ..base }), 0.0);
    assert!(coc_px(CocInput { lens_distance_pt: 700.0, ..base }) < 0.0);
    assert!(coc_px(CocInput { lens_distance_pt: 1400.0, ..base }) > 0.0);
    let near = [1100.0, 900.0, 700.0, 500.0].map(|d| coc_px(CocInput { lens_distance_pt: d, ..base }));
    for i in 1..4 { assert!(near[i] < near[i - 1]); }
    let far = [1050.0, 1200.0, 1600.0, 2600.0].map(|d| coc_px(CocInput { lens_distance_pt: d, ..base }));
    for i in 1..4 { assert!(far[i] > far[i - 1]); }
    assert_eq!(coc_px(CocInput { lens_distance_pt: 300.0, aperture: 0.0, ..base }), 0.0);
    let thin = coc_px(CocInput { lens_distance_pt: 500.0, aperture: 0.02, ..base });
    let wide = coc_px(CocInput { lens_distance_pt: 500.0, aperture: 0.08, ..base });
    close(wide / thin, 4.0, 1e-5);
    let small = coc_px(CocInput { lens_distance_pt: 500.0, frame_width_px: 1920, ..base });
    close(coc_px(CocInput { lens_distance_pt: 500.0, ..base }) / small, 2.0, 1e-5);
    let max_px = MAX_BLUR_FRACT * 2160.0;
    assert_eq!(coc_px(CocInput { lens_distance_pt: 5.0, aperture: 0.9, ..base }), -max_px);
    assert_eq!(coc_px(CocInput { lens_distance_pt: 200000.0, aperture: 0.9, ..base }), max_px);
    let px = coc_px(CocInput { lens_distance_pt: 1450.0, focal_length_mm: 33.0, ..base });
    assert!(px > 2.0 && px < 30.0, "px {px}");
}

#[test]
fn fov_golden_taps_shoulder_grain_and_bloom_match_reference() {
    close(fov_from_focal_length(50.0, 3840, 2160), 22.89519252737121, 1e-9);
    close(fov_from_focal_length(33.0, 3840, 2160), 34.11393115323413, 1e-9);
    assert!(fov_from_focal_length(85.0, 3840, 2160) < fov_from_focal_length(33.0, 3840, 2160));
    for count in [64, 256] {
        for i in 0..count {
            let (x, y) = golden_tap(i, count);
            assert!((x * x + y * y).sqrt() <= 1.0);
        }
    }
    let a = golden_tap(0, 256);
    let b = golden_tap(1, 256);
    let mut delta = b.1.atan2(b.0) - a.1.atan2(a.0);
    while delta > std::f64::consts::PI { delta -= 2.0 * std::f64::consts::PI; }
    while delta < -std::f64::consts::PI { delta += 2.0 * std::f64::consts::PI; }
    close(delta, GOLDEN_ANGLE, 1e-5);
    for knee in [0.0, 0.2, 0.7, 2.0] { close(filmic_shoulder(1.0, knee), 1.0, 1e-10); }
    assert_eq!(filmic_shoulder(0.0, 0.7), 0.0);
    close(filmic_shoulder(0.4, 0.0), 0.4, 1e-10);
    assert!(filmic_shoulder(0.4, 2.0) > filmic_shoulder(0.4, 0.2));
    let mut seen = std::collections::BTreeSet::new();
    for x in 0..64 {
        for y in 0..4 {
            let v = grain_hash(x as f64, y as f64, 0.0);
            assert!((0.0..1.0).contains(&v));
            seen.insert(v.to_bits());
        }
    }
    assert!(seen.len() > 200);
    assert_ne!(grain_hash(500.0, 500.0, 12.0), grain_hash(500.0, 500.0, 13.0));
    assert_eq!(bloom_soft_knee_scale(0.4, 1.0, 0.5), 0.0);
    assert_eq!(bloom_soft_knee_scale(0.5, 1.0, 0.5), 0.0);
    let in_knee = bloom_soft_knee_scale(1.2, 1.0, 0.5) * 1.2;
    assert!(in_knee > 0.0 && in_knee < 0.3);
    close(bloom_soft_knee_scale(1.5, 1.0, 0.5) * 1.5, 0.5, 1e-5);
    close(bloom_soft_knee_scale(4.0, 1.0, 0.5) * 4.0, 3.0, 1e-5);
    assert_eq!(bloom_soft_knee_scale(0.0, 1.0, 0.5), 0.0);
}

#[test]
fn lens_matches_three_camera_contract() {
    close(horizontal_fov(33.1), 57.0752830294577, 1e-9);
    close(horizontal_fov(85.0), 23.913168486298265, 1e-9);
    close(vertical_fov(50.0, 16.0 / 9.0), 22.89519252737121, 1e-9);
    close(vertical_fov(33.1, 16.0 / 9.0), 34.01682501960659, 1e-4);
    close(vertical_fov(40.0, 1.0), horizontal_fov(40.0), 1e-12);

    let mut p = pose();
    p.elevation = 90.0;
    p.azimuth = 40.0;
    let pos = pose_position(&p);
    close(pos[0], 0.0, 1e-4);
    close(pos[1], 1150.0, 1e-4);
    close(pos[2], 0.0, 1e-4);
    let pos = pose_position(&pose());
    close(pos[1], 1150.0 * 58.0f64.to_radians().sin(), 1e-4);
    close((pos[0] * pos[0] + pos[2] * pos[2]).sqrt(), 1150.0 * 58.0f64.to_radians().cos(), 1e-4);

    let centre = project(&pose(), 16.0 / 9.0, 0.0, [0.0, 0.0, 0.0]);
    close(centre[0], 0.0, 1e-10);
    close(centre[1], 0.0, 1e-10);
    let mut moved = pose();
    moved.target = (100.0, 800.0);
    let centre = project(&moved, 16.0 / 9.0, 30.0, [-620.0, 30.0, 350.0]);
    close(centre[0], 0.0, 1e-10);
    close(centre[1], 0.0, 1e-10);

    let straight = CameraPose { elevation: 45.0, azimuth: 0.0, ..pose() };
    let aspect = 16.0 / 9.0;
    let angle = |p: &CameraPose| {
        let ndc = project(p, aspect, 0.0, [0.0, 1150.0, 0.0]);
        ndc[1].atan2(ndc[0] * aspect).to_degrees()
    };
    close(angle(&straight), 90.0, 1e-4);
    close(angle(&CameraPose { roll: 20.0, ..straight }), 70.0, 1e-4);
    close(angle(&CameraPose { roll: -15.0, ..straight }), 105.0, 1e-4);
    let rolled = CameraPose { roll: -37.0, ..straight };
    let centre = project(&rolled, aspect, 30.0, [0.0, 30.0, 0.0]);
    close(centre[0], 0.0, 1e-10);
    close(centre[1], 0.0, 1e-10);

    close(focus_distance(&pose(), 0.0), 1150.0, 1e-4);
    assert!(focus_distance(&pose(), 30.0) < 1150.0);
    let macro_pose = CameraPose { distance: 60.0, elevation: 90.0, target: (40.0, 40.0), ..pose() };
    close(focus_distance(&macro_pose, 30.0), 30.0, 1e-5);
}

#[test]
fn window_geometry_matches_reference_invariants() {
    let geometry = create_window_geometry();
    assert_eq!(geometry.groups[0].material_index, 0);
    assert_eq!(geometry.groups[1].material_index, 1);
    assert_eq!(geometry.groups[0].start, 0);
    assert_eq!(geometry.groups[0].count + geometry.groups[1].count, geometry.indices.len() as u32);
    let xs = geometry.vertices.iter().map(|v| v.position[0]).fold(f32::INFINITY, f32::min);
    let xe = geometry.vertices.iter().map(|v| v.position[0]).fold(f32::NEG_INFINITY, f32::max);
    let zs = geometry.vertices.iter().map(|v| v.position[2]).fold(f32::INFINITY, f32::min);
    let ze = geometry.vertices.iter().map(|v| v.position[2]).fold(f32::NEG_INFINITY, f32::max);
    assert_eq!((xs, xe, zs, ze), (-720.0, 720.0, -450.0, 450.0));
    let ys = geometry.vertices.iter().map(|v| v.position[1]);
    close(ys.clone().fold(f32::NEG_INFINITY, f32::max) as f64, 0.0, 1e-6);
    close(ys.fold(f32::INFINITY, f32::min) as f64, -5.0, 1e-6);
    let cap: Vec<_> = geometry.vertices.iter().filter(|v| v.position[1].abs() < 1e-9).collect();
    assert!(cap.len() > 10);
    assert!(cap.iter().filter(|v| v.normal[1] > 0.99).count() > 10);
    for v in &cap {
        close(v.uv[0] as f64, ((v.position[0] + 720.0) / 1440.0) as f64, 1e-5);
        close(v.uv[1] as f64, ((v.position[2] + 450.0) / 900.0) as f64, 1e-5);
        if v.position[0] < -700.0 { assert!(v.uv[0] < 0.02); }
        if v.position[0] > 700.0 { assert!(v.uv[0] > 0.98); }
        if v.position[2] < -438.0 { assert!(v.uv[1] < 0.02); }
        if v.position[2] > 438.0 { assert!(v.uv[1] > 0.98); }
    }
    assert!(cap.iter().any(|v| v.position[0] < -700.0));
    assert!(cap.iter().any(|v| v.position[2] < -438.0));
}

#[test]
fn window_material_constants_conserve_fill() {
    close(SUBPIXEL_GAIN * SUBPIXEL_FILL, 1.0, 1e-12);
    assert!(SUBPIXEL_FILL > 0.2 && SUBPIXEL_FILL < 0.4);
    assert_eq!(SUBPIXEL_STRIPES, 3.0);
    close(SUBPIXEL_GAP, 0.055, 1e-12);
    close(SUBPIXEL_ROWS.0, 0.07, 1e-12);
    close(SUBPIXEL_ROWS.1, 0.93, 1e-12);
    close(DETAIL_FADE_IN, 0.1, 1e-12);
    close(DETAIL_FADE_OUT, 0.3, 1e-12);
    close(MIP_BIAS, -0.35, 1e-12);
    assert_eq!(FRAME_ANISOTROPY, 8);
}
