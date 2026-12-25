//! Where a function's `DW_AT_frame_base` is, from the stack pointer at its entry.
//!
//! `DW_OP_fbreg n` is n bytes from the frame base. GCC states the call frame
//! address, which has one place for each architecture, and in DWARF 2, which
//! has no name for it, a register plus an offset for each stretch of code.
//! Clang and rustc state a register, the frame pointer or the stack pointer,
//! whose value the prologue sets, or the call frame address plus a constant.
//! The unwind table gives the call frame address as a register plus an offset at
//! each instruction, so it says how far below the entry's stack pointer that
//! register is. A base no row proves has no place, and the variables it locates
//! are left out.

use std::cell::{Cell, LazyCell};
use std::collections::BTreeMap;
use std::ops::Range;

use gimli::{Reader as _, UnwindOffset, UnwindSection};
use object::{Object, ObjectSection};

use super::{dwarf_section, Reader};

/// The most bytes read of one unwind record; a longer one gives no place.
const MAX_RECORD: usize = 1 << 14;

/// The largest unwind section that is read, in bytes. A compressed one states its size
/// itself, and that much is allocated for it.
const MAX_SECTION: u64 = 1 << 28;

/// How many times its own size a table may be read in all. A linker's output needs
/// about one: only subprograms that share an address read a record again, and only
/// units that share a line table read that again.
const MAX_READS: usize = 8;

/// How many bytes of a table may still be read.
pub(super) struct Budget(Cell<usize>);

impl Budget {
    /// For a table of `size` bytes.
    pub(super) fn new(size: usize) -> Budget {
        Budget(Cell::new(size.saturating_mul(MAX_READS)))
    }

    /// Whether `bytes` more may be read. After one refusal every read is refused, so
    /// a register that needs the table has its one place or none.
    fn allows(&self, bytes: usize) -> bool {
        self.0.set(self.0.get().saturating_sub(bytes));
        self.0.get() > 0
    }
}

/// A frame base as its function states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameBase {
    /// The call frame address plus a constant: `DW_OP_call_frame_cfa`, or with
    /// `DW_OP_consts -48, DW_OP_plus` after it, as clang writes where a call's
    /// arguments are pushed.
    CallFrame(i64),
    /// A register's value plus a constant: `DW_OP_reg6`, `DW_OP_breg6 16`.
    Register(gimli::Register, i64),
    /// A location list, one base for each stretch of code, as GCC writes in DWARF 2.
    List(gimli::LocationListsOffset),
}

impl FrameBase {
    /// The base `die` states. `None` without one, and for any other expression.
    pub(super) fn stated(
        dwarf: &gimli::Dwarf<Reader<'_>>,
        unit: &gimli::Unit<Reader<'_>>,
        die: &gimli::DebuggingInformationEntry<Reader<'_>>,
    ) -> Option<FrameBase> {
        let stated = die.attr_value(gimli::DW_AT_frame_base)?;
        if let Some(expression) = stated.exprloc_value() {
            return Self::read(expression, unit.encoding());
        }
        dwarf.attr_locations_offset(unit, stated).ok()?.map(FrameBase::List)
    }

    fn read(expression: gimli::Expression<Reader<'_>>, encoding: gimli::Encoding) -> Option<FrameBase> {
        let mut operations = expression.operations(encoding);
        let base = match operations.next().ok()?? {
            gimli::Operation::CallFrameCFA => match operations.next().ok()? {
                None => return Some(FrameBase::CallFrame(0)),
                Some(gimli::Operation::SignedConstant { value }) => {
                    (operations.next().ok()? == Some(gimli::Operation::Plus)).then_some(FrameBase::CallFrame(value))?
                }
                Some(_) => return None,
            },
            gimli::Operation::Register { register } => FrameBase::Register(register, 0),
            gimli::Operation::RegisterOffset { register, offset, base_type: gimli::UnitOffset(0) } => {
                FrameBase::Register(register, offset)
            }
            _ => return None,
        };
        operations.next().ok()?.is_none().then_some(base)
    }

