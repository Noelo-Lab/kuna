import contextlib
import io
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts import mba_bench as bench


def case(truth, obfuscated, width=32, label="case", data_set="builtin"):
    return bench.make_case(data_set, label, bench.parse(truth, width), bench.parse(obfuscated, width), width)


class ParseTests(unittest.TestCase):
    def test_constant_width_follows_the_digits_in_the_dataset_syntax(self):
        node = bench.parse("(uext(16) (x0<16> & 0x0400))")
        self.assertEqual((node.op, node.width), ("zext", 32))
        self.assertEqual([child.width for child in node.args[0].args], [16, 16])

    def test_restrict_and_concatenation_add_up_to_the_width_of_a_rotate(self):
        node = bench.parse("((restrict(0,1) x0<32>) ++ (restrict(2,31) x0<32>))")
        self.assertEqual((node.op, node.width), ("concat", 32))
        self.assertEqual([(child.width, child.value) for child in node.args], [(2, 0), (30, 2)])

    def test_a_hex_constant_shrinks_to_the_width_its_context_needs(self):
        node = bench.parse("x0<64> & ((restrict(0,61) x0<64>) ++ 0x2)")
        self.assertEqual([part.width for part in node.args[1].args], [62, 2])
        with self.assertRaises(bench.ExpressionError):
            bench.parse("x0<64> & ((restrict(0,61) x0<64>) ++ 0x9)")

    def test_suite_expressions_read_like_c(self):
        node = bench.parse("(x ^ y) + 2 * (x & y)", 8)
        self.assertEqual([node.op, node.args[0].op, node.args[1].op], ["+", "^", "*"])
        choice = bench.parse("x < y ? x : y == 0 ? 1 : ~-x", 32)
        self.assertEqual([choice.op, choice.args[0].op, choice.args[2].op], ["?:", "<u", "?:"])

    def test_operands_of_different_widths_are_refused(self):
        with self.assertRaises(bench.ExpressionError):
            bench.parse("x<32> + y<64>")
        with self.assertRaises(bench.ExpressionError):
            bench.parse("x<8> & 0x0001")
        with self.assertRaises(bench.ExpressionError):
            bench.parse("(x<8> +", 8)

    def test_a_very_deep_expression_needs_no_recursion(self):
        text = "x + " * 20000 + "x"
        node = bench.parse(text, 32)
        self.assertEqual(bench.size(node), 40001)
        self.assertEqual(bench.to_c(node).count("x"), 20001)


class SizeTests(unittest.TestCase):
    def test_operators_variables_and_constants_count_and_extensions_do_not(self):
        self.assertEqual(bench.size(bench.parse("(x1<32> & (~ x0<32>))")), 4)
        self.assertEqual(bench.size(bench.parse("(uext(16) (x0<16> & 0x0400))")), 3)
        self.assertEqual(bench.size(bench.parse("((x0<32> >> 0x00000002) | (x0<32> << 0x0000001e))")), 7)

    def test_temporaries_of_the_printed_function_are_substituted(self):
        code = """int f(int a0,int a1)
{
  int v1; // stack - 0x10

  v1 = a0 ^ a1;
  return v1 + v1;
}
"""
        self.assertEqual(bench.printed_size(code), 7)

    def test_casts_and_the_sign_of_a_literal_are_not_counted(self):
        self.assertEqual(bench.printed_size("int f(int a0){\n  return (unsigned int)(unsigned char)a0 * -5;\n}"), 3)
        self.assertEqual(bench.printed_size("int f(int a0){\n  return -a0 - '\\x02';\n}"), 4)
        self.assertEqual(bench.printed_size("int f(void){\n  return 0;\n}"), 1)

    def test_a_branch_counts_everything_it_prints(self):
        code = """int f(int a0,int a1)
{
  if (a1)
    return a0;
  return a0 + 1;
}
"""
        self.assertEqual(bench.printed_size(code), 6)


