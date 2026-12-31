"""Locate printed Java and Kotlin calls in decompile-all method records."""

import re
from bisect import bisect_right
from itertools import groupby
from typing import NamedTuple

_NAME = re.compile(r"(?:this|super)@[\w$]+|[^\W\d][\w$]*|\$[\w$]+|`[^`\n]+`")
_TOKEN = re.compile(r'\s+|//[^\n]*|/\*|"""|' + _NAME.pattern + r'|<<|<=|->|::|==|\?:|\?\.|.')
_CONTROL = {"if", "while", "for", "catch", "try", "return", "throw", "do", "else", "finally"}
_JAVA = _CONTROL | {"switch", "synchronized", "assert", "new", "instanceof"}
_KOTLIN = _CONTROL | {"fun", "when", "object", "class", "in", "is", "as"}


def _tokens(code, kotlin):
    """Keep offsets. Represent a string as a group containing only its interpolations."""
    i = depth = 0
    quote = ""
    templates = []
    while i < len(code):
        if quote:
            if code.startswith(quote, i):
                yield "]", i
                i += len(quote)
                quote = ""
            elif code[i] == "\\" and not (kotlin and quote == '"""'):
                i += 2
            elif kotlin and quote != "'" and code.startswith("${", i):
                templates.append((quote, depth))
                quote = ""
                yield "{", i
                depth += 1
                i += 2
            else:
                i += 1
            continue

        match = _TOKEN.match(code, i)
        word, pos, i = match[0], i, match.end()
        if word.isspace() or word.startswith("//"):
            continue
        if word == "/*":
            level = 1
            while i < len(code) and level:
                if code.startswith("*/", i):
                    level -= 1
                    i += 2
                elif kotlin and code.startswith("/*", i):
                    level += 1
                    i += 2
                else:
                    i += 1
            continue
        if word in ('"', "'", '"""'):
            quote = word
            yield "[", pos
            continue
        if word == "{":
            depth += 1
        elif word == "}":
            depth -= 1
            if templates and depth == templates[-1][1]:
                quote, depth = templates.pop()
        yield word, pos


def _groups(tokens):
    """Pair delimiters. Kuna prints a space before '<' in comparisons, but not in types."""
    stack, pairs = [], {}
    closes = {")": "(", "]": "[", "}": "{", ">": "<"}
    for i, (word, pos) in enumerate(tokens):
        if word in ("(", "[", "{"):
            stack.append(i)
        elif word == "<" and i:
            previous, offset = tokens[i - 1]
            if offset + len(previous) == pos:
                stack.append(i)
        elif word in closes and stack and tokens[stack[-1]][0] == closes[word]:
            start = stack.pop()
            pairs[start], pairs[i] = i, start
    return pairs


def _arity(words, pairs, start, end):
    count, i, seen = 0, start + 1, False
    while i < end:
        if words[i] == ",":
            count += int(seen)
            seen = False
        else:
            seen = True
        i = pairs[i] + 1 if pairs.get(i, i) > i else i + 1
    return count + int(seen)


def _java_declaration(words, pairs, start, end):
    """Distinguish return types from expressions such as 'assert value.equals(key)'."""
    prev = words[start - 1]
    if prev == "new":
        return False
    if words[end + 1] in ("{", "throws") or prev == "]":
        return True
    if prev == ">" and start - 1 in pairs:
        # An explicit type argument list can follow a receiver, e.g. obj.<T>f().
        return words[pairs[start - 1] - 1] != "."
    return _NAME.fullmatch(prev) and prev not in ("return", "throw", "else", "assert", "yield", "do", "when")


def _lambda(words, i):
    """An optional label can precede a trailing lambda."""
    if _NAME.fullmatch(words[i]) and words[i + 1] == "@" and words[i + 2] == "{":
        return i + 2
    return i


def _object_bodies(words, pairs):
    """Find the brace after all supertypes, skipping constructor arguments."""
    for i, word in enumerate(words):
        if word == "object" and words[i + 1] == ":":
            j = i + 2
            while j < len(words) and words[j] not in ("{", "}", ";"):
                j = pairs[j] + 1 if pairs.get(j, j) > j else j + 1
            if j < len(words) and words[j] == "{":
                yield j


