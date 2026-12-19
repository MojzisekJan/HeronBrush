"""Model checks must still reject mismatched snapshots and bytes under python -O."""
import contextlib
import io
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch


class ModelWorkflow(unittest.TestCase):
    def exercise(self, issue=None):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root/'models/triangle.glb'
            source.parent.mkdir()
            source.write_bytes(b'original')
            output = root/'import-glb'
            packaged = output/'.heron-brush/models/test/triangle.glb'
            packaged.parent.mkdir(parents=True)
            packaged.write_bytes(b'changed' if issue == 'copy' else source.read_bytes())
            model = {'triangles': 1, 'skin_size': [2, 2]}
            if issue == 'mesh':
                model['triangles'] = 0
            before = {'map': 'start', 'imported_models': []}
            after = {'map': '"_heron_model" ".heron-brush/models/test/triangle.glb"\n"modelscale" "32"',
                     'imported_models': [] if issue == 'missing' else [model], 'selection': 1}
            for name in ('base', 'changed', 'undo', 'redone'):
                data = before if name in ('base', 'undo') else after
                if name == 'undo' and issue == 'undo':
                    data = after
                (output/(name+'.json')).write_text(json.dumps(data))
            script = Path(__file__).with_name('verify_model_import.py')
            argv = [str(script), '--root', str(root), '--case', 'import-glb']
            with patch.object(sys, 'argv', argv), patch('subprocess.run'), \
                 contextlib.redirect_stdout(io.StringIO()):
                runpy.run_path(str(script), run_name='__main__')

    def test_correct_snapshot_and_copy(self):
        self.exercise()

    def test_mismatch_fails(self):
        for issue in ('missing', 'mesh', 'undo', 'copy'):
            with self.subTest(issue=issue), self.assertRaises(AssertionError):
                self.exercise(issue)


if __name__ == '__main__':
    unittest.main()
