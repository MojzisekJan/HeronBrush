"""Small regressions for file checks, no export or game engine required."""
import unittest

import check_feature_lab as lab


def fixture(station):
    level = lab.Level("three", None)
    entity = lab.Entity(station, "func_detail")
    entity.props["targetname"] = ("string", station)
    level.entities.append(entity)
    return level, entity


def faces(missing):
    triangles = []
    for axis in range(3):
        for side in (-1, 1):
            if (axis, side) == missing:
                continue
            def corner(a, b):
                p = [a, b]
                p.insert(axis, side)
                return tuple(p)
            a, b, c, d = corner(-1, -1), corner(-1, 1), corner(1, 1), corner(1, -1)
            triangles.extend([(a, b, c), (a, c, d)])
    return triangles


class Checks(unittest.TestCase):
    def test_clip_width_and_depth(self):
        level, entity = fixture("fl_clip")
        for size in [(2, 3, 2), (1, 3, 2), (2, 3, 4)]:
            with self.subTest(size=size):
                entity.collision = lab.Collision("box", hulls=[[(0, 0, 0), size]])
                self.assertEqual(lab.check_clip(level).status, "PASS" if size == (2, 3, 2) else "FAIL")

    def test_skip_missing_surface(self):
        level, entity = fixture("fl_skip")
        top, side = faces((1, 1)), faces((0, -1))
        for mesh, collision, expected in [(top, top, "PASS"), (top, side, "FAIL"), (side, top, "FAIL")]:
            with self.subTest(render_top=mesh is top, collision_top=collision is top):
                entity.render = [lab.Primitive(None, mesh, None)]
                entity.collision = lab.Collision("trimesh", triangles=collision)
                self.assertEqual(lab.check_skip(level).status, expected)


if __name__ == "__main__":
    unittest.main()
