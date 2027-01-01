"""Tests for the lane contract and ci-summary in tools/ci/classify.py.

Run: python3 -I -m unittest discover -s tools/ci -p 'test_ci_contract.py'
"""

from __future__ import annotations

import copy
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import classify  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]
CALLED = [lane for lane in classify.LANES if classify.CONTRACT[lane]["state"] == "called"]
PLANNED = [lane for lane in classify.LANES if classify.CONTRACT[lane]["state"] == "planned"]


def with_planned(*lanes: str) -> dict:
    """This branch's contract with LANES declared planned. Tests of planned
    lanes use it, so they hold on a branch that carries those workflows."""
    contract = copy.deepcopy(classify.CONTRACT)
    for lane in lanes:
        contract[lane] = {"state": "planned", "workflow": classify.CONTRACT[lane]["workflow"],
                          "tracking": "test"}
    return contract


def without(needs: dict, *lanes: str) -> dict:
    """needs as a dispatcher that never had jobs for LANES would give it."""
    return {job: value for job, value in needs.items() if job not in lanes}


def drop_from_dispatcher(path: pathlib.Path, lane: str) -> None:
    """Take LANE out of a copy of ci.yml: its output, its job and its need."""
    text = path.read_text()
    start = text.index(f"  {lane}:\n    needs: classify\n")
    text = text[:start] + text[text.index("\n\n", start) + 2:]
    needs = next(line for line in text.splitlines() if line.startswith("    needs: [classify, "))
    text = text.replace(needs, needs.replace(f", {lane}", ""))
    path.write_text(text.replace(f"      {lane}: ${{{{ steps.classify.outputs.{lane} }}}}\n", ""))


BASE, HEAD = "a" * 40, "b" * 40


def verdict_for(paths: list[str] | None = None, **over) -> dict:
    v = classify.classify(paths or [])
    v.update(base=BASE, head=HEAD)
    v.update(over)
    return v


def needs_for(verdict: dict, results: dict[str, str] | None = None) -> dict:
    """needs as toJSON(needs) gives it: each called lane ran iff selected."""
    outputs = {"lanes": json.dumps(verdict)}
    needs: dict = {}
    for lane in CALLED:
        sel = verdict["lanes"][lane]
        outputs[lane] = "true" if sel else "false"
        needs[lane] = {"result": "success" if sel else "skipped", "outputs": {}}
    needs["classify"] = {"result": "success", "outputs": outputs}
    for lane, result in (results or {}).items():
        needs[lane]["result"] = result
    return needs


def judge(needs, event="pull_request", base=BASE, head=HEAD, contract=None) -> dict:
    return classify.summarize(needs, event, base, head, contract)


