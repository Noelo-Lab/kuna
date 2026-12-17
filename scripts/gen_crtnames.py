#!/usr/bin/env python3
"""Generate the C runtime fingerprint tables from Ghidra's FunctionID databases.

    python3 scripts/gen_crtnames.py GHIDRA/Ghidra/Features/FunctionID/data

writes decompiler/crates/kuna-analysis/data/crtnames/{x86,x64}.bin and the README
beside them, which records the inputs and their digests. The input is the stock
`vs*_{x86,x64}.fidbf` set of a Ghidra release (Apache License 2.0). Each record
there names one function of a Visual Studio library by a hash of its
operand-masked code.

Only functions out of the C runtime libraries are kept, under their C spelling.
Every other record with the same hash stays as an unnamed competitor, so a hash
that also identifies a function elsewhere cannot name one. The call relations
between kept hashes are extracted as well: they are what tells two short or
identical bodies apart.

A candidate alone under its hash that names its function on its length alone keeps
neither its constants nor its relations: they cannot change its score's outcome.

Layout, little-endian, after the 4-byte magic `KCR1`. It is not compressed: inflating
it cost a load of a small image more than naming its functions.

    u32 each: bytes of names, hashes, candidates, specifics, relations
    names       one per line, sorted
    hashes      u64 each, sorted
    buckets     u8 candidates per hash, in hash order
    candidates  u16 name (0xffff unnamed), u16 code units, u8 flags,
                u16 specifics, u16 callees, u16 callers
    specifics   u32 low half of the specific hash, u8 constants it covers
    relations   u16 hash index each: a candidate's callees, then its callers
"""

import argparse
import collections
import functools
import hashlib
import multiprocessing
import pathlib
import re
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "decompiler/crates/kuna-analysis/data/crtnames"
MAGIC = b"KCR1"
UNNAMED = 0xFFFF
AUTO_PASS, AUTO_FAIL, FORCE_SPECIFIC, FORCE_RELATION = 2, 4, 8, 16
#: As `kuna_crtnames.rs` scores: the threshold in hundredths of an instruction, and
#: the length an `AUTO_PASS` record counts for at least.
THRESHOLD, AUTO_PASS_UNITS = 1460, 24
FNV_PRIME = 1099511628211
MASK = (1 << 64) - 1

#: The C runtime libraries, across the 1998-2019 toolsets: the static ones, the
#: static parts of the import libraries, and the C++ runtime's C functions.
CRT_LIBRARIES = {
    "libc", "libcd", "libcmt", "libcmtd", "libucrt", "libucrtd", "libvcruntime", "libvcruntimed",
    "msvcrt", "msvcrtd", "ucrt", "ucrtd", "vcruntime", "vcruntimed", "oldnames",
    "legacy_stdio_definitions", "runtmchk", "runtmchkd", "rtc", "eh", "tran", "conv", "delayimp",
    "libcp", "libcpd", "libcpmt", "libcpmtd", "libcpmt1", "libcpmtd0", "libcpmtd1", "msvcprt", "msvcprtd",
}
#: Entry points a program defines itself; the library's copy is a stub.
PROGRAM_NAMES = {
    "main", "wmain", "WinMain", "wWinMain", "DllMain", "_DllMain", "_matherr", "_wmatherr",
    "_setargv", "_wsetargv", "_setenvp", "_wsetenvp",
}
OPERATORS = {
    "??2@YAPAXI@Z": "operator new", "??2@YAPEAX_K@Z": "operator new",
    "??3@YAXPAX@Z": "operator delete", "??3@YAXPEAX@Z": "operator delete",
    "??_U@YAPAXI@Z": "operator new[]", "??_U@YAPEAX_K@Z": "operator new[]",
    "??_V@YAXPAX@Z": "operator delete[]", "??_V@YAXPEAX@Z": "operator delete[]",
}
#: Names of one function: the one that loses, and the one kept. `long` is `int`
#: and `__int64` is `long long` here.
ALIASES = {
    "memcpy": "memmove", "_alloca_probe": "_chkstk", "_alloca_probe2": "__chkstk2",
    "_malloc_base": "malloc", "_calloc_base": "calloc", "_realloc_base": "realloc", "_free_base": "free",
    "_msize_base": "_msize", "getc": "fgetc", "putc": "fputc", "getwc": "fgetwc", "putwc": "fputwc",
    "labs": "abs", "ldiv": "div", "ceill": "ceil", "atol": "atoi", "_atol_l": "_atoi_l", "_wtol": "_wtoi",
    "_wtol_l": "_wtoi_l", "_ltoa": "_itoa", "_ltow": "_itow", "_ltoa_s": "_itoa_s", "_ltow_s": "_itow_s",
    "atoll": "_atoi64", "_atoll_l": "_atoi64_l", "_wtoll": "_wtoi64", "_wtoll_l": "_wtoi64_l",
    "_strtoi64": "strtoll", "strtoimax": "strtoll", "_strtoui64": "strtoull", "strtoumax": "strtoull",
    "_wcstoi64": "wcstoll", "wcstoimax": "wcstoll", "_wcstoui64": "wcstoull", "wcstoumax": "wcstoull",
}

