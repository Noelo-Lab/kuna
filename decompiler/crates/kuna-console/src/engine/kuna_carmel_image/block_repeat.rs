//! Plan Carmel block-repeat address, execute, and terminal phases.

use super::{FETCH, Fetch, Framing, Issue, SLOT, paint};
use kuna_analysis::pass::ContextPaint;

pub(super) fn uses_count_selector(fetch: &Fetch) -> bool {
    fetch[0] & 0xf0 == 0xa0 && fetch[3] == 0xce
        && u16::from_be_bytes([fetch[4], fetch[5]]) & !0x3800 == 0x8761
}

/// Compact peers whose DATA and control phases are independent in a drained window.
#[derive(Clone, Copy)]
pub(super) enum Peer {
    Multiply = 1,
    AddAbs = 2,
    Or = 3,
    Subtract = 4,
}

impl Peer {
    pub(super) const CONTEXT: &str = "carmel_block_repeat_peer";

    pub(super) fn decode(issue: Issue, fetch: &Fetch) -> Option<Self> {
        let [a, b, c, d, e, f] = *fetch;
        let left = u32::from_be_bytes([0, a, b, c]);
        let right = u32::from_be_bytes([0, d, e, f]);
        let count_selector = |word: u32, selector: u32| (word >> 9) & 0x3fff == (0x1540 | selector);
        match issue {
            Issue::Parallel if count_selector(left, 24) && right == 0x477cb0 => Some(Self::Multiply),
            Issue::Parallel if left == 0x1baae5 && count_selector(right, 23) => Some(Self::AddAbs),
            Issue::SeqLeft if count_selector(left, 1) && right == 0x6bba25 => Some(Self::Or),
            Issue::Parallel if a == 0x2a && (1..0x80).contains(&b)
                && c & 3 == 1 && c >> 2 >= 8 && right & !0x7800 == 0x18525
                && matches!(right >> 11 & 0xf, 8..=13) => Some(Self::Subtract),
            _ => None,
        }
    }

    fn plan(self, fetch: &Fetch) -> LoopSetup {
        let compact = if matches!(self, Self::AddAbs) { &fetch[3..] } else { &fetch[..3] };
        if matches!(self, Self::Subtract) {
            return LoopSetup {
                delay: u64::from(compact[2] & 3),
                end_words: u64::from(compact[2] >> 2),
                count: LoopCount::Immediate,
            };
        }
        LoopSetup {
            delay: u64::from(compact[2] & 7),
            end_words: u64::from((u16::from_be_bytes([compact[1], compact[2]]) >> 3) & 63),
            count: LoopCount::CompactOperand,
        }
    }
}

#[derive(Clone, Copy)]
enum LoopCount {
    Immediate,
    AddressStage,
    RegisterStage,
    CompactOperand,
}

#[derive(Clone, Copy)]
struct LoopSetup {
    delay: u64,
    end_words: u64,
    count: LoopCount,
}

