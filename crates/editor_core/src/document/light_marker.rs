//! Editor-only point-light symbol, contained inside the entity's picking bounds.
use geometry_math::{
    bbox::Bbox3d,
    vec::{self, Vec2f, Vec3d},
};
use map_model::{brush_face::SurfaceMaterial, node::EntityNode};
use render::Triangle;

/// One triangle of the symbol, around the origin at full size.
struct Part {
    positions: [Vec3d; 3],
    normal: Vec3d,
    /// `None` for what is drawn in the light's own colour.
    color: Option<[f32; 3]>,
    emission: u16,
}

/// One light's symbol. Its triangles take about 100 KB, so a map of thousands of lights
/// keeps this instead and makes them when they are drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    center: Vec3d,
    scale: f64,
    color: [f32; 3],
    pub(super) selected: bool,
    pub(super) locked: bool,
}

/// Every light has the same shape.
static SHAPE: std::sync::LazyLock<Vec<Part>> = std::sync::LazyLock::new(shape);

impl Symbol {
    pub(super) fn new(
        entity: &EntityNode,
        bounds: &Bbox3d,
        selected: bool,
        locked: bool,
    ) -> Option<Self> {
        if entity.classname()? != "light" {
            return None;
        }
        let size = bounds.size();
        Some(Self {
            center: bounds.center(),
            scale: (size.x().min(size.y()).min(size.z()) / 16.0).clamp(0.001, 1.0),
            color: super::scene_lights::marker_color(entity),
            selected,
            locked,
        })
    }

    pub(super) fn len() -> usize {
        SHAPE.len()
    }

    pub(super) fn triangles(&self) -> impl Iterator<Item = Triangle> + '_ {
        SHAPE.iter().map(|part| Triangle {
            corner_normals: None,
            positions: part.positions.map(|p| self.center + p * self.scale),
            normal: part.normal,
            uv: [Vec2f::zero(); 3],
            material: None,
            color: part.color.unwrap_or(self.color),
            alpha: 1.0,
            corner_colors: None,
            selected: self.selected,
            painted: false,
            locked: self.locked,
            surface_material: Some(SurfaceMaterial {
                roughness: 38,
                metallic: 0,
                emission: part.emission,
                ..Default::default()
            }),
        })
    }
}

fn shape() -> Vec<Part> {
    let mut output = Vec::with_capacity(344);
    let mut face = |a: Vec3d, b: Vec3d, c: Vec3d, color, emission| {
        let normal = vec::cross(b - a, c - a);
        if vec::length(normal) < 1e-9 {
            return;
        }
        output.push(Part {
            positions: [a, b, c],
            normal: vec::normalize(normal),
            color,
            emission,
        });
    };
    // A compact bulb with a pinched neck, stepped socket and domed diffuser.
    let rings = [
        (-7.5, 0.0),
        (-7.0, 1.65),
        (-6.4, 2.1),
        (-5.5, 2.1),
        (-5.2, 2.45),
        (-4.4, 2.45),
        (-4.0, 2.0),
        (-2.7, 2.4),
        (-1.0, 4.3),
        (1.2, 5.1),
        (3.3, 4.5),
        (4.9, 2.9),
        (5.6, 0.0),
    ];
    const SIDES: usize = 12;
    for (band, pair) in rings.windows(2).enumerate() {
        let [(z0, r0), (z1, r1)] = [pair[0], pair[1]];
        let point = |z, r: f64, i: usize| {
            let a = i as f64 * std::f64::consts::TAU / SIDES as f64;
            Vec3d::new(r * a.cos(), r * a.sin(), z)
        };
        let tint = if band < 6 {
            if band % 2 == 0 {
                Some([0.19, 0.25, 0.31])
            } else {
                Some([0.48, 0.56, 0.62])
            }
        } else {
            None
        };
        for i in 0..SIDES {
            let (a, b, c, d) = (
                point(z0, r0, i),
                point(z0, r0, i + 1),
                point(z1, r1, i + 1),
                point(z1, r1, i),
            );
            face(a, b, c, tint, if band < 6 { 12 } else { 65 });
            face(a, c, d, tint, if band < 6 { 12 } else { 65 });
        }
    }
    // Short solid rays remain legible from the side, unlike a flat billboard.
    for direction in [
        Vec3d::new(1.0, 0.0, 0.0),
        Vec3d::new(-1.0, 0.0, 0.0),
        Vec3d::new(0.0, 1.0, 0.0),
        Vec3d::new(0.0, -1.0, 0.0),
        Vec3d::new(0.0, 0.0, 1.0),
    ] {
        let u = vec::normalize(vec::cross(
            direction,
            if direction.z().abs() > 0.9 {
                Vec3d::new(1.0, 0.0, 0.0)
            } else {
                Vec3d::new(0.0, 0.0, 1.0)
            },
        )) * 0.24;
        let v = vec::cross(direction, u);
        let a = direction * 6.4;
        let b = direction * 7.8;
        let rim = [u, v, -u, -v];
        for i in 0..4 {
            let j = (i + 1) % 4;
            face(a + rim[i], a + rim[j], b + rim[j], None, 65);
            face(a + rim[i], b + rim[j], b + rim[i], None, 65);
            face(a, a + rim[j], a + rim[i], None, 65);
            face(b, b + rim[i], b + rim[j], None, 65);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "writes a manual shape preview to /tmp"]
    fn preview_point_light_symbol() {
        let mut document = super::super::Document::new(crate::world::WorldBounds::default());
        document.create_point_entity("light", Vec3d::zero());
        document.clear_selection();
        let mut mesh = document.triangles(&crate::view_filters::ViewFilters::default());
        let eye = vec::normalize(Vec3d::new(0.5, -0.86, 0.2));
        let right = vec::normalize(vec::cross(eye, Vec3d::new(0.0, 0.0, 1.0)));
        let up = vec::cross(right, eye);
        mesh.sort_by(|a, b| {
            let depth = |t: &Triangle| {
                vec::dot(
                    eye,
                    t.positions
                        .iter()
                        .copied()
                        .fold(Vec3d::zero(), |a, b| a + b),
                )
            };
            depth(a).total_cmp(&depth(b))
        });
        use crate::canvas::Canvas;
        let mut cr = crate::canvas::Raster::new(320, 320).unwrap();
        cr.set_source_rgb(0.09, 0.11, 0.14);
        cr.paint();
        for t in mesh {
            if vec::dot(t.normal, eye) <= 0.0 {
                continue;
            }
            let shade = 0.6
                + 0.4 * vec::dot(t.normal, vec::normalize(Vec3d::new(-1.0, -2.0, 3.0))).max(0.0);
            cr.set_source_rgb(
                t.color[0] as f64 * shade,
                t.color[1] as f64 * shade,
                t.color[2] as f64 * shade,
            );
            for (i, p) in t.positions.iter().enumerate() {
                let x = 160.0 + vec::dot(*p, right) * 17.0;
                let y = 160.0 - vec::dot(*p, up) * 17.0;
                if i == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
            cr.close_path();
            cr.fill();
        }
        cr.into_rgba()
            .save_png(&std::env::temp_dir().join("heron-light-marker.png"))
            .unwrap();
    }
}
