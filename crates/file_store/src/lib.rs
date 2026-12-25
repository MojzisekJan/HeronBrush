//! The files the editor reads and writes: maps, the preferences, the recent and favourite
//! lists, and the data a package ships (games, prefabs, materials).
//!
//! On the desktop these are plain `std::fs` calls. The web build has no file system, so
//! there the files live in memory: the page puts them in place before the editor starts
//! ([`preload`]), and every write goes to a hook ([`set_write_hook`]) that stores it in the
//! browser and, for a map the user picked, writes it to that file or downloads it
//! (`heron-brush/src/web.rs`). A file that is not in memory can come from a fallback
//! ([`set_fallback`]): the examples bundled in the binary.

#[cfg(not(target_arch = "wasm32"))]
mod batch;
mod image_guard;
#[cfg(not(target_arch = "wasm32"))]
pub use batch::{write_batch_atomic, write_batch_atomic_parts};
pub use image_guard::guarded as guarded_image;

/// Takes an exclusive lock, trying again for up to 50 ms before reporting it as held.
///
/// A program started by another thread holds a copy of every open file until it runs its
/// own code, so a lock that was just released can look taken for about a millisecond.
pub fn try_lock_briefly(file: &std::fs::File) -> Result<(), std::fs::TryLockError> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    loop {
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

/// Virtual exports replace their in-memory snapshots without fallible I/O.
#[cfg(target_arch = "wasm32")]
pub fn write_batch_atomic(_directory: &Path, files: &[(PathBuf, &[u8])]) -> io::Result<()> {
    web::write_batch(files)
}

/// [`write_batch_atomic`] for contents in several pieces, first to last.
#[cfg(target_arch = "wasm32")]
pub fn write_batch_atomic_parts(
    directory: &Path,
    files: &[(PathBuf, Vec<&[u8]>)],
) -> io::Result<()> {
    let whole: Vec<_> = files.iter().map(|(p, parts)| (p, parts.concat())).collect();
    let files: Vec<_> = whole.iter().map(|(p, b)| ((*p).clone(), &b[..])).collect();
    write_batch_atomic(directory, &files)
}

use std::io;
use std::path::{Path, PathBuf};

/// Immutable file snapshot. Keeping the Vec inside Arc preserves its payload allocation.
pub type SharedBytes = std::sync::Arc<Vec<u8>>;

/// Reads an immutable snapshot. Virtual files share their existing buffer; native
/// files are read once into a new snapshot. Replacements do not mutate old snapshots.
pub fn read_shared(path: &Path) -> io::Result<SharedBytes> {
    #[cfg(target_arch = "wasm32")]
    return web::read_shared(path);
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::read(path).map(std::sync::Arc::new)
}

/// Whether a path names a root in this platform's file store.
/// wasm32's standard library has no absolute filesystem paths; our virtual
/// filesystem uses slash-rooted paths for both imports and bundled resources.
pub fn is_absolute(path: &Path) -> bool {
    #[cfg(target_arch = "wasm32")]
    return path.to_string_lossy().starts_with('/');
    #[cfg(not(target_arch = "wasm32"))]
    path.is_absolute()
}

/// Reads a whole file.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    #[cfg(target_arch = "wasm32")]
    return web::read(path);
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::read(path)
}

/// Reads a whole text file.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Writes a whole file, replacing what was there.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    return web::write(path, contents.as_ref());
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::write(path, contents)
}

/// Replaces a file only after the complete new contents have been written and synced.
/// Native saves stage a file in the same directory, preserving existing permissions
/// and following an existing symlink. Virtual files replace their immutable snapshot.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    return web::write(path, contents.as_ref());
    #[cfg(not(target_arch = "wasm32"))]
    return write_atomic_with(path, false, |file| {
        use std::io::Write;
        file.write_all(contents.as_ref())
    });
}

/// [`write_atomic`], for the editor's own stores: a file that is not there yet is
/// created readable by its owner alone.
pub fn write_atomic_private(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    return web::write(path, contents.as_ref());
    #[cfg(not(target_arch = "wasm32"))]
    return write_atomic_with(path, true, |file| {
        use std::io::Write;
        file.write_all(contents.as_ref())
    });
}

