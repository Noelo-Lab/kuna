//! (kuna) `regoffset` — a constant an instruction adds to a register, or to its
//! own address, is an offset and not an address.
//!
//! # The gap
//!
//! [`super::xrefs`] files a constant of one instruction's p-code as a reference
//! when it is large enough to be an address and lands in a mapped section. That
//! test does not ask what the instruction does with the constant:
//!
//! ```text
//! 0x10000  lhz r3,0x3268(r3)   ; u = r3 + 0x3268; r3 = *u
//! 0x10440  ldr r0,[pc,r0]      ; u = 0x10440 + 8; v = u + r0; r0 = *v
//! ```
//!
//! The first reads a field 0x3268 bytes into whatever `r3` points at. In an
//! image that maps 0x3268 (a shared object is linked at 0, firmware often is)
//! it was filed as a reference to that address. The second names its own
//! address as SLEIGH spells the PC, and was filed as a reference to itself.
//!
//! # The rule
//!
//! Two shapes are offsets:
//!
//!  * **PC arithmetic.** An `INT_ADD` of the instruction's own address and
//!    another value it knows is the PC as an A32 register read spells it
//!    (`inst_start + 8`) or a RISC-V `auipc`. Neither half is a reference:
//!    [`super::kuna_regcarry`] and [`super::kuna_picpool`] file the address the
//!    sum goes on to form. An instruction that transfers control and copies
//!    its own address into a register leaves a link value (SPARC `call`).
//!    So is the address a trap hands the processor (`udf`), or an instruction
//!    copies into a register that records where it runs (x87's instruction
//!    pointer). This holds in every image.
//!  * **A register displacement.** A constant added to, or subtracted from, a
//!    value the instruction does not know is a distance from it, where the sum
//!    is kept: read through, left in a register, or handed to an operation
//!    of the processor's own (`pref`, `prfm`). This holds only where the
//!    constant cannot be an address ([`has_displacements_only`]): in a
//!    position-independent image, whose code forms no address from a link-time
//!    number, on a machine whose instructions cannot carry a whole address.
//!    x86's `mov eax,[ebx*4+0x804a000]` and m68k's `jmp tbl(pc,d0.w)` do carry
//!    a table's address beside an index, and so may `lwz r3,0x3268(r4)` in
//!    firmware linked at 0, where one instruction does not tell a table from a
//!    field: a fixed-address image keeps those rows. Option `regoffset all`
//!    reads them as displacements in every ELF image of those machines, an
//!    estimate that loses such addresses.
//!    Position-independent MIPS code needs more than the instruction, since the
//!    register may hold page 0 of the GOT; [`super::kuna_mipspage`] decides
//!    there after the walk.
//!
//! A constant is an offset only if every use the instruction makes of it is
//! one: the flag ops beside the sum, and arithmetic on the constant alone
//! (A32's carry out of a rotated immediate), are part of the same use, and a
//! copy into a temporary is followed. A constant the instruction also moves
//! whole into a register, reads through, or only compares stays a reference.
//!
//! So does one added to a zero, which is the address it looks like: PowerPC
//! `lhz r3,0x3268(0)` lifts to `0 + 0x3268`, and MIPS `lhu v0,0x3268(zero)`
//! reads the register hard-wired to zero. An instruction's own address plus
//! zero (RISC-V `auipc a0,0`, lifted as `(0 << 12) + pc`) is that address, as
//! `adr x0,.` is.

use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use object::Architecture;

use super::xrefs::{links, FullOp};

/// Is a constant beside a register in the code of `view` always a displacement
/// field, never an address? A position-independent ELF image on one of the
/// fixed-width families whose instructions are no wider than their addresses.
///
/// An `ET_DYN` image whose code the loader relocates (`DT_TEXTREL`) was not
/// built position-independent: its instructions hold addresses, and it keeps
/// its rows like a fixed-address image.
///
/// (kuna `regoffset`) `all` takes every ELF image of those families instead: an
/// estimate, since a fixed-address image can form a true address beside an
/// index register.
pub(super) fn has_displacements_only(view: &dyn crate::kuna_imageview::ImageView, all: bool) -> bool {
    use object::{Object, ObjectSection};
    view.object().is_some_and(|file| {
        let relocated = |at: u64| {
            file.sections().any(|s| s.kind() == object::SectionKind::Text && at >= s.address() && at - s.address() < s.size())
        };
        file.format() == object::BinaryFormat::Elf
            && (all
                || file.kind() == object::ObjectKind::Dynamic
                    && !file.dynamic_relocations().is_some_and(|mut relocs| relocs.any(|(at, _)| relocated(at))))
    }) && matches!(
        view.architecture(),
        Architecture::Aarch64
            | Architecture::Aarch64_Ilp32
            | Architecture::Arm
            | Architecture::LoongArch32
            | Architecture::LoongArch64
            | Architecture::Mips
            | Architecture::Mips64
            | Architecture::Mips64_N32
            | Architecture::PowerPc
            | Architecture::PowerPc64
            | Architecture::Riscv32
            | Architecture::Riscv64
            | Architecture::Sparc
            | Architecture::Sparc32Plus
            | Architecture::Sparc64
    )
}

