//! (kuna `crtnames`) Name the statically linked C runtime of an x86 or x86-64 PE
//! image from a built-in fingerprint table.
//!
//! The table (`data/crtnames/*.bin`) is distilled by `scripts/gen_crtnames.py`
//! from Ghidra's FunctionID databases of the Visual Studio libraries: the C
//! runtime's functions under their C names, plus an unnamed competitor for every
//! other library function with the same code. A function is scored as Ghidra's
//! `FidProgramSeeker` scores it: its length in instructions, the constants that
//! agree, and the length of each caller and callee the library function also has.
//! A name needs [`THRESHOLD`], no other name with the same score, and constants no
//! other candidate fits better.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_calleepurge::cookie_check_report;
use kuna_sleigh::loadimage::ImageBytes;

use crate::pass::AnalysisOutput;

use super::extent::{decode_extent, ExtentBound, ExtentCoverage};
use super::hash::{FidHasher, NoRelocations, SHORT_HASH_CODE_UNIT_LENGTH};
use super::{kuna_cookiecheck, kuna_crtbehave, kuna_crtscope};
use super::kuna_insnmemo::InsnMemo;
use super::kuna_pcodevm::Image;

static X86: &[u8] = include_bytes!("../../../data/crtnames/x86.bin");
static X64: &[u8] = include_bytes!("../../../data/crtnames/x64.bin");
const MAGIC: &[u8] = b"KCR1";
const UNNAMED: u16 = u16::MAX;

/// Ghidra's `FidService.SCORE_THRESHOLD` (14.6), in hundredths of an instruction.
const THRESHOLD: u32 = 1460;
/// The weight of one agreeing constant, in hundredths of an instruction.
const CONSTANT: u32 = 67;
/// A function with this many callers or more gets no score from them.
const MAX_CALLERS: usize = 500;
/// More instructions than any function in the tables has.
const MAX_BODY: u32 = 8192;
/// The length an `AUTO_PASS` record counts for at least.
const AUTO_PASS_UNITS: u32 = 24;

/// The runtime functions their headers declare `noreturn`.
const NO_RETURN: &[&str] = &[
    "abort", "exit", "_exit", "_Exit", "quick_exit", "_amsg_exit", "_invoke_watson",
    "_invalid_parameter_noinfo_noreturn", "terminate", "__report_gsfailure",
    "__report_rangecheckfailure", "__report_securityfailure", "__report_securityfailureEx",
    "__scrt_fastfail", "_endthread", "_endthreadex", "longjmp",
];

const AUTO_PASS: u8 = 2;
const AUTO_FAIL: u8 = 4;
const FORCE_SPECIFIC: u8 = 8;
const FORCE_RELATION: u8 = 16;

struct Candidate {
    name: u16,
    units: u16,
    flags: u8,
    specifics: Range<usize>,
    callees: Range<usize>,
    callers: Range<usize>,
}

struct Table<'a> {
    names: Vec<&'a str>,
    /// Sorted, little-endian.
    hashes: &'a [[u8; 8]],
    /// Where each hash's candidates start, plus the end.
    buckets: Vec<u32>,
    candidates: Vec<Candidate>,
    /// The low half of a specific hash and the constants it covers.
    specifics: &'a [[u8; 5]],
    /// Sorted hash indices, per candidate side.
    relations: &'a [[u8; 2]],
}

/// The next `count` items of `N` bytes.
fn take<'a, const N: usize>(at: &mut &'a [u8], count: usize) -> Option<&'a [[u8; N]]> {
    let (items, rest) = at.split_at_checked(count.checked_mul(N)?)?;
    *at = rest;
    Some(items.as_chunks().0)
}

