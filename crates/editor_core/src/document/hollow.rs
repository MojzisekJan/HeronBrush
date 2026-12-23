use super::*;
impl Document {
    /// Atomic replacement which retains each brush's immediate parent and first ID.
    pub(super) fn replace_geometry_in_place(
        &mut self,
        replacements: HashMap<NodeId, Vec<Brush>>,
    ) -> bool {
        self.replace_brushes(replacements, false).is_some()
    }

    /// Sculpting with an empty selection continues to reach everything. Otherwise
    /// retain the untouched selection along with all pieces of the affected brushes.
    /// Returns the ids of the brushes that took the old ones' place.
    pub(super) fn replace_sculpt_geometry(
        &mut self,
        replacements: HashMap<NodeId, Vec<Brush>>,
    ) -> Option<Vec<NodeId>> {
        self.replace_brushes(replacements, true)
    }

    fn replace_brushes(
        &mut self,
        mut replacements: HashMap<NodeId, Vec<Brush>>,
        preserve_selection: bool,
    ) -> Option<Vec<NodeId>> {
        if replacements.is_empty() {
            return None;
        }
        let mut pieces = Vec::with_capacity(replacements.len());
        let select_pieces = !preserve_selection || !self.selection.is_empty();
        let mut selected = HashSet::default();
        if select_pieces {
            selected.reserve(replacements.len());
            if preserve_selection {
                selected.extend(
                    self.selection
                        .iter()
                        .copied()
                        .filter(|id| !replacements.contains_key(id)),
                );
            }
        }
        let edit = if replacements.values().all(|brushes| brushes.len() == 1) {
            // A deformation doesn't need a copy of the containing group. Visit the
            // tree once, even when every brush in a large selection is replaced.
            let mut before = Vec::with_capacity(replacements.len());
            let mut after = Vec::with_capacity(replacements.len());
            node::visit_brushes(&self.tree.world, |id, original, _| {
                if let Some(mut changed) = replacements.remove(&id) {
                    pieces.push(id);
                    if select_pieces {
                        selected.insert(id);
                    }
                    before.push(brush_node(id, original.clone()));
                    after.push(brush_node(id, changed.pop().expect("single deformation")));
                }
            });
            if !replacements.is_empty() || after.is_empty() {
                return None;
            }
            Edit::Changed { before, after }
        } else {
            // Use the same order-preserving rewrite as the other structural edits.
            let nodes = replacements
                .into_iter()
                .map(|(id, brushes)| {
                    let copies = brushes
                        .into_iter()
                        .enumerate()
                        .map(|(i, b)| {
                            let child = if i == 0 { id } else { NodeId::next() };
                            pieces.push(child);
                            if select_pieces {
                                selected.insert(child);
                            }
                            brush_node(child, b)
                        })
                        .collect();
                    (id, copies)
                })
                .collect();
            self.object_replacement_edit(&nodes, None)?
        };
        if !self.apply_and_record(edit) {
            return None;
        }
        if self.selection != selected || !self.face_selection.is_empty() {
            self.selection = selected;
            self.face_selection.clear();
            // The edit already invalidated the views and queued a redraw. They
            // will read the final selection after this mutable borrow ends.
            self.edges_stale_selected_only.set(false);
            self.remember_selection_bounds();
        }
        Some(pieces)
    }

