import copy
import os
import unittest
from pathlib import Path
from unittest import mock

import cspec_check as c

ROOT = Path(__file__).resolve().parents[4]
SEMCHECK = Path(os.environ.get("KUNA_SEMCHECK", ROOT / "decompiler/target/release/kuna-semcheck"))


def kinds(findings, kind):
    return [(where, what) for k, where, what in findings if k == kind]


class ClassifyTests(unittest.TestCase):
    def test_known_findings_must_match_in_kind_and_text(self):
        entry = {"kind": "mismatch", "what": "kuna reads it from s6", "reason": "back-fill"}
        known = {("arm-hf", w): entry for w in "abcd"}
        out = c.classify("arm-hf", [("mismatch", "a", "kuna reads it from s6"), ("match", "b", "s3"),
                                    ("mismatch", "c", "kuna reads it from s15"), ("unsupported", "d", "no register"),
                                    ("mismatch", "e", "x")], known)
        self.assertEqual([k for k, _, _ in out], ["known", "fixed", "changed", "changed", "mismatch"])
        self.assertEqual(set(c.FAILING), {"mismatch", "unsupported", "fixed", "changed"})

    def test_the_same_bits_in_a_register_the_code_does_not_read_are_not_a_match(self):
        rv = c.ARCHES["riscv64"]
        loc = {"size": 16, "pieces": [{"space": "register", "name": "a1", "size": 8},
                                       {"space": "register", "name": "a0", "size": 8}]}
        want = bytes(range(16))
        kind, _, what = c.judge(rv, "w", loc, want, want, want, ["A0", "FA0"], "callee")
        self.assertEqual(kind, "mismatch")
        self.assertEqual(what, "kuna reads it from a1 + a0; the compiled callee reads it from A0 + FA0")
        self.assertEqual(c.judge(rv, "w", loc, want, want, want, ["A0", "A1"], "callee")[0], "match")

    def test_pieces_in_the_right_registers_but_the_wrong_order_are_a_mismatch(self):
        rv = c.ARCHES["riscv64"]
        loc = {"size": 16, "pieces": [{"space": "register", "name": "a0", "size": 8},
                                       {"space": "register", "name": "a1", "size": 8}]}
        want = bytes(range(16))
        swapped = want[8:] + want[:8]
        kind, _, what = c.judge(rv, "w", loc, swapped, want, want, ["A0", "A1"], "callee")
        self.assertEqual(kind, "mismatch")
        self.assertIn("out of order", what)

    def test_a_value_no_spot_reaches_or_the_code_alters_is_not_judged(self):
        rv = c.ARCHES["riscv64"]
        loc = {"size": 8, "pieces": [{"space": "register", "name": "a0", "size": 8}]}
        want = bytes(range(8))
        self.assertEqual(c.judge(rv, "w", loc, want, want, want, [], "callee")[0], "unsupported")
        self.assertEqual(c.judge(rv, "w", loc, want, want, bytes(8), ["A0"], "callee")[0], "unsupported")

    def test_storage_maps_to_the_spots_it_lies_in(self):
        stack = {"space": "stack", "offset": 4, "size": 12}
        self.assertEqual(c.spots_of(c.ARCHES["x86"], {"pieces": [stack]}), {"stack[0x4]", "stack[0x8]", "stack[0xc]"})
        q = {"space": "register", "name": "q1", "size": 16}
        self.assertEqual(c.spots_of(c.ARCHES["arm-hf"], {"pieces": [q]}), {"D2", "D3"})
        s3 = {"space": "register", "name": "s3", "size": 4}
        self.assertEqual(c.spots_of(c.ARCHES["arm-hf"], {"pieces": [s3]}), {"D1"})
        self.assertEqual(c.spots_of(c.ARCHES["x86-64"], {"pieces": [{"space": "register", "name": "XMM0_Qa", "size": 8}]}),
                         {"XMM0"})

    def test_struct_layout_follows_the_abi(self):
        self.assertEqual(c.type_size(c.ARCHES["x86"], "struct S_ld"), 12)
        self.assertEqual(c.type_size(c.ARCHES["x86-64"], "struct S_ld"), 16)
        self.assertEqual(len(c.marker(c.ARCHES["x86"], "struct S_ld", 0)[1]), 12)


@unittest.skipUnless(SEMCHECK.exists(), "build the release kuna-semcheck")
class X86_64Tests(unittest.TestCase):
    """The x86-64 System V model agrees with clang, and a fault planted in kuna's
    model of each kind is reported."""

    def run_x86(self, plant=None):
        return c.check_arch(c.ARCHES["x86-64"], SEMCHECK, None, plant=plant)[1]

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
            models["keep_int"]["unaffected"].append({"space": "register", "name": "RAX", "base": "RAX", "offset": 0, "size": 8})

        self.assertIn("keep_int preserves RAX", [w for w, _ in kinds(self.run_x86(plant), "mismatch")])

    def test_callee_saved_registers_left_out_are_reported(self):
        def plant(models):
            models["keep_int"]["unaffected"] = [p for p in models["keep_int"]["unaffected"] if p.get("name") == "RSP"]

        bad = dict(kinds(self.run_x86(plant), "mismatch"))
        self.assertIn("keep_int across a call", bad)
        self.assertIn("RBX", bad["keep_int across a call"])

    def test_a_callee_saved_register_listed_as_killed_is_reported(self):
        def plant(models):
            models["keep_int"]["killedbycall"].append({"space": "register", "name": "RBX", "base": "RBX", "offset": 0, "size": 8})

        bad = dict(kinds(self.run_x86(plant), "mismatch"))
        self.assertIn("killedbycall RBX", bad)
        self.assertIn("RBX", bad["keep_int across a killing call"])

    def test_storage_the_script_cannot_read_is_not_a_match(self):
        def plant(models):
            piece = models["ret_int"]["output"]["pieces"][0]
            piece["name"], piece["base"] = "NOSUCH", None

        self.assertIn("ret_int return (int)", [w for w, _ in kinds(self.run_x86(plant), "unsupported")])

    def test_a_run_that_does_not_return_is_not_a_match(self):
        run = c.Machine.run

        def stop_early(machine, entry, until):
            return None if until == c.EXIT else run(machine, entry, until)

        with mock.patch.object(c.Machine, "run", stop_early):
            findings = self.run_x86()
        self.assertEqual([w for w, _ in kinds(findings, "match") if " parameter " not in w], [])
        self.assertIn("ret_int return (int)", [w for w, _ in kinds(findings, "unsupported")])
        self.assertIn("sink_ints stack cleanup", [w for w, _ in kinds(findings, "unsupported")])


@unittest.skipUnless(SEMCHECK.exists(), "build the release kuna-semcheck")
class AllArchitecturesTests(unittest.TestCase):
    def test_every_model_matches_the_compiler_or_is_a_triaged_gap(self):
        self.assertEqual(c.main(["--semcheck", str(SEMCHECK)]), 0)


if __name__ == "__main__":
    unittest.main()
