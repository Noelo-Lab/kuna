//! (kuna) A function whose result a caller reads returns it (P4).
//!
//! `call g; ret` is what both `void f(void) { g(); }` and `T f(void) { return
//! g(); }` compile to, and the function alone cannot tell them apart: upstream's
//! `ancestorOpUse` refuses a value that comes straight from a call ("a call is
//! never a good indication of a single parameter"), so every such wrapper was
//! recovered `void`. Its callers settle it. A caller that reads the return
//! register after the call was compiled against a declaration that returns a
//! value, and it printed that read -- `v6 = sub_18a0f(4,v22)` beside `void
//! sub_18a0f(unsigned int a0,char *a1)`, which is not C, and for a float
//! `v1 = (float)qnan()`.
//!
//! In `decompile-all`'s callee-first order the callee is recovered first, so
//! [`record`] files it as `void` and files every later call that reads its
//! return storage. [`due`] then names the functions to decompile again, with
//! the storage their callers read, and `ActionReturnRecovery` accepts the return
//! trial there ([`score_forced`]) when, at every live RETURN, the value is
//! realistic and used only on its way there, a call's result included. It
//! returns no wider than its callers read and than every path sets: a wrapper
//! of two `int` calls returns `eax`, not the `rax` its calls leave half unset.
//! A redone wrapper reads its own callee's result in turn, so the driver repeats
//! until no new function is due, then decompiles again each reader of a
//! function redone after it.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};

use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;

pub mod extension;

/// What a function's last decompile recovered it returns, when it has no
/// declared prototype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    /// Nothing.
    Void,
    /// A float.
    Float,
    /// A value of another type.
    Other,
}

/// How a reader holds a call's result: as a pointer or a float, and whether it
/// adds to it or indexes it in place (`f(a0) + 0x24`, which C scales once `f`
/// returns a pointer; a result first assigned to an integer variable is added
/// to as an integer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// A pointer.
    pub pointer: bool,
    /// A float.
    pub float: bool,
    /// Added to, subtracted from or indexed.
    pub arithmetic: bool,
    /// Used where its sign or width decides the value ([`signed_use`]).
    pub signed: bool,
}

/// How `data` holds the call result `outvn`.
fn held(data: &Funcdata, outvn: crate::context::VarnodeId) -> Option<Held> {
    use kuna_num::opcodes::OpCode;
    let out = data.vbank().get(outvn)?;
    let meta = out.get_type().get_metatype();
    let arithmetic = out.is_implied()
        && out.descend_iter().any(|r| {
            data.obank().get(r).is_some_and(|o| {
                matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB)
            })
        });
    Some(Held {
        pointer: meta == crate::dtype::type_metatype::TYPE_PTR,
        float: meta == crate::dtype::type_metatype::TYPE_FLOAT,
        arithmetic,
        signed: signed_use(data, outvn, false, true).is_some(),
    })
}

/// Does `data` use the call result `outvn` where its sign or width decides the
/// value: an extension, an ordering, a right shift, a division or remainder, a
/// conversion to a float, or an equality with a variable or with a constant
/// whose sign bit is set, after copies, joins and pieces? After arithmetic,
/// which C would carry past the narrow value, any equality or zero-extension
/// does. So does an equality with any other constant, zero included, unless the callee's result
/// is `clean`, the zero- or sign-extension of the narrow value: C compares the whole result. With
/// `inline`, only within the expression the result is printed in: a value
/// assigned to a variable is converted by the assignment. The answer says
/// whether the use is a zero-extension, which wants the word unsigned.
fn signed_use(data: &Funcdata, outvn: crate::context::VarnodeId, inline: bool, clean: bool) -> Option<bool> {
    use kuna_num::opcodes::OpCode::*;
    let mut work = vec![(outvn, false)];
    let mut seen = BTreeSet::new();
    while let Some((v, carried)) = work.pop() {
        if !seen.insert((v, carried)) {
            continue;
        }
        if seen.len() > 64 {
            // Too long to follow: an expression can still need the narrow value.
            if inline {
                return Some(false);
            }
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        if inline && v != outvn && !node.is_implied() {
            continue;
        }
        let sign = 1u64 << (node.get_size().clamp(1, 8) * 8 - 1);
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r).filter(|o| !o.is_dead()) else { continue };
            match o.code() {
                CPUI_INT_SEXT | CPUI_INT_LESS | CPUI_INT_LESSEQUAL | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL
                | CPUI_INT_RIGHT | CPUI_INT_SRIGHT | CPUI_INT_DIV | CPUI_INT_SDIV | CPUI_INT_REM | CPUI_INT_SREM
                | CPUI_FLOAT_INT2FLOAT => return Some(false),
                CPUI_INT_ZEXT if carried => return Some(true),
                CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL => {
                    let widened = (0..2)
                        .filter_map(|k| o.get_in(k))
                        .filter(|&k| k != v)
                        .filter_map(|k| data.vbank().get(k))
                        .any(|k| carried || !clean || !k.is_constant() || k.get_offset() & sign != 0);
                    if widened {
                        return Some(false);
                    }
                }
                CPUI_COPY | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_CAST | CPUI_SUBPIECE | CPUI_PIECE => {
                    work.extend(o.get_out().map(|n| (n, carried)))
                }
                CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR
                | CPUI_INT_NEGATE | CPUI_INT_2COMP | CPUI_INT_LEFT => work.extend(o.get_out().map(|n| (n, true))),
                _ => {}
            }
        }
    }
    None
}

/// The run's record.
#[derive(Debug, Default, Clone)]
pub struct Ledger {
    /// Per called function, the return storage each call to it reads.
    pub read: BTreeMap<(int4, uintb), Vec<(Address, int4)>>,
    /// Per called function, the functions that read it.
    pub readers: BTreeMap<(int4, uintb), BTreeSet<(int4, uintb)>>,
    /// Per function decompiled again, the storage its callers read.
    pub forced: BTreeMap<(int4, uintb), (Address, int4)>,
    /// What each function without a declared prototype was last recovered to
    /// return.
    pub returns: BTreeMap<(int4, uintb), Returns>,
    /// Per function recovered returning a value, the storage it returns it in.
    pub storage: BTreeMap<(int4, uintb), (Address, int4)>,
    /// What each such function returns above the part its callers test.
    pub extension: extension::Ledger,
    /// Per reader and callee, how the reader's last decompile holds the call's
    /// result ([`Held`]).
    pub held: BTreeMap<((int4, uintb), (int4, uintb)), Held>,
    /// Per function, its live p-code ops in its last decompile.
    pub ops: BTreeMap<(int4, uintb), usize>,
    /// Per function, the fewest arguments it passes each callee, in an image
    /// that binds a PLT stub to a definition of its own ([`forget_stubs`]).
    pub passed: BTreeMap<(int4, uintb), Passed>,
    /// The fewest arguments a call in [`Self::passed`] passes each function
    /// ([`forget_stubs`]).
    pub fewest_passed: BTreeMap<(int4, uintb), int4>,
    /// Per function returning a float, the readers that keep its result as
    /// another type.
    pub float_refused: BTreeMap<(int4, uintb), BTreeSet<(int4, uintb)>>,
    /// The functions whose float return is withdrawn: redone without the
    /// float-register vote on the return, and without a forced return.
    pub withdrawn: BTreeSet<(int4, uintb)>,
    /// Per function returning a float, the callees whose float return it hands
    /// on as its own ([`float_sources`]).
    pub float_sources: BTreeMap<(int4, uintb), BTreeSet<(int4, uintb)>>,
    /// (kuna `floatbits`) The functions whose float return the bits of a
    /// float-register input made one.
    pub float_bits: BTreeSet<(int4, uintb)>,
    /// The functions returning a float a float op of their own computes
    /// ([`returns_its_own_float`]): withdrawn, they still return one.
    pub own_float: BTreeSet<(int4, uintb)>,
    /// The functions in `float_bits` when their float return was withdrawn.
    pub bits_withdrawn: BTreeSet<(int4, uintb)>,
    /// Per function in `float_bits`, every function that called it while it
    /// was: a withdrawal takes its float parameters back as well, so each must
    /// be decompiled again, whether or not it reads the result.
    pub bits_callers: BTreeMap<(int4, uintb), BTreeSet<(int4, uintb)>>,
    /// The functions a forced return left returning a register a call only
    /// clobbers: withdrawn like a refused float return.
    pub unset: BTreeSet<(int4, uintb)>,
    /// Per function without a declared prototype, whether each parameter its
    /// last decompile recovered is a float (`Some(true)`) or an integer or
    /// pointer (`Some(false)`): the type a listing prints for it.
    pub params: BTreeMap<(int4, uintb), Vec<Option<bool>>>,
    /// The functions [`due`] forced to the storage their callers read over a
    /// return recovered in other storage, not yet decompiled again: a float
    /// return they refuse is withdrawn only if the forced decompile keeps it.
    pub displacing: BTreeSet<(int4, uintb)>,
    /// Per called function, the storage of its result each call computes with
    /// ([`used_storage`]), or computes with once a function returning it hands
    /// it back.
    pub used: BTreeMap<(int4, uintb), Vec<(Address, int4)>>,
    pub used_in_machine_code: BTreeSet<(int4, uintb)>,
    pub forced_before_use: BTreeSet<(int4, uintb)>,
    /// Per function, the callees whose result it returns as it is ([`hands_on`]).
    pub handed: BTreeMap<(int4, uintb), BTreeSet<(int4, uintb)>>,
    /// Per function whose last decompile returned a zero-extended word trimmed
    /// out of a wider register, the word's storage, and whether the unsigned
    /// vote could change its type: its sign bit may be set and it is typed a
    /// signed or unknown integer.
    pub words: BTreeMap<(int4, uintb), (Address, int4, bool)>,
    /// Per function decompiled again keeping that register whole, the storage
    /// its callers compute with.
    pub wide: BTreeMap<(int4, uintb), (Address, int4)>,
    /// The functions in `words` a caller computed with wider than the word
    /// since [`due`] last ran.
    pub wide_due: BTreeSet<(int4, uintb)>,
    /// The called functions [`due`] has to look at again: those whose claims,
    /// recovered return, return storage, forced storage or withdrawal changed
    /// since it last looked, those it last forced or withdrew, and those it
    /// forced before any use that have one since.
    pub unsettled: BTreeSet<(int4, uintb)>,
}

fn key(entry: &Address) -> Option<(int4, uintb)> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

/// File what the function entered at `entry` returns, and the return storage
/// each of its calls reads. Callers are not always recorded after their callees
/// (a call the call graph missed, a cycle), so every read is filed and [`due`]
/// asks which callee is `void`.
pub fn record(arch: &mut Architecture, entry: &Address, data: &Funcdata) {
    let Some(own) = key(entry) else { return };
    let proto = data.get_func_proto();
    let declared = arch.symboltab.function_proto_pieces_across_scopes(entry).is_some();
    let returns = match proto.get_output_type().map(|t| t.get_metatype()) {
        _ if declared || !proto.has_store() || proto.is_output_locked() => None,
        None | Some(crate::dtype::type_metatype::TYPE_VOID) => proto.has_model().then_some(Returns::Void),
        Some(crate::dtype::type_metatype::TYPE_FLOAT) => Some(Returns::Float),
        Some(_) => Some(Returns::Other),
    };
    match returns {
        Some(r) => {
            arch.kuna_voidret.returns.insert(own, r);
        }
        None => {
            arch.kuna_voidret.returns.remove(&own);
        }
    }
    let stored = matches!(returns, Some(Returns::Float | Returns::Other))
        .then(|| proto.get_output())
        .filter(|out| !out.get_address().is_invalid() && out.get_size() > 0)
        .map(|out| (out.get_address(), out.get_size()));
    let word = stored.as_ref().and_then(|(addr, size)| {
        let &(ref noted, width, sign) = data.kuna_zext_word()?;
        let signed = proto.get_output_type().is_some_and(|t| {
            matches!(t.get_metatype(), crate::dtype::type_metatype::TYPE_INT | crate::dtype::type_metatype::TYPE_UNKNOWN)
        });
        (noted == addr && width == *size).then(|| (addr.clone(), *size, sign && signed))
    });
    extension::record(arch, own, data, stored.as_ref());
    match stored {
        Some(s) => {
            arch.kuna_voidret.storage.insert(own, s);
        }
        None => {
            arch.kuna_voidret.storage.remove(&own);
        }
    }
    arch.kuna_voidret.unsettled.insert(own);
    file_word(arch, own, word);
    if declared || !proto.has_store() || proto.is_input_locked() {
        arch.kuna_voidret.params.remove(&own);
    } else {
        let params = (0..proto.num_params())
            .map(|i| {
                use crate::dtype::type_metatype::*;
                proto.get_param(i).and_then(|p| p.get_type()).and_then(|t| match t.get_metatype() {
                    TYPE_FLOAT => Some(true),
                    TYPE_INT | TYPE_UINT | TYPE_BOOL | TYPE_UNKNOWN | TYPE_PTR | TYPE_ENUM_INT | TYPE_ENUM_UINT => Some(false),
                    _ => None,
                })
            })
            .collect();
        arch.kuna_voidret.params.insert(own, params);
    }
    for refused in arch.kuna_voidret.float_refused.values_mut() {
        refused.remove(&own);
    }
    arch.kuna_voidret.displacing.remove(&own);
    arch.kuna_voidret.ops.insert(own, data.obank().iter_alive().count());
    if !arch.plt_local.is_empty() {
        arch.kuna_voidret.passed.insert(own, passed_arguments(data));
    }
    if returns == Some(Returns::Float) && converts_its_return(data) {
        arch.kuna_voidret.float_refused.entry(own).or_default().insert(own);
    }
    let float = returns == Some(Returns::Float);
    for (set, member) in [
        (&mut arch.kuna_voidret.float_bits, float && data.kuna_float_bits_return()),
        (&mut arch.kuna_voidret.own_float, float && returns_its_own_float(data)),
    ] {
        if member {
            set.insert(own);
        } else {
            set.remove(&own);
        }
    }
    let sources = if returns == Some(Returns::Float) { float_sources(data) } else { BTreeSet::new() };
    if sources.is_empty() {
        arch.kuna_voidret.float_sources.remove(&own);
    } else {
        arch.kuna_voidret.float_sources.insert(own, sources);
    }
    if !data.kuna_forced_return().is_empty() && returns_a_call_clobber(data) {
        arch.kuna_voidret.unset.insert(own);
    }
    let mut handed = BTreeSet::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let Some(callee) = key(fc.get_entry_address()) else { continue };
        if callee == own || fc.proto().is_output_locked() {
            continue;
        }
        if arch.kuna_voidret.float_bits.contains(&callee) {
            arch.kuna_voidret.bits_callers.entry(callee).or_default().insert(own);
        }
        let Some(outvn) = data.obank().get(fc.get_op()).filter(|o| !o.is_dead()).and_then(|o| o.get_out()) else {
            continue;
        };
        let before = data.kuna_narrowret_read(fc.get_op()).cloned();
        let outvn = crate::kuna_narrowret::widened_read(data, outvn);
        let result = holder(data, outvn);
        let handed_on = hands_on(data, result);
        if handed_on {
            handed.insert(callee);
        }
        if arch.kuna_voidret.returns.get(&callee) == Some(&Returns::Float)
            && !data.kuna_known_float_read(fc.get_op())
            && !wider_than_return(arch, callee, data, outvn)
            && !(arch.kuna_voidret.float_bits.contains(&callee) && elsewhere_than_return(arch, callee, data, result))
            && !held_as_float(data, outvn, result)
            && !arch
                .kuna_voidret
                .storage
                .get(&callee)
                .is_some_and(|(addr, size)| crate::kuna_armfloatreturn::convention_float_storage(data, addr, *size))
        {
            arch.kuna_voidret.float_refused.entry(callee).or_default().insert(own);
        }
        if let Some(h) = held(data, result) {
            arch.kuna_voidret.held.insert((own, callee), h);
        }
        arch.kuna_voidret.readers.entry(callee).or_default().insert(own);
        let (used, read) = match before {
            Some(b) => (b.used, b.read),
            None => (used_storage(data, result), data.vbank().get(result).and_then(read_storage)),
        };
        let passed_on = used.is_none() && !handed_on;
        if let Some(used) = used {
            file_use(arch, callee, used);
        }
        // What is only passed on is no evidence against a whole body recovered without
        // a result, unless it has a use further on (`kuna_liveresults`). That follows each
        // byte, where a use here can be one of the bytes beside the result.
        let undecided = passed_on || crate::kuna_liveresults::applies(data);
        if undecided && fc.assumed_result && !arch.kuna_liveresults.demanded(callee) {
            continue;
        }
        let Some(storage) = read else { continue };
        if let Some(stub) = fc.plt_stub().and_then(key) {
            file_claim(arch, own, stub, storage.clone());
        }
        file_claim(arch, own, callee, storage);
    }
    let pair = crate::p4_calls::kuna_pairslots::result_registers(data.get_func_proto())
        .filter(|_| data.kuna_demanded_return());
    for (callee, storage) in data.kuna_forced_claims().to_vec() {
        use crate::p4_calls::kuna_pairslots::{result_part, ResultPart};
        // The second register of a demanded pair is asked for in `kuna_liveresults`.
        let storage = match pair.as_ref().map(|pair| (pair, result_part(pair, &storage))) {
            Some((_, ResultPart::Second(_) | ResultPart::Beside)) => continue,
            Some(([first, _], ResultPart::First(size))) => (first.0.clone(), size),
            Some((_, ResultPart::Other)) | None => storage,
        };
        file_claim(arch, own, callee, storage);
    }
    file_handed(arch, own, handed);
}

