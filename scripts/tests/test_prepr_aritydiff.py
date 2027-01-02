import contextlib
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import threading
import unittest
import unittest.mock
import zipfile
from pathlib import Path

from scripts.prepr import aritydiff, batch, corpus


def record(address, code, error=None, name=None):
    return {address: {"address_hex": address, "name": name or f"sub_{address[2:]}", "code": code, "error": error}}


class CallParsingTests(unittest.TestCase):
    def test_counts_named_calls_and_skips_keywords_and_helpers(self):
        code = "int f(int a0)\n{\n  if (g(a0,1)) return h();\n  v = CONCAT44(x,y);\n  k(m(1),\"a,b\",'(');\n}"
        self.assertEqual(aritydiff.calls(code), [("g", 2), ("h", 0), ("k", 3), ("m", 1)])

    def test_names_a_call_through_a_pointer_and_not_a_cast(self):
        code = "{\n  (*(code *)*v1)(1,2);\n  v = (int *)(a0 + 4);\n  (**(void (**)(int))(*v2 + 8))(a0);\n}"
        self.assertEqual(aritydiff.calls(code), [("(*)", 2), ("(*)", 1)])

    def test_ignores_the_signature_before_the_body(self):
        self.assertEqual(aritydiff.calls("void f(int a0,int a1)\n{\n  g(a0);\n}"), [("g", 1)])

    def test_local_function_pointer_declarations_are_not_calls(self):
        code = "{ int (*cb)(int); unsigned char (*hook)(int, int); cb = target; }"
        self.assertEqual(aritydiff.calls(code), [])
        self.assertEqual(aritydiff.calls("{ return (*cb)(1); }"), [("(*)", 1)])

    def test_a_quote_character_or_a_comment_hides_no_call_and_adds_none(self):
        code = ("{\n  int *v1; // eax\n  \n  ((int *)a0)[9] = 0;\n  if (c == '\\\"') { // branch-flip\n"
                "    (v1)[0] = 1;\n  }\n  g(1,\"x\");\n  /* h(1) */\n}")
        self.assertEqual(aritydiff.calls(code), [("g", 2)])


