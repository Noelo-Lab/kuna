//! (kuna `calltable`) Gap entries that are code of a switch, on i386.
//!
//! The Listing does not decode the cases of an i386 switch, so the gap walk
//! probes them, and a case that opens like a function becomes one: the table
//! slot that holds its address reads as a pointer to a function. A listed gap
//! entry is code of a switch, and no function, when a range-checked table names
//! it, or when a case runs into it by falling through or by a conditional jump.
//!
//! Three kinds of evidence keep an entry. A table whose undecoded targets all
//! follow alignment padding may be a table of functions (`return ops[i](x)`),
//! so it proves nothing. Code a case only branches to may be a function if it
//! follows padding. And an address that a call reaches, or that a word outside
//! the tables spells, has a reference a case does not have.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_sleigh::translate::Translate;
use object::read::{Object, ObjectSection};

use crate::listing::{FlowKind, Listing};

use super::{kuna_aifnoppad, GapDecoder};

/// The longest x86 instruction.
const MAX_INSN_LEN: u64 = 15;

/// Those of `entries` that are code of a switch. `tables` holds, for each
/// range-checked switch, the address its words were read from (when the reader
/// states it) and its cases in table order.
pub(crate) fn case_entries(
    file: &object::File,
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    tables: &[(Option<u64>, Vec<u64>)],
    entries: &[u64],
) -> Vec<u64> {
    let mut decoder = GapDecoder::new(translate, code_space, listing.exec_ranges());
    let mut cases = BTreeSet::new();
    for (_, targets) in tables {
        let undecoded = || targets.iter().copied().filter(|&at| listing.is_undefined(at));
        if undecoded().any(|at| !follows_padding(&mut decoder, at)) {
            cases.extend(undecoded());
        }
    }
    let reached = straight_line(listing, &mut decoder, &cases);
    let mut found: BTreeSet<u64> = entries
        .iter()
        .copied()
        .filter(|at| reached.contains(at) && (cases.contains(at) || !follows_padding(&mut decoder, *at)))
        .collect();
    let slots = tables
        .iter()
        .filter_map(|(table, targets)| Some((*table)?..(*table)? + 4 * targets.len() as u64))
        .collect::<Vec<_>>();
    for named in named_elsewhere(file, &found, |at| slots.iter().any(|table| table.contains(&at))) {
        found.remove(&named);
    }
    found.into_iter().collect()
}

/// The undecoded instructions `cases` run into by falling through and by
/// conditional jumps. A plain jump may be a tail call, so it is not followed.
fn straight_line(listing: &Listing, decoder: &mut GapDecoder, cases: &BTreeSet<u64>) -> HashSet<u64> {
    let mut reached = HashSet::new();
    let mut work: Vec<u64> = cases.iter().copied().collect();
    while let Some(at) = work.pop() {
        if !listing.is_undefined(at) || !reached.insert(at) {
            continue;
        }
        let Some(insn) = decoder.probe(at) else { continue };
        if insn.kind == FlowKind::ConditionalBranch {
            work.extend(insn.branches());
        }
        work.extend(insn.fall_through);
    }
    reached
}

/// Whether some instruction that ends exactly at `entry` is alignment padding.
fn follows_padding(decoder: &mut GapDecoder, entry: u64) -> bool {
    (1..=MAX_INSN_LEN).any(|len| {
        entry.checked_sub(len).and_then(|at| decoder.probe(at)).is_some_and(|insn| {
            u64::from(insn.len) == len && kuna_aifnoppad::is_padding(&insn, false)
        })
    })
}

/// Those of `wanted` that a mapped 32-bit word spells, at any alignment and
/// outside the table words `slot` tells, or that a near call's bytes reach.
fn named_elsewhere(file: &object::File, wanted: &BTreeSet<u64>, slot: impl Fn(u64) -> bool) -> BTreeSet<u64> {
    let mut named = BTreeSet::new();
    if wanted.is_empty() {
        return named;
    }
    for section in file.sections().filter(|section| section.address() != 0) {
        let Ok(data) = section.data() else { continue };
        for (at, bytes) in (section.address()..).zip(data.windows(4)) {
            let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if wanted.contains(&u64::from(word)) && !slot(at) {
                named.insert(u64::from(word));
            }
            let opcode = (at - section.address()).checked_sub(1).map(|before| data[before as usize]);
            let callee = u64::from((at as u32).wrapping_add(4).wrapping_add(word));
            if opcode == Some(0xe8) && wanted.contains(&callee) {
                named.insert(callee);
            }
        }
    }
    named
}
