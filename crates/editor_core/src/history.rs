//! Undo and redo.
//!
//! Each edit records the brushes it touched, before and after. Undoing restores the
//! "before" state and redoing restores the "after", so the two directions are the same
//! operation with the two halves swapped.
//!
//! This records what changed rather than snapshotting the whole document, so the memory
//! an edit costs is proportional to what it touched. Snapshotting would be simpler, but a
//! map with a few thousand brushes would make every nudge of one of them expensive.

use std::collections::VecDeque;

use map_model::node::Layer;
use map_model::node::Node;
use map_model::node::NodeId;
use map_model::node::NodeKind;
use map_model::PropertyText;

use crate::i18n::{counted, fill, tr};

/// How many edits can be undone.
///
/// Deep enough to cover any run of work a user would want back, and shallow enough that
/// a long session cannot grow without bound.
pub const CAPACITY: usize = 256;

/// How much of the undo stack is kept, in bytes.
///
/// The count alone is not a bound on memory. An edit holds the nodes it touched, before
/// and after, so one that moved a single brush is a few kilobytes and one that moved a
/// selection of four thousand is a couple of hundred megabytes -- and 256 of *those*
/// have no ceiling worth the name. Whichever limit bites first wins.
///
/// A quarter of a gigabyte is generous for the ordinary case (thousands of small edits
/// fit) and firm for the pathological one.
pub const BUDGET: usize = 256 * 1024 * 1024;

/// A rough count of the bytes a slice of nodes holds, for [`History`]'s budget.
///
/// An estimate, deliberately: what an allocator actually holds cannot be asked for, and
/// the number is only used to decide when the oldest step goes. It counts the things
/// that scale with the map -- a brush's faces and the winged-edge mesh under them, which
/// is the bulk of a brush -- and takes the rest at the size of the struct.
fn weigh(nodes: &[Node]) -> usize {
    weigh_beside(nodes, &[])
}

/// [`weigh`] for nodes kept in one step with `counted`, whose weight is already taken: a
/// brush sharing its buffers with the one in its place there holds nothing more. Renaming
/// a group or setting a property leaves every brush inside as it was.
fn weigh_beside(nodes: &[Node], counted: &[Node]) -> usize {
    nodes
        .iter()
        .enumerate()
        .map(|(at, node)| weigh_node(node, counted.get(at).filter(|was| was.id == node.id)))
        .sum()
}

fn properties_weight(properties: &[(PropertyText, PropertyText)]) -> usize {
    std::mem::size_of_val(properties)
        + properties
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity())
            .sum::<usize>()
}
fn layer_weight(layer: &Layer) -> usize {
    layer.id.as_ref().map_or(0, String::capacity)
        + layer.name.capacity()
        + layer.color.as_ref().map_or(0, String::capacity)
        + weigh(&layer.children)
}
fn weigh_node(node: &Node, counted: Option<&Node>) -> usize {
    let counted_children = match counted.map(|node| &node.kind) {
        Some(NodeKind::Group(group)) => group.children.as_slice(),
        Some(NodeKind::Entity(entity)) => &entity.children,
        _ => &[],
    };
    let inside = match &node.kind {
        NodeKind::Brush(brush)
            if counted.and_then(Node::as_brush).is_some_and(|was| {
                std::ptr::eq(was.faces(), brush.faces())
                    && std::ptr::eq(was.geometry(), brush.geometry())
            }) =>
        {
            0
        }
        NodeKind::Brush(brush) => {
            let geometry = brush.geometry();
            // Charge a full private copy to each step. A shared buffer
            // can outlive every other reference while this step is retained.
            std::mem::size_of_val(geometry)
                + std::mem::size_of::<Vec<map_model::brush_face::BrushFace>>()
                + (6 + geometry.face_count()) * std::mem::size_of::<usize>()
                + std::mem::size_of_val(brush.faces())
                + std::mem::size_of_val(geometry.vertices())
                + std::mem::size_of_val(geometry.half_edges())
                + std::mem::size_of_val(geometry.edges())
                + std::mem::size_of_val(geometry.faces())
                + brush
                    .faces()
                    .iter()
                    .map(|face| {
                        face.material_name.len()
                            + face.color.as_deref().map_or(0, std::mem::size_of_val)
                            + face
                                .primitive_uv
                                .as_deref()
                                .map_or(0, std::mem::size_of_val)
                            + face
                                .heretic2_lighting
                                .as_deref()
                                .map_or(0, std::mem::size_of_val)
                    })
                    .sum::<usize>()
        }
        NodeKind::Group(group) => {
            weigh_beside(&group.children, counted_children)
                + group.id.capacity()
                + group.name.capacity()
                + group.linked_group_id.as_ref().map_or(0, String::capacity)
                + group.transformation.as_ref().map_or(0, String::capacity)
        }
        NodeKind::Entity(entity) => {
            weigh_beside(&entity.children, counted_children) + properties_weight(&entity.properties)
        }
        NodeKind::Layer(layer) => layer_weight(layer),
        NodeKind::Patch(patch) => {
            std::mem::size_of_val(patch.control_points.as_slice()) + patch.material_name.capacity()
        }
    };
    std::mem::size_of::<Node>() + inside
}

