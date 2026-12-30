//! (kuna) `regcarry` — carry a register's constant to the instructions that
//! fall after it, so an address a fixed-width ISA builds in two instructions is
//! a reference.
//!
//! # The gap
//!
//! [`super::xrefs`] reads a reference out of one instruction's p-code. That is
//! the whole answer where one instruction can hold a whole address — x86-64's
//! `lea rdi,[rip+0x36a]` lifts to `RDI = COPY 0x13c9:8` — and no answer where
//! it cannot:
//!
//! ```text
//! 0x100000418  adrp x0, 0x100000000    ; x0 = the page
//! 0x10000041c  add  x0, x0, #0x488     ; x0 = 0x100000488, "AUDIT_STATIC_LABEL"
//!
//! 0x111a2      lui  a1, 0x12           ; a1 = 0x12000
//! 0x111a6      lw   a1, 0x1d0(a1)      ; reads 0x121d0, audit_global
//! ```
//!
//! Neither instruction names the datum: the first holds a page (or the high
//! twenty bits), the second a register plus a twelve-bit offset. AArch64
//! `adrp`, RISC-V `lui`/`auipc`, MIPS `lui`, PowerPC `lis` and ARM `add rX,pc`
//! all spell an address that way, so every string, global and function pointer
//! a program formed with them was referenced by nothing.
//!
//! # The rule
//!
//! A register an instruction leaves holding a constant that could be an address
//! or its high part — the `checkOperands` floor: at least 4096 and not a byte
//! mask — or a value relative to the PC of any size, is carried to the
//! instruction's fall-through, and each instruction that receives it evaluates
//! its own p-code with the carried values seeded. A carried value lives for at
//! most [`MAX_HOPS`] instructions, is dropped when its register is written with
//! anything the evaluation cannot follow, and survives a call only in a register
//! the calling convention preserves and the call instruction itself did not
//! write (a link register). Three shapes are read, as [`super::kuna_picbase`]
//! reads them:
//!
//!  * the address a `LOAD` reads, a [`XrefKind::Read`];
//!  * the address a `STORE` writes, a [`XrefKind::Write`];
//!  * an address an `INT_ADD`/`INT_SUB` composes into a whole register —
//!    `add x0,x0,#0x488` — a [`XrefKind::Data`]: forming an address is not
//!    reading it;
//!  * the slot a `CALLIND` takes its destination from, a [`XrefKind::Call`].
//!    A pointer-width load from a reference leaves its register holding the
//!    word at that address, so `adrp x16,_malloc@GOTPAGE; ldr x16,[x16,..];
//!    blr x16` and `mov rax,[rip+slot]; call rax` call through the slot, as
//!    x86's `call [rip+slot]` does in one instruction (GH #1376). The load
//!    stays the read it is. The word itself is unknown: nothing composes it
//!    into an address, and only a copy of it is still the slot's word.
//!
//! Only a value a carried register contributed to is reported; a single
//! instruction's own constants are [`super::xrefs`]' to report. An AArch64
//! `adrp` page is one of those, and names whatever datum the page starts with:
//! when an instruction the carry holds across completes it into another address,
//! the page was a step, and [`Tracker::superseded`] withdraws the scan's row,
//! unless the run also uses the page itself — an access at it, or the `add #0`
//! that is the `:lo12:` of a page-aligned symbol.
//! A RISC-V `auipc xN,0` is the same step, with its own address for a page:
//! an `addi`, a load or a `jalr` through the register completes it.
//! The `Data` shape is narrower than the other two because nothing dereferences
//! the value to vouch for it, and the same pair builds integers:
//!
//!  * a copy of a carried value (`mv a1,a0`, which RISC-V spells `addi a1,a0,0`)
//!    is the reference its source already was;
//!  * bitwise composition (`movk`, `ori`) — except a `movt` that completes a
//!    `movw` (below) — and an add narrower than the register it lands in
//!    (RV64's `addiw`, a `w` register) are how a program builds a number;
//!  * a constant subtracted from a carried address biases it (Swift's string
//!    object is its literal less 0x20, `sub x8,x8,#0x20`): the address it came
//!    from stays the reference;
//!  * a value only formed to form another — the middle `add` of an A32 PLT entry,
//!    whose register the very next instruction consumes as a base and overwrites
//!    — is a step, not an address;
//!  * an access that writes its own address back (`ldr pc,[ip,#0x2f0]!`, `lwzu`)
//!    is one reference, the access;
//!  * a call that composes its own fall-through leaves a return address, but
//!    any other instruction that composes the address after it (`la a0,1f`
//!    ending just before `1:`) forms it, as [`super::xrefs`] reads `adr x0,.+4`.
//!
//! The floor tells a number from an address among immediates, so a value
//! computed from the PC is exempt from it everywhere (GH #1364): in a zero-based
//! image `adrp x0,0x0; add x0,x0,#0x378` forms `0x378`. A PC-relative value is
//! one [`super::kuna_pcform`] recomputed from the instruction's encoding
//! (`adrp`'s page 0), or the instruction's own address as the operand of an add
//! (`auipc`'s `(imm << 12) + inst_start`), plus or minus a value that is not
//! one. A difference of two (`sub eax,r13d` after two `lea [rip]`) is a
//! distance, and a mask, a shift or a truncation below 32 bits of one is a
//! number.
//!
//! An ELF `ET_DYN` image is relocated as a whole, so an absolute immediate in it
//! is a number, never an address: `lui s2,0x3; addi s2,s2,-5` in a RISC-V shared
//! object is 12283. There a constant starts a carry only when it was computed
//! from the instruction's own address (`auipc`'s `inst_start + imm`, A32's
//! `pc` read as `inst_start + 8`). x86-64 and AArch64 are exempt: SLEIGH folds
//! their PC-relative operands (`lea rip`, `adrp`) into a plain constant, so the
//! PC is not visible, and neither ISA builds an integer from an add of two
//! immediates.
//!
//! # `movw`/`movt`
//!
//! 32-bit ARM (A32 and Thumb-2) spells a whole address as a pair: `movw r0,
//! #0x698; movt r0,#0x1` leaves `r0 = 0x10698`, a string. The `movw` half is
//! often below the floor, and the `movt` composes it bitwise, so neither of the
//! rules above files it. A 4-byte instruction whose encoding is a `movw` under
//! its own SLEIGH lift (A32 `COPY` of a 4-byte constant at a word-aligned PC,
//! Thumb-2 `INT_ZEXT` of a 2-byte constant) leaves a low half, carried whatever
//! its size. The `movt` that completes it (masking the half with `0xffff` and
//! ORing a constant whose low 16 bits are clear within the same instruction)
//! forms an address, a [`XrefKind::Data`] at the `movt`, when the whole value
//! admits as any other does. Any other use of a half reads it as the constant
//! it was before, and nothing below the floor. A `movw` not read from a
//! little-endian image, or in an `ET_DYN` image, leaves no half.
//!
//! # Where a carried value holds
//!
//! Only along a run that nothing else enters. The walk is breadth-first and
//! decodes an instruction before it has seen every edge into it, so a value is
//! carried on the strength of the edge it arrived by, and each reference it
//! produces records the instructions it travelled through. Once the whole walk
//! has drained, a reference is filed only if none of those instructions is a
//! branch target, a switch case or a function entry — a join, where another
//! path may hand the register a different value. Nothing is carried along a
//! branch edge, and an instruction whose own p-code branches (ARM predication,
//! x86 `rep`) passes on no register it writes. Past a p-code-relative label a
//! value may come from either side of it (`cinc x0,x0,eq` leaves `x0` or
//! `x0 + 1`), so nothing after one is filed.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_decomp::kuna_fasthash::FxBuildHasher;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use smallvec::SmallVec;

use super::kuna_pcform::Formed;
use super::kuna_poolref::PoolImage;
use super::xrefs::{in_range, looks_like_address, FullOp, XrefKind};

/// How many instructions a carried value may reach past the one that formed
/// it. Compilers schedule the two halves of a pair a few instructions apart
/// (and across a call when the register is callee-saved); every hop is one
/// more instruction over which the register is believed.
const MAX_HOPS: usize = 8;

/// How many registers one instruction may carry on.
const MAX_TRACKED: usize = 8;

/// How far past an instruction's own address a constant may lie and still be
/// its materialized PC: A32 reads `pc` as `inst_start + 8`, Thumb as `+ 4`.
const PC_WINDOW: u64 = 16;

/// The narrowest truncation of a PC-relative value that is still an address:
/// a 32-bit register or pointer. The low byte or half of one is a number.
const ADDR_BYTES: u32 = 4;

/// One register the walk carries.
#[derive(Debug, Clone, Copy)]
struct Held {
    off: u64,
    size: u32,
    v: u64,
    /// How many instructions it has reached since it was formed.
    age: u8,
    pc: bool,
    addr: bool,
    /// The [`Found`] `Data` row that formed it, if one did.
    formed: Option<usize>,
    loaded: bool,
    half: bool,
}

/// What one instruction hands its fall-through: the registers, and the
/// instructions the oldest of them has reached so far, most recent last.
#[derive(Debug, Clone, Default)]
struct Carry {
    held: SmallVec<[Held; MAX_TRACKED]>,
    trail: Trail,
}

/// The instructions a carried value has reached.
type Trail = SmallVec<[u64; MAX_HOPS]>;

/// The fixed facts the evaluation reads.
pub(super) struct Machine<'a> {
    reg: Rc<AddrSpace>,
    data: Option<Rc<AddrSpace>>,
    data_index: Option<u64>,
    big_endian: bool,
    /// An `ET_DYN` image on an ISA whose PC-relative operands keep the PC
    /// visible: only a PC-derived constant may start a carry.
    pc_only: bool,
    preserved: &'a [(u64, u64)],
    mapped: &'a [(u64, u64)],
    pool: Option<&'a PoolImage<'a>>,
    /// The width of a pointer, the only load whose result can be a callee.
    ptr: u32,
    /// AArch64's code, whose `adrp` forms a page the instruction completing
    /// it supersedes.
    code: Option<PoolImage<'a>>,
    /// 32-bit little-endian ARM's code, whose `movw` leaves a low half.
    halves: Option<PoolImage<'a>>,
}

impl<'a> Machine<'a> {
    pub(super) fn new(
        view: &'a dyn crate::kuna_imageview::ImageView,
        reg: Option<&Rc<AddrSpace>>,
        data_space: Option<&Rc<AddrSpace>>,
        preserved: &'a [(u64, u64)],
        mapped: &'a [(u64, u64)],
        pool: Option<&'a PoolImage<'a>>,
        ptr: u32,
    ) -> Option<Self> {
        use object::Object;
        let reg = Rc::clone(reg?);
        if mapped.is_empty() {
            return None;
        }
        let pc_only = view.object().is_some_and(|file| {
            file.format() == object::BinaryFormat::Elf
                && file.kind() == object::ObjectKind::Dynamic
                && !matches!(file.architecture(), object::Architecture::X86_64 | object::Architecture::Aarch64)
        });
        let halves = (!pc_only && !reg.is_big_endian() && view.is_little_endian())
            .then(|| code(view, &[object::Architecture::Arm], ptr))
            .flatten();
        Some(Machine {
            big_endian: reg.is_big_endian(),
            reg,
            data: data_space.cloned(),
            data_index: data_space.and_then(|d| u64::try_from(d.get_index()).ok()),
            pc_only,
            preserved,
            mapped,
            pool,
            ptr,
            code: code(view, &[object::Architecture::Aarch64, object::Architecture::Aarch64_Ilp32], ptr),
            halves,
        })
    }

