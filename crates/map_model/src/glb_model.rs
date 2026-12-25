//! Static glTF 2 binary models. Unsupported deformation/compression is an error.
use crate::entity_model::{EntityModel, ModelTriangle, Skin};
use geometry_math::{
    bbox::Bbox3d,
    vec::{Vec2f, Vec3d},
};
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;
type Matrix = [f64; 16];
fn identity() -> Matrix {
    [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ]
}
fn multiply(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}
fn point(m: Matrix, p: [f64; 3]) -> Vec3d {
    let q: [f64; 3] =
        std::array::from_fn(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]);
    Vec3d::new(q[0], -q[2], q[1])
}
fn transform_normal(m: Matrix, n: &[f64]) -> Result<Vec3d, String> {
    use geometry_math::vec;
    let a = Vec3d::new(m[0], m[1], m[2]);
    let b = Vec3d::new(m[4], m[5], m[6]);
    let c = Vec3d::new(m[8], m[9], m[10]);
    let determinant = vec::dot(a, vec::cross(b, c));
    if !determinant.is_finite() || determinant == 0.0 {
        return Err("GLB normal transform is singular".into());
    }
    let q =
        (vec::cross(b, c) * n[0] + vec::cross(c, a) * n[1] + vec::cross(a, b) * n[2]) / determinant;
    let length = vec::length(q);
    if !length.is_finite() || length < 1e-12 {
        return Err("Invalid GLB normal".into());
    }
    Ok(Vec3d::new(q.x(), -q.z(), q.y()) / length)
}
fn index(v: &Value) -> Result<usize, String> {
    v.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| "Invalid GLB index".into())
}
fn at<'a>(root: &'a Value, name: &str, n: usize) -> Result<&'a Value, String> {
    root[name]
        .as_array()
        .and_then(|a| a.get(n))
        .ok_or_else(|| format!("Missing GLB {name}[{n}]"))
}
fn u32at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or("Truncated GLB")?
            .try_into()
            .unwrap(),
    ))
}
fn array<const N: usize>(v: &Value, default: [f64; N]) -> Result<[f64; N], String> {
    if v.is_null() {
        return Ok(default);
    }
    let a = v
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or("Invalid GLB transform")?;
    let mut out = default;
    for (i, v) in a.iter().enumerate() {
        out[i] = v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or("Invalid GLB number")?
    }
    Ok(out)
}
fn transform(node: &Value) -> Result<Matrix, String> {
    if !node["matrix"].is_null() {
        return array(&node["matrix"], identity());
    }
    let [x, y, z, w] = array(&node["rotation"], [0., 0., 0., 1.])?;
    let [sx, sy, sz] = array(&node["scale"], [1.; 3])?;
    let [tx, ty, tz] = array(&node["translation"], [0.; 3])?;
    Ok([
        (1. - 2. * (y * y + z * z)) * sx,
        2. * (x * y + z * w) * sx,
        2. * (x * z - y * w) * sx,
        0.,
        2. * (x * y - z * w) * sy,
        (1. - 2. * (x * x + z * z)) * sy,
        2. * (y * z + x * w) * sy,
        0.,
        2. * (x * z + y * w) * sz,
        2. * (y * z - x * w) * sz,
        (1. - 2. * (x * x + y * y)) * sz,
        0.,
        tx,
        ty,
        tz,
        1.,
    ])
}
fn accessor<const N: usize>(root: &Value, bin: &[u8], n: usize) -> Result<Vec<[f64; N]>, String> {
    let a = at(root, "accessors", n)?;
    if !a["sparse"].is_null() {
        return Err("Sparse GLB accessors are not supported".into());
    }
    let kind = match N {
        1 => "SCALAR",
        2 => "VEC2",
        3 => "VEC3",
        _ => return Err("Invalid component count".into()),
    };
    if a["type"].as_str() != Some(kind) {
        return Err("Invalid GLB accessor type".into());
    }
    let view = at(root, "bufferViews", index(&a["bufferView"])?)?;
    if view["buffer"].as_u64() != Some(0) {
        return Err("External GLB buffers are not supported".into());
    }
    let count = index(&a["count"])?;
    if count > 3_000_000 {
        return Err("GLB accessor exceeds 3 million elements".into());
    }
    let component = a["componentType"]
        .as_u64()
        .ok_or("Missing component type")?;
    let size = match component {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err("Unsupported GLB component type".into()),
    };
    let begin = view.get("byteOffset").map(index).transpose()?.unwrap_or(0);
    let len = index(&view["byteLength"])?;
    let viewbytes = bin
        .get(begin..begin.checked_add(len).ok_or("GLB offset overflow")?)
        .ok_or("GLB buffer view is out of bounds")?;
    let offset = a.get("byteOffset").map(index).transpose()?.unwrap_or(0);
    let stride = view
        .get("byteStride")
        .map(index)
        .transpose()?
        .unwrap_or(size * N);
    if stride < size * N {
        return Err("Invalid GLB stride".into());
    }
    let end = if count == 0 {
        offset
    } else {
        (count - 1)
            .checked_mul(stride)
            .and_then(|bytes| bytes.checked_add(offset))
            .and_then(|bytes| bytes.checked_add(size * N))
            .ok_or("GLB offset overflow")?
    };
    if end > viewbytes.len() {
        return Err("GLB accessor is out of bounds".into());
    }
    let normalized = a["normalized"].as_bool().unwrap_or(false);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = i
            .checked_mul(stride)
            .and_then(|n| n.checked_add(offset))
            .ok_or("GLB offset overflow")?;
        let row = viewbytes
            .get(start..start.checked_add(size * N).ok_or("GLB offset overflow")?)
            .ok_or("GLB accessor is out of bounds")?;
        let mut values = [0.0; N];
        for (slot, b) in values.iter_mut().zip(row.chunks_exact(size)) {
            let value = match component {
                5120 => {
                    let v = b[0] as i8 as f64;
                    if normalized {
                        (v / 127.).max(-1.)
                    } else {
                        v
                    }
                }
                5121 => {
                    let v = b[0] as f64;
                    if normalized {
                        v / 255.
                    } else {
                        v
                    }
                }
                5122 => {
                    let v = i16::from_le_bytes(b.try_into().unwrap()) as f64;
                    if normalized {
                        (v / 32767.).max(-1.)
                    } else {
                        v
                    }
                }
                5123 => {
                    let v = u16::from_le_bytes(b.try_into().unwrap()) as f64;
                    if normalized {
                        v / 65535.
                    } else {
                        v
                    }
                }
                5125 => u32::from_le_bytes(b.try_into().unwrap()) as f64,
                5126 => f32::from_le_bytes(b.try_into().unwrap()) as f64,
                _ => unreachable!(),
            };
            if !value.is_finite() {
                return Err("Non-finite GLB vertex".into());
            }
            *slot = value;
        }
        out.push(values);
    }
    Ok(out)
}
fn image_index(root: &Value, info: &Value) -> Result<Option<usize>, String> {
    if info.is_null() {
        return Ok(None);
    }
    if info["texCoord"].as_u64().unwrap_or(0) != 0 || !info["extensions"].is_null() {
        return Err("GLB texture transforms and alternate UV sets are not supported".into());
    }
    let texture = at(root, "textures", index(&info["index"])?)?;
    index(&texture["source"]).map(Some)
}

