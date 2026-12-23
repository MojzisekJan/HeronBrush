//! CPU thumbnail rendering with per-pixel visibility, also used by MCP.
use geometry_math::vec::{Vec2f, Vec3d};
use map_model::brush_face::FaceColor;
use smallvec::SmallVec;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct Fragment {
    depth: f64,
    rgba: [f64; 4],
}
/// Keep the decoded allocation for the render, without reacquiring a
/// reference to its pixels for every fragment.
struct Texture {
    width: u32,
    height: u32,
    pixels: map_model::material::PixelBytes,
    translucent: bool,
}
impl Texture {
    fn sample(&self, uv: Vec2f) -> [f64; 4] {
        let x = (uv.x().floor() as i64).rem_euclid(i64::from(self.width)) as usize;
        let y = (uv.y().floor() as i64).rem_euclid(i64::from(self.height)) as usize;
        let i = (y * self.width as usize + x) * 4;
        std::array::from_fn(|c| f64::from(self.pixels[i + c]) / 255.)
    }

    fn decode(material: &map_model::material::Material) -> Option<Arc<Self>> {
        if material.width == 0 || material.height == 0 {
            return None;
        }
        let pixels = material.pixels()?;
        Some(Arc::new(Self {
            width: material.width,
            height: material.height,
            pixels,
            translucent: material.info()?.alpha != map_model::material::Alpha::Opaque,
        }))
    }
}

struct Face {
    points: SmallVec<[[f64; 3]; 4]>,
    uv: SmallVec<[Vec2f; 4]>,
    sampler: Option<map_model::brush_face::PaintOnFace>,
    shade: f64,
    color: Option<FaceColor>,
    texture: Option<Arc<Texture>>,
}

impl Face {
    fn translucent(&self) -> bool {
        match (&self.texture, self.color) {
            (Some(m), paint) => m.translucent && paint.is_none_or(|p| p.alpha() < 255),
            (None, paint) => paint.is_some_and(|p| p.alpha() < 255),
        }
    }
}

fn composite(back: [f64; 4], front: [f64; 4]) -> [f64; 4] {
    let a = front[3] + back[3] * (1.0 - front[3]);
    if a == 0.0 {
        return [0.0; 4];
    }
    let mut out = [0.0; 4];
    out[3] = a;
    for i in 0..3 {
        out[i] = (front[i] * front[3] + back[i] * back[3] * (1.0 - front[3])) / a;
    }
    out
}

fn color_at(face: &Face, uv: Vec2f) -> [f64; 4] {
    let rgb = |c: map_model::brush_face::Rgb| {
        [
            f64::from(c.r) / 255.,
            f64::from(c.g) / 255.,
            f64::from(c.b) / 255.,
        ]
    };
    let (color, alpha) = match face.color {
        Some(FaceColor::Solid { color, alpha }) => (rgb(color), f64::from(alpha) / 255.),
        Some(paint) => (
            face.sampler
                .as_ref()
                .expect("painted face sampler")
                .at_uv(uv)
                .map(f64::from),
            f64::from(paint.alpha()) / 255.0,
        ),
        None => {
            let [r, g, b, a] = face
                .texture
                .as_ref()
                .map_or([0.60, 0.63, 0.70, 1.], |m| m.sample(uv));
            ([r, g, b], a)
        }
    };
    // Match paint_export::bake. Over a texture paint blends the colour
    // and adds coverage. By itself it is a translucent surface.
    let (color, alpha) = if let Some(texture) = face
        .texture
        .as_ref()
        .filter(|_| face.color.is_some() && alpha < 1.)
    {
        let base = texture.sample(uv);
        (
            std::array::from_fn(|i| color[i] * alpha + base[i] * (1. - alpha)),
            alpha + base[3] * (1. - alpha),
        )
    } else {
        (color, alpha)
    };
    [
        color[0] * face.shade,
        color[1] * face.shade,
        color[2] * face.shade,
        alpha,
    ]
}

