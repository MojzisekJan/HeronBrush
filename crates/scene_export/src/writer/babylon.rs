//! A JSON level file, a runtime module and a playable HTML page for Babylon.js.
//!
//! The level file is the three.js one (see [`super::three`]): the neutral level with
//! the collision triangles and hulls folded in, plus a `light` block on each light
//! entity, read from its properties the way the Unity and Unreal importers read them:
//!
//! ```json
//! "light": { "kind": "spot", "color": [1, 0.78, 0.47], "energy": 2.5, "range": 8,
//!            "angle": 30, "shadows": true }
//! ```
//!
//! `kind` is `point`, `spot` or `directional`; `angle` is the spot's half-angle in
//! degrees; a light shines down its entity's local -Z.
//!
//! Babylon.js is left-handed unless told otherwise. `heron_babylon.js` sets the
//! scene's `useRightHandedSystem`, after which Babylon's frame is the level's own:
//! Y up, -Z forward, metres. Nothing is converted, and the glTF loader adds no
//! mirroring root. The runtime loads each `.glb` with Babylon's glTF loader, builds
//! Havok bodies from the inline collision (static, animated for movers, triggers for
//! sensors), plays `_heron_animation`, wires `_heron_trigger` to it, and applies the
//! water, lights, sky and fog. The page embeds the meshes, the sky and the runtime and
//! walks the level with Havok's character controller.

use super::sky::Sky;
use crate::level::{CollisionMesh, Level};
use serde_json::{json, Value};

/// The exact Babylon.js and Havok builds the page loads, from jsDelivr.
pub const BABYLON_VERSION: &str = "9.29.0";
/// See [`BABYLON_VERSION`].
pub const HAVOK_VERSION: &str = "1.3.14";

/// `heron_babylon.js`, the ES module a game imports to load the level.
pub const RUNTIME: &str = include_str!("babylon_runtime.js");

/// The sky panorama the page embeds is small: it lights and backs a playtest, and
/// the exported `sky.hdr` beside the level is the full-size one.
const EMBEDDED_SKY: (u32, u32) = (256, 128);

/// Renders `level` as the JSON described in the module docs.
///
/// `collision` is `LevelResult::collision`, aligned with `level.entities`, as for
/// [`super::three::write`].
pub fn write(level: &Level, collision: &[CollisionMesh]) -> String {
    serde_json::to_string_pretty(&level_data(level, collision)).unwrap_or_default()
}

/// The level and collision geometry including the Babylon.js light descriptors.
pub fn level_data(level: &Level, collision: &[CollisionMesh]) -> Value {
    let mut root = super::three::level_data(level, collision);
    if let Some(entities) = root.get_mut("entities").and_then(Value::as_array_mut) {
        for (entity, json) in level.entities.iter().zip(entities.iter_mut()) {
            if let Some(light) = light(entity) {
                json["light"] = light;
            }
        }
    }
    root
}

/// The `light` block of a light entity, or `None` for anything else.
fn light(entity: &crate::level::Entity) -> Option<Value> {
    let light = super::common_entities::light(entity)?;
    let [r, g, b, _] = light.color;
    let mut block = json!({
        "kind": light.kind.to_ascii_lowercase(),
        "color": [r, g, b],
        "energy": light.energy,
        "range": light.range,
        "shadows": light.shadows,
    });
    if light.kind == "Spot" {
        block["angle"] = json!(light.half_angle);
    }
    Some(block)
}

/// A directly openable playtest page. The meshes, a small sky panorama and the
/// runtime are embedded; Babylon.js and Havok load from jsDelivr.
pub fn write_html(
    level: &Level,
    collision: &[CollisionMesh],
    meshes: &[crate::level::MeshFile],
    sky: Option<&Sky>,
) -> String {
    let mut level_json = super::babylon::level_data(level, collision);
    if let Some(sky) = sky {
        level_json["environment"] = super::three::environment(sky, None);
    }
    write_html_with_data(level, meshes, &level_json, sky, None)
}

/// Use the exported level and optional authored panorama directly in the page.
pub fn write_html_with_data(
    level: &Level,
    meshes: &[crate::level::MeshFile],
    level_json: &Value,
    sky: Option<&Sky>,
    panorama: Option<&[u8]>,
) -> String {
    let sky = panorama.map(crate::encode_base64).or_else(|| {
        let (width, height) = EMBEDDED_SKY;
        Some(crate::encode_base64(&sky?.panorama_hdr(
            width,
            height,
            super::sky::babylon_panorama_direction,
        )))
    });
    let json = super::babylon::page_data(level, meshes, level_json, sky);
    include_str!("babylon_player.html")
        .replace("__BABYLON_VERSION__", BABYLON_VERSION)
        .replace("__HAVOK_VERSION__", HAVOK_VERSION)
        .replace("__RUNTIME__", &inline_module(RUNTIME))
        .replace("__LEVEL_DATA__", &json)
}

