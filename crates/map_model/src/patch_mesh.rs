//! Turning a Bézier patch into triangles.
//!
//! A patch is a grid of control points, and the surface it describes is made of
//! overlapping 3x3 quadratic Bézier pieces: a 3x3 patch is one piece, a 5x3 is two side by
//! side sharing their middle column, and so on. That is why the format only ever writes
//! odd row and column counts.
//!
//! Nothing here edits a patch. This exists so that a map holding one can be looked at:
//! before it, a patch was read, kept and written back without ever appearing on screen,
//! which makes a map full of them look empty.

use geometry_math::bezier_surface::evaluate_quadratic_bezier_surface;
use geometry_math::vec::{self, Vec2f, Vec3d};

use crate::io::map_reader::Patch;

/// One triangle of a tessellated patch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PatchTriangle {
    /// The corners.
    pub positions: [Vec3d; 3],
    /// Where each corner falls on the material, in texels.
    pub uv: [Vec2f; 3],
    /// The way the triangle faces.
    pub normal: Vec3d,
}

/// How finely each 3x3 piece is cut up, by default.
///
/// A patch is a curve; too few steps and it reads as the flat quadrilaterals it is drawn
/// with rather than as the curve it is.
pub const DEFAULT_SUBDIVISIONS: usize = 6;

/// Turns a patch into triangles.
///
/// Each 3x3 piece uses the patchDef3 steps or, by default, `subdivisions`
/// steps in both directions. Each triangle is
/// emitted once, wound the way the control grid runs. A patch is a surface rather than a
/// solid and has to be seen from both sides, but emitting it twice is not the way: a
/// shadow map and a screen-space normal both assume geometry with an inside, and a
/// surface that faces both ways at once shadows and occludes itself everywhere. The
/// renderer draws it without culling and turns the normal towards the viewer instead.
pub fn tessellate(patch: &Patch, subdivisions: usize) -> Vec<PatchTriangle> {
    // Match scene_export's clamp for explicitly authored patchDef3 steps.
    // The full numbers stay in the patch and round-trip through the writer.
    let [horizontal, vertical] = patch
        .subdivisions
        .map(|pair| pair.map(|n| n.clamp(1, 32) as usize))
        .unwrap_or([subdivisions.max(1); 2]);
    let mut result = Vec::new();
    if patch.rows < 3
        || patch.columns < 3
        || patch.rows.is_multiple_of(2)
        || patch.columns.is_multiple_of(2)
        || patch.rows.checked_mul(patch.columns) != Some(patch.control_points.len())
    {
        return result;
    }

    // One scratch row suffices: after emitting each quad, its lower corners
    // become the upper corners for the next row. Each point is evaluated once.
    let mut above = Vec::new();
    for piece_row in 0..(patch.rows - 1) / 2 {
        for piece_column in 0..(patch.columns - 1) / 2 {
            let at = |r: usize, c: usize| {
                patch.control_points[(piece_row * 2 + r) * patch.columns + piece_column * 2 + c]
            };

            let positions = [
                [at(0, 0).position, at(0, 1).position, at(0, 2).position],
                [at(1, 0).position, at(1, 1).position, at(1, 2).position],
                [at(2, 0).position, at(2, 1).position, at(2, 2).position],
            ];
            // The UV coordinates curve with the surface, so they are interpolated the same
            // way rather than being spread evenly across the piece.
            let uvs = [
                [at(0, 0).uv, at(0, 1).uv, at(0, 2).uv],
                [at(1, 0).uv, at(1, 1).uv, at(1, 2).uv],
                [at(2, 0).uv, at(2, 1).uv, at(2, 2).uv],
            ];

            let point = |u: f64, v: f64| evaluate_quadratic_bezier_surface(&positions, u, v);
            let coord =
                |u: f64, v: f64| evaluate_quadratic_bezier_surface(&uvs, u as f32, v as f32);

            let sample = |column: usize, row: usize| {
                let u = column as f64 / horizontal as f64;
                let v = row as f64 / vertical as f64;
                (point(u, v), coord(u, v))
            };
            above.clear();
            above.extend((0..=horizontal).map(|column| sample(column, 0)));
            for row in 1..=vertical {
                let mut top_left = above[0];
                above[0] = sample(0, row);
                for column in 1..=horizontal {
                    let top_right = above[column];
                    let bottom_left = above[column - 1];
                    let bottom_right = sample(column, row);
                    above[column] = bottom_right;
                    for [a, b, c] in [
                        [top_left, top_right, bottom_right],
                        [top_left, bottom_right, bottom_left],
                    ] {
                        push_triangle(&mut result, [a.0, b.0, c.0], [a.1, b.1, c.1]);
                    }
                    top_left = top_right;
                }
            }
        }
    }

    result
}