class CompareTests(unittest.TestCase):
    def test_an_argument_to_a_noarg_definition_blocks_only_when_added(self):
        callee = record("0x2000", "void quiet(void) { return; }", name="quiet")
        right = record("0x1000", "{ quiet(); }") | callee
        wrong = record("0x1000", "{ quiet(a0 * 3); }") | callee
        self.assertTrue(aritydiff.compare("image", right, wrong).blocking)
        self.assertFalse(aritydiff.compare("image", wrong, right).blocking)

    def test_a_definition_must_be_stable_and_unambiguous(self):
        good = record("0x1000", "{ quiet(); }")
        bad = record("0x1000", "{ quiet(7); }")
        callee = record("0x2000", "void quiet(void) { }")
        for other in ({}, record("0x2000", "void quiet(int a) { }"),
                      callee | record("0x3000", "void quiet(void) { }")):
            with self.subTest(other=other):
                r = aritydiff.compare("x", bad | callee, good | other)
                self.assertTrue(r.lost[0].blocking)
                self.assertIn("ambiguous", r.lost[0].evidence)

    def test_an_unspecified_duplicate_also_makes_a_name_ambiguous(self):
        defs = record("0x2", "void f(void) {}") | record("0x3", "int f(KUNA_ANY_ARGS) {}")
        r = aritydiff.compare("x", defs | record("0x1", "{ f(7); }"), defs | record("0x1", "{ f(); }"))
        self.assertTrue(r.blocking)
        self.assertIn("ambiguous", r.lost[0].evidence)

    def test_for_clause_result_use_matches_the_equivalent_while_loop(self):
        a = record("0x1", "{ init(); while (test()) { work(); tick(); } }")
        b = record("0x1", "{ for (init(); test(); tick()) work(); }")
        self.assertEqual(aritydiff.compare("x", a, b).returns, [])
        grouped = record("0x1", "{ for ((init()); (log(), test()); (tick())) work(); }")
        self.assertEqual(aritydiff.compare("x", a, grouped).returns, [])
        c = record("0x1", "{ for (i = init(); test(); i += tick()) work(); }")
        self.assertEqual([c.callee for c in aritydiff.compare("x", b, c).returns], ["init", "tick"])

    def test_an_export_and_its_stub_have_different_printed_names(self):
        definitions = (record("0x2000", "void copy(int a,int b) { }", name="copy") |
                       record("0x3000", "void copy_plt(int a,int b,int c) { }", name="copy"))
        a = record("0x1000", "{ copy(a,b); }") | definitions
        b = record("0x1000", "{ copy(a,b,c); }") | definitions
        r = aritydiff.compare("x", a, b)
        self.assertTrue(r.blocking)
        self.assertEqual(r.gained[0].evidence, "inferred void(2)")

    def test_a_known_fifth_argument_is_required_in_both_directions(self):
        callee = record("0x1040", "int callee(int a,int b,int c,int d,int e) { return e; }")
        five = record("0x1000", "{ return callee(a0,2,3,4,a0); }") | callee
        four = record("0x1000", "{ return callee(a0,2,3,4); }") | callee
        lost = aritydiff.compare("mips", five, four)
        self.assertTrue(lost.blocking)
        self.assertEqual(lost.lost[0].verdict, "contradiction")
        gained = aritydiff.compare("mips", four, five)
        self.assertFalse(gained.blocking)
        self.assertEqual(gained.gained[0].verdict, "correction")

    def test_variadic_calls_require_only_the_fixed_prefix(self):
        proto = record("0x2", "int log(char *fmt,...) { return 0; }")
        a = record("0x1", '{ log("ok"); }') | proto
        b = record("0x1", '{ log("%d", v1); }') | proto
        missing = record("0x1", "{ log(); }") | proto
        self.assertFalse(aritydiff.compare("x", a, b).blocking)
        self.assertEqual(aritydiff.compare("x", b, a).lost[0].verdict, "review")
        self.assertEqual(aritydiff.compare("x", a, missing).lost[0].verdict, "contradiction")
        self.assertEqual(aritydiff.compare("x", missing, a).gained[0].verdict, "correction")

    def test_variadic_definition_without_a_fixed_parameter(self):
        proto = record("0x2", "void quiet(...) {}")
        a = record("0x1", "{ quiet(); }") | proto
        b = record("0x1", "{ x = quiet(1); }") | proto
        r = aritydiff.compare("x", a, b)
        self.assertTrue(r.blocking)
        self.assertEqual(r.gained[0].verdict, "review")
        self.assertEqual(r.returns[0].evidence, "inferred void(...)")

    def test_unspecified_arguments_do_not_prove_a_correction(self):
        for params in ("", "KUNA_ANY_ARGS"):
            proto = record("0x2", f"void f({params}) {{ }}")
            a = record("0x1", "{ f(7); }") | proto
            b = record("0x1", "{ f(); }") | proto
            self.assertTrue(aritydiff.compare("x", a, b).blocking)

    def test_unspecified_parameters_keep_the_void_return_type(self):
        proto = record("0x2", "void f(KUNA_ANY_ARGS) {}")
        a = record("0x1", "{ f(1); }") | proto
        b = record("0x1", "{ x = f(1); }") | proto
        r = aritydiff.compare("x", a, b)
        self.assertTrue(r.blocking)
        self.assertEqual(r.returns[0].evidence, "inferred void(?)")

    def test_a_struct_preamble_is_outside_the_function(self):
        prefix = "typedef struct s s;\nstruct s { int a; };\n"
        definition = prefix + "int mode_of(s *a0) // comment\n{ return a0->a; }"
        self.assertEqual(aritydiff.calls(definition), [])
        proto = record("0x2", definition)
        a = record("0x1", "{ mode_of(p); }") | proto
        b = record("0x1", "{ mode_of(p,7); }") | proto
        self.assertTrue(aritydiff.compare("x", a, b).blocking)

    def test_noinline_attribute_preserves_the_prototype(self):
        proto = record("0x2", "__attribute__((noinline)) void f(void) {}")
        a = record("0x1", "{ f(); }") | proto
        b = record("0x1", "{ f(1); }") | proto
        self.assertTrue(aritydiff.compare("x", a, b).blocking)

    def test_comma_operators_discard_results_but_argument_separators_do_not(self):
        proto = record("0x2", "void log(void) {}")
        a = record("0x1", "{ log(); v = uid(); if (v) work(); }") | proto
        b = record("0x1", "{ if ((log(), v = uid(), v)) work(); }") | proto
        self.assertEqual(aritydiff.compare("x", a, b).returns, [])
        c = record("0x1", "{ work(log(), uid()); }") | proto
        self.assertTrue(aritydiff.compare("x", a, c).blocking)
        cast = record("0x1", "{ v = (int)(log(), uid()); if (v) work(); }") | proto
        self.assertEqual(aritydiff.compare("x", a, cast).returns, [])

    def test_return_consumes_only_the_last_comma_operand(self):
        a = record("0x1", "{ audit(); return result(); }")
        for expr in ("(audit(), result())", "audit(), result()"):
            b = record("0x1", "{ return " + expr + "; }")
            self.assertEqual(aritydiff.compare("x", a, b).returns, [])

    def test_losing_a_result_blocks_even_with_unchanged_arity(self):
        before = record("0x1", "{ return f(1); }")
        after = record("0x1", "{ if (ok) f(1); }")
        r = aritydiff.compare("x", before, after)
        self.assertTrue(r.blocking)
        self.assertEqual([(c.callee, c.before, c.after) for c in r.returns], [("f", True, False)])
        self.assertFalse(r.gained or r.lost)
        self.assertFalse(aritydiff.compare("x", after, before).blocking)

    def test_a_corrected_argument_cannot_hide_use_of_a_void_result(self):
        proto = record("0x2", "void f(void) { }")
        a = record("0x1", "{ f(1); }") | proto
        b = record("0x1", "{ x = f(); }") | proto
        r = aritydiff.compare("x", a, b)
        self.assertTrue(r.blocking)
        self.assertEqual(r.lost[0].verdict, "correction")
        self.assertEqual(r.returns[0].verdict, "contradiction")
        fixed = aritydiff.compare("x", b, record("0x1", "{ (void)f(); }") | proto)
        self.assertFalse(fixed.blocking)

    def test_distinguishes_consumed_calls_from_statements(self):
        code = """{
            if (a()) b(); else c();
            while (d()) (*p)(e());
            x = (int)f();
            return g() ? h() : k();
        }"""
        other = "{ a(); b(); c(); d(); (*p)(1); e(); f(); g(); h(); k(); }"
        r = aritydiff.compare("x", record("0x1", code), record("0x1", other))
        self.assertEqual([c.callee for c in r.returns], list("adefghk"))

    @staticmethod
    def repeated(*rows):
        f = record("0x1", "{\n" + "\n".join(row for row, _ in rows) + "\n}")
        f["0x1"]["line_mappings"] = [
            {"line_number": i, "addresses": addresses} for i, (_, addresses) in enumerate(rows, 2)]
        return f

    def test_exact_token_precedes_a_shared_line_mapping(self):
        def image(arg):
            code = f"{{ f({arg}); f(); }}"
            caller = record("0x1", code)
            caller["0x1"].update(tokens=[{"text": "{ "}, {"kind": "function", "address": 16, "text": "f"},
                                         {"text": code[3:]}],
                                  line_mappings=[{"line_number": 1, "addresses": [16, 32]}])
            return caller | record("0x2", "void f(void) {}")
        result = aritydiff.compare("image", image("1"), image(""))
        self.assertEqual([(c.site, c.verdict) for c in result.lost], [("0x10", "correction")])
        self.assertFalse(result.blocking)
        self.assertEqual(result.evaluated, 2)

    def test_same_token_on_multiple_calls_is_not_unique(self):
        def image(arg):
            caller = record("0x1", "{ f(" + arg + "); f(); }")
            tok = {"kind": "function", "address": 16, "text": "f"}
            caller["0x1"]["tokens"] = [{"text": "{ "}, tok, {"text": "(" + arg + "); "}, tok, {"text": "(); }"}]
            return caller | record("0x2", "void f(void) {}")
        result = aritydiff.compare("image", image("1"), image(""))
        self.assertEqual(result.evaluated, 0)
        self.assertTrue(result.blocking)

    def test_void_cast_is_independent_of_outer_expression(self):
        a = record("0x1", "{ quiet(); }") | record("0x2", "void quiet(void) {}")
        for body in ("((void)quiet());", "for (; ready; (void)quiet()) {}", "return ((void)(quiet()), 1);"):
            with self.subTest(body=body):
                r = aritydiff.compare("x", a, a | record("0x1", "{ " + body + " }"))
                self.assertFalse(r.returns)
                self.assertFalse(r.blocking)
        r = aritydiff.compare("x", a, a | record("0x1", "{ (void)quiet()->item; }"))
        self.assertTrue(r.blocking)

    def test_unbraced_return_consumes_final_comma_operand(self):
        a = record("0x1", "{ if (ready) { audit(); return value(); } }")
        for prefix in ("if (ready)", "case 2:", "while (ready)", "if (x) {} else"):
            with self.subTest(prefix=prefix):
                b = record("0x1", "{ " + prefix + " return audit(), value(); }")
                self.assertEqual(aritydiff.compare("x", a, b).returns, [])

    def test_conditional_arms_follow_the_use_of_the_expression(self):
        before = record("0x1", "{ if (test()) f(); else g(); }")
        for body in ("test() ? f() : g();", "((test() ? (f()) : (g())));",
                     "if (ready) test() ? f() : g();", "test() ? f() : x ? g() : 0;",
                     "return (test() ? f() : g()), 0;", "(void)(test() ? f() : g());"):
            with self.subTest(body=body):
                other = record("0x1", "{ " + body + " }")
                self.assertEqual(aritydiff.compare("x", before, other).returns, [])
        for body in ("return test() ? f() : g();", "x = test() ? f() : g();",
                     "work(test() ? f() : g());", "(test() ? f() : g()) + 1;"):
            with self.subTest(body=body):
                r = aritydiff.compare("x", before, record("0x1", "{ " + body + " }"))
                self.assertEqual([c.callee for c in r.returns], ["f", "g"])

    def test_qualified_destructor_is_a_single_callee(self):
        name = "zoo::Dog::~Dog"
        definition = record("0x2", "void zoo::Dog::~Dog(Dog *p) {}")
        old = record("0x1", "{ zoo::Dog::~Dog(v3); }") | definition
        new = record("0x1", "{ x = zoo::Dog::~Dog(v3); }") | definition
        self.assertEqual(aritydiff.calls(old["0x1"]["code"]), [(name, 1)])
        self.assertEqual(aritydiff.calls("{ x = ~foo(); }"), [("foo", 0)])
        r = aritydiff.compare("img", old, new)
        self.assertEqual([(c.callee, c.verdict) for c in r.returns], [(name, "contradiction")])

    def test_indirect_call_uses_its_own_dereference_token(self):
        def nested(arg):
            row = self.repeated((f"(*p)((*q)({arg}));", [16, 32]))
            row["0x1"]["tokens"] = [
                {"text": "{\n("}, {"text": "*", "kind": "operator", "address": 16},
                {"text": "p)(("}, {"text": "*", "kind": "operator", "address": 32},
                {"text": "q)(" + arg + "));\n}"}]
            return aritydiff.functions(json.dumps({"functions": list(row.values())}))
        r = aritydiff.compare("img", nested("7"), nested(""))
        self.assertEqual(r.evaluated, 2)
        self.assertEqual([(c.site, c.before, c.after) for c in r.lost], [("0x20", 1, 0)])
        self.assertTrue(r.blocking)

    def test_initializers_consume_values_but_blocks_do_not(self):
        base = record("0x1", "{ v = f(); w = g(); }")
        for body in ("v = (T){ f(), g() };", "T v = { { f() }, g() };",
                     "return (T){ .x = f(), .y = g() };"):
            with self.subTest(body=body):
                self.assertEqual(aritydiff.compare("img", base, record("0x1", "{ " + body + " }")).returns, [])
        r = aritydiff.compare("img", base, record("0x1", "{ if (x) { f(); } else { g(); } }"))
        self.assertEqual([c.callee for c in r.returns], ["f", "g"])

    def test_matches_reordered_calls_and_reports_unmatched_sites(self):
        a = self.repeated(("g(1);", [4]), ("g(2,3);", [7, 8]), ("g();", [12]))
        b = self.repeated(("g(2);", [8]), ("g(1);", [4]))
        r = aritydiff.compare("x", a, b)
        self.assertEqual(r.evaluated, 2)
        self.assertEqual(r.summary()["unmatched_before"], 1)
        self.assertEqual([(c.site, c.before, c.after) for c in r.lost], [("0x8", 2, 1)])
        self.assertTrue(r.blocking)

    def test_a_shared_argument_instruction_does_not_identify_a_call(self):
        proto = record("0x2", "void g(void) {}")
        a = self.repeated(("g(1);", [16, 32])) | proto
        b = self.repeated(("g();", [16, 64])) | proto
        r = aritydiff.compare("x", a, b)
        self.assertEqual(r.evaluated, 0)
        self.assertTrue(r.blocking)

    def test_call_tokens_disambiguate_repeated_calls_on_one_line(self):
        def pair(first, second):
            f = self.repeated(("/* note */ g(1); g();", [8, 16, 32]))
            f["0x1"]["tokens"] = [{"text": "{\n/* note */ "}, {"text": "g", "kind": "function", "address": first},
                                  {"text": "(1); "}, {"text": "g", "kind": "function", "address": second},
                                  {"text": "();\n}"}]
            return aritydiff.functions(json.dumps({"functions": list(f.values())}))
        r = aritydiff.compare("x", pair(16, 32), pair(32, 16))
        self.assertEqual(r.evaluated, 2)
        self.assertEqual(r.lost[0].site, "0x10")
        self.assertEqual(r.gained[0].site, "0x20")
        self.assertEqual(r.changed, 1)

    def test_ambiguous_order_is_visible_and_cannot_clear_a_loss(self):
        f = record("0x2", "void f(void) { }")
        a = record("0x1", "{ f(1); f(); }") | f
        b = record("0x1", "{ f(); f(); }") | f
        r = aritydiff.compare("x", a, b)
        self.assertTrue(r.unmatched)
        self.assertTrue(r.blocking)
        self.assertEqual(r.lost[0].evidence, "ambiguous order")
        self.assertTrue(r.summary()["untested"])

    def test_a_lost_argument_blocks(self):
        before = record("0x401000", "{\n  CreateFileA(a,b,c,d,e,f,0);\n}")
        after = record("0x401000", "{\n  CreateFileA();\n}")
        report = aritydiff.compare("x.exe", before, after)
        self.assertTrue(report.blocking)
        self.assertEqual([(c.callee, c.before, c.after) for c in report.lost], [("CreateFileA", 7, 0)])

    def test_a_gained_argument_is_reported_without_blocking(self):
        before = record("0x401000", "{\n  sub_40c991();\n}")
        after = record("0x401000", "{\n  sub_40c991(v11,0);\n}")
        report = aritydiff.compare("x.exe", before, after)
        self.assertFalse(report.blocking)
        self.assertEqual(len(report.gained), 1)

    def test_a_dropped_call_or_a_new_error_blocks(self):
        before = record("0x401000", "{\n  g(1);\n  h(2);\n}") | record("0x402000", "{\n  k();\n}")
        after = record("0x401000", "{\n  g(1);\n}") | record("0x402000", "", error="budget exceeded")
        report = aritydiff.compare("x.exe", before, after)
        self.assertTrue(report.blocking)
        self.assertEqual(report.calls_before, 3)
        self.assertEqual(report.calls_after, 1)
        self.assertEqual(len(report.errored), 1)

    def test_identical_output_is_unchanged(self):
        before = record("0x401000", "{\n  g(1);\n}")
        report = aritydiff.compare("x.exe", before, dict(before))
        self.assertEqual((report.changed, report.blocking), (0, False))