impl<'a> Table<'a> {
    fn load(file: &'a [u8]) -> Option<Self> {
        let mut at = file.strip_prefix(MAGIC)?;
        let mut sizes = take::<4>(&mut at, 5)?.iter().map(|&size| u32::from_le_bytes(size) as usize);
        let mut size = || sizes.next();
        let (names, hashes) = (take::<1>(&mut at, size()?)?.as_flattened(), take(&mut at, size()?)?);
        let names = names.split(|&b| b == b'\n').map(std::str::from_utf8).collect::<Result<_, _>>().ok()?;
        let mut buckets = vec![0];
        for [count] in take(&mut at, hashes.len())? {
            buckets.push(buckets.last()? + u32::from(*count));
        }
        let (mut constants, mut related) = (0, 0);
        let span = |at: &mut usize, count: u16| {
            let start = *at;
            *at += usize::from(count);
            start..*at
        };
        let candidates = take::<11>(&mut at, size()?)?
            .iter()
            .map(|row| {
                let field = |at: usize| u16::from_le_bytes([row[at], row[at + 1]]);
                Candidate {
                    name: field(0),
                    units: field(2),
                    flags: row[4],
                    specifics: span(&mut constants, field(5)),
                    callees: span(&mut related, field(7)),
                    callers: span(&mut related, field(9)),
                }
            })
            .collect();
        let (specifics, relations) = (take(&mut at, size()?)?, take(&mut at, size()?)?);
        let whole = specifics.len() >= constants && relations.len() >= related;
        whole.then_some(Self { names, hashes, buckets, candidates, specifics, relations })
    }

    fn index(&self, hash: u64) -> Option<u16> {
        self.hashes.binary_search_by_key(&hash, |&known| u64::from_le_bytes(known)).ok().map(|i| i as u16)
    }

    fn related(&self, side: &Range<usize>, other: &Body) -> u32 {
        let side = &self.relations[side.clone()];
        let known = other.index.is_some_and(|i| side.binary_search_by_key(&i, |&hash| u16::from_le_bytes(hash)).is_ok());
        if known { other.units } else { 0 }
    }

    /// The one name whose candidate scores highest for `bodies[at]`. One whose
    /// constants differ names nothing where another's agree: `_telli64` and `malloc`
    /// are each one call that passes three constants.
    fn name(&self, bodies: &[Body], at: usize) -> Option<&'a str> {
        let body = &bodies[at];
        let index = usize::from(body.index?);
        let bucket = self.buckets[index] as usize..self.buckets[index + 1] as usize;
        let mut best = (0, UNNAMED, false);
        let mut agreed = false;
        for candidate in &self.candidates[bucket] {
            let constants = self.constants(body, candidate);
            let agrees = constants.is_some_and(|count| count > 0);
            agreed |= agrees;
            let Some(score) = self.score(bodies, body, candidate, constants) else { continue };
            if score > best.0 {
                best = (score, candidate.name, agrees);
            } else if score == best.0 {
                best.1 = UNNAMED;
            }
        }
        let (_, name, agrees) = best;
        self.names.get(usize::from(name)).filter(|_| agrees || !agreed).copied()
    }

    /// How many constants agree, or `None` if one does not.
    fn constants(&self, body: &Body, candidate: &Candidate) -> Option<u32> {
        let specifics = &self.specifics[candidate.specifics.clone()];
        let specific = (body.specific as u32).to_le_bytes();
        specifics.iter().find(|row| row[..4] == specific).map(|row| u32::from(row[4]))
    }

    fn score(&self, bodies: &[Body], body: &Body, candidate: &Candidate, constants: Option<u32>) -> Option<u32> {
        let has = |flag| candidate.flags & flag != 0;
        if has(AUTO_FAIL) || (has(FORCE_SPECIFIC) && constants.is_none()) {
            return None;
        }
        let units = u32::from(candidate.units).max(if has(AUTO_PASS) { AUTO_PASS_UNITS } else { 0 });
        let sum = |side: &Range<usize>, others: &[usize]| -> u32 {
            others.iter().map(|&other| self.related(side, &bodies[other])).sum()
        };
        let callees = sum(&candidate.callees, &body.callees);
        if has(FORCE_RELATION) && callees == 0 {
            return None;
        }
        let callers = if body.callers.len() < MAX_CALLERS { sum(&candidate.callers, &body.callers) } else { 0 };
        let score = 100 * (units + callees + callers) + CONSTANT * constants.unwrap_or(0);
        (score >= THRESHOLD).then_some(score)
    }
}

