#!/bin/bash
# usage: stride-check.sh LEVEL OUT.png [TRIGGER TARGET]
set -eu
OUT=$2
case "$OUT" in /*) ;; *) OUT=$PWD/$OUT ;; esac
export DYLD_FALLBACK_LIBRARY_PATH=/opt/homebrew/lib VK_ICD_FILENAMES=/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json MVK_CONFIG_LOG_LEVEL=0
export HERON_LEVEL=$1 HERON_TRIGGER="${3:-}" HERON_TARGET="${4:-}"
cd "${STRIDE_GAME_BIN:?set STRIDE_GAME_BIN to the game Bin/Linux/Debug folder}"
set -- ./*.Linux
if [ "$#" -ne 1 ] || [ ! -x "$1" ]; then
    echo "Expected exactly one executable ending in .Linux" >&2
    exit 1
fi
LOG=$(mktemp "${TMPDIR:-/tmp}/heron-stride.XXXXXXXX")
echo "Log in $LOG" >&2
"$1" > "$LOG" 2>&1 & P=$!
cleanup() {
    kill "$P" 2>/dev/null || true
    wait "$P" 2>/dev/null || true
}
trap cleanup EXIT
for i in $(seq 120); do
    grep -q 'HERON done' "$LOG" && break
    kill -0 "$P" 2>/dev/null || break
    sleep 0.25
done
grep -E 'HERON|xception' "$LOG" || true
grep -q 'HERON done' "$LOG"
B=$(osascript -e "tell application \"System Events\" to tell (first process whose unix id is $P) to get {position, size} of window 1")
IFS=, read -r x y w h <<< "${B// /}"
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $P) to true" >/dev/null
sleep 0.5
screencapture -x "-R$x,$y,$w,$h" "$OUT"
