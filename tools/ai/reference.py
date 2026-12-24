"""The reference for `fzkos-int-1` (KOS-602, ADR 0013, proposed): what each operator
gives, in integers and fractions of any size.

It is written from the ADR and shares no code with the Rust crates. Slow on purpose.
Values are Python integers; a tensor is a flat list and its shape.
"""

from dataclasses import dataclass, field
from fractions import Fraction

INT32 = range(-(2**31), 2**31)


class OutOfRange(Exception):
    """A value that `fzkos-int-1` does not have. It never wraps or saturates."""


def fits(values):
    for v in values:
        if v not in INT32:
            raise OutOfRange(v)
    return list(values)


def rescale(x, shift):
    # Python rounds a fraction's tie to the even neighbour.
    return fits([round(Fraction(v, 2**shift)) for v in x])


def relu(x):
    return [v if v > 0 else 0 for v in x]


def rows(x, width):
    return [x[i : i + width] for i in range(0, len(x), width)]


def argmax(x, width):
    return [row.index(max(row)) for row in rows(x, width)]


def matmul(x, weights, bias):
    columns = list(zip(*rows(weights, len(bias)), strict=True))
    out = []
    for row in rows(x, len(columns[0])):
        for column, b in zip(columns, bias, strict=True):
            out.append(sum(a * w for a, w in zip(row, column, strict=True)) + b)
    return fits(out)


@dataclass
class Tensor:
    shape: tuple
    scale: int
    values: list | None = None
    """Of a constant."""
    allowed: tuple | None = None
    """Of the input: the least and the greatest value."""


@dataclass
class Model:
    tensors: list
    ops: list
    """(name, tensors read, tensor written, shift)"""
    input: int
    output: int
    working_memory: int
    trailer: bytes = field(default=bytes(96))


def run(model, given):
    """The output of `model` for the list `given`."""
    values = [t.values for t in model.tensors]
    values[model.input] = given
    for name, read, out, shift in model.ops:
        x = values[read[0]]
        width = model.tensors[read[0]].shape[-1]
        if name == "matmul":
            values[out] = matmul(x, values[read[1]], values[read[2]])
        elif name == "rescale":
            values[out] = rescale(x, shift)
        elif name == "relu":
            values[out] = relu(x)
        else:
            assert name == "argmax", name
            values[out] = argmax(x, width)
    return values[model.output]
