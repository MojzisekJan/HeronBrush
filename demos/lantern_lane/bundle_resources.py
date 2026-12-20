#!/usr/bin/env python3
"""Refresh the Rust resource list after adding or removing demo support files."""

from pathlib import Path

base = Path(__file__).resolve().parent
root = base.parents[1]


def include(path):
    if not path.is_file() or ".godot" in path.parts or path.suffix in (".import", ".uid"):
        return False
    # The runtime template can also contain local exports of other demos.
    rel = path.relative_to(base).parts
    return rel[:2] != ("godot", "maps") or rel[2] in (
        "lantern_lane",
        "lantern_lane.tscn",
        "lantern_lane_paint",
    )


files = []
for directory in ("textures", "sounds", "definitions", "godot"):
    files.extend(p for p in (base / directory).rglob("*") if include(p))
files.extend(base / name for name in ("README.md", "lantern_lane.fgd", "play.html", "preview.png"))
text = "// Portable demo resources. Regenerate with demos/lantern_lane/bundle_resources.py.\npub const FILES: &[(&str, &[u8])] = &[\n"
for path in sorted(set(files)):
    text += f'    ("lantern_lane/{path.relative_to(base).as_posix()}", include_bytes!("../../../{path.relative_to(root).as_posix()}")),\n'
text += "];\n"
(root / "crates/editor_core/src/sample_resources.rs").write_text(text)
print(f"Bundled {len(files)} support files")