class CommandTests(unittest.TestCase):
    def run_diff(self, before, after, *args):
        with unittest.mock.patch.object(aritydiff, "decompile", side_effect=[before, after]) as run, \
                contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
            status = aritydiff.main(["base", "head", "image", "--json", *args])
        self.assertEqual(run.call_count, 2)
        return status, json.loads(out.getvalue())[0], run.call_args_list

    def test_targets_and_declarations_are_independent_of_the_head_options(self):
        a = record("0x1", "{ g(); }")
        b = record("0x1", "{ g(0); }")
        status, r, calls = self.run_diff(a, b, "--base-target", "a", "--head-target", "b",
                                         "--option", "flag", "on", "--prototype", "void g(void);")
        self.assertEqual(status, 1)
        self.assertEqual(calls[0].args[2], ["--target", "a"])
        self.assertEqual(calls[1].args[2], ["--target", "b", "--option", "flag", "on"])
        self.assertEqual((r["base_target"], r["head_target"]), ("a", "b"))
        self.assertEqual(r["evaluated"], 1)
        self.assertEqual(r["gained"][0]["evidence"], "declared void(0)")

    def test_new_violations_do_not_need_a_positional_match(self):
        base = record("0x1", "{ f(); f(); }")
        for code in ("{ f(); f(7); }", "{ f(); x = f(); }", "{ f(); f(); f(7); }"):
            with self.subTest(code=code):
                new = record("0x1", code)
                status, report, _ = self.run_diff(base, new, "--prototype", "void f(void)")
                self.assertEqual(status, 1)
                self.assertTrue(report["unmatched"])
                self.assertTrue(report["violations"])

    def test_declaration_specifiers_do_not_turn_void_into_a_value(self):
        a, b = record("0x1", "{ f(); }"), record("0x1", "{ x = f(); }")
        for decl in ["extern void f(void)", "void __stdcall f(void)", "static inline void f(void)"]:
            status, r, _ = self.run_diff(a, b, "--prototype", decl)
            self.assertEqual(status, 1)
            self.assertEqual(r["returns"][0]["verdict"], "contradiction")
        status, _, _ = self.run_diff(a, b, "--prototype", "extern void *f(void)")
        self.assertEqual(status, 0)

    def test_a_failed_setting_cannot_erase_the_other_setting(self):
        good = record("0x1", "{ f(0); }")
        for a, b, side in [(good, RuntimeError("bad"), "head"), (OSError("bad"), good, "base")]:
            status, r, _ = self.run_diff(a, b)
            self.assertEqual(status, 1)
            self.assertEqual(r["failures"], {side: "bad"})
            self.assertEqual(r["calls_before"] + r["calls_after"], 1)
            self.assertEqual(r["functions"], int(side == "head"))
            self.assertEqual(r["vanished"], [])
            self.assertTrue(r["untested"])
        _, r, _ = self.run_diff(ValueError("a"), OSError("b"))
        self.assertEqual(r["failures"], {"base": "a", "head": "b"})

    def test_per_function_failures_are_counted_separately(self):
        old = record("0x1", "", error="old") | record("0x2", "{}")
        new = record("0x1", "", error="old") | record("0x2", "", error="new")
        status, r, _ = self.run_diff(old, new)
        self.assertEqual(status, 1)
        self.assertEqual(r["errored"], ["0x2: new"])
        self.assertEqual(len(r["base_errors"]), 1)
        self.assertEqual(len(r["head_errors"]), 2)

    def test_no_calls_is_untested(self):
        a = record("0x1", "int f(void) { return 1; }")
        _, r, _ = self.run_diff(a, a)
        self.assertTrue(r["untested"])
        self.assertEqual(r["evaluated"], 0)


