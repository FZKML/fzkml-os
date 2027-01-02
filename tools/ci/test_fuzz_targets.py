"""KOS-710: every fuzz target is in every list, restoring a corpus works, and
the seeded run tells its results apart.

Run: python3 -I -m unittest discover -s tools/ci -p 'test_fuzz_targets.py'
"""

from __future__ import annotations

import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
CI = ROOT / "tools" / "ci"

# Stands in for `gh`: answers the artifact list through the real jq filter,
# and "downloads" by copying a directory, or fails.
FAKE_GH = """#!/usr/bin/env bash
echo "$*" >> "$FAKE/calls"
if [[ "$1" == api ]]; then
  while [[ "$1" != --jq ]]; do shift; done
  exec jq -r "$2" "$FAKE/artifacts.json"
fi
while [[ $# -gt 0 ]]; do [[ "$1" == --dir ]] && dir="$2"; shift; done
[[ -d "$FAKE/corpus" ]] || exit 1
cp -r "$FAKE/corpus/." "$dir/"
"""


def on_disk() -> set[tuple[str, str]]:
    return {(p.parts[-4], p.stem) for p in (ROOT / "crates").glob("*/fuzz/fuzz_targets/*.rs")}


class Lists(unittest.TestCase):
    """A parser with a fuzz target must be in every list, and no other."""

    def listed(self, script: str, pattern: str) -> set[tuple[str, str]]:
        return set(re.findall(pattern, (CI / script).read_text(), re.M))

    def test_there_are_targets(self):
        self.assertGreaterEqual(len(on_disk()), 3)

    def test_os_fuzz(self):
        self.assertEqual(self.listed("os-fuzz.sh", r'^  "crates/(\S+) (\S+) \S+ \d+"$'), on_disk())

    def test_kept_corpus(self):
        block = re.search(r'^targets="([^"]+)"$', (CI / "fuzz-corpus.sh").read_text(), re.M)
        self.assertEqual({tuple(line.split()) for line in block.group(1).splitlines()}, on_disk())

    def test_seeded_bugs(self):
        self.assertEqual(self.listed("fuzz-seeded.sh", r'^  "(fzkml-\S+) (\S+) \S+ \S+"$'), on_disk())

    def test_document(self):
        self.assertEqual(self.listed("../../docs/FUZZING.md",
                                     r"^\| .* \| `crates/(\S+)/fuzz`, `(\S+)` \| Fuzzed \|$"), on_disk())


class Time(unittest.TestCase):
    """A new target makes the scheduled runs longer; the job must allow it."""

    def test_every_target_fits_in_the_scheduled_job(self):
        for workflow in ("os-fuzz", "os-security"):
            text = (ROOT / f".github/workflows/{workflow}.yml").read_text()
            job = text[text.index("\n  fuzz:"):]
            limit = int(re.search(r"timeout-minutes: (\d+)", job).group(1))
            seconds = int(re.search(r"SECONDS_PER_TARGET:.*?'(900)'", job).group(1))
            # 45 minutes for the tools, building and minimising.
            self.assertGreaterEqual(limit, len(on_disk()) * seconds / 60 + 45, workflow)


