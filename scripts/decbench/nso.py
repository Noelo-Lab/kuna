"""Score the homebrew corpus without modifying the upstream leaderboard."""
import argparse
from collections import Counter
from functools import lru_cache
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from . import config, entryscore, rescore
from .nso_corpus import BASE, DEFAULT, preprocessed, save

IMAGES = {'elf': 'stripped.elf', 'nso': 'raw.nso', 'compressed': 'compressed.nso'}
SDK = {'nnMain': 'nnMain', '_ZN2nn7fixture5twiceEj': 'nn::fixture::twice',
       '_ZN2nn7fixture9transformEj': 'nn::fixture::transform'}
SERVICES = {
    'heap': ('svcSetHeapSize', '1,size', [('out', 1)]),
    'event': ('svcCreateEvent', '0x45', [('server', 1), ('client', 2)]),
    'query': ('svcQueryMemory', '6,info,addr', [('page', 1)]),
}


def invoke(command, image, *args):
    result = subprocess.run([config.kuna_bin(), command, str(image), '--json', *args],
                            capture_output=True, text=True, timeout=45)
    return parse_output(command, image, result)


def parse_output(command, image, result):
    try:
        payload = json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f'{command} {image}: invalid JSON: {result.stderr[-600:]}') from exc
    if result.returncode:
        rows = payload.get('functions') if isinstance(payload, dict) else None
        if not (command == 'decompile-all' and result.returncode == 1 and isinstance(rows, list)
                and rows and all(isinstance(f, dict) and isinstance(f.get('address'), int)
                                 and f.get('error') and not f.get('code') for f in rows)):
            raise RuntimeError(f'{command} {image}: {result.stderr[-600:]}')
    return payload


def service_scores(symbol, name, code):
    expected, args, outputs = SERVICES[symbol]
    body = re.sub(r'\s+', '', re.sub(r'//[^\n]*|/\*.*?\*/', '', code, flags=re.S))
    if not body:
        return {'name': name == expected, 'arguments': None, 'outputs': None}
    call = re.search(r'(\w+)=CallSupervisor\(([^)]*)\);', body)
    if not call or body.count('CallSupervisor(') != 1:
        return {'name': name == expected, 'arguments': False, 'outputs': False}
    stores = ''.join(rf'\*{ptr}=(?:\([^)]*\))?svc_result\({call[1]},{index}\);'
                     for ptr, index in outputs)
    return {'name': name == expected, 'arguments': call[2] == args,
            'outputs': body.count('svc_result(') == len(outputs)
                       and bool(re.fullmatch(stores + rf'return{call[1]};\}}?', body[call.end():]))}


def signature(code, name, expected):
    """Exact signedness, scalar type and order; independent of variable naming."""
    if not code:
        return {'return': None, 'parameters': None}
    match = re.search(rf'^([\w *]+?)\s+{re.escape(name)}\(([^)]*)\)', code, re.M)
    if not match:
        return {'return': False, 'parameters': False}
    def canonical(t):
        return 'unsigned int' if t.strip() == 'unsigned' else t.strip()
    args = [] if match[2] in ('', 'void') else match[2].split(',')
    types = [canonical(re.sub(r'\s+\w+$', '', arg.strip())) for arg in args]
    return {'return': canonical(match[1]) == expected['return'],
            'parameters': types == expected['parameters']}


@lru_cache(maxsize=None)
def source_graphs(path):
    from decbench.utils.cfg import extract_cfgs_from_source
    if path.name != 'dynamic.ii':
        return extract_cfgs_from_source(path, raise_on_error=True)
    # The C frontend misses namespace-scoped definitions. Both fixture bodies
    # are C expressions; remove only the surrounding C++ linkage and scopes.
    text = path.read_text().replace('namespace nn {\nnamespace fixture {\n', '')
    text = text.replace('\n}\n}\n\nextern "C" ', '\n\n').replace('nn::fixture::', '')
    with tempfile.TemporaryDirectory() as tmp:
        c = Path(tmp) / 'dynamic.c'
        c.write_text(text)
        return extract_cfgs_from_source(c, raise_on_error=True)


def decompilation(directory, names, records):
    from decbench.decompilers.raw.kuna_raw import RawKunaDecompiler
    from decbench.models.decompilation import DecompilationResult, DecompilerMetadata
    adapter = RawKunaDecompiler()
    functions = {}
    for addr, name in names.items():
        row = records.get(addr)
        if not row or not row.get('code'):
            continue
        # The pinned adapter uses the original record VMA to rebase all evidence.
        fn = adapter._build_function(row, name, addr)
        own = row['name']
        if own != name:
            fn.decompiled_code = re.sub(rf'\b{re.escape(own)}\b', name, fn.decompiled_code)
        functions[name] = fn
    return DecompilationResult(binary_path=directory / 'original.elf', binary_name='original',
                               decompiler=DecompilerMetadata(decompiler_name='kuna'), functions=functions)


