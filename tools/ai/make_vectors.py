#!/usr/bin/env python3
"""Write the vectors by which the Rust crates are compared with the reference
(KOS-602, KOS-604), or check that the committed ones are what it gives.

    tools/ai/make_vectors.py write|check

Vectors of the operators: one case a line, `name|shift or width|inputs|output`, with
inputs separated by `;` and values by spaces. An output `!` means that a value does
not fit. Vectors of a model: `input|output`.

`glyphs-v0.fzmodel` is a stand-in with the shape of ADR 0013's reference model. It is
NOT that model: it was trained on ten drawings shifted and flipped at random, made in
tools/ai/train_glyphs.py, because the terms of the real data are not settled. Its
weights are in glyphs-v0.json. It says nothing about recognising handwriting.
"""

import json
import pathlib
import random
import sys

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import fzmodel
import reference as ref

ROOT = pathlib.Path(__file__).resolve().parents[2]
OPS = ROOT / "crates/fzkml-tensor/tests/vectors/ops.txt"
MODEL = ROOT / "crates/fzkml-graph/tests/vectors/glyphs-v0.fzmodel"
CASES = MODEL.with_suffix(".txt")
SMALL = ROOT / "crates/fzkml-graph/tests/corpus/small.fzmodel"
WEIGHTS = pathlib.Path(__file__).with_name("glyphs-v0.json")
EDGES = [0, 1, -1, 2**31 - 1, -(2**31), 2**30, -(2**30)]


def text(values):
    return " ".join(map(str, values))


def case(name, number, inputs, compute):
    try:
        out = text(compute())
    except ref.OutOfRange:
        out = "!"
    return f"{name}|{number}|{';'.join(map(text, inputs))}|{out}"


def operators():
    rng = random.Random(602)
    # Every shift, with ties of both signs above an even and an odd neighbour.
    for shift in range(1, 32):
        half, unit = 2 ** (shift - 1), 2**shift
        near = [q * unit + half + d for q in (-4, -3, -2, -1, 0, 1, 2, 3) for d in (-1, 0, 1)]
        x = [v for v in near + EDGES if v in ref.INT32]
        yield case("rescale", shift, [x], lambda x=x, s=shift: ref.rescale(x, s))
    # Where upstream's contract (fzknum-1.0.0) applies, the rounding is the same:
    # RNE(w * x / 16) for every x and some weights in its range.
    for w in (-32, -31, -17, -8, -1, 0, 1, 7, 8, 24, 32):
        x = [w * v for v in range(-32, 33)]
        yield case("rescale", 4, [x], lambda x=x: ref.rescale(x, 4))
    values = EDGES + [rng.randint(-(2**31), 2**31 - 1) for _ in range(40)]
    yield case("relu", 0, [values], lambda: ref.relu(values))
    for width in (1, 2, 5, 10):
        x = [rng.randint(-3, 3) for _ in range(width * 12)]
        yield case("argmax", width, [x], lambda x=x, w=width: ref.argmax(x, w))
    least = [-(2**31)] * 4
    yield case("argmax", 4, [least], lambda: ref.argmax(least, 4))
    for i in range(60):
        r, k, m = (rng.randint(1, 6) for _ in range(3))
        most = rng.choice([4, 1000, 2**15, 2**31 - 1])
        x, w, b = ([rng.randint(-most, most) for _ in range(n)] for n in (r * k, k * m, m))
        if i % 3 == 0:
            # A sum beyond 32 bits on the way to a result that fits.
            x, w = x[: r * k], [v % 7 - 3 for v in w]
        yield case("matmul", k, [x, w, b], lambda x=x, w=w, b=b: ref.matmul(x, w, b))
    # Exactly at both ends of the range, and one beyond.
    for x, w, b in [
        ([2**31 - 1], [1], [0]),
        ([2**31 - 1], [1], [1]),
        ([-(2**31)], [1], [0]),
        ([-(2**31)], [1], [-1]),
        ([-(2**31), 1], [-1, -1], [0]),
        ([-(2**31), 2], [-1, -1], [0]),
        ([2**31 - 1, 2**31 - 1], [2**31 - 1, -(2**31 - 1)], [5]),
        # 4 * 2^62 is over 64 bits.
        ([-(2**31)] * 4, [-(2**31)] * 4, [0]),
    ]:
        yield case("matmul", len(x), [x, w, b], lambda x=x, w=w, b=b: ref.matmul(x, w, b))


def glyphs():
    w = json.loads(WEIGHTS.read_text())
    t = [
        ref.Tensor((1, 64), 0, allowed=(0, 16)),
        ref.Tensor((64, 32), 4, w["weights_1"]),
        ref.Tensor((32,), 4, w["bias_1"]),
        ref.Tensor((1, 32), 4),
        ref.Tensor((1, 32), 0),
        ref.Tensor((1, 32), 0),
        ref.Tensor((32, 10), 4, w["weights_2"]),
        ref.Tensor((10,), 4, w["bias_2"]),
        ref.Tensor((1, 10), 4),
    ]
    ops = [
        ("matmul", (0, 1, 2), 3, 0),
        ("rescale", (3,), 4, 4),
        ("relu", (4,), 5, 0),
        ("matmul", (5, 6, 7), 8, 0),
    ]
    return ref.Model(t, ops, 0, 8, working_memory=4096)


def model_cases(model):
    from train_glyphs import drawings

    rng = random.Random(604)
    given = [[0] * 64, [16] * 64, *([rng.randint(0, 16) for _ in range(64)] for _ in range(20))]
    given += drawings()
    for x in given:
        yield f"{text(x)}|{text(ref.run(model, x))}"


def small():
    """Every kind of tensor and operation in a few bytes, for the fuzzer."""
    t = [
        ref.Tensor((2, 2), 4, allowed=(-8, 8)),
        ref.Tensor((2, 3), 4, [16, -16, 8, 0, 1, -1]),
        ref.Tensor((3,), 8, [1, 2, 3]),
        *(ref.Tensor((2, 3), s) for s in (8, 4, 4)),
        ref.Tensor((2,), 0),
    ]
    ops = [("matmul", (0, 1, 2), 3, 0), ("rescale", (3,), 4, 4), ("relu", (4,), 5, 0), ("argmax", (5,), 6, 0)]
    return ref.Model(t, ops, 0, 6, working_memory=128)


def files():
    model = glyphs()
    yield OPS, ("\n".join(operators()) + "\n").encode()
    yield MODEL, fzmodel.write(model)
    yield SMALL, fzmodel.write(small())
    yield CASES, ("\n".join(model_cases(model)) + "\n").encode()


def main():
    if sys.argv[1:] not in (["write"], ["check"]):
        print(__doc__, file=sys.stderr)
        return 2
    wrong = 0
    for path, content in files():
        if sys.argv[1] == "write":
            path.write_bytes(content)
        elif not path.exists() or path.read_bytes() != content:
            print(f"{path.relative_to(ROOT)} is not what the reference gives", file=sys.stderr)
            wrong = 1
    return wrong


if __name__ == "__main__":
    sys.exit(main())
