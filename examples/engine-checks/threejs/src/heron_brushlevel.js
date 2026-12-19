// Reads `arena.heron_brush.json` from `heron_brush export --engine three`: loads a `.glb` per
// solid entity, hangs the level's textures on it, places it at its transform,
// and hands back the scene plus the triangle lists for the collider.

import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";

import {localCollisionTriangles,updateCollisionPart} from "./collision_mesh.js";
import {createHeronLight} from "../assets/heron_lights.js";
import {HeronWater} from "../assets/heron_water.js";
import { HeronAnimation, HeronAnimationTrigger } from "../assets/heron_animation.js";

// Games may pass a predicate to exclude their dynamic bodies from the static collider.
function isBlocking(entity) { return !!entity.collision && !entity.collision.sensor; }

// Flatten a `{type, value}` property map to plain values.
function flattenProps(props) {
  const out = Object.create(null);
  const plain=value=>Array.isArray(value) ? value.map(plain) : value && typeof value === "object" && "value" in value ? plain(value.value) : value;
  for (const [key, p] of Object.entries(props || {})) {
    out[key] = plain(p);
  }
  return out;
}

export async function loadLevel(url, {blocks = isBlocking, factories = {}} = {}) {
  const base = url.slice(0, url.lastIndexOf("/") + 1);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Cannot load ${url}: HTTP ${response.status}`);
  const level = await response.json();
  if(![1,2].includes(level.format))throw new Error(`Unsupported Heron Brush level format ${level.format}`);

  const textures = new Map();
  const surfaces = new Map(level.textures.map(t => [t.name, t.surface]));
  const lights = [];
  const gltf = new GLTFLoader(), models = new Map();
  const root = new THREE.Group();
  root.name = level.name;
  const colliderParts = [];
  const entities = [];
  const animations = new Map(), triggers = [], waters=[];let waterTime=0;
  const ownedGeometry=new Set(), ownedMaterials=new Set(), ownedTextures=new Set(), cleanup=[];
  let disposed=false;

  function dispose() {
    if (disposed) return;
    disposed = true;
    const errors = [];
    function release(action) {
      try { action(); } catch (error) { errors.push(error); }
    }
    for (const action of cleanup.reverse()) release(action);
    release(() => root.removeFromParent());
    // Only the importer owns these objects. A factory can attach other game assets.
    for (const assets of [lights, ownedGeometry, ownedMaterials, ownedTextures]) {
      for (const asset of assets) release(() => asset.dispose());
    }
    // A throwing removed listener must not strand the remaining children.
    for (const child of [...root.children]) release(() => root.remove(child));
    if (errors.length) throw new AggregateError(errors, "Level cleanup failed");
  }

  async function build() {
    const texLoader = new THREE.TextureLoader();

    for (const t of level.textures) {
      if (!t.image) continue;
      const tex = await texLoader.loadAsync(base + t.image);
      tex.wrapS = tex.wrapT = THREE.RepeatWrapping;
      tex.colorSpace = THREE.SRGBColorSpace;
      tex.anisotropy = 4;
      tex.flipY = false;
      if (t.clamp) tex.wrapS = tex.wrapT = THREE.ClampToEdgeWrapping;
      ownedTextures.add(tex);
      textures.set(t.name, tex);
    }

    const jobs = level.entities.map(async (entity, index) => {
      const t = entity.transform;
      const offset = new THREE.Vector3(...t.translation);
      const object = new THREE.Group();
      object.position.copy(offset);
      object.rotation.set(...t.rotation_yxz, "YXZ");
      object.scale.set(...t.scale);
      root.add(object);
      const light = createHeronLight(THREE, entity);
      if (light) { lights.push(light); object.add(light); }
      const properties = flattenProps(entity.properties);
      const water=properties._heron_water?new HeronWater(THREE,properties._heron_water,object):null;if(water)waters.push(water);
      if (blocks(entity)) {
        const local=localCollisionTriangles(entity);
        const part = {local,tris:new Float64Array(local.length), offset: new THREE.Vector3(), object, entity};
        colliderParts.push(part);
      }

      const record = {
        name: entity.name,
        classname: entity.classname,
        solid: entity.solid,
        position: offset,
        rotationYXZ: t.rotation_yxz,
        targets: entity.targets || [],
        tags: entity.tags || [],
        properties,
        object,
      };
      entities[index] = record;

      if (!entity.mesh || !entity.surfaces || entity.surfaces.length === 0) return;

      if (!models.has(entity.mesh)) models.set(entity.mesh,gltf.loadAsync(base + entity.mesh));
      const data = await models.get(entity.mesh);
      const model = data.scene.clone(true);
      // Each `surface` line puts a texture on one glTF primitive.
      const meshes = [];
      model.traverse(object => {
        if (!object.isMesh) return;
        meshes.push(object);
        ownedGeometry.add(object.geometry);
        for (const material of Array.isArray(object.material) ? object.material : [object.material]) {
          if (ownedMaterials.has(material)) continue;
          ownedMaterials.add(material);
          for (const value of Object.values(material)) {
            if (value?.isTexture) ownedTextures.add(value);
          }
        }
      });
      for (const s of entity.surfaces) {
        const m = meshes[s.primitive];
        if (!m) continue;
        const tex = textures.get(s.texture);
        const surface = surfaces.get(s.texture);
        // GLTFLoader already maps normal, metallic/roughness, AO, emission and
        // alpha modes. Clone its material rather than replacing those settings.
        const adapt = original => {
          const material = original.clone();
          if (tex) material.map = tex;
          if (surface) {
            material.roughness = surface[0]; material.metalness = surface[1];
            material.emissive.setRGB(1, 1, 1);
            material.emissiveMap = material.map; material.emissiveIntensity = surface[2];
          }
          if (water) water.material(material);
          ownedMaterials.add(material);
          return material;
        };
        m.material = Array.isArray(m.material) ? m.material.map(adapt) : adapt(m.material);
        m.castShadow = !(water?.data.surface_material);
        m.receiveShadow = true;
      }

      object.add(model);
    });

    // A sibling may still acquire resources after the first rejection.
    const failed = (await Promise.allSettled(jobs)).find(job => job.status === "rejected");
    if (failed) throw failed.reason;
    // All roots exist before project factories run, so forward references work.
    const byName=new Map(entities.map(entity=>[entity.name,entity]));
    for(const record of entities) {
      const key = record.properties.three_factory || record.classname;
      const factory = Object.hasOwn(factories, key) && factories[key];
      if (factory) {
        const release = await factory(record, {root, entities, byName, colliderParts, level});
        if (typeof release === "function") cleanup.push(release);
      }
    }
    for(const record of entities) {
      if(record.properties._heron_animation)animations.set(record.name,new HeronAnimation(THREE,record.properties._heron_animation,record.object));
      if(record.properties._heron_trigger)triggers.push(new HeronAnimationTrigger(record.properties._heron_trigger,record.object));
    }
    root.updateMatrixWorld(true);
    for(const part of colliderParts)updateCollisionPart(part);
  }

  try {
    await build();
  } catch (error) {
    try { dispose(); }
    catch (cleanupError) { throw new AggregateError([error,cleanupError], "Level load and cleanup failed"); }
    throw error;
  }

  return { level, root, entities, colliderParts, animations, triggers, waters, dispose,
    // `height` reaches from the feet to the top of the player, so a trigger volume
    // that starts above the floor still catches a player standing in it.
    advance(dt, feet, height = 0) {
      if (disposed) throw new Error("Cannot advance a disposed level");
      waterTime += dt;
      for (const water of waters) water.animate(waterTime);
      if (triggers.length) {
        const body = [0, 0.5, 1].map(f => ['player', feet.clone().setY(feet.y + height * f)]);
        for (const trigger of triggers) trigger.update(dt, body, animations);
      }
      for (const animation of animations.values()) animation.update(dt);
      root.updateMatrixWorld(true);
      for (const part of colliderParts) {
        updateCollisionPart(part);
      }
    }
  };
}

// Feet position and Y rotation of the first info_player_start, or a sane
// default.
export function findSpawn(entities) {
  for (const e of entities) {
    if (e.classname === "info_player_start") {
      return { feet: e.position.clone(), yaw: e.rotationYXZ[1] };
    }
  }
  return { feet: new THREE.Vector3(0, 3, 0), yaw: 0 };
}
