//! Document operations for entities.

use super::{
    node, DefaultProperties, Document, Edit, EntityNode, EntityUnder, HashSet, Node, NodeId,
    NodeKind, Vec3d,
};

impl Document {
    /// Stands for worldspawn in the entity property calls, which name entities by node
    /// and worldspawn has none: `set_entity_property_on(&[Document::WORLDSPAWN], ...)`
    /// sets a key of the map itself. Minted ids never take it.
    pub const WORLDSPAWN: NodeId = NodeId(0);

    /// The class of the entity with the given id, if it is one.
    pub fn classname_of(&self, id: NodeId) -> Option<String> {
        let NodeKind::Entity(entity) = &node::find_node(&self.tree.world, id)?.kind else {
            return None;
        };
        entity.classname().map(str::to_owned)
    }

    /// The entity the given node is or belongs to, worldspawn aside, with its class.
    ///
    /// `findContainingEntity`: a point entity is the node itself, a brush reports the
    /// brush entity it is part of. Worldspawn is left out, since "the brush belongs to the
    /// world" is not an entity worth naming.
    pub fn entity_around(&self, id: NodeId) -> Option<EntityUnder> {
        node::entities_with_ids(&self.tree.world)
            .into_iter()
            .find(|(entity_id, entity)| {
                *entity_id == id || entity.children.iter().any(|child| child.id == id)
            })
            .and_then(|(entity_id, entity)| {
                entity
                    .classname()
                    .filter(|name| !name.eq_ignore_ascii_case("worldspawn"))
                    .map(|name| EntityUnder {
                        id: entity_id,
                        classname: name.to_string(),
                        is_brush_entity: entity.is_brush_entity(),
                    })
            })
    }

    /// Moves the selected brushes and patches beside an entity into the given
    /// brush entity.
    ///
    /// `moveToEntity` with the entity `findNewParentEntityForNodes` picks, which the menu
    /// works out from what the pointer is over. The brushes stay selected; one undo step
    /// puts them back in their original group or layer. Returns how many moved.
    pub fn move_selection_to_entity(&mut self, target: NodeId) -> usize {
        let Some(layer) = node::layer_of(&self.tree.world, target) else {
            return 0;
        };
        if !matches!(
            node::find_node(&self.tree.world, target).map(|n| &n.kind),
            Some(NodeKind::Entity(_))
        ) {
            return 0;
        }
        // Restrict the move to the entity's immediate siblings. A brush inside a
        // different entity or group must keep its existing owner.
        fn parent_group(nodes: &[Node], target: NodeId) -> Option<NodeId> {
            for node in nodes {
                if let NodeKind::Group(group) = &node.kind {
                    if group.children.iter().any(|n| n.id == target) {
                        return Some(node.id);
                    }
                    if let Some(parent) = parent_group(&group.children, target) {
                        return Some(parent);
                    }
                }
            }
            None
        }
        let parent = parent_group(&self.tree.world.layers[layer].children, target);
        let siblings = match parent.and_then(|id| node::find_node(&self.tree.world, id)) {
            Some(Node {
                kind: NodeKind::Group(group),
                ..
            }) => &group.children,
            _ => &self.tree.world.layers[layer].children,
        };
        let taken: Vec<_> = siblings
            .iter()
            .filter(|n| {
                self.selection.contains(&n.id)
                    && matches!(n.kind, NodeKind::Brush(_) | NodeKind::Patch(_))
            })
            .cloned()
            .collect();
        if taken.is_empty() {
            return 0;
        }
        let moved_ids: HashSet<_> = taken.iter().map(|n| n.id).collect();
        let count = moved_ids.len();
        if let Some(parent) = parent {
            let before = node::find_node(&self.tree.world, parent)
                .expect("parent was found")
                .clone();
            let mut after = before.clone();
            let NodeKind::Group(group) = &mut after.kind else {
                unreachable!()
            };
            group.children.retain(|n| !moved_ids.contains(&n.id));
            let entity = group
                .children
                .iter_mut()
                .find(|n| n.id == target)
                .expect("target is a sibling");
            let NodeKind::Entity(entity) = &mut entity.kind else {
                unreachable!()
            };
            entity.children.extend(taken);
            if !self.apply_and_record(Edit::Changed {
                before: vec![before],
                after: vec![after],
            }) {
                return 0;
            }
        } else {
            let before = node::find_node(&self.tree.world, target)
                .expect("target was found")
                .clone();
            let mut after = before.clone();
            let NodeKind::Entity(entity) = &mut after.kind else {
                unreachable!()
            };
            entity.children.extend(taken.iter().cloned());
            let original: Vec<_> = siblings.iter().map(|n| n.id).collect();
            let retained = original
                .iter()
                .copied()
                .filter(|id| !moved_ids.contains(id))
                .collect();
            if !self.apply_and_record(Edit::Batch(vec![
                Edit::Reordered {
                    layer,
                    before: original,
                    after: retained,
                },
                Edit::Removed {
                    layer,
                    nodes: taken,
                },
                Edit::Changed {
                    before: vec![before],
                    after: vec![after],
                },
            ])) {
                return 0;
            }
        }
        self.selection = moved_ids;
        self.face_selection.clear();
        self.mark_changed();
        count
    }

