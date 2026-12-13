"""Tier L's drivers for targets Unicorn does not run: the decode comparison
(`tier_l_decode.py`) and the radare2 ESIL emulator (`tier_l_esil.py`).

The comparisons are tested on canned tool output, so they run anywhere. The
end-to-end tests run kuna-verify on the stage tests' AVR, MSP430 and Z80
images and need the release kuna-verify, an all-targets GNU objdump and
radare2; they are skipped when a tool is absent.
"""

import os
import shutil
import subprocess
import sys
import unittest
from unittest import mock

import tier_l_decode as dec
import tier_l_esil as esil

ROOT = dec.ROOT
KUNA_VERIFY = os.path.join(ROOT, "decompiler/target/release/kuna-verify")


def rec(addr, hexbytes, mnemonic, error=None):
    r = {"function": "0x100", "addr": hex(addr), "bytes": hexbytes, "mnemonic": mnemonic, "asm": mnemonic}
    if error:
        r = {"function": "0x100", "addr": hex(addr), "bytes": hexbytes, "error": error}
    return r


class DecodeComparison(unittest.TestCase):
    def setUp(self):
        self.avr = dec.TARGETS["avr8"]

    def fake(self, table):
        """A tool that decodes from a fixed table of address -> (size, mnemonic)."""
        calls = []

        def decode(data, vma):
            calls.append(vma)
            return {a: (s, m, m or ".word") for a, (s, m) in table.items() if a >= vma}

        return decode, calls

    def kinds(self, records, table):
        decode, calls = self.fake(table)
        return [f[0] for f in dec.compare_function(records, decode, self.avr)], calls

    def test_matching_instructions_are_the_same(self):
        kinds, _ = self.kinds([rec(0x100, "0f5d", "SUBI"), rec(0x102, "0895", "RET")], {0x100: (2, "subi"), 0x102: (2, "ret")})
        self.assertEqual(kinds, ["same", "same"])

    def test_a_known_alias_is_the_same_mnemonic(self):
        kinds, _ = self.kinds([rec(0x100, "000f", "ADD")], {0x100: (2, "lsl")})
        self.assertEqual(kinds, ["same"])

    def test_a_length_difference_resynchronises_at_kunas_next_instruction(self):
        records = [rec(0x100, "0c945c00", "JMP"), rec(0x104, "0895", "RET")]
        kinds, calls = self.kinds(records, {0x100: (2, "ldi"), 0x102: (2, "brne"), 0x104: (2, "ret")})
        self.assertEqual(kinds, ["length", "same"])
        self.assertEqual(calls, [0x100])

    def test_an_instruction_the_tool_cannot_decode_is_kuna_only(self):
        kinds, _ = self.kinds([rec(0x100, "ffff", "SBRS")], {0x100: (2, None)})
        self.assertEqual(kinds, ["kuna-only"])

    def test_bytes_only_the_tool_decodes_are_tool_only(self):
        kinds, _ = self.kinds([rec(0x100, "ff", None, error="no SLEIGH constructor matches")], {0x100: (2, "sbrs")})
        self.assertEqual(kinds, ["tool-only"])

    def test_a_missing_address_reruns_the_tool_from_there(self):
        decode, calls = self.fake({0x100: (4, "jmp")})
        records = [rec(0x100, "0c94", "RJMP"), rec(0x102, "5c00", "NOP")]
        kinds = [f[0] for f in dec.compare_function(records, decode, self.avr)]
        self.assertEqual(kinds, ["length", "kuna-only"])
        self.assertEqual(calls, [0x100, 0x102])

    def test_size_suffixes_are_not_mnemonic_differences(self):
        self.assertEqual(dec.normalize("MOV.W"), "mov")
        self.assertEqual(dec.normalize("mov.b #1, r4"), "mov")

    def test_invalid_markers_are_not_instructions(self):
        for m in ["(bad)", ".word", "invalid", ".byte"]:
            self.assertTrue(dec.INVALID.match(m), m)
        self.assertFalse(dec.INVALID.match("ldi"))

    def test_a_language_picks_its_target(self):
        self.assertEqual(dec.target_for_language("avr8:LE:16:default").name, "avr8")
        self.assertEqual(dec.target_for_language("TI_MSP430X:LE:32:default").name, "msp430x")
        self.assertEqual(dec.target_for_language("z180:LE:16:default").name, "z80")
        self.assertIsNone(dec.target_for_language("x86:LE:64:default"))

    def commands(self, run, *args):
        seen = []

        def fake(cmd, **kw):
            seen.append(cmd)
            return subprocess.CompletedProcess(cmd, 0, "", "")

        with mock.patch.object(dec.subprocess, "run", fake):
            run(*args)
        return seen[0]

    def test_rasm2_gets_the_start_address_not_an_output_file(self):
        cmd = self.commands(dec.run_rasm2, self.avr, b"\x08\x95", 0x100)
        self.assertEqual(cmd[cmd.index("-s") + 1], "0x100")
        self.assertNotIn("-o", cmd)

    def test_objdump_disassembles_zero_bytes(self):
        self.assertIn("-z", self.commands(dec.run_objdump, "objdump", self.avr, b"\0\0", 0x100))

    def test_rasm2_lines_are_read(self):
        out = "0x00000100   2                     0895  ret\n0x00000102   2                     ffff  invalid\n"
        with mock.patch.object(dec.subprocess, "run", lambda cmd, **kw: subprocess.CompletedProcess(cmd, 0, out, "")):
            got = dec.run_rasm2(self.avr, b"\x08\x95\xff\xff", 0x100)
        self.assertEqual(got, {0x100: (2, "ret", "ret"), 0x102: (2, None, "invalid")})

    def test_only_the_bytes_a_datatest_holds_are_compared(self):
        ranges = dec.image_ranges(stage("gh1951-avr-rcallwrap.xml"))
        self.assertEqual(ranges, [(0, 4), (0x100e, 0x1010)])
        self.assertTrue(dec.in_image(rec(0x2, "0895", "RET"), ranges))
        self.assertFalse(dec.in_image(rec(0x4, "0000", "NOP"), ranges))
        self.assertFalse(dec.in_image(rec(0x3, "0895", "RET"), ranges))
        self.assertIsNone(dec.image_ranges("a.out"))


