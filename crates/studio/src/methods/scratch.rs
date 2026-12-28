//! Keeps `.scratch/api/` from growing without end: scrubbing a film in the UI writes a
//! frame every time the playhead rests or passes, and nobody else deletes them.

use std::fs::FileTimes;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

/// What the frames may take up on disk before the ones unused the longest go.
const BUDGET: u64 = 1 << 30;

/// How long a frame stays whatever the budget, so a client can read the path it was just
/// given.
const GRACE: Duration = Duration::from_secs(120);

/// How many frames are written between looks at the directory.
const EVERY: u32 = 32;

/// Note that a file here was asked for again, as its access time. Its modification time
/// stays when it was painted.
pub fn used(path: &Path) {
    // It is only the order they go in, so a failure is not worth reporting.
    let _ = std::fs::File::options()
        .append(true)
        .open(path)
        .and_then(|f| f.set_times(FileTimes::new().set_accessed(SystemTime::now())));
}

/// Call after writing a file into `dir`; now and then it deletes old ones.
pub fn wrote(dir: &Path) {
    static WRITTEN: AtomicU32 = AtomicU32::new(0);
    if WRITTEN.fetch_add(1, Ordering::Relaxed) % EVERY == 0 {
        trim(dir, BUDGET, GRACE);
    }
}

/// Only the frames and mixes the methods here write; anything else in the directory is not
/// ours to delete.
fn is_ours(name: &str) -> bool {
    let frame = (name.starts_with("stage-") || name.starts_with("copy-")) && name.ends_with(".png");
    let mix = name.starts_with("sound-") && name.ends_with(".wav");
    (frame || mix) && !name.contains(".partial")
}

fn trim(dir: &Path, budget: u64, grace: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut frames: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter(|e| is_ours(&e.file_name().to_string_lossy()))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let used = meta.modified().ok()?.max(meta.accessed().ok()?);
            Some((used, meta.len(), e.path()))
        })
        .collect();
    let mut total: u64 = frames.iter().map(|f| f.1).sum();
    if total <= budget {
        return;
    }
    frames.sort();
    let now = SystemTime::now();
    for (used, len, path) in frames {
        // Down to three quarters, so the next few frames do not each delete one.
        if total <= budget / 4 * 3 || now.duration_since(used).unwrap_or_default() < grace {
            break;
        }
        // A copy frame's or mix's facts first: without them it is made again.
        let _ = std::fs::remove_file(path.with_extension("json"));
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frames_unused_the_longest_go_first() {
        let dir = std::env::temp_dir().join(format!("studio-scratch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, age: u64| {
            let path = dir.join(name);
            std::fs::write(&path, [0; 100]).unwrap();
            let file = std::fs::File::options().append(true).open(&path).unwrap();
            let then = SystemTime::now() - Duration::from_secs(age);
            file.set_times(FileTimes::new().set_modified(then).set_accessed(then)).unwrap();
            path
        };
        let oldest = write("copy-a.png", 5000);
        let facts = write("copy-a.json", 5000);
        let reused = write("stage-b.png", 4000);
        let old = write("stage-c.png", 3000);
        let newer = write("stage-d.png", 2000);
        let new = write("stage-e.png", 1);
        let other = write("notes.png", 9000);
        used(&reused);

        trim(&dir, 500, GRACE);
        assert!(oldest.exists(), "within the budget");
        trim(&dir, 400, GRACE);
        assert!(!oldest.exists() && !facts.exists() && !old.exists());
        assert!(reused.exists() && newer.exists() && new.exists() && other.exists());
        trim(&dir, 0, GRACE);
        assert!(!newer.exists() && reused.exists() && new.exists(), "just asked for");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
