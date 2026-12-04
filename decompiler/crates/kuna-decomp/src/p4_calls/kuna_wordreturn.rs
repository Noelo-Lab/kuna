//! (kuna) A function whose every RETURN hands back a constant a 32-bit write
//! left in the 64-bit return register returns that word (P4).
//!
//! x86-64 `mov $0xffffffff,%eax` and AArch64 `mov w0,#-1` write the low word of
//! the return register and zero the rest. Upstream trims a returned zero
//! extension to the word it extends with `SubvariableFlow`, starting from the
//! `INT_ZEXT`, so `mov 0x10(%rdi),%eax; ret` returns four bytes. A constant
//! leaves no such op: x86-64 lifts `mov $imm32,%eax` as `RAX = COPY #imm:8`,
//! and the folding rules turn every other way of writing a constant word
//! (`xor %eax,%eax`, `mov w0,#-1`) into the same COPY. Nothing starts the trim,
//! so a function whose every RETURN hands back a constant kept the whole
//! register: `unsigned long f(..) { .. return 0xffffffff; }` for C's
//! `int f(..) { .. return -1; }`, where the same function was trimmed to the
//! word once one RETURN computed its value.
//!
//! [`RuleWordReturn`] starts that trim at a RETURN of the 8-byte general return
//! register when every value every RETURN hands back, through copies and
//! joins, is a constant below 2^32, and one of them sets bit 31. Such a
//! constant is the instructions' own evidence: a 64-bit `-1` is `mov $-1,%rax`,
//! so `0xffffffff` written through the low word is a 32-bit value, where `0`
//! or `7` is written the same way for an `int` and a `long` and says nothing
//! (a `long` function returning only those keeps the register, and its
//! callers are spared a second decompile). A compiler writes a constant
//! through the low word, the shorter encoding, unless it is an address: `lea`
//! and `adrp` write the whole register, and a non-PIE `mov $global,%eax` is a
//! 32-bit write of one. So a constant that could address something in the
//! image keeps the register, and [`seed`] marks, on the freshly lifted p-code,
//! the constants below the first page's end or with bit 31 set that an
//! instruction naming the whole register writes (`LEA RAX,[0x3a0]` in a small
//! shared object, which reads like `MOV EAX,0x3a0` once lifted; AArch64
//! `mov x0,#0xffffffff` for an `unsigned long`, where `mov w0,#-1` is an
//! `int`); `RulePropagateCopy` carries the mark to the COPYs that take its
//! constant. The flow is upstream's return pull, unchanged: it takes every
//! RETURN to the word or none, it reads the dead-code consumption of the
//! RETURNs, and `kuna_zextreturn::zero_extended_word` keeps the whole register
//! where the callers say the upper half is part of the value (a caller
//! computing with all of `rax`): x86-64 and clang's AArch64 code write an
//! `unsigned long` `0xffffffff` through the low word too, and only such a
//! caller tells it from an `int`. A RETURN that computes its value is left to
//! upstream's own trims. The rule runs on x86-64 and AArch64, where a
//! write of the low 32 bits zeroes the rest of the register; MIPS64, RISC-V
//! and the other 64-bit targets sign-extend a 32-bit result or write the whole
//! register, so a zero-extended word there is a 64-bit value. Go and Rust
//! keep the register: their `int` and `usize` are eight bytes, and a Rust
//! `None` of a reference or a slice is a constant zero in `rax`.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::op::pcodeop_addlflags::kuna_widecopy;
use crate::op::PcodeOp;

/// The first page: with the words that set bit 31, the only constants whose
/// instruction is read.
const FIRST_PAGE: u64 = 0x1000;

/// The 8-byte general output registers of `fd`'s model, with their names.
fn whole_registers(arch: &Architecture, fd: &Funcdata) -> Vec<(Address, String)> {
    let proto = fd.get_func_proto();
    let model = if proto.has_model() { Some(proto.model()) } else { fd.get_arch().defaultfp.as_ref() };
    let Some(out) = model.and_then(|m| m.output_list()) else { return Vec::new() };
    let t = arch.translate();
    out.get_entry()
        .iter()
        .filter(|e| e.get_type() == type_class::TYPECLASS_GENERAL && e.get_size() == 8)
        .map(|e| {
            let space = e.get_space();
            (Address::new(Rc::clone(space), e.get_base()), t.get_register_name(space, e.get_base(), 8))
        })
        .filter(|(_, name)| !name.is_empty())
        .collect()
}