    /// Is the instruction at `vma` an AArch64 `adrp`? Read off its encoding,
    /// since `adr` to a page-aligned label lifts to the same `COPY`.
    fn is_adrp(&self, vma: u64) -> bool {
        self.code.as_ref().and_then(|c| c.bytes_at(vma, 4)).is_some_and(|b| b[3] & 0x9f == 0x90)
    }

    /// Is `op` of the 4-byte instruction at `vma` a `movw`'s write of its
    /// 16-bit immediate to a whole register, the encoding there holding that
    /// immediate? A32 lifts it as a copy of a 4-byte constant at a word-aligned
    /// address, Thumb-2 as a zero extension of a 2-byte one.
    fn is_movw(&self, vma: u64, fall: Option<u64>, op: &FullOp) -> bool {
        let Some(halves) = &self.halves else { return false };
        if fall != Some(vma.wrapping_add(4)) {
            return false;
        }
        let (Some(out), Some(k)) = (op.out.as_ref(), op.ins.first()) else { return false };
        let a32_lift = op.opcode == OpCode::CPUI_COPY && k.size == 4 && vma & 3 == 0;
        let thumb_lift = op.opcode == OpCode::CPUI_INT_ZEXT && k.size == 2;
        if (!a32_lift && !thumb_lift)
            || out.size != ADDR_BYTES
            || !is_constant(k)
            || k.offset > 0xffff
            || !self.is_register(out)
        {
            return false;
        }
        let Some(b) = halves.bytes_at(vma, 4) else { return false };
        let w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if a32_lift {
            w & 0x0ff0_0000 == 0x0300_0000
                && w >> 28 != 0xf
                && (w >> 12) & 0xf != 15
                && ((w >> 4) & 0xf000) | (w & 0xfff) == k.offset as u32
        } else {
            let (h1, h2) = (w & 0xffff, w >> 16);
            let imm = (h1 & 0xf) << 12 | ((h1 >> 10) & 1) << 11 | ((h2 >> 12) & 7) << 8 | (h2 & 0xff);
            h1 & 0xfbf0 == 0xf240
                && h2 & 0x8000 == 0
                && !matches!((h2 >> 8) & 0xf, 13 | 15)
                && imm == k.offset as u32
        }
    }

    fn is_register(&self, vn: &VarnodeData) -> bool {
        vn.space.as_ref().is_some_and(|s| Rc::ptr_eq(s, &self.reg))
    }

    /// Could `v` be the address a reference names? A PC-relative value
    /// ([`Val::addr`]) is one whatever its size.
    fn admits(&self, v: u64, addr: bool) -> bool {
        (addr || looks_like_address(v)) && in_range(self.mapped, v)
    }

    /// The slot a pointer-width direct memory operand names (x86's `mov
    /// rax,[rip+slot]`), if `vn` is one.
    fn slot(&self, vn: &VarnodeData) -> Option<u64> {
        let data = matches!((&vn.space, &self.data), (Some(s), Some(d)) if Rc::ptr_eq(s, d));
        (data && vn.size == self.ptr && self.admits(vn.offset, false)).then_some(vn.offset)
    }
}

/// The executable sections (or executable segments, when an object carries no
/// section table) of an image of one of `archs`, which an `adrp` or a `movw` is
/// read from.
fn code<'a>(
    view: &'a dyn crate::kuna_imageview::ImageView,
    archs: &[object::Architecture],
    ptr: u32,
) -> Option<PoolImage<'a>> {
    use object::{Object, ObjectSection, ObjectSegment, SegmentFlags};
    if !archs.contains(&view.architecture()) {
        return None;
    }
    let ranges = match view.object() {
        Some(file) if file.sections().next().is_some() => file
            .sections()
            .filter(crate::entry::is_executable)
            .filter_map(|sec| {
                let data = sec.data().ok().filter(|d| !d.is_empty())?;
                let lo = sec.address();
                let hi = lo.saturating_add(sec.size().min(data.len() as u64));
                (hi > lo).then_some((lo, hi, data))
            })
            .collect(),
        Some(file) => file
            .segments()
            .filter(|seg| match seg.flags() {
                SegmentFlags::Elf { p_flags } => p_flags & object::elf::PF_X != 0,
                SegmentFlags::MachO { initprot, .. } => initprot & object::macho::VM_PROT_EXECUTE != 0,
                SegmentFlags::Coff { characteristics } => characteristics & object::pe::IMAGE_SCN_MEM_EXECUTE != 0,
                _ => false,
            })
            .filter_map(|seg| {
                let data = seg.data().ok().filter(|d| !d.is_empty())?;
                let lo = seg.address();
                let hi = lo.saturating_add(seg.size().min(data.len() as u64));
                (hi > lo).then_some((lo, hi, data))
            })
            .collect(),
        None => view
            .regions()
            .into_iter()
            .filter(|r| r.code)
            .filter_map(|r| {
                let data = r.byte_slice();
                let lo = r.address;
                let hi = lo.saturating_add(data.len() as u64);
                (hi > lo).then_some((lo, hi, data))
            })
            .collect(),
    };
    PoolImage::from_ranges(ranges, ptr, view.is_little_endian())
}

/// The walk-wide record: what is in flight, every branch target, and the
/// references waiting for [`Tracker::finish`].
#[derive(Default)]
pub(super) struct Tracker {
    pending: HashMap<u64, Carry, FxBuildHasher>,
    targets: HashSet<u64, FxBuildHasher>,
    found: Vec<Found>,
    /// Reused across evaluations, so that none allocates.
    scratch: Frame,
    hits: Vec<Hit>,
}

/// A reference that holds if none of `trail` is a join.
struct Found {
    from: u64,
    to: u64,
    kind: XrefKind,
    trail: Trail,
    /// The same instruction accesses `to`: this is its writeback.
    writeback: bool,
    /// The trails of later references that only used this one as a step.
    stepped: Vec<Trail>,
    /// The `adrp` page, or the own address of a RISC-V `auipc xN,0`, that
    /// [`super::xrefs`] filed on its own: not a row of ours.
    page: bool,
    /// The run used the page itself: an access at it, or the `add #0` that is
    /// the `:lo12:` of a page-aligned symbol.
    pinned: bool,
}

/// One instruction, as [`Tracker::step`] reads it.
pub(super) struct Insn<'a> {
    pub vma: u64,
    pub ops: &'a [FullOp],
    pub fall: Option<u64>,
    /// The static branch targets; none for a call.
    pub branches: &'a [u64],
    /// Some op is a `CALL` or `CALLIND`.
    pub calls: bool,
    /// The values the instruction folded from its own address
    /// ([`super::kuna_pcform`]).
    pub formed: Formed,
}

/// A value inside one instruction's evaluation.
#[derive(Debug, Clone, Copy)]
struct Val {
    v: u64,
    /// A carried register contributed to it.
    carried: bool,
    /// The width of the `INT_ADD`/`INT_SUB` of this instruction that combined a
    /// carried value with something else, if one did and nothing since changed
    /// its width.
    composed: Option<u32>,
    /// How many instructions the oldest carried input has reached.
    age: u8,
    /// Computed from the instruction's own address.
    pc: bool,
    /// An address relative to the PC: a value [`super::kuna_pcform`] folded,
    /// or the PC plus or minus something that is not one ([`fold`]), kept
    /// through a truncation to [`ADDR_BYTES`] or wider. Exempt from the
    /// `checkOperands` floor.
    addr: bool,
    /// The constant is this instruction's address as SLEIGH spells its PC
    /// (`inst_start`, Thumb's `+ 4`, A32's `+ 8`), which an add or subtract
    /// turns into an [`Val::addr`].
    own: bool,
    /// The [`Found`] `Data` row that formed exactly this value.
    formed: Option<usize>,
    /// The formed value this one was computed from.
    base: Option<usize>,
    /// The pointer-width word stored at `v`, read through a reference: inert
    /// to arithmetic, and a call through it is a call through `v`.
    loaded: bool,
    /// A constant subtracted from a carried address: that address biased
    /// backwards (Swift's string object, `sub x8,x8,#0x20` before the `orr` of
    /// its discriminator), not one of its own.
    bias: bool,
    /// A `movw`'s low half, which only a `movt` completes.
    half: bool,
    /// A half this instruction masked to its low 16 bits, as a `movt` does
    /// before the OR that completes it.
    masked: bool,
}

impl Val {
    /// The word a load read from the reference `at`.
    fn loaded(at: &Val) -> Val {
        Val { composed: None, own: false, formed: None, base: None, loaded: true, half: false, masked: false, ..*at }
    }
}

fn mask(size: u32) -> u64 {
    if size == 0 || size >= 8 {
        u64::MAX
    } else {
        (1u64 << (8 * size)) - 1
    }
}

fn sign_extend(v: u64, size: u32) -> u64 {
    if size == 0 || size >= 8 {
        return v;
    }
    let sign = 1u64 << (8 * size - 1);
    let v = v & mask(size);
    if v & sign != 0 { v | !mask(size) } else { v }
}

fn is_constant(vn: &VarnodeData) -> bool {
    vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

fn is_constant_or_temp(vn: &VarnodeData) -> bool {
    vn.space
        .as_ref()
        .is_some_and(|s| matches!(s.get_type(), spacetype::IPTR_CONSTANT | spacetype::IPTR_INTERNAL))
}

fn overlaps(a: (u64, u32), b: (u64, u32)) -> bool {
    a.0 < b.0.saturating_add(u64::from(b.1)) && b.0 < a.0.saturating_add(u64::from(a.1))
}

/// The ops [`fold`] models: the only ones that can produce a carried value.
fn folds(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_COPY
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_CAST
            | OpCode::CPUI_SUBPIECE
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_PIECE
    )
}

