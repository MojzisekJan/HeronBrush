//! An in-memory Godot scene, plus the value formatting the `.tscn` writer needs.

use crate::math::{Vec2, Vec3};
use std::fmt::Write as _;

/// A value as it appears on the right hand side of a `.tscn` assignment.
#[derive(Debug, Clone)]
pub enum GdValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Vec2(Vec2),
    Vec3(Vec3),
    /// Red, green, blue and alpha in the 0..1 range.
    Color(f64, f64, f64, f64),
    /// Row major basis followed by the origin, the order `.tscn` uses.
    Transform3D([f64; 9], Vec3),
    PackedVec3(Vec<Vec3>),
    PackedInt32(Vec<i32>),
    Array(Vec<GdValue>),
    Dict(Vec<(String, GdValue)>),
    NodePath(String),
    ExtResource {
        ty: String,
        path: String,
    },
    SubResource(String),
    /// Written through untouched, for anything the enum does not cover.
    Raw(String),
}

impl GdValue {
    pub fn color_from_bytes(r: u8, g: u8, b: u8) -> GdValue {
        GdValue::Color(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0)
    }
}

/// Formats a float the way Godot's own writer does: no trailing zeros, but
/// never bare integers, which the parser would read as a different type.
pub fn push_float(out: &mut String, v: f64) {
    if !v.is_finite() {
        out.push_str(if v.is_nan() {
            "nan"
        } else if v > 0.0 {
            "inf"
        } else {
            "-inf"
        });
        return;
    }
    let millionths = (v * 1e6).round();
    if millionths.abs() < 1e15 {
        // Up to 15 digits an `f64` prints as the decimal it was made from, so the digits
        // of the whole number are the ones the formatter would find.
        push_millionths(out, millionths as i64);
        return;
    }
    let v = millionths / 1e6;
    let start = out.len();
    let _ = write!(out, "{v}");
    let written = &out[start..];
    if !written.contains('.') && !written.contains('e') {
        out.push_str(".0");
    }
}

fn push_millionths(out: &mut String, value: i64) {
    if value < 0 {
        out.push('-');
    }
    let value = value.unsigned_abs();
    let (mut whole, mut fraction) = (value / 1_000_000, value % 1_000_000);
    // Nine digits before the point, the point, and six after it.
    let mut text = [b'0'; 16];
    for digit in text[10..].iter_mut().rev() {
        *digit = b'0' + (fraction % 10) as u8;
        fraction /= 10;
    }
    text[9] = b'.';
    let mut start = 9;
    loop {
        start -= 1;
        text[start] = b'0' + (whole % 10) as u8;
        whole /= 10;
        if whole == 0 {
            break;
        }
    }
    // One digit stays behind the point even when it is a zero.
    let mut end = text.len();
    while end > 11 && text[end - 1] == b'0' {
        end -= 1;
    }
    out.push_str(std::str::from_utf8(&text[start..end]).unwrap_or_default());
}

#[cfg(test)]
fn format_float(v: f64) -> String {
    let mut out = String::new();
    push_float(&mut out, v);
    out
}

/// Appends `prefix`, the numbers with commas between them and a closing bracket.
fn push_floats(out: &mut String, prefix: &str, values: &[f64]) {
    out.push_str(prefix);
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        push_float(out, *v);
    }
    out.push(')');
}

/// Text as it stands between the quotes of a scene file.
pub(crate) struct Escaped<'a>(pub &'a str);

impl std::fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut plain = 0;
        for (at, byte) in self.0.bytes().enumerate() {
            let escape = match byte {
                b'"' => "\\\"",
                b'\\' => "\\\\",
                b'\n' => "\\n",
                b'\t' => "\\t",
                b'\r' => "\\r",
                _ => continue,
            };
            f.write_str(&self.0[plain..at])?;
            f.write_str(escape)?;
            plain = at + 1;
        }
        f.write_str(&self.0[plain..])
    }
}

/// Resolves an external resource path to the id the writer assigned it.
pub trait ResourceIds {
    fn ext_id<'a>(&'a self, ty: &str, path: &'a str) -> &'a str;
}