/// File the callees whose result the function keyed `own` returns as it is,
/// and hand them what its callers already compute with.
fn file_handed(arch: &mut Architecture, own: (int4, uintb), handed: BTreeSet<(int4, uintb)>) {
    if handed.is_empty() {
        arch.kuna_voidret.handed.remove(&own);
        return;
    }
    let uses = arch.kuna_voidret.used.get(&own).cloned().unwrap_or_default();
    for &callee in &handed {
        for storage in &uses {
            file_use(arch, callee, storage.clone());
        }
    }
    arch.kuna_voidret.handed.insert(own, handed);
}

/// The storage of the call result `out`, for [`crate::kuna_liveresults`].
pub(crate) fn result_storage(data: &Funcdata, out: crate::context::VarnodeId) -> Option<(Address, int4)> {
    data.vbank().get(holder(data, out)).and_then(read_storage)
}

/// File that `own` uses the result of the `void` function `callee`.
pub(crate) fn file_live_result(arch: &mut Architecture, own: (int4, uintb), callee: (int4, uintb), storage: (Address, int4)) {
    arch.kuna_voidret.readers.entry(callee).or_default().insert(own);
    file_claim(arch, own, callee, storage);
}

/// The Varnode holding the call result `outvn` in the caller's storage: the
/// call's output, or, where `ActionSetCasts` converted the output and left the
/// call writing a temporary only the conversion reads, the conversion's output,
/// which took the register over.
fn holder(data: &Funcdata, outvn: crate::context::VarnodeId) -> crate::context::VarnodeId {
    let temporary = data
        .vbank()
        .get(outvn)
        .and_then(|n| n.get_addr().get_space())
        .is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL);
    if temporary {
        crate::kuna_callrettype::converted_result(data, outvn)
    } else {
        outvn
    }
}

/// Does the call write more of the register than `callee` returns: a 16-byte
/// `q0` read whole after a call that returns a double in `d0`?  The caller
/// keeps the register, not the callee's value, which says nothing about the
/// type it holds the result as.
fn wider_than_return(arch: &Architecture, callee: (int4, uintb), data: &Funcdata, outvn: crate::context::VarnodeId) -> bool {
    let Some((_, size)) = arch.kuna_voidret.storage.get(&callee) else { return false };
    data.vbank().get(outvn).is_some_and(|v| v.get_size() > *size)
}

/// (kuna `floatbits`) Does the caller hold the call's result, `result`
/// ([`holder`]), in another register than the one `callee` returns its float
/// in?  That is what the call left there, not the callee's value: betaflight's
/// `bl fabsf; vcmpe.f32 s0, s15; .. pop {r4, pc}` hands back the `r0` the call
/// left, which says nothing about the type the caller holds the bits of
/// `fabsf`'s float as.
fn elsewhere_than_return(arch: &Architecture, callee: (int4, uintb), data: &Funcdata, result: crate::context::VarnodeId) -> bool {
    let Some((addr, _)) = arch.kuna_voidret.storage.get(&callee) else { return false };
    data.vbank().get(result).and_then(read_storage).is_some_and(|(read, _)| read != *addr)
}

/// Does the caller keep the call result `outvn` as a float: typed one, and
/// never converted to anything else?  A reader that holds a float callee's
/// result as an integer (`unsigned int v3 = clampf(..)`), converts it
/// (`(unsigned int)clampf(..)`), or hands it where C converts it -- to a
/// parameter declared or recovered as an integer (`f2u(getf(p))`), stored
/// through an `unsigned int *`, or returned as an integer -- converts it by
/// value, where the binary moved its bits. Where `ActionSetCasts` converted the
/// output ([`holder`]), the reader holds the result as the conversion's output,
/// and the temporary the call writes carries only the call's own type. An
/// untyped value only cast to a float holds one, and a same-width cast to an
/// integer is the float's bits moved to an integer register (`fmov x0,d0`),
/// which the C prints as a reinterpretation, not a conversion.
fn held_as_float(data: &Funcdata, outvn: crate::context::VarnodeId, result: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    let float_ty = |t: &crate::dtype::Datatype| t.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT;
    let float = |v: crate::context::VarnodeId| data.vbank().get(v).is_some_and(|n| float_ty(&n.get_type()));
    let family = crate::kuna_protoorder::value_family(data, result);
    let reinterpreted = |o: &crate::op::PcodeOp| {
        o.code() == OpCode::CPUI_CAST
            && o.get_in(0).and_then(|i| data.vbank().get(i)).is_some_and(|i| float_ty(&i.get_type()))
            && o.get_out().and_then(|x| data.vbank().get(x)).is_some_and(|x| {
                use crate::dtype::type_metatype::*;
                matches!(x.get_type().get_metatype(), TYPE_INT | TYPE_UINT | TYPE_UNKNOWN)
                    && Some(x.get_size()) == o.get_in(0).and_then(|i| data.vbank().get(i)).map(|i| i.get_size())
            })
    };
    family.iter().filter(|&&v| result == outvn || v != outvn).all(|&v| {
        let Some(node) = data.vbank().get(v) else { return true };
        if node.get_def().and_then(|d| data.obank().get(d)).is_some_and(|o| reinterpreted(o)) {
            return true;
        }
        let untyped_into_float = node.get_type().get_metatype() == crate::dtype::type_metatype::TYPE_UNKNOWN
            && node.descend_iter().all(|r| {
                data.obank().get(r).is_some_and(|o| o.code() == OpCode::CPUI_CAST && o.get_out().is_some_and(float))
            });
        (node.is_constant() || float(v) || untyped_into_float)
            && node.descend_iter().all(|r| {
                let Some(o) = data.obank().get(r).filter(|o| !o.is_dead()) else { return true };
                match o.code() {
                    OpCode::CPUI_CAST => o.get_out().is_some_and(float) || reinterpreted(o),
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => (1..o.num_input())
                        .filter(|&s| o.get_in(s) == Some(v))
                        .all(|s| !crate::kuna_protoorder::reads_other_than_a_float(data, r, s)),
                    OpCode::CPUI_STORE if o.get_in(2) == Some(v) => {
                        let pointee = o.get_in(1).and_then(|p| data.vbank().get(p)).and_then(|p| p.get_type().get_ptr_to());
                        !pointee.is_some_and(|t| {
                            use crate::dtype::type_metatype::*;
                            matches!(t.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_BOOL | TYPE_PTR | TYPE_ENUM_INT | TYPE_ENUM_UINT)
                        })
                    }
                    OpCode::CPUI_RETURN => {
                        let proto = data.get_func_proto();
                        proto.get_output_type().is_some_and(|t| float_ty(t))
                    }
                    _ => true,
                }
            })
    })
}

/// Does a live RETURN of `data` hand back, on some path, what a call left in a
/// register without returning it there: an INDIRECT creation the call's output
/// never replaced?  The function then returns a variable nothing assigns --
/// `f2u(..); return v1;` where the call's argument, joined from two registers,
/// kept its output from being recovered.
fn returns_a_call_clobber(data: &Funcdata) -> bool {
    use crate::p4_calls::kuna_valueparts::{origins, Part};
    use kuna_num::opcodes::OpCode;
    let mut work: Vec<Part> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead() && o.get_halt_type() == 0))
        .flat_map(|o| (1..o.num_input()).filter_map(|s| o.get_in(s)).collect::<Vec<_>>())
        .filter_map(|vn| Some(Part { vn, at: 0, size: data.vbank().get(vn)?.get_size() }))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(part) = work.pop() {
        if !seen.insert(part) || seen.len() > 256 {
            continue;
        }
        let Some(def) = data.vbank().get(part.vn).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else { continue };
        if def.code() == OpCode::CPUI_INDIRECT && def.is_indirect_creation() {
            return true;
        }
        work.extend(origins(data, def, part).unwrap_or_default());
    }
    false
}

/// Does a live RETURN of `data` hand back a value converted from another type:
/// `return (float)a0[3];` of an `int *`, the float the return register made the
/// function return arguing with the type its body reads the value as?  A cast
/// of the result of a callee recovered returning a float converts nothing, and
/// neither does a cast of a float's own bits ([`float_bits`]) or of an untyped
/// call result left in a floating register ([`float_register_call_result`]).
fn converts_its_return(data: &Funcdata) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut work: Vec<crate::context::VarnodeId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead() && o.get_halt_type() == 0).and_then(|o| o.get_in(1)))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > 64 {
            continue;
        }
        let Some(def) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else { continue };
        match def.code() {
            OpCode::CPUI_CAST => {
                let from = def.get_in(0).and_then(|i| data.vbank().get(i));
                if from.is_some_and(|i| {
                    i.get_type().get_metatype() != crate::dtype::type_metatype::TYPE_FLOAT
                        && !float_call_result(data, i)
                        && !float_register_call_result(data, i, v)
                }) && !def.get_in(0).is_some_and(|i| float_bits(data, i))
                {
                    return true;
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => work.extend(def.get_in(0)),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..def.num_input()).filter_map(|k| def.get_in(k))),
            _ => {}
        }
    }
    false
}

/// Is `vn` a bit pattern rather than an integer value: built through bit
/// operations from a float's own bits (`copysign`'s `x ^ (x ^ y) & sign`,
/// `nextafter`'s `bits + 1`, `scalbn`'s exponent field `(k + 0x3ff) << 52`
/// beside the mantissa), or from constants alone (a sign chosen between two
/// constants)?  Moved into a floating register (`fmov d0,x0`), that is a float
/// again, which the C prints as a reinterpretation of the bits, not a
/// conversion of a value.
fn float_bits(data: &Funcdata, vn: crate::context::VarnodeId) -> bool {
    let mut leaves = Leaves::default();
    bit_leaves(data, vn, &mut Vec::new(), &mut leaves);
    leaves.complete && (leaves.float || !leaves.integer)
}

/// What the bit operations behind a value start from.
struct Leaves {
    float: bool,
    integer: bool,
    complete: bool,
}

impl Default for Leaves {
    fn default() -> Self {
        Leaves { float: false, integer: false, complete: true }
    }
}

