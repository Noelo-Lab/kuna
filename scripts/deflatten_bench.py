from __future__ import annotations

import argparse
import json
import os
import random
import re
import subprocess
import sys
import tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass
from pathlib import Path

from scripts import mba_bench, paths

DESCRIPTION = """Generate random C functions, flatten their control flow, decompile them with
--deobfuscate deflatten, compile the printed C again and compare it with the
original on random inputs. The style plain is the same function without
flattening: what is wrong there is not the technique's fault.

Each row counts how often the dispatcher was removed, how many printed functions
equal the original, differ, are printed without a result (void), do not compile
or were not printed. The exit status is 1 when a deflattened function differs."""

EXAMPLES = """examples:
  python -m scripts.deflatten_bench
  python -m scripts.deflatten_bench --style constant --cc gcc --level O2 --count 50
  python -m scripts.deflatten_bench --plugin libLLVMObfuscator.so --style ollvm-fla,bcf

The plugin is an OLLVM port for a stock clang, such as eshard/obfuscator-llvm."""

SOURCE_STYLES = ("constant", "arithmetic", "pair", "table", "callee", "aligned")
OLLVM_PASSES = {"fla": "flattening", "bcf": "bogus", "sub": "substitution", "split": "split-basic-blocks"}
OLLVM_STYLES = ("ollvm-fla", "ollvm-split,fla", "ollvm-fla,bcf", "ollvm-bcf,fla", "ollvm-fla,sub",
                "ollvm-split,fla,bcf,sub")
LEVELS = ("O0", "O1", "O2")
LOCALS = ("p", "q", "r")
OPERATORS = ("+", "-", "*", "^", "&", "|")
COMPARISONS = ("<", ">", "==", "!=", "<=", ">=")
MAX_DEPTH = 2
FEWEST_BLOCKS = 6
HELPERS = """#pragma GCC visibility push(hidden)
__attribute__((noinline)) unsigned kdb_mix(unsigned v) { return (v ^ (v >> 7)) * 0x9e3779b1u; }
__attribute__((noinline)) void kdb_step(unsigned *state, unsigned to) { *state = to; }
#pragma GCC visibility pop
"""
OLLVM_GLOBALS = "static int x, y;\n"
RENAMED_GLOBAL = re.compile(r"\b([xy])\.\d+\b")
DECLARATIONS = "unsigned kdb_mix();\nvoid kdb_step();\n" + OLLVM_GLOBALS
REPORTED = re.compile(r"deflatten: ([^\n]*?)(?: \(\d|; the function|$)", re.M)
REMOVED = "dispatcher removed"
SLOTS = 16
HARNESS = r"""
static uint64_t kdb_state;

static uint64_t next_random(void) {
  uint64_t z = kdb_state += 0x9e3779b97f4a7c15ULL;
  z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
  z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
  return z ^ (z >> 31);
}

static unsigned drawn(void) {
  uint64_t bits = next_random();
  switch (next_random() % 4) {
  case 0: return bits % 16;
  case 1: return -(unsigned)(bits % 16);
  case 2: return bits % 1024;
  default: return (unsigned)bits;
  }
}

int main(int argc, char **argv) {
  int total = (int)(sizeof KDB_CASES / sizeof KDB_CASES[0]);
  for (int index = argc > 1 ? atoi(argv[1]) : 0; index < total; ++index) {
    kdb_state = 0x6b756e61;
    long row = 0;
    for (; row < KDB_ROWS; ++row) {
      uint64_t passed[KDB_SLOTS];
      for (int i = 0; i < KDB_SLOTS; ++i) passed[i] = next_random();
      unsigned a = drawn(), b = drawn();
      passed[0] = a;
      passed[1] = b;
      unsigned want = KDB_CASES[index].original(a, b);
      unsigned got = (unsigned)KDB_CASES[index].printed(passed);
      if (got != want) {
        printf("%d differs %u %u %u %u\n", index, got, want, a, b);
        break;
      }
    }
    if (row == KDB_ROWS) printf("%d equal %ld\n", index, row);
    fflush(stdout);
  }
  return 0;
}
"""


