//! Match call arguments to their callees' final declarations in a completed C
//! batch: a scalar address passed to a character pointer, and a pointer passed
//! to an integer parameter or an integer to a pointer one.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

pub type Entry = (String, u64);
pub type Storage = (Entry, i32);

pub fn entry(addr: &Address) -> Option<Entry> {
    Some((addr.get_space()?.get_name().to_string(), addr.get_offset()))
}

/// What a declared parameter, or a value a call passes, is to C.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A character pointer: `char *`, `unsigned char *`, `undefined1 *`.
    BytePointer,
    /// A parameter pointing at a non-byte integer.
    IntegerPointer,
    /// Any other pointer, or an array, which a call passes as its address.
    Pointer,
    /// An integer, or an unknown value of 1, 2, 4 or 8 bytes.
    Integer,
}

/// For final declarations distinguish integer pointers from compatible union pointers.
pub(crate) fn parameter_kind(ty: &Rc<Datatype>) -> Option<Kind> {
    let k = kind(ty)?;
    if k == Kind::Pointer && ty.get_ptr_to().is_some_and(|to| kind(&to) == Some(Kind::Integer)) {
        return Some(Kind::IntegerPointer);
    }
    Some(k)
}

/// The [`Kind`] of `ty`, or `None` for one no rule here decides.
pub fn kind(ty: &Rc<Datatype>) -> Option<Kind> {
    if byte_pointer(ty) {
        return Some(Kind::BytePointer);
    }
    match ty.get_metatype() {
        type_metatype::TYPE_PTR | type_metatype::TYPE_ARRAY => Some(Kind::Pointer),
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => Some(Kind::Integer),
        type_metatype::TYPE_UNKNOWN if matches!(ty.get_size(), 1 | 2 | 4 | 8) => Some(Kind::Integer),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub storage: Storage,
    pub spelling: String,
    pub kind: Kind,
}

/// One-based line and UTF-8 byte column. The printer records positions in its
/// own output; [`PrintC::take_pointer_arguments`](crate::printc::PrintC::take_pointer_arguments)
/// rebases them onto the trimmed text, so a taken record always addresses `code`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

/// How a recorded argument prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    /// `&name`, the address of a whole scalar local or parameter that is not a
    /// byte: it meets a character pointer of another spelling, or an integer.
    AddressOf,
    /// `&name` of a whole byte local: it meets an integer only, since C accepts
    /// it for any character pointer.
    ByteAddressOf,
    /// The address of a union field, not the address of its selected member.
    UnionAddress,
    /// `&name` recorded while the printer suppresses casts (`nocastprinting`):
    /// it meets a character pointer of another spelling only, the one cast made
    /// before integers were matched.
    AddressNoCasts,
    /// A whole variable's name, or a string literal, passed as it is, of this
    /// kind. `Call.actual` stays empty: only an address uses the caller's spelling.
    Value(Kind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub callee: Entry,
    pub index: usize,
    pub storage: Storage,
    pub actual: String,
    pub position: Position,
    pub expression: String,
    pub site: Site,
}

/// One variable token the render printed: its spelling and where it begins.
/// `storage` and `declaration` are what the render resolved when it printed the
/// token as a named global: the program-data address, and the declaration
/// (`short mode`) of the type that access was emitted at. `None` is missing
/// evidence, never proof that the token is not a global: a path that prints a
/// global without resolving it (a `PTRSUB` offset, a byte-array read) records
/// none. The record does not say what a batch does with a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub position: Position,
    pub storage: Option<u64>,
    pub declaration: Option<String>,
}

/// A call through a field of a synthesized record
/// ([`FieldCall`](crate::kuna_calltargettype::FieldCall)), printed
/// `(*(void (*)(long))a0->field_0x18)(..)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSite {
    pub record: String,
    pub field: String,
    /// The field declared with the type the call is cast to,
    /// `void (*field_0x18)(long)`, or `None` when the render printed no cast or
    /// a definition cannot declare a field so: missing evidence, never agreement.
    pub declaration: Option<String>,
    /// Where the cast begins.
    pub position: Position,
    /// The batch dropped the cast, so its definitions must declare the field.
    pub bare: bool,
}

