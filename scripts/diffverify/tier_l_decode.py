"""diffverify Tier L, decoding: kuna's SLEIGH decode against disassemblers that
do not use SLEIGH, for targets no emulator here runs.

`kuna-verify step INPUT --decode` lists every instruction of a linear sweep of
each function: its address, bytes and SLEIGH text. This driver disassembles the
same bytes at the same address with GNU objdump (an all-targets build) and
radare2's `rasm2`, and compares, per instruction:

- `length`: both decode an instruction there, of different lengths;
- `kuna-only`: the tool finds no valid instruction where kuna decodes one;
- `tool-only`: kuna has no constructor for bytes the tool decodes;
- `mnemonic`: same length, different mnemonic once both are normalized and
  the target's known aliases applied. Reported, not counted as a difference:
  mnemonics are a naming choice as often as a decoding one.

After a length difference the two sweeps no longer meet, so the tool is run
again from kuna's next instruction.

    python3 scripts/diffverify/tier_l_decode.py INPUT [--arch NAME] [--tool objdump|rasm2]... [--json]

INPUT is an object file kuna loads or a datatest XML (`<binaryimage>` raw
bytes in any SLEIGH language); `--arch` defaults to the XML's language.
"""

import argparse
import collections
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OBJDUMP_CANDIDATES = ("/opt/homebrew/opt/binutils/bin/objdump", "/usr/local/opt/binutils/bin/objdump", "objdump")


class Target:
    def __init__(self, name, languages, objdump=None, big=False, rasm2=None, aliases=(), ignore=()):
        self.name = name
        self.languages = languages
        self.objdump = objdump
        self.big = big
        self.rasm2 = rasm2
        self.aliases = {a: b for a, b in aliases}
        self.ignore = set(ignore)


TARGETS = {t.name: t for t in [
    Target("avr8", ("avr8:",), objdump="avr:6", rasm2=("avr", 16),
           aliases=[("lsl", "add"), ("rol", "adc"), ("clr", "eor"), ("tst", "and"), ("ser", "ldi"), ("cbr", "andi"),
                    ("sbr", "ori")]),
    Target("z80", ("z80:", "z180:"), objdump="z80", rasm2=("z80", 8)),
    Target("8051", ("8051:",), rasm2=("8051", 8)),
    Target("6502", ("6502:",), rasm2=("6502", 8)),
    Target("65c02", ("65C02:",), rasm2=("6502", 8)),
    Target("msp430", ("TI_MSP430:",), objdump="MSP430", rasm2=("msp430", 16)),
    Target("msp430x", ("TI_MSP430X:",), objdump="MSP430X", rasm2=("msp430", 16)),
    Target("v850", ("V850:",), objdump="v850e3v5", rasm2=("v850", 32)),
    Target("sh2", ("SuperH:BE:32:SH-2",), objdump="sh2", big=True, rasm2=("sh", 32)),
    Target("sh2a", ("SuperH:BE:32:SH-2A",), objdump="sh2a", big=True, rasm2=("sh", 32)),
    Target("sh4", ("SuperH4:LE:32",), objdump="sh4", rasm2=("sh", 32)),
    Target("sh4be", ("SuperH4:BE:32",), objdump="sh4", big=True, rasm2=("sh", 32)),
    Target("68020", ("68000:BE:32:MC68020", "68000:BE:32:default"), objdump="m68k:68020", big=True, rasm2=("m68k", 32)),
    Target("hc12", ("HC-12:",), objdump="m68hc12", big=True),
    Target("hcs12", ("HCS12:", "HCS-12:"), objdump="m68hc12:HCS12", big=True),
    Target("hcs12x", ("HCS-12X:",), objdump="m9s12x", big=True),
    Target("cr16c", ("CR16C:",), objdump="cr16"),
    Target("m16c", ("M16C/60:",), objdump="m16c"),
    Target("xtensa", ("Xtensa:LE:32",), objdump="xtensa", rasm2=("xtensa", 32)),
    Target("tricore", ("tricore:",), rasm2=("tricore", 32)),
    Target("8085", ("8085:",), rasm2=("i8080", 8)),
    Target("pic16", ("PIC-16:",), rasm2=("pic", 8)),
]}


