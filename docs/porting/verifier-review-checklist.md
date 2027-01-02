# Review checklist: verifier porting matrix (KOS-013)

For the upstream editor of the verifier. [KOS-013](https://github.com/FZKML/fzkml-os/issues/14)
needs this review. **Nobody has filled it in.** The reviews on
[FZKML/fzkml#409](https://github.com/FZKML/fzkml/pull/409) are about that code, not
about this page.

Reviewed: [`verifier-matrix.md`](verifier-matrix.md) at commit `____` of this repository.

| # | Question | Where | Answer |
|---|---|---|---|
| 1 | Are all modules on the path of `verify_envelope` listed, each in the right class? | Module classification | |
| 2 | Does the host-call table miss a call on that path? It was made by reading, not by a tool | Host-call inventory | |
| 3 | Is the split of `keys.rs`, `crypto.rs` and `roles.rs` the one upstream wants? | Module classification | |
| 4 | Is the resolution of each of B1 to B9 right, and is the owner right? | Blockers | |
| 5 | B7: does "no operating-system randomness" say what was decided? | Provenance | |
| 6 | `main` now has key kind 4. Does the extracted crate have to know it? | Provenance | |
| 7 | Is there a change on `main` since `856853958433` that alters a verdict, and is not listed? | Reconciliation | |
| 8 | Which files of the receipt verifier move, and when? | B5 | |

| | |
|---|---|
| Reviewer | |
| Date | |
| Result: accepted, or changes wanted | |
| Link to the review | |
