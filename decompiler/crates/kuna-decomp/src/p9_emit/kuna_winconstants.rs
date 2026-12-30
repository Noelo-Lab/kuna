//! (kuna `wintypes constants`) The Windows SDK's names for the constants a PE
//! hands the Windows API and compares its results with.
//!
//! `OpenProcess(0x410,0,pid)` prints as
//! `OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,FALSE,pid)` and
//! `GetLastError() == 0xb7` as `GetLastError() == ERROR_ALREADY_EXISTS`. The
//! Windows metadata ties a slot to the set of values it takes: a parameter or
//! result declared as an enum (`PROCESS_ACCESS_RIGHTS`) or associated with one,
//! and a typedef whose constants the metadata types (`BOOL`'s `FALSE`,
//! `HKEY`'s `HKEY_CURRENT_USER`). The table that says so is
//! `kuna_analysis::protos::kuna_wintypes`'s `enums.z`, read through
//! [`Lookup`].
//!
//! A constant is named only in a slot so tied:
//! - an argument of a call to an import the load declared from the table, at
//!   the parameter's position, when the declaration has as many parameters as
//!   the table's line;
//! - a value `==` or `!=` the result of such a call, read directly or through
//!   one cast;
//! - a value stored to, `==`, `!=` or `&` a member of a record of the table
//!   (`mbi.State == MEM_COMMIT`, `wc.style = CS_HREDRAW | CS_VREDRAW`), read
//!   or written whole: in a local record, or through a pointer to one.
//!
//! A comparison takes an exact name only, so no `|` stands beside an `==`.
//! A result or member read in part keeps its number.
//!
//! A value is named by the member it equals, or, for a flags enum only, by the
//! OR of the largest members inside it when those are disjoint and cover every
//! bit: `0x24` of `MESSAGEBOX_STYLE` is `MB_YESNO | MB_ICONQUESTION`, `0x7` is
//! no OR of its members and stays a number. A handle's constant is named only
//! where the value is a pointer, never at zero; another set's only where it is
//! not. Each name printed is recorded with its value for the project header
//! ([`PrintC::unit_constants`](crate::printc::PrintC::unit_constants)).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype::{TYPE_PTR, TYPE_PTRREL};
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;

/// The line of the table named `key` (`f.OpenProcess`, `e.HKEY`) for an image
/// of the language `archid` whose pointers are `ptr` bytes.
pub type Lookup = fn(key: &str, archid: &str, ptr: int4) -> Option<&'static str>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Enumeration,
    Flags,
    Constants,
    Handles,
}

