//! The entity link graph: which entity fires which, as nodes and arrows for the Entity
//! links window and the `entity_graph` MCP tool, and making or breaking a link.
//!
//! The rules are those the views draw links by ([`Document::entity_links`]) and the
//! validator checks: a targeting key (`target`, `killtarget`, and whatever the FGD
//! declares `target_destination`, with or without a trailing number) names an entity's
//! name (`targetname`, or a key the FGD declares `target_source`).

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use geometry_math::vec::Vec3d;
use map_model::node::{self, NodeId};

use super::{entity_touched, fold_contents, Document};

/// An entity in the graph: one that names itself or aims at another.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphNode {
    pub id: NodeId,
    pub classname: String,
    /// What others aim at it by, if it answers to anything.
    pub name: Option<String>,
    /// Where it is in the map: its origin, or the middle of its brushes.
    pub position: Option<Vec3d>,
    pub selected: bool,
}

/// One link: `from` aims at `to` with `key` = `value`.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphEdge {
    pub from: NodeId,
    pub to: NodeId,
    pub key: String,
    pub value: String,
}

/// Every entity that takes part in linking, and every link between them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl EntityGraph {
    /// Each node's column and row for drawing: a node's column is the length of the
    /// longest chain of links leading into it, so arrows run left to right. The last
    /// column is ordered by class and name; each column before it by where the nodes it
    /// aims at sit, so the arrows cross as little as one sweep can manage. Cycles are cut
    /// where they close.
    pub fn layout(&self) -> HashMap<NodeId, (usize, usize)> {
        let n = self.nodes.len();
        let indices: HashMap<_, _> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id, i))
            .collect();
        let mut outgoing = vec![Vec::new(); n];
        for edge in &self.edges {
            if let (Some(&from), Some(&to)) = (indices.get(&edge.from), indices.get(&edge.to)) {
                outgoing[from].push(to);
            }
        }

        // Iterative DFS keeps long chains off the call stack. In reverse finish
        // order all arcs except those closing cycles point forward.
        let mut seen = vec![false; n];
        let mut order = Vec::with_capacity(n);
        let mut stack = Vec::new();
        for root in 0..n {
            if seen[root] {
                continue;
            }
            seen[root] = true;
            stack.push((root, 0));
            while let Some((from, next)) = stack.last_mut() {
                if let Some(&to) = outgoing[*from].get(*next) {
                    *next += 1;
                    if !seen[to] {
                        seen[to] = true;
                        stack.push((to, 0));
                    }
                } else {
                    order.push(*from);
                    stack.pop();
                }
            }
        }
        let mut column = vec![0; n];
        for &from in order.iter().rev() {
            seen[from] = false;
            for &to in &outgoing[from] {
                if seen[to] {
                    column[to] = column[to].max(column[from] + 1);
                }
            }
        }

        // Form columns in document order so equal names and means keep their
        // order. Compute each mean just once, using only already placed targets.
        let mut columns: Vec<Vec<usize>> = Vec::new();
        for (i, &c) in column.iter().enumerate() {
            if columns.len() <= c {
                columns.resize_with(c + 1, Vec::new);
            }
            columns[c].push(i);
        }
        let mut placed = HashMap::with_capacity_and_hasher(n, Default::default());
        let mut rows = vec![None; n];
        let mut means = vec![f64::INFINITY; n];
        for (c, nodes) in columns.iter_mut().enumerate().rev() {
            for &i in nodes.iter() {
                let mut sum = 0.0;
                let mut count = 0usize;
                for &to in &outgoing[i] {
                    if let Some(row) = rows[to] {
                        sum += row as f64;
                        count += 1;
                    }
                }
                if count != 0 {
                    means[i] = sum / count as f64;
                }
            }
            nodes.sort_by(|&a, &b| {
                means[a].total_cmp(&means[b]).then_with(|| {
                    let (a, b) = (&self.nodes[a], &self.nodes[b]);
                    (&a.classname, &a.name).cmp(&(&b.classname, &b.name))
                })
            });
            for (row, &i) in nodes.iter().enumerate() {
                rows[i] = Some(row);
                placed.insert(self.nodes[i].id, (c, row));
            }
        }
        placed
    }
}

