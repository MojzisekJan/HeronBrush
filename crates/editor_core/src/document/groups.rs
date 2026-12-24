//! Document operations for groups.

use super::{
    deep_renumber, identity_transformation, mat_ext, node, parse_transformation,
    preserve_protected_properties, transform_node, translate_paste, Document, Edit, EntityNode,
    Group, HashMap, HashSet, Mat4x4d, Node, NodeId, NodeKind, Vec3d,
};

impl Document {
    // This is the linked-group machinery itself, so no propagation pass
    // should run on top of it.
    pub(super) fn apply_group_edit(&mut self, edit: Edit) -> bool {
        if !self.fits_session(&edit) {
            return false;
        }
        self.apply(&edit);
        self.record_edit(edit)
    }

    /// Makes a group out of the selection.
    ///
    /// `groupSelectedNodes`. Returns the group's id. What was selected stays selected: the
    /// objects are the same objects, only what they hang from has changed.
    ///
    /// Selecting a group selects its contents, so editing operations can use the same selection
    /// representation for grouped and ungrouped objects.
    pub fn group_selection(&mut self, name: impl Into<String>) -> Option<NodeId> {
        if self.selection.is_empty() {
            return None;
        }
        let parent = self
            .open_group
            .and_then(|id| node::find_node(&self.tree.world, id))
            .cloned();
        let mut by_layer = Vec::new();
        let members = if let Some(Node {
            kind: NodeKind::Group(group),
            ..
        }) = &parent
        {
            group
                .children
                .iter()
                .filter(|n| wholly_selected(n, &self.selection))
                .cloned()
                .collect::<Vec<_>>()
        } else {
            for (index, layer) in self.tree.world.layers.iter().enumerate() {
                let taken: Vec<_> = layer
                    .children
                    .iter()
                    .filter(|n| wholly_selected(n, &self.selection))
                    .cloned()
                    .collect();
                if !taken.is_empty() {
                    by_layer.push((index, taken));
                }
            }
            by_layer
                .iter()
                .flat_map(|(_, nodes)| nodes.iter().cloned())
                .collect()
        };
        if members.is_empty() {
            return None;
        }
        let member_ids: HashSet<_> = members.iter().map(|n| n.id).collect();
        let group = Node::new(NodeKind::Group(Group {
            id: self.fresh_id(),
            name: name.into(),
            linked_group_id: None,
            transformation: None,
            children: members,
        }));
        let group_id = group.id;
        if let Some(before) = parent {
            let mut after = before.clone();
            let NodeKind::Group(g) = &mut after.kind else {
                return None;
            };
            let position = g.children.iter().position(|n| member_ids.contains(&n.id))?;
            g.children.retain(|n| !member_ids.contains(&n.id));
            g.children.insert(position, group);
            if !self.apply_and_record(Edit::Changed {
                before: vec![before],
                after: vec![after],
            }) {
                return None;
            }
        } else {
            let mut parts = Vec::new();
            for (layer, nodes) in by_layer {
                let before: Vec<_> = self.tree.world.layers[layer]
                    .children
                    .iter()
                    .map(|n| n.id)
                    .collect();
                let after = before
                    .iter()
                    .copied()
                    .filter(|id| !member_ids.contains(id))
                    .collect();
                // Undo restores the original layer order after the members return.
                parts.push(Edit::Reordered {
                    layer,
                    before,
                    after,
                });
                parts.push(Edit::Removed { layer, nodes });
            }
            parts.push(Edit::Added {
                layer: self.current_layer().min(self.tree.world.layers.len() - 1),
                nodes: vec![group],
            });
            if !self.apply_and_record(Edit::Batch(parts)) {
                return None;
            }
        }
        self.selection = node::contents_of(&self.tree.world, group_id)
            .into_iter()
            .collect();
        self.face_selection.clear();
        self.mark_changed();
        Some(group_id)
    }

    /// Turns the selected brushes into an entity of the given class.
    ///
    /// `createBrushEntity`: a door, a platform or a trigger is brushes with a classname on
    /// them. The brushes stay selected, since what was just made is what is being worked
    /// on. Returns the entity's id.
    ///
    /// When all selected brushes share an entity, its properties are retained. A partial
    /// selection creates a separate owner while unselected siblings keep their class.
    pub fn create_brush_entity(&mut self, classname: &str) -> Option<NodeId> {
        let mut selected = self.selection.clone();
        for (id, entity) in node::entities_with_ids(&self.tree.world) {
            if selected.contains(&id) {
                selected.extend(entity.children.iter().map(|n| n.id));
            }
        }
        fn collect(nodes: &[Node], selected: &HashSet<NodeId>, out: &mut Vec<Node>) {
            for node in nodes {
                match &node.kind {
                    NodeKind::Brush(_) | NodeKind::Patch(_) if selected.contains(&node.id) => {
                        out.push(node.clone())
                    }
                    NodeKind::Group(group) => collect(&group.children, selected, out),
                    NodeKind::Entity(entity) => collect(&entity.children, selected, out),
                    NodeKind::Layer(layer) => collect(&layer.children, selected, out),
                    _ => {}
                }
            }
        }
        let mut taken = Vec::new();
        for layer in &self.tree.world.layers {
            collect(&layer.children, &selected, &mut taken);
        }
        let first = taken.first()?.id;
        let (layer, scope) = self.object_scope(first)?;
        let parent = self.open_group.or_else(|| {
            scope.filter(|parent| {
                let members = super::ids_under(std::slice::from_ref(
                    node::find_node(&self.tree.world, *parent).expect("scope exists"),
                ));
                taken.iter().all(|node| members.contains(&node.id))
            })
        });
        let owners: HashMap<_, _> = node::entities_with_ids(&self.tree.world)
            .into_iter()
            .flat_map(|(id, entity)| {
                entity
                    .children
                    .iter()
                    .map(move |child| (child.id, (id, entity)))
            })
            .collect();
        let common = owners.get(&first).filter(|(owner, _)| {
            taken.iter().all(|node| {
                owners
                    .get(&node.id)
                    .is_some_and(|(other, _)| other == owner)
            })
        });
        let selected: HashSet<_> = taken.iter().map(|node| node.id).collect();
        let mut entity = EntityNode {
            properties: common
                .map(|(_, entity)| entity.properties.clone())
                .unwrap_or_default(),
            children: taken,
        };
        entity.set_property(map_model::entity_properties::keys::CLASSNAME, classname);
        for (key, value) in self.new_entity_defaults(classname) {
            entity.set_property(&key, value);
        }
        let entity = Node::new(NodeKind::Entity(entity));
        let id = entity.id;
        let replacements = selected.iter().map(|id| (*id, Vec::new())).collect();
        let edit = if let Some(parent) = parent {
            self.object_replacement_edit(&replacements, Some((parent, vec![entity])))?
        } else {
            Edit::Batch(vec![
                self.object_replacement_edit(&replacements, None)?,
                Edit::Added {
                    layer,
                    nodes: vec![entity],
                },
            ])
        };
        if !self.apply_object_edit(edit) {
            return None;
        }
        self.selection = selected;
        self.face_selection.clear();
        self.mark_changed();
        Some(id)
    }

