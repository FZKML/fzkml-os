"""KOS-710: every fuzz target is in every list, and restoring a corpus works.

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


if __name__ == "__main__":
    unittest.main()
