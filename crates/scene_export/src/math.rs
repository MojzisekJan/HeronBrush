//! Geometry primitives. Everything here works in map units (the coordinates
//! written in the `.map`) and in f64. Scaling and the swizzle into Godot's
//! coordinate system happen once, at write time.

pub use glam::{DVec2 as Vec2, DVec3 as Vec3};

/// Distance below which two vertices are considered the same point.
pub const VERTEX_EPSILON: f64 = 0.008;

/// A face is centred at the projection of the world origin. Its basis need
/// not align with map axes, so cover the full half-diagonal of the default
/// ±16384 world (sqrt(3) * 16384), including a margin for clipping.
pub const DEFAULT_HYPERPLANE_SIZE: f64 = 32768.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane {
    pub normal: Vec3,
    pub d: f64,
}

impl Plane {
    /// Builds a plane from the three points of a `.map` face, wound Quake's way,
    /// so the normal points out of the brush.
    pub fn from_points(p0: Vec3, p1: Vec3, p2: Vec3) -> Option<Plane> {
        let n = (p0 - p2).cross(p0 - p1);
        let len = n.length();
        if len < 1e-9 {
            return None;
        }
        let normal = n / len;
        Some(Plane {
            normal,
            d: normal.dot(p0),
        })
    }

    pub fn distance_to(&self, p: Vec3) -> f64 {
        self.normal.dot(p) - self.d
    }

    pub fn center(&self) -> Vec3 {
        self.normal * self.d
    }

    /// True when both planes describe the same surface facing the same way.
    pub fn is_equivalent(&self, other: &Plane, eps: f64) -> bool {
        self.normal.dot(other.normal) > 1.0 - eps && (self.d - other.d).abs() < eps
    }
}

/// Clips a convex polygon against a plane and keeps the half behind it. Points
/// within `eps` count as on it, which keeps near-coplanar faces from slivering.
pub fn clip_polygon(poly: &[Vec3], plane: &Plane, eps: f64) -> Vec<Vec3> {
    let mut winding = poly.to_vec();
    let mut scratch = Vec::new();
    clip_polygon_in_place(&mut winding, &mut scratch, plane, eps);
    winding
}

/// [`clip_polygon`] without the allocations: the result lands back in `poly`, with
/// `scratch` as the pass's working buffer. A run of clips hands the same two vectors
/// through every pass -- they trade places -- so the whole run allocates only as the
/// polygon outgrows what came before. This is the exporter's hottest loop: every face
/// of every brush is cut this way, once per sibling plane.
pub fn clip_polygon_in_place(
    poly: &mut Vec<Vec3>,
    scratch: &mut Vec<Vec3>,
    plane: &Plane,
    eps: f64,
) {
    match poly.len() {
        0 => return,
        3 => return clip_small::<3>(poly, plane, eps),
        4 => return clip_small::<4>(poly, plane, eps),
        _ => {}
    }
    // Settle the two whole-sided cases in one pass; recomputing a distance later is
    // five flops, cheaper than keeping them in a heap-allocated list.
    // Which corner would settle it varies too much to be worth stopping early for.
    let mut all_behind = true;
    let mut all_front = true;
    for p in poly.iter() {
        let d = plane.distance_to(*p);
        all_behind &= d <= eps;
        all_front &= d >= -eps;
    }
    if all_behind {
        return;
    }
    if all_front {
        poly.clear();
        return;
    }

    scratch.resize(2 * poly.len(), Vec3::ZERO);
    let mut kept = 0;
    let mut di = plane.distance_to(poly[0]);
    for i in 0..poly.len() {
        let j = if i + 1 == poly.len() { 0 } else { i + 1 };
        let dj = plane.distance_to(poly[j]);

        kept = clip_edge(scratch, kept, poly[i], poly[j], di, dj, eps);
        di = dj;
    }
    scratch.truncate(kept);
    std::mem::swap(poly, scratch);
}

// Most clips start with a triangle or quad. A fixed count lets the compiler
// evaluate distances in parallel and keep them for the edge pass.
#[inline]
fn clip_small<const N: usize>(poly: &mut Vec<Vec3>, plane: &Plane, eps: f64) {
    let points: [Vec3; N] = std::array::from_fn(|i| poly[i]);
    let distances = points.map(|p| plane.distance_to(p));
    if distances.iter().fold(true, |all, &d| all & (d <= eps)) {
        return;
    }
    poly.clear();
    if distances.iter().fold(true, |all, &d| all & (d >= -eps)) {
        return;
    }
    let mut out = [Vec3::ZERO; 8];
    let mut kept = 0;
    for i in 0..N {
        let j = if i + 1 == N { 0 } else { i + 1 };
        let (da, db) = (distances[i], distances[j]);
        kept = clip_edge(&mut out, kept, points[i], points[j], da, db, eps);
    }
    poly.extend_from_slice(&out[..kept]);
}

