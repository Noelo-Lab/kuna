//! (kuna `--assert callee`, console `override indirect`) State where an
//! indirect call goes.
//!
//! A reader who knows the destination of `call *(%rax)` states it as
//! `callee [<func>::]<callsite> <name|address>`. [`plant`] checks the fact
//! against the image and parks it for the engine
//! (`kuna_decomp::kuna_calleeoverride`), which rebuilds the call as a direct
//! call so the callee's name and prototype apply to it.
//!
//! The call site must decode to a single indirect call or indirect jump; a direct
//! call, an instruction with several, any other instruction and a destination
//! that is not a function are refused.

use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};

use crate::engine::{ConsoleProgram, EntryLookupError, EntrySelector};

/// The p-code control transfers of one decoded instruction.
#[derive(Default)]
struct Transfers {
    direct_call: bool,
    indirect_calls: usize,
    indirect_jumps: usize,
}

impl PcodeEmit for Transfers {
    fn dump(&mut self, _addr: &Address, opc: OpCode, _out: Option<&VarnodeData>, _vars: &[VarnodeData]) {
        match opc {
            OpCode::CPUI_CALL => self.direct_call = true,
            OpCode::CPUI_CALLIND => self.indirect_calls += 1,
            OpCode::CPUI_BRANCHIND => self.indirect_jumps += 1,
            _ => {}
        }
    }
}

fn transfers(trans: &dyn Translate, site: &Address, display: u64) -> Result<Transfers, String> {
    let mut seen = Transfers::default();
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        trans.one_instruction(&mut seen, site)
    }));
    if !matches!(decoded, Ok(Ok(len)) if len > 0) {
        return Err(format!("no instruction decodes at {display:#x}"));
    }
    Ok(seen)
}

/// A register contract at a pointer call does not identify a destination.
pub(crate) fn require_pointer_call(prog: &ConsoleProgram, site: &Address) -> Result<(), String> {
    let seen = transfers(prog.arch().translate(), site, prog.output_address_offset(site))?;
    if seen.indirect_calls != 1 || seen.direct_call || seen.indirect_jumps != 0 {
        return Err("keeps @<site> requires a single indirect call".into());
    }
    Ok(())
}

impl Transfers {
    /// The fact is kept by address, so the instruction must have a single
    /// transfer it can mean.
    fn admit(&self, site: u64) -> Result<(), String> {
        if self.indirect_calls + self.indirect_jumps > 1 {
            Err(format!("the instruction at {site:#x} has several indirect calls or jumps"))
        } else if self.indirect_calls == 1 || (self.indirect_jumps == 1 && !self.direct_call) {
            Ok(())
        } else if self.direct_call {
            Err(format!("the instruction at {site:#x} is a direct call; its destination is already known"))
        } else {
            Err(format!("the instruction at {site:#x} is not a call"))
        }
    }
}

/// The entry of the function `token` names: a function name, or a `0x` address
/// that is a function entry.
fn callee_entry(prog: &ConsoleProgram, token: &str) -> Result<Address, String> {
    match EntrySelector::parse(token) {
        EntrySelector::Numeric(vma) => prog
            .find_entry_at(prog.input_code_offset(vma).map_err(|e| e.explain().to_string())?)
            .map(|entry| entry.addr)
            .ok_or_else(|| format!("{vma:#x} is not a function entry")),
        selector => match prog.resolve_entry(&selector) {
            Ok(entry) => Ok(entry.addr),
            Err(EntryLookupError::NotFound { .. }) => Err(format!("{token:?} does not name a function")),
            Err(other) => Err(other.diagnostic(prog, None)),
        },
    }
}

/// Park the fact that the indirect call at `site`, in the function entered at
/// `entry`, goes to the function `callee` names.
pub fn plant(
    prog: &mut ConsoleProgram,
    entry: &Address,
    site: &Address,
    callee: &str,
) -> Result<(), String> {
    crate::jump_targets::require_unstated(prog, site)?;
    let display = prog.output_address_offset(site);
    transfers(prog.arch().translate(), site, display)?.admit(display)?;
    let target = callee_entry(prog, callee)?;
    prog.arch_mut()
        .kuna_callee_overrides
        .entry(entry.clone())
        .or_default()
        .insert(site.clone(), target);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Transfers;

    #[test]
    fn a_callee_needs_one_transfer_it_can_mean() {
        let seen = |direct_call, indirect_calls, indirect_jumps| {
            Transfers { direct_call, indirect_calls, indirect_jumps }.admit(0x1014)
        };
        assert!(seen(false, 1, 0).is_ok() && seen(false, 0, 1).is_ok() && seen(true, 1, 0).is_ok());
        for (calls, jumps) in [(0, 2), (2, 0), (1, 1)] {
            assert!(seen(false, calls, jumps).unwrap_err().contains("several"), "{calls} {jumps}");
        }
        assert!(seen(true, 0, 1).unwrap_err().contains("direct call"));
        assert!(seen(false, 0, 0).unwrap_err().contains("not a call"));
    }
}