    /// Takes apart every group whose contents are entirely selected.
    ///
    /// `ungroupSelectedNodes`. Returns how many groups were dissolved. What was in them
    /// stays selected, which is what makes ungrouping and regrouping a way of changing a
    /// group's membership.
    pub fn ungroup_selection(&mut self) -> usize {
        // Only groups directly in the current editing scope dissolve. Recursively
        // dissolving their selected descendants duplicates nested groups and brushes.
        let parent = self
            .open_group
            .and_then(|id| node::find_node(&self.tree.world, id))
            .cloned();
        let mut by_layer = Vec::new();
        let groups = if let Some(Node {
            kind: NodeKind::Group(g),
            ..
        }) = &parent
        {
            g.children
                .iter()
                .filter(|n| {
                    matches!(n.kind, NodeKind::Group(_)) && wholly_selected(n, &self.selection)
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            for (layer, contents) in self.tree.world.layers.iter().enumerate() {
                let taken: Vec<_> = contents
                    .children
                    .iter()
                    .filter(|n| {
                        matches!(n.kind, NodeKind::Group(_)) && wholly_selected(n, &self.selection)
                    })
                    .cloned()
                    .collect();
                if !taken.is_empty() {
                    by_layer.push((layer, taken));
                }
            }
            by_layer
                .iter()
                .flat_map(|(_, nodes)| nodes.iter().cloned())
                .collect()
        };
        if groups.is_empty() {
            return 0;
        }
        let count = groups.len();
        let dissolving: HashSet<_> = groups.iter().map(|n| n.id).collect();
        let mut selected = HashSet::default();
        for group in &groups {
            if let NodeKind::Group(group) = &group.kind {
                selected.extend(node::contents_in(&group.children));
            }
        }
        if let Some(before) = parent {
            let mut after = before.clone();
            let NodeKind::Group(g) = &mut after.kind else {
                return 0;
            };
            g.children = std::mem::take(&mut g.children)
                .into_iter()
                .flat_map(|n| {
                    if dissolving.contains(&n.id) {
                        match n.kind {
                            NodeKind::Group(g) => g.children,
                            _ => unreachable!(),
                        }
                    } else {
                        vec![n]
                    }
                })
                .collect();
            if !self.apply_and_record(Edit::Changed {
                before: vec![before],
                after: vec![after],
            }) {
                return 0;
            }
        } else {
            let mut parts = Vec::new();
            for (layer, groups) in by_layer {
                let before: Vec<_> = self.tree.world.layers[layer]
                    .children
                    .iter()
                    .map(|n| n.id)
                    .collect();
                let after = before
                    .iter()
                    .copied()
                    .filter(|id| !dissolving.contains(id))
                    .collect();
                parts.push(Edit::Reordered {
                    layer,
                    before,
                    after,
                });
                let children: Vec<_> = groups
                    .iter()
                    .flat_map(|n| match &n.kind {
                        NodeKind::Group(g) => g.children.iter().cloned(),
                        _ => unreachable!(),
                    })
                    .collect();
                parts.push(Edit::Removed {
                    layer,
                    nodes: groups,
                });
                parts.push(Edit::Added {
                    layer,
                    nodes: children,
                });
            }
            if !self.apply_and_record(Edit::Batch(parts)) {
                return 0;
            }
        }
        self.selection = selected;
        self.face_selection.clear();
        self.mark_changed();
        count
    }

    /// Folds every selected group into one. `mergeSelectedGroupsWithGroup`: the contents
    /// of the others move into the last group in document order and the emptied groups go,
    /// in one undo step. Returns how many groups were folded in, or 0 if there are fewer
    /// than two, or any of them is linked (merging would break the link sets).
    pub fn merge_selected_groups(&mut self) -> usize {
        // A selected container and its own descendants must never both be operands.
        // Match the scope of ungroup_selection, keeping siblings in tree order.
        let mut groups = Vec::new();
        let selected =
            |n: &&Node| matches!(n.kind, NodeKind::Group(_)) && wholly_selected(n, &self.selection);
        if let Some(parent) = self.open_group {
            let Some(Node {
                kind: NodeKind::Group(group),
                ..
            }) = node::find_node(&self.tree.world, parent)
            else {
                return 0;
            };
            groups.extend(group.children.iter().filter(selected));
        } else {
            for layer in &self.tree.world.layers {
                groups.extend(layer.children.iter().filter(selected));
            }
        }
        if groups.len() < 2
            || groups
                .iter()
                .any(|node| matches!(&node.kind,NodeKind::Group(g) if g.linked_group_id.is_some()))
        {
            return 0;
        }
        let target = groups.pop().unwrap().id;
        let mut replacements = HashMap::default();
        let mut incoming = Vec::new();
        for group in groups {
            let NodeKind::Group(g) = &group.kind else {
                unreachable!()
            };
            incoming.extend(g.children.iter().cloned());
            replacements.insert(group.id, Vec::new());
        }
        // Keep the original layer order for Undo, including any unselected siblings.
        let Some(edit) = self.object_replacement_edit(&replacements, Some((target, incoming)))
        else {
            return 0;
        };
        if !self.apply_object_edit(edit) {
            return 0;
        }
        self.selection = node::contents_of(&self.tree.world, target)
            .into_iter()
            .collect();
        self.face_selection.clear();
        self.mark_selection_changed();
        replacements.len()
    }

    /// The groups whose every descendant is in the selection -- what the group commands
    /// act on, since the selection here holds member ids, never a group's own.
    fn fully_selected_group_ids(&self) -> Vec<NodeId> {
        let selected = &self.selection;
        node::groups_with_contents(&self.tree.world)
            .into_iter()
            .filter(|entry| {
                !entry.contents.is_empty() && entry.contents.iter().all(|c| selected.contains(c))
            })
            .map(|entry| entry.id)
            .collect()
    }

    /// The link ids of the given groups.
    fn link_ids_of(&self, groups: &[NodeId]) -> HashSet<String> {
        groups
            .iter()
            .filter_map(|id| node::find_node(&self.tree.world, *id))
            .filter_map(|node| match &node.kind {
                NodeKind::Group(group) => group.linked_group_id.clone(),
                _ => None,
            })
            .collect()
    }

    /// Renames every group whose contents are entirely selected, and every group linked
    /// to one, in one undo step.
    ///
    /// Linked copies share a name, so renaming one renames the set.
    pub fn rename_selected_groups(&mut self, name: &str) -> usize {
        let name = name.trim();
        if name.is_empty() {
            return 0;
        }
        let fully_selected = self.fully_selected_group_ids();
        let link_ids = self.link_ids_of(&fully_selected);

        let mut before = Vec::new();
        let mut after = Vec::new();
        for (id, group) in node::groups_with_ids(&self.tree.world) {
            let in_set = fully_selected.contains(&id)
                || group
                    .linked_group_id
                    .as_ref()
                    .is_some_and(|link| link_ids.contains(link));
            if !in_set || group.name == name {
                continue;
            }
            before.push(
                node::find_node(&self.tree.world, id)
                    .expect("the group was just listed")
                    .clone(),
            );
            let mut renamed = group.clone();
            renamed.name = name.to_string();
            after.push(Node {
                id,
                kind: NodeKind::Group(renamed),
            });
        }

        if after.is_empty() {
            return 0;
        }
        let count = after.len();
        if !self.apply_and_record(Edit::Changed { before, after }) {
            return 0;
        }
        count
    }

    /// Extends the selection to every member of every linked set a fully-selected group
    /// belongs to. `selectLinkedGroups` / "Select Linked Groups".
    pub fn select_linked_groups(&mut self) {
        let chosen = self.fully_selected_group_ids();
        let links = self.link_ids_of(&chosen);
        if links.is_empty() {
            return;
        }
        let mut result = self.selection.clone();
        for (link, members) in self.linked_sets() {
            if !links.contains(&link) {
                continue;
            }
            for member in members {
                result.extend(node::contents_of(&self.tree.world, member));
            }
        }
        self.selection = result;
        self.mark_changed();
    }

    /// Makes the selected linked groups independent again, dropping the link id and the
    /// transformation, and does the same for any link set that would be left with one
    /// member. `separateSelectedLinkedGroups` without the relink option. Returns how many
    /// groups were freed.
    pub fn separate_selected_linked_groups(&mut self) -> usize {
        let chosen: HashSet<NodeId> = self.fully_selected_group_ids().into_iter().collect();
        let links = self.link_ids_of(&chosen.iter().copied().collect::<Vec<_>>());

        let mut to_unlink: HashSet<NodeId> = HashSet::default();
        for (link, members) in self.linked_sets() {
            if !links.contains(&link) {
                continue;
            }
            for member in &members {
                if chosen.contains(member) {
                    to_unlink.insert(*member);
                }
            }
            // A set left with a single member is no set at all.
            let remaining: Vec<NodeId> = members
                .iter()
                .copied()
                .filter(|id| !to_unlink.contains(id))
                .collect();
            if remaining.len() < 2 {
                to_unlink.extend(remaining);
            }
        }
        if to_unlink.is_empty() {
            return 0;
        }

        let mut before = Vec::new();
        let mut after = Vec::new();
        for id in &to_unlink {
            let Some(node) = node::find_node(&self.tree.world, *id) else {
                continue;
            };
            let NodeKind::Group(group) = &node.kind else {
                continue;
            };
            before.push(node.clone());
            let mut freed = group.clone();
            freed.linked_group_id = None;
            freed.transformation = None;
            after.push(Node {
                id: *id,
                kind: NodeKind::Group(freed),
            });
        }

        let count = after.len();
        // Recorded directly: this is the linked-group machinery itself and wants no
        // propagation pass on top, as `create_linked_duplicate` does.
        let edit = Edit::Changed { before, after };
        if !self.apply_group_edit(edit) {
            return 0;
        }
        count
    }

    /// Every group in the document, as its id and name.
    pub fn groups(&self) -> Vec<(NodeId, String, usize)> {
        node::groups_with_content_counts(&self.tree.world)
            .into_iter()
            .map(|(id, group, count)| (id, group.name.clone(), count))
            .collect()
    }

    /// How many groups the document has.
    pub fn group_count(&self) -> usize {
        node::groups_with_content_counts(&self.tree.world).len()
    }

    /// Which group is open, if any.
    ///
    /// `EditorContext::currentGroup`. While a group is open, clicking something inside it
    /// selects that thing rather than the whole group -- which is the only way to edit one
    /// member of a group.
    pub fn open_group(&self) -> Option<NodeId> {
        self.open_group
    }

    /// Opens the group the selection is in, so its members can be edited on their own.
    ///
    /// Returns whether one was opened.
    pub fn open_selected_group(&mut self) -> bool {
        // With members of several groups selected, the same one opens every time.
        let Some(first) = self.selection.iter().min().copied() else {
            return false;
        };
        let Some(group) = node::outermost_group_of(&self.tree.world, first, self.open_group) else {
            return false;
        };
        self.open_group = Some(group);
        self.mark_changed();
        true
    }

    /// Moves the selected layer-level objects into the open group. `addSelectedObjectsTo
    /// Group`. Returns how many moved. Nothing happens with no group open, nor to an
    /// object already inside a group.
    pub fn add_selection_to_open_group(&mut self) -> usize {
        let Some(group_id) = self.open_group else {
            return 0;
        };
        let Some(group_node) = node::find_node(&self.tree.world, group_id).cloned() else {
            return 0;
        };
        let NodeKind::Group(_) = &group_node.kind else {
            return 0;
        };

        // The selected nodes sitting directly on a layer -- what can be moved in.
        let mut by_layer: Vec<(usize, Vec<Node>)> = Vec::new();
        for (index, layer) in self.tree.world.layers.iter().enumerate() {
            let taken: Vec<Node> = layer
                .children
                .iter()
                .filter(|node| {
                    wholly_selected(node, &self.selection) && !contains_node(node, group_id)
                })
                .cloned()
                .collect();
            if !taken.is_empty() {
                by_layer.push((index, taken));
            }
        }
        let incoming: Vec<Node> = by_layer
            .iter()
            .flat_map(|(_, nodes)| nodes.iter().cloned())
            .collect();
        if incoming.is_empty() {
            return 0;
        }
        let moved = incoming.len();
        let moved_ids: HashSet<NodeId> = super::ids_under(&incoming);

        let mut new_group = group_node.clone();
        if let NodeKind::Group(group) = &mut new_group.kind {
            group.children.extend(incoming);
        }

        let mut parts = Vec::new();
        for (layer, nodes) in by_layer {
            let taken: HashSet<_> = nodes.iter().map(|n| n.id).collect();
            let before: Vec<_> = self.tree.world.layers[layer]
                .children
                .iter()
                .map(|n| n.id)
                .collect();
            let after = before
                .iter()
                .copied()
                .filter(|id| !taken.contains(id))
                .collect();
            parts.push(Edit::Reordered {
                layer,
                before,
                after,
            });
            parts.push(Edit::Removed { layer, nodes });
        }
        parts.push(Edit::Changed {
            before: vec![group_node],
            after: vec![new_group],
        });
        if !self.apply_and_record(Edit::Batch(parts)) {
            return 0;
        }

        self.selection = moved_ids;
        self.mark_changed();
        moved
    }

    /// Moves the selected members of the open group back onto its layer.
    /// `removeSelectedObjectsFromGroup`. Returns how many moved.
    pub fn remove_selection_from_open_group(&mut self) -> usize {
        let Some(group_id) = self.open_group else {
            return 0;
        };
        let Some(group_node) = node::find_node(&self.tree.world, group_id).cloned() else {
            return 0;
        };
        let NodeKind::Group(group) = &group_node.kind else {
            return 0;
        };
        let Some(layer) = node::layer_of(&self.tree.world, group_id) else {
            return 0;
        };

        let (leaving, staying): (Vec<Node>, Vec<Node>) = group
            .children
            .iter()
            .cloned()
            .partition(|child| wholly_selected(child, &self.selection));
        if leaving.is_empty() {
            return 0;
        }
        let moved = leaving.len();
        let leaving_ids = super::ids_under(&leaving);

        let mut new_group = group_node.clone();
        if let NodeKind::Group(g) = &mut new_group.kind {
            g.children = staying;
        }

        // Take the objects out of the group first, then drop them on the layer.
        if !self.apply_and_record(Edit::Batch(vec![
            Edit::Changed {
                before: vec![group_node],
                after: vec![new_group],
            },
            Edit::Added {
                layer,
                nodes: leaving,
            },
        ])) {
            return 0;
        }

        self.selection = leaving_ids;
        self.mark_changed();
        moved
    }

    /// Closes the open group.
    ///
    /// `closeGroup`. Returns whether one was open.
    pub fn close_group(&mut self) -> bool {
        if self.open_group.take().is_none() {
            return false;
        }
        self.mark_changed();
        true
    }

    /// What clicking the given node should select.
    ///
    /// A node in a closed group selects the whole group's contents; a node in the open
    /// group, or in none, selects itself.
    pub(super) fn selection_for(&self, id: NodeId) -> Vec<NodeId> {
        match node::outermost_group_of(&self.tree.world, id, self.open_group) {
            Some(group) => node::contents_of(&self.tree.world, group),
            None => vec![id],
        }
    }

    /// [`Document::selection_for`] of each of `ids`, together: one walk of the tree
    /// however many there are, where calling it per id walked the tree twice for each --
    /// a marquee over ten thousand brushes of a big map took seconds a frame.
    pub(super) fn selection_for_many(&self, ids: &[NodeId]) -> HashSet<NodeId> {
        if ids.len() <= 2 {
            return ids.iter().flat_map(|id| self.selection_for(*id)).collect();
        }
        let outermost = node::outermost_groups(&self.tree.world, self.open_group);
        let mut taken: HashSet<NodeId> = HashSet::default();
        let mut out: HashSet<NodeId> =
            HashSet::with_capacity_and_hasher(ids.len(), Default::default());
        for id in ids {
            match outermost.group_of(*id) {
                Some(group) => {
                    if taken.insert(group) {
                        out.extend(outermost.contents(group));
                    }
                }
                None => {
                    out.insert(*id);
                }
            }
        }
        out
    }

    /// Makes a linked copy of the one selected group, a grid step to the side.
    ///
    /// `Map_Groups`'s "Create Linked Duplicate". The copy and the original share a
    /// `_tb_linked_group_id` -- a fresh one if the original had none -- and each carries a
    /// `_tb_transformation` saying where it sits relative to the source, so a save writes
    /// them as a linked set and the views draw them apart. The copy is selected and its
    /// id returned.
    ///
    /// Content edits propagate between members while each instance keeps its placement.
    pub fn create_linked_duplicate(&mut self, grid_size: f64) -> Option<NodeId> {
        let (edit, copies) = self.linked_copies_edit(Vec3d::new(grid_size, 0.0, 0.0), 1)?;
        let copy_id = copies[0].id;
        if !self.apply_group_edit(linked_copies_batch(edit, copies)) {
            return None;
        }

        self.selection = node::contents_of(&self.tree.world, copy_id)
            .into_iter()
            .collect();
        self.face_selection.clear();
        self.mark_changed();
        Some(copy_id)
    }

    /// `count` linked copies of the one selected group, each moved by `delta` and not in
    /// the map yet, with the layer they go on and the change that makes the group itself
    /// a member of the linked set.
    pub(super) fn linked_copies_edit(
        &self,
        delta: Vec3d,
        count: usize,
    ) -> Option<((usize, Edit), Vec<Node>)> {
        let (source_id, layer, source_node) = node::groups_with_contents(&self.tree.world)
            .into_iter()
            .find(|entry| wholly_selected(entry.node, &self.selection))
            .map(|entry| (entry.id, entry.layer, entry.node.clone()))?;
        let NodeKind::Group(source_group) = &source_node.kind else {
            return None;
        };

        let n = self.fresh_id();
        let link_id = source_group
            .linked_group_id
            .clone()
            .unwrap_or_else(|| format!("link_{n}"));

        // The copy: the same group with a fresh subtree, shifted, and its transformation
        // composed with the source instance's existing placement.
        let mut copy_group = source_group.clone();
        copy_group.linked_group_id = Some(link_id.clone());
        let source_matrix = match source_group.transformation.as_deref() {
            Some(value) => parse_transformation(value)?,
            None => Mat4x4d::identity(),
        };
        copy_group.transformation = Some(super::write_transformation(
            &(mat_ext::translation_matrix(delta) * source_matrix),
        ));
        let world_bounds = self.world_bounds;
        let mut copy_node = Node::new(NodeKind::Group(copy_group));
        if !translate_paste(&mut copy_node, delta, &world_bounds) {
            return None;
        }
        let copies = (0..count)
            .map(|_| deep_renumber(copy_node.clone(), &self.ids))
            .collect();

        // The original keeps its contents; it only gains the link id, and an identity
        // transformation if it had none, so it is the set's reference.
        let mut updated_source = source_group.clone();
        updated_source.linked_group_id = Some(link_id);
        if updated_source.transformation.is_none() {
            updated_source.transformation = Some(identity_transformation());
        }
        let after_source = Node {
            id: source_id,
            kind: NodeKind::Group(updated_source),
        };

        let change = Edit::Changed {
            before: vec![source_node],
            after: vec![after_source],
        };
        Some(((layer, change), copies))
    }

    /// Pulls the selected objects out of the linked group they are in and into a new
    /// linked set of their own -- `extractLinkedGroups`. Every member of the original set
    /// loses those objects, and each gets a new sibling holding just them, at its own
    /// position. Returns the ids of the new groups, or `None` if the selection is not a
    /// proper part of an open member of a set of two or more. A partially selected
    /// brush entity is split with its properties preserved on both parts.
    pub fn extract_linked_groups(&mut self) -> Option<Vec<NodeId>> {
        if self.in_transaction() || self.selection.is_empty() {
            return None;
        }
        let reference = self.open_group?;
        let source = node::find_node(&self.tree.world, reference)?;
        let NodeKind::Group(source_group) = &source.kind else {
            return None;
        };
        let link = source_group.linked_group_id.as_ref()?;
        let members = self.linked_sets().into_iter().find(|(id, _)| id == link)?.1;
        if members.len() < 2
            || wholly_selected(source, &self.selection)
            || !self
                .selection
                .is_subset(&super::ids_under(std::slice::from_ref(source)))
        {
            return None;
        }

        // Selection is relative to the open group. Whole child objects move as they
        // are; selected brushes of an entity split that entity into two owners.
        enum Pick {
            Whole,
            Brushes(Vec<bool>),
        }
        let picks: Vec<_> = source_group
            .children
            .iter()
            .map(|child| {
                if wholly_selected(child, &self.selection) {
                    return Some(Pick::Whole);
                }
                if let NodeKind::Entity(entity) = &child.kind {
                    let flags: Vec<_> = entity
                        .children
                        .iter()
                        .map(|n| self.selection.contains(&n.id))
                        .collect();
                    if flags.iter().any(|selected| *selected) {
                        return Some(Pick::Brushes(flags));
                    }
                }
                None
            })
            .collect();
        if !picks.iter().any(Option::is_some)
            || source_group
                .children
                .iter()
                .zip(&picks)
                .any(|(child, pick)| {
                    pick.is_none()
                        && !self
                            .selection
                            .is_disjoint(&super::ids_under(std::slice::from_ref(child)))
                })
        {
            return None;
        }

        fn same_shape(a: &Node, b: &Node) -> bool {
            let (a, b) = match (&a.kind, &b.kind) {
                (NodeKind::Brush(_), NodeKind::Brush(_))
                | (NodeKind::Patch(_), NodeKind::Patch(_)) => return true,
                (NodeKind::Entity(a), NodeKind::Entity(b)) => (&a.children, &b.children),
                (NodeKind::Group(a), NodeKind::Group(b)) => (&a.children, &b.children),
                _ => return false,
            };
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_shape(a, b))
        }
        // Validate every counterpart before building or applying any of the split.
        // Child positions are the correspondence used by linked synchronization.
        let originals: Vec<_> = members
            .iter()
            .map(|id| node::find_node(&self.tree.world, *id))
            .collect::<Option<_>>()?;
        let member_ids: HashSet<_> = members.iter().copied().collect();
        if originals.iter().any(|other| !same_shape(source, other))
            || originals.iter().any(|node| {
                let mut descendants = super::ids_under(std::slice::from_ref(*node));
                descendants.remove(&node.id);
                !descendants.is_disjoint(&member_ids)
            })
        {
            return None;
        }

        let new_link = format!("link_{}", self.fresh_id());
        let mut replacements = HashMap::default();
        let mut new_ids = Vec::new();
        for original in originals {
            let NodeKind::Group(group) = &original.kind else {
                return None;
            };
            let mut kept = Vec::new();
            let mut extracted = Vec::new();
            for (child, pick) in group.children.iter().zip(&picks) {
                match pick {
                    None => kept.push(child.clone()),
                    Some(Pick::Whole) => extracted.push(child.clone()),
                    Some(Pick::Brushes(flags)) => {
                        let NodeKind::Entity(entity) = &child.kind else {
                            return None;
                        };
                        let (leaving, staying): (Vec<_>, Vec<_>) = entity
                            .children
                            .iter()
                            .cloned()
                            .zip(flags)
                            .partition(|(_, selected)| **selected);
                        let remainder = EntityNode {
                            properties: entity.properties.clone(),
                            children: staying.into_iter().map(|(n, _)| n).collect(),
                        };
                        kept.push(Node::with_id(child.id, NodeKind::Entity(remainder)));
                        // Clone each counterpart's own properties, including protected
                        // keys and origin, rather than regenerating it from the source.
                        extracted.push(Node::new(NodeKind::Entity(EntityNode {
                            properties: entity.properties.clone(),
                            children: leaving.into_iter().map(|(n, _)| n).collect(),
                        })));
                    }
                }
            }
            let trimmed = with_children(original, kept);
            let new_group = Node::new(NodeKind::Group(Group {
                id: self.fresh_id(),
                name: group.name.clone(),
                linked_group_id: Some(new_link.clone()),
                transformation: group
                    .transformation
                    .clone()
                    .or_else(|| Some(identity_transformation())),
                children: extracted,
            }));
            new_ids.push(new_group.id);
            replacements.insert(original.id, (trimmed, new_group));
        }

        fn with_children(node: &Node, children: Vec<Node>) -> Node {
            let NodeKind::Group(group) = &node.kind else {
                unreachable!()
            };
            Node::with_id(
                node.id,
                NodeKind::Group(Group {
                    id: group.id.clone(),
                    name: group.name.clone(),
                    linked_group_id: group.linked_group_id.clone(),
                    transformation: group.transformation.clone(),
                    children,
                }),
            )
        }
        fn expand_children(
            nodes: &[Node],
            replacements: &mut HashMap<NodeId, (Node, Node)>,
        ) -> Option<Vec<Node>> {
            let mut updated: Option<Vec<Node>> = None;
            for (at, node) in nodes.iter().enumerate() {
                let replacement = if let Some((kept, extracted)) = replacements.remove(&node.id) {
                    Some(vec![kept, extracted])
                } else if let NodeKind::Group(group) = &node.kind {
                    expand_children(&group.children, replacements)
                        .map(|children| vec![with_children(node, children)])
                } else {
                    None
                };
                if let Some(replacement) = replacement {
                    updated
                        .get_or_insert_with(|| nodes[..at].to_vec())
                        .extend(replacement);
                } else if let Some(updated) = &mut updated {
                    updated.push(node.clone());
                }
            }
            updated
        }
        fn parent_group(nodes: &[Node], id: NodeId) -> Option<NodeId> {
            for node in nodes {
                if let NodeKind::Group(group) = &node.kind {
                    if group.children.iter().any(|child| child.id == id) {
                        return Some(node.id);
                    }
                    if let Some(parent) = parent_group(&group.children, id) {
                        return Some(parent);
                    }
                }
            }
            None
        }
        let parent = self
            .tree
            .world
            .layers
            .iter()
            .find_map(|layer| parent_group(&layer.children, reference));
        let mut changes = Vec::new();
        for (layer_index, layer) in self.tree.world.layers.iter().enumerate() {
            for root in &layer.children {
                if let Some((kept, extracted)) = replacements.remove(&root.id) {
                    changes.push(Edit::Changed {
                        before: vec![root.clone()],
                        after: vec![kept],
                    });
                    changes.push(Edit::Added {
                        layer: layer_index,
                        nodes: vec![extracted],
                    });
                } else if let NodeKind::Group(group) = &root.kind {
                    if let Some(children) = expand_children(&group.children, &mut replacements) {
                        changes.push(Edit::Changed {
                            before: vec![root.clone()],
                            after: vec![with_children(root, children)],
                        });
                    }
                }
            }
        }
        if !replacements.is_empty() {
            return None;
        }
        let edit = Edit::Batch(changes);
        // This edit already splits every member of the old set. Running automatic
        // propagation here would rebuild the freshly split groups a second time.
        if !self.apply_group_edit(edit) {
            return None;
        }
        self.open_group = parent;
        self.selection = node::contents_of(&self.tree.world, new_ids[0])
            .into_iter()
            .collect();
        self.face_selection.clear();
        self.mark_changed();
        Some(new_ids)
    }

    /// The linked groups in the world, gathered by their shared id.
    pub(super) fn linked_sets(&self) -> Vec<(String, Vec<NodeId>)> {
        let mut sets: Vec<(String, Vec<NodeId>)> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::default();
        for (id, group) in node::groups_with_ids(&self.tree.world) {
            let Some(link) = &group.linked_group_id else {
                continue;
            };
            match index.get(link.as_str()) {
                Some(&at) => sets[at].1.push(id),
                None => {
                    index.insert(link, sets.len());
                    sets.push((link.clone(), vec![id]));
                }
            }
        }
        sets
    }

    /// Each linked group's id mapped to the ids of its contents, or `None` when no linked
    /// set has more than one member and so no edit could propagate. Taken before an edit
    /// is applied, it lets a node the edit removes from a group still be traced to its
    /// set.
    pub(super) fn linked_contents_snapshot(&self) -> Option<HashMap<NodeId, HashSet<NodeId>>> {
        let sets = self.linked_sets();
        if !sets.iter().any(|(_, ids)| ids.len() >= 2) {
            return None;
        }
        // One walk for every member's contents rather than one per member.
        Some(
            node::groups_with_contents(&self.tree.world)
                .into_iter()
                .filter(|entry| entry.group.linked_group_id.is_some())
                .map(|entry| (entry.id, entry.contents.into_iter().collect()))
                .collect(),
        )
    }

    /// Turns the facing of every point entity under `node` by `rotation`, recursing
    /// through groups and nested entities. Used when a rebuilt linked group sits at a
    /// rotation from its source: `transform_node` moves where the entities are, this
    /// turns where they point.
    fn turn_entity_facings(&self, node: &mut Node, rotation: &Mat4x4d) {
        match &mut node.kind {
            NodeKind::Entity(entity) => {
                let change = {
                    let definition = entity
                        .classname()
                        .and_then(|name| self.definitions.as_ref()?.find(name));
                    let declares = |key: &str| {
                        definition.is_some_and(|d| d.properties.iter().any(|p| p.key == key))
                    };
                    let facts = map_model::entity_rotation::EntityFacts {
                        classname: entity.classname().unwrap_or(""),
                        point_entity: !entity.is_brush_entity(),
                        definition_bounds_center: definition
                            .and_then(|d| d.bounds)
                            .map_or_else(Vec3d::zero, |bounds| bounds.center()),
                        has_target: self.entity_has_target(entity, definition),
                        declares: &declares,
                    };
                    let info =
                        map_model::entity_rotation::rotation_info(&entity.properties, &facts);
                    map_model::entity_rotation::apply_rotation(&entity.properties, &info, rotation)
                };
                if let Some((key, value)) = change {
                    entity.set_property(key, value);
                }
                for child in &mut entity.children {
                    self.turn_entity_facings(child, rotation);
                }
            }
            NodeKind::Group(group) => {
                for child in &mut group.children {
                    self.turn_entity_facings(child, rotation);
                }
            }
            NodeKind::Layer(layer) => {
                for child in &mut layer.children {
                    self.turn_entity_facings(child, rotation);
                }
            }
            NodeKind::Brush(_) | NodeKind::Patch(_) => {}
        }
    }

    /// The edit that rebuilds the siblings of every linked set whose source a change has
    /// reached.
    ///
    /// `signal` names the nodes that pick out a set's source -- the selection for the
    /// menu action, the nodes an edit just touched for automatic propagation. `pre` gives
    /// each member's contents from before the edit, so a removed node still ties the
    /// change to its set. The siblings take the source's contents transformed by where
    /// their own `_tb_transformation` sits relative to it, geometry and entity facings
    /// alike. Returns `None` when nothing needs bringing into line, and with the edit the
    /// rebuilt nodes to hide, whose predecessors in the copy were hidden.
    pub(super) fn linked_sync_edit(
        &self,
        signal: &HashSet<NodeId>,
        pre: Option<&HashMap<NodeId, HashSet<NodeId>>>,
        previous: Option<&HashMap<NodeId, &Node>>,
    ) -> Option<(Edit, Vec<NodeId>)> {
        let mut hidden = Vec::new();
        let (_, edit) = self.linked_sync_plan(signal, pre, previous, &mut hidden);
        Some((edit?, hidden))
    }

    /// The menu counts synced groups, even if a copy is already up to date.
    /// Automatic propagation only needs the actual edit. A copy with a brush that cannot
    /// be made at its place, such as outside the world, is left whole as it was. What
    /// [`Document::linked_sync_edit`] says of nodes to hide goes into `hidden`.
    fn linked_sync_plan(
        &self,
        signal: &HashSet<NodeId>,
        pre: Option<&HashMap<NodeId, HashSet<NodeId>>>,
        previous: Option<&HashMap<NodeId, &Node>>,
        hidden: &mut Vec<NodeId>,
    ) -> (usize, Option<Edit>) {
        let manual = pre.is_none() && previous.is_none();
        let mut synced = 0;
        let mut refused = 0;
        let world_bounds = self.world_bounds;
        let mut before = Vec::new();
        let mut after = Vec::new();

        let sets = self.linked_sets();
        if !sets.iter().any(|(_, ids)| ids.len() >= 2) {
            return (0, None);
        }
        // Every linked member's node and contents from one walk of the tree; looking
        // each up on its own walked the tree twice per member.
        let members: HashMap<NodeId, (&Node, Vec<NodeId>)> =
            node::groups_with_contents(&self.tree.world)
                .into_iter()
                .filter(|entry| entry.group.linked_group_id.is_some())
                .map(|entry| (entry.id, (entry.node, entry.contents)))
                .collect();
        for (_, ids) in sets {
            if ids.len() < 2 {
                continue;
            }
            let source_id = ids.iter().copied().find(|id| {
                // Adding an instance does not edit the contents of the existing peers.
                if pre.is_some_and(|snapshot| !snapshot.contains_key(id)) {
                    return false;
                }

                // A whole instance's placement is local to that instance. Rebuilding
                // peers here would replace their child IDs despite unchanged contents.
                if let (Some(was), Some((now, _))) =
                    (previous.and_then(|old| old.get(id)), members.get(id))
                {
                    if let (NodeKind::Group(was), NodeKind::Group(now)) = (&was.kind, &now.kind) {
                        if was.transformation != now.transformation {
                            return false;
                        }
                    }
                }

                let now = members
                    .get(id)
                    .map(|(_, contents)| contents.as_slice())
                    .unwrap_or_default();
                let was = pre.and_then(|pre| pre.get(id));
                now.iter().any(|c| signal.contains(c))
                    || was.is_some_and(|was| was.iter().any(|c| signal.contains(c)))
            });
            let Some(source_id) = source_id else {
                continue;
            };

            let Some(source_node) = members.get(&source_id).map(|(node, _)| *node) else {
                continue;
            };
            let NodeKind::Group(source_group) = &source_node.kind else {
                continue;
            };
            let Some(source_matrix) = source_group
                .transformation
                .as_deref()
                .and_then(parse_transformation)
            else {
                continue;
            };
            let Some(source_inverse) = geometry_math::mat::invert(source_matrix) else {
                continue;
            };

            // Each sibling's copy of the source is built on its own, so they are built
            // side by side: five hundred linked copies are five hundred independent
            // rebuilds. Turning entity facings needs the definitions and stays serial.
            let work = ids.iter().filter(|id| **id != source_id).filter_map(|id| {
                let sibling_node = members.get(id).map(|(node, _)| *node)?;
                let NodeKind::Group(sibling_group) = &sibling_node.kind else {
                    return None;
                };
                let sibling_matrix = sibling_group
                    .transformation
                    .as_deref()
                    .and_then(parse_transformation)?;
                Some((
                    *id,
                    sibling_node,
                    sibling_group,
                    sibling_matrix * source_inverse,
                ))
            });

            // An edit that changed only some brushes or patches directly in the source
            // (not a nested group or entity, not the set of children) is carried to each
            // sibling's matching child alone: the children were built in the source's
            // order, so child i is the copy of source child i. Each copy keeps its id, and
            // the edit names only those children, so the rest of every sibling -- and
            // its 3D surfaces -- is left alone. The menu has no reliable change
            // signal, so it checks every matching child instead.
            let leaf = |node: &Node| matches!(node.kind, NodeKind::Brush(_) | NodeKind::Patch(_));
            let changed: Vec<usize> = source_group
                .children
                .iter()
                .enumerate()
                .filter(|(_, child)| {
                    if manual {
                        return false;
                    }
                    if leaf(child) {
                        return signal.contains(&child.id);
                    }
                    let mut under = HashSet::default();
                    super::add_ids_under(child, &mut under);
                    under.iter().any(|id| signal.contains(id))
                })
                .map(|(at, _)| at)
                .collect();
            let was: Option<Vec<&Node>> = previous.and_then(|previous| {
                changed
                    .iter()
                    .map(|&at| previous.get(&source_group.children[at].id).copied())
                    .collect()
            });
            let incremental = pre.is_some()
                && !changed.is_empty()
                && changed.iter().all(|&at| leaf(&source_group.children[at]))
                && was.is_some();
            // A copy's child i must be the copy of source child i as it was: same kind,
            // and where the source child stood, moved to the copy -- otherwise (a copy
            // built some other way, children reordered) every child is rebuilt.
            // Compared by the corners alone, moved by `relative` (exact for a convex
            // brush's box), which costs a fraction of transforming the brush itself.
            let same_place =
                |copy: &Node, was: &Node, relative: &Mat4x4d| match (&copy.kind, &was.kind) {
                    (NodeKind::Brush(copy), NodeKind::Brush(was)) => {
                        let moved = geometry_math::bbox::Bbox3d::merge_all(
                            was.vertex_positions().into_iter().map(|v| *relative * v),
                        );
                        moved.is_some_and(|moved| {
                            let bounds = copy.bounds();
                            geometry_math::vec::length(bounds.min - moved.min) < 0.01
                                && geometry_math::vec::length(bounds.max - moved.max) < 0.01
                        })
                    }
                    (NodeKind::Patch(copy), NodeKind::Patch(was)) => {
                        copy.control_points.len() == was.control_points.len()
                            && copy
                                .control_points
                                .iter()
                                .zip(&was.control_points)
                                .all(|(a, b)| {
                                    geometry_math::vec::length(a.position - *relative * b.position)
                                        < 0.01
                                })
                    }
                    _ => false,
                };
            let matches = |sibling: &Group, relative: &Mat4x4d| {
                let Some(was) = &was else { return false };
                sibling.children.len() == source_group.children.len()
                    && changed
                        .iter()
                        .zip(was)
                        .all(|(&at, was)| same_place(&sibling.children[at], was, relative))
            };
            let (piecewise, work): (Vec<_>, Vec<_>) =
                work.partition(|(_, _, sibling, relative)| {
                    if manual {
                        // Child order is authoritative. Entities (including protected
                        // properties), nesting and structural changes use the full path.
                        sibling.children.len() == source_group.children.len()
                            && source_group
                                .children
                                .iter()
                                .zip(&sibling.children)
                                .all(|(a, b)| {
                                    matches!(
                                        (&a.kind, &b.kind),
                                        (NodeKind::Brush(_), NodeKind::Brush(_))
                                            | (NodeKind::Patch(_), NodeKind::Patch(_))
                                    )
                                })
                    } else {
                        incremental && matches(sibling, relative)
                    }
                });
            let copy = |(_, _, sibling, relative): &(NodeId, &Node, &Group, Mat4x4d)| -> Option<Vec<(Node, Node)>> {
                if manual {
                    return linked_leaf_changes(source_group, sibling, relative, &world_bounds);
                }
                changed
                    .iter()
                    .map(|&at| {
                        let mut copy = source_group.children[at].clone();
                        copy.id = sibling.children[at].id;
                        transform_node(&mut copy, relative, &world_bounds)
                            .then(|| (sibling.children[at].clone(), copy))
                    })
                    .collect()
            };
            let copied: Vec<Option<Vec<(Node, Node)>>> = {
                use rayon::prelude::*;
                if piecewise.len() >= 8 {
                    piecewise.par_iter().map(copy).collect()
                } else {
                    piecewise.iter().map(copy).collect()
                }
            };
            for changes in copied {
                let Some(changes) = changes else {
                    refused += 1;
                    continue;
                };
                synced += 1;
                for (was, now) in changes {
                    before.push(was);
                    after.push(now);
                }
            }
            let ids = &self.ids;
            let build = |relative: &Mat4x4d| -> Option<Vec<Node>> {
                let mut children: Vec<Node> = source_group
                    .children
                    .iter()
                    .cloned()
                    .map(|child| deep_renumber(child, ids))
                    .collect();
                children
                    .iter_mut()
                    .all(|child| transform_node(child, relative, &world_bounds))
                    .then_some(children)
            };
            let built: Vec<Option<Vec<Node>>> = {
                use rayon::prelude::*;
                if work.len() >= 8 {
                    work.par_iter()
                        .map(|(_, _, _, relative)| build(relative))
                        .collect()
                } else {
                    work.iter()
                        .map(|(_, _, _, relative)| build(relative))
                        .collect()
                }
            };

            for ((sibling_id, sibling_node, sibling_group, relative), children) in
                work.into_iter().zip(built)
            {
                let Some(children) = children else {
                    refused += 1;
                    continue;
                };
                synced += 1;
                let mut rebuilt = Group {
                    id: sibling_group.id.clone(),
                    name: sibling_group.name.clone(),
                    linked_group_id: sibling_group.linked_group_id.clone(),
                    transformation: sibling_group.transformation.clone(),
                    children,
                };
                // Geometry moves with `relative`; a point entity's facing has to be
                // turned in its own property, and only when there is a turn to make.
                let turn = mat_ext::strip_translation(&relative);
                if turn != Mat4x4d::identity() {
                    for child in &mut rebuilt.children {
                        self.turn_entity_facings(child, &turn);
                    }
                }

                // An entity's protected properties are its own -- a per-copy `targetname`,
                // say -- so the rebuilt copy takes those back from the sibling it replaces.
                // `preserveEntityProperties`.
                let source_before = previous
                    .and_then(|nodes| nodes.get(&source_id))
                    .and_then(|node| match &node.kind {
                        NodeKind::Group(group) => Some(group),
                        _ => None,
                    })
                    .unwrap_or(source_group);
                preserve_protected_properties(
                    &mut rebuilt.children,
                    &source_group.children,
                    &source_before.children,
                    &sibling_group.children,
                );
                if !self.hidden_nodes.is_empty() {
                    let mut copies = HashMap::default();
                    corresponding_ids(
                        &source_before.children,
                        &sibling_group.children,
                        &mut copies,
                    );
                    copies.retain(|_, copy| self.is_hidden(*copy));
                    hidden_counterparts(&rebuilt.children, &source_group.children, &copies, hidden);
                }

                before.push(sibling_node.clone());
                after.push(Node {
                    id: sibling_id,
                    kind: NodeKind::Group(rebuilt),
                });
            }
        }

        if refused > 0 {
            crate::complain!(
                "{}: {}",
                crate::i18n::tr("Linked groups"),
                crate::i18n::tr("A copy would leave the map's bounds or break a brush.")
            );
        }
        let edit = (!before.is_empty()).then_some(Edit::Changed { before, after });
        (synced, edit)
    }

    /// Synchronizes the linked copies of the edited group in one undo step.
    ///
    /// `updateLinkedGroups`. Every ordinary edit now carries this out on its own; the
    /// menu action is the way to run it deliberately -- from the member holding the
    /// selection -- after something the automatic pass does not see, such as a manual
    /// regroup. Returns how many groups were brought into line.
    pub fn sync_linked_groups(&mut self) -> usize {
        let mut hidden = Vec::new();
        let (count, edit) = self.linked_sync_plan(&self.selection, None, None, &mut hidden);
        let Some(edit) = edit else {
            // An already synchronized set needs neither a history entry nor
            // invalidation of the selection or draw caches.
            return count;
        };
        if !self.fits_session(&edit) {
            return 0;
        }
        // A structural rebuild may still replace selected nodes.
        self.selection.clear();
        self.face_selection.clear();
        // Already checked before clearing the selection.
        self.apply(&edit);
        self.hidden_nodes.extend(hidden);
        if !self.record_edit(edit) {
            return 0;
        }
        count
    }
}

/// The one edit out of what [`Document::linked_copies_edit`] gives. It is applied
/// directly rather than through `apply_and_record`: it is the linked-group machinery
/// itself, and does not want a propagation pass on top.
pub(super) fn linked_copies_batch((layer, change): (usize, Edit), copies: Vec<Node>) -> Edit {
    Edit::Batch(vec![
        change,
        Edit::Added {
            layer,
            nodes: copies,
        },
    ])
}

/// Pairs the id of every node under `source` with that of the node in its place under
/// `copy`, as far as the two are built alike.
fn corresponding_ids(source: &[Node], copy: &[Node], out: &mut HashMap<NodeId, NodeId>) {
    if source.len() != copy.len() {
        return;
    }
    for (source, copy) in source.iter().zip(copy) {
        out.insert(source.id, copy.id);
        match (&source.kind, &copy.kind) {
            (NodeKind::Entity(a), NodeKind::Entity(b)) => {
                corresponding_ids(&a.children, &b.children, out)
            }
            (NodeKind::Group(a), NodeKind::Group(b)) => {
                corresponding_ids(&a.children, &b.children, out)
            }
            _ => {}
        }
    }
}

/// The ids of the nodes under `rebuilt`, made from `source` child by child, whose source
/// is among the keys of `hidden`.
fn hidden_counterparts(
    rebuilt: &[Node],
    source: &[Node],
    hidden: &HashMap<NodeId, NodeId>,
    out: &mut Vec<NodeId>,
) {
    for (rebuilt, source) in rebuilt.iter().zip(source) {
        if hidden.contains_key(&source.id) {
            out.push(rebuilt.id);
        }
        match (&rebuilt.kind, &source.kind) {
            (NodeKind::Entity(a), NodeKind::Entity(b)) => {
                hidden_counterparts(&a.children, &b.children, hidden, out)
            }
            (NodeKind::Group(a), NodeKind::Group(b)) => {
                hidden_counterparts(&a.children, &b.children, hidden, out)
            }
            _ => {}
        }
    }
}

/// Compare authored faces in order, including their UVs, paint, export flags
/// and PBR overrides. Patch equality covers the grid, UVs and subdivisions.
/// Each instance has its own persistent node IDs and diagnostic line numbers. `None`
/// when a child cannot be made where the copy stands.
fn linked_leaf_changes(
    source: &Group,
    sibling: &Group,
    relative: &Mat4x4d,
    world_bounds: &geometry_math::bbox::Bbox3d,
) -> Option<Vec<(Node, Node)>> {
    let mut changes = Vec::new();
    for (child, old) in source.children.iter().zip(&sibling.children) {
        let mut copy = child.clone();
        copy.id = old.id;
        if !transform_node(&mut copy, relative, world_bounds) {
            return None;
        }
        let same = match (&copy.kind, &old.kind) {
            (NodeKind::Brush(a), NodeKind::Brush(b)) => a.faces() == b.faces(),
            (NodeKind::Patch(a), NodeKind::Patch(b)) => a == b,
            _ => unreachable!("only matching geometric children are compared"),
        };
        if !same {
            changes.push((old.clone(), copy));
        }
    }
    Some(changes)
}

/// A selected brush entity or closed group is a whole object only when all its
/// contents are selected. Partial brush selections must not move unselected siblings.
pub(super) fn wholly_selected(node: &Node, selected: &HashSet<NodeId>) -> bool {
    if selected.contains(&node.id) {
        return true;
    }
    let children = match &node.kind {
        NodeKind::Group(g) => &g.children,
        NodeKind::Entity(e) => &e.children,
        _ => return false,
    };
    !children.is_empty() && children.iter().all(|n| wholly_selected(n, selected))
}

/// Whether an existing subtree contains a destination node; prevents reparenting cycles.
pub(super) fn contains_node(node: &Node, id: NodeId) -> bool {
    if node.id == id {
        return true;
    }
    let children = match &node.kind {
        NodeKind::Group(g) => &g.children,
        NodeKind::Entity(e) => &e.children,
        NodeKind::Layer(l) => &l.children,
        _ => return false,
    };
    children.iter().any(|n| contains_node(n, id))
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use geometry_math::bbox::Bbox3d;

    #[test]
    fn manual_linked_sync_fixes_only_the_different_copy_and_keeps_ids() {
        let mut d = Document::new(Default::default());
        let bounds = d.world_bounds();
        let brushes = [0., 64.].map(|x| {
            map_model::shapes::create_cuboid(
                &bounds,
                &Bbox3d::new(Vec3d::new(x, 0., 0.), Vec3d::new(x + 32., 32., 32.)),
                "stone",
            )
            .unwrap()
        });
        d.add_brushes(brushes.into());
        d.select_all();
        let source = d.group_selection("source").unwrap();
        let copy = d.create_linked_duplicate(256.).unwrap();
        let ids = node::contents_of(d.tree_world(), copy);
        let source_ids = node::contents_of(d.tree_world(), source);
        d.select_only(source_ids[0]);
        let revision = d.revision();
        assert_eq!(d.sync_linked_groups(), 1);
        assert_eq!(d.revision(), revision);
        assert_eq!(node::contents_of(d.tree_world(), copy), ids);

        // Simulate a map with stale per-face flags on an unselected child.
        let brush = d.brush(ids[1]).unwrap();
        let mut faces = brush.faces().to_vec();
        faces[0].export_hidden = true;
        let stale = brush.with_exact_face_attributes(&faces).unwrap();
        node::swap_nodes(
            &mut d.tree.world,
            &mut [Node::with_id(ids[1], NodeKind::Brush(stale))],
        );
        let (count, Some(Edit::Changed { before, after })) =
            d.linked_sync_plan(&d.selection, None, None, &mut Vec::new())
        else {
            panic!("expected a targeted face repair");
        };
        assert_eq!(count, 1);
        assert_eq!((before.len(), after.len()), (1, 1));
        assert_eq!((before[0].id, after[0].id), (ids[1], ids[1]));
        assert_eq!(d.sync_linked_groups(), 1);
        assert_eq!(node::contents_of(d.tree_world(), copy), ids);
        assert!(!d.brush(ids[1]).unwrap().faces()[0].export_hidden);
        d.undo().unwrap();
        assert!(d.brush(ids[1]).unwrap().faces()[0].export_hidden);
        d.redo().unwrap();
        assert!(!d.brush(ids[1]).unwrap().faces()[0].export_hidden);
    }
}

#[cfg(test)]
mod checked_group_edits {
    use super::*;
    fn grouped_points() -> (Document, NodeId, NodeId) {
        let mut d = Document::new(Default::default());
        let a = d.create_point_entity("light", Vec3d::zero());
        d.group_selection("A").unwrap();
        let b = d.create_point_entity("light", Vec3d::new(32., 0., 0.));
        d.group_selection("B").unwrap();
        d.select_all();
        (d, a, b)
    }
    #[test]
    fn one_closed_container_is_not_merged_with_its_descendants() {
        let (mut d, _, _) = grouped_points();
        d.group_selection("outside").unwrap();
        d.select_all();
        let text = d.to_map_text();
        let mark = d.history_mark();
        let result = d.merge_selected_groups();
        assert_eq!(node::entities_with_ids(d.tree_world()).len(), 2);
        assert_eq!(result, 0);
        assert_eq!(d.to_map_text(), text);
        assert_eq!(d.history_mark(), mark);
    }
    #[test]
    fn merge_inside_open_parent_never_takes_the_parent() {
        let (mut d, a, b) = grouped_points();
        let parent = d.group_selection("outside").unwrap();
        d.open_group = Some(parent);
        d.select_all();
        let before = d.to_map_text();
        assert_eq!(d.merge_selected_groups(), 1);
        assert_eq!(d.open_group(), Some(parent));
        assert_eq!(node::contents_of(d.tree_world(), parent), vec![b, a]);
        assert_eq!(d.selection.len(), 2);
        let after = d.to_map_text();
        d.undo().unwrap();
        assert_eq!(d.to_map_text(), before);
        d.redo().unwrap();
        assert_eq!(d.to_map_text(), after);
    }
    #[test]
    fn undo_merge_restores_layer_order() {
        let (mut d, _, _) = grouped_points();
        let order = |d: &Document| {
            d.tree_world().layers[0]
                .children
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>()
        };
        let before = order(&d);
        assert_eq!(d.merge_selected_groups(), 1);
        assert_eq!(order(&d), vec![before[1]]);
        d.undo().unwrap();
        assert_eq!(order(&d), before);
    }
}
