//! A pointer used only as an array of one element type is declared as that
//! pointer (kuna `elemptr`, P5).
//!
//! A textbook base64 decoder indexes three byte arrays -- its input, a table it
//! allocated and kept in a global, and a constant table in `.data` -- and on a
//! stripped image every one of them reaches the reader as an integer or as
//! `void *`:
//!
//! ```text
//!   void * sub_123f(long a0,unsigned long a1,unsigned long *a2)
//!   v2 = (*(char *)(a0 + v7) != '=') ? (int)*(char *)((unsigned long)*(unsigned char *)(a0 + v7) + dat_4020) : 0;
//!   *(char *)((long)v6 + (long)v8) = (char)(v5 >> 0x10);
//!   *(char *)((unsigned long)*(unsigned char *)((long)v1 + 0x4020) + (long)dat_4070) = (char)v1;
//! ```
//!
//! `TypeOpIntAdd` votes an integer for both operands of `a0 + v7`, and nothing
//! carries the `char *` the byte load implies back over the add, so the base is
//! declared `long` (a parameter, a global read before it is written), `void *`
//! (what `malloc` returns), or nothing at all (a constant address).
//!
//! [`element_pointer`] supplies that candidate as one more vote in the
//! `getLocalType` fold, the way [`crate::kuna_ptrfromuse`] supplies "this is a
//! pointer at all".  A bounded breadth-first walk follows the candidate through
//! copy-like identity and literal offsets and asks of every use whether it is an
//! ELEMENT ACCESS: a load or store of width `W` through the base plus an index
//! scaled by one element in addresses (`W` on byte-addressed targets).
//! It commits to `T *`, `T` the integer of width `W`, when
//!
//! * every access through the base, at any literal offset, is `W` wide and
//!   lands on a whole element, and
//! * at least one index is a value the program computes.  Constant offsets
//!   alone are a record's fields and stay with `ptrfromuse` and `structsynth`
//!   (a qsort comparator's `void const *` parameters are why `ptrfromuse`'s
//!   `void` is worth its default).
//!
//! An index is recognised by how it was made -- scaled, extended from a
//! narrower integer, masked, shifted, or offset from a value the program also
//! uses as a number -- never by its declared type, which for the other operand
//! of the same add is the same integer vote this rule exists to overrule.  An
//! add whose other operand could as well be the base says nothing; an operand
//! dereferenced through its copies is the base, and the right-hand side of a
//! difference of two pointers is not a number.
//!
//! `T` is signed or unsigned when every extension and ordering of a loaded
//! element agrees, and plain (`char`, `int`) otherwise; a byte compared against
//! a character literal is plain `char`.  An element the function only loads
//! and returns as a float ([`returned_as_a_float`]) is that float, through a
//! parameter or a call's return: `float at(float *p, unsigned i) { return
//! p[i]; }` prints `float at(float *a0,unsigned int a1)`.
//!
//! Four kinds of value are candidates: a function input the prototype model
//! could place a parameter in; the value a call returns when its callee left
//! the pointee open (`void *`, an allocator), alone in its variable; a global
//! the image holds no symbol for (`dat_4020`); and a constant address inside a
//! section of program data that is the base of an indexed access, which
//! `globalref` then prints as the array it names (`dat_4020[v1]`).
//!
//! The walk refuses on anything a pointer to `T` does not survive: an access of
//! another width (a record, not an array), an index scaled by something that is
//! not the element, a record stride (`p + i * 16 + 8`), a non-zero field
//! (`PTRSUB`), integer arithmetic on the pointer itself, a float (an element a
//! float op reads, or one returned as a float that the function also uses
//! otherwise, or through a global or a table), a comparison
//! against a non-zero literal, a call argument the callee declares as a scalar
//! or as a pointer to something of another width, and a comparison or
//! difference with a pointer to something of another width.  A declared, DWARF,
//! libc or asserted type is never touched: a type-locked Varnode, one seeded
//! from a locked symbol, and a vote that already points at something named or
//! sized all keep what they have.  A parameter or call return an earlier type
//! pass typed and a later one finds indexing another base is blocked and the
//! function restarted, and a value stored through a typed pointer keeps its own
//! sign ([`keeps_stored_sign`]).
//!
//! Gated by [`ArchContext::elem_ptr`](crate::context::ArchContext) (option
//! `elemptr on|off`); with the option off nothing here is reachable.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::types::{int4, intb, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::options::on_or_off;

/// How many def-use hops the walk follows; the bound `ptrfromuse` uses.
const HOP_CAP: usize = 10;

/// How deep an index's definition is followed through literal offsets.
const INDEX_DEPTH: usize = 3;

/// `elemptr on|off`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionElemPtr;

impl OptionElemPtr {
    /// The option name.
    pub const NAME: &'static str = "elemptr";

    /// Parse + validate the `on`/`off` value; the caller writes the live field.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, String)> {
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Element-pointer typing turned {prop}")))
    }
}

/// Is the `KUNA_ELEMPTR_TRACE` dump on?  One line per candidate the walk
/// reaches a verdict on; changes nothing about the decompile.
fn trace_on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KUNA_ELEMPTR_TRACE").is_some())
}

/// What the walk learned about one candidate base.
#[derive(Default)]
struct Evidence {
    /// The one access width every element access agrees on.
    width: Option<int4>,
    /// Element accesses through an index the program computes.
    variable: u32,
    /// Element accesses at a literal offset.
    constant: u32,
    /// Extensions and orderings of a loaded element that read it signed.
    signed: u32,
    /// ... and unsigned.
    unsigned: u32,
    /// Values stored into an element already typed signed, and unsigned.  The
    /// store writes the same bits either way, so this only breaks the tie
    /// where nothing reads the element.
    stored_signed: u32,
    stored_unsigned: u32,
    /// A loaded byte compared against a character literal.
    charlit: u32,
    /// Loaded elements the function returns where its recovered return type
    /// is signed, and unsigned: the callers read the element at that type.
    ret_signed: u32,
    ret_unsigned: u32,
    /// Loaded elements the function returns, whatever its return type says:
    /// the element's sign is what every caller reads.
    returned: u32,
    /// Loaded elements whose readers, folded the way `getLocalType` folds them,
    /// vote a signed integer of the element's width, and an unsigned one: the
    /// type the load has without this rule.
    own_signed: u32,
    own_unsigned: u32,
    /// Uses of an element as an address: dereferenced, passed where a pointer
    /// is expected, or stored from a pointer.
    address: u32,
    /// Element loads and stores, and the loaded elements the function does
    /// nothing with but return as a float ([`returned_as_a_float`]).
    loads: u32,
    stores: u32,
    float_returns: u32,
    /// Uses of an element as a number: arithmetic, ordering, a non-zero literal.
    number: u32,
    /// The pointer types elements are already known to have: a loaded value's
    /// type, a stored value's type.
    elem_types: Vec<Rc<Datatype>>,
    /// Pointees something else declares or compares this value against.
    pointees: Vec<Rc<Datatype>>,
    /// The use that refused the candidate.
    refused: Option<&'static str>,
    /// The candidate is already a pointer (`malloc`'s `void *`): the other
    /// operand of an add through it is an index, since C adds no two pointers.
    base_is_ptr: bool,
    /// The committed element's sign rests on evidence -- a return type, an
    /// extension or ordering, a character compare, a declaration -- rather than
    /// on the default (see [`element_signed`]).
    firm: bool,
}

impl Evidence {
    fn refuse(&mut self, why: &'static str) {
        if self.refused.is_none() {
            self.refused = Some(why);
        }
    }

    /// Offsets and scales count addresses. Only a whole number of addresses
    /// can be one element, and the emitted pointer uses the DATA address unit.
    fn access(&mut self, w: int4, off: intb, scale: Option<intb>, unit: u32) {
        if !matches!(w, 1 | 2 | 4 | 8) || w as u32 % unit != 0 {
            self.refuse("width");
            return;
        }
        let step = intb::from(w) / intb::from(unit);
        if scale.is_some_and(|s| s != step) {
            self.refuse("scale-mismatch");
            return;
        }
        if off.rem_euclid(step) != 0 {
            self.refuse("misaligned");
            return;
        }
        match self.width {
            Some(have) if have != w => self.refuse("mixed-width"),
            _ => self.width = Some(w),
        }
        if scale.is_some() {
            self.variable += 1;
        } else {
            self.constant += 1;
        }
    }

    /// Is every element access a load the function only returns as a float,
    /// with nothing else saying what the element is?
    fn returned_floats_only(&self) -> bool {
        self.float_returns == self.loads
            && self.stores == 0
            && self.number == 0
            && self.address == 0
            && self.signed == 0
            && self.unsigned == 0
            && self.charlit == 0
            && self.pointees.is_empty()
            && self.elem_types.is_empty()
    }

    fn label(&self) -> String {
        match self.refused {
            Some(r) => format!("refuse:{r}"),
            None => format!(
                "w={:?} var={} const={} s={} u={} st={}/{} chr={} ret={}/{}/{} own={}/{} adr={} num={}",
                self.width,
                self.variable,
                self.constant,
                self.signed,
                self.unsigned,
                self.stored_signed,
                self.stored_unsigned,
                self.charlit,
                self.ret_signed,
                self.ret_unsigned,
                self.returned,
                self.own_signed,
                self.own_unsigned,
                self.address,
                self.number
            ),
        }
    }
}

/// A parameter (its storage) or a call's return (the call's address), the
/// same across the type passes of one decompile and its restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct InputKey {
    space: int4,
    offset: u64,
    size: int4,
}

/// The [`InputKey`] of the candidate `vn` of kind `kind`.
fn input_key(data: &Funcdata, vn: VarnodeId, kind: Kind) -> Option<InputKey> {
    let v = data.vbank().get(vn)?;
    match kind {
        Kind::Param => Some(InputKey {
            space: v.get_addr().get_space()?.get_index(),
            offset: v.get_offset(),
            size: v.get_size(),
        }),
        Kind::CallReturn => {
            let call = data.obank().get(v.get_def()?)?;
            Some(InputKey { space: -1, offset: call.get_addr().get_offset(), size: v.get_size() })
        }
        _ => None,
    }
}

/// What kind of candidate a Varnode is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Param,
    CallReturn,
    Global,
    Constant,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Param => "param",
            Kind::CallReturn => "ret",
            Kind::Global => "global",
            Kind::Constant => "const",
        }
    }
}

/// Does `cur` point at nothing this rule would be overriding?  `void *` and a
/// pointer to one unknown byte say the value is an address and nothing about
/// what is there; any other pointee is a claim, and a claim outranks use.
fn points_at_nothing(cur: &Datatype) -> bool {
    match cur.get_ptr_to() {
        Some(p) => {
            p.get_metatype() == type_metatype::TYPE_VOID
                || (p.get_metatype() == type_metatype::TYPE_UNKNOWN && p.get_size() <= 1)
        }
        None => false,
    }
}

/// May this rule replace the vote `cur`?  An integer or unknown vote, or a
/// pointer at nothing.
fn may_replace(cur: &Datatype) -> bool {
    match cur.get_metatype() {
        type_metatype::TYPE_PTR => points_at_nothing(cur),
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN => true,
        _ => false,
    }
}

/// One `ActionInferTypes` pass's memo: a global is decided once per pass from
/// every Varnode that holds it, and each of those Varnodes asks.
#[derive(Default)]
pub struct Cache {
    globals: FxHashMap<(u64, int4), Option<Rc<Datatype>>>,
    constants: FxHashMap<(u64, int4), Option<Rc<Datatype>>>,
    /// The addresses whose storage this pass found named directly.
    direct: FxHashSet<u64>,
}

/// The candidate `T *` for `vn`, or `None` when the rule declines.  `cur` is the
/// vote the ordinary fold produced; the candidate replaces it outright, which is
/// why a vote that already names a pointee is never offered -- it is recorded
/// instead, so the batch compares it with the element other functions chose.
pub fn element_pointer(data: &Funcdata, vn: VarnodeId, cur: &Rc<Datatype>, cache: &mut Cache) -> Option<Rc<Datatype>> {
    if !data.get_arch().elem_ptr {
        return None;
    }
    note_direct_storage(data, vn, cache);
    if !may_replace(cur) {
        note_claimed_global(data, vn, cur);
        return None;
    }
    let got = candidate_pointer(data, vn, cur, cache);
    if got.is_some() {
        data.kuna_elemptr_note_typed(vn);
    }
    got
}

/// Is `vn` storage in the data space inside the program's data sections?
fn in_data(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        return None;
    }
    let arch = data.get_arch();
    let spc = arch.manage().get_default_data_space()?;
    (v.get_addr().get_space().is_some_and(|s| Rc::ptr_eq(s, spc))
        && crate::kuna_globalref::in_ranges(&arch.elem_ptr_ranges, v.get_offset()))
    .then(|| v.get_offset())
}

/// A function that reads or writes the storage at an address by its name
/// (`dat_4040`, a table's first element) prints that name as a scalar, which
/// a table's declaration `T dat_4040[]` would make the array: the table at
/// that address is a [`GlobalVerdict::Scalar`] in this function.  Such a
/// function that indexes the table too prints it as the scalar's address,
/// `(&dat_4040)[i]`, which that scalar's declaration reads right, so only the
/// functions that name it an array are blocked.
fn note_direct_storage(data: &Funcdata, vn: VarnodeId, cache: &mut Cache) {
    if !data.kuna_elemptr_objects() {
        return;
    }
    if let Some(off) = in_data(data, vn) {
        if cache.direct.insert(off) {
            data.kuna_elemptr_note(Obj::Table(off), GlobalVerdict::Scalar);
        }
    }
}