/// Whether a replaced file has to survive a power loss.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Wait until the contents are on the disk.
    Synced,
    /// Leave that to the system. For output that is written again a moment later.
    Fast,
}

/// Puts what `write` produces at `path`, in place of whatever was there, or changes
/// nothing if `write` fails. Unlike [`write_atomic`] this replaces a read-only file or a
/// symlink, and takes its permissions from the staged file `write` is given.
///
/// Every call stages under its own name in the same folder, so a copy left by a killed
/// process never stands in the way of the next one.
#[cfg(not(target_arch = "wasm32"))]
pub fn replace_with(
    path: &Path,
    durability: Durability,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    commit(stage(path, false)?, path, durability, write)
}

/// The complete new contents of a file, waiting beside it. Dropping this without
/// [`StagedFile::commit`] removes them and leaves the target as it was. In a browser they
/// wait in memory, where the files are.
pub struct StagedFile {
    // The path alone: a batch can stage more files than a process may hold open.
    #[cfg(not(target_arch = "wasm32"))]
    staged: tempfile::TempPath,
    #[cfg(target_arch = "wasm32")]
    staged: Vec<u8>,
    target: PathBuf,
}

/// Writes `contents` beside `path` without waiting for the disk, for a set of files that is
/// put in place only once every one of them has been written.
pub fn stage_file(path: &Path, contents: &[u8]) -> io::Result<StagedFile> {
    #[cfg(not(target_arch = "wasm32"))]
    let staged = {
        let mut staged = stage(path, false)?;
        io::Write::write_all(staged.as_file_mut(), contents)?;
        staged.into_temp_path()
    };
    #[cfg(target_arch = "wasm32")]
    let staged = contents.to_vec();
    Ok(StagedFile {
        staged,
        target: path.to_path_buf(),
    })
}

impl StagedFile {
    /// Puts the contents in place of whatever is at the target.
    pub fn commit(self) -> io::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        return self
            .staged
            .persist(&self.target)
            .map_err(|error| error.error);
        #[cfg(target_arch = "wasm32")]
        write(&self.target, self.staged)
    }

    /// The file this replaces.
    pub fn target(&self) -> &Path {
        &self.target
    }
}

/// Whether the file at `path` holds exactly `bytes`.
#[cfg(target_arch = "wasm32")]
pub fn same_contents(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    Ok(read_shared(path)?.as_slice() == bytes)
}

/// Whether the file at `path` holds exactly `bytes`. Reads no further than the first
/// difference, in small pieces.
#[cfg(not(target_arch = "wasm32"))]
pub fn same_contents(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    same_parts(path, &[bytes])
}

/// [`same_contents`] for bytes in several pieces, first to last.
#[cfg(not(target_arch = "wasm32"))]
fn same_parts(path: &Path, parts: &[&[u8]]) -> io::Result<bool> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let length: usize = parts.iter().map(|part| part.len()).sum();
    if file.metadata()?.len() != length as u64 {
        return Ok(false);
    }
    let mut buffer = [0; 16384];
    for expected in parts.iter().flat_map(|part| part.chunks(16384)) {
        let chunk = &mut buffer[..expected.len()];
        file.read_exact(chunk)?;
        if chunk != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(not(target_arch = "wasm32"))]
fn stage(target: &Path, private: bool) -> io::Result<tempfile::NamedTempFile> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".heron-save-");
    #[cfg(unix)]
    if !private {
        use std::os::unix::fs::PermissionsExt;
        // The umask takes away from this, as it does for any new file.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    #[cfg(not(unix))]
    let _ = private;
    builder.tempfile_in(parent)
}

