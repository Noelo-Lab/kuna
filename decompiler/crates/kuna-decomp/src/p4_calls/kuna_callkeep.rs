//! (kuna) `callkeep` — a value the caller keeps in the return register across a
//! call to a local function that never writes it stays the caller's value.
//!
//! # The symptom
//!
//! gcc at `-O2` allocates registers across calls to local functions whose
//! clobbers it knows (`-fipa-ra`), so a caller may keep a live value in the
//! return register across a call to a function that does not write it:
//!
//! ```text
//!   static int sink;                                  1220  add  $0x1,%eax
//!   void work(int v) { sink += v; }                   1223  mov  $0x1,%edi
//!   ...                                               1228  call work
//!   case 1: acc += 1; work(1); break;                 122d  add  %eax,%eax
//!   ...                                               work: endbr64
//!   acc *= 2;                                               add  %edi,0x2e8a(%rip)
//!                                                           ret
//! ```
//!
//! `x86-64-gcc.cspec` kills `RAX` at every call, so the read after the call
//! became `work`'s result and the line printed `v1 = work(1) * 2;`: the
//! `acc + 1` vanished and a `void` function's result was used.
//! [`calleeretpreserves`](crate::p4_calls::kuna_calleeretpreserves) is the proof
//! for this, and it declined twice. `work` writes memory and the flags, and the
//! proof's "the body is a body" gate counted only a write to a register the
//! convention names. And a callee that itself calls a function never had a
//! complete walk at all.
//!
//! # What has to hold
//!
//! The answer is "the callee preserves the return storage" only when all of
//! these are shown, and "may write" (the convention's `killedbycall`) otherwise:
//!
//! 1. **A decoded local body.** The call is direct, not bound through a PLT
//!    stub, and carries no explicit effect override. Its target decodes, and
//!    the walk ([`crate::kuna_rustabi::probe_callee_return_writes`]) reaches a
//!    `RETURN` or a known no-return call on every path, with no indirect call
//!    or jump, no user op, no undecodable byte and within its budget. An
//!    import or PLT stub ends in an indirect jump; a direct tail jump is read
//!    through like any other branch.
//! 2. **No byte of the storage written on any path.** Every write the walk
//!    records is compared by overlap, so `AL`, `AH`, `AX` and `EAX` all count
//!    as writes of `RAX`.
//! 3. **Every returning call it makes is to a body that satisfies 1 and 2.**
//!    The call tree is read as one walk over the union of its bodies
//!    ([`read_tree`]): each body is read past its returning direct calls
//!    ([`crate::kuna_rustabi::probe_body_through_calls`]) and the callees are
//!    added, at most [`MAX_TREE_DEPTH`] calls deep and [`MAX_TREE_BODIES`]
//!    bodies in all, beyond which the tree proves nothing. A call back into a
//!    body already in the tree (recursion, direct or mutual) adds no
//!    instruction the union does not already hold, so the body is read once:
//!    every execution between the callee's entry and its return runs only
//!    instructions of the union, whatever the recursion depth. gcc reads a
//!    self-recursive call the same way (`self_recursive_call_p`), and keeps a
//!    caller's `EAX` across such a callee.
//! 4. **No write through an alias.** A register lives in a space no `LOAD` or
//!    `STORE` addresses on these targets; where a `STORE` can reach the space
//!    an ABI output lives in (a register file mapped into data memory), the
//!    `STORE` counts as a write of every output there
//!    (`kuna_calleeretpreserves.rs (writes_some_return_storage)`).
//! 5. **Really a body.** A bare `ret`, an `endbr64; ret` stub, a placeholder
//!    and an entry decoded at the wrong address all prove the same absence,
//!    and the datatest corpus stubs every callee outside the chunk under test
//!    exactly so. So the body must have done work no stub does: the shipped
//!    write to a register the convention names, or now a write to memory
//!    ([`wrote_memory`]): a `STORE`, or a direct memory operand, which x86
//!    lifts to a `ram` varnode and not to a `STORE`.
//!
//! No preservation is claimed at a tail call ([`is_tail_call`]): there the
//! caller returns the callee's result or nothing, so a value the callee leaves
//! alone is not the caller's to return.
//!
//! Only the void-helper arm of the proof reads the tree: a body that writes
//! any of the call's return storage still answers from its own walk alone.
//! So the tree is not read for a callee whose walk already wrote some of that
//! storage, and reading stops at the first body that writes it; most callees
//! return a value, and their trees end there. The effect is only ever
//! downgraded from killed to unaffected; nothing is promoted.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};