fn raster(
    face: &Face,
    size: usize,
    rows: std::ops::Range<usize>,
    mut pixel: impl FnMut(usize, Fragment),
) {
    if face.points.len() < 3 {
        return;
    }
    // Each convex face contributes at most once at a pixel, including fan diagonals.
    let minx = face
        .points
        .iter()
        .map(|p| p[0])
        .fold(f64::INFINITY, f64::min)
        .floor()
        .max(0.) as usize;
    let miny = face
        .points
        .iter()
        .map(|p| p[1])
        .fold(f64::INFINITY, f64::min)
        .floor()
        .max(0.) as usize;
    let maxx = (face
        .points
        .iter()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil()
        .max(0.) as usize)
        .min(size - 1);
    let maxy = (face
        .points
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil()
        .max(0.) as usize)
        .min(size - 1);
    for y in miny.max(rows.start)..=maxy.min(rows.end - 1) {
        for x in minx..=maxx {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            for i in 1..face.points.len() - 1 {
                let [a, b, c] = [face.points[0], face.points[i], face.points[i + 1]];
                let den = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
                if den.abs() < 1e-12 {
                    continue;
                }
                let wa = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / den;
                let wb = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / den;
                let wc = 1. - wa - wb;
                if wa >= -1e-9 && wb >= -1e-9 && wc >= -1e-9 {
                    pixel(
                        (y - rows.start) * size + x,
                        Fragment {
                            depth: wa * a[2] + wb * b[2] + wc * c[2],
                            rgba: color_at(
                                face,
                                face.uv[0] * wa as f32
                                    + face.uv[i] * wb as f32
                                    + face.uv[i + 1] * wc as f32,
                            ),
                        },
                    );
                    break;
                }
            }
        }
    }
}

// Keep the full output in bytes only. All contributing faces are visited
// in the original order in each band, including equal-depth fragments.
const BAND_PIXELS: usize = 32 * 1024;

fn draw(faces: &[Face], size: usize, rows_per_band: usize, mut emit: impl FnMut([f64; 4])) {
    let has_layers = faces.iter().any(Face::translucent);
    for start in (0..size).step_by(rows_per_band) {
        let rows = start..(start + rows_per_band).min(size);
        let count = size * rows.len();
        let mut depth = vec![f64::NEG_INFINITY; count];
        let mut out = vec![[0.; 4]; count];
        for face in faces.iter().filter(|f| !f.translucent()) {
            raster(face, size, rows.clone(), |i, fragment| {
                if fragment.depth > depth[i] {
                    depth[i] = fragment.depth;
                    out[i] = fragment.rgba;
                }
            });
        }
        if has_layers {
            let mut translucent = vec![Vec::<Fragment>::new(); count];
            for face in faces.iter().filter(|f| f.translucent()) {
                raster(face, size, rows.clone(), |i, fragment| {
                    if fragment.rgba[3] > 0. && fragment.depth > depth[i] {
                        translucent[i].push(fragment);
                    }
                });
            }
            for (i, layers) in translucent.iter_mut().enumerate() {
                layers.sort_by(|a, b| a.depth.total_cmp(&b.depth));
                for layer in layers {
                    out[i] = composite(out[i], layer.rgba);
                }
            }
        }
        for rgba in out {
            emit(rgba);
        }
    }
}

pub(super) fn render(map_text: &str, size: i32) -> Option<super::Rgba> {
    if !super::PREVIEW_SIZES.contains(&size) {
        return None;
    }
    let map = map_model::io::map_reader::read_map(map_text, None).ok()?;
    let bounds = geometry_math::bbox::Bbox3d::from_scalars(-16384., 16384.);
    let tree = map_model::node::build_tree(&map, &bounds);
    render_world(&tree.world, size, None)
}

/// Resolve map-relative folders and packages just as opening the map does.
pub(super) fn render_file(
    path: &std::path::Path,
    size: i32,
) -> Result<Option<super::Rgba>, String> {
    if !super::PREVIEW_SIZES.contains(&size) {
        return Err(format!("{size} is not a preview size"));
    }
    let document = crate::document::Document::open(path, crate::world::WorldBounds::default())
        .map_err(|error| error.to_string())?;
    Ok(render_world(
        document.tree_world(),
        size,
        Some(document.materials()),
    ))
}

