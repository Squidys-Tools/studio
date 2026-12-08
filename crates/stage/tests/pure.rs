use stage::geometry::*;
use stage::lens::*;
use stage::math::*;

fn close(got: f64, want: f64, tolerance: f64) {
    assert!((got - want).abs() <= tolerance, "got {got}, want {want}");
}

#[test]
fn post_math_matches_reference_cases() {
    close(fov_from_focal_length(50.0, 3840, 2160), 22.89519252737121, 1e-9);
    close(fov_from_focal_length(33.0, 3840, 2160), 34.11393115323413, 1e-9);
    let base = CocInput { lens_distance_pt: 1000.0, focus_distance_pt: 1000.0, focal_length_mm: 50.0, aperture: 0.05, frame_width_px: 3840, frame_height_px: 2160 };
    close(coc_px(base), 0.0, 1e-12);
    close(coc_px(CocInput { lens_distance_pt: 2000.0, ..base }), 22.018348623853214, 1e-9);
    close(coc_px(CocInput { lens_distance_pt: 500.0, ..base }), -44.03669724770643, 1e-9);
    assert_eq!(coc_px(CocInput { lens_distance_pt: 1.0, ..base }), -97.2);
    close(coc_px(CocInput { lens_distance_pt: 60000.0, ..base }), 43.30275229357798, 1e-9);
    let (x, y) = golden_tap(0, 256);
    close((x*x+y*y).sqrt(), (0.5/256.0f64).sqrt(), 1e-15);
    close(golden_tap(255, 256).0.powi(2) + golden_tap(255, 256).1.powi(2), 255.5/256.0, 1e-15);
    close(filmic_shoulder(0.5, 0.22), 0.5495495495495495, 1e-12);
    assert_eq!(filmic_shoulder(-1.0, 0.22), 0.0);
    close(bloom_soft_knee_scale(2.0, 1.0, 0.5), 0.5, 1e-12);
    assert_eq!(bloom_soft_knee_scale(0.0, 1.0, 0.5), 0.0);
    assert!((0.0..1.0).contains(&grain_hash(10.0, 20.0, 3.0)));
}

#[test]
fn lens_matches_reference_cases() {
    close(horizontal_fov(33.1), 57.0752830294577, 1e-9);
    close(horizontal_fov(85.0), 23.913168486298265, 1e-9);
    close(vertical_fov(50.0, 16.0/9.0), 22.89519252737121, 1e-9);
    close(vertical_fov(33.0, 16.0/9.0), 34.11393115323413, 1e-9);
    let pose = CameraPose { focal_length: 50.0, distance: 1150.0, elevation: 58.0, azimuth: -16.0, roll: 0.0, target: (720.0, 450.0) };
    close(pose_position(&pose)[1], 58.0f64.to_radians().sin() * 1150.0, 1e-9);
    let centre = project(&pose, 16.0/9.0, 0.0, [0.0, 0.0, 0.0]);
    close(centre[0], 0.0, 1e-12);
    close(centre[1], 0.0, 1e-12);
    assert_eq!(pose.roll, 0.0);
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
    assert!(geometry.vertices.iter().any(|v| v.position[1] == 0.0));
    assert!(geometry.vertices.iter().any(|v| v.position[1] == -5.0));
    assert!(geometry.vertices.iter().filter(|v| v.position[1] == 0.0).all(|v| v.position[1] <= 0.0));
    assert!(geometry.vertices.iter().filter(|v| v.normal == [0.0, 1.0, 0.0]).count() > 20);
    for v in &geometry.vertices {
        close((v.uv[0] as f64) * 1440.0 - 720.0, v.position[0] as f64, 1e-4);
        close((v.uv[1] as f64) * 900.0 - 450.0, v.position[2] as f64, 1e-4);
    }
    // v=0 is the twin's top row, world z=-450.
    let top = geometry.vertices.iter().find(|v| v.position[2] == -450.0).unwrap();
    assert_eq!(top.uv[1], 0.0);
}
