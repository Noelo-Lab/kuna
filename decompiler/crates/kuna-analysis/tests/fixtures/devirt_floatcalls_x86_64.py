#!/usr/bin/env python3
import random
import struct
from pathlib import Path

BASE, TEXT, VM, BYTECODE = 0x140000000, 0x1000, 0x2000, 0x180
LEA_R10_RIP, MOVZX_R11D_BYTE_R10, JUMP_NEXT = b"\x4c\x8d\x15", b"\x45\x0f\xb6\x1a", b"\xeb\x00"
ENTER, LEAVE = bytes.fromhex("4883ec28"), "4883c428c3"
SET_EAX_5, CALL_RAX, CALL_RCX, CALL_RDX = "b805000000", "ffd0", "ffd1", "ffd2"
SAVE_XMM1, CLEAR_XMM1, RELOAD_XMM1 = "0f114c2410", "0f57c9", "0f104c2410"
RETURN_1_IF_EAX_IS_5_ELSE_2 = "83f805750a" + "b801000000" + LEAVE + "b802000000" + LEAVE
BODIES = [
    SET_EAX_5 + "660f6ec8" + CALL_RCX + "660f7ec8" + RETURN_1_IF_EAX_IS_5_ELSE_2,
    SET_EAX_5 + "660f6ef0" + CALL_RCX + "660f7ef0" + RETURN_1_IF_EAX_IS_5_ELSE_2,
    "f30f1001" + CALL_RDX + LEAVE,
    SAVE_XMM1 + CLEAR_XMM1 + RELOAD_XMM1 + "4889c8" + "31c9" + "ba07000000" + CALL_RAX + LEAVE,
]


def section(name, rva, size, raw):
    return struct.pack("<8sIIIIIIHHI", name, size, rva, 0x200, raw, 0, 0, 0, 0, 0x60000020)


def image():
    text, vm = bytearray(b"\xcc" * 0x200), bytearray(b"\xcc" * 0x100)
    vm += random.Random(7681).randbytes(0x100)
    for i, body in enumerate(BODIES):
        stub, target = 0x10 * i, 0x40 * i
        jump_end = stub + len(ENTER) + 5
        text[stub:jump_end] = ENTER + b"\xe9" + struct.pack("<i", VM + target - (TEXT + jump_end))
        fetch = LEA_R10_RIP + struct.pack("<i", BYTECODE - (target + 7)) + MOVZX_R11D_BYTE_R10 + JUMP_NEXT
        code = fetch + bytes.fromhex(body)
        vm[target:target + len(code)] = code
    dos = b"MZ".ljust(0x3c, b"\0") + struct.pack("<I", 0x40)
    coff = b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 2, 0, 0, 0, 0xf0, 0x22)
    optional = struct.pack("<HBBIIIII", 0x20b, 0, 0, 0x400, 0, 0, TEXT, TEXT)
    optional += struct.pack("<QIIHHHHHHIIIIHH", BASE, 0x1000, 0x200, 6, 0, 0, 0, 6, 0, 0, 0x12000, 0x200, 0, 3, 0)
    optional += struct.pack("<QQQQII", 0x100000, 0x1000, 0x100000, 0x1000, 0, 16) + bytes(16 * 8)
    sections = section(b".text", TEXT, 0x1000, 0x200) + section(b".vmp0", VM, 0x10000, 0x400)
    return (dos + coff + optional + sections).ljust(0x200, b"\0") + text + vm


Path(__file__).with_suffix(".exe").write_bytes(image())
