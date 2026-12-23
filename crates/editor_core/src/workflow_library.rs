//! Personal workflow data lives in the user profile, never in the map or repository.
use map_model::brush_face::{FaceColor, SurfaceMaterial};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub projects: BTreeMap<String, Favourites>,
    pub pins: BTreeMap<String, BTreeSet<String>>,
    pub surfaces: BTreeMap<String, SurfacePreset>,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Favourites {
    pub materials: BTreeSet<String>,
    pub assets: BTreeSet<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfacePreset {
    pub paint: Option<FaceColor>,
    pub surface: SurfaceMaterial,
}
impl SurfacePreset {
    pub fn apply(
        &self,
        document: &mut crate::document::Document,
        faces: &[crate::document::FaceRef],
    ) {
        document.apply_surface_preset(faces, self);
    }
}
#[derive(Default)]
struct Cache {
    preferences: Option<u64>,
    revision: u64,
    json: String,
    library: Rc<Library>,
}
thread_local! {
    static CACHE: std::cell::RefCell<Cache> = Default::default();
}
impl Library {
    /// Reads the stored library, leaving out only the entries that do not read.
    fn parse(text: &str) -> Self {
        fn entries<T: serde::de::DeserializeOwned>(
            value: &mut serde_json::Value,
            section: &str,
            damaged: &mut Vec<String>,
        ) -> BTreeMap<String, T> {
            let Some(serde_json::Value::Object(section)) = value.get_mut(section).map(|s| s.take())
            else {
                return BTreeMap::new();
            };
            let mut read = BTreeMap::new();
            for (name, entry) in section {
                match serde_json::from_value(entry) {
                    Ok(entry) => {
                        read.insert(name, entry);
                    }
                    Err(error) => damaged.push(format!("{name}: {error}")),
                }
            }
            read
        }
        if text.trim().is_empty() {
            return Self::default();
        }
        let mut damaged = Vec::new();
        let library = match serde_json::from_str::<serde_json::Value>(text) {
            Ok(mut value) => Self {
                projects: entries(&mut value, "projects", &mut damaged),
                pins: entries(&mut value, "pins", &mut damaged),
                surfaces: entries(&mut value, "surfaces", &mut damaged),
            },
            Err(error) => {
                damaged.push(error.to_string());
                Self::default()
            }
        };
        for error in damaged {
            crate::complain!(
                "{}",
                crate::i18n::fill("Could not read {}: {}", &["workflow library", &error])
            );
        }
        library
    }

    // All panels on the UI thread share a single parse. Only compare the
    // serialized library when preferences changed, never on a steady frame.
    fn cached<T>(read: impl FnOnce(&Rc<Self>, u64) -> T) -> T {
        CACHE.with(|cache| {
            let version = crate::preferences::version();
            if cache.borrow().preferences != Some(version) {
                let mut cache = cache.borrow_mut();
                crate::preferences::pref(|p| {
                    if cache.json != p.workflow_library {
                        cache.library = Rc::new(Self::parse(&p.workflow_library));
                        cache.json.clone_from(&p.workflow_library);
                        cache.revision = cache.revision.wrapping_add(1);
                    }
                });
                cache.preferences = Some(version);
            }
            let cache = cache.borrow();
            let revision = cache.revision;
            let data = Rc::clone(&cache.library);
            drop(cache);
            read(&data, revision)
        })
    }

    /// Parse only when stored data changes; panels read only the section they need.
    pub fn with<T>(read: impl FnOnce(&Self) -> T) -> T {
        Self::cached(|library, _| read(library))
    }
    /// Retain the current snapshot while drawing controls that can edit the library.
    pub fn snapshot() -> Rc<Self> {
        Self::cached(|library, _| Rc::clone(library))
    }

    pub fn read() -> Self {
        Self::with(Clone::clone)
    }
    /// Update the latest store so simultaneous browsers cannot overwrite each other's changes.
    pub fn edit(change: impl FnOnce(&mut Self)) {
        let mut library = Self::read();
        change(&mut library);
        let json = match serde_json::to_string(&library) {
            Ok(json) => json,
            Err(error) => {
                crate::complain!(
                    "{}",
                    crate::i18n::fill(
                        "Could not save {}: {}",
                        &["workflow library", &error.to_string()]
                    )
                );
                return;
            }
        };
        crate::preferences::edit(|p| p.workflow_library = json);
    }
}
/// Discover once when the map path changes, not on every frame. Git worktrees use
/// a .git file; maps outside repositories share favourites with sibling maps.
pub fn project_key(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return "unsaved".into();
    };
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let parent = path.parent().unwrap_or(Path::new("."));
    let root = parent
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(parent);
    root.to_string_lossy().into_owned()
}
#[derive(Default)]
pub struct BrowserFavourites {
    path: Option<PathBuf>,
    pub project: String,
    source: Option<u64>,
    materials_revision: u64,
    pub items: Favourites,
}
impl BrowserFavourites {
    pub fn sync(&mut self, path: Option<&Path>) {
        if self.project.is_empty() || self.path.as_deref() != path {
            self.project = project_key(path);
            self.path = path.map(Path::to_path_buf);
            self.source = None;
        }
        Library::cached(|library, revision| {
            if self.source == Some(revision) {
                return;
            }
            let empty = Favourites::default();
            let items = library.projects.get(&self.project).unwrap_or(&empty);
            if self.source.is_none() || self.items.materials != items.materials {
                self.materials_revision = self.materials_revision.wrapping_add(1);
                self.items.materials.clone_from(&items.materials);
            }
            if self.items.assets != items.assets {
                self.items.assets.clone_from(&items.assets);
            }
            self.source = Some(revision);
        });
    }