/// Adds a triangle, skipping one with no area.
fn push_triangle(out: &mut Vec<PatchTriangle>, positions: [Vec3d; 3], uv: [Vec2f; 3]) {
    let normal = vec::cross(positions[1] - positions[0], positions[2] - positions[0]);
    let length = vec::length(normal);
    if length <= 0.0 {
        // A step of the grid that came out degenerate: at the tip of a cone, say, where
        // several control points meet.
        return;
    }
    let normal = normal / length;

    out.push(PatchTriangle {
        positions,
        uv,
        normal,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::map_reader::PatchControlPoint;

    /// A patch of the given size, flat in the XY plane.
    fn flat_patch(rows: usize, columns: usize) -> Patch {
        let mut control_points = Vec::new();
        for row in 0..rows {
            for column in 0..columns {
                control_points.push(PatchControlPoint {
                    position: Vec3d::new(column as f64 * 32.0, row as f64 * 32.0, 0.0),
                    uv: Vec2f::new(column as f32, row as f32),
                });
            }
        }
        Patch {
            subdivisions: None,
            parameters: [0.; 3],
            // A patch built for a test, which nothing merges.
            id: None,
            material_name: "stone".into(),
            rows,
            columns,
            control_points,
            line: 0,
        }
    }

    /// A 3x3 patch bowed upwards in the middle.
    fn curved_patch() -> Patch {
        let mut patch = flat_patch(3, 3);
        patch.control_points[4].position = Vec3d::new(32.0, 32.0, 64.0);
        patch
    }

    #[test]
    fn a_flat_patch_comes_out_flat() {
        let triangles = tessellate(&flat_patch(3, 3), 4);
        assert!(!triangles.is_empty());
        for triangle in &triangles {
            for corner in triangle.positions {
                geometry_math::assert_approx_eq!(corner.z(), 0.0, 1e-9);
            }
        }
    }

    #[test]
    fn each_triangle_is_emitted_once() {
        // A patch is seen from both sides, but not by drawing it twice: a shadow map and
        // a screen-space normal both assume geometry with an inside, and a surface facing
        // both ways at once shadows and occludes itself everywhere.
        let steps = 2;
        let triangles = tessellate(&flat_patch(3, 3), steps);
        assert_eq!(
            triangles.len(),
            steps * steps * 2,
            "two per cell of the grid"
        );

        // All of them face the same way, since the patch is flat.
        for triangle in &triangles {
            geometry_math::assert_approx_eq!(triangle.normal, triangles[0].normal, 1e-9);
        }
    }

    #[test]
    fn a_larger_patch_is_made_of_more_pieces() {
        // 5x3 is two 3x3 pieces sharing their middle column; 5x5 is four.
        let one = tessellate(&flat_patch(3, 3), 2).len();
        let two = tessellate(&flat_patch(3, 5), 2).len();
        let four = tessellate(&flat_patch(5, 5), 2).len();

        assert_eq!(two, one * 2);
        assert_eq!(four, one * 4);
    }

    #[test]
    fn explicit_steps_follow_the_authored_axes_and_match_the_export_clamp() {
        let mut patch = flat_patch(3, 3);
        patch.subdivisions = Some([4, 6]);
        let mesh = tessellate(&patch, 8);
        assert_eq!(mesh.len(), 48);
        geometry_math::assert_approx_eq!(mesh[0].positions[1], Vec3d::new(16., 0., 0.), 1e-8);
        geometry_math::assert_approx_eq!(mesh[0].positions[2], Vec3d::new(16., 64. / 6., 0.), 1e-8);
        geometry_math::assert_approx_eq!(mesh[1].uv[2], Vec2f::new(0., 2. / 6.), 1e-5);
        patch.subdivisions = Some([0, u32::MAX]);
        assert_eq!(tessellate(&patch, 8).len(), 64);
    }

    #[test]
    fn subdividing_further_makes_more_triangles() {
        let coarse = tessellate(&flat_patch(3, 3), 2).len();
        let fine = tessellate(&flat_patch(3, 3), 4).len();
        // Twice the steps in both directions is four times the cells.
        assert_eq!(fine, coarse * 4);
    }

    #[test]
    fn a_curved_patch_bows_but_stays_inside_its_control_points() {
        let triangles = tessellate(&curved_patch(), 6);
        let highest = triangles
            .iter()
            .flat_map(|triangle| triangle.positions)
            .fold(f64::MIN, |highest, corner| highest.max(corner.z()));

        // It rises, but a quadratic Bézier does not reach its middle control point.
        assert!(highest > 1.0, "the patch did not bow: {highest}");
        assert!(
            highest < 64.0,
            "the patch overshot its control point: {highest}"
        );
    }

    #[test]
    fn the_corners_of_a_patch_are_its_corner_control_points() {
        // The curve passes through the corners exactly, whatever it does in between.
        let patch = curved_patch();
        let triangles = tessellate(&patch, 4);

        for corner in [0usize, 2, 6, 8] {
            let wanted = patch.control_points[corner].position;
            assert!(
                triangles
                    .iter()
                    .flat_map(|triangle| triangle.positions)
                    .any(|point| vec::distance(point, wanted) < 1e-6),
                "the patch does not reach {wanted:?}"
            );
        }
    }

    #[test]
    fn uv_coordinates_come_along_with_the_surface() {
        let triangles = tessellate(&flat_patch(3, 3), 3);
        let widest = triangles
            .iter()
            .flat_map(|triangle| triangle.uv)
            .fold(0.0f32, |widest, uv| widest.max(uv.x()));
        // The control points run from 0 to 2 across, and the surface reaches both ends.
        geometry_math::assert_approx_eq!(widest, 2.0, 1e-5);
    }

    #[test]
    fn a_patch_too_small_to_describe_a_surface_makes_nothing() {
        assert!(tessellate(&flat_patch(1, 3), 4).is_empty());
        assert!(tessellate(&flat_patch(3, 1), 4).is_empty());
    }

    #[test]
    fn a_patch_with_missing_control_points_makes_nothing() {
        // A truncated file should not take the editor down with it.
        let mut patch = flat_patch(3, 3);
        patch.control_points.truncate(4);
        assert!(tessellate(&patch, 4).is_empty());
    }

    #[test]
    fn picking_a_unit_patch_is_independent_of_subdivision_count() {
        let mut patch = flat_patch(3, 3);
        for point in &mut patch.control_points {
            point.position /= 64.;
        }
        let ray = geometry_math::ray::Ray3d::new(Vec3d::new(0.37, 0.61, 1.), -Vec3d::axis(2));
        for n in [6, 31, 32] {
            patch.subdivisions = Some([n, n]);
            let triangles = tessellate(&patch, DEFAULT_SUBDIVISIONS);
            let hit = triangles
                .iter()
                .filter_map(|t| {
                    let [a, b, c] = t.positions;
                    geometry_math::intersection::intersect_ray_triangle(&ray, a, b, c)
                })
                .min_by(f64::total_cmp);
            assert_eq!(hit, Some(1.), "{n} subdivisions per axis");
        }
    }
}
