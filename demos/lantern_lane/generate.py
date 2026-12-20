#!/usr/bin/env python3
"""Lantern Lane, Valve 220. The front of a local building is y=0, facing -y."""

from pathlib import Path
from itertools import combinations, product
from contextlib import contextmanager
import math
import json

ROOT = Path(__file__).resolve().parent
M = "kenney_fantasy/"
WOOD = "floor_wood_planks_wide"
PLANK = "floor_wood_planks"
STONE = "wall_brick_stone_center"
SAND = "wall_brick_sand_center"
BLOCK = "wall_stone"
PAVE = "floor_stone_pattern_small"
SLAB = "floor_stone"
ROAD = "floor_stone_sand_random"
COBBLE = "floor_stone_pattern"
RED, GREY, STRAW = "roof_clay_red_center", "roof_clay_grey_center", "roof_thatch_center"
WORLD, ENTITIES = [], []
TARGET = WORLD
OFFSET = (0, 0, 0)
FRAME = 0
STOREY = None


def rotate(p):
    x, y, z = p
    for _ in range(FRAME):
        x, y = -y, x
    return (x, y, z)


def transform(p):
    return tuple(a + b for a, b in zip(rotate(p), OFFSET))


def fmt(v):
    return f"{v:.8f}".rstrip("0").rstrip(".") if abs(v) > 1e-8 else "0"


def xyz(p):
    return " ".join(map(fmt, p))


def dot(a, b):
    return sum(i * j for i, j in zip(a, b))


def cross(a, b):
    x, y, z = a
    u, v, w = b
    return y * w - z * v, z * u - x * w, x * v - y * u


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def entity(props, brushes=()):
    keys = [json.dumps(k) + " " + json.dumps(str(v)) for k, v in props.items()]
    ENTITIES.append("\n".join(["{", *keys, *brushes, "}"]))


@contextmanager
def group(name, cls="func_detail", **props):
    """Keep structural assemblies editable and below Godot's surface limit."""
    global TARGET
    saved, TARGET = TARGET, []
    try:
        yield
        entity(dict(classname=cls, targetname=name, **props), TARGET)
    finally:
        TARGET = saved


def arc(cx, z, r, steps=8):
    return [
        (
            round((cx + r * math.cos(i * math.pi / steps)) * 8) / 8,
            round((z + r * math.sin(i * math.pi / steps)) * 8) / 8,
        )
        for i in range(steps + 1)
    ]


def uv(material, n, points, fit, top, plane):
    """Project in building space, then rotate the axes with the building."""
    axis = max(range(3), key=lambda i: abs(n[i]))
    horizontal = (0, 1, 0) if axis == 0 else (1, 0, 0)
    u, v = horizontal, (0, -1, 0) if axis == 2 else (0, 0, -1)
    su, sv, ou, ov = 1, 1, 0, 0
    size = None
    if top and n[2] > 0.01:
        material = top
    if material.startswith("roof_"):
        # Run one complete sequence of tile courses down each slope.
        # The eave, ridge and gable cuts are timber, never sideways tiles.
        if n[2] > 0.01:
            u = (1, 0, 0) if abs(n[1]) > 0.01 else (0, 1, 0)
            v = (n[0], n[1], 0)
            v = tuple(i / math.sqrt(dot(v, v)) for i in v)
            axis = 2
            span = max(dot(v, p) for p in points) - min(dot(v, p) for p in points)
            sv = span / (64 * max(1, round(span / (64 * n[2]))))
            ov = -min(dot(v, p) for p in points) / sv
        else:
            material = WOOD
    elif fit == "grate":
        if axis == 2 and n[2] > 0:
            size = (64, 64)
    elif fit == "cube":
        size = (64, 64)
    elif fit == "lamp":
        if axis == 2:
            material = WOOD
        else:
            size = (64, 64)
    elif fit:
        if axis == 1:
            size = fit
        elif material.startswith(("door_", "window_", "wall_timber_structure")):
            material = WOOD
    if material == WOOD or material == PLANK:
        # The grain follows the longest dimension of the face.
        spans = [max(col) - min(col) for col in zip(*points)]
        if spans[0 if axis != 0 else 1] > spans[1 if axis == 2 else 2]:
            u, v = v, u
    if size:
        us, vs = [[dot(p, b) for p in points] for b in (u, v)]
        su, sv = (max(us) - min(us)) / size[0], (max(vs) - min(vs)) / size[1]
        ou, ov = -min(us) / su, -min(vs) / sv
    elif (
        material in (STONE, SAND, BLOCK, SLAB, "wall_timber", "wall_brick_small_stone")
        and axis != 2
    ):
        # Unfold an orthogonal wall at its corners. At every seam both
        # projections evaluate to (x+y,-z), even on a split or mirrored face.
        if abs(abs(n[axis]) - 1) < 1e-6:
            ou = plane[axis] % 64
        if material == "wall_timber" and STOREY:
            sv = STOREY / 128
            ov = 128 / sv
    elif material in (WOOD, PLANK) and axis != 2 and abs(abs(n[axis]) - 1) < 1e-6:
        if u[2]:
            ov = plane[axis] % 64
        else:
            ou = plane[axis] % 64
    u, v = rotate(u), rotate(v)
    ou -= dot(u, OFFSET) / su
    ov -= dot(v, OFFSET) / sv
    name = material if material in ("skip", "clip", "origin", "__TB_empty") else M + material
    return f"{name} [ {xyz(u)} {fmt(ou)} ] [ {xyz(v)} {fmt(ov)} ] 0 {fmt(su)} {fmt(sv)}"