/// Limits the memory of all decoded images of one file, including tinted copies.
const MAX_IMAGE_BYTES: usize = 1 << 30;

/// The embedded images of one file. A decoded image is immutable and shared by every
/// material and texture slot that refers to it.
struct Images<'a> {
    root: &'a Value,
    bin: &'a [u8],
    shared: rustc_hash::FxHashMap<usize, Arc<Skin>>,
    bytes_left: usize,
}

impl Images<'_> {
    fn reserve(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.bytes_left = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| self.bytes_left.checked_sub(bytes))
            .ok_or("GLB images exceed the decoded size limit")?;
        Ok(())
    }

    fn decode(&mut self, source: usize) -> Result<Skin, String> {
        let data = image_bytes(self.root, self.bin, source)?;
        let reader = image_reader(data)?;
        let (width, height) = file_store::guarded_image(data, || reader.into_dimensions())
            .map_err(|e| e.to_string())?;
        self.reserve(width, height)?;
        let reader = image_reader(data)?;
        let decoded = file_store::guarded_image(data, || reader.decode())
            .map_err(|e| e.to_string())?
            .into_rgba8();
        Ok(Skin {
            width: decoded.width(),
            height: decoded.height(),
            pixels: decoded.into_raw(),
        })
    }

    fn get(&mut self, source: usize) -> Result<Arc<Skin>, String> {
        if let Some(image) = self.shared.get(&source) {
            return Ok(Arc::clone(image));
        }
        let image = Arc::new(self.decode(source)?);
        self.shared.insert(source, Arc::clone(&image));
        Ok(image)
    }

    fn texture(&mut self, info: &Value) -> Result<Option<Arc<Skin>>, String> {
        image_index(self.root, info)?
            .map(|source| self.get(source))
            .transpose()
    }

    /// A copy of an image multiplied by a material's base colour.
    fn tinted(&mut self, source: usize, color: [f64; 4]) -> Result<Skin, String> {
        let mut image = match self.shared.get(&source).cloned() {
            Some(image) => {
                self.reserve(image.width, image.height)?;
                (*image).clone()
            }
            None => self.decode(source)?,
        };
        tint(&mut image.pixels, color);
        Ok(image)
    }
}

fn image_reader(data: &[u8]) -> Result<image::ImageReader<std::io::Cursor<&[u8]>>, String> {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())
}

