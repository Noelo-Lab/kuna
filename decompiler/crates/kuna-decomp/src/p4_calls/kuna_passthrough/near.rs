//! (kuna) The store facts of one slot from the functions whose bytes can name it, in place of a
//! walk over the whole program.
//!
//! [`Refs`] lists once per run, from the bytes of the executable segments, every place that
//! can name an address of the data segments: on x86-64 each 4 bytes read as a displacement from
//! the next instruction or as an absolute address, on AArch64 each `adrp`, `adr` and literal
//! load. [`slot_facts`] walks the functions that hold such a place for the slot's object, or
//! for the [`WINDOW`] bytes below it, and no other. A place no walk decoded is a writer that
//! is not known, as is every slot on another processor.

use super::*;

/// How far below an object a base address may lie from which code reaches it.
const WINDOW: u64 = 4096;
/// The most instructions decoded for one slot, past which its writers are not all known.
const MAX_SLOT_INSNS: usize = 20_000;

#[derive(Clone, Copy, PartialEq)]
enum Isa {
    X64,
    A64,
}

/// The places in code that can name an address, sorted by that address.
pub(crate) struct Refs {
    isa: Isa,
    code: Vec<(u64, Vec<u8>)>,
    /// `(address named, or the page of an adrp, place, whether it can be a base register's value)`.
    data: Vec<(u64, u64, bool)>,
    /// [`data_words`], read for the first slot that asks.
    pub(super) words: std::cell::OnceCell<Option<Vec<u64>>>,
}

fn i32_at(b: &[u8], i: usize) -> i64 {
    i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as i64
}

/// Is the RIP-relative operand whose displacement is at `i` one of `call`, `jmp`, `push`, a `mov`
/// to a register or a `cmp` with a constant? Those neither write the memory nor keep its address.
/// (With an EVEX prefix the same opcode bytes are other instructions.)
fn only_reads(b: &[u8], i: usize) -> bool {
    if i < 6 || b[i - 1] & 0xc7 != 5 || b[i - 6] == 0x62 {
        return false;
    }
    let sub = (b[i - 1] >> 3) & 7;
    match b[i - 2] {
        0x8b => b[i - 3] != 0x0f,
        0xff => matches!(sub, 2 | 4 | 6),
        0x83 => sub == 7,
        _ => false,
    }
}

/// The address the AArch64 instruction `w` at `at` names as data, and whether it is a page.
fn a64_data(w: u32, at: u64) -> Option<u64> {
    let imm = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
    if w & 0x1f00_0000 == 0x1000_0000 {
        let v = imm((((w >> 5) & 0x7ffff) << 2) | ((w >> 29) & 3), 21);
        return Some(if w >> 31 == 1 { (at & !0xfff).wrapping_add_signed(v << 12) } else { at.wrapping_add_signed(v) });
    }
    (w & 0x3b00_0000 == 0x1800_0000).then(|| at.wrapping_add_signed(imm((w >> 5) & 0x7ffff, 19) << 2))
}

/// The address the AArch64 branch `w` at `at` goes to.
fn a64_branch(w: u32, at: u64) -> Option<u64> {
    let imm = |v: u32, bits: u32| ((v << (32 - bits)) as i32 >> (32 - bits)) as i64;
    let words = if w & 0x7c00_0000 == 0x1400_0000 {
        imm(w & 0x3ff_ffff, 26)
    } else if w & 0xfe00_0000 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 {
        imm((w >> 5) & 0x7ffff, 19)
    } else if w & 0x7e00_0000 == 0x3600_0000 {
        imm((w >> 5) & 0x3fff, 14)
    } else {
        return None;
    };
    Some(at.wrapping_add_signed(words << 2))
}

fn isa(arch: &Architecture) -> Option<Isa> {
    if arch.archid.starts_with("x86:LE:64") {
        Some(Isa::X64)
    } else if arch.archid.starts_with("AARCH64:LE:64") {
        Some(Isa::A64)
    } else {
        None
    }
}

/// Clear the ELF64 header and program headers at the start of a segment: they name every
/// segment's address, and are not code.
fn blank_headers(b: &mut [u8]) {
    if b.len() < 64 || !b.starts_with(b"\x7fELF\x02") {
        return;
    }
    let half = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    let table = u64::from_le_bytes(b[32..40].try_into().unwrap_or_default()) as usize;
    let end = table.saturating_add(half(54) * half(56)).min(b.len());
    b[..64].fill(0);
    if table < end {
        b[table..end].fill(0);
    }
}