/// One function: its fingerprint, and its callers and callees as body indices.
#[derive(Default)]
struct Body {
    index: Option<u16>,
    specific: u64,
    units: u32,
    callees: Vec<usize>,
    callers: Vec<usize>,
}

/// Whether `file` is an image the built-in tables can name functions of.
pub fn applies(file: &object::File<'_>) -> bool {
    use object::{Architecture::{I386, X86_64}, Object};
    file.format() == object::BinaryFormat::Pe && matches!(file.architecture(), I386 | X86_64)
}

/// Name the runtime functions among `entries`. One at the start of a `.pdata`
/// body is a function; one inside it is not. With `follow`, `entries` are not the
/// whole inventory: what the image's code calls counts too, and a function that gets
/// a name is reported as an entry.
pub fn run(
    arch: &Architecture,
    bytes: &[u8],
    mut entries: Vec<u64>,
    exec: &[(u64, u64)],
    follow: bool,
) -> AnalysisOutput {
    let file = match arch.archid.as_str() {
        id if id.starts_with("x86:LE:32:default") => X86,
        id if id.starts_with("x86:LE:64:default") => X64,
        _ => return AnalysisOutput::default(),
    };
    let (Some(table), Some(space), Some(translate), Some(image)) = (
        Table::load(file),
        arch.manage().get_default_code_space(),
        arch.translate().as_sleigh(),
        arch.translate().loader_rc().borrow().shared_bytes(),
    ) else {
        return AnalysisOutput::default();
    };
    let mut memo = InsnMemo::new(translate, space, &*image);
    let mut inventory = Vec::new();
    if follow {
        inventory.clone_from(&entries);
        inventory.sort_unstable();
        call_targets(&mut memo, &*image, &mut entries, exec);
    }
    entries.sort_unstable();
    entries.dedup();
    let bodies = crate::entry::kuna_pdatainterior::eligible_pdata_bodies(bytes);
    crate::entry::kuna_fdeinterior::suppress_interior_entries(&mut entries, &bodies);
    let mut crt_names = identify(arch, bytes, &table, &mut memo, &entries, exec);
    if arch.analysis_crtbehave {
        let named = |name: &str| crt_names.iter().find(|(_, given)| given == name).map(|(at, _)| *at);
        let known = Image {
            variables: writable_sections(bytes),
            exec: exec.to_vec(),
            cookie: kuna_cookiecheck::security_cookie(bytes),
            cookie_check: named("__security_check_cookie"),
            checks: ["__security_check_cookie", "__report_rangecheckfailure"].into_iter().filter_map(named).collect(),
        };
        let has_name = |entry: u64| crt_names.binary_search_by_key(&entry, |(at, _)| *at).is_ok();
        let (image_base, data) = data_sections(bytes);
        // What the call walk added is a function only if it gets a name.
        let joins: Vec<u64> = entries.iter().copied().filter(|entry| follow && inventory.binary_search(entry).is_err()).collect();
        let code = kuna_crtscope::Code {
            image: &*image,
            exec,
            data: &data,
            entries: &entries,
            joins: &joins,
            image_base,
            pointer: space.get_addr_size() as usize,
        };
        // With read-only memory folded, a value may be read through any number of
        // pointers: every function is worked out. `formatstring full` folds it while
        // it decompiles.
        let folds = arch.readonlypropagate || arch.analysis_formatstring.loop_pass();
        let selected = arch.kuna_selected.as_deref().filter(|_| !folds);
        let mut behaved = kuna_crtbehave::identify(translate, space, &known, &mut memo, &code, has_name, selected);
        behaved.retain(|(_, name)| crt_names.iter().all(|(_, given)| given != name));
        crt_names.extend(behaved.into_iter().map(|(at, name)| (at, name.to_owned())));
        crt_names.sort_unstable();
    }
    let mut out = AnalysisOutput { crt_names, ..AnalysisOutput::default() };
    if follow {
        out.entries = out.crt_names.iter().map(|(addr, _)| *addr).collect();
    }
    out.noreturn = out
        .crt_names
        .iter()
        .filter(|(_, name)| arch.analysis_noreturn_known && NO_RETURN.contains(&name.as_str()))
        .map(|(addr, name)| crate::pass::NoReturnFact { name: name.clone(), addr: *addr })
        .collect();
    out
}

