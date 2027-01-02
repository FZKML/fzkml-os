"""Tests of gates.py. Run: python3 -I -m unittest discover -s tools/governance -p 'test_*.py'"""

from __future__ import annotations

import contextlib
import io
import json
import pathlib
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import gates  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]


def issue(number, needs=(), state="open", reason=None, epic=False):
    refs = [f"KOS-{n:03} (#{n})" for n in needs]
    lines = "\n".join(f"- [ ] {r} — x" for r in refs) if epic else ", ".join(refs)
    return {"number": number, "title": f"KOS-{number:03}: t", "state": state, "state_reason": reason,
            "labels": [{"name": "epic"}] if epic else [],
            "body": f"See KOS-999 (#999).\r\n\r\n## {'Issues' if epic else 'Prerequisites'}\r\n{lines}\r\n\r\n"
                    "## Acceptance test\r\nKOS-998 (#998)"}


class Gates(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name) / "tree"
        shutil.copytree(ROOT / "governance", self.root / "governance")
        self.gates = gates.load_gates(self.root)
        self.g2 = next(g for g in self.gates if g["id"] == "G2")

    def issues(self):
        found = {n: issue(n) for g in self.gates for n in g["needs"]}
        return found | {g["issue"]: issue(g["issue"], g["needs"]) for g in self.gates}

    def complete(self, **changed):
        """An export of every registered issue, in two pages; `changed` maps
        "i<number>" to fields that replace those of that issue."""
        entries = json.loads((self.root / "governance/kos-registry.json").read_text())["entries"]
        needs = {g["issue"]: g["needs"] for g in self.gates}
        items = [issue(e["issue"], needs.get(e["issue"], ())) | {"title": f"{e['id']}: t"}
                 | changed.get(f"i{e['issue']}", {}) for e in entries]
        return [items[:60], items[60:]]

    def roots_of(self, number, export):
        code, out = self.main("roots", "--issues", self.export(export), "--root", str(self.root))
        self.assertEqual(code, 0)
        return next(line for line in out.splitlines() if line.startswith(f"#{number}:"))

    def refused(self, export):
        """What every command says about an export it must not use."""
        path, said = self.export(export), set()
        for command in ("check", "roots", "status"):
            with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()) as err:
                code = gates.main([command, "--issues", path, "--root", str(self.root)])
            self.assertEqual((code, out.getvalue()), (2, ""), command)
            said.add(err.getvalue())
        self.assertEqual(len(said), 1)
        return said.pop()

    def missing(self, issues):
        return [text for done, text in gates.status(self.root, self.g2, issues) if not done]

    def main(self, *args):
        with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
            return gates.main([*args]), out.getvalue()

    def export(self, data):
        path = self.root / "issues.json"
        path.write_text(json.dumps(data))
        return str(path)

    def test_the_committed_file_is_valid(self):
        self.assertEqual(gates.check(self.root, self.gates, self.issues()), [])

    def test_a_prerequisite_added_or_dropped_on_github_is_found(self):
        for needs in ([53, 30], [53, 50, 30, 54]):
            with self.subTest(needs):
                errors = gates.check(self.root, self.gates, self.issues() | {55: issue(55, needs)})
                self.assertEqual([e.split(":")[0] for e in errors], ["G2"])

    def test_a_wrong_issue_is_found(self):
        self.g2["issue"] = 54
        self.assertIn("G2: KOS-312 is not issue #54 in the registry", gates.check(self.root, self.gates))

    def test_a_gate_without_negative_tests_is_refused(self):
        self.g2["negative"] = []
        self.assertEqual(len(gates.check(self.root, self.gates)), 1)

    def test_only_the_right_section_counts(self):
        self.assertEqual(gates.prerequisites(issue(1, [2, 3])), [2, 3])
        self.assertEqual(gates.prerequisites(issue(1, [2, 3], epic=True)), [2, 3])

    def test_closed_as_not_planned_does_not_satisfy(self):
        missing = self.missing({53: issue(53, state="closed", reason="not_planned"),
                                50: issue(50, state="closed", reason="completed")})
        self.assertTrue(any("#53" in m for m in missing))
        self.assertFalse(any("#50" in m for m in missing))

    def test_evidence_alone_satisfies_only_where_the_file_says_so(self):
        issues = {30: issue(30), 50: issue(50), 53: issue(53)}
        self.assertTrue(any("#30" in m for m in self.missing(issues)))
        evidence = self.root / "evidence/emulator/g1/digests.txt"
        evidence.parent.mkdir(parents=True)
        evidence.write_text("x")
        missing = self.missing(issues)
        self.assertFalse(any("#30" in m for m in missing))
        self.assertTrue(any("#50" in m for m in missing))

    def test_an_empty_signoff_row_and_an_unnamed_reviewer_are_missing(self):
        readme = self.root / self.g2["evidence"] / "README.md"
        readme.parent.mkdir(parents=True)
        table = ("## Sign-off\n\n| Role | Name | Date |\n|---|---|---|\n"
                 "| Second person, reproduction | {0} | d |\n| Maintainer, gate signature | {0} | d |\n"
                 "| Independent reviewer | {0} | d |\n")

        def people():
            return [m for m in self.missing({}) if m.startswith(("sign-off", "independent"))]
        readme.write_text(table.format(""))
        self.assertEqual(len(people()), 4)
        readme.write_text(table.format("a name"))
        self.assertEqual(people(), [])
        # A table that leaves a role out is not a filled table.
        readme.write_text("\n".join(line for line in table.format("a name").splitlines() if "Second" not in line))
        self.assertEqual(people(), ["sign-off by a person: Second person, reproduction (no such row)"])

    def test_a_gate_from_g2_on_declares_its_independent_reviewer(self):
        for g in self.gates:
            g.pop("independent_reviewer", None)
        errors = gates.check(self.root, self.gates)
        self.assertEqual([e.split(":")[0] for e in errors], ["G2", "G3", "G4", "G5", "AI", "G6"])

    def test_the_documented_signoff_table_has_the_roles_checked_here(self):
        text = (ROOT / "docs/gates/README.md").read_text(encoding="utf-8")
        for role in (*gates.ROLES, "Independent reviewer"):
            self.assertIn(f"| {role} |", text)

    def test_roots_skip_closed_issues_and_evidence_only(self):
        issues = {1: issue(1), 2: issue(2, [1]), 3: issue(3, [2, 4]), 4: issue(4, state="closed"),
                  5: issue(5, [3], epic=True)}
        self.assertEqual(gates.roots(issues), {1: [1], 2: [1], 3: [1], 5: [1]})
        self.assertEqual(gates.roots(issues, {(3, 2)}), {1: [1], 2: [1], 3: [3], 5: [3]})

    def test_a_complete_export_in_pages_is_accepted(self):
        path = self.export(self.complete())
        self.assertEqual(self.main("check", "--issues", path, "--root", str(self.root))[0], 0)
        self.assertEqual(self.main("roots", "--issues", path, "--root", str(self.root))[0], 0)

    def test_a_truncated_export_is_refused_and_names_what_is_missing(self):
        said = self.refused(self.complete()[:1])
        self.assertIn("KOS-712: issue #108 is not in the export", said)
        one_gone = [[i for i in page if i["number"] != 34] for page in self.complete()]
        said = self.refused(one_gone)
        self.assertIn("KOS-203: issue #34 is not in the export", said)
        self.assertIn("issue #30 needs #34, which is not in the export", said)

    def test_a_prerequisite_nobody_registered_is_refused(self):
        self.assertIn("issue #4 needs #900", self.refused(self.complete(i4={"body": issue(4, [900])["body"]})))

    def test_an_issue_listed_twice_is_refused_only_when_the_two_differ(self):
        pages = self.complete()
        same = pages + [[pages[0][5]]]
        self.assertEqual(self.main("roots", "--issues", self.export(same), "--root", str(self.root))[0], 0)
        other = pages + [[pages[0][5] | {"state": "closed"}]]
        self.assertIn("listed twice, with different content", self.refused(other))

    def test_a_wrong_identity_or_state_is_refused(self):
        self.assertIn("issue #34 is titled 'KOS-204: t'", self.refused(self.complete(i34={"title": "KOS-204: t"})))
        self.assertIn("#34 has the state 'merged'", self.refused(self.complete(i34={"state": "merged"})))

    def test_a_prerequisite_closed_as_not_planned_still_blocks(self):
        others = {f"i{n}": {"state": "closed", "state_reason": "completed"} for n in (26, 27, 28, 29, 37)}
        dropped = {"state": "closed", "state_reason": "not_planned"}
        self.assertEqual(self.roots_of(30, self.complete(i34=dropped, **others)), "#30: #34")
        done = {"state": "closed", "state_reason": "completed"}
        self.assertEqual(self.roots_of(30, self.complete(i34=done, **others)), "#30: nothing open blocks it")

    def test_evidence_only_needs_the_evidence(self):
        done = {"state": "closed", "state_reason": "completed"}
        export = self.complete(**{f"i{n}": done for n in (26, 27, 28, 29, 37, 50, 53)})
        self.assertEqual(self.roots_of(55, export), "#55: #34")
        evidence = self.root / "evidence/emulator/g1/digests.txt"
        evidence.parent.mkdir(parents=True)
        evidence.write_text("x")
        self.assertEqual(self.roots_of(55, export), "#55: nothing open blocks it")

    def test_a_cycle_is_an_error(self):
        with self.assertRaisesRegex(gates.Usage, "cycle"):
            gates.roots({1: issue(1, [2]), 2: issue(2, [1])})

    def test_a_failed_export_is_never_no_issues(self):
        only_pull_requests = [issue(1) | {"pull_request": {}}]
        for bad in ({"message": "Not Found"}, [], [{"message": "x"}], only_pull_requests):
            with self.subTest(bad):
                self.assertEqual(self.main("roots", "--issues", self.export(bad))[0], 2)

    def test_status_exits_with_1_while_something_is_missing(self):
        path = self.export(self.complete())
        code, out = self.main("status", "G6", "--issues", path, "--root", str(self.root))
        self.assertEqual(code, 1)
        self.assertIn("does not show that a gate passed", out)


if __name__ == "__main__":
    unittest.main()