def hull(points, mat, fit=None, top=None):
    points = list(dict.fromkeys(tuple(round(t * 8) / 8 for t in p) for p in points))
    planes = {}
    for a, b, c in combinations(points, 3):
        n = cross(sub(b, a), sub(c, a))
        length = math.sqrt(dot(n, n))
        if length < 1e-8:
            continue
        n = tuple(v / length for v in n)
        d = dot(n, a)
        dist = [dot(n, p) - d for p in points]
        if min(dist) < -1e-6 and max(dist) > 1e-6:
            continue
        if max(dist) > 1e-6:
            n, d, b, c = tuple(-v for v in n), -d, c, b
        key = tuple(round(v, 6) for v in (*n, d))
        if key not in planes:
            line = " ".join("( " + xyz(transform(p)) + " )" for p in (a, c, b))
            planes[key] = line + " " + uv(mat, n, points, fit, top, a)
    assert len(planes) >= 4, (mat, points)
    TARGET.append("{\n" + "\n".join(planes.values()) + "\n}")


def box(x, y, z, X, Y, Z, mat, fit=None, top=None):
    assert x < X and y < Y and z < Z, (x, y, z, X, Y, Z)
    hull(product((x, X), (y, Y), (z, Z)), mat, fit, top)


def prism(poly, y0, y1, mat, fit=None):
    hull([(x, y, z) for x, z in poly for y in (y0, y1)], mat, fit)


def section(poly, x0, x1, mat, top=None):
    hull([(x, y, z) for y, z in poly for x in (x0, x1)], mat, top=top)


def taper(x, y, z, w, d, Z, W, D, mat, fit=None):
    hull(
        [
            (x + i * dx, y + j * dy, h)
            for dx, dy, h in [(w, d, z), (W, D, Z)]
            for i, j in product((-1, 1), repeat=2)
        ],
        mat,
        fit,
    )


def painted(rgb):
    TARGET[-1] = "// heron_brush color " + xyz(rgb) + "\n" + TARGET[-1]


def upper_window(x, h, lit):
    # The sill rests on the wall and the glazing fits the inner arch.
    bottom = 148
    spring = h - 38
    inner, outer = arc(x, spring, 16), arc(x, spring, 20)
    box(x - 20, 0, 128, x + 20, 12, bottom - 5, "wall_timber")
    box(x - 20, -6, bottom - 5, x + 20, 12, bottom, SLAB)
    for a in (x - 20, x + 16):
        box(a, -3, bottom, a + 4, 12, spring, WOOD)
    for a, b, c, d in zip(outer, outer[1:], inner, inner[1:]):
        prism([a, b, d, c], -3, 12, WOOD)
        prism([a, b, (b[0], h), (a[0], h)], 0, 12, "wall_timber")
    prism(
        [(x - 16, bottom), (x + 16, bottom), *inner],
        3,
        7,
        "window_tall_rounded_lit" if lit else "window_tall_rounded",
        (64, 128),
    )


