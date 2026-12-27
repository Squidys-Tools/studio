//! `studio render --renderer bloodshot` against the Vulkan stage. Needs a Bloodshot checkout
//! named by STUDIO_BLOODSHOT (see docs/bloodshot.md); without one it does nothing.

use std::path::Path;
use std::process::Command;

#[test]
fn bloodshot_draws_the_stage_as_vulkan_does() {
    if std::env::var_os("STUDIO_BLOODSHOT").is_none() {
        eprintln!("skipped: STUDIO_BLOODSHOT is not set");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!("studio-bloodshot-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let render = |name: &str, extra: &[&str]| {
        let out = dir.join(name);
        let status = Command::new(env!("CARGO_BIN_EXE_studio"))
            .current_dir(&root)
            .args(["render", "fixtures/film/inkling.film.json"])
            .arg(&out)
            .args(["--twin", "copies/inkling/index.html", "--at", "17", "--size", "960x540"])
            .args(extra)
            .status()
            .unwrap();
        assert!(status.success(), "{name}: {status}");
        image::open(out).unwrap().to_rgb8()
    };
    let vulkan = render("vulkan.png", &["--software"]);
    let bloodshot = render("bloodshot.png", &["--renderer", "bloodshot"]);
    let total: u64 = vulkan.iter().zip(bloodshot.iter()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    let mean = total as f64 / vulkan.len() as f64;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(mean < 3.0, "the renderers differ by {mean:.2} levels a channel on average");
}
