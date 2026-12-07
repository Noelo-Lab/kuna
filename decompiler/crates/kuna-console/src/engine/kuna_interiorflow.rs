//! (kuna #2122) A selection past the code of the function in front of it is not
//! interior to that function.
//!
//! The interior note names the inventory entry whose extent holds a selection.
//! An extent runs to the next entry the load knows, and a load that skips
//! discovery for latency (an address selection, the text `decompile`) knows
//! fewer entries than `kuna functions` lists, so the extent of the entry in
//! front can reach over a function that load did not find.
//! [`ConsoleProgram::selection_owners`] keeps an owner only while its own flow
//! may reach the selection. The flow runs from the entry through jumps and
//! fall-throughs, with calls returning. A jump to another entry is a tail call
//! and ends the path. An x86 jump through a table at a fixed address reaches
//! every word of the table that names code, and the table's own bytes count as
//! reached; a jump through one fixed word that names no code leaves the
//! function. When every instruction that flow reaches ends at or before the
//! selection, the selection is past the owner's code and the owner is dropped.
//! Anything else the flow cannot follow (another computed jump, bytes that do
//! not decode, more than [`MAX_INSNS`] instructions) keeps the owner, so this
//! only ever removes a note. The decodes are speculative: the decoder context
//! and the loader's read window are put back, so the decompile that follows
//! reads the image as it would have.

use super::*;

/// Instructions one owner's flow may visit before the owner is kept.
const MAX_INSNS: usize = 8192;
/// Words read from one jump table.
const MAX_TABLE_WORDS: u64 = 1024;

/// One instruction's p-code, every op whole.
#[derive(Default)]
struct OpsEmit {
    ops: Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>,
}

impl kuna_sleigh::translate::PcodeEmit for OpsEmit {
    fn dump(&mut self, _addr: &Address, opc: OpCode, outvar: Option<&VarnodeData>, vars: &[VarnodeData]) {
        self.ops.push((opc, outvar.cloned(), vars.to_vec()));
    }
}

fn constant(vn: &VarnodeData) -> Option<u64> {
    let space = vn.space.as_ref()?;
    (space.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT).then_some(vn.offset)
}

/// Where a computed jump goes.
enum Computed {
    /// The words of a table, or the one word of a fixed slot that names code.
    Targets(Vec<u64>),
    /// Through a fixed slot that names no code, or into a trap: no successor.
    Leaves,
}

impl ConsoleProgram {
    /// [`Self::entries_containing`], less each owner whose own flow stays
    /// below the address: what the interior note names.
    pub fn selection_owners(&self, vmas: &[u64]) -> Vec<Option<FunctionEntry>> {
        let owners = self.entries_containing(vmas);
        if owners.iter().all(Option::is_none) {
            return owners;
        }
        let starts = self.entry_offsets();
        let code = crate::funcextent::spans(&self.sections(), &self.segments());
        // The reads are speculative: put the loader's staging window back, so
        // a later read whose first byte is unmapped answers as it would have.
        let loader = self.arch().translate().loader_rc();
        let window = loader.try_borrow().ok().and_then(|image| image.read_window());
        let owners = vmas
            .iter()
            .zip(owners)
            .map(|(&vma, owner)| {
                let owner = owner?;
                let want = self.thumb_normalized(vma);
                let past = self.flow_stays_below(owner.addr.get_offset(), want, &starts, &code);
                (!past).then_some(owner)
            })
            .collect();
        if let Some(saved) = window {
            loader.borrow().restore_read_window(saved);
        }
        owners
    }

