//! (kuna) Read which registers an x86-32 callee takes as input off its own code.
//!
//! `x86win.cspec`'s default model, `__stdcall`, has no register parameters, so
//! a direct call to a function with no declared prototype only ever recovers
//! stack arguments. A `__thiscall` callee's `this` (ECX), and a `__fastcall`
//! callee's ECX/EDX arguments, are dropped at the call; a caller that reaches
//! the callee through an incremental-link `jmp` stub learns nothing from the
//! stub's own decompile either.
//!
//! The callee's p-code is read from its entry along the straight line its first
//! instructions run, following direct `jmp`s, until a conditional branch, a call,
//! a return, an indirect jump or [`BUDGET`] instructions. A register the line
//! reads before writing any part of it is an input: once `mov cx,[eax+0xa]` has
//! set the low half, a read of all of ECX takes upper bytes no caller sets (the
//! CRT's float formatter masks them off). Some readings are not uses: storing a
//! register through the stack pointer (a `push` that saves it), a copy of a
//! register onto itself (the `mov edi,edi` hot-patch prologue, the `lea ecx,[ecx]`
//! padding nop) and a result the old value cannot change (`xor ecx,ecx`,
//! `sub ecx,ecx`, `or ecx,-1`, `and ecx,0`); a push goes through a temporary,
//! which only counts when something other than the push reads it. A callee that
//! reads ECX alone takes the spec's own `__thiscall` model at the call, and one
//! that reads ECX and EDX takes `__fastcall`. A callee that also reads EAX, EBX,
//! ESI or EDI keeps the default: it takes a convention no spec model states
//! (Borland `register`, an MSVC whole-program custom convention, `_chkstk`) or
//! captures every register (`__report_gsfailure`, `_invoke_watson`). A callee in
//! the import table is never walked.
//!
//! The registers the callee reads are its arguments whatever the caller's own
//! data flow says, so the trial scoring that puts a register in front of the
//! stack slots cannot let it end the list: a read register's trial is active,
//! one the caller never wrote included (it passes its own value through), and
//! its use does not count against another call taking the same value. Where the
//! function's stack solution rests on a guessed pop, the call-site alias scan
//! passes over these operands, as it did while they were dead: a `this` formed
//! past the guess sits at an offset that says nothing about another call's
//! slots. On by default on x86-32 Windows (`x86win.cspec`); option
//! `calleereginputs off` keeps the default model. The default `auto` is that `on`,
//! or `usercall` on a run over an MSVC-linked image that can decide it ([`resolve_auto`]).
//!
//! An indirect call has no callee to read, but MSVC's virtual dispatch states
//! its convention in the caller: `mov eax,[ecx]; call [eax+k]` (or the slot
//! loaded into a register first) calls through the vtable of the object in
//! ECX, and a virtual member function is `__thiscall` with that object as
//! `this`. Such a call takes the `__thiscall` model when ECX is not written
//! between the vtable load and the call, judged over the ops since the previous
//! call ([`virtual_call`]). A COM method is `__stdcall` and takes the interface
//! as its first pushed argument instead, so a call whose last push stores the
//! object keeps the default.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::fspec::{FuncCallSpecs, ProtoModel, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_pushedentry::pushed_arguments;

/// Instructions read from the callee's entry.
const BUDGET: usize = 64;

/// The general registers tracked, in the order of the bits of an input set.
const REGISTERS: [&str; 6] = ["EAX", "ECX", "EDX", "EBX", "ESI", "EDI"];

const ECX: u8 = 1 << 1;
const EDX: u8 = 1 << 2;
/// EAX, ECX and EDX: the registers an x86-32 convention passes arguments in.
const ARGUMENTS: u8 = 1 | ECX | EDX;
/// EAX and the callee-saved registers.
const FOREIGN: u8 = 1 | (1 << 3) | (1 << 4) | (1 << 5);

/// Whether the `custom` extension (callee-saved EBX/ESI/EDI custom arguments)
/// is on before any option: off. Under the default `auto`, [`resolve_auto`]
/// turns it on for a run that decides.
pub const CUSTOM_DEFAULT: bool = false;

/// The callee-saved registers the `custom` extension recovers, with the bit it
/// takes in [`Architecture::kuna_custom_reg_callers`]'s per-callee mask, in the
/// deterministic order they are printed (register-space order).
pub const CUSTOM: [(&str, u8); 3] = [("EBX", 1), ("ESI", 2), ("EDI", 4)];

/// The argument registers the `usercall` value adds, with their bits in the
/// same per-callee mask, in the order a key holding EAX prints them: GCC's
/// `regparm` and Borland's `register` pass the first three arguments in EAX,
/// EDX and ECX.
pub const USERCALL: [(&str, u8); 3] = [("EAX", 1 << 4), ("EDX", 1 << 6), ("ECX", 1 << 5)];

/// Whether an x86-32 function may take `loc` as an argument under a convention
/// no spec model states ([`CUSTOM`], [`USERCALL`]).
pub fn custom_argument(arch: &Architecture, loc: &VarnodeData) -> bool {
    let register = |name: &str| arch.translate().get_register_data(name);
    register("RAX").is_err()
        && CUSTOM.iter().chain(&USERCALL).any(|(name, _)| {
            register(name).is_ok_and(|argument| crate::kuna_entryregister::overlaps(&argument, loc))
        })
}

/// The spec model a callee's register inputs select.
pub(crate) fn model_name(inputs: u8) -> Option<&'static str> {
    if inputs & ECX == 0 || inputs & FOREIGN != 0 {
        return None;
    }
    Some(if inputs & EDX != 0 { "__fastcall" } else { "__thiscall" })
}

/// The `__thiscall` model, ECX's storage and EAX's, for [`virtual_call`], when
/// option `calleereginputs` is on and the language is x86-32 Windows under a
/// default model that leaves extrapop unknown.
pub fn virtual_this(arch: &Architecture) -> Option<(Rc<ProtoModel>, Address, int4, Address)> {
    if !arch.callee_reginputs || !custom_target(arch) {
        return None;
    }
    let ecx = arch.translate().get_register_data("ECX").ok()?;
    let eax = arch.translate().get_register_data("EAX").ok()?;
    let addr = Address::new(ecx.space.clone()?, ecx.offset);
    let eax_addr = Address::new(eax.space.clone()?, eax.offset);
    Some((Rc::clone(arch.get_model("__thiscall")?), addr, ecx.size as int4, eax_addr))
}

