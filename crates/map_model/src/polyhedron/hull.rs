//! Building a [`Polyhedron`] as the convex hull of a set of points.
//!
//! Builds a triangle hull and converts it to a half-edge mesh through
//! [`Polyhedron::from_faces`](super::Polyhedron::from_faces).
//!
//! This is the operation behind every edit that moves geometry rather than planes —
//! dragging a vertex, an edge or a face, and snapping vertices to the grid. Those all work
//! by moving points and asking what convex solid they now describe.
//!
//! The algorithm is the standard incremental one: start with a tetrahedron, then for each
//! remaining point, delete the faces it can see and stitch it to the horizon those faces
//! leave behind.

use rustc_hash::{FxHashMap, FxHashSet};

use geometry_math::plane::{self, Plane3d};
use geometry_math::scalar::Float;
use geometry_math::vec::{self, Vec3d};

use super::build::Buffers;
use super::near::NearPoints;
use super::{BuildError, Polyhedron};

/// Why a convex hull could not be built.
#[derive(Debug, Clone, PartialEq)]
pub enum HullError {
    /// Fewer than four distinct points were given.
    NotEnoughPoints {
        /// How many distinct points there were.
        distinct: usize,
    },
    /// Every point lies on one plane, so they enclose no volume.
    Coplanar,
    /// The faces the hull produced do not form a valid mesh.
    ///
    /// This means the points are very nearly degenerate — almost coplanar, or with two
    /// points almost on top of each other — in a way the epsilon did not catch.
    Degenerate(BuildError),
}

impl std::fmt::Display for HullError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HullError::NotEnoughPoints { distinct } => write!(
                f,
                "a convex hull needs at least 4 distinct points, got {distinct}"
            ),
            HullError::Coplanar => {
                f.write_str("all the points lie on one plane, so they enclose no volume")
            }
            HullError::Degenerate(cause) => {
                write!(f, "the hull's faces do not form a polyhedron: {cause}")
            }
        }
    }
}

impl std::error::Error for HullError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HullError::Degenerate(cause) => Some(cause),
            _ => None,
        }
    }
}

impl Polyhedron<f64> {
    /// Builds the convex hull of the given points.
    ///
    /// Points closer together than `epsilon` are treated as one, and points inside the
    /// hull are dropped. Coplanar faces are merged, so the hull of a cube's eight corners
    /// has six quadrilateral faces rather than twelve triangles.
    pub fn from_points(points: &[Vec3d], epsilon: f64) -> Result<Self, HullError> {
        Self::from_points_in(Buffers::default(), points, epsilon)
    }

    /// Becomes the convex hull of the given points, written into the buffers it has.
    /// Nothing is left of the solid when that fails.
    pub(crate) fn rebuild_from_points(
        &mut self,
        points: &[Vec3d],
        epsilon: f64,
    ) -> Result<(), HullError> {
        let buffers = Buffers {
            vertices: std::mem::take(&mut self.vertices),
            faces: std::mem::take(&mut self.faces),
        };
        *self = Self::from_points_in(buffers, points, epsilon)?;
        Ok(())
    }

    fn from_points_in(
        buffers: Buffers<f64>,
        points: &[Vec3d],
        epsilon: f64,
    ) -> Result<Self, HullError> {
        let mut lists = LISTS.take();
        let built = Self::from_points_with(&mut lists, buffers, points, epsilon);
        LISTS.set(lists);
        built
    }

    fn from_points_with(
        lists: &mut Lists,
        buffers: Buffers<f64>,
        points: &[Vec3d],
        epsilon: f64,
    ) -> Result<Self, HullError> {
        let Lists {
            points: distinct,
            triangles,
            horizon,
            groups,
            faces,
            rings,
        } = lists;
        distinct_points(points, epsilon, distinct);
        let points = distinct.as_slice();
        if points.len() < 4 {
            return Err(HullError::NotEnoughPoints {
                distinct: points.len(),
            });
        }

        build_hull(points, epsilon, triangles, horizon)?;
        merge_coplanar(points, triangles, epsilon, groups, faces, rings);

        let polygons = (0..faces.ends.len()).map(|at| faces.ring(at).iter().map(|&i| points[i]));
        Polyhedron::from_polygons_in(buffers, polygons, epsilon).map_err(HullError::Degenerate)
    }
}

