//! PE exception directory (`.pdata`) on x64, ARM64 and ARMNT: each function's
//! unwind data says whether it has an exception handler, and the handler's data
//! says where it resumes the function.
//!
//! - x64 `UNWIND_INFO` without `UNW_FLAG_EHANDLER` has no resumption point: the
//!   dispatcher (`RtlDispatchException`) only asks a frame with that flag to take
//!   an exception, and only such a frame becomes an unwind's target. With
//!   `UNW_FLAG_UHANDLER` alone it can still hold a `__finally`. Chained
//!   entries (`UNW_FLAG_CHAININFO`) take the handler of the entry they chain to.
//!   On ARM64 and ARMNT, an `.xdata` record without its `X` bit, and packed
//!   unwind data, have none.
//! - `__C_specific_handler` (and `__GSHandlerCheck_SEH`, which carries the same
//!   scope table): a scope entry with a `JumpTarget` is an `__except` block, so a
//!   throw from its range resumes at the target; one without is a `__finally`.
//! - `__GSHandlerCheck` only checks the stack cookie: none.
//! - `__CxxFrameHandler3` (and `__CxxFrameHandler`, `__CxxFrameHandler2`,
//!   `__GSHandlerCheck_EH`): a `FuncInfo` with no try block has none, its unwind
//!   map's cleanups end in a rethrow. `__CxxFrameHandler4` (`__GSHandlerCheck_EH4`):
//!   the same when the `FuncInfo4` header has no try-block map. A try block is
//!   refused: its continuation is the address the catch funclet returns.
//! - A GNU personality (`__gxx_personality_seh0` and kin, MinGW) carries the GCC
//!   LSDA as its handler data.
//! - A handler the image does not name (a stripped static MinGW program's) is
//!   that personality when its data reads as an LSDA of its function.
//! - Any other handler is refused.
//!
//! A 32-bit x86 image registers handlers in its frames instead
//! ([`super::x86seh`]). The other PE machines' tables are not decoded: such an
//! image that names an exception handler is refused as a whole.

use object::pe::{
    IMAGE_DIRECTORY_ENTRY_EXCEPTION, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_ARMNT,
    IMAGE_FILE_MACHINE_I386,
};
use object::read::pe::{ImageNtHeaders, PeFile};
use object::read::Object;
use object::LittleEndian as LE;

use super::ehframe::lsda_cover;
use super::mem::Mem;
use super::{Cover, Names, Region, Site};

pub(super) const UNDECODED: &str =
    "the image names an exception handler, and kuna does not decode this machine's exception directory";
const MALFORMED: &str = "its unwind data does not parse";
const UNKNOWN_HANDLER: &str = "its exception handler is not one kuna decodes";
pub(crate) const TRY_BLOCKS: &str = "it has a C++ try block, whose continuation its catch funclet computes";

const UNW_FLAG_EHANDLER: u8 = 1;
const UNW_FLAG_UHANDLER: u8 = 2;
const UNW_FLAG_CHAININFO: u8 = 4;

/// What reading the exception directory found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Regions were pushed for every entry (or there is no directory).
    Read,
    /// An entry did not parse, so the addresses no region covers are unknown.
    Incomplete(&'static str),
    /// A 32-bit x86 image: handlers are registered in frames.
    FrameBased,
    /// A machine whose directory this module does not decode.
    Undecoded,
}

pub(super) fn read(file: &object::File, bytes: &[u8], mem: &Mem, names: &Names, regions: &mut Vec<Region>) -> Outcome {
    match file {
        object::File::Pe64(pe) => typed(pe, bytes, mem, names, regions),
        object::File::Pe32(pe) => typed(pe, bytes, mem, names, regions),
        object::File::Coff(_) if file.architecture() == object::Architecture::I386 => Outcome::FrameBased,
        _ => Outcome::Read,
    }
}