pub(super) fn page_data(
    level: &Level,
    meshes: &[crate::level::MeshFile],
    level_json: &Value,
    sky: Option<String>,
) -> String {
    #[derive(serde::Serialize)]
    struct Preview<'a> {
        level: &'a Value,
        meshes: std::collections::BTreeMap<&'a str, String>,
        sky: Option<String>,
    }
    let data = Preview {
        level: level_json,
        meshes: super::three::embedded_meshes(level, meshes, None),
        sky,
    };
    serde_json::to_string(&data)
        .expect("serialized level")
        .replace('<', "\\u003c")
}

/// The runtime module as plain declarations, for a page that inlines it.
pub(super) fn inline_module(module: &str) -> String {
    module
        .lines()
        .map(|line| line.strip_prefix("export ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{Entity, Transform};

    fn level() -> Level {
        Level {
            format: 2,
            generator: "heron_brush".into(),
            name: "arena".into(),
            scale: 32.0,
            textures: vec![],
            entities: vec![
                Entity {
                    name: "lamp".into(),
                    classname: "light_spot".into(),
                    properties: [
                        (
                            "light_color".into(),
                            crate::level::Value::Color([1., 0.5, 0.25, 1.]),
                        ),
                        ("light_energy".into(), crate::level::Value::Float(2.5)),
                        ("spot_range".into(), crate::level::Value::Float(8.)),
                        ("spot_angle".into(), crate::level::Value::Float(30.)),
                    ]
                    .into(),
                    transform: Transform {
                        translation: [1., 2., 3.],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Entity {
                    name: "door".into(),
                    classname: "func_door".into(),
                    solid: true,
                    mesh: Some("arena/door.glb".into()),
                    ..Default::default()
                },
            ],
        }
    }

    fn sky() -> Sky {
        Sky {
            sky: [0.2, 0.4, 0.9],
            horizon: [0.7, 0.75, 0.8],
            ground: [0.3, 0.3, 0.3],
            sun_color: [1.0, 0.95, 0.9],
            sun_intensity: 3.0,
            ambient_intensity: 1.0,
            sun_elevation: 40.0,
            sun_azimuth: 30.0,
            exposure: 1.0,
            fog: None,
        }
    }

    #[test]
    fn a_light_entity_carries_its_light_and_others_do_not() {
        let v: Value = serde_json::from_str(&write(&level(), &[])).expect("level JSON");
        let light = &v["entities"][0]["light"];
        assert_eq!(light["kind"], "spot");
        assert_eq!(light["color"], json!([1.0, 0.5, 0.25]));
        assert_eq!(light["energy"], 2.5);
        assert_eq!(light["range"], 8.0);
        assert_eq!(light["angle"], 30.0);
        assert!(v["entities"][1].get("light").is_none());
        // The rest is the three.js level, unchanged.
        assert_eq!(v["entities"][1]["mesh"], "arena/door.glb");
        assert_eq!(
            v["entities"][0]["transform"]["translation"],
            json!([1.0, 2.0, 3.0])
        );
    }

    #[test]
    fn the_page_embeds_meshes_sky_and_runtime_and_escapes_map_text() {
        let mut level = level();
        level.name = "</script><script>alert(1)</script>".into();
        let meshes = [crate::level::MeshFile {
            file_name: "door.glb".into(),
            bytes: vec![0, 1, 2, 255].into(),
        }];
        let html = write_html(&level, &[], &meshes, Some(&sky()));
        let data = html
            .split("id=\"level-data\" type=\"application/json\">")
            .nth(1)
            .expect("the data element")
            .split("</script>")
            .next()
            .expect("its end");
        assert!(!data.contains('<'));
        let parsed: Value = serde_json::from_str(data).expect("JSON data");
        assert_eq!(parsed["level"]["name"], level.name);
        assert_eq!(
            parsed["meshes"]["arena/door.glb"],
            crate::encode_base64(&meshes[0].bytes.whole())
        );
        let sky = data_encoding::BASE64
            .decode(parsed["sky"].as_str().expect("an embedded sky").as_bytes())
            .expect("base64");
        assert!(sky.starts_with(b"#?RADIANCE"));
        assert!(parsed["level"]["environment"]["to_sun"].is_array());
        // The runtime is inlined as plain declarations, and the versions pinned.
        assert!(html.contains("class HeronAnimation "));
        assert!(!html.contains("export class"));
        assert!(html.contains(&format!("babylonjs@{BABYLON_VERSION}/babylon.js")));
        assert!(html.contains(&format!("@babylonjs/havok@{HAVOK_VERSION}/")));
        assert!(!html.contains("__"), "a placeholder was left in the page");
    }

    #[test]
    fn the_playtest_tests_triggers_along_the_whole_player() {
        // A trigger brush can start above the floor, as the feature lab's does: the
        // player's feet alone would stand under it and never fire it.
        let html = write_html(&level(), &[], &[], None);
        assert!(html.contains("trigger.update(dt, body, animations)"));
        for point in ["feet", "middle", "head"] {
            assert!(html.contains(&format!("['player', {point}]")), "{point}");
        }
    }

    #[test]
    fn the_runtime_module_exports_what_a_game_uses() {
        for name in [
            "export async function loadLevel",
            "export class HeronAnimation ",
            "export class HeronAnimationTrigger",
            "export class HeronWater",
        ] {
            assert!(RUNTIME.contains(name), "{name}");
        }
    }
}