/// The lists a hull is worked out in, kept for the next one on the thread: a vertex drag
/// makes the hull of every dragged brush on each step.
#[derive(Default)]
struct Lists {
    points: Vec<Vec3d>,
    triangles: Vec<Triangle>,
    horizon: Horizon,
    groups: Groups,
    faces: Rings,
    rings: RingTables,
}

/// The edges of the triangles that a new point of the hull sees.
#[derive(Default)]
struct Horizon {
    edges: Vec<(usize, usize)>,
    /// The same edges, filled only when there are many of them.
    set: FxHashSet<(usize, usize)>,
}

/// Triangles that share a plane.
#[derive(Default)]
struct Groups {
    /// Each plane, with where its triangles end in `members`.
    planes: Vec<(Plane3d, usize)>,
    /// The triangles by their index, one group after another.
    members: Vec<usize>,
    /// The group of each triangle.
    group_of: Vec<usize>,
}

impl Groups {
    fn members(&self, group: usize) -> &[usize] {
        let start = group
            .checked_sub(1)
            .map_or(0, |before| self.planes[before].1);
        &self.members[start..self.planes[group].1]
    }
}

/// The corners of each face in winding order, one face after another.
#[derive(Default)]
struct Rings {
    corners: Vec<usize>,
    ends: Vec<usize>,
}

impl Rings {
    fn ring(&self, face: usize) -> &[usize] {
        let start = face.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.corners[start..self.ends[face]]
    }

    fn push(&mut self, corners: impl IntoIterator<Item = usize>) {
        self.corners.extend(corners);
        self.ends.push(self.corners.len());
    }
}

/// Hash tables for finding the outline of a face.
#[derive(Default)]
struct RingTables {
    edges: Tables<(usize, usize), ()>,
    next: Tables<usize, usize>,
    /// The outline of one face.
    ring: Vec<usize>,
}

/// Emptied hash tables, each with the number of entries it was first made for.
///
/// The order a table gives its entries in depends on its size and on how it grew. The
/// corner a face starts at follows from that order, so a table is only used again where
/// a new one would have been made for the same number of entries.
struct Tables<K, V>(Vec<(usize, FxHashMap<K, V>)>);

impl<K, V> Default for Tables<K, V> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: std::hash::Hash + Eq, V> Tables<K, V> {
    /// A table like a new one with room for `size` entries.
    fn take(&mut self, size: usize) -> (usize, FxHashMap<K, V>) {
        match self.0.iter().position(|(made_for, _)| *made_for == size) {
            Some(at) => self.0.swap_remove(at),
            None => (
                size,
                FxHashMap::with_capacity_and_hasher(size, Default::default()),
            ),
        }
    }

    fn put_back(&mut self, (size, mut table): (usize, FxHashMap<K, V>)) {
        table.clear();
        self.0.push((size, table));
    }

    /// A table filled with `entries`, having grown as a new one does.
    fn fill(&mut self, entries: impl Iterator<Item = (K, V)>) -> (usize, FxHashMap<K, V>) {
        let mut filled = self.take(entries.size_hint().0.max(1));
        for (key, value) in entries {
            let full = filled.1.capacity();
            if filled.1.len() == full && !filled.1.contains_key(&key) {
                let mut larger = self.take(full + 1);
                larger.1.extend(filled.1.drain());
                self.put_back(filled);
                filled = larger;
            }
            filled.1.insert(key, value);
        }
        filled
    }
}

thread_local! {
    static LISTS: std::cell::Cell<Lists> = std::cell::Cell::default();
}

/// Removes points that duplicate an earlier one within `epsilon`.
fn distinct_points(points: &[Vec3d], epsilon: f64, result: &mut Vec<Vec3d>) {
    result.clear();
    result.reserve(points.len());
    let mut near = NearPoints::default();
    for point in points {
        let known = near.first(result.len(), |index| result[index], *point, epsilon);
        if known.is_none() {
            result.push(*point);
        }
    }
}

/// One triangular face of the hull under construction.
///
/// The vertices are wound clockwise as seen from outside, so `plane` — computed the way
/// [`geometry_math::plane::from_points`] computes it — has an outward normal.
#[derive(Debug, Clone, Copy)]
struct Triangle {
    vertices: [usize; 3],
    plane: Plane3d,
}