/// The `__thiscall` model for an indirect call through the vtable of the object
/// in ECX: the target is loaded from a slot of a table that is itself loaded
/// from where ECX points, and ECX holds that object from the load to the call: a
/// write to ECX in between must copy the object back (`mov eax,[ebx]; push 6;
/// mov ecx,ebx`).
/// A COM method is `__stdcall` with the interface pushed as its first argument,
/// so a call whose last push before it stores the object (ECX, or a register
/// holding the same value) keeps the default model (a `push ecx` that only
/// reserves a slot a later store fills is not that push). So does one that
/// stores the object at `[esp+4]`: GCC before 4.7 passes a member function's
/// `this` on the stack, behind the hidden pointer of a returned class
/// (`mov [esp+4],ecx; mov [esp],edx`). A `__thiscall` callee
/// removes its own stack arguments, so a call the caller cleans up after
/// (`add esp,4`, a C table of `__cdecl` function pointers; `own_cleanup`) keeps
/// it too, as does one that also holds the object in EAX (Delphi's `register` convention passes
/// it there). Values are compared over the ops since the previous call only
/// ([`Values`]): a call clobbers ECX, so a register copied from ECX before it
/// is not the object.
pub fn virtual_call(data: &Funcdata, call: OpId) -> Option<Rc<ProtoModel>> {
    use crate::kuna_swiftcall::defining_op;
    let (model, ecx, ecx_size, eax) = data.get_arch().virtual_this.as_ref()?;
    let op = data.obank().get(call).filter(|o| o.code() == OpCode::CPUI_CALLIND)?;
    let target = data.vbank().get(op.get_in(0)?)?;
    let slot_load = defining_op(data, call, target.get_addr().clone(), target.get_size(), &[OpCode::CPUI_COPY])?;
    let slot = data.obank().get(slot_load).filter(|o| o.code() == OpCode::CPUI_LOAD)?;
    let slot_ptr = data.vbank().get(slot.get_in(1)?)?;
    let table_load = defining_op(
        data,
        slot_load,
        slot_ptr.get_addr().clone(),
        slot_ptr.get_size(),
        &[OpCode::CPUI_COPY, OpCode::CPUI_INT_ADD],
    )?;
    data.obank().get(table_load).filter(|o| o.code() == OpCode::CPUI_LOAD)?;
    let sp = data.get_arch().manage().get_stack_space().and_then(|s| s.get_spacebase(0).ok())?;
    let sp_addr = Address::new(sp.space.clone()?, sp.offset);
    let mut window = Vec::new();
    let mut cur = data.op_previous_op(call);
    while let Some(id) = cur.filter(|_| window.len() < VIRTUAL_SCAN) {
        if matches!(data.obank().get(id)?.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            break;
        }
        window.push(id);
        cur = data.op_previous_op(id);
    }
    window.reverse();
    let mut values = Values::default();
    let (mut object, mut after_table, mut last_push, mut call_esp) = (None, false, None, None);
    let (mut second_ptrs, mut second_slot) = (Vec::new(), Vec::new());
    for &id in &window {
        let o = data.obank().get(id)?;
        if id == table_load {
            object = Some(values.read(data, o.get_in(1)?, id));
        }
        let esp = values.at(&sp_addr, sp.size as int4);
        if o.get_addr() == op.get_addr() && call_esp.is_none() {
            call_esp = Some(esp);
        }
        if o.code() == OpCode::CPUI_STORE && o.get_addr() != op.get_addr() {
            let ptr = values.read(data, o.get_in(1)?, id);
            if esp == Some(ptr) {
                last_push = Some(values.read(data, o.get_in(2)?, id));
            } else if let Some(&(_, at)) = second_ptrs.iter().find(|(p, _)| *p == ptr) {
                second_slot.push((at, values.read(data, o.get_in(2)?, id)));
            }
        }
        if let (OpCode::CPUI_INT_ADD, Some(esp)) = (o.code(), esp) {
            let four = |k| o.get_in(k).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 4);
            let base = if four(0) { o.get_in(1) } else if four(1) { o.get_in(0) } else { None };
            if base.is_some_and(|b| values.read(data, b, id) == esp) {
                second_ptrs.push((Value::Output(id), esp));
            }
        }
        let out = o.get_out().and_then(|v| data.vbank().get(v));
        let sets_ecx = after_table && out.is_some_and(|v| overlaps(v.get_addr(), v.get_size(), ecx, *ecx_size));
        after_table |= id == table_load;
        values.write(data, id);
        if sets_ecx && values.at(ecx, *ecx_size) != object {
            return None;
        }
    }
    let receiver = values.at(ecx, *ecx_size)?;
    let call_esp = call_esp.unwrap_or_else(|| values.at(&sp_addr, sp.size as int4));
    let second = second_slot.iter().rev().find(|(at, _)| Some(*at) == call_esp).is_some_and(|&(_, v)| v == receiver);
    if object? != receiver || last_push == Some(receiver) || second || values.at(eax, *ecx_size) == Some(receiver) {
        return None;
    }
    let cleaned = data.get_call_specs_index(call).is_some_and(|i| data.get_call_specs(i).callind_cleanup() > 0);
    (!cleaned).then(|| Rc::clone(model))
}

/// Do `(a, asize)` and `(b, bsize)` share a byte?
fn overlaps(a: &Address, asize: int4, b: &Address, bsize: int4) -> bool {
    a.get_space().map(|s| s.get_index()) == b.get_space().map(|s| s.get_index())
        && a.get_offset() < b.get_offset().wrapping_add(bsize as u64)
        && b.get_offset() < a.get_offset().wrapping_add(asize as u64)
}

/// A value [`Values`] tells apart: a storage location as it stood when the run
/// began, a constant, the output of an op, or a read of a location only partly
/// written in the run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Value {
    Entry(Option<i32>, u64, int4),
    Constant(u64, int4),
    Output(OpId),
    Partial(OpId, VarnodeId),
}

/// The values of the storage locations written in a run of ops, carried forward
/// through copies (`mov esi,ecx`, `lea eax,[ecx]`), so two registers holding
/// the same value compare equal.
#[derive(Default)]
struct Values(Vec<(Address, int4, Value)>);

impl Values {
    /// The value of `(addr, size)`, or `None` when the run wrote only part of it.
    fn at(&self, addr: &Address, size: int4) -> Option<Value> {
        match self.0.iter().rev().find(|(a, s, _)| overlaps(a, *s, addr, size)) {
            Some((a, s, v)) => (a == addr && *s == size).then_some(*v),
            None => Some(Value::Entry(addr.get_space().map(|s| s.get_index()), addr.get_offset(), size)),
        }
    }

    fn read(&self, data: &Funcdata, vn: VarnodeId, op: OpId) -> Value {
        let Some(v) = data.vbank().get(vn) else { return Value::Partial(op, vn) };
        if v.is_constant() {
            return Value::Constant(v.get_offset(), v.get_size());
        }
        self.at(v.get_addr(), v.get_size()).unwrap_or(Value::Partial(op, vn))
    }

    fn write(&mut self, data: &Funcdata, id: OpId) {
        let Some(o) = data.obank().get(id) else { return };
        let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)) else { return };
        let zero = |k| o.get_in(k).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
        let source = match o.code() {
            OpCode::CPUI_COPY => o.get_in(0),
            OpCode::CPUI_INT_ADD if zero(1) => o.get_in(0),
            OpCode::CPUI_INT_ADD if zero(0) => o.get_in(1),
            _ => None,
        };
        let value = source.map_or(Value::Output(id), |s| self.read(data, s, id));
        let (addr, size) = (out.get_addr().clone(), out.get_size());
        self.0.retain(|(a, s, _)| !overlaps(a, *s, &addr, size));
        self.0.push((addr, size, value));
    }
}

/// The stack bytes the caller removes right after the indirect call at
/// `call_at`, read where [`virtual_call`] can apply.
pub fn callind_cleanup(arch: &Architecture, call_at: &Address) -> u32 {
    if virtual_this(arch).is_none() {
        return 0;
    }
    crate::p4_calls::kuna_calleepurge::own_cleanup(arch, call_at)
}

/// Ops [`virtual_call`] reads back from the call.
const VIRTUAL_SCAN: usize = 128;

/// The model the inputs of the direct call target `entry` select, when option
/// `calleereginputs` is on and the language is x86-32 under a default model that
/// leaves extrapop unknown.
///
/// With `calleereginputs custom`, a callee-saved register (EBX/ESI/EDI) every
/// direct call site in the image sets and whose entry value the callee genuinely
/// reads ([`Architecture::kuna_custom_reg_callers`], built once by the
/// callee-first driver) becomes a leading custom argument — a synthesized model
/// is returned instead of the spec's `__thiscall`/`__fastcall`.
pub fn callee_register_model(arch: &Architecture, entry: &Address) -> Option<Rc<ProtoModel>> {
    register_model_for(arch, entry)
}

/// The model `entry`'s own evaluation should use so its decompiled parameters
/// match what its callers pass: the synthesized custom-register model the
/// whole-image rule decided, or `None` (the default evaluation is left alone,
/// byte-identical to before) when it decided nothing.
pub fn own_register_model(ctx: &crate::context::ArchContext, entry: &Address) -> Option<Rc<ProtoModel>> {
    custom_model(&ctx.kuna_custom_reg_callers, &ctx.kuna_custom_reg_models, entry)
}

