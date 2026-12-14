//! The local files a copy fetches, as frame-cache metadata. A manifest keeps the file
//! list and content hashes across sessions; statting a file decides whether its hash is
//! still cheap to trust or must be read again.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const VERSION: u32 = 1;

/// The cheaply observable state of one asset path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileStat {
    Missing,
    Other,
    File { len: u64, modified_ns: Option<u64> },
}

impl FileStat {
    pub(crate) fn of(path: &Path) -> FileStat {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => FileStat::File {
                len: meta.len(),
                modified_ns: modified_ns(&meta),
            },
            Ok(_) => FileStat::Other,
            Err(_) => FileStat::Missing,
        }
    }
}

fn modified_ns(meta: &std::fs::Metadata) -> Option<u64> {
    let modified = meta.modified().ok()?;
    let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(u64::try_from(since.as_nanos()).unwrap_or(u64::MAX))
}

/// 128 bits as hex: two independently seeded hashes, as frame file keys use.
fn hash_bytes(bytes: &[u8]) -> String {
    let hash = |seed: u64| foldhash::quality::FixedState::with_seed(seed).hash_one(bytes);
    format!("{:016x}{:016x}", hash(0x5354_5544_494f_0005), hash(0x5354_5544_494f_0006))
}

fn part(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u64).to_le_bytes());
    out.extend(bytes);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct FilePrint {
    path: PathBuf,
    stat: FileStat,
    /// The file's content hash. `None` means missing or unreadable; that state is tried
    /// afresh every time, so a file that appears or becomes readable is not missed.
    hash: Option<String>,
}

impl FilePrint {
    fn freshen(path: &Path, cached: Option<&FilePrint>) -> FilePrint {
        let stat = FileStat::of(path);
        let reusable = cached.is_some_and(|print| {
            print.stat == stat
                && print.hash.is_some()
                && matches!(stat, FileStat::File { modified_ns: Some(_), .. })
        });
        let hash = match stat {
            FileStat::File { .. } if reusable => cached.and_then(|print| print.hash.clone()),
            FileStat::File { .. } => std::fs::read(path).ok().map(|bytes| hash_bytes(&bytes)),
            _ => None,
        };
        FilePrint { path: path.to_path_buf(), stat, hash }
    }
}

fn fingerprint(files: &[FilePrint]) -> String {
    let mut bytes = Vec::new();
    for file in files {
        part(&mut bytes, file.path.to_string_lossy().as_bytes());
        match &file.hash {
            Some(hash) => {
                part(&mut bytes, b"file");
                part(&mut bytes, hash.as_bytes());
            }
            None => part(&mut bytes, b"missing"),
        }
    }
    hash_bytes(&bytes)
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: Vec<FilePrint>,
}

/// The asset files known for one copy at one size, and their combined content fingerprint.
pub(crate) struct CopyAssets {
    manifest: PathBuf,
    files: Vec<FilePrint>,
    fingerprint: String,
    complete: bool,
}

impl CopyAssets {
    fn new(manifest: PathBuf, files: Vec<FilePrint>, complete: bool) -> CopyAssets {
        let fingerprint = fingerprint(&files);
        CopyAssets { manifest, files, fingerprint, complete }
    }

    /// Read a manifest and freshen it against the files on disk. With no manifest the copy
    /// is rendered once to discover what it fetches; until then its old frames are not
    /// trusted.
    pub(crate) fn load(manifest: PathBuf) -> CopyAssets {
        let stored = std::fs::read(&manifest)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
            .filter(|manifest| manifest.version == VERSION);
        let complete = stored.is_some();
        let mut dirty = false;
        let mut files = stored.map_or_else(Vec::new, |stored| {
            stored
                .files
                .into_iter()
                .map(|print| {
                    let fresh = FilePrint::freshen(&print.path, Some(&print));
                    dirty |= fresh != print;
                    fresh
                })
                .collect()
        });
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let assets = CopyAssets::new(manifest, files, complete);
        if complete && dirty {
            assets.write();
        }
        assets
    }

    /// Whether a dependency list was read. Without one there may be assets no frame key
    /// has ever included, so a cached frame cannot be trusted yet.
    pub(crate) fn complete(&self) -> bool {
        self.complete
    }

    /// One hash of every asset path and its current content hash.
    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Add the files a render actually fetched, freshen every stat, and write the
    /// manifest. Files are unioned rather than replaced: playback can discover some of
    /// them only at some film times, and an extra dependency is safe while a missing one
    /// is not.
    pub(crate) fn update(&self, loaded: Vec<PathBuf>) -> CopyAssets {
        let cached: BTreeMap<PathBuf, FilePrint> = self
            .files
            .iter()
            .map(|print| (print.path.clone(), print.clone()))
            .collect();
        let mut paths: BTreeSet<PathBuf> = cached.keys().cloned().collect();
        paths.extend(loaded);
        let files = paths
            .into_iter()
            .map(|path| FilePrint::freshen(&path, cached.get(&path)))
            .collect();
        let updated = CopyAssets::new(self.manifest.clone(), files, true);
        updated.write();
        updated
    }

    /// Persist the manifest whole. A missing or stale manifest only costs a later load;
    /// it cannot make a frame trusted when it should not be, so writing is best-effort.
    fn write(&self) {
        let manifest = Manifest { version: VERSION, files: self.files.clone() };
        let Ok(bytes) = serde_json::to_vec(&manifest) else { return };
        static NEXT_PARTIAL: AtomicU64 = AtomicU64::new(0);
        let mut partial = self.manifest.as_os_str().to_owned();
        partial.push(format!(
            ".partial-{}-{}",
            std::process::id(),
            NEXT_PARTIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let partial = PathBuf::from(partial);
        if std::fs::write(&partial, bytes).is_err() {
            return;
        }
        // Windows does not reliably rename over an existing file. Losing the manifest in
        // this small window is safe: the next reader treats it as missing and loads again.
        let _ = std::fs::remove_file(&self.manifest);
        if std::fs::rename(&partial, &self.manifest).is_err() {
            let _ = std::fs::remove_file(&partial);
        }
    }
}
