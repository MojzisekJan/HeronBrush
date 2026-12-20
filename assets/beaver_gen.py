#!/usr/bin/env python3
"""Generate the seated beaver and both Heron previews from the same geometry.

Run python3 assets/beaver_gen.py after building Heron Brush. Uses NumPy via asset_skip.
The existing scale profile and 1/8-unit snapped bounds are preserved.
"""

import waterfront_gen as waterfront


def hull(m, pts, ear=0):
    cut = None
    if ear:
        # The ear base shares the inclined cheek plane. Its points are in eighths.
        a, b, c = (55 * ear, 2, 176), (55 * ear, 46, 176), (32 * ear, 9, 183)
        cut = (a, b, c) if ear > 0 else (a, c, b)
    waterfront.hull((m, "fur"), pts, cut=cut)


def octagon(x, y, w, h, a, b):
    return [
        (x + u, y + v)
        for u, v in [
            (w - a, h),
            (w, h - b),
            (w, b - h),
            (w - a, -h),
            (a - w, -h),
            (-w, b - h),
            (-w, h - b),
            (a - w, h),
        ]
    ]


def horizontal(color, *rings, ear=0):
    hull(color, [(x, y, z) for z, *ring in rings for x, y in octagon(*ring)], ear)


def front(color, *rings, ear=0):
    hull(color, [(x, y, z) for y, *ring in rings for x, z in octagon(*ring)], ear)