fn typed<Pe: ImageNtHeaders>(pe: &PeFile<Pe>, bytes: &[u8], mem: &Mem, names: &Names, regions: &mut Vec<Region>) -> Outcome {
    let machine = pe.nt_headers().file_header().machine.get(LE);
    match machine {
        IMAGE_FILE_MACHINE_I386 => return Outcome::FrameBased,
        IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64 | IMAGE_FILE_MACHINE_ARMNT => {}
        _ => return Outcome::Undecoded,
    }
    let Some(dir) = pe.data_directories().get(IMAGE_DIRECTORY_ENTRY_EXCEPTION) else { return Outcome::Read };
    if dir.size.get(LE) == 0 {
        return Outcome::Read;
    }
    let Ok(data) = dir.data(bytes, &pe.section_table()) else { return Outcome::Incomplete(MALFORMED) };
    let base = pe.relative_address_base();
    match machine {
        IMAGE_FILE_MACHINE_AMD64 => x64(data, base, mem, names, regions),
        _ => arm(data, base, machine == IMAGE_FILE_MACHINE_ARMNT, mem, names, regions),
    }
}

/// Whether the image base leaves room above it for every address this module
/// forms: the base plus a 32-bit RVA plus a record's small offsets. A PE32+
/// `ImageBase` is a 64-bit field of the analysed input, and a crafted one near
/// the top of the address space would overflow those additions.
fn room_above(base: u64) -> bool {
    base.checked_add(1 << 33).is_some()
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

pub(super) fn x64(data: &[u8], base: u64, mem: &Mem, names: &Names, regions: &mut Vec<Region>) -> Outcome {
    if !room_above(base) {
        return Outcome::Incomplete(MALFORMED);
    }
    for record in data.chunks_exact(12) {
        let (begin, end, info) = (u32_at(record, 0), u32_at(record, 4), u32_at(record, 8));
        if begin == 0 && end == 0 {
            continue;
        }
        if end <= begin {
            return Outcome::Incomplete(MALFORMED);
        }
        let range = (base + u64::from(begin), base + u64::from(end));
        regions.push(Region { start: range.0, end: range.1, cover: x64_cover(base, info, range, mem, names) });
    }
    Outcome::Read
}

/// Follow `info` (through indirect entries and chains) to the primary unwind
/// info, and read its handler.
fn x64_cover(base: u64, mut info: u32, range: (u64, u64), mem: &Mem, names: &Names) -> Cover {
    for _ in 0..32 {
        if info & 1 != 0 {
            let Some(entry) = mem.read(base + u64::from(info & !1), 12) else { return Cover::Unknown(MALFORMED) };
            info = u32_at(entry, 8);
            continue;
        }
        let at = base + u64::from(info);
        let Some(head) = mem.read(at, 4) else { return Cover::Unknown(MALFORMED) };
        let (version, flags, codes) = (head[0] & 7, head[0] >> 3, u64::from(head[2]));
        if !(1..=2).contains(&version) {
            return Cover::Unknown(MALFORMED);
        }
        let after = at + 4 + 2 * ((codes + 1) & !1);
        if flags & UNW_FLAG_CHAININFO != 0 {
            let Some(entry) = mem.read(after, 12) else { return Cover::Unknown(MALFORMED) };
            info = u32_at(entry, 8);
            continue;
        }
        if flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER) == 0 {
            return Cover::Never;
        }
        let Some(handler) = mem.word(after, 4, true) else { return Cover::Unknown(MALFORMED) };
        let cover = handler_cover(base + handler, after + 4, base, range, 8, false, mem, names);
        if flags & UNW_FLAG_EHANDLER != 0 {
            return cover;
        }
        // Asked to unwind only, the handler takes no exception. A C++ one runs
        // destructors, any other may run a `__finally` block that returns.
        return match cover {
            Cover::Never | Cover::Unknown(TRY_BLOCKS) => Cover::Never,
            _ => Cover::Sites(vec![finally(range.0)]),
        };
    }
    Cover::Unknown(MALFORMED)
}

