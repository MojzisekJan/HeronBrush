#!/usr/bin/env python3
"""Regenerate hand-authored waterfront assets, with optional asset names as arguments.

Run python3 assets/waterfront_gen.py from the repository root.
Set HERON_BRUSH to override the default build of the editor.
"""

from pathlib import Path
from itertools import combinations, product, pairwise
from math import gcd
import argparse
import os
import json
import subprocess
import shutil
import asset_skip
import prefabs_gen

ROOT = Path(__file__).resolve().parent
body = []
base = 0


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


PBR = {
    "fur": "82 0 0",
    "oak": "74 0 0",
    "iron": "49 100 0",
    "gold": "36 100 0",
    "glass": "15 0 0",
    "glow": "18 0 120",
    "stone": "88 0 0",
    "water": "12 0 0",
    "paint": "55 0 0",
}
iron = ("263e42", "iron")
teal = ("32625f", "iron")
patina = ("4a7c74", "iron")
gold = ("de9e50", "gold")
amber = ("ffd883", "glow")
lead = ("2b3038", "iron")
bone = ("ffdfa0", "stone")
ochre = ("c38c56", "oak")
walnut = ("854833", "oak")
cedar = ("b5673d", "oak")
honey = ("d38951", "oak")
cream = ("f7e1b5", "paint")
red = ("ad4030", "paint")
rust = ("7f342e", "paint")
shade = ("58656b", "stone")
slate = ("79878b", "stone")
stone = ("b1b1a3", "stone")
sand = ("e4d3b2", "stone")
lake = ("318da0", "water")
foam = ("a2f5ee", "water")
sky = ("73c1c5", "glass")


def snap(n):
    return round(n * 8) / 8


def point(p):
    return "( " + " ".join(f"{v / 8:g}" for v in p) + " )"


