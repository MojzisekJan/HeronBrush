"""Simulate the bundle switch without building or registering an application."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1]/'replace-macos-app.sh'


class SwitchApp(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = root = Path(temp.name)
        self.source = root/'source/Heron Brush.app'
        self.destination = root/'Applications with spaces'
        self.destination.mkdir()
        self.old = self.destination/'Heron Brush.app'
        self.bundle(self.source, 'new')
        self.bin = root/'bin'
        self.bin.mkdir()

    def bundle(self, path, text):
        exe = path/'Contents/MacOS/heron-brush'
        exe.parent.mkdir(parents=True)
        exe.write_text(text)
        exe.chmod(0o755)
        (path/'Contents/Info.plist').write_text(
            '<key>CFBundleIdentifier</key><string>io.github.mojzisekjan.HeronBrush</string>')

    def switch(self, success, retained=False):
        result = subprocess.run(['sh', str(SCRIPT), str(self.source), str(self.destination)],
                                capture_output=True, text=True,
                                env=dict(os.environ, PATH=str(self.bin)+':'+os.defpath))
        self.assertEqual(result.returncode == 0, success, result.stderr)
        if not retained:
            self.assertEqual(list(self.destination.iterdir()), [self.old])
        return result.stderr

    def fake(self, name, script):
        path = self.bin/name
        path.write_text('#!/bin/sh\n'+script+'\n')
        path.chmod(0o755)

    def test_initial_and_replacement(self):
        self.switch(True)
        (self.source/'Contents/MacOS/heron-brush').write_text('updated')
        self.switch(True)
        self.assertEqual((self.old/'Contents/MacOS/heron-brush').read_text(), 'updated')

    def test_unrelated_or_linked_bundle_is_retained(self):
        self.bundle(self.old, 'unrelated')
        (self.old/'Contents/Info.plist').write_text('different identifier')
        self.switch(False)
        other = self.root/'other'
        self.old.rename(other)
        self.assertEqual((other/'Contents/MacOS/heron-brush').read_text(), 'unrelated')
        self.old.symlink_to(self.source)
        self.switch(False)
        self.assertTrue(self.old.is_symlink())

    def test_failed_or_incomplete_copy(self):
        self.bundle(self.old, 'old')
        for script in ('exit 42', 'mkdir "$3"'):
            self.fake('cp', script)
            self.switch(False)
            self.assertEqual((self.old/'Contents/MacOS/heron-brush').read_text(), 'old')

    def test_failed_switch_restores_previous(self):
        self.bundle(self.old, 'old')
        self.fake('mv', 'case "$1" in */new.app) exit 42;; esac\nexec /bin/mv "$@"')
        self.switch(False)
        self.assertEqual((self.old/'Contents/MacOS/heron-brush').read_text(), 'old')

    def test_failed_rollback_retains_and_reports_previous(self):
        self.bundle(self.old, 'old')
        self.fake('mv', 'case "$1" in */new.app|*/previous.app) exit 42;; esac\nexec /bin/mv "$@"')
        message = self.switch(False, retained=True)
        backup, = self.destination.glob('.heron-install.*/previous.app')
        self.assertIn(str(backup), message)
        self.assertEqual((backup/'Contents/MacOS/heron-brush').read_text(), 'old')


if __name__ == '__main__':
    unittest.main()
