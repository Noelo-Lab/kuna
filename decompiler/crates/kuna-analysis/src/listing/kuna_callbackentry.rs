//! Executable-pointer callback roots passed on the x86 stack.
//!
//! An address materialized by reachable code is not by itself a function: it can
//! be an integer, a label, or data embedded in an executable section. This pass
//! admits only the stack-argument shape: a `PUSH <executable address>` reaches the
//! next call through one straight-line run. The target must also be undefined in
//! the current Listing and pass the bounded strict-subroutine validator before it
//! is re-seeded by the caller.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::{address::Address, space::AddrSpace};
use kuna_decomp::{architecture::Architecture, kuna_pushedjump};

use super::Listing;

const MAX_ARGUMENT_INSNS: usize = 16;
/// Maximum unique `PUSH imm` targets retained by one Listing walk. This is
/// intentionally larger than the total root-commit budget: invalid low-address
/// candidates should not readily starve a later valid callback, while the side
/// model remains bounded to a few thousand `(target, source)` pairs.
pub(crate) const MAX_CALLBACK_EVIDENCE: usize = 4096;

fn reaches_next_call(listing: &Listing, source: u64) -> bool {
    let Some(source_insn) = listing.instruction_at(source) else {
        return false;
    };
    let Some(mut next) = source_insn.fall_through else {
        return false;
    };
    for _ in 0..MAX_ARGUMENT_INSNS {
        let Some(insn) = listing.instruction_at(next) else {
            return false;
        };
        if insn.flow.is_call {
            return true;
        }
        if insn.flow.is_jump || insn.flow.is_terminal {
            return false;
        }
        let Some(fall) = insn.fall_through else {
            return false;
        };
        if fall != insn.addr.wrapping_add(u64::from(insn.len)) {
            return false;
        }
        next = fall;
    }
    false
}

/// The addresses [`stack_callback_candidates`] would take for callbacks if the
/// function that pushes them did not go on there ([`Listing::pushed_code`]); none
/// where they are not taken (`fast_funcdisc` off).
pub(crate) fn followed_pushes(listing: &Listing) -> impl Iterator<Item = u64> + '_ {
    listing.stack_callback_refs().iter()
        .filter(|&&(source, target)| listing.pushed_code().contains_key(&target) && reaches_next_call(listing, source))
        .map(|&(_, target)| target)
}

/// The functions of `listing` that are the cleanup of a `finally` block of another
/// one or the code after it. The gap walk takes such for functions when nothing calls
/// either, and the walk does not go on from the one into the other.
pub(crate) fn after_blocks(listing: &Listing, arch: &Architecture, code_space: &Rc<AddrSpace>) -> BTreeSet<u64> {
    if !kuna_pushedjump::applies(arch) {
        return BTreeSet::new();
    }
    let address = |at: u64| Address::new(Rc::clone(code_space), at);
    let listed: Vec<u64> =
        listing.functions().filter(|(_, function)| !function.from_symbol).map(|(&at, _)| at).collect();
    let cleanup = |&at: &u64| {
        listing.instruction_before(at).is_some_and(|push| push.addr + u64::from(push.len) == at)
            && !listing.is_called(at)
            && kuna_pushedjump::enters_cleanup(arch, &address(at)).is_some()
    };
    let mut pieces: BTreeSet<u64> = listed.iter().copied().filter(cleanup).collect();
    let is_entry = |at: u64| listing.function_at(at).is_some() && !pieces.contains(&at);
    let after = |&at: &u64| {
        kuna_pushedjump::exits_before(at).any(|exit| listing.instruction_at(exit).is_some())
            && !listing.is_called(at)
            && kuna_pushedjump::goes_on_at(arch, &address(at), &is_entry)
                .is_some_and(|exit| listing.instruction_at(exit).is_some())
    };
    let after: Vec<u64> = listed.into_iter().filter(after).collect();
    pieces.extend(after);
    pieces
}

