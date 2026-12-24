#!/usr/bin/env python3
"""Refresh the portable motion lab resource list after exporting the map."""
from pathlib import Path
base=Path(__file__).resolve().parent
root=base.parents[1]
files=[base/name for name in ('README.md','build.py','motion_lab.fgd','preview.png')]
files.extend(p for p in (base/'godot').rglob('*') if p.is_file() and '.godot' not in p.parts and p.suffix!='.uid' and p.name!='verification.json')
lines=[p.relative_to(root).as_posix() for p in sorted(files)]
(root/'crates/editor_core/bundled/motion_lab.txt').write_text('\n'.join(lines)+'\n')
print(f'Bundled {len(files)} support files')