def roof(w, depth, h, mat, dormer):
    # A 1:1 pitch. Cap, cheeks and stack end exactly on the same roof planes.
    mid = depth / 2
    peak = h + mid + 12
    left, right = -w, w
    # Free gables have a bargeboard beyond the masonry. Party walls meet flush.
    if FRAME == 2 and OFFSET[1] != -560:
        if OFFSET[0] in (238, 466, -898):
            left -= 12
        if OFFSET[0] in (-410, 466, -898):
            right += 12
    for y in (-26, depth + 26):
        section([(y, h - 14), (mid, peak), (mid, peak + 6), (y, h - 8)], left, right, mat)
        edge = y + 4 if y < 0 else y - 4
        section([(y, h - 14), (y, h - 19), (edge, h - 19), (edge, h - 10)], left, right, WOOD)
    for side in (-1, 1):
        y = mid + side * 5
        section(
            [(y, peak + 1), (mid, peak + 6), (mid, peak + 10), (y, peak + 10)], left, right, WOOD
        )
    for x in (-w, w - 12):
        section([(0, h), (mid, peak - 12), (depth, h)], x, x + 12, "wall_timber")
        for edge in (0, depth):
            section([(edge, h), (edge, h + 12), (mid, peak), (mid, peak - 12)], x, x + 12, WOOD)
    for y in (0, depth - 12):
        section(
            [
                (y, h),
                (y + 12, h),
                (y + 12, h + 12 + min(y + 12, depth - y - 12)),
                (y, h + 12 + min(y, depth - y)),
            ],
            -w + 12,
            w - 12,
            WOOD,
        )
    if dormer:
        # Roof top is z = h + y + 18. Extrude each dormer section only to that plane.
        def cheek(poly, front, tex):
            hull([(x, y, h + z) for x, z in poly for y in (front, z - 18)], tex)

        cheek([(-22, 30), (22, 30), (22, 72), (0, 94), (-22, 72)], 12, "wall_timber")
        box(-16, 9, h + 36, 16, 12, h + 68, "window_square_divided_lit", (64, 64))
        box(-18, 8, h + 32, 18, 12, h + 36, WOOD)
        for x in (-27, 27):
            cheek([(x, 67), (0, 94), (0, 99), (x, 72)], 7, mat)
    if w >= 70:
        x = w - 40
        y = depth - 48
        section(
            [(y, h + 66), (y + 20, h + 46), (y + 20, peak + 20), (y, peak + 20)],
            x,
            x + 20,
            "wall_brick_small_stone",
        )
        box(x - 3, y - 3, peak + 20, x + 23, y + 23, peak + 26, BLOCK)


