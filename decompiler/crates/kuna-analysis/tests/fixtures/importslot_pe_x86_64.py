#!/usr/bin/env python3
"""Generate a minimal PE32+ whose import slots decode as code that reads rcx.

An import's address-table slot holds the RVA of its hint/name entry until
the loader binds it. Decoded as x86-64, the slot of `terminate` (0x140002000,
RVA 0x2120: `20 21` is `and [rcx],ah`) and of `__std_terminate`
(0x140002018, RVA 0x2130: `30 21` is `xor [rcx],ah`) read rcx, and the
zero bytes after them run into a `c3` placed after each address table.

    0x140001000  terminate        jmp [terminate slot]
    0x140001010  __std_terminate  jmp [__std_terminate slot]
    0x140001020  guarded(int x)   if (x < 0) { __std_terminate(); return 0; }
                                  return x + 1;
    0x140001040  crash(int x)     if (x == 0) terminate(); return x;
                                  (calls the slot directly)
    0x140001060  start            calls guarded(5) and crash(1)
    0x140001080  wndproc          return DefWindowProcW(hwnd, msg, wp, lp);
                                  (its four inputs passed through unchanged)

    python3 importslot_pe_x86_64.py
"""
import os
import struct

IMAGE_BASE = 0x140000000
SECTION_ALIGN = 0x1000
FILE_ALIGN = 0x200
TEXT_RVA = 0x1000
RDATA_RVA = 0x2000

THUNK_TERMINATE = 0x1000
THUNK_STD_TERMINATE = 0x1010
GUARDED = 0x1020
CRASH = 0x1040
START = 0x1060
WNDPROC = 0x1080

IAT_RUNTIME = 0x2000      # terminate, 0; then a c3
IAT_VCRUNTIME = 0x2018    # __std_terminate, 0; then a c3
IAT_USER32 = 0x2030       # DefWindowProcW, 0
ILT_RUNTIME = 0x2040
ILT_VCRUNTIME = 0x2050
ILT_USER32 = 0x2060
IMPORT_DIR = 0x2080       # three descriptors and a null one
NAME_TERMINATE = 0x2120
NAME_STD_TERMINATE = 0x2130
NAME_DEFWINDOWPROCW = 0x2148
DLL_RUNTIME = 0x2160
DLL_VCRUNTIME = 0x2190
DLL_USER32 = 0x21b0


def rel32(here, size, target):
    return struct.pack("<i", target - (here + size))


def build_rdata():
    data = bytearray(0x200)

    def put(rva, raw):
        data[rva - RDATA_RVA:rva - RDATA_RVA + len(raw)] = raw

    put(IAT_RUNTIME, struct.pack("<QQ", NAME_TERMINATE, 0) + b"\xc3")
    put(IAT_VCRUNTIME, struct.pack("<QQ", NAME_STD_TERMINATE, 0) + b"\xc3")
    put(ILT_RUNTIME, struct.pack("<QQ", NAME_TERMINATE, 0))
    put(IAT_USER32, struct.pack("<QQ", NAME_DEFWINDOWPROCW, 0))
    put(ILT_VCRUNTIME, struct.pack("<QQ", NAME_STD_TERMINATE, 0))
    put(ILT_USER32, struct.pack("<QQ", NAME_DEFWINDOWPROCW, 0))
    put(IMPORT_DIR, struct.pack("<IIIII", ILT_RUNTIME, 0, 0, DLL_RUNTIME, IAT_RUNTIME))
    put(IMPORT_DIR + 20, struct.pack("<IIIII", ILT_VCRUNTIME, 0, 0, DLL_VCRUNTIME, IAT_VCRUNTIME))
    put(IMPORT_DIR + 40, struct.pack("<IIIII", ILT_USER32, 0, 0, DLL_USER32, IAT_USER32))
    put(NAME_TERMINATE, struct.pack("<H", 0) + b"terminate\0")
    put(NAME_STD_TERMINATE, struct.pack("<H", 0) + b"__std_terminate\0")
    put(NAME_DEFWINDOWPROCW, struct.pack("<H", 0) + b"DefWindowProcW\0")
    put(DLL_RUNTIME, b"api-ms-win-crt-runtime-l1-1-0.dll\0")
    put(DLL_VCRUNTIME, b"vcruntime140.dll\0")
    put(DLL_USER32, b"user32.dll\0")
    return bytes(data)


