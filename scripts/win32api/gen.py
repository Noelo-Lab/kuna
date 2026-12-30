#!/usr/bin/env python3
"""Generate kuna's table of Windows API prototypes, typedefs and records.

usage: python3 scripts/win32api/gen.py --winmd DIR --mingw INCLUDE [--out DIR] [--text FILE]

DIR holds `Windows.Win32.winmd` and `Windows.Wdk.winmd`, the `default/` directory of the crate
`windows-bindgen` 0.66.0 (https://crates.io/crates/windows-bindgen, sha256 CRATE_SHA256 below), which
its readme licenses, like the rest of that repository, "via MIT or Apache-2.0". INCLUDE is the
`include` directory of mingw-w64 13.0.0, read with clang for the typedef names alone
(`spellings.py`), and for which constant names its headers define and which of them they define as
another. `--text` also writes the table before compression, to read or diff.

The output is one file per table, `functions.z`, `types.z` and `enums.z`: lines sorted by name in
deflated blocks of about BLOCK bytes, after a deflated index of their first names.
`kuna_wintypes/table.rs` reads them and documents the line format.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
import zlib
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import spellings  # noqa: E402
from winmd import Winmd  # noqa: E402

CRATE_SHA256 = "81b7ec123a4eadd44d1f44f76804316b477b2537abed9a2ab950b3c54afa1fcf"
OUT = "decompiler/crates/kuna-analysis/data/win32api"
BLOCK = 4096  # a lookup inflates the block its name is in

# The libraries whose exports are tabled, in the order a name two of them export is taken from.
MODULES = """
kernel32 ntdll user32 gdi32 advapi32 shell32 shlwapi ole32 oleaut32 ws2_32 mswsock wsock32 wininet winhttp urlmon psapi
version crypt32 cryptui wintrust bcrypt ncrypt iphlpapi netapi32 comctl32 comdlg32 setupapi cfgmgr32 newdev
dbghelp imagehlp winmm msimg32 winspool.drv imm32 uxtheme dwmapi wtsapi32 userenv powrprof secur32 rpcrt4 mpr
dnsapi wldap32 rasapi32 avicap32 msvfw32 avifil32 gdiplus opengl32 glu32 msi lz32 dbgeng usp10 oleacc olepro32 pdh
tdh wevtapi wer authz credui cryptnet ntdsapi samcli srvcli wkscli netutils logoncli fltlib virtdisk
ktmw32 mscoree hid winusb bthprops.cpl d3d9 d3d11 dxgi d2d1 dwrite d3dcompiler_47 dsound dinput8 xinput1_4
wlanapi propsys cabinet sensapi sfc srclient tapi32 traffic wscapi winscard magnification normaliz
clusapi resutils evr mf mfplat activeds adsiid inetcomm query msdrm shcore
odbc32 onecore windowsapp kernelbase
""".split()

X86, X64, ARM64, NARROW = 1, 2, 4, 8  # NARROW: a 32-bit target other than x86
PTR32, PTR64 = X86 | NARROW, X64 | ARM64

PRIMITIVE = {  # code, size (None: a pointer's)
    "void": ("v", 0), "i1": ("c", 1), "u1": ("h", 1), "wchar": ("w", 2), "i2": ("s", 2), "u2": ("t", 2),
    "i4": ("i", 4), "u4": ("j", 4), "i8": ("x", 8), "u8": ("y", 8), "r4": ("f", 4), "r8": ("d", 8),
    "iptr": ("n", None), "uptr": ("m", None), "bool": ("h", 1),
}

# The SDK's scalar typedefs: name -> primitive. A slot declared with one is spelled with it when the
# widths agree; a slot the headers do not declare takes the DEFAULT of its primitive.
SCALARS = {
    "DWORD": "u4", "UINT": "u4", "ULONG": "u4", "UINT32": "u4", "ULONG32": "u4", "DWORD32": "u4", "u_int": "u4", "u_long": "u4",
    "LONG": "i4", "INT": "i4", "int": "i4", "LONG32": "i4", "INT32": "i4",
    "WORD": "u2", "USHORT": "u2", "UINT16": "u2", "u_short": "u2", "ATOM": "u2", "LANGID": "u2", "SHORT": "i2", "INT16": "i2",
    "BYTE": "u1", "UCHAR": "u1", "UINT8": "u1", "BOOLEAN": "u1", "INT8": "i1", "CHAR": "i1", "CCHAR": "i1",
    "ULONGLONG": "u8", "DWORDLONG": "u8", "DWORD64": "u8", "ULONG64": "u8", "UINT64": "u8",
    "LONGLONG": "i8", "LONG64": "i8", "INT64": "i8",
    "SIZE_T": "uptr", "UINT_PTR": "uptr", "ULONG_PTR": "uptr", "DWORD_PTR": "uptr",
    "SSIZE_T": "iptr", "INT_PTR": "iptr", "LONG_PTR": "iptr",
    "LCID": "u4", "LCTYPE": "u4", "ACCESS_MASK": "u4", "REGSAM": "u4", "MMRESULT": "u4", "LSTATUS": "i4",
    "COLORREF": "u4", "CALID": "u4", "CALTYPE": "u4", "GEOID": "i4", "GEOTYPE": "u4", "SOCKET": "uptr",
    "HCRYPTPROV": "uptr", "HCRYPTKEY": "uptr", "HCRYPTHASH": "uptr", "ALG_ID": "u4", "SECURITY_INFORMATION": "u4",
    "INTERNET_PORT": "u2", "NET_API_STATUS": "u4", "CONFIGRET": "u4", "socklen_t": "i4",
    "MCIERROR": "u4", "MCIDEVICEID": "u4", "FOURCC": "u4",
}
DEFAULT = {"u4": "DWORD", "u2": "WORD", "u1": "BYTE", "i2": "SHORT", "i8": "LONGLONG", "u8": "ULONGLONG",
           "uptr": "ULONG_PTR", "iptr": "LONG_PTR"}
SMALL = {name for name, p in SCALARS.items() if p in ("u2", "i2", "u1")}

# What the metadata's layout gets wrong. `time_t` is as wide as a pointer in this record: the library
# fills it with 32-bit times on a 32-bit target whatever the program's own `time_t` is.
MEMBER = {("IP_ADAPTER_INFO", "LeaseObtained"): ".n", ("IP_ADAPTER_INFO", "LeaseExpires"): ".n"}
ALIGN = {("SLIST_ENTRY", X64): 16, ("SLIST_ENTRY", ARM64): 16}  # DECLSPEC_ALIGN(16)

# The typedefs whose constants (`FALSE`, `HKEY_CURRENT_USER`) name the values of a function's slot of
# that type, and which slots: "in" its parameters, "out" its result. `INVALID_HANDLE_VALUE` is also
# the pseudo-handle `GetCurrentProcess()` hands a function, so it names only a result, which is
# compared with it. `HWND_TOPMOST` is a window handle only to `SetWindowPos`.
CONSTANT_SETS = {"BOOL": "in", "HKEY": "in", "HANDLE": "out", "SOCKET": "out", "NTSTATUS": "out"}

# Members the metadata puts in a set no call it ties takes them in: `WS_ACTIVECAPTION` is a window's
# state in `WINDOWINFO`, and the low 16 bits of a window style are its class's own (`BS_DEFPUSHBUTTON`).
# `MF_INSERT` to `MF_REMOVE` are `ChangeMenu`'s operations, `MF_END` ends a menu resource and `MF_HELP`
# is `MF_RIGHTJUSTIFY`'s old name; each has the bits of a flag the other menu calls take (`MF_DEFAULT`).
NOT_MEMBERS = {"WS_ACTIVECAPTION", "MF_INSERT", "MF_CHANGE", "MF_APPEND", "MF_DELETE", "MF_REMOVE", "MF_END", "MF_HELP"}

# Names kept over another of the same value and family: an NTSTATUS of zero is a success, and
# `STATUS_WAIT_0` only a wait function's.
PREFERRED = {"STATUS_SUCCESS"}

# Delegates the metadata gives an empty signature: an untyped code pointer.
UNTYPED = {"FARPROC", "NEARPROC", "PROC"}

# Exports the metadata does not carry, transcribed from their documented declarations in the line
# format, and the exports that are another one under a name without its `A`.
EXTRA = """
InterlockedCompareExchange=1LONG;,*LONG;Destination,LONG;Exchange,LONG;Comperand
InterlockedCompareExchange64=1LONGLONG;,*LONGLONG;Destination,LONGLONG;Exchange,LONGLONG;Comperand
InterlockedDecrement=1LONG;,*LONG;Addend
InterlockedExchange=1LONG;,*LONG;Target,LONG;Value
InterlockedExchangeAdd=1LONG;,*LONG;Addend,LONG;Value
InterlockedIncrement=1LONG;,*LONG;Addend
IsEqualGUID=fBOOL;,*GUID;rguid1,*GUID;rguid2
RtlFillMemory=f.v,*.vDestination,SIZE_T;Length,BYTE;Fill
RtlMoveMemory=f.v,*.vDestination,*.vSource,SIZE_T;Length
RtlZeroMemory=f.v,*.vDestination,SIZE_T;Length
""".split()
ALIASES = {
    "lstrcat": "lstrcatA", "lstrcmp": "lstrcmpA", "lstrcmpi": "lstrcmpiA", "lstrcpy": "lstrcpyA", "lstrcpyn": "lstrcpynA",
    "lstrlen": "lstrlenA", "GetEnvironmentStringsA": "GetEnvironmentStrings", "IsDialogMessage": "IsDialogMessageA",
    "TranslateAccelerator": "TranslateAcceleratorA",
}


class Table:
    """The types one metadata file defines and the lines they become."""

    def __init__(self, files: list[Winmd], spelled: tuple[dict, dict]):
        self.files = files
        self.fn_spelled, self.rec_spelled = spelled
        self.defs: dict[tuple[str, str], list[tuple[int, int]]] = {}
        self.enclosing: list[dict[int, int]] = []
        self.nested: list[dict[int, dict[str, int]]] = []
        self.attrs = [w.attributes() for w in files]
        self.class_layout: list[dict[int, int]] = []
        self.types: dict[str, dict[int, str]] = {}
        self.owner: dict[str, tuple[str, str]] = {}
        self.used: Counter = Counter()
        self.names = {row[1] for w in files for row in w.rows["TypeDef"]}
        self.consts = [{p[1]: (typ, blob) for typ, p, blob in w.rows["Constant"] if p[0] == "Field"} for w in files]
        self.sets: dict[str, str] = {}  # value set name -> body, for the slots tied to one
        self.known: dict[str, set[str]] = {}  # the names the headers define, and what each is spelled with
        self.fn_ties: dict[str, dict[int, str]] = {}
        self.field_ties: dict[tuple[str, int], str] = {}
        for k, w in enumerate(files):
            parents = {c: p for c, p in w.rows["NestedClass"]}
            self.enclosing.append(parents)
            by_parent: dict[int, dict[str, int]] = {}
            for c, p in parents.items():
                by_parent.setdefault(p, {})[w.rows["TypeDef"][c][1]] = c
            self.nested.append(by_parent)
            self.class_layout.append({t: pack for pack, _, t in w.rows["ClassLayout"]})
            for i, row in enumerate(w.rows["TypeDef"]):
                if i not in parents:
                    self.defs.setdefault((row[2], row[1]), []).append((k, i))

    # --- metadata lookups ---

    def attr(self, k: int, table: str, row: int) -> set[str]:
        return {n for n, _ in self.attrs[k].get((table, row), [])}

    def arches(self, k: int, table: str, row: int) -> int:
        for name, blob in self.attrs[k].get((table, row), []):
            if name == "SupportedArchitectureAttribute":
                b = self.files[k].blob(blob)
                b.take(2)
                return int.from_bytes(b.take(4), "little")
        return X86 | X64 | ARM64 | NARROW

    def resolve(self, k: int, t, inside: int | None) -> tuple[str, str] | tuple[int, int]:
        """The type a ("named", table, row) names: a key of `defs`, or a nested (file, row)."""
        w = self.files[k]
        table, row = t[1], t[2]
        if table == "TypeDef":
            if row in self.enclosing[k]:
                return (k, row)
            return w.type_name((table, row))
        scope, name, space = w.rows["TypeRef"][row]
        if scope[0] == "TypeRef":  # a type nested in the one being read, or in its parents
            owner = inside
            while owner is not None:
                hit = self.nested[k].get(owner, {}).get(name)
                if hit is not None:
                    return (k, hit)
                owner = self.enclosing[k].get(owner)
            raise KeyError(name)
        return (space, name)

    def base(self, k: int, row: int) -> str:
        extends = self.files[k].rows["TypeDef"][row][3]
        return self.files[k].type_name(extends)[1] if extends[1] >= 0 else ""

    def fields(self, k: int, row: int):
        w = self.files[k]
        for f in w.span("TypeDef", row, 4, "Field"):
            flags, name, sig = w.rows["Field"][f]
            b = w.blob(sig)
            b.u8()
            yield f, flags, name, w.signature_type(b)

    def underlying(self, k: int, row: int) -> str:
        return next(t for _, flags, name, t in self.fields(k, row) if name == "value__")

    # --- value sets ---

    def constant(self, k: int, field: int) -> int:
        typ, blob = self.consts[k][field]
        b = self.files[k].blob(blob)
        width = {0x02: 1, 0x04: 1, 0x05: 1, 0x06: 2, 0x07: 2, 0x08: 4, 0x09: 4, 0x0A: 8, 0x0B: 8}[typ]
        return int.from_bytes(b.take(width), "little", signed=typ in (0x04, 0x06, 0x08, 0x0A))

    def tie(self, k: int, t, owner, result: bool, field: bool = False) -> str:
        """The value set the metadata ties to a slot of type `t` whose attributes are `owner`'s: the
        enum it is declared as or associated with, or for a function's slot a typedef's constants.
        Nothing where the set names no value."""
        name = self.tied(k, t, owner, result, field)
        return name if name and not self.sets[name].endswith(";") else ""

    def tied(self, k: int, t, owner, result: bool, field: bool) -> str:
        for name, blob in self.attrs[k].get(owner, []) if owner else []:
            if name == "AssociatedEnumAttribute":
                b = self.files[k].blob(blob)
                b.take(2)
                enum = b.string()
                places = [p for key, ps in self.defs.items() if key[1] == enum for p in ps]
                return self.enum_set(enum, *places[0]) if places and self.base(*places[0]) == "Enum" else ""
        if not (isinstance(t, tuple) and t[0] == "named"):
            return ""
        try:
            key = self.resolve(k, t, None)
        except KeyError:
            return ""
        places = self.defs.get(key) if isinstance(key[0], str) else None
        if not places:
            return ""
        if self.base(*places[0]) == "Enum":
            return self.enum_set(key[1], *places[0])
        if not field and CONSTANT_SETS.get(key[1]) == ("out" if result else "in"):
            return self.constant_set(key[1], *places[0])
        return ""

    def enum_set(self, name: str, k: int, row: int) -> str:
        if name not in self.sets:
            under = self.underlying(k, row)
            size = PRIMITIVE[under][1]
            members = [(field, self.constant(k, f)) for f, _, field, _ in self.fields(k, row) if field != "value__"]
            kind = "f" if "FlagsAttribute" in self.attr(k, "TypeDef", row) else "e"
            self.sets[name] = members_text(kind, size, members, self.known)
        return name

    def constant_set(self, name: str, k: int, row: int) -> str:
        if name not in self.sets:
            _, _, _, t = next(self.fields(k, row))
            members = []
            for kk, w in enumerate(self.files):
                for owner in (r for r, row in enumerate(w.rows["TypeDef"]) if row[1] == "Apis"):
                    for f, _, field, ft in self.fields(kk, owner):
                        if f in self.consts[kk] and isinstance(ft, tuple) and ft[0] == "named" \
                                and self.resolve(kk, ft, None)[1] == name:
                            members.append((field, self.constant(kk, f)))
            pointer = isinstance(t, tuple) and t[0] == "ptr"
            size = None if pointer else PRIMITIVE[t][1]
            self.sets[name] = members_text("h" if pointer else "c", size, members, self.known)
        return name

    def ties(self, k: int, method: int) -> str:
        """The value sets of a function's result and parameters, or nothing where it has none."""
        w = self.files[k]
        _, ret, params = w.method_signature(w.rows["MethodDef"][method][4])
        rows = {w.rows["Param"][p][1]: p for p in w.span("MethodDef", method, 5, "Param")}
        out = [self.tie(k, t, ("Param", rows[i]) if i in rows else None, i == 0) for i, t in enumerate([ret] + params)]
        return ",".join(out) if any(out) else ""

    # --- spelling ---

    def scalar(self, prim: str, spelled: str | None) -> str:
        """The text of a scalar slot of the metadata's type `prim`, declared as `spelled`."""
        if spelled in SCALARS and PRIMITIVE[SCALARS[spelled]][1] == PRIMITIVE[prim][1]:
            return self.scalar_name(spelled)
        if prim in DEFAULT:
            return self.scalar_name(DEFAULT[prim])
        return "." + PRIMITIVE[prim][0]

    def halves(self, name: str) -> str:
        """The SDK's union of a 64-bit integer and its halves, which 32-bit code reads it by. A
        64-bit target reads the integer."""
        wide = self.scalar_name("LONGLONG" if name[0] == "L" else "ULONGLONG")
        low, high = self.scalar_name("DWORD"), self.scalar_name("LONG" if name[0] == "L" else "DWORD")
        self.add(f"{name}_u", PTR32, f"s8,4;{low}LowPart@0,{high}HighPart@4", ("", name))
        self.add(name, PTR32, f"u8,8;{name}_u;u@0,{wide}QuadPart@0", ("", name))
        self.add(name, PTR64, f"={wide}", ("", name))
        return name + ";"

    def scalar_name(self, name: str) -> str:
        if name in ("int", "INT"):
            return ".i"
        if name == "CHAR":
            return ".c"
        self.add(name, 15, "t." + PRIMITIVE[SCALARS[name]][0], ("", name))
        return name + ";"

    def add(self, name: str, mask: int, body: str, owner) -> None:
        """Record a type line; two owners of one name keep the first."""
        if self.owner.setdefault(name, owner) != owner:
            raise Conflict(name)
        self.types.setdefault(name, {})[mask] = body

    def text(self, k: int, t, spelled: str | None, attrs: set[str], inside: int | None = None) -> str:
        if isinstance(t, str):
            if t in ("string", "object"):
                return "*.v"
            return self.scalar(t, spelled)
        if t[0] == "ptr":
            if t[1] == "void" and spelled and re.fullmatch(r"H[A-Z0-9_]{2,}", spelled):
                if spelled not in self.names:  # a handle the metadata leaves a `void *`
                    self.add(spelled, 15, "t*.v", ("", spelled))
                    return spelled + ";"
            if t[1] in ("u1", "i1") and ("MemorySizeAttribute" in attrs or "NativeArrayInfoAttribute" in attrs) \
                    and spelled not in ("BYTE", "LPBYTE", "PBYTE", "UCHAR", "PUCHAR"):
                return "*.v"
            inner = None
            pair = re.fullmatch(r"P?(U?LARGE_INTEGER)", spelled or "")
            if pair and t[1] in ("i8", "u8"):
                return "*" + self.halves(pair.group(1))
            if spelled:
                inner = re.sub(r"^(LP|P)C?(?=[A-Z])", "", spelled) if spelled not in SCALARS else spelled
            return "*" + self.text(k, t[1], inner, set(), inside)
        if t[0] == "array":
            return f"[{t[2]}]" + self.text(k, t[1], spelled, set(), inside)
        key = self.resolve(k, t, inside)
        if key == ("System", "Guid"):
            long, short, byte = self.scalar_name("DWORD"), self.scalar_name("WORD"), self.scalar_name("BYTE")
            self.add("GUID", 15, f"s16,4;{long}Data1@0,{short}Data2@4,{short}Data3@6,[8]{byte}Data4@8", ("", "GUID"))
            return "GUID;"
        if isinstance(key[1], str) and key[1] in ("PSTR", "PWSTR"):
            plain = {"PSTR": "STR", "PWSTR": "WSTR"}[key[1]]
            if "NotNullTerminatedAttribute" in attrs or "MemorySizeAttribute" in attrs:
                return "*.c" if plain == "STR" else "*.w"
            name = ("LPC" if "ConstAttribute" in attrs else "LP") + plain
            self.add(name, 15, "t*." + ("c" if plain == "STR" else "w"), ("", name))
            return name + ";"
        if isinstance(key[1], str) and key[1] == "CHAR":
            return ".c"
        return self.named(key, spelled)

    def named(self, key, spelled: str | None = None) -> str:
        """The text of a use of the type `key`, tabling its definition."""
        places = [key] if isinstance(key[0], int) else self.defs.get(key)
        if not places:
            return "*.v" if key[1].startswith("I") else self.fail(f"{key} is not defined")
        k, row = places[0]
        w = self.files[k]
        flags, name = w.rows["TypeDef"][row][0], w.rows["TypeDef"][row][1]
        base = self.base(k, row)
        if flags & 0x20 or base in ("", "Object"):  # an interface
            return "*.v"
        if base == "Enum":
            return self.scalar(self.underlying(k, row), spelled)
        if base == "MulticastDelegate":
            return self.delegate(key, places)
        if any("NativeTypedefAttribute" in self.attr(p, "TypeDef", r) or "MetadataTypedefAttribute" in self.attr(p, "TypeDef", r)
               for p, r in places):
            _, _, _, t = next(self.fields(k, row))
            if name in SCALARS:
                return self.scalar(t, name)
            if name not in self.types:
                self.add(name, 15, "t" + self.plain(k, t), key)
            elif self.owner[name] != key:
                raise Conflict(name)
            return name + ";"
        if base != "ValueType":
            self.fail(f"{key}: base {base}")
        if not any(True for f in self.fields(k, row) if not f[1] & 0x10):
            return ".v"  # an opaque record
        return self.record(key, places) + ";"

    def plain(self, k: int, t) -> str:
        """A typedef's own target, without a typedef of its own."""
        if isinstance(t, str):
            return "." + PRIMITIVE[t][0]
        return "*" + self.plain(k, t[1])

    def fail(self, why: str):
        raise ValueError(why)

    def delegate(self, key, places) -> str:
        name = key[1]
        if name in UNTYPED:
            self.add(name, 15, "t*.v", key)
            return name + ";"
        if name in self.types or name in self.pending:
            if self.owner.get(name, key) != key:
                raise Conflict(name)
            return name + ";"
        self.pending.add(name)
        self.owner[name] = key
        for k, row in places:
            w = self.files[k]
            invoke = next(m for m in w.span("TypeDef", row, 5, "MethodDef") if w.rows["MethodDef"][m][3] == "Invoke")
            mask = self.arches(k, "TypeDef", row)
            mask |= NARROW if mask & X86 and mask & X64 else 0
            conv = next((self.files[k].blob(b).data[2:6] for n, b in self.attrs[k].get(("TypeDef", row), [])
                         if n == "UnmanagedFunctionPointerAttribute"), b"\1\0\0\0")
            cdecl = int.from_bytes(conv, "little") == 2
            self.add(name, mask, "f" + self.signature(k, invoke, self.fn_spelled.get("*" + name), cdecl), key)
        self.pending.discard(name)
        return name + ";"

    def record(self, key, places) -> str:
        name = self.record_name(*places[0])
        inner = isinstance(key[0], int)  # each architecture's variant of a record has its own nested ones
        have = sum(self.types.get(name, {}))
        if not inner and name in self.types or name in self.pending:
            if self.owner.get(name, key) != key:
                raise Conflict(name)
            return name
        for k, row in places:
            outer = row
            while outer in self.enclosing[k]:
                outer = self.enclosing[k][outer]
            mask = self.arches(k, "TypeDef", outer)
            mask |= NARROW if mask & X86 and mask & X64 else 0
            if inner and mask & have:
                return name
            self.pending.add(name)
            bodies = {}
            for m in (X86, X64, ARM64, NARROW):
                try:
                    if mask & m:
                        bodies[m] = self.layout(k, row, name, m)
                except Unlaid:
                    if m != NARROW:
                        raise
            for body in dict.fromkeys(bodies.values()):
                self.add(name, sum(m for m, b in bodies.items() if b == body), body, name if inner else key)
            self.pending.discard(name)
        return name

    def record_name(self, k: int, row: int) -> str:
        """The record's own name; an unnamed member of one takes its holder's and a number."""
        w = self.files[k]
        name = w.rows["TypeDef"][row][1]
        parent = self.enclosing[k].get(row)
        if parent is None:
            return name
        holder = self.record_name(k, parent)
        kids = sorted(self.nested[k][parent].values())
        m = re.fullmatch(r"_(.+)_e__(Struct|Union)", name)
        if m and not m.group(1).startswith("Anonymous"):
            return f"{holder}_{m.group(1)}"
        return f"{holder}_u{kids.index(row) + 1}"

    def layout(self, k: int, row: int, name: str, arch: int) -> str:
        """`s<size>,<align>;<type><field>@<offset>,...` for one architecture."""
        w = self.files[k]
        union = w.rows["TypeDef"][row][0] & 0x18 == 0x10
        pack = self.class_layout[k].get(row) or 8 * 4
        spelled = self.rec_spelled.get(name) or self.rec_spelled.get("_" + name) or self.rec_spelled.get("tag" + name) or {}
        size, align, out, ties = 0, ALIGN.get((name, arch), 1), [], []
        for f, flags, field, t in self.fields(k, row):
            if flags & 0x10:  # static
                continue
            text = MEMBER.get((name, field)) or self.text(k, t, spelled.get(field), self.attr(k, "Field", f), row)
            s, a = self.measure(text, arch)
            a = min(a, pack)
            off = 0 if union else (size + a - 1) // a * a
            size, align = max(size, off + s), max(align, a)
            unnamed = field.startswith("Anonymous")
            inlined = self.inlined(text, arch) if unnamed and not union else None
            if inlined and not {n for _, n, _ in inlined} & {n for _, n, _ in out}:
                out += [(t, n, off + o) for t, n, o in inlined]
                continue
            if unnamed:
                self.unnamed.add((name, self.member(field)))
            out.append((text, self.member(field), off))
            tie = self.tie(k, t, ("Field", f), False, field=True)
            if tie and text[0] != "[":
                ties.append(f"{off}:{tie}")
        self.field_ties[(name, arch)] = ",".join(ties)
        size = (size + align - 1) // align * align
        if not out or size == 0:
            raise ValueError(f"{name} has no members")
        return ("u" if union else "s") + f"{size},{align};" + ",".join(f"{t}{n}@{o}" for t, n, o in out)

    def inlined(self, text: str, arch: int) -> list[tuple[str, str, int]] | None:
        """The members C reaches through an unnamed member as its holder's own: a struct's, or those
        of a union of an unnamed struct and one other view of it (`OVERLAPPED.Offset`, not `.Pointer`)."""
        name = text[:-1]
        body = next((b for m, b in self.types.get(name, {}).items() if m & arch), "")
        if body[:1] not in ("s", "u"):
            return None
        size, rest = body[1:].split(",", 1)
        members = [re.fullmatch(r"(.*[;\]*!~]|[*\[\d\]]*\.\w)(\w+)@(\d+)", m) for m in rest.split(";", 1)[1].split(",")]
        members = [(m.group(1), m.group(2), int(m.group(3))) for m in members]
        if body[0] == "s":
            return members
        arms = [t for t, n, _ in members if (name, n) in self.unnamed and self.types.get(t[:-1])]
        structs = [t for t in arms if next(b for m, b in self.types[t[:-1]].items() if m & arch)[0] == "s"]
        if len(members) != 2 or len(structs) != 1 or self.measure(structs[0], arch)[0] != int(size):
            return None
        return self.inlined(structs[0], arch)

    @staticmethod
    def member(name: str) -> str:
        """The SDK's own names for an unnamed member, `u` and `s` (`DUMMYUNIONNAME`)."""
        m = re.fullmatch(r"Anonymous(\d*)", name)
        return "u" + m.group(1) if m else name

    def measure(self, text: str, arch: int) -> tuple[int, int]:
        ptr = 8 if arch & PTR64 else 4
        if text[0] == "*":
            return ptr, ptr
        if text[0] == ".":
            s = next(v[1] for v in PRIMITIVE.values() if v[0] == text[1])
            s = ptr if s is None else s
            return s, s
        if text[0] == "[":
            n, rest = text[1:].split("]", 1)
            s, a = self.measure(rest, arch)
            return int(n) * s, a
        name = text[:-1]
        if name in self.pending:
            raise ValueError(f"{name} holds itself")
        body = next((b for m, b in self.types[name].items() if m & arch), None)
        if body is None:
            raise Unlaid(f"{name} is not laid out for {arch}")
        if body[0] in "t=":
            return self.measure(body[1:], arch)
        if body[0] == "f":
            return ptr, ptr
        s, a = body[1:].split(";", 1)[0].split(",")
        return int(s), int(a)

    def signature(self, k: int, method: int, spelled: list | None, cdecl: bool, variadic: bool = False) -> str:
        w = self.files[k]
        conv, ret, params = w.method_signature(w.rows["MethodDef"][method][4])
        rows = {w.rows["Param"][p][1]: p for p in w.span("MethodDef", method, 5, "Param")}
        if spelled is None or len(spelled) != len(params) + 1:
            spelled = [None] * (len(params) + 1)
        variadic = variadic or conv & 0xF == 5
        out = []
        for i, t in enumerate([ret] + params):
            attrs = self.attr(k, "Param", rows[i]) if i in rows else set()
            text = self.text(k, t, spelled[i], attrs)
            if i == 0:
                out.append(text)
                continue
            name = w.rows["Param"][rows[i]][2] if i in rows else ""
            if re.fullmatch(r"param\d+|.*[Rr]eserved\d*|Anonymous\d*|unnamedParam\d+|__\w+", name) or not re.fullmatch(r"\w*", name):
                name = ""
            fills = i in rows and w.rows["Param"][rows[i]][0] & 3 == 2 and text[0] == "*"
            out.append(text + ("-" if fills else "") + name)
        return ("!" if cdecl else "") + ("~" if variadic else "") + ",".join(out)

    pending: set[str] = set()
    unnamed: set[tuple[str, str]] = set()  # (record, member) the SDK leaves unnamed


