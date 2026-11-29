//! A transient, non-destructive map comparison using persisted object identities.
use crate::{
    document::Document,
    overlay::{box_edges, Marked},
};
use geometry_math::{bbox::Bbox3d, vec::Vec3d};
use map_model::io::map_reader::{self, MapFile};
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub struct Comparison {
    pub label: String,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub lines: Vec<Marked>,
    pub(crate) content_revision: u64,
}
const ADDED: [f32; 4] = [0.2, 1.0, 0.35, 1.0];
const REMOVED: [f32; 4] = [1.0, 0.2, 0.2, 1.0];
const CHANGED: [f32; 4] = [1.0, 0.8, 0.1, 1.0];
#[derive(Clone, PartialEq)]
enum Value {
    Brush(map_reader::Brush),
    Patch(map_reader::Patch),
    Properties(Vec<(String, String)>),
}
struct Object {
    kind: u8,
    id: Option<u64>,
    ordinal: usize,
    value: Value,
    parent: Option<(Option<u64>, usize)>,
    edges: Vec<(Vec3d, Vec3d)>,
}
fn brush_edges(brush: &map_reader::Brush, bounds: &Bbox3d) -> Result<Vec<(Vec3d, Vec3d)>, String> {
    map_model::brush::Brush::from_faces(bounds, brush.faces.clone())
        .map(|b| b.edge_positions())
        .map_err(|e| e.to_string())
}
fn objects(
    map: MapFile,
    bounds: &Bbox3d,
    cancel: &impl Fn() -> Result<(), String>,
) -> Result<Vec<Object>, String> {
    let mut result = Vec::new();
    let mut ordinal = [0; 3];
    for mut entity in map.entities {
        cancel()?;
        let parent = Some((entity.id, if entity.id.is_some() { 0 } else { ordinal[2] }));
        let mut entity_edges = Vec::new();
        for brush in std::mem::take(&mut entity.brushes) {
            cancel()?;
            let edges = brush_edges(&brush, bounds)?;
            entity_edges.extend_from_slice(&edges);
            result.push(Object {
                kind: 0,
                id: brush.id,
                ordinal: ordinal[0],
                value: Value::Brush(brush),
                parent,
                edges,
            });
            ordinal[0] += 1;
        }
        for patch in std::mem::take(&mut entity.patches) {
            cancel()?;
            let mut edges = Vec::new();
            for row in 0..patch.rows {
                for column in 0..patch.columns {
                    let index = row * patch.columns + column;
                    if let Some(point) = patch.control_points.get(index) {
                        for next in [
                            if column + 1 < patch.columns {
                                Some(index + 1)
                            } else {
                                None
                            },
                            if row + 1 < patch.rows {
                                Some(index + patch.columns)
                            } else {
                                None
                            },
                        ]
                        .into_iter()
                        .flatten()
                        {
                            if let Some(next) = patch.control_points.get(next) {
                                edges.push((point.position, next.position));
                            }
                        }
                    }
                }
            }
            entity_edges.extend_from_slice(&edges);
            result.push(Object {
                kind: 1,
                id: patch.id,
                ordinal: ordinal[1],
                value: Value::Patch(patch),
                parent,
                edges,
            });
            ordinal[1] += 1;
        }
        if entity_edges.is_empty() && entity.classname() != Some("worldspawn") {
            let origin = entity
                .property("origin")
                .and_then(|s| {
                    let values: Vec<f64> = s
                        .split_whitespace()
                        .map(str::parse)
                        .collect::<Result<_, _>>()
                        .ok()?;
                    (values.len() == 3 && values.iter().all(|v| v.is_finite()))
                        .then(|| Vec3d::new(values[0], values[1], values[2]))
                })
                .unwrap_or_else(Vec3d::zero);
            let radius = Vec3d::new(8.0, 8.0, 8.0);
            entity_edges = box_edges(&Bbox3d::new(origin - radius, origin + radius), CHANGED)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| (p[0].0, p[1].0))
                .collect();
        }
        let mut properties = entity.properties;
        properties.sort();
        result.push(Object {
            kind: 2,
            id: entity.id,
            ordinal: ordinal[2],
            value: Value::Properties(properties),
            parent: None,
            edges: entity_edges,
        });
        ordinal[2] += 1;
    }
    Ok(result)
}
impl Comparison {
    pub fn build(
        label: &str,
        previous: &str,
        current: &str,
        bounds: &Bbox3d,
        content_revision: u64,
    ) -> Result<Self, String> {
        Self::build_maps(
            label,
            map_reader::read_map(previous, None).map_err(|e| e.to_string())?,
            map_reader::read_map(current, None).map_err(|e| e.to_string())?,
            bounds,
            content_revision,
            &|| Ok(()),
        )
    }
    pub fn build_maps(
        label: &str,
        previous: MapFile,
        current: MapFile,
        bounds: &Bbox3d,
        content_revision: u64,
        cancel: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let before = objects(previous, bounds, cancel)?;
        let after = objects(current, bounds, cancel)?;
        let identities: HashMap<_, _> = before
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.id.map(|id| ((o.kind, id), i)))
            .collect();
        let legacy: HashMap<_, _> = before
            .iter()
            .enumerate()
            .filter(|(_, o)| o.id.is_none())
            .map(|(i, o)| ((o.kind, o.ordinal), i))
            .collect();
        let mut matched = HashSet::new();
        let mut result = Self {
            label: label.into(),
            added: 0,
            removed: 0,
            changed: 0,
            lines: Vec::new(),
            content_revision,
        };
        for object in &after {
            cancel()?;
            let old = object
                .id
                .and_then(|id| identities.get(&(object.kind, id)))
                .or_else(|| legacy.get(&(object.kind, object.ordinal)))
                .copied();
            if let Some(index) = old.filter(|index| matched.insert(*index)) {
                if before[index].value != object.value || before[index].parent != object.parent {
                    result.changed += 1;
                    result.outline(&before[index], CHANGED);
                    result.outline(object, CHANGED);
                }
            } else {
                result.added += 1;
                result.outline(object, ADDED);
            }
        }
        for (index, object) in before.iter().enumerate() {
            if !matched.contains(&index) {
                result.removed += 1;
                result.outline(object, REMOVED);
            }
        }
        Ok(result)
    }
    pub fn recolor(&mut self, added: [f32; 4], removed: [f32; 4], changed: [f32; 4], opacity: f32) {
        for (_, color) in &mut self.lines {
            *color = if *color == ADDED {
                added
            } else if *color == REMOVED {
                removed
            } else {
                changed
            };
            color[3] *= opacity.clamp(0.0, 1.0);
        }
    }
    fn outline(&mut self, object: &Object, color: [f32; 4]) {
        for (a, b) in &object.edges {
            self.lines.extend([(*a, color), (*b, color)]);
        }
    }
}
impl Document {
    /// Owned plain data for a worker; no serialization, material loads or GPU work.
    pub fn comparison_snapshot(&self) -> MapFile {
        map_model::node::flatten_tree(
            &self.tree.world,
            map_model::map_format::MapFormat::LOSSLESS,
            None,
        )
    }
    pub fn apply_revision_comparison(&mut self, comparison: Comparison) -> bool {
        if comparison.content_revision != self.content_revision() {
            return false;
        }
        self.revision_comparison = Some(comparison);
        self.mark_selection_changed();
        true
    }

