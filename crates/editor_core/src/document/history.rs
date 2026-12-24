//! Document operations for history.

use super::{
    node, remove_nodes, touched_ids, Document, Edit, EditListener, HashMap, HashSet, History, Node,
    NodeId, Rc, Repeatable,
};

impl Document {
    pub fn set_face_color_live(
        &mut self,
        color: Option<map_model::brush_face::FaceColor>,
        picked: &[super::FaceRef],
        session: &mut super::LivePaint,
    ) -> usize {
        let selection = self.selection_snapshot();
        let mark = session
            .state
            .as_ref()
            .filter(|(revision, _, old, faces, time)| {
                *revision == self.revision()
                    && old == &selection
                    && faces == picked
                    && time.elapsed() < web_time::Duration::from_millis(600)
            })
            .map(|(_, mark, ..)| *mark)
            .unwrap_or_else(|| self.history.mark());
        let changed = self.grouped_since(mark, |doc| {
            if picked.is_empty() {
                doc.set_face_color(color)
            } else {
                doc.set_face_color_on(picked, color)
            }
        });
        if changed > 0 {
            session.state = Some((
                self.revision(),
                mark,
                selection,
                picked.to_vec(),
                web_time::Instant::now(),
            ));
        }
        changed
    }

    /// Where a gesture that edits as it goes starts in the history, for
    /// [`Document::set_face_color_since`].
    pub fn history_mark(&self) -> usize {
        self.history.mark()
    }

    /// Paints `picked`, folding this edit and every one since `mark` into one undo step:
    /// a handle dragged or a colour picked live, which undoes in one go however long it
    /// took.
    pub fn set_face_color_since(
        &mut self,
        color: Option<map_model::brush_face::FaceColor>,
        picked: &[super::FaceRef],
        mark: usize,
    ) -> usize {
        self.grouped_since(mark, |doc| doc.set_face_color_on(picked, color))
    }

    /// Replaces the complete surface, as when applying a preset.
    pub fn set_surface_material_live(
        &mut self,
        color: Option<map_model::brush_face::SurfaceMaterial>,
        picked: &[super::FaceRef],
        session: &mut super::LivePaint,
    ) -> usize {
        self.edit_surface_material_live(picked, session, |_| color)
    }

    /// Edit each face's own surface, grouping a continuous gesture in history.
    pub fn edit_surface_material_live(
        &mut self,
        picked: &[super::FaceRef],
        session: &mut super::LivePaint,
        edit: impl Fn(
            Option<map_model::brush_face::SurfaceMaterial>,
        ) -> Option<map_model::brush_face::SurfaceMaterial>,
    ) -> usize {
        let selection = self.selection_snapshot();
        let mark = session
            .state
            .as_ref()
            .filter(|(revision, _, old, faces, time)| {
                *revision == self.revision()
                    && old == &selection
                    && faces == picked
                    && time.elapsed() < web_time::Duration::from_millis(600)
            })
            .map(|(_, mark, ..)| *mark)
            .unwrap_or_else(|| self.history.mark());
        let changed = self.grouped_since(mark, |doc| {
            let apply = |face: &mut map_model::brush_face::BrushFace| {
                let previous = face.surface_material;
                face.surface_material = edit(previous);
                face.surface_material != previous
            };
            if picked.is_empty() {
                let mut count = 0;
                doc.edit_faces(|face| count += usize::from(apply(face)));
                count
            } else {
                doc.edit_faces_on(picked, apply)
            }
        });
        if changed > 0 {
            session.state = Some((
                self.revision(),
                mark,
                selection,
                picked.to_vec(),
                web_time::Instant::now(),
            ));
        }
        changed
    }

    /// Applies an edit and adds it to the history.
    ///
    /// While a transaction is open the edit is applied but not recorded, since committing
    /// the transaction records the whole of it as one step. Outside one, an edit that
    /// touches a linked group carries the rebuild of its siblings into the same step, so
    /// linked groups keep in step without the menu action -- `updateLinkedGroups`.
    pub(super) fn apply_and_record(&mut self, edit: Edit) -> bool {
        if self.transaction.is_some() {
            self.apply_owned(edit);
            return true;
        }
        // In a live session a change the others could not receive is not made at all,
        // so no one falls out of step.
        if !self.fits_session(&edit) {
            return false;
        }
        let pre = self.linked_contents_snapshot();
        let was_modified = self.modified;
        self.apply(&edit);
        let full = match pre {
            Some(pre) => self.with_linked_propagation(edit, Some(&pre)),
            None => edit,
        };
        if !self.record_edit(full) {
            self.modified = was_modified;
            return false;
        }
        true
    }

    /// Wraps an edit that has just been applied with the linked-group rebuild it sets
    /// off, applying that rebuild too and folding both into one history step. `pre` gives
    /// each linked group's contents from before the edit, so a node it removed from one
    /// still ties the change to its set.
    fn with_linked_propagation(
        &mut self,
        edit: Edit,
        pre: Option<&HashMap<NodeId, HashSet<NodeId>>>,
    ) -> Edit {
        let touched = touched_ids(&edit);
        // What the edit's changed nodes were before it: lets the sync check that a copy's
        // child is the copy it takes it for.
        let mut previous = HashMap::default();
        collect_before(&edit, &mut previous);
        match self.linked_sync_edit(&touched, pre, Some(&previous)) {
            Some((prop, hidden)) => {
                self.apply(&prop);
                self.hidden_nodes.extend(hidden);
                Edit::Batch(vec![edit, prop])
            }
            None => edit,
        }
    }

    /// Keeps an edit for Repeat to play again.
    ///
    /// `RepeatStack::push`. A run of edits on one selection is kept together, and the
    /// first edit after the selection changed starts a new run -- which is what makes
    /// Repeat mean "do that to this as well" rather than "do everything I have ever
    /// done".
    pub(super) fn remember_repeatable(&mut self, what: Repeatable) {
        if self.repeating {
            return;
        }
        if self.transaction.is_some() {
            self.gesture_repeat.push(what);
            return;
        }
        if self.selection != self.repeat_selection {
            self.repeat_stack.clear();
            self.repeat_selection = self.selection.clone();
        }
        self.repeat_stack.push(what);
    }

    /// Whether there is anything to repeat.
    pub fn can_repeat(&self) -> bool {
        !self.repeat_stack.is_empty()
    }

