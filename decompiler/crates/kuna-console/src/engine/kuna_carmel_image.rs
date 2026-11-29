//! Frame canonical Carmel CODE before SLEIGH can see any issue or delay slot.

use std::rc::Rc;

use kuna_analysis::pass::ContextPaint;
use kuna_base::{address::Address, error::{KunaError, KunaResult}, space::AddrSpace, xml::Element};
use kuna_sleigh::globalcontext::ContextDatabase;
use kuna_sleigh::loadimage::LoadImage;

mod addrupdate;
mod block_repeat;
mod compact_target;
mod conditional_return;
mod horizon_break;
mod pc_store;
mod peer_redirect;
mod single_repeat;
mod speculative_delay;

pub(super) const TARGET: &str = "Carmel:BE:24:default:default";
const SLOT: u64 = 3;
const FETCH: u64 = 2 * SLOT;
const CODE_END: u64 = (1 << 24) * SLOT;
const TEMPLATE: u64 = 12;
const CLIW_BANK_END: u64 = (1 << 10) * TEMPLATE;

const ISSUE: &str = "carmel_issue";
const NEXT: &str = "carmel_next_issue_size";
const BAD_FETCH: &str = "carmel_bad_fetch";
const IMPLICIT_REPEAT: &str = "carmel_implicit_repeat";
const IMMUTABLE_CODE: &str = "carmel_immutable_code";

enum Specialization {
    PeerRedirect(peer_redirect::Redirect),
    ConditionalReturn(conditional_return::ReturnDelay),
    SpeculativeDelay(speculative_delay::Delay),
    HorizonBreak(horizon_break::Break),
    RepeatDataStop,
    DirectRepeat(single_repeat::DirectRepeat),
    BlockRepeatSelector,
    BlockRepeatPeer(block_repeat::Peer),
    SequentialRepeatPeer,
    PcStore(pc_store::PcStore),
    ImplicitRepeat,
}

const CLIW_FIELDS: [&str; 4] = [
    "carmel_cliw_known", "carmel_cliw_95_64", "carmel_cliw_63_32", "carmel_cliw_31_0",
];
type Fetch = [u8; FETCH as usize];

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Issue {
    Parallel = 1,
    SeqLeft = 2,
    SeqRight = 3,
    WideUnmarked = 4,
    WideMarked = 5,
}

impl Issue {
    fn left(fetch: &Fetch) -> Self {
        match (fetch[0] & 0x80 != 0, fetch[3] & 0x80 != 0) {
            (false, false) => Self::Parallel,
            (true, false) => Self::SeqLeft,
            (false, true) => Self::WideUnmarked,
            (true, true) => Self::WideMarked,
        }
    }

    fn size(self) -> u32 {
        match self {
            Self::SeqLeft | Self::SeqRight => SLOT as u32,
            _ => FETCH as u32,
        }
    }
}

pub(super) fn listing_size(context: &dyn ContextDatabase, addr: &Address) -> KunaResult<i32> {
    let offset = addr.get_offset();
    if offset.is_multiple_of(SLOT) {
        match context.get_variable_value(ISSUE.as_bytes(), addr)? {
            field if field == Issue::SeqLeft as u32 || field == Issue::SeqRight as u32 => {
                return Ok(Issue::SeqLeft.size() as i32);
            }
            field if field == Issue::Parallel as u32 || field == Issue::WideUnmarked as u32
                || field == Issue::WideMarked as u32 =>
            {
                return Ok(Issue::Parallel.size() as i32);
            }
            _ => {}
        }
    }
    Err(KunaError::bad_data(format!("Carmel byte address {offset:#x} is not an issue start")))
}

#[derive(Default)]
pub(super) struct Framing {
    issues: Vec<ContextPaint>,
    next_sizes: Vec<ContextPaint>,
    bad_fetches: Vec<ContextPaint>,
    specializations: Vec<ContextPaint>,
}

