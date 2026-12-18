#!/usr/bin/env python3
"""Run the real Godot import and tests; GODOT may override the executable."""
from pathlib import Path
import os, subprocess
base = Path(__file__).resolve().parent
godot = os.environ.get("GODOT", "godot")
(base/"evidence").mkdir(exist_ok=True)
for name, args in [("import", ["--editor", "--import"])] + [("verify_"+t, ["--max-fps", "60", "--script", "verify_"+t+".gd"]) for t in ["contract", "demo", "portal", "doors", "damage"]]:
    with (base/"evidence"/(name+".log")).open("w") as log:
        result = subprocess.run([godot, "--headless", "--path", str(base), *args], stdout=log, stderr=subprocess.STDOUT, timeout=120)
    output = (base/"evidence"/(name+".log")).read_text()
    # A Godot script can still print its success marker after a failed resource
    # load. The editor import also attempts to start a local debug server.
    failed = "SCRIPT ERROR:" in output or "UID duplicate detected" in output
    if name != "import":
        failed |= "ALL CHECKS PASSED" not in output or "ERROR:" in output
    if result.returncode or failed:
        raise SystemExit(f"{name} failed: inspect evidence/{name}.log")
    print(name + ": passed")