fn render_world(
    world: &map_model::node::World,
    size: i32,
    materials: Option<&map_model::material::MaterialCollection>,
) -> Option<super::Rgba> {
    let light = geometry_math::vec::normalize(Vec3d::new(0.3, 0.62, 0.72));
    let mut textures = std::collections::HashMap::<String, Option<Arc<Texture>>>::new();
    let mut faces = Vec::new();
    let (mut minx, mut miny, mut maxx, mut maxy) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for brush in map_model::node::brushes(world) {
        brush.for_each_geometry_face(|_, face, polygon| {
            let name = face.material_name.as_str();
            let leaf = name.rsplit('/').next().unwrap_or(name);
            if materials.is_some()
                && ["skip", "clip", "origin"]
                    .iter()
                    .any(|tool| leaf.eq_ignore_ascii_case(tool))
            {
                return;
            }
            let texture = if let Some(materials) =
                materials.filter(|_| face.paint().is_none_or(|p| p.alpha() < 255))
            {
                if let Some(known) = textures.get(name) {
                    known.clone()
                } else {
                    let decoded = materials.get(name).and_then(Texture::decode);
                    textures.insert(name.to_owned(), decoded.clone());
                    decoded
                }
            } else {
                None
            };
            let uv: SmallVec<[Vec2f; 4]> = polygon.iter().map(|p| face.uv_coords(*p)).collect();
            let sampler = face
                .paint()
                .map(|paint| map_model::brush_face::PaintOnFace::from_uv(&uv, paint));
            let mut points = SmallVec::with_capacity(polygon.len());
            for p in polygon {
                let x = (p.x() - p.y()) * 0.866_025;
                let y = (p.x() + p.y()) * 0.5 - p.z();
                minx = minx.min(x);
                maxx = maxx.max(x);
                miny = miny.min(y);
                maxy = maxy.max(y);
                points.push([x, y, p.x() + p.y() + p.z()]);
            }
            let front = geometry_math::vec::dot(face.normal(), Vec3d::new(1., 1., 1.)) > 0.;
            let face = Face {
                points,
                uv,
                sampler,
                shade: 0.32 + 0.68 * geometry_math::vec::dot(face.normal(), light).max(0.),
                color: face.paint(),
                texture,
            };
            // Only translucent back faces can contribute.
            if front || face.translucent() {
                faces.push(face);
            }
        });
    }
    if faces.is_empty() || maxx <= minx || maxy <= miny {
        return None;
    }
    let margin = f64::from(size) * 0.08;
    let span = f64::from(size) - 2. * margin;
    let scale = (span / (maxx - minx)).min(span / (maxy - miny));
    for face in &mut faces {
        for p in &mut face.points {
            p[0] = (p[0] - (minx + maxx) / 2.) * scale + f64::from(size) / 2.;
            p[1] = (p[1] - (miny + maxy) / 2.) * scale + f64::from(size) / 2.;
        }
    }
    let size = size as usize;
    let mut pixels = Vec::with_capacity(size * size * 4);
    draw(&faces, size, (BAND_PIXELS / size).max(1), |rgba| {
        pixels.extend(rgba.map(|channel| (channel * 255.).round().clamp(0., 255.) as u8));
    });
    Some(super::Rgba {
        width: size as u32,
        height: size as u32,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_model::brush_face::Rgb;
    fn pixels(faces: &[Face], size: usize) -> Vec<[f64; 4]> {
        let mut image = Vec::new();
        draw(faces, size, size, |p| image.push(p));
        image
    }

    #[test]
    fn narrow_bands_match_one_pass_with_intersections_and_depth_ties() {
        let faces = [
            face([0., 8., 0.], Rgb::new(0, 0, 255), 255),
            face([3.; 3], Rgb::new(255, 0, 0), 128),
            face([3.; 3], Rgb::new(0, 255, 0), 128),
            face([8., 0., 0.], Rgb::new(255, 255, 0), 96),
        ];
        let expected = pixels(&faces, 8);
        for rows in [1, 2, 3, 5, 9] {
            let mut actual = Vec::new();
            draw(&faces, 8, rows, |p| actual.push(p));
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn translucent_paint_blends_with_map_relative_texture_before_lighting() {
        let root =
            std::env::temp_dir().join(format!("heron-preview-overlay-{}", std::process::id()));
        std::fs::create_dir_all(root.join("maps")).unwrap();
        std::fs::create_dir_all(root.join("textures")).unwrap();
        let path = root.join("maps/paint.map");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 200, 255]))
            .save(root.join("textures/blue.png"))
            .unwrap();
        let mut doc = crate::document::Document::new(crate::world::WorldBounds::default());
        let brush = map_model::shapes::create_cuboid(
            &doc.world_bounds(),
            &geometry_math::bbox::Bbox3d::from_scalars(-32., 32.),
            "blue",
        )
        .unwrap();
        doc.add_brushes(vec![brush]);
        doc.load_materials(root.join("textures")).unwrap();
        doc.select_all();
        doc.set_face_color(Some(
            FaceColor::solid(Rgb::new(220, 40, 20)).with_alpha(128),
        ));
        doc.save_as(&path).unwrap();
        let image = render_file(&path, 96).unwrap().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let mut count = 0;
        for &[r, g, b, a] in image.pixels.as_chunks::<4>().0 {
            if a == 0 {
                continue;
            }
            count += 1;
            assert_eq!(a, 255);
            assert!(r > b && b > g);
        }
        assert!(count > 0);
        let mut f = face([1.; 3], Rgb::new(220, 40, 20), 128);
        f.texture = Texture::decode(&map_model::material::Material::rgba(
            "blue".into(),
            Default::default(),
            1,
            1,
            vec![20, 40, 200, 255],
        ));
        assert!(!f.translucent());
        assert_eq!(
            color_at(&f, Vec2f::zero()).map(|c| (c * 255.).round() as u8),
            [120, 40, 110, 255]
        );
    }

    fn face(depths: [f64; 3], rgb: Rgb, alpha: u8) -> Face {
        Face {
            uv: smallvec::smallvec![Vec2f::new(0.0, 0.0); 3],
            sampler: None,
            points: smallvec::smallvec![
                [0., 0., depths[0]],
                [8., 0., depths[1]],
                [0., 8., depths[2]],
            ],
            shade: 1.,
            color: Some(FaceColor::solid(rgb).with_alpha(alpha)),
            texture: None,
        }
    }
    #[test]
    fn preview_shares_decoded_pixels() {
        let material = map_model::material::Material::rgba(
            "paint".into(),
            Default::default(),
            1,
            1,
            vec![1, 2, 3, 255],
        );
        let texture = Texture::decode(&material).unwrap();
        assert!(Arc::ptr_eq(&texture.pixels, &material.pixels().unwrap()));
        assert!(!texture.translucent);
    }

    #[test]
    fn textures_repeat_at_negative_uvs_and_paint_takes_precedence() {
        let mut f = face([1.; 3], Rgb::new(0, 255, 0), 255);
        f.texture = Texture::decode(&map_model::material::Material::rgba(
            "test".into(),
            Default::default(),
            2,
            1,
            vec![255, 0, 0, 255, 0, 0, 255, 128],
        ));
        assert_eq!(color_at(&f, Vec2f::new(-1., 0.)), [0., 1., 0., 1.]);
        f.color = None;
        assert_eq!(color_at(&f, Vec2f::new(2., 0.)), [1., 0., 0., 1.]);
        assert_eq!(color_at(&f, Vec2f::new(-1., 0.)), [0., 0., 1., 128. / 255.]);
    }

    #[test]
    fn transparent_texture_pixels_do_not_hide_geometry_behind_them() {
        let mut front = face([2.; 3], Rgb::new(0, 0, 0), 255);
        front.color = None;
        front.texture = Texture::decode(&map_model::material::Material::rgba(
            "cutout".into(),
            Default::default(),
            1,
            1,
            vec![255, 0, 0, 0],
        ));
        let back = face([1.; 3], Rgb::new(0, 0, 255), 255);
        assert_eq!(pixels(&[front, back], 8)[0], [0., 0., 1., 1.]);
    }

    #[test]
    fn map_relative_textures_render_on_a_worker_thread() {
        let root =
            std::env::temp_dir().join(format!("heron-textured-preview-{}", std::process::id()));
        std::fs::create_dir_all(root.join("maps")).unwrap();
        std::fs::create_dir_all(root.join("textures")).unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([240, 10, 5, 255]))
            .save(root.join("textures/red.png"))
            .unwrap();
        let mut document = crate::document::Document::new(crate::world::WorldBounds::default());
        let brush = map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &geometry_math::bbox::Bbox3d::from_scalars(-32., 32.),
            "red",
        )
        .unwrap();
        document.add_brushes(vec![brush]);
        document.load_materials(root.join("textures")).unwrap();
        let path = root.join("maps/test.map");
        document.save_as(&path).unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("../textures"));
        let pixels = std::thread::spawn(move || render_file(&path, 96).unwrap().unwrap().pixels)
            .join()
            .unwrap();
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .all(|p| p[0] > p[1] * 2 && p[0] > p[2] * 2));
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn intersecting_faces_are_resolved_per_pixel_independently_of_order() {
        let a = face([0., 8., 0.], Rgb::new(255, 0, 0), 255);
        let b = face([3., 3., 3.], Rgb::new(0, 0, 255), 255);
        let rendered = pixels(&[a, b], 8);
        assert_eq!(rendered[0], [0., 0., 1., 1.]);
        assert_eq!(rendered[5], [1., 0., 0., 1.]);
        let reverse = pixels(
            &[
                face([3., 3., 3.], Rgb::new(0, 0, 255), 255),
                face([0., 8., 0.], Rgb::new(255, 0, 0), 255),
            ],
            8,
        );
        assert_eq!(rendered, reverse);
    }
    #[test]
    fn transparent_layers_composite_in_depth_order() {
        let actual = pixels(
            &[
                face([4.; 3], Rgb::new(255, 0, 0), 128),
                face([0.; 3], Rgb::new(0, 0, 255), 255),
            ],
            8,
        );
        assert!((actual[0][0] - 128. / 255.).abs() < 1e-8);
        assert!((actual[0][2] - 127. / 255.).abs() < 1e-8);
        assert_eq!(actual[0][3], 1.);
    }
}
