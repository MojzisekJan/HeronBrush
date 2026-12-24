//! Building a [`Polyhedron`] from face polygons.
//!
//! The half-edge topology is derived rather than given: each face contributes one
//! half-edge per boundary edge, and half-edges running between the same two vertices in
//! opposite directions are paired into an edge. A closed convex polyhedron pairs up
//! exactly, which is what [`Polyhedron::from_faces`] checks.

use std::hash::BuildHasher;
use std::sync::Arc;

use rustc_hash::{FxBuildHasher, FxHashMap};

use geometry_math::bbox::Bbox;
use geometry_math::plane;
use geometry_math::scalar::Float;
use geometry_math::vec::Vector;

use super::near::NearPoints;
use super::{Edge, EdgeId, Face, FaceId, HalfEdge, HalfEdgeId, Polyhedron, Vertex, VertexId};

/// Why a polyhedron could not be built from a set of face polygons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// Fewer than four faces were given, so they cannot enclose a volume.
    NotEnoughFaces {
        /// How many faces were given.
        given: usize,
    },
    /// A face had fewer than three distinct vertices.
    DegenerateFace {
        /// Which face, by its position in the input.
        face: usize,
        /// How many distinct vertices it had.
        vertices: usize,
    },
    /// A face's vertices are colinear or coincident, so they define no plane.
    FaceHasNoPlane {
        /// Which face, by its position in the input.
        face: usize,
    },
    /// The same directed edge appeared on two different faces.
    ///
    /// In a consistently wound mesh each directed edge belongs to exactly one face; a
    /// repeat means two faces are wound the same way where they meet.
    DuplicateDirectedEdge {
        /// The edge's endpoints.
        from: usize,
        /// The edge's endpoints.
        to: usize,
    },
    /// A half-edge had no counterpart running the other way, so the mesh has a hole.
    OpenEdge {
        /// The edge's endpoints.
        from: usize,
        /// The edge's endpoints.
        to: usize,
    },
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::NotEnoughFaces { given } => write!(
                f,
                "a polyhedron needs at least 4 faces to enclose a volume, got {given}"
            ),
            BuildError::DegenerateFace { face, vertices } => write!(
                f,
                "face {face} has {vertices} distinct vertices, which is fewer than 3"
            ),
            BuildError::FaceHasNoPlane { face } => {
                write!(f, "the vertices of face {face} do not define a plane")
            }
            BuildError::DuplicateDirectedEdge { from, to } => write!(
                f,
                "the edge from vertex {from} to {to} appears on more than one face, so the faces are not wound consistently"
            ),
            BuildError::OpenEdge { from, to } => write!(
                f,
                "the edge from vertex {from} to {to} has no neighbouring face, so the mesh is not closed"
            ),
        }
    }
}

impl std::error::Error for BuildError {}

impl<T: Float> Polyhedron<T> {
    /// Builds a polyhedron from its face polygons.
    ///
    /// Each face is a list of vertices wound clockwise when seen from outside the
    /// polyhedron, as described in the module documentation. Vertices closer together
    /// than `epsilon` are treated as the same vertex, which is how faces get stitched to
    /// their neighbours.
    pub fn from_faces(faces: &[Vec<Vector<T, 3>>], epsilon: T) -> Result<Self, BuildError> {
        Self::from_polygons(faces.iter().map(|face| face.iter().copied()), epsilon)
    }

    /// The hull has vertex indices already. Read their positions in winding order
    /// without materialising a fresh vector of points for each polygon.
    pub(super) fn from_polygons<P>(
        faces: impl ExactSizeIterator<Item = P> + Clone,
        epsilon: T,
    ) -> Result<Self, BuildError>
    where
        P: ExactSizeIterator<Item = Vector<T, 3>>,
    {
        Self::from_polygons_in(Buffers::default(), faces, epsilon)
    }

