//! Turning a triangle mesh into brushes.
//!
//! A brush is a convex solid and a modelling tool's mesh is neither convex nor solid, so
//! there is no way to turn one into the other that keeps the shape and the count. What
//! this does is give every triangle a thickness: the triangle's corners are offset
//! inwards and the two become a wedge, which is convex whatever the mesh around it does.
//! The result is a shell of the model, hollow, with a wall as thick as it was asked for.
//!
//! What holds, and what does not. Every pair of triangles sharing an **edge** gives two
//! brushes that share a face and do not overlap -- `two_triangles_sharing_an_edge_...`
//! holds that at every fold angle. Pairs that share only a **corner** can still meet in
//! a sliver near it: the monkey has 1642 such pairs out of 962 brushes, none of them
//! edge neighbours, where the obvious construction had 4734 of both kinds. Separating
//! the ones round a corner needs a plane per pair and there is no single one that does
//! it, so this stops there.
//!
//! Three things get it that far, none of them obvious:
//!
//! A corner goes back along the **corner's** normal -- the average of the triangles that
//! meet there -- not the triangle's, so two neighbours agree where their shared back edge
//! is. That is what a modelling tool's own solidify does, and for the same reason.
//!
//! The side of a wedge along an edge shared with another triangle is the plane that
//! bisects the two. Both wedges are bounded by that same plane, from opposite sides, and
//! two convex solids either side of one plane cannot overlap -- so no pair of neighbours
//! can, whatever the surface does between them. Taking the plane through three of the
//! four corners of that side instead, which is the obvious thing again, leaves the fourth
//! off it and the brush reaching past into its neighbour.
//!
//! And the wall is thinner where the model has no room for it: a corner asks how far it
//! is to the far side of the model and takes less than half, and asks how square-on the
//! triangles meeting there are and takes less again where the surface folds inwards.
//! Without the first, the ears and the brow -- thinner than two walls -- have the shell
//! meeting itself coming back.
//!
//! That is what a level wants anyway. Brushes are volumes and a level is built out of
//! walls; a solid-filled model would be a solid block of geometry no one can walk into.
//! It is also the only decomposition that cannot fail: a convex decomposition of an
//! arbitrary mesh is a hard problem with cases that defeat it, and a per-triangle wedge
//! has no cases at all.
//!
//! The cost is one brush per triangle, which is a lot -- Blender's monkey is nine hundred
//! and sixty-eight. Neighbouring triangles that share a plane are merged first, which
//! takes the flat parts of a model down to one brush each and leaves the curved parts
//! alone.

use geometry_math::bbox::Bbox3d;
use geometry_math::plane::Plane3d;
use geometry_math::vec::{self, Vec3d};

use crate::brush::Brush;
use crate::brush_face::BrushFace;

/// What the conversion was asked for.
#[derive(Debug, Clone)]
pub struct Options {
    /// How thick the shell is, in map units.
    pub thickness: f64,
    /// The size the model's longest side is scaled to, in map units. `None` keeps the
    /// mesh's own units, which for a modelling tool is usually about two.
    pub size: Option<f64>,
    /// The material every face wears.
    pub material: String,
    /// The material for a face that is inside the model: the back of the shell and the
    /// sides where one brush meets the next. A compiler and every engine exporter here
    /// throw a face wearing this away, so what is written is only the surface anyone can
    /// see. Empty leaves every face wearing `material`.
    pub inside_material: String,
    /// Join brushes into one where the join adds no space and the result runs into
    /// nothing else. What that buys is fewer brushes for the same shape.
    pub join: bool,
    /// Stand the model up: a modelling tool writes an `.obj` with Y up and a map has Z
    /// up, so a model imported as written lies on its back.
    pub y_up: bool,
    /// Build the model as horizontal layers instead of shelling its surface.
    ///
    /// The way a person builds an organic shape in a brush editor: slice the solid into
    /// slabs, and cut each slab's cross-section into convex pieces. Neighbouring slabs
    /// share the plane between them and pieces within a slab share their edges, so every
    /// brush joins the next by a face and none can overlap. It needs `snap` to say how
    /// tall a slab is.
    pub layered: bool,
    /// Fill the model with grid-aligned boxes instead of shelling its surface.
    ///
    /// A shell cannot avoid overlapping itself where the model is thinner than two walls
    /// -- the monkey's ears and brow are, and no thickness small enough to clear them
    /// leaves brushes worth having. Boxes on a grid cannot overlap at all, by
    /// construction, and a level built of brushes is built of boxes anyway. It needs
    /// `snap` to say how big a box is.
    pub solid: bool,
    /// Round every corner onto a grid of this size before anything else, in map units
    /// after scaling. `None` keeps the mesh's own corners.
    ///
    /// This is the simplification: corners that land on the same grid point become one,
    /// the triangles between them collapse and are dropped, and what is left is coarser
    /// and has fewer brushes. It also puts the model on the grid, which is where a
    /// brush-built level wants its geometry anyway.
    pub snap: Option<f64>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            thickness: 4.0,
            size: Some(256.0),
            material: "stone".to_string(),
            inside_material: "skip".to_string(),
            join: true,
            y_up: true,
            layered: false,
            solid: false,
            snap: None,
        }
    }
}

/// What the conversion produced, and what it could not.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// How many triangles the mesh had.
    pub triangles: usize,
    /// How many brushes came out.
    pub brushes: usize,
    /// Triangles that made no brush: ones with no area or with a corner that is not a
    /// number, or so thin that thickening them produced a solid the polyhedron builder
    /// threw away. In layers, the pieces and outlines that could not be built.
    pub dropped: usize,
    /// Triangles that collapsed onto the grid, two of their corners having become one.
    pub collapsed: usize,
    /// Brushes that went away by being joined into a neighbour.
    pub joined: usize,
    /// Why nothing was built, when the options do not suit the model.
    pub problem: Option<&'static str>,
}

const GRID_TOO_FINE: &str = "the grid is too fine for the size of the model";
/// The most cells a solid fill may test.
const MAX_CELLS: usize = 4_000_000;
/// The most layers a layered conversion may cut the model into.
const MAX_SLABS: i64 = 1 << 16;

/// Reads a Wavefront `.obj` and builds the brushes for what it holds.
///
/// The positions and the faces, and nothing else: a material, a texture coordinate and a
/// normal all belong to a mesh rather than to a brush, and a brush's material is the one
/// the options name. A polygon of more than three corners is fanned into triangles from
/// its first, which is what the rest of this workspace does with an `.obj` face.
pub fn brushes_from_obj(
    source: &str,
    world_bounds: &Bbox3d,
    options: &Options,
) -> (Vec<Brush>, Report) {
    let mut positions: Vec<Vec3d> = Vec::new();
    let mut triangles: Vec<[Vec3d; 3]> = Vec::new();

    for line in source.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let mut number = || words.next().and_then(|w| w.parse::<f64>().ok());
                if let (Some(x), Some(y), Some(z)) = (number(), number(), number()) {
                    positions.push(Vec3d::new(x, y, z));
                }
            }
            Some("f") => {
                // `v`, `v/vt`, `v//vn` and `v/vt/vn` all begin with the position, and a
                // negative index counts back from the end.
                let corners: Vec<usize> = words
                    .filter_map(|word| {
                        crate::obj_model::index(word.split('/').next()?, positions.len())
                    })
                    .collect();
                for at in 1..corners.len().saturating_sub(1) {
                    triangles.push([
                        positions[corners[0]],
                        positions[corners[at]],
                        positions[corners[at + 1]],
                    ]);
                }
            }
            _ => {}
        }
    }

    drop(positions);
    convert_triangles(triangles, world_bounds, options)
}

/// Builds the brushes for a mesh of triangles, each three positions in order.
///
/// `world_bounds` is what a brush is clipped against, as everywhere else.
pub fn brushes_from_triangles(
    triangles: &[[Vec3d; 3]],
    world_bounds: &Bbox3d,
    options: &Options,
) -> (Vec<Brush>, Report) {
    convert_triangles(triangles.to_vec(), world_bounds, options)
}

