"""The SDK's own spelling of a scalar parameter, result or field.

The metadata reduces `DWORD`, `UINT`, `ULONG` and `COLORREF` to one 32-bit unsigned type. The
mingw-w64 headers declare the same functions and records with the typedef the SDK uses, so this
module reads them with `clang -ast-dump=json` and returns, per function and per record, the typedef
name each slot was declared with. Only a name is taken. Files under the LGPL and files generated
from IDL are skipped; the rest carry the project's public-domain notice or refer to its ZPL 2.1
`DISCLAIMER` (see `NOTICE`).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile

HEADERS = [
    "winsock2", "ws2tcpip", "mswsock", "windows", "winternl", "ntstatus", "psapi", "tlhelp32", "shellapi",
    "shlobj", "shlwapi", "ole2", "oleauto", "olectl", "wininet", "urlmon", "wincrypt", "wintrust", "softpub",
    "mscat", "bcrypt", "ncrypt", "iphlpapi", "icmpapi", "lm", "commctrl", "commdlg", "setupapi", "cfgmgr32",
    "dbghelp", "mmsystem", "winspool", "imm", "uxtheme", "dwmapi", "wtsapi32", "userenv", "powrprof", "winsvc",
    "aclapi", "sddl", "ntsecapi", "ntdsapi", "dsgetdc", "rpc", "rpcdce", "winver", "winnetwk", "secext",
    "security", "pdh", "ras", "raserror", "windns", "winldap", "msi", "cpl", "lzexpand", "dde", "ddeml",
    "richedit", "gdiplus", "usp10", "wlanapi", "virtdisk", "evntprov", "evntrace", "winevt", "errorrep",
    "werapi", "restartmanager", "ktmw32", "winioctl", "processthreadsapi",
]


def _declared(path: str, cache: dict[str, bool]) -> bool:
    if path not in cache:
        with open(path, encoding="latin-1") as f:
            head = f.read(2500)
        cache[path] = not re.search(r"Lesser General|[Gg]enerated by WIDL", head)
    return cache[path]


def _base(spelled: str) -> str:
    return re.sub(r"\b(const|volatile|struct|union|enum|__unaligned)\b", "", spelled).strip()


def _name(spelled: str) -> str | None:
    """`DWORD` of `const DWORD *`, or `DWORD` of `LPDWORD`; None for anything else."""
    s = re.sub(r"\[\d*\]$|[ *]+$", "", _base(spelled)).strip()
    return s if re.fullmatch(r"\w+", s) else None


def names(include: str) -> dict[str, set[str]]:
    """The macros and enumerators the headers under `include` define, by name only, from the files
    [`read`] would take names from, each with the names its definitions are spelled with
    (`MB_ICONERROR` with `MB_ICONHAND`; `__MINGW_NAME_AW(SHCNF_PATH)` stands for `SHCNF_PATHA` and
    `SHCNF_PATHW`)."""
    out: dict[str, set[str]] = {}
    declared: dict[str, bool] = {}
    for root, _, files in os.walk(include):
        for name in files:
            path = os.path.join(root, name)
            if not name.endswith(".h") or not _declared(path, declared):
                continue
            with open(path, encoding="latin-1") as f:
                text = f.read()
            for macro, call, body in re.findall(r"^\s*#\s*define\s+(\w+)(\(?)[ \t]*(.*)", text, re.M):
                spelled = out.setdefault(macro, set())
                if not call:
                    body = re.sub(r"__MINGW_NAME_AW\((\w+)\)", r"\1A \1W", body.split("/*")[0].split("//")[0])
                    spelled.update(re.findall(r"[A-Za-z_]\w*", body))
            for enumerator in re.findall(r"^\s*(\w+)\s*(?:=[^=]|,|$)", text, re.M):
                out.setdefault(enumerator, set())
    return out


def read(include: str, clang: str = "clang", target: str = "x86_64-w64-mingw32") -> tuple[dict, dict]:
    """({function: [result, parameter, ...]}, {record: {field: name}}); `*NAME` is a function pointer typedef."""
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "all.c")
        with open(src, "w") as f:
            f.write("#define _WIN32_WINNT 0x0A00\n#define SECURITY_WIN32\n#define PSAPI_VERSION 1\n#define CINTERFACE\n")
            for h in HEADERS:
                f.write(f"#if __has_include(<{h}.h>)\n#include <{h}.h>\n#endif\n")
        cmd = [clang, f"--target={target}", "-nostdinc", "-isystem", include, "-isystem",
               os.path.join(os.path.dirname(subprocess.check_output([clang, "-print-file-name=include/stddef.h"],
                                                                    text=True).strip())),
               "-fms-extensions", "-ferror-limit=0", "-w", "-fsyntax-only", "-Xclang", "-ast-dump=json", src]
        out = os.path.join(tmp, "ast.json")
        with open(out, "w") as f:
            subprocess.run(cmd, stdout=f, stderr=subprocess.PIPE, check=False)
        with open(out) as f:
            tree = json.load(f)

    functions: dict[str, list] = {}
    records: dict[str, dict] = {}
    by_id: dict[str, dict] = {}
    aliases: list[tuple[str, str]] = []
    declared: dict[str, bool] = {}
    here = ""

    def file_of(node: dict) -> None:
        nonlocal here
        loc = node.get("loc", {})
        loc = loc.get("expansionLoc", loc)
        here = loc.get("file", here)
        for end in ("begin", "end"):
            r = node.get("range", {}).get(end, {})
            r = r.get("expansionLoc", r)
            here = r.get("file", here)

    def walk(node: dict) -> None:
        loc = node.get("loc", {})
        file_of({"loc": loc})
        kind, file = node.get("kind"), here
        ok = bool(file) and file != src and _declared(file, declared)
        if ok and kind == "FunctionDecl":
            ret = node["type"]["qualType"].split("(")[0]
            params = [c["type"]["qualType"] for c in node.get("inner", []) if c.get("kind") == "ParmVarDecl"]
            functions.setdefault(node["name"], [_name(ret)] + [_name(p) for p in params])
        elif ok and kind == "RecordDecl" and node.get("completeDefinition"):
            fields = {c["name"]: _name(c["type"]["qualType"])
                      for c in node.get("inner", []) if c.get("kind") == "FieldDecl" and c.get("name")}
            by_id[node["id"]] = fields
            if node.get("name"):
                records.setdefault(node["name"], fields)
        elif kind == "TypedefDecl":
            m = re.fullmatch(r"([\w ]+)\((?:\w+ )?\*\)\(([^()]*)\)(?: __attribute__.*)?", node["type"]["qualType"])
            if ok and m:
                functions.setdefault("*" + node["name"], [_name(m.group(1))] + [_name(p) for p in m.group(2).split(",")])
            for c in node.get("inner", []):
                owned = c.get("ownedTagDecl") or c.get("decl") or {}
                if owned.get("id"):
                    aliases.append((node["name"], owned["id"]))
        for c in node.get("inner", []):
            if isinstance(c, dict):
                walk(c)
        file_of({"range": node.get("range", {})})

    sys.setrecursionlimit(20000)
    walk(tree)
    for name, ident in aliases:
        if ident in by_id:
            records.setdefault(name, by_id[ident])
    return functions, records