    /// Does the last run of edits again, to whatever is selected now.
    ///
    /// `Menu/Edit/Repeat`, Ctrl+R: move a brush, copy it, turn it -- then select something
    /// else and have the same happen to it. Returns whether anything was done.
    pub fn repeat(&mut self) -> bool {
        if self.repeat_stack.is_empty() {
            return false;
        }

        // What a repeat does is not itself recorded, or repeating would grow the run each
        // time it was asked for.
        let outer = std::mem::replace(&mut self.repeating, true);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut did = false;
            for i in 0..self.repeat_stack.len() {
                let what = self.repeat_stack[i];
                did |= match what {
                    Repeatable::Transform(transform) => self.transform_selection(&transform),
                    Repeatable::Duplicate { delta, keep_links } => {
                        self.duplicate_selection_by_mode(delta, keep_links) > 0
                    }
                };
            }
            did
        }));
        self.repeating = outer;
        let did = result.unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        // The repeat left its own selection -- a duplicate selects the copies -- so the
        // run stays with it and another repeat carries on from there.
        self.repeat_selection = self.selection.clone();
        did
    }

    /// Forgets what Repeat would play again.
    ///
    /// `Menu/Edit/Clear Repeatable Commands`.
    pub fn clear_repeatable(&mut self) {
        self.repeat_stack.clear();
        self.repeat_selection = self.selection.clone();
    }

    /// Starts a transaction over the selected brushes.
    ///
    /// `Map::startTransaction` with `TransactionScope::LongRunning`. Everything edited
    /// until the matching commit becomes one step in the history.
    pub fn begin_entity_transaction(&mut self, id: NodeId) -> bool {
        if self.transaction.is_some() {
            return false;
        }
        let Some(node) = node::find_node(&self.tree.world, id)
            .filter(|n| matches!(n.kind, node::NodeKind::Entity(_)))
            .cloned()
        else {
            return false;
        };
        self.transaction_was_modified = self.modified;
        self.look_before_transaction = self.face_look_revision();
        self.transaction = Some(vec![node]);
        true
    }

    pub fn commit_entity_transaction(&mut self) -> bool {
        self.spare_nodes = Vec::new();
        let Some(before) = self.transaction.take() else {
            return false;
        };
        self.gesture_repeat.clear();
        let nodes = node::find_nodes(&self.tree.world, before.iter().map(|n| n.id));
        let after: Vec<_> = before
            .iter()
            .filter_map(|n| nodes.get(&n.id).map(|node| (*node).clone()))
            .collect();
        let changed = before
            .iter()
            .zip(&after)
            .any(|(a, b)| match (&a.kind, &b.kind) {
                (node::NodeKind::Entity(a), node::NodeKind::Entity(b)) => {
                    a.properties != b.properties
                }
                _ => false,
            });
        if changed && self.record_edit(Edit::Changed { before, after }) {
            return true;
        }
        self.modified = self.transaction_was_modified;
        false
    }

    pub fn begin_transaction(&mut self) {
        if self.transaction.is_none() {
            self.transaction_was_modified = self.modified;
            self.look_before_transaction = self.face_look_revision();
            self.transaction = Some(self.transaction_nodes());
        }
    }

    /// Where the history stands, for [`Document::fold_edits_since`].
    pub fn edit_mark(&self) -> usize {
        self.history.mark()
    }

    /// Folds every step recorded since `mark` into one: a Ctrl-drag's duplicate and the
    /// move of the copies undo together, as `MoveObjectsTool`'s one transaction does.
    pub fn fold_edits_since(&mut self, mark: usize) {
        self.history.coalesce_since(mark);
    }

    /// Runs `run`, then folds every undo step it recorded into one, so whatever it did
    /// undoes in a single press. Used by the plugin runner, whose script makes many small
    /// edits that are one action to the person who pressed the button.
    pub fn run_as_one_edit<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        let result = self.grouped_since(self.history.mark(), run);
        self.mark_changed();
        result
    }

    /// Keep a group balanced even when a host callback unwinds through it.
    pub(super) fn grouped_since<R>(&mut self, mark: usize, run: impl FnOnce(&mut Self) -> R) -> R {
        let start = self.history.begin_group();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self)));
        // A no-op must not coalesce unrelated history. In particular a rejected
        // edit can still reach this point during a live paint gesture.
        self.history.end_group(if self.history.mark() > start {
            mark
        } else {
            start
        });
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    /// Puts the brushes back as they were when the transaction began, keeping it open.
    ///
    /// `Map::rollbackTransaction`. A drag rolls back and re-applies from the original
    /// each step rather than compounding, so the result depends only on where the pointer
    /// is now and not on the path it took.
    pub fn rollback_transaction(&mut self) {
        self.roll_back(true);
    }

    /// `keep_buffers` when another step of the drag follows and has a use for them.
    fn roll_back(&mut self, keep_buffers: bool) {
        // Taking back nothing but steps of a drag is one more of them.
        let only_dragged = self.face_look_revision() == self.look_before_transaction;
        let content = self.content_revision();
        self.put_back(keep_buffers);
        if only_dragged {
            let steps = self.content_revision().wrapping_sub(content);
            self.drag_step_count = self.drag_step_count.wrapping_add(steps);
        }
        self.look_before_transaction = self.face_look_revision();
    }

    fn put_back(&mut self, keep_buffers: bool) {
        self.gesture_repeat.clear();
        if let Some((edit, selection)) = self.pending_slabs.take() {
            self.apply_owned(edit.reversed());
            self.restore_selection(&selection);
        }
        let Some(before) = &self.transaction else {
            return;
        };
        let staleness = self.edge_staleness();
        if keep_buffers {
            let (selection, surfaces) = (&self.selection, self.surface_cache.get_mut());
            let mut selected_only = true;
            let many = selection.len() >= SPREAD_FROM;
            let done = put_back_nodes(&mut self.tree.world, before, many, &mut |id, brush| {
                selected_only &= brush && selection.contains(&id);
                surfaces.mark_dirty([id]);
            });
            if done {
                self.mark_nodes_changed([], selected_only);
                if selected_only {
                    self.note_selected_geometry_only(staleness.0, staleness.1);
                }
                return;
            }
        }
        let selected_only = before.iter().all(|node| {
            matches!(node.kind, super::NodeKind::Brush(_)) && self.selection.contains(&node.id)
        });
        let touched = super::ids_under(before);
        node::replace_nodes(&mut self.tree.world, before);
        self.mark_nodes_changed(touched, selected_only);
        if selected_only {
            self.note_selected_geometry_only(staleness.0, staleness.1);
        }
    }

    /// Records everything done since the transaction began as one step.
    ///
    /// Returns whether anything actually changed.
    pub fn commit_transaction(&mut self) -> bool {
        self.spare_nodes = Vec::new();
        let Some(before) = self.transaction.take() else {
            return false;
        };

        let (mut edit, slab_selection) = if let Some((edit, selection)) = self.pending_slabs.take()
        {
            (edit, Some(selection))
        } else {
            let after = self.transaction_nodes();
            let unchanged = before.len() == after.len()
                && before
                    .iter()
                    .zip(&after)
                    .all(|(was, now)| same_node(was, now));
            if unchanged {
                self.gesture_repeat.clear();
                self.cancel_copy_preview();
                self.modified = self.transaction_was_modified;
                return false;
            }
            (Edit::Changed { before, after }, None)
        };
        let original = if let Some((copy, selection)) = self.pending_duplicate.take() {
            edit = Edit::Batch(vec![copy, edit]);
            Some(selection)
        } else {
            None
        };
        let full = match self.linked_contents_snapshot() {
            Some(pre) => self.with_linked_propagation(edit, Some(&pre)),
            None => edit,
        };
        if !self.record_edit(full) {
            if let Some(selection) = original.or(slab_selection) {
                self.restore_selection(&selection);
            }
            self.gesture_repeat.clear();
            self.modified = self.transaction_was_modified;
            return false;
        }
        if original.is_some() {
            self.remember_repeatable(Repeatable::Duplicate {
                delta: super::Vec3d::zero(),
                keep_links: true,
            });
        }
        for action in std::mem::take(&mut self.gesture_repeat) {
            self.remember_repeatable(action);
        }
        true
    }

    /// Puts the brushes back and abandons the transaction.
    ///
    /// `Map::cancelTransaction`.
    pub fn cancel_transaction(&mut self) {
        if self.transaction.is_none() {
            return;
        }
        self.roll_back(false);
        self.transaction = None;
        self.spare_nodes = Vec::new();
        self.cancel_copy_preview();
        self.modified = self.transaction_was_modified;
    }

    fn cancel_copy_preview(&mut self) {
        if let Some((edit, selection)) = self.pending_duplicate.take() {
            self.apply(&edit.reversed());
            self.restore_selection(&selection);
        }
    }

    /// Returns whether a transaction is open.
    pub fn in_transaction(&self) -> bool {
        self.transaction.is_some() || self.text_preview.is_some()
    }

    /// What a drag can change, as it was: the selected brushes, and the selected
    /// entities, groups and patches whole. `Map::startTransaction` snapshots every node
    /// the command touches; with brushes alone, a dragged entity was never put back
    /// before the next step and ran away from the pointer, and its move was not recorded.
    fn transaction_nodes(&self) -> Vec<Node> {
        let mut selected = self.selection.clone();
        selected.extend(self.face_selection.iter().map(|f| f.node));
        selected.extend(self.selected_group_placements().iter().map(|n| n.id));

        self.snapshot_roots(&selected, &self.selection)
    }

    fn snapshot_roots(&self, selected: &HashSet<NodeId>, objects: &HashSet<NodeId>) -> Vec<Node> {
        use super::NodeKind;
        // Stop at a selected ancestor. Its snapshot already contains all descendants.
        fn collect(
            nodes: &[Node],
            selected: &HashSet<NodeId>,
            objects: &HashSet<NodeId>,
            out: &mut Vec<Node>,
        ) {
            for n in nodes {
                let whole_entity = matches!(&n.kind, NodeKind::Entity(e)
                    if !e.children.is_empty() && e.children.iter().all(|c| objects.contains(&c.id)));
                if selected.contains(&n.id) || whole_entity {
                    out.push(n.clone());
                    continue;
                }
                let children = match &n.kind {
                    NodeKind::Layer(l) => &l.children,
                    NodeKind::Group(g) => &g.children,
                    NodeKind::Entity(e) => &e.children,
                    _ => continue,
                };
                collect(children, selected, objects, out);
            }
        }

        let mut nodes = Vec::new();
        for layer in &self.tree.world.layers {
            collect(&layer.children, selected, objects, &mut nodes);
        }
        nodes.sort_unstable_by_key(|n| n.id);
        nodes
    }

    /// Marks the document changed since its last save and bumps the edit counter.
    ///
    /// `Map` raises `modificationCount` on every command; here the geometry edits go
    /// through [`Document::apply`] and the layer and group operations call this directly.
    pub(super) fn note_modification(&mut self) {
        self.modified = true;
        self.modification_count = self.modification_count.wrapping_add(1);
    }

    /// Applies an edit without recording it, which is what undo and redo do.
    pub(super) fn apply(&mut self, edit: &Edit) {
        let staleness = self.edge_staleness();
        let selected_only = self.touches_only_selected_brushes(edit);
        self.apply_parts(edit);
        // The trace was found in geometry that has just changed, so it no longer says
        // anything about the level; leaving it drawn would be a line pointing at a hole
        // that may have been filled.
        self.clear_leak_trace();
        self.note_modification();
        // Only the nodes the edit names (and what is under them) can look different, so
        // only their 3D surfaces are built again.
        self.mark_nodes_changed(touched_ids(edit), selected_only);
        // A move of the selection leaves every other brush's edges as they were, so the
        // next draw walks only the selection's (and the flat views keep their picture of
        // the rest).
        if selected_only {
            self.note_selected_geometry_only(staleness.0, staleness.1);
        }
    }

    /// [`Document::apply`] for an edit nobody keeps (a step of a drag inside a
    /// transaction): its new nodes are moved into the tree rather than copied.
    fn apply_owned(&mut self, edit: Edit) {
        match edit {
            Edit::Changed { mut after, .. } => self.swap_in(&mut after),
            edit => self.apply(&edit),
        }
    }

    /// Swaps changed nodes into the tree, which leaves the ones they replace in `after`.
    pub(super) fn swap_in(&mut self, after: &mut [Node]) {
        let staleness = self.edge_staleness();
        let selected_only = after.iter().all(|node| {
            matches!(node.kind, super::NodeKind::Brush(_)) && self.selection.contains(&node.id)
        });
        let touched = super::ids_under(after);
        node::swap_nodes(&mut self.tree.world, after);
        self.clear_leak_trace();
        self.note_modification();
        self.mark_nodes_changed(touched, selected_only);
        if selected_only {
            self.note_selected_geometry_only(staleness.0, staleness.1);
        }
    }

    /// Applies an edit without the bookkeeping, so a batch does that once rather than
    /// once per part.
    fn apply_parts(&mut self, edit: &Edit) {
        // A run of removals is done in one walk of the tree: ungrouping five thousand
        // groups is five thousand `Removed` parts, and a walk each made it quadratic.
        let mut removing = Vec::new();
        self.apply_flattened(edit, &mut removing);
        self.flush_removals(&mut removing);
    }

    fn apply_flattened(&mut self, edit: &Edit, removing: &mut Vec<NodeId>) {
        match edit {
            Edit::Changed { after, .. } => {
                self.flush_removals(removing);
                node::replace_nodes(&mut self.tree.world, after);
            }
            Edit::Added { layer, nodes } => {
                self.flush_removals(removing);
                self.insert_nodes(*layer, nodes);
            }
            Edit::Reordered { layer, after, .. } => {
                self.flush_removals(removing);
                self.reorder_layer(*layer, after);
            }
            Edit::Removed { nodes, .. } => removing.extend(nodes.iter().map(|node| node.id)),
            Edit::LayerInserted { index, layer } => {
                self.flush_removals(removing);
                let at = (*index).min(self.tree.world.layers.len());
                self.tree.world.layers.insert(at, layer.clone());
                self.current_layer = at;
                self.mark_changed();
            }
            Edit::LayerRemoved { index, .. } => {
                self.flush_removals(removing);
                // The default layer is the worldspawn and stays.
                if *index > 0 && *index < self.tree.world.layers.len() {
                    self.tree.world.layers.remove(*index);
                    self.current_layer = self.current_layer.min(self.tree.world.layers.len() - 1);
                    self.mark_changed();
                }
            }
            Edit::LayerChanged { index, after, .. } => {
                if let Some(layer) = self.tree.world.layers.get_mut(*index) {
                    layer.name = after.name.clone();
                    layer.omit_from_export = after.omit_from_export;
                }
            }
            Edit::WorldChanged { after, .. } => {
                self.tree.world.properties = after.clone();
            }
            Edit::Batch(parts) => {
                for part in parts {
                    self.apply_flattened(part, removing);
                }
            }
        }
    }

    fn reorder_layer(&mut self, index: usize, order: &[NodeId]) {
        if let Some(layer) = self.tree.world.layers.get_mut(index) {
            let positions: HashMap<_, _> =
                order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
            // Stable sorting keeps concurrent additions in their existing order.
            layer
                .children
                .sort_by_key(|n| positions.get(&n.id).copied().unwrap_or(usize::MAX));
        }
    }

    fn flush_removals(&mut self, removing: &mut Vec<NodeId>) {
        if !removing.is_empty() {
            let ids = std::mem::take(removing);
            self.remove_nodes_by_id(&ids);
        }
    }

    /// Undoes the last edit. Returns what it undid, or `None` if there was nothing to
    /// undo.
    pub fn undo(&mut self) -> Option<String> {
        self.history_step(false)
    }

    /// Redoes the last undone edit.
    pub fn redo(&mut self) -> Option<String> {
        self.history_step(true)
    }

    fn history_step(&mut self, redo: bool) -> Option<String> {
        if self.in_transaction() {
            return None;
        }
        self.reset_trigger_preview();
        // Applying a step changes the world without recording another step.
        // Move the stacks out briefly so applying can borrow the edit in place.
        // Do not call a view while the undo/redo stacks are displaced.
        let notify = self.on_changed.take();
        let mut history = std::mem::take(&mut self.history);
        let mut failure = None;
        let apply = |edit: &Edit| {
            let description = edit.description();
            self.apply(edit);
            self.forget_vanished_selection();
            if let Some(on_edit) = self.on_edit.clone() {
                failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    on_edit(edit, &self.layer_ids())
                }))
                .err();
            }
            description
        };
        let result = if redo {
            history.redo_with(apply)
        } else {
            history.undo_with(apply)
        };
        self.history = history;
        self.on_changed = notify;
        let description = result?;
        self.modified = !self.history.is_saved();
        self.clear_repeatable();
        if let Some(payload) = failure {
            std::panic::resume_unwind(payload);
        }
        if let Some(notify) = &self.on_changed {
            notify();
        }
        Some(description)
    }

    /// Drops from the selection whatever an undo or redo took out of the tree.
    fn forget_vanished_selection(&mut self) {
        // A walk of the tree per selected node is fine for a few; for a big selection it
        // was the whole cost of the undo.
        if self.selection.len() + self.face_selection.len() <= 8 {
            self.selection
                .retain(|id| node::find_node(&self.tree.world, *id).is_some());
            self.face_selection.retain(|face| {
                node::find_node(&self.tree.world, face.node)
                    .and_then(Node::as_brush)
                    .is_some_and(|brush| face.face < brush.geometry().face_count())
            });
        } else {
            let present = node::all_node_ids(&self.tree.world);
            self.selection.retain(|id| present.contains(id));
            if !self.face_selection.is_empty() {
                let counts: HashMap<_, _> = node::brushes_with_ids(&self.tree.world)
                    .into_iter()
                    .map(|(id, b)| (id, b.geometry().face_count()))
                    .collect();
                self.face_selection
                    .retain(|f| counts.get(&f.node).is_some_and(|&n| f.face < n));
            }
        }
    }

    /// Adds nodes to the given layer, keeping the ids they were given.
    ///
    /// Reusing the ids is what lets an undone deletion be selected and edited again as
    /// the same objects.
    /// A layer that is no longer there, as after a redo once another participant
    /// removed it, gives way to the default layer: nothing is dropped.
    fn insert_nodes(&mut self, layer: usize, nodes: &[Node]) {
        let layers = &mut self.tree.world.layers;
        let at = if layer < layers.len() { layer } else { 0 };
        layers[at].children.extend(nodes.iter().cloned());
    }

    /// Removes the nodes with the given ids from wherever they are.
    fn remove_nodes_by_id(&mut self, ids: &[NodeId]) {
        node::remove_nodes_from_world(&mut self.tree.world, ids);
        for id in ids {
            self.selection.remove(id);
        }
        if !self.face_selection.is_empty() {
            let gone: HashSet<NodeId> = ids.iter().copied().collect();
            self.face_selection
                .retain(|face| !gone.contains(&face.node));
        }
    }

    /// Sets what to call when the document changes.
    ///
    /// Set once, when the window is built. A document opened later inherits it, so
    /// opening a file does not silently stop the views from updating.
    pub fn set_on_changed(&mut self, on_changed: Rc<dyn Fn()>) {
        self.on_changed = Some(on_changed);
    }

    /// Replace a map without dropping callbacks or reusing a GUI revision.
    pub fn replace_for_agent(&mut self, mut replacement: Self) {
        replacement.on_edit = self.on_edit.clone();
        replacement.on_changed = self.on_changed.clone();
        replacement.revision = self.revision;
        *self = replacement;
        self.mark_changed();
    }

    pub fn has_edit_listener(&self) -> bool {
        self.on_edit.is_some()
    }

    /// Sets the callback used to send local edits to a live collaboration session.
    pub fn set_on_edit(&mut self, on_edit: EditListener) {
        self.on_edit = Some(on_edit);
    }

    /// Drops the live-session callback, so leaving a session stops sending edits.
    pub fn clear_on_edit(&mut self) {
        self.on_edit = None;
    }

    /// Records an edit on the undo stack and hands it to the `on_edit` callback, if a
    /// live session set one.
    pub(super) fn record_edit(&mut self, edit: Edit) -> bool {
        // A drag shows its change as it goes, and a linked-group rebuild adds to an edit
        // after it is checked: one that has outgrown the session is taken back here,
        // before anyone is sent it, and leaves the map as it was.
        if !self.fits_session(&edit) {
            self.apply(&edit.reversed());
            self.forget_vanished_selection();
            return false;
        }
        // Store the step before calling out. A panicking listener must not
        // leave an applied edit without a matching undo step.
        self.history.record(edit);
        if let Some(on_edit) = &self.on_edit {
            on_edit(self.history.last_recorded(), &self.layer_ids());
        }
        true
    }

    /// Whether `edit` can go to a live session's other participants; always outside one.
    /// Says why not when it cannot.
    pub(super) fn fits_session(&self, edit: &Edit) -> bool {
        if self.on_edit.is_none() || crate::collab::net::edit_fits(edit, &self.layer_ids()) {
            return true;
        }
        crate::complain!(
            "Not done: this change exceeds the size or geometry-work limit of a live session, so it would leave the others out of step"
        );
        false
    }

    /// Applies an edit that came from the other person in a live session. It is applied
    /// to the tree and the views are told, but it does not go on this editor's undo stack
    /// and it is not sent back out.
    ///
    /// Replaces this document's whole tree with one handed over by a live session's host,
    /// so a joining guest works on the host's nodes and ids. The callbacks, the file path
    /// and the preferences stay; the selection and the undo history do not, since they
    /// were about the tree that is gone.
    pub fn adopt_world(&mut self, world: node::World) {
        // The snapshot belongs to the previous world and must never roll back this one.
        self.transaction = None;
        self.spare_nodes = Vec::new();
        self.pending_duplicate = None;
        self.pending_slabs = None;
        self.gesture_repeat.clear();
        self.text_preview = None;
        self.current_layer = 0;
        self.tree = node::Tree {
            world,
            warnings: Vec::new(),
        };
        self.selection.clear();
        self.face_selection.clear();
        self.hidden_nodes.clear();
        self.isolation_before = None;
        self.open_group = None;
        self.leak_trace = None;
        self.history = History::new();
        self.history.invalidate_saved();
        self.repeat_stack.clear();
        self.note_modification();
        self.mark_changed();
    }

    /// The id of each layer, in order; `None` for the default layer.
    pub fn layer_ids(&self) -> Vec<Option<String>> {
        self.tree
            .world
            .layers
            .iter()
            .map(|layer| layer.id.clone())
            .collect()
    }

    /// The edit already carries whatever linked-group rebuild the sender computed, so it
    /// is applied whole. Its layers go by position; see [`Document::apply_remote_to`].
    pub fn apply_remote(&mut self, edit: &Edit) {
        self.apply_remote_to(edit, &[]);
    }

    /// [`Document::apply_remote`] for an edit whose layer-addressed parts name their
    /// layers by id, `targets` in the order [`crate::collab::wire::WireEdit::layer_targets`]
    /// lists them. Nothing another participant made is dropped because a layer is gone:
    /// objects added to a layer removed here meanwhile, and objects still on a layer
    /// another participant removed, go to the default layer, as a local removal moves a
    /// layer's contents there. Either way the peers end with the same map, whichever
    /// message arrived first, and the console says what moved.
    pub fn apply_remote_to(&mut self, edit: &Edit, targets: &[Option<String>]) {
        self.history.invalidate_saved();
        let revision = self.revision;
        if self.transaction.is_some() {
            self.transaction_was_modified = true;
        }
        let mut moved = 0;
        self.apply_remote_parts(edit, &mut targets.iter(), &mut moved);
        if moved > 0 {
            crate::say!(
                "{}: {}",
                crate::i18n::tr("Removed the layer. What was on it is on the default layer now"),
                crate::i18n::counted(moved, "object")
            );
        }
        self.clear_leak_trace();
        self.note_modification();
        self.mark_changed();
        self.remote_change_count = self
            .remote_change_count
            .wrapping_add(self.revision.wrapping_sub(revision));
        self.forget_vanished_selection();
    }

    /// Where a remote edit's layer is here: by id when the sender named it, else by
    /// position. `None` when that layer is gone.
    fn remote_layer(&self, index: usize, id: Option<&str>) -> Option<usize> {
        let layers = &self.tree.world.layers;
        match id {
            _ if index == 0 => Some(0),
            Some(id) => layers.iter().position(|l| l.id.as_deref() == Some(id)),
            None => (index < layers.len()).then_some(index),
        }
    }

    fn apply_remote_parts(
        &mut self,
        edit: &Edit,
        targets: &mut std::slice::Iter<'_, Option<String>>,
        moved: &mut usize,
    ) {
        match edit {
            Edit::Added { layer, nodes } => {
                let target = targets.next().and_then(|id| id.as_deref());
                let at = self.remote_layer(*layer, target);
                if at.is_none() {
                    *moved += nodes.len();
                }
                // Everything the edit brings, nested nodes too, replaces any node already
                // here under the same id, so no id ends up in the tree twice.
                let ids: Vec<_> = super::ids_under(nodes).into_iter().collect();
                for existing in &mut self.tree.world.layers {
                    remove_nodes(&mut existing.children, &ids);
                }
                self.insert_nodes(at.unwrap_or(0), nodes);
            }
            Edit::Reordered { layer, after, .. } => {
                let target = targets.next().and_then(|id| id.as_deref());
                if let Some(at) = self.remote_layer(*layer, target) {
                    self.reorder_layer(at, after);
                }
            }
            Edit::LayerInserted { index, layer } => {
                let Some(id) = &layer.id else {
                    return;
                };
                let active = self
                    .tree
                    .world
                    .layers
                    .get(self.current_layer())
                    .and_then(|l| l.id.clone());
                // Echoes reconcile order but keep newer contents already present locally.
                let existing = self
                    .tree
                    .world
                    .layers
                    .iter()
                    .position(|l| l.id.as_ref() == Some(id));
                let layer = match existing {
                    Some(at) => self.tree.world.layers.remove(at),
                    None => layer.clone(),
                };
                let at = (*index).clamp(1, self.tree.world.layers.len());
                self.tree.world.layers.insert(at, layer);
                self.restore_remote_active_layer(active);
            }
            Edit::LayerRemoved { layer, .. } => {
                let Some(id) = &layer.id else {
                    return;
                };
                let active = self
                    .tree
                    .world
                    .layers
                    .get(self.current_layer())
                    .and_then(|l| l.id.clone());
                if let Some(at) = self
                    .tree
                    .world
                    .layers
                    .iter()
                    .position(|l| l.id.as_ref() == Some(id))
                {
                    if at > 0 {
                        // What is still on it was put there here after the other
                        // participant removed it; it moves to the default layer rather
                        // than going with the layer.
                        let rest = self.tree.world.layers.remove(at).children;
                        *moved += rest.len();
                        self.tree.world.layers[0].children.extend(rest);
                    }
                }
                self.restore_remote_active_layer(active);
            }
            Edit::LayerChanged { after, .. } => {
                if let Some(layer) = self.tree.world.layers.iter_mut().find(|l| l.id == after.id) {
                    layer.name = after.name.clone();
                    layer.omit_from_export = after.omit_from_export;
                }
            }
            Edit::Batch(parts) => {
                for part in parts {
                    self.apply_remote_parts(part, targets, moved);
                }
            }
            _ => self.apply_parts(edit),
        }
    }

    fn restore_remote_active_layer(&mut self, id: Option<String>) {
        self.current_layer = self
            .tree
            .world
            .layers
            .iter()
            .position(|layer| layer.id == id)
            .unwrap_or(0);
    }

    /// Returns what to call when the document changes, so a newly opened document can
    /// take it over.
    pub fn on_changed(&self) -> Option<Rc<dyn Fn()>> {
        self.on_changed.clone()
    }
}