fn image_bytes<'a>(root: &Value, bin: &'a [u8], source: usize) -> Result<&'a [u8], String> {
    let image = at(root, "images", source)?;
    if !image["uri"].is_null() {
        return Err("GLB textures must be embedded".into());
    }
    let view = at(root, "bufferViews", index(&image["bufferView"])?)?;
    if view["buffer"].as_u64() != Some(0) {
        return Err("External GLB image buffers are not supported".into());
    }
    let start = view["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = index(&view["byteLength"])?;
    bin.get(start..start.checked_add(len).ok_or("GLB offset overflow")?)
        .ok_or_else(|| "GLB image is out of bounds".into())
}
fn factor(value: &Value, default: f32, bounded: bool) -> Result<f32, String> {
    if value.is_null() {
        return Ok(default);
    }
    let f = value
        .as_f64()
        .filter(|f| f.is_finite())
        .ok_or("Invalid GLB material factor")? as f32;
    if !f.is_finite() || (bounded && !(0.0..=1.0).contains(&f)) {
        return Err("Invalid GLB material factor".into());
    }
    Ok(f)
}
fn tint_srgb(byte: u8, factor: f64) -> u8 {
    let s = byte as f64 / 255.;
    let linear = if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    } * factor;
    let s = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    };
    (s.clamp(0., 1.) * 255.).round() as u8
}
/// Multiplies RGBA pixels by a linear colour.
fn tint(pixels: &mut [u8], color: [f64; 4]) {
    let color = color.map(|c| c.clamp(0., 1.));
    // A byte has 256 values, so one table per channel replaces the powers of every pixel.
    let tables: [[u8; 256]; 4] = std::array::from_fn(|channel| {
        std::array::from_fn(|byte| {
            if channel < 3 {
                tint_srgb(byte as u8, color[channel])
            } else {
                (byte as f64 * color[channel]).round() as u8
            }
        })
    });
    for pixel in pixels.as_chunks_mut::<4>().0 {
        for (value, table) in pixel.iter_mut().zip(&tables) {
            *value = table[usize::from(*value)];
        }
    }
}

/// Limits the elements decoded from all accessors of one file. Accessors may overlap, so
/// the size of the file does not bound them.
const MAX_ELEMENTS: usize = 24_000_000;
/// Limits the primitives visited, once for each node that shows them.
const MAX_PRIMITIVES: usize = 1_000_000;

/// The decoded accessors of one file, shared by the primitives and nodes that use them.
struct Accessors<'a> {
    root: &'a Value,
    bin: &'a [u8],
    vec3: rustc_hash::FxHashMap<usize, Rc<Vec<[f64; 3]>>>,
    vec2: rustc_hash::FxHashMap<usize, Rc<Vec<[f64; 2]>>>,
    indices: rustc_hash::FxHashMap<usize, Rc<Vec<usize>>>,
    elements_left: usize,
}

impl<'a> Accessors<'a> {
    fn new(root: &'a Value, bin: &'a [u8]) -> Self {
        Self {
            root,
            bin,
            vec3: Default::default(),
            vec2: Default::default(),
            indices: Default::default(),
            elements_left: MAX_ELEMENTS,
        }
    }

    fn decode<const N: usize>(&mut self, n: usize) -> Result<Vec<[f64; N]>, String> {
        let count = index(&at(self.root, "accessors", n)?["count"])?;
        self.elements_left = self
            .elements_left
            .checked_sub(count)
            .ok_or("GLB accessors exceed the total element limit")?;
        accessor(self.root, self.bin, n)
    }

    fn vec3(&mut self, n: usize) -> Result<Rc<Vec<[f64; 3]>>, String> {
        if let Some(known) = self.vec3.get(&n) {
            return Ok(Rc::clone(known));
        }
        let rows = Rc::new(self.decode(n)?);
        self.vec3.insert(n, Rc::clone(&rows));
        Ok(rows)
    }

    fn vec2(&mut self, n: usize) -> Result<Rc<Vec<[f64; 2]>>, String> {
        if let Some(known) = self.vec2.get(&n) {
            return Ok(Rc::clone(known));
        }
        let rows = Rc::new(self.decode(n)?);
        self.vec2.insert(n, Rc::clone(&rows));
        Ok(rows)
    }

    fn indices(&mut self, n: usize) -> Result<Rc<Vec<usize>>, String> {
        if let Some(known) = self.indices.get(&n) {
            return Ok(Rc::clone(known));
        }
        let a = at(self.root, "accessors", n)?;
        if !matches!(a["componentType"].as_u64(), Some(5121 | 5123 | 5125))
            || a["normalized"].as_bool() == Some(true)
        {
            return Err("Invalid GLB index component type".into());
        }
        let rows = self.decode::<1>(n)?;
        let rows = Rc::new(rows.iter().map(|row| row[0] as usize).collect::<Vec<_>>());
        self.indices.insert(n, Rc::clone(&rows));
        Ok(rows)
    }
}

