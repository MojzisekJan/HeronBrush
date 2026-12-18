"""Regression tests for the browser's content-addressed asset format."""
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pack_web_bundle import archive, pack


class WebBundleCheck(unittest.TestCase):
    def test_worker_version_uses_ordered_concatenation(self):
        script = Path(__file__).resolve().parents[1] / "stage-web-worker.py"
        with tempfile.TemporaryDirectory() as directory:
            files = {'heron-brush-export-web.js': b'abc',
                     'heron-brush-export-web_bg.wasm': b'def' * 200000,
                     'playtest_worker.mjs': b'ghi', 'playtest_protocol.js': b'jkl'}
            root = Path(directory)
            for name, data in files.items():
                (root / name).write_bytes(data)
            subprocess.run([sys.executable, "-B", str(script), directory], check=True)
            index = json.loads((root / "playtest-worker.json").read_text())
            self.assertEqual(index['version'], hashlib.sha256(b''.join(files.values())).hexdigest())

    def test_header_offsets_hashes_and_language_partition(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            destination = root / 'bundle'
            files = {'assets/š.map': b'brush' * 100000, 'gamedata/empty': b'',
                     'assets/editor.py': b'not shipped',
                     'crates/heron-brush-web/fonts/main.otf': b'font',
                     'crates/heron-brush-web/fonts/picker/small.otf': b'picker'}
            for relative, data in files.items():
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            pack(root, destination)
            index = json.loads((destination / 'index.json').read_text())
            self.assertEqual(index['format'], 1)
            for record, entries, payload in [
                (index, [['assets/š.map', 0, 500000], ['games/empty', 500000, 0],
                         ['fonts/picker/small.otf', 500000, 6]], b'brush' * 100000 + b'picker'),
                (index['cjk'], [['fonts/main.otf', 0, 4]], b'font'),
            ]:
                manifest = json.dumps(entries, ensure_ascii=False, separators=(',', ':')).encode()
                expected = b'HBW1' + struct.pack('<I', len(manifest)) + manifest + payload
                self.assertEqual(record['sha256'], hashlib.sha256(expected).hexdigest())
                self.assertEqual(record['bytes'], len(expected))
                self.assertEqual((destination / record['file']).read_bytes(), expected)

    def test_size_change_cannot_publish_an_invalid_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / 'source'
            path.write_bytes(b'data')
            source_stat = path.stat()
            original = Path.stat
            for stale_size in (3, 5):
                def stale_stat(self, *args, **kwargs):
                    if self != path:
                        return original(self, *args, **kwargs)
                    return type(source_stat)((*source_stat[:6], stale_size, *source_stat[7:]))
                with patch.object(Path, 'stat', stale_stat):
                    with self.assertRaisesRegex(ValueError, 'during packaging'):
                        archive([('source', path)], root, 'startup')
                self.assertEqual(list(root.iterdir()), [path])


if __name__ == '__main__':
    unittest.main()