impl FieldSite {
    /// The cast the call prints, `(void (*)(long))`.
    pub fn cast(&self) -> Option<String> {
        Some(format!("({})", self.declaration.as_ref()?.replacen(&self.field, "", 1)))
    }
}

/// Facts from the same successful render as the function's code. A prototype
/// slot without a parameter stays `None`; no inferred declaration crosses a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub entry: Entry,
    pub parameters: Vec<Option<Parameter>>,
    pub calls: Vec<Call>,
    pub names: Vec<Name>,
    pub fields: Vec<FieldSite>,
}

impl Record {
    pub(crate) fn new(fd: &Funcdata) -> Option<Self> {
        let proto = fd.get_func_proto();
        let slots = if proto.has_store() { proto.num_params().max(0) as usize } else { 0 };
        Some(Self {
            entry: entry(fd.get_address())?,
            parameters: vec![None; slots],
            calls: Vec::new(),
            names: Vec::new(),
            fields: fd
                .kuna_field_calls()
                .iter()
                .map(|call| FieldSite {
                    record: call.record.clone(),
                    field: call.field.clone(),
                    declaration: None,
                    position: Position::default(),
                    bare: false,
                })
                .collect(),
        })
    }

    pub(crate) fn trim_lines(&mut self, untrimmed: &str) {
        let skip = untrimmed.len() - untrimmed.trim_start_matches('\n').len();
        for call in &mut self.calls {
            call.position.line = call.position.line.saturating_sub(skip);
        }
        for name in &mut self.names {
            name.position.line = name.position.line.saturating_sub(skip);
        }
        for site in &mut self.fields {
            site.position.line = site.position.line.saturating_sub(skip);
        }
    }

