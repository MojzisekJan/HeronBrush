//! A broad phase for pointer rays. Cache paths into the tree, never geometry copies.
//! A content change invalidates all paths. Selection and section changes do not.
use super::*;
use geometry_math::intersection::intersect_ray_bbox;
use smallvec::SmallVec;

const LEAF: usize = 12;

// Keep modest rays inline. The resolved list owns its bounds so that the
// RefCell borrow ends before the caller starts visiting hits.
type Candidates<'a> = SmallVec<[(&'a Node, usize, Bbox3d); 8]>;

struct Entry {
    bounds: Bbox3d,
    layer: usize,
    path: std::ops::Range<usize>,
    ordinal: usize,
}

struct Branch {
    bounds: Bbox3d,
    range: std::ops::Range<usize>,
    // Depth-first layout. On a miss skip the whole subtree.
    end: usize,
}

#[derive(Default)]
pub(super) struct Index {
    revision: Option<u64>,
    entries: Vec<Entry>,
    paths: Vec<usize>,
    branches: Vec<Branch>,
    indexed: usize,
}

fn children(node: &Node) -> &[Node] {
    match &node.kind {
        NodeKind::Layer(n) => &n.children,
        NodeKind::Group(n) => &n.children,
        NodeKind::Entity(n) => &n.children,
        _ => &[],
    }
}

impl Index {
    fn gather(&mut self, doc: &Document, nodes: &[Node], layer: usize, path: &mut Vec<usize>) {
        for (i, node) in nodes.iter().enumerate() {
            path.push(i);
            let bounds = match &node.kind {
                NodeKind::Brush(b) => Some(b.bounds()),
                NodeKind::Entity(e) if !e.is_brush_entity() => {
                    doc.entity_box_of(node.id, e).map(|b| b.bounds)
                }
                NodeKind::Patch(p) => {
                    Bbox3d::merge_all(p.control_points.iter().map(|p| p.position))
                }
                _ => None,
            };
            if let Some(bounds) = bounds {
                let start = self.paths.len();
                self.paths.extend_from_slice(path);
                self.entries.push(Entry {
                    bounds,
                    layer,
                    path: start..self.paths.len(),
                    ordinal: self.entries.len(),
                });
            } else {
                self.gather(doc, children(node), layer, path);
            }
            path.pop();
        }
    }

    fn partition(&mut self, range: std::ops::Range<usize>) {
        let bounds = self.entries[range.clone()]
            .iter()
            .map(|e| e.bounds)
            .reduce(|a, b| a.merged(&b))
            .unwrap();
        let at = self.branches.len();
        let leaf = range.len() <= LEAF;
        self.branches.push(Branch {
            bounds,
            range: if leaf { range.clone() } else { 0..0 },
            end: 0,
        });
        if !leaf {
            let size = bounds.size();
            let axis = (0..3).max_by(|&a, &b| size[a].total_cmp(&size[b])).unwrap();
            let mid = range.len() / 2;
            let center = |e: &Entry| e.bounds.min[axis] + e.bounds.max[axis];
            self.entries[range.clone()]
                .select_nth_unstable_by(mid, |a, b| center(a).total_cmp(&center(b)));
            self.partition(range.start..range.start + mid);
            self.partition(range.start + mid..range.end);
        }
        self.branches[at].end = self.branches.len();
    }

    fn candidates<'a>(&'a self, ray: &Ray3d) -> SmallVec<[&'a Entry; 8]> {
        // For an axis-aligned unit ray the other two coordinates never
        // change. It hits if they are in bounds and the box is not wholly
        // behind the origin. Keep the general test for oblique rays.
        let axes = match ray.direction.v {
            [1.0 | -1.0, 0.0, 0.0] => Some((1, 2, 0)),
            [0.0, 1.0 | -1.0, 0.0] => Some((0, 2, 1)),
            [0.0, 0.0, 1.0 | -1.0] => Some((0, 1, 2)),
            _ => None,
        };
        if let Some((u, v, w)) = axes.filter(|_| ray.origin.v.iter().all(|x| x.is_finite())) {
            let p = ray.origin;
            let positive = ray.direction[w] > 0.0;
            return self.hits_where(|b| {
                p[u] >= b.min[u]
                    && p[u] <= b.max[u]
                    && p[v] >= b.min[v]
                    && p[v] <= b.max[v]
                    && if positive {
                        p[w] <= b.max[w]
                    } else {
                        p[w] >= b.min[w]
                    }
            });
        }
        let parallel = (0..3).filter(|&i| ray.direction[i] == 0.0);
        self.hits_where(|b| {
            if parallel
                .clone()
                .any(|i| ray.origin[i] < b.min[i] || ray.origin[i] > b.max[i])
            {
                return false;
            }
            b.contains_point(ray.origin) || intersect_ray_bbox(ray, b).is_some()
        })
    }

    fn hits_where<'a>(&'a self, intersects: impl Fn(&Bbox3d) -> bool) -> SmallVec<[&'a Entry; 8]> {
        let mut hits = SmallVec::<[&Entry; 8]>::new();
        let mut check =
            |entries: &'a [Entry]| hits.extend(entries.iter().filter(|e| intersects(&e.bounds)));
        if self.branches.is_empty() {
            check(&self.entries);
        } else {
            let mut i = 0;
            while i < self.branches.len() {
                let branch = &self.branches[i];
                if intersects(&branch.bounds) {
                    check(&self.entries[branch.range.clone()]);
                    i += 1;
                } else {
                    i = branch.end;
                }
            }
            check(&self.entries[self.indexed..]);
            // Stable ties matter when drilling through coplanar faces.
            hits.sort_unstable_by_key(|e| e.ordinal);
        }
        hits
    }
}

