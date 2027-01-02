//! Give each change of Carmel's interrupt mask the instruction that makes it.
//!
//! The lift writes the new mask to `interruptMask`. That is all an execution
//! of the p-code can do, but in C it is a variable and masks nothing. Here each
//! such write also gets the user operation `_disable()` or `_enable()`, which
//! the target's compiler turns into `disi` and `eni`.
//!
//! An interrupt enters between two issues, C has only statements. A store
//! leaves the pipeline two issues behind its own, so the store before an `eni`
//! follows it in the p-code, yet no handler can see the old word. `_enable()`
//! therefore waits until every store that was under way has landed. The loads
//! beside a `disi` belong to an issue that nothing can enter, so `_disable()`
//! stands before them; without any it stands behind its issue, after the
//! stores of the issues before.
//!
//! The place of an operation can also be reached on a path that did not change
//! the mask. Then a flag of that change, false at the entry of the function,
//! decides there. A mask that is not a constant, as a popped status word has,
//! always decides by such flags.

use super::Loc;
use crate::{architecture::Architecture, context::{OpId, VarnodeId}, funcdata::Funcdata};
use kuna_base::{address::Address, error::KunaResult};
use kuna_num::opcodes::OpCode;
use std::collections::{BTreeMap, BTreeSet};

/// The operations as the target's C compiler names them: closing, then opening.
pub(crate) const USEROP_NAMES: [&[u8]; 2] = [b"_disable", b"_enable"];

/// A handler can run where the mask opens and change any object, so memory is
/// read again behind one of these and no read moves across it.
pub fn memory_ops(data: &Funcdata) -> Vec<OpId> {
    let known = &data.get_arch().carmel_mask_userops;
    if known.is_empty() { return Vec::new(); }
    data.obank().iter_code(OpCode::CPUI_CALLOTHER).filter(|&id| {
        let index = data.obank().get(id).and_then(|op| op.get_in(0)).and_then(|v| data.vbank().get(v));
        index.is_some_and(|v| v.is_constant() && known.iter().any(|&id| u64::from(id) == v.get_offset()))
    }).collect()
}

/// What `id` writes to `to`: a constant, or a value known only as it runs.
fn written(data: &Funcdata, id: OpId, to: Loc) -> Option<Option<u64>> {
    let op = data.obank().get(id)?;
    if super::location(data, op.get_out()?)? != to { return None; }
    if op.code() != OpCode::CPUI_COPY { return Some(None); }
    Some(data.vbank().get(op.get_in(0)?).filter(|v| v.is_constant()).map(|v| v.get_offset()))
}

fn leaves(data: &Funcdata, id: OpId) -> bool {
    matches!(data.obank().get(id).map(|op| op.code()),
        Some(OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND))
}

/// Behind the operation, or before it.
pub(super) type Place = (OpId, bool);

struct Pipeline { mask: Loc, ready: Loc, young: Loc }

impl Pipeline {
    /// Each clock moves the stores on and then empties the younger place.
    fn clock(&self, data: &Funcdata, id: OpId) -> bool { written(data, id, self.young) == Some(Some(0)) }

