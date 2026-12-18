// Injected into an exported build: reports the Heron level's state to the console.
(function () {
  const deadline = Date.now() + 25000;
  const aim = /aim=([-\d.]+),([-\d.]+)/.exec(location.search);
  let current, started, aimed = false, first = true, initial;
  const timer = setInterval(() => {
    try {
      if (Date.now() > deadline) throw Error('timed out waiting for the level');
      const scene = window.__heronGame?.getSceneStack()?.getCurrentScene();
      const level = Object.values(scene?.__heronLevels || {})[0];
      if (!level) return;
      if (level !== current) {
        current = level;
        started = Date.now();
        first = true;
        aimed = false;
        initial = undefined;
      }
      const elapsed = Date.now() - started;
      if (!aimed && aim && elapsed >= 500) {
        gdjs.scene3d.camera.setCameraZ(scene, 2000, '', 0);
        gdjs.scene3d.camera.setCameraRotationX(scene, +aim[2], '', 0);
        gdjs.evtTools.camera.setCameraRotation(scene, +aim[1], '', 0);
        aimed = true;
      }
      if (elapsed < (first ? 3000 : 7000)) return;

      const ball = (scene.getObjects('ProbeBall') || [])[0];
      const target = window.__heronTrigger, mover = window.__heronTarget;
      const entity = level.entities[mover]?.objects?.[0], animation = level.animations[mover];
      const pos = level.entities[target]?.position;
      if ((target || mover) && (!ball || !pos || !entity || !animation)) {
        throw Error('expected a ball, trigger and animated target');
      }
      if (first) {
        first = false;
        const all = scene.getAdhocListOfAllInstances();
        const bodies = all.filter(o => o.getBehavior && o.getBehavior('Physics3D')).map(o => o.getName() + ':' + o.getBehavior('Physics3D').bodyType);
        console.log('HERON objects=' + all.length + ' bodies=' + bodies.join(' '));
        console.log('HERON ball z=' + (ball ? ball.getZ().toFixed(2) : 'none') + ' gameTime=' + scene.getTimeManager().getTimeFromStart());
        if (target) {
          initial = [entity.getX(), entity.getY(), entity.getZ(), entity.getAngle()];
          ball.getVariables().get('HeronActivator').setBoolean(true);
          // Match the runtime's centre-based XY coordinates, in pixels.
          ball.setX(pos[0] * 100 + ball.getX() - ball.getCenterXInScene());
          ball.setY(pos[2] * 100 + ball.getY() - ball.getCenterYInScene());
          ball.setZ(pos[1] * 100 + 2);
          console.log('HERON walker into ' + target + ' playing=' + animation.playing);
        }
        return;
      }
      if (mover) {
        const pose = [entity.getX(), entity.getY(), entity.getZ(), entity.getAngle(), entity.getRotationX(), entity.getRotationY()];
        console.log('HERON ' + mover + ' clip=' + animation.clip.name + ' start=' + JSON.stringify(initial) + ' now=' + JSON.stringify(pose.map(v => +v.toFixed(2))));
      }
      console.log('HERON ball z=' + (ball ? ball.getZ().toFixed(2) : 'none') + ' gameTime=' + scene.getTimeManager().getTimeFromStart());
      console.log('HERON done');
      clearInterval(timer);
    } catch (error) {
      clearInterval(timer);
      console.error('HERON probe failed', error);
    }
  }, 100);
})();
