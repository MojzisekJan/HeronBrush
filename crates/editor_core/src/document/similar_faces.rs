//! Face selection by appearance, plane or edge connectivity.
use super::{node, Document, FaceRef, HashSet, Vec3d};
use geometry_math::bbox::Bbox3d;
use geometry_math::vec;
use map_model::polyhedron::FaceId;

const EDGE_TOLERANCE: f64 = 0.01;
const LINKED_ANGLE_DEGREES: f64 = 30.0;

/// How selected faces seed a broader, editable surface selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceSelection {
    /// Every editable face using any selected material.
    Material,
    /// Faces on the same oriented plane, including disconnected surfaces.
    Coplanar,
    /// Flood across shared edges while the material stays the same.
    LinkedMaterial,
    /// Flood across shared edges with at most 30 degrees between normals.
    LinkedAngle,
}

struct Surface<'a> {
    bounds: Bbox3d,
    reference: FaceRef,
    polygon: Vec<Vec3d>,
    normal: Vec3d,
    material: &'a str,
}

impl Document {
    /// Extends the selected surfaces, respecting hidden/locked layers and open groups.
    /// Angle traversal admits at most 30 degrees between adjacent faces.
    pub fn select_similar_faces(&mut self, mode: FaceSelection) -> usize {
        let seeds: HashSet<_> = self.selected_edit_faces().into_iter().collect();
        if seeds.is_empty() {
            return 0;
        }
        let open = self.open_group_contents();
        if mode == FaceSelection::Material {
            use text_utils::string_compare::ci::str_compare;
            let mut candidates = Vec::new();
            let mut names = Vec::new();
            node::visit_brushes(&self.tree.world, |id, brush, layer| {
                if !self.is_editable_on(id, layer, &open) {
                    return;
                }
                for face in 0..brush.geometry().face_count() {
                    let Some(source) = brush.source_face_index(face) else {
                        continue;
                    };
                    let reference = FaceRef { node: id, face };
                    let name = brush.faces()[source].material_name.as_str();
                    if seeds.contains(&reference) {
                        names.push(name);
                    }
                    candidates.push((reference, name));
                }
            });
            names.sort_unstable_by(|a, b| str_compare(a, b));
            names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            let faces = candidates
                .into_iter()
                .filter_map(|(reference, name)| {
                    names
                        .binary_search_by(|seed| str_compare(seed, name))
                        .ok()
                        .map(|_| reference)
                })
                .collect();
            return self.replace_face_selection(faces);
        }
        let mut surfaces = Vec::new();
        for (id, brush, layer) in node::brushes_by_layer(&self.tree.world) {
            if !self.is_editable_on(id, layer, &open) {
                continue;
            }
            for index in 0..brush.geometry().face_count() {
                let reference = FaceRef {
                    node: id,
                    face: index,
                };
                let Some(face) = brush.source_face_index(index).map(|i| &brush.faces()[i]) else {
                    continue;
                };
                let polygon = brush.geometry().face_positions(FaceId(index as u32));
                if polygon.is_empty() {
                    continue;
                }
                surfaces.push(Surface {
                    bounds: Bbox3d::merge_all(polygon.iter().copied())
                        .expect("nonempty face polygon"),
                    reference,
                    polygon,
                    normal: face.normal(),
                    material: face.material_name.as_ref(),
                });
            }
        }
        let mut chosen: HashSet<_> = surfaces
            .iter()
            .enumerate()
            .filter(|(_, s)| seeds.contains(&s.reference))
            .map(|(i, _)| i)
            .collect();
        let starts: Vec<_> = chosen.iter().copied().collect();
        match mode {
            FaceSelection::Material => unreachable!(),
            FaceSelection::Coplanar => {
                for (i, candidate) in surfaces.iter().enumerate() {
                    if starts.iter().any(|&j| {
                        let seed = &surfaces[j];
                        vec::length(candidate.normal - seed.normal) < 0.001
                            && vec::dot(seed.normal, candidate.polygon[0] - seed.polygon[0]).abs()
                                < 0.01
                    }) {
                        chosen.insert(i);
                    }
                }
            }
            FaceSelection::LinkedMaterial | FaceSelection::LinkedAngle => {
                if surfaces.is_empty() {
                    return 0;
                }
                let index =
                    super::bounds_index::BoundsIndex::build((0..surfaces.len()).collect(), &|i| {
                        surfaces[i].bounds
                    });
                let mut queue = starts;
                let mut neighbors = Vec::new();
                while let Some(at) = queue.pop() {
                    let source = &surfaces[at];
                    neighbors.clear();
                    index.query(&source.bounds.expand(EDGE_TOLERANCE), &mut neighbors);
                    for &i in &neighbors {
                        if chosen.contains(&i) {
                            continue;
                        }
                        let candidate = &surfaces[i];
                        let compatible = match mode {
                            FaceSelection::LinkedMaterial => {
                                candidate.material.eq_ignore_ascii_case(source.material)
                            }
                            _ => {
                                vec::dot(candidate.normal, source.normal)
                                    >= (LINKED_ANGLE_DEGREES.to_radians()).cos() - 1e-6
                            }
                        };
                        if compatible && shares_edge(&source.polygon, &candidate.polygon) {
                            chosen.insert(i);
                            queue.push(i);
                        }
                    }
                }
            }
        }
        let faces: HashSet<_> = chosen.into_iter().map(|i| surfaces[i].reference).collect();
        self.replace_face_selection(faces)
    }
    fn replace_face_selection(&mut self, faces: HashSet<FaceRef>) -> usize {
        let count = faces.len();
        if !faces.is_empty() {
            self.selection.clear();
            self.face_selection = faces;
            self.mark_selection_changed();
        }
        count
    }
}
fn shares_edge(a: &[Vec3d], b: &[Vec3d]) -> bool {
    (0..a.len()).any(|i| {
        (0..b.len()).any(|j| {
            super::selection::segments_overlap(
                (a[i], a[(i + 1) % a.len()]),
                (b[j], b[(j + 1) % b.len()]),
                EDGE_TOLERANCE,
            )
        })
    })
}
