#!/usr/bin/env python3
"""Compare the generated record layouts with what clang lays the mingw-w64 declarations out as.

usage: python3 scripts/win32api/check_layouts.py --mingw INCLUDE [--table DIR]

For x86 and x64, every record the headers also declare must have the same size, and every member
they share the same offset. Prints the records that differ and exits 1 when one does that is not
listed in KNOWN with its reason.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gen import OUT, X64, X86  # noqa: E402
from spellings import HEADERS  # noqa: E402

GREW = "the metadata is of a later SDK, whose record ends in more members"
KNOWN: dict[str, str] = {
    **dict.fromkeys("""
        ATTACH_VIRTUAL_DISK_PARAMETERS CERT_CHAIN_PARA CREATE_VIRTUAL_DISK_PARAMETERS CRYPT_PROVIDER_DATA
        CRYPT_RETRIEVE_AUX_INFO MINIDUMP_CALLBACK_OUTPUT OPEN_VIRTUAL_DISK_PARAMETERS PROPSHEETPAGEA PROPSHEETPAGEW
        RASCONNA RASCONNW RASCONNSTATUSA RASCONNSTATUSW RASDIALEXTENSIONS RASDIALPARAMSA RASDIALPARAMSW RASENTRYA
        RASENTRYW SIP_ADD_NEWPROVIDER WINTRUST_DATA""".split(), GREW),
    "FULL_PTR_XLAT_TABLES": "mingw-w64 holds the two tables by value, the SDK as pointers",
    "NDR_SCONTEXT": "mingw-w64 declares one padding pointer, the SDK two",
    "RDR_CALLOUT_STATE": "mingw-w64 lacks the members for the certificate and the presence flags",
    "SYSTEM_POWER_CAPABILITIES": "mingw-w64 names the spare bytes differently",
    "WLAN_INTERFACE_INFO_LIST": "mingw-w64 declares the trailing array with no elements",
    "WmfPlaceableFileHeader": "mingw-w64 leaves out the two-byte packing",
}


def records(table: str, arch: int):
    with open(os.path.join(table, "types.z"), "rb") as f:
        text = zlib.decompress(f.read()).decode("ascii")
    for line in text.splitlines():
        name, body = line.split("=", 1)
        if int(body[0], 16) & arch and body[1] in "su" and "_u" not in name:
            size, members = body[2:].split(",", 1)
            members = members.split(";", 1)[1]
            yield name, int(size), [(re.sub(r"^.*;|^.*\.\w", "", m.split("@")[0]), int(m.split("@")[1])) for m in members.split(",")]


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--mingw", required=True)
    ap.add_argument("--table", default=OUT)
    ap.add_argument("--clang", default="clang")
    args = ap.parse_args()
    builtin = os.path.dirname(subprocess.check_output([args.clang, "-print-file-name=include/stddef.h"], text=True).strip())
    status = 0
    for arch, target in ((X86, "i686-w64-mingw32"), (X64, "x86_64-w64-mingw32")):
        wanted = list(records(args.table, arch))
        src = ["#define _WIN32_WINNT 0x0A00", "#define SECURITY_WIN32", "#define CINTERFACE"]
        src += [f"#if __has_include(<{h}.h>)\n#include <{h}.h>\n#endif" for h in HEADERS]
        tests = len("\n".join(src).splitlines())
        checks = []
        for name, size, members in wanted:
            checks.append(("size", name, f"_Static_assert(sizeof({name}) == {size}, \"\");"))
            checks += [(m, name, f"_Static_assert(__builtin_offsetof({name}, {m}) == {off}, \"\");") for m, off in members]
        with tempfile.NamedTemporaryFile("w", suffix=".c") as f:
            f.write("\n".join(src + [c[2] for c in checks]) + "\n")
            f.flush()
            r = subprocess.run([args.clang, f"--target={target}", "-nostdinc", "-isystem", args.mingw, "-isystem", builtin,
                                "-fms-extensions", "-ferror-limit=0", "-w", "-fsyntax-only", f.name],
                               capture_output=True, text=True, check=False)
            bad: dict[int, str] = {}
            for m in re.finditer(re.escape(f.name) + r":(\d+):\d+: error: (.*)", r.stderr):
                bad.setdefault(int(m.group(1)) - tests - 1, m.group(2))
        compared = sum(1 for i in range(len(checks)) if i not in bad)
        wrong = [(checks[i][1], checks[i][0], why) for i, why in sorted(bad.items())
                 if 0 <= i < len(checks) and "static_assert" in why.lower() or "static assertion" in why.lower() and 0 <= i]
        names = sorted({n for n, _, _ in wrong})
        print(f"{target}: {len(wanted)} records, {compared} checks agree, {len(wrong)} differ in {len(names)} records")
        for n in names:
            print(f"  {n}: {', '.join(m for k, m, _ in wrong if k == n)}{' (known: ' + KNOWN[n] + ')' if n in KNOWN else ''}")
            status |= n not in KNOWN
    return status


if __name__ == "__main__":
    sys.exit(main())