fn bit_leaves(data: &Funcdata, vn: crate::context::VarnodeId, seen: &mut Vec<crate::context::VarnodeId>, leaves: &mut Leaves) {
    use kuna_num::opcodes::OpCode;
    if seen.contains(&vn) {
        return;
    }
    if seen.len() >= 64 {
        leaves.complete = false;
        return;
    }
    seen.push(vn);
    let Some(node) = data.vbank().get(vn) else {
        leaves.complete = false;
        return;
    };
    if node.is_constant() {
        return;
    }
    if node.get_type().get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT {
        leaves.float = true;
        return;
    }
    let def = node.get_def().and_then(|d| data.obank().get(d));
    let inputs = match def.map(|o| o.code()) {
        Some(
            OpCode::CPUI_CAST
            | OpCode::CPUI_COPY
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE
            | OpCode::CPUI_MULTIEQUAL,
        ) => def.map(|o| (0..o.num_input()).filter_map(|k| o.get_in(k)).collect::<Vec<_>>()).unwrap_or_default(),
        Some(OpCode::CPUI_INDIRECT) if def.is_some_and(|o| !o.is_indirect_creation()) => {
            def.and_then(|o| o.get_in(0)).into_iter().collect()
        }
        _ => {
            leaves.integer = true;
            return;
        }
    };
    for i in inputs {
        bit_leaves(data, i, seen, leaves);
    }
}

/// Is `node` an untyped call result in a floating register: what the callee
/// left in `d0`, which no integer use gave a type to read it as?  Where the call
/// writes a temporary only the cast reads, the cast's output `held` holds the
/// register.
fn float_register_call_result(data: &Funcdata, node: &crate::varnode::Varnode, held: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    if node.get_type().get_metatype() != crate::dtype::type_metatype::TYPE_UNKNOWN {
        return false;
    }
    let Some(d) = node.get_def() else { return false };
    if !data.obank().get(d).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)) {
        return false;
    }
    let storage = if node.get_space().get_type() == spacetype::IPTR_INTERNAL {
        match data.vbank().get(held) {
            Some(h) => h,
            None => return false,
        }
    } else {
        node
    };
    let proto = data.get_func_proto();
    let Some(out) = proto.has_model().then(|| proto.model().output_list()).flatten() else { return false };
    out.get_entry().iter().any(|e| {
        e.get_type() == crate::dtype::type_class::TYPECLASS_FLOAT
            && e.justified_contain(storage.get_addr(), storage.get_size()) >= 0
    })
}

/// Is `node` the result of a call whose callee returns a float: a locked float
/// output, or a float return the callee was last recovered with?
fn float_call_result(data: &Funcdata, node: &crate::varnode::Varnode) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(d) = node.get_def() else { return false };
    if !data.obank().get(d).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)) {
        return false;
    }
    data.get_call_specs_index(d).is_some_and(|i| returns_float(data, data.get_call_specs(i)))
}

/// Does the callee of `fc` return a float: a locked float output, or a float return it was last
/// recovered with?
pub(super) fn returns_float(data: &Funcdata, fc: &crate::p4_calls::fspec::FuncCallSpecs) -> bool {
    let proto = fc.proto();
    if proto.is_output_locked() {
        return proto.get_output_type().is_some_and(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT);
    }
    key(fc.get_entry_address()).is_some_and(|k| data.kuna_callee_returns(k) == Some(Returns::Float))
}

/// The functions returning a float that a reader keeps as another type, not yet
/// withdrawn: each is decompiled again without the float-register vote on its
/// return and without a forced return, so the listing declares what every
/// reader takes (`unsigned int`, or `void` as before a redo made it return),
/// and the readers are decompiled again against that.
///
/// A function that hands on a callee's float return keeps returning a float
/// once withdrawn, `double wrapd(..) { return getd(..); }` beside a `getd` the
/// vote made return `double`, and its reader's `dat_4060 = wrapd(..)` then
/// converts by value. So the callees whose float it hands on are withdrawn
/// with it, and theirs in turn, down the chain ([`float_sources`]).
///
/// (kuna `floatbits`) A function whose float is only what such callees return
/// for the bits of their float-register input is left as it is: withdrawn, it
/// would lose the return its readers forced, and it returns what the callees
/// return once they are withdrawn and it is decompiled again as their reader.
///
/// Where `armfloatreturn` applies, a function over
/// [`crate::kuna_callrettype::AUDIT_MAX_OPS`] live ops keeps its float: NEON
/// code that leaves a vector in `d0` was each decompiled twice for it.
pub fn withdrawals(arch: &mut Architecture) -> BTreeSet<(int4, uintb)> {
    let vfp = crate::kuna_armfloatreturn::applies(arch);
    let ledger = &mut arch.kuna_voidret;
    let bounded = |k: &(int4, uintb)| vfp && ledger.ops.get(k).is_some_and(|&n| n > crate::kuna_callrettype::AUDIT_MAX_OPS);
    let float = |k: &(int4, uintb)| ledger.returns.get(k) == Some(&Returns::Float);
    let refused: Vec<(int4, uintb)> = ledger
        .float_refused
        .iter()
        .filter(|(k, readers)| !readers.is_empty() && float(k) && !ledger.displacing.contains(k) && !bounded(k))
        .map(|(k, _)| *k)
        .collect();
    let bits = |s: &(int4, uintb)| ledger.float_bits.contains(s) || ledger.bits_withdrawn.contains(s);
    let hands_on_bits =
        |k: &(int4, uintb)| !ledger.own_float.contains(k) && ledger.float_sources.get(k).is_some_and(|s| !s.is_empty() && s.iter().all(bits));
    let mut out: BTreeSet<(int4, uintb)> = refused
        .iter()
        .filter(|k| !hands_on_bits(k))
        .chain(ledger.unset.iter())
        .copied()
        .filter(|k| !ledger.withdrawn.contains(k))
        .collect();
    let mut work = refused;
    let mut seen = BTreeSet::new();
    while let Some(k) = work.pop() {
        if !seen.insert(k) {
            continue;
        }
        let kept = |s: &(int4, uintb)| ledger.float_bits.contains(s) && ledger.own_float.contains(&k);
        for s in ledger.float_sources.get(&k).into_iter().flatten().filter(|s| float(s) && !kept(s) && !bounded(s)) {
            if !ledger.withdrawn.contains(s) {
                out.insert(*s);
            }
            work.push(*s);
        }
    }
    let bits_now: Vec<(int4, uintb)> = out.iter().filter(|k| ledger.float_bits.contains(k)).copied().collect();
    ledger.bits_withdrawn.extend(bits_now);
    ledger.withdrawn.extend(out.iter().copied());
    ledger.unsettled.extend(out.iter().copied());
    out
}

/// Does a live RETURN of `data` hand back, through copies and joins, a float
/// one of its own float ops computes?  Withdrawn, the function still returns a
/// float, so withdrawing a callee whose float it also hands on changes nothing
/// it prints.
fn returns_its_own_float(data: &Funcdata) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut work: Vec<crate::context::VarnodeId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead() && o.get_halt_type() == 0))
        .flat_map(|o| (1..o.num_input()).filter_map(|s| o.get_in(s)).collect::<Vec<_>>())
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > 256 {
            continue;
        }
        let Some(def) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else { continue };
        match def.code() {
            OpCode::CPUI_COPY => work.extend(def.get_in(0)),
            OpCode::CPUI_INDIRECT if !def.is_indirect_creation() => work.extend(def.get_in(0)),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..def.num_input()).filter_map(|k| def.get_in(k))),
            code if crate::kuna_floatreg::makes_a_float(code) => return true,
            _ => {}
        }
    }
    false
}

/// The callees, last recovered returning a float, whose result reaches a live
/// RETURN of `data` through copies and joins: the float the function returns
/// is theirs.
fn float_sources(data: &Funcdata) -> BTreeSet<(int4, uintb)> {
    use kuna_num::opcodes::OpCode;
    let mut work: Vec<crate::context::VarnodeId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|r| data.obank().get(r).filter(|o| !o.is_dead() && o.get_halt_type() == 0))
        .flat_map(|o| (1..o.num_input()).filter_map(|s| o.get_in(s)).collect::<Vec<_>>())
        .collect();
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > 256 {
            continue;
        }
        let Some((d, def)) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| Some((d, data.obank().get(d)?)))
        else {
            continue;
        };
        let fc = match def.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => data.get_call_specs_index(d).map(|i| data.get_call_specs(i)),
            OpCode::CPUI_INDIRECT if def.is_indirect_creation() => call_of(data, def),
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT | OpCode::CPUI_CAST | OpCode::CPUI_SUBPIECE => {
                work.extend(def.get_in(0));
                continue;
            }
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_PIECE => {
                work.extend((0..def.num_input()).filter_map(|k| def.get_in(k)));
                continue;
            }
            _ => continue,
        };
        let Some(fc) = fc.filter(|fc| !fc.proto().is_output_locked()) else { continue };
        let Some(k) = key(fc.get_entry_address()) else { continue };
        if data.kuna_callee_returns(k) == Some(Returns::Float) {
            out.insert(k);
        }
    }
    out
}

/// File that `reader` reads `storage` of what `callee` returns.
fn file_claim(arch: &mut Architecture, reader: (int4, uintb), callee: (int4, uintb), storage: (Address, int4)) {
    let claims = arch.kuna_voidret.read.entry(callee).or_default();
    if !claims.contains(&storage) {
        claims.push(storage);
        arch.kuna_voidret.unsettled.insert(callee);
    }
    arch.kuna_voidret.readers.entry(callee).or_default().insert(reader);
}

/// File that a call to `callee` computes with `storage` of its result, and so
/// with the result of each callee whose result `callee` returns as it is,
/// making each due when that is wider than a zero-extended word it returns.
fn file_use(arch: &mut Architecture, callee: (int4, uintb), storage: (Address, int4)) {
    let ledger = &mut arch.kuna_voidret;
    let mut work = vec![callee];
    while let Some(k) = work.pop() {
        let uses = ledger.used.entry(k).or_default();
        if uses.contains(&storage) {
            continue;
        }
        if ledger.forced_before_use.contains(&k) {
            ledger.unsettled.insert(k);
        }
        uses.push(storage.clone());
        if ledger.words.get(&k).is_some_and(|w| widens(&storage, w)) {
            ledger.wide_due.insert(k);
        }
        work.extend(ledger.handed.get(&k).into_iter().flatten().copied());
    }
}

/// Does the call result `out` reach a live RETURN of `data` as it is, through
/// copies and joins only?
fn hands_on(data: &Funcdata, out: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode::*;
    let mut work = vec![out];
    let mut seen = BTreeSet::new();
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > 64 {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r).filter(|o| !o.is_dead()) else { continue };
            match o.code() {
                CPUI_RETURN if o.get_halt_type() == 0 && o.get_in(0) != Some(v) => return true,
                CPUI_COPY | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_CAST => work.extend(o.get_out()),
                _ => {}
            }
        }
    }
    false
}

/// File the zero-extended word the function keyed `own` returns, if its last
/// decompile trimmed one out of a wider register, making the function due when
/// a caller already computes with more of the register.
fn file_word(arch: &mut Architecture, own: (int4, uintb), word: Option<(Address, int4, bool)>) {
    let ledger = &mut arch.kuna_voidret;
    let Some(word) = word else {
        ledger.words.remove(&own);
        return;
    };
    if ledger.used.get(&own).is_some_and(|uses| uses.iter().any(|u| widens(u, &word))) {
        ledger.wide_due.insert(own);
    }
    ledger.words.insert(own, word);
}

/// Would a caller computing with `storage` change what returning `word` is
/// recovered as? It must take the register holding the word and more of it:
/// more than four bytes, which keeps the register whole, or up to four of a
/// word the unsigned vote retypes.
fn widens(storage: &(Address, int4), word: &(Address, int4, bool)) -> bool {
    crate::kuna_zextreturn::wider_over(&storage.0, storage.1, &word.0, word.1) && (storage.1 > 4 || word.2)
}

/// The storage of the call result `out` that an operation of `data` computes
/// with: the bytes, from the register's least significant end, holding the
/// bits its ops use. A RETURN, a call's argument, and a copy, join or piece
/// of the value on its way to one only hand the register on, and count for
/// nothing: `call f; sete %al; ret` leaves `f`'s upper bits in a return the
/// function was not narrowed to, but computes only with `eax`. A shift on the
/// way moves the upper bits where the RETURN or the argument takes them:
/// `return (long)z6(x) >> 1` hands on bit 32 of the result.
pub(crate) fn used_storage(data: &Funcdata, out: crate::context::VarnodeId) -> Option<(Address, int4)> {
    let node = data.vbank().get(out)?;
    let addr = node.get_addr();
    let size = node.get_size();
    if addr.get_space()?.get_type() != spacetype::IPTR_PROCESSOR || !(1..=8).contains(&size) {
        return None;
    }
    let bits = operated_bits(data, out, size);
    if bits == 0 {
        return None;
    }
    let bytes = (64 - bits.leading_zeros() as int4 + 7) / 8;
    let width = (bytes as u32).next_power_of_two().min(size as u32) as int4;
    let low = if addr.is_big_endian() { addr + ((size - width) as i64) } else { addr.clone() };
    Some((low, width))
}

