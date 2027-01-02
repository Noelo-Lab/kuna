//! (kuna) One 64-bit value in two registers that also hold two longs.
//!
//! ccarm passes a `double` in `a1:a0`, or in `a2:a1` where `a0` is taken, and
//! returns one in `a1:a0`. Two longs go in the same registers, so the registers
//! alone say nothing. `double neg(double x) { return -x; }` is a call and a
//! return; it took four words, and the caller lost half of the result.
//!
//! A pair is one value only where something takes it whole:
//!
//! * a call whose callee declares a 64-bit parameter there, or was recovered
//!   with one, gets one argument ([`join_arguments`]);
//! * an input pair that every reader puts together is one parameter
//!   ([`join_inputs`]), and so are the two words of a long;
//! * a result is both registers where a call that returns a pair hands it on
//!   ([`returns_result`]), or where the body sets the second one for nobody
//!   else. A caller that reads the second register after a call takes it from
//!   the result.
//!
//! Anything else stays two longs: storing both halves side by side is what
//! `p[0] = a; p[1] = b;` does too. Whether the 64 bits are a `double` or a small
//! structure is for the type rules.
//!
//! A statement of a recovered list keeps the pair as its two longs, which the
//! rules that bind arguments to registers understand, and names it in
//! [`crate::kuna_protoorder::RecoveredTypes::arguments`].

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::{spacetype, AddrSpaceManager};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::Datatype;
use crate::fspec::{FuncCallSpecs, FuncProto, ParamActive, ParamEntry};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_registerslots::Extension;
use crate::p4_calls::kuna_sharedslots::{self, Shared};

/// How many moves and phis a walk follows.
const MAX_DEPTH: usize = 32;

/// A 64-bit slot of a list, and the longs it is made of.
struct Pair {
    entry: usize,
    address: Address,
    low: Address,
    high: Address,
    half: int4,
}

fn pairs<'a>(proto: &'a FuncProto, entries: &'a [ParamEntry]) -> impl Iterator<Item = Pair> + 'a {
    entries.iter().enumerate().filter_map(|(entry, e)| pair(entry, e)).filter(move |p| {
        [&p.low, &p.high].into_iter().all(|half| {
            kuna_sharedslots::shared(proto).any(|s| 2 * s.half == p.half && s.slot() == *half)
        })
    })
}

fn pair(entry: usize, e: &ParamEntry) -> Option<Pair> {
    let record = e.get_join_record().filter(|r| r.num_pieces() == 2 && !r.is_float_extension())?;
    let (high, low) = (record.get_piece(0), record.get_piece(1));
    (high.size == low.size).then(|| Pair {
        entry,
        address: record.get_unified().get_addr(),
        low: low.get_addr(),
        high: high.get_addr(),
        half: low.size as int4,
    })
}

fn input_pairs(proto: &FuncProto) -> impl Iterator<Item = Pair> + '_ {
    proto.has_model().then(|| proto.model().input_opt()).flatten()
        .filter(|list| list.is_positional())
        .into_iter()
        .flat_map(move |list| pairs(proto, list.get_entry()))
}

fn input_pair(proto: &FuncProto, addr: &Address, size: int4) -> Option<Pair> {
    if addr.get_space()?.get_type() != spacetype::IPTR_JOIN {
        return None;
    }
    input_pairs(proto).find(|p| p.address == *addr && 2 * p.half == size)
}

fn output_pair(proto: &FuncProto) -> Option<Pair> {
    let list = proto.has_model().then(|| proto.model().output_list()).flatten().filter(|list| list.is_positional())?;
    pairs(proto, list.get_entry()).next()
}

/// Are values of these sizes, high and low, the registers of a 64-bit value? An
/// upper word that is zero stays one: a target with such pairs has no integer of
/// the size that is left without it.
pub(crate) fn is_pair_value(data: &Funcdata, sizes: [int4; 2]) -> bool {
    output_pair(data.get_func_proto()).is_some_and(|p| sizes == [p.half; 2])
}

/// Is `addr` where `proto` returns a 64-bit value?
pub(crate) fn is_result_pair(proto: &FuncProto, addr: &Address) -> bool {
    output_pair(proto).is_some_and(|p| addr == &p.address)
}

/// The second register of a 64-bit result whose first long is `[addr, addr+size)`.
pub(crate) fn beside_first(proto: &FuncProto, addr: &Address, size: int4) -> Option<Address> {
    output_pair(proto).filter(|p| addr == &p.low && size == p.half).map(|p| p.high)
}

/// What `storage` is of the two registers in `pair` that a 64-bit result comes in.
pub(crate) enum ResultPart {
    /// This many bytes from the low end of the first register.
    First(int4),
    /// This many bytes from the low end of the second register.
    Second(int4),
    /// Above what the register returns, like the guard byte of an accumulator.
    Beside,
    /// Another register.
    Other,
}

pub(crate) fn result_part(pair: &[(Address, int4); 2], (addr, size): &(Address, int4)) -> ResultPart {
    let index = |a: &Address| a.get_space().map(|space| space.get_index());
    let [first, second] = pair;
    if index(addr) != index(&first.0) || index(addr) != index(&second.0) {
        return ResultPart::Other;
    }
    let (at, low, high) = (addr.get_offset(), first.0.get_offset(), second.0.get_offset());
    // The registers lie one after the other, with the same distance to the next.
    let Some(stride) = high.checked_sub(low) else { return ResultPart::Other };
    match at {
        _ if at == low => ResultPart::First((*size).min(first.1)),
        _ if at == high => ResultPart::Second((*size).min(second.1)),
        _ if at > low && at < high + stride => ResultPart::Beside,
        _ => ResultPart::Other,
    }
}

/// The two registers that a 64-bit result comes in, the low one first.
pub(crate) fn result_registers(proto: &FuncProto) -> Option<[(Address, int4); 2]> {
    output_pair(proto).map(|p| [(p.low, p.half), (p.high, p.half)])
}

/// The registers of a pair stated in the join space, the low one first.
fn halves(manage: &AddrSpaceManager, addr: &Address, size: int4) -> Option<[(Address, int4); 2]> {
    pieces_of(manage, addr, size).filter(|[(_, l), (_, h)]| l == h)
}

fn pieces_of(manage: &AddrSpaceManager, addr: &Address, size: int4) -> Option<[(Address, int4); 2]> {
    if addr.get_space()?.get_type() != spacetype::IPTR_JOIN {
        return None;
    }
    let record = manage.find_join(addr.get_offset()).ok()?;
    let (high, low) = (record.num_pieces() == 2).then(|| (record.get_piece(0), record.get_piece(1)))?;
    (!record.is_float_extension() && high.size + low.size == size as u32)
        .then(|| [(low.get_addr(), low.size as int4), (high.get_addr(), high.size as int4)])
}

/// The registers an input pair of the finished function `data` arrives in.
pub(crate) fn registers(data: &Funcdata, vn: VarnodeId) -> Option<[(Address, int4); 2]> {
    let v = data.vbank().get(vn).filter(|v| v.is_input())?;
    let p = input_pair(data.get_func_proto(), v.get_addr(), v.get_size())?;
    Some([(p.low, p.half), (p.high, p.half)])
}

