//! The list of recently opened maps, shown in the welcome window.
//!
//! Stores readable recent map paths, newest first, in a bounded list with one path per line in the
//! configuration directory.

use std::path::{Path, PathBuf};

/// How many paths are kept. `createRecentDocuments` passes 10.
const MAX: usize = 10;

/// Where the list lives, beside the preferences file.
pub fn default_path() -> PathBuf {
    crate::preferences::config_dir().join("recent-documents")
}

/// The recent documents, newest first, dropping any that is no longer a readable file.
///
/// `RecentDocuments::updateFilteredDocuments` with `checkRecentDocument`: a path that has
/// since been moved or deleted is filtered out rather than shown and then failing on a
/// click.
pub fn load() -> Vec<PathBuf> {
    load_from(&default_path())
}

fn load_from(store: &Path) -> Vec<PathBuf> {
    let Ok(text) = crate::files::read_to_string(store) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| crate::files::is_file(path))
        .take(MAX)
        .collect()
}

/// Drops `path` from the list, e.g. after the map is deleted or the user dismisses it
/// from the welcome window.
pub fn forget(path: &Path) {
    forget_in(&default_path(), path);
}

fn forget_in(store: &Path, path: &Path) {
    let canonical = normalized(path);
    let Ok(text) = crate::files::read_to_string(store) else {
        return;
    };
    // The raw lines, not `load_from`, so a line for a file that is now gone (the delete
    // case) is what this removes.
    let mut body = String::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let p = Path::new(line);
            p != canonical && p != path
        })
    {
        body.push_str(line);
        body.push('\n');
    }
    let _ = crate::files::write_atomic(store, body);
}

/// Moves `path` to the front of the list and writes it back.
///
/// `RecentDocuments::updatePath` then `insertPath`: the path is normalised, any earlier
/// copy of it removed, it goes on the front, and the list is capped. A map that is not
/// there now, as on a drive that is not connected, keeps its place without taking one from
/// the maps that are.
pub fn record(path: &Path) {
    record_in(&default_path(), path);
}

/// The path as the list writes it: canonical when it can be.
///
/// A path whose file is already gone -- the delete-then-forget case -- cannot be
/// canonicalised whole, but its parent still can, and on macOS it must be: the
/// temporary directory is reached through the `/var` -> `/private/var` symlink, so the
/// recorded (canonical) line and the naive fallback would name the same file two ways
/// and the forget would miss.
pub(crate) fn normalized(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(parent) = std::fs::canonicalize(parent) {
            return parent.join(name);
        }
    }
    path.to_path_buf()
}

fn record_in(store: &Path, path: &Path) {
    let text = match crate::files::read(store) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Writing now would replace a list that is still there.
        Err(_) => return,
    };
    let canonical = normalized(path);
    let (mut present, mut absent) = (1, 0);
    let mut paths = vec![canonical.clone()];
    paths.extend(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .filter(|existing| *existing != canonical)
            .filter(|existing| {
                let kept = if crate::files::is_file(existing) {
                    &mut present
                } else {
                    &mut absent
                };
                *kept += 1;
                *kept <= MAX
            }),
    );

    if let Some(directory) = store.parent() {
        let _ = crate::files::create_dir_all(directory);
    }
    let mut body = String::new();
    for path in paths {
        body.push_str(&path.to_string_lossy());
        body.push('\n');
    }
    let _ = crate::files::write_atomic(store, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("heron-recent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        dir
    }

    #[test]
    fn a_recorded_path_comes_back_at_the_front() {
        let dir = scratch("front");
        let store = dir.join("recent-documents");
        let first = dir.join("first.map");
        let second = dir.join("second.map");
        std::fs::write(&first, "").unwrap();
        std::fs::write(&second, "").unwrap();

        record_in(&store, &first);
        record_in(&store, &second);

        let loaded = load_from(&store);
        assert_eq!(loaded.len(), 2);
        assert!(loaded[0].ends_with("second.map"));
        assert!(loaded[1].ends_with("first.map"));
    }

    #[test]
    fn recording_the_same_path_twice_keeps_one_entry() {
        let dir = scratch("dedupe");
        let store = dir.join("recent-documents");
        let map = dir.join("map.map");
        std::fs::write(&map, "").unwrap();

        record_in(&store, &map);
        record_in(&store, &map);

        assert_eq!(load_from(&store).len(), 1);
    }

    #[test]
    fn a_path_that_no_longer_exists_is_filtered_out() {
        let dir = scratch("missing");
        let store = dir.join("recent-documents");
        let map = dir.join("gone.map");
        std::fs::write(&map, "").unwrap();
        record_in(&store, &map);
        std::fs::remove_file(&map).unwrap();

        assert!(load_from(&store).is_empty());
    }

    #[test]
    fn maps_on_a_drive_that_is_away_stay_in_the_list() {
        let dir = scratch("away");
        let store = dir.join("recent-documents");
        let drive = dir.join("drive");
        std::fs::create_dir_all(&drive).unwrap();
        for name in ["one.map", "two.map"] {
            std::fs::write(drive.join(name), "").unwrap();
            record_in(&store, &drive.join(name));
        }
        let away = dir.join("away");
        std::fs::rename(&drive, &away).unwrap();
        for i in 0..MAX {
            let map = dir.join(format!("local{i}.map"));
            std::fs::write(&map, "").unwrap();
            record_in(&store, &map);
        }
        // The maps that are not there take no place from the ones that are.
        assert_eq!(load_from(&store).len(), MAX);
        for i in 1..MAX {
            forget_in(&store, &dir.join(format!("local{i}.map")));
        }
        std::fs::rename(&away, &drive).unwrap();
        let names: Vec<_> = load_from(&store)
            .iter()
            .map(|path| path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["local0.map", "two.map", "one.map"]);
        // Nor do lost maps gather without end.
        for i in 0..3 * MAX {
            let map = dir.join(format!("lost{i}.map"));
            std::fs::write(&map, "").unwrap();
            record_in(&store, &map);
            std::fs::remove_file(&map).unwrap();
        }
        let lines = std::fs::read_to_string(&store).unwrap().lines().count();
        assert!(lines <= 2 * MAX, "{lines}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_forgotten_path_is_dropped_even_after_the_file_is_gone() {
        let dir = scratch("forget");
        let store = dir.join("recent-documents");
        let a = dir.join("a.map");
        let b = dir.join("b.map");
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        record_in(&store, &a);
        record_in(&store, &b);

        std::fs::remove_file(&b).unwrap();
        forget_in(&store, &b);

        std::fs::write(&b, "").unwrap(); // recreate; its line should still be gone
        let loaded = load_from(&store);
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].ends_with("a.map"));
    }

    #[test]
    fn the_list_is_capped() {
        let dir = scratch("cap");
        let store = dir.join("recent-documents");
        for i in 0..(MAX + 5) {
            let map = dir.join(format!("map{i}.map"));
            std::fs::write(&map, "").unwrap();
            record_in(&store, &map);
        }
        assert_eq!(load_from(&store).len(), MAX);
    }
}
