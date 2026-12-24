//! The document tree: what the editor shows in its outliner.
//!
//! The `.map` format has no notion of layers or groups — it is a flat list of entities.
//! Editors record the structure anyway, by writing each layer and group as a
//! `func_group` entity carrying `_tb_` properties, and having every node name the layer or
//! group it belongs to. [`build_tree`] puts that structure back together, and
//! [`flatten_tree`] takes it apart again for writing.
//!
//! Nodes that name a parent which is not in the file are attached to the default layer
//! rather than dropped, and the discrepancy is reported. A map that has lost a layer
//! definition is still worth opening.

use std::borrow::Cow;

use geometry_math::bbox::Bbox3d;
use geometry_math::vec::Vec3d;
use rustc_hash::FxHashMap;

use crate::brush::{Brush, BrushError};
use crate::entity_properties::{keys, values};
use crate::io::map_reader::{Brush as RawBrush, Entity, Entity as RawEntity, MapFile, Patch};
use crate::map_format::MapFormat;
use crate::PropertyText;

/// A handle to a node that stays valid while the node is edited.
///
/// Selection, undo and linking all need to name a node without holding a reference to it
/// or relying on its position in the tree, both of which an edit can invalidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u64);

impl NodeId {
    /// Returns an id that no node has been given yet -- in this process or, with
    /// overwhelming likelihood, in any other editor's, since the high bits are a random
    /// per-process prefix. That is what lets a live session apply an edit that names a
    /// node by an id another person's editor minted. See [`crate::ids::session_prefix`].
    pub fn next() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::OnceLock;
        static COUNTER: OnceLock<AtomicU64> = OnceLock::new();
        let counter = COUNTER
            .get_or_init(|| AtomicU64::new((u64::from(crate::ids::session_prefix()) << 32) | 1));
        NodeId(counter.fetch_add(1, Ordering::Relaxed))
    }
}

/// A node in the document tree.
#[derive(Debug, Clone)]
pub struct Node {
    /// The node's handle.
    pub id: NodeId,
    /// What the node is.
    pub kind: NodeKind,
}

impl Node {
    /// Creates a node with a fresh id.
    pub fn new(kind: NodeKind) -> Self {
        Self {
            id: NodeId::next(),
            kind,
        }
    }

    /// A node that already has an identity: one read back from a file that carried it,
    /// or one an edit from another editor named.
    pub fn with_id(id: NodeId, kind: NodeKind) -> Self {
        Self { id, kind }
    }

    /// Returns the brush this node holds, if it is a brush.
    #[inline]
    pub fn as_brush(&self) -> Option<&Brush> {
        match &self.kind {
            NodeKind::Brush(brush) => Some(brush),
            _ => None,
        }
    }
}

/// What a node is.
#[derive(Debug, Clone)]
pub enum NodeKind {
    /// A layer: the top level grouping, always a child of the world.
    Layer(Layer),
    /// A group: a named collection the user can select and move as one.
    Group(Group),
    /// An entity, with or without brushes of its own.
    Entity(EntityNode),
    /// A brush.
    Brush(Brush),
    /// A Bézier patch.
    ///
    /// Nothing here edits one, but the tree has to hold it: a patch that the tree does
    /// not know about is a patch that is lost the next time the map is saved.
    Patch(Patch),
}

/// The world: the document's root.
#[derive(Debug, Clone)]
pub struct World {
    /// The worldspawn's properties, with the editor's own ones removed.
    pub properties: Vec<(PropertyText, PropertyText)>,
    /// The layers, in their sort order. The first is the default layer.
    pub layers: Vec<Layer>,
}

/// A layer.
#[derive(Debug, Clone)]
pub struct Layer {
    /// The layer's identifier, as written in `_tb_id`.
    ///
    /// The default layer has none, since it is the worldspawn itself.
    pub id: Option<String>,
    /// The layer's name.
    pub name: String,
    /// Where the layer sits in the layer list.
    pub sort_index: i32,
    /// Whether the layer is hidden.
    pub hidden: bool,
    /// Whether the layer is locked against editing.
    pub locked: bool,
    /// Whether the layer is left out of exports.
    pub omit_from_export: bool,
    /// The colour the layer list shows it in, as written in `_tb_layer_color`.
    ///
    /// Kept as it was read rather than parsed: nothing here changes it, and a colour
    /// written back from four rounded floats would not be the one the file had.
    pub color: Option<String>,
    /// The layer's contents.
    pub children: Vec<Node>,
}

/// A group.
#[derive(Debug, Clone)]
pub struct Group {
    /// The group's identifier, as written in `_tb_id`.
    pub id: String,
    /// The group's name.
    pub name: String,
    /// The id linking this group to the others it is a copy of, if it is linked.
    pub linked_group_id: Option<String>,
    /// The transformation applied to the group as a whole, as written in
    /// `_tb_transformation`.
    ///
    /// Kept as it was read: it is what tells a linked group how it sits relative to the
    /// others, and rewriting it from something derived would only lose precision.
    pub transformation: Option<String>,
    /// The group's contents.
    pub children: Vec<Node>,
}

/// An entity.
#[derive(Debug, Clone)]
pub struct EntityNode {
    /// The entity's properties, with the editor's own ones removed.
    pub properties: Vec<(PropertyText, PropertyText)>,
    /// The entity's brushes.
    pub children: Vec<Node>,
}

impl EntityNode {
    /// Returns the value of the given property.
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns the entity's class.
    #[inline]
    pub fn classname(&self) -> Option<&str> {
        self.property(keys::CLASSNAME)
    }

    /// Returns whether this entity has brushes of its own.
    #[inline]
    pub fn is_brush_entity(&self) -> bool {
        !self.children.is_empty()
    }

    /// Returns where a point entity sits, from its `origin` property.
    ///
    /// Returns `None` for an entity with no origin, which is either a brush entity — its
    /// position is its brushes' — or a malformed one.
    pub fn origin(&self) -> Option<Vec3d> {
        parse_vec3(self.property(keys::ORIGIN)?)
    }

    /// Sets where a point entity sits.
    pub fn set_origin(&mut self, origin: Vec3d) {
        use std::fmt::Write;
        let own = self.properties.iter_mut().find(|(k, _)| k == keys::ORIGIN);
        let value = match own {
            Some((_, value)) => value,
            None => {
                self.properties
                    .push((keys::ORIGIN.into(), PropertyText::default()));
                &mut self.properties.last_mut().expect("just added").1
            }
        };
        // Into the text it already has: a drag writes it on every step.
        value.clear();
        let [x, y, z] = origin.v.map(Coordinate);
        write!(value, "{x} {y} {z}").expect("a string takes any text");
    }

    /// Sets a property, replacing the value it had or adding it at the end.
    ///
    /// `Entity::addOrUpdateProperty`. Adding at the end rather than in sorted order is
    /// what keeps a file's own property order when only one of them changes.
    pub fn set_property(&mut self, key: &str, value: impl Into<PropertyText>) {
        let value = value.into();
        match self.properties.iter_mut().find(|(k, _)| k == key) {
            Some((_, existing)) => *existing = value,
            None => self.properties.push((key.into(), value)),
        }
    }

    /// Removes a property, if it is there. `Entity::removeProperty`.
    pub fn remove_property(&mut self, key: &str) {
        self.properties.retain(|(k, _)| k != key);
    }

    /// The keys this entity keeps its own value for when its linked group is rebuilt from
    /// another member -- its own `targetname`, say. `Entity::protectedProperties`, read
    /// from the `;`-separated `_tb_protected_properties` list the way `MapReader` reads it.
    pub fn protected_properties(&self) -> Vec<String> {
        let mut keys = Vec::new();
        let Some(value) = self.property(keys::TB_PROTECTED_PROPERTIES) else {
            return keys;
        };
        // Decode while splitting. Only an unescaped semicolon ends a key.
        // Preserve unknown escapes and a final backslash, as str_unescape does.
        let mut key = String::new();
        let mut chars = value.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                ';' => {
                    if !key.is_empty() {
                        keys.push(std::mem::take(&mut key));
                    }
                }
                '\\' => key.push(chars.next_if(|&c| matches!(c, ';' | '\\')).unwrap_or('\\')),
                _ => key.push(c),
            }
        }
        if !key.is_empty() {
            keys.push(key);
        }
        keys
    }

    /// Sets the protected-property list, writing it back to `_tb_protected_properties` (or
    /// dropping the key when the list is empty), the way `NodeWriter` writes it.
    pub fn set_protected_properties(&mut self, keys: &[String]) {
        if keys.is_empty() {
            self.remove_property(keys::TB_PROTECTED_PROPERTIES);
            return;
        }
        let joined = keys
            .iter()
            .map(|key| text_utils::string_format::str_escape(key, ";", '\\'))
            .collect::<Vec<_>>()
            .join(";");
        self.set_property(keys::TB_PROTECTED_PROPERTIES, joined);
    }
}

/// Reads three whitespace-separated numbers, as an entity property writes them.
fn parse_vec3(text: &str) -> Option<Vec3d> {
    // Every walk over the point entities reads all their origins.
    if let Some(position) = plain_vec3(text.as_bytes()) {
        return Some(position);
    }
    let mut numbers = text.split_whitespace().filter_map(|n| n.parse().ok());
    let position = Vec3d::new(numbers.next()?, numbers.next()?, numbers.next()?);
    numbers.next().is_none().then_some(position)
}

/// Three plain decimals with one space between them, which is how nearly every origin is
/// written, or `None` for anything else. Up to 15 digits and a power of ten up to 10^15
/// are exact in an `f64`, so their one division rounds as `str::parse` does.
fn plain_vec3(text: &[u8]) -> Option<Vec3d> {
    const TENS: [f64; 16] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    ];
    let mut rest = text;
    let mut values = [0.0; 3];
    for (i, value) in values.iter_mut().enumerate() {
        if i > 0 {
            rest = rest.strip_prefix(b" ")?;
        }
        let negative = rest.first() == Some(&b'-');
        if negative {
            rest = &rest[1..];
        }
        let (mut mantissa, mut digits, mut decimals, mut point) = (0u64, 0, 0, false);
        while let Some((&byte, after)) = rest.split_first() {
            match byte {
                b'0'..=b'9' => {
                    mantissa = mantissa * 10 + u64::from(byte - b'0');
                    digits += 1;
                    decimals += usize::from(point);
                    if digits > 15 {
                        return None;
                    }
                }
                b'.' if !point => point = true,
                b' ' => break,
                _ => return None,
            }
            rest = after;
        }
        if digits == 0 {
            return None;
        }
        let size = mantissa as f64 / TENS[decimals];
        *value = if negative { -size } else { size };
    }
    let [x, y, z] = values;
    rest.is_empty().then(|| Vec3d::new(x, y, z))
}