/// The bits of the `size`-byte call result `out` the ops of `data` compute
/// with, following the value through copies, joins, pieces, extensions, shifts
/// and masks by constants, which move bits without computing with them (each
/// Varnode with the shift from its bits to the result's, and the mask of its
/// bits that are the result's).
fn operated_bits(data: &Funcdata, out: crate::context::VarnodeId, size: int4) -> u64 {
    use kuna_base::address::calc_mask;
    use kuna_num::opcodes::OpCode::*;
    let covering = |x: u64| if x == 0 { 0 } else { u64::MAX >> x.leading_zeros() };
    let to_result = |bits: u64, shift: i32| match shift {
        0..=63 => bits << shift,
        -63..=-1 => bits >> -shift,
        _ => 0,
    };
    let mut bits = 0u64;
    let mut work = vec![(out, 0i32, calc_mask(size))];
    let mut seen = BTreeSet::new();
    while let Some((v, shift, valid)) = work.pop() {
        if valid == 0 || !seen.insert((v, shift)) || seen.len() > 64 {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r).filter(|o| !o.is_dead()) else { continue };
            let Some(next) = o.get_out() else {
                if shift != 0 || !matches!(o.code(), CPUI_RETURN | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER) {
                    bits |= to_result(valid, shift);
                }
                continue;
            };
            let out_size = data.vbank().get(next).map_or(0, |n| n.get_size());
            let constant = |k: int4| {
                o.get_in(k).filter(|&i| i != v).and_then(|i| data.vbank().get(i)).filter(|i| i.is_constant()).map(|i| i.get_offset())
            };
            let used = match o.code() {
                CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER if shift == 0 => continue,
                CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER => valid,
                CPUI_COPY | CPUI_MULTIEQUAL | CPUI_INDIRECT | CPUI_CAST | CPUI_INT_ZEXT => {
                    work.push((next, shift, valid));
                    continue;
                }
                CPUI_SUBPIECE => {
                    let c = o.get_in(1).and_then(|c| data.vbank().get(c)).map_or(0, |c| c.get_offset() as i32 * 8);
                    work.push((next, shift + c, to_result(valid, -c) & calc_mask(out_size)));
                    continue;
                }
                CPUI_PIECE => {
                    let lo = o.get_in(1).and_then(|l| data.vbank().get(l)).map_or(0, |l| l.get_size() * 8);
                    if o.get_in(1) == Some(v) {
                        work.push((next, shift, valid));
                    } else {
                        work.push((next, shift - lo, to_result(valid, lo)));
                    }
                    continue;
                }
                CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT if constant(1).is_some() => {
                    let c = constant(1).unwrap_or(0).min(64) as i32;
                    let c = if o.code() == CPUI_INT_LEFT { -c } else { c };
                    work.push((next, shift + c, to_result(valid, -c) & calc_mask(out_size)));
                    continue;
                }
                CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR if constant(0).or(constant(1)).is_some() => {
                    let c = constant(0).or(constant(1)).unwrap_or(0);
                    let kept = match o.code() {
                        CPUI_INT_AND => c,
                        CPUI_INT_OR => !c,
                        _ => u64::MAX,
                    };
                    work.push((next, shift, valid & kept));
                    continue;
                }
                CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_XOR
                | CPUI_INT_NEGATE | CPUI_INT_2COMP | CPUI_INT_LEFT => {
                    covering(data.vbank().get(next).map_or(0, |n| n.get_consume()))
                }
                _ => u64::MAX,
            };
            bits |= to_result(used & valid, shift);
        }
    }
    bits & calc_mask(size)
}

/// The storage a caller reads of the call result `out`: the bytes its uses
/// consume (a `movss` of an `xmm0` result reads four), at the least
/// significant end of the register.
pub(crate) fn read_storage(out: &crate::varnode::Varnode) -> Option<(Address, int4)> {
    let addr = out.get_addr();
    let size = out.get_size();
    match addr.get_space()?.get_type() {
        spacetype::IPTR_JOIN => return Some((addr.clone(), size)),
        spacetype::IPTR_PROCESSOR => {}
        _ => return None,
    }
    let consume = out.get_consume();
    let bits = 64 - consume.leading_zeros() as int4;
    let width = if consume == 0 || (size > 8 && consume == u64::MAX) {
        size
    } else {
        (((bits + 7) / 8).max(1) as u32).next_power_of_two().min(size as u32) as int4
    };
    let low = if addr.is_big_endian() { addr + ((size - width) as i64) } else { addr.clone() };
    Some((low, width))
}

/// The functions to decompile again: `void` ones some caller reads a result
/// from, and ones returning in storage their callers do not read
/// ([`displaced`]), each forced to return in the widest storage its callers
/// read, and forced ones a caller decompiled since reads wider (the first
/// reader decided the width, and the driver settles after every function). Callers that
/// disagree on the register refuse the function, and one already forced is
/// withdrawn: it returns nothing again, as before the redo. Also each function
/// returning a zero-extended word a caller reads wider, kept whole at the
/// widest such read ([`crate::kuna_zextreturn::zero_extended_word`]).
///
/// Only the callees in `unsettled` are looked at. A callee's verdict reads
/// nothing but its own claims, recovered return, return storage, forced storage
/// and withdrawal (and its uses, if it was forced before any), and one that
/// forces or withdraws it changes them so that it
/// comes out empty the next time, so every other callee would come out as it
/// did when it was last looked at: with nothing to do.
pub fn due(arch: &mut Architecture) -> BTreeSet<(int4, uintb)> {
    let unsettled = std::mem::take(&mut arch.kuna_voidret.unsettled);
    let ledger = &arch.kuna_voidret;
    let mut force: Vec<((int4, uintb), (Address, int4))> = Vec::new();
    let mut withdraw: Vec<(int4, uintb)> = Vec::new();
    let mut displace: Vec<(int4, uintb)> = Vec::new();
    for callee in &unsettled {
        let Some(claims) = ledger.read.get(callee) else { continue };
        let Some(first) = claims.first() else { continue };
        let space = |a: &Address| a.get_space().map(|s| s.get_index());
        let same = claims.iter().all(|(a, _)| space(a) == space(&first.0) && a.get_offset() == first.0.get_offset());
        let low = if same { None } else { common_low_register(arch, claims) };
        let agree = same || low.is_some();
        let widest = match &low {
            Some(low) => low.clone(),
            None => claims.iter().max_by_key(|(_, s)| *s).cloned().unwrap_or_else(|| first.clone()),
        };
        match ledger.forced.get(callee) {
            None if agree && ledger.returns.get(callee) == Some(&Returns::Void) => force.push((*callee, widest)),
            None if agree && displaced(ledger, callee, &widest) => {
                displace.push(*callee);
                force.push((*callee, widest));
            }
            Some(_) if ledger.withdrawn.contains(callee) => {}
            Some(_) if !agree => withdraw.push(*callee),
            Some(_)
                if ledger.forced_before_use.contains(callee)
                    && ledger.used.contains_key(callee)
                    && ledger.returns.get(callee) == Some(&Returns::Void) =>
            {
                force.push((*callee, widest))
            }
            Some((addr, _))
                if low.is_some() && ledger.returns.get(callee) == Some(&Returns::Void) && *addr != widest.0 =>
            {
                force.push((*callee, widest))
            }
            Some((_, size)) if widest.1 > *size => force.push((*callee, widest)),
            _ => {}
        }
    }
    let ledger = &mut arch.kuna_voidret;
    ledger.displacing.extend(displace);
    let mut out = BTreeSet::new();
    for (callee, storage) in force {
        if ledger.used.contains_key(&callee) {
            ledger.forced_before_use.remove(&callee);
        } else {
            ledger.forced_before_use.insert(callee);
        }
        ledger.forced.insert(callee, storage);
        out.insert(callee);
    }
    for callee in withdraw {
        ledger.withdrawn.insert(callee);
        out.insert(callee);
    }
    ledger.unsettled.extend(out.iter().copied());
    for callee in std::mem::take(&mut ledger.wide_due) {
        let Some(word) = ledger.words.get(&callee) else { continue };
        let widest = ledger.used.get(&callee).and_then(|u| u.iter().filter(|u| widens(u, word)).max_by_key(|u| u.1));
        let Some(read) = widest.cloned() else { continue };
        if ledger.wide.get(&callee).is_some_and(|w| w.1 >= read.1) {
            continue;
        }
        ledger.wide.insert(callee, read);
        out.insert(callee);
    }
    out
}

/// The register every claim of `claims` reads at its least significant end,
/// at the widest of those reads, when the claims differ only in what they read
/// above it: a caller that passes a leftover `rdx` on (`v3 = f(); ..
/// fatal(.., SUB168(v3,8))`) reads `rdx:rax` where every other caller reads
/// `rax`, and an ARM caller reads `r1:r0` where the others read `r0`. The
/// callers agree on the register the value comes back in; the one above it is
/// what one of them found there. `None` when a claim's low register differs.
fn common_low_register(arch: &Architecture, claims: &[(Address, int4)]) -> Option<(Address, int4)> {
    let low = |(addr, size): &(Address, int4)| -> Option<(Address, int4)> {
        let space = addr.get_space()?;
        if space.get_type() != spacetype::IPTR_JOIN {
            return (space.get_type() == spacetype::IPTR_PROCESSOR).then(|| (addr.clone(), *size));
        }
        let join = arch.manage().find_join(addr.get_offset()).ok()?;
        let piece = join.get_piece(join.num_pieces().checked_sub(1)?);
        Some((Address::new(std::rc::Rc::clone(piece.space.as_ref()?), piece.offset), piece.size as int4))
    };
    let lows: Vec<(Address, int4)> = claims.iter().map(low).collect::<Option<_>>()?;
    let first = lows.first()?;
    let same = |a: &Address| a.get_space().map(|s| s.get_index()) == first.0.get_space().map(|s| s.get_index())
        && a.get_offset() == first.0.get_offset();
    if !lows.iter().all(|(a, _)| same(a)) {
        return None;
    }
    lows.iter().max_by_key(|(_, s)| *s).cloned()
}

/// Does `callee` return a value in storage that shares no byte with `read`,
/// what its callers read after the call?  gcc's `-fzero-call-used-regs` ends a
/// function `int put(..)` by zeroing every call-clobbered register but `eax`,
/// so `pxor %xmm0,%xmm0` made `put` return the constant `0.0` its callers never
/// read; to them it returns nothing, and it is forced like a `void` one.
fn displaced(ledger: &Ledger, callee: &(int4, uintb), read: &(Address, int4)) -> bool {
    let register = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
    !ledger.withdrawn.contains(callee)
        && register(&read.0)
        && matches!(ledger.returns.get(callee), Some(Returns::Float | Returns::Other))
        && ledger
            .storage
            .get(callee)
            .is_some_and(|(addr, size)| register(addr) && !overlaps(addr, *size, &read.0, read.1))
}

/// Per function whose return a redo changed, the stamp of that redo and the
/// functions decompiled before it that read the function or called it while it
/// was in `float_bits`, each kept until it is decompiled again: the only
/// functions [`stale_readers`] can name for that change. A function is filed as
/// a reader or caller only by its own decompile, which stamps it later, so no
/// function joins the list once it is made.
#[derive(Debug, Default, Clone)]
pub struct Owed(BTreeMap<(int4, uintb), (usize, Vec<Debt>)>);

/// One function [`Owed`] keeps for a changed callee: whether it reads the
/// callee, and whether it called the callee while it was in `float_bits`.
#[derive(Debug, Clone, Copy)]
struct Debt {
    owner: (int4, uintb),
    reads: bool,
    bits_caller: bool,
}

impl Owed {
    /// File that the redo stamped `at` changed the return of `callee`, given
    /// when each function was last decompiled (`stamp_of`).
    pub fn changed(&mut self, arch: &Architecture, callee: (int4, uintb), at: usize, stamp_of: &BTreeMap<(int4, uintb), usize>) {
        let ledger = &arch.kuna_voidret;
        let readers = ledger.readers.get(&callee);
        let callers = ledger.bits_callers.get(&callee);
        let before = |c: &(int4, uintb)| *c != callee && stamp_of.get(c).is_some_and(|&s| s < at);
        let mut owners: Vec<(int4, uintb)> =
            readers.into_iter().flatten().chain(callers.into_iter().flatten()).copied().filter(before).collect();
        owners.sort_unstable();
        owners.dedup();
        let debts: Vec<Debt> = owners
            .into_iter()
            .map(|owner| Debt {
                owner,
                reads: readers.is_some_and(|r| r.contains(&owner)),
                bits_caller: callers.is_some_and(|c| c.contains(&owner)),
            })
            .collect();
        if debts.is_empty() {
            self.0.remove(&callee);
        } else {
            self.0.insert(callee, (at, debts));
        }
    }
}

/// The functions that read a function whose return a redo changed after they
/// were decompiled, given when each function was last decompiled (`stamp_of`)
/// and what each change left owed (`owed`, which drops every function
/// decompiled since): the type
/// that callee now states reaches them only in another decompile.  Such a
/// reader typed the result itself, against a callee it saw return nothing, and
/// its text no longer agrees with the callee's declaration: `unsigned long v10
/// = sub_18a0f(4,a1)` beside `void *sub_18a0f(..)`, or `sub_ef32(a0) + 0x24`,
/// which C scales by the pointee once `sub_ef32` returns a `struct_56 *`.  A
/// callee that states nothing to `callrettype` (and returns no float, and had
/// no float return withdrawn) has nothing to hand its readers, and only a
/// reader still waiting on it (a wrapper forced to return what it returns,
/// recovered `void` until it did) is decompiled again.
///
/// A function whose zero-extended return a redo widened has every such reader
/// decompiled again, whatever it states: one that took the result as the
/// narrow value (`z32m(..) < 0` of an `int`) tests a sign the callee's new
/// declaration no longer has. A reader over the size cap is redone only where
/// it uses the result's sign or width ([`signed_use`]); e2fsck's `main`, which
/// tests one such result for zero and passes it on, cost a 3-second redo for
/// a renamed variable.
///
/// A reader over [`crate::kuna_callrettype::AUDIT_MAX_OPS`] live ops is decompiled
/// again only where its text computes a wrong value: an offset from a result the
/// callee now declares a pointer to something wider than a byte (which C
/// scales) and the reader held as something else, a float result held as
/// something else, or a float it held from a callee whose float return was
/// withdrawn. Its other stale text is a conversion the listing leaves out; a
/// second decompile of sort -O2's `main` alone cost ten seconds, two thirds of
/// the first. Where `armfloatreturn` applies, a float result it held as
/// something else does not count: the widened model makes many more callees
/// return a float, and those redos were most of the option's cost. A convention
/// that keeps a result register for pointers (Carmel) is held to it: its compiler
/// rejects that conversion, so a reader holding such a result as a number is
/// decompiled again at any size.
///
/// (kuna `floatbits`) A function whose bit-op float its withdrawal took back
/// also takes back its float parameters, so every function that called it
/// before is decompiled again, a reader or not: `from_bits`'s tail call
/// `fbabs(((union { unsigned int from; float to; }){ .from = a0 }).to)` would
/// hand a float to `unsigned int fbabs(unsigned int a0)`, which C converts.
pub fn stale_readers(
    arch: &Architecture,
    stamp_of: &BTreeMap<(int4, uintb), usize>,
    owed: &mut Owed,
) -> BTreeSet<(int4, uintb)> {
    let vfp = crate::kuna_armfloatreturn::applies(arch);
    let mut out = BTreeSet::new();
    for (callee, (at, debts)) in owed.0.iter_mut() {
        let at = *at;
        debts.retain(|d| stamp_of.get(&d.owner).is_some_and(|&s| s < at));
        if debts.is_empty() {
            continue;
        }
        let float = arch.kuna_voidret.returns.get(callee) == Some(&Returns::Float);
        let withdrawn = arch.kuna_voidret.withdrawn.contains(callee);
        let widened = arch.kuna_voidret.wide.contains_key(callee);
        let pointer = arch.kuna_voidret.returns.get(callee) == Some(&Returns::Other)
            && arch.default_fp().zip(arch.kuna_voidret.storage.get(callee)).is_some_and(|(model, (addr, size))| {
                crate::p4_calls::kuna_pointerslots::is_pointer_result(model, addr, *size)
            });
        let states = float
            || withdrawn
            || pointer
            || arch.kuna_callret_types.contains_key(callee)
            || arch.kuna_narrowret.contains_key(callee);
        // Its readers wait for a value that it did not return before, or hold one of
        // another size.
        let demanded = arch.kuna_liveresults.decides();
        let scaled = arch.kuna_callret_types.get(callee).is_some_and(|s| {
            s.ct.get_metatype() == crate::dtype::type_metatype::TYPE_PTR
                && s.ct.get_ptr_to().is_some_and(|p| {
                    p.get_size() > 1 && p.get_metatype() != crate::dtype::type_metatype::TYPE_VOID
                })
        });
        if arch.kuna_voidret.bits_withdrawn.contains(callee) {
            out.extend(debts.iter().filter(|d| d.bits_caller).map(|d| d.owner));
        }
        for reader in debts.iter().filter(|d| d.reads).map(|d| &d.owner) {
            let waiting = arch.kuna_voidret.forced.contains_key(reader)
                && arch.kuna_voidret.returns.get(reader) == Some(&Returns::Void);
            if !states && !waiting && !widened && !demanded {
                continue;
            }
            let large = arch.kuna_voidret.ops.get(reader).is_some_and(|&n| n > crate::kuna_callrettype::AUDIT_MAX_OPS);
            let wrong = arch
                .kuna_voidret
                .held
                .get(&(*reader, *callee))
                .is_some_and(|h| {
                    (scaled && !h.pointer && h.arithmetic)
                        || (pointer && !h.pointer)
                        || (float && !h.float && !(large && vfp))
                        || (withdrawn && h.float)
                        || (widened && h.signed)
                });
            if !large || wrong || demanded {
                out.insert(*reader);
            }
        }
    }
    owed.0.retain(|_, (_, debts)| !debts.is_empty());
    out
}