    /// The offset of this base from the stack pointer at `entry`, the address the
    /// function starts at. `cfa` is that of the call frame address. `tables` and
    /// `bodies` ([`body_starts`] of the function's unit) are read only for a
    /// register, and `stretches` reads a list of so many entries at most. `None` when
    /// the unwind table does not prove a place.
    pub(super) fn offset<'a>(
        self,
        cfa: i64,
        entry: u64,
        tables: &LazyCell<Tables<'a>, impl FnOnce() -> Tables<'a>>,
        bodies: &LazyCell<Vec<u64>, impl FnOnce() -> Vec<u64>>,
        stretches: impl FnOnce(gimli::LocationListsOffset, usize) -> Option<Vec<Stretch>>,
    ) -> Option<i64> {
        match self {
            FrameBase::CallFrame(constant) => cfa.checked_add(constant),
            FrameBase::Register(register, constant) => {
                let (rows, at_entry) = tables.rows(entry)?;
                let in_body = if Some(register) == tables.stack {
                    stack_pointer_distance(&rows, register, bodies)?
                } else {
                    agreed(rows.iter().filter_map(|row| row.cfa).filter(|&(by, _)| by == register))?.1
                };
                at_entry.checked_sub(in_body)?.checked_add(constant)
            }
            FrameBase::List(list) => {
                let (rows, at_entry) = tables.rows(entry)?;
                listed_place(&rows, at_entry, &stretches(list, rows.len())?)
            }
        }
    }

    /// The offset of this base from the stack pointer at the entry, in the code of
    /// `row`. A register must be the one `row` finds the call frame address from.
    fn in_row(self, row: &Row, at_entry: i64) -> Option<i64> {
        let (below, constant) = match self {
            FrameBase::CallFrame(constant) => (0, constant),
            FrameBase::Register(register, constant) => (row.cfa.filter(|&(by, _)| by == register)?.1, constant),
            FrameBase::List(_) => return None,
        };
        at_entry.checked_sub(below)?.checked_add(constant)
    }
}

/// A stretch of code and the base a location list states for it.
pub(super) type Stretch = (Range<u64>, FrameBase);

/// The stretches of the location list at `list`, which `unit` states for the function
/// at `entry`. `None` when the list cannot be read whole, and when it has more than
/// `most` entries: GCC starts one where the call frame address changes, as a row does.
pub(super) fn stretches(
    dwarf: &gimli::Dwarf<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
    entry: u64,
    list: gimli::LocationListsOffset,
    most: usize,
) -> Option<Vec<Stretch>> {
    let mut entries = dwarf.raw_locations(unit, list).ok()?;
    let mut stretches = Vec::new();
    let mut from = None;
    while let Some(stated) = entries.next().ok()? {
        let gimli::RawLocListEntry::AddressOrOffsetPair { begin, end, data } = stated else { return None };
        // In strict DWARF 2 GCC writes addresses, not offsets from the unit's start,
        // where the unit has code in more than one section.
        let from = *from.get_or_insert(if begin == entry { 0 } else { unit.low_pc });
        if stretches.len() == most {
            return None;
        }
        stretches.push((from.checked_add(begin)?..from.checked_add(end)?, FrameBase::read(data, unit.encoding())?));
    }
    Some(stretches)
}

/// The one place the bases of a list have, from the stack pointer at the entry. A
/// variable keeps one `fbreg` and one address in all of them, so they must be the
/// same base. The first stretch starts at the entry, each has code and lies in
/// `rows`, and each row it meets proves the place.
fn listed_place(rows: &[Row], at_entry: i64, stretches: &[Stretch]) -> Option<i64> {
    let code = rows.first()?.start..rows.last()?.end;
    if stretches.first()?.0.start != code.start {
        return None;
    }
    agreed(stretches.iter().map(|(stretch, base)| {
        if stretch.is_empty() || stretch.start < code.start || stretch.end > code.end {
            return None;
        }
        let met = rows.iter().filter(|row| row.start < stretch.end && stretch.start < row.end);
        agreed(met.map(|row| base.in_row(row, at_entry))).flatten()
    }))?
}

