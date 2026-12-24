//! Document operations for tags.

use super::{flags_match, Document, HashSet, Node, NodeId, NodeKind, TagFlagField, TagOutcome};
use geometry_math::vec::Vec2f;
use map_model::brush::Brush;

impl Document {
    /// Takes the tags the game configuration lists.
    pub fn set_tags(&mut self, brush: Vec<crate::games::Tag>, face: Vec<crate::games::Tag>) {
        self.brush_tags = brush;
        self.face_tags = face;
        self.hidden_tags.retain(|name| {
            self.brush_tags
                .iter()
                .chain(&self.face_tags)
                .any(|tag| &tag.name == name)
        });
        self.mark_changed();
    }

    /// The tags in force: the brushes' and the faces'.
    pub fn tags(&self) -> (&[crate::games::Tag], &[crate::games::Tag]) {
        (&self.brush_tags, &self.face_tags)
    }

    /// Takes the game configuration's `faceattribs` flag names -- entry `i` names bit
    /// `1 << i`, an empty string an unused bit.
    pub fn set_face_flag_names(&mut self, surface: Vec<String>, content: Vec<String>) {
        self.surface_flag_names = surface;
        self.content_flag_names = content;
    }

    /// Takes the game configuration's default UV scale for new faces.
    pub fn set_default_uv_scale(&mut self, scale: Option<(f32, f32)>) {
        self.default_uv_scale = scale.map(|(u, v)| Vec2f::new(u, v));
    }

    /// Gives every face of freshly made brushes the game's default UV scale, as
    /// TrenchBroom's brush builder does. Without a default the brushes are unchanged.
    pub fn with_default_uv_scale(&self, brushes: Vec<Brush>) -> Vec<Brush> {
        let Some(scale) = self.default_uv_scale else {
            return brushes;
        };
        let world = self.world_bounds();
        brushes
            .into_iter()
            .map(|brush| {
                let mut faces = brush.faces().to_vec();
                for face in &mut faces {
                    face.uv_attributes.scale = scale;
                }
                brush.with_updated_faces(&world, faces).unwrap_or(brush)
            })
            .collect()
    }

    /// The surface-flag names the face attribute editor labels its ticks with.
    pub fn surface_flag_names(&self) -> &[String] {
        &self.surface_flag_names
    }

    /// The content-flag names.
    pub fn content_flag_names(&self) -> &[String] {
        &self.content_flag_names
    }

    /// Whether a tag's brushes and faces are drawn.
    pub fn tag_is_hidden(&self, name: &str) -> bool {
        self.hidden_tags.contains(name)
    }

    /// Hides or shows everything carrying one tag.
    pub fn set_tag_hidden(&mut self, name: &str, hidden: bool) {
        let changed = if hidden {
            self.hidden_tags.insert(name.to_string())
        } else {
            self.hidden_tags.remove(name)
        };
        if changed {
            // The flat views draw edges gathered ahead of time, so what is drawn changes
            // only when they are gathered again.
            self.mark_changed();
        }
    }

    /// Pick the same first name as the sorted list, and remember distinct matches.
    fn tag_material(
        &self,
        tag: &crate::games::Tag,
    ) -> Option<(map_model::brush_face::MaterialName, bool)> {
        use text_utils::string_compare::ci::str_compare;
        let mut names = self
            .materials
            .materials()
            .iter()
            .map(|m| m.name.as_str())
            .filter(|name| tag.matches_name(name));
        let mut first = names.next()?;
        let mut ambiguous = false;
        for name in names {
            ambiguous |= name != first;
            if str_compare(name, first)
                .then_with(|| name.cmp(first))
                .is_lt()
            {
                first = name;
            }
        }
        Some((first.into(), ambiguous))
    }

