//! Tests for cutting brushes against each other.

use geometry_math::bbox::Bbox3d;
use geometry_math::plane::Plane3d;
use geometry_math::vec::Vec3d;
use map_model::brush::{Brush, ClipOutcome};
use map_model::csg;
use map_model::shapes;

fn world_bounds() -> Bbox3d {
    Bbox3d::from_scalars(-16384.0, 16384.0)
}

fn boxed(min: Vec3d, max: Vec3d) -> Brush {
    shapes::create_cuboid(&world_bounds(), &Bbox3d::new(min, max), "stone").expect("a box")
}

/// The total volume of a set of brushes, by summing their bounding boxes.
///
/// Only meaningful for axis-aligned pieces that do not overlap, which is what the
/// subtractions below produce.
fn total_volume(brushes: &[Brush]) -> f64 {
    brushes.iter().map(|b| b.bounds().volume()).sum()
}

/* ========== clipping one brush ========== */

#[test]
fn clipping_a_box_in_half_keeps_the_half_behind_the_plane() {
    let cube = boxed(
        Vec3d::new(-32.0, -32.0, -32.0),
        Vec3d::new(32.0, 32.0, 32.0),
    );
    let plane = Plane3d::from_anchor_and_normal(Vec3d::zero(), Vec3d::new(0.0, 0.0, 1.0));

    let ClipOutcome::Clipped(half) = cube.clip(&plane) else {
        panic!("the plane cuts the cube");
    };
    half.geometry().check_invariant().expect("a valid mesh");
    geometry_math::assert_approx_eq!(half.bounds().max.z(), 0.0, 1e-6);
    geometry_math::assert_approx_eq!(half.bounds().min.z(), -32.0, 1e-6);
}

#[test]
fn a_plane_that_misses_leaves_the_brush_unchanged() {
    let cube = boxed(
        Vec3d::new(-32.0, -32.0, -32.0),
        Vec3d::new(32.0, 32.0, 32.0),
    );

    let above =
        Plane3d::from_anchor_and_normal(Vec3d::new(0.0, 0.0, 100.0), Vec3d::new(0.0, 0.0, 1.0));
    assert!(matches!(cube.clip(&above), ClipOutcome::Unchanged));

    let below =
        Plane3d::from_anchor_and_normal(Vec3d::new(0.0, 0.0, -100.0), Vec3d::new(0.0, 0.0, 1.0));
    assert!(matches!(cube.clip(&below), ClipOutcome::Empty));
}

#[test]
fn a_clipped_brush_keeps_its_materials() {
    let cube = boxed(
        Vec3d::new(-32.0, -32.0, -32.0),
        Vec3d::new(32.0, 32.0, 32.0),
    );
    let plane = Plane3d::from_anchor_and_normal(Vec3d::zero(), Vec3d::new(0.0, 0.0, 1.0));

    let ClipOutcome::Clipped(half) = cube.clip(&plane) else {
        panic!("the plane cuts the cube");
    };
    for (face, _) in half.geometry_faces() {
        assert_eq!(face.material_name, "stone");
    }
}

/* ========== subtraction ========== */

#[test]
fn subtracting_a_brush_that_is_nowhere_near_changes_nothing() {
    let target = boxed(Vec3d::zero(), Vec3d::new(64.0, 64.0, 64.0));
    let far_away = boxed(
        Vec3d::new(1000.0, 1000.0, 1000.0),
        Vec3d::new(1064.0, 1064.0, 1064.0),
    );

    let pieces = csg::subtract(&target, &far_away);
    assert_eq!(pieces.len(), 1);
    geometry_math::assert_approx_eq!(pieces[0].bounds().min, target.bounds().min, 1e-6);
}

#[test]
fn subtracting_a_brush_that_swallows_the_target_leaves_nothing() {
    let target = boxed(Vec3d::new(-8.0, -8.0, -8.0), Vec3d::new(8.0, 8.0, 8.0));
    let swallower = boxed(
        Vec3d::new(-64.0, -64.0, -64.0),
        Vec3d::new(64.0, 64.0, 64.0),
    );

    assert!(csg::subtract(&target, &swallower).is_empty());
}