    /// [`Self::from_polygons`] in the buffers of a solid that is no longer needed.
    pub(super) fn from_polygons_in<P>(
        buffers: Buffers<T>,
        faces: impl ExactSizeIterator<Item = P> + Clone,
        epsilon: T,
    ) -> Result<Self, BuildError>
    where
        P: ExactSizeIterator<Item = Vector<T, 3>>,
    {
        if faces.len() < 4 {
            return Err(BuildError::NotEnoughFaces { given: faces.len() });
        }
        // Limit speculative reservations for malformed input. For ordinary closed
        // meshes the number of corners predicts both half-edges and vertices.
        let face_count = faces.len().min(4096);
        let corners = faces
            .clone()
            .take(face_count)
            .map(|p| p.len().min(64))
            .sum();
        let mut builder = Builder::new(buffers, epsilon, face_count, corners);
        for (index, face) in faces.enumerate() {
            builder.add_face(index, face)?;
        }
        builder.finish()
    }

    /// Builds the polyhedron that a cut leaves: `kept` holds what is left of the old
    /// faces, and `cap` is the face the cut made.
    ///
    /// A cut beside an edge can leave a strip of a face narrower than `epsilon`. Its long
    /// sides become one edge once their ends merge, and the faces on both sides of the
    /// strip then meet there, so the strip is left out. The returned list tells which of
    /// `kept` each face came from; the cap is the last face and is not in the list.
    pub(super) fn from_cut(
        kept: &[Vec<Vector<T, 3>>],
        cap: &[Vector<T, 3>],
        epsilon: T,
    ) -> Result<(Self, Vec<usize>), BuildError> {
        let corners = kept.iter().map(Vec::len).sum::<usize>() + cap.len();
        let mut builder = Builder::new(Buffers::default(), epsilon, kept.len() + 1, corners);
        let mut sources = Vec::with_capacity(kept.len());
        for (index, face) in kept.iter().enumerate() {
            let vertices = builder.vertices.len();
            match builder.add_face(index, face.iter().copied()) {
                Ok(()) => sources.push(index),
                Err(BuildError::DegenerateFace { .. }) => {
                    // A vertex this strip added has no edge leaving it yet.
                    builder.vertices.truncate(vertices);
                    builder.near.clear();
                }
                Err(error) => return Err(error),
            }
        }
        builder.add_face(kept.len(), cap.iter().copied())?;
        if builder.faces.len() < 4 {
            return Err(BuildError::NotEnoughFaces {
                given: builder.faces.len(),
            });
        }
        Ok((builder.finish()?, sources))
    }

    /// Builds the polyhedron of an axis aligned box.
    ///
    /// This is the starting point for building a brush from planes: the box is the
    /// editable world, and each plane clips a piece off it.
    pub fn from_bbox(bounds: &Bbox<T, 3>) -> Result<Self, BuildError> {
        let faces = bounds.faces();
        Self::from_polygons(
            faces.iter().map(|f| f.vertices.iter().copied()),
            T::ALMOST_ZERO,
        )
    }
}

/// The lists a solid keeps for itself.
pub(super) struct Buffers<T> {
    pub(super) vertices: Vec<Vertex<T>>,
    pub(super) faces: Vec<Face<T>>,
}

impl<T> Default for Buffers<T> {
    fn default() -> Self {
        Self {
            vertices: Vec::new(),
            faces: Vec::new(),
        }
    }
}

/// Lists a builder leaves for the next one on its thread: a drag builds every dragged
/// solid again on each step.
#[derive(Default)]
struct Tables {
    half_edges: Vec<HalfEdge>,
    edges: Vec<Edge>,
    /// Maps a directed vertex pair to the half-edge running along it, so a half-edge can
    /// find the one facing it.
    directed: FxHashMap<(u32, u32), HalfEdgeId>,
    /// How the corners of recent solids were joined, by a hash of the half-edges. Most
    /// solids of a map are boxes, and all of them share one copy.
    joined: FxHashMap<u64, Joined>,
}

type Joined = (Arc<[HalfEdge]>, Arc<[Edge]>);

