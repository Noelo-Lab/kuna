import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts import jvm_scope
from scripts.repipe import clitests

ROOT = jvm_scope.ROOT


def git(root, *args):
    subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=root,
                   check=True, capture_output=True)


class JavaSectionTests(unittest.TestCase):
    def test_paths(self):
        for path in ("decompiler/managed/kuna-jvm/src/lib.rs",
                     "decompiler/managed/kuna-dex/Cargo.toml",
                     "decompiler/crates/kuna-cli/src/managed.rs",
                     "decompiler/crates/kuna-cli/src/managed/jvm/corpus.rs",
                     "decompiler/crates/kuna-cli/tests/jvm_cli.rs",
                     "tests/cli/jvm-functions-inventory.json",
                     "docs/options-jvm.md",
                     "decompiler/Cargo.lock"):
            self.assertTrue(jvm_scope.in_java_section(path), path)
        for path in ("decompiler/crates/kuna-cli/src/main.rs",
                     "decompiler/crates/kuna-decomp/src/lib.rs",
                     "decompiler/crates/kuna-cli/Cargo.toml",
                     "tests/cli/voidret-a-returned-index-is-still-returned.json",
                     "docs/jvm.md",
                     "Makefile"):
            self.assertFalse(jvm_scope.in_java_section(path), path)

    def test_makefile_names_every_managed_crate(self):
        # rust-test excludes JVM_CRATES when the JVM tests are off, so a new crate under
        # decompiler/managed/ must be listed there or its suite runs on every change.
        line = re.search(r"^JVM_CRATES\s*:=(.*)$", (ROOT / "Makefile").read_text(), re.M)
        crates = {re.search(r'^name\s*=\s*"([^"]+)"', m.read_text(), re.M).group(1)
                  for m in (ROOT / "decompiler/managed").glob("*/Cargo.toml")}
        self.assertEqual(set(line.group(1).split()), crates)

    def test_jvm_cli_cases_are_named_jvm(self):
        # The scope sees a changed tests/cli case by name, the runner skips it by target.
        for path in clitests.cases(ROOT / "tests/cli"):
            if clitests.is_jvm_case(path):
                self.assertTrue(Path(path).name.startswith("jvm-"), path)

    def test_runner_skips_only_jvm_cases(self):
        cases = clitests.cases(ROOT / "tests/cli")
        jvm = [p for p in cases if clitests.is_jvm_case(p)]
        self.assertTrue(jvm)
        self.assertLess(len(jvm), len(cases))


class DecideTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        git(self.root, "init", "-q", "-b", "main")
        (self.root / "decompiler/managed/kuna-jvm").mkdir(parents=True)
        (self.root / "decompiler/managed/kuna-jvm/lib.rs").write_text("one\n")
        (self.root / "README.md").write_text("one\n")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "base")
        git(self.root, "update-ref", "refs/remotes/origin/main", "HEAD")

    def tearDown(self):
        self.temp.cleanup()

    def decide(self, knob="auto", base=None, head=None):
        return jvm_scope.decide(knob, base, head, "origin/main", self.root)[0]

    def test_knob_forces(self):
        (self.root / "decompiler/managed/kuna-jvm/lib.rs").write_text("two\n")
        self.assertFalse(self.decide("0"))
        self.assertTrue(self.decide("1"))
        self.assertTrue(self.decide(""))

    def test_working_tree(self):
        self.assertFalse(self.decide())
        (self.root / "README.md").write_text("two\n")
        self.assertFalse(self.decide())
        (self.root / "decompiler/managed/kuna-jvm/new.rs").write_text("untracked\n")
        self.assertTrue(self.decide())

    def test_commits_and_moves(self):
        (self.root / "README.md").write_text("two\n")
        git(self.root, "commit", "-q", "-am", "native")
        self.assertFalse(self.decide(base="HEAD^", head="HEAD"))
        self.assertFalse(self.decide())
        git(self.root, "mv", "decompiler/managed/kuna-jvm/lib.rs", "moved.rs")
        git(self.root, "commit", "-q", "-m", "move out")
        self.assertTrue(self.decide(base="HEAD^", head="HEAD"))
        self.assertTrue(self.decide())

    def test_unreadable_change_runs(self):
        self.assertTrue(self.decide(base="0" * 40, head="HEAD"))
        self.assertTrue(self.decide(head="HEAD"))
        self.assertTrue(jvm_scope.decide("auto", None, None, "origin/none", self.root)[0])

    def github(self, event, payload):
        path = self.root / "event.json"
        path.write_text(json.dumps(payload))
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_EVENT_PATH": str(path)}
        with mock.patch.dict(os.environ, env):
            return jvm_scope.decide("auto", None, None, "origin/main", self.root, github=True)[0]

    def test_github_events(self):
        base = subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.root, check=True,
                              capture_output=True, text=True).stdout.strip()
        (self.root / "README.md").write_text("two\n")
        git(self.root, "commit", "-q", "-am", "native")
        pr = {"pull_request": {"base": {"sha": base}}}
        self.assertFalse(self.github("pull_request", pr))
        self.assertFalse(self.github("push", {"before": base}))
        (self.root / "decompiler/managed/kuna-jvm/lib.rs").write_text("two\n")
        git(self.root, "commit", "-q", "-am", "jvm")
        self.assertTrue(self.github("pull_request", pr))
        self.assertTrue(self.github("push", {"before": base}))
        self.assertTrue(self.github("push", {"before": "0" * 40}))
        self.assertTrue(self.github("push", {}))
        self.assertTrue(self.github("schedule", {}))
        self.assertTrue(self.github("workflow_dispatch", {}))

    def test_github_pr_merge_checkout(self):
        # A Java change that reached the base after the branch point is not the PR's.
        git(self.root, "checkout", "-q", "-b", "pr")
        (self.root / "README.md").write_text("two\n")
        git(self.root, "commit", "-q", "-am", "native")
        git(self.root, "checkout", "-q", "main")
        (self.root / "decompiler/managed/kuna-jvm/lib.rs").write_text("two\n")
        git(self.root, "commit", "-q", "-am", "jvm on main")
        base = subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.root, check=True,
                              capture_output=True, text=True).stdout.strip()
        git(self.root, "merge", "-q", "--no-ff", "-m", "merge", "pr")
        self.assertFalse(self.github("pull_request", {"pull_request": {"base": {"sha": base}}}))


if __name__ == "__main__":
    unittest.main()