/// The model `entry` takes: the synthesized custom-register model the
/// whole-image rule decided, else the spec's `__thiscall`/`__fastcall` from the
/// register straight-line walk (exactly as #1575).
fn register_model_for(arch: &Architecture, entry: &Address) -> Option<Rc<ProtoModel>> {
    if !arch.callee_reginputs {
        return None;
    }
    if let Some(m) = custom_model(&arch.kuna_custom_reg_callers, &arch.kuna_custom_reg_models, entry) {
        return Some(m);
    }
    let name = model_name(callee_register_inputs(arch, entry)?)?;
    arch.get_model(name).cloned()
}

/// (a selection) The function at `entry` is decompiled next: put the decision
/// made for it in place, where the run made one per function.
pub fn enter(arch: &mut Architecture, entry: u64) {
    if !arch.kuna_custom_reg_each.is_empty() {
        arch.kuna_custom_reg_callers = arch.kuna_custom_reg_each.get(&entry).cloned().unwrap_or_default();
    }
}

/// Look up the synthesized model the whole-image rule decided for `entry` in the
/// prebuilt per-callee maps.
fn custom_model(
    callers: &std::collections::HashMap<uintb, u16>,
    models: &std::collections::HashMap<u16, Rc<ProtoModel>>,
    entry: &Address,
) -> Option<Rc<ProtoModel>> {
    let key = *callers.get(&entry.get_offset())?;
    models.get(&key).cloned()
}

/// Model-key bits (shared by the driver that builds the maps and
/// [`Architecture::kuna_build_reginput_model`] via the driver).
pub const KEY_ECX: u16 = 1;
pub const KEY_EDX: u16 = 1 << 1;
/// The custom (EBX/ESI/EDI) mask shifts into key bits 2..5.
pub const KEY_CUSTOM_SHIFT: u16 = 2;
/// (`usercall`) EAX as an input.
pub const KEY_EAX: u16 = 1 << 5;

/// The model key of a per-callee mask of [`CUSTOM`] and [`USERCALL`] bits.
pub fn mask_key(mask: u8) -> u16 {
    let mut key = ((mask & 7) as u16) << KEY_CUSTOM_SHIFT;
    for (name, bit) in USERCALL {
        if mask & bit != 0 {
            key |= match name {
                "EAX" => KEY_EAX,
                "ECX" => KEY_ECX,
                _ => KEY_EDX,
            };
        }
    }
    key
}

/// Can the `usercall` value act on this image: `custom` applies and the value
/// is `usercall`.
pub fn usercall_applies(arch: &Architecture) -> bool {
    custom_applies(arch) && arch.callee_reginputs_usercall
}

/// Can the `custom` extension act on this image at all: [`custom_target`], with
/// the `custom` value on? The whole-image caller scan is skipped where this is
/// false, so the extension costs nothing off its target.
pub fn custom_applies(arch: &Architecture) -> bool {
    arch.callee_reginputs && arch.callee_reginputs_custom && custom_target(arch)
}

/// (option `calleereginputs auto`, the default) Take `usercall` for this run
/// when Microsoft's linker wrote the image (its `Rich` header) and the value
/// can act on it ([`custom_target`]). The drivers that decide call this: the
/// whole-binary callee-first one before its first decompile, and a selection
/// (`kuna decompile`, `--addr`, `--functions`), which looks up the callers and
/// decompiles the callees it needs. Every other run leaves `auto` as `on`.
pub fn resolve_auto(arch: &mut Architecture) {
    if arch.callee_reginputs_auto && arch.image_rich_header && custom_target(arch) {
        arch.callee_reginputs_custom = true;
        arch.callee_reginputs_usercall = true;
    }
}

/// x86-32 Windows under a default model whose extrapop is unknown, but not Delphi's: its
/// compiler spec already passes EAX, EDX and ECX, so a register a callee reads selects no
/// other model.
fn custom_target(arch: &Architecture) -> bool {
    arch.archid.starts_with("x86:LE:32:")
        && crate::kuna_fastfailnoreturn::archid_is_windows(&arch.archid)
        && !arch.archid.ends_with(":borlanddelphi")
        && arch.default_fp().map(|m| m.get_extra_pop()) == Some(EXTRAPOP_UNKNOWN)
}

/// The register names an input-register key names, in printed order, and
/// whether it is the `__thiscall` shape (ECX only). A key with EAX prints EAX,
/// EDX, ECX (the `regparm`/`register` order); one without prints ECX, EDX (the
/// `__fastcall` order). The callee-saved registers follow in register order.
pub fn key_registers(key: u16) -> (Vec<&'static str>, bool) {
    let mut regs = Vec::new();
    if key & KEY_EAX != 0 {
        regs.push("EAX");
        if key & KEY_EDX != 0 {
            regs.push("EDX");
        }
        if key & KEY_ECX != 0 {
            regs.push("ECX");
        }
    } else {
        if key & KEY_ECX != 0 {
            regs.push("ECX");
        }
        if key & KEY_EDX != 0 {
            regs.push("EDX");
        }
    }
    for (name, bit) in CUSTOM {
        if key & ((bit as u16) << KEY_CUSTOM_SHIFT) != 0 {
            regs.push(name);
        }
    }
    (regs, key & KEY_ECX != 0 && key & (KEY_EDX | KEY_EAX) == 0)
}

/// The ECX/EDX part of a callee's input-register key, from the #1575 straight-line
/// walk's raw read bits. Unlike [`model_name`] this does not bail when a
/// callee-saved register is also read: a `custom` callee that reads ECX (or ECX
/// and EDX) beside EBX/ESI/EDI must carry all of them, or the unmodelled ECX/EDX
/// stays a phantom read and the recovery misaligns.
pub fn ecx_edx_key(arch: &Architecture, entry: &Address) -> u16 {
    callee_register_inputs(arch, entry).map_or(0, raw_key)
}

/// (`usercall`) [`ecx_edx_key`] along a line that also steps over a call to a
/// stack-moving CRT helper: a probe (`_chkstk`) or a frame prologue
/// (`__SEH_prolog4`, `__EH_prolog`) changes EAX and hands ECX and EDX on as the
/// caller set them. The finished body loses ECX at that call (the helper saves
/// it on the stack it moves) and keeps EDX, so its own reads would state a
/// `__fastcall` callee by EDX alone. Past the helper, a register handed on
/// untouched to a callee whose own opening line reads it is read too.
pub fn ecx_edx_key_past_helper(arch: &Architecture, entry: &Address) -> u16 {
    if callee_register_inputs(arch, entry).is_none() {
        return 0;
    }
    walk(arch, entry, true).map_or(0, raw_key)
}

/// The [`KEY_ECX`] and [`KEY_EDX`] bits of a walk's raw read bits.
fn raw_key(raw: u8) -> u16 {
    let mut key = 0;
    if raw & ECX != 0 {
        key |= KEY_ECX;
    }
    if raw & EDX != 0 {
        key |= KEY_EDX;
    }
    key
}

/// The bit [`record`] files beside the [`CUSTOM`] bits when the body also reads
/// ECX or EDX on entry: such a callee keeps the ordinary `__thiscall` /
/// `__fastcall` resolution and takes no custom model.
pub const READS_ECX_EDX: u8 = 1 << 3;
/// (`usercall`) A read-mask bit: EAX, ECX or EDX reaches a call only as a
/// stack argument ([`Reach::StackArgument`]), so `usercall` decides nothing
/// beyond what `custom` does for the callee.
pub const SCRATCH_STACK_ARGUMENT: u8 = 1 << 7;
/// (`usercall`) The byte of a read mask above those bits holds the [`USERCALL`]
/// bits of the registers the finished body never uses but the code pushes as an
/// argument a call takes ([`pushed_arguments`]), and [`SCRATCH_STACK_ARGUMENT`]
/// where the body hands another one to a call on the stack.
pub const PUSHED_SHIFT: u32 = 8;

/// (`custom`, `usercall`) What every call the last decompile of each function
/// printed takes, and the parameter count it recovered.
#[derive(Default)]
pub struct PrintedArgs {
    /// By `(caller entry, call instruction)`.
    calls: std::collections::BTreeMap<(u64, u64), PrintedCall>,
    /// By function entry.
    params: std::collections::HashMap<u64, usize>,
}

