"""Regression checks for the two local asset generators."""
import runpy
import shutil
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory


ASSETS = Path(__file__).resolve().parent


class GeneratorTests(unittest.TestCase):
    def test_icon_candidates_cannot_overwrite_manual_icons(self):
        with TemporaryDirectory() as output:
            root = Path(output)
            script = root / "generate.py"
            shutil.copyfile(ASSETS / "tools/generate.py", script)
            for name in ("shear.svg", "select.svg", "flip-horizontal.svg"):
                (root / name).write_text("hand drawn")
            runpy.run_path(str(script), run_name="__main__")
            for icon in root.glob("*.svg"):
                self.assertEqual(icon.read_text(), "hand drawn")
            self.assertTrue((root / "generated/select.svg").is_file())
            self.assertFalse((root / "generated/shear.svg").exists())

    def test_white_requires_all_three_channels_and_full_opacity(self):
        from PIL import Image
        drop_white = runpy.run_path(str(ASSETS / "engines/sources/generate.py"))["drop_white"]
        white = (255, 255, 255, 255)
        black = (0, 0, 0, 255)
        for corner in [(255, 0, 0, 255), (255, 255, 249, 255), (255, 255, 255, 254)]:
            data = Image.new("RGBA", (2, 1), white)
            data.putpixel((0, 0), corner)
            self.assertIs(drop_white(data), data)
            self.assertEqual(data.getpixel((1, 0)), white)
        data = Image.new("RGBA", (2, 1), white)
        data.putpixel((1, 0), black)
        result = drop_white(data)
        self.assertEqual(result.getpixel((0, 0))[3], 0)
        self.assertEqual(result.getpixel((1, 0)), black)


if __name__ == "__main__":
    unittest.main()