pub(super) fn arm(data: &[u8], base: u64, thumb: bool, mem: &Mem, names: &Names, regions: &mut Vec<Region>) -> Outcome {
    if !room_above(base) {
        return Outcome::Incomplete(MALFORMED);
    }
    let unit: u64 = if thumb { 2 } else { 4 };
    let ptr = if thumb { 4 } else { 8 };
    for record in data.chunks_exact(8) {
        let (begin, unwind) = (u32_at(record, 0), u32_at(record, 4));
        if begin == 0 && unwind == 0 {
            continue;
        }
        let start = base + u64::from(if thumb { begin & !1 } else { begin });
        let (len, cover) = match unwind & 3 {
            0 => {
                let at = base + u64::from(unwind);
                let Some(head) = mem.word(at, 4, true) else { return Outcome::Incomplete(MALFORMED) };
                let len = (head & 0x3_ffff) * unit;
                (len, xdata_cover(at, head, base, (start, start + len), thumb, ptr, mem, names))
            }
            1 | 2 => (((u64::from(unwind) >> 2) & 0x7ff) * unit, Cover::Never),
            _ => return Outcome::Incomplete(MALFORMED),
        };
        regions.push(Region { start, end: start + len, cover });
    }
    Outcome::Read
}

/// The handler an ARM64/ARMNT `.xdata` record at `at` (first word `head`) names.
#[allow(clippy::too_many_arguments)]
fn xdata_cover(at: u64, head: u64, base: u64, range: (u64, u64), thumb: bool, ptr: usize, mem: &Mem, names: &Names) -> Cover {
    if head & (1 << 20) == 0 {
        return Cover::Never;
    }
    let single_epilog = head & (1 << 21) != 0;
    let (mut epilogs, mut words) =
        if thumb { ((head >> 23) & 0x1f, (head >> 28) & 0xf) } else { ((head >> 22) & 0x1f, (head >> 27) & 0x1f) };
    let mut next = at + 4;
    if epilogs == 0 && words == 0 {
        let Some(extended) = mem.word(next, 4, true) else { return Cover::Unknown(MALFORMED) };
        epilogs = extended & 0xffff;
        words = (extended >> 16) & 0xff;
        next += 4;
    }
    if !single_epilog {
        next += 4 * epilogs;
    }
    next += 4 * words;
    let Some(handler) = mem.word(next, 4, true) else { return Cover::Unknown(MALFORMED) };
    handler_cover(base + handler, next + 4, base, range, ptr, thumb, mem, names)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handler {
    Scopes,
    Cookie,
    Fh3,
    Fh4,
    Gnu,
}

fn handler_kind(name: &str) -> Option<Handler> {
    Some(match name {
        "C_specific_handler" | "C_specific_handler_noexcept" | "GSHandlerCheck_SEH" => Handler::Scopes,
        "GSHandlerCheck" => Handler::Cookie,
        "CxxFrameHandler" | "CxxFrameHandler2" | "CxxFrameHandler3" | "GSHandlerCheck_EH" => Handler::Fh3,
        "CxxFrameHandler4" | "GSHandlerCheck_EH4" => Handler::Fh4,
        "gxx_personality_seh0" | "gcc_personality_seh0" | "objc_personality_seh0" | "gnat_personality_seh0"
        | "rust_eh_personality" => Handler::Gnu,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn handler_cover(
    handler: u64,
    data: u64,
    base: u64,
    (start, end): (u64, u64),
    ptr: usize,
    thumb: bool,
    mem: &Mem,
    names: &Names,
) -> Cover {
    let kinds: Vec<Handler> = names.at(handler).iter().filter_map(|name| handler_kind(name)).collect();
    let Some(&kind) = kinds.first() else {
        // `DW_EH_PE_omit` for the landing pads' base: no scope table's count and
        // no RVA of an aligned record starts with it.
        let unnamed = names.at(handler).is_empty() && mem.word(data, 1, true) == Some(0xff);
        return match unnamed.then(|| lsda_cover(mem, data, (start, end - start), ptr, true)) {
            Some(cover @ (Cover::Never | Cover::Sites(_))) => cover,
            _ => Cover::Unknown(UNKNOWN_HANDLER),
        };
    };
    if kinds.iter().any(|&other| other != kind) {
        return Cover::Unknown(UNKNOWN_HANDLER);
    }
    match kind {
        Handler::Scopes => scopes(data, base, thumb, mem),
        Handler::Cookie => Cover::Never,
        Handler::Fh3 => {
            let Some(info) = mem.word(data, 4, true) else { return Cover::Unknown(MALFORMED) };
            let info = base + info;
            match (mem.word(info, 4, true), mem.word(info + 12, 4, true)) {
                (Some(magic), Some(tries)) if (0x1993_0520..=0x1993_0522).contains(&(magic & 0x1fff_ffff)) => {
                    if tries == 0 {
                        Cover::Never
                    } else {
                        Cover::Unknown(TRY_BLOCKS)
                    }
                }
                _ => Cover::Unknown(MALFORMED),
            }
        }
        Handler::Fh4 => {
            let Some(info) = mem.word(data, 4, true) else { return Cover::Unknown(MALFORMED) };
            match mem.word(base + info, 1, true) {
                Some(header) if header & 0x10 == 0 => Cover::Never,
                Some(_) => Cover::Unknown(TRY_BLOCKS),
                None => Cover::Unknown(MALFORMED),
            }
        }
        Handler::Gnu => lsda_cover(mem, data, (start, end - start), ptr, true),
    }
}

/// A `__finally` block at `at`, whose `return` ends the unwind in its function. No
/// table says where, so the site covers no address.
fn finally(at: u64) -> Site {
    Site { start: at, end: at, at, cleanup: false }
}

/// A `C_SCOPE_TABLE` at `data`: `Count`, then `{Begin, End, Handler, JumpTarget}`.
fn scopes(data: u64, base: u64, thumb: bool, mem: &Mem) -> Cover {
    if mem.exhausted() {
        return Cover::Unknown(super::TOO_MANY);
    }
    let Some(count) = mem.word(data, 4, true) else { return Cover::Unknown(MALFORMED) };
    let Some(table) = usize::try_from(count).ok().and_then(|n| n.checked_mul(16)).and_then(|n| mem.read(data + 4, n))
    else {
        return Cover::Unknown(MALFORMED);
    };
    // Every record read counts against the image's budget, so entries that all
    // name one scope table cannot multiply the work without bound.
    if !mem.spend(table.len() / 16) {
        return Cover::Unknown(super::TOO_MANY);
    }
    let clear = |rva: u32| base + u64::from(if thumb { rva & !1 } else { rva });
    let mut sites = Vec::new();
    for scope in table.chunks_exact(16) {
        let (begin, end, target) = (u32_at(scope, 0), u32_at(scope, 4), u32_at(scope, 12));
        if target == 0 {
            sites.push(finally(clear(begin)));
            continue;
        }
        if end <= begin {
            return Cover::Unknown(MALFORMED);
        }
        sites.push(Site { start: clear(begin), end: clear(end), at: clear(target), cleanup: false });
    }
    if sites.is_empty() {
        Cover::Never
    } else {
        Cover::Sites(sites)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(u64, &str)]) -> Names {
        let mut names = Names::empty();
        for &(addr, name) in pairs {
            names.add(Some(addr), name);
        }
        names
    }

    /// One x64 function at RVA 0x1000..0x1100 whose unwind info at 0x3000 has
    /// `flags` and, after two unwind codes, handler 0x2000 and `data`.
    fn image(flags: u8, data: &[u8]) -> Vec<u8> {
        let mut info = vec![1 | (flags << 3), 4, 2, 0, 0, 0, 0, 0];
        info.extend_from_slice(&0x2000u32.to_le_bytes());
        info.extend_from_slice(data);
        info
    }

    /// A crafted `ImageBase` with no room above it for the RVAs is refused, not
    /// added: `base + begin` would overflow (0x1000 past 0xffff_ffff_ffff_f000).
    #[test]
    fn an_image_base_at_the_top_of_the_address_space_is_refused() {
        let mut pdata = Vec::new();
        for v in [0x1000u32, 0x1100, 0x3000] {
            pdata.extend_from_slice(&v.to_le_bytes());
        }
        let (mem, names) = (Mem::default(), Names::empty());
        let mut regions = Vec::new();
        assert_eq!(x64(&pdata, 0xffff_ffff_ffff_f000, &mem, &names, &mut regions), Outcome::Incomplete(MALFORMED));
        assert_eq!(arm(&pdata[..8], 0xffff_ffff_ffff_f000, false, &mem, &names, &mut regions), Outcome::Incomplete(MALFORMED));
        assert!(regions.is_empty());
    }

    fn run(info: &[u8], extra: &[(u64, &[u8])], handler: &str) -> Vec<Region> {
        let mut spans = vec![(0x1_4000_3000u64, info)];
        spans.extend_from_slice(extra);
        let mem = Mem::from_spans(spans);
        let mut pdata = Vec::new();
        for v in [0x1000u32, 0x1100, 0x3000] {
            pdata.extend_from_slice(&v.to_le_bytes());
        }
        let mut regions = Vec::new();
        let names = names(&[(0x1_4000_2000, handler)]);
        assert_eq!(x64(&pdata, 0x1_4000_0000, &mem, &names, &mut regions), Outcome::Read);
        regions
    }

    #[test]
    fn a_function_without_an_exception_handler_resumes_nothing() {
        let regions = run(&image(0, &[]), &[], "__C_specific_handler");
        assert_eq!(regions[0].cover, Cover::Never);
    }

    #[test]
    fn an_except_scope_resumes_at_its_jump_target() {
        let mut data = 2u32.to_le_bytes().to_vec();
        for v in [0x1010u32, 0x1020, 0x1, 0x1080, 0x1030, 0x1040, 0x1050, 0] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let regions = run(&image(3, &data), &[], "__C_specific_handler");
        assert_eq!(
            regions[0].cover,
            Cover::Sites(vec![
                Site { start: 0x1_4000_1010, end: 0x1_4000_1020, at: 0x1_4000_1080, cleanup: false },
                Site { start: 0x1_4000_1030, end: 0x1_4000_1030, at: 0x1_4000_1030, cleanup: false },
            ])
        );
        // The `__finally` gives its range no point, but its `return` can end an unwind.
        let finally = regions[0].cover.clone();
        let Cover::Sites(sites) = finally else { unreachable!() };
        let region = Region { start: regions[0].start, end: regions[0].end, cover: Cover::Sites(sites[1..].to_vec()) };
        let resume = super::super::Resumption::from_regions(vec![region], vec![], None);
        assert!(resume.catches());
        assert!(resume.sites.items.is_empty());
    }

    #[test]
    fn a_cxx_frame_without_try_blocks_resumes_nothing_and_one_with_is_refused() {
        let funcinfo = |tries: u32| {
            let mut f = Vec::new();
            for v in [0x1993_0522u32, 2, 0x5000, tries] {
                f.extend_from_slice(&v.to_le_bytes());
            }
            f
        };
        let data = 0x4000u32.to_le_bytes();
        let none = funcinfo(0);
        let regions = run(&image(3, &data), &[(0x1_4000_4000, &none[..])], "__CxxFrameHandler3");
        assert_eq!(regions[0].cover, Cover::Never);
        let some = funcinfo(1);
        let regions = run(&image(3, &data), &[(0x1_4000_4000, &some[..])], "__CxxFrameHandler3");
        assert_eq!(regions[0].cover, Cover::Unknown(TRY_BLOCKS));
        let fh4 = [0x08u8];
        let regions = run(&image(3, &data), &[(0x1_4000_4000, &fh4[..])], "__CxxFrameHandler4");
        assert_eq!(regions[0].cover, Cover::Never);
        let fh4 = [0x18u8];
        let regions = run(&image(3, &data), &[(0x1_4000_4000, &fh4[..])], "__CxxFrameHandler4");
        assert_eq!(regions[0].cover, Cover::Unknown(TRY_BLOCKS));
    }

    /// MSVC gives a function whose only handler is a `__finally` the unwind flag
    /// alone. No exception resumes it there, but its `return` ends the unwind.
    #[test]
    fn an_unwind_handler_counts_as_a_catch_unless_it_is_a_cxx_one() {
        let catches = |info: &[u8], extra: &[(u64, &[u8])], handler| {
            let resume = super::super::Resumption::from_regions(run(info, extra, handler), vec![], None);
            assert_eq!(resume.points_at(0x1_4000_1010, &mut Vec::new()), Ok(()));
            resume.catches()
        };
        let mut scope = 1u32.to_le_bytes().to_vec();
        for v in [0x1010u32, 0x1020, 0x1050, 0] {
            scope.extend_from_slice(&v.to_le_bytes());
        }
        assert!(catches(&image(2, &scope), &[], "__C_specific_handler"));
        assert!(catches(&image(2, &scope), &[], "sub_140002000"));
        assert!(!catches(&image(2, &[0; 4]), &[], "__GSHandlerCheck"));
        let info: Vec<u8> = [0x1993_0522u32, 2, 0x5000, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert!(!catches(&image(2, &0x4000u32.to_le_bytes()), &[(0x1_4000_4000, &info[..])], "__CxxFrameHandler3"));
    }

    #[test]
    fn an_unnamed_handler_is_refused_and_a_cookie_check_resumes_nothing() {
        assert_eq!(run(&image(3, &[0; 4]), &[], "sub_140002000")[0].cover, Cover::Unknown(UNKNOWN_HANDLER));
        assert_eq!(run(&image(3, &[0; 4]), &[], "__GSHandlerCheck")[0].cover, Cover::Never);
    }

    #[test]
    fn a_chained_entry_takes_its_primary_handler() {
        // Chained info at 0x3000 points at a RUNTIME_FUNCTION whose info (0x3100) has no handler.
        let mut chained = vec![1 | (UNW_FLAG_CHAININFO << 3), 0, 0, 0];
        for v in [0x0f00u32, 0x1000, 0x3100] {
            chained.extend_from_slice(&v.to_le_bytes());
        }
        let primary = [1u8, 0, 0, 0];
        let regions = run(&chained, &[(0x1_4000_3100, &primary[..])], "__C_specific_handler");
        assert_eq!(regions[0].cover, Cover::Never);
    }

    #[test]
    fn arm64_packed_and_handlerless_xdata_resume_nothing() {
        // Packed: length 0x10 words; xdata at 0x3000 with X clear, length 0x20 words.
        let xdata = 0x20u32.to_le_bytes();
        let mem = Mem::from_spans(vec![(0x3000u64, &xdata[..])]);
        let mut pdata = Vec::new();
        for v in [0x1000u32, (0x10 << 2) | 1, 0x2000, 0x3000] {
            pdata.extend_from_slice(&v.to_le_bytes());
        }
        let mut regions = Vec::new();
        assert_eq!(arm(&pdata, 0, false, &mem, &Names::empty(), &mut regions), Outcome::Read);
        assert_eq!(
            regions,
            vec![
                Region { start: 0x1000, end: 0x1040, cover: Cover::Never },
                Region { start: 0x2000, end: 0x2080, cover: Cover::Never },
            ]
        );
    }
}