/// One call [`PrintedArgs`] holds.
#[derive(Clone, Copy)]
pub struct PrintedCall {
    /// The callee entry, if the call states one: one through a pointer does not.
    pub callee: Option<u64>,
    /// The arguments it prints.
    pub arguments: usize,
    /// Those of them that are only the junk a slot the caller reserved with
    /// `push ecx` holds ([`reserved_slots`]).
    pub junk: usize,
}

impl PrintedArgs {
    /// Each call `caller` prints, by call instruction.
    pub fn of(&self, caller: u64) -> impl Iterator<Item = (u64, PrintedCall)> + '_ {
        self.calls.range((caller, 0)..=(caller, u64::MAX)).map(|(&(_, site), &call)| (site, call))
    }

    /// The parameters `entry` recovered, when it was decompiled and has a body
    /// of its own.
    pub fn params(&self, entry: u64) -> Option<usize> {
        self.params.get(&entry).copied()
    }

    fn forget(&mut self, caller: u64) {
        let sites: Vec<u64> = self.of(caller).map(|(site, _)| site).collect();
        for site in sites {
            self.calls.remove(&(caller, site));
        }
    }
}

/// The stack slots the call at `site` was pushed, where its code says: what the
/// `callee`'s returns pop, or what the caller takes off the stack after the
/// call. An `int 3`, which prints as a call to its handler, is pushed none.
pub fn pushed_slots(arch: &Architecture, callee: Option<u64>, site: u64) -> Option<usize> {
    use crate::p4_calls::kuna_calleepurge::{call_cleanup, callee_window, decode};
    let code = arch.manage().get_default_code_space()?;
    let at = |offset: u64| Address::new(code.clone(), offset);
    let bytes = match callee {
        Some(entry) => callee_window(arch, &at(entry), &at(site))?,
        None if decode(arch, code, site)?.0.iter().any(|(opc, ..)| *opc == OpCode::CPUI_CALLOTHER) => return Some(0),
        None => call_cleanup(arch, &at(site)),
    };
    Some(bytes as usize / 4).filter(|&slots| slots > 0)
}

/// Is `entry` a stub that jumps through a pointer (`jmp [__imp__f]`)? Its body
/// says nothing about the arguments it hands on.
fn jumps_through_pointer(arch: &Architecture, entry: &Address) -> bool {
    entry
        .get_space()
        .and_then(|space| crate::p4_calls::kuna_calleepurge::decode(arch, space, entry.get_offset()))
        .is_some_and(|insn| insn.0.iter().any(|(opc, ..)| *opc == OpCode::CPUI_BRANCHIND))
}

/// Record the callee-saved registers `entry`'s own body read on entry (the
/// post-heritage entry reads, kept only where the finished body still uses the
/// incoming value), as [`CUSTOM`] bits plus [`READS_ECX_EDX`] (also set when
/// the finished body uses ECX or EDX, or hands either on as a call's stack
/// argument in front of another; and under `usercall` the [`USERCALL`]
/// registers its finished body uses), and every direct call its decompile printed, for the two-sided
/// decision after the pass. Unlike the straight-line walk the reads see a register used past the
/// first branch or call (passed to a sub-call, then compared), which is the
/// shape the `custom` rule exists for.
pub fn record(arch: &mut Architecture, entry: &Address, data: &Funcdata) {
    arch.kuna_custom_reg_args.forget(entry.get_offset());
    if !jumps_through_pointer(arch, entry) {
        arch.kuna_custom_reg_args.params.insert(entry.get_offset(), data.get_func_proto().num_params() as usize);
    }
    // Which of EAX, ECX and EDX the code pushes as an argument a call takes.
    let pushed = std::cell::OnceCell::new();
    let reserved = reserved_slots(arch, data, &|| *pushed.get_or_init(|| pushed_arguments(arch, entry)));
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let callee = Some(fc.get_entry_address()).filter(|a| !a.is_invalid()).map(|a| a.get_offset());
        if let Some(call) = data.obank().get(fc.get_op()) {
            let (caller, site) = (entry.get_offset(), call.get_addr().get_offset());
            if let Some(callee) = callee {
                arch.kuna_custom_reg_calls.entry(callee).or_default().insert((caller, site));
            }
            let arguments = call.num_input().saturating_sub(1) as usize;
            let junk = (1..call.num_input()).filter(|&k| call.get_in(k).is_some_and(|v| reserved.contains(&v))).count();
            arch.kuna_custom_reg_args.calls.insert((caller, site), PrintedCall { callee, arguments, junk });
        }
    }
    let Some(reads) = data.kuna_entry_reads() else { return };
    let Some(space) = arch.manage().get_space_by_name("register").cloned() else { return };
    let reg_idx = space.get_index();
    let regs: Vec<(u64, u64, u8)> = CUSTOM
        .iter()
        .copied()
        .chain([("ECX", READS_ECX_EDX), ("EDX", READS_ECX_EDX)])
        .filter_map(|(name, bit)| {
            let v = arch.translate().get_register_data(name).ok()?;
            Some((v.offset, v.offset + v.size as u64, bit))
        })
        .collect();
    let mut mask = 0u8;
    let mut handed = 0u8;
    for (addr, _) in reads.read.iter().chain(&reads.declared) {
        if addr.get_space().map(|s| s.get_index()) != Some(reg_idx) {
            continue;
        }
        let at = addr.get_offset();
        for &(lo, hi, bit) in &regs {
            if (lo..hi).contains(&at) {
                mask |= bit;
            }
        }
    }
    // A read the first heritage saw that the finished body no longer makes (the
    // merge a `mov bh,1` makes with the rest of the entry EBX) is not an input.
    let custom = CUSTOM.iter().fold(0u8, |acc, &(_, bit)| acc | bit);
    if mask & custom != 0 {
        mask &= !custom | used_inputs(arch, data, &CUSTOM, false).used;
    }
    // An ECX or EDX the finished body uses, or pushes for a call (`push edx` for
    // an import, which the straight-line walk takes for a save), is an argument
    // a model of only the callee-saved registers would drop, with every stack
    // argument after it. A call's last stack argument is not counted: the slot a
    // prologue `push ecx` reserves lands there, and only that slot is lost.
    if mask & custom != 0 && mask & READS_ECX_EDX == 0 {
        let inputs = used_inputs(arch, data, &[("ECX", READS_ECX_EDX), ("EDX", READS_ECX_EDX)], true);
        if inputs.used != 0 || inputs.inner {
            mask |= READS_ECX_EDX;
        }
    }
    if arch.callee_reginputs_usercall {
        let inputs = used_inputs(arch, data, &USERCALL, true);
        mask |= inputs.used;
        if inputs.stacked != 0 {
            mask |= SCRATCH_STACK_ARGUMENT;
        }
        // The body drops an unset register pushed for a call from its arguments,
        // so the code is asked whatever the body shows.
        let code = *pushed.get_or_init(|| pushed_arguments(arch, entry));
        handed = USERCALL
            .iter()
            .filter(|(name, _)| REGISTERS.iter().position(|r| r == name).is_some_and(|k| code & (1 << k) != 0))
            .fold(0, |m, &(_, bit)| m | bit)
            & !inputs.used;
        if inputs.stacked & !inputs.used & !handed != 0 {
            handed |= SCRATCH_STACK_ARGUMENT;
        }
    }
    let mask = mask as u16 | (handed as u16) << PUSHED_SHIFT;
    if mask != 0 {
        arch.kuna_custom_reg_reads.insert(entry.get_offset(), mask);
    } else {
        arch.kuna_custom_reg_reads.remove(&entry.get_offset());
    }
}

