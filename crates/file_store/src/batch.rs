//! Stage a complete native export before replacing any of its files.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

struct Staged {
    target: PathBuf,
    /// The staging folder shared by every target in the same parent.
    folder: PathBuf,
    /// Tells this target's files in the staging folder from its neighbours'.
    index: usize,
    existed: bool,
}

impl Staged {
    fn new_path(&self) -> PathBuf {
        self.folder.join(format!("new-{}", self.index))
    }

    fn old_path(&self) -> PathBuf {
        self.folder.join(format!("old-{}", self.index))
    }
}

/// Keeps the original contents of `target` at `backup`. A hard link retains the previous
/// inode without duplicating its payload; a file system without them gets a synced copy.
fn back_up(
    target: &Path,
    backup: &Path,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if link(target, backup).is_err() {
        fs::copy(target, backup)?;
        File::open(backup)?.sync_all()?;
    }
    Ok(())
}

/// Serializes cooperating exports to a directory and rolls back a failed commit.
/// A file that already holds its new contents is left alone, timestamp included.
pub fn write_batch_atomic(directory: &Path, files: &[(PathBuf, &[u8])]) -> io::Result<()> {
    write_batch_atomic_parts(directory, &in_parts(files))
}

fn in_parts<'a>(files: &[(PathBuf, &'a [u8])]) -> Vec<(PathBuf, Vec<&'a [u8]>)> {
    let part = |(path, bytes): &(PathBuf, &'a [u8])| (path.clone(), vec![*bytes]);
    files.iter().map(part).collect()
}

/// [`write_batch_atomic`] for contents in several pieces, first to last.
pub fn write_batch_atomic_parts(
    directory: &Path,
    files: &[(PathBuf, Vec<&[u8]>)],
) -> io::Result<()> {
    write_batch_with(directory, files, |from, to| fs::rename(from, to))
}

fn write_batch_with(
    directory: &Path,
    files: &[(PathBuf, Vec<&[u8]>)],
    mut replace: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    // Keep the lock inode in place. Removing it would let another export lock a
    // different inode while an existing waiter still holds this one.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".heron-export.lock"))?;
    crate::try_lock_briefly(&lock).map_err(io::Error::other)?;
    let mut staged = Vec::with_capacity(files.len());
    let mut targets = std::collections::HashSet::with_capacity(files.len());
    let mut parents = std::collections::HashMap::<PathBuf, PathBuf>::new();
    // One staging folder for each parent that has something to replace.
    let mut folders = std::collections::HashMap::<PathBuf, tempfile::TempDir>::new();
    let lock_path = directory.canonicalize()?.join(".heron-export.lock");
    for (index, (path, parts)) in files.iter().enumerate() {
        let target = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => path.canonicalize()?,
            _ => path.clone(),
        };
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if !parents.contains_key(parent) {
            fs::create_dir_all(parent)?;
            parents.insert(parent.to_owned(), parent.canonicalize()?);
        }
        let target = parents[parent].join(target.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Export target has no file name",
            )
        })?);
        if target == lock_path {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Export target is the batch lock",
            ));
        }
        if !targets.insert(target.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Duplicate export target",
            ));
        }
        let metadata = match fs::metadata(&target) {
            Ok(metadata) => {
                if !metadata.is_file() || metadata.permissions().readonly() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("Cannot replace {}", target.display()),
                    ));
                }
                Some(metadata)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        // A file that cannot be compared is staged like a changed one.
        if metadata.is_some() && crate::same_parts(&target, parts).unwrap_or(false) {
            continue;
        }
        let parent = &parents[parent];
        if !folders.contains_key(parent) {
            let folder = tempfile::Builder::new()
                .prefix(".heron-export-")
                .tempdir_in(parent)?;
            folders.insert(parent.clone(), folder);
        }
        let entry = Staged {
            folder: folders[parent].path().to_owned(),
            target,
            index,
            existed: metadata.is_some(),
        };
        let mut file = File::create(entry.new_path())?;
        for part in parts {
            file.write_all(part)?;
        }
        if let Some(metadata) = &metadata {
            file.set_permissions(metadata.permissions())?;
            back_up(&entry.target, &entry.old_path(), |from, to| {
                fs::hard_link(from, to)
            })?;
        }
        file.sync_all()?;
        staged.push(entry);
    }
    for (index, entry) in staged.iter().enumerate() {
        if let Err(error) = replace(&entry.new_path(), &entry.target) {
            let mut recovery = Vec::new();
            let mut kept = std::collections::HashSet::new();
            for old in staged[..index].iter().rev() {
                let restored = if old.existed {
                    replace(&old.old_path(), &old.target)
                } else {
                    fs::remove_file(&old.target)
                };
                if let Err(reason) = restored {
                    recovery.push(if old.existed {
                        // Retain the original bytes if another filesystem failure prevents rollback.
                        kept.insert(old.old_path());
                        format!(
                            "{}: {reason}; backup in {}",
                            old.target.display(),
                            old.old_path().display()
                        )
                    } else {
                        format!("{}: {reason}", old.target.display())
                    });
                }
            }
            for (_, folder) in folders {
                if !kept.iter().any(|backup| backup.starts_with(folder.path())) {
                    continue;
                }
                let folder = folder.keep();
                // Only the originals that could not be put back are worth keeping.
                for spare in fs::read_dir(folder).into_iter().flatten().flatten() {
                    if !kept.contains(&spare.path()) {
                        let _ = fs::remove_file(spare.path());
                    }
                }
            }
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "Could not replace {}: {error}{}",
                    entry.target.display(),
                    if recovery.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", recovery.join("; "))
                    }
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::try_lock_briefly;
    use std::time::Duration;

    #[test]
    fn a_lock_released_within_moments_is_taken_and_a_held_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let open = || fs::File::create(dir.path().join("lock")).unwrap();
        let held = open();
        held.try_lock().unwrap();
        assert!(matches!(
            try_lock_briefly(&open()),
            Err(fs::TryLockError::WouldBlock)
        ));
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(5));
                drop(held);
            });
            try_lock_briefly(&open()).unwrap();
        });
    }

    fn outputs(root: &Path) -> Vec<(PathBuf, &'static [u8])> {
        vec![
            (root.join("scene"), b"new scene"),
            (root.join("mesh"), b"new mesh"),
        ]
    }

    #[test]
    fn batch_cannot_replace_the_export_lock() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join(".heron-export.lock");
        assert!(write_batch_atomic(root.path(), &[(lock.clone(), b"wrong")]).is_err());
        assert_eq!(fs::read(lock).unwrap(), b"");
    }

    #[test]
    fn batch_staging_failure_preserves_every_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let files = outputs(root.path());
        fs::write(&files[0].0, b"original scene").unwrap();
        fs::create_dir(&files[1].0).unwrap();
        assert!(write_batch_atomic(root.path(), &files).is_err());
        assert_eq!(fs::read(&files[0].0).unwrap(), b"original scene");
        assert!(files[1].0.is_dir());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
    }

    #[test]
    fn batch_commit_failure_restores_old_files_removes_new_files_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![
            (root.path().join("scene"), b"new scene".as_slice()),
            (root.path().join("new texture"), b"texture".as_slice()),
            (root.path().join("mesh"), b"new mesh".as_slice()),
        ];
        fs::write(&files[0].0, b"original scene").unwrap();
        fs::write(&files[2].0, b"original mesh").unwrap();
        let error = write_batch_with(root.path(), &in_parts(&files), |from, to| {
            if to.file_name() == files[2].0.file_name() {
                Err(io::Error::other("simulated commit failure"))
            } else {
                fs::rename(from, to)
            }
        })
        .unwrap_err();
        assert!(error.to_string().contains("simulated commit failure"));
        assert_eq!(fs::read(&files[0].0).unwrap(), b"original scene");
        assert_eq!(fs::read(&files[2].0).unwrap(), b"original mesh");
        assert!(!files[1].0.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
        write_batch_atomic(root.path(), &files).unwrap();
        for (path, bytes) in files {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn batch_rejects_a_concurrent_export_and_preserves_permissions_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let files = outputs(root.path());
        let lock = File::create(root.path().join(".heron-export.lock")).unwrap();
        lock.lock().unwrap();
        assert!(write_batch_atomic(root.path(), &files).is_err());
        assert!(!files[0].0.exists());
        drop(lock);
        write_batch_atomic(root.path(), &files).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            fs::set_permissions(&files[0].0, fs::Permissions::from_mode(0o640)).unwrap();
            let link = root.path().join("link");
            symlink(&files[0].0, &link).unwrap();
            write_batch_atomic(root.path(), &[(link.clone(), b"replacement")]).unwrap();
            assert!(fs::symlink_metadata(link).unwrap().file_type().is_symlink());
            assert_eq!(fs::read(&files[0].0).unwrap(), b"replacement");
            assert_eq!(
                fs::metadata(&files[0].0).unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
    }
    #[test]
    fn a_failed_rollback_keeps_the_original_bytes_and_names_them() {
        let root = tempfile::tempdir().unwrap();
        let files = outputs(root.path());
        fs::write(&files[0].0, b"original scene").unwrap();
        fs::write(&files[1].0, b"original mesh").unwrap();
        let mut backup = PathBuf::new();
        let error = write_batch_with(root.path(), &in_parts(&files), |from, to| {
            if from
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("old")
            {
                backup = from.to_owned();
                return Err(io::Error::other("simulated rollback failure"));
            }
            if to.file_name() == files[1].0.file_name() {
                return Err(io::Error::other("simulated commit failure"));
            }
            fs::rename(from, to)
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("simulated commit failure"), "{error}");
        assert!(error.contains("simulated rollback failure"), "{error}");
        assert!(error.contains(&backup.display().to_string()), "{error}");
        assert_eq!(fs::read(&backup).unwrap(), b"original scene");
        assert_eq!(fs::read_dir(backup.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(fs::read(&files[1].0).unwrap(), b"original mesh");
    }

    #[test]
    fn an_original_is_copied_where_hard_links_are_not_available() {
        let root = tempfile::tempdir().unwrap();
        let (target, backup) = (root.path().join("mesh"), root.path().join("old"));
        fs::write(&target, b"original").unwrap();
        back_up(&target, &backup, |_, _| {
            Err(io::ErrorKind::Unsupported.into())
        })
        .unwrap();
        fs::write(&target, b"changed").unwrap();
        assert_eq!(fs::read(&backup).unwrap(), b"original");
    }

    #[test]
    fn contents_in_pieces_are_written_in_order_and_compared_as_a_whole() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mesh");
        let (long, tail) = (vec![7; 20_000], b"tail".as_slice());
        let write = |parts: Vec<&[u8]>| {
            write_batch_atomic_parts(root.path(), &[(path.clone(), parts)]).unwrap();
        };
        write(vec![b"head", &long, tail]);
        let whole = [b"head", &long[..], tail].concat();
        assert_eq!(fs::read(&path).unwrap(), whole);
        assert!(crate::same_parts(&path, &[&whole[..9], &whole[9..]]).unwrap());
        assert!(!crate::same_parts(&path, &[&whole[..9], &whole[8..]]).unwrap());
        write(vec![b"head", &long, b"tale"]);
        assert!(fs::read(&path).unwrap().ends_with(b"tale"));
    }

    #[test]
    fn a_batch_stages_once_per_folder_and_skips_unchanged_files() {
        let root = tempfile::tempdir().unwrap();
        let mut files = outputs(root.path());
        files.push((root.path().join("textures/a"), b"a"));
        files.push((root.path().join("textures/b"), b"b"));
        let replaced = |files: &[(PathBuf, &[u8])]| {
            let mut targets = Vec::new();
            let mut folders = std::collections::HashSet::new();
            write_batch_with(root.path(), &in_parts(files), |from, to| {
                folders.insert(from.parent().unwrap().to_owned());
                targets.push(to.file_name().unwrap().to_owned());
                fs::rename(from, to)
            })
            .unwrap();
            (targets.len(), folders.len())
        };
        assert_eq!(replaced(&files), (4, 2));
        assert_eq!(replaced(&files), (0, 0));
        files[0].1 = b"new scenE";
        assert_eq!(replaced(&files), (1, 1));
        for (path, bytes) in &files {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        // The lock, the two files and the textures folder.
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 4);
        assert_eq!(
            fs::read_dir(root.path().join("textures")).unwrap().count(),
            2
        );
    }
}