    /// Uses the same lossless representation for both sides, leaving edits and history intact.
    pub fn compare_revision(&mut self, label: &str, previous: &str) -> Result<(), String> {
        let comparison = Comparison::build(
            label,
            previous,
            &self.to_map_text(),
            &self.world_bounds(),
            self.content_revision(),
        )?;
        self.revision_comparison = Some(comparison);
        self.mark_selection_changed();
        Ok(())
    }
    pub fn revision_comparison(&self) -> Option<&Comparison> {
        self.revision_comparison
            .as_ref()
            .filter(|c| c.content_revision == self.content_revision())
    }
    pub fn clear_revision_comparison(&mut self) {
        if self.revision_comparison.take().is_some() {
            self.mark_selection_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAP: &str = "// heron_brush id 1\n{\n\"classname\" \"worldspawn\"\n}\n// heron_brush id 2\n{\n\"classname\" \"light\"\n\"origin\" \"0 0 32\"\n}\n";
    fn compare(a: &str, b: &str) -> Comparison {
        Comparison::build("test", a, b, &Bbox3d::from_scalars(-16384.0, 16384.0), 0).unwrap()
    }
    #[test]
    fn git_comparison_detects_brush_geometry_and_uv_changes_and_expires_on_edit() {
        let mut document = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::from_scalars(-8.0, 8.0),
            "stone",
        )
        .unwrap();
        document.add_brushes(vec![brush]);
        let original = document.to_map_text();
        document.compare_revision("original", &original).unwrap();
        assert_eq!(document.revision_comparison().unwrap().changed, 0);
        document.select_all();
        assert!(
            document.revision_comparison().is_some(),
            "selection preserves the comparison"
        );
        document.translate_selection(Vec3d::new(16.0, 0.0, 0.0));
        assert!(
            document.revision_comparison().is_none(),
            "an edit invalidates the comparison"
        );
        document.compare_revision("original", &original).unwrap();
        assert_eq!(document.revision_comparison().unwrap().changed, 1);
        assert!(!document.revision_comparison().unwrap().lines.is_empty());
        let uv = original.replace("stone", "metal");
        let result = compare(&original, &uv);
        assert_eq!((result.added, result.removed, result.changed), (0, 0, 1));
    }
    #[test]
    fn git_comparison_ignores_property_order_and_source_lines() {
        let reordered = MAP.replace(
            "\"classname\" \"light\"\n\"origin\" \"0 0 32\"",
            "\"origin\" \"0 0 32\"\n\"classname\" \"light\"",
        );
        let result = compare(MAP, &format!("\n\n{reordered}"));
        assert_eq!((result.added, result.removed, result.changed), (0, 0, 0));
        assert!(result.lines.is_empty());
    }
    #[test]
    fn git_comparison_tracks_moved_entities_without_removal() {
        let result = compare(MAP, &MAP.replace("0 0 32", "64 0 32"));
        assert_eq!((result.added, result.removed, result.changed), (0, 0, 1));
        assert!(result.lines.iter().all(|(_, c)| *c == CHANGED));
        assert!(result.lines.iter().any(|(p, _)| p[0] > 64.0));
    }
    #[test]
    fn git_comparison_tracks_additions_and_removals_by_identity() {
        let result = compare(MAP, &MAP.replace("id 2", "id 3"));
        assert_eq!((result.added, result.removed, result.changed), (1, 1, 0));
        assert!(result.lines.iter().any(|(_, c)| *c == ADDED));
        assert!(result.lines.iter().any(|(_, c)| *c == REMOVED));
    }
    #[test]
    fn git_comparison_leaves_document_and_undo_history_unchanged() {
        let mut document = Document::new(Default::default());
        let original = document.to_map_text();
        let dirty = document.is_modified();
        let revision = document.content_revision();
        document.compare_revision("HEAD", &original).unwrap();
        assert_eq!(document.to_map_text(), original);
        assert_eq!(document.is_modified(), dirty);
        assert_eq!(document.content_revision(), revision);
        assert!(document.revision_comparison().is_some());
        document.clear_revision_comparison();
        assert!(document.revision_comparison().is_none());
        assert_eq!(document.to_map_text(), original);
    }
    #[test]
    fn git_comparison_invalid_input_keeps_existing_preview() {
        let mut document = Document::new(Default::default());
        document
            .compare_revision("HEAD", &document.to_map_text())
            .unwrap();
        assert!(document.compare_revision("broken", "{").is_err());
        assert_eq!(document.revision_comparison().unwrap().label, "HEAD");
    }
}

#[cfg(test)]
mod audit_regressions {
    use super::*;
    const BRUSH_A: &str = "\
{
( -64 -64 -16 ) ( -64 -63 -16 ) ( -64 -64 -15 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -64 -64 -15 ) ( -63 -64 -16 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -63 -64 -16 ) ( -64 -63 -16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 65 16 ) ( 65 64 16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 65 64 16 ) ( 64 64 17 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 64 17 ) ( 64 65 16 ) stone 0 0 0 1 1
}
";