/// The addresses at which the line table of `unit` says a prologue has ended. None
/// when `left`, the budget of all line tables, does not allow the read, and none of a
/// table that is damaged, since what cannot be read may state another end.
pub(super) fn body_starts(unit: &gimli::Unit<Reader<'_>>, left: &Budget) -> Vec<u64> {
    let mut starts = Vec::new();
    let program = unit.line_program.clone();
    let Some(program) = program.filter(|program| left.allows(program.header().raw_program_buf().len())) else {
        return starts;
    };
    let mut rows = program.rows();
    loop {
        match rows.next_row() {
            Ok(Some((_, row))) if row.prologue_end() && !row.end_sequence() => starts.push(row.address()),
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => return Vec::new(),
        }
    }
    starts.sort_unstable();
    starts
}

/// The code from `start` to `end`, where the call frame address is a register
/// plus a constant, or something else.
#[derive(PartialEq)]
struct Row {
    start: u64,
    end: u64,
    cfa: Option<(gimli::Register, i64)>,
}

/// How far below the call frame address the stack pointer is in the body.
///
/// One that never moves is where it was at the entry. Any other moves in the
/// prologue, in the epilogue and around a call's stack arguments, so its place is
/// the one it has where the prologue ends. That mark comes too early in a function
/// that sets its frame up on some paths only, so a frame that appears after it
/// proves nothing.
fn stack_pointer_distance(rows: &[Row], stack: gimli::Register, bodies: &[u64]) -> Option<i64> {
    if let Some(only) = agreed(rows.iter().map(|row| row.cfa)) {
        return only.filter(|&(by, _)| by == stack).map(|(_, at)| at);
    }
    let before = |end: u64| bodies.partition_point(|&at| at < end);
    let marked = rows.iter().filter(|row| before(row.start) < before(row.end));
    let cfa = agreed(marked.map(|row| row.cfa))??;
    (cfa.0 == stack && Some(cfa) != rows.first()?.cfa).then_some(cfa.1)
}

/// The one value every item has.
fn agreed<T: PartialEq>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.all(|item| item == first).then_some(first)
}

/// The DWARF number of the stack pointer.
fn stack_register(architecture: object::Architecture) -> Option<gimli::Register> {
    use object::Architecture::*;
    Some(gimli::Register(match architecture {
        X86_64 | X86_64_X32 => 7,
        I386 => 4,
        Aarch64 => 31,
        Arm => 13,
        PowerPc | PowerPc64 => 1,
        Riscv64 => 2,
        _ => return None,
    }))
}

/// The bytes of section `id`: empty when the image has none, and `None` when they
/// cannot be read or are more than [`MAX_SECTION`].
fn section_bytes(file: &object::File, id: gimli::SectionId) -> Option<Vec<u8>> {
    let Some(section) = dwarf_section(file, id) else { return Some(Vec::new()) };
    if section.compressed_data().ok()?.uncompressed_size > MAX_SECTION {
        return None;
    }
    section.uncompressed_data().ok().map(|data| data.into_owned())
}

/// The bytes of an image's unwind sections, as [`section_bytes`] gives them.
pub(super) struct Sections {
    eh: Option<Vec<u8>>,
    debug: Option<Vec<u8>>,
    bases: gimli::BaseAddresses,
    endian: gimli::RunTimeEndian,
    address_size: u8,
    architecture: object::Architecture,
}

impl Sections {
    pub(super) fn load(file: &object::File, endian: gimli::RunTimeEndian) -> Sections {
        let at = |name| file.section_by_name(name).map_or(0, |section| section.address());
        Sections {
            eh: section_bytes(file, gimli::SectionId::EhFrame),
            debug: section_bytes(file, gimli::SectionId::DebugFrame),
            bases: gimli::BaseAddresses::default().set_eh_frame(at(".eh_frame")).set_text(at(".text")),
            endian,
            address_size: if file.is_64() { 8 } else { 4 },
            architecture: file.architecture(),
        }
    }