/// Does the instruction at `at` name `register` as its destination, the first
/// operand of its assembly?
fn names_destination(arch: &Architecture, at: &Address, register: &str) -> bool {
    let (mut mnemonic, mut body) = (String::new(), String::new());
    if arch.translate().print_assembly_into(at, &mut mnemonic, &mut body).is_err() {
        return false;
    }
    body.split(',').next().is_some_and(|d| d.trim().eq_ignore_ascii_case(register))
}

/// Mark the COPYs of a nonzero constant in the first page or with bit 31 set
/// into an 8-byte general return register of `fd`, and the ORs of such a
/// constant into it (AArch64 `orr x0,xzr,#0xffffffff`, `movk`), whose
/// instruction writes the whole register, on the freshly lifted p-code.
pub fn seed(arch: &Architecture, fd: &mut Funcdata) {
    let lang = fd.get_arch().source_lang;
    if !fd.get_arch().zext_word_writes || lang.is_go() || lang.is_rust() {
        return;
    }
    let registers = whole_registers(arch, fd);
    if registers.is_empty() {
        return;
    }
    let mut marks: Vec<OpId> = Vec::new();
    for id in fd.obank().iter_alive() {
        let Some(op) = fd.obank().get(id) else { continue };
        let slot = match op.code() {
            OpCode::CPUI_COPY => 0,
            OpCode::CPUI_INT_OR => 1,
            _ => continue,
        };
        let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) else { continue };
        let Some(input) = op.get_in(slot).and_then(|v| fd.vbank().get(v)) else { continue };
        let c = input.get_offset();
        if out.get_size() != 8 || !input.is_constant() || c == 0 || (c >= FIRST_PAGE && c >> 31 != 1) {
            continue;
        }
        let Some((_, name)) = registers.iter().find(|(addr, _)| addr == out.get_addr()) else { continue };
        if names_destination(arch, op.get_addr(), name) {
            marks.push(id);
        }
    }
    for id in marks {
        if let Some(op) = fd.obank_mut().get_mut(id) {
            op.set_additional_flag(kuna_widecopy);
        }
    }
}

/// (Called by `RulePropagateCopy` as it hands the input of `copy` to `op`.) A
/// COPY that now copies a marked COPY's constant writes the same value.
pub(crate) fn note_propagated(data: &mut Funcdata, copy: OpId, op: OpId) {
    let marked = data.obank().get(copy).is_some_and(|c| c.get_addlflags() & kuna_widecopy != 0);
    if !marked {
        return;
    }
    if let Some(o) = data.obank_mut().get_mut(op).filter(|o| o.code() == OpCode::CPUI_COPY) {
        o.set_additional_flag(kuna_widecopy);
    }
}

/// Could the constant `c` be the address of something in the image? Below the
/// first page only an embedded file's start is taken for one.
fn could_be_address(data: &Funcdata, c: u64) -> bool {
    if c < FIRST_PAGE {
        return data.get_arch().blob_entries.contains(&c);
    }
    let Some(loader) = data.get_arch().loader.as_ref() else { return false };
    let Ok(mut image) = loader.try_borrow_mut() else { return true };
    if let Some(bytes) = image.shared_bytes() {
        return bytes.mapped_covers(c, c + 1);
    }
    let segments = image.get_segments();
    if !segments.is_empty() {
        return segments.iter().any(|&(lo, hi, _)| lo <= c && c < hi);
    }
    let Some(space) = data.get_address().get_space() else { return true };
    let mut byte = [0u8; 1];
    image.load_fill(&mut byte, &Address::new(Rc::clone(space), c)).is_ok()
}