@dataclass
class Block:
    lines: list[str]
    exit: tuple


@dataclass(frozen=True)
class Build:
    style: str
    compiler: str
    level: str
    bits: int


@dataclass(frozen=True)
class Result:
    build: Build
    function: str
    removed: bool
    reason: str
    verdict: str
    detail: str = ""
    code: str = ""


def piece_helpers() -> str:
    lines = ["typedef u32 undefined3; typedef u64 undefined5; typedef u64 undefined6; typedef u64 undefined7;",
             "typedef unsigned __int128 undefined16;"]
    for first in range(1, 9):
        for second in range(1, 9):
            low = "(%#xull >> %d)" % ((1 << 64) - 1, 64 - 8 * second)
            kind = "u%d" % mba_bench.storage(8 * second)
            if second < first:
                lines.append("#define SUB%d%d(v, skipped) ((%s)((u64)(v) >> 8 * (skipped) & %s))" % (
                    first, second, kind, low))
            if first + second <= 8:
                joined = "u%d" % mba_bench.storage(8 * (first + second))
                lines.append("#define CONCAT%d%d(high, low) ((%s)((u64)(high) << %d | ((u64)(low) & %s)))" % (
                    first, second, joined, 8 * second, low))
    for size in (1, 2, 4, 8):
        for name, kind, action in (("CARRY", "u", "add"), ("SCARRY", "s", "add"), ("SBORROW", "s", "sub")):
            number = "%s%d" % (kind, 8 * size)
            lines.append("#define %s%d(a, b) __builtin_%s_overflow((%s)(a), (%s)(b), &(%s){0})" % (
                name, size, action, number, number, number))
    return "\n".join(lines) + "\n"


PRELUDE = mba_bench.HOST_PRELUDE + piece_helpers() + DECLARATIONS


class Program:
    def __init__(self, seed: int):
        self.random = random.Random(seed)
        while True:
            self.counters = 0
            self.statements = self.sequence(0, 4)
            self.result = self.expression(2)
            if len(lowered(self)) >= FEWEST_BLOCKS:
                break

    def variable(self) -> str:
        return self.random.choice(("a", "b", *LOCALS))

    def expression(self, depth: int) -> str:
        pick = self.random
        if depth == 0 or pick.random() < 0.2:
            return self.variable() if pick.random() < 0.75 else "%uu" % pick.choice((1, 3, 7, 13, 255, 0x1234567))
        if pick.random() < 0.15:
            return "(%s >> %d)" % (self.expression(depth - 1), pick.randint(1, 12))
        return "(%s %s %s)" % (self.expression(depth - 1), pick.choice(OPERATORS), self.expression(depth - 1))

    def condition(self) -> str:
        pick = self.random
        if pick.random() < 0.3:
            return "(%s & %du) != 0" % (self.variable(), pick.choice((1, 2, 4, 8)))
        right = self.variable() if pick.random() < 0.4 else "%du" % pick.choice((0, 1, 10, 100, 5000))
        return "%s %s %s" % (self.expression(1), pick.choice(COMPARISONS), right)

    def sequence(self, depth: int, most: int) -> list[tuple]:
        return [self.statement(depth) for _ in range(self.random.randint(2, most))]

    def statement(self, depth: int) -> tuple:
        pick, target = self.random, self.random.choice(LOCALS)
        kind = pick.random()
        if depth < MAX_DEPTH and kind < 0.3:
            otherwise = self.sequence(depth + 1, 2) if pick.random() < 0.6 else []
            return "if", self.condition(), self.sequence(depth + 1, 3), otherwise
        if depth < MAX_DEPTH and kind < 0.5:
            counter = "i%d" % self.counters
            self.counters += 1
            bound = "(%s & 7u) + %du" % (self.variable(), pick.randint(1, 3))
            return "loop", counter, bound, self.sequence(depth + 1, 3)
        if kind < 0.57:
            return "switch", target, self.variable(), [self.expression(1) for _ in range(pick.randint(5, 8))]
        if kind < 0.64:
            return "set", target, "kdb_mix(%s)" % self.expression(1)
        if kind < 0.69:
            return "leave", self.condition(), self.expression(1)
        return "set", target, self.expression(2)

    def locals(self) -> str:
        counters = "".join("  unsigned i%d = 0;\n" % number for number in range(self.counters))
        return "  unsigned p = 1, q = 2, r = 3;\n" + counters


