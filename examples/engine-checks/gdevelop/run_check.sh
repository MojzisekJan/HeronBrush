#!/bin/bash
# usage: run.sh PROJECT_DIR OUT.png [TRIGGER TARGET [QUERY]]
set -eu
P=$1; OUT=$2
"/Applications/GDevelop 5.app/Contents/MacOS/GDevelop 5" "$P/game.json" --run-command EXPORT_HTML5_EXTERNAL > "$P/cli.log" 2>&1
grep -E 'STATUS|finished|rror' "$P/cli.log" | grep -v 'storage provider' | head -5
B=$P/build
cp "$(dirname "$0")/probe.js" "$B/heron-probe.js"
python3 - "$B/index.html" "${3:-}" "${4:-}" <<'PY'
import sys,re
p,trig,targ=sys.argv[1:4]; s=open(p).read()
if 'heron-probe' not in s:
    if '</body>' not in s: raise SystemExit('Missing body in GDevelop export')
    s=s.replace('</body>','<script>window.__heronTrigger=%r;window.__heronTarget=%r;</script><script src="heron-probe.js"></script></body>'%(trig or '',targ or ''))
s=re.sub(r'(var|const|let)\s+game\s*=\s*new gdjs.RuntimeGame\(([^;]*)\);', lambda m: m.group(0)+' window.__heronGame=game;', s)
open(p,'w').write(s)
PY
grep -q __heronGame "$B/index.html"
exec python3 "$(dirname "$0")/../web_check.py" "$B" "$OUT" 30 "${5:-}"
