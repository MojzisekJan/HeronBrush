//! Non-destructive preview of continuously moving brush entities.
use geometry_math::{
    bbox::Bbox3d,
    vec::{cross, dot, normalize, Vec3d},
};
use map_model::node::{EntityNode, Node, NodeId, NodeKind, World};
use render::Triangle;
use rustc_hash::FxHashMap as HashMap;
use std::ops::Range;

#[derive(Clone, Debug)]
pub enum Motion {
    Playback {
        pivot: Vec3d,
        authored: std::sync::Arc<crate::keyframe_animation::Track>,
        track: std::sync::Arc<crate::keyframe_animation::Track>,
        offset: f64,
        epoch: f64,
        playing: bool,
        posed: bool,
    },
    Keyframes {
        autoplay: bool,
        pivot: Vec3d,
        track: std::sync::Arc<crate::keyframe_animation::Track>,
    },
    Rotate {
        pivot: Vec3d,
        axis: Vec3d,
        speed: f64,
    },
    Shuttle {
        direction: Vec3d,
        travel: f64,
        speed: f64,
        wait: f64,
    },
}
impl Motion {
    /// How long one cycle of the motion takes in seconds, or `None` when it does not play
    /// on its own.
    pub fn cycle(&self) -> Option<f64> {
        let length = |track: &crate::keyframe_animation::Track| {
            let duration = track.keys.last()?.time;
            Some(if track.mode == "pingpong" {
                duration * 2.0
            } else {
                duration
            })
        };
        let seconds = match self {
            Self::Playback {
                track,
                playing: true,
                posed: true,
                ..
            } => length(track)?,
            Self::Keyframes {
                autoplay: true,
                track,
                ..
            } => length(track)?,
            Self::Rotate { speed, .. } => 360.0 / speed.abs(),
            Self::Shuttle {
                travel,
                speed,
                wait,
                ..
            } if *speed != 0.0 => 2.0 * (travel.abs() / speed.abs() + wait),
            _ => return None,
        };
        (seconds.is_finite() && seconds > 0.0).then_some(seconds)
    }
    pub fn transform(&self, point: Vec3d, time: f64, normal: bool) -> Vec3d {
        self.prepare(time, false).apply(point, normal)
    }

    /// The time, pivot and rotation are shared by every vertex and normal in this batch.
    pub(crate) fn prepare(&self, time: f64, scrubbed: bool) -> Prepared {
        let keyframes = |track: &crate::keyframe_animation::Track, pivot, at| {
            let (offset, rotation) = track.pose_time(at, !scrubbed);
            Prepared::Keys(crate::keyframe_animation::PoseTransform::new(
                pivot, offset, rotation,
            ))
        };
        match *self {
            Self::Playback {
                pivot,
                ref authored,
                ..
            } if scrubbed => keyframes(authored, pivot, time),
            Self::Playback {
                pivot,
                ref track,
                offset,
                epoch,
                playing,
                posed: true,
                ..
            } => {
                let elapsed = if playing {
                    (time - epoch).max(0.0)
                } else {
                    0.0
                };
                keyframes(track, pivot, offset + elapsed)
            }
            Self::Keyframes {
                pivot,
                ref track,
                autoplay,
            } if scrubbed || autoplay => keyframes(track, pivot, time),
            Self::Rotate { pivot, axis, speed } => {
                let angle = (speed * time).rem_euclid(360.0).to_radians();
                if !angle.is_finite() {
                    return Prepared::Rest;
                }
                let (sin, cos) = angle.sin_cos();
                Prepared::Rotation {
                    pivot,
                    axis,
                    sin,
                    cos,
                }
            }
            Self::Shuttle {
                direction,
                travel,
                speed,
                wait,
            } if travel != 0.0 && speed > 0.0 => {
                let duration = travel.abs() / speed;
                if !duration.is_finite() || duration <= 0. {
                    return Prepared::Rest;
                }
                let phase = time.rem_euclid(2.0 * (duration + wait));
                let fraction = if phase < duration + wait {
                    (phase / duration).min(1.0)
                } else {
                    (1.0 - (phase - duration - wait) / duration).max(0.0)
                };
                Prepared::Translation(direction * travel * fraction)
            }
            _ => Prepared::Rest,
        }
    }
}

