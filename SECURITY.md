# Security policy

## Supported versions

- **No releases.** Nothing has been released.
- **Best-effort maintenance.** Only the default branch is maintained, on a best-effort basis.
- **Not production software.** FZKML OS is research software: it is not production-ready, not audited, and comes with no security support commitment.
- **What may be claimed.** No security property may be claimed unless retained evidence shows it (ADR 0001, ADR 0005).

## Reporting a vulnerability

**Do not open a public issue, pull request or discussion with vulnerability
details, exploit inputs or affected users' data.**

The intended private route is GitHub's
[private vulnerability reporting](https://github.com/FZKML/fzkml-os/security/advisories/new)
for this repository.

**Status on 2026-12-08: not yet operational.**

- **Not enabled.** GitHub's API reports private vulnerability reporting as disabled for FZKML/fzkml-os. A maintainer must enable it under **Settings → Code security**.
- **Delivery not tested.** After enabling it, the maintainer sends one benign test report and records its non-sensitive outcome here. Enabling the setting alone does not prove that reports are delivered.

Until then, report through FZKML/fzkml's
[security policy](https://github.com/FZKML/fzkml/blob/main/SECURITY.md).
It has a private route monitored by the same founding maintainer. Say that
the report concerns FZKML/fzkml-os.

Include:

- the affected commit;
- how to reproduce it;
- the impact;
- your assumptions.

Do not send credentials or private datasets. Ask for a suitable transfer
arrangement if a reproduction needs sensitive inputs.

## What is in scope

- **Code in this repository:**
  - the loaders, the kernel and its BootInfo validation;
  - drivers, services and image tooling;
  - CI workflows and scripts.
- **Pinned FZKML/fzkml material.** Fixtures and code imported from FZKML/fzkml at a pinned commit, as far as this repository's use of them is concerned.
- **Code that belongs upstream.** Report flaws in the protocol, in the hosted runtime, or in FZKML/fzkml's own code to FZKML/fzkml.

## Handling and disclosure

The founding maintainer owns acknowledgement, private triage, fixes and
advisory publication. Responses are best effort, with no promised turnaround.

1. Acknowledge the report privately and agree on a channel.
2. Reproduce it with minimal inputs, limit access, and assess affected commits and severity.
3. Fix it with a regression test in a private advisory or fork. Do not expose the report through public CI logs, branches or fixtures.
4. Agree on the disclosure timing and on credit with the reporter, and coordinate with FZKML/fzkml when it is affected.
5. Publish the fix, the affected commits and the limitations, with an advisory when disclosure is appropriate.
