//! The wire format for an [`Edit`].
//!
//! An `Edit` is already a self-contained, reversible operation on whole nodes; [`WireEdit`]
//! is its serializable form. A brush is reduced to its faces on the wire and rebuilt with
//! [`map_model::brush::Brush::from_faces`] on the far side, so the half-edge geometry never
//! travels. Node ids carry a random per-process prefix ([`map_model::ids::session_prefix`]), so
//! a `WireEdit` names the nodes it touches by id and the receiving editor applies it to
//! those nodes directly.

use geometry_math::bbox::Bbox3d;
use map_model::brush::Brush;
use map_model::brush_face::BrushFace;
use map_model::io::map_reader::Patch;
use map_model::node::{EntityNode, Group, Layer, Node, NodeId, NodeKind};
use map_model::PropertyText;
use serde::{Deserialize, Serialize};

use crate::history::Edit;

/// Why a [`WireEdit`] could not be turned back into an [`Edit`].
#[derive(Debug, Clone, PartialEq)]
pub enum WireError {
    /// The JSON did not parse.
    Json(String),
    Limit,
    /// A brush's faces did not rebuild into a solid.
    Brush(String),
    /// A patch has an invalid grid, coordinates or world bounds.
    Patch(String),
    /// The world has no default layer or contains duplicate node identities.
    World(String),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Limit => write!(f, "network geometry work budget exceeded"),
            WireError::Json(m) => write!(f, "bad edit: {m}"),
            WireError::Brush(m) => write!(f, "a brush in the edit does not rebuild: {m}"),
            WireError::Patch(m) => write!(f, "invalid patch: {m}"),
            WireError::World(m) => write!(f, "invalid world: {m}"),
        }
    }
}