class Summary(unittest.TestCase):
    def assertFails(self, s: dict, fragment: str):
        self.assertFalse(s["ok"], s)
        self.assertTrue(any(fragment in f for f in s["failures"]),
                        f"no failure mentions {fragment!r}: {s['failures']}")

    # -- passing -------------------------------------------------------------

    def test_docs_only_passes_with_every_other_lane_skipped(self):
        v = verdict_for(["docs/adr/0006-memory.md", "README.md"])
        s = judge(needs_for(v))
        self.assertTrue(s["ok"], s["failures"])
        self.assertEqual(s["gaps"], [])
        self.assertEqual({r[0] for r in s["rows"] if r[2] == "passed"}, {"deps", "unsafe"})
        self.assertTrue(all("skipped" in r[2] for r in s["rows"]
                            if r[0] not in ("deps", "unsafe")))

    def test_success_of_every_selected_called_lane(self):
        v = verdict_for(["fixtures/pilot-a1/x.json", "tools/matrix/test_matrix.py"])
        s = judge(needs_for(v))
        self.assertTrue(s["ok"], s["failures"])

    def test_planned_lanes_are_named_gaps_not_silent(self):
        v = verdict_for(["kernel/src/vm.rs"])
        lanes = ("image", "kernel", "unsafe")
        s = judge(without(needs_for(v), *lanes), contract=with_planned(*lanes))
        self.assertTrue(s["ok"], s["failures"])
        gaps = {g.split(" ")[0] for g in s["gaps"]}
        self.assertEqual(gaps, {"image", "kernel", "unsafe"})
        self.assertIn("Coverage gaps", classify.render(s))

    def test_push_takes_every_lane(self):
        v = classify.everything("push runs every lane")
        v.update(mode="all", base=None, head=None)
        s = judge(needs_for(v), event="push", base=None, head=None)
        self.assertTrue(s["ok"], s["failures"])
        self.assertEqual({g.split(" ")[0] for g in s["gaps"]}, set(PLANNED))

    # -- failing: lane results -----------------------------------------------

    def test_failure(self):
        v = verdict_for(["kernel/src/vm.rs"])
        self.assertFails(judge(needs_for(v, {"qemu": "failure"})), "qemu: selected and failure")

    def test_cancellation(self):
        v = verdict_for(["kernel/src/vm.rs"])
        self.assertFails(judge(needs_for(v, {"build": "cancelled"})), "build: selected and cancelled")

    def test_selected_but_skipped(self):
        # e.g. the job's `if` reads a misspelt output and never runs
        v = verdict_for(["kernel/src/vm.rs"])
        self.assertFails(judge(needs_for(v, {"build": "skipped"})), "build: selected and skipped")

    def test_partial_matrix(self):
        # A reusable workflow whose matrix had one leg fail reports failure
        # for the whole call even when the other legs passed.
        v = verdict_for(["fixtures/pilot-a1/x.json"])
        needs = needs_for(v, {"fixtures": "failure"})
        needs["fixtures"]["outputs"] = {"legs": "fixtures=success hosted-baseline=failure"}
        self.assertFails(judge(needs), "fixtures: selected and failure")

    def test_unexpected_execution(self):
        v = verdict_for(["docs/x.md"])
        self.assertFails(judge(needs_for(v, {"qemu": "success"})), "qemu: not selected but success")
        self.assertFails(judge(needs_for(v, {"qemu": "failure"})), "qemu: not selected but failure")

    def test_missing_job(self):
        v = verdict_for(["kernel/src/vm.rs"])
        needs = needs_for(v)
        del needs["build"]
        self.assertFails(judge(needs), "build: called lane has no job")

    def test_missing_job_even_when_not_selected(self):
        v = verdict_for(["docs/x.md"])
        needs = needs_for(v)
        del needs["fixtures"]
        self.assertFails(judge(needs), "fixtures: called lane has no job")

    def test_unknown_result(self):
        v = verdict_for(["kernel/src/vm.rs"])
        for bad in ("neutral", "", None, "SUCCESS"):
            with self.subTest(bad):
                self.assertFails(judge(needs_for(v, {"build": bad})), "unknown result")

    def test_unexpected_job_in_needs(self):
        v = verdict_for(["docs/x.md"])
        needs = needs_for(v)
        needs["docs"] = {"result": "success", "outputs": {}}
        self.assertFails(judge(needs), "'docs' in needs is not a called lane")

    def test_no_lane_can_miss_the_gate(self):
        # Every lane, os-kernel among them, on a pull request and on a push:
        # any state but success fails, whatever the other lanes did.
        pr = verdict_for(["Cargo.lock"])
        push = classify.everything("push runs every lane")
        push.update(mode="all", base=None, head=None)
        for event, v, base, head in (("pull_request", pr, BASE, HEAD), ("push", push, None, None)):
            self.assertTrue(judge(needs_for(v), event, base, head)["ok"])
            for lane in classify.LANES:
                for bad in ("failure", "cancelled", "skipped", "neutral", "timed_out",
                            "action_required", "Success", "", None, True, ["success"]):
                    with self.subTest(event=event, lane=lane, result=bad):
                        self.assertFails(judge(needs_for(v, {lane: bad}), event, base, head),
                                         f"{lane}: ")
                for malformed in (None, "success", [], {}, {"outputs": {}}):
                    with self.subTest(event=event, lane=lane, job=malformed):
                        needs = needs_for(v)
                        needs[lane] = malformed
                        self.assertFails(judge(needs, event, base, head), f"{lane}: ")
                with self.subTest(event=event, lane=lane, job="missing"):
                    self.assertFails(judge(without(needs_for(v), lane), event, base, head),
                                     f"{lane}: called lane has no job")

    # -- failing: the verdict ------------------------------------------------

    def test_classify_failed(self):
        v = verdict_for(["docs/x.md"])
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result):
                needs = needs_for(v)
                needs["classify"]["result"] = result
                self.assertFails(judge(needs), "classify did not succeed")
        needs = needs_for(v)
        del needs["classify"]
        self.assertFails(judge(needs), "classify did not succeed (missing)")

    def test_omitted_verdict_key(self):
        for key in ("version", "mode", "full", "full_reasons", "changed", "lanes", "why"):
            with self.subTest(key):
                v = verdict_for(["docs/x.md"])
                needs = needs_for(v)
                del v[key]
                needs["classify"]["outputs"]["lanes"] = json.dumps(v)
                self.assertFails(judge(needs), f"omits {key!r}")

    def test_omitted_lane_in_verdict(self):
        v = verdict_for(["docs/x.md"])
        needs = needs_for(v)
        del v["lanes"]["unsafe"]
        needs["classify"]["outputs"]["lanes"] = json.dumps(v)
        self.assertFails(judge(needs), "the verdict's lanes")

    def test_unknown_lane_in_verdict(self):
        v = verdict_for(["docs/x.md"])
        needs = needs_for(v)
        v["lanes"]["docs"] = True
        needs["classify"]["outputs"]["lanes"] = json.dumps(v)
        self.assertFails(judge(needs), "the verdict's lanes")

    def test_malformed_verdict(self):
        v = verdict_for(["docs/x.md"])
        for bad in ("", "{", "null", "[]", '{"lanes": "all"}'):
            with self.subTest(bad):
                needs = needs_for(v)
                needs["classify"]["outputs"]["lanes"] = bad
                self.assertFalse(judge(needs)["ok"])
        needs = needs_for(v)
        v["lanes"]["build"] = "yes"
        needs["classify"]["outputs"]["lanes"] = json.dumps(v)
        self.assertFails(judge(needs), "is not true or false")
        self.assertFails(judge("not json at all"), "needs is not an object")

    def test_wrong_verdict_version(self):
        v = verdict_for(["docs/x.md"], version=1)
        self.assertFails(judge(needs_for(v)), "verdict version 1")

    def test_classify_output_disagrees_with_verdict(self):
        v = verdict_for(["kernel/src/vm.rs"])
        needs = needs_for(v)
        needs["classify"]["outputs"]["build"] = "false"
        needs["build"]["result"] = "skipped"
        self.assertFails(judge(needs), "build: classify output false disagrees")
        needs["classify"]["outputs"]["build"] = "maybe"
        self.assertFails(judge(needs), "is not true or false")

    def test_base_and_head_must_be_this_events(self):
        v = verdict_for(["docs/x.md"])
        self.assertFails(judge(needs_for(v), base="c" * 40), "the event is")
        self.assertFails(judge(needs_for(v), head="c" * 40), "the event is")
        self.assertFails(judge(needs_for(v), base=None), "no base or head")

    def test_pull_request_must_be_classified_by_diff(self):
        v = classify.everything("x")
        v.update(mode="all", base=None, head=None)
        self.assertFails(judge(needs_for(v)), "not by its diff")

    def test_push_must_not_be_classified_by_diff(self):
        v = verdict_for(["docs/x.md"])
        self.assertFails(judge(needs_for(v), event="push"), "must take every lane")
        self.assertFails(judge(needs_for(v), event=None), "no event given")