/// The registers of `regs` whose incoming value the finished decompile still
/// uses for something other than its return value: an input Varnode with a
/// reader other than a `RETURN`, followed through copies, merges and a call's
/// indirect effect. A saved register's push and pop are gone by then.
/// `scratch` is set for EAX, ECX and EDX, registers a callee need not
/// preserve, whose entry value is often junk ([`reaches_use`]).
fn used_inputs(arch: &Architecture, data: &Funcdata, regs: &[(&str, u8)], scratch: bool) -> Inputs {
    let regs: Vec<(u64, u64, u8, u8)> = regs
        .iter()
        .filter_map(|&(name, bit)| {
            let v = arch.translate().get_register_data(name).ok()?;
            let tracked = REGISTERS.iter().position(|&r| r == name)?;
            Some((v.offset, v.offset + v.size as u64, bit, 1 << tracked))
        })
        .collect();
    let Some(reg_idx) = arch.manage().get_space_by_name("register").map(|s| s.get_index()) else {
        return Inputs::default();
    };
    let mut inputs = Inputs::default();
    let mut in_code = None;
    for vn in data.vbank().iter_def_flag(crate::varnode::varnode_flags::input) {
        let Some(v) = data.vbank().get(vn) else { continue };
        if v.get_addr().get_space().map(|s| s.get_index()) != Some(reg_idx) {
            continue;
        }
        let at = v.get_addr().get_offset();
        let Some(&(_, _, bit, tracked)) = regs.iter().find(|&&(lo, hi, ..)| (lo..hi).contains(&at)) else { continue };
        if inputs.used & bit == 0 {
            let printed = || {
                v.descend_iter().any(|op| data.obank().get(op).is_some_and(|o| o.code() != OpCode::CPUI_RETURN))
            };
            match reaches_use(data, vn, scratch) {
                Reach::Used => inputs.used |= bit,
                _ if scratch
                    && printed()
                    && *in_code.get_or_insert_with(|| entry_reads(arch, data.get_address())) & tracked != 0 =>
                {
                    inputs.used |= bit
                }
                Reach::StackArgument(in_front) => {
                    inputs.stacked |= bit;
                    inputs.inner |= in_front;
                }
                Reach::Unused => {}
            }
        }
    }
    inputs
}

/// What [`used_inputs`] finds, as the bits of its registers.
#[derive(Default)]
struct Inputs {
    used: u8,
    /// (`scratch`) One of the register's varnodes reaches a call only as a stack
    /// argument.
    stacked: u8,
    /// (`scratch`) A stacked one is in front of another stack argument.
    inner: bool,
}

/// The entry values of EAX, ECX and EDX that reach a call of `data` only as a
/// stack argument and that its instructions never read: what a slot the
/// prologue reserved with `push ecx` held when the call's arguments were
/// pushed below it.
fn reserved_slots(arch: &Architecture, data: &Funcdata, pushed: &dyn Fn() -> u8) -> Vec<VarnodeId> {
    let Some(space) = arch.manage().get_space_by_name("register").map(|s| s.get_index()) else { return Vec::new() };
    let regs: Vec<(u64, u8)> = REGISTERS[..3]
        .iter()
        .enumerate()
        .filter_map(|(k, r)| arch.translate().get_register_data(r).ok().map(|v| (v.offset, 1 << k)))
        .collect();
    let mut in_code = None;
    data.vbank()
        .iter_def_flag(crate::varnode::varnode_flags::input)
        .filter(|&vn| {
            let Some(at) = data.vbank().get(vn).map(|v| v.get_addr()) else { return false };
            let tracked = regs.iter().find(|&&(offset, _)| {
                at.get_offset() == offset && at.get_space().is_some_and(|s| s.get_index() == space)
            });
            tracked.is_some_and(|&(_, bit)| {
                matches!(reaches_use(data, vn, true), Reach::StackArgument(_))
                    && *in_code.get_or_insert_with(|| entry_reads(arch, data.get_address()) | pushed()) & bit == 0
            })
        })
        .collect()
}

/// The instructions [`entry_reads`] decodes at most.
const ENTRY_READS_BUDGET: usize = 256;
/// The instructions [`slot_read`] follows a pushed slot through at most.
const SLOT_BUDGET: usize = 32;
/// The flags whose value [`value_reads`] follows from one instruction to the next.
const FLAGS: [&str; 7] = ["CF", "PF", "AF", "ZF", "SF", "OF", "DF"];

/// Which of EAX, ECX and EDX (as [`REGISTERS`] bits) the code at `entry` reads
/// while they still hold what the caller left there, on any path up to a call:
/// what the finished body cannot always tell from a reserved slot. A read is
/// one whose value reaches something ([`value_reads`]): a store that is not a
/// push (`mov [esp+14h],edx`), a load's address, a branch, a call or another
/// register. A push does only below a frame `sub esp,N` already made, since
/// MSVC reserves a local's slot with `push ecx` in place of that `sub`, and only
/// where a call takes the slot or a load reads it back ([`slot_read`]): MSVC
/// also reserves a by-value argument's slot below the frame and builds the
/// argument in it.
pub(crate) fn entry_reads(arch: &Architecture, entry: &Address) -> u8 {
    let (Some(space), Some(regs)) = (entry.get_space().cloned(), registers(arch)) else { return 0 };
    let flags: Vec<VarnodeData> = FLAGS
        .iter()
        .filter_map(|f| arch.translate().get_register_data(f).ok())
        .map(|v| VarnodeData { space: v.space.clone(), offset: v.offset, size: v.size as u32 })
        .collect();
    let mut found = 0u8;
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![(entry.get_offset(), [0u8; 6], false, [0u8; FLAGS.len()])];
    for _ in 0..ENTRY_READS_BUDGET {
        let Some((at, written, framed, held)) = work.pop() else { break };
        if written[..3].iter().all(|&w| w != 0) || !seen.insert((at, written, framed, held)) {
            continue;
        }
        let Some(insn) = crate::p4_calls::kuna_calleepurge::decode(arch, &space, at) else { continue };
        let (ops, next) = (&insn.0, at.wrapping_add(insn.1.max(1)));
        let s = step(ops, &regs, written);
        let (read, after, held) = value_reads(ops, &regs, &flags, written, held);
        found |= read & ARGUMENTS;
        if framed {
            let pushes = pushed(ops, &regs, written) & ARGUMENTS & !found;
            if pushes != 0 && slot_read(arch, &space, &regs, next) {
                found |= pushes;
            }
        }
        let framed = framed || reserves_frame(ops, &regs);
        let far = |v: &VarnodeData| v.space.as_ref().is_some_and(|sp| sp.get_type() != spacetype::IPTR_CONSTANT);
        let branch = ops.iter().find(|(opc, ..)| *opc == OpCode::CPUI_CBRANCH).and_then(|(_, _, ins)| ins.first());
        match (s.jump, s.call, branch) {
            (Some(target), ..) => work.push((target, after, framed, held)),
            (_, Some(target), _) => {
                // A stack probe or a frame prologue hands ECX and EDX on.
                if crate::p4_calls::kuna_calleepurge::moves_stack(arch, &Address::new(space.clone(), target)) {
                    let mut written = after;
                    written[0] = 0xf;
                    work.push((next, written, framed, [0; FLAGS.len()]));
                }
            }
            (_, _, Some(target)) => {
                work.push((next, after, framed, held));
                if far(target) {
                    work.push((target.offset, after, framed, held));
                }
            }
            _ if s.ends => {}
            _ => work.push((next, after, framed, held)),
        }
    }
    found
}

