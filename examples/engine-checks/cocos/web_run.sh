#!/bin/bash
# usage: web-run.sh BUILD_DIR OUT.png [SECONDS]  -- serves a web build, opens it in an
# isolated Edge window, waits for "HERON done" in the console, screenshots and closes.
set -eu
exec python3 "$(dirname "$0")/../web_check.py" "$@"
