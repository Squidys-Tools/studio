//! The frames an earlier render of a video already encoded, kept so the next render only
//! draws and encodes what changed.
//!
//! A video is encoded in segments of [`SEGMENT_FRAMES`] frames, joined without encoding
//! them again. A segment's file name hashes everything its pixels and bytes come from:
//! what each frame's stage pass reads (the film state, the twin's pixels, the raised
//! elements, the rain and the titles), the stage, the encoder and the studio binary. The
//! copy is still played on every frame, which is cheap; drawing and encoding are not.
//! See "Re-rendering" in docs/stage.md.

use std::collections::HashSet;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use stage::Lift;

use crate::render::Inputs;

/// Frames per segment, one second of film. Segments start at multiples of it, so a render
/// of part of a film shares the whole ones.
pub(crate) const SEGMENT_FRAMES: u64 = 24;
/// The cache is trimmed to this after a render, least recently used first.
const LIMIT_BYTES: u64 = 8 << 30;
/// Files used this recently are never trimmed: another render may be about to join them.
const KEEP_FOR: Duration = Duration::from_secs(60 * 60);

/// Everything that made something, hashed. Each part is length-prefixed, so no two
/// different lists of parts hash the same bytes.
#[derive(Clone)]
pub(crate) struct Key(Vec<u8>);

impl Key {
    pub(crate) fn new(kind: &str) -> Key {
        let mut key = Key(Vec::new());
        // A new build may paint differently.
        key.str(kind).str(api::COMMIT);
        key
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) -> &mut Key {
        self.0.extend((b.len() as u64).to_le_bytes());
        self.0.extend(b);
        self
    }

    pub(crate) fn str(&mut self, s: &str) -> &mut Key {
        self.bytes(s.as_bytes())
    }

    pub(crate) fn num(&mut self, v: f64) -> &mut Key {
        self.bytes(&v.to_bits().to_le_bytes())
    }

    /// 128 bits as hex: two independently seeded hashes.
    pub(crate) fn hex(&self) -> String {
        format!("{:032x}", hash128(&self.0))
    }
}

pub(crate) fn hash128(bytes: &[u8]) -> u128 {
    let hash = |seed: u64| foldhash::quality::FixedState::with_seed(seed).hash_one(bytes);
    (u128::from(hash(0x5354_5544_494f_0003)) << 64) | u128::from(hash(0x5354_5544_494f_0004))
}

/// A hash of the running executable. The commit alone would not notice a rebuild of
/// uncommitted renderer or shader edits.
fn binary_hash() -> Result<u128, String> {
    static HASH: OnceLock<Option<u128>> = OnceLock::new();
    HASH.get_or_init(|| {
        // On Linux this reads the running file even after a rebuild replaced it on disk.
        let path = if cfg!(target_os = "linux") {
            PathBuf::from("/proc/self/exe")
        } else {
            std::env::current_exe().ok()?
        };
        std::fs::read(path).ok().map(|bytes| hash128(&bytes))
    })
    .ok_or_else(|| "cannot read the studio binary to key the render cache; use --no-cache".into())
}

/// Hashes what each frame's stage pass reads.
#[derive(Default)]
pub(crate) struct FrameHasher {
    /// The last twin raster and its hash. Holding it keeps its allocation alive, so
    /// pointer equality cannot match a reused address.
    twin: Option<(std::sync::Arc<Vec<u8>>, u128)>,
}

impl FrameHasher {
    pub(crate) fn hash(&mut self, inputs: &mut Inputs) -> u128 {
        // Taken apart in full, so a new input cannot be left out of the key by mistake.
        let Inputs { state, twin, lifts, rain, titles } = inputs;
        let mut key = Key(Vec::new());
        key.str(&format!("{state:?}")).str(&format!("{rain:?}")).str(&format!("{titles:?}"));
        match twin {
            None => {
                key.str("no twin");
            }
            Some(raster) => {
                let hash = match &self.twin {
                    Some((last, hash)) if std::sync::Arc::ptr_eq(last, &raster.rgba) => *hash,
                    _ => {
                        let hash = hash128(&raster.rgba);
                        // Keep one buffer for equal pixels, so a segment holds no copies.
                        match &self.twin {
                            Some((last, previous)) if *previous == hash => raster.rgba = last.clone(),
                            _ => {}
                        }
                        self.twin = Some((raster.rgba.clone(), hash));
                        hash
                    }
                };
                key.num(f64::from(raster.width)).num(f64::from(raster.height)).bytes(&hash.to_le_bytes());
            }
        }
        for Lift { rgba, origin, size, border_box, height } in lifts {
            key.bytes(&hash128(rgba).to_le_bytes());
            key.str(&format!("{origin:?} {size:?} {border_box:?} {height:?}"));
        }
        hash128(&key.0)
    }
}