/// The nodes an edit changed, as they were before it, by id.
fn collect_before<'a>(edit: &'a Edit, into: &mut HashMap<NodeId, &'a Node>) {
    match edit {
        Edit::Changed { before, .. } => {
            fn add<'a>(node: &'a Node, into: &mut HashMap<NodeId, &'a Node>) {
                into.insert(node.id, node);
                let children = match &node.kind {
                    node::NodeKind::Group(group) => &group.children,
                    node::NodeKind::Entity(entity) => &entity.children,
                    node::NodeKind::Layer(layer) => &layer.children,
                    _ => return,
                };
                for child in children {
                    add(child, into);
                }
            }
            for node in before {
                add(node, into);
            }
        }
        Edit::Batch(parts) => parts.iter().for_each(|part| collect_before(part, into)),
        Edit::Added { .. }
        | Edit::Removed { .. }
        | Edit::Reordered { .. }
        | Edit::LayerInserted { .. }
        | Edit::LayerRemoved { .. }
        | Edit::LayerChanged { .. }
        | Edit::WorldChanged { .. } => {}
    }
}

/// From this many selected nodes on, putting them back is shared between the cores.
const SPREAD_FROM: usize = 1024;

/// Puts brushes and entities back to an earlier state in the buffers they have. `before` is
/// sorted by id, as [`Document::snapshot_roots`] leaves it. `changed` is told every brush,
/// and with `false` every other node that was not as it had been.
///
/// Returns `false` if there is a node in `before` this cannot do: the caller then has to
/// replace them all. With `many` the brushes are spread over the cores.
fn put_back_nodes(
    world: &mut node::World,
    before: &[Node],
    many: bool,
    changed: &mut impl FnMut(NodeId, bool),
) -> bool {
    use map_model::brush::Brush;
    use node::NodeKind;
    use rayon::prelude::*;

    /// Brushes left for the cores to put back, each with what it was.
    type Later<'a> = Option<Vec<(&'a mut Brush, &'a Brush)>>;

    fn restore<'a>(
        now: &'a mut Node,
        was: &'a Node,
        later: &mut Later<'a>,
        changed: &mut impl FnMut(NodeId, bool),
    ) -> bool {
        match (&mut now.kind, &was.kind) {
            (NodeKind::Brush(brush), NodeKind::Brush(original)) => {
                match later {
                    Some(later) => later.push((brush, original)),
                    None => brush.put_back(original),
                }
                changed(now.id, true);
                true
            }
            (NodeKind::Entity(entity), NodeKind::Entity(original)) => {
                if entity.properties != original.properties {
                    if entity.properties.len() != original.properties.len() {
                        entity.properties.clone_from(&original.properties);
                    } else {
                        for (own, was) in entity.properties.iter_mut().zip(&original.properties) {
                            own.0.clone_from(&was.0);
                            own.1.clone_from(&was.1);
                        }
                    }
                    changed(now.id, false);
                }
                restore_all(&mut entity.children, &original.children, later, changed)
            }
            (NodeKind::Group(group), NodeKind::Group(original)) => {
                group.id.clone_from(&original.id);
                group.name.clone_from(&original.name);
                group.linked_group_id.clone_from(&original.linked_group_id);
                match (&mut group.transformation, &original.transformation) {
                    (Some(own), Some(was)) => own.clone_from(was),
                    (own, was) => own.clone_from(was),
                }
                restore_all(&mut group.children, &original.children, later, changed)
            }
            (NodeKind::Patch(patch), NodeKind::Patch(original)) => {
                let map_model::io::map_reader::Patch {
                    material_name,
                    rows,
                    columns,
                    control_points,
                    id,
                    line,
                    subdivisions,
                    parameters,
                } = original;
                patch.material_name.clone_from(material_name);
                patch.control_points.clone_from(control_points);
                (patch.rows, patch.columns) = (*rows, *columns);
                (patch.id, patch.line) = (*id, *line);
                (patch.subdivisions, patch.parameters) = (*subdivisions, *parameters);
                changed(now.id, false);
                true
            }
            _ => false,
        }
    }

    fn restore_all<'a>(
        now: &'a mut [Node],
        was: &'a [Node],
        later: &mut Later<'a>,
        changed: &mut impl FnMut(NodeId, bool),
    ) -> bool {
        now.len() == was.len()
            && now
                .iter_mut()
                .zip(was)
                .all(|(now, was)| now.id == was.id && restore(now, was, later, changed))
    }

    fn walk<'a>(
        nodes: &'a mut [Node],
        before: &'a [Node],
        found: &mut usize,
        later: &mut Later<'a>,
        changed: &mut impl FnMut(NodeId, bool),
    ) -> bool {
        nodes.iter_mut().all(|node| {
            // Nodes that stand together mostly have ids in order, so the next one is
            // looked at before the list is searched.
            let at = match before.get(*found) {
                Some(next) if next.id == node.id => Ok(*found),
                _ => before.binary_search_by_key(&node.id, |was| was.id),
            };
            if let Ok(at) = at {
                *found += 1;
                return restore(node, &before[at], later, changed);
            }
            match &mut node.kind {
                NodeKind::Group(group) => walk(&mut group.children, before, found, later, changed),
                NodeKind::Entity(entity) => {
                    walk(&mut entity.children, before, found, later, changed)
                }
                NodeKind::Layer(layer) => walk(&mut layer.children, before, found, later, changed),
                NodeKind::Brush(_) | NodeKind::Patch(_) => true,
            }
        })
    }

    let mut found = 0;
    let mut later = many.then(|| Vec::with_capacity(before.len()));
    let mut layers = world.layers.iter_mut();
    let done = layers
        .all(|layer| walk(&mut layer.children, before, &mut found, &mut later, changed))
        && found == before.len();
    if done {
        later
            .unwrap_or_default()
            .into_par_iter()
            .for_each(|(brush, original)| brush.put_back(original));
    }
    done
}