/// A global the fold already gives a pointee (a callee's `char *`, a
/// synthesized record) says what this function reads through it: the batch
/// compares that element with the one other functions chose, and anything
/// that is not a pointer disagrees with every element.
fn note_claimed_global(data: &Funcdata, vn: VarnodeId, cur: &Datatype) {
    let Some(v) = data.vbank().get(vn) else { return };
    if v.is_type_lock() || v.is_annotation() || in_data(data, vn).is_none() {
        return;
    }
    if !matches!(candidate_kind(data, vn), Some((Kind::Global, _))) {
        return;
    }
    let ptrsize = data.get_arch().manage().get_default_data_space().map(|s| s.get_addr_size() as int4);
    let verdict = match cur.get_ptr_to() {
        Some(p) if cur.get_metatype() == type_metatype::TYPE_PTR && Some(v.get_size()) == ptrsize => {
            let (elem, signed) = elem_key(&p);
            GlobalVerdict::Claimed { elem, signed }
        }
        _ => GlobalVerdict::Refused,
    };
    if trace_on() {
        eprintln!(
            "[elemptr] fn={:#x} claimed ram@{:#x} cur={} -> {:?}",
            data.get_address().get_offset(),
            v.get_offset(),
            cur.get_name(),
            verdict
        );
    }
    data.kuna_elemptr_note(Obj::Held(v.get_offset()), verdict);
}

/// [`element_pointer`] once the option and the vote allow it.
fn candidate_pointer(data: &Funcdata, vn: VarnodeId, cur: &Rc<Datatype>, cache: &mut Cache) -> Option<Rc<Datatype>> {
    let v = data.vbank().get(vn)?;
    if v.is_type_lock() || v.is_annotation() {
        return None;
    }
    let arch = Rc::clone(data.get_arch());
    let spc = Rc::clone(arch.manage().get_default_data_space()?);
    let ptrsize = spc.get_addr_size() as int4;
    // Storage a function holds in many Varnodes -- a global is read before each
    // call and written back after it, a constant is one Varnode per reader --
    // is decided once per address and pass.
    let memo = if v.is_constant() {
        if !only_indexed(data, vn) {
            return None;
        }
        Some(&mut cache.constants)
    } else if v.get_addr().get_space().is_some_and(|s| Rc::ptr_eq(s, &spc)) {
        Some(&mut cache.globals)
    } else {
        None
    };
    let Some(memo) = memo else {
        if v.get_size() != ptrsize {
            return None;
        }
        let (kind, copies) = candidate_kind(data, vn)?;
        return decide(data, vn, cur, kind, &copies, ptrsize);
    };
    let key = (v.get_offset(), v.get_size());
    if let Some(hit) = memo.get(&key) {
        return hit.clone();
    }
    let got = candidate_kind(data, vn).and_then(|(kind, copies)| {
        if v.get_size() != ptrsize {
            // A global read at another width than a pointer's is not an array's
            // base in this function, and says so to every other function of the batch.
            if kind == Kind::Global {
                data.kuna_elemptr_note(Obj::Held(v.get_offset()), GlobalVerdict::Refused);
            }
            return None;
        }
        decide(data, vn, cur, kind, &copies, ptrsize)
    });
    memo.insert(key, got.clone());
    got
}

/// Is every reader of the constant `cvn` an add or a `PTRADD` it is a base of?
/// A constant also passed, compared or stored is `globalref`'s to name.
fn only_indexed(data: &Funcdata, cvn: VarnodeId) -> bool {
    data.vbank().get(cvn).is_some_and(|v| {
        v.descend_iter().all(|op| {
            data.obank()
                .get(op)
                .is_some_and(|o| matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD))
        })
    })
}

/// (propagation) Does the `STORE` `op` keep the value it stores from taking,
/// along the edge from its pointer (`inslot` 1) to the value (`outslot` 2), an
/// element type `newtype` that differs from the value's `cur` only in sign?  It
/// does when the pointer is one this rule typed: C converts the stored value to
/// the element bit for bit, and a counter stored into an unsigned table
/// (`fmap[j] = i`) keeps the sign its own compares give it rather than taking
/// the table's and a cast at every one of them.
pub fn keeps_stored_sign(
    data: &Funcdata,
    op: OpId,
    inslot: int4,
    outslot: int4,
    newtype: &Datatype,
    cur: &Datatype,
) -> bool {
    if !data.get_arch().elem_ptr || inslot != 1 || outslot != 2 {
        return false;
    }
    let int = |t: &Datatype| matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT);
    if !int(newtype) || !int(cur) || newtype.get_metatype() == cur.get_metatype() || newtype.get_size() != cur.get_size()
    {
        return false;
    }
    let Some(o) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE) else { return false };
    if o.get_in(2).and_then(|v| data.vbank().get(v)).is_none_or(|v| v.is_constant()) {
        return false;
    }
    let Some(ptr) = o.get_in(1) else { return false };
    let mut seen = vec![ptr];
    let mut i = 0;
    while i < seen.len() && seen.len() <= 16 {
        let cur = seen[i];
        i += 1;
        if data.kuna_elemptr_typed(cur) {
            return true;
        }
        let Some(d) = data.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
            continue;
        };
        let from: &[int4] = match d.code() {
            OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY | OpCode::CPUI_CAST => &[0],
            OpCode::CPUI_INT_ADD => &[0, 1],
            OpCode::CPUI_MULTIEQUAL => &[0, 1, 2, 3],
            _ => &[],
        };
        for &k in from {
            if let Some(x) = d.get_in(k).filter(|x| !seen.contains(x)) {
                seen.push(x);
            }
        }
    }
    false
}

/// Walk `vn` (for a global: every Varnode holding it) and commit or decline.
fn decide(
    data: &Funcdata,
    vn: VarnodeId,
    cur: &Rc<Datatype>,
    kind: Kind,
    copies: &[VarnodeId],
    ptrsize: int4,
) -> Option<Rc<Datatype>> {
    let v = data.vbank().get(vn)?;
    let arch = Rc::clone(data.get_arch());
    let spc = Rc::clone(arch.manage().get_default_data_space()?);
    let own = match kind {
        Kind::Global => Some(Obj::Held(v.get_offset())),
        Kind::Constant => Some(Obj::Table(v.get_offset())),
        _ => None,
    };
    // A table blocked because a function names its first element is still one
    // for a function that names it too: it prints the scalar's address.
    if own.is_some_and(|o| data.kuna_elemptr_blocked(o)) && !(kind == Kind::Constant && holds_storage_at(data, v.get_offset()))
    {
        return None;
    }
    let globals_held: Vec<u64> = copies
        .iter()
        .filter_map(|&c| data.vbank().get(c))
        .filter(|c| c.get_addr().get_space().is_some_and(|s| Rc::ptr_eq(s, &spc)))
        .map(|c| c.get_offset())
        .collect();
    if globals_held.iter().any(|&g| data.kuna_elemptr_blocked(Obj::Held(g))) {
        return None;
    }
    // With no batch to agree on a global, a pointer this function types must
    // not become a global's type by being stored there either.
    if !data.kuna_elemptr_objects() && reaches_global_storage(data, vn) {
        return None;
    }
    let input = input_key(data, vn, kind);
    if input.is_some_and(|k| data.kuna_elemptr_input(k) == Some(true)) {
        return None;
    }
    let mut ev = Evidence::default();
    ev.base_is_ptr = cur.get_metatype() == type_metatype::TYPE_PTR;
    let held = if kind == Kind::Global { same_storage(data, vn) } else { Vec::new() };
    match kind {
        Kind::Constant => {
            for c in same_constant(data, vn) {
                walk_constant(data, c, &mut ev);
            }
            // The same address used as another pointer -- passed, stored, copied
            // into a typed local -- says what is there too, and the name
            // `globalref` gives it can have only one type. Under `structheadless`
            // a synthesized record is a view of the object one callee measured,
            // which `globalref` prints through a cast, not a claim on that type.
            for p in other_pointer_uses(data, vn) {
                ev.pointees.push(p);
            }
        }
        Kind::Global => {
            if shares_a_returned_register(data, &held) {
                ev.refuse("return-register");
            } else {
                walk(data, &held, &mut ev);
            }
        }
        _ => walk(data, &[vn], &mut ev),
    }
    // A float element is typed only through a parameter or a call's return:
    // the batch decides a global's or a table's element among integers.
    if ev.float_returns > 0 && (matches!(kind, Kind::Global | Kind::Constant) || !ev.returned_floats_only()) {
        ev.refuse("float-elem");
    }
    let mut elem = if ev.refused.is_none() && ev.variable > 0 { element_type(data, &mut ev) } else { None };
    // The sign the batch decided, where this function's own was the default.
    let adopted = own.into_iter().chain(globals_held.iter().map(|&g| Obj::Held(g))).find_map(|o| data.kuna_elemptr_adopted(o));
    if let (Some((shape, signed)), Some(e)) = (adopted, elem.as_ref()) {
        if !ev.firm && elem_key(e).0 == shape {
            let meta = if signed { type_metatype::TYPE_INT } else { type_metatype::TYPE_UINT };
            elem = arch.types().and_then(|t| t.get_base(e.get_size(), meta).ok()).or(elem);
        }
    }
    if trace_on() {
        eprintln!(
            "[elemptr] fn={:#x} {} {}@{:#x} cur={} {} -> {}",
            data.get_address().get_offset(),
            kind.as_str(),
            v.get_addr().get_space().map(|s| s.get_name().to_string()).unwrap_or_default(),
            v.get_offset(),
            cur.get_name(),
            ev.label(),
            elem.as_ref().map(|e| e.get_name().to_string()).unwrap_or_else(|| "-".into())
        );
    }
    // A later pass that finds a candidate an earlier one typed indexing another
    // base (the add partner it took for its index is the base after all) blocks
    // it and restarts the function: the pointer arithmetic that earlier pass
    // built keeps the type otherwise.
    if let Some(k) = input {
        match (&elem, ev.refused) {
            (Some(_), _) => data.kuna_elemptr_note_input(k),
            (None, Some("index-of-other")) if data.kuna_elemptr_input(k) == Some(false) => {
                if trace_on() {
                    eprintln!("[elemptr] fn={:#x} dispute {:?}", data.get_address().get_offset(), k);
                }
                data.kuna_elemptr_dispute_input(k);
            }
            _ => {}
        }
    }
    let verdict = match (&elem, ev.refused) {
        (Some(e), _) => {
            let (elem, signed) = elem_key(e);
            Some(GlobalVerdict::Typed { elem, signed, firm: ev.firm })
        }
        (None, Some(why)) if !matches!(why, "pointer-unnamed" | "elem-unknown" | "pointer-or-number") => {
            Some(GlobalVerdict::Refused)
        }
        // A global this function leaves untyped prints in integer terms, which
        // another function's element pointer would rescale.
        _ if kind == Kind::Global && !held_uses_are_neutral(data, &held) => Some(GlobalVerdict::Refused),
        _ => None,
    };
    if trace_on() && kind == Kind::Global && elem.is_none() {
        eprintln!("[elemptr] fn={:#x} held ram@{:#x} -> {:?}", data.get_address().get_offset(), v.get_offset(), verdict);
    }
    if let Some(verdict) = verdict {
        match kind {
            Kind::Global => data.kuna_elemptr_note(Obj::Held(v.get_offset()), verdict.clone()),
            Kind::Constant => data.kuna_elemptr_note(Obj::Table(v.get_offset()), verdict.clone()),
            _ => {}
        }
        if elem.is_some() {
            for &g in &globals_held {
                data.kuna_elemptr_note(Obj::Held(g), verdict.clone());
            }
        }
    }
    let elem = elem?;
    if kind == Kind::Constant {
        data.kuna_elemptr_note_constant(v.get_offset());
    }
    arch.types()?.get_type_pointer(ptrsize, elem, spc.get_word_size()).ok()
}

/// Does the function use the global `held` holds, and its copies, only in ways
/// that print the same whatever pointer another function declares it: copied,
/// dereferenced at its own address, stored, passed, returned, or compared?
/// Arithmetic on it -- a literal offset (`dat_4018 += 4`), an index, a mask --
/// prints on the name in bytes, and a declaration `int *dat_4018` would make
/// the same text step in elements.
fn held_uses_are_neutral(data: &Funcdata, held: &[VarnodeId]) -> bool {
    let mut seen: Vec<VarnodeId> = held.to_vec();
    let mut i = 0;
    while i < seen.len() {
        let cur = seen[i];
        i += 1;
        let Some(v) = data.vbank().get(cur) else { continue };
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { return false };
            let slot = o.get_slot(cur);
            let zero = |k: int4| o.get_in(k).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant() && c.get_offset() == 0);
            let follows = match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                OpCode::CPUI_INDIRECT => slot == 0,
                OpCode::CPUI_PTRSUB if slot == 0 && zero(1) => true,
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if slot >= 1 => false,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if slot > 0 => false,
                OpCode::CPUI_RETURN
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL => false,
                _ => return false,
            };
            if let Some(out) = o.get_out().filter(|out| follows && !seen.contains(out)) {
                if seen.len() >= MAX_COPIES {
                    return false;
                }
                seen.push(out);
            }
        }
    }
    true
}

/// Does the function read or write the storage at `off` by its name?
fn holds_storage_at(data: &Funcdata, off: u64) -> bool {
    let Some(spc) = data.get_arch().manage().get_default_data_space().cloned() else { return false };
    let (lo, hi) = (Address::new(Rc::clone(&spc), off), Address::new(spc, off.wrapping_add(1)));
    data.vbank().iter_loc_addr_range(&lo, &hi).any(|id| data.vbank().get(id).is_some_and(|w| !w.is_constant()))
}

