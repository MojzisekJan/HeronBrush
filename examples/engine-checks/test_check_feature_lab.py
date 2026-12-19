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
    def test_dirt_rotation_requires_a_grass_reference(self):
        level, entity = fixture("fl_textures")
        entity.render = []
        top = ((0, 1, 0), (0, 1, 1), (1, 1, 0))
        side = ((0, 0, 0), (0, 1, 0), (0, 0, 1))
        for name, (u, v) in lab.TEXTURE_FACES.items():
            material = lab.Material(name)
            material.image = lab.Image(path=lab.SOURCE_TEXTURES / f"{name}.png")
            tri, uv = top, ((0, 0), (u, 0), (0, v))
            if name == "wood":
                tri = side
            if name == "metal":
                tri = [(1, y, z) for _, y, z in side]
                uv = [(s + 0.25, t + 0.125) for s, t in uv]
            entity.render.append(lab.Primitive(material, [tri], [uv]))
        check = lambda: lab.check_textures(level).status
        self.assertEqual(check(), "FAIL")
        grass = lab.Material("grass")
        uv = ((0, 0), (0, 1), (1, 0))
        entity.render.append(lab.Primitive(grass, [side], [uv]))
        self.assertEqual(check(), "FAIL")
        reference = lab.Primitive(grass, [top], None)
        entity.render.append(reference)
        self.assertEqual(check(), "FAIL")
        for mapping, expected in [(uv, "PASS"), ([(0, 0)] * 3, "FAIL"),
                                  ([(0, 0), (1, 0), (0, 1)], "FAIL")]:
            reference.uvs = [mapping]
            self.assertEqual(check(), expected)
        reference.triangles, reference.uvs = [top[::-1]], [uv[::-1]]
        self.assertEqual(check(), "PASS")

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
