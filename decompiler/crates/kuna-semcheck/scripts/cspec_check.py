"""Check kuna's calling-convention models (`.cspec`) against compiled code.

Both sides of kuna-semcheck read the same cspec: where arguments and return values
live, which registers a call preserves and how much stack it pops. A wrong entry
there is the same on both sides and no run of the check can see it. This script asks a
compiler instead. For each architecture it builds small probe functions with
clang, runs them under Unicorn, and compares what the compiled code does with
what `kuna-semcheck abi-model` says kuna's model assigns for the same prototypes:

- arguments: a caller passes a distinct marker in every parameter and the
  callee stores each; the spots the callee reads each from (found by changing
  one register or stack slot at a time) must be the storage kuna assigns, and
  that storage must hold the marker;
- return values: a callee returns a marker and its caller stores it; the same
  test is made of kuna's output storage at the return;
- preserved registers: a function keeping many values across a call must return
  with every register kuna lists as `unaffected` unchanged, and must still work
  when the call clobbers every register kuna does not list;
- stack cleanup: the stack pointer after a callee returns must match kuna's
  `extrapop`.

    python3 decompiler/crates/kuna-semcheck/scripts/cspec_check.py [--arch NAME]... [--json] [--keep DIR]

Prints one line per finding and exits 1 when any argument, return, preserved
register or stack cleanup disagrees. Needs clang, ld.lld and llvm-nm with the
targets' backends, Unicorn 2.1.2 and a release kuna-semcheck.
"""

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import unicorn as uc
from unicorn import arm64_const as A64
from unicorn import arm_const as ARM
from unicorn import riscv_const as RV
from unicorn import x86_const as X86

ROOT = Path(__file__).resolve().parents[4]
PAGE = 0x1000
STACK = 0x7FF00000
STACK_SIZE = 0x100000
EXIT = 0x7FE00000
# The `lr`/`x30`/`pc` a cspec lists as unaffected: a call writes the link
# register and a return the program counter, so no caller keeps a value there.
# kuna-semcheck leaves them out of what it puts back.
CONTROL = {"lr", "pc", "x30", "ra"}


class Arch:
    def __init__(self, name, target, flags, uc_arch, uc_mode, const, prefix, sp, pc, link, gprs, fprs, long_size,
                 ptr_size, alias, keep_floats=True):
        self.name, self.target, self.flags = name, target, flags
        self.uc_arch, self.uc_mode, self.const, self.prefix = uc_arch, uc_mode, const, prefix
        self.sp, self.pc, self.link = sp, pc, link
        self.gprs, self.fprs = gprs, fprs
        self.long_size, self.ptr_size = long_size, ptr_size
        self.alias, self.keep_floats = alias, keep_floats

    def reg(self, name):
        return getattr(self.const, f"{self.prefix}{name.upper()}")

    def containers(self):
        return list(self.gprs) + list(self.fprs)


def x86_alias(name):
    n = name.upper()
    m = re.fullmatch(r"XMM(\d+)(?:_([QD])([a-d]))?", n, re.I)
    if m:
        if not m.group(2):
            return f"XMM{m.group(1)}", 0, 16
        size = 8 if m.group(2).upper() == "Q" else 4
        return f"XMM{m.group(1)}", "abcd".index(m.group(3).lower()) * size, size
    for full, parts in {"AX": "A", "BX": "B", "CX": "C", "DX": "D"}.items():
        if n in (f"R{full}", f"E{full}", full, f"{parts}L"):
            return f"R{full}", 0, {f"R{full}": 8, f"E{full}": 4, full: 2, f"{parts}L": 1}[n]
    for full in ("SI", "DI", "BP", "SP"):
        if n in (f"R{full}", f"E{full}", full, f"{full}L"):
            return f"R{full}", 0, {f"R{full}": 8, f"E{full}": 4, full: 2, f"{full}L": 1}[n]
    m = re.fullmatch(r"R(\d+)([DWB]?)", n)
    if m:
        return f"R{m.group(1)}", 0, {"": 8, "D": 4, "W": 2, "B": 1}[m.group(2)]
    return None


def i386_alias(name):
    found = x86_alias(name)
    if not found or found[0].startswith("XMM"):
        return found
    reg, off, size = found
    return ("E" + reg[1:], off, size) if size <= 4 else None


def a64_alias(name):
    n = name.lower()
    if n == "sp":
        return "SP", 0, 8
    m = re.fullmatch(r"([xwqdsh])(\d+)", n)
    if not m:
        return None
    k, i = m.group(1), int(m.group(2))
    if k in "xw":
        return f"X{i}", 0, 8 if k == "x" else 4
    return f"Q{i}", 0, {"q": 16, "d": 8, "s": 4, "h": 2}[k]


def arm_alias(name):
    n = name.lower()
    if n in ("sp", "lr", "pc"):
        return n.upper(), 0, 4
    m = re.fullmatch(r"([rsd])(\d+)", n)
    if not m:
        return None
    k, i = m.group(1), int(m.group(2))
    if k == "r":
        return f"R{i}", 0, 4
    if k == "d":
        return f"D{i}", 0, 8
    return f"D{i // 2}", (i % 2) * 4, 4