def build_text():
    text = bytearray(b"\xcc" * 0x100)

    def put(rva, raw):
        text[rva - TEXT_RVA:rva - TEXT_RVA + len(raw)] = raw

    put(THUNK_TERMINATE, b"\xff\x25" + rel32(THUNK_TERMINATE, 6, IAT_RUNTIME))
    put(THUNK_STD_TERMINATE, b"\xff\x25" + rel32(THUNK_STD_TERMINATE, 6, IAT_VCRUNTIME))

    body = bytearray(b"\x48\x83\xec\x28")                 # sub rsp,0x28
    body += b"\x85\xc9"                                   # test ecx,ecx
    body += b"\x79\x09"                                   # jns ok
    body += b"\xe8" + rel32(GUARDED + len(body), 5, THUNK_STD_TERMINATE)
    body += b"\x31\xc0"                                   # xor eax,eax
    body += b"\xeb\x03"                                   # jmp done
    body += b"\x8d\x41\x01"                               # ok: lea eax,[rcx+1]
    body += b"\x48\x83\xc4\x28"                           # done: add rsp,0x28
    body += b"\xc3"                                       # ret
    put(GUARDED, body)

    body = bytearray(b"\x53")                             # push rbx
    body += b"\x48\x83\xec\x20"                           # sub rsp,0x20
    body += b"\x89\xcb"                                   # mov ebx,ecx
    body += b"\x85\xc9"                                   # test ecx,ecx
    body += b"\x75\x06"                                   # jne skip
    body += b"\xff\x15" + rel32(CRASH + len(body), 6, IAT_RUNTIME)
    body += b"\x89\xd8"                                   # skip: mov eax,ebx
    body += b"\x48\x83\xc4\x20"                           # add rsp,0x20
    body += b"\x5b\xc3"                                   # pop rbx; ret
    put(CRASH, body)

    body = bytearray(b"\x48\x83\xec\x28")                 # sub rsp,0x28
    body += b"\xb9\x05\x00\x00\x00"                       # mov ecx,5
    body += b"\xe8" + rel32(START + len(body), 5, GUARDED)
    body += b"\xb9\x01\x00\x00\x00"                       # mov ecx,1
    body += b"\xe8" + rel32(START + len(body), 5, CRASH)
    body += b"\x48\x83\xc4\x28"                           # add rsp,0x28
    body += b"\xc3"                                       # ret
    put(START, body)

    body = bytearray(b"\x48\x83\xec\x28")                 # sub rsp,0x28
    body += b"\xff\x15" + rel32(WNDPROC + len(body), 6, IAT_USER32)
    body += b"\x48\x83\xc4\x28"                           # add rsp,0x28
    body += b"\xc3"                                       # ret
    put(WNDPROC, body)
    return bytes(text)


def build():
    rdata = build_rdata()
    text = build_text()
    headers_size = FILE_ALIGN

    dos = bytearray(0x40)
    dos[0:2] = b"MZ"
    struct.pack_into("<I", dos, 0x3C, 0x40)
    image = bytearray(dos)
    image += b"PE\0\0"
    image += struct.pack("<HHIIIHH", 0x8664, 2, 0, 0, 0, 240, 0x0022)
    optional = bytearray()
    optional += struct.pack("<HBBIIIII", 0x20B, 14, 0, FILE_ALIGN, FILE_ALIGN, 0, START, TEXT_RVA)
    optional += struct.pack("<Q", IMAGE_BASE)
    optional += struct.pack(
        "<IIHHHHHHIIIIHHQQQQII",
        SECTION_ALIGN, FILE_ALIGN, 6, 0, 0, 0, 6, 0, 0,
        RDATA_RVA + SECTION_ALIGN, headers_size, 0, 3, 0x8160,
        0x100000, 0x1000, 0x100000, 0x1000, 0, 16,
    )
    directories = [(0, 0)] * 16
    directories[1] = (IMPORT_DIR, 80)
    directories[12] = (IAT_RUNTIME, IAT_USER32 + 16 - IAT_RUNTIME)
    for rva, size in directories:
        optional += struct.pack("<II", rva, size)
    assert len(optional) == 240
    image += optional

    def section(name, virtual_size, rva, raw_offset, flags):
        return name.encode().ljust(8, b"\0") + struct.pack(
            "<IIIIIIHHI", virtual_size, rva, FILE_ALIGN, raw_offset, 0, 0, 0, 0, flags
        )

    image += section(".text", len(text), TEXT_RVA, headers_size, 0x60000020)
    image += section(".rdata", len(rdata), RDATA_RVA, headers_size + FILE_ALIGN, 0x40000040)
    image += bytes(headers_size - len(image))
    image += text.ljust(FILE_ALIGN, b"\0")
    image += rdata.ljust(FILE_ALIGN, b"\0")
    return bytes(image)


if __name__ == "__main__":
    output = os.path.join(os.path.dirname(os.path.abspath(__file__)), "importslot_pe_x86_64.exe")
    with open(output, "wb") as fixture:
        fixture.write(build())
    print(f"wrote {output} ({os.path.getsize(output)} bytes)")
