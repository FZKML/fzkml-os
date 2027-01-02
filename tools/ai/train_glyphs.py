#!/usr/bin/env python3
"""Train the stand-in model `glyphs-v0` (see make_vectors.py) and write its integer
weights. Needs NumPy. Training is floating point and need not give the same bits
elsewhere, so the committed weights count, not this script.

    tools/ai/train_glyphs.py > tools/ai/glyphs-v0.json
"""

import json
import sys

FONT = """
.####... ...#.... .####... .####... ....##.. .######. ..###... .######. ..####.. ..####..
#....#.. ..##.... #....#.. #....#.. ...#.#.. .#...... .#...... ......#. .#....#. .#....#.
#....#.. .#.#.... .....#.. .....#.. ..#..#.. .#...... #....... .....#.. .#....#. .#....#.
#....#.. ...#.... ....#... ..###... .#...#.. .#####.. #.###... ....#... ..####.. ..#####.
#....#.. ...#.... ...#.... .....#.. #######. ......#. ##...#.. ...#.... .#....#. ......#.
#....#.. ...#.... ..#..... #....#.. .....#.. .#....#. #....#.. ..#..... .#....#. .....#..
.####... .#####.. ######.. .####... .....#.. ..####.. .####... ..#..... ..####.. ..###...
........ ........ ........ ........ ........ ........ ........ ........ ........ ........
"""


def drawings():
    """The ten, as lists of 64 values, 0 or 16."""
    lines = [line.split() for line in FONT.split("\n") if line]
    return [[16 * (c == "#") for line in lines for c in line[digit]] for digit in range(10)]


def train():
    import numpy as np

    rng = np.random.default_rng(601)
    base = np.array(drawings()).reshape(10, 8, 8)

    def sample(n):
        y = rng.integers(0, 10, n)
        x = base[y].astype(float)
        for i in range(n):
            x[i] = np.roll(x[i], rng.integers(-1, 2, 2), (0, 1))
        x = np.where(rng.random(x.shape) < 0.04, 16 - x, x) * rng.uniform(0.6, 1, (n, 1, 1))
        return np.rint(x.clip(0, 16)).reshape(n, 64), y

    w1, w2 = rng.normal(0, 0.1, (64, 32)), rng.normal(0, 0.1, (32, 10))
    b1, b2 = np.zeros(32), np.zeros(10)
    speed = [np.zeros_like(p) for p in (w1, b1, w2, b2)]
    for step in range(3000):
        x, y = sample(64)
        h = np.maximum(x @ w1 + b1, 0)
        z = h @ w2 + b2
        p = np.exp(z - z.max(1, keepdims=True))
        p /= p.sum(1, keepdims=True)
        p[np.arange(64), y] -= 1
        back = (p @ w2.T) * (h > 0)
        slopes = (x.T @ back, back.sum(0), h.T @ p, p.sum(0))
        rate = 0.0005 if step < 2000 else 0.0001
        for q, v, g in zip((w1, b1, w2, b2), speed, slopes, strict=True):
            v *= 0.9
            v -= rate * g / 64
            q += v
    ints = [np.rint(16 * p).astype(int) for p in (w1, b1, w2, b2)]
    x, y = sample(2000)
    h = np.maximum(np.rint((x @ ints[0] + ints[1]) / 16), 0)
    good = float(((h @ ints[2] + ints[3]).argmax(1) == y).mean())
    names = ("weights_1", "bias_1", "weights_2", "bias_2")
    return dict(zip(names, (p.ravel().tolist() for p in ints), strict=True)), good


if __name__ == "__main__":
    weights, good = train()
    print(f"{good:.3f} of 2000 made-up drawings", file=sys.stderr)
    print(json.dumps(weights))
