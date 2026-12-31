from __future__ import annotations

import argparse
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from dataclasses import asdict, dataclass
from pathlib import Path

from scripts import paths

DESCRIPTION = """Measure how good and how correct the mba deobfuscation technique is.

Each case is a ground-truth expression and an obfuscated spelling of it. The
spelling is compiled with clang for x86-64 Linux at -O0 and decompiled with
--deobfuscate mba. The printed C and the ground truth are then compiled for this
host and compared on --rows inputs. A case is solved when the two agree and the
printed expression is no larger than the ground truth. Quality is the size of the
result over the size of the ground truth, compression the size of the obfuscated
expression over the size of the result; both are geometric means over the correct
answers and count operators, variables and constants (GreySynth, CCS 2026,
section 5). The exit status is 1 when any answer is wrong.

Cases that are not comparable are counted as nocompile (the printed C does not
compile), noanswer (kuna printed no usable function) or unchecked. narrowed is
an answer that agrees in the width of its return type while the ground truth
zero-extends further and the printed type would extend by sign. An invalid case
is one whose obfuscated expression differs from its ground truth."""

EXAMPLES = """examples:
  python -m scripts.mba_bench
  python -m scripts.mba_bench --kuna old/kuna --kuna new/kuna
  python -m scripts.mba_bench --dataset DIR --limit 200 --json

DIR holds the datasets folder of GreySynth's artifact, doi:10.5281/zenodo.22649859."""

STORAGE = (8, 16, 32, 64, 128)
EXTENSIONS = ("zext", "sext", "restrict")
SHIFTS = ("<<", ">>", ">>s")
DIVISIONS = ("/", "%", "/s", "%s")
VALIDATED_ROWS = 2000
COMPARISONS = ("==", "!=", "<u", "<=u", ">u", ">=u", "<s", "<=s", ">s", ">=s")
ALIASES = {"<": "<u", "<=": "<=u", ">": ">u", ">=": ">=u"}
PRECEDENCE = {
    "*": 10, "/": 10, "%": 10, "/s": 10, "%s": 10, "+": 9, "-": 9, "<<": 8, ">>": 8, ">>s": 8,
    "++": 7, **dict.fromkeys(("<", "<=", ">", ">=", *COMPARISONS[2:]), 6), "==": 5, "!=": 5,
    "&": 4, "^": 3, "|": 2,
}
TOKEN = re.compile(
    r"\s*(?:(?P<number>0x[0-9a-fA-F]+|0b[01]+|\d+)(?:<(?P<number_width>\d+)>)?"
    r"|(?P<name>[A-Za-z_]\w*)(?:<(?P<name_width>\d+)>)?"
    r"|(?P<symbol>>>s|<=u|<=s|>=u|>=s|<u|<s|>u|>s|/s|%s|<<|>>|<=|>=|\+\+|==|!=|[-+*/%&|^~?:(),<>]))"
)


class ExpressionError(ValueError):
    pass


@dataclass(frozen=True, eq=False)
class Node:
    op: str
    width: int
    args: tuple[Node, ...] = ()
    value: int = 0
    name: str = ""
    spare_bits: int = 0


def tokenize(text: str):
    position, end = 0, len(text.rstrip())
    while position < end:
        match = TOKEN.match(text, position)
        if not match:
            raise ExpressionError("cannot read %r" % text[position:position + 30])
        position = match.end()
        yield match


def constant(token: re.Match, default_width: int | None) -> Node:
    text = token["number"]
    value = int(text, 0)
    width = int(token["number_width"]) if token["number_width"] else default_width
    spare = 0
    if width is None:
        if not text.startswith(("0x", "0b")):
            raise ExpressionError("a decimal constant has no width: %s" % text)
        width = (len(text) - 2) * (4 if text.startswith("0x") else 1)
        if text.startswith("0x"):
            spare = min(3, width - max(1, value.bit_length()))
    if value >> width:
        raise ExpressionError("%s does not fit %d bits" % (text, width))
    return Node("const", width, value=value, spare_bits=spare)


def narrowed(node: Node, width: int) -> Node | None:
    excess = node.width - width
    if excess <= 0:
        return node if excess == 0 else None
    if node.op == "const":
        return Node("const", width, value=node.value) if excess <= node.spare_bits else None
    if node.op in ("concat", "zext"):
        for index in reversed(range(len(node.args))):
            part = narrowed(node.args[index], node.args[index].width - excess)
            if part:
                return Node(node.op, width, (*node.args[:index], part, *node.args[index + 1:]))
        return None
    if node.op in ("~", "neg", "&", "|", "^", "+", "-", "*"):
        parts = [narrowed(part, width) for part in node.args]
        return Node(node.op, width, tuple(parts)) if all(parts) else None
    return None


def binary(op: str, left: Node, right: Node) -> Node:
    op = ALIASES.get(op, op)
    if op == "++":
        return Node("concat", left.width + right.width, (left, right))
    if op not in SHIFTS and left.width != right.width:
        common = min(left.width, right.width)
        fitted = narrowed(left, common), narrowed(right, common)
        if not all(fitted):
            raise ExpressionError("%s joins %d and %d bits" % (op, left.width, right.width))
        left, right = fitted
    return Node(op, 1 if op in COMPARISONS else left.width, (left, right))


def unary(op: str, numbers: tuple[int, ...], operand: Node) -> Node:
    if op in ("zext", "sext"):
        return Node(op, operand.width + numbers[0], (operand,))
    if op == "restrict":
        low, high = numbers
        if not 0 <= low <= high < operand.width:
            raise ExpressionError("bits %d to %d of a %d-bit value" % (low, high, operand.width))
        return Node(op, high - low + 1, (operand,), value=low)
    return Node(op, operand.width, (operand,))


def parse(text: str, default_width: int | None = None) -> Node:
    operands: list[Node] = []
    operators: list[tuple] = []
    tokens = tokenize(text)
    expect_operand = True

    def reduce_top() -> None:
        entry = operators.pop()
        if entry[0] == "binary":
            right, left = operands.pop(), operands.pop()
            operands.append(binary(entry[1], left, right))
        elif entry[0] == "?:":
            otherwise, then, condition = operands.pop(), operands.pop(), operands.pop()
            if then.width != otherwise.width:
                raise ExpressionError("the branches of ?: differ in width")
            operands.append(Node("?:", then.width, (condition, then, otherwise)))
        else:
            raise ExpressionError("unbalanced expression")

    def complete(operand: Node) -> None:
        while operators and operators[-1][0] == "prefix":
            _, op, numbers = operators.pop()
            operand = unary(op, numbers, operand)
        operands.append(operand)

    def arguments() -> tuple[int, ...]:
        numbers = []
        for token in tokens:
            if token["number"]:
                numbers.append(int(token["number"], 0))
            elif token["symbol"] == ")":
                return tuple(numbers)
        raise ExpressionError("unterminated argument list")

    for token in tokens:
        symbol = token["symbol"]
        if expect_operand:
            if token["number"]:
                complete(constant(token, default_width))
                expect_operand = False
            elif token["name"] in ("uext", "sext", "restrict"):
                op = "zext" if token["name"] == "uext" else token["name"]
                operators.append(("prefix", op, arguments()))
            elif token["name"]:
                width = int(token["name_width"]) if token["name_width"] else default_width
                if width is None:
                    raise ExpressionError("variable %s has no width" % token["name"])
                complete(Node("var", width, name=token["name"]))
                expect_operand = False
            elif symbol == "(":
                operators.append(("(",))
            elif symbol in ("~", "-"):
                operators.append(("prefix", "~" if symbol == "~" else "neg", ()))
            else:
                raise ExpressionError("operand expected at %r" % symbol)
            continue
        if symbol == ")":
            while operators and operators[-1][0] != "(":
                reduce_top()
            if not operators:
                raise ExpressionError("unbalanced parentheses")
            operators.pop()
            complete(operands.pop())
            continue
        if symbol in PRECEDENCE:
            while operators and operators[-1][0] == "binary" and PRECEDENCE[operators[-1][1]] >= PRECEDENCE[symbol]:
                reduce_top()
            operators.append(("binary", symbol))
        elif symbol == "?":
            while operators and operators[-1][0] == "binary":
                reduce_top()
            operators.append(("?",))
        elif symbol == ":":
            while operators and operators[-1][0] in ("binary", "?:"):
                reduce_top()
            if not operators or operators[-1][0] != "?":
                raise ExpressionError("':' without '?'")
            operators[-1] = ("?:",)
        else:
            raise ExpressionError("operator expected at %r" % token[0].strip())
        expect_operand = True
    if expect_operand:
        raise ExpressionError("incomplete expression")
    while operators:
        reduce_top()
    return operands[0]


