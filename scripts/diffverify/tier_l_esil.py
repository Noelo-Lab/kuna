"""diffverify Tier L on targets Unicorn does not run: kuna's lift of one
instruction against radare2's ESIL emulator.

`tier_l.py` compares `kuna-verify step` with Unicorn, which is QEMU's TCG and
so covers only QEMU's targets. For the others (AVR, MSP430, the 6502 and more)
this driver runs the same cases through radare2's ESIL, an emulator written
from each architecture's manual with no SLEIGH in it. Per case it reopens a
zeroed memory, writes the instruction bytes and the bytes kuna read, sets the
named registers and flags, steps one instruction and compares the registers,
the flags, the bytes written (radare2's write cache) and the next address.

    python3 scripts/diffverify/tier_l_esil.py ARCH INPUT [--limit N] [--states N] [--json]

INPUT is an object file kuna loads or a datatest XML. ESIL is less complete
than Unicorn: an instruction radare2 has no ESIL for is left out and counted,
and a byte radare2 reads that kuna did not is not seen (radare2 reads zero
there). Follow `docs/features/diffverify/triage.md` before naming a cause: the
spec, kuna-verify's evaluator, radare2 and the architecture are all suspects.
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

import tier_l_decode

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


class Arch:
    """`regs` and `flags` map kuna's register names to radare2's; `masks`
    compares only the given bits of a register (a status word's defined
    flags); `undefined` names the outputs an instruction leaves undefined, by
    mnemonic; `cpu` is radare2's `asm.cpu` for the model kuna's language
    describes."""

    def __init__(self, name, r2arch, bits, regs, flags=None, masks=None, pc="pc", code_scale=1, undefined=None, memory=0x10000, cpu=None):
        self.name = name
        self.r2arch = r2arch
        self.bits = bits
        self.regs = regs
        self.flags = flags or {}
        self.masks = masks or {}
        self.pc = pc
        self.code_scale = code_scale
        self.undefined = undefined or {}
        self.memory = memory
        self.cpu = cpu


AVR_REGS = {**{f"R{i}": f"r{i}" for i in range(26)}, "Xlo": "r26", "Xhi": "r27", "Ylo": "r28", "Yhi": "r29", "Zlo": "r30", "Zhi": "r31",
            "SP": "sp"}
AVR_FLAGS = {"Cflg": "cf", "Zflg": "zf", "Nflg": "nf", "Vflg": "vf", "Sflg": "sf", "Hflg": "hf", "Tflg": "tf", "Iflg": "if"}
MSP430_REGS = {**{f"R{i}": f"r{i}" for i in range(4, 16)}, "SP": "sp", "SR": "sr"}
M6502_REGS = {"A": "a", "X": "x", "Y": "y"}
M6502_FLAGS = {"N": "N", "V": "V", "D": "D", "I": "I", "Z": "Z", "C": "C"}

ARCHES = {a.name: a for a in [
    Arch("avr8", "avr", 16, AVR_REGS, AVR_FLAGS, cpu="ATmega8"),
    Arch("msp430", "msp430", 16, MSP430_REGS, masks={"SR": 0x0107}),
    Arch("6502", "6502", 8, M6502_REGS, M6502_FLAGS),
]}


def r2_script(arch, case):
    """radare2 commands that run one case and print what it needs."""
    addr = int(case["addr"], 16) * arch.code_scale
    cmds = [f"o--", f"o malloc://{arch.memory:#x}", "e io.cache=true", "aei", "aeim", f"wx {case['bytes']} @ {addr:#x}"]
    for a, b in case["reads"].items():
        cmds.append(f"wx {b:02x} @ {int(a, 16):#x}")
    for name, v in case["in"].items():
        if name in arch.regs:
            cmds.append(f"aer {arch.regs[name]}={v}")
        elif name in arch.flags:
            cmds.append(f"aer {arch.flags[name]}={int(v, 16) & 1}")
    cmds += [f"aer {arch.pc}={addr:#x}", "?e ==ESIL", f"ao 1 @ {addr:#x}~^esil:", "?e ==SET", "wc~?", "aes", "?e ==REGS", "aer",
             "?e ==WRITES", "wc", "?e ==END"]
    return cmds


def parse(out):
    """The sections of one case's output."""
    sections, current = {}, None
    for line in out.splitlines():
        if line.startswith("=="):
            current = line[2:].strip()
            sections[current] = []
        elif current:
            sections[current].append(line)
    return sections


def run_r2(arch, cases):
    """Each case's sections, from one radare2 process. The script goes in a
    `.r2` file: radare2 6 picks a script's language by its extension and runs
    no other text file."""
    script = [f"e asm.cpu={arch.cpu}"] if arch.cpu else []
    for k, case in enumerate(cases):
        script.append(f"?e ==CASE {k}")
        script += r2_script(arch, case)
    with tempfile.NamedTemporaryFile("w", suffix=".r2") as f:
        f.write("\n".join(script) + "\n")
        f.flush()
        proc = subprocess.run(["r2", "-q", "-N", "-e", "scr.color=0", "-a", arch.r2arch, "-b", str(arch.bits), "-i", f.name,
                               f"malloc://{arch.memory:#x}"], capture_output=True, text=True)
    if proc.returncode != 0 or "==CASE" not in proc.stdout:
        raise RuntimeError(f"radare2 ran no case: {proc.stderr.strip() or proc.stdout.strip()[:400]}")
    results, chunk = [], []
    for line in proc.stdout.splitlines():
        if line.startswith("==CASE ") and chunk:
            results.append(parse("\n".join(chunk)))
            chunk = []
        chunk.append(line)
    if chunk:
        results.append(parse("\n".join(chunk)))
    return results


