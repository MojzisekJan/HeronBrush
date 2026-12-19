#!/usr/bin/env python3
"""Run the feature lab's Flax export through the generated importer, headless.

    python3 examples/engine-checks/flax/run_feature_lab.py --root /tmp/feature-runs

Steps: export the feature lab for Flax through the editor (export_feature_lab.py),
write the editor's poses of fl_mover (an editor_core test), make a Flax project
at <root>/heron-flax-feature-project with the export under Content and the
generated scripts plus feature_lab/FeatureLabCheck.cs under Source/Game, then
start the Flax editor with -headless -null -heronfeaturelab. The check imports
the GLBs, builds the level, logs "FEATURE_LAB PASS/FAIL" lines and exits.
With --gpu the editor opens on the display instead, runs the same checks, then
points its viewport at each station and saves what it draws as PNGs in
<root>/flax-feature-shots.

FLAX_EDITOR picks the editor binary (default
~/Downloads/flax/Binaries/Editor/Linux/Development/FlaxEditor).
"""
import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=Path("/tmp"),
                        help="parent folder of heron-feature-flax and the project")
    parser.add_argument("--no-export", action="store_true", help="reuse the existing export")
    parser.add_argument("--gpu", action="store_true",
                        help="run the editor on the display (Vulkan) and save screenshots")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/heron-brush",
                        help="Heron binary used to export the map")
    parser.add_argument("--release", action="store_true", help="use release Rust reference tests")
    args = parser.parse_args()
    root = args.root.resolve()
    editor = Path(os.environ.get("FLAX_EDITOR", "/Applications/FlaxEditor.app/Contents/MacOS/FlaxEditor" if sys.platform == "darwin" else Path.home() / "Downloads/flax/Binaries/Editor/Linux/Development/FlaxEditor"))
    if not args.no_export:
        subprocess.run([sys.executable, str(ROOT / "examples/engine-checks/export_feature_lab.py"),
                        "flax", "--root", str(root), "--binary", str(args.binary.resolve())], check=True)
    export = root / "heron-feature-flax"
    project = root / "heron-flax-feature-project"
    if project.exists():
        shutil.rmtree(project)
    (project / "Content").mkdir(parents=True)
    shutil.copy2(HERE / "flax.flaxproj", project / "flax.flaxproj")
    shutil.copytree(HERE / "Source", project / "Source",
                    ignore=shutil.ignore_patterns("*Check*.cs", "MotionCheck.cs"))
    shutil.copy2(HERE / "Content/GameSettings.json", project / "Content/GameSettings.json")
    shutil.copy2(HERE / "scene-template.json", project / "Content/FeatureLab.scene")
    for item in export.iterdir():
        if item.suffix == ".cs":
            shutil.copy2(item, project / "Source/Game" / item.name)
        elif item.is_dir():
            shutil.copytree(item, project / "Content" / item.name)
        else:
            shutil.copy2(item, project / "Content" / item.name)
    level = (export / "HeronBrushLevel.cs").read_text()
    namespace = next(line[len("namespace "):].strip() for line in level.splitlines()
                     if line.startswith("namespace Game.HeronLevel_"))
    check = (HERE / "feature_lab/FeatureLabCheck.cs").read_text()
    (project / "Source/Game/FeatureLabCheck.cs").write_text(f"using {namespace};\n" + check)

    poses = root / "feature-lab-poses.json"
    subprocess.run(["cargo", "test", "-q", *(["--release"] if args.release else []), "-p", "editor_core", "--lib",
                    "writes_feature_lab_mover_poses_for_engine_checks"], cwd=ROOT, check=True,
                   env=dict(os.environ, HERON_FEATURE_LAB_POSES=str(poses)))
    # Flax writes LastProject.txt under XDG_CONFIG_HOME; keep it out of the person's.
    env = dict(os.environ, HERON_FEATURE_LAB_POSES=str(poses),
               XDG_CONFIG_HOME=str(root / "flax-config"))
    log = root / ("flax-feature-gpu.txt" if args.gpu else "flax-feature-runtime.txt")
    project_arg = project / "flax.flaxproj" if sys.platform == "darwin" else project
    command = [str(editor), "-project", str(project_arg), "-std", "-heronfeaturelab"]
    if not args.gpu:
        command[1:1] = ["-headless", "-null", "-exit"]
    shots = root / "flax-feature-shots"
    if args.gpu:
        shutil.rmtree(shots, ignore_errors=True)
        shots.mkdir()
        env["HERON_FEATURE_LAB_SHOTS"] = str(shots)
    # The macOS launcher parses argv[1] as the complete engine command line.
    if sys.platform == "darwin":
        command = [command[0], " ".join(
            '"' + argument.replace("\\", "\\\\").replace('"', '\\"') + '"'
            if argument == str(project_arg) or any(c.isspace() for c in argument) else argument
            for argument in command[1:])]
    # Give the editor a bounded wait even if compilation stalls or it
    # stops logging. subprocess.run kills and waits on timeout.
    with log.open("wb") as out:
        status = subprocess.run(command, stdout=out, stderr=subprocess.STDOUT,
                                env=env, timeout=900).returncode
    lines = [line for line in log.read_text(errors="replace").splitlines() if "FEATURE_LAB" in line]
    print("\n".join(lines))
    print(f"Flax editor status {status}; log {log}")
    failures = compare_extracted_images(project / "Content")
    if status or failures or not any("FEATURE_LAB_DONE 0" in line for line in lines):
        sys.exit(status or 1)


def compare_extracted_images(content):
    """Flax's GLB import writes each embedded image as <model>_tex_<n>.png beside the
    model. Each must equal, pixel for pixel, an image the export started from: a
    project texture, a baked paint image or one of the model's maps."""
    from PIL import Image

    def pixels(path):
        with Image.open(path) as image:
            return image.size, image.convert("RGBA").tobytes()

    sources = {}
    paints = {}
    for folder in ["textures", "feature_lab_paint"]:
        for path in sorted((content / folder).glob("*.png")):
            key = pixels(path)
            sources.setdefault(key, path)
            if folder == "feature_lab_paint":
                paints[path.name] = sources[key]
    extracted = sorted((content / "feature_lab").glob("*_tex_*.png"))
    unmatched, matched = [], set()
    for path in extracted:
        name = sources.get(pixels(path))
        if name is None:
            unmatched.append(path.name)
        else:
            matched.add(name)
    ok = extracted and not unmatched
    print(f"{'PASS' if ok else 'FAIL'} extracted images: {len(extracted)} PNGs, "
          f"{len(matched)} distinct sources, unmatched {unmatched}")
    missing = sorted(name for name, source in paints.items() if source not in matched)
    print(f"INFO export images not among Flax's extracted ones: {missing}")
    return 0 if ok else 1


if __name__ == "__main__":
    main()
