"""Read the ECMA-335 metadata tables of a `.winmd` file (II.22-II.24), read-only.

Covers what a Win32 metadata file uses: the tables below, their string, GUID and
blob heaps, type signatures and fixed custom-attribute arguments.
"""

from __future__ import annotations

import struct

# Column kinds: an int is a fixed width, a str names a heap, a table or a coded index.
_CODED = {
    "TypeDefOrRef": (2, ["TypeDef", "TypeRef", "TypeSpec"]),
    "HasConstant": (2, ["Field", "Param", "Property"]),
    "HasCustomAttribute": (5, [
        "MethodDef", "Field", "TypeRef", "TypeDef", "Param", "InterfaceImpl", "MemberRef", "Module",
        "DeclSecurity", "Property", "Event", "StandAloneSig", "ModuleRef", "TypeSpec", "Assembly",
        "AssemblyRef", "File", "ExportedType", "ManifestResource", "GenericParam", "GenericParamConstraint",
        "MethodSpec"]),
    "HasFieldMarshal": (1, ["Field", "Param"]),
    "HasDeclSecurity": (2, ["TypeDef", "MethodDef", "Assembly"]),
    "MemberRefParent": (3, ["TypeDef", "TypeRef", "ModuleRef", "MethodDef", "TypeSpec"]),
    "HasSemantics": (1, ["Event", "Property"]),
    "MethodDefOrRef": (1, ["MethodDef", "MemberRef"]),
    "MemberForwarded": (1, ["Field", "MethodDef"]),
    "Implementation": (2, ["File", "AssemblyRef", "ExportedType"]),
    "CustomAttributeType": (3, ["_0", "_1", "MethodDef", "MemberRef", "_4"]),
    "ResolutionScope": (2, ["Module", "ModuleRef", "AssemblyRef", "TypeRef"]),
    "TypeOrMethodDef": (1, ["TypeDef", "MethodDef"]),
}

_TABLES = {
    0x00: ("Module", [2, "#S", "#G", "#G", "#G"]),
    0x01: ("TypeRef", ["ResolutionScope", "#S", "#S"]),
    0x02: ("TypeDef", [4, "#S", "#S", "TypeDefOrRef", "Field", "MethodDef"]),
    0x04: ("Field", [2, "#S", "#B"]),
    0x06: ("MethodDef", [4, 2, 2, "#S", "#B", "Param"]),
    0x08: ("Param", [2, 2, "#S"]),
    0x09: ("InterfaceImpl", ["TypeDef", "TypeDefOrRef"]),
    0x0A: ("MemberRef", ["MemberRefParent", "#S", "#B"]),
    0x0B: ("Constant", [2, "HasConstant", "#B"]),
    0x0C: ("CustomAttribute", ["HasCustomAttribute", "CustomAttributeType", "#B"]),
    0x0D: ("FieldMarshal", ["HasFieldMarshal", "#B"]),
    0x0E: ("DeclSecurity", [2, "HasDeclSecurity", "#B"]),
    0x0F: ("ClassLayout", [2, 4, "TypeDef"]),
    0x10: ("FieldLayout", [4, "Field"]),
    0x11: ("StandAloneSig", ["#B"]),
    0x12: ("EventMap", ["TypeDef", "Event"]),
    0x14: ("Event", [2, "#S", "TypeDefOrRef"]),
    0x15: ("PropertyMap", ["TypeDef", "Property"]),
    0x17: ("Property", [2, "#S", "#B"]),
    0x18: ("MethodSemantics", [2, "MethodDef", "HasSemantics"]),
    0x19: ("MethodImpl", ["TypeDef", "MethodDefOrRef", "MethodDefOrRef"]),
    0x1A: ("ModuleRef", ["#S"]),
    0x1B: ("TypeSpec", ["#B"]),
    0x1C: ("ImplMap", [2, "MemberForwarded", "#S", "ModuleRef"]),
    0x1D: ("FieldRVA", [4, "Field"]),
    0x20: ("Assembly", [4, 2, 2, 2, 2, 4, "#B", "#S", "#S"]),
    0x23: ("AssemblyRef", [2, 2, 2, 2, 4, "#B", "#S", "#S", "#B"]),
    0x26: ("File", [4, "#S", "#B"]),
    0x27: ("ExportedType", [4, 4, "#S", "#S", "Implementation"]),
    0x28: ("ManifestResource", [4, 4, "#S", "Implementation"]),
    0x29: ("NestedClass", ["TypeDef", "TypeDef"]),
    0x2A: ("GenericParam", [2, 2, "TypeOrMethodDef", "#S"]),
    0x2B: ("MethodSpec", ["MethodDefOrRef", "#B"]),
    0x2C: ("GenericParamConstraint", ["GenericParam", "TypeDefOrRef"]),
}

