//! The example maps bundled with the editor.
//!
//! They are compressed inside the binary, in the order `bundled/maps.txt` lists them, which is
//! the order of the welcome window, and written to the configuration directory when first
//! needed. Their generator scripts use the MCP document API.

use crate::bundle;
#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// Where the examples are written, beside the preferences.
pub fn directory() -> PathBuf {
    crate::preferences::config_dir().join("examples")
}

/// Install missing examples and refresh previously installed originals.
/// Files changed by the user, and the editable Motion Lab project, stay intact.
pub fn ensure() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    return bundle::MAPS
        .iter()
        .map(|map| directory().join(map.name))
        .collect();
    #[cfg(not(target_arch = "wasm32"))]
    ensure_in(&directory())
}

/// The bundled text of the example at `path`, where [`ensure`] would have written it.
pub fn bundled(path: &Path) -> Option<&'static str> {
    let file = path.strip_prefix(directory()).ok()?;
    bundle::MAPS
        .iter()
        .find(|map| Path::new(map.name) == file)
        .map(|map| map.text())
}

#[cfg(not(target_arch = "wasm32"))]
type Installed = std::collections::BTreeMap<String, [u8; 32]>;

#[cfg(not(target_arch = "wasm32"))]
fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).into()
}

#[cfg(not(target_arch = "wasm32"))]
fn install_sample(
    dir: &Path,
    name: &str,
    bytes: impl FnOnce() -> Cow<'static, [u8]>,
    bundled: [u8; 32],
    installed: &mut Installed,
) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    let editable = name.starts_with("motion_lab/");
    if path.is_file() {
        // When the bundle hasn't changed we needn't even read the user file.
        if editable || installed.get(name) == Some(&bundled) {
            return Ok(path);
        }
        let current = digest(&std::fs::read(&path)?);
        if current == bundled {
            // Adopt an unchanged example from an installation predating this index.
            installed.insert(name.to_owned(), bundled);
            return Ok(path);
        }
        if installed.get(name) != Some(&current) {
            // Local edits or unknown history. Never replace either on an upgrade.
            return Ok(path);
        }
    } else if path.try_exists()? {
        return Err(std::io::Error::other("Expected an example file"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::files::write_atomic(&path, bytes())?;
    if !editable {
        installed.insert(name.to_owned(), bundled);
    }
    Ok(path)
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_in(dir: &Path) -> Vec<PathBuf> {
    let files = bundle::RESOURCES
        .iter()
        .map(|file| (file, false))
        .chain(bundle::MAPS.iter().map(|map| (map, true)));
    let index = dir.join(".heron-samples.json");
    let previous = std::fs::read(&index).ok();
    let mut installed = previous
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Installed>(bytes).ok())
        .unwrap_or_default();
    let mut paths = Vec::with_capacity(bundle::MAPS.len());
    for (file, is_map) in files {
        let bytes = || file.bytes();
        if let Ok(path) = install_sample(dir, file.name, bytes, file.digest, &mut installed) {
            if is_map {
                paths.push(path);
            }
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&installed) {
        if previous.as_deref() != Some(&bytes) {
            let _ = crate::files::write_atomic(&index, bytes);
        }
    }
    paths
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn upgrades_refresh_original_files_but_preserve_user_edits_and_unknown_history() {
        let dir =
            std::env::temp_dir().join(format!("heron-samples-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut installed = Installed::new();
        for name in ["example.map", "textures/stone.png"] {
            let path = install_sample(&dir, name, || b"one".into(), digest(b"one"), &mut installed)
                .unwrap();
            install_sample(&dir, name, || b"two".into(), digest(b"two"), &mut installed).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"two");
            std::fs::write(&path, b"my edits").unwrap();
            install_sample(
                &dir,
                name,
                || b"three".into(),
                digest(b"three"),
                &mut installed,
            )
            .unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"my edits");
            installed.clear();
            install_sample(
                &dir,
                name,
                || b"four".into(),
                digest(b"four"),
                &mut installed,
            )
            .unwrap();
            assert_eq!(std::fs::read(path).unwrap(), b"my edits");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_bundled_map_parses() {
        let bounds = geometry_math::bbox::Bbox3d::from_scalars(-16384.0, 16384.0);
        for sample in &bundle::MAPS {
            let map = map_model::io::map_reader::read_map(sample.text(), None)
                .unwrap_or_else(|e| panic!("{} does not parse: {e}", sample.name));
            let tree = map_model::node::build_tree(&map, &bounds);
            assert!(
                !map_model::node::brushes(&tree.world).is_empty(),
                "{} has no brushes",
                sample.name
            );
        }
    }

    #[test]
    fn canal_demo_opens_with_bundled_textures_and_no_dropped_brushes() {
        let dir = std::env::temp_dir().join(format!("heron-demo-resources-{}", std::process::id()));
        ensure_in(&dir);
        let path = dir.join("lantern_lane/lantern_lane.map");
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed = map_model::io::map_reader::read_map(&text, None).unwrap();
        let bounds = geometry_math::bbox::Bbox3d::from_scalars(-16384.0, 16384.0);
        let tree = map_model::node::build_tree(&parsed, &bounds);
        let mut document =
            crate::document::Document::open(&path, crate::world::WorldBounds::default()).unwrap();
        document
            .load_definitions(dir.join("lantern_lane/lantern_lane.fgd"))
            .unwrap();
        // Keyframe and water entities are demonstrated by their dedicated lab maps.
        let demo_text = format!(
            "{}\n{}",
            text,
            include_str!("../../../demos/motion_lab/motion_lab.map")
        ) + include_str!("../../../demos/water_lab/water_lab.map");
        for definition in document.definitions().unwrap().placeable() {
            assert!(
                demo_text.contains(&format!("\"classname\" \"{}\"", definition.name)),
                "missing demo entity {}",
                definition.name
            );
        }
        let source_brushes: usize = parsed.entities.iter().map(|e| e.brushes.len()).sum();
        assert!(source_brushes > 2000);
        assert_eq!(document.brush_count(), source_brushes);
        assert_eq!(map_model::node::brushes(&tree.world).len(), source_brushes);
        for brush in map_model::node::brushes(&tree.world) {
            for face in brush.faces() {
                if face.material_name.starts_with("kenney_fantasy/") {
                    assert!(
                        document.materials().get(&face.material_name).is_some(),
                        "{}",
                        face.material_name
                    );
                }
            }
        }
        assert!(dir.join("lantern_lane/sounds/well.wav").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn motion_lab_is_portable_and_preserves_user_edits() {
        let dir =
            std::env::temp_dir().join(format!("heron-motion-resources-{}", std::process::id()));
        ensure_in(&dir);
        let map = dir.join("motion_lab/motion_lab.map");
        let doc = crate::document::Document::open(&map, Default::default()).unwrap();
        assert!(doc.brush_count() > 20);
        for file in [
            "godot/project.godot",
            "godot/maps/motion_lab.tscn",
            "godot/player.gd",
            "godot/verify.gd",
            "motion_lab.fgd",
        ] {
            assert!(dir.join("motion_lab").join(file).is_file(), "{file}");
        }
        std::fs::write(&map, "user map changes").unwrap();
        let player = dir.join("motion_lab/godot/player.gd");
        std::fs::write(&player, "user controller changes").unwrap();
        ensure_in(&dir);
        assert_eq!(std::fs::read_to_string(map).unwrap(), "user map changes");
        assert_eq!(
            std::fs::read_to_string(player).unwrap(),
            "user controller changes"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ensure_writes_then_leaves_alone() {
        let dir = std::env::temp_dir().join(format!("heron-samples-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();

        let first = ensure_in(&dir);
        assert_eq!(first.len(), bundle::MAPS.len());
        for path in &first {
            assert!(path.is_file());
        }

        let edited = dir.join("crate.map");
        std::fs::write(&edited, "user edits").unwrap();
        // A second call rewrites nothing: the mtimes stay put.
        let before: Vec<_> = first
            .iter()
            .map(|p| std::fs::metadata(p).unwrap().modified().unwrap())
            .collect();
        std::thread::sleep(web_time::Duration::from_millis(10));
        let second = ensure_in(&dir);
        let after: Vec<_> = second
            .iter()
            .map(|p| std::fs::metadata(p).unwrap().modified().unwrap())
            .collect();
        assert_eq!(before, after);
        assert_eq!(std::fs::read_to_string(edited).unwrap(), "user edits");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
