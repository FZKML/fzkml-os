"""Write a model as `.fzmodel`, version 1 (KOS-603). The layout is described in
crates/fzkml-model-format/src/lib.rs; this writer shares no code with that reader.

It writes what it is given: whether the model is any good is for the reader."""

import hashlib
import struct

CODES = {"matmul": 1, "rescale": 2, "relu": 3, "argmax": 4}
NONE = 0xFFFFFFFF


def write(model):
    data = b""
    tensors = b""
    for t in model.tensors:
        kind = 0 if t.values is not None else 1 if t.allowed else 2
        least, greatest = t.allowed or (0, 0)
        at = len(data) if kind == 0 else 0
        dims = (*t.shape, *([0] * (4 - len(t.shape))))
        tensors += struct.pack("<BBHI4IQii", kind, len(t.shape), 0, t.scale, *dims, at, least, greatest)
        data += struct.pack(f"<{len(t.values)}i", *t.values) if kind == 0 else b""
    ops = b""
    for name, read, out, shift in model.ops:
        read = (*read, *([NONE] * (3 - len(read))))
        ops += struct.pack("<I3III", CODES[name], *read, out, shift)
    header = struct.pack("<8sII16s", b"FZMODEL1", 1, 0, b"fzkos-int-1")
    header += struct.pack("<IIQQII", len(model.tensors), len(model.ops), len(data), model.working_memory, model.input, model.output)
    return header + tensors + ops + data + model.trailer


def digest(file):
    return hashlib.sha256(file[:-96]).hexdigest()