fn paint(paints: &mut Vec<ContextPaint>, var: &'static str, addr: u64, value: u32) {
    let end = Some(addr + SLOT);
    if let Some(last) = paints.last_mut().filter(|p| p.var == var && p.end == Some(addr) && p.value == value) {
        last.end = end;
    } else {
        paints.push(ContextPaint { addr, end, var, value });
    }
}

fn covered(paints: &[ContextPaint], addr: u64) -> bool {
    let next = paints.partition_point(|paint| paint.addr <= addr);
    next != 0 && addr < paints[next - 1].end.unwrap()
}

/// A raw image's declared entry is the boundary where analysis begins.
/// At a call target, the first DATA issue already observes a store made by
/// the call's last delay issue, so an entry has no older writeback in flight.
/// A declared entry is also entered with an empty pipeline: the native entry
/// snapshot shows every pipeline register as `0xffffffff`, and the first
/// issue runs alone in the entry clock. Both facts are evidence about state
/// older than the entry, so neither can be inferred from the issue stream.
pub(super) fn entry_drained(entries: impl IntoIterator<Item = u64>) -> impl Iterator<Item = ContextPaint> {
    entries.into_iter().flat_map(|addr| [ContextPaint {
        addr, end: Some(addr + SLOT), var: "carmel_entry_wb_empty", value: 1,
    }, ContextPaint {
        addr, end: Some(addr + SLOT), var: "carmel_entry_pipeline_empty", value: 1,
    }])
}

pub(super) fn immutable_code(extents: impl IntoIterator<Item = (u64, u64)>) -> impl Iterator<Item = ContextPaint> {
    extents.into_iter().filter_map(|(addr, end)| {
        (addr < end).then_some(ContextPaint { addr, end: Some(end), var: IMMUTABLE_CODE, value: 1 })
    })
}

impl Framing {
    pub(super) fn is_issue_start(&self, addr: u64) -> bool {
        addr.is_multiple_of(SLOT) && covered(&self.issues, addr)
    }

    fn issue_size_at(&self, addr: u64) -> Option<u64> {
        let next = self.issues.partition_point(|paint| paint.addr <= addr);
        let paint = self.issues.get(next.checked_sub(1)?)?;
        if addr >= paint.end? || covered(&self.bad_fetches, addr) {
            return None;
        }
        if paint.value == Issue::SeqLeft as u32 || paint.value == Issue::SeqRight as u32 {
            return Some(SLOT);
        }
        (!covered(&self.bad_fetches, addr + SLOT)).then_some(FETCH)
    }

    pub(super) fn require_entries(&self, entries: impl IntoIterator<Item = u64>) -> KunaResult<()> {
        for addr in entries {
            if !self.is_issue_start(addr) {
                return Err(KunaError::lowlevel(format!(
                    "Carmel entry 0x{:x} is not a mapped issue start", addr / SLOT,
                )));
            }
        }
        Ok(())
    }

    pub(super) fn into_paints(mut self) -> Vec<ContextPaint> {
        self.issues.append(&mut self.next_sizes);
        self.issues.append(&mut self.bad_fetches);
        self.issues.append(&mut self.specializations);
        self.issues
    }
}

pub(super) fn validate_raw(base: u64, len: u64, end: u64) -> KunaResult<()> {
    if base % FETCH != 0 || len % FETCH != 0 || end > CODE_END {
        return Err(KunaError::lowlevel(
            "Carmel raw CODE requires an even word base, complete six-byte fetches, and a 24-bit word range",
        ));
    }
    Ok(())
}