# Element types of a signature blob (II.23.1.16).
PRIMITIVES = {
    0x01: "void", 0x02: "bool", 0x03: "wchar", 0x04: "i1", 0x05: "u1", 0x06: "i2", 0x07: "u2", 0x08: "i4",
    0x09: "u4", 0x0A: "i8", 0x0B: "u8", 0x0C: "r4", 0x0D: "r8", 0x0E: "string", 0x18: "iptr", 0x19: "uptr",
    0x1C: "object",
}


class Blob:
    """A cursor over one blob."""

    def __init__(self, data: bytes):
        self.data, self.pos = data, 0

    def u8(self) -> int:
        self.pos += 1
        return self.data[self.pos - 1]

    def take(self, n: int) -> bytes:
        self.pos += n
        return self.data[self.pos - n:self.pos]

    def compressed(self) -> int:
        b = self.u8()
        if b & 0x80 == 0:
            return b
        if b & 0xC0 == 0x80:
            return (b & 0x3F) << 8 | self.u8()
        return (b & 0x1F) << 24 | self.u8() << 16 | self.u8() << 8 | self.u8()

    def string(self) -> str | None:
        if self.data[self.pos] == 0xFF:
            self.pos += 1
            return None
        return self.take(self.compressed()).decode("utf-8")