    pub(super) fn tables(&self) -> Tables<'_> {
        let vendor = match self.architecture {
            object::Architecture::Aarch64 => gimli::Vendor::AArch64,
            _ => gimli::Vendor::Default,
        };
        let eh_bytes = self.eh.as_deref().unwrap_or_default();
        let debug_bytes = self.debug.as_deref().unwrap_or_default();
        let mut eh = gimli::EhFrame::new(eh_bytes, self.endian);
        eh.set_address_size(self.address_size);
        eh.set_vendor(vendor);
        let mut debug = gimli::DebugFrame::new(debug_bytes, self.endian);
        debug.set_address_size(self.address_size);
        debug.set_vendor(vendor);
        Tables {
            read: self.eh.is_some() && self.debug.is_some(),
            eh: Table::new(eh, Reader::new(eh_bytes, self.endian), &self.bases),
            debug: Table::new(debug, Reader::new(debug_bytes, self.endian), &self.bases),
            left: Budget::new(eh_bytes.len() + debug_bytes.len()),
            stack: stack_register(self.architecture),
        }
    }
}

/// An image's unwind tables, by the address each function starts at.
pub(super) struct Tables<'a> {
    /// Whether the bytes of both could be read.
    read: bool,
    eh: Table<'a, gimli::EhFrame<Reader<'a>>>,
    debug: Table<'a, gimli::DebugFrame<Reader<'a>>>,
    /// The budget of both, so that a record refused in one is not sought in the other.
    left: Budget,
    stack: Option<gimli::Register>,
}

impl Tables<'_> {
    /// The rows of the function that starts at `entry`, and how far below the call
    /// frame address the stack pointer is there. This is where the evidence of both
    /// tables is weighed: `None` unless both were read to their ends, one of them has
    /// a record for `entry`, and every record for it could be read and says the same.
    fn rows(&self, entry: u64) -> Option<(Vec<Row>, i64)> {
        if !(self.read && self.eh.whole && self.debug.whole) {
            return None;
        }
        let stated = [self.eh.rows(entry, &self.left), self.debug.rows(entry, &self.left)];
        let rows = agreed(stated.into_iter().flatten())??;
        let (_, at_entry) = rows.first()?.cfa.filter(|&(by, _)| Some(by) == self.stack)?;
        Some((rows, at_entry))
    }
}

struct Table<'a, S: UnwindSection<Reader<'a>>> {
    section: S,
    /// Whether the table was read to its end and within its limits. Otherwise what was
    /// not read may contradict what was.
    whole: bool,
    bases: &'a gimli::BaseAddresses,
    /// The entries that records share, by offset, each read once.
    shared: BTreeMap<usize, gimli::Result<gimli::CommonInformationEntry<Reader<'a>>>>,
    /// `None` at an address two records start at, as which is the function's is
    /// unknown, and for a record too long to read.
    records: BTreeMap<u64, Option<S::Offset>>,
}

impl<'a, S: UnwindSection<Reader<'a>> + gimli::Section<Reader<'a>>> Table<'a, S> {
    /// Reads `bytes`, those of `section`, from length to length: gimli's own iterator
    /// ends at the first shared entry it cannot read, such as that of AArch64 code
    /// signed with the B key. Here only the records of such an entry are left out.
    ///
    /// Records may share overlapping entries, so an entry's length is held to
    /// [`MAX_RECORD`] and to a budget before the entry is read.
    fn new(section: S, bytes: Reader<'a>, bases: &'a gimli::BaseAddresses) -> Self {
        let (mut shared, mut records) = (BTreeMap::new(), BTreeMap::new());
        let (mut whole, left) = (true, Budget::new(bytes.len()));
        let mut rest = bytes;
        // Fewer bytes than a length has are padding.
        while rest.len() >= 4 {
            let at = S::Offset::from(bytes.len() - rest.len());
            let skipped = rest.read_initial_length().and_then(|(length, _)| rest.skip(length).map(|()| length));
            let Ok(length) = skipped else {
                whole = false;
                break;
            };
            // The unwinder stops here.
            if length == 0 && S::id() == gimli::SectionId::EhFrame {
                break;
            }
            let parsed = section.fde_from_offset(bases, at, |section, bases, at| {
                let read = || {
                    let length = entry_length(bytes, UnwindOffset::into(at));
                    let allowed = length.is_some_and(|length| length <= MAX_RECORD && left.allows(length));
                    whole &= allowed;
                    if allowed { section.cie_from_offset(bases, at) } else { Err(gimli::Error::UnsupportedOffset) }
                };
                shared.entry(UnwindOffset::into(at)).or_insert_with(read).clone()
            });
            let Ok(record) = parsed else { continue };
            let short = record.entry_len() <= MAX_RECORD;
            records
                .entry(record.initial_address())
                .and_modify(|known| *known = None)
                .or_insert(short.then(|| S::Offset::from(record.offset())));
        }
        Table { section, whole, bases, shared, records }
    }

