//! Prove which older issue slots can overlap a Carmel D2 reset.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::{address::Address, error::{KunaError, KunaResult}};
use kuna_num::opcodes::OpCode;

use crate::{context::OpId, flow::VisitedMap, funcdata::Funcdata, op::pcodeop_flags, typeop::type_op_for};

#[derive(Clone, Copy)]
enum Stage {
    Ra,
    Of,
    Ex,
    Wb,
}

#[derive(Clone, Copy)]
pub(super) enum Execute {
    Register(OpId),
    Data(OpId),
    AddressOnly(OpId),
}

#[derive(Default)]
pub(super) struct IssueEffects {
    pub idle: bool,
    pub execute: Option<Execute>,
    pub operand_fetch: Option<OpId>,
    pub staged_data: Option<OpId>,
    pub reset_ex_end: Option<OpId>,
    pub reset_admission: Option<OpId>,
    pub reset_exit: Option<OpId>,
}

pub(super) enum AddressAdmission {
    Entry,
    History,
}

#[derive(Default)]
pub(super) struct Overlap {
    pub canceled: BTreeSet<OpId>,
    pub admission: BTreeMap<OpId, AddressAdmission>,
    pub claimed_wb: BTreeSet<OpId>,
    pub qualified_fetch: BTreeMap<OpId, OpId>,
    pub guarded_data: BTreeSet<u64>,
    pub early_admission: BTreeMap<OpId, usize>,
    pub stopped: bool,
}

pub(super) type IssueEdges<'a> = BTreeMap<u64, Option<&'a Address>>;

fn add_edge<'a>(edges: &mut IssueEdges<'a>, from: &Address, to: Option<&'a Address>) {
    if to == Some(from) {
        return;
    }
    edges.entry(from.get_offset()).and_modify(|other| {
        if *other != to {
            *other = None;
        }
    }).or_insert(to);
}

/// Visit logical issue edges, ignoring the internal branches of one p-code expansion.
pub(super) fn issue_edges(fd: &Funcdata) -> (IssueEdges<'_>, IssueEdges<'_>) {
    let address = |id| fd.obank().get(id).unwrap().get_addr();
    let mut incoming = BTreeMap::new();
    let mut outgoing = BTreeMap::new();
    let mut link = |from, to| {
        add_edge(&mut incoming, to, from);
        if let Some(from) = from {
            add_edge(&mut outgoing, from, Some(to));
        }
    };
    let graph = fd.bblocks_ref();
    for index in 0..fd.bblocks_get_size() {
        let block = fd.bblocks_get_block(index);
        let mut prior = None;
        let mut op = fd.bb_op_head(block);
        if let Some(head) = op {
            let edges = graph.block(block);
            for edge in 0..edges.size_in() {
                let from = fd.bb_op_tail(edges.get_in(edge)).map(address);
                link(from, address(head));
            }
        }
        while let Some(id) = op {
            let addr = address(id);
            if let Some(from) = prior {
                link(Some(from), addr);
            }
            prior = Some(addr);
            op = fd.bb_op_next(id);
        }
    }
    (incoming, outgoing)
}

/// Move only the straight-line control effects, not the physical issue marker.
fn d2_before_ex(fd: &mut Funcdata, d2: OpId, end: OpId, ex: OpId, qualified: bool) -> KunaResult<()> {
    if fd.obank().get(d2).unwrap().get_parent() != fd.obank().get(end).unwrap().get_parent() {
        return Err(KunaError::lowlevel("Nonlinear Carmel RESET control effects"));
    }
    let mut op = fd.bb_op_next(d2);
    while let Some(id) = op {
        if id == end {
            return Ok(());
        }
        op = fd.bb_op_next(id);
        if qualified {
            // Keep architectural issue addresses intact for the CE and DATA proofs.
            rehome(fd, id, ex)?;
        } else {
            fd.op_uninsert(id);
            fd.op_insert_before(id, ex);
        }
    }
    Err(KunaError::lowlevel("Unterminated Carmel RESET control effects"))
}