/// One reversible edit.
///
/// Edits work on whole nodes rather than only on brushes, so moving a brush, renaming an
/// entity and deleting a group all undo through the same machinery.
#[derive(Debug, Clone)]
pub enum Edit {
    /// Nodes were replaced with new versions of themselves.
    Changed {
        /// What they were.
        before: Vec<Node>,
        /// What they became.
        after: Vec<Node>,
    },
    /// Nodes were added to a layer.
    Added {
        /// Which layer they went into, by its position in the world's layer list.
        layer: usize,
        /// The nodes, so redo can put them back.
        nodes: Vec<Node>,
    },
    /// Nodes were removed from a layer.
    Removed {
        /// Which layer they came out of.
        layer: usize,
        /// The nodes, so undo can put them back.
        nodes: Vec<Node>,
    },
    /// Root order within a layer, without copying brush geometry.
    Reordered {
        layer: usize,
        before: Vec<NodeId>,
        after: Vec<NodeId>,
    },
    /// A layer was put into the world's layer list at `index`, with what is on it.
    LayerInserted {
        /// Its position in the list.
        index: usize,
        /// The layer and its contents.
        layer: Layer,
    },
    /// A layer was taken out of the world's layer list.
    LayerRemoved {
        /// Its position in the list.
        index: usize,
        /// The layer and its contents, so undo can put it back.
        layer: Layer,
    },
    /// A layer's name changed. Its contents are not part of this, and the two layers
    /// here hold none.
    LayerChanged {
        /// Its position in the list.
        index: usize,
        /// What it was.
        before: Layer,
        /// What it became.
        after: Layer,
    },
    /// Worldspawn's properties changed: the map's own keys, such as `wad` and `message`.
    WorldChanged {
        /// What they were.
        before: Vec<(PropertyText, PropertyText)>,
        /// What they became.
        after: Vec<(PropertyText, PropertyText)>,
    },
    /// Several edits that are one thing to the user.
    ///
    /// A CSG operation takes brushes out and puts others in, and someone who asked for
    /// one thing expects one press of undo to take it back. The parts are applied in
    /// order and undone in reverse, which is what makes putting back what was removed
    /// happen after taking away what was added.
    Batch(Vec<Edit>),
}

impl Edit {
    /// Roughly what this edit holds, in bytes. See [`weigh`].
    pub fn weight(&self) -> usize {
        match self {
            Edit::Changed { before, after } => weigh(before) + weigh_beside(after, before),
            Edit::Added { nodes, .. } | Edit::Removed { nodes, .. } => weigh(nodes),
            Edit::Reordered { before, after, .. } => {
                (before.len() + after.len()) * std::mem::size_of::<NodeId>()
            }
            Edit::LayerInserted { layer, .. } | Edit::LayerRemoved { layer, .. } => {
                layer_weight(layer) + std::mem::size_of::<Layer>()
            }
            Edit::LayerChanged { before, after, .. } => {
                2 * std::mem::size_of::<Layer>() + layer_weight(before) + layer_weight(after)
            }
            Edit::WorldChanged { before, after } => {
                properties_weight(before) + properties_weight(after)
            }
            Edit::Batch(parts) => parts
                .capacity()
                .saturating_mul(std::mem::size_of::<Edit>())
                .saturating_add(parts.iter().map(Edit::weight).sum::<usize>()),
        }
    }

