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

    def test_a_quote_character_or_a_comment_hides_no_call_and_adds_none(self):
        code = ("{\n  int *v1; // eax\n  \n  ((int *)a0)[9] = 0;\n  if (c == '\\\"') { // branch-flip\n"
                "    (v1)[0] = 1;\n  }\n  g(1,\"x\");\n  /* h(1) */\n}")
        self.assertEqual(aritydiff.calls(code), [("g", 2)])


class CompareTests(unittest.TestCase):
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

    def test_null_addresses_keep_the_existing_address_index(self):
        # The JVM renderer can emit overlapping source for an enclosing
        # method and its nested method. Streaming must not count it twice.
        def index(call):
            rows = [
                {"class": "C", "method": "f", "descriptor": "()V", "address_hex": None,
                 "code": "{ new Runnable() { public void run() { " + call + " } }; }"},
                {"class": "C$1", "method": "run", "descriptor": "()V", "address_hex": None,
                 "code": "{ " + call + " }"},
            ]
            return aritydiff.functions(json.dumps({"functions": rows}))

        before, after = index("g(1);"), index("g();")
        report = aritydiff.compare("C.class", before, after)
        self.assertEqual((report.calls_before, len(report.lost)), (1, 1))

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
        args = ["decompile-all", "x", "--json", "--max-fn-seconds", "42"]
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