#[test]
fn cutting_a_notch_out_of_a_slab() {
    // A wall with a doorway cut out of one edge: the classic use.
    let wall = boxed(Vec3d::new(-64.0, -8.0, 0.0), Vec3d::new(64.0, 8.0, 64.0));
    let doorway = boxed(Vec3d::new(-16.0, -16.0, 0.0), Vec3d::new(16.0, 16.0, 40.0));

    let pieces = csg::subtract(&wall, &doorway);
    assert!(!pieces.is_empty());
    for piece in &pieces {
        piece.geometry().check_invariant().expect("a valid mesh");
    }

    // The pieces together fill the wall, less the doorway.
    let expected = wall.bounds().volume() - 32.0 * 16.0 * 40.0;
    let actual = total_volume(&pieces);
    assert!(
        (actual - expected).abs() < 1.0,
        "the pieces should account for {expected}, not {actual}"
    );
}

#[test]
fn a_hole_through_the_middle_leaves_pieces_all_around_it() {
    let slab = boxed(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 16.0));
    let hole = boxed(Vec3d::new(-16.0, -16.0, -8.0), Vec3d::new(16.0, 16.0, 24.0));

    let pieces = csg::subtract(&slab, &hole);
    // Four pieces around the hole, since the hole goes right through.
    assert_eq!(
        pieces.len(),
        4,
        "{:?}",
        pieces.iter().map(|p| p.bounds()).collect::<Vec<_>>()
    );

    let expected = slab.bounds().volume() - 32.0 * 32.0 * 16.0;
    assert!((total_volume(&pieces) - expected).abs() < 1.0);
}

#[test]
fn the_pieces_of_a_subtraction_do_not_overlap() {
    let slab = boxed(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 16.0));
    let hole = boxed(Vec3d::new(-16.0, -16.0, -8.0), Vec3d::new(16.0, 16.0, 24.0));
    let pieces = csg::subtract(&slab, &hole);

    for (i, a) in pieces.iter().enumerate() {
        for b in &pieces[i + 1..] {
            assert!(
                csg::intersect(a, b).is_none(),
                "two pieces share volume: {:?} and {:?}",
                a.bounds(),
                b.bounds()
            );
        }
    }
}

#[test]
fn nothing_of_the_tool_survives_in_the_pieces() {
    let slab = boxed(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 16.0));
    let hole = boxed(Vec3d::new(-16.0, -16.0, -8.0), Vec3d::new(16.0, 16.0, 24.0));
    let pieces = csg::subtract(&slab, &hole);

    // The middle of the hole is in none of them.
    let inside_hole = Vec3d::new(0.0, 0.0, 8.0);
    for piece in &pieces {
        assert!(!piece.contains_point(inside_hole), "{:?}", piece.bounds());
    }
    // But a point in the slab outside the hole is in one of them.
    let outside_hole = Vec3d::new(48.0, 0.0, 8.0);
    assert!(pieces.iter().any(|p| p.contains_point(outside_hole)));
}

#[test]
fn subtracting_several_tools_in_turn() {
    let slab = boxed(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 16.0));
    let holes = [
        boxed(
            Vec3d::new(-48.0, -16.0, -8.0),
            Vec3d::new(-16.0, 16.0, 24.0),
        ),
        boxed(Vec3d::new(16.0, -16.0, -8.0), Vec3d::new(48.0, 16.0, 24.0)),
    ];

    let pieces = csg::subtract_all(&slab, &holes);
    for piece in &pieces {
        piece.geometry().check_invariant().expect("a valid mesh");
        for hole in &holes {
            assert!(csg::intersect(piece, hole).is_none());
        }
    }

    let expected = slab.bounds().volume() - 2.0 * (32.0 * 32.0 * 16.0);
    assert!((total_volume(&pieces) - expected).abs() < 1.0);
}

/* ========== intersection ========== */

#[test]
fn the_intersection_of_two_overlapping_boxes_is_their_overlap() {
    let a = boxed(Vec3d::zero(), Vec3d::new(64.0, 64.0, 64.0));
    let b = boxed(Vec3d::new(32.0, 32.0, 32.0), Vec3d::new(96.0, 96.0, 96.0));

    let overlap = csg::intersect(&a, &b).expect("they overlap");
    overlap.geometry().check_invariant().expect("a valid mesh");

    geometry_math::assert_approx_eq!(overlap.bounds().min, Vec3d::new(32.0, 32.0, 32.0), 1e-6);
    geometry_math::assert_approx_eq!(overlap.bounds().max, Vec3d::new(64.0, 64.0, 64.0), 1e-6);
}

