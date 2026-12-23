//! What a map's file held when the editor last read or wrote it, so a save can tell that
//! another program has written the file since.
use std::hash::{Hash, Hasher};
use std::path::Path;

/// Identifies one version of a file by its modification time and length. `None` where
/// there is no such file, or no file system, as in the browser.
pub(crate) fn source_stamp(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!("{}:{}", modified.as_nanos(), metadata.len()))
}

fn hash(contents: &[u8]) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    contents.hash(&mut hasher);
    hasher.finish()
}

/// One version of a file the editor has seen.
pub(crate) struct DiskCopy {
    stamp: String,
    hash: u64,
}

impl DiskCopy {
    /// `contents`, read from or written to a file that had `stamp`.
    pub(crate) fn new(stamp: Option<String>, contents: &[u8]) -> Option<Self> {
        Some(Self {
            stamp: stamp?,
            hash: hash(contents),
        })
    }

    /// The file at `path` as it is now.
    pub(crate) fn read(path: &Path) -> Option<Self> {
        let stamp = source_stamp(path);
        Self::new(stamp, &crate::files::read(path).ok()?)
    }

    /// Whether the file at `path` now holds something else. A file that is gone does not
    /// count, since saving loses nothing then, nor does one written again with the same
    /// contents, as `git checkout` there and back leaves it.
    pub(crate) fn differs_from(&self, path: &Path) -> bool {
        let Some(now) = source_stamp(path) else {
            return false;
        };
        now != self.stamp
            && crate::files::read(path).map_or(true, |contents| hash(&contents) != self.hash)
    }
}