fn convert_triangles(
    mut scaled: Vec<[Vec3d; 3]>,
    world_bounds: &Bbox3d,
    options: &Options,
) -> (Vec<Brush>, Report) {
    let mut report = Report {
        triangles: scaled.len(),
        ..Report::default()
    };
    // A corner that is not a number has no place, and would spoil the bounds of the rest.
    scaled.retain(|triangle| {
        triangle
            .iter()
            .all(|corner| corner.v.iter().all(|v| v.is_finite()))
    });
    report.dropped = report.triangles - scaled.len();
    let finite = scaled.len();
    if options.y_up {
        // The inverse of the OBJ exporter: Y becomes up and Z becomes -Y.
        for point in scaled.iter_mut().flatten() {
            *point = Vec3d::new(point.x(), -point.z(), point.y());
        }
    }
    scale_to_fit(&mut scaled, options.size);

    if options.layered {
        let Some(grid) = options.snap.filter(|g| *g > 0.0) else {
            return (Vec::new(), report);
        };
        let mut brushes = Vec::new();
        let Some(slabs) = slabs(&scaled, grid) else {
            report.problem = Some(GRID_TOO_FINE);
            return (brushes, report);
        };
        for (bounds, rings) in slabs {
            let (pieces, lost) = crate::text::convex_pieces(&rings);
            report.dropped += lost;
            for piece in pieces {
                match slab_brush(&piece, bounds, world_bounds, &options.material) {
                    Some(brush) => brushes.push(brush),
                    None => report.dropped += 1,
                }
            }
        }
        report.brushes = brushes.len();
        return (brushes, report);
    }

    if options.solid {
        let Some(grid) = options.snap.filter(|g| *g > 0.0) else {
            return (Vec::new(), report);
        };
        let mut brushes = Vec::new();
        let Some(boxes) = fill_with_boxes(&scaled, grid) else {
            report.problem = Some(GRID_TOO_FINE);
            return (brushes, report);
        };
        for bounds in boxes {
            match crate::shapes::create_cuboid(world_bounds, &bounds, &options.material) {
                Ok(brush) => brushes.push(brush),
                Err(_) => report.dropped += 1,
            }
        }
        report.brushes = brushes.len();
        return (brushes, report);
    }

    let mut snapped = scaled;
    snap_to_grid(&mut snapped, options.snap);
    report.collapsed = finite - snapped.len();

    // Which way each corner faces, before any merging: two triangles that meet at a
    // corner have to agree about where its back is, or the wedges built from them cross.
    let corners = corner_normals(&snapped);

    let edges = edge_bisectors(&snapped);
    let thickness = corner_thickness(&snapped, &corners, options.thickness.abs().max(1e-3));

    let mut brushes: Vec<Brush> = Vec::new();
    for triangle in &snapped {
        match wedge(
            triangle,
            &thickness,
            &corners,
            &edges,
            world_bounds,
            &options.material,
        ) {
            Some(brush) => brushes.push(brush),
            None => report.dropped += 1,
        }
    }
    if options.join {
        let before = brushes.len();
        brushes = join_convex(brushes, world_bounds);
        report.joined = before - brushes.len();
    }
    if !options.inside_material.is_empty() {
        let mut surface: Vec<Plane3d> = snapped.iter().filter_map(|t| plane_of(t)).collect();
        surface.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        brushes = brushes
            .iter()
            .map(|brush| {
                dress(
                    brush,
                    &surface,
                    world_bounds,
                    &options.material,
                    &options.inside_material,
                )
                .unwrap_or_else(|| brush.clone())
            })
            .collect();
    }

    report.brushes = brushes.len();
    (brushes, report)
}

/// Puts the inside material on every face that is not part of the model's surface.
///
/// A face is outside when it lies in the plane of one of the mesh's own triangles and
/// faces the same way. Everything else is the back of the shell or a wall against the
/// next brush, and an export throws a face wearing the inside material away -- which is
/// most of the faces in the file.
///
/// By plane rather than by which face was built first, so it still holds after two
/// brushes have been joined into one and the faces are the hull's rather than the
/// wedge's. The planes of `surface` are sorted by distance.
fn dress(
    brush: &Brush,
    surface: &[Plane3d],
    world_bounds: &Bbox3d,
    outside: &str,
    inside: &str,
) -> Option<Brush> {
    let on_surface = |plane: &Plane3d| {
        let first = surface.partition_point(|face| face.distance - plane.distance <= -1e-4);
        surface[first..]
            .iter()
            .take_while(|face| face.distance - plane.distance < 1e-4)
            .any(|face| vec::dot(face.normal, plane.normal) > 0.9995)
    };
    let faces: Vec<BrushFace> = brush
        .faces()
        .iter()
        .map(|face| {
            let mut face = face.clone();
            let name = if on_surface(&face.plane) {
                outside
            } else {
                inside
            };
            face.material_name = name.into();
            face
        })
        .collect();
    Brush::from_faces(world_bounds, faces).ok()
}

/// Joins brushes into one wherever the join changes nothing.
///
/// Compare the hull with the volume of the union, counting any overlap
/// only once. The result also has to stay clear of all the other brushes.
///
/// Greedy and repeated: every accepted join makes new neighbours worth trying, so the
/// sweep runs until a pass changes nothing.
///
/// The order is that of the list: a brush takes in the first later one it can.
fn join_convex(brushes: Vec<Brush>, world_bounds: &Bbox3d) -> Vec<Brush> {
    let mut index = BoundsIndex::new(brushes.iter().map(Brush::bounds));
    // A brush that was joined into another leaves its place empty, so the others keep
    // their numbers.
    let mut brushes: Vec<Option<Brush>> = brushes.into_iter().map(Some).collect();
    loop {
        let mut joined = false;
        for at in 0..brushes.len() {
            while let Some(brush) = &brushes[at] {
                let merged = index.near(&brush.bounds()).into_iter().find_map(|with| {
                    if with <= at {
                        return None;
                    }
                    let one = join_two(brush, brushes[with].as_ref()?, world_bounds)?;
                    // Not into anything else, either.
                    let clear = index.near(&one.bounds()).into_iter().all(|other| {
                        other == at
                            || other == with
                            || brushes[other]
                                .as_ref()
                                .is_none_or(|brush| !solids_meet(&one, brush))
                    });
                    clear.then_some((with, one))
                });
                let Some((with, one)) = merged else {
                    break;
                };
                index.insert(at, &one.bounds());
                brushes[at] = Some(one);
                brushes[with] = None;
                joined = true;
            }
        }
        if !joined {
            return brushes.into_iter().flatten().collect();
        }
    }
}

/// Finds the boxes near a box, through a grid of cells about as large as the boxes are.
struct BoundsIndex {
    cell: f64,
    cells: rustc_hash::FxHashMap<[i64; 3], Vec<usize>>,
    /// Boxes over so many cells that they are always looked at.
    large: Vec<usize>,
}

impl BoundsIndex {
    fn new(bounds: impl Iterator<Item = Bbox3d> + Clone) -> Self {
        let longest = |b: Bbox3d| b.size().v.into_iter().fold(0.0, f64::max);
        let count = bounds.clone().count().max(1);
        let mut index = Self {
            cell: (bounds.clone().map(longest).sum::<f64>() / count as f64).max(1e-3),
            cells: Default::default(),
            large: Vec::new(),
        };
        for (at, bounds) in bounds.enumerate() {
            index.insert(at, &bounds);
        }
        index
    }

    /// The cells a box touches, or `None` when they are too many to list.
    fn cells(&self, bounds: &Bbox3d) -> Option<impl Iterator<Item = [i64; 3]>> {
        let cell = |v: f64| (v / self.cell).floor() as i64;
        let (low, high) = (bounds.min.v.map(cell), bounds.max.v.map(cell));
        let spans = (0..3).map(|axis| high[axis].saturating_sub(low[axis]).saturating_add(1));
        (spans.fold(1_i64, i64::saturating_mul) <= 64).then(|| {
            (low[0]..=high[0]).flat_map(move |x| {
                (low[1]..=high[1]).flat_map(move |y| (low[2]..=high[2]).map(move |z| [x, y, z]))
            })
        })
    }

    /// Adds a box. One that has grown is added again under the same number.
    fn insert(&mut self, at: usize, bounds: &Bbox3d) {
        match self.cells(bounds) {
            Some(cells) => {
                for cell in cells {
                    self.cells.entry(cell).or_default().push(at);
                }
            }
            None => self.large.push(at),
        }
    }

    /// The numbers of every box that may meet the given one, in order.
    fn near(&self, bounds: &Bbox3d) -> Vec<usize> {
        let mut near = self.large.clone();
        match self.cells(bounds) {
            Some(cells) => {
                near.extend(cells.filter_map(|cell| self.cells.get(&cell)).flatten());
            }
            None => near.extend(self.cells.values().flatten()),
        }
        near.sort_unstable();
        near.dedup();
        near
    }
}