impl Document {
    pub(super) fn pick_candidates(&self, ray: &Ray3d) -> Candidates<'_> {
        let mut index = self.pick_index.borrow_mut();
        let revision = self.content_revision();
        if index.revision != Some(revision) {
            index.entries.clear();
            index.paths.clear();
            index.branches.clear();
            let mut path = Vec::new();
            for (layer, root) in self.tree.world.layers.iter().enumerate() {
                index.gather(self, &root.children, layer, &mut path);
            }
            index.revision = Some(revision);
            index.indexed = 0;
        } else {
            // Build at most one small subtree per ray. A single edit or a large
            // map should never make a pointer move rebuild the entire hierarchy.
            let start = index.indexed;
            let len = index.entries.len();
            if len >= 128 && start < len {
                let end = (start + 256).min(len);
                index.partition(start..end);
                index.indexed = end;
            }
        }
        let hits = index.candidates(ray);
        let mut resolved = Candidates::with_capacity(hits.len());
        resolved.extend(hits.iter().filter_map(|entry| {
            let mut nodes = self.tree.world.layers.get(entry.layer)?.children.as_slice();
            let path = &index.paths[entry.path.clone()];
            for &i in &path[..path.len() - 1] {
                nodes = children(nodes.get(i)?);
            }
            Some((nodes.get(*path.last()?)?, entry.layer, entry.bounds))
        }));
        resolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geometry_math::intersection::intersect_ray_bbox;

    #[test]
    fn axial_candidates_match_box_test_on_both_sides_and_at_boundaries() {
        let bounds = Bbox3d::from_scalars(-1., 1.);
        let mut index = Index::default();
        index.entries.push(Entry {
            bounds,
            layer: 0,
            path: 0..1,
            ordinal: 0,
        });
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let mut direction = Vec3d::new(0., -0., 0.);
                direction[axis] = sign;
                let coordinates = [-2., -1., 0., 1., 2.];
                for x in coordinates {
                    for y in coordinates {
                        for z in coordinates {
                            let ray = Ray3d::new(Vec3d::new(x, y, z), direction);
                            assert_eq!(
                                !index.candidates(&ray).is_empty(),
                                intersect_ray_bbox(&ray, &bounds).is_some(),
                                "{ray:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn overlapping_candidates_keep_first_hit_across_inline_capacity() {
        let ray = Ray3d::new(Vec3d::new(1., 1., 128.), Vec3d::new(0., 0., -1.));
        for count in [8, 9, 130] {
            let mut doc = Document::new(Default::default());
            let brush = map_model::shapes::create_cuboid(
                &doc.world_bounds(),
                &Bbox3d::from_scalars(-16., 16.),
                "stone",
            )
            .unwrap();
            doc.add_brushes(vec![brush; count]);
            doc.clear_selection();
            let candidates = doc.pick_candidates(&ray);
            assert_eq!(candidates.len(), count);
            assert_eq!(candidates.spilled(), count > 8);
            // A second query may partition the index while the first result is live.
            assert_eq!(doc.pick(&ray).unwrap().node, candidates[0].0.id);
            assert_eq!(doc.pick_flat(&ray).unwrap().node, candidates[0].0.id);
        }
    }

    #[test]
    fn indexed_rays_keep_tree_order_and_follow_history() {
        let mut doc = Document::new(Default::default());
        let boxes = (0..530)
            .map(|i| {
                let p = Vec3d::new((i % 16) as f64 * 32., (i / 16) as f64 * 32., 0.);
                map_model::shapes::create_cuboid(
                    &doc.world_bounds(),
                    &Bbox3d::new(p, p + Vec3d::one() * 32.),
                    "stone",
                )
                .unwrap()
            })
            .collect();
        doc.add_brushes(boxes);
        doc.clear_selection();
        let rays = [
            Ray3d::new(Vec3d::new(32., 32., 128.), Vec3d::new(0., 0., -1.)),
            Ray3d::new(Vec3d::new(12., 12., 16.), Vec3d::new(1., 0., 0.)),
            Ray3d::new(Vec3d::new(-1., 40., 1.), Vec3d::new(1., 0., 0.)),
            Ray3d::new(Vec3d::new(10., 10., 128.), Vec3d::new(0., 0., -1.)),
            Ray3d::new(Vec3d::new(-5., -5., 8.), Vec3d::new(0., 1., 0.)),
        ];
        let check = |doc: &Document| {
            for ray in rays.iter().cycle().take(10) {
                let hits = doc
                    .pick_candidates(ray)
                    .into_iter()
                    .map(|(node, _, _)| node.id)
                    .collect::<Vec<_>>();
                let expected = node::brushes_with_ids(doc.tree_world())
                    .into_iter()
                    .filter(|(_, brush)| {
                        brush.bounds().contains_point(ray.origin)
                            || intersect_ray_bbox(ray, &brush.bounds()).is_some()
                    })
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>();
                assert_eq!(hits, expected);
            }
            assert!(!doc.pick_index.borrow().branches.is_empty());
        };
        check(&doc);
        let id = doc.pick(&rays[3]).unwrap().node;
        doc.select_only(id);
        assert!(doc.pick_selected_flat(&rays[3]).is_some());
        assert!(doc.translate_selection(Vec3d::new(-64., 0., 0.)));
        check(&doc);
        assert!(doc.pick(&rays[3]).is_none());
        doc.undo().unwrap();
        check(&doc);
        assert_eq!(doc.pick(&rays[3]).unwrap().node, id);
        doc.hide_selection();
        assert!(doc.pick(&rays[3]).is_none());
        doc.show_all();
        doc.redo().unwrap();
        check(&doc);
    }
}