impl std::error::Error for WireError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireLayer {
    id: Option<String>,
    name: String,
    sort_index: i32,
    hidden: bool,
    locked: bool,
    omit_from_export: bool,
    color: Option<String>,
    children: Vec<WireNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireGroup {
    id: String,
    name: String,
    linked_group_id: Option<String>,
    transformation: Option<String>,
    children: Vec<WireNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireEntity {
    properties: Vec<(PropertyText, PropertyText)>,
    children: Vec<WireNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WireKind {
    Layer(WireLayer),
    Group(WireGroup),
    Entity(WireEntity),
    Brush { faces: Vec<BrushFace> },
    Patch(Patch),
}

/// A [`Node`] as it travels: its id, and its contents with brushes reduced to faces.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireNode {
    id: u64,
    kind: WireKind,
}

// Bound decoded work before reconstructing even the first solid. Byte limits alone
// do not bound hull reconstruction or later patch tessellation.
#[derive(Default)]
struct WorkBudget {
    nodes: usize,
    work: usize,
    points: usize,
    edits: usize,
}
impl WorkBudget {
    fn nodes(&mut self, nodes: &[WireNode]) -> Result<(), WireError> {
        for node in nodes {
            self.nodes = self.nodes.saturating_add(1);
            match &node.kind {
                WireKind::Layer(layer) => self.nodes(&layer.children)?,
                WireKind::Group(group) => self.nodes(&group.children)?,
                WireKind::Entity(entity) => self.nodes(&entity.children)?,
                WireKind::Brush { faces } => {
                    if faces.len() > 512 {
                        return Err(WireError::Limit);
                    }
                    self.work = self
                        .work
                        .saturating_add(faces.len().saturating_mul(faces.len()));
                }
                WireKind::Patch(patch) => {
                    if patch.rows > 65 || patch.columns > 65 {
                        return Err(WireError::Limit);
                    }
                    self.points = self.points.saturating_add(patch.control_points.len());
                }
            }
            if self.nodes > 100_000 || self.work > 2_000_000 || self.points > 65_536 {
                return Err(WireError::Limit);
            }
        }
        Ok(())
    }
    fn edit(&mut self, edit: &WireEdit) -> Result<(), WireError> {
        self.edits = self.edits.saturating_add(1);
        if self.edits > 100_000 {
            return Err(WireError::Limit);
        }
        match edit {
            WireEdit::Changed { before, after } => {
                self.nodes(before)?;
                self.nodes(after)?;
            }
            WireEdit::Added { nodes, .. } | WireEdit::Removed { nodes, .. } => self.nodes(nodes)?,
            WireEdit::LayerInserted { layer, .. } | WireEdit::LayerRemoved { layer, .. } => {
                self.nodes(&layer.children)?
            }
            WireEdit::LayerChanged { before, after, .. } => {
                self.nodes(&before.children)?;
                self.nodes(&after.children)?;
            }
            WireEdit::Batch(parts) => {
                for part in parts {
                    self.edit(part)?;
                }
            }
            WireEdit::Reordered { before, after, .. } => {
                if before.len() > 100_000 || after.len() > 100_000 {
                    return Err(WireError::Limit);
                }
            }
            WireEdit::WorldChanged { .. } => {}
        }
        Ok(())
    }
}

impl WireNode {
    fn from_node(node: &Node) -> Self {
        let kind = match &node.kind {
            NodeKind::Layer(layer) => WireKind::Layer(WireLayer {
                id: layer.id.clone(),
                name: layer.name.clone(),
                sort_index: layer.sort_index,
                hidden: layer.hidden,
                locked: layer.locked,
                omit_from_export: layer.omit_from_export,
                color: layer.color.clone(),
                children: layer.children.iter().map(WireNode::from_node).collect(),
            }),
            NodeKind::Group(group) => WireKind::Group(WireGroup {
                id: group.id.clone(),
                name: group.name.clone(),
                linked_group_id: group.linked_group_id.clone(),
                transformation: group.transformation.clone(),
                children: group.children.iter().map(WireNode::from_node).collect(),
            }),
            NodeKind::Entity(entity) => WireKind::Entity(WireEntity {
                properties: entity.properties.clone(),
                children: entity.children.iter().map(WireNode::from_node).collect(),
            }),
            NodeKind::Brush(brush) => WireKind::Brush {
                faces: brush.faces().to_vec(),
            },
            NodeKind::Patch(patch) => WireKind::Patch(patch.clone()),
        };
        WireNode {
            id: node.id.0,
            kind,
        }
    }

    fn into_node(self, bounds: &Bbox3d) -> Result<Node, WireError> {
        let kind = match self.kind {
            WireKind::Layer(layer) => NodeKind::Layer(Layer {
                id: layer.id,
                name: layer.name,
                sort_index: layer.sort_index,
                hidden: layer.hidden,
                locked: layer.locked,
                omit_from_export: layer.omit_from_export,
                color: layer.color,
                children: into_nodes(layer.children, bounds)?,
            }),
            WireKind::Group(group) => NodeKind::Group(Group {
                id: group.id,
                name: group.name,
                linked_group_id: group.linked_group_id,
                transformation: group.transformation,
                children: into_nodes(group.children, bounds)?,
            }),
            WireKind::Entity(entity) => NodeKind::Entity(EntityNode {
                properties: entity.properties,
                children: into_nodes(entity.children, bounds)?,
            }),
            WireKind::Brush { faces } => NodeKind::Brush(
                Brush::from_faces(bounds, faces).map_err(|e| WireError::Brush(format!("{e:?}")))?,
            ),
            WireKind::Patch(patch) => {
                validate_patch(&patch, bounds)?;
                NodeKind::Patch(patch)
            }
        };
        Ok(Node {
            id: NodeId(self.id),
            kind,
        })
    }
}

fn validate_patch(patch: &Patch, bounds: &Bbox3d) -> Result<(), WireError> {
    if patch.rows < 3
        || patch.columns < 3
        || patch.rows.is_multiple_of(2)
        || patch.columns.is_multiple_of(2)
    {
        return Err(WireError::Patch(
            "grid dimensions must be odd and at least 3".into(),
        ));
    }
    let count = patch
        .rows
        .checked_mul(patch.columns)
        .ok_or_else(|| WireError::Patch("grid dimensions overflow".into()))?;
    if patch.control_points.len() != count {
        return Err(WireError::Patch(
            "control point count does not match the grid".into(),
        ));
    }
    if patch.control_points.iter().any(|point| {
        !point.position.v.iter().all(|n| n.is_finite())
            || !point.uv.v.iter().all(|n| n.is_finite())
            || !bounds.contains_point(point.position)
    }) {
        return Err(WireError::Patch(
            "control points must be finite and inside world bounds".into(),
        ));
    }
    Ok(())
}

fn into_nodes(wire: Vec<WireNode>, bounds: &Bbox3d) -> Result<Vec<Node>, WireError> {
    wire.into_iter().map(|n| n.into_node(bounds)).collect()
}

/// [`into_nodes`] for the node list of an edit, which may not name one node twice,
/// at its top or anywhere under it.
fn into_unique_nodes(wire: Vec<WireNode>, bounds: &Bbox3d) -> Result<Vec<Node>, WireError> {
    let nodes = into_nodes(wire, bounds)?;
    unique_ids(&nodes, &mut std::collections::HashSet::new())?;
    Ok(nodes)
}

fn unique_ids(
    nodes: &[Node],
    ids: &mut std::collections::HashSet<NodeId>,
) -> Result<(), WireError> {
    for node in nodes {
        if !ids.insert(node.id) {
            return Err(WireError::World(format!("duplicate node id {}", node.id.0)));
        }
        match &node.kind {
            NodeKind::Group(group) => unique_ids(&group.children, ids)?,
            NodeKind::Entity(entity) => unique_ids(&entity.children, ids)?,
            NodeKind::Layer(layer) => unique_ids(&layer.children, ids)?,
            _ => {}
        }
    }
    Ok(())
}

fn from_nodes(nodes: &[Node]) -> Vec<WireNode> {
    nodes.iter().map(WireNode::from_node).collect()
}

fn wire_layer(layer: &Layer) -> WireLayer {
    WireLayer {
        id: layer.id.clone(),
        name: layer.name.clone(),
        sort_index: layer.sort_index,
        hidden: layer.hidden,
        locked: layer.locked,
        omit_from_export: layer.omit_from_export,
        color: layer.color.clone(),
        children: from_nodes(&layer.children),
    }
}

fn unwire_layer(layer: WireLayer, bounds: &Bbox3d) -> Result<Layer, WireError> {
    Ok(Layer {
        id: layer.id,
        name: layer.name,
        sort_index: layer.sort_index,
        hidden: layer.hidden,
        locked: layer.locked,
        omit_from_export: layer.omit_from_export,
        color: layer.color,
        children: into_nodes(layer.children, bounds)?,
    })
}

/// A whole [`World`](map_model::node::World) on the wire, node ids and all. The host sends one
/// of these when a guest joins, so the guest adopts the host's ids rather than minting
/// its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireWorld {
    properties: Vec<(PropertyText, PropertyText)>,
    layers: Vec<WireLayer>,
}

impl WireWorld {
    /// The wire form of `world`.
    pub fn from_world(world: &map_model::node::World) -> Self {
        WireWorld {
            properties: world.properties.clone(),
            layers: world.layers.iter().map(wire_layer).collect(),
        }
    }

