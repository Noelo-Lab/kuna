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
//! function. A word an instruction loads from code a little after itself (an
//! ARM literal pool) counts as reached too. When every instruction that flow
//! reaches ends at or before the selection, the selection is past the owner's
//! code and the owner is dropped.
//!
//! Some code of a function is reached by no jump: an exception handler, a
//! landing pad or a catch continuation, which the unwinder enters through a
//! table, and a block the function only calls into. So the owner is also kept
//! while the image states a body for it that holds the selection (a sized
//! function symbol, or the `.eh_frame` FDE or `.pdata` record that starts at the
//! entry: `Architecture::kuna_function_bodies`); while it states none but the
//! image carries landing-pad tables (`.gcc_except_table`, `.ARM.extab`,
//! `__gcc_except_tab`), since a pad may sit anywhere in the extent; and whenever
//! an i386 flow installs an exception frame (a store to `fs:[0]`, in the
//! function or in a prologue helper it calls first), for the same reason.
//! Anything else the flow cannot follow (another computed jump, bytes that do
//! not decode, more than [`MAX_INSNS`] instructions) keeps the owner too, so
//! this only ever removes a note. The decodes are speculative: the decoder
//! context and the loader's read window are put back, so the decompile that
//! follows reads the image as it would have.

use super::*;