Record = collections.namedtuple("Record", "key full specific units constants flags name library")


class Database:
    """The tables of a raw `.fidbf` buffer file."""

    FIXED = {0: "B", 6: "b", 1: "h", 2: "i", 3: "Q", 8: "Q"}

    def __init__(self, path):
        self.data = pathlib.Path(path).read_bytes()
        self.size = struct.unpack_from(">i", self.data, 20)[0]
        root = struct.unpack_from(">i", self.buffer(0), 6)[0]
        master = self.walk(root, [4, 2, 2, 0, 5, 4, 2, 3, 2])
        self.tables = {row[0]: (row[2], list(row[4])) for _, row in master if row[6] == -1}

    def buffer(self, index):
        start = (index + 1) * self.size
        return self.data[start + 5:start + self.size]

    def chained(self, index):
        head = self.buffer(index)
        length = struct.unpack_from(">i", head, 1)[0]
        if head[0] == 9:
            return head[5:5 + length]
        out = bytearray()
        room, slots = len(head) - 1, (len(head) - 9) // 4
        left = -(-length // room)
        while left:
            for slot in range(min(slots, left)):
                out += self.buffer(struct.unpack_from(">i", head, 9 + 4 * slot)[0])[1:1 + room]
            left -= min(slots, left)
            if left:
                head = self.buffer(struct.unpack_from(">i", head, 5)[0])
        return bytes(out[:length])

    def fields(self, schema, data):
        at, row = 0, []
        for kind in schema:
            if kind in self.FIXED:
                code = ">" + self.FIXED[kind]
                row.append(struct.unpack_from(code, data, at)[0])
                at += struct.calcsize(code)
            else:
                length = struct.unpack_from(">i", data, at)[0]
                at += 4
                value = data[at:at + max(length, 0)]
                at += max(length, 0)
                row.append(value.decode("utf-8", "replace") if kind == 4 else value)
        return row

    def walk(self, node, schema):
        if node < 0:
            return
        data = self.buffer(node)
        kind, count = data[0], struct.unpack_from(">i", data, 1)[0]
        if kind == 0:
            for i in range(count):
                yield from self.walk(struct.unpack_from(">i", data, 13 + 12 * i)[0], schema)
        elif kind == 2:
            length = sum(struct.calcsize(self.FIXED[k]) for k in schema)
            for i in range(count):
                at = 13 + i * (8 + length)
                yield struct.unpack_from(">Q", data, at)[0], self.fields(schema, data[at + 8:at + 8 + length])
        elif kind == 1:
            end = len(data)
            for i in range(count):
                key, offset, indirect = struct.unpack_from(">QiB", data, 13 + 13 * i)
                row = data[offset:end]
                end = offset
                if indirect:
                    row = self.chained(struct.unpack(">i", row)[0])
                yield key, self.fields(schema, row)
        else:
            raise ValueError(f"node type {kind}")

    def table(self, name):
        return self.walk(*self.tables[name])

    def records(self):
        strings = {key: row[0] for key, row in self.table("Strings Table")}
        for key, row in self.table("Functions Table"):
            library = re.findall(r"([^/]+)\.lib(?=/|$)", strings[row[7]], re.IGNORECASE)
            yield Record(key, row[1], row[3], row[0], row[2], row[8], strings[row[5]],
                         library[-1].lower() if library else "")


def c_name(symbol, x86):
    """The C spelling of a linker symbol, or None when it has none to show."""
    if symbol in OPERATORS:
        return OPERATORS[symbol]
    free = re.fullmatch(r"\?(\w+)@(\?A0x[0-9a-f]+@)?@Y.*", symbol)
    if free:
        name = free.group(1)
    elif symbol.startswith("@") and (fast := re.fullmatch(r"@(\w+)@\d+", symbol)):
        name = fast.group(1)
    elif x86 and symbol.startswith("_"):
        name = re.sub(r"@\d+$", "", symbol[1:])
    elif x86:
        return None
    else:
        name = symbol
    return name if re.fullmatch(r"[A-Za-z_]\w*", name) and name not in PROGRAM_NAMES else None


def alias(name, names):
    """The spelling `name` is kept under beside `names`, which have the same code.

    `long double` is `double` here, so `fmaxl` is `fmax` (but `strtoull` is not
    `strtoul`)."""
    if re.fullmatch(r"\w*[^l]l", name) and name[:-1] in names:
        return name[:-1]
    kept = ALIASES.get(name, name)
    same = [other for other in sorted(names) if ALIASES.get(other, other) == kept]
    return kept if kept in same or not same else same[0]


class Candidate:
    def __init__(self):
        self.units = 0
        self.flags = []
        self.specifics = {}
        self.callees = set()
        self.callers = set()

    def rules(self):
        """Every restriction a version carries, and a pass only if all do."""
        union = functools.reduce(int.__or__, self.flags)
        return union & ~AUTO_PASS | functools.reduce(int.__and__, self.flags)


def records(path):
    return list(Database(path).records())


def relations(path, runtime, named):
    """The runtime hashes each record's function calls and is called from.

    A row of a relation table is only the key `record key * prime ^ hash`, so
    every pair is tried."""
    database = Database(path)
    rows = list(database.records())
    callees = {key for key, _ in database.table("Superior Table")}
    callers = {key for key, _ in database.table("Inferior Table")}
    hashes = {row.full for row in rows} & runtime
    out = {}
    for row in rows:
        if row.full in named:
            smash = row.key * FNV_PRIME & MASK
            pairs = [(h, smash ^ h) for h in hashes]
            out[row.key] = [h for h, key in pairs if key in callees], [h for h, key in pairs if key in callers]
    return rows, out


def build(paths, x86, jobs):
    with multiprocessing.Pool(jobs) as pool:
        named = collections.defaultdict(set)
        runtime = set()
        for rows in pool.imap(records, paths):
            for row in rows:
                if row.library in CRT_LIBRARIES:
                    runtime.add(row.full)
                    if name := c_name(row.name, x86):
                        named[row.full].add(name)
        related = pool.map(functools.partial(relations, runtime=runtime, named=set(named)), paths, 1)
    buckets = collections.defaultdict(lambda: collections.defaultdict(Candidate))
    for rows, related_to in related:
        for row in rows:
            if row.full not in named:
                continue
            # The same function out of another library is no competitor.
            name = c_name(row.name, x86)
            name = name and alias(name, named[row.full])
            if name not in named[row.full]:
                name = None
            entry = buckets[row.full][name]
            entry.units = max(entry.units, row.units)
            entry.flags.append(row.flags)
            entry.specifics[row.specific & 0xFFFFFFFF] = row.constants
            callees, callers = related_to[row.key]
            entry.callees.update(callees)
            entry.callers.update(callers)
    return buckets, runtime


def sure(bucket, name, entry):
    """Whether the only candidate under a hash names its function on its length alone."""
    rules = entry.rules()
    units = max(entry.units, AUTO_PASS_UNITS if rules & AUTO_PASS else 0)
    restricted = rules & (AUTO_FAIL | FORCE_SPECIFIC | FORCE_RELATION)
    return len(bucket) == 1 and name is not None and not restricted and 100 * units >= THRESHOLD


def encode(buckets, runtime):
    related = set()
    for bucket in buckets.values():
        for name, entry in bucket.items():
            if sure(bucket, name, entry):
                entry.specifics, entry.callees, entry.callers = {}, set(), set()
            related |= entry.callees | entry.callers
    hashes = sorted(set(buckets) | (related & runtime))
    if len(hashes) >= 1 << 16:
        raise ValueError(f"{len(hashes)} hashes do not fit a u16 index")
    index = {h: i for i, h in enumerate(hashes)}
    names = sorted({name for bucket in buckets.values() for name in bucket if name})
    name_index = {name: i for i, name in enumerate(names)}
    counts, candidates, specifics, relations = bytearray(), bytearray(), bytearray(), bytearray()
    total = [0, 0, 0]
    for value in hashes:
        bucket = buckets.get(value, {})
        counts.append(len(bucket))
        for name, entry in sorted(bucket.items(), key=lambda item: item[0] or ""):
            callees = sorted(index[h] for h in entry.callees)
            callers = sorted(index[h] for h in entry.callers)
            candidates += struct.pack("<HHBHHH", name_index[name] if name else UNNAMED,
                                      max(entry.units, 0), entry.rules(), len(entry.specifics),
                                      len(callees), len(callers))
            for specific, constants in sorted(entry.specifics.items()):
                specifics += struct.pack("<IB", specific, max(constants, 0))
            relations += struct.pack(f"<{len(callees) + len(callers)}H", *callees, *callers)
            total[0] += 1
            total[1] += len(entry.specifics)
            total[2] += len(callees) + len(callers)
    text = "\n".join(names).encode()
    body = struct.pack("<5I", len(text), len(hashes), *total)
    body += text + struct.pack(f"<{len(hashes)}Q", *hashes) + counts + candidates + specifics + relations
    return MAGIC + body, (len(names), len(hashes), *total)


def provenance(databases, inputs, outputs):
    """The README beside the tables: their source, licence and digests."""
    release = "a Ghidra release"
    properties = databases.resolve().parents[2] / "application.properties"
    if properties.is_file():
        version = re.search(r"^application\.version=(\S+)", properties.read_text(), re.MULTILINE)
        release = f"the Ghidra {version.group(1)} release" if version else release
    digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
    lines = [
        "# C runtime fingerprint tables", "",
        "Generated by `scripts/gen_crtnames.py`; do not edit. The tables are distilled from",
        f"the FunctionID databases of {release} (`Ghidra/Features/FunctionID/data/`),",
        "which is licensed under the Apache License, Version 2.0. They are modified: they",
        "keep the C runtime's functions under their C names and the other functions'",
        "hashes without names, in a format of kuna's own. See `NOTICE`.", "",
        "| File | SHA-256 |", "|---|---|",
    ]
    lines += [f"| input `{path.name}` | `{digest(path)}` |" for path in inputs]
    lines += [f"| output `{path.name}` | `{digest(path)}` |" for path in outputs]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("databases", type=pathlib.Path, help="Ghidra's FunctionID data directory")
    parser.add_argument("--out", type=pathlib.Path, default=OUT)
    parser.add_argument("--jobs", type=int, default=8)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    inputs, outputs = [], []
    for arch in ("x86", "x64"):
        paths = sorted(args.databases.glob(f"vs*_{arch}.fidbf"))
        if not paths:
            sys.exit(f"no vs*_{arch}.fidbf in {args.databases}")
        table, counts = encode(*build(paths, arch == "x86", args.jobs))
        (args.out / f"{arch}.bin").write_bytes(table)
        inputs += paths
        outputs.append(args.out / f"{arch}.bin")
        print(arch, len(table), "bytes; names, hashes, candidates, specifics, relations:", *counts)
    (args.out / "README.md").write_text(provenance(args.databases, inputs, outputs))


if __name__ == "__main__":
    main()