    /// Whether every instruction the flow from `entry` reaches ends at or
    /// before `want`. `false` whenever the flow cannot be followed.
    fn flow_stays_below(&self, entry: u64, want: u64, starts: &[u64], code: &[(u64, u64)]) -> bool {
        let Some(space) = self.arch().manage().get_default_code_space().cloned() else { return false };
        let translate = self.arch().translate();
        let _context = translate.decode_context_scope();
        let mut seen = BTreeSet::new();
        let mut work = vec![entry];
        let mut emit = OpsEmit::default();
        while let Some(at) = work.pop() {
            if at >= want {
                return false;
            }
            if !seen.insert(at) {
                continue;
            }
            if seen.len() > MAX_INSNS {
                return false;
            }
            emit.ops.clear();
            let addr = Address::new(Rc::clone(&space), at);
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                translate.one_instruction(&mut emit, &addr)
            }));
            let len = match decoded {
                Ok(Ok(len)) if len > 0 => len as u64,
                _ => return false,
            };
            if at.saturating_add(len) > want {
                return false;
            }
            let Some(next) = self.successors(&emit.ops, at + len, entry, want, starts, code) else {
                return false;
            };
            work.extend(next);
        }
        true
    }

    /// The addresses control reaches after one instruction ending at `end`;
    /// `None` when that is unknown.
    fn successors(
        &self,
        ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
        end: u64,
        entry: u64,
        want: u64,
        starts: &[u64],
        code: &[(u64, u64)],
    ) -> Option<Vec<u64>> {
        let mut next = Vec::new();
        let mut internal = false;
        for (at, (opc, _, ins)) in ops.iter().enumerate() {
            match opc {
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    let target = ins.first()?;
                    if constant(target).is_some() {
                        internal = true;
                        continue;
                    }
                    let to = self.thumb_normalized(target.offset);
                    let tail = *opc == OpCode::CPUI_BRANCH && to != entry && starts.binary_search(&to).is_ok();
                    if !tail {
                        next.push(to);
                    }
                }
                OpCode::CPUI_BRANCHIND => match self.computed_jump(ops, at, want, code)? {
                    Computed::Targets(targets) => next.extend(targets),
                    Computed::Leaves => {}
                },
                _ => {}
            }
        }
        let terminal = match ops.last() {
            Some((OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND, _, _)) => true,
            Some((OpCode::CPUI_BRANCH, _, ins)) => ins.first().is_some_and(|t| constant(t).is_none()),
            _ => false,
        };
        if !terminal || internal {
            next.push(end);
        }
        Some(next)
    }

    /// The successors of the computed jump `ops[at]`, `None` when the flow
    /// cannot follow it.
    fn computed_jump(
        &self,
        ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
        at: usize,
        want: u64,
        code: &[(u64, u64)],
    ) -> Option<Computed> {
        let target = ops[at].2.first()?;
        let def = ops[..at].iter().rposition(|(_, out, _)| out.as_ref() == Some(target))?;
        let (opc, out, ins) = &ops[def];
        match opc {
            // A trap (`ud2`) names no successor.
            OpCode::CPUI_CALLOTHER => return Some(Computed::Leaves),
            OpCode::CPUI_LOAD => {}
            _ => return None,
        }
        let size = u64::from(out.as_ref()?.size);
        if size != 4 && size != 8 {
            return None;
        }
        let (base, indexed) = Self::address_base(ops, def, ins.get(1)?)?;
        let in_code = |vma: u64| code.iter().any(|&(start, stop)| start <= vma && vma < stop);
        let word = |vma: u64| -> Option<u64> {
            let bytes = self.read_bytes(vma, size as usize)?;
            let mut value = 0u64;
            let big = self.arch().translate().is_big_endian();
            for k in 0..bytes.len() {
                let byte = if big { bytes[k] } else { bytes[bytes.len() - 1 - k] };
                value = (value << 8) | u64::from(byte);
            }
            Some(self.thumb_normalized(value))
        };
        // Words the jump reads out of code are the owner's bytes too.
        let reaches_past = |end: u64| in_code(base) && end > want;
        if !indexed {
            if reaches_past(base + size) {
                return None;
            }
            return Some(match word(base).filter(|&to| in_code(to)) {
                Some(to) => Computed::Targets(vec![to]),
                None => Computed::Leaves,
            });
        }
        let mut targets = Vec::new();
        for k in 0..MAX_TABLE_WORDS {
            match word(base + k * size).filter(|&to| in_code(to)) {
                Some(to) => targets.push(to),
                None => break,
            }
        }
        if targets.is_empty() || reaches_past(base + targets.len() as u64 * size) {
            return None;
        }
        Some(Computed::Targets(targets))
    }

    /// The fixed part of an address the ops before `before` compute into `vn`,
    /// and whether a register index is added to it.
    fn address_base(
        ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
        before: usize,
        vn: &VarnodeData,
    ) -> Option<(u64, bool)> {
        if let Some(value) = constant(vn) {
            return Some((value, false));
        }
        let Some(def) = ops[..before].iter().rposition(|(_, out, _)| out.as_ref() == Some(vn)) else {
            // A register the instruction reads: an index, never a base.
            return Some((0, true));
        };
        let (opc, _, ins) = &ops[def];
        match opc {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
                Self::address_base(ops, def, ins.first()?)
            }
            OpCode::CPUI_INT_ADD => {
                let (a, ai) = Self::address_base(ops, def, ins.first()?)?;
                let (b, bi) = Self::address_base(ops, def, ins.get(1)?)?;
                Some((a.wrapping_add(b), ai || bi))
            }
            OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT => {
                let scaled = Self::address_base(ops, def, ins.first()?)?;
                (scaled.1 && constant(ins.get(1)?).is_some()).then_some((0, true))
            }
            _ => None,
        }
    }
}