impl Document {
    /// The entity link graph ([`EntityGraph`]).
    pub fn entity_graph(&self) -> EntityGraph {
        let entities = node::entities_with_ids(&self.tree.world);
        let keys = self.link_keys();
        let mut graph = EntityGraph::default();
        // A name can fire several entities. Append in map order, with just one
        // entry per entity even if several source properties carry the same name.
        let mut answers: HashMap<&str, Vec<NodeId>> = HashMap::default();
        let mut targets = Vec::new();
        for (id, entity) in &entities {
            let classname = entity.classname().unwrap_or("");
            if classname.eq_ignore_ascii_case("worldspawn") {
                continue;
            }
            let mut first_name = None;
            let mut aims = false;
            for (key, value) in &entity.properties {
                if value.is_empty() {
                    continue;
                }
                if keys.is_source(key) {
                    first_name.get_or_insert(value);
                    let ids = answers.entry(value).or_default();
                    if ids.last() != Some(id) {
                        ids.push(*id);
                    }
                }
                if keys.is_target(key) {
                    targets.push((*id, key, value));
                    aims = true;
                }
            }
            if first_name.is_none() && !aims {
                continue;
            }
            let position = entity.origin().or_else(|| {
                fold_contents(&entity.children, &self.selection)
                    .bounds
                    .map(|b| b.center())
            });
            graph.nodes.push(GraphNode {
                id: *id,
                classname: classname.to_string(),
                name: first_name.map(|name| name.as_str().into()),
                position,
                selected: entity_touched(*id, &entity.children, &self.selection),
            });
        }
        for (from, key, value) in targets {
            if let Some(ids) = answers.get(value.as_str()) {
                for &to in ids {
                    if from != to {
                        graph.edges.push(GraphEdge {
                            from,
                            to,
                            key: key.as_str().into(),
                            value: value.as_str().into(),
                        });
                    }
                }
            }
        }
        graph
    }

    /// Makes `from` aim at `to`, as one undo step: `to` keeps its name, or is given one
    /// from its class (`func_door_2`), and `from` takes it under its first free targeting
    /// key (`target`, then `target2`, ...). Returns the name linked by.
    pub fn link_entities(&mut self, from: NodeId, to: NodeId) -> Result<String, String> {
        if from == to {
            return Err("an entity cannot aim at itself".into());
        }
        let entities = node::entities_with_ids(&self.tree.world);
        let find = |id: NodeId| {
            entities
                .iter()
                .find(|(e, _)| *e == id)
                .map(|(_, entity)| *entity)
        };
        let (Some(source), Some(target)) = (find(from), find(to)) else {
            return Err("both ends must be entities".into());
        };
        let keys = self.link_keys();
        let existing = target
            .properties
            .iter()
            .find(|(k, v)| keys.is_source(k) && !v.is_empty())
            .map(|(_, v)| v.as_str().to_owned());
        let name = match existing {
            Some(name) => name,
            None => {
                let taken: HashSet<&str> = entities
                    .iter()
                    .flat_map(|(_, e)| {
                        e.properties
                            .iter()
                            .filter(|(k, _)| keys.is_source(k))
                            .map(|(_, v)| v.as_str())
                    })
                    .collect();
                let stem = target.classname().unwrap_or("entity").to_string();
                (1..)
                    .map(|n| {
                        if n == 1 {
                            stem.clone()
                        } else {
                            format!("{stem}_{n}")
                        }
                    })
                    .find(|candidate| !taken.contains(candidate.as_str()))
                    .unwrap_or(stem)
            }
        };
        if source
            .properties
            .iter()
            .any(|(k, v)| keys.is_target(k) && *v == name)
        {
            return Err(format!("it already aims at {name}"));
        }
        let key = (1..)
            .map(|n| {
                if n == 1 {
                    "target".to_string()
                } else {
                    format!("target{n}")
                }
            })
            .find(|key| {
                !source
                    .properties
                    .iter()
                    .any(|(k, v)| k == key && !v.is_empty())
            })
            .unwrap_or_else(|| "target".into());
        let set_name = target
            .properties
            .iter()
            .all(|(k, v)| !(keys.is_source(k) && !v.is_empty()));
        if self.in_transaction() || !self.is_editable(from) || (set_name && !self.is_editable(to)) {
            return Err("The link cannot be edited now.".into());
        }
        let mut before = Vec::with_capacity(2);
        let mut after = Vec::with_capacity(2);
        let mut change = |id, original: &node::EntityNode, property: &str| {
            let mut changed = original.clone();
            changed.set_property(property, &name);
            before.push(super::entity_node(id, original.clone()));
            after.push(super::entity_node(id, changed));
        };
        if set_name {
            change(to, target, "targetname");
        }
        change(from, source, &key);
        if !self.apply_and_record(super::Edit::Changed { before, after }) {
            return Err("The change could not be applied.".into());
        }
        Ok(name)
    }

