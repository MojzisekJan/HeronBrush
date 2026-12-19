import { readFile } from 'node:fs/promises';
import { strict as assert } from 'node:assert';
import { test } from 'node:test';

const file = new URL('../../crates/scene_export/src/writer/playcanvas_runtime.js', import.meta.url);
const {loadLevel} = await import('data:text/javascript;base64,' + (await readFile(file)).toString('base64'));

class Entity {
  addChild() {}
  setLocalPosition() {}
  setLocalRotation() {}
  setLocalScale() {}
  destroy() {}
}
class Quat {
  setFromAxisAngle() { return this; }
  mul() { return this; }
}

for (const enabled of [true, false]) {
  test('PlayCanvas water shadow policy with surface_material=' + enabled, async () => {
    const renderer = {castShadows: true, meshInstances: []};
    class Asset {
      resource = {instantiateRenderEntity: () => ({findComponents: () => [renderer]})};
      once() {}
      ready(callback) { this.loaded = callback; }
      unload() {}
    }
    const app = {
      systems: {}, root: new Entity(),
      assets: {add() {}, load(asset) { asset.loaded(); }, remove() {}},
    };
    // water::attach writes a typed string containing the water JSON.
    const water = JSON.stringify({version: 1, volumes: [], surface_material: enabled});
    const level = {name: 'arena', format: 2, entities: [{
      name: 'pool', mesh: 'pool.glb', properties: {_heron_water: {type: 'string', value: water}},
      transform: {translation: [0,0,0], rotation_yxz: [0,0,0], scale: [1,1,1]},
    }]};
    const loaded = await loadLevel({Entity, Asset, Quat, Vec3: {}}, app,
      {level, meshes: {'pool.glb': new Uint8Array()}});
    try { assert.equal(renderer.castShadows, !enabled); }
    finally { loaded.dispose(); }
  });
}
