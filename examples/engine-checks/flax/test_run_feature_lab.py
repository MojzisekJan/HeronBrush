"""No Flax or Rust build. Run with python3 -m unittest discover -s examples/engine-checks/flax."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image
import run_feature_lab as lab


class Runner(unittest.TestCase):
    @unittest.skipUnless(os.name == "posix", "uses a small shell command as the editor")
    def test_failed_process_after_success_message(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            export = root / "heron-feature-flax"
            export.mkdir()
            (export / "HeronBrushLevel.cs").write_text("namespace Game.HeronLevel_test\n")
            editor = root / "fake-editor"
            editor.write_text("#!/bin/sh\necho FEATURE_LAB_DONE 0\nexit 17\n")
            editor.chmod(0o755)
            real_run = subprocess.run

            def without_build(args, **kw):
                if args[0] == "cargo":
                    return subprocess.CompletedProcess(args, 0)
                return real_run(args, **kw)

            with patch.dict(os.environ, FLAX_EDITOR=str(editor)), \
                    patch.object(sys, "argv", ["lab", "--root", tmp, "--no-export"]), \
                    patch.object(subprocess, "run", without_build), \
                    patch.object(lab, "compare_extracted_images", return_value=0):
                with self.assertRaises(SystemExit) as stopped:
                    lab.main()
                self.assertEqual(stopped.exception.code, 17)

    def test_each_image_decoded_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            content = Path(tmp)
            for name in ("textures", "feature_lab", "feature_lab_paint"):
                (content / name).mkdir()
            source = content / "feature_lab_paint" / "red.png"
            extracted = content / "feature_lab" / "crate_tex_0.png"
            Image.new("RGB", (4, 4), "red").save(source)
            extracted.write_bytes(source.read_bytes())
            with patch.object(Image, "open", wraps=Image.open) as opened:
                self.assertEqual(lab.compare_extracted_images(content), 0)
                self.assertEqual(opened.call_count, 2)
            Image.new("RGB", (4, 4), "green").save(extracted)
            self.assertEqual(lab.compare_extracted_images(content), 1)


if __name__ == "__main__":
    unittest.main()