/// Whether two snapshots of a node hold the same thing, everything under it included.
/// Brushes are compared by their vertices and faces.
fn same_node(was: &Node, now: &Node) -> bool {
    use node::NodeKind;
    let same_children = |was: &[Node], now: &[Node]| {
        was.len() == now.len() && was.iter().zip(now).all(|(a, b)| same_node(a, b))
    };
    // Taken apart by name, so a new field cannot be left out of the comparison.
    was.id == now.id
        && match (&was.kind, &now.kind) {
            (NodeKind::Brush(a), NodeKind::Brush(b)) => {
                fn corners(
                    brush: &map_model::brush::Brush,
                ) -> impl Iterator<Item = super::Vec3d> + '_ {
                    brush.geometry().vertices().iter().map(|v| v.position)
                }
                a.faces() == b.faces() && corners(a).eq(corners(b))
            }
            (NodeKind::Patch(a), NodeKind::Patch(b)) => a == b,
            (NodeKind::Entity(a), NodeKind::Entity(b)) => {
                let node::EntityNode {
                    properties,
                    children,
                } = a;
                *properties == b.properties && same_children(children, &b.children)
            }
            (NodeKind::Group(a), NodeKind::Group(b)) => {
                let node::Group {
                    id,
                    name,
                    linked_group_id,
                    transformation,
                    children,
                } = a;
                *id == b.id
                    && *name == b.name
                    && *linked_group_id == b.linked_group_id
                    && *transformation == b.transformation
                    && same_children(children, &b.children)
            }
            // A layer is never part of a drag's snapshot.
            _ => false,
        }
}

