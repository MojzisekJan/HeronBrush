//! Closest-approach distances between the line-like primitives and points.
//!
//! Every function comes in a squared and an unsquared form. Prefer the squared one when
//! only comparing distances: it avoids a square root, and the positions it reports are
//! unaffected.

use crate::abstract_line::AbstractLine;
use crate::line::Line;
use crate::ray::Ray;
use crate::scalar::{self, Float};
use crate::segment::Segment;
use crate::vec::{self, Vector};

/// The distance from a point to a line-like object, and where along it the closest
/// approach happens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointDistance<T> {
    /// The distance along the line-like object to the closest point.
    pub position: T,
    /// The distance from that point to the given point.
    pub distance: T,
}

impl<T: Float> PointDistance<T> {
    /// Creates a point distance.
    #[inline]
    pub const fn new(position: T, distance: T) -> Self {
        Self { position, distance }
    }

    /// Returns this result with a squared distance converted to an unsquared one.
    #[inline]
    fn sqrt(self) -> Self {
        Self {
            position: self.position,
            distance: self.distance.sqrt(),
        }
    }
}

/// The distance between two line-like objects, and where along each the closest approach
/// happens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineDistance<T> {
    /// Whether the two objects are parallel, in which case the positions describe an
    /// overlap rather than a unique closest pair.
    pub parallel: bool,
    /// The distance along the first object to its closest point.
    pub position1: T,
    /// The distance between the two closest points.
    pub distance: T,
    /// The distance along the second object to its closest point.
    pub position2: T,
}

impl<T: Float> LineDistance<T> {
    /// Creates a result for two parallel objects.
    #[inline]
    pub fn parallel(position1: T, distance: T, position2: T) -> Self {
        debug_assert!(!position1.is_nan() && !distance.is_nan() && !position2.is_nan());
        Self {
            parallel: true,
            position1,
            distance,
            position2,
        }
    }

    /// Creates a result for two non-parallel objects.
    #[inline]
    pub fn non_parallel(position1: T, distance: T, position2: T) -> Self {
        debug_assert!(!position1.is_nan() && !distance.is_nan() && !position2.is_nan());
        Self {
            parallel: false,
            position1,
            distance,
            position2,
        }
    }

    /// Returns whether the two objects lie on the same line, within `max_distance`.
    #[inline]
    pub fn is_colinear(&self, max_distance: T) -> bool {
        self.parallel && self.distance <= max_distance
    }

    /// Returns this result with a squared distance converted to an unsquared one.
    #[inline]
    fn sqrt(self) -> Self {
        Self {
            distance: self.distance.sqrt(),
            ..self
        }
    }
}

/* ========== point to ray and segment ========== */

/// Returns the squared distance from the given ray to the given point.
pub fn squared_distance_ray_point<T: Float, const S: usize>(
    r: &Ray<T, S>,
    p: Vector<T, S>,
) -> PointDistance<T> {
    let origin_to_point = p - r.origin;
    // Clamping at 0 keeps the closest point on the ray rather than on its backward
    // extension.
    let position = scalar::max(vec::dot(origin_to_point, r.direction), T::ZERO);
    if position == T::ZERO {
        PointDistance::new(position, vec::squared_length(origin_to_point))
    } else {
        PointDistance::new(
            position,
            vec::squared_length(r.point_at_distance(position) - p),
        )
    }
}

/// Returns the distance from the given ray to the given point.
#[inline]
pub fn distance_ray_point<T: Float, const S: usize>(
    r: &Ray<T, S>,
    p: Vector<T, S>,
) -> PointDistance<T> {
    squared_distance_ray_point(r, p).sqrt()
}

/// Returns the squared distance from the given segment to the given point.
pub fn squared_distance_segment_point<T: Float, const S: usize>(
    s: &Segment<T, S>,
    p: Vector<T, S>,
) -> PointDistance<T> {
    let vector = s.end() - s.start();
    let length2 = vec::squared_length(vector);
    let offset = p - s.start();
    let projection = vec::dot(offset, vector);
    if length2 == T::ZERO || projection <= T::ZERO {
        return PointDistance::new(T::ZERO, vec::squared_length(offset));
    }
    let len = length2.sqrt();
    if projection >= length2 {
        return PointDistance::new(len, vec::squared_distance(p, s.end()));
    }
    let delta = offset - vector * (projection / length2);
    PointDistance::new(projection / len, vec::squared_length(delta))
}