RV_GPR = ["ra", "gp", "tp", "t0", "t1", "t2", "s0", "s1", *(f"a{i}" for i in range(8)), *(f"s{i}" for i in range(2, 12)),
          "t3", "t4", "t5", "t6"]
RV_FPR = [*(f"ft{i}" for i in range(8)), "fs0", "fs1", *(f"fa{i}" for i in range(8)), *(f"fs{i}" for i in range(2, 12)),
          *(f"ft{i}" for i in range(8, 12))]


def rv_alias(name):
    n = name.lower()
    if n == "fp":
        n = "s0"
    if n == "sp" or n in RV_GPR or n in RV_FPR:
        return n.upper(), 0, 8
    return None


X86_GPR = ["RAX", "RBX", "RCX", "RDX", "RSI", "RDI", "RBP", *(f"R{i}" for i in range(8, 16))]
ARCHES = {
    "x86-64": Arch("x86-64", "x86_64-linux-gnu", [], uc.UC_ARCH_X86, uc.UC_MODE_64, X86, "UC_X86_REG_", "RSP", "RIP", None,
                   X86_GPR, [f"XMM{i}" for i in range(16)], 8, 8, x86_alias),
    "x86": Arch("x86", "i386-linux-gnu", ["-mno-sse"], uc.UC_ARCH_X86, uc.UC_MODE_32, X86, "UC_X86_REG_", "ESP", "EIP", None,
                ["EAX", "EBX", "ECX", "EDX", "ESI", "EDI", "EBP"], [], 4, 4, i386_alias, keep_floats=False),
    "aarch64": Arch("aarch64", "aarch64-linux-gnu", [], uc.UC_ARCH_ARM64, uc.UC_MODE_ARM, A64, "UC_ARM64_REG_", "SP", "PC", "X30",
                    [f"X{i}" for i in range(31)], [f"Q{i}" for i in range(32)], 8, 8, a64_alias),
    "arm-hf": Arch("arm-hf", "armv7a-linux-gnueabihf", ["-marm", "-mfpu=vfpv3", "-mfloat-abi=hard"], uc.UC_ARCH_ARM,
                   uc.UC_MODE_ARM, ARM, "UC_ARM_REG_", "SP", "PC", "LR", [f"R{i}" for i in range(13)] + ["LR"],
                   [f"D{i}" for i in range(32)], 4, 4, arm_alias),
    "arm-soft": Arch("arm-soft", "armv7a-linux-gnueabi", ["-marm", "-mfloat-abi=soft"], uc.UC_ARCH_ARM, uc.UC_MODE_ARM, ARM,
                     "UC_ARM_REG_", "SP", "PC", "LR", [f"R{i}" for i in range(13)] + ["LR"], [], 4, 4, arm_alias,
                     keep_floats=False),
    "riscv64": Arch("riscv64", "riscv64-linux-gnu", ["-march=rv64gc", "-mabi=lp64d", "-mno-relax"], uc.UC_ARCH_RISCV,
                    uc.UC_MODE_RISCV64, RV, "UC_RISCV_REG_", "SP", "PC", "RA", [n.upper() for n in RV_GPR],
                    [n.upper() for n in RV_FPR], 8, 8, rv_alias),
}


# Types a probe uses: C spelling, and (size, kind) where kind is int, float or
# a tuple of field types for a structure.
STRUCTS = {
    "S_ll": ("long", "long"),
    "S_dd": ("double", "double"),
    "S_ii": ("int", "int"),
    "S_ff": ("float", "float"),
    "S_ld": ("long", "double"),
}


def scalar_size(arch, t):
    return {"char": 1, "short": 2, "int": 4, "long": arch.long_size, "long long": 8, "void *": arch.ptr_size,
            "float": 4, "double": 8}[t]


def field_align(arch, t):
    """i386 System V aligns `double` and `long long` to 4 inside a structure."""
    n = scalar_size(arch, t)
    return min(n, 4) if arch.name == "x86" else n


def type_size(arch, t):
    if t.startswith("struct "):
        size = 0
        for f in STRUCTS[t[7:]]:
            a = field_align(arch, f)
            size = (size + a - 1) // a * a + scalar_size(arch, f)
        align = max(field_align(arch, f) for f in STRUCTS[t[7:]])
        return (size + align - 1) // align * align
    return scalar_size(arch, t)


def marker(arch, t, i):
    """A distinct value for parameter `i` of type `t`: its C literal and bytes."""
    if t.startswith("struct "):
        lits, data, off = [], b"", 0
        for j, f in enumerate(STRUCTS[t[7:]]):
            lit, raw = marker(arch, f, i * 4 + j)
            n = field_align(arch, f)
            pad = (off + n - 1) // n * n - off
            data += b"\0" * pad + raw
            off += pad + len(raw)
            lits.append(lit)
        data += b"\0" * (type_size(arch, t) - len(data))
        return "(" + t + "){" + ", ".join(lits) + "}", data
    if t == "float":
        v = 1.25 + i
        return f"{v}f", struct.pack("<f", v)
    if t == "double":
        v = 3.5 + i
        return repr(v), struct.pack("<d", v)
    n = scalar_size(arch, t)
    raw = bytes(((i + 1) * 0x10 + k + 1) & 0x7F for k in range(n))
    value = int.from_bytes(raw, "little")
    return (f"({t}){value:#x}ULL" if t != "void *" else f"(void *){value:#x}ULL"), raw