class Unlaid(ValueError):
    """A record has no layout on one architecture."""


class Conflict(Exception):
    """Two namespaces define one name differently."""


def functions(table: Table) -> tuple[dict, list]:
    """Each export's line, `@` and the libraries that export it, as indexes into the index's list."""
    out: dict[str, dict[int, str]] = {}
    rank = {m: i for i, m in enumerate(MODULES)}
    listed = libraries()
    dropped, rows = [], []
    exporters: dict[str, set[int]] = {}
    for k, w in enumerate(table.files):
        for flags, (_, method), name, module in w.rows["ImplMap"]:
            dll = re.sub(r"\.(dll|exe|sys)$", "", w.rows["ModuleRef"][module][0].lower())
            if dll.startswith("api-ms-win"):
                dll = "onecore"
            if dll in rank:
                rows.append((rank[dll], k, method, flags, name))
                exporters.setdefault(name, set()).add(listed.index(re.sub(r"[.].*", "", dll)))
    rows.sort()
    for _, k, method, flags, name in rows:
        if not re.fullmatch(r"\w+", name):
            continue
        mask = table.arches(k, "MethodDef", method)
        mask |= NARROW if mask & X86 and mask & X64 else 0
        if name in out and any(m & mask for m in out[name]):
            continue
        try:
            line = table.signature(k, method, table.fn_spelled.get(name), flags & 0x700 == 0x200)
        except (Conflict, ValueError, KeyError) as e:
            table.pending.clear()
            dropped.append((name, repr(e)))
            continue
        out.setdefault(name, {})[mask] = line + "@" + ".".join(map(str, sorted(exporters[name])))
        tie = table.ties(k, method)
        if tie:
            table.fn_ties.setdefault(name, {})[mask] = tie
    for line in EXTRA:
        name, body = line.split("=", 1)
        out.setdefault(name, {int(body[0], 16): body[1:]})
    for name, real in ALIASES.items():
        out.setdefault(name, out[real])
        if real in table.fn_ties:
            table.fn_ties.setdefault(name, table.fn_ties[real])
    return out, dropped