/// One set of named values, as `enums.z` writes it.
#[derive(Debug)]
struct ValueSet {
    kind: Kind,
    /// The bytes of a value, `None` for a pointer's.
    size: Option<int4>,
    /// Each value, sign-extended where the set's are signed, and its name.
    members: Vec<(uintb, &'static str)>,
}

impl ValueSet {
    fn parse(body: &'static str) -> Option<ValueSet> {
        let (head, members) = body.split_once(';')?;
        let kind = match head.get(..1)? {
            "e" => Kind::Enumeration,
            "f" => Kind::Flags,
            "c" => Kind::Constants,
            "h" => Kind::Handles,
            _ => return None,
        };
        let size = match head.get(1..)? {
            "p" => None,
            n => Some(n.parse().ok()?),
        };
        let members = members
            .split(',')
            .filter(|m| !m.is_empty())
            .map(|m| {
                let (name, value) = m.split_once('=')?;
                let (negative, digits) = value.strip_prefix('-').map_or((false, value), |d| (true, d));
                let value = u64::from_str_radix(digits, 16).ok()?;
                Some((if negative { value.wrapping_neg() } else { value }, name))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(ValueSet { kind, size, members })
    }
}

thread_local! {
    static SETS: RefCell<HashMap<&'static str, Option<Rc<ValueSet>>>> = RefCell::new(HashMap::new());
}

fn value_set(lookup: Lookup, arch: &Architecture, name: &'static str) -> Option<Rc<ValueSet>> {
    SETS.with(|sets| {
        sets.borrow_mut()
            .entry(name)
            .or_insert_with(|| {
                let line = lookup(&format!("e.{name}"), &arch.archid, arch.types().get_size_of_pointer())?;
                ValueSet::parse(line).map(Rc::new)
            })
            .clone()
    })
}

/// What a constant prints as.
#[derive(Debug, PartialEq, Eq)]
pub struct Named {
    /// The names, more than one for an OR of flags, highest first.
    pub names: Vec<&'static str>,
    /// Each name's `#define` body (`0x400`, `((HKEY)0x80000001)`).
    pub values: Vec<String>,
}

/// The SDK's name for the constant `vn` of `value` and `size` bytes, which
/// `op` reads at the type `ct`, where the slot is tied to a set that names it.
pub fn name(
    fd: &Funcdata,
    arch: &Architecture,
    vn: VarnodeId,
    op: OpId,
    value: uintb,
    size: int4,
    ct: &Datatype,
) -> Option<Named> {
    let lookup = arch.sdk_constants.filter(|_| arch.wintypes_constants)?;
    let o = fd.obank().get(op)?;
    let ptr = arch.types().get_size_of_pointer();
    // The set, whether a value may be an OR of flags, and whether the slot is
    // a value read, which must be read whole.
    let (tie, or, read) = match o.code() {
        OpCode::CPUI_CALL => {
            let slot = (1..o.num_input()).find(|&i| o.get_in(i) == Some(vn))?;
            (call_tie(fd, arch, lookup, op, slot as usize)?, true, false)
        }
        OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL | OpCode::CPUI_INT_AND => {
            let other = o.get_in(if o.get_in(0) == Some(vn) { 1 } else { 0 })?;
            let and = o.code() == OpCode::CPUI_INT_AND;
            match member_tie(fd, arch, lookup, other) {
                Some(tie) => (tie, and, true),
                None if !and => {
                    let mut def = fd.vbank().get(other)?.get_def()?;
                    let d = fd.obank().get(def)?;
                    if d.code() == OpCode::CPUI_CAST {
                        def = fd.vbank().get(d.get_in(0)?)?.get_def()?;
                    }
                    (call_tie(fd, arch, lookup, def, 0)?, false, true)
                }
                None => return None,
            }
        }
        OpCode::CPUI_COPY => (member_tie(fd, arch, lookup, o.get_out()?)?, true, true),
        OpCode::CPUI_STORE if o.get_in(2) == Some(vn) => (pointed_tie(fd, arch, lookup, o.get_in(1)?)?, true, true),
        _ => return None,
    };
    // A result or member is read whole: `(char)GetFileType(h) == 2` compares
    // a part. An argument is the value, which a narrower set's names may fit
    // (`CreateFontA`'s `DWORD iCharSet` takes a `BYTE` charset).
    let set = value_set(lookup, arch, tie)?;
    if read && set.size.unwrap_or(ptr) != size {
        return None;
    }
    let pointer = matches!(ct.get_metatype(), TYPE_PTR | TYPE_PTRREL);
    if pointer != (set.kind == Kind::Handles) {
        return None;
    }
    let slot = mask(size);
    let width = mask(set.size.unwrap_or(ptr));
    let members = set.members_of(value & slot, slot, width, or)?;
    let define = |member: uintb| match set.kind {
        Kind::Handles => format!("(({tie})0x{:x})", member & mask(ptr)),
        _ if member & width < 10 => format!("{}", member & width),
        _ => format!("0x{:x}", member & width),
    };
    Some(Named {
        names: members.iter().map(|&(_, n)| n).collect(),
        values: members.iter().map(|&(m, _)| define(m)).collect(),
    })
}

/// The value set tied to the parameter at input `slot` of the call `op`, or
/// with `slot` 0 to its result, where the callee is an import the load
/// declared from the table with as many parameters as the table's line.
fn call_tie(fd: &Funcdata, arch: &Architecture, lookup: Lookup, op: OpId, slot: usize) -> Option<&'static str> {
    if fd.obank().get(op)?.code() != OpCode::CPUI_CALL {
        return None;
    }
    let spec = fd.get_call_specs(fd.get_call_specs_index(op)?);
    let (function, count) = fd.get_arch().callee_library_declaration(spec.get_entry_address())?;
    let ties = lookup(&format!("f.{function}"), &arch.archid, arch.types().get_size_of_pointer())?;
    if ties.split(',').count() != count + 1 {
        return None;
    }
    ties.split(',').nth(slot).filter(|t| !t.is_empty())
}

/// The value set tied to the member of a table record that `vn`, of `size`
/// bytes, is: a part of a local record, or a value loaded through a pointer
/// into one.
fn member_tie(fd: &Funcdata, arch: &Architecture, lookup: Lookup, vn: VarnodeId) -> Option<&'static str> {
    let v = fd.vbank().get(vn)?;
    let high = v.get_high().and_then(|h| fd.high_bank().get(h));
    if let Some(tie) = high.and_then(|h| record_tie(arch, lookup, h.kuna_symbol_type()?, h.kuna_symbol_offset())) {
        return Some(tie);
    }
    let load = fd.obank().get(v.get_def()?)?;
    if load.code() != OpCode::CPUI_LOAD {
        return None;
    }
    pointed_tie(fd, arch, lookup, load.get_in(1)?)
}

/// The value set tied to the member of a table record the address `addr`
/// points to: a pointer to the record, or a member of one it points to.
fn pointed_tie(fd: &Funcdata, arch: &Architecture, lookup: Lookup, addr: VarnodeId) -> Option<&'static str> {
    let a = fd.vbank().get(addr)?;
    let (base, offset) = match a.get_def().and_then(|d| fd.obank().get(d)) {
        Some(d) if d.code() == OpCode::CPUI_PTRSUB => {
            let offset = fd.vbank().get(d.get_in(1)?).filter(|c| c.is_constant())?.get_offset();
            (fd.vbank().get(d.get_in(0)?)?, int4::try_from(offset).ok()?)
        }
        _ => (a, 0),
    };
    let record = base.get_type().get_ptr_to()?;
    record_tie(arch, lookup, &record, offset)
}

