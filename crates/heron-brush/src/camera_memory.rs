//! Local per-map navigation state, separate from map contents and undo history.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use editor_core::{camera3d::Camera3d, document::Document, files};
use geometry_math::vec::Vec3d;
use serde_json::{json, Value};

fn store_directory() -> PathBuf {
    editor_core::preferences::config_dir().join("map-views")
}

fn map_key(map: &Path) -> PathBuf {
    std::fs::canonicalize(map).unwrap_or_else(|_| map.to_path_buf())
}

fn store_path(directory: &Path, key: &Path) -> PathBuf {
    // Stable FNV-1a, independent of Rust's default hasher and platform word size.
    // The record also checks the complete path, so collisions never restore another map.
    let hash = key
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    directory.join(format!("{hash:016x}.json"))
}

fn valid_pose(camera: &Camera3d) -> bool {
    [
        camera.position.x(),
        camera.position.y(),
        camera.position.z(),
    ]
    .iter()
    .all(|value| value.is_finite() && value.abs() <= 1e9)
        && camera.yaw.is_finite()
        && camera.yaw.abs() <= 1e6
        && camera.pitch.is_finite()
        && camera.pitch.abs() <= std::f64::consts::FRAC_PI_2 - 0.01
}

fn load_from(directory: &Path, map: &Path) -> Option<Camera3d> {
    let key = map_key(map);
    let file = store_path(directory, &key);
    #[cfg(not(target_arch = "wasm32"))]
    let bytes = {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(&file)
            .ok()?
            .take(16 * 1024 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        bytes
    };
    #[cfg(target_arch = "wasm32")]
    let bytes = files::read(&file).ok()?;
    if bytes.len() > 16 * 1024 {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    if value["version"] != 1 || value["map"] != serde_json::to_value(&key).ok()? {
        return None;
    }
    let position: [f64; 3] = serde_json::from_value(value["position"].clone()).ok()?;
    let camera = Camera3d {
        position: Vec3d::new(position[0], position[1], position[2]),
        yaw: value["yaw"].as_f64()?,
        pitch: value["pitch"].as_f64()?,
        ..Default::default()
    };
    valid_pose(&camera).then_some(camera)
}

fn save_to(directory: &Path, map: &Path, camera: &Camera3d) -> std::io::Result<()> {
    if !valid_pose(camera) {
        return Ok(());
    }
    let key = map_key(map);
    let Some(path_text) = key.to_str() else {
        return Ok(());
    };
    let body = serde_json::to_vec(&json!({
        "version": 1,
        "map": path_text,
        "position": [camera.position.x(), camera.position.y(), camera.position.z()],
        "yaw": camera.yaw,
        "pitch": camera.pitch,
    }))?;
    files::create_dir_all(directory)?;
    let file = store_path(directory, &key);
    #[cfg(not(target_arch = "wasm32"))]
    if !files::is_file(&file) {
        forget_oldest(directory, KEPT - 1);
    }
    files::write_atomic(&file, body)
}

/// How many maps' views are kept.
#[cfg(not(target_arch = "wasm32"))]
const KEPT: usize = 500;

/// Removes the views written longest ago, beyond the newest `keep`.
#[cfg(not(target_arch = "wasm32"))]
fn forget_oldest(directory: &Path, keep: usize) {
    let mut views: Vec<PathBuf> = files::read_dir(directory).unwrap_or_default();
    views.retain(|path| path.extension().is_some_and(|e| e == "json"));
    let Some(excess) = views.len().checked_sub(keep + 1) else {
        return;
    };
    views.sort_by_cached_key(|path| editor_core::assets::modified(path));
    for path in &views[..=excess] {
        let _ = files::remove_file(path);
    }
}

pub fn load(map: &Path) -> Option<Camera3d> {
    load_from(&store_directory(), map)
}

pub fn save(map: &Path, camera: &Camera3d) {
    if let Err(error) = save_to(&store_directory(), map, camera) {
        editor_core::complain!("Could not remember the map view: {error}");
    }
}

/// A restored or already initialised camera survives layout changes and detaching.
pub fn initialize(
    camera: &mut Camera3d,
    document: &Document,
    initialized: &Cell<Option<u64>>,
    width: f64,
    height: f64,
) {
    if initialized.get() == Some(document.generation())
        || !width.is_finite()
        || !height.is_finite()
        || width <= 1.0
        || height <= 1.0
    {
        return;
    }
    if let Some(bounds) = document.bounds() {
        camera.frame_in_viewport(&bounds, width, height);
    }
    initialized.set(Some(document.generation()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "heron-camera-memory-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn camera_memory_keeps_maps_separate_and_does_not_modify_them() {
        let scratch = Scratch::new();
        let store = scratch.0.join("profile");
        let first = scratch.0.join("first.map");
        let second = scratch.0.join("second.map");
        std::fs::write(&first, "map unchanged").unwrap();
        std::fs::write(&second, "second unchanged").unwrap();
        let mut camera = Camera3d {
            position: Vec3d::new(12.0, -80.0, 65.0),
            yaw: 2.1,
            pitch: -0.3,
            ..Default::default()
        };
        save_to(&store, &first, &camera).unwrap();
        assert!(load_from(&store, &second).is_none());
        let restored = load_from(&store, &first).unwrap();
        assert_eq!(restored.position, camera.position);
        assert_eq!(restored.yaw, camera.yaw);
        assert_eq!(restored.pitch, camera.pitch);
        camera.position = Vec3d::new(90.0, 30.0, 50.0);
        save_to(&store, &second, &camera).unwrap();
        assert_eq!(
            load_from(&store, &first).unwrap().position,
            restored.position
        );
        assert_eq!(
            load_from(&store, &second).unwrap().position,
            camera.position
        );
        save_to(&store, &first, &camera).unwrap();
        assert_eq!(load_from(&store, &first).unwrap().position, camera.position);
        assert_eq!(std::fs::read_to_string(first).unwrap(), "map unchanged");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "second unchanged");
    }

    #[test]
    fn camera_memory_forgets_the_views_written_longest_ago() {
        let scratch = Scratch::new();
        let start = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        // Named against the order they were written in.
        for age in 0..5u64 {
            let path = scratch.0.join(format!("{}.json", 9 - age));
            let file = std::fs::File::create(path).unwrap();
            file.set_modified(start + std::time::Duration::from_secs(age))
                .unwrap();
        }
        std::fs::write(scratch.0.join("other.txt"), "").unwrap();
        forget_oldest(&scratch.0, 5);
        assert!(scratch.0.join("9.json").exists());
        forget_oldest(&scratch.0, 2);
        let mut left: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["5.json", "6.json", "other.txt"]);
    }

    #[test]
    fn camera_memory_rejects_corrupt_foreign_and_invalid_poses() {
        let scratch = Scratch::new();
        let map = scratch.0.join("map.map");
        std::fs::write(&map, "").unwrap();
        let camera = Camera3d::default();
        save_to(&scratch.0, &map, &camera).unwrap();
        let file = store_path(&scratch.0, &map_key(&map));
        let good = std::fs::read(&file).unwrap();
        for body in [b"broken".to_vec(), vec![b' '; 16385], b"{}".to_vec()] {
            std::fs::write(&file, body).unwrap();
            assert!(load_from(&scratch.0, &map).is_none());
        }
        for (field, replacement) in [
            ("version", json!(999)),
            ("map", json!("another.map")),
            ("position", json!([1e100, 0, 0])),
            ("position", json!([0, 1])),
            ("pitch", json!(2.0)),
            ("yaw", Value::Null),
        ] {
            let mut body: Value = serde_json::from_slice(&good).unwrap();
            body[field] = replacement;
            std::fs::write(&file, body.to_string()).unwrap();
            assert!(load_from(&scratch.0, &map).is_none(), "{field}");
        }
        std::fs::write(&file, &good).unwrap();
        let invalid = Camera3d {
            yaw: f64::NAN,
            ..camera
        };
        save_to(&scratch.0, &map, &invalid).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), good);
    }

    #[test]
    fn camera_memory_frames_once_and_preserves_restored_views() {
        let document = Document::open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
            Default::default(),
        )
        .unwrap();
        let initialized = Cell::new(None);
        let mut camera = Camera3d::default();
        let before = camera.position;
        initialize(&mut camera, &document, &initialized, 0.0, 600.0);
        assert_eq!(initialized.get(), None);
        assert_eq!(camera.position, before);
        initialize(&mut camera, &document, &initialized, 800.0, 600.0);
        assert_eq!(initialized.get(), Some(document.generation()));
        camera.position = Vec3d::new(31.0, 42.0, 53.0);
        camera.yaw = 1.2;
        initialize(&mut camera, &document, &initialized, 400.0, 900.0);
        assert_eq!(camera.position, Vec3d::new(31.0, 42.0, 53.0));
        assert_eq!(camera.yaw, 1.2);
        assert!(!document.to_map_text().contains("map-views"));
    }

    #[test]
    fn camera_memory_restored_pose_survives_first_layout_and_new_map_reframes() {
        let document = Document::open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
            Default::default(),
        )
        .unwrap();
        let mut camera = Camera3d {
            position: Vec3d::new(123.0, -456.0, 78.0),
            yaw: 0.7,
            pitch: -0.2,
            ..Default::default()
        };
        let before = camera.position;
        let initialized = Cell::new(Some(document.generation()));
        initialize(&mut camera, &document, &initialized, 800.0, 600.0);
        assert_eq!(camera.position, before);
        assert_eq!(camera.yaw, 0.7);
        let other = Document::open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
            Default::default(),
        )
        .unwrap();
        assert_ne!(document.generation(), other.generation());
        initialize(&mut camera, &other, &initialized, 800.0, 600.0);
        assert_eq!(initialized.get(), Some(other.generation()));
        assert_ne!(camera.position, before);
    }

    #[cfg(unix)]
    #[test]
    fn camera_memory_resolves_symlinks_to_the_same_map() {
        let scratch = Scratch::new();
        let map = scratch.0.join("map.map");
        let alias = scratch.0.join("alias.map");
        std::fs::write(&map, "").unwrap();
        std::os::unix::fs::symlink(&map, &alias).unwrap();
        save_to(&scratch.0, &map, &Camera3d::default()).unwrap();
        assert!(load_from(&scratch.0, &alias).is_some());
    }
}