class Winmd:
    """The decoded tables: `rows[table]` is a list of tuples, 0-based."""

    def __init__(self, path: str):
        with open(path, "rb") as f:
            data = f.read()
        root = self._metadata_root(data)
        version_len = struct.unpack_from("<I", data, root + 12)[0]
        pos = root + 16 + version_len + 2
        (count,) = struct.unpack_from("<H", data, pos)
        pos += 2
        streams = {}
        for _ in range(count):
            off, size = struct.unpack_from("<II", data, pos)
            end = data.index(b"\0", pos + 8)
            name = data[pos + 8:end].decode()
            pos = pos + 8 + ((end - pos - 8) // 4 + 1) * 4
            streams[name] = data[root + off:root + off + size]
        self._strings = streams["#Strings"]
        self._blobs = streams["#Blob"]
        self._string_cache: dict[int, str] = {}
        self.rows: dict[str, list[tuple]] = {name: [] for name, _ in _TABLES.values()}
        self._read_tables(streams["#~"])

    @staticmethod
    def _metadata_root(data: bytes) -> int:
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        sections, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
        opt = pe + 24
        dirs = opt + (112 if struct.unpack_from("<H", data, opt)[0] == 0x20B else 96)
        cli_rva = struct.unpack_from("<I", data, dirs + 14 * 8)[0]

        def offset(rva: int) -> int:
            for i in range(sections):
                s = opt + opt_size + i * 40
                vsize, va, rawsize, raw = struct.unpack_from("<IIII", data, s + 8)
                if va <= rva < va + max(vsize, rawsize):
                    return rva - va + raw
            raise ValueError(f"rva {rva:#x} is in no section")

        return offset(struct.unpack_from("<I", data, offset(cli_rva) + 8)[0])

    def string(self, off: int) -> str:
        if off not in self._string_cache:
            self._string_cache[off] = self._strings[off:self._strings.index(b"\0", off)].decode("utf-8")
        return self._string_cache[off]

    def blob(self, off: int) -> Blob:
        b = Blob(self._blobs[off:off + 4])
        size = b.compressed()
        return Blob(self._blobs[off + b.pos:off + b.pos + size])

    def _read_tables(self, data: bytes) -> None:
        heaps = data[6]
        (valid,) = struct.unpack_from("<Q", data, 8)
        pos, counts = 24, {}
        for i in range(64):
            if valid >> i & 1:
                counts[_TABLES[i][0]] = struct.unpack_from("<I", data, pos)[0]
                pos += 4

        def width(col) -> int:
            if isinstance(col, int):
                return col
            if col.startswith("#"):
                return 4 if heaps & {"#S": 1, "#G": 2, "#B": 4}[col] else 2
            if col in _CODED:
                bits, names = _CODED[col]
                return 4 if max(counts.get(n, 0) for n in names) >= 1 << (16 - bits) else 2
            return 4 if counts.get(col, 0) >= 1 << 16 else 2

        for i in range(64):
            if not valid >> i & 1:
                continue
            name, cols = _TABLES[i]
            fmt = "<" + "".join({2: "H", 4: "I"}[width(c)] for c in cols)
            size = struct.calcsize(fmt)
            raw = data[pos:pos + size * counts[name]]
            pos += len(raw)
            self.rows[name] = [self._row(cols, r) for r in struct.iter_unpack(fmt, raw)]

    def _row(self, cols, values) -> tuple:
        out = []
        for col, v in zip(cols, values):
            if col == "#S":
                out.append(self.string(v))
            elif isinstance(col, str) and col in _CODED:
                bits, names = _CODED[col]
                out.append((names[v & (1 << bits) - 1], (v >> bits) - 1))
            elif isinstance(col, str) and not col.startswith("#"):
                out.append(v - 1)
            else:
                out.append(v)
        return tuple(out)

    def span(self, table: str, row: int, col: int, child: str) -> range:
        """The run of `child` rows owned by `table[row]`, whose column `col` starts it."""
        rows = self.rows[table]
        end = rows[row + 1][col] if row + 1 < len(rows) else len(self.rows[child])
        return range(rows[row][col], end)

    def type_name(self, coded: tuple[str, int]) -> tuple[str, str]:
        """The (namespace, name) a TypeDefOrRef index names."""
        table, row = coded
        if table == "TypeDef":
            return self.rows["TypeDef"][row][2], self.rows["TypeDef"][row][1]
        if table == "TypeRef":
            return self.rows["TypeRef"][row][2], self.rows["TypeRef"][row][1]
        raise ValueError(f"unexpected {table}")

    def signature_type(self, b: Blob):
        """One type: a primitive name, ("ptr", T), ("array", T, n) or ("named", table, row)."""
        t = b.u8()
        while t in (0x1F, 0x20):  # modreq/modopt
            b.compressed()
            t = b.u8()
        if t in PRIMITIVES:
            return PRIMITIVES[t]
        if t in (0x0F, 0x10):  # ptr, byref
            return ("ptr", self.signature_type(b))
        if t in (0x11, 0x12):  # valuetype, class
            v = b.compressed()
            return ("named", _CODED["TypeDefOrRef"][1][v & 3], (v >> 2) - 1)
        if t == 0x14:  # array: type rank numsizes sizes numlobounds lobounds
            element, rank = self.signature_type(b), b.compressed()
            sizes = [b.compressed() for _ in range(b.compressed())]
            for _ in range(b.compressed()):
                b.compressed()
            if rank != 1 or len(sizes) != 1:
                raise ValueError("an array of more than one dimension")
            return ("array", element, sizes[0])
        if t == 0x1D:  # szarray
            return ("ptr", self.signature_type(b))
        raise ValueError(f"unexpected element type {t:#x}")

    def method_signature(self, blob: int):
        """(calling convention byte, return type, parameter types)."""
        b = self.blob(blob)
        conv, count = b.u8(), b.compressed()
        ret = self.signature_type(b)
        params = []
        for _ in range(count):
            if b.data[b.pos] == 0x41:  # sentinel
                break
            params.append(self.signature_type(b))
        return conv, ret, params

    def attributes(self) -> dict[tuple[str, int], list[tuple[str, int]]]:
        """Custom attributes by owner: (attribute type name, value blob)."""
        out: dict[tuple[str, int], list[tuple[str, int]]] = {}
        for owner, ctor, blob in self.rows["CustomAttribute"]:
            table, row = ctor
            if table == "MemberRef":
                name = self.type_name(self.rows["MemberRef"][row][0])[1]
            else:
                name = self._owner_of_method(row)
            out.setdefault(owner, []).append((name, blob))
        return out

    def _owner_of_method(self, method: int) -> str:
        if not hasattr(self, "_method_owner"):
            self._method_owner = {}
            for t in range(len(self.rows["TypeDef"])):
                for m in self.span("TypeDef", t, 5, "MethodDef"):
                    self._method_owner[m] = self.rows["TypeDef"][t][1]
        return self._method_owner[method]