PARAM_CASES = {
    "ints": ["int"] * 10,
    "widths": ["char", "short", "int", "long", "long long", "void *", "char", "short", "int", "long long"],
    "doubles": ["double"] * 10,
    "floats": ["float"] * 18,
    "mixed": ["int", "double", "long", "float", "int", "double", "char", "float", "long long", "double"],
    "pair_align": ["int", "long long", "int", "double", "int", "long long"],
    "s_ll": ["struct S_ll"],
    "s_dd": ["struct S_dd"],
    "s_ii": ["struct S_ii"],
    "s_ff": ["struct S_ff"],
    "s_ld": ["struct S_ld"],
    "int_s_ll": ["int", "struct S_ll", "int"],
}
RETURN_CASES = ["char", "short", "int", "long", "long long", "void *", "float", "double", "struct S_ii", "struct S_ff",
                "struct S_ll", "struct S_dd", "struct S_ld"]


def struct_decls(arch):
    return [f"struct {name} {{ " + " ".join(f"{t} f{i};" for i, t in enumerate(fields)) + " };"
            for name, fields in STRUCTS.items()]


def struct_fits_registers(arch, t):
    """Whether the ABI returns structure `t` in registers. One returned in memory
    takes a hidden pointer argument instead and is not compared here."""
    size = type_size(arch, t)
    if arch.name in ("x86-64", "aarch64", "riscv64"):
        return size <= 16
    if arch.name == "arm-hf":
        return size <= 4 or set(STRUCTS[t[7:]]) <= {"float"} or set(STRUCTS[t[7:]]) <= {"double"}
    if arch.name == "arm-soft":
        return size <= 4
    return False


def sources(arch):
    decls = struct_decls(arch)
    sinks, probes, kuna = list(decls), list(decls), list(decls)
    for name, params in PARAM_CASES.items():
        plist = ", ".join(f"{t} p{i}" for i, t in enumerate(params))
        sinks.extend(f"{t} out_{name}_{i};" for i, t in enumerate(params))
        body = " ".join(f"out_{name}_{i} = p{i};" for i in range(len(params)))
        sinks.append(f"void sink_{name}({plist}) {{ {body} }}")
        args = ", ".join(marker(arch, t, i)[0] for i, t in enumerate(params))
        probes.append(f"void sink_{name}({plist});")
        probes.append(f"void probe_{name}(void) {{ sink_{name}({args}); }}")
        kuna.append(f"extern void sink_{name}({', '.join(params)});")
    for t in RETURN_CASES:
        if t.startswith("struct ") and not struct_fits_registers(arch, t):
            continue
        key = t.replace(" ", "_").replace("*", "p")
        lit, _ = marker(arch, t, 5)
        sinks.append(f"{t} ret_{key}(void) {{ return {lit}; }}")
        probes.append(f"{t} ret_{key}(void);")
        probes.append(f"{t} outret_{key};")
        probes.append(f"void use_{key}(void) {{ outret_{key} = ret_{key}(); }}")
        kuna.append(f"extern {t} ret_{key}(void);")
    sinks.append("void touch(void) { }")
    sinks.append("long src(long i) { return i * 0x9e3779b1 + 0x1234; }")
    probes.append("void touch(void);")
    probes.append("long src(long i);")
    if arch.keep_floats:
        sinks.append("double fsrc(long i) { return (double)i * 1.5 + 0.25; }")
        probes.append("double fsrc(long i);")
    for name in keep_probes(arch):
        probes.append(keep_source(arch, name))
        kuna.append(f"extern long {name}(long a, long b, long c, long d);")
    return "\n".join(sinks) + "\n", "\n".join(probes) + "\n", kuna


def keep_probes(arch):
    """One probe keeps integers across a call and one floating-point values, so
    neither kind of register is left unused while the other takes the load.
    The values come from calls, so the compiler cannot recompute them after the
    call from the arguments and must keep each in a callee-saved register."""
    return ["keep_int", "keep_fp"] if arch.keep_floats else ["keep_int"]


def keep_source(arch, name):
    """Every value is combined with `t`, known only after the call, in a way
    the compiler may not reassociate, so none can be folded in before it."""
    head = f"long {name}(long a, long b, long c, long d) {{"
    if name == "keep_int":
        body = "\n".join(f"  long v{i} = src(a + {i});" for i in range(16))
        use = " + ".join(f"(v{i} ^ t) * {2 * i + 1}" for i in range(16))
        return f"{head}\n{body}\n  touch();\n  long t = src(b);\n  return {use} - c + d;\n}}"
    body = "\n".join(f"  double f{i} = fsrc(a + {i});" for i in range(16))
    use = " + ".join(f"(f{i} - t) * {i + 1}.0" for i in range(16))
    return f"{head}\n{body}\n  touch();\n  double t = fsrc(b);\n  return (long)({use}) - c + d;\n}}"


def tool(name, env):
    return os.environ.get(env, name)