    pub fn within_work_budget(&self) -> bool {
        let mut budget = WorkBudget::default();
        self.layers
            .iter()
            .all(|layer| budget.nodes(&layer.children).is_ok())
    }

    /// Rebuilds the world, every brush against `bounds`.
    pub fn into_world(self, bounds: &Bbox3d) -> Result<map_model::node::World, WireError> {
        let mut budget = WorkBudget::default();
        for layer in &self.layers {
            budget.nodes(&layer.children)?;
        }
        if self.layers.first().is_none_or(|layer| layer.id.is_some()) {
            return Err(WireError::World("a default layer is required".into()));
        }
        let world = map_model::node::World {
            properties: self.properties,
            layers: self
                .layers
                .into_iter()
                .map(|l| unwire_layer(l, bounds))
                .collect::<Result<_, _>>()?,
        };
        let mut ids = std::collections::HashSet::new();
        for layer in &world.layers {
            unique_ids(&layer.children, &mut ids)?;
        }
        Ok(world)
    }

    /// This world as one line of JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a WireWorld serializes")
    }

    /// Parses one from a line of JSON.
    pub fn from_json(line: &str) -> Result<Self, WireError> {
        serde_json::from_str(line).map_err(|e| WireError::Json(e.to_string()))
    }
}

/// One thing sent over a live link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WireMessage {
    /// The host's whole world, for a joining guest to adopt.
    World(WireWorld),
    /// One edit.
    Edit(WireEdit),
    /// A guest edit with a delivery identity. The host echoes it in order; the
    /// sender keeps it for reconnect until that echo arrives.
    TrackedEdit {
        /// Unique across processes and submissions.
        id: String,
        /// The reversible edit.
        edit: WireEdit,
    },
    /// The sender's current selection, by node id, so the other editor can show where
    /// they are working.
    Selection(Vec<u64>),
    /// The name the other person should show for the sender. Sent once on connect and
    /// again whenever it changes.
    Hello(String),
    /// The colour the sender chose to be drawn in, or `None` for the colour of their
    /// place. Sent after `Hello` and whenever it changes. An older build cannot read it
    /// and logs it as undecodable; it then draws the sender in the palette colour.
    Colour(Option<[u8; 3]>),
    /// Where the sender's 3D camera stands and looks, so the other editor can draw
    /// their cursor in space. Sent whenever it has moved enough to notice.
    Camera {
        /// Where the viewer stands, in map units.
        position: [f64; 3],
        /// The way they look, unit length.
        direction: [f64; 3],
    },
    /// A message from one participant, passed on by the host with who it came from.
    ///
    /// With more than two people in a session the host is the hub: everyone talks to
    /// it, and it hands each message on to the rest wrapped in this. `from` 0 is the
    /// host itself; edits also come back to their sender as acknowledgements.
    Relayed {
        /// Who sent the inner message.
        from: u32,
        /// What they sent.
        message: Box<WireMessage>,
    },
    /// A participant left; the host tells everyone else.
    Left {
        /// Who is gone.
        peer: u32,
    },
}