    /// Breaks the link `from` makes under `key`, as one undo step.
    pub fn unlink_entities(&mut self, from: NodeId, key: &str) -> bool {
        self.link_keys().is_target(key)
            && self.is_editable(from)
            && !self.in_transaction()
            && self.remove_entity_property_on(&[from], key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::WorldBounds;
    use map_model::io::map_reader::read_map;

    #[test]
    fn repeated_names_keep_document_order_and_do_not_create_self_edges() {
        let mut d = Document::new(Default::default());
        let mut ids = Vec::new();
        for _ in 0..4 {
            let id = d.create_point_entity("light", Vec3d::zero());
            d.set_entity_property(id, "targetname", "lamp");
            ids.push(id);
        }
        for key in ["target", "killtarget"] {
            d.set_entity_property(ids[0], key, "lamp");
        }
        let graph = d.entity_graph();
        let edges: Vec<_> = graph.edges.iter().map(|e| (e.key.as_str(), e.to)).collect();
        let expected: Vec<_> = ["target", "killtarget"]
            .into_iter()
            .flat_map(|key| ids[1..].iter().map(move |&id| (key, id)))
            .collect();
        assert_eq!(edges, expected);
        let layout = graph.layout();
        for (row, &id) in ids[1..].iter().enumerate() {
            assert_eq!(layout[&id], (1, row));
        }
    }

    #[test]
    fn long_reversed_chain_and_cycle_have_a_stable_layout() {
        let mut graph = EntityGraph::default();
        for i in 0..10_000 {
            graph.nodes.push(GraphNode {
                id: NodeId(i),
                classname: String::new(),
                name: None,
                position: None,
                selected: false,
            });
            if i != 0 {
                graph.edges.push(GraphEdge {
                    from: NodeId(i - 1),
                    to: NodeId(i),
                    key: String::new(),
                    value: String::new(),
                });
            }
        }
        graph.edges.reverse();
        assert_eq!(graph.layout()[&NodeId(9999)], (9999, 0));
        graph.edges.push(GraphEdge {
            from: NodeId(9999),
            to: NodeId(0),
            key: String::new(),
            value: String::new(),
        });
        let layout = graph.layout();
        assert_eq!(layout[&NodeId(0)], (0, 0));
        assert_eq!(layout[&NodeId(9999)], (9999, 0));
        assert_eq!(graph.layout(), layout);
    }

    fn sample() -> Document {
        let source = r#"
{
"classname" "worldspawn"
}
{
"classname" "func_button"
"target" "gate"
"origin" "0 0 0"
}
{
"classname" "trigger_once"
"target" "gate"
"killtarget" "lamp"
"origin" "64 0 0"
}
{
"classname" "func_door"
"targetname" "gate"
"origin" "128 0 0"
}
{
"classname" "light"
"targetname" "lamp"
"origin" "0 64 0"
}
{
"classname" "info_player_start"
"origin" "0 0 32"
}
"#;
        Document::from_map(
            &read_map(source, None).expect("the sample parses"),
            WorldBounds::default(),
            None,
        )
    }

    fn id_of(graph: &EntityGraph, classname: &str) -> NodeId {
        graph
            .nodes
            .iter()
            .find(|n| n.classname == classname)
            .map(|n| n.id)
            .expect(classname)
    }

    /// The graph holds the entities that link and the links between them, and lays them
    /// out with every arrow running to a later column.
    #[test]
    fn the_graph_holds_the_links_and_lays_them_left_to_right() {
        let document = sample();
        let graph = document.entity_graph();
        let classes: HashSet<&str> = graph.nodes.iter().map(|n| n.classname.as_str()).collect();
        assert_eq!(
            classes,
            ["func_button", "trigger_once", "func_door", "light"]
                .into_iter()
                .collect()
        );
        assert_eq!(graph.edges.len(), 3);
        let (button, trigger, door, light) = (
            id_of(&graph, "func_button"),
            id_of(&graph, "trigger_once"),
            id_of(&graph, "func_door"),
            id_of(&graph, "light"),
        );
        assert!(graph
            .edges
            .iter()
            .any(|e| e.from == button && e.to == door && e.key == "target"));
        assert!(graph
            .edges
            .iter()
            .any(|e| e.from == trigger && e.to == light && e.key == "killtarget"));
        let layout = graph.layout();
        for edge in &graph.edges {
            assert!(layout[&edge.from].0 < layout[&edge.to].0, "{edge:?}");
        }
        assert_eq!(layout[&button].0, 0);
        assert_eq!(layout[&door].0, 1);
    }

    /// The views' links carry their key: the killtarget one says it kills, and selecting
    /// a brush entity's brush counts as selecting the entity.
    #[test]
    fn view_links_know_their_key() {
        let document = sample();
        let links = document.entity_links();
        let kill = links
            .iter()
            .find(|link| link.key == "killtarget")
            .expect("the killtarget link");
        assert!(kill.kills() && kill.name == "lamp");
        assert_eq!(kill.label(), "killtarget → lamp");
        assert!(links
            .iter()
            .filter(|link| link.key == "target")
            .all(|link| !link.kills()));
    }

    /// Linking names an unnamed target from its class, uses the next free key, and is
    /// one undo step; unlinking removes the key.
    #[test]
    fn linking_and_unlinking_are_single_steps() {
        let mut document = sample();
        let graph = document.entity_graph();
        let (button, door) = (id_of(&graph, "func_button"), id_of(&graph, "func_door"));
        // The player start has no name: linking the button to it names it.
        let player = node::entities_with_ids(document.tree_world())
            .iter()
            .find(|(_, e)| e.classname() == Some("info_player_start"))
            .map(|(id, _)| *id)
            .unwrap();
        let name = document.link_entities(button, player).unwrap();
        assert_eq!(name, "info_player_start");
        let graph = document.entity_graph();
        assert!(graph
            .edges
            .iter()
            .any(|e| e.from == button && e.to == player && e.key == "target2"));
        assert!(
            document.link_entities(button, door).is_err(),
            "already linked"
        );
        document.undo();
        let graph = document.entity_graph();
        assert!(
            !graph.nodes.iter().any(|n| n.id == player),
            "undo took both the name and the link"
        );
        assert!(document.unlink_entities(button, "target"));
        assert!(!document
            .entity_graph()
            .edges
            .iter()
            .any(|e| e.from == button));
    }
}