/// The address the image's offsets count from, and the sections of its data.
fn data_sections(bytes: &[u8]) -> (u64, Vec<(u64, u64)>) {
    use object::{Object, ObjectSection, SectionKind};
    let Ok(file) = crate::loadimage_object::parse_object(bytes) else { return (0, Vec::new()) };
    let data = file.sections().filter(|section| !matches!(section.kind(), SectionKind::Text));
    (file.relative_address_base(), data.map(|section| (section.address(), section.address() + section.size())).collect())
}

fn writable_sections(bytes: &[u8]) -> Vec<(u64, u64)> {
    use object::{Object, ObjectSection, SectionFlags::Coff};
    let writable = |flags| matches!(flags, Coff { characteristics } if characteristics & object::pe::IMAGE_SCN_MEM_WRITE != 0);
    let Ok(file) = crate::loadimage_object::parse_object(bytes) else { return Vec::new() };
    let sections = file.sections().filter(|section| writable(section.flags()));
    sections.map(|section| (section.address(), section.address().saturating_add(section.size()))).collect()
}

/// Add what the code at `entries` calls, the target of every thunk's jump, and what
/// the code that walk does not reach calls.
fn call_targets(memo: &mut InsnMemo<'_>, image: &dyn ImageBytes, entries: &mut Vec<u64>, exec: &[(u64, u64)]) {
    let mut reached = HashMap::new();
    let mut pending: Vec<(u64, bool)> = entries.iter().map(|&entry| (entry, true)).collect();
    walk_calls(memo, &mut reached, pending, entries, exec);
    pending = Vec::new();
    for &(lo, hi) in exec {
        let mut code = vec![0; usize::try_from(hi.saturating_sub(lo)).unwrap_or(0)];
        image.fill_span(&mut code, lo);
        let mut covered = vec![false; code.len()];
        for (&vma, &len) in reached.iter().filter(|(vma, _)| (lo..hi).contains(*vma)) {
            let at = (vma - lo) as usize;
            let end = covered.len().min(at + len as usize);
            covered[at..end].fill(true);
        }
        pending.extend(
            unreached_calls(&code, &covered).into_iter().map(|at| (lo + at as u64, true)),
        );
    }
    entries.extend(pending.iter().map(|&(entry, _)| entry));
    walk_calls(memo, &mut reached, pending, entries, exec);
}

/// Where the `e8 rel32` calls among the uncovered bytes of `code` land, when that is
/// uncovered too and follows a return or padding. The byte is also a common
/// displacement, so neither the call nor its target is taken on trust: a target
/// still has to match a fingerprint.
fn unreached_calls(code: &[u8], covered: &[bool]) -> Vec<usize> {
    let starts = |to: usize| match &code[..to] {
        [.., 0xc3 | 0xcc | 0x90] | [.., 0xc2, _, 0] => true,
        before => before.is_empty(),
    };
    (0..code.len().saturating_sub(4))
        .filter(|&at| code[at] == 0xe8 && !covered[at])
        .filter_map(|at| {
            let rel = i32::from_le_bytes(code[at + 1..at + 5].try_into().ok()?);
            (at + 5).checked_add_signed(rel as isize)
        })
        .filter(|&to| to < code.len() && !covered[to] && starts(to))
        .collect()
}

/// Walk the code at `pending`, adding the functions it calls to `entries` and every
/// instruction with its length to `reached`.
fn walk_calls(
    memo: &mut InsnMemo<'_>,
    reached: &mut HashMap<u64, u32>,
    mut pending: Vec<(u64, bool)>,
    entries: &mut Vec<u64>,
    exec: &[(u64, u64)],
) {
    while let Some((start, is_entry)) = pending.pop() {
        let mut at = Some(start);
        while let Some(vma) = at {
            if !exec.iter().any(|&(lo, hi)| lo <= vma && vma < hi) || reached.contains_key(&vma) {
                break;
            }
            let Some(step) = memo.step(vma) else { break };
            reached.insert(vma, step.len);
            at = step.flow.fall_through.filter(|_| !step.flow.flow.is_terminal);
            // A function that is one jump is a thunk of another.
            let thunk = is_entry && vma == start && at.is_none();
            let (calls, branches) = (step.flow.calls(), step.flow.branches());
            entries.extend(calls.iter().chain(branches.iter().filter(|_| thunk)));
            pending.extend(calls.iter().map(|&to| (to, true)));
            pending.extend(branches.iter().map(|&to| (to, thunk)));
        }
    }
}