impl WireMessage {
    /// Same envelope as Relayed, borrowing the payload until it is decoded locally.
    pub(super) fn relayed_json(&self, from: u32) -> String {
        #[derive(Serialize)]
        enum Envelope<'a> {
            Relayed { from: u32, message: &'a WireMessage },
        }
        serde_json::to_string(&Envelope::Relayed {
            from,
            message: self,
        })
        .expect("a relayed WireMessage serializes")
    }

    /// This message as one line of JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a WireMessage serializes")
    }

    /// Parses one from a line of JSON.
    pub fn from_json(line: &str) -> Result<Self, WireError> {
        serde_json::from_str(line).map_err(|e| WireError::Json(e.to_string()))
    }
}

/// An [`Edit`] in serializable form.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WireEdit {
    /// Nodes replaced with new versions of themselves.
    Changed {
        /// What they were.
        before: Vec<WireNode>,
        /// What they became.
        after: Vec<WireNode>,
    },
    /// Nodes added to a layer.
    Added {
        /// The layer's position in the world's layer list.
        layer: usize,
        /// The layer's id, which is what the receiver goes by: a position shifts when
        /// another participant removes a layer before it. `None` for the default layer,
        /// and from a build that did not send it, which leaves the position to go by.
        /// An older build ignores the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_id: Option<String>,
        /// The nodes.
        nodes: Vec<WireNode>,
    },
    /// Nodes removed from a layer.
    Removed {
        /// The layer's position.
        layer: usize,
        /// The nodes.
        nodes: Vec<WireNode>,
    },
    /// Root order in a layer, using stable node identifiers.
    Reordered {
        layer: usize,
        /// The layer's id, as for [`WireEdit::Added`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer_id: Option<String>,
        before: Vec<u64>,
        after: Vec<u64>,
    },
    /// A layer put into the list, with its contents.
    LayerInserted {
        /// Its position.
        index: usize,
        /// The layer.
        layer: WireLayer,
    },
    /// A layer taken out of the list.
    LayerRemoved {
        /// Its position.
        index: usize,
        /// The layer.
        layer: WireLayer,
    },
    /// A layer renamed.
    LayerChanged {
        /// Its position.
        index: usize,
        /// What it was.
        before: WireLayer,
        /// What it became.
        after: WireLayer,
    },
    /// Worldspawn's properties changed.
    WorldChanged {
        /// What they were.
        before: Vec<(PropertyText, PropertyText)>,
        /// What they became.
        after: Vec<(PropertyText, PropertyText)>,
    },
    /// Several edits that are one step.
    Batch(Vec<WireEdit>),
}