/// Whether every value `vn` takes, through copies and joins, is a COPY of a
/// constant that `accept` takes (`None` when one is not), and whether one of
/// them sets bit 31.
fn walk(data: &Funcdata, vn: VarnodeId, accept: impl Fn(&PcodeOp, u64) -> bool) -> Option<bool> {
    let mut work = vec![vn];
    let mut seen = BTreeSet::new();
    let mut bit31 = false;
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 64 {
            return None;
        }
        let def = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d))?;
        match def.code() {
            OpCode::CPUI_COPY => {
                let src = def.get_in(0).and_then(|i| data.vbank().get(i))?;
                if !src.is_constant() {
                    work.extend(def.get_in(0));
                } else if accept(def, src.get_offset()) {
                    bit31 |= src.get_offset() & 0x8000_0000 != 0;
                } else {
                    return None;
                }
            }
            OpCode::CPUI_MULTIEQUAL => work.extend((0..def.num_input()).filter_map(|i| def.get_in(i))),
            _ => return None,
        }
    }
    Some(bit31)
}

/// Whether every value the RETURN input `vn` hands back is a constant word
/// that is no address, and whether one sets bit 31.
fn words(data: &Funcdata, vn: VarnodeId) -> Option<bool> {
    walk(data, vn, |def, c| c >> 32 == 0 && def.get_addlflags() & kuna_widecopy == 0 && !could_be_address(data, c))
}

/// Does every live RETURN of `data` hand back, through copies and joins, only
/// constants? Such a function computes nothing its callers could read as a
/// zero extension.
pub(crate) fn constants_only(data: &Funcdata) -> bool {
    let mut any = false;
    for op in data.obank().iter_code(OpCode::CPUI_RETURN) {
        let Some(o) = data.obank().get(op) else { continue };
        if o.is_dead() || o.get_halt_type() != 0 || o.num_input() < 2 {
            continue;
        }
        if o.num_input() != 2 || !o.get_in(1).is_some_and(|v| walk(data, v, |_, _| true).is_some()) {
            return false;
        }
        any = true;
    }
    any
}

/// `RuleWordReturn`: trim the RETURNs of a function that returns only
/// constant words.
pub struct RuleWordReturn {
    group: String,
}

impl RuleWordReturn {
    /// Construct in group `g`.
    pub fn new(g: impl Into<String>) -> RuleWordReturn {
        RuleWordReturn { group: g.into() }
    }
}

/// The value of the RETURN `op`, when it is the 8-byte general return
/// register, its upper half known zero and unread.
fn returned_register(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    let o = data.obank().get(op)?;
    if o.is_dead() || o.get_halt_type() != 0 || o.num_input() != 2 {
        return None;
    }
    let vn = o.get_in(1)?;
    let v = data.vbank().get(vn)?;
    if v.get_size() != 8 || !v.is_written() || v.get_nz_mask() >> 32 != 0 || v.get_consume() >> 32 != 0 {
        return None;
    }
    let addr = v.get_addr();
    let space = addr.get_space()?;
    if space.get_type() != spacetype::IPTR_PROCESSOR {
        return None;
    }
    let proto = data.get_func_proto();
    if !proto.has_model() || proto.is_output_locked() {
        return None;
    }
    let general = proto.model().output().get_entry().iter().any(|e| {
        e.get_type() == type_class::TYPECLASS_GENERAL
            && e.get_size() == 8
            && e.get_space().get_index() == space.get_index()
            && e.get_base() == addr.get_offset()
    });
    general.then_some(vn)
}

impl Rule for RuleWordReturn {
    fn walks_far(&self) -> bool {
        true
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_RETURN]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleWordReturn::new(self.group.clone())))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let (arch, lang) = (data.get_arch(), data.get_arch().source_lang);
        if !arch.zext_word_writes || lang.is_go() || lang.is_rust() || data.get_active_output().is_some() {
            return 0;
        }
        let Some(vn) = returned_register(data, op) else { return 0 };
        let Some(mut bit31) = words(data, vn) else { return 0 };
        for r in data.obank().iter_code(OpCode::CPUI_RETURN).filter(|&r| r != op) {
            let Some(o) = data.obank().get(r) else { continue };
            if o.is_dead() || o.get_halt_type() != 0 || o.num_input() < 2 {
                continue;
            }
            match o.get_in(1).filter(|_| o.num_input() == 2).and_then(|w| words(data, w)) {
                Some(b) => bit31 |= b,
                None => return 0,
            }
        }
        if !bit31 {
            return 0;
        }
        crate::subflow::run_subflow(data, vn, calc_mask(4), false, false, false)
    }
}