/// A coordinate the way a map file writes one: whole numbers without a point.
struct Coordinate(f64);

impl std::fmt::Display for Coordinate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self(value) = *self;
        if value == value.trunc() && value.abs() < 1e15 {
            write!(f, "{}", value as i64)
        } else {
            write!(f, "{value}")
        }
    }
}

/// Walks the tree and returns every point entity in it, with the id of its node.
///
/// A point entity is one with an origin and no brushes: a light, a spawn point, a
/// trigger's target. These have no geometry of their own, so the editor draws them as a
/// box at their origin.
pub fn point_entities(world: &World) -> Vec<(NodeId, &EntityNode)> {
    let mut result = Vec::new();
    visit_point_entities(world, |id, entity, _| result.push((id, entity)));
    result
}

/// Visits point entities in drawing order without allocating per-layer buffers.
pub fn visit_point_entities<'a>(
    world: &'a World,
    mut visit: impl FnMut(NodeId, &'a EntityNode, usize),
) {
    visit_entities(world, |id, entity, layer| {
        if !entity.is_brush_entity() && entity.origin().is_some() {
            visit(id, entity, layer);
        }
    });
}

/// Visits every entity in tree order together with its top-level layer.
pub fn visit_entities<'a>(world: &'a World, mut visit: impl FnMut(NodeId, &'a EntityNode, usize)) {
    fn walk<'a>(
        nodes: &'a [Node],
        layer: usize,
        visit: &mut impl FnMut(NodeId, &'a EntityNode, usize),
    ) {
        for node in nodes {
            match &node.kind {
                NodeKind::Entity(entity) => {
                    visit(node.id, entity, layer);
                    walk(&entity.children, layer, visit);
                }
                NodeKind::Group(group) => walk(&group.children, layer, visit),
                NodeKind::Layer(nested) => walk(&nested.children, layer, visit),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }
    for (index, layer) in world.layers.iter().enumerate() {
        walk(&layer.children, index, &mut visit);
    }
}

/// The name given to the default layer, which the `.map` format does not record.
pub const DEFAULT_LAYER_NAME: &str = "Default Layer";

/// Something [`build_tree`] worked around rather than giving up on.
#[derive(Debug, Clone, PartialEq)]
pub enum TreeWarning {
    /// A repeated persistent node id was reassigned to keep objects independently editable.
    DuplicateNodeId {
        /// The repeated id read from the map.
        id: NodeId,
        /// The fresh id assigned to the later object.
        replacement: NodeId,
    },
    /// A node named a parent that is not in the file, so it went to the default layer.
    MissingParent {
        /// The id that was named.
        id: String,
        /// The line of the node that named it.
        line: usize,
    },
    /// An excessively nested subtree was moved intact to the default layer.
    GroupDepthLimit {
        /// The group that could not safely receive another subtree.
        id: String,
        /// The source line of the moved subtree.
        line: usize,
    },
    /// A brush's faces do not enclose a volume, so the brush was dropped.
    InvalidBrush {
        /// Why it could not be built.
        cause: BrushError,
        /// The line the brush starts on.
        line: usize,
    },
    /// Only the first worldspawn controls the world. The others remain editable entities.
    DuplicateWorldspawn {
        /// The line of the worldspawn that controls the world.
        first_line: usize,
        /// The line of the extra worldspawn.
        line: usize,
    },
    /// The file has no worldspawn, so an empty one was assumed.
    NoWorldspawn,
}

impl std::fmt::Display for TreeWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeWarning::DuplicateNodeId { id, replacement } => write!(f, "duplicate node id {} was replaced with {}", id.0, replacement.0),
            TreeWarning::MissingParent { id, line } => write!(
                f,
                "line {line}: no layer or group has id \"{id}\", so its contents went to the default layer"
            ),
            TreeWarning::GroupDepthLimit { id, line } => write!(
                f,
                "line {line}: nesting under group \"{id}\" exceeds {MAX_GROUP_DEPTH} groups; moved the subtree intact to the default layer"
            ),
            TreeWarning::InvalidBrush { cause, line } => {
                write!(f, "line {line}: dropped a brush: {cause}")
            }
            TreeWarning::DuplicateWorldspawn { first_line, line } => write!(
                f,
                "line {line}: extra worldspawn kept as a separate entity (the world starts on line {first_line})"
            ),
            TreeWarning::NoWorldspawn => {
                f.write_str("the file has no worldspawn entity, so an empty world was assumed")
            }
        }
    }
}

/// A document tree, and whatever had to be worked around to build it.
#[derive(Debug, Clone)]
pub struct Tree {
    /// The world.
    pub world: World,
    /// What the reader worked around.
    pub warnings: Vec<TreeWarning>,
}

/// Builds the document tree from a map file.
pub fn build_tree(map: &MapFile, world_bounds: &Bbox3d) -> Tree {
    let entities = Cow::Borrowed(map.entities.as_slice());
    build_tree_with(entities, world_bounds, |_, entity, bounds, warnings| {
        brush_nodes(entity, bounds, warnings)
    })
}

/// Consumes parsed geometry instead of copying every face and patch on map open.
pub fn build_tree_owned(mut map: MapFile, world_bounds: &Bbox3d) -> Tree {
    // The brushes of every entity in one list, since most entities have only a few.
    let counts: Vec<usize> = map.entities.iter().map(|e| e.brushes.len()).collect();
    let mut parsed = Vec::with_capacity(counts.iter().sum());
    for entity in &mut map.entities {
        parsed.append(&mut entity.brushes);
    }
    let build = |brush: RawBrush| {
        let built = Brush::from_faces(world_bounds, brush.faces);
        (brush.id, brush.line, built)
    };
    // Finding a brush's corners needs nothing from the other brushes. Ids are given out
    // below, in file order.
    let mut built: Vec<Option<_>> = if parsed.len() >= PARALLEL_BUILDS {
        use rayon::prelude::*;
        let parsed = parsed.into_par_iter().with_min_len(8);
        parsed.map(|brush| Some(build(brush))).collect()
    } else {
        parsed.into_iter().map(|brush| Some(build(brush))).collect()
    };
    let mut first = 0;
    let mut geometry: Vec<_> = counts
        .into_iter()
        .zip(&mut map.entities)
        .map(|(count, entity)| {
            let brushes = first..first + count;
            first = brushes.end;
            Some((brushes, std::mem::take(&mut entity.patches)))
        })
        .collect();
    let entities = Cow::Owned(map.entities);
    build_tree_with(entities, world_bounds, |index, _, _, warnings| {
        let (brushes, patches) = geometry[index]
            .take()
            .expect("entity geometry is used once");
        let mut nodes = Vec::with_capacity(brushes.len() + patches.len());
        for patch in patches {
            nodes.push(match patch.id {
                Some(id) => Node::with_id(NodeId(id), NodeKind::Patch(patch)),
                None => Node::new(NodeKind::Patch(patch)),
            });
        }
        for (id, line, built) in built[brushes].iter_mut().filter_map(Option::take) {
            match built {
                Ok(brush) => nodes.push(match id {
                    Some(id) => Node::with_id(NodeId(id), NodeKind::Brush(brush)),
                    None => Node::new(NodeKind::Brush(brush)),
                }),
                Err(cause) => warnings.push(TreeWarning::InvalidBrush { cause, line }),
            }
        }
        nodes
    })
}

/// From this many brushes up, a map's brushes are built on all cores.
const PARALLEL_BUILDS: usize = 64;