impl LoopSetup {
    fn parse(issue: Issue, fetch: &Fetch) -> Option<Self> {
        const MAC: [u8; 3] = [0x4b, 0x9b, 0xe7];
        let (compact, idle_peer, count_right) = match issue {
            Issue::Parallel if fetch[3..] == [0x2b, 0xec, 0] => (Some(&fetch[..3]), true, false),
            Issue::Parallel if fetch[3..] == MAC => (Some(&fetch[..3]), false, false),
            Issue::Parallel if fetch[..3] == MAC => (Some(&fetch[3..]), false, false),
            Issue::Parallel if fetch[..3] == [0x2b, 0xec, 0] => (Some(&fetch[3..]), true, true),
            Issue::SeqLeft => (Some(&fetch[..3]), true, false),
            Issue::SeqRight => (Some(&fetch[3..]), true, false),
            _ => (None, false, false),
        };
        if let Some(slot) = compact.filter(|slot| slot[0] & 0x7f == 0x2a) {
            if idle_peer && (1..0x80).contains(&slot[1]) {
                return Some(Self {
                    delay: u64::from(slot[2] & 3),
                    end_words: u64::from(slot[2] >> 2),
                    count: LoopCount::Immediate,
                });
            }
            let selector = slot[1] & 0xfe;
            if issue == Issue::Parallel && !count_right && (selector == 0xa6 || (idle_peer && selector == 0xb0)) {
                return Some(Self {
                    delay: u64::from(slot[2] & 7),
                    end_words: u64::from((u16::from_be_bytes([slot[1], slot[2]]) >> 3) & 63),
                    count: LoopCount::RegisterStage,
                });
            }
        }
        if !matches!(issue, Issue::WideMarked | Issue::WideUnmarked) || fetch[3] != 0xce {
            return None;
        }
        let right = u16::from_be_bytes([fetch[4], fetch[5]]);
        let left_low = fetch[0] & 0x3f;
        let delay = u64::from((right >> 11) & 7);
        let end_words = u64::from(u32::from_be_bytes([0, left_low & 0xf, fetch[1], fetch[2]]));
        if right & 0xc400 == 0x0400 {
            return Some(Self { delay, end_words, count: LoopCount::Immediate });
        }
        let address_register = (left_low & 0x30 == 0
            && matches!(right & !0x3800, 0x8426 | 0x8766) && issue == Issue::WideMarked)
            || (left_low & 0x30 == 0x30 && right & !0x3800 == 0x87b0)
            || uses_count_selector(fetch);
        if address_register {
            return Some(Self { delay, end_words, count: LoopCount::AddressStage });
        }
        if (issue == Issue::WideMarked
            && ((left_low == 0x10 && matches!(right & !0x3800, 0x8000 | 0x8402))
                || (left_low == 0 && matches!(right, 0x80a4 | 0x80a6 | 0x80a8 | 0x80aa))
                || (left_low == 0x20 && right == 0x80a5)))
            || (issue == Issue::WideUnmarked && left_low == 0 && right == 0x8084)
        {
            return Some(Self { delay, end_words, count: LoopCount::AddressStage });
        }
        None
    }

    fn tail(self, setup: u64) -> u64 {
        let addr = setup + self.end_words * SLOT;
        if matches!(self.count, LoopCount::Immediate) { addr / FETCH * FETCH } else { addr }
    }
}

#[derive(Default)]
pub(super) struct Plans(Vec<(u64, Issue, LoopSetup)>);

impl Plans {
    pub(super) fn note_peer(&mut self, result: &mut Framing, addr: u64, fetch: &Fetch, peer: Peer) {
        let issue = Issue::left(fetch);
        let setup = peer.plan(fetch);
        if matches!(peer, Peer::Multiply | Peer::AddAbs | Peer::Or)
            && setup.tail(addr) != addr && result.is_issue_start(setup.tail(addr))
        {
            // These dynamic forms have witnesses only for non-executed ends.
            return;
        }
        self.0.push((addr, issue, setup));
        paint(&mut result.specializations, Peer::CONTEXT, addr, peer as u32);
        if issue == Issue::SeqLeft {
            paint(&mut result.specializations, Peer::CONTEXT, addr + SLOT, peer as u32);
        }
    }

    pub(super) fn note_fetch(&mut self, addr: u64, left: Issue, fetch: &Fetch) {
        if let Some(setup) = LoopSetup::parse(left, fetch) {
            self.0.push((addr, left, setup));
        }
        if left == Issue::SeqLeft {
            if let Some(setup) = LoopSetup::parse(Issue::SeqRight, fetch) {
                self.0.push((addr + SLOT, Issue::SeqRight, setup));
            }
        }
    }