class JvmTests(unittest.TestCase):
    @staticmethod
    def method(name, code, descriptor="()V", owner="C", line=1, path="C.java", error=None):
        return {"address_hex": None, "class": owner, "method": name, "descriptor": descriptor,
                "path": path, "line": line, "language": "kotlin" if path.endswith(".kt") else "java",
                "code": code, "error": error}

    def compare(self, before, after):
        def index(rows):
            return aritydiff.functions(json.dumps({"functions": rows}))

        return aritydiff.compare("test.jar", index(before), index(after))

    def sites(self, code, path="C.kt"):
        doc = {"functions": [self.method("f", code, path=path)]}
        return next(iter(aritydiff.functions(json.dumps(doc)).values()))["calls"]

    def test_java_assertion_and_abstract_method(self):
        self.assertEqual(self.sites("void f() { assert v.equals(key); }", "C.java"), [("v.equals", 1)])
        self.assertEqual(self.sites("byte[] finish();", "C.java"), [])

    def test_generic_type_arguments_and_relational_operators(self):
        code = "void f() { check(x instanceof Map<?, ?>); check(a < b, c > (d)); }"
        self.assertEqual(self.sites(code, "C.java"), [("check", 1), ("check", 2)])

    def test_java_shifts_leave_the_enclosing_argument_list_intact(self):
        self.assertEqual(self.sites("void f() { emit(v << 1, extra); }", "C.java"), [("emit", 2)])

    def test_java_switch_patterns_and_guards(self):
        code = """int f(Object o) {
    return switch (o) {
        case Shape.Box(String s) when s.startsWith(prefix) -> s.length();
        default -> 0;
    };
}"""
        self.assertEqual(self.sites(code, "C.java"), [("s.startsWith", 1), ("s.length", 0)])

    def test_labels_and_line_breaks_in_kotlin_call_syntax(self):
        self.assertEqual(self.sites("fun f() { run label17@{ repeat(n) label32@{ tick() } } }"),
                         [("run", 1), ("repeat", 2), ("tick", 0)])
        self.assertEqual(self.sites("fun f() { val x = make()\n (x as Continuation).resumeWith(v) }"),
                         [("make", 0), ("resumeWith", 1)])

    def test_local_variable_does_not_start_an_accessor(self):
        self.assertEqual(self.sites("fun f() { val x = 1; get(x) { consume() } }"),
                         [("get", 2), ("consume", 0)])

    def test_nested_annotations_and_supertype_list(self):
        self.assertEqual(self.sites('@Deprecated("old", replaceWith = ReplaceWith("f()")) fun f() = real()'),
                         [("real", 0)])
        self.assertEqual(self.sites("fun f() = object : Base(x), Marker { fun g() = h() }"),
                         [("Base", 1), ("h", 0)])

    def test_delegation_and_object_body_are_not_trailing_lambdas(self):
        self.assertEqual(self.sites("constructor(x: Any) : this() { initFrom(x) }"),
                         [("this", 0), ("initFrom", 1)])
        self.assertEqual(self.sites("fun f() = object : Base(x) { fun g() = h() }"),
                         [("Base", 1), ("h", 0)])

    def test_labeled_receiver_and_function_value(self):
        self.assertEqual(self.sites("fun f(): suspend (Int) -> Unit { return pump_1@{ x -> "
                                    "this@pump_1.emit(src.next()) } }"),
                         [("this@pump_1.emit", 1), ("src.next", 0)])
        self.assertEqual(self.sites("fun f() = ((adder::add as KFunction) as Function2)(1, 2)"),
                         [("(*)", 2)])

    def test_kotlin_contextual_words_and_trailing_lambdas(self):
        self.assertEqual(self.sites("fun constructor() = synchronized(lock) { emit(1) }"),
                         [("synchronized", 2), ("emit", 1)])
        self.assertEqual(self.sites("fun f() = xs.map { x -> run { x ?: run { fallback() } } }"),
                         [("xs.map", 1), ("run", 1), ("run", 1), ("fallback", 0)])
        self.assertEqual(self.sites("fun f() = get(1) == null"), [("get", 1)])
        self.assertEqual(self.sites("fun f() = get(1) { it }"), [("get", 2)])
        self.assertEqual(self.sites("fun init() { x.init(1) }"), [("x.init", 1)])

    def test_reordered_overloads_retain_the_lost_argument(self):
        stable = self.method("f", "void f(int x) { h(x); }", "(I)V", line=4)
        old = self.method("f", "void f() { g(1); }")
        report = self.compare([old, stable], [stable, dict(old, code="void f() { g(); }")])
        self.assertEqual((report.functions, report.changed, report.calls_before), (2, 1, 2))
        self.assertTrue(report.blocking)
        self.assertEqual([(c.callee, c.before, c.after) for c in report.lost], [("g", 1, 0)])
        self.assertIn("()V", report.lost[0].function)


    def test_descriptor_boundaries_and_per_method_failures(self):
        a = self.method("a", "void a() { g(1); }", "()LX()LY;")
        b = self.method("a()LX", "void b() {}", "()LY;", line=2)
        failed = dict(b, error="budget", code=None)
        report = self.compare([a, b], [failed])
        self.assertEqual((report.functions, report.vanished, report.errored),
                         (2, ["C.a ()LX()LY;"], ["C.a()LX ()LY;: budget"]))
        self.assertTrue(report.blocking)

    def test_nested_method_owns_its_calls_even_after_dedenting(self):
        def methods(call):
            nested = "@Override\npublic void run() {\n   " + call + "\n}"
            outer = ("void f() {\n   new Runnable() {\n      " + nested.replace("\n", "\n      ")
                     + "\n   };\n   g(1); g(1);\n}")
            return [self.method("f", outer, line=10),
                    self.method("run", nested, owner="C$1", line=12)]

        report = self.compare(methods("g(1);"), methods("g();")[::-1])
        self.assertEqual((report.functions, report.calls_before, report.calls_after), (2, 4, 4))
        self.assertEqual([(c.function, c.callee) for c in report.lost], [("C$1.run ()V", "g")])
        self.assertTrue(report.blocking)

    def test_shared_property_counts_each_position_once_across_paths(self):
        def methods(second):
            code = ("var x: Int\n   get() = read(1)\n   set(value) { write(1); " + second + " }")
            return [self.method("getX", code, "()I", path="C.kt"),
                    self.method("setX", code, "(I)V", path="C.kt"),
                    self.method("getX", "val x: Int\n   get() = read(1)", "()I", owner="D", path="D.kt")]

        report = self.compare(methods("write(1);"), methods("write();")[::-1])
        self.assertEqual((report.functions, report.calls_before, report.calls_after), (3, 4, 4))
        self.assertEqual([(c.function, c.callee) for c in report.lost], [("C.setX (I)V", "write")])
        self.assertTrue(report.blocking)

    def test_kotlin_template_expressions_and_escaped_dollars(self):
        code = r'''fun f(i: Int) = wrap("literal(x), \${skip(1)} ${i.toString(16)}",
            """raw ${outer("} ${g(2)}", 3)}""", "escaped \" text()")'''
        old = self.method("f", code, path="C.kt")
        for name, old_call, new_call in [("i.toString", "toString(16)", "toString()"), ("g", "g(2)", "g()")]:
            with self.subTest(name=name):
                report = self.compare([old], [dict(old, code=code.replace(old_call, new_call))])
                self.assertEqual((report.calls_before, report.calls_after), (4, 4))
                self.assertEqual([(c.callee, c.before, c.after) for c in report.lost], [(name, 1, 0)])
                self.assertTrue(report.blocking)

    def test_declarations_comments_and_control_flow_are_not_calls(self):
        java = self.method("f", '@Mark("g()") public void f() { if (p()) h("blank()", 1); /* k() */ }')
        kt = self.method("map", "fun map(x: Int) { fun inner() = one()\n"
                         "  /* a() /* b() */ c() */ xs.map { it.trim() } }", path="F.kt")
        report = self.compare([java, kt], [java, kt])
        self.assertEqual(report.calls_before, 5)
        self.assertFalse(report.blocking)

    def test_generic_function_return_type_and_anonymous_object_are_not_calls(self):
        code = """inline fun <T> byLength(f: (T) -> String): Comparator<T> {
    return object : Comparator {
        override fun compare(x: T, y: T): Int {
            return f(x).length - f(y).length
        }
    }
}"""
        row = self.method("byLength", code, path="C.kt")
        self.assertEqual(self.compare([row], [row]).calls_before, 2)

    def test_one_method_can_be_printed_in_two_distinct_places(self):
        one = self.method("compare", "fun compare() = f(1)", path="C.kt", line=11)
        two = dict(one, line=19)
        after = dict(one, code="fun compare() = f()")
        report = self.compare([one, two], [two, after])
        self.assertEqual((report.functions, report.calls_before, len(report.lost)), (1, 2, 1))
        self.assertTrue(report.blocking)


