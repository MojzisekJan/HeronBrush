//! Selection/ownership contracts exercised through history and map persistence.
use super::*;

fn scene() -> Document {
    let mut d = Document::new(Default::default());
    for x in [0., 128., 256.] {
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &Bbox3d::new(Vec3d::new(x, 0., 0.), Vec3d::new(x + 64., 64., 64.)),
            "brick",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
    }
    d.select_all();
    d
}

fn wrap(d: &mut Document, name: &str) -> NodeId {
    let children = std::mem::take(&mut d.tree.world.layers[0].children);
    let group = Node::new(NodeKind::Group(Group {
        id: d.fresh_id(),
        name: name.into(),
        linked_group_id: None,
        transformation: None,
        children,
    }));
    let id = group.id;
    d.tree.world.layers[0].children.push(group);
    d.select_only(id);
    id
}

fn entity(d: &mut Document, brushes: &[NodeId]) -> NodeId {
    d.selection = brushes.iter().copied().collect();
    d.create_brush_entity("func_door").unwrap()
}

fn round_trip(d: &mut Document, before: &str) {
    fn unique(nodes: &[Node], ids: &mut HashSet<NodeId>) {
        for node in nodes {
            assert!(ids.insert(node.id), "duplicate node id {:?}", node.id);
            match &node.kind {
                NodeKind::Group(g) => unique(&g.children, ids),
                NodeKind::Entity(e) => unique(&e.children, ids),
                NodeKind::Layer(l) => unique(&l.children, ids),
                _ => {}
            }
        }
    }
    let mut ids = HashSet::default();
    for layer in &d.tree.world.layers {
        unique(&layer.children, &mut ids);
    }
    let after = d.to_map_text();
    let count = d.brush_count();
    d.undo().unwrap();
    assert_eq!(
        d.to_map_text(),
        before,
        "one undo restores hierarchy and order"
    );
    d.redo().unwrap();
    assert_eq!(d.to_map_text(), after, "redo is exact");
    let map = read_map(&after, None).unwrap();
    let loaded = Document::from_map(&map, Default::default(), None);
    assert_eq!(loaded.brush_count(), count);
    assert_eq!(
        node::entities_with_ids(loaded.tree_world()).len(),
        node::entities_with_ids(d.tree_world()).len()
    );
    assert_eq!(
        node::groups_with_ids(loaded.tree_world()).len(),
        node::groups_with_ids(d.tree_world()).len()
    );
}

#[test]
fn selection_contract_group_whole_brush_entity_without_stealing_other_objects() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    let before = d.to_map_text();
    let group = d
        .group_selection("Door")
        .expect("a whole entity can be grouped through its brushes");
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), group).unwrap().kind else {
        panic!()
    };
    assert_eq!(g.children.len(), 1);
    assert_eq!(g.children[0].id, owner);
    assert!(d.tree.world.layers[0]
        .children
        .iter()
        .any(|n| n.id == ids[2]));
    assert!(d.is_selected(ids[0]) && d.is_selected(ids[1]));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_partial_entity_is_not_grouped_with_unselected_brushes() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    d.select_only(ids[0]);
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(d.group_selection("Partial").is_none());
    assert_eq!(d.to_map_text(), before);
    assert_eq!(d.history.undo_len(), history);
}

#[test]
fn selection_contract_group_inside_open_group_keeps_parent_and_other_children() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    let parent = wrap(&mut d, "Parent");
    d.open_group = Some(parent);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    let group = d.group_selection("Door").unwrap();
    let NodeKind::Group(p) = &node::find_node(d.tree_world(), parent).unwrap().kind else {
        panic!()
    };
    assert_eq!(p.children.len(), 2);
    assert!(p.children.iter().any(|n| n.id == ids[2]));
    assert!(p.children.iter().any(|n| n.id == group));
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), group).unwrap().kind else {
        panic!()
    };
    assert_eq!(g.children[0].id, owner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_regroup_closed_groups_without_flattening_them() {
    let mut d = scene();
    let original = wrap(&mut d, "Original");
    d.select_all();
    let before = d.to_map_text();
    let outer = d.group_selection("Outer").unwrap();
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), outer).unwrap().kind else {
        panic!()
    };
    assert_eq!(g.children.len(), 1);
    assert_eq!(g.children[0].id, original);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_move_to_world_preserves_nested_parent_and_entity_remainder() {
    for depth in 0..=2 {
        for all in [false, true] {
            let mut d = scene();
            let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
                .iter()
                .map(|(id, _)| *id)
                .collect();
            let owner = entity(&mut d, &ids[..2]);
            let mut parent = None;
            for level in 0..depth {
                let id = wrap(&mut d, &format!("G{level}"));
                if parent.is_none() {
                    parent = Some(id);
                }
            }
            d.selection = ids[..if all { 2 } else { 1 }].iter().copied().collect();
            let before = d.to_map_text();
            assert_eq!(
                d.make_structural(),
                if all { 2 } else { 1 },
                "depth {depth}"
            );
            assert!(d.entity_around(ids[0]).is_none());
            if !all {
                assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
            }
            if let Some(parent) = parent {
                let NodeKind::Group(g) = &node::find_node(d.tree_world(), parent).unwrap().kind
                else {
                    panic!()
                };
                assert!(g.children.iter().any(|n| n.id == ids[0]));
            }
            assert_eq!(d.brush_count(), 3);
            round_trip(&mut d, &before);
        }
    }
}