/// The runtime functions among `entries` (sorted, distinct) of the PE image
/// `arch` loads, by address.
fn identify(
    arch: &Architecture,
    bytes: &[u8],
    table: &Table<'_>,
    memo: &mut InsnMemo<'_>,
    entries: &[u64],
    exec: &[(u64, u64)],
) -> Vec<(u64, String)> {
    let (bodies, thunks) = bodies(arch, memo, entries, exec, table).unwrap_or_default();
    let mut names: BTreeMap<u64, String> =
        named_bodies(table, &bodies).into_iter().map(|(at, name)| (entries[at], name.to_owned())).collect();
    name_cookie_checks(arch, bytes, entries, &thunks, &mut names);
    names.into_iter().collect()
}

/// The bodies `table` names. An object file has its own copy of an inline function, so
/// a name may go to several bodies, but only to ones of the same code that call the
/// same functions: `strcpy_s` and `wcscpy_s` differ in nothing but one call.
fn named_bodies<'t>(table: &Table<'t>, bodies: &[Body]) -> Vec<(usize, &'t str)> {
    let same = |a: &Body, b: &Body| (a.index, a.specific, &a.callees) == (b.index, b.specific, &b.callees);
    let mut named: Vec<_> = (0..bodies.len()).filter_map(|at| Some((at, table.name(bodies, at)?))).collect();
    let mut owners: HashMap<&str, (usize, bool)> = HashMap::new();
    for &(at, name) in &named {
        let (first, copies) = owners.entry(name).or_insert((at, true));
        *copies &= same(&bodies[*first], &bodies[at]);
    }
    named.retain(|(_, name)| owners[name].1);
    named
}

/// Name what [`kuna_cookiecheck`] proves where the table has no name: the `/GS`
/// checker, and the handler it jumps to.
fn name_cookie_checks(
    arch: &Architecture,
    bytes: &[u8],
    entries: &[u64],
    thunks: &Thunks,
    names: &mut BTreeMap<u64, String>,
) {
    let Some(loaded) = arch.translate().loader_rc().borrow().shared_bytes() else { return };
    let Some(space) = arch.manage().get_default_code_space() else { return };
    let cookie = kuna_cookiecheck::security_cookie(bytes);
    let wide = space.get_addr_size() == 8;
    for &entry in entries {
        let mut code = [0; kuna_cookiecheck::CHECKER_BYTES];
        let missing = loaded.fill_span(&mut code, entry);
        let code = &code[..code.len().saturating_sub(missing)];
        let fail = match cookie {
            // Without a load configuration, what the x86 jump reaches decides.
            None if !wide && code.starts_with(&[0x3b, 0x0d]) => {
                cookie_check_report(arch, &Address::new(Rc::clone(space), entry))
            }
            _ => kuna_cookiecheck::failure_target(code, entry, cookie, wide),
        };
        let Some(fail) = fail else { continue };
        names.entry(entry).or_insert_with(|| "__security_check_cookie".to_owned());
        if let Ok(at) = entries.binary_search(&fail) {
            let at = thunks.get(&at).copied().unwrap_or(at);
            names.entry(entries[at]).or_insert_with(|| "__report_gsfailure".to_owned());
        }
    }
}

type Thunks = HashMap<usize, usize>;

