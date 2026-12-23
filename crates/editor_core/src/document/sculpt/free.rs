//! Free sculpting: brushes shaped in a 3D grid, with ground added and taken away in any
//! direction, overhangs and caves included. Each dab turns the brushes round it into a
//! grid of depths, changes the grid, and builds brushes from it again, so the result is
//! always ordinary brushes that every other tool can work on.
use super::*;
use map_model::voxel::VoxelField;
use map_model::voxel::VoxelTool;
use map_model::voxel::RANGE;

/// What a free stroke remembers between dabs.
pub(super) struct Free {
    /// How far apart the grid's samples are: the grid step.
    pub(super) step: f64,
    /// The samples the stroke's brushes were last built from, by their place on the
    /// world's grid. A dab starts from these rather than measuring the brushes again, so
    /// dab after dab adds up exactly; measured again, a small change to a narrow pit is
    /// mostly lost and the pit stops deepening.
    samples: HashMap<[i64; 3], f32>,
    /// The box round the grids of the dabs so far, where the stroke built brushes.
    reached: Option<Bbox3d>,
    /// The brushes the dabs so far built or cut. Some may be gone again.
    built: HashSet<NodeId>,
    /// A held pointer can retry the same refused dab many times.
    warned_mixed_parents: bool,
}

/// A face of the terrain with some of it on the outside.
struct Outside {
    corners: Vec<Vec3d>,
    normal: Vec3d,
    /// Points spread over its outside part.
    samples: Vec<Vec3d>,
    /// The box round its corners.
    bounds: Bbox3d,
}

/// How far `p` is from the box `bounds`: zero inside it.
fn box_distance(p: Vec3d, bounds: &Bbox3d) -> f64 {
    let gap = |a: usize| (bounds.min[a] - p[a]).max(p[a] - bounds.max[a]).max(0.0);
    vec::length(Vec3d::new(gap(0), gap(1), gap(2)))
}

/// The point of the convex polygon with `corners`, in its plane with `normal`, nearest
/// to `p`.
fn nearest_on(p: Vec3d, corners: &[Vec3d], normal: Vec3d) -> Vec3d {
    let on = p - normal * vec::dot(p - corners[0], normal);
    let n = corners.len();
    let side = |i: usize| {
        let (a, b) = (corners[i], corners[(i + 1) % n]);
        vec::dot(vec::cross(b - a, on - a), normal)
    };
    if (0..n).all(|i| side(i) >= -1e-9) || (0..n).all(|i| side(i) <= 1e-9) {
        return on;
    }
    (0..n)
        .map(|i| {
            let (a, b) = (corners[i], corners[(i + 1) % n]);
            let along = b - a;
            let t = (vec::dot(p - a, along) / vec::dot(along, along).max(1e-12)).clamp(0.0, 1.0);
            a + along * t
        })
        .min_by(|a, b| vec::length(*a - p).total_cmp(&vec::length(*b - p)))
        .unwrap_or(on)
}

/// Points spread `spacing` apart over the convex polygon with `corners`, in its plane
/// with `normal`, its corners included, where they lie within `within`.
fn spread_over(corners: &[Vec3d], normal: Vec3d, spacing: f64, within: &Bbox3d) -> Vec<Vec3d> {
    let (u, v) = square_to(normal);
    let across = |p: Vec3d| (vec::dot(p, u), vec::dot(p, v));
    let (lo, hi) = corners.iter().fold(
        (
            (f64::INFINITY, f64::INFINITY),
            (f64::NEG_INFINITY, f64::NEG_INFINITY),
        ),
        |(lo, hi), p| {
            let (a, b) = across(*p);
            ((lo.0.min(a), lo.1.min(b)), (hi.0.max(a), hi.1.max(b)))
        },
    );
    let n = corners.len();
    let inside = |p: Vec3d| {
        let side = |i: usize| {
            let (a, b) = (corners[i], corners[(i + 1) % n]);
            vec::dot(vec::cross(b - a, p - a), normal)
        };
        (0..n).all(|i| side(i) >= -1e-9) || (0..n).all(|i| side(i) <= 1e-9)
    };
    let origin = corners[0] - u * across(corners[0]).0 - v * across(corners[0]).1;
    let mut points: Vec<Vec3d> = corners
        .iter()
        .copied()
        .filter(|p| within.contains_point(*p))
        .collect();
    let steps = |from: f64, to: f64| ((to - from) / spacing).ceil().max(0.0) as usize;
    // Keep the face's original sampling lattice, but visit only its projection
    // inside the dab's box. A small brush on a large wall must not scan the wall.
    let (clip_lo, clip_hi) = (0..8)
        .map(|n| {
            across(Vec3d::new(
                if n & 1 == 0 {
                    within.min.x()
                } else {
                    within.max.x()
                },
                if n & 2 == 0 {
                    within.min.y()
                } else {
                    within.max.y()
                },
                if n & 4 == 0 {
                    within.min.z()
                } else {
                    within.max.z()
                },
            ))
        })
        .fold(
            (
                (f64::INFINITY, f64::INFINITY),
                (f64::NEG_INFINITY, f64::NEG_INFINITY),
            ),
            |(lo, hi), (a, b)| ((lo.0.min(a), lo.1.min(b)), (hi.0.max(a), hi.1.max(b))),
        );
    let range = |from: f64, to: f64, clip_from: f64, clip_to: f64| {
        let first = ((clip_from - from) / spacing).floor().max(0.0) as usize;
        let last = (((clip_to - from) / spacing).ceil().max(0.0) as usize).min(steps(from, to));
        first..=last
    };
    for i in range(lo.0, hi.0, clip_lo.0, clip_hi.0) {
        for j in range(lo.1, hi.1, clip_lo.1, clip_hi.1) {
            let a = (lo.0 + i as f64 * spacing).min(hi.0);
            let b = (lo.1 + j as f64 * spacing).min(hi.1);
            let p = origin + u * a + v * b;
            if within.contains_point(p) && inside(p) {
                points.push(p);
            }
        }
    }
    points
}