    /// Selects every entity of the given class, replacing what was selected.
    ///
    /// `selectEntitiesWithClassname`: the class is matched without regard to case, and
    /// worldspawn is left out since "select all worldspawn" would be "select the whole
    /// map". A point entity is taken by its own node; a brush entity is taken by its
    /// brushes, which is how a brush entity is held in the selection here. Anything on a
    /// hidden or locked layer is skipped, as it is for `select_all`.
    pub fn select_entities_with_classname(&mut self, classname: &str) -> usize {
        let mut picked = HashSet::default();
        let open = self.open_group_contents();
        node::visit_entities(&self.tree.world, |id, entity, layer| {
            let Some(name) = entity.classname() else {
                return;
            };
            if name.eq_ignore_ascii_case("worldspawn")
                || !name.eq_ignore_ascii_case(classname)
                || !self.is_editable_on(id, layer, &open)
            {
                return;
            }
            if entity.is_brush_entity() {
                picked.extend(
                    entity
                        .children
                        .iter()
                        .map(|n| n.id)
                        .filter(|&id| self.is_editable_on(id, layer, &open)),
                );
            } else {
                picked.insert(id);
            }
        });
        self.selection = picked;
        self.face_selection.clear();
        self.mark_selection_changed();
        self.selection.len()
    }

    /// The properties a new entity of the class starts with besides its classname.
    ///
    /// Those the class defines with a default are written out, so the entity looks in
    /// the editor the way it will behave in the game, when the game profile asks for it
    /// (`setDefaultProperties`, which Half-Life's sets and the Quake lineage's do not).
    pub(crate) fn new_entity_defaults(
        &self,
        classname: &str,
    ) -> Vec<(map_model::PropertyText, map_model::PropertyText)> {
        if !self.writes_default_properties {
            return Vec::new();
        }
        let Some(definition) = self.definitions.as_ref().and_then(|d| d.find(classname)) else {
            return Vec::new();
        };
        definition
            .properties
            .iter()
            .filter_map(|property| {
                let default = property.default.as_ref().filter(|d| !d.is_empty())?;
                Some((property.key.as_str().into(), default.as_str().into()))
            })
            .collect()
    }

    /// Places a point entity of the given class at the given position, and selects it.
    ///
    /// The origin is snapped by the caller; this puts it where it is told.
    pub fn create_point_entity(&mut self, classname: &str, origin: Vec3d) -> NodeId {
        self.insert_point_entity(classname, origin, std::iter::empty())
            .0
    }

    /// Keep the public ID-producing API, but let commands which report a
    /// result distinguish a rejected insertion. Include initial properties
    /// in the very same edit, so the session checks the complete entity.
    pub(crate) fn try_create_point_entity<'a>(
        &mut self,
        classname: &str,
        origin: Vec3d,
        properties: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Option<NodeId> {
        let (id, accepted) = self.insert_point_entity(classname, origin, properties);
        accepted.then_some(id)
    }

