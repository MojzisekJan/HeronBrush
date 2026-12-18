//! Double-precision construction coordinates shared by measuring and the working plane.
use crate::grid::Grid;
use geometry_math::{
    mat::Mat4x4d,
    ray::Ray3d,
    vec::{self, Vec2d, Vec3d},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkingPlane {
    pub origin: Vec3d,
    pub u: Vec3d,
    pub v: Vec3d,
    pub normal: Vec3d,
}
impl WorkingPlane {
    pub fn from_face(polygon: &[Vec3d], normal: Vec3d) -> Option<Self> {
        let origin = *polygon.first()?;
        if polygon.len() < 3
            || polygon.iter().any(|p| p.v.iter().any(|n| !n.is_finite()))
            || normal.v.iter().any(|n| !n.is_finite())
            || vec::length(normal) < 1e-9
        {
            return None;
        }
        let normal = vec::normalize(normal);
        let edge = polygon[1] - origin;
        let tangent = edge - normal * vec::dot(edge, normal);
        if vec::length(tangent) < 1e-9 {
            return None;
        }
        let u = vec::normalize(tangent);
        Some(Self {
            origin,
            u,
            v: vec::cross(normal, u),
            normal,
        })
    }
    pub fn local(self, point: Vec3d) -> Vec3d {
        let d = point - self.origin;
        Vec3d::new(
            vec::dot(d, self.u),
            vec::dot(d, self.v),
            vec::dot(d, self.normal),
        )
    }
    pub fn world(self, point: Vec3d) -> Vec3d {
        self.origin + self.u * point.x() + self.v * point.y() + self.normal * point.z()
    }
    pub fn snap(self, point: Vec3d, grid: &Grid) -> Vec3d {
        let p = self.local(point);
        self.world(Vec3d::new(
            grid.snap_scalar(p.x()),
            grid.snap_scalar(p.y()),
            0.0,
        ))
    }
    pub fn intersect(self, ray: &Ray3d) -> Option<Vec3d> {
        let denominator = vec::dot(ray.direction, self.normal);
        if denominator.abs() < 1e-8 {
            return None;
        }
        let t = vec::dot(self.origin - ray.origin, self.normal) / denominator;
        (t.is_finite() && t >= 0.0).then(|| ray.origin + ray.direction * t)
    }
    pub fn matrix(self) -> Mat4x4d {
        Mat4x4d::from_columns([
            [self.u.x(), self.u.y(), self.u.z(), 0.0],
            [self.v.x(), self.v.y(), self.v.z(), 0.0],
            [self.normal.x(), self.normal.y(), self.normal.z(), 0.0],
            [self.origin.x(), self.origin.y(), self.origin.z(), 1.0],
        ])
    }
    /// A finite grid: fixed line budget even for a fractional grid in a large map.
    pub fn lines(self, step: f64, centre: Vec3d) -> Vec<(Vec3d, Vec3d)> {
        if !step.is_finite() || step <= 0.0 {
            return Vec::new();
        }
        let centre = self.local(centre);
        let x = (centre.x() / step).round() * step;
        let y = (centre.y() / step).round() * step;
        let radius = 16.0 * step;
        (-16..=16)
            .flat_map(|i| {
                let offset = f64::from(i) * step;
                [
                    (
                        self.world(Vec3d::new(x + offset, y - radius, 0.0)),
                        self.world(Vec3d::new(x + offset, y + radius, 0.0)),
                    ),
                    (
                        self.world(Vec3d::new(x - radius, y + offset, 0.0)),
                        self.world(Vec3d::new(x + radius, y + offset, 0.0)),
                    ),
                ]
            })
            .collect()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    Grid,
    Vertex,
    Edge,
}
#[derive(Debug, Clone, Copy)]
pub struct Snap {
    pub point: Vec3d,
    pub kind: SnapKind,
}
/// Screen-space tolerance keeps snapping equally usable near and far away. Prefer
/// vertices to edges; an edge is snapped on its actual 3D segment, not a bounding box.
pub fn snap_geometry(
    pointer: Vec2d,
    fallback: Vec3d,
    edges: &[(Vec3d, Vec3d)],
    project: impl Fn(Vec3d) -> Option<Vec2d>,
    plane: Option<WorkingPlane>,
    grid: &Grid,
) -> Snap {
    let mut vertex: Option<(f64, Vec3d)> = None;
    let mut edge: Option<(f64, Vec3d)> = None;
    for &(a, b) in edges {
        if plane.is_some_and(|p| p.local(a).z().abs() > 1e-5 || p.local(b).z().abs() > 1e-5) {
            continue;
        }
        let (Some(sa), Some(sb)) = (project(a), project(b)) else {
            continue;
        };
        for (screen, point) in [(sa, a), (sb, b)] {
            let distance = vec::length(screen - pointer);
            if distance <= 10.0 && vertex.is_none_or(|(d, _)| distance < d) {
                vertex = Some((distance, point));
            }
        }
        // Minimise projected distance along the real segment. Perspective projection
        // is not linear in its world parameter; a short bounded search handles both cameras.
        let segment = sb - sa;
        let length2 = vec::dot(segment, segment);
        if length2 < 1e-12 {
            continue;
        }
        let t = (vec::dot(pointer - sa, segment) / length2).clamp(0.0, 1.0);
        let target = sa + segment * t;
        if vec::length(target - pointer) > 8.0 {
            continue;
        }
        let mut lo = 0.0;
        let mut hi = 1.0;
        for _ in 0..28 {
            let mid = (lo + hi) * 0.5;
            let Some(screen) = project(a + (b - a) * mid) else {
                break;
            };
            if vec::dot(screen - sa, segment) < t * length2 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let point = a + (b - a) * ((lo + hi) * 0.5);
        let distance = vec::length(target - pointer);
        if edge.is_none_or(|(d, _)| distance < d) {
            edge = Some((distance, point));
        }
    }
    if let Some((_, point)) = vertex {
        Snap {
            point,
            kind: SnapKind::Vertex,
        }
    } else if let Some((_, point)) = edge {
        Snap {
            point,
            kind: SnapKind::Edge,
        }
    } else {
        Snap {
            point: plane.map_or_else(|| grid.snap_point(fallback), |p| p.snap(fallback, grid)),
            kind: SnapKind::Grid,
        }
    }
}
#[derive(Debug, Default, Clone)]
pub struct Measurement {
    pub points: Vec<Vec3d>,
    pub hover: Option<Snap>,
}
impl Measurement {
    pub fn click(&mut self, point: Vec3d) {
        if self.points.len() == 3 {
            self.points.clear();
        }
        self.points.push(point);
    }
    pub fn displayed(&self) -> Vec<Vec3d> {
        let mut p = self.points.clone();
        if p.len() < 3 {
            if let Some(hover) = self.hover {
                p.push(hover.point);
            }
        }
        p
    }
    pub fn label(&self) -> String {
        let p = self.displayed();
        if p.len() < 2 {
            return String::new();
        }
        let d = p[1] - p[0];
        let mut label = format!(
            "{:.3}   ΔX {:.3}   ΔY {:.3}   ΔZ {:.3}",
            vec::length(d),
            d.x(),
            d.y(),
            d.z()
        );
        if p.len() == 3 {
            if let Some(angle) = angle(p[0], p[1], p[2]) {
                label.push_str(&format!("   ∠ {:.2}°", angle));
            }
        }
        label
    }
}
pub fn angle(a: Vec3d, vertex: Vec3d, b: Vec3d) -> Option<f64> {
    let (a, b) = (a - vertex, b - vertex);
    let product = vec::length(a) * vec::length(b);
    (product > 1e-12 && product.is_finite()).then(|| {
        (vec::dot(a, b) / product)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
    })
}
/// Construct in plane coordinates, then validate the entire result in world space
/// before adding anything to the document. Failure cannot insert a partial shape.
pub fn plane_brushes(
    plane: WorkingPlane,
    document: &crate::document::Document,
    bounds: &geometry_math::bbox::Bbox3d,
    parameters: &crate::shape_tool::ShapeParameters,
) -> Result<Vec<map_model::brush::Brush>, String> {
    use geometry_math::bbox::Bbox3d;
    let world = document.world_bounds();
    let extent = world
        .max
        .v
        .iter()
        .chain(world.min.v.iter())
        .fold(0.0_f64, |a, b| a.max(b.abs()));
    let local_world = Bbox3d::new(Vec3d::fill(-extent * 4.0), Vec3d::fill(extent * 4.0));
    crate::shape_tool::create_brushes(
        &local_world,
        bounds,
        parameters,
        document.current_material(),
    )
    .map_err(|e| e.to_string())?
    .iter()
    .map(|b| {
        b.transform(&world, &plane.matrix())
            .map_err(|e| e.to_string())
    })
    .collect()
}
/// A selection move records only the final delta; cancellation also removes a copy.
pub struct PlaneMove {
    mark: usize,
    duplicate: bool,
    started: bool,
    applied: Vec3d,
    selection: crate::document::SelectionSnapshot,
}
impl PlaneMove {
    pub fn new(document: &crate::document::Document, duplicate: bool) -> Self {
        Self {
            mark: document.edit_mark(),
            duplicate,
            started: false,
            applied: Vec3d::zero(),
            selection: document.selection_snapshot(),
        }
    }
    pub fn update(&mut self, document: &mut crate::document::Document, delta: Vec3d) {
        if delta == self.applied || delta.v.iter().any(|v| !v.is_finite()) {
            return;
        }
        if !self.started {
            document.begin_transaction();
            self.started = true;
        }
        document.rollback_transaction();
        if delta == Vec3d::zero() || document.translate_selection(delta) {
            self.applied = delta;
        } else {
            document.translate_selection(self.applied);
        }
    }
    pub fn finish(self, document: &mut crate::document::Document) {
        if self.started {
            if self.duplicate {
                // Preview by moving the source inside a transaction. Create the copy
                // only on release, so Escape preserves both undo and redo history.
                document.cancel_transaction();
                document.restore_selection(&self.selection);
                if self.applied != Vec3d::zero() {
                    document.duplicate_selection_by(self.applied);
                }
            } else {
                document.commit_transaction();
                document.fold_edits_since(self.mark);
            }
        }
    }
    pub fn cancel(self, document: &mut crate::document::Document) {
        if self.started {
            document.cancel_transaction();
            document.restore_selection(&self.selection);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn plane() -> WorkingPlane {
        WorkingPlane::from_face(
            &[
                Vec3d::new(4., 2., 1.),
                Vec3d::new(5., 2., 2.),
                Vec3d::new(5., 4., 2.),
            ],
            Vec3d::new(-1., 0., 1.),
        )
        .unwrap()
    }
    fn document() -> crate::document::Document {
        let mut d = crate::document::Document::new(Default::default());
        let b = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &geometry_math::bbox::Bbox3d::new(Vec3d::zero(), Vec3d::fill(16.)),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![b]);
        d
    }
    fn count(d: &crate::document::Document) -> usize {
        map_model::node::brushes_with_ids(d.tree_world()).len()
    }
    #[test]
    fn copied_plane_move_never_multiplies_during_drag_and_undoes_once() {
        let mut d = document();
        let mark = d.edit_mark();
        let before = d.selection_bounds().unwrap();
        let mut movement = PlaneMove::new(&d, true);
        for n in 1..10 {
            movement.update(&mut d, Vec3d::new(n as f64 * 4., 0., 0.));
            assert_eq!(count(&d), 1);
        }
        movement.finish(&mut d);
        assert_eq!(d.edit_mark(), mark + 1);
        assert_eq!(count(&d), 2);
        d.undo();
        assert_eq!(count(&d), 1);
        assert_eq!(
            map_model::node::brushes_with_ids(d.tree_world())[0]
                .1
                .bounds(),
            before
        );
        d.redo();
        assert_eq!(count(&d), 2);
    }
    #[test]
    fn cancelled_copy_keeps_previous_redo() {
        let mut d = document();
        d.translate_selection(Vec3d::new(16., 0., 0.));
        d.undo();
        d.select_all();
        let mut movement = PlaneMove::new(&d, true);
        movement.update(&mut d, Vec3d::new(32., 0., 0.));
        movement.cancel(&mut d);
        assert!(d.redo().is_some());
        assert_eq!(count(&d), 1);
        let actual = map_model::node::brushes_with_ids(d.tree_world())[0]
            .1
            .bounds()
            .min;
        assert!(vec::length(actual - Vec3d::new(16., 0., 0.)) < 1e-9);
    }
    #[test]
    fn cancel_removes_copy_and_restores_selection() {
        let mut d = document();
        let before = d.selection_bounds();
        let mark = d.edit_mark();
        let mut movement = PlaneMove::new(&d, true);
        movement.update(&mut d, Vec3d::new(32., 0., 0.));
        movement.cancel(&mut d);
        assert_eq!(count(&d), 1);
        assert_eq!(d.selection_bounds(), before);
        assert_eq!(d.edit_mark(), mark);
    }
    #[test]
    fn plane_move_is_total_not_accumulated_and_noop_is_not_an_edit() {
        let mut d = document();
        let before = d.selection_bounds().unwrap();
        let mark = d.edit_mark();
        let mut movement = PlaneMove::new(&d, false);
        movement.update(&mut d, Vec3d::zero());
        movement.finish(&mut d);
        assert_eq!(d.edit_mark(), mark);
        let mut movement = PlaneMove::new(&d, false);
        movement.update(&mut d, Vec3d::new(4., 0., 0.));
        movement.update(&mut d, Vec3d::new(8., 0., 0.));
        movement.finish(&mut d);
        assert_eq!(
            d.selection_bounds().unwrap().min,
            before.min + Vec3d::new(8., 0., 0.)
        );
        d.undo();
        assert_eq!(d.selection_bounds(), Some(before));
    }
    #[test]
    fn plane_brushes_are_valid_rotated_solids_and_insert_as_one_edit() {
        let mut d = document();
        let p = plane();
        let bounds = geometry_math::bbox::Bbox3d::new(Vec3d::zero(), Vec3d::new(32., 16., 8.));
        let brushes = plane_brushes(p, &d, &bounds, &Default::default()).unwrap();
        for b in &brushes {
            for v in b.vertex_positions() {
                let local = p.local(v);
                assert!(local.x() >= -1e-8 && local.x() <= 32. + 1e-8);
                assert!(local.z() >= -1e-8 && local.z() <= 8. + 1e-8);
            }
        }
        let mark = d.edit_mark();
        d.add_brushes(brushes);
        assert_eq!(d.edit_mark(), mark + 1);
        d.undo();
        assert_eq!(count(&d), 1);
        let outside = WorkingPlane {
            origin: Vec3d::fill(1e8),
            ..p
        };
        assert!(plane_brushes(outside, &d, &bounds, &Default::default()).is_err());
    }
    #[test]
    fn invalid_plane_inputs_are_rejected() {
        assert!(WorkingPlane::from_face(&[], Vec3d::new(0., 0., 1.)).is_none());
        assert!(WorkingPlane::from_face(&[Vec3d::zero(); 3], Vec3d::new(0., 0., 1.)).is_none());
        assert!(
            WorkingPlane::from_face(&[Vec3d::fill(f64::NAN); 3], Vec3d::new(0., 0., 1.)).is_none()
        );
    }
    #[test]
    fn tilted_grid_stays_in_plane_and_roundtrips() {
        let p = plane();
        let local = Vec3d::new(2.2, 7.8, 0.);
        assert!(vec::length(p.local(p.world(local)) - local) < 1e-12);
        let snap = p.snap(p.world(local), &Grid::new(2));
        assert!(vec::length(p.local(snap) - Vec3d::new(4., 8., 0.)) < 1e-10);
        for (a, b) in p.lines(4., snap) {
            assert!(p.local(a).z().abs() < 1e-10);
            assert!(p.local(b).z().abs() < 1e-10);
        }
        assert_eq!(p.lines(1e-6, snap).len(), 66);
    }
    #[test]
    fn parallel_and_backward_rays_do_not_jump() {
        let p = plane();
        assert!(p.intersect(&Ray3d::new(p.origin + p.normal, p.u)).is_none());
        assert!(p
            .intersect(&Ray3d::new(p.origin + p.normal, p.normal))
            .is_none());
        assert!(
            vec::length(
                p.intersect(&Ray3d::new(p.origin + p.normal, -p.normal))
                    .unwrap()
                    - p.origin
            ) < 1e-10
        );
    }
    #[test]
    fn snaps_vertices_then_edges_then_grid() {
        let a = Vec3d::zero();
        let b = Vec3d::new(100., 0., 0.);
        let project = |p: Vec3d| Some(Vec2d::new(p.x(), p.y()));
        let grid = Grid::new(2);
        let pick = |x, y| {
            snap_geometry(
                Vec2d::new(x, y),
                Vec3d::new(x, y, 0.),
                &[(a, b)],
                project,
                None,
                &grid,
            )
        };
        assert_eq!(pick(5., 1.).kind, SnapKind::Vertex);
        let s = pick(50., 3.);
        assert_eq!(s.kind, SnapKind::Edge);
        assert!(vec::length(s.point - Vec3d::new(50., 0., 0.)) < 1e-5);
        assert_eq!(pick(50., 20.).point, Vec3d::new(52., 20., 0.));
    }
    #[test]
    fn angle_and_measurement_restart_are_defined() {
        assert_eq!(
            angle(
                Vec3d::new(1., 0., 0.),
                Vec3d::zero(),
                Vec3d::new(0., 1., 0.)
            ),
            Some(90.)
        );
        assert_eq!(angle(Vec3d::zero(), Vec3d::zero(), Vec3d::zero()), None);
        let mut m = Measurement::default();
        for _ in 0..4 {
            m.click(Vec3d::zero());
        }
        assert_eq!(m.points.len(), 1);
    }
}