/// What the rule knows of the instruction beside its p-code.
pub(super) struct Site<'a> {
    /// The instruction's address.
    pub(super) vma: u64,
    /// The register hard-wired to zero, where the machine has one.
    pub(super) zeros: &'a [VarnodeData],
    /// [`has_displacements_only`] of the image.
    pub(super) displacements: bool,
    /// The registers that record the address of the instruction being run
    /// (x86's FPU instruction pointer).
    pub(super) records: &'a [VarnodeData],
}

impl Site<'_> {
    /// A site at which nothing is an offset.
    #[cfg(test)]
    pub(super) fn none() -> Self {
        Site { vma: 0, zeros: &[], displacements: false, records: &[] }
    }
}

/// Is the constant `value` only an offset in the instruction at `site`, whose
/// p-code is `ops`?
pub(super) fn is_offset(ops: &[FullOp], value: u64, site: &Site) -> bool {
    let mut carriers: Vec<&VarnodeData> = Vec::new();
    let (mut pc, mut displaced) = (false, false);
    for (at, op) in ops.iter().enumerate() {
        let skip_first = matches!(
            op.opcode,
            OpCode::CPUI_LOAD
                | OpCode::CPUI_STORE
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_CALL
        );
        let mut copied = false;
        for (slot, vn) in op.ins.iter().enumerate() {
            if skip_first && slot == 0 {
                continue;
            }
            if !(is_constant(vn) && vn.offset == value) && !carriers.contains(&vn) {
                continue;
            }
            match use_of(ops, at, slot, site) {
                Use::Pc => pc = true,
                Use::Displaced => displaced = true,
                Use::Beside => {}
                Use::Copied => copied = true,
                Use::Whole => return false,
            }
        }
        // A temporary written with anything else no longer carries the constant.
        if let Some(out) = &op.out {
            carriers.retain(|c| *c != out);
            if copied {
                carriers.push(out);
            }
        }
    }
    pc || (displaced && site.displacements)
}

/// What one input of an op does with the constant it carries.
enum Use {
    /// One half of the instruction's own address plus a known value, or the
    /// link value of an instruction that transfers control.
    Pc,
    /// Added to or subtracted from a value the instruction does not know, the
    /// sum kept.
    Displaced,
    /// A flag of such a sum, or arithmetic among known values that yields
    /// another number: no use of its own.
    Beside,
    /// Copied into a temporary, whose uses decide.
    Copied,
    /// Anything else: moved into a register, read through, compared.
    Whole,
}

fn use_of(ops: &[FullOp], at: usize, slot: usize, site: &Site) -> Use {
    let op = &ops[at];
    let own = |vn: &VarnodeData| site.vma != 0 && is_constant(vn) && vn.offset == site.vma;
    if op.opcode == OpCode::CPUI_COPY {
        return match &op.out {
            Some(out) if is_temporary(out) => Use::Copied,
            _ if op.ins.first().is_some_and(own) && (links(ops) || op.out.as_ref().is_some_and(|out| site.records.iter().any(|r| within(out, r)))) => Use::Pc,
            _ => Use::Whole,
        };
    }
    // The address a trap is told it runs at: `udf` lifts to an operation of
    // the processor's own that takes it and yields where to go next.
    if op.opcode == OpCode::CPUI_CALLOTHER && op.ins.get(slot).is_some_and(own) {
        let traps = op.out.as_ref().is_some_and(|out| {
            ops[at + 1..].iter().any(|next| next.opcode == OpCode::CPUI_BRANCHIND && next.ins.first() == Some(out))
        });
        return if traps { Use::Pc } else { Use::Whole };
    }
    let [a, b] = op.ins.as_slice() else { return Use::Whole };
    let other = if slot == 0 { b } else { a };
    if is_known(ops, at, other, site.zeros) {
        return match op.opcode {
            // Its own address plus zero is that address (`auipc a0,0`).
            OpCode::CPUI_INT_ADD if (own(a) || own(b)) && !is_zero(ops, at, other, site.zeros) => Use::Pc,
            OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_SUBPIECE => Use::Beside,
            _ => Use::Whole,
        };
    }
    match op.opcode {
        OpCode::CPUI_INT_ADD if is_kept(ops, at) => Use::Displaced,
        OpCode::CPUI_INT_SUB if slot == 1 && is_kept(ops, at) => Use::Displaced,
        OpCode::CPUI_INT_CARRY | OpCode::CPUI_INT_SCARRY | OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL => {
            Use::Beside
        }
        OpCode::CPUI_INT_SBORROW if slot == 1 => Use::Beside,
        _ => Use::Whole,
    }
}

