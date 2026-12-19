import runpy
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch


class PortalFrameTest(unittest.TestCase):
    def test_main_finishes_both_previews_after_radial_paint(self):
        modules = {name: Mock() for name in
                   ("redesign_gen", "portal_finish", "asset_radial", "prefabs_gen")}
        script = Path(__file__).with_name("portal_frame_gen.py")
        with patch.dict(sys.modules, modules):
            runpy.run_path(str(script), run_name="__main__")
        editor = modules["prefabs_gen"].Editor.return_value
        modules["asset_radial"].apply.assert_called_once_with("portal_frame", editor)
        self.assertEqual(editor.call.call_args_list, [
            call("open_map", path="assets/portal_frame.map"),
            call("render_preview", path="assets/portal_frame.png", size=1200),
            call("render_preview", path="assets/portal_frame_editor.png", size=800),
        ])
        editor.close.assert_called_once_with()