    /// Returns this edit with its two directions swapped.
    ///
    /// Applying an edit and then its reverse leaves the document as it was, which is what
    /// makes undo and redo the same machinery.
    pub fn reversed(self) -> Self {
        match self {
            Edit::Changed { before, after } => Edit::Changed {
                before: after,
                after: before,
            },
            Edit::Added { layer, nodes } => Edit::Removed { layer, nodes },
            Edit::LayerInserted { index, layer } => Edit::LayerRemoved { index, layer },
            Edit::LayerRemoved { index, layer } => Edit::LayerInserted { index, layer },
            Edit::LayerChanged {
                index,
                before,
                after,
            } => Edit::LayerChanged {
                index,
                before: after,
                after: before,
            },
            Edit::Removed { layer, nodes } => Edit::Added { layer, nodes },
            Edit::WorldChanged { before, after } => Edit::WorldChanged {
                before: after,
                after: before,
            },
            Edit::Reordered {
                layer,
                before,
                after,
            } => Edit::Reordered {
                layer,
                before: after,
                after: before,
            },
            Edit::Batch(parts) => {
                Edit::Batch(parts.into_iter().rev().map(Edit::reversed).collect())
            }
        }
    }

    /// Returns a short description, for the status line.
    pub fn description(&self) -> String {
        match self {
            Edit::Changed { after, .. } => fill("change {}", &[&counted(after.len(), "object")]),
            Edit::Added { nodes, .. } => fill("add {}", &[&counted(nodes.len(), "object")]),
            Edit::Removed { nodes, .. } => fill("delete {}", &[&counted(nodes.len(), "object")]),
            Edit::Reordered { .. } => tr("reorder objects").into(),
            Edit::LayerInserted { layer, .. } => fill("add layer {}", &[&layer.name]),
            Edit::LayerRemoved { layer, .. } => fill("remove layer {}", &[&layer.name]),
            Edit::LayerChanged { before, after, .. } if before.name == after.name => {
                fill("change {}", &[&after.name])
            }
            Edit::LayerChanged { after, .. } => fill("rename layer to {}", &[&after.name]),
            // Worldspawn is one object to the user, like any entity.
            Edit::WorldChanged { .. } => fill("change {}", &[&counted(1, "object")]),
            // The last part is what the operation left behind, which is the half worth
            // naming: "add six objects" says more than "a batch of two".
            Edit::Batch(parts) => parts
                .last()
                .map_or_else(|| tr("do nothing").to_string(), Edit::description),
        }
    }
}

/// Reversing an edit only swaps its endpoints. Cache the cost once so
/// Undo, Redo and eviction don't have to walk its entire geometry again.
#[derive(Debug)]
struct Step {
    edit: Edit,
    bytes: usize,
}

impl Step {
    fn new(edit: Edit) -> Self {
        Self {
            bytes: edit.weight(),
            edit,
        }
    }
}

/// The undo and redo stacks.
#[derive(Debug)]
pub struct History {
    saved_mark: Option<usize>,
    undo: VecDeque<Step>,
    /// Number of steps removed from the front; marks remain stable after eviction.
    offset: usize,
    /// Scoped operations retain their pending steps until they can be combined.
    group_depth: usize,
    redo: Vec<Step>,
    /// What the undo stack weighs, by [`Edit::weight`], kept as steps go on and come off
    /// rather than recomputed -- the estimate walks every node it holds.
    weight: usize,
    /// The most the undo stack may weigh. [`BUDGET`] unless a caller says otherwise,
    /// which only the tests do -- they would otherwise have to build a quarter of a
    /// gigabyte of geometry to reach it.
    budget: usize,
}

impl Default for History {
    fn default() -> Self {
        History {
            saved_mark: Some(0),
            undo: VecDeque::new(),
            offset: 0,
            group_depth: 0,
            redo: Vec::new(),
            weight: 0,
            budget: BUDGET,
        }
    }
}