#[cfg(not(target_arch = "wasm32"))]
fn commit(
    mut staged: tempfile::NamedTempFile,
    target: &Path,
    durability: Durability,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    write(staged.as_file_mut())?;
    if durability == Durability::Synced {
        staged.as_file().sync_all()?;
    }
    staged.persist(target).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_atomic_with(
    path: &Path,
    private: bool,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let (staged, target) = stage_atomic(path, private)?;
    commit(staged, &target, Durability::Synced, write)
}

/// An empty file beside the one `path` leads to, with its permissions, and where to put it.
#[cfg(not(target_arch = "wasm32"))]
fn stage_atomic(path: &Path, private: bool) -> io::Result<(tempfile::NamedTempFile, PathBuf)> {
    let target = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let staged = stage(&target, private)?;
    match std::fs::metadata(&target) {
        Ok(metadata) => {
            if metadata.permissions().readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "target file is read-only",
                ));
            }
            staged.as_file().set_permissions(metadata.permissions())?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok((staged, target))
}

/// [`write_atomic`] for contents that come a piece at a time: they wait beside the target
/// until [`AtomicWriter::commit`]. Dropping this removes them and leaves the target as it
/// was. In a browser they wait in memory, up to 1 GiB.
pub struct AtomicWriter {
    #[cfg(not(target_arch = "wasm32"))]
    staged: io::BufWriter<tempfile::NamedTempFile>,
    #[cfg(target_arch = "wasm32")]
    staged: Vec<u8>,
    target: PathBuf,
}

impl AtomicWriter {
    /// Starts the new contents of the file at `path`.
    pub fn create(path: &Path) -> io::Result<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        let (staged, target) = {
            let (staged, target) = stage_atomic(path, false)?;
            (io::BufWriter::new(staged), target)
        };
        #[cfg(target_arch = "wasm32")]
        let (staged, target) = (Vec::new(), path.to_path_buf());
        Ok(Self { staged, target })
    }

    /// Puts what was written in place of whatever is at the target.
    pub fn commit(self) -> io::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let staged = self.staged.into_inner().map_err(|e| e.into_error())?;
            commit(staged, &self.target, Durability::Synced, |_| Ok(()))
        }
        #[cfg(target_arch = "wasm32")]
        write(&self.target, self.staged)
    }
}

impl io::Write for AtomicWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(target_arch = "wasm32")]
        if self.staged.len() + bytes.len() > 1 << 30 {
            return Err(io::Error::other("The file is larger than 1 GiB"));
        }
        self.staged.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.staged.flush()
    }
}

/// Whether `path` is a file that can be read.
pub fn is_file(path: &Path) -> bool {
    #[cfg(target_arch = "wasm32")]
    return web::is_file(path);
    #[cfg(not(target_arch = "wasm32"))]
    path.is_file()
}

/// Whether `path` is a folder. On the web, one that holds a file.
pub fn is_dir(path: &Path) -> bool {
    #[cfg(target_arch = "wasm32")]
    return web::is_dir(path);
    #[cfg(not(target_arch = "wasm32"))]
    path.is_dir()
}

/// What a folder holds, files and folders, sorted by path.
pub fn read_dir(path: &Path) -> io::Result<Vec<PathBuf>> {
    #[cfg(target_arch = "wasm32")]
    return web::read_dir(path);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<_>>()?;
        entries.sort();
        Ok(entries)
    }
}

/// Share one entry budget across every source in a material rebuild.
pub const MATERIAL_ENTRY_LIMIT: usize = 100_000;

/// Scan a standalone library with a fresh entry budget.
pub fn material_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut remaining = MATERIAL_ENTRY_LIMIT;
    walk_materials(root, &mut remaining)
}

/// Count directories and ignored entries too. Failed scans still consume work.
/// A folder below `root` that cannot be read is named on standard error and skipped.
pub fn walk_materials(root: &Path, remaining: &mut usize) -> io::Result<Vec<PathBuf>> {
    walk_materials_with(root, remaining, |path, error| {
        eprintln!("Skipped texture folder {}: {error}", path.display());
    })
}