/// The two as one brush, if the join adds nothing.
fn join_two(a: &Brush, b: &Brush, world_bounds: &Bbox3d) -> Option<Brush> {
    // Far apart is most pairs, and the hull is the expensive part.
    if !a.bounds().intersects(&b.bounds()) {
        return None;
    }
    let mut points = a.vertex_positions();
    points.extend(b.vertex_positions());
    let geometry = crate::polyhedron::Polyhedron::from_points(
        &points,
        geometry_math::scalar::Float::ALMOST_ZERO,
    )
    .ok()?;
    let one = Brush::from_polyhedron(geometry, a.faces().first()?.material_name.as_str());
    if !world_bounds.contains(&one.bounds()) {
        return None;
    }

    // The join is free exactly when it swallowed no space between the two.
    let together = a.volume() + b.volume();
    let slack = together.max(1.0) * 1e-6;
    let excess = one.volume() - together;
    if excess >= slack {
        return None;
    }
    // A separating face rules out overlap for the common case of neighbours.
    // Only clip plausible joins where the two wedges might overlap.
    let overlap = if solids_meet(a, b) {
        crate::csg::intersect(a, b).map_or(0.0, |intersection| intersection.volume())
    } else {
        0.0
    };
    (excess + overlap < slack).then_some(one)
}

/// Whether two convex solids have volume in common, rather than merely touching.
fn solids_meet(a: &Brush, b: &Brush) -> bool {
    if !a.bounds().intersects(&b.bounds()) {
        return false;
    }
    !apart(a, b) && !apart(b, a)
}

/// Whether a face of `a` has all of `b` on or beyond it.
fn apart(a: &Brush, b: &Brush) -> bool {
    let corners = b.geometry().vertices();
    a.faces().iter().any(|face| {
        corners
            .iter()
            .all(|corner| face.plane.point_distance(corner.position) > -1e-6)
    })
}

/// Scales the mesh so its longest side is `size`, about its own middle.
///
/// A modelling tool's model is a couple of units across and a map's grid is measured in
/// tens, so an unscaled import lands as a speck. `None` keeps what the file said.
fn scale_to_fit(triangles: &mut [[Vec3d; 3]], size: Option<f64>) {
    let Some(size) = size else { return };
    let Some(bounds) = Bbox3d::merge_all(triangles.iter().flatten().copied()) else {
        return;
    };
    let extent = bounds.size();
    let longest = extent.x().max(extent.y()).max(extent.z());
    if longest <= 0.0 {
        return;
    }
    let factor = size / longest;
    let centre = bounds.center();
    for corner in triangles.iter_mut().flatten() {
        *corner = (*corner - centre) * factor;
    }
}

/// The model sliced into horizontal slabs, each with the outlines of its cross-section.
///
/// The cut is taken at the middle of the slab, so a slab is as wide as the model is
/// half-way up it. Each triangle crossing that height contributes a segment, and the
/// segments are chained into closed rings. `None` when there are more than [`MAX_SLABS`].
#[allow(clippy::type_complexity)]
fn slabs(
    triangles: &[[Vec3d; 3]],
    grid: f64,
) -> Option<Vec<((f64, f64), Vec<crate::text::Outline>)>> {
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for triangle in triangles {
        for corner in triangle {
            low = low.min(corner.z());
            high = high.max(corner.z());
        }
    }
    if !low.is_finite() || high <= low {
        return Some(Vec::new());
    }

    let first = (low / grid).floor() as i64;
    let last = (high / grid).ceil() as i64;
    if last.saturating_sub(first) > MAX_SLABS {
        return None;
    }
    let mut out = Vec::new();
    for step in first..last {
        let bottom = step as f64 * grid;
        let top = bottom + grid;
        let rings = rings_at(triangles, (bottom + top) / 2.0);
        if !rings.is_empty() {
            out.push(((bottom, top), rings));
        }
    }
    Some(out)
}

/// The closed outlines where the mesh crosses the plane `z = height`.
fn rings_at(triangles: &[[Vec3d; 3]], height: f64) -> Vec<crate::text::Outline> {
    let mut segments: Vec<(geometry_math::vec::Vec2d, geometry_math::vec::Vec2d)> = Vec::new();
    for triangle in triangles {
        let mut crossings = Vec::new();
        for at in 0..3 {
            let (a, b) = (triangle[at], triangle[(at + 1) % 3]);
            let (za, zb) = (a.z() - height, b.z() - height);
            // One corner either side: the edge crosses. A corner exactly on the plane is
            // taken as being above it, so an edge lying in the plane contributes nothing
            // and a corner touching it is not counted twice.
            if (za < 0.0) == (zb < 0.0) {
                continue;
            }
            let t = za / (za - zb);
            let point = a + (b - a) * t;
            crossings.push(geometry_math::vec::Vec2d::new(point.x(), point.y()));
        }
        if crossings.len() == 2 {
            segments.push((crossings[0], crossings[1]));
        }
    }
    chain(segments)
}

/// Joins loose segments into closed rings, end to end.
fn chain(
    segments: Vec<(geometry_math::vec::Vec2d, geometry_math::vec::Vec2d)>,
) -> Vec<crate::text::Outline> {
    // A cut through a mesh gives the same point from two triangles at slightly different
    // precision, so ends are matched by nearness rather than by equality.
    const NEAR: f64 = 1e-6;
    let close = |a: geometry_math::vec::Vec2d, b: geometry_math::vec::Vec2d| {
        (a.x() - b.x()).abs() < NEAR && (a.y() - b.y()).abs() < NEAR
    };

    // Every segment under the cells of both its ends. Two ends that match are in the same
    // cell or in cells next to each other.
    let cell = |point: geometry_math::vec::Vec2d| point.v.map(|v| (v / NEAR).floor() as i64);
    let mut ends = rustc_hash::FxHashMap::<[i64; 2], Vec<usize>>::default();
    for (at, (a, b)) in segments.iter().enumerate() {
        ends.entry(cell(*a)).or_default().push(at);
        ends.entry(cell(*b)).or_default().push(at);
    }
    // The segments not yet used, and where in that list each of them is.
    let mut left: Vec<usize> = (0..segments.len()).collect();
    let mut place = left.clone();
    const USED: usize = usize::MAX;

    let mut rings = Vec::new();
    while let Some(first) = left.pop() {
        place[first] = USED;
        let (start, mut end) = segments[first];
        let mut ring = vec![start, end];
        loop {
            let [x, y] = cell(end);
            let next = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dy| [x.saturating_add(dx), y.saturating_add(dy)]))
                .filter_map(|cell| ends.get(&cell))
                .flatten()
                .copied()
                .filter(|&at| {
                    let (a, b) = segments[at];
                    place[at] != USED && (close(a, end) || close(b, end))
                })
                .min_by_key(|&at| place[at]);
            let Some(at) = next else {
                break;
            };
            let gap = place[at];
            left.swap_remove(gap);
            if let Some(&moved) = left.get(gap) {
                place[moved] = gap;
            }
            place[at] = USED;
            let (a, b) = segments[at];
            end = if close(a, end) { b } else { a };
            if close(end, start) {
                break;
            }
            ring.push(end);
        }
        // The polygon builder implicitly closes a ring. Do not invent a
        // diagonal across an open cross-section when the segments run out.
        if ring.len() >= 3 && close(end, start) {
            rings.push(ring);
        }
    }
    rings
}

/// One convex piece of a slab, extruded from its bottom to its top.
///
/// From its corners rather than from planes: the piece is convex, so every corner is on
/// the solid and its hull is the prism. That is how `text::prism` builds a letter's
/// stroke, and it saves having to get a winding right for each of the walls.
fn slab_brush(
    polygon: &[geometry_math::vec::Vec2d],
    (bottom, top): (f64, f64),
    world_bounds: &Bbox3d,
    material: &str,
) -> Option<Brush> {
    if polygon.len() < 3 || top <= bottom {
        return None;
    }
    let mut points = Vec::with_capacity(polygon.len() * 2);
    for corner in polygon {
        points.push(Vec3d::new(corner.x(), corner.y(), bottom));
        points.push(Vec3d::new(corner.x(), corner.y(), top));
    }
    let geometry = crate::polyhedron::Polyhedron::from_points(
        &points,
        geometry_math::scalar::Float::ALMOST_ZERO,
    )
    .ok()?;
    let brush = Brush::from_polyhedron(geometry, material);
    world_bounds.contains(&brush.bounds()).then_some(brush)
}