def house(cx, front, width, depth, base, h, mat, door=False, frame=2):
    global OFFSET, FRAME, STOREY
    OFFSET, FRAME = (cx, front, base), frame
    STOREY = h - 128
    w = width / 2
    masonry = STONE if mat == GREY else SAND
    # Solid back and sides with room inside, neither a buried floor nor a door
    # that slides into the wall. The rail runs behind the masonry.
    for x in (-w, w - 12):
        box(x, 12, 0, x + 12, depth, h, masonry)
    box(-w + 12, depth - 12, 0, w - 12, depth, h, masonry)
    box(-w + 12, 12, 120, w - 12, depth - 12, 128, PLANK)
    for a, b in ((-w, -28), (28, w)):
        box(a, 0, 0, b, 12, 120, masonry)
        if b - a >= 56:
            x = (a + b) / 2
            box(x - 19, -4, 36, x + 19, 0, 41, SLAB)
            box(
                x - 16,
                -2,
                41,
                x + 16,
                0,
                97,
                "window_tall_divided_lit" if a < 0 else "window_tall_divided",
                (64, 128),
            )
            box(x - 19, -4, 97, x + 19, 0, 102, WOOD)
    box(-28, 0, 104, 28, 12, 120, masonry)
    for x in (-34, 28):
        box(x, -4, 0, x + 6, 0, 104, WOOD)
    box(-35, -5, 104, 35, 0, 112, WOOD)
    if door:
        with group(
            "door_" + str(cx),
            "func_door",
            origin=xyz(transform((0, 15, 52))),
            open_direction="-1 0 0",
            travel="56",
            speed="48",
            wait="4",
            script="res://scripts/mover.gd",
        ):
            box(-28, 13, 0, 28, 17, 104, "door_wood_window_lit", (64, 128))
    else:
        box(-28, 3, 0, 28, 9, 104, "door_wood_handle", (64, 128))
    box(-w, -6, 120, w, 12, 128, WOOD)
    bays = 3 if width >= 228 else 2 if width >= 144 else 1
    for i in range(bays):
        a, b = -w + i * width / bays, -w + (i + 1) * width / bays
        x = (a + b) / 2
        box(a, 0, 128, x - 20, 12, h, "wall_timber")
        box(x + 20, 0, 128, b, 12, h, "wall_timber")
        upper_window(x, h, i % 2 == 0)
    for i in range(bays + 1):
        x = max(-w + 3, min(w - 3, -w + i * width / bays))
        box(x - 3, -5, 128, x + 3, 0, h - 8, WOOD)
    box(-w, -6, h - 8, w, 0, h, WOOD)
    for x in (-w + 8, w - 14):
        section([(-6, h - 24), (-6, h), (-12, h), (-19, h - 7)], x, x + 6, WOOD)
    roof(w, depth, h, mat, depth >= 160 and width > 160)
    OFFSET, FRAME = (0, 0, 0), 0
    STOREY = None


def buildings():
    with group("quay_houses"):
        house(-410, -80, 216, 200, 24, 248, RED, True)
        house(-194, -80, 216, 188, 24, 216, STRAW)
        house(28, -80, 228, 208, 24, 256, GREY, True)
        house(238, -80, 192, 192, 24, 208, RED, True)
        house(466, -232, 172, 108, 68, 218, GREY)
    with group("market_hall"):
        house(-898, -268, 252, 192, 20, 256, RED, True)
    with group("rear_houses"):
        for i, (x, w) in enumerate(
            [
                (-972, 232),
                (-744, 224),
                (-520, 224),
                (-284, 248),
                (-30, 260),
                (220, 240),
                (456, 232),
                (630, 116),
            ]
        ):
            house(x, -560, w, 192, 20, 208 + 24 * (i % 3), (GREY, STRAW, RED)[i % 3])
    for side, x, frame in [("west", -1118, 1), ("east", 718, 3)]:
        with group(side + "_houses"):
            for i, y in enumerate((-672, -448, -224, 0, 224)):
                house(
                    x,
                    y,
                    224 if y != 224 else 216,
                    110,
                    20,
                    208 + 24 * (i % 3),
                    (RED, GREY, STRAW)[(i + frame) % 3],
                    frame=frame,
                )


def block(x, y, X, Y, z, top=PAVE, bottom=-96):
    box(x, y, bottom, X, Y, z, STONE, top=top)


def street(x, X, y, Y, level=16):
    # Gutters are inset strips. Grates occupy their own cells, not decals
    # or thin boxes over the paving. All courses use the same world origin.
    block(x, y + 12, X, Y - 12, level, ROAD)
    for edge in (y, Y - 12):
        start = x
        for drain in range(x + 96, X - 24, 224):
            block(start, edge, drain, edge + 12, level, COBBLE)
            box(
                drain,
                edge,
                -96,
                drain + 16,
                edge + 12,
                level,
                STONE,
                top="floor_stone_grate",
                fit="grate",
            )
            start = drain + 16
        block(start, edge, X, edge + 12, level, COBBLE)