def build(arch, work):
    sink_src, probe_src, kuna_decls = sources(arch)
    (work / "sinks.c").write_text(sink_src)
    (work / "probes.c").write_text(probe_src)
    common = [tool("clang", "CLANG"), f"--target={arch.target}", *arch.flags, "-O2", "-ffreestanding", "-fno-pic",
              "-fno-stack-protector", "-fno-builtin", "-fno-optimize-sibling-calls", "-fno-inline", "-c"]
    for src in ("sinks", "probes"):
        subprocess.run([*common, str(work / f"{src}.c"), "-o", str(work / f"{src}.o")], check=True, capture_output=True,
                       text=True)
    elf = work / "probe.elf"
    subprocess.run([tool("ld.lld", "LD_LLD"), "-static", "-z", "separate-loadable-segments", "-e", "keep_int",
                    str(work / "probes.o"), str(work / "sinks.o"), "-o", str(elf)], check=True, capture_output=True,
                   text=True)
    nm = subprocess.check_output([tool("llvm-nm", "LLVM_NM"), "--format=posix", str(elf)], text=True)
    symbols = {}
    for line in nm.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[1] in ("t", "T", "b", "B", "d", "D"):
            symbols[parts[0]] = int(parts[2], 16)
    return elf, symbols, kuna_decls


def kuna_models(elf, functions, decls, semcheck, sleighpath):
    cmd = [str(semcheck), "abi-model", str(elf), *functions]
    for d in decls:
        cmd += ["--decl", d]
    if sleighpath:
        cmd += ["--sleighpath", str(sleighpath)]
    out = subprocess.run(cmd, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"kuna-semcheck abi-model failed: {out.stderr.strip()}")
    models = {}
    for line in out.stdout.splitlines():
        if line.strip():
            m = json.loads(line)
            models[m["function"]] = m
    return models