def target_for_language(lang):
    for t in TARGETS.values():
        if any(lang.startswith(p) for p in t.languages):
            return t
    return None


def xml_language(path):
    try:
        for el in ET.parse(path).iter("binaryimage"):
            return el.get("arch")
    except ET.ParseError:
        return None
    return None


def objdump_path():
    for p in OBJDUMP_CANDIDATES:
        found = shutil.which(p) if not os.path.isabs(p) else (p if os.path.exists(p) else None)
        if found:
            return found
    return None


INVALID = re.compile(r"^(\(bad\)|\.word|\.byte|\.short|\.long|invalid|unknown|\.\.\.|\?\?)", re.I)


def normalize(mnemonic):
    m = mnemonic.strip().lower()
    m = m.split()[0] if m else m
    return re.sub(r"\.[bwlsdq]$", "", m)


def run_objdump(tool, target, data, vma):
    """`-z` disassembles runs of zero bytes, which objdump otherwise prints as
    `...`."""
    with tempfile.NamedTemporaryFile(suffix=".bin", delete=False) as f:
        f.write(data)
        path = f.name
    try:
        cmd = [tool, "-D", "-z", "-b", "binary", "-m", target.objdump, f"--adjust-vma={vma:#x}", "--insn-width=16",
               "-EB" if target.big else "-EL", path]
        out = subprocess.run(cmd, capture_output=True, text=True).stdout
    finally:
        os.unlink(path)
    insns = {}
    for line in out.splitlines():
        m = re.match(r"^\s*([0-9a-f]+):\t([0-9a-f ]+?)\s*(?:\t(.*))?$", line)
        if not m:
            continue
        addr = int(m.group(1), 16)
        size = len(m.group(2).replace(" ", "")) // 2
        text = (m.group(3) or "").strip()
        if not text:
            continue
        mnemonic = text.split()[0]
        insns[addr] = (size, None if INVALID.match(mnemonic) else mnemonic, text)
    return insns


def run_rasm2(target, data, vma):
    """`-s` is the start address; since radare2 6, `-o` names an output file."""
    arch, bits = target.rasm2
    out = subprocess.run(["rasm2", "-a", arch, "-b", str(bits), "-s", hex(vma), "-D", data.hex()],
                         capture_output=True, text=True).stdout
    insns = {}
    for line in out.splitlines():
        m = re.match(r"^0x([0-9a-f]+)\s+(\d+)\s+([0-9a-f]+)\s+(.*)$", line.strip())
        if not m:
            continue
        text = m.group(4).strip()
        mnemonic = text.split()[0] if text else ""
        insns[int(m.group(1), 16)] = (int(m.group(2)), None if INVALID.match(mnemonic) else mnemonic, text)
    return insns


def tools_for(target, wanted):
    tools = []
    if "objdump" in wanted and target.objdump:
        path = objdump_path()
        if path:
            tools.append(("objdump", lambda d, v, p=path: run_objdump(p, target, d, v)))
    if "rasm2" in wanted and target.rasm2 and shutil.which("rasm2"):
        tools.append(("rasm2", lambda d, v: run_rasm2(target, d, v)))
    return tools