/// The value set the table ties to the member of `record` at `offset`.
fn record_tie(arch: &Architecture, lookup: Lookup, record: &Datatype, offset: int4) -> Option<&'static str> {
    if !record.kuna_is_sdk_record() || offset < 0 {
        return None;
    }
    let ties = lookup(&format!("r.{}", record.get_name()), &arch.archid, arch.types().get_size_of_pointer())?;
    let at = offset.to_string();
    ties.split(',').find_map(|t| t.split_once(':').filter(|(o, _)| *o == at).map(|(_, set)| set))
}

fn mask(bytes: int4) -> uintb {
    if bytes >= 8 { u64::MAX } else { (1u64 << (8 * bytes.max(0))) - 1 }
}

impl ValueSet {
    /// The members that name `value`, read in a slot of the bits `slot` from
    /// a set of the bits `width`: the one it equals, or where `or` allows,
    /// highest first, the disjoint flags that cover it.
    fn members_of(&self, value: uintb, slot: uintb, width: uintb, or: bool) -> Option<Vec<(uintb, &'static str)>> {
        if value & !width != 0 {
            return None;
        }
        if let Some(&(member, name)) = self.members.iter().find(|(m, _)| m & slot == value) {
            return (member != 0 || self.kind != Kind::Handles).then(|| vec![(member, name)]);
        }
        if self.kind != Kind::Flags || !or || value == 0 {
            return None;
        }
        let inside: Vec<(uintb, &'static str)> =
            self.members.iter().copied().filter(|&(m, _)| m != 0 && m & !value == 0).collect();
        let mut pieces: Vec<(uintb, &'static str)> = inside
            .iter()
            .copied()
            .filter(|&(p, _)| !inside.iter().any(|&(q, _)| q != p && q & p == p))
            .collect();
        let mut covered = 0;
        for &(p, _) in &pieces {
            if covered & p != 0 {
                return None;
            }
            covered |= p;
        }
        if covered != value || pieces.len() < 2 {
            return None;
        }
        pieces.sort_by(|a, b| b.0.cmp(&a.0));
        Some(pieces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_parses_into_values() {
        let set = ValueSet::parse("hp;HKEY_CLASSES_ROOT=-80000000,HKEY_CURRENT_USER=-7fffffff").unwrap();
        assert_eq!(set.kind, Kind::Handles);
        assert_eq!(set.size, None);
        assert_eq!(set.members, vec![(0xffff_ffff_8000_0000, "HKEY_CLASSES_ROOT"), (0xffff_ffff_8000_0001, "HKEY_CURRENT_USER")]);
        let set = ValueSet::parse("f4;PROCESS_VM_READ=10,PROCESS_QUERY_INFORMATION=400").unwrap();
        assert_eq!((set.kind, set.size), (Kind::Flags, Some(4)));
        assert_eq!(set.members[1], (0x400, "PROCESS_QUERY_INFORMATION"));
        assert!(ValueSet::parse("x4;A=1").is_none());
        assert!(ValueSet::parse("e4;A=zz").is_none());
    }

    fn names(set: &str, value: uintb, or: bool) -> Option<Vec<&'static str>> {
        let set = ValueSet::parse(Box::leak(set.to_string().into_boxed_str())).unwrap();
        let width = mask(set.size.unwrap_or(8));
        set.members_of(value, mask(4), width, or).map(|m| m.into_iter().map(|(_, n)| n).collect())
    }

    const MB: &str = "f4;MB_OK=0,MB_OKCANCEL=1,MB_ABORTRETRYIGNORE=2,MB_YESNOCANCEL=3,MB_YESNO=4,MB_RETRYCANCEL=5,\
        MB_CANCELTRYCONTINUE=6,MB_TYPEMASK=f,MB_ICONHAND=10,MB_ICONQUESTION=20,MB_ICONEXCLAMATION=30,MB_ICONASTERISK=40,\
        MB_ICONMASK=f0,MB_DEFBUTTON2=100,MB_DEFBUTTON3=200,MB_DEFBUTTON4=300,MB_DEFMASK=f00,MB_SYSTEMMODAL=1000";

    #[test]
    fn flags_name_a_value_only_when_disjoint_members_cover_it() {
        assert_eq!(names(MB, 0, true), Some(vec!["MB_OK"]));
        assert_eq!(names(MB, 0x30, true), Some(vec!["MB_ICONEXCLAMATION"]));
        assert_eq!(names(MB, 0x24, true), Some(vec!["MB_ICONQUESTION", "MB_YESNO"]));
        assert_eq!(names(MB, 0x31, true), Some(vec!["MB_ICONEXCLAMATION", "MB_OKCANCEL"]));
        assert_eq!(names(MB, 0x1323, true), Some(vec!["MB_SYSTEMMODAL", "MB_DEFBUTTON4", "MB_ICONQUESTION", "MB_YESNOCANCEL"]));
        assert_eq!(names(MB, 0x24, false), None, "a comparison takes no OR");
        assert_eq!(names(MB, 0x7, true), None, "5, 6 and 3 overlap");
        assert_eq!(names(MB, 0x8000, true), None, "a bit no member holds");
        assert_eq!(names(MB, 0x1_0000_0000, true), None);
        let rights = "f4;PROCESS_TERMINATE=1,PROCESS_VM_READ=10,PROCESS_QUERY_INFORMATION=400,PROCESS_ALL_ACCESS=1fffff";
        assert_eq!(names(rights, 0x410, true), Some(vec!["PROCESS_QUERY_INFORMATION", "PROCESS_VM_READ"]));
        assert_eq!(names(rights, 0x1fffff, true), Some(vec!["PROCESS_ALL_ACCESS"]));
        assert_eq!(names(rights, 0x411, true), Some(vec!["PROCESS_QUERY_INFORMATION", "PROCESS_VM_READ", "PROCESS_TERMINATE"]));
    }

    #[test]
    fn other_sets_name_only_their_own_values() {
        let errors = "e4;ERROR_SUCCESS=0,ERROR_FILE_NOT_FOUND=2,ERROR_ALREADY_EXISTS=b7";
        assert_eq!(names(errors, 0xb7, false), Some(vec!["ERROR_ALREADY_EXISTS"]));
        assert_eq!(names(errors, 0xb9, true), None);
        assert_eq!(names("e4;A=1,B=2", 3, true), None, "an enumeration takes no OR");
        let handles = "hp;INVALID_HANDLE_VALUE=-1,ZERO=0";
        assert_eq!(names(handles, 0xffff_ffff, false), Some(vec!["INVALID_HANDLE_VALUE"]), "read at 4 bytes");
        assert_eq!(names(handles, 0, false), None, "a null handle stays NULL");
        assert_eq!(names("c4;FALSE=0,TRUE=1", 0, false), Some(vec!["FALSE"]));
    }
}
