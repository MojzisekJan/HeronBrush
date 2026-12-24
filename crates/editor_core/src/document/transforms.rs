//! Document operations for transforms.

use crate::i18n::translation_key;
use geometry_math::bbox::Bbox3d;
use map_model::brush::Brush;
use map_model::material::MaterialCollection;
use map_model::PropertyText;

/// [`Document::material_size`] from the collection alone, for work spread over threads.
pub(super) fn material_size_in(
    materials: &MaterialCollection,
    name: &str,
) -> geometry_math::vec::Vec2f {
    match materials.get(name) {
        Some(material) => geometry_math::vec::Vec2f::new(
            material.width.max(1) as f32,
            material.height.max(1) as f32,
        ),
        None => geometry_math::vec::Vec2f::new(1.0, 1.0),
    }
}

use super::{
    brush_node, entity_node, mat_ext, node, patch_node, scalar, Axis, Document, Edit, HashMap,
    HashSet, Mat4x4d, Node, NodeId, NodeKind, Repeatable, Vec3d,
};

/// Imported models store Euler angles with negative pitch and a local scale. Reject
/// shear/singular transforms atomically: those cannot be represented by these properties.
fn transform_imported_entity(
    entity: &map_model::node::EntityNode,
    transform: &Mat4x4d,
) -> Option<map_model::node::EntityNode> {
    use map_model::entity_rotation::{rotation, RotationInfo, RotationType, RotationUsage};
    let mut moved = entity.clone();
    let origin = entity.origin().unwrap_or_else(Vec3d::zero);
    moved.set_origin(*transform * origin);
    let linear = mat_ext::strip_translation(transform);
    if linear == Mat4x4d::identity() {
        return Some(moved);
    }
    let values = entity
        .property("modelscale")
        .unwrap_or("1")
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let scale = match values.as_slice() {
        [s] => Vec3d::fill(*s),
        [x, y, z] => Vec3d::new(*x, *y, *z),
        _ => return None,
    };
    let info = RotationInfo {
        kind: RotationType::Euler,
        property_key: "angles",
        usage: RotationUsage::Allowed,
    };
    let current = rotation(&entity.properties, &info);
    let mut axes = [
        Vec3d::new(1., 0., 0.),
        Vec3d::new(0., 1., 0.),
        Vec3d::new(0., 0., 1.),
    ];
    let mut lengths = Vec3d::zero();
    for i in 0..3 {
        axes[i] = linear * (current * (axes[i] * scale[i]));
        lengths[i] = geometry_math::vec::length(axes[i]);
        if !lengths[i].is_finite() || lengths[i] < 1e-9 {
            return None;
        }
        axes[i] /= lengths[i];
    }
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        if geometry_math::vec::dot(axes[a], axes[b]).abs() > 1e-7 {
            return None;
        }
    }
    if geometry_math::vec::dot(geometry_math::vec::cross(axes[0], axes[1]), axes[2]) < 0. {
        axes[0] = -axes[0];
        lengths[0] = -lengths[0];
    }
    let mut rotation = Mat4x4d::identity();
    for c in 0..3 {
        for r in 0..3 {
            rotation[c][r] = axes[c][r];
        }
    }
    let angles = mat_ext::rotation_matrix_to_euler_angles(&rotation);
    moved.set_property(
        "angles",
        format!(
            "{} {} {}",
            -angles[1].to_degrees(),
            angles[2].to_degrees(),
            angles[0].to_degrees()
        ),
    );
    moved.set_property(
        "modelscale",
        format!("{} {} {}", lengths[0], lengths[1], lengths[2]),
    );
    Some(moved)
}

/// Moves a linked group's own record of where it stands. Returns whether it has one.
/// What a transformation does to an entity's properties.
enum EntityChange {
    /// A new origin, a new value of the property that says where it faces, or neither.
    Place {
        origin: Option<Vec3d>,
        facing: Option<(&'static str, String)>,
    },
    /// All of its properties.
    Properties(Vec<(PropertyText, PropertyText)>),
}

impl Default for EntityChange {
    fn default() -> Self {
        Self::Place {
            origin: None,
            facing: None,
        }
    }
}

impl EntityChange {
    fn is_nothing(&self) -> bool {
        matches!(
            self,
            Self::Place {
                origin: None,
                facing: None
            }
        )
    }