def resize(node: Node, width: int) -> Node:
    if node.width < width:
        return Node("zext", width, (node,))
    if node.width > width:
        return Node("restrict", width, (node,))
    return node


def postorder(root: Node):
    stack = [(root, False)]
    while stack:
        node, ready = stack.pop()
        if ready:
            yield node
        else:
            stack.append((node, True))
            stack.extend((child, False) for child in reversed(node.args))


def fold(root: Node, combine):
    results = []
    for node in postorder(root):
        start = len(results) - len(node.args)
        arguments = results[start:]
        del results[start:]
        results.append(combine(node, arguments))
    return results[0]


def size(root: Node) -> int:
    return sum(node.op not in EXTENSIONS for node in postorder(root))


def variables(*roots: Node) -> dict[str, int]:
    found: dict[str, int] = {}
    for root in roots:
        for node in postorder(root):
            if node.op == "var" and found.setdefault(node.name, node.width) != node.width:
                raise ExpressionError("%s has two widths" % node.name)
    return dict(sorted(found.items(), key=lambda item: [
        int(part) if part.isdigit() else part for part in re.split(r"(\d+)", item[0])
    ]))


def storage(width: int) -> int:
    for bits in STORAGE:
        if width <= bits:
            return bits
    raise ExpressionError("%d bits is wider than any C type" % width)


def literal(value: int, bits: int) -> str:
    if bits <= 32:
        return "0x%xU" % value
    if bits == 64:
        return "0x%xULL" % value
    return "(((u128)0x%xULL << 64) | 0x%xULL)" % (value >> 64, value & (1 << 64) - 1)


def fit(text: str, width: int) -> str:
    bits = storage(width)
    if width != bits:
        return "(u%d)((%s) & %s)" % (bits, text, literal((1 << width) - 1, bits))
    return "(u%d)(%s)" % (bits, text) if bits < 32 else "(%s)" % text


def signed(text: str, width: int) -> str:
    bits = storage(width)
    if width == bits:
        return "(s%d)(%s)" % (bits, text)
    return "((s%d)((u%d)(%s) << %d) >> %d)" % (bits, bits, text, bits - width, bits - width)


def is_zero_extended_quadword(node: Node) -> bool:
    if node.op == "const":
        return not node.value >> 64
    return node.op == "zext" and node.args[0].width <= 64


def c_operation(node: Node, args: list[str], checked: bool) -> str:
    op, width = node.op, node.width
    bits = storage(width)
    if op == "var":
        return node.name
    if op == "const":
        return literal(node.value, bits)
    first = args[0]
    source = node.args[0].width
    if op in ("~", "neg"):
        return fit("%s%s" % ("~" if op == "~" else "-", first), width)
    if op == "zext":
        return "(u%d)(%s)" % (bits, first)
    if op == "sext":
        return fit("(u%d)(%s)" % (bits, signed(first, source)), width)
    if op == "restrict":
        return fit("(u%d)((%s) >> %d)" % (bits, first, node.value), width)
    if op == "?:":
        return "(%s ? %s : %s)" % tuple(args)
    second = args[1]
    if op == "concat":
        return "(u%d)(((u%d)(%s) << %d) | (u%d)(%s))" % (bits, bits, first, node.args[1].width, bits, second)
    if op in COMPARISONS:
        if op.endswith("s"):
            first, second = signed(first, source), signed(second, source)
        return "(u8)(%s %s %s)" % (first, op.rstrip("us"), second)
    if op in SHIFTS:
        amount = node.args[1]
        too_far = amount.op == "const" and amount.value >= width
        if amount.op != "const":
            second = "(%s) & %d" % (second, max(bits, 32) - 1)
        if op == ">>s":
            count = literal(width - 1, 32) if too_far else second
            return fit("(u%d)(%s >> (%s))" % (bits, signed(first, width), count), width)
        if too_far:
            return literal(0, bits)
        return fit("%s << (%s)" % (first, second), width) if op == "<<" else "(%s >> (%s))" % (first, second)
    if op in DIVISIONS:
        is_signed = op.endswith("s")
        if is_signed:
            first, second = signed(first, width), signed(second, width)
        elif bits > 64 and all(map(is_zero_extended_quadword, node.args)):
            first, second = "(u64)(%s)" % first, "(u64)(%s)" % second
        if checked:
            helper = "kmb_%s%s" % ("s" if is_signed else "u", "div" if op[0] == "/" else "rem")
            text = "%s(%s, %s%s)" % (helper, first, second, ", %d" % width if is_signed else "")
        else:
            text = "%s %s %s" % (first, op[0], second)
        return fit("(u%d)(%s)" % (bits, text), width)
    if op in ("+", "-", "*"):
        return fit("%s %s %s" % (first, op, second), width)
    return "(%s %s %s)" % (first, op, second)


def to_c(root: Node, checked: bool = False) -> str:
    return fold(root, lambda node, args: c_operation(node, args, checked))


def c_body(root: Node, checked: bool = False) -> str:
    if root.op == "?:":
        condition, then, otherwise = (to_c(part, checked) for part in root.args)
        return "  if (%s)\n    return %s;\n  return %s;\n" % (condition, then, otherwise)
    return "  return %s;\n" % to_c(root, checked)


@dataclass(frozen=True, eq=False)
class Case:
    data_set: str
    label: str
    params: tuple[tuple[str, int], ...]
    truth: Node
    obfuscated: Node


@dataclass(frozen=True)
class Skipped:
    data_set: str
    label: str
    reason: str


def make_case(data_set: str, label: str, truth: Node, obfuscated: Node, width: int) -> Case:
    truth, obfuscated = (resize(narrowed(node, width) or node, width) for node in (truth, obfuscated))
    params = variables(truth, obfuscated)
    if max([width, *params.values()]) > 64:
        raise ExpressionError("wider than 64 bits")
    return Case(data_set, label, tuple(params.items()), truth, obfuscated)


def signature_line(case: Case, symbol: str) -> str:
    params = ", ".join("u%d %s" % (storage(width), name) for name, width in case.params)
    return "u%d %s(%s)" % (storage(case.truth.width), symbol, params or "void")


def obfuscated_function(case: Case, symbol: str) -> str:
    return "%s\n{\n%s}\n" % (signature_line(case, symbol), c_body(case.obfuscated))


def truth_text(case: Case) -> str:
    return "%s\n{\n%s}\n" % (signature_line(case, "truth"), c_body(case.truth))