use crate::funcdata::Funcdata;
use crate::architecture::Architecture;
use crate::kuna_rustabi::{CalleeReturnWrites, ProbeUserOps};

/// How many calls deep a call tree is read before it proves nothing.
pub const MAX_TREE_DEPTH: u32 = 4;

/// How many distinct bodies a call tree may hold before it proves nothing.
pub const MAX_TREE_BODIES: usize = 16;

/// Per-image cache: each body read past its returning calls, and each call
/// tree's union, keyed by `(space index, entry offset)`.
#[derive(Default)]
pub struct Cache {
    bodies: HashMap<(int4, uintb), Rc<(CalleeReturnWrites, Vec<Address>)>>,
    trees: HashMap<(int4, uintb), Rc<CalleeReturnWrites>>,
    /// The same for [`crate::p4_calls::kuna_argkeep`], whose walks stop at
    /// one argument register, so its key names the register too.
    reg_bodies: HashMap<crate::p4_calls::kuna_argkeep::TreeKey, Rc<(CalleeReturnWrites, Vec<Address>)>>,
    pub(crate) reg_trees: HashMap<crate::p4_calls::kuna_argkeep::TreeKey, Rc<CalleeReturnWrites>>,
    /// [`crate::p4_calls::kuna_argkeep`]'s answer to "does this call tree never
    /// take this register", per callee and register.
    pub(crate) reg_untaken: HashMap<crate::p4_calls::kuna_argkeep::TreeKey, bool>,
}

/// Is the call `fc` a tail call: a jump the flow turned into a call, followed
/// by the return it planted at the jump's own address? That return may start
/// a block of its own; a `call f; ret` returns from the `ret`'s address.
///
/// A compiler makes a call a tail call only where the caller returns the
/// callee's result or nothing (gcc's sibcall rule): `r = g(); f(); return r;`
/// is `call f; ret`, never `jmp f`, and that is how gcc keeps `r` in `EAX`
/// across a callee that leaves it alone (readline's `xor eax,eax; call X;
/// ret`). So after a tail call the caller's return storage holds the callee's
/// result, and a callee that writes none of it returns nothing: a value still
/// there is not the caller's result, and keeping it across the call would
/// hand a void function whatever was left behind (`syscall; jmp f1`).
pub(crate) fn is_tail_call(data: &Funcdata, fc: &crate::fspec::FuncCallSpecs) -> bool {
    let Some(call) = data.obank().get(fc.get_op()) else { return false };
    data.obank().iter_at(call.get_addr()).any(|(_, id)| {
        data.obank().get(id).is_some_and(|op| op.code() == kuna_num::opcodes::OpCode::CPUI_RETURN && !op.is_dead())
    })
}

/// Did the body write memory: a `STORE`, or a direct write into a processor
/// space other than the one `storage_space` (the return storage's) names?
pub fn wrote_memory(w: &CalleeReturnWrites, storage_space: int4) -> bool {
    !w.store_spaces().is_empty() || w.written_ranges().iter().any(|&(idx, _, _)| idx != storage_space)
}

