---
name: KOS work item
about: One scoped piece of work with the fields every KOS issue carries
title: "KOS-NNN: "
---

<!--
Title: "KOS-NNN: <imperative summary>". Take the next free number in the
epic's hundred (KOS-1xx for KOS-100, and so on), never a registered or
retired one (governance/kos-registry.json), and never an FZKML/fzkml ID
(OS-, CI-, GOV-, LANG-, FZK-R). After filing, register it:
python3 -I tools/governance/kos_registry.py write --issues EXPORT
Vulnerabilities go through SECURITY.md, never an issue.
-->

**Epic:** KOS-N00 (#) · **Owner role:** · **Estimate:** focused person-days (unvalidated range)

## Scope
-

## Prerequisites
<!-- KOS IDs with issue numbers, or "None". Then one of:
"Parallelizable once its prerequisites are merged." or
"Serialized: an ABI or governance decision that blocks parallel work until merged." -->

## Acceptance test
<!-- A check someone else can run, with the result that counts as passing. -->

## Evidence artifact
<!-- The file, log or record kept in the repository as proof. -->

## Required review
<!-- Maintainer review; add unsafe-review, upstream or hardware reviewers where they apply. -->

## Failure path
If the acceptance test cannot be met, keep the issue open, record the measured gap in a comment and do not advance the dependent gate.

## Assumptions
<!-- Optional: what this item takes as given; delete the section if none. -->