def libraries() -> list[str]:
    """The libraries the function file covers, as its index lists them."""
    return sorted(re.sub(r"[.].*", "", m) for m in MODULES)


def members_text(kind: str, size: int | None, members: list[tuple[str, int]], known: dict[str, set[str]]) -> str:
    """`<kind><size>;<name>=<hex>,...` in value order, `p` for a pointer's size and `-` before a value
    sign-extended to it. A name the headers do not define (`FILE_SHARE_NONE`) is left out, and so is a
    null handle. One name is kept for each value: of an enumeration's, the first of the family most of
    its names are in (`ERROR_SUCCESS` over `NO_ERROR`), a `PREFERRED` one first. Of flags, the first,
    or the one the others are spelled with (`MB_ICONHAND`, which `MB_ICONERROR` is defined as), unless
    their names differ before the last `_` (`FILE_ATTRIBUTE_VIRTUAL`, `SECURITY_IDENTIFICATION`): then
    those bits name nothing, nor does a flag that holds them (`PIPE_ACCESS_DUPLEX` holds
    `PIPE_ACCESS_INBOUND`, which is also `FILE_ATTRIBUTE_READONLY`). Names of one family whose
    definitions do not spell one with another mean different things in different calls (`WS_GROUP` and
    `WS_MINIMIZEBOX`, the states of a button and of a caption): that value names nothing, nor does a
    flag spelled as a number that holds it, nor does zero in that set unless its names are spellings of
    one (`WS_OVERLAPPED`). Zero is named only by one family (`MB_OK`, not `REG_OPTION_RESERVED` and
    `REG_OPTION_NON_VOLATILE`), the main one (not `SECURITY_ANONYMOUS`): it is no flag of the others."""
    signed = size is None
    mask = (1 << 8 * size) - 1 if size else (1 << 64) - 1
    members = [(n, v if signed else v & mask) for n, v in members
               if n in known and (v or kind != "h") and n not in NOT_MEMBERS]
    families: dict[str, int] = {}
    for n, _ in members:
        families[n.split("_")[0]] = families.get(n.split("_")[0], 0) + 1
    main = max(families, key=families.get, default="")
    by_value: dict[int, list[str]] = {}
    for name, value in members:
        by_value.setdefault(value, []).append(name)
    if kind == "f":
        everyone = {n for n, _ in members}
        spelled = {n: known[n] & everyone for n in everyone}
        shared = [v for v, names in by_value.items() if len({n.rsplit("_", 1)[0] for n in names}) > 1]
        unrelated = [v for v, names in by_value.items() if v and v not in shared and not aliases(names, spelled)]
        by_value = {v: names for v, names in by_value.items() if not any(v & s == s for s in shared if s or not v)
                    and not any(v & s == s and (v == s or not any(spelled[n] for n in names)) for s in unrelated)
                    and (v or (names[0].split("_")[0] == main and (not unrelated or aliases(names, spelled))))}
        kept = [(next((n for n in names if not spelled[n] & set(names)), names[0]), v) for v, names in sorted(by_value.items())]
    else:
        kept = [(max(names, key=lambda n: (families[n.split("_")[0]], n in PREFERRED)), v) for v, names in sorted(by_value.items())]
    text = ",".join(f"{n}={'-' if v < 0 else ''}{abs(v):x}" for n, v in kept)
    return f"{kind}{size or 'p'};{text}"