/// [`walk_materials`], with each folder that could not be read in full handed to `skipped`.
/// An unreadable `root` and a scan over its limits are still errors.
pub fn walk_materials_with(
    root: &Path,
    remaining: &mut usize,
    mut skipped: impl FnMut(&Path, &io::Error),
) -> io::Result<Vec<PathBuf>> {
    let mut pending = vec![(root.to_owned(), 0)];
    let mut files = Vec::new();
    while let Some((dir, depth)) = pending.pop() {
        if depth > 64 {
            return Err(io::Error::other("Texture folder nesting exceeds 64 levels"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let entries = std::fs::read_dir(&dir).map(|entries| {
            entries.map(|entry| {
                let entry = entry?;
                let kind = entry.file_type()?;
                Ok::<_, io::Error>((entry.path(), kind.is_dir(), kind.is_file()))
            })
        });
        #[cfg(target_arch = "wasm32")]
        let entries = read_dir(&dir).map(|entries| {
            entries.into_iter().map(|p| {
                let folder = is_dir(&p);
                Ok::<_, io::Error>((p, folder, !folder))
            })
        });
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) if depth > 0 => {
                skipped(&dir, &error);
                continue;
            }
            Err(error) => return Err(error),
        };
        for entry in entries {
            *remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("Too many texture folder entries"))?;
            let (path, directory, file) = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    skipped(&dir, &error);
                    continue;
                }
            };
            if directory {
                pending.push((path, depth + 1));
            } else if file {
                files.push(path);
            }
        }
    }
    Ok(files)
}

#[cfg(all(test, unix))]
#[test]
fn material_scan_skips_links_and_limits_work() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("textures");
    std::fs::create_dir(&folder).unwrap();
    let image = folder.join("a.png");
    std::fs::write(&image, []).unwrap();
    std::os::unix::fs::symlink(&folder, folder.join("cycle")).unwrap();
    std::os::unix::fs::symlink(&image, folder.join("other.png")).unwrap();
    assert_eq!(material_files(root.path()).unwrap(), vec![image]);
    let mut remaining = 4;
    assert_eq!(
        walk_materials(root.path(), &mut remaining).unwrap().len(),
        1
    );
    assert_eq!(remaining, 0);
    assert!(walk_materials(&folder, &mut remaining).is_err());
    let mut short = 2;
    assert!(walk_materials(root.path(), &mut short).is_err());
    assert_eq!(short, 0);
}

#[cfg(all(test, unix))]
#[test]
fn material_scan_skips_an_unreadable_folder_and_keeps_the_rest() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let image = root.path().join("a.png");
    std::fs::write(&image, []).unwrap();
    let locked = root.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    let allow = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o000);
    // Permissions do not stop the superuser.
    let enforced = std::fs::read_dir(&locked).is_err();
    let mut skipped = Vec::new();
    let mut remaining = MATERIAL_ENTRY_LIMIT;
    let files = walk_materials_with(root.path(), &mut remaining, |path, _| {
        skipped.push(path.to_owned());
    });
    let itself = material_files(&locked);
    allow(0o700);
    assert_eq!(files.unwrap(), vec![image]);
    if enforced {
        assert_eq!(skipped, vec![locked]);
        assert!(itself.is_err());
    }
}

/// Deletes a file.
pub fn remove_file(path: &Path) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    return web::remove(path);
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::remove_file(path)
}

/// Renames a file, replacing whatever was at `to`.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    return web::rename(from, to);
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::rename(from, to)
}

/// Makes a folder and its parents. Folders need no making on the web.
pub fn create_dir_all(path: &Path) -> io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    std::fs::create_dir_all(path)
}

#[cfg(target_arch = "wasm32")]
pub use web::{
    changed_since, changes_since, preload, set_fallback, set_write_hook, snapshot_required, store,
    visit_changes_since,
};