class Machine:
    def __init__(self, arch, elf):
        self.arch = arch
        self.mu = uc.Uc(arch.uc_arch, arch.uc_mode)
        self.load(elf)
        self.mu.mem_map(STACK, STACK_SIZE)
        self.mu.mem_map(EXIT, PAGE)
        self.enable_fp()

    def load(self, elf):
        data = elf.read_bytes()
        is64 = data[4] == 2
        if is64:
            phoff, = struct.unpack_from("<Q", data, 32)
            entsize, count = struct.unpack_from("<HH", data, 54)
        else:
            phoff, = struct.unpack_from("<I", data, 28)
            entsize, count = struct.unpack_from("<HH", data, 42)
        mapped = set()
        for i in range(count):
            at = phoff + i * entsize
            if is64:
                kind, _, offset, vaddr, _, filesz, memsz = struct.unpack_from("<IIQQQQQ", data, at)
            else:
                kind, offset, vaddr, _, filesz, memsz = struct.unpack_from("<IIIIII", data, at)
            if kind != 1 or memsz == 0:
                continue
            for page in range(vaddr // PAGE * PAGE, vaddr + memsz, PAGE):
                if page not in mapped:
                    self.mu.mem_map(page, PAGE)
                    mapped.add(page)
            self.mu.mem_write(vaddr, data[offset:offset + filesz])

    def enable_fp(self):
        a = self.arch
        if a.uc_arch == uc.UC_ARCH_X86:
            self.mu.reg_write(X86.UC_X86_REG_CR4, self.mu.reg_read(X86.UC_X86_REG_CR4) | 0x600)
        elif a.uc_arch == uc.UC_ARCH_ARM64:
            self.mu.reg_write(A64.UC_ARM64_REG_CPACR_EL1, self.mu.reg_read(A64.UC_ARM64_REG_CPACR_EL1) | (3 << 20))
        elif a.uc_arch == uc.UC_ARCH_ARM:
            self.mu.reg_write(ARM.UC_ARM_REG_C1_C0_2, self.mu.reg_read(ARM.UC_ARM_REG_C1_C0_2) | (0xF << 20))
            self.mu.reg_write(ARM.UC_ARM_REG_FPEXC, 0x40000000)
        elif a.uc_arch == uc.UC_ARCH_RISCV:
            self.mu.reg_write(RV.UC_RISCV_REG_MSTATUS, self.mu.reg_read(RV.UC_RISCV_REG_MSTATUS) | 0x6000)

    def read(self, name):
        v = self.mu.reg_read(self.arch.reg(name))
        if isinstance(v, tuple):
            v = v[0] | (v[1] << 64)
        return v

    def write(self, name, value, width):
        self.mu.reg_write(self.arch.reg(name), value & ((1 << (8 * width)) - 1))

    def width(self, name):
        if name in self.arch.fprs:
            return {"XMM": 16, "Q": 16}.get(re.match(r"[A-Z]+", name).group(), 8)
        return 4 if self.arch.long_size == 4 or self.arch.uc_mode == uc.UC_MODE_32 else 8

    def start(self, entry, sentinels):
        a = self.arch
        sp = STACK + STACK_SIZE - 0x800
        for name in a.containers():
            self.write(name, sentinels.get(name, 0), self.width(name))
        if a.link is None:
            sp -= a.ptr_size
            self.mu.mem_write(sp, EXIT.to_bytes(a.ptr_size, "little"))
        else:
            self.mu.reg_write(a.reg(a.link), EXIT)
        self.mu.reg_write(a.reg(a.sp), sp)
        return sp

    def run(self, entry, until):
        """Run from `entry`; the address it stopped at, or None on a fault.
        A run that stops anywhere but `until` ran out of steps or faulted, and
        what it left in the registers says nothing."""
        try:
            self.mu.emu_start(entry, until, count=200000)
        except uc.UcError:
            return None
        return self.mu.reg_read(self.arch.reg(self.arch.pc))

    def piece(self, p, sp, size=None):
        """The bytes kuna's storage piece names, read from the machine: `size`
        of them for an x87 register, which holds the value at its own width."""
        if p["space"] == "stack":
            return bytes(self.mu.mem_read(sp + p["offset"], p["size"]))
        name = p.get("name") or ""
        if self.arch.uc_arch == uc.UC_ARCH_X86 and re.fullmatch(r"ST\d", name):
            top = (self.mu.reg_read(X86.UC_X86_REG_FPSW) >> 11) & 7
            physical = (top + int(name[2])) % 8
            return x87(self.mu.reg_read(getattr(X86, f"UC_X86_REG_FP{physical}")), size or p["size"])
        q = re.fullmatch(r"q(\d+)", name.lower())
        if self.arch.uc_arch == uc.UC_ARCH_ARM and q:
            n = int(q.group(1))
            return b"".join(self.read(f"D{2 * n + k}").to_bytes(8, "little") for k in (0, 1))[:p["size"]]
        found = self.arch.alias(name) or self.arch.alias(p.get("base") or "")
        if not found:
            return None
        reg, off, _ = found
        v = self.read(reg)
        return ((v >> (8 * off)) & ((1 << (8 * p["size"])) - 1)).to_bytes(p["size"], "little")

    def flip(self, spot, sp):
        """Change every byte of one storage spot (`spots`)."""
        slot = re.fullmatch(r"stack\[(0x[0-9a-f]+)\]", spot)
        if slot:
            at = sp + int(slot.group(1), 16)
            old = bytes(self.mu.mem_read(at, self.arch.ptr_size))
            self.mu.mem_write(at, bytes(b ^ 0xA5 for b in old))
        elif spot == "ST0":
            top = (self.mu.reg_read(X86.UC_X86_REG_FPSW) >> 11) & 7
            reg = getattr(X86, f"UC_X86_REG_FP{top}")
            v = self.mu.reg_read(reg)
            mantissa, exponent = (v[0], v[1]) if isinstance(v, tuple) else (v & (1 << 64) - 1, v >> 64)
            self.mu.reg_write(reg, (mantissa ^ (0x3F << 56), exponent))
        else:
            w = self.width(spot)
            self.write(spot, self.read(spot) ^ int.from_bytes(b"\xa5" * w, "little"), w)

    def location(self, loc, sp):
        parts = []
        single = loc["size"] if len(loc["pieces"]) == 1 else None
        for p in reversed(loc["pieces"]):
            got = self.piece(p, sp, single)
            if got is None:
                return None, p.get("name") or p.get("base")
            parts.append(got)
        return b"".join(parts), None


STACK_SPAN = 0x100


def spots(arch):
    """Every storage a value can be passed or returned in: each register, the
    x87 top of stack on i386, and each stack slot above the stack pointer."""
    out = arch.containers() + (["ST0"] if arch.name == "x86" else [])
    return out + [f"stack[{o:#x}]" for o in range(0, STACK_SPAN, arch.ptr_size)]


def spots_of(arch, loc):
    """The spots kuna's storage for one value lies in."""
    out = set()
    for p in loc["pieces"]:
        if p["space"] == "stack":
            n = arch.ptr_size
            out.update(f"stack[{o:#x}]" for o in range(p["offset"] // n * n, p["offset"] + p["size"], n))
            continue
        name = p.get("name") or ""
        q = re.fullmatch(r"q(\d+)", name.lower())
        if arch.uc_arch == uc.UC_ARCH_X86 and re.fullmatch(r"ST\d", name):
            out.add(name.upper())
        elif arch.uc_arch == uc.UC_ARCH_ARM and q:
            out.update(f"D{2 * int(q.group(1)) + k}" for k in range((p["size"] + 7) // 8))
        else:
            found = arch.alias(name) or arch.alias(p.get("base") or "")
            out.add(found[0] if found else name)
    return out


def readers(m, arch, entry, until, sp, outs):
    """Where the compiled code reads each value it stores. Runs from `entry`
    to `until` once as the machine is, then once per spot with that spot's
    bytes changed; a stored value that changes was read from that spot. `outs`
    lists each global the code stores a value in, as (address, size).

    Returns (stored, reads, sp, pc): what each global received on the
    unchanged run, the spots each was read from, and where that run left the
    stack pointer and stopped. `stored` is None when it did not reach `until`.
    A changed run that does not reach `until` (the return address, a saved
    register) says nothing about the values and is left out."""
    ctx = m.mu.context_save()
    low = sp - 0x400
    saved = bytes(m.mu.mem_read(low, 0x800))

    def run(spot):
        m.mu.context_restore(ctx)
        m.mu.mem_write(low, saved)
        for at, size in outs:
            m.mu.mem_write(at, b"\0" * size)
        if spot:
            m.flip(spot, sp)
        pc = m.run(entry, until)
        return pc, [bytes(m.mu.mem_read(at, size)) for at, size in outs] if pc == until else None

    pc, stored = run(None)
    if stored is None:
        return None, None, None, pc
    after = m.mu.reg_read(arch.reg(arch.sp))
    reads = [[] for _ in outs]
    for spot in spots(arch):
        _, got = run(spot)
        for i, value in enumerate(got or []):
            if value != stored[i]:
                reads[i].append(spot)
    return stored, reads, after, pc


def judge(arch, where, loc, got, want, stored, reads, side):
    """One value's finding: kuna's storage `loc` holding `got` against the
    compiled code, which stored `stored` after reading it from `reads`. Two
    storages can hold the same bits (a scratch register the compiler built the
    constant in), so the storage the code reads is compared, not only the bits."""
    if stored != want:
        return "unsupported", where, f"the compiled {side} stores {stored.hex()}, not the {want.hex()} passed"
    if not reads:
        return "unsupported", where, f"changing no register or stack slot changes what the compiled {side} stores"
    if spots_of(arch, loc) != set(reads):
        return "mismatch", where, f"kuna reads it from {describe(loc)}; the compiled {side} reads it from {' + '.join(reads)}"
    if got != want:
        return "mismatch", where, (f"kuna reads it from {describe(loc)}, which holds {got.hex()}; the compiled {side} "
                                   f"reads {want.hex()} from there, so kuna's pieces are out of order or misplaced")
    return "match", where, describe(loc)


def x87(reg, size):
    """An x87 register as the IEEE value of `size` bytes it holds."""
    mantissa, exponent = (reg[0], reg[1]) if isinstance(reg, tuple) else (reg & (1 << 64) - 1, reg >> 64)
    sign = -1.0 if exponent & 0x8000 else 1.0
    e = exponent & 0x7FFF
    value = 0.0 if e == 0 and mantissa == 0 else sign * mantissa * 2.0 ** (e - 16383 - 63)
    return struct.pack("<f" if size == 4 else "<d", value)


def check_params(arch, m, symbols, models, findings):
    for name, params in PARAM_CASES.items():
        model = models.get(f"sink_{name}")
        if model is None:
            findings.append(("unsupported", f"sink_{name}", "kuna did not decompile it"))
            continue
        m.start(symbols[f"probe_{name}"], {})
        pc = m.run(symbols[f"probe_{name}"], symbols[f"sink_{name}"])
        if pc != symbols[f"sink_{name}"]:
            findings.append(("unsupported", f"probe_{name}", f"did not reach sink_{name}: {stopped(pc)}"))
            continue
        sp = m.mu.reg_read(arch.reg(arch.sp))
        if len(model["params"]) != len(params):
            findings.append(("mismatch", f"sink_{name}", f"kuna's prototype has {len(model['params'])} parameters, "
                             f"the declaration {len(params)}"))
            continue
        if arch.link:
            m.mu.reg_write(arch.reg(arch.link), EXIT)
        else:
            m.mu.mem_write(sp, EXIT.to_bytes(arch.ptr_size, "little"))
        wants = [marker(arch, t, i)[1] for i, t in enumerate(params)]
        held = [m.location(loc, sp) for loc in model["params"]]
        outs = [(symbols[f"out_{name}_{i}"], len(w)) for i, w in enumerate(wants)]
        stored, reads, after, pc = readers(m, arch, symbols[f"sink_{name}"], EXIT, sp, outs)
        for i, (t, loc) in enumerate(zip(params, model["params"])):
            where = f"sink_{name} parameter {i + 1} ({t})"
            got, unmapped = held[i]
            if loc["size"] != len(wants[i]):
                findings.append(("mismatch", where, f"kuna gives it {loc['size']} bytes, the ABI {len(wants[i])}"))
            elif unmapped:
                findings.append(("unsupported", where, f"no Unicorn register for {unmapped}"))
            elif stored is None:
                findings.append(("unsupported", where, f"sink_{name} did not return: {stopped(pc)}"))
            else:
                findings.append(judge(arch, where, loc, got, wants[i], stored[i], reads[i], "callee"))
        if stored is None:
            findings.append(("unsupported", f"sink_{name} stack cleanup", f"did not return: {stopped(pc)}"))
        elif after - sp != model["extrapop"]:
            findings.append(("mismatch", f"sink_{name} stack cleanup",
                             f"kuna's extrapop is {model['extrapop']}, the compiled callee pops {after - sp}"))
        else:
            findings.append(("match", f"sink_{name} stack cleanup", f"extrapop {after - sp}"))


def check_returns(arch, m, symbols, models, findings):
    """Each `use_*` probe calls a `ret_*` function and stores what it returns;
    the run stops where the call returns to, kuna's output storage is read
    there, and the rest of the probe shows where the caller reads the value."""
    for t in RETURN_CASES:
        key = t.replace(" ", "_").replace("*", "p")
        fn = f"ret_{key}"
        if fn not in symbols:
            continue
        model = models.get(fn)
        if model is None or model.get("output") is None:
            findings.append(("unsupported", fn, "kuna gives it no output"))
            continue
        _, want = marker(arch, t, 5)
        loc = model["output"]
        where = f"{fn} return ({t})"
        if loc["size"] != len(want):
            findings.append(("mismatch", where, f"kuna gives it {loc['size']} bytes, the ABI {len(want)}"))
            continue
        use = symbols[f"use_{key}"]
        sp = m.start(use, {})
        pc = m.run(use, symbols[fn])
        if pc != symbols[fn]:
            findings.append(("unsupported", where, f"use_{key} did not reach {fn}: {stopped(pc)}"))
            continue
        sp = m.mu.reg_read(arch.reg(arch.sp))
        back = m.read(arch.link) if arch.link else int.from_bytes(bytes(m.mu.mem_read(sp, arch.ptr_size)), "little")
        pc = m.run(symbols[fn], back)
        if pc != back:
            findings.append(("unsupported", where, f"did not return: {stopped(pc)}"))
            continue
        sp = m.mu.reg_read(arch.reg(arch.sp))
        got, unmapped = m.location(loc, sp)
        if unmapped:
            findings.append(("unsupported", where, f"no Unicorn register for {unmapped}"))
            continue
        stored, reads, _, pc = readers(m, arch, back, EXIT, sp, [(symbols[f"outret_{key}"], len(want))])
        if stored is None:
            findings.append(("unsupported", where, f"use_{key} did not return: {stopped(pc)}"))
        else:
            findings.append(judge(arch, where, loc, got, want, stored[0], reads[0], "caller"))


def covered(arch, pieces):
    """Bytes of each container kuna's pieces cover, as {container: set(bytes)}."""
    out = {}
    for p in pieces:
        if p["space"] == "stack":
            continue
        found = arch.alias(p.get("name") or "") or arch.alias(p.get("base") or "")
        if found:
            reg, off, size = found
            out.setdefault(reg, set()).update(range(off, off + p["size"]))
    return out


def check_preserved(arch, m, symbols, models, findings):
    """Each `keep_*` probe holds many values across a call to `touch`, which a
    stub replaces to clobber chosen register bytes. Checked: the registers kuna
    lists as `unaffected` come back unchanged; clobbering everything else, or
    only what kuna lists as `killedbycall`, leaves the result alone; and which
    `unaffected` registers some probe exercised at all."""
    exercised, listed = set(), {}
    for probe in keep_probes(arch):
        if models.get(probe) is None:
            findings.append(("unsupported", probe, "kuna did not decompile it"))
            continue
        got = check_probe(arch, m, symbols, models[probe], probe, findings)
        if got is None:
            continue
        keep_bytes, used = got
        listed.update(keep_bytes)
        exercised |= used
    for reg in sorted(listed, key=lambda r: arch.containers().index(r) if r in arch.containers() else -1):
        if reg not in arch.containers() or reg.lower() in CONTROL:
            continue
        if reg in exercised:
            findings.append(("match", f"exercises {reg}", "a probe keeps a value there across the call"))
        else:
            findings.append(("unexercised", f"exercises {reg}",
                             "no probe keeps a value there, so whether callers may rely on it is not tested"))


def check_probe(arch, m, symbols, model, probe, findings):
    unaffected = [p for p in model["unaffected"] if p["space"] != "stack"]
    keep_bytes = covered(arch, unaffected)
    killed_bytes = covered(arch, [p for p in model["killedbycall"] if p["space"] != "stack"])
    sentinels = {n: 0x5A5A0000 + 0x1111 * i | (0xA5A5A5A5 << 32) for i, n in enumerate(arch.containers())}
    args = [0x1234, 0x77, 0x31, 0x5]
    clobberable = [r for r in arch.containers() if r not in (arch.sp, arch.pc)]

    def everything_but(kept):
        return {r: set(range(m.width(r))) - kept.get(r, set()) for r in clobberable}

    def call(clobber):
        def hook(mu, address, size, _):
            ret = mu.reg_read(arch.reg(arch.link)) if arch.link else int.from_bytes(
                mu.mem_read(mu.reg_read(arch.reg(arch.sp)), arch.ptr_size), "little")
            for reg, hit in clobber.items():
                width, old, new = m.width(reg), m.read(reg), 0
                for b in range(width):
                    byte = (0xC3 ^ b ^ len(reg)) if b in hit else (old >> (8 * b)) & 0xFF
                    new |= byte << (8 * b)
                m.write(reg, new, width)
            if not arch.link:
                mu.reg_write(arch.reg(arch.sp), mu.reg_read(arch.reg(arch.sp)) + arch.ptr_size)
            mu.reg_write(arch.reg(arch.pc), ret)

        handle = m.mu.hook_add(uc.UC_HOOK_CODE, hook, begin=symbols["touch"], end=symbols["touch"])
        try:
            sp = m.start(symbols[probe], sentinels)
            for value, loc in zip(args, model["params"]):
                p = loc["pieces"][0]
                if p["space"] == "stack":
                    m.mu.mem_write(sp + p["offset"], value.to_bytes(p["size"], "little"))
                else:
                    reg = (arch.alias(p.get("name") or "") or arch.alias(p.get("base") or ""))[0]
                    m.write(reg, value, m.width(reg))
            if m.run(symbols[probe], EXIT) != EXIT:
                return None
            return m.location(model["output"], sp)[0]
        finally:
            m.mu.hook_del(handle)

    reference = call({})
    if reference is None:
        findings.append(("unsupported", probe, "did not return"))
        return None
    after = {n: m.read(n) for n in arch.containers()}
    for reg, held in sorted(keep_bytes.items()):
        if reg not in after:
            continue
        mask = sum(0xFF << (8 * b) for b in held)
        name = next((p.get("name") for p in unaffected if (arch.alias(p.get("name") or "") or ("",))[0] == reg), reg)
        if (after[reg] ^ sentinels.get(reg, 0)) & mask:
            kind = "control" if name.lower() in CONTROL else "mismatch"
            findings.append((kind, f"{probe} preserves {name}",
                             f"kuna lists {name} as unaffected; the compiled function returns with it changed"))
        else:
            findings.append(("match", f"{probe} preserves {name}", "unaffected"))
    for reg in sorted(set(keep_bytes) & set(killed_bytes)):
        if keep_bytes[reg] & killed_bytes[reg]:
            findings.append(("mismatch", f"killedbycall {reg}", "kuna lists it as both unaffected and killed by a call"))
    for label, clobber, claim in (
            (f"{probe} across a call", everything_but(keep_bytes), "which kuna does not list as unaffected"),
            (f"{probe} across a killing call", {r: b for r, b in killed_bytes.items() if r in clobberable},
             "which kuna lists as killed by a call")):
        if not any(clobber.values()):
            findings.append(("unexercised", label, f"no register {claim}"))
            continue
        if call(clobber) == reference:
            findings.append(("match", label, f"keeps nothing across the call in registers {claim}"))
            continue
        culprits = [r for r in clobber if clobber[r] and call({r: clobber[r]}) != reference]
        findings.append(("mismatch", label, f"the compiled code keeps a value across the call in "
                         f"{', '.join(culprits) or 'a combination of registers'}, {claim}"))
    used = {r for r in keep_bytes if r in clobberable and call({r: keep_bytes[r]}) != reference}
    return keep_bytes, used


def stopped(pc):
    return "a fault" if pc is None else f"stopped at {pc:#x}"


def describe(loc):
    return " + ".join(p.get("name") or p.get("base") or f"stack[{p['offset']:#x}]" if p["space"] != "stack"
                      else f"stack[{p['offset']:#x}]" for p in loc["pieces"])


def check_arch(arch, semcheck, sleighpath, keep_dir=None, plant=None):
    """Every finding for one architecture. `plant`, if given, edits kuna's
    models before they are compared: the tests plant model faults with it."""
    work = Path(keep_dir) / arch.name if keep_dir else Path(tempfile.mkdtemp(prefix=f"kuna-cspec-{arch.name}-"))
    work.mkdir(parents=True, exist_ok=True)
    try:
        elf, symbols, decls = build(arch, work)
        functions = [f for f in symbols if f.startswith(("sink_", "ret_", "keep_"))]
        models = kuna_models(elf, functions, decls, semcheck, sleighpath)
        if plant:
            plant(models)
        findings = []
        m = Machine(arch, elf)
        check_params(arch, m, symbols, models, findings)
        check_returns(arch, m, symbols, models, findings)
        check_preserved(arch, m, symbols, models, findings)
        model = next(iter(models.values()), {}).get("model")
        return model, findings
    finally:
        if not keep_dir:
            shutil.rmtree(work, ignore_errors=True)


def load_known(path):
    """Mismatches already triaged, keyed by (arch, where), with the reason."""
    if not path or not Path(path).exists():
        return {}
    return {(k["arch"], k["where"]): k for k in json.loads(Path(path).read_text())}


def classify(arch, findings, known):
    """Mark a triaged finding `known` only when its kind and its whole text are
    the ones triaged, so a different fault at the same place still fails.
    A known entry whose finding changed is `changed`; one that now matches is
    `fixed`, so the list is pruned when kuna's model is."""
    out = []
    for kind, where, what in findings:
        entry = known.get((arch, where))
        if entry and kind == entry["kind"] and what == entry["what"]:
            kind, what = "known", f"{what} [{entry['reason']}]"
        elif entry and kind == "match":
            kind, what = "fixed", f"listed as known, now matches: {what}"
        elif entry:
            kind, what = "changed", f"listed as known {entry['kind']} ({entry['what']}), now {kind}: {what}"
        out.append((kind, where, what))
    return out


FAILING = ("mismatch", "unsupported", "fixed", "changed")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--arch", action="append", choices=sorted(ARCHES))
    ap.add_argument("--semcheck", default=os.environ.get("KUNA_SEMCHECK", ROOT / "decompiler/target/release/kuna-semcheck"))
    ap.add_argument("--sleighpath")
    ap.add_argument("--known", default=Path(__file__).with_name("cspec_known.json"),
                    help="triaged mismatches that do not fail the run")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--keep", help="keep the probe sources and binaries under this directory")
    ap.add_argument("--all", action="store_true", help="print matches too")
    args = ap.parse_args(argv)
    known = load_known(args.known)
    bad = 0
    for name in args.arch or sorted(ARCHES):
        model, findings = check_arch(ARCHES[name], args.semcheck, args.sleighpath, args.keep)
        counts = {}
        for kind, where, what in classify(name, findings, known):
            counts[kind] = counts.get(kind, 0) + 1
            if args.json:
                print(json.dumps({"arch": name, "model": model, "kind": kind, "where": where, "what": what}))
            elif kind != "match" or args.all:
                print(f"{name:9} {kind:11} {where}: {what}")
        bad += sum(counts.get(k, 0) for k in FAILING)
        if not args.json:
            summary = ", ".join(f"{k} {v}" for k, v in sorted(counts.items()))
            print(f"{name:9} model {model}: {summary}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