def hull(m, pts, *, cut=None):
    """Build outward supporting planes in integer eighths. Valve stores clockwise triples."""
    pts = sorted(set(tuple(round(v * 8) for v in p) for p in pts))

    def face(a, b, c, normal):
        uv = ["[ 0 1 0 0 ] [ 0 0 -1 0 ]", "[ 1 0 0 0 ] [ 0 0 -1 0 ]", "[ 1 0 0 0 ] [ 0 -1 0 0 ]"][
            max(range(3), key=lambda j: abs(normal[j]))
        ]
        return (
            f"{point(a)} {point(b)} {point(c)} __TB_empty {uv} 0 1 1 // heron_brush pbr {PBR[m[1]]}"
        )

    faces = {}
    if cut is not None:
        # Clockwise plane points in eighths. Keep the negative half-space.
        a, b, c = cut
        normal = cross(sub(c, a), sub(b, a))
        assert any(normal)
        plane = dot(normal, a)
        kept = [p for p in pts if dot(normal, p) < plane]
        assert kept and any(dot(normal, p) > plane for p in pts)
    for a, b, c in combinations(pts, 3):
        n = cross(sub(b, a), sub(c, a))
        g = gcd(*n)
        if not g:
            continue
        n = tuple(v // g for v in n)
        d = dot(a, n)
        sides = [dot(p, n) - d for p in pts]
        if max(sides) > 0:
            if min(sides) < 0:
                continue
            n = tuple(-v for v in n)
            d = -d
            b, c = c, b
        if cut is not None and not any(dot(n, p) == d for p in kept):
            continue
        if n in faces:
            continue
        faces[n] = face(a, c, b, n)
    if cut is not None:
        faces[normal] = face(*cut, normal)
    assert len(faces) >= 4, pts
    id_ = base + len(body) + 1
    rgb = " ".join(map(str, bytes.fromhex(m[0])))
    body.append(
        f"// heron_brush id {id_:016x}\n// heron_brush color {rgb}\n// brush {len(body)}\n{{\n"
        + "\n".join(faces.values())
        + "\n}\n"
    )


def box(m, x0, x1, y0, y1, z0, z1):
    hull(m, product((x0, x1), (y0, y1), (z0, z1)))


def prism(m, polygon, z0, z1):
    hull(m, ((x, y, z) for x, y in polygon for z in (z0, z1)))


def across(m, polygon, y0, y1):
    hull(m, ((x, y, z) for x, z in polygon for y in (y0, y1)))


def side(m, polygon, x0, x1):
    hull(m, ((x, y, z) for y, z in polygon for x in (x0, x1)))


def octagon(x, y, r):
    a = snap(0.4142 * r)
    return [
        (x + u, y + v)
        for u, v in [(r, a), (a, r), (-a, r), (-r, a), (-r, -a), (-a, -r), (a, -r), (r, -a)]
    ]


def stack(m, x, y, z0, z1, r, s=None):
    if s is None:
        s = r
    hull(m, [(u, v, z) for z, t in [(z0, r), (z1, s)] for u, v in octagon(x, y, t)])


def ring(m, x, y, z0, z1, r, s):
    a = octagon(x, y, r)
    b = octagon(x, y, s)
    for i in range(8):
        prism(
            m if isinstance(m, tuple) else m[i % len(m)], [a[i - 1], a[i], b[i], b[i - 1]], z0, z1
        )


def strip(m, x1, z1, x2, z2, w, y0, y1):
    across(m, [(x1, z1), (x2, z2), (x2, z2 + w), (x1, z1 + w)], y0, y1)


def street_lamp():
    for m, z, u, r, s in [
        (shade, 0, 3, 6, 6),
        (slate, 3, 6, 6, 5),
        (iron, 6, 8, 5, 5),
        (teal, 8, 20, 4.5, 4),
        (gold, 20, 21, 4.5, 4.5),
        (teal, 21, 25, 4, 2.25),
        (iron, 25, 95, 2.25, 1.875),
        (teal, 95, 98, 2.75, 2.75),
        (gold, 98, 99.5, 2.75, 2.75),
        (teal, 99.5, 117, 2, 2),
        (iron, 117, 120, 2.75, 2.75),
        (gold, 120, 121.5, 2.25, 2.25),
        (teal, 121.5, 124, 3, 1.5),
        (gold, 124, 127, 1.5, 0.5),
    ]:
        stack(m, -12, 0, z, u, r, s)
    box(teal, -10, 15, -1.5, 1.5, 114, 117)
    strip(patina, -10, 102, -4, 108, 3, -1, 1)
    strip(patina, -4, 108, 5, 111, 3, -1, 1)
    across(patina, [(5, 111), (5, 114), (9, 114)], -1, 1)
    for m, z, u, r, s in [
        (gold, 111, 114, 1.375, 1.375),
        (patina, 109, 111, 3, 2),
        (teal, 105, 109, 6.5, 3),
        (gold, 104, 105, 6.5, 6.5),
        (iron, 103, 104, 6, 6),
        (amber, 89, 103, 4.25, 5.75),
        (iron, 87.5, 89, 5, 5),
        (teal, 85, 87.5, 2, 5),
        (gold, 83, 85, 1, 1.5),
    ]:
        stack(m, 12, 0, z, u, r, s)
    for d in (-1, 1):
        for e in (-1, 1):
            hull(
                iron,
                [
                    (12 + d * (r + w), e * (a + offset), z)
                    for z, r, a in [(89, 4.25, 1.375), (103, 5.75, 1.875)]
                    for w, offset in product((0, 0.625), (-0.375, 0.375))
                ],
            )
            hull(
                iron,
                [
                    (12 + d * (a + offset), e * (r + w), z)
                    for z, r, a in [(89, 4.25, 1.375), (103, 5.75, 1.875)]
                    for w, offset in product((0, 0.625), (-0.375, 0.375))
                ],
            )


def bench():
    for s in (-1, 1):
        x = s * 22
        for d in (-1, 1):
            p = 1 + 4 * d
            t = 1 + 6 * d
            side(teal, [(p - 1, 13), (p + 1, 13), (t + 1, 1.25), (t - 1, 1.25)], x - 1.25, x + 1.25)
            box(iron, x - 1.625, x + 1.625, t - 1.5, t + 1.5, 0, 1.25)
        box(iron, x - 1.5, x + 1.5, -5.875, 9.25, 13, 14.75)
        side(
            teal,
            [(-5.875, 14.75), (-4, 14.75), (-5.875, 29.75), (-7.625, 29.75)],
            x - 1.25,
            x + 1.25,
        )
        box(teal, x - 1, x + 1, 5, 6.875, 16.75, 21.5)
        side(teal, [(2, 21.5), (5, 18), (5, 21.5)], x - 0.75, x + 0.75)
        side(
            teal,
            [(-2.875, 21.5), (7.5, 21.5), (9, 22.5), (9, 23.5), (-3.125, 23.5)],
            x - 1.5,
            x + 1.5,
        )
        side(cedar, [(-3.125, 23.5), (9, 23.5), (8.25, 24.5), (-3.25, 24.5)], x - 1.625, x + 1.625)
    for i, m in enumerate((walnut, cedar, honey, cedar)):
        a = -4 + 3.625 * i
        box(m, -28.75, 28.75, a, a + 3.125, 14.75, 16.75)
        for x in (-22, 22):
            if i in (1, 3):
                stack(gold, x, a + 1.5, 16.75, 17, 0.5)

    for m, z0, z1, a, b in [
        (walnut, 16.75, 20.75, -4.25, -4.75),
        (cedar, 21.75, 24.75, -4.875, -5.25),
        (honey, 25.75, 29.75, -5.375, -5.875),
    ]:
        side(m, [(a, z0), (a + 1.875, z0), (b + 1.875, z1), (b, z1)], -28.75, 28.75)
    box(cedar, -28.75, 28.75, -5.875, -4, 29.75, 30.375)
    box(teal, -22.5, 22.5, -1, 1, 11, 13)


def fountain():
    stack(shade, 0, 0, 0, 2, 35.875)
    stack(slate, 0, 0, 2, 5, 35.875, 34)
    stack(stone, 0, 0, 5, 9, 34)
    ring(sand, 0, 0, 9, 12, 35.875, 30)
    stack(lake, 0, 0, 9, 10.5, 30)
    stack(teal, 0, 0, 10.5, 11, 10)
    stack(stone, 0, 0, 11, 13, 9, 7)
    stack(shade, 0, 0, 13, 15, 7)
    stack(sand, 0, 0, 15, 24, 5.75, 4.5)
    stack(gold, 0, 0, 24, 25, 5.5)
    stack(teal, 0, 0, 25, 30, 6, 16)
    stack(patina, 0, 0, 30, 31, 16)
    ring(sand, 0, 0, 31, 32, 16.75, 14)
    stack(lake, 0, 0, 31, 32, 14)
    stack(patina, 0, 0, 32, 37, 4.5, 2)
    stack(gold, 0, 0, 37, 39, 2.5)
    stack(foam, 0, 0, 39, 45, 1.25, 1.5)
    stack(foam, 0, 0, 45, 48, 1.5, 0.75)
    for s in (-1, 1):
        for orientation in (across, side):
            for a, b, w, e, f, thickness in [
                (10, 32, 2, 12, 32, 2),
                (12, 32, 2, 14, 34, 2),
                (14, 34, 2, 18, 33, 2),
            ]:
                orientation(
                    foam,
                    [(s * a, b), (s * a, b + w), (s * e, f + thickness), (s * e, f)],
                    -1.5,
                    1.5,
                )
            orientation(foam, [(s * 18, 33), (s * 18, 35), (s * 21, 31), (s * 19, 30)], -1.5, 1.5)
            orientation(
                ("69d2db", "water"),
                [(s * 19, 30), (s * 21, 31), (s * 23, 11), (s * 21, 11)],
                -1.5,
                1.5,
            )
        for x, y in [(s * 22, 0), (0, s * 22)]:
            stack(foam, x, y, 10.5, 11, 3.75, 3)


def stump():
    mid = [(8, 3), (3, 8), (-3, 8), (-8, 3), (-8, -3), (-3, -8), (3, -8), (8, -3)]
    low = [
        (u * 1.25, v * 1.25)
        for u, v in [(8, 3), (3, 8), (-3, 8), (-8, 3), (-8, -3), (-3, -8), (3, -8), (8, -3)]
    ]
    bark = [("603a2d", "oak"), ("844935", "oak"), ("985736", "oak"), ("714130", "oak")]

    for i in range(8):
        hull(
            bark[(i * 3) % 4],
            [(x, y, z) for z, v in ((0, low), (18, mid)) for x, y in (v[i - 1], v[i], (0, 0))],
        )
        if i % 2 == 0:
            a, b = low[i - 1], low[i]
            u, v = (a[0] + b[0]) / 2, (a[1] + b[1]) / 2
            hull(
                bark[(i + 1) % 4],
                [
                    (*a, 0),
                    (*b, 0),
                    (u * 0.9 + (a[0] - u) * 0.4, v * 0.9 + (a[1] - v) * 0.4, 9),
                    (u * 0.9 + (b[0] - u) * 0.4, v * 0.9 + (b[1] - v) * 0.4, 9),
                    (u * 1.375 + v * 0.175, v * 1.375 - u * 0.175, 0),
                    (u * 1.375 - v * 0.175, v * 1.375 + u * 0.175, 0),
                ],
            )
    hull(walnut, [(x, y, z) for z, c in [(18, mid), (18.375, octagon(0, 0, 7.875))] for x, y in c])
    stack(bone, 0, 0, 18.375, 18.625, 7.375)
    stack(ochre, 0.5, -0.5, 18.625, 18.75, 5.875)
    stack(bone, 0.5, -0.5, 18.75, 18.875, 5.25)
    stack(ochre, 0.875, -0.75, 18.875, 19, 3.625)
    stack(bone, 0.875, -0.75, 19, 19.125, 3)
    stack(ochre, 1, -1, 19.125, 19.25, 1.375)


def boat():
    # Stern to bow, full plank, flare above the waterline
    profile = [(0, 12, 76), (42, -2, 90), (210, -2, 90), (272, 14, 74), (320, 42, 46)]

    def shape(p, delta):
        x, y, v = p
        if x == 320:
            delta = 0
        return [(x, y + delta), (x, v - delta)]

    for p, q in pairwise(profile):
        for m, z, u, t, d in [
            (iron, 0, 10, 14, 5),
            (rust, 10, 15, 5, 0),
            (red, 15, 38, 0, 0),
            (cream, 38, 42, 0, 0),
            (teal, 42, 47, 0, 0),
            (ochre, 47, 49, 0, 0),
        ]:
            hull(
                m, [(x, y, j) for s in (p, q) for j, a in [(z, t), (u, d)] for x, y in shape(s, a)]
            )
        for k in (0, 1):
            prism(iron, [shape(s, inset)[k] for s in (p, q) for inset in (0, 3)], 49, 55)
            prism(cream, [shape(s, inset)[k] for s in (p, q) for inset in (0, 3)], 55, 57)
    for x in (70, 111, 152, 193):
        for y, s in ((-2, -1), (90, 1)):
            across(lead, octagon(x, 27, 7.25), y, y + s * 3)
            across(
                ("599293", "glass"),
                octagon(x, 27, 4.75),
                y + s * 3,
                y + s * (3.75 if s == 1 else 4.625),
            )

    def cabin(x0, x1, y0, y1, z0, z1, a, m):
        prism(
            m,
            [
                (x0, y0 + a),
                (x0 + a, y0),
                (x1 - a, y0),
                (x1, y0 + a),
                (x1, y1 - a),
                (x1 - a, y1),
                (x0 + a, y1),
                (x0, y1 - a),
            ],
            z0,
            z1,
        )

    cabin(26, 125, 11, 77, 49, 72, 8, cream)
    cabin(26, 125, 11, 77, 72, 77, 8, teal)
    cabin(26, 125, 11, 77, 77, 99, 8, ("558993", "glass"))
    for y in (8, 77):
        for x in (34, 60, 85, 110):
            box(cream, x, x + 5, y, y + 3, 77, 99)
    for x in (23, 125):
        for y in (19, 42, 65):
            box(cream, x, x + 3, y, y + 4, 77, 99)
    cabin(20, 131, 5, 83, 99, 103, 10, cream)
    cabin(22, 129, 7, 81, 103, 108, 10, rust)
    cabin(25, 126, 10, 78, 108, 110, 10, red)
    for m, z, u, r in [
        (teal, 110, 114, 14),
        (lead, 114, 123, 10),
        (red, 123, 133, 10),
        (iron, 133, 137, 12),
        (lead, 137, 138, 9),
    ]:
        stack(m, 52, 44, z, u, r)
    stack(iron, 103, 44, 110, 114, 6)
    stack(amber, 103, 44, 114, 123, 4)
    stack(gold, 103, 44, 123, 125, 4)
    for y in (9, 79):
        for x in (146, 174, 212, 246):
            offset = 0 if x < 220 else (9 if y == 9 else -9)
            # Guardrail posts are attached to the deck, inside the coaming.
            box(cream, x - 1.5, x + 1.5, y + offset - 1.5, y + offset + 1.5, 49, 69)
        for x, u, a, b in [(145, 212, 0, 0), (212, 248, 0, 9 if y == 9 else -9)]:
            prism(walnut, [(x, y + a - 2), (x, y + a + 2), (u, y + b - 2), (u, y + b + 2)], 69, 72)
    for m, z, u, r, s in [
        (teal, 49, 56, 9, 9),
        (gold, 56, 59, 8, 8),
        (walnut, 59, 135, 5, 4),
        (gold, 135, 140, 5, 5),
        (walnut, 140, 184, 4, 4),
        (gold, 184, 187.625, 4, 2),
    ]:
        stack(m, 176, 44, z, u, r, s)

    box(ochre, 141, 171, 41.875, 46.125, 135, 140)
    box(ochre, 181, 229, 41.875, 46.125, 135, 140)
    across(red, [(143, 176), (172, 183), (172, 163)], 43.25, 44.75)
    across(iron, [(180, 167), (180, 169), (229, 140), (227, 140)], 43.25, 44.75)
    for x in (206, 243):
        box(walnut, x, x + 27, 28, 60, 49, 65)
        box(honey, x, x + 27, 28, 60, 65, 68)
        for y in (32, 53):
            box(iron, x, x + 27, y, y + 3, 68, 70)
    for y in (77, 8):
        r = octagon(59, 64, 11)
        t = octagon(59, 64, 6)
        for i in range(8):
            across(red if i % 2 else cream, [r[i - 1], r[i], t[i - 1], t[i]], y, y + 3)


def house():
    plaster = ("f0d7ae", "stone")
    timber = ("603e35", "oak")
    tiles = ("c55134", "stone")
    # Masonry footing, plaster, and two gables
    box(shade, -99, 99, -75, 75, 0, 9)
    box(stone, -99, 99, -75, 75, 9, 16)
    box(plaster, -96, 96, -72, 72, 16, 116)
    across(plaster, [(-96, 116), (96, 116), (0, 180)], -72, 72)
    box(slate, -29, 29, 75, 101.625, 0, 5)
    box(stone, -26, 26, 75, 94, 5, 10)
    box(sand, -23, 23, 75, 86, 10, 16)
    for s in (-1, 1):
        # each side runs to 96 units; the front and back beams cap the corners
        for y in (-72, 66):
            box(timber, s * 96, s * 100, y, y + 6, 16, 108)
        box(timber, s * 96, s * 100, -72, 72, 108, 113)
        box(timber, -100, 100, s * 72, s * 76, 108, 113)
        for x in (-100, 94, -24, 18):
            box(timber, x, x + 6, s * 72, s * 76, 16, 108)
        # Ornament in the gables
        box(timber, -60, 60, s * 72, s * 76, 134, 138)
        for t in (-1, 1):
            box(timber, t * 18, t * 23, s * 72, s * 76, 113, 134)
            strip(timber, t * 23, 115, t * 56, 129, 5, s * 72, s * 76)
        across(timber, [(-3, 159), (3, 159), (3, 178), (0, 180), (-3, 178)], s * 72, s * 76)
        across(teal, octagon(0, 149, 10), s * 72, s * 76)
        across(gold, octagon(0, 149, 8), s * 76, s * 77)
        across(sky, octagon(0, 149, 6), s * 77, s * 78)
    # Continuous pitched soffit; the raised tile courses meet the chimney at one slope
    for s in (-1, 1):

        def h(x):
            return snap(180 - x * 2 / 3)

        a = 107.875
        strip(timber, 0, 180, s * 96, 116, 5, -82.875, 82.875)
        strip(timber, s * 96, 116, s * a, h(a), 5, -82.875, 82.875)
        for i, (left, r) in enumerate(pairwise([0, 18, 36, 54, 72, 90, 96, a])):
            m = [red, tiles, ("bd4a33", "stone"), tiles, ("bd4a33", "stone"), tiles, tiles][i]
            across(
                m,
                [
                    (s * left, h(left) + 5),
                    (s * r, h(r) + 5),
                    (s * r, h(r) + 11),
                    (s * left, h(left) + 9),
                ],
                -82.875,
                82.875,
            )
        across(rust, [(0, 189), (s * 6.75, 185.25), (s * 6.75, 191), (0, 194)], -82.875, 82.875)
    across(rust, [(36, 165), (54, 155), (54, 200), (36, 200)], -49, -28)
    box(timber, 34, 56, -51, -26, 200, 203)
    box(tiles, 33, 57, -52, -25, 203, 209)
    box(lead, 36, 54, -49, -28, 209, 211.75)
    # Recessed door panels with a transom and brass pull
    box(teal, -18, 18, 72, 76, 16, 94)
    box(patina, -14, 14, 76, 78, 22, 52)
    box(iron, -14, 14, 76, 78, 57, 88)
    box(amber, -11, 11, 78, 79, 60, 85)
    box(teal, -1.5, 1.5, 79, 80, 60, 85)
    box(teal, -11, 11, 80, 81, 71, 74)
    box(timber, -18, 18, 72, 76, 94, 99)
    box(cedar, -27, 27, 76, 84, 94, 99)
    across(gold, octagon(-14, 54.5, 2.25), 76, 81)

    # Four shuttered windows. Foreground sills have herb planters.
    def window(x, sidewall):
        def panel(m, a, b, c, d, e, f):
            if sidewall:
                box(m, 96 + c, 96 + d, x + a, x + b, e, f)
            else:
                box(m, x + a, x + b, 72 + c, 72 + d, e, f)

        panel(timber, -18, 18, 0, 3, 44, 86)
        panel(sky, -15, 15, 3, 4, 47, 83)
        panel(cream, -1.25, 1.25, 4, 6, 47, 83)
        panel(cream, -15, 15, 6, 7, 67, 69)
        for a, b in [(-27, -18), (18, 27)]:
            panel(teal, a, b, 0, 4, 44, 86)
            for z in [49, 78]:
                panel(patina, a, b, 4, 5, z, z + 3)
        panel(sand, -21, 21, 0, 8 if sidewall else 15, 40, 44)
        if sidewall:
            return
        panel(walnut, -18, 18, 6, 15, 44, 51)
        panel(cedar, -19, 19, 6, 16, 51, 53)
        for off, h in [(-11, 58), (0, 60), (11, 58)]:
            stack(("67864d", "paint") if off else ("3f6b49", "paint"), x + off, 83, 53, h, 5, 4)
            stack(("f68c57" if off else "ffdda3", "paint"), x + off, 83, h, h + 2.5, 2.875, 2)

    for x in (-59, 59):
        window(x, False)
    for y in (-32, 32):
        window(y, True)


def tree_palm():
    rings = [
        (0, 0, 0, 8),
        (2, 0, 24, 7),
        (4, 1, 47, 6.75),
        (8, 2, 70, 6.375),
        (14, 3, 92, 5.75),
        (23, 5, 114, 5.25),
    ]
    for i, ((x, y, z, r), (u, v, w, s)) in enumerate(pairwise(rings)):
        hull(
            [ochre, ("b77e4f", "oak")][i % 2],
            [
                (a, b, c)
                for cx, cy, c, t in [(x, y, z, r), (u, v, w - 2, s)]
                for a, b in octagon(cx, cy, t)
            ],
        )
        stack(("956039", "oak"), u, v, w - 2, w, s + 0.875, s)
    stack(("5e7340", "oak"), 23, 5, 114, 119, 5.25, 6)
    stack(("5e7340", "oak"), 23, 5, 119, 129, 6)
    # Eight radial sectors, each frond folds down from its ridge to both margins.
    hues = ["367b50", "50914b", "2b6847", "78a343", "337b4b", "54963c", "287048", "479642"]
    for i, (dx, dy) in enumerate(
        [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)]
    ):

        def vein(d, z, w, t):
            return [
                (23 + dx * d - dy * q, 5 + dy * d + dx * q, h)
                for q, h in [(0, z), (0, z - t - 1.5), (-w, z - t), (w, z - t)]
            ]

        a = [59.875, 41, 57.75, 36, 58.75, 42, 54.5, 38][i]
        b = 136 - (i * 7 % 8)
        m = (hues[i], "paint")
        radius, w = (4.25, 1.625) if i % 2 else (6, 2.25)
        stem = vein(radius, 124, w, 3.5)
        shoulder = vein(snap(a * 0.42), b, snap(a * 0.15), 4)
        lobe = vein(snap(a * 0.73), b - 6, snap(a * 0.17), 4.5)
        end = vein(a, 98 + (i * 11 % 21), 0, 1)
        hull(m, stem + shoulder)
        hull(m, shoulder + lobe)
        hull(m, lobe + end)
        if i % 2 == 1:
            upper = (["7ba43c", "a1b951", "669341", "86ad48"][i // 2], "paint")
            left = vein(radius, 129, w, 3.5)
            crown = vein(12, 153.25 - i + 1, 4, 3.25)
            hull(upper, left + crown)
            hull(upper, crown + vein(24, 142 - i, 0, 1))


def bridge():
    """Segmental masonry arch with limestone voussoirs and cast-iron balustrades."""
    from math import cos, sin, pi

    ashlar = ("7c8788", "stone")
    cornice = ("c7b9a2", "stone")
    biscuit = ("d1bda0", "stone")
    keystone = ("eab16c", "stone")
    warm = ("eadcc2", "stone")
    cap = ("986039", "oak")
    deep = ("485b62", "stone")
    for s in (-1, 1):
        # The bank-side abutments share a stepped springer with the arch.
        for m, a, b, y, h, H in [
            (deep, 156, 205, 53, 0, 9),
            (slate, 156, 205, 50, 9, 16),
            (cornice, 156, 205, 52, 16, 20),
            (ashlar, 176, 205, 45, 20, 106),
            (slate, 176, 205, 45, 106, 114),
        ]:
            box(m, s * a, s * b, -y, y, h, H)
        for t in (-1, 1):
            # Two tapering relief pilasters face the water.
            for m, h, H, a, b in [
                (shade, 20, 30, 54, 54),
                (cornice, 30, 34, 54, 51),
                (stone, 34, 98, 51, 50),
                (sand, 98, 104, 50, 54),
                (cornice, 104, 114, 54, 54),
            ]:
                side(m, [(t * 45, h), (t * a, h), (t * b, H), (t * 45, H)], s * 178, s * 203)

    # Exact shared cuts on both ellipses, with a projecting central keystone.
    def course(radius, rise):
        return [(radius * cos(i * pi / 17), 20 + rise * sin(i * pi / 17)) for i in range(18)]

    inside = course(156, 69)
    outside = course(176, 88)
    for i, ((a, b), (c, d)) in enumerate(zip(pairwise(inside), pairwise(outside))):
        y = 53 if i == 8 else (50 if i % 2 else 49)
        m = keystone if i == 8 else [biscuit, warm][i % 2]
        across(m, [a, b, d, c], -y, y)
        across(ashlar, [c, d, (d[0], 114), (c[0], 114)], -45, 45)

    box(deep, -205, 205, -51, 51, 114, 117)
    for i in range(21):
        a, b = [-205 + 410 * j / 21 for j in (i, i + 1)]
        box([cedar, cap, ochre, cap][i % 4], a, b, -39, 39, 117, 121)
    for s in (-1, 1):
        y = s * 47
        box(cornice, -205, 205, s * 39, s * 54, 117, 121)
        box(shade, -191, 191, y - 5, y + 5, 121, 125)
        box(teal, -191, 191, y - 3, y + 3, 125, 128)
        box(iron, -191, 191, y - 3, y + 3, 146, 149)
        box(patina, -191, 191, y - 4, y + 4, 149, 151)
        # Diagonal braces terminate flush against the cast uprights.
        for i in range(9):
            x = -172 + i * 43
            strip(teal, x - 19, 143, x, 128, 3, y - 1.5, y + 1.5)
            strip(teal, x, 128, x + 19, 143, 3, y - 1.5, y + 1.5)
            if i < 8:
                box(iron, x + 19, x + 24, y - 2.5, y + 2.5, 128, 146)
                box(gold, x + 19, x + 24, y - 3, y - 2.5, 134, 140)
                box(gold, x + 19, x + 24, y + 2.5, y + 3, 134, 140)
        for x in (-198, 198):
            box(stone, x - 7, x + 7, y - 7, y + 7, 121, 138)
            box(warm, x - 8, x + 8, y - 8, y + 8, 138, 141)
            stack(iron, x, y, 141, 144, 7, 6)
            stack(amber, x, y, 144, 154, 5, 6)
            stack(teal, x, y, 154, 159, 9, 3)
            stack(gold, x, y, 159, 160, 2.5)


LIGHT = '// entity 1\n{\n"classname" "light"\n"origin" "12 0 92"\n"style" "0"\n"light_color" "255 220 164"\n"light_energy" "1.4"\n"light_indirect_energy" "1.0"\n"light_specular" "0.5"\n"omni_range" "4"\n"omni_attenuation" "1.0"\n"shadow_enabled" "0"\n"light_bake_mode" "2"\n"_color" "1 0.862745 0.643137"\n"light" "192"\n}\n'

# Stable brush-ID namespaces, thumbnail width, and optional editor thumbnail.
MODELS = {
    "bridge": (bridge, 0x488FC80000000000, 1200, False),
    "bench": (bench, 0x1294820000000000, 900, False),
    "boat": (boat, 0x10F5B60000000000, 900, False),
    "fountain": (fountain, 0x9C827C0000000000, 1200, True),
    "house": (house, 0xBBDC220000000000, 1200, True),
    "street_lamp": (street_lamp, 0x721F770000000000, 1000, False),
    "stump": (stump, 0x1C1D120000000000, 1200, True),
    "tree_palm": (tree_palm, 0x9811860000000000, 1200, True),
}


def build(name):
    """Write geometry, cull occluded faces, and rebuild the library thumbnails."""
    build_model(name, *MODELS[name])


def build_model(name, generate, first_id, width, editor_thumb):
    global base
    base = first_id
    body.clear()
    generate()
    path = ROOT / (name + ".map")
    header = '// Format: Valve\n// heron_brush format 1\n// entity 0\n{\n"classname" "worldspawn"\n"mapversion" "220"\n'
    model = header + "".join(body) + "}\n" + (LIGHT if name == "street_lamp" else "")
    old_bin = prefabs_gen.BIN
    binary = os.environ.get("HERON_BRUSH") or (
        old_bin if Path(old_bin).is_file() else shutil.which("heron-brush")
    )
    if not binary:
        raise RuntimeError("Set HERON_BRUSH to a built editor")
    prefabs_gen.BIN = binary
    try:
        ed = prefabs_gen.Editor()
    finally:
        prefabs_gen.BIN = old_bin
    try:
        path.write_text(model)
        ed.call("open_map", path=str(path))
        asset_skip.optimize_file(ed, path)
        if len(json.loads(ed.call("list_brushes"))) != len(body):
            raise ValueError(f"Brush count changed on opening {name}")
    finally:
        ed.close()

    def preview(suffix, size):
        subprocess.run(
            [
                binary,
                "--render-preview",
                str(path),
                str(ROOT / (name + suffix + ".png")),
                str(size),
            ],
            check=True,
        )

    preview("", width)
    if editor_thumb:
        preview("_editor", 800)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("models", nargs="*", metavar="MODEL")
    args = parser.parse_args()
    for name in args.models:
        if name not in MODELS:
            parser.error(f"Unknown model: {name}")
    for name in args.models or MODELS:
        build(name)