/// Returns the distance from the given segment to the given point.
#[inline]
pub fn distance_segment_point<T: Float, const S: usize>(
    s: &Segment<T, S>,
    p: Vector<T, S>,
) -> PointDistance<T> {
    squared_distance_segment_point(s, p).sqrt()
}

/* ========== ray to segment, ray and line ========== */

/// Returns the squared distance between the given ray and segment.
pub fn squared_distance_ray_segment<T: Float, const S: usize>(
    r: &Ray<T, S>,
    s: &Segment<T, S>,
) -> LineDistance<T> {
    let p1 = s.start();
    let p2 = s.end();
    let mut u = p2 - p1;
    let mut v = r.direction;
    let mut w = p1 - r.origin;

    let a = vec::dot(u, u);
    let b = vec::dot(u, v);
    let c = vec::dot(v, v);
    let d = vec::dot(u, w);
    let e = vec::dot(v, w);
    let denominator = a * c - b * b;

    if a == T::ZERO {
        let point = squared_distance_ray_point(r, p1);
        return LineDistance::parallel(point.position, point.distance, T::ZERO);
    }

    // The denominator scales with squared segment length. Reduce the
    // tolerance on short edges without rejecting existing long-edge hits.
    let tolerance = T::ALMOST_ZERO * scalar::min(a * c, T::ONE);
    if scalar::is_zero(denominator, tolerance) {
        let p1_on_r = r.distance_to_projected_point(p1);
        let p2_on_r = r.distance_to_projected_point(p2);

        if p1_on_r < T::ZERO && p2_on_r < T::ZERO {
            // The segment lies entirely behind the ray's origin.
            return if p1_on_r > p2_on_r {
                LineDistance::parallel(T::ZERO, vec::squared_distance(r.origin, p1), T::ZERO)
            } else {
                LineDistance::parallel(
                    T::ZERO,
                    vec::squared_distance(r.origin, p2),
                    p2_on_r - p1_on_r,
                )
            };
        } else if p1_on_r > T::ZERO && p2_on_r > T::ZERO {
            // The segment lies entirely ahead of the ray's origin.
            let perpendicular = vec::squared_distance(r.point_at_distance(p1_on_r), p1);
            return if p1_on_r > p2_on_r {
                LineDistance::parallel(p2_on_r, perpendicular, p1_on_r - p2_on_r)
            } else {
                LineDistance::parallel(p1_on_r, perpendicular, T::ZERO)
            };
        }

        // The segment straddles the ray's origin.
        let perpendicular = vec::squared_distance(r.point_at_distance(p1_on_r), p1);
        let r_origin_on_s = s.distance_to_projected_point(r.origin);
        return LineDistance::parallel(T::ZERO, perpendicular, r_origin_on_s);
    }

    let s_denominator = denominator;
    let mut t_denominator = denominator;
    let mut s_numerator = b * e - c * d;
    let mut t_numerator = a * e - b * d;

    // Clamp the closest point to the segment's ends.
    if s_numerator < T::ZERO {
        s_numerator = T::ZERO;
        t_numerator = e;
        t_denominator = c;
    } else if s_numerator > s_denominator {
        s_numerator = s_denominator;
        t_numerator = e + b;
        t_denominator = c;
    }

    // Once the ray is clamped, the closest point on the segment is
    // the projection of the origin, not of the unconstrained line hit.
    if t_numerator <= T::ZERO {
        let hit = squared_distance_segment_point(s, r.origin);
        return LineDistance::non_parallel(T::ZERO, hit.distance, hit.position);
    }
    let sc = s_numerator / s_denominator;
    let tc = t_numerator / t_denominator;

    u *= sc;
    v *= tc;
    w += u;
    let delta = w - v;

    LineDistance::non_parallel(tc, vec::squared_length(delta), sc * a.sqrt())
}