/// Reject chunks that the permissive XML loader would silently overlap or pad.
/// Only an explicitly normalized single CLIW bank permits the high-bit alias.
pub(super) fn check_xml_chunks(root: &Element) -> KunaResult<bool> {
    let mut code = Vec::new();
    let mut cliw = Vec::new();
    for chunk in root.get_children() {
        if chunk.get_name() != "bytechunk" {
            continue;
        }
        let (ranges, limit) = match chunk.get_attribute_value("space")? {
            b"code" => (&mut code, CODE_END),
            b"cliw" => (&mut cliw, CODE_END),
            _ => continue,
        };
        let offset = std::str::from_utf8(chunk.get_attribute_value("offset")?)
            .map_err(|_| KunaError::lowlevel("Invalid Carmel XML chunk offset"))?
            .trim();
        let start = if let Some(hex) = offset.strip_prefix("0x").or_else(|| offset.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16)
        } else if let Some(octal) = offset.strip_prefix('0').filter(|_| offset.len() > 1) {
            u64::from_str_radix(octal, 8)
        } else {
            offset.parse()
        }.map_err(|_| KunaError::lowlevel("Invalid Carmel XML chunk offset"))?;
        let mut digits = 0;
        for &byte in chunk.get_content() {
            if byte.is_ascii_hexdigit() {
                digits += 1;
            } else if !byte.is_ascii_whitespace() || digits % 2 != 0 {
                return Err(KunaError::lowlevel("Invalid Carmel XML bytechunk hex"));
            }
        }
        let end = start.checked_add(digits / 2)
            .filter(|&end| end <= limit && digits > 0 && digits % 2 == 0)
            .ok_or_else(|| KunaError::lowlevel("Invalid Carmel XML bytechunk extent"))?;
        ranges.push((start, end));
    }
    for ranges in [&mut code, &mut cliw] {
        ranges.sort_unstable();
        if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(KunaError::lowlevel("Overlapping Carmel XML bytechunks"));
        }
    }
    Ok(!cliw.is_empty() && cliw.iter().all(|&(start, end)| {
        start.is_multiple_of(TEMPLATE) && end <= CLIW_BANK_END
    }))
}

pub(super) fn space_extents<'a>(
    ranges: &'a [(Address, Address)], space: &'a Rc<AddrSpace>,
) -> impl Iterator<Item = (u64, u64)> + 'a {
    ranges.iter().filter_map(move |(start, end)| {
        start.get_space().filter(|spc| Rc::ptr_eq(spc, space))?;
        let limit = if end.get_space().is_some_and(|spc| Rc::ptr_eq(spc, space)) {
            end.get_offset()
        } else {
            space.get_highest() + 1
        };
        Some((start.get_offset(), limit))
    })
}

pub(super) fn frame_xml(
    loader: &mut dyn LoadImage,
    code: &Rc<AddrSpace>,
    cliw: &Rc<AddrSpace>,
    readonly: &[(Address, Address)],
    normalized_bank: bool,
    entries: impl IntoIterator<Item = u64>,
) -> KunaResult<Vec<ContextPaint>> {
    let templates: Vec<_> = if normalized_bank {
        space_extents(readonly, cliw).collect()
    } else {
        Vec::new()
    };
    let framing = frame_banked(loader, code, cliw, space_extents(readonly, code), &templates)?;
    framing.require_entries(entries)?;
    let mut paints = framing.into_paints();
    paints.extend(immutable_code(space_extents(readonly, code)));
    Ok(paints)
}

/// Frame executable byte extents separately from read-only data in CODE ROM.
pub(super) fn frame_banked(
    loader: &mut dyn LoadImage,
    code: &Rc<AddrSpace>,
    cliw: &Rc<AddrSpace>,
    code_ranges: impl IntoIterator<Item = (u64, u64)>,
    templates: &[(u64, u64)],
) -> KunaResult<Framing> {
    let mut paints = Vec::new();
    let mut framing = frame(loader, code, code_ranges, |loader, at, fetch| {
        // The standard wide prefilter uses three bits below the right marker.
        // Family key 5 moves the payload seam to 23 and uses left bits 0..9.
        if fetch[3] >> 4 != 0xd || templates.is_empty() {
            return Ok(());
        }
        let index = u64::from(u16::from_be_bytes([fetch[1], fetch[2]]) & 0x3ff);
        let offset = TEMPLATE * index;
        let next = templates.partition_point(|&(start, _)| start <= offset);
        if next == 0 || offset + TEMPLATE > templates[next - 1].1 {
            return Ok(());
        }
        let mut bytes = [0; TEMPLATE as usize];
        loader.load_fill(&mut bytes, &Address::new(Rc::clone(cliw), offset))?;
        for (var, value) in CLIW_FIELDS.into_iter().zip(
            std::iter::once(1).chain(bytes.chunks_exact(4).map(|w| u32::from_be_bytes(w.try_into().unwrap()))),
        ) {
            paint(&mut paints, var, at, value);
        }
        Ok(())
    })?;
    framing.specializations.append(&mut paints);
    Ok(framing)
}