/// Is `vn` an input pair? The model finds no slot for its address.
pub(crate) fn is_pair_input(data: &Funcdata, vn: VarnodeId) -> bool {
    registers(data, vn).is_some()
}

/// Take the trials of the input pairs, which cover the longs in their registers.
pub(crate) fn take_own(data: &Funcdata, active: &mut ParamActive) {
    for pair in input_pairs(data.get_func_proto()) {
        for i in 0..active.get_num_trials() {
            let t = active.get_trial_mut(i);
            if t.get_address() == &pair.address && t.get_size() == 2 * pair.half {
                t.set_entry(Some(pair.entry), 0);
                t.mark_used();
            }
        }
    }
}

/// Does a used trial of `active` hold the shared register `s` as half of a pair?
pub(crate) fn covers(manage: &AddrSpaceManager, active: &ParamActive, s: &Shared) -> bool {
    (0..active.get_num_trials()).map(|i| active.get_trial(i)).any(|t| {
        t.is_used() && halves(manage, t.get_address(), t.get_size()).is_some_and(|h| h.iter().any(|(a, _)| a == &s.slot()))
    })
}

/// A statement's inputs with each pair as its two longs, and the list as it was
/// recovered where that differs.
#[allow(clippy::type_complexity)]
pub(crate) fn state(
    proto: &FuncProto,
    inputs: Vec<(Address, int4, Rc<Datatype>)>,
    long: impl Fn(int4) -> Option<Rc<Datatype>>,
) -> (Vec<(Address, int4, Rc<Datatype>)>, Vec<(Address, int4, Rc<Datatype>)>) {
    let mut split = Vec::new();
    for (i, (addr, size, ty)) in inputs.iter().enumerate() {
        let pair = input_pair(proto, addr, *size).and_then(|p| Some((long(p.half)?, p)));
        if let Some((part, p)) = pair {
            if split.is_empty() {
                split.reserve(inputs.len() + 1);
                split.extend_from_slice(&inputs[..i]);
            }
            split.push((p.low, p.half, Rc::clone(&part)));
            split.push((p.high, p.half, part));
        } else if !split.is_empty() {
            split.push((addr.clone(), *size, Rc::clone(ty)));
        }
    }
    if split.is_empty() { (inputs, Vec::new()) } else { (split, inputs) }
}

/// Join the inputs that every reader puts together: the words of a long, then
/// the longs of a pair. Returns how many became one.
pub(crate) fn join_inputs(data: &mut Funcdata) -> int4 {
    if data.get_func_proto().is_input_locked() || data.bblocks_get_size() == 0 {
        return 0;
    }
    let slots = kuna_sharedslots::shared(data.get_func_proto());
    let longs = slots.map(|s| (s.halves[0].1.clone(), s.halves[1].1.clone(), s.half, s.slot()));
    let pairs = input_pairs(data.get_func_proto()).map(|p| (p.low, p.high, p.half, p.address));
    let wanted: Vec<_> = longs.chain(pairs).collect();
    let mut count = 0;
    for (low, high, half, whole) in wanted {
        let find = |data: &Funcdata, at: &Address| data.vbank().find_input(half, at).filter(|&v| free_to_join(data, v));
        let (Some(l), Some(h)) = (find(data, &low), find(data, &high)) else { continue };
        if !are_one_value(data, h, l) {
            continue;
        }
        match replace_inputs(data, [l, h], half, &whole) {
            Ok(()) => count += 1,
            Err(e) => data.warning_header(&format!("Argument registers not joined: {}", e.explain())),
        }
    }
    count
}

fn free_to_join(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).is_some_and(|v| !v.is_type_lock() && !v.is_addr_tied() && !v.is_persist() && !v.has_no_descend())
}

/// Does every reader of `high` and of `low` read both, in place, as one value,
/// and does one of them put the two together?
fn are_one_value(data: &Funcdata, high: VarnodeId, low: VarnodeId) -> bool {
    let mut walk = Together::default();
    walk.holds(data, high, low) && walk.joins > 0
}

/// The search for the readers of two halves.
#[derive(Default)]
struct Together {
    /// The halves taken to belong together on the way here. A loop comes back to
    /// one of them.
    seen: Vec<(VarnodeId, VarnodeId)>,
    /// How many `PIECE`s join two of them.
    joins: usize,
    steps: usize,
}

impl Together {
    /// What a failed attempt took for granted proves nothing about the next one.
    fn holds(&mut self, data: &Funcdata, high: VarnodeId, low: VarnodeId) -> bool {
        if self.seen.contains(&(high, low)) {
            return true;
        }
        self.steps += 1;
        if self.steps > 4 * MAX_DEPTH || self.seen.len() >= MAX_DEPTH {
            return false;
        }
        let before = (self.seen.len(), self.joins);
        self.seen.push((high, low));
        let holds = self.readers_hold(data, high, low);
        if !holds {
            self.seen.truncate(before.0);
            self.joins = before.1;
        }
        holds
    }

    fn readers_hold(&mut self, data: &Funcdata, high: VarnodeId, low: VarnodeId) -> bool {
        let readers = |vn: VarnodeId| {
            let mut ops: Vec<OpId> = data.vbank().get(vn).map_or_else(Vec::new, |v| v.descend_iter().collect());
            ops.sort_unstable();
            ops.dedup();
            ops
        };
        let (mut above, below) = (readers(high), readers(low));
        for op in &below {
            let Some(o) = data.obank().get(*op) else { return false };
            if o.code() == OpCode::CPUI_PIECE {
                if o.get_in(0) != Some(high) || o.get_in(1) != Some(low) {
                    return false;
                }
                // `split_inputs` puts the pieces back together, extends to
                // the physical register, then reads each half separately.
                let Some(joined) = o.get_out() else { return false };
                let whole = data.lone_descend(joined).and_then(|op| data.obank().get(op))
                    .filter(|o| matches!(o.code(), OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT))
                    .and_then(|o| o.get_out()).unwrap_or(joined);
                let Some(half) = data.vbank().get(low).map(|v| v.get_size()) else { return false };
                if kuna_sharedslots::read_by_halves(data, half, whole, 0) {
                    return false;
                }
                above.retain(|x| x != op);
                self.joins += 1;
                continue;
            }
            if !matches!(o.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_COPY) {
                return false;
            }
            // The other half takes the same path in the same block.
            let twin = above.iter().copied().find(|&x| {
                let same_path = data.obank().get(x).filter(|p| {
                    p.code() == o.code()
                        && p.get_parent() == o.get_parent()
                        && p.num_input() == o.num_input()
                        && (0..o.num_input()).all(|i| (o.get_in(i) == Some(low)) == (p.get_in(i) == Some(high)))
                });
                let outs = same_path.and_then(|p| p.get_out()).zip(o.get_out());
                outs.is_some_and(|(h, l)| self.holds(data, h, l))
            });
            let Some(twin) = twin else { return false };
            above.retain(|&x| x != twin);
        }
        above.is_empty() && !below.is_empty()
    }
}