    pub(super) fn paint(mut self, result: &mut Framing) {
        // A tail with several possible restart addresses takes the actual bank's
        // target. Coalesce plans in place; address phases themselves do not alias.
        self.0.sort_unstable_by_key(|(setup, _, plan)| plan.tail(*setup));
        let mut tail_plan: Option<(u64, Option<u32>)> = None;
        let finish_tail = |paints: &mut Vec<ContextPaint>, (tail, restart)| {
            if let Some(restart) = restart {
                paint(paints, "hw_loop_restart", tail, restart);
            } else {
                paint(paints, "hw_loop_indirect", tail, 1);
            }
        };
        for (setup, issue, plan) in self.0 {
            let LoopSetup { delay, count, .. } = plan;
            let dynamic = !matches!(count, LoopCount::Immediate);
            let fallthrough = setup + u64::from(issue.size());
            let fetch = setup / FETCH * FETCH;
            let first = (dynamic || delay < 4).then(|| {
                if delay == 0 {
                    fallthrough
                } else if issue == Issue::SeqLeft && matches!(count, LoopCount::CompactOperand) {
                    fetch + delay * FETCH + SLOT
                } else {
                    fetch + (delay + u64::from(issue != Issue::SeqLeft)) * FETCH
                }
            });
            let tail = plan.tail(setup);
            let mut following = [0; 5];
            let mut next = fallthrough;
            for at in &mut following {
                *at = next;
                next += if result.is_issue_start(next + SLOT) { SLOT } else { FETCH };
            }
            let start_at = if dynamic {
                matches!(count, LoopCount::RegisterStage).then_some(following[0])
            } else {
                first.map(|_| following[delay as usize])
            };
            let end_at = following[if dynamic { 3 } else { 1 }];
            for (field, value) in [
                ("hw_loop_setup", 1),
                ("hw_loop_first", (first.unwrap_or(0) / SLOT) as u32),
                ("hw_loop_last", (tail / SLOT) as u32),
                ("hw_loop_start_at", start_at.unwrap_or(0) as u32),
                ("hw_loop_end_at", end_at as u32),
            ] {
                paint(&mut result.specializations, field, setup, value);
            }
            for (at, phase) in [
                (start_at, if dynamic { "hw_loop_capture_count" } else { "hw_loop_start_publish" }),
                (Some(end_at), if dynamic { "hw_loop_activate" } else { "hw_loop_end_publish" }),
            ] {
                if let Some(at) = at.filter(|&at| result.is_issue_start(at)) {
                    paint(&mut result.specializations, "hw_loop_actions", at, 1);
                    paint(&mut result.specializations, phase, at, 1);
                }
            }
            let earliest = if dynamic { 5 } else if first.is_some() { 3.max(delay + 2) as usize } else { 3 };
            if !result.is_issue_start(tail) || tail < following[earliest - 1] {
                continue;
            }
            let Some(prepare) = tail.checked_sub(SLOT).filter(|&at| result.is_issue_start(at))
                .or_else(|| tail.checked_sub(FETCH).filter(|&at| result.is_issue_start(at)))
            else {
                continue;
            };
            let restart = first.map(|at| (at / SLOT) as u32);
            if let Some((last_tail, previous)) = &mut tail_plan {
                if *last_tail == tail {
                    if *previous != restart {
                        *previous = None;
                    }
                    continue;
                }
            }
            if let Some(previous) = tail_plan.replace((tail, restart)) {
                finish_tail(&mut result.specializations, previous);
            }
            let word = (tail / SLOT) as u32;
            paint(&mut result.specializations, "hw_loop_actions", prepare, 1);
            paint(&mut result.specializations, "hw_loop_actions", tail, 1);
            paint(&mut result.specializations, "hw_loop_prepare", prepare, 1);
            paint(&mut result.specializations, "hw_loop_prepare_end", prepare, word);
            paint(&mut result.specializations, "hw_loop_tail", tail, 1);
            paint(&mut result.specializations, "hw_loop_tail_end", tail, word);
        }
        if let Some(plan) = tail_plan {
            finish_tail(&mut result.specializations, plan);
        }
    }
}