fn rehome(fd: &mut Funcdata, id: OpId, before: OpId) -> KunaResult<OpId> {
    let op = fd.obank().get(id).unwrap();
    let (opcode, count, output) = (op.code(), op.num_input(), op.get_out());
    let moved = fd.new_op(count, fd.obank().get(before).unwrap().get_addr().clone());
    fd.op_set_opcode(moved, type_op_for(opcode));
    for i in 0..count {
        let input = fd.obank().get(id).unwrap().get_in(i).unwrap();
        fd.op_unset_input(id, i);
        fd.op_set_input(moved, input, i)?;
    }
    if let Some(output) = output {
        fd.op_move_output(moved, output)?;
    }
    fd.op_insert_before(moved, before);
    fd.op_destroy(id);
    Ok(moved)
}

fn stop_unproved_active_edge(fd: &mut Funcdata, marker: OpId) -> KunaResult<()> {
    let op = fd.obank().get(marker).unwrap();
    let block = op.get_parent().unwrap();
    let tail = fd.bb_op_tail(block).unwrap();
    let valid_tail = tail == marker || (fd.bb_op_next(marker) == Some(tail)
        && fd.obank().get(tail).unwrap().code() == OpCode::CPUI_BRANCH);
    if !valid_tail || fd.bblocks_ref().block(block).size_out() != 1 {
        return Err(KunaError::lowlevel("Nonlinear Carmel RESET continuation"));
    }
    fd.branch_remove_internal(block, 0)?;
    if tail != marker {
        fd.op_destroy(tail);
    }
    let halt = fd.new_op(1, fd.obank().get(marker).unwrap().get_addr().clone());
    fd.op_set_opcode(halt, type_op_for(OpCode::CPUI_RETURN));
    let placeholder = fd.new_constant(4, 1);
    fd.op_set_input(halt, placeholder, 0)?;
    fd.op_mark_halt(halt, pcodeop_flags::unimplemented)?;
    fd.op_insert_after(halt, marker);
    Ok(())
}

fn wb_after_operand_fetch(fd: &mut Funcdata, mark: OpId, ex: OpId) -> KunaResult<()> {
    let store = fd.bb_op_next(mark).filter(|&id| fd.obank().get(id).is_some_and(|op|
        op.code() == OpCode::CPUI_STORE && op.get_addr() == fd.obank().get(mark).unwrap().get_addr()))
        .ok_or_else(|| KunaError::lowlevel("Missing Carmel staged DATA write"))?;
    fd.op_uninsert(store);
    fd.op_insert_before(store, ex);
    Ok(())
}