def streetworks():
    # The riverbed and the canal bed meet the bottom of the water volumes.
    box(-1248, -800, -116, 848, 688, -96, "wall_rock")
    block(-1248, -800, -1088, 348, 20)
    block(688, -800, 848, 348, 20)
    block(-1088, -800, 688, -552, 20)
    block(-1088, -552, -720, 348, 20)
    block(-720, -552, 688, -528, 20)
    street(-720, 688, -528, -376)
    block(-720, -376, 688, -340, 20)
    # Quay street. Separate the kerb, paved walk and road.
    block(-592, -340, 348, -24, 24)
    block(348, -340, 576, -156, 68)
    block(348, -156, 368, -24, 24)
    block(440, -156, 576, -24, 24)
    for i in range(8):
        y = -156 + 16 * i
        block(368, y, 440, y + 16, 68 - (i + 1) * 5.5, SLAB)
    block(368, -28, 440, -24, 24, SLAB)
    section([(-24, -96), (-24, 24), (-18, 24), (-16, 22), (-16, -96)], -592, 576, STONE, top=SLAB)
    street(-592, 576, -16, 160)
    section([(160, -96), (160, 22), (162, 24), (168, 24), (168, -96)], -592, 576, STONE, top=SLAB)
    # Broad stairs and a separate ramp to the water. Rail stops at the openings.
    for a, b in [(-592, -296), (-176, 464), (560, 576)]:
        block(a, 168, b, 244, 24)
        for c, d in [(a, -56), (0, 64), (128, b)] if a < 0 < b else [(a, b)]:
            section(
                [(234, 24), (234, 32), (236, 34), (242, 34), (244, 32), (244, 24)],
                c,
                d,
                BLOCK,
                top=SLAB,
            )
    for i in range(8):
        block(-296, 168 + i * 12, -176, 180 + i * 12, 16 - 8 * i, SLAB)
    section([(168, -96), (168, 24), (328, -40), (328, -96)], 464, 560, STONE, top=COBBLE)
    # Quay, split around the stair run, ramp, and the recessed lift platform.
    for x, X, y in [
        (-592, -296, 244),
        (-296, -176, 264),
        (-176, 64, 244),
        (128, 464, 244),
        (464, 560, 328),
        (560, 576, 244),
    ]:
        block(x, y, X, 348, -40, COBBLE)
    block(64, 244, 128, 308, -48, COBBLE)
    block(64, 308, 128, 348, -40, COBBLE)
    # East return. The top landing meets the terrace and the rear slope
    # starts flush with the back street. The lower alley has a full paved end.
    section([(-340, -96), (-340, 20), (-188, 68), (-188, -96)], 576, 666, STONE, top=PAVE)
    block(576, -188, 666, -156, 68)
    box(576, -164, 68, 666, -156, 86, BLOCK, top=SLAB)
    block(576, -156, 666, 348, 20)
    block(666, -340, 688, 348, 20, SLAB)
    # Cut stone coping at the canal head and on the two banks.
    for x in (-730, -592):
        for a, b in ((-340, -204), (-144, -48), (192, 348)):
            if x == -592 and a == 192:
                b = 234
            z = 20 if x == -730 else 24
            box(x, a, z, x + 10, b, z + 12, STONE, top=SLAB)
    # Close the rear head of the branch, with a masonry curb.
    box(-720, -352, 20, -592, -340, 32, STONE, top=SLAB)
    # The narrow towpath over the water is part of the far bank.
    block(-1248, 640, 848, 688, -24, COBBLE)
    box(-1248, 672, -24, 848, 688, 0, STONE, top=SLAB)
    for x in range(-1216, 849, 160):
        post(x + 5, 649, -24, 6, 0, 5, WOOD)
    # End walls and steps connect both ends of the towpath to the town.
    for x in (-1296, 848):
        for i in range(4):
            block(x, 348 + 16 * i, x + 48, 364 + 16 * i, 9 - 11 * i, SLAB, -116)
        block(x, 412, x + 48, 688, -24, COBBLE, -116)
        outside = x if x < 0 else x + 40
        box(outside, 412, -24, outside + 8, 688, 0, STONE, top=SLAB)
        block(x, 300, x + 48, 348, 20, PAVE, -116)
    for i in range(3):
        block(-206, 348 + 18 * i, -126, 366 + 18 * i, -48 - i * 8, SLAB)