def compare(arch, case, sections):
    if case.get("error") or case.get("unlisted"):
        return "skip", case.get("error") or "reads " + ",".join(case["unlisted"])
    esil = " ".join(sections.get("ESIL", [])).split("esil:", 1)[-1].strip()
    if not esil or esil in ("", "TODO") or "TODO" in esil:
        return "skip", "radare2 has no ESIL for it"
    regs = {}
    for line in sections.get("REGS", []):
        m = re.match(r"^\s*(\S+)\s*=\s*(0x[0-9a-f]+)", line)
        if m:
            regs[m.group(1)] = int(m.group(2), 16)
    setup = int((sections.get("SET") or ["0"])[0].strip() or 0)
    writes = {}
    for line in sections.get("WRITES", [])[setup:]:
        m = re.match(r"idx=\d+ addr=(0x[0-9a-f]+) size=(\d+) ([0-9a-f]+) -> ([0-9a-f]+)", line)
        if m:
            base, new = int(m.group(1), 16), bytes.fromhex(m.group(4))
            for i, b in enumerate(new):
                writes[base + i] = b
    mnemonic = case["asm"].split()[0].lower() if case["asm"].split() else ""
    undefined = arch.undefined.get(mnemonic, set())
    diffs = []
    for name, v in case["out"].items():
        if name in undefined:
            continue
        r2name = arch.regs.get(name) or arch.flags.get(name)
        if r2name is None or r2name not in regs:
            continue
        mask = arch.masks.get(name, (1 << 64) - 1)
        mine, theirs = int(v, 16) & mask, regs[r2name] & mask
        if name in arch.flags:
            theirs &= 1
        if mine != theirs:
            diffs.append(f"{name}: kuna {mine:#x}, radare2 {theirs:#x}")
    kw = {int(a, 16): b for a, b in case["writes"].items()}
    if kw != writes:
        only_k = sorted(set(kw) - set(writes))
        only_r = sorted(set(writes) - set(kw))
        bad = sorted(a for a in set(kw) & set(writes) if kw[a] != writes[a])
        diffs.append(f"writes: kuna-only {[hex(a) for a in only_k[:4]]} radare2-only {[hex(a) for a in only_r[:4]]} differing {[hex(a) for a in bad[:4]]}")
    pc = regs.get(arch.pc)
    if case.get("next") and pc is not None and int(case["next"], 16) * arch.code_scale != pc:
        diffs.append(f"next: kuna {case['next']}, radare2 {pc // arch.code_scale:#x}")
    return ("differs", "; ".join(diffs)) if diffs else ("same", "")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("arch", choices=sorted(ARCHES))
    p.add_argument("input")
    p.add_argument("--limit", type=int, default=2000)
    p.add_argument("--states", type=int, default=4)
    p.add_argument("--per-form", type=int, default=2)
    p.add_argument("--kuna-verify", default=os.path.join(ROOT, "decompiler/target/release/kuna-verify"))
    p.add_argument("--sleighpath", default=os.path.join(ROOT, "specs"))
    p.add_argument("--json", action="store_true")
    a = p.parse_args()
    if not shutil.which("r2"):
        sys.exit("radare2 (r2) is not on PATH")
    arch = ARCHES[a.arch]
    cmd = [a.kuna_verify, "step", a.input, "--regs", ",".join(arch.regs), "--states", str(a.states), "--per-form", str(a.per_form),
           "--limit", str(a.limit), "--sleighpath", a.sleighpath]
    if arch.flags:
        cmd += ["--flags", ",".join(arch.flags)]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.exit(proc.stderr.strip())
    ranges = tier_l_decode.image_ranges(a.input)
    cases = [c for c in map(json.loads, proc.stdout.splitlines()) if tier_l_decode.in_image(c, ranges)]
    results = run_r2(arch, cases)
    if len(results) != len(cases):
        sys.exit(f"radare2 answered {len(results)} of {len(cases)} cases")
    by_form = collections.defaultdict(list)
    for case, sections in zip(cases, results):
        by_form[case["form"]].append((case, compare(arch, case, sections)))
    counts = collections.Counter()
    for form, rows in sorted(by_form.items()):
        kinds = {k for _, (k, _) in rows}
        kind = next((k for k in ("differs", "same") if k in kinds), "skip")
        counts[kind] += 1
        if kind == "differs":
            case, (_, why) = next(r for r in rows if r[1][0] == "differs")
            if a.json:
                print(json.dumps({"form": form, "asm": case["asm"], "addr": case["addr"], "bytes": case["bytes"], "why": why}))
            else:
                print(f"DIFFERS {case['addr']} {case['asm']:<32} {why}")
    skips = collections.Counter(why.split(":")[0][:40] for rs in by_form.values() for _, (k, why) in rs if k == "skip")
    print(f"forms {len(by_form)}  same {counts['same']}  differs {counts['differs']}  skipped {counts['skip']}", file=sys.stderr)
    for why, n in skips.most_common(8):
        print(f"  skipped {n:5}  {why}", file=sys.stderr)
    sys.exit(1 if counts["differs"] else 0)


if __name__ == "__main__":
    main()
