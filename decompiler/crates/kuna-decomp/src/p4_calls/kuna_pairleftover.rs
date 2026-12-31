//! The upper word that a function used as scratch is not half of its return value.
//!
//! `mul.u e2,d15,d2; sh d2,d3,-4; ...; eqz.a d2,a15; ret` divides by a constant: the
//! product fills the pair, its upper word is the quotient, and the function returns the
//! `d2` it writes last. `d3` still holds the quotient at the RETURN.
//!
//! Where an instruction writes the pair as one value, heritage keeps the pair whole. The
//! RETURN reads all of it, and every later write of `d2` joins the old upper word to the
//! new lower one. That value has no other reader, so return recovery accepts the pair,
//! while two separate registers would be told apart: `d3` is also read by the shift.
//!
//! [`narrow_returns`] (option `pairleftover`) narrows such a trial to its lower half. Every
//! value that can reach the returned upper word must have been read for something else while
//! it stood beside a lower word that has nothing to do with the one returned. The other use
//! alone proves nothing: `r = a * b; if (r >> 32) over = 1; return r | 1;` returns both words,
//! and its lower word comes from the pair that was tested. The same holds for a result put
//! together from the upper word, and for a pair that is scratch on one path only.
//!
//! One path is enough when the function sets the lower word there and never the upper one,
//! and every other path returns a value the function computed itself: nobody could use such a
//! pair. An argument, a word a call may have written, or anything else that cannot be followed
//! keeps the pair on whichever path it occurs. The lower half is then scored like any register.

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::{ParamActive, ParamTrial};
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;

/// How many values one walk may visit.
const MAX_STEPS: usize = 64;

/// What the upper half of one returned value is. One that cannot be followed has none.
enum Upper {
    /// Scratch that the function has finished with, whatever path was taken.
    Leftover,
    /// Never written although the lower half is, so the caller would get an undefined word.
    Undefined,
    /// The whole register is untouched on this path, which says nothing.
    Untouched,
    /// A word the function computed and may return.
    Computed,
}

/// Narrow each active trial whose upper half is a leftover at every live RETURN.
pub fn narrow_returns(data: &mut Funcdata, active: &mut ParamActive, returns: &[OpId]) -> KunaResult<()> {
    let proto = data.get_func_proto();
    if !data.get_arch().pair_leftover || !proto.has_model() || proto.is_output_locked() {
        return Ok(());
    }
    for i in 0..active.get_num_trials() {
        let trial = active.get_trial(i);
        let half = trial.get_size() / 2;
        let register = trial.get_address().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
        if !trial.is_active() || !register || half < 1 || half * 2 != trial.get_size() {
            continue;
        }
        let trial = trial.clone();
        // The value each live RETURN reads. One that reads none settles nothing.
        let Some(values) = returns
            .iter()
            .filter_map(|&ret| data.obank().get(ret).map(|op| (ret, op)))
            .filter(|(_, op)| !op.is_dead() && op.get_halt_type() == 0)
            .map(|(ret, op)| op.get_in(trial.get_slot()).map(|vn| (ret, op.get_addr().clone(), vn)))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if !leftover(data, &values, &trial, half) {
            continue;
        }
        let big = trial.get_address().is_big_endian();
        let lower = trial.get_address() + if big { i64::from(half) } else { 0 };
        if returned_alone(data, active, i, &lower, half) {
            narrow(data, active, i, values, lower, half)?;
        }
    }
    Ok(())
}

/// Is the upper half of every value the RETURNs read no part of the result?
fn leftover(data: &mut Funcdata, values: &[(OpId, Address, VarnodeId)], trial: &ParamTrial, half: i32) -> bool {
    let (mut leftover, mut undefined, mut computed) = (false, false, false);
    for &(ret, _, vn) in values {
        let Some(arms) = arms(data, vn) else { return false };
        for vn in arms {
            match upper(data, vn, half, ret, trial) {
                Some(Upper::Leftover) => leftover = true,
                Some(Upper::Undefined) => undefined = true,
                Some(Upper::Untouched) => {}
                Some(Upper::Computed) => computed = true,
                None => return false,
            }
        }
    }
    undefined || (leftover && !computed)
}

/// Does the model return the lower half of trial `i` on its own?
fn returned_alone(data: &Funcdata, active: &ParamActive, i: i32, lower: &Address, half: i32) -> bool {
    let mut probe = active.clone();
    probe.shrink(i, lower.clone(), half);
    data.get_func_proto().derive_output_map(&mut probe, data.get_arch().manage()).is_ok()
        && (0..probe.get_num_trials()).any(|k| {
            let t = probe.get_trial(k);
            t.is_used() && t.get_size() == half && t.get_address() == lower
        })
}