def bridge():
    # Single arch springing from the banks. Exact matching endpoints across
    # each segment, with the bridge's sidewalks level with the main pavement.
    curve = arc(-656, -54, 64, 16)
    for a, b in zip(curve, curve[1:]):
        prism([a, b, (b[0], 12), (a[0], 12)], -48, 192, STONE)
    # Line up gutters and paving with the street at both abutments.
    for a, b, mat in [
        (-16, -4, COBBLE),
        (-4, 148, ROAD),
        (148, 160, COBBLE),
        (-48, -24, PAVE),
        (-24, -16, SLAB),
        (160, 168, SLAB),
        (168, 192, PAVE),
    ]:
        box(-720, a, 12, -592, b, 16 if -16 <= a < 160 else 24, STONE, top=mat)
    for edge in (-48, 184):
        for i in range(8):
            a = -720 + i * 16
            h, k = [38 + round(10 * math.sin(math.pi * j / 8)) for j in (i, i + 1)]
            prism([(a, 24), (a + 16, 24), (a + 16, k), (a, h)], edge, edge + 8, BLOCK)
            prism([(a, h), (a + 16, k), (a + 16, k + 4), (a, h + 4)], edge, edge + 8, SLAB)
    # Timber footbridge to the market.
    for y in (-202, -152):
        box(-720, y, 4, -592, y + 6, 14, WOOD)
    box(-720, -204, 14, -592, -144, 20, PLANK)
    for y in (-203, -151):
        for x in (-718, -660, -600):
            box(x, y, 20, x + 6, y + 6, 48, WOOD)
        box(-720, y, 48, -592, y + 6, 53, WOOD)
    # Entrance to the market, sightline down the carriageway left open.
    for a, b in ((-58, -28), (172, 202)):
        box(-756, a, 20, -734, b, 216, SAND)
    for a, b in ((-28, -16), (160, 172)):
        box(-760, a, 20, -730, b, 104, STONE)
    vault, outer = arc(72, 104, 88, 16), arc(72, 104, 100, 16)
    for a, b, c, d in zip(outer, outer[1:], vault, vault[1:]):
        section([a, b, d, c], -760, -730, STONE)
        section([a, b, (b[0], 216), (a[0], 216)], -756, -734, SAND)
    section([(-62, 216), (-56, 224), (200, 224), (206, 216)], -760, -730, BLOCK, top=SLAB)


def post(x, y, z, r, Z, R, mat, sides=8):
    hull(
        [
            (x + rad * math.cos(i * math.tau / sides), y + rad * math.sin(i * math.tau / sides), h)
            for i in range(sides)
            for h, rad in ((z, r), (Z, R))
        ],
        mat,
    )


def lamp(x, y, z):
    # A light, its housing and the plinth share a single reference point.
    post(x, y, z, 10, z + 10, 8, BLOCK)
    post(x, y, z + 10, 8, z + 20, 3.5, WOOD)
    post(x, y, z + 20, 3.5, z + 94, 3, WOOD)
    taper(x, y, z + 94, 4, 4, z + 100, 10, 10, WOOD)
    box(x - 8, y - 8, z + 100, x + 8, y + 8, z + 122, "window_square_divided_lit", "lamp")
    taper(x, y, z + 122, 12, 12, z + 126, 7, 7, WOOD)
    taper(x, y, z + 126, 7, 7, z + 133, 2, 2, WOOD)
    post(x, y, z + 133, 2, z + 139, 0.75, WOOD)
    entity(
        dict(
            classname="light",
            origin=xyz((x, y, z + 111)),
            light_energy="0.5",
            omni_range="5",
            light_color="255 172 95",
            shadow_enabled="0",
        )
    )


def crate(x, y, z, size=28):
    box(x, y, z, x + size, y + size, z + size, "timber_square_planks_cross", "cube")


def tree(x, y, z, tall=False):
    box(x - 20, y - 20, z, x + 20, y + 20, z + 10, SAND, top="floor_ground_dirt")
    box(x - 5, y - 5, z + 10, x + 5, y + 5, z + 74, WOOD)
    # Layered octagonal crowns instead of self-intersecting library branches.
    rings = (
        [(74, 12), (90, 22), (126, 18), (176, 3)]
        if tall
        else [(74, 26), (94, 46), (126, 38), (144, 14)]
    )
    for ((a, r), (b, s)), rgb in zip(
        zip(rings, rings[1:]), [(42, 91, 70), (74, 127, 69), (125, 171, 87)]
    ):
        hull(
            [
                (x + rad * math.cos(i * math.tau / 8), y + rad * math.sin(i * math.tau / 8), z + h)
                for i in range(8)
                for h, rad in ((a, r), (b, s))
            ],
            "__TB_empty",
        )
        painted(rgb)