class EsilComparison(unittest.TestCase):
    def setUp(self):
        self.avr = esil.ARCHES["avr8"]

    def case(self, **over):
        c = {"addr": "0x100", "bytes": "0f5d", "asm": "SUBI R16,0xdf", "form": "SUBI R#,#", "in": {"R16": "0x81", "Cflg": "0x0"},
             "out": {"R16": "0xa2", "Cflg": "0x1"}, "reads": {}, "writes": {}, "next": "0x102", "error": None, "unlisted": []}
        c.update(over)
        return c

    def sections(self, regs, writes=(), setup=1, esil_text="esil: 223,r16,-="):
        return {"ESIL": [esil_text], "SET": [str(setup)], "REGS": [f"{k} = {v:#010x}" for k, v in regs.items()],
                "WRITES": ["idx=0 addr=0x00000100 size=2 0000 -> 0f5d (not written)"] + list(writes)}

    def test_equal_registers_flags_and_next_are_the_same(self):
        kind, why = esil.compare(self.avr, self.case(), self.sections({"r16": 0xa2, "cf": 1, "pc": 0x102}))
        self.assertEqual((kind, why), ("same", ""))

    def test_a_different_register_differs(self):
        kind, why = esil.compare(self.avr, self.case(), self.sections({"r16": 0xa3, "cf": 1, "pc": 0x102}))
        self.assertEqual(kind, "differs")
        self.assertIn("R16", why)

    def test_a_flag_compares_its_bit_alone(self):
        kind, _ = esil.compare(self.avr, self.case(), self.sections({"r16": 0xa2, "cf": 0xff, "pc": 0x102}))
        self.assertEqual(kind, "same")

    def test_writes_after_the_setup_are_the_instructions(self):
        case = self.case(writes={"0x300": 0xab})
        same = self.sections({"r16": 0xa2, "cf": 1, "pc": 0x102}, ["idx=1 addr=0x00000300 size=1 00 -> ab (not written)"])
        self.assertEqual(esil.compare(self.avr, case, same)[0], "same")
        wrong = self.sections({"r16": 0xa2, "cf": 1, "pc": 0x102}, ["idx=1 addr=0x00000301 size=1 00 -> ab (not written)"])
        kind, why = esil.compare(self.avr, case, wrong)
        self.assertEqual(kind, "differs")
        self.assertIn("writes", why)

    def test_a_wrong_next_address_differs(self):
        kind, why = esil.compare(self.avr, self.case(), self.sections({"r16": 0xa2, "cf": 1, "pc": 0x104}))
        self.assertEqual(kind, "differs")
        self.assertIn("next", why)

    def test_an_instruction_without_esil_is_left_out(self):
        kind, why = esil.compare(self.avr, self.case(), self.sections({}, esil_text="esil: "))
        self.assertEqual(kind, "skip")

    def test_a_status_word_compares_its_defined_flags(self):
        msp = esil.ARCHES["msp430"]
        case = self.case(**{"in": {"SR": "0x0"}, "out": {"SR": "0x8107"}})
        kind, _ = esil.compare(msp, case, self.sections({"sr": 0x0107, "pc": 0x102}))
        self.assertEqual(kind, "same")

    def fake_r2(self, stdout, stderr="", seen=None):
        def run(cmd, **kw):
            if seen is not None:
                seen.append(open(cmd[cmd.index("-i") + 1]).read())
            return subprocess.CompletedProcess(cmd, 0, stdout, stderr)

        return mock.patch.object(esil.subprocess, "run", run)

    def test_a_radare2_that_runs_no_case_is_an_error(self):
        with self.fake_r2("", "ERROR: Not running text files"):
            with self.assertRaisesRegex(RuntimeError, "Not running text files"):
                esil.run_r2(self.avr, [self.case()])

    def test_the_script_is_a_r2_file_that_sets_the_cpu_first(self):
        seen = []
        with self.fake_r2("==CASE 0\n==ESIL\nesil: 1,r16,=\n==END\n", seen=seen):
            results = esil.run_r2(self.avr, [self.case()])
        self.assertEqual(seen[0].splitlines()[0], "e asm.cpu=ATmega8")
        self.assertEqual(results[0]["ESIL"], ["esil: 1,r16,="])