def beaver():
    fur = "bf6938"
    warm = "ce7844"
    chest = "efb974"
    cream = "ffda96"
    foot = "713b2c"
    paw = "87452c"
    eye = "251b25"
    shine = "fff9da"
    ivory = "fff0bd"
    # Paddle. The broad tip rests on the same plane as the feet.
    for y, Y, c, C, w, W, h, H in [
        (-5, -9, 0, 1, 2.5, 4, 2, 1.5),
        (-9, -14, 1, 2, 4, 5.75, 1.5, 1.5),
        (-14, -19.5, 2, 2.5, 5.75, 5.25, 1.5, 1.5),
        (-19.5, -22.25, 2.5, 2.5, 5.25, 3.5, 1.5, 1.125),
        (-22.25, -23.375, 2.5, 2.5, 3.5, 1.5, 1.125, 0.75),
    ]:
        hull(
            "613732",
            [
                (x, v, z)
                for v, k, r, t in [(y, c, w, h), (Y, C, W, H)]
                for x, z in octagon(k, t / 2, r, t / 2, 0.625, 0.375)
            ],
        )
    for y in (-10, -12, -14, -16, -18):
        for x in (-0.375, 2, 4.375):
            hull(
                "854837",
                [
                    (x + dx, y + dy, z)
                    for dx, dy in [(0, 0.75), (1, 0), (0, -0.75), (-1, 0)]
                    for z in [1.5, 1.625]
                ],
            )
    # Pear-shaped torso with a broad cream bib.
    horizontal(
        fur,
        (2, 0, -1.5, 5.5, 5.5, 2, 2),
        (6, 0, -1.5, 7.25, 6, 3.75, 3.75),
        (10, 0, -1, 6.75, 5.5, 3.25, 3.25),
        (13.75, 0, 0, 5.25, 4.5, 2, 2),
    )
    front(
        chest,
        (4.5, 0, 8.5, 3.25, 5.125, 1.5, 1.75),
        (5.875, 0, 8.625, 2.75, 4.5, 1.25, 1.75),
        (6.5, 0, 8.5, 1.5, 2.5, 0.75, 1),
    )
    # Rounded jaw, eye facets and brow.
    horizontal(
        warm,
        (13.75, 0, 3, 5.375, 4.5, 2, 2),
        (16, 0, 3, 7.875, 6, 3, 3),
        (21, 0, 3, 7.875, 6, 3, 3),
        (22, 0, 3, 6.875, 5.25, 2.5, 2.5),
        (22.875, 0, 3, 4, 3.125, 1.25, 1.25),
    )
    for s in (-1, 1):
        # Three small toe caps follow the sloping leading edge.
        horizontal(
            foot,
            (0, s * 5.5, 3.75, 3.125, 4.625, 1.625, 1.5),
            (1.125, s * 5.5, 3.75, 3.125, 4.625, 1.625, 1.5),
            (2, s * 5.5, 3.25, 2.375, 4.375, 1.125, 1.5),
        )
        for j in (-1, 0, 1):
            x = 5.5 * s + j * 1.125
            front(
                "c17b4c",
                (8.375, x, 0.625, 0.5, 0.5, 0.25, 0.25),
                (9, x, 0.5, 0.375, 0.25, 0.125, 0.125),
            )

        # Arm and dark paw. The back seam is flush with the 45-degree torso facet.
        def arm(color, *rows):
            hull(color, [(s * x, total - x, z) for z, total, x in rows])

        arm(
            "a8522c",
            *(
                (z, t, x)
                for z, v in [
                    (7.875, [(8, 5), (8, 6.75), (10, 7.25), (12.125, 6), (11.125, 4.375)]),
                    (11, [(8, 4), (8, 6.25), (10, 7), (11.5, 5.875), (10.75, 4)]),
                    (13.25, [(8, 4), (8, 5.25), (9.75, 5.625), (10, 4.5)]),
                ]
                for t, x in v
            ),
        )
        arm(
            paw,
            *(
                (z, t, x)
                for z, v in [
                    (7.875, [(8, 5), (8, 6.75), (10, 7.25), (12.125, 6), (11.125, 4.375)]),
                    (6.375, [(9, 4.25), (10, 5.875), (12, 5.5), (11, 3.875)]),
                    (5.75, [(10, 4.25), (11, 5.125), (11, 4.125)]),
                ]
                for t, x in v
            ),
        )
        # Ear shell and inner pinna.
        horizontal(
            fur,
            (22, 6 * s, 1.25, 1.25, 1.25, 0.625, 0.375),
            (23.375, 6 * s, 1.25, 2, 1.25, 0.75, 0.5),
            (24.625, 6 * s, 1.25, 1.25, 1, 0.5, 0.5),
            (25, 6 * s, 1.25, 0.625, 0.5, 0.25, 0.25),
            ear=s,
        )
        front(
            "733931",
            (2.5, s * 6, 22.875, 1.125, 0.75, 0.375, 0.375),
            (2.875, s * 6, 22.875, 0.875, 0.625, 0.375, 0.25),
            ear=s,
        )
        # A tiny catchlight makes the gaze readable.
        front(
            eye,
            (9, 3.5 * s, 19.25, 1.375, 1.625, 0.625, 0.625),
            (9.625, 3.5 * s, 19.25, 1.25, 1.5, 0.625, 0.625),
        )
        front(
            shine,
            (9.625, 3.125 * s, 19.875, 0.5, 0.5, 0.125, 0.125),
            (9.75, 3.125 * s, 19.875, 0.5, 0.5, 0.125, 0.125),
        )
        # Two distinct jowls, incisors and whisker freckles.
        front(
            cream,
            (9, s * 1.875, 16.125, 1.875, 1.5, 0.75, 0.625),
            (10.625, s * 2, 16.125, 2, 1.5, 0.875, 0.75),
            (11.25, s * 2, 16.125, 1.375, 1, 0.5, 0.5),
        )
        front(
            ivory,
            (9.125, s * 0.875, 13.25, 0.75, 1.375, 0.25, 0.25),
            (10.625, s * 0.875, 13.25, 0.75, 1.375, 0.25, 0.25),
        )
        for x, z in [(2.25, 16.25), (2.875, 15.875), (2, 15.625)]:
            front(
                "aa6138",
                (11.25, s * x, z, 0.125, 0.125, 0, 0),
                (11.375, s * x, z, 0.125, 0.125, 0, 0),
            )
    front(
        eye,
        (9, 0, 18.375, 1.5, 0.75, 0.375, 0.375),
        (10.75, 0, 18.5, 1.875, 0.875, 0.5, 0.5),
        (11.875, 0, 18.25, 1, 0.625, 0.375, 0.25),
    )


if __name__ == "__main__":
    waterfront.build_model("beaver", beaver, 0x1D655E0000000000, 1200, True)
