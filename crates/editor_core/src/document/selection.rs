//! Document operations for selection.

use super::{
    apply_face_attributes, brush_node, node, pick, Bbox3d, Brush, Document, Edit,
    FaceAttributeTransfer, FaceRef, Float, HashMap, HashSet, Node, NodeId, NodeKind, Picked,
    Polyhedron, Ray3d, SelectionSnapshot, Vec3d,
};

/// Explicit painting makes skip faces visible; loading old metadata must keep skip intact.
fn apply_face_paint(
    face: &mut map_model::brush_face::BrushFace,
    color: Option<map_model::brush_face::FaceColor>,
) -> bool {
    let remove_skip = color.is_some()
        && face
            .material_name
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("skip"));
    let changed = face.paint() != color || remove_skip;
    if remove_skip {
        face.material_name = map_model::shapes::DEFAULT_MATERIAL.into();
    }
    face.set_paint(color);
    changed
}

impl Document {
    /// Returns whether the given node is selected.
    #[inline]
    pub fn is_selected(&self, id: NodeId) -> bool {
        self.selection.contains(&id)
    }

    /// Returns how many nodes are selected.
    #[inline]
    pub fn selection_count(&self) -> usize {
        self.selection.len()
    }

    /// Returns whether anything is selected.
    #[inline]
    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    /// Selects only the given node.
    pub fn select_only(&mut self, id: NodeId) {
        self.face_selection.clear();
        self.selection.clear();
        // Clicking one member of a closed group takes the whole group, which is what a
        // group is for.
        self.selection.extend(self.selection_for(id));
        self.mark_selection_changed();
    }

    /// Replaces the selection with the given objects, expanding closed groups once.
    /// Missing ids leave both object and face selections unchanged.
    pub fn select_nodes(&mut self, ids: &[NodeId]) -> Result<(), NodeId> {
        if ids.len() <= 2 {
            for id in ids {
                if node::find_node(&self.tree.world, *id).is_none() {
                    return Err(*id);
                }
            }
        } else {
            let present = node::all_node_ids(&self.tree.world);
            for id in ids {
                if !present.contains(id) {
                    return Err(*id);
                }
            }
        }
        let selected = self.selection_for_many(ids);
        self.face_selection.clear();
        self.selection = selected;
        self.mark_selection_changed();
        Ok(())
    }

    /// For script operations after checking that each ID is a live brush.
    /// Refuse a partial closed group before replacing either selection.
    pub(crate) fn select_exact_brushes(&mut self, ids: &[NodeId]) -> bool {
        let selected = self.selection_for_many(ids);
        if selected != ids.iter().copied().collect::<HashSet<_>>() {
            return false;
        }
        self.face_selection.clear();
        self.selection = selected;
        self.mark_selection_changed();
        true
    }

    /// Selects only the given face.
    pub fn select_face_only(&mut self, face: FaceRef) {
        self.selection.clear();
        self.face_selection.clear();
        self.face_selection.insert(face);
        self.mark_selection_changed();
    }

    /// Adds the given face to the selection, or removes it if it is already there.
    ///
    /// Converts selected brushes to their faces before extending a face selection, preserving
    /// everything already selected.
    pub fn toggle_face_selected(&mut self, face: FaceRef) {
        self.expand_selection_to_faces();
        if !self.face_selection.remove(&face) {
            self.face_selection.insert(face);
        }
        self.mark_selection_changed();
    }

    /// Turns a selection of whole brushes into a selection of all their faces,
    /// `convertToFaceSelection`. A selection that holds no brushes is simply dropped, as
    /// a patch or a point entity has no faces to convert to.
    pub fn convert_selection_to_faces(&mut self) -> usize {
        if !self.selection.is_empty() {
            self.expand_selection_to_faces();
            self.mark_selection_changed();
        }
        self.face_selection.len()
    }

