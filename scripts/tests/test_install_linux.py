"""Simulate installation under an isolated prefix without starting any process."""
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import install_linux as install


class Installation(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = root = Path(temp.name)
        self.current = root/'prefix/current'
        self.command = root/'bin/heron-brush'
        self.releases = self.current.parent/'releases'
        for name in ('assets/plugins', 'assets/textures', 'target/release', 'bin'):
            (root/name).mkdir(parents=True)
        for name in ('assets/plugins/mock', 'assets/textures/mock', 'assets/a.map',
                     'target/release/heron-brush', 'LICENSE'):
            (root/name).write_text('fixture')
        (root/'Cargo.toml').write_text('[workspace.package]\nversion="1.0.0"\n')

    def install(self, *options, fail=False):
        root = self.root
        def run(args, **kwargs):
            if args[1] == '--mcp':
                return subprocess.CompletedProcess(args, 0, '{"id":2,"result":{"name":"selection-inspector"}}')
            if fail:
                raise RuntimeError('mock desktop failure')
            return subprocess.CompletedProcess(args, 0)

        argv = ['test', '--prefix', str(root/'prefix'), '--bin-dir', str(root/'bin'),
                '--data-dir', str(root/'data'), *options]
        with patch.object(install, 'ROOT', root), patch.object(sys, 'argv', argv), \
             patch.dict(os.environ, XDG_CONFIG_HOME=str(root/'config')), \
             patch.object(install.shutil, 'which', return_value=None), \
             patch.object(subprocess, 'run', side_effect=run), \
             patch.object(subprocess, 'check_output', side_effect=['Heron Brush 1.0.0','a'*40,'']), \
             contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            install.main()
        return self.current.readlink()

    def test_only_verified_releases_are_pruned(self):
        valid = self.install()
        for change in ('extra', 'modified', 'build', 'symlink', 'fifo', 'empty', 'broken'):
            old = self.install('--keep-old')
            if change == 'extra':
                (old/'mine').write_text('keep')
            elif change == 'modified':
                (old/'heron-brush').write_text('changed')
            elif change == 'build':
                manifest = old/'BUILD.json'
                data = json.loads(manifest.read_text())
                data['build'] = 'another release'
                manifest.write_text(json.dumps(data))
            elif change == 'symlink':
                (old/'link').symlink_to(self.root)
            elif change == 'fifo':
                os.mkfifo(old/'pipe')
            elif change == 'empty':
                (old/'mine').mkdir()
            else:
                (old/'BUILD.json').write_text('{')
        (self.releases/'unrelated').mkdir()
        (self.releases/'alias').symlink_to(valid)
        keep = set(self.releases.iterdir()) - {valid}
        new = self.install()
        self.assertEqual(set(self.releases.iterdir()), keep | {new})
        self.assertEqual(self.command.resolve(), new/'heron-brush')

    def test_desktop_failure_restores_old_links(self):
        old = self.install()
        self.current.unlink()
        self.current.symlink_to(old.relative_to(self.current.parent))
        self.command.unlink()
        self.command.symlink_to('../prefix/current/heron-brush')
        with self.assertRaisesRegex(RuntimeError, 'mock desktop'):
            self.install(fail=True)
        self.assertEqual(self.current.readlink(), old.relative_to(self.current.parent))
        self.assertEqual(self.command.readlink(), Path('../prefix/current/heron-brush'))
        self.assertTrue(old.is_dir())

    def test_second_link_failure_restores_first(self):
        old = self.install()
        self.command.with_suffix('.new').write_text('occupied')
        with self.assertRaisesRegex(RuntimeError, 'Temporary link'):
            self.install()
        self.assertEqual(self.current.readlink(), old)

    def test_first_install_failure_removes_dangling_links(self):
        with self.assertRaisesRegex(RuntimeError, 'mock desktop'):
            self.install(fail=True)
        self.assertFalse(self.current.is_symlink())
        self.assertFalse(self.command.is_symlink())


if __name__ == '__main__':
    unittest.main()
