//! Drag-local spatial index for alignment hints. No document walks during a motion.
use crate::{camera2d::ViewPlane, grid::Grid};
use geometry_math::{
    bbox::Bbox3d,
    vec::{Vec2d, Vec3d},
};
use map_model::node::NodeId;

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub id: NodeId,
    pub bounds: Bbox3d,
    pub same_layer: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Guide {
    pub axis: usize,
    pub position: f64,
    pub target: Target,
    anchor: usize,
}
#[derive(Clone, Debug)]
struct Branch {
    min: Vec2d,
    max: Vec2d,
    range: std::ops::Range<usize>,
    children: Option<[usize; 2]>,
}
/// A snapshot made once at pointer-down; small queries have a fixed work budget even
/// when thousands of brushes occupy exactly the same projected space.
#[derive(Clone, Debug)]
pub struct Guides {
    pub generation: u64,
    pub lines: [Option<Guide>; 2],
    pub start: Bbox3d,
    plane: ViewPlane,
    targets: Vec<Target>,
    branches: Vec<Branch>,
    // Scratch storage belongs to the drag. Finish the last leaf even when it
    // crosses the query budget, preserving the original tie-breaking order.
    hits: Vec<usize>,
    stack: Vec<usize>,
    pub visited: usize,
}
const LEAF: usize = 8;
const HIT_BUDGET: usize = 256;