/// Is the value loaded through the address `addr` returned, through copies,
/// in `addr`'s own storage?
fn loaded_and_returned(data: &Funcdata, addr: VarnodeId, rets: &[VarnodeId]) -> bool {
    let Some(a) = data.vbank().get(addr) else { return false };
    let home = (a.get_addr().get_space().map(|s| s.get_index()), a.get_offset(), a.get_size());
    let mut seen: Vec<VarnodeId> = a
        .descend_iter()
        .filter_map(|u| data.obank().get(u).filter(|o| o.code() == OpCode::CPUI_LOAD && o.get_in(1) == Some(addr)))
        .filter_map(|o| o.get_out())
        .collect();
    let mut i = 0;
    while i < seen.len() && seen.len() < MAX_COPIES {
        let cur = seen[i];
        i += 1;
        if rets.contains(&cur)
            && data.vbank().get(cur).is_some_and(|v| {
                (v.get_addr().get_space().map(|s| s.get_index()), v.get_offset(), v.get_size()) == home
            })
        {
            return true;
        }
        let Some(v) = data.vbank().get(cur) else { continue };
        for u in v.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            let follows = matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL)
                || (op.code() == OpCode::CPUI_INDIRECT && op.get_in(0) == Some(cur));
            if let Some(out) = op.get_out().filter(|o| follows && !seen.contains(o)) {
                seen.push(out);
            }
        }
    }
    false
}

/// Every Varnode of the function that holds the same storage as `vn`: a
/// global is read before a call, written back after it, and joined at a phi,
/// and the walk has to see all of them to know what the function does with it.
fn same_storage(data: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    let Some(v) = data.vbank().get(vn) else { return vec![vn] };
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    let Some(spc) = addr.get_space().cloned() else { return vec![vn] };
    let end = Address::new(spc, addr.get_offset().wrapping_add(1));
    let mut out: Vec<VarnodeId> = data
        .vbank()
        .iter_loc_addr_range(&addr, &end)
        .filter(|&id| data.vbank().get(id).is_some_and(|w| w.get_size() == size && !w.is_constant()))
        .collect();
    if !out.contains(&vn) {
        out.push(vn);
    }
    out
}

/// Which kind of candidate `vn` is, with the copies of a call's returned value,
/// or `None` when the rule does not speak about it.
fn candidate_kind(data: &Funcdata, vn: VarnodeId) -> Option<(Kind, Vec<VarnodeId>)> {
    let v = data.vbank().get(vn)?;
    let arch = data.get_arch();
    let objects = data.kuna_elemptr_objects();
    if v.is_constant() {
        let off = v.get_offset();
        if !objects || !crate::kuna_globalref::in_ranges(&arch.elem_ptr_ranges, off) {
            return None;
        }
        let spc = Rc::clone(arch.manage().get_default_data_space()?);
        let addr = Address::new(spc, off);
        if arch.query_container_global(&addr, 1, &Address::new_invalid()).is_some() {
            return None;
        }
        return Some((Kind::Constant, Vec::new()));
    }
    let addr = v.get_addr().clone();
    if v.is_input() && data.get_func_proto().possible_input_param(&addr, v.get_size()) {
        return Some((Kind::Param, Vec::new()));
    }
    if crate::kuna_structsynth::is_call_return(data, vn) {
        let copies = copies_alone(data, vn)?;
        let rets = crate::kuna_structsynth::returned_values(data);
        if crate::kuna_structsynth::returned_beside_others(data, &copies, &rets)
            || returns_another_value_in_place(data, vn, &copies, &rets)
        {
            return None;
        }
        return Some((Kind::CallReturn, copies));
    }
    let data_space = arch.manage().get_default_data_space()?;
    let in_data = addr.get_space().is_some_and(|s| Rc::ptr_eq(s, data_space));
    if objects && in_data && crate::kuna_globalref::in_ranges(&arch.elem_ptr_ranges, v.get_offset()) {
        // A global the image names only by a symbol with no type (an ELF symtab
        // entry) is as open as one it does not name at all.
        let open = match arch.query_container_global(&addr, v.get_size(), &Address::new_invalid()) {
            None => true,
            Some(g) => {
                g.entry_addr.get_offset() == v.get_offset()
                    && g.symbol_type.as_ref().is_none_or(|t| t.get_metatype() == type_metatype::TYPE_UNKNOWN)
            }
        };
        if open {
            return Some((Kind::Global, Vec::new()));
        }
    }
    None
}

/// Does the function return, in the register the call's value arrives in, some
/// value that is not a copy of it?  A register holding two values the function
/// computes is one variable once merging starts (`tar`'s `sub_135e3` returns
/// the record it builds in the `rax` its `char *` scratch name arrived in), and
/// a `char *` vote there would retype the other value too.
fn returns_another_value_in_place(data: &Funcdata, vn: VarnodeId, copies: &[VarnodeId], rets: &[VarnodeId]) -> bool {
    let Some(v) = data.vbank().get(vn) else { return true };
    let (off, size) = (v.get_offset(), v.get_size() as u64);
    let Some(spc) = v.get_addr().get_space().map(|s| s.get_index()) else { return true };
    rets.iter().filter(|&&r| !copies.contains(&r) && !is_null(data, r)).filter_map(|&r| data.vbank().get(r)).any(|r| {
        r.get_addr().get_space().is_some_and(|s| s.get_index() == spc)
            && r.get_offset() < off + size
            && off < r.get_offset() + r.get_size() as u64
    })
}

/// Does a copy of the global `held` holds sit in a register some other returned
/// value is also returned in?  Such a register is one variable once merging
/// starts, and the pointer type would reach the function's return (`libbsd`'s
/// `user_from_uid` reads its table into the `rax` it returns a record in).
fn shares_a_returned_register(data: &Funcdata, held: &[VarnodeId]) -> bool {
    let rets = crate::kuna_structsynth::returned_values(data);
    if rets.is_empty() {
        return false;
    }
    let mut seen: Vec<VarnodeId> = held.to_vec();
    let mut i = 0;
    while i < seen.len() {
        let cur = seen[i];
        i += 1;
        let Some(v) = data.vbank().get(cur) else { continue };
        for u in v.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            let follows = match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                OpCode::CPUI_INDIRECT => op.get_in(0) == Some(cur),
                _ => false,
            };
            let Some(out) = op.get_out().filter(|o| follows && !seen.contains(o)) else { continue };
            if seen.len() >= MAX_COPIES {
                return true;
            }
            seen.push(out);
        }
    }
    crate::kuna_structsynth::returned_beside_others(data, &seen, &rets)
        || seen[held.len()..].iter().any(|&c| returns_another_value_in_place(data, c, &seen, &rets))
        || address_in_returned_register(data, &seen, &rets)
}

/// Does the function compute an element's address from the global's copies
/// `held` in the register, at the width, it returns the element loaded
/// through it in?  The address and the returned element are one variable once
/// merging starts, and the pointer becomes the function's return type
/// (coreutils `expand`'s `get_next_tab_column` returns `tab_list[i]` from the
/// `rax` it indexed `tab_list` in, and read `unsigned long *`).
fn address_in_returned_register(data: &Funcdata, held: &[VarnodeId], rets: &[VarnodeId]) -> bool {
    let storage = |x: VarnodeId| {
        data.vbank().get(x).filter(|v| !v.is_constant()).and_then(|v| {
            Some((v.get_addr().get_space()?.get_index(), v.get_offset(), v.get_size()))
        })
    };
    let returned: Vec<_> = rets.iter().filter_map(|&r| storage(r)).collect();
    if returned.is_empty() {
        return false;
    }
    let mut seen: Vec<VarnodeId> = held.to_vec();
    let mut i = 0;
    while i < seen.len() && seen.len() < MAX_COPIES {
        let cur = seen[i];
        i += 1;
        let Some(v) = data.vbank().get(cur) else { continue };
        for u in v.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            let address = matches!(op.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB);
            let follows = address
                || matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL)
                || (op.code() == OpCode::CPUI_INDIRECT && op.get_in(0) == Some(cur));
            let Some(out) = op.get_out().filter(|o| follows && !seen.contains(o)) else { continue };
            if address && storage(out).is_some_and(|s| returned.contains(&s)) && loaded_and_returned(data, out, rets) {
                return true;
            }
            seen.push(out);
        }
    }
    false
}

/// The most copies of one returned value [`copies_alone`] follows.
const MAX_COPIES: usize = 64;

/// The copies of the value a call returned, or `None` when a phi joins it with
/// some other value.  The candidate is a vote, so whatever shares a variable
/// with the value shares its type: a phi whose other inputs are copies of the
/// same value (a loop) or a null constant keeps it alone, and anything else --
/// a second buffer, a status code -- declines.
fn copies_alone(data: &Funcdata, vn: VarnodeId) -> Option<Vec<VarnodeId>> {
    let mut seen = vec![vn];
    let mut phis: Vec<OpId> = Vec::new();
    let mut i = 0;
    while i < seen.len() {
        let cur = seen[i];
        i += 1;
        let v = data.vbank().get(cur)?;
        for u in v.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            let follows = match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => true,
                OpCode::CPUI_INDIRECT => op.get_in(0) == Some(cur),
                OpCode::CPUI_MULTIEQUAL => {
                    phis.push(u);
                    true
                }
                _ => false,
            };
            if !follows {
                continue;
            }
            let Some(out) = op.get_out() else { continue };
            if !seen.contains(&out) {
                if seen.len() >= MAX_COPIES {
                    return None;
                }
                seen.push(out);
            }
        }
    }
    for phi in phis {
        let o = data.obank().get(phi)?;
        for k in 0..o.num_input() {
            let x = o.get_in(k)?;
            if seen.contains(&x) {
                continue;
            }
            if !is_null(data, x) {
                return None;
            }
        }
    }
    Some(seen)
}

/// Is `vn`, through copies, written to storage in the data space -- a
/// global?  A walk that reaches its bound says yes.
fn reaches_global_storage(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(spc) = data.get_arch().manage().get_default_data_space().map(Rc::clone) else { return true };
    let mut seen = vec![vn];
    let mut i = 0;
    while i < seen.len() {
        let cur = seen[i];
        i += 1;
        let Some(v) = data.vbank().get(cur) else { continue };
        if !v.is_constant() && v.get_addr().get_space().is_some_and(|s| Rc::ptr_eq(s, &spc)) {
            return true;
        }
        for u in v.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            let follows = match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                OpCode::CPUI_INDIRECT => op.get_in(0) == Some(cur),
                _ => false,
            };
            if let Some(out) = op.get_out().filter(|o| follows && !seen.contains(o)) {
                if seen.len() >= MAX_COPIES {
                    return true;
                }
                seen.push(out);
            }
        }
    }
    false
}

/// Is `x` the constant zero, perhaps through a few copies (`v8 = NULL;` on a
/// path that reaches the phi through a frame slot)?
fn is_null(data: &Funcdata, x: VarnodeId) -> bool {
    let mut cur = x;
    for _ in 0..4 {
        let Some(v) = data.vbank().get(cur) else { return false };
        if v.is_constant() {
            return v.get_offset() == 0;
        }
        let Some(o) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        if o.code() != OpCode::CPUI_COPY {
            return false;
        }
        let Some(src) = o.get_in(0) else { return false };
        cur = src;
    }
    false
}

/// The breadth-first walk from a non-constant candidate.  The second component
/// of a work item is the displacement in addresses of that Varnode from the base.
fn walk(data: &Funcdata, starts: &[VarnodeId], ev: &mut Evidence) {
    let mut seen: FxHashSet<VarnodeId> = FxHashSet::default();
    let mut work: VecDeque<(VarnodeId, intb, usize)> = VecDeque::new();
    for &start in starts {
        if seen.insert(start) {
            work.push_back((start, 0, 0));
        }
    }
    while let Some((vn, off, hops)) = work.pop_front() {
        if ev.refused.is_some() {
            return;
        }
        let descend: Vec<OpId> = match data.vbank().get(vn) {
            Some(v) => v.descend_iter().collect(),
            None => continue,
        };
        for op in descend {
            if let Some((next, noff)) = base_use(data, op, vn, off, ev) {
                if hops + 1 < HOP_CAP && seen.insert(next) {
                    work.push_back((next, noff, hops + 1));
                }
            }
            if ev.refused.is_some() {
                return;
            }
        }
    }
}

/// Every constant of the function naming the same address as `cvn`, at its
/// width, that is only ever the base of an add.
fn same_constant(data: &Funcdata, cvn: VarnodeId) -> Vec<VarnodeId> {
    let Some(v) = data.vbank().get(cvn) else { return vec![cvn] };
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    let Some(spc) = addr.get_space().cloned() else { return vec![cvn] };
    let end = Address::new(spc, addr.get_offset().wrapping_add(1));
    let mut out: Vec<VarnodeId> = data
        .vbank()
        .iter_loc_addr_range(&addr, &end)
        .filter(|&id| data.vbank().get(id).is_some_and(|w| w.get_size() == size && w.is_constant()))
        .filter(|&id| only_indexed(data, id))
        .collect();
    if !out.contains(&cvn) {
        out.push(cvn);
    }
    out
}

/// The pointees of every other constant of the function naming the same
/// address, where one is typed a pointer at something.
fn other_pointer_uses(data: &Funcdata, cvn: VarnodeId) -> Vec<Rc<Datatype>> {
    let Some(v) = data.vbank().get(cvn) else { return Vec::new() };
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    let Some(spc) = addr.get_space().cloned() else { return Vec::new() };
    let end = Address::new(spc, addr.get_offset().wrapping_add(1));
    let views = data.get_arch().struct_headless.fires();
    data.vbank()
        .iter_loc_addr_range(&addr, &end)
        .filter_map(|id| data.vbank().get(id).map(|w| (id, w)))
        .filter(|(id, w)| w.get_size() == size && w.is_constant() && !only_indexed(data, *id))
        .filter_map(|(_, w)| {
            let t = w.get_type();
            (t.get_metatype() == type_metatype::TYPE_PTR
                && !points_at_nothing(t)
                && !(views && crate::kuna_structsynth::points_at_synthesized_record(t)))
            .then(|| t.get_ptr_to())
            .flatten()
        })
        .collect()
}