/// Replace two inputs by the one at `whole` that they are the halves of.
fn replace_inputs(data: &mut Funcdata, parts: [VarnodeId; 2], half: int4, whole: &Address) -> KunaResult<()> {
    let entry = data.bblocks_get_block(0);
    let start = data.bblocks_block_start(entry);
    let mut cuts = Vec::new();
    for (vn, at) in parts.into_iter().zip([0, half]) {
        let cut = data.new_op(2, start.clone());
        data.op_set_opcode_code(cut, OpCode::CPUI_SUBPIECE);
        let out = data.new_unique_out(half, cut)?;
        let at = data.new_constant(4, at as u64);
        data.op_set_input(cut, at, 1)?;
        data.total_replace(vn, out)?;
        data.delete_varnode(vn)?;
        cuts.push(cut);
    }
    let input = data.new_varnode(2 * half, whole, None);
    let input = data.set_input_varnode(input)?;
    for cut in cuts {
        data.op_set_input(cut, input, 0)?;
        data.op_insert_begin(cut, entry);
    }
    Ok(())
}

/// Give each call whose callee was recovered with a pair one argument for it.
/// Runs once the call has its arguments, which the statement bound as two longs.
/// Returns how many arguments were joined.
pub(crate) fn join_arguments(data: &mut Funcdata) -> int4 {
    let mut count = 0;
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if fc.is_input_locked() || fc.is_input_active() {
            continue;
        }
        let Some(stated) = data.kuna_protoorder_types(fc.get_entry_address()).filter(|t| !t.arguments.is_empty()) else {
            continue;
        };
        let wanted: Vec<_> = stated.arguments.iter().filter_map(|(a, n, _)| input_pair(fc.proto(), a, *n)).collect();
        if wanted.is_empty() {
            continue;
        }
        let (op, mut storage) = (fc.get_op(), fc.final_input_storage().to_vec());
        for pair in wanted {
            let (address, size) = (pair.address, 2 * pair.half);
            let (low, high) = ((pair.low, pair.half), (pair.high, pair.half));
            let at = |part: &(Address, int4)| storage.iter().position(|s| s == part);
            let (Some(l), Some(h)) = (at(&low), at(&high)) else { continue };
            let slot = |k: usize| data.obank().get(op).and_then(|o| o.get_in(k as int4 + 1));
            let (Some(lv), Some(hv)) = (slot(l), slot(h)) else { continue };
            if join_argument(data, op, (l as int4 + 1, lv), (h as int4 + 1, hv), size).is_err() {
                continue;
            }
            storage[l] = (address, size);
            storage.remove(h);
            count += 1;
        }
        data.get_call_specs_mut(i).set_final_input_storage(storage);
    }
    count
}

fn join_argument(
    data: &mut Funcdata,
    call: OpId,
    (slot, low): (int4, VarnodeId),
    (high_slot, high): (int4, VarnodeId),
    size: int4,
) -> KunaResult<()> {
    let pc = data.obank().get(call).expect("call with arguments").get_addr().clone();
    let piece = data.new_op(2, pc);
    data.op_set_opcode_code(piece, OpCode::CPUI_PIECE);
    let whole = data.new_unique_out(size, piece)?;
    data.op_set_input(piece, high, 0)?;
    data.op_set_input(piece, low, 1)?;
    data.op_insert_before(piece, call);
    data.op_set_input(call, whole, slot)?;
    data.op_remove_input(call, high_slot);
    Ok(())
}

/// The second register of the result pair where `[addr, addr+size)` is that
/// register with its guard bits. The model finds no result in that range.
pub(crate) fn second_result(proto: &FuncProto, addr: &Address, size: int4) -> Option<Extension> {
    let pair = output_pair(proto)?;
    let slot = kuna_sharedslots::shared(proto).find(|s| s.slot() == pair.high)?;
    (addr == &pair.high && size == slot.register_size()).then_some(slot.extension)
}

/// The same for the result of the call `fc`, unless its callee was recovered
/// without a 64-bit result.
pub(crate) fn second_call_result(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<Extension> {
    let pair = output_pair(fc.proto())?;
    let high = match stated_result(data, fc, &pair) {
        ResultStorage::Unknown => return second_result(fc.proto(), addr, size),
        ResultStorage::Scalar | ResultStorage::FirstRegister => return None,
        ResultStorage::Pair(_, n) => n - pair.half,
    };
    let slot = kuna_sharedslots::shared(fc.proto()).find(|s| s.slot() == pair.high)?;
    if addr != &pair.high || size <= high || size > slot.register_size() {
        return None;
    }
    if high == pair.half {
        return (size == slot.register_size()).then_some(slot.extension);
    }
    Some(slot.extension.partial_result(high, size))
}

enum ResultStorage {
    Unknown,
    Scalar,
    FirstRegister,
    Pair(Address, int4),
}

fn short_pair(data: &Funcdata, proto: &FuncProto, pair: &Pair, addr: &Address, size: int4) -> bool {
    let entry = &proto.model().output().get_entry()[pair.entry];
    size >= entry.get_min_size() && size > pair.half && size < 2 * pair.half
        && pieces_of(data.get_arch().manage(), addr, size).is_some_and(|[(low, n), (high, _)]| {
            low == pair.low && high == pair.high && n == pair.half
        })
}

/// A chain of word trials can span two result registers. Its offsets count
/// bytes of the object, not the physical gap between those registers.
pub(super) fn word_result(data: &Funcdata, active: &ParamActive, count: int4, size: int4) -> Option<Address> {
    let proto = data.get_func_proto();
    let pair = output_pair(proto)?;
    if size <= pair.half || size > 2 * pair.half {
        return None;
    }
    let mut offset = 0;
    for i in 0..count {
        let t = active.get_trial(i);
        let (at, start) = if offset < pair.half { (&pair.low, 0) } else { (&pair.high, pair.half) };
        if t.get_entry() != Some(pair.entry) || t.get_offset() != offset
            || t.get_address() != &(at + i64::from(offset - start))
            || offset + t.get_size() > start + pair.half
        {
            return None;
        }
        offset += t.get_size();
    }
    if offset != size {
        return None;
    }
    let entry = &proto.model().output().get_entry()[pair.entry];
    entry.get_addr_by_slot(&mut 0, size, 1, data.get_arch().manage()).ok().filter(Address::is_join)
}

/// A partial second register is part of the declared return object even when
/// the caller uses only the first register.
pub(crate) fn is_short_result(data: &Funcdata, proto: &FuncProto, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    v.get_space().get_type() == spacetype::IPTR_JOIN
        && output_pair(proto).is_some_and(|pair| short_pair(data, proto, &pair, v.get_addr(), v.get_size()))
}

/// Is `vn` the whole pair that the callee of `fc` was recovered to return? Both
/// sizes are structures in C. The call keeps the declared one, and a reader of
/// fewer bytes cuts them from it.
pub(crate) fn is_recovered_pair(data: &Funcdata, fc: &FuncCallSpecs, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn).filter(|v| v.get_space().get_type() == spacetype::IPTR_JOIN) else { return false };
    output_pair(fc.proto()).is_some_and(|pair| {
        short_pair(data, fc.proto(), &pair, v.get_addr(), v.get_size())
            || (v.get_size() == pair.half * 2 && v.get_addr() == &pair.address
                && matches!(stated_result(data, fc, &pair), ResultStorage::Pair(_, size) if size == v.get_size()))
    })
}

