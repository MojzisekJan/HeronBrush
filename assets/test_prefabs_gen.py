"""No filesystem mutations after an unsuccessful MCP save."""
import io
import json
import sys
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

from prefabs_gen import Editor


def editor_with(*replies):
    editor = Editor.__new__(Editor)
    editor.next_id = 1
    editor.proc = SimpleNamespace(
        stdin=io.StringIO(),
        stdout=io.StringIO("".join(json.dumps(reply) + "\n" for reply in replies)),
    )
    return editor


class SaveTest(unittest.TestCase):
    def setUp(self):
        self.steps = Mock()
        modules = {
            "asset_scale": SimpleNamespace(normalize_editor=self.steps.normalize),
            "asset_materials": SimpleNamespace(apply_file=self.steps.apply),
            "asset_grid": SimpleNamespace(snap_file=self.steps.snap),
            "asset_corners": SimpleNamespace(join_file=self.steps.join),
            "asset_skip": SimpleNamespace(optimize_file=self.steps.optimize),
        }
        self.steps.apply.return_value = False
        replacements = patch.dict(sys.modules, modules)
        replacements.start()
        self.addCleanup(replacements.stop)

    def test_protocol_error_aborts_postprocessing(self):
        editor = editor_with({"id": 1, "error": {"code": -32602, "message": "invalid"}})
        with self.assertRaisesRegex(RuntimeError, "invalid"):
            editor.call("save", path="assets/boat.map")
        self.assertEqual([x[0] for x in self.steps.mock_calls], ["normalize"])

    def test_direct_save_detects_tool_failure(self):
        editor = editor_with({"id": 1, "result": {"isError": True, "content": [{"text": "failed"}]}})
        with self.assertRaisesRegex(RuntimeError, "failed"):
            editor._rpc("tools/call", {"name": "save", "arguments": {"path": "boat.map"}})
        self.assertFalse(self.steps.mock_calls)

    def test_other_ids_are_ignored_and_success_runs_in_order(self):
        editor = editor_with({"id": 99, "error": {"code": -32602}},
                             {"id": 1, "result": {"content": [{"text": "ok"}]}})
        self.assertEqual(editor.call("save", path="assets/boat.map"), "ok")
        self.assertEqual([x[0] for x in self.steps.mock_calls],
                         ["normalize", "apply", "snap", "join", "optimize"])