impl Triangle {
    /// The triangle's three directed edges, in winding order.
    fn edges(&self) -> [(usize, usize); 3] {
        let [a, b, c] = self.vertices;
        [(a, b), (b, c), (c, a)]
    }
}

/// Builds the hull as a set of triangles.
fn build_hull(
    points: &[Vec3d],
    epsilon: f64,
    triangles: &mut Vec<Triangle>,
    horizon: &mut Horizon,
) -> Result<(), HullError> {
    let seed_plane = initial_tetrahedron(points, epsilon, triangles)?;
    let Horizon {
        edges: visible_edges,
        set: edge_set,
    } = horizon;

    for (index, point) in points.iter().enumerate() {
        if seed_plane.contains(&index) {
            continue;
        }

        // A point is outside the hull exactly when some face has it in front.
        // Save its visible edges in their original order while compacting
        // the surviving triangles in place. The order fixes the next hull.
        visible_edges.clear();
        triangles.retain(|t| {
            if t.plane.point_distance(*point) > epsilon {
                visible_edges.extend(t.edges());
                false
            } else {
                true
            }
        });

        // A horizon edge has no visible reverse. Small regions are common
        // and quick to search without a hash table.
        let use_set = visible_edges.len() > 12;
        if use_set {
            edge_set.clear();
            edge_set.extend(visible_edges.iter().copied());
        }
        for &(a, b) in visible_edges.iter() {
            let internal = if use_set {
                edge_set.contains(&(b, a))
            } else {
                visible_edges.contains(&(b, a))
            };
            if internal {
                continue;
            }
            if let Some(triangle) = make_triangle(points, [a, b, index]) {
                triangles.push(triangle);
            }
        }
    }

    if triangles.len() < 4 {
        return Err(HullError::Coplanar);
    }
    Ok(())
}

/// Builds a triangle, or returns `None` if its points are colinear.
fn make_triangle(points: &[Vec3d], vertices: [usize; 3]) -> Option<Triangle> {
    let plane = plane::from_points(
        points[vertices[0]],
        points[vertices[1]],
        points[vertices[2]],
    )?;
    Some(Triangle { vertices, plane })
}

/// Finds four points that enclose a volume and puts the tetrahedron they make in
/// `triangles`.
///
/// Returns which points went into it, so the main loop can skip them.
fn initial_tetrahedron(
    points: &[Vec3d],
    epsilon: f64,
    triangles: &mut Vec<Triangle>,
) -> Result<[usize; 4], HullError> {
    // Two distinct points.
    let (a, b) = (0, 1);

    // A third that is not on the line through them.
    let c = (2..points.len())
        .find(|&i| !vec::is_colinear(points[a], points[b], points[i], f64::COLINEAR_EPSILON))
        .ok_or(HullError::Coplanar)?;

    let base = plane::from_points(points[a], points[b], points[c]).ok_or(HullError::Coplanar)?;

    // A fourth that is off that plane. Taking the one furthest off it rather than the
    // first gives the initial tetrahedron the most volume it can have, which keeps the
    // face planes well conditioned for the visibility tests that follow.
    let d = (0..points.len())
        .filter(|&i| i != a && i != b && i != c)
        .max_by(|&x, &y| {
            let dx = base.point_distance(points[x]).abs();
            let dy = base.point_distance(points[y]).abs();
            dx.partial_cmp(&dy).unwrap_or(std::cmp::Ordering::Equal)
        })
        .filter(|&i| base.point_distance(points[i]).abs() > epsilon)
        .ok_or(HullError::Coplanar)?;

    // Wind the base so the fourth point is behind it, then join it to each base edge.
    let base_ring = if base.point_distance(points[d]) > 0.0 {
        [a, c, b]
    } else {
        [a, b, c]
    };

    triangles.clear();
    triangles.push(make_triangle(points, base_ring).ok_or(HullError::Coplanar)?);
    for i in 0..3 {
        let (from, to) = (base_ring[(i + 1) % 3], base_ring[i]);
        triangles.push(make_triangle(points, [from, to, d]).ok_or(HullError::Coplanar)?);
    }

    Ok([a, b, c, d])
}

/// How close two planes must be to count as the same, when merging coplanar faces.
const COPLANAR_NORMAL_TOLERANCE: f64 = 1e-6;
/// The distance tolerance used alongside [`COPLANAR_NORMAL_TOLERANCE`].
const COPLANAR_DISTANCE_TOLERANCE: f64 = 1e-6;