#[cfg(test)]
mod adopt_tests {
    use super::*;
    use geometry_math::{bbox::Bbox3d, vec::Vec3d};
    #[test]
    fn a_difference_at_any_depth_makes_two_snapshots_differ() {
        let d = Document::new(Default::default());
        let brush = |to| {
            let bounds = Bbox3d::from_scalars(0., to);
            let brush = map_model::shapes::create_cuboid(&d.world_bounds(), &bounds, "stone");
            Node::new(node::NodeKind::Brush(brush.unwrap()))
        };
        let (leaf, wider) = (brush(8.), brush(16.));
        let (door, group) = (Node::new(leaf.kind.clone()).id, wider.id);
        let nested = |name: &str, speed: &str, leaf: &Node| {
            let entity = node::NodeKind::Entity(node::EntityNode {
                properties: vec![("speed".into(), speed.into())],
                children: vec![leaf.clone()],
            });
            let nested = node::NodeKind::Group(node::Group {
                id: "1".into(),
                name: name.into(),
                linked_group_id: None,
                transformation: None,
                children: vec![Node::with_id(door, entity)],
            });
            Node::with_id(group, nested)
        };
        let was = nested("a", "100", &leaf);
        assert!(same_node(&was, &nested("a", "100", &leaf)));
        assert!(!same_node(&was, &nested("b", "100", &leaf)));
        assert!(!same_node(&was, &nested("a", "200", &leaf)));
        let reshaped = Node::with_id(leaf.id, wider.kind.clone());
        assert!(!same_node(&was, &nested("a", "100", &reshaped)));
        let renumbered = Node::new(leaf.kind.clone());
        assert!(!same_node(&was, &nested("a", "100", &renumbered)));
    }