fn stated_result(data: &Funcdata, fc: &FuncCallSpecs, pair: &Pair) -> ResultStorage {
    let Some(stated) = data.kuna_protoorder_types(fc.get_entry_address()) else { return ResultStorage::Unknown };
    let returned = stated.output.as_ref().map(|(a, n, _)| (a, *n)).or(stated.result.as_ref().map(|(a, n)| (a, *n)));
    if let Some((addr, size)) = returned {
        if !stated.cut_short && size == pair.half && addr == &pair.low {
            return ResultStorage::FirstRegister;
        }
        if (size == pair.half * 2 && addr == &pair.address) || short_pair(data, fc.proto(), pair, addr, size) {
            return ResultStorage::Pair(addr.clone(), size);
        }
    }
    // A body cut short proves nothing by what it does not show.
    if stated.cut_short { ResultStorage::Unknown } else { ResultStorage::Scalar }
}

/// Is the trial at `addr`, held by `vn`, the second register of a result that
/// the caller only leaves where it is? A leftover looks the same, so it takes a
/// callee that states the pair.
pub(crate) fn leftover_result(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, vn: VarnodeId) -> bool {
    output_pair(fc.proto()).is_some_and(|p| {
        addr == &p.high
            && !matches!(stated_result(data, fc, &p), ResultStorage::Pair(..))
            && !crate::p4_calls::kuna_callretpair::read_by_the_function(data, [vn])
            && !moved_into(data, vn, &p.low, p.half)
    })
}

/// Does the function move `vn` into the register `[addr, addr+size)`?
fn moved_into(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let mut seen = vec![vn];
    let mut next = 0;
    while let Some(&v) = seen.get(next).filter(|_| next < MAX_DEPTH) {
        next += 1;
        for o in data.vbank().get(v).into_iter().flat_map(|v| v.descend_iter()).filter_map(|op| data.obank().get(op)) {
            if !matches!(
                o.code(),
                OpCode::CPUI_COPY
                    | OpCode::CPUI_SUBPIECE
                    | OpCode::CPUI_PIECE
                    | OpCode::CPUI_MULTIEQUAL
                    | OpCode::CPUI_INDIRECT
            ) {
                continue;
            }
            let Some(out) = o.get_out().filter(|out| !seen.contains(out)) else { continue };
            if data.vbank().get(out).is_some_and(|p| p.get_addr().overlap(0, addr, size) >= 0) {
                return true;
            }
            seen.push(out);
        }
    }
    false
}

/// Give the call `fc` the long or the pair that the pieces its caller reads are
/// cut from: heritage can split a register that is also an argument into words,
/// and a callee that returns a pair returns all of it. Returns `false` where the
/// model's own rules do.
pub(crate) fn build_result(fc: &mut FuncCallSpecs, data: &mut Funcdata, trialvn: &[Option<VarnodeId>]) -> bool {
    let Some(pair) = output_pair(fc.proto()) else { return false };
    let storage = stated_result(data, fc, &pair);
    let low_register = matches!(storage, ResultStorage::FirstRegister);
    let result = match storage {
        ResultStorage::Pair(addr, size) => Some((addr, size)),
        _ => None,
    };
    let stated = result.is_some();
    let extent = result.as_ref().map_or(2 * pair.half, |r| r.1);
    let at = |addr: &Address, size: int4| {
        [(&pair.low, 0), (&pair.high, pair.half)].into_iter().find_map(|(half, base)| {
            let off = addr.overlap(0, half, pair.half);
            (off >= 0 && off + size <= pair.half && base + off + size <= extent).then_some(base + off)
        })
    };
    let active = fc.get_active_output();
    let mut pieces = Vec::new();
    let mut upper_word = None;
    for i in 0..active.get_num_trials() {
        let t = active.get_trial(i);
        let vn = trialvn.get((t.get_slot() - 1) as usize).copied().flatten();
        // The model refuses the upper register alone, though the caller reads it.
        if let (true, Some(vn), Some(off)) = (stated || t.is_used(), vn, at(t.get_address(), t.get_size())) {
            pieces.push((vn, off, t.get_size()));
        } else if low_register && 2 * t.get_size() == pair.half && at(t.get_address(), t.get_size()) == Some(t.get_size()) {
            // The upper word alone cannot start a result under the model.
            upper_word = vn.map(|v| (v, t.get_size(), t.get_size()));
        }
    }
    let whole_pair = stated || pieces.iter().any(|&(_, off, _)| off >= pair.half);
    let plain = pieces.iter().all(|&(_, _, size)| size == pair.half);
    if pieces.is_empty() {
        let Some(word) = upper_word else { return false };
        pieces.push(word);
    } else if !stated && (plain || pieces.len() < 2) {
        return false;
    }
    let (address, size) = if whole_pair { (result.as_ref().map_or(&pair.address, |r| &r.0), extent) } else { (&pair.low, pair.half) };
    let call = fc.get_op();
    let Some(pc) = data.obank().get(call).map(|o| o.get_addr().clone()) else { return false };
    let Ok(whole) = data.new_varnode_out(size, address, call) else { return false };
    // The registers it is made of are heritaged already.
    if let Some(v) = data.vbank_mut().get_mut(whole) {
        v.set_write_mask();
    }
    for (piece, off, _) in pieces {
        let held = data.vbank().get(piece).and_then(|v| v.get_def());
        let cut = data.new_op(2, pc.clone());
        data.op_set_opcode_code(cut, OpCode::CPUI_SUBPIECE);
        let off = data.new_constant(4, off as u64);
        let _ = data.op_set_input(cut, whole, 0);
        let _ = data.op_set_input(cut, off, 1);
        let _ = data.op_set_output(cut, piece);
        data.op_insert_after(cut, call);
        if let Some(held) = held {
            data.op_destroy(held);
        }
    }
    true
}

/// Bytes `[off, off+size)` of a value that end up `to` bytes into what a RETURN
/// reads.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Bytes {
    vn: VarnodeId,
    off: int4,
    size: int4,
    to: int4,
}

/// Where the bytes of a result came from. Different predecessors can supply
/// different evidence: an unknown call does not erase an untouched input.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Pair(OpId),
    Paths(usize, u8),
    Loop,
    Input,
    Other,
    Conflict,
    Unknown,
}

impl Source {
    const INPUT: u8 = 1;
    const CONFLICT: u8 = 2;
    const WRITTEN: u8 = 4;
    const FORWARDED: u8 = 8;
    const UNKNOWN: u8 = 16;

    fn evidence(self) -> u8 {
        match self {
            Self::Pair(_) => Self::FORWARDED,
            Self::Paths(_, evidence) => evidence,
            Self::Loop => 0,
            Self::Input => Self::INPUT,
            Self::Conflict => Self::CONFLICT,
            Self::Other => Self::WRITTEN,
            Self::Unknown => Self::UNKNOWN,
        }
    }

