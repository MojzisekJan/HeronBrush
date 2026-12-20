"""Trace parser tests without a dependency on Heaptrack."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from benchmark_editor_allocations import totals


class AllocationCheck(unittest.TestCase):
    def setUp(self):
        self.table = [f"a {value:x} 11\n".encode() for value in (390017, 29, 390019)]
        self.start, self.event, self.stop = [f"+ {i:x}\n".encode() for i in range(3)]

    def test_only_allocations_between_markers_count(self):
        trace = [self.event, self.start, self.event, b"- 1\n", self.event,
                 self.stop, self.event]
        self.assertEqual(totals(self.table + trace), (2, 58))
        self.assertEqual(totals(self.table + [self.start, self.stop]), (0, 0))

    def test_rejects_bad_boundaries_and_indices(self):
        for trace in ([], [self.stop], [self.start], [self.start, self.start],
                      [self.start, self.stop, self.start], [self.start, b"+ f\n"]):
            with self.subTest(trace=trace), self.assertRaises(ValueError):
                totals(self.table + trace)


if __name__ == "__main__":
    unittest.main()