    #[test]
    fn only_drag_steps_leave_the_look_of_the_faces_as_it_was() {
        use map_model::brush_face::{FaceColor, Rgb};
        let mut d = Document::new(Default::default());
        let cubes = ["stone", "wood"].into_iter().enumerate().map(|(at, name)| {
            let min = Vec3d::new(at as f64 * 64.0, 0.0, 0.0);
            let bounds = Bbox3d::new(min, min + Vec3d::fill(32.0));
            map_model::shapes::create_cuboid(&d.world_bounds(), &bounds, name).unwrap()
        });
        let cubes = cubes.collect();
        d.add_brushes(cubes);
        d.select_all();
        let look = |d: &Document| (d.materials_in_use(), d.used_face_colors());
        let (at, before) = (d.face_look_revision(), look(&d));

        d.begin_transaction();
        for _ in 0..3 {
            let content = d.content_revision();
            assert!(d.translate_selection(Vec3d::new(8.0, 0.0, 0.0)));
            assert_ne!(d.content_revision(), content);
            assert_eq!((d.face_look_revision(), look(&d)), (at, before.clone()));
        }
        d.rollback_transaction();
        assert_eq!((d.face_look_revision(), look(&d)), (at, before.clone()));
        assert!(d.translate_selection(Vec3d::new(8.0, 0.0, 0.0)));
        assert_eq!((d.face_look_revision(), look(&d)), (at, before.clone()));
        d.commit_transaction();

        let mut last = d.face_look_revision();
        let mut changed = |d: &Document| {
            let now = d.face_look_revision();
            std::mem::replace(&mut last, now) != now
        };
        d.begin_transaction();
        assert!(d.translate_selection(Vec3d::new(8.0, 0.0, 0.0)));
        assert!(d.set_face_color(Some(FaceColor::solid(Rgb::new(200, 10, 10)))) > 0);
        assert!(changed(&d) && look(&d) != before);
        d.rollback_transaction();
        assert!(changed(&d) && look(&d) == before);
        d.commit_transaction();
        changed(&d);
        assert!(d.replace_material("wood", "brick") > 0);
        assert!(changed(&d) && look(&d) != before);
        assert!(d.undo().is_some());
        assert!(changed(&d) && look(&d) == before);
    }