def switch_lines(statement: tuple) -> list[str]:
    _, target, value, results = statement
    cases = ["case %d: %s = %s; break;" % (number, target, result) for number, result in enumerate(results)]
    return ["switch (%s & 15u) {" % value, *cases, "default: %s += 5u; break;" % target, "}"]


def plain_lines(statements: list[tuple]) -> list[str]:
    lines: list[str] = []
    for statement in statements:
        kind = statement[0]
        if kind == "set":
            lines.append("%s = %s;" % statement[1:])
        elif kind == "leave":
            lines.append("if (%s) return %s;" % statement[1:])
        elif kind == "switch":
            lines.extend(switch_lines(statement))
        elif kind == "if":
            lines += ["if (%s) {" % statement[1], *plain_lines(statement[2]), "} else {",
                      *plain_lines(statement[3]), "}"]
        else:
            _, counter, bound, body = statement
            lines += ["for (%s = 0; %s < %s; ++%s) {" % (counter, counter, bound, counter),
                      *plain_lines(body), "}"]
    return lines


def lowered(program: Program) -> list[Block]:
    blocks = [Block([], ("open",))]

    def start() -> int:
        blocks.append(Block([], ("open",)))
        return len(blocks) - 1

    def append(at: int, statements: list[tuple]) -> int:
        for statement in statements:
            kind = statement[0]
            if kind == "set":
                blocks[at].lines.append("%s = %s;" % statement[1:])
            elif kind == "switch":
                blocks[at].lines.extend(switch_lines(statement))
            elif kind == "leave":
                leaving, after = start(), start()
                blocks[leaving].exit = ("return", statement[2])
                blocks[at].exit = ("if", statement[1], leaving, after)
                at = after
            elif kind == "if":
                then, otherwise, after = start(), start(), start()
                blocks[at].exit = ("if", statement[1], then, otherwise)
                blocks[append(then, statement[2])].exit = ("goto", after)
                blocks[append(otherwise, statement[3])].exit = ("goto", after)
                at = after
            else:
                _, counter, bound, body = statement
                test, inside, after = start(), start(), start()
                blocks[at].lines.append("%s = 0;" % counter)
                blocks[at].exit = ("goto", test)
                blocks[test].exit = ("if", "%s < %s" % (counter, bound), inside, after)
                last = append(inside, body)
                blocks[last].lines.append("++%s;" % counter)
                blocks[last].exit = ("goto", test)
                at = after
        return at

    blocks[append(0, program.statements)].exit = ("return", program.result)
    return blocks