def _calls(code, kotlin):
    tokens = list(_tokens(code, kotlin))
    words = [word for word, _ in tokens] + ["", "", ""]
    pairs = _groups(tokens)
    excluded = _KOTLIN if kotlin else _JAVA
    bodies = set(_object_bodies(words, pairs)) if kotlin else set()
    header = next((w for w in words if w in ("val", "var", "fun", "constructor", "{")), "")
    prop = kotlin and header in ("val", "var")
    accessor = None
    declaration = return_type = False
    skip = 0
    for i, (word, pos) in enumerate(tokens):
        if i < skip:
            continue
        if kotlin and word == "fun":
            declaration = True
        if return_type:
            if word not in ("{", "=", "}", "fun"):
                continue
            return_type = False

        opening = i + 1
        if words[opening] == "<" and opening in pairs:
            opening = pairs[opening] + 1
        if kotlin:
            opening = _lambda(words, opening)
        if opening not in pairs or words[opening] not in ("(", "{") or opening in bodies:
            continue
        end = pairs[opening]
        following = words[end + 1]
        trailing = _lambda(words, end + 1) if kotlin else end + 1
        has_lambda = kotlin and words[trailing] == "{" and trailing not in bodies
        if kotlin and word == ")" and words[opening] == "(":
            # A cast or call result can be invoked. A new statement cannot.
            if (i in pairs and words[pairs[i] - 1] not in excluded and
                    "\n" not in code[pos:tokens[opening][1]]):
                yield pos, "(*)", _arity(words, pairs, opening, end) + has_lambda, accessor
            continue
        if not _NAME.fullmatch(word) or word in excluded:
            continue
        start = i
        while start >= 2 and words[start - 1] in (".", "?.") and _NAME.fullmatch(words[start - 2]):
            start -= 2
        prev = words[start - 1]
        if prev == "@" or (prev == ":" and start >= 3 and words[start - 3] == "@"):
            # The whole annotation, including nested annotation values, is metadata.
            skip = end + 1
            continue
        if prev in ("class", "interface", "record"):
            continue
        name = "".join(words[start:i + 1])
        if words[opening] == "{":
            if kotlin and word != "init" and prev not in (":", "object", "is", "as") and not declaration:
                yield pos, name, 1, accessor
            continue
        if kotlin:
            if declaration:
                declaration = False
                return_type = following == ":"
                continue
            if word == "constructor" and prev in ("", "public", "private", "internal", "protected"):
                continue
            if word == "suspend" and following == "->":
                continue
            if (prop and word in ("get", "set") and words[i - 1] not in (".", "?.", "=", "return")
                    and following in ("{", "=")):
                accessor = word
                continue
        elif _java_declaration(words, pairs, start, end):
            if prev in ("case", "instanceof"):
                skip = end + 1
            continue
        count = _arity(words, pairs, opening, end)
        if has_lambda and prev != ":":
            count += 1
        yield pos, name, count, accessor


Method = tuple[str, str, str]


class Record(NamedTuple):
    method: Method
    path: str
    line: int
    kotlin: bool
    code: str
    error: str


def record(row) -> Record:
    method = (row.get("class"), row.get("method"), row.get("descriptor"))
    if "address_hex" not in row or not all(isinstance(part, str) and part for part in method):
        raise ValueError("missing function address or JVM method identity")
    path = row.get("path") or ""
    return Record(method, path, row.get("line") or 0, row.get("language") == "kotlin",
                  row.get("code") or "", row.get("error") or "")


def index(records: list[Record]) -> dict[Method, dict]:
    """A method may appear in multiple places, or share its text with another method."""
    result = {}
    records.sort(key=lambda r: (r.path, r.line, r.method))
    for path, unit in groupby(records, key=lambda r: r.path):
        spans = {}
        for row in unit:
            item = result.setdefault(row.method, {"code": [], "calls": [], "error": ""})
            item["code"].append(row.code)
            if row.error:
                item["error"] = row.error
            # A getter and setter can share a property declaration.
            span = (row.line, row.code) if path and row.line else row.method
            spans.setdefault(span, []).append(row)

        # Process the shortest body first so nested calls belong to the inner method.
        seen = set()
        for owners in sorted(spans.values(), key=lambda group: len(group[0].code)):
            row = owners[0]
            # The renderer removes each snippet's common indentation.
            starts = [m.end() for m in re.finditer(r"^[ \t]*", row.code, re.M)]
            for pos, name, count, accessor in _calls(row.code, row.kotlin):
                n = bisect_right(starts, pos) - 1
                site = row.line + n, pos - starts[n]
                if path and row.line:
                    if site in seen:
                        continue
                    seen.add(site)
                owner = row
                if accessor and len(owners) > 1:
                    owner = next((r for r in owners if r.method[2].endswith(")V") == (accessor == "set")), row)
                result[owner.method]["calls"].append((site, name, count))

    for item in result.values():
        item["calls"] = [(name, count) for _, name, count in sorted(item["calls"])]
    return result