    /// The bit(s) a flag tag names, if it is one and the map format carries flags.
    fn tag_flag_bits(&self, tag: &crate::games::Tag) -> Option<(TagFlagField, i32)> {
        let field = match tag.rule {
            crate::games::TagRule::SurfaceFlag => TagFlagField::Surface,
            crate::games::TagRule::ContentFlag => TagFlagField::Content,
            _ => return None,
        };
        if !self.format.has_surface_attributes() {
            return None;
        }
        let bits = tag
            .pattern
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|bits| *bits != 0)?;
        Some((field, bits))
    }

    /// Whether `Turn selection into <tag>` can act -- `SmartTag::canEnable`. A material tag
    /// can when the loaded set holds a matching material; a flag tag can when the format
    /// carries flags.
    pub fn can_enable_tag(&self, tag: &crate::games::Tag) -> bool {
        match tag.rule {
            crate::games::TagRule::Material => self.some_material_matches(tag),
            crate::games::TagRule::SurfaceFlag | crate::games::TagRule::ContentFlag => {
                self.tag_flag_bits(tag).is_some()
            }
            _ => false,
        }
    }

    /// Whether a material has a name `tag` matches. The inspector asks for every tag in
    /// every frame, and a game may have thousands of materials.
    fn some_material_matches(&self, tag: &crate::games::Tag) -> bool {
        let mut kept = self.matched_tag_patterns.borrow_mut();
        let (revision, matched) = &mut *kept;
        if *revision != self.materials_revision {
            *revision = self.materials_revision;
            matched.clear();
        }
        if let Some((_, matches)) = matched.iter().find(|(p, _)| *p == tag.pattern) {
            return *matches;
        }
        let mut materials = self.materials.materials().iter();
        let matches = materials.any(|m| tag.matches_name(&m.name));
        matched.push((tag.pattern.clone(), matches));
        matches
    }

    /// Whether `Turn selection off <tag>` can act -- `SmartTag::canDisable`. Only a flag
    /// tag: a material tag has no way back, there being no telling what to wear instead.
    pub fn can_disable_tag(&self, tag: &crate::games::Tag) -> bool {
        self.tag_flag_bits(tag).is_some()
    }

    /// Turns a tag on for the selected faces, or every face of the selected brushes --
    /// `SmartTag::enable`. A material tag puts its material on them ("Turn Face Into
    /// Clip"); a flag tag sets its bit in their surface or content flags.
    pub fn enable_tag(&mut self, tag: &crate::games::Tag) -> TagOutcome {
        if !self.has_face_selection() && self.selection.is_empty() {
            return TagOutcome::NoSelection;
        }

        match tag.rule {
            crate::games::TagRule::Material => {
                let Some((material, ambiguous)) = self.tag_material(tag) else {
                    return TagOutcome::NoMaterial;
                };
                let mut changed = 0;
                self.edit_faces(|face| {
                    if face.material_name != material {
                        face.material_name = material.clone();
                        changed += 1;
                    }
                });
                if ambiguous {
                    TagOutcome::Ambiguous {
                        used: material.into(),
                        changed,
                    }
                } else {
                    TagOutcome::Changed(changed)
                }
            }
            crate::games::TagRule::SurfaceFlag | crate::games::TagRule::ContentFlag => {
                let Some((field, bits)) = self.tag_flag_bits(tag) else {
                    return TagOutcome::Unsupported;
                };
                TagOutcome::Changed(self.change_face_flags(field, bits, true))
            }
            _ => TagOutcome::Unsupported,
        }
    }

    /// Turns a flag tag off for the selection -- `FlagsTagMatcher::disable`. Clears its
    /// bit. A material tag cannot be turned off this way.
    pub fn disable_tag(&mut self, tag: &crate::games::Tag) -> TagOutcome {
        if !self.has_face_selection() && self.selection.is_empty() {
            return TagOutcome::NoSelection;
        }
        let Some((field, bits)) = self.tag_flag_bits(tag) else {
            return TagOutcome::Unsupported;
        };
        TagOutcome::Changed(self.change_face_flags(field, bits, false))
    }

    /// Sets or clears `bits` in the given flag field of every selected face. Returns how
    /// many faces changed.
    fn change_face_flags(&mut self, field: TagFlagField, bits: i32, set: bool) -> usize {
        let mut changed = 0;
        self.edit_faces(|face| {
            let mut attributes = face.surface_attributes.unwrap_or_default();
            let slot = match field {
                TagFlagField::Surface => &mut attributes.surface_flags,
                TagFlagField::Content => &mut attributes.content_flags,
            };
            let updated = if set { *slot | bits } else { *slot & !bits };
            if updated == *slot {
                return;
            }
            *slot = updated;
            face.surface_attributes = Some(attributes);
            changed += 1;
        });
        changed
    }

    /// The brushes a hidden tag takes out of what is drawn.
    pub(super) fn brushes_hidden_by_tags(&self) -> HashSet<NodeId> {
        self.brushes_tagged(|tag| self.hidden_tags.contains(&tag.name))
    }

    /// The brushes a tag marked `transparent` has the views draw see-through, as
    /// TrenchBroom draws triggers.
    pub(super) fn brushes_shown_through(&self) -> HashSet<NodeId> {
        self.brushes_tagged(|tag| tag.transparent)
    }

    /// The brushes carrying one of the brush tags `wanted` accepts.
    ///
    /// Worked out in one pass rather than per brush: a brush tag is matched against the
    /// entity a brush belongs to, and finding that entity means walking the tree, which is
    /// not something to do once per brush of a large map.
    fn brushes_tagged(&self, wanted: impl Fn(&crate::games::Tag) -> bool) -> HashSet<NodeId> {
        use crate::games::{Tag, TagRule};
        let mut classes = Vec::new();
        let mut flags = Vec::new();
        for tag in self.brush_tags.iter().filter(|tag| wanted(tag)) {
            match tag.rule {
                TagRule::Classname => classes.push(tag),
                TagRule::ContentFlag => flags.push(tag),
                _ => {}
            }
        }
        let mut out = HashSet::default();
        if classes.is_empty() && flags.is_empty() {
            return out;
        }
        fn walk(
            nodes: &[Node],
            class_match: bool,
            classes: &[&Tag],
            flags: &[&Tag],
            out: &mut HashSet<NodeId>,
        ) {
            for node in nodes {
                match &node.kind {
                    NodeKind::Entity(e) if e.children.is_empty() => {}
                    NodeKind::Entity(e) => {
                        let matches = class_match
                            || e.classname()
                                .is_some_and(|name| classes.iter().any(|t| t.matches_name(name)));
                        walk(&e.children, matches, classes, flags, out);
                    }
                    NodeKind::Layer(l) => walk(&l.children, class_match, classes, flags, out),
                    NodeKind::Group(g) => walk(&g.children, class_match, classes, flags, out),
                    NodeKind::Brush(b)
                        if class_match
                            || (!flags.is_empty()
                                && b.faces()
                                    .iter()
                                    .any(|f| flags.iter().any(|t| flags_match(t, f)))) =>
                    {
                        out.insert(node.id);
                    }
                    _ => {}
                }
            }
        }
        for layer in &self.tree.world.layers {
            walk(&layer.children, false, &classes, &flags, &mut out);
        }
        out
    }

    /// Whether a face is hidden by one of the tags it carries.
    pub(super) fn face_hidden_by_tag(&self, face: &map_model::brush_face::BrushFace) -> bool {
        if self.hidden_tags.is_empty() {
            return false;
        }
        self.face_tags
            .iter()
            .filter(|tag| self.hidden_tags.contains(&tag.name))
            .any(|tag| face_carries(tag, face, &self.materials))
    }
}