/// `brush` with each face looking like the face of `sources` in its plane, or else the
/// one that looks most its way: material, colour and mapping alike, so a dab keeps the
/// ground's paint.
fn dressed_like(brush: &Brush, sources: &[&Brush]) -> Brush {
    if sources.is_empty() {
        return brush.clone();
    }
    let mut faces = Vec::with_capacity(brush.faces().len());
    for face in brush.faces() {
        let normal = face.plane.normal;
        let best = sources
            .iter()
            .flat_map(|source| source.faces())
            .max_by(|a, b| {
                let score = |f: &map_model::brush_face::BrushFace| {
                    let along = vec::dot(f.plane.normal, normal);
                    let coplanar =
                        along > 1.0 - 1e-7 && (f.plane.distance - face.plane.distance).abs() < 1e-6;
                    (coplanar, along)
                };
                let (a, b) = (score(a), score(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
        let Some(best) = best else {
            return brush.clone();
        };
        // Build the result once. Keep the piece's plane, visibility and
        // source metadata, taking only the finish from the matching face.
        faces.push(map_model::brush_face::BrushFace {
            points: face.points,
            plane: face.plane,
            material_name: best.material_name.clone(),
            color: best.color.clone(),
            surface_material: best.surface_material,
            uv_attributes: best.uv_attributes,
            surface_attributes: best.surface_attributes,
            uv_coord_system: best.uv_coord_system.updated_for_normal(
                best.plane.normal,
                normal,
                map_model::uv::WrapStyle::Projection,
            ),
            export_hidden: face.export_hidden,
            primitive_uv: face.primitive_uv.clone(),
            heretic2_lighting: face.heretic2_lighting.clone(),
            line: face.line,
        });
    }
    brush
        .with_owned_face_attributes(faces)
        .unwrap_or_else(|| brush.clone())
}

/// How far a held dab's line runs through what the stroke has made.
const HELD_REACH: f64 = 1024.0;

/// Where a Raise or Lower dab aimed at `hit` lands: where the line through it `along`
/// the stroke leaves the ground for Raise, or meets it for Lower, within `reach`. Seen
/// at a slant, the pointer finds the near side of a column, which moving up leaves as
/// it was; the column grows only from its top. Likewise a pit deepens only from its
/// bottom. Seen from the way the surface moves, the hit is where the dab lands.
fn landing(
    ground: &dyn Fn(Vec3d) -> bool,
    hit: Vec3d,
    along: Vec3d,
    raise: bool,
    reach: f64,
    step: f64,
) -> Vec3d {
    // A point beside the hit on the side the line runs through: in the ground for Raise,
    // in the air for Lower.
    let wanted = |p: Vec3d| ground(p) == raise;
    if wanted(hit) {
        // A held dab aims where the last one did, which the ground has since grown over
        // or been dug away from.
        // However tall it has grown since: the line runs through what the stroke made.
        return march(&wanted, hit, along, raise, reach.max(HELD_REACH), step).unwrap_or(hit);
    }
    let mut sides = Vec3d::new(0.0, 0.0, 0.0);
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                let way = Vec3d::new(f64::from(x), f64::from(y), f64::from(z));
                if (x, y, z) != (0, 0, 0) && wanted(hit + vec::normalize(way) * 0.5) {
                    sides += vec::normalize(way);
                }
            }
        }
    }
    if vec::length(sides) < 1e-9 {
        return hit;
    }
    let start = hit + vec::normalize(sides) * 0.5;
    if !wanted(start) {
        return hit;
    }
    march(&wanted, start, along, raise, reach, step).unwrap_or(hit)
}

/// From `start`, where `wanted` holds, the first point along the stroke (against it for
/// Lower) where it stops holding, within `reach`.
fn march(
    wanted: &dyn Fn(Vec3d) -> bool,
    start: Vec3d,
    along: Vec3d,
    raise: bool,
    reach: f64,
    step: f64,
) -> Option<Vec3d> {
    let way = if raise { along } else { -along };
    let pace = step / 4.0;
    let mut inside = 0.0;
    while inside < reach {
        let next = inside + pace;
        if !wanted(start + way * next) {
            // The edge lies between: halve the gap down to a hundredth of a unit or so.
            let mut outside = next;
            for _ in 0..12 {
                let middle = (inside + outside) / 2.0;
                if wanted(start + way * middle) {
                    inside = middle;
                } else {
                    outside = middle;
                }
            }
            return Some(start + way * outside);
        }
        inside = next;
    }
    None
}

impl Document {
    /// Starts a free stroke on a grid `step` units apart: Raise moves the surface `along`,
    /// adding ground, Lower moves it back, taking ground away, Smooth evens it out, and
    /// Flatten moves it to the plane square to `along` through where the stroke began. Every dab until the next begins is one undo step.
    pub fn begin_free_stroke(&self, step: f64, along: Vec3d) -> SculptStroke {
        SculptStroke {
            free: Some(Free {
                step: step.max(MIN_CELL),
                samples: HashMap::default(),
                reached: None,
                built: HashSet::default(),
                warned_mixed_parents: false,
            }),
            along: vec::normalize(along),
            ..self.begin_sculpt_stroke()
        }
    }

    /// Ends a free stroke: the brushes it built or cut merge with each other wherever
    /// two together are convex and look alike. A dab merges only the pieces it made
    /// and the brushes it cut, so pieces of neighbouring dabs stay apart until now.
    /// Brushes no dab changed stay as they are, however close. The shape is exactly as
    /// it was, and the merge is part of the stroke's undo step.
    pub fn end_free_stroke(&mut self, stroke: &mut SculptStroke) {
        let Some(free) = stroke.free.as_mut() else {
            return;
        };
        let built = std::mem::take(&mut free.built);
        let Some(reached) = free.reached.take() else {
            return;
        };
        // An edit since the last dab ended the stroke already.
        if stroke.revision != self.revision() {
            return;
        }
        let everything = self.selection.is_empty();
        let open = self.open_group_contents();
        let brushes: Vec<(NodeId, Brush)> = node::brushes_by_layer(&self.tree.world)
            .iter()
            .filter(|(id, brush, layer)| {
                built.contains(id)
                    && (everything || self.selection.contains(id))
                    && brush.bounds().intersects(&reached)
                    && self.is_editable_on(*id, *layer, &open)
            })
            .map(|(id, brush, _)| (*id, (*brush).clone()))
            .collect();
        let (replacements, _) =
            self.merged_brushes(brushes, super::super::merge_columns::Faces::Alike);
        if replacements.is_empty() {
            return;
        }
        if self
            .grouped_since(stroke.mark, |doc| doc.replace_sculpt_geometry(replacements))
            .is_some()
        {
            stroke.revision = self.revision();
        }
    }

    /// One dab of a free stroke at `centre`. See [`Self::begin_free_stroke`].
    pub(super) fn free_dab(
        &mut self,
        centre: Vec3d,
        parameters: &SculptParameters,
        stroke: &mut SculptStroke,
    ) -> bool {
        let Some(step) = stroke.free.as_ref().map(|free| free.step) else {
            return false;
        };
        let radius = parameters.free_radius(step);
        if !radius.is_finite() || !step.is_finite() {
            return false;
        }
        let strength = parameters.strength.clamp(0.0, 1.0);
        let along = stroke.along;
        let raise = match parameters.mode {
            SculptMode::Raise => Some(true),
            SculptMode::Lower => Some(false),
            _ => None,
        };
        let centre = match raise {
            Some(raise) => {
                let reach = 2.0 * radius;
                let span = Vec3d::new(reach, reach, reach) + Vec3d::new(step, step, step);
                // Round the hit, and on along the line a held dab follows.
                let way = if raise { along } else { -along };
                let far = centre + way * HELD_REACH;
                let near = Bbox3d::new(centre - span, centre + span)
                    .merged(&Bbox3d::new(far - span, far + span));
                let everything = self.selection.is_empty();
                let world = node::brushes_by_layer(&self.tree.world);
                let open = self.open_group_contents();
                let around = Around::new(
                    world
                        .iter()
                        .filter(|(id, brush, layer)| {
                            (everything || self.selection.contains(id))
                                && brush.bounds().intersects(&near)
                                && self.is_editable_on(*id, *layer, &open)
                        })
                        .map(|(_, brush, _)| *brush),
                    step.max(8.0),
                );
                // Where the stroke remembers the samples round a point, they say whether
                // it is ground: the brushes show a sample near the surface on it, so a
                // dab that moved the surface less than that would leave the brushes, and
                // the next dab's landing, where they were, and the stroke would stall.
                let samples = stroke.free.as_ref().map(|free| &free.samples);
                let remembered = |p: Vec3d| -> Option<bool> {
                    let samples = samples?;
                    let cell = [0, 1, 2].map(|a| (p[a] / step).floor());
                    let mut value = 0.0;
                    for n in 0..8 {
                        let corner = [
                            cell[0] + (n & 1) as f64,
                            cell[1] + ((n >> 1) & 1) as f64,
                            cell[2] + (n >> 2) as f64,
                        ];
                        let sample = f64::from(*samples.get(&corner.map(|c| c as i64))?);
                        let weight: f64 = (0..3)
                            .map(|a| {
                                let t = p[a] / step - cell[a];
                                if corner[a] > cell[a] {
                                    t
                                } else {
                                    1.0 - t
                                }
                            })
                            .product();
                        value += sample * weight;
                    }
                    Some(value >= 0.0)
                };
                let ground = |p: Vec3d| remembered(p).unwrap_or_else(|| around.covers(p));
                landing(&ground, centre, along, raise, reach, step)
            }
            None => centre,
        };
        let level = stroke.level.unwrap_or_else(|| vec::dot(centre, along));

        // The grid round the dab, on the world's grid lines and a step wider than the
        // ball, so its edge is where nothing changes.
        let lo = [0, 1, 2].map(|a| ((centre[a] - radius) / step).floor() - 1.0);
        let hi = [0, 1, 2].map(|a| ((centre[a] + radius) / step).ceil() + 1.0);
        let region = Bbox3d::new(
            Vec3d::new(lo[0], lo[1], lo[2]) * step,
            Vec3d::new(hi[0], hi[1], hi[2]) * step,
        );
        let dims = [0, 1, 2].map(|a| ((hi[a] - lo[a]) as usize).saturating_add(1));
        // VoxelField::sampled enforces this too, but the surface index below
        // already expands each face by the radius in all three dimensions.
        if dims.iter().any(|&n| n < 2)
            || dims.into_iter().fold(1, usize::saturating_mul) > map_model::voxel::MAX_SAMPLES
        {
            return false;
        }

        let everything = self.selection.is_empty();
        let world = node::brushes_by_layer(&self.tree.world);
        let open = self.open_group_contents();
        let candidates: Vec<(NodeId, Brush)> = world
            .iter()
            .filter(|(id, brush, layer)| {
                (everything || self.selection.contains(id))
                    && brush.bounds().intersects(&region)
                    && self.is_editable_on(*id, *layer, &open)
            })
            .map(|(id, brush, _)| (*id, (*brush).clone()))
            .collect();
        drop(world);
        if candidates.is_empty() {
            return false;
        }

        // The terrain's outside, as points half a step apart over the faces where
        // no other piece of it lies just in front. A point's depth is its distance to the
        // nearest of them, so the faces between pieces, where an earlier dab cut the
        // ground up, are not surface, even where they are only partly covered.
        let reach = f64::from(RANGE) * step;
        let spacing = step / 2.0;
        let around = Around::new(candidates.iter().map(|(_, brush)| brush), step.max(8.0));
        let mut faces: Vec<Outside> = Vec::new();
        let near_region = region.expand(reach);
        for (_, brush) in &candidates {
            for (index, face) in brush.faces().iter().enumerate() {
                let Some(corners) = brush.face_polygon(index) else {
                    continue;
                };
                let in_reach = Bbox3d::merge_all(corners.iter().copied())
                    .is_some_and(|bounds| bounds.intersects(&near_region));
                if corners.len() < 3 || !in_reach {
                    continue;
                }
                let normal = face.normal();
                let samples: Vec<Vec3d> = spread_over(&corners, normal, spacing, &near_region)
                    .into_iter()
                    .filter(|at| !around.covers(*at + normal * 0.01))
                    .collect();
                if let (false, Some(bounds)) = (
                    samples.is_empty(),
                    Bbox3d::merge_all(corners.iter().copied()),
                ) {
                    faces.push(Outside {
                        corners,
                        normal,
                        samples,
                        bounds,
                    });
                }
            }
        }
        // Surface queries also protect the back of thin walls throughout the dab.
        let exact = radius + 2.0 * step;
        let query_reach = reach.max(exact);
        // How far each face reaches, in cells two steps wide. A list of faces per cell
        // would hold nearly every face in nearly every cell of the ball, which on a fine
        // grid is hundreds of thousands of entries a face.
        let size = step * 2.0;
        let bucket = |p: Vec3d| [0, 1, 2].map(|a| (p[a] / size).floor() as i64);
        let cells: Vec<([i64; 3], [i64; 3])> = faces
            .iter()
            .map(|face| {
                let bounds = Bbox3d::merge_all(face.samples.iter().copied())
                    .expect("a face is kept only with samples")
                    .expand(query_reach);
                (bucket(bounds.min), bucket(bounds.max))
            })
            .collect();
        // The closest exposed surface, including its direction. The query extends
        // throughout the brush radius so a large dab cannot start adding again beyond
        // the narrow distance-field range on the back of a thin wall.
        let surface_cache = std::cell::RefCell::new(HashMap::default());
        let surface = |p: Vec3d| {
            let at = [0, 1, 2].map(|axis| (p[axis] / step).round() as i64);
            if let Some(cached) = surface_cache.borrow().get(&at).copied() {
                return cached;
            }
            let cell = bucket(p);
            let mut near: Vec<(f64, usize)> = cells
                .iter()
                .enumerate()
                .filter(|(_, (lo, hi))| (0..3).all(|a| lo[a] <= cell[a] && cell[a] <= hi[a]))
                .map(|(index, _)| (box_distance(p, &faces[index].bounds), index))
                .filter(|(d, _)| *d < query_reach)
                .collect();
            near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut distance = query_reach;
            let mut normal = Vec3d::zero();
            for (lower, index) in near {
                if lower > distance {
                    break;
                }
                let face = &faces[index];
                let q = nearest_on(p, &face.corners, face.normal);
                let d = vec::length(p - q);
                if d > distance {
                    continue;
                }
                let d = if around.covers(q + face.normal * 0.01) {
                    face.samples
                        .iter()
                        .map(|s| vec::length(p - *s))
                        .fold(query_reach, f64::min)
                } else {
                    d
                };
                if d < distance
                    || ((d - distance).abs() < 1e-9
                        && vec::dot(face.normal, along) > vec::dot(normal, along))
                {
                    distance = d;
                    normal = face.normal;
                }
            }
            surface_cache.borrow_mut().insert(at, (distance, normal));
            (distance, normal)
        };
        let depth = |p: Vec3d| {
            let inside = around.covers(p);
            if vec::length(p - centre) > exact {
                return if inside { RANGE } else { -RANGE };
            }
            let distance = surface(p).0.min(reach);
            ((if inside { distance } else { -distance }) / step) as f32
        };
        let samples = stroke.free.as_ref().map(|free| &free.samples);
        let key = |p: Vec3d| [0, 1, 2].map(|a| (p[a] / step).round() as i64);
        let remembered = |p: Vec3d| {
            samples
                .and_then(|samples| samples.get(&key(p)).copied())
                .unwrap_or_else(|| depth(p))
        };
        let Ok(mut field) = VoxelField::sampled(region.min, step, dims, remembered) else {
            return false;
        };
        let tool = match parameters.mode {
            SculptMode::Raise => VoxelTool::Add { along },
            SculptMode::Lower => VoxelTool::Remove { along },
            SculptMode::Smooth => VoxelTool::Smooth,
            SculptMode::Flatten => VoxelTool::Flatten {
                at: along * level,
                normal: along,
            },
        };
        let before = field.clone();
        // Add must not grow the opposite side of a thin ceiling or wall simply
        // because the backing half-ball reaches through it. Side-facing surfaces
        // remain available for overhangs, branches and lateral growth.
        let affects =
            |p| parameters.mode != SculptMode::Raise || vec::dot(surface(p).1, along) >= -1e-6;
        if field
            .sculpt_where(centre, radius, strength, tool, affects)
            .is_none()
        {
            // Flatten starts at the initial height even on a flat surface.
            stroke.level = Some(level);
            return false;
        }
        // Only the cells the dab changed are built again; the rest keep the brushes as
        // they were, sharp edges and all.
        let changed: HashSet<[usize; 3]> = field.changed_cells(&before).into_iter().collect();
        if changed.is_empty() {
            return false;
        }
        // The ground in the grid as brushes, merged where they can be, and what lies
        // outside the grid of the brushes it reached, kept as it was.
        let material = candidates
            .iter()
            .flat_map(|(_, brush)| brush.faces())
            .map(|face| face.material_name.clone())
            .next()
            .unwrap_or_else(|| self.current_material.clone().into());
        let merge = |brushes: Vec<Brush>, effort| {
            let mut brushes: Vec<Option<Brush>> = brushes.into_iter().map(Some).collect();
            super::super::merge_columns::merge_neighbours(
                &mut brushes,
                super::super::merge_columns::Faces::Alike,
                effort,
            );
            brushes.into_iter().flatten().collect::<Vec<Brush>>()
        };
        let cuboid = |bounds: &Bbox3d| {
            map_model::shapes::create_cuboid(&self.world_bounds, bounds, &material).ok()
        };
        // Cells that are ground all through become a few boxes; only the cells the
        // surface crosses are cut up and merged again.
        let (full, crossed): (HashSet<[usize; 3]>, HashSet<[usize; 3]>) = changed
            .iter()
            .filter(|cell| field.ground_corners(**cell) > 0)
            .partition(|cell| field.ground_corners(**cell) == 8);
        // Where the dab left both samples of an edge as they were, the surface crosses it
        // where the brushes it reshapes do: their samples, measured again, may put it
        // elsewhere, and a cell built again would then not meet the kept one beside it.
        let moved = |at: [usize; 3]| field.value(at) != before.value(at);
        let place = |at: [usize; 3]| {
            region.min + Vec3d::new(at[0] as f64, at[1] as f64, at[2] as f64) * step
        };
        let raw = field.to_brushes_meeting(
            &material,
            |cell| crossed.contains(&cell),
            |a, b| {
                if moved(a) || moved(b) {
                    return None;
                }
                let (from, to) = (place(a), place(b));
                let ground = around.covers(from);
                if ground != (field.value(a) >= 0.0) || around.covers(to) == ground {
                    return None;
                }
                // The first change along the edge from `from`, then halved down to a
                // hair.
                const PARTS: usize = 8;
                let at = |t: f64| from + (to - from) * t;
                let first =
                    (1..=PARTS).find(|&n| around.covers(at(n as f64 / PARTS as f64)) != ground)?;
                let (mut near, mut far) = (
                    (first - 1) as f64 / PARTS as f64,
                    first as f64 / PARTS as f64,
                );
                for _ in 0..30 {
                    let middle = (near + far) / 2.0;
                    if around.covers(at(middle)) == ground {
                        near = middle;
                    } else {
                        far = middle;
                    }
                }
                Some(at(if ground { near } else { far }))
            },
        );
        drop(around);
        let mut pieces = merge(raw, super::super::merge_columns::Effort::Quick);
        pieces.extend(field.boxes_of(&full).iter().filter_map(cuboid));
        // Each piece wears the look of the brushes it grew out of, or of all of them
        // when it grew into the air.
        let pieces: Vec<Brush> = pieces
            .iter()
            .map(|piece| {
                let reach = piece.bounds().expand(step);
                let near: Vec<&Brush> = candidates
                    .iter()
                    .map(|(_, brush)| brush)
                    .filter(|brush| brush.bounds().intersects(&reach))
                    .collect();
                if near.is_empty() {
                    let all: Vec<&Brush> = candidates.iter().map(|(_, brush)| brush).collect();
                    dressed_like(piece, &all)
                } else {
                    dressed_like(piece, &near)
                }
            })
            .collect();
        // The changed cells as a few boxes, to cut out of the brushes they reach.
        let cutters: Vec<Brush> = field.boxes_of(&changed).iter().filter_map(cuboid).collect();
        let mut replacements: Vec<(NodeId, Vec<Brush>)> = candidates
            .iter()
            .filter(|(_, brush)| {
                cutters
                    .iter()
                    .any(|cutter| cutter.bounds().intersects(&brush.bounds()))
            })
            .map(|(id, brush)| {
                let left = map_model::csg::subtract_all(brush, &cutters);
                (
                    *id,
                    left.iter()
                        .map(|part| dressed_like(part, &[brush]))
                        .collect(),
                )
            })
            .collect();
        let Some((first_id, _)) = replacements.first() else {
            return false;
        };
        // The density field describes the union. Newly reconstructed pieces
        // have no parent labels. Assigning them all to the first brush would
        // move geometry between layers, groups or entities.
        let parents = self.brush_parents();
        let parent = parents[first_id];
        if replacements.iter().any(|(id, _)| parents[id] != parent) {
            if let Some(free) = stroke.free.as_mut() {
                if !free.warned_mixed_parents {
                    free.warned_mixed_parents = true;
                    crate::complain!("Freeform cannot reshape brushes from different layers, groups or entities together. Select brushes from one layer and the same group or entity, or reduce the radius.");
                }
            }
            return false;
        }
        replacements[0].1.extend(pieces);
        let pool = replacements
            .iter_mut()
            .flat_map(|(_, brushes)| std::mem::take(brushes))
            .collect();
        replacements[0].1 = merge(pool, super::super::merge_columns::Effort::Quick);

        // A face against another piece is left out of exports; one on the outside shows.
        // The brushes that only show faces again keep their shape.
        let mut only_shown = Vec::new();
        {
            // With whether the dab may change each, as it may the brushes it reshapes.
            let mut others = Vec::new();
            let replaced: HashSet<_> = replacements.iter().map(|(id, _)| *id).collect();
            let extent = region.expand(step);
            node::visit_brushes(&self.tree.world, |id, brush, layer| {
                if brush.bounds().intersects(&extent) && !replaced.contains(&id) {
                    let may = (everything || self.selection.contains(&id))
                        && self.is_editable_on(id, layer, &open);
                    others.push((id, brush, may));
                }
            });
            let around = Around::new(
                replacements
                    .iter()
                    .flat_map(|(_, brushes)| brushes)
                    .chain(others.iter().map(|(_, brush, _)| *brush)),
                step.max(8.0),
            );
            // A brush beside the dab that it uncovered shows those faces again; left
            // hidden, they would be holes in the export.
            let uncovered: Vec<(NodeId, Brush)> = others
                .iter()
                .filter(|(_, _, may)| *may)
                .filter_map(|(id, brush, _)| {
                    with_hidden_faces(brush, |face| {
                        face.export_hidden
                            && covered(&face.plane, &corners_in(brush, &face.plane), &around)
                    })
                    .map(|brush| (*id, brush))
                })
                .collect();
            let mut marked = Vec::new();
            for (i, (_, brushes)) in replacements.iter().enumerate() {
                for (j, brush) in brushes.iter().enumerate() {
                    if let Some(changed) = with_hidden_faces(brush, |face| {
                        covered(&face.plane, &corners_in(brush, &face.plane), &around)
                    }) {
                        marked.push((i, j, changed));
                    }
                }
            }
            drop(around);
            for (i, j, brush) in marked {
                replacements[i].1[j] = brush;
            }
            only_shown.extend(uncovered.iter().map(|(id, _)| *id));
            replacements.extend(uncovered.into_iter().map(|(id, brush)| (id, vec![brush])));
        }

        let Some(built) = self.grouped_since(stroke.mark, |doc| {
            doc.replace_sculpt_geometry(replacements.into_iter().collect())
        }) else {
            return false;
        };
        // A rejected edit must not change the next landing or the region
        // considered for the final merge.
        stroke.level = Some(level);
        if let Some(free) = stroke.free.as_mut() {
            free.reached = Some(
                free.reached
                    .map_or(region, |reached| reached.merged(&region)),
            );
            free.built
                .extend(built.into_iter().filter(|id| !only_shown.contains(id)));
            for &[i, j, k] in &changed {
                for n in 0..8 {
                    let at = [i + (n & 1), j + ((n >> 1) & 1), k + (n >> 2)];
                    let p =
                        region.min + Vec3d::new(at[0] as f64, at[1] as f64, at[2] as f64) * step;
                    // Far from the surface a sample is held at the edge of the range and
                    // says little; measured again, it comes out right.
                    let value = field.value(at);
                    if value.abs() < RANGE - 1.0 {
                        free.samples.insert(key(p), value);
                    } else {
                        free.samples.remove(&key(p));
                    }
                }
            }
        }

        stroke.revision = self.revision();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::slab;
    use super::*;

    fn brushes(d: &Document) -> Vec<Brush> {
        node::brushes_by_layer(d.tree_world())
            .into_iter()
            .map(|(_, brush, _)| brush.clone())
            .collect()
    }

    fn volume(d: &Document) -> f64 {
        brushes(d).iter().map(Brush::volume).sum()
    }

    fn solid_at(d: &Document, p: Vec3d) -> bool {
        brushes(d).iter().any(|brush| contains(brush, p))
    }

    fn dabs(d: &mut Document, mode: SculptMode, at: Vec3d, count: usize) -> usize {
        let params = SculptParameters {
            mode,
            radius: 40.0,
            strength: 1.0,
            ..Default::default()
        };
        let mut stroke = d.begin_free_stroke(16.0, Vec3d::new(0.0, 0.0, 1.0));
        let made = (0..count)
            .filter(|_| d.sculpt_dab(at, &params, &mut stroke))
            .count();
        d.end_free_stroke(&mut stroke);
        made
    }

    #[test]
    fn rejected_free_dab_leaves_no_samples_or_pending_merge() {
        let mut d = slab();
        let before = d.to_map_text();
        let mark = d.history_mark();
        let mut stroke = d.begin_free_stroke(16., Vec3d::new(0., 0., 1.));
        let params = SculptParameters {
            radius: 40.,
            strength: 1.,
            ..Default::default()
        };
        let centre = Vec3d::new(64., 64., 32.);
        d.set_on_edit(std::rc::Rc::new(|_, _| panic!("unexpected send")));
        let old = crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.replace(1));
        let changed = d.sculpt_dab(centre, &params, &mut stroke);
        crate::collab::net::TEST_EDIT_LIMIT.with(|v| v.set(old));
        d.clear_on_edit();
        assert!(!changed);
        let free = stroke.free.as_ref().unwrap();
        assert!(free.samples.is_empty());
        assert!(free.reached.is_none());
        assert!(stroke.level.is_none());
        d.end_free_stroke(&mut stroke);
        assert_eq!(d.history_mark(), mark);
        assert_eq!(d.to_map_text(), before);
    }

    #[test]
    fn oversized_free_field_is_rejected_before_sampling() {
        let mut d = slab();
        let mark = d.history_mark();
        let mut stroke = d.begin_free_stroke(1., Vec3d::new(0., 0., 1.));
        let params = SculptParameters {
            radius: 85.,
            strength: 1.,
            mode: SculptMode::Smooth,
            ..Default::default()
        };
        assert!(!d.sculpt_dab(Vec3d::new(64., 64., 32.), &params, &mut stroke));
        assert!(stroke.level.is_none());
        assert_eq!(d.history_mark(), mark);
    }

    #[test]
    fn free_dab_preserves_layer_ownership_at_a_seam() {
        for separate in [false, true] {
            let mut d = Document::new(Default::default());
            for x in [0., 64.] {
                if separate && x > 0. {
                    d.add_layer("right");
                }
                let bounds = Bbox3d::new(Vec3d::new(x, 0., 0.), Vec3d::new(x + 64., 128., 32.));
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &d.world_bounds(),
                    &bounds,
                    "stone",
                )
                .unwrap()]);
            }
            d.clear_selection();
            let before = d.to_map_text();
            let mark = d.history_mark();
            let mut stroke = d.begin_free_stroke(16., Vec3d::new(0., 0., 1.));
            let params = SculptParameters {
                radius: 40.,
                strength: 1.,
                ..Default::default()
            };
            let at = Vec3d::new(64., 64., 32.);
            if separate {
                assert!(!d.sculpt_dab(at, &params, &mut stroke));
                let (kind, message) = crate::console::last_line().unwrap();
                assert_eq!(kind, crate::console::Kind::Complaint);
                assert!(
                    message.contains("different layers") && message.contains("reduce the radius")
                );
                d.end_free_stroke(&mut stroke);
                assert_eq!(d.history_mark(), mark);
                assert_eq!(d.to_map_text(), before);
            } else {
                assert!(d.sculpt_dab(at, &params, &mut stroke));
                d.end_free_stroke(&mut stroke);
                assert!(volume(&d) > 128. * 128. * 32.);
                assert!(node::brushes_by_layer(d.tree_world())
                    .iter()
                    .all(|(_, _, layer)| *layer == 0));
                d.undo().unwrap();
                assert_eq!(d.to_map_text(), before);
            }
        }
    }

    #[test]
    fn each_free_dab_notifies_once_and_keeps_the_selection_scope() {
        use std::{cell::Cell, rc::Rc};
        for selected in [true, false] {
            let mut d = slab();
            if !selected {
                d.clear_selection();
            }
            let notifications = Rc::new(Cell::new(0));
            let count = Rc::clone(&notifications);
            d.set_on_changed(Rc::new(move || count.set(count.get() + 1)));
            let mut stroke = d.begin_free_stroke(16., Vec3d::new(0., 0., 1.));
            let params = SculptParameters {
                radius: 40.,
                strength: 1.,
                ..Default::default()
            };
            assert!(d.sculpt_dab(Vec3d::new(64., 64., 32.), &params, &mut stroke));
            assert_eq!(notifications.get(), 1);
            let expected = if selected { d.brush_count() } else { 0 };
            assert_eq!(d.selection_count(), expected);
            d.end_free_stroke(&mut stroke);
            let expected = if selected { d.brush_count() } else { 0 };
            assert_eq!(d.selection_count(), expected);
        }
    }

    #[test]
    fn raise_grows_a_hill_of_brushes_out_of_a_box() {
        let mut d = slab();
        d.clear_selection();
        let before = volume(&d);
        // Each dab rebuilds the brushes, and the next starts from them again, so a hill
        // keeps growing dab after dab.
        assert_eq!(
            dabs(&mut d, SculptMode::Raise, Vec3d::new(64.0, 64.0, 32.0), 4),
            4
        );
        assert!(volume(&d) > before);
        assert!(
            solid_at(&d, Vec3d::new(64.0, 64.0, 40.0)),
            "a hill stands on the top"
        );
        assert!(
            solid_at(&d, Vec3d::new(64.0, 64.0, 16.0)),
            "no hole under it"
        );
        assert!(
            solid_at(&d, Vec3d::new(4.0, 4.0, 16.0)),
            "the far corner is kept"
        );
        assert!(!solid_at(&d, Vec3d::new(4.0, 4.0, 40.0)));
        assert!(brushes(&d).iter().all(|brush| brush.volume() > 0.0));
    }

    #[test]
    fn a_dab_near_an_edge_leaves_the_edge_sharp() {
        let mut d = slab();
        d.clear_selection();
        // The ball reaches the middle of the slab's edge but not its corner, though the
        // grid round the dab covers both.
        dabs(&mut d, SculptMode::Raise, Vec3d::new(40.0, 40.0, 32.0), 2);
        let corners: Vec<Vec3d> = brushes(&d)
            .iter()
            .flat_map(Brush::vertex_positions)
            .collect();
        assert!(corners
            .iter()
            .any(|p| vec::length(*p - Vec3d::new(0.0, 0.0, 32.0)) < 1e-6));
        assert!(solid_at(&d, Vec3d::new(0.5, 0.5, 31.5)));
    }

    #[test]
    fn local_surface_sampling_keeps_the_original_lattice() {
        for normal in [
            Vec3d::new(0.0, 0.0, 1.0),
            vec::normalize(Vec3d::new(1.0, 2.0, 3.0)),
        ] {
            let (u, v) = square_to(normal);
            let corners = [-u - v, u - v, u + v, -u + v].map(|p| p * 128.0);
            let all = spread_over(
                &corners,
                normal,
                8.0,
                &Bbox3d::new(Vec3d::fill(-512.0), Vec3d::fill(512.0)),
            );
            for bounds in [
                Bbox3d::new(
                    Vec3d::new(-31.1, -15.3, -20.0),
                    Vec3d::new(37.0, 29.0, 20.0),
                ),
                Bbox3d::new(
                    Vec3d::new(110.0, -140.0, -64.0),
                    Vec3d::new(145.0, 3.0, 64.0),
                ),
                Bbox3d::new(Vec3d::fill(200.0), Vec3d::fill(220.0)),
            ] {
                let expected: Vec<_> = all
                    .iter()
                    .copied()
                    .filter(|p| bounds.contains_point(*p))
                    .collect();
                assert_eq!(spread_over(&corners, normal, 8.0, &bounds), expected);
            }
        }
    }

    #[test]
    #[ignore = "interactive latency measurement"]
    fn small_dab_latency() {
        let map = read_map(
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../gamedata/heron_brush/initial_valve.map"
            )),
            None,
        )
        .unwrap();
        let mut d = Document::from_map_owned(map, Default::default(), None);
        d.clear_selection();
        let parameters = SculptParameters {
            radius: 8.0,
            ..Default::default()
        };
        let mut stroke = d.begin_free_stroke(16.0, Vec3d::new(0.0, 0.0, 1.0));
        for i in 0..8 {
            let started = std::time::Instant::now();
            let changed = d.sculpt_dab(
                Vec3d::new(0.3 + f64::from(i) * 8.0, 0.7, 144.0),
                &parameters,
                &mut stroke,
            );
            eprintln!(
                "DAB {i}: {:?}, {} brushes, changed={changed}",
                started.elapsed(),
                brushes(&d).len()
            );
        }
        let started = std::time::Instant::now();
        d.end_free_stroke(&mut stroke);
        eprintln!(
            "END: {:?}, {} brushes",
            started.elapsed(),
            brushes(&d).len()
        );
    }

    /// How long a dab takes on a large flat slab:
    /// `cargo test --release -p editor_core --lib sculpt::free::tests::speed -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement; prints, never fails"]
    fn speed() {
        let mut d = Document::new(Default::default());
        let bounds = Bbox3d::new(Vec3d::new(0.0, 0.0, 0.0), Vec3d::new(1024.0, 1024.0, 64.0));
        d.add_brushes(vec![map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &bounds,
            map_model::shapes::DEFAULT_MATERIAL,
        )
        .unwrap()]);
        let params = SculptParameters {
            radius: 128.0,
            strength: 0.5,
            ..Default::default()
        };
        let mut stroke = d.begin_free_stroke(16.0, Vec3d::new(0.0, 0.0, 1.0));
        for n in 0..8 {
            let at = Vec3d::new(400.0 + 24.0 * f64::from(n), 500.0, 64.0);
            let start = std::time::Instant::now();
            d.sculpt_dab(at, &params, &mut stroke);
            println!(
                "dab {n}: {:?}, {} brushes",
                start.elapsed(),
                node::brushes_by_layer(d.tree_world()).len()
            );
        }
    }

    #[test]
    fn lower_digs_a_pit_and_the_bottom_stays() {
        let mut d = slab();
        d.clear_selection();
        dabs(&mut d, SculptMode::Lower, Vec3d::new(64.0, 64.0, 32.0), 6);
        assert!(!solid_at(&d, Vec3d::new(64.0, 64.0, 28.0)));
        assert!(solid_at(&d, Vec3d::new(4.0, 4.0, 16.0)));
    }

    #[test]
    fn dabs_that_change_nothing_do_not_wear_the_ground_away() {
        let mut d = slab();
        d.clear_selection();
        let before = volume(&d);
        // Smoothing a flat top leaves it flat, dab after dab, though each dab rebuilds
        // the brushes from the depths the previous one left.
        dabs(&mut d, SculptMode::Smooth, Vec3d::new(64.0, 64.0, 32.0), 5);
        assert!(
            (volume(&d) - before).abs() / before < 0.01,
            "{} {before}",
            volume(&d)
        );
        assert!(solid_at(&d, Vec3d::new(64.0, 64.0, 31.0)));
        assert!(!solid_at(&d, Vec3d::new(64.0, 64.0, 33.0)));
    }

    #[test]
    fn the_sculpted_ground_keeps_its_paint() {
        let mut d = slab();
        d.select_all();
        d.set_face_color(Some(map_model::brush_face::FaceColor::solid(
            map_model::brush_face::Rgb::new(112, 158, 84),
        )));
        d.clear_selection();
        dabs(&mut d, SculptMode::Raise, Vec3d::new(40.0, 40.0, 32.0), 2);
        dabs(&mut d, SculptMode::Lower, Vec3d::new(96.0, 96.0, 32.0), 2);
        assert!(brushes(&d).len() > 1);
        assert!(brushes(&d)
            .iter()
            .flat_map(|brush| brush.faces())
            .all(|face| face.color.is_some()));
    }

    #[test]
    fn a_stroke_is_one_undo_step() {
        let mut d = slab();
        d.clear_selection();
        let before = brushes(&d).len();
        dabs(&mut d, SculptMode::Raise, Vec3d::new(64.0, 64.0, 32.0), 3);
        assert!(brushes(&d).len() > before);
        assert!(d.undo().is_some());
        assert_eq!(brushes(&d).len(), before);
        assert!(d.selection_count() == 0, "the selection stays empty");
    }

    #[test]
    fn a_stroke_merges_nothing_it_did_not_change() {
        // Floor tiles side by side. The stroke runs along a diagonal, so the box round
        // its dabs covers tiles that no ball reaches.
        let mut d = Document::new(Default::default());
        let tiles = 6;
        for x in 0..tiles {
            for y in 0..tiles {
                let min = Vec3d::new(f64::from(x), f64::from(y), 0.0) * 128.0;
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &d.world_bounds(),
                    &Bbox3d::new(min, min + Vec3d::new(128.0, 128.0, 32.0)),
                    "stone",
                )
                .unwrap()]);
            }
        }
        d.clear_selection();
        let before: HashMap<NodeId, Bbox3d> = node::brushes_with_ids(d.tree_world())
            .into_iter()
            .map(|(id, brush)| (id, brush.bounds()))
            .collect();
        let params = SculptParameters {
            radius: 40.0,
            strength: 1.0,
            ..Default::default()
        };
        let mut stroke = d.begin_free_stroke(16.0, Vec3d::new(0.0, 0.0, 1.0));
        for n in 0..tiles {
            let at = f64::from(n) * 128.0 + 64.0;
            assert!(d.sculpt_dab(Vec3d::new(at, at, 32.0), &params, &mut stroke));
        }
        d.end_free_stroke(&mut stroke);
        let after: HashMap<NodeId, Bbox3d> = node::brushes_with_ids(d.tree_world())
            .into_iter()
            .map(|(id, brush)| (id, brush.bounds()))
            .collect();
        let off_the_diagonal = before
            .iter()
            .filter(|(_, bounds)| bounds.min.x() != bounds.min.y());
        for (id, bounds) in off_the_diagonal {
            assert_eq!(after.get(id), Some(bounds), "a tile no dab reached");
        }
        assert!(d.undo().is_some());
        assert_eq!(d.brush_count(), before.len());
    }

    /// A box from the origin to `size`, nothing selected.
    fn block(size: Vec3d) -> Document {
        let mut d = Document::new(Default::default());
        let bounds = Bbox3d::new(Vec3d::new(0.0, 0.0, 0.0), size);
        d.add_brushes(vec![map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &bounds,
            map_model::shapes::DEFAULT_MATERIAL,
        )
        .unwrap()]);
        d.clear_selection();
        d
    }

    #[test]
    fn normal_freeform_dabs_change_the_clicked_side_after_hull_rebuild() {
        for axis in 0..3 {
            for sign in [-1.0, 1.0] {
                for mode in [SculptMode::Raise, SculptMode::Lower] {
                    let mut d = Document::new(Default::default());
                    let original = map_model::shapes::create_cuboid(
                        &d.world_bounds(),
                        &Bbox3d::new(Vec3d::zero(), Vec3d::fill(128.0)),
                        "stone",
                    )
                    .unwrap()
                    .map_vertices(|p| p)
                    .unwrap();
                    let mut faces = original.faces().to_vec();
                    faces.reverse();
                    faces.rotate_left(2);
                    d.add_brushes(vec![Brush::from_faces(&d.world_bounds(), faces).unwrap()]);
                    d.select_all();
                    let before = d.to_map_text();
                    let mut normal = Vec3d::zero();
                    normal[axis] = sign;
                    let ray =
                        geometry_math::ray::Ray3d::new(Vec3d::fill(64.0) + normal * 256.0, -normal);
                    let back_ray =
                        geometry_math::ray::Ray3d::new(Vec3d::fill(64.0) - normal * 256.0, normal);
                    let at = d.sculpt_target(&ray).unwrap();
                    let back = d.sculpt_target(&back_ray).unwrap();
                    let along = d.sculpt_axis(&ray, SculptDirection::Normal).unwrap();
                    let mut stroke = d.begin_free_stroke(16.0, along);
                    let parameters = SculptParameters {
                        direction: SculptDirection::Normal,
                        form: crate::sculpt::SculptForm::Free,
                        mode,
                        radius: 24.0,
                        strength: 1.0,
                        ..Default::default()
                    };
                    for _ in 0..3 {
                        assert!(d.sculpt_dab(at, &parameters, &mut stroke));
                    }
                    d.end_free_stroke(&mut stroke);
                    let changed = d.sculpt_target(&ray).unwrap();
                    let delta = vec::dot(changed - at, normal);
                    if mode == SculptMode::Raise {
                        assert!(delta > 0.1, "axis {axis}, sign {sign}: Raise moved {delta}");
                    } else {
                        assert!(
                            delta < -0.1,
                            "axis {axis}, sign {sign}: Lower moved {delta}"
                        );
                    }
                    assert!(
                        vec::length(d.sculpt_target(&back_ray).unwrap() - back) < 1e-6,
                        "the opposite side must stay put"
                    );
                    d.undo();
                    assert_eq!(d.to_map_text(), before, "one Undo restores the stroke");
                }
            }
        }
    }

    #[test]
    fn raising_the_starting_room_ceiling_from_above_does_not_fill_the_room() {
        for radius in [32.0, 128.0] {
            let map = read_map(
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../gamedata/heron_brush/initial_valve.map"
                )),
                None,
            )
            .unwrap();
            let mut d = Document::from_map_owned(map, Default::default(), None);
            d.clear_selection();
            let ray = geometry_math::ray::Ray3d::new(
                Vec3d::new(0.3, 0.7, 256.0),
                Vec3d::new(0.0, 0.0, -1.0),
            );
            let hit = d.sculpt_target(&ray).unwrap();
            let along = d.sculpt_axis(&ray, SculptDirection::Normal).unwrap();
            assert!((hit.z() - 144.0).abs() < 1e-6);
            assert!(vec::length(along - Vec3d::new(0.0, 0.0, 1.0)) < 1e-6);
            let parameters = SculptParameters {
                mode: SculptMode::Raise,
                direction: SculptDirection::Normal,
                form: crate::sculpt::SculptForm::Free,
                radius,
                strength: if radius == 32.0 { 1.0 } else { 0.25 },
                ..Default::default()
            };
            // Undo can reinsert sibling brushes in a different order. Compare each
            // original brush and all its face attributes by its stable node id.
            let snapshot = |d: &Document| {
                let mut brushes: Vec<_> = node::brushes_with_ids(d.tree_world())
                    .into_iter()
                    .map(|(id, brush)| (id, format!("{:?}", brush.faces())))
                    .collect();
                brushes.sort_by_key(|(id, _)| *id);
                brushes
            };
            let before = snapshot(&d);
            let mut stroke = d.begin_free_stroke(16.0, along);
            assert!(d.sculpt_dab(hit, &parameters, &mut stroke));
            d.end_free_stroke(&mut stroke);
            assert!(
                !solid_at(&d, Vec3d::new(0.3, 0.7, 127.0)),
                "Raise on top of the ceiling must not grow its underside into the room"
            );
            assert!(
                d.sculpt_target(&ray).unwrap().z() > 144.1,
                "the outside top should grow"
            );
            d.undo();
            assert_eq!(snapshot(&d), before);
        }
    }

    #[test]
    fn raising_thin_brushes_does_not_push_out_the_opposite_side() {
        for axis in 0..3 {
            for sign in [-1.0, 1.0] {
                let mut size = Vec3d::fill(128.0);
                size[axis] = 16.0;
                let mut d = block(size);
                if sign > 0.0 {
                    d.select_all();
                }
                let before = d.to_map_text();
                let mut normal = Vec3d::zero();
                normal[axis] = sign;
                let ray = geometry_math::ray::Ray3d::new(size * 0.5 + normal * 256.0, -normal);
                let back_ray = geometry_math::ray::Ray3d::new(size * 0.5 - normal * 256.0, normal);
                let hit = d.sculpt_target(&ray).unwrap();
                let back = d.sculpt_target(&back_ray).unwrap();
                let along = d.sculpt_axis(&ray, SculptDirection::Normal).unwrap();
                let mut stroke = d.begin_free_stroke(16.0, along);
                let parameters = SculptParameters {
                    mode: SculptMode::Raise,
                    radius: 40.0,
                    strength: 1.0,
                    ..Default::default()
                };
                for _ in 0..2 {
                    assert!(d.sculpt_dab(hit, &parameters, &mut stroke));
                }
                d.end_free_stroke(&mut stroke);
                assert!(vec::dot(d.sculpt_target(&ray).unwrap() - hit, normal) > 0.1);
                assert!(
                    vec::length(d.sculpt_target(&back_ray).unwrap() - back) < 0.01,
                    "opposite side moved, axis={axis}, sign={sign}"
                );
                assert!(
                    !solid_at(&d, back - normal * 0.5),
                    "growth through thin brush, axis={axis}, sign={sign}"
                );
                d.undo();
                assert_eq!(d.to_map_text(), before);
            }
        }
    }

    /// The button held over one spot with the Camera direction: `count` dabs, each where
    /// `from` looking `towards` meets the brushes, as the 3D view aims them. Returns how
    /// far along `towards` the last hit was.
    fn hold(
        d: &mut Document,
        mode: SculptMode,
        radius: f64,
        from: Vec3d,
        towards: Vec3d,
        count: usize,
    ) -> f64 {
        let params = SculptParameters {
            mode,
            radius,
            strength: 1.0,
            ..Default::default()
        };
        let ray = geometry_math::ray::Ray3d::new(from, towards);
        let mut stroke = d.begin_free_stroke(16.0, -towards);
        for _ in 0..count {
            let at = d.sculpt_target(&ray).expect("the ray meets the ground");
            d.sculpt_dab(at, &params, &mut stroke);
        }
        d.end_free_stroke(&mut stroke);
        vec::dot(
            d.sculpt_target(&ray).expect("the ray meets the ground"),
            towards,
        )
    }

    /// The grid is 16, and the rays miss its lines, as a pointer does.
    fn column(d: &mut Document) {
        hold(
            d,
            SculptMode::Raise,
            48.0,
            Vec3d::new(256.3, 256.7, 1000.0),
            Vec3d::new(0.0, 0.0, -1.0),
            30,
        );
    }

    #[test]
    fn held_raise_grows_a_column_as_wide_as_the_ring() {
        let mut d = block(Vec3d::new(512.0, 512.0, 64.0));
        column(&mut d);
        // A tenth of the radius a dab: some 140 units in 30 dabs, not a spike chasing its
        // own tip.
        assert!(solid_at(&d, Vec3d::new(256.0, 256.0, 180.0)));
        for side in [Vec3d::new(28.0, 0.0, 0.0), Vec3d::new(0.0, -28.0, 0.0)] {
            assert!(
                solid_at(&d, Vec3d::new(256.0, 256.0, 150.0) + side),
                "the column is wide"
            );
        }
        assert!(!solid_at(&d, Vec3d::new(256.0 + 72.0, 256.0, 150.0)));
        assert!(
            brushes(&d).len() < 150,
            "{} brushes for one column",
            brushes(&d).len()
        );
    }

    #[test]
    fn a_branch_grows_out_of_the_column_over_air() {
        let mut d = block(Vec3d::new(512.0, 512.0, 64.0));
        column(&mut d);
        let side = hold(
            &mut d,
            SculptMode::Raise,
            32.0,
            Vec3d::new(1000.0, 256.7, 160.3),
            Vec3d::new(-1.0, 0.0, 0.0),
            30,
        );
        assert!(-side > 256.0 + 100.0, "the branch reaches out to {}", -side);
        let out = 256.0 + 90.0;
        assert!(solid_at(&d, Vec3d::new(out, 256.0, 160.0)));
        assert!(
            !solid_at(&d, Vec3d::new(out, 256.0, 100.0)),
            "air under the branch"
        );
        assert!(
            solid_at(&d, Vec3d::new(out, 256.0, 32.0)),
            "the ground stays"
        );
    }

    #[test]
    fn held_lower_drills_a_tunnel_into_a_wall() {
        let mut d = block(Vec3d::new(512.0, 256.0, 256.0));
        let deep = hold(
            &mut d,
            SculptMode::Lower,
            24.0,
            Vec3d::new(250.3, -1000.0, 123.7),
            Vec3d::new(0.0, 1.0, 0.0),
            40,
        );
        // A narrow pit kept deepening only once each dab built on the last one's samples;
        // measuring the brushes again, it stopped some two cells in.
        assert!(deep > 40.0, "the tunnel reaches {deep}");
        assert!(!solid_at(&d, Vec3d::new(250.0, 30.0, 124.0)));
        assert!(
            solid_at(&d, Vec3d::new(250.0, 30.0, 124.0 + 48.0)),
            "the roof holds"
        );
        assert!(solid_at(&d, Vec3d::new(250.0, 30.0, 124.0 - 48.0)));
    }

    #[test]
    fn drilling_through_a_wall_leaves_few_brushes_and_none_tiny() {
        // A selected wall 256 by 32 by 192 drilled through on a grid of 8, as the Freeform
        // demo does it.
        let mut d = Document::new(Default::default());
        let wall = Bbox3d::new(
            Vec3d::new(-128.0, -16.0, 0.0),
            Vec3d::new(128.0, 16.0, 192.0),
        );
        d.add_brushes(vec![map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &wall,
            map_model::shapes::DEFAULT_MATERIAL,
        )
        .unwrap()]);
        let params = SculptParameters {
            mode: SculptMode::Lower,
            radius: 40.0,
            strength: 0.5,
            ..Default::default()
        };
        let ray = geometry_math::ray::Ray3d::new(
            Vec3d::new(0.3, -1000.0, 96.7),
            Vec3d::new(0.0, 1.0, 0.0),
        );
        let mut stroke = d.begin_free_stroke(8.0, Vec3d::new(0.0, -1.0, 0.0));
        let at = d.sculpt_target(&ray).unwrap();
        for _ in 0..30 {
            d.sculpt_dab(at, &params, &mut stroke);
        }
        d.end_free_stroke(&mut stroke);
        assert!(
            !solid_at(&d, Vec3d::new(0.0, 0.0, 96.0)),
            "the hole goes through"
        );
        // Before the cells met their neighbours and a stroke's pieces merged at its end,
        // this came to 196 brushes, two of them under half a cell thick.
        let sizes: Vec<Vec3d> = brushes(&d)
            .iter()
            .map(|brush| brush.bounds().size())
            .collect();
        let thin = sizes
            .iter()
            .filter(|size| size.x().min(size.y()).min(size.z()) < 4.0)
            .count();
        assert!(sizes.len() <= 160, "{} brushes", sizes.len());
        assert_eq!(thin, 0, "brushes under half a cell thick");
    }

    #[test]
    fn a_brush_smaller_than_two_cells_still_grows_on_a_coarse_grid() {
        let mut d = block(Vec3d::new(512.0, 512.0, 64.0));
        let ray = geometry_math::ray::Ray3d::new(
            Vec3d::new(1000.0, 256.7, 40.3),
            Vec3d::new(-1.0, 0.0, 0.0),
        );
        let params = SculptParameters {
            mode: SculptMode::Raise,
            radius: 40.0,
            strength: 0.5,
            ..Default::default()
        };
        let mut stroke = d.begin_free_stroke(32.0, Vec3d::new(1.0, 0.0, 0.0));
        let side = d.sculpt_target(&ray).unwrap();
        for _ in 0..20 {
            d.sculpt_dab(side, &params, &mut stroke);
        }
        // The ball reaches two steps, 64 units, so a dab moves the surface 3.2; a ball of
        // 40 on a grid of 32 stalled some 15 units out.
        let out = d.sculpt_target(&ray).unwrap().x() - side.x();
        assert!(out > 48.0, "the side moved {out}");
    }

    #[test]
    fn sculpt_styles_keep_the_piece_geometry_visibility_and_source_metadata() {
        let d = slab();
        let piece = brushes(&d).remove(0);
        let snapshot = piece.clone();
        assert!(with_hidden_faces(&piece, |face| face.export_hidden).is_none());
        let marked = with_hidden_faces(&piece, |face| face.normal().z() > 0.9).unwrap();
        let mut attrs = piece.faces().to_vec();
        for face in &mut attrs {
            face.material_name = "sandstone".into();
            face.line = 100;
            face.heretic2_lighting = Some(Box::new([1.; 4]));
        }
        let source = piece.with_owned_face_attributes(attrs).unwrap();
        let styled = dressed_like(&marked, &[&source]);
        assert!(std::ptr::eq(styled.geometry(), snapshot.geometry()));
        assert!(std::ptr::eq(
            dressed_like(&piece, &[]).faces(),
            snapshot.faces()
        ));
        for (face, prior) in styled.faces().iter().zip(snapshot.faces()) {
            assert_eq!(face.plane, prior.plane);
            assert_eq!(face.points, prior.points);
            assert_eq!(face.line, prior.line);
            assert_eq!(face.heretic2_lighting, prior.heretic2_lighting);
            assert_eq!(face.material_name, "sandstone");
            assert_eq!(face.export_hidden, prior.normal().z() > 0.9);
            assert!(!prior.export_hidden);
        }
    }

    #[test]
    fn sculpted_brushes_come_back_from_a_map_file_with_no_face_wrongly_left_out() {
        let mut d = block(Vec3d::new(512.0, 512.0, 64.0));
        column(&mut d);
        hold(
            &mut d,
            SculptMode::Raise,
            32.0,
            Vec3d::new(1000.0, 256.7, 160.3),
            Vec3d::new(-1.0, 0.0, 0.0),
            30,
        );
        // Corners off the eighth-unit lattice made faces too near alike to build back.
        let map = map_model::io::map_reader::read_map(&d.to_map_text(), None).unwrap();
        let tree = map_model::node::build_tree(&map, &d.world_bounds());
        assert!(tree.warnings.is_empty(), "{}", tree.warnings[0]);
        // Check the reloaded faces too. Checking only their coverage could
        // succeed vacuously if the writer dropped every hidden flag.
        let hidden = |brush: &Brush| {
            brush
                .faces()
                .iter()
                .filter(|face| face.export_hidden)
                .count()
        };
        let original = node::brushes_by_layer(d.tree_world());
        let all: Vec<_> = node::brushes_by_layer(&tree.world)
            .into_iter()
            .map(|(_, brush, _)| brush)
            .collect();
        assert_eq!(all.len(), original.len());
        let count = original
            .iter()
            .map(|(_, brush, _)| hidden(brush))
            .sum::<usize>();
        assert!(
            count > 0,
            "the sculpt must contain at least one hidden face"
        );
        assert_eq!(all.iter().copied().map(hidden).sum::<usize>(), count);
        // A face left out of exports has something just in front of it all over.
        for brush in &all {
            for (index, face) in brush.faces().iter().enumerate() {
                if !face.export_hidden {
                    continue;
                }
                let corners = brush.face_polygon(index).unwrap();
                let middle = corners
                    .iter()
                    .fold(Vec3d::new(0.0, 0.0, 0.0), |a, b| a + *b)
                    / corners.len() as f64;
                for p in corners
                    .iter()
                    .map(|c| middle + (*c - middle) * 0.8)
                    .chain([middle])
                {
                    let ahead = p + face.normal() * 0.05;
                    assert!(all.iter().any(|b| contains(b, ahead)), "{ahead:?} shows");
                }
            }
        }
    }

    /// Faces that show though they lie on a plane of the sculpt grid, other than the planes
    /// of the block the ground started as: steps where a rebuilt cell does not meet the
    /// one beside it, standing out of the surface as slivers or opening it as cracks.
    fn steps_on_the_grid(d: &Document, step: f64, block: &Bbox3d) -> Vec<(Vec3d, Vec3d, f64)> {
        let all = brushes(d);
        let around = Around::new(all.iter(), 16.0);
        let mut found = Vec::new();
        for brush in &all {
            for (index, face) in brush.faces().iter().enumerate() {
                let Some(corners) = brush.face_polygon(index) else {
                    continue;
                };
                let normal = face.normal();
                let Some(axis) = (0..3).find(|&a| normal[a].abs() > 1.0 - 1e-9) else {
                    continue;
                };
                let at = corners[0][axis];
                let on_grid = ((at / step) - (at / step).round()).abs() < 1e-9;
                let on_block =
                    (at - block.min[axis]).abs() < 1e-9 || (at - block.max[axis]).abs() < 1e-9;
                // A face whose corners are all corners of the grid's cells is the
                // surface lying in the plane, where the samples there are all zero.
                let lattice = |p: &Vec3d| {
                    (0..3).all(|a| ((p[a] / step) - (p[a] / step).round()).abs() < 1e-9)
                };
                if !on_grid
                    || on_block
                    || corners.iter().all(lattice)
                    || covered(&face.plane, &corners, &around)
                {
                    continue;
                }
                let area: f64 = (1..corners.len() - 1)
                    .map(|k| {
                        vec::length(vec::cross(
                            corners[k] - corners[0],
                            corners[k + 1] - corners[0],
                        )) / 2.0
                    })
                    .sum();
                // How far the step stands out: its area over its longest side.
                let longest = (0..corners.len())
                    .map(|k| vec::length(corners[(k + 1) % corners.len()] - corners[k]))
                    .fold(0.0, f64::max);
                found.push((corners[0], normal, area / longest.max(1e-9)));
            }
        }
        found
    }

    #[test]
    fn strokes_side_by_side_meet_without_steps() {
        let size = Vec3d::new(512.0, 512.0, 64.0);
        let mut d = block(size);
        column(&mut d);
        // A second stroke beside the first, and smoothing over both: each rebuilds cells
        // beside brushes an earlier stroke built.
        hold(
            &mut d,
            SculptMode::Raise,
            40.0,
            Vec3d::new(300.3, 230.7, 1000.0),
            Vec3d::new(0.0, 0.0, -1.0),
            12,
        );
        for (x, y) in [(256.3, 256.7), (290.3, 240.7), (230.3, 280.7)] {
            hold(
                &mut d,
                SculptMode::Smooth,
                48.0,
                Vec3d::new(x, y, 1000.0),
                Vec3d::new(0.0, 0.0, -1.0),
                6,
            );
        }
        let steps = steps_on_the_grid(&d, 16.0, &Bbox3d::new(Vec3d::new(0.0, 0.0, 0.0), size));
        let most = steps.iter().map(|step| step.2).fold(0.0, f64::max);
        // What is left is where a piece too small for a map file was left out: a hair.
        assert!(
            most <= 2.0,
            "{} steps: {:?}",
            steps.len(),
            &steps[..steps.len().min(8)]
        );
    }
}
