# fzkml-link corpus (KOS-505)

`two-messages.bin` seeds the fuzz target in CI (`tools/ci/os-fuzz.sh`). Its first byte
says into which pieces the stream is cut. Then come four records with tags of zeros:
`hel`, `lo` (the end of the first message), `x`, and the one that closes.