/// Reads the active static scene, applying node transforms and embedded base-colour texture.
pub fn read(bytes: &[u8]) -> Result<EntityModel, String> {
    if bytes.len() > 256 * 1024 * 1024 {
        return Err("GLB exceeds 256 MiB".into());
    }
    if bytes.get(..4) != Some(b"glTF")
        || u32at(bytes, 4)? != 2
        || u32at(bytes, 8)? as usize != bytes.len()
    {
        return Err("Not a complete glTF 2 binary file".into());
    }
    let mut pos = 12usize;
    let mut json = None;
    let mut bin = None;
    while pos < bytes.len() {
        let size = u32at(bytes, pos)? as usize;
        let kind = u32at(bytes, pos + 4)?;
        pos = pos.checked_add(8).ok_or("GLB offset overflow")?;
        let end = pos.checked_add(size).ok_or("GLB offset overflow")?;
        let chunk = bytes.get(pos..end).ok_or("Truncated GLB chunk")?;
        match kind {
            0x4e4f534a => {
                if json.replace(chunk).is_some() {
                    return Err("Duplicate GLB JSON".into());
                }
            }
            0x004e4942 if bin.replace(chunk).is_some() => {
                return Err("Duplicate GLB binary".into());
            }
            _ => {}
        }
        pos = end;
    }
    let root: Value =
        serde_json::from_slice(json.ok_or("Missing GLB JSON")?).map_err(|e| e.to_string())?;
    let bin = bin.ok_or("Missing GLB binary")?;
    if root["asset"]["version"].as_str() != Some("2.0") {
        return Err("Unsupported glTF version".into());
    }
    if root["extensionsRequired"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        return Err("Required GLB extensions are not supported".into());
    }
    let scene = at(
        &root,
        "scenes",
        root["scene"].as_u64().unwrap_or(0) as usize,
    )?;
    let nodes = scene["nodes"].as_array().ok_or("Missing GLB scene nodes")?;
    #[derive(Default)]
    struct MeshData {
        triangles: Vec<ModelTriangle>,
        materials: Vec<Option<usize>>,
        material_indices: rustc_hash::FxHashMap<Option<usize>, usize>,
        primitives: usize,
    }
    fn visit(
        root: &Value,
        accessors: &mut Accessors,
        n: usize,
        parent: Matrix,
        path: &mut Vec<usize>,
        visited: &mut std::collections::HashSet<usize>,
        output: &mut MeshData,
    ) -> Result<(), String> {
        if path.len() >= 128 || path.contains(&n) {
            return Err("Cyclic or too deeply nested GLB nodes".into());
        }
        if visited.len() >= 100_000 || !visited.insert(n) {
            return Err("Repeated or excessive GLB scene nodes".into());
        }
        path.push(n);
        let node = at(root, "nodes", n)?;
        if !node["skin"].is_null() {
            return Err("Skinned GLB models are not supported".into());
        }
        let matrix = multiply(parent, transform(node)?);
        if !node["mesh"].is_null() {
            let mesh = at(root, "meshes", index(&node["mesh"])?)?;
            for primitive in mesh["primitives"]
                .as_array()
                .ok_or("Missing GLB primitives")?
            {
                if primitive["mode"].as_u64().unwrap_or(4) != 4
                    || primitive["targets"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                {
                    return Err("GLB import requires static triangle primitives".into());
                }
                output.primitives += 1;
                if output.primitives > MAX_PRIMITIVES {
                    return Err("Excessive GLB primitives".into());
                }
                let mat = primitive["material"].as_u64().map(|n| n as usize);
                let material_index = *output.material_indices.entry(mat).or_insert_with(|| {
                    output.materials.push(mat);
                    output.materials.len() - 1
                });
                let positions = accessors.vec3(index(&primitive["attributes"]["POSITION"])?)?;
                let uv = if primitive["attributes"]["TEXCOORD_0"].is_null() {
                    None
                } else {
                    let uv = accessors.vec2(index(&primitive["attributes"]["TEXCOORD_0"])?)?;
                    if uv.len() != positions.len() {
                        return Err("GLB vertex and UV counts differ".into());
                    }
                    Some(uv)
                };
                let normals = if primitive["attributes"]["NORMAL"].is_null() {
                    None
                } else {
                    let normals = accessors.vec3(index(&primitive["attributes"]["NORMAL"])?)?;
                    if normals.len() != positions.len() {
                        return Err("GLB vertex and normal counts differ".into());
                    }
                    Some(normals)
                };
                let indices = if primitive["indices"].is_null() {
                    Rc::new((0..positions.len()).collect::<Vec<_>>())
                } else {
                    accessors.indices(index(&primitive["indices"])?)?
                };
                if indices.len() % 3 != 0 || output.triangles.len() + indices.len() / 3 > 1_000_000
                {
                    return Err("Invalid or excessive GLB triangles".into());
                }
                let determinant = matrix[0] * (matrix[5] * matrix[10] - matrix[9] * matrix[6])
                    - matrix[4] * (matrix[1] * matrix[10] - matrix[9] * matrix[2])
                    + matrix[8] * (matrix[1] * matrix[6] - matrix[5] * matrix[2]);
                for source_ids in indices.as_chunks::<3>().0 {
                    let ids = if determinant < 0.0 {
                        [source_ids[0], source_ids[2], source_ids[1]]
                    } else {
                        [source_ids[0], source_ids[1], source_ids[2]]
                    };
                    if ids.iter().any(|i| *i >= positions.len()) {
                        return Err("GLB index is out of range".into());
                    }
                    output.triangles.push(ModelTriangle {
                        material: material_index,
                        normals: if let Some(normals) = &normals {
                            let [a, b, c] = ids.map(|i| transform_normal(matrix, &normals[i]));
                            Some([a?, b?, c?])
                        } else {
                            None
                        },
                        positions: ids.map(|i| point(matrix, positions[i])),
                        uv: ids.map(|i| {
                            let [u, v] = uv.as_ref().map_or([0.; 2], |uv| uv[i]);
                            Vec2f::new(u as f32, v as f32)
                        }),
                    });
                }
            }
        }
        if let Some(children) = node["children"].as_array() {
            for child in children {
                visit(
                    root,
                    accessors,
                    index(child)?,
                    matrix,
                    path,
                    visited,
                    output,
                )?
            }
        }
        path.pop();
        Ok(())
    }
    let mut output = MeshData::default();
    let mut visited = std::collections::HashSet::new();
    let mut path = Vec::new();
    let mut accessors = Accessors::new(&root, bin);
    for node in nodes {
        visit(
            &root,
            &mut accessors,
            index(node)?,
            identity(),
            &mut path,
            &mut visited,
            &mut output,
        )?
    }
    drop(accessors);
    let MeshData {
        mut triangles,
        materials,
        ..
    } = output;
    if triangles
        .iter()
        .flat_map(|t| t.positions)
        .any(|p| ![p.x(), p.y(), p.z()].iter().all(|n| n.is_finite()))
    {
        return Err("GLB transform produces non-finite positions".into());
    }
    if triangles.is_empty() {
        return Err("GLB scene has no triangles".into());
    }
    let mut skins = Vec::with_capacity(materials.len());
    let mut pbr_materials = Vec::with_capacity(materials.len());
    let mut images = Images {
        root: &root,
        bin,
        shared: Default::default(),
        bytes_left: MAX_IMAGE_BYTES,
    };
    let mut tinted = rustc_hash::FxHashMap::<(usize, [u64; 4]), Arc<Skin>>::default();
    for material in materials {
        let mut skin: Arc<Skin> = Skin {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        }
        .into();
        let mut imported = crate::model_pbr::ModelPbr::default();
        if let Some(n) = material {
            let mat = at(&root, "materials", n)?;
            imported.alpha_mode = match mat.get("alphaMode") {
                None => crate::material::Alpha::Opaque,
                Some(Value::String(mode)) if mode == "OPAQUE" => crate::material::Alpha::Opaque,
                Some(Value::String(mode)) if mode == "MASK" => crate::material::Alpha::Masked,
                Some(Value::String(mode)) if mode == "BLEND" => crate::material::Alpha::Blended,
                _ => return Err("Invalid GLB alpha mode".into()),
            };
            imported.alpha_cutoff = factor(&mat["alphaCutoff"], 0.5, false)?;
            if imported.alpha_cutoff < 0.0 {
                return Err("Invalid GLB alpha cutoff".into());
            }
            imported.double_sided = match mat.get("doubleSided") {
                None => false,
                Some(Value::Bool(value)) => *value,
                _ => return Err("Invalid GLB double-sided flag".into()),
            };
            let pbr = &mat["pbrMetallicRoughness"];
            let color = array(&pbr["baseColorFactor"], [1.; 4])?;
            // The material's tint is baked into the base pixels.
            match image_index(&root, &pbr["baseColorTexture"])? {
                Some(source) if color == [1.; 4] => skin = images.get(source)?,
                Some(source) => {
                    let key = (source, color.map(f64::to_bits));
                    skin = match tinted.get(&key) {
                        Some(known) => Arc::clone(known),
                        None => Arc::new(images.tinted(source, color)?),
                    };
                    tinted.insert(key, Arc::clone(&skin));
                }
                None => tint(&mut Arc::make_mut(&mut skin).pixels, color),
            }
            imported.roughness = factor(&pbr["roughnessFactor"], 1., true)?;
            imported.metallic = factor(&pbr["metallicFactor"], 1., true)?;
            let extensions = &mat["extensions"];
            imported.clearcoat = factor(
                &extensions["KHR_materials_clearcoat"]["clearcoatFactor"],
                0.0,
                true,
            )?;
            imported.coat_roughness = factor(
                &extensions["KHR_materials_clearcoat"]["clearcoatRoughnessFactor"],
                0.0,
                true,
            )?;
            imported.anisotropy = factor(
                &extensions["KHR_materials_anisotropy"]["anisotropyStrength"],
                0.0,
                true,
            )?;
            imported.anisotropy_rotation = factor(
                &extensions["KHR_materials_anisotropy"]["anisotropyRotation"],
                0.0,
                false,
            )?
            .rem_euclid(std::f32::consts::TAU);
            let sheen = &extensions["KHR_materials_sheen"];
            imported.sheen_color = array(&sheen["sheenColorFactor"], [0.; 3])?.map(|v| v as f32);
            if imported
                .sheen_color
                .iter()
                .any(|v| !(0.0..=1.0).contains(v))
            {
                return Err("Invalid GLB sheen color factor".into());
            }
            imported.sheen_roughness = factor(&sheen["sheenRoughnessFactor"], 0.0, true)?;
            imported.sheen_color_texture = images.texture(&sheen["sheenColorTexture"])?;
            imported.sheen_roughness_texture = images.texture(&sheen["sheenRoughnessTexture"])?;
            imported.transmission = factor(
                &extensions["KHR_materials_transmission"]["transmissionFactor"],
                0.0,
                true,
            )?;
            imported.ior = factor(&extensions["KHR_materials_ior"]["ior"], 1.5, false)?;
            if imported.ior != 0.0 && imported.ior < 1.0 {
                return Err("Invalid GLB index of refraction".into());
            }
            imported.normal_scale = factor(&mat["normalTexture"]["scale"], 1., false)?;
            imported.occlusion_strength = factor(&mat["occlusionTexture"]["strength"], 1., true)?;
            imported.emissive_factor = array(&mat["emissiveFactor"], [0.; 3])?.map(|n| n as f32);
            if imported
                .emissive_factor
                .iter()
                .any(|f| !(0.0..=1.0).contains(f))
            {
                return Err("Invalid GLB emissive factor".into());
            }
            let emissive_strength = factor(
                &extensions["KHR_materials_emissive_strength"]["emissiveStrength"],
                1.0,
                false,
            )?;
            if emissive_strength < 0.0 {
                return Err("Invalid emissive strength".into());
            }
            imported.emissive_factor = imported.emissive_factor.map(|v| v * emissive_strength);
            imported.normal = images.texture(&mat["normalTexture"])?;
            imported.metallic_roughness = images.texture(&pbr["metallicRoughnessTexture"])?;
            imported.occlusion = images.texture(&mat["occlusionTexture"])?;
            imported.emissive = images.texture(&mat["emissiveTexture"])?;
        }
        skins.push(skin);
        pbr_materials.push(imported);
    }
    let mut bounds = Bbox3d::new(triangles[0].positions[0], triangles[0].positions[0]);
    for triangle in &mut triangles {
        for p in triangle.positions {
            bounds = bounds.merged_with_point(p)
        }
        let skin = &skins[triangle.material];
        for uv in &mut triangle.uv {
            *uv = Vec2f::new(uv.x() * skin.width as f32, uv.y() * skin.height as f32)
        }
    }
    let skin = skins.remove(0);
    Ok(EntityModel {
        triangles,
        skin,
        extra_skins: skins,
        pbr: pbr_materials,
        bounds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(index: u16) -> Vec<u8> {
        let mut bin = vec![];
        for n in [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            bin.extend(n.to_le_bytes())
        }
        for n in [0_u16, 1, index] {
            bin.extend(n.to_le_bytes())
        }
        while bin.len() % 4 != 0 {
            bin.push(0)
        }
        let value = serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"translation":[2,3,4],"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"byteLength":bin.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]});
        encode(value, bin)
    }
    fn encode(value: Value, bin: Vec<u8>) -> Vec<u8> {
        let mut json = serde_json::to_vec(&value).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ')
        }
        let size = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = b"glTF".to_vec();
        out.extend(2_u32.to_le_bytes());
        out.extend((size as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(0x4e4f534a_u32.to_le_bytes());
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004e4942_u32.to_le_bytes());
        out.extend(bin);
        out
    }
    #[test]
    fn every_truncation_of_a_valid_glb_returns_an_error_without_panicking() {
        let bytes = fixture(2);
        assert!(read(&bytes).is_ok());
        for end in 0..bytes.len() {
            let mut prefix = bytes[..end].to_vec();
            // Keep the outer length valid so the test reaches chunk/accessor checks.
            if end >= 12 {
                prefix[8..12].copy_from_slice(&(end as u32).to_le_bytes());
            }
            assert!(read(&prefix).is_err(), "accepted truncation at {end}");
        }
    }
    #[test]
    fn interleaved_normalized_uvs_skip_padding() {
        let root = serde_json::json!({"bufferViews":[{"buffer":0,"byteLength":6,"byteStride":4}],
            "accessors":[{"bufferView":0,"componentType":5121,"normalized":true,"type":"VEC2","count":2}]});
        let uv = accessor::<2>(&root, &[0, 255, 1, 1, 255, 0], 0).unwrap();
        assert_eq!(uv, [[0., 1.], [1., 0.]]);
    }

    #[test]
    fn interleaved_accessor_needs_only_the_last_elements_bytes() {
        let root = serde_json::json!({"bufferViews":[{"buffer":0,"byteLength":28,"byteStride":16}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":2}]});
        assert_eq!(accessor::<3>(&root, &[0; 28], 0).unwrap(), vec![[0.; 3]; 2]);
        assert!(accessor::<3>(&root, &[0; 27], 0).is_err());
    }

    #[test]
    fn malformed_accessor_range_is_checked_before_reserving_rows() {
        let mut root = serde_json::json!({"bufferViews":[{"buffer":0,"byteLength":4}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"SCALAR","count":3000000}]});
        assert_eq!(
            accessor::<1>(&root, &[0; 4], 0).unwrap_err(),
            "GLB accessor is out of bounds"
        );
        root["bufferViews"][0]["byteStride"] = serde_json::json!(u64::MAX);
        assert!(accessor::<1>(&root, &[0; 4], 0).is_err());
        root["bufferViews"][0]["byteOffset"] = serde_json::json!(-1);
        assert!(accessor::<1>(&root, &[0; 4], 0).is_err());
    }
    #[test]
    fn invalid_material_rules_are_rejected_without_restricting_valid_cutoffs() {
        let bytes = fixture(2);
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        let binary = bytes[28 + json_len..].to_vec();
        for material in [
            serde_json::json!({"alphaMode":"UNKNOWN"}),
            serde_json::json!({"alphaMode":2}),
            serde_json::json!({"alphaCutoff":-0.1}),
            serde_json::json!({"doubleSided":"true"}),
        ] {
            let mut root = root.clone();
            root["materials"] = serde_json::json!([material]);
            root["meshes"][0]["primitives"][0]["material"] = serde_json::json!(0);
            assert!(read(&encode(root, binary.clone())).is_err());
        }
        let mut root = root;
        root["materials"] = serde_json::json!([{"alphaMode":"MASK","alphaCutoff":2.0}]);
        root["meshes"][0]["primitives"][0]["material"] = serde_json::json!(0);
        assert_eq!(
            read(&encode(root, binary)).unwrap().pbr[0].alpha_cutoff,
            2.0
        );
    }

    #[test]
    fn source_material_modes_cutoff_and_sidedness_survive_import() {
        use crate::material::Alpha;
        let model = read(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/material_modes.glb"
        )))
        .unwrap();
        assert_eq!(model.pbr.len(), 6);
        for (index, material) in model.pbr.iter().enumerate() {
            assert_eq!(
                material.alpha_mode,
                [Alpha::Opaque, Alpha::Masked, Alpha::Blended][index / 2]
            );
            assert_eq!(material.double_sided, index % 2 == 1);
            assert_eq!(
                material.alpha_cutoff,
                if index / 2 == 1 { 0.42 } else { 0.5 }
            );
        }
        // Identical texture pixels must not merge materials with different rules.
        let hashes: std::collections::HashSet<_> = model
            .pbr
            .iter()
            .map(|material| {
                use std::hash::{Hash, Hasher};
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                material.hash(&mut hash);
                hash.finish()
            })
            .collect();
        assert_eq!(hashes.len(), 6);
    }

    #[test]
    fn shared_images_keep_distinct_material_rules_and_validate_each_reference() {
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/material_modes.glb"
        ));
        let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut root: Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
        let binary = &bytes[28 + length..];
        // Two texture entries referring to the same image must share pixels.
        let alias = root["textures"][1].clone();
        let textures = root["textures"].as_array_mut().unwrap();
        let second = textures.len();
        textures.push(alias);
        let other = &mut root["materials"][1];
        other["normalTexture"]["index"] = serde_json::json!(second);
        other["normalTexture"]["scale"] = serde_json::json!(0.75);
        other["pbrMetallicRoughness"]["baseColorFactor"] = serde_json::json!([0, 0, 0, 0]);
        let model = read(&encode(root.clone(), binary.to_vec())).unwrap();
        assert_eq!(model.pbr[0].normal_scale, 0.35);
        assert_eq!(model.pbr[1].normal_scale, 0.75);
        assert_ne!(model.skin.pixels, model.extra_skins[0].pixels);
        assert!(model.extra_skins[0].pixels.iter().all(|&v| v == 0));
        for other in &model.pbr[1..] {
            let first = &model.pbr[0];
            for (a, b) in [
                (&first.normal, &other.normal),
                (&first.metallic_roughness, &other.metallic_roughness),
                (&first.occlusion, &other.occlusion),
                (&first.emissive, &other.emissive),
            ] {
                assert!(Arc::ptr_eq(a.as_ref().unwrap(), b.as_ref().unwrap()));
            }
        }
        // A later reference can still request something unsupported.
        for invalid in [
            serde_json::json!({"index": second, "texCoord": 1}),
            serde_json::json!({"index": second, "extensions": {}}),
        ] {
            root["materials"][1]["normalTexture"] = invalid;
            assert!(read(&encode(root.clone(), binary.to_vec())).is_err());
        }
    }

    #[test]
    fn pbr_factors_channels_and_map_dimensions_are_retained() {
        let model = read(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/pbr.glb"
        )))
        .unwrap();
        assert_eq!(model.pbr.len(), 2);
        let p = &model.pbr[0];
        assert_eq!(
            (
                p.roughness,
                p.metallic,
                p.normal_scale,
                p.occlusion_strength
            ),
            (0.6, 0.4, 0.35, 0.25)
        );
        assert_eq!(p.emissive_factor, [0.2, 0.4, 0.6]);
        assert_eq!(
            (
                p.normal.as_ref().unwrap().width,
                p.normal.as_ref().unwrap().height
            ),
            (2, 2)
        );
        assert_eq!(
            (
                p.metallic_roughness.as_ref().unwrap().width,
                p.metallic_roughness.as_ref().unwrap().height
            ),
            (2, 1)
        );
        assert_eq!(
            (
                p.occlusion.as_ref().unwrap().width,
                p.occlusion.as_ref().unwrap().height
            ),
            (1, 2)
        );
        assert_eq!(&p.preview_orm().pixels[..4], &[64, 128, 192, 255]);
        assert!(
            model.skin.pixels[0] > 120 && model.skin.pixels[0] < 140,
            "base factor must multiply linear light"
        );
        assert_eq!(model.pbr[1].roughness, 0.9);
    }

    #[test]
    fn distinct_materials_and_inverse_transpose_normals_survive_mirroring() {
        let data = fixture(2);
        let json_len = u32at(&data, 12).unwrap() as usize;
        let mut root: Value = serde_json::from_slice(&data[20..20 + json_len]).unwrap();
        let mut bin = data[28 + json_len..].to_vec();
        let offset = bin.len();
        for _ in 0..3 {
            for v in [1_f32, 1., 1.] {
                bin.extend(v.to_le_bytes());
            }
        }
        root["buffers"][0]["byteLength"] = bin.len().into();
        root["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"buffer":0,"byteOffset":offset,"byteLength":36}));
        root["accessors"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"bufferView":2,"componentType":5126,"count":3,"type":"VEC3"}));
        root["nodes"][0]["scale"] = serde_json::json!([-2, 3, 4]);
        root["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = 2.into();
        root["meshes"][0]["primitives"][0]["material"] = 0.into();
        let mut second = root["meshes"][0]["primitives"][0].clone();
        second["material"] = 1.into();
        root["meshes"][0]["primitives"]
            .as_array_mut()
            .unwrap()
            .push(second);
        root["materials"] = serde_json::json!([
            {"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}},
            {"pbrMetallicRoughness":{"baseColorFactor":[0,1,0,1]}}
        ]);
        let model = read(&encode(root, bin)).unwrap();
        assert_eq!(model.triangles.len(), 2);
        assert_eq!(model.skin.pixels, [255, 0, 0, 255]);
        assert_eq!(model.extra_skins[0].pixels, [0, 255, 0, 255]);
        assert_eq!(model.triangles[1].material, 1);
        let expected = geometry_math::vec::normalize(Vec3d::new(-0.5, -0.25, 1.0 / 3.0));
        let actual = model.triangles[0].normals.unwrap()[0];
        assert!(geometry_math::vec::length(expected - actual) < 1e-9);
        let mut singular = identity();
        singular[0] = 0.0;
        assert!(transform_normal(singular, &[1.0, 0.0, 0.0]).is_err());
    }

    #[test]
    fn tint_tables_match_the_colour_formula_and_a_unit_factor_changes_nothing() {
        let color = [0.2, 0.5, 1.0, 0.3];
        let bytes: Vec<u8> = (0..=255).flat_map(|b| [b; 4]).collect();
        let mut tinted = bytes.clone();
        tint(&mut tinted, color);
        for (b, after) in tinted.chunks(4).enumerate() {
            let rgb = [0, 1, 2].map(|i| tint_srgb(b as u8, color[i]));
            assert_eq!(after[..3], rgb);
            assert_eq!(after[3], (b as f64 * 0.3).round() as u8);
        }
        let mut unit = bytes.clone();
        tint(&mut unit, [1.; 4]);
        assert_eq!(unit, bytes);
    }

    #[test]
    fn materials_with_the_same_image_and_tint_share_its_pixels() {
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/material_modes.glb"
        ));
        let length = u32at(bytes, 12).unwrap() as usize;
        let mut root: Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
        let texture = root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"].clone();
        assert!(texture.is_object());
        for n in 0..4 {
            let pbr = &mut root["materials"][n]["pbrMetallicRoughness"];
            pbr["baseColorTexture"] = texture.clone();
            let factor = if n < 2 { 1.0 } else { 0.5 };
            pbr["baseColorFactor"] = serde_json::json!([factor, 1, 1, 1]);
        }
        let model = read(&encode(root, bytes[28 + length..].to_vec())).unwrap();
        assert!(Arc::ptr_eq(&model.skin, &model.extra_skins[0]));
        assert!(Arc::ptr_eq(&model.extra_skins[1], &model.extra_skins[2]));
        assert_ne!(model.skin.pixels, model.extra_skins[1].pixels);
    }

    #[test]
    fn decoded_images_and_accessors_have_a_total_limit() {
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/material_modes.glb"
        ));
        let length = u32at(bytes, 12).unwrap() as usize;
        let root: Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
        let mut images = Images {
            root: &root,
            bin: &bytes[28 + length..],
            shared: Default::default(),
            bytes_left: MAX_IMAGE_BYTES,
        };
        let size = images.decode(0).unwrap().pixels.len();
        images.bytes_left = 2 * size;
        images.get(0).unwrap();
        images.get(0).unwrap();
        images.tinted(0, [0.5; 4]).unwrap();
        assert!(images.tinted(0, [0.5; 4]).is_err());
        assert!(images.decode(0).is_err());

        let root = serde_json::json!({"bufferViews":[{"buffer":0,"byteLength":24}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":2},
                {"bufferView":0,"componentType":5126,"type":"VEC3","count":1}]});
        let mut accessors = Accessors::new(&root, &[0; 24]);
        accessors.elements_left = 2;
        let first = accessors.vec3(0).unwrap();
        assert!(Rc::ptr_eq(&first, &accessors.vec3(0).unwrap()));
        assert!(accessors.vec3(1).is_err());
    }

    #[test]
    fn active_scene_transform_and_axis_conversion_are_applied() {
        let model = read(&fixture(2)).unwrap();
        assert_eq!(model.triangles.len(), 1);
        assert_eq!(model.triangles[0].positions[0], Vec3d::new(2., -4., 3.));
        assert_eq!(model.bounds.max, Vec3d::new(3., -4., 4.));
    }
    #[test]
    fn malformed_indices_lengths_and_accessors_are_rejected() {
        assert!(read(&fixture(50)).is_err());
        let mut data = fixture(2);
        data.pop();
        assert!(read(&data).is_err());
        assert!(read(b"not a model").is_err());
    }
    #[test]
    fn repeated_node_dag_is_rejected_and_distinct_mesh_instances_work() {
        let mut nodes: Vec<Value> = (0..28)
            .map(|i| serde_json::json!({"children":[i+1,i+1]}))
            .collect();
        nodes.push(serde_json::json!({}));
        let bytes = encode(
            serde_json::json!({"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],"nodes":nodes}),
            vec![],
        );
        assert!(read(&bytes).unwrap_err().contains("Repeated"));
        let bytes = fixture(2);
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut root: Value = serde_json::from_slice(&bytes[20..20 + len]).unwrap();
        root["nodes"] = serde_json::json!([{"mesh":0},{"mesh":0,"translation":[10,0,0]}]);
        root["scenes"][0]["nodes"] = serde_json::json!([0, 1]);
        assert_eq!(
            read(&encode(root, bytes[28 + len..].to_vec()))
                .unwrap()
                .triangles
                .len(),
            2
        );
    }
}