class CTests(unittest.TestCase):
    def test_a_narrow_operation_is_truncated_and_a_wide_one_is_left_alone(self):
        self.assertEqual(bench.to_c(bench.parse("x + y", 8)), "(u8)(x + y)")
        self.assertEqual(bench.to_c(bench.parse("x + y", 32)), "(x + y)")
        self.assertEqual(bench.to_c(bench.parse("x & y", 16)), "(x & y)")

    def test_a_variable_shift_amount_is_masked_as_the_machine_does(self):
        self.assertIn("(y) & 63", bench.to_c(bench.parse("x << y", 64)))
        self.assertIn("(y) & 31", bench.to_c(bench.parse("x >> y", 8)))
        self.assertNotIn("&", bench.to_c(bench.parse("x << 3", 32)))

    def test_a_slice_of_a_wider_value_is_cast_to_its_own_width(self):
        self.assertIn("(u32)((x) >> 0)", bench.to_c(bench.parse("restrict(0,31) x<64>")))

    def test_a_128_bit_division_of_extended_values_divides_64_bits(self):
        node = bench.parse("(uext(64) x<64>) / 0x000000000000000000000000000003e8")
        self.assertIn("(u64)((u128)(x)) / (u64)(", bench.to_c(node))
        self.assertNotIn("(u64)", bench.to_c(bench.parse("x<128> / y<128>")))

    def test_only_the_reference_checks_a_division(self):
        node = bench.parse("x / y", 32)
        self.assertEqual(bench.to_c(node), "((u32)(x / y))")
        self.assertIn("kmb_udiv", bench.to_c(node, checked=True))

    def test_a_choice_at_the_root_becomes_a_branch(self):
        body = bench.c_body(bench.parse("x == 0 ? y : x", 32))
        self.assertIn("if ((u8)(x == 0x0U))", body)
        self.assertEqual(body.count("return"), 2)


class PrintedCodeTests(unittest.TestCase):
    def test_long_and_its_literals_are_64_bits_on_every_host(self):
        code = "unsigned long f(long a0) { return (unsigned long)a0 + 5UL + 0x1L + 7ULL; }"
        self.assertEqual(
            bench.to_host_types(code),
            "unsigned long long f(long long a0) { return (unsigned long long)a0 + 5ULL + 0x1LL + 7ULL; }",
        )

    def test_signature_reads_the_return_and_parameter_types(self):
        found = bench.signature("// warn: f (x)\nunsigned int f(unsigned long a0,int *a1) // ternary\n{\n}", "f")
        self.assertEqual(found, bench.Signature("unsigned int", ("unsigned long", "int *")))
        self.assertEqual(bench.signature("int f(void)\n{\n}", "f").params, ())
        self.assertIsNone(bench.signature("int g(void)\n{\n}", "f"))

    def test_a_missing_answer_or_an_unrecovered_stack_argument_is_not_compared(self):
        self.assertEqual(bench.screen("f", None).status, "noanswer")
        self.assertEqual(bench.screen("f", {"error": "budget exceeded", "code": ""}).reason, "budget exceeded")
        stack = {"code": "int f(int a0)\n{\n  int v1; // stack + 0x10\n\n  return a0 + v1;\n}"}
        self.assertEqual(bench.screen("f", stack).status, "noanswer")
        self.assertEqual(bench.screen("f", {"code": "void f(void)\n{\n}"}).status, "wrong")
        self.assertIsNone(bench.screen("f", {"code": "int f(int a0)\n{\n  return a0;\n}"}))


class VerdictTests(unittest.TestCase):
    def setUp(self):
        self.case = case("x + y", "(x ^ y) + 2 * (x & y)")

    def judge(self, code, outcome):
        return bench.judge(self.case, {"code": code}, None, outcome, rows=100)

    def test_an_equal_answer_is_solved_only_when_no_longer_than_the_truth(self):
        equal = bench.Outcome("equal", (100,))
        self.assertEqual(self.judge("int f(int a0,int a1)\n{\n  return a0 + a1;\n}", equal).status, "solved")
        self.assertEqual(self.judge("int f(int a0,int a1)\n{\n  return a0 + a1 + 0;\n}", equal).status, "longer")

    def test_a_difference_names_the_input(self):
        verdict = self.judge("int f(int a0,int a1)\n{\n  return a0;\n}", bench.Outcome("differs", (1, 3, 1, 2)))
        self.assertEqual(verdict.status, "wrong")
        self.assertEqual(verdict.inputs, "x=0x1, y=0x2: got 0x1, want 0x3")

    def test_too_few_defined_inputs_are_not_a_pass(self):
        verdict = self.judge("int f(void)\n{\n  return 0;\n}", bench.Outcome("equal", (7,)))
        self.assertEqual(verdict.status, "unchecked")

    def test_summary_takes_geometric_means_over_the_equal_answers(self):
        rows = [
            (self.case, bench.Verdict("solved", 3), 2.0),
            (self.case, bench.Verdict("longer", 12), 4.0),
            (self.case, bench.Verdict("wrong", 1), 0.0),
            (bench.Skipped("builtin", "big", "too large"), bench.Verdict("skipped"), 0.0),
        ]
        summary = bench.summarize(rows)
        self.assertEqual([summary[name] for name in ("cases", "solved", "longer", "wrong", "skipped")], [4, 1, 1, 1, 1])
        self.assertAlmostEqual(summary["quality"], 2.0)
        self.assertAlmostEqual(summary["compression"], (9 / 3 * 9 / 12) ** 0.5)
        self.assertEqual(summary["ms_per_function"], 3.0)


class DatasetTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        expressions = {
            "good": "(x0<32> + x1<32>)",
            "lost": "Unknown",
            "huge": "x0<32> + " * 50 + "x1<32>",
            "wide": "(restrict(0,31) x2<128>) + x1<32>",
        }
        folder = self.root / "datasets" / "omvll" / "mba_info"
        folder.mkdir(parents=True)
        for name, text in expressions.items():
            record = {"gt_expr": "(x0<32> + x1<32>)", "obf_expr": text, "bitwidth": 32}
            (folder / (name + ".json")).write_text(json.dumps(record), encoding="utf-8")
        (self.root / "datasets" / "c_mba.json").write_text(json.dumps([*expressions, "gone"]), encoding="utf-8")

    def test_unusable_expressions_are_listed_with_the_reason(self):
        loaded = bench.dataset_cases(self.root, "c_mba_omvll", limit=0, seed=1, max_chars=200)
        reasons = {item.label: getattr(item, "reason", "") for item in loaded}
        self.assertEqual(reasons["omvll/good"], "")
        self.assertEqual(reasons["omvll/lost"], "no obfuscated expression")
        self.assertEqual(reasons["omvll/huge"], "too large")
        self.assertEqual(reasons["omvll/wide"], "wider than 64 bits")
        self.assertEqual(reasons["omvll/gone"], "no expression file")

    def test_the_sample_depends_only_on_the_seed(self):
        def sample(seed):
            return [item.label for item in bench.dataset_cases(self.root, "c_mba_omvll", 3, seed, 200)]

        self.assertEqual(sample(1), sample(1))
        self.assertEqual(len(sample(1)), 3)
        self.assertNotEqual([sample(seed) for seed in range(5)], [sample(1)] * 5)


class SuiteTests(unittest.TestCase):
    def test_every_spelling_fits_every_width_and_is_longer_than_its_truth(self):
        cases = bench.suite_cases()
        self.assertEqual(len(cases), len(bench.SUITE) * len(bench.SUITE_WIDTHS) + len(bench.FIXED_SUITE))
        self.assertEqual(len({item.label for item in cases}), len(cases))
        for item in cases:
            self.assertGreater(bench.size(item.obfuscated), bench.size(item.truth), item.label)


class DecompileTests(unittest.TestCase):
    def test_a_crashing_batch_is_split_until_the_function_is_found(self):
        def fake_run(command, timeout):
            names = Path(command[command.index("--functions") + 1][1:]).read_text(encoding="utf-8").split()
            if "f2" in names:
                return subprocess.CompletedProcess(command, 101, "", "panicked")
            report = {"functions": [{"name": name, "code": name} for name in names]}
            return subprocess.CompletedProcess(command, 0, json.dumps(report), "")

        settings = bench.Settings(Path("specs"), "mba", 1, 1, 1.0)
        with tempfile.TemporaryDirectory() as work, mock.patch.object(bench, "run_command", side_effect=fake_run):
            records, _ = bench.decompile(Path("kuna"), Path("lib.so"), ["f1", "f2", "f3"], settings, Path(work))
        self.assertEqual(sorted(records), ["f1", "f2", "f3"])
        self.assertIn("panicked", records["f2"]["error"])
        self.assertEqual(records["f3"]["code"], "f3")