impl GdValue {
    pub fn write(&self, out: &mut String, ids: &dyn ResourceIds) {
        match self {
            GdValue::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
            GdValue::Int(v) => {
                let _ = write!(out, "{v}");
            }
            GdValue::Float(v) => push_float(out, *v),
            GdValue::Str(v) => {
                let _ = write!(out, "\"{}\"", Escaped(v));
            }
            GdValue::Vec2(v) => push_floats(out, "Vector2(", &[v.x, v.y]),
            GdValue::Vec3(v) => push_floats(out, "Vector3(", &[v.x, v.y, v.z]),
            GdValue::Color(r, g, b, a) => push_floats(out, "Color(", &[*r, *g, *b, *a]),
            GdValue::Transform3D(basis, origin) => {
                out.push_str("Transform3D(");
                for v in basis {
                    push_float(out, *v);
                    out.push_str(", ");
                }
                push_floats(out, "", &[origin.x, origin.y, origin.z]);
            }
            GdValue::PackedVec3(points) => {
                out.push_str("PackedVector3Array(");
                for (i, p) in points.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    push_float(out, p.x);
                    out.push_str(", ");
                    push_float(out, p.y);
                    out.push_str(", ");
                    push_float(out, p.z);
                }
                out.push(')');
            }
            GdValue::PackedInt32(values) => {
                out.push_str("PackedInt32Array(");
                for (i, v) in values.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{v}");
                }
                out.push(')');
            }
            GdValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write(out, ids);
                }
                out.push(']');
            }
            GdValue::Dict(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                for (i, (k, v)) in entries.iter().enumerate() {
                    let _ = write!(out, "\"{}\": ", Escaped(k));
                    v.write(out, ids);
                    if i + 1 < entries.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push('}');
            }
            GdValue::NodePath(p) => {
                let _ = write!(out, "NodePath(\"{}\")", Escaped(p));
            }
            GdValue::ExtResource { ty, path } => {
                let _ = write!(out, "ExtResource(\"{}\")", ids.ext_id(ty, path));
            }
            GdValue::SubResource(id) => {
                let _ = write!(out, "SubResource(\"{id}\")");
            }
            GdValue::Raw(s) => out.push_str(s),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SubResource {
    pub id: String,
    pub ty: String,
    pub properties: Vec<(String, GdValue)>,
}

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    /// Node class. Left empty when `instance` provides the type.
    pub class: String,
    /// `res://` path of a PackedScene to instance instead of creating a node.
    pub instance: Option<String>,
    pub script: Option<String>,
    pub groups: Vec<String>,
    pub properties: Vec<(String, GdValue)>,
    /// Written as `metadata/<key>`.
    pub meta: Vec<(String, GdValue)>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(name: impl Into<String>, class: impl Into<String>) -> Node {
        Node {
            name: name.into(),
            class: class.into(),
            ..Default::default()
        }
    }

    pub fn set(&mut self, key: impl Into<String>, value: GdValue) -> &mut Self {
        self.properties.push((key.into(), value));
        self
    }

    pub fn add_child(&mut self, child: Node) -> &mut Self {
        self.children.push(child);
        self
    }

    /// Renames children so no two siblings collide, the way the editor would.
    pub fn make_names_unique(&mut self) {
        let mut seen = indexmap::IndexMap::new();
        for child in &mut self.children {
            child.name = unique_name(std::mem::take(&mut child.name), &mut seen, "", 2);
            child.make_names_unique();
        }
    }
}

/// Reserve both original and generated names. An explicit "wall2" can
/// otherwise collide with the second occurrence of "wall" in either order.
pub(crate) fn unique_name(
    base: String,
    used: &mut indexmap::IndexMap<String, usize>,
    separator: &str,
    first: usize,
) -> String {
    if let Some(mut suffix) = used.get(&base).copied() {
        loop {
            let candidate = format!("{base}{separator}{suffix}");
            suffix += 1;
            if !used.contains_key(&candidate) {
                used.insert(base, suffix);
                used.insert(candidate.clone(), first);
                return candidate;
            }
        }
    }
    used.insert(base.clone(), first);
    base
}

/// Names Windows gives to devices. No file can carry one, whatever its extension.
fn is_device_name(lower: &str) -> bool {
    matches!(lower, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|port| {
            lower
                .strip_prefix(port)
                .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
        })
}

/// A file stem that no earlier file has, on a disk that ignores case as well.
/// `used` holds the lowercase stems handed out so far.
pub(crate) fn unique_file_stem(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    let mut stem = base.to_string();
    let mut suffix = 2;
    loop {
        let lower = stem.to_lowercase();
        if !is_device_name(&lower) && used.insert(lower) {
            return stem;
        }
        stem = format!("{base}_{suffix}");
        suffix += 1;
    }
}

/// One `[connection]` line: a signal on `from` wired to a method on `to`.
#[derive(Debug, Clone)]
pub struct Connection {
    pub signal: String,
    /// Node path relative to the scene root.
    pub from: String,
    pub to: String,
    pub method: String,
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub root: Node,
    pub sub_resources: Vec<SubResource>,
    pub connections: Vec<Connection>,
}

/// Godot's YXZ euler order, as a row major basis.
pub fn basis_from_euler_yxz(euler_radians: Vec3) -> [f64; 9] {
    let (sx, cx) = euler_radians.x.sin_cos();
    let (sy, cy) = euler_radians.y.sin_cos();
    let (sz, cz) = euler_radians.z.sin_cos();

    // Y * X * Z, matching Basis::from_euler with EULER_ORDER_YXZ.
    let x = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let y = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let z = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];

    let yx = mul3(&y, &x);
    let m = mul3(&yx, &z);
    [
        m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2],
    ]
}

fn mul3(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            for k in 0..3 {
                out[i][j] += a[i][k] * b[k][j];
            }
        }
    }
    out
}

/// Row major basis scaled along each local axis.
pub fn scale_basis(basis: [f64; 9], scale: Vec3) -> [f64; 9] {
    [
        basis[0] * scale.x,
        basis[1] * scale.y,
        basis[2] * scale.z,
        basis[3] * scale.x,
        basis[4] * scale.y,
        basis[5] * scale.z,
        basis[6] * scale.x,
        basis[7] * scale.y,
        basis[8] * scale.z,
    ]
}