pub(super) fn lower_control(fd: &mut Funcdata, visits: &VisitedMap, resets: &[OpId],
                            effects: &BTreeMap<u64, IssueEffects>) -> KunaResult<Overlap> {
    let (incoming, outgoing) = issue_edges(fd);
    let entry = fd.get_address();
    let mut reorder = Vec::new();
    let mut active_stops = Vec::new();
    let mut overlap = Overlap::default();
    for &id in resets {
        let address = fd.obank().get(id).unwrap().get_addr();
        let mut current = address;
        let issue = effects.get(&address.get_offset());
        let Some(end) = issue.and_then(|issue| issue.reset_ex_end) else {
            return Err(KunaError::lowlevel("Missing Carmel RESET execution controls"));
        };
        let qualifier = issue.and_then(|issue| issue.reset_admission);
        let mut fetches = [None; 2];
        let mut early = None;
        let mut execute = None;
        let mut wb = None;
        let mut stages = [Stage::Ra, Stage::Of, Stage::Ex, Stage::Wb].into_iter();
        let proved = loop {
            let Some(stage) = stages.next() else { break true };
            let prior = match incoming.get(&current.get_offset()) {
                Some(Some(prior)) if outgoing.get(&prior.get_offset()) == Some(&Some(current))
                    && visits.get(*prior).is_some_and(|visit|
                        *prior + i64::from(visit.size) == *current) => *prior,
                None if current == entry => {
                    // A nonzero entry needs both younger stages filled to avoid its startup alias.
                    break entry.get_offset() == 0 || matches!(stage, Stage::Ex | Stage::Wb);
                }
                _ => break false,
            };
            let Some(issue) = effects.get(&prior.get_offset()) else { break false };
            if !issue.idle {
                match stage {
                    Stage::Ra if prior.get_offset() == 0 => {
                        // At physical RA zero the entry EX survives.
                        if prior == entry && !incoming.contains_key(&0) {
                            if let Some(ex @ (Execute::Register(mark) | Execute::AddressOnly(mark))) = issue.execute {
                                current = prior;
                                execute = Some(ex);
                                early = Some((mark, 1));
                                break true;
                            }
                        }
                        break false;
                    }
                    Stage::Ra | Stage::Of => {
                        let Some(fetch) = issue.operand_fetch else { break false };
                        let index = usize::from(matches!(stage, Stage::Of));
                        fetches[index] = Some(fetch);
                        early = Some((fetch, index + 1));
                    }
                    Stage::Ex => {
                        let Some(ex) = issue.execute else { break false };
                        let mark = match ex {
                            Execute::Register(mark) | Execute::Data(mark) | Execute::AddressOnly(mark) => mark,
                        };
                        execute = Some(ex);
                        early = Some((mark, 3));
                    }
                    Stage::Wb => {
                        wb = issue.staged_data;
                        if wb.is_none() {
                            break false;
                        }
                    }
                }
            }
            current = prior;
        };
        let cold_qualified = !proved && qualifier.is_some() && address == entry
            && !incoming.contains_key(&entry.get_offset());
        if (!proved && !cold_qualified)
            || (qualifier.is_some() && matches!(execute, Some(Execute::Data(_) | Execute::AddressOnly(_))))
            || (qualifier.is_some() && wb.is_some() && fetches.iter().any(Option::is_some))
        {
            return Err(KunaError::lowlevel(format!("Unproved Carmel RESET retirement window at CODE {:#x}",
                                                  address.get_offset() / 3)));
        }
        if let Some(gate) = qualifier {
            overlap.guarded_data.extend(fetches.iter().flatten().map(|&fetch|
                fd.obank().get(fetch).unwrap().get_addr().get_offset()));
            if let Some(Some(next)) = outgoing.get(&address.get_offset()) {
                if visits.get(address).is_some_and(|visit| address + i64::from(visit.size) == **next) {
                    overlap.guarded_data.insert(next.get_offset());
                }
            }
            let (mark, ahead) = early.unwrap_or((gate, 0));
            if cold_qualified {
                active_stops.push(issue.and_then(|issue| issue.reset_exit).ok_or_else(||
                    KunaError::lowlevel("Missing Carmel RESET continuation"))?);
            }
            reorder.push((id, end, execute, wb, Some((gate, mark, ahead)), fetches));
            continue;
        }
        overlap.canceled.extend(fetches.into_iter().flatten());
        if let Some(mark) = wb {
            overlap.claimed_wb.insert(mark);
        }
        match execute {
            Some(Execute::AddressOnly(mark)) => {
                let sample = if current == entry && !incoming.contains_key(&entry.get_offset()) {
                    AddressAdmission::Entry
                } else {
                    AddressAdmission::History
                };
                overlap.admission.insert(mark, sample);
            }
            Some(Execute::Register(_) | Execute::Data(_)) => {
                reorder.push((id, end, execute, wb, None, fetches));
            }
            None => {}
        }
    }
    for (d2, end, execute, wb, gate, fetches) in reorder {
        if let Some((gate, mark, ahead)) = gate {
            let gate = if gate == mark { gate } else { rehome(fd, gate, mark)? };
            overlap.early_admission.insert(gate, ahead);
            for fetch in fetches.into_iter().flatten() {
                if overlap.qualified_fetch.insert(fetch, gate).is_some() || overlap.canceled.contains(&fetch) {
                    return Err(KunaError::lowlevel("Overlapping Carmel RESET cancellation windows"));
                }
            }
        }
        match execute {
            Some(Execute::Data(ex)) => {
                if let Some(mark) = wb {
                    wb_after_operand_fetch(fd, mark, ex)?;
                }
                d2_before_ex(fd, d2, end, ex, false)?;
            }
            Some(Execute::Register(ex)) => d2_before_ex(fd, d2, end, ex, gate.is_some())?,
            _ => {}
        }
    }
    for marker in active_stops {
        stop_unproved_active_edge(fd, marker)?;
        overlap.stopped = true;
    }
    for &id in resets {
        fd.op_destroy(id);
    }
    Ok(overlap)
}