class MainTests(unittest.TestCase):
    def run_main(self, status):
        def fake_evaluate(builds, cases, toolchain, settings, work):
            verdict = bench.Verdict(status, 3, output="int f(void) {}")
            return [{symbol: (verdict, 1.0) for symbol in cases} for _ in builds]

        output = io.StringIO()
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(output):
            kuna = Path(work) / "kuna"
            kuna.write_text("", encoding="utf-8")
            with mock.patch.object(bench, "evaluate", side_effect=fake_evaluate), \
                    mock.patch.object(bench, "host_toolchain_flags", return_value=()):
                code = bench.main(["--kuna", str(kuna), "--kuna", str(kuna), "--case", "linear-add-8"])
        return code, output.getvalue()

    def test_a_wrong_answer_is_printed_with_its_source_and_fails_the_run(self):
        code, text = self.run_main("wrong")
        self.assertEqual(code, 1)
        self.assertIn("WRONG [B] builtin/linear-add-8", text)
        self.assertIn("u8 kmb_00000(u8 x, u8 y)", text)
        self.assertIn("int f(void) {}", text)

    def test_a_clean_run_succeeds(self):
        code, text = self.run_main("solved")
        self.assertEqual(code, 0)
        self.assertIn("0 cases differ between A and B", text)


@unittest.skipUnless(shutil.which(bench.default_host_cc().split()[0]), "no C compiler for this host")
class ComparisonTests(unittest.TestCase):
    def test_the_comparison_tells_right_wrong_trapping_and_uncompilable_apart(self):
        add = case("x + y", "(x ^ y) + 2 * (x & y)")
        cases = {
            "right": add,
            "wrong": case("x + y", "(x ^ y) + 2 * (x & y)", 64),
            "corner": case("x != 0x80000000 ? x : x", "x"),
            "trap": case("x", "x"),
            "broken": add,
            "divides": case("x / y", "x / y"),
            "invalid": case("x + y", "x - y"),
            "narrow": case("x + y", "x + y", 8),
            "retyped": bench.make_case(
                "builtin", "retyped", bench.parse("uext(32) (x<32> * 5<32>)", 32),
                bench.parse("uext(32) (x<32> * 5<32>)", 32), 64),
            "dropped": case("x", "x", 64),
            "shifted": case("((1 << (x - 1)) - 1) / y", "((1 << (x - 1)) - 1) / y", 64),
        }
        codes = {
            "right": "int right(int a0,int a1)\n{\n  return a0 + a1;\n}",
            "wrong": "long wrong(long a0,long a1)\n{\n  return (int)a0 + a1;\n}",
            "corner": "int corner(int a0)\n{\n  return a0 == -0x80000000 ? 0 : a0;\n}",
            "trap": "int trap(int a0)\n{\n  return a0 + *(volatile int *)0;\n}",
            "broken": "int broken(int a0,int a1)\n{\n  return CARRY4(a0, a1);\n}",
            "divides": "int divides(unsigned int a0,unsigned int a1)\n{\n  return a0 / a1;\n}",
            "narrow": "int narrow(unsigned long a0,int a1)\n{\n  return a0 + a1;\n}",
            "retyped": "int retyped(int a0)\n{\n  return a0 * 5;\n}",
            "dropped": "int dropped(long a0)\n{\n  return a0;\n}",
            "shifted": "long shifted(long a0,unsigned long a1)\n{\n  return ((1UL << (a0 - 1 & 0x3f)) - 1) / a1;\n}",
        }
        with tempfile.TemporaryDirectory() as temporary:
            work = Path(temporary)
            host_cc = tuple(bench.default_host_cc().split())
            toolchain = bench.Toolchain("clang", host_cc, bench.host_toolchain_flags(host_cc, work))
            outcomes = bench.compare(cases, codes, toolchain, 12000, work)
        self.assertEqual(
            {name: outcome.kind for name, outcome in outcomes.items()},
            {"right": "equal", "wrong": "differs", "corner": "differs", "trap": "trap", "broken": "nocompile",
             "divides": "equal", "invalid": "invalid", "narrow": "equal", "retyped": "narrowed", "dropped": "differs",
             "shifted": "equal"},
        )
        self.assertEqual(outcomes["right"].numbers, (12000,))
        self.assertEqual(outcomes["corner"].numbers, (0, 0x80000000, 0x80000000))


if __name__ == "__main__":
    unittest.main()
