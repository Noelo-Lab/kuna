#!/usr/bin/env python3
"""Generate `interiorseh_pe_i386.dll`: a minimal PE32 DLL whose two exported
functions each place an `__except` block after their `ret`, where only the
exception frame's scope table reaches it (kuna #2122).

`SehInline` installs its frame itself, as clang-cl lays out SEH (a store to
`fs:[0]` in the body). `SehHelper` installs it through a prologue helper, as
MSVC calls `__SEH_prolog4`. No jump in either function reaches the `__except`
block, so a selection there is interior to the function only on the frame's
authority.

    10001000  SehInline   prologue ; mov fs:[0],ecx ; body ; ret 4
              except1     mov esp,[ebp-0x18] ; add ebp,0xc ; mov eax,-1 ; jmp cont1
    10001060  SehHelper   push 0x10 ; push scope2 ; call seh_prolog4 ; body
                          call seh_epilog4 ; ret 4
              except2     mov esp,[ebp-0x18] ; mov eax,-1 ; jmp cont2
    100010a0  seh_prolog4 (straight-line; mov fs:[0],eax ; ret)
    100010e0  seh_epilog4 (mov fs:[0],ecx ; ... ; ret)
    10002000  .rdata      scope tables, export directory

    python3 interiorseh_pe_i386.py
"""
import os
import struct
import sys

IMAGE_BASE = 0x10000000
SECT_ALIGN = 0x1000
FILE_ALIGN = 0x200
TEXT_RVA = 0x1000
RDATA_RVA = 0x2000
TEXT_VA = IMAGE_BASE + TEXT_RVA
RDATA_VA = IMAGE_BASE + RDATA_RVA
SEH_INLINE = TEXT_VA
SEH_HELPER = TEXT_VA + 0x60
PROLOG = TEXT_VA + 0xA0
EPILOG = TEXT_VA + 0xE0
SCOPE1 = RDATA_VA
SCOPE2 = RDATA_VA + 0x10


class Code:
    def __init__(self, base):
        self.base = base
        self.out = bytearray()

    def here(self):
        return self.base + len(self.out)

    def emit(self, *chunks):
        for chunk in chunks:
            self.out += bytes(chunk)

    def rel32(self, opcode, target):
        self.emit([opcode], struct.pack('<i', target - (self.here() + 5)))

    def pad_to(self, va):
        assert self.here() <= va, (hex(self.here()), hex(va))
        self.out += b'\xCC' * (va - self.here())