class RealRun(unittest.TestCase):
    """CI run 48537040976 at 3a82a7b: ci-summary passed while os-unsafe failed."""

    def setUp(self):
        # Its verdict: a push, full coverage, every lane selected; only the
        # four called lanes ran, all green.
        self.v = classify.everything("push runs every lane")
        self.v.update(mode="all", base=None, head=None)
        self.needs = without(needs_for(self.v), "deps", "unsafe", "fuzz", "image", "kernel",
                             "repro")
        self.then = with_planned("deps", "fuzz", "image", "kernel", "repro")
        self.then["unsafe"] = {"state": "separate", "workflow": "os-unsafe.yml", "check": "audit"}

    def test_new_summary_names_the_unsafe_gap(self):
        # The contract main had then: os-unsafe planned.
        self.then["unsafe"] = with_planned("unsafe")["unsafe"]
        s = judge(self.needs, event="push", base=None, head=None, contract=self.then)
        self.assertTrue(s["ok"], s["failures"])
        self.assertIn("unsafe", {g.split(" ")[0] for g in s["gaps"]})

    def test_that_branch_cannot_hide_os_unsafe(self):
        # 3a82a7b had .github/workflows/os-unsafe.yml with its own
        # pull_request trigger. With the lane contract the branch must say
        # how that lane runs: as `planned` --check-contract refuses it...
        with tempfile.TemporaryDirectory() as tmp:
            shutil.copytree(ROOT / ".github", pathlib.Path(tmp, ".github"))
            drop_from_dispatcher(pathlib.Path(tmp, ".github/workflows/ci.yml"), "unsafe")
            pathlib.Path(tmp, ".github/workflows/os-unsafe.yml").write_text(
                "name: os-unsafe\non:\n  pull_request:\n  push:\n    branches: [main]\n"
                "jobs:\n  audit:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: exit 1\n")
            errors = classify.check_contract(tmp, with_planned("unsafe"))
            self.assertTrue(any("unsafe: planned, but os-unsafe.yml exists" in e for e in errors),
                            errors)
            # ...as `separate` it passes but names the check to require...
            contract = copy.deepcopy(classify.CONTRACT)
            contract["unsafe"] = {"state": "separate", "workflow": "os-unsafe.yml",
                                  "check": "audit"}
            self.assertEqual(classify.check_contract(tmp, contract), [])
            s = judge(self.needs, event="push", base=None, head=None, contract=self.then)
            self.assertTrue(s["ok"], s["failures"])
            unsafe = [r for r in s["rows"] if r[0] == "unsafe"][0]
            self.assertIn("required separately as check `audit`", unsafe[2])
        # ...and as `called`, as it is now, the old needs (no unsafe job) fails.
        self.then["unsafe"] = {"state": "called", "workflow": "os-unsafe.yml"}
        s = judge(self.needs, event="push", base=None, head=None, contract=self.then)
        self.assertFalse(s["ok"])
        self.assertIn("unsafe: called lane has no job", s["failures"])