#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod web {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io;
    use std::path::{Path, PathBuf};

    /// What is told of each write: the path and its new contents, or `None` for a removal.
    type WriteHook = fn(&Path, Option<&[u8]>);
    /// Where a file that is not in memory is looked for next.
    type Fallback = fn(&Path) -> Option<&'static [u8]>;
    /// Files changed since a revision, each with its contents, or `None` if it was removed.
    type Changes = Vec<(PathBuf, Option<Vec<u8>>)>;

    // Bound paths of files which no longer exist. Readers older than a
    // compaction must start from a fresh worker and receive a full snapshot.
    const MAX_DELETIONS: usize = 4096;
    thread_local! {
        static COMPACTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        static FILES: RefCell<BTreeMap<PathBuf, super::SharedBytes>> = const { RefCell::new(BTreeMap::new()) };
        static CHANGED: RefCell<BTreeMap<PathBuf, u64>> = const { RefCell::new(BTreeMap::new()) };
        static REVISION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        static HOOK: RefCell<Option<WriteHook>> = const { RefCell::new(None) };
        static FALLBACK: RefCell<Option<Fallback>> = const { RefCell::new(None) };
    }

    /// Puts files in place before the editor starts: those the page kept from earlier
    /// visits, and the data the package ships.
    pub fn preload(files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>) {
        for (path, contents) in files {
            store(path, contents);
        }
    }

    /// Sets what every [`super::write`] (with the new contents) and every
    /// [`super::remove_file`] (with none) is handed once memory holds the change.
    pub fn set_write_hook(hook: fn(&Path, Option<&[u8]>)) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
    }

    /// Sets where a file that is not in memory is looked for next.
    pub fn set_fallback(fallback: fn(&Path) -> Option<&'static [u8]>) {
        FALLBACK.with(|slot| *slot.borrow_mut() = Some(fallback));
    }

    /// Puts a file in memory without handing it to the hook: one the page brought in
    /// itself, such as a map the user picked, which it stores on its own.
    pub fn store(path: PathBuf, contents: Vec<u8>) {
        FILES.with(|all| {
            all.borrow_mut()
                .insert(path.clone(), std::sync::Arc::new(contents))
        });
        changed(&path);
    }

    fn changed(path: &Path) {
        let revision = REVISION.with(|version| {
            let next = version
                .get()
                .checked_add(1)
                .expect("virtual file revision overflow");
            version.set(next);
            next
        });
        CHANGED.with(|files| {
            let mut versions = files.borrow_mut();
            versions.insert(path.to_path_buf(), revision);
            FILES.with(|all| {
                let live = all.borrow();
                // Every live path has a revision. The remainder are tombstones.
                if versions.len().saturating_sub(live.len()) > MAX_DELETIONS {
                    versions.retain(|name, _| live.contains_key(name));
                    COMPACTED.with(|floor| floor.set(revision));
                }
            });
        });
    }

    /// True if the receiver's mirror must be reset before requesting changes.
    /// Revision zero always describes an empty mirror.
    pub fn snapshot_required(since: u64) -> bool {
        since == 0 || since < COMPACTED.with(std::cell::Cell::get)
    }

    /// Whether this path was written or removed since the given revision.
    /// Conservatively true for revisions older than the retained change log.
    pub fn changed_since(path: &Path, since: u64) -> bool {
        since < COMPACTED.with(std::cell::Cell::get)
            || CHANGED.with(|files| files.borrow().get(path).is_some_and(|&v| v > since))
    }

    /// A coalesced snapshot of files changed after `since`, including deletions.
    /// When [`snapshot_required`] is true, replace the mirror with all current files.
    /// Otherwise unchanged large images are not copied.
    pub fn changes_since(since: u64) -> (u64, Changes) {
        let mut changes = Vec::new();
        let revision = visit_changes_since(since, |path, bytes| {
            changes.push((path.to_path_buf(), bytes.map(<[u8]>::to_vec)));
        });
        (revision, changes)
    }

    /// Visit the same snapshot or deltas as [`changes_since`] without cloning.
    /// Reset the receiving mirror first if [`snapshot_required`] is true. The callback must
    /// not mutate the virtual file store while its files are borrowed.
    pub fn visit_changes_since(since: u64, mut visit: impl FnMut(&Path, Option<&[u8]>)) -> u64 {
        let revision = REVISION.with(std::cell::Cell::get);
        if since >= revision {
            return revision;
        }
        if snapshot_required(since) {
            FILES.with(|all| {
                for (path, bytes) in all.borrow().iter() {
                    visit(path, Some(bytes.as_slice()));
                }
            });
            return revision;
        }
        CHANGED.with(|changed| {
            FILES.with(|all| {
                let all = all.borrow();
                for (path, _) in changed
                    .borrow()
                    .iter()
                    .filter(|(_, version)| **version > since)
                {
                    visit(path, all.get(path).map(|bytes| bytes.as_slice()));
                }
            })
        });
        revision
    }

    fn fallback(path: &Path) -> Option<&'static [u8]> {
        FALLBACK
            .with(|slot| *slot.borrow())
            .and_then(|fallback| fallback(path))
    }

    pub fn read_shared(path: &Path) -> io::Result<super::SharedBytes> {
        if let Some(contents) = FILES.with(|all| all.borrow().get(path).cloned()) {
            return Ok(contents);
        }
        fallback(path)
            .map(|bytes| std::sync::Arc::new(bytes.to_vec()))
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    pub fn read(path: &Path) -> io::Result<Vec<u8>> {
        if let Some(contents) = FILES.with(|all| all.borrow().get(path).map(|b| b.as_ref().clone()))
        {
            return Ok(contents);
        }
        fallback(path)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    pub fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
        store(path.to_path_buf(), contents.to_vec());
        if let Some(hook) = HOOK.with(|slot| *slot.borrow()) {
            hook(path, Some(contents));
        }
        Ok(())
    }

    pub fn write_batch(files: &[(PathBuf, &[u8])]) -> io::Result<()> {
        let mut paths = std::collections::BTreeSet::new();
        for (path, _) in files {
            if !paths.insert(path) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Duplicate export target",
                ));
            }
        }
        // Publish the full in-memory snapshot before notifying any observer.
        for (path, bytes) in files {
            store(path.clone(), bytes.to_vec());
        }
        if let Some(hook) = HOOK.with(|slot| *slot.borrow()) {
            for (path, bytes) in files {
                hook(path, Some(bytes));
            }
        }
        Ok(())
    }

    pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
        // Only stored files can be moved. A bundled fallback has no removable source.
        let bytes = FILES
            .with(|all| {
                let mut files = all.borrow_mut();
                if from == to {
                    return files.get(from).cloned();
                }
                let bytes = files.remove(from)?;
                files.insert(to.to_owned(), bytes.clone());
                Some(bytes)
            })
            .ok_or(io::ErrorKind::NotFound)?;
        if from != to {
            changed(to);
            changed(from);
            if let Some(hook) = HOOK.with(|slot| *slot.borrow()) {
                hook(to, Some(&bytes));
                hook(from, None);
            }
        }
        Ok(())
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        if FILES.with(|all| all.borrow_mut().remove(path)).is_none() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        changed(path);
        if let Some(hook) = HOOK.with(|slot| *slot.borrow()) {
            hook(path, None);
        }
        Ok(())
    }

    pub fn is_file(path: &Path) -> bool {
        FILES.with(|all| all.borrow().contains_key(path)) || fallback(path).is_some()
    }

    pub fn is_dir(path: &Path) -> bool {
        FILES.with(|all| {
            all.borrow()
                .range(path.to_path_buf()..)
                .next()
                .is_some_and(|(file, _)| file != path && file.starts_with(path))
        })
    }

    /// The files and folders right inside `path`: every file below it, cut down to the
    /// part one level in.
    pub fn read_dir(path: &Path) -> io::Result<Vec<PathBuf>> {
        // BTreeMap groups all descendants of one child together. Avoid allocating
        // a joined path per grandchild and inserting it into a second tree.
        FILES.with(|all| {
            let files = all.borrow();
            let mut entries = Vec::new();
            let mut previous = None;
            for (file, _) in files
                .range(path.to_owned()..)
                .take_while(|(file, _)| file.starts_with(path))
            {
                if let Some(first) = file
                    .strip_prefix(path)
                    .ok()
                    .and_then(|p| p.components().next())
                {
                    if previous != Some(first) {
                        entries.push(path.join(first));
                        previous = Some(first);
                    }
                }
            }
            if entries.is_empty() {
                return Err(io::ErrorKind::NotFound.into());
            }
            Ok(entries)
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn rename_moves_the_snapshot_once_and_same_path_is_a_noop() {
            let a = Path::new("/backups/x.map");
            let b = Path::new("/backups/y.map");
            store(a.to_owned(), vec![7; 4096]);
            let snapshot = read_shared(a).unwrap();
            let before = REVISION.with(std::cell::Cell::get);
            rename(a, a).unwrap();
            assert!(!changed_since(a, before));
            assert_eq!(visit_changes_since(before, |_, _| panic!()), before);
            assert!(is_file(a));
            rename(a, b).unwrap();
            assert!(changed_since(a, before) && changed_since(b, before));
            assert!(!is_file(a));
            assert!(std::sync::Arc::ptr_eq(&snapshot, &read_shared(b).unwrap()));
            set_fallback(|p| (p == Path::new("/bundle")).then_some(b"old"));
            assert!(rename(Path::new("/bundle"), b).is_err());
            assert!(std::sync::Arc::ptr_eq(&snapshot, &read_shared(b).unwrap()));
        }

        #[test]
        fn virtual_batches_are_visible_together_and_reject_duplicate_paths() {
            let a = PathBuf::from("/bundle/a");
            let b = PathBuf::from("/bundle/b");
            assert!(write_batch(&[(a.clone(), b"1"), (a.clone(), b"2")]).is_err());
            assert!(!is_file(&a));
            set_write_hook(|_, _| {
                assert_eq!(read(Path::new("/bundle/a")).unwrap(), b"1");
                assert_eq!(read(Path::new("/bundle/b")).unwrap(), b"2");
            });
            write_batch(&[(a, b"1"), (b, b"2")]).unwrap();
        }

        #[test]
        fn directories_list_each_child_once_in_path_order() {
            for path in ["/art/b/1", "/art/a", "/art/b/2", "/art/c/d/3", "/artwork/4"] {
                store(path.into(), vec![]);
            }
            assert_eq!(
                read_dir(Path::new("/art")).unwrap(),
                [
                    PathBuf::from("/art/a"),
                    PathBuf::from("/art/b"),
                    PathBuf::from("/art/c")
                ]
            );
        }

        #[test]
        fn shared_snapshots_preserve_payload_and_survive_replacement_and_removal() {
            let path = Path::new("/shared-archive.pak");
            let payload = vec![7; 1024 * 1024];
            let pointer = payload.as_ptr();
            store(path.to_path_buf(), payload);
            let first = read_shared(path).unwrap();
            let second = read_shared(path).unwrap();
            assert_eq!(first.as_ptr(), pointer);
            assert!(std::sync::Arc::ptr_eq(&first, &second));
            let mut owned = read(path).unwrap();
            assert_ne!(owned.as_ptr(), pointer);
            owned[0] = 9;
            assert_eq!(first[0], 7);
            store(path.to_path_buf(), vec![3; 32]);
            let replacement = read_shared(path).unwrap();
            assert!(!std::sync::Arc::ptr_eq(&first, &replacement));
            remove(path).unwrap();
            assert!(read_shared(path).is_err());
            assert_eq!(replacement.as_slice(), &[3; 32]);
            assert_eq!(first.as_slice(), vec![7; 1024 * 1024]);
        }

        #[test]
        fn compaction_requires_empty_mirror_and_preserves_later_deletions() {
            store("/kept".into(), vec![1]);
            store("/bundle".into(), vec![2]);
            set_fallback(|path| (path == Path::new("/bundle")).then_some(b"fallback"));
            let (initial, _) = changes_since(0);
            remove(Path::new("/bundle")).unwrap();
            for i in 0..10_000 {
                let path = PathBuf::from(format!("/tmp/{i}"));
                store(path.clone(), vec![3]);
                remove(&path).unwrap();
            }
            assert!(snapshot_required(initial));
            assert!(changed_since(Path::new("/bundle"), initial));
            assert_eq!(read(Path::new("/bundle")).unwrap(), b"fallback");
            assert!(CHANGED.with(|files| files.borrow().len()) <= MAX_DELETIONS + 1);
            let (current, files) = changes_since(initial);
            assert_eq!(files, vec![(PathBuf::from("/kept"), Some(vec![1]))]);
            assert_eq!(changes_since(0).1, files);
            assert!(!snapshot_required(current));
            remove(Path::new("/kept")).unwrap();
            assert_eq!(
                changes_since(current).1,
                vec![(PathBuf::from("/kept"), None)]
            );
        }

        #[test]
        fn snapshots_coalesce_edits_and_deletions_without_copying_unchanged_images() {
            FILES.with(|all| all.borrow_mut().clear());
            CHANGED.with(|all| all.borrow_mut().clear());
            REVISION.with(|r| r.set(0));
            COMPACTED.with(|r| r.set(0));
            preload([
                (PathBuf::from("/image.png"), vec![1; 1024]),
                (PathBuf::from("/map.map"), vec![2]),
            ]);
            let (initial, files) = changes_since(0);
            assert_eq!(files.len(), 2);
            assert!(changes_since(initial).1.is_empty());
            let mut visited = 0;
            assert_eq!(
                visit_changes_since(0, |path, bytes| {
                    FILES.with(|all| {
                        assert_eq!(bytes.unwrap().as_ptr(), all.borrow()[path].as_ptr())
                    });
                    visited += 1;
                }),
                initial
            );
            assert_eq!(visited, 2);
            write(Path::new("/map.map"), &[3]).unwrap();
            write(Path::new("/map.map"), &[4]).unwrap();
            let (edited, files) = changes_since(initial);
            assert_eq!(files, vec![(PathBuf::from("/map.map"), Some(vec![4]))]);
            remove(Path::new("/map.map")).unwrap();
            assert_eq!(
                changes_since(edited).1,
                vec![(PathBuf::from("/map.map"), None)]
            );
            let mut deletions = 0;
            visit_changes_since(edited, |path, bytes| {
                assert_eq!(path, Path::new("/map.map"));
                assert!(bytes.is_none());
                deletions += 1;
            });
            assert_eq!(deletions, 1);
            assert_eq!(read(Path::new("/image.png")).unwrap().len(), 1024);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod atomic_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn failed_atomic_write_preserves_the_original_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.map");
        std::fs::write(&path, "original map").unwrap();
        let error = write_atomic_with(&path, false, |file| {
            file.write_all(b"partial replacement")?;
            Err(io::Error::other("simulated disk failure"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "simulated disk failure");
        assert_eq!(std::fs::read(&path).unwrap(), b"original map");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        write_atomic(&path, b"complete replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"complete replacement");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_atomic_create_or_rename_leaves_no_staged_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.map");
        assert!(write_atomic_with(&path, false, |_| Err(io::Error::other("failed"))).is_err());
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let target = dir.path().join("directory.map");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), b"original").unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_shared_like_any_other_unless_it_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |name: &str| {
            let metadata = std::fs::metadata(dir.path().join(name)).unwrap();
            metadata.permissions().mode() & 0o777
        };
        std::fs::File::create(dir.path().join("plain")).unwrap();
        write_atomic(&dir.path().join("map"), b"map").unwrap();
        write_atomic_private(&dir.path().join("store"), b"store").unwrap();
        assert_eq!(mode("map"), mode("plain"));
        assert_eq!(mode("store"), 0o600);
    }

    #[test]
    fn replacing_keeps_the_old_file_on_failure_and_ignores_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.bsp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(dir.path().join(".heron-save-left"), b"killed").unwrap();
        for durability in [Durability::Synced, Durability::Fast] {
            assert!(replace_with(&path, durability, |file| {
                file.write_all(b"half")?;
                Err(io::Error::other("stopped"))
            })
            .is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
        }
        // A copy of a read-only file is read-only too, and still gets replaced next time.
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        replace_with(&path, Durability::Synced, |file| file.write_all(b"new")).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_preserves_symlinks_permissions_and_readonly_files() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.map");
        let link = dir.path().join("link.map");
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink("target.map", &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o440)).unwrap();
        assert_eq!(
            write_atomic(&link, b"forbidden").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        // Restore write permission for cleanup on every supported Unix filesystem.
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    }
}