/// A constant candidate's evidence: the accesses it is the base of.
fn walk_constant(data: &Funcdata, cvn: VarnodeId, ev: &mut Evidence) {
    let descend: Vec<OpId> = match data.vbank().get(cvn) {
        Some(v) => v.descend_iter().collect(),
        None => return,
    };
    for op in descend {
        let _ = base_use(data, op, cvn, 0, ev);
        if ev.refused.is_some() {
            return;
        }
    }
}

/// One use of a Varnode at literal offset `off` from the base.  Returns the
/// Varnode the base travels on to, with its offset, when it does.
fn base_use(data: &Funcdata, op: OpId, vn: VarnodeId, off: intb, ev: &mut Evidence) -> Option<(VarnodeId, intb)> {
    let o = data.obank().get(op)?;
    let slot = o.get_slot(vn);
    let out = o.get_out();
    let konst = |i: int4| -> Option<intb> {
        o.get_in(i)
            .and_then(|v| data.vbank().get(v))
            .filter(|v| v.is_constant())
            .map(|v| sign_extend(v.get_offset(), v.get_size()))
    };
    match o.code() {
        OpCode::CPUI_LOAD => {
            if slot == 1 {
                let w = out.and_then(|x| data.vbank().get(x)).map(|x| x.get_size())?;
                element_access(data, op, w, off, None, ev);
            }
            None
        }
        OpCode::CPUI_STORE => {
            if slot == 1 {
                let w = o.get_in(2).and_then(|x| data.vbank().get(x)).map(|x| x.get_size())?;
                element_access(data, op, w, off, None, ev);
            }
            None
        }
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => out.map(|x| (x, off)),
        OpCode::CPUI_INDIRECT => {
            if slot == 0 {
                out.map(|x| (x, off))
            } else {
                None
            }
        }
        OpCode::CPUI_PTRSUB => {
            if slot != 0 {
                return None;
            }
            match konst(1) {
                Some(0) => out.map(|x| (x, off)),
                _ => {
                    ev.refuse("field");
                    None
                }
            }
        }
        OpCode::CPUI_PTRADD => {
            if slot != 0 {
                // The candidate is the index into something else's base.
                ev.refuse("index-of-other");
                return None;
            }
            let elem = konst(2)?;
            match konst(1) {
                Some(i) => out.map(|x| (x, off + i * elem)),
                None => {
                    let (t, c) = inner_stride(data, o.get_in(1)?);
                    indexed(data, out?, elem * t, off + elem * c, ev);
                    None
                }
            }
        }
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
            let other = if slot == 0 { 1 } else { 0 };
            let is_sub = o.code() == OpCode::CPUI_INT_SUB;
            if let Some(k) = konst(other) {
                if is_sub && slot == 1 {
                    ev.refuse("negated");
                    return None;
                }
                // A constant already typed a pointer is the base, and the
                // candidate the offset into it.
                if !is_sub
                    && o.get_in(other).is_some_and(|c| {
                        data.vn_type_read_facing(c, op).get_metatype() == type_metatype::TYPE_PTR
                    })
                {
                    ev.refuse("index-of-other");
                    return None;
                }
                if data.vbank().get(vn).is_some_and(|v| v.is_constant()) {
                    return None;
                }
                let k = if is_sub { -k } else { k };
                return out.map(|x| (x, off + k));
            }
            if is_sub {
                // A difference: of two pointers when the other side is one.
                if let Some(p) = pointee_of(data, o.get_in(other)?, op) {
                    ev.pointees.push(p);
                }
                return None;
            }
            let other_vn = o.get_in(other)?;
            // An operand already known to be a pointer -- by its type, or by a
            // use only a pointer has -- is the base, whatever else the program
            // does with it, and this value is its index.
            // So is one that subtracts a pointer: the sum is a difference, a number.
            if data.vn_type_read_facing(other_vn, op).get_metatype() == type_metatype::TYPE_PTR
                || has_pointer_use(data, other_vn)
                || subtracts_a_pointer(data, other_vn, INDEX_DEPTH)
            {
                return None;
            }
            let scale = index_scale(data, other_vn, INDEX_DEPTH).or_else(|| ev.base_is_ptr.then_some((1, 0)));
            match scale {
                Some((scale, k)) => {
                    indexed(data, out?, scale, off + k, ev);
                    None
                }
                None => None,
            }
        }
        OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL
        | OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_LESSEQUAL
        | OpCode::CPUI_INT_SLESS
        | OpCode::CPUI_INT_SLESSEQUAL => {
            let other = o.get_in(if slot == 0 { 1 } else { 0 })?;
            let ov = data.vbank().get(other)?;
            if ov.is_constant() {
                if ov.get_offset() != 0 {
                    ev.refuse("compare-literal");
                }
            } else if let Some(p) = pointee_of(data, other, op) {
                ev.pointees.push(p);
            }
            None
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            if slot > 0 {
                call_argument(data, op, slot, ev);
            }
            None
        }
        OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_2COMP if is_pointer_difference(data, op) => {
            difference_of(data, op, ev);
            None
        }
        OpCode::CPUI_INT_MULT
        | OpCode::CPUI_INT_DIV
        | OpCode::CPUI_INT_SDIV
        | OpCode::CPUI_INT_REM
        | OpCode::CPUI_INT_SREM
        | OpCode::CPUI_INT_2COMP
        | OpCode::CPUI_INT_NEGATE
        | OpCode::CPUI_INT_LEFT
        | OpCode::CPUI_INT_RIGHT
        | OpCode::CPUI_INT_SRIGHT
        | OpCode::CPUI_INT_AND
        | OpCode::CPUI_INT_OR
        | OpCode::CPUI_INT_XOR
        | OpCode::CPUI_PIECE
        | OpCode::CPUI_SUBPIECE => {
            ev.refuse("arithmetic");
            None
        }
        code => {
            if crate::kuna_ptrfromuse::is_float_op(code) {
                ev.refuse("float");
            }
            None
        }
    }
}

/// The address `sum` is the base, at literal offset `off`, plus an index
/// scaled by `scale`.  Every access through it must be one `scale`-wide
/// element; a further literal offset must be a whole number of elements.
fn indexed(data: &Funcdata, sum: VarnodeId, scale: intb, off: intb, ev: &mut Evidence) {
    let mut seen: FxHashSet<VarnodeId> = FxHashSet::default();
    let mut work: Vec<(VarnodeId, intb, usize)> = vec![(sum, off, 0)];
    seen.insert(sum);
    while let Some((vn, off, hops)) = work.pop() {
        let descend: Vec<OpId> = match data.vbank().get(vn) {
            Some(v) => v.descend_iter().collect(),
            None => continue,
        };
        for op in descend {
            let Some(o) = data.obank().get(op) else { continue };
            let slot = o.get_slot(vn);
            let out = o.get_out();
            let mut next = None;
            // An element's address kept in a variable already typed a pointer at
            // something (`v9 = &a3[v13]` with `unsigned short *v9`) names the element.
            if matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL) {
                if let Some(t) = out.and_then(|x| data.vbank().get(x)).map(|x| Rc::clone(x.get_type())) {
                    if t.get_metatype() == type_metatype::TYPE_PTR && !points_at_nothing(&t) {
                        if let Some(p) = t.get_ptr_to() {
                            ev.pointees.push(p);
                        }
                    }
                }
            }
            match o.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if slot == 1 => {
                    let w = if o.code() == OpCode::CPUI_LOAD {
                        out.and_then(|x| data.vbank().get(x)).map(|x| x.get_size())
                    } else {
                        o.get_in(2).and_then(|x| data.vbank().get(x)).map(|x| x.get_size())
                    };
                    let Some(w) = w else { continue };
                    element_access(data, op, w, off, Some(scale), ev);
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => next = out.map(|x| (x, off)),
                OpCode::CPUI_INDIRECT if slot == 0 => next = out.map(|x| (x, off)),
                OpCode::CPUI_INT_ADD => {
                    let other = if slot == 0 { 1 } else { 0 };
                    let k = o
                        .get_in(other)
                        .and_then(|x| data.vbank().get(x))
                        .filter(|x| x.is_constant())
                        .map(|x| sign_extend(x.get_offset(), x.get_size()));
                    let pointer_other = o
                        .get_in(other)
                        .is_some_and(|x| data.vn_type_read_facing(x, op).get_metatype() == type_metatype::TYPE_PTR);
                    match k {
                        Some(_) if pointer_other => ev.refuse("index-of-other"),
                        Some(k) => next = out.map(|x| (x, off + k)),
                        // A second index of the same scale is one more term of
                        // the element's index (`p + i + j`); anything else is a
                        // record's stride or another object's base.
                        // One that subtracts a pointer makes the address a
                        // difference: a number, no longer an element's address.
                        None if o.get_in(other).is_some_and(|x| subtracts_a_pointer(data, x, INDEX_DEPTH)) => {}
                        None => match o.get_in(other).and_then(|x| index_scale(data, x, INDEX_DEPTH)) {
                            Some((s, k)) if s == scale => next = out.map(|x| (x, off + k)),
                            _ => ev.refuse("sum-plus-unknown"),
                        },
                    }
                }
                OpCode::CPUI_PTRADD => {
                    let elem = o.get_in(2).and_then(|x| data.vbank().get(x)).filter(|x| x.is_constant());
                    let idx = o.get_in(1).and_then(|x| data.vbank().get(x)).filter(|x| x.is_constant());
                    match (slot, elem, idx) {
                        (0, Some(e), Some(i)) => {
                            let d = sign_extend(i.get_offset(), i.get_size()) * sign_extend(e.get_offset(), e.get_size());
                            next = out.map(|x| (x, off + d));
                        }
                        // A computed term added to the element's address, in
                        // elements of the same size, is one more term of its
                        // index (`&p[i][j]` over bytes); another size is a stride.
                        (0, Some(e), None) => {
                            let e = sign_extend(e.get_offset(), e.get_size());
                            match o.get_in(1).map(|x| inner_stride(data, x)) {
                                Some((t, c)) if e * t == scale => next = out.map(|x| (x, off + e * c)),
                                _ => ev.refuse("sum-plus-unknown"),
                            }
                        }
                        _ => ev.refuse("index-of-other"),
                    }
                }
                OpCode::CPUI_PTRSUB => {
                    let zero = o
                        .get_in(1)
                        .and_then(|x| data.vbank().get(x))
                        .is_some_and(|x| x.is_constant() && x.get_offset() == 0);
                    if zero {
                        next = out.map(|x| (x, off));
                    } else {
                        ev.refuse("record-stride");
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if slot > 0 => call_argument(data, op, slot, ev),
                OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_DIV
                | OpCode::CPUI_INT_REM
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_RIGHT
                | OpCode::CPUI_INT_SRIGHT
                | OpCode::CPUI_INT_AND => ev.refuse("arithmetic-sum"),
                _ => {}
            }
            if let Some((n, noff)) = next {
                if hops + 1 < HOP_CAP && seen.insert(n) {
                    work.push((n, noff, hops + 1));
                }
            }
            if ev.refused.is_some() {
                return;
            }
        }
    }
}

/// One access of `w` bytes at literal offset `off` from the base, through the
/// `LOAD`/`STORE` `op`.  Reads what the element is: how a loaded value is
/// extended or ordered (its sign), compared (a character), and, for an element
/// as wide as a pointer, whether it is used as an address or as a number.
fn element_access(data: &Funcdata, op: OpId, w: int4, off: intb, scale: Option<intb>, ev: &mut Evidence) {
    let Some(space) = super::coreaction_infertypes::space_from_const(data, op, 0) else {
        ev.refuse("unknown-space");
        return;
    };
    let unit = space.get_word_size();
    if !data.get_arch().manage().get_default_data_space().is_some_and(|s| s.get_word_size() == unit) {
        ev.refuse("address-unit");
        return;
    }
    ev.access(w, off, scale, unit);
    if ev.refused.is_some() {
        return;
    }
    let Some(o) = data.obank().get(op) else { return };
    if o.code() == OpCode::CPUI_STORE {
        ev.stores += 1;
        if let Some(val) = o.get_in(2).filter(|&v| !crate::kuna_vftabletype::is_table(data, v)) {
            stored_value(data, val, ev);
        }
        return;
    }
    let Some(val) = o.get_out() else { return };
    if let Some(t) = data.vbank().get(val).map(|v| Rc::clone(v.get_type())) {
        if t.get_metatype() == type_metatype::TYPE_PTR && !points_at_nothing(&t) {
            ev.elem_types.push(t);
        }
    }
    ev.loads += 1;
    loaded_sign(data, val, w, ev);
    let readers: Vec<OpId> = data.vbank().get(val).map(|v| v.descend_iter().collect()).unwrap_or_default();
    for r in readers {
        let Some(ro) = data.obank().get(r) else { continue };
        let rslot = ro.get_slot(val);
        // (kuna `gostringargs`) A string argument reads the element as its
        // field, as a call taking the word on its own does.
        if let Some(field) = crate::kuna_gostringtypes::moved_word_type(data, r, val) {
            match field.get_metatype() {
                type_metatype::TYPE_PTR => ev.address += 1,
                type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => ev.number += 1,
                _ => {}
            }
            continue;
        }
        let other_const = || {
            ro.get_in(if rslot == 0 { 1 } else { 0 })
                .and_then(|x| data.vbank().get(x))
                .filter(|x| x.is_constant())
                .map(|x| x.get_offset())
        };
        match ro.code() {
            OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_SDIV
            | OpCode::CPUI_INT_SREM => {
                ev.signed += 1;
                ev.number += 1;
            }
            OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_REM => {
                ev.unsigned += 1;
                ev.number += 1;
            }
            // Two pointers are ordered unsigned too: only a literal, or another
            // operand already typed, says which this is.
            OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL => {
                ev.unsigned += 1;
                let other = ro.get_in(if rslot == 0 { 1 } else { 0 });
                match other_const() {
                    Some(0) => {}
                    Some(_) => ev.number += 1,
                    None => {
                        if other.is_some_and(|x| data.vn_type_read_facing(x, r).get_metatype() == type_metatype::TYPE_PTR) {
                            ev.address += 1;
                        }
                    }
                }
            }
            OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_2COMP => ev.number += 1,
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => match other_const() {
                Some(c) if w == 1 && is_char_literal(c) => ev.charlit += 1,
                Some(0) => {}
                Some(_) => ev.number += 1,
                None => {
                    let other = ro.get_in(if rslot == 0 { 1 } else { 0 });
                    if other.is_some_and(|x| data.vn_type_read_facing(x, r).get_metatype() == type_metatype::TYPE_PTR) {
                        ev.address += 1;
                    }
                }
            },
            OpCode::CPUI_LOAD | OpCode::CPUI_STORE if rslot == 1 => ev.address += 1,
            OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB if rslot == 0 => ev.address += 1,
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if rslot > 0 => {
                let t = crate::coreaction_infertypes::input_type_local(data, r, rslot);
                match t.get_metatype() {
                    type_metatype::TYPE_PTR => ev.address += 1,
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => ev.number += 1,
                    type_metatype::TYPE_FLOAT => ev.refuse("float-elem"),
                    _ => {}
                }
            }
            code if crate::kuna_ptrfromuse::is_float_op(code) => ev.refuse("float-elem"),
            _ => {}
        }
    }
}

/// The sign the loaded element `val` has without this rule: the fold of what
/// its readers vote, and the function's recovered return type where the
/// element is what the function returns.  The return is the one reader whose
/// type C carries past the function: a callee that zero-extends a `short`
/// into `rax` is read as `unsigned short` by every caller, and an element
/// declared signed would make those callers sign-extend it.
fn loaded_sign(data: &Funcdata, val: VarnodeId, w: int4, ev: &mut Evidence) {
    let sign = |t: &Datatype| -> Option<bool> {
        (t.get_size() == w).then_some(()).and_then(|_| match t.get_metatype() {
            type_metatype::TYPE_INT => Some(true),
            type_metatype::TYPE_UINT => Some(false),
            _ => None,
        })
    };
    let Some(v) = data.vbank().get(val) else { return };
    let mut own: Option<Rc<Datatype>> = None;
    for r in v.descend_iter() {
        let slot = data.obank().get(r).map(|o| o.get_slot(val)).unwrap_or(0);
        let t = crate::coreaction_infertypes::input_type_local(data, r, slot);
        own = Some(match own {
            Some(cur) if t.type_order(&cur).unwrap_or(0) >= 0 => cur,
            _ => t,
        });
    }
    match own.as_deref().and_then(sign) {
        Some(true) => ev.own_signed += 1,
        Some(false) => ev.own_unsigned += 1,
        None => {}
    }
    // The element's copies, a few hops on, and the returns they reach.
    let mut seen = vec![val];
    let mut i = 0;
    let mut as_float = false;
    let mut only_returned = true;
    while i < seen.len() && seen.len() <= 8 {
        let cur = seen[i];
        i += 1;
        let Some(cv) = data.vbank().get(cur) else { continue };
        for r in cv.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            let slot = o.get_slot(cur);
            match o.code() {
                OpCode::CPUI_RETURN if slot >= 1 => {
                    ev.returned += 1;
                    as_float |= returned_as_a_float(data, cur);
                    match sign(&crate::coreaction_infertypes::input_type_local(data, r, slot)) {
                        Some(true) => ev.ret_signed += 1,
                        Some(false) => ev.ret_unsigned += 1,
                        None => {}
                    }
                }
                OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_CAST => {
                    if let Some(out) = o.get_out().filter(|x| !seen.contains(x)) {
                        seen.push(out);
                    }
                }
                OpCode::CPUI_INDIRECT if slot == 0 => {
                    if let Some(out) = o.get_out().filter(|x| !seen.contains(x)) {
                        seen.push(out);
                    }
                }
                _ => only_returned = false,
            }
        }
    }
    if as_float {
        if only_returned && i == seen.len() {
            ev.float_returns += 1;
        } else {
            ev.refuse("float-elem");
        }
    }
}