/// Could this instruction, with nothing carried into it, leave a register
/// holding a constant worth carrying? The cheap gate that keeps almost every
/// instruction out of the evaluation: some op must compute an address-like
/// value from constants alone (`adrp`'s page, RISC-V `lui`'s `0x15 << 0xc`) or
/// take a positive address-like constant (`auipc`'s `inst_start`) — not the
/// 12-bit immediate RISC-V copies into a temporary ahead of almost every
/// instruction — and it must not be a call, which nothing it forms survives.
/// Where only a PC-derived value may start a carry, some modelled op must also
/// read a constant in the instruction's PC window, or nothing it forms is kept.
/// And it must give some register a value: the first register an evaluation can
/// know is written by a modelled op from constants and temporaries alone. A
/// register copied whole from a pointer-width direct memory operand (`mov
/// rax,[rip+slot]`) holds that slot's word, which a later call may go through,
/// and a 32-bit ARM `movw` leaves a low half for a `movt`.
fn has_seed(m: &Machine, insn: &Insn) -> bool {
    if insn.calls {
        return false;
    }
    if m.halves.is_some() && insn.ops.iter().any(|op| m.is_movw(insn.vma, insn.fall, op)) {
        return true;
    }
    let slot_load = |op: &FullOp| {
        op.opcode == OpCode::CPUI_COPY
            && op.out.as_ref().is_some_and(|o| m.is_register(o))
            && op.ins.first().is_some_and(|vn| m.slot(vn).is_some())
    };
    if insn.ops.iter().any(slot_load) {
        return true;
    }
    let mut seed = false;
    let mut pc = !m.pc_only;
    for op in insn.ops {
        if op.out.is_none() || !folds(op.opcode) {
            continue;
        }
        let mut constants = true;
        for vn in &op.ins {
            if !is_constant(vn) {
                constants = false;
                continue;
            }
            let v = vn.offset & mask(vn.size);
            pc |= v.wrapping_sub(insn.vma) < PC_WINDOW;
            seed |= insn.formed.contains(v)
                || adds(op.opcode) && is_own(insn.vma, v)
                || looks_like_address(v) && sign_extend(v, vn.size) as i64 > 0;
        }
        if !seed && constants {
            let konst = |vn: &VarnodeData| constant(insn.vma, &insn.formed, vn);
            seed = fold(op, op.ins.first().map(konst), op.ins.get(1).map(konst))
                .is_some_and(|v| v.addr || looks_like_address(v.v));
        }
        if seed && pc {
            return insn.ops.iter().any(|op| {
                op.out.as_ref().is_some_and(|o| m.is_register(o))
                    && folds(op.opcode)
                    && op.ins.iter().all(is_constant_or_temp)
            });
        }
    }
    false
}

/// Is `v` the instruction at `vma` reading its own address, as SLEIGH spells
/// the PC: `inst_start` (RISC-V `auipc`), Thumb's `inst_start + 4`, A32's `+ 8`?
fn is_own(vma: u64, v: u64) -> bool {
    [vma, vma.wrapping_add(4), vma.wrapping_add(8)].contains(&v)
}

fn adds(code: OpCode) -> bool {
    matches!(code, OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB)
}

/// The constant `vn` in the instruction at `vma`.
fn constant(vma: u64, formed: &Formed, vn: &VarnodeData) -> Val {
    let v = vn.offset & mask(vn.size);
    Val {
        v,
        carried: false,
        composed: None,
        age: 0,
        pc: v.wrapping_sub(vma) < PC_WINDOW,
        addr: formed.contains(v),
        own: is_own(vma, v),
        formed: None,
        base: None,
        loaded: false,
        bias: false,
        half: false,
        masked: false,
    }
}