class UnmatchedTests(unittest.TestCase):
    def groups(self, report):
        self.assertEqual(sum(g.before for g in report.unmatched), report.summary()["unmatched_before"])
        self.assertEqual(sum(g.after for g in report.unmatched), report.summary()["unmatched_after"])
        return {(g.reason, g.callee): g for g in report.unmatched}

    def test_same_location_different_target_is_only_a_hint(self):
        for old, new, reason in [("(*fp)", "copy", "indirect_to_named"), ("copy", "(*fp)", "named_to_indirect"),
                                 ("copy", "write", "changed_target")]:
            a = CompareTests.repeated((old + "(x);", [16]))
            b = CompareTests.repeated((new + "();", [16]))
            r = aritydiff.compare("img", a, b)
            self.assertFalse(r.evaluated or r.lost or r.gained or r.returns)
            groups = self.groups(r)
            left, right = ("(*)" if name == "(*fp)" else name for name in (old, new))
            self.assertEqual(set(groups), {(reason, left), (reason, right)})
            self.assertEqual((groups[reason, left].before, groups[reason, left].after), (1, 0))
            self.assertEqual(groups[reason, right].head_examples[0]["other_callee"], left)
            self.assertEqual(groups[reason, left].base_examples[0]["addresses"], ["0x10"])

    def test_unique_instruction_in_a_wider_line_is_only_a_hint(self):
        old = CompareTests.repeated(("(*fp)(a);", [4, 8]))
        new = CompareTests.repeated(("copy(a, b);", [8]))
        for a, b, reason in [(old, new, "indirect_to_named"), (new, old, "named_to_indirect")]:
            r = aritydiff.compare("img", a, b)
            self.assertEqual({k for k, _ in self.groups(r)}, {reason})
            self.assertEqual(r.evaluated, 0)
            self.assertFalse(r.gained or r.lost)
        for ambiguous in (CompareTests.repeated(("copy(a);", [8, 12])),
                          CompareTests.repeated(("copy(a);", [8]), ("other();", [4]))):
            r = aritydiff.compare("img", old, ambiguous)
            self.assertNotIn("indirect_to_named", {k for k, _ in self.groups(r)})

    def test_ambiguous_overlaps_do_not_strengthen_a_target_hint(self):
        a = CompareTests.repeated(("a();", [4, 8]))
        for extra in ("c();", "c(); d();"):
            b = CompareTests.repeated(("b();", [4]), (extra, [8]))
            for old, new in ((a, b), (b, a)):
                r = aritydiff.compare("img", old, new)
                self.assertEqual(r.evaluated, 0)
                self.assertEqual({reason for reason, _ in self.groups(r)}, {"missing_callee"})

    def test_only_unmatched_occurrences_explain_missing_locations(self):
        a = CompareTests.repeated(("f();", [4]), ("f();", [8]))
        b = CompareTests.repeated(("f();", [4]), ("f();", []))
        for old, new in ((a, b), (b, a)):
            r = aritydiff.compare("img", old, new)
            self.assertEqual(r.evaluated, 1)
            self.assertEqual(set(self.groups(r)), {("missing_address", "f")})
        single = CompareTests.repeated(("f();", [4]))
        r = aritydiff.compare("img", a, single)
        self.assertEqual(set(self.groups(r)), {("missing_occurrence", "f")})

    def test_target_hint_always_shows_the_shared_instruction(self):
        a = CompareTests.repeated(("a();", [4, 8, 12, 16]))
        b = CompareTests.repeated(("b();", [16]))
        for old, new in ((a, b), (b, a)):
            r = aritydiff.compare("img", old, new)
            for (reason, _), group in self.groups(r).items():
                self.assertEqual(reason, "changed_target")
                example, = group.base_examples + group.head_examples
                self.assertIn("0x10", example["addresses"])
                self.assertLessEqual(len(example["addresses"]), 3)

    def test_target_hints_prefer_exact_tokens_to_shared_line_locations(self):
        def image(name, duplicate=False):
            tokens = [{"text": "{ "}, {"kind": "function", "text": name, "address": 16},
                      {"text": "(); "}, {"kind": "function", "text": "g"}, {"text": "(); }"}]
            if duplicate:
                tokens[3]["address"] = 16
            caller = record("0x1", "{ " + name + "(); g(); }")
            caller["0x1"].update(tokens=tokens, line_mappings=[{"line_number": 1, "addresses": [16, 32]}])
            return caller

        for duplicate, reason in ((False, "changed_target"), (True, "missing_callee")):
            r = aritydiff.compare("img", image("a"), image("b", duplicate))
            self.assertEqual(r.evaluated, 1)
            self.assertEqual(set(self.groups(r)), {(reason, "a"), (reason, "b")})

    def test_paired_occurrences_do_not_make_a_partial_overlap_a_repeat(self):
        a = CompareTests.repeated(("f();", [4]), ("f();", [8, 12]))
        b = CompareTests.repeated(("f();", [4]), ("f();", [12, 16]))
        r = aritydiff.compare("img", a, b)
        self.assertEqual(r.evaluated, 1)
        self.assertEqual(set(self.groups(r)), {("ambiguous_location", "f")})

    def test_only_actual_owners_are_affected_by_a_contested_address(self):
        a = CompareTests.repeated(("a(); g();", [4, 8]))
        a["0x1"]["tokens"] = [{"text": "{\na(); "}, {"kind": "function", "address": 8, "text": "g"},
                             {"text": "();\n}"}]
        b = CompareTests.repeated(("b();", [4]), ("g(); h();", [8]))
        for old, new in ((a, b), (b, a)):
            r = aritydiff.compare("img", old, new)
            self.assertEqual(r.evaluated, 1)
            groups = self.groups(r)
            self.assertEqual(set(groups), {("changed_target", "a"), ("changed_target", "b"),
                                           ("missing_callee", "h")})
            group = groups["changed_target", "a"]
            example, = group.base_examples + group.head_examples
            self.assertEqual(example["addresses"], ["0x4"])

    def test_shared_locations_do_not_imply_target_changes(self):
        a = CompareTests.repeated(("a(); b();", [8]))
        b = CompareTests.repeated(("c(); b();", [8]))
        r = aritydiff.compare("img", a, b)
        self.assertEqual(r.evaluated, 1)
        self.assertEqual(set(self.groups(r)), {("missing_callee", "a"), ("missing_callee", "c")})

    def test_repeats_with_and_without_location_evidence(self):
        a = CompareTests.repeated(("f(1); f(2);", [4]), ("g(); g();", []), ("h();", [8]))
        b = CompareTests.repeated(("f(); f(1);", [4]), ("g(); g();", []), ("h();", [16]))
        proto = record("0x2", "void f(void) {}")
        r = aritydiff.compare("img", a | proto, b | proto)
        groups = self.groups(r)
        self.assertEqual(groups["ambiguous_repeat", "f"].before, 2)
        self.assertEqual(groups["missing_address", "g"].after, 2)
        self.assertEqual(groups["no_shared_address", "h"].before, 1)
        self.assertTrue(r.blocking)
        self.assertEqual(r.lost[0].verdict, "review")
        self.assertEqual(r.evaluated, 0)

    def test_examples_are_limited_across_callers_not_per_caller(self):
        images = {}
        for i in range(20):
            images.update(record(hex(i), "{ f(); f(); }"))
        r = aritydiff.compare("img", images, images)
        group, = self.groups(r).values()
        self.assertEqual((group.before, group.after), (40, 40))
        self.assertEqual((len(group.base_examples), len(group.head_examples)), (3, 3))
        self.assertIn("0x0", group.base_examples[0]["function"])
        self.assertNotEqual(group.base_examples[0], group.base_examples[1])

    def test_each_side_uses_its_own_caller_name(self):
        a = record("0x1", "{ g(); g(); }", name="old")
        b = record("0x1", "{ g(); g(); }", name="new")
        r = aritydiff.compare("img", a, b)
        group, = self.groups(r).values()
        self.assertEqual(group.base_examples[0]["function"], "old @ 0x1")
        self.assertEqual(group.head_examples[0]["function"], "new @ 0x1")
        with contextlib.redirect_stdout(io.StringIO()) as out:
            aritydiff._print(r, True)
        self.assertIn("missing_address g 2 -> 2", out.getvalue())
        self.assertIn("head new @ 0x1", out.getvalue())

    def test_failed_caller_and_inconclusive_line_overlap(self):
        a = CompareTests.repeated(("f(1);", [4, 8, 12, 16]))
        b = CompareTests.repeated(("f();", [8, 12, 16, 20]))
        r = aritydiff.compare("img", a, b)
        g = self.groups(r)["ambiguous_location", "f"]
        self.assertEqual(g.base_examples[0]["addresses"], ["0x4", "0x8", "0xc"])
        self.assertTrue(r.blocking)
        failed = aritydiff.compare("img", a, record("0x1", "", error="timeout"))
        self.assertEqual(self.groups(failed)["caller_failed", "f"].before, 1)
        self.assertTrue(failed.blocking)
        self.assertEqual(self.groups(aritydiff.compare("img", {}, {})), {})

    def test_repeats_at_disjoint_locations_are_not_ambiguous(self):
        a = CompareTests.repeated(("f(1);", [4]), ("f(1);", [8]))
        b = CompareTests.repeated(("f(1);", [4]), ("f(1);", [12]))
        r = aritydiff.compare("img", a, b)
        self.assertEqual(r.evaluated, 1)
        self.assertEqual(self.groups(r)["no_shared_address", "f"].after, 1)

    def test_method_identity_and_failures_are_preserved(self):
        row = JvmTests.method("run", "void run() { g(); g(); }")
        by_method = aritydiff.functions(json.dumps({"functions": [row]}))
        r = aritydiff.compare("app.jar", by_method, by_method)
        g = self.groups(r)["ambiguous_repeat", "g"]
        self.assertIn("C.run ()V", g.head_examples[0]["function"])
        r = aritydiff.compare("app.jar", by_method, {})
        self.assertEqual(self.groups(r)["missing_caller", "g"].before, 2)
        self.assertTrue(r.blocking)

    def test_failed_comparison_accounts_for_known_calls_only(self):
        helper = CommandTests()
        status, report, _ = helper.run_diff(record("0x1", "{ f(); }"), RuntimeError("bad"),
                                            "--base-target", "a", "--head-target", "b")
        self.assertEqual(status, 1)
        self.assertEqual((report["base_target"], report["head_target"]), ("a", "b"))
        group, = report["unmatched"]
        self.assertEqual((group["reason"], group["before"], group["after"]), ("run_failed", 1, 0))
        self.assertEqual(report["evaluated"], 0)

    def test_reordered_matches_are_excluded_from_examples(self):
        a = CompareTests.repeated(("f(1);", [4]), ("f(2);", [8]), ("f(3);", [12]))
        b = CompareTests.repeated(("f(3);", [12]), ("f(1);", [4]))
        r = aritydiff.compare("img", a, b)
        self.assertEqual(r.evaluated, 2)
        group, = self.groups(r).values()
        self.assertEqual(group.base_examples[0]["addresses"], ["0x8"])
        self.assertEqual((group.before, group.after), (1, 0))
        self.assertTrue(r.blocking)


