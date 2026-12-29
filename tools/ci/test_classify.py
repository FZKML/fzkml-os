"""Tests for tools/ci/classify.py. Run: python3 -I -m unittest discover -s tools/ci -p 'test_*.py'"""

from __future__ import annotations

import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import classify  # noqa: E402

ALL = set(classify.LANES)
# Lanes every change takes; written out so that dropping one fails here.
ALWAYS = {"deps", "unsafe"}


def on(verdict: dict) -> set[str]:
    return {lane for lane, selected in verdict["lanes"].items() if selected}


class Rules(unittest.TestCase):
    def test_whole_tree_checks_run_on_every_change(self):
        self.assertEqual(set(classify.ALWAYS), ALWAYS)
        for paths in ([], ["README.md"], ["fixtures/x.json"], ["kernel/src/vm.rs"]):
            with self.subTest(paths):
                self.assertLessEqual(ALWAYS, on(classify.classify(paths)))

    def test_docs_only_selects_only_the_whole_tree_checks(self):
        v = classify.classify(["docs/adr/0006-memory.md", "README.md", "governance/README.md"])
        self.assertEqual(on(v), ALWAYS)
        self.assertFalse(v["full"])

    def test_hardware_docs_select_the_matrix(self):
        self.assertEqual(on(classify.classify(["docs/hardware/test-matrix.md"])), {"test-matrix"} | ALWAYS)

    def test_abi_adrs_select_the_build(self):
        for adr in ("0007-capabilities.md", "0008-process-and-ipc-abi.md"):
            self.assertEqual(on(classify.classify([f"docs/adr/{adr}"])), {"build"} | ALWAYS)

    def test_kernel_change(self):
        self.assertEqual(
            on(classify.classify(["kernel/src/vm.rs"])),
            {"build", "qemu", "image", "kernel", "repro"} | ALWAYS,
        )

    def test_parser_crate_adds_fuzz(self):
        self.assertIn("fuzz", on(classify.classify(["crates/fzkml-elf/src/lib.rs"])))
        self.assertIn("fuzz", on(classify.classify(["crates/fzkml-cpio/src/lib.rs"])))
        self.assertNotIn("fuzz", on(classify.classify(["crates/fzkml-sync/src/lib.rs"])))

    def test_crate_manifest_adds_deps(self):
        self.assertIn("deps", classify.lanes_for("crates/fzkml-sync/Cargo.toml")[0])

    def test_mixed_pr_is_the_union(self):
        v = classify.classify(["fixtures/pilot-a1/x.json", "tools/matrix/test_matrix.py"])
        self.assertEqual(on(v), {"fixtures", "test-matrix"} | ALWAYS)

    def test_lane_script_selects_its_lane(self):
        self.assertEqual(on(classify.classify(["tools/ci/os-qemu.sh"])), {"qemu"} | ALWAYS)
        self.assertEqual(on(classify.classify(["tools/ci/unsafe-review-gate.sh"])), ALWAYS)
        self.assertEqual(on(classify.classify(["tools/ci/milestones.py"])), {"build", "kernel"} | ALWAYS)
        self.assertEqual(classify.lanes_for("tools/ci/unsafe-review-gate.sh")[0], {"unsafe"})
        self.assertEqual(classify.lanes_for("tools/ci/deps-tool-negative.sh")[0], {"deps"})
        self.assertEqual(on(classify.classify(["tools/ci/os-repro.sh"])), {"repro"} | ALWAYS)

    def test_ledger_pins_select_the_lanes_that_install_from_them(self):
        self.assertLessEqual({"fuzz", "kernel"},
                             on(classify.classify(["compliance/dependencies.toml"])))

    def test_unknown_path_selects_everything(self):
        v = classify.classify(["docs/x.md", "brand-new-dir/file"])
        self.assertTrue(v["full"])
        self.assertEqual(on(v), ALL)
        self.assertIn("no rule for brand-new-dir/file", v["full_reasons"])

    def test_unknown_ci_script_selects_everything(self):
        self.assertTrue(classify.classify(["tools/ci/new-lane.sh"])["full"])

    def test_shared_lane_scripts_select_their_users(self):
        # The machine-acceptance helpers from #153 select the lanes that run
        # them, not every lane.
        for path, lanes in [
            ("tools/ci/dual_boot.py", {"build", "qemu", "kernel"}),
            ("tools/ci/test_dual_boot.py", {"build"}),
            ("tools/ci/bootinfo_diff.py", {"build", "qemu", "kernel"}),
            ("tools/ci/test_bootinfo_diff.py", {"build"}),
            ("tools/ci/damage_image.py", {"build", "qemu"}),
            ("tools/ci/test_damage_image.py", {"build"}),
            ("tools/ci/bios_hook.py", {"build", "qemu"}),
            ("tools/ci/test_bios_hook.py", {"build"}),
            ("tools/ci/ci-diag.sh", {"build", "qemu", "image", "kernel"}),
            ("tools/ci/install-qemu.sh", {"qemu", "kernel"}),
        ]:
            with self.subTest(path):
                v = classify.classify([path])
                self.assertFalse(v["full"], v)
                self.assertEqual(on(v), lanes | ALWAYS)

    def test_ci_definition_selects_everything(self):
        for p in [".github/workflows/os-build.yml", "tools/ci/classify.py",
                  "tools/ci/test_classify.py", "Cargo.lock", "rust-toolchain.toml"]:
            with self.subTest(p):
                self.assertEqual(on(classify.classify([p])), ALL)

    def test_every_tracked_file_has_a_rule(self):
        # A new area of the tree must get a rule rather than silently
        # forcing full coverage on every PR that touches it.
        root = pathlib.Path(__file__).resolve().parents[2]
        files = subprocess.run(["git", "ls-files", "-z"], cwd=root, check=True,
                               capture_output=True, text=True).stdout.split("\0")
        unknown = [f for f in files if f and not classify.lanes_for(f)[1]]
        self.assertEqual(unknown, [])

    def test_no_change_selects_only_the_whole_tree_checks(self):
        v = classify.classify([])
        self.assertEqual(on(v), ALWAYS)
        self.assertFalse(v["full"])

    def test_every_lane_is_reachable_without_full(self):
        reached: set[str] = set()
        for pattern, lanes in classify.RULES:
            if classify.FULL not in lanes:
                reached.update(lanes)
        self.assertEqual(reached, ALL)


