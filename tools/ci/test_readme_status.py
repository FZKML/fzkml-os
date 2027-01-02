"""The README's status agrees with the repository (KOS-001).

Checks facts that go stale without anyone editing the README: the source of
the G1 evidence, links to files that moved, and lists of the crates that may
use `unsafe`. It does not check the wording.

Run: python3 -I -m unittest discover -s tools/ci -p 'test_readme_status.py'
"""

from __future__ import annotations

import pathlib
import re
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
DIGESTS = "evidence/emulator/g1/digests.txt"
ALLOWLIST = "governance/unsafe-allowlist.toml"


def section(readme, title):
    found = re.search(rf"^## {re.escape(title)}\n(.*?)(?=^## |\Z)", readme, re.M | re.S)
    return found[1] if found else ""


def problems(readme, digests, allowed, exists):
    """What is out of date in `readme`, one line each. `exists` says whether a
    path relative to the repository root is there."""
    found = []
    status = section(readme, "Status")
    if not status:
        found.append("README.md has no \"Status\" section")
    source = re.match(r"source ([0-9a-f]{40})$", digests.partition("\n")[0])
    if not source:
        found.append(f"{DIGESTS}: the first line does not name the source commit")
    else:
        named = re.findall(r"\bsource `([0-9a-f]{7,40})`", status)
        if not named:
            found.append(f"README.md, Status: the source of the G1 evidence is not named; {DIGESTS} "
                         f"says {source[1][:12]}")
        found += [f"README.md, Status: names source {n}, but {DIGESTS} says {source[1][:12]}"
                  for n in named if not source[1].startswith(n)]
    if DIGESTS not in re.findall(r"\]\(([^)#]+)", status):
        found.append(f"README.md, Status: does not link to {DIGESTS}")
    for target in re.findall(r"\]\(([^)\s]+)\)", readme):
        path = target.partition("#")[0]
        if path and "://" not in path and not exists(path):
            found.append(f"README.md links to {path}, which does not exist")
    listed = set(re.findall(r"`(fzkml-[a-z0-9-]+)`", section(readme, "Unsafe code")))
    if listed and listed != allowed:
        found.append(f"README.md, Unsafe code: names {sorted(listed)}, but {ALLOWLIST} has {sorted(allowed)}; "
                     "link to the file instead of copying the list")
    return found


class ReadmeStatus(unittest.TestCase):
    def setUp(self):
        self.readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.digests = (ROOT / DIGESTS).read_text(encoding="utf-8")
        data = tomllib.loads((ROOT / ALLOWLIST).read_text(encoding="utf-8"))
        self.allowed = {c["name"] for c in data["crate"]}

    def problems(self, readme=None, digests=None, exists=lambda path: (ROOT / path).exists()):
        return problems(readme or self.readme, digests or self.digests, self.allowed, exists)

    def test_the_readme_is_up_to_date(self):
        self.assertEqual(self.problems(), [])

    def test_new_evidence_makes_the_named_source_wrong(self):
        found = self.problems(digests="source " + "a" * 40 + "\n")
        self.assertEqual(len(found), 1)
        self.assertIn("says aaaaaaaaaaaa", found[0])

    def test_an_evidence_file_that_is_gone_is_named(self):
        found = self.problems(exists=lambda path: path != DIGESTS)
        self.assertEqual(found, [f"README.md links to {DIGESTS}, which does not exist"])

    def test_a_source_or_link_left_out_is_found(self):
        without = re.sub(r"source `[0-9a-f]+`", "a source", self.readme).replace(f"({DIGESTS})", "(README.md)")
        self.assertEqual(len(self.problems(without)), 2)

    def test_an_old_list_of_crates_is_found_and_a_complete_one_is_not(self):
        def with_list(names):
            return self.readme.replace("## Unsafe code\n", "## Unsafe code\n" + ", ".join(f"`{n}`" for n in names) + "\n")
        found = self.problems(with_list(["fzkml-kernel", "fzkml-test-stub-efi"]))
        self.assertEqual(len(found), 1)
        self.assertIn("fzkml-boot-bios", found[0])
        self.assertEqual(self.problems(with_list(self.allowed)), [])


if __name__ == "__main__":
    unittest.main()