#[test]
fn selection_contract_clear_brush_property_protection_once_per_entity_and_undo() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let first = entity(&mut d, &ids[..2]);
    let second = entity(&mut d, &ids[2..]);
    for id in [first, second] {
        d.set_entity_property_protected_on(&[id], "targetname", true);
    }
    d.selection = ids.iter().copied().collect();
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert_eq!(d.clear_protected_properties(), 2);
    assert_eq!(d.history.undo_len(), history + 1);
    for id in [first, second] {
        assert!(!d.is_entity_property_protected(id, "targetname"));
    }
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_nested_linked_entity_protection_uses_matching_sibling_path() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let source = entity(&mut d, &ids[..2]);
    d.set_entity_property(source, "speed", "100");
    wrap(&mut d, "Inner");
    wrap(&mut d, "Outer");
    d.select_all();
    let copy_group = d.create_linked_duplicate(128.).unwrap();
    let copy = node::entities_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| *id != source)
        .unwrap()
        .0;
    assert!(node::contents_of(d.tree_world(), copy_group).contains(&copy));
    d.set_entity_property_protected_on(&[copy], "speed", true);
    d.set_entity_property(copy, "speed", "200");
    let brush = match &node::find_node(d.tree_world(), copy).unwrap().kind {
        NodeKind::Entity(e) => e.children[0].id,
        _ => panic!(),
    };
    d.selection = [brush].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.clear_protected_properties(), 1);
    assert!(!d.is_entity_property_protected(copy, "speed"));
    assert_eq!(d.selected_entities()[0].1.property("speed"), Some("100"));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_linked_duplicate_accepts_a_whole_group_via_its_brushes() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    wrap(&mut d, "Assembly");
    d.selection = ids.iter().copied().collect();
    let before = d.to_map_text();
    d.create_linked_duplicate(128.).unwrap();
    assert_eq!(d.brush_count(), 6);
    assert_eq!(node::entities_with_ids(d.tree_world()).len(), 2);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_extract_whole_brush_entity_from_linked_group() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "targetname", "door");
    wrap(&mut d, "Assembly");
    d.select_all();
    let group = d.create_linked_duplicate(128.).unwrap();
    let (copy, entity) = node::entities_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| *id != owner)
        .unwrap();
    let brushes: Vec<_> = entity.children.iter().map(|n| n.id).collect();
    d.open_group = Some(group);
    d.selection = brushes.iter().copied().collect();
    let before = d.to_map_text();
    let extracted = d.extract_linked_groups().unwrap();
    assert_eq!(extracted.len(), 2);
    let NodeKind::Entity(e) = &node::find_node(d.tree_world(), copy).unwrap().kind else {
        panic!()
    };
    assert_eq!(e.children.len(), 2);
    assert_eq!(e.property("targetname"), Some("door"));
    assert_eq!(d.brush_count(), 6);
    assert_eq!(node::entities_with_ids(d.tree_world()).len(), 2);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_ungroup_closed_outer_group_keeps_inner_group_and_unique_ids() {
    let mut d = scene();
    let inner = wrap(&mut d, "Inner");
    wrap(&mut d, "Outer");
    d.select_all();
    let before = d.to_map_text();
    assert_eq!(d.ungroup_selection(), 1);
    assert_eq!(d.brush_count(), 3);
    let groups = node::groups_with_ids(d.tree_world());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].0, inner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_ungroup_child_in_open_group_keeps_the_open_parent() {
    let mut d = scene();
    let inner = wrap(&mut d, "Inner");
    let outer = wrap(&mut d, "Outer");
    d.open_group = Some(outer);
    d.selection = node::contents_of(d.tree_world(), inner)
        .into_iter()
        .collect();
    let before = d.to_map_text();
    assert_eq!(d.ungroup_selection(), 1);
    assert!(node::find_node(d.tree_world(), outer).is_some());
    assert_eq!(d.open_group(), Some(outer));
    assert_eq!(d.brush_count(), 3);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_rotate_whole_brush_entity_uses_origin_but_partial_selection_does_not() {
    use crate::{grid::Grid, rotate_tool::RotateTool};
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    let origin = Vec3d::new(-32., -16., 0.);
    d.set_entity_property(owner, "origin", "-32 -16 0");
    let mut tool = RotateTool::new();
    let grid = Grid::default();
    tool.reset_center(&d, &grid);
    assert_eq!(tool.center(), Some(origin));
    d.selection = [ids[0]].into_iter().collect();
    tool.reset_center(&d, &grid);
    assert_eq!(
        tool.center(),
        d.selection_bounds().map(|b| grid.snap_point(b.center()))
    );
    d.selection = ids.iter().copied().collect();
    tool.reset_center(&d, &grid);
    assert_eq!(
        tool.center(),
        d.selection_bounds().map(|b| grid.snap_point(b.center()))
    );
    d.select_only(owner);
    tool.reset_center(&d, &grid);
    assert_eq!(tool.center(), Some(origin));
}

fn protected_pair() -> (Document, NodeId, NodeId, NodeId) {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let source = entity(&mut d, &ids[..2]);
    let source_group = wrap(&mut d, "Assembly");
    d.select_all();
    d.create_linked_duplicate(128.).unwrap();
    let copy = node::entities_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| *id != source)
        .unwrap()
        .0;
    (d, source, copy, source_group)
}

#[test]
fn selection_contract_clearing_protection_removes_a_property_missing_from_the_sibling() {
    let (mut d, _, copy, _) = protected_pair();
    d.set_entity_property_protected_on(&[copy], "private_key", true);
    d.set_entity_property(copy, "private_key", "local");
    let brush = match &node::find_node(d.tree_world(), copy).unwrap().kind {
        NodeKind::Entity(e) => e.children[0].id,
        _ => panic!(),
    };
    d.selection = [brush].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.clear_protected_properties(), 1);
    assert_eq!(d.selected_entities()[0].1.property("private_key"), None);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_clearing_protection_ignores_other_protected_siblings() {
    fn owner(d: &Document, group: NodeId) -> NodeId {
        let contents = node::contents_of(d.tree_world(), group);
        node::entities_with_ids(d.tree_world())
            .into_iter()
            .find(|(id, _)| contents.contains(id))
            .unwrap()
            .0
    }
    let (mut d, source, first, source_group) = protected_pair();
    let first_group = node::groups_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| node::contents_of(d.tree_world(), *id).contains(&first))
        .unwrap()
        .0;
    d.set_entity_property(source, "speed", "100");
    d.select_only(source_group);
    let second_group = d.create_linked_duplicate(256.).unwrap();
    // Structural linked rebuilds may replace entity IDs, so resolve each sibling
    // through its stable group rather than keeping an ID from an earlier edit.
    for (group, value) in [(first_group, "200"), (second_group, "300")] {
        let id = owner(&d, group);
        assert!(d.set_entity_property_protected_on(&[id], "speed", true));
        assert!(d.set_entity_property(id, "speed", value));
    }
    d.tree.world.layers[0].children.rotate_left(1);
    let second = owner(&d, second_group);
    let brush = match &node::find_node(d.tree_world(), second).unwrap().kind {
        NodeKind::Entity(e) => e.children[0].id,
        _ => panic!(),
    };
    d.selection = [brush].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.clear_protected_properties(), 1);
    assert_eq!(d.selected_entities()[0].1.property("speed"), Some("100"));
    assert!(d.is_entity_property_protected(owner(&d, first_group), "speed"));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_group_across_layers_restores_both_layers_and_order_on_undo() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    let layer = d.add_layer("Other");
    d.select_only(ids[2]);
    assert_eq!(d.move_selection_to_layer(layer), 1);
    d.selection = ids.iter().copied().collect();
    let before = d.to_map_text();
    let group = d.group_selection("Both layers").unwrap();
    assert_eq!(node::layer_of(d.tree_world(), group), Some(layer));
    assert!(d.tree.world.layers[0].children.is_empty());
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_move_to_world_keeps_a_nested_nondefault_layer() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    let parent = wrap(&mut d, "Inner");
    wrap(&mut d, "Outer");
    let layer = d.add_layer("Other");
    d.tree.world.layers[layer].children = std::mem::take(&mut d.tree.world.layers[0].children);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    assert_eq!(d.make_structural(), 2);
    assert!(d.tree.world.layers[0].children.is_empty());
    assert_eq!(node::layer_of(d.tree_world(), parent), Some(layer));
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), parent).unwrap().kind else {
        panic!()
    };
    assert!(g.children.iter().any(|n| n.id == ids[0]));
    round_trip(&mut d, &before);
}

fn group_bounds(d: &Document, id: NodeId) -> Vec<Bbox3d> {
    let contents = node::contents_of(d.tree_world(), id);
    node::brushes_with_ids(d.tree_world())
        .into_iter()
        .filter(|(id, _)| contents.contains(id))
        .map(|(_, b)| b.bounds())
        .collect()
}

