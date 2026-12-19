//! What is selected, said for an agent: the ids the MCP tools take, where each object is,
//! how big it is and what it is made of.
//!
//! The person selects in the window and tells an agent "change this"; the agent reads
//! the selection with the `get_selection` or `describe_selection` tools, or the person
//! pastes [`text`] (the inspector's Copy for agent) into the conversation. Ids are the
//! node ids the map file keeps (`// heron_brush id`) and every MCP tool names objects by, as
//! decimal strings.

use map_model::node::{Node, NodeId, NodeKind};
use serde_json::{json, Value};

use crate::document::Document;

/// The entity an object belongs to, as the report names it.
#[derive(Clone, Copy)]
struct Owner<'a> {
    id: NodeId,
    classname: &'a str,
    name: Option<&'a str>,
}

/// Every selected brush, entity, group and patch, as JSON: `brushes` with their
/// entity, bounds, size and materials; `entities` with their class, name, origin and
/// brush count; `groups` with their names; `patches` with their bounds.
pub fn describe(document: &Document) -> Value {
    describe_limited(document, usize::MAX)
}

/// The first `per_kind` objects of each kind, in the same order as [`describe`].
/// The count still covers the full selection. Used by the inspector's short preview.
pub fn describe_limited(document: &Document, per_kind: usize) -> Value {
    let selection = document.selection_ids();
    let mut report = Report {
        per_kind,
        ..Default::default()
    };
    if !selection.is_empty() && per_kind != 0 {
        for layer in &document.tree_world().layers {
            walk(&layer.children, None, &layer.name, selection, &mut report);
        }
    }
    let mut result = json!({"map":document.level_name(),"count":selection.len()});
    // These are already JSON values. Move the arrays without serializing them again.
    result["brushes"] = Value::Array(report.brushes);
    result["entities"] = Value::Array(report.entities);
    result["groups"] = Value::Array(report.groups);
    result["patches"] = Value::Array(report.patches);
    result
}