def aliases(names: list[str], spelled: dict[str, set[str]]) -> bool:
    """Are `names`, of one value, spellings of one name: each defined as another, or as a name another
    is defined as (`MB_ICONERROR` and `MB_ICONSTOP` as `MB_ICONHAND`)?"""
    group, grown = {names[0]}, True
    while grown:
        reach = group | {m for g in group for m in spelled[g]}
        more = {n for n in names if n not in group and (n in reach or spelled[n] & reach)}
        group |= more
        grown = bool(more)
    return len(group) == len(names)


def enum_lines(table: Table, funcs: dict, types: dict) -> str:
    """The `enums.z` text: what each function's slots and each record's members are tied to, and the
    value sets they name."""
    entries: dict[str, dict[int, str]] = {}
    for name, ties in table.fn_ties.items():
        kept = {m: t for m, t in ties.items() if any(m & mm for mm in funcs.get(name, {}))}
        if kept:
            entries["f." + name] = kept
    for name in types:
        bodies = {m: table.field_ties.get((name, m), "") for m in (X86, X64, ARM64, NARROW)}
        bodies = {m: b for m, b in bodies.items() if b and any(m & mm for mm in types[name])}
        if bodies:
            entries["r." + name] = bodies
    used = {s for e in entries.values() for b in e.values() for s in re.findall(r"(?:^|[,:])(\w+)", b) if s in table.sets}
    for name in used:
        entries["e." + name] = {15: table.sets[name]}
    return lines(entries)