    pub fn hollow_selection_options(
        &mut self,
        thickness: f64,
        direction: map_model::hollow::Direction,
        open_faces: &[FaceRef],
        join_convex: bool,
    ) -> Result<usize, String> {
        if self.in_transaction() {
            return Err("Finish the current drag first.".into());
        }
        let mut openings = HashMap::<NodeId, Vec<usize>>::default();
        for face in open_faces {
            openings.entry(face.node).or_default().push(face.face);
        }
        let open_group = self.open_group_contents();
        let mut selected = Vec::new();
        let mut valid = 0;
        let mut editable = true;
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            let open = openings.get_mut(&id);
            if self.selection.contains(&id) || open.is_some() {
                if let Some(indices) = open {
                    // FaceRef addresses the visible polyhedron. The shell's planes
                    // use the original face list, which can be ordered differently.
                    for index in indices {
                        if let Some(source) = brush.source_face_index(*index) {
                            *index = source;
                            valid += 1;
                        }
                    }
                }
                editable &= self.is_editable_on(id, layer, &open_group);
                selected.push((id, brush));
            }
        });
        if valid != open_faces.len() {
            return Err("A selected opening no longer names a visible brush face.".into());
        }
        if selected.is_empty() {
            return Err("Select brushes to hollow.".into());
        }
        if !editable {
            return Err("Every selected brush must be editable.".into());
        }
        let count = selected.len();
        let mut changes = HashMap::default();
        if join_convex && selected.len() > 1 {
            if !open_faces.is_empty() {
                return Err("Open faces individually, or join the solid first.".into());
            }
            // Joining is explicit and must preserve both volume and parent semantics.
            if selected.len() != 2 || self.corner_parent([selected[0].0, selected[1].0]).is_none() {
                return Err("Join-shell mode currently requires two brushes with the same immediate parent.".into());
            }
            let points: Vec<_> = selected
                .iter()
                .flat_map(|(_, b)| b.vertex_positions())
                .collect();
            let hull = Polyhedron::from_points(&points, 1e-7)
                .map_err(|_| "The selected solid cannot be merged.")?;
            let attrs: Vec<_> = selected
                .iter()
                .flat_map(|(_, b)| b.faces().iter().cloned())
                .collect();
            let merged = Brush::from_polyhedron(hull, &self.current_material)
                .with_face_attributes_from(&attrs);
            // Material transfer alone does not carry paint/PBR/visibility. Select
            // the same coplanar source style before the new shell is cut from it.
            let styled: Vec<_> = merged
                .faces()
                .iter()
                .map(|face| {
                    let source = attrs
                        .iter()
                        .filter(|f| {
                            vec::length(f.normal() - face.normal()) < 1e-7
                                && (f.plane.distance - face.plane.distance).abs() < 1e-7
                        })
                        .max_by(|a, b| {
                            let area = |f: &map_model::brush_face::BrushFace| {
                                vec::length(vec::cross(
                                    f.points[1] - f.points[0],
                                    f.points[2] - f.points[0],
                                ))
                            };
                            area(a).total_cmp(&area(b))
                        })
                        .or_else(|| {
                            attrs.iter().max_by(|a, b| {
                                vec::dot(a.normal(), face.normal())
                                    .total_cmp(&vec::dot(b.normal(), face.normal()))
                            })
                        })
                        .unwrap();
                    let mut result = face.clone();
                    result.color = source.color.clone();
                    result.surface_material = source.surface_material;
                    result.export_hidden = source.export_hidden;
                    result.line = source.line;
                    result
                })
                .collect();
            let merged = merged.with_owned_face_attributes(styled).unwrap();
            let mut uncovered = vec![merged.clone()];
            for (_, brush) in &selected {
                uncovered = uncovered
                    .into_iter()
                    .flat_map(|fragment| csg::subtract(&fragment, brush))
                    .collect();
            }
            if uncovered.iter().map(Brush::volume).sum::<f64>() > merged.volume().max(1.0) * 1e-7 {
                return Err(
                    "The joined selection must enclose a convex solid without gaps.".into(),
                );
            }
            changes.insert(
                selected[0].0,
                map_model::hollow::shell(&merged, &self.world_bounds, thickness, direction, &[])?,
            );
            changes.insert(selected[1].0, Vec::new());
        } else {
            for (id, brush) in &selected {
                let open = openings.get(id).map(Vec::as_slice).unwrap_or_default();
                changes.insert(
                    *id,
                    map_model::hollow::shell(
                        brush,
                        &self.world_bounds,
                        thickness,
                        direction,
                        open,
                    )?,
                );
            }
        }
        if direction != map_model::hollow::Direction::Inward && count > 1 {
            let mut walls: Vec<_> = changes
                .iter()
                .flat_map(|(id, brushes)| {
                    brushes
                        .iter()
                        .map(move |brush| (*id, brush, brush.bounds()))
                })
                .collect();
            walls.sort_by(|a, b| a.2.min[0].total_cmp(&b.2.min[0]));
            for (i, (id, a, aa)) in walls.iter().enumerate() {
                for (other, b, bb) in walls.iter().skip(i + 1) {
                    if bb.min[0] >= aa.max[0] - 1e-6 {
                        break;
                    }
                    if id == other
                        || (1..3).any(|axis| {
                            aa.max[axis].min(bb.max[axis]) - aa.min[axis].max(bb.min[axis]) <= 1e-6
                        })
                    {
                        continue;
                    }
                    if csg::intersect(a, b).is_some_and(|overlap| {
                        overlap.volume() > a.volume().min(b.volume()).max(1.0) * 1e-7
                    }) {
                        return Err("The expanded shells intersect. Use a joined convex pair, open the connection after merging, or choose inward thickness.".into());
                    }
                }
            }
        }
        if !self.replace_geometry_in_place(changes) {
            return Err("The shell could not be applied.".into());
        }
        Ok(count)
    }
}