/// What one instruction does with the values the caller left in the tracked
/// registers (bytes not `written` yet) and the `flags` computed from them
/// (`held`, per flag): the registers whose value reaches memory (a store's
/// address or value, unless the store is a push), a load's address, a branch,
/// a call or a register other than a flag; the registers written since; and
/// what each flag holds after. An address nothing uses (`nop dword [eax+eax]`)
/// reads nothing, nor does a register given its own value (`add eax,0`,
/// `lea ecx,[ecx+0]`), which writes nothing either. A compare reads its
/// register where a later instruction uses the flags it set.
fn value_reads(
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
    regs: &Regs,
    flags: &[VarnodeData],
    written: [u8; 6],
    mut held: [u8; FLAGS.len()],
) -> (u8, [u8; 6], [u8; FLAGS.len()]) {
    let is_unique = |v: &VarnodeData| {
        v.space.as_ref().is_some_and(|sp| sp.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
    };
    let mut written = written;
    let mut read = 0u8;
    // Per temporary: the registers it carries, and the register it equals.
    let mut temps: Vec<(VarnodeData, u8, Option<VarnodeData>)> = Vec::new();
    for (opc, out, ins) in ops {
        let carries = |v: &VarnodeData, written: &[u8; 6]| -> u8 {
            if let Some(&(_, bits, _)) = temps.iter().find(|(t, ..)| same(t, v)) {
                return bits;
            }
            if let Some(k) = flags.iter().position(|f| same(f, v)) {
                return held[k];
            }
            regs.tracked.iter().enumerate().fold(0u8, |acc, (k, r)| {
                if byte_mask(v, r) != 0 && written[k] == 0 { acc | (1 << k) } else { acc }
            })
        };
        let equals = |v: &VarnodeData| match temps.iter().find(|(t, ..)| same(t, v)) {
            Some((_, _, eq)) => eq.clone(),
            None if is_unique(v) => None,
            None => Some(v.clone()),
        };
        // The value of `ins[0]` again: a copy, or adding, subtracting, or-ing or
        // xor-ing zero, or and-ing all ones.
        let identity = match opc {
            OpCode::CPUI_COPY => ins.len() == 1,
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
                ins.len() == 2 && absorbs(OpCode::CPUI_INT_AND, &ins[1])
            }
            OpCode::CPUI_INT_AND => ins.len() == 2 && absorbs(OpCode::CPUI_INT_OR, &ins[1]),
            _ => false,
        };
        let same_value = identity.then(|| equals(&ins[0])).flatten();
        if let Some(o) = out.as_ref().filter(|o| !is_unique(o)) {
            if same_value.as_ref().is_some_and(|v| same(v, o)) {
                continue;
            }
        }
        // A result its inputs do not decide: `xor r,r`, `cmp r,r`, `or r,-1`.
        let constant = (ins.len() == 2
            && same(&ins[0], &ins[1])
            && matches!(
                opc,
                OpCode::CPUI_INT_XOR
                    | OpCode::CPUI_INT_SUB
                    | OpCode::CPUI_INT_LESS
                    | OpCode::CPUI_INT_SLESS
                    | OpCode::CPUI_INT_LESSEQUAL
                    | OpCode::CPUI_INT_SLESSEQUAL
                    | OpCode::CPUI_INT_SBORROW
                    | OpCode::CPUI_INT_EQUAL
                    | OpCode::CPUI_INT_NOTEQUAL
                    | OpCode::CPUI_BOOL_XOR
            ))
            || (matches!(opc, OpCode::CPUI_INT_OR | OpCode::CPUI_INT_AND)
                && ins.len() == 2
                && ins.iter().any(|v| absorbs(*opc, v)));
        let carried = if constant { 0 } else { ins.iter().fold(0u8, |m, v| m | carries(v, &written)) };
        match opc {
            OpCode::CPUI_STORE if ins.len() == 3 => {
                read |= carries(&ins[1], &written);
                if !same(&ins[1], &regs.sp) {
                    read |= carries(&ins[2], &written);
                }
            }
            OpCode::CPUI_LOAD if ins.len() == 2 => read |= carries(&ins[1], &written),
            OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_RETURN => read |= carried,
            _ => {}
        }
        let Some(o) = out else { continue };
        if is_unique(o) {
            temps.retain(|(t, ..)| !same(t, o));
            temps.push((o.clone(), carried, same_value));
        } else if let Some(k) = flags.iter().position(|f| same(f, o)) {
            held[k] = carried;
        } else {
            read |= carried;
        }
        for (k, r) in regs.tracked.iter().enumerate() {
            written[k] |= byte_mask(o, r);
        }
    }
    (read, written, held)
}

/// Does the code from `at`, just after a push, read the pushed slot before it
/// writes it, takes its address (`mov ecx,esp` for a by-value argument built in
/// place) or drops it? A load from it reads it (`pop ecx`), and so does a call
/// that takes it, which is every call but one to a callee that pops the slot
/// and recovered fewer parameters than come before it (an empty tag). Where the
/// line branches, or runs out, the slot counts as read.
fn slot_read(arch: &Architecture, space: &Rc<AddrSpace>, regs: &Regs, mut at: u64) -> bool {
    let constant = |v: &VarnodeData| {
        v.space.as_ref().is_some_and(|sp| sp.get_type() == spacetype::IPTR_CONSTANT).then_some(v.offset as i64)
    };
    // The bytes the slot lies above the stack pointer.
    let mut depth = 0i64;
    for _ in 0..SLOT_BUDGET {
        let Some(insn) = crate::p4_calls::kuna_calleepurge::decode(arch, space, at) else { return true };
        let next = at.wrapping_add(insn.1.max(1));
        // Temporaries holding the stack pointer plus an offset.
        let mut temps: Vec<(VarnodeData, i64)> = Vec::new();
        // A call pushes its return address before it calls.
        let before = depth;
        let mut jumped = false;
        for (opc, out, ins) in &insn.0 {
            let above = |v: &VarnodeData| {
                if same(v, &regs.sp) { Some(0) } else { temps.iter().find(|(t, _)| same(t, v)).map(|&(_, k)| k) }
            };
            match opc {
                OpCode::CPUI_LOAD if ins.len() == 2 && above(&ins[1]) == Some(depth) => return true,
                OpCode::CPUI_STORE if ins.len() == 3 && above(&ins[1]) == Some(depth) => return false,
                OpCode::CPUI_CALL => {
                    // A parameter the callee pops but never reads holds nothing it
                    // takes; one that pops nothing may be variadic.
                    let Some(target) = ins.first() else { return true };
                    let entry = Address::new(space.clone(), target.offset);
                    let pops = crate::p4_calls::kuna_calleepurge::callee_return_pop(arch, &entry).unwrap_or(0) as i64;
                    let reads = arch.kuna_custom_reg_args.params(target.offset);
                    let index = before / 4;
                    let unread = index < pops / 4 && reads.is_some_and(|p| index >= p as i64);
                    return !unread;
                }
                OpCode::CPUI_CALLIND
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN => return true,
                OpCode::CPUI_BRANCH if ins.first().is_some_and(|t| constant(t).is_none()) => {
                    at = ins[0].offset;
                    jumped = true;
                }
                _ => {}
            }
            let Some(o) = out else { continue };
            let from = match (opc, ins.as_slice()) {
                (OpCode::CPUI_COPY, [v]) => above(v),
                (OpCode::CPUI_INT_ADD, [v, c]) => above(v).zip(constant(c)).map(|(k, c)| k + c),
                (OpCode::CPUI_INT_SUB, [v, c]) => above(v).zip(constant(c)).map(|(k, c)| k - c),
                _ => None,
            };
            if same(o, &regs.sp) {
                // A push or `sub esp,N` moves the slot up; `mov esp,ebp` drops it.
                match from {
                    Some(k) => depth -= k,
                    None => return false,
                }
                if depth < 0 {
                    return false;
                }
            } else if o.space.as_ref().is_some_and(|sp| sp.get_type() == spacetype::IPTR_INTERNAL) {
                temps.retain(|(t, _)| !same(t, o));
                if let Some(k) = from {
                    temps.push((o.clone(), k));
                }
            } else if from == Some(depth) {
                return false;
            }
        }
        if !jumped {
            at = next;
        }
    }
    true
}

/// The registers, not `written` yet, whose value an instruction pushes.
fn pushed(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], regs: &Regs, written: [u8; 6]) -> u8 {
    let bits = |v: &VarnodeData| {
        regs.tracked
            .iter()
            .enumerate()
            .filter(|&(k, r)| written[k] == 0 && same(v, r))
            .fold(0u8, |m, (k, _)| m | (1 << k))
    };
    ops.iter()
        .filter(|(opc, _, ins)| *opc == OpCode::CPUI_STORE && ins.len() == 3 && same(&ins[1], &regs.sp))
        .fold(0, |m, (_, _, ins)| {
            let held = ops.iter().find_map(|(opc, out, from)| {
                (*opc == OpCode::CPUI_COPY && out.as_ref().is_some_and(|o| same(o, &ins[2]))).then(|| bits(&from[0]))
            });
            m | bits(&ins[2]) | held.unwrap_or(0)
        })
}