    fn insert_point_entity<'a>(
        &mut self,
        classname: &str,
        origin: Vec3d,
        properties: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> (NodeId, bool) {
        let mut entity = EntityNode {
            properties: vec![(
                map_model::entity_properties::keys::CLASSNAME.into(),
                classname.into(),
            )],
            children: Vec::new(),
        };
        entity.set_origin(origin);

        entity
            .properties
            .extend(self.new_entity_defaults(classname));

        for (key, value) in properties {
            entity.set_property(key, value);
        }
        let node = Node::new(NodeKind::Entity(entity));
        let id = node.id;
        let old = std::mem::replace(&mut self.selection, std::iter::once(id).collect());
        let accepted = self.apply_and_record(Edit::Added {
            layer: 0,
            nodes: vec![node],
        });
        if !accepted {
            self.selection = old;
        }
        (id, accepted)
    }

    /// Returns the entity the selection consists of, if it is exactly one.
    ///
    /// The property editor shows one entity at a time, since two entities of different
    /// classes have nothing in common to edit.
    pub fn selected_entity(&self) -> Option<(NodeId, &EntityNode)> {
        if self.selection.len() != 1 {
            return None;
        }
        let id = *self.selection.iter().next()?;
        match &node::find_node(&self.tree.world, id)?.kind {
            NodeKind::Entity(entity) => Some((id, entity)),
            _ => None,
        }
    }

    /// Sets a property on the given entity, adding it if it is not there.
    ///
    /// Returns whether the node was found and is an entity.
    pub fn set_entity_property(&mut self, id: NodeId, key: &str, value: &str) -> bool {
        self.change_entity(id, |entity| {
            match entity.properties.iter_mut().find(|(k, _)| k == key) {
                Some((_, existing)) => *existing = value.into(),
                None => entity.properties.push((key.into(), value.into())),
            }
        })
    }

    /// Which of a class's default values to write onto the entities that are selected.
    ///
    /// Controls how default properties are applied.
    pub fn set_default_properties(&mut self, mode: DefaultProperties) -> usize {
        // Gather all changes before applying any: a linked rebuild may replace sibling
        // entity IDs, and one user action should remain one Undo step.
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut written = 0;
        for (id, entity) in self.selected_entities() {
            let Some(definition) = entity
                .classname()
                .and_then(|name| self.definitions.as_ref()?.find(name))
            else {
                continue;
            };
            let mut changed = None;
            let mut count = 0;
            for property in &definition.properties {
                let Some(value) = &property.default else {
                    continue;
                };
                let present = entity.property(&property.key);
                let wanted = match mode {
                    DefaultProperties::Existing => present.is_some(),
                    DefaultProperties::Missing => present.is_none(),
                };
                if wanted && present != Some(value.as_str()) {
                    changed
                        .get_or_insert_with(|| entity.clone())
                        .set_property(&property.key, value.clone());
                    count += 1;
                }
            }
            if let Some(changed) = changed {
                before.push(Node {
                    id,
                    kind: NodeKind::Entity(entity.clone()),
                });
                after.push(Node {
                    id,
                    kind: NodeKind::Entity(changed),
                });
                written += count;
            }
        }
        if written > 0 && !self.apply_and_record(Edit::Changed { before, after }) {
            return 0;
        }
        written
    }

    /// Whether `key` is in the given entity's `_tb_protected_properties` list -- the keys
    /// it keeps its own value for when its linked group is synced from another member.
    pub fn is_entity_property_protected(&self, id: NodeId, key: &str) -> bool {
        match node::find_node(&self.tree.world, id).map(|node| &node.kind) {
            Some(NodeKind::Entity(entity)) => {
                entity.protected_properties().iter().any(|k| k == key)
            }
            _ => false,
        }
    }

    /// Whether the given node sits inside a linked group -- the only place a protected
    /// property does anything.
    pub fn node_is_in_linked_group(&self, id: NodeId) -> bool {
        self.any_in_linked_group(&[id])
    }

    /// Applies a change to the entity held by the given node, recording it for undo.
    fn change_entity(&mut self, id: NodeId, edit: impl FnOnce(&mut EntityNode)) -> bool {
        let mut edit = Some(edit);
        self.change_entities(&[id], move |entity| {
            if let Some(edit) = edit.take() {
                edit(entity);
            }
        })
    }

