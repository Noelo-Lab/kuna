"""Generate the standalone NSO campaign from the CLI's homebrew sources."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile

from . import config

ROOT = config.repo_root() / 'decompiler/crates/kuna-cli/tests/fixtures/nso'
DEFAULT = config.repo_root() / 'decompiler/target/nso-decbench'
BASE = 0x7100000000
OPTS = {'O0': ['-O0'], 'O2': ['-O2'], 'O2-noinline': ['-O2', '-fno-inline']}


def save(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True, allow_nan=False) + '\n')


def preprocessed(source):
    return Path(source).with_suffix('.ii' if source.endswith('.cpp') else '.i')


def signatures(elf):
    """Read concrete functions and the scalar signatures of their abstract origins."""
    def origin(die):
        if 'DW_AT_abstract_origin' in die.attributes:
            return die.get_DIE_from_attribute('DW_AT_abstract_origin')
        return die

    def typename(die):
        target = die.get_DIE_from_attribute('DW_AT_type')
        return target.attributes['DW_AT_name'].value.decode()

    result = {}
    for cu in elf.get_dwarf_info().iter_CUs():
        for die in cu.iter_DIEs():
            if die.tag != 'DW_TAG_subprogram' or 'DW_AT_low_pc' not in die.attributes:
                continue
            abstract = origin(die)
            args = [typename(origin(param)) for param in abstract.iter_children()
                    if param.tag == 'DW_TAG_formal_parameter']
            result[die.attributes['DW_AT_low_pc'].value] = {
                'short': abstract.attributes['DW_AT_name'].value.decode(),
                'return': typename(abstract), 'parameters': args}
    return result


def inventory(elf):
    """Include the startup branch and import stubs, but not data or undefined symbols."""
    entries = [{'addr': elf['e_entry'], 'size': 4, 'raw': '_start'}]
    objects = {}
    for sym in elf.get_section_by_name('.symtab').iter_symbols():
        if sym['st_shndx'] == 'SHN_UNDEF':
            continue
        if sym['st_info']['type'] == 'STT_OBJECT':
            objects[sym.name] = sym['st_value']
        elif sym['st_info']['type'] == 'STT_FUNC':
            entries.append({'addr': sym['st_value'], 'size': sym['st_size'], 'raw': sym.name})
    rels = elf.get_section_by_name('.rela.plt')
    if rels:
        plt = elf.get_section_by_name('.plt')
        if plt['sh_size'] != 32 + 16 * rels.num_relocations():
            raise ValueError('unexpected AArch64 PLT layout')
        symbols = elf.get_section(rels['sh_link'])
        for i, rel in enumerate(rels.iter_relocations()):
            name = symbols.get_symbol(rel['r_info_sym']).name
            entries.append({'addr': plt['sh_addr'] + 32 + 16*i, 'size': 16, 'raw': name, 'import': True})
    return sorted(entries, key=lambda r: r['addr']), objects


def generate(out):
    from elftools.elf.elffile import ELFFile
    fixture = runpy.run_path(str(ROOT / 'generate.py'))
    cases = []
    with tempfile.TemporaryDirectory() as tmp:
        for opt, flags in OPTS.items():
            for source in [*fixture['SOURCES'], 'control.c']:
                stem = Path(source).stem
                directory = out / opt / stem
                directory.mkdir(parents=True, exist_ok=True)
                # ELF treats e_entry == 0 as absent. Use the same nonzero RVA in both twins.
                compile_flags = [*flags, '-g', '-gdwarf-4', '-fdebug-compilation-dir=.']
                if source.endswith(('.c', '.cpp')):
                    compile_flags.extend(['-save-temps=obj', f'-fdebug-prefix-map={tmp}/='])
                linked = fixture['build'](source, Path(tmp), compile_flags, ['--section-start=.text=0x1000'])
                shutil.copyfile(linked, directory / 'original.elf')
                subprocess.run(['llvm-strip', '--strip-all', '-o', directory / 'stripped.elf', linked], check=True)
                with linked.open('rb') as stream:
                    elf = ELFFile(stream)
                    if elf['e_entry'] != 0x1000:
                        raise ValueError('linker did not place the benchmark entry at 0x1000')
                    entries, objects = inventory(elf)
                    if source.endswith(('.c', '.cpp')):
                        snapshot = preprocessed(source)
                        shutil.copyfile(Path(tmp) / snapshot, directory / snapshot)
                        types = signatures(elf)
                        for row in entries:
                            if row['raw'] != '_start' and not row.get('import'):
                                row.update(types[row['addr']])
                    save(directory / 'elf.json', entries)
                    save(directory / 'nso.json', [dict(row, addr=BASE + row['addr']) for row in entries])
                    variants = ['elf', 'nso']
                    (directory / 'raw.nso').write_bytes(fixture['pack'](elf, False))
                    if stem == 'segments':
                        variants.append('compressed')
                        (directory / 'compressed.nso').write_bytes(fixture['pack'](elf, True))
                cases.append(dict(opt=opt, module=stem, source=source, objects=objects, variants=variants))
    save(out / 'cases.json', cases)
    print(f'{len(cases)} linked modules, {sum(len(c["variants"]) for c in cases)} inputs: {out}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=DEFAULT)
    generate(parser.parse_args().out)
