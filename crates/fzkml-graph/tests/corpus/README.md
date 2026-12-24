# fzkml-graph corpus (KOS-603, KOS-604)

`small.fzmodel` has every kind of tensor and operation. `tools/ai/make_vectors.py`
wrote it. It seeds the fuzz target in CI (`tools/ci/os-fuzz.sh`), which reads, plans
and runs what it is given.