    /// Changes only for a project switch or a change to this project's material stars.
    pub fn materials_revision(&self) -> u64 {
        self.materials_revision
    }

    pub fn toggle(&mut self, name: String, asset: bool) {
        Library::edit(|l| {
            let favourites = l.projects.entry(self.project.clone()).or_default();
            let set = if asset {
                &mut favourites.assets
            } else {
                &mut favourites.materials
            };
            if !set.remove(&name) {
                set.insert(name);
            }
        });
        // Refresh from the same committed store as the other panels.
        let path = self.path.clone();
        self.sync(path.as_deref());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct PreferencesGuard(crate::preferences::Preferences);
    impl PreferencesGuard {
        fn new() -> Self {
            Self(crate::preferences::current())
        }
    }
    impl Drop for PreferencesGuard {
        fn drop(&mut self) {
            crate::preferences::edit(|p| *p = self.0.clone());
        }
    }
    #[test]
    fn surface_preset_roundtrips_and_undoes_paint_and_pbr_together() {
        use crate::document::Document;
        use geometry_math::{bbox::Bbox3d, vec::Vec3d};
        use map_model::brush_face::{ColorStop, GradientEnds, GradientStops, Rgb};
        let mut d = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &Bbox3d::new(Vec3d::zero(), Vec3d::fill(64.)),
            "special/skip",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
        let paint = FaceColor::MultiGradient {
            stops: GradientStops::new(&[
                ColorStop {
                    position: 0.,
                    color: Rgb::new(0, 0, 0),
                },
                ColorStop {
                    position: 1.,
                    color: Rgb::new(128, 0, 0),
                },
            ])
            .unwrap(),
            radial: false,
            angle: 45.,
            alpha: 255,
            ends: Some(GradientEnds {
                start: [0.1, 0.2],
                end: [0.8, 0.9],
            }),
        };
        let preset = SurfacePreset {
            paint: Some(paint),
            surface: SurfaceMaterial {
                roughness: 27,
                metallic: 65,
                emission: 100,
                ..Default::default()
            },
        };
        let decoded: SurfacePreset =
            serde_json::from_str(&serde_json::to_string(&preset).unwrap()).unwrap();
        assert_eq!(decoded, preset);
        let mark = d.edit_mark();
        preset.apply(&mut d, &[]);
        assert_eq!(d.first_selected_face_color(), Some(paint));
        assert_eq!(d.first_selected_surface_material(), Some(preset.surface));
        assert_eq!(d.edit_mark(), mark + 1);
        preset.apply(&mut d, &[]);
        assert_eq!(
            d.edit_mark(),
            mark + 1,
            "same preset must not create another edit"
        );
        d.undo();
        assert_eq!(d.first_selected_face_color(), None);
        assert_eq!(d.first_selected_surface_material(), None);
        d.redo();
        assert_eq!(d.first_selected_face_color(), Some(paint));
    }
    #[test]
    fn maps_in_subdirectories_share_a_git_worktree_project() {
        let root = std::env::temp_dir().join(format!("heron-favourites-{}", std::process::id()));
        std::fs::create_dir_all(root.join("maps/sub")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(
            project_key(Some(&root.join("maps/a.map"))),
            project_key(Some(&root.join("maps/sub/b.map")))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn favourites_are_isolated_and_merge_across_browsers() {
        let _guard = PreferencesGuard::new();
        crate::preferences::edit(|p| p.workflow_library.clear());
        let mut a = BrowserFavourites::default();
        a.sync(None);
        let mut b = BrowserFavourites::default();
        b.sync(None);
        a.toggle("stone".into(), false);
        b.toggle("lamp.map".into(), true);
        a.sync(None);
        assert!(a.items.materials.contains("stone"));
        assert!(a.items.assets.contains("lamp.map"));
        b.sync(Some(Path::new("/another-project/map.map")));
        assert!(b.items.materials.is_empty());
        b.sync(None);
        assert!(b.items.materials.contains("stone"));
        b.toggle("stone".into(), false);
        a.sync(None);
        assert!(!a.items.materials.contains("stone"));
    }
    #[test]
    fn material_revision_tracks_replacements_but_ignores_pins_and_assets() {
        let _guard = PreferencesGuard::new();
        crate::preferences::edit(|p| p.workflow_library.clear());
        let mut panel = BrowserFavourites::default();
        panel.sync(None);
        panel.toggle("a".into(), false);
        let first = panel.materials_revision();
        panel.toggle("crate.map".into(), true);
        Library::edit(|l| {
            l.pins
                .entry("entity".into())
                .or_default()
                .insert("name".into());
        });
        panel.sync(None);
        assert_eq!(first, panel.materials_revision());
        Library::edit(|l| {
            l.projects.get_mut("unsaved").unwrap().materials = BTreeSet::from(["b".into()])
        });
        panel.sync(None);
        assert_ne!(first, panel.materials_revision());
        assert!(panel.items.materials.contains("b"));
        let second = panel.materials_revision();
        panel.sync(Some(Path::new("/another-project/map.map")));
        assert_ne!(second, panel.materials_revision());
    }

    #[test]
    fn corrupt_store_recovers_and_classes_keep_independent_pins() {
        let _guard = PreferencesGuard::new();
        crate::preferences::edit(|p| p.workflow_library = "invalid".into());
        Library::edit(|l| {
            l.pins
                .entry("light".into())
                .or_default()
                .insert("_color".into());
        });
        let l = Library::read();
        assert!(l.pins["light"].contains("_color"));
        assert!(!l.pins.contains_key("door"));
        assert_eq!(
            l,
            serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap()
        );
    }

    #[test]
    fn one_damaged_entry_does_not_cost_the_others() {
        let _guard = PreferencesGuard::new();
        let stored = r#"{"projects":{"/game":{"materials":["wall"],"assets":[]}},
            "pins":{"light":["_color"],"door":7},
            "surfaces":{"old":{"paint":{"shape":"unknown"}}}}"#;
        crate::preferences::edit(|p| p.workflow_library = stored.into());
        Library::edit(|l| {
            l.pins
                .entry("light".into())
                .or_default()
                .insert("style".into());
        });
        let l = Library::read();
        assert!(l.projects["/game"].materials.contains("wall"));
        assert_eq!(l.pins["light"].len(), 2);
        assert!(!l.pins.contains_key("door"));
        assert!(l.surfaces.is_empty());
    }

    #[test]
    fn a_read_callback_can_refresh_another_panel_after_a_change() {
        let _guard = PreferencesGuard::new();
        crate::preferences::edit(|p| p.workflow_library.clear());
        let original = Library::snapshot();
        Library::with(|old| {
            Library::edit(|lib| {
                lib.pins
                    .entry("a".into())
                    .or_default()
                    .insert("test".into());
            });
            Library::with(|new| assert!(new.pins["a"].contains("test")));
            assert!(old.pins.is_empty());
        });
        let latest = Library::snapshot();
        assert!(original.pins.is_empty());
        assert!(!Rc::ptr_eq(&original, &latest));
        assert!(Rc::ptr_eq(&latest, &Library::snapshot()));
    }
}