#[test]
fn selection_contract_moving_or_rotating_a_closed_linked_copy_does_not_move_its_sibling() {
    for rotate in [false, true] {
        let mut d = scene();
        let source = wrap(&mut d, "Assembly");
        d.select_all();
        let copy = d.create_linked_duplicate(128.).unwrap();
        let source_bounds = group_bounds(&d, source);
        let copy_bounds = group_bounds(&d, copy);
        let before = d.to_map_text();
        if rotate {
            assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
        } else {
            assert!(d.translate_selection(Vec3d::new(32., 48., 16.)));
        }
        assert_eq!(
            group_bounds(&d, source),
            source_bounds,
            "only instance placement changed"
        );
        assert_ne!(group_bounds(&d, copy), copy_bounds);
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_moving_contents_in_an_open_linked_group_propagates() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    d.select_all();
    let copy = d.create_linked_duplicate(128.).unwrap();
    d.open_group = Some(copy);
    d.select_all();
    let source_bounds = group_bounds(&d, source);
    let before = d.to_map_text();
    let delta = Vec3d::new(32., 16., 0.);
    assert!(d.translate_selection(delta));
    for (was, now) in source_bounds.iter().zip(group_bounds(&d, source)) {
        assert_eq!(now.min, was.min + delta);
        assert_eq!(now.max, was.max + delta);
    }
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_duplicating_a_posed_linked_copy_composes_its_transform() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    d.select_all();
    let copy = d.create_linked_duplicate(128.).unwrap();
    let before = d.to_map_text();
    let next = d.create_linked_duplicate(64.).unwrap();
    let copy_bounds = group_bounds(&d, copy);
    let next_bounds = group_bounds(&d, next);
    for (a, b) in copy_bounds.iter().zip(&next_bounds) {
        assert_eq!(b.min, a.min + Vec3d::new(64., 0., 0.));
    }
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), next).unwrap().kind else {
        panic!()
    };
    let matrix = parse_transformation(g.transformation.as_deref().unwrap()).unwrap();
    assert_eq!(matrix * Vec3d::zero(), Vec3d::new(192., 0., 0.));
    round_trip(&mut d, &before);
    let before_sync = [
        group_bounds(&d, source),
        group_bounds(&d, copy),
        group_bounds(&d, next),
    ];
    d.selection = node::contents_of(d.tree_world(), next)
        .into_iter()
        .collect();
    assert!(d.sync_linked_groups() > 0);
    assert_eq!(
        [
            group_bounds(&d, source),
            group_bounds(&d, copy),
            group_bounds(&d, next)
        ],
        before_sync
    );
}

#[test]
fn selection_contract_brush_entity_translation_preserves_explicit_origin_like_trenchbroom() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "origin", "16 16 16");
    let before = d.to_map_text();
    let delta = Vec3d::new(32., 0., 0.);
    assert!(d.translate_selection(delta));
    assert_eq!(
        d.selected_entities()[0].1.origin(),
        Some(Vec3d::new(16., 16., 16.))
    );
    round_trip(&mut d, &before);
    d.selection = [ids[0]].into_iter().collect();
    assert!(d.translate_selection(delta));
    assert_eq!(
        d.selected_entities()[0].1.origin(),
        Some(Vec3d::new(16., 16., 16.)),
        "partial brush edit leaves the entity origin alone"
    );
}

#[test]
fn selection_contract_restoring_multiple_defaults_is_one_undo_step() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    d.load_definitions(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../gamedata/Halflife/HalfLife.fgd"),
    )
    .unwrap();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "speed", "3");
    d.set_entity_property(owner, "wait", "99");
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(d.set_default_properties(DefaultProperties::Existing) >= 2);
    assert_eq!(d.history.undo_len(), history + 1);
    assert_eq!(d.selected_entities()[0].1.property("speed"), Some("100"));
    assert_eq!(d.selected_entities()[0].1.property("wait"), Some("4"));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_a_group_cannot_be_moved_into_itself_or_its_descendant() {
    for nested in [false, true] {
        let mut d = scene();
        let inner = wrap(&mut d, "Inner");
        let outer = if nested { wrap(&mut d, "Outer") } else { inner };
        d.open_group = Some(inner);
        d.selection = [outer].into_iter().collect();
        let before = d.to_map_text();
        let history = d.history.undo_len();
        assert_eq!(d.add_selection_to_open_group(), 0);
        assert_eq!(d.to_map_text(), before);
        assert_eq!(d.history.undo_len(), history);
    }
}

#[test]
fn selection_contract_add_and_remove_whole_brush_entity_from_open_group() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.selection = [ids[2]].into_iter().collect();
    let group = d.group_selection("Container").unwrap();
    d.open_group = Some(group);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    assert_eq!(d.add_selection_to_open_group(), 1);
    assert!(node::contents_of(d.tree_world(), group).contains(&owner));
    assert!(d.is_selected(ids[0]) && d.is_selected(ids[1]));
    round_trip(&mut d, &before);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    assert_eq!(d.remove_selection_from_open_group(), 1);
    assert!(!node::contents_of(d.tree_world(), group).contains(&owner));
    assert!(d.tree.world.layers[0]
        .children
        .iter()
        .any(|n| n.id == owner));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_move_world_brush_into_entity_inside_nested_group() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..1]);
    let parent = wrap(&mut d, "Inner");
    wrap(&mut d, "Outer");
    d.open_group = Some(parent);
    d.selection = [ids[1]].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.move_selection_to_entity(owner), 1);
    assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), parent).unwrap().kind else {
        panic!()
    };
    assert!(g.children.iter().any(|n| n.id == owner));
    assert!(g.children.iter().any(|n| n.id == ids[2]));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_moved_linked_copy_still_receives_later_content_edits() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    let copy = d.create_linked_duplicate(128.).unwrap();
    assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
    assert!(d.translate_selection(Vec3d::new(32., 48., 16.)));
    let NodeKind::Group(g) = &node::find_node(d.tree_world(), copy).unwrap().kind else {
        panic!()
    };
    let placement = parse_transformation(g.transformation.as_deref().unwrap()).unwrap();
    let was = group_bounds(&d, copy);
    d.open_group = Some(source);
    d.selection = node::contents_of(d.tree_world(), source)
        .into_iter()
        .collect();
    let before = d.to_map_text();
    let delta = Vec3d::new(16., 0., 0.);
    assert!(d.translate_selection(delta));
    let rotated_delta = placement * delta - placement * Vec3d::zero();
    for (old, now) in was.iter().zip(group_bounds(&d, copy)) {
        assert!(geometry_math::vec::length(now.min - old.min - rotated_delta) < 1e-8);
        assert!(geometry_math::vec::length(now.max - old.max - rotated_delta) < 1e-8);
    }
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_duplicating_rotated_linked_copy_preserves_rotation() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    let copy = d.create_linked_duplicate(128.).unwrap();
    assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
    let before = d.to_map_text();
    let next = d.create_linked_duplicate(64.).unwrap();
    let bounds = [
        group_bounds(&d, source),
        group_bounds(&d, copy),
        group_bounds(&d, next),
    ];
    for (a, b) in bounds[1].iter().zip(&bounds[2]) {
        assert!(geometry_math::vec::length(b.min - a.min - Vec3d::new(64., 0., 0.)) < 1e-8);
    }
    round_trip(&mut d, &before);
    d.selection = node::contents_of(d.tree_world(), next)
        .into_iter()
        .collect();
    assert!(d.sync_linked_groups() > 0);
    for (id, expected) in [source, copy, next].into_iter().zip(bounds) {
        for (a, b) in group_bounds(&d, id).iter().zip(expected) {
            assert!(geometry_math::vec::length(a.min - b.min) < 1e-8);
            assert!(geometry_math::vec::length(a.max - b.max) < 1e-8);
        }
    }
}