impl WireEdit {
    /// The wire form of `edit`, without layer ids: its layers go by position.
    pub fn from_edit(edit: &Edit) -> Self {
        Self::from_edit_in(edit, &[])
    }

    /// The wire form of `edit` made in a world whose layers have the ids `layers`, in
    /// order, so the layers it adds to and reorders are named by id as well.
    pub fn from_edit_in(edit: &Edit, layers: &[Option<String>]) -> Self {
        let id_of = |layer: usize| layers.get(layer).cloned().flatten();
        match edit {
            Edit::Changed { before, after } => WireEdit::Changed {
                before: from_nodes(before),
                after: from_nodes(after),
            },
            Edit::Added { layer, nodes } => WireEdit::Added {
                layer: *layer,
                layer_id: id_of(*layer),
                nodes: from_nodes(nodes),
            },
            Edit::Removed { layer, nodes } => WireEdit::Removed {
                layer: *layer,
                nodes: from_nodes(nodes),
            },
            Edit::Reordered {
                layer,
                before,
                after,
            } => WireEdit::Reordered {
                layer: *layer,
                layer_id: id_of(*layer),
                before: before.iter().map(|id| id.0).collect(),
                after: after.iter().map(|id| id.0).collect(),
            },
            Edit::LayerInserted { index, layer } => WireEdit::LayerInserted {
                index: *index,
                layer: wire_layer(layer),
            },
            Edit::LayerRemoved { index, layer } => WireEdit::LayerRemoved {
                index: *index,
                layer: wire_layer(layer),
            },
            Edit::LayerChanged {
                index,
                before,
                after,
            } => WireEdit::LayerChanged {
                index: *index,
                before: wire_layer(before),
                after: wire_layer(after),
            },
            Edit::WorldChanged { before, after } => WireEdit::WorldChanged {
                before: before.clone(),
                after: after.clone(),
            },
            Edit::Batch(parts) => WireEdit::Batch(
                parts
                    .iter()
                    .map(|part| WireEdit::from_edit_in(part, layers))
                    .collect(),
            ),
        }
    }

    /// The [`Edit`] this stands for, rebuilding every brush against `bounds`.
    pub fn within_work_budget(&self) -> bool {
        WorkBudget::default().edit(self).is_ok()
    }

    pub fn into_edit(self, bounds: &Bbox3d) -> Result<Edit, WireError> {
        WorkBudget::default().edit(&self)?;
        self.rebuild(bounds)
    }

