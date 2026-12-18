#!/usr/bin/env python3
"""Describe the worker artifacts Trunk just built, preserving cache-version identity."""
import json
from pathlib import Path
import sys

from package_hash import sha256_files

root = Path(sys.argv[1])
js = root / 'heron-brush-export-web.js'
wasm = root / 'heron-brush-export-web_bg.wasm'
version = sha256_files([js, wasm, root / 'playtest_worker.mjs', root / 'playtest_protocol.js'])
(root / 'playtest-worker.json').write_text(json.dumps({'format':1, 'version':version, 'js':js.name, 'wasm':wasm.name}, separators=(',', ':')) + '\n')