    /// The rows of the function that starts at `entry`. `None` without a record for
    /// it, and `Some(None)` where that record cannot be read or is one of two.
    fn rows(&self, entry: u64, left: &Budget) -> Option<Option<Vec<Row>>> {
        let offset = *self.records.get(&entry)?;
        Some(offset.and_then(|offset| self.read(offset, left)))
    }

    /// The rows of the record at `offset`. `None` when it cannot be read, and when
    /// `left` does not allow the read.
    fn read(&self, offset: S::Offset, left: &Budget) -> Option<Vec<Row>> {
        let shared = |_: &S, _: &_, at: S::Offset| self.shared[&UnwindOffset::into(at)].clone();
        let record = self.section.fde_from_offset(self.bases, offset, shared).ok()?;
        if !left.allows(record.entry_len() + record.cie().entry_len()) {
            return None;
        }
        let mut context = gimli::UnwindContext::new();
        let mut table = record.rows(&self.section, self.bases, &mut context).ok()?;
        let mut rows = Vec::new();
        while let Some(row) = table.next_row().ok()? {
            let cfa = match *row.cfa() {
                gimli::CfaRule::RegisterAndOffset { register, offset } => Some((register, offset)),
                gimli::CfaRule::Expression(_) => None,
            };
            rows.push(Row { start: row.start_address(), end: row.end_address(), cfa });
        }
        Some(rows)
    }
}