/// Does `op` branch inside its own instruction — a p-code-relative target, or
/// the instruction's own fall-through? Then what the instruction writes is
/// conditional.
fn branches_within(op: &FullOp, fall: u64) -> bool {
    matches!(op.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
        && op.ins.first().is_some_and(|vn| is_constant(vn) || vn.offset == fall)
}

/// One instruction's registers and temporaries while it is evaluated.
#[derive(Default)]
struct Frame {
    vma: u64,
    formed: Formed,
    regs: Vec<(u64, u32, Val)>,
    temps: Vec<(u64, u32, Val)>,
    written: Vec<(u64, u32)>,
}

impl Frame {
    fn read(&self, m: &Machine, vn: &VarnodeData) -> Option<Val> {
        let space = vn.space.as_ref()?;
        match space.get_type() {
            spacetype::IPTR_CONSTANT => Some(constant(self.vma, &self.formed, vn)),
            spacetype::IPTR_INTERNAL => self
                .temps
                .iter()
                .find(|&&(o, s, _)| o == vn.offset && s == vn.size)
                .map(|&(_, _, v)| v),
            _ if m.is_register(vn) => {
                let (lo, hi) = (vn.offset, vn.offset.saturating_add(u64::from(vn.size)));
                self.regs.iter().find_map(|&(o, s, val)| {
                    let end = o.saturating_add(u64::from(s));
                    if lo < o || hi > end {
                        return None;
                    }
                    if (lo, hi) == (o, end) {
                        return Some(val);
                    }
                    if val.loaded || (val.half && !looks_like_address(val.v)) {
                        return None;
                    }
                    let shift = if m.big_endian { end - hi } else { lo - o };
                    let v = val.v.checked_shr((8 * shift) as u32).unwrap_or(0) & mask(vn.size);
                    Some(Val {
                        v,
                        composed: None,
                        addr: val.addr && shift == 0 && vn.size >= ADDR_BYTES,
                        half: false,
                        masked: false,
                        ..val
                    })
                })
            }
            _ => None,
        }
    }

    fn write(&mut self, m: &Machine, vn: &VarnodeData, val: Option<Val>) {
        let Some(space) = vn.space.as_ref() else { return };
        let val = val.map(|v| Val { v: v.v & mask(vn.size), ..v });
        let span = (vn.offset, vn.size);
        if space.get_type() == spacetype::IPTR_INTERNAL {
            self.temps.retain(|&(o, s, _)| !overlaps((o, s), span));
            if let Some(v) = val {
                self.temps.push((vn.offset, vn.size, v));
            }
        } else if m.is_register(vn) {
            self.regs.retain(|&(o, s, _)| !overlaps((o, s), span));
            self.written.push(span);
            if let Some(v) = val {
                self.regs.push((vn.offset, vn.size, v));
            }
        }
    }
}

/// The value `op` produces from `a` (and `b`), where the evaluation models it.
fn fold(op: &FullOp, a: Option<Val>, b: Option<Val>) -> Option<Val> {
    let out = op.out.as_ref()?;
    let a = a?;
    if a.loaded || b.is_some_and(|b| b.loaded) {
        return (op.opcode == OpCode::CPUI_COPY).then_some(a);
    }
    let resized = out.size != op.ins.first()?.size;
    let keep_half = op.opcode == OpCode::CPUI_COPY && !resized;
    let unary = |v: u64| {
        if a.half && !keep_half && !looks_like_address(a.v) {
            return None;
        }
        Some(Val {
            v: v & mask(out.size),
            composed: if resized { None } else { a.composed },
            own: false,
            half: a.half && keep_half,
            masked: a.masked && keep_half,
            ..a
        })
    };
    match op.opcode {
        OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_CAST => unary(a.v),
        OpCode::CPUI_INT_SEXT => unary(sign_extend(a.v, op.ins.first()?.size)),
        OpCode::CPUI_SUBPIECE => {
            let by = b?.v;
            let low = unary(a.v.checked_shr(u32::try_from(by.checked_mul(8)?).ok()?).unwrap_or(0))?;
            Some(Val { addr: a.addr && by == 0 && out.size >= ADDR_BYTES, ..low })
        }
        OpCode::CPUI_INT_ADD
        | OpCode::CPUI_INT_SUB
        | OpCode::CPUI_INT_OR
        | OpCode::CPUI_INT_AND
        | OpCode::CPUI_INT_XOR
        | OpCode::CPUI_INT_LEFT
        | OpCode::CPUI_INT_RIGHT
        | OpCode::CPUI_PIECE => {
            let b = b?;
            if a.half || b.half {
                return movt(op, out, a, b);
            }
            let shift = |n: u64| u32::try_from(n).ok().filter(|&n| n < 64);
            let v = match op.opcode {
                OpCode::CPUI_INT_ADD => a.v.wrapping_add(b.v),
                OpCode::CPUI_INT_SUB => a.v.wrapping_sub(b.v),
                OpCode::CPUI_INT_OR => a.v | b.v,
                OpCode::CPUI_INT_AND => a.v & b.v,
                OpCode::CPUI_INT_XOR => a.v ^ b.v,
                OpCode::CPUI_INT_LEFT => shift(b.v).map_or(0, |n| a.v << n),
                OpCode::CPUI_INT_RIGHT => shift(b.v).map_or(0, |n| a.v >> n),
                _ => {
                    let low = op.ins.get(1)?.size;
                    shift(u64::from(low) * 8).map_or(0, |n| a.v << n) | b.v
                }
            } & mask(out.size);
            let moved = (a.carried && v == a.v) || (b.carried && v == b.v);
            let carried = a.carried || b.carried;
            let composed = match op.opcode {
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if carried && !moved => Some(out.size),
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => a.composed.or(b.composed),
                _ => None,
            };
            let input = if a.carried { a } else { b };
            let (formed, base) = if moved { (input.formed, input.base) } else { (None, input.formed.or(input.base)) };
            let (pa, pb) = (a.addr || a.own, b.addr || b.own);
            let addr = match op.opcode {
                OpCode::CPUI_INT_ADD => pa != pb,
                OpCode::CPUI_INT_SUB => pa && !pb,
                _ => false,
            };
            let (age, pc) = (a.age.max(b.age), a.pc || b.pc);
            let bias = op.opcode == OpCode::CPUI_INT_SUB && a.carried && !b.carried && !moved;
            Some(Val {
                v,
                carried,
                composed,
                age,
                pc,
                addr,
                own: false,
                formed,
                base,
                loaded: false,
                bias,
                half: false,
                masked: false,
            })
        }
        _ => None,
    }
}

/// What a binary `op` makes of a `movw` half: the `movt`'s mask keeps it, the
/// `movt`'s OR of the high half completes the masked half, and anything else
/// reads it as the constant it was, which below the floor is nothing.
fn movt(op: &FullOp, out: &VarnodeData, a: Val, b: Val) -> Option<Val> {
    let (h, k) = if a.half { (a, b) } else { (b, a) };
    let fixed = !k.carried && !k.half;
    if op.opcode == OpCode::CPUI_INT_AND && fixed && k.v == 0xffff && out.size == ADDR_BYTES {
        return Some(Val { masked: true, ..h });
    }
    if op.opcode == OpCode::CPUI_INT_OR && h.masked && fixed && k.v & 0xffff == 0 && out.size == ADDR_BYTES {
        let v = (k.v | h.v) & mask(out.size);
        return Some(Val {
            v,
            composed: Some(out.size),
            own: false,
            formed: None,
            base: None,
            half: false,
            masked: false,
            ..h
        });
    }
    if (a.half && !looks_like_address(a.v)) || (b.half && !looks_like_address(b.v)) {
        return None;
    }
    let plain = |x: Val| Val { half: false, masked: false, ..x };
    fold(op, Some(plain(a)), Some(plain(b)))
}

/// A reference one instruction produces, before it joins [`Tracker::found`].
struct Hit {
    to: u64,
    kind: XrefKind,
    age: u8,
    /// The earlier `Data` row the address was computed from, when it differs.
    base: Option<usize>,
    page: bool,
}

impl Tracker {
    /// Forget what is in flight: a new function body starts with nothing.
    pub(super) fn begin_body(&mut self) {
        self.pending.clear();
    }

    /// Record a branch edge into `to` that the walk did not take through
    /// [`Tracker::step`] (a switch case).
    pub(super) fn enter(&mut self, to: u64) {
        self.targets.insert(to);
    }

    /// Drop what instructions the walk has since discarded contributed.
    pub(super) fn discard(&mut self, removed: &HashSet<u64>) {
        self.pending.clear();
        self.found.retain(|f| !removed.contains(&f.from));
        for f in &mut self.found {
            f.stepped.retain(|t| t.last().is_none_or(|at| !removed.contains(at)));
        }
    }

    /// Consume one decoded instruction: evaluate it with what reached it, keep
    /// the references only the carried registers make, and hand what it leaves
    /// on to its fall-through.
    pub(super) fn step(&mut self, m: &Machine, insn: Insn) {
        self.targets.extend(insn.branches.iter().copied());
        let carry = if self.pending.is_empty() { None } else { self.pending.remove(&insn.vma) };
        if carry.is_some() || has_seed(m, &insn) {
            self.evaluate(m, &insn, carry.unwrap_or_default());
        }
    }

    fn evaluate(&mut self, m: &Machine, insn: &Insn, carry: Carry) {
        let Tracker { pending, found, scratch: frame, hits, .. } = self;
        let &Insn { vma, ops, fall, calls, formed, .. } = insn;
        frame.vma = vma;
        frame.formed = formed;
        frame.regs.clear();
        frame.temps.clear();
        frame.written.clear();
        hits.clear();
        frame.regs.extend(carry.held.iter().map(|h| {
            let val = Val {
                v: h.v,
                carried: true,
                composed: None,
                age: h.age.saturating_add(1),
                pc: h.pc,
                addr: h.addr,
                own: false,
                formed: h.formed,
                base: None,
                loaded: h.loaded,
                bias: false,
                half: h.half,
                masked: false,
            };
            (h.off, h.size, val)
        }));
        let first = found.len();
        let base_of = |found: &[Found], val: &Val, to: u64| {
            val.formed.or(val.base).filter(|&i| i < first && found[i].to != to)
        };
        let pin = |found: &mut [Found], val: &Val| {
            let at_page = val.formed.filter(|&i| i < first && found[i].page && found[i].to == val.v);
            if let Some(i) = at_page.filter(|_| val.carried && !val.loaded) {
                found[i].pinned = true;
            }
        };
        // The pages an indirect jump or call of this instruction completed.
        let mut steps: SmallVec<[(usize, u8); 2]> = SmallVec::new();
        // A destination with its low bit cleared by a mask the evaluation does not
        // fold (RISC-V `jalr`'s `& ~1`): the mask, then the temporary and the
        // address masked.
        let mut not_one: Option<&VarnodeData> = None;
        let mut aligned: Option<(&VarnodeData, Val)> = None;
        let fall_vma = fall.unwrap_or(u64::MAX);
        let mut conditional = false;
        let mut joined = false;
        for op in ops {
            let from_data = || op.ins.first().is_some_and(|vn| Some(vn.offset) == m.data_index);
            match op.opcode {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                    let load = op.opcode == OpCode::CPUI_LOAD;
                    let mut word = None;
                    if let Some(a) = op.ins.get(1).and_then(|vn| frame.read(m, vn)) {
                        if from_data() {
                            pin(found, &a);
                        }
                        if a.carried && !a.loaded && !joined && from_data() && m.admits(a.v, a.addr) {
                            let kind = if load { XrefKind::Read } else { XrefKind::Write };
                            let base = base_of(found, &a, a.v);
                            hits.push(Hit { to: a.v, kind, age: a.age, base, page: false });
                            let width = op.out.as_ref().map(|o| o.size).filter(|_| load);
                            if let Some(t) = width.and_then(|w| m.pool?.follow(a.v, w, m.mapped)) {
                                hits.push(Hit { to: t, kind: XrefKind::Data, age: a.age, base: None, page: false });
                            }
                            word = (width == Some(m.ptr)).then(|| Val::loaded(&a));
                        }
                    }
                    if let Some(out) = op.out.as_ref().filter(|_| load) {
                        frame.write(m, out, word);
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => {
                    let dest = op.ins.first().filter(|_| op.opcode == OpCode::CPUI_CALLIND);
                    let known = |vn: &VarnodeData| frame.read(m, vn).or_else(|| aligned.filter(|(t, _)| *t == vn).map(|(_, v)| v));
                    if let Some(d) = dest.and_then(known) {
                        if d.loaded && d.carried && !joined {
                            hits.push(Hit { to: d.v, kind: XrefKind::Call, age: d.age, base: None, page: false });
                        }
                        if let Some(i) = base_of(found, &d, d.v).filter(|_| d.carried && !d.loaded && !joined) {
                            steps.push((i, d.age));
                        }
                    }
                    if let Some(out) = &op.out {
                        frame.write(m, out, None);
                    }
                    let (preserved, written) = (m.preserved, &frame.written);
                    frame.regs.retain(|&(o, s, _)| {
                        let end = o.saturating_add(u64::from(s));
                        preserved.iter().any(|&(lo, hi)| o >= lo && end <= hi)
                            && !written.iter().any(|&w| overlaps(w, (o, s)))
                    });
                }
                OpCode::CPUI_BRANCHIND => {
                    let known = |vn: &VarnodeData| frame.read(m, vn).or_else(|| aligned.filter(|(t, _)| *t == vn).map(|(_, v)| v));
                    if let Some(d) = op.ins.first().and_then(known) {
                        if let Some(i) = base_of(found, &d, d.v).filter(|_| d.carried && !d.loaded && !joined) {
                            steps.push((i, d.age));
                        }
                    }
                }
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    conditional |= branches_within(op, fall_vma);
                    joined |= op.ins.first().is_some_and(is_constant);
                }
                _ => {
                    let Some(out) = &op.out else { continue };
                    let a = op.ins.first().and_then(|vn| frame.read(m, vn));
                    let b = op.ins.get(1).and_then(|vn| frame.read(m, vn));
                    let mut val = fold(op, a, b).or_else(|| {
                        let v = m.slot(op.ins.first().filter(|_| op.opcode == OpCode::CPUI_COPY)?)?;
                        Some(Val::loaded(&Val { v, pc: false, addr: false, ..constant(vma, &formed, &op.ins[0]) }))
                    });
                    if aligned.is_some_and(|(t, _)| t == out) {
                        aligned = None;
                    }
                    if op.opcode == OpCode::CPUI_INT_NEGATE && op.ins.first().is_some_and(|k| is_constant(k) && k.offset == 1) {
                        not_one = Some(out);
                    }
                    if val.is_none() && op.opcode == OpCode::CPUI_INT_AND && op.ins.get(1).is_some_and(|k| not_one == Some(k)) {
                        aligned = a.filter(|a| a.carried && !a.loaded).map(|a| (out, a));
                    }
                    if let Some(v) = val.as_mut() {
                        v.half |= !v.carried && m.is_movw(vma, fall, op);
                        if op.opcode == OpCode::CPUI_INT_ADD {
                            pin(found, v);
                        }
                        if v.carried
                            && !joined
                            && !v.bias
                            && v.composed == Some(out.size)
                            && m.is_register(out)
                            && !(calls && v.v == fall_vma)
                            && m.admits(v.v, v.addr)
                        {
                            let base = base_of(found, v, v.v);
                            hits.push(Hit { to: v.v, kind: XrefKind::Data, age: v.age, base, page: false });
                            v.formed = Some(first + hits.len() - 1);
                        } else if !v.carried
                            && op.opcode == OpCode::CPUI_COPY
                            && op.ins.first().is_some_and(is_constant)
                            && v.v & 0xfff == 0
                            && m.is_register(out)
                            && m.admits(v.v, v.addr)
                            && m.is_adrp(vma)
                        {
                            hits.push(Hit { to: v.v, kind: XrefKind::Data, age: 0, base: None, page: true });
                            v.formed = Some(first + hits.len() - 1);
                        } else if !v.carried
                            && op.opcode == OpCode::CPUI_INT_ADD
                            && v.v == vma
                            && v.addr
                            && m.is_register(out)
                            && m.admits(v.v, v.addr)
                        {
                            // `auipc xN,0`: the high half of a nearby address, as a page is.
                            hits.push(Hit { to: v.v, kind: XrefKind::Data, age: 0, base: None, page: true });
                            v.formed = Some(first + hits.len() - 1);
                        }
                    }
                    frame.write(m, out, val);
                }
            }
        }

        for (k, h) in hits.iter().enumerate() {
            let reach = usize::from(h.age).saturating_sub(1).min(carry.trail.len());
            let mut trail: Trail = carry.trail[carry.trail.len() - reach..].iter().copied().collect();
            trail.push(vma);
            if let Some(i) = h.base {
                if found[i].page || !frame.regs.iter().any(|&(_, _, v)| v.formed == Some(i)) {
                    found[i].stepped.push(trail.clone());
                }
            }
            let writeback = h.kind == XrefKind::Data
                && hits.iter().enumerate().any(|(j, o)| j != k && o.to == h.to && o.kind != XrefKind::Data);
            let stepped = Vec::new();
            found.push(Found { from: vma, to: h.to, kind: h.kind, trail, writeback, stepped, page: h.page, pinned: false });
        }

        for (i, age) in steps {
            if found[i].page {
                let reach = usize::from(age).saturating_sub(1).min(carry.trail.len());
                let mut trail: Trail = carry.trail[carry.trail.len() - reach..].iter().copied().collect();
                trail.push(vma);
                found[i].stepped.push(trail);
            }
        }

        let Some(next) = fall else { return };
        let mut held: SmallVec<[Held; MAX_TRACKED]> = SmallVec::new();
        for &(off, size, v) in &frame.regs {
            let keep = usize::from(v.age) < MAX_HOPS
                && (v.addr || v.half || looks_like_address(v.v))
                && (v.carried || v.pc || !m.pc_only)
                && !(conditional && frame.written.iter().any(|&w| overlaps(w, (off, size))));
            if keep {
                let age = if v.carried { v.age } else { 0 };
                held.push(Held {
                    off,
                    size,
                    v: v.v,
                    age,
                    pc: v.pc,
                    addr: v.addr,
                    formed: v.formed,
                    loaded: v.loaded,
                    half: v.half,
                });
            }
        }
        if held.is_empty() {
            return;
        }
        held.sort_by_key(|h| h.age);
        held.truncate(MAX_TRACKED);
        let oldest = held.iter().map(|h| usize::from(h.age)).max().unwrap_or(0);
        let mut trail = carry.trail;
        trail.push(vma);
        let keep = oldest.min(trail.len());
        trail.drain(..trail.len() - keep);
        pending.entry(next).or_insert(Carry { held, trail });
    }

    /// The references whose every carrying instruction nothing else enters, as
    /// `(from, to, kind)`.
    pub(super) fn finish(&self, funcs: &BTreeSet<u64>) -> Vec<(u64, u64, XrefKind)> {
        let holds = |trail: &[u64]| trail.iter().all(|at| !self.targets.contains(at) && !funcs.contains(at));
        self.found
            .iter()
            .filter(|f| !f.page && !f.writeback && holds(&f.trail) && !f.stepped.iter().any(|t| holds(t)))
            .map(|f| (f.from, f.to, f.kind))
            .collect()
    }

    /// The `adrp` pages, as `(adrp, page)`, and the own addresses of an `auipc
    /// xN,0`, as `(auipc, auipc)`, that an instruction the carry holds
    /// across completed into another address and that the run never used at
    /// offset 0: the page was a step to it, and [`super::xrefs`]' own `Data` row
    /// for it names whatever datum the page happens to start with.
    pub(super) fn superseded(&self, funcs: &BTreeSet<u64>) -> Vec<(u64, u64)> {
        let holds = |trail: &[u64]| trail.iter().all(|at| !self.targets.contains(at) && !funcs.contains(at));
        self.found
            .iter()
            .filter(|f| f.page && !f.pinned && f.stepped.iter().any(|t| holds(t)))
            .map(|f| (f.from, f.to))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(constant, register, unique)`, as [`super::super::kuna_picbase`]'s tests
    /// build them; a `LOAD`/`STORE` names the data space by index 2.
    fn spaces() -> (Rc<AddrSpace>, Rc<AddrSpace>, Rc<AddrSpace>) {
        (
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT)),
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL)),
        )
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size }
    }

    fn op(opcode: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> FullOp {
        FullOp { opcode, out, ins }
    }

    const MAPPED: [(u64, u64); 1] = [(0x10000, 0x40000)];
    /// The callee-saved span (`x19`).
    const PRESERVED: [(u64, u64); 1] = [(0x98, 0xa0)];

    struct Isa {
        c: Rc<AddrSpace>,
        r: Rc<AddrSpace>,
        u: Rc<AddrSpace>,
        /// The data space a direct memory operand names.
        m: Rc<AddrSpace>,
    }

    impl Isa {
        fn new() -> Self {
            let (c, r, u) = spaces();
            Isa { c, r, u, m: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)) }
        }
        fn machine(&self, pc_only: bool) -> Machine<'static> {
            Machine {
                reg: Rc::clone(&self.r),
                data: Some(Rc::clone(&self.m)),
                data_index: Some(2),
                big_endian: false,
                pc_only,
                preserved: &PRESERVED,
                mapped: &MAPPED,
                pool: None,
                ptr: 8,
                code: None,
                halves: None,
            }
        }
        fn k(&self, v: u64) -> VarnodeData {
            vn(&self.c, v, 8)
        }
        fn x(&self, n: u64) -> VarnodeData {
            vn(&self.r, n * 8, 8)
        }
        fn t(&self, n: u64) -> VarnodeData {
            vn(&self.u, 0x100 + n * 8, 8)
        }
        /// `xD = page` (`adrp`, `lui` folded).
        fn set(&self, d: u64, v: u64) -> Vec<FullOp> {
            vec![op(OpCode::CPUI_COPY, Some(self.x(d)), vec![self.k(v)])]
        }
        /// `xD = xN + imm`.
        fn add(&self, d: u64, n: u64, imm: u64) -> Vec<FullOp> {
            vec![op(OpCode::CPUI_INT_ADD, Some(self.x(d)), vec![self.x(n), self.k(imm)])]
        }
        /// `xD = *(xN + imm)`.
        fn load(&self, d: u64, n: u64, imm: u64) -> Vec<FullOp> {
            vec![
                op(OpCode::CPUI_INT_ADD, Some(self.t(0)), vec![self.x(n), self.k(imm)]),
                op(OpCode::CPUI_LOAD, Some(self.x(d)), vec![self.k(2), self.t(0)]),
            ]
        }
        /// `*(xN + imm) = xS`.
        fn store(&self, s: u64, n: u64, imm: u64) -> Vec<FullOp> {
            vec![
                op(OpCode::CPUI_INT_ADD, Some(self.t(0)), vec![self.x(n), self.k(imm)]),
                op(OpCode::CPUI_STORE, None, vec![self.k(2), self.t(0), self.x(s)]),
            ]
        }
        /// `bl target`, writing the link register `x30` first.
        fn call(&self, at: u64) -> Vec<FullOp> {
            vec![
                op(OpCode::CPUI_INT_ADD, Some(self.x(30)), vec![self.k(at), self.k(4)]),
                op(OpCode::CPUI_CALL, None, vec![self.k(0x30000)]),
            ]
        }
        /// `blr xN` at `at`.
        fn call_reg(&self, at: u64, n: u64) -> Vec<FullOp> {
            vec![
                op(OpCode::CPUI_INT_ADD, Some(self.x(30)), vec![self.k(at), self.k(4)]),
                op(OpCode::CPUI_CALLIND, None, vec![self.x(n)]),
            ]
        }
        /// The `width`-byte direct memory operand at `at` (x86's `[rip+slot]`).
        fn mem(&self, at: u64, width: u32) -> VarnodeData {
            vn(&self.m, at, width)
        }
    }

    /// Walk `insns` as one straight-line run starting at 0x20000, four bytes
    /// apart, with `targets` entered from elsewhere.
    fn walk(m: &Machine, insns: &[Vec<FullOp>], targets: &[u64]) -> Vec<(u64, u64, XrefKind)> {
        let mut t = Tracker::default();
        for &at in targets {
            t.enter(at);
        }
        for (i, ops) in insns.iter().enumerate() {
            let vma = 0x20000 + 4 * i as u64;
            let calls = ops.iter().any(|op| matches!(op.opcode, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND));
            t.step(m, Insn { vma, ops, fall: Some(vma + 4), branches: &[], calls, formed: Formed::default() });
        }
        let mut out = t.finish(&BTreeSet::from([0x20000]));
        out.sort_unstable();
        out
    }

    /// A zero-based image's first pages.
    const LOW: [(u64, u64); 1] = [(0x200, 0x2000)];

    /// [`walk`] over [`LOW`] from 0x1000, each instruction with the value it
    /// folded from its own address ([`super::super::kuna_pcform`]), if any.
    fn walk_low(isa: &Isa, pc_only: bool, insns: &[(Vec<FullOp>, Option<u64>)]) -> Vec<(u64, u64, XrefKind)> {
        let m = Machine { mapped: &LOW, ..isa.machine(pc_only) };
        let mut t = Tracker::default();
        for (i, (ops, formed)) in insns.iter().enumerate() {
            let vma = 0x1000 + 4 * i as u64;
            let formed = formed.map_or_else(Formed::default, Formed::one);
            t.step(&m, Insn { vma, ops, fall: Some(vma + 4), branches: &[], calls: false, formed });
        }
        let mut out = t.finish(&BTreeSet::from([0x1000]));
        out.sort_unstable();
        out
    }

    /// GH #1364: `adrp x0, 0x0` leaves page 0, no address on its own, and the
    /// `add` that completes it forms one below the `checkOperands` floor. The
    /// same pair after a `mov x0, #0` builds a number.
    #[test]
    fn a_pc_relative_page_below_the_floor_forms_an_address() {
        let isa = Isa::new();
        let pair = |formed| vec![(isa.set(0, 0), formed), (isa.add(0, 0, 0x378), None)];
        assert_eq!(walk_low(&isa, false, &pair(Some(0))), vec![(0x1004, 0x378, XrefKind::Data)]);
        assert!(walk_low(&isa, false, &pair(None)).is_empty());
    }

    /// RISC-V `auipc` keeps its own address in the p-code (`(imm << 12) +
    /// inst_start`), which is all a shared object's pair below the floor needs.
    #[test]
    fn an_auipc_pair_below_the_floor_forms_an_address() {
        let isa = Isa::new();
        let auipc = vec![
            op(OpCode::CPUI_INT_LEFT, Some(isa.t(0)), vec![isa.k(0), vn(&isa.c, 0xc, 4)]),
            op(OpCode::CPUI_INT_ADD, Some(isa.x(0)), vec![isa.t(0), isa.k(0x1000)]),
        ];
        let got = walk_low(&isa, true, &[(auipc, None), (isa.add(0, 0, 0xffff_ffff_ffff_f378), None)]);
        assert_eq!(got, vec![(0x1004, 0x378, XrefKind::Data)]);
    }

    /// The difference of two PC-relative values is a distance, not an address:
    /// `lea r13,[rip+a]; lea rax,[rip+b]; sub eax,r13d` in a switch.
    #[test]
    fn the_difference_of_two_pc_relative_values_is_not_an_address() {
        let isa = Isa::new();
        let sub = vec![op(OpCode::CPUI_INT_SUB, Some(isa.x(0)), vec![isa.x(0), isa.x(1)])];
        let insns = [(isa.set(1, 0x1100), Some(0x1100)), (isa.set(0, 0x1500), Some(0x1500)), (sub, None)];
        let got = walk_low(&isa, false, &insns);
        assert!(got.is_empty(), "{got:?}");
    }

    /// The low byte or half of a PC-relative value is a number: `lea
    /// rax,[rip+a]; movzx ecx,al; lea rdx,[rcx+0x300]`, Thumb `adr; uxtb;
    /// adds`. A 32-bit truncation (`lea eax,[rip+a]`, `sext.w`) is the address.
    #[test]
    fn a_pc_relative_value_truncated_below_32_bits_is_a_number() {
        let isa = Isa::new();
        let low = |vn: VarnodeData| vec![op(OpCode::CPUI_INT_ZEXT, Some(isa.x(1)), vec![vn])];
        let subpiece = vec![
            op(OpCode::CPUI_SUBPIECE, Some(vn(&isa.u, 0x100, 1)), vec![isa.x(0), vn(&isa.c, 0, 4)]),
            op(OpCode::CPUI_INT_ZEXT, Some(isa.x(1)), vec![vn(&isa.u, 0x100, 1)]),
        ];
        let run = |narrow: Vec<FullOp>| {
            walk_low(&isa, false, &[(isa.set(0, 0x5a0), Some(0x5a0)), (narrow, None), (isa.add(2, 1, 0x300), None)])
        };
        assert!(run(low(vn(&isa.r, 0, 1))).is_empty());
        assert!(run(low(vn(&isa.r, 0, 2))).is_empty());
        assert!(run(subpiece).is_empty());
        assert_eq!(run(low(vn(&isa.r, 0, 4))), vec![(0x1008, 0x8a0, XrefKind::Data)]);
    }

    #[test]
    fn a_page_and_its_offset_form_the_address_at_the_second_instruction() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let got = walk(&m, &[isa.set(0, 0x21000), isa.add(0, 0, 0x488)], &[]);
        assert_eq!(got, vec![(0x20004, 0x21488, XrefKind::Data)]);
    }

    /// A pair whose address is the instruction right after it (`la a0,1f` just
    /// before `1:`) forms that address; in a call, the same sum is its return
    /// address.
    #[test]
    fn a_pair_that_lands_on_its_own_fall_through_forms_it_unless_it_calls() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let got = walk(&m, &[isa.set(0, 0x20000), isa.add(0, 0, 8)], &[]);
        assert_eq!(got, vec![(0x20004, 0x20008, XrefKind::Data)]);
        let mut call = isa.add(0, 0, 8);
        call.push(op(OpCode::CPUI_CALL, None, vec![isa.k(0x30000)]));
        assert!(walk(&m, &[isa.set(0, 0x20000), call], &[]).is_empty());
    }

    #[test]
    fn a_load_and_a_store_through_a_carried_base_are_a_read_and_a_write() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let got = walk(&m, &[isa.set(1, 0x21000), isa.load(0, 1, 0x1d0), isa.store(0, 1, 0x1d8)], &[]);
        assert_eq!(got, vec![(0x20004, 0x211d0, XrefKind::Read), (0x20008, 0x211d8, XrefKind::Write)]);
    }

    #[test]
    fn a_join_between_the_halves_drops_the_reference() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let insns = [isa.set(0, 0x21000), isa.set(1, 5), isa.add(0, 0, 0x488)];
        assert_eq!(walk(&m, &insns, &[0x20008]).len(), 0, "the add is a branch target");
        assert_eq!(walk(&m, &insns, &[0x20004]).len(), 0, "so is the instruction it passed through");
        assert_eq!(walk(&m, &insns, &[0x20000]).len(), 1, "the page's own instruction may be a join");
    }

    #[test]
    fn a_call_keeps_a_preserved_register_and_drops_the_rest() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let saved = walk(&m, &[isa.set(19, 0x21000), isa.call(0x20004), isa.add(0, 19, 0x25)], &[]);
        assert_eq!(saved, vec![(0x20008, 0x21025, XrefKind::Data)]);
        let scratch = walk(&m, &[isa.set(8, 0x21000), isa.call(0x20004), isa.add(0, 8, 0x25)], &[]);
        assert!(scratch.is_empty(), "{scratch:?}");
    }

    #[test]
    fn a_register_the_call_itself_writes_does_not_survive_it() {
        let isa = Isa::new();
        let preserved = [(0x98, 0xa0), (30 * 8, 31 * 8)];
        let m = Machine { preserved: &preserved, ..isa.machine(false) };
        let got = walk(&m, &[isa.call(0x20000), isa.add(0, 30, 0x10)], &[]);
        assert!(got.is_empty(), "a link register the cspec calls unaffected: {got:?}");
    }

    #[test]
    fn a_copy_bitwise_or_narrowed_composition_is_not_an_address() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let mv = walk(&m, &[isa.set(0, 0x21000), isa.add(1, 0, 0)], &[]);
        assert!(mv.is_empty(), "`addi a1,a0,0` is a move: {mv:?}");
        let ori = vec![op(OpCode::CPUI_INT_OR, Some(isa.x(0)), vec![isa.x(0), isa.k(0xff)])];
        assert!(walk(&m, &[isa.set(0, 0x21000), ori], &[]).is_empty(), "`ori` builds a number");
        let w = vn(&isa.u, 0x200, 4);
        let addiw = vec![
            op(OpCode::CPUI_INT_ADD, Some(isa.t(0)), vec![isa.x(0), isa.k(0x4c0)]),
            op(OpCode::CPUI_SUBPIECE, Some(w.clone()), vec![isa.t(0), vn(&isa.c, 0, 4)]),
            op(OpCode::CPUI_INT_SEXT, Some(isa.x(0)), vec![w]),
        ];
        assert!(walk(&m, &[isa.set(0, 0x21000), addiw], &[]).is_empty(), "`addiw` is 32-bit arithmetic");
    }

    #[test]
    fn a_position_independent_image_carries_only_a_pc_derived_value() {
        let isa = Isa::new();
        let m = isa.machine(true);
        let lui = walk(&m, &[isa.set(0, 0x21000), isa.add(0, 0, 0x488)], &[]);
        assert!(lui.is_empty(), "an absolute immediate is a number in an ET_DYN image: {lui:?}");
        let auipc = vec![op(OpCode::CPUI_INT_ADD, Some(isa.x(0)), vec![isa.k(0x1000), isa.k(0x20000)])];
        let got = walk(&m, &[auipc, isa.add(0, 0, 0x488)], &[]);
        assert_eq!(got, vec![(0x20004, 0x21488, XrefKind::Data)]);
    }

    #[test]
    fn a_value_formed_only_to_form_the_next_is_a_step() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let writeback = vec![
            op(OpCode::CPUI_INT_ADD, Some(isa.x(12)), vec![isa.x(12), isa.k(0x2f0)]),
            op(OpCode::CPUI_LOAD, Some(isa.t(1)), vec![isa.k(2), isa.x(12)]),
        ];
        let got = walk(&m, &[isa.set(12, 0x20008), isa.add(12, 12, 0x1000), writeback], &[]);
        assert_eq!(got, vec![(0x20008, 0x212f8, XrefKind::Read)], "an A32 PLT entry reads its slot");
        let kept = walk(&m, &[isa.set(8, 0x21000), isa.add(8, 8, 0x40), isa.load(0, 8, 8)], &[]);
        assert_eq!(kept, vec![(0x20004, 0x21040, XrefKind::Data), (0x20008, 0x21048, XrefKind::Read)]);
    }

    #[test]
    fn a_predicated_write_is_not_carried_and_the_hop_bound_ends_a_carry() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let mut predicated = isa.set(0, 0x22000);
        predicated.insert(0, op(OpCode::CPUI_CBRANCH, None, vec![isa.k(0x20008), isa.x(5)]));
        let got = walk(&m, &[isa.set(0, 0x21000), predicated, isa.add(0, 0, 0x10)], &[]);
        assert!(got.is_empty(), "x0 is 0x21000 or 0x22000 after a conditional write: {got:?}");
        let mut far = vec![isa.set(0, 0x21000)];
        far.extend((0..MAX_HOPS).map(|_| isa.set(1, 5)));
        far.push(isa.add(0, 0, 0x10));
        assert!(walk(&m, &far, &[]).is_empty());
    }

    /// GH #1376: `adrp x16,_malloc@GOTPAGE; ldr x16,[x16,..]; blr x16` reads
    /// the slot and calls through it.
    #[test]
    fn a_call_through_a_register_loaded_from_a_slot_is_a_call_to_the_slot() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let got = walk(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10), isa.call_reg(0x20008, 16)], &[]);
        assert_eq!(got, vec![(0x20004, 0x24010, XrefKind::Read), (0x20008, 0x24010, XrefKind::Call)]);
        let mv = vec![op(OpCode::CPUI_COPY, Some(isa.x(17)), vec![isa.x(16)])];
        let copied = walk(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10), mv, isa.call_reg(0x2000c, 17)], &[]);
        assert_eq!(copied.last(), Some(&(0x2000c, 0x24010, XrefKind::Call)), "{copied:?}");
        let joined = walk(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10), isa.call_reg(0x20008, 16)], &[0x20008]);
        assert_eq!(joined, vec![(0x20004, 0x24010, XrefKind::Read)], "another path into the call may hold anything");
    }

    /// The word a slot holds is unknown: an offset from it is no address, a
    /// load through it no read, and a narrow load of the slot no callee.
    #[test]
    fn the_word_a_slot_holds_is_not_a_value() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let loaded = || [isa.set(16, 0x24000), isa.load(16, 16, 0x10)];
        let add: Vec<_> = loaded().into_iter().chain([isa.add(0, 16, 0x21000)]).collect();
        assert_eq!(walk(&m, &add, &[]), vec![(0x20004, 0x24010, XrefKind::Read)]);
        let deref: Vec<_> = loaded().into_iter().chain([isa.load(0, 16, 0x21000)]).collect();
        assert_eq!(walk(&m, &deref, &[]), vec![(0x20004, 0x24010, XrefKind::Read)]);
        let narrow = vec![
            op(OpCode::CPUI_INT_ADD, Some(isa.t(0)), vec![isa.x(16), isa.k(0x10)]),
            op(OpCode::CPUI_LOAD, Some(vn(&isa.r, 16 * 8, 4)), vec![isa.k(2), isa.t(0)]),
        ];
        let got = walk(&m, &[isa.set(16, 0x24000), narrow, isa.call_reg(0x20008, 16)], &[]);
        assert_eq!(got, vec![(0x20004, 0x24010, XrefKind::Read)], "`ldr w16` loads no pointer");
    }

    /// The `adrp` pages a straight-line run supersedes, and the rows it files.
    fn pages(m: &Machine, insns: &[Vec<FullOp>], targets: &[u64]) -> (Vec<(u64, u64)>, Vec<(u64, u64, XrefKind)>) {
        let mut t = Tracker::default();
        for &at in targets {
            t.enter(at);
        }
        for (i, ops) in insns.iter().enumerate() {
            let vma = 0x20000 + 4 * i as u64;
            let calls = ops.iter().any(|op| matches!(op.opcode, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND));
            t.step(m, Insn { vma, ops, fall: Some(vma + 4), branches: &[], calls, formed: Formed::default() });
        }
        let funcs = BTreeSet::from([0x20000]);
        (t.superseded(&funcs), t.finish(&funcs))
    }

    /// RISC-V `auipc xN,0` leaves its own address, the high half of a nearby
    /// one: completed elsewhere it was a step, as an `adrp` page is, and alone
    /// or used at offset 0 it is the address of the instruction.
    #[test]
    fn an_auipc_of_zero_the_pair_completes_elsewhere_is_superseded() {
        let isa = Isa::new();
        let m = isa.machine(true);
        let auipc = |d: u64| {
            vec![
                op(OpCode::CPUI_INT_LEFT, Some(isa.t(1)), vec![isa.k(0), vn(&isa.c, 0xc, 4)]),
                op(OpCode::CPUI_INT_ADD, Some(isa.x(d)), vec![isa.t(1), isa.k(0x20000)]),
            ]
        };
        let (gone, rows) = pages(&m, &[auipc(0), isa.add(0, 0, 0x28)], &[]);
        assert_eq!(gone, vec![(0x20000, 0x20000)], "`auipc a0,0; addi a0,a0,40`");
        assert_eq!(rows, vec![(0x20004, 0x20028, XrefKind::Data)]);
        let (gone, rows) = pages(&m, &[auipc(0), isa.load(0, 0, 0x10)], &[]);
        assert_eq!((gone, rows), (vec![(0x20000, 0x20000)], vec![(0x20004, 0x20010, XrefKind::Read)]));
        assert!(pages(&m, &[auipc(0)], &[]).0.is_empty(), "alone it is its own address");
        assert!(pages(&m, &[auipc(0), isa.load(1, 0, 0)], &[]).0.is_empty(), "read at offset 0");
        assert!(pages(&m, &[auipc(0), isa.add(0, 0, 0x28)], &[0x20004]).0.is_empty(), "past a join");
        // `jalr t1,-20(t1)`: the sum, its low bit cleared by a mask nothing folds, the jump.
        let jalr = vec![
            op(OpCode::CPUI_INT_ADD, Some(isa.t(2)), vec![isa.x(6), isa.k(0xffff_ffff_ffff_ffec)]),
            op(OpCode::CPUI_INT_NEGATE, Some(isa.t(3)), vec![isa.k(1)]),
            op(OpCode::CPUI_INT_AND, Some(isa.t(4)), vec![isa.t(2), isa.t(3)]),
            op(OpCode::CPUI_BRANCHIND, None, vec![isa.t(4)]),
        ];
        let (gone, rows) = pages(&m, &[auipc(6), jalr], &[]);
        assert_eq!(gone, vec![(0x20000, 0x20000)], "a jump through the completed pair");
        assert!(rows.is_empty(), "the jump itself is no row of the carry's");
        let masked = vec![
            op(OpCode::CPUI_INT_ADD, Some(isa.t(2)), vec![isa.x(6), isa.k(0xffff_ffff_ffff_ffec)]),
            op(OpCode::CPUI_INT_AND, Some(isa.t(4)), vec![isa.t(2), isa.x(7)]),
            op(OpCode::CPUI_BRANCHIND, None, vec![isa.t(4)]),
        ];
        assert!(pages(&m, &[auipc(6), masked], &[]).0.is_empty(), "a mask nothing knows is no alignment");
    }

    /// An `adrp` page completed into another address was a step to it; one
    /// the run also uses at offset 0, or never completes, is the page's own datum.
    #[test]
    fn an_adrp_page_the_pair_completes_elsewhere_is_superseded() {
        use super::super::kuna_poolref::PoolImage;
        let isa = Isa::new();
        // `adrp x16, ..`, then three `nop`s.
        let adrp: [u8; 16] = [0x10, 0, 0, 0x90, 0x1f, 0x20, 0x03, 0xd5, 0x1f, 0x20, 0x03, 0xd5, 0x1f, 0x20, 0x03, 0xd5];
        let img = PoolImage::from_ranges(vec![(0x20000, 0x20010, &adrp[..])], 8, true).unwrap();
        let m = Machine { code: Some(img), ..isa.machine(false) };
        let (gone, rows) = pages(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10)], &[]);
        assert_eq!(gone, vec![(0x20000, 0x24000)]);
        assert_eq!(rows, vec![(0x20004, 0x24010, XrefKind::Read)], "the page is no row of the carry's");
        let (gone, _) = pages(&m, &[isa.set(8, 0x24000), isa.add(9, 8, 0x10), isa.load(0, 8, 0x20)], &[]);
        assert_eq!(gone, vec![(0x20000, 0x24000)], "the page still in x8 is still only a base");
        for at_page in [vec![isa.set(16, 0x24000), isa.load(16, 16, 0)], vec![isa.set(0, 0x24000), isa.add(0, 0, 0)]] {
            assert!(pages(&m, &at_page, &[]).0.is_empty(), "offset 0 names the page itself");
        }
        let field = [isa.set(0, 0x24000), isa.add(0, 0, 0), isa.store(1, 0, 0x18)];
        assert!(pages(&m, &field, &[]).0.is_empty(), "`add #0` is the `:lo12:` of the symbol at the page");
        let both = [isa.set(8, 0x24000), isa.load(0, 8, 0x8), isa.load(1, 8, 0)];
        assert!(pages(&m, &both, &[]).0.is_empty(), "the page's own datum is read too");
        let copy = vec![op(OpCode::CPUI_COPY, Some(isa.x(9)), vec![isa.x(8)])];
        let (gone, _) = pages(&m, &[isa.set(8, 0x24000), copy, isa.load(0, 9, 0x10)], &[]);
        assert_eq!(gone, vec![(0x20000, 0x24000)], "a copy of the page uses nothing at it");
        assert!(pages(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10)], &[0x20004]).0.is_empty(), "past a join");
        assert!(pages(&m, &[isa.set(16, 0x24010), isa.load(16, 16, 0x10)], &[]).0.is_empty(), "not a page");
        let mut adr = adrp;
        adr[3] = 0x10;
        let img = PoolImage::from_ranges(vec![(0x20000, 0x20010, &adr[..])], 8, true).unwrap();
        let m = Machine { code: Some(img), ..isa.machine(false) };
        assert!(pages(&m, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10)], &[]).0.is_empty(), "`adr` names its label");
        let x86 = isa.machine(false);
        assert!(pages(&x86, &[isa.set(16, 0x24000), isa.load(16, 16, 0x10)], &[]).0.is_empty(), "no adrp");
    }

    /// Swift's string literal: `adrp/add` forms the literal, `sub #0x20` biases
    /// it into the string object's pointer. The literal stays the reference.
    #[test]
    fn a_constant_subtracted_from_an_address_is_a_bias() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let sub = vec![op(OpCode::CPUI_INT_SUB, Some(isa.x(8)), vec![isa.x(8), isa.k(0x20)])];
        let got = walk(&m, &[isa.set(8, 0x24000), isa.add(8, 8, 0x40), sub], &[]);
        assert_eq!(got, vec![(0x20004, 0x24040, XrefKind::Data)]);
    }

    /// `mov rax,[rip+slot]; call rax` calls through the slot; `call [rip+slot]`
    /// is one instruction, which [`super::super::xrefs`] files itself.
    #[test]
    fn a_register_copied_from_a_direct_slot_operand_calls_through_it() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let mov = vec![op(OpCode::CPUI_COPY, Some(isa.x(0)), vec![isa.mem(0x24010, 8)])];
        let got = walk(&m, &[mov, isa.call_reg(0x20004, 0)], &[]);
        assert_eq!(got, vec![(0x20004, 0x24010, XrefKind::Call)]);
        let one = vec![
            op(OpCode::CPUI_COPY, Some(isa.t(0)), vec![isa.mem(0x24010, 8)]),
            op(OpCode::CPUI_CALLIND, None, vec![isa.t(0)]),
        ];
        assert!(walk(&m, &[one], &[]).is_empty());
        let word = vec![op(OpCode::CPUI_COPY, Some(vn(&isa.r, 0, 4)), vec![isa.mem(0x24010, 4)])];
        assert!(walk(&m, &[word, isa.call_reg(0x20004, 0)], &[]).is_empty(), "a 32-bit load is no pointer");
    }

    #[test]
    fn a_value_past_a_label_inside_the_instruction_is_not_filed() {
        let isa = Isa::new();
        let m = isa.machine(false);
        let cinc = vec![
            op(OpCode::CPUI_COPY, Some(isa.t(0)), vec![isa.x(0)]),
            op(OpCode::CPUI_CBRANCH, None, vec![vn(&isa.c, 2, 8), isa.x(5)]),
            op(OpCode::CPUI_INT_ADD, Some(isa.t(0)), vec![isa.x(0), isa.k(1)]),
            op(OpCode::CPUI_COPY, Some(isa.x(0)), vec![isa.t(0)]),
        ];
        let got = walk(&m, &[isa.set(0, 0x21000), cinc], &[]);
        assert!(got.is_empty(), "`cinc x0,x0,eq` leaves x0 or x0 + 1: {got:?}");
    }

    /// `rN`, a 32-bit ARM register.
    fn r(isa: &Isa, n: u64) -> VarnodeData {
        vn(&isa.r, n * 8, 4)
    }

    /// `movw rD,#imm` as A32 (`rD = imm`) or Thumb-2 (`rD = zext(imm:2)`) lifts it.
    fn movw(isa: &Isa, d: u64, imm: u64, thumb: bool) -> Vec<FullOp> {
        if thumb {
            vec![op(OpCode::CPUI_INT_ZEXT, Some(r(isa, d)), vec![vn(&isa.c, imm, 2)])]
        } else {
            vec![op(OpCode::CPUI_COPY, Some(r(isa, d)), vec![vn(&isa.c, imm, 4)])]
        }
    }

    /// `movt rD,#imm`: `rD = (imm << 16) | (rD & 0xffff)`.
    fn movt(isa: &Isa, d: u64, imm: u64) -> Vec<FullOp> {
        let (hi, lo) = (vn(&isa.u, 0x100, 4), vn(&isa.u, 0x108, 4));
        vec![
            op(OpCode::CPUI_INT_LEFT, Some(hi.clone()), vec![vn(&isa.c, imm, 4), vn(&isa.c, 16, 4)]),
            op(OpCode::CPUI_INT_AND, Some(lo.clone()), vec![r(isa, d), vn(&isa.c, 0xffff, 4)]),
            op(OpCode::CPUI_INT_OR, Some(r(isa, d)), vec![hi, lo]),
        ]
    }

    /// `movw r0,#0x698` and `movt r0,#0x1` in A32, then `movw r0,#0x64c` in
    /// Thumb-2, then `movw r0,#0x2000` and `movw r1,#0x10` in A32, from
    /// 0x20000; the rest is padding.
    const PAIRS: [u8; 24] = [
        0x98, 0x06, 0x00, 0xe3,
        0x01, 0x00, 0x40, 0xe3,
        0x40, 0xf2, 0x4c, 0x60,
        0x00, 0x00, 0x02, 0xe3,
        0x10, 0x10, 0x00, 0xe3,
        0, 0, 0, 0,
    ];

    fn arm(isa: &Isa) -> Machine<'static> {
        let img = PoolImage::from_ranges(vec![(0x20000, 0x20018, &PAIRS[..])], 4, true).unwrap();
        Machine { halves: Some(img), ptr: 4, ..isa.machine(false) }
    }

    /// The string `movw r0,#0x698; movt r0,#0x1` names is 0x10698, filed at the
    /// `movt`, though its `movw` half is below the floor; Thumb-2's encoding of
    /// the `movw` reads the same.
    #[test]
    fn a_movt_completing_a_movw_forms_the_address() {
        let isa = Isa::new();
        let m = arm(&isa);
        let got = walk(&m, &[movw(&isa, 0, 0x698, false), movt(&isa, 0, 1)], &[]);
        assert_eq!(got, vec![(0x20004, 0x10698, XrefKind::Data)]);
        let mut t = Tracker::default();
        for (vma, ops) in [(0x20008, movw(&isa, 0, 0x64c, true)), (0x2000c, movt(&isa, 0, 1))] {
            let formed = Formed::default();
            t.step(&m, Insn { vma, ops: &ops, fall: Some(vma + 4), branches: &[], calls: false, formed });
        }
        assert_eq!(t.finish(&BTreeSet::new()), vec![(0x2000c, 0x1064c, XrefKind::Data)]);
    }

    #[test]
    fn a_half_is_only_a_movws_and_only_a_movt_completes_it() {
        let isa = Isa::new();
        let m = arm(&isa);
        let unread = Machine { halves: None, ..arm(&isa) };
        let got = walk(&unread, &[movw(&isa, 0, 0x698, false), movt(&isa, 0, 1)], &[]);
        assert!(got.is_empty(), "no code image, no movw: {got:?}");
        let mov = walk(&m, &[isa.set(9, 0), movw(&isa, 0, 0x698, false), movt(&isa, 0, 1)], &[]);
        assert!(mov.is_empty(), "the word at 0x20004 is a movt, not a movw: {mov:?}");
        let unmapped = walk(&m, &[movw(&isa, 0, 0x698, false), movt(&isa, 0, 7)], &[]);
        assert!(unmapped.is_empty(), "0x70698 is not mapped: {unmapped:?}");
        let add = vec![op(OpCode::CPUI_INT_ADD, Some(r(&isa, 0)), vec![r(&isa, 0), vn(&isa.c, 0x10000, 4)])];
        let added = walk(&m, &[movw(&isa, 0, 0x698, false), add], &[]);
        assert!(added.is_empty(), "an add to a half below the floor builds a number: {added:?}");
        let joined = walk(&m, &[movw(&isa, 0, 0x698, false), movt(&isa, 0, 1)], &[0x20004]);
        assert!(joined.is_empty(), "the movt is a branch target: {joined:?}");
    }

    /// Only a half masked to 16 bits in the same instruction completes:
    /// `movw; orr` and `movw; and #0xffff; orr` build numbers.
    #[test]
    fn an_orr_without_an_in_instruction_mask_builds_a_number() {
        let isa = Isa::new();
        let m = arm(&isa);
        let and = vec![op(OpCode::CPUI_INT_AND, Some(r(&isa, 0)), vec![r(&isa, 0), vn(&isa.c, 0xffff, 4)])];
        let orr = vec![op(OpCode::CPUI_INT_OR, Some(r(&isa, 0)), vec![r(&isa, 0), vn(&isa.c, 0x10000, 4)])];
        let got = walk(&m, &[movw(&isa, 0, 0x698, false), orr.clone()], &[]);
        assert!(got.is_empty(), "the orr did not mask the half: {got:?}");
        let split = walk(&m, &[movw(&isa, 0, 0x698, false), and, orr], &[]);
        assert!(split.is_empty(), "mask and orr in separate instructions are not a movt: {split:?}");
    }

    /// A32 lifts its `movw` as a copy of a 4-byte constant at a 4-byte
    /// instruction and Thumb-2 as a zero extension of a 2-byte one; a 2-byte
    /// Thumb-16 `movs` whose trailing bytes alias A32 `movw` leaves no half.
    #[test]
    fn a_movw_is_its_encodings_own_lift() {
        let isa = Isa::new();
        let m = arm(&isa);
        let pair = |vma: u64, fall_step: u64, imm, thumb| {
            let mut t = Tracker::default();
            let first = movw(&isa, 0, imm, thumb);
            let second = movt(&isa, 0, 1);
            t.step(
                &m,
                Insn { vma, ops: &first, fall: Some(vma + fall_step), branches: &[], calls: false, formed: Formed::default() },
            );
            let next = vma + fall_step;
            t.step(
                &m,
                Insn { vma: next, ops: &second, fall: Some(next + 4), branches: &[], calls: false, formed: Formed::default() },
            );
            t.finish(&BTreeSet::new())
        };
        assert_eq!(pair(0x20000, 4, 0x698, false), vec![(0x20004, 0x10698, XrefKind::Data)]);
        assert!(pair(0x20000, 4, 0x698, true).is_empty(), "A32 bytes under a Thumb-2 lift");
        assert!(pair(0x20000, 2, 0x698, false).is_empty(), "2-byte Thumb-16 instruction is not a movw");
        assert_eq!(pair(0x20008, 4, 0x64c, true), vec![(0x2000c, 0x1064c, XrefKind::Data)]);
        assert!(pair(0x20008, 4, 0x64c, false).is_empty(), "Thumb-2 bytes under an A32 lift");
    }

    /// A half below the floor never leaks through a truncation or into a
    /// binary op with a second carried value; a whole-register copy preserves it.
    #[test]
    fn a_half_survives_copy_but_not_narrowing_or_mixing_below_floor() {
        let isa = Isa::new();
        let m = arm(&isa);
        let mv = vec![op(OpCode::CPUI_COPY, Some(r(&isa, 1)), vec![r(&isa, 0)])];
        let copied = walk(&m, &[movw(&isa, 0, 0x698, false), mv, movt(&isa, 1, 1)], &[]);
        assert_eq!(copied, vec![(0x20008, 0x10698, XrefKind::Data)]);

        let uxtb = vec![
            op(OpCode::CPUI_SUBPIECE, Some(vn(&isa.u, 0x100, 1)), vec![r(&isa, 0), vn(&isa.c, 0, 4)]),
            op(OpCode::CPUI_INT_ZEXT, Some(r(&isa, 0)), vec![vn(&isa.u, 0x100, 1)]),
        ];
        let narrowed = walk(&m, &[movw(&isa, 0, 0x698, false), uxtb, movt(&isa, 0, 1)], &[]);
        assert!(narrowed.is_empty(), "uxtb narrows the half away: {narrowed:?}");

        let mut t = Tracker::default();
        let a = movw(&isa, 0, 0x2000, false);
        let b = movw(&isa, 1, 0x10, false);
        let add = vec![op(OpCode::CPUI_INT_ADD, Some(r(&isa, 0)), vec![r(&isa, 0), r(&isa, 1)])];
        for (vma, ops) in [(0x2000c, &a), (0x20010, &b), (0x20014, &add)] {
            t.step(&m, Insn { vma, ops, fall: Some(vma + 4), branches: &[], calls: false, formed: Formed::default() });
        }
        let mixed = t.finish(&BTreeSet::new());
        assert!(mixed.is_empty(), "a half below the floor must not feed add: {mixed:?}");
    }

    /// A completed pair is a carried address like any other: a load through it
    /// is a read.
    #[test]
    fn a_load_through_a_completed_pair_is_a_read() {
        let isa = Isa::new();
        let m = arm(&isa);
        let ldr = vec![op(OpCode::CPUI_LOAD, Some(r(&isa, 1)), vec![isa.k(2), r(&isa, 0)])];
        let got = walk(&m, &[movw(&isa, 0, 0x698, false), movt(&isa, 0, 1), ldr], &[]);
        assert_eq!(got, vec![(0x20004, 0x10698, XrefKind::Data), (0x20008, 0x10698, XrefKind::Read)]);
    }

    /// Boundary immediates (`#0`, `#0xffff` in `MASK_VALUES`), interleaved pairs,
    /// `Rd == 15` (`adr.w` aliasing), and `movw` across a call in a preserved vs
    /// caller-saved register.
    #[test]
    fn movw_boundary_interleaved_call_and_rd15_cases() {
        let isa = Isa::new();
        let bytes: [u8; 32] = [
            0x00, 0x00, 0x00, 0xe3,
            0xff, 0x0f, 0x0f, 0xe3,
            0x0f, 0xf2, 0x0f, 0x03,
            0x40, 0xf2, 0x98, 0x6d,
            0x98, 0x06, 0x00, 0xe3,
            0x4c, 0x16, 0x00, 0xe3,
            0x98, 0x46, 0x00, 0xe3,
            0, 0, 0, 0,
        ];
        let preserved = [(4 * 8, 4 * 8 + 4)];
        let img = PoolImage::from_ranges(vec![(0x20000, 0x20020, &bytes[..])], 4, true).unwrap();
        let m = Machine { halves: Some(img), ptr: 4, preserved: &preserved, ..isa.machine(false) };

        let step_pair = |vma: u64, d: u64, lo: u64, hi: u64, thumb: bool| {
            let mut t = Tracker::default();
            let first = movw(&isa, d, lo, thumb);
            let second = movt(&isa, d, hi);
            t.step(&m, Insn { vma, ops: &first, fall: Some(vma + 4), branches: &[], calls: false, formed: Formed::default() });
            t.step(&m, Insn { vma: vma + 4, ops: &second, fall: Some(vma + 8), branches: &[], calls: false, formed: Formed::default() });
            t.finish(&BTreeSet::new())
        };
        assert_eq!(step_pair(0x20000, 0, 0, 2, false), vec![(0x20004, 0x20000, XrefKind::Data)]);
        assert_eq!(step_pair(0x20004, 0, 0xffff, 1, false), vec![(0x20008, 0x1ffff, XrefKind::Data)]);
        assert!(step_pair(0x20008, 3, 0xf20f, 1, false).is_empty(), "Thumb-2 adr.w with Rd=15 bits is not A32 movw");
        assert!(step_pair(0x2000c, 13, 0x698, 1, true).is_empty(), "Thumb-2 movw with Rd=sp is unpredictable");

        let mut t = Tracker::default();
        let ops0 = movw(&isa, 0, 0x698, false);
        let ops1 = movw(&isa, 1, 0x64c, false);
        let ops2 = movt(&isa, 0, 1);
        let ops3 = movt(&isa, 1, 1);
        for (vma, ops) in [(0x20010, &ops0), (0x20014, &ops1), (0x20018, &ops2), (0x2001c, &ops3)] {
            t.step(&m, Insn { vma, ops, fall: Some(vma + 4), branches: &[], calls: false, formed: Formed::default() });
        }
        t.enter(0x20014);
        assert_eq!(
            t.finish(&BTreeSet::new()),
            vec![(0x2001c, 0x1064c, XrefKind::Data)],
            "join at 0x20014 drops r0's pair while keeping r1's"
        );

        let call = vec![op(OpCode::CPUI_CALL, None, vec![vn(&isa.c, 0x30000, 4)])];
        let mut t = Tracker::default();
        let w4 = movw(&isa, 4, 0x698, false);
        let t4 = movt(&isa, 4, 1);
        t.step(&m, Insn { vma: 0x20018, ops: &w4, fall: Some(0x2001c), branches: &[], calls: false, formed: Formed::default() });
        t.step(&m, Insn { vma: 0x2001c, ops: &call, fall: Some(0x20020), branches: &[], calls: true, formed: Formed::default() });
        t.step(&m, Insn { vma: 0x20020, ops: &t4, fall: Some(0x20024), branches: &[], calls: false, formed: Formed::default() });
        assert_eq!(t.finish(&BTreeSet::new()), vec![(0x20020, 0x10698, XrefKind::Data)]);

        let mut t = Tracker::default();
        let w0 = movw(&isa, 0, 0x698, false);
        let t0 = movt(&isa, 0, 1);
        t.step(&m, Insn { vma: 0x20010, ops: &w0, fall: Some(0x20014), branches: &[], calls: false, formed: Formed::default() });
        t.step(&m, Insn { vma: 0x20014, ops: &call, fall: Some(0x20018), branches: &[], calls: true, formed: Formed::default() });
        t.step(&m, Insn { vma: 0x20018, ops: &t0, fall: Some(0x2001c), branches: &[], calls: false, formed: Formed::default() });
        assert!(t.finish(&BTreeSet::new()).is_empty(), "caller-saved r0 does not survive a call");
    }
}