class Flattener:
    def __init__(self, style: str, blocks: list[Block], seed: int):
        self.style, self.blocks = style, blocks
        draw = random.Random(seed ^ 0x5bd1)
        self.states = draw.sample(range(1, 1 << 32), len(blocks))
        self.masks = [draw.getrandbits(32) for _ in blocks]

    def value(self, here: int, to: int) -> str:
        if self.style == "arithmetic":
            return "%#xu" % (self.states[here] ^ self.states[to])
        if self.style == "table":
            return "%du" % to
        return "%#xu" % self.states[to]

    def advance(self, here: int, choice: str) -> list[str]:
        if self.style == "arithmetic":
            return ["state ^= %s;" % choice]
        if self.style == "table":
            return ["state = table[%s];" % choice]
        if self.style == "callee":
            return ["kdb_step(&state, %s);" % choice]
        return ["state = %s;" % choice]

    def next_state(self, here: int) -> list[str]:
        leave = self.blocks[here].exit
        if leave[0] == "return":
            return ["return %s;" % leave[1]]
        if self.style == "pair":
            targets = leave[1:] if leave[0] == "goto" else leave[2:]
            picks = [(self.masks[to], self.masks[to] ^ self.states[to]) for to in targets]
            if leave[0] == "goto":
                return ["high = %#xu; low = %#xu;" % picks[0], "state = high ^ low;"]
            return ["if (%s) { high = %#xu; low = %#xu; } else { high = %#xu; low = %#xu; }" % (
                leave[1], *picks[0], *picks[1]), "state = high ^ low;"]
        if leave[0] == "goto":
            return self.advance(here, self.value(here, leave[1]))
        return self.advance(here, "(%s) ? %s : %s" % (
            leave[1], self.value(here, leave[2]), self.value(here, leave[3])))

    def lines(self) -> list[str]:
        lines = []
        if self.style == "table":
            lines.append("static const unsigned table[] = {%s};" % ", ".join("%#xu" % s for s in self.states))
        if self.style == "pair":
            lines.append("unsigned high = 0, low = 0;")
        if self.style == "aligned":
            lines.append("__attribute__((aligned(32))) volatile unsigned wide[8]; wide[a & 7u] = b;")
        lines += ["unsigned state = %#xu;" % self.states[0], "for (;;) switch (state) {"]
        for number, block in enumerate(self.blocks):
            lines += ["case %#xu:" % self.states[number], *block.lines, *self.next_state(number)]
            if block.exit[0] != "return":
                lines.append("break;")
        return lines + ["}"]


def function_source(seed: int, style: str, name: str) -> str:
    program = Program(seed)
    if style in SOURCE_STYLES:
        lines = Flattener(style, lowered(program), seed).lines()
    else:
        lines = [*plain_lines(program.statements), "return %s;" % program.result]
    return "unsigned %s(unsigned a, unsigned b)\n{\n%s%s}\n" % (
        name, program.locals(), "".join("  %s\n" % line for line in lines))


def split_report(code: str) -> tuple[bool, str]:
    found = REPORTED.search(code)
    reason = found[1].strip() if found else "nothing reported"
    return reason.startswith(REMOVED), reason


def to_host_types(code: str, bits: int) -> str:
    code = RENAMED_GLOBAL.sub(r"\1", code)
    if bits == 64:
        return mba_bench.to_host_types(code)
    code = re.sub(r"\blong\s+long\b", "kdb_wide", code)
    code = re.sub(r"\blong\b", "int", code)
    return re.sub(r"\bkdb_wide\b", "long long", code)


def code_flags(build: Build) -> list[str]:
    flags = ["-m%d" % build.bits, "-fno-stack-protector", "-fcf-protection=none", "-ffreestanding", "-fPIC", "-w"]
    return flags + ["-fbracket-depth=100000"] * ("clang" in build.compiler)


def library_command(build: Build, source: Path, library: Path) -> list[str]:
    linker = ["-fuse-ld=lld"] if "clang" in build.compiler else []
    return [build.compiler, "-%s" % build.level, *code_flags(build), "-nostdlib", "-shared", *linker,
            "-o", str(library), str(source)]


