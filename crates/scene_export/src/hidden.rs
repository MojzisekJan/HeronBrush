//! Finds faces that are pressed against another brush and cannot be seen.
//!
//! Within one solid they are thrown away. Across solids they are only reported:
//! whether the cover ever moves is something only the mapper knows.

use crate::grouping::Groups;
use crate::map::{Brush, Entity};
use crate::math::{self, base_winding_around_into, clip_polygon_in_place, Plane, Vec3};
use rayon::prelude::*;
use smallvec::SmallVec;

/// One face that has something flat against it.
#[derive(Debug, Clone)]
pub struct Hidden {
    pub place: Where,
    /// Which face of that brush, counted as the map file lists them.
    pub face: usize,
    pub texture: String,
    /// The brush pressed against it.
    pub covered_by: Where,
    /// The middle of the face, in map units.
    pub at: Vec3,
    /// How big the face is, in square map units, so the worst are worth doing
    /// first.
    pub area: f64,
}

/// Which brush, in the terms the mapper uses.
#[derive(Debug, Clone)]
pub struct Where {
    pub entity: usize,
    pub classname: String,
    pub brush: usize,
}

impl std::fmt::Display for Where {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} (entity {}) brush {}",
            self.classname, self.entity, self.brush
        )
    }
}

impl std::fmt::Display for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} face {} (`{}`, {:.0} units square, around ({:.0} {:.0} {:.0})) is covered by {} in the rest pose and may become visible when a solid moves",
            self.place,
            self.face,
            self.texture,
            self.area,
            self.at.x,
            self.at.y,
            self.at.z,
            self.covered_by
        )
    }
}

struct FaceShape<'a> {
    entity: usize,
    brush: usize,
    classname: &'a str,
    face: usize,
    texture: &'a str,
    plane: Plane,
    points: SmallVec<[Vec3; 4]>,
    area: f64,
}

impl FaceShape<'_> {
    fn place(&self) -> Where {
        Where {
            entity: self.entity,
            brush: self.brush,
            classname: self.classname.to_owned(),
        }
    }
}

/// How far off a plane a face may be and still count as lying on it.
const ON_THE_PLANE: f64 = 0.05;
/// And how far outside the covering face a corner may stray, in map units.
const INSIDE: f64 = 0.05;
/// Faces smaller than this are not worth anybody's afternoon.
const WORTH_MENTIONING: f64 = 16.0;

/// Every face that another brush is flat against, in map units.
///
/// `is_tool` says which textures already mean "do not draw this". A face hidden
/// by one is not hidden, because skip leaves a hole to see through.
pub fn find(entities: &[Entity], is_tool: impl Fn(&str) -> bool) -> Vec<Hidden> {
    let mut shapes: Vec<FaceShape> = Vec::new();
    for (entity_index, entity) in entities.iter().enumerate() {
        shapes.extend(shapes_of(&entity.brushes, entity_index, entity.classname()));
    }
    reports(&shapes, is_tool)
}