class BatchTests(unittest.TestCase):
    def test_chunk_boundaries_and_projection(self):
        class Chunks(io.StringIO):
            def read(self, size=-1):
                if size <= 0 or size > 128 * 1024:
                    raise AssertionError(f"unexpected read size {size}")
                return super().read(min(size, 17))

        data = Chunks('{"functions":[{"address_hex":"0x1","name":"f","code":"{ g(); }",'
                      '"error":null,"variables":[{"name":"unused"}]},'
                      '{"address_hex":"0x2","name":"g","code":null,"error":"budget"}]}')
        expected = record("0x1", "{ g(); }", name="f") | record("0x2", None, "budget", "g")
        self.assertEqual(aritydiff.functions(data), expected)

    def test_a_function_is_delivered_before_reading_the_next_one(self):
        class Pipe:
            def __init__(self):
                self.chunks = iter(['{"functions":[{"address_hex":"0x1"}',
                                    ',{"address_hex":"0x2"}]}', ""])
                self.allowed = 1

            def read(self, size):
                if not self.allowed:
                    raise AssertionError("read past the first function")
                self.allowed -= 1
                return next(self.chunks)

        source = Pipe()
        rows = batch.functions(source)
        self.assertEqual(next(rows), {"address_hex": "0x1"})
        source.allowed = 2
        self.assertEqual(list(rows), [{"address_hex": "0x2"}])

    def test_large_function_and_escaped_delimiters(self):
        code = 'void f() { log("}, ] \\" ü"); }' + " " * 600000
        row = record("0x1", code)["0x1"]
        doc = {"count": 12345, "functions": [row], "other": {"functions": [], "flag": False}}
        self.assertEqual(aritydiff.functions(json.dumps(doc)), {"0x1": row})
        self.assertEqual(aritydiff.functions(json.dumps(doc, ensure_ascii=False, indent=2)), {"0x1": row})

    def test_class_bodies_are_discarded_one_at_a_time(self):
        data = json.dumps({"functions": [], "classes": [{"code": "x" * 5000}] * 200})
        decode = json.JSONDecoder.raw_decode

        def bounded_decode(decoder, text, pos):
            self.assertLess(len(text) - pos, 256 * 1024)
            return decode(decoder, text, pos)

        with unittest.mock.patch.object(json.JSONDecoder, "raw_decode", bounded_decode):
            self.assertEqual(aritydiff.functions(data), {})
        with self.assertRaises(ValueError):
            aritydiff.functions('{"functions":[], "classes":[{},]}')

    def test_invalid_documents_do_not_return_a_partial_index(self):
        for doc in ('{}', '{"functions":{}}', '{"functions":[null]}', '{"functions":[{}]}',
                    '{"functions":[{"address_hex":null}]}',
                    '{"functions":[{"address_hex":"1"},', '{"functions":[],}',
                    '{"functions":[],"functions":[]}', '{"functions":[]}garbage'):
            with self.subTest(doc=doc), self.assertRaises(ValueError):
                aritydiff.functions(doc)

    def test_a_bad_record_does_not_buffer_the_rest_of_the_document(self):
        data = io.StringIO('{"functions":[{"invalid": !' + ' ' * 1000000)
        with self.assertRaises(ValueError):
            aritydiff.functions(data)
        self.assertLess(data.tell(), 1000000)


