#!/usr/bin/env python3
"""Check every row of the `libctypes glibc` layouts against the installed headers.

Reads `GLIBC_LAYOUTS` out of `kuna_libctypes/glibc.rs` and the widths out of
`NAMED_AGGREGATES`, generates a C program that prints `offsetof` and `sizeof` for
every row and `sizeof`/`_Alignof` for every laid-out aggregate, builds it with the
host `cc` and compares. Exit status 1 on any mismatch. Run on an x86-64 glibc host:

    python3 docs/features/libctypes/crosscheck.py
"""
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
RS = ROOT / "decompiler/crates/kuna-analysis/src/analyzers/protos/kuna_libctypes/glibc.rs"
WIDTHS = ROOT / "decompiler/crates/kuna-analysis/src/analyzers/protos/kuna_libctypes.rs"
HEADERS = ("stdio.h stddef.h sys/stat.h sys/time.h time.h pwd.h grp.h getopt.h dirent.h netdb.h poll.h "
           "sys/select.h sys/utsname.h sys/resource.h sys/statvfs.h utime.h sys/uio.h sys/socket.h signal.h")
TYPEDEFS = {"FILE", "sigset_t", "fd_set"}
SCALAR = {"Int": 4, "UInt": 4, "Short": 2, "UShort": 2, "Long": 8, "ULong": 8, "SChar": 1, "UChar": 1,
          "CharPtr": 8, "CharPtrPtr": 8, "IntPtr": 8, "VoidPtr": 8, "SelfPtr": 8}
NESTED = {"timeval": 16, "timespec": 16, "sigset_t": 128}


def width(ty):
    m = re.match(r"FTy::Arr\(&FTy::(\w+),\s*(\d+)\)", ty)
    if m:
        return SCALAR[m.group(1)] * int(m.group(2))
    m = re.match(r'FTy::Named\("(\w+)"\)', ty)
    if m:
        return NESTED[m.group(1)]
    if ty.startswith("FTy::NamedPtr"):
        return 8
    return SCALAR[ty.replace("FTy::", "")]


def main():
    src = RS.read_text()
    tables = {}
    for m in re.finditer(r"const (\w+): &\[GlibcField\] =\s*(&\[.*?\]);", src, re.S):
        tables[m.group(1)] = re.findall(r'f\((0x[0-9a-fA-F]+),\s*"(\w+)",\s*(FTy::[^)]*\)?\)?)\)', m.group(2))
    layouts = re.search(r"GLIBC_LAYOUTS: &\[\(&str, &\[GlibcField\]\)\] = &\[(.*?)\];", src, re.S).group(1)
    rows, lines = [], ["#define _GNU_SOURCE", "#define _LARGEFILE64_SOURCE"]
    lines += [f"#include <{h}>" for h in HEADERS.split()] + ["int main(void){"]
    for name, table in re.findall(r'\("(\w+)",\s*(\w+)\)', layouts):
        ctype = name if name in TYPEDEFS else f"struct {name}"
        lines.append(f'printf("{name} %zu %zu\\n", sizeof({ctype}), _Alignof({ctype}));')
        for off, member, ty in tables[table]:
            lines.append(f'printf("%zu %zu\\n", offsetof({ctype},{member}), sizeof((({ctype}*)0)->{member}));')
            rows.append((name, member, int(off, 16), width(ty)))
    lines.append("return 0;}")
    with tempfile.TemporaryDirectory() as tmp:
        c, exe = Path(tmp, "measure.c"), Path(tmp, "measure")
        c.write_text("\n".join(lines) + "\n")
        subprocess.run(["cc", "-o", str(exe), str(c)], check=True)
        out = subprocess.run([str(exe)], capture_output=True, text=True, check=True).stdout.split("\n")
    measured = [tuple(map(int, l.split())) for l in out if l and not l[0].isalpha()]
    sizes = [l for l in out if l and l[0].isalpha()]
    declared = {m.group(1): (int(m.group(2)), int(m.group(3))) for m in re.finditer(
        r'NamedAggregate \{ name: "(\w+)", dwarf_alias: [^,]+, size: (\d+), align: (\d+) \}', WIDTHS.read_text())}
    bad = 0
    for line in sizes:
        name, size, align = line.split()
        if declared.get(name) != (int(size), int(align)):
            bad += 1
            print(f"MISMATCH {name}: NAMED_AGGREGATES {declared.get(name)}, header ({size}, {align})")
    for (name, member, off, w), (got_off, got_w) in zip(rows, measured):
        if (off, w) != (got_off, got_w):
            bad += 1
            print(f"MISMATCH {name}::{member}: table {off:#x}/{w}, header {got_off:#x}/{got_w}")
    print("\n".join(sizes))
    print(f"{len(rows)} rows in {len(sizes)} aggregates, {bad} mismatches")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