/// Builds the tree. The properties of `entities` it owns are moved into the nodes.
fn build_tree_with(
    mut entities: Cow<'_, [RawEntity]>,
    world_bounds: &Bbox3d,
    mut geometry: impl FnMut(usize, &RawEntity, &Bbox3d, &mut Vec<TreeWarning>) -> Vec<Node>,
) -> Tree {
    let mut warnings = Vec::new();

    // The worldspawn is the first entity with that classname, not simply the first
    // entity: a hand-edited file may have moved it.
    let worldspawn = entities
        .iter()
        .enumerate()
        .find(|(_, e)| e.classname() == Some(values::WORLDSPAWN));
    if worldspawn.is_none() {
        warnings.push(TreeWarning::NoWorldspawn);
    }

    let mut default_layer = Layer {
        id: None,
        name: DEFAULT_LAYER_NAME.to_string(),
        sort_index: 0,
        hidden: false,
        locked: false,
        omit_from_export: false,
        color: None,
        children: Vec::new(),
    };

    // The worldspawn is the default layer, so it carries that layer's own properties as
    // well as the world's, and its brushes are the layer's contents.
    if let Some((index, worldspawn)) = worldspawn {
        default_layer.hidden = worldspawn.property(keys::TB_LAYER_HIDDEN) == Some(values::TRUE);
        default_layer.locked = worldspawn.property(keys::TB_LAYER_LOCKED) == Some(values::TRUE);
        default_layer.omit_from_export =
            worldspawn.property(keys::TB_LAYER_OMIT_FROM_EXPORT) == Some(values::TRUE);
        default_layer.color = worldspawn
            .property(keys::TB_LAYER_COLOR)
            .map(str::to_string);
        default_layer
            .children
            .extend(geometry(index, worldspawn, world_bounds, &mut warnings));
    }

    // First pass: pick out the entities that stand for layers and groups.
    let mut layers: Vec<Layer> = Vec::new();
    let mut groups: PendingGroups = Vec::new();
    let mut contents: Vec<(usize, Option<String>)> = Vec::new();

    for (index, entity) in entities.iter().enumerate() {
        if let (Some((first_index, first)), Some(values::WORLDSPAWN)) =
            (worldspawn, entity.classname())
        {
            if index != first_index {
                warnings.push(TreeWarning::DuplicateWorldspawn {
                    first_line: first.line,
                    line: entity.line,
                });
                // Keep the entire extra block in the default layer for recovery.
                contents.push((index, None));
            }
            continue;
        }

        match entity.property(keys::TB_TYPE) {
            Some(values::TYPE_LAYER) => {
                let mut layer = read_layer(entity);
                layer.children = geometry(index, entity, world_bounds, &mut warnings);
                layers.push(layer)
            }
            Some(values::TYPE_GROUP) => {
                let mut group = read_group(entity);
                group.group.children = geometry(index, entity, world_bounds, &mut warnings);
                groups.push(group)
            }
            _ => {
                let parent = parent_id(entity);
                contents.push((index, parent));
            }
        }
    }

    // Groups are placed from the back of the list, so a nested group has to come after
    // the group it sits in. A file may list them either way round (this editor writes a
    // group after its contents), so order them by how deep they nest. A parent chain
    // that loops is cut off after every group has been visited once.
    let first: FxHashMap<&str, usize> = groups
        .iter()
        .enumerate()
        .rev()
        .map(|(index, group)| (group.group.id.as_str(), index))
        .collect();
    let parent_indices: Vec<_> = groups
        .iter()
        .map(|group| {
            group
                .parent
                .as_deref()
                .and_then(|id| first.get(id))
                .copied()
        })
        .collect();
    let mut order: Vec<_> = group_depths(&parent_indices)
        .into_iter()
        .enumerate()
        .map(|(index, depth)| (depth, index))
        .collect();
    // Groups are popped from the back. Reverse the tie break so siblings
    // are appended in file order. For cycles retain the old recovery order.
    order.sort_unstable_by_key(|&(depth, index)| {
        let rank = if depth > groups.len() {
            index
        } else {
            usize::MAX - index
        };
        (depth, rank)
    });
    let file_index: Vec<usize> = order.iter().map(|(_, at)| *at).collect();
    let mut pending: Vec<Option<PendingGroup>> = groups.into_iter().map(Some).collect();
    groups = file_index
        .iter()
        .map(|at| pending[*at].take().expect("each group is taken once"))
        .collect();

    // Keep the first occurrence of duplicate ids, matching the previous linear search.
    let mut parents = ParentIndex::default();
    let mut first_in_file: FxHashMap<&str, usize> = FxHashMap::default();
    for (index, group) in groups.iter().enumerate() {
        let id = group.group.id.as_str();
        if first_in_file
            .get(id)
            .is_none_or(|seen| *seen > file_index[index])
        {
            first_in_file.insert(id, file_index[index]);
            parents.groups.insert(id.to_string(), index);
        }
    }
    for (index, layer) in layers.iter().enumerate() {
        if let Some(id) = &layer.id {
            parents.layers.entry(id.clone()).or_insert(index);
        }
    }

    let properties = worldspawn
        .map(|(_, w)| game_properties(w.properties.clone()))
        .unwrap_or_default();

    // Second pass: fill each group with the entities that name it. Groups are filled
    // before layers because a group may itself sit inside another group.
    for (index, parent) in contents {
        let children = geometry(index, &entities[index], world_bounds, &mut warnings);
        let own = match &mut entities {
            Cow::Owned(entities) => std::mem::take(&mut entities[index].properties),
            Cow::Borrowed(entities) => entities[index].properties.clone(),
        };
        let extra_worldspawn = own
            .iter()
            .find(|(key, _)| key == keys::CLASSNAME)
            .is_some_and(|(_, value)| value == values::WORLDSPAWN);
        let entity = &entities[index];
        // The file's own id where it has one, so an entity is the same entity across a
        // save; a fresh one otherwise.
        let kind = NodeKind::Entity(EntityNode {
            properties: if extra_worldspawn {
                // No structural fields from an extra worldspawn were applied to the tree.
                own
            } else {
                game_properties(own)
            },
            children,
        });
        let node = match entity.id {
            Some(id) => Node::with_id(NodeId(id), kind),
            None => Node::new(kind),
        };
        place(
            node,
            0,
            parent,
            entity.line,
            &parents,
            &mut groups,
            &mut layers,
            &mut default_layer,
            &mut warnings,
        );
    }

    // Groups nest inside their parent group or layer. Working from the back means a
    // group is placed only after anything nested in it has been.
    while let Some(group) = groups.pop() {
        // Popping preserves all remaining indices. Remove only this occurrence:
        // an earlier group with the same id must remain the preferred parent.
        if parents.groups.get(&group.group.id) == Some(&groups.len()) {
            parents.groups.remove(&group.group.id);
        }
        let parent = group.parent.clone();
        let line = group.line;
        let height = group.height;
        let node = Node::new(NodeKind::Group(group.group));
        place(
            node,
            height,
            parent,
            line,
            &parents,
            &mut groups,
            &mut layers,
            &mut default_layer,
            &mut warnings,
        );
    }

    layers.sort_by_key(|layer| layer.sort_index);
    let mut all_layers = vec![default_layer];
    all_layers.extend(layers);

    let mut world = World {
        properties,
        layers: all_layers,
    };
    let mut reserved = all_node_ids(&world);
    let mut seen = rustc_hash::FxHashSet::default();
    fn repair(
        nodes: &mut [Node],
        seen: &mut rustc_hash::FxHashSet<NodeId>,
        reserved: &mut rustc_hash::FxHashSet<NodeId>,
        warnings: &mut Vec<TreeWarning>,
    ) {
        for node in nodes {
            if !seen.insert(node.id) {
                let id = node.id;
                let mut replacement = NodeId::next();
                while !reserved.insert(replacement) {
                    replacement = NodeId::next();
                }
                node.id = replacement;
                seen.insert(replacement);
                if let NodeKind::Patch(patch) = &mut node.kind {
                    patch.id = Some(replacement.0);
                }
                warnings.push(TreeWarning::DuplicateNodeId { id, replacement });
            }
            match &mut node.kind {
                NodeKind::Group(group) => repair(&mut group.children, seen, reserved, warnings),
                NodeKind::Entity(entity) => repair(&mut entity.children, seen, reserved, warnings),
                NodeKind::Layer(layer) => repair(&mut layer.children, seen, reserved, warnings),
                _ => {}
            }
        }
    }
    for layer in &mut world.layers {
        repair(&mut layer.children, &mut seen, &mut reserved, &mut warnings);
    }
    Tree { world, warnings }
}

// Loaded maps may contain arbitrarily long parent chains, but downstream tree
// operations are recursive. This leaves room for entities and their geometry too.
const MAX_GROUP_DEPTH: usize = 128;

/// Resolve each parent chain once, without recursion. Chains entering a cycle keep
/// the old walk's sentinel depth so stable sorting and malformed-file recovery agree.
fn group_depths(parents: &[Option<usize>]) -> Vec<usize> {
    let mut depths: Vec<Option<usize>> = vec![None; parents.len()];
    let mut visiting = vec![false; parents.len()];
    let mut path = Vec::new();
    let cycle_depth = parents.len() + 1;
    for start in 0..parents.len() {
        let mut at = Some(start);
        while let Some(index) = at {
            if depths[index].is_some() || visiting[index] {
                break;
            }
            visiting[index] = true;
            path.push(index);
            at = parents[index];
        }
        let cycle = at.is_some_and(|index| depths[index].is_none());
        while let Some(index) = path.pop() {
            depths[index] = Some(if cycle {
                cycle_depth
            } else {
                parents[index].map_or(0, |parent| {
                    (depths[parent].expect("parent depth was resolved") + 1).min(cycle_depth)
                })
            });
            visiting[index] = false;
        }
    }
    depths.into_iter().map(Option::unwrap).collect()
}

/// A group together with where it belongs, while the tree is being assembled.
struct PendingGroup {
    group: Group,
    height: usize,
    parent: Option<String>,
    line: usize,
}

// The two collections the placer works over hold different things, so it takes them
// separately rather than behind a trait.
type PendingGroups = Vec<PendingGroup>;

#[derive(Default)]
struct ParentIndex {
    groups: FxHashMap<String, usize>,
    layers: FxHashMap<String, usize>,
}

/// Puts a node under the group or layer with the given id, falling back to the default
/// layer and reporting the discrepancy when there is no such parent.
// The mutable arguments are separate parts of the tree under construction, which the
// builder also uses on their own between the two calls.
#[allow(clippy::too_many_arguments)]
fn place(
    node: Node,
    height: usize,
    parent: Option<String>,
    line: usize,
    parents: &ParentIndex,
    groups: &mut PendingGroups,
    layers: &mut [Layer],
    default_layer: &mut Layer,
    warnings: &mut Vec<TreeWarning>,
) {
    let Some(id) = parent else {
        default_layer.children.push(node);
        return;
    };

    if let Some(&index) = parents.groups.get(&id) {
        // Bound recursive visits, cloning and destruction before the tree exists.
        // Recover the entire subtree rather than silently dropping map content.
        if height >= MAX_GROUP_DEPTH {
            warnings.push(TreeWarning::GroupDepthLimit { id, line });
            default_layer.children.push(node);
            return;
        }
        groups[index].height = groups[index].height.max(height + 1);
        groups[index].group.children.push(node);
        return;
    }
    if let Some(&index) = parents.layers.get(&id) {
        layers[index].children.push(node);
        return;
    }

    warnings.push(TreeWarning::MissingParent { id, line });
    default_layer.children.push(node);
}

/// Returns the id of the group or layer an entity says it belongs to.
///
/// A node names both when it is inside a group that is itself inside a layer; the group
/// is the immediate parent, so it wins.
fn parent_id(entity: &RawEntity) -> Option<String> {
    entity
        .property(keys::TB_GROUP)
        .or_else(|| entity.property(keys::TB_LAYER))
        .map(str::to_string)
}

/// Reads a layer from the `func_group` entity standing for it.
///
/// The entity's own brushes are the layer's contents; anything else in the layer names it
/// by id and is attached later.
fn read_layer(entity: &RawEntity) -> Layer {
    Layer {
        id: entity.property(keys::TB_ID).map(str::to_string),
        name: entity
            .property(keys::TB_NAME)
            .unwrap_or("Unnamed Layer")
            .to_string(),
        sort_index: entity
            .property(keys::TB_LAYER_SORT_INDEX)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0),
        hidden: entity.property(keys::TB_LAYER_HIDDEN) == Some(values::TRUE),
        locked: entity.property(keys::TB_LAYER_LOCKED) == Some(values::TRUE),
        omit_from_export: entity.property(keys::TB_LAYER_OMIT_FROM_EXPORT) == Some(values::TRUE),
        color: entity.property(keys::TB_LAYER_COLOR).map(str::to_string),
        children: Vec::new(),
    }
}

/// Reads a group from the `func_group` entity standing for it.
fn read_group(entity: &RawEntity) -> PendingGroup {
    PendingGroup {
        height: 1,
        group: Group {
            id: entity.property(keys::TB_ID).unwrap_or_default().to_string(),
            name: entity
                .property(keys::TB_NAME)
                .unwrap_or("Unnamed Group")
                .to_string(),
            linked_group_id: entity
                .property(keys::TB_LINKED_GROUP_ID)
                .map(str::to_string),
            transformation: entity
                .property(keys::TB_GROUP_TRANSFORMATION)
                .map(str::to_string),
            children: Vec::new(),
        },
        parent: parent_id(entity),
        line: entity.line,
    }
}