def obfuscation_commands(build: Build, source: Path, plugin: Path, opt: str) -> tuple[list[str], list[str], Path]:
    passes = ",".join(OLLVM_PASSES[name] for name in build.style.removeprefix("ollvm-").split(","))
    plain, obfuscated = source.with_suffix(".ll"), source.with_suffix(".obf.ll")
    to_ir = [build.compiler, "-O0", "-Xclang", "-disable-O0-optnone", *code_flags(build), "-S", "-emit-llvm",
             "-o", str(plain), str(source)]
    obfuscate = [opt, "-load-pass-plugin", str(plugin), "-passes=function(%s)" % passes, "-S",
                 "-o", str(obfuscated), str(plain)]
    return to_ir, obfuscate, obfuscated


def compile_library(build: Build, seeds: dict[str, int], args: argparse.Namespace, work: Path) -> Path:
    source, library = work / "flattened.c", work / "flattened.so"
    source.write_text(HELPERS + "".join(
        function_source(seed, build.style, name) for name, seed in seeds.items()), encoding="utf-8")
    commands = []
    if build.style.startswith("ollvm-"):
        *commands, source = obfuscation_commands(build, source, args.plugin.resolve(), args.opt)
    commands.append(library_command(build, source, library))
    environment = {**os.environ, "LLVM_OBF_SEED": "%032X" % (args.seed + 1)}
    for command in commands:
        result = subprocess.run(command, capture_output=True, text=True, errors="replace", env=environment)
        if result.returncode:
            raise RuntimeError("%s failed:\n%s" % (" ".join(command), result.stderr[-2000:]))
    return library


def harness_source(names: list[str], rows: int) -> str:
    declared = "".join(
        "unsigned kdbo_%s(unsigned, unsigned);\nuint64_t kmbp_%s(const uint64_t *);\n" % (name, name)
        for name in names)
    cases = "".join("  {kdbo_%s, kmbp_%s},\n" % (name, name) for name in names)
    return "".join([
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n",
        "#define KDB_ROWS %dL\n#define KDB_SLOTS %d\n" % (rows, SLOTS), declared,
        "static const struct { unsigned (*original)(unsigned, unsigned); uint64_t (*printed)(const uint64_t *); }",
        " KDB_CASES[] = {\n", cases, "};\n", HARNESS])


def compare(codes: dict[str, str], seeds: dict[str, int], build: Build, args: argparse.Namespace,
            work: Path) -> dict[str, tuple[str, str]]:
    verdicts: dict[str, tuple[str, str]] = {}
    objects: dict[str, Path] = {}
    flags = ["-std=gnu17", "-O1", "-fwrapv", "-fno-strict-aliasing"]
    for name, code in codes.items():
        found = mba_bench.signature(code, name)
        if found is None:
            verdicts[name] = "noanswer", "unreadable signature"
        elif found.returns == "void":
            verdicts[name] = "void", ""
        elif len(found.params) > SLOTS:
            verdicts[name] = "noanswer", "%d parameters" % len(found.params)
        else:
            typed = to_host_types(code, build.bits)
            source, built = work / (name + ".c"), work / (name + ".o")
            wrapper = mba_bench.printed_wrapper(name, mba_bench.signature(typed, name))
            source.write_text(PRELUDE + typed + "\n" + wrapper, encoding="utf-8")
            result = mba_bench.run_command([*args.host_cc, *flags, "-Werror=implicit-function-declaration", "-c",
                                            str(source), "-o", str(built)])
            if result.returncode:
                message = next((line for line in result.stderr.splitlines() if "error" in line), "compile failed")
                verdicts[name] = "nocompile", message.split("error:", 1)[-1].strip()
            else:
                objects[name] = built
    if not objects:
        return verdicts
    original, harness, executable = work / "original.c", work / "harness.c", work / "harness.exe"
    original.write_text(HELPERS + "".join(
        function_source(seeds[name], "plain", "kdbo_" + name) for name in objects), encoding="utf-8")
    harness.write_text(harness_source(list(objects), args.rows), encoding="utf-8")
    result = mba_bench.run_command([*args.host_cc, *flags, str(harness), str(original),
                                    *map(str, objects.values()), "-o", str(executable)])
    if result.returncode:
        raise RuntimeError("cannot link the comparison:\n%s" % result.stderr[-2000:])
    outcomes = mba_bench.run_harness(executable, len(objects), args.run_seconds)
    for index, name in enumerate(objects):
        outcome = outcomes[index]
        detail = outcome.message
        if outcome.kind == "differs":
            detail = "got %#x, want %#x for a=%#x, b=%#x" % outcome.numbers
        verdicts[name] = ("equal" if outcome.kind == "equal" else "differs"), detail
    return verdicts


