#!/usr/bin/env python3
"""Stage the web build's archives using only Python's standard library.

One startup archive holds what every visit needs. The Chinese, Japanese and Korean fonts
(crates/heron-brush-web/fonts) go into a second archive the editor fetches only for those
interface languages; the startup one keeps their small picker faces, so the language list
reads. Both are content-addressed and named in bundle/index.json.
"""
import json
import hashlib
from pathlib import Path
import struct
import sys
import tempfile


def archive(entries_and_paths, destination: Path, stem: str):
    """Stream one HBW1 archive, keeping its directory and one input block in memory."""
    files = list(entries_and_paths)
    entries = []
    offset = 0
    for name, path in files:
        size = path.stat().st_size
        entries.append([name, offset, size])
        offset += size
    manifest = json.dumps(entries, ensure_ascii=False, separators=(',', ':')).encode('utf8')
    header = b'HBW1' + struct.pack('<I', len(manifest)) + manifest
    sha = hashlib.sha256(header)
    with tempfile.TemporaryDirectory(dir=destination) as folder:
        temporary = Path(folder) / 'archive.bin'
        with temporary.open('wb') as output:
            output.write(header)
            for (_, path), (name, _, size) in zip(files, entries):
                with path.open('rb') as source:
                    remaining = size
                    while remaining:
                        block = source.read(min(remaining, 256 * 1024))
                        if not block:
                            raise ValueError(f'File shrank during packaging: {name}')
                        sha.update(block)
                        output.write(block)
                        remaining -= len(block)
                    if source.read(1):
                        raise ValueError(f'File grew during packaging: {name}')
        digest = sha.hexdigest()
        filename = f'{stem}-{digest}.bin'
        temporary.replace(destination / filename)
    return {'file': filename, 'sha256': digest, 'bytes': len(header) + offset}, entries, offset


def pack(root: Path, destination: Path):
    startup = []
    cjk = []
    # fonts/ holds the Chinese, Japanese and Korean faces the browser cannot lend.
    sources = [('assets', root / 'assets'), ('games', root / 'gamedata'), ('fonts', root / 'crates/heron-brush-web/fonts')]
    for prefix, source in sources:
        for path in sorted(source.rglob('*')):
            relative = path.relative_to(source)
            if not path.is_file() or any(part.startswith('.') or part == '__pycache__' for part in relative.parts):
                continue
            if prefix == 'assets' and (path.suffix in {'.py', '.md'} or (len(relative.parts) == 1 and path.suffix == '.png')):
                continue
            item = (f'{prefix}/{relative.as_posix()}', path)
            # The full CJK faces wait for a language that needs them; their licence stays
            # with the picker faces.
            (cjk if prefix == 'fonts' and len(relative.parts) == 1 and path.suffix == '.otf' else startup).append(item)
    destination.mkdir(parents=True, exist_ok=True)
    index, entries, payload = archive(startup, destination, 'startup')
    index['format'] = 1
    index['cjk'], cjk_entries, cjk_payload = archive(cjk, destination, 'cjk')
    # Publish the index last so a reader can never observe a partial JSON file.
    with tempfile.TemporaryDirectory(dir=destination) as folder:
        temporary = Path(folder)
        (temporary / 'files.txt').write_text(''.join(f'{path}\n' for path, _, _ in entries + cjk_entries), encoding='utf8')
        (temporary / 'index.json').write_text(json.dumps(index, separators=(',', ':')) + '\n', encoding='utf8')
        (temporary / 'files.txt').replace(destination / 'files.txt')
        (temporary / 'index.json').replace(destination / 'index.json')
    print(f'Web startup: {len(entries)} files, {payload} payload bytes; CJK fonts: {len(cjk_entries)} files, {cjk_payload} bytes, fetched on demand')


if __name__ == '__main__':
    pack(Path(__file__).resolve().parent.parent, Path(sys.argv[1]))
