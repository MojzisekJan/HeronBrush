//! The maps the user has starred in the welcome window, so they float to the top.
//!
//! Stores one favourite map path per line beside `recent-documents` in the configuration directory.

use crate::recent_documents::normalized;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Where the list lives, beside the preferences file.
pub fn default_path() -> PathBuf {
    crate::preferences::config_dir().join("favourite-maps")
}

/// The starred paths that are still readable files.
pub fn load() -> BTreeSet<PathBuf> {
    load_from(&default_path())
}

fn load_from(store: &Path) -> BTreeSet<PathBuf> {
    stored(store)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| crate::files::is_file(path))
        .collect()
}

// The UI hides disconnected drives. Editing another favourite must not
// remove those entries from the persistent store.
fn stored(store: &Path) -> std::io::Result<BTreeSet<PathBuf>> {
    let text = match crate::files::read_to_string(store) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e),
    };
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// Whether `path` is starred.
pub fn is_favourite(path: &Path) -> bool {
    let canonical = normalized(path);
    crate::files::is_file(&canonical)
        && stored(&default_path()).is_ok_and(|paths| paths.contains(&canonical))
}

/// Stars `path` if it is not starred, unstars it if it is. Returns the new state.
pub fn toggle(path: &Path) -> bool {
    toggle_in(&default_path(), path)
}

fn toggle_in(store: &Path, path: &Path) -> bool {
    let canonical = normalized(path);
    let Ok(mut paths) = stored(store) else {
        return false;
    };
    let now_on = !paths.remove(&canonical);
    if now_on {
        paths.insert(canonical);
    }
    if write(store, &paths).is_ok() {
        now_on
    } else {
        !now_on
    }
}

/// Drops `path` from the list, e.g. when the map is deleted.
pub fn forget(path: &Path) {
    forget_in(&default_path(), path);
}

fn forget_in(store: &Path, path: &Path) {
    let Ok(mut paths) = stored(store) else {
        return;
    };
    let canonical = normalized(path);
    if paths.remove(&canonical) || paths.remove(path) {
        let _ = write(store, &paths);
    }
}

fn write(store: &Path, paths: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    if let Some(directory) = store.parent() {
        crate::files::create_dir_all(directory)?;
    }
    let mut body = String::new();
    for path in paths {
        body.push_str(&path.to_string_lossy());
        body.push('\n');
    }
    crate::files::write_atomic(store, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("heron-fav-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        dir
    }

    #[test]
    fn a_star_toggles_on_then_off() {
        let dir = scratch("toggle");
        let store = dir.join("favourite-maps");
        let map = dir.join("m.map");
        std::fs::write(&map, "").unwrap();

        assert!(toggle_in(&store, &map), "first toggle turns it on");
        assert!(load_from(&store).iter().any(|p| p.ends_with("m.map")));
        assert!(!toggle_in(&store, &map), "second toggle turns it off");
        assert!(load_from(&store).is_empty());
    }

    #[test]
    fn a_starred_path_that_is_gone_is_not_returned() {
        let dir = scratch("gone");
        let store = dir.join("favourite-maps");
        let map = dir.join("m.map");
        std::fs::write(&map, "").unwrap();
        toggle_in(&store, &map);
        std::fs::remove_file(&map).unwrap();
        assert!(load_from(&store).is_empty());
    }

    #[test]
    fn editing_other_favourites_preserves_temporarily_unavailable_files() {
        let dir = scratch("offline");
        let store = dir.join("favourite-maps");
        let external = dir.join("external.map");
        let local = dir.join("local.map");
        std::fs::write(&external, "").unwrap();
        std::fs::write(&local, "").unwrap();
        assert!(toggle_in(&store, &external));
        std::fs::remove_file(&external).unwrap();
        assert!(toggle_in(&store, &local));
        assert_eq!(load_from(&store).len(), 1);
        std::fs::write(&external, "").unwrap();
        assert_eq!(load_from(&store).len(), 2);
        std::fs::remove_file(&external).unwrap();
        forget_in(&store, &external);
        std::fs::write(&external, "").unwrap();
        assert_eq!(load_from(&store), BTreeSet::from([normalized(&local)]));
    }
}