fn bodies(
    arch: &Architecture,
    memo: &mut InsnMemo<'_>,
    entries: &[u64],
    exec: &[(u64, u64)],
    table: &Table<'_>,
) -> Option<(Vec<Body>, Thunks)> {
    let space = arch.manage().get_default_code_space()?;
    let translate = arch.translate().as_sleigh()?;
    let switches = std::cell::OnceCell::new();
    let position = |vma: u64| entries.binary_search(&vma).ok();
    let is_function = |vma: u64| position(vma).is_some();
    let mut hasher = FidHasher::new(super::skippers(arch));
    let mut thunks = HashMap::new();
    let mut bodies: Vec<Body> = Vec::with_capacity(entries.len());
    for (at, &entry) in entries.iter().enumerate() {
        let mut body = Body::default();
        let extent = decode_extent(
            arch, translate, &mut |vma| memo.step(vma), entry, ExtentBound::Entries { all: entries, limit: MAX_BODY },
            ExtentCoverage::Object(exec),
            &is_function, space, &switches,
        )
        .unwrap_or_default();
        if let ([insn], [target]) = (&extent.insns[..], &extent.callees[..]) {
            if insn.is_call && position(*target).is_some() {
                thunks.insert(at, position(*target)?);
            }
        }
        body.callees = extent.callees.iter().filter_map(|&callee| position(callee)).collect();
        if extent.insns.len() >= SHORT_HASH_CODE_UNIT_LENGTH as usize {
            let insns: Option<Vec<_>> = extent.insns.iter().map(|insn| memo.fingerprint(insn)).collect();
            if let Some(quad) = insns.and_then(|insns| hasher.hash(&insns, &NoRelocations)) {
                body.index = table.index(quad.full_hash);
                body.specific = quad.specific_hash;
                body.units = u32::from(quad.code_unit_size.max(0) as u16);
            }
        }
        bodies.push(body);
    }
    relate(&mut bodies, &thunks);
    Some((bodies, thunks))
}