pub(crate) enum Prepared {
    Rest,
    Keys(crate::keyframe_animation::PoseTransform),
    Translation(Vec3d),
    Rotation {
        pivot: Vec3d,
        axis: Vec3d,
        sin: f64,
        cos: f64,
    },
}
impl Prepared {
    pub(crate) fn apply(&self, point: Vec3d, normal: bool) -> Vec3d {
        match *self {
            Self::Rest => point,
            Self::Keys(ref pose) => pose.apply(point, normal),
            Self::Translation(delta) => {
                if normal {
                    point
                } else {
                    point + delta
                }
            }
            Self::Rotation {
                pivot,
                axis,
                sin,
                cos,
            } => {
                let v = if normal { point } else { point - pivot };
                let rotated = v * cos + cross(axis, v) * sin + axis * dot(axis, v) * (1.0 - cos);
                if normal {
                    rotated
                } else {
                    rotated + pivot
                }
            }
        }
    }
}

#[derive(Default, Clone)]
pub struct Mesh {
    pub triangles: Vec<Triangle>,
    pub motions: Vec<(Range<usize>, Motion)>,
}
impl Mesh {
    pub fn at_frame(&self, time: f64) -> Vec<Triangle> {
        let mut triangles = self.triangles.clone();
        pose_ranges(&mut triangles, &self.motions, time, true);
        triangles
    }
    pub fn at(&self, time: f64) -> Vec<Triangle> {
        let mut triangles = self.triangles.clone();
        pose_ranges(&mut triangles, &self.motions, time, false);
        triangles
    }

    /// Pose a one-shot image in place. The viewport keeps its rest mesh and uses `at`.
    pub(crate) fn into_at(mut self, time: f64) -> Vec<Triangle> {
        pose_ranges(&mut self.triangles, &self.motions, time, false);
        self.triangles
    }
}

fn pose_ranges(
    triangles: &mut [Triangle],
    motions: &[(Range<usize>, Motion)],
    time: f64,
    scrubbed: bool,
) {
    for (range, motion) in motions {
        pose(&mut triangles[range.clone()], motion, time, scrubbed);
    }
}

/// Moves `triangles` where `motion` has them `time` seconds in: a scrubbed frame
/// (`scrubbed`, keyframes clamped to the track) or playback.
pub fn pose(triangles: &mut [Triangle], motion: &Motion, time: f64, scrubbed: bool) {
    if triangles.is_empty() {
        return;
    }
    let prepared = motion.prepare(time, scrubbed);
    if matches!(prepared, Prepared::Rest) {
        return;
    }
    let transform = |p, normal| prepared.apply(p, normal);
    for triangle in triangles {
        triangle.positions = triangle.positions.map(|p| transform(p, false));
        triangle.normal = transform(triangle.normal, true);
        triangle.corner_normals = triangle
            .corner_normals
            .map(|normals| normals.map(|n| transform(n, true)));
    }
}
fn number(entity: &EntityNode, key: &str, default: f64) -> f64 {
    entity
        .property(key)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}