@unittest.skipUnless(shutil.which("jq"), "needs jq")
class Restore(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        (self.dir / "bin").mkdir()
        gh = self.dir / "bin" / "gh"
        gh.write_text(FAKE_GH)
        gh.chmod(0o755)

    def artifact(self, run: int, created: str, branch="main", fork=False, expired=False) -> dict:
        return {"created_at": created, "expired": expired,
                "workflow_run": {"id": run, "head_branch": branch, "repository_id": 1,
                                 "head_repository_id": 2 if fork else 1}}

    def restore(self, *artifacts: dict, corpus: dict[str, int] | None = None):
        (self.dir / "artifacts.json").write_text(json.dumps({"artifacts": artifacts}))
        for target, n in (corpus or {}).items():
            d = self.dir / "corpus" / f"{target}-corpus"
            d.mkdir(parents=True)
            for i in range(n):
                (d / str(i)).write_text(str(i))
        env = os.environ | {"PATH": f"{self.dir / 'bin'}:{os.environ['PATH']}", "FAKE": str(self.dir),
                            "GH_REPO": "o/r", "FUZZ_CORPUS_RETRY_SECONDS": "0",
                            "GITHUB_STEP_SUMMARY": str(self.dir / "summary")}
        p = subprocess.run([str(CI / "fuzz-corpus.sh"), "restore", str(self.dir / "out")],
                           env=env, capture_output=True, text=True)
        calls = (self.dir / "calls").read_text().splitlines()
        return p, [c.split()[2] for c in calls if c.startswith("run download")]

    def files(self) -> int:
        return sum(p.is_file() for p in (self.dir / "out").rglob("*"))

    def test_first_run_starts_from_the_seeds(self):
        p, downloads = self.restore()
        self.assertEqual((p.returncode, downloads, self.files()), (0, [], 0), p.stderr)
        self.assertIn("none kept", p.stdout)

    def test_second_run_restores_the_newest_corpus_of_main(self):
        p, downloads = self.restore(
            self.artifact(20, "2026-01-02T00:00:00Z"), self.artifact(10, "2026-01-01T00:00:00Z"),
            corpus={"validate": 3, "parse": 2})
        self.assertEqual((p.returncode, downloads, self.files()), (0, ["20"], 5), p.stderr)
        self.assertIn("restored from run 20", p.stdout)
        self.assertIn("`validate`: 3 inputs", p.stdout)
        self.assertIn("`tables`: new, no kept inputs", p.stdout)

    def test_other_branches_forks_and_expired_corpora_are_not_used(self):
        p, downloads = self.restore(
            self.artifact(1, "2026-01-01T00:00:00Z"),
            self.artifact(2, "2026-01-02T00:00:00Z", branch="topic"),
            self.artifact(3, "2026-01-03T00:00:00Z", fork=True),
            self.artifact(4, "2026-01-04T00:00:00Z", expired=True), corpus={"parse": 1})
        self.assertEqual((p.returncode, downloads), (0, ["1"]), p.stderr)

    def test_a_corpus_that_cannot_be_fetched_fails_the_run(self):
        p, downloads = self.restore(self.artifact(7, "2026-01-01T00:00:00Z"))
        self.assertEqual((p.returncode, downloads), (1, ["7"] * 3), p.stdout)
        self.assertIn("could not be downloaded", p.stdout)

    def test_an_empty_corpus_fails_the_run(self):
        (self.dir / "corpus").mkdir()
        p, _ = self.restore(self.artifact(7, "2026-01-01T00:00:00Z"))
        self.assertEqual(p.returncode, 1, p.stdout)


# Stands in for `cargo`. What a target does at each step is a shell snippet in
# $FAKE/TARGET.STEP; without one it builds, runs its seeds and finds the bug.
FAKE_CARGO = r"""#!/usr/bin/env bash
case "$*" in
  "run "*) echo nightly-test; exit ;;
  *"fuzz --version") echo "cargo-fuzz 9.9.9"; exit ;;
  *"fuzz build"*) step=build name="${*: -1}" ;;
  *-runs=0*) step=seeds name="$6" ;;
  *) step=fuzz name="$6" ;;
esac
for a in "$@"; do [[ "$a" == -artifact_prefix=* ]] && prefix="${a#*=}"; done
keep() { echo input > "$prefix$1-0123"; }
log() { cat "$FAKE/$1.log" >&2; }
if [[ -f "$FAKE/$name.$step" ]]; then . "$FAKE/$name.$step"
elif [[ $step == fuzz ]]; then log own-check; keep crash; exit 1
fi
"""
# The same limits, in seconds instead of minutes.
FAKE_TIMEOUT = """#!/usr/bin/env bash
exec /usr/bin/timeout --kill-after=1 1 "${@:3}"
"""
END = "SUMMARY: libFuzzer: {}\nError: Fuzz target exited with exit status: {}\n"
PANIC = "thread '<unnamed>' (733) panicked at /tmp/tmp.0/tree/crates/fzkml-pci/src/{}:\n{}\n" + END.format("deadly signal", 77)
LOGS = {
    # The two ends of the first run on pull request 214, attempts 2 and 1.
    "own-check": PANIC.format("fuzz.rs:127:17", "assertion failed"),
    "overflow": PANIC.format("lib.rs:565:12", "attempt to add with overflow"),
    "overflow-then-own-check": PANIC.format("lib.rs:565:12", "attempt to add with overflow")
                               + PANIC.format("fuzz.rs:127:17", "assertion failed"),
    "timeout": "ALARM: working on the last Unit for 11 seconds\n" + END.format("timeout", 70),
    "memory": "==1== ERROR: libFuzzer: out-of-memory (used: 2049Mb; limit: 2048Mb)\n" + END.format("out-of-memory", 71),
    "signal": "==1== ERROR: libFuzzer: deadly signal\n" + END.format("deadly signal", 77),
}


class Seeded(unittest.TestCase):
    """fuzz-seeded.sh, with every process but the fuzzer's real."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.tree, self.out = self.dir / "checkout", self.dir / "out"
        for part in ("crates", "tools/ci"):
            shutil.copytree(ROOT / part, self.tree / part, ignore=shutil.ignore_patterns("target", "__pycache__"))
        subprocess.run("git init -q && git add -A", shell=True, cwd=self.tree, check=True)
        (self.dir / "bin").mkdir()
        for name, text in (("cargo", FAKE_CARGO), ("timeout", FAKE_TIMEOUT)):
            (self.dir / "bin" / name).write_text(text)
            (self.dir / "bin" / name).chmod(0o755)
        for name, text in LOGS.items():
            (self.dir / f"{name}.log").write_text(text)

    def seeded(self, **steps: str) -> tuple[int, dict, dict]:
        """Exit status, results.json, and reason and exit status by target."""
        for step, text in steps.items():
            (self.dir / step.replace("_", ".")).write_text(text)
        env = os.environ | {"PATH": f"{self.dir / 'bin'}:{os.environ['PATH']}", "FAKE": str(self.dir), "OUT": str(self.out),
                            "GITHUB_STEP_SUMMARY": str(self.dir / "summary"), "GITHUB_RUN_ID": "7", "GITHUB_RUN_ATTEMPT": "2"}
        p = subprocess.run(["tools/ci/fuzz-seeded.sh", "5", str(self.out)], cwd=self.tree, env=env, capture_output=True, text=True)
        self.said = p.stdout + p.stderr
        result = json.loads((self.out / "results.json").read_text())
        return p.returncode, result, {t["target"]: (t["reason"], t["exit_status"]) for t in result["targets"]}

    def test_every_bug_found(self):
        code, result, reasons = self.seeded()
        self.assertEqual(code, 0, self.said)
        self.assertEqual(reasons, {name: ("found", 1) for _, name in on_disk()})
        self.assertEqual({(t["crate"], t["target"]) for t in result["targets"]}, on_disk())
        self.assertTrue(all(t["inputs"] == ["crash-0123"] and t["seconds"] >= 0 for t in result["targets"]))
        self.assertEqual(result["tools"], {"rust_nightly": "nightly-test", "cargo_fuzz": "9.9.9"})
        self.assertEqual((result["run"]["run_id"], result["run"]["run_attempt"], result["budget_seconds"]), ("7", "2", 5))
        self.assertTrue(result["checkout_unchanged"])
        self.assertIn("| `config` | MSI-X-table-bounds | found | 1 |", (self.dir / "summary").read_text())

    def test_each_other_end_of_the_fuzzer_has_its_own_reason(self):
        code, _, reasons = self.seeded(
            validate_fuzz="exit 0", parse_fuzz="log overflow-then-own-check; keep crash; exit 1",
            config_fuzz="log overflow; keep crash; exit 1", cpio_fuzz="log timeout; keep timeout; exit 1",
            tables_fuzz="log memory; keep oom; exit 1", dispatch_fuzz="log own-check; exit 1",
            block_fuzz="log own-check; keep crash; sleep 30", net_fuzz="log signal; keep crash; exit 1")
        self.assertEqual(code, 1)
        self.assertEqual(reasons, {
            "validate": ("not-found", 0), "parse": ("found-elsewhere", 1), "config": ("found-elsewhere", 1),
            "cpio": ("input-timeout", 1), "tables": ("out-of-memory", 1), "dispatch": ("no-input-kept", 1),
            "block": ("hung", 124), "net": ("other-stop", 1)}, self.said)
        self.assertIn("FAILED: config: found-elsewhere (exit 1)", self.said)
        self.assertIn("| `config` | MSI-X-table-bounds | **found-elsewhere** | 1 |", (self.dir / "summary").read_text())

    def test_what_goes_wrong_before_fuzzing(self):
        for seed in (self.tree / "crates/fzkml-cpio/tests/corpus").glob("*.cpio"):
            seed.unlink()
        subprocess.run(["git", "add", "-A"], cwd=self.tree, check=True)
        code, _, reasons = self.seeded(
            validate_build="echo 'error: could not compile'; exit 101", parse_seeds="log own-check; exit 77",
            tables_seeds="sleep 30", config_fuzz='echo "error: no such command: fuzz"; exit 101',
            block_fuzz='mkdir "$OUT/block.result"; log own-check; keep crash; exit 1')
        self.assertEqual(code, 1)
        self.assertEqual(reasons, {
            "validate": ("build-failed", 101), "parse": ("seeds-failed", 77), "tables": ("seeds-failed", 124),
            "cpio": ("no-seeds", 0), "config": ("other-stop", 101), "block": ("no-result", None),
            "dispatch": ("found", 1), "net": ("found", 1)}, self.said)

    def test_one_failure_is_enough(self):
        code, _, reasons = self.seeded(net_fuzz="exit 0")
        self.assertEqual((code, [r for r, _ in reasons.values()].count("found")), (1, len(reasons) - 1))

    def test_the_bugs_are_planted_in_a_copy_only(self):
        code, result, _ = self.seeded(config_fuzz=f"echo >> '{self.tree}/crates/fzkml-pci/src/lib.rs'; log own-check; keep crash; exit 1")
        self.assertEqual((code, result["checkout_unchanged"]), (1, False), self.said)



if __name__ == "__main__":
    unittest.main()