def lines(table: dict[str, dict[int, str]]) -> str:
    out = []
    for name in sorted(table, key=lambda n: n.encode()):
        merged: dict[str, int] = {}
        for mask, body in table[name].items():
            merged[body] = merged.get(body, 0) | mask
        for body, mask in merged.items():
            out.append(f"{name}={mask:x}{body}\n")
    return "".join(out)


def reachable(funcs: dict, types: dict) -> dict:
    seen: dict[str, dict[int, str]] = {}
    work = re.findall(r"[,*\]!~]?(\w+);", "\n".join(b for v in funcs.values() for b in v.values()))
    while work:
        name = work.pop()
        if name in seen or name not in types:
            continue
        seen[name] = types[name]
        for body in types[name].values():
            work += re.findall(r"(\w+);", body)
    return seen


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--winmd", required=True)
    ap.add_argument("--mingw", required=True)
    ap.add_argument("--clang", default="clang")
    ap.add_argument("--out", default=OUT)
    ap.add_argument("--text")
    args = ap.parse_args()
    files = [Winmd(os.path.join(args.winmd, f"Windows.{part}.winmd")) for part in ("Win32", "Wdk")]
    table = Table(files, spellings.read(args.mingw, args.clang))
    table.known = spellings.names(args.mingw)
    funcs, dropped = functions(table)
    types = reachable(funcs, table.types)
    texts = {"functions": f"={' '.join(libraries())}\n" + lines(funcs), "types": lines(types),
             "enums": enum_lines(table, funcs, types)}
    os.makedirs(args.out, exist_ok=True)
    for name, text in texts.items():
        data = pack(text)
        with open(os.path.join(args.out, f"{name}.z"), "wb") as f:
            f.write(data)
        print(f"{name}: {text.count(chr(10))} lines, {len(text)} bytes, {len(data)} compressed")
    if args.text:
        with open(args.text, "w") as f:
            f.write(texts["functions"] + "\n" + texts["types"] + "\n" + texts["enums"])
    print(f"dropped {len(dropped)}:", *(f"{n} ({why})" for n, why in dropped[:40]), sep="\n  ")
    return 0