    fn from_pair(self) -> bool {
        self.evidence() & (Self::FORWARDED | Self::UNKNOWN) == Self::FORWARDED
    }

    fn untouched(self) -> bool {
        let e = self.evidence();
        e & (Self::INPUT | Self::CONFLICT) != 0 && e & (Self::WRITTEN | Self::FORWARDED) == 0
    }

    fn incompatible(self) -> bool {
        self.evidence() & (Self::CONFLICT | Self::WRITTEN | Self::FORWARDED | Self::UNKNOWN) == Self::CONFLICT
    }
}

/// The walk back from what a RETURN reads at `at`.
struct Origin<'a> {
    data: &'a Funcdata,
    at: &'a Address,
    /// What was found for the bytes met so far; a back edge supplies no evidence.
    seen: Vec<(Bytes, Source)>,
    /// A mixed source, indexed by predecessor of its PHI.
    paths: Vec<(OpId, Vec<Source>)>,
    remaining: usize,
    /// The registers it has from calls.
    results: Vec<VarnodeId>,
}

impl<'a> Origin<'a> {
    fn new(data: &'a Funcdata, at: &'a Address) -> Self {
        Origin {
            data, at, seen: Vec::new(), paths: Vec::new(), remaining: 4 * MAX_DEPTH,
            results: Vec::new(),
        }
    }

    /// Is `[addr, addr+size)` the place of the bytes `b` in the result?
    fn in_place(&self, addr: &Address, b: Bytes) -> bool {
        *addr == self.at + b.to as i64
    }

    /// `None` where the way back is too long or leaves what the walk knows.
    fn of(&mut self, b: Bytes) -> Option<Source> {
        if let Some((_, from)) = self.seen.iter().find(|(known, _)| *known == b) {
            return Some(*from);
        }
        if self.seen.len() >= MAX_DEPTH {
            return None;
        }
        let index = self.seen.len();
        self.seen.push((b, Source::Loop));
        let from = self.step(b)?;
        self.seen[index].1 = from;
        Some(from)
    }

    /// Retain the association with a predecessor until all the pieces of a
    /// result have been checked. Uniform PHIs do not need a path record.
    fn edges(
        &mut self,
        op: OpId,
        count: int4,
        mut incoming: impl FnMut(&mut Self, int4) -> Option<Source>,
    ) -> Option<Source> {
        if count == 0 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(count as usize)?;
        let first = incoming(self, 0)?;
        let mut choices = Vec::new();
        for i in 1..count {
            let next = incoming(self, i)?;
            if next == first && choices.is_empty() {
                continue;
            }
            if choices.is_empty() {
                choices.resize(i as usize, first);
            }
            choices.push(next);
        }
        if choices.is_empty() {
            return Some(first);
        }
        let evidence = choices.iter().fold(0, |e, s| e | s.evidence());
        let index = self.paths.len();
        self.paths.push((op, choices));
        Some(Source::Paths(index, evidence))
    }

    /// Match two slices on the same incoming edge. Only PHIs in the same
    /// block share edge numbers. At a later merge the earlier PHI holds on
    /// all edges; expand the later one first.
    fn together(&mut self, low: Source, high: Source) -> Option<Source> {
        use Source::*;
        let (paths, zip) = match (low, high) {
            (Unknown, _) | (_, Unknown) => return Some(Unknown),
            (Loop, _) | (_, Loop) => return Some(Loop),
            (Pair(a), Pair(b)) => return Some(if a == b { low } else { Conflict }),
            (Paths(a, _), Paths(b, _)) => {
                if a == b {
                    return Some(low);
                }
                let block = |i: usize| self.data.obank().get(self.paths[i].0)?.get_parent();
                let (left, right) = (block(a)?, block(b)?);
                let graph = self.data.bblocks_ref();
                if left == right {
                    if self.paths[a].1.len() != self.paths[b].1.len() {
                        return None;
                    }
                    (a, true)
                } else if graph.dominates(left, Some(right)) {
                    (b, false)
                } else if graph.dominates(right, Some(left)) {
                    (a, false)
                } else {
                    return None;
                }
            }
            (Paths(i, _), _) | (_, Paths(i, _)) => (i, false),
            (Conflict, _) | (_, Conflict) | (Pair(_), Input) | (Input, Pair(_)) => return Some(Conflict),
            (Input, _) | (_, Input) => return Some(Input),
            (Other, _) | (_, Other) => return Some(Other),
        };
        let (op, inputs) = &self.paths[paths];
        self.edges(*op, inputs.len() as int4, |this, slot| {
            let on_edge = |from| match from {
                Paths(i, _) if zip || i == paths => this.paths[i].1[slot as usize],
                _ => from,
            };
            this.together(on_edge(low), on_edge(high))
        })
    }

    /// Add the calls that `from` can be handed on from.
    fn forwarded(&self, from: Source, calls: &mut Vec<OpId>) {
        let mut work = vec![from];
        let mut seen = vec![false; self.paths.len()];
        while let Some(from) = work.pop() {
            match from {
                Source::Pair(call) if !calls.contains(&call) => calls.push(call),
                Source::Paths(i, _) if !std::mem::replace(&mut seen[i], true) => work.extend(&self.paths[i].1),
                _ => {}
            }
        }
    }

    fn step(&mut self, b: Bytes) -> Option<Source> {
        let data = self.data;
        let value = data.vbank().get(b.vn)?;
        let Some(o) = value.get_def().and_then(|def| data.obank().get(def)) else {
            let kept = value.is_input() && self.in_place(&(value.get_addr() + b.off as i64), b);
            return Some(if kept { Source::Input } else { Source::Other });
        };
        match o.code() {
            OpCode::CPUI_COPY => self.of(Bytes { vn: o.get_in(0)?, ..b }),
            OpCode::CPUI_INDIRECT if !o.is_indirect_creation() => self.of(Bytes { vn: o.get_in(0)?, ..b }),
            OpCode::CPUI_SUBPIECE => {
                let cut = data.vbank().get(o.get_in(1)?).filter(|c| c.is_constant())?.get_offset() as int4;
                self.of(Bytes { vn: o.get_in(0)?, off: b.off + cut, ..b })
            }
            OpCode::CPUI_PIECE => {
                let (high, low) = (o.get_in(0)?, o.get_in(1)?);
                let below = data.vbank().get(low)?.get_size();
                let lower = (below - b.off).clamp(0, b.size);
                let low = Bytes { vn: low, size: lower, ..b };
                let high = Bytes { vn: high, off: b.off + lower - below, size: b.size - lower, to: b.to + lower };
                match (low.size > 0, high.size > 0) {
                    (true, false) => self.of(low),
                    (false, _) => self.of(high),
                    (true, true) => {
                        let (lo, hi) = (self.of(low)?, self.of(high)?);
                        self.together(lo, hi)
                    }
                }
            }
            OpCode::CPUI_MULTIEQUAL => self.edges(value.get_def()?, o.num_input(), |this, slot| {
                this.of(Bytes { vn: o.get_in(slot)?, ..b })
            }),
            OpCode::CPUI_INDIRECT => {
                let effect = o.get_in(1).and_then(|e| data.vbank().get(e))?;
                let call = OpId::from(slotmap::KeyData::from_ffi(effect.get_offset()));
                let index = data.get_call_specs_index(call)?;
                self.results.push(b.vn);
                let fc = data.get_call_specs(index);
                let Some(pair) = output_pair(fc.proto()) else { return Some(Source::Unknown) };
                let ResultStorage::Pair(_, extent) = stated_result(data, fc, &pair) else { return Some(Source::Unknown) };
                let at = value.get_addr() + b.off as i64;
                let inside = [(&pair.low, pair.half), (&pair.high, extent - pair.half)].iter().any(|(a, n)| {
                    let off = at.overlap(0, a, *n);
                    off >= 0 && off + b.size <= *n
                });
                Some(if inside && self.in_place(&at, b) { Source::Pair(call) } else { Source::Other })
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                self.results.push(b.vn);
                let parts = pieces_of(data.get_arch().manage(), value.get_addr(), value.get_size());
                let from_pair = parts.is_some_and(|[(low, half), (high, _)]| {
                    if b.off < half {
                        b.off + b.size <= half && self.in_place(&(&low + b.off as i64), b)
                    } else {
                        self.in_place(&(&high + (b.off - half) as i64), b)
                    }
                });
                Some(if from_pair { Source::Pair(value.get_def()?) } else { Source::Other })
            }
            _ => Some(Source::Other),
        }
    }
}

