//! Wavefront OBJ writer.
//!
//! Godot imports one surface per `o` block, which is what lets the `.tscn`
//! point at entity meshes by path. Triangles go out counter-clockwise and V is
//! measured from the bottom; the importer undoes both.

use crate::geometry::{Mesh, Surface};
use crate::scene::push_float;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Debug, Clone, Copy)]
pub struct ObjOptions {
    /// Write triangles clockwise instead. Only needed if a Godot version stops
    /// reversing the winding at import.
    pub flip_faces: bool,
    /// Write V as-is instead of measuring it from the bottom.
    pub flip_uv_v: bool,
}

impl Default for ObjOptions {
    fn default() -> Self {
        ObjOptions {
            flip_faces: false,
            flip_uv_v: true,
        }
    }
}

/// A hash for keys that are already numbers. The default one is built to
/// survive hostile input; these are rounded coordinates out of a map file, and
/// looking them up was the biggest thing this writer did.
#[derive(Default)]
struct NumberHash(u64);

impl Hasher for NumberHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for chunk in bytes.chunks(8) {
            let mut packed = 0u64;
            for (i, b) in chunk.iter().enumerate() {
                packed |= (*b as u64) << (i * 8);
            }
            h = (h ^ packed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^= h >> 31;
        }
        self.0 = h;
    }
}

/// Deduplicates a float triple stream and hands back 1-based OBJ indices.
struct Stream {
    keys: HashMap<[u64; 3], u32, BuildHasherDefault<NumberHash>>,
    text: String,
    count: u32,
}

impl Stream {
    /// `line` is how long a line of the text usually is.
    fn with_room(room: usize, line: usize) -> Self {
        Stream {
            keys: HashMap::with_capacity_and_hasher(room, BuildHasherDefault::default()),
            text: String::with_capacity(room * line),
            count: 0,
        }
    }

    fn intern(&mut self, prefix: &str, values: &[f64]) -> u32 {
        let mut key = [0u64; 3];
        for (i, v) in values.iter().enumerate().take(3) {
            key[i] = ((v * 1e6).round() as i64) as u64;
        }
        if let Some(id) = self.keys.get(&key) {
            return *id;
        }
        self.count += 1;
        self.text.push_str(prefix);
        for v in values {
            self.text.push(' ');
            push_float(&mut self.text, *v);
        }
        self.text.push('\n');
        self.keys.insert(key, self.count);
        self.count
    }
}

pub fn write(mesh: &Mesh, source_name: &str, options: ObjOptions) -> String {
    write_surfaces(&mesh.surfaces, source_name, options)
}