SUITE_WIDTHS = (8, 16, 32, 64)
SUITE = (
    ("linear-add", "x + y", "(x ^ y) + 2 * (x & y)"),
    ("linear-sub", "x - y", "(x ^ y) - 2 * (~x & y)"),
    ("linear-xor", "x ^ y", "(x | y) - (x & y)"),
    ("linear-or", "x | y", "(x & ~y) + y"),
    ("linear-carry-save", "x + y + z", "(x ^ y ^ z) + 2 * ((x & y) | (x & z) | (y & z))"),
    ("poly-mul", "x * y", "(x & y) * (x | y) + (x & ~y) * (~x & y)"),
    ("poly-square", "x * x", "((x & {mask}) + (x & ~{mask})) * ((x | {mask}) - ({mask} & ~x))"),
    ("layered-mul", "(x + y) * z", "((x ^ y) + 2 * (x & y)) * z"),
    ("layered-add", "x + y + z", "(((x ^ y) + 2 * (x & y)) ^ z) + 2 * (((x ^ y) + 2 * (x & y)) & z)"),
    ("layered-xor", "x ^ y", "((x & ~y) + y) - ((~x | y) - ~x)"),
    ("mask-split", "x", "(x & {mask}) | (x & ~{mask})"),
    ("mask-xor", "x ^ {key}", "(x | {key}) - (x & {key})"),
    ("mask-add", "x + {key}", "(x ^ {key}) + 2 * (x & {key})"),
    ("mask-and", "x & {mask}", "(x | ~{mask}) - ~{mask}"),
    ("mask-top-bit", "x", "((x ^ ({key} | {top})) + {top}) ^ {key}"),
    ("shift-leaf", "(x >> 3) + y", "((x >> 3) ^ y) + 2 * ((x >> 3) & y)"),
    ("shift-through", "(x ^ y) >> {half}", "((x >> {half}) | (y >> {half})) - ((x & y) >> {half})"),
    ("shift-left", "(x + y) << 1", "((x ^ y) << 1) + ((x & y) << 2)"),
    ("shift-undone", "x", "(x ^ (x >> {half})) ^ ((x ^ (x >> {half})) >> {half})"),
    ("rotate-key", "(x << 3) | (x >> {back})",
     "(((x ^ y) << 3) | ((x ^ y) >> {back})) ^ ((y << 3) | (y >> {back}))"),
    ("rotate-split", "((x ^ y) << 3) | ((x ^ y) >> {back})",
     "(((x << 3) | (x >> {back})) | ((y << 3) | (y >> {back}))) - (((x & y) << 3) | ((x & y) >> {back}))"),
    ("four-xor", "(a & b) ^ (c | d)", "((a & b) | (c | d)) - ((a & b) & (c | d))"),
    ("four-sum", "a + b + c + d",
     "(((a ^ b) + 2 * (a & b)) ^ ((c | d) + (c & d))) + 2 * (((a | b) + (a & b)) & ((c ^ d) + 2 * (c & d)))"),
    ("five-add", "(a ^ b ^ c ^ d) + e", "((a ^ b ^ c ^ d) | e) + ((a ^ b ^ c ^ d) & e)"),
    ("zero-linear", "0", "(x & y) + (x | y) - x - y"),
    ("zero-poly", "0", "(x * x + x) * {top}"),
    ("zero-square", "0", "((x | y) + (x & y)) * ((x ^ y) + 2 * (x & y)) - x * x - 2 * x * y - y * y"),
    ("zero-added", "x", "x + {top} * (x * x + x)"),
    ("opaque-poly", "x * y + x", "((x * x + x) & 1) == 0 ? x * y + x : x * x + y"),
    ("opaque-linear", "x + 1", "(x | y) + (x & y) - x - y == 0 ? x + 1 : y * 7"),
    ("opaque-square", "y", "((x * x) & 2) == 0 ? y : x"),
    ("compare-eq", "x == y", "((x | y) - (x & y)) == 0"),
    ("compare-lt", "x < y", "(((~x & y) | ((~x | y) & (x - y))) >> {last}) != 0"),
    ("low-bit-over-shift", "((x + (x << 3)) ^ (x << 3)) | 1",
     "(((x + (x << 3)) ^ ~(x << 3)) & 1) ^ ~((x + (x << 3)) ^ ~(x << 3))"),
)
LOW_BIT = "uext(31) (restrict(0,0) x<8>)"
RESPELLED_LOW_BIT = "(((((%s) << 1) + 1) | 1) - 0) ^ ~0" % LOW_BIT
NEGATED_DOUBLE = "1 ^ ~(1 + ~(1 - (x << 1)))"
FIXED_SUITE = (
    ("low-bit-of-a-byte", 32, 32, "~(((%s) << 1) | 1)" % LOW_BIT,
     "(((%s) | 1) - (uext(31) (restrict(0,0) (%s)))) - 1" % (RESPELLED_LOW_BIT, RESPELLED_LOW_BIT)),
    ("shift-under-low-bit", 8, 32, "2 - (x << 1)",
     "((%s) | 1) + (uext(24) ((restrict(0,7) (%s)) & 1<8>))" % (NEGATED_DOUBLE, NEGATED_DOUBLE)),
    ("logical-shift-of-signed-terms", 64, 64,
     "((x0 * (((x2 << 3) & -x1) << 1) + x0) & (x0 + 1)) >> 6",
     "((x0 * ((((x2 << 3) - ((x2 << 3) | (0 - x1))) + (0 - x1)) << 1) + x0) & (x0 + 1)) >> 6"),
)