class Contract(unittest.TestCase):
    """--check-contract against the branch's own workflows, and mutations."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        shutil.copytree(ROOT / ".github", pathlib.Path(self.tmp.name, ".github"))
        self.wf = pathlib.Path(self.tmp.name, ".github", "workflows")

    def tearDown(self):
        self.tmp.cleanup()

    def edit(self, name: str, old: str, new: str):
        p = self.wf / name
        text = p.read_text()
        self.assertIn(old, text)
        p.write_text(text.replace(old, new, 1))

    def errors(self, contract=None) -> list[str]:
        return classify.check_contract(self.tmp.name, contract)

    def assertError(self, fragment: str, contract=None):
        errors = self.errors(contract)
        self.assertTrue(any(fragment in e for e in errors), f"{fragment!r} not in {errors}")

    def test_this_branch_agrees(self):
        self.assertEqual(classify.check_contract(ROOT), [])

    def test_every_lane_has_one_valid_entry(self):
        self.assertEqual(set(classify.CONTRACT), set(classify.LANES))
        for lane, entry in classify.CONTRACT.items():
            self.assertIn(entry["state"], classify.STATES, lane)

    def test_classifier_and_workflow_agree_on_called_lanes(self):
        jobs = classify.jobs((ROOT / ".github/workflows/ci.yml").read_text())
        self.assertEqual(set(jobs) - {"classify", "ci-summary"}, set(CALLED))
        for lane in CALLED:
            self.assertIn(lane, jobs["classify"]["outputs"])

    def test_stable_check_names(self):
        jobs = classify.jobs((ROOT / ".github/workflows/ci.yml").read_text())
        self.assertIn("classify", jobs)
        self.assertIn("ci-summary", jobs)
        self.assertNotIn("name", jobs["ci-summary"])

    def test_called_lane_job_removed(self):
        text = (self.wf / "ci.yml").read_text()
        start = text.index("  qemu:\n")
        end = text.index("\n\n", start) + 2
        (self.wf / "ci.yml").write_text(text[:start] + text[end:])
        self.assertError("ci.yml: no job 'qemu'")

    def test_lane_dropped_from_summary_needs(self):
        original = (self.wf / "ci.yml").read_text()
        for lane in classify.LANES:
            with self.subTest(lane):
                needs = next(line for line in original.splitlines()
                             if line.startswith("    needs: [classify, "))
                self.assertIn(f", {lane}", needs)
                (self.wf / "ci.yml").write_text(
                    original.replace(needs, re.sub(rf", {lane}(?=[,\]])", "", needs)))
                self.assertError("ci-summary needs")

    def test_every_lane_is_judged_by_the_required_check(self):
        # A `separate` lane does not gate a merge unless the repository also
        # requires its own check, and main requires only ci-summary.
        self.assertEqual({lane: e["state"] for lane, e in classify.CONTRACT.items()},
                         dict.fromkeys(classify.LANES, "called"))

    def test_conditional_job_in_a_called_workflow(self):
        # GitHub reports a called workflow whose job was skipped as success.
        self.edit("os-kernel.yml", "  os-kernel:\n    runs-on:",
                  "  os-kernel:\n    if: github.event_name == 'push'\n    runs-on:")
        self.assertError("kernel: os-kernel.yml job 'os-kernel' is conditional")

    def test_every_allowed_skip_names_a_conditional_job(self):
        for wf, name in classify.MAY_SKIP:
            found = classify.jobs((ROOT / ".github/workflows" / wf).read_text())
            self.assertIn("if", found.get(name, {}), f"{wf} {name}: stale MAY_SKIP entry")

    def test_continue_on_error(self):
        self.edit("os-kernel.yml", "    timeout-minutes: 30\n",
                  "    timeout-minutes: 30\n    continue-on-error: true\n")
        self.assertError("os-kernel.yml: continue-on-error would hide a failure")

    def test_misspelt_selection_output(self):
        self.edit("ci.yml", "if: needs.classify.outputs.qemu == 'true'",
                  "if: needs.classify.outputs.quemu == 'true'")
        self.assertError("job 'qemu' must run exactly when qemu is selected")

    def test_output_not_exported(self):
        self.edit("ci.yml", "      fixtures: ${{ steps.classify.outputs.fixtures }}\n", "")
        self.assertError("classify does not output 'fixtures'")

    def test_summary_not_always(self):
        self.edit("ci.yml", "    if: always()\n", "")
        self.assertError("ci-summary must run always()")

    def test_extra_job_in_dispatcher(self):
        self.edit("ci.yml", "  ci-summary:\n",
                  "  docs:\n    needs: classify\n    uses: ./.github/workflows/os-docs.yml\n\n"
                  "  ci-summary:\n")
        self.assertError("job 'docs' is not a called lane")

    def test_planned_lane_whose_workflow_exists(self):
        (self.wf / "os-kernel.yml").write_text("name: os-kernel\non:\n  workflow_call:\n")
        self.assertError("kernel: planned, but os-kernel.yml exists", with_planned("kernel"))

    def test_unknown_workflow(self):
        (self.wf / "surprise.yml").write_text("name: surprise\non:\n  pull_request:\n")
        self.assertError("surprise.yml: a workflow the lane contract does not account for")

    def test_called_workflow_also_triggered_on_its_own(self):
        self.edit("os-build.yml", "  workflow_call:\n", "  workflow_call:\n  pull_request:\n")
        self.assertError("os-build.yml also runs on its own")

    def test_called_workflow_without_workflow_call(self):
        self.edit("os-qemu.yml", "  workflow_call:\n", "")
        self.assertError("os-qemu.yml has no workflow_call trigger")

    def test_called_workflow_missing(self):
        (self.wf / "test-matrix.yml").unlink()
        self.assertError("test-matrix: called, but test-matrix.yml does not exist")

    def test_separate_lane_needs_a_pull_request_trigger_and_its_check(self):
        contract = copy.deepcopy(classify.CONTRACT)
        contract["deps"] = {"state": "separate", "workflow": "os-deps.yml", "check": "deps"}
        drop_from_dispatcher(self.wf / "ci.yml", "deps")
        (self.wf / "os-deps.yml").unlink(missing_ok=True)
        self.assertError("deps: separate, but os-deps.yml does not exist", contract)
        (self.wf / "os-deps.yml").write_text(
            "name: os-deps\non:\n  workflow_dispatch:\njobs:\n  deps:\n    runs-on: x\n")
        self.assertError("does not run on pull requests", contract)
        (self.wf / "os-deps.yml").write_text(
            "name: os-deps\non:\n  pull_request:\njobs:\n  other:\n    runs-on: x\n")
        self.assertError("has no job 'deps' to require", contract)
        (self.wf / "os-deps.yml").write_text(
            "name: os-deps\non:\n  pull_request:\njobs:\n  deps:\n    runs-on: x\n")
        self.assertEqual(self.errors(contract), [])

    def test_separate_checks_are_evidenced(self):
        self.edit("governance.yml", "  dco:\n", "  dco-renamed:\n")
        self.assertError("governance.yml has no job 'dco'")

    def test_the_trusted_check_runs_from_the_base_branch_only(self):
        want = "unsafe-review.yml must run on pull_request_target only"
        self.edit("unsafe-review.yml", "  pull_request_target:\n", "  pull_request:\n")
        self.assertError(want)
        self.edit("unsafe-review.yml", "  pull_request:\n", "  push:\n  pull_request_target:\n")
        self.assertError(want)

    def test_the_advisory_check_runs_on_pull_requests(self):
        self.edit("unsafe-review-advisory.yml", "  pull_request:\n", "  workflow_dispatch:\n")
        self.assertError("unsafe-review-advisory.yml does not run on pull requests")

    def test_malformed_contract_entries(self):
        for lane, entry, fragment in [
            ("fuzz", {"state": "maybe", "workflow": "os-fuzz.yml"}, "unknown state 'maybe'"),
            ("fuzz", {"state": "planned", "workflow": "os-fuzz.yml"}, "without a tracking"),
            ("fuzz", {"state": "separate", "workflow": "os-fuzz.yml"}, "without the check name"),
            ("fuzz", {"state": "planned", "tracking": "x"}, "no workflow file named"),
        ]:
            with self.subTest(fragment):
                contract = copy.deepcopy(classify.CONTRACT)
                contract[lane] = entry
                self.assertError(fragment, contract)
        contract = copy.deepcopy(classify.CONTRACT)
        del contract["fuzz"]
        self.assertError("contract lanes", contract)


class StackedAndRenamed(unittest.TestCase):
    """The verdict for stacked and renamed changes, end to end through main()."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name
        self.env = {
            "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "HOME": self.dir, "PATH": os.environ.get("PATH", ""),
        }
        self.git("init", "-q", "-b", "main")
        self.write("README.md", "root")
        self.commit("root")
        self.old = os.getcwd()
        self.saved = {k: os.environ.get(k) for k in self.env}
        os.chdir(self.dir)
        os.environ.update(self.env)

    def tearDown(self):
        os.chdir(self.old)
        for k, v in self.saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        self.tmp.cleanup()

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.dir, env=self.env, check=True,
                              capture_output=True, text=True).stdout.strip()

    def write(self, path: str, text: str):
        p = pathlib.Path(self.dir, path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text + "\n")

    def commit(self, msg: str) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", msg)
        return self.git("rev-parse", "HEAD")

    def verdict(self, base: str, head: str) -> dict:
        out = pathlib.Path(self.dir, "out")
        out.unlink(missing_ok=True)
        with open(os.devnull, "w") as null:
            old, sys.stdout = sys.stdout, null
            try:
                self.assertEqual(classify.main(["classify.py", base, head,
                                                "--github-output", str(out)]), 0)
            finally:
                sys.stdout = old
        lines = out.read_text().splitlines()
        return json.loads(lines[0].removeprefix("lanes="))

    def test_stacked_child_is_judged_against_its_parent_branch(self):
        self.git("checkout", "-q", "-b", "parent")
        self.write("kernel/src/vm.rs", "fn vm() {}")
        parent = self.commit("parent: kernel")
        self.git("checkout", "-q", "-b", "child")
        self.write("docs/adr/x.md", "doc")
        child = self.commit("child: docs")
        v = self.verdict(parent, child)
        self.assertEqual((v["base"], v["head"], v["mode"]), (parent, child, "diff"))
        self.assertEqual([lane for lane, on in v["lanes"].items() if on], ["deps", "unsafe"])
        s = judge(needs_for(v), base=parent, head=child)
        self.assertTrue(s["ok"], s["failures"])
        # Retargeted to main, the same child carries its parent's kernel code.
        main = self.git("rev-parse", "main")
        v = self.verdict(main, child)
        self.assertTrue(v["lanes"]["build"] and v["lanes"]["kernel"])
        s = judge(without(needs_for(v), "kernel"), base=main, head=child,
                  contract=with_planned("kernel"))
        self.assertIn("kernel", {g.split(" ")[0] for g in s["gaps"]})

    def test_rename_out_of_a_lane_still_selects_it(self):
        self.write("kernel/src/a.rs", "fn a() {}")
        base = self.commit("a")
        self.git("checkout", "-q", "-b", "pr")
        pathlib.Path(self.dir, "docs").mkdir()
        self.git("mv", "kernel/src/a.rs", "docs/a.md")
        head = self.commit("mv")
        v = self.verdict(base, head)
        self.assertTrue(v["lanes"]["build"] and v["lanes"]["qemu"])
        self.assertFalse(v["full"])

    def test_rename_into_an_unknown_path_takes_full_coverage(self):
        self.write("docs/a.md", "doc")
        base = self.commit("a")
        self.git("checkout", "-q", "-b", "pr")
        pathlib.Path(self.dir, "brand-new").mkdir()
        self.git("mv", "docs/a.md", "brand-new/a.dat")
        head = self.commit("mv")
        v = self.verdict(base, head)
        self.assertTrue(v["full"])
        self.assertTrue(all(v["lanes"].values()))

    def test_conflict_takes_full_coverage_for_this_base_and_head(self):
        self.write("docs/a.md", "one")
        self.commit("a")
        self.git("checkout", "-q", "-b", "pr")
        self.write("docs/a.md", "two")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write("docs/a.md", "three")
        base = self.commit("main")
        v = self.verdict(base, head)
        self.assertTrue(v["full"])
        self.assertEqual((v["base"], v["head"]), (base, head))
        self.assertTrue(judge(needs_for(v), base=base, head=head)["ok"])


if __name__ == "__main__":
    unittest.main()
