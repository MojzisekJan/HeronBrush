//! Personal workflow data lives in the user profile, never in the map or repository.
use map_model::brush_face::{FaceColor, SurfaceMaterial};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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
        let mark = document.edit_mark();
        if faces.is_empty() {
            document.set_face_color(self.paint);
            document.set_surface_material(Some(self.surface));
        } else {
            document.set_face_color_on(faces, self.paint);
            document.set_surface_material_on(faces, Some(self.surface));
        }
        document.fold_edits_since(mark);
    }
}
thread_local! {
    static CACHE: std::cell::RefCell<(String, Library)> = Default::default();
}
impl Library {
    /// Parse only when stored data changes; panels read only the section they need.
    pub fn with<T>(read: impl FnOnce(&Self) -> T) -> T {
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            crate::preferences::pref(|p| {
                if cache.0 != p.workflow_library {
                    cache.1 = serde_json::from_str(&p.workflow_library).unwrap_or_default();
                    cache.0.clone_from(&p.workflow_library);
                }
            });
            read(&cache.1)
        })
    }
    pub fn read() -> Self {
        Self::with(Clone::clone)
    }
    /// Update the latest store so simultaneous browsers cannot overwrite each other's changes.
    pub fn edit(change: impl FnOnce(&mut Self)) {
        let mut library = Self::read();
        change(&mut library);
        let Ok(json) = serde_json::to_string(&library) else {
            return;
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
    source: String,
    pub items: Favourites,
}
impl BrowserFavourites {
    pub fn sync(&mut self, path: Option<&Path>) {
        if self.project.is_empty() || self.path.as_deref() != path {
            self.project = project_key(path);
            self.path = path.map(Path::to_path_buf);
            self.source.clear();
            self.items = Favourites::default();
        }
        crate::preferences::pref(|p| {
            if self.source != p.workflow_library {
                self.items = serde_json::from_str::<Library>(&p.workflow_library)
                    .unwrap_or_default()
                    .projects
                    .remove(&self.project)
                    .unwrap_or_default();
                self.source.clone_from(&p.workflow_library);
            }
        });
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
            self.items = favourites.clone();
        });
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
}