    /// Compound selection commands notify the views after adding the final faces.
    fn expand_selection_to_faces(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                self.face_selection.extend(
                    (0..brush.geometry().face_count()).map(|face| FaceRef { node: id, face }),
                );
            }
        });
        self.selection.clear();
    }

    /// Returns whether the given face is selected.
    #[inline]
    pub fn is_face_selected(&self, face: FaceRef) -> bool {
        self.face_selection.contains(&face)
    }

    /// The faces picked one by one, as a list.
    pub fn selected_faces(&self) -> Vec<FaceRef> {
        self.face_selection.iter().copied().collect()
    }

    /// Returns how many faces are selected.
    #[inline]
    pub fn face_selection_count(&self) -> usize {
        self.face_selection.len()
    }

    /// Returns whether any face is selected.
    #[inline]
    pub fn has_face_selection(&self) -> bool {
        !self.face_selection.is_empty()
    }

    /// Synchronizes transient face-tool handles without changing brush selection/history.
    /// The frontend clears these when leaving the Face tool. Invalid or unselected
    /// source brushes never participate; an explicit face selection takes precedence.
    pub fn set_face_edit_targets(&mut self, targets: Vec<FaceRef>) {
        self.face_edit_targets = targets;
    }

    pub fn selected_edit_faces(&self) -> Vec<FaceRef> {
        if !self.face_selection.is_empty() {
            return self.selected_faces();
        }
        self.face_edit_targets
            .iter()
            .copied()
            .filter(|face| self.selection.contains(&face.node) && self.face_at(*face).is_some())
            .collect()
    }

    /// Applies the given change to every selected face.
    ///
    /// With no face selected this falls back to every face of every selected brush, so
    /// the material commands do something useful before a face has been picked.
    pub fn edit_faces(&mut self, mut edit: impl FnMut(&mut map_model::brush_face::BrushFace)) {
        self.edit_faces_inner(false, |face, _| edit(face));
    }

    /// Edits the same face targets as `edit_faces`, supplying each face's own polygon.
    /// Geometry is collected only for callers that need a face-local pivot or metrics.
    pub fn edit_faces_with_polygon(
        &mut self,
        edit: impl FnMut(&mut map_model::brush_face::BrushFace, &[geometry_math::vec::Vec3d]),
    ) {
        self.edit_faces_inner(true, edit);
    }

    fn edit_faces_inner(
        &mut self,
        with_polygon: bool,
        mut edit: impl FnMut(&mut map_model::brush_face::BrushFace, &[geometry_math::vec::Vec3d]),
    ) {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let targets: HashSet<_> = self.selected_edit_faces().into_iter().collect();

        let open = self.open_group_contents();
        let mut polygon = Vec::new();
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            if !self.is_editable_on(id, layer, &open) {
                return;
            }
            let whole_brush = targets.is_empty() && self.selection.contains(&id);
            let any_face = !whole_brush
                && !targets.is_empty()
                && (0..brush.geometry().face_count())
                    .any(|face| targets.contains(&FaceRef { node: id, face }));
            if !whole_brush && !any_face {
                return;
            }

            // A pick names a geometry face; the material lives on the brush's own face,
            // and the brush knows which is which.
            let mut faces = brush.faces().to_vec();
            for index in 0..brush.geometry().face_count() {
                let selected = whole_brush
                    || targets.contains(&FaceRef {
                        node: id,
                        face: index,
                    });
                if !selected {
                    continue;
                }
                if let Some(source) = brush.source_face_index(index) {
                    let face = &mut faces[source];
                    let uv_before = (face.uv_attributes, face.uv_coord_system);
                    let pending_before = face.primitive_uv.as_deref().copied();
                    if with_polygon {
                        brush.geometry().face_positions_into(
                            map_model::polyhedron::FaceId(index as u32),
                            &mut polygon,
                        );
                    }
                    edit(face, &polygon);
                    // An explicit UV edit replaces the placeholder alignment. Do not
                    // let later material discovery silently restore the old matrix.
                    // Paint/material-only edits retain it, as does an edit supplying
                    // a new pending matrix intentionally.
                    if uv_before != (face.uv_attributes, face.uv_coord_system)
                        && pending_before == face.primitive_uv.as_deref().copied()
                    {
                        face.primitive_uv = None;
                    }
                }
            }

            if faces.as_slice() == brush.faces() {
                return;
            }
            let Ok(edited) = brush.with_updated_faces(&self.world_bounds, faces) else {
                return;
            };
            before.push(brush_node(id, brush.clone()));
            after.push(brush_node(id, edited));
        });

        if !before.is_empty() {
            self.apply_and_record(Edit::Changed { before, after });
        }
    }

    /// The faces standing at the given centres, among the brushes that are selected.
    ///
    /// A face handle sits at the centre of its face
    /// ([`crate::handle_tool::HandleManager::selected_face_centres`]), and picking one
    /// leaves the face selection alone -- the brush has to stay selected for the handles
    /// to exist. This turns those centres back into faces, so a panel can act on what the
    /// face tool has hold of rather than on the whole brush.
    pub fn faces_at(&self, centres: &[Vec3d]) -> Vec<FaceRef> {
        if centres.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (id, brush) in node::brushes_with_ids(&self.tree.world) {
            if !self.selection.contains(&id) {
                continue;
            }
            let geometry = brush.geometry();
            for index in 0..geometry.face_count() {
                let corners = geometry.face_positions(map_model::polyhedron::FaceId(index as u32));
                if corners.is_empty() {
                    continue;
                }
                let centre = corners
                    .iter()
                    .fold(Vec3d::zero(), |total, corner| total + *corner)
                    / corners.len() as f64;
                if centres
                    .iter()
                    .any(|wanted| geometry_math::vec::squared_distance(*wanted, centre) < 0.01)
                {
                    found.push(FaceRef {
                        node: id,
                        face: index,
                    });
                }
            }
        }
        found
    }

    /// Paint and PBR must enter history together, even when a single change
    /// already uses the whole undo budget.
    pub(crate) fn apply_surface_preset(
        &mut self,
        faces: &[FaceRef],
        preset: &crate::workflow_library::SurfacePreset,
    ) {
        let paint = |face: &mut map_model::brush_face::BrushFace| {
            let changed = apply_face_paint(face, preset.paint);
            let surface = Some(preset.surface);
            let updated = changed || face.surface_material != surface;
            face.surface_material = surface;
            updated
        };
        if faces.is_empty() {
            self.edit_faces(|face| {
                paint(face);
            });
        } else {
            self.edit_faces_on(faces, paint);
        }
    }

    /// Paints a colour on the given faces, whether or not they are the selection.
    ///
    /// Returns how many faces changed. [`Self::set_face_color`] is the same thing for
    /// what is selected; this is for the faces the face tool has hold of.
    pub fn set_face_color_on(
        &mut self,
        faces: &[FaceRef],
        color: Option<map_model::brush_face::FaceColor>,
    ) -> usize {
        self.edit_faces_on(faces, |face| apply_face_paint(face, color))
    }

    /// Edits the given faces, whether or not they are the selection, as one undo step.
    /// `edit` returns whether it changed the face. Returns how many faces changed.
    pub(crate) fn edit_faces_on(
        &mut self,
        faces: &[FaceRef],
        mut edit: impl FnMut(&mut map_model::brush_face::BrushFace) -> bool,
    ) -> usize {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut changed = 0;

        let mut by_brush: HashMap<NodeId, Vec<usize>> = HashMap::default();
        for face in faces {
            by_brush.entry(face.node).or_default().push(face.face);
        }

        let mut update = |id, brush: &Brush, indices: &[usize]| {
            let mut painted = brush.faces().to_vec();
            let mut touched = 0;
            for &index in indices {
                if let Some(source) = brush.source_face_index(index) {
                    let face = &mut painted[source];
                    let uv_before = (face.uv_attributes, face.uv_coord_system);
                    let pending_before = face.primitive_uv.as_deref().copied();
                    if edit(face) {
                        // As in `edit_faces`: an explicit UV edit replaces a pending
                        // brush-primitive alignment.
                        if uv_before != (face.uv_attributes, face.uv_coord_system)
                            && pending_before == face.primitive_uv.as_deref().copied()
                        {
                            face.primitive_uv = None;
                        }
                        touched += 1;
                    }
                }
            }
            if touched == 0 {
                return;
            }
            let Ok(edited) = brush.with_updated_faces(&self.world_bounds, painted) else {
                return;
            };
            changed += touched;
            before.push(brush_node(id, brush.clone()));
            after.push(brush_node(id, edited));
        };
        if by_brush.len() == 1 {
            let (id, indices) = by_brush.into_iter().next().unwrap();
            if let Some(brush) = self.brush(id).filter(|_| self.is_editable(id)) {
                update(id, brush, &indices);
            }
        } else if !by_brush.is_empty() {
            let open = self.open_group_contents();
            node::visit_brushes(&self.tree.world, |id, brush, layer| {
                if let Some(indices) = by_brush
                    .get(&id)
                    .filter(|_| self.is_editable_on(id, layer, &open))
                {
                    update(id, brush, indices);
                }
            });
        }

        if before.is_empty() {
            return 0;
        }
        if !self.apply_and_record(Edit::Changed { before, after }) {
            return 0;
        }
        changed
    }

    /// Paints a colour on every selected face, or takes it off with `None`.
    ///
    /// Face colours override materials when drawing and are stored as face-line `.map` comments.
    /// [`Self::edit_faces`] includes individually selected faces and every face of a selected
    /// brush.
    ///
    /// Returns how many faces changed.
    pub fn set_face_color(&mut self, color: Option<map_model::brush_face::FaceColor>) -> usize {
        let mut changed = 0;
        self.edit_faces(|face| {
            if apply_face_paint(face, color) {
                changed += 1;
            }
        });
        changed
    }

    /// Distinct solid colours and gradient stops used in this map, including opacity.
    /// Materials without face paint do not add a colour to the palette.
    pub fn used_face_colors(&self) -> Vec<map_model::brush_face::FaceColor> {
        use map_model::brush_face::{FaceColor, Rgb};
        let mut colors = std::collections::BTreeSet::new();
        node::visit_brushes(&self.tree.world, |_, brush, _| {
            for face in brush.faces() {
                let Some(paint) = face.paint() else { continue };
                let alpha = paint.alpha();
                let mut add = |color: Rgb| {
                    colors.insert((color.r, color.g, color.b, alpha));
                };
                match paint {
                    FaceColor::Solid { color, .. } => add(color),
                    FaceColor::Gradient { from, to, .. } => {
                        add(from);
                        add(to);
                    }
                    FaceColor::MultiGradient { stops, .. } => {
                        for stop in stops.as_slice() {
                            add(stop.color);
                        }
                    }
                }
            }
        });
        colors
            .into_iter()
            .map(|(r, g, b, alpha)| FaceColor::solid(Rgb::new(r, g, b)).with_alpha(alpha))
            .collect()
    }

    /// The colour on the first selected face, for a panel to show.
    ///
    /// Several faces can be selected wearing different colours; the first one stands in,
    /// the way the UV editor shows the first selected face's mapping.
    pub fn first_selected_face_color(&self) -> Option<map_model::brush_face::FaceColor> {
        self.first_selected_brush_face()?.paint()
    }

    /// The inspector uses tree and geometry order, independent of hash-set iteration.
    pub fn first_selected_brush_face(&self) -> Option<&map_model::brush_face::BrushFace> {
        if self.selection.is_empty() {
            if self.face_selection.len() <= 1 {
                return self
                    .face_selection
                    .iter()
                    .next()
                    .and_then(|face| self.face_at(*face));
            }
        } else if self.selection.len() == 1 && self.face_selection.is_empty() {
            let brush = self.brush(*self.selection.iter().next()?)?;
            let source = brush.source_face_index(0)?;
            return brush.faces().get(source);
        }
        node::find_in_brushes(&self.tree.world, |node, brush| {
            let whole = self.selection.contains(&node);
            if !whole && self.face_selection.is_empty() {
                return None;
            }
            (0..brush.geometry().face_count())
                .filter(|&face| whole || self.is_face_selected(FaceRef { node, face }))
                .find_map(|face| brush.source_face_index(face))
                .and_then(|source| brush.faces().get(source))
        })
    }

    pub fn set_export_hidden_on(&mut self, faces: &[FaceRef], hidden: bool) -> usize {
        self.edit_faces_on(faces, |face| {
            let changed = face.export_hidden != hidden;
            face.export_hidden = hidden;
            changed
        })
    }

    /// Sets PBR parameters on explicitly picked faces as one undoable edit.
    pub fn set_surface_material_on(
        &mut self,
        faces: &[FaceRef],
        surface: Option<map_model::brush_face::SurfaceMaterial>,
    ) -> usize {
        self.edit_faces_on(faces, |face| {
            let changed = face.surface_material != surface;
            face.surface_material = surface;
            changed
        })
    }

    /// Sets PBR parameters on the current brush/face selection.
    pub fn set_surface_material(
        &mut self,
        surface: Option<map_model::brush_face::SurfaceMaterial>,
    ) -> usize {
        let mut changed = 0;
        self.edit_faces(|face| {
            if face.surface_material != surface {
                face.surface_material = surface;
                changed += 1;
            }
        });
        changed
    }

    /// Surface parameters on the first selected face, for the inspector.
    pub fn first_selected_surface_material(
        &self,
    ) -> Option<map_model::brush_face::SurfaceMaterial> {
        self.first_selected_brush_face()?.surface_material
    }

    /// How many faces a paint would reach: the selected ones, and every face of a brush
    /// selected whole.
    pub fn paintable_face_count(&self) -> usize {
        if self.selection.is_empty() && self.face_selection.len() <= 1 {
            return usize::from(self.first_selected_brush_face().is_some());
        }
        if self.face_selection.is_empty() && self.selection.len() == 1 {
            return self
                .selection
                .iter()
                .next()
                .and_then(|id| self.brush(*id))
                .map_or(0, |brush| brush.geometry().face_count());
        }
        let mut count = 0;
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                count += brush.geometry().face_count();
            } else if !self.face_selection.is_empty() {
                count += (0..brush.geometry().face_count())
                    .filter(|&face| self.is_face_selected(FaceRef { node: id, face }))
                    .count();
            }
        });
        count
    }

    /// Copies a face's material, and optionally its mapping, onto another.
    ///
    /// `transferFaceAttributes`. What is copied is the mode: the material alone, or the
    /// material with the mapping carried across by one of the two wrap styles. Returns
    /// whether anything changed.
    ///
    /// `to_whole_brush` is the double click, which puts it on every face of the brush
    /// under the pointer rather than only the one clicked.
    pub fn copy_face_attributes(
        &mut self,
        source: FaceRef,
        target: FaceRef,
        mode: FaceAttributeTransfer,
        to_whole_brush: bool,
    ) -> bool {
        let Some(source_face) = self.face_at(source).cloned() else {
            return false;
        };

        let world_bounds = self.world_bounds;
        let Some(brush) = self.brush(target.node) else {
            return false;
        };
        let brush = brush.clone();

        let targets: Vec<usize> = if to_whole_brush {
            (0..brush.faces().len()).collect()
        } else {
            match brush.source_face_index(target.face) {
                Some(index) => vec![index],
                None => return false,
            }
        };

        let mut faces = brush.faces().to_vec();
        for index in targets {
            if target.node == source.node && brush.source_face_index(source.face) == Some(index) {
                continue;
            }
            apply_face_attributes(&mut faces[index], &source_face, mode);
        }
        if faces.as_slice() == brush.faces() {
            return false;
        }

        let Ok(edited) = brush.with_updated_faces(&world_bounds, faces) else {
            return false;
        };
        self.apply_and_record(Edit::Changed {
            before: vec![brush_node(target.node, brush)],
            after: vec![brush_node(target.node, edited)],
        })
    }

    /// Copies a face's attributes onto many faces in one undo step.
    ///
    /// `SetBrushFaceAttributesToolController`'s drag: Alt held, the pointer swept across
    /// faces, each taking the reference face's material and, by the mode, its mapping.
    /// Returns how many faces changed.
    pub fn copy_face_attributes_across(
        &mut self,
        source: FaceRef,
        targets: &[FaceRef],
        mode: FaceAttributeTransfer,
    ) -> usize {
        let Some(source_face) = self.face_at(source).cloned() else {
            return 0;
        };
        let targets: Vec<_> = targets
            .iter()
            .copied()
            .filter(|face| *face != source)
            .collect();
        self.set_faces_from(&source_face, &targets, mode)
    }

    /// Returns the face a reference names.
    pub fn face_at(&self, reference: FaceRef) -> Option<&map_model::brush_face::BrushFace> {
        let brush = self.brush(reference.node)?;
        let source = brush.source_face_index(reference.face)?;
        brush.faces().get(source)
    }

    /// Returns the one selected face, if exactly one is selected.
    ///
    /// `canCopyAttributesFromSelection` requires exactly one: with none there is nothing
    /// to copy and with several there is no saying which.
    pub fn single_selected_face(&self) -> Option<FaceRef> {
        let faces = self.selected_edit_faces();
        if faces.len() == 1 {
            faces.into_iter().next()
        } else {
            None
        }
    }

    /// Adds the given node to the selection, or removes it if it is already there.
    pub fn toggle_selected(&mut self, id: NodeId) {
        let members = self.selection_for(id);
        if members.iter().all(|member| self.selection.contains(member)) {
            for member in members {
                self.selection.remove(&member);
            }
        } else {
            self.selection.extend(members);
        }
        self.mark_selection_changed();
    }

    /// Adds the given node to the selection as a Ctrl-drag passes over it, and never takes
    /// anything out: `PaintSelectionDragTracker`. A selection of faces is dropped first,
    /// since faces and objects are not selected together. Returns whether anything changed.
    pub fn paint_select(&mut self, id: NodeId) -> bool {
        let members = self.selection_for(id);
        if self.face_selection.is_empty()
            && members.iter().all(|member| self.selection.contains(member))
        {
            return false;
        }
        self.face_selection.clear();
        self.selection.extend(members);
        self.mark_selection_changed();
        true
    }

    /// [`Self::paint_select`] for a face, which a Ctrl+Shift drag paints. Selected objects
    /// are dropped first. Returns whether anything changed.
    pub fn paint_select_face(&mut self, face: FaceRef) -> bool {
        if self.selection.is_empty() && self.face_selection.contains(&face) {
            return false;
        }
        self.selection.clear();
        self.face_selection.insert(face);
        self.mark_selection_changed();
        true
    }

    pub fn selection_snapshot(&self) -> SelectionSnapshot {
        SelectionSnapshot {
            nodes: self.selection.clone(),
            faces: self.face_selection.clone(),
        }
    }

    pub fn restore_selection(&mut self, snapshot: &SelectionSnapshot) {
        if self.selection != snapshot.nodes || self.face_selection != snapshot.faces {
            self.selection = snapshot.nodes.clone();
            self.face_selection = snapshot.faces.clone();
            self.mark_selection_changed();
        }
    }

    /// Recompute from pointer-down, never from the previous preview. Group members
    /// are unioned once so multiple caught brushes cannot toggle their group off.
    pub fn preview_marquee(&mut self, initial: &SelectionSnapshot, caught: &[NodeId], add: bool) {
        let mut nodes = if add {
            initial.nodes.clone()
        } else {
            HashSet::default()
        };
        nodes.extend(self.selection_for_many(caught));
        self.restore_selection(&SelectionSnapshot {
            nodes,
            faces: HashSet::default(),
        });
    }

    /// Clears the selection, whether it holds nodes or faces.
    pub fn clear_selection(&mut self) {
        self.selection.clear();
        self.face_selection.clear();
        self.mark_selection_changed();
    }

    /// Selects everything.
    pub fn select_all(&mut self) {
        // Only what can be edited and is drawn: selecting something on a hidden or locked
        // layer, or something hidden by "Hide", would let the next command change what the
        // user cannot see or has asked to leave alone.
        self.face_selection.clear();
        self.selection = self.selectable_ids().into_iter().collect();
        self.mark_selection_changed();
    }

    /// Every node `select_all` would take: a brush, patch or point entity on a layer that
    /// is neither hidden nor locked, and not itself hidden.
    fn selectable_ids(&self) -> Vec<NodeId> {
        let open = self.open_group_contents();
        let brushes = node::brushes_by_layer(&self.tree.world)
            .into_iter()
            .filter(|(id, _, layer)| self.is_editable_on(*id, *layer, &open))
            .map(|(id, _, _)| id);
        let patches = node::patches_by_layer(&self.tree.world)
            .into_iter()
            .filter(|(id, _, layer)| self.is_editable_on(*id, *layer, &open))
            .map(|(id, _, _)| id);
        let layers: HashMap<NodeId, usize> = node::point_entities_by_layer(&self.tree.world)
            .into_iter()
            .map(|(id, _, layer)| (id, layer))
            .collect();
        let entities = self
            .entity_boxes()
            .into_iter()
            .filter(|entity| {
                layers
                    .get(&entity.node)
                    .is_some_and(|layer| self.is_editable_on(entity.node, *layer, &open))
            })
            .map(|entity| entity.node);
        brushes.chain(patches).chain(entities).collect()
    }

    /// Selects every selectable node that is not already selected.
    ///
    /// `invertNodeSelection`. The flat node model here has no partially selected parent
    /// to reason about, so this is the plain complement over what `select_all` would
    /// take.
    pub fn invert_selection(&mut self) {
        self.selection = self
            .selectable_ids()
            .into_iter()
            .filter(|id| !self.selection.contains(id))
            .collect();
        self.mark_selection_changed();
    }

    /// Whether every selected node is a brush, which is what the select-by-brush actions
    /// need. `Map::selection().hasOnlyBrushes()`.
    pub(super) fn selection_is_only_brushes(&self) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        let brush_ids: HashSet<NodeId> = node::brushes_with_ids(&self.tree.world)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        self.selection.iter().all(|id| brush_ids.contains(id))
    }

    /// Replaces a brush-only selection with every node those brushes reach, consuming the
    /// brushes in the process.
    ///
    /// `test` decides what "reach" means: touching for `selectTouchingNodes`, wholly
    /// containing for `selectContainedNodes`. Both delete the source brushes first, so
    /// the drawn brush is a throwaway lasso, and both fold the delete and the reselect
    /// into one undo step.
    fn select_by_brush(
        &mut self,
        touch: impl Fn(&Brush, &Brush) -> bool,
        reach_bounds: impl Fn(&Brush, &Bbox3d) -> bool,
    ) -> bool {
        let mut lasso = Vec::new();
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                lasso.push(brush);
            }
        });
        if lasso.is_empty() || lasso.len() != self.selection.len() {
            return false;
        }
        let targets = self.lasso_targets(&lasso, touch, reach_bounds);
        self.consume_lasso(targets)
    }

    /// Keep the query read-only so the lasso can borrow geometry from this tree.
    fn lasso_targets(
        &self,
        lasso: &[&Brush],
        touch: impl Fn(&Brush, &Brush) -> bool,
        reach_bounds: impl Fn(&Brush, &Bbox3d) -> bool,
    ) -> HashSet<NodeId> {
        let open = self.open_group_contents();
        let lasso = LassoIndex::new(lasso);
        let eligible =
            |id, layer| !self.selection.contains(&id) && self.is_editable_on(id, layer, &open);
        let mut targets = HashSet::default();
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            if eligible(id, layer) && lasso.any_near(&brush.bounds(), |source| touch(source, brush))
            {
                targets.insert(id);
            }
        });
        let mut consider = |id, bounds: Bbox3d| {
            if lasso.any_near(&bounds, |source| reach_bounds(source, &bounds)) {
                targets.insert(id);
            }
        };
        node::visit_patches(&self.tree.world, |id, patch, layer| {
            if eligible(id, layer) {
                if let Some(bounds) =
                    Bbox3d::merge_all(patch.control_points.iter().map(|p| p.position))
                {
                    consider(id, bounds);
                }
            }
        });
        node::visit_point_entities(&self.tree.world, |id, entity, layer| {
            if eligible(id, layer) {
                if let Some(b) = self.entity_box_of(id, entity) {
                    consider(id, b.bounds);
                }
            }
        });
        targets
    }

    fn consume_lasso(&mut self, targets: HashSet<NodeId>) -> bool {
        // Use the ordinary structural delete so Undo restores parents and order.
        if self.delete_selection() == 0 {
            return false;
        }
        self.selection = targets;
        self.mark_selection_changed();
        true
    }

    /// Selects every node the selected brushes touch, deleting the brushes.
    /// `selectTouchingNodes(map, true)`, bound to Ctrl+T.
    pub fn select_touching(&mut self) -> bool {
        self.select_by_brush(Brush::intersects, Brush::intersects_bbox)
    }

    /// Selects every node the selected brushes wholly contain, deleting the brushes.
    /// `selectContainedNodes(map, true)`, bound to Ctrl+E.
    pub fn select_inside(&mut self) -> bool {
        self.select_by_brush(Brush::contains_brush, Brush::contains_bbox)
    }

    /// Selects every node inside the selected brushes stretched the full height of the
    /// world along `axis`, deleting the brushes.
    ///
    /// `selectTouchingNodes(map, cameraAxis, true)` -- the 2D view's "Select Tall", where
    /// the drawn footprint is extruded along the axis the view looks down and everything
    /// it then contains is selected. `axis` is a world axis index, from the flat view the
    /// command was invoked in.
    pub fn select_tall(&mut self, axis: usize) -> bool {
        if !self.selection_is_only_brushes() || axis > 2 {
            return false;
        }

        let low = self.world_bounds.min[axis] + 1.0;
        let high = self.world_bounds.max[axis] - 1.0;
        let mut tall: Vec<Brush> = Vec::new();
        for (id, brush) in node::brushes_with_ids(&self.tree.world) {
            if !self.selection.contains(&id) {
                continue;
            }
            let mut points: Vec<Vec3d> = Vec::new();
            for mut vertex in brush.vertex_positions() {
                vertex[axis] = low;
                points.push(vertex);
                vertex[axis] = high;
                points.push(vertex);
            }
            let Ok(geometry) = Polyhedron::from_points(&points, f64::ALMOST_ZERO) else {
                return false;
            };
            tall.push(Brush::from_polyhedron(
                geometry,
                map_model::shapes::DEFAULT_MATERIAL,
            ));
        }

        let refs: Vec<_> = tall.iter().collect();
        let targets = self.lasso_targets(&refs, Brush::contains_brush, Brush::contains_bbox);
        self.consume_lasso(targets)
    }

    /// Extends the selection to every node sharing a container with something selected.
    ///
    /// `selectSiblingNodes`, bound to Ctrl+B: select one brush of a group and this takes
    /// the rest, or one brush on a layer and this takes the layer. A group beside it is
    /// taken as its contents. What is hidden or cannot be edited is left out.
    pub fn select_siblings(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.selection = self.beside(&self.selection);
        self.mark_selection_changed();
    }

    /// Everything editable that shares a container with one of `seeds`, the seeds
    /// included, from one walk of the tree. A group is listed as its contents, as a click
    /// on it selects them.
    fn beside(&self, seeds: &HashSet<NodeId>) -> HashSet<NodeId> {
        fn walk(nodes: &[Node], seeds: &HashSet<NodeId>, take: &mut dyn FnMut(NodeId)) {
            if nodes.iter().any(|node| seeds.contains(&node.id)) {
                for node in nodes {
                    match &node.kind {
                        NodeKind::Group(group) => contents(&group.children, take),
                        _ => take(node.id),
                    }
                }
            }
            for node in nodes {
                match &node.kind {
                    NodeKind::Group(group) => walk(&group.children, seeds, take),
                    NodeKind::Entity(entity) => walk(&entity.children, seeds, take),
                    _ => {}
                }
            }
        }
        // What `node::contents_of` lists for the group these are the children of.
        fn contents(nodes: &[Node], take: &mut dyn FnMut(NodeId)) {
            for node in nodes {
                match &node.kind {
                    NodeKind::Group(group) => contents(&group.children, take),
                    NodeKind::Entity(entity) => {
                        take(node.id);
                        contents(&entity.children, take);
                    }
                    _ => take(node.id),
                }
            }
        }

        let open = self.open_group_contents();
        let mut out = HashSet::default();
        for (index, layer) in self.tree.world.layers.iter().enumerate() {
            if self.layer_is_editable(index) {
                walk(&layer.children, seeds, &mut |id| {
                    if self.is_editable_on(id, index, &open) {
                        out.insert(id);
                    }
                });
            }
        }
        out
    }

    /// A double click on `hit`, or on empty space: `SelectionTool::mouseDoubleClick`.
    ///
    /// Shift and Alt take the faces connected to the clicked one in its plane, Shift alone
    /// every face of the brush, and Ctrl adds them to the face selection. A plain double
    /// click opens the closed group the hit is in, or selects everything sharing the hit's
    /// container -- its layer, group or brush entity -- added to the selection with Ctrl;
    /// with a group open, one on anything outside it, or on empty space, closes it.
    /// Returns whether anything changed.
    pub fn double_click(
        &mut self,
        hit: Option<Picked>,
        shift: bool,
        alt: bool,
        ctrl: bool,
    ) -> bool {
        if shift {
            let Some(face) = hit.and_then(|hit| {
                hit.face.map(|face| FaceRef {
                    node: hit.node,
                    face,
                })
            }) else {
                return false;
            };
            let faces = if alt {
                self.connected_coplanar_faces(face)
            } else {
                let count = self.brush(face.node).map_or(0, |brush| brush.faces().len());
                (0..count)
                    .map(|face_index| FaceRef {
                        node: face.node,
                        face: face_index,
                    })
                    .collect()
            };
            if !ctrl {
                self.selection.clear();
                self.face_selection.clear();
            } else {
                self.expand_selection_to_faces();
            }
            self.face_selection.extend(faces);
            self.mark_selection_changed();
            return true;
        }
        let Some(hit) = hit else {
            return self.close_group();
        };
        if let Some(group) = node::outermost_group_of(&self.tree.world, hit.node, self.open_group) {
            self.open_group = Some(group);
            self.selection.clear();
            self.face_selection.clear();
            self.mark_changed();
            return true;
        }
        let siblings = self.beside(&HashSet::from_iter([hit.node]));
        if ctrl {
            self.selection.extend(siblings);
        } else {
            self.selection = siblings;
        }
        self.face_selection.clear();
        self.mark_selection_changed();
        true
    }

    /// Every face that lies in the plane of `start` and can be reached from it across
    /// shared edges, on any editable brush: `collectConnectedCoplanarFaces`.
    pub fn connected_coplanar_faces(&self, start: FaceRef) -> Vec<FaceRef> {
        const EPSILON: f64 = 0.01;
        let Some(face) = self.face_at(start) else {
            return Vec::new();
        };
        let normal = face.normal();
        let distance = face.plane.distance;
        let open = self.open_group_contents();
        // Every coplanar face of an editable brush, with its edges.
        let mut candidates: Vec<(FaceRef, Vec<(Vec3d, Vec3d)>)> = Vec::new();
        for (id, brush, layer) in node::brushes_by_layer(&self.tree.world) {
            if !self.is_editable_on(id, layer, &open) {
                continue;
            }
            for index in 0..brush.geometry().face_count() {
                let Some(source) = brush.source_face_index(index) else {
                    continue;
                };
                if geometry_math::vec::length(brush.faces()[source].normal() - normal) > EPSILON {
                    continue;
                }
                let polygon = brush
                    .geometry()
                    .face_positions(map_model::polyhedron::FaceId(index as u32));
                if (geometry_math::vec::dot(normal, polygon[0]) - distance).abs() > EPSILON {
                    continue;
                }
                let edges = (0..polygon.len())
                    .map(|i| (polygon[i], polygon[(i + 1) % polygon.len()]))
                    .collect();
                candidates.push((
                    FaceRef {
                        node: id,
                        face: index,
                    },
                    edges,
                ));
            }
        }
        let Some(first) = candidates.iter().position(|(face, _)| *face == start) else {
            return vec![start];
        };
        let bounds: Vec<_> = candidates
            .iter()
            .map(|(_, edges)| {
                Bbox3d::merge_all(edges.iter().map(|(a, _)| *a)).expect("face polygon")
            })
            .collect();
        let index =
            super::bounds_index::BoundsIndex::build((0..candidates.len()).collect(), &|i| {
                bounds[i]
            });
        let mut near = Vec::new();
        let mut reached = vec![false; candidates.len()];
        reached[first] = true;
        let mut queue = vec![first];
        while let Some(at) = queue.pop() {
            near.clear();
            index.query(&bounds[at].expand(EPSILON), &mut near);
            for &other in &near {
                if reached[other] {
                    continue;
                }
                let touching = candidates[at].1.iter().any(|a| {
                    candidates[other]
                        .1
                        .iter()
                        .any(|b| segments_overlap(*a, *b, EPSILON))
                });
                if touching {
                    reached[other] = true;
                    queue.push(other);
                }
            }
        }
        candidates
            .into_iter()
            .zip(reached)
            .filter(|(_, reached)| *reached)
            .map(|((face, _), _)| face)
            .collect()
    }

    /// Selects every brush that wears the given material on any face.
    ///
    /// Selects brushes using a material, comparing names case-insensitively.
    pub fn select_brushes_with_material(&mut self, material: &str) {
        self.face_selection.clear();
        let open = self.open_group_contents();
        self.selection = node::brushes_by_layer(&self.tree.world)
            .into_iter()
            .filter(|(id, _, layer)| self.is_editable_on(*id, *layer, &open))
            .filter(|(_, brush, _)| {
                brush
                    .faces()
                    .iter()
                    .any(|face| face.material_name.eq_ignore_ascii_case(material))
            })
            .map(|(id, _, _)| id)
            .collect();
        self.mark_selection_changed();
    }

    /// Selects every *face* wearing the given material, `selectBrushFacesWithMaterial`.
    ///
    /// The other half of what the material browser offers: the brushes that use a
    /// material, or the faces that do. Selecting the faces is what lets the next command
    /// change only the surfaces that wear it and leave the rest of each brush alone.
    /// Returns how many faces were taken.
    pub fn select_faces_with_material(&mut self, material: &str) -> usize {
        self.selection.clear();
        self.face_selection.clear();
        let open = self.open_group_contents();
        for (id, brush, layer) in node::brushes_by_layer(&self.tree.world) {
            if !self.is_editable_on(id, layer, &open) {
                continue;
            }
            // A pick names a geometry face; the material lives on the brush's own face,
            // and the brush knows which is which.
            for index in 0..brush.geometry().face_count() {
                let wears = brush
                    .source_face_index(index)
                    .and_then(|source| brush.faces().get(source))
                    .is_some_and(|face| face.material_name.eq_ignore_ascii_case(material));
                if wears {
                    self.face_selection.insert(FaceRef {
                        node: id,
                        face: index,
                    });
                }
            }
        }
        self.mark_selection_changed();
        self.face_selection.len()
    }

    /// Returns the smallest box containing the selection, or `None` if nothing is
    /// selected.
    pub fn selection_bounds(&self) -> Option<Bbox3d> {
        if self.selection.is_empty() && self.face_selection.is_empty() {
            return None;
        }
        // For a single brush there is no need to collect patches, entity boxes
        // or a list of every other brush in the map.
        if self.selection.len() == 1 && self.face_selection.is_empty() {
            if let Some(brush) = self.selection.iter().next().and_then(|id| self.brush(*id)) {
                return Some(brush.bounds());
            }
        }
        // Face tool handles always belong to an already selected brush. Only
        // explicitly selected faces can extend these bounds independently.
        let mut faces_by_node: HashMap<NodeId, Vec<usize>> = HashMap::default();
        for face in &self.face_selection {
            faces_by_node.entry(face.node).or_default().push(face.face);
        }
        let mut polygon = Vec::new();
        let mut bounds: Option<Bbox3d> = None;
        let mut include = |b: Bbox3d| bounds = Some(bounds.map_or(b, |a| a.merged(&b)));
        let mut remaining = self.selection.len();
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                include(brush.bounds());
                remaining = remaining.saturating_sub(1);
            } else if let Some(faces) = faces_by_node.get(&id) {
                let geometry = brush.geometry();
                for &index in faces.iter().filter(|&&i| i < geometry.face_count()) {
                    geometry.face_positions_into(
                        map_model::polyhedron::FaceId(index as u32),
                        &mut polygon,
                    );
                    if let Some(b) = Bbox3d::merge_all(polygon.iter().copied()) {
                        include(b);
                    }
                }
            }
        });
        // Most drags only involve brushes. No patch or entity pass is needed then.
        if remaining != 0 {
            node::visit_patches(&self.tree.world, |id, patch, _| {
                if self.selection.contains(&id) {
                    if let Some(b) =
                        Bbox3d::merge_all(patch.control_points.iter().map(|p| p.position))
                    {
                        include(b);
                    }
                    remaining = remaining.saturating_sub(1);
                }
            });
        }
        if remaining != 0 {
            node::visit_point_entities(&self.tree.world, |id, entity, layer| {
                if self.selection.contains(&id) && self.node_is_drawn(id, layer) {
                    if let Some(b) = self.entity_box_of(id, entity) {
                        include(b.bounds);
                    }
                }
            });
        }
        bounds
    }

    /// [`Document::selection_bounds`] for the views, which ask several times a frame:
    /// worked out once per revision. An edit that is not marked yet needs the other one.
    pub fn shown_selection_bounds(&self) -> Option<Bbox3d> {
        match self.shown_selection_bounds.get() {
            Some((revision, bounds)) if revision == self.revision => bounds,
            _ => {
                let bounds = self.selection_bounds();
                self.shown_selection_bounds
                    .set(Some((self.revision, bounds)));
                bounds
            }
        }
    }

    /// Returns what the given ray hits first, whether a brush or a point entity.
    pub fn pick(&self, ray: &Ray3d) -> Option<Picked> {
        self.pick_first(ray, |_| true, None)
    }

    /// Hits selected geometry even when an unselected object is in front of it.
    pub fn pick_selected(&self, ray: &Ray3d) -> Option<Picked> {
        self.pick_first(ray, |id| self.is_selected(id), None)
    }

    /// In a flat view, prefer the smallest projected area, then the nearest hit.
    pub fn pick_flat(&self, ray: &Ray3d) -> Option<Picked> {
        self.pick_first(ray, |_| true, Some(flat_axis(ray)))
    }

    /// Same priorities among selected objects alone.
    pub fn pick_selected_flat(&self, ray: &Ray3d) -> Option<Picked> {
        self.pick_first(ray, |id| self.is_selected(id), Some(flat_axis(ray)))
    }

    fn hit_order((a, size_a): &(Picked, f64), (b, size_b): &(Picked, f64)) -> std::cmp::Ordering {
        size_a
            .total_cmp(size_b)
            .then(a.distance.total_cmp(&b.distance))
    }

    // Ordinary pointer motion only needs one hit. Keep the first on ties,
    // just as the stable sort for drill selection does.
    fn pick_first(
        &self,
        ray: &Ray3d,
        accepts: impl Fn(NodeId) -> bool,
        by_size: Option<usize>,
    ) -> Option<Picked> {
        let mut best = None;
        let offset = self.visit_hits(ray, accepts, by_size, |hit| {
            if best
                .as_ref()
                .is_none_or(|old| Self::hit_order(&hit, old).is_lt())
            {
                best = Some(hit);
            }
        });
        best.map(|(mut hit, _)| {
            hit.distance += offset;
            hit
        })
    }

    fn pick_matching(
        &self,
        ray: &Ray3d,
        accepts: impl Fn(NodeId) -> bool,
        by_size: Option<usize>,
    ) -> Vec<Picked> {
        let mut hits = Vec::new();
        let offset = self.visit_hits(ray, accepts, by_size, |hit| hits.push(hit));
        hits.sort_by(Self::hit_order);
        hits.into_iter()
            .map(|(mut hit, _)| {
                hit.distance += offset;
                hit
            })
            .collect()
    }

    /// Offer visible hits in tree order within each type. Return the section offset
    /// separately to preserve the original distance ordering before rounding.
    fn visit_hits(
        &self,
        ray: &Ray3d,
        accepts: impl Fn(NodeId) -> bool,
        by_size: Option<usize>,
        mut offer: impl FnMut((Picked, f64)),
    ) -> f64 {
        let section = if by_size.is_none() {
            self.pick_section.get()
        } else {
            Default::default()
        };
        let Some(visible_ray) = section.clip_ray(ray) else {
            return 0.0;
        };
        let ray = &visible_ray.ray;
        // How big a hit looks along the flat view's axis; nothing to sort by in 3D.
        let looks = |area: &dyn Fn(usize) -> f64| by_size.map_or(0.0, area);
        // A hidden layer cannot be seen and a locked one cannot be changed, so neither is
        // what a click meant; the same for something hidden by "Hide", and for anything
        // outside a group that is open.
        let open = self.open_group_contents();
        let candidates = self.pick_candidates(ray);
        let editable = |(node, layer, _): &(&Node, usize, Bbox3d)| {
            self.is_editable_on(node.id, *layer, &open) && accepts(node.id)
        };
        let mut picker = pick::BrushPicker::default();
        let brushes = candidates.iter().filter_map(|entry| {
            let brush = entry.0.as_brush()?;
            if !editable(entry) {
                return None;
            }
            let id = entry.0.id;
            let hit = picker.pick(id, brush, ray)?;
            let size = by_size.map_or(0.0, |axis| picker.hit_area(brush, hit.face, axis));
            let picked = Picked {
                node: hit.node,
                face: Some(hit.face),
                distance: hit.distance,
            };
            Some((picked, size))
        });

        // A point entity is picked by the same box used to draw it.
        let entities = candidates.iter().filter_map(|entry| {
            let (node, _, bounds) = entry;
            if !matches!(node.kind, super::NodeKind::Entity(_)) || !editable(entry) {
                return None;
            }
            let distance = geometry_math::intersection::intersect_ray_bbox(ray, bounds)?;
            let picked = Picked {
                node: node.id,
                face: None,
                distance,
            };
            Some((
                picked,
                looks(&|axis| pick::projected_box_area(bounds, axis)),
            ))
        });

        // The broad phase checked the control bounds. Pick the actual curved surface.
        let patches = candidates.iter().filter_map(|entry| {
            let super::NodeKind::Patch(patch) = &entry.0.kind else {
                return None;
            };
            if !editable(entry) {
                return None;
            }
            let id = entry.0.id;
            let triangles = map_model::patch_mesh::tessellate(
                patch,
                map_model::patch_mesh::DEFAULT_SUBDIVISIONS,
            );
            let distance = triangles
                .iter()
                .filter_map(|triangle| {
                    geometry_math::intersection::intersect_ray_triangle(
                        ray,
                        triangle.positions[0],
                        triangle.positions[1],
                        triangle.positions[2],
                    )
                })
                .min_by(|a, b| a.total_cmp(b))?;
            let size = looks(&|axis| {
                Bbox3d::merge_all(triangles.iter().flat_map(|t| t.positions))
                    .map_or(0.0, |bounds| pick::projected_box_area(&bounds, axis))
            });
            let picked = Picked {
                node: id,
                face: None,
                distance,
            };
            Some((picked, size))
        });

        for hit in brushes.chain(entities).chain(patches) {
            if hit.0.distance <= visible_ray.length {
                offer(hit);
            }
        }
        visible_ray.offset
    }

    /// Ctrl and the wheel: the selection moves to the next thing under the pointer along
    /// `ray`, or the one before going back (`SelectionTool::drillSelection`). What is in a
    /// closed group counts as the group. Hits are in depth order, or in a flat view by how
    /// small they look. Returns whether the selection changed.
    pub fn drill_selection(&mut self, ray: &Ray3d, forward: bool, flat: bool) -> bool {
        let hits = self.pick_matching(ray, |_| true, flat.then(|| flat_axis(ray)));
        // Each hit as what a click on it selects, the same group once.
        let mut targets: Vec<Vec<NodeId>> = Vec::new();
        for hit in hits {
            let mut target = self.selection_for(hit.node);
            target.sort();
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        if !forward {
            targets.reverse();
        }
        let Some(first) = targets
            .iter()
            .position(|target| target.iter().all(|id| self.selection.contains(id)))
        else {
            return false;
        };
        let Some(next) = targets.get(first + 1) else {
            return false;
        };
        for id in &targets[first] {
            self.selection.remove(id);
        }
        self.selection.extend(next.iter().copied());
        self.mark_selection_changed();
        true
    }
}