#[test]
fn boxes_that_do_not_overlap_have_no_intersection() {
    let a = boxed(Vec3d::zero(), Vec3d::new(32.0, 32.0, 32.0));
    let b = boxed(Vec3d::new(64.0, 64.0, 64.0), Vec3d::new(96.0, 96.0, 96.0));
    assert!(csg::intersect(&a, &b).is_none());
}

#[test]
fn a_brush_intersected_with_itself_is_itself() {
    let a = boxed(Vec3d::zero(), Vec3d::new(64.0, 64.0, 64.0));
    let same = csg::intersect(&a, &a).expect("a brush overlaps itself");

    geometry_math::assert_approx_eq!(same.bounds().min, a.bounds().min, 1e-6);
    geometry_math::assert_approx_eq!(same.bounds().max, a.bounds().max, 1e-6);
}

#[test]
fn intersecting_works_on_shapes_that_are_not_boxes() {
    use geometry_math::util::Axis;

    let cylinder = shapes::create_cylinder(
        &world_bounds(),
        &Bbox3d::new(Vec3d::new(-32.0, -32.0, 0.0), Vec3d::new(32.0, 32.0, 64.0)),
        shapes::CircleShape::EdgeAligned { num_sides: 12 },
        Axis::Z,
        "stone",
    )
    .expect("a cylinder");
    let slab = boxed(Vec3d::new(-64.0, -64.0, 16.0), Vec3d::new(64.0, 64.0, 32.0));

    let disc = csg::intersect(&cylinder, &slab).expect("they overlap");
    disc.geometry().check_invariant().expect("a valid mesh");
    // A slice of the cylinder: as tall as the slab, as wide as the cylinder.
    geometry_math::assert_approx_eq!(disc.bounds().min.z(), 16.0, 1e-6);
    geometry_math::assert_approx_eq!(disc.bounds().max.z(), 32.0, 1e-6);
}

#[test]
fn intersects_agrees_with_intersect() {
    let a = boxed(Vec3d::zero(), Vec3d::new(64.0, 64.0, 64.0));
    let overlapping = boxed(Vec3d::new(32.0, 32.0, 32.0), Vec3d::new(96.0, 96.0, 96.0));
    let apart = boxed(Vec3d::new(200.0, 0.0, 0.0), Vec3d::new(264.0, 64.0, 64.0));

    assert!(a.intersects(&overlapping));
    assert!(!a.intersects(&apart));

    // Touching in a face, an edge and a corner shares no volume. A box turned by 45
    // degrees overlaps the bounds of `a` without reaching it.
    let touching = |at: Vec3d| boxed(at, at + Vec3d::fill(64.0));
    let turned = turned_box(Vec3d::new(100.0, 100.0, 32.0), 32.0, [0.0, 0.0, 1.0]);
    assert!(turned.bounds().intersects(&a.bounds()));
    for (other, expected) in [
        (&overlapping, true),
        (&apart, false),
        (&touching(Vec3d::new(64.0, 0.0, 0.0)), false),
        (&touching(Vec3d::new(64.0, 64.0, 0.0)), false),
        (&touching(Vec3d::fill(64.0)), false),
        (&touching(Vec3d::new(63.0, 63.0, 63.0)), true),
        (&turned, false),
    ] {
        for (one, two) in [(&a, other), (other, &a)] {
            assert_eq!(one.intersects(two), expected);
            assert_eq!(csg::intersect(one, two).is_some(), expected);
        }
    }
}

/// A cube of side `2 * half` about `center`, turned by 45 degrees about an axis.
fn turned_box(center: Vec3d, half: f64, axis: [f64; 3]) -> Brush {
    let axis = geometry_math::vec::normalize(Vec3d::new(axis[0], axis[1], axis[2]));
    let (sin, cos) = std::f64::consts::FRAC_PI_4.sin_cos();
    let turn = |p: Vec3d| {
        p * cos
            + geometry_math::vec::cross(axis, p) * sin
            + axis * geometry_math::vec::dot(axis, p) * (1.0 - cos)
    };
    let corner = |i: usize, bit: usize| if i >> bit & 1 == 0 { -half } else { half };
    let points: Vec<Vec3d> = (0..8)
        .map(|i| center + turn(Vec3d::new(corner(i, 0), corner(i, 1), corner(i, 2))))
        .collect();
    let geometry = map_model::polyhedron::Polyhedron::from_points(&points, 0.001).unwrap();
    Brush::from_polyhedron(geometry, "stone")
}