    #[test]
    fn reparenting_brush_is_a_visible_change() {
        let before=format!("// heron_brush id 1\n{{\n\"classname\" \"worldspawn\"\n// heron_brush id a\n{BRUSH_A}}}\n// heron_brush id 2\n{{\n\"classname\" \"func_detail\"\n}}\n");
        let after=format!("// heron_brush id 1\n{{\n\"classname\" \"worldspawn\"\n}}\n// heron_brush id 2\n{{\n\"classname\" \"func_detail\"\n// heron_brush id a\n{BRUSH_A}}}\n");
        let c = Comparison::build(
            "test",
            &before,
            &after,
            &Bbox3d::from_scalars(-16384., 16384.),
            0,
        )
        .unwrap();
        assert_eq!((c.added, c.removed, c.changed), (0, 0, 1));
        assert!(!c.lines.is_empty());
    }
    #[test]
    fn cancelled_comparison_returns_no_result() {
        let map = map_reader::read_map("{\n\"classname\" \"worldspawn\"\n}\n", None).unwrap();
        assert!(Comparison::build_maps(
            "test",
            map.clone(),
            map,
            &Bbox3d::from_scalars(-16384., 16384.),
            0,
            &|| Err("cancelled".into())
        )
        .is_err());
    }
    #[test]
    fn stale_worker_comparison_is_not_applied() {
        let mut doc = Document::new(Default::default());
        let mut comparison = Comparison::build(
            "test",
            &doc.to_map_text(),
            &doc.to_map_text(),
            &doc.world_bounds(),
            doc.content_revision(),
        )
        .unwrap();
        comparison.content_revision = doc.content_revision().wrapping_add(1);
        assert!(!doc.apply_revision_comparison(comparison));
        assert!(doc.revision_comparison().is_none());
    }
    fn patch_42(z: i32) -> String {
        format!(
            "// heron_brush id 2a\n{{\npatchDef2\n{{\ncommon/caulk\n( 3 3 0 0 0 )\n(\n\
         ( ( -64 -64 0 0 0 ) ( -64 0 32 0 0.5 ) ( -64 64 0 0 1 ) )\n\
         ( ( 0 -64 32 0.5 0 ) ( 0 0 {z} 0.5 0.5 ) ( 0 64 32 0.5 1 ) )\n\
         ( ( 64 -64 0 1 0 ) ( 64 0 32 1 0.5 ) ( 64 64 0 1 1 ) )\n)\n}}\n}}\n"
        )
    }

    #[test]
    fn reparenting_patch_is_a_visible_change() {
        let patch = patch_42(0);
        let before=format!("// heron_brush id 1\n{{\n\"classname\" \"worldspawn\"\n{patch}}}\n// heron_brush id 2\n{{\n\"classname\" \"func_detail\"\n}}\n");
        let after=format!("// heron_brush id 1\n{{\n\"classname\" \"worldspawn\"\n}}\n// heron_brush id 2\n{{\n\"classname\" \"func_detail\"\n{patch}}}\n");
        let c = Comparison::build(
            "test",
            &before,
            &after,
            &Bbox3d::from_scalars(-16384., 16384.),
            0,
        )
        .unwrap();
        assert_eq!((c.added, c.removed, c.changed), (0, 0, 1));
        assert!(!c.lines.is_empty());
    }
}