def text():
    c = Code(TEXT_VA)
    labels = {}

    # SehInline: clang-cl i686 /O2 SEH, the frame installed in the body.
    c.emit([0x55], [0x89, 0xE5], [0x53, 0x57, 0x56], [0x83, 0xEC, 0x20])
    c.emit([0xC7, 0x45, 0xF0], struct.pack('<i', -1))           # mov [ebp-0x10],-1
    c.emit([0xC7, 0x45, 0xEC], struct.pack('<I', SCOPE1))       # mov [ebp-0x14],scope1
    c.emit([0x8D, 0x4D, 0xE4])                                  # lea ecx,[ebp-0x1c]
    c.emit([0x64, 0x8B, 0x15], struct.pack('<I', 0))            # mov edx,fs:[0]
    c.emit([0x89, 0x55, 0xE4])                                  # mov [ebp-0x1c],edx
    c.emit([0x64, 0x89, 0x0D], struct.pack('<I', 0))            # mov fs:[0],ecx
    c.emit([0xC7, 0x45, 0xF0], struct.pack('<i', 0))            # mov [ebp-0x10],0
    c.emit([0x8B, 0x45, 0x08])                                  # mov eax,[ebp+8]
    labels['cont1'] = c.here()
    c.emit([0x8B, 0x4D, 0xE4])                                  # mov ecx,[ebp-0x1c]
    c.emit([0x64, 0x89, 0x0D], struct.pack('<I', 0))            # mov fs:[0],ecx
    c.emit([0x83, 0xC4, 0x20], [0x5E, 0x5F, 0x5B, 0x5D])
    c.emit([0xC2, 0x04, 0x00])                                  # ret 4
    labels['except1'] = c.here()
    c.emit([0x8B, 0x65, 0xE8])                                  # mov esp,[ebp-0x18]
    c.emit([0x83, 0xC5, 0x0C])                                  # add ebp,0xc
    c.emit([0xB8], struct.pack('<i', -1))                       # mov eax,-1
    c.emit([0xEB, (labels['cont1'] - (c.here() + 2)) & 0xFF])  # jmp cont1
    c.pad_to(SEH_HELPER)

    # SehHelper: MSVC /O2 SEH, the frame installed by __SEH_prolog4.
    c.emit([0x6A, 0x10])                                        # push 0x10
    c.emit([0x68], struct.pack('<I', SCOPE2))                   # push scope2
    c.rel32(0xE8, PROLOG)                                       # call seh_prolog4
    c.emit([0xC7, 0x45, 0xFC], struct.pack('<i', 0))            # mov [ebp-4],0
    c.emit([0x8B, 0x45, 0x08])                                  # mov eax,[ebp+8]
    labels['cont2'] = c.here()
    c.emit([0xC7, 0x45, 0xFC], struct.pack('<i', -2))           # mov [ebp-4],-2
    c.rel32(0xE8, EPILOG)                                       # call seh_epilog4
    c.emit([0xC2, 0x04, 0x00])                                  # ret 4
    labels['except2'] = c.here()
    c.emit([0x8B, 0x65, 0xE8])                                  # mov esp,[ebp-0x18]
    c.emit([0xB8], struct.pack('<i', -1))                       # mov eax,-1
    c.emit([0xEB, (labels['cont2'] - (c.here() + 2)) & 0xFF])  # jmp cont2
    c.pad_to(PROLOG)

    # seh_prolog4: the shape of MSVC's __SEH_prolog4, without the cookie.
    c.emit([0x68], struct.pack('<I', 0))                        # push handler
    c.emit([0x64, 0xFF, 0x35], struct.pack('<I', 0))            # push fs:[0]
    c.emit([0x8B, 0x44, 0x24, 0x10])                            # mov eax,[esp+0x10]
    c.emit([0x89, 0x6C, 0x24, 0x10])                            # mov [esp+0x10],ebp
    c.emit([0x8D, 0x6C, 0x24, 0x10])                            # lea ebp,[esp+0x10]
    c.emit([0x2B, 0xE0])                                        # sub esp,eax
    c.emit([0x53, 0x56, 0x57])                                  # push ebx/esi/edi
    c.emit([0x89, 0x65, 0xE8])                                  # mov [ebp-0x18],esp
    c.emit([0xFF, 0x75, 0xF8])                                  # push [ebp-8]
    c.emit([0x8B, 0x45, 0xFC])                                  # mov eax,[ebp-4]
    c.emit([0xC7, 0x45, 0xFC], struct.pack('<i', -2))           # mov [ebp-4],-2
    c.emit([0x89, 0x45, 0xF8])                                  # mov [ebp-8],eax
    c.emit([0x8D, 0x45, 0xF0])                                  # lea eax,[ebp-0x10]
    c.emit([0x64, 0xA3], struct.pack('<I', 0))                  # mov fs:[0],eax
    c.emit([0xC3])                                              # ret
    c.pad_to(EPILOG)

    # seh_epilog4.
    c.emit([0x8B, 0x4D, 0xF0])                                  # mov ecx,[ebp-0x10]
    c.emit([0x64, 0x89, 0x0D], struct.pack('<I', 0))            # mov fs:[0],ecx
    c.emit([0x59], [0x5F, 0x5E, 0x5B])                          # pop ecx/edi/esi/ebx
    c.emit([0x8B, 0xE5], [0x5D], [0x51], [0xC3])                # mov esp,ebp ; pop ebp ; push ecx ; ret
    return bytes(c.out), labels