/// Does the function return the loaded element `vn` as a float: in a float
/// register that makes it one ([`crate::kuna_floatreg::float_register_vote`]),
/// or as a value locked to a float (a declared return, the `s0`/`d0` value
/// `armfloatreturn` locks)?  The element is then a float, never the integer
/// the index alone made it: `float at(float *p, unsigned i) { return p[i]; }`
/// typed `unsigned int *` printed `return a0[a1];` as the `unsigned int` it
/// returns in `eax`, where the binary returns `xmm0`.
fn returned_as_a_float(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_type_lock() {
        return v.get_type().get_metatype() == type_metatype::TYPE_FLOAT;
    }
    let unknown = data.get_arch().types().and_then(|t| t.get_base(v.get_size(), type_metatype::TYPE_UNKNOWN).ok());
    let Some(unknown) = unknown else { return false };
    crate::kuna_floatreg::float_register_vote(data, vn, &unknown).is_some()
}

/// What the value a `STORE` writes into an element says about the element.
fn stored_value(data: &Funcdata, val: VarnodeId, ev: &mut Evidence) {
    let Some(v) = data.vbank().get(val) else { return };
    // A value already typed says what sign its element holds; a byte is the
    // plain `char` whatever it is typed.
    if v.get_size() > 1 && !v.is_constant() {
        match v.get_type().get_metatype() {
            type_metatype::TYPE_UINT => ev.stored_unsigned += 1,
            type_metatype::TYPE_INT => ev.stored_signed += 1,
            _ => {}
        }
    }
    match v.get_type().get_metatype() {
        type_metatype::TYPE_FLOAT => {
            ev.refuse("float-elem");
            return;
        }
        type_metatype::TYPE_PTR => {
            ev.address += 1;
            if !points_at_nothing(v.get_type()) {
                ev.elem_types.push(Rc::clone(v.get_type()));
            }
            return;
        }
        _ => {}
    }
    if v.is_constant() {
        if v.get_offset() != 0 {
            ev.number += 1;
        }
        return;
    }
    let Some(o) = v.get_def().and_then(|d| data.obank().get(d)) else { return };
    match o.code() {
        OpCode::CPUI_INT_MULT
        | OpCode::CPUI_INT_DIV
        | OpCode::CPUI_INT_SDIV
        | OpCode::CPUI_INT_REM
        | OpCode::CPUI_INT_SREM
        | OpCode::CPUI_INT_LEFT
        | OpCode::CPUI_INT_RIGHT
        | OpCode::CPUI_INT_SRIGHT
        | OpCode::CPUI_INT_AND
        | OpCode::CPUI_INT_OR
        | OpCode::CPUI_INT_XOR
        | OpCode::CPUI_INT_SEXT
        | OpCode::CPUI_INT_ZEXT
        | OpCode::CPUI_SUBPIECE
        | OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL
        | OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_SLESS => ev.number += 1,
        OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => ev.address += 1,
        code if crate::kuna_ptrfromuse::is_float_op(code) => ev.refuse("float-elem"),
        _ => {}
    }
}

/// A printable ASCII character, the kind a program compares a text byte to.
fn is_char_literal(c: uintb) -> bool {
    (0x20..0x7f).contains(&c)
}

/// Record what a call's declared parameter says about the value passed in
/// `slot`: a scalar refuses; a pointer at something is checked against the
/// element once its width is known.
fn call_argument(data: &Funcdata, op: OpId, slot: int4, ev: &mut Evidence) {
    let declared = crate::coreaction_infertypes::declared_input_type_local(data, op, slot);
    match declared.get_metatype() {
        type_metatype::TYPE_PTR => {
            if !points_at_nothing(&declared) {
                if let Some(p) = declared.get_ptr_to() {
                    ev.pointees.push(p);
                }
            }
        }
        type_metatype::TYPE_UNKNOWN => {}
        _ => ev.refuse("callee-scalar"),
    }
}

/// The pointee of `vn` as `op` reads it, when that is a pointer at something.
fn pointee_of(data: &Funcdata, vn: VarnodeId, op: OpId) -> Option<Rc<Datatype>> {
    let t = data.vn_type_read_facing(vn, op);
    if t.get_metatype() != type_metatype::TYPE_PTR || points_at_nothing(&t) {
        return None;
    }
    t.get_ptr_to()
}

/// Is `op` the right-hand side of a difference of two pointers, `x * -1` or
/// `-x` added to a pointer, where the sum is a number rather than an address?
/// `b - buf` lowers to `b + buf * -1`, and `buf` is the pointer it always was;
/// `end - n`, whose sum is dereferenced, subtracts a number.
fn is_pointer_difference(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let negation = match o.code() {
        OpCode::CPUI_INT_2COMP => true,
        OpCode::CPUI_INT_MULT => (0..2).any(|i| {
            o.get_in(i)
                .and_then(|c| data.vbank().get(c))
                .is_some_and(|c| c.is_constant() && sign_extend(c.get_offset(), c.get_size()) == -1)
        }),
        _ => false,
    };
    let Some(neg) = o.get_out().filter(|_| negation) else { return false };
    let Some(v) = data.vbank().get(neg) else { return false };
    let mut any = false;
    for r in v.descend_iter() {
        let Some(ro) = data.obank().get(r).filter(|ro| ro.code() == OpCode::CPUI_INT_ADD) else { return false };
        let Some(q) = ro.get_in(if ro.get_slot(neg) == 0 { 1 } else { 0 }) else { return false };
        let pointer = data.vn_type_read_facing(q, r).get_metatype() == type_metatype::TYPE_PTR || has_pointer_use(data, q);
        if !pointer || ro.get_out().is_none_or(|sum| has_pointer_use(data, sum)) {
            return false;
        }
        any = true;
    }
    any
}

/// Is `x` a sum that subtracts one more pointer than it adds (`-beg - n`)?
/// Adding it to a pointer makes a difference of two pointers: a number.  A sum
/// that is itself a whole difference (`end - beg`) is a number already, and a
/// pointer plus it is an element's address.
fn subtracts_a_pointer(data: &Funcdata, x: VarnodeId, depth: usize) -> bool {
    pointer_balance(data, x, None, depth) < 0
}

/// The pointers `x` adds less the pointers it subtracts, as far as its terms
/// say; a term nothing shows is a pointer counts as a number.
fn pointer_balance(data: &Funcdata, x: VarnodeId, reader: Option<OpId>, depth: usize) -> i32 {
    let def = data.vbank().get(x).and_then(|v| v.get_def());
    let leaf = || {
        let typed = reader.is_some_and(|r| data.vn_type_read_facing(x, r).get_metatype() == type_metatype::TYPE_PTR);
        i32::from(typed || has_pointer_use(data, x))
    };
    let (Some(d), Some(o)) = (def, def.and_then(|d| data.obank().get(d))) else {
        return leaf();
    };
    let term = |i: int4| o.get_in(i).map_or(0, |v| pointer_balance(data, v, Some(d), depth.saturating_sub(1)));
    let minus_one = |i: int4| {
        o.get_in(i)
            .and_then(|c| data.vbank().get(c))
            .is_some_and(|c| c.is_constant() && sign_extend(c.get_offset(), c.get_size()) == -1)
    };
    match o.code() {
        _ if depth == 0 => leaf(),
        OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => 1,
        OpCode::CPUI_INT_2COMP => -term(0),
        OpCode::CPUI_INT_MULT if minus_one(1) => -term(0),
        OpCode::CPUI_INT_MULT if minus_one(0) => -term(1),
        OpCode::CPUI_INT_ADD => term(0) + term(1),
        OpCode::CPUI_INT_SUB => term(0) - term(1),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => term(0),
        _ => leaf(),
    }
}

/// The candidate negated by the pointer difference `op` is subtracted from a
/// pointer at the same elements, whose pointee, when it has one, says so.
fn difference_of(data: &Funcdata, op: OpId, ev: &mut Evidence) {
    let Some(neg) = data.obank().get(op).and_then(|o| o.get_out()) else { return };
    let Some(v) = data.vbank().get(neg) else { return };
    for r in v.descend_iter() {
        let Some(ro) = data.obank().get(r) else { continue };
        let other = ro.get_in(if ro.get_slot(neg) == 0 { 1 } else { 0 });
        if let Some(p) = other.and_then(|x| pointee_of(data, x, r)) {
            ev.pointees.push(p);
        }
    }
}

/// If `x` is an index, the element size it is scaled by and the literal offset
/// folded into it: `i * 4` is `(4, 0)`, `(long)i + 1` is `(1, 1)`.  `None` when
/// `x` could as well be the base.
fn index_scale(data: &Funcdata, x: VarnodeId, depth: usize) -> Option<(intb, intb)> {
    let v = data.vbank().get(x)?;
    if v.is_constant() {
        return None;
    }
    let Some(def) = v.get_def() else {
        return used_as_number(data, x).then_some((1, 0));
    };
    if is_counter(data, x) {
        return Some((1, 0));
    }
    let o = data.obank().get(def)?;
    let konst = |i: int4| -> Option<intb> {
        o.get_in(i)
            .and_then(|v| data.vbank().get(v))
            .filter(|v| v.is_constant())
            .map(|v| sign_extend(v.get_offset(), v.get_size()))
    };
    match o.code() {
        OpCode::CPUI_INT_MULT => {
            let (s, inner) = match (konst(1), konst(0)) {
                (Some(s), _) => (s, o.get_in(0)?),
                (None, Some(s)) => (s, o.get_in(1)?),
                _ => return None,
            };
            let (t, c) = inner_stride(data, inner);
            (s > 0).then_some((s * t, s * c))
        }
        OpCode::CPUI_INT_LEFT => {
            let s = konst(1)?;
            if !(0..6).contains(&s) {
                return None;
            }
            let (t, c) = inner_stride(data, o.get_in(0)?);
            Some(((1 << s) * t, (1 << s) * c))
        }
        OpCode::CPUI_INT_SEXT
        | OpCode::CPUI_INT_ZEXT
        | OpCode::CPUI_INT_RIGHT
        | OpCode::CPUI_INT_SRIGHT
        | OpCode::CPUI_INT_DIV
        | OpCode::CPUI_INT_REM => Some((1, 0)),
        // A small mask bounds an index; a wide one (`& ~0xf`) aligns a pointer.
        OpCode::CPUI_INT_AND => konst(1).or_else(|| konst(0)).filter(|&m| (0..0x10000).contains(&m)).map(|_| (1, 0)),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if depth > 0 => {
            let (inner, k) = if let Some(k) = konst(1) {
                (o.get_in(0)?, k)
            } else if o.code() == OpCode::CPUI_INT_ADD {
                (o.get_in(1)?, konst(0)?)
            } else {
                return None;
            };
            let k = if o.code() == OpCode::CPUI_INT_SUB { -k } else { k };
            let (s, k2) = index_scale(data, inner, depth - 1)?;
            Some((s, k + k2))
        }
        OpCode::CPUI_COPY | OpCode::CPUI_CAST if depth > 0 => index_scale(data, o.get_in(0)?, depth - 1),
        _ => used_as_number(data, x).then_some((1, 0)),
    }
}