    fn apply(self, entity: &mut node::EntityNode) {
        match self {
            Self::Place { origin, facing } => {
                if let Some(origin) = origin {
                    entity.set_origin(origin);
                }
                if let Some((key, value)) = facing {
                    entity.set_property(key, value);
                }
            }
            Self::Properties(properties) => entity.properties = properties,
        }
    }
}

fn place_group(group: &mut node::Group, matrix: &Mat4x4d) -> bool {
    let linked = group.linked_group_id.is_some() || group.transformation.is_some();
    if linked {
        let old = group
            .transformation
            .as_deref()
            .and_then(super::parse_transformation)
            .unwrap_or_else(Mat4x4d::identity);
        let text = group.transformation.get_or_insert_default();
        super::write_transformation_into(&(*matrix * old), text);
    }
    linked
}

/// [`place_group`] for a group and every group in it.
fn place_groups_under(node: &mut Node, matrix: &Mat4x4d) {
    if let NodeKind::Group(group) = &mut node.kind {
        place_group(group, matrix);
        for child in &mut group.children {
            place_groups_under(child, matrix);
        }
    }
}

/// [`place_groups_under`] for the groups [`Document::selected_group_placements`] gives.
fn place_selected_groups(
    nodes: &mut [Node],
    open: Option<NodeId>,
    selection: &HashSet<NodeId>,
    matrix: &Mat4x4d,
) {
    for node in nodes {
        if is_placed_whole(node, open, selection) {
            place_groups_under(node, matrix);
        } else if let NodeKind::Group(group) = &mut node.kind {
            place_selected_groups(&mut group.children, open, selection, matrix);
        }
    }
}

/// Whether a node is a closed group with a placement of its own, selected with all it holds.
fn is_placed_whole(node: &Node, open: Option<NodeId>, selection: &HashSet<NodeId>) -> bool {
    matches!(&node.kind, NodeKind::Group(group)
        if group.linked_group_id.is_some() || group.transformation.is_some())
        && !open.is_some_and(|open| super::groups::contains_node(node, open))
        && super::groups::wholly_selected(node, selection)
}

/// Whether everything in `bounds` surely stays inside `world` after `transform`. `false`
/// when it may not, or is so close that rounding could decide.
fn stays_inside(world: &Bbox3d, bounds: &Bbox3d, transform: &Mat4x4d) -> bool {
    const MARGIN: f64 = 1.0e-3;
    let column = |at: usize| transform.v[at];
    let affine = (0..4).all(|at| column(at)[3] == f64::from(at == 3));
    if !affine || !mat_ext::is_orientation_preserving_transform(transform) {
        return false;
    }
    let (center, half) = (bounds.center(), bounds.size() * 0.5);
    (0..3).all(|row| {
        let middle = (0..3).map(|at| column(at)[row] * center[at]).sum::<f64>() + column(3)[row];
        let reach = (0..3)
            .map(|at| column(at)[row].abs() * half[at])
            .sum::<f64>()
            + MARGIN;
        middle - reach >= world.min[row] && middle + reach <= world.max[row]
    })
}

impl Document {
    /// Moves everything selected by the given delta.
    ///
    /// Returns whether the move was applied. A move that would leave any selected brush
    /// invalid is refused in full rather than in part, so the selection cannot end up
    /// half moved.
    pub fn translate_selection(&mut self, delta: Vec3d) -> bool {
        if self.selection.is_empty()
            || delta == Vec3d::zero()
            || !delta.v.iter().all(|n| n.is_finite())
        {
            return false;
        }

        let translation = mat_ext::translation_matrix(delta);
        let world_bounds = self.world_bounds;
        if self.drag_in_place(
            &translation,
            |brush| brush.can_translate_in_place(&world_bounds, delta),
            |brush, lock, materials| {
                brush.translate_in_place(delta, lock, |name| material_size_in(materials, name));
            },
        ) {
            self.remember_repeatable(Repeatable::Transform(translation));
            return true;
        }

        // Build every replacement before applying any of them, so a failure part way
        // through leaves the document as it was. The entities go first, for the reason
        // `transform_selection` gives.
        let (mut before, mut after): (Vec<Node>, Vec<Node>) = self
            .transformed_group_placements(&translation)
            .into_iter()
            .unzip();
        let Some(entities) = self.transformed_entities(&translation) else {
            return false;
        };
        for (was, now) in entities {
            before.push(was);
            after.push(now);
        }
        let (world_bounds, lock, materials) =
            (self.world_bounds, self.alignment_lock(), &self.materials);
        let Some(moved) = self.map_selected_brushes(|brush| {
            brush
                .translate_with_alignment(&world_bounds, delta, lock, |name| {
                    material_size_in(materials, name)
                })
                .ok()
        }) else {
            return false;
        };
        self.push_brush_changes(moved, &mut before, &mut after);

        // A patch moves by the same matrix, which for a move is a pure translation.
        let Some(patches) = self.transformed_patches(&translation) else {
            return false;
        };
        for (was, is) in patches {
            before.push(was);
            after.push(is);
        }

        if after.is_empty() {
            return false;
        }

        if !self.apply_and_record(Edit::Changed { before, after }) {
            return false;
        }
        self.remember_repeatable(Repeatable::Transform(translation));
        true
    }

