//! (kuna `calltable`) Gap entries in code the cases of an i386 switch run into.
//!
//! The Listing does not decode the cases of an i386 switch. The gap walk probes
//! them and takes a block that opens like a function for one, also where only a
//! branch of a case leads to it. [`crate::listing::kuna_calltable`] finds the
//! entries that such code holds; this module keeps those that may still be
//! functions, because the code before them can end in a call that never returns.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_sleigh::translate::Translate;
use object::read::{Object, ObjectSection};

use crate::listing::Listing;

use super::{kuna_aifnoppad, GapDecoder};

/// The longest x86 instruction.
const MAX_INSN_LEN: u64 = 15;

/// Those of `entries` that nothing supports as a function: no alignment padding
/// before it, no near call to it, and no word that spells its address.
pub(crate) fn unsupported(
    file: &object::File,
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    mut entries: BTreeSet<u64>,
) -> BTreeSet<u64> {
    if entries.is_empty() {
        return entries;
    }
    let mut decoder = GapDecoder::new(translate, code_space, listing.exec_ranges());
    entries.retain(|&at| !follows_padding(&mut decoder, at));
    &entries - &named(file, &entries)
}

/// Whether some instruction that ends exactly at `entry` is alignment padding.
fn follows_padding(decoder: &mut GapDecoder, entry: u64) -> bool {
    (1..=MAX_INSN_LEN).any(|len| {
        entry.checked_sub(len).and_then(|at| decoder.probe(at)).is_some_and(|insn| {
            u64::from(insn.len) == len && kuna_aifnoppad::is_padding(&insn, false)
        })
    })
}

/// Those of `wanted` that a mapped 32-bit word spells, at any alignment, or that
/// a near call's bytes reach.
fn named(file: &object::File, wanted: &BTreeSet<u64>) -> BTreeSet<u64> {
    let mut named = BTreeSet::new();
    for section in file.sections().filter(|section| section.address() != 0) {
        let Ok(data) = section.data() else { continue };
        for (at, bytes) in data.windows(4).enumerate() {
            let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let after = (section.address() as u32).wrapping_add(at as u32).wrapping_add(4);
            let callee = (at > 0 && data[at - 1] == 0xe8).then(|| after.wrapping_add(word));
            let found = [Some(word), callee].into_iter().flatten().map(u64::from);
            named.extend(found.filter(|target| wanted.contains(target)));
        }
    }
    named
}