impl History {
    /// Creates an empty history.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_budget(budget: usize) -> Self {
        Self {
            budget,
            ..Self::new()
        }
    }

    /// Records an edit that has just been applied.
    ///
    /// This clears the redo stack: once the document has moved in a new direction, the
    /// edits that were undone can no longer be replayed onto it.
    pub fn record(&mut self, edit: Edit) {
        if self.saved_mark.is_some_and(|saved| saved > self.mark()) {
            self.saved_mark = None;
        }
        let step = Step::new(edit);
        self.weight += step.bytes;
        self.undo.push_back(step);
        self.forget_the_oldest();
        self.redo.clear();
    }

    /// The newest step is retained even when it exceeds the budget by itself.
    pub(crate) fn last_recorded(&self) -> &Edit {
        &self.undo.back().expect("a step was just recorded").edit
    }

    pub(crate) fn mark_saved(&mut self) {
        self.saved_mark = Some(self.mark());
    }
    pub(crate) fn invalidate_saved(&mut self) {
        self.saved_mark = None;
    }
    pub(crate) fn is_saved(&self) -> bool {
        self.saved_mark == Some(self.mark())
    }

    /// Drops the oldest steps until the stack is within both limits.
    ///
    /// The newest is never dropped, however heavy: an edit that on its own exceeds the
    /// budget is exactly the one a person most wants back, and refusing to hold it would
    /// make undo quietly do nothing.
    fn forget_the_oldest(&mut self) {
        if self.group_depth > 0 {
            return;
        }
        while self.undo.len() > 1 && (self.undo.len() > CAPACITY || self.weight > self.budget) {
            let dropped = self.undo.pop_front().expect("at least two steps");
            self.offset += 1;
            self.weight = self.weight.saturating_sub(dropped.bytes);
        }
    }

    /// How many undo steps are currently retained.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// A position for coalescing subsequent edits, stable when old steps are evicted.
    pub fn mark(&self) -> usize {
        self.offset + self.undo.len()
    }

    pub(crate) fn begin_group(&mut self) -> usize {
        self.group_depth += 1;
        self.mark()
    }

    pub(crate) fn end_group(&mut self, mark: usize) {
        self.coalesce_since(mark);
        self.group_depth -= 1;
        self.forget_the_oldest();
    }

    /// Folds every step recorded since `mark` into one, so a run of separate edits undoes
    /// in a single press. A no-op when nothing was recorded since.
    ///
    /// Flattens nested batches and retains only the endpoints of consecutive changes
    /// to the same nodes. Long slider gestures keep one original and one final snapshot.
    pub fn coalesce_since(&mut self, mark: usize) {
        let end = self.mark();
        let mark = mark.saturating_sub(self.offset).min(self.undo.len());
        let saved_ahead = self.saved_mark.and_then(|m| m.checked_sub(end));
        if self
            .saved_mark
            .is_some_and(|saved| saved > self.offset + mark && saved < end)
        {
            self.saved_mark = None;
        }
        let mut pending = Vec::with_capacity(self.undo.len() - mark);
        for step in self.undo.drain(mark..).rev() {
            self.weight = self.weight.saturating_sub(step.bytes);
            pending.push(step.edit);
        }
        let mut combined = Vec::new();
        while let Some(edit) = pending.pop() {
            if let Edit::Batch(parts) = edit {
                pending.extend(parts.into_iter().rev());
                continue;
            }
            match (combined.last_mut(), edit) {
                (
                    Some(Edit::Changed { after, .. }),
                    Edit::Changed {
                        before,
                        after: next,
                    },
                ) if after.len() == before.len()
                    && before.len() == next.len()
                    && after.iter().zip(&before).all(|(a, b)| a.id == b.id)
                    && before.iter().zip(&next).all(|(a, b)| a.id == b.id) =>
                {
                    *after = next;
                }
                (
                    Some(Edit::WorldChanged { after, .. }),
                    Edit::WorldChanged { after: next, .. },
                ) => {
                    *after = next;
                }
                (_, edit) => combined.push(edit),
            }
        }
        let edit = match combined.len() {
            0 => return,
            1 => combined.pop().expect("one edit"),
            _ => Edit::Batch(combined),
        };
        let step = Step::new(edit);
        self.weight += step.bytes;
        self.undo.push_back(step);
        if let Some(distance) = saved_ahead {
            // A saved state on the redo stack moves with the end of the undo stack.
            self.saved_mark = Some(self.mark() + distance);
        }
    }

    /// Updates snapshots after Save As rebases file-backed resources.
    pub(crate) fn visit_nodes_mut(&mut self, mut visit: impl FnMut(&mut Node)) {
        fn visit_edit(edit: &mut Edit, visit: &mut impl FnMut(&mut Node)) {
            match edit {
                Edit::Changed { before, after } => {
                    before.iter_mut().for_each(&mut *visit);
                    after.iter_mut().for_each(&mut *visit);
                }
                Edit::Added { nodes, .. } | Edit::Removed { nodes, .. } => {
                    nodes.iter_mut().for_each(visit);
                }
                Edit::LayerInserted { layer, .. } | Edit::LayerRemoved { layer, .. } => {
                    layer.children.iter_mut().for_each(visit);
                }
                Edit::LayerChanged { before, after, .. } => {
                    before.children.iter_mut().for_each(&mut *visit);
                    after.children.iter_mut().for_each(visit);
                }
                Edit::Batch(parts) => parts.iter_mut().for_each(|part| visit_edit(part, visit)),
                Edit::WorldChanged { .. } | Edit::Reordered { .. } => {}
            }
        }
        for entry in self.undo.iter_mut().chain(&mut self.redo) {
            visit_edit(&mut entry.edit, &mut visit);
            entry.bytes = entry.edit.weight();
        }
        self.weight = self.undo.iter().map(|step| step.bytes).sum();
        self.forget_the_oldest();
    }

    /// Replaces the latest insertion while a shape is still being configured.
    /// A strict ID check prevents amending unrelated history; only the latest
    /// geometry is retained, rather than a batch containing every intermediate mesh.
    pub(crate) fn amend_added(
        &mut self,
        layer: usize,
        ids: &[map_model::node::NodeId],
        nodes: Vec<Node>,
    ) -> bool {
        let invalidates_saved = self.saved_mark.is_some_and(|saved| saved >= self.mark());
        let Some(Step {
            edit:
                Edit::Added {
                    layer: old_layer,
                    nodes: old,
                },
            bytes,
        }) = self.undo.back_mut()
        else {
            return false;
        };
        if *old_layer != layer
            || old.len() != ids.len()
            || !old.iter().zip(ids).all(|(n, id)| n.id == *id)
        {
            return false;
        }
        let before = *bytes;
        *old = nodes;
        if invalidates_saved {
            self.saved_mark = None;
        }
        *bytes = weigh(old);
        self.weight = self.weight.saturating_sub(before) + *bytes;
        self.redo.clear();
        self.forget_the_oldest();
        true
    }

    /// Takes the next edit to undo, and remembers it for redo.
    ///
    /// The caller applies the returned edit; it is already reversed.
    pub fn undo(&mut self) -> Option<Edit> {
        self.undo_with(Edit::clone)
    }

    /// Keep ownership in the history while the document applies the edit by reference.
    pub(crate) fn undo_with<T>(&mut self, apply: impl FnOnce(&Edit) -> T) -> Option<T> {
        let Step { edit, bytes } = self.undo.pop_back()?;
        self.weight = self.weight.saturating_sub(bytes);
        let inverse = edit.reversed();
        let result = apply(&inverse);
        self.redo.push(Step {
            edit: inverse.reversed(),
            bytes,
        });
        Some(result)
    }

    /// Takes the next edit to redo, and remembers it for undo.
    pub fn redo(&mut self) -> Option<Edit> {
        self.redo_with(Edit::clone)
    }

    pub(crate) fn redo_with<T>(&mut self, apply: impl FnOnce(&Edit) -> T) -> Option<T> {
        let step = self.redo.pop()?;
        let result = apply(&step.edit);
        self.weight += step.bytes;
        self.undo.push_back(step);
        self.forget_the_oldest();
        Some(result)
    }

    /// Returns what undoing would do, or `None` if there is nothing to undo. Kept for the
    /// tests and for a caller that wants to name the next step; the views no longer paint
    /// it.
    #[allow(dead_code)]
    pub fn next_undo(&self) -> Option<String> {
        self.undo.back().map(|s| s.edit.description())
    }

    /// Returns what redoing would do, or `None` if there is nothing to redo.
    #[allow(dead_code)]
    pub fn next_redo(&self) -> Option<String> {
        self.redo.last().map(|s| s.edit.description())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_model::node::EntityNode;

    #[test]
    fn repeated_coalescing_retains_endpoints_without_nested_batches() {
        let mut history = History::with_budget(1);
        let mark = history.mark();
        for value in 0..2000 {
            history.begin_group();
            history.record(Edit::WorldChanged {
                before: vec![("value".into(), value.to_string().into())],
                after: vec![("value".into(), (value + 1).to_string().into())],
            });
            history.end_group(mark);
        }
        assert_eq!(history.undo_len(), 1);
        let Edit::WorldChanged { before, after } = history.undo().unwrap() else {
            panic!("one flat change");
        };
        assert_eq!(before[0].1, "2000");
        assert_eq!(after[0].1, "0");
        assert!(matches!(history.redo(), Some(Edit::WorldChanged { .. })));
        assert_eq!(history.weight, history.undo[0].edit.weight());
    }

    #[test]
    fn coalescing_with_a_stable_mark_survives_capacity_eviction() {
        let mut history = History::new();
        for layer in 0..CAPACITY {
            history.record(Edit::Added {
                layer,
                nodes: vec![],
            });
        }
        let mark = history.mark();
        history.record(Edit::Added {
            layer: 1000,
            nodes: vec![],
        });
        history.record(Edit::Added {
            layer: 1001,
            nodes: vec![],
        });
        history.coalesce_since(mark);
        assert_eq!(history.undo_len(), CAPACITY - 1);
        let Edit::Batch(parts) = history.undo().unwrap() else {
            panic!("one combined undo")
        };
        assert_eq!(parts.len(), 2);
        assert!(matches!(parts[0], Edit::Removed { layer: 1001, .. }));
        assert!(matches!(parts[1], Edit::Removed { layer: 1000, .. }));
        let Edit::Batch(parts) = history.redo().unwrap() else {
            panic!("one combined redo")
        };
        assert!(matches!(parts[0], Edit::Added { layer: 1000, .. }));
        assert!(matches!(parts[1], Edit::Added { layer: 1001, .. }));
    }

    #[test]
    fn grouped_edits_survive_budget_eviction_and_nested_groups() {
        let mut history = History {
            budget: 1,
            ..History::new()
        };
        let outer = history.begin_group();
        history.record(Edit::WorldChanged {
            before: vec![],
            after: vec![("a".into(), "first".into())],
        });
        let inner = history.begin_group();
        for _ in 0..CAPACITY + 2 {
            history.record(Edit::WorldChanged {
                before: vec![],
                after: vec![("b".into(), "second".into())],
            });
        }
        history.end_group(inner);
        history.end_group(outer);
        assert_eq!(history.undo_len(), 1);
        let Edit::WorldChanged { before, after } = history.undo().unwrap() else {
            panic!("coalesced world change")
        };
        assert_eq!(before, vec![("b".into(), "second".into())]);
        assert!(
            after.is_empty(),
            "undo restores the state before the outer group"
        );
        assert!(history.undo().is_none());
        assert!(history.redo().is_some());
        assert_eq!(
            history.weight,
            history.undo.iter().map(|s| s.edit.weight()).sum::<usize>()
        );
    }

    #[test]
    fn coalescing_preserves_a_saved_state_on_the_redo_stack() {
        let mut h = History::new();
        for i in 0..3 {
            h.record(edit(i));
        }
        h.mark_saved();
        h.undo();
        h.coalesce_since(0);
        assert!(!h.is_saved());
        h.redo();
        assert!(h.is_saved());
        h.record(edit(3));
        assert!(!h.is_saved());
    }

    #[test]
    fn rebasing_redo_payloads_recomputes_cached_weights() {
        let mut history = History::new();
        history.record(Edit::Added {
            layer: 0,
            nodes: vec![a_brush_node()],
        });
        history.undo();
        history.visit_nodes_mut(|node| {
            node.kind = NodeKind::Entity(map_model::node::EntityNode {
                properties: vec![("name".into(), "m".repeat(4096).into())],
                children: Vec::new(),
            })
        });
        let edited = history.redo().unwrap();
        assert_eq!(history.weight, edited.weight());
        history.undo();
        assert_eq!(history.weight, 0);
    }

    fn edit(n: usize) -> Edit {
        Edit::Added {
            layer: n,
            nodes: Vec::new(),
        }
    }

    #[test]
    fn an_empty_history_has_nothing_to_do() {
        let mut history = History::new();
        assert_eq!(history.next_undo(), None);
        assert_eq!(history.next_redo(), None);
        assert!(history.undo().is_none());
        assert!(history.redo().is_none());
    }

    #[test]
    fn moving_history_between_stacks_keeps_owned_payloads() {
        let mut history = History::new();
        let before: Vec<(PropertyText, PropertyText)> =
            vec![("key".into(), "x".repeat(4096).into())];
        let pointer = before[0].1.as_ptr();
        history.record(Edit::WorldChanged {
            before,
            after: vec![],
        });
        for _ in 0..4 {
            history
                .undo_with(|edit| {
                    let Edit::WorldChanged { after, .. } = edit else {
                        panic!()
                    };
                    assert_eq!(after[0].1.as_ptr(), pointer);
                })
                .unwrap();
            history
                .redo_with(|edit| {
                    let Edit::WorldChanged { before, .. } = edit else {
                        panic!()
                    };
                    assert_eq!(before[0].1.as_ptr(), pointer);
                })
                .unwrap();
        }
    }

    #[test]
    fn undoing_moves_an_edit_onto_the_redo_stack() {
        let mut history = History::new();
        history.record(edit(1));

        assert!(history.next_undo().is_some());
        assert!(history.next_redo().is_none());

        let undone = history.undo().expect("there is something to undo");
        // What comes back is reversed, ready to apply.
        assert!(matches!(undone, Edit::Removed { layer: 1, .. }));
        assert!(history.next_undo().is_none());
        assert!(history.next_redo().is_some());

        let redone = history.redo().expect("there is something to redo");
        assert!(matches!(redone, Edit::Added { layer: 1, .. }));
        assert!(history.next_undo().is_some());
        assert!(history.next_redo().is_none());
    }

    #[test]
    fn a_new_edit_discards_what_was_undone() {
        let mut history = History::new();
        history.record(edit(1));
        history.undo();
        assert!(history.next_redo().is_some());

        history.record(edit(2));
        // The document has moved in a new direction, so the old branch is gone.
        assert!(history.next_redo().is_none());
    }

    #[test]
    fn edits_undo_in_the_order_they_were_made_reversed() {
        let mut history = History::new();
        history.record(edit(1));
        history.record(edit(2));
        history.record(edit(3));

        for expected in [3, 2, 1] {
            let undone = history.undo().expect("there is something to undo");
            let Edit::Removed { layer, .. } = undone else {
                panic!("expected a reversed add");
            };
            assert_eq!(layer, expected);
        }
        assert!(history.next_undo().is_none());
    }

    #[test]
    fn the_history_does_not_grow_without_bound() {
        let mut history = History::new();
        for i in 0..CAPACITY + 50 {
            history.record(edit(i));
        }
        assert_eq!(history.undo.len(), CAPACITY);
        // The oldest edits fell off the bottom, so the first one still there is not 0.
        let Edit::Added { layer, .. } = history.undo[0].edit else {
            panic!("expected an add");
        };
        assert_eq!(layer, 50);
    }

    /// A cube's worth of node, so a test edit weighs something real.
    fn a_brush_node() -> Node {
        let world = geometry_math::bbox::Bbox3d::from_scalars(-16384.0, 16384.0);
        let brush = map_model::shapes::create_cuboid(
            &world,
            &geometry_math::bbox::Bbox3d::from_scalars(-8.0, 8.0),
            "stone",
        )
        .expect("a cube");
        Node::new(NodeKind::Brush(brush))
    }

    #[test]
    fn a_brush_weighs_more_than_the_node_around_it() {
        let weight = weigh(&[a_brush_node()]);
        println!("a cube node weighs {weight} bytes");
        // The faces alone are six of them; the winged-edge mesh under them is the bulk.
        assert!(
            weight > 6 * std::mem::size_of::<map_model::brush_face::BrushFace>(),
            "a cube weighed {weight}, which is less than its faces"
        );
    }

    #[test]
    fn a_change_counts_the_brushes_both_sides_share_once() {
        let entity = |value: &str, children: Vec<Node>| {
            NodeKind::Entity(EntityNode {
                properties: vec![("message".into(), value.into())],
                children,
            })
        };
        let brushes: Vec<Node> = (0..20).map(|_| a_brush_node()).collect();
        let was = Node::new(entity("a", brushes.clone()));
        let now = Node::with_id(was.id, entity("b", brushes.clone()));
        let one = weigh(std::slice::from_ref(&was));
        let renamed = Edit::Changed {
            before: vec![was.clone()],
            after: vec![now],
        };
        assert!(
            renamed.weight() < one + one / 4,
            "{} of {one}",
            renamed.weight()
        );
        // Brushes built again are held twice.
        let rebuilt = brushes
            .iter()
            .map(|node| Node::with_id(node.id, a_brush_node().kind))
            .collect();
        let moved = Edit::Changed {
            after: vec![Node::with_id(was.id, entity("a", rebuilt))],
            before: vec![was],
        };
        assert_eq!(moved.weight(), 2 * one);
    }

    #[test]
    fn heavy_edits_are_held_to_the_budget_long_before_the_count() {
        let one = weigh(&[a_brush_node()]);
        // A budget of three brushes, so the rule can be watched rather than inferred.
        let mut history = History {
            budget: one * 3,
            ..History::default()
        };
        for layer in 0..10 {
            history.record(Edit::Added {
                layer,
                nodes: vec![a_brush_node()],
            });
        }
        assert!(
            history.weight <= history.budget,
            "the stack weighs {}",
            history.weight
        );
        assert!(
            history.undo.len() < CAPACITY,
            "ten steps fit the count; it is the budget that must have stopped this at {}",
            history.undo.len()
        );
        // What is left is the newest, in order.
        let Edit::Added { layer, .. } = history.undo[history.undo.len() - 1].edit else {
            panic!("expected an add");
        };
        assert_eq!(layer, 9);
    }

    #[test]
    fn one_edit_larger_than_the_whole_budget_is_still_kept() {
        let mut history = History {
            budget: 1,
            ..History::default()
        };
        history.record(Edit::Added {
            layer: 0,
            nodes: vec![a_brush_node()],
        });
        history.record(Edit::Added {
            layer: 1,
            nodes: vec![a_brush_node()],
        });
        assert_eq!(
            history.undo.len(),
            1,
            "the newest step is never the one dropped"
        );
        assert!(
            history.weight > history.budget,
            "and it is over the budget on its own"
        );
        let Edit::Added { layer, .. } = history.undo[0].edit else {
            panic!("expected an add");
        };
        assert_eq!(layer, 1);
    }

    #[test]
    fn undoing_and_redoing_keep_the_running_weight_honest() {
        let mut history = History::new();
        for layer in 0..4 {
            history.record(Edit::Added {
                layer,
                nodes: vec![a_brush_node()],
            });
        }
        let full = history.weight;
        history.undo();
        history.undo();
        assert_eq!(
            history.weight,
            history.undo.iter().map(|s| s.edit.weight()).sum::<usize>()
        );
        history.redo();
        history.redo();
        assert_eq!(history.weight, full, "back where it started");
    }

    #[test]
    fn reversing_twice_gives_back_the_original() {
        let original = Edit::Changed {
            before: Vec::new(),
            after: Vec::new(),
        };
        assert!(matches!(
            original.reversed().reversed(),
            Edit::Changed { .. }
        ));

        assert!(matches!(edit(1).reversed().reversed(), Edit::Added { .. }));
    }

    #[test]
    fn descriptions_read_as_actions() {
        assert_eq!(
            Edit::Added {
                layer: 0,
                nodes: Vec::new()
            }
            .description(),
            "add 0 objects"
        );
    }
    #[test]
    fn entity_property_payload_counts_towards_history_budget() {
        let node = Node::new(NodeKind::Entity(map_model::node::EntityNode {
            properties: vec![("payload".into(), "x".repeat(4096).into())],
            children: vec![],
        }));
        let edit = Edit::Changed {
            before: vec![node.clone()],
            after: vec![node],
        };
        assert!(edit.weight() >= 8192);
        let mut history = History {
            budget: edit.weight() + 1,
            ..History::new()
        };
        history.record(edit.clone());
        history.record(edit);
        assert_eq!(history.undo.len(), 1);
    }
}

#[test]
fn batch_weight_includes_the_allocation_for_inline_edits() {
    let v: Vec<Edit> = (0..16)
        .map(|_| Edit::Reordered {
            layer: 0,
            before: vec![map_model::node::NodeId(1), map_model::node::NodeId(2)],
            after: vec![map_model::node::NodeId(2), map_model::node::NodeId(1)],
        })
        .collect();
    let lower = std::mem::size_of_val(v.as_slice());
    let w = Edit::Batch(v).weight();
    assert!(w >= lower);
}