class Git(unittest.TestCase):
    """changed_paths against real histories."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name
        env = {
            "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "HOME": self.dir, "PATH": os.environ.get("PATH", ""),
        }
        self.env = env
        self.git("init", "-q", "-b", "main")
        self.write("README.md", "root")
        self.commit("root")
        self.old = os.getcwd()
        os.chdir(self.dir)
        os.environ.update(env)

    def tearDown(self):
        os.chdir(self.old)
        self.tmp.cleanup()

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.dir, env=self.env, check=True,
                              capture_output=True, text=True).stdout.strip()

    def write(self, path: str, text: str):
        p = pathlib.Path(self.dir, path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text + "\n")

    def commit(self, msg: str, *paths: str) -> str:
        self.git("add", "-A", *paths)
        self.git("commit", "-q", "-m", msg)
        return self.git("rev-parse", "HEAD")

    def test_rename_counts_both_paths(self):
        self.write("kernel/src/a.rs", "fn a() {}")
        base = self.commit("a")
        self.git("checkout", "-q", "-b", "pr")
        pathlib.Path(self.dir, "docs").mkdir()
        self.git("mv", "kernel/src/a.rs", "docs/a.md")
        head = self.commit("mv")
        self.assertEqual(sorted(classify.changed_paths(base, head)),
                         ["docs/a.md", "kernel/src/a.rs"])

    def test_deletion_counts(self):
        self.write("fixtures/x.json", "{}")
        base = self.commit("x")
        self.git("checkout", "-q", "-b", "pr")
        self.git("rm", "-q", "fixtures/x.json")
        head = self.commit("rm")
        self.assertEqual(classify.changed_paths(base, head), ["fixtures/x.json"])

    def test_criss_cross_counts_only_what_merging_changes(self):
        # A parent PR adds kernel code; a child merges it and main
        # separately and adds docs; the parent then merges a newer main and
        # lands. Several merge bases; merging the child changes only docs.
        self.git("checkout", "-q", "-b", "parent")
        self.write("kernel/src/k.rs", "fn k() {}")
        p1 = self.commit("parent")
        self.git("checkout", "-q", "main")
        self.write("docs/m1.md", "m1")
        m1 = self.commit("m1")
        self.git("checkout", "-q", "-b", "child", p1)
        self.git("merge", "-q", "--no-edit", m1)
        self.write("docs/child.md", "child")
        child = self.commit("child")
        self.git("checkout", "-q", "main")
        self.write("docs/m2.md", "m2")
        self.commit("m2")
        self.git("checkout", "-q", "parent")
        self.git("merge", "-q", "--no-edit", "main")
        self.git("checkout", "-q", "main")
        self.git("merge", "-q", "--no-ff", "--no-edit", "parent")
        base = self.git("rev-parse", "HEAD")
        self.assertGreater(len(self.git("merge-base", "--all", base, child).split()), 1)
        paths = classify.changed_paths(base, child)
        self.assertEqual(paths, ["docs/child.md"])
        self.assertEqual(on(classify.classify(paths)), ALWAYS)

    def test_conflict_is_a_reason_for_full_coverage(self):
        self.write("docs/a.md", "base")
        self.commit("a")
        self.git("checkout", "-q", "-b", "pr")
        self.write("docs/a.md", "pr")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write("docs/a.md", "main")
        base = self.commit("main")
        why = classify.changed_paths(base, head)
        self.assertIsInstance(why, str)
        self.assertIn("conflicts", why)
        self.assertEqual(on(classify.everything(why)), ALL)

    def test_unknown_commit_is_a_reason_for_full_coverage(self):
        base = self.git("rev-parse", "HEAD")
        why = classify.changed_paths(base, "0" * 40)
        self.assertIsInstance(why, str)

    def test_github_output(self):
        self.write("tools/matrix/m.py", "x")
        base = self.git("rev-parse", "HEAD~0")
        self.git("checkout", "-q", "-b", "pr")
        head = self.commit("m")
        out = pathlib.Path(self.dir, "out")
        self.assertEqual(classify.main(["classify", base, head, "--github-output", str(out)]), 0)
        lines = out.read_text().splitlines()
        self.assertIn("test-matrix=true", lines)
        self.assertIn("build=false", lines)
        self.assertTrue(lines[0].startswith("lanes={"))


if __name__ == "__main__":
    unittest.main()