def pack(text: str) -> bytes:
    """The table file of `text`: a deflated index, then each deflated block of whole lines. The index
    holds the text's first line where it names no entry, then `<compressed size> <first name>` for each
    block. The lines of one name are in one block."""
    head, lines = [], text.splitlines()
    if lines[0].startswith("="):
        head, lines = [lines[0]], lines[1:]
    blocks, size = [[]], 0
    for line in lines:
        name = line.split("=", 1)[0]
        if size >= BLOCK and name != blocks[-1][-1].split("=", 1)[0]:
            blocks.append([])
            size = 0
        blocks[-1].append(line)
        size += len(line) + 1
    packed = [zlib.compress("".join(f"{line}\n" for line in b).encode("ascii"), 9) for b in blocks]
    index = head + [f"{len(p)} {b[0].split('=', 1)[0]}" for p, b in zip(packed, blocks)]
    return zlib.compress("".join(f"{line}\n" for line in index).encode("ascii"), 9) + b"".join(packed)


def unpack(data: bytes) -> str:
    """The text [`pack`] wrote to `data`."""
    out = []
    while data:
        stream = zlib.decompressobj()
        out.append(stream.decompress(data).decode("ascii"))
        data = stream.unused_data
    head = [line + "\n" for line in out[0].splitlines() if line.startswith("=")]
    return "".join(head + out[1:])


if __name__ == "__main__":
    sys.exit(main())
