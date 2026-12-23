//! Which faces the panels and gizmos work on, found once per change of the document.
//!
//! Finding them walks every brush of the map, and the face panels and the handles in the
//! 3D view ask many times a frame while nothing has changed.

use std::cell::RefCell;
use std::rc::Rc;

use editor_core::document::{Document, FaceRef};
use geometry_math::vec::Vec3d;
use map_model::brush_face::BrushFace;

/// Which document, and what state of its geometry and selection.
type Key = (u64, u64);

fn key(document: &Document) -> Key {
    (document.generation(), document.revision())
}

#[derive(Default)]
struct Cache {
    edited: Option<(Key, Option<FaceRef>)>,
    at: Option<(Key, Vec<Vec3d>, Rc<Vec<FaceRef>>)>,
    paintable: Option<(Key, usize)>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// The face [`Document::face_to_edit`] names.
pub fn edited(document: &Document) -> Option<FaceRef> {
    // The face tool's targets change without a new revision, and are few.
    if !document.has_face_selection() {
        if let Some(target) = document.selected_edit_faces().first() {
            return Some(*target);
        }
    }
    let key = key(document);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        match cache.edited {
            Some((at, face)) if at == key => face,
            _ => {
                let face = document.face_to_edit().map(|(reference, _)| reference);
                cache.edited = Some((key, face));
                face
            }
        }
    })
}

/// [`Document::face_to_edit`].
pub fn edited_face(document: &Document) -> Option<(FaceRef, &BrushFace)> {
    let reference = edited(document)?;
    Some((reference, document.face_at(reference)?))
}

/// [`Document::face_to_edit_polygon`].
pub fn edited_polygon(document: &Document) -> Option<Vec<Vec3d>> {
    let reference = edited(document)?;
    Some(
        document
            .brush(reference.node)?
            .geometry()
            .face_positions(map_model::polyhedron::FaceId(reference.face as u32)),
    )
}

/// [`Document::faces_at`].
pub fn faces_at(document: &Document, centres: &[Vec3d]) -> Rc<Vec<FaceRef>> {
    if centres.is_empty() {
        return Rc::default();
    }
    let key = key(document);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((at, wanted, faces)) = &cache.at {
            if *at == key && wanted == centres {
                return Rc::clone(faces);
            }
        }
        let faces = Rc::new(document.faces_at(centres));
        cache.at = Some((key, centres.to_vec(), Rc::clone(&faces)));
        faces
    })
}

/// [`Document::paintable_face_count`].
pub fn paintable_face_count(document: &Document) -> usize {
    let key = key(document);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        match cache.paintable {
            Some((at, count)) if at == key => count,
            _ => {
                let count = document.paintable_face_count();
                cache.paintable = Some((key, count));
                count
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every answer, asked twice so the second one comes from the cache.
    fn agrees(document: &Document) {
        for _ in 0..2 {
            assert_eq!(
                edited(document),
                document.face_to_edit().map(|(face, _)| face)
            );
            assert_eq!(edited_polygon(document), document.face_to_edit_polygon());
            assert_eq!(
                edited_face(document).map(|(_, face)| face.plane),
                document.face_to_edit().map(|(_, face)| face.plane)
            );
            assert_eq!(
                paintable_face_count(document),
                document.paintable_face_count()
            );
            let centres: Vec<Vec3d> = document
                .face_to_edit_polygon()
                .map(|p| p.iter().fold(Vec3d::zero(), |a, b| a + *b) / p.len() as f64)
                .into_iter()
                .collect();
            assert_eq!(*faces_at(document, &centres), document.faces_at(&centres));
        }
    }

    #[test]
    fn answers_follow_the_selection_the_targets_the_geometry_and_the_document() {
        let cube = |document: &mut Document, low: f64| {
            let brush = map_model::shapes::create_cuboid(
                &document.world_bounds(),
                &geometry_math::bbox::Bbox3d::from_scalars(low, low + 64.0),
                "stone",
            )
            .unwrap();
            document.add_brushes(vec![brush]);
        };
        let mut document = Document::new(Default::default());
        agrees(&document);
        cube(&mut document, 0.0);
        agrees(&document);
        cube(&mut document, 256.0);
        agrees(&document);
        document.select_all();
        agrees(&document);
        let last = edited(&document).unwrap();
        document.set_face_edit_targets(vec![FaceRef { face: 3, ..last }]);
        assert_eq!(edited(&document).map(|f| f.face), Some(3));
        agrees(&document);
        document.set_face_edit_targets(Vec::new());
        agrees(&document);
        document.translate_selection(Vec3d::new(32.0, 0.0, 0.0));
        agrees(&document);
        document.undo();
        agrees(&document);
        document.select_face_only(FaceRef { face: 2, ..last });
        assert_eq!(edited(&document).map(|f| f.face), Some(2));
        agrees(&document);
        document.clear_selection();
        agrees(&document);
        agrees(&Document::new(Default::default()));
    }
}
