"""Both feature-lab tools should report JSON-RPC envelope and tool failures."""
from pathlib import Path
import runpy
import unittest
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[2]


class FeatureRpc(unittest.TestCase):
    def exercise(self, source):
        cls = runpy.run_path(str(ROOT/source))['Editor']
        editor = cls.__new__(cls)
        for response, pattern in [
            ({'error': {'code': -32602, 'message': 'invalid'}}, 'invalid'),
            ({'id': 42}, 'result'),
            ({'result': None}, 'result'),
            ({'result': {'isError': True, 'content': [{'text': 'cannot export'}]}}, 'cannot export')
        ]:
            with self.subTest(response=response):
                editor.rpc = Mock(return_value=response)
                with self.assertRaisesRegex(RuntimeError, 'export: .*'+pattern):
                    editor.call('export')
        editor.rpc = Mock(return_value={'result': {'content': [{'text': 'a'}, {'text': 'b'}]}})
        self.assertEqual(editor.call('export'), 'a\nb')
        editor.rpc = Mock(return_value={'result': {}})
        self.assertEqual(editor.call('export'), '')

    def test_build(self):
        self.exercise('demos/feature_lab/build.py')

    def test_export(self):
        self.exercise('examples/engine-checks/export_feature_lab.py')


if __name__ == '__main__':
    unittest.main()