def rdata(labels):
    out = bytearray()
    # scope1 (__except_handler3): enclosing, filter, handler.
    out += struct.pack('<iII', -1, 0, labels['except1'])
    out += b'\0' * (SCOPE2 - RDATA_VA - len(out))
    # scope2 (__except_handler4): cookie offsets, then enclosing, filter, handler.
    out += struct.pack('<iIiI', -2, 0, -0x2C, 0)
    out += struct.pack('<iII', -2, 0, labels['except2'])
    while len(out) % 4:
        out += b'\0'
    # Export directory: SehHelper, SehInline (sorted names).
    export_rva = RDATA_RVA + len(out)
    names = [b'SehHelper', b'SehInline']
    funcs = [SEH_HELPER - IMAGE_BASE, SEH_INLINE - IMAGE_BASE]
    funcs_off = 40
    names_off = funcs_off + 4 * len(funcs)
    ords_off = names_off + 4 * len(names)
    strings_off = ords_off + 2 * len(names)
    strings = bytearray(b'interiorseh.dll\0')
    name_rvas = []
    for name in names:
        name_rvas.append(export_rva + strings_off + len(strings))
        strings += name + b'\0'
    exports = bytearray(struct.pack(
        '<IIHHIIIIIII', 0, 0, 0, 0, export_rva + strings_off, 1, len(funcs), len(names),
        export_rva + funcs_off, export_rva + names_off, export_rva + ords_off))
    for rva in funcs:
        exports += struct.pack('<I', rva)
    for rva in name_rvas:
        exports += struct.pack('<I', rva)
    for n in range(len(names)):
        exports += struct.pack('<H', n)
    exports += strings
    out += exports
    return bytes(out), (export_rva, len(exports))


def build():
    code, labels = text()
    data, export = rdata(labels)
    opt_size = 96 + 16 * 8
    dos = bytearray(0x40)
    dos[0:2] = b'MZ'
    struct.pack_into('<I', dos, 0x3C, 0x40)

    b = bytearray(dos)
    b += b'PE\0\0'
    # IMAGE_FILE_HEADER: i386, two sections, EXECUTABLE_IMAGE | RELOCS_STRIPPED | 32BIT_MACHINE | DLL.
    b += struct.pack('<HHIIIHH', 0x014C, 2, 0, 0, 0, opt_size, 0x2103)

    opt = bytearray()
    opt += struct.pack('<HBBIIIII', 0x10B, 14, 0, len(code), len(data), 0, 0, TEXT_RVA)
    opt += struct.pack('<III', RDATA_RVA, IMAGE_BASE, SECT_ALIGN)  # BaseOfData, ImageBase, SectionAlignment
    opt += struct.pack('<I', FILE_ALIGN)
    opt += struct.pack('<HHHHHHI', 4, 0, 0, 0, 4, 0, 0)     # OS/image/subsystem versions
    opt += struct.pack('<III', RDATA_RVA + SECT_ALIGN, FILE_ALIGN, 0)  # SizeOfImage/Headers/CheckSum
    opt += struct.pack('<HH', 2, 0)                          # Subsystem = GUI
    opt += struct.pack('<IIII', 0x100000, 0x1000, 0x100000, 0x1000)   # stack/heap
    opt += struct.pack('<II', 0, 16)                         # LoaderFlags, NumberOfRvaAndSizes
    dirs = bytearray(16 * 8)
    struct.pack_into('<II', dirs, 0, *export)
    opt += dirs
    assert len(opt) == opt_size
    b += opt

    b += b'.text\0\0\0' + struct.pack(
        '<IIIIIIHHI', len(code), TEXT_RVA, FILE_ALIGN, FILE_ALIGN, 0, 0, 0, 0, 0x60000020)
    b += b'.rdata\0\0' + struct.pack(
        '<IIIIIIHHI', len(data), RDATA_RVA, FILE_ALIGN, 2 * FILE_ALIGN, 0, 0, 0, 0, 0x40000040)
    b += b'\0' * (FILE_ALIGN - len(b))
    b += code.ljust(FILE_ALIGN, b'\0')
    b += data.ljust(FILE_ALIGN, b'\0')
    return bytes(b), labels


if __name__ == '__main__':
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(os.path.abspath(__file__)), 'interiorseh_pe_i386.dll')
    image, labels = build()
    with open(out, 'wb') as fh:
        fh.write(image)
    print('wrote %s (%d bytes); %s' % (
        out, os.path.getsize(out), ', '.join('%s=%#x' % kv for kv in sorted(labels.items()))))