/// Did one body of a call tree do work no stub does: at least two
/// instructions, and a `STORE` or a write to anything but the stack pointer
/// and the register its return transfers through?
///
/// The tree's union answers the "really a body" question for the callee as a
/// whole, and a stub inside the tree would answer it for itself: `clobber:
/// call helper; ret` over a `helper` that is a bare `ret` stands, in a
/// hand-built image, for a callee whose writes are unknown.
pub(crate) fn did_work(manage: &kuna_base::space::AddrSpaceManager, w: &CalleeReturnWrites) -> bool {
    if w.instruction_count() < MIN_TREE_BODY_INSTRUCTIONS {
        return false;
    }
    if !w.store_spaces().is_empty() {
        return true;
    }
    let stack_pointer = manage
        .get_stack_space()
        .and_then(|s| s.get_spacebase(0).ok())
        .and_then(|p| p.space.clone().map(|sp| (sp.get_index(), p.offset, p.size as u64)));
    w.written_ranges().iter().any(|&(idx, off, sz)| {
        let on_stack_pointer = stack_pointer
            .is_some_and(|(sidx, soff, ssz)| idx == sidx && off < soff + ssz && soff < off + sz as u64);
        !on_stack_pointer && !w.is_return_target(idx, off, sz)
    })
}

/// How many decoded instructions each body of a call tree needs: one is a
/// bare `ret`.
const MIN_TREE_BODY_INSTRUCTIONS: u32 = 2;

/// The processor-space ranges of the return storage of the model a call
/// `proto` will be read under, as `(space index, offset, size)`, join pieces
/// included: its own model, or the default the call guard gives a call that
/// has none yet (`ActionDefaultParams`). Empty when neither exists.
pub(crate) fn return_storage(data: &Funcdata, proto: &crate::fspec::FuncProto) -> Vec<(int4, u64, int4)> {
    let arch = data.get_arch();
    let Some(model) = crate::kuna_rustabi::call_model(proto).or_else(|| arch.eval_fp_current().map(|m| m.as_ref()))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in model.output().get_entry() {
        match entry.get_join_record() {
            Some(join) => {
                for i in 0..join.num_pieces() {
                    let piece = join.get_piece(i);
                    if let Some(sp) = piece.space.as_ref() {
                        out.push((sp.get_index(), piece.offset, piece.size as int4));
                    }
                }
            }
            None => out.push((entry.get_space().get_index(), entry.get_base(), entry.get_size())),
        }
    }
    out
}

/// Record, for `entry` (a direct call target whose own walk `walk` stopped at a
/// returning call or at its bounds), the union of the writes of its call tree.
///
/// Only the void-helper arm reads the tree, and it needs every byte of the
/// call's return storage (`storage`) untouched, so a tree is not read when the
/// walk already wrote some of it, and stops at the first body that does.
pub(crate) fn seed(
    arch: &mut Architecture,
    data: &mut Funcdata,
    entry: &Address,
    userops: ProbeUserOps,
    walk: &CalleeReturnWrites,
    storage: &[(int4, u64, int4)],
) {
    if storage.is_empty() || walk.written_ranges().iter().any(|w| touches(storage, w)) {
        return;
    }
    let Some(key) = key_of(entry) else { return };
    let fresh = arch.kuna_callkeep.trees.get(&key).is_some_and(|t| reusable(arch, t));
    if !fresh {
        let tree = read_tree(arch, entry, userops, storage);
        arch.kuna_callkeep.trees.insert(key, Rc::new(tree));
    }
    if let Some(t) = arch.kuna_callkeep.trees.get(&key) {
        data.kuna_set_callee_tree_writes(entry, Rc::clone(t));
    }
}

/// The union of the writes of `entry`'s body and of every body it calls,
/// complete only when every body is and the tree fits its bounds.
pub(crate) fn read_tree(
    arch: &mut Architecture,
    entry: &Address,
    userops: ProbeUserOps,
    storage: &[(int4, u64, int4)],
) -> CalleeReturnWrites {
    read_tree_for(arch, entry, userops, storage, false)
}

/// [`read_tree`] for one argument register ([`crate::p4_calls::kuna_argkeep`]):
/// `storage` is that register, and the bodies are cached apart from the
/// return-storage walks, which stop elsewhere.
pub(crate) fn read_register_tree(
    arch: &mut Architecture,
    entry: &Address,
    userops: ProbeUserOps,
    register: (int4, u64, int4),
) -> Rc<CalleeReturnWrites> {
    let key = key_of(entry).map(|(s, o)| (s, o, register));
    if let Some(t) = key.and_then(|k| arch.kuna_callkeep.reg_trees.get(&k)).filter(|t| reusable(arch, t)) {
        return Rc::clone(t);
    }
    let tree = Rc::new(read_tree_for(arch, entry, userops, &[register], true));
    if let Some(k) = key {
        arch.kuna_callkeep.reg_trees.insert(k, Rc::clone(&tree));
    }
    tree
}

