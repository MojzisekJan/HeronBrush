//! Visible, nearby references for drag-local orthographic alignment.
use super::*;

impl Document {
    /// Snapshot eligible guide targets once per drag. Hidden objects and other floors
    /// must never attract the selection. Layers only affect preference, not geometry.
    pub fn alignment_guides(
        &self,
        camera: crate::camera2d::Camera2d,
        viewport: (f64, f64),
        filters: &crate::view_filters::ViewFilters,
    ) -> Option<crate::smart_guides::Guides> {
        use crate::smart_guides::{Guides, Target};
        use geometry_math::vec::Vec2d;
        let start = self.selection_bounds()?;
        let depth = camera.plane.depth_axis();
        let low = camera.screen_to_plane(Vec2d::new(-160.0, viewport.1 + 160.0), viewport);
        let high = camera.screen_to_plane(Vec2d::new(viewport.0 + 160.0, -160.0), viewport);
        fn selected_in(nodes: &[Node], selected: &HashSet<NodeId>) -> bool {
            nodes.iter().any(|node| {
                selected.contains(&node.id)
                    || match &node.kind {
                        NodeKind::Layer(l) => selected_in(&l.children, selected),
                        NodeKind::Group(g) => selected_in(&g.children, selected),
                        NodeKind::Entity(e) => selected_in(&e.children, selected),
                        _ => false,
                    }
            })
        }
        // One walk, including large multi-selections. Looking up each selected node's
        // containing layer separately would make pointer-down quadratic.
        let layers: HashSet<usize> = self
            .tree
            .world
            .layers
            .iter()
            .enumerate()
            .filter(|(_, l)| selected_in(&l.children, &self.selection))
            .map(|(i, _)| i)
            .collect();
        let eligible = |id, bounds: Bbox3d| {
            let min = camera.plane.project(bounds.min);
            let max = camera.plane.project(bounds.max);
            !self.is_selected(id)
                && bounds.min[depth] <= start.max[depth] + 1e-6
                && bounds.max[depth] >= start.min[depth] - 1e-6
                && (0..2).all(|a| max[a] >= low[a] && min[a] <= high[a])
        };
        let mut targets = Vec::new();
        if filters.show_brushes && filters.show_edges && !filters.preview_motion {
            let hidden = self.brushes_hidden_by_tags();
            node::visit_brushes(&self.tree.world, |id, brush, layer| {
                let bounds = brush.bounds();
                if self.node_is_drawn(id, layer) && !hidden.contains(&id) && eligible(id, bounds) {
                    // We need only existence, not an allocated edge list. Ignore
                    // redundant source planes just as the renderer does.
                    if !filters.show_export_hidden
                        && !(0..brush.geometry().face_count()).any(|i| {
                            brush
                                .source_face_index(i)
                                .is_some_and(|j| !brush.faces()[j].export_hidden)
                        })
                    {
                        return;
                    }
                    targets.push(Target {
                        id,
                        bounds,
                        same_layer: layers.contains(&layer),
                    });
                }
            });
        }
        if filters.show_point_entities {
            for (id, point, layer) in node::point_entities_by_layer(&self.tree.world) {
                if !self.node_is_drawn(id, layer) {
                    continue;
                }
                let Some(entity) = self.entity_box_of(id, point) else {
                    continue;
                };
                if eligible(entity.node, entity.bounds) {
                    targets.push(Target {
                        id: entity.node,
                        bounds: entity.bounds,
                        same_layer: layers.contains(&layer),
                    });
                }
            }
        }
        Some(Guides::new(self.generation(), camera.plane, start, targets))
    }
}