pub const IDENTITY_BASIS: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

#[cfg(test)]
mod tests {
    use super::*;

    struct NoIds;
    impl ResourceIds for NoIds {
        fn ext_id<'a>(&'a self, _ty: &str, path: &'a str) -> &'a str {
            path
        }
    }

    fn render(v: &GdValue) -> String {
        let mut s = String::new();
        v.write(&mut s, &NoIds);
        s
    }

    #[test]
    fn floats_never_lose_their_decimal_point() {
        assert_eq!(format_float(1.0), "1.0");
        assert_eq!(format_float(-0.0), "0.0");
        assert_eq!(format_float(0.5), "0.5");
        assert_eq!(format_float(1.0 / 3.0), "0.333333");
    }

    #[test]
    fn floats_read_as_the_standard_formatter_writes_them() {
        let expected = |v: f64| {
            let rounded = (v * 1e6).round() / 1e6;
            let text = format!("{}", if rounded == 0.0 { 0.0 } else { rounded });
            if text.contains('.') {
                text
            } else {
                text + ".0"
            }
        };
        let mut state = 11u64;
        for _ in 0..200_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let size = 10f64.powi((state >> 40) as i32 % 20 - 8);
            let v = ((state >> 12) as f64 / (1u64 << 51) as f64 - 1.0) * size;
            assert_eq!(format_float(v), expected(v), "{v:e}");
        }
        for v in [
            0.0,
            -0.0,
            4e-7,
            5e-7,
            -4e-7,
            0.1,
            99.999_999_6,
            999_999_999.999_999,
            1e9,
            -1e9,
            1e15,
            1e300,
        ] {
            assert_eq!(format_float(v), expected(v), "{v:e}");
        }
    }

    #[test]
    fn values_render_the_way_godot_writes_them() {
        assert_eq!(
            render(&GdValue::Vec3(Vec3::new(1.0, 2.0, 3.0))),
            "Vector3(1.0, 2.0, 3.0)"
        );
        assert_eq!(
            render(&GdValue::Color(1.0, 0.5, 0.0, 1.0)),
            "Color(1.0, 0.5, 0.0, 1.0)"
        );
        assert_eq!(render(&GdValue::Bool(true)), "true");
        assert_eq!(render(&GdValue::Str("a\"b".into())), "\"a\\\"b\"");
        assert_eq!(
            render(&GdValue::PackedVec3(vec![Vec3::ZERO, Vec3::X])),
            "PackedVector3Array(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)"
        );
    }

    #[test]
    fn packed_int_arrays_render_flat() {
        assert_eq!(
            render(&GdValue::PackedInt32(vec![0, 1, 2])),
            "PackedInt32Array(0, 1, 2)"
        );
        assert_eq!(render(&GdValue::PackedInt32(vec![])), "PackedInt32Array()");
    }

    #[test]
    fn a_quarter_turn_around_y_gives_the_basis_godot_stores() {
        let b = basis_from_euler_yxz(Vec3::new(0.0, std::f64::consts::FRAC_PI_2, 0.0));
        // Row 0 is (cos, 0, sin), which is what a .tscn shows for a 90 degree yaw.
        assert!((b[0] - 0.0).abs() < 1e-12);
        assert!((b[2] - 1.0).abs() < 1e-12);
        assert!((b[6] + 1.0).abs() < 1e-12);
        assert!((b[8] - 0.0).abs() < 1e-12);
    }

    #[test]
    fn identity_euler_is_the_identity_basis() {
        let b = basis_from_euler_yxz(Vec3::ZERO);
        for (a, e) in b.iter().zip(IDENTITY_BASIS.iter()) {
            assert!((a - e).abs() < 1e-15);
        }
    }

    #[test]
    fn explicit_suffixes_do_not_collide_with_generated_names() {
        let mut root = Node::new("root", "Node3D");
        for name in ["wall", "wall2", "wall", "wall3"] {
            root.add_child(Node::new(name, "StaticBody3D"));
        }
        root.make_names_unique();
        let names: Vec<_> = root.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["wall", "wall2", "wall3", "wall32"]);
    }

    #[test]
    fn sibling_names_are_made_unique() {
        let mut root = Node::new("root", "Node3D");
        root.add_child(Node::new("wall", "StaticBody3D"));
        root.add_child(Node::new("wall", "StaticBody3D"));
        root.add_child(Node::new("wall", "StaticBody3D"));
        root.make_names_unique();
        let names: Vec<&str> = root.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["wall", "wall2", "wall3"]);
    }

    #[test]
    fn file_stems_differ_without_regard_to_case_and_avoid_device_names() {
        let mut used = std::collections::HashSet::new();
        let stems: Vec<_> = ["Door", "door", "door_2", "DOOR", "Aux", "com1", "console"]
            .iter()
            .map(|name| unique_file_stem(name, &mut used))
            .collect();
        assert_eq!(
            stems,
            ["Door", "door_2", "door_2_2", "DOOR_3", "Aux_2", "com1_2", "console"]
        );
    }
}
