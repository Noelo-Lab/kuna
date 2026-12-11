#!/usr/bin/env python3
"""Generate `interiorflow_pe_i386.exe`: a minimal PE32 whose entry function
dispatches through a jump table that sits in `.text` after its code, the way
MSVC lays a `switch` out, and whose cases call four functions placed after the
table (kuna #2122).

The entry is the only function the image names. A load that skips discovery
for latency knows nothing else, so the entry's extent runs over the table and
the four callees, and `kuna decompile <callee> --addr` called each one interior
to the entry although `kuna functions` lists it. The entry's own flow, through
the table, ends before the first callee.

    00401000  dispatch  mov eax,[esp+4] ; cmp eax,3 ; ja default
                        jmp [eax*4 + table]
                        case<n>: call c<n> ; ret       (n = 0..3)
                        default: call c0..c3 ; xor eax,eax ; ret
              table     4 DWORDs -> case0..case3
    00401070  c0        mov eax,0x10 ; ret
    00401080  c1        mov eax,0x11 ; ret
    00401090  c2        mov eax,0x12 ; ret
    004010a0  c3        mov eax,0x13 ; ret

    python3 interiorflow_pe_i386.py
"""
import os
import struct
import sys

IMAGE_BASE = 0x400000
SECT_ALIGN = 0x1000
FILE_ALIGN = 0x200
TEXT_RVA = 0x1000
TEXT_VA = IMAGE_BASE + TEXT_RVA
CALLEES = [TEXT_VA + 0x70 + 0x10 * n for n in range(4)]


def code():
    out = bytearray()

    def here():
        return TEXT_VA + len(out)

    out += bytes([0x8B, 0x44, 0x24, 0x04])          # mov eax,[esp+4]
    out += bytes([0x83, 0xF8, 0x03])                # cmp eax,3
    ja_at = len(out)
    out += bytes([0x77, 0x00])                      # ja default (patched)
    jmp_at = len(out)
    out += bytes([0xFF, 0x24, 0x85]) + b'\0' * 4    # jmp [eax*4 + table] (patched)
    cases = []
    for target in CALLEES:
        cases.append(here())
        out += bytes([0xE8]) + struct.pack('<i', target - (here() + 5))  # call c<n>
        out += bytes([0xC3])                        # ret
    out[ja_at + 1] = len(out) - (ja_at + 2)
    for target in CALLEES:                          # default: call c0..c3
        out += bytes([0xE8]) + struct.pack('<i', target - (here() + 5))
    out += bytes([0x31, 0xC0, 0xC3])                # xor eax,eax ; ret
    while len(out) % 4:
        out += bytes([0xCC])
    struct.pack_into('<I', out, jmp_at + 3, here())
    for case in cases:
        out += struct.pack('<I', case)
    assert here() <= CALLEES[0], hex(here())
    for n, target in enumerate(CALLEES):
        out += bytes([0xCC]) * (target - here())
        out += bytes([0xB8]) + struct.pack('<I', 0x10 + n) + bytes([0xC3])  # mov eax,0x1n ; ret
    return bytes(out)


def build():
    text = code()
    opt_size = 96 + 16 * 8
    dos = bytearray(0x40)
    dos[0:2] = b'MZ'
    struct.pack_into('<I', dos, 0x3C, 0x40)

    b = bytearray(dos)
    b += b'PE\0\0'
    # IMAGE_FILE_HEADER: i386, one section, EXECUTABLE_IMAGE | 32BIT_MACHINE | RELOCS_STRIPPED.
    b += struct.pack('<HHIIIHH', 0x014C, 1, 0, 0, 0, opt_size, 0x0103)

    opt = bytearray()
    opt += struct.pack('<HBBIIIII', 0x10B, 14, 0, len(text), 0, 0, TEXT_RVA, TEXT_RVA)
    opt += struct.pack('<III', 0, IMAGE_BASE, SECT_ALIGN)   # BaseOfData, ImageBase, SectionAlignment
    opt += struct.pack('<I', FILE_ALIGN)
    opt += struct.pack('<HHHHHHI', 4, 0, 0, 0, 4, 0, 0)     # OS/image/subsystem versions
    opt += struct.pack('<III', TEXT_RVA + SECT_ALIGN, FILE_ALIGN, 0)  # SizeOfImage/Headers/CheckSum
    opt += struct.pack('<HH', 3, 0)                          # Subsystem = CONSOLE
    opt += struct.pack('<IIII', 0x100000, 0x1000, 0x100000, 0x1000)   # stack/heap
    opt += struct.pack('<II', 0, 16)                         # LoaderFlags, NumberOfRvaAndSizes
    opt += b'\0' * (16 * 8)
    assert len(opt) == opt_size
    b += opt

    b += b'.text\0\0\0' + struct.pack(
        '<IIIIIIHHI', len(text), TEXT_RVA, FILE_ALIGN, FILE_ALIGN, 0, 0, 0, 0, 0x60000020)
    b += b'\0' * (FILE_ALIGN - len(b))
    b += text.ljust(FILE_ALIGN, b'\0')
    return bytes(b)


if __name__ == '__main__':
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.abspath(__file__)), 'interiorflow_pe_i386.exe')
    with open(out, 'wb') as fh:
        fh.write(build())
    print('wrote %s (%d bytes)' % (out, os.path.getsize(out)))