/// `x` as `atom * t + c`, when `x` is itself scaled: `i * 2` is `(2, 0)` and
/// `i * 2 + 1` is `(2, 1)`.  An index `i * 2` scaled again by an 8-byte element
/// walks 16-byte records, and `(i * 2 + 1) * 8` is the second field of one.
fn inner_stride(data: &Funcdata, x: VarnodeId) -> (intb, intb) {
    let Some(o) = data.vbank().get(x).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
        return (1, 0);
    };
    let konst = |i: int4| -> Option<intb> {
        o.get_in(i)
            .and_then(|v| data.vbank().get(v))
            .filter(|v| v.is_constant())
            .map(|v| sign_extend(v.get_offset(), v.get_size()))
    };
    match o.code() {
        OpCode::CPUI_INT_MULT => match konst(1).or_else(|| konst(0)) {
            Some(t) if t > 1 => (t, 0),
            _ => (1, 0),
        },
        OpCode::CPUI_INT_LEFT => match konst(1) {
            Some(k) if (1..6).contains(&k) => (1 << k, 0),
            _ => (1, 0),
        },
        OpCode::CPUI_INT_ADD => {
            let (Some(c), Some(inner)) = (konst(1), o.get_in(0)) else { return (1, 0) };
            match inner_stride(data, inner) {
                (1, _) => (1, 0),
                (t, c2) => (t, c + c2),
            }
        }
        // `(long)(i * 2)`: the widening keeps the stride.
        OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_COPY | OpCode::CPUI_CAST => match o.get_in(0) {
            Some(inner) => inner_stride(data, inner),
            None => (1, 0),
        },
        _ => (1, 0),
    }
}

/// Is `x` a loop counter: a phi that starts at a small literal and is
/// otherwise only ever itself plus a literal?  `for (i = 0; ...; i++)` at -O0
/// keeps `i` in a frame slot, so the add that indexes with it has two 8-byte
/// operands and nothing else to say which is the base.
fn is_counter(data: &Funcdata, x: VarnodeId) -> bool {
    let through_copies = |mut v: VarnodeId| -> VarnodeId {
        for _ in 0..3 {
            match data.vbank().get(v).and_then(|w| w.get_def()).and_then(|d| data.obank().get(d)) {
                Some(o) if o.code() == OpCode::CPUI_COPY => match o.get_in(0) {
                    Some(src) => v = src,
                    None => break,
                },
                _ => break,
            }
        }
        v
    };
    let phi = through_copies(x);
    let Some(o) = data.vbank().get(phi).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
        return false;
    };
    if o.code() != OpCode::CPUI_MULTIEQUAL {
        return false;
    }
    let mut start = false;
    for k in 0..o.num_input() {
        let Some(input) = o.get_in(k).map(through_copies) else { return false };
        let Some(iv) = data.vbank().get(input) else { return false };
        if iv.is_constant() {
            if iv.get_offset() >= 0x10000 {
                return false;
            }
            start = true;
            continue;
        }
        let Some(step) = iv.get_def().and_then(|d| data.obank().get(d)) else { return false };
        let steps_self = matches!(step.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB)
            && step.get_in(1).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant())
            && step.get_in(0).map(through_copies) == Some(phi);
        if !steps_self {
            return false;
        }
    }
    start
}

/// Is `x` -- or a copy of it, or it plus a small literal (`b = buf; *b++`,
/// `buf[1]`) -- dereferenced, the base of pointer arithmetic, or passed where a
/// callee declares a pointer?  A
/// value used that way is an address, and cannot be the index of the add it is
/// in.  A literal that is itself the address of program data is the base, and
/// `x` its index.
fn has_pointer_use(data: &Funcdata, x: VarnodeId) -> bool {
    let mut seen = vec![x];
    let mut i = 0;
    while i < seen.len() {
        let cur = seen[i];
        i += 1;
        let Some(v) = data.vbank().get(cur) else { continue };
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            let slot = o.get_slot(cur);
            let follows = match o.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if slot == 1 => return true,
                OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB if slot == 0 => return true,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if slot > 0 => {
                    if crate::coreaction_infertypes::declared_input_type_local(data, op, slot).get_metatype()
                        == type_metatype::TYPE_PTR
                    {
                        return true;
                    }
                    false
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                OpCode::CPUI_INDIRECT => slot == 0,
                // A literal offset, not a table's address the value indexes.
                OpCode::CPUI_INT_ADD => o.get_in(1 - slot).and_then(|c| data.vbank().get(c)).is_some_and(|c| {
                    c.is_constant()
                        && sign_extend(c.get_offset(), c.get_size()).unsigned_abs() < 0x10000
                        && !crate::kuna_globalref::in_ranges(&data.get_arch().elem_ptr_ranges, c.get_offset())
                }),
                _ => false,
            };
            if let Some(out) = o.get_out().filter(|out| follows && !seen.contains(out)) {
                if seen.len() >= MAX_COPIES {
                    return false;
                }
                seen.push(out);
            }
        }
    }
    false
}

/// Does the program read `x` as a number somewhere -- multiply, divide or shift
/// it, or order it against a non-zero literal?  Such a value is not the base of
/// the add it also appears in.  A mask is not such a use: `p & 7` is how a
/// program tests a pointer's alignment; nor is the right-hand side of a
/// difference of two pointers.
fn used_as_number(data: &Funcdata, x: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(x) else { return false };
    v.descend_iter().any(|op| {
        let Some(o) = data.obank().get(op) else { return false };
        match o.code() {
            OpCode::CPUI_INT_MULT => !is_pointer_difference(data, op),
            OpCode::CPUI_INT_DIV
            | OpCode::CPUI_INT_SDIV
            | OpCode::CPUI_INT_REM
            | OpCode::CPUI_INT_SREM
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT => true,
            // Ordered against a literal other than zero: a count, not an address.
            OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL => (0..2).any(|i| {
                o.get_in(i)
                    .filter(|&c| c != x)
                    .and_then(|c| data.vbank().get(c))
                    .is_some_and(|c| c.is_constant() && c.get_offset() != 0 && c.get_offset() < 0x10000)
            }),
            _ => false,
        }
    })
}

/// The element type the evidence commits to, or `None` (a refusal it recorded).
fn element_type(data: &Funcdata, ev: &mut Evidence) -> Option<Rc<Datatype>> {
    let w = ev.width?;
    let arch = data.get_arch();
    let tlst = arch.types()?;
    if ev.float_returns > 0 {
        ev.firm = true;
        return tlst.get_base(w, type_metatype::TYPE_FLOAT).ok();
    }
    let ptrsize = arch.manage().get_default_data_space()?.get_addr_size() as int4;
    // What another pointer at this object says the element is.  An integer of
    // the element's width agrees; a pointer is a pointer element, whose type it
    // names when every such pointee names the same one; anything else -- a
    // record, a float, another width -- is not this array.
    let mut named: Option<Rc<Datatype>> = None;
    let mut named_agree = true;
    let mut declared_int: Option<Rc<Datatype>> = None;
    let mut declared_agree = true;
    // (kuna `vftableshape`) An object's vftable pointer is its first word, and
    // says nothing about the words behind it.
    let of_object = crate::kuna_vftabletype::points_at_table;
    for t in ev.elem_types.iter().filter(|t| !of_object(t)) {
        match &named {
            None => named = Some(Rc::clone(t)),
            Some(n) if n.type_order(t).map(|o| o == 0).unwrap_or(false) => {}
            Some(_) => named_agree = false,
        }
    }
    let pointees = std::mem::take(&mut ev.pointees);
    for p in &pointees {
        if p.get_size() != w {
            ev.refuse("other-pointee");
            return None;
        }
        match p.get_metatype() {
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN => {
                if p.get_metatype() != type_metatype::TYPE_UNKNOWN {
                    if w == ptrsize {
                        ev.number += 1;
                    }
                    match &declared_int {
                        None => declared_int = Some(Rc::clone(p)),
                        Some(d) if d.type_order(p).map(|o| o == 0).unwrap_or(false) => {}
                        Some(_) => declared_agree = false,
                    }
                }
            }
            type_metatype::TYPE_PTR if w == ptrsize => {
                ev.address += 1;
                match &named {
                    _ if of_object(p) => {}
                    None => named = Some(Rc::clone(p)),
                    Some(n) if n.type_order(p).map(|o| o == 0).unwrap_or(false) => {}
                    Some(_) => named_agree = false,
                }
            }
            _ => {
                ev.refuse("other-pointee");
                return None;
            }
        }
    }
    // An element as wide as a pointer is a pointer or a number, and only its
    // uses say which: both, or neither, declines.
    if w == ptrsize {
        match (ev.address > 0, ev.number > 0) {
            // A pointer element is committed only to a pointee something else
            // names: `void **` would say less than a caller's `char **` argv,
            // which `calleevote` states on a later decompile.
            (true, false) => {
                if let Some(n) = named.filter(|_| named_agree) {
                    ev.firm = true;
                    return Some(n);
                }
                ev.refuse("pointer-unnamed");
                return None;
            }
            (false, true) => {}
            (true, true) => {
                ev.refuse("pointer-or-number");
                return None;
            }
            (false, false) => {
                ev.refuse("elem-unknown");
                return None;
            }
        }
    } else if ev.address > 0 {
        ev.refuse("narrow-address");
        return None;
    }
    // A callee that declares the element (`strftime`'s `char *`) says what its
    // sign is; the loads only guess.
    if let Some(d) = declared_int.filter(|_| declared_agree) {
        ev.firm = true;
        return Some(d);
    }
    let (signed, firm) = element_signed(w, ev);
    ev.firm = firm;
    let meta = if signed { type_metatype::TYPE_INT } else { type_metatype::TYPE_UINT };
    tlst.get_base(w, meta).ok()
}

/// Is the `w`-byte integer element signed, and is that fixed?  Only where
/// something says so.  The function's recovered return type comes first, since
/// callers read it; then how the program extends, orders, shifts or divides a
/// loaded element, when every such use agrees; a byte compared against a
/// character is the plain `char`.  Without any of that the element takes the
/// sign of the values the program stores into it, when they agree (the store
/// writes the same bits either way, so that is only a tie-break), else the
/// type the load has without this rule -- its readers' fold -- and a wider
/// element nothing votes for is unsigned, which is how an undefined word
/// prints.  Such a default is not evidence, and a batch lets a function whose
/// sign rests on evidence decide a table's sign over it -- unless the function
/// returns the element: its sign is then what its callers read.
fn element_signed(w: int4, ev: &Evidence) -> (bool, bool) {
    let one = |s: u32, u: u32| -> Option<bool> {
        match (s > 0, u > 0) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        }
    };
    if let Some(signed) = one(ev.ret_signed, ev.ret_unsigned) {
        return (signed, true);
    }
    if w == 1 {
        if ev.charlit > 0 {
            return (true, true);
        }
        return match one(ev.signed, ev.unsigned) {
            Some(signed) => (signed, true),
            None => (true, ev.returned > 0),
        };
    }
    match one(ev.signed, ev.unsigned) {
        Some(signed) => (signed, true),
        None => (
            one(ev.stored_signed, ev.stored_unsigned).or(one(ev.own_signed, ev.own_unsigned)).unwrap_or(false),
            ev.returned > 0,
        ),
    }
}

/// What a function decompiled before its callers states about the pointers
/// this rule gave it: the storage of every parameter, and whether the value it
/// returns, is an element pointer or is handed on to one.  Such a `char *`
/// says the bytes are indexed, never that they end at a zero byte, so a
/// caller's constant that reaches one prints as the address it is
/// ([`reaches_element_pointer`]), not as a string literal cut off at the first
/// zero byte of a table the callee reads `n` bytes of.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stated {
    pub params: Vec<(Address, int4)>,
    pub ret: bool,
}

/// How many Varnodes [`element_derived`] visits before it gives up and leaves
/// the constant the spelling the fold's type gives it.
const FAMILY_CAP: usize = 64;

/// State for the callers decompiled after it what `data`, entered at `entry`,
/// gave element pointers ([`Stated`]).
pub fn state(arch: &mut crate::architecture::Architecture, entry: &Address, data: &Funcdata) {
    if !arch.elem_ptr {
        return;
    }
    let Some(key) = entry.get_space().map(|sp| (sp.get_index(), entry.get_offset())) else { return };
    let proto = data.get_func_proto();
    let mut st = Stated::default();
    for i in 0..proto.num_params() {
        let Some(param) = proto.get_param(i) else { continue };
        let (addr, size) = (param.get_address(), param.get_size());
        if addr.is_invalid() || size <= 0 {
            continue;
        }
        if data.find_varnode_input(size, &addr).is_some_and(|vn| element_derived(data, vn)) {
            st.params.push((addr, size));
        }
    }
    st.ret = crate::kuna_structsynth::returned_values(data).into_iter().any(|vn| element_derived(data, vn));
    if st == Stated::default() {
        arch.kuna_elemptr.stated.remove(&key);
    } else {
        arch.kuna_elemptr.stated.insert(key, Rc::new(st));
    }
}

