//! Shared static model geometry and content-verified mesh file reuse.
use crate::{
    geometry::{Mesh, SolidGeometry, Surface},
    level::Transform,
    map::Entity,
    math::{self, Vec3},
};
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone)]
pub struct ModelAsset {
    pub surfaces: std::sync::Arc<[Surface]>,
    /// Rotation columns in source map axes, before scale.
    pub rotation: [[f64; 3]; 3],
    pub scale: [f64; 3],
}

/// Keeps collision, animation, custom pivots and mirrored geometry on the baked path.
pub fn apply(
    entity: &Entity,
    geometry: &mut SolidGeometry,
    scale_factor: f64,
) -> Option<Transform> {
    let asset = entity.external_asset.as_ref()?;
    if geometry.mesh.is_empty()
        || !entity.brushes.is_empty()
        || !entity.patches.is_empty()
        || !geometry.concave_triangles.is_empty()
        || !geometry.convex_hulls.is_empty()
        || asset.scale.iter().any(|s| !s.is_finite() || *s <= 0.0)
        || entity.classname().starts_with("func_")
        || entity.classname().starts_with("trigger_")
        || entity
            .properties
            .keys()
            .any(|k| k.starts_with("animation_") || k.starts_with("motion_"))
    {
        return None;
    }
    let c = |p: [f64; 3]| math::to_godot(Vec3::from_array(p));
    let rotation = glam::DMat3::from_cols(
        c(asset.rotation[1]),
        c(asset.rotation[2]),
        c(asset.rotation[0]),
    );
    let (y, x, z) = glam::DQuat::from_mat3(&rotation).to_euler(glam::EulerRot::YXZ);
    let origin = entity.get_vec3("origin").unwrap_or(Vec3::ZERO);
    let mut mesh = Mesh::default();
    // Keep the first material in slot zero, so a single-material model
    // needs no hash table allocation. Other names borrow the source mesh.
    let first = asset.surfaces.first()?.texture.as_str();
    let mut slots = std::collections::HashMap::<&str, usize>::new();
    for incoming in asset.surfaces.iter() {
        let key = incoming.texture.as_str();
        let index = if key == first {
            0
        } else {
            *slots.entry(key).or_insert(mesh.surfaces.len())
        };
        if index == mesh.surfaces.len() {
            mesh.surfaces.push(Surface {
                texture: key.into(),
                vertices: Vec::new(),
                indices: Vec::new(),
            });
        }
        mesh.surfaces[index].append_transformed(incoming, |p| math::to_godot(p) * scale_factor);
    }
    geometry.mesh = mesh;
    geometry.origin = origin;
    Some(Transform {
        translation: (math::to_godot(origin) * scale_factor).to_array(),
        rotation_yxz: [x, y, z],
        scale: c(asset.scale).to_array(),
    })
}

/// Hashes only select candidates; full byte equality decides whether files are shared.
pub fn aliases<'a, B: Hash + Eq + ?Sized + 'a>(
    files: impl Iterator<Item = (&'a str, &'a B)>,
) -> std::collections::HashMap<String, String> {
    use std::collections::HashMap;
    let mut buckets: HashMap<u64, Vec<(&str, &B)>> = HashMap::new();
    let mut aliases = HashMap::new();
    for (name, bytes) in files {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hash);
        let candidates = buckets.entry(hash.finish()).or_default();
        if let Some((original, _)) = candidates.iter().find(|(_, prior)| *prior == bytes) {
            aliases.insert(name.to_owned(), (*original).to_owned());
        } else {
            candidates.push((name, bytes));
        }
    }
    aliases
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collision_animation_and_mirrors_keep_baked_geometry() {
        use crate::geometry::Vertex;
        let surface = Surface {
            texture: "skin".into(),
            vertices: [Vec3::ZERO, Vec3::X, Vec3::Y]
                .map(|position| Vertex {
                    position,
                    normal: Vec3::Z,
                    uv: crate::math::Vec2::ZERO,
                })
                .to_vec(),
            indices: vec![0, 1, 2],
        };
        let mut entity = Entity::default();
        entity.properties.insert("classname".into(), "prop".into());
        entity.external_asset = Some(ModelAsset {
            surfaces: vec![surface.clone()].into(),
            rotation: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            scale: [1.; 3],
        });
        for variant in 0..5 {
            let mut entity = entity.clone();
            let mut geometry = SolidGeometry {
                mesh: Mesh {
                    surfaces: vec![surface.clone()],
                },
                ..Default::default()
            };
            match variant {
                0 => geometry.concave_triangles = vec![Vec3::X, Vec3::Y, Vec3::Z],
                1 => geometry.convex_hulls = vec![vec![Vec3::X, Vec3::Y, Vec3::Z, Vec3::ZERO]],
                2 => {
                    entity
                        .properties
                        .insert("animation_keys".into(), "[]".into());
                }
                3 => entity.external_asset.as_mut().unwrap().scale[0] = -1.,
                _ => geometry.mesh = Mesh::default(),
            }
            let before = geometry.mesh.triangle_count();
            assert!(apply(&entity, &mut geometry, 1.).is_none());
            assert_eq!(geometry.mesh.triangle_count(), before);
        }
    }
    #[test]
    fn material_groups_preserve_first_use_order_and_rebase_each_triangle() {
        let sources: Vec<_> = (0..256)
            .chain((0..256).rev())
            .map(|i| Surface {
                texture: format!("m{i}"),
                vertices: [Vec3::ZERO, Vec3::X, Vec3::Y]
                    .map(|p| crate::geometry::Vertex {
                        position: p + Vec3::Z * i as f64,
                        normal: Vec3::Z,
                        uv: crate::math::Vec2::ONE,
                    })
                    .to_vec(),
                indices: vec![0, 1, 2],
            })
            .collect();
        let mut geometry = SolidGeometry {
            mesh: Mesh {
                surfaces: vec![sources[0].clone()],
            },
            ..Default::default()
        };
        let entity = Entity {
            external_asset: Some(ModelAsset {
                surfaces: sources.into(),
                rotation: glam::DMat3::IDENTITY.to_cols_array_2d(),
                scale: [1.; 3],
            }),
            ..Default::default()
        };
        apply(&entity, &mut geometry, 0.5).unwrap();
        assert_eq!(geometry.mesh.surfaces.len(), 256);
        for (i, s) in geometry.mesh.surfaces.iter().enumerate() {
            assert_eq!(s.texture, format!("m{i}"));
            assert_eq!(s.indices, [0, 1, 2, 3, 4, 5]);
            assert_eq!(s.vertices[4].position, Vec3::new(0., i as f64, 1.) * 0.5);
            assert_eq!(s.vertices[4].normal, Vec3::Y);
            assert_eq!(s.vertices[4].uv, crate::math::Vec2::ONE);
        }
    }

    #[test]
    fn only_identical_file_bytes_are_aliased() {
        let aliases = aliases(
            [
                ("first", b"mesh".as_slice()),
                ("same", b"mesh".as_slice()),
                ("different", b"other".as_slice()),
            ]
            .into_iter(),
        );
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases.get("same").unwrap(), "first");
    }
}