    #[test]
    fn vertex_drag_steps_in_kept_buffers_match_one_step_from_the_start() {
        let mut d = Document::new(Default::default());
        let originals: Vec<_> = (0..70)
            .map(|at| {
                let min = Vec3d::new(at as f64 * 64.0, 0.0, 0.0);
                let bounds = Bbox3d::new(min, min + Vec3d::fill(32.0));
                map_model::shapes::create_cuboid(&d.world_bounds(), &bounds, "stone").unwrap()
            })
            .collect();
        d.add_brushes(originals.clone());
        let nodes = &d.tree_world().layers[0].children;
        let ids: Vec<NodeId> = nodes.iter().map(|node| node.id).collect();
        // One upper corner of each: lifting it splits faces, so the corners are joined in
        // another way than they were.
        let handles: Vec<Vec3d> = originals.iter().map(|brush| brush.bounds().max).collect();
        d.select_all();
        d.begin_transaction();
        let state = |brush: &map_model::brush::Brush| format!("{brush:?}");
        for (step, delta) in [
            Vec3d::new(0.0, 0.0, 8.0),
            Vec3d::new(4.0, 0.0, 0.0),
            Vec3d::new(0.0, 0.0, -8.0),
            Vec3d::new(4.0, 4.0, 4.0),
            Vec3d::new(0.0, 0.0, 16.0),
            Vec3d::new(-8.0, -8.0, 0.0),
        ]
        .into_iter()
        .enumerate()
        {
            d.rollback_transaction();
            for (id, original) in ids.iter().zip(&originals) {
                assert_eq!(state(d.brush(*id).unwrap()), state(original), "step {step}");
            }
            assert!(d.move_handles(&handles, delta));
            for ((id, original), handle) in ids.iter().zip(&originals).zip(&handles) {
                let expected = original
                    .move_vertices(&[*handle], delta, crate::handle_tool::DRAG_EPSILON)
                    .unwrap();
                let moved = d.brush(*id).unwrap();
                assert_eq!(
                    moved.geometry().face_count(),
                    expected.geometry().face_count()
                );
                assert_eq!(moved.faces(), expected.faces(), "step {step}");
                moved.geometry().check_invariant().unwrap();
            }
        }
        assert!(d.commit_transaction());
        assert!(d.spare_nodes.is_empty());
        d.undo();
        for (id, original) in ids.iter().zip(&originals) {
            assert_eq!(state(d.brush(*id).unwrap()), state(original));
        }
    }