fn whole(vn: VarnodeId, size: int4) -> Bytes {
    Bytes { vn, off: 0, size, to: 0 }
}

/// The source to score for the trial `vn`. An input left in the upper
/// register is no result. An idempotent test (`a1 |= a1`) may set flags,
/// but does not hide earlier readers of the value from ancestor scoring.
pub(crate) fn trial_source(data: &Funcdata, vn: VarnodeId, addr: &Address) -> Option<VarnodeId> {
    let Some(pair) = output_pair(data.get_func_proto()).filter(|p| addr.overlap(0, &p.high, p.half) >= 0) else {
        return Some(vn);
    };
    let size = data.vbank().get(vn)?.get_size();
    let source = if addr == &pair.high && size == pair.half {
        before_test(data, vn, addr).unwrap_or(vn)
    } else {
        vn
    };
    let mut origin = Origin::new(data, addr);
    (!origin.of(whole(source, size)).is_some_and(Source::untouched)).then_some(source)
}

/// Look through the low slice read at RETURN and the copies of the issue.
/// Both operands must come from the very same version of this register.
fn before_test(data: &Funcdata, mut vn: VarnodeId, addr: &Address) -> Option<VarnodeId> {
    let cut = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    if cut.code() == OpCode::CPUI_SUBPIECE && data.vbank().get(cut.get_in(1)?)?.get_offset() == 0 {
        vn = cut.get_in(0)?;
    }
    let issue = data.obank().get(data.vbank().get(vn)?.get_def()?)?.get_addr();
    for _ in 0..MAX_DEPTH {
        let o = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        if o.get_addr() != issue {
            return None;
        }
        match o.code() {
            OpCode::CPUI_COPY => vn = o.get_in(0)?,
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR => {
                let register = |mut v| {
                    for _ in 0..MAX_DEPTH {
                        let value = data.vbank().get(v)?;
                        if value.get_addr() == addr {
                            return Some(v);
                        }
                        let copy = data.obank().get(value.get_def()?)?;
                        if copy.code() != OpCode::CPUI_COPY || copy.get_addr() != o.get_addr() {
                            return None;
                        }
                        v = copy.get_in(0)?;
                    }
                    None
                };
                let original = register(o.get_in(0)?)?;
                return (register(o.get_in(1)?)? == original).then_some(original);
            }
            _ => return None,
        }
    }
    None
}

/// Does a RETURN that reads `vn` as `[addr, addr+size)` hand on that part of a
/// pair which a call returned, and does nothing else use the call's? Other paths
/// can bring other values.
pub(crate) fn returns_result(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let Some(pair) = output_pair(data.get_func_proto()) else { return false };
    if ![&pair.low, &pair.high].iter().any(|h| (0..=pair.half - size).contains(&addr.overlap(0, h, pair.half))) {
        return false;
    }
    let mut origin = Origin::new(data, addr);
    if !origin.of(whole(vn, size)).is_some_and(Source::from_pair) {
        return false;
    }
    // A half that goes to the other's register is picked out of the result.
    let other = if addr.overlap(0, &pair.low, pair.half) >= 0 { &pair.high } else { &pair.low };
    !origin.results.iter().any(|&v| {
        data.vbank().get(v).is_some_and(|r| r.get_size() <= pair.half) && moved_into(data, v, other, pair.half)
    }) && only_returned(data, origin.results)
}

/// Do the readers of `values` only move them, up to a RETURN?
fn only_returned(data: &Funcdata, mut values: Vec<VarnodeId>) -> bool {
    let mut next = 0;
    while let Some(&v) = values.get(next) {
        next += 1;
        if next > 4 * MAX_DEPTH {
            return false;
        }
        for op in data.vbank().get(v).into_iter().flat_map(|v| v.descend_iter()) {
            let Some(o) = data.obank().get(op) else { return false };
            match o.code() {
                OpCode::CPUI_RETURN => {}
                OpCode::CPUI_COPY
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_PIECE
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT => {
                    if let Some(out) = o.get_out().filter(|out| !values.contains(out)) {
                        values.push(out);
                    }
                }
                _ => return false,
            }
        }
    }
    true
}

/// Heritage can read the whole second register at return, including the
/// clobber above a short result. Each path must write the same low slice,
/// with at least one callee establishing its extent on every live return.
pub(crate) fn trim_forwarded_result(data: &mut Funcdata, active: &mut ParamActive, returns: &[OpId]) {
    let Some(pair) = output_pair(data.get_func_proto()) else { return };
    let Some(i) = (0..active.get_num_trials()).find(|&i| {
        let t = active.get_trial(i);
        !t.is_checked() && t.get_address() == &pair.high && t.get_size() == pair.half
    }) else { return };
    let slot = active.get_trial(i).get_slot();
    let primary = |addr: &Address, size| (0..active.get_num_trials()).map(|i| active.get_trial(i))
        .find(|t| t.get_address() == addr && t.get_size() == size).map(|t| t.get_slot());
    let word = pair.half / 2;
    let (first, second) = if let Some(slot) = primary(&pair.low, pair.half) {
        (slot, None)
    } else if let Some((a, b)) = primary(&pair.low, word).zip(primary(&(&pair.low + word as i64), word)) {
        (a, Some(b))
    } else { return };
    let mut updates = Vec::new();
    let mut width = None;
    for &ret in returns {
        let Some(o) = data.obank().get(ret) else { return };
        if o.is_dead() || o.get_halt_type() != 0 { continue }
        let Some(vn) = o.get_in(slot) else { return };
        let Some(low) = o.get_in(first) else { return };
        let upper = second.and_then(|s| o.get_in(s));
        if second.is_some() && upper.is_none() { return }
        let Some(size) = returned_slice(data, low, upper, vn, &pair) else { return };
        if width.replace(size).is_some_and(|old| old != size) { return }
        updates.push((ret, vn));
    }
    let Some(size) = width else { return };
    for (ret, whole) in updates {
        let o = data.obank().get(ret).expect("live RETURN");
        let cut = data.new_op(2, o.get_addr().clone());
        data.op_set_opcode_code(cut, OpCode::CPUI_SUBPIECE);
        let word = data.new_unique_out(size, cut).expect("low result slice");
        let off = data.new_constant(4, 0);
        data.op_set_input(cut, whole, 0).expect("return register");
        data.op_set_input(cut, off, 1).expect("low slice");
        data.op_insert_before(cut, ret);
        data.op_set_input(ret, word, slot).expect("existing return trial");
    }
    active.get_trial_mut(i).set_address(pair.high, size);
}