/// The type the callee of the call `op` was last recovered to return, when it
/// returns more of the register than the call's output holds and the output is
/// printed in place. C computes `f(..)` at the callee's declared width, so the
/// narrow value needs its truncation spelled where the expression it is printed
/// in uses its sign or width ([`signed_use`]). Beside `unsigned long z32m(..)`,
/// `a1 == z32m(a0)` compares a sign-extended `a1` with the zero-extended
/// result where the binary compares `eax`, and `!load(a0)` tests all 64 bits of
/// what `load` returns where the binary tests `eax`. A test against a constant
/// keeps the call as it is only if the callee returns the narrow value zero- or
/// sign-extended. So does a value assigned to a variable, which the assignment
/// converts. The flag asks for the word unsigned: a sum C must wrap at 32 bits before it is
/// zero-extended, `(unsigned int)z32m(a0) + 1 == a1`.
pub fn narrowed_call_result(
    data: &Funcdata,
    op: crate::context::OpId,
) -> Option<(std::rc::Rc<crate::dtype::Datatype>, bool)> {
    let o = data.obank().get(op)?;
    if !matches!(o.code(), kuna_num::opcodes::OpCode::CPUI_CALL | kuna_num::opcodes::OpCode::CPUI_CALLIND) {
        return None;
    }
    let out = data.vbank().get(o.get_out()?)?;
    if !out.is_implied() || out.is_type_lock() {
        return None;
    }
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    if fc.proto().is_output_locked() {
        return None;
    }
    let k = key(fc.get_entry_address())?;
    let returns = data.kuna_callee_returns(k);
    let wider = data.kuna_callee_return_storage(k).filter(|(addr, size)| {
        let register = addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
        returns == Some(Returns::Other)
            && register
            && *size <= 8
            && crate::kuna_zextreturn::wider_over(addr, *size, out.get_addr(), out.get_size())
    });
    // One that returned more in an earlier decompile can do so again.
    let before = data.kuna_callee_always_cut(k).filter(|n| *n > out.get_size() && returns != Some(Returns::Float));
    let size = wider.map(|(_, size)| *size).or(before)?;
    let clean = data.kuna_callee_extended(k).is_some_and(|n| n <= out.get_size());
    let unsigned = signed_use(data, o.get_out()?, true, clean)?;
    let stated = data.kuna_callret_stated(k).filter(|s| s.size == size && s.ct.get_size() == size);
    let wide = match stated {
        Some(s) => std::rc::Rc::clone(&s.ct),
        None => data.get_arch().types()?.get_base(size, crate::dtype::type_metatype::TYPE_UINT).ok()?,
    };
    Some((wide, unsigned))
}

/// What the function keyed `k` was last recovered to return, for [`restore`].
pub fn returns(arch: &Architecture, k: (int4, uintb)) -> Option<Returns> {
    arch.kuna_voidret.returns.get(&k).copied()
}

/// Was the function keyed `k` decompiled again for a caller computing with
/// more of its register than the zero-extended value it returned?
pub fn widened(arch: &Architecture, k: (int4, uintb)) -> bool {
    arch.kuna_voidret.wide.contains_key(&k)
}

/// The storage the function keyed `k` last returned a value in, for [`restore`].
pub fn return_storage(arch: &Architecture, k: (int4, uintb)) -> Option<(Address, int4)> {
    arch.kuna_voidret.storage.get(&k).cloned()
}

/// Put back what the function keyed `k` returned, and in what storage, before
/// a decompile the run then discarded. A forced decompile that displaced its
/// return is over either way, so a float return its callers refuse is withdrawn
/// as before.
pub fn restore(arch: &mut Architecture, k: (int4, uintb), returns: Option<Returns>, storage: Option<(Address, int4)>) {
    arch.kuna_voidret.displacing.remove(&k);
    arch.kuna_voidret.unsettled.insert(k);
    match returns {
        Some(r) => {
            arch.kuna_voidret.returns.insert(k, r);
        }
        None => {
            arch.kuna_voidret.returns.remove(&k);
        }
    }
    match storage {
        Some(s) => {
            arch.kuna_voidret.storage.insert(k, s);
        }
        None => {
            arch.kuna_voidret.storage.remove(&k);
        }
    }
}

/// The fewest arguments one function passes each function it calls.
pub type Passed = BTreeMap<(int4, uintb), int4>;

/// Lower `fewest` for `callee` to `n`.
fn at_most(fewest: &mut Passed, callee: (int4, uintb), n: int4) {
    let least = fewest.entry(callee).or_insert(n);
    *least = (*least).min(n);
}

/// The fewest arguments the live calls of `data` pass each callee.
fn passed_arguments(data: &Funcdata) -> Passed {
    let mut fewest = Passed::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let Some(op) = data.obank().get(fc.get_op()).filter(|o| !o.is_dead()) else { continue };
        if let Some(callee) = key(fc.get_entry_address()) {
            at_most(&mut fewest, callee, op.num_input() - 1);
        }
    }
    fewest
}

/// Take, per function, the fewest arguments the run's calls pass it, once every
/// caller is settled, and drop what the rounds concluded about the PLT stubs
/// keyed `stubs`: a stub's calls are no evidence of what its export takes, and
/// it returns what its export does ([`handed_back`]). What a round forced it to
/// return for its callers stays, for an export that states no return: a C++
/// name declares none.
pub(crate) fn forget_stubs(arch: &mut Architecture, stubs: &BTreeSet<(int4, uintb)>) {
    let mut fewest = Passed::new();
    arch.kuna_voidret.passed.retain(|k, _| !stubs.contains(k));
    arch.kuna_voidret.wide.retain(|k, _| !stubs.contains(k));
    arch.kuna_voidret.withdrawn.retain(|k| !stubs.contains(k));
    for (&callee, &n) in arch.kuna_voidret.passed.values().flatten() {
        at_most(&mut fewest, callee, n);
    }
    arch.kuna_voidret.fewest_passed = fewest;
}

/// The ledger's rows about one function: what its last decompile returned, and
/// how it holds and hands on what its callees return.
#[derive(Debug, Default, Clone)]
pub struct OwnRows {
    /// What it was recovered to return.
    pub returns: Option<Returns>,
    /// The storage it returned a value in.
    pub storage: Option<(Address, int4)>,
    extension: extension::Rows,
    params: Option<Vec<Option<bool>>>,
    float_sources: Option<BTreeSet<(int4, uintb)>>,
    float_bits: bool,
    own_float: bool,
    word: Option<(Address, int4, bool)>,
    handed: Option<BTreeSet<(int4, uintb)>>,
    passed: Option<Passed>,
    held: Vec<((int4, uintb), Held)>,
}

/// The rows of `held` the reader `k` filed, by callee.
fn held_by(ledger: &Ledger, k: (int4, uintb)) -> Vec<((int4, uintb), Held)> {
    ledger.held.range((k, (int4::MIN, 0))..=(k, (int4::MAX, uintb::MAX))).map(|(&(_, callee), h)| (callee, h.clone())).collect()
}

/// The ledger's rows about the function keyed `k`, for [`restore_rows`].
pub(crate) fn own_rows(arch: &Architecture, k: (int4, uintb)) -> OwnRows {
    let v = &arch.kuna_voidret;
    OwnRows {
        returns: v.returns.get(&k).copied(),
        storage: v.storage.get(&k).cloned(),
        extension: extension::rows(arch, k),
        params: v.params.get(&k).cloned(),
        float_sources: v.float_sources.get(&k).cloned(),
        float_bits: v.float_bits.contains(&k),
        own_float: v.own_float.contains(&k),
        word: v.words.get(&k).cloned(),
        handed: v.handed.get(&k).cloned(),
        passed: v.passed.get(&k).cloned(),
        held: held_by(v, k),
    }
}

/// Put back the rows [`own_rows`] read, before a decompile of the function keyed
/// `k` the run then discarded, as [`restore`] does its return.
pub(crate) fn restore_rows(arch: &mut Architecture, k: (int4, uintb), was: &OwnRows) {
    fn row<V>(map: &mut BTreeMap<(int4, uintb), V>, k: (int4, uintb), was: Option<V>) {
        match was {
            Some(v) => {
                map.insert(k, v);
            }
            None => {
                map.remove(&k);
            }
        }
    }
    restore(arch, k, was.returns, was.storage.clone());
    extension::restore(arch, k, was.extension.clone());
    let v = &mut arch.kuna_voidret;
    row(&mut v.params, k, was.params.clone());
    row(&mut v.float_sources, k, was.float_sources.clone());
    row(&mut v.words, k, was.word.clone());
    row(&mut v.handed, k, was.handed.clone());
    row(&mut v.passed, k, was.passed.clone());
    for (set, member) in [(&mut v.float_bits, was.float_bits), (&mut v.own_float, was.own_float)] {
        if member {
            set.insert(k);
        } else {
            set.remove(&k);
        }
    }
    for (callee, _) in held_by(v, k) {
        v.held.remove(&(k, callee));
    }
    for (callee, h) in &was.held {
        v.held.insert((k, *callee), h.clone());
    }
}