/// Make every RETURN read the lower half of its value, and score trial `i` as that register.
fn narrow(
    data: &mut Funcdata,
    active: &mut ParamActive,
    i: i32,
    values: Vec<(OpId, Address, VarnodeId)>,
    lower: Address,
    half: i32,
) -> KunaResult<()> {
    let slot = active.get_trial(i).get_slot();
    let mut halves = Vec::with_capacity(values.len());
    for (ret, at, vn) in values {
        let sub = data.new_op(2, at);
        data.op_set_opcode_code(sub, OpCode::CPUI_SUBPIECE);
        let zero = data.new_constant(4, 0);
        data.op_set_input(sub, vn, 0)?;
        data.op_set_input(sub, zero, 1)?;
        let out = data.new_varnode_out(half, &lower, sub)?;
        if let Some(v) = data.vbank_mut().get_mut(out) {
            v.set_write_mask();
        }
        data.op_insert_before(sub, ret);
        data.op_set_input(ret, out, slot)?;
        halves.push((ret, vn, out));
    }
    active.shrink(i, lower, half);
    let maxancestor = data.get_arch().trim_recurse_max;
    let returned = halves.into_iter().any(|(ret, vn, out)| {
        data.ancestor_op_use(maxancestor, out, ret, active.get_trial_mut(i), 0, 0)
            && arms(data, vn).is_none_or(|arms| {
                arms.into_iter().any(|arm| {
                    let reads = lower_words(data, arm, half);
                    reads.into_iter().all(|word| data.only_op_use(word, ret, active.get_trial(i), 0))
                })
            })
    });
    if !returned {
        active.get_trial_mut(i).mark_inactive();
    }
    Ok(())
}

fn def(data: &Funcdata, vn: VarnodeId) -> Option<&PcodeOp> {
    data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|def| data.obank().get(def))
}

/// The values that merge into `vn`.
fn arms(data: &Funcdata, vn: VarnodeId) -> Option<Vec<VarnodeId>> {
    let mut seen = vec![vn];
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(&vn) = seen.get(at) {
        at += 1;
        if at > MAX_STEPS {
            return None;
        }
        match def(data, vn) {
            Some(op) if matches!(op.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_COPY) => {
                for next in (0..op.num_input()).filter_map(|k| op.get_in(k)) {
                    if !seen.contains(&next) {
                        seen.push(next);
                    }
                }
            }
            _ => found.push(vn),
        }
    }
    Some(found)
}

/// Every value that is the lower word of the pair `vn`: the reads of that half, and the word
/// that was extended or joined to make the pair.
fn lower_words(data: &Funcdata, vn: VarnodeId, half: i32) -> Vec<VarnodeId> {
    let (mut words, mut at) = (Vec::new(), vn);
    for _ in 0..MAX_STEPS {
        let Some(v) = data.vbank().get(at) else { break };
        if v.get_size() == half {
            words.push(at);
        } else {
            words.extend(
                v.descend_iter()
                    .filter_map(|op| data.obank().get(op))
                    .filter(|op| reads_half(data, op, 0, half))
                    .filter_map(|op| op.get_out()),
            );
        }
        let Some(op) = def(data, at) else { break };
        let low = match op.code() {
            OpCode::CPUI_PIECE => op.get_in(1),
            OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => op.get_in(0),
            OpCode::CPUI_SUBPIECE if reads_half(data, op, 0, half) => op.get_in(0),
            _ => None,
        };
        let Some(low) = low else { break };
        at = low;
    }
    words
}

/// Is `op` a read of the `half` bytes of a pair that start at `off`?
fn reads_half(data: &Funcdata, op: &PcodeOp, off: i32, half: i32) -> bool {
    op.code() == OpCode::CPUI_SUBPIECE
        && op.get_in(1).and_then(|k| data.vbank().get(k)).is_some_and(|k| k.get_offset() == off as u64) // cast: positive
        && op.get_out().and_then(|out| data.vbank().get(out)).is_some_and(|v| v.get_size() == half)
}