/// Is the result of `ops[at]` kept: written to a register, or to a temporary
/// that is read through or moved on into a register, itself or through
/// another temporary (MIPS copies a load's address once more, and truncates it
/// where registers are wider than addresses; an unpaired `lwl` aligns it
/// first), or handed to an operation of the processor's own (`pref`, `prfm`)?
/// A sum only its flags read (`cmp`, `cmn`) is a comparison.
fn is_kept(ops: &[FullOp], at: usize) -> bool {
    let wide = |vn: &VarnodeData| !is_temporary(vn) && vn.size > 1;
    let Some(out) = &ops[at].out else { return false };
    if wide(out) {
        return true;
    }
    // A later write of the temporary ends its life, after that op's own read.
    let life = ops[at + 1..].iter().position(|op| op.out.as_ref() == Some(out)).map_or(ops.len(), |end| at + 1 + end);
    (at + 1..ops.len().min(life + 1)).any(|next| {
        let op = &ops[next];
        op.ins.contains(out)
            && (matches!(
                op.opcode,
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE | OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER
            ) || op.out.as_ref().is_some_and(wide)
                || (matches!(
                    op.opcode,
                    OpCode::CPUI_COPY
                        | OpCode::CPUI_SUBPIECE
                        | OpCode::CPUI_INT_ZEXT
                        | OpCode::CPUI_INT_SEXT
                        | OpCode::CPUI_INT_AND
                        | OpCode::CPUI_INT_SUB
                        | OpCode::CPUI_INT_ADD
                ) && is_kept(ops, next)))
    })
}

/// Does the instruction compute `vn`, an input of `ops[before]`, from constants
/// and zero registers alone? Another register it did not write, and anything
/// it loaded, is unknown.
fn is_known(ops: &[FullOp], before: usize, vn: &VarnodeData, zeros: &[VarnodeData]) -> bool {
    if is_constant(vn) {
        return true;
    }
    let Some(def) = ops[..before].iter().rposition(|op| op.out.as_ref() == Some(vn)) else {
        return zeros.iter().any(|z| within(vn, z));
    };
    let pure = !matches!(
        ops[def].opcode,
        OpCode::CPUI_LOAD | OpCode::CPUI_CALLOTHER | OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL
    );
    pure && ops[def].ins.iter().all(|i| is_known(ops, def, i, zeros))
}

/// Is `vn`, an input of `ops[before]`, a constant zero, (part of) a register
/// that always holds zero, or a temporary the instruction made of a zero
/// (RISC-V lifts `auipc`'s immediate as `0 << 12`)?
fn is_zero(ops: &[FullOp], before: usize, vn: &VarnodeData, zeros: &[VarnodeData]) -> bool {
    if is_constant(vn) {
        return vn.offset == 0;
    }
    let Some(def) = ops[..before].iter().rposition(|op| op.out.as_ref() == Some(vn)) else {
        return zeros.iter().any(|z| within(vn, z));
    };
    // Each of these maps a zero first operand to zero, whatever the second is.
    matches!(
        ops[def].opcode,
        OpCode::CPUI_COPY
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
    ) && ops[def].ins.first().is_some_and(|first| is_zero(ops, def, first, zeros))
}

/// Do the bytes of `vn` lie inside `whole`?
fn within(vn: &VarnodeData, whole: &VarnodeData) -> bool {
    same_space(vn, whole)
        && vn.offset >= whole.offset
        && vn.offset + u64::from(vn.size) <= whole.offset + u64::from(whole.size)
}

fn same_space(a: &VarnodeData, b: &VarnodeData) -> bool {
    matches!((&a.space, &b.space), (Some(a), Some(b)) if std::rc::Rc::ptr_eq(a, b))
}

fn is_constant(vn: &VarnodeData) -> bool {
    vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

fn is_temporary(vn: &VarnodeData) -> bool {
    vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL)
}

#[cfg(test)]
#[path = "kuna_regoffset_tests.rs"]
mod tests;