def image_ranges(path):
    """The byte ranges a datatest's `<bytechunk>`s hold, or None for an object
    file. The XML loader pads each chunk with up to 512 zero bytes, as
    Ghidra's does, and a sweep would decode those as instructions."""
    if not path.endswith(".xml"):
        return None
    ranges = []
    for el in ET.parse(path).iter("bytechunk"):
        start = int(el.get("offset"), 16)
        ranges.append((start, start + len("".join((el.text or "").split())) // 2))
    return ranges


def in_image(rec, ranges):
    if ranges is None:
        return True
    addr = int(rec["addr"], 16)
    end = addr + max(1, len(rec["bytes"]) // 2)
    return any(s <= addr and end <= e for s, e in ranges)


def kuna_decode(kuna_verify, sleighpath, path, limit):
    cmd = [kuna_verify, "step", path, "--decode", "--limit", str(limit), "--sleighpath", sleighpath]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.exit(proc.stderr.strip() or f"{' '.join(cmd)} failed")
    ranges = image_ranges(path)
    by_function = collections.defaultdict(list)
    for line in proc.stdout.splitlines():
        rec = json.loads(line)
        if in_image(rec, ranges):
            by_function[int(rec["function"], 16)].append(rec)
    return by_function


def compare_function(records, decode, target):
    """Findings for one function's records against one tool."""
    findings = []
    data = b"".join(bytes.fromhex(r["bytes"]) for r in records)
    start = int(records[0]["addr"], 16)
    insns = decode(data, start)
    for k, r in enumerate(records):
        addr = int(r["addr"], 16)
        kbytes = bytes.fromhex(r["bytes"])
        got = insns.get(addr)
        if got is None:
            insns = decode(data[addr - start:], addr)
            got = insns.get(addr)
        if r.get("error"):
            if got and got[1]:
                findings.append(("tool-only", r, got, f"tool decodes {got[2]!r}"))
            break
        if got is None or got[1] is None:
            findings.append(("kuna-only", r, got, "tool has no valid instruction here"))
            continue
        size, mnemonic, text = got
        if size != len(kbytes):
            findings.append(("length", r, got, f"kuna {len(kbytes)} bytes, tool {size}"))
            continue
        km, tm = normalize(r["mnemonic"]), normalize(mnemonic)
        tm = target.aliases.get(tm, tm)
        km = target.aliases.get(km, km)
        if km != tm and km not in target.ignore:
            findings.append(("mnemonic", r, got, f"kuna {r['mnemonic']}, tool {mnemonic}"))
        else:
            findings.append(("same", r, got, ""))
    return findings


def main():
    p = argparse.ArgumentParser()
    p.add_argument("input")
    p.add_argument("--arch", choices=sorted(TARGETS))
    p.add_argument("--tool", action="append", choices=["objdump", "rasm2"])
    p.add_argument("--limit", type=int, default=20000)
    p.add_argument("--kuna-verify", default=os.path.join(ROOT, "decompiler/target/release/kuna-verify"))
    p.add_argument("--sleighpath", default=os.path.join(ROOT, "specs"))
    p.add_argument("--json", action="store_true")
    p.add_argument("--show", type=int, default=3, help="examples printed per difference form")
    a = p.parse_args()
    target = TARGETS.get(a.arch) if a.arch else None
    if target is None:
        lang = xml_language(a.input) if a.input.endswith(".xml") else None
        target = target_for_language(lang) if lang else None
        if target is None:
            sys.exit(f"name the target with --arch (language {lang!r} is not in the table)")
    tools = tools_for(target, set(a.tool or ["objdump", "rasm2"]))
    if not tools:
        sys.exit(f"no disassembler for {target.name}: install binutils (all targets) or radare2")
    functions = kuna_decode(a.kuna_verify, a.sleighpath, a.input, a.limit)
    status = 0
    for name, decode in tools:
        counts = collections.Counter()
        forms = collections.defaultdict(list)
        for records in functions.values():
            for kind, r, got, why in compare_function(records, decode, target):
                counts[kind] += 1
                if kind != "same":
                    key = (kind, normalize(r.get("mnemonic", "?")), normalize(got[1] or "") if got else "")
                    forms[key].append((r, got, why))
        for (kind, km, tm), rows in sorted(forms.items()):
            for r, got, why in rows[:a.show]:
                if a.json:
                    print(json.dumps({"tool": name, "target": target.name, "kind": kind, "addr": r["addr"], "bytes": r["bytes"],
                                      "kuna": r.get("asm") or r.get("error"), "other": got[2] if got else None, "why": why}))
                else:
                    other = got[2] if got else "-"
                    print(f"{name:7} {kind:9} {r['addr']:>10} {r['bytes']:<16} kuna {r.get('asm') or r.get('error')!s:<30} {name} {other}")
        total = sum(counts.values())
        print(f"{name}: {target.name} instructions {total}  same {counts['same']}  mnemonic {counts['mnemonic']}  "
              f"length {counts['length']}  kuna-only {counts['kuna-only']}  tool-only {counts['tool-only']}", file=sys.stderr)
        if counts["length"] or counts["kuna-only"] or counts["tool-only"]:
            status = 1
    sys.exit(status)


if __name__ == "__main__":
    main()