fn vector(entity: &EntityNode, key: &str, default: Vec3d) -> Vec3d {
    let mut values = entity
        .property(key)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::parse::<f64>);
    match (values.next(), values.next(), values.next(), values.next()) {
        (Some(Ok(x)), Some(Ok(y)), Some(Ok(z)), None)
            if x.is_finite() && y.is_finite() && z.is_finite() =>
        {
            Vec3d::new(x, y, z)
        }
        _ => default,
    }
}
fn collect_brushes<'a>(nodes: &'a [Node], output: &mut Vec<(NodeId, &'a map_model::brush::Brush)>) {
    for node in nodes {
        match &node.kind {
            NodeKind::Brush(brush) => output.push((node.id, brush)),
            NodeKind::Group(group) => collect_brushes(&group.children, output),
            _ => {}
        }
    }
}
fn entity_motion(entity: &EntityNode) -> Option<Motion> {
    let keys = entity.property("animation_keys");
    let curves = entity
        .property("animation_curves")
        .filter(|s| !s.is_empty());
    if keys.is_some() || curves.is_some() {
        let track = crate::keyframe_animation::Track::from_properties(
            keys.unwrap_or(""),
            entity.property("animation_mode").unwrap_or("loop"),
            curves,
        )
        .ok()?;
        let mut parts = Vec::new();
        collect_brushes(&entity.children, &mut parts);
        let center = Bbox3d::merge_all(
            parts
                .iter()
                .flat_map(|(_, b)| [b.bounds().min, b.bounds().max]),
        )
        .map(|b| b.center())?;
        let pivot = vector(entity, "animation_pivot", center);
        return Some(Motion::Keyframes {
            autoplay: number(entity, "start_on", 1.0) != 0.0,
            pivot,
            track: std::sync::Arc::new(track),
        });
    }
    if number(entity, "start_on", 1.0) == 0.0 {
        return None;
    }
    match entity.classname()? {
        "func_rotate" => {
            let axis = vector(entity, "axis", Vec3d::new(0.0, 0.0, 1.0));
            let speed = number(entity, "speed", 90.0);
            if !(1e-12..=f64::MAX).contains(&dot(axis, axis)) || speed == 0.0 {
                return None;
            }
            let mut parts = Vec::new();
            collect_brushes(&entity.children, &mut parts);
            let bounds = |origin_only: bool| {
                Bbox3d::merge_all(
                    parts
                        .iter()
                        .filter(|(_, b)| {
                            !origin_only
                                || b.faces().iter().all(|f| {
                                    f.material_name
                                        .rsplit('/')
                                        .next()
                                        .is_some_and(|n| n.eq_ignore_ascii_case("origin"))
                                })
                        })
                        .flat_map(|(_, b)| [b.bounds().min, b.bounds().max]),
                )
            };
            let pivot = bounds(true)
                .map(|b| b.center())
                .or_else(|| {
                    entity
                        .origin()
                        .filter(|v| v.v.iter().all(|x| x.is_finite()))
                })
                .or_else(|| bounds(false).map(|b| b.center()))?;
            Some(Motion::Rotate {
                pivot,
                axis: normalize(axis),
                speed,
            })
        }
        "func_shuttle" => {
            let direction = vector(entity, "direction", Vec3d::new(1.0, 0.0, 0.0));
            let speed = number(entity, "speed", 64.0).max(0.0);
            let travel = number(entity, "travel", 128.0);
            if !(1e-12..=f64::MAX).contains(&dot(direction, direction))
                || speed == 0.0
                || travel == 0.0
            {
                return None;
            }
            Some(Motion::Shuttle {
                direction: normalize(direction),
                travel,
                speed,
                wait: number(entity, "wait", 0.5).max(0.0),
            })
        }
        _ => None,
    }
}
pub fn motions(world: &World) -> HashMap<NodeId, Motion> {
    fn visit(nodes: &[Node], result: &mut HashMap<NodeId, Motion>) {
        for node in nodes {
            match &node.kind {
                NodeKind::Entity(entity) => {
                    if let Some(motion) = entity_motion(entity) {
                        let mut parts = Vec::new();
                        collect_brushes(&entity.children, &mut parts);
                        result.extend(parts.into_iter().map(|(id, _)| (id, motion.clone())));
                    }
                }
                NodeKind::Group(group) => visit(&group.children, result),
                NodeKind::Layer(layer) => visit(&layer.children, result),
                _ => {}
            }
        }
    }
    let mut result = HashMap::default();
    for layer in &world.layers {
        visit(&layer.children, &mut result);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn close(a: Vec3d, b: Vec3d) {
        assert!(dot(a - b, a - b) < 1e-12, "{a:?} != {b:?}");
    }
    #[test]
    fn prepared_keyframes_match_authored_scrubbing_and_runtime_playback() {
        use crate::keyframe_animation::Track;
        use std::sync::Arc;
        let authored = Arc::new(Track::parse("0 0 0 0 0 0 0;1 4 5 6 20 80 120", "loop").unwrap());
        let track = Arc::new(Track::parse("0 0 4 5 0 0 0;2 4 5 6 90 45 60", "pingpong").unwrap());
        let pivot = Vec3d::new(2., 3., 5.);
        let playback = Motion::Playback {
            pivot,
            authored: Arc::clone(&authored),
            track: Arc::clone(&track),
            offset: 0.5,
            epoch: 1.0,
            playing: true,
            posed: true,
        };
        let stopped = Motion::Keyframes {
            pivot,
            track: Arc::clone(&authored),
            autoplay: false,
        };
        for time in [0., 0.3, 1., 2., 3.5, 10.] {
            for normal in [true, false] {
                let point = Vec3d::new(3., 7., -5.);
                let scrubbed = authored.transform_clamped(point, pivot, time, normal);
                close(playback.prepare(time, true).apply(point, normal), scrubbed);
                close(stopped.prepare(time, true).apply(point, normal), scrubbed);
                close(stopped.transform(point, time, normal), point);
                close(
                    playback.transform(point, time, normal),
                    track.transform(point, pivot, 0.5 + (time - 1.).max(0.), normal),
                );
            }
        }
    }

    #[test]
    fn rotation_respects_pivot_and_rotates_normals_without_translation() {
        let motion = Motion::Rotate {
            pivot: Vec3d::new(10.0, 20.0, 30.0),
            axis: Vec3d::new(0.0, 0.0, 1.0),
            speed: 90.0,
        };
        close(
            motion.transform(Vec3d::new(12.0, 20.0, 30.0), 1.0, false),
            Vec3d::new(10.0, 22.0, 30.0),
        );
        close(
            motion.transform(Vec3d::new(1.0, 0.0, 0.0), 1.0, true),
            Vec3d::new(0.0, 1.0, 0.0),
        );
    }
    #[test]
    fn shuttle_moves_both_ways_and_waits_at_endpoints() {
        let motion = Motion::Shuttle {
            direction: Vec3d::new(1.0, 0.0, 0.0),
            travel: 128.0,
            speed: 64.0,
            wait: 0.5,
        };
        for (time, x) in [
            (0.0, 0.0),
            (1.0, 64.0),
            (2.25, 128.0),
            (3.5, 64.0),
            (4.75, 0.0),
            (5.0, 0.0),
        ] {
            close(
                motion.transform(Vec3d::new(0.0, 0.0, 0.0), time, false),
                Vec3d::new(x, 0.0, 0.0),
            );
        }
    }
    #[test]
    fn triggered_or_invalid_motion_is_not_played() {
        let entity = |class: &str, key: &str, value: &str| EntityNode {
            properties: vec![
                ("classname".into(), class.into()),
                (key.into(), value.into()),
            ],
            children: vec![],
        };
        assert!(entity_motion(&entity("func_shuttle", "start_on", "0")).is_none());
        assert!(entity_motion(&entity("func_door", "start_on", "1")).is_none());
        assert!(entity_motion(&entity("func_shuttle", "direction", "0 0 0")).is_none());
    }
}

#[cfg(test)]
mod asset_tests {
    #[test]
    fn animated_assets_move_only_their_moving_parts_without_changing_the_map() {
        for name in [
            "fan",
            "windmill",
            "radar",
            "gear_machine",
            "industrial_piston",
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../assets/{name}.map"));
            let document = crate::document::Document::open(path, Default::default()).unwrap();
            let before = document.to_map_text();
            let mesh = document.preview_mesh(&Default::default());
            assert!(!mesh.motions.is_empty());
            if name == "industrial_piston" {
                for (time, distance) in [(0.0, 0.0), (1.5, 32.0), (2.5, 16.0), (3.5, 0.0)] {
                    let pose = mesh.at(time);
                    for (range, _) in &mesh.motions {
                        for index in range.clone() {
                            for (before, after) in mesh.triangles[index]
                                .positions
                                .into_iter()
                                .zip(pose[index].positions)
                            {
                                let expected = geometry_math::vec::Vec3d::new(distance, 0.0, 0.0);
                                assert!(
                                    geometry_math::vec::length(after - before - expected) < 1e-9
                                );
                            }
                        }
                    }
                }
            }
            let frame = mesh.at(1.0);
            let owned = mesh.clone();
            let storage = owned.triangles.as_ptr();
            let posed = owned.into_at(1.0);
            assert_eq!(storage, posed.as_ptr());
            assert!(posed == frame);
            let mut changed = 0;
            let mut unchanged = 0;
            for (index, (base, animated)) in mesh.triangles.iter().zip(&frame).enumerate() {
                if mesh.motions.iter().any(|(range, _)| range.contains(&index)) {
                    if base.positions != animated.positions {
                        changed += 1;
                    }
                } else {
                    assert_eq!(base.positions, animated.positions);
                    unchanged += 1;
                }
                assert_eq!(base.uv, animated.uv);
                assert_eq!(base.corner_colors, animated.corner_colors);
            }
            assert!(changed > 0 && unchanged > 0);
            assert_eq!(before, document.to_map_text());
            for (base, reset) in mesh.triangles.iter().zip(mesh.at(0.0)) {
                for (a, b) in base.positions.into_iter().zip(reset.positions) {
                    assert!(geometry_math::vec::length(a - b) < 1e-9);
                }
            }
        }
    }
}
