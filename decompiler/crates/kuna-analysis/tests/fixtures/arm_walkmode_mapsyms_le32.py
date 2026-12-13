#!/usr/bin/env python3
"""Generate `arm_walkmode_mapsyms_le32`: mapping symbols state each span's mode.

The Thumb `t_caller` at 0x02000000 ends in `bl t_fail`, a call the walk does not
know never returns, so it falls through into its `$d` pool word 0xE01E, which
reads as a Thumb `b 0x02000048`. That target lies in the A32 `a_func` at
0x02000040 (`$a`), whose loop has a `beq` at 0x02000048 and a `b` at
0x02000054. Regenerate with `python3 arm_walkmode_mapsyms_le32.py`.
"""
from pathlib import Path
import struct

def t_bl(src, dst):
    off = dst - (src + 4)
    s = (off >> 24) & 1
    i1 = (off >> 23) & 1
    i2 = (off >> 22) & 1
    j1 = (~(i1 ^ s)) & 1
    j2 = (~(i2 ^ s)) & 1
    hw1 = 0xF000 | (s << 10) | ((off >> 12) & 0x3FF)
    hw2 = 0xD000 | (j1 << 13) | (j2 << 11) | ((off >> 1) & 0x7FF)
    return struct.pack('<HH', hw1, hw2)

def build(text, base, funcs, maps=(), etype=2, entry=None, be=False, extra_sections=()):
    E = '>' if be else '<'
    strtab = bytearray(b"\0")
    symbols = [bytes(16)]
    def symbol(name, value, size, info, shndx=1):
        strtab.extend(name + b"\0")
        symbols.append(struct.pack(E + "IIIBBH", len(strtab) - len(name) - 1, value, size, info, 0, shndx))
    for name, value in maps:
        symbol(name, value, 0, 0x00)
    first_global = len(symbols)
    for name, value, size in funcs:
        symbol(name, value, size, 0x12)
    names = b"\0.text\0.symtab\0.strtab\0.shstrtab\0"
    contents = bytearray(84)
    sections = [bytes(40)]
    def section(name, data, kind, flags=0, address=0, link=0, info=0, entsize=0):
        contents.extend(bytes((-len(contents)) % 4))
        offset = len(contents)
        contents.extend(data)
        sections.append(struct.pack(E + "10I", names.index(name + b"\0"), kind, flags, address,
                                    offset, len(data), link, info, 4, entsize))
        return len(sections) - 1, offset
    _, text_offset = section(b".text", bytes(text), 1, 6, base)
    section(b".symtab", b"".join(symbols), 2, link=3, info=first_global, entsize=16)
    section(b".strtab", bytes(strtab), 3)
    names_index, _ = section(b".shstrtab", names, 3)
    contents.extend(bytes((-len(contents)) % 4))
    section_offset = len(contents)
    contents.extend(b"".join(sections))
    flags = 0x05000000 | (0x00800000 if be else 0)
    ident = b"\x7fELF\x01" + (b"\x02" if be else b"\x01") + b"\x01" + bytes(9)
    contents[:52] = struct.pack(E + "16sHHIIIIIHHHHHH", ident, etype, 40, 1,
                                base if entry is None else entry, 52, section_offset, flags,
                                52, 32, 1, 40, len(sections), names_index)
    contents[52:84] = struct.pack(E + "8I", 1, text_offset, base, base, len(text), len(text), 5, 4)
    return bytes(contents)

B = 0x02000000
t = bytearray(0x60)
struct.pack_into('<2H', t, 0x00, 0xB508, 0x4801)             # t_caller: push {r3,lr}; ldr r0,[pc,#4]
t[0x04:0x08] = t_bl(B + 0x04, B + 0x20)                       # bl t_fail
struct.pack_into('<2H', t, 0x08, 0xE01E, 0x0000)             # pool word: reads as Thumb b 0x02000048
struct.pack_into('<2H', t, 0x20, 0x2000, 0x4770)             # t_fail: movs r0,#0; bx lr
struct.pack_into('<8I', t, 0x40,
                 0xE3A02000,  # a_func: mov r2,#0
                 0xE3500000,  # loop: cmp r0,#0
                 0x0A000002,  # beq done (0x02000058)
                 0xE2400001,  # sub r0,r0,#1
                 0xE2822001,  # add r2,r2,#1
                 0xEAFFFFFA,  # b loop (0x02000044)
                 0xE1A00002,  # done: mov r0,r2
                 0xE12FFF1E)  # bx lr
maps = [(b"$t", B), (b"$d", B + 0x08), (b"$t", B + 0x20), (b"$a", B + 0x40)]
funcs = [(b"t_caller", B + 1, 0x0C), (b"t_fail", B + 0x21, 4), (b"a_func", B + 0x40, 0x20)]
open(Path(__file__).parent / 'arm_walkmode_mapsyms_le32', 'wb').write(build(t, B, funcs, maps, entry=B + 1))
