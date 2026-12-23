//! The convex hull of a set of coplanar 3D points.
//!
//! Uses Andrew's monotone chain. Coplanar points are
//! projected onto their dominant coordinate plane, hulled there, then projected back.

use std::cmp::Ordering;

use crate::scalar::Float;
use crate::vec::{self, Vector};

/// Which side of the line through `p1` and `p2` the point `p3` lies on, in the XY plane.
///
/// Returns 1 for left, -1 for right and 0 when the three are colinear.
fn is_left<T: Float>(p1: Vector<T, 3>, p2: Vector<T, 3>, p3: Vector<T, 3>) -> i32 {
    let result = (p2.x() - p1.x()) * (p3.y() - p1.y()) - (p3.x() - p1.x()) * (p2.y() - p1.y());
    if result < T::ZERO {
        -1
    } else if result > T::ZERO {
        1
    } else {
        0
    }
}

/// Returns the convex hull of the given coplanar points, in order around the hull.
///
/// Returns an empty vector for fewer than three points, collinear points, a degenerate hull
/// or a coordinate that is not finite.
pub fn convex_hull<T: Float>(points: &[Vector<T, 3>]) -> Vec<Vector<T, 3>> {
    if points.len() <= 2
        || !points
            .iter()
            .all(|p| p.v.iter().all(|v| v.to_f64().is_finite()))
    {
        return Vec::new();
    }

    // A very short first edge makes an absolute cross-product tolerance depend
    // on input order. Pick a long baseline and the point furthest from its line.
    let first = points[0];
    let longest = |a: &Vector<T, 3>, b: &Vector<T, 3>| {
        vec::squared_length(*a)
            .partial_cmp(&vec::squared_length(*b))
            .unwrap_or(Ordering::Equal)
    };
    let baseline = points.iter().map(|&p| p - first).max_by(longest).unwrap();
    let normal = points
        .iter()
        .map(|&p| vec::cross(p - first, baseline))
        .max_by(longest)
        .unwrap();
    let tolerance = T::MACHINE_EPSILON * vec::squared_length(baseline);
    if vec::squared_length(normal) <= tolerance * tolerance {
        return Vec::new();
    }

    // Project into the dominant plane so a non-degenerate hull cannot collapse.
    let mut points = points.to_vec();
    let axis = normal.find_abs_max_component(0);
    for p in &mut points {
        *p = vec::swizzle(*p, axis);
    }

    // Lowest first, and the rightmost of equally low ones. All coordinates are finite, so
    // this is a total order.
    points.sort_by(|a, b| {
        a.y()
            .partial_cmp(&b.y())
            .and_then(|order| Some(order.then(b.x().partial_cmp(&a.x())?)))
            .expect("the coordinates are finite")
    });

    let mut hull = Vec::with_capacity(points.len());
    extend_chain(&mut hull, points.iter().copied());
    // Each chain ends where the other one starts.
    hull.pop();
    extend_chain(&mut hull, points.iter().rev().copied());
    hull.pop();
    if hull.len() <= 2 {
        return Vec::new();
    }
    for p in &mut hull {
        *p = vec::unswizzle(*p, axis);
    }
    hull
}

/// Appends one side of the hull, dropping every point that does not turn left.
fn extend_chain<T: Float>(
    hull: &mut Vec<Vector<T, 3>>,
    points: impl Iterator<Item = Vector<T, 3>>,
) {
    let start = hull.len();
    for p in points {
        while hull.len() >= start + 2 && is_left(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0
        {
            hull.pop();
        }
        hull.push(p);
    }
}
