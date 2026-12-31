//! (kuna) A gap candidate inside a Hexagon packet starts where its packet does.
//!
//! The instructions of a packet run together, and nothing jumps into one. The gap
//! walk probes instruction by instruction: if few functions open with the first
//! instruction of a packet, but many with the second, it accepts the second. The
//! function then lacks its first instruction, for example the copy of an argument.
//!
//! Every last instruction of a packet notes in `ReturnAddr` where the packet ends, so
//! an instruction that does not is followed by another one of its packet.
//!
//! `ReturnAddr` is an artificial register of the Hexagon language, and no other language
//! defines one of that name. Its presence is how this module tells Hexagon apart.

use kuna_base::address::Address;

use super::{ClaimedCode, GapDecoder, Listing};
use crate::listing::xrefs::FullCapture;

/// The words of the longest packet.
const MAX_WORDS: u64 = 4;

/// Where the function of the accepted candidate `at` starts.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Start {
    /// `at` starts a packet, or the target has none.
    Here,
    /// The packet starts at this address, in undefined bytes.
    At(u64),
    /// The front of the packet belongs to another function.
    Claimed,
}

pub(super) fn start(decoder: &mut GapDecoder, listing: &Listing, claimed: &ClaimedCode, at: u64) -> Start {
    if at % 4 != 0 || decoder.translate.get_register_data("ReturnAddr").is_err() {
        return Start::Here;
    }
    // The candidate's own share of the packet: data in front of it can look like an
    // instruction, but rarely completes a packet of a legal length.
    let Some(behind) = (0..MAX_WORDS).find(|n| ends_packet(decoder, at + 4 * n) != Some(false)) else {
        return Start::Here;
    };
    let mut first = at;
    while let Some(before) = first.checked_sub(4).filter(|&before| ends_packet(decoder, before) == Some(false)) {
        first = before;
        if (at - first) / 4 + behind >= MAX_WORDS {
            return Start::Here;
        }
    }
    let mut front = (first..at).step_by(4);
    if front.any(|word| !listing.is_undefined(word) || claimed.overlaps(word, word + 3)) {
        return Start::Claimed;
    }
    // An accepted body needs a decode record of every instruction.
    let runs_on = (first..at).step_by(4).all(|word| {
        decoder.probe(word).is_some_and(|insn| insn.fall_through == Some(word + 4))
    });
    if first == at || !runs_on { Start::Here } else { Start::At(first) }
}

/// Is the instruction word at `at` the last of its packet? `None` if it is no
/// instruction of one word.
fn ends_packet(decoder: &GapDecoder, at: u64) -> Option<bool> {
    if !decoder.in_exec(at) {
        return None;
    }
    let noted = decoder.translate.get_register_data("ReturnAddr").ok()?;
    let mut capture = FullCapture::default();
    let address = Address::new(std::rc::Rc::clone(&decoder.code_space), at);
    let len = decoder.translate.one_instruction(&mut capture, &address).ok()?;
    (len == 4).then(|| capture.ops().iter().any(|op| op.out.as_ref() == Some(&noted)))
}
