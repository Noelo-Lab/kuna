import copy
import os
import unittest
from pathlib import Path

import cspec_check as c

ROOT = Path(__file__).resolve().parents[2]
VERIFY = Path(os.environ.get("KUNA_VERIFY", ROOT / "decompiler/target/release/kuna-verify"))


def kinds(findings, kind):
    return [(where, what) for k, where, what in findings if k == kind]


class ClassifyTests(unittest.TestCase):
    def test_a_known_mismatch_does_not_fail_and_a_fixed_one_is_reported(self):
        known = {("arm-hf", "a"): "back-fill", ("arm-hf", "b"): "gone"}
        out = c.classify("arm-hf", [("mismatch", "a", "x"), ("match", "b", "y"), ("mismatch", "c", "z")], known)
        self.assertEqual([k for k, _, _ in out], ["known", "fixed", "mismatch"])

    def test_struct_layout_follows_the_abi(self):
        self.assertEqual(c.type_size(c.ARCHES["x86"], "struct S_ld"), 12)
        self.assertEqual(c.type_size(c.ARCHES["x86-64"], "struct S_ld"), 16)
        self.assertEqual(len(c.marker(c.ARCHES["x86"], "struct S_ld", 0)[1]), 12)


@unittest.skipUnless(VERIFY.exists(), "build the release kuna-verify")
class X86_64Tests(unittest.TestCase):
    """The x86-64 System V model agrees with clang, and a fault planted in kuna's
    model of each kind is reported."""

    def run_x86(self, plant=None):
        return c.check_arch(c.ARCHES["x86-64"], VERIFY, None, plant=plant)[1]

    def test_kunas_model_agrees_with_the_compiler(self):
        findings = self.run_x86()
        self.assertEqual(kinds(findings, "mismatch"), [])
        self.assertEqual(kinds(findings, "unsupported"), [])
        self.assertGreater(len(kinds(findings, "match")), 90)

    def test_swapped_argument_registers_are_reported(self):
        def plant(models):
            p = models["sink_ints"]["params"]
            p[0], p[1] = copy.deepcopy(p[1]), copy.deepcopy(p[0])

        bad = [w for w, _ in kinds(self.run_x86(plant), "mismatch")]
        self.assertIn("sink_ints parameter 1 (int)", bad)
        self.assertIn("sink_ints parameter 2 (int)", bad)

    def test_a_wrong_return_register_is_reported(self):
        def plant(models):
            piece = models["ret_int"]["output"]["pieces"][0]
            piece["name"], piece["base"] = "ECX", "RCX"

        self.assertIn("ret_int return (int)", [w for w, _ in kinds(self.run_x86(plant), "mismatch")])

    def test_a_wrong_stack_cleanup_is_reported(self):
        def plant(models):
            models["sink_ints"]["extrapop"] = 24

        self.assertIn("sink_ints stack cleanup", [w for w, _ in kinds(self.run_x86(plant), "mismatch")])

    def test_a_scratch_register_listed_as_preserved_is_reported(self):
        def plant(models):
            models["keep"]["unaffected"].append({"space": "register", "name": "RAX", "base": "RAX", "offset": 0, "size": 8})

        self.assertIn("keep preserves RAX", [w for w, _ in kinds(self.run_x86(plant), "mismatch")])

    def test_callee_saved_registers_left_out_are_reported(self):
        def plant(models):
            models["keep"]["unaffected"] = [p for p in models["keep"]["unaffected"] if p.get("name") == "RSP"]

        bad = dict(kinds(self.run_x86(plant), "mismatch"))
        self.assertIn("keep across a call", bad)


@unittest.skipUnless(VERIFY.exists(), "build the release kuna-verify")
class AllArchitecturesTests(unittest.TestCase):
    def test_every_model_matches_the_compiler_or_is_a_triaged_gap(self):
        self.assertEqual(c.main(["--verify", str(VERIFY)]), 0)


if __name__ == "__main__":
    unittest.main()