/// Builds the brushes of an entity, reporting and dropping any that do not enclose a
/// volume.
/// The solid contents of an entity: its brushes, and its patches.
///
/// Patches are carried through unchanged. Nothing here edits one, but a patch the tree
/// does not hold is a patch that vanishes the next time the map is saved.
fn brush_nodes(
    entity: &RawEntity,
    world_bounds: &Bbox3d,
    warnings: &mut Vec<TreeWarning>,
) -> Vec<Node> {
    let mut nodes = patch_nodes(entity);
    nodes.extend(built_brushes(entity, world_bounds, warnings));
    nodes
}

/// The entity's patches, as nodes.
fn patch_nodes(entity: &RawEntity) -> Vec<Node> {
    entity
        .patches
        .iter()
        .map(|patch| match patch.id {
            Some(id) => Node::with_id(NodeId(id), NodeKind::Patch(patch.clone())),
            None => Node::new(NodeKind::Patch(patch.clone())),
        })
        .collect()
}

fn built_brushes(
    entity: &RawEntity,
    world_bounds: &Bbox3d,
    warnings: &mut Vec<TreeWarning>,
) -> Vec<Node> {
    entity
        .brushes
        .iter()
        .filter_map(
            |brush| match Brush::from_faces(world_bounds, brush.faces.clone()) {
                // The file's own id where it has one, so a brush is the same brush
                // across a save; a fresh one for a brush from an editor that writes
                // none, which is every other editor in the lineage.
                Ok(built) => Some(match brush.id {
                    Some(id) => Node::with_id(NodeId(id), NodeKind::Brush(built)),
                    None => Node::new(NodeKind::Brush(built)),
                }),
                Err(cause) => {
                    warnings.push(TreeWarning::InvalidBrush {
                        cause,
                        line: brush.line,
                    });
                    None
                }
            },
        )
        .collect()
}

/// Strips the properties the tree itself stands for, leaving everything else.
///
/// The structural `_tb_` properties are represented by the tree once it is built; keeping
/// them as well would mean two sources of truth that could disagree. The rest — the
/// material collections, the definition file, an entity's protected properties — is data
/// nothing here reads, and dropping it would lose it on the next save.
fn game_properties(
    mut properties: Vec<(PropertyText, PropertyText)>,
) -> Vec<(PropertyText, PropertyText)> {
    properties.retain(|(key, _)| !crate::entity_properties::is_structural_property(key));
    properties
}

/// Takes the document tree apart into the flat entity list a `.map` file holds.
///
/// This is the inverse of [`build_tree`]. The structure the format cannot express —
/// layers and groups — goes back to being `func_group` entities carrying `_tb_`
/// properties, with every node naming its parent by id.
///
/// Layers and groups that have no id, because the editor made them rather than a file,
/// are given one here.
pub fn flatten_tree(world: &World, format: MapFormat, game: Option<String>) -> MapFile {
    flatten_with_faces(world, format, game, &mut |_, brush| brush.faces().to_vec())
}

/// Write a tree synchronously, borrowing its faces until serialization finishes.
/// Background jobs that outlive the tree still use [`flatten_tree`].
pub fn write_tree_with_prefix(
    world: &World,
    format: MapFormat,
    game: Option<String>,
    prefix: String,
) -> String {
    write_tree_visiting(world, format, game, prefix, |_| {})
}

/// Something with a material that [`write_tree_visiting`] writes.
pub enum Written<'a> {
    /// A face of a brush.
    Face(&'a crate::brush_face::BrushFace),
    /// A curved patch.
    Patch(&'a Patch),
}

/// [`write_tree_with_prefix`], showing `visit` every face and patch in the order the text
/// has them.
pub fn write_tree_visiting(
    world: &World,
    format: MapFormat,
    game: Option<String>,
    prefix: String,
    mut visit: impl FnMut(Written<'_>),
) -> String {
    // Collecting children can reorder entities. Key the borrowed slices by
    // persistent ID, not by visit order. Keep any duplicate in its own brush
    // so even an unrepaired tree writes both distinct solids.
    let mut borrowed = FxHashMap::default();
    let map = flatten_with_faces(world, format, game, &mut |id, brush| {
        if let std::collections::hash_map::Entry::Vacant(slot) = borrowed.entry(id.0) {
            slot.insert(brush.faces());
            Vec::new()
        } else {
            brush.faces().to_vec()
        }
    });
    fn written_faces<'a>(
        brush: &'a crate::io::map_reader::Brush,
        borrowed: &FxHashMap<u64, &'a [crate::brush_face::BrushFace]>,
    ) -> &'a [crate::brush_face::BrushFace] {
        if brush.faces.is_empty() {
            borrowed[&brush.id.expect("flattened brushes carry the node ID")]
        } else {
            &brush.faces
        }
    }
    for entity in &map.entities {
        for face in entity
            .brushes
            .iter()
            .flat_map(|b| written_faces(b, &borrowed))
        {
            visit(Written::Face(face));
        }
        for patch in &entity.patches {
            visit(Written::Patch(patch));
        }
    }
    crate::io::map_writer::write_map_with_faces(&map, prefix, |b| written_faces(b, &borrowed))
}

fn flatten_with_faces<'a>(
    world: &'a World,
    format: MapFormat,
    game: Option<String>,
    faces: &mut impl FnMut(NodeId, &'a Brush) -> Vec<crate::brush_face::BrushFace>,
) -> MapFile {
    let mut entities = Vec::new();
    // Existing levels normally have IDs on every layer and group. Collect
    // reservations only if a missing one actually needs to be generated.
    let reserved = std::cell::LazyCell::new(|| {
        world
            .layers
            .iter()
            .filter_map(|layer| layer.id.as_deref())
            .chain(
                groups_with_ids(world)
                    .into_iter()
                    .map(|(_, group)| group.id.as_str()),
            )
            .collect::<rustc_hash::FxHashSet<_>>()
    });
    let mut counter = 1_000_000u64;
    let mut fresh_id = || loop {
        counter += 1;
        let id = counter.to_string();
        if !reserved.contains(id.as_str()) {
            break id;
        }
    };

    // The worldspawn comes first and holds the default layer's contents directly.
    let default_layer = world.layers.first();
    let mut worldspawn = Entity {
        properties: world.properties.clone(),
        ..Entity::default()
    };
    if worldspawn.property(keys::CLASSNAME).is_none() {
        worldspawn
            .properties
            .insert(0, (keys::CLASSNAME.into(), values::WORLDSPAWN.into()));
    }
    if let Some(layer) = default_layer {
        set_layer_properties(&mut worldspawn.properties, layer);
        collect_children(
            &layer.children,
            None,
            &mut worldspawn,
            &mut entities,
            &mut fresh_id,
            faces,
        );
    }
    entities.insert(0, worldspawn);

    // Every other layer becomes an entity of its own.
    for layer in world.layers.iter().skip(1) {
        let id = layer
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(&mut fresh_id);

        let mut entity = Entity {
            properties: vec![
                (keys::CLASSNAME.into(), values::GROUP_CLASSNAME.into()),
                (keys::TB_TYPE.into(), values::TYPE_LAYER.into()),
                (keys::TB_NAME.into(), layer.name.as_str().into()),
                (keys::TB_ID.into(), id.as_str().into()),
                (
                    keys::TB_LAYER_SORT_INDEX.into(),
                    layer.sort_index.to_string().into(),
                ),
            ],
            ..Entity::default()
        };
        set_layer_properties(&mut entity.properties, layer);

        collect_children(
            &layer.children,
            Some(Parent::Layer(&id)),
            &mut entity,
            &mut entities,
            &mut fresh_id,
            faces,
        );
        entities.push(entity);
    }

    MapFile {
        format,
        game,
        entities,
        // Flattening the tree is what a save writes, so what comes out carries this
        // editor's own version whatever the file it was read from said.
        notes_version: Some(crate::map_format::NOTES_VERSION),
        warnings: Vec::new(),
    }
}

/// The world with its groups dissolved and every layer's contents in the default layer.
///
/// For a compiler that does not read the `func_group` entities [`flatten_tree`] writes
/// groups and layers as: Neverball 1.6's `mapc` compiles their brushes into no body at
/// all. Flattened, a grouped brush is a worldspawn brush and a grouped entity a plain
/// entity, with its own brushes still its own. The map being edited keeps its structure;
/// this is for the copy handed to the compiler.
pub fn merge_groups_and_layers(world: &World) -> World {
    fn dissolve(nodes: &[Node], out: &mut Vec<Node>) {
        for node in nodes {
            match &node.kind {
                NodeKind::Group(group) => dissolve(&group.children, out),
                NodeKind::Layer(layer) => dissolve(&layer.children, out),
                _ => out.push(node.clone()),
            }
        }
    }

    let mut children = Vec::new();
    for layer in &world.layers {
        dissolve(&layer.children, &mut children);
    }
    let layers = match world.layers.first() {
        Some(default) => vec![Layer {
            id: default.id.clone(),
            name: default.name.clone(),
            sort_index: default.sort_index,
            hidden: default.hidden,
            locked: default.locked,
            omit_from_export: default.omit_from_export,
            color: default.color.clone(),
            children,
        }],
        None => Vec::new(),
    };
    World {
        properties: world.properties.clone(),
        layers,
    }
}

/// Writes out the properties a layer carries beyond its name and id.
///
/// The default layer is the worldspawn, so these go on that entity rather than one of its
/// own; either way they are the same properties.
fn set_layer_properties(properties: &mut Vec<(PropertyText, PropertyText)>, layer: &Layer) {
    for (key, set) in [
        (keys::TB_LAYER_HIDDEN, layer.hidden),
        (keys::TB_LAYER_LOCKED, layer.locked),
        (keys::TB_LAYER_OMIT_FROM_EXPORT, layer.omit_from_export),
    ] {
        if set {
            properties.push((key.into(), values::TRUE.into()));
        }
    }
    if let Some(color) = &layer.color {
        properties.push((keys::TB_LAYER_COLOR.into(), color.as_str().into()));
    }
}