/// The code [`Listing::pushed_code`] holds that no function of `entries`, the
/// finished inventory, goes on at: the jump there is a function's own since the
/// walk, and the one that pushes the address ends in a call of it.
pub(crate) fn left_out(
    listing: &Listing,
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    entries: &BTreeSet<u64>,
) -> Vec<u64> {
    let address = |at: u64| Address::new(Rc::clone(code_space), at);
    let is_entry = |at: u64| entries.contains(&at);
    let mut listed = kuna_pushedjump::Listed::new(arch, &is_entry);
    let (mut budget, mut functions) = (super::walk::PUSHED_JUMP_BUDGET, super::walk::PUSHED_FUNCTION_BUDGET);
    let mut goes_on = |target: u64, push: u64| {
        if kuna_pushedjump::before_handler(arch, &address(target)).is_some() {
            return kuna_pushedjump::goes_on_at(arch, &address(target), &is_entry).is_some();
        }
        let jumps = listed.from_push(&address(push), target, &mut budget);
        let function = entries.range(..=push).next_back();
        function.is_some_and(|&at| {
            !jumps.is_empty() && listed.agrees(&address(at), push, target, &jumps, &mut functions)
        })
    };
    let pushed = listing.pushed_code().iter().filter(|(target, _)| !entries.contains(target));
    let left = pushed.filter(|(&target, &push)| !goes_on(target, push)).map(|(&target, _)| target).collect();
    // As in the walk, these read callees whose facts are not all stated yet.
    arch.kuna_callee_purge.borrow_mut().forget_walks();
    left
}

pub(crate) fn stack_callback_candidates(listing: &Listing) -> Vec<u64> {
    let mut candidates = Vec::new();
    for &(source, target) in listing.stack_callback_refs() {
        if !reaches_next_call(listing, source) {
            continue;
        }
        if listing.is_undefined(target) {
            candidates.push(target);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::{DiscoveredFunction, FlowKind, FlowType, Insn};

    fn insn(addr: u64, len: u32, mnemonic: &str, call: bool) -> Insn {
        Insn {
            addr,
            len,
            call_count: 0,
            fall_through: Some(addr + u64::from(len)),
            flow: FlowType {
                kind: if call {
                    FlowKind::ComputedCall
                } else {
                    FlowKind::Fallthrough
                },
                is_call: call,
                has_fallthrough: true,
                ..FlowType::default()
            },
            flows: Vec::new(),
            mnemonic: mnemonic.into(),
            operands: String::new(),
            pcode: None,
        }
    }

    fn listing(target: u64, target_insn: Option<Insn>) -> Listing {
        let mut insns = vec![
            insn(0x2000, 5, "PUSH", false),
            insn(0x2005, 6, "CALL", true),
        ];
        if let Some(target_insn) = target_insn {
            insns.push(target_insn);
        }
        Listing::from_model_for_test(
            insns,
            vec![DiscoveredFunction {
                entry: 0x2000,
                name: None,
                from_symbol: false,
                has_no_return: false,
                call_fixup: None,
            }],
            vec![(0x2000, target)],
            vec![(0x1000, 0x3000)],
        )
    }

    #[test]
    fn a_push_the_function_goes_on_at_is_followed() {
        let after = || listing(0x1000, Some(insn(0x1000, 1, "NOP", false)));
        assert_eq!(followed_pushes(&after()).count(), 0);
        let on = after().with_pushed_code_for_test(vec![(0x2000, 0x1000), (0x1000, 0x1000)]);
        assert_eq!(followed_pushes(&on).collect::<Vec<_>>(), [0x1000]);
    }

    #[test]
    fn pushed_executable_pointer_reaching_a_call_is_a_candidate() {
        assert_eq!(
            stack_callback_candidates(&listing(0x1000, None)),
            vec![0x1000]
        );
    }

    #[test]
    fn instruction_interior_is_not_a_candidate() {
        let covered = insn(0x1000, 8, "MOV", false);
        assert!(stack_callback_candidates(&listing(0x1004, Some(covered))).is_empty());
    }

    #[test]
    fn pushed_pointer_without_a_following_call_is_not_a_candidate() {
        let model = listing(0x1000, None);
        let insns = model.instructions().filter(|(&at, _)| at != 0x2005)
            .map(|(_, insn)| insn.clone()).collect();
        let model = Listing::from_model_for_test(insns, model.funcs.into_values().collect(),
            model.stack_callback_refs, model.coverage.ranges);
        assert!(stack_callback_candidates(&model).is_empty());
    }
}