fn read_tree_for(
    arch: &mut Architecture,
    entry: &Address,
    userops: ProbeUserOps,
    storage: &[(int4, u64, int4)],
    per_register: bool,
) -> CalleeReturnWrites {
    let mut tree = CalleeReturnWrites::empty_union();
    let Some(root) = key_of(entry) else {
        tree.set_incomplete();
        return tree;
    };
    let mut seen = vec![root];
    let mut queue = VecDeque::from([(entry.clone(), 0u32)]);
    while let Some((at, depth)) = queue.pop_front() {
        let body = body_through_calls(arch, &at, userops, storage, per_register);
        tree.absorb(&body.0);
        if !tree.is_complete() || !did_work(arch.manage(), &body.0) {
            tree.set_incomplete();
            return tree;
        }
        for callee in &body.1 {
            let Some(k) = key_of(callee) else {
                tree.set_incomplete();
                return tree;
            };
            if seen.contains(&k) {
                continue;
            }
            if depth >= MAX_TREE_DEPTH || seen.len() >= MAX_TREE_BODIES {
                tree.set_incomplete();
                return tree;
            }
            seen.push(k);
            queue.push_back((callee.clone(), depth + 1));
        }
    }
    tree
}

fn body_through_calls(
    arch: &mut Architecture,
    at: &Address,
    userops: ProbeUserOps,
    storage: &[(int4, u64, int4)],
    per_register: bool,
) -> Rc<(CalleeReturnWrites, Vec<Address>)> {
    let Some(key) = key_of(at).filter(|_| !arch.kuna_is_import_slot(at)) else {
        let mut none = CalleeReturnWrites::empty_union();
        none.set_incomplete();
        return Rc::new((none, Vec::new()));
    };
    let reg_key = (key.0, key.1, storage.first().copied().unwrap_or_default());
    let cached = if per_register {
        arch.kuna_callkeep.reg_bodies.get(&reg_key)
    } else {
        arch.kuna_callkeep.bodies.get(&key)
    };
    if let Some(b) = cached.filter(|b| reusable(arch, &b.0)) {
        return Rc::clone(b);
    }
    let no_return = |t: &Address| crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, t);
    let body = Rc::new(crate::kuna_rustabi::probe_body_through_calls(arch.translate(), at, userops, no_return, storage));
    if per_register {
        arch.kuna_callkeep.reg_bodies.insert(reg_key, Rc::clone(&body));
    } else {
        arch.kuna_callkeep.bodies.insert(key, Rc::clone(&body));
    }
    body
}

/// May a cached summary be reused: does it prove nothing anyway, or do the
/// no-return answers it was read under still hold?
///
/// An incomplete summary answers "may write" whatever the answers are now,
/// so only a complete one is checked again, which keeps the name lookups of
/// the no-return test off every call site.
fn reusable(arch: &Architecture, w: &CalleeReturnWrites) -> bool {
    !w.is_complete()
        || w.call_facts().iter().all(|(t, terminal)| crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, t) == *terminal)
}

/// Does the write `(idx, off, size)` overlap any of `ranges`?
fn touches(ranges: &[(int4, u64, int4)], &(idx, off, sz): &(int4, u64, int4)) -> bool {
    ranges.iter().any(|&(ridx, roff, rsz)| idx == ridx && off < roff + rsz as u64 && roff < off + sz as u64)
}

fn key_of(a: &Address) -> Option<(int4, uintb)> {
    a.get_space().map(|sp| (sp.get_index(), a.get_offset()))
}

#[cfg(test)]
#[path = "kuna_callkeep/tests.rs"]
mod tests;