    // The single budget pass above already walked every nested edit.
    fn rebuild(self, bounds: &Bbox3d) -> Result<Edit, WireError> {
        Ok(match self {
            WireEdit::Changed { before, after } => Edit::Changed {
                before: into_nodes(before, bounds)?,
                after: into_unique_nodes(after, bounds)?,
            },
            WireEdit::Added { layer, nodes, .. } => Edit::Added {
                layer,
                nodes: into_unique_nodes(nodes, bounds)?,
            },
            WireEdit::Removed { layer, nodes } => Edit::Removed {
                layer,
                nodes: into_nodes(nodes, bounds)?,
            },
            WireEdit::Reordered {
                layer,
                before,
                after,
                ..
            } => Edit::Reordered {
                layer,
                before: before.into_iter().map(NodeId).collect(),
                after: after.into_iter().map(NodeId).collect(),
            },
            WireEdit::LayerInserted { index, layer } => Edit::LayerInserted {
                index,
                layer: {
                    let layer = unwire_layer(layer, bounds)?;
                    unique_ids(&layer.children, &mut std::collections::HashSet::new())?;
                    layer
                },
            },
            WireEdit::LayerRemoved { index, layer } => Edit::LayerRemoved {
                index,
                layer: unwire_layer(layer, bounds)?,
            },
            WireEdit::LayerChanged {
                index,
                before,
                after,
            } => Edit::LayerChanged {
                index,
                before: unwire_layer(before, bounds)?,
                after: unwire_layer(after, bounds)?,
            },
            WireEdit::WorldChanged { before, after } => Edit::WorldChanged { before, after },
            WireEdit::Batch(parts) => Edit::Batch(
                parts
                    .into_iter()
                    .map(|p| p.rebuild(bounds))
                    .collect::<Result<_, _>>()?,
            ),
        })
    }