/// Whether `face` carries the face tag `tag`: by its material's name, by a flag, or by a
/// `surfaceparm` of the shader its material came from (`SurfaceParmTagMatcher`). A
/// material that is a plain image has no parms and so carries no such tag. Free of the
/// document, so the views can ask it while building brushes on many threads.
pub(super) fn face_carries(
    tag: &crate::games::Tag,
    face: &map_model::brush_face::BrushFace,
    materials: &map_model::material::MaterialCollection,
) -> bool {
    match tag.rule {
        crate::games::TagRule::Material => tag.matches_name(&face.material_name),
        crate::games::TagRule::ContentFlag | crate::games::TagRule::SurfaceFlag => {
            flags_match(tag, face)
        }
        crate::games::TagRule::SurfaceParm => {
            materials.get(&face.material_name).is_some_and(|material| {
                material
                    .surface_parms
                    .iter()
                    .any(|parm| tag.matches_name(parm))
            })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tag_material_tests {
    use super::*;
    use crate::games::{Tag, TagRule};
    use map_model::material::Material;

    #[test]
    fn ambiguous_material_tag_keeps_order_shares_names_and_undoes() {
        let mut d = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &geometry_math::bbox::Bbox3d::new(
                super::super::Vec3d::zero(),
                super::super::Vec3d::new(32., 32., 32.),
            ),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
        d.select_all();
        let before = d.to_map_text();
        for name in ["checkclipZ", "CheckClipB", "checkclipA"] {
            d.materials.insert(Material::rgba(
                name.to_string(),
                Default::default(),
                1,
                1,
                vec![0, 0, 0, 255],
            ));
        }
        let tag = Tag {
            name: "Clip".into(),
            rule: TagRule::Material,
            pattern: "checkclip*".into(),
            transparent: false,
        };
        assert_eq!(
            d.enable_tag(&tag),
            TagOutcome::Ambiguous {
                used: "checkclipA".into(),
                changed: 6
            }
        );
        let faces = map_model::node::brushes_with_ids(d.tree_world())[0]
            .1
            .faces();
        assert!(faces.iter().all(|face| face.material_name == "checkclipA"));
        assert!(faces.iter().all(|face| std::ptr::eq(
            face.material_name.as_str(),
            faces[0].material_name.as_str()
        )));
        d.undo().unwrap();
        assert_eq!(d.to_map_text(), before);
    }
}