/// Writes what remains of the edge from `a` at `out[kept]` and returns the new count.
///
/// Which corners survive follows no pattern a processor can predict, so both points are
/// always written and only the count depends on the distances.
#[inline]
fn clip_edge(
    out: &mut [Vec3],
    mut kept: usize,
    a: Vec3,
    b: Vec3,
    da: f64,
    db: f64,
    eps: f64,
) -> usize {
    out[kept] = a;
    kept += usize::from(da <= eps);
    // Split only when the ends sit on opposite sides for real.
    let split = (da > eps) & (db < -eps) | (da < -eps) & (db > eps);
    out[kept] = a + (b - a) * (da / (da - db));
    kept + usize::from(split)
}

/// The oversized square a face starts as, centred on the plane.
pub fn base_winding(plane: &Plane, size: f64) -> Vec<Vec3> {
    base_winding_around(plane, plane.center(), size)
}

/// A square on `plane`, `2 * size` on a side, centred on `around` pulled onto the plane.
///
/// Starting a clip from a square that already hugs the brush -- rather than one 100000
/// units across centred on the plane's foot -- keeps every intermediate polygon small,
/// which is what makes `corners_of` cheap on a large merged plane set.
pub fn base_winding_around(plane: &Plane, around: Vec3, size: f64) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(4);
    base_winding_around_into(&mut out, plane, around, size);
    out
}

/// Lends the two lists that cutting a face out of a brush needs. An export cuts every
/// face several times over, each time on whichever thread the brush fell to.
pub(crate) fn with_cutting_lists<R>(cut: impl FnOnce(&mut Vec<Vec3>, &mut Vec<Vec3>) -> R) -> R {
    thread_local! {
        static LISTS: std::cell::RefCell<(Vec<Vec3>, Vec<Vec3>)> = Default::default();
    }
    let (mut winding, mut scratch) = LISTS.take();
    winding.clear();
    let result = cut(&mut winding, &mut scratch);
    LISTS.set((winding, scratch));
    result
}

/// [`base_winding_around`] into a buffer the caller keeps, so a loop over many faces
/// starts each square in the same allocation.
pub fn base_winding_around_into(out: &mut Vec<Vec3>, plane: &Plane, around: Vec3, size: f64) {
    let up = if plane.normal.dot(Vec3::Z).abs() > 0.9 {
        Vec3::X
    } else {
        Vec3::Z
    };
    let right = plane.normal.cross(up).normalize();
    let forward = right.cross(plane.normal).normalize();
    // `around` projected onto the plane.
    let c = around - plane.normal * plane.distance_to(around);
    out.clear();
    out.extend_from_slice(&[
        c + right * size + forward * size,
        c - right * size + forward * size,
        c - right * size - forward * size,
        c + right * size - forward * size,
    ]);
}

/// Drops consecutive duplicates from a winding, wrapping around the end.
pub fn dedup_winding(winding: &[Vec3], eps: f64) -> Vec<Vec3> {
    let mut out = winding.to_vec();
    dedup_winding_in_place(&mut out, eps);
    out
}

/// [`dedup_winding`] on the vector itself, allocation-free.
pub fn dedup_winding_in_place(winding: &mut Vec<Vec3>, eps: f64) {
    winding.dedup_by(|current, kept| kept.distance_squared(*current) <= eps * eps);
    while winding.len() > 1 {
        let first = winding[0];
        let last = *winding.last().unwrap();
        if first.distance_squared(last) <= eps * eps {
            winding.pop();
        } else {
            break;
        }
    }
}

