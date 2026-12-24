# fzkml-elf corpus (KOS-102)

ELF64 images, valid and malformed. `MANIFEST` names for each file the
limits profile to parse it with (`kernel` is `Limits::KERNEL`; `process` is `Limits::PROCESS`; `small` is
described in the MANIFEST header) and the result `fzkml_elf::parse` must
give: `ok`, or the `ElfError` code and name. Every error code has at least
one file.

The files are written by
[`tools/fixtures/elf_corpus.py`](../../../../tools/fixtures/elf_corpus.py),
which packs the ELF and program headers by hand and does not use the crate.
`tests/corpus.rs` checks every MANIFEST line. The files also seed the fuzz
target in CI (`tools/ci/os-fuzz.sh`).

To change the corpus, change the script, then:

```bash
tools/fixtures/elf_corpus.py write
```

CI runs `tools/fixtures/elf_corpus.py check`.