// An operand-fetch sample at an empty entry overlaps two younger issues.
// Only admit prefixes whose early stages cannot write the incoming word.
fn selector_repeat_window(
    mut at: u64,
    result: &Framing,
    mut fetch_at: impl FnMut(u64) -> KunaResult<Option<Fetch>>,
) -> KunaResult<bool> {
    let harmless = |slot: &[u8]| {
        let word = u32::from_be_bytes([0, slot[0] & 0x7f, slot[1], slot[2]]);
        let acc = (word >> 6) & 7;
        word == 0x2bec00 || word == 0x21ac20 + acc * 0x42
    };
    for _ in 0..2 {
        let Some(size) = result.issue_size_at(at) else { return Ok(false) };
        let Some(fetch) = fetch_at(at / FETCH * FETCH)? else { return Ok(false) };
        let safe = if size == SLOT {
            let slot = (at % FETCH) as usize;
            harmless(&fetch[slot..slot + SLOT as usize])
        } else {
            Issue::left(&fetch) == Issue::Parallel && harmless(&fetch[..3]) && harmless(&fetch[3..])
        };
        if !safe { return Ok(false); }
        at += size;
    }
    Ok(true)
}

/// Each range is an actual mapped byte extent (start, exclusive end).
pub(super) fn frame(
    loader: &mut dyn LoadImage,
    code: &Rc<AddrSpace>,
    ranges: impl IntoIterator<Item = (u64, u64)>,
    mut on_fetch: impl FnMut(&mut dyn LoadImage, u64, &Fetch) -> KunaResult<()>,
) -> KunaResult<Framing> {
    let mut result = Framing::default();
    let mut candidates = Vec::new();
    let mut loop_plans = block_repeat::Plans::default();
    let mut first_range = true;
    for (start, end) in ranges {
        let mut addr = start.div_ceil(FETCH) * FETCH;
        let end = end.min(CODE_END) / FETCH * FETCH;
        if addr >= end {
            continue;
        }
        let mut preceding = if first_range && addr == start {
            addrupdate::Preceding::ImageBoundary
        } else {
            addrupdate::Preceding::Unknown
        };
        first_range = false;
        let mut fetch = [0; FETCH as usize];
        let mut next = [0; FETCH as usize];
        loader.load_fill(&mut fetch, &Address::new(Rc::clone(code), addr))?;
        let mut logical_omissions = Vec::new();
        let mut relative_gotos = Vec::new();
        let mut trap_prefix = false;
        while addr < end {
            let following_size = if addr + FETCH < end {
                loader.load_fill(&mut next, &Address::new(Rc::clone(code), addr + FETCH))?;
                Issue::left(&next).size()
            } else {
                0
            };
            let left = Issue::left(&fetch);
            paint(&mut result.issues, ISSUE, addr, left as u32);
            if matches!(left, Issue::SeqLeft | Issue::Parallel) {
                let (faults, omits_right) =
                    super::kuna_carmel_listing::compact_fetch_faults(&fetch, left == Issue::SeqLeft);
                if omits_right {
                    logical_omissions.push(addr + SLOT - logical_omissions.len() as u64 * SLOT);
                }
                if !faults.into_iter().any(|fault| fault) {
                    if let Some((odd, binding)) = addrupdate::bind(left, &fetch, preceding) {
                        let at = addr + if odd { SLOT } else { 0 };
                        paint(&mut result.specializations, addrupdate::Binding::KNOWN, at, 1);
                        for (field, value) in addrupdate::Binding::ROUTES.into_iter().zip(binding.values()) {
                            paint(&mut result.specializations, field, at, value);
                        }
                        if odd && fetch == [0x85, 0x01, 0xed, 0x2c, 0xbe, 0x08] {
                            paint(&mut result.specializations, "carmel_compact_sub_agu", addr, 1);
                        }
                    }
                }
                for (slot, rejected) in faults.into_iter().enumerate() {
                    if rejected {
                        paint(&mut result.bad_fetches, BAD_FETCH, addr + (slot as u64) * SLOT, 1);
                    }
                }
            } else if super::kuna_carmel_listing::wide_fetch_fault(&fetch) {
                paint(&mut result.bad_fetches, BAD_FETCH, addr, 1);
            }
            if left == Issue::SeqLeft {
                if fetch == [0xc1, 0xa1, 0x70, 0x2c, 0x80, 0x20] {
                    paint(&mut result.specializations, "carmel_compact_odd_agu", addr, 1);
                    paint(&mut result.specializations, "carmel_compact_odd_agu", addr + SLOT, 1);
                }
                paint(&mut result.issues, ISSUE, addr + SLOT, Issue::SeqRight as u32);
                if fetch[0] == 0xaa && (1..0x80).contains(&fetch[1])
                    && fetch[2] & 3 == 3 && fetch[2] >> 2 >= 8
                    && u32::from_be_bytes([0, fetch[3], fetch[4], fetch[5]]) & 0xff_f8c1 == 0x42_a801
                {
                    candidates.push((addr, Specialization::SequentialRepeatPeer));
                }
                paint(&mut result.next_sizes, NEXT, addr, SLOT as u32);
                if following_size != 0 {
                    paint(&mut result.next_sizes, NEXT, addr + SLOT, following_size);
                }
            } else if following_size != 0 {
                paint(&mut result.next_sizes, NEXT, addr, following_size);
            }
            if left == Issue::Parallel {
                if trap_prefix && following_size == SLOT as u32
                    && logical_omissions.as_slice() == [addr - SLOT]
                    && compact_target::trap_link(&fetch, &next)
                {
                    paint(&mut result.specializations, compact_target::TRAP, addr, 1);
                }
                if let Some(logical) = compact_target::logical_target(addr, &fetch)
                    .filter(|target| (start..end).contains(target))
                {
                    relative_gotos.push((addr, logical));
                }
            }
            if let Some(peer) = block_repeat::Peer::decode(left, &fetch) {
                candidates.push((addr, Specialization::BlockRepeatPeer(peer)));
            } else if block_repeat::uses_count_selector(&fetch) {
                candidates.push((addr, Specialization::BlockRepeatSelector));
            } else {
                loop_plans.note_fetch(addr, left, &fetch);
            }
            if let Some((slot, store)) = pc_store::PcStore::parse(left, &fetch) {
                candidates.push((addr + slot, Specialization::PcStore(store)));
            }
            if let Some(redirect) = peer_redirect::Redirect::parse(&fetch) {
                candidates.push((addr, Specialization::PeerRedirect(redirect)));
            } else if let Some(delay) = conditional_return::ReturnDelay::parse(&fetch) {
                candidates.push((addr, Specialization::ConditionalReturn(delay)));
            } else if let Some(delay) = speculative_delay::Delay::parse(&fetch) {
                candidates.push((addr, Specialization::SpeculativeDelay(delay)));
            } else if let Some(branch) = horizon_break::Break::parse(&fetch) {
                candidates.push((addr, Specialization::HorizonBreak(branch)));
            } else if single_repeat::data_stop_pair(&fetch) {
                candidates.push((addr, Specialization::RepeatDataStop));
            } else if let Some(repeat) = single_repeat::DirectRepeat::parse(&fetch) {
                candidates.push((addr, Specialization::DirectRepeat(repeat)));
            } else if fetch[0] & 0x80 != 0 && fetch[3] == 0xcf && fetch[4] == 0x18 && fetch[5] & 2 != 0 {
                candidates.push((addr, Specialization::ImplicitRepeat));
            }
            on_fetch(loader, addr, &fetch)?;
            preceding = addrupdate::Preceding::from_fetch(&fetch);
            trap_prefix = compact_target::trap_prefix(&fetch);
            std::mem::swap(&mut fetch, &mut next);
            addr += FETCH;
        }
        compact_target::paint_extent(&mut result, end, &logical_omissions, relative_gotos);
    }
    for (start, candidate) in candidates {
        let mut fetch_at = |at| {
            if !result.is_issue_start(at) || covered(&result.bad_fetches, at)
                || covered(&result.bad_fetches, at + SLOT)
            {
                return Ok(None);
            }
            let mut fetch = [0; FETCH as usize];
            loader.load_fill(&mut fetch, &Address::new(Rc::clone(code), at))?;
            Ok(Some(fetch))
        };
        let (context, safe) = match candidate {
            Specialization::PeerRedirect(redirect) => (peer_redirect::CONTEXT, redirect.admissible(start, fetch_at)?),
            Specialization::ConditionalReturn(delay) => (conditional_return::CONTEXT, delay.admissible(start, fetch_at)?),
            Specialization::SpeculativeDelay(delay) => (speculative_delay::CONTEXT, delay.admissible(start, fetch_at)?),
            Specialization::HorizonBreak(branch) => (horizon_break::CONTEXT, branch.admissible(start, fetch_at)?),
            Specialization::RepeatDataStop => (single_repeat::DATA_STOP, single_repeat::data_stop_window(start, fetch_at)?),
            Specialization::DirectRepeat(repeat) => {
                if let Some(plan) = repeat.plan(start, |at| result.issue_size_at(at)) {
                    if repeat.selector_count {
                        if !selector_repeat_window(start + FETCH, &result, fetch_at)? {
                            continue;
                        }
                        paint(&mut result.specializations, single_repeat::SELECTOR_SAFE, start, 1);
                    }
                    paint(&mut result.specializations, single_repeat::DIRECT, start, plan);
                }
                continue;
            }
            Specialization::BlockRepeatSelector => {
                let mut safe = false;
                if let Some(fetch) = fetch_at(start)? {
                    safe = selector_repeat_window(start + FETCH, &result, fetch_at)?;
                    if safe {
                        loop_plans.note_fetch(start, Issue::left(&fetch), &fetch);
                    }
                }
                (single_repeat::SELECTOR_SAFE, safe)
            }
            Specialization::BlockRepeatPeer(peer) => {
                if let Some(fetch) = fetch_at(start)? {
                    let mut idle = true;
                    for n in 1..=4 {
                        if fetch_at(start + n * FETCH)? != Some([0x2b, 0xec, 0, 0x2b, 0xec, 0]) {
                            idle = false;
                            break;
                        }
                    }
                    if idle {
                        loop_plans.note_peer(&mut result, start, &fetch, peer);
                    }
                }
                continue;
            }
            Specialization::SequentialRepeatPeer => {
                // Only these three literal idle issues can overlap the peer's
                // OF through WB. Loop-bank publication does not change them.
                let mut idle = true;
                for i in 1..=3 {
                    if fetch_at(start + i * FETCH)? != Some([0x2b, 0xec, 0, 0x2b, 0xec, 0]) {
                        idle = false;
                        break;
                    }
                }
                if idle {
                    paint(&mut result.specializations, "carmel_sequential_repeat_peer", start + SLOT, 1);
                }
                continue;
            }
            Specialization::PcStore(store) => {
                if let Some(delta) = store.plan(start, |at| result.issue_size_at(at), fetch_at)? {
                    paint(&mut result.specializations, pc_store::CONTEXT, start, delta);
                }
                continue;
            }
            Specialization::ImplicitRepeat => {
                // Three issues retire before the restart, but the end is
                // encoded in fetch units. Only admit a single-issue body.
                let mut safe = true;
                for i in 1..=4 {
                    if !fetch_at(start + i * FETCH)?.is_some_and(|f| Issue::left(&f) != Issue::SeqLeft) {
                        safe = false;
                        break;
                    }
                }
                (IMPLICIT_REPEAT, safe)
            }
        };
        if safe {
            paint(&mut result.specializations, context, start, 1);
        }
    }
    loop_plans.paint(&mut result);
    Ok(result)
}