/// What the function keyed `k` stated for its callers ([`state`]).
pub(crate) fn statement(arch: &crate::architecture::Architecture, k: (int4, uintb)) -> Option<Rc<Stated>> {
    arch.kuna_elemptr.stated.get(&k).cloned()
}

/// Put back `stated`, what the function keyed `k` stated for its callers, as
/// [`state`] does, for a round that drops a redo
/// (`kuna_protoorder::Statements::restore`).
pub(crate) fn restore(arch: &mut crate::architecture::Architecture, k: (int4, uintb), stated: Option<Rc<Stated>>) {
    match stated {
        Some(s) => {
            arch.kuna_elemptr.stated.insert(k, s);
        }
        None => {
            arch.kuna_elemptr.stated.remove(&k);
        }
    }
}

/// (printer) Does the constant `vn` reach, through copies, a pointer this rule
/// gave its type?  A `char *` constant then prints as its address: the reader
/// indexes the bytes and may read past a zero byte a literal would end at.
pub fn reaches_element_pointer(data: &Funcdata, vn: VarnodeId) -> bool {
    if !data.get_arch().elem_ptr {
        return false;
    }
    let why = element_source(data, vn);
    if let (Some(why), true) = (why, trace_on()) {
        let at = data.vbank().get(vn).map(|v| v.get_offset()).unwrap_or(0);
        eprintln!("[elemptr] fn={:#x} constant {at:#x} prints as its address: {why}", data.get_address().get_offset());
    }
    why.is_some()
}

/// Does the pointer type of `start` and the values it is copied to or merged
/// with come from this rule alone?  It does when one of them is a pointer the
/// rule typed -- an element pointer of this function other than a table
/// constant, a global it typed, a callee's parameter or return a callee
/// stated ([`Stated`]) -- and none of them is also typed without it: read or
/// written through directly a byte at a time, passed where a declared
/// prototype takes a character pointer, or read as a C string
/// ([`reads_to_a_zero`]).  A table constant the rule typed
/// prints by [`literal_index_bound`]'s rule, and a family too large to walk
/// keeps whatever the fold gave it.
fn element_derived(data: &Funcdata, start: VarnodeId) -> bool {
    element_source(data, start).is_some()
}

/// [`element_derived`], naming the source it found.
fn element_source(data: &Funcdata, start: VarnodeId) -> Option<&'static str> {
    let mut work = vec![start];
    let mut seen: FxHashSet<VarnodeId> = FxHashSet::default();
    let mut elem: Option<&'static str> = None;
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > FAMILY_CAP {
            return None;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        if data.kuna_elemptr_typed(v) && !node.is_constant() {
            elem = elem.or(Some("typed"));
        }
        if in_data(data, v).is_some_and(|a| held_typed(data, a)) {
            elem = elem.or(Some("held"));
        }
        if let Some((d, o)) = node.get_def().and_then(|d| Some((d, data.obank().get(d)?))) {
            match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => {
                    work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)));
                }
                OpCode::CPUI_INDIRECT => work.extend(o.get_in(0)),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    if callee_stated(data, d).is_some_and(|st| st.ret) {
                        elem = elem.or(Some("ret"));
                    }
                }
                _ => {}
            }
        }
        for op in node.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => work.extend(o.get_out()),
                OpCode::CPUI_INDIRECT if o.get_in(0) == Some(v) => work.extend(o.get_out()),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    for slot in (1..o.num_input()).filter(|&slot| o.get_in(slot) == Some(v)) {
                        if stated_param(data, op, slot) {
                            elem = elem.or(Some("param"));
                        } else if declared_char_pointer(data, op, slot) {
                            return None;
                        }
                    }
                }
                OpCode::CPUI_LOAD if o.get_in(1) == Some(v) => {
                    if o.get_out().and_then(|x| data.vbank().get(x)).is_some_and(|x| x.get_size() == 1) {
                        return None;
                    }
                }
                OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
                    if reads_to_a_zero(data, op, 2) {
                        return None;
                    }
                }
                OpCode::CPUI_STORE if o.get_in(1) == Some(v) => {
                    if o.get_in(2).and_then(|x| data.vbank().get(x)).is_some_and(|x| x.get_size() == 1) {
                        return None;
                    }
                }
                OpCode::CPUI_STORE if o.get_in(2) == Some(v) => {
                    if stored_global(data, o).is_some_and(|a| held_typed(data, a)) {
                        elem = elem.or(Some("store"));
                    }
                }
                _ => {}
            }
        }
    }
    elem
}

/// Does the pointer arithmetic `op` lead, through at most `depth` more steps
/// of it, to a byte the program reads as a character of a C string
/// ([`string_character`])?
fn reads_to_a_zero(data: &Funcdata, op: OpId, depth: usize) -> bool {
    let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else { return false };
    let Some(node) = data.vbank().get(out) else { return false };
    node.descend_iter().any(|u| {
        let Some(o) = data.obank().get(u) else { return false };
        match o.code() {
            OpCode::CPUI_LOAD if o.get_in(1) == Some(out) => o
                .get_out()
                .is_some_and(|x| data.vbank().get(x).is_some_and(|v| v.get_size() == 1) && string_character(data, x)),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_COPY | OpCode::CPUI_CAST
                if depth > 0 =>
            {
                reads_to_a_zero(data, u, depth - 1)
            }
            _ => false,
        }
    })
}

/// How far a character is followed through the ops that keep it one
/// (extensions, copies, merges, a constant added or masked).
const CHAR_DEPTH: usize = 4;

/// Is the loaded byte `x` a character of a C string: compared equal or
/// unequal with zero, or with another loaded byte that is -- the reader stops
/// at the zero byte (`c_strcasecmp` tests only its first string's byte for
/// zero, and stops at the second's where the two differ)?
fn string_character(data: &Funcdata, x: VarnodeId) -> bool {
    let mut others = Vec::new();
    if char_compares(data, x, CHAR_DEPTH, &mut others) {
        return true;
    }
    others.into_iter().any(|o| loaded_byte(data, o, CHAR_DEPTH).is_some_and(|b| b != x && char_compares(data, b, CHAR_DEPTH, &mut Vec::new())))
}

/// Is the character `x` compared with zero?  Every other value it is compared
/// equal or unequal with is gathered in `others`.
fn char_compares(data: &Funcdata, x: VarnodeId, depth: usize, others: &mut Vec<VarnodeId>) -> bool {
    let Some(node) = data.vbank().get(x) else { return false };
    let mut zero = false;
    for u in node.descend_iter() {
        let Some(o) = data.obank().get(u) else { continue };
        match o.code() {
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                for i in 0..2 {
                    let Some(c) = o.get_in(i).filter(|&c| c != x) else { continue };
                    match data.vbank().get(c) {
                        Some(v) if v.is_constant() => zero |= v.get_offset() == 0,
                        Some(_) => others.push(c),
                        None => {}
                    }
                }
            }
            OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_AND
                if depth > 0 && keeps_a_character(data, o, x) =>
            {
                if let Some(y) = o.get_out() {
                    zero |= char_compares(data, y, depth - 1, others);
                }
            }
            _ => {}
        }
    }
    zero
}

/// Does `o`, reading the character `x`, produce the same character: an
/// extension, copy or merge, or `x` with a constant added or masked?
fn keeps_a_character(data: &Funcdata, o: &crate::op::PcodeOp, x: VarnodeId) -> bool {
    match o.code() {
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_AND => (0..2).any(|i| {
            o.get_in(i) != Some(x) && o.get_in(i).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant())
        }),
        _ => true,
    }
}

/// The byte a `LOAD` produced that `v` is, through the ops that keep a
/// character.
fn loaded_byte(data: &Funcdata, v: VarnodeId, depth: usize) -> Option<VarnodeId> {
    let node = data.vbank().get(v)?;
    let o = data.obank().get(node.get_def()?)?;
    match o.code() {
        OpCode::CPUI_LOAD => (node.get_size() == 1).then_some(v),
        OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_COPY | OpCode::CPUI_CAST if depth > 0 => {
            loaded_byte(data, o.get_in(0)?, depth - 1)
        }
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_AND if depth > 0 => {
            let i = (0..2).find(|&i| o.get_in(i).and_then(|c| data.vbank().get(c)).is_some_and(|c| !c.is_constant()))?;
            loaded_byte(data, o.get_in(i)?, depth - 1)
        }
        OpCode::CPUI_MULTIEQUAL if depth > 0 => {
            (0..o.num_input()).find_map(|i| loaded_byte(data, o.get_in(i)?, depth - 1))
        }
        _ => None,
    }
}

/// Is argument `slot` of the call `op` a character pointer a declared
/// prototype takes?
fn declared_char_pointer(data: &Funcdata, op: OpId, slot: int4) -> bool {
    let Some(i) = data.get_call_specs_index(op) else { return false };
    let proto = data.get_call_specs(i).proto();
    if !proto.is_input_locked() {
        return false;
    }
    proto
        .get_param(slot - 1)
        .and_then(|p| p.get_type())
        .and_then(|t| t.get_ptr_to())
        .is_some_and(|p| p.is_char_print())
}

/// What the callee of the call `op` stated, when it did.
fn callee_stated(data: &Funcdata, op: OpId) -> Option<&Stated> {
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    data.kuna_elemptr_stated(fc.get_entry_address())
}

/// Is argument `slot` of the call `op` a parameter its callee stated?
fn stated_param(data: &Funcdata, op: OpId, slot: int4) -> bool {
    let Some(st) = callee_stated(data, op) else { return false };
    let Some(i) = data.get_call_specs_index(op) else { return false };
    let storage = data.get_call_specs(i).final_input_storage();
    storage.get((slot - 1) as usize).is_some_and(|(a, s)| st.params.iter().any(|(pa, ps)| pa == a && ps == s))
}

/// The global a `STORE` writes, when its address is a constant one.
fn stored_global(data: &Funcdata, o: &crate::op::PcodeOp) -> Option<u64> {
    let a = data.vbank().get(o.get_in(1)?)?;
    if a.is_constant() {
        return Some(a.get_offset());
    }
    let def = data.obank().get(a.get_def()?)?;
    if def.code() != OpCode::CPUI_PTRSUB {
        return None;
    }
    data.vbank().get(def.get_in(1)?).filter(|c| c.is_constant()).map(|c| c.get_offset())
}

/// Did this function type the global at `a` an element pointer?
fn held_typed(data: &Funcdata, a: u64) -> bool {
    matches!(data.kuna_elemptr_verdict(Obj::Held(a)), Some(GlobalVerdict::Typed { .. }))
}

/// (printer) When the constant `vn` is the base of the `PTRADD` `op` indexed
/// by a computed value, and this rule typed it: `Some` of the largest index it
/// can take, `None` inside when nothing bounds it.  The outer `None` means `vn`
/// is not such a base.
pub fn literal_index_bound(data: &Funcdata, op: OpId, vn: VarnodeId) -> Option<Option<uintb>> {
    let o = data.obank().get(op)?;
    if o.code() != OpCode::CPUI_PTRADD || o.get_in(0) != Some(vn) {
        return None;
    }
    // Only a table this rule typed: a character-array constant another pass
    // recovered keeps the spelling it had.
    if !data.kuna_elemptr_typed_constant(data.vbank().get(vn)?.get_offset()) {
        return None;
    }
    let idx = o.get_in(1)?;
    if data.vbank().get(idx)?.is_constant() {
        return None;
    }
    Some(index_bound(data, idx, INDEX_DEPTH))
}

/// The largest value the index `x` can hold, when its definition says: a
/// zero-extended narrower value, a mask, an unsigned remainder.
fn index_bound(data: &Funcdata, x: VarnodeId, depth: usize) -> Option<uintb> {
    let o = data.vbank().get(x)?.get_def().and_then(|d| data.obank().get(d))?;
    let konst = |i: int4| -> Option<uintb> {
        o.get_in(i).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant()).map(|v| v.get_offset())
    };
    match o.code() {
        OpCode::CPUI_INT_ZEXT => {
            let s = data.vbank().get(o.get_in(0)?)?.get_size();
            (s < 8).then(|| (1u64 << (8 * s as u32)) - 1)
        }
        OpCode::CPUI_INT_AND => konst(1).or_else(|| konst(0)),
        OpCode::CPUI_INT_REM => konst(1).filter(|&m| m > 0).map(|m| m - 1),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST if depth > 0 => index_bound(data, o.get_in(0)?, depth - 1),
        _ => None,
    }
}

/// What a verdict is about: the pointer a global holds (`dat_5068`, typed
/// `char *`), or the table at a constant address (`dat_5020[v7]`, declared
/// `unsigned char dat_5020[]`).  Both end up as one declaration in a project's
/// header, which every function's body is compiled against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Obj {
    Held(u64),
    Table(u64),
}

/// What one function's walks said about one global or table.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum GlobalVerdict {
    /// An array of `elem` (spelled by [`elem_key`]) read at `signed`, for an
    /// integer element: a body reading the element at the other sign computes
    /// another value.  `firm` when evidence decided the sign, not the default.
    Typed { elem: String, signed: Option<bool>, firm: bool },
    /// The fold already gives the global this pointee (a callee's `char *`, a
    /// libc `FILE *`): evidence for the element, but the rule typed nothing
    /// here, so the function is never blocked or decided again.
    Claimed { elem: String, signed: Option<bool> },
    /// Not an array this function agrees with: another width, a record, a
    /// number.
    Refused,
    /// The function typed the object and also claims or refuses it otherwise:
    /// its own body reads it two ways, so every function that typed it is
    /// blocked, this one included.
    Conflict,
    /// The function names the object's own storage as a scalar -- a table's
    /// first element read or written by its name -- and that name cannot also
    /// be the array: every function that typed it is blocked.
    Scalar,
}