fn build(arch: &Architecture, space: &Rc<AddrSpace>) -> Option<Refs> {
    let isa = isa(arch)?;
    let loader = arch.translate().loader_rc();
    let segs = loader.try_borrow().ok()?.get_segments();
    use kuna_sleigh::loadimage::section_flags::{CODE, READONLY};
    let mut ranges: Vec<(u64, u64)> = segs.iter().filter(|s| s.2 & CODE != 0).map(|s| (s.0, s.1)).collect();
    // Only memory the program can write holds a slot that a store fills.
    let written = segs.iter().filter(|s| s.2 & (CODE | READONLY) == 0).map(|s| (s.0, s.0.saturating_add(s.1)));
    let (mut lo, hi) = written.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or((u64::MAX, 0));
    lo = lo.saturating_sub(WINDOW);
    let mut hi = hi;
    if segs.is_empty() {
        // A test image states its code as its read-only bytes.
        let mut fixed = kuna_base::address::RangeList::new();
        loader.try_borrow().ok()?.get_readonly(&mut fixed);
        ranges = fixed.iter().map(|r| (r.get_first(), r.get_last() - r.get_first() + 1)).collect();
        (lo, hi) = (0, u64::MAX);
    }
    let mut code = Vec::new();
    for (start, size) in ranges {
        let mut buf = vec![0u8; size as usize];
        loader.try_borrow_mut().ok()?.load_fill(&mut buf, &Address::new(Rc::clone(space), start)).ok()?;
        blank_headers(&mut buf);
        code.push((start, buf));
    }
    if code.is_empty() {
        return None;
    }
    let exec: Vec<(u64, u64)> = code.iter().map(|(s, b)| (*s, *s + b.len() as u64)).collect();
    // An address inside code is asked for by `Refs::to_code` alone.
    let keep = |v: u64| v >= lo && v < hi && !exec.iter().any(|&(a, b)| v >= a && v.saturating_add(MAX_STORE + 4) < b);
    // An image linked at zero has no absolute address in its code.
    let relative = segs.iter().any(|s| s.0 == 0);
    let mut out = Vec::new();
    for (start, buf) in &code {
        match isa {
            Isa::X64 => {
                for i in 0..buf.len().saturating_sub(3) {
                    let (at, d) = (start + i as u64, i32_at(buf, i));
                    let near = (at + 4).wrapping_add_signed(d);
                    if keep(near) && !only_reads(buf, i) {
                        // Only `lea` puts the address itself in a register.
                        let base = i >= 2 && buf[i - 2] == 0x8d && buf[i - 1] & 0xc7 == 5;
                        out.push((near, at, base));
                    }
                    if !relative {
                        let wide = buf.get(i..i + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or_default()));
                        out.extend([d as u64, d as u32 as u64, wide].into_iter().filter(|&v| keep(v)).map(|v| (v, at, true)));
                    }
                }
            }
            Isa::A64 => {
                for i in (0..buf.len().saturating_sub(3)).step_by(4) {
                    let at = start + i as u64;
                    if let Some(v) = a64_data(i32_at(buf, i) as u32, at).filter(|&v| keep(v)) {
                        out.push((v, at, true));
                    }
                }
            }
        }
    }
    out.sort_unstable();
    Some(Refs { isa, code, data: out, words: std::cell::OnceCell::new() })
}

impl Refs {
    /// The places that can name an address of `lo..hi`, or a base below it.
    fn to_data(&self, lo: u64, hi: u64) -> Vec<u64> {
        // An immediate after the displacement moves the next instruction by up to 4 bytes.
        let from = match self.isa {
            Isa::X64 => lo.saturating_sub(WINDOW + 4),
            Isa::A64 => lo.saturating_sub(WINDOW) & !0xfff,
        };
        let at = self.data.partition_point(|r| r.0 < from);
        let near = lo.saturating_sub(MAX_STORE + 4);
        self.data[at..].iter().take_while(|r| r.0 < hi).filter(|r| r.2 || r.0 >= near).map(|r| r.1).collect()
    }

    /// The places that can name a word of `lo..hi` or the start of a store over it.
    fn to_slot(&self, lo: u64, hi: u64) -> Vec<u64> {
        let from = if self.isa == Isa::A64 { lo & !0xfff } else { lo.saturating_sub(MAX_STORE + 4) };
        let at = self.data.partition_point(|r| r.0 < from);
        self.data[at..].iter().take_while(|r| r.0 < hi).map(|r| r.1).collect()
    }