def stall(x, y, colour):
    for xx in (x - 42, x + 36):
        for yy in (y - 16, y + 14):
            box(xx, yy, 20, xx + 6, yy + 6, 106, WOOD)
    section([(y - 16, 106), (y - 16, 117), (y + 20, 108), (y + 20, 106)], x - 42, x + 42, WOOD)
    for i in range(8):
        a = x - 48 + i * 12
        section(
            [(y - 24, 119), (y + 28, 106), (y + 28, 110), (y - 24, 123)], a, a + 12, "__TB_empty"
        )
        painted(colour if i % 2 else (239, 226, 185))
        prism(
            [
                (a, 110),
                (a, 102),
                (a + 2, 99),
                (a + 6, 98),
                (a + 10, 99),
                (a + 12, 102),
                (a + 12, 110),
            ],
            y + 28,
            y + 30,
            "__TB_empty",
        )
        painted(colour if i % 2 else (239, 226, 185))
    box(x - 36, y - 14, 20, x + 36, y + 18, 50, PLANK)
    crate(x - 32, y - 8, 50, 22)
    crate(x + 2, y - 8, 50, 18)


def market():
    for i in range(16):
        a, b = i * math.tau / 16, (i + 1) * math.tau / 16
        hull(
            [
                (-910 + r * math.cos(t), 24 + r * math.sin(t), z)
                for r, t in ((56, a), (56, b), (46, b), (46, a))
                for z in (20, 44)
            ],
            SAND,
            top=SLAB,
        )
    hull(
        [
            (-910 + 46 * math.cos(i * math.tau / 16), 24 + 46 * math.sin(i * math.tau / 16), z)
            for i in range(16)
            for z in (20, 36)
        ],
        "floor_ground_water",
    )
    post(-910, 24, 36, 14, 54, 8, BLOCK)
    post(-910, 24, 54, 8, 72, 6, SAND)
    post(-910, 24, 72, 6, 84, 24, SLAB, 12)
    post(-910, 24, 84, 24, 88, 24, SAND, 12)
    post(-910, 24, 88, 6, 104, 3, BLOCK)
    for x in (-982, -820):
        box(x - 34, 184, 40, x + 34, 200, 44, PLANK)
        for dx in (-28, 24):
            box(x + dx, 186, 20, x + dx + 4, 198, 40, BLOCK)
        box(x - 34, 200, 41, x + 34, 204, 62, WOOD)
    for x, y in [(-1040, 232), (-1040, -188), (-802, 284)]:
        tree(x, y, 20)
    stall(-827, -130, (170, 67, 47))
    stall(-932, -154, (47, 115, 129))
    for x, y in [(-1042, 72), (-796, 166), (-804, -234)]:
        lamp(x, y, 20)


def waterfront():
    # Timber jetty supported from underneath. A gap on each side keeps
    # bollards, mooring posts and gangway clear of the cargo shuttle.
    box(180, 348, -55, 360, 400, -48, PLANK)
    for x in (186, 346):
        box(x, 376, -96, x + 8, 384, -55, WOOD)
        box(x, 376, -48, x + 8, 384, -30, WOOD)
    for x in (-388, -80, 158, 454):
        post(x + 5, 337, -40, 6, -18, 5, BLOCK)
        post(x + 5, 337, -18, 8, -14, 7, WOOD)
    tree(-462, 306, -40, True)
    tree(430, 314, -40, True)
    for x, y, z in [
        (-552, 208, 24),
        (-314, 212, 24),
        (-154, 212, 24),
        (440, 212, 24),
        (354, -54, 24),
        (460, -170, 68),
        (-562, -44, 24),
        (-92, -42, 24),
        (170, -42, 24),
        (-336, 326, -40),
        (140, 328, -40),
        (-576, -362, 20),
        (64, -360, 20),
        (660, -360, 20),
    ]:
        lamp(x, y, z)
    for x, y, size in [(-352, -68, 26), (-320, -70, 24), (302, -66, 26)]:
        crate(x, y, 24, size)
    crate(-300, 302, -40)
    # Ladder across the break in the coping, with rungs between the rails.
    for x in (-46, -18):
        box(x, 244, -40, x + 4, 250, 40, WOOD)
    for z in range(-32, 41, 10):
        box(-42, 244, z, -18, 250, z + 3, WOOD)