/// Sorts a coplanar point set counter-clockwise around its own centroid.
///
/// The set may list a point more than once.
pub fn sort_winding(winding: &mut [Vec3], normal: Vec3) {
    if winding.len() < 3 {
        return;
    }
    // Two copies of one corner give no direction, or only rounding noise.
    let first = winding[0];
    let Some(second) = winding[1..]
        .iter()
        .copied()
        .find(|p| p.distance_squared(first) > VERTEX_EPSILON * VERTEX_EPSILON)
    else {
        return;
    };
    let centroid = winding.iter().copied().fold(Vec3::ZERO, |a, b| a + b) / winding.len() as f64;
    let u_axis = (second - first).normalize();
    let v_axis = u_axis.cross(normal).normalize();
    let key = |p: Vec3| {
        let d = p - centroid;
        angle_key(d.dot(u_axis), d.dot(v_axis))
    };
    let compare = |a: f64, b: f64| a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
    let mut small = [(0.0, Vec3::ZERO); 16];
    let mut large = Vec::new();
    let keyed = if winding.len() <= small.len() {
        &mut small[..winding.len()]
    } else {
        large.resize(winding.len(), (0.0, Vec3::ZERO));
        &mut large[..]
    };
    for (slot, p) in keyed.iter_mut().zip(winding.iter()) {
        *slot = (key(*p), *p);
    }
    // A clipped polygon is already in order around its edge, so its keys grow from the
    // smallest one on and only the start has to move.
    let count = keyed.len();
    let lowest = (1..count).fold(0, |low, i| if keyed[i].0 < keyed[low].0 { i } else { low });
    let at = |i: usize| {
        if lowest + i < count {
            lowest + i
        } else {
            lowest + i - count
        }
    };
    if (1..count).fold(true, |all, i| all & (keyed[at(i - 1)].0 < keyed[at(i)].0)) {
        for (i, p) in winding.iter_mut().enumerate() {
            *p = keyed[at(i)].1;
        }
        return;
    }
    keyed.sort_by(|a, b| compare(a.0, b.0));
    for (p, slot) in winding.iter_mut().zip(keyed.iter()) {
        *p = slot.1;
    }
}

/// A stand-in for `atan2(y, x)` that sorts the same but skips the trigonometry: the
/// "diamond angle", the position of the direction along the edge of the unit diamond,
/// shifted so it grows over (-pi, pi] exactly as `atan2` does. This comparator ran in
/// the profile's top handful before; the sort itself was not the cost, the `atan2` was.
fn angle_key(x: f64, y: f64) -> f64 {
    let d = x.abs() + y.abs();
    if d <= 0.0 {
        return 0.0;
    }
    // 0 at +x rising to 2 at -x, as atan2 rises from 0 to pi, and its negative for the lower
    // half. On the axis itself that is 0 for +x and 2 for -x, as atan2 says 0 and pi.
    let upper = 1.0 - x / d;
    if y < 0.0 {
        -upper
    } else {
        upper
    }
}

/// Snaps a coordinate to a grid, used to make vertices from neighbouring
/// brushes land on exactly the same value.
pub fn snap(v: Vec3, step: f64) -> Vec3 {
    if step <= 0.0 {
        return v;
    }
    Vec3::new(
        (v.x / step).round() * step,
        (v.y / step).round() * step,
        (v.z / step).round() * step,
    )
}

/// Map +Y, +Z, +X become engine +X, +Y, +Z, preserving handedness.
pub fn to_godot(v: Vec3) -> Vec3 {
    Vec3::new(v.y, v.z, v.x)
}

/// Undoes [`to_godot`].
pub fn from_godot(v: Vec3) -> Vec3 {
    Vec3::new(v.z, v.x, v.y)
}