/// Follow each call through jump thunks and record both ends of it once.
fn relate(bodies: &mut [Body], thunks: &Thunks) {
    for at in 0..bodies.len() {
        let mut callees = std::mem::take(&mut bodies[at].callees);
        if thunks.contains_key(&at) {
            continue;
        }
        for callee in &mut callees {
            for _ in 0..8 {
                let Some(&target) = thunks.get(callee) else { break };
                *callee = target;
            }
        }
        callees.sort_unstable();
        callees.dedup();
        for &callee in &callees {
            bodies[callee].callers.push(at);
        }
        bodies[at].callees = callees;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A candidate as the generator writes it: name, units, flags, its specific
    /// hashes with the constants each covers, and its callee and caller hashes.
    type Row<'a> = (Option<u16>, u16, u8, &'a [(u32, u8)], &'a [u16], &'a [u16]);

    fn table(names: &str, buckets: &[(u64, &[Row<'_>])]) -> Table<'static> {
        let (mut counts, mut rows, mut specifics, mut relations) = (vec![], vec![], vec![], vec![]);
        for (_, bucket) in buckets {
            counts.push(bucket.len() as u8);
            for (name, units, flags, consts, callees, callers) in *bucket {
                rows.extend(name.unwrap_or(UNNAMED).to_le_bytes());
                rows.extend(units.to_le_bytes());
                rows.push(*flags);
                for count in [consts.len(), callees.len(), callers.len()] {
                    rows.extend((count as u16).to_le_bytes());
                }
                for (specific, covered) in *consts {
                    specifics.extend(specific.to_le_bytes());
                    specifics.push(*covered);
                }
                relations.extend(callees.iter().chain(*callers).flat_map(|hash| hash.to_le_bytes()));
            }
        }
        let mut raw = MAGIC.to_vec();
        for size in [names.len(), buckets.len(), rows.len() / 11, specifics.len() / 5, relations.len() / 2] {
            raw.extend((size as u32).to_le_bytes());
        }
        raw.extend(names.as_bytes());
        raw.extend(buckets.iter().flat_map(|(hash, _)| hash.to_le_bytes()));
        raw.extend(counts.into_iter().chain(rows).chain(specifics).chain(relations));
        Table::load(raw.leak()).expect("a well-formed table")
    }

    fn body(index: u16, specific: u64, units: u32) -> Body {
        Body { index: Some(index), specific, units, ..Body::default() }
    }

    #[test]
    fn a_name_needs_the_threshold_from_its_length_and_constants() {
        let t = table("strcpy", &[(1, &[(Some(0), 14, 0, &[(7, 1)], &[], &[])])]);
        assert_eq!(t.name(&[body(0, 7, 14)], 0), Some("strcpy"));
        assert_eq!(t.name(&[body(0, 8, 14)], 0), None, "14 instructions alone are short of it");
        let t = table("strcpy", &[(1, &[(Some(0), 4, AUTO_PASS, &[], &[], &[])])]);
        assert_eq!(t.name(&[body(0, 7, 4)], 0), Some("strcpy"));
    }

    #[test]
    fn a_tie_names_nothing_and_more_evidence_breaks_it() {
        let two: &[Row<'_>] = &[(Some(0), 20, 0, &[(7, 2)], &[], &[]), (Some(1), 20, 0, &[(8, 2)], &[], &[])];
        let t = table("tolower\ntoupper", &[(1, two)]);
        assert_eq!(t.name(&[body(0, 9, 20)], 0), None);
        assert_eq!(t.name(&[body(0, 8, 20)], 0), Some("toupper"));
        let other: &[Row<'_>] = &[(None, 20, 0, &[], &[], &[]), (Some(0), 20, 0, &[(7, 2)], &[], &[])];
        let t = table("tolower", &[(1, other)]);
        assert_eq!(t.name(&[body(0, 9, 20)], 0), None, "another library has the same code");
        assert_eq!(t.name(&[body(0, 7, 20)], 0), Some("tolower"));
    }

    #[test]
    fn a_name_whose_constants_differ_yields_to_one_whose_agree() {
        let rows: &[Row<'_>] = &[(Some(0), 10, 0, &[(7, 5)], &[1], &[]), (Some(1), 10, 0, &[(8, 5)], &[], &[])];
        let t = table("_telli64\nmalloc", &[(1, rows), (2, &[])]);
        let mut bodies = vec![body(0, 8, 10), body(1, 0, 30)];
        bodies[0].callees = vec![1];
        assert_eq!(t.name(&bodies, 0), None);
        bodies[0].specific = 7;
        assert_eq!(t.name(&bodies, 0), Some("_telli64"));
        bodies[0].specific = 9;
        assert_eq!(t.name(&bodies, 0), Some("_telli64"), "neither agrees");
    }

    #[test]
    fn copies_of_one_function_share_its_name_and_different_code_gets_none() {
        let table = table("memcpy_s\nfree\n", &[
            (1, &[(Some(0), 20, 0, &[(7, 1), (8, 1)], &[], &[])]),
            (2, &[(Some(1), 20, 0, &[], &[], &[])]),
            (3, &[(Some(1), 20, 0, &[], &[], &[])]),
        ]);
        let same = [body(0, 7, 20), body(1, 0, 20), body(0, 7, 20)];
        assert_eq!(named_bodies(&table, &same), [(0, "memcpy_s"), (1, "free"), (2, "memcpy_s")]);
        assert_eq!(named_bodies(&table, &[body(0, 7, 20), body(0, 8, 20)]), []);
        let calls_itself = Body { callees: vec![1], ..body(0, 7, 20) };
        assert_eq!(named_bodies(&table, &[body(0, 7, 20), calls_itself]), []);
        assert_eq!(named_bodies(&table, &[body(1, 0, 20), body(2, 0, 20)]), []);
    }

    #[test]
    fn a_known_callee_or_caller_names_a_short_function() {
        let rows: &[Row<'_>] = &[(Some(0), 5, 0, &[], &[1], &[]), (Some(1), 5, 0, &[], &[], &[1])];
        let t = table("exit\nstart", &[(1, rows), (2, &[])]);
        let mut bodies = vec![body(0, 0, 5), body(1, 0, 30)];
        assert_eq!(t.name(&bodies, 0), None);
        bodies[0].callees = vec![1];
        relate(&mut bodies, &HashMap::new());
        assert_eq!(bodies[1].callers, [0]);
        assert_eq!(t.name(&bodies, 0), Some("exit"));
        bodies[1].callees = vec![0];
        bodies[0].callees.clear();
        bodies[1].callers.clear();
        relate(&mut bodies, &HashMap::new());
        assert_eq!(t.name(&bodies, 0), Some("start"));
    }

    #[test]
    fn a_call_in_unreached_code_gives_its_target_only_at_a_function_start() {
        let mut code = vec![0x90; 0x40];
        code[0x10..0x15].copy_from_slice(&[0xe8, 0x0b, 0, 0, 0]);
        code[0x1f] = 0xc3;
        let clear = vec![false; code.len()];
        assert_eq!(unreached_calls(&code, &clear), [0x20]);
        let mut covered = clear.clone();
        covered[0x10] = true;
        assert!(unreached_calls(&code, &covered).is_empty(), "the walk read that byte");
        // mov dword ptr [ebp-0x18], 0
        code[0x0e..0x15].copy_from_slice(&[0xc7, 0x45, 0xe8, 0, 0, 0, 0]);
        assert!(unreached_calls(&code, &clear).is_empty());
    }

    #[test]
    fn a_call_is_followed_through_jump_thunks() {
        let mut bodies: Vec<Body> = (0..3).map(|_| Body::default()).collect();
        bodies[0].callees = vec![1, 2];
        bodies[1].callees = vec![2];
        relate(&mut bodies, &HashMap::from([(1, 2)]));
        assert_eq!(bodies[0].callees, [2]);
        assert_eq!(bodies[2].callers, [0], "the thunk itself is no caller");
    }

    #[test]
    fn a_restricted_record_needs_the_evidence_it_asks_for() {
        let row = |flags| table("f", &[(1, &[(Some(0), 30, flags, &[(7, 1)], &[1], &[])]), (2, &[])]);
        assert_eq!(row(AUTO_FAIL).name(&[body(0, 7, 30)], 0), None);
        assert_eq!(row(FORCE_SPECIFIC).name(&[body(0, 8, 30)], 0), None);
        assert_eq!(row(FORCE_SPECIFIC).name(&[body(0, 7, 30)], 0), Some("f"));
        let mut bodies = vec![body(0, 7, 30), body(1, 0, 9)];
        assert_eq!(row(FORCE_RELATION).name(&bodies, 0), None);
        bodies[0].callees = vec![1];
        assert_eq!(row(FORCE_RELATION).name(&bodies, 0), Some("f"));
    }

    #[test]
    fn the_shipped_tables_are_well_formed() {
        let tables = [X86, X64].map(|file| Table::load(file).expect("a shipped table loads"));
        for table in &tables {
            assert!(table.hashes.iter().map(|&hash| u64::from_le_bytes(hash)).is_sorted() && table.names.is_sorted());
            assert_eq!(*table.buckets.last().unwrap() as usize, table.candidates.len());
            for candidate in &table.candidates {
                assert!(candidate.name == UNNAMED || usize::from(candidate.name) < table.names.len());
                for side in [&candidate.callees, &candidate.callers] {
                    assert!(table.relations[side.clone()].iter().map(|&hash| u16::from_le_bytes(hash)).is_sorted());
                }
            }
        }
        for name in NO_RETURN {
            let known = |name: &str| tables.iter().any(|table| table.names.contains(&name));
            assert!(known(name), "no table names {name}");
        }
        assert!(Table::load(&X86[..X86.len() / 2]).is_none() && Table::load(b"KCR1").is_none());
    }

    #[test]
    fn a_name_its_length_alone_gives_carries_no_other_evidence() {
        for file in [X86, X64] {
            let table = Table::load(file).expect("a shipped table loads");
            for bucket in table.buckets.windows(2) {
                let [candidate] = &table.candidates[bucket[0] as usize..bucket[1] as usize] else { continue };
                let units = u32::from(candidate.units).max(if candidate.flags & AUTO_PASS != 0 { AUTO_PASS_UNITS } else { 0 });
                let restricted = candidate.flags & (AUTO_FAIL | FORCE_SPECIFIC | FORCE_RELATION) != 0;
                if candidate.name != UNNAMED && !restricted && 100 * units >= THRESHOLD {
                    assert!(candidate.specifics.is_empty() && candidate.callees.is_empty() && candidate.callers.is_empty());
                }
            }
        }
    }
}
