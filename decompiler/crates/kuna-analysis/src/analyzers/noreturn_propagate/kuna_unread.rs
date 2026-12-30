//! (kuna) Code of a function the Listing has not read.
//!
//! The Listing decodes what a flow it follows reaches. Three things a no-return
//! proof has to walk are often not among it: a landing pad, which only the
//! unwinder enters; the code after a wait for an interrupt, whose p-code is a
//! branch to itself; and the cases of a jump table. [`Unread`] reads them from
//! the image when a proof needs them, and adds nothing to the Listing.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;

use crate::listing::decode::{decode_flow, mnemonic_at};
use crate::listing::model::Insn;
use crate::listing::{BoundedSwitches, Listing};
use crate::pass::AnalysisCtx;

/// The most instructions read for one image.
const MAX_INSNS: usize = 1 << 17;

pub(super) struct Unread<'a> {
    source: Option<Source<'a>>,
    insns: RefCell<BTreeMap<u64, Option<Rc<Insn>>>>,
    left: Cell<usize>,
}

struct Source<'a> {
    arch: &'a Architecture,
    listing: &'a Listing,
    code: Rc<AddrSpace>,
    switches: OnceCell<Option<BoundedSwitches>>,
}

impl<'a> Unread<'a> {
    /// Nothing can be read.
    pub(super) fn none() -> Self {
        Unread { source: None, insns: RefCell::default(), left: Cell::new(0) }
    }

    pub(super) fn of_image(ctx: &AnalysisCtx<'a>) -> Self {
        // An address no flow reaches has no ARM/Thumb mode of its own.
        let modeless = !ctx.arch.archid.starts_with("ARM:");
        let source = ctx.listing.filter(|_| modeless).and_then(|listing| {
            let code = Rc::clone(ctx.arch.manage().get_default_code_space()?);
            Some(Source { arch: ctx.arch, listing, code, switches: OnceCell::new() })
        });
        Unread { source, insns: RefCell::default(), left: Cell::new(MAX_INSNS) }
    }

    /// The control flow of the instruction at `vma`, without its text.
    pub(super) fn at(&self, vma: u64) -> Option<Rc<Insn>> {
        let source = self.source.as_ref()?;
        if let Some(known) = self.insns.borrow().get(&vma) {
            return known.clone();
        }
        self.left.set(self.left.get().checked_sub(1)?);
        let inside = source.listing.exec_ranges().iter().any(|&(lo, hi)| (lo..hi).contains(&vma));
        let read = inside.then(|| source.read(vma)).flatten().map(Rc::new);
        self.insns.borrow_mut().insert(vma, read.clone());
        read
    }

    /// Is `insn`, which branches to itself, a jump (`for (;;);`) and not a wait
    /// for an interrupt? SLEIGH lifts x86 `HLT` and `JMP .` to the same p-code.
    pub(super) fn is_jump(&self, insn: &Insn) -> bool {
        let text;
        let name = if insn.mnemonic.is_empty() {
            let Some(source) = &self.source else { return false };
            text = mnemonic_at(source.arch.translate(), insn.addr, &source.code);
            text.as_str()
        } else {
            insn.mnemonic.as_str()
        };
        jumps(name)
    }

    /// Every target of the computed jump at `vma`, when its table and the check
    /// that bounds it are proven, with the first instruction of the chain the
    /// proof read: an entry into the chain past that one voids it.
    pub(super) fn cases(&self, walked: &BTreeSet<u64>, vma: u64) -> Option<(u64, Vec<u64>)> {
        let source = self.source.as_ref()?;
        let tables = source.switches.get_or_init(|| BoundedSwitches::from_loader(source.arch, &source.code)).as_ref()?;
        let walked: HashSet<u64> = walked.iter().copied().collect();
        tables.prove_targets(source.arch, source.arch.translate(), &source.code, &walked, vma)
    }
}

impl Source<'_> {
    fn read(&self, vma: u64) -> Option<Insn> {
        let translate = self.arch.translate();
        // A probe must not write the context the Listing decoded under.
        let _scope = translate.decode_context_scope();
        let (len, flow) = decode_flow(translate, vma, &self.code).ok()?;
        Some(Insn {
            addr: vma,
            len,
            call_count: u32::try_from(flow.call_count).ok()?,
            fall_through: flow.fall_through,
            flow: flow.flow,
            flows: flow.flows,
            mnemonic: "".into(),
            operands: String::new(),
            pcode: None,
        })
    }
}

/// `JMP`, `J`, `B`, `BRA` and their sized or relative forms, not `BRK`.
fn jumps(mnemonic: &str) -> bool {
    let name = mnemonic.to_ascii_uppercase();
    let name = name.split(['.', ',']).next().unwrap_or("");
    name.starts_with('J') || matches!(name, "B" | "BRA" | "BR" | "BAL" | "BA" | "C" | "RJMP" | "SJMP" | "LJMP" | "AJMP")
}

#[cfg(test)]
mod tests {
    use super::jumps;

    #[test]
    fn a_wait_is_not_a_jump() {
        for name in ["JMP", "J", "b", "b.w", "BRA", "rjmp", "jal"] {
            assert!(jumps(name), "{name}");
        }
        for name in ["HLT", "HALT", "WAIT", "SLEEP", "BRK", "BREAK", "STANDBY", ""] {
            assert!(!jumps(name), "{name}");
        }
    }
}
