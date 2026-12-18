// Keep each triangle once. Spatial octrees duplicate triangles across cells and
// can consume much more memory than the level on broad, nearly planar geometry.
// Three.js still performs the exact triangle/ray/capsule intersection tests.
export function collisionTree(THREE, Octree, group) {
  const tree = new Octree();
  let root = null, order;
  tree.build = function() {
    const triangles = this.triangles;
    order = new Uint32Array(triangles.length);
    // Each triangle participates in several levels. Compute its centroid
    // once, keeping the temporary coordinates out of the retained tree.
    const centers = new Float64Array(triangles.length * 3);
    for(let i=0;i<triangles.length;i++) {
      const t=triangles[i];
      order[i]=i;
      centers[3*i]=(t.a.x+t.b.x+t.c.x)/3;
      centers[3*i+1]=(t.a.y+t.b.y+t.c.y)/3;
      centers[3*i+2]=(t.a.z+t.b.z+t.c.z)/3;
    }
    let nodes = 0, leaves = 0, maxDepth = 0;
    function build(start,end,depth) {
      const box = new THREE.Box3();
      const low = [Infinity,Infinity,Infinity], high = [-Infinity,-Infinity,-Infinity];
      for(let i=start;i<end;i++) {
        const t=triangles[order[i]];
        box.expandByPoint(t.a);box.expandByPoint(t.b);box.expandByPoint(t.c);
        const offset=3*order[i];
        for(let axis=0;axis<3;axis++) {
          const value=centers[offset+axis];
          low[axis]=Math.min(low[axis],value); high[axis]=Math.max(high[axis],value);
        }
      }
      // Pad both sides so a transformed top face cannot round out of the tree.
      box.expandByScalar(1e-5);
      const node={box,start,end};nodes++;maxDepth=Math.max(maxDepth,depth);
      const spans=high.map((value,axis)=>value-low[axis]);
      const axis=spans[1]>spans[0] ? (spans[2]>spans[1]?2:1) : (spans[2]>spans[0]?2:0);
      if(end-start<=16 || depth>=32 || !(spans[axis]>0)) {leaves++;return node;}
      const middle=low[axis]+spans[axis]/2;
      let left=start,right=end-1;
      while(left<=right) {
        const center=centers[3*order[left]+axis];
        if(center<middle) left++;
        else {const swap=order[left];order[left]=order[right];order[right--]=swap;}
      }
      if(left===start || left===end) left=start+Math.floor((end-start)/2);
      node.left=build(start,left,depth+1);node.right=build(left,end,depth+1);
      return node;
    }
    root=triangles.length ? build(0,triangles.length,0) : null;
    this.box=root?.box || new THREE.Box3();
    this.heronStats={triangles:triangles.length,triangleReferences:order.length,nodes,leaves,maxDepth};
    return this;
  };
  function query(intersects, result) {
    if(!root) return;
    const stack=[root];
    while(stack.length) {
      const node=stack.pop();if(!intersects(node.box)) continue;
      if(node.left) {stack.push(node.right,node.left);continue;}
      for(let i=node.start;i<node.end;i++) result.push(tree.triangles[order[i]]);
    }
  }
  tree.getRayTriangles=(ray,result)=>query(box=>ray.intersectsBox(box),result);
  tree.getCapsuleTriangles=(capsule,result)=>query(box=>capsule.intersectsBox(box),result);
  tree.getSphereTriangles=(sphere,result)=>query(box=>sphere.intersectsBox(box),result);
  tree.getBoxTriangles=(bounds,result)=>query(box=>bounds.intersectsBox(box),result);
  const clear=tree.clear;
  tree.clear=function(){root=null;order=undefined;return clear.call(this);};
  return tree.fromGraphNode(group);
}

// Static collider groups contain clones of immutable cached shapes. Only
// their root transforms vary. Compare in order to preserve contact ordering.
export function sameStaticColliders(before, after) {
  if(before.children.length !== after.children.length) return false;
  for(let i=0;i<before.children.length;i++) {
    const a=before.children[i], b=after.children[i];
    if(!a.position.equals(b.position) || !a.quaternion.equals(b.quaternion) || !a.scale.equals(b.scale)
      || a.children.length!==b.children.length) return false;
    for(let j=0;j<a.children.length;j++) {
      if(a.children[j].geometry !== b.children[j].geometry) return false;
    }
  }
  return true;
}