/// Fills the inside of a closed mesh with grid-aligned boxes.
///
/// Every cell of a grid over the model is tested for being inside it, and the cells that
/// are get joined into as few boxes as they will make. Two boxes on a grid never share
/// space, so nothing here can overlap; and a box is what a brush-built level is made of,
/// so the result is geometry an editor can go on working with rather than a mesh in
/// disguise.
///
/// Inside is decided by counting how many triangles a ray from the cell's middle crosses
/// on its way out: an odd number means it started inside. The ray goes along +x, and a
/// crossing exactly at a triangle's edge is counted by a consistent rule, so a cell on a
/// seam is not counted twice.
///
/// `None` when the grid has more than [`MAX_CELLS`].
fn fill_with_boxes(triangles: &[[Vec3d; 3]], grid: f64) -> Option<Vec<Bbox3d>> {
    let mut bounds: Option<Bbox3d> = None;
    for triangle in triangles {
        for corner in triangle {
            bounds = Some(match bounds {
                Some(box3) => box3.merged_with_point(*corner),
                None => Bbox3d::new(*corner, *corner),
            });
        }
    }
    let Some(bounds) = bounds else {
        return Some(Vec::new());
    };

    let cell = |v: f64| (v / grid).floor() as i64;
    let (lo, hi) = (bounds.min, bounds.max);
    let (x0, y0, z0) = (cell(lo.x()), cell(lo.y()), cell(lo.z()));
    // A tiny grid saturates the cell numbers.
    let cells =
        |from: i64, to: f64| cell(to).saturating_add(1).saturating_sub(from).max(0) as usize;
    let (nx, ny, nz) = (cells(x0, hi.x()), cells(y0, hi.y()), cells(z0, hi.z()));
    let count = nx
        .checked_mul(ny)
        .and_then(|n| n.checked_mul(nz))
        .filter(|n| *n <= MAX_CELLS)?;
    if count == 0 {
        return Some(Vec::new());
    }

    // A ray can hit only a triangle whose extent on an axis across it holds the ray. The
    // margin covers the slack of the crossing test.
    let margin = 1e-6 * (1.0 + vec::length(bounds.size()));
    let near = |triangle: &&[Vec3d; 3], axis: usize, value: f64| {
        triangle.iter().any(|corner| corner[axis] >= value - margin)
            && triangle.iter().any(|corner| corner[axis] <= value + margin)
    };
    let at = |x: usize, y: usize, z: usize| (z * ny + y) * nx + x;
    let mut inside = vec![false; count];
    for z in 0..nz {
        let oz = (z0 + z as i64) as f64 * grid + grid / 2.0;
        let layer: Vec<_> = triangles.iter().filter(|t| near(t, 2, oz)).collect();
        for y in 0..ny {
            // One ray per row along +x, so a row is decided in one pass over the
            // triangles rather than one pass per cell.
            let oy = (y0 + y as i64) as f64 * grid + grid / 2.0;
            let row = layer.iter().copied().filter(|t| near(t, 1, oy));
            let crossings = crossings_along_x(row, oy, oz);
            if crossings.is_empty() {
                continue;
            }
            for x in 0..nx {
                let ox = (x0 + x as i64) as f64 * grid + grid / 2.0;
                let ahead = crossings.iter().filter(|c| **c > ox).count();
                if ahead % 2 == 1 {
                    inside[at(x, y, z)] = true;
                }
            }
        }
    }

    Some(greedy_boxes(&inside, (nx, ny, nz), (x0, y0, z0), grid))
}

/// Where a ray along +x through `(y, z)` crosses the mesh.
fn crossings_along_x<'a>(
    triangles: impl Iterator<Item = &'a [Vec3d; 3]>,
    y: f64,
    z: f64,
) -> Vec<f64> {
    let mut out = Vec::new();
    for triangle in triangles {
        // Barycentric in the y/z plane, which is what the ray's direction leaves.
        let (a, b, c) = (triangle[0], triangle[1], triangle[2]);
        let (aby, abz) = (b.y() - a.y(), b.z() - a.z());
        let (acy, acz) = (c.y() - a.y(), c.z() - a.z());
        let denominator = aby * acz - abz * acy;
        if denominator.abs() < 1e-12 {
            continue;
        }
        let (py, pz) = (y - a.y(), z - a.z());
        let u = (py * acz - pz * acy) / denominator;
        let v = (pz * aby - py * abz) / denominator;
        // Closed, with a little slack: a ray landing exactly on the diagonal two
        // triangles share must not be turned away by both, which is what a half-open
        // test does when the two do not agree about which of them owns it. Both claim
        // it here and the pair of crossings is folded into one below.
        const SLACK: f64 = 1e-9;
        if u < -SLACK || v < -SLACK || u + v > 1.0 + SLACK {
            continue;
        }
        out.push(a.x() + u * (b.x() - a.x()) + v * (c.x() - a.x()));
    }
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    out
}

/// Joins a field of filled cells into as few boxes as they will make.
///
/// The usual greedy sweep: take the first cell not yet in a box, grow along x while the
/// row is filled, then along y while the whole row is, then along z while the whole
/// slab is. It does not find the fewest boxes there are -- that is a hard problem -- but
/// it turns a wall into one brush and a flat region into a handful.
fn greedy_boxes(
    inside: &[bool],
    (nx, ny, nz): (usize, usize, usize),
    (x0, y0, z0): (i64, i64, i64),
    grid: f64,
) -> Vec<Bbox3d> {
    let at = |x: usize, y: usize, z: usize| (z * ny + y) * nx + x;
    let mut taken = vec![false; inside.len()];
    let mut out = Vec::new();

    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                if !inside[at(x, y, z)] || taken[at(x, y, z)] {
                    continue;
                }
                let mut w = 1;
                while x + w < nx && inside[at(x + w, y, z)] && !taken[at(x + w, y, z)] {
                    w += 1;
                }
                let mut h = 1;
                'rows: while y + h < ny {
                    for i in 0..w {
                        if !inside[at(x + i, y + h, z)] || taken[at(x + i, y + h, z)] {
                            break 'rows;
                        }
                    }
                    h += 1;
                }
                let mut d = 1;
                'slabs: while z + d < nz {
                    for j in 0..h {
                        for i in 0..w {
                            if !inside[at(x + i, y + j, z + d)] || taken[at(x + i, y + j, z + d)] {
                                break 'slabs;
                            }
                        }
                    }
                    d += 1;
                }

                for k in 0..d {
                    for j in 0..h {
                        for i in 0..w {
                            taken[at(x + i, y + j, z + k)] = true;
                        }
                    }
                }
                let min = Vec3d::new(
                    (x0 + x as i64) as f64 * grid,
                    (y0 + y as i64) as f64 * grid,
                    (z0 + z as i64) as f64 * grid,
                );
                let max = min + Vec3d::new(w as f64 * grid, h as f64 * grid, d as f64 * grid);
                out.push(Bbox3d::new(min, max));
            }
        }
    }
    out
}

/// Rounds every corner onto a grid, and drops the triangles that collapse doing it.
///
/// Vertex clustering, the simplest decimation there is: corners near each other become
/// the same corner, and a triangle whose corners are no longer three distinct points has
/// no area and goes. It is a blunt instrument -- it does not choose what to keep -- but
/// it cannot fail on any mesh, and the coarseness it leaves is the coarseness a
/// brush-built level is made of anyway.
fn snap_to_grid(triangles: &mut Vec<[Vec3d; 3]>, grid: Option<f64>) {
    let Some(grid) = grid.filter(|g| *g > 0.0) else {
        return;
    };
    let round = |v: Vec3d| {
        Vec3d::new(
            (v.x() / grid).round() * grid,
            (v.y() / grid).round() * grid,
            (v.z() / grid).round() * grid,
        )
    };
    triangles.retain_mut(|t| {
        *t = t.map(round);
        t[0] != t[1] && t[1] != t[2] && t[2] != t[0]
    });
}

/// The way each corner of the mesh faces: the average of the normals of the triangles
/// that meet there.
///
/// Keyed by the rounded position, because a modelling tool writes the same corner into
/// several triangles and they have to be recognised as one. Where a corner is not in the
/// table -- it belongs to no triangle with area -- the caller falls back to the face's
/// own normal.
fn corner_normals(triangles: &[[Vec3d; 3]]) -> std::collections::HashMap<(i64, i64, i64), Vec3d> {
    let mut sums: std::collections::HashMap<(i64, i64, i64), Vec3d> = Default::default();
    for triangle in triangles {
        let Some(plane) = plane_of(triangle) else {
            continue;
        };
        for corner in triangle {
            let at = sums.entry(corner_key(*corner)).or_insert_with(Vec3d::zero);
            *at += plane.normal;
        }
    }
    sums.into_iter()
        .filter_map(|(key, sum)| {
            let length = vec::length(sum);
            (length > 1e-9).then(|| (key, sum / length))
        })
        .collect()
}