/// Writes the children of a layer or group out.
///
/// Brushes go into `owner`, since a `.map` entity holds its brushes directly. Everything
/// else becomes an entity of its own, naming `parent` as where it belongs.
fn collect_children<'a>(
    nodes: &'a [Node],
    parent: Option<Parent<'_>>,
    owner: &mut Entity,
    entities: &mut Vec<Entity>,
    fresh_id: &mut impl FnMut() -> String,
    faces: &mut impl FnMut(NodeId, &'a Brush) -> Vec<crate::brush_face::BrushFace>,
) {
    for node in nodes {
        match &node.kind {
            // The node's own id goes out with it, so the brush that comes back is the
            // same brush: a merge can then tell an edit from a removal and an addition,
            // and a live session can name a node the other editor also holds.
            NodeKind::Brush(brush) => owner.brushes.push(RawBrush {
                faces: faces(node.id, brush),
                id: Some(node.id.0),
                line: 0,
            }),
            // A patch goes back out exactly as it came in: nothing here edits one, and
            // rewriting it from something derived would only lose precision.
            NodeKind::Patch(patch) => owner.patches.push(Patch {
                id: Some(node.id.0),
                ..patch.clone()
            }),
            NodeKind::Entity(entity) => {
                let mut written = Entity {
                    properties: entity.properties.clone(),
                    // As for a brush: the node's own identity goes out with it.
                    id: Some(node.id.0),
                    ..Entity::default()
                };
                set_parent(&mut written, parent);
                collect_children(
                    &entity.children,
                    parent,
                    &mut written,
                    entities,
                    fresh_id,
                    faces,
                );
                entities.push(written);
            }
            NodeKind::Group(group) => {
                let id = if group.id.is_empty() {
                    fresh_id()
                } else {
                    group.id.clone()
                };

                let mut written = Entity {
                    properties: vec![
                        (keys::CLASSNAME.into(), values::GROUP_CLASSNAME.into()),
                        (keys::TB_TYPE.into(), values::TYPE_GROUP.into()),
                        (keys::TB_NAME.into(), group.name.as_str().into()),
                        (keys::TB_ID.into(), id.as_str().into()),
                    ],
                    ..Entity::default()
                };
                if let Some(linked) = &group.linked_group_id {
                    written
                        .properties
                        .push((keys::TB_LINKED_GROUP_ID.into(), linked.as_str().into()));
                }
                if let Some(transformation) = &group.transformation {
                    written.properties.push((
                        keys::TB_GROUP_TRANSFORMATION.into(),
                        transformation.as_str().into(),
                    ));
                }
                set_parent(&mut written, parent);

                collect_children(
                    &group.children,
                    Some(Parent::Group(&id)),
                    &mut written,
                    entities,
                    fresh_id,
                    faces,
                );
                entities.push(written);
            }
            // A layer inside a layer is not something the format can express, and
            // `build_tree` never produces one.
            NodeKind::Layer(layer) => {
                collect_children(&layer.children, parent, owner, entities, fresh_id, faces)
            }
        }
    }
}