/// Instructions one owner's flow may visit before the owner is kept.
const MAX_INSNS: usize = 8192;
/// Words read from one jump table.
const MAX_TABLE_WORDS: u64 = 1024;
/// How far past a loading instruction a word it reads from code is still its
/// own literal pool (the reach of an ARM `ldr` from the pc).
const POOL_REACH: u64 = 4096;
/// The prologue bytes whose calls may be a frame-installing helper
/// (`__SEH_prolog4`, `__EH_prolog3`), and the instructions read of each.
const PROLOG_BYTES: u64 = 0x40;
const HELPER_INSNS: usize = 32;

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
        let frame = self.seh_frame_register();
        let pads = self.has_landing_pad_tables();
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
                let entry = owner.addr.get_offset();
                match self.stated_body_end(entry) {
                    Some(end) if want < end => return Some(owner),
                    None if pads => return Some(owner),
                    _ => {}
                }
                let past = self.flow_stays_below(entry, want, &starts, &code, frame.as_ref());
                (!past).then_some(owner)
            })
            .collect();
        if let Some(saved) = window {
            loader.borrow().restore_read_window(saved);
        }
        owners
    }

    /// Where the body the image states for the function at `entry` ends: a
    /// sized function symbol, or a single-function unwind record (`.eh_frame`
    /// FDE, `.pdata`, Go `pclntab`) starting at the entry; the later of the two.
    fn stated_body_end(&self, entry: u64) -> Option<u64> {
        let mask = self.isa_mask();
        let sizes = &self.arch().func_sizes;
        let at = sizes.partition_point(|&(at, _)| at & mask < entry);
        let symbol = sizes.get(at).filter(|&&(at, _)| at & mask == entry).map(|&(_, size)| entry + size);
        let bodies = &self.arch().kuna_function_bodies;
        let at = bodies.partition_point(|&(start, _)| start & mask < entry);
        let record = bodies.get(at).filter(|&&(start, _)| start & mask == entry).map(|&(_, end)| end);
        symbol.max(record)
    }

    /// Whether the image carries landing-pad tables, whose pads only the
    /// unwinder reaches.
    fn has_landing_pad_tables(&self) -> bool {
        self.image_metadata().is_some_and(|meta| {
            meta.sections.iter().any(|s| {
                s.name.starts_with(".gcc_except_table") || s.name.starts_with(".ARM.extab") || s.name == "__gcc_except_tab"
            })
        })
    }

    /// The register an i386 store to `fs:[0]` adds its offset to, which
    /// installs a Windows exception frame; `None` on any other target.
    fn seh_frame_register(&self) -> Option<VarnodeData> {
        let space = self.arch().manage().get_default_code_space()?;
        if space.get_addr_size() != 4 {
            return None;
        }
        self.arch().translate().get_register_data("FS_OFFSET").ok()
    }

    /// Whether every instruction the flow from `entry` reaches ends at or
    /// before `want`. `false` whenever the flow cannot be followed.
    fn flow_stays_below(
        &self,
        entry: u64,
        want: u64,
        starts: &[u64],
        code: &[(u64, u64)],
        frame: Option<&VarnodeData>,
    ) -> bool {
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
            if at.saturating_add(len) > want || self.reads_pool_past(&emit.ops, &space, at, want, code) {
                return false;
            }
            if let Some(frame) = frame {
                if Self::installs_frame(&emit.ops, frame)
                    || (at.wrapping_sub(entry) < PROLOG_BYTES && self.calls_frame_helper(&emit.ops, &space, frame))
                {
                    return false;
                }
            }
            let Some(next) = self.successors(&emit.ops, at + len, entry, want, starts, code) else {
                return false;
            };
            work.extend(next);
        }
        true
    }

    /// Whether the instruction at `at` loads a word from code after itself and
    /// within [`POOL_REACH`] that ends past `want`: its literal pool reaches the
    /// selection.
    fn reads_pool_past(
        &self,
        ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
        space: &Rc<AddrSpace>,
        at: u64,
        want: u64,
        code: &[(u64, u64)],
    ) -> bool {
        let pool = |base: u64, size: u32| {
            base > at
                && base - at <= POOL_REACH
                && base + u64::from(size) > want
                && code.iter().any(|&(start, stop)| start <= base && base < stop)
        };
        ops.iter().enumerate().any(|(k, (opc, out, ins))| match opc {
            OpCode::CPUI_LOAD => {
                let (Some(out), Some(address)) = (out, ins.get(1)) else { return false };
                matches!(Self::address_base(ops, k, address), Some((base, false)) if pool(base, out.size))
            }
            // A jump or call names its target; it reads nothing there.
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL => false,
            // A fixed memory operand (a Thumb `ldr rN,[pc,#imm]`).
            _ => ins.iter().any(|vn| {
                vn.space.as_ref().is_some_and(|sp| Rc::ptr_eq(sp, space)) && pool(vn.offset, vn.size)
            }),
        })
    }

    /// Whether one instruction stores to `fs:[0]`.
    fn installs_frame(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], frame: &VarnodeData) -> bool {
        ops.iter().enumerate().any(|(k, (opc, _, ins))| {
            *opc == OpCode::CPUI_STORE
                && ins.get(1).is_some_and(|address| match ops[..k].iter().rfind(|(_, out, _)| out.as_ref() == Some(address)) {
                    Some((OpCode::CPUI_INT_ADD, _, sum)) => {
                        sum.iter().any(|vn| vn == frame) && sum.iter().any(|vn| constant(vn) == Some(0))
                    }
                    Some((OpCode::CPUI_COPY, _, copied)) => copied.first() == Some(frame),
                    _ => address == frame,
                })
        })
    }

    /// Whether one instruction calls a helper whose straight-line start stores
    /// to `fs:[0]` (`__SEH_prolog4`, `__EH_prolog3`).
    fn calls_frame_helper(
        &self,
        ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
        space: &Rc<AddrSpace>,
        frame: &VarnodeData,
    ) -> bool {
        let Some(callee) = ops.iter().find_map(|(opc, _, ins)| {
            (*opc == OpCode::CPUI_CALL).then(|| ins.first().filter(|vn| constant(vn).is_none()))?
        }) else {
            return false;
        };
        let translate = self.arch().translate();
        let mut emit = OpsEmit::default();
        let mut at = callee.offset;
        for _ in 0..HELPER_INSNS {
            emit.ops.clear();
            let addr = Address::new(Rc::clone(space), at);
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                translate.one_instruction(&mut emit, &addr)
            }));
            let len = match decoded {
                Ok(Ok(len)) if len > 0 => len as u64,
                _ => return false,
            };
            if Self::installs_frame(&emit.ops, frame) {
                return true;
            }
            let branches = emit.ops.iter().any(|(opc, _, _)| {
                matches!(
                    opc,
                    OpCode::CPUI_BRANCH
                        | OpCode::CPUI_CBRANCH
                        | OpCode::CPUI_BRANCHIND
                        | OpCode::CPUI_CALL
                        | OpCode::CPUI_CALLIND
                        | OpCode::CPUI_RETURN
                )
            });
            if branches {
                return false;
            }
            at += len;
        }
        false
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