/// The selection as a few lines of plain text, to paste into a conversation with an
/// agent driving the editor over MCP.
pub fn text(document: &Document) -> String {
    use std::fmt::Write;
    let report = describe(document);
    let list = |key: &str| {
        report[key]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let (brushes, entities, groups, patches) = (
        list("brushes"),
        list("entities"),
        list("groups"),
        list("patches"),
    );
    if brushes.is_empty() && entities.is_empty() && groups.is_empty() && patches.is_empty() {
        return format!(
            "Nothing is selected in Heron Brush ({}).",
            report["map"].as_str().unwrap_or("")
        );
    }
    let mut out = format!(
        "Selected in Heron Brush, map \"{}\": {} brushes, {} entities, {} groups, {} patches.\n",
        report["map"].as_str().unwrap_or(""),
        brushes.len(),
        entities.len(),
        groups.len(),
        patches.len()
    );
    let number = |v: &Value| {
        v.as_f64().map_or_else(
            || "?".to_string(),
            |f| format!("{}", (f * 100.0).round() / 100.0),
        )
    };
    let triple = |v: &Value| format!("({} {} {})", number(&v[0]), number(&v[1]), number(&v[2]));
    for brush in brushes {
        let materials: Vec<&str> = brush["materials"]
            .as_array()
            .map(|m| m.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        writeln!(
            out,
            "- brush {} in {}, {} units, from {} to {}, materials {}",
            brush["id"].as_str().unwrap_or(""),
            brush["entity"]["classname"]
                .as_str()
                .unwrap_or("worldspawn"),
            triple(&brush["size"])
                .trim_matches(|c| c == '(' || c == ')')
                .replace(' ', " x "),
            triple(&brush["min"]),
            triple(&brush["max"]),
            materials.join(", ")
        )
        .expect("writing to a String cannot fail");
    }
    for entity in entities {
        let name = entity["name"]
            .as_str()
            .map(|n| format!(" \"{n}\""))
            .unwrap_or_default();
        let at = if entity["origin"].is_null() {
            String::new()
        } else {
            format!(" at {}", triple(&entity["origin"]))
        };
        writeln!(
            out,
            "- entity {} {}{name}{at}, {} brushes",
            entity["id"].as_str().unwrap_or(""),
            entity["classname"].as_str().unwrap_or(""),
            entity["brushes"]
        )
        .expect("writing to a String cannot fail");
    }
    for group in groups {
        writeln!(
            out,
            "- group {} \"{}\"",
            group["id"].as_str().unwrap_or(""),
            group["name"].as_str().unwrap_or("")
        )
        .expect("writing to a String cannot fail");
    }
    for patch in patches {
        writeln!(
            out,
            "- patch {} from {} to {}",
            patch["id"].as_str().unwrap_or(""),
            triple(&patch["min"]),
            triple(&patch["max"])
        )
        .expect("writing to a String cannot fail");
    }
    out.push_str("The ids are what the Heron Brush MCP tools take (describe_brush, select, translate_selection and the rest).");
    out
}

#[derive(Default)]
struct Report {
    per_kind: usize,
    brushes: Vec<Value>,
    entities: Vec<Value>,
    groups: Vec<Value>,
    patches: Vec<Value>,
}

fn walk(
    nodes: &[Node],
    owner: Option<Owner<'_>>,
    layer: &str,
    selection: &std::collections::HashSet<NodeId>,
    report: &mut Report,
) {
    for node in nodes {
        let selected = selection.contains(&node.id);
        match &node.kind {
            NodeKind::Brush(brush) => {
                if selected && report.brushes.len() < report.per_kind {
                    let bounds = brush.bounds();
                    let mut materials: Vec<&str> = brush
                        .faces()
                        .iter()
                        .map(|face| face.material_name.as_str())
                        .collect();
                    materials.sort_unstable();
                    materials.dedup();
                    report.brushes.push(json!({
                        "id": node.id.0.to_string(),
                        "entity": owner.map_or_else(
                            || json!({"classname": "worldspawn"}),
                            |o| json!({"id": o.id.0.to_string(), "classname": o.classname, "name": o.name}),
                        ),
                        "layer": layer,
                        "min": [tidy(bounds.min.x()), tidy(bounds.min.y()), tidy(bounds.min.z())],
                        "max": [tidy(bounds.max.x()), tidy(bounds.max.y()), tidy(bounds.max.z())],
                        "size": [
                            tidy(bounds.max.x() - bounds.min.x()),
                            tidy(bounds.max.y() - bounds.min.y()),
                            tidy(bounds.max.z() - bounds.min.z()),
                        ],
                        "faces": brush.faces().len(),
                        "materials": materials,
                    }));
                }
            }
            NodeKind::Entity(entity) => {
                let include = selected && report.entities.len() < report.per_kind;
                if !include && entity.children.is_empty() {
                    continue;
                }
                let classname = entity.classname().unwrap_or("");
                let name = entity
                    .property("targetname")
                    .or_else(|| entity.property("name"));
                if include {
                    let brushes = count_brushes(&entity.children);
                    report.entities.push(json!({
                        "id": node.id.0.to_string(),
                        "classname": classname,
                        "name": name,
                        "layer": layer,
                        "origin": entity.origin().map(|o| [tidy(o.x()), tidy(o.y()), tidy(o.z())]),
                        "brushes": brushes,
                    }));
                }
                walk(
                    &entity.children,
                    Some(Owner {
                        id: node.id,
                        classname,
                        name,
                    }),
                    layer,
                    selection,
                    report,
                );
            }
            NodeKind::Group(group) => {
                if selected && report.groups.len() < report.per_kind {
                    report.groups.push(json!({"id": node.id.0.to_string(), "name": group.name, "linked": group.linked_group_id.is_some()}));
                }
                walk(&group.children, owner, layer, selection, report);
            }
            NodeKind::Layer(inner) => walk(&inner.children, owner, &inner.name, selection, report),
            NodeKind::Patch(patch) => {
                if selected && report.patches.len() < report.per_kind {
                    let (min, max) = patch_bounds(patch);
                    report.patches.push(json!({"id": node.id.0.to_string(), "layer": layer, "min": min, "max": max}));
                }
            }
        }
    }
}

fn patch_bounds(patch: &map_model::io::map_reader::Patch) -> ([f64; 3], [f64; 3]) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for point in &patch.control_points {
        let p = [point.position.x(), point.position.y(), point.position.z()];
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    (min.map(tidy), max.map(tidy))
}

/// A coordinate to a ten-thousandth of a unit: the plane intersections that give a
/// brush's corners leave noise like 128.00000000000023, which an agent should not have
/// to read through.
fn tidy(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// The brushes under `nodes`, inside groups too.
fn count_brushes(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|node| match &node.kind {
            NodeKind::Brush(_) => 1,
            NodeKind::Group(group) => count_brushes(&group.children),
            NodeKind::Layer(layer) => count_brushes(&layer.children),
            NodeKind::Entity(entity) => count_brushes(&entity.children),
            NodeKind::Patch(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_preserves_order_and_leaves_the_full_copy_available() {
        let mut d = Document::new(Default::default());
        for _ in 0..15 {
            d.create_point_entity("light", geometry_math::vec::Vec3d::zero());
        }
        d.select_all();
        let short = describe_limited(&d, 8);
        let full = describe(&d);
        assert_eq!(short["count"], 15);
        assert_eq!(
            short["entities"].as_array().unwrap().as_slice(),
            &full["entities"].as_array().unwrap()[..8]
        );
        assert_eq!(text(&d).matches("- entity ").count(), 15);
    }
}
