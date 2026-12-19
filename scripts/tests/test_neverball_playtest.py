"""Simulate the Neverball tracker without opening a display or sending real input."""
import contextlib
import io
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import Mock, patch

SCRIPT = Path(__file__).resolve().parents[2]/'demos/neverball_heron/playtest.py'


class Playtest(unittest.TestCase):
    def setUp(self):
        mocks = {name: Mock() for name in ('Xlib', 'Xlib.ext', 'numpy', 'PIL')}
        with patch.dict(sys.modules, mocks), patch.object(sys, 'argv', [str(SCRIPT), 'mock', 'mock']):
            self.api = runpy.run_path(str(SCRIPT))

    def test_drive_distinguishes_timeout_and_releases_keys(self):
        drive = self.api['drive']
        for reached in (False, True):
            with self.subTest(reached=reached), contextlib.redirect_stdout(io.StringIO()):
                self.api['held'].add('Up')
                result = drive(Mock(), 0, 0, lambda tr, rgb: reached, seconds=-1)
                self.assertFalse(self.api['held'])
                self.assertIs(result, reached)

    def test_lift_timeout_does_not_claim_arrival(self):
        main = self.api['main']
        for arrived in (False, True):
            with self.subTest(arrived=arrived):
                output = io.StringIO()
                image = Mock()
                mocks = {name: Mock() for name in ('Tracker', 'servo_lift', 'grab', 'start', 'time')}
                mocks['Tracker'].return_value.x = mocks['Tracker'].return_value.y = 0.0
                mocks['time'].time.return_value = 1.0
                mocks['drive'] = Mock(side_effect=[True] * 4 + [arrived, True])
                mocks['Image'] = image
                with patch.dict(main.__globals__, mocks), contextlib.redirect_stdout(output):
                    main()
                self.assertEqual('lift is in' in output.getvalue(), arrived)
                self.assertEqual(image.fromarray.return_value.save.call_count, 7)


if __name__ == '__main__':
    unittest.main()