    #[test]
    fn adopting_world_discards_transaction_snapshot() {
        let mut d = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &Bbox3d::from_scalars(0., 8.),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
        let mut incoming = d.tree_world().clone();
        let node::NodeKind::Brush(brush) = &mut incoming.layers[0].children[0].kind else {
            panic!()
        };
        *brush = brush
            .translate(&d.world_bounds(), Vec3d::new(64., 0., 0.))
            .unwrap();
        d.begin_transaction();
        d.adopt_world(incoming);
        assert!(!d.in_transaction());
        d.cancel_transaction();
        assert_eq!(d.bounds().unwrap().min.x(), 64.);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod recovery_tests {
    use crate::{document::Document, history::CAPACITY, world::WorldBounds};
    use geometry_math::{bbox::Bbox3d, vec::Vec3d};
    use std::{
        panic::{catch_unwind, AssertUnwindSafe},
        rc::Rc,
    };
    fn cube(d: &mut Document) {
        let b = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &Bbox3d::from_scalars(-8., 8.),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![b]);
    }
    #[test]
    fn rejected_drag() {
        let mut d = Document::new(WorldBounds::default());
        cube(&mut d);
        d.select_all();
        let file =
            std::env::temp_dir().join(format!("heron-rejected-drag-{}.map", std::process::id()));
        assert!(!file.exists());
        d.save_as(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        let before = d.to_map_text();
        let steps = d.history_mark();
        d.set_on_edit(Rc::new(|_, _| panic!("unexpected send")));
        let old = crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.replace(256));
        d.begin_transaction();
        assert!(d.translate_selection(Vec3d::new(32., 0., 0.)));
        assert_ne!(before, d.to_map_text());
        let result = d.commit_transaction();
        crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.set(old));
        assert_eq!(before, d.to_map_text());
        assert_eq!(steps, d.history_mark());
        assert!(!d.can_repeat());
        assert!(
            !result && !d.is_modified(),
            "refused gesture must not appear committed or dirty"
        );
    }
    #[test]
    fn nested_groups() {
        let mut d = Document::new(WorldBounds::default());
        let e = catch_unwind(AssertUnwindSafe(|| {
            d.run_as_one_edit(|d| d.run_as_one_edit(|_| panic!("intentional")))
        }));
        assert!(e.is_err());
        for i in 0..CAPACITY + 7 {
            assert!(d.set_entity_property_on(&[Document::WORLDSPAWN], "message", &i.to_string()));
        }
        let mut n = 0;
        while d.undo().is_some() {
            n += 1;
        }
        assert_eq!(n, CAPACITY);
    }
    #[test]
    fn callback_unwind() {
        let mut d = Document::new(WorldBounds::default());
        cube(&mut d);
        cube(&mut d);
        let steps = d.history_mark();
        d.set_on_edit(Rc::new(|_, _| panic!("intentional callback unwind")));
        let panic = catch_unwind(AssertUnwindSafe(|| d.undo())).is_err();
        d.clear_on_edit();
        let after = d.history_mark();
        assert_eq!(d.brush_count(), 1);
        let redo = d.redo().is_some();
        assert!(panic && after == steps - 1 && redo);
    }

    #[test]
    fn changed_listener_panic_after_undo_keeps_redo() {
        let mut d = Document::new(WorldBounds::default());
        cube(&mut d);
        d.set_on_changed(Rc::new(|| panic!("intentional change callback")));
        assert!(catch_unwind(AssertUnwindSafe(|| d.undo())).is_err());
        d.set_on_changed(Rc::new(|| {}));
        assert!(d.redo().is_some());
        assert_eq!(d.brush_count(), 1);
    }
}
