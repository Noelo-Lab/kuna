#!/usr/bin/env python3
"""Generate `seededentry_le32` — a stripped ARM32 ELF holding functions no
oracle names and no flow reaches, one pair in each instruction set.

No cross toolchain is needed; the ELF is assembled here byte by byte. Regenerate
with:

    python3 seededentry_le32.py

Layout (one R|X PT_LOAD at 0x10000, file offset == vma - 0x10000):

  .text @0x10100   SHF_EXECINSTR
      0x10100  _start:       bx lr                        (A32, the ELF entry)
      0x10110  thumb_caller: push {lr}; bl 0x10120; pop {pc}   (Thumb)
      0x10120  thumb_callee: movs r0,#7; bx lr                 (Thumb)
      0x10130  arm_caller:   stmdb sp!,{r11,lr}; bl 0x10140; ldmia sp!,{r11,pc}
      0x10140  arm_callee:   mov r0,#0x2a; bx lr
"""
import os
import struct

BASE = 0x10000
TEXT_VMA = 0x10100
TEXT_END = 0x10148
SHT_PROGBITS, SHT_STRTAB = 1, 3
SHF_ALLOC, SHF_EXECINSTR = 0x2, 0x4


def a32_bl(at, target):
    return struct.pack("<I", 0xEB000000 | (((target - (at + 8)) >> 2) & 0x00FFFFFF))


def t32_bl(at, target):
    offset = (target - (at + 4)) & 0x1FFFFFF
    s = (offset >> 24) & 1
    j1 = (~(offset >> 23) & 1) ^ s
    j2 = (~(offset >> 22) & 1) ^ s
    hi = 0xF000 | (s << 10) | ((offset >> 12) & 0x3FF)
    lo = 0xD000 | (j1 << 13) | (j2 << 11) | ((offset >> 1) & 0x7FF)
    return struct.pack("<HH", hi, lo)


def build_text():
    text = bytearray(TEXT_END - TEXT_VMA)

    def put(vma, blob):
        text[vma - TEXT_VMA:vma - TEXT_VMA + len(blob)] = blob

    put(0x10100, struct.pack("<I", 0xE12FFF1E))
    put(0x10110, struct.pack("<H", 0xB500) + t32_bl(0x10112, 0x10120) + struct.pack("<H", 0xBD00))
    put(0x10120, struct.pack("<HH", 0x2007, 0x4770))
    put(0x10130, struct.pack("<I", 0xE92D4800) + a32_bl(0x10134, 0x10140)
        + struct.pack("<I", 0xE8BD8800))
    put(0x10140, struct.pack("<II", 0xE3A0002A, 0xE12FFF1E))
    return bytes(text)


def main():
    text = build_text()
    shstr = b"\0.text\0.shstrtab\0"
    blob = bytearray(TEXT_VMA - BASE)
    blob += text
    shstr_off = len(blob)
    blob += shstr
    while len(blob) % 4:
        blob.append(0)
    shoff = len(blob)
    sections = [
        (0, 0, 0, 0, 0, 0),
        (1, SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR, TEXT_VMA, TEXT_VMA - BASE, len(text)),
        (7, SHT_STRTAB, 0, 0, shstr_off, len(shstr)),
    ]
    for name, typ, flags, vma, off, size in sections:
        blob += struct.pack("<10I", name, typ, flags, vma, off, size, 0, 0, 4 if vma else 1, 0)
    load_end = TEXT_END - BASE
    phdr = struct.pack("<8I", 1, 0, BASE, BASE, load_end, load_end, 0x5, 0x1000)
    ehdr = struct.pack(
        "<4s5B7x2H5I6H",
        b"\x7fELF", 1, 1, 1, 0, 0,
        2, 40,
        1, TEXT_VMA, 52, shoff, 0x5000200,
        52, 32, 1, 40, len(sections), len(sections) - 1)
    blob[0:52] = ehdr
    blob[52:52 + len(phdr)] = phdr
    out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "seededentry_le32")
    with open(out, "wb") as f:
        f.write(bytes(blob))
    print("wrote %s (%d bytes)" % (out, len(blob)))


if __name__ == "__main__":
    main()