def boat():
    # Station sections share the same chines, with one continuous deck.
    with group(
        "moored_sailboat",
        "func_shuttle",
        direction="0 0 1",
        travel="4",
        speed="1",
        wait="0",
        start_on="1",
        script="res://scripts/shuttle.gd",
    ):
        stations = [(170, 18), (216, 33), (312, 33), (354, 22), (390, 1)]
        for (x, a), (X, b) in zip(stations, stations[1:]):
            for lo, hi, c in [
                (-80, -57, (47, 115, 129)),
                (-57, -51, (239, 226, 185)),
                (-51, -46, (135, 87, 47)),
            ]:
                hull(
                    [
                        (xx, 456 + j * r * (0.6 + (z + 80) * 0.4 / 34), z)
                        for xx, r in ((x, a), (X, b))
                        for j in (-1, 1)
                        for z in (lo, hi)
                    ],
                    "__TB_empty",
                )
                painted(c)
        box(262, 453, -46, 268, 459, 112, WOOD)
        box(190, 451, -14, 262, 461, -10, WOOD)
        for poly in [[(194, -8), (260, -8), (260, 96)], [(270, -20), (365, -32), (270, 80)]]:
            prism(poly, 455, 457, "__TB_empty")
            painted((239, 226, 185))
        prism([(220, 105), (262, 96), (262, 112)], 455, 457, "__TB_empty")
        painted((170, 67, 47))
        box(196, 444, -46, 234, 468, -26, PLANK)
        box(200, 442, -26, 230, 470, -22, WOOD)


def build():
    WORLD.clear()
    ENTITIES.clear()
    streetworks()
    bridge()
    buildings()
    with group("market_furniture"):
        market()
    with group("quay_furniture"):
        waterfront()
    boat()
    # The rotor is fastened to a projecting beam over the bakery.
    box(-414, -75, 242, -406, -40, 248, WOOD)
    box(-414, -48, 204, -406, -40, 242, WOOD)
    with group(
        "workshop_sign",
        "func_rotate",
        axis="0 1 0",
        speed="12",
        start_on="1",
        script="res://scripts/spinner.gd",
    ):
        for i in range(6):
            a = i * math.tau / 6
            prism(
                [
                    (-410 + r * math.cos(t), 204 + r * math.sin(t))
                    for r, t in [(5, a), (26, a), (26, a + 0.35), (5, a + 0.35)]
                ],
                -40,
                -36,
                PLANK,
            )
        # The origin brush is invisible. A flush octagonal boss links all six vanes.
        prism(
            [
                (-410 + 8 * math.cos(i * math.tau / 8), 204 + 8 * math.sin(i * math.tau / 8))
                for i in range(8)
            ],
            -36,
            -32,
            WOOD,
        )
        box(-412, -40, 202, -408, -36, 206, "origin")
    entity(dict(classname="info_player_start", origin="440 34 42", angles="0 190 0"))
    entity(
        dict(
            classname="ambient_sound",
            targetname="canal_water",
            origin="100 376 -40",
            stream="res://sounds/well.wav",
            autoplay="1",
            volume_db="-12",
            unit_size="2",
            max_distance="12",
        )
    )
    entity(
        dict(
            classname="light_sun", angles="-45 35 0", light_energy="1.1", light_color="255 226 198"
        )
    )
    import showcase
    import sys

    showcase.add(sys.modules[__name__])
    header = (
        '// heron material-sources [["folder","textures"]]\n// Game: heron_brush\n// Format: Valve\n'
        '{\n"classname" "worldspawn"\n"mapversion" "220"\n"_tb_textures" "textures"\n'
        '"message" "Lantern Lane - canal quarter"\n'
    )
    (ROOT / "lantern_lane.map").write_text(
        header + "\n".join(WORLD) + "\n}\n" + "\n".join(ENTITIES) + "\n"
    )
    print(f"{len(WORLD)} world brushes, {len(ENTITIES)} entities")


if __name__ == "__main__":
    build()