/// Checks that the pieces and the intersection make up the target and share nothing.
fn assert_exact_cut(target: &Brush, tool: &Brush, tolerance: f64) {
    let pieces = csg::subtract(target, tool);
    let removed = csg::intersect(target, tool).map_or(0.0, |common| common.volume());
    let kept: f64 = pieces.iter().map(Brush::volume).sum();
    assert!(
        (kept + removed - target.volume()).abs() < tolerance,
        "{kept} kept and {removed} removed of {}",
        target.volume()
    );
    let deepest = |brush: &Brush, point: Vec3d| {
        brush
            .faces()
            .iter()
            .map(|face| face.plane.point_distance(point))
            .fold(f64::NEG_INFINITY, f64::max)
    };
    let bounds = target.bounds();
    let steps = 9;
    let mut samples = [0; 2];
    for i in 0..steps * steps * steps {
        let at = |i: usize| (i as f64 + 0.5) / steps as f64;
        let share = [at(i % steps), at(i / steps % steps), at(i / steps / steps)];
        let size = bounds.size();
        let mut point = bounds.min;
        for axis in 0..3 {
            point[axis] += size[axis] * share[axis];
        }
        let distance = deepest(tool, point);
        // A point next to a surface may be on either side of it.
        if distance.abs() < 0.05 || pieces.iter().any(|p| deepest(p, point).abs() < 0.05) {
            continue;
        }
        let holders = pieces.iter().filter(|p| p.contains_point(point)).count();
        assert_eq!(holders, usize::from(distance > 0.0), "{point:?}");
        samples[holders] += 1;
    }
    assert!(samples[0] > 0 && samples[1] > 0, "{samples:?}");
    for piece in &pieces {
        piece.geometry().check_invariant().expect("a valid mesh");
    }
}

#[test]
fn slanted_tools_take_exactly_their_own_volume() {
    let slab = boxed(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 16.0));
    for num_sides in [5, 12, 24] {
        let cylinder = shapes::create_cylinder(
            &world_bounds(),
            &Bbox3d::new(Vec3d::new(-30.0, -40.0, -8.0), Vec3d::new(35.0, 32.0, 24.0)),
            shapes::CircleShape::EdgeAligned { num_sides },
            geometry_math::util::Axis::Z,
            "stone",
        )
        .expect("a cylinder");
        assert_exact_cut(&slab, &cylinder, 1e-3);
    }
    for axis in [[0.0, 0.0, 1.0], [1.0, 1.0, 0.0], [1.0, 2.0, 3.0]] {
        for center in [Vec3d::new(0.0, 0.0, 8.0), Vec3d::new(50.0, 20.0, 12.0)] {
            assert_exact_cut(&slab, &turned_box(center, 24.0, axis), 1e-3);
        }
    }
}

#[test]
fn a_tool_face_just_past_an_edge_loses_no_piece() {
    // The tilted face of the tool leaves the edge at the origin of the target between the
    // clipper's two tolerances behind it.
    let target = boxed(Vec3d::zero(), Vec3d::new(64.0, 64.0, 64.0));
    for past in [0.0, 0.00005, 0.0002, 0.0005, 0.0009, 0.0015, 0.01] {
        for slope in [0.01, 0.2, 1.0, 5.0, 100.0] {
            let normal = geometry_math::vec::normalize(Vec3d::new(1.0, 0.0, -slope));
            for normal in [normal, -normal] {
                let plane = Plane3d::from_anchor_and_normal(normal * past, normal);
                let around = boxed(Vec3d::fill(-32.0), Vec3d::fill(96.0));
                let tool = around
                    .clip(&plane)
                    .clipped()
                    .expect("the plane cuts the tool");
                let pieces = csg::subtract(&target, &tool);
                let kept: f64 = pieces.iter().map(Brush::volume).sum();
                let removed = csg::intersect(&target, &tool).map_or(0.0, |b| b.volume());
                let surface = target.geometry().surface_area();
                assert!(
                    (kept + removed - target.volume()).abs() < surface * 0.002,
                    "{past} past at slope {slope}: {kept} kept and {removed} removed"
                );
            }
        }
    }
}

#[test]
fn multiple_cuts_keep_piece_order_across_disjoint_tools() {
    let slab = |x| boxed(Vec3d::new(x, -1., -1.), Vec3d::new(x + 2., 11., 11.));
    let target = boxed(Vec3d::zero(), Vec3d::new(10., 10., 10.));
    let tools = [slab(-5.), slab(2.), slab(15.), slab(6.)];
    let actual = csg::subtract_all(&target, &tools);
    let expected = tools.iter().fold(vec![target], |pieces, tool| {
        pieces
            .iter()
            .flat_map(|p| csg::subtract(p, tool))
            .collect::<Vec<_>>()
    });
    assert_eq!(actual.len(), 3);
    geometry_math::assert_approx_eq!(total_volume(&actual), 600.0, 1e-8);
    for (a, b) in actual.iter().zip(&expected) {
        assert_eq!(a.bounds(), b.bounds());
        assert_eq!(a.faces(), b.faces());
    }
}