    /// One step of a drag of the selection, made in the buffers its nodes already have.
    /// The open transaction keeps them as they were, so nothing is recorded here; the
    /// first step of a drag copies the brushes away from it and the later ones allocate
    /// nothing for them.
    ///
    /// Returns `false`, having changed nothing, when the general way has to do it: outside
    /// a transaction, or when something would leave the world.
    fn drag_in_place(
        &mut self,
        transform: &Mat4x4d,
        allowed: impl Fn(&Brush) -> bool,
        change: impl Fn(&mut Brush, bool, &MaterialCollection) + Sync,
    ) -> bool {
        use rayon::prelude::*;
        // Below this many brushes, handing them to other threads costs more than it saves.
        // A move is a few additions per corner, a turn works out every plane again.
        let worth_spreading = match mat_ext::translation_of(transform) {
            Some(_) => 1024,
            None => 256,
        };

        if self.transaction.is_none() {
            return false;
        }
        let (mut found, mut bounds) = (0, None::<Bbox3d>);
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                found += 1;
                let own = brush.bounds();
                bounds = Some(bounds.map_or(own, |all| all.merged(&own)));
            }
        });
        // Usually the box around all of them stays well inside the world, and then so does
        // every one of them.
        let clear = bounds.is_none_or(|all| stays_inside(&self.world_bounds, &all, transform));
        let refusing =
            |id, brush: &Brush| (self.selection.contains(&id) && !allowed(brush)).then_some(());
        if !clear && node::find_in_brushes(&self.tree.world, refusing).is_some() {
            return false;
        }
        let mut refused = false;
        let mut selected_entities = 0;
        let mut entities = Vec::new();
        node::visit_entities(&self.tree.world, |id, entity, _| {
            let selected = self.selection.contains(&id);
            selected_entities += usize::from(selected);
            let brushes = &entity.children;
            if refused
                || !(selected
                    || (!brushes.is_empty()
                        && brushes.iter().all(|n| self.selection.contains(&n.id))))
            {
                return;
            }
            match self.entity_change(entity, transform) {
                Some(change) if change.is_nothing() => {}
                Some(change) => entities.push((id, change)),
                None => refused = true,
            }
        });
        let mut patches = 0;
        node::visit_patches(&self.tree.world, |id, patch, _| {
            if !refused && self.selection.contains(&id) {
                patches += 1;
                refused = !patch.control_points.iter().all(|point| {
                    let moved = *transform * point.position;
                    moved.v.iter().all(|n| n.is_finite()) && self.world_bounds.contains_point(moved)
                });
            }
        });
        if refused
            || (found + patches == 0 && entities.is_empty())
            || found + patches + selected_entities != self.selection.len()
        {
            return false;
        }

        let staleness = self.edge_staleness();
        let lock = self.alignment_lock();
        let brushes_only = entities.is_empty() && patches == 0;
        let (selection, materials) = (&self.selection, &self.materials);
        let surfaces = self.surface_cache.get_mut();
        // The placement of a group is only written down with it, nothing draws it.
        for layer in &mut self.tree.world.layers {
            place_selected_groups(&mut layer.children, self.open_group, selection, transform);
        }
        if patches > 0 {
            node::visit_patches_mut(&mut self.tree.world, |id, patch| {
                if selection.contains(&id) {
                    for point in &mut patch.control_points {
                        point.position = *transform * point.position;
                    }
                    surfaces.mark_dirty([id]);
                }
            });
        }
        if !entities.is_empty() {
            // Both walks meet the entities in the same order.
            let mut entities = entities.into_iter().peekable();
            node::visit_entities_mut(&mut self.tree.world, |id, entity| {
                if let Some((_, change)) = entities.next_if(|(next, _)| *next == id) {
                    change.apply(entity);
                    surfaces.mark_dirty([id]);
                    surfaces.mark_dirty(entity.children.iter().map(|child| child.id));
                }
            });
        }
        if found < worth_spreading {
            node::visit_brushes_mut(&mut self.tree.world, |id, brush| {
                if selection.contains(&id) {
                    change(brush, lock, materials);
                    surfaces.mark_dirty([id]);
                }
            });
        } else {
            let mut brushes = Vec::with_capacity(found);
            node::visit_brushes_mut(&mut self.tree.world, |id, brush| {
                if selection.contains(&id) {
                    brushes.push(brush);
                    surfaces.mark_dirty([id]);
                }
            });
            brushes
                .into_par_iter()
                .for_each(|brush| change(brush, lock, materials));
        }
        self.clear_leak_trace();
        self.note_modification();
        self.mark_nodes_changed([], brushes_only);
        self.drag_step_count = self.drag_step_count.wrapping_add(1);
        if brushes_only {
            self.note_selected_geometry_only(staleness.0, staleness.1);
        }
        true
    }

    /// `change` applied to every selected brush, in document order, or `None` if it
    /// refused any of them. Spread over the cores for a big selection: turning ten
    /// thousand brushes is ten thousand independent rebuilds.
    fn map_selected_brushes(
        &self,
        change: impl Fn(&Brush) -> Option<Brush> + Sync,
    ) -> Option<Vec<(NodeId, &Brush, Brush)>> {
        use rayon::prelude::*;
        let mut selected = Vec::with_capacity(self.selection.len());
        node::visit_brushes(&self.tree.world, |id, brush, _| {
            if self.selection.contains(&id) {
                selected.push((id, brush));
            }
        });
        let transform = |(id, brush)| change(brush).map(|now| (id, brush, now));
        if selected.len() >= 256 {
            selected.into_par_iter().map(transform).collect()
        } else {
            selected.into_iter().map(transform).collect()
        }
    }

    /// Adds brush changes to an edit's two lists. Inside a transaction only the new
    /// state is applied and nothing is recorded (the commit compares with the state the
    /// transaction began from), so the old brushes are not copied: on a drag of thousands
    /// of brushes that copy was half the cost of every pointer move.
    fn push_brush_changes(
        &self,
        changes: Vec<(NodeId, &Brush, Brush)>,
        before: &mut Vec<Node>,
        after: &mut Vec<Node>,
    ) {
        let record = self.transaction.is_none();
        after.reserve(changes.len());
        if record {
            before.reserve(changes.len());
        }
        for (id, was, now) in changes {
            if record {
                before.push(brush_node(id, was.clone()));
            }
            after.push(brush_node(id, now));
        }
    }

    /// Every selected patch, before and after the given transformation.
    ///
    /// A patch is its control points, so transforming it is transforming those; the
    /// surface follows because it is drawn from them.
    fn transformed_patches(&self, transform: &Mat4x4d) -> Option<Vec<(Node, Node)>> {
        node::patches_by_layer(&self.tree.world)
            .into_iter()
            .filter(|(id, _, _)| self.selection.contains(id))
            .map(|(id, patch, _)| {
                let moved = self.transformed_patch(patch, transform)?;
                Some((patch_node(id, patch.clone()), patch_node(id, moved)))
            })
            .collect()
    }

    /// `patch` transformed, or `None` when a point of it would leave the world.
    fn transformed_patch(
        &self,
        patch: &map_model::io::map_reader::Patch,
        transform: &Mat4x4d,
    ) -> Option<map_model::io::map_reader::Patch> {
        let mut moved = patch.clone();
        for point in &mut moved.control_points {
            point.position = *transform * point.position;
            if !point.position.v.iter().all(|n| n.is_finite())
                || !self.world_bounds.contains_point(point.position)
            {
                return None;
            }
        }
        Some(moved)
    }

    /// Update placement metadata for closed linked instances before their geometry.
    /// Editing the contents of an open group intentionally keeps its placement fixed.
    fn transformed_group_placements(&self, matrix: &Mat4x4d) -> Vec<(Node, Node)> {
        self.selected_group_placements()
            .into_iter()
            .map(|node| {
                let mut after = node.clone();
                place_groups_under(&mut after, matrix);
                (node.clone(), after)
            })
            .collect()
    }

    /// Closed instances moved as whole objects, excluding ancestors of the open group.
    pub(super) fn selected_group_placements(&self) -> Vec<&Node> {
        fn walk<'a>(nodes: &'a [Node], document: &Document, out: &mut Vec<&'a Node>) {
            for node in nodes {
                let NodeKind::Group(group) = &node.kind else {
                    continue;
                };
                if is_placed_whole(node, document.open_group, &document.selection) {
                    out.push(node);
                } else {
                    walk(&group.children, document, out);
                }
            }
        }
        let mut selected = Vec::new();
        for layer in &self.tree.world.layers {
            walk(&layer.children, self, &mut selected);
        }
        selected
    }

    /// Every selected entity, before and after the given transformation.
    fn transformed_entities(&self, transform: &Mat4x4d) -> Option<Vec<(Node, Node)>> {
        let mut selected = Vec::new();
        node::visit_entities(&self.tree.world, |id, entity, _| {
            let brushes = &entity.children;
            if self.selection.contains(&id)
                || (!brushes.is_empty() && brushes.iter().all(|n| self.selection.contains(&n.id)))
            {
                selected.push((id, entity));
            }
        });
        selected
            .into_iter()
            .map(|(id, entity)| {
                let change = self.entity_change(entity, transform)?;
                Some((!change.is_nothing()).then(|| {
                    let mut moved = entity.clone();
                    change.apply(&mut moved);
                    (entity_node(id, entity.clone()), entity_node(id, moved))
                }))
            })
            .collect::<Option<Vec<_>>>()
            .map(|changes| changes.into_iter().flatten().collect())
    }

    /// What a transformation does to an entity's own properties, its brushes aside, or
    /// `None` when it would leave the world.
    ///
    /// `Entity::transform`: a point entity's origin moves with the middle of the box it
    /// is drawn as rather than with the origin itself, since that is what a person sees
    /// being moved. The facing follows in whichever property the class writes it in --
    /// see [`map_model::entity_rotation`] -- and only when there is a rotation to apply, since
    /// writing one has side effects even when it changes nothing.
    fn entity_change(
        &self,
        entity: &map_model::node::EntityNode,
        transform: &Mat4x4d,
    ) -> Option<EntityChange> {
        let rotation = mat_ext::strip_translation(transform);
        let turning = rotation != Mat4x4d::identity();
        if entity.property("_heron_model").is_some() {
            let moved = transform_imported_entity(entity, transform)?;
            let position = moved.origin()?;
            if !position.v.iter().all(|v| v.is_finite())
                || !self.world_bounds.contains_point(position)
            {
                return None;
            }
            return Some(if moved.properties == entity.properties {
                EntityChange::default()
            } else {
                EntityChange::Properties(moved.properties)
            });
        }
        let definition = entity
            .classname()
            .and_then(|name| self.definitions.as_ref()?.find(name));
        let point_entity = !entity.is_brush_entity();
        let (mut moved_to, mut facing) = (None, None);

        if let Some(origin) = entity.origin().filter(|_| point_entity) {
            let offset = definition
                .and_then(|d| d.bounds)
                .map_or_else(Vec3d::zero, |bounds| bounds.center());
            let new_origin = *transform * (origin + offset) - offset;
            if new_origin != origin {
                if !new_origin.v.iter().all(|v| v.is_finite())
                    || !self.world_bounds.contains_point(new_origin)
                {
                    return None;
                }
                moved_to = Some(new_origin);
            }
        }

        if turning {
            let declares =
                |key: &str| definition.is_some_and(|d| d.properties.iter().any(|p| p.key == key));
            let facts = map_model::entity_rotation::EntityFacts {
                classname: entity.classname().unwrap_or(""),
                point_entity,
                definition_bounds_center: definition
                    .and_then(|d| d.bounds)
                    .map_or_else(Vec3d::zero, |bounds| bounds.center()),
                has_target: self.entity_has_target(entity, definition),
                declares: &declares,
            };
            let info = map_model::entity_rotation::rotation_info(&entity.properties, &facts);
            facing =
                map_model::entity_rotation::apply_rotation(&entity.properties, &info, &rotation);
        }
        Some(EntityChange::Place {
            origin: moved_to,
            facing,
        })
    }

    /// Whether the entity points at another one.
    ///
    /// `hasTarget`: a spotlight with a target aims at it rather than by an angle, so its
    /// facing is not something a rotation should rewrite.
    pub(super) fn entity_has_target(
        &self,
        entity: &map_model::node::EntityNode,
        definition: Option<&map_model::fgd::EntityDefinition>,
    ) -> bool {
        let Some(definition) = definition else {
            return false;
        };
        definition
            .properties
            .iter()
            .filter(|property| property.kind == map_model::fgd::PropertyType::TargetDestination)
            .any(|property| entity.property(&property.key).is_some())
    }

    /// Applies a transform to everything selected.
    ///
    /// Returns whether it was applied. A transform that would leave any selected brush
    /// invalid is refused in full, so the selection cannot end up half transformed.
    pub fn transform_selection(&mut self, transform: &Mat4x4d) -> bool {
        if !transform
            .v
            .iter()
            .all(|column| column.v.iter().all(|n| n.is_finite()))
        {
            return false;
        }
        let world_bounds = self.world_bounds;
        if self.drag_in_place(
            transform,
            |brush| brush.can_transform_in_place(&world_bounds, transform),
            |brush, lock, materials| {
                brush.transform_in_place(transform, lock, |name| material_size_in(materials, name));
            },
        ) {
            self.remember_repeatable(Repeatable::Transform(*transform));
            return true;
        }

        // An entity node carries its own brushes, so putting one back puts back the
        // brushes it had. It goes in before them, so that a brush changed by the same
        // edit is the one that lands.
        let (mut before, mut after): (Vec<Node>, Vec<Node>) = self
            .transformed_group_placements(transform)
            .into_iter()
            .unzip();
        let Some(entities) = self.transformed_entities(transform) else {
            return false;
        };
        for (was, now) in entities {
            before.push(was);
            after.push(now);
        }

        let (world_bounds, lock, materials) =
            (self.world_bounds, self.alignment_lock(), &self.materials);
        let Some(transformed) = self.map_selected_brushes(|brush| {
            brush
                .transform_with_alignment(&world_bounds, transform, lock, |name| {
                    material_size_in(materials, name)
                })
                .ok()
        }) else {
            return false;
        };
        self.push_brush_changes(transformed, &mut before, &mut after);

        let Some(patches) = self.transformed_patches(transform) else {
            return false;
        };
        for (was, is) in patches {
            before.push(was);
            after.push(is);
        }

        if after.is_empty() {
            return false;
        }
        if !self.apply_and_record(Edit::Changed { before, after }) {
            return false;
        }
        self.remember_repeatable(Repeatable::Transform(*transform));
        true
    }

    /// Rotates the selection about its own centre.
    ///
    /// Rotating about the centre rather than the origin is what makes the operation feel
    /// local: whatever is selected turns in place.
    pub fn rotate_selection(&mut self, axis: Vec3d, degrees: f64) -> bool {
        let Some(bounds) = self.selection_bounds() else {
            return false;
        };
        self.rotate_selection_about(bounds.center(), axis, degrees)
    }

    /// Turns the selection about the given point.
    ///
    /// `rotateSelection` in `Map_Geometry`, which the rotate tool calls with the point its
    /// ring is drawn around rather than with the selection's own middle.
    pub fn rotate_selection_about(&mut self, center: Vec3d, axis: Vec3d, degrees: f64) -> bool {
        let transform = mat_ext::translation_matrix(center)
            * mat_ext::rotation_matrix_about_axis(axis, scalar::to_radians(degrees))
            * mat_ext::translation_matrix(-center);
        self.transform_selection(&transform)
    }

    /// Mirrors the selection about its own centre, along the given axis.
    pub fn flip_selection(&mut self, axis: Axis) -> bool {
        let Some(bounds) = self.selection_bounds() else {
            return false;
        };
        let center = bounds.center();

        let transform = mat_ext::translation_matrix(center)
            * mat_ext::mirror_matrix::<f64>(axis)
            * mat_ext::translation_matrix(-center);
        self.transform_selection(&transform)
    }

    /// Copies the selection, offset by one step of the grid, and selects the copies.
    ///
    /// Offsetting rather than copying in place is what makes a duplicate visible: two
    /// brushes in the same spot look like one.
    pub fn duplicate_selection(&mut self, grid_size: f64) -> usize {
        self.duplicate_selection_by(Vec3d::new(grid_size, 0.0, 0.0))
    }

    /// Copies the selection, offset by the given delta, and selects the copies.
    ///
    /// Creates duplicates at their final positions so duplication and movement form one undo step.
    pub fn duplicate_selection_by(&mut self, delta: Vec3d) -> usize {
        self.duplicate_selection_by_mode(delta, true)
    }

    /// Arrays can explicitly request independent copies of linked groups.
    pub(super) fn duplicate_selection_by_mode(&mut self, delta: Vec3d, keep_links: bool) -> usize {
        self.duplicate_objects(delta, keep_links, false)
    }

    pub(crate) fn begin_copy_drag(&mut self) -> bool {
        !self.in_transaction() && self.duplicate_objects(Vec3d::zero(), true, true) > 0
    }

    fn duplicate_objects(&mut self, delta: Vec3d, keep_links: bool, preview: bool) -> usize {
        if self.selection.is_empty() || !delta.v.iter().all(|v| v.is_finite()) {
            return 0;
        }
        let CopySources {
            roots,
            entity_members,
        } = self.copy_sources();
        let mut selected = HashSet::default();
        let edit = self.insert_copies(&roots, &mut |source| {
            copy_node(
                self,
                source,
                delta,
                &mut selected,
                &entity_members,
                keep_links,
            )
            .map(|copy| vec![copy])
        });
        let Some(edit) = edit else {
            return 0;
        };
        let count = selected.len();
        if count == 0 || !self.fits_session(&edit) {
            return 0;
        }
        let previous = (!preview && self.on_edit.is_some()).then(|| self.selection_snapshot());
        let original = preview.then(|| self.selection_snapshot());
        self.selection = selected;
        self.face_selection.clear();
        if let Some(original) = original {
            let modified = self.modified;
            self.apply(&edit);
            self.begin_transaction();
            self.transaction_was_modified = modified;
            self.pending_duplicate = Some((edit, original));
        } else {
            if !self.apply_and_record(edit) {
                if let Some(snapshot) = previous {
                    self.restore_selection(&snapshot);
                }
                return 0;
            }
            self.remember_repeatable(Repeatable::Duplicate { delta, keep_links });
        }
        count
    }

    /// What a duplicate of the selection copies.
    fn copy_sources(&self) -> CopySources {
        // Resolve all selected objects' groups in one walk. A lookup per selected
        // brush makes duplicating a large selection quadratic in the map size.
        let mut roots: HashSet<NodeId> = if self.selection.len() <= 2 {
            self.selection
                .iter()
                .map(|id| {
                    node::outermost_group_of(&self.tree.world, *id, self.open_group).unwrap_or(*id)
                })
                .collect()
        } else {
            let outermost = node::outermost_groups(&self.tree.world, self.open_group);
            self.selection
                .iter()
                .map(|id| outermost.group_of(*id).unwrap_or(*id))
                .collect()
        };
        // A duplicate of selected brushes gets a separate entity owner. Restrict
        // that new owner to the selected children instead of cloning unselected ones.
        let entity_members: HashMap<NodeId, HashSet<NodeId>> =
            node::entities_with_ids(&self.tree.world)
                .into_iter()
                .filter(|(id, _)| !roots.contains(id))
                .filter_map(|(id, entity)| {
                    let members: HashSet<_> = entity
                        .children
                        .iter()
                        .filter(|child| roots.contains(&child.id))
                        .map(|child| child.id)
                        .collect();
                    (!members.is_empty()).then_some((id, members))
                })
                .collect();
        let member_ids: HashSet<_> = entity_members
            .values()
            .flat_map(|members| members.iter().copied())
            .collect();
        roots.retain(|child| !member_ids.contains(child));
        roots.extend(entity_members.keys().copied());
        CopySources {
            roots,
            entity_members,
        }
    }

    /// The edit that puts what `copy` makes of each of `roots` into the map: behind
    /// everything else on a layer, right after the original inside a group or entity,
    /// the last copy first. `None` when `copy` refuses one or there is nothing to copy.
    fn insert_copies(
        &self,
        roots: &HashSet<NodeId>,
        copy: &mut dyn FnMut(&Node) -> Option<Vec<Node>>,
    ) -> Option<Edit> {
        let mut edits = Vec::new();
        for (layer, source_layer) in self.tree.world.layers.iter().enumerate() {
            // Each root's copies, to go in turn by turn: a copy of everything, then the
            // next.
            let mut additions = Vec::new();
            for source in &source_layer.children {
                if roots.contains(&source.id) {
                    additions.push(copy(source)?.into_iter());
                } else {
                    if let Some(after) = duplicate_children(source, roots, copy)? {
                        edits.push(Edit::Changed {
                            before: vec![source.clone()],
                            after: vec![after],
                        });
                    }
                }
            }
            let mut nodes = Vec::new();
            loop {
                let before = nodes.len();
                nodes.extend(additions.iter_mut().filter_map(Iterator::next));
                if nodes.len() == before {
                    break;
                }
            }
            if !nodes.is_empty() {
                edits.push(Edit::Added { layer, nodes });
            }
        }
        if edits.len() > 1 {
            Some(Edit::Batch(edits))
        } else {
            edits.pop()
        }
    }

    /// The edit that copies the selection to every place in `transforms`, with the ids
    /// each copy selects, or why there is none. Each copy is what duplicating the
    /// selection and transforming the duplicate makes, linked groups made independent.
    pub(super) fn array_edit(
        &self,
        transforms: &[Mat4x4d],
    ) -> Result<(Edit, Vec<HashSet<NodeId>>), &'static str> {
        fn find<'a>(nodes: &'a [Node], roots: &HashSet<NodeId>, out: &mut Vec<&'a Node>) {
            for node in nodes {
                if roots.contains(&node.id) {
                    out.push(node);
                    continue;
                }
                match &node.kind {
                    NodeKind::Group(group) => find(&group.children, roots, out),
                    NodeKind::Entity(entity) => find(&entity.children, roots, out),
                    _ => {}
                }
            }
        }
        const NOT_COPIED: &str = translation_key("The selection could not be copied.");
        let CopySources {
            roots,
            entity_members,
        } = self.copy_sources();
        let mut sources = Vec::new();
        for layer in &self.tree.world.layers {
            find(&layer.children, &roots, &mut sources);
        }
        let mut unused = HashSet::default();
        let first: Vec<Node> = sources
            .iter()
            .map(|source| {
                copy_node(
                    self,
                    source,
                    Vec3d::zero(),
                    &mut unused,
                    &entity_members,
                    false,
                )
            })
            .collect::<Option<_>>()
            .ok_or(NOT_COPIED)?;
        let mut copies: Vec<Vec<Node>> = transforms
            .iter()
            .map(|_| {
                first
                    .iter()
                    .map(|node| super::deep_renumber(node.clone(), &self.ids))
                    .collect()
            })
            .collect();
        let selected = self.place_copies(&mut copies, transforms)?;
        let mut by_root: HashMap<NodeId, Vec<Node>> = HashMap::default();
        for copy in copies {
            for (source, node) in sources.iter().zip(copy) {
                by_root.entry(source.id).or_default().push(node);
            }
        }
        let edit = self
            .insert_copies(&roots, &mut |source| by_root.remove(&source.id))
            .ok_or(NOT_COPIED)?;
        Ok((edit, selected))
    }

    /// Transforms each of `copies`, not in the map yet, by the transform beside it, as
    /// [`Document::transform_selection`] would with the copy selected. Returns what each
    /// would have selected: its brushes, patches and entities.
    pub(super) fn place_copies(
        &self,
        copies: &mut [Vec<Node>],
        transforms: &[Mat4x4d],
    ) -> Result<Vec<HashSet<NodeId>>, &'static str> {
        /// Transforms all but the brushes, which are gathered in `brushes`.
        fn place<'a>(
            document: &Document,
            node: &'a mut Node,
            transform: &'a Mat4x4d,
            changed: &mut bool,
            selected: &mut HashSet<NodeId>,
            brushes: &mut Vec<(&'a mut Brush, &'a Mat4x4d)>,
        ) -> Option<()> {
            if !matches!(node.kind, NodeKind::Group(_)) {
                selected.insert(node.id);
            }
            let children = match &mut node.kind {
                NodeKind::Brush(brush) => {
                    *changed = true;
                    brushes.push((brush, transform));
                    return Some(());
                }
                NodeKind::Patch(patch) => {
                    *changed = true;
                    *patch = document.transformed_patch(patch, transform)?;
                    return Some(());
                }
                NodeKind::Entity(entity) => {
                    let change = document.entity_change(entity, transform)?;
                    *changed |= !change.is_nothing();
                    change.apply(entity);
                    &mut entity.children
                }
                NodeKind::Group(group) => {
                    *changed |= place_group(group, transform);
                    &mut group.children
                }
                NodeKind::Layer(_) => return None,
            };
            for child in children {
                place(document, child, transform, changed, selected, brushes)?;
            }
            Some(())
        }

        const REFUSED: &str =
            translation_key("A copy would leave the map's bounds or break a brush.");
        if !transforms.iter().all(|m| {
            m.v.iter()
                .all(|column| column.v.iter().all(|n| n.is_finite()))
        }) {
            return Err(REFUSED);
        }
        let mut brushes = Vec::new();
        let mut selections = Vec::with_capacity(copies.len());
        for (copy, transform) in copies.iter_mut().zip(transforms) {
            let mut selected = HashSet::default();
            let mut changed = false;
            for node in copy {
                place(
                    self,
                    node,
                    transform,
                    &mut changed,
                    &mut selected,
                    &mut brushes,
                )
                .ok_or(REFUSED)?;
            }
            if !changed {
                return Err(REFUSED);
            }
            selections.push(selected);
        }

        let (world_bounds, lock, materials) =
            (self.world_bounds, self.alignment_lock(), &self.materials);
        let transform = |(brush, transform): (&mut Brush, &Mat4x4d)| {
            *brush = brush
                .transform_with_alignment(&world_bounds, transform, lock, |name| {
                    material_size_in(materials, name)
                })
                .ok()?;
            Some(())
        };
        let placed: Option<()> = if brushes.len() >= 256 {
            use rayon::prelude::*;
            brushes.into_par_iter().map(transform).collect()
        } else {
            brushes.into_iter().map(transform).collect()
        };
        placed.ok_or(REFUSED)?;
        Ok(selections)
    }
}

