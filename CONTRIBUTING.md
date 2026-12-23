# Contributing

FZKML OS is research software. Read the [README](README.md) and
[ADR 0001](docs/adr/0001-scope-and-independence.md) first: they say what this
repository owns, what it consumes from
[FZKML/fzkml](https://github.com/FZKML/fzkml), and what may be claimed.

## Work items

- **Use an existing item.** Every piece of work has an issue with a `KOS-NNN` ID, filed with the
  [work item template](.github/ISSUE_TEMPLATE/kos-work-item.md). The issue
  fields (epic, owner role, estimate, scope, prerequisites, acceptance test,
  evidence artifact, required review, failure path) are the contract the PR
  is reviewed against.
- **Claim it before you start.** Claim an issue by assigning yourself and commenting with the branch you will
  use. Check its prerequisites: work marked *serialized* waits until those
  are merged.
- **Registering IDs.** A new ID is registered in
  [`governance/kos-registry.json`](governance/kos-registry.json). It must
  never reuse a registered or retired ID, and never take an ID from
  FZKML/fzkml's namespaces (`OS-`, `CI-`, `GOV-`, `LANG-`, `FZK-R`). Run
  `python3 -I tools/governance/kos_registry.py write --issues EXPORT` after
  filing the issue (see [governance/README.md](governance/README.md)).
- **Upstream work stays upstream.** Work on the hosted runtime belongs to FZKML/fzkml's OS-26 epic
  ([FZKML/fzkml#234](https://github.com/FZKML/fzkml/issues/234)), not here.
  Changes that must land upstream (for example the portable verifier,
  KOS-314) follow FZKML/fzkml's own contribution rules.

## Pull requests

- **Scope.** Keep a PR to one work item and use the [PR template](.github/pull_request_template.md).
- **Evidence.** Link the exact commands you ran, their results, the evidence artifacts,
  and what you did not test.
- **Required checks.** CI must pass. A failing check is fixed, not skipped. A test is never
  disabled to get green.
- **Unsafe code.** Unsafe code follows the unsafe policy (KOS-008,
  `docs/UNSAFE-POLICY.md`): the `unsafe-review` label and a maintainer's
  signed sign-off. Reviews count too only when `[review] count_reviews` is
  true, which it is not while agents act with the maintainer's account.
- **Dependencies.** New dependencies follow the dependency policy and ledger
  (KOS-009, `docs/DEPENDENCY-POLICY.md` and `compliance/`).
- **Hardware claims.** Hardware results need retained evidence (ADR 0005). A QEMU result is
  never reported as a hardware result.

## Licence and provenance

- **Original work.** Contributions are under [Apache-2.0](LICENSE).
- **Third-party material.** Identify all copied, adapted or generated material, with its source,
  terms and changes.
- **Fixtures.** Fixtures imported from FZKML/fzkml are byte-exact copies at a pinned
  commit ([fixtures/pilot-a1/README.md](fixtures/pilot-a1/README.md)) and are
  never regenerated here.
- **Authority.** Confirm that you have the authority to contribute, including any employer
  permission. A GitHub account does not establish it.

## Developer Certificate of Origin 1.1

This repository follows FZKML/fzkml's sign-off rule. Read the verbatim
[DCO](DCO) before certifying a contribution, then sign off each commit with
your own name and an email address you may publish:

```bash
git config user.name 'Your Name'
git config user.email 'your-public-email@example.org'
git commit -s
```

A GitHub noreply address is acceptable. Names, emails and sign-offs are
public and kept indefinitely.

**What a sign-off is.** A `Signed-off-by: Name <email>` trailer certifies the DCO. It is not a
copyright assignment, not a cryptographic signature (`git commit -S` is
separate), and not a legal check.

**Who needs one.** The author and every `Co-authored-by` identity of a commit need a matching
trailer. Never add a sign-off for another person, and never sign off work
you cannot certify.

**Commits made with an AI agent.** An agent cannot certify the DCO, and a
sign-off trailer in an agent's name certifies nothing. For a pull request
prepared by the maintainer's agents, the maintainer certifies its commits
under the DCO by merging it. The merge, made or enabled by the maintainer's
own hand and never by an agent, is the record. So the maintainer reads the
pull request's *Provenance and licensing* section before merging. This does
not cover commits by other people, who sign off themselves, or commits merged
before this rule.

**Adding a sign-off afterwards.** For an unpublished latest commit:

```bash
git commit --amend --no-edit --signoff
```

**Updating your branch.** Update a branch locally with `git merge --signoff origin/main` or
`git rebase --signoff origin/main`. Like upstream after FZKML/fzkml#312, the
check exempts one kind of unsigned commit: a two-parent merge whose tree
equals the automatic merge of its parents, which is what GitHub's
**Update branch** button makes on a conflict-free branch. A merge with a
conflict resolution needs a sign-off.

### Sign-off enforcement

The `dco` job of the [`governance`](.github/workflows/governance.yml)
workflow runs `tools/governance/dco.py` on every PR. You can run it locally
before pushing:

```bash
python3 -I tools/governance/dco.py origin/main HEAD
```

**Current mode.** It **reports** missing sign-offs in the job summary, but does not fail.
It starts failing when a maintainer sets the repository variable
`DCO_ENFORCE` to `true`.

**Why it waits.** Two things have to be settled before that switch:

- **Earlier commits.** No commit in this repository so far carries a sign-off, because
  none was certified by a person. Enforcement applies from the PR where it is
  switched on.
- **AI-assisted commits.** The maintainer certifies these by merging (above).
  The check runs before the merge and cannot see that, and it implements
  upstream's rule, which asks for a sign-off from every author and co-author.
  So it still reports such commits as missing sign-offs. With `DCO_ENFORCE`
  on it would block them, unless the check is changed first.

## Security issues and conduct

- **Vulnerabilities.** Do not file vulnerabilities as issues; see [SECURITY.md](SECURITY.md).
- **Conduct.** Community conduct is covered by [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
