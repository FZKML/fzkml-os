# Governance records

| File | What it is | Checked by |
|---|---|---|
| [`kos-registry.json`](kos-registry.json) | Every KOS ID and the issue that carries it; retired IDs; FZKML/fzkml's reserved ID namespaces | `tools/governance/kos_registry.py`, `governance` workflow |
| [`upstream-overlap-2026-12-08.md`](upstream-overlap-2026-12-08.md) | Search of FZKML/fzkml for overlapping kernel or portability work, with date and query terms | — (a dated record) |

The unsafe allow-list (`unsafe-allowlist.toml`) and the keys that may sign
unsafe changes (`allowed_signers`) also live here (KOS-008,
[docs/UNSAFE-POLICY.md](../docs/UNSAFE-POLICY.md)).

## The KOS registry

KOS IDs (`KOS-NNN`) name this repository's work items. The registry makes
three promises:

- **One issue per ID.** An ID names one issue, and that issue's title starts with the ID.
- **No reuse.** An ID is never reused. A withdrawn item moves to `retired`, with its issue
  number and a reason, and its ID stays taken.
- **No upstream IDs.** No KOS ID uses FZKML/fzkml's namespaces: the `OS-01`…`OS-36` plan of its
  OS-26 epic ([FZKML/fzkml#214](https://github.com/FZKML/fzkml/issues/214),
  tracked in [FZKML/fzkml#234](https://github.com/FZKML/fzkml/issues/234)),
  and its `CI-`, `GOV-`, `LANG-` and `FZK-R` items. OS-26 tracks the hosted
  runtime, and that work stays upstream. This repository depends on upstream
  one way, at a pinned commit (ADR 0001).

Checks:

```bash
# The registry file alone (offline)
python3 -I tools/governance/kos_registry.py check

# Against GitHub
gh api 'repos/FZKML/fzkml-os/issues?state=all&per_page=100' --paginate --slurp > issues.json
python3 -I tools/governance/kos_registry.py check --issues issues.json

# Register newly filed issues (adds; never renumbers or removes)
python3 -I tools/governance/kos_registry.py write --issues issues.json

# Everything CI runs, including the negative cases
tools/ci/governance.sh issues.json
```

When the `governance` workflow runs, and what it does:

- **On pushes to `main`, on PRs, weekly, and when an issue is opened or edited.** It exports this repository's issues and checks the registry against them.
- **Upstream.** When FZKML/fzkml's issues can be read, it also checks that no upstream title uses a KOS ID. A plan ID upstream adds beyond the reserved list is reported as a warning, not a failure.
- **New issues.** An issue titled with an unregistered KOS ID fails the check until the registry is updated in a PR.

## Sign-offs

The same workflow's `dco` job checks DCO sign-offs on PRs
(`tools/governance/dco.py`). It reports, and does not fail, until a
maintainer sets the repository variable `DCO_ENFORCE`. CONTRIBUTING.md
explains why.