/// What a duplicate of the selection copies: whole nodes, and of an entity only some of
/// whose brushes are selected, those brushes under an entity of their own.
struct CopySources {
    roots: HashSet<NodeId>,
    entity_members: HashMap<NodeId, HashSet<NodeId>>,
}

/// A copy of `source` moved by `delta`, with fresh ids; what of it can be selected goes
/// into `selected`.
fn copy_node(
    document: &Document,
    source: &Node,
    delta: Vec3d,
    selected: &mut HashSet<NodeId>,
    entity_members: &HashMap<NodeId, HashSet<NodeId>>,
    keep_links: bool,
) -> Option<Node> {
    let id = NodeId::next();
    let kind = match &source.kind {
        NodeKind::Brush(brush) => {
            let moved = brush.translate(&document.world_bounds, delta).ok()?;
            selected.insert(id);
            NodeKind::Brush(moved)
        }
        NodeKind::Patch(patch) => {
            let mut moved = patch.clone();
            for point in &mut moved.control_points {
                point.position += delta;
                if !document.world_bounds.contains_point(point.position) {
                    return None;
                }
            }
            selected.insert(id);
            NodeKind::Patch(moved)
        }
        NodeKind::Entity(entity) => {
            let mut moved = node::EntityNode {
                properties: entity.properties.clone(),
                children: Vec::new(),
            };
            if let Some(origin) = moved.origin().filter(|_| !entity.is_brush_entity()) {
                let origin = origin + delta;
                if !document.world_bounds.contains_point(origin) {
                    return None;
                }
                moved.set_origin(origin);
            }
            moved.children = entity
                .children
                .iter()
                .filter(|child| {
                    entity_members
                        .get(&source.id)
                        .is_none_or(|members| members.contains(&child.id))
                })
                .map(|child| {
                    copy_node(document, child, delta, selected, entity_members, keep_links)
                })
                .collect::<Option<_>>()?;
            selected.insert(id);
            NodeKind::Entity(moved)
        }
        NodeKind::Group(group) => {
            // Copy children once; cloning the group first would clone its
            // whole subtree again at every nesting level.
            let transformation = if keep_links
                && (group.linked_group_id.is_some() || group.transformation.is_some())
            {
                let matrix = match group.transformation.as_deref() {
                    Some(text) => super::parse_transformation(text)?,
                    None => Mat4x4d::identity(),
                };
                Some(super::write_transformation(
                    &(mat_ext::translation_matrix(delta) * matrix),
                ))
            } else {
                None
            };
            NodeKind::Group(node::Group {
                id: document.fresh_id(),
                name: group.name.clone(),
                linked_group_id: if keep_links {
                    group.linked_group_id.clone()
                } else {
                    None
                },
                transformation,
                children: group
                    .children
                    .iter()
                    .map(|child| {
                        copy_node(document, child, delta, selected, entity_members, keep_links)
                    })
                    .collect::<Option<_>>()?,
            })
        }
        NodeKind::Layer(_) => return None,
    };
    Some(Node::with_id(id, kind))
}

