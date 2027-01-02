from __future__ import annotations

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts import deflatten_bench as bench

COMPILER = next(filter(None, map(shutil.which, ("cc", "clang", "gcc"))), None)
CHECK = """#include <stdio.h>
int main(void) {
  unsigned s = 1;
  for (int row = 0; row < 3000; ++row) {
    unsigned a = (s = s * 1664525u + 1013904223u) >> (row %% 28), b = (s = s * 1664525u + 1013904223u) >> 3;
%s  }
  return 0;
}
"""


class GeneratedFunctions(unittest.TestCase):
    def test_a_seed_always_gives_the_same_function(self):
        for style in bench.SOURCE_STYLES:
            self.assertEqual(bench.function_source(7, style, "f"), bench.function_source(7, style, "f"))

    def test_every_block_is_reachable_by_a_state_of_its_own(self):
        blocks = bench.lowered(bench.Program(3))
        flattener = bench.Flattener("constant", blocks, 3)
        self.assertEqual(len(set(flattener.states)), len(blocks))
        self.assertGreaterEqual(len(blocks), bench.FEWEST_BLOCKS)
        self.assertNotIn("open", [block.exit[0] for block in blocks])

    @unittest.skipUnless(COMPILER, "no C compiler")
    def test_flattening_keeps_the_meaning(self):
        seeds = range(1, 13)
        source, calls = bench.HELPERS, ""
        for seed in seeds:
            source += bench.function_source(seed, "plain", "plain_%d" % seed)
            for style in bench.SOURCE_STYLES:
                name = "%s_%d" % (style, seed)
                source += bench.function_source(seed, style, name)
                calls += "    if (%s(a, b) != plain_%d(a, b)) { puts(\"%s\"); return 1; }\n" % (name, seed, name)
        with tempfile.TemporaryDirectory() as folder:
            path, built = Path(folder, "all.c"), Path(folder, "all.exe")
            path.write_text(source + CHECK % calls, encoding="utf-8")
            subprocess.run([COMPILER, "-w", "-O1", str(path), "-o", str(built)], check=True)
            ran = subprocess.run([str(built)], capture_output=True, text=True, timeout=60)
        self.assertEqual((ran.returncode, ran.stdout), (0, ""))


class Reports(unittest.TestCase):
    def test_every_piece_helper_keeps_its_bytes(self):
        self.assertIn("#define SUB43(v, skipped) ((u32)((u64)(v) >> 8 * (skipped) & "
                      "(0xffffffffffffffffull >> 40)))\n", bench.PRELUDE)
        self.assertIn("#define CONCAT31(high, low) ((u32)((u64)(high) << 8 | ((u64)(low) & "
                      "(0xffffffffffffffffull >> 56))))\n", bench.PRELUDE)
        self.assertNotIn("SUB44", bench.PRELUDE)
        self.assertNotIn("CONCAT63", bench.PRELUDE)

    def test_the_header_says_whether_the_dispatcher_is_gone(self):
        removed = "int f(int a) // warn: deflatten: dispatcher removed (5 states, 90 instructions from 80)\n{"
        kept = "int f(int a) // warn: deflatten: no dispatcher found; the function is shown as it is\n{"
        self.assertEqual(bench.split_report(removed), (True, "dispatcher removed"))
        self.assertEqual(bench.split_report(kept), (False, "no dispatcher found"))
        self.assertEqual(bench.split_report("int f(int a)\n{"), (False, "nothing reported"))

    def test_long_has_four_bytes_in_32_bit_code(self):
        code = "long long f(unsigned long a) { return (long)a; }"
        self.assertEqual(bench.to_host_types(code, 32), "long long f(unsigned int a) { return (int)a; }")

    def test_a_global_llvm_has_renamed_is_valid_c(self):
        self.assertEqual(bench.to_host_types("if (10 <= y.6 || x.12)", 64), "if (10 <= y || x)")

    def test_a_style_names_the_passes_in_order(self):
        build = bench.Build("ollvm-split,fla,bcf", "clang", "O0", 64)
        _, obfuscate, _ = bench.obfuscation_commands(build, Path("f.c"), Path("p.so"), "opt")
        self.assertIn("-passes=function(split-basic-blocks,flattening,bogus)", obfuscate)

    def test_ollvm_styles_need_the_plugin(self):
        self.assertNotIn("ollvm-fla", {b.style for b in bench.select_builds(bench.argument_parser().parse_args([]))})
        with_plugin = bench.argument_parser().parse_args(["--plugin", "x.so", "--level", "O1"])
        styles = {build.style for build in bench.select_builds(with_plugin)}
        self.assertTrue(styles.issuperset(bench.OLLVM_STYLES))


if __name__ == "__main__":
    unittest.main()
