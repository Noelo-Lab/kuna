use super::super::kuna_carmel_listing::{compact_address_update_left_count, compact_address_update_pair};
use super::{Fetch, Issue};

const NOP: u32 = 0x2bec00;
const SEQ: u32 = 0x800000;

#[derive(Clone, Copy)]
pub(super) enum Preceding {
    Unknown,
    ImageBoundary,
    ParallelNops,
    SequentialNops,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Pointer(u8),
    Guard,
}

pub(super) struct Binding {
    ports: [Receiver; 4],
}

impl Binding {
    pub(super) const KNOWN: &str = "carmel_addrupdate_bound";
    pub(super) const ROUTES: [&str; 4] = ["agu_route_0", "agu_route_1", "agu_route_2", "agu_route_3"];

    pub(super) fn values(self) -> [u32; 4] {
        self.ports.map(Receiver::selector)
    }
}

impl Receiver {
    fn selector(self) -> u32 {
        match self {
            Self::Pointer(index) => u32::from(index),
            Self::Guard => 8,
        }
    }
}

fn slots(fetch: &Fetch) -> [u32; 2] {
    let &[a, b, c, d, e, f] = fetch;
    [u32::from_be_bytes([0, a, b, c]), u32::from_be_bytes([0, d, e, f])]
}

impl Preceding {
    pub(super) fn from_fetch(fetch: &Fetch) -> Self {
        match slots(fetch) {
            [NOP, NOP] => Self::ParallelNops,
            [left, NOP] if left == (SEQ | NOP) => Self::SequentialNops,
            _ => Self::Unknown,
        }
    }

    fn pair(self) -> Option<[Receiver; 2]> {
        use Receiver::{Guard, Pointer};
        Some(match self {
            Self::Unknown => return None,
            Self::ImageBoundary => [Pointer(0), Guard],
            Self::ParallelNops => [Pointer(0), Pointer(0)],
            Self::SequentialNops => [Pointer(4), Pointer(0)],
        })
    }
}

fn left_count(left: u32) -> Option<u8> {
    if left == (SEQ | NOP) {
        return Some(0);
    }
    compact_address_update_left_count(left)
}

fn is_addrupdate(word: u32) -> bool {
    word & 0x7f8001 == 0x2c8000
}

fn pair(selector: u32, bank: u8) -> Option<[Receiver; 2]> {
    let (a, b) = compact_address_update_pair(selector as usize)?;
    Some([Receiver::Pointer(a + bank), Receiver::Pointer(b + bank)])
}

/// Resolve only received ports, without painting a return for an address conflict.
pub(super) fn bind(issue: Issue, fetch: &Fetch, preceding: Preceding) -> Option<(bool, Binding)> {
    let [left, right] = slots(fetch);
    let (word, odd) = match issue {
        Issue::SeqLeft if is_addrupdate(right) => (right, true),
        Issue::Parallel if is_addrupdate(left) && right == NOP => (left, false),
        Issue::Parallel if left == NOP && is_addrupdate(right) => (right, false),
        Issue::Parallel if left == 0x59dc5b && right == 0x2cb5ac
            && matches!(preceding, Preceding::ImageBoundary) => (right, false),
        _ => return None,
    };
    let low = pair((word >> 12) & 7, 0);
    let high = pair((word >> 9) & 7, 4);
    if low.is_some() && high.is_some() {
        return None;
    }
    let pair = if let Some(low) = low {
        low
    } else if odd {
        [Receiver::Pointer(left_count(left)?), Receiver::Pointer(0)]
    } else {
        preceding.pair()?
    };
    let [a, b] = pair;
    let [c, d] = high.unwrap_or(pair);
    let ports = [a, b, c, d];
    let mut seen = 0u16;
    for (receiver, shift) in ports.into_iter().zip([7, 5, 3, 1]) {
        if word >> shift & 3 == 0 {
            continue;
        }
        let bit = 1 << receiver.selector();
        if seen & bit != 0 {
            return None;
        }
        seen |= bit;
    }
    Some((odd, Binding { ports }))
}