/// Does an instruction take a frame off the stack pointer (`sub esp,N`), with
/// nothing stored there or loaded from there?
fn reserves_frame(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], regs: &Regs) -> bool {
    ops.iter().any(|(opc, out, _)| {
        matches!(opc, OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_ADD) && out.as_ref().is_some_and(|o| same(o, &regs.sp))
    }) && !ops.iter().any(|(opc, ..)| matches!(opc, OpCode::CPUI_STORE | OpCode::CPUI_LOAD))
}

/// Does `vn` reach a reader that is not a `RETURN`, through `COPY`,
/// `MULTIEQUAL` and `INDIRECT`? A web past [`USE_WEB_MAX`] Varnodes counts as
/// unused. With `scratch` the slot a prologue `push ecx` reserves does not
/// count: a call reads the input only as its target or a register parameter
/// (copy propagation folds the slot into a later call's stack arguments), a
/// value merged into a stack local (`mov byte [ebp-1],al` over the slot) is
/// followed through the local, and a stack local is not followed past a call
/// that may write it through its address. Nor do the bytes above a partial
/// write (`mov al,[esi]` then `push eax`). The value is followed through a
/// `PIECE` or a `CAST`, and once an op
/// has dropped the low byte (an `INT_AND` whose mask clears it, a right shift
/// by 8 or more, a `SUBPIECE` above it) through any op that computes a value:
/// what is left of the input then only fills the bytes a narrow return leaves
/// undefined (a `bool` in AL over the caller's EAX), unless it reaches memory,
/// a call or a branch.
fn reaches_use(data: &Funcdata, vn: VarnodeId, scratch: bool) -> Reach {
    let in_frame = |v: Option<VarnodeId>| {
        v.and_then(|v| data.vbank().get(v))
            .and_then(|v| v.get_addr().get_space().map(|s| s.get_type() == spacetype::IPTR_SPACEBASE))
            .unwrap_or(false)
    };
    // Does the call `op` take `id` as its target or as a register parameter?
    let register_argument = |op: OpId, id: VarnodeId| {
        let Some(o) = data.obank().get(op) else { return true };
        let fc = data.get_call_specs_index(op).map(|i| data.get_call_specs(i));
        let register = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
        (0..o.num_input()).filter(|&k| o.get_in(k) == Some(id)).any(|k| {
            k == 0
                || fc.is_some_and(|fc| match fc.final_input_storage().get(k as usize - 1) {
                    Some((a, _)) => register(a),
                    None => fc.proto().get_param(k as int4 - 1).is_some_and(|p| register(&p.get_address())),
                })
        })
    };
    // Is `o`'s output only ever the high half of a `PIECE`?
    let merged_above = |o: &crate::op::PcodeOp| {
        let Some(out) = o.get_out() else { return false };
        data.vbank().get(out).is_some_and(|v| {
            let mut readers = v.descend_iter().peekable();
            readers.peek().is_some()
                && readers.all(|r| {
                    data.obank().get(r).is_some_and(|r| r.code() == OpCode::CPUI_PIECE && r.get_in(0) == Some(out))
                })
        })
    };
    let constant = |o: &crate::op::PcodeOp| {
        (1..o.num_input())
            .filter_map(|k| o.get_in(k).and_then(|v| data.vbank().get(v)))
            .find(|v| v.is_constant())
            .map(|v| v.get_offset())
    };
    let mut stack_argument = false;
    let mut in_front = false;
    // (Varnode, whether the low byte of the input is gone from it)
    let mut work = vec![(vn, false)];
    let mut seen = std::collections::HashSet::new();
    while let Some((id, dropped)) = work.pop() {
        if !seen.insert((id, dropped)) || seen.len() > USE_WEB_MAX {
            continue;
        }
        let Some(cur) = data.vbank().get(id) else { continue };
        for op in cur.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            let out = o.get_out();
            let drops = scratch
                && match o.code() {
                    OpCode::CPUI_INT_AND => constant(o).is_some_and(|c| c & 0xff == 0),
                    OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_SRIGHT | OpCode::CPUI_SUBPIECE => {
                        constant(o).is_some_and(|c| c >= if o.code() == OpCode::CPUI_SUBPIECE { 1 } else { 8 })
                    }
                    _ => false,
                };
            match o.code() {
                OpCode::CPUI_RETURN => {}
                OpCode::CPUI_SUBPIECE if scratch && (drops || dropped) && merged_above(o) => {}
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if scratch && !register_argument(op, id) => {
                    stack_argument = true;
                    in_front |= (1..o.num_input()).any(|k| o.get_in(k) == Some(id) && k + 1 < o.num_input());
                }
                OpCode::CPUI_INDIRECT if scratch && in_frame(out) => {}
                OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
                    work.extend(out.map(|v| (v, dropped)))
                }
                OpCode::CPUI_PIECE | OpCode::CPUI_CAST if scratch => work.extend(out.map(|v| (v, dropped))),
                _ if drops => work.extend(out.map(|v| (v, true))),
                OpCode::CPUI_LOAD
                | OpCode::CPUI_STORE
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND => return Reach::Used,
                // A value kept in a stack local is used only where the local is.
                _ if scratch && in_frame(out) => work.extend(out.map(|v| (v, dropped))),
                _ if dropped && out.is_some() => work.extend(out.map(|v| (v, true))),
                _ => return Reach::Used,
            }
        }
    }
    if stack_argument {
        Reach::StackArgument(in_front)
    } else {
        Reach::Unused
    }
}

/// What [`reaches_use`] finds of an input register's entry value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Unused,
    Used,
    /// (`scratch`) Read only as a call's stack argument: a register pushed for
    /// the call, or the slot a prologue `push ecx` reserves folded into the
    /// arguments, which the finished body cannot tell apart. Set when some call
    /// takes it in front of another stack argument, which that slot, the
    /// highest, never is.
    StackArgument(bool),
}

/// The most Varnodes [`reaches_use`] follows from one input.
const USE_WEB_MAX: usize = 256;

/// Is the register `addr`/`size` a parameter of the model the callee's reads
/// selected for `fc`, while the call still carries that model?
pub fn reads_register(fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let Some(model) = fc.callee_reg_model() else { return false };
    fc.proto().has_matching_model(model)
        && addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR)
        && model.possible_input_param(addr, size)
}

/// Does the call-site trial alias scan of `data` pass over the register
/// operands its direct callees read? Only where the stack pointer's solution
/// rests on a guessed pop, which leaves offsets on the two sides of the guess
/// incomparable.
pub fn skips_read_operands(data: &Funcdata) -> bool {
    data.call_specs().iter().any(|fc| fc.callee_reg_model().is_some())
        && !crate::p4_calls::kuna_calleepurge::every_pop_settled(data)
}

/// Is `vn`, read by the call `op` while its trials are scored, the operand of
/// a register trial the direct callee reads?
pub fn is_read_operand(data: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    let Some(o) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALL) else {
        return false;
    };
    let Some(idx) = data.get_call_specs_index(op) else { return false };
    let fc = data.get_call_specs(idx);
    if fc.callee_reg_model().is_none() || !fc.is_input_active() {
        return false;
    }
    let active = fc.active_input();
    (0..o.num_input()).filter(|&slot| o.get_in(slot) == Some(vn)).any(|slot| {
        (0..active.get_num_trials())
            .map(|i| active.get_trial(i))
            .any(|t| t.get_slot() == slot && reads_register(fc, t.get_address(), t.get_size()))
    })
}

fn is_import(arch: &Architecture, entry: &Address) -> bool {
    let Some(scope) = arch.symboltab.get_global_scope() else { return false };
    let size = entry.get_space().map_or(1, |s| s.get_addr_size() as i32);
    let (_, flags) = arch.symboltab.query_properties(scope, entry, size, entry);
    flags & crate::varnode::varnode_flags::externref != 0
}