/// How thick the wall may be at each corner, which is never more than the model has room
/// for there.
///
/// A shell of a fixed thickness meets itself wherever the model is thinner than two
/// walls -- the monkey's ears and brow are -- and the two wedges then genuinely occupy
/// the same space. So each corner asks how far it is to the far side: a ray straight in
/// along the corner's own normal, and the nearest triangle it reaches. The wall there is
/// the smaller of what was asked for and a little under half that distance, so the two
/// sides stop short of each other with a gap between them.
///
/// Only the inner surface moves. From outside the model is exactly the mesh it was.
fn corner_thickness(
    triangles: &[[Vec3d; 3]],
    normals: &std::collections::HashMap<(i64, i64, i64), Vec3d>,
    asked: f64,
) -> std::collections::HashMap<(i64, i64, i64), f64> {
    // How square-on each triangle meeting at a corner is to the corner's own normal. At
    // a corner where the surface folds inwards, a triangle can face nearly sideways to
    // it, and a corner pushed the full depth along the normal comes out on the far side
    // of that triangle -- which is a wedge reaching into a neighbour it shares no edge
    // with, and the bisecting planes say nothing about those. Shortening the wall by how
    // square-on the worst of them is keeps it on the inside of all of them.
    let mut squareness: std::collections::HashMap<(i64, i64, i64), f64> = Default::default();
    for triangle in triangles {
        let Some(plane) = plane_of(triangle) else {
            continue;
        };
        for corner in triangle {
            let key = corner_key(*corner);
            let Some(normal) = normals.get(&key) else {
                continue;
            };
            let facing = vec::dot(plane.normal, *normal);
            let at = squareness.entry(key).or_insert(1.0);
            *at = at.min(facing);
        }
    }

    let tree = TriangleTree::new(triangles);
    normals
        .iter()
        .map(|(key, normal)| {
            let from = Vec3d::new(
                key.0 as f64 / 1024.0,
                key.1 as f64 / 1024.0,
                key.2 as f64 / 1024.0,
            );
            let room = tree.nearest_hit(from, -*normal).unwrap_or(f64::INFINITY);
            let facing = squareness.get(key).copied().unwrap_or(1.0).clamp(0.05, 1.0);
            (*key, (asked * facing).min(room * 0.45).max(1e-3))
        })
        .collect()
}

/// The triangles of a mesh in a tree of boxes, for casting rays.
struct TriangleTree {
    triangles: Vec<[Vec3d; 3]>,
    /// The boxes in the order of a walk that visits the first half of a range before the
    /// second. Each comes with the number of boxes in its own part of the tree.
    boxes: Vec<(Bbox3d, usize)>,
}

impl TriangleTree {
    const LEAF: usize = 8;

    fn new(triangles: &[[Vec3d; 3]]) -> Self {
        let mut tree = Self {
            triangles: triangles.to_vec(),
            boxes: Vec::new(),
        };
        let mut triangles = std::mem::take(&mut tree.triangles);
        if let Some(all) = Bbox3d::merge_all(triangles.iter().flatten().copied()) {
            // The crossing test is not exact, so a hit can lie a little outside its
            // triangle.
            let margin = 1e-6 * (1.0 + vec::length(all.size()));
            tree.split(&mut triangles, margin);
        }
        tree.triangles = triangles;
        tree
    }

    fn split(&mut self, triangles: &mut [[Vec3d; 3]], margin: f64) {
        let bounds =
            Bbox3d::merge_all(triangles.iter().flatten().copied()).expect("a range is never empty");
        let at = self.boxes.len();
        self.boxes.push((bounds.expand(margin), 1));
        if triangles.len() > Self::LEAF {
            let size = bounds.size();
            let axis = size.find_max_component(0);
            let middle = triangles.len() / 2;
            triangles.select_nth_unstable_by(middle, |a, b| {
                let sum = |t: &[Vec3d; 3]| t[0][axis] + t[1][axis] + t[2][axis];
                sum(a).total_cmp(&sum(b))
            });
            let (first, second) = triangles.split_at_mut(middle);
            self.split(first, margin);
            self.split(second, margin);
            self.boxes[at].1 = self.boxes.len() - at;
        }
    }

    /// As the free function [`nearest_hit`] over all triangles.
    fn nearest_hit(&self, from: Vec3d, direction: Vec3d) -> Option<f64> {
        let mut nearest: Option<f64> = None;
        if !self.triangles.is_empty() {
            self.visit(0, &self.triangles, from, direction, &mut nearest);
        }
        nearest
    }

    fn visit(
        &self,
        at: usize,
        triangles: &[[Vec3d; 3]],
        from: Vec3d,
        direction: Vec3d,
        nearest: &mut Option<f64>,
    ) {
        let limit = nearest.unwrap_or(f64::INFINITY);
        if !ray_meets_box(&self.boxes[at].0, from, direction, limit) {
            return;
        }
        if triangles.len() <= Self::LEAF {
            if let Some(hit) = nearest_hit(triangles, from, direction) {
                *nearest = Some(hit.min(limit));
            }
            return;
        }
        let (first, second) = triangles.split_at(triangles.len() / 2);
        self.visit(at + 1, first, from, direction, nearest);
        let after = at + 1 + self.boxes[at + 1].1;
        self.visit(after, second, from, direction, nearest);
    }
}