/// The length the entry at `at` of `table` states.
fn entry_length(mut table: Reader<'_>, at: usize) -> Option<usize> {
    table.skip(at).ok()?;
    table.read_initial_length().ok().map(|(length, _)| length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gimli::Register;

    const SP: Register = Register(7);
    const FP: Register = Register(6);

    /// Rows of 16 bytes from 0x1000, each with its call frame address.
    fn rows(cfas: &[Option<(Register, i64)>]) -> Vec<Row> {
        (0x1000..).step_by(16).zip(cfas).map(|(start, &cfa)| Row { start, end: start + 16, cfa }).collect()
    }

    #[test]
    fn a_register_and_the_call_frame_address_are_read_and_nothing_else() {
        let encoding = gimli::Encoding { address_size: 8, format: gimli::Format::Dwarf32, version: 5 };
        for (bytes, expected) in [
            (&[0x9c][..], Some(FrameBase::CallFrame(0))),
            (&[0x9c, 0x11, 0x50, 0x22][..], Some(FrameBase::CallFrame(-48))),
            (&[0x56][..], Some(FrameBase::Register(FP, 0))),
            (&[0x76, 0x10][..], Some(FrameBase::Register(FP, 16))),
            (&[0x9c, 0x06][..], None),
            (&[0x9c, 0x11, 0x50][..], None),
            (&[0x9c, 0x11, 0x50, 0x1c][..], None),
            (&[0x9c, 0x11, 0x50, 0x22, 0x06][..], None),
            (&[0x56, 0x93, 0x08][..], None),
            (&[0x76, 0x10, 0x06][..], None),
            (&[0x76][..], None),
            (&[][..], None),
        ] {
            let expression = gimli::Expression(Reader::new(bytes, gimli::RunTimeEndian::Little));
            assert_eq!(FrameBase::read(expression, encoding), expected, "{bytes:x?}");
        }
    }

    #[test]
    fn the_stack_pointer_is_read_where_the_prologue_ends() {
        // A prologue, a call's pushed argument, and the epilogue.
        let body = rows(&[8, 32, 40, 32, 8].map(|k| Some((SP, k))));
        assert_eq!(stack_pointer_distance(&body, SP, &[0x900, 0x1010, 0x2000]), Some(32));
        assert_eq!(stack_pointer_distance(&body, SP, &[]), None);
        assert_eq!(stack_pointer_distance(&body, SP, &[0x2000]), None);
        assert_eq!(stack_pointer_distance(&body, SP, &[0x1010, 0x1020]), None, "two marks disagree");
        assert_eq!(stack_pointer_distance(&body, SP, &[0x1004]), None, "the frame is set up after the mark");
        assert_eq!(stack_pointer_distance(&rows(&[Some((SP, 8)); 2]), SP, &[]), Some(8), "it never moves");
        let framed = rows(&[Some((SP, 8)), Some((FP, 16)), None]);
        assert_eq!(stack_pointer_distance(&framed, SP, &[0x1010]), None);
        assert_eq!(stack_pointer_distance(&framed, SP, &[0x1020]), None);
    }

    #[test]
    fn a_list_has_a_place_only_where_every_stretch_gives_it() {
        // Two pushes, `mov rbp, rsp` and the epilogue.
        let rows = rows(&[Some((SP, 8)), Some((SP, 16)), Some((FP, 16)), Some((SP, 8))]);
        let sp = |constant| FrameBase::Register(SP, constant);
        let good = [
            (0x1000..0x1010, sp(8)),
            (0x1010..0x1020, sp(16)),
            (0x1020..0x1030, FrameBase::Register(FP, 16)),
            (0x1030..0x1040, sp(8)),
        ];
        let with = |k: usize, stretch: Stretch| {
            let mut list = good.to_vec();
            list[k] = stretch;
            listed_place(&rows, 8, &list)
        };
        assert_eq!(listed_place(&rows, 8, &good), Some(8));
        assert_eq!(listed_place(&rows, 8, &[]), None);
        assert_eq!(with(3, (0x1030..0x1040, FrameBase::CallFrame(0))), Some(8));
        for (k, stretch, why) in [
            (0, 0x1000..0x1000, "no code at the entry"),
            (0, 0x1001..0x1010, "a start behind the entry"),
            (0, 0x1000..0x1011, "a stretch that meets a row with another offset"),
            (3, 0x1030..0x1041, "an end behind the record's"),
        ] {
            assert_eq!(with(k, (stretch, good[k].1)), None, "{why}");
        }
        assert_eq!(with(1, (0x1010..0x1020, sp(24))), None, "a later base elsewhere");
        assert_eq!(with(2, (0x1020..0x1030, sp(16))), None, "a register no row proves");
    }

    fn record(body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32).to_le_bytes()[..], body].concat()
    }

    /// An unwind table with no function. Each starts 8 bytes under the call frame
    /// address, as x86-64's do. A shared entry gimli cannot read is in front of them.
    fn no_functions(eh: bool) -> Vec<u8> {
        let id: [u8; 4] = if eh { [0; 4] } else { [0xff; 4] };
        // Version 1, factors 1 and -8, then `DW_CFA_def_cfa r7, 8`.
        let mut table = record(&[&id[..], &[1, 0, 1, 0x78, 16, 0x0c, 7, 8]].concat());
        table.extend(record(&[&id[..], b"\x01zRB\0\x01\x78\x10\x01\x1b"].concat()));
        table
    }

    /// Adds the record of the function at `entry`, whose shared entry is at `shared`:
    /// `.eh_frame` states the distance to it, `.debug_frame` its offset.
    fn add_function(table: &mut Vec<u8>, eh: bool, shared: usize, entry: u64, instructions: &[u8]) {
        let shared = if eh { table.len() + 4 - shared } else { shared };
        let range = [entry, 0x40].map(u64::to_le_bytes).concat();
        table.extend(record(&[&(shared as u32).to_le_bytes()[..], &range, instructions].concat()));
    }

    fn unwind_table(eh: bool, functions: &[(u64, &[u8])]) -> Vec<u8> {
        let mut table = no_functions(eh);
        for &(entry, instructions) in functions {
            add_function(&mut table, eh, 0, entry, instructions);
        }
        table
    }

    fn sections(eh: Vec<u8>, debug: Vec<u8>) -> Sections {
        Sections {
            eh: Some(eh),
            debug: Some(debug),
            bases: gimli::BaseAddresses::default().set_eh_frame(0),
            endian: gimli::RunTimeEndian::Little,
            address_size: 8,
            architecture: object::Architecture::X86_64,
        }
    }

    /// `push rbp; mov rbp, rsp`.
    const FRAMED: [u8; 6] = [0x41, 0x0e, 16, 0x43, 0x0d, 6];

    /// Where the frame pointer of the function at `entry` is.
    fn frame_pointer(sections: &Sections, entry: u64) -> Option<i64> {
        let tables = LazyCell::new(|| sections.tables());
        FrameBase::Register(FP, 0).offset(8, entry, &tables, &LazyCell::new(Vec::new), |_, _| None)
    }

    #[test]
    fn a_base_is_placed_from_its_functions_record_or_not_at_all() {
        let moved = [&FRAMED[..], &[0x41, 0x0e, 24]].concat();
        let long = vec![0; MAX_RECORD];
        let sections = sections(
            Vec::new(),
            unwind_table(
                false,
                &[
                    (0x1000, &FRAMED),
                    (0x2000, &[]),
                    (0x3000, &moved),
                    (0x4000, &FRAMED),
                    (0x4000, &FRAMED),
                    (0x5000, &long),
                ],
            ),
        );
        let tables = LazyCell::new(|| sections.tables());
        let bodies = LazyCell::new(Vec::new);
        for (base, entry, expected) in [
            (FrameBase::CallFrame(-48), 0x6000, Some(-40)),
            (FrameBase::Register(FP, 0), 0x1000, Some(-8)),
            (FrameBase::Register(FP, 16), 0x1000, Some(8)),
            (FrameBase::Register(SP, 8), 0x1000, None),
            (FrameBase::Register(SP, 8), 0x2000, Some(8)),
            (FrameBase::Register(FP, 0), 0x2000, None),
            (FrameBase::Register(FP, 0), 0x3000, None),
            (FrameBase::Register(FP, 0), 0x4000, None),
            (FrameBase::Register(SP, 8), 0x5000, None),
            (FrameBase::Register(SP, 8), 0x6000, None),
        ] {
            assert_eq!(base.offset(8, entry, &tables, &bodies, |_, _| None), expected, "{base:?} at {entry:#x}");
        }
        // Subprograms that share an address stop reading its record.
        let place = || FrameBase::Register(FP, 0).offset(8, 0x1000, &tables, &bodies, |_, _| None);
        let again = std::iter::repeat_with(place);
        let places: Vec<_> = again.take(1 << 12).collect();
        let read = places.iter().take_while(|&&place| place == Some(-8)).count();
        assert!(read > 0 && read < places.len());
        assert!(places[read..].iter().all(Option::is_none));
    }

    /// Behind the terminator are a second record of one function and one of another.
    #[test]
    fn eh_frame_ends_at_its_terminator() {
        let mut eh = unwind_table(true, &[(0x1000, &FRAMED)]);
        eh.extend([0; 4]);
        add_function(&mut eh, true, 0, 0x1000, &[]);
        add_function(&mut eh, true, 0, 0x2000, &FRAMED);
        let sections = sections(eh, Vec::new());
        assert_eq!(frame_pointer(&sections, 0x1000), Some(-8));
        assert_eq!(frame_pointer(&sections, 0x2000), None);
    }

    #[test]
    fn records_of_both_tables_place_a_register_only_where_they_agree() {
        let eh = unwind_table(true, &[(0x1000, &FRAMED), (0x2000, &FRAMED), (0x3000, &FRAMED), (0x3000, &FRAMED)]);
        // `push rbp; push rbx; mov rbp, rsp`.
        let other = [0x42, 0x0e, 24, 0x43, 0x0d, 6];
        let debug = unwind_table(false, &[(0x1000, &FRAMED), (0x2000, &other), (0x3000, &FRAMED), (0x4000, &FRAMED)]);
        let sections = sections(eh, debug);
        for (entry, expected) in [(0x1000, Some(-8)), (0x2000, None), (0x3000, None), (0x4000, Some(-8))] {
            assert_eq!(frame_pointer(&sections, entry), expected, "{entry:#x}");
        }
    }

    /// What was not read may hold another record of the same function.
    #[test]
    fn a_table_read_in_part_places_nothing() {
        let eh = unwind_table(true, &[(0x1000, &FRAMED)]);
        let mut cut = unwind_table(false, &[(0x2000, &FRAMED), (0x3000, &FRAMED)]);
        assert_eq!(frame_pointer(&sections(eh.clone(), cut.clone()), 0x1000), Some(-8));
        cut.pop();
        let unreadable = Sections { debug: None, ..sections(eh.clone(), Vec::new()) };
        assert_eq!(frame_pointer(&unreadable, 0x1000), None);
        let sections = sections(eh, cut);
        assert_eq!(frame_pointer(&sections, 0x1000), None);
        assert_eq!(frame_pointer(&sections, 0x2000), None);
    }

    /// `count` records whose shared entries of `length` bytes overlap, behind a function
    /// that has its own.
    fn overlapping(count: usize, length: usize) -> Sections {
        let mut table = unwind_table(false, &[(0x1000, &FRAMED)]);
        let first = table.len() + 4;
        table.extend(record(&(length as u32).to_le_bytes().repeat(length / 4 + count)));
        for k in 0..count {
            add_function(&mut table, false, first + 4 * k, 0x2000, &[]);
        }
        sections(Vec::new(), table)
    }

    /// An entry's length is checked before the entry is read, or a few records could
    /// each read almost all of a large table.
    #[test]
    fn shared_entries_are_read_within_their_limits() {
        assert_eq!(frame_pointer(&overlapping(1, 0x3000), 0x1000), Some(-8));
        assert_eq!(frame_pointer(&overlapping(1, MAX_RECORD + 4), 0x1000), None, "one is too long");
        assert_eq!(frame_pointer(&overlapping(32, 0x3000), 0x1000), None, "all are more than the budget");
    }

    /// Runs `check` on the unit of a clang image whose line table is `cut` bytes short.
    fn with_unit(cut: u32, check: impl FnOnce(&gimli::Unit<Reader<'_>>)) {
        let image = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dwarfframebase_clang_O2_x86_64.so");
        let image = std::fs::read(image).unwrap();
        let file = object::File::parse(&*image).unwrap();
        let load = |id| {
            let mut data = section_bytes(&file, id).unwrap_or_default();
            if id == gimli::SectionId::DebugLine {
                let length = u32::from_le_bytes(data[..4].try_into().unwrap()) - cut;
                data[..4].copy_from_slice(&length.to_le_bytes());
            }
            Ok::<_, gimli::Error>(data)
        };
        let sections = gimli::DwarfSections::load(load).unwrap();
        let dwarf = sections.borrow(|bytes| Reader::new(bytes, gimli::RunTimeEndian::Little));
        check(&dwarf.unit(dwarf.units().next().unwrap().unwrap()).unwrap());
    }

    /// Units can share a line table, and each reads it again.
    #[test]
    fn a_line_table_is_read_eight_times_at_most() {
        with_unit(0, |unit| {
            let program = unit.line_program.as_ref().unwrap().header().raw_program_buf().len();
            let left = Budget::new(program + 1);
            for _ in 0..8 {
                assert!(!body_starts(unit, &left).is_empty());
            }
            assert!(body_starts(unit, &left).is_empty());
        });
    }

    /// Only the last instruction is cut, so every mark is read before the error.
    #[test]
    fn a_line_table_read_in_part_places_no_stack_pointer() {
        let marks = |cut| {
            let mut marks = Vec::new();
            with_unit(cut, |unit| marks = body_starts(unit, &Budget::new(1 << 20)));
            marks
        };
        let mark = marks(0)[0];
        let row = |start, k| Row { start, end: start + 16, cfa: Some((SP, k)) };
        let body = [row(mark - 16, 8), row(mark, 32)];
        assert_eq!(stack_pointer_distance(&body, SP, &marks(0)), Some(32));
        assert_eq!(stack_pointer_distance(&body, SP, &marks(1)), None);
    }

    #[test]
    fn values_that_differ_agree_on_nothing() {
        assert_eq!(agreed([16, 16].into_iter()), Some(16));
        assert_eq!(agreed([16, 24].into_iter()), None);
        assert_eq!(agreed(std::iter::empty::<i64>()), None);
    }
}