    /// Applies the same change to every entity in `ids`, as one undo step. The `edit`
    /// closure runs once per entity. Returns whether any were changed.
    ///
    /// [`Document::WORLDSPAWN`] among `ids` changes worldspawn's own properties, in the
    /// same step; its classname stays what it is.
    fn change_entities(&mut self, ids: &[NodeId], mut edit: impl FnMut(&mut EntityNode)) -> bool {
        let mut world = None;
        if ids.contains(&Self::WORLDSPAWN) {
            let mut changed = self.worldspawn();
            edit(&mut changed);
            let classname = map_model::entity_properties::keys::CLASSNAME;
            changed.properties.retain(|(key, _)| key != classname);
            let before = self.tree.world.properties.clone();
            // A map read from a file holds its classname among the keys; it stays put.
            if let Some(at) = before.iter().position(|(key, _)| key == classname) {
                let entry = before[at].clone();
                changed
                    .properties
                    .insert(at.min(changed.properties.len()), entry);
            }
            if changed.properties != before {
                world = Some(Edit::WorldChanged {
                    before,
                    after: changed.properties,
                });
            }
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let nodes = node::find_nodes(&self.tree.world, ids.iter().copied());
        for &id in ids {
            let Some(&node) = nodes.get(&id) else {
                continue;
            };
            let NodeKind::Entity(entity) = &node.kind else {
                continue;
            };
            // This helper edits properties only. A no-op needs no copy of the geometry.
            let mut changed = EntityNode {
                properties: entity.properties.clone(),
                children: Vec::new(),
            };
            edit(&mut changed);
            if changed.properties == entity.properties {
                continue;
            }
            changed.children.clone_from(&entity.children);
            before.push(node.clone());
            after.push(Node {
                id,
                kind: NodeKind::Entity(changed),
            });
        }
        let nodes = (!before.is_empty()).then_some(Edit::Changed { before, after });
        match (world, nodes) {
            (None, None) => false,
            (Some(edit), None) | (None, Some(edit)) => self.apply_and_record(edit),
            (Some(world), Some(nodes)) => self.apply_and_record(Edit::Batch(vec![world, nodes])),
        }
    }

    /// Worldspawn as an entity: its properties, classname first, and no brushes. What the
    /// Entity panel shows when nothing is selected.
    pub fn worldspawn(&self) -> EntityNode {
        let mut properties = vec![(
            map_model::entity_properties::keys::CLASSNAME.into(),
            map_model::entity_properties::values::WORLDSPAWN.into(),
        )];
        properties.extend(
            self.tree
                .world
                .properties
                .iter()
                .filter(|(key, _)| key != map_model::entity_properties::keys::CLASSNAME)
                .cloned(),
        );
        EntityNode {
            properties,
            children: Vec::new(),
        }
    }

    /// The selected entities, including the owners of selected brushes and patches.
    /// Each entity appears once even when several of its children are selected.
    pub fn selected_entities(&self) -> Vec<(NodeId, &EntityNode)> {
        if self.selection.is_empty() {
            return Vec::new();
        }
        // Keep direct lookups for small point-entity selections. Brush selections need
        // their owners, so resolve those in one tree walk rather than one per brush.
        if self.selection.len() <= 8 {
            let direct: Option<Vec<_>> = self
                .selection
                .iter()
                .map(|id| match &node::find_node(&self.tree.world, *id)?.kind {
                    NodeKind::Entity(entity) => Some((*id, entity)),
                    _ => None,
                })
                .collect();
            if let Some(entities) = direct {
                return entities;
            }
        }
        node::entities_with_ids(&self.tree.world)
            .into_iter()
            .filter(|(id, entity)| {
                self.selection.contains(id)
                    || entity
                        .children
                        .iter()
                        .any(|child| self.selection.contains(&child.id))
            })
            .collect()
    }

    /// Whether any of `ids` sits inside a linked group: [`Self::node_is_in_linked_group`]
    /// for many nodes in one walk of the tree.
    pub fn any_in_linked_group(&self, ids: &[NodeId]) -> bool {
        fn contains(nodes: &[Node], linked: bool, wanted: &impl Fn(NodeId) -> bool) -> bool {
            nodes.iter().any(|node| match &node.kind {
                NodeKind::Group(group) => contains(
                    &group.children,
                    linked || group.linked_group_id.is_some(),
                    wanted,
                ),
                NodeKind::Layer(layer) => contains(&layer.children, linked, wanted),
                NodeKind::Entity(entity) => {
                    (linked && wanted(node.id)) || contains(&entity.children, linked, wanted)
                }
                NodeKind::Brush(_) | NodeKind::Patch(_) => linked && wanted(node.id),
            })
        }
        if ids.is_empty() || ids == [Self::WORLDSPAWN] {
            return false;
        }
        let set = (ids.len() > 8).then(|| ids.iter().copied().collect::<HashSet<_>>());
        let wanted = |id| {
            set.as_ref()
                .map_or_else(|| ids.contains(&id), |set| set.contains(&id))
        };
        self.tree
            .world
            .layers
            .iter()
            .any(|layer| contains(&layer.children, false, &wanted))
    }

    /// [`Self::set_entity_property`] across several entities, one undo step.
    pub fn set_entity_property_on(&mut self, ids: &[NodeId], key: &str, value: &str) -> bool {
        self.change_entities(ids, |entity| {
            match entity.properties.iter_mut().find(|(k, _)| k == key) {
                Some((_, existing)) => *existing = value.into(),
                None => entity.properties.push((key.into(), value.into())),
            }
        })
    }

    /// Changes RGB in one undo step, preserving each entity's units and brightness.
    pub fn set_entity_colour_on(&mut self, ids: &[NodeId], key: &str, rgb: [u8; 3]) -> bool {
        let definitions: std::collections::HashMap<_, _> = self
            .definitions
            .iter()
            .flat_map(|d| d.all())
            .filter_map(|d| {
                let p = d.properties.iter().find(|p| p.key == key)?;
                Some((
                    d.name.clone(),
                    (
                        p.kind == map_model::fgd::PropertyType::Color1,
                        p.default.clone(),
                    ),
                ))
            })
            .collect();
        self.change_entities(ids, |entity| {
            let property = entity.classname().and_then(|name| definitions.get(name));
            let normalized = property.is_some_and(|p| p.0);
            let value = entity
                .property(key)
                .or_else(|| property.and_then(|p| p.1.as_deref()))
                .unwrap_or("");
            let value = crate::entity_panel::write_colour(value, rgb, normalized);
            entity.set_property(key, value);
        })
    }

    /// Sets or clears one bit of a flags property on every entity in `ids`, each keeping
    /// its own value for the other bits, in one undo step. `SmartFlagsEditor`'s per-bit
    /// edit, which is what makes a multi-entity flags edit safe.
    pub fn set_entity_flag_on(&mut self, ids: &[NodeId], key: &str, bit: i64, set: bool) -> bool {
        self.set_entity_flag_seeded_on(ids, key, 0, bit, set)
    }

    /// [`Self::set_entity_flag_on`], but an entity that does not carry the property yet
    /// starts from `seed` rather than 0 -- the class's own default bits, so adding a flag
    /// from the defaults row does not drop the ones the class sets by default.
    pub fn set_entity_flag_seeded_on(
        &mut self,
        ids: &[NodeId],
        key: &str,
        seed: i64,
        bit: i64,
        set: bool,
    ) -> bool {
        self.change_entities(ids, |entity| {
            let current: i64 = entity
                .property(key)
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(seed);
            let updated = if set { current | bit } else { current & !bit };
            match entity.properties.iter_mut().find(|(k, _)| k == key) {
                Some((_, existing)) => *existing = updated.to_string().into(),
                None => entity
                    .properties
                    .push((key.into(), updated.to_string().into())),
            }
        })
    }

    /// Removing an entity property across several entities, one undo step.
    pub fn remove_entity_property_on(&mut self, ids: &[NodeId], key: &str) -> bool {
        self.change_entities(ids, |entity| entity.properties.retain(|(k, _)| k != key))
    }

    /// Renaming an entity property across several entities, one undo step.
    pub fn rename_entity_property_on(&mut self, ids: &[NodeId], from: &str, to: &str) -> bool {
        // Reject the whole batch before altering any property or protection list.
        let collides =
            |entity: &EntityNode| entity.property(from).is_some() && entity.property(to).is_some();
        if from == to || to.is_empty() {
            return false;
        }
        if ids.contains(&Self::WORLDSPAWN) && collides(&self.worldspawn()) {
            return false;
        }
        let nodes = node::find_nodes(&self.tree.world, ids.iter().copied());
        if nodes
            .values()
            .any(|node| matches!(&node.kind, NodeKind::Entity(entity) if collides(entity)))
        {
            return false;
        }
        self.change_entities(ids, |entity| {
            if let Some((key, _)) = entity.properties.iter_mut().find(|(k, _)| k == from) {
                *key = to.into();
            }
            let mut protected = entity.protected_properties();
            if let Some(slot) = protected.iter_mut().find(|k| *k == from) {
                *slot = to.to_string();
                entity.set_protected_properties(&protected);
            }
        })
    }

    /// Changing entity property protection across several entities, one undo step.
    pub fn set_entity_property_protected_on(
        &mut self,
        ids: &[NodeId],
        key: &str,
        protected: bool,
    ) -> bool {
        self.change_entities(ids, |entity| {
            let mut keys = entity.protected_properties();
            let present = keys.iter().any(|k| k == key);
            if protected && !present {
                keys.push(key.to_string());
            } else if !protected && present {
                keys.retain(|k| k != key);
            } else {
                return;
            }
            entity.set_protected_properties(&keys);
        })
    }

    /// Moves the selected brushes and patches out of any brush entity they are in and back
    /// beside the entity in its group or layer -- `makeStructural` / "Move to World".
    /// A brush entity left with
    /// nothing goes too. One undo step. Returns how many objects moved.
    pub fn make_structural(&mut self) -> usize {
        // Rebuild only affected group branches. Released brushes stay beside their
        // former entity, so groups (including linked groups) keep their contents.
        fn release(
            node: &Node,
            selection: &HashSet<NodeId>,
            moved: &mut Vec<NodeId>,
        ) -> Option<Vec<Node>> {
            match &node.kind {
                NodeKind::Entity(entity) if entity.is_brush_entity() => {
                    if !selection.contains(&node.id)
                        && !entity.children.iter().any(|n| selection.contains(&n.id))
                    {
                        return None;
                    }
                    let (leaving, staying): (Vec<_>, Vec<_>) =
                        entity.children.iter().cloned().partition(|child| {
                            selection.contains(&node.id) || selection.contains(&child.id)
                        });
                    if leaving.is_empty() {
                        return None;
                    }
                    moved.extend(leaving.iter().map(|n| n.id));
                    let mut result = Vec::new();
                    if !staying.is_empty() {
                        result.push(Node {
                            id: node.id,
                            kind: NodeKind::Entity(EntityNode {
                                properties: entity.properties.clone(),
                                children: staying,
                            }),
                        });
                    }
                    result.extend(leaving);
                    Some(result)
                }
                NodeKind::Group(group) => {
                    let mut replacements = Vec::new();
                    for (index, child) in group.children.iter().enumerate() {
                        if let Some(nodes) = release(child, selection, moved) {
                            replacements.push((index, nodes));
                        }
                    }
                    if replacements.is_empty() {
                        return None;
                    }
                    let mut after = node.clone();
                    let NodeKind::Group(g) = &mut after.kind else {
                        unreachable!()
                    };
                    for (index, nodes) in replacements.into_iter().rev() {
                        g.children.splice(index..=index, nodes);
                    }
                    Some(vec![after])
                }
                _ => None,
            }
        }
        let mut parts = Vec::new();
        let mut moved = Vec::new();
        for (layer, contents) in self.tree.world.layers.iter().enumerate() {
            let mut edits = Vec::new();
            let mut removed = HashSet::default();
            for root in &contents.children {
                let Some(mut replacements) = release(root, &self.selection, &mut moved) else {
                    continue;
                };
                if replacements.first().is_some_and(|n| n.id == root.id) {
                    let after = replacements.remove(0);
                    edits.push(Edit::Changed {
                        before: vec![root.clone()],
                        after: vec![after],
                    });
                } else {
                    removed.insert(root.id);
                    edits.push(Edit::Removed {
                        layer,
                        nodes: vec![root.clone()],
                    });
                }
                if !replacements.is_empty() {
                    edits.push(Edit::Added {
                        layer,
                        nodes: replacements,
                    });
                }
            }
            if !removed.is_empty() {
                let before: Vec<_> = contents.children.iter().map(|n| n.id).collect();
                let after = before
                    .iter()
                    .copied()
                    .filter(|id| !removed.contains(id))
                    .collect();
                parts.push(Edit::Reordered {
                    layer,
                    before,
                    after,
                });
            }
            parts.extend(edits);
        }
        if moved.is_empty() {
            return 0;
        }
        let count = moved.len();
        if !self.apply_and_record(Edit::Batch(parts)) {
            return 0;
        }
        self.selection = moved.into_iter().collect();
        self.face_selection.clear();
        self.mark_changed();
        count
    }

    /// Clears the protected-property list on every selected entity, and gives each
    /// formerly-protected key the value the entity's linked siblings carry -- so the
    /// entity is fully back in step with its set. `clearProtectedEntityProperties`.
    /// Returns how many entities changed.
    pub fn clear_protected_properties(&mut self) -> usize {
        let selected: Vec<_> = self
            .selected_entities()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut before = Vec::new();
        let mut after = Vec::new();
        let nodes = node::find_nodes(&self.tree.world, selected.iter().copied());
        for id in selected {
            let Some(&node) = nodes.get(&id) else {
                continue;
            };
            let NodeKind::Entity(entity) = &node.kind else {
                continue;
            };
            let protected = entity.protected_properties();
            if protected.is_empty() {
                continue;
            }
            let mut replacement = node.clone();
            let NodeKind::Entity(e) = &mut replacement.kind else {
                unreachable!()
            };
            for key in protected {
                if let Some(value) = self.linked_sibling_property(id, &key) {
                    match value {
                        Some(value) => e.set_property(&key, value),
                        None => e.remove_property(&key),
                    }
                }
            }
            e.set_protected_properties(&[]);
            before.push(node.clone());
            after.push(replacement);
        }
        let count = before.len();
        if count > 0 && !self.apply_and_record(Edit::Changed { before, after }) {
            return 0;
        }
        count
    }

    /// Read an unprotected sibling at the same path inside the nearest linked group.
    /// `Some(None)` means the sibling has no such property, so it must be removed.
    fn linked_sibling_property(&self, entity_id: NodeId, key: &str) -> Option<Option<String>> {
        fn path_to(nodes: &[Node], id: NodeId) -> Option<Vec<usize>> {
            for (index, node) in nodes.iter().enumerate() {
                if node.id == id {
                    return Some(vec![index]);
                }
                let children = match &node.kind {
                    NodeKind::Group(g) => &g.children,
                    _ => continue,
                };
                if let Some(mut path) = path_to(children, id) {
                    path.insert(0, index);
                    return Some(path);
                }
            }
            None
        }
        let mut candidates = Vec::new();
        let sets = self.linked_sets();
        let members = sets.iter().flat_map(|(_, members)| members.iter().copied());
        let groups = node::find_nodes(&self.tree.world, members);
        for (_, members) in sets {
            for own in &members {
                let Some(Node {
                    kind: NodeKind::Group(g),
                    ..
                }) = groups.get(own).copied()
                else {
                    continue;
                };
                if let Some(path) = path_to(&g.children, entity_id) {
                    let own = *own;
                    candidates.push((path, own, members));
                    break;
                }
            }
        }
        candidates.sort_by_key(|(path, own, _)| (path.len(), *own));
        for (path, own, members) in candidates {
            for sibling in members.into_iter().filter(|id| *id != own) {
                let Some(Node {
                    kind: NodeKind::Group(g),
                    ..
                }) = groups.get(&sibling).copied()
                else {
                    continue;
                };
                let mut children = &g.children;
                let mut found = None;
                for (depth, index) in path.iter().enumerate() {
                    let Some(child) = children.get(*index) else {
                        break;
                    };
                    if depth + 1 == path.len() {
                        if let NodeKind::Entity(e) = &child.kind {
                            found = Some(e);
                        }
                    } else if let NodeKind::Group(g) = &child.kind {
                        children = &g.children;
                    } else {
                        break;
                    }
                }
                if let Some(entity) = found {
                    if !entity.protected_properties().iter().any(|k| k == key) {
                        return Some(entity.property(key).map(ToString::to_string));
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod linked_membership_tests {
    use super::*;
    #[test]
    fn batched_membership_agrees_with_individual_objects() {
        let mut d = Document::new(Default::default());
        let ids: Vec<_> = (0..12)
            .map(|_| d.create_point_entity("light", Vec3d::zero()))
            .collect();
        d.select_all();
        let group = d.group_selection("lights").unwrap();
        assert!(!d.any_in_linked_group(&ids));
        d.create_linked_duplicate(128.).unwrap();
        assert!(d.any_in_linked_group(&ids));
        assert!(!d.any_in_linked_group(&[group]));
        for id in ids {
            assert_eq!(d.any_in_linked_group(&[id]), d.node_is_in_linked_group(id));
        }
    }
}

#[test]
fn refused_initial_properties_preserve_previous_selection_and_history() {
    let mut d = Document::new(Default::default());
    let first = d.create_point_entity("light", Vec3d::zero());
    let text = d.to_map_text();
    let mark = d.history_mark();
    d.set_on_edit(std::rc::Rc::new(|_, _| panic!("rejected entity was sent")));
    let old = crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.replace(1024));
    let large = "x".repeat(4096);
    let id = d.try_create_point_entity("light", Vec3d::zero(), [("message", large.as_str())]);
    crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.set(old));
    assert!(id.is_none());
    assert_eq!(d.to_map_text(), text);
    assert!(d.is_selected(first));
    assert_eq!(d.history_mark(), mark);
}

#[cfg(test)]
mod checked_entity_edits {
    use super::*;
    #[test]
    fn by_class_ignores_individually_hidden_children() {
        let mut d = Document::new(Default::default());
        let boxes = [0., 64.].map(|x| {
            map_model::shapes::create_cuboid(
                &d.world_bounds(),
                &geometry_math::bbox::Bbox3d::new(
                    Vec3d::new(x, 0., 0.),
                    Vec3d::new(x + 32., 32., 32.),
                ),
                "brick",
            )
            .unwrap()
        });
        d.add_brushes(Vec::from(boxes));
        let owner = d.create_brush_entity("func_wall").unwrap();
        let children: Vec<_> = node::brushes_with_ids(d.tree_world())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(d.entity_around(children[0]).unwrap().id, owner);
        assert_eq!(children.len(), 2);
        d.select_only(children[0]);
        assert_eq!(d.hide_selection(), 1);
        assert_eq!(d.select_entities_with_classname("FUNC_wall"), 1);
        assert!(d.is_selected(children[1]));
        assert!(!d.is_selected(children[0]));
    }

    #[test]
    fn by_class_stays_in_open_group() {
        let mut d = Document::new(Default::default());
        let inside = d.create_point_entity("light", Vec3d::zero());
        let group = d.group_selection("inside").unwrap();
        let outside = d.create_point_entity("light", Vec3d::new(32., 0., 0.));
        d.open_group = Some(group);
        assert_eq!(d.select_entities_with_classname("Light"), 1);
        assert!(d.is_selected(inside));
        assert!(!d.is_selected(outside));
    }

    #[test]
    fn colliding_rename_leaves_all_entities_and_history_unchanged() {
        let mut d = Document::new(Default::default());
        let a = d.create_point_entity("light", Vec3d::zero());
        let b = d.create_point_entity("light", Vec3d::new(32., 0., 0.));
        d.set_entity_property_on(&[a, b], "mine", "keep");
        d.set_entity_property_on(&[b], "taken", "other");
        d.set_entity_property_protected_on(&[a], "mine", true);
        let before = d.to_map_text();
        let mark = d.history_mark();
        assert!(!d.rename_entity_property_on(&[a, b], "mine", "taken"));
        assert_eq!(d.history_mark(), mark);
        assert_eq!(d.to_map_text(), before);
        assert!(d.is_entity_property_protected(a, "mine"));
        assert!(!d.rename_entity_property_on(&[a], "mine", "classname"));
    }
}
