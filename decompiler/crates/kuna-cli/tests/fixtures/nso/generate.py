#!/usr/bin/env python3
"""Rebuild with Clang/LLD 21.1.8, pyelftools 0.32 and python-lz4 4.4.5.

From this directory, with clang on PATH:
  nix-shell -p llvmPackages_21.lld 'python3.withPackages (p: [ p.lz4 p.pyelftools ])' --run 'python3 generate.py --check'
Omit --check to refresh the modules and the ELF symbol map. No SDK is required.
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile

from elftools.elf.elffile import ELFFile
import lz4.block

ROOT = Path(__file__).resolve().parent
SOURCES = ['minimal.c', 'segments.c', 'dynamic.cpp', 'unwind.c', 'services.S']


def build(source, tmp, flags=('-O2',), link_flags=()):
    obj, elf = tmp / 'module.o', tmp / 'module.elf'
    subprocess.run([
        'clang', '--target=aarch64-none-elf', '-ffreestanding', '-nostdinc',
        *flags, '-fPIC', '-fvisibility=hidden', '-fno-stack-protector',
        '-fno-optimize-sibling-calls', '-fno-exceptions', '-fno-ident',
        '-fasynchronous-unwind-tables' if source == 'unwind.c' else '-fno-unwind-tables',
        '-c', source, '-o', obj,
    ], cwd=ROOT, check=True)
    subprocess.run([
        'ld.lld', '-shared', '-Bsymbolic', '--hash-style=sysv', '--eh-frame-hdr',
        '--no-rosegment', '-z', 'max-page-size=4096', '-T', 'module.ld',
        *link_flags, obj, '-o', elf,
    ], cwd=ROOT, check=True)
    return elf


def pack(elf, compressed):
    loads = [p for p in elf.iter_segments() if p['p_type'] == 'PT_LOAD']
    assert [p['p_flags'] for p in loads] == [5, 4, 6]
    assert elf['e_entry'] == loads[0]['p_vaddr']
    result = bytearray(256)
    struct.pack_into('<4sIII', result, 0, b'NSO0', 0, 0, 0x3f if compressed else 0x38)
    for i, segment in enumerate(loads):
        raw = segment.data()
        block = lz4.block.compress(raw, store_size=False) if compressed else raw
        tail = [256, 0, segment['p_memsz'] - len(raw)][i]
        struct.pack_into('<IIII', result, 16 + 16*i, len(result), segment['p_vaddr'], len(raw), tail)
        struct.pack_into('<I', result, 0x60 + 4*i, len(block))
        result[0xa0 + 32*i:0xc0 + 32*i] = hashlib.sha256(raw).digest()
        result.extend(block)
    for i, name in enumerate(['.dynstr', '.dynsym']):
        section = elf.get_section_by_name(name)
        struct.pack_into('<II', result, 0x90 + 8*i,
                         section['sh_addr'] - loads[1]['p_vaddr'], section['sh_size'])
    return bytes(result)


def generate():
    symbols = {}
    with tempfile.TemporaryDirectory() as tmp:
        for source in SOURCES:
            name = Path(source).stem
            with build(source, Path(tmp)).open('rb') as stream:
                elf = ELFFile(stream)
                symbols[name] = {
                    s.name: s['st_value'] for s in elf.get_section_by_name('.symtab').iter_symbols()
                    if s['st_info']['type'] in ('STT_FUNC', 'STT_OBJECT') and s['st_shndx'] != 'SHN_UNDEF'
                }
                yield name + '.nso', pack(elf, False)
                if name == 'segments':
                    yield 'compressed.nso', pack(elf, True)
        with build('segments.c', Path(tmp), link_flags=('-z', 'pack-relative-relocs')).open('rb') as stream:
            elf = ELFFile(stream)
            relr = elf.get_section_by_name('.relr.dyn')
            assert relr.data() == struct.pack('<Q', symbols['segments']['current'])
            yield 'packed.nso', pack(elf, False)
    yield 'symbols.json', (json.dumps(symbols, indent=2, sort_keys=True) + '\n').encode()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='compare without writing')
    args = parser.parse_args()
    for filename, content in generate():
        path = ROOT / filename
        if args.check:
            if path.read_bytes() != content:
                raise SystemExit(f'{filename} differs from the rebuilt fixture')
        else:
            path.write_bytes(content)
        print(filename, len(content))
