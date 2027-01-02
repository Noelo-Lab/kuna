"""Extract the calls and simple prototypes printed by kuna's C renderer."""

import re
from typing import NamedTuple, Optional

NOT_CALLS = {"if", "while", "for", "switch", "return", "sizeof", "do", "else",
             "void", "char", "short", "int", "long", "float", "double", "unsigned", "signed", "bool", "code"}
NOT_CALL_PREFIXES = ("CONCAT", "SUB", "ZEXT", "SEXT", "SBORROW", "SCARRY", "CARRY")
NAME = r"[A-Za-z_][\w:.$@?]*(?:(?<=::)~\w+)?"
NAMED_CALL = re.compile(rf"\b({NAME})\s*\(")
LEXEME = re.compile(r'"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\'|/\*.*?\*/|//[^\n]*', re.S)
LOCAL_POINTER = re.compile(r"(?<=[;{}])\s*(?!(?:return|else|do)\b)\w+[\s*][\w\s*]*\(\s*\*+\s*\w+\s*\)(?=\s*\()")


def _blank(m: re.Match) -> str:
    """A string literal as `""`, a character literal as `0`, a comment as a space."""
    return {'"': '""', "'": "0"}.get(m.group()[0], " ")


def _argument_count(body: str, start: int) -> tuple[int, int]:
    """The arguments of the call whose `(` ends at `start`, and where it closes."""
    depth, commas, seen, i = 1, 0, False, start
    while i < len(body) and depth:
        c = body[i]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif c == "," and depth == 1:
            commas += 1
        if depth and not c.isspace():
            seen = True
        i += 1
    return (commas + 1 if seen else 0), i


def _group_start(body: str, close: int) -> int:
    """The opening parenthesis enclosing the text just before `close`, or -1."""
    depth = 1
    for i in range(close - 1, -1, -1):
        if body[i] == ")":
            depth += 1
        elif body[i] == "(":
            depth -= 1
            if depth == 0:
                return i
    return -1


class Prototype(NamedTuple):
    count: Optional[int]
    variadic: bool
    void: bool

    def accepts(self, count: int) -> bool:
        return self.count is None or (count >= self.count if self.variadic else count == self.count)

    def describe(self) -> str:
        count = "?" if self.count is None else str(self.count)
        if self.variadic:
            count = f"{count}, ..." if self.count else "..."
        return f"{'void' if self.void else 'value'}({count})"


def _parameters(params: str, void: bool) -> Optional[Prototype]:
    """Unknown parameters say nothing about the return type."""
    if not params or params == "KUNA_ANY_ARGS":
        return Prototype(None, False, void)
    if params == "void":
        return Prototype(0, False, void)
    if params == "...":
        return Prototype(0, True, void)
    variadic = params.endswith("...")
    if variadic:
        params = params[:-3].rstrip()
        if not params.endswith(","):
            return None
        params = params[:-1].rstrip()
    if not params or "..." in params or re.search(r"^,|,\s*,|,$|^void(?:\s*,|$)", params):
        return None
    count, end = _argument_count(params + ")", 0)
    if end != len(params) + 1 or _group_start("(" + params + ")", end) != 0:
        return None
    return Prototype(count, variadic, void)


def prototype(header: str) -> tuple[str, Optional[Prototype]]:
    """Keep the printed name even if the parameter list is unspecified."""
    header = LEXEME.sub(_blank, header).strip().removesuffix(";").strip()
    header = header.removeprefix("__attribute__((noinline))").lstrip()
    m = re.fullmatch(rf"([\w\s*]+?[\s*])({NAME})\s*\((.*)\)", header, re.S)
    if not m:
        return "", None
    result, name, params = (part.strip() for part in m.groups())
    void = "void" in result.split() and "*" not in result
    return name, _parameters(params, void)


class Call(NamedTuple):
    name: str
    count: int
    used: bool
    addresses: tuple[int, ...]
    exact: bool = False


_EXPR_TOKEN = re.compile(r"\w+|::|==|!=|<=|>=|\S")


def _sequence(items, context, groups):
    # Each control header ends before its (possibly unbraced) statement.
    first = depth = clause = 0
    returning = False
    for i, (word, start, _) in enumerate(items):
        if word == "?" or (word == ":" and depth):
            depth += 1 if word == "?" else -1
        elif word == "(" and i and items[i - 1][0] in ("if", "while", "switch", "for"):
            yield from _sequence(groups[start], "for" if items[i - 1][0] == "for" else "value", groups)
            first = i + 1
        elif word in ("else", "do", ":", "return"):
            returning = word == "return"
            first = i + 1
        elif word in (";", "{", "}") or (word == "," and not depth):
            used = context == "args" or (word == ";" and (returning or context == "for" and clause == 1))
            if word != ",":
                returning = False
            yield items[first:i], used
            clause += word == ";"
            first = i + 1
    yield items[first:], context in ("args", "value")