/// `source` with the copies of the nodes in `roots` inside it, or `Some(None)` when none
/// of them is.
fn duplicate_children(
    source: &Node,
    roots: &HashSet<NodeId>,
    copy: &mut dyn FnMut(&Node) -> Option<Vec<Node>>,
) -> Option<Option<Node>> {
    let children = match &source.kind {
        NodeKind::Group(g) => &g.children,
        NodeKind::Entity(e) => &e.children,
        NodeKind::Layer(l) => &l.children,
        _ => return Some(None),
    };
    // Leave unrelated containers borrowed. Copy the unchanged prefix only
    // after finding the first selected descendant.
    let mut updated: Option<Vec<Node>> = None;
    for (index, child) in children.iter().enumerate() {
        if roots.contains(&child.id) {
            let copies = copy(child)?;
            let out = updated.get_or_insert_with(|| children[..index].to_vec());
            out.push(child.clone());
            out.extend(copies.into_iter().rev());
        } else if let Some(replacement) = duplicate_children(child, roots, copy)? {
            updated
                .get_or_insert_with(|| children[..index].to_vec())
                .push(replacement);
        } else if let Some(out) = &mut updated {
            out.push(child.clone());
        }
    }
    let Some(children) = updated else {
        return Some(None);
    };
    let kind = match &source.kind {
        NodeKind::Group(group) => NodeKind::Group(node::Group {
            id: group.id.clone(),
            name: group.name.clone(),
            linked_group_id: group.linked_group_id.clone(),
            transformation: group.transformation.clone(),
            children,
        }),
        NodeKind::Entity(entity) => NodeKind::Entity(node::EntityNode {
            properties: entity.properties.clone(),
            children,
        }),
        NodeKind::Layer(layer) => NodeKind::Layer(node::Layer {
            id: layer.id.clone(),
            name: layer.name.clone(),
            sort_index: layer.sort_index,
            hidden: layer.hidden,
            locked: layer.locked,
            omit_from_export: layer.omit_from_export,
            color: layer.color.clone(),
            children,
        }),
        _ => unreachable!(),
    };
    Some(Some(Node::with_id(source.id, kind)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes(count: usize) -> Document {
        let mut document = Document::new(Default::default());
        let bounds = document.world_bounds();
        let brushes = (0..count).map(|i| {
            let min = Vec3d::new((i % 40) as f64 * 32.0, (i / 40) as f64 * 32.0, 0.0);
            let max = min + Vec3d::new(16.0, 24.0, 8.0);
            map_model::shapes::create_cuboid(&bounds, &Bbox3d::new(min, max), "stone").unwrap()
        });
        document.add_brushes(brushes.collect());
        document.select_all();
        document
    }

    fn brushes(document: &Document) -> Vec<Brush> {
        let mut all = Vec::new();
        node::visit_brushes(&document.tree.world, |_, brush, _| all.push(brush.clone()));
        all
    }

    #[test]
    fn a_selection_spread_over_the_cores_goes_back_to_what_it_was() {
        for count in [40, 1100] {
            let mut document = boxes(count);
            let before = brushes(&document);
            document.begin_transaction();
            for step in 1..4 {
                document.rollback_transaction();
                assert!(document.rotate_selection(Vec3d::new(0.0, 0.0, 1.0), 7.0 * step as f64));
            }
            let turned = brushes(&document);
            assert!(before
                .iter()
                .zip(&turned)
                .all(|(a, b)| a.faces() != b.faces()));
            document.rollback_transaction();
            for (was, now) in before.iter().zip(brushes(&document)) {
                assert_eq!(was.faces(), now.faces());
                assert_eq!(was.bounds(), now.bounds());
            }
        }
    }

    #[test]
    fn a_box_said_to_stay_inside_has_every_corner_inside() {
        let world = Bbox3d::new(
            Vec3d::new(-100.0, -90.0, -80.0),
            Vec3d::new(100.0, 90.0, 80.0),
        );
        let bounds = Bbox3d::new(Vec3d::new(10.0, -20.0, 5.0), Vec3d::new(40.0, 30.0, 25.0));
        let (mut inside, mut outside) = (0, 0);
        for step in 0..360 {
            let turn = mat_ext::rotation_matrix_about_axis(
                geometry_math::vec::normalize(Vec3d::new(1.0, step as f64 * 0.01, 0.4)),
                geometry_math::scalar::to_radians(step as f64),
            );
            let shift = Vec3d::new((step % 7) as f64 * 12.0, 0.0, (step % 5) as f64 * 9.0);
            let transform = mat_ext::translation_matrix(shift) * turn;
            let fits = (0..8).all(|corner| {
                let pick = |axis: usize| {
                    if corner >> axis & 1 == 0 {
                        bounds.min[axis]
                    } else {
                        bounds.max[axis]
                    }
                };
                world.contains_point(transform * Vec3d::new(pick(0), pick(1), pick(2)))
            });
            assert_eq!(stays_inside(&world, &bounds, &transform), fits, "{step}");
            *if fits { &mut inside } else { &mut outside } += 1;
        }
        assert!(inside > 50 && outside > 50, "{inside} {outside}");
        let mirror = mat_ext::mirror_matrix::<f64>(Axis::X);
        assert!(!stays_inside(&world, &bounds, &mirror));
    }
}