/// Copy onto `data` what each of its callees was last recovered to return, and
/// the return storage its callers read when it is due: the register pieces of a
/// joined return (a `struct timespec` in `rax:rdx`), or the one register.
pub fn seed(arch: &Architecture, data: &mut Funcdata) {
    let returns: BTreeMap<(int4, uintb), Returns> = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .filter_map(|k| Some((k, *arch.kuna_voidret.returns.get(&k)?)))
        .collect();
    data.kuna_set_callee_returns(returns);
    if key(data.get_address()).is_some_and(|own| arch.kuna_liveresults.demanded(own)) {
        let callees = (0..data.num_calls())
            .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
            .filter(|k| arch.kuna_liveresults.demanded(*k))
            .collect();
        data.kuna_set_demanded_return(callees);
    }
    let params: BTreeMap<(int4, uintb), Vec<Option<bool>>> = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .filter_map(|k| Some((k, arch.kuna_voidret.params.get(&k)?.clone())))
        .collect();
    data.kuna_set_callee_params(params);
    let storage: BTreeMap<(int4, uintb), (Address, int4)> = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .filter_map(|k| Some((k, arch.kuna_voidret.storage.get(&k)?.clone())))
        .collect();
    data.kuna_set_callee_return_storage(storage);
    let extended = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .filter_map(|k| Some((k, extension::trusted(arch, k)?)))
        .collect();
    data.kuna_set_callee_extended(extended);
    let always_cut = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .chain(key(data.get_address()).into_iter().flat_map(|own| extension::named_for(arch, own)))
        .filter_map(|k| Some((k, extension::always_cut(arch, k)?)))
        .collect();
    data.kuna_set_callee_always_cut(always_cut);
    let float_bits = (0..data.num_calls())
        .filter_map(|i| key(data.get_call_specs(i).get_entry_address()))
        .filter(|k| arch.kuna_voidret.float_bits.contains(k))
        .collect();
    data.kuna_set_callee_float_bits(float_bits);
    let own = key(data.get_address());
    data.kuna_set_wide_return(own.and_then(|k| arch.kuna_voidret.wide.get(&k).cloned()));
    let withdrawn = own.is_some_and(|k| arch.kuna_voidret.withdrawn.contains(&k));
    data.kuna_set_float_return_withdrawn(withdrawn);
    data.kuna_set_return_computed_with(own.is_some_and(|k| {
        arch.kuna_voidret.used.contains_key(&k)
            || arch.kuna_voidret.used_in_machine_code.contains(&k)
    }));
    let Some((addr, size)) =
        own.filter(|_| !withdrawn).and_then(|k| handed_back(arch, k).or_else(|| arch.kuna_voidret.forced.get(&k).cloned()))
    else {
        data.kuna_set_forced_return(Vec::new());
        return;
    };
    let joined = addr.get_space().is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_JOIN);
    let pieces = if !joined {
        vec![(addr, size)]
    } else {
        match arch.manage().find_join(addr.get_offset()) {
            Ok(join) => (0..join.num_pieces())
                .filter_map(|i| {
                    let p = join.get_piece(i);
                    Some((Address::new(std::rc::Rc::clone(p.space.as_ref()?), p.offset), p.size as int4))
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    };
    data.kuna_set_forced_return(with_second(arch, own, pieces));
}

/// `pieces`, high first. Of a result in two registers a demanded function returns as
/// much of the second one as its callers use.
fn with_second(arch: &Architecture, own: Option<(int4, uintb)>, mut pieces: Vec<(Address, int4)>) -> Vec<(Address, int4)> {
    let Some(own) = own.filter(|own| arch.kuna_liveresults.demanded(*own)) else { return pieces };
    if pieces.len() > 1 {
        pieces.drain(..pieces.len() - 1);
    }
    if let Some(second) = arch.kuna_liveresults.second(own) {
        pieces.insert(0, second.clone());
    }
    pieces
}

/// Where the bound PLT stub keyed `stub` hands back its export's return value
/// in a callee-first run, which decompiles the stub last (`callee_first.rs
/// (decompile_bound_stubs)`): where the export's last decompile returned it, or
/// where the calling convention does for a value it converted as it returned it.
/// `None` for an export that returned nothing and for any other function.
fn handed_back(arch: &Architecture, stub: (int4, uintb)) -> Option<(Address, int4)> {
    if !arch.kuna_gottailcall.recording || arch.kuna_gottailcall.rounds {
        return None;
    }
    let export = (stub.0, crate::p4_calls::kuna_pltlocal::target_of(&arch.plt_local, stub.1)?);
    let ledger = &arch.kuna_voidret;
    ledger.returns.get(&export).filter(|r| **r != Returns::Void)?;
    let (addr, size) = ledger.storage.get(&export)?;
    if !crate::p2_lift::kuna_gottailcall::is_temporary(addr) {
        return Some((addr.clone(), *size));
    }
    let (_, _, returned) = arch.kuna_protoorder_types.get(&export)?.output.as_ref()?;
    crate::p4_calls::kuna_protoorder::model_return(returned, arch).filter(|(_, placed)| placed == size)
}

/// Give every live RETURN a read of the storage the function's callers read,
/// and the function a return trial there, when no op of the function names it:
/// heritage registers a return trial only for a range some op reads or writes,
/// and `call g; ret` names no return register at all.
pub fn plant(data: &mut Funcdata) {
    if data.get_func_proto().is_output_locked() || data.get_active_output().is_none() {
        return;
    }
    for (addr, size) in data.kuna_forced_return().to_vec() {
        plant_piece(data, addr, size);
    }
}

pub(crate) fn plant_piece(data: &mut Funcdata, addr: Address, size: int4) {
    if crate::p4_calls::kuna_passthrough::suppresses_return_trial(data, &addr, size)
        && !crate::kuna_armfloatreturn::forwarded_vfp_return(data, &addr, size)
    {
        claim_tail_callees(data, &addr, size);
        // A RETURN no call reaches hands back the forwarded argument itself, which `passthrough` leaves alone.
        if !data.kuna_return_computed_with()
            || live_returns(data).iter().all(|&r| crate::p4_calls::kuna_passthrough::producing_call(data, r).is_some())
        {
            return;
        }
    }
    if touched_beyond(data, &addr, size) {
        return;
    }
    let rets = live_returns(data);
    let nins: Vec<int4> = rets.iter().filter_map(|&r| data.obank().get(r).map(|o| o.num_input())).collect();
    if rets.is_empty() || nins.len() != rets.len() || nins.iter().any(|&n| n != nins[0]) {
        return;
    }
    let slot = nins[0];
    for &r in &rets {
        let vn = data.new_varnode(size, &addr, None);
        if data.op_insert_input(r, vn, slot).is_err() {
            return;
        }
    }
    if let Some(active) = data.get_active_output_mut() {
        active.register_trial(&addr, size);
        let t = active.get_num_trials() - 1;
        active.get_trial_mut(t).set_slot(slot);
    }
    data.kuna_note_forced_return_planted(addr, size);
}

/// The RETURNs that hand control back to the caller.
fn live_returns(data: &Funcdata) -> Vec<crate::context::OpId> {
    data.obank()
        .iter_code(kuna_num::opcodes::OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect()
}

/// File a read of `[addr, addr+size)` from each tail callee still recovered
/// `void` whose call a live RETURN hands back, when `passthrough` claimed that
/// register for the function's own arguments and no return trial is planted:
/// ARM u-boot's `bootm_run` is `ldr r1,=..; movw r2,#0x80f; b boot_run`, which
/// forwards `r0`, so its callers' read of `r0` reaches the RETURN only through
/// `boot_run`'s result. Forced in turn, the callee returns what it computes,
/// and `passthrough` hands that result on once the callee states it.
fn claim_tail_callees(data: &mut Funcdata, addr: &Address, size: int4) {
    for r in live_returns(data) {
        let Some(fc) = crate::p4_calls::kuna_passthrough::producing_call(data, r)
            .and_then(|c| data.get_call_specs_index(c))
            .map(|i| data.get_call_specs(i))
        else {
            continue;
        };
        let Some(k) = key(fc.get_entry_address()) else { continue };
        if !fc.proto().is_output_locked() && data.kuna_callee_returns(k) == Some(Returns::Void) {
            data.kuna_note_forced_claim((k, (addr.clone(), size)));
        }
    }
}

/// Does a Varnode of the function share a byte with `[addr, addr+size)` and
/// reach outside it?  Heritage then registers a return trial on the wider
/// range, which covers the callers' read.  One the function names only inside
/// it (the `eax` of an earlier call's result beside a `rax` its callers read)
/// would make the trial as narrow as that name.
fn touched_beyond(data: &Funcdata, addr: &Address, size: int4) -> bool {
    let Some(space) = addr.get_space() else { return true };
    let off = addr.get_offset();
    let end = off.wrapping_add(size as u64);
    let lo = Address::new(std::rc::Rc::clone(space), off.saturating_sub(64));
    let hi = addr + size as i64;
    data.vbank().iter_loc_addr_range(&lo, &hi).any(|id| {
        data.vbank().get(id).is_some_and(|v| {
            let (voff, vend) = (v.get_offset(), v.get_offset().wrapping_add(v.get_size() as u64));
            voff < end && off < vend && (voff < off || vend > end)
        })
    })
}

/// Must heritage leave `[addr, addr+size)` out of the function's RETURN trials
/// because [`plant`] made the trial itself?  Only the pieces it planted: the
/// `edx` of `call zsum; or $0xff,%edx` beside a planted `eax` keeps its trial.
pub fn planted_overlaps(data: &Funcdata, addr: &Address, size: int4) -> bool {
    data.kuna_forced_return_planted().iter().any(|(paddr, psize)| overlaps(addr, size, paddr, *psize))
}

fn overlaps(addr: &Address, size: int4, other: &Address, osize: int4) -> bool {
    let (Some(a), Some(b)) = (addr.get_space(), other.get_space()) else { return false };
    let (off, ooff) = (addr.get_offset(), other.get_offset());
    a.get_index() == b.get_index()
        && off < ooff.wrapping_add(osize.max(0) as u64)
        && ooff < off.wrapping_add(size.max(0) as u64)
}

/// Levels for the walk from a RETURN to the write of a claimed result.
const PIPELINE_LEVELS: int4 = 32;

/// Mark active each return trial on the storage the function's callers read
/// whose value is the return value at every live RETURN: realistic, and used
/// only on its way there (`ancestor_op_use`), where a call's result counts too
/// (upstream refuses one outright, which is what left `call g; ret` void). A
/// register the function also uses as scratch (a stream pointer in a `getc`
/// loop, an `error` message on a path that never returns) is not the return
/// value everywhere, and the function stays as it was.
///
/// The value is returned no wider than the callers read it and than every path
/// sets it ([`defined_width`]): `if (tz) return setenv(..); return unsetenv(..);`
/// sets `eax` and leaves the rest of `rax` to the calls, so it returns an `int`
/// ([`narrow`]); a path that sets none of it refuses the trial.
pub fn score_forced(
    data: &mut Funcdata,
    active: &mut crate::fspec::ParamActive,
    return_ops: &[crate::context::OpId],
    maxancestor: int4,
) {
    if data.kuna_forced_return().is_empty() {
        return;
    }
    let live: Vec<crate::context::OpId> = return_ops
        .iter()
        .copied()
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect();
    for anchored in [true, false] {
        let beside = (0..active.get_num_trials()).any(|i| {
            let t = active.get_trial(i);
            t.is_active() && read_width(data, t.get_address(), t.get_size()).is_some()
        });
        if !anchored && !beside {
            break;
        }
        for i in 0..active.get_num_trials() {
            score_trial(data, active, i, anchored, &live, maxancestor);
        }
    }
}

/// After the model has mapped the return trials, keep a forced return whole or
/// return nothing: a trial on the callers' storage that every path sets but
/// the model left out (the `edx` of `call big; ret`, which upstream takes for a
/// clobbered register) would leave its callers reading a value the function
/// no longer returns.
pub fn whole_or_none(data: &Funcdata, active: &mut crate::fspec::ParamActive) {
    if data.kuna_forced_return().is_empty() {
        return;
    }
    let live: Vec<crate::context::OpId> = data
        .obank()
        .iter_code(kuna_num::opcodes::OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect();
    let trials: Vec<int4> = (0..active.get_num_trials())
        .filter(|&i| {
            let t = active.get_trial(i);
            forced(data, t.get_address(), t.get_size())
        })
        .collect();
    let set = |slot: int4| {
        slot >= 0
            && !live.is_empty()
            && live.iter().all(|&r| {
                data.obank()
                    .get(r)
                    .and_then(|o| o.get_in(slot))
                    .is_some_and(|vn| defined_width(data, vn, 0, &mut BTreeSet::new()) > 0)
            })
    };
    // Two words joined to a long leave the trial of the second one behind.
    let joined = |i: int4| {
        let t = active.get_trial(i);
        trials.iter().map(|&k| active.get_trial(k)).any(|k| k.is_used() && within(t.get_address(), t.get_size(), k.get_address(), k.get_size()))
    };
    let left =
        trials.iter().any(|&i| !active.get_trial(i).is_used() && !joined(i) && set(active.get_trial(i).get_slot()));
    if left && trials.iter().any(|&i| active.get_trial(i).is_used()) {
        for &i in &trials {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// A forced function whose RETURN carries no value once return recovery is
/// done returns `void`, as upstream's `updateOutputTypes` makes it. A restart
/// keeps the output an earlier pass recovered (the port's `Funcdata::clear`
/// does not clear an unlocked output, and `ActionOutputPrototype` leaves the
/// output alone when the RETURN has no value), so a trial the pass before the
/// restart took and the pass after it refused printed `unsigned int f(..)`
/// around a bare `return;`.
pub fn void_unless_returned(data: &mut Funcdata) {
    if data.kuna_forced_return().is_empty()
        || !data.get_func_proto().has_store()
        || data.get_func_proto().is_output_locked()
        || data.get_first_return_op().and_then(|r| data.obank().get(r)).is_some_and(|o| o.num_input() > 1)
    {
        return;
    }
    let glb = std::rc::Rc::clone(data.get_arch());
    if let Some(types) = glb.types() {
        let _ = data.get_func_proto_mut().clear_unlocked_output(types);
    }
}

/// [`score_forced`] for trial `i`, when it is (`anchored`) or is not a trial at
/// the least significant end of the storage the callers read: the upper half of
/// a `double` split in two trials is returned only beside its lower half.
fn score_trial(
    data: &mut Funcdata,
    active: &mut crate::fspec::ParamActive,
    i: int4,
    anchored: bool,
    live: &[crate::context::OpId],
    maxancestor: int4,
) -> bool {
    let (addr, size, slot) = {
        let t = active.get_trial(i);
        (t.get_address().clone(), t.get_size(), t.get_slot())
    };
    if active.get_trial(i).is_active()
        || !forced(data, &addr, size)
        || live.is_empty()
        || read_width(data, &addr, size).is_some() != anchored
    {
        return false;
    }
    let mut width = read_width(data, &addr, size).unwrap_or(size);
    for &r in live {
        let set = data
            .obank()
            .get(r)
            .and_then(|o| o.get_in(slot))
            .map_or(0, |vn| defined_width(data, vn, 0, &mut BTreeSet::new()));
        width = width.min(set);
    }
    if width <= 0 {
        let callers = callers_storage(data, &addr, size);
        for &r in live {
            if let Some(vn) = data.obank().get(r).and_then(|o| o.get_in(slot)) {
                for (callee, storage) in void_results(data, vn) {
                    data.kuna_note_forced_claim((callee, as_wide_as(storage, callers.as_ref())));
                }
            }
        }
        return false;
    }
    let mut demanded = false;
    // Every path sets the register or leaves the argument in it, and code behind a
    // call uses that. A call overwrites a register for results, so what the caller
    // finds there comes from here, also where the source had no `return`. A long can
    // come as two halves.
    if data.kuna_demanded_return() {
        let wanted = read_width(data, &addr, size).unwrap_or(size);
        let set = |r: &crate::context::OpId| {
            let vn = data.obank().get(*r).and_then(|o| o.get_in(slot));
            vn.map_or(0, |vn| width_set(data, vn, 0, true, &mut BTreeSet::new()))
        };
        let strict = live.iter().map(set).min().unwrap_or(0);
        demanded = strict >= wanted && (wanted >= size || narrow(data, active, i, live, slot, wanted));
    }
    if demanded {
        // What a call leaves is the value here, not a remainder.
        active.get_trial_mut(i).clear_ind_create_formed();
        active.get_trial_mut(i).mark_active();
        return true;
    }
    if hands_on_unstated(data, &addr, size, width, live, slot) || (width >= size && merges_in_pieces(data, live, slot))
    {
        return false;
    }
    let left = live.iter().filter(|&&r| leaves_argument(data, r, slot)).count();
    if left == live.len() || (left > 0 && !data.kuna_return_computed_with()) {
        return false;
    }
    let every = live.iter().all(|&r| {
        if leaves_argument(data, r, slot) {
            return true;
        }
        let Some(vn) = data.obank().get(r).and_then(|o| o.get_in(slot)) else { return false };
        let (killed, cond) = (active.get_trial(i).is_killed_by_call(), active.get_trial(i).has_cond_exe_effect());
        let mut ancestor = crate::funcdata_varnode::AncestorRealistic::new();
        let (realistic, solid) = ancestor.execute(data, r, slot, size, cond, killed, false);
        if !(realistic || solid) {
            return false;
        }
        data.kuna_set_forced_scoring(true);
        // Behind a pipeline each instruction after the write adds merges of its own, and a
        // few pops use up upstream's levels (`kuna_writtenreturn.rs`).
        let levels = if data.get_arch().private_registers { maxancestor.max(PIPELINE_LEVELS) } else { maxancestor };
        let only = data.ancestor_op_use(levels, vn, r, active.get_trial_mut(i), 0, 0);
        data.kuna_set_forced_scoring(false);
        only
    });
    if !every || (width < size && !narrow(data, active, i, live, slot, width)) {
        return false;
    }
    active.get_trial_mut(i).mark_active();
    true
}

/// Does the RETURN `r` hand back an argument just as it arrived? Where the first
/// argument and the result share a register (AArch64 `x0`, ARM `r0`), `if (!p)
/// return 0; return key(p);` compiles to `cbz x0,1f; b key; 1: ret`, and the
/// path that sets nothing returns `p`. [`AncestorRealistic`] takes a register no
/// op moves a value into for no parameter; a caller's read settles that here,
/// but only beside a RETURN that sets the register: with none, a caller compiled
/// with gcc's `-fipa-ra` may be reading its own value past the call. The caller has
/// to compute with the value ([`used_storage`]) as well: `if (p) free(p);` compiles to the
/// same code, and what `free` leaves in the register is often still there where a
/// caller returns or passes it on. Decompiled alone, a read in the callers' machine
/// code counts as computing with it.
/// [`defined_width`] has already refused an entry value that is no argument.
///
/// [`AncestorRealistic`]: crate::funcdata_varnode::AncestorRealistic
fn leaves_argument(data: &Funcdata, r: crate::context::OpId, slot: int4) -> bool {
    data.obank()
        .get(r)
        .and_then(|o| o.get_in(slot))
        .is_some_and(|vn| left_in_place(data, vn, &mut BTreeSet::new()))
}

fn left_in_place(
    data: &Funcdata,
    vn: crate::context::VarnodeId,
    seen: &mut BTreeSet<crate::context::VarnodeId>,
) -> bool {
    use kuna_num::opcodes::OpCode;
    if !seen.insert(vn) {
        return true;
    }
    let Some(node) = data.vbank().get(vn) else {
        return false;
    };
    let Some(def) = node.get_def().and_then(|d| data.obank().get(d)) else {
        return node.is_input();
    };
    matches!(def.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL)
        && (0..def.num_input())
            .filter_map(|k| def.get_in(k))
            .all(|from| {
                data.vbank().get(from).is_some_and(|v| {
                    v.get_addr() == node.get_addr() && v.get_size() == node.get_size()
                }) && left_in_place(data, from, seen)
            })
}

/// Does a live RETURN read the trial as pieces that each merge on their own?
/// Heritage refines a planted range wider than every write at the narrower
/// name the function uses, and where paths meet before the RETURN each piece
/// gets its own MULTIEQUAL, which no rule joins again: gcc -O1's `wrap`, `call
/// pick; test %eax,%eax` and then one of two `getname` calls before a shared
/// `ret`, returned `CONCAT44(dat_4,v2)` and stored the upper half of
/// `getname`'s pointer into `dat_4`, a register piece printed as a global, on
/// each path.  The function stays as it was.  Asked only of a value returned
/// whole: one that every path sets no wider than its low piece is narrowed to
/// it ([`narrow`]), which leaves the pieces above out of the return (openssh's
/// `int sshbuf_reserve`, whose `eax` and the rest of `rax` merge apart, beside
/// a caller that hands the result on and reads all of `rax`).
fn merges_in_pieces(data: &Funcdata, live: &[crate::context::OpId], slot: int4) -> bool {
    use kuna_num::opcodes::OpCode;
    let def = |vn: crate::context::VarnodeId| data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d));
    live.iter().any(|&r| {
        data.obank().get(r).and_then(|o| o.get_in(slot)).and_then(def).is_some_and(|p| {
            p.code() == OpCode::CPUI_PIECE
                && (0..p.num_input()).filter_map(|k| p.get_in(k)).any(|i| def(i).is_some_and(|d| d.code() == OpCode::CPUI_MULTIEQUAL))
        })
    })
}

/// What a call's callee is known to return, for [`hands_on_unstated`].
enum CalleeReturn {
    /// Its declared, stated or last recovered return storage (nothing, for
    /// `void`).
    Stored(Address, int4),
    /// A float, of a width nothing states.
    Float,
    /// A value of another type, of a width nothing states.
    Other,
    /// Nothing: no declaration, no statement, and no decompile of its own.
    Unknown,
}

fn callee_return(data: &Funcdata, fc: &crate::p4_calls::fspec::FuncCallSpecs) -> CalleeReturn {
    let proto = fc.proto();
    if proto.is_output_locked() {
        let out = proto.get_output();
        if out.get_type().is_some_and(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_VOID) {
            return CalleeReturn::Stored(out.get_address(), 0);
        }
        return CalleeReturn::Stored(out.get_address(), out.get_size());
    }
    let Some(k) = key(fc.get_entry_address()) else { return CalleeReturn::Unknown };
    if let Some(stated) = data.kuna_callret_stated(k) {
        return CalleeReturn::Stored(stated.addr.clone(), stated.size);
    }
    match (data.kuna_callee_returns(k), data.kuna_callee_return_storage(k)) {
        (Some(Returns::Void), _) => CalleeReturn::Stored(Address::new_invalid(), 0),
        (Some(_), Some((addr, size))) => CalleeReturn::Stored(addr.clone(), *size),
        (Some(Returns::Float), None) => CalleeReturn::Float,
        (Some(Returns::Other), None) => CalleeReturn::Other,
        (None, _) => CalleeReturn::Unknown,
    }
}

/// Does trial `[addr, addr+size)`, about to return its least significant
/// `width` bytes, hand on a call's result the listing cannot return as it is?
/// Where the callers read wider than `width`, a path returning what a callee
/// returns wider, or of a width nothing states, would be cut short:
/// `call key_type; call type_name; ret` names only `eax`, and printed
/// `unsigned int` around `type_name`'s pointer.  Where the storage may carry
/// a float (a floating-point register, or any register on an image that does
/// not state a hard-float convention), a path returning what a named callee
/// nothing declares returns converts it by value once the listing is compiled
/// against the callee's real declaration: a relocatable object's `strtod`
/// printed `unsigned long parse(..) { return strtod(..); }`.  A call through a
/// pointer is typed by the listing itself.  Either keeps the function as it
/// was.
fn hands_on_unstated(
    data: &Funcdata,
    addr: &Address,
    size: int4,
    width: int4,
    live: &[crate::context::OpId],
    slot: int4,
) -> bool {
    let cut = callers_width(data, addr, size) > width;
    let float = may_carry_a_float(data, addr, size);
    if !cut && !float {
        return false;
    }
    let low = if addr.is_big_endian() { addr + (size - 1) as i64 } else { addr.clone() };
    live.iter().any(|&r| {
        let Some(vn) = data.obank().get(r).and_then(|o| o.get_in(slot)) else { return true };
        let Some(calls) = result_calls(data, vn) else { return true };
        calls.into_iter().filter_map(|c| data.get_call_specs_index(c).map(|i| data.get_call_specs(i))).any(|fc| {
            match callee_return(data, fc) {
                CalleeReturn::Stored(raddr, rsize) => cut && covered_from(&low, &raddr, rsize).is_none_or(|n| n > width),
                CalleeReturn::Float | CalleeReturn::Other => cut,
                CalleeReturn::Unknown => cut || (float && key(fc.get_entry_address()).is_some()),
            }
        })
    })
}

/// Does nothing say what the callee of `fc` returns?
fn returns_unknown(data: &Funcdata, fc: Option<&crate::p4_calls::fspec::FuncCallSpecs>) -> bool {
    fc.is_none_or(|fc| matches!(callee_return(data, fc), CalleeReturn::Unknown))
}

/// How many bytes of the register `node` the callee of `fc` last returned, where that
/// was in two registers.
fn returned_here(
    data: &Funcdata,
    fc: &crate::p4_calls::fspec::FuncCallSpecs,
    node: &crate::varnode::Varnode,
) -> Option<int4> {
    let (addr, _) = data.kuna_callee_return_storage(key(fc.get_entry_address())?)?;
    if !addr.is_join() {
        return None;
    }
    let join = data.get_arch().manage.find_join(addr.get_offset()).ok()?;
    let pieces = (0..join.num_pieces()).map(|i| (join.get_piece(i).get_addr(), join.get_piece(i).size as int4));
    Some(pieces.filter(|(at, _)| at == node.get_addr()).map(|(_, size)| size).max().unwrap_or(0))
}

/// How many bytes of storage `[raddr, raddr+rsize)` hold from the byte `low`
/// up (down, big-endian), or `None` when they are in another space.
fn covered_from(low: &Address, raddr: &Address, rsize: int4) -> Option<int4> {
    if rsize <= 0 {
        return Some(0);
    }
    if low.get_space().map(|s| s.get_index()) != raddr.get_space().map(|s| s.get_index()) {
        return None;
    }
    let (off, roff, rend) = (low.get_offset(), raddr.get_offset(), raddr.get_offset().wrapping_add(rsize as u64));
    if off < roff || off >= rend {
        return Some(0);
    }
    Some(if low.is_big_endian() { off + 1 - roff } else { rend - off } as int4)
}

/// The widest storage the callers read anchored at the trial's least
/// significant end.
fn callers_storage(data: &Funcdata, addr: &Address, size: int4) -> Option<(Address, int4)> {
    data.kuna_forced_return()
        .iter()
        .filter(|(fa, fs)| same_low_end(fa, *fs, addr, size))
        .max_by_key(|(_, fs)| *fs)
        .cloned()
}

fn callers_width(data: &Funcdata, addr: &Address, size: int4) -> int4 {
    callers_storage(data, addr, size).map_or(0, |(_, fs)| fs)
}

fn same_low_end(a: &Address, asize: int4, b: &Address, bsize: int4) -> bool {
    let low_end = |x: &Address, s: int4| if x.is_big_endian() { x.get_offset().wrapping_add(s as u64) } else { x.get_offset() };
    a.get_space().map(|s| s.get_index()) == b.get_space().map(|s| s.get_index()) && low_end(a, asize) == low_end(b, bsize)
}

/// The storage a wrapper asks a `void` callee to return in: all of what its
/// own callers read, where the piece it hands on lies inside that.  A wrapper
/// whose body names only `eax` asked for `eax` alone, and a callee handing on a
/// pointer then returned `unsigned int`; one that hands on `rax` in two pieces
/// asked for each, and the callee, asked for two registers, stayed `void`.
fn as_wide_as(storage: (Address, int4), callers: Option<&(Address, int4)>) -> (Address, int4) {
    match callers {
        Some((fa, fs)) if *fs > storage.1 && within(&storage.0, storage.1, fa, *fs) => (fa.clone(), *fs),
        _ => storage,
    }
}

fn within(addr: &Address, size: int4, outer: &Address, osize: int4) -> bool {
    addr.get_space().map(|s| s.get_index()) == outer.get_space().map(|s| s.get_index())
        && outer.get_offset() <= addr.get_offset()
        && addr.get_offset().wrapping_add(size.max(0) as u64) <= outer.get_offset().wrapping_add(osize.max(0) as u64)
}

/// Can `[addr, addr+size)` hold a float a callee returns: a floating-point
/// register of the model's outputs, or any storage where the image does not
/// state that floats travel in floating-point registers?
fn may_carry_a_float(data: &Funcdata, addr: &Address, size: int4) -> bool {
    if data.get_arch().float_arg_registers != Some(true) {
        return true;
    }
    let proto = data.get_func_proto();
    proto.has_model()
        && proto.model().output().get_entry().iter().any(|e| {
            e.get_type() == crate::dtype::type_class::TYPECLASS_FLOAT && e.justified_contain(addr, size) >= 0
        })
}

/// The calls whose result the value `vn` is on some path into it, through
/// copies, joins and pieces, or `None` when the paths are too many to follow.
/// A call an INDIRECT guards may replace the value it carries past the call,
/// and a piece of a register the function returns whole keeps the rest of the
/// call's result beside it (`s0` of a `d0` a call set).
fn result_calls(data: &Funcdata, vn: crate::context::VarnodeId) -> Option<Vec<crate::context::OpId>> {
    use kuna_num::opcodes::OpCode;
    let mut out = Vec::new();
    let mut stack = vec![vn];
    let mut seen = BTreeSet::new();
    let guarded = |ind: &crate::op::PcodeOp| {
        ind.get_in(1)
            .and_then(|i| data.vbank().get(i))
            .filter(|i| i.get_space().get_type() == spacetype::IPTR_IOP)
            .map(|i| crate::context::OpId::from(slotmap::KeyData::from_ffi(i.get_offset())))
            .filter(|&c| data.obank().get(c).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)))
    };
    while let Some(v) = stack.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 256 {
            return None;
        }
        let Some((d, def)) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| Some((d, data.obank().get(d)?)))
        else {
            continue;
        };
        match def.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => out.push(d),
            OpCode::CPUI_INDIRECT => {
                out.extend(guarded(def));
                if !def.is_indirect_creation() {
                    stack.extend(def.get_in(0));
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE => stack.extend(def.get_in(0)),
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_PIECE => {
                stack.extend((0..def.num_input()).filter_map(|k| def.get_in(k)))
            }
            _ => {}
        }
    }
    Some(out)
}

/// How many of the trial's least significant bytes the callers read: the
/// widest read anchored at that end, if any is.
fn read_width(data: &Funcdata, addr: &Address, size: int4) -> Option<int4> {
    callers_storage(data, addr, size).map(|(_, fs)| fs.min(size))
}

/// How many consecutive bytes starting at `offset` from the low end of `vn`
/// hold a value on every incoming path. A SUBPIECE can start in the high
/// piece even if the low piece is unset. None of a register a call kills
/// (an INDIRECT creation on an
/// indirect-zero) and none of the function's entry value of a register no
/// parameter arrives in; a `PIECE` holds its low piece, and its high one too
/// when the low piece is whole.  A value met again around a loop is taken as
/// set, the answer the first path decides.
fn defined_width(
    data: &Funcdata,
    vn: crate::context::VarnodeId,
    offset: int4,
    seen: &mut BTreeSet<(crate::context::VarnodeId, int4)>,
) -> int4 {
    width_set(data, vn, offset, false, seen)
}

/// [`defined_width`]. For a demanded result (`strict`) a call counts only for what its
/// callee is known to return, since a caller computes with the value.
fn width_set(
    data: &Funcdata,
    vn: crate::context::VarnodeId,
    offset: int4,
    strict: bool,
    seen: &mut BTreeSet<(crate::context::VarnodeId, int4)>,
) -> int4 {
    use kuna_num::opcodes::OpCode;
    let Some(node) = data.vbank().get(vn) else { return 0 };
    let size = node.get_size() - offset;
    if node.is_constant() || !seen.insert((vn, offset)) {
        return size;
    }
    // Past the limit a demanded result is not known to be set.
    if seen.len() > if strict { 4096 } else { 256 } {
        return if strict { 0 } else { size };
    }
    let Some(def) = node.get_def().and_then(|d| data.obank().get(d)) else {
        return if node.is_input() && !parameter_register(data, node) { 0 } else { size };
    };
    let from = |k: int4, start: int4, seen: &mut BTreeSet<_>| {
        def.get_in(k).map_or(0, |v| width_set(data, v, start, strict, seen))
    };
    let piece_size = |k: int4| def.get_in(k).and_then(|v| data.vbank().get(v)).map_or(0, |v| v.get_size());
    let set = match def.code() {
        OpCode::CPUI_INDIRECT if def.is_indirect_creation() => {
            // Two functions that return each other's result each count on the other.
            let counted_on = |fc: &crate::p4_calls::fspec::FuncCallSpecs| {
                !fc.proto().is_output_locked() && key(fc.get_entry_address()).is_some_and(|k| data.kuna_demanded_callee(k))
            };
            if data.kuna_demanded_return() && call_of(data, def).is_some_and(counted_on) {
                return size;
            }
            if strict && returns_unknown(data, call_of(data, def)) {
                return 0;
            }
            if def.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_indirect_zero())
                || !node.get_def().is_some_and(|d| becomes_the_calls_output(data, d))
            {
                0
            } else {
                let returned = returned_by_the_call(data, def, node);
                let known = if strict { call_of(data, def).and_then(|fc| returned_here(data, fc, node)) } else { None };
                known.unwrap_or(returned).min(returned) - offset
            }
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND
            if strict && returns_unknown(
                data,
                node.get_def().and_then(|d| data.get_call_specs_index(d)).map(|i| data.get_call_specs(i)),
            ) =>
        {
            0
        }
        OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => from(0, offset, seen),
        OpCode::CPUI_MULTIEQUAL => (0..def.num_input()).map(|k| from(k, offset, seen)).min().unwrap_or(0),
        OpCode::CPUI_PIECE => {
            let split = piece_size(1);
            if offset >= split {
                from(0, offset - split, seen)
            } else {
                let low = from(1, offset, seen);
                if low < split - offset { low } else { low + from(0, 0, seen) }
            }
        }
        OpCode::CPUI_SUBPIECE => {
            let skip = def.get_in(1).and_then(|v| data.vbank().get(v)).map_or(0, |v| v.get_offset() as int4);
            from(0, offset + skip, seen)
        }
        OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
            let whole = piece_size(0);
            // Within the operand the slice is unchanged. Above it a zero
            // extension is known, and a sign extension needs the sign byte.
            if offset >= whole && def.code() == OpCode::CPUI_INT_ZEXT {
                return size;
            }
            let start = offset.min(whole - 1);
            let set = from(0, start, seen);
            if set == whole - start { size } else { set }
        }
        _ => size,
    };
    set.clamp(0, size)
}

/// Can the INDIRECT creation `ind` become its call's output?  The call's output
/// recovery looks only at the INDIRECT ops right before the call, so a creation
/// with another op between it and the call (the `PIECE` of an argument joined
/// from two registers) is never the call's result, and a function returning it
/// returns a variable nothing assigns.
fn becomes_the_calls_output(data: &Funcdata, ind: crate::context::OpId) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(call) = data
        .obank()
        .get(ind)
        .and_then(|o| o.get_in(1))
        .and_then(|i| data.vbank().get(i))
        .map(|i| crate::context::OpId::from(slotmap::KeyData::from_ffi(i.get_offset())))
        .filter(|&c| data.obank().get(c).is_some())
    else {
        return false;
    };
    let mut at = data.op_previous_op(call);
    while let Some(o) = at {
        if o == ind {
            return true;
        }
        if data.obank().get(o).is_none_or(|op| op.code() != OpCode::CPUI_INDIRECT) {
            return false;
        }
        at = data.op_previous_op(o);
    }
    false
}

