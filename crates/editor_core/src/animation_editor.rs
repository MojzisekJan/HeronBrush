//! A checked animation draft for frontends. Geometry edits never stand in for pose edits.
use crate::{animation_curves::Clip, document::Document, keyframe_animation::Track};
use map_model::node::{self, NodeId};
use rustc_hash::FxHashSet as HashSet;

pub(crate) fn entity_by_id(document: &Document, id: NodeId) -> Option<&node::EntityNode> {
    match &node::find_node(document.tree_world(), id)?.kind {
        node::NodeKind::Entity(e) => Some(e),
        _ => None,
    }
}

/// Count selected descendants once per brush entity, including its own ID.
/// A partial match is different from a selection of loose world brushes.
pub(crate) fn selection_owner(
    document: &Document,
) -> Result<Option<(NodeId, &node::EntityNode)>, String> {
    fn count(nodes: &[node::Node], selected: &HashSet<NodeId>) -> usize {
        nodes
            .iter()
            .map(|n| match &n.kind {
                node::NodeKind::Group(g) => count(&g.children, selected),
                node::NodeKind::Layer(l) => count(&l.children, selected),
                node::NodeKind::Entity(e) => {
                    usize::from(selected.contains(&n.id)) + count(&e.children, selected)
                }
                _ => usize::from(selected.contains(&n.id)),
            })
            .sum()
    }
    let selected = document.selection_ids();
    if selected.is_empty() {
        return Ok(None);
    }
    for (id, entity) in node::entities_with_ids(document.tree_world()) {
        if !entity.is_brush_entity() {
            continue;
        }
        let hits = usize::from(selected.contains(&id)) + count(&entity.children, selected);
        if hits == selected.len() {
            return Ok(Some((id, entity)));
        }
        if hits != 0 {
            return Err(crate::i18n::translation_key("Select brushes from one entity.").into());
        }
    }
    Ok(None)
}

/// Match motion preview: rotate around the bounds of the whole brush entity,
/// even if only one member is selected.
pub(crate) fn implicit_pivot(entity: &node::EntityNode) -> Option<geometry_math::vec::Vec3d> {
    use geometry_math::bbox::Bbox3d;
    fn bounds(nodes: &[node::Node]) -> Option<Bbox3d> {
        nodes
            .iter()
            .filter_map(|child| match &child.kind {
                node::NodeKind::Brush(brush) => Some(brush.bounds()),
                node::NodeKind::Group(group) => bounds(&group.children),
                _ => None,
            })
            .reduce(|a, b| a.merged(&b))
    }
    bounds(&entity.children).map(|b| b.center())
}