fn reports(shapes: &[FaceShape<'_>], is_tool: impl Fn(&str) -> bool) -> Vec<Hidden> {
    pairs(shapes, is_tool, false)
        .into_iter()
        .map(|(a, b)| Hidden {
            place: shapes[a].place(),
            face: shapes[a].face,
            texture: shapes[a].texture.to_owned(),
            covered_by: shapes[b].place(),
            at: middle(&shapes[a].points),
            area: shapes[a].area,
        })
        .collect()
}

/// Clip the faces once for both the local cull and the global warning pass.
/// Only the texture changes between passes. Mirror that change on the shapes
/// before writing it back to the entities whose strings they borrow.
pub(crate) fn cull_and_report(
    entities: &mut [Entity],
    skip: &str,
    is_tool: impl Fn(&str) -> bool,
) -> (usize, Vec<Hidden>) {
    let mut shapes = Vec::new();
    let mut skipped = Vec::new();
    let mut solids = 0;
    for (index, entity) in entities.iter().enumerate() {
        if entity.brushes.is_empty() {
            continue;
        }
        solids += 1;
        let start = shapes.len();
        shapes.extend(shapes_of(&entity.brushes, index, entity.classname()));
        let local = &mut shapes[start..];
        for (face, _) in pairs(local, &is_tool, false) {
            let shape = &mut local[face];
            shape.texture = skip;
            skipped.push((index, shape.brush, shape.face));
        }
    }
    // Removing eligible faces from a single solid cannot create new covers.
    // A custom skip marker need not be recognised as a tool, however.
    let warnings = if solids < 2 && is_tool(skip) {
        Vec::new()
    } else {
        reports(&shapes, is_tool)
    };
    drop(shapes);
    let skip: std::sync::Arc<str> = skip.into();
    for &(entity, brush, face) in &skipped {
        entities[entity].brushes[brush].faces[face].texture = skip.clone();
    }
    (skipped.len(), warnings)
}

/// The faces of one solid that another brush of it is flat against.
///
/// Safe to throw away: two brushes of one solid never move apart.
pub fn within(brushes: &[Brush], is_tool: impl Fn(&str) -> bool) -> Vec<(usize, usize)> {
    let shapes = shapes_of(brushes, 0, "");
    pairs(&shapes, is_tool, false)
        .into_iter()
        .map(|(a, _)| (shapes[a].brush, shapes[a].face))
        .collect()
}

/// Editor omission also includes exactly matching faces. The export builder
/// normally removes those in its separate shared-face pass.
pub fn covered_faces(brushes: &[Brush], is_tool: impl Fn(&str) -> bool) -> Vec<(usize, usize)> {
    let shapes = shapes_of(brushes, 0, "");
    pairs(&shapes, is_tool, true)
        .into_iter()
        .map(|(a, _)| (shapes[a].brush, shapes[a].face))
        .collect()
}

/// Brushes swallowed whole by another brush of the same solid. Callers with
/// mixed tool materials must first exclude brushes that leave an opening.
pub fn swallowed(brushes: &[Brush]) -> Vec<usize> {
    swallowed_where(brushes, |_| true)
}

/// Exclude both the cover and the candidate when their material has a separate
/// role. A clip volume cannot hide its contents, and an enclosed pivot matters.
pub(crate) fn swallowed_where(
    brushes: &[Brush],
    eligible: impl Fn(&Brush) -> bool + Sync,
) -> Vec<usize> {
    if brushes.len() < 2 {
        return Vec::new();
    }
    // The corners of 64 brushes at a time in one list, with where those of each brush end.
    const CHUNK: usize = 64;
    let cut = |brushes: &[Brush]| {
        let mut points = Vec::with_capacity(brushes.iter().map(|b| b.faces.len() * 4).sum());
        let mut ends = [0; CHUNK];
        for (brush, end) in brushes.iter().zip(&mut ends) {
            if eligible(brush) {
                crate::overlap::add_corners_of(&brush.planes(), &mut points);
            }
            *end = points.len();
        }
        (points, ends)
    };
    let chunks: Vec<(Vec<Vec3>, [usize; CHUNK])> = if brushes.len() >= CHUNK {
        brushes.par_chunks(CHUNK).map(cut).collect()
    } else {
        vec![cut(brushes)]
    };
    let corners = |brush: usize| {
        let (points, ends) = &chunks[brush / CHUNK];
        let at = brush % CHUNK;
        let start = if at == 0 { 0 } else { ends[at - 1] };
        &points[start..ends[at]]
    };
    let boxes: Vec<(Vec3, Vec3)> = (0..brushes.len()).map(|i| bounds_of(corners(i))).collect();
    // A brush left open on one side has no end there, so it encloses nothing.
    let closed: Vec<bool> = brushes
        .iter()
        .enumerate()
        .map(|(i, brush)| !crate::geometry::runs_off_open_brush(&brush.planes(), corners(i)))
        .collect();

    // Swept, so brushes nowhere near each other are never compared. Without it
    // ten thousand brushes spend seconds asking every brush about every other.
    let mut order: Vec<usize> = (0..brushes.len())
        .filter(|&i| corners(i).len() >= 4)
        .collect();
    order.sort_by(|a, b| {
        boxes[*a]
            .0
            .x
            .partial_cmp(&boxes[*b].0.x)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut gone = vec![false; brushes.len()];
    for (place, &i) in order.iter().enumerate() {
        for &j in order.iter().skip(place + 1) {
            // Past the end of this one in x, and so is everything after it.
            if boxes[j].0.x > boxes[i].1.x + ON_THE_PLANE {
                break;
            }
            // Both ways round: the sweep only says the two are near each other,
            // not which of them is the bigger.
            let i_in_j = fits(boxes[i], boxes[j]) && inside(corners(i), &brushes[j]);
            let j_in_i = fits(boxes[j], boxes[i]) && inside(corners(j), &brushes[i]);
            if i_in_j && j_in_i {
                // The same brush drawn twice. One of them has to stay, or the
                // wall disappears; the first one keeps its place.
                gone[i.max(j)] = true;
            } else if i_in_j && closed[j] {
                gone[i] = true;
            } else if j_in_i && closed[i] {
                gone[j] = true;
            }
        }
    }
    (0..brushes.len()).filter(|i| gone[*i]).collect()
}

/// Whether one box sits inside another.
fn fits(inner: (Vec3, Vec3), outer: (Vec3, Vec3)) -> bool {
    inner.0.x >= outer.0.x - ON_THE_PLANE
        && inner.0.y >= outer.0.y - ON_THE_PLANE
        && inner.0.z >= outer.0.z - ON_THE_PLANE
        && inner.1.x <= outer.1.x + ON_THE_PLANE
        && inner.1.y <= outer.1.y + ON_THE_PLANE
        && inner.1.z <= outer.1.z + ON_THE_PLANE
}

fn bounds_of(points: &[Vec3]) -> (Vec3, Vec3) {
    let mut low = Vec3::splat(f64::INFINITY);
    let mut high = Vec3::splat(f64::NEG_INFINITY);
    for p in points {
        low = low.min(*p);
        high = high.max(*p);
    }
    (low, high)
}

/// Whether every corner sits behind every plane of a brush.
fn inside(points: &[Vec3], brush: &Brush) -> bool {
    points.iter().all(|point| {
        brush
            .faces
            .iter()
            .all(|face| face.plane.distance_to(*point) <= ON_THE_PLANE)
    })
}

fn shapes_of<'a>(brushes: &'a [Brush], entity: usize, classname: &'a str) -> Vec<FaceShape<'a>> {
    let add_brush = |out: &mut Vec<FaceShape<'a>>, brush_index: usize, brush: &'a Brush| {
        let planes = brush.planes();
        crate::math::with_cutting_lists(|points, scratch| {
            for (face_index, face) in brush.faces.iter().enumerate() {
                winding_of(&planes, face_index, points, scratch);
                // The build drops a face that runs off an open brush, so it covers nothing.
                if points.len() < 3 || crate::geometry::runs_off_open_brush(&planes, points) {
                    continue;
                }
                out.push(FaceShape {
                    entity,
                    classname,
                    brush: brush_index,
                    face: face_index,
                    texture: &face.texture,
                    plane: face.plane,
                    points: SmallVec::from_slice(points),
                    area: area_of(points),
                });
            }
        });
    };
    let several = |first: usize, brushes: &'a [Brush]| {
        let mut out = Vec::with_capacity(brushes.iter().map(|brush| brush.faces.len()).sum());
        for (at, brush) in brushes.iter().enumerate() {
            add_brush(&mut out, first + at, brush);
        }
        out
    };
    // Cutting each face out of its brush is the expensive part and one brush
    // knows nothing of the next, so a big level does it on every core.
    if brushes.len() >= 64 {
        brushes
            .par_chunks(64)
            .enumerate()
            .flat_map_iter(|(chunk, brushes)| several(chunk * 64, brushes))
            .collect()
    } else {
        several(0, brushes)
    }
}

fn pairs(
    shapes: &[FaceShape<'_>],
    is_tool: impl Fn(&str) -> bool,
    include_equal: bool,
) -> Vec<(usize, usize)> {
    // Only faces sharing a surface can hide each other. Two faces of one surface
    // facing opposite ways have the same key.
    let shape_indices = shapes.iter().enumerate();
    let mut by_surface =
        Groups::by_key(shape_indices.map(|(i, shape)| (surface_key(&shape.plane), i)));

    let mut found = Vec::new();
    let (mut forward, mut backward) = (Vec::new(), Vec::new());
    for group in 0..by_surface.len() {
        let group = by_surface.get_mut(group);
        if group.len() < 2 {
            continue;
        }
        // Biggest first, so the search stops as soon as the candidates are too small
        // to cover anything.
        group.sort_by(|a, b| {
            shapes[*b]
                .area
                .partial_cmp(&shapes[*a].area)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Only a face looking the other way can cover one, so each face looks through
        // the other side's list alone. A big floor is one surface with thousands of
        // faces all looking the same way, and asking each of every other was seconds.
        let reference = shapes[group[0]].plane.normal;
        forward.clear();
        backward.clear();
        for &i in group.iter() {
            if shapes[i].plane.normal.dot(reference) > 0.0 {
                forward.push(i);
            } else {
                backward.push(i);
            }
        }
        for &a in group.iter() {
            if is_tool(shapes[a].texture) {
                continue;
            }
            let area = shapes[a].area;
            if area < WORTH_MENTIONING {
                continue;
            }
            let facing = if shapes[a].plane.normal.dot(reference) > 0.0 {
                &backward
            } else {
                &forward
            };
            for &b in facing.iter() {
                // Faces of the same size meeting exactly are thrown away by the
                // build already. Sorted biggest first, so once one is too small
                // so is the rest.
                if if include_equal {
                    shapes[b].area + 0.001 < area
                } else {
                    shapes[b].area <= area + 1.0
                } {
                    break;
                }
                if a == b
                    || shapes[a].brush == shapes[b].brush && shapes[a].entity == shapes[b].entity
                {
                    continue;
                }
                // Facing each other, not the same way: two faces looking the
                // same way are two floors at the same height, not a cover.
                if shapes[a].plane.normal.dot(shapes[b].plane.normal) > -0.999 {
                    continue;
                }
                if is_tool(shapes[b].texture) {
                    continue;
                }
                if !covers(&shapes[b], &shapes[a]) {
                    continue;
                }
                found.push((a, b));
                break;
            }
        }
    }
    found.sort_by(|&(a, _), &(b, _)| {
        shapes[b]
            .area
            .partial_cmp(&shapes[a].area)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    found
}

/// A key that is the same for both sides of one surface: the normal is turned
/// so its first meaningful component is positive, and the distance with it.
fn surface_key(plane: &Plane) -> [i64; 4] {
    let mut n = plane.normal;
    let mut d = plane.d;
    let first = if n.x.abs() > 1.0e-6 {
        n.x
    } else if n.y.abs() > 1.0e-6 {
        n.y
    } else {
        n.z
    };
    if first < 0.0 {
        n = -n;
        d = -d;
    }
    // Quantised, because two brushes drawn on the same grid line still differ
    // in the last bits of a float.
    [
        (n.x * 4096.0).round() as i64,
        (n.y * 4096.0).round() as i64,
        (n.z * 4096.0).round() as i64,
        (d * 16.0).round() as i64,
    ]
}

/// Whether `cover` swallows `face` whole. Both are convex and on one surface,
/// so every corner of one being inside the other settles it.
fn covers(cover: &FaceShape<'_>, face: &FaceShape<'_>) -> bool {
    // Same surface, allowing for the last bits of a float.
    for point in &face.points {
        if cover.plane.distance_to(*point).abs() > ON_THE_PLANE {
            return false;
        }
    }
    let normal = cover.plane.normal;
    // The points came out of `winding_of` already in polygon order -- clipping keeps a
    // convex polygon ordered -- and the edge test below settles which way round each
    // edge faces on its own, so there is nothing to sort (and nothing to clone: this
    // ran once per candidate pair, which the profile noticed).
    let edge_points = &cover.points;
    if edge_points.len() < 3 {
        return false;
    }
    // Which way round the corners were put is not worth relying on, so each
    // edge is pointed away from the middle of the face it belongs to.
    let inside = middle(edge_points);
    for i in 0..edge_points.len() {
        let from = edge_points[i];
        let to = edge_points[(i + 1) % edge_points.len()];
        let mut outward = (to - from).cross(normal).normalize_or_zero();
        if outward.dot(inside - from) > 0.0 {
            outward = -outward;
        }
        for point in &face.points {
            if outward.dot(*point - from) > INSIDE {
                return false;
            }
        }
    }
    true
}

/// Retain the capacity of both clipping buffers across faces.
fn winding_of(planes: &[Plane], face: usize, winding: &mut Vec<Vec3>, scratch: &mut Vec<Vec3>) {
    let plane = &planes[face];
    base_winding_around_into(winding, plane, plane.center(), 1.0e5);
    for (i, other) in planes.iter().enumerate() {
        if i == face {
            continue;
        }
        clip_polygon_in_place(winding, scratch, other, 1.0e-4);
        if winding.is_empty() {
            return;
        }
    }
    math::dedup_winding_in_place(winding, 1.0e-3);
}

fn middle(points: &[Vec3]) -> Vec3 {
    if points.is_empty() {
        return Vec3::ZERO;
    }
    points.iter().fold(Vec3::ZERO, |a, b| a + *b) / points.len() as f64
}

/// Area of a flat convex polygon, by fanning it into triangles.
fn area_of(points: &[Vec3]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 1..points.len() - 1 {
        total += (points[i] - points[0])
            .cross(points[i + 1] - points[0])
            .length()
            * 0.5;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{Brush, Entity, Face, UvFormat};
    use crate::math::Vec2;

    fn box_brush(min: Vec3, max: Vec3, textures: [&str; 6]) -> Brush {
        let sides = [
            (Vec3::X, max.x),
            (-Vec3::X, -min.x),
            (Vec3::Y, max.y),
            (-Vec3::Y, -min.y),
            (Vec3::Z, max.z),
            (-Vec3::Z, -min.z),
        ];
        Brush {
            faces: sides
                .into_iter()
                .zip(textures)
                .map(|((normal, d), texture)| Face {
                    plane: Plane { normal, d },
                    points: [Vec3::ZERO; 3],
                    texture: texture.into(),
                    format: UvFormat::Valve220,
                    uv_axes: [Vec3::X, Vec3::Y],
                    offset: Vec2::ZERO,
                    rotation: 0.0,
                    scale: Vec2::new(1.0, 1.0),
                    surface: None,
                })
                .collect(),
        }
    }

    fn plain(min: Vec3, max: Vec3) -> Brush {
        box_brush(min, max, ["wall"; 6])
    }

    fn entity(classname: &str, brushes: Vec<Brush>) -> Entity {
        let mut properties = indexmap::IndexMap::new();
        properties.insert("classname".to_string(), classname.to_string());
        Entity {
            properties,
            brushes,
            source_index: 0,
            ..Default::default()
        }
    }

    fn tools(texture: &str) -> bool {
        matches!(texture, "skip" | "clip" | "origin")
    }

    #[test]
    fn shared_windings_match_separate_local_and_global_checks() {
        let world = entity(
            "worldspawn",
            vec![
                plain(
                    Vec3::new(-256.0, -256.0, -16.0),
                    Vec3::new(256.0, 256.0, 0.0),
                ),
                plain(Vec3::ZERO, Vec3::splat(32.0)),
            ],
        );
        let door = entity(
            "func_door",
            vec![plain(
                Vec3::new(64.0, 0.0, 0.0),
                Vec3::new(96.0, 32.0, 32.0),
            )],
        );
        for skip in ["skip", "custom"] {
            for mut actual in [vec![world.clone()], vec![world.clone(), door.clone()]] {
                let mut expected = actual.clone();
                for entity in &mut expected {
                    for (brush, face) in within(&entity.brushes, tools) {
                        entity.brushes[brush].faces[face].texture = skip.into();
                    }
                }
                let reports = find(&expected, tools);
                let (count, found) = cull_and_report(&mut actual, skip, tools);
                assert_eq!(count, 1);
                assert_eq!(format!("{found:?}"), format!("{reports:?}"));
                assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
            }
        }
    }

    #[test]
    fn a_crate_standing_on_a_floor_has_a_bottom_nobody_can_see() {
        let world = entity(
            "worldspawn",
            vec![
                // A wide floor, its top at z = 0.
                plain(
                    Vec3::new(-256.0, -256.0, -16.0),
                    Vec3::new(256.0, 256.0, 0.0),
                ),
                // A crate on it.
                plain(Vec3::new(0.0, 0.0, 0.0), Vec3::new(32.0, 32.0, 32.0)),
            ],
        );
        let found = find(&[world], tools);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].place.brush, 1, "the crate, not the floor");
        assert!((found[0].area - 1024.0).abs() < 0.1);
        assert!((found[0].at - Vec3::new(16.0, 16.0, 0.0)).length() < 0.01);
    }

    #[test]
    fn a_bottom_already_marked_skip_is_left_alone() {
        let mut crate_brush = plain(Vec3::new(0.0, 0.0, 0.0), Vec3::new(32.0, 32.0, 32.0));
        // The last of the six sides is the one facing down.
        crate_brush.faces[5].texture = "skip".into();
        let world = entity(
            "worldspawn",
            vec![
                plain(
                    Vec3::new(-256.0, -256.0, -16.0),
                    Vec3::new(256.0, 256.0, 0.0),
                ),
                crate_brush,
            ],
        );
        assert!(find(&[world], tools).is_empty());
    }

    #[test]
    fn a_crate_beside_the_floor_rather_than_on_it_keeps_its_bottom() {
        let world = entity(
            "worldspawn",
            vec![
                plain(Vec3::new(-256.0, -256.0, -16.0), Vec3::new(0.0, 256.0, 0.0)),
                // Hanging past the edge of that floor.
                plain(Vec3::new(16.0, 0.0, 0.0), Vec3::new(48.0, 32.0, 32.0)),
            ],
        );
        assert!(find(&[world], tools).is_empty());
    }

    #[test]
    fn a_crate_half_on_the_floor_is_not_called_hidden() {
        // Only part of the bottom is covered, so cutting the face up would be
        // the only way to save anything, and that is not what this is for.
        let world = entity(
            "worldspawn",
            vec![
                plain(
                    Vec3::new(-256.0, -256.0, -16.0),
                    Vec3::new(16.0, 256.0, 0.0),
                ),
                plain(Vec3::new(0.0, 0.0, 0.0), Vec3::new(32.0, 32.0, 32.0)),
            ],
        );
        assert!(find(&[world], tools).is_empty());
    }

    #[test]
    fn two_slabs_meeting_exactly_are_left_to_the_build() {
        // Their touching faces are the same size, which the build throws away by
        // itself.
        let world = entity(
            "worldspawn",
            vec![
                plain(Vec3::new(0.0, 0.0, -16.0), Vec3::new(64.0, 64.0, 0.0)),
                plain(Vec3::new(64.0, 0.0, -16.0), Vec3::new(128.0, 64.0, 0.0)),
            ],
        );
        assert!(find(&[world], tools).is_empty());
    }

    #[test]
    fn a_crate_left_inside_a_pillar_goes_altogether() {
        let brushes = vec![
            plain(Vec3::ZERO, Vec3::splat(128.0)),
            plain(Vec3::splat(32.0), Vec3::splat(64.0)),
        ];
        assert_eq!(swallowed(&brushes), vec![1]);
    }

    #[test]
    fn a_crate_poking_out_of_a_pillar_stays() {
        let brushes = vec![
            plain(Vec3::ZERO, Vec3::splat(128.0)),
            plain(Vec3::splat(96.0), Vec3::splat(160.0)),
        ];
        assert!(swallowed(&brushes).is_empty());
    }

    #[test]
    fn the_same_brush_drawn_twice_leaves_one_behind() {
        // Each is inside the other, so without care both would go and the wall
        // would vanish. The first one keeps its place.
        let brushes = vec![
            plain(Vec3::ZERO, Vec3::splat(64.0)),
            plain(Vec3::ZERO, Vec3::splat(64.0)),
        ];
        assert_eq!(swallowed(&brushes), vec![1]);
    }

    #[test]
    fn a_crate_on_a_floor_of_the_same_solid_is_handed_back_as_a_face_to_drop() {
        let brushes = vec![
            plain(
                Vec3::new(-256.0, -256.0, -16.0),
                Vec3::new(256.0, 256.0, 0.0),
            ),
            plain(Vec3::new(0.0, 0.0, 0.0), Vec3::new(32.0, 32.0, 32.0)),
        ];
        let gone = within(&brushes, tools);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].0, 1, "the crate");
        assert_eq!(gone[0].1, 5, "its bottom");
    }

    #[test]
    fn a_face_hidden_by_a_door_is_still_reported_but_says_which_door() {
        let world = entity(
            "worldspawn",
            vec![plain(
                Vec3::new(-256.0, -256.0, -16.0),
                Vec3::new(256.0, 256.0, 0.0),
            )],
        );
        let door = entity(
            "func_door",
            vec![plain(Vec3::new(0.0, 0.0, 0.0), Vec3::new(32.0, 32.0, 96.0))],
        );
        let found = find(&[world, door], tools);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].place.classname, "func_door");
        assert_eq!(found[0].covered_by.classname, "worldspawn");
    }

    #[test]
    fn a_brush_open_at_the_top_hides_nothing_above_it() {
        let mut open = plain(Vec3::ZERO, Vec3::splat(128.0));
        open.faces.retain(|face| face.plane.normal != Vec3::Z);
        let above = plain(Vec3::new(32.0, 32.0, 512.0), Vec3::new(64.0, 64.0, 544.0));
        assert!(swallowed(&[open.clone(), above.clone()]).is_empty());
        assert!(swallowed(&[above.clone(), open.clone()]).is_empty());
        // A second copy of it still goes, or its faces would be drawn twice.
        assert_eq!(swallowed(&[open.clone(), open.clone()]), vec![1]);
        // Its side has no end either, so it covers no face next to it.
        let beside = plain(Vec3::new(128.0, 32.0, 512.0), Vec3::new(160.0, 64.0, 544.0));
        assert!(covered_faces(&[open, beside.clone()], |_| false).is_empty());
        let tall = plain(Vec3::ZERO, Vec3::new(128.0, 128.0, 1024.0));
        assert_eq!(swallowed(&[tall.clone(), above]), vec![1]);
        assert_eq!(covered_faces(&[tall, beside], |_| false).len(), 1);
    }
}