class ProcessTests(unittest.TestCase):
    def cli(self, script):
        # Exercise real OS pipes with a small, deterministic producer.
        popen = subprocess.Popen

        def run(command, **kwargs):
            child = popen([sys.executable, "-c", script, *command[1:]], **kwargs)
            # A regression in either pipe drain must fail instead of hanging CI.
            timer = threading.Timer(15, child.kill)
            self.addCleanup(timer.cancel)
            timer.start()
            return child

        return unittest.mock.patch("subprocess.Popen", side_effect=run)

    def test_jvm_fallback_does_not_apply_c_declarations(self):
        method = JvmTests.method("m", "void m() { f(1); }")
        script = f"""
import json, sys
if '--language' in sys.argv:
    sys.exit('error: --language c: ' + sys.argv[2] + ' is a JVM input (jar)')
assert '--tokens' not in sys.argv
row = {method!r}
if '--option' in sys.argv:
    row['code'] = 'void m() {{ f(); }}'
print(json.dumps({{'functions': [row], 'language': 'java'}}))
"""
        with self.cli(script), contextlib.redirect_stdout(io.StringIO()) as out, \
                contextlib.redirect_stderr(io.StringIO()):
            # The JVM diagnostic follows the full input path.
            path = "nested/" * 64 + "x.jar"
            status = aritydiff.main(["base", "head", path, "--json", "--prototype", "void f(void)",
                                     "--option", "test", "on"])
        report, = json.loads(out.getvalue())
        self.assertEqual(status, 1)
        self.assertEqual(report["evaluated"], 1)
        self.assertEqual(report["lost"][0]["verdict"], "review")
        self.assertIn("C.m ()V", report["lost"][0]["function"])

    def test_rejects_non_c_native_output_and_duplicate_addresses(self):
        for doc in ('{"language":"rust-language","functions":[]}',
                    '{"language":"rust-language","functions":[{"address_hex":"1"}]}',
                    '{"functions":[{"address_hex":"1"},{"address_hex":"1"}]}'):
            with self.subTest(doc=doc), self.assertRaises(ValueError):
                aritydiff.functions(doc)

    def test_native_language_errors_do_not_retry_the_default_renderer(self):
        script = """
import sys
if '--language' in sys.argv:
    sys.exit('error: --language c: renderer unavailable')
print('{"functions":[]}')
"""
        with self.cli(script) as run, self.assertRaisesRegex(RuntimeError, "renderer unavailable"):
            aritydiff.decompile("kuna", Path("image"), [], 30)
        self.assertEqual(run.call_count, 1)

    def test_older_builds_without_token_support_still_work(self):
        script = """
import sys
if '--tokens' in sys.argv:
    sys.exit('error: unknown option --tokens')
print('{"functions":[]}')
"""
        with self.cli(script) as run:
            self.assertEqual(aritydiff.decompile("kuna", Path("image"), [], 30), {})
        self.assertEqual(run.call_count, 2)
        self.assertIn("--tokens", run.call_args_list[0].args[0])
        self.assertNotIn("--tokens", run.call_args_list[1].args[0])

    def test_a_failed_command_can_still_report_function_errors(self):
        doc = {"functions": [{"address_hex": "0x1", "error": "timeout"}], "error": "zero function bodies"}
        for status in (0, 1):
            script = f"import sys; print({json.dumps(doc)!r}); sys.exit({status})"
            with self.subTest(status=status), self.cli(script), self.assertRaises(aritydiff.FailedRun) as exc:
                aritydiff.decompile("kuna", Path("x"), [], 30)
            self.assertIn("zero function bodies", str(exc.exception))
            self.assertEqual(exc.exception.records["0x1"]["error"], "timeout")

    def test_malformed_tokens_fail_one_side_and_leave_the_batch_running(self):
        doc = {"functions": [{"address_hex": "0x1", "code": "{ f(); }", "tokens": [{}]}]}
        script = f"""
import sys
print({json.dumps(doc)!r} if 'a' in sys.argv and '--option' not in sys.argv else '{{"functions":[]}}')
"""
        with self.cli(script), contextlib.redirect_stdout(io.StringIO()) as out, \
                contextlib.redirect_stderr(io.StringIO()):
            status = aritydiff.main(["base", "head", "a", "b", "--json", "--option", "test", "on"])
        first, second = json.loads(out.getvalue())
        self.assertEqual(status, 1)
        self.assertIn("token", first["failures"]["base"])
        self.assertFalse(second["blocking"])

    def test_line_only_preserves_the_c_language_request(self):
        with self.cli("""print('{"functions":[]}')""") as run, contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(aritydiff.main(["a", "b", "image", "--line-only"]), 0)
        for call in run.call_args_list:
            command = call.args[0]
            self.assertNotIn("--tokens", command)
            self.assertEqual(command[command.index("--language") + 1], "c")

    def test_each_build_finds_its_own_specs(self):
        with unittest.mock.patch.dict("os.environ", clear=True), \
                self.cli("""print('{"functions":[]}')""") as run:
            aritydiff.decompile("kuna", Path("x.exe"), [], 30)
        self.assertNotIn("KUNA_SPECS", run.call_args.kwargs.get("env") or {})

    def test_comparison_preserves_normal_variable_recovery_and_head_options(self):
        # The CLI consults variables when choosing whether to replace a body.
        with self.cli("""print('{"functions":[]}')""") as run, contextlib.redirect_stdout(io.StringIO()):
            status = aritydiff.main(["base", "head", "x", "--max-fn-seconds", "42", "--option", "example", "on"])
        self.assertEqual(status, 0)
        args = ["decompile-all", "x", "--json", "--language", "c", "--tokens", "--max-fn-seconds", "42"]
        self.assertEqual([call.args[0] for call in run.call_args_list],
                         [["base", *args], ["head", *args, "--option", "example", "on"]])

    def test_large_diagnostics_cannot_block_the_output_pipe(self):
        script = """
import sys
sys.stderr.write('warning' * 100000)
print('{"functions":[]}')
"""
        with self.cli(script), unittest.mock.patch("tempfile.TemporaryFile", side_effect=PermissionError):
            self.assertEqual(aritydiff.decompile("kuna", Path("x"), [], 30), {})

    def test_failed_process_keeps_its_diagnostic_even_with_incomplete_json(self):
        for stdout in ('{"functions":[]}', '{"functions":[', '!' * 10, ''):
            script = f"""
import sys
sys.stdout.write({stdout!r} + ' ' * 500000)
sys.exit('decompilation failed')
"""
            with self.subTest(stdout=stdout), self.cli(script) as run:
                with self.assertRaisesRegex(RuntimeError, "decompilation failed"):
                    aritydiff.decompile("kuna", Path("x"), [], 30)
                self.assertEqual(run.call_count, 1)

    def test_success_with_truncated_json_fails(self):
        with self.cli("""import sys; print("note: example", file=sys.stderr); print('{"functions":[')"""):
            with self.assertRaisesRegex(RuntimeError, "decompile-all x failed: .*JSON"):
                aritydiff.decompile("kuna", Path("x"), [], 30)


class CorpusTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="kuna-prepr-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.member = b"MZ fake launcher"
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("pkg/cli-32.exe", self.member)
        self.archive = self.root / "pkg.whl"
        self.archive.write_bytes(buffer.getvalue())

    def entry(self, member_sha=None):
        return corpus.Entry("cli-32.exe", self.archive.as_uri(),
                            hashlib.sha256(self.archive.read_bytes()).hexdigest(),
                            member_sha or hashlib.sha256(self.member).hexdigest(), "pkg/cli-32.exe")

    def test_extracts_and_caches_a_pinned_member(self):
        entry = self.entry()
        path = corpus.fetch(entry, self.root / "cache")
        self.assertEqual(path.read_bytes(), self.member)
        self.archive.unlink()
        self.assertEqual(corpus.fetch(entry, self.root / "cache"), path)

    def test_refuses_a_member_whose_hash_moved(self):
        with self.assertRaises(ValueError):
            corpus.fetch(self.entry("0" * 64), self.root / "cache")

    def test_the_local_corpus_reads_its_list(self):
        binary = self.root / "game.exe"
        binary.write_bytes(b"MZ")
        listing = self.root / "local.txt"
        listing.write_text(f"# machine-local\n\n{binary}  # a comment\n")
        with unittest.mock.patch.dict("os.environ", {"KUNA_PREPR_LOCAL": str(listing)}):
            self.assertEqual(corpus.resolve("local"), [binary])
            listing.write_text(f"{self.root / 'missing.exe'}\n")
            with self.assertRaises(FileNotFoundError):
                corpus.resolve("local")

    def test_every_pinned_entry_has_both_hashes(self):
        for entries in corpus.CORPORA.values():
            for entry in entries:
                self.assertRegex(entry.url_sha256, r"^[0-9a-f]{64}$")
                self.assertRegex(entry.sha256, r"^[0-9a-f]{64}$")
                self.assertTrue(entry.url.startswith("https://"))


if __name__ == "__main__":
    unittest.main()
