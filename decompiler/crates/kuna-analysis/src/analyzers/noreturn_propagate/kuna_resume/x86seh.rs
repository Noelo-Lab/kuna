//! 32-bit x86 PE frame-based SEH.
//!
//! A function registers its handler at run time: it pushes an
//! `EXCEPTION_REGISTRATION` record and stores the record's address at `fs:[0]`,
//! itself or through a helper (`_SEH_prolog4`, `_EH_prolog3`, ...) that stores
//! the record its caller pushed and returns. The handler's scope table or
//! `FuncInfo` is named only by that record's operands, so a function that
//! registers a frame is refused. A helper is a function named like one, or one
//! that stores to `fs:[0]` exactly once and returns; a function whose own
//! prolog and epilog store there (install and restore) is not a helper, so its
//! callers are not refused for calling it.

use std::collections::BTreeSet;

use crate::listing::model::Insn;
use crate::listing::Listing;

use super::Names;

const REGISTERS: &str = "it registers an x86 SEH frame at fs:[0], whose handler kuna does not decode";

/// The functions that register a frame for their caller.
#[derive(Debug, Default)]
pub(super) struct Frames {
    helpers: BTreeSet<u64>,
    /// Some function registers a frame, itself or through a helper.
    any: bool,
}

impl Frames {
    pub(super) fn new(listing: &Listing, names: &Names) -> Frames {
        let mut helpers = BTreeSet::new();
        let mut any = false;
        for (&entry, _) in listing.functions() {
            if names.at(entry).iter().any(|name| name.starts_with("SEH_prolog") || name.starts_with("EH_prolog")) {
                helpers.insert(entry);
                continue;
            }
            let next = listing.next_function_after(entry).map(|f| f.entry);
            let mut stores = 0usize;
            let mut returns = false;
            for (_, insn) in listing.instructions_in_range(entry, next) {
                stores += usize::from(writes_fs0(insn));
                returns |= insn.flow.is_terminal;
            }
            any |= stores > 0;
            if stores == 1 && returns {
                helpers.insert(entry);
            }
        }
        any |= !helpers.is_empty();
        Frames { helpers, any }
    }

    pub(super) fn any(&self) -> bool {
        self.any
    }

    pub(super) fn helper_count(&self) -> usize {
        self.helpers.len()
    }

    /// Does `insn` register a frame (a store to `fs:[0]`, or a call to a helper)?
    pub(super) fn registers(&self, insn: &Insn) -> Option<&'static str> {
        let helper = insn.flow.is_call && insn.calls().iter().any(|target| self.helpers.contains(target));
        (helper || writes_fs0(insn)).then_some(REGISTERS)
    }
}

/// Does `insn` reach the exception list head, `fs:[0]`? A store there, a
/// store through an `fs:` address held in a register, or a read of the TEB's
/// self pointer (`fs:[0x18]`), through which the head is also written. The
/// SLEIGH x86 text names the destination first: `MOV dword ptr FS:[0x0],ECX`.
pub(super) fn writes_fs0(insn: &Insn) -> bool {
    let operands = insn.operands.to_ascii_uppercase().replace(' ', "");
    if fs_offset(&operands).contains(&Some(0x18)) {
        return true;
    }
    let mnemonic = insn.mnemonic.as_str().trim().to_ascii_uppercase();
    if ["PUSH", "CMP", "TEST"].contains(&mnemonic.as_str()) {
        return false;
    }
    let destination = operands.split(',').next().unwrap_or("");
    fs_offset(destination).iter().any(|&offset| offset.is_none_or(|offset| offset == 0))
}

/// The offset of every `FS:[...]` operand in `text`: `None` when it is not a
/// constant.
fn fs_offset(text: &str) -> Vec<Option<u64>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("FS:[") {
        rest = &rest[at + 4..];
        let inner = &rest[..rest.find(']').unwrap_or(rest.len())];
        out.push(inner.strip_prefix("0X").and_then(|hex| u64::from_str_radix(hex, 16).ok()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insn(mnemonic: &str, operands: &str) -> Insn {
        Insn {
            addr: 0,
            len: 7,
            call_count: 0,
            fall_through: Some(7),
            flow: crate::listing::model::FlowType { has_fallthrough: true, ..Default::default() },
            flows: vec![],
            mnemonic: mnemonic.into(),
            operands: operands.into(),
            pcode: None,
        }
    }

    #[test]
    fn a_store_to_the_exception_list_head_registers_a_frame() {
        assert!(writes_fs0(&insn("MOV", "dword ptr FS:[0x0],ECX")));
        assert!(writes_fs0(&insn("POP", "dword ptr FS:[0x0]")));
        assert!(writes_fs0(&insn("MOV", "dword ptr FS:[EAX],ESP")));
        assert!(writes_fs0(&insn("MOV", "EAX,dword ptr FS:[0x18]")));
    }

    #[test]
    fn reading_the_head_or_another_teb_field_does_not() {
        assert!(!writes_fs0(&insn("MOV", "EDX,dword ptr FS:[0x0]")));
        assert!(!writes_fs0(&insn("PUSH", "dword ptr FS:[0x0]")));
        assert!(!writes_fs0(&insn("MOV", "EAX,dword ptr FS:[0x2c]")));
        assert!(!writes_fs0(&insn("MOV", "dword ptr [EBP + -0x1c],EDX")));
    }
}