impl Tables {
    /// The half-edges and edges of the solid just built, shared with an earlier one that
    /// has the same. The half-edges name their edges, so comparing them is enough.
    fn shared(&mut self) -> Joined {
        let hash = FxBuildHasher.hash_one(self.half_edges.as_slice());
        if let Some(known) = self.joined.get(&hash) {
            if *known.0 == *self.half_edges {
                return known.clone();
            }
        }
        let new: Joined = (
            self.half_edges.as_slice().into(),
            self.edges.as_slice().into(),
        );
        if self.half_edges.len() <= KEPT_CORNERS {
            if self.joined.len() == KEPT_JOINED {
                self.joined.clear();
            }
            self.joined.insert(hash, new.clone());
        }
        new
    }
}

/// Tables larger than this are not kept, since emptying one takes as long as its size.
const KEPT_CORNERS: usize = 512;

/// How many ways of joining corners a thread remembers.
const KEPT_JOINED: usize = 256;

thread_local! {
    static TABLES: std::cell::Cell<Tables> = std::cell::Cell::default();
}

/// Accumulates vertices and half-edges while faces are added, then ties them together.
struct Builder<T> {
    epsilon: T,
    vertices: Vec<Vertex<T>>,
    faces: Vec<Face<T>>,
    tables: Tables,
    near: NearPoints,
}

// Two half-edges per edge, so this value cannot be a valid edge id in a
// mesh whose half-edge ids fit in u32. It never escapes the builder.
const UNPAIRED: EdgeId = EdgeId(u32::MAX);

impl<T: Float> Builder<T> {
    fn new(buffers: Buffers<T>, epsilon: T, faces: usize, corners: usize) -> Self {
        // Euler's formula for a closed convex hull. Duplicate points can
        // change the count, so these are only capacity hints.
        let vertex_count = (corners / 2 + 2).saturating_sub(faces);
        let Buffers {
            mut vertices,
            faces: mut face_list,
        } = buffers;
        vertices.clear();
        vertices.reserve_exact(vertex_count);
        face_list.clear();
        face_list.reserve_exact(faces);
        let mut tables = TABLES.take();
        tables.half_edges.clear();
        tables.half_edges.reserve(corners);
        tables.edges.clear();
        tables.directed.clear();
        tables.directed.reserve(corners);
        Self {
            epsilon,
            vertices,
            faces: face_list,
            tables,
            near: NearPoints::default(),
        }
    }

    /// A newly seen vertex cannot duplicate the first or previous vertex
    /// of this ring. Its first outgoing half-edge is therefore already known.
    fn vertex_at(&mut self, position: Vector<T, 3>, offset: usize) -> VertexId {
        let vertices = &self.vertices;
        let known = self.near.first(
            vertices.len(),
            |index| vertices[index].position,
            position,
            self.epsilon,
        );
        if let Some(index) = known {
            return VertexId::from_index(index);
        }
        self.vertices.push(Vertex {
            position,
            leaving: HalfEdgeId::from_index(self.tables.half_edges.len() + offset),
        });
        VertexId::from_index(self.vertices.len() - 1)
    }

    fn add_face(
        &mut self,
        index: usize,
        polygon: impl ExactSizeIterator<Item = Vector<T, 3>>,
    ) -> Result<(), BuildError> {
        // Resolve the polygon's points to vertex ids, dropping any that repeat the
        // previous one after snapping.
        let mut ring = smallvec::SmallVec::<[VertexId; 8]>::with_capacity(polygon.len());
        for point in polygon {
            let id = self.vertex_at(point, ring.len());
            if ring.last() != Some(&id) {
                ring.push(id);
            }
        }
        if ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() < 3 {
            return Err(BuildError::DegenerateFace {
                face: index,
                vertices: ring.len(),
            });
        }

        let face_plane = plane::from_points(
            self.vertices[ring[0].index()].position,
            self.vertices[ring[1].index()].position,
            self.vertices[ring[2].index()].position,
        )
        .ok_or(BuildError::FaceHasNoPlane { face: index })?;

        let face_id = FaceId::from_index(self.faces.len());
        let base = self.tables.half_edges.len();
        let count = ring.len();

        for (offset, origin) in ring.iter().enumerate() {
            let id = HalfEdgeId::from_index(base + offset);
            let next = HalfEdgeId::from_index(base + (offset + 1) % count);
            let previous = HalfEdgeId::from_index(base + (offset + count - 1) % count);

            let destination = ring[(offset + 1) % count];
            let key = (origin.0, destination.0);
            if self.tables.directed.insert(key, id).is_some() {
                return Err(BuildError::DuplicateDirectedEdge {
                    from: origin.index(),
                    to: destination.index(),
                });
            }

            self.tables.half_edges.push(HalfEdge {
                edge: UNPAIRED,
                origin: *origin,
                face: face_id,
                next,
                previous,
            });
        }

        self.faces.push(Face {
            plane: face_plane,
            first: HalfEdgeId::from_index(base),
        });
        Ok(())
    }