    /// The clock that began the issue of `id`.
    fn start(&self, data: &Funcdata, id: OpId) -> Option<OpId> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![(data.obank().get(id)?.get_parent()?, Some(id))];
        let mut found = None;
        while let Some((bb, from)) = todo.pop() {
            if from.is_none() && !seen.insert(bb) { continue; }
            let ops = data.bb_ops(bb);
            let end = from.map_or(Some(ops.len()), |id| ops.iter().position(|&op| op == id))?;
            match ops[..end].iter().rev().find(|&&op| self.clock(data, op)) {
                Some(&op) if found.is_none_or(|old| old == op) => found = Some(op),
                Some(_) => return None,
                None => {
                    let block = data.bblocks_ref().block(bb);
                    todo.extend((0..block.size_in()).map(|i| (block.get_in(i), None)));
                }
            }
        }
        found
    }

    /// The clock `clocks` later on each path, and whether nothing is loaded
    /// before it. The second clock lands the stores under way at `id`; a longer
    /// pause empties their place at once. A path ends earlier where it leaves
    /// the function, where a clock in `closed` closes the mask again, and
    /// before a mask that is not a constant.
    fn ahead(&self, data: &Funcdata, id: OpId, clocks: u32, closed: &BTreeSet<OpId>) -> (Vec<Place>, bool) {
        let mut out = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut quiet = true;
        let mut todo = vec![(data.obank().get(id).unwrap().get_parent().unwrap(), Some(id), 0)];
        'path: while let Some((bb, from, mut passed)) = todo.pop() {
            if from.is_none() && !seen.insert((bb, passed)) { continue; }
            let ops = data.bb_ops(bb);
            let skip = from.map_or(0, |id| ops.iter().position(|&op| op == id).unwrap() + 1);
            for &op in &ops[skip..] {
                let end = if self.clock(data, op) {
                    passed += 1;
                    (passed == clocks || closed.contains(&op)).then_some(true)
                } else if passed == 1 && written(data, op, self.ready) == Some(Some(0)) {
                    Some(true)
                } else if leaves(data, op) || written(data, op, self.mask) == Some(None) {
                    Some(false)
                } else {
                    quiet &= data.obank().get(op).unwrap().code() != OpCode::CPUI_LOAD;
                    None
                };
                if let Some(behind) = end {
                    out.insert((op, behind));
                    continue 'path;
                }
            }
            let block = data.bblocks_ref().block(bb);
            todo.extend((0..block.size_out()).map(|i| (block.get_out(i), None, passed)));
        }
        (out.into_iter().collect(), quiet)
    }

    /// Whether every path to `place` has just set the mask to `on`, at most
    /// `clocks` clocks ago. A later closing in `closing` that stands at the
    /// same place comes behind and does not count.
    fn certain(
        &self, data: &Funcdata, place: Place, on: bool, clocks: u32, closing: &BTreeMap<OpId, Vec<Place>>,
    ) -> bool {
        let mut seen = BTreeSet::new();
        let mut todo = vec![(data.obank().get(place.0).unwrap().get_parent().unwrap(), Some(place.0), 0)];
        'path: while let Some((bb, from, mut passed)) = todo.pop() {
            if from.is_none() && !seen.insert((bb, passed)) { continue; }
            let ops = data.bb_ops(bb);
            let end = from.map_or(ops.len(), |id| ops.iter().position(|&op| op == id).unwrap());
            for &op in ops[..end].iter().rev() {
                match written(data, op, self.mask) {
                    Some(Some(value)) if (value != 0) == on => continue 'path,
                    Some(Some(_)) if closing.get(&op).is_some_and(|places| places.contains(&place)) => {}
                    Some(_) => return false,
                    None if self.clock(data, op) => {
                        passed += 1;
                        if passed > clocks { return false; }
                    }
                    None if leaves(data, op) => return false,
                    None => {}
                }
            }
            let block = data.bblocks_ref().block(bb);
            if block.size_in() == 0 { return false; }
            todo.extend((0..block.size_in()).map(|i| (block.get_in(i), None, passed)));
        }
        true
    }
}

/// Raw operations at the address of the change they belong to.
pub(super) struct Builder<'a> { pub(super) data: &'a mut Funcdata, pub(super) addr: Address }

