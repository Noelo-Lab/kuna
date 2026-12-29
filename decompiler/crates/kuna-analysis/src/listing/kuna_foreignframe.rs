//! (kuna) i386 code that uses or tears down a stack frame it never built is a
//! block of the function around it, not a function (P1 code/data partition).
//!
//! A block MSVC keeps apart from its function's straight line (an exception
//! filter or handler, the code a `jmp` hops to behind a `__finally` body) reads
//! its locals through the `EBP` the function set, and an epilogue pops what the
//! function pushed. A function's own code does neither before it has set `EBP`
//! or pushed something itself.

use std::collections::BTreeSet;

use super::FlowKind;

/// Instruction cap on the flow read from one address (`followSubFlows`' 4000).
const MAX_INSNS: usize = 4000;

/// One instruction, as [`foreign_frame`] reads it.
pub(crate) struct FrameInsn {
    /// Lower case.
    mnemonic: String,
    /// Lower case, without blanks.
    operands: String,
    kind: FlowKind,
    is_call: bool,
    next: Vec<u64>,
}

impl FrameInsn {
    pub(crate) fn new(
        mnemonic: &str,
        operands: &str,
        kind: FlowKind,
        is_call: bool,
        next: impl Iterator<Item = u64>,
    ) -> FrameInsn {
        FrameInsn {
            mnemonic: mnemonic.to_ascii_lowercase(),
            operands: operands.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase(),
            kind,
            is_call,
            next: next.collect(),
        }
    }

    /// How far the instruction moves the stack pointer up, `None` when it writes
    /// it in a way not followed (`mov esp,ebp`, `and esp,-16`).
    fn stack_step(&self) -> Option<i64> {
        let imm = |text: &str| {
            let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
            i64::from_str_radix(digits.strip_prefix("0x")?, 16).ok().map(|v| sign * v)
        };
        match (self.mnemonic.as_str(), self.operands.strip_prefix("esp,")) {
            ("push" | "pushfd", _) => Some(-4),
            ("pop" | "popfd", _) => Some(4),
            ("add", Some(by)) => imm(by),
            ("sub", Some(by)) => imm(by).map(|v| -v),
            ("cmp" | "test", _) | (_, None) => Some(0),
            _ => None,
        }
    }
}

/// Whether some path from `entry` reads memory through `EBP` or tears a frame
/// down (`leave`, `mov esp,ebp`) before it sets `EBP`, or returns with the stack
/// above where it was at `entry`.
///
/// A path is followed to its first call, which may build the frame
/// (`__SEH_prolog4`) or purge its arguments. `read` gives one instruction, `None`
/// where nothing decodes.
pub(crate) fn foreign_frame(entry: u64, mut read: impl FnMut(u64) -> Option<FrameInsn>) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![(entry, 0i64, false)];
    while let Some((at, depth, framed)) = work.pop() {
        if seen.len() >= MAX_INSNS || !seen.insert(at) {
            continue;
        }
        let Some(insn) = read(at) else { continue };
        let (m, o) = (insn.mnemonic.as_str(), insn.operands.as_str());
        if !framed && (o.contains("[ebp") || m == "leave" || (m == "mov" && o == "esp,ebp")) {
            return true;
        }
        if insn.kind == FlowKind::Return && depth > 0 {
            return true;
        }
        if insn.is_call {
            continue;
        }
        let Some(step) = insn.stack_step() else { continue };
        let framed = framed || (o.starts_with("ebp,") && !matches!(m, "cmp" | "test"));
        work.extend(insn.next.iter().map(|&to| (to, depth + step, framed)));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A straight line of 1-byte instructions at 0, the last one a return.
    fn line(insns: &[(&str, &str)]) -> bool {
        foreign_frame(0, |at| {
            let &(m, o) = insns.get(at as usize)?;
            let kind = if m == "RET" { FlowKind::Return } else { FlowKind::Fallthrough };
            let next = (m != "RET").then_some(at + 1);
            Some(FrameInsn::new(m, o, kind, m == "CALL", next.into_iter()))
        })
    }

    #[test]
    fn a_filter_reads_its_functions_locals() {
        assert!(line(&[("MOV", "ECX,dword ptr [EBP + -0x14]"), ("PUSH", "ECX"), ("CALL", "0x10"), ("RET", "")]));
        assert!(line(&[("MOV", "EAX,ESI"), ("LEAVE", ""), ("RET", "")]));
        assert!(line(&[("MOV", "ESP,EBP"), ("POP", "EBP"), ("RET", "")]));
    }

    #[test]
    fn an_epilogue_pops_what_it_never_pushed() {
        assert!(line(&[("MOV", "EAX,0x1"), ("POP", "EBX"), ("RET", "")]));
        assert!(line(&[("ADD", "ESP,0x8"), ("RET", "")]));
    }

    #[test]
    fn a_function_builds_its_own_frame() {
        assert!(!line(&[
            ("PUSH", "EBP"), ("MOV", "EBP,ESP"), ("SUB", "ESP,0x8"), ("MOV", "EAX,dword ptr [EBP + 0x8]"),
            ("ADD", "ESP,0x8"), ("POP", "EBP"), ("RET", ""),
        ]));
        assert!(!line(&[("PUSH", "ESI"), ("MOV", "ESI,ECX"), ("POP", "ESI"), ("RET", "")]));
        assert!(!line(&[("XOR", "EAX,EAX"), ("RET", "")]));
    }

    /// `__SEH_prolog4` builds the frame of the function that calls it.
    #[test]
    fn a_call_may_build_the_frame() {
        assert!(!line(&[("PUSH", "0x14"), ("CALL", "0x10"), ("MOV", "byte ptr [EBP + -0x19],BL"), ("RET", "")]));
    }
}