    /// The places that can call, jump to or name the function at `f`.
    fn to_code(&self, f: u64) -> Vec<u64> {
        let mut out = Vec::new();
        for (start, buf) in &self.code {
            match self.isa {
                Isa::X64 => {
                    for i in 0..buf.len().saturating_sub(3) {
                        let (at, d) = (start + i as u64, i32_at(buf, i));
                        let back = f.wrapping_sub((at + 4).wrapping_add_signed(d));
                        if back <= 4 || d as u64 == f {
                            out.push(at);
                        }
                    }
                    let near = (f.saturating_sub(129).max(*start))..(f + 128).min(start + buf.len() as u64);
                    for at in near {
                        let short = buf[(at - start) as usize] as i8 as i64;
                        let op = at.checked_sub(start + 1).map(|i| buf[i as usize]);
                        if matches!(op, Some(0xeb | 0x70..=0x7f | 0xe0..=0xe3)) && (at + 1).wrapping_add_signed(short) == f {
                            out.push(at);
                        }
                    }
                }
                Isa::A64 => {
                    for i in (0..buf.len().saturating_sub(3)).step_by(4) {
                        let (at, w) = (start + i as u64, i32_at(buf, i) as u32);
                        if a64_branch(w, at) == Some(f) || a64_data(w, at).is_some_and(|v| v == f || v == f & !0xfff) {
                            out.push(at);
                        }
                    }
                }
            }
        }
        out
    }
}

/// Is `at` inside an instruction of `lens`?
fn decoded(lens: &[(u64, u32)], at: u64) -> bool {
    lens.partition_point(|l| l.0 <= at).checked_sub(1).is_some_and(|i| at - lens[i].0 < lens[i].1 as u64)
}

/// The addresses of the functions the symbols name, sorted.
fn entries(arch: &Architecture) -> Vec<u64> {
    let mut out: Vec<u64> = arch.symboltab.function_entries().iter().map(|a| a.get_offset()).collect();
    out.sort_unstable();
    out
}

fn refs(arch: &mut Architecture, space: &Rc<AddrSpace>) -> Option<Rc<Refs>> {
    if arch.kuna_indirect_refs.is_none() {
        arch.kuna_indirect_refs = Some(build(arch, space).map(Rc::new));
    }
    arch.kuna_indirect_refs.clone().flatten()
}

/// What the functions that can name the words `lo..hi` store there, and what the callers of a
/// function that stores its own parameter pass it; with `object`, what those that can name the
/// object around the words do with its address too.
pub(super) fn slot_facts(
    arch: &mut Architecture,
    (lo, hi): (u64, u64),
    object: Option<(u64, u64)>,
    space: &Rc<AddrSpace>,
) -> SlotFacts {
    let mut prog = SlotFacts { blind: true, ..Default::default() };
    let Some(refs) = refs(arch, space) else { return prog };
    // The index holds no address inside code.
    if refs.code.iter().any(|(start, b)| lo < start + b.len() as u64 && *start < hi) {
        return prog;
    }
    prog.blind = false;
    let mut places = refs.to_slot(lo, hi);
    if let Some((olo, ohi)) = object {
        places.extend(refs.to_data(olo, ohi));
    }
    let entries = if places.is_empty() { Vec::new() } else { entries(arch) };
    let mut walked: BTreeMap<u64, Option<Rc<FnFacts>>> = BTreeMap::new();
    let mut asked: BTreeSet<u64> = BTreeSet::new();
    while !places.is_empty() {
        let mut found: BTreeSet<u64> = BTreeSet::new();
        for at in std::mem::take(&mut places) {
            let Some(owner) = entries.partition_point(|&e| e <= at).checked_sub(1).map(|i| entries[i]) else {
                prog.blind = true;
                continue;
            };
            let facts = match walked.get(&owner) {
                Some(f) => f.clone(),
                None if prog.insns > MAX_SLOT_INSNS => {
                    prog.blind = true;
                    break;
                }
                None => {
                    let f = facts_of(arch, &Address::new(Rc::clone(space), owner));
                    if let Some(f) = &f {
                        prog.insns += f.insns;
                        found.extend(f.stores.iter().filter(|(a, s, v)| {
                            matches!(v, Stored::Param(..)) && *a < hi && a.saturating_add(*s as u64) > lo
                        }).map(|_| owner));
                    }
                    walked.insert(owner, f.clone());
                    f
                }
            };
            if !facts.is_some_and(|f| decoded(&f.lens, at)) {
                prog.blind = true;
            }
        }
        for f in found {
            if asked.insert(f) {
                places.extend(refs.to_code(f));
            }
        }
    }
    for (e, f) in walked.iter().filter_map(|(e, f)| Some((*e, f.as_ref()?))) {
        for (a, s, v) in &f.stores {
            prog.stores.entry(*a).or_default().insert((*s, *v, e));
        }
        prog.escaped.extend(f.escapes.iter().copied());
        prog.taken.extend(f.taken.iter().copied());
        for (callee, args) in &f.sites {
            let passed = prog.sites.entry(*callee).or_default();
            passed.calls += 1;
            for &(o, s, c) in args {
                let (calls, constants) = passed.constants.entry((o, s)).or_default();
                *calls += 1;
                constants.insert(c);
            }
        }
    }
    prog.refs = Some(refs);
    prog
}
