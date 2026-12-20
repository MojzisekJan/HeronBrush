#!/usr/bin/env python3
"""Check the serialized Valve brushes, not just the generator's bounding boxes."""

from collections import Counter
from itertools import combinations, product
from copy import copy
from pathlib import Path
from math import sqrt
import re
import sys

EPS = 1e-5
AXES = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
SENSORS = {
    "trigger_multiple",
    "trigger_once",
    "fps_ladder",
    "fps_checkpoint",
    "fps_exit",
    "fps_hurt",
    "fps_sign",
    "fps_water",
}


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def normalized(v):
    size = sqrt(dot(v, v))
    if size < 1e-10:
        return None
    return tuple(x / size for x in v)


def bounds(points):
    return tuple(min(c) for c in zip(*points)), tuple(max(c) for c in zip(*points))


def meet(a, b, c):
    (x, u), (y, v), (z, w) = a, b, c
    yz = cross(y, z)
    det = dot(x, yz)
    if abs(det) < 1e-10:
        return None
    return tuple((u * i + v * j + w * k) / det for i, j, k in zip(yz, cross(z, x), cross(x, y)))


class Brush:
    def __init__(self, number, name, cls, lines, root):
        self.number, self.name, self.cls = number, name, cls
        planes = []
        self.material = ""
        self.faces = []
        for line in lines:
            a, b, c = [tuple(map(float, p.split())) for p in re.findall(r"\( ([^)]*) \)", line)]
            n = normalized(cross(sub(c, a), sub(b, a)))
            assert n is not None, (number, line)
            planes.append((n, dot(a, n)))
            mat = line.split(") ")[3].split()[0]
            self.material = self.material or mat.split("/")[-1]
            if mat not in ("origin", "clip", "skip", "__TB_empty"):
                assert (root / "textures" / (mat + ".png")).is_file(), mat
            u, v = [tuple(map(float, p.split())) for p in re.findall(r"\[ ([^]]*) \]", line)]
            su, sv = map(float, line.split("]")[-1].split()[1:3])
            assert su > 0 and sv > 0 and abs(dot(cross(u, v), n)) > 1e-4, (number, line)
            self.faces.append((mat, n, u, v, su, sv))
        self.planes = planes
        vertices = set()
        for triple in combinations(planes, 3):
            p = meet(*triple)
            if p is not None and all(dot(p, n) - d < EPS for n, d in planes):
                vertices.add(tuple(round(v, 6) for v in p))
        self.points = list(vertices)
        assert len(vertices) >= 4, (number, name, planes)
        self.lo, self.hi = bounds(vertices)
        self.edges = set()
        for n, d in planes:
            face = [p for p in vertices if abs(dot(n, p) - d) < EPS]
            assert len(face) >= 3, (number, n, d)
            for m, k in planes:
                if n < m and sum(abs(dot(m, p) - k) < EPS for p in face) >= 2:
                    self.edges.add(normalized(cross(n, m)))
        self.box = len(planes) == 6 and all(
            n in AXES or tuple(-x for x in n) in AXES for n, _ in planes
        )

    def __repr__(self):
        return f"{self.number}:{self.name}/{self.material} {self.lo}..{self.hi}"


def load(path):
    brushes = []
    for entity in path.read_text().split('\n{\n"classname" ')[1:]:
        cls = entity.split('"')[1]
        name = re.search(r'"targetname" "([^"]+)"', entity)
        props = dict(re.findall(r'^"([^"]+)" "([^"]*)"', entity, re.M))
        for block in re.findall(r"^\{\n((?:\( .*\n)+)\}", entity, re.M):
            brushes.append(
                Brush(len(brushes), name[1] if name else cls, cls, block.splitlines(), path.parent)
            )
            brushes[-1].props = props
    assert len(brushes) == len(re.findall(r"^\{\n\( ", path.read_text(), re.M)), "unparsed brush"
    return brushes


def overlaps(a, b):
    if any(u <= v + EPS for u, v in zip(a.hi, b.lo)) or any(
        u <= v + EPS for u, v in zip(b.hi, a.lo)
    ):
        return False
    if a.box and b.box:
        return True
    # Separating axes for convex polyhedra are face normals or cross products of edges.
    for left, right in ((a, b), (b, a)):
        for n, d in left.planes:
            if all(dot(n, p) >= d - EPS for p in right.points):
                return False
    for u in a.edges:
        for v in b.edges:
            axis = normalized(cross(u, v))
            if axis:
                x = [dot(axis, p) for p in a.points]
                y = [dot(axis, p) for p in b.points]
                if max(x) <= min(y) + EPS or max(y) <= min(x) + EPS:
                    return False
    return True


def intersections(items):
    ordered = sorted(items, key=lambda b: b.lo[0])
    for i, a in enumerate(ordered):
        for j in range(i + 1, len(ordered)):
            b = ordered[j]
            if b.lo[0] >= a.hi[0] - EPS:
                break
            if overlaps(a, b):
                yield a, b


def swept(brush):
    """Exact swept volume for the axis-aligned sliding boxes used in this demo."""
    props = brush.props
    direction = normalized(
        tuple(map(float, props.get("open_direction", props.get("direction", "0 0 1")).split()))
    )
    assert brush.box and sum(x != 0 for x in direction) == 1
    delta = [float(props["travel"]) * x for x in direction]
    out = copy(brush)
    out.lo = tuple(x + min(d, 0) for x, d in zip(brush.lo, delta))
    out.hi = tuple(x + max(d, 0) for x, d in zip(brush.hi, delta))
    out.points = list(product(*zip(out.lo, out.hi)))
    out.planes = [
        (n, max(dot(n, p) for p in out.points))
        for n in AXES + tuple(tuple(-v for v in n) for n in AXES)
    ]
    return out


def check_paving(solids):
    # Compare UVs modulo the 64 px repeat on the street, bridge, towpath and stairs.
    count = 0
    for b in solids:
        for mat, n, u, v, su, sv in b.faces:
            if n != (0, 0, 1) or mat.split("/")[-1] not in (
                "floor_stone_pattern_small",
                "floor_stone_sand_random",
                "floor_stone_pattern",
            ):
                continue
            assert u[:3] == (1, 0, 0) and v[:3] == (0, -1, 0) and su == sv == 1, b
            assert u[3] % 64 == v[3] % 64 == 0, b
            count += 1
    print(count, "aligned horizontal paving faces")
    assert count > 20


def main(path):
    brushes = load(path)
    solids = [b for b in brushes if b.cls not in SENSORS and b.material != "origin"]
    pairs = list(intersections(solids))
    print(len(brushes), "brushes,", len(solids), "solids,", len(pairs), "intersecting solid pairs")
    if pairs:
        print(Counter(tuple(sorted((a.material, b.material))) for a, b in pairs).most_common(20))
    for a, b in pairs:
        print(a, "vs", b)
    if pairs or len(brushes) < 2000:
        raise SystemExit(1)
    check_paving(solids)
    moving = [
        b
        for b in solids
        if b.cls in ("func_door", "fps_key_door", "fps_lift", "func_platform")
        or b.name == "cargo_shuttle"
    ]
    assert len(moving) == 7
    for b in moving:
        path_box = swept(b)
        for other in solids:
            if other is not b:
                assert not overlaps(path_box, other), (b, other)
    print(len(moving), "slide paths clear")


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("lantern_lane.map"))