def _discarded(code: str, begin: int, arguments: set[int]) -> set[tuple[int, int]]:
    """Find expressions whose values are discarded, keeping original source spans."""
    # Collapse nested groups so commas, labels and ?: bind at their own level.
    groups, stack, parts = {}, [], []
    for m in _EXPR_TOKEN.finditer(code, begin):
        word = m.group()
        initializer = word == "{" and (
            (stack and code[stack[-1][1]] == "{")
            or (parts and parts[-1][0] == "=")
            or (parts and parts[-1][0] == "(" and
                (len(parts) == 1 or parts[-2][0] not in ("if", "while", "switch", "for"))))
        if word in ("(", "[") or initializer:
            stack.append((parts, m.start()))
            parts = []
        elif word in (")", "]", "}") and stack:
            outer, start = stack.pop()
            groups[start] = parts
            parts = outer
            parts.append(("initializer" if code[start] == "{" else code[start], start, m.end()))
        else:
            parts.append((word, m.start(), m.end()))

    discarded = set()
    pending = list(_sequence(parts, "statement", groups))
    while pending:
        expr, used = pending.pop()
        if not expr:
            continue
        if not used:
            discarded.add((expr[0][1], expr[-1][2]))
        question = None
        depth = 0
        for i, (word, start, end) in enumerate(expr):
            if word == "?":
                if not depth:
                    question = i
                depth += 1
            elif word == ":" and depth:
                depth -= 1
                if not depth:
                    # The condition is consumed. Only the selected arm supplies
                    # the value to the surrounding expression.
                    pending.extend(_sequence(expr[question+1:i], "value" if used else "statement", groups))
                    pending.append((expr[i+1:], used))
                    break
            elif not depth and word == "=":
                used = True
            elif not depth and start in groups:
                if word == "(" and code[start+1:end-1].strip() == "void" and i+1 < len(expr):
                    discarded.add((expr[i+1][1], expr[-1][2]))
                mode = "args" if start in arguments or word == "initializer" else "value"
                if word == "(" and (start, end) in discarded:
                    mode = "statement"
                pending.extend(_sequence(groups[start], mode, groups))
    return discarded


def call_addresses(tokens: list[dict]) -> dict[int, int]:
    """Token text concatenates to the original code. Index it by character offset."""
    addresses = {}
    offset = 0
    for token in tokens:
        if not isinstance(token, dict) or not isinstance(token.get("text"), str):
            raise ValueError("invalid token text")
        kind = token.get("kind")
        if token.get("address") is not None and (kind == "function" or kind == "operator" and token["text"] == "*"):
            if not isinstance(token["address"], int):
                raise ValueError("invalid call token address")
            addresses[offset] = token["address"]
        offset += len(token["text"])
    return addresses


def parse(function: dict, addresses: Optional[dict[int, int]] = None) -> tuple[Optional[str], Optional[Prototype], list[Call]]:
    """Read the printed definition and calls, skipping structdefs' type preamble."""
    original = function.get("code") or ""
    code = LEXEME.sub(lambda m: _blank(m).ljust(len(m.group())), original)
    # Mask declarators like int (*cb)(int) without moving token offsets.
    code = LOCAL_POINTER.sub(lambda m: " " * len(m.group()), code)
    begin = max(0, code.find("{"))
    if code[:begin].strip() and not code[:begin].rstrip().endswith(")"):
        header_end = re.search(r"\)\s*\{", code)
        if header_end:
            begin = header_end.end() - 1
    name, signature = prototype(code[:begin].rsplit(";", 1)[-1]) if begin else ("", None)
    if addresses is None:
        addresses = call_addresses(function.get("tokens") or [])
    calls = _sites(function, original, code, begin, addresses)
    # A PLT stub can share the export's JSON name but print a different name.
    return name or function.get("name"), None if function.get("error") else signature, calls


def _sites(function: dict, original: str, code: str, begin: int, addresses: dict[int, int]) -> list[Call]:
    locations = {row["line_number"]: tuple(row["addresses"]) for row in function.get("line_mappings") or []}
    found = []
    arguments = set()
    for m in NAMED_CALL.finditer(code, begin):
        name = m.group(1)
        if name in NOT_CALLS:
            continue
        arguments.add(m.end() - 1)
        if not name.startswith(NOT_CALL_PREFIXES):
            found.append((m.start(), name, m.end(), m.start()))
    for m in re.finditer(r"\)\s*\(", code):
        if m.start() < begin:
            continue
        start = _group_start(code, m.start())
        inside = code[start + 1:m.start()] if start >= 0 else ""
        if inside.lstrip().startswith("*") and inside.strip(" *"):
            arguments.add(m.end() - 1)
            # The renderer puts the indirect call address on the outer *.
            star = start + 1 + len(inside) - len(inside.lstrip())
            found.append((start, "(*)", m.end(), star))
    discarded = _discarded(code, begin, arguments) if found else set()
    calls = []
    line, previous = 1, 0
    for start, name, args, token in sorted(found):
        line += original.count("\n", previous, start)
        previous = start
        count, end = _argument_count(code, args)
        used = (start, end) not in discarded
        anchors = (addresses[token],) if token in addresses else locations.get(line, ())
        calls.append(Call(name, count, used, anchors, token in addresses))
    return calls