/// The element type `e` as a verdict compares it: its shape (width and kind,
/// and a pointer's pointee) and, for an integer, its sign.
pub fn elem_key(e: &Datatype) -> (String, Option<bool>) {
    fn shape(e: &Datatype) -> String {
        match e.get_ptr_to() {
            Some(p) if e.get_metatype() == type_metatype::TYPE_PTR => format!("*{}", shape(&p)),
            _ => format!("{}:{:?}:{}", e.get_size(), e.get_metatype(), e.get_name()),
        }
    }
    match e.get_metatype() {
        type_metatype::TYPE_INT => (format!("{}:int", e.get_size()), Some(true)),
        type_metatype::TYPE_UINT => (format!("{}:int", e.get_size()), Some(false)),
        _ => (shape(e), None),
    }
}

impl GlobalVerdict {
    /// Two verdicts of one function: the same array, or a disagreement -- a
    /// `Conflict` where the function typed it, a refusal otherwise.
    pub fn merge(self, other: GlobalVerdict) -> GlobalVerdict {
        use GlobalVerdict::{Claimed, Conflict, Refused, Scalar, Typed};
        match (self, other) {
            (Scalar, _) | (_, Scalar) => Scalar,
            (Typed { elem: a, signed: sa, firm: fa }, Typed { elem: b, signed: sb, firm: fb }) if a == b && sa == sb => {
                Typed { elem: a, signed: sa, firm: fa || fb }
            }
            (Typed { elem: a, signed: sa, .. }, Claimed { elem: b, signed: sb })
            | (Claimed { elem: b, signed: sb }, Typed { elem: a, signed: sa, .. })
                if a == b && sa == sb =>
            {
                Typed { elem: a, signed: sa, firm: true }
            }
            (Claimed { elem: a, signed: sa }, Claimed { elem: b, signed: sb }) if a == b && sa == sb => {
                Claimed { elem: a, signed: sa }
            }
            (Typed { .. } | Conflict, _) | (_, Typed { .. } | Conflict) => Conflict,
            _ => Refused,
        }
    }
}

/// (kuna `elemptr`) The batch's record of what every function said about every
/// global and table, and the ones each function must not type.  A global is
/// typed only where every function of the batch that holds it agrees -- on the
/// element, sign included; a function that holds it untyped agrees only when
/// nothing it prints depends on the pointee (see [`held_uses_are_neutral`]).
/// A table is typed only where every function that types it types the same
/// element and no function names its first element directly (a function that
/// reads it through its address another way prints its own cast, and compiles
/// against any declaration).  The functions that typed an object another
/// function disagrees about are decompiled again with it blocked.
#[derive(Debug, Default)]
pub struct Ledger {
    /// A batch is running and recording.
    pub recording: bool,
    /// Several functions are decompiled with no batch to agree on globals and
    /// tables, so none of them types one.
    no_objects: bool,
    /// What each function decompiled so far stated for its callers
    /// ([`state`]), by entry.
    stated: FxHashMap<(int4, uintb), Rc<Stated>>,
    verdicts: BTreeMap<Obj, BTreeMap<u64, GlobalVerdict>>,
    blocked: BTreeMap<u64, Rc<BTreeSet<Obj>>>,
    adopt: BTreeMap<u64, Rc<Signs>>,
    /// The integer elements evidence has settled so far: a function decompiled
    /// after that reads them at that sign where its own is only the default, so
    /// it is not decompiled twice.
    settled: Rc<Signs>,
    /// Objects some function of the batch has already disagreed about: every
    /// function decompiled after that leaves them alone, so only the ones
    /// decompiled before it are decided again.
    disputed: BTreeSet<Obj>,
}

/// Start a batch: forget the previous one, and record while the option is on.
/// `objects` says whether its functions may type globals and tables: a batch
/// that decides them together (the callee-first driver, or a single
/// function), not one whose functions are decompiled as if alone.
pub fn start(arch: &mut crate::architecture::Architecture, objects: bool) {
    arch.kuna_elemptr = Ledger { recording: arch.elem_ptr, no_objects: !objects, ..Ledger::default() };
}

/// Decompile what follows with no batch: several functions, each typing
/// only its own parameters and call returns -- a `--jobs` worker, which sees
/// a share of the functions, and a streamed export, which writes each one as
/// it lands.
pub fn without_objects(arch: &mut crate::architecture::Architecture) {
    arch.kuna_elemptr = Ledger { no_objects: true, ..Ledger::default() };
}

/// End a batch's recording; the blocked sets stay for any later redo.
pub fn stop(arch: &mut crate::architecture::Architecture) {
    arch.kuna_elemptr.recording = false;
}

/// Hand a function the objects it must not type.
pub fn seed(arch: &crate::architecture::Architecture, data: &mut Funcdata) {
    if !arch.elem_ptr {
        return;
    }
    let ledger = &arch.kuna_elemptr;
    data.kuna_set_elemptr_objects(!ledger.no_objects);
    if !ledger.stated.is_empty() {
        let own = data.get_address().get_offset();
        let entries: Vec<Address> = (0..data.num_calls())
            .map(|i| data.get_call_specs(i).get_entry_address().clone())
            .filter(|e| !e.is_invalid() && e.get_offset() != own)
            .collect();
        for e in entries {
            if let Some(st) = e.get_space().and_then(|sp| ledger.stated.get(&(sp.get_index(), e.get_offset()))) {
                data.kuna_set_elemptr_stated(&e, Rc::clone(st));
            }
        }
    }
    let me = data.get_address().get_offset();
    let settled = (!ledger.settled.is_empty()).then(|| Rc::clone(&ledger.settled));
    data.kuna_set_elemptr_adopt(ledger.adopt.get(&me).cloned(), settled);
    let own = ledger.blocked.get(&me);
    if ledger.disputed.is_empty() {
        if let Some(b) = own {
            data.kuna_set_elemptr_blocked(Some(Rc::clone(b)));
        }
        return;
    }
    let mut all = ledger.disputed.clone();
    if let Some(b) = own {
        all.extend(b.iter().copied());
    }
    data.kuna_set_elemptr_blocked(Some(Rc::new(all)));
}

/// File what a decompiled function said about each object, replacing what an
/// earlier decompile of the same function said.
pub fn record(arch: &mut crate::architecture::Architecture, data: &Funcdata) {
    if !arch.kuna_elemptr.recording {
        return;
    }
    arch.kuna_elemptr.file(data.get_address().get_offset(), data.kuna_elemptr_verdicts());
}

/// The functions to decompile again: every one that typed an object some other
/// function disagrees about, with that object now blocked for it.
pub fn disagreements(arch: &mut crate::architecture::Architecture) -> BTreeSet<u64> {
    let redo = arch.kuna_elemptr.disagreements();
    if trace_on() {
        eprintln!("[elemptr] batch disagreements: {} functions to redo", redo.len());
    }
    redo
}

/// Element signs by object: the element's shape (see [`elem_key`]) and whether
/// it is signed.
pub type Signs = BTreeMap<Obj, (String, bool)>;

/// What the batch decides about one object from what each function said.
#[derive(Debug, Default, PartialEq, Eq)]
struct Decision {
    /// The functions that must not type it.
    block: Vec<u64>,
    /// The functions that read it at this element and sign instead of their
    /// default.
    adopt: Vec<(u64, String, bool)>,
    /// The integer element evidence settled, when exactly one did.
    settled: Option<(String, bool)>,
}

/// Does what the functions in `per` said about `obj` block everyone who typed
/// it, whatever the types?  A scalar use of the name does, and so, for a
/// global, does a refusal.
fn conflicted(obj: Obj, per: &BTreeMap<u64, GlobalVerdict>) -> bool {
    per.values().any(|x| {
        matches!(x, GlobalVerdict::Scalar | GlobalVerdict::Conflict)
            || (matches!(obj, Obj::Held(_)) && *x == GlobalVerdict::Refused)
    })
}

/// Decide `obj` from the verdicts `per`.  Two elements decided by evidence
/// that differ block every function that typed one, and so does a scalar use
/// of the name, a function at odds with itself and, for a global, a refusal
/// beside a type.  A claimed pointee is evidence like any other, but a
/// function that only claimed the object typed nothing and is left alone.  A
/// function whose sign was only the default takes the sign evidence decided,
/// or the one most defaults chose (unsigned on a tie) when nothing decided it;
/// a function whose element has another shape is blocked.
fn decide_object(obj: Obj, per: &BTreeMap<u64, GlobalVerdict>) -> Decision {
    let typed: Vec<(u64, &str, Option<bool>, bool)> = per
        .iter()
        .filter_map(|(&f, v)| match v {
            GlobalVerdict::Typed { elem, signed, firm } => Some((f, elem.as_str(), *signed, *firm)),
            _ => None,
        })
        .collect();
    let at_odds: Vec<u64> = per.iter().filter(|(_, v)| **v == GlobalVerdict::Conflict).map(|(&f, _)| f).collect();
    let all = || Decision { block: typed.iter().map(|t| t.0).chain(at_odds.iter().copied()).collect(), ..Decision::default() };
    if typed.is_empty() && at_odds.is_empty() {
        return Decision::default();
    }
    if conflicted(obj, per) {
        return all();
    }
    let claimed = per.values().filter_map(|v| match v {
        GlobalVerdict::Claimed { elem, signed } => Some((elem.as_str(), *signed)),
        _ => None,
    });
    let firm: BTreeSet<(&str, Option<bool>)> =
        typed.iter().filter(|t| t.3).map(|t| (t.1, t.2)).chain(claimed).collect();
    let settled = match firm.first() {
        Some(&(elem, Some(signed))) if firm.len() == 1 => Some((elem.to_string(), signed)),
        _ => None,
    };
    let decided = match firm.len() {
        0 => {
            let shapes: BTreeSet<&str> = typed.iter().map(|t| t.1).collect();
            if shapes.len() > 1 {
                return all();
            }
            let signed = typed.iter().filter(|t| t.2 == Some(true)).count();
            let unsigned = typed.iter().filter(|t| t.2 == Some(false)).count();
            (typed[0].1, typed[0].2.map(|_| signed > unsigned))
        }
        1 => firm.first().copied().unwrap_or_default(),
        _ => return all(),
    };
    let mut d = Decision { settled, ..Decision::default() };
    for &(f, elem, signed, firm) in &typed {
        if (elem, signed) == decided {
            continue;
        }
        match decided.1 {
            Some(s) if !firm && elem == decided.0 => d.adopt.push((f, elem.to_string(), s)),
            _ => d.block.push(f),
        }
    }
    d
}

impl Ledger {
    /// Replace what the function entered at `me` said about every object.
    pub(crate) fn file(&mut self, me: u64, said: BTreeMap<Obj, GlobalVerdict>) {
        for per in self.verdicts.values_mut() {
            per.remove(&me);
        }
        for (g, v) in said {
            let per = self.verdicts.entry(g).or_default();
            per.insert(me, v);
            // A function decompiled after a dispute leaves the object alone;
            // only a dispute that blocks everyone who typed it is one.
            let typed = per.values().filter(|x| matches!(x, GlobalVerdict::Typed { .. } | GlobalVerdict::Conflict)).count();
            let d = decide_object(g, per);
            if conflicted(g, per) || (typed > 0 && d.block.len() == typed) {
                self.disputed.insert(g);
            }
            match d.settled {
                Some(s) => {
                    if self.settled.get(&g) != Some(&s) {
                        Rc::make_mut(&mut self.settled).insert(g, s);
                    }
                }
                None => {
                    if self.settled.contains_key(&g) {
                        Rc::make_mut(&mut self.settled).remove(&g);
                    }
                }
            }
        }
    }

    /// Block every disagreed object for the functions that typed it, hand the
    /// batch's sign to the functions that defaulted to another, and return the
    /// functions whose blocked or adopted set grew.
    pub(crate) fn disagreements(&mut self) -> BTreeSet<u64> {
        let mut redo = BTreeSet::new();
        for (&g, per) in &self.verdicts {
            let d = decide_object(g, per);
            if trace_on() && !d.block.is_empty() {
                eprintln!("[elemptr] block {:?} for {:x?}: {:?}", g, d.block, per);
            }
            for (f, shape, signed) in d.adopt {
                let entry = self.adopt.entry(f).or_default();
                let want = (shape, signed);
                if entry.get(&g) != Some(&want) {
                    Rc::make_mut(entry).insert(g, want);
                    redo.insert(f);
                }
            }
            for f in d.block {
                let entry = self.blocked.entry(f).or_default();
                if !entry.contains(&g) {
                    Rc::make_mut(entry).insert(g);
                    redo.insert(f);
                }
            }
        }
        redo
    }

    /// The sign the function entered at `me` adopts for `obj`.
    #[cfg(test)]
    pub(crate) fn adopted(&self, me: u64, obj: Obj) -> Option<bool> {
        self.adopt.get(&me).and_then(|a| a.get(&obj).map(|x| x.1))
    }

    /// The sign evidence has settled for `obj` so far.
    #[cfg(test)]
    pub(crate) fn settled(&self, obj: Obj) -> Option<bool> {
        self.settled.get(&obj).map(|x| x.1)
    }

    /// Is `obj` blocked for the function entered at `me`?
    #[cfg(test)]
    pub(crate) fn is_blocked(&self, me: u64, obj: Obj) -> bool {
        self.blocked.get(&me).is_some_and(|b| b.contains(&obj))
    }
}

fn sign_extend(v: uintb, size: int4) -> intb {
    if size >= 8 {
        return v as intb;
    }
    let bits = (size * 8) as u32;
    let shift = 64 - bits;
    ((v << shift) as intb) >> shift
}

#[cfg(test)]
#[path = "kuna_elemptr/tests.rs"]
mod tests;
