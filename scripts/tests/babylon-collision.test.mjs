import { readFile } from 'node:fs/promises';
import { strict as assert } from 'node:assert';
import { test } from 'node:test';

const file = new URL('../../crates/scene_export/src/writer/babylon_runtime.js', import.meta.url);
const {loadLevel} = await import('data:text/javascript;base64,' + (await readFile(file)).toString('base64'));

const hull = [0,0,0, 1,0,0, 0,1,0, 0,0,1];

function fixture(fail) {
  const allocations = [], scene = {useRightHandedSystem: true, getPhysicsEngine: () => ({}), meshes: new Set()};
  let hulls = 0;
  class Resource {
    constructor(kind) {
      this.kind = kind;
      this.disposals = 0;
      allocations.push(this);
    }
    dispose() { this.disposals++; }
  }
  const B = {
    Axis: {}, Quaternion: {RotationAxis: () => ({multiply() { return this; }})},
    Vector3: {FromArray: ([x,y,z]) => ({x,y,z})},
    TransformNode: class {
      computeWorldMatrix() { this.absoluteScaling = this.scaling; }
      dispose() {}
    },
    Mesh: class extends Resource {
      constructor(name, scene) { super('mesh'); scene.meshes.add(this); }
      dispose() { super.dispose(); scene.meshes.delete(this); }
    },
    VertexData: class {
      applyToMesh(mesh) {
        if (fail === 'upload') throw new Error(fail);
        mesh.data = this;
      }
    },
    PhysicsShapeConvexHull: class extends Resource {
      constructor(mesh) {
        if (++hulls === 2 && fail === 'second hull') throw new Error(fail);
        super('hull');
        this.positions = mesh.data.positions;
      }
    },
    PhysicsShapeContainer: class extends Resource {
      constructor() { super('container'); this.children = []; }
      addChild(child) { this.children.push(child); }
    },
    PhysicsMotionType: {STATIC: 1},
    PhysicsBody: class extends Resource {
      constructor(node, motion) {
        if (fail === 'body') throw new Error(fail);
        super('body');
        this.motion = motion;
      }
      set shape(shape) {
        if (fail === 'attach') throw new Error(fail);
        this.attached = shape;
      }
      get shape() { return this.attached; }
    },
  };
  const level = {name: 'arena', format: 2, entities: [{
    name: 'solid', collision: {hulls: [hull, hull], sensor: true},
    transform: {translation: [0,0,0], rotation_yxz: [0,0,0], scale: [2,3,4]},
  }]};
  return {scene, allocations, load: () => loadLevel(B, scene, {level}, {sky: false})};
}

for (const [fail, expected] of [
  ['upload', ['mesh']],
  ['second hull', ['mesh', 'hull', 'mesh']],
  ['body', ['mesh', 'hull', 'mesh', 'hull', 'container']],
  ['attach', ['mesh', 'hull', 'mesh', 'hull', 'container', 'body']],
]) {
  test('Babylon releases partial collision resources on failure at ' + fail, async () => {
    const {load, allocations, scene} = fixture(fail);
    await assert.rejects(load(), {message: fail});
    assert.deepEqual(allocations.map(x => x.kind), expected);
    assert.deepEqual(allocations.map(x => x.disposals), expected.map(() => 1));
    assert.equal(scene.meshes.size, 0);
  });
}

test('Babylon keeps a completed compound sensor until level disposal', async () => {
  const {load, allocations, scene} = fixture();
  const level = await load();
  const [body] = level.bodies;
  assert.equal(body, level.entities[0].body);
  assert.equal(body.motion, 1);
  assert.equal(body.shape.isTrigger, true);
  assert.equal(body.shape.children.length, 2);
  assert.deepEqual([...body.shape.children[0].positions], [0,0,0, 2,0,0, 0,3,0, 0,0,4]);
  assert.equal(scene.meshes.size, 0);
  assert.deepEqual(allocations.map(x => x.disposals), [1,0,1,0,0,0]);
  level.dispose();
  level.dispose();
  assert.equal(body.disposals, 1);
  assert.equal(body.shape.disposals, 1);
});