impl Builder<'_> {
    pub(super) fn op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> KunaResult<OpId> {
        let op = self.data.new_op(inputs.len() as i32, self.addr.clone());
        self.data.op_set_opcode_code(op, code);
        for (slot, &input) in inputs.iter().enumerate() { self.data.op_set_input(op, input, slot as i32)?; }
        Ok(op)
    }

    fn call(&mut self, index: u64) -> KunaResult<OpId> {
        let index = self.data.new_constant(4, index);
        self.op(OpCode::CPUI_CALLOTHER, &[index])
    }

    pub(super) fn insert(&mut self, op: OpId, (at, behind): Place) {
        if behind { self.data.op_insert_after(op, at) } else { self.data.op_insert_before(op, at) }
    }

    fn set(&mut self, flag: &Address, value: bool) -> KunaResult<OpId> {
        let value = self.data.new_constant(1, value.into());
        let op = self.op(OpCode::CPUI_COPY, &[value])?;
        self.data.new_varnode_out(1, flag, op)?;
        Ok(op)
    }

    /// A flag that is false at the entry of the function.
    fn flag(&mut self) -> KunaResult<Address> {
        let no = self.data.new_constant(1, 0);
        let op = self.op(OpCode::CPUI_COPY, &[no])?;
        let out = self.data.new_unique_out(1, op)?;
        let entry = self.data.bblocks_get_block(0);
        self.data.op_insert_begin(op, entry);
        Ok(self.data.vbank().get(out).unwrap().get_addr().clone())
    }

    /// At `place`: if the flag is set, clear it and call.
    fn call_if(&mut self, flag: &Address, index: u64, place: Place) -> KunaResult<()> {
        let target = self.data.new_code_ref(&self.addr);
        let test = self.data.new_varnode(1, flag, None);
        self.when(target, test, place, |build| Ok(vec![build.set(flag, false)?, build.call(index)?]))
    }

    /// At `place`: the operations of `then` if `test` is true.
    pub(super) fn when(
        &mut self, target: VarnodeId, test: VarnodeId, place: Place, then: impl FnOnce(&mut Self) -> KunaResult<Vec<OpId>>,
    ) -> KunaResult<()> {
        let branch = self.op(OpCode::CPUI_CBRANCH, &[target, test])?;
        self.insert(branch, place);
        let op = self.data.obank().get(branch).unwrap();
        let (block, next) = (op.get_parent().unwrap(), op.basic_neighbours().1);
        let rest = self.data.split_basic_block(block, next);
        let root = self.data.bblocks_root_pub();
        let body = self.data.bblocks_mut().new_block_basic(root);
        self.data.set_basic_block_range(body, &self.addr, &self.addr);
        for op in then(self)? { self.data.op_insert_end(op, body); }
        self.data.bblocks_mut().add_edge(block, body);
        self.data.bblocks_mut().add_edge(body, rest);
        Ok(())
    }
}

/// TASKING installs the vector and emits the interrupt epilogue itself. Require
/// a local table assertion, not the default value of INTBASE or an aligned PC.
/// Ask SLEIGH about both lanes of every executed issue, including filled slots.
fn empty_vector(data: &Funcdata, arch: &Architecture) -> Option<u8> {
    let entry = data.get_address();
    let stated = arch.stated_entry_registers.get(entry)?;
    // Flow precedes installation of the declaration on the new Funcdata.
    let proto = arch.symboltab.function_proto_pieces_across_scopes(entry)?;
    if !data.get_arch().tasking_c || !proto.intypes.is_empty() || proto.first_var_arg_slot != -1
        || !proto.input_storage.is_empty() || proto.output_storage.is_some()
        || proto.outtype.as_ref()?.get_metatype() != crate::dtype::type_metatype::TYPE_VOID
        || arch.kuna_carmel_queues.as_ref()?.has_caller(entry.get_offset())
    {
        return None;
    }
    let translate = arch.translate();
    let base = translate.get_register_data("intbase").ok()?;
    let table = stated.iter().find(|reg| reg.loc == base)?.val << 11;
    let word = u64::from(entry.get_space()?.get_word_size());
    let offset = entry.get_offset().checked_sub(table * word)?;
    let stride = 8 * word;
    if offset % stride != 0 { return None; }
    let vector = u8::try_from(offset / stride).ok()?;
    let (mut name, mut args) = (String::new(), String::new());
    let bytes = translate.print_assembly_into(entry, &mut name, &mut args).ok()?;
    // ReturnSlots is part of the mnemonic; the parallel lane is the body.
    let mut issue = name.split_whitespace().chain(args.split_whitespace());
    if issue.next()? != "iret" || bytes as u64 != 2 * word { return None; }
    let slots = match issue.next()? {
        "||" => 0,
        "{1}" => 1,
        "{2}" => 2,
        "{3}" => 3,
        _ => return None,
    };
    if slots != 0 && issue.next()? != "||" || !issue.eq(["nop"]) { return None; }
    for i in 1..=slots {
        let at = entry + i64::from(i * bytes);
        if translate.print_assembly_into(&at, &mut name, &mut args).ok()? != bytes
            || name != "nop" || !args.split_whitespace().eq(["||", "nop"])
        {
            return None;
        }
    }
    Some(vector)
}

pub(crate) const INTERRUPT_WARNING: &str =
    "Interrupt return: C does not install a handler or signal its end and can open interrupts before returning.";