/// The axis a flat view looks along: the ray's largest component.
fn flat_axis(ray: &Ray3d) -> usize {
    let d = ray.direction;
    (0..3)
        .max_by(|a, b| d[*a].abs().total_cmp(&d[*b].abs()))
        .unwrap_or(2)
}

/// Whether two segments lie on one line and share more than a point:
/// `vm::segments_overlap`.
pub(super) fn segments_overlap(a: (Vec3d, Vec3d), b: (Vec3d, Vec3d), epsilon: f64) -> bool {
    use geometry_math::vec;
    let along = a.1 - a.0;
    let length = vec::length(along);
    if length <= epsilon {
        return false;
    }
    let direction = along / length;
    // Both ends of `b` on `a`'s line.
    let off_line = |p: Vec3d| {
        let t = vec::dot(p - a.0, direction);
        vec::length(p - (a.0 + direction * t))
    };
    if off_line(b.0) > epsilon || off_line(b.1) > epsilon {
        return false;
    }
    let (s0, s1) = (
        vec::dot(b.0 - a.0, direction),
        vec::dot(b.1 - a.0, direction),
    );
    let (low, high) = (s0.min(s1), s0.max(s1));
    high.min(length) - low.max(0.0) > epsilon
}

/// The lasso brushes in order along one axis, so that a node is tested only against the
/// ones whose bounds it meets.
struct LassoIndex<'a> {
    axis: usize,
    /// Sorted by the low end along the axis.
    brushes: Vec<(Bbox3d, &'a Brush)>,
    /// The furthest high end along the axis among the brushes up to and with this one.
    reach: Vec<f64>,
}