/// The segments of one render's kind (stage and encoder), in a directory.
pub(crate) struct Segments {
    dir: PathBuf,
    ext: &'static str,
    kind: Key,
    used: HashSet<PathBuf>,
}

fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

impl Segments {
    /// `kind` holds what every frame of the render shares.
    pub(crate) fn open(dir: &Path, ext: &'static str, mut kind: Key) -> Result<Segments, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create the render cache {}: {e}", dir.display()))?;
        kind.bytes(&binary_hash()?.to_le_bytes());
        Ok(Segments { dir: dir.to_path_buf(), ext, kind, used: HashSet::new() })
    }

    /// Where the segment of frames with these hashes lives.
    pub(crate) fn path(&mut self, frames: &[u128]) -> PathBuf {
        let mut key = self.kind.clone();
        for frame in frames {
            key.bytes(&frame.to_le_bytes());
        }
        let path = self.dir.join(format!("{}.{}", key.hex(), self.ext));
        self.used.insert(path.clone());
        path
    }

    /// Whether an earlier render left this segment; marks it used.
    pub(crate) fn hit(&self, path: &Path) -> bool {
        // Segments are renamed into place only once `ffmpeg` has finished them.
        if !std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return false;
        }
        if let Ok(file) = std::fs::File::options().write(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
        true
    }

    /// A name to encode a segment under before it is whole. It keeps the extension,
    /// which tells `ffmpeg` the container.
    pub(crate) fn partial(&self) -> PathBuf {
        self.dir.join(format!("partial-{}.{}", unique(), self.ext))
    }

    /// Write the list `ffmpeg -f concat` joins `paths` from, and give its path.
    pub(crate) fn list(&self, paths: &[PathBuf]) -> Result<PathBuf, String> {
        // Names alone: `ffmpeg` reads them beside the list, and they need no quoting.
        let text: String = paths
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| format!("file '{}'\n", name.to_string_lossy()))
            .collect();
        let list = self.dir.join(format!("concat-{}.txt", unique()));
        std::fs::write(&list, text).map_err(|e| format!("write {}: {e}", list.display()))?;
        Ok(list)
    }

    /// Delete the least recently used segments until the cache is within its limit,
    /// keeping this render's and recent ones.
    pub(crate) fn trim(&self) {
        trim(&self.dir, LIMIT_BYTES, &self.used, SystemTime::now() - KEEP_FOR);
    }
}

/// Whether `name` is a file this cache wrote; nothing else in its directory is touched.
fn ours(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else { return false };
    let segment = stem.len() == 32 && stem.bytes().all(|b| b.is_ascii_hexdigit());
    matches!(ext, "mp4" | "mov" | "txt") && (segment || stem.starts_with("partial-") || stem.starts_with("concat-"))
}

fn trim(dir: &Path, limit: u64, used: &HashSet<PathBuf>, older_than: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut total = 0;
    let mut old = Vec::new();
    for entry in entries.flatten() {
        if !ours(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        total += meta.len();
        let modified = meta.modified().unwrap_or_else(|_| SystemTime::now());
        if modified < older_than && !used.contains(&entry.path()) {
            old.push((modified, meta.len(), entry.path()));
        }
    }
    old.sort();
    for (_, len, path) in old {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimming_drops_the_oldest_segments_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("studio-reuse-trim-{}", unique()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = |c: char| dir.join(format!("{}.mp4", c.to_string().repeat(32)));
        let now = SystemTime::now();
        let write = |path: &Path, age: u64| {
            std::fs::write(path, [0; 10]).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        };
        let (oldest, used, older, recent) = (name('a'), name('b'), name('c'), name('d'));
        let other = dir.join("holiday.mp4");
        write(&oldest, 4000);
        write(&used, 3000);
        write(&older, 2000);
        write(&recent, 1);
        write(&other, 9000);
        // Room for two of the four: the two old ones not in use go.
        trim(&dir, 20, &HashSet::from([used.clone()]), now - Duration::from_secs(1000));
        let left: Vec<bool> = [&oldest, &used, &older, &recent, &other].iter().map(|p| p.exists()).collect();
        assert_eq!(left, [false, true, false, true, true]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
