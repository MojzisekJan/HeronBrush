import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import * as THREE from '../../crates/heron-brush-web/vendor/three/build/three.core.js';

const html = await readFile(new URL('../../crates/scene_export/src/writer/three_player.html', import.meta.url), 'utf8');
function section(start, end) {
  const a = html.indexOf(start), b = html.indexOf(end, a);
  assert.ok(a >= 0 && b > a, 'missing Three.js player section ' + start);
  return html.slice(a, b);
}

// Exercise the shipped assembly, cache, update queue and release code. Stub
// rendering and physics, leaving Three's actual mesh and material cloning in place.
async function player(data, loader) {
  const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
  return new AsyncFunction('THREE', 'data', 'loader', `
    const window={}, document={documentElement:{dataset:{}}, getElementById:()=>({})};
    const scene=new THREE.Scene(), renderer={compile(){}}, camera={};
    const createHeronLight=()=>null, snapshot=()=>({}), restoreClocks=()=>{};
    const sameStaticColliders=()=>true, buildCollisionTree=()=>({});
    const applyEnvironment=()=>{}, fitSunShadow=()=>{}, refreshSpawn=()=>{};
    let level=data.level, hasCollision=false, staticWorld, movingWorld, spawnEntity;
    ${section('const models = new Map()', '  fitSunShadow(visuals,')}
    ${section('function resources(graph', '  if(parent!==window)')}
    return {scene,update:window.heronPlaytestUpdate};
  `)(THREE, data, loader);
}

function level(id, x) {
  const entity = {name:'box',mesh:'box.glb',
    transform:{translation:[x,0,0],rotation_yxz:[0,0,0],scale:[1,1,1]}};
  return {level:{name:'map',scale:32,textures:[],entities:[entity]},
    textures:{},meshes:{'box.glb':Buffer.from([id]).toString('base64')}};
}

test('superseding a staged mesh keeps the embedded bitmap of the next visible clone alive', {timeout: 3000}, async () => {
  let started, resume;
  const loading = new Promise(resolve => {started=resolve;});
  const gate = new Promise(resolve => {resume=resolve;});
  const decoded = [];
  const loader = {async parseAsync(buffer) {
    const id = new Uint8Array(buffer)[0];
    decoded.push(id);
    if (id===2) {started(); await gate;}
    // Node has no browser ImageBitmap. Observe close() and Three's dispose event.
    const bitmap = {id, closes:0, disposed:0, close(){this.closes++;}};
    const map = new THREE.Texture(bitmap);
    map.addEventListener('dispose', () => bitmap.disposed++);
    const mesh = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshBasicMaterial({map}));
    return {scene:new THREE.Group().add(mesh)};
  }};
  const {scene,update} = await player(level(1,0), loader);
  const visible = () => scene.children[0].children[0];
  const bitmap = () => visible().children[0].children[0].material.map.image;
  const original = bitmap();
  const b = update(level(2,1));
  await loading;
  const c = update(level(2,2));
  assert.equal(original.closes,0);
  resume();
  await Promise.all([b,c]);
  assert.deepEqual(decoded,[1,2], 'C should reuse the parsed mesh from B');
  assert.equal(visible().position.x,2);
  assert.equal(bitmap().id,2);
  assert.equal(bitmap().closes,0,'C uses a closed bitmap');
  assert.equal(bitmap().disposed,0,'C uses a disposed texture');
  assert.equal(original.closes,1,'A should retire on commit');
  const current = bitmap();
  await update(level(3,3));
  assert.equal(current.closes,1,'the shared bitmap should retire after its last use');
});