#[test]
fn selection_contract_restore_defaults_skips_unchanged_values_and_missing_mode_keeps_existing() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    d.load_definitions(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../gamedata/Halflife/HalfLife.fgd"),
    )
    .unwrap();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "speed", "3");
    d.remove_entity_property_on(&[owner], "wait");
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(d.set_default_properties(DefaultProperties::Missing) > 0);
    assert_eq!(d.selected_entities()[0].1.property("speed"), Some("3"));
    assert_eq!(d.selected_entities()[0].1.property("wait"), Some("4"));
    assert_eq!(d.history.undo_len(), history + 1);
    round_trip(&mut d, &before);
    d.selection = ids[..2].iter().copied().collect();
    let history = d.history.undo_len();
    assert_eq!(d.set_default_properties(DefaultProperties::Missing), 0);
    assert_eq!(d.history.undo_len(), history);
    assert!(d.set_default_properties(DefaultProperties::Existing) > 0);
    let history = d.history.undo_len();
    assert_eq!(d.set_default_properties(DefaultProperties::Existing), 0);
    assert_eq!(d.history.undo_len(), history);
}

#[test]
fn selection_contract_move_world_brush_into_root_entity_restores_layer_order() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..1]);
    d.selection = [ids[1]].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.move_selection_to_entity(owner), 1);
    assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_linked_instance_drag_rollbacks_and_commits_placement() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    d.create_linked_duplicate(128.).unwrap();
    let before = d.to_map_text();
    let source_ids = node::contents_of(d.tree_world(), source);
    let history = d.history.undo_len();
    d.begin_transaction();
    assert!(d.translate_selection(Vec3d::new(32., 16., 0.)));
    d.rollback_transaction();
    assert_eq!(d.to_map_text(), before);
    assert!(d.translate_selection(Vec3d::new(64., 32., 0.)));
    assert!(d.commit_transaction());
    assert_eq!(d.history.undo_len(), history + 1);
    assert_eq!(
        node::contents_of(d.tree_world(), source),
        source_ids,
        "moving a copy keeps peer IDs stable"
    );
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_cancelling_nested_linked_instance_drag_restores_map_and_history() {
    let mut d = scene();
    wrap(&mut d, "Assembly");
    d.create_linked_duplicate(128.).unwrap();
    wrap(&mut d, "Container");
    d.select_all();
    let before = d.to_map_text();
    let history = d.history.undo_len();
    d.begin_transaction();
    assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
    d.cancel_transaction();
    assert_eq!(d.to_map_text(), before);
    assert_eq!(d.history.undo_len(), history);
}

#[test]
fn selection_contract_brush_entity_drag_restores_origin_on_rollback_and_cancel() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "origin", "16 16 16");
    let before = d.to_map_text();
    d.begin_transaction();
    assert!(d.translate_selection(Vec3d::new(32., 0., 0.)));
    d.rollback_transaction();
    assert_eq!(d.to_map_text(), before);
    assert!(d.translate_selection(Vec3d::new(64., 0., 0.)));
    d.cancel_transaction();
    assert_eq!(d.to_map_text(), before);
    d.begin_transaction();
    assert!(d.translate_selection(Vec3d::new(64., 0., 0.)));
    assert!(d.commit_transaction());
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_brush_entity_origin_does_not_make_it_a_point_entity_when_rotating() {
    for has_angle in [false, true] {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let owner = entity(&mut d, &ids[..2]);
        d.set_entity_property(owner, "origin", "16 16 16");
        if has_angle {
            d.set_entity_property(owner, "angle", "0");
        }
        let before = d.to_map_text();
        assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
        let properties = d.selected_entities()[0].1;
        assert!(
            geometry_math::vec::length(properties.origin().unwrap() - Vec3d::new(16., 16., 16.))
                < 1e-8
        );
        if has_angle {
            let angle: f64 = properties.property("angle").unwrap().parse().unwrap();
            assert!((angle.rem_euclid(360.) - 90.).abs() < 1e-8);
        } else {
            assert_eq!(
                properties.property("angle"),
                None,
                "rotating a brush entity must not invent an angle property"
            );
        }
        round_trip(&mut d, &before);
    }
}

fn extraction_fixture(only_entity: bool) -> (Document, NodeId, NodeId) {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "speed", "100");
    d.set_entity_property(owner, "origin", "16 16 16");
    d.selection = if only_entity {
        ids[..2].iter().copied().collect()
    } else {
        ids.iter().copied().collect()
    };
    let source = d.group_selection("Assembly").unwrap();
    let copy = d.create_linked_duplicate(128.).unwrap();
    (d, source, copy)
}

fn entity_in_group(d: &Document, group: NodeId) -> (NodeId, &EntityNode) {
    let contents = node::contents_of(d.tree_world(), group);
    node::entities_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| contents.contains(id))
        .unwrap()
}

#[test]
fn selection_contract_extract_partial_brush_entity_keeps_each_copys_properties() {
    for only_entity in [false, true] {
        for extract_copy in [false, true] {
            let (mut d, source, copy) = extraction_fixture(only_entity);
            assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
            let copy_entity = entity_in_group(&d, copy).0;
            d.set_entity_property_protected_on(&[copy_entity], "speed", true);
            d.set_entity_property(copy_entity, "speed", "200");
            let old_properties = [
                entity_in_group(&d, source).1.properties.clone(),
                entity_in_group(&d, copy).1.properties.clone(),
            ];
            let old_bounds = [group_bounds(&d, source), group_bounds(&d, copy)];
            let selected_group = if extract_copy { copy } else { source };
            let brush = entity_in_group(&d, selected_group).1.children[0].id;
            d.open_group = Some(selected_group);
            d.selection = [brush].into_iter().collect();
            let before = d.to_map_text();
            let count = d.brush_count();
            let history = d.history.undo_len();
            let extracted = d
                .extract_linked_groups()
                .expect("a selected part of a brush entity can be extracted");
            assert_eq!(extracted.len(), 2);
            assert_eq!(d.brush_count(), count);
            assert_eq!(d.history.undo_len(), history + 1);
            for (at, old_group) in [source, copy].into_iter().enumerate() {
                assert_eq!(entity_in_group(&d, old_group).1.children.len(), 1);
                assert_eq!(
                    entity_in_group(&d, old_group).1.properties,
                    old_properties[at]
                );
                assert_eq!(entity_in_group(&d, extracted[at]).1.children.len(), 1);
                assert_eq!(
                    entity_in_group(&d, extracted[at]).1.properties,
                    old_properties[at]
                );
                let mut bounds = group_bounds(&d, extracted[at]);
                bounds.extend(group_bounds(&d, old_group));
                bounds.sort_by(|a, b| {
                    a.min
                        .x()
                        .total_cmp(&b.min.x())
                        .then(a.min.y().total_cmp(&b.min.y()))
                        .then(a.min.z().total_cmp(&b.min.z()))
                });
                let mut expected = old_bounds[at].clone();
                expected.sort_by(|a, b| {
                    a.min
                        .x()
                        .total_cmp(&b.min.x())
                        .then(a.min.y().total_cmp(&b.min.y()))
                        .then(a.min.z().total_cmp(&b.min.z()))
                });
                assert_eq!(
                    bounds, expected,
                    "the split keeps geometry in its instance's frame"
                );
            }
            assert_eq!(d.open_group(), None, "extraction closes the original group");
            let selected: HashSet<_> = node::contents_of(d.tree_world(), extracted[0])
                .into_iter()
                .collect();
            assert_eq!(
                d.selection, selected,
                "only one new linked instance is selected, like TrenchBroom"
            );
            round_trip(&mut d, &before);
        }
    }
}

