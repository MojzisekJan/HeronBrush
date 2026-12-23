//! Point and spot lights from light entities, for a renderer that draws them
//! ([`crate::render_scene::SceneLight`]).
//!
//! Reads both dialects a map can speak: the HERON_BRUSH/Godot keys the bundled definitions use
//! (`light_color`, `light_energy`, `omni_range` / `spot_range` in engine units,
//! `omni_attenuation`, `spot_angle`, `spot_angle_attenuation`, `shadow_enabled`) and
//! Quake / Half-Life ones (`light` as brightness and reach in map units, `_color`,
//! `_cone` / `_cone2`, `mangle` / `angles` / `angle` / `pitch`). Where a key is missing
//! the HERON_BRUSH definition's default applies, so a bare `light` looks as it will in the engine.
use geometry_math::vec::Vec3d;
use map_model::node::{self, EntityNode};

use crate::render_scene::{SceneLight, MAP_UNITS_PER_METRE};

/// The sRGB transfer curve undone: light colours are authored as display colours.
fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn number(entity: &EntityNode, key: &str) -> Option<f32> {
    entity
        .property(key)?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn triple(entity: &EntityNode, key: &str) -> Option<[f32; 3]> {
    let mut numbers = entity
        .property(key)?
        .split_whitespace()
        .map(str::parse::<f32>);
    let values = [
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    ];
    values.iter().all(|v| v.is_finite()).then_some(values)
}

/// GoldSrc stores RGB and brightness together; all four components must be valid.
fn half_life_light(entity: &EntityNode) -> Option<[f32; 4]> {
    let mut numbers = entity
        .property("_light")?
        .split_whitespace()
        .map(str::parse::<f32>);
    let values = [
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    ];
    (numbers.next().is_none() && values.iter().all(|v| v.is_finite())).then_some(values)
}

/// The display colour, 0..1: `light_color` is 0..255; `_color` is 0..1 in Quake tools and
/// 0..255 in some tools. Half-Life `_light` stores RGB plus brightness and takes
/// precedence over editor defaults from another game profile.
fn color(entity: &EntityNode, half_life: Option<[f32; 4]>) -> Option<[f32; 3]> {
    if let Some([r, g, b, _]) = half_life {
        return Some([r, g, b].map(|v| (v / 255.).clamp(0., 1.)));
    }

    if let Some(c) = triple(entity, "light_color") {
        return Some(c.map(|v| (v / 255.0).clamp(0.0, 1.0)));
    }
    if let Some(c) = triple(entity, "_color") {
        let scale = if c.iter().any(|v| *v > 1.0) {
            255.0
        } else {
            1.0
        };
        return Some(c.map(|v| (v / scale).clamp(0.0, 1.0)));
    }
    None
}

pub(super) fn marker_color(entity: &EntityNode) -> [f32; 3] {
    // A dark light still needs a readable symbol in the editor.
    color(entity, half_life_light(entity))
        .map_or([1.0, 0.88, 0.48], |rgb| rgb.map(|c| 0.18 + 0.82 * c))
}

/// Which way an entity faces, from Quake's angle keys: pitch down positive, yaw about
/// +Z from +X. `mangle` on a light is yaw, pitch, roll (pitch up positive), as Quake's
/// light tools read it; `angles` is pitch, yaw, roll.
fn facing(entity: &EntityNode) -> Vec3d {
    let (pitch, yaw) = if let Some([yaw, pitch, _]) = triple(entity, "mangle") {
        (-pitch, yaw)
    } else if let Some([pitch, yaw, _]) = triple(entity, "angles") {
        (pitch, yaw)
    } else {
        let pitch = number(entity, "pitch").unwrap_or(0.0);
        match number(entity, "angle") {
            // Quake's special values for straight up and straight down.
            Some(a) if (a + 1.0).abs() < 1e-3 => (-90.0, 0.0),
            Some(a) if (a + 2.0).abs() < 1e-3 => (90.0, 0.0),
            Some(a) => (pitch, a),
            None => (
                if entity.property("pitch").is_some() {
                    pitch
                } else {
                    90.0
                },
                0.0,
            ),
        }
    };
    let (p, y) = (f64::from(pitch).to_radians(), f64::from(yaw).to_radians());
    Vec3d::new(p.cos() * y.cos(), p.cos() * y.sin(), -p.sin())
}

fn spot_settings(entity: &EntityNode, d: Vec3d) -> ([f32; 3], f32, f32) {
    let half_angle = number(entity, "spot_angle")
        .or_else(|| number(entity, "_cone2"))
        .or_else(|| number(entity, "_cone"))
        .unwrap_or(45.0)
        .clamp(0.5, 89.5);
    let exponent = number(entity, "spot_angle_attenuation")
        .unwrap_or(1.0)
        .clamp(0.01, 64.0);

    (
        [d.x() as f32, d.y() as f32, d.z() as f32],
        half_angle.to_radians().cos(),
        exponent,
    )
}

/// The light an entity gives, if it is a point or spot light. Suns and environment
/// lights are not: the view's own sun stands for them.
pub(super) fn light(id: u64, entity: &EntityNode) -> Option<SceneLight> {
    let class = entity.classname()?;
    if !class.get(..5)?.eq_ignore_ascii_case("light") {
        return None;
    }
    let class = if class.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(class.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(class)
    };
    let is_light = class == "light" || class.starts_with("light_");
    if !is_light
        || ["sun", "environment", "directional"]
            .iter()
            .any(|k| class.contains(k))
    {
        return None;
    }
    let position = entity
        .origin()
        .filter(|v| v.v.iter().all(|x| x.is_finite()))?;
    let spot = class.contains("spot");
    let units = MAP_UNITS_PER_METRE as f32;
    // Quake's `light` is a brightness that also says how far the light reaches, in map
    // units (300 is a bright lamp lighting a few metres round it).
    let half_life = half_life_light(entity);
    let quake = half_life
        .map(|c| c[3].max(0.))
        .or_else(|| number(entity, "light"))
        .or_else(|| number(entity, "_light"))
        .filter(|v| *v >= 0.0);
    let range_key = if spot { "spot_range" } else { "omni_range" };
    let godot = half_life.is_none()
        && (entity.property("light_energy").is_some() || entity.property(range_key).is_some());
    let (energy, range) = match (godot, quake) {
        (false, Some(value)) => (value / 100.0, value),
        _ => (
            number(entity, "light_energy").unwrap_or(1.0),
            number(entity, range_key).unwrap_or(5.0) * units,
        ),
    };
    let energy = energy.max(0.0);
    let range = range.max(1.0);
    let attenuation_key = if spot {
        "spot_attenuation"
    } else {
        "omni_attenuation"
    };
    let decay = number(entity, attenuation_key)
        .unwrap_or(1.0)
        .clamp(0.0, 8.0);
    let spot = spot.then(|| spot_settings(entity, facing(entity)));
    // Engines multiply a light's energy by pi so that energy 1 at a metre lights a white
    // wall about as brightly as a sun of energy 1; the view's sun is calibrated the same
    // way, so the two balance as they will in Godot.
    let linear = color(entity, half_life)
        .unwrap_or([1.0; 3])
        .map(|c| to_linear(c) * energy * std::f32::consts::PI);
    if !range.is_finite() || linear.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let shadows = number(entity, "shadow_enabled").is_none_or(|v| v != 0.0);
    Some(SceneLight {
        id,
        position,
        color: linear,
        range,
        decay,
        spot,
        shadows,
    })
}

impl super::Document {
    /// The point and spot lights of the drawn light entities, for a renderer with dynamic
    /// lights. Hidden entities and those on hidden layers give none.
    pub fn scene_lights(&self) -> Vec<SceneLight> {
        let mut lights = Vec::new();
        let mut named = Vec::new();
        let mut aimed = Vec::new();
        node::visit_point_entities(&self.tree.world, |id, entity, layer| {
            if let Some(name) = entity
                .property("targetname")
                .filter(|name| !name.is_empty())
            {
                named.push((name, entity));
            }
            if !self.node_is_drawn(id, layer) {
                return;
            }
            if let Some(light) = light(id.0, entity).filter(|l| l.color.iter().any(|c| *c > 0.0)) {
                if let Some(name) = entity.property("target") {
                    aimed.push((lights.len(), name, entity));
                }
                lights.push(light);
            }
        });
        // Targets may appear later in the file. The first matching name wins. Only the
        // names some light aims at are read: this runs on every step of a drag, and an
        // origin is text.
        let mut targets: std::collections::HashMap<_, _> =
            aimed.iter().map(|(_, name, _)| (*name, None)).collect();
        if !targets.is_empty() {
            for (name, entity) in named {
                if let Some(target @ None) = targets.get_mut(name) {
                    *target = entity.origin();
                }
            }
        }
        for (index, name, entity) in aimed {
            let light = &mut lights[index];
            if let Some(Some(target)) = targets.get(name) {
                let delta = *target - light.position;
                let length = geometry_math::vec::length(delta);
                if length.is_finite() && length > 1e-9 {
                    let d = delta / length;
                    // A targeted Quake light is also a spotlight.
                    light.spot = Some(spot_settings(entity, d));
                }
            }
        }
        lights
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(properties: &[(&str, &str)]) -> EntityNode {
        EntityNode {
            properties: properties
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            children: Vec::new(),
        }
    }

    #[test]
    fn light_targets_use_the_first_name_even_when_it_follows_the_light() {
        let mut doc = crate::document::Document::new(Default::default());
        let source = doc.create_point_entity("LIGHT", Vec3d::new(0., 0., 0.));
        doc.set_entity_property(source, "target", "same");
        for x in [16., -16.] {
            let id = doc.create_point_entity("info_target", Vec3d::new(x, 0., 0.));
            doc.set_entity_property(id, "targetname", "same");
        }
        let lights = doc.scene_lights();
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].spot.unwrap().0, [1., 0., 0.]);
        assert!(light(1, &entity(&[("classname", "light"), ("origin", "NaN 1 2")])).is_none());
        assert!(light(
            1,
            &entity(&[
                ("classname", "light"),
                ("origin", "0 1 2"),
                ("omni_range", "3e38")
            ])
        )
        .is_none());
    }
    #[test]
    fn godot_keys_give_range_in_engine_units_and_a_coloured_light() {
        let l = light(
            1,
            &entity(&[
                ("classname", "light"),
                ("origin", "1 2 3"),
                ("light_color", "255 0 0"),
                ("light_energy", "2"),
                ("omni_range", "6"),
            ]),
        )
        .unwrap();
        assert_eq!(l.range, 6.0 * MAP_UNITS_PER_METRE as f32);
        assert!(l.color[0] > 6.0 && l.color[1] == 0.0);
        assert!(l.spot.is_none() && l.shadows);
    }

    #[test]
    fn quake_light_value_is_brightness_and_reach() {
        let l = light(
            1,
            &entity(&[
                ("classname", "light_torch_small_walltorch"),
                ("origin", "0 0 0"),
                ("light", "200"),
                ("_color", "1 0.5 0.25"),
            ]),
        )
        .unwrap();
        assert_eq!(l.range, 200.0);
        assert!(l.color[0] > l.color[1] && l.color[1] > l.color[2]);
    }

    #[test]
    fn spots_point_where_their_angles_say_and_suns_are_not_lights() {
        let l = light(
            1,
            &entity(&[
                ("classname", "light_spot"),
                ("origin", "0 0 0"),
                ("angles", "90 0 0"),
                ("spot_angle", "30"),
                ("shadow_enabled", "0"),
            ]),
        )
        .unwrap();
        let (d, cutoff, _) = l.spot.unwrap();
        assert!(d[2] < -0.99, "{d:?}");
        assert!((cutoff - 30f32.to_radians().cos()).abs() < 1e-5);
        assert!(!l.shadows);
        assert!(light(
            1,
            &entity(&[("classname", "light_sun"), ("origin", "0 0 0")])
        )
        .is_none());
        assert!(light(
            1,
            &entity(&[("classname", "info_player_start"), ("origin", "0 0 0")])
        )
        .is_none());
    }
}