    /// Structure renaming preserves lines, but can move later columns. The
    /// identifier edits of one text never overlap.
    pub fn renamed(&mut self, original: &str, edits: &[(usize, usize, String)]) {
        if (self.calls.is_empty() && self.names.is_empty() && self.fields.is_empty()) || edits.is_empty() {
            return;
        }
        let mut spans: Vec<_> = edits
            .iter()
            .map(|(start, end, to)| (*start, *end, to.len() as isize - (end - start) as isize))
            .collect();
        spans.sort_unstable_by_key(|&(start, ..)| start);
        let mut shift = vec![0isize];
        for &(.., delta) in &spans {
            shift.push(shift.last().unwrap() + delta);
        }
        let starts: Vec<_> = std::iter::once(0)
            .chain(original.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let moved = |position: &mut Position| {
            let Some(&line_start) = position.line.checked_sub(1).and_then(|l| starts.get(l)) else {
                return;
            };
            let at = line_start + position.column;
            let first = spans.partition_point(|&(start, ..)| start < line_start);
            let last = spans.partition_point(|&(_, end, _)| end <= at).max(first);
            position.column = position.column.saturating_add_signed(shift[last] - shift[first]);
        };
        for call in &mut self.calls {
            moved(&mut call.position);
        }
        for name in &mut self.names {
            moved(&mut name.position);
        }
        for site in &mut self.fields {
            moved(&mut site.position);
        }
    }
}

/// Only equal, unambiguous declarations in the final result set may decide.
pub type Definitions = BTreeMap<Entry, Option<Vec<Option<Parameter>>>>;

pub fn definitions<'a>(records: impl IntoIterator<Item = &'a Record>) -> Definitions {
    let mut out = Definitions::new();
    for r in records {
        out.entry(r.entry.clone())
            .and_modify(|old| {
                if old.as_ref() != Some(&r.parameters) {
                    *old = None;
                }
            })
            .or_insert_with(|| Some(r.parameters.clone()));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    pub position: Position,
    pub expression: String,
    pub spelling: String,
    /// The expression must be the whole argument, between `(` or `,` and `,` or
    /// `)`, as a value passed by its name is.
    pub whole: bool,
}

pub fn insertions(record: &Record, definitions: &Definitions) -> Vec<Insertion> {
    let mut out: Vec<_> = record
        .calls
        .iter()
        .filter_map(|call| {
            let target = definitions
                .get(&call.callee)?
                .as_ref()?
                .get(call.index)?
                .as_ref()?;
            (target.storage == call.storage && casts(call, target)).then(|| Insertion {
                position: call.position,
                expression: call.expression.clone(),
                spelling: target.spelling.clone(),
                whole: matches!(call.site, Site::Value(_) | Site::UnionAddress) || target.kind == Kind::Integer,
            })
        })
        .collect();
    out.sort_by_key(|edit| edit.position);
    out
}

/// Does `call` need a cast to `target`'s spelling? Matching the slot's storage
/// only says which parameter receives the argument; the sites that reach here
/// were captured only where the cast passes the same bits. An address meets a
/// character pointer of another spelling, or any integer; a pointer or array
/// value meets an integer, and an integer value of the slot's width a pointer.
/// A union field address also needs a cast for an integer pointer.
/// The cast states the bits the call passes, so the C compiles where C would
/// otherwise refuse the conversion.
fn casts(call: &Call, target: &Parameter) -> bool {
    match call.site {
        Site::AddressOf => match target.kind {
            Kind::BytePointer => target.spelling != call.actual,
            Kind::Integer => true,
            Kind::Pointer | Kind::IntegerPointer => false,
        },
        Site::UnionAddress => matches!(target.kind, Kind::BytePointer | Kind::IntegerPointer | Kind::Integer),
        Site::ByteAddressOf => target.kind == Kind::Integer,
        Site::AddressNoCasts => target.kind == Kind::BytePointer && target.spelling != call.actual,
        Site::Value(Kind::Integer) => target.kind != Kind::Integer,
        Site::Value(_) => target.kind == Kind::Integer,
    }
}

/// The cast text and the sites [`apply`] left uncast.
#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub code: String,
    pub skipped: Vec<(Insertion, &'static str)>,
    /// Each cast written, in order: its byte offset in the original text and
    /// the text inserted there, so a token map of that text can follow.
    pub inserted: Vec<(usize, String)>,
}

/// Validate every emitter-recorded site before editing; no text search or
/// inference from a function's name participates in the conversion. A site
/// that does not validate stays uncast: the rest of the document is unaffected.
/// `edits` must be sorted by position, as [`insertions`] returns them.
pub fn apply(code: &str, edits: &[Insertion]) -> Applied {
    let starts: Vec<_> = std::iter::once(0)
        .chain(code.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut sites: Vec<(usize, &Insertion)> = Vec::with_capacity(edits.len());
    let mut skipped = Vec::new();
    for edit in edits {
        match site(code, &starts, edit) {
            Err(reason) => skipped.push((edit.clone(), reason)),
            Ok(at) if sites
                .last()
                .is_some_and(|&(previous, prior)| previous + prior.expression.len() > at) =>
            {
                skipped.push((edit.clone(), "pointer argument emission positions overlap"));
            }
            Ok(at) => sites.push((at, edit)),
        }
    }
    let mut out = String::with_capacity(
        code.len() + sites.iter().map(|(_, e)| e.spelling.len() + 2).sum::<usize>(),
    );
    let mut previous = 0;
    let mut inserted = Vec::with_capacity(sites.len());
    for &(at, edit) in &sites {
        out.push_str(&code[previous..at]);
        let cast = format!("({})", edit.spelling);
        out.push_str(&cast);
        inserted.push((at, cast));
        previous = at;
    }
    out.push_str(&code[previous..]);
    Applied { code: out, skipped, inserted }
}

fn site(code: &str, starts: &[usize], edit: &Insertion) -> Result<usize, &'static str> {
    if edit.spelling.contains(['\n', '\r']) {
        return Err("pointer argument type contains a line break");
    }
    edit.position
        .line
        .checked_sub(1)
        .and_then(|line| {
            let start = *starts.get(line)?;
            let end = starts.get(line + 1).map_or(code.len(), |end| end - 1);
            let at = start.checked_add(edit.position.column)?;
            (at.checked_add(edit.expression.len())? <= end).then_some(at)
        })
        .filter(|&at| {
            code.get(at..).is_some_and(|s| {
                !edit.expression.is_empty()
                    && s.starts_with(&edit.expression)
                    && s[edit.expression.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '$')
            })
        })
        .filter(|&at| {
            !edit.whole
                || (code[..at].ends_with(['(', ','])
                    && code[at + edit.expression.len()..].starts_with([',', ')']))
        })
        .ok_or("pointer argument emission position does not match its expression")
}

#[derive(Default)]
pub(crate) struct Declarations(BTreeMap<String, String>);

impl Declarations {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn record(&mut self, name: &str, front: &str, back: &str, array: bool) {
        if back.is_empty() && !array {
            self.0.insert(name.to_string(), front.to_string());
        } else {
            self.0.remove(name);
        }
    }

    pub(crate) fn address(&self, name: &str) -> Option<String> {
        self.0.get(name).map(|base| pointer_to(base))
    }
}

fn pointer_to(base: &str) -> String {
    format!("{base}{}*", if base.ends_with('*') { "" } else { " " })
}

pub(crate) trait PrintedPointers {
    fn spell(&self, ty: &Rc<Datatype>) -> String;
    fn address(&self, high: HighVariableId) -> Option<(String, String)>;
    /// The name the variable `vn` belongs to prints as, and its declared type.
    fn value(&self, vn: VarnodeId) -> Option<(String, Rc<Datatype>)>;
}

/// Where the printer finds a candidate's argument as it emits it.
pub(crate) enum Emitted {
    /// The `&` this op prints.
    AddressOf(OpId),
    /// Field token ending a union address and the start of its `&`.
    UnionField(OpId, usize),
    /// The name or string literal this varnode prints as.
    Value(VarnodeId),
    /// The name or string literal this op prints, an array's name decaying to
    /// its address, or a constant address printed as a literal.
    Name(OpId),
}

pub(crate) struct Candidate {
    pub emitted: Emitted,
    pub call: Call,
}

/// The callee, the argument's index and its finalized storage for `slot` of a
/// direct `call` whose arity no format string decided and which carries no
/// per-call prototype override, or `None` for any other call. A variadic callee's fixed parameters match by index and storage; the
/// arguments its `...` takes have no parameter to meet.
fn slot_of(fd: &Funcdata, call: OpId, slot: i32) -> Option<(Entry, usize, Storage, VarnodeId)> {
    let op = fd.obank().get(call)?;
    if op.code() != OpCode::CPUI_CALL || slot < 1 {
        return None;
    }
    let fc = fd.get_call_specs(fd.get_call_specs_index(call)?);
    if fc.format_arity().is_some()
        || fd
            .get_override()
            .find_proto_override(op.get_addr())
            .is_some()
    {
        return None;
    }
    let index = (slot - 1) as usize;
    let (storage, size) = fc.final_input_storage().get(index)?;
    Some((entry(fc.get_entry_address())?, index, (entry(storage)?, *size), op.get_in(slot)?))
}

pub(crate) fn argument(
    p: &dyn PrintedPointers,
    fd: &Funcdata,
    arch: &crate::architecture::Architecture,
    call: OpId,
    slot: i32,
    nocasts: bool,
) -> Option<Candidate> {
    let (callee, index, storage, vn) = slot_of(fd, call, slot)?;
    let (address_op, name, actual) = pointer_type(p, fd, vn, 0)?;
    let byte = byte_spellings(p, arch).any(|b| pointer_to(&b) == actual);
    let site = match (byte, nocasts) {
        (true, true) => return None,
        (true, false) => Site::ByteAddressOf,
        (false, true) => Site::AddressNoCasts,
        // The final parameter can name an integer view rather than its backing union.
        (false, false) if arch.tasking_c && actual.starts_with("stack_views_") => Site::UnionAddress,
        (false, false) => Site::AddressOf,
    };
    Some(Candidate {
        emitted: Emitted::AddressOf(address_op),
        call: Call {
            callee,
            index,
            storage,
            actual: if byte { String::new() } else { actual },
            position: Position::default(),
            expression: format!("&{name}"),
            site,
        },
    })
}

/// A whole array local whose address `call` passes in `slot`: C prints it as
/// the array's name, which decays to that address.
pub(crate) fn array_argument(
    p: &dyn PrintedPointers,
    fd: &Funcdata,
    call: OpId,
    slot: i32,
) -> Option<Candidate> {
    let (callee, index, storage, vn) = slot_of(fd, call, slot)?;
    let (address_op, name, _) = array_address(p, fd, vn, 0)?;
    Some(Candidate {
        emitted: Emitted::Name(address_op),
        call: Call {
            callee,
            index,
            storage,
            actual: String::new(),
            position: Position::default(),
            expression: name,
            site: Site::Value(Kind::Pointer),
        },
    })
}

/// A constant address `call` passes in `slot` through a `PTRSUB`, kept only if
/// the printer emits it as a string literal, whose text becomes the
/// expression.
pub(crate) fn literal_argument(
    fd: &Funcdata,
    call: OpId,
    slot: i32,
) -> Option<Candidate> {
    let (callee, index, storage, vn) = slot_of(fd, call, slot)?;
    let address_op = constant_address(fd, vn, 0)?;
    let ty = fd.vbank().get(vn)?.get_type().clone();
    if !matches!(kind(&ty), Some(Kind::Pointer | Kind::BytePointer)) {
        return None;
    }
    Some(Candidate {
        emitted: Emitted::Name(address_op),
        call: Call {
            callee,
            index,
            storage,
            actual: String::new(),
            position: Position::default(),
            expression: String::new(),
            site: Site::Value(Kind::Pointer),
        },
    })
}

fn constant_address(fd: &Funcdata, vn: VarnodeId, depth: usize) -> Option<OpId> {
    if depth == 16 {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if !v.is_implied() || v.has_implied_field() {
        return None;
    }
    let id = v.get_def()?;
    let op = fd.obank().get(id)?;
    match op.code() {
        OpCode::CPUI_COPY => constant_address(fd, op.get_in(0)?, depth + 1),
        OpCode::CPUI_PTRSUB => fd.vbank().get(op.get_in(1)?)?.is_constant().then_some(id),
        _ => None,
    }
}

/// A whole parameter or local `call` passes in `slot` as it is, printed by its
/// name, or a constant pointer it passes printed as a string literal: the
/// printer must emit no `&` or `*` before it. A constant's text is taken as it is emitted,
/// and only a string literal is kept.
pub(crate) fn value_argument(
    p: &dyn PrintedPointers,
    fd: &Funcdata,
    call: OpId,
    slot: i32,
) -> Option<Candidate> {
    let (callee, index, storage, vn) = slot_of(fd, call, slot)?;
    let v = fd.vbank().get(vn)?;
    if v.is_constant() && !v.is_annotation() {
        let ty = v.get_type().clone();
        if !matches!(kind(&ty), Some(Kind::Pointer | Kind::BytePointer)) {
            return None;
        }
        return Some(Candidate {
            emitted: Emitted::Value(vn),
            call: Call {
                callee,
                index,
                storage,
                actual: String::new(),
                position: Position::default(),
                expression: String::new(),
                site: Site::Value(Kind::Pointer),
            },
        });
    }
    if v.is_implied() || v.is_annotation() {
        return None;
    }
    // A global's printed name has the type the export's header settles after
    // the batch, not the one its symbol holds in this function.
    if crate::printc::high_is_global(fd, v.get_high()?) {
        return None;
    }
    let (name, ty) = p.value(vn)?;
    let kind = kind(&ty)?;
    // An integer narrower than its slot is widened by the call, with an
    // extension the printed name does not state; a cast to a pointer would
    // extend by the variable's own signedness instead.
    if kind == Kind::Integer && i64::from(v.get_size()) != i64::from(storage.1) {
        return None;
    }
    Some(Candidate {
        emitted: Emitted::Value(vn),
        call: Call {
            callee,
            index,
            storage,
            actual: String::new(),
            position: Position::default(),
            expression: name,
            site: Site::Value(kind),
        },
    })
}

fn array_address(
    p: &dyn PrintedPointers,
    fd: &Funcdata,
    vn: VarnodeId,
    depth: usize,
) -> Option<(OpId, String, Rc<Datatype>)> {
    if depth == 16 {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if !v.is_implied() || v.has_implied_field() {
        return None;
    }
    let id = v.get_def()?;
    let op = fd.obank().get(id)?;
    match op.code() {
        OpCode::CPUI_COPY => array_address(p, fd, op.get_in(0)?, depth + 1),
        OpCode::CPUI_PTRSUB => {
            let base = fd.vbank().get(op.get_in(0)?)?.get_type().get_ptr_to()?;
            if base.get_metatype() != type_metatype::TYPE_SPACEBASE {
                return None;
            }
            let (name, ty) = p.value(op.get_in(1)?)?;
            (ty.get_metatype() == type_metatype::TYPE_ARRAY).then_some((id, name, ty))
        }
        _ => None,
    }
}

fn pointer_type(
    p: &dyn PrintedPointers,
    fd: &Funcdata,
    vn: VarnodeId,
    depth: usize,
) -> Option<(OpId, String, String)> {
    if depth == 16 {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if !v.is_implied() || v.has_implied_field() {
        return None;
    }
    let id = v.get_def()?;
    let op = fd.obank().get(id)?;
    match op.code() {
        OpCode::CPUI_COPY => pointer_type(p, fd, op.get_in(0)?, depth + 1),
        OpCode::CPUI_PTRSUB => {
            let base = fd.vbank().get(op.get_in(0)?)?.get_type().get_ptr_to()?;
            if base.get_metatype() != type_metatype::TYPE_SPACEBASE {
                return None;
            }
            let (name, ty) = p.address(fd.vbank().get(op.get_in(1)?)?.get_high()?)?;
            Some((id, name, ty))
        }
        _ => None,
    }
}

fn byte_spellings<'a>(
    p: &'a dyn PrintedPointers,
    arch: &'a crate::architecture::Architecture,
) -> impl Iterator<Item = String> + 'a {
    let types = arch.types();
    let factory = [
        types.get_base(1, type_metatype::TYPE_INT),
        types.get_base_no_char(1, type_metatype::TYPE_INT),
        types.get_base(1, type_metatype::TYPE_UINT),
        types.get_base(1, type_metatype::TYPE_UNKNOWN),
        types.get_type_char(1),
    ];
    ["char", "signed char", "unsigned char", "undefined1"]
        .into_iter()
        .map(String::from)
        .chain(factory.into_iter().flatten().map(move |ty| p.spell(&ty)))
}

pub(crate) fn byte_pointer(ty: &Rc<Datatype>) -> bool {
    ty.get_metatype() == type_metatype::TYPE_PTR
        && ty.get_ptr_to().is_some_and(|p| {
            p.get_size() == 1
                && matches!(
                    p.get_metatype(),
                    type_metatype::TYPE_INT
                        | type_metatype::TYPE_UINT
                        | type_metatype::TYPE_UNKNOWN
                )
        })
}

#[cfg(test)]
mod tests;