#[test]
fn selection_contract_extract_nested_linked_groups_keeps_new_groups_beside_the_originals() {
    let (mut d, source, copy) = extraction_fixture(false);
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(source);
    d.selection = [entity_in_group(&d, source).1.children[0].id]
        .into_iter()
        .collect();
    let before = d.to_map_text();
    let extracted = d.extract_linked_groups().unwrap();
    let NodeKind::Group(container) = &node::find_node(d.tree_world(), parent).unwrap().kind else {
        panic!()
    };
    let children: Vec<_> = container.children.iter().map(|n| n.id).collect();
    assert_eq!(children, vec![source, extracted[0], copy, extracted[1]]);
    assert_eq!(d.tree.world.layers[0].children.len(), 1);
    assert_eq!(d.open_group(), Some(parent));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_extract_rejects_closed_all_and_cross_group_selections_without_history() {
    for mode in [0, 1, 2, 3, 4] {
        let (mut d, source, copy) = extraction_fixture(false);
        d.open_group = if mode == 0 { None } else { Some(source) };
        d.selection = match mode {
            1 => node::contents_of(d.tree_world(), source)
                .into_iter()
                .collect(),
            2 => [
                entity_in_group(&d, source).1.children[0].id,
                entity_in_group(&d, copy).1.children[0].id,
            ]
            .into_iter()
            .collect(),
            3 => HashSet::default(),
            _ => [entity_in_group(&d, source).1.children[0].id]
                .into_iter()
                .collect(),
        };
        if mode == 4 {
            d.begin_transaction();
        }
        let before = d.to_map_text();
        let history = d.history.undo_len();
        assert!(d.extract_linked_groups().is_none());
        assert_eq!(d.to_map_text(), before);
        assert_eq!(d.history.undo_len(), history);
    }
}

#[test]
fn selection_contract_extract_inconsistent_linked_siblings_is_atomic() {
    let (mut d, source, copy) = extraction_fixture(false);
    let copy_entity = entity_in_group(&d, copy).0;
    fn remove_child(nodes: &mut [Node], id: NodeId) {
        for n in nodes {
            match &mut n.kind {
                NodeKind::Entity(e) if n.id == id => {
                    e.children.pop();
                }
                NodeKind::Group(g) => remove_child(&mut g.children, id),
                _ => {}
            }
        }
    }
    remove_child(&mut d.tree.world.layers[0].children, copy_entity);
    d.open_group = Some(source);
    d.selection = entity_in_group(&d, source)
        .1
        .children
        .iter()
        .map(|n| n.id)
        .collect();
    let before = d.to_map_text();
    let history = d.history.undo_len();
    assert!(d.extract_linked_groups().is_none());
    assert_eq!(d.to_map_text(), before);
    assert_eq!(d.history.undo_len(), history);
}

#[test]
fn selection_contract_extracted_partial_entity_syncs_only_its_new_link_set() {
    let (mut d, source, copy) = extraction_fixture(false);
    assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
    d.open_group = Some(source);
    d.selection = [entity_in_group(&d, source).1.children[0].id]
        .into_iter()
        .collect();
    let extracted = d.extract_linked_groups().unwrap();
    let remaining = [group_bounds(&d, source), group_bounds(&d, copy)];
    let other_before = group_bounds(&d, extracted[1]);
    d.open_group = Some(extracted[0]);
    d.selection = entity_in_group(&d, extracted[0])
        .1
        .children
        .iter()
        .map(|n| n.id)
        .collect();
    let before = d.to_map_text();
    assert!(d.translate_selection(Vec3d::new(0., 0., 32.)));
    assert_eq!(
        [group_bounds(&d, source), group_bounds(&d, copy)],
        remaining
    );
    for (was, now) in other_before.iter().zip(group_bounds(&d, extracted[1])) {
        assert!(geometry_math::vec::length(now.min - was.min - Vec3d::new(0., 0., 32.)) < 1e-8);
        assert!(geometry_math::vec::length(now.max - was.max - Vec3d::new(0., 0., 32.)) < 1e-8);
    }
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_brush_entity_copy_and_paste_keep_explicit_origin_like_trenchbroom() {
    for paste in [false, true] {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let owner = entity(&mut d, &ids[..2]);
        d.set_entity_property(owner, "origin", "16 16 16");
        d.group_selection("Brush assembly").unwrap();
        let before = d.to_map_text();
        let old_bounds = d.selection_bounds().unwrap();
        if paste {
            let clipboard = d.copy_selection().unwrap();
            assert!(d.paste_at(&clipboard, Some(Vec3d::new(512., 256., 128.))) > 0);
        } else {
            assert!(d.duplicate_selection_by(Vec3d::new(128., 0., 0.)) > 0);
        }
        assert_ne!(d.selection_bounds().unwrap(), old_bounds);
        assert_eq!(d.selected_entities().len(), 1);
        assert_eq!(
            d.selected_entities()[0].1.origin(),
            Some(Vec3d::new(16., 16., 16.))
        );
        assert_ne!(d.selected_entities()[0].0, owner);
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_linked_brush_entity_keeps_origin_and_does_not_invent_angle_during_sync() {
    let (mut d, source, copy) = extraction_fixture(true);
    assert_eq!(
        entity_in_group(&d, source).1.origin(),
        Some(Vec3d::new(16., 16., 16.))
    );
    assert_eq!(
        entity_in_group(&d, copy).1.origin(),
        Some(Vec3d::new(16., 16., 16.))
    );
    assert!(d.rotate_selection_about(Vec3d::zero(), Vec3d::new(0., 0., 1.), 90.));
    d.open_group = Some(source);
    let owner = entity_in_group(&d, source).0;
    let before = d.to_map_text();
    assert!(d.set_entity_property(owner, "speed", "123"));
    let other = entity_in_group(&d, copy).1;
    assert_eq!(other.origin(), Some(Vec3d::new(16., 16., 16.)));
    assert_eq!(other.property("speed"), Some("123"));
    assert_eq!(other.property("angle"), None);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_point_entity_origin_still_moves_during_translate_copy_and_paste() {
    for operation in 0..3 {
        let mut d = Document::new(Default::default());
        d.create_point_entity("info_player_start", Vec3d::new(16., 16., 16.));
        let before = d.to_map_text();
        let delta = Vec3d::new(128., 0., 0.);
        match operation {
            0 => {
                assert!(d.translate_selection(delta));
            }
            1 => {
                assert!(d.duplicate_selection_by(delta) > 0);
            }
            _ => {
                let clipboard = d.copy_selection().unwrap();
                assert!(d.paste_at(&clipboard, Some(Vec3d::new(512., 256., 128.))) > 0);
            }
        }
        let origin = d.selected_entities()[0].1.origin().unwrap();
        assert_ne!(origin, Vec3d::new(16., 16., 16.));
        if operation < 2 {
            assert_eq!(origin, Vec3d::new(144., 16., 16.));
        }
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_paste_brush_entity_uses_geometry_bounds_and_selects_children_for_next_edit() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "origin", "2048 2048 2048");
    let clipboard = d.copy_selection().unwrap();
    let before = d.to_map_text();
    let source_bounds = d.selection_bounds().unwrap();
    let target = Vec3d::new(512., 256., 128.);
    assert!(d.paste_at(&clipboard, Some(target)) > 0);
    let pasted = d.selected_entities()[0].0;
    assert_ne!(owner, pasted);
    assert_eq!(
        d.selected_entities()[0].1.origin(),
        Some(Vec3d::new(2048., 2048., 2048.))
    );
    let bounds = d
        .selection_bounds()
        .expect("pasted entity includes its editable brushes");
    assert_eq!(
        bounds.center(),
        target,
        "brush entity origin does not alter placement bounds"
    );
    let after_paste = d.to_map_text();
    let delta = Vec3d::new(32., 16., 0.);
    assert!(d.translate_selection(delta));
    let moved = d.selection_bounds().unwrap();
    assert_eq!(moved.min, bounds.min + delta);
    assert_eq!(moved.max, bounds.max + delta);
    assert_eq!(
        d.selected_entities()[0].1.origin(),
        Some(Vec3d::new(2048., 2048., 2048.))
    );
    let original = node::contents_of(d.tree_world(), owner);
    let unchanged = Bbox3d::merge_all(
        original
            .iter()
            .filter_map(|id| d.brush(*id))
            .flat_map(|brush| [brush.bounds().min, brush.bounds().max]),
    )
    .unwrap();
    assert_eq!(unchanged, source_bounds);
    round_trip(&mut d, &after_paste);
    d.undo().unwrap();
    d.undo().unwrap();
    assert_eq!(
        d.to_map_text(),
        before,
        "undoing move and paste restores the original map"
    );
}

#[test]
fn selection_contract_duplicate_entity_parts_creates_separate_owner_with_same_properties() {
    for grouped in [false, true] {
        for whole in [false, true] {
            let mut d = scene();
            let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
                .iter()
                .map(|(id, _)| *id)
                .collect();
            let owner = entity(&mut d, &ids[..2]);
            d.set_entity_property(owner, "targetname", "door_a");
            let parent = grouped.then(|| wrap(&mut d, "Container"));
            d.open_group = parent;
            d.selection = ids[..if whole { 2 } else { 1 }].iter().copied().collect();
            let before = d.to_map_text();
            assert!(d.duplicate_selection_by(Vec3d::new(32., 0., 0.)) > 0);
            assert_eq!(node::entities_with_ids(d.tree_world()).len(), 2);
            let copied = d.selected_entities()[0].0;
            assert_ne!(copied, owner);
            assert_eq!(
                d.selected_entities()[0].1.children.len(),
                if whole { 2 } else { 1 }
            );
            assert_eq!(
                d.selected_entities()[0].1.property("targetname"),
                Some("door_a")
            );
            let NodeKind::Entity(original) = &node::find_node(d.tree_world(), owner).unwrap().kind
            else {
                panic!()
            };
            assert_eq!(
                original.children.len(),
                2,
                "duplication leaves the original owner intact"
            );
            if let Some(parent) = parent {
                assert!(node::contents_of(d.tree_world(), parent).contains(&copied));
            }
            round_trip(&mut d, &before);
        }
    }
}

#[test]
fn selection_contract_new_class_on_part_of_entity_preserves_properties_parent_and_remainder() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "targetname", "door_a");
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    d.selection = [ids[0]].into_iter().collect();
    let before = d.to_map_text();
    let new_owner = d.create_brush_entity("func_wall").unwrap();
    assert_ne!(new_owner, owner);
    assert_eq!(
        d.selected_entities()[0].1.property("targetname"),
        Some("door_a")
    );
    assert_eq!(d.classname_of(owner).as_deref(), Some("func_door"));
    assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
    assert!(node::contents_of(d.tree_world(), parent).contains(&new_owner));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_new_class_handles_mixed_entity_and_world_brush_selection_atomically() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    d.selection = ids.iter().copied().collect();
    let before = d.to_map_text();
    let owner = d.create_brush_entity("func_wall").unwrap();
    assert_eq!(node::entities_with_ids(d.tree_world()).len(), 1);
    assert_eq!(d.selected_entities()[0].1.children.len(), 3);
    assert_eq!(d.classname_of(owner).as_deref(), Some("func_wall"));
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_delete_last_entity_child_removes_empty_owners_and_groups() {
    for grouped in [false, true] {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let owner = entity(&mut d, &ids[..1]);
        let parent = if grouped {
            d.selection = [ids[0]].into_iter().collect();
            d.group_selection("Door")
        } else {
            None
        };
        d.open_group = parent;
        d.selection = [ids[0]].into_iter().collect();
        let before = d.to_map_text();
        assert!(d.delete_selection() > 0);
        assert!(node::find_node(d.tree_world(), owner).is_none());
        if let Some(parent) = parent {
            assert!(node::find_node(d.tree_world(), parent).is_none());
            assert_eq!(d.open_group(), None);
        }
        assert_eq!(d.brush_count(), 2);
        round_trip(&mut d, &before);
    }
}

fn overlapping_entity_scene() -> (Document, NodeId, Vec<NodeId>) {
    let mut d = Document::new(Default::default());
    for (min, max) in [
        (Vec3d::zero(), Vec3d::new(64., 64., 64.)),
        (Vec3d::new(32., 0., 0.), Vec3d::new(96., 64., 64.)),
        (Vec3d::new(256., 0., 0.), Vec3d::new(320., 64., 64.)),
    ] {
        let brush =
            map_model::shapes::create_cuboid(&d.world_bounds(), &Bbox3d::new(min, max), "brick")
                .unwrap();
        d.add_brushes(vec![brush]);
    }
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids);
    (d, owner, ids)
}

#[test]
fn selection_contract_csg_merge_keeps_first_entity_owner_and_unselected_sibling() {
    let (mut d, owner, ids) = overlapping_entity_scene();
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    assert!(d.merge_selection());
    let merged = *d.selection_ids().iter().next().unwrap();
    assert_eq!(d.entity_around(merged).unwrap().id, owner);
    assert_eq!(d.entity_around(ids[2]).unwrap().id, owner);
    assert_eq!(d.brush_count(), 2);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_csg_intersection_stays_in_group_and_is_one_undo_step() {
    let (mut d, owner, ids) = overlapping_entity_scene();
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    let layer = d.add_layer("Detail");
    d.tree.world.layers[layer].children = std::mem::take(&mut d.tree.world.layers[0].children);
    d.selection = ids[..2].iter().copied().collect();
    let before = d.to_map_text();
    assert!(d.intersect_selection());
    let result = *d.selection_ids().iter().next().unwrap();
    assert!(
        d.entity_around(result).is_none(),
        "TrenchBroom puts intersections beside the owner entity"
    );
    assert_eq!(node::layer_of(d.tree_world(), result), Some(layer));
    assert!(node::contents_of(d.tree_world(), parent).contains(&result));
    assert_eq!(d.entity_around(ids[2]).unwrap().id, owner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_csg_subtraction_keeps_fragments_under_the_target_owner() {
    let (mut d, owner, ids) = overlapping_entity_scene();
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    let layer = d.add_layer("Detail");
    d.tree.world.layers[layer].children = std::mem::take(&mut d.tree.world.layers[0].children);
    d.selection = [ids[1]].into_iter().collect();
    let before = d.to_map_text();
    assert_eq!(d.subtract_selection(), 1);
    for &id in d.selection_ids() {
        assert_eq!(d.entity_around(id).unwrap().id, owner);
        assert_eq!(node::layer_of(d.tree_world(), id), Some(layer));
    }
    assert_eq!(d.entity_around(ids[2]).unwrap().id, owner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_clip_away_entity_children_removes_empty_owner_without_affecting_siblings() {
    for whole in [false, true] {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let owner = entity(&mut d, &ids[..2]);
        let parent = wrap(&mut d, "Container");
        d.open_group = Some(parent);
        d.selection = ids[..if whole { 2 } else { 1 }].iter().copied().collect();
        let mut clip = crate::clip_tool::ClipTool::new();
        for point in [
            Vec3d::new(1024., 0., 0.),
            Vec3d::new(1024., 64., 0.),
            Vec3d::new(1024., 0., 64.),
        ] {
            assert!(clip.add_point(point, vec![Vec3d::new(1., 0., 0.)]));
        }
        for _ in 0..3 {
            if clip
                .clip_brush(&d.world_bounds(), d.brush(ids[0]).unwrap())
                .is_empty()
            {
                break;
            }
            clip.toggle_side();
        }
        assert!(clip
            .clip_brush(&d.world_bounds(), d.brush(ids[0]).unwrap())
            .is_empty());
        let before = d.to_map_text();
        assert_eq!(d.clip_selection(&clip), if whole { 2 } else { 1 });
        assert!(d.brush(ids[2]).is_some());
        assert_eq!(node::find_node(d.tree_world(), owner).is_none(), whole);
        assert!(node::find_node(d.tree_world(), parent).is_some());
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_disjoint_intersection_removes_operands_in_one_undo_like_trenchbroom() {
    let (mut d, owner, ids) = overlapping_entity_scene();
    d.selection = [ids[0], ids[2]].into_iter().collect();
    let before = d.to_map_text();
    assert!(d.intersect_selection());
    assert_eq!(d.brush_count(), 1);
    assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
    assert!(d.selection_ids().is_empty());
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_paste_entity_part_into_open_group_keeps_owner_properties_and_scope() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let owner = entity(&mut d, &ids[..2]);
    d.set_entity_property(owner, "targetname", "door_a");
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    d.selection = [ids[0]].into_iter().collect();
    let clipboard = d.copy_selection().unwrap();
    let before = d.to_map_text();
    assert_eq!(
        d.paste_at(&clipboard, Some(Vec3d::new(512., 256., 128.))),
        1
    );
    let pasted = d.selected_entities()[0].0;
    assert_ne!(pasted, owner);
    assert_eq!(d.selected_entities()[0].1.children.len(), 1);
    assert_eq!(
        d.selected_entities()[0].1.property("targetname"),
        Some("door_a")
    );
    assert!(node::contents_of(d.tree_world(), parent).contains(&pasted));
    assert_eq!(d.tree.world.layers[0].children.len(), 1);
    assert_eq!(d.entity_around(ids[1]).unwrap().id, owner);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_mixed_partial_edits_undo_redo_and_history_branch_restore_every_state() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    entity(&mut d, &ids[..2]);
    let parent = wrap(&mut d, "Container");
    d.open_group = Some(parent);
    let layer = d.add_layer("Detail");
    d.tree.world.layers[layer].children = std::mem::take(&mut d.tree.world.layers[0].children);
    let mut states = vec![d.to_map_text()];
    d.selection = [ids[0]].into_iter().collect();
    d.create_brush_entity("func_wall").unwrap();
    states.push(d.to_map_text());
    assert!(d.duplicate_selection_by(Vec3d::new(32., 0., 0.)) > 0);
    states.push(d.to_map_text());
    assert!(d.translate_selection(Vec3d::new(0., 32., 0.)));
    states.push(d.to_map_text());
    let clipboard = d.copy_selection().unwrap();
    assert!(d.paste_at(&clipboard, Some(Vec3d::new(512., 256., 128.))) > 0);
    states.push(d.to_map_text());
    let pasted = d.selection.clone();
    assert!(d.delete_selection() > 0);
    states.push(d.to_map_text());
    for expected in states[..states.len() - 1].iter().rev() {
        d.undo().unwrap();
        assert_eq!(&d.to_map_text(), expected);
    }
    for expected in &states[1..] {
        d.redo().unwrap();
        assert_eq!(&d.to_map_text(), expected);
    }
    d.undo().unwrap();
    d.selection = pasted;
    assert!(d.translate_selection(Vec3d::new(0., 0., 32.)));
    assert!(
        d.redo().is_none(),
        "editing an undone state discards the old redo branch"
    );
    assert!(d.tree.world.layers[0].children.is_empty());
    assert!(d
        .selection
        .iter()
        .all(|id| node::layer_of(d.tree_world(), *id) == Some(layer)));
}

fn named_entity_in_group<'a>(
    d: &'a Document,
    group: NodeId,
    name: &str,
) -> (NodeId, &'a EntityNode) {
    let contents = node::contents_of(d.tree_world(), group);
    node::entities_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, entity)| contents.contains(id) && entity.property("targetname") == Some(name))
        .unwrap()
}

#[test]
fn selection_contract_linked_structural_edits_preserve_protection_on_unselected_neighbor() {
    for operation in 0..3 {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let a = entity(&mut d, &ids[..2]);
        d.set_entity_property(a, "targetname", "A");
        d.set_entity_property(a, "speed", "100");
        let b = entity(&mut d, &ids[2..]);
        d.set_entity_property(b, "targetname", "B");
        d.set_entity_property(b, "speed", "100");
        let source = wrap(&mut d, "Assembly");
        d.select_all();
        let copy = d.create_linked_duplicate(128.).unwrap();
        let copy_b = named_entity_in_group(&d, copy, "B").0;
        d.set_entity_property_protected_on(&[copy_b], "speed", true);
        d.set_entity_property(copy_b, "speed", "900");
        d.open_group = Some(source);
        let children: Vec<_> = named_entity_in_group(&d, source, "A")
            .1
            .children
            .iter()
            .map(|n| n.id)
            .collect();
        d.selection = if operation == 0 {
            [children[0]].into_iter().collect()
        } else {
            children.into_iter().collect()
        };
        let before = d.to_map_text();
        match operation {
            0 => {
                assert!(d.duplicate_selection_by(Vec3d::new(32., 0., 0.)) > 0);
            }
            1 => {
                assert!(d.delete_selection() > 0);
            }
            _ => {
                d.create_brush_entity("func_wall").unwrap();
            }
        }
        let (_, b) = named_entity_in_group(&d, copy, "B");
        assert_eq!(b.property("speed"), Some("900"));
        assert_eq!(b.protected_properties(), vec!["speed"]);
        let contents = node::contents_of(d.tree_world(), copy);
        for (_, entity) in node::entities_with_ids(d.tree_world())
            .into_iter()
            .filter(|(id, _)| contents.contains(id))
        {
            if entity.property("targetname") != Some("B") {
                assert!(!entity
                    .protected_properties()
                    .iter()
                    .any(|key| key == "speed"));
            }
        }
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_subtraction_leaves_locked_hidden_and_individually_hidden_targets_unchanged() {
    for mode in 0..3 {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        d.selection = [ids[1]].into_iter().collect();
        assert!(d.translate_selection(Vec3d::new(-96., 0., 0.)));
        let original = d.brush(ids[0]).unwrap().clone();
        let layer = d.add_layer("Protected");
        let at = d.tree.world.layers[0]
            .children
            .iter()
            .position(|n| n.id == ids[0])
            .unwrap();
        let target = d.tree.world.layers[0].children.remove(at);
        d.tree.world.layers[layer].children.push(target);
        match mode {
            0 => {
                d.set_layer_locked(layer, true);
            }
            1 => {
                d.set_layer_hidden(layer, true);
            }
            _ => {
                d.selection = [ids[0]].into_iter().collect();
                d.hide_selection();
            }
        }
        d.selection = [ids[1]].into_iter().collect();
        let before = d.to_map_text();
        assert_eq!(
            d.subtract_selection(),
            0,
            "protected targets are excluded from CSG"
        );
        assert_eq!(
            d.brush(ids[0]).unwrap().vertex_positions(),
            original.vertex_positions()
        );
        assert!(
            d.brush(ids[1]).is_none(),
            "the cutter is consumed even if no editable target is touched"
        );
        round_trip(&mut d, &before);
    }
}

#[test]
fn selection_contract_subtraction_does_not_change_objects_outside_the_open_group() {
    let mut d = scene();
    let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
        .iter()
        .map(|(id, _)| *id)
        .collect();
    d.selection = [ids[1]].into_iter().collect();
    assert!(d.translate_selection(Vec3d::new(-96., 0., 0.)));
    let parent = d.group_selection("Cutters").unwrap();
    d.open_group = Some(parent);
    d.selection = [ids[1]].into_iter().collect();
    let before = d.to_map_text();
    let old = d.brush(ids[0]).unwrap().vertex_positions();
    assert_eq!(d.subtract_selection(), 0);
    assert_eq!(d.brush(ids[0]).unwrap().vertex_positions(), old);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_regular_duplicate_keeps_linked_group_membership_and_peer_ids() {
    let mut d = scene();
    let source = wrap(&mut d, "Assembly");
    d.select_all();
    let copy = d.create_linked_duplicate(128.).unwrap();
    let old_ids = node::contents_of(d.tree_world(), source);
    let old_bounds = group_bounds(&d, source);
    let before = d.to_map_text();
    assert!(d.duplicate_selection_by(Vec3d::new(64., 0., 0.)) > 0);
    let next = node::groups_with_ids(d.tree_world())
        .into_iter()
        .find(|(id, _)| *id != source && *id != copy)
        .unwrap()
        .0;
    let links: HashSet<_> = node::groups_with_ids(d.tree_world())
        .into_iter()
        .map(|(_, group)| group.linked_group_id.clone())
        .collect();
    assert_eq!(links.len(), 1);
    assert!(!links.contains(&None));
    assert_eq!(node::contents_of(d.tree_world(), source), old_ids);
    assert_eq!(group_bounds(&d, source), old_bounds);
    let NodeKind::Group(group) = &node::find_node(d.tree_world(), next).unwrap().kind else {
        panic!()
    };
    let placement = parse_transformation(group.transformation.as_deref().unwrap()).unwrap();
    assert_eq!(placement * Vec3d::zero(), Vec3d::new(192., 0., 0.));
    round_trip(&mut d, &before);
    d.open_group = Some(next);
    d.selection = [node::contents_of(d.tree_world(), next)[0]]
        .into_iter()
        .collect();
    let before = d.to_map_text();
    assert!(d.translate_selection(Vec3d::new(0., 0., 16.)));
    let now = group_bounds(&d, source);
    assert!((now[0].min.z() - old_bounds[0].min.z() - 16.).abs() < 1e-8);
    assert_eq!(now[1..], old_bounds[1..]);
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_unlinked_array_of_linked_group_keeps_copies_independent() {
    let mut d = scene();
    wrap(&mut d, "Assembly");
    d.select_all();
    d.create_linked_duplicate(128.).unwrap();
    let before = d.to_map_text();
    let settings = crate::document::array::ArrayParameters {
        count: [3, 1, 1],
        linked: false,
        ..Default::default()
    };
    assert_eq!(d.begin_array_preview(settings), Ok(2));
    d.finish_array_preview();
    let groups = node::groups_with_ids(d.tree_world());
    assert_eq!(groups.len(), 4);
    assert_eq!(
        groups
            .iter()
            .filter(|(_, g)| g.linked_group_id.is_some())
            .count(),
        2
    );
    round_trip(&mut d, &before);
}

#[test]
fn selection_contract_csg_refuses_protected_operands_as_a_whole() {
    for operation in 0..3 {
        let mut d = scene();
        let ids: Vec<_> = node::brushes_with_ids(d.tree_world())
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let layer = d.add_layer("Protected");
        let target = d.tree.world.layers[0].children.remove(0);
        d.tree.world.layers[layer].children.push(target);
        d.set_layer_locked(layer, true);
        d.selection = ids[..2].iter().copied().collect();
        let before = d.to_map_text();
        let history = d.history.undo_len();
        match operation {
            0 => assert!(!d.merge_selection()),
            1 => assert!(!d.intersect_selection()),
            _ => assert_eq!(d.subtract_selection(), 0),
        }
        assert_eq!(d.to_map_text(), before);
        assert_eq!(d.history.undo_len(), history);
    }
}