/// Whether a ray enters a box before it has gone `limit`.
fn ray_meets_box(bounds: &Bbox3d, from: Vec3d, direction: Vec3d, limit: f64) -> bool {
    let (mut enter, mut leave) = (0.0_f64, limit);
    for axis in 0..3 {
        if direction[axis] == 0.0 {
            if from[axis] < bounds.min[axis] || from[axis] > bounds.max[axis] {
                return false;
            }
            continue;
        }
        let a = (bounds.min[axis] - from[axis]) / direction[axis];
        let b = (bounds.max[axis] - from[axis]) / direction[axis];
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    enter <= leave
}

/// How far along `direction` from `from` the nearest triangle is, ignoring the ones the
/// ray starts on.
fn nearest_hit(triangles: &[[Vec3d; 3]], from: Vec3d, direction: Vec3d) -> Option<f64> {
    // Far enough off the surface not to hit the triangles meeting at this very corner,
    // and near enough not to step over a thin wall.
    const SKIN: f64 = 1e-3;
    let mut nearest: Option<f64> = None;
    for triangle in triangles {
        let (a, b, c) = (triangle[0], triangle[1], triangle[2]);
        let (e1, e2) = (b - a, c - a);
        let h = vec::cross(direction, e2);
        let det = vec::dot(e1, h);
        if det.abs() < 1e-12 {
            continue;
        }
        let inverse = 1.0 / det;
        let s = from - a;
        let u = vec::dot(s, h) * inverse;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = vec::cross(s, e1);
        let v = vec::dot(direction, q) * inverse;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        let distance = vec::dot(e2, q) * inverse;
        if distance > SKIN && nearest.is_none_or(|best| distance < best) {
            nearest = Some(distance);
        }
    }
    nearest
}

/// A corner's key in the normal table: its position, rounded fine enough that two corners
/// a modelling tool wrote at slightly different precision meet.
fn corner_key(corner: Vec3d) -> (i64, i64, i64) {
    (
        (corner.x() * 1024.0).round() as i64,
        (corner.y() * 1024.0).round() as i64,
        (corner.z() * 1024.0).round() as i64,
    )
}

/// The plane a triangle lies in, or `None` when it has no area to have one.
fn plane_of(polygon: &[Vec3d]) -> Option<Plane3d> {
    let (a, b, c) = (*polygon.first()?, *polygon.get(1)?, *polygon.get(2)?);
    let normal = vec::cross(b - a, c - a);
    let length = vec::length(normal);
    if length <= 1e-9 {
        return None;
    }
    let normal = normal / length;
    Some(Plane3d::from_anchor_and_normal(a, normal))
}

/// A convex solid: the triangle in front, the same triangle offset behind, and one side
/// joining them along each edge.
///
/// The side along an edge shared with another triangle is that edge's bisecting plane,
/// which both wedges use, so neither can reach into the other. An edge with only one
/// triangle on it -- the rim of an open mesh -- has nothing to bisect, and takes the
/// plane through the edge and its own offset instead.
fn wedge(
    triangle: &[Vec3d; 3],
    thickness: &std::collections::HashMap<(i64, i64, i64), f64>,
    corners: &std::collections::HashMap<(i64, i64, i64), Vec3d>,
    edges: &std::collections::HashMap<EdgeKey, Vec3d>,
    world_bounds: &Bbox3d,
    material: &str,
) -> Option<Brush> {
    let plane = plane_of(triangle)?;
    // Each corner goes back along its own normal, by its own wall thickness, so a corner
    // shared with the next triangle goes back to the same place for both and the two
    // wedges meet rather than cross.
    let back_of = |corner: Vec3d| {
        let key = corner_key(corner);
        let normal = corners.get(&key).copied().unwrap_or(plane.normal);
        let deep = thickness.get(&key).copied().unwrap_or(1.0);
        corner - normal * deep
    };

    // Wound so each face's normal points out of the solid, which is the convention a
    // `.map` face line is written in.
    let mut faces = vec![
        [triangle[0], triangle[2], triangle[1]],
        [
            back_of(triangle[0]),
            back_of(triangle[1]),
            back_of(triangle[2]),
        ],
    ];
    for at in 0..3 {
        let a = triangle[at];
        let b = triangle[(at + 1) % 3];
        // The plane containing the edge and the surface's own direction there, which is
        // the plane the triangle on the other side of that edge uses too. Wound so its
        // normal points away from the triangle's own third corner: a face names a
        // half-space by its winding, and the wrong way round cuts the wedge to nothing.
        let third = triangle[(at + 2) % 3];
        let along = match edges.get(&edge_key(a, b)) {
            Some(surface) => *surface,
            None => back_of(a) - a,
        };
        // `plane::from_points(p1, p2, p3)` takes its normal as `cross(p3 - p1, p2 - p1)`.
        faces.push(if vec::dot(vec::cross(along, b - a), third - a) > 0.0 {
            [b, a, b + along]
        } else {
            [a, b, a + along]
        });
    }

    let faces: Vec<BrushFace> = faces
        .into_iter()
        .map(|points| {
            BrushFace::from_points(
                points,
                material,
                crate::uv::UvCoordSystem::Paraxial,
                crate::uv::UvAttributes::default(),
            )
        })
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Brush::from_faces(world_bounds, faces).ok()
}

/// An edge, named by its two corners in a fixed order so both triangles on it agree.
type EdgeKey = ((i64, i64, i64), (i64, i64, i64));

fn edge_key(a: Vec3d, b: Vec3d) -> EdgeKey {
    let (ka, kb) = (corner_key(a), corner_key(b));
    if ka <= kb {
        (ka, kb)
    } else {
        (kb, ka)
    }
}

/// The surface normal along each edge: the average of the triangles that share it.
///
/// The plane containing an edge and this direction is what separates the two wedges built
/// on that edge. Only edges with two triangles are in the table; an edge with one is the
/// rim of an open mesh and has nothing to separate.
fn edge_bisectors(triangles: &[[Vec3d; 3]]) -> std::collections::HashMap<EdgeKey, Vec3d> {
    let mut sums: std::collections::HashMap<EdgeKey, (Vec3d, usize)> = Default::default();
    for triangle in triangles {
        let Some(plane) = plane_of(triangle) else {
            continue;
        };
        for at in 0..3 {
            let key = edge_key(triangle[at], triangle[(at + 1) % 3]);
            let entry = sums.entry(key).or_insert((Vec3d::zero(), 0));
            entry.0 += plane.normal;
            entry.1 += 1;
        }
    }
    sums.into_iter()
        .filter(|(_, (_, count))| *count == 2)
        .filter_map(|(key, (sum, _))| {
            let length = vec::length(sum);
            (length > 1e-9).then(|| (key, sum / length))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> Bbox3d {
        Bbox3d::from_scalars(-16384.0, 16384.0)
    }

    /// Two triangles making one unit square in the z = 0 plane.
    fn flat_square() -> Vec<[Vec3d; 3]> {
        vec![
            [
                Vec3d::new(0.0, 0.0, 0.0),
                Vec3d::new(1.0, 0.0, 0.0),
                Vec3d::new(1.0, 1.0, 0.0),
            ],
            [
                Vec3d::new(0.0, 0.0, 0.0),
                Vec3d::new(1.0, 1.0, 0.0),
                Vec3d::new(0.0, 1.0, 0.0),
            ],
        ]
    }

    #[test]
    fn owned_and_borrowed_meshes_match_with_and_without_collapsed_triangles() {
        let source = "v 0 0 0\nv 2 0 0\nv 0 2 0\nv 0.25 0 0\nf 1 2 3\nf 1 4 3\n";
        let a = Vec3d::zero();
        let b = Vec3d::new(2., 0., 0.);
        let c = Vec3d::new(0., 2., 0.);
        let d = Vec3d::new(0.25, 0., 0.);
        let original = [[a, b, c], [a, d, c]];
        let triangles = original;
        for snap in [None, Some(1.)] {
            for y_up in [false, true] {
                let options = Options {
                    size: None,
                    join: false,
                    snap,
                    y_up,
                    ..Options::default()
                };
                let (owned, report) = brushes_from_obj(source, &world(), &options);
                let (borrowed, other) = brushes_from_triangles(&triangles, &world(), &options);
                assert_eq!(triangles, original);
                assert_eq!(report.triangles, 2);
                assert_eq!(report.collapsed, usize::from(snap.is_some()));
                assert_eq!(report.collapsed, other.collapsed);
                assert_eq!(report.dropped, 0);
                assert_eq!(owned.len(), 2 - report.collapsed);
                assert_eq!(owned.len(), borrowed.len());
                for (left, right) in owned.iter().zip(&borrowed) {
                    assert_eq!(left.faces(), right.faces());
                    assert_eq!(left.vertex_positions(), right.vertex_positions());
                }
            }
        }
    }

    #[test]
    fn joining_overlapping_wedges_cannot_fill_the_gap_between_their_tips() {
        let options = Options {
            size: None,
            thickness: 1.,
            y_up: false,
            ..Options::default()
        };
        // Each triangle has area 2. Their convex hull has area 4 but they
        // overlap by 0.5, so the gap above the overlap must remain empty.
        let source = "v 0 0 0\nv 2 0 0\nv 0 2 0\nv 1 0 0\nv 3 0 0\nv 1 2 0\nf 1 2 3\nf 4 5 6\n";
        let (brushes, report) = brushes_from_obj(source, &world(), &options);
        assert_eq!(report.dropped, 0);
        let gap = Vec3d::new(0.75, 1.75, -0.5);
        assert!(!brushes.iter().any(|b| b.contains_point(gap)), "{report:?}");
        assert_eq!(brushes.len(), 2);
    }

    #[test]
    fn overlapping_boxes_may_still_join_if_their_union_is_convex() {
        let cuboid = |x| {
            let bounds = Bbox3d::new(Vec3d::new(x, 0., 0.), Vec3d::new(x + 2., 2., 1.));
            crate::shapes::create_cuboid(&world(), &bounds, "test").unwrap()
        };
        for x in [0., 1., 2.] {
            let result = join_two(&cuboid(0.), &cuboid(x), &world()).unwrap();
            assert!((result.volume() - 2. * (x + 2.)).abs() < 1e-6);
        }
    }

    #[test]
    fn an_open_slab_outline_does_not_make_a_solid() {
        let options = Options {
            layered: true,
            snap: Some(1.),
            size: None,
            y_up: false,
            ..Options::default()
        };
        // An L-shaped pair of walls has no third wall across the diagonal.
        let source = "v 0 0 0\nv 2 0 0\nv 2 2 0\nv 0 0 1\nv 2 0 1\nv 2 2 1\nf 1 2 5 4\nf 2 3 6 5\n";
        let (open, report) = brushes_from_obj(source, &world(), &options);
        assert!(open.is_empty(), "{report:?}");
        let closed = format!("{source}f 3 1 4 6\n");
        let (closed, _) = brushes_from_obj(&closed, &world(), &options);
        assert!((closed.iter().map(Brush::volume).sum::<f64>() - 2.).abs() < 1e-6);
    }

    #[test]
    fn a_triangle_becomes_a_solid_wedge() {
        let options = Options {
            size: None,
            thickness: 2.0,
            // What a wedge is: not what the join does with two of them, and in the
            // triangles' own frame rather than stood up.
            join: false,
            y_up: false,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_triangles(&flat_square(), &world(), &options);

        assert_eq!(report.triangles, 2);
        assert_eq!(brushes.len(), 2, "one wedge each");
        assert_eq!(report.dropped, 0);
        // A wedge of a triangle is a prism: five faces, and two units thick.
        assert_eq!(brushes[0].faces().len(), 5);
        assert!((brushes[0].bounds().size().z() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn the_model_is_scaled_to_the_size_it_was_asked_for() {
        let options = Options {
            size: Some(64.0),
            thickness: 2.0,
            ..Options::default()
        };
        let (brushes, _) = brushes_from_triangles(&flat_square(), &world(), &options);
        let bounds = brushes[0].bounds();
        // The square's longest side was 1; it is 64 now, and centred on the origin.
        assert!((bounds.size().x() - 64.0).abs() < 1e-6, "{bounds:?}");
        assert!(bounds.center().x().abs() < 1e-6, "{bounds:?}");
    }

    #[test]
    fn a_triangle_with_no_area_is_dropped_rather_than_built() {
        let flat = vec![[
            Vec3d::new(0.0, 0.0, 0.0),
            Vec3d::new(1.0, 0.0, 0.0),
            Vec3d::new(2.0, 0.0, 0.0),
        ]];
        let (brushes, report) = brushes_from_triangles(&flat, &world(), &Options::default());
        assert!(brushes.is_empty());
        assert_eq!(report.triangles, 1);
        assert_eq!(report.dropped, 1);
    }

    #[test]
    fn an_obj_is_read_down_to_its_positions_and_faces() {
        // A quad fanned into two triangles, with the texture coordinates and normals an
        // `.obj` carries and a brush has no use for.
        let source = "\
# a note
v 0 0 0
v 1 0 0
v 1 1 0
v 0 1 0
vt 0 0
vn 0 0 1
f 1/1/1 2/1/1 3/1/1 4/1/1
";
        let options = Options {
            size: None,
            thickness: 2.0,
            join: false,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_obj(source, &world(), &options);
        assert_eq!(report.triangles, 2, "the quad fanned into two");
        assert_eq!(brushes.len(), 2);
    }

    #[test]
    fn a_negative_index_counts_back_from_the_end() {
        let source = "v 0 0 0\nv 1 0 0\nv 1 1 0\nf -3 -2 -1\n";
        let options = Options {
            size: None,
            thickness: 2.0,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_obj(source, &world(), &options);
        assert_eq!(report.triangles, 1);
        assert_eq!(brushes.len(), 1);
    }

    #[test]
    fn filling_a_box_with_boxes_covers_it_and_overlaps_nothing() {
        // A closed cube two grid cells on a side: the fill should be the cube, and the
        // greedy sweep should make it one brush rather than eight.
        let cube = |lo: f64, hi: f64| {
            let c = [
                Vec3d::new(lo, lo, lo),
                Vec3d::new(hi, lo, lo),
                Vec3d::new(hi, hi, lo),
                Vec3d::new(lo, hi, lo),
                Vec3d::new(lo, lo, hi),
                Vec3d::new(hi, lo, hi),
                Vec3d::new(hi, hi, hi),
                Vec3d::new(lo, hi, hi),
            ];
            let quad =
                |a: usize, b: usize, d: usize, e: usize| [[c[a], c[b], c[d]], [c[a], c[d], c[e]]];
            let mut out = Vec::new();
            for face in [
                quad(0, 3, 2, 1),
                quad(4, 5, 6, 7),
                quad(0, 1, 5, 4),
                quad(1, 2, 6, 5),
                quad(2, 3, 7, 6),
                quad(3, 0, 4, 7),
            ] {
                out.extend_from_slice(&face);
            }
            out
        };

        let boxes = fill_with_boxes(&cube(0.0, 16.0), 8.0).unwrap();
        assert_eq!(boxes.len(), 1, "eight cells joined into one box: {boxes:?}");
        assert!((boxes[0].size().x() - 16.0).abs() < 1e-9, "{boxes:?}");
        assert!((boxes[0].size().z() - 16.0).abs() < 1e-9, "{boxes:?}");
    }

    #[test]
    fn a_solid_fill_needs_a_grid_to_say_how_big_a_box_is() {
        let options = Options {
            solid: true,
            snap: None,
            ..Options::default()
        };
        let (brushes, _) = brushes_from_triangles(&flat_square(), &world(), &options);
        assert!(brushes.is_empty(), "nothing to build without one");
    }

    #[test]
    fn an_open_surface_fills_nothing() {
        // Two triangles are not a solid, so a ray through them crosses an even number of
        // times everywhere and no cell is inside.
        let options = Options {
            solid: true,
            snap: Some(0.25),
            size: None,
            ..Options::default()
        };
        let (brushes, _) = brushes_from_triangles(&flat_square(), &world(), &options);
        assert!(
            brushes.is_empty(),
            "{} brushes from a flat sheet",
            brushes.len()
        );
    }

    /// A closed cube of triangles, wound so the normals face out.
    fn closed_cube(lo: f64, hi: f64) -> Vec<[Vec3d; 3]> {
        let c = [
            Vec3d::new(lo, lo, lo),
            Vec3d::new(hi, lo, lo),
            Vec3d::new(hi, hi, lo),
            Vec3d::new(lo, hi, lo),
            Vec3d::new(lo, lo, hi),
            Vec3d::new(hi, lo, hi),
            Vec3d::new(hi, hi, hi),
            Vec3d::new(lo, hi, hi),
        ];
        let quad =
            |a: usize, b: usize, d: usize, e: usize| [[c[a], c[b], c[d]], [c[a], c[d], c[e]]];
        let mut out = Vec::new();
        for face in [
            quad(0, 3, 2, 1),
            quad(4, 5, 6, 7),
            quad(0, 1, 5, 4),
            quad(1, 2, 6, 5),
            quad(2, 3, 7, 6),
            quad(3, 0, 4, 7),
        ] {
            out.extend_from_slice(&face);
        }
        out
    }

    #[test]
    fn the_shell_is_on_the_inside_of_the_model() {
        // The whole construction depends on knowing which way is in. A shell built
        // outwards looks the same from a distance and is wrong about everything else:
        // the model grows, the wall thickness cannot be clamped against the far side,
        // and every measurement of overlap is measuring the wrong thing.
        let options = Options {
            size: None,
            thickness: 4.0,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_triangles(&closed_cube(0.0, 64.0), &world(), &options);
        assert!(report.brushes > 0, "{report:?}");

        let whole = brushes
            .iter()
            .fold(brushes[0].bounds(), |all, b| all.merged(&b.bounds()));
        // Every brush is within the cube, give or take the rounding of a corner.
        assert!(whole.min.x() > -0.01, "it grew outwards: {whole:?}");
        assert!(whole.max.x() < 64.01, "it grew outwards: {whole:?}");
    }

    #[test]
    fn a_wall_is_never_thicker_than_the_model_has_room_for() {
        // A cube 8 across, asked for a wall of 10: the two sides would pass through each
        // other. Each corner asks how far it is to the far side and takes less than half.
        let options = Options {
            size: None,
            thickness: 10.0,
            ..Options::default()
        };
        let (brushes, _) = brushes_from_triangles(&closed_cube(0.0, 8.0), &world(), &options);
        let whole = brushes
            .iter()
            .fold(brushes[0].bounds(), |all, b| all.merged(&b.bounds()));
        assert!(whole.min.x() > -0.01 && whole.max.x() < 8.01, "{whole:?}");
        // A wedge of a whole face of the cube is as wide as the face, so two of its three
        // extents are the face's own. What the clamp governs is the third: how deep the
        // wall goes, which must leave room for the wall coming the other way.
        for brush in &brushes {
            let size = brush.bounds().size();
            let deepest = size.x().min(size.y()).min(size.z());
            // Half the cube: as far as a wall may go before it is where the wall from
            // the other side would be.
            assert!(
                deepest <= 4.0 + 1e-6,
                "a wall past the middle: {:?}",
                brush.bounds()
            );
        }
    }

    /// Two triangles sharing an edge, folded at an angle: the smallest case of the thing
    /// the whole construction promises.
    fn folded_pair(fold: f64) -> Vec<[Vec3d; 3]> {
        let a = Vec3d::new(0.0, -32.0, 0.0);
        let b = Vec3d::new(0.0, 32.0, 0.0);
        let left = Vec3d::new(-32.0, 0.0, 0.0);
        let right = Vec3d::new(32.0 * fold.cos(), 0.0, 32.0 * fold.sin());
        vec![[a, left, b], [a, b, right]]
    }

    #[test]
    fn two_triangles_sharing_an_edge_share_a_face_and_do_not_overlap() {
        for fold in [0.2, 0.6, 1.0, 1.6] {
            let options = Options {
                size: None,
                thickness: 4.0,
                ..Options::default()
            };
            let (brushes, _) = brushes_from_triangles(&folded_pair(fold), &world(), &options);
            assert_eq!(brushes.len(), 2, "fold {fold}");

            // Sharing a face: each has a face whose plane is the other's, the other way
            // round. That is what "the brushes join" means -- the two are back to back
            // along one plane rather than merely near each other.
            let shared = brushes[0].faces().iter().any(|a| {
                brushes[1].faces().iter().any(|b| {
                    let opposite = geometry_math::vec::dot(a.plane.normal, b.plane.normal) < -0.999;
                    opposite && (a.plane.distance + b.plane.distance).abs() < 1e-6
                })
            });
            assert!(shared, "fold {fold}: the two do not share a face");

            // And not overlapping: every corner of one is on or outside that plane.
            let corners: Vec<Vec3d> = brushes[1]
                .geometry()
                .vertices()
                .iter()
                .map(|v| v.position)
                .collect();
            let apart = brushes[0].faces().iter().any(|face| {
                corners
                    .iter()
                    .all(|corner| face.plane.point_distance(*corner) > -1e-6)
            });
            assert!(apart, "fold {fold}: the two share space");
        }
    }

    #[test]
    fn two_wedges_of_one_flat_face_become_one_brush() {
        // Two triangles of a square: their wedges are two halves of one slab, and the
        // hull of the two is that slab and nothing else.
        let options = Options {
            size: None,
            thickness: 2.0,
            join: true,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_triangles(&flat_square(), &world(), &options);
        assert_eq!(brushes.len(), 1, "the square is one brush");
        assert_eq!(report.joined, 1);
    }

    #[test]
    fn wedges_that_fold_are_left_alone() {
        // Folded, the two make an L. Its hull is the corner filled in, which is space
        // neither brush had, so the join is refused.
        let options = Options {
            size: None,
            thickness: 2.0,
            join: true,
            ..Options::default()
        };
        let (brushes, report) = brushes_from_triangles(&folded_pair(0.9), &world(), &options);
        assert_eq!(brushes.len(), 2, "still two");
        assert_eq!(report.joined, 0);
    }

    #[test]
    fn the_faces_inside_the_model_are_named_apart_from_the_surface() {
        let options = Options {
            size: None,
            thickness: 2.0,
            material: "rock".to_string(),
            inside_material: "skip".to_string(),
            ..Options::default()
        };
        let (brushes, _) = brushes_from_triangles(&folded_pair(0.9), &world(), &options);
        for brush in &brushes {
            let outside = brush
                .faces()
                .iter()
                .filter(|face| face.material_name.as_str() == "rock")
                .count();
            assert_eq!(outside, 1, "one face of each is the model's own surface");
            assert!(
                brush
                    .faces()
                    .iter()
                    .any(|f| f.material_name.as_str() == "skip"),
                "the rest are inside it"
            );
        }
    }

    /// A wavy, closed blob: rings of quads round the Z axis, each split in two.
    fn blob(around: usize, up: usize) -> Vec<[Vec3d; 3]> {
        let point = |i: usize, j: usize| {
            let turn = std::f64::consts::TAU * (i % around) as f64 / around as f64;
            let rise = std::f64::consts::PI * j as f64 / up as f64;
            let radius = 40.0 * rise.sin() * (1.0 + 0.3 * (3.0 * turn).sin());
            Vec3d::new(radius * turn.cos(), radius * turn.sin(), -40.0 * rise.cos())
        };
        let mut triangles = Vec::new();
        for j in 0..up {
            for i in 0..around {
                let (a, b) = (point(i, j), point(i + 1, j));
                let (c, d) = (point(i + 1, j + 1), point(i, j + 1));
                triangles.push([a, b, c]);
                triangles.push([a, c, d]);
            }
        }
        triangles
    }

    #[test]
    fn the_tree_finds_the_same_hit_as_a_scan() {
        for triangles in [Vec::new(), flat_square(), blob(5, 3), blob(24, 16)] {
            let tree = TriangleTree::new(&triangles);
            let mut hits = 0;
            for i in 0..400 {
                let turn = f64::from(i);
                let from = Vec3d::new(turn.sin() * 45.0, turn.cos() * 30.0, turn % 37.0 - 18.0);
                for direction in [
                    vec::normalize(-from),
                    Vec3d::new(1.0, 0.0, 0.0),
                    Vec3d::new(0.0, 0.0, -1.0),
                ] {
                    let hit = tree.nearest_hit(from, direction);
                    assert_eq!(hit, nearest_hit(&triangles, from, direction));
                    hits += usize::from(hit.is_some());
                }
            }
            assert!(triangles.len() < 100 || hits > 400);
        }
    }

    #[test]
    fn a_solid_fill_tests_every_triangle_a_row_can_hit() {
        let triangles = blob(24, 16);
        let grid = 5.0;
        let boxes = fill_with_boxes(&triangles, grid).unwrap();
        let filled = |point: Vec3d| {
            boxes
                .iter()
                .any(|b| (0..3).all(|axis| b.min[axis] < point[axis] && point[axis] < b.max[axis]))
        };
        let mut inside = 0;
        for z in -10..10 {
            for y in -12..12 {
                let middle = |cell: i32| (f64::from(cell) + 0.5) * grid;
                let crossings = crossings_along_x(triangles.iter(), middle(y), middle(z));
                for x in -12..12 {
                    let ahead = crossings.iter().filter(|c| **c > middle(x)).count();
                    let point = Vec3d::new(middle(x), middle(y), middle(z));
                    assert_eq!(filled(point), ahead % 2 == 1, "{point:?}");
                    inside += ahead % 2;
                }
            }
        }
        assert!(inside > 500);
    }

    #[test]
    fn joining_through_the_index_gives_the_same_brushes_as_trying_all_pairs() {
        // The plain form: every pair, against every brush, until a pass joins nothing.
        fn all_pairs(mut brushes: Vec<Brush>, world: &Bbox3d) -> Vec<Brush> {
            loop {
                let before = brushes.len();
                let mut at = 0;
                while at < brushes.len() {
                    let found = (at + 1..brushes.len()).find_map(|with| {
                        let one = join_two(&brushes[at], &brushes[with], world)?;
                        let clear = brushes.iter().enumerate().all(|(other, brush)| {
                            other == at || other == with || !solids_meet(&one, brush)
                        });
                        clear.then_some((with, one))
                    });
                    match found {
                        Some((with, one)) => {
                            brushes[at] = one;
                            brushes.remove(with);
                        }
                        None => at += 1,
                    }
                }
                if brushes.len() == before {
                    return brushes;
                }
            }
        }
        let mut brushes = Vec::new();
        for i in 0..60 {
            // Steps of three heights, with a few bricks far larger than the rest.
            let (x, y) = (f64::from(i % 10) * 8.0, f64::from(i / 10) * 8.0);
            let height = if i % 7 < 4 { 8.0 } else { 16.0 };
            let bounds = Bbox3d::new(Vec3d::new(x, y, 0.0), Vec3d::new(x + 8.0, y + 8.0, height));
            brushes.push(crate::shapes::create_cuboid(&world(), &bounds, "stone").unwrap());
        }
        for x in [-400.0, 80.0] {
            let bounds = Bbox3d::new(Vec3d::new(x, 0.0, 0.0), Vec3d::new(x + 400.0, 48.0, 8.0));
            brushes.push(crate::shapes::create_cuboid(&world(), &bounds, "stone").unwrap());
        }
        let expected = all_pairs(brushes.clone(), &world());
        assert!(
            expected.len() > 5 && expected.len() < 55,
            "{}",
            expected.len()
        );
        let joined = join_convex(brushes, &world());
        assert_eq!(joined.len(), expected.len());
        for (a, b) in joined.iter().zip(&expected) {
            assert_eq!(a.vertex_positions(), b.vertex_positions());
            assert_eq!(a.faces(), b.faces());
        }
    }

    #[test]
    fn chaining_joins_the_segments_of_every_ring() {
        let corner = |ring: usize, i: usize, count: usize| {
            let turn = std::f64::consts::TAU * (i % count) as f64 / count as f64;
            geometry_math::vec::Vec2d::new(ring as f64 * 10.0 + 4.0 * turn.cos(), 4.0 * turn.sin())
        };
        let mut segments = Vec::new();
        for i in 0..90 {
            for (ring, count) in [(0, 90), (1, 45), (2, 30)] {
                // A step prime to every count visits the edges out of order, half of them
                // turned round, and ends differ by less than the tolerance.
                let i = i * 7;
                if i / 7 < count {
                    let wobble = geometry_math::vec::Vec2d::fill(4e-7);
                    let (a, b) = (corner(ring, i, count), corner(ring, i + 1, count) + wobble);
                    segments.push(if i % 2 == 0 { (a, b) } else { (b, a) });
                }
            }
        }
        let mut sizes: Vec<usize> = chain(segments).iter().map(Vec::len).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [30, 45, 90]);

        // So far out that the cell numbers saturate.
        let far = [(1e14, 1e14), (2e14, 1e14), (1e14, 2e14)]
            .map(|(x, y)| geometry_math::vec::Vec2d::new(x, y));
        let rings = chain((0..3).map(|i| (far[i], far[(i + 1) % 3])).collect());
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].len(), 3);
    }

    #[test]
    fn a_corner_that_is_not_a_number_drops_only_its_own_triangle() {
        let source = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv nan 0 0\nv 0 inf 0\n\
                      f 1 2 3\nf 1 2 4\nf 1 5 3\nf -9223372036854775808 1 2\n";
        for (solid, layered) in [(false, false), (true, false), (false, true)] {
            let options = Options {
                solid,
                layered,
                snap: (solid || layered).then_some(8.0),
                ..Options::default()
            };
            let (brushes, report) = brushes_from_obj(source, &world(), &options);
            assert_eq!((report.triangles, report.dropped), (3, 2));
            assert_eq!(brushes.len(), usize::from(!solid && !layered));
        }
    }

    #[test]
    fn a_grid_too_fine_for_the_model_is_named_as_the_problem() {
        for (solid, layered) in [(true, false), (false, true)] {
            for snap in [1e-3, 1e-300] {
                let options = Options {
                    solid,
                    layered,
                    snap: Some(snap),
                    ..Options::default()
                };
                let (brushes, report) =
                    brushes_from_triangles(&closed_cube(0.0, 1.0), &world(), &options);
                assert!(brushes.is_empty());
                assert_eq!(report.problem, Some(GRID_TOO_FINE));
            }
        }
    }
}
