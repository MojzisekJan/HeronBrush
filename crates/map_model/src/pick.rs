//! Finding what is under the pointer.
//!
//! Scene picking produces nearest-first ray hits for both orthographic and perspective views.

use geometry_math::abstract_line::AbstractLine;
use geometry_math::intersection;
use geometry_math::ray::Ray3d;
use geometry_math::vec::Vec3d;

use crate::brush::Brush;
use crate::node::{visit_brushes, NodeId, World};

/// Something a ray hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The node that was hit.
    pub node: NodeId,
    /// Which face of that node's brush the ray entered through.
    ///
    /// This is an index into the brush's geometry faces, which is what
    /// [`Brush::geometry_faces`](crate::brush::Brush::geometry_faces) walks.
    pub face: usize,
    /// How far along the ray the hit is.
    pub distance: f64,
    /// Where the hit is, in world space.
    pub point: Vec3d,
}

/// The area of the convex `polygon` seen along `axis`: its shadow on the plane square to
/// that axis.
pub fn projected_area(polygon: &[Vec3d], axis: usize) -> f64 {
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let n = polygon.len();
    (0..n)
        .map(|i| {
            let (a, b) = (polygon[i], polygon[(i + 1) % n]);
            a[u] * b[v] - b[u] * a[v]
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

/// The area of `bounds` seen along `axis`.
pub fn projected_box_area(bounds: &geometry_math::bbox::Bbox3d, axis: usize) -> f64 {
    let size = bounds.size();
    size[(axis + 1) % 3] * size[(axis + 2) % 3]
}

/// Picks one brush, checking its bounds before testing its geometry faces.
/// Callers that already know the brush and its layer need no second tree lookup.
pub fn pick_brush(node: NodeId, brush: &Brush, ray: &Ray3d) -> Option<Hit> {
    BrushPicker::default().pick(node, brush, ray)
}

/// Per-query storage for testing a sequence of brushes against a ray.
/// Larger polygons grow the buffer, which keeps its capacity for later faces.
#[derive(Default)]
pub struct BrushPicker {
    polygon: smallvec::SmallVec<[Vec3d; 8]>,
}

impl BrushPicker {
    /// Like [`pick_brush`], reusing storage across candidate brushes.
    pub fn pick(&mut self, node: NodeId, brush: &Brush, ray: &Ray3d) -> Option<Hit> {
        intersection::intersect_ray_bbox(ray, &brush.bounds())?;
        let mut nearest: Option<(usize, f64)> = None;
        brush.for_each_geometry_face_with(&mut self.polygon, |index, _, polygon| {
            if let Some(distance) = intersection::intersect_ray_polygon(ray, polygon) {
                if nearest.is_none_or(|(_, best)| distance < best) {
                    nearest = Some((index, distance));
                }
            }
        });
        nearest.map(|(face, distance)| Hit {
            node,
            face,
            distance,
            point: ray.point_at_distance(distance),
        })
    }

    /// The area used for flat-view hit ordering. Follow the source face
    /// back to the first matching polygon, as [`Brush::face_polygon`] does.
    pub fn hit_area(&mut self, brush: &Brush, face: usize, axis: usize) -> f64 {
        let Some(id) = brush
            .source_face_index(face)
            .and_then(|i| brush.geometry_face_of(i))
        else {
            return 0.0;
        };
        self.polygon.clear();
        self.polygon
            .extend(brush.geometry().iter_face_positions(id));
        projected_area(&self.polygon, axis)
    }
}

/// Returns everything the given ray hits, nearest first.
///
/// The ray is tested against each brush's bounding box before its faces, since most
/// brushes in a map are nowhere near any given ray.
pub fn pick(world: &World, ray: &Ray3d) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut picker = BrushPicker::default();
    visit_brushes(world, |node, brush, _| {
        if let Some(hit) = picker.pick(node, brush, ray) {
            hits.push(hit);
        }
    });

    hits.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits
}

/// Returns the nearest thing the given ray hits.
#[inline]
pub fn pick_nearest(world: &World, ray: &Ray3d) -> Option<Hit> {
    let mut nearest: Option<Hit> = None;
    let mut picker = BrushPicker::default();
    visit_brushes(world, |node, brush, _| {
        if let Some(hit) = picker.pick(node, brush, ray) {
            // As in the stable sort above, equal hits retain traversal order.
            if nearest.is_none_or(|best| hit.distance < best.distance) {
                nearest = Some(hit);
            }
        }
    });
    nearest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::{create_cylinder, CircleShape};
    use geometry_math::{bbox::Bbox3d, util::Axis};

    #[test]
    fn picker_reuses_spilled_space_without_carrying_over_corners() {
        let ray = Ray3d::new(Vec3d::new(1., 1., 128.), Vec3d::new(0., 0., -1.));
        let mut picker = BrushPicker::default();
        let mut spilled = None;
        for num_sides in [8, 16, 4] {
            let brush = create_cylinder(
                &Bbox3d::from_scalars(-4096., 4096.),
                &Bbox3d::from_scalars(-64., 64.),
                CircleShape::VertexAligned { num_sides },
                Axis::Z,
                "stone",
            )
            .unwrap();
            brush.geometry().check_invariant().unwrap();
            let expected = brush
                .geometry_faces()
                .enumerate()
                .filter_map(|(i, (_, p))| {
                    intersection::intersect_ray_polygon(&ray, &p).map(|d| (i, d))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            let hit = picker.pick(NodeId(1), &brush, &ray).unwrap();
            assert_eq!((hit.face, hit.distance), expected);
            let face = brush
                .face_polygon(brush.source_face_index(hit.face).unwrap())
                .unwrap();
            assert_eq!(face.len(), num_sides);
            assert_eq!(
                picker.hit_area(&brush, hit.face, 2),
                projected_area(&face, 2)
            );
            if let Some(ptr) = spilled {
                assert_eq!(ptr, picker.polygon.as_ptr());
            } else if num_sides == 16 {
                assert!(picker.polygon.spilled());
                spilled = Some(picker.polygon.as_ptr());
            } else {
                assert!(!picker.polygon.spilled());
            }
        }
    }
}