/// Merges triangles that share a plane into single polygonal faces.
///
/// Without this the hull of a box would have twelve triangular faces rather than six
/// quadrilateral ones, and every edit would multiply a brush's face count.
fn merge_coplanar(
    points: &[Vec3d],
    triangles: &[Triangle],
    epsilon: f64,
    groups: &mut Groups,
    faces: &mut Rings,
    tables: &mut RingTables,
) {
    let Groups {
        planes,
        members,
        group_of,
    } = groups;
    planes.clear();
    group_of.clear();
    // Count the triangles of each plane, then lay them out group after group.
    for triangle in triangles {
        let known = planes.iter().position(|(plane, _)| {
            vec::dot(plane.normal, triangle.plane.normal) > 1.0 - COPLANAR_NORMAL_TOLERANCE
                && (plane.distance - triangle.plane.distance).abs() < COPLANAR_DISTANCE_TOLERANCE
        });
        let group = known.unwrap_or_else(|| {
            planes.push((triangle.plane, 0));
            planes.len() - 1
        });
        planes[group].1 += 1;
        group_of.push(group);
    }
    let mut start = 0;
    for (_, place) in planes.iter_mut() {
        let count = std::mem::replace(place, start);
        start += count;
    }
    members.clear();
    members.resize(triangles.len(), 0);
    for (triangle, &group) in group_of.iter().enumerate() {
        let place = &mut planes[group].1;
        members[*place] = triangle;
        *place += 1;
    }

    faces.corners.clear();
    faces.ends.clear();
    for group in 0..groups.planes.len() {
        merge_group(
            points,
            triangles,
            groups.members(group),
            epsilon,
            tables,
            faces,
        );
    }
}

/// Chains the outer boundary of a group of coplanar triangles into one ring.
///
/// An edge shared by two triangles of the group is interior and is dropped; what is left
/// is the group's outline, and each of its vertices has exactly one outgoing edge.
fn merge_group(
    points: &[Vec3d],
    triangles: &[Triangle],
    members: &[usize],
    epsilon: f64,
    tables: &mut RingTables,
    faces: &mut Rings,
) {
    if let &[single] = members {
        faces.push(triangles[single].vertices);
        return;
    }

    // Keep insertion and iteration order unchanged: the first key in `next`
    // below determines which corner starts this ring.
    let edges = members.iter().flat_map(|&i| triangles[i].edges());
    let all_edges = tables.edges.fill(edges.map(|edge| (edge, ())));
    let outline = all_edges.1.keys().copied();
    let outline = outline.filter(|&(a, b)| !all_edges.1.contains_key(&(b, a)));
    let next = tables.next.fill(outline);
    if walk_outline(&next.1, &mut tables.ring).is_some() {
        push_corners(points, &tables.ring, epsilon, faces);
    }
    tables.edges.put_back(all_edges);
    tables.next.put_back(next);
}

/// Walks an outline from any vertex on it. `next` gives the vertex after each.
fn walk_outline(next: &FxHashMap<usize, usize>, ring: &mut Vec<usize>) -> Option<()> {
    let start = *next.keys().next()?;
    ring.clear();
    ring.push(start);
    let mut current = *next.get(&start)?;
    while current != start {
        ring.push(current);
        current = *next.get(&current)?;
        // A malformed boundary would loop forever otherwise.
        if ring.len() > next.len() {
            return None;
        }
    }
    Some(())
}