/// Judge the upper half of the returned pair `vn`. `None` keeps the pair whatever the other
/// paths do: an argument or a call may have written the word, or it cannot be followed.
fn upper(data: &mut Funcdata, vn: VarnodeId, half: i32, ret: OpId, trial: &ParamTrial) -> Option<Upper> {
    let joined = match def(data, vn) {
        Some(op) if op.code() == OpCode::CPUI_PIECE => Some((op.get_in(0)?, op.get_in(1)?)),
        Some(op) if computes(op) => return Some(Upper::Computed),
        Some(_) => return None,
        None => None,
    };
    // Only the untouched return register itself holds an undefined word, and only when no
    // argument arrives in it. Half of another register was moved there.
    let own = trial.get_address();
    let own_upper = own + if own.is_big_endian() { 0 } else { i64::from(half) };
    let argument = data.get_func_proto().possible_input_param(own, trial.get_size())
        || data.get_func_proto().possible_input_param(&own_upper, half);
    let undefined = |data: &Funcdata, vn: VarnodeId| {
        !argument && data.vbank().get(vn).is_some_and(|v| v.get_addr() == own || *v.get_addr() == own_upper)
    };
    let Some((high, low)) = joined else {
        if data.vbank().get(vn)?.is_constant() {
            return Some(Upper::Computed);
        }
        return undefined(data, vn).then_some(Upper::Untouched);
    };
    if data.vbank().get(low)?.get_size() != half {
        return None;
    }
    // Each value the upper word may come from, and whether it was read as scratch on the way.
    let mut seen = vec![(high, false)];
    let (mut at, mut written, mut computed) = (0, false, false);
    while let Some(&(vn, scratch)) = seen.get(at) {
        at += 1;
        let v = data.vbank().get(vn)?;
        if at > MAX_STEPS {
            return None;
        }
        if v.is_constant() {
            computed = true;
            continue;
        }
        let whole = v.get_size() != half;
        let Some(op) = def(data, vn) else {
            if !undefined(data, vn) {
                return None;
            }
            continue;
        };
        let inputs = match op.code() {
            OpCode::CPUI_MULTIEQUAL => 0..op.num_input(),
            OpCode::CPUI_SUBPIECE if !whole && reads_half(data, op, half, half) => 0..1,
            OpCode::CPUI_PIECE if whole => 0..1,
            OpCode::CPUI_COPY => 0..1,
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => 0..1,
            _ if computes(op) => 0..0,
            _ => return None,
        };
        let next: Vec<VarnodeId> = inputs.filter_map(|k| op.get_in(k)).collect();
        let scratch = scratch || (whole && read_as_scratch(data, vn, low, half, ret, trial));
        if next.is_empty() {
            // A word written on its own may have been put there to be returned.
            written = true;
            computed |= !whole || !scratch;
        }
        for vn in next {
            if !seen.contains(&(vn, scratch)) {
                seen.push((vn, scratch));
            }
        }
    }
    Some(match (computed, written) {
        (true, _) => Upper::Computed,
        (false, true) => Upper::Leftover,
        (false, false) => Upper::Undefined,
    })
}

/// Is the output of `op` a value the function made itself, rather than one a call or an unknown
/// operation may have written, or a part of a value this walk does not split?
fn computes(op: &PcodeOp) -> bool {
    !matches!(
        op.code(),
        OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_INDIRECT
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE
    )
}

/// Is the upper word of `pair` read for something else, with `low` not computed from `pair`?
fn read_as_scratch(data: &mut Funcdata, pair: VarnodeId, low: VarnodeId, half: i32, ret: OpId, trial: &ParamTrial) -> bool {
    let Some(v) = data.vbank().get(pair) else { return false };
    let reads: Vec<VarnodeId> = v.descend_iter()
        .filter_map(|op| data.obank().get(op))
        .filter(|op| reads_half(data, op, half, half))
        .filter_map(|op| op.get_out())
        .filter(|&out| !only_rejoined(data, out))
        .collect();
    !reads.is_empty()
        && !comes_from(data, low, pair, half)
        && reads.into_iter().any(|out| !data.only_op_use(out, ret, trial, 0))
}

/// Does everything that reads `word` put it back into a pair as the upper half?
fn only_rejoined(data: &Funcdata, word: VarnodeId) -> bool {
    data.vbank().get(word).is_some_and(|v| {
        v.descend_iter().filter_map(|op| data.obank().get(op))
            .all(|op| op.code() == OpCode::CPUI_PIECE && op.get_in(0) == Some(word) && op.get_in(1) != Some(word))
    })
}

/// Can `vn` be computed from `pair`? What a load or a call returns is a new value, and a read
/// of one half of a joined pair depends on that half alone.
fn comes_from(data: &Funcdata, vn: VarnodeId, pair: VarnodeId, half: i32) -> bool {
    // Each value, and the offset of the half that is wanted from a pair.
    let mut seen: Vec<(VarnodeId, Option<i32>)> = vec![(vn, None)];
    let mut at = 0;
    while let Some(&(vn, part)) = seen.get(at) {
        at += 1;
        if vn == pair || at > MAX_STEPS {
            return true;
        }
        let Some(op) = def(data, vn) else { continue };
        let inputs = 0..op.num_input();
        let (inputs, part) = match op.code() {
            OpCode::CPUI_LOAD | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => continue,
            OpCode::CPUI_SUBPIECE if reads_half(data, op, 0, half) => (0..1, Some(0)),
            OpCode::CPUI_SUBPIECE if reads_half(data, op, half, half) => (0..1, Some(half)),
            OpCode::CPUI_PIECE if part == Some(0) => (1..2, None),
            OpCode::CPUI_PIECE if part.is_some() => (0..1, None),
            OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_COPY => (inputs, part),
            _ => (inputs, None),
        };
        for next in inputs.filter_map(|k| op.get_in(k)) {
            if !seen.contains(&(next, part)) {
                seen.push((next, part));
            }
        }
    }
    false
}