pub struct Draft {
    pub entity: Option<NodeId>,
    pub clip: Clip,
    pub mode: String,
    pub pivot: [f64; 3],
    generation: u64,
    revision: u64,
    selection: HashSet<NodeId>,
}
fn parse_pivot(text: &str) -> Result<[f64; 3], String> {
    let error = || crate::i18n::translation_key("Invalid animation pivot");
    let mut parts = text.split_whitespace();
    let mut pivot = [0.; 3];
    for component in &mut pivot {
        *component = parts
            .next()
            .and_then(|part| part.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .ok_or_else(error)?;
    }
    if parts.next().is_some() {
        return Err(error().into());
    }
    Ok(pivot)
}

impl Draft {
    pub fn read(document: &Document) -> Result<Self, String> {
        let selected = document.selection_ids();
        let entity = selection_owner(document)?;
        let mut mode = "loop".to_owned();
        let pivot = if let Some(text) = entity.and_then(|(_, e)| e.property("animation_pivot")) {
            parse_pivot(text)?
        } else {
            entity
                .and_then(|(_, e)| implicit_pivot(e))
                .or_else(|| document.selection_bounds().map(|b| b.center()))
                .ok_or(crate::i18n::translation_key("Select brushes to animate"))?
                .v
        };
        let clip = if let Some((_, e)) = entity {
            mode = e.property("animation_mode").unwrap_or("loop").to_owned();
            if let Some(curves) = e.property("animation_curves").filter(|s| !s.is_empty()) {
                Clip::parse(curves)?
            } else if let Some(keys) = e.property("animation_keys").filter(|s| !s.is_empty()) {
                Clip::from_legacy(&Track::parse(keys, &mode)?)
            } else {
                empty_clip()
            }
        } else {
            empty_clip()
        };
        Ok(Self {
            entity: entity.map(|(id, _)| id),
            clip,
            mode,
            pivot,
            generation: document.generation(),
            revision: document.revision(),
            selection: selected.clone(),
        })
    }
    pub fn install_preset(&mut self, document: &mut Document, door: bool) -> Result<(), String> {
        use crate::animation_curves::Interpolation;
        use crate::animation_library::{Entry, Library};
        if !self.is_current(document) || document.in_transaction() {
            return Err(crate::i18n::translation_key(
                "Finish editing and select the animation again",
            )
            .into());
        }
        let mut clip = empty_clip();
        clip.duration = 1.0;
        let channel = if door { 5 } else { 0 };
        clip.insert(channel, 0.0, 0.0)?;
        clip.insert(channel, 1.0, if door { 90.0 } else { 128.0 })?;
        for key in &mut clip.tracks[channel] {
            key.interpolation = Interpolation::Bezier;
        }
        let mut library = if let Some(id) = self.entity {
            Library::read(document, id)?.0
        } else {
            Library::parse("")?
        };
        library.check_preset_names(door)?;
        let name = if door {
            library.clips.extend(Library::door(clip).clips);
            "open"
        } else {
            library.clips.insert(
                "translate".into(),
                Entry {
                    clip,
                    mode: "pingpong".into(),
                },
            );
            "translate"
        };
        library.validate()?;
        document.run_as_one_edit(|document| -> Result<(), String> {
            self.commit(document)?;
            let id = self
                .entity
                .ok_or(crate::i18n::translation_key("Select brushes to animate"))?;
            library.write(document, id, name);
            document.set_entity_property(id, "start_on", "0");
            Ok(())
        })?;
        *self = Self::read(document)?;
        Ok(())
    }
    /// Whether the document still selects what this draft was read from; a newer
    /// revision with the same selection is a reload, not a different animation.
    pub fn same_selection(&self, document: &Document) -> bool {
        self.generation == document.generation() && &self.selection == document.selection_ids()
    }
    /// The name of the clip being edited, as the library calls it.
    pub fn name(&self, document: &Document) -> String {
        self.entity
            .and_then(|id| entity_by_id(document, id))
            .and_then(|e| e.property("animation_name"))
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_owned()
    }
    /// Whether no animation has been written yet: no entity, or one without keys.
    pub fn blank(&self, document: &Document) -> bool {
        let entity = self.entity.and_then(|id| entity_by_id(document, id));
        ["animation_keys", "animation_curves"].iter().all(|key| {
            entity
                .and_then(|e| e.property(key))
                .is_none_or(str::is_empty)
        })
    }
    pub fn is_current(&self, document: &Document) -> bool {
        self.revision == document.revision() && self.same_selection(document)
    }
    pub fn commit(&mut self, document: &mut Document) -> Result<(), String> {
        if !self.is_current(document) {
            return Err(crate::i18n::translation_key(
                "Selection or animation changed. Reload the animation.",
            )
            .into());
        }
        if document.in_transaction() {
            return Err(crate::i18n::translation_key("Finish the current drag first").into());
        }
        self.clip.validate()?;
        if !["loop", "once", "pingpong"].contains(&self.mode.as_str()) {
            return Err(crate::i18n::translation_key("Invalid animation mode").into());
        }
        crate::animation_pose::Pose::validate_pivot(geometry_math::vec::Vec3d { v: self.pivot })?;
        let mut entity = self.entity;
        document.run_as_one_edit(|d| {
            if entity.is_none() {
                entity = d.create_brush_entity("func_animate");
            }
            if let Some(id) = entity {
                d.set_entity_property(id, "animation_curves", &self.clip.json());
                d.set_entity_property(id, "animation_keys", &self.clip.legacy_text());
                d.set_entity_property(id, "animation_mode", &self.mode);
                d.set_entity_property(
                    id,
                    "animation_pivot",
                    &self.pivot.map(|v| v.to_string()).join(" "),
                );
            }
        });
        self.entity =
            Some(entity.ok_or(crate::i18n::translation_key("Select brushes to animate"))?);
        self.revision = document.revision();
        self.selection = document.selection_ids().clone();
        Ok(())
    }
}
fn empty_clip() -> Clip {
    let mut clip = Clip {
        version: 1,
        duration: 2.0,
        fps: 30,
        tracks: std::array::from_fn(|_| Vec::new()),
    };
    for axis in 0..6 {
        clip.insert(axis, 0.0, 0.0).unwrap();
    }
    clip
}
#[cfg(test)]
mod tests {
    use super::*;
    fn document() -> Document {
        let mut d = Document::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
            Default::default(),
        )
        .unwrap();
        d.select_all();
        d
    }
    #[test]
    fn pivot_requires_exactly_three_finite_coordinates() {
        assert_eq!(parse_pivot(" -4.25 0 1e2 ").unwrap(), [-4.25, 0., 100.]);
        for bad in ["", "1 2", "1 2 3 4", "0 0 inf", "NaN 0 0", "1 2 three"] {
            assert!(parse_pivot(bad).is_err());
        }
    }

    #[test]
    fn owner_handles_loose_single_and_mixed_selections() {
        let mut d = document();
        assert!(selection_owner(&d).unwrap().is_none());
        let id = *d.selection_ids().iter().next().unwrap();
        d.select_only(id);
        let owner = d.create_brush_entity("func_animate").unwrap();
        assert_eq!(Draft::read(&d).unwrap().entity, Some(owner));
        d.select_all();
        assert!(d.selection_count() > 1);
        assert!(Draft::read(&d).is_err());
        assert!(crate::animation_pose::Pose::selected(&d, 0.).is_err());
    }

    #[test]
    fn creating_an_animation_is_one_undo_and_preserves_geometry() {
        let mut d = document();
        let before: std::collections::HashMap<_, _> = node::brushes_with_ids(d.tree_world())
            .into_iter()
            .map(|(id, b)| (id, b.faces().to_vec()))
            .collect();
        let bounds = d.selection_bounds();
        let mut draft = Draft::read(&d).unwrap();
        draft.clip.insert_position(1.0, [64.0, 0.0, 0.0]).unwrap();
        draft.commit(&mut d).unwrap();
        assert_eq!(d.selection_bounds(), bounds);
        assert!(Draft::read(&d).unwrap().entity.is_some());
        d.undo();
        assert!(node::entities_with_ids(d.tree_world())
            .iter()
            .all(|(_, e)| e.classname() != Some("func_animate")));
        let after: std::collections::HashMap<_, _> = node::brushes_with_ids(d.tree_world())
            .into_iter()
            .map(|(id, b)| (id, b.faces().to_vec()))
            .collect();
        assert_eq!(after, before);
    }
    #[test]
    fn stale_and_invalid_drafts_cannot_overwrite_edits() {
        let mut d = document();
        let mut draft = Draft::read(&d).unwrap();
        d.clear_selection();
        let before = d.to_map_text();
        assert!(draft.commit(&mut d).is_err());
        assert_eq!(d.to_map_text(), before);
        d.select_all();
        let mut draft = Draft::read(&d).unwrap();
        draft.clip.duration = -1.0;
        assert!(draft.commit(&mut d).is_err());
        assert_eq!(d.to_map_text(), before);
    }
    #[test]
    fn door_preset_creates_reversed_clips_in_one_undo() {
        let mut d = document();
        let count = node::brushes(d.tree_world()).len();
        let mut draft = Draft::read(&d).unwrap();
        draft.install_preset(&mut d, true).unwrap();
        assert!(draft.is_current(&d));
        let (library, current) =
            crate::animation_library::Library::read(&d, draft.entity.unwrap()).unwrap();
        assert_eq!(current, "open");
        let saved = d.to_map_text();
        let mark = d.history_mark();
        assert!(draft.install_preset(&mut d, true).is_err());
        assert_eq!(d.history_mark(), mark);
        assert_eq!(d.to_map_text(), saved);
        assert_eq!(library.clips["open"].clip.sample(5, 1.0), 90.0);
        assert_eq!(library.clips["close"].clip.sample(5, 0.0), 90.0);
        assert_eq!(library.clips["close"].clip.sample(5, 1.0), 0.0);
        d.undo();
        assert_eq!(node::brushes(d.tree_world()).len(), count);
        assert!(node::entities_with_ids(d.tree_world())
            .iter()
            .all(|(_, e)| e.classname() != Some("func_animate")));
    }
}