/// Adds a face with the given outline, without the vertices that lie on the straight line
/// between their neighbours.
///
/// Merging triangles can leave a vertex in the middle of what is now a straight edge; it
/// is not a corner of the face and would make the mesh's edge pairing inconsistent.
fn push_corners(points: &[Vec3d], ring: &[usize], epsilon: f64, faces: &mut Rings) {
    let is_corner = |i: usize| {
        let previous = points[ring[(i + ring.len() - 1) % ring.len()]];
        let current = points[ring[i]];
        let next = points[ring[(i + 1) % ring.len()]];

        // The cross product of the two edges vanishes exactly when they are parallel.
        vec::length(vec::cross(current - previous, next - current)) > epsilon
    };
    let start = faces.corners.len();
    faces.push((0..ring.len()).filter(|&i| is_corner(i)).map(|i| ring[i]));
    if ring.len() <= 3 || faces.corners.len() - start < 3 {
        faces.corners.truncate(start);
        faces.ends.pop();
        faces.push(ring.iter().copied());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`merge_group`] with a new set and a new map for every face.
    fn ring_from_new_tables(
        points: &[Vec3d],
        triangles: &[Triangle],
        members: &[usize],
        epsilon: f64,
    ) -> Option<Vec<usize>> {
        if let &[single] = members {
            return Some(triangles[single].vertices.to_vec());
        }

        // Keep insertion and iteration order unchanged: the first key in `next`
        // below determines which corner starts this ring.
        let all_edges: FxHashSet<(usize, usize)> =
            members.iter().flat_map(|&i| triangles[i].edges()).collect();

        let mut next: FxHashMap<usize, usize> = FxHashMap::default();
        for (a, b) in &all_edges {
            if !all_edges.contains(&(*b, *a)) {
                next.insert(*a, *b);
            }
        }
        if next.is_empty() {
            return None;
        }

        // Walk the boundary from any vertex on it.
        let start = *next.keys().next()?;
        let mut ring = Vec::new();
        ring.push(start);
        let mut current = *next.get(&start)?;
        while current != start {
            ring.push(current);
            current = *next.get(&current)?;
            // A malformed boundary would loop forever otherwise.
            if ring.len() > next.len() {
                return None;
            }
        }

        let mut faces = Rings::default();
        push_corners(points, &ring, epsilon, &mut faces);
        Some(faces.corners)
    }

    #[test]
    fn kept_tables_start_every_face_where_new_ones_do() {
        let mut state = 7_u64;
        let mut next = |below: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % below
        };
        let mut tables = RingTables::default();
        let (mut groups, mut faces) = (Groups::default(), Rings::default());
        let (mut triangles, mut horizon) = (Vec::new(), Horizon::default());
        let mut sizes = std::collections::BTreeSet::new();
        for _ in 0..600 {
            let mut points = Vec::new();
            if next(3) == 0 {
                // A prism, whose caps have many corners.
                let sides = 3 + next(80);
                for z in [0.0, 32.0] {
                    for i in 0..sides {
                        let (y, x) = (std::f64::consts::TAU * i as f64 / sides as f64).sin_cos();
                        points.push(Vec3d::new(256.0 * x, 256.0 * y, z));
                    }
                }
            } else {
                // Corners of a coarse grid, many of them in shared planes.
                for _ in 0..4 + next(24) {
                    points.push(Vec3d::new(next(4) as f64, next(4) as f64, next(4) as f64) * 8.0);
                }
            }
            let mut distinct = Vec::new();
            distinct_points(&points, 1e-7, &mut distinct);
            if distinct.len() < 4
                || build_hull(&distinct, 1e-7, &mut triangles, &mut horizon).is_err()
            {
                continue;
            }
            merge_coplanar(
                &distinct,
                &triangles,
                1e-7,
                &mut groups,
                &mut faces,
                &mut tables,
            );
            let expected: Vec<_> = (0..groups.planes.len())
                .map(|group| groups.members(group))
                .filter_map(|m| ring_from_new_tables(&distinct, &triangles, m, 1e-7))
                .collect();
            let built: Vec<_> = (0..faces.ends.len()).map(|at| faces.ring(at)).collect();
            assert_eq!(built, expected);
            sizes.extend(built.iter().map(|face| face.len()));
        }
        assert!(sizes.contains(&4) && sizes.last() > Some(&60), "{sizes:?}");
    }

    #[test]
    fn consecutive_large_horizons_replace_the_previous_tip() {
        let mut points = Vec::new();
        for z in [-48., 48.] {
            for i in 0..16 {
                let (y, x) = (std::f64::consts::TAU * i as f64 / 16.).sin_cos();
                points.push(Vec3d::new(64. * x, 64. * y, z));
            }
        }
        // First remove the bottom cap, then all sixteen new triangles.
        // The top stays furthest from the seed plane throughout.
        points.push(Vec3d::new(0., 0., -96.));
        points.push(Vec3d::new(0., 0., -120.));
        let hull = Polyhedron::from_points(&points, 1e-7).unwrap();
        hull.check_invariant().unwrap();
        assert_eq!(hull.vertex_count(), 33);
        assert_eq!(hull.edge_count(), 64);
        assert_eq!(hull.face_count(), 33);
        assert_eq!(hull.bounds().min[2], -120.);
    }
}