impl<'a> LassoIndex<'a> {
    /// The point tests allow a small distance outside the planes, which at a sharp edge
    /// is a larger one outside the bounds.
    const MARGIN: f64 = 1.0;

    fn new(lasso: &[&'a Brush]) -> Self {
        let mut brushes: Vec<_> = lasso
            .iter()
            .map(|brush| (brush.bounds().expand(Self::MARGIN), *brush))
            .collect();
        let spread = |axis: usize| {
            let ends = brushes.iter().map(|(bounds, _)| bounds.min[axis]);
            let (low, high) = ends.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| {
                (low.min(at), high.max(at))
            });
            high - low
        };
        let axis = (0..3)
            .max_by(|&a, &b| spread(a).total_cmp(&spread(b)))
            .unwrap_or(0);
        brushes.sort_by(|(a, _), (b, _)| a.min[axis].total_cmp(&b.min[axis]));
        let reach = brushes
            .iter()
            .scan(f64::NEG_INFINITY, |furthest, (bounds, _)| {
                *furthest = furthest.max(bounds.max[axis]);
                Some(*furthest)
            })
            .collect();
        Self {
            axis,
            brushes,
            reach,
        }
    }

    /// Whether `test` holds for one of the brushes whose bounds meet the given ones.
    fn any_near(&self, bounds: &Bbox3d, test: impl Fn(&Brush) -> bool) -> bool {
        let end = self
            .brushes
            .partition_point(|(b, _)| b.min[self.axis] <= bounds.max[self.axis]);
        (0..end)
            .rev()
            .take_while(|&at| self.reach[at] >= bounds.min[self.axis])
            .any(|at| {
                let (near, brush) = &self.brushes[at];
                near.intersects(bounds) && test(brush)
            })
    }
}

#[cfg(test)]
mod pick_order_tests {
    use super::*;
    #[test]
    fn closest_matches_drill_order_including_ties_and_selection() {
        let mut doc = Document::new(Default::default());
        let make = |size: f64| {
            map_model::shapes::create_cuboid(
                &doc.world_bounds(),
                &Bbox3d::from_scalars(-size, size),
                "stone",
            )
            .unwrap()
        };
        let boxes = vec![make(32.0), make(8.0), make(8.0)];
        doc.add_brushes(boxes);
        let ray = Ray3d::new(Vec3d::new(0.0, 0.0, 100.0), Vec3d::new(0.0, 0.0, -1.0));
        let three = doc.pick_matching(&ray, |_| true, None);
        let flat = doc.pick_matching(&ray, |_| true, Some(2));
        assert_eq!(three.len(), 3);
        assert_ne!(three[0].node, flat[0].node);
        assert_eq!(doc.pick(&ray), Some(three[0]));
        assert_eq!(doc.pick_flat(&ray), Some(flat[0]));
        doc.select_only(three[2].node);
        assert_eq!(doc.pick_selected(&ray), Some(three[2]));
        assert_eq!(doc.pick_selected_flat(&ray), Some(three[2]));
    }
}