/// Returns the distance between the given ray and segment.
#[inline]
pub fn distance_ray_segment<T: Float, const S: usize>(
    r: &Ray<T, S>,
    s: &Segment<T, S>,
) -> LineDistance<T> {
    squared_distance_ray_segment(r, s).sqrt()
}

/// Returns the squared distance between the two given rays.
pub fn squared_distance_ray_ray<T: Float, const S: usize>(
    lhs: &Ray<T, S>,
    rhs: &Ray<T, S>,
) -> LineDistance<T> {
    let mut u = rhs.direction;
    let mut v = lhs.direction;
    let mut w = rhs.origin - lhs.origin;

    let a = vec::dot(u, u);
    let b = vec::dot(u, v);
    let c = vec::dot(v, v);
    let d = vec::dot(u, w);
    let e = vec::dot(v, w);
    let denominator = a * c - b * b;

    if scalar::is_zero(denominator, T::ALMOST_ZERO) {
        // A closest pair includes at least one origin. This also handles
        // opposite directions, whether the rays face each other or away.
        let a = squared_distance_ray_point(lhs, rhs.origin);
        let b = squared_distance_ray_point(rhs, lhs.origin);
        return if a.distance <= b.distance {
            LineDistance::parallel(a.position, a.distance, T::ZERO)
        } else {
            LineDistance::parallel(T::ZERO, b.distance, b.position)
        };
    }

    let s_denominator = denominator;
    let mut t_denominator = denominator;
    let mut s_numerator = b * e - c * d;
    let mut t_numerator = a * e - b * d;

    // Clamp to the second ray's origin: a ray does not extend backwards.
    if s_numerator < T::ZERO {
        s_numerator = T::ZERO;
        t_numerator = e;
        t_denominator = c;
    }

    if t_numerator <= T::ZERO {
        let hit = squared_distance_ray_point(rhs, lhs.origin);
        return LineDistance::non_parallel(T::ZERO, hit.distance, hit.position);
    }
    let sc = s_numerator / s_denominator;
    let tc = t_numerator / t_denominator;

    u *= sc;
    v *= tc;
    w += u;
    let delta = w - v;

    LineDistance::non_parallel(tc, vec::squared_length(delta), sc)
}

/// Returns the distance between the two given rays.
#[inline]
pub fn distance_ray_ray<T: Float, const S: usize>(
    lhs: &Ray<T, S>,
    rhs: &Ray<T, S>,
) -> LineDistance<T> {
    squared_distance_ray_ray(lhs, rhs).sqrt()
}

/// Returns the squared distance between the given ray and line.
pub fn squared_distance_ray_line<T: Float, const S: usize>(
    r: &Ray<T, S>,
    l: &Line<T, S>,
) -> LineDistance<T> {
    let w0 = r.origin - l.point;
    let a = vec::dot(r.direction, r.direction);
    let b = vec::dot(r.direction, l.direction);
    let c = vec::dot(l.direction, l.direction);
    let d = vec::dot(r.direction, w0);
    let e = vec::dot(l.direction, w0);
    let denominator = a * c - b * b;

    if scalar::is_zero(denominator, T::ALMOST_ZERO) {
        let perpendicular = vec::squared_distance(r.project_point(l.point), l.point);
        // A line extends both ways, so this position may be negative.
        let r_origin_on_l = l.distance_to_projected_point(r.origin);
        return LineDistance::parallel(T::ZERO, perpendicular, r_origin_on_l);
    }

    // The ray is clamped at its origin; the line is not.
    let sc = (b * e - c * d) / denominator;
    if sc <= T::ZERO {
        let tc = e / c;
        return LineDistance::non_parallel(T::ZERO, vec::squared_length(w0 - l.direction * tc), tc);
    }
    let tc = (a * e - b * d) / denominator;

    let on_ray = r.origin + r.direction * sc;
    let on_line = l.point + l.direction * tc;
    LineDistance::non_parallel(sc, vec::squared_length(on_ray - on_line), tc)
}

/// Returns the distance between the given ray and line.
#[inline]
pub fn distance_ray_line<T: Float, const S: usize>(
    r: &Ray<T, S>,
    l: &Line<T, S>,
) -> LineDistance<T> {
    squared_distance_ray_line(r, l).sqrt()
}
