// Run with Node 22.15+ using node examples/engine-checks/threejs/verify_example_lifecycle.mjs
// Resolve the same Three.js version as the page from Heron's vendored modules.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {registerHooks} from 'node:module';
import {test} from 'node:test';

const crates = new URL('../../../crates/', import.meta.url);
const vendor = new URL('heron-brush-web/vendor/three/', crates);
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'three') return next(new URL('build/three.module.js', vendor).href, context);
    if (specifier.startsWith('three/addons/')) {
      const file = 'examples/jsm/' + specifier.slice('three/addons/'.length);
      return next(new URL(file, vendor).href, context);
    }
    return next(specifier, context);
  },
});
const THREE = await import('three');
const {GLTFLoader} = await import('three/addons/loaders/GLTFLoader.js');
const {loadLevel} = await import('./src/heron_brushlevel.js');
const {Collider} = await import('./src/collision.js');
const {Player} = await import('./src/player.js');
hooks.deregister();

function record(name, extra = {}) {
  return {
    name, classname: name, properties: {},
    transform: {translation: [0,0,0], rotation_yxz: [0,0,0], scale: [1,1,1]},
    ...extra,
  };
}

function fixture(t, entities, textures = []) {
  const level = {name: 'test', format: 2, entities, textures};
  t.mock.method(globalThis, 'fetch', async () => Response.json(level));
}

test('the three bundled adapters match the exported modules', async () => {
  for (const name of ['animation', 'lights', 'water']) {
    const source = new URL('scene_export/src/writer/three_' + name + '.js', crates);
    const example = new URL('./assets/heron_' + name + '.js', import.meta.url);
    assert.deepEqual(await readFile(example), await readFile(source), name);
  }
});

test('factory setup sees forward targets and cleanup respects project ownership', async t => {
  const water = {version: 1, volumes: []};
  const light = {kind: 'Point', color: [1,1,1], range: 6, energy: 2};
  fixture(t, [record('panel', {light, properties: {
    _heron_water: {value: water},
    sequence: {type: 'array', value: [{value: 2}, {value: 3}]},
  }}), record('target')]);
  const gameLight = new THREE.PointLight();
  let releases = 0, owned = 0, borrowed = 0, updates = 0;
  gameLight.dispose = () => borrowed++;
  const level = await loadLevel('/demo.json', {factories: {
    panel(record, context) {
      assert.deepEqual(record.properties.sequence, [2,3]);
      assert.equal(context.byName.get('target'), context.entities[1]);
      record.object.children[0].dispose = () => owned++;
      record.object.add(gameLight);
      return () => { releases++; };
    },
  }});
  level.waters[0].animate = () => updates++;
  level.advance(0.1, new THREE.Vector3());
  level.dispose();
  level.dispose();
  assert.throws(() => level.advance(0.1, new THREE.Vector3()), /disposed/);
  assert.deepEqual([releases, owned, borrowed, updates], [1,1,0,1]);
  assert.equal(level.root.children.length, 0);
});

test('a later failed factory releases earlier work even when cleanup throws', async t => {
  fixture(t, [record('first'), record('second'), record('last')]);
  const log = [];
  await assert.rejects(loadLevel('/demo.json', {factories: {
    first: () => () => log.push('first'),
    second: () => () => { log.push('second'); throw Error('cleanup'); },
    last: () => { throw Error('load'); },
  }}), error => error instanceof AggregateError && error.errors[0].message === 'load');
  assert.deepEqual(log, ['second', 'first']);
});

test('a rejected mesh waits for later resources and releases each once', async t => {
  const mesh = name => record(name, {mesh: name, surfaces: [{primitive: 0, texture: 'wall'}]});
  fixture(t, [mesh('broken'), mesh('slow'), mesh('slow')], [{name:'wall', image:'wall.png'}]);
  const released = [];
  const track = (asset, name) => {
    asset.addEventListener('dispose', () => released.push(name));
    return asset;
  };
  t.mock.method(THREE.TextureLoader.prototype, 'loadAsync', async () => track(new THREE.Texture(), 'texture'));
  let loads = 0;
  t.mock.method(GLTFLoader.prototype, 'loadAsync', async path => {
    if (path.endsWith('broken')) throw Error('broken mesh');
    loads++;
    await new Promise(resolve => setImmediate(resolve));
    const geometry = track(new THREE.BoxGeometry(), 'geometry');
    const material = track(new THREE.MeshStandardMaterial(), 'material');
    return {scene: new THREE.Group().add(new THREE.Mesh(geometry,material))};
  });
  await assert.rejects(loadLevel('/demo.json'), /broken mesh/);
  assert.equal(loads, 1);
  assert.deepEqual(released.sort(), ['geometry', 'material', 'texture']);
});

test('a shallow penetration still picks the nearest floor and a falling capsule stops', () => {
  const part = y => ({
    object: {}, offset: new THREE.Vector3(0,y,0),
    tris: [-2,0,-2, 0,0,2, 2,0,-2],
  });
  const upper = part(0), lower = part(-0.2);
  const collider = new Collider([upper, lower]);
  assert.equal(collider.floorBelow(new THREE.Vector3(0,-0.01,0), 1), 0);
  assert.equal(collider.support, upper.object);
  const position = new THREE.Vector3(0,0.87,0), velocity = new THREE.Vector3(0,-1,0);
  assert.ok(collider.resolveCapsule(position,0.35,0.9,velocity));
  assert.ok(position.y >= 0.9);
  assert.equal(velocity.y, 0);
});

test('focus loss cancels a pending jump and a disposed player ignores keys', t => {
  const events = new EventTarget();
  const previous = globalThis.addEventListener;
  globalThis.addEventListener = events.addEventListener.bind(events);
  t.after(() => {
    if (previous) globalThis.addEventListener = previous;
    else delete globalThis.addEventListener;
  });
  const player = new Player(null, null, new THREE.Vector3(), 0);
  const jump = () => events.dispatchEvent(Object.assign(new Event('keydown'), {code:'Space'}));
  jump();
  assert.ok(player.wantJump);
  events.dispatchEvent(new Event('blur'));
  assert.equal(player.wantJump, false);
  player.dispose();
  jump();
  assert.equal(player.wantJump, false);
});

test('throwing removal listeners do not prevent asset or sibling cleanup', async t => {
  const light = {kind: 'Point', color: [1,1,1], range: 6, energy: 2};
  fixture(t, [record('first', {light}), record('second')]);
  const level = await loadLevel('/demo.json');
  new THREE.Group().add(level.root);
  const first = level.entities[0].object;
  let released = 0;
  first.children[0].dispose = () => released++;
  level.root.addEventListener('removed', () => { throw Error('root listener'); });
  first.addEventListener('removed', () => { throw Error('child listener'); });
  let caught;
  try { level.dispose(); } catch (error) { caught = error; }
  level.dispose();
  assert.equal(released, 1);
  assert.equal(level.root.parent, null);
  assert.equal(level.root.children.length, 0);
  assert.ok(caught instanceof AggregateError);
  assert.deepEqual(caught.errors.map(e => e.message), ['root listener', 'child listener']);
});
