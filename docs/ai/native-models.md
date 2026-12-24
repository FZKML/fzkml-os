# Native models: what exists

Host-side groundwork for KOS-602, KOS-603 and KOS-604
([#90](https://github.com/FZKML/fzkml-os/issues/90),
[#91](https://github.com/FZKML/fzkml-os/issues/91),
[#92](https://github.com/FZKML/fzkml-os/issues/92)).

**It follows ADR 0013, which is proposed and not accepted**
([PR 182](https://github.com/FZKML/fzkml-os/pull/182)). That ADR waits for gate G3
and for the maintainer's choice of a reference model. If it changes, this changes.
No service uses these crates, and nothing here ran on FZKML OS: every result below
is from the host.

## Parts

| Part | What it does |
|---|---|
| `crates/fzkml-tensor` | Shapes, tensors, and the four operations: `matmul`, `rescale`, `relu`, `argmax` |
| `crates/fzkml-model-format` | Reads a `.fzmodel` file. The layout is in its crate documentation |
| `crates/fzkml-graph` | Checks a graph, plans it, and runs the plan |
| `tools/ai/reference.py` | The same operations in Python, written from the ADR. Python's integers do not overflow, so it says what is right |
| `tools/ai/fzmodel.py` | Writes the format, independently of the reader |
| `tools/ai/make_vectors.py` | Makes the test vectors. `check`, in `tools/ci/os-build.sh`, fails if a committed one differs |

## What is refused, and when

1. **Reading.** Size, magic number, version and counts, then the digest or the
   signature, and only then the tables. A signature is checked by the caller's
   `Judge`: no key or signature scheme is decided here.
2. **Planning.** Shapes, scales, order, and unused tensors. From the weights and the
   range the file allows for its input, the planner computes the range of every
   tensor. **A graph in which any allowed input could overflow is refused**, so a
   planned run cannot fail that way. Memory and steps are known before the run, and
   are checked against the limits.
3. **Running.** The input's length and every value. The caller is asked before each
   operation whether to go on.

A step is one multiplication or one element, so the count of steps does not depend
on the input. It is not a time: no time was measured.

## The stand-in model

`glyphs-v0` exists so that the tests have a trained model with real weights.

- It has layers of 64, 32 and 10, with 2,410 constants, in 10,256 bytes.
- **It is not the reference model of KOS-601.** The maintainer has not chosen one.
- Its data are drawings of digits made by `tools/ai/train_glyphs.py`: no dataset
  was downloaded, so no dataset licence applies. It gets 91.7 % of them right, which
  says nothing about handwriting.
- Training uses NumPy and is run by hand. The weights are committed in
  `tools/ai/glyphs-v0.json`. Neither CI nor a build needs NumPy.
- Its signature field is zero. Tests name it by digest.

## Checks

| Check | Result on the host |
|---|---|
| Operations against the Python reference | 116 vectors, equal, including those that must not fit |
| `glyphs-v0` against the Python reference | 32 inputs, all ten outputs equal |
| One wrong field at a time, in the file | 52 cases, each refused with the error meant for it |
| Fuzz target `model`: read, plan, run | 4.8 million inputs in a minute, no failure |
| The same with the range check removed | Found in one second (`tools/ci/fuzz-seeded.sh`) |

## Missing

- `model-runtime`, the service that would hold a model and run it (KOS-605,
  [#93](https://github.com/FZKML/fzkml-os/issues/93)), and any run under QEMU.
- The reference model, its data and their licences (KOS-601,
  [#89](https://github.com/FZKML/fzkml-os/issues/89)).
- A signature scheme for models, and who may sign one (KOS-701,
  [#97](https://github.com/FZKML/fzkml-os/issues/97)).
