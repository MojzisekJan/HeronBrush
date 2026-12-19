//! The example maps bundled with the editor.
//!
//! Bundled samples are embedded in the binary and written to the configuration directory when first
//! needed. Their generator scripts use the MCP document API.

use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
#[path = "motion_sample_resources.rs"]
mod motion_resources;
#[cfg(not(target_arch = "wasm32"))]
#[path = "sample_resources.rs"]
mod resources;

/// One bundled example.
pub struct Sample {
    /// The file it is written as; its stem is what the welcome window shows.
    pub file: &'static str,
    /// The `.map` text.
    pub map: &'static str,
}

/// Every bundled example, in the order the welcome window lists them.
pub const SAMPLES: &[Sample] = &[
    Sample {
        file: "motion_lab/motion_lab.map",
        map: include_str!("../../../demos/motion_lab/motion_lab.map"),
    },
    Sample {
        file: "water_lab/water_lab.map",
        map: include_str!("../../../demos/water_lab/water_lab.map"),
    },
    Sample {
        file: "lantern_lane/lantern_lane.map",
        map: include_str!("../../../demos/lantern_lane/lantern_lane.map"),
    },
    Sample {
        file: "dragon.map",
        map: include_str!("../../../assets/dragon.map"),
    },
    Sample {
        file: "bookshelf.map",
        map: include_str!("../../../assets/bookshelf.map"),
    },
    Sample {
        file: "bridge.map",
        map: include_str!("../../../assets/bridge.map"),
    },
    Sample {
        file: "airship.map",
        map: include_str!("../../../assets/airship.map"),
    },
    Sample {
        file: "boat.map",
        map: include_str!("../../../assets/boat.map"),
    },
    Sample {
        file: "plane.map",
        map: include_str!("../../../assets/plane.map"),
    },
    Sample {
        file: "windmill.map",
        map: include_str!("../../../assets/windmill.map"),
    },
    Sample {
        file: "locomotive.map",
        map: include_str!("../../../assets/locomotive.map"),
    },
    Sample {
        file: "tram.map",
        map: include_str!("../../../assets/tram.map"),
    },
    Sample {
        file: "truck.map",
        map: include_str!("../../../assets/truck.map"),
    },
    Sample {
        file: "bench.map",
        map: include_str!("../../../assets/bench.map"),
    },
    Sample {
        file: "crate.map",
        map: include_str!("../../../assets/crate.map"),
    },
    Sample {
        file: "lamp.map",
        map: include_str!("../../../assets/lamp.map"),
    },
    Sample {
        file: "pillar.map",
        map: include_str!("../../../assets/pillar.map"),
    },
];

/// Where the examples are written, beside the preferences.
pub fn directory() -> PathBuf {
    crate::preferences::config_dir().join("examples")
}

/// Install missing examples and refresh previously installed originals.
/// Files changed by the user, and the editable Motion Lab project, stay intact.
pub fn ensure() -> Vec<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    return SAMPLES
        .iter()
        .map(|sample| directory().join(sample.file))
        .collect();
    #[cfg(not(target_arch = "wasm32"))]
    ensure_in(&directory())
}

/// The bundled text of the example at `path`, where [`ensure`] would have written it.
pub fn bundled(path: &Path) -> Option<&'static str> {
    let file = path.strip_prefix(directory()).ok()?;
    SAMPLES
        .iter()
        .find(|sample| Path::new(sample.file) == file)
        .map(|sample| sample.map)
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
    bytes: &[u8],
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
    crate::files::write_atomic(&path, bytes)?;
    if !editable {
        installed.insert(name.to_owned(), bundled);
    }
    Ok(path)
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_in(dir: &Path) -> Vec<PathBuf> {
    // All bundled bytes are immutable, so hash them just once per editor process.
    static DIGESTS: std::sync::OnceLock<Vec<[u8; 32]>> = std::sync::OnceLock::new();
    let files = resources::FILES
        .iter()
        .chain(motion_resources::FILES)
        .map(|&(name, bytes)| (name, bytes, false))
        .chain(SAMPLES.iter().map(|s| (s.file, s.map.as_bytes(), true)));
    let hashes = DIGESTS.get_or_init(|| files.clone().map(|(_, bytes, _)| digest(bytes)).collect());
    let index = dir.join(".heron-samples.json");
    let previous = std::fs::read(&index).ok();
    let mut installed = previous
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Installed>(bytes).ok())
        .unwrap_or_default();
    let mut paths = Vec::with_capacity(SAMPLES.len());
    for ((name, bytes, is_map), &hash) in files.zip(hashes) {
        if let Ok(path) = install_sample(dir, name, bytes, hash, &mut installed) {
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
            let path = install_sample(&dir, name, b"one", digest(b"one"), &mut installed).unwrap();
            install_sample(&dir, name, b"two", digest(b"two"), &mut installed).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"two");
            std::fs::write(&path, b"my edits").unwrap();
            install_sample(&dir, name, b"three", digest(b"three"), &mut installed).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"my edits");
            installed.clear();
            install_sample(&dir, name, b"four", digest(b"four"), &mut installed).unwrap();
            assert_eq!(std::fs::read(path).unwrap(), b"my edits");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_bundled_map_parses() {
        let bounds = geometry_math::bbox::Bbox3d::from_scalars(-16384.0, 16384.0);
        for sample in SAMPLES {
            let map = map_model::io::map_reader::read_map(sample.map, None)
                .unwrap_or_else(|e| panic!("{} does not parse: {e}", sample.file));
            let tree = map_model::node::build_tree(&map, &bounds);
            assert!(
                !map_model::node::brushes(&tree.world).is_empty(),
                "{} has no brushes",
                sample.file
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
        assert_eq!(first.len(), SAMPLES.len());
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
