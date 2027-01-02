# ADR 0013: Native AI runtime, numeric behaviour and model format

Status: proposed (KOS-601, [#89](https://github.com/FZKML/fzkml-os/issues/89)).
Decision owner: maintainer. Approval: pending.

**Prerequisite not met.** KOS-601 waits for gate G3 (KOS-318,
[#61](https://github.com/FZKML/fzkml-os/issues/61)), which is open. This draft is
written early so that it can be reviewed. It should not be accepted, and nothing
that depends on it should be merged, before G3.

Related records: scope and claims, [ADR 0001](0001-scope-and-independence.md);
the trusted computing base, [ADR 0002](0002-microkernel-and-tcb.md); the process
ABI, [ADR 0008](0008-process-and-ipc-abi.md).

## Question

Which model runs first, how exactly must its result match a reference, and how does
a model get onto the machine without its file being trusted?

**What a result means.** A correct inference shows that this runtime computed this
function on this input. It is not evidence that the model was trained correctly,
that a training protocol was followed, that the model is accurate or safe, or that
anything was proved in zero knowledge.

## Decision

**Proposed:**

1. **Reference model:** `digits-mlp-v1`, a small classifier of handwritten digits.
2. **Numbers:** integers only in version 1. Results match the reference exactly.
3. **Package:** a small binary format of our own, `.fzmodel`, checked in a fixed
   order before any tensor is read.
4. **Execution:** a static graph whose memory use and largest possible values are
   computed before it runs.

## The reference model

| Property | Value |
|---|---|
| Input | 64 integers from 0 to 16: an 8 × 8 image |
| Layers | Fully connected 64 → 32, ReLU, fully connected 32 → 10 |
| Parameters | 2,410 integers |
| Output | 10 integers; the class is the index of the largest, the lowest index if equal |
| Data | The digits set shipped with scikit-learn, a copy of the test part of UCI's "Optical Recognition of Handwritten Digits" |
| Weights | Trained once by a script in this repository, then committed with their digest |

Training uses floating point and need not give the same bits on another machine, so
the **committed integer weights** are the reference, not the training script.

**Why not upstream's model?** `pilot-a1-scalar` has a single weight. It would test no
matrix, no memory planning and no useful shape limit. It is kept as a conformance
case for rounding (below).

**Why not a published pre-trained model?** The usual ones need softmax, layer
normalisation and floating point, and are far larger. That is a second model, once
this path works.

**Before the data is committed,** its terms have to be checked at the source and
recorded. scikit-learn's own licence does not settle the terms of the data.

### Measured before proposing

A prototype was trained three times (seeds 0 to 2) for each of two widths, then its
weights were rounded to multiples of 1/16. Every fifth image was held out (360 of
1,797).

| Hidden width | Accuracy, floating point | Accuracy, integers at scale 16 |
|---|---|---|
| 16 | 0.969, 0.978, 0.972 | 0.961, 0.978, 0.969 |
| 32 | 0.978, 0.978, 0.981 | 0.978, 0.975, 0.981 |

For width 32, the largest value that *any* allowed input could produce was below
45,000, so 32-bit sums cannot overflow. Exact ties in rounding did occur (about 700
in the 11,520 hidden values), so the tie rule is really exercised.

These figures only show that the design is workable. The held-out images may come
from the same writers as the training images, so they are not an estimate of accuracy
on new writers. The prototype is not in the repository, and its weights are not the
reference weights.

## Numeric rules

**Where upstream's contract applies, it decides.** `fzknum-1.0.0` covers one relation:
one feature, three clients, scale 16, inputs from −32 to 32. It lists other shapes and
other operators as unsupported. Code that computes that relation follows it exactly,
and is tested against upstream's `numeric-v1` vectors.

**This runtime therefore needs its own contract,** named `fzkos-int-1`. It uses
upstream's rounding rule but does not claim to be upstream's contract.

| Rule | `fzkos-int-1` |
|---|---|
| Values | Signed 32-bit integers with a fixed scale per tensor |
| Sums of products | Signed 64-bit |
| Rescaling | Divide by a power of two, round to nearest, ties to even |
| Overflow | Never wraps and never saturates. A graph that could overflow is refused before it runs; an input outside its declared range is an error |
| Order of operations | Cannot change the result, because integer sums are exact |

**Operators in version 1:** matrix product with bias, rescale, ReLU, argmax. Nothing
else is implemented until a reference model needs it.

KOS-602 ([#90](https://github.com/FZKML/fzkml-os/issues/90)) also names
elementwise operators, normalisation, and quantising. Its scope limits them to what
the reference model needs, so with this model they are left out.

**Floating point** is not in version 1. If a later model needs it, it gets its own
contract, naming for each operator the allowed error, how the error is measured, and
the reference that defines the right answer. It never replaces an integer path. It
also waits for the decision on SSE and AVX state (ADR 0008, A1), which version 1 does
not need.

**The reference** is a Python program using arbitrary-precision integers and
fractions. It shares no code with the Rust implementation. Each operator and the whole
model have vectors made by it, including ties, negative values and the range limits.

## The package

A `.fzmodel` file is little-endian and has four parts: a fixed header, a table of
tensors, a table of operations, and the tensor data. There are no names to resolve, no
expressions, no compression and no code.

**Limits for version 1**

| Limit | Value |
|---|---|
| File | 16 MiB |
| Tensors | 256 |
| Dimensions of a tensor | 4 |
| Elements of a tensor | 2^22 |
| Operations | 256 |
| Declared working memory | 64 MiB |

A lower limit may be set when the service starts. The file cannot raise any limit.

**Order of checks.** The first failure decides the error, and nothing is allocated
from a value in the file before step 5:

1. the file size is within the limit;
2. the header is exact: magic, version, contract name, and counts within their limits;
3. SHA-256 over the whole package except the signature matches the expected digest;
4. the signature over that digest is valid for a key allowed to sign models;
5. every table entry is in range: dimensions, products of dimensions without overflow,
   and data that lies inside the file, does not overlap and leaves no gap;
6. the graph is valid (below).

**The digest in the file is not trusted by itself.** The caller names the package it
wants by digest, or the signature vouches for it. A file that is only consistent with
itself is refused.

The signature is Ed25519 with its own domain label, so that a signature made for
another purpose cannot be reused. Checking goes through `cryptod` (KOS-507). A signed
model is an *approved* model. It is not shown to be correct or safe.

**Why not ONNX or safetensors?** ONNX is a protobuf format with a very large set of
operators, far more parser than this needs. safetensors is simple, but holds tensors
only: the graph, limits, contract name and signature would need a second file. Host
tools may convert from either.

## From file to result

```mermaid
flowchart LR
    F["Package"] --> C["Checks 1–5"]
    C --> G["Graph check"]
    G --> P["Plan: order, memory, value ranges"]
    P --> R["Scalar CPU backend"]
    R --> O["Result"]
```

- **Graph check.** Operations are listed in execution order, and each reads only what
  exists already, so there can be no cycle. Every shape is computed and compared with
  the declared one.
- **Plan.** It fixes where each tensor lives and gives the peak memory. From the
  declared input range and the actual weights it computes the largest value each step
  can reach. A graph over the memory limit, or that could overflow, is refused.
- **Backend.** One trait, one implementation: plain scalar loops. A SIMD version (with
  S02) must give the same bits. An accelerator would implement the same trait; none is
  planned here.
- **Service** (KOS-605, [#93](https://github.com/FZKML/fzkml-os/issues/93)). It holds no
  network and no key capability. All memory is reserved before the run. The service
  checks for cancellation between operations. If it does not stop in time, its
  supervisor kills the process, which frees everything (ADR 0008, teardown).

## Alternatives not chosen

| Alternative | Why not |
|---|---|
| Floating point with a tolerance from the start | Results depend on instruction set, order and compiler. An exact result is easier to test, and this model loses little by it |
| 8-bit integers with saturation | Smaller and faster, but saturation can hide an overflow. Can be added as another contract |
| Porting an existing runtime | Brings C++ or a large dependency tree, and an operator set nobody here would review |

## Open questions

| ID | Question | Recommended default | Owner | Needed by |
|---|---|---|---|---|
| M1 | Is `digits-mlp-v1` accepted as the reference model? | Yes | Maintainer | KOS-602 |
| M2 | May the digits data be redistributed here? | Commit only weights and a few test inputs, and only after the terms are recorded. If they do not allow it, use generated data | Maintainer | KOS-602 |
| M3 | Who may sign models, and how is a key withdrawn? | A key separate from every protocol role key | Maintainer | KOS-603, KOS-507 |
| M4 | Are the limits right? | Keep them; they are far above the first model's needs. Raise one only for a named model | Session C | KOS-603 |

## Consequences

- KOS-602 needs four operators. "Within the ADR tolerance" in its acceptance test has
  no case in version 1: every path is exact.
- KOS-604's planner also has to bound values, not only memory.
- KOS-603 can test checks 1, 2, 3 and 5 on a host. The signature check through
  `cryptod` waits for KOS-507.

## What this ADR does not decide

- Training on this OS, or proving an inference.
- Accelerators, SIMD and multi-threading.
- How models are distributed and updated (KOS-701, KOS-708).