#[derive(Debug, Clone, Copy)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn from_points(points: impl IntoIterator<Item = Vec3>) -> Option<Aabb> {
        let mut it = points.into_iter();
        let first = it.next()?;
        let mut aabb = Aabb {
            min: first,
            max: first,
        };
        for p in it {
            aabb.min = aabb.min.min(p);
            aabb.max = aabb.max.max(p);
        }
        Some(aabb)
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repeatable spread of numbers in `-1..1`.
    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    #[test]
    fn clipping_matches_a_plain_edge_walk() {
        let eps = 1.0e-5;
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        let mut sizes = std::collections::BTreeSet::new();
        for _ in 0..4000 {
            let mut poly = base_winding_around(
                &Plane {
                    normal: Vec3::Z,
                    d: 0.0,
                },
                Vec3::ZERO,
                64.0,
            );
            for _ in 0..8 {
                // Whole numbers put many corners exactly on a plane.
                let normal = Vec3::new(
                    (noise(&mut seed) * 3.0).round(),
                    (noise(&mut seed) * 3.0).round(),
                    0.0,
                );
                if normal == Vec3::ZERO {
                    continue;
                }
                let plane = Plane {
                    normal: normal.normalize(),
                    d: (noise(&mut seed) * 64.0).round(),
                };
                let mut expected = Vec::new();
                for (i, &a) in poly.iter().enumerate() {
                    let b = poly[(i + 1) % poly.len()];
                    let (da, db) = (plane.distance_to(a), plane.distance_to(b));
                    if da <= eps {
                        expected.push(a);
                    }
                    if (da > eps && db < -eps) || (da < -eps && db > eps) {
                        expected.push(a + (b - a) * (da / (da - db)));
                    }
                }
                if poly.iter().all(|p| plane.distance_to(*p) >= -eps)
                    && !poly.iter().all(|p| plane.distance_to(*p) <= eps)
                {
                    expected.clear();
                }
                poly = clip_polygon(&poly, &plane, eps);
                assert_eq!(poly, expected);
                sizes.insert(poly.len());
                if poly.is_empty() {
                    break;
                }
            }
        }
        assert!(
            sizes.contains(&0) && sizes.contains(&3) && sizes.contains(&6),
            "{sizes:?}"
        );
    }

    #[test]
    fn sorting_a_winding_matches_a_stable_sort_by_angle() {
        let mut seed = 0x2545_f491_4f6c_dd1d;
        for round in 0..4000 {
            let count = 3 + round % 18;
            let mut points: Vec<Vec3> = (0..count)
                .map(|_| {
                    Vec3::new(
                        (noise(&mut seed) * 6.0).round(),
                        (noise(&mut seed) * 6.0).round(),
                        0.0,
                    )
                })
                .collect();
            if round % 3 == 0 {
                // In order already, starting anywhere, as a clipped polygon is.
                points.sort_by(|a, b| a.y.atan2(a.x).total_cmp(&b.y.atan2(b.x)));
                points.rotate_left(round % count);
            }
            let first = points[0];
            let mut expected = points.clone();
            if let Some(second) = points.iter().find(|p| p.distance(first) > VERTEX_EPSILON) {
                let middle = points.iter().copied().fold(Vec3::ZERO, |a, b| a + b) / count as f64;
                let u = (*second - first).normalize();
                let v = u.cross(Vec3::Z).normalize();
                let key = |p: &Vec3| angle_key((*p - middle).dot(u), (*p - middle).dot(v));
                expected.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap());
            }
            sort_winding(&mut points, Vec3::Z);
            assert_eq!(points, expected, "round {round}");
        }
    }

    fn unit_cube_planes() -> Vec<Plane> {
        vec![
            Plane {
                normal: Vec3::X,
                d: 1.0,
            },
            Plane {
                normal: -Vec3::X,
                d: 1.0,
            },
            Plane {
                normal: Vec3::Y,
                d: 1.0,
            },
            Plane {
                normal: -Vec3::Y,
                d: 1.0,
            },
            Plane {
                normal: Vec3::Z,
                d: 1.0,
            },
            Plane {
                normal: -Vec3::Z,
                d: 1.0,
            },
        ]
    }

    #[test]
    fn short_clips_keep_coplanar_vertices_and_split_the_closing_edge_in_order() {
        let plane = Plane {
            normal: Vec3::X,
            d: 0.0,
        };
        let eps = 0.125;
        let a = Vec3::new(-1.0, 0.0, 0.0);
        let b = Vec3::new(-eps, 1.0, 0.0);
        let c = Vec3::new(eps, 1.0, 0.0);
        let d = Vec3::new(1.0, 0.0, 0.0);
        assert_eq!(clip_polygon(&[a, b, d], &plane, eps), [a, b, Vec3::ZERO]);
        assert_eq!(
            clip_polygon(&[a, b, c, d], &plane, eps),
            [a, b, c, Vec3::ZERO]
        );
        assert_eq!(
            clip_polygon(&[b, c, Vec3::ZERO], &plane, eps),
            [b, c, Vec3::ZERO]
        );
        assert!(clip_polygon(&[b, c, d], &plane, eps).is_empty());
        assert_eq!(
            clip_polygon(&[a, d, d + Vec3::Y, a + Vec3::Y], &plane, eps),
            [a, Vec3::ZERO, Vec3::Y, a + Vec3::Y]
        );
    }

    #[test]
    fn face_of_a_cube_clips_down_to_a_square() {
        let planes = unit_cube_planes();
        let mut winding = base_winding(&planes[0], 1024.0);
        for (i, p) in planes.iter().enumerate() {
            if i == 0 {
                continue;
            }
            winding = clip_polygon(&winding, p, 1e-6);
        }
        let winding = dedup_winding(&winding, VERTEX_EPSILON);
        assert_eq!(winding.len(), 4);
        for v in &winding {
            assert!((v.x - 1.0).abs() < 1e-6);
            assert!((v.y.abs() - 1.0).abs() < 1e-6);
            assert!((v.z.abs() - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn plane_from_map_points_faces_outward() {
        // A floor at z = 0 written the way a `.map` editor writes it.
        let p = Plane::from_points(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        )
        .unwrap();
        assert!((p.normal - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-9);
    }
}