/// Every path must end in a write of the same slice. Follow the rest of
/// the register separately: an explicit high word conflicts with the short
/// result, unlike a whole scratch value used before the partial overwrite.
fn returned_slice(data: &Funcdata, low: VarnodeId, upper_word: Option<VarnodeId>, high: VarnodeId, pair: &Pair) -> Option<int4> {
    let def = |v| data.obank().get(data.vbank().get(v)?.get_def()?);
    let cut = |v, n| {
        let op = def(v)?;
        if op.code() != OpCode::CPUI_SUBPIECE { return None }
        let off = data.vbank().get(op.get_in(1)?)?;
        if !off.is_constant() || off.get_offset() != n as u64 { return None }
        op.get_in(0)
    };
    let mut work = vec![(cut(high, 0)?, false)];
    let mut seen = Vec::new();
    let mut width = None;
    let mut witness = false;
    let mut forwards = false;
    let mut reload = true;
    while let Some((v, earlier)) = work.pop() {
        if seen.contains(&(v, earlier)) { continue }
        if seen.len() == MAX_DEPTH { return None }
        seen.push((v, earlier));
        let reg = data.vbank().get(v)?;
        if reg.get_addr() != &pair.high || reg.get_size() < pair.half { return None }
        if earlier && reg.is_input() { continue }
        let op = def(v)?;
        match op.code() {
            OpCode::CPUI_MULTIEQUAL => {
                if work.len() + op.num_input() as usize > MAX_DEPTH { return None }
                for i in 0..op.num_input() { work.push((op.get_in(i)?, earlier)); }
            }
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => work.push((op.get_in(0)?, earlier)),
            OpCode::CPUI_PIECE => {
                let word = op.get_in(1)?;
                let part = data.vbank().get(word)?;
                let size = part.get_size();
                if part.get_addr() != &pair.high || size >= pair.half { return None }
                if width.replace(size).is_some_and(|old| old != size) { return None }
                if def(word)?.is_indirect_creation() {
                    if !short_call(data, v, pair, size) { return None }
                    witness = true;
                    forwards |= !earlier;
                } else {
                    if !earlier {
                        if before_test(data, word, &pair.high).is_some() { return None }
                        let mut at = word;
                        for _ in 0..MAX_DEPTH {
                            let from = def(at)?;
                            if from.code() != OpCode::CPUI_COPY { break }
                            at = from.get_in(0)?;
                        }
                        reload &= def(at)?.code() == OpCode::CPUI_LOAD;
                    }
                    work.push((cut(op.get_in(0)?, size)?, true));
                }
            }
            OpCode::CPUI_COPY if earlier && scratch_use(data, v) => {}
            _ => return None,
        }
    }
    let size = width?;
    if !witness || !forwards && !reload { return None }
    if forwards {
        // Align corresponding PHI edges. A discarded call cannot prove the
        // result width if the primary register has since been overwritten.
        let mut origin = Origin::new(data, &pair.high);
        let word = origin.of(whole(high, size))?;
        origin.seen.clear();
        origin.at = &pair.low;
        let long = if let Some(other) = upper_word {
            let n = pair.half / 2;
            let a = origin.of(whole(low, n))?;
            let b = origin.of(Bytes { to: n, ..whole(other, n) })?;
            origin.together(a, b)?
        } else { origin.of(whole(low, pair.half))? };
        if !origin.together(long, word)?.from_pair() { return None }
    }
    Some(size)
}

/// A whole scratch definition must have a consumer of its own. Do not
/// follow a merge into the result, or count mere moves as consumers.
fn scratch_use(data: &Funcdata, reg: VarnodeId) -> bool {
    let Some(value) = data.vbank().get(reg) else { return false };
    let Some(write) = value.get_def().and_then(|id| data.obank().get(id)) else { return false };
    // A deliberate test (a1 |= a1) consumes the prior value itself.
    if before_test(data, reg, value.get_addr()).is_some() { return true }
    let mut values = vec![reg];
    let mut i = 0;
    while let Some(&v) = values.get(i) {
        i += 1;
        let Some(part) = data.vbank().get(v) else { return false };
        let mut add = |next: Option<VarnodeId>| {
            if let Some(next) = next.filter(|n| values.len() < MAX_DEPTH && !values.contains(n)) {
                values.push(next);
            }
        };
        for id in part.descend_iter() {
            let Some(op) = data.obank().get(id).filter(|o| !o.is_dead()) else { continue };
            match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE => add(op.get_out()),
                OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_PIECE | OpCode::CPUI_RETURN => {}
                _ if op.get_addr() != write.get_addr() => return true,
                _ => {}
            }
        }
    }
    false
}

fn short_call(data: &Funcdata, v: VarnodeId, pair: &Pair, size: int4) -> bool {
    let effect = |v| {
        let op = data.obank().get(data.vbank().get(v)?.get_def()?)?;
        if op.code() != OpCode::CPUI_INDIRECT || !op.is_indirect_creation() { return None }
        let token = data.vbank().get(op.get_in(1)?)?;
        (token.get_space().get_type() == spacetype::IPTR_IOP).then(|| crate::funcdata_varnode::op_iop_decode(token.get_offset()))
    };
    let Some(join) = data.vbank().get(v).and_then(|x| x.get_def()).and_then(|id| data.obank().get(id)) else { return false };
    if join.code() != OpCode::CPUI_PIECE { return false }
    let Some(word) = join.get_in(1) else { return false };
    let Some(low) = data.vbank().get(word) else { return false };
    let Some(call) = effect(word) else { return false };
    if low.get_size() != size || low.get_addr() != &pair.high || join.get_in(0).and_then(effect) != Some(call) { return false }
    let Some(idx) = data.get_call_specs_index(call) else { return false };
    let fc = data.get_call_specs(idx);
    let Some(model) = output_pair(fc.proto()) else { return false };
    let ResultStorage::Pair(addr, n) = stated_result(data, fc, &model) else { return false };
    n == pair.half + size && short_pair(data, data.get_func_proto(), pair, &addr, n)
}