def suite_constants(width: int) -> dict[str, str]:
    ones = (1 << width) - 1
    return {
        "top": hex(1 << width - 1),
        "key": hex(0x5A5A5A5A5A5A5A5B & ones),
        "mask": hex(0x0F0F0F0F0F0F0F0F & ones),
        "half": str(width // 2),
        "back": str(width - 3),
        "last": str(width - 1),
    }


def suite_cases() -> list[Case]:
    spellings = [
        (name, width, width, truth.format(**suite_constants(width)), obfuscated.format(**suite_constants(width)))
        for name, truth, obfuscated in SUITE
        for width in SUITE_WIDTHS
    ]
    return [
        make_case("builtin", "%s-%d" % (name, width), parse(truth, default), parse(obfuscated, default), width)
        for name, width, default, truth, obfuscated in [*spellings, *FIXED_SUITE]
    ]


DATASETS = {
    "synthetic_mba": (("poly", "poly/targets.json"), ("non_poly", "non_poly/targets.json"),
                      ("qsynth", "qsynth/targets.json")),
    "mba_loki": (("loki", "loki/targets.json"), ("floki", "floki/targets.json")),
    "c_mba_omvll": (("omvll", "c_mba.json"),),
    "c_mba_mba_obfuscator": (("mba_obfuscator", "c_mba.json"),),
    "c_mba_tigress": (("tigress_lvl_5", "c_mba.json"),),
    "c_beyond_mba_omvll": (("omvll", "c_beyond_mba.json"),),
    "c_beyond_mba_tigress": (("tigress_lvl_5", "c_beyond_mba.json"),),
}
MAX_FILE_BYTES = 4_000_000


def load_case(path: Path, data_set: str, label: str, max_chars: int) -> Case | Skipped:
    if not path.is_file():
        return Skipped(data_set, label, "no expression file")
    if path.stat().st_size > MAX_FILE_BYTES:
        return Skipped(data_set, label, "too large")
    record = json.loads(path.read_text(encoding="utf-8"))
    if re.search(r"\bUnknown\b", record["obf_expr"]):
        return Skipped(data_set, label, "no obfuscated expression")
    if len(record["obf_expr"]) > max_chars:
        return Skipped(data_set, label, "too large")
    try:
        return make_case(data_set, label, parse(record["gt_expr"]), parse(record["obf_expr"]), record["bitwidth"])
    except ExpressionError as error:
        return Skipped(data_set, label, str(error))


def dataset_cases(root: Path, data_set: str, limit: int, seed: int, max_chars: int) -> list[Case | Skipped]:
    if (root / "datasets").is_dir():
        root = root / "datasets"
    candidates = []
    for folder, index in DATASETS[data_set]:
        names = json.loads((root / index).read_text(encoding="utf-8"))
        candidates.extend((folder, name) for name in sorted(names))
    chooser = random.Random("%d:%s" % (seed, data_set))
    chosen = chooser.sample(candidates, min(limit, len(candidates))) if limit else candidates
    return [
        load_case(root / folder / "mba_info" / (name + ".json"), data_set, "%s/%s" % (folder, name), max_chars)
        for folder, name in chosen
    ]


TYPE_NAME = re.compile(
    r"(?:unsigned|signed|int|long|char|short|bool|void|float\d*|double|u?int\d+|uint|ulong|ushort|uchar"
    r"|byte|word|dword|qword|undefined\d*|xunknown\d*|__int128|struct)$"
)
C_TOKEN = re.compile(
    r"//[^\n]*|/\*.*?\*/|(?P<token>'(?:\\x[0-9a-fA-F]+|\\.|[^'\\])+'|[A-Za-z_]\w*|0[xX][0-9a-fA-F]+[uUlL]*|\d+[uUlL]*"
    r"|<<=|>>=|->|\+\+|--|<<|>>|<=|>=|==|!=|&&|\|\||[-+*/%&|^]=|[-+*/%&|^~!<>=?:;,.(){}\[\]])",
    re.S,
)
OPERATORS = frozenset("+ - * / % & | ^ ~ ! << >> <= >= < > == != && || ? ++ --".split())
ASSIGNMENTS = frozenset("= += -= *= /= %= &= |= ^= <<= >>=".split())
CONTROL = frozenset(("if", "for", "while", "do", "switch", "goto", "case", "else", "break", "continue"))


def without_casts(tokens: list[str]) -> list[str]:
    kept: list[str] = []
    index = 0
    while index < len(tokens):
        if tokens[index] == "(":
            end = index + 1
            while end < len(tokens) and TYPE_NAME.match(tokens[end]):
                end += 1
            if end > index + 1:
                while end < len(tokens) and tokens[end] == "*":
                    end += 1
                if end < len(tokens) and tokens[end] == ")":
                    index = end + 1
                    continue
        kept.append(tokens[index])
        index += 1
    return kept


def count_nodes(tokens: list[str], sizes: dict[str, int]) -> int:
    total = 0
    previous = None
    for index, token in enumerate(tokens):
        following = tokens[index + 1] if index + 1 < len(tokens) else ""
        if token in OPERATORS:
            sign = token == "-" and following[:1].isdigit() and (
                previous is None or previous in OPERATORS or previous in ASSIGNMENTS or previous in "(,:"
            )
            total += not sign
        elif token[0].isdigit() or token[0] == "'":
            total += 1
        elif token[0].isalpha() or token[0] == "_":
            total += sizes.get(token, 1)
        previous = token
    return total


def split_statements(tokens: list[str]) -> list[list[str]]:
    statements: list[list[str]] = [[]]
    for token in tokens:
        if token in (";", "{", "}"):
            statements.append([])
        else:
            statements[-1].append(token)
    return [statement for statement in statements if statement]


def straight_line_size(statements: list[list[str]]) -> int | None:
    sizes: dict[str, int] = {}
    for statement in statements:
        if statement[0] == "return":
            return count_nodes(statement[1:], sizes)
        at = next((i for i, token in enumerate(statement) if token in ASSIGNMENTS), None)
        if at is None:
            if TYPE_NAME.match(statement[0]):
                continue
            return None
        target = statement[at - 1]
        if at != 1 and not TYPE_NAME.match(statement[0]):
            return None
        value = count_nodes(statement[at + 1:], sizes)
        if statement[at] != "=":
            value += sizes.get(target, 1) + 1
        sizes[target] = value
    return None


def printed_size(code: str) -> int:
    tokens = [match["token"] for match in C_TOKEN.finditer(code) if match["token"]]
    body = without_casts(tokens[tokens.index("{") + 1:])
    statements = split_statements(body)
    if not CONTROL.intersection(body):
        value = straight_line_size(statements)
        if value is not None:
            return value
    total = 0
    for statement in statements:
        if TYPE_NAME.match(statement[0]) and not ASSIGNMENTS.intersection(statement):
            continue
        counted = [token for token in statement if token not in ("return", "else") and not TYPE_NAME.match(token)]
        total += count_nodes(counted, {}) + sum(token in ASSIGNMENTS for token in counted)
    return total


@dataclass(frozen=True)
class Signature:
    returns: str
    params: tuple[str, ...]


def signature(code: str, symbol: str) -> Signature | None:
    match = re.search(r"^(?!//)([^\n(]*?)\b%s\s*\(" % re.escape(symbol), code, re.M)
    if not match:
        return None
    depth, start, params = 1, match.end(), []
    for index in range(match.end(), len(code)):
        character = code[index]
        depth += (character == "(") - (character == ")")
        if depth == 0 or character == "," and depth == 1:
            params.append(code[start:index].strip())
            start = index + 1
        if depth == 0:
            break
    types = []
    for param in params:
        if param in ("", "void"):
            continue
        named = re.match(r"(.*?)\b[A-Za-z_]\w*$", param, re.S)
        if not named or not named[1].strip():
            return None
        types.append(named[1].strip())
    return Signature(match[1].strip(), tuple(types))


def to_host_types(code: str) -> str:
    code = re.sub(r"\blong\s+long\b", "long", code)
    code = re.sub(r"\blong\b", "long long", code)
    return re.sub(r"\b(0[xX][0-9a-fA-F]+|\d+)([uU]?)[lL]{1,2}\b", r"\1\2LL", code)


C_TYPES = """typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32;
typedef unsigned long long u64; typedef unsigned __int128 u128; typedef signed char s8;
typedef short s16; typedef int s32; typedef long long s64; typedef __int128 s128;
"""
HOST_PRELUDE = """#include <stdbool.h>
#include <stdint.h>
""" + C_TYPES + """typedef u8 undefined; typedef u8 undefined1; typedef u16 undefined2; typedef u32 undefined4;
typedef u64 undefined8; typedef u8 xunknown1; typedef u16 xunknown2; typedef u32 xunknown4;
typedef u64 xunknown8; typedef u8 uint1; typedef u16 uint2; typedef u32 uint4; typedef u64 uint8;
typedef s8 int1; typedef s16 int2; typedef s32 int4; typedef s64 int8; typedef u8 byte;
typedef u16 word; typedef u32 dword; typedef u64 qword; typedef u8 uchar; typedef u16 ushort;
typedef u32 uint; typedef u64 ulong;
"""
REFERENCE_HELPERS = """extern int kmb_undefined;
static u128 kmb_udiv(u128 a, u128 b) { if (!b) { kmb_undefined = 1; return 0; } return a / b; }
static u128 kmb_urem(u128 a, u128 b) { if (!b) { kmb_undefined = 1; return 0; } return a % b; }
static int kmb_traps(s128 a, s128 b, int w) { return !b || (b == -1 && a == -((s128)1 << (w - 1))); }
static s128 kmb_sdiv(s128 a, s128 b, int w) { if (kmb_traps(a, b, w)) { kmb_undefined = 1; return 0; } return a / b; }
static s128 kmb_srem(s128 a, s128 b, int w) { if (kmb_traps(a, b, w)) { kmb_undefined = 1; return 0; } return a % b; }
"""
HARNESS = r"""
int kmb_undefined;
static uint64_t kmb_state;

static uint64_t next_random(void) {
  uint64_t z = kmb_state += 0x9e3779b97f4a7c15ULL;
  z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
  z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
  return z ^ (z >> 31);
}

static uint64_t mask_of(int width) { return width >= 64 ? ~0ULL : (1ULL << width) - 1; }

static uint64_t special(uint64_t index, int width) {
  uint64_t top = 1ULL << (width - 1);
  uint64_t values[12] = {0, 1, ~0ULL, top, top - 1, top + 1, 2, 3, ~1ULL, 4, 7, 0x55555555aaaaaaabULL};
  return values[index % 12] & mask_of(width);
}

static uint64_t drawn(int width) {
  uint64_t bits = next_random();
  switch (next_random() % 8) {
  case 0: return special(bits, width);
  case 1: return bits % 256 & mask_of(width);
  case 2: return (1ULL << bits % width) & mask_of(width);
  case 3: return ~(bits % 256) & mask_of(width);
  default: return bits & mask_of(width);
  }
}

static void fill(uint64_t *values, const struct kmb_case *item, long row) {
  long corners = 1;
  for (int i = 0; i < item->count && i < 3; ++i) corners *= 12;
  long digits = row;
  for (int i = 0; i < item->count; ++i) {
    int width = item->widths[i];
    if (row < corners) {
      values[i] = special(i < 3 ? (uint64_t)digits % 12 : next_random(), width);
      digits /= 12;
    } else if (row < corners + 12) {
      values[i] = special((uint64_t)(row - corners), width);
    } else if (i > 0 && next_random() % 8 == 0) {
      values[i] = values[next_random() % i] & mask_of(width);
    } else {
      values[i] = drawn(width);
    }
  }
}

static void report(int index, const char *status, const struct kmb_case *item,
                   const uint64_t *values, uint64_t got, uint64_t want) {
  printf("%d %s %" PRIu64 " %" PRIu64, index, status, got, want);
  for (int i = 0; i < item->count; ++i) printf(" %" PRIu64, values[i]);
  printf("\n");
}

static void check(int index) {
  const struct kmb_case *item = &KMB_CASES[index];
  uint64_t values[KMB_SLOTS], passed[KMB_SLOTS];
  uint64_t kept = item->printed ? item->mask & mask_of(item->bits()) : item->mask;
  int narrowed = 0;
  long checked = 0;
  kmb_state = 0x6b756e61;
  for (long row = 0; checked < KMB_ROWS && row < 32L * KMB_ROWS; ++row) {
    fill(values, item, row);
    for (int i = 0; i < KMB_SLOTS; ++i) {
      uint64_t noise = next_random();
      if (i >= item->count) passed[i] = noise;
      else passed[i] = item->widths[i] >= 64 ? values[i] : values[i] | (noise << item->widths[i]);
    }
    kmb_undefined = 0;
    uint64_t want = item->truth(passed) & item->mask;
    if (kmb_undefined) continue;
    if (checked < item->validated) {
      uint64_t got = item->obfuscated(passed) & item->mask;
      if (kmb_undefined) continue;
      if (got != want) { report(index, "invalid", item, values, got, want); return; }
    }
    ++checked;
    if (item->printed) {
      uint64_t got = item->printed(passed) & item->mask;
      if (got != want) {
        if (want > kept || ((got ^ want) & kept)) {
          uint64_t original = item->obfuscated(passed) & item->mask;
          report(index, original == want ? "differs" : "invalid", item, values, original == want ? got : original, want);
          return;
        }
        narrowed = 1;
      }
    }
  }
  printf("%d %s %ld\n", index, narrowed ? "narrowed" : "equal", checked);
}

int main(int argc, char **argv) {
  int total = (int)(sizeof KMB_CASES / sizeof KMB_CASES[0]);
  for (int index = argc > 1 ? atoi(argv[1]) : 0; index < total; ++index) {
    check(index);
    fflush(stdout);
  }
  return 0;
}
"""


@dataclass(frozen=True)
class Toolchain:
    clang: str
    host_cc: tuple[str, ...]
    host_flags: tuple[str, ...]


@dataclass(frozen=True)
class Settings:
    specs: Path
    deobfuscate: str
    rows: int
    max_fn_seconds: int
    timeout: float
    options: tuple[tuple[str, str], ...] = ()
    max_fn_memory: int = 4096
    keep: bool = False


@dataclass(frozen=True)
class Outcome:
    kind: str
    numbers: tuple[int, ...] = ()
    message: str = ""


def run_command(command: list[str], timeout: float | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(command, capture_output=True, text=True, errors="replace", timeout=timeout)


def host_toolchain_flags(host_cc: tuple[str, ...], work: Path) -> tuple[str, ...]:
    probe = work / "probe.c"
    probe.write_text("int main(void) { return 0; }\n", encoding="utf-8")
    flags = ["-O0", "-w", "-fwrapv", "-fno-strict-aliasing"]
    def accepted(flag: str) -> bool:
        return run_command([*host_cc, flag, "-c", str(probe), "-o", str(work / "probe.o")]).returncode == 0

    flags.extend(filter(accepted, ("-fno-sanitize=undefined", "-ftrivial-auto-var-init=zero",
                                   "-fbracket-depth=1000000", "-ferror-limit=0")))
    flags.extend(next(([flag] for flag in ("-march=x86-64", "-mcpu=x86_64") if accepted(flag)), []))
    return tuple(flags)


def printed_wrapper(symbol: str, found: Signature) -> str:
    arguments = []
    for index, kind in enumerate(found.params):
        cast = "(%s)(uintptr_t)" % kind if "*" in kind else "(%s)" % kind
        arguments.append("%spassed[%d]" % (cast, index))
    returned = "(uint64_t)(uintptr_t)" if "*" in found.returns else "(uint64_t)"
    zeros = ", ".join("(%s)0" % kind for kind in found.params)
    return (
        "uint64_t kmbp_%s(const uint64_t *passed) { return %s%s(%s); }\n" % (
            symbol, returned, symbol, ", ".join(arguments))
        + "int kmbw_%s(void) { return 8 * (int)sizeof %s(%s); }\n" % (symbol, symbol, zeros)
    )


def printed_unit(symbol: str, code: str) -> str:
    code = to_host_types(code)
    return code + "\n" + printed_wrapper(symbol, signature(code, symbol))


def reference_unit(symbol: str, case: Case) -> str:
    declarations = "".join(
        "  u%d %s = %s;\n" % (storage(width), name, fit("passed[%d]" % index, width))
        for index, (name, width) in enumerate(case.params)
    )
    return "".join(
        "uint64_t %s_%s(const uint64_t *passed)\n{\n%s%s}\n" % (prefix, symbol, declarations, c_body(root, True))
        for prefix, root in (("kmbt", case.truth), ("kmbo", case.obfuscated))
    )


def harness_source(cases: dict[str, Case], printed: dict[str, str], rows: int) -> str:
    slots = max([1, *(len(case.params) for case in cases.values()),
                 *(len(signature(printed[symbol], symbol).params) for symbol in printed)])
    declarations, table = [], []
    for symbol, case in cases.items():
        names = ["kmbt_" + symbol, "kmbo_" + symbol] + (["kmbp_" + symbol] if symbol in printed else [])
        declarations.extend("uint64_t %s(const uint64_t *);\n" % name for name in names)
        if symbol in printed:
            declarations.append("int kmbw_%s(void);\n" % symbol)
        widths = ", ".join(str(width) for _, width in case.params) or "0"
        divides = any(node.op in DIVISIONS for node in postorder(case.obfuscated))
        table.append("  {%s, %s, %s, %s, %d, {%s}, %s, %dL},\n" % (
            names[0], names[1], names[2] if symbol in printed else "0",
            "kmbw_" + symbol if symbol in printed else "0", len(case.params), widths,
            literal((1 << case.truth.width) - 1, 64), rows if divides else VALIDATED_ROWS))
    return "".join([
        "#include <inttypes.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n",
        "#define KMB_ROWS %dL\n#define KMB_SLOTS %d\n" % (rows, slots),
        "typedef uint64_t (*kmb_fn)(const uint64_t *);\n",
        "struct kmb_case { kmb_fn truth, obfuscated, printed; int (*bits)(void); int count;"
        " unsigned char widths[KMB_SLOTS]; uint64_t mask; long validated; };\n",
        *declarations,
        "static const struct kmb_case KMB_CASES[] = {\n", *table, "};\n",
        HARNESS,
    ])


def compile_printed(codes: dict[str, str], toolchain: Toolchain, work: Path) -> tuple[dict[str, str], Path]:
    codes = dict(codes)
    refused: dict[str, str] = {}
    source, built = work / "printed.c", work / "printed.o"
    flags = [flag for flag in toolchain.host_flags if flag != "-w"]
    flags += ["-Werror=implicit-function-declaration", "-Wno-int-conversion",
              "-Wno-incompatible-pointer-types", "-Wno-return-mismatch"]
    while True:
        text, ranges = HOST_PRELUDE, {}
        for symbol, code in codes.items():
            first = text.count("\n") + 1
            text += printed_unit(symbol, code)
            ranges[symbol] = (first, text.count("\n"))
        source.write_text(text, encoding="utf-8")
        result = run_command([*toolchain.host_cc, *flags, "-c", str(source), "-o", str(built)])
        if result.returncode == 0:
            return refused, built
        lines = {int(line) for line in re.findall(r"printed\.c:(\d+):\d+: (?:fatal )?error", result.stderr)}
        suspects = [symbol for symbol, (first, last) in ranges.items() if any(first <= n <= last for n in lines)]
        removed = 0
        for symbol in suspects:
            alone = work / "alone.c"
            alone.write_text(HOST_PRELUDE + printed_unit(symbol, codes[symbol]), encoding="utf-8")
            single = run_command([*toolchain.host_cc, *flags, "-c", str(alone),
                                  "-o", str(work / "alone.o")])
            if single.returncode != 0:
                message = next((line for line in single.stderr.splitlines() if "error" in line), "compile failed")
                refused[symbol] = message.split("error:", 1)[-1].strip()
                del codes[symbol]
                removed += 1
        if not removed:
            raise RuntimeError("cannot compile the printed C:\n%s" % result.stderr[-2000:])


def run_harness(executable: Path, total: int, timeout: float) -> dict[int, Outcome]:
    outcomes: dict[int, Outcome] = {}
    start = 0
    while start < total:
        process = subprocess.Popen([str(executable), str(start)], stdout=subprocess.PIPE,
                                   stderr=subprocess.DEVNULL, text=True)
        try:
            output, _ = process.communicate(timeout=timeout)
            failure = Outcome("trap", message="traps with status %s" % process.returncode)
        except subprocess.TimeoutExpired:
            process.kill()
            output, _ = process.communicate()
            failure = Outcome("timeout", message="the comparison timed out")
        for line in output.splitlines():
            parts = line.split()
            if len(parts) >= 3 and parts[0].isdigit():
                outcomes[int(parts[0])] = Outcome(parts[1], tuple(int(part) for part in parts[2:]))
                start = int(parts[0]) + 1
        if start < total:
            outcomes[start] = failure
            start += 1
    return outcomes


def compare(cases: dict[str, Case], codes: dict[str, str], toolchain: Toolchain, rows: int,
            work: Path) -> dict[str, Outcome]:
    refused, printed_object = compile_printed(codes, toolchain, work)
    compiled = {symbol: to_host_types(code) for symbol, code in codes.items() if symbol not in refused}
    reference = work / "reference.c"
    reference.write_text(
        HOST_PRELUDE + REFERENCE_HELPERS + "".join(reference_unit(s, c) for s, c in cases.items()),
        encoding="utf-8")
    main_source = work / "harness.c"
    main_source.write_text(harness_source(cases, compiled, rows), encoding="utf-8")
    executable = work / ("harness.exe" if os.name == "nt" else "harness")
    deep_stack = ["-Wl,--stack,268435456"] if os.name == "nt" else []
    result = run_command([*toolchain.host_cc, *toolchain.host_flags, *deep_stack, str(main_source), str(reference),
                          str(printed_object), "-o", str(executable)])
    if result.returncode != 0:
        raise RuntimeError("cannot compile the comparison:\n%s" % result.stderr[-2000:])
    by_index = run_harness(executable, len(cases), 120.0 + len(cases))
    outcomes = {symbol: by_index[index] for index, symbol in enumerate(cases)}
    for symbol, message in refused.items():
        if outcomes[symbol].kind != "invalid":
            outcomes[symbol] = Outcome("nocompile", message=message)
    return outcomes


def build_library(cases: dict[str, Case], toolchain: Toolchain, work: Path) -> tuple[Path | None, dict[str, str]]:
    source, library = work / "obfuscated.c", work / "obfuscated.so"
    source.write_text(C_TYPES + "".join(obfuscated_function(c, s) for s, c in cases.items()), encoding="utf-8")
    result = run_command([
        toolchain.clang, "-target", "x86_64-unknown-linux-gnu", "-O0", "-fno-stack-protector",
        "-fcf-protection=none", "-ffreestanding", "-fPIC", "-nostdlib", "-shared", "-fuse-ld=lld", "-w",
        "-fbracket-depth=1000000", "-o", str(library), str(source),
    ])
    if result.returncode == 0:
        return library, {}
    if len(cases) == 1:
        message = next((line for line in result.stderr.splitlines() if "error" in line), "clang failed")
        return None, {symbol: message[-200:] for symbol in cases}
    failed: dict[str, str] = {}
    items = list(cases.items())
    for half in (items[:len(items) // 2], items[len(items) // 2:]):
        failed.update(build_library(dict(half), toolchain, work)[1])
    rest = {symbol: case for symbol, case in cases.items() if symbol not in failed}
    if len(rest) == len(cases):
        raise RuntimeError("clang failed:\n%s" % result.stderr[-2000:])
    return (build_library(rest, toolchain, work)[0] if rest else None), failed


def decompile(kuna: Path, library: Path, symbols: list[str], settings: Settings,
              work: Path) -> tuple[dict[str, dict], float]:
    selection = work / "functions.txt"
    selection.write_text("\n".join(symbols) + "\n", encoding="utf-8")
    command = [
        str(kuna), "decompile-all", str(library), "--json",
        "--omit", "aliases,ranges,line_mappings,variables,types", "--functions", "@" + str(selection),
        "--deobfuscate", settings.deobfuscate, "--mode", "aggressive", "--option", "ctypes", "on",
        "--max-fn-seconds", str(settings.max_fn_seconds), "--max-fn-memory", str(settings.max_fn_memory),
        "--sleighpath", str(settings.specs),
    ]
    for name, value in settings.options:
        command += ["--option", name, value]
    start = time.perf_counter()
    try:
        result = run_command(command, settings.timeout)
        report = json.loads(result.stdout) if result.returncode == 0 else None
        failure = "" if report else "kuna exited %d: %s" % (result.returncode, result.stderr.strip()[-200:])
    except subprocess.TimeoutExpired:
        report, failure = None, "kuna timed out"
    except json.JSONDecodeError:
        report, failure = None, "kuna printed no JSON"
    elapsed = time.perf_counter() - start
    if report:
        return {record["name"]: record for record in report["functions"]}, elapsed
    if len(symbols) == 1:
        return {symbols[0]: {"error": failure}}, elapsed
    records: dict[str, dict] = {}
    for half in (symbols[:len(symbols) // 2], symbols[len(symbols) // 2:]):
        found, spent = decompile(kuna, library, half, settings, work)
        records.update(found)
        elapsed += spent
    return records, elapsed


@dataclass(frozen=True)
class Verdict:
    status: str
    size: int = 0
    reason: str = ""
    output: str = ""
    inputs: str = ""


STACK_ARGUMENT = re.compile(r"// stack \+ 0x")
TRUNCATED = re.compile(r"\bhalt_baddata\s*\(")


def screen(symbol: str, record: dict | None) -> Verdict | None:
    if not record or record.get("error") or not record.get("code"):
        return Verdict("noanswer", reason=(record or {}).get("error") or "kuna printed no function")
    code = record["code"]
    if TRUNCATED.search(code):
        return Verdict("noanswer", reason="kuna gave up before the end of the function", output=code)
    found = signature(code, symbol)
    if found is None:
        return Verdict("noanswer", reason="unreadable signature", output=code)
    if found.returns == "void":
        return Verdict("wrong", printed_size(code), "returns no value", code)
    if STACK_ARGUMENT.search(code):
        return Verdict("noanswer", reason="a stack argument is printed as a local", output=code)
    return None


def judge(case: Case, record: dict | None, early: Verdict | None, outcome: Outcome, rows: int) -> Verdict:
    code = (record or {}).get("code") or ""
    if outcome.kind == "invalid":
        return Verdict("invalid", reason="the obfuscated expression differs from the ground truth",
                       inputs=describe_inputs(case, outcome.numbers))
    if early:
        return early
    if outcome.kind == "nocompile":
        return Verdict("nocompile", reason=outcome.message, output=code)
    if outcome.kind == "timeout":
        return Verdict("unchecked", reason=outcome.message, output=code)
    if outcome.kind == "trap":
        return Verdict("wrong", printed_size(code), outcome.message, code)
    if outcome.kind == "differs":
        return Verdict("wrong", printed_size(code), "differs", code, describe_inputs(case, outcome.numbers))
    if outcome.numbers[0] < rows:
        return Verdict("unchecked", reason="only %d inputs are defined" % outcome.numbers[0], output=code)
    printed = printed_size(code)
    if outcome.kind == "narrowed":
        return Verdict("narrowed", printed, "the return type sign-extends a zero-extended value", code)
    return Verdict("solved" if printed <= size(case.truth) else "longer", printed, output=code)


def describe_inputs(case: Case, numbers: tuple[int, ...]) -> str:
    got, want, *values = numbers
    inputs = ", ".join("%s=%#x" % (name, value) for (name, _), value in zip(case.params, values))
    return "%s: got %#x, want %#x" % (inputs, got, want)


def chunked(cases: dict[str, Case], most: int = 100, characters: int = 300_000):
    chunk: dict[str, Case] = {}
    used, data_set = 0, None
    for symbol, case in cases.items():
        length = len(obfuscated_function(case, symbol))
        if chunk and (case.data_set != data_set or len(chunk) >= most or used + length > characters):
            yield chunk
            chunk, used = {}, 0
        chunk[symbol] = case
        used += length
        data_set = case.data_set
    if chunk:
        yield chunk


def evaluate(builds: list[Path], cases: dict[str, Case], toolchain: Toolchain, settings: Settings,
             work: Path) -> list[dict[str, tuple[Verdict, float]]]:
    results: list[dict[str, tuple[Verdict, float]]] = [{} for _ in builds]
    done = 0
    for number, chunk in enumerate(chunked(cases)):
        folder = work / ("batch%03d" % number)
        folder.mkdir(exist_ok=True)
        library, unbuilt = build_library(chunk, toolchain, folder)
        built = {symbol: case for symbol, case in chunk.items() if symbol not in unbuilt}
        for build, kuna in enumerate(builds):
            results[build].update(
                (symbol, (Verdict("skipped", reason=message), 0.0)) for symbol, message in unbuilt.items())
            if not built:
                continue
            place = folder / chr(ord("A") + build)
            place.mkdir(exist_ok=True)
            records, elapsed = decompile(kuna, library, list(built), settings, place)
            early = {symbol: screen(symbol, records.get(symbol)) for symbol in built}
            codes = {symbol: records[symbol]["code"] for symbol, verdict in early.items() if verdict is None}
            outcomes = compare(built, codes, toolchain, settings.rows, place)
            share = elapsed * 1000.0 / len(built)
            for symbol, case in built.items():
                verdict = judge(case, records.get(symbol), early[symbol], outcomes[symbol], settings.rows)
                results[build][symbol] = (verdict, share)
        if not settings.keep:
            shutil.rmtree(folder, ignore_errors=True)
        done += len(chunk)
        print("%d/%d cases" % (done, len(cases)), file=sys.stderr, flush=True)
    return results


STATUSES = ("solved", "longer", "wrong", "narrowed", "nocompile", "noanswer", "unchecked", "invalid", "skipped")


def geometric_mean(ratios: list[float]) -> float | None:
    return math.exp(sum(map(math.log, ratios)) / len(ratios)) if ratios else None


def summarize(rows: list[tuple[Case | Skipped, Verdict, float]]) -> dict:
    summary: dict = {"cases": len(rows), **dict.fromkeys(STATUSES, 0)}
    quality, compression, times = [], [], []
    for case, verdict, milliseconds in rows:
        summary[verdict.status] += 1
        if verdict.status in ("solved", "longer"):
            quality.append(max(verdict.size, 1) / size(case.truth))
            compression.append(size(case.obfuscated) / max(verdict.size, 1))
        if milliseconds:
            times.append(milliseconds)
    summary["quality"] = geometric_mean(quality)
    summary["compression"] = geometric_mean(compression)
    summary["ms_per_function"] = sum(times) / len(times) if times else None
    return summary


def build_report(builds: list[Path], entries: list[tuple[str, Case | Skipped]],
                 results: list[dict[str, tuple[Verdict, float]]]) -> dict:
    report: dict = {"builds": [], "wrong": []}
    for number, (kuna, verdicts) in enumerate(zip(builds, results)):
        name = chr(ord("A") + number)
        rows = []
        for symbol, case in entries:
            if isinstance(case, Skipped):
                rows.append((symbol, case, Verdict("skipped", reason=case.reason), 0.0))
            else:
                rows.append((symbol, case, *verdicts[symbol]))
        sets = dict.fromkeys(case.data_set for _, case, _, _ in rows)
        report["builds"].append({
            "name": name,
            "kuna": str(kuna),
            "sets": {
                data_set: summarize([row[1:] for row in rows if row[1].data_set == data_set]) for data_set in sets
            },
            "total": summarize([row[1:] for row in rows]),
            "cases": [
                {
                    "set": case.data_set,
                    "label": case.label,
                    "status": verdict.status,
                    "reason": verdict.reason,
                    "inputs": verdict.inputs,
                    "size_truth": None if isinstance(case, Skipped) else size(case.truth),
                    "size_obfuscated": None if isinstance(case, Skipped) else size(case.obfuscated),
                    "size_result": verdict.size or None,
                    "output": verdict.output,
                }
                for _, case, verdict, _ in rows
            ],
        })
        report["wrong"].extend(
            {
                "build": name,
                "set": case.data_set,
                "label": case.label,
                **asdict(verdict),
                "truth": truth_text(case),
                "source": obfuscated_function(case, symbol),
            }
            for symbol, case, verdict, _ in rows if verdict.status == "wrong"
        )
    return report


UNSCORED_SHOWN = 40


def excerpt(text: str, most: int = 3000) -> str:
    return text if len(text) <= most else text[:most] + " [%d more characters, see --json]" % (len(text) - most)


def format_report(report: dict) -> str:
    columns = ("cases", *STATUSES)
    header = "%-22s %-5s %s %8s %8s %8s" % (
        "set", "build", " ".join("%9s" % column for column in columns), "quality", "compress", "ms/fn")
    lines = ["%s = %s" % (build["name"], build["kuna"]) for build in report["builds"]] + [header]

    def number(value: float | None, pattern: str = "%.2f") -> str:
        return "-" if value is None else pattern % value

    for data_set in [*report["builds"][0]["sets"], "total"]:
        for build in report["builds"]:
            summary = build["total"] if data_set == "total" else build["sets"][data_set]
            lines.append("%-22s %-5s %s %8s %8s %8s" % (
                data_set, build["name"], " ".join("%9d" % summary[column] for column in columns),
                number(summary["quality"]), number(summary["compression"]),
                number(summary["ms_per_function"], "%.1f")))
    first = report["builds"][0]
    for build in report["builds"][1:]:
        changed = [
            "  %s/%s: %s %s -> %s %s" % (
                before["set"], before["label"], before["status"], before["size_result"] or "-",
                after["status"], after["size_result"] or "-")
            for before, after in zip(first["cases"], build["cases"])
            if (before["status"], before["size_result"]) != (after["status"], after["size_result"])
        ]
        lines.append("\n%d cases differ between A and %s" % (len(changed), build["name"]))
        lines.extend(changed)
    skipped = Counter(case["reason"] for case in first["cases"] if case["status"] == "skipped")
    if skipped:
        lines.append("\nskipped: %s" % ", ".join("%d %s" % (count, reason) for reason, count in skipped.most_common()))
    unscored = [
        "  [%s] %s/%s %s: %s %s" % (
            build["name"], case["set"], case["label"], case["status"], case["reason"], case["inputs"])
        for build in report["builds"]
        for case in build["cases"]
        if case["status"] in ("narrowed", "invalid", "nocompile", "noanswer", "unchecked")
    ]
    if unscored:
        lines.append("\n%d not scored:" % len(unscored))
        lines.extend(unscored[:UNSCORED_SHOWN])
        if len(unscored) > UNSCORED_SHOWN:
            lines.append("  and %d more, see --json" % (len(unscored) - UNSCORED_SHOWN))
    for wrong in report["wrong"]:
        lines.append("\nWRONG [%s] %s/%s: %s %s" % (
            wrong["build"], wrong["set"], wrong["label"], wrong["reason"], wrong["inputs"]))
        lines.extend(("ground truth:", excerpt(wrong["truth"]), "source:", excerpt(wrong["source"]),
                      "printed:", excerpt(wrong["output"])))
    return "\n".join(lines)


def default_kuna() -> Path:
    exe = "kuna.exe" if os.name == "nt" else "kuna"
    return paths.repo_root() / "decompiler" / "target" / "release" / exe


def default_clang() -> str:
    installed = Path("C:/Program Files/LLVM/bin/clang.exe")
    return shutil.which("clang") or (str(installed) if installed.is_file() else "clang")


def default_host_cc() -> str:
    names = ("zig", "cc", "clang", "gcc") if os.name == "nt" else ("cc", "clang", "gcc", "zig")
    for name in names:
        if shutil.which(name):
            return "zig cc" if name == "zig" else name
    return "cc"


def argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="python -m scripts.mba_bench", description=DESCRIPTION, epilog=EXAMPLES,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--kuna", type=Path, action="append",
                        help="kuna executable (repeatable to compare builds; default: release build)")
    parser.add_argument("--specs", type=Path, help="compiled SLEIGH specs (default: KUNA_SPECS or repo specs/)")
    parser.add_argument("--deobfuscate", default="mba", help="technique list passed to kuna (default: mba)")
    parser.add_argument("--option", nargs=2, action="append", default=[], metavar=("NAME", "VALUE"),
                        help="extra kuna option (repeatable)")
    parser.add_argument("--clang", default=None, help="clang that builds the obfuscated functions")
    parser.add_argument("--host-cc", default=None, help="C compiler for this host (default: cc, or zig cc on Windows)")
    parser.add_argument("--dataset", type=Path, help="GreySynth data; adds its sets to the built-in suite")
    parser.add_argument("--set", action="append", choices=["builtin", *DATASETS], help="run only this set (repeatable)")
    parser.add_argument("--case", action="append", help="run only cases whose label contains this (repeatable)")
    parser.add_argument("--limit", type=int, default=100, help="sample per GreySynth set, 0 for all (default: 100)")
    parser.add_argument("--seed", type=int, default=1, help="seed of that sample (default: 1)")
    parser.add_argument("--max-chars", type=int, default=1_000_000,
                        help="skip longer obfuscated expressions (default: 1000000)")
    parser.add_argument("--rows", type=int, default=12_000, help="inputs compared per case (default: 12000)")
    parser.add_argument("--max-fn-seconds", type=int, default=60, help="kuna's budget per function (default: 60)")
    parser.add_argument("--max-fn-memory", type=int, default=4096,
                        help="kuna's memory limit per function in MiB, 0 for none (default: 4096)")
    parser.add_argument("--timeout", type=float, default=900.0, help="seconds per kuna run (default: 900)")
    parser.add_argument("--keep", type=Path, help="keep the generated files in this directory")
    parser.add_argument("--json", action="store_true", help="print the raw JSON report")
    return parser


def select_entries(args: argparse.Namespace) -> list[tuple[str, Case | Skipped]]:
    names = args.set or ["builtin", *(DATASETS if args.dataset else ())]
    selected: list[Case | Skipped] = []
    for name in names:
        if name == "builtin":
            selected.extend(suite_cases())
        else:
            selected.extend(dataset_cases(args.dataset, name, args.limit, args.seed, args.max_chars))
    if args.case:
        selected = [case for case in selected if any(part in case.label for part in args.case)]
    return [("kmb_%05d" % index, case) for index, case in enumerate(selected)]


def main(argv=None) -> int:
    parser = argument_parser()
    args = parser.parse_args(argv)
    if args.rows < 1 or args.timeout <= 0 or min(args.limit, args.max_fn_seconds, args.max_fn_memory) < 0:
        parser.error("rows and timeout must be positive, limit and the per-function budgets non-negative")
    if not args.dataset and any(name != "builtin" for name in args.set or ()):
        parser.error("a GreySynth set needs --dataset")
    if args.dataset and not args.dataset.is_dir():
        parser.error("no such directory: %s" % args.dataset)
    builds = args.kuna or [default_kuna()]
    for kuna in builds:
        if not kuna.is_file() and shutil.which(str(kuna)) is None:
            parser.error("kuna executable not found: %s" % kuna)
    entries = select_entries(args)
    cases = {symbol: case for symbol, case in entries if isinstance(case, Case)}
    if not entries:
        parser.error("no case selected")
    with tempfile.TemporaryDirectory(prefix="mba_bench_") as temporary:
        work = args.keep.resolve() if args.keep else Path(temporary)
        work.mkdir(parents=True, exist_ok=True)
        host_cc = tuple((args.host_cc or default_host_cc()).split())
        toolchain = Toolchain(args.clang or default_clang(), host_cc, host_toolchain_flags(host_cc, work))
        settings = Settings(args.specs or paths.specs_dir(), args.deobfuscate, args.rows, args.max_fn_seconds,
                            args.timeout, tuple(map(tuple, args.option)), args.max_fn_memory, bool(args.keep))
        results = evaluate([kuna.resolve() if kuna.is_file() else kuna for kuna in builds], cases, toolchain,
                           settings, work)
    report = build_report(builds, entries, results)
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(format_report(report))
    return 1 if report["wrong"] else 0


if __name__ == "__main__":
    sys.exit(main())