/// How many of EAX, ECX and EDX the callee at `entry` reads before writing
/// them: the arguments it takes in registers.
pub fn argument_registers(arch: &Architecture, entry: &Address) -> u8 {
    callee_register_inputs(arch, entry).map_or(0, |inputs| (inputs & ARGUMENTS).count_ones() as u8)
}

/// The tracked registers the callee at `entry` reads before writing, as bits
/// in [`REGISTERS`] order.
pub fn callee_register_inputs(arch: &Architecture, entry: &Address) -> Option<u8> {
    if entry.is_invalid() || !custom_target(arch) {
        return None;
    }
    if is_import(arch, entry) {
        return None;
    }
    let off = entry.get_offset();
    if let Some(hit) = arch.kuna_callee_reginputs.borrow().get(&off) {
        return *hit;
    }
    let found = walk(arch, entry, false);
    arch.kuna_callee_reginputs.borrow_mut().insert(off, found);
    found
}

/// The tracked registers and the stack pointer, as storage.
pub(crate) struct Regs {
    pub tracked: Vec<VarnodeData>,
    pub sp: VarnodeData,
}

fn same_space(a: &VarnodeData, b: &VarnodeData) -> bool {
    match (&a.space, &b.space) {
        (Some(x), Some(y)) => x.get_index() == y.get_index(),
        _ => false,
    }
}

/// The bytes of register `r` that `v` touches, bit `i` for byte `i` of `r`.
fn byte_mask(v: &VarnodeData, r: &VarnodeData) -> u8 {
    if !same_space(v, r) {
        return 0;
    }
    let lo = v.offset.max(r.offset);
    let hi = (v.offset + v.size as u64).min(r.offset + r.size as u64);
    (lo..hi).fold(0u8, |m, b| m | (1 << (b - r.offset)))
}

fn same(a: &VarnodeData, b: &VarnodeData) -> bool {
    same_space(a, b) && a.offset == b.offset && a.size == b.size
}

/// Is `v` the constant that fixes the result of `opc` whatever the other input
/// holds (all ones for `INT_OR`, zero for `INT_AND`)?
fn absorbs(opc: OpCode, v: &VarnodeData) -> bool {
    if !v.space.as_ref().is_some_and(|sp| sp.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT) {
        return false;
    }
    let ones = if v.size >= 8 { u64::MAX } else { (1u64 << (8 * v.size)) - 1 };
    match opc {
        OpCode::CPUI_INT_OR => v.offset & ones == ones,
        _ => v.offset & ones == 0,
    }
}

/// What one instruction's p-code does to the line.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Step {
    pub read: u8,
    /// Per tracked register, the bytes written so far (bit `i` = byte `i`).
    pub written: [u8; 6],
    /// The next instruction of the line: `Some(target)` for a direct jump,
    /// `None` when the line ends here; falls through when [`Self::ends`] is false.
    pub jump: Option<uintb>,
    /// The target of a direct call, which ends the line.
    pub call: Option<uintb>,
    pub ends: bool,
}

/// Summarize one instruction's p-code against the registers already `written`.
pub(crate) fn step(
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
    regs: &Regs,
    written: [u8; 6],
) -> Step {
    let mut s = Step { written, ..Step::default() };
    let is_unique = |v: &VarnodeData| {
        v.space.as_ref().is_some_and(|sp| sp.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
    };
    let read_bits = |v: &VarnodeData, done: &[u8; 6]| {
        regs.tracked.iter().enumerate().fold(0u8, |acc, (k, r)| {
            if byte_mask(v, r) != 0 && done[k] == 0 { acc | (1 << k) } else { acc }
        })
    };
    // A register copied into a temporary that is then only pushed is saved, not used.
    let mut held: Vec<(VarnodeData, u8)> = Vec::new();
    for (opc, out, ins) in ops {
        if *opc == OpCode::CPUI_COPY && ins.len() == 1 && out.as_ref().is_some_and(|o| same(o, &ins[0])) {
            continue;
        }
        match opc {
            OpCode::CPUI_COPY if ins.len() == 1 && out.as_ref().is_some_and(is_unique) => {
                let bits = read_bits(&ins[0], &s.written);
                if bits != 0 {
                    held.push((out.clone().unwrap(), bits));
                }
            }
            OpCode::CPUI_STORE if ins.len() == 3 && same(&ins[1], &regs.sp) => {
                s.read |= read_bits(&ins[1], &s.written);
                if let Some(pos) = held.iter().position(|(t, _)| same(t, &ins[2])) {
                    held.remove(pos);
                }
            }
            OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB if ins.len() == 2 && same(&ins[0], &ins[1]) => {}
            OpCode::CPUI_INT_OR | OpCode::CPUI_INT_AND if ins.len() == 2 && ins.iter().any(|v| absorbs(*opc, v)) => {}
            _ => {
                for v in ins {
                    s.read |= read_bits(v, &s.written);
                    if let Some(pos) = held.iter().position(|(t, _)| same(t, v)) {
                        s.read |= held.remove(pos).1;
                    }
                }
            }
        }
        if let Some(o) = out {
            for (k, r) in regs.tracked.iter().enumerate() {
                s.written[k] |= byte_mask(o, r);
            }
        }
        match opc {
            OpCode::CPUI_BRANCH
                if ins.first().is_some_and(|d| {
                    !d.space.as_ref().is_some_and(|sp| sp.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT)
                }) =>
            {
                s.jump = Some(ins[0].offset);
                s.ends = true;
            }
            OpCode::CPUI_CALL => {
                s.call = ins.first().map(|d| d.offset);
                s.ends = true;
            }
            OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_RETURN => {
                s.ends = true;
            }
            _ => {}
        }
    }
    s
}

fn registers(arch: &Architecture) -> Option<Regs> {
    let translate = arch.translate();
    let tracked = REGISTERS
        .iter()
        .map(|r| translate.get_register_data(r).ok())
        .collect::<Option<Vec<_>>>()?;
    let base = arch.manage().get_stack_space()?.get_spacebase(0).ok()?;
    let sp = VarnodeData { space: base.space.clone(), offset: base.offset, size: base.size as u32 };
    Some(Regs { tracked, sp })
}

/// The registers the straight line from `entry` reads before writing. Its
/// instructions come from the walks' cache, which a host front-end's bytes
/// keep valid ([`crate::p4_calls::kuna_calleepurge::decode`]).
fn walk(arch: &Architecture, entry: &Address, past_helper: bool) -> Option<u8> {
    let space = entry.get_space()?.clone();
    let regs = registers(arch)?;
    let mut at = entry.get_offset();
    let mut written = [0u8; 6];
    let mut read = 0u8;
    let mut crossed = false;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..BUDGET {
        if !seen.insert(at) {
            break;
        }
        let insn = crate::p4_calls::kuna_calleepurge::decode(arch, &space, at)?;
        let (ops, len) = (&insn.0, insn.1);
        let s = step(ops, &regs, written);
        read |= s.read;
        written = s.written;
        let helper = |target: &uintb| {
            crate::p4_calls::kuna_calleepurge::moves_stack(arch, &Address::new(space.clone(), *target))
        };
        match (s.ends, s.jump) {
            (true, Some(target)) => at = target,
            (true, None) if past_helper && s.call.as_ref().is_some_and(helper) => {
                crossed = true;
                written[0] = 0xf;
                at = at.wrapping_add(len.max(1));
            }
            (true, None) => {
                if let Some(target) = s.call.filter(|_| crossed) {
                    let taken = callee_register_inputs(arch, &Address::new(space.clone(), target)).unwrap_or(0);
                    read |= (1..=2).filter(|&k| written[k] == 0).fold(0, |m, k| m | (taken & (1 << k)));
                }
                break;
            }
            (false, _) => at = at.wrapping_add(len.max(1)),
        }
    }
    Some(read)
}

#[cfg(test)]
mod tests;