/// Clear the doubt about the second register of a result that a path hands on from a call.
///
/// The output model takes no second register that a call may only have clobbered on some
/// path (`is_ind_create_formed`), and `return atan(x);` beside `return -atan(x);` lost half of the
/// `double`. The doubt is unfounded where one call supplies both registers of a 64-bit
/// result on some path, and on every path either such a call or the function sets the second one.
pub(crate) fn trust_forwarded_pair(data: &Funcdata, active: &mut ParamActive, returns: &[OpId]) {
    let Some(pair) = output_pair(data.get_func_proto()) else { return };
    let whole_pair = |&call: &OpId| {
        data.get_call_specs_index(call).map(|k| data.get_call_specs(k)).is_some_and(|fc| {
            output_pair(fc.proto()).is_some_and(|p| {
                matches!(stated_result(data, fc, &p), ResultStorage::Pair(_, n) if n == 2 * p.half)
            })
        })
    };
    let mut both = false;
    let mut trusted = Vec::new();
    for (n, &ret) in returns.iter().filter(|&&r| data.obank().get(r).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0)).enumerate() {
        // The calls whose result can be what `ret` reads in the trials of one register,
        // and those trials where nothing else but a write of the function can be.
        let sources = |half: &Address| {
            let (mut calls, mut sound) = (Vec::new(), Vec::new());
            for i in 0..active.get_num_trials() {
                let trial = active.get_trial(i);
                if trial.get_address().overlap(0, half, pair.half) < 0 {
                    continue;
                }
                let Some(vn) = data.obank().get(ret).and_then(|o| o.get_in(trial.get_slot())) else { continue };
                let mut origin = Origin::new(data, trial.get_address());
                let Some(from) = origin.of(whole(vn, trial.get_size())) else { continue };
                let mut own = Vec::new();
                origin.forwarded(from, &mut own);
                if from.evidence() & (Source::INPUT | Source::CONFLICT | Source::UNKNOWN) == 0 && own.iter().all(whole_pair) {
                    sound.push(i);
                }
                calls.extend(own);
            }
            (calls, sound)
        };
        let (first, _) = sources(&pair.low);
        let (second, sound) = sources(&pair.high);
        both |= first.iter().any(|call| second.contains(call) && whole_pair(call));
        if n == 0 {
            trusted = sound;
        } else {
            trusted.retain(|i| sound.contains(i));
        }
    }
    if both {
        for i in trusted {
            active.get_trial_mut(i).clear_ind_create_formed();
        }
    }
}

/// Return each half of a pair as one long. Heritage splits a register that is
/// also an argument into words, and the return rules join two parts only.
pub(crate) fn join_result_words(data: &mut Funcdata, active: &mut ParamActive, returns: &[OpId]) {
    let Some(pair) = output_pair(data.get_func_proto()) else { return };
    join_halves(data, active, returns, [&pair.low, &pair.high], pair.half);
}

fn join_halves(data: &mut Funcdata, active: &mut ParamActive, returns: &[OpId], places: [&Address; 2], size: int4) {
    let find = |active: &ParamActive, addr: &Address, size: int4| {
        (0..active.get_num_trials()).find(|&i| {
            let t = active.get_trial(i);
            t.is_active() && t.get_address() == addr && t.get_size() == size
        })
    };
    let word = size / 2;
    let halves = places.map(|half| {
        let words = find(active, half, word).zip(find(active, &(half + word as i64), word));
        (half, find(active, half, size), words)
    });
    if halves.iter().any(|(_, long, words)| long.is_none() && words.is_none()) {
        return;
    }
    let mut joins = Vec::new();
    for (half, _, words) in halves.iter().filter(|(_, long, _)| long.is_none()) {
        let Some((low, high)) = *words else { return };
        let slots = [low, high].map(|i| active.get_trial(i).get_slot());
        let Some(parts) = returned_words(data, returns, slots, word) else { return };
        if !parts.iter().all(|&(_, _, values)| compatible_words(data, half, values, word)) {
            // Do not let the fallback model build a wide result out of the
            // same trials. The primary register still has its own return rules.
            if let Some(i) = halves[1].1 {
                active.get_trial_mut(i).mark_inactive();
            }
            if let Some((a, b)) = halves[1].2 {
                active.get_trial_mut(a).mark_inactive();
                active.get_trial_mut(b).mark_inactive();
            }
            return;
        }
        joins.extend(parts);
    }
    if let Err(e) = join_words(data, joins, size) {
        data.warning_header(&format!("Result words not joined: {}", e.explain()));
        return;
    }
    for (half, long, words) in halves {
        let Some((low, high)) = words else { continue };
        if long.is_none() {
            active.get_trial_mut(low).set_address(half.clone(), size);
        } else {
            active.get_trial_mut(low).mark_inactive();
        }
        active.get_trial_mut(high).mark_inactive();
    }
}

/// Two word trials can have passed return scoring on different predecessors,
/// or even at different RETURNs. Do not use either proof for a whole register
/// unless there is a common source. Arithmetic done here is not forwarding.
fn compatible_words(data: &Funcdata, at: &Address, [low, high]: [VarnodeId; 2], size: int4) -> bool {
    let mut origin = Origin::new(data, at);
    let proof = (|| {
        let a = origin.of(whole(low, size))?;
        let b = origin.of(Bytes { to: size, ..whole(high, size) })?;
        origin.together(a, b)
    })();
    !proof.is_some_and(Source::incompatible)
}

/// The words, low and high, that every live RETURN reads in `slots`, each with
/// its RETURN and the slot of the low one. `None` where one of them lacks a word.
fn returned_words(
    data: &Funcdata,
    returns: &[OpId],
    slots: [int4; 2],
    word: int4,
) -> Option<Vec<(OpId, int4, [VarnodeId; 2])>> {
    let mut found = Vec::new();
    for &op in returns {
        let Some(o) = data.obank().get(op).filter(|o| !o.is_dead() && o.get_halt_type() == 0) else { continue };
        let part = |slot: int4| {
            let vn = o.get_in(slot).filter(|_| slot < o.num_input())?;
            data.vbank().get(vn).is_some_and(|v| v.get_size() == word).then_some(vn)
        };
        found.push((op, slots[0], [part(slots[0])?, part(slots[1])?]));
    }
    Some(found)
}

/// Put the words together in front of each RETURN. No RETURN changes before all
/// the values are made.
fn join_words(data: &mut Funcdata, joins: Vec<(OpId, int4, [VarnodeId; 2])>, size: int4) -> KunaResult<()> {
    let mut made = Vec::new();
    for (op, slot, [low, high]) in joins {
        let pc = data.obank().get(op).expect("a live RETURN").get_addr().clone();
        let piece = data.new_op(2, pc);
        data.op_set_opcode_code(piece, OpCode::CPUI_PIECE);
        let whole = data.new_unique_out(size, piece)?;
        data.op_set_input(piece, high, 0)?;
        data.op_set_input(piece, low, 1)?;
        made.push((op, slot, piece, whole));
    }
    for (op, slot, piece, whole) in made {
        data.op_insert_before(piece, op);
        data.op_set_input(op, whole, slot)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "kuna_pairslots/tests.rs"]
mod tests;