pub(crate) fn apply(data: &mut Funcdata, arch: &Architecture) -> KunaResult<()> {
    let place = |name| {
        let r = arch.translate().get_register_data(name).ok()?;
        Some(Loc(r.space?.get_index(), r.offset, r.size as i32))
    };
    let (Some(mask), Some(ready), Some(young)) = (place("interruptMask"), place("wbReadyN"), place("wbYoungN")) else {
        return Ok(());
    };
    let index = USEROP_NAMES.map(|name| arch.userops.get_op_by_name(name).map(|op| op.get_index() as u64));
    let [Some(disable), Some(enable)] = index else { return Ok(()) };
    let changes: Vec<_> = data.obank().iter_alive().filter_map(|id| Some((id, written(data, id, mask)?))).collect();
    if changes.is_empty() { return Ok(()); }
    if let Some(latch) = place("insideException") {
        if data.obank().iter_alive().any(|id| written(data, id, latch).is_some()) {
            data.carmel_empty_vector = empty_vector(data, arch);
            if data.carmel_empty_vector.is_none() {
                data.warning_header(INTERRUPT_WARNING);
            }
        }
    }
    let pipeline = Pipeline { mask, ready, young };
    let (mut closed, mut closing) = (BTreeSet::new(), BTreeMap::new());
    for &(id, value) in &changes {
        if value.is_none_or(|on| on == 0) { continue; }
        let start = pipeline.start(data, id);
        let quiet = start.is_some_and(|start| pipeline.ahead(data, start, 1, &closed).1);
        let mut places = pipeline.ahead(data, id, 1, &BTreeSet::new()).0;
        if !quiet || !places.iter().all(|&at| pipeline.certain(data, at, true, 0, &closing)) {
            places = vec![start.map_or((id, false), |start| (start, true))];
        }
        closed.extend(places.iter().map(|at| at.0));
        closing.insert(id, places);
    }
    let opening: Vec<_> = changes.iter().filter(|change| change.1.is_none_or(|on| on == 0)).map(|&(id, value)| {
        let places = pipeline.ahead(data, id, 2, &closed).0;
        let certain = value.is_some() && places.iter().all(|&at| pipeline.certain(data, at, false, 1, &closing));
        (id, value, places, certain)
    }).collect();
    let mut branched = false;
    // Behind the same clock the later insertion comes first: open, then close.
    for (id, places) in closing {
        let mut build = Builder { addr: data.obank().get(id).unwrap().get_addr().clone(), data };
        for at in places {
            let call = build.call(disable)?;
            build.insert(call, at);
        }
    }
    for (id, value, places, certain) in opening {
        let mut build = Builder { addr: data.obank().get(id).unwrap().get_addr().clone(), data };
        if certain {
            for at in places {
                let call = build.call(enable)?;
                build.insert(call, at);
            }
            continue;
        }
        branched = true;
        let flag = build.flag()?;
        if value.is_some() {
            let set = build.set(&flag, true)?;
            build.insert(set, (id, true));
        } else {
            // Compute the mask once, close at once, and open when it is due.
            let out = build.data.obank().get(id).unwrap().get_out().unwrap();
            let (size, to) = build.data.vbank().get(out).map(|v| (v.get_size(), v.get_addr().clone())).unwrap();
            build.data.op_unset_output(id);
            let word = build.data.new_unique_out(size, id)?;
            let write = build.op(OpCode::CPUI_COPY, &[word])?;
            build.data.new_varnode_out(size, &to, write)?;
            build.insert(write, (id, true));
            let zero = build.data.new_constant(size, 0);
            let open = build.op(OpCode::CPUI_INT_EQUAL, &[word, zero])?;
            build.data.new_varnode_out(1, &flag, open)?;
            build.insert(open, (write, false));
            let close = build.flag()?;
            let zero = build.data.new_constant(size, 0);
            let test = build.op(OpCode::CPUI_INT_NOTEQUAL, &[word, zero])?;
            build.data.new_varnode_out(1, &close, test)?;
            build.insert(test, (write, false));
            build.call_if(&close, disable, (write, false))?;
        }
        for at in places { build.call_if(&flag, enable, at)?; }
    }
    if branched { data.structure_reset(); }
    Ok(())
}