/// How much of `node`, a possible result of the call its INDIRECT creation
/// `ind` guards, the callee returns: the least significant bytes of `node` its
/// declared or stated return storage covers, none when that storage misses
/// `node`'s least significant byte (the rest of `xmm0` beside a `float`) or the
/// callee was recovered `void`, and all of it when the callee's return is
/// unknown.
fn returned_by_the_call(data: &Funcdata, ind: &crate::op::PcodeOp, node: &crate::varnode::Varnode) -> int4 {
    let size = node.get_size();
    let Some(fc) = call_of(data, ind) else { return size };
    let proto = fc.proto();
    let (raddr, rsize) = if proto.is_output_locked() {
        let out = proto.get_output();
        if out.get_type().is_some_and(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_VOID) {
            return 0;
        }
        (out.get_address(), out.get_size())
    } else {
        let entry = fc.get_entry_address();
        let Some(k) = entry.get_space().map(|s| (s.get_index(), entry.get_offset())) else { return size };
        match data.kuna_callret_stated(k) {
            Some(stated) => (stated.addr.clone(), stated.size),
            // A function that calls itself returns there what its other paths return.
            None if key(data.get_address()) == Some(k) => return size,
            None if data.kuna_callee_returns(k) == Some(Returns::Void) => return 0,
            None => return size,
        }
    };
    let (a, r) = (node.get_addr(), &raddr);
    if a.get_space().map(|s| s.get_index()) != r.get_space().map(|s| s.get_index()) {
        return size;
    }
    // The RETURN of the callee can read its value where it was computed, and the
    // statement then names a register that passes no result.
    let positional = data.get_func_proto().has_model() && data.get_func_proto().model().output().is_positional();
    if positional && !data.get_func_proto().model().possible_output_param(r, rsize) {
        return size.min(rsize);
    }
    let (off, roff, rend) = (a.get_offset(), r.get_offset(), r.get_offset().wrapping_add(rsize as u64));
    let low = if a.is_big_endian() { off + size as u64 - 1 } else { off };
    if low < roff || low >= rend {
        return 0;
    }
    let covered = if a.is_big_endian() { low + 1 - roff } else { rend - low };
    (covered as int4).min(size)
}