pub(crate) fn write_surfaces(
    surfaces: &[Surface],
    source_name: &str,
    options: ObjOptions,
) -> String {
    // An empty surface has no object in the file, and its vertices are not written.
    let drawn = || surfaces.iter().filter(|s| !s.indices.is_empty());
    let vertices = || drawn().flat_map(|s| &s.vertices);
    let room: usize = drawn().map(|s| s.vertices.len()).sum();

    // The three streams have nothing to do with each other. Each is a line for every
    // different value and, for every vertex, the number of its line.
    let positions = || {
        let mut stream = Stream::with_room(room, 24);
        let ids: Vec<u32> = vertices()
            .map(|v| stream.intern("v", &[v.position.x, v.position.y, v.position.z]))
            .collect();
        (stream.text, ids)
    };
    let uvs = || {
        let mut stream = Stream::with_room(room, 20);
        let ids: Vec<u32> = vertices()
            .map(|v| {
                let uv_v = if options.flip_uv_v {
                    1.0 - v.uv.y
                } else {
                    v.uv.y
                };
                stream.intern("vt", &[v.uv.x, uv_v])
            })
            .collect();
        (stream.text, ids)
    };
    let normals = || {
        // Few directions, however many vertices.
        let mut stream = Stream::with_room(room.min(64), 32);
        let ids: Vec<u32> = vertices()
            .map(|v| stream.intern("vn", &[v.normal.x, v.normal.y, v.normal.z]))
            .collect();
        (stream.text, ids)
    };
    let ((positions, p), ((uvs, t), (normals, n))) = if room >= 4096 {
        rayon::join(positions, || rayon::join(uvs, normals))
    } else {
        (positions(), (uvs(), normals()))
    };

    let triangles: usize = drawn().map(|s| s.indices.len() / 3).sum();
    let mut faces = String::with_capacity(triangles * 44);
    let mut base = 0;
    for surface in drawn() {
        // The surface name doubles as the object name, so the surface order in
        // the imported mesh matches `mesh.surfaces`.
        let name = sanitize(&surface.texture);
        let _ = writeln!(faces, "o {name}");
        let _ = writeln!(faces, "usemtl {name}");

        let order = if options.flip_faces {
            [0usize, 1, 2]
        } else {
            [0usize, 2, 1]
        };
        for tri in surface.indices.as_chunks::<3>().0 {
            faces.push('f');
            for slot in order {
                let vertex = base + tri[slot] as usize;
                for (separator, ids) in [(' ', &p), ('/', &t), ('/', &n)] {
                    faces.push(separator);
                    push_count(&mut faces, ids[vertex]);
                }
            }
            faces.push('\n');
        }
        base += surface.vertices.len();
    }

    let mut out =
        String::with_capacity(positions.len() + uvs.len() + normals.len() + faces.len() + 256);
    let _ = writeln!(out, "# generated by heron_brush from {source_name}");
    let _ = writeln!(
        out,
        "# {} surfaces, {} triangles",
        surfaces.len(),
        surfaces.iter().map(|s| s.indices.len() / 3).sum::<usize>()
    );
    out.push_str(&positions);
    out.push_str(&uvs);
    out.push_str(&normals);
    out.push_str(&faces);
    out
}

/// Appends a whole number without the formatter's detour.
fn push_count(out: &mut String, mut value: u32) {
    let mut digits = [0u8; 10];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.extend(digits[start..].iter().map(|&b| char::from(b)));
}

/// OBJ names cannot hold whitespace, and Godot uses them as surface names.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect();
    if cleaned.is_empty() {
        "surface".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Surface, Vertex};
    use crate::math::{Vec2, Vec3};

    fn quad() -> Mesh {
        let vertices = vec![
            Vertex {
                position: Vec3::new(0.0, 0.0, 0.0),
                normal: Vec3::Y,
                uv: Vec2::new(0.0, 0.0),
            },
            Vertex {
                position: Vec3::new(1.0, 0.0, 0.0),
                normal: Vec3::Y,
                uv: Vec2::new(1.0, 0.0),
            },
            Vertex {
                position: Vec3::new(1.0, 0.0, 1.0),
                normal: Vec3::Y,
                uv: Vec2::new(1.0, 1.0),
            },
        ];
        Mesh {
            surfaces: vec![Surface {
                texture: "stone floor".into(),
                vertices,
                indices: vec![0, 1, 2],
            }],
        }
    }

    #[test]
    fn writes_one_object_per_surface_with_reversed_winding() {
        let text = write(&quad(), "t.map", ObjOptions::default());
        assert!(text.contains("o stone_floor"));
        assert!(text.contains("usemtl stone_floor"));
        // Written 0, 2, 1 so the importer's own reversal lands back on 0, 1, 2.
        assert!(text.contains("f 1/1/1 3/3/1 2/2/1"), "faces were:\n{text}");
    }

    #[test]
    fn v_is_measured_from_the_bottom() {
        let text = write(&quad(), "t.map", ObjOptions::default());
        assert!(text.contains("vt 0.0 1.0"), "uvs were:\n{text}");
        assert!(text.contains("vt 1.0 0.0"));
    }

    #[test]
    fn repeated_positions_are_written_once() {
        let mut mesh = quad();
        let extra = mesh.surfaces[0].vertices[0];
        mesh.surfaces[0].vertices.push(extra);
        mesh.surfaces[0].indices.extend_from_slice(&[0, 1, 3]);
        let text = write(&mesh, "t.map", ObjOptions::default());
        assert_eq!(text.lines().filter(|l| l.starts_with("v ")).count(), 3);
    }
}