    /// Pairs up opposing half-edges into edges and assembles the finished polyhedron.
    fn finish(self) -> Result<Polyhedron<T>, BuildError> {
        let Self {
            vertices,
            faces,
            mut tables,
            ..
        } = self;
        let Tables {
            half_edges,
            edges,
            directed,
            ..
        } = &mut tables;

        edges.reserve(half_edges.len() / 2);
        for index in 0..half_edges.len() {
            let half_edge = &half_edges[index];
            let id = HalfEdgeId::from_index(index);
            if half_edge.edge != UNPAIRED {
                continue;
            }

            let from = half_edge.origin;
            let to = half_edges[half_edge.next.index()].origin;
            let twin = *directed.get(&(to.0, from.0)).ok_or(BuildError::OpenEdge {
                from: from.index(),
                to: to.index(),
            })?;

            let edge_id = EdgeId::from_index(edges.len());
            edges.push(Edge {
                first: id,
                second: twin,
            });
            half_edges[index].edge = edge_id;
            half_edges[twin.index()].edge = edge_id;
        }

        let bounds = Bbox::merge_all(vertices.iter().map(|v| v.position))
            .expect("a polyhedron with four faces has vertices");

        let (half_edges, edges) = tables.shared();
        let mesh = Polyhedron {
            vertices,
            half_edges,
            edges,
            faces,
            bounds,
        };
        if tables.directed.capacity() <= KEPT_CORNERS {
            TABLES.set(tables);
        }
        Ok(mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geometry_math::bbox::Bbox3d;

    #[test]
    fn snapped_duplicates_preserve_first_outgoing_edges() {
        let bounds = Bbox3d::from_scalars(-2., 2.);
        let expected = Polyhedron::from_bbox(&bounds).unwrap();
        let mut faces = Vec::new();
        for face in bounds.faces() {
            let mut corners = Vec::new();
            for p in face.vertices {
                let mut near = p;
                near[0] += 1e-9;
                corners.extend([p, near]);
            }
            corners.push(corners[0]);
            faces.push(corners);
        }
        let mesh = Polyhedron::from_faces(&faces, 1e-7).unwrap();
        mesh.check_invariant().unwrap();
        assert_eq!(mesh.vertex_count(), expected.vertex_count());
        for (v, reference) in mesh.vertices.iter().zip(&expected.vertices) {
            assert_eq!(v.position, reference.position);
            assert_eq!(v.leaving, reference.leaving);
        }
        assert_eq!(mesh.edge_count(), expected.edge_count());
        for (e, reference) in mesh.edges.iter().zip(expected.edges()) {
            assert_eq!((e.first, e.second), (reference.first, reference.second));
        }
        faces.pop();
        assert!(matches!(
            Polyhedron::from_faces(&faces, 1e-7),
            Err(BuildError::OpenEdge { .. })
        ));
        faces.push(faces[0].clone());
        assert!(matches!(
            Polyhedron::from_faces(&faces, 1e-7),
            Err(BuildError::DuplicateDirectedEdge { .. })
        ));
    }
}