#[test]
fn clipping_before_material_load_preserves_pending_uv_on_retained_planes() {
    use geometry_math::vec::Vec2f;

    let cube = boxed(Vec3d::new(-32., -32., -32.), Vec3d::new(32., 32., 32.));
    let mut faces = cube.faces().to_vec();
    for (i, face) in faces.iter_mut().enumerate() {
        face.primitive_uv = Some(Box::new([
            [0.01, 0.002, 0.25 + i as f64],
            [-0.003, 0.02, -0.5],
        ]));
    }
    let brush = Brush::from_faces(&world_bounds(), faces).unwrap();
    let plane = Plane3d::from_anchor_and_normal(Vec3d::zero(), Vec3d::new(1., 0., 0.));
    let clipped = brush.clip(&plane).clipped().unwrap();
    let resolve = |b: &Brush| {
        b.resolved_primitive_uv(|_| Some(Vec2f::new(128., 64.)))
            .unwrap()
    };
    let early = resolve(&brush).clip(&plane).clipped().unwrap();
    let mut retained = 0;
    for face in clipped.faces() {
        if geometry_math::plane::is_equal(&face.plane, &plane, 1e-8) {
            assert!(face.primitive_uv.is_none());
        } else {
            let source = brush
                .faces()
                .iter()
                .find(|f| geometry_math::plane::is_equal(&f.plane, &face.plane, 1e-8))
                .unwrap();
            assert!(source.primitive_uv.is_some());
            assert_eq!(face.primitive_uv, source.primitive_uv);
            retained += 1;
        }
    }
    assert_eq!(retained, 5);
    let late = resolve(&clipped);
    assert!(!late.has_pending_primitive_uv());
    for (i, face) in late
        .faces()
        .iter()
        .enumerate()
        .filter(|(_, f)| !geometry_math::plane::is_equal(&f.plane, &plane, 1e-8))
    {
        let expected = early
            .faces()
            .iter()
            .find(|f| geometry_math::plane::is_equal(&f.plane, &face.plane, 1e-8))
            .unwrap();
        for corner in late.face_polygon(i).unwrap() {
            geometry_math::assert_approx_eq!(
                face.uv_coords(corner),
                expected.uv_coords(corner),
                1e-5
            );
        }
    }
}

#[test]
fn cuts_beside_edges_and_corners_resolve() {
    let target = turned_box(Vec3d::zero(), 32.0, [1.0, 2.0, 3.0]);
    let corners = target.vertex_positions();
    let mut state = 1_u64;
    let mut random = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as f64 / (1_u64 << 31) as f64
    };
    let mut cut = 0;
    let mut unresolved = 0;
    for _ in 0..4000 {
        // A plane through a corner, or almost along the edge or the face at it, missing it
        // by up to a few thousandths of a unit.
        let a = corners[(random() * 8.0) as usize];
        let b = corners[(random() * 8.0) as usize];
        let mut normal = Vec3d::new(random() - 0.5, random() - 0.5, random() - 0.5);
        if a != b && random() < 0.8 {
            let along = geometry_math::vec::normalize(b - a);
            normal -= along * geometry_math::vec::dot(along, normal);
        }
        let normal = geometry_math::vec::normalize(normal);
        let anchor = a + normal * ((random() - 0.5) * 0.004);
        let plane = Plane3d::from_anchor_and_normal(anchor, normal);
        let back = Plane3d::from_anchor_and_normal(anchor, -normal);
        let (Ok(front), Ok(behind)) = (target.try_clip(&back), target.try_clip(&plane)) else {
            unresolved += 1;
            continue;
        };
        if let (ClipOutcome::Clipped(front), ClipOutcome::Clipped(behind)) = (front, behind) {
            cut += 1;
            let sum = front.volume() + behind.volume();
            assert!((sum - target.volume()).abs() < 30.0, "{sum} at {plane:?}");
        }
    }
    assert!(cut > 1000, "{cut} cut");
    assert_eq!(unresolved, 0, "beside {cut} cut");
}