impl Guides {
    pub fn new(generation: u64, plane: ViewPlane, start: Bbox3d, mut targets: Vec<Target>) -> Self {
        targets
            .retain(|t| (0..3).all(|a| t.bounds.min[a].is_finite() && t.bounds.max[a].is_finite()));
        let mut result = Self {
            generation,
            lines: [None; 2],
            start,
            plane,
            targets,
            branches: Vec::new(),
            hits: Vec::with_capacity(HIT_BUDGET + LEAF - 1),
            stack: Vec::with_capacity(usize::BITS as usize + 1),
            visited: 0,
        };
        if !result.targets.is_empty() {
            result.build(0..result.targets.len());
        }
        result
    }
    fn build(&mut self, range: std::ops::Range<usize>) -> usize {
        let bounds = self.targets[range.clone()]
            .iter()
            .map(|t| t.bounds)
            .reduce(|a, b| a.merged(&b))
            .unwrap();
        let min = self.plane.project(bounds.min);
        let max = self.plane.project(bounds.max);
        let index = self.branches.len();
        self.branches.push(Branch {
            min,
            max,
            range: range.clone(),
            children: None,
        });
        if range.len() > LEAF {
            let axis = usize::from(max[1] - min[1] > max[0] - min[0]);
            let world_axis = self.plane.shown_axes()[axis];
            let mid = range.len() / 2;
            self.targets[range.clone()].select_nth_unstable_by(mid, |a, b| {
                a.bounds.center()[world_axis]
                    .total_cmp(&b.bounds.center()[world_axis])
                    .then(a.id.cmp(&b.id))
            });
            let split = range.start + mid;
            let children = [self.build(range.start..split), self.build(split..range.end)];
            self.branches[index].children = Some(children);
        }
        index
    }
    fn nearby(&mut self, min: Vec2d, max: Vec2d) {
        let result = &mut self.hits;
        let stack = &mut self.stack;
        result.clear();
        stack.clear();
        self.visited = 0;
        if !self.branches.is_empty() {
            stack.push(0);
        }
        let center = (min + max) * 0.5;
        while let Some(index) = stack.pop() {
            self.visited += 1;
            if self.visited > 1024 || result.len() >= HIT_BUDGET {
                break;
            }
            let branch = &self.branches[index];
            if (0..2).any(|a| branch.max[a] < min[a] || branch.min[a] > max[a]) {
                continue;
            }
            if let Some(mut children) = branch.children {
                let distance = |i: usize| {
                    let b = &self.branches[i];
                    let d = (b.min + b.max) * 0.5 - center;
                    d[0] * d[0] + d[1] * d[1]
                };
                if distance(children[0]) < distance(children[1]) {
                    children.swap(0, 1);
                }
                stack.extend(children);
            } else {
                result.extend(branch.range.clone());
            }
        }
    }
    /// Resolve at most one hint per axis. Alt disables hints and snapping; callers
    /// pass the Shift-locked axis so guides cannot introduce motion on the other one.
    pub fn resolve(
        &mut self,
        mut delta: Vec3d,
        zoom: f64,
        grid: Grid,
        snap: bool,
        locked_axis: Option<usize>,
    ) -> Vec3d {
        let zoom = zoom.clamp(0.02, 64.0);
        let moved = Bbox3d::new(self.start.min + delta, self.start.max + delta);
        let reach = Vec2d::new(160.0 / zoom, 160.0 / zoom);
        self.nearby(
            self.plane.project(moved.min) - reach,
            self.plane.project(moved.max) + reach,
        );
        for (axis, world_axis) in self.plane.shown_axes().into_iter().enumerate() {
            let previous = self.lines[axis].take();
            if locked_axis.is_some_and(|a| a != world_axis) {
                continue;
            }
            let anchors = [
                moved.min[world_axis],
                moved.center()[world_axis],
                moved.max[world_axis],
            ];
            let mut best: Option<(f64, Guide)> = None;
            // Retest the previous target even if a crowded query reached its budget.
            let candidates = self
                .hits
                .iter()
                .map(|&i| self.targets[i])
                .chain(previous.map(|g| g.target));
            for target in candidates {
                let other = self.plane.shown_axes()[1 - axis];
                let gap = (target.bounds.min[other] - moved.max[other])
                    .max(moved.min[other] - target.bounds.max[other])
                    .max(0.0)
                    * zoom;
                if gap > 160.0 {
                    continue;
                }
                let positions = [
                    target.bounds.min[world_axis],
                    target.bounds.center()[world_axis],
                    target.bounds.max[world_axis],
                ];
                for (anchor, from) in anchors.into_iter().enumerate() {
                    for position in positions {
                        let sticky = previous.is_some_and(|g| {
                            g.target.id == target.id && g.anchor == anchor && g.position == position
                        });
                        let distance = (position - from).abs() * zoom;
                        if distance > if sticky { 10.0 } else { 6.0 } {
                            continue;
                        }
                        let score =
                            distance + gap * 0.001 + if target.same_layer { 0.0 } else { 0.3 }
                                - if sticky { 4.0 } else { 0.0 };
                        if best.is_none_or(|(s, _)| score < s) {
                            best = Some((
                                score,
                                Guide {
                                    axis,
                                    position,
                                    target,
                                    anchor,
                                },
                            ));
                        }
                    }
                }
            }
            if let Some((_, guide)) = best {
                if snap {
                    let mut candidate = delta;
                    candidate[world_axis] += guide.position - anchors[guide.anchor];
                    // Preserve grid-relative movement, including an off-grid starting offset.
                    let correction = candidate - delta;
                    if (grid.snap_point(correction)[world_axis] - correction[world_axis]).abs()
                        < 1e-6
                    {
                        delta = candidate;
                    }
                }
                self.lines[axis] = Some(guide);
            }
        }
        delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bounds(x: f64, y: f64, z: f64) -> Bbox3d {
        Bbox3d::new(Vec3d::new(x, y, z), Vec3d::new(x + 32., y + 32., z + 32.))
    }
    fn target(id: u64, bounds: Bbox3d) -> Target {
        Target {
            id: NodeId(id),
            bounds,
            same_layer: true,
        }
    }
    fn free_grid() -> Grid {
        let mut g = Grid::default();
        g.set_snap(false);
        g
    }
    #[test]
    fn edges_and_centres_align_in_all_three_views() {
        for plane in [ViewPlane::Top, ViewPlane::Front, ViewPlane::Side] {
            let start = bounds(0., 0., 0.);
            let mut other = start;
            let axes = plane.shown_axes();
            other.min[axes[0]] += 100.;
            other.max[axes[0]] += 100.;
            other.min[axes[1]] += 80.;
            other.max[axes[1]] += 80.;
            let mut guides = Guides::new(1, plane, start, vec![target(1, other)]);
            let asked = plane.unproject(Vec2d::new(66., 0.), 0.);
            let moved = guides.resolve(asked, 1., free_grid(), true, None);
            assert_eq!(moved[axes[0]], 68.); // right edge to left edge
            assert_eq!(moved[plane.depth_axis()], 0.);
            let asked = plane.unproject(Vec2d::new(98., 0.), 0.);
            assert_eq!(
                guides.resolve(asked, 1., free_grid(), true, None)[axes[0]],
                100.
            );
        }
    }
    #[test]
    fn visual_mode_and_grid_priority_never_move_off_grid() {
        let mut guides = Guides::new(
            1,
            ViewPlane::Top,
            bounds(0., 0., 0.),
            vec![target(1, bounds(99., 80., 0.))],
        );
        let asked = Vec3d::new(64., 0., 0.);
        assert_eq!(guides.resolve(asked, 1., free_grid(), false, None), asked);
        assert!(guides.lines[0].is_some());
        assert_eq!(
            guides.resolve(asked, 1., Grid::default(), true, None),
            asked
        );
        assert_eq!(guides.resolve(asked, 1., free_grid(), true, None).x(), 67.);
    }
    #[test]
    fn absolute_grid_snapping_keeps_the_grabbed_points_offset() {
        let mut guides = Guides::new(
            1,
            ViewPlane::Top,
            bounds(0., 0., 0.),
            vec![target(1, bounds(96., 80., 0.))],
        );
        let asked = Vec3d::new(63.5, 0., 0.);
        assert_eq!(
            guides.resolve(asked, 1., Grid::default(), true, None),
            asked
        );
    }

    #[test]
    fn shift_lock_and_zoom_threshold_are_respected() {
        let targets = vec![target(1, bounds(100., 100., 0.))];
        let mut guides = Guides::new(1, ViewPlane::Top, bounds(0., 0., 0.), targets.clone());
        let delta = Vec3d::new(66., 66., 0.);
        assert_eq!(
            guides.resolve(delta, 1., free_grid(), true, Some(0)).y(),
            66.
        );
        assert!(guides.lines[1].is_none());
        let mut guides = Guides::new(1, ViewPlane::Top, bounds(0., 0., 0.), targets);
        assert_eq!(guides.resolve(delta, 4., free_grid(), true, None), delta); // 8 screen pixels away
    }
    #[test]
    fn hysteresis_keeps_a_guide_then_releases_it() {
        let mut guides = Guides::new(
            1,
            ViewPlane::Top,
            bounds(0., 0., 0.),
            vec![target(1, bounds(100., 80., 0.))],
        );
        guides.resolve(Vec3d::new(66., 0., 0.), 1., free_grid(), true, None);
        let line = guides.lines[0].unwrap();
        guides.resolve(Vec3d::new(60., 0., 0.), 1., free_grid(), true, None);
        assert_eq!(guides.lines[0].unwrap().position, line.position);
        guides.resolve(Vec3d::new(50., 0., 0.), 1., free_grid(), true, None);
        assert!(guides.lines[0].is_none());
    }
    #[test]
    fn distant_objects_do_not_offer_alignment() {
        let mut guides = Guides::new(
            1,
            ViewPlane::Top,
            bounds(0., 0., 0.),
            vec![target(1, bounds(100., 10000., 0.))],
        );
        let asked = Vec3d::new(66., 0., 0.);
        assert_eq!(guides.resolve(asked, 1., free_grid(), true, None), asked);
        assert!(guides.lines.iter().all(Option::is_none));
    }
    #[test]
    fn dense_overlapping_scene_has_bounded_query_work() {
        let targets = (0..10000)
            .map(|id| target(id, bounds(100., 80., 0.)))
            .collect();
        let mut guides = Guides::new(1, ViewPlane::Top, bounds(0., 0., 0.), targets);
        guides.resolve(Vec3d::new(66., 0., 0.), 1., free_grid(), true, None);
        let storage = (guides.hits.as_ptr(), guides.stack.as_ptr());
        let expected = guides.hits.clone();
        for _ in 0..10 {
            guides.resolve(Vec3d::new(66., 0., 0.), 1., free_grid(), true, None);
            assert_eq!(storage, (guides.hits.as_ptr(), guides.stack.as_ptr()));
            assert_eq!(guides.hits, expected);
            assert!(guides.hits.len() < HIT_BUDGET + LEAF);
        }
        assert!(guides.visited <= 1025);
        assert!(guides.lines[0].is_some());
    }
    #[test]
    fn document_snapshot_excludes_selected_hidden_other_floors_and_offscreen() {
        use crate::{camera2d::Camera2d, document::Document, view_filters::ViewFilters};
        let mut d = Document::new(Default::default());
        let mut ids = Vec::new();
        for b in [
            bounds(0., 0., 0.),
            bounds(100., 80., 0.),
            bounds(100., 80., 256.),
            bounds(10000., 80., 0.),
            bounds(100., 140., 0.),
        ] {
            d.add_brushes(vec![map_model::shapes::create_cuboid(
                &d.world_bounds(),
                &b,
                "stone",
            )
            .unwrap()]);
            ids.push(*d.selection_ids().iter().next().unwrap());
        }
        d.hide_selection();
        d.select_only(ids[0]);
        let mut camera = Camera2d::new(ViewPlane::Top, 32768.);
        camera.zoom = 1.;
        let guides = d
            .alignment_guides(camera, (800., 600.), &ViewFilters::default())
            .unwrap();
        assert_eq!(guides.targets.len(), 1);
        assert_eq!(guides.targets[0].id, ids[1]);
        let filters = ViewFilters {
            show_brushes: false,
            ..Default::default()
        };
        assert!(d
            .alignment_guides(camera, (800., 600.), &filters)
            .unwrap()
            .targets
            .is_empty());
    }
    /// Explicit, reproducible benchmark: no image files, no GPU and no disk fixtures.
    #[test]
    #[ignore = "manual performance measurement"]
    fn large_map_guide_benchmark() {
        use crate::{camera2d::Camera2d, document::Document, view_filters::ViewFilters};
        let mut d = Document::new(Default::default());
        let mut brushes = Vec::new();
        for y in 0..64 {
            for x in 0..64 {
                brushes.push(
                    map_model::shapes::create_cuboid(
                        &d.world_bounds(),
                        &bounds(x as f64 * 64. - 2048., y as f64 * 64. - 2048., 0.),
                        "stone",
                    )
                    .unwrap(),
                );
            }
        }
        d.add_brushes(brushes);
        let id = map_model::node::brushes_with_ids(d.tree_world())
            .iter()
            .min_by(|a, b| {
                a.1.bounds()
                    .center()
                    .x()
                    .abs()
                    .total_cmp(&b.1.bounds().center().x().abs())
            })
            .unwrap()
            .0;
        d.select_only(id);
        let mut camera = Camera2d::new(ViewPlane::Top, 32768.);
        camera.zoom = 0.2;
        let begin = std::time::Instant::now();
        let mut guides = d
            .alignment_guides(camera, (1200., 900.), &ViewFilters::default())
            .unwrap();
        let build = begin.elapsed();
        let begin = std::time::Instant::now();
        let mut visits = 0;
        for i in 0..2000 {
            let delta = Vec3d::new((i % 300) as f64, (i % 120) as f64, 0.);
            std::hint::black_box(guides.resolve(delta, 0.2, Grid::default(), true, None));
            visits = visits.max(guides.visited);
        }
        eprintln!("4096-brush map: index {:?}, targets {}, mean query {:?}, max visited {}, index bytes ~{}",build,guides.targets.len(),begin.elapsed()/2000,visits,guides.targets.capacity()*std::mem::size_of::<Target>()+guides.branches.capacity()*std::mem::size_of::<Branch>());
        assert!(visits <= 1025);
    }
}