def measure(build: Build, kuna: Path, args: argparse.Namespace, work: Path) -> list[Result]:
    folder = work / re.sub(r"[^\w-]", "_", "%s-%s-%s-%d" % (
        build.style, Path(build.compiler).name, build.level, build.bits))
    folder.mkdir(parents=True, exist_ok=True)
    seeds = {"kdb_%05d" % number: number for number in range(args.seed, args.seed + args.count)}
    library = compile_library(build, seeds, args, folder)
    settings = mba_bench.Settings(args.specs or paths.specs_dir(), "deflatten", args.rows, args.max_fn_seconds,
                                  args.timeout)
    records, seconds = mba_bench.decompile(kuna, library, list(seeds), settings, folder)
    print("%s: %.1f s" % (folder.name, seconds), file=sys.stderr, flush=True)
    codes = {name: (records.get(name) or {}).get("code") or "" for name in seeds}
    verdicts = compare({name: code for name, code in codes.items() if code}, seeds, build, args, folder)
    results = []
    for name, code in codes.items():
        removed, reason = split_report(code)
        verdict, detail = verdicts.get(name) or ("noanswer", (records.get(name) or {}).get("error") or "not printed")
        results.append(Result(build, name, removed, reason, verdict, detail, code))
    return results


def measure_or_explain(build: Build, kuna: Path, args: argparse.Namespace, work: Path) -> list[Result]:
    try:
        return measure(build, kuna, args, work)
    except (RuntimeError, OSError) as failure:
        print("%s: %s" % (build, failure), file=sys.stderr, flush=True)
        return [Result(build, "all", False, "the build could not be measured", "noanswer", str(failure))]


def table(results: list[Result], group) -> list[str]:
    columns = ("equal", "differs", "void", "nocompile", "noanswer")
    lines = ["%-44s %6s %8s  %s" % ("", "all", "removed", " ".join("%9s" % c for c in columns))]
    groups: dict[str, list[Result]] = {}
    for result in results:
        groups.setdefault(group(result), []).append(result)
    for name, members in groups.items():
        counted = Counter(result.verdict for result in members)
        lines.append("%-44s %6d %8d  %s" % (name, len(members), sum(r.removed for r in members),
                                            " ".join("%9d" % counted[c] for c in columns)))
    return lines


def format_report(results: list[Result], show: int) -> str:
    flattened = [result for result in results if result.build.style != "plain"]
    lines = table(results, lambda r: "%s -m%d" % (r.build.style, r.build.bits))
    lines += ["", *table(flattened, lambda r: "%s -%s -m%d" % (r.build.compiler, r.build.level, r.build.bits))]
    lines += ["", "why the dispatcher stayed:"]
    reasons = Counter((r.build.style, r.reason) for r in flattened if not r.removed)
    lines += ["%6d  %-26s %s" % (count, style, reason) for (style, reason), count in reasons.most_common()]
    failed = [r for r in flattened if r.removed and r.verdict not in ("equal", "void")]
    lines += ["", "deflattened but not equal: %d" % len(failed)]
    lines += ["  %s %s -%s -m%d %s: %s %s" % (r.build.style, r.build.compiler, r.build.level, r.build.bits,
                                              r.function, r.verdict, r.detail) for r in failed[:show]]
    return "\n".join(lines)


def argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="python -m scripts.deflatten_bench", description=DESCRIPTION, epilog=EXAMPLES,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--kuna", type=Path, help="kuna executable (default: release build)")
    parser.add_argument("--specs", type=Path, help="compiled SLEIGH specs (default: KUNA_SPECS or repo specs/)")
    parser.add_argument("--style", action="append", choices=["plain", *SOURCE_STYLES, *OLLVM_STYLES],
                        help="only this way of flattening (repeatable)")
    parser.add_argument("--plugin", type=Path, help="OLLVM pass plugin for clang; adds the ollvm styles")
    parser.add_argument("--cc", action="append", help="compiler of the flattened code (repeatable; default: clang, gcc)")
    parser.add_argument("--plugin-cc", default="clang", help="clang that loads the plugin (default: clang)")
    parser.add_argument("--opt", default="opt", help="opt of the same LLVM version (default: opt)")
    parser.add_argument("--level", action="append", choices=LEVELS, help="optimization level (repeatable)")
    parser.add_argument("--bits", type=int, action="append", choices=(32, 64), help="x86 or x86-64 (default: 64)")
    parser.add_argument("--host-cc", default=None, help="C compiler for this host")
    parser.add_argument("--seed", type=int, default=1, help="first random function (default: 1)")
    parser.add_argument("--count", type=int, default=10, help="functions per build (default: 10)")
    parser.add_argument("--rows", type=int, default=5000, help="inputs compared per function (default: 5000)")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="builds measured at the same time")
    parser.add_argument("--max-fn-seconds", type=int, default=20, help="kuna's budget per function (default: 20)")
    parser.add_argument("--timeout", type=float, default=600.0, help="seconds per kuna run (default: 600)")
    parser.add_argument("--run-seconds", type=float, default=20.0, help="seconds per comparison (default: 20)")
    parser.add_argument("--show", type=int, default=20, help="failed functions listed (default: 20)")
    parser.add_argument("--keep", type=Path, help="keep the generated files in this directory")
    parser.add_argument("--json", type=Path, help="write every result with its printed C to this file")
    return parser


def select_builds(args: argparse.Namespace) -> list[Build]:
    styles = args.style or ["plain", *SOURCE_STYLES, *(OLLVM_STYLES if args.plugin else ())]
    builds = []
    for style in styles:
        compilers = [args.plugin_cc] if style.startswith("ollvm-") else args.cc or ["clang", "gcc"]
        builds += [Build(style, compiler, level, bits) for compiler in compilers
                   for level in args.level or LEVELS for bits in args.bits or [64]]
    return builds


def main(argv=None) -> int:
    parser = argument_parser()
    args = parser.parse_args(argv)
    if min(args.count, args.rows, args.jobs, args.max_fn_seconds) < 1 or args.seed < 0:
        parser.error("count, rows, jobs and max-fn-seconds must be positive, seed non-negative")
    if not args.plugin and any(style.startswith("ollvm-") for style in args.style or ()):
        parser.error("an ollvm style needs --plugin")
    kuna = (args.kuna or mba_bench.default_kuna()).resolve()
    if not kuna.is_file():
        parser.error("kuna executable not found: %s" % kuna)
    args.host_cc = tuple((args.host_cc or mba_bench.default_host_cc()).split())
    with tempfile.TemporaryDirectory(prefix="deflatten_bench_") as temporary:
        work = args.keep.resolve() if args.keep else Path(temporary)
        with ThreadPoolExecutor(args.jobs) as pool:
            measured = pool.map(lambda build: measure_or_explain(build, kuna, args, work), select_builds(args))
            results = [result for batch in measured for result in batch]
    if args.json:
        args.json.write_text(json.dumps([asdict(result) for result in results], indent=1), encoding="utf-8")
    print(format_report(results, args.show))
    return 1 if any(r.removed and r.verdict == "differs" for r in results) else 0


if __name__ == "__main__":
    sys.exit(main())
