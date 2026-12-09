use image::{Rgba, RgbaImage};
use std::path::{Path, PathBuf};
use studio::twin::{parse_crop, score_sequences};

fn test_dirs() -> PathBuf {
    std::env::temp_dir().join(format!("studio-twin-score-test-{}", std::process::id()))
}

fn write_uniform(path: &Path, value: u8, zero_pixel: Option<u8>) {
    let mut image = RgbaImage::from_pixel(8, 8, Rgba([value, value, value, 255]));
    if let Some(pixel) = zero_pixel {
        image.put_pixel(0, 0, Rgba([pixel, pixel, pixel, 255]));
    }
    image.save(path).expect("write test frame");
}

#[test]
fn sequence_score_reports_crops_and_best_offset() {
    let root = test_dirs();
    let reference_dir = root.join("reference");
    let candidate_dir = root.join("candidate");
    std::fs::create_dir_all(&reference_dir).unwrap();
    std::fs::create_dir_all(&candidate_dir).unwrap();

    // The candidate leads the reference by one frame: candidate[i] is reference[i+1].
    // The scorer's convention therefore finds best offset -1.
    for i in 0..4u8 {
        write_uniform(
            &reference_dir.join(format!("{i:05}.png")),
            i * 20,
            None,
        );
        write_uniform(
            &candidate_dir.join(format!("{i:05}.png")),
            (i + 1) * 20,
            (i == 0).then_some(30),
        );
    }

    let crops = vec![parse_crop("spot=0,0,1,1").unwrap()];
    let report = score_sequences(
        reference_dir.to_str().unwrap(),
        candidate_dir.to_str().unwrap(),
        &crops,
        Some(1.0),
    )
    .unwrap();

    assert_eq!(report.compared_frames, 4);
    assert_eq!(report.whole.best_offset, -1);
    assert!(report.whole.mean > 20.0 && report.whole.mean < 21.0, "whole mean {}", report.whole.mean);
    assert_eq!(report.whole.frames_over_10, 4);
    assert_eq!(report.whole.top5.len(), 4);

    let spot = &report.crops["spot"].1;
    assert_eq!(spot.mean, 22.5);
    assert_eq!(spot.worst.frame, 0);
    assert_eq!(spot.worst.error, 30.0);
    assert_eq!(spot.frames_over_10, 4);

    std::fs::remove_dir_all(root).unwrap();
}