/// The results of `void` callees the value `vn` would be, by callee: a wrapper
/// of such a callee returns nothing until the callee does, and asks for it
/// ([`record`] files these as the wrapper's reads).
fn void_results(data: &Funcdata, vn: crate::context::VarnodeId) -> Vec<((int4, uintb), (Address, int4))> {
    use kuna_num::opcodes::OpCode;
    let mut out = Vec::new();
    let mut stack = vec![vn];
    let mut seen = BTreeSet::new();
    while let Some(v) = stack.pop() {
        if !seen.insert(v) || seen.len() > 256 {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        let Some(def) = node.get_def().and_then(|d| data.obank().get(d)) else { continue };
        match def.code() {
            OpCode::CPUI_INDIRECT if def.is_indirect_creation() => {
                let Some(fc) = call_of(data, def) else { continue };
                let entry = fc.get_entry_address();
                let Some(k) = entry.get_space().map(|s| (s.get_index(), entry.get_offset())) else { continue };
                if !fc.proto().is_output_locked() && data.kuna_callee_returns(k) == Some(Returns::Void) {
                    out.push((k, (node.get_addr().clone(), node.get_size())));
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT | OpCode::CPUI_SUBPIECE => stack.extend(def.get_in(0)),
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_PIECE => stack.extend((0..def.num_input()).filter_map(|k| def.get_in(k))),
            _ => {}
        }
    }
    out
}

/// The call an INDIRECT creation guards.
pub(super) fn call_of<'a>(data: &'a Funcdata, ind: &crate::op::PcodeOp) -> Option<&'a crate::p4_calls::fspec::FuncCallSpecs> {
    let call = ind
        .get_in(1)
        .and_then(|i| data.vbank().get(i))
        .map(|i| crate::context::OpId::from(slotmap::KeyData::from_ffi(i.get_offset())))
        .filter(|&c| data.obank().get(c).is_some())?;
    data.get_call_specs_index(call).map(|i| data.get_call_specs(i))
}

/// Could a parameter arrive in `node`'s storage?  Its entry value is then an
/// argument (`mov rax, rdi` returns one); otherwise it is whatever the caller
/// left there.
pub(super) fn parameter_register(data: &Funcdata, node: &crate::varnode::Varnode) -> bool {
    let proto = data.get_func_proto();
    proto.has_model()
        && proto
            .model()
            .input_opt()
            .is_some_and(|l| l.find_entry(node.get_addr(), node.get_size(), true).is_some())
        || proto.has_model() && crate::p4_calls::kuna_sharedslots::holds_long(proto, node.get_addr(), node.get_size())
}

/// Return the least significant `width` bytes of trial `i` at every live
/// RETURN (a `SUBPIECE` into the narrower register) and shrink the trial to
/// them, when the model returns a value there.
fn narrow(
    data: &mut Funcdata,
    active: &mut crate::fspec::ParamActive,
    i: int4,
    live: &[crate::context::OpId],
    slot: int4,
    width: int4,
) -> bool {
    let (addr, size) = {
        let t = active.get_trial(i);
        (t.get_address().clone(), t.get_size())
    };
    let low = if addr.is_big_endian() { &addr + ((size - width) as i64) } else { addr.clone() };
    // One word of the second register makes a 48-bit value with the first.
    let second = crate::p4_calls::kuna_pairslots::result_registers(data.get_func_proto())
        .is_some_and(|[_, (second, half)]| data.kuna_demanded_return() && low == second && 2 * width == half);
    if !active.test_shrink(i, &low, width)
        || !second && data.get_func_proto().characterize_as_output(&low, width) != crate::fspec::Containment::ContainsJustified
    {
        return false;
    }
    for &r in live {
        let Some((vn, at)) = data.obank().get(r).and_then(|o| Some((o.get_in(slot)?, o.get_addr().clone()))) else {
            return false;
        };
        let op = data.new_op(2, at);
        data.op_set_opcode_code(op, kuna_num::opcodes::OpCode::CPUI_SUBPIECE);
        let Ok(out) = data.new_varnode_out(width, &low, op) else { return false };
        if let Some(v) = data.vbank_mut().get_mut(out) {
            v.set_write_mask();
        }
        data.op_insert_before(op, r);
        let zero = data.new_constant(4, 0);
        let _ = data.op_set_input(op, vn, 0);
        let _ = data.op_set_input(op, zero, 1);
        let _ = data.op_set_input(r, out, slot);
    }
    active.shrink(i, low, width);
    true
}

/// Is the return trial `[addr, addr+size)` on the storage the function's
/// callers read?
pub fn forced(data: &Funcdata, addr: &Address, size: int4) -> bool {
    data.kuna_forced_return().iter().any(|(faddr, fsize)| overlaps(addr, size, faddr, *fsize))
}

/// Is `opmatch` a RETURN whose forced return trial [`score_forced`] is scoring?
/// A caller reads the register after the call, so the value there is the
/// function's result whatever else the function does with it, and
/// `only_op_use` lets it be stored, loaded through, passed on and branched on
/// as well ([`returned_use`]).
pub fn scoring_return(data: &Funcdata, opmatch: crate::context::OpId) -> bool {
    data.kuna_forced_scoring()
        && data.obank().get(opmatch).is_some_and(|o| o.code() == kuna_num::opcodes::OpCode::CPUI_RETURN)
}

/// Is `op`'s use of `vn` one a returned value may also have: a branch on it
/// (`if (r > 7) gj++; return r;`), a store of it or through it (`*p = r;`,
/// `gi = r`, `p->next = 0; return p;`), a load through it (`while (*p == ' ')
/// p++; return p;`), an argument of a call (`memset(p, 0, n); return p;`), a
/// RETURN handing it back in another register (`lea 1(%rax),%edx` leaves
/// `x + 1` in `edx`, which the callers do not read), or an index added to
/// another variable (`p[len - 1]`: what the sum reaches is not the value's own
/// use)? Upstream's `onlyOpUse` refuses all of them, to tell a value passed in
/// a register from a variable that happens to sit there; a caller that reads
/// the register after the call has settled that question.
pub fn returned_use(data: &Funcdata, op: crate::context::OpId, vn: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    data.obank().get(op).is_some_and(|o| match o.code() {
        OpCode::CPUI_CBRANCH
        | OpCode::CPUI_RETURN
        | OpCode::CPUI_STORE
        | OpCode::CPUI_LOAD
        | OpCode::CPUI_CALL
        | OpCode::CPUI_CALLIND => true,
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => (0..2)
            .filter_map(|k| o.get_in(k))
            .filter(|&k| k != vn)
            .filter_map(|k| data.vbank().get(k))
            .any(|k| !k.is_constant()),
        _ => false,
    })
}

#[cfg(test)]
mod tests;