/// Which node a child names as the one it belongs to.
///
/// The two are written under different keys: `_tb_layer` for a layer and `_tb_group` for
/// a group. A node inside a group that is itself inside a layer names only the group,
/// since that is its immediate parent.
#[derive(Clone, Copy)]
enum Parent<'a> {
    /// The node is directly in a layer.
    Layer(&'a str),
    /// The node is in a group.
    Group(&'a str),
}

/// Records which layer or group an entity belongs to.
///
/// A node in the default layer names nothing, since the worldspawn is that layer.
fn set_parent(entity: &mut Entity, parent: Option<Parent<'_>>) {
    let (key, id) = match parent {
        Some(Parent::Layer(id)) => (keys::TB_LAYER, id),
        Some(Parent::Group(id)) => (keys::TB_GROUP, id),
        None => return,
    };
    entity.properties.push((key.into(), id.to_string().into()));
}

/// Walks the tree and replaces every brush with the result of the given function.
///
/// A brush the function declines to replace is left as it is, so an edit that cannot be
/// applied to one brush still applies to the rest.
pub fn map_brushes<F>(world: &mut World, mut f: F)
where
    F: FnMut(&Brush) -> Option<Brush>,
{
    for layer in &mut world.layers {
        map_brushes_in(&mut layer.children, &mut f);
    }
}

fn map_brushes_in<F>(nodes: &mut [Node], f: &mut F)
where
    F: FnMut(&Brush) -> Option<Brush>,
{
    for node in nodes {
        match &mut node.kind {
            NodeKind::Brush(brush) => {
                if let Some(replacement) = f(brush) {
                    *brush = replacement;
                }
            }
            NodeKind::Group(group) => map_brushes_in(&mut group.children, f),
            NodeKind::Entity(entity) => map_brushes_in(&mut entity.children, f),
            NodeKind::Layer(layer) => map_brushes_in(&mut layer.children, f),
            NodeKind::Patch(_) => {}
        }
    }
}

/// Walks the tree and returns every brush in it.
pub fn brushes(world: &World) -> Vec<&Brush> {
    let mut result = Vec::new();
    visit_brushes(world, |_, brush, _| result.push(brush));
    result
}

/// Visits brushes in drawing order without allocating a list of the world's nodes.
pub fn visit_brushes<'a>(world: &'a World, mut visit: impl FnMut(NodeId, &'a Brush, usize)) {
    fn walk<'a>(nodes: &'a [Node], layer: usize, visit: &mut impl FnMut(NodeId, &'a Brush, usize)) {
        for node in nodes {
            match &node.kind {
                NodeKind::Brush(brush) => visit(node.id, brush, layer),
                NodeKind::Group(group) => walk(&group.children, layer, visit),
                NodeKind::Entity(entity) => walk(&entity.children, layer, visit),
                NodeKind::Layer(nested) => walk(&nested.children, layer, visit),
                NodeKind::Patch(_) => {}
            }
        }
    }
    for (index, layer) in world.layers.iter().enumerate() {
        walk(&layer.children, index, &mut visit);
    }
}

/// The first answer `look` gives for a brush, asked in the order of [`visit_brushes`];
/// the brushes after it are not visited.
pub fn find_in_brushes<'a, T>(
    world: &'a World,
    mut look: impl FnMut(NodeId, &'a Brush) -> Option<T>,
) -> Option<T> {
    fn walk<'a, T>(
        nodes: &'a [Node],
        look: &mut impl FnMut(NodeId, &'a Brush) -> Option<T>,
    ) -> Option<T> {
        nodes.iter().find_map(|node| match &node.kind {
            NodeKind::Brush(brush) => look(node.id, brush),
            NodeKind::Group(group) => walk(&group.children, look),
            NodeKind::Entity(entity) => walk(&entity.children, look),
            NodeKind::Layer(nested) => walk(&nested.children, look),
            NodeKind::Patch(_) => None,
        })
    }
    world
        .layers
        .iter()
        .find_map(|layer| walk(&layer.children, &mut look))
}

/// [`visit_brushes`] for changing them.
pub fn visit_brushes_mut<'a>(world: &'a mut World, mut visit: impl FnMut(NodeId, &'a mut Brush)) {
    fn walk<'a>(nodes: &'a mut [Node], visit: &mut impl FnMut(NodeId, &'a mut Brush)) {
        for node in nodes {
            match &mut node.kind {
                NodeKind::Brush(brush) => visit(node.id, brush),
                NodeKind::Group(group) => walk(&mut group.children, visit),
                NodeKind::Entity(entity) => walk(&mut entity.children, visit),
                NodeKind::Layer(nested) => walk(&mut nested.children, visit),
                NodeKind::Patch(_) => {}
            }
        }
    }
    for layer in &mut world.layers {
        walk(&mut layer.children, &mut visit);
    }
}

/// [`visit_patches`] for changing them, without their layers.
pub fn visit_patches_mut(world: &mut World, mut visit: impl FnMut(NodeId, &mut Patch)) {
    fn walk(nodes: &mut [Node], visit: &mut impl FnMut(NodeId, &mut Patch)) {
        for node in nodes {
            match &mut node.kind {
                NodeKind::Patch(patch) => visit(node.id, patch),
                NodeKind::Group(group) => walk(&mut group.children, visit),
                NodeKind::Entity(entity) => walk(&mut entity.children, visit),
                NodeKind::Layer(nested) => walk(&mut nested.children, visit),
                NodeKind::Brush(_) => {}
            }
        }
    }
    for layer in &mut world.layers {
        walk(&mut layer.children, &mut visit);
    }
}

/// [`visit_entities`] for changing them, without their layers.
pub fn visit_entities_mut(world: &mut World, mut visit: impl FnMut(NodeId, &mut EntityNode)) {
    fn walk(nodes: &mut [Node], visit: &mut impl FnMut(NodeId, &mut EntityNode)) {
        for node in nodes {
            match &mut node.kind {
                NodeKind::Entity(entity) => {
                    visit(node.id, entity);
                    walk(&mut entity.children, visit);
                }
                NodeKind::Group(group) => walk(&mut group.children, visit),
                NodeKind::Layer(nested) => walk(&mut nested.children, visit),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }
    for layer in &mut world.layers {
        walk(&mut layer.children, &mut visit);
    }
}

/// Removes the nodes with the given ids from anywhere in the given list, including
/// inside groups and entities.
pub fn remove_nodes(nodes: &mut Vec<Node>, ids: &[NodeId]) {
    // A handful of ids is quicker to scan than to hash; a big deletion (thousands of
    // brushes out of tens of thousands) was a scan of the list per node in the tree.
    if ids.len() <= 16 {
        remove_where(nodes, &|id| ids.contains(&id));
    } else {
        let set: rustc_hash::FxHashSet<NodeId> = ids.iter().copied().collect();
        remove_where(nodes, &|id| set.contains(&id));
    }
}

/// [`remove_nodes`] over every layer of the world, hashing the ids once rather than once
/// per layer.
pub fn remove_nodes_from_world(world: &mut World, ids: &[NodeId]) {
    if ids.len() <= 16 {
        for layer in &mut world.layers {
            remove_where(&mut layer.children, &|id| ids.contains(&id));
        }
    } else {
        let set: rustc_hash::FxHashSet<NodeId> = ids.iter().copied().collect();
        for layer in &mut world.layers {
            remove_where(&mut layer.children, &|id| set.contains(&id));
        }
    }
}

fn remove_where(nodes: &mut Vec<Node>, doomed: &dyn Fn(NodeId) -> bool) {
    nodes.retain(|node| !doomed(node.id));
    for node in nodes {
        match &mut node.kind {
            NodeKind::Group(group) => remove_where(&mut group.children, doomed),
            NodeKind::Entity(entity) => remove_where(&mut entity.children, doomed),
            NodeKind::Layer(layer) => remove_where(&mut layer.children, doomed),
            NodeKind::Brush(_) | NodeKind::Patch(_) => {}
        }
    }
}

/// The id of every node in the world, for asking "is this still there?" of many ids at
/// once rather than walking the tree for each.
pub fn all_node_ids(world: &World) -> rustc_hash::FxHashSet<NodeId> {
    fn collect(nodes: &[Node], out: &mut rustc_hash::FxHashSet<NodeId>) {
        for node in nodes {
            out.insert(node.id);
            match &node.kind {
                NodeKind::Group(group) => collect(&group.children, out),
                NodeKind::Entity(entity) => collect(&entity.children, out),
                NodeKind::Layer(layer) => collect(&layer.children, out),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }
    let mut out = rustc_hash::FxHashSet::default();
    for layer in &world.layers {
        collect(&layer.children, &mut out);
    }
    out
}

/// Walks the tree and returns every brush in it, with the id of the node holding it.
pub fn brushes_with_ids(world: &World) -> Vec<(NodeId, &Brush)> {
    let mut result = Vec::new();
    visit_brushes(world, |id, brush, _| result.push((id, brush)));
    result
}

/// Every brush in the world, with its id and which layer it is on.
///
/// The layer is what says whether a brush is drawn, picked or editable, and finding it
/// afterwards would mean walking the tree again for each brush.
pub fn brushes_by_layer(world: &World) -> Vec<(NodeId, &Brush, usize)> {
    let mut result = Vec::new();
    visit_brushes(world, |id, brush, layer| result.push((id, brush, layer)));
    result
}

/// Every patch in the world, with its id and which layer it is on.
pub fn patches_by_layer(world: &World) -> Vec<(NodeId, &Patch, usize)> {
    let mut result = Vec::new();
    visit_patches(world, |id, patch, layer| result.push((id, patch, layer)));
    result
}

/// Visits patches in drawing order without allocating per-layer buffers.
pub fn visit_patches<'a>(world: &'a World, mut visit: impl FnMut(NodeId, &'a Patch, usize)) {
    fn walk<'a>(nodes: &'a [Node], layer: usize, visit: &mut impl FnMut(NodeId, &'a Patch, usize)) {
        for node in nodes {
            match &node.kind {
                NodeKind::Patch(patch) => visit(node.id, patch, layer),
                NodeKind::Group(group) => walk(&group.children, layer, visit),
                NodeKind::Entity(entity) => walk(&entity.children, layer, visit),
                NodeKind::Layer(nested) => walk(&nested.children, layer, visit),
                NodeKind::Brush(_) => {}
            }
        }
    }
    for (index, layer) in world.layers.iter().enumerate() {
        walk(&layer.children, index, &mut visit);
    }
}

/// Every point entity in the world, with its id and which layer it is on.
pub fn point_entities_by_layer(world: &World) -> Vec<(NodeId, &EntityNode, usize)> {
    let mut result = Vec::new();
    visit_point_entities(world, |id, entity, layer| result.push((id, entity, layer)));
    result
}

/// Every entity in the world, with its id.
///
/// Point entities and brush entities alike: a validator cares about both, and which one a
/// class is meant to be is one of the things being checked.
pub fn entities_with_ids(world: &World) -> Vec<(NodeId, &EntityNode)> {
    let mut result = Vec::new();
    visit_entities(world, |id, entity, _| result.push((id, entity)));
    result
}

/// Which layer the node with the given id is on.
pub fn layer_of(world: &World, id: NodeId) -> Option<usize> {
    find_node_with_layer(world, id).map(|(_, layer)| layer)
}

/// The outermost group containing the given node, if it is in one.
///
/// Outermost rather than innermost: clicking a brush in a group nested in another group
/// takes the whole of the outer one, and opening a group is what reaches inside it.
pub fn outermost_group_of(world: &World, id: NodeId, open: Option<NodeId>) -> Option<NodeId> {
    fn walk(
        nodes: &[Node],
        id: NodeId,
        open: Option<NodeId>,
        outermost: Option<NodeId>,
    ) -> Option<Option<NodeId>> {
        for node in nodes {
            if node.id == id {
                return Some(outermost);
            }
            let found = match &node.kind {
                NodeKind::Group(group) => {
                    // An open group is transparent: what is in it is reached directly.
                    let outermost = if outermost.is_none() && Some(node.id) != open {
                        Some(node.id)
                    } else {
                        outermost
                    };
                    walk(&group.children, id, open, outermost)
                }
                NodeKind::Entity(entity) => walk(&entity.children, id, open, outermost),
                NodeKind::Layer(layer) => walk(&layer.children, id, open, outermost),
                NodeKind::Brush(_) | NodeKind::Patch(_) => None,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    for layer in &world.layers {
        if let Some(found) = walk(&layer.children, id, open, None) {
            return found;
        }
    }
    None
}

/// The ids of every direct child of the container the given node sits in — its layer,
/// its group or its brush entity — the node itself included.
///
/// This is what `selectSiblingNodes` reaches for through `node->parent()->children()`.
/// An id that is not in the tree returns nothing.
pub fn siblings_of(world: &World, id: NodeId) -> Vec<NodeId> {
    fn search(nodes: &[Node], id: NodeId) -> Option<Vec<NodeId>> {
        if nodes.iter().any(|node| node.id == id) {
            return Some(nodes.iter().map(|node| node.id).collect());
        }
        for node in nodes {
            let children = match &node.kind {
                NodeKind::Group(group) => &group.children,
                NodeKind::Entity(entity) => &entity.children,
                NodeKind::Layer(layer) => &layer.children,
                NodeKind::Brush(_) | NodeKind::Patch(_) => continue,
            };
            if let Some(found) = search(children, id) {
                return Some(found);
            }
        }
        None
    }

    for layer in &world.layers {
        if let Some(found) = search(&layer.children, id) {
            return found;
        }
    }
    Vec::new()
}

/// Every brush, patch and entity among `nodes` and inside them, however deeply.
pub fn contents_in(nodes: &[Node]) -> Vec<NodeId> {
    let mut out = Vec::new();
    visit_contents(nodes, &mut |id| out.push(id));
    out
}

/// [`contents_in`], one at a time.
pub fn visit_contents(nodes: &[Node], visit: &mut impl FnMut(NodeId)) {
    for node in nodes {
        match &node.kind {
            NodeKind::Brush(_) => visit(node.id),
            NodeKind::Entity(entity) => {
                visit(node.id);
                visit_contents(&entity.children, visit);
            }
            NodeKind::Group(group) => visit_contents(&group.children, visit),
            NodeKind::Layer(layer) => visit_contents(&layer.children, visit),
            // A patch is content as much as a brush is. It was left out here once,
            // which made a group holding only patches report itself empty -- so it
            // had no outline, could not be selected by a click, and refused to be
            // linked-duplicated.
            NodeKind::Patch(_) => visit(node.id),
        }
    }
}

/// Every brush, patch and entity inside the given node, however deeply. This looks for the
/// node in the whole map: with the node at hand, [`contents_in`] its children is enough.
pub fn contents_of(world: &World, id: NodeId) -> Vec<NodeId> {
    fn find(nodes: &[Node], id: NodeId) -> Option<&Node> {
        for node in nodes {
            if node.id == id {
                return Some(node);
            }
            let inside = match &node.kind {
                NodeKind::Group(group) => find(&group.children, id),
                NodeKind::Entity(entity) => find(&entity.children, id),
                NodeKind::Layer(layer) => find(&layer.children, id),
                NodeKind::Brush(_) | NodeKind::Patch(_) => None,
            };
            if inside.is_some() {
                return inside;
            }
        }
        None
    }

    world
        .layers
        .iter()
        .find_map(|layer| find(&layer.children, id))
        .map_or_else(Vec::new, |node| contents_in(std::slice::from_ref(node)))
}

/// Every group in the world with its id and how many objects it holds however deeply
/// (what [`contents_of`] would return for it), in [`groups_with_ids`] order: one walk of
/// the tree rather than one per group.
pub fn groups_with_content_counts(world: &World) -> Vec<(NodeId, &Group, usize)> {
    fn collect<'a>(nodes: &'a [Node], out: &mut Vec<(NodeId, &'a Group, usize)>) -> usize {
        let mut count = 0;
        for node in nodes {
            match &node.kind {
                NodeKind::Group(group) => {
                    let at = out.len();
                    out.push((node.id, group, 0));
                    let inside = collect(&group.children, out);
                    out[at].2 = inside;
                    count += inside;
                }
                NodeKind::Entity(entity) => count += 1 + collect(&entity.children, out),
                NodeKind::Layer(layer) => count += collect(&layer.children, out),
                NodeKind::Brush(_) | NodeKind::Patch(_) => count += 1,
            }
        }
        count
    }

    let mut out = Vec::new();
    for layer in &world.layers {
        collect(&layer.children, &mut out);
    }
    out
}

/// One group as [`groups_with_contents`] finds it.
pub struct GroupEntry<'a> {
    /// The group's node id.
    pub id: NodeId,
    /// The group's node, children and all.
    pub node: &'a Node,
    /// The group itself.
    pub group: &'a Group,
    /// The index of the layer it is on.
    pub layer: usize,
    /// What [`contents_of`] returns for it.
    pub contents: Vec<NodeId>,
}

/// Every group in [`groups_with_ids`] order with its node, its layer and its contents,
/// in one walk of the tree: what the group commands used to find with a `find_node`,
/// a `layer_of` and a `contents_of` per group, which made them quadratic in the number
/// of groups.
pub fn groups_with_contents(world: &World) -> Vec<GroupEntry<'_>> {
    fn collect<'a>(
        nodes: &'a [Node],
        layer: usize,
        open: &mut Vec<usize>,
        out: &mut Vec<GroupEntry<'a>>,
    ) {
        for node in nodes {
            match &node.kind {
                NodeKind::Group(group) => {
                    open.push(out.len());
                    out.push(GroupEntry {
                        id: node.id,
                        node,
                        group,
                        layer,
                        contents: Vec::new(),
                    });
                    collect(&group.children, layer, open, out);
                    open.pop();
                }
                NodeKind::Entity(entity) => {
                    for &at in open.iter() {
                        out[at].contents.push(node.id);
                    }
                    collect(&entity.children, layer, open, out);
                }
                NodeKind::Layer(inner) => collect(&inner.children, layer, open, out),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {
                    for &at in open.iter() {
                        out[at].contents.push(node.id);
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut open = Vec::new();
    for (index, layer) in world.layers.iter().enumerate() {
        collect(&layer.children, index, &mut open, &mut out);
    }
    out
}

/// What [`outermost_groups`] finds.
#[derive(Default)]
pub struct OutermostGroups {
    group_of: rustc_hash::FxHashMap<NodeId, NodeId>,
    /// The contents of the groups, one after another.
    contents: Vec<NodeId>,
    /// Where the contents of each group are.
    ranges: rustc_hash::FxHashMap<NodeId, std::ops::Range<usize>>,
}

impl OutermostGroups {
    /// The outermost closed group the node is in: [`outermost_group_of`].
    pub fn group_of(&self, id: NodeId) -> Option<NodeId> {
        self.group_of.get(&id).copied()
    }

    /// What such a group holds: [`contents_of`].
    pub fn contents(&self, group: NodeId) -> &[NodeId] {
        self.ranges
            .get(&group)
            .map_or(&[], |range| &self.contents[range.clone()])
    }
}

/// For every object inside a closed group, the outermost closed group it is in, and for
/// each of those groups its contents, in one walk of the tree, for selecting many objects
/// at once. `open` is transparent, as in [`outermost_group_of`].
pub fn outermost_groups(world: &World, open: Option<NodeId>) -> OutermostGroups {
    fn walk(
        nodes: &[Node],
        open: Option<NodeId>,
        outermost: Option<NodeId>,
        out: &mut OutermostGroups,
    ) {
        for node in nodes {
            if let (Some(group), false) = (outermost, matches!(node.kind, NodeKind::Layer(_))) {
                out.group_of.insert(node.id, group);
            }
            match &node.kind {
                NodeKind::Group(group) if outermost.is_none() && Some(node.id) != open => {
                    let start = out.contents.len();
                    walk(&group.children, open, Some(node.id), out);
                    out.ranges.insert(node.id, start..out.contents.len());
                }
                NodeKind::Group(group) => walk(&group.children, open, outermost, out),
                NodeKind::Layer(layer) => walk(&layer.children, open, outermost, out),
                NodeKind::Entity(entity) => {
                    if outermost.is_some() {
                        out.contents.push(node.id);
                    }
                    walk(&entity.children, open, outermost, out);
                }
                NodeKind::Brush(_) | NodeKind::Patch(_) => {
                    if outermost.is_some() {
                        out.contents.push(node.id);
                    }
                }
            }
        }
    }

    let mut out = OutermostGroups::default();
    for layer in &world.layers {
        walk(&layer.children, open, None, &mut out);
    }
    out
}

/// Every group in the world, with its id.
pub fn groups_with_ids(world: &World) -> Vec<(NodeId, &Group)> {
    fn collect<'a>(nodes: &'a [Node], out: &mut Vec<(NodeId, &'a Group)>) {
        for node in nodes {
            match &node.kind {
                NodeKind::Group(group) => {
                    out.push((node.id, group));
                    collect(&group.children, out);
                }
                NodeKind::Entity(entity) => collect(&entity.children, out),
                NodeKind::Layer(layer) => collect(&layer.children, out),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }

    let mut out = Vec::new();
    for layer in &world.layers {
        collect(&layer.children, &mut out);
    }
    out
}

/// Puts the nodes with the given ids into a new group on the given layer.
///
/// `groupSelectedNodes`. Returns the group's id, or nothing if none of the ids were
/// found. The nodes keep their own identities; only where they hang from changes.
pub fn make_group(
    world: &mut World,
    ids: &[NodeId],
    name: impl Into<String>,
    id: String,
    layer: usize,
) -> Option<NodeId> {
    if layer >= world.layers.len() {
        return None;
    }

    let taken = take_nodes(world, ids, None);
    if taken.is_empty() {
        return None;
    }

    let group = Node::new(NodeKind::Group(Group {
        id,
        name: name.into(),
        linked_group_id: None,
        transformation: None,
        children: taken,
    }));
    let group_id = group.id;
    world.layers[layer].children.push(group);
    Some(group_id)
}

/// Puts the given brushes under a new entity of the given class.
///
/// `createBrushEntity`: a door, a platform or a trigger is brushes with a classname on
/// them, so making one is moving those brushes under an entity node. Returns the entity's
/// id, or nothing if none of the ids were found.
pub fn make_brush_entity(
    world: &mut World,
    ids: &[NodeId],
    classname: &str,
    layer: usize,
) -> Option<NodeId> {
    if layer >= world.layers.len() {
        return None;
    }

    let taken = take_nodes(world, ids, None);
    if taken.is_empty() {
        return None;
    }

    let entity = Node::new(NodeKind::Entity(EntityNode {
        properties: vec![(
            crate::entity_properties::keys::CLASSNAME.into(),
            classname.into(),
        )],
        children: taken,
    }));
    let entity_id = entity.id;
    world.layers[layer].children.push(entity);
    Some(entity_id)
}

/// Takes the given group apart, leaving its contents where it was.
///
/// `ungroupSelectedNodes`. Returns the ids of what came out of it.
pub fn dissolve_group(world: &mut World, group_id: NodeId) -> Vec<NodeId> {
    /// Takes the group apart wherever it is, leaving its contents in its place.
    fn dissolve(nodes: &mut Vec<Node>, group_id: NodeId) -> Option<Vec<NodeId>> {
        if let Some(index) = nodes.iter().position(|node| node.id == group_id) {
            let NodeKind::Group(group) = &mut nodes[index].kind else {
                // That id is not a group, so there is nothing to take apart.
                return None;
            };
            let children = std::mem::take(&mut group.children);
            let ids = children.iter().map(|node| node.id).collect();
            nodes.splice(index..=index, children);
            return Some(ids);
        }

        for node in nodes.iter_mut() {
            let inside = match &mut node.kind {
                NodeKind::Group(group) => dissolve(&mut group.children, group_id),
                NodeKind::Entity(entity) => dissolve(&mut entity.children, group_id),
                NodeKind::Layer(layer) => dissolve(&mut layer.children, group_id),
                NodeKind::Brush(_) | NodeKind::Patch(_) => None,
            };
            if inside.is_some() {
                return inside;
            }
        }
        None
    }

    for layer in &mut world.layers {
        if let Some(ids) = dissolve(&mut layer.children, group_id) {
            return ids;
        }
    }
    Vec::new()
}

/// Moves the nodes with the given ids onto the given layer.
///
/// Returns how many moved. A node already on that layer is left where it is, so its place
/// in the layer's order is not disturbed.
pub fn move_to_layer(world: &mut World, ids: &[NodeId], layer: usize) -> usize {
    if layer >= world.layers.len() {
        return 0;
    }

    let moved = take_nodes(world, ids, Some(layer));
    let count = moved.len();
    world.layers[layer].children.extend(moved);
    count
}

/// Compact each sibling list once and collect selected subtrees in the same
/// depth-first order as the walk. Never descend into an already selected node.
fn take_nodes(world: &mut World, ids: &[NodeId], skip_layer: Option<usize>) -> Vec<Node> {
    fn walk(nodes: &mut Vec<Node>, wanted: &impl Fn(NodeId) -> bool, out: &mut Vec<Node>) {
        *nodes = std::mem::take(nodes)
            .into_iter()
            .filter_map(|mut node| {
                if wanted(node.id) {
                    out.push(node);
                    return None;
                }
                match &mut node.kind {
                    NodeKind::Group(group) => walk(&mut group.children, wanted, out),
                    NodeKind::Entity(entity) => walk(&mut entity.children, wanted, out),
                    NodeKind::Layer(layer) => walk(&mut layer.children, wanted, out),
                    NodeKind::Brush(_) | NodeKind::Patch(_) => {}
                }
                Some(node)
            })
            .collect();
    }
    if ids.is_empty() {
        return Vec::new();
    }
    let set = (ids.len() > 16).then(|| ids.iter().copied().collect::<rustc_hash::FxHashSet<_>>());
    let wanted = |id| {
        set.as_ref()
            .map_or_else(|| ids.contains(&id), |set| set.contains(&id))
    };
    let mut out = Vec::new();
    for (index, layer) in world.layers.iter_mut().enumerate() {
        if Some(index) != skip_layer {
            walk(&mut layer.children, &wanted, &mut out);
        }
    }
    out
}

/// [`replace_node`] for each of `replacements` in turn, in one walk of the tree rather
/// than one per node: an edit of a few hundred brushes in a map of fifty thousand was a
/// few hundred full walks. Returns how many were found.
///
/// The result is the one the calls in turn would give: where a node and one inside it
/// are both replaced, the later of the two in the list wins for the inner one.
pub fn replace_nodes(world: &mut World, replacements: &[Node]) -> usize {
    match replacements {
        [] => return 0,
        [only] => return usize::from(replace_node(world, only.clone())),
        _ => {}
    }
    // The last of each id, as replacing in turn leaves it.
    let wanted: rustc_hash::FxHashMap<NodeId, usize> = replacements
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id, index))
        .collect();

    fn walk(
        nodes: &mut [Node],
        replacements: &[Node],
        wanted: &rustc_hash::FxHashMap<NodeId, usize>,
        floor: Option<usize>,
        found: &mut usize,
    ) {
        for node in nodes.iter_mut() {
            let mut floor = floor;
            if let Some(&index) = wanted.get(&node.id) {
                // A replacement listed before its replaced ancestor was overwritten by it.
                if floor.is_none_or(|ancestor| index > ancestor) {
                    *node = replacements[index].clone();
                    *found += 1;
                    floor = Some(index);
                }
            }
            match &mut node.kind {
                NodeKind::Group(group) => {
                    walk(&mut group.children, replacements, wanted, floor, found)
                }
                NodeKind::Entity(entity) => {
                    walk(&mut entity.children, replacements, wanted, floor, found)
                }
                NodeKind::Layer(layer) => {
                    walk(&mut layer.children, replacements, wanted, floor, found)
                }
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }

    let mut found = 0;
    for layer in &mut world.layers {
        walk(&mut layer.children, replacements, &wanted, None, &mut found);
    }
    found
}

/// [`replace_nodes`], swapping the replacements into the tree rather than copying them:
/// what a drag applies on every pointer move. The nodes that were in the tree are left in
/// their places in `replacements`.
pub fn swap_nodes(world: &mut World, replacements: &mut [Node]) -> usize {
    let wanted: rustc_hash::FxHashMap<NodeId, usize> = replacements
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id, index))
        .collect();

    fn walk(
        nodes: &mut [Node],
        replacements: &mut [Node],
        wanted: &rustc_hash::FxHashMap<NodeId, usize>,
        floor: Option<usize>,
        found: &mut usize,
    ) {
        for node in nodes.iter_mut() {
            let mut floor = floor;
            if let Some(&index) = wanted.get(&node.id) {
                if floor.is_none_or(|ancestor| index > ancestor) {
                    std::mem::swap(node, &mut replacements[index]);
                    *found += 1;
                    floor = Some(index);
                }
            }
            match &mut node.kind {
                NodeKind::Group(group) => {
                    walk(&mut group.children, replacements, wanted, floor, found);
                }
                NodeKind::Entity(entity) => {
                    walk(&mut entity.children, replacements, wanted, floor, found);
                }
                NodeKind::Layer(layer) => {
                    walk(&mut layer.children, replacements, wanted, floor, found);
                }
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }

    let mut found = 0;
    for layer in &mut world.layers {
        walk(&mut layer.children, replacements, &wanted, None, &mut found);
    }
    found
}

/// Replaces the node with the given one's id, keeping its place in the tree.
///
/// Returns whether such a node was found. Replacing rather than removing and re-adding is
/// what keeps a node's position in its layer stable across an edit.
pub fn replace_node(world: &mut World, replacement: Node) -> bool {
    fn slot(nodes: &mut [Node], id: NodeId) -> Option<&mut Node> {
        for node in nodes {
            if node.id == id {
                return Some(node);
            }
            let found = match &mut node.kind {
                NodeKind::Group(group) => slot(&mut group.children, id),
                NodeKind::Entity(entity) => slot(&mut entity.children, id),
                NodeKind::Layer(layer) => slot(&mut layer.children, id),
                NodeKind::Brush(_) | NodeKind::Patch(_) => None,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }
    for layer in &mut world.layers {
        if let Some(node) = slot(&mut layer.children, replacement.id) {
            *node = replacement;
            return true;
        }
    }
    false
}

/// Replaces the brush held by the node with the given id.
///
/// Returns whether such a node was found.
pub fn replace_brush(world: &mut World, id: NodeId, brush: Brush) -> bool {
    replace_node(
        world,
        Node {
            id,
            kind: NodeKind::Brush(brush),
        },
    )
}

/// Returns the node with the given id, wherever it is in the tree.
pub fn find_node(world: &World, id: NodeId) -> Option<&Node> {
    find_node_with_layer(world, id).map(|(node, _)| node)
}

/// [`find_node`] for each of `ids`, in one walk of the tree.
pub fn find_nodes(
    world: &World,
    ids: impl IntoIterator<Item = NodeId>,
) -> rustc_hash::FxHashMap<NodeId, &Node> {
    fn search<'a>(
        nodes: &'a [Node],
        wanted: &mut rustc_hash::FxHashSet<NodeId>,
        found: &mut rustc_hash::FxHashMap<NodeId, &'a Node>,
    ) {
        for node in nodes {
            if wanted.is_empty() {
                return;
            }
            if wanted.remove(&node.id) {
                found.insert(node.id, node);
            }
            match &node.kind {
                NodeKind::Group(group) => search(&group.children, wanted, found),
                NodeKind::Entity(entity) => search(&entity.children, wanted, found),
                NodeKind::Layer(layer) => search(&layer.children, wanted, found),
                NodeKind::Brush(_) | NodeKind::Patch(_) => {}
            }
        }
    }

    let mut wanted: rustc_hash::FxHashSet<NodeId> = ids.into_iter().collect();
    let mut found = rustc_hash::FxHashMap::default();
    for layer in &world.layers {
        search(&layer.children, &mut wanted, &mut found);
    }
    found
}

/// Whether one of `ids` is among the nodes or somewhere inside them.
pub fn holds_any(nodes: &[Node], ids: &rustc_hash::FxHashSet<NodeId>) -> bool {
    nodes.iter().any(|node| {
        ids.contains(&node.id)
            || match &node.kind {
                NodeKind::Group(group) => holds_any(&group.children, ids),
                NodeKind::Entity(entity) => holds_any(&entity.children, ids),
                NodeKind::Layer(layer) => holds_any(&layer.children, ids),
                NodeKind::Brush(_) | NodeKind::Patch(_) => false,
            }
    })
}

/// Finds a node and its top-level layer in one traversal, including grouped nodes.
pub fn find_node_with_layer(world: &World, id: NodeId) -> Option<(&Node, usize)> {
    fn search(nodes: &[Node], id: NodeId) -> Option<&Node> {
        for node in nodes {
            if node.id == id {
                return Some(node);
            }
            let found = match &node.kind {
                NodeKind::Group(group) => search(&group.children, id),
                NodeKind::Entity(entity) => search(&entity.children, id),
                NodeKind::Layer(layer) => search(&layer.children, id),
                NodeKind::Brush(_) | NodeKind::Patch(_) => None,
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    world
        .layers
        .iter()
        .enumerate()
        .find_map(|(index, layer)| search(&layer.children, id).map(|node| (node, index)))
}

#[cfg(test)]
mod duplicate_id_tests {
    use super::*;
    #[test]
    fn borrowed_tree_write_matches_owned_for_every_format_and_duplicate_ids() {
        use crate::brush_face::{FaceColor, Rgb};
        use crate::io::map_writer::write_map_with_prefix;
        let bounds = Bbox3d::from_scalars(-4096., 4096.);
        let make = |x, material| {
            crate::shapes::create_cuboid(&bounds, &Bbox3d::from_scalars(x, x + 8.), material)
                .unwrap()
        };
        let plain = make(0., "stone");
        let painted = make(20., "bright metal");
        let mut faces = painted.faces().to_vec();
        for face in &mut faces {
            face.set_paint(Some(FaceColor::solid(Rgb {
                r: 12,
                g: 34,
                b: 56,
            })));
        }
        faces[1].export_hidden = true;
        let painted = painted.with_exact_face_attributes(&faces).unwrap();
        let mut world = build_tree(
            &crate::io::map_reader::read_map("{\n\"classname\" \"worldspawn\"\n}", None).unwrap(),
            &bounds,
        )
        .world;
        let id = NodeId::next();
        world.layers[0].children = vec![
            Node::new(NodeKind::Group(Group {
                id: "77".into(),
                name: "Grüppe".into(),
                linked_group_id: Some("pair".into()),
                transformation: None,
                children: vec![Node::with_id(id, NodeKind::Brush(painted))],
            })),
            Node::with_id(id, NodeKind::Brush(plain)),
            Node::new(NodeKind::Brush(make(40., "wood"))),
        ];
        for format in [
            MapFormat::Standard,
            MapFormat::Valve,
            MapFormat::Quake2Valve,
            MapFormat::Quake2,
            MapFormat::Quake3,
            MapFormat::Hexen2,
        ] {
            let game = Some("test".to_string());
            let expected = write_map_with_prefix(
                &flatten_tree(&world, format, game.clone()),
                "// materials\n".into(),
            );
            let actual = write_tree_with_prefix(&world, format, game, "// materials\n".into());
            assert_eq!(actual, expected, "{format:?}");
        }
    }

    #[test]
    fn repeated_persistent_ids_are_repaired_in_both_load_paths() {
        let bounds = Bbox3d::from_scalars(-4096., 4096.);
        let brush =
            crate::shapes::create_cuboid(&bounds, &Bbox3d::from_scalars(0., 8.), "stone").unwrap();
        let mut world = build_tree(
            &crate::io::map_reader::read_map("{\n\"classname\" \"worldspawn\"\n}", None).unwrap(),
            &bounds,
        )
        .world;
        let id = NodeId::next();
        world.layers[0].children = vec![
            Node::with_id(id, NodeKind::Brush(brush.clone())),
            Node::with_id(id, NodeKind::Brush(brush)),
        ];
        let text = crate::io::map_writer::write_map(&flatten_tree(
            &world,
            crate::map_format::MapFormat::Valve,
            None,
        ));
        let map = crate::io::map_reader::read_map(&text, None).unwrap();
        for tree in [build_tree(&map, &bounds), build_tree_owned(map, &bounds)] {
            assert_eq!(all_node_ids(&tree.world).len(), 2);
            assert_eq!(tree.world.layers[0].children[0].id, id);
            assert!(tree
                .warnings
                .iter()
                .any(|w| matches!(w, TreeWarning::DuplicateNodeId { .. })));
        }
    }
}

#[cfg(test)]
mod group_depth_tests {
    use super::group_depths;

    #[test]
    fn memoized_depths_match_legacy_order_for_every_small_parent_graph() {
        // Covers roots, self-links, cycles and chains entering cycles, without
        // assuming valid input or a particular order in the file.
        for encoded in 0..5usize.pow(4) {
            let mut value = encoded;
            let parents: Vec<_> = (0..4)
                .map(|_| {
                    let digit = value % 5;
                    value /= 5;
                    (digit < 4).then_some(digit)
                })
                .collect();
            let expected: Vec<_> = (0..4)
                .map(|mut index| {
                    let mut depth = 0;
                    while let Some(parent) = parents[index] {
                        depth += 1;
                        if depth > parents.len() {
                            break;
                        }
                        index = parent;
                    }
                    depth
                })
                .collect();
            assert_eq!(group_depths(&parents), expected, "{parents:?}");
        }
    }

    #[test]
    fn long_parent_chains_and_cycles_do_not_require_recursion() {
        let mut parents: Vec<_> = (0..50_000usize).map(|i| i.checked_sub(1)).collect();
        assert_eq!(group_depths(&parents)[49_999], 49_999);
        parents[0] = Some(49_999);
        assert!(group_depths(&parents).iter().all(|&depth| depth == 50_001));
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_vec3, plain_vec3};

    #[test]
    fn a_plain_origin_reads_as_the_standard_parser_reads_it() {
        let mut state = 7u64;
        let mut number = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let (digits, decimals) = (state >> 50, (state >> 40) % 8);
            let value = (state >> 8) % 10u64.pow(digits as u32 % 16);
            let sign = if state & 64 == 0 { "" } else { "-" };
            format!("{sign}{}", value as f64 / 10f64.powi(decimals as i32))
        };
        let mut plain = 0;
        for _ in 0..20_000 {
            let words = [number(), number(), number()];
            let expected = words
                .each_ref()
                .map(|w| w.parse::<f64>().unwrap().to_bits());
            let text = words.join(" ");
            let read = parse_vec3(&text).unwrap();
            assert_eq!(read.v.map(f64::to_bits), expected, "{text}");
            plain += usize::from(plain_vec3(text.as_bytes()).is_some());
        }
        assert!(plain > 10_000, "{plain}");
    }

    #[test]
    fn an_unusual_origin_reads_as_before() {
        let read = |text| parse_vec3(text).map(|v| v.v);
        assert_eq!(read(" 1\t+2  3e1 "), Some([1.0, 2.0, 30.0]));
        assert_eq!(read("1. .5 -0"), Some([1.0, 0.5, -0.0]));
        assert_eq!(read("x 1 2 3"), Some([1.0, 2.0, 3.0]));
        for text in ["", "1 2", "1 2 3 4", "1 2 .", "1 2 -", "1 2 3.4.5"] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