def stage(name):
    return os.path.join(ROOT, "tests/stages", name)


@unittest.skipUnless(os.path.exists(KUNA_VERIFY), "needs the release kuna-verify")
class EndToEnd(unittest.TestCase):
    """`kuna-bejoin-avr` holds seven AVR instructions in 14 bytes; the loader
    pads them with zeros that are not compared."""

    def run_script(self, *args):
        return subprocess.run([sys.executable, *args], capture_output=True, text=True, cwd=ROOT)

    def decode(self, tool):
        r = self.run_script(os.path.join(ROOT, "scripts/diffverify/tier_l_decode.py"), stage("kuna-bejoin-avr.xml"), "--tool", tool)
        self.assertIn(f"{tool}: avr8 instructions 7  same 7  mnemonic 0  length 0  kuna-only 0  tool-only 0", r.stderr)

    @unittest.skipUnless(dec.objdump_path() and "avr" in subprocess.run([dec.objdump_path() or "true", "--help"], capture_output=True, text=True).stdout,
                         "needs an objdump with the AVR target")
    def test_avr_decodes_as_objdump_decodes(self):
        self.decode("objdump")

    @unittest.skipUnless(shutil.which("rasm2"), "needs radare2")
    def test_avr_decodes_as_rasm2_decodes(self):
        self.decode("rasm2")

    @unittest.skipUnless(shutil.which("r2"), "needs radare2")
    def test_avr_runs_as_esil_runs(self):
        r = self.run_script(os.path.join(ROOT, "scripts/diffverify/tier_l_esil.py"), "avr8", stage("kuna-bejoin-avr.xml"))
        self.assertIn("forms 5  same 5  differs 0  skipped 0", r.stderr)


if __name__ == "__main__":
    unittest.main()
