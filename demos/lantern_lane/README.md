# Lantern Lane

An editable fantasy canal quarter with Kenney's Retro Textures Fantasy, laid out as a
walking tour of every FPS-kit entity: from a stepped quay through a stone arch to a
market square.

The main carriageway spans 176 map units including two 12-unit gutters.
The bridge continues the same paving and drainage lines. The rear lane spans
152 units. Stairs, a lift, a ladder and a ramp link the promenade to the quay.
The towpath returns via steps at either end of the river.

![Lantern Lane](preview.png)

Open `lantern_lane.map` in Heron Brush; `lantern_lane.fgd` and the `textures` folder
beside it are all it needs, so the folder can be moved anywhere.

## Play

- `godot/project.godot` in Godot, F5: the full tour with gameplay.
- `play.html`: the exported three.js preview, geometry and collision only (its libraries
  load from a CDN).

WASD moves, the mouse looks, Space jumps, Shift runs, F uses and Escape pauses. Signs
along the route explain the stops:

1. Linked portals.
2. Doors: a floor trigger, a button, a use panel, a key and a locked door.
3. Movement: a lift, a shuttle, a bobbing boat, a ladder, a jump pad, a physics crate.
4. A checkpoint, collectibles that open a gate, positional sound.
5. An optional combat lane: a weapon, enemies, a barrel, a damage vent, particles.
6. Solid, walk-through and invisible collision; gradients and PBR paint.
7. The exit.

## Rebuild

```sh
python3 demos/lantern_lane/generate.py
python3 demos/lantern_lane/check_map.py
python3 demos/lantern_lane/export_demo.py
python3 demos/lantern_lane/bundle_resources.py
godot --headless --path demos/lantern_lane/godot --import
godot --headless --path demos/lantern_lane/godot --script res://verify_showcase.gd
```

`generate.py` overwrites the map. `export_demo.py` exports through the editor's MCP
server to three.js, Godot and GLB; `--engines bevy unity` picks other targets.

Credits: textures by Kenney (CC0, `textures/kenney_fantasy/License.txt`); the Godot
runtime is adapted from Kenney's Starter Kit FPS
(`godot/LICENSE-KENNEY.txt`, font licence in `godot/fonts`).
