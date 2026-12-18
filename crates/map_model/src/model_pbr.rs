//! Core glTF metallic-roughness material data, retained independently of preview images.
use crate::entity_model::Skin;
use std::hash::{Hash, Hasher};

/// A static model's linear factors and original decoded texture images.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelPbr {
    /// Explicit source transparency mode; independent of image pixel values.
    pub alpha_mode: crate::material::Alpha,
    /// Linear alpha threshold for masked materials.
    pub alpha_cutoff: f32,
    /// Render both sides of source triangles.
    pub double_sided: bool,
    /// Linear roughness multiplier.
    pub roughness: f32,
    /// Linear metallic multiplier.
    pub metallic: f32,
    /// Constant KHR_materials_clearcoat strength.
    pub clearcoat: f32,
    /// Constant top-coat perceptual roughness.
    pub coat_roughness: f32,
    /// Constant KHR_materials_anisotropy strength.
    pub anisotropy: f32,
    /// Anisotropy direction rotation in radians.
    pub anisotropy_rotation: f32,
    /// Constant linear RGB of the glTF sheen layer.
    pub sheen_color: [f32; 3],
    /// Perceptual roughness of the sheen layer.
    pub sheen_roughness: f32,
    /// sRGB sheen tint texture.
    pub sheen_color_texture: Option<std::sync::Arc<Skin>>,
    /// Linear sheen roughness stored in alpha.
    pub sheen_roughness_texture: Option<std::sync::Arc<Skin>>,
    /// Fraction of light transmitted through the dielectric surface.
    pub transmission: f32,
    /// Index of refraction for transmission.
    pub ior: f32,
    /// Linear emissive RGB multiplier.
    pub emissive_factor: [f32; 3],
    /// Multiplier of tangent-space normal X and Y.
    pub normal_scale: f32,
    /// Strength of baked occlusion on indirect lighting.
    pub occlusion_strength: f32,
    /// Linear tangent-space normal image.
    pub normal: Option<std::sync::Arc<Skin>>,
    /// Linear roughness G and metallic B image.
    pub metallic_roughness: Option<std::sync::Arc<Skin>>,
    /// Linear occlusion R image.
    pub occlusion: Option<std::sync::Arc<Skin>>,
    /// sRGB emissive image.
    pub emissive: Option<std::sync::Arc<Skin>>,
}
impl Default for ModelPbr {
    fn default() -> Self {
        Self {
            alpha_mode: crate::material::Alpha::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            roughness: 1.,
            metallic: 1.,
            clearcoat: 0.0,
            coat_roughness: 0.0,
            anisotropy: 0.0,
            anisotropy_rotation: 0.0,
            sheen_color: [0.; 3],
            sheen_roughness: 0.,
            sheen_color_texture: None,
            sheen_roughness_texture: None,
            transmission: 0.,
            ior: 1.5,
            emissive_factor: [0.; 3],
            normal_scale: 1.,
            occlusion_strength: 1.,
            normal: None,
            metallic_roughness: None,
            occlusion: None,
            emissive: None,
        }
    }
}
impl Hash for ModelPbr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.alpha_mode.hash(state);
        self.double_sided.hash(state);
        for f in [
            self.alpha_cutoff,
            self.roughness,
            self.metallic,
            self.clearcoat,
            self.coat_roughness,
            self.anisotropy,
            self.anisotropy_rotation,
            self.sheen_roughness,
            self.transmission,
            self.ior,
            self.normal_scale,
            self.occlusion_strength,
        ]
        .into_iter()
        .chain(self.sheen_color)
        .chain(self.emissive_factor)
        {
            // PartialEq considers negative and positive zero equal.
            if f == 0.0 { 0u32 } else { f.to_bits() }.hash(state);
        }
        for map in [
            &self.normal,
            &self.metallic_roughness,
            &self.occlusion,
            &self.emissive,
            &self.sheen_color_texture,
            &self.sheen_roughness_texture,
        ] {
            map.hash(state);
        }
    }
}
/// Pack two images with independent resolutions. Missing or incomplete inputs
/// supply neutral white channels, never the size of the preview.
fn pack_preview(
    first: Option<&Skin>,
    second: Option<&Skin>,
    combine: impl Fn([u8; 4], [u8; 4]) -> [u8; 4],
) -> Skin {
    let a = first.filter(|s| s.has_rgba_pixels());
    let b = second.filter(|s| s.has_rgba_pixels());
    let width = a
        .map_or(1, |s| s.width)
        .max(b.map_or(1, |s| s.width))
        .min(4096);
    let height = a
        .map_or(1, |s| s.height)
        .max(b.map_or(1, |s| s.height))
        .min(4096);
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let sample = |skin: &Skin| {
                let sx = u64::from(x) * u64::from(skin.width) / u64::from(width);
                let sy = u64::from(y) * u64::from(skin.height) / u64::from(height);
                let offset = ((sy * u64::from(skin.width) + sx) * 4) as usize;
                skin.pixels[offset..offset + 4].try_into().unwrap()
            };
            pixels.extend(combine(
                a.map_or([255; 4], sample),
                b.map_or([255; 4], sample),
            ));
        }
    }
    Skin {
        width,
        height,
        pixels,
    }
}

impl ModelPbr {
    /// Packs sRGB tint and linear roughness into one preview texture.
    pub fn preview_sheen(&self) -> Option<Skin> {
        let color = self.sheen_color_texture.as_deref();
        let roughness = self.sheen_roughness_texture.as_deref();
        color.or(roughness)?;
        Some(pack_preview(
            color,
            roughness,
            |[r, g, b, _], [_, _, _, a]| [r, g, b, a],
        ))
    }

    /// Packed preview ORM, sampling both source maps at their own resolution.
    /// Exports retain the original images rather than this preview packing.
    pub fn preview_orm(&self) -> Skin {
        pack_preview(
            self.occlusion.as_deref(),
            self.metallic_roughness.as_deref(),
            |[r, _, _, _], [_, g, b, _]| [r, g, b, 255],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn incomplete_preview_sources_are_neutral_and_do_not_affect_resolution() {
        let valid = Arc::new(Skin {
            width: 2,
            height: 1,
            pixels: vec![1, 2, 3, 4, 5, 6, 7, 8],
        });
        for (width, height) in [(0, 1), (2, 1), (u32::MAX, u32::MAX)] {
            let bad = Arc::new(Skin {
                width,
                height,
                pixels: vec![1, 2, 3, 4],
            });
            assert!(!bad.has_rgba_pixels());
            let model = ModelPbr {
                occlusion: Some(bad.clone()),
                metallic_roughness: Some(valid.clone()),
                sheen_color_texture: Some(valid.clone()),
                sheen_roughness_texture: Some(bad),
                ..Default::default()
            };
            assert_eq!(model.preview_orm().pixels, [255, 2, 3, 255, 255, 6, 7, 255]);
            assert_eq!(
                model.preview_sheen().unwrap().pixels,
                [1, 2, 3, 255, 5, 6, 7, 255]
            );
        }
    }

    #[test]
    fn signed_zero_does_not_change_material_hash() {
        fn hash(pbr: &ModelPbr) -> u64 {
            let mut state = std::collections::hash_map::DefaultHasher::new();
            pbr.hash(&mut state);
            state.finish()
        }
        let a = ModelPbr::default();
        let b = ModelPbr {
            sheen_color: [-0.0; 3],
            transmission: -0.0,
            ..Default::default()
        };
        assert_eq!(a, b);
        assert_eq!(hash(&a), hash(&b));
    }
}