    /// The layer ids the layer-addressed parts name, in the order
    /// [`crate::document::Document::apply_remote_to`] meets them: each `Added` and
    /// `Reordered`, batches in order.
    pub fn layer_targets(&self) -> Vec<Option<String>> {
        fn walk(edit: &WireEdit, out: &mut Vec<Option<String>>) {
            match edit {
                WireEdit::Added { layer_id, .. } | WireEdit::Reordered { layer_id, .. } => {
                    out.push(layer_id.clone())
                }
                WireEdit::Batch(parts) => parts.iter().for_each(|part| walk(part, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }

    /// This edit as a single line of JSON, ready to send.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a WireEdit serializes")
    }

    /// Parses one from a line of JSON.
    pub fn from_json(line: &str) -> Result<Self, WireError> {
        serde_json::from_str(line).map_err(|e| WireError::Json(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_model::io::map_reader::read_map;
    use map_model::node::{build_tree, World};

    fn valid_patch() -> Patch {
        use geometry_math::vec::{Vec2f, Vec3d};
        Patch {
            subdivisions: None,
            parameters: [0.; 3],
            material_name: "stone".into(),
            rows: 3,
            columns: 3,
            control_points: (0..9)
                .map(|i| map_model::io::map_reader::PatchControlPoint {
                    position: Vec3d::new((i % 3) as f64, (i / 3) as f64, 0.0),
                    uv: Vec2f::zero(),
                })
                .collect(),
            id: Some(42),
            line: 0,
        }
    }

    #[test]
    fn network_work_budget_rejects_costly_geometry_before_reconstruction() {
        // Invalid empty first brush would normally return Brush; the later costly
        // object must instead reject the whole message during preflight.
        let nodes = vec![
            WireNode {
                id: 1,
                kind: WireKind::Brush { faces: vec![] },
            },
            WireNode {
                id: 2,
                kind: WireKind::Patch(Patch {
                    subdivisions: None,
                    parameters: [0.; 3],
                    rows: 67,
                    columns: 3,
                    control_points: vec![],
                    material_name: "test".into(),
                    id: None,
                    line: 0,
                }),
            },
        ];
        let edit = WireEdit::Added {
            layer: 0,
            layer_id: None,
            nodes,
        };
        assert_eq!(edit.into_edit(&bounds()).unwrap_err(), WireError::Limit);
        let edit = WireEdit::Batch(vec![WireEdit::Batch(vec![]); 100_001]);
        assert_eq!(edit.into_edit(&bounds()).unwrap_err(), WireError::Limit);
    }

    #[test]
    fn patch_wire_rejects_invalid_grids_coordinates_and_world_bounds() {
        let good = valid_patch();
        let mut bad = Vec::new();
        for (rows, columns) in [(0, 3), (1, 3), (4, 3), (3, 4), (usize::MAX, usize::MAX)] {
            let mut patch = good.clone();
            patch.rows = rows;
            patch.columns = columns;
            bad.push(patch);
        }
        let mut patch = good.clone();
        patch.control_points.pop();
        bad.push(patch);
        let mut patch = good.clone();
        patch.control_points.push(patch.control_points[0]);
        bad.push(patch);
        let mut patch = good.clone();
        patch.control_points[0].position.v[0] = f64::NAN;
        bad.push(patch);
        let mut patch = good.clone();
        patch.control_points[0].uv.v[0] = f32::INFINITY;
        bad.push(patch);
        let mut patch = good;
        patch.control_points[0].position.v[0] = bounds().max.x() + 1.0;
        bad.push(patch);
        for patch in bad {
            // Oversized dimensions are now rejected by the earlier work budget.
            let node = Node::new(NodeKind::Patch(patch));
            let edit = Edit::Added {
                layer: 0,
                nodes: vec![node.clone()],
            };
            assert!(matches!(
                WireEdit::from_edit(&edit).into_edit(&bounds()),
                Err(WireError::Patch(_) | WireError::Limit)
            ));
            let mut world = a_world();
            world.layers[0].children = vec![node];
            assert!(matches!(
                WireWorld::from_world(&world).into_world(&bounds()),
                Err(WireError::Patch(_) | WireError::Limit)
            ));
        }
        let patch = valid_patch();
        let node = Node::new(NodeKind::Patch(patch.clone()));
        let wire = WireNode::from_node(&node);
        let encoded = serde_json::to_string(&wire).unwrap();
        let wire: WireNode = serde_json::from_str(&encoded).unwrap();
        let restored = wire.into_node(&bounds()).unwrap();
        assert_eq!(restored.id, node.id);
        let NodeKind::Patch(back) = restored.kind else {
            panic!("patch")
        };
        assert_eq!(back, patch);
    }

    fn bounds() -> Bbox3d {
        Bbox3d::from_scalars(-16384.0, 16384.0)
    }

    const A_BOX: &str = "\
{
\"classname\" \"worldspawn\"
{
( -64 -64 -16 ) ( -64 -63 -16 ) ( -64 -64 -15 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -64 -64 -15 ) ( -63 -64 -16 ) stone 0 0 0 1 1
( -64 -64 -16 ) ( -63 -64 -16 ) ( -64 -63 -16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 65 16 ) ( 65 64 16 ) stone 0 0 0 1 1
( 64 64 16 ) ( 65 64 16 ) ( 64 64 17 ) stone 0 0 0 1 1
( 64 64 16 ) ( 64 64 17 ) ( 64 65 16 ) stone 0 0 0 1 1
}
}
";

    fn a_world() -> World {
        build_tree(&read_map(A_BOX, None).unwrap(), &bounds()).world
    }

    fn a_brush_node() -> Node {
        let world = a_world();
        map_model::node::brushes(&world)
            .first()
            .map(|b| Node {
                id: NodeId(42),
                kind: NodeKind::Brush((*b).clone()),
            })
            .unwrap()
    }

    #[test]
    fn a_brush_node_round_trips_through_the_wire() {
        let node = a_brush_node();
        let wire = WireNode::from_node(&node);
        let back = wire.into_node(&bounds()).unwrap();

        assert_eq!(back.id, node.id);
        let (NodeKind::Brush(a), NodeKind::Brush(b)) = (&node.kind, &back.kind) else {
            panic!("expected brushes");
        };
        assert_eq!(a.faces(), b.faces());
    }

    #[test]
    fn an_entity_with_a_brush_round_trips() {
        let entity = Node {
            id: NodeId(7),
            kind: NodeKind::Entity(EntityNode {
                properties: vec![
                    ("classname".into(), "func_detail".into()),
                    ("_phong".into(), "1".into()),
                ],
                children: vec![a_brush_node()],
            }),
        };
        let back = WireNode::from_node(&entity).into_node(&bounds()).unwrap();
        assert_eq!(back.id, entity.id);
        let NodeKind::Entity(e) = &back.kind else {
            panic!()
        };
        assert_eq!(e.properties.len(), 2);
        assert_eq!(e.children.len(), 1);
        assert_eq!(e.children[0].id, NodeId(42));
    }

    #[test]
    fn borrowed_relay_matches_the_wire_envelope() {
        let inner = WireMessage::TrackedEdit {
            id: "local-1".into(),
            edit: WireEdit::from_edit(&Edit::Added {
                layer: 0,
                nodes: vec![a_brush_node()],
            }),
        };
        let json = inner.relayed_json(17);
        let expected = WireMessage::Relayed {
            from: 17,
            message: Box::new(inner),
        };
        assert_eq!(json, expected.to_json());
    }

    #[test]
    fn an_edit_round_trips_through_json() {
        let edit = Edit::Batch(vec![
            Edit::Added {
                layer: 0,
                nodes: vec![a_brush_node()],
            },
            Edit::Changed {
                before: vec![a_brush_node()],
                after: vec![a_brush_node()],
            },
            Edit::Removed {
                layer: 2,
                nodes: vec![a_brush_node()],
            },
        ]);

        let json = WireEdit::from_edit(&edit).to_json();
        assert!(!json.contains('\n'), "one line: {json}");

        let back = WireEdit::from_json(&json)
            .unwrap()
            .into_edit(&bounds())
            .unwrap();
        let Edit::Batch(parts) = back else {
            panic!("expected a batch")
        };
        assert!(matches!(parts[0], Edit::Added { layer: 0, .. }));
        assert!(matches!(parts[1], Edit::Changed { .. }));
        assert!(matches!(parts[2], Edit::Removed { layer: 2, .. }));
    }

    #[test]
    fn a_broken_brush_is_an_error_not_a_panic() {
        let bad = WireEdit::Added {
            layer: 0,
            layer_id: None,
            nodes: vec![WireNode {
                id: 1,
                kind: WireKind::Brush { faces: vec![] },
            }],
        };
        let json = bad.to_json();
        assert!(matches!(
            WireEdit::from_json(&json).unwrap().into_edit(&bounds()),
            Err(WireError::Brush(_))
        ));
    }

    #[test]
    fn malformed_json_is_an_error() {
        assert!(matches!(
            WireEdit::from_json("not json"),
            Err(WireError::Json(_))
        ));
    }
    #[test]
    fn world_snapshot_requires_default_layer_and_unique_node_ids() {
        assert!(WireWorld::from_json(r#"{"properties":[],"layers":[]}"#)
            .unwrap()
            .into_world(&bounds())
            .is_err());
        let mut world = a_world();
        world.layers[0].id = Some("custom".into());
        assert!(WireWorld::from_world(&world).into_world(&bounds()).is_err());
        world.layers[0].id = None;
        let node = world.layers[0].children[0].clone();
        world.layers[0].children.push(node);
        assert!(WireWorld::from_world(&world).into_world(&bounds()).is_err());
        assert!(WireWorld::from_world(&a_world())
            .into_world(&bounds())
            .is_ok());
    }

    #[test]
    fn network_edit_rejects_duplicate_node_identities() {
        let twice = Edit::Added {
            layer: 0,
            nodes: vec![a_brush_node(), a_brush_node()],
        };
        let json = WireEdit::from_edit(&twice).to_json();
        assert!(matches!(
            WireEdit::from_json(&json).unwrap().into_edit(&bounds()),
            Err(WireError::World(_))
        ));

        // A brush entity holding the same brush id as its sibling, inside a batch.
        let entity = Node {
            id: NodeId(7),
            kind: NodeKind::Entity(EntityNode {
                properties: vec![("classname".into(), "func_wall".into())],
                children: vec![a_brush_node()],
            }),
        };
        let nested = Edit::Batch(vec![Edit::Added {
            layer: 0,
            nodes: vec![a_brush_node(), entity],
        }]);
        let json = WireEdit::from_edit(&nested).to_json();
        assert!(matches!(
            WireEdit::from_json(&json).unwrap().into_edit(&bounds()),
            Err(WireError::World(_))
        ));

        let once = Edit::Added {
            layer: 0,
            nodes: vec![a_brush_node()],
        };
        assert!(WireEdit::from_edit(&once).into_edit(&bounds()).is_ok());
    }
}