def language_scores(directory, source, truth, records):
    from decbench.metrics.ged import GEDMetric
    from decbench.metrics.type_match import TypeMatchMetric
    from decbench.utils.cfg import extract_cfgs_from_decompilation, is_degenerate_source_cfg
    definitions = {r['addr']: r for r in truth if 'short' in r}
    names = {a: r['short'] for a, r in definitions.items()}
    snapshot = directory / preprocessed(source)
    if not snapshot.is_file():
        raise FileNotFoundError(f'{snapshot}: rebuild the corpus with scripts.decbench.nso_corpus')
    result = decompilation(directory, names, records)
    scores = {}
    for addr, name in names.items():
        row = records.get(addr, {})
        scores[name] = signature(row.get('code'), row.get('name'), definitions[addr])
        if name not in result.functions:
            scores[name].update(ged=None, ged_error='missing body', type_match=None)
    if not result.functions:
        return scores
    expected = source_graphs(snapshot)
    recovered = extract_cfgs_from_decompilation(result)
    types = TypeMatchMetric().compute_for_binary(result, preprocessed_sources=[snapshot])
    if types.errors:
        raise RuntimeError(f'{source}: {types.errors}')
    for name in result.functions:
        if name not in expected or is_degenerate_source_cfg(expected[name]):
            raise ValueError(f'{source}: missing or degenerate source CFG for {name}')
        value, meta = rescore.ged_of(expected[name], recovered.get(name), GEDMetric)
        match = types.function_results.get(name)
        scores[name].update(ged=value if math.isfinite(value) else None,
                            ged_error=meta.get('error'), type_match=float(match.value) if match else None)
    return scores


def score(directory, case, variant):
    image = directory / IMAGES[variant]
    bias = 0 if variant == 'elf' else BASE
    truth_path = directory / ('elf.json' if variant == 'elf' else 'nso.json')
    truth = json.loads((directory / 'elf.json').read_text())
    gt = entryscore.ground_truth(truth_path)
    functions = invoke('functions', image)['functions']
    discovered = {f['address']: f['name'] for f in functions}
    entries = entryscore.score(set(discovered), gt)
    entries['missed'] = [gt[a][1] for a in sorted(gt.keys() - discovered.keys())]
    # Discovery and decompilation are independent: do not lose a hard case
    # from the GED denominator just because the loader missed its entry.
    args = [arg for a in gt for arg in ('--addr', hex(a))]
    payload = invoke('decompile-all', image, '--jobs', '1', *args)
    save(directory / f'{variant}.output.json', payload)
    records = {f['address'] - bias: f for f in payload['functions']}
    row = {'sha256': hashlib.sha256(image.read_bytes()).hexdigest(), 'entries': entries,
           'errors': {hex(a): f['error'] for a, f in records.items() if f.get('error')}}
    if case['module'] == 'services':
        row['services'] = {r['raw']: service_scores(r['raw'], discovered.get(r['addr'] + bias),
                           records.get(r['addr'], {}).get('code') or '')
                           for r in truth if r['raw'] in SERVICES}
    else:
        row['functions'] = language_scores(directory, case['source'], truth, records)
    if case['module'] == 'dynamic':
        row['symbols'] = {SDK[r['raw']]: discovered.get(r['addr'] + bias) == SDK[r['raw']]
                          for r in truth if r['raw'] in SDK}
    if case['module'] == 'segments':
        objects = case['objects']
        data = invoke('read', image, hex(objects['current'] + bias), '--bytes', '8')
        observed = int.from_bytes(bytes.fromhex(data['hex']), 'little')
        row['relocation'] = {'expected': objects['seed'] + bias, 'observed': observed,
                             'correct': observed == objects['seed'] + bias}
    return row


def summarize(rows):
    counts = Counter()
    for row in rows:
        for key in ('entries', 'gt', 'exact', 'midbody', 'unknown'):
            counts[key] += row['entries'][key]
        for f in row.get('functions', {}).values():
            counts['functions'] += 1
            for metric in ('return', 'parameters', 'ged', 'type_match'):
                counts[metric + '_scored'] += int(f[metric] is not None)
                counts[metric + '_perfect'] += int(f[metric] == (0 if metric == 'ged' else 1))
        for svc in row.get('services', {}).values():
            counts['wrappers'] += 1
            for metric, ok in svc.items():
                counts['svc_' + metric + '_scored'] += int(ok is not None)
                counts['svc_' + metric] += int(ok is True)
        for ok in row.get('symbols', {}).values():
            counts['symbols'] += 1
            counts['named'] += int(ok)
        if 'relocation' in row:
            counts['relocations'] += 1
            counts['correct'] += int(row['relocation']['correct'])
    result = dict(counts)
    for metric, denominator in [('precision', 'entries'), ('recall', 'gt')]:
        result[metric] = counts['exact'] / counts[denominator] if counts[denominator] else None
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--corpus', type=Path, default=DEFAULT)
    args = parser.parse_args()
    os.environ['DECBENCH_NO_CACHE'] = '1'
    rows = {}
    for case in json.loads((args.corpus / 'cases.json').read_text()):
        key = f"{case['opt']}/{case['module']}"
        rows[key] = {variant: score(args.corpus / key, case, variant) for variant in case['variants']}
    summary = {variant: summarize(pair[variant] for pair in rows.values() if variant in pair)
               for variant in IMAGES}
    version = subprocess.check_output([config.kuna_bin(), '--version'], text=True).strip()
    with open(shutil.which(config.kuna_bin()), 'rb') as binary:
        digest = hashlib.file_digest(binary, 'sha256').hexdigest()
    save(args.corpus / 'results.json', {'summary': summary, 'pairs': rows, 'kuna': version,
         'kuna_sha256': digest,
         'rust_joern_revision': os.environ.get('RUST_JOERN_REVISION'),
         'decbench_revision': os.environ.get('DECBENCH_REVISION')})
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
