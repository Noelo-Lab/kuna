//! Address units at the front-end's boundary. The engine counts bytes; a
//! request and a document count the target's address units, which are words on
//! a word-addressed target ([`ConsoleProgram::code_unit_bytes`]). Sizes,
//! lengths and file offsets are bytes on every target.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_base::space::spacetype::IPTR_PROCESSOR;
use kuna_console::engine::{ConsoleProgram, EntrySelector, FunctionEntry};

use crate::json::Obj;

/// The location a `read` or `data` names: `0xADDR` in the code space, or
/// `SPACE:0xADDR`, in the space's own units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub space: Option<String>,
    pub address: u64,
}

impl Place {
    pub fn parse(text: &str) -> Option<Self> {
        let (space, address) = match text.split_once(':') {
            Some((space, address)) if !space.is_empty() => (Some(space.to_string()), address),
            Some(_) => return None,
            None => (None, text),
        };
        Some(Place { space, address: crate::parse_addr(address)? })
    }

    /// The space and byte offset this names in `prog`.
    pub fn resolve(&self, prog: &ConsoleProgram) -> Result<Address, String> {
        let address = self.address;
        let Some(name) = &self.space else {
            let space = prog.arch().manage().get_default_code_space().ok_or("the program has no code space")?;
            let offset = prog.input_address_offset(address).map_err(|e| e.explain().to_string())?;
            return Ok(Address::new(Rc::clone(space), offset));
        };
        let space = memory_spaces(prog).find(|space| space.get_name() == name).ok_or_else(|| {
            let known: Vec<&str> = memory_spaces(prog).map(|space| space.get_name()).collect();
            format!("unknown memory space {name:?} (this target has: {})", known.join(", "))
        })?;
        let offset = address
            .checked_mul(unit_bytes(prog, space))
            .filter(|&offset| offset <= space.get_highest())
            .ok_or_else(|| format!("address 0x{address:x} is outside space {name}"))?;
        Ok(Address::new(Rc::clone(space), offset))
    }
}

/// The target's memories, which leaves out its registers and the engine's own spaces.
fn memory_spaces(prog: &ConsoleProgram) -> impl Iterator<Item = &Rc<AddrSpace>> {
    let manage = prog.arch().manage();
    (0..manage.num_spaces()).filter_map(|i| manage.get_space(i)).filter(|space| {
        space.get_type() == IPTR_PROCESSOR && space.get_delay() != 0 && !space.is_other_space() && !space.is_overlay()
    })
}

/// How many bytes one address of `space` counts.
pub fn unit_bytes(prog: &ConsoleProgram, space: &AddrSpace) -> u64 {
    if prog.image_view().is_some() { u64::from(space.get_word_size()) } else { 1 }
}

/// On a word-addressed target, `code_unit_bytes`, the `space_unit_bytes` of
/// each memory by name, `code_space`, the memory an address with no space is
/// in, and `data_space`, the one data pointers are to when that is another.
/// `type_bytes` has the sizes of the C types whose size such targets vary.
pub fn target_units(prog: &ConsoleProgram, target: Obj) -> Obj {
    let code = prog.code_unit_bytes();
    if prog.image_view().is_none() || (code == 1 && memory_spaces(prog).all(|s| s.get_word_size() == 1)) {
        return target;
    }
    let spaces = memory_spaces(prog)
        .fold(Obj::new(), |spaces, space| spaces.num(space.get_name(), unit_bytes(prog, space)))
        .end();
    let types = prog.arch().types();
    let types = Obj::new()
        .num("int", types.get_size_of_int())
        .num("long", types.get_size_of_long())
        .num("pointer", types.get_size_of_pointer())
        .end();
    let mut target =
        target.num("code_unit_bytes", code).raw("space_unit_bytes", &spaces).raw("type_bytes", &types);
    if let Some(space) = prog.arch().manage().get_default_code_space() {
        target = target.str("code_space", space.get_name());
    }
    if let Some(space) = separate_data_space(prog) {
        target = target.str("data_space", space.get_name());
    }
    target
}

/// Whether the image holds the byte just before the window of `size` bytes at
/// `start`, and the one just past it.
pub fn more_around(prog: &ConsoleProgram, start: &Address, size: u64) -> (bool, bool) {
    let after = start.get_space().zip(start.get_offset().checked_add(size)).is_some_and(|(space, end)| {
        end <= space.get_highest() && !read_mapped(prog, &Address::new(Rc::clone(space), end), 1).is_empty()
    });
    (mapped_before(prog, start, 1) == 1, after)
}

/// The byte `offset` of a space whose addresses count `unit` bytes, as an
/// address and its `_hex` twin. An offset inside a word adds its distance from
/// the word's first byte as `<key>_byte_offset`.
pub fn unit_addr(object: Obj, key: &str, offset: u64, unit: u64) -> Obj {
    let object = object.addr(key, offset / unit);
    match offset % unit {
        0 => object,
        inside => object.num(&format!("{key}_byte_offset"), inside),
    }
}

/// [`unit_addr`] in the code space.
pub fn code_addr(prog: &ConsoleProgram, object: Obj, key: &str, offset: u64) -> Obj {
    unit_addr(object, key, offset, prog.code_unit_bytes())
}

/// [`unit_addr`] in the default data space.
pub fn data_addr(prog: &ConsoleProgram, object: Obj, key: &str, offset: u64) -> Obj {
    let unit = separate_data_space(prog).map_or(prog.code_unit_bytes(), |space| unit_bytes(prog, space));
    unit_addr(object, key, offset, unit)
}

/// The bytes the image holds at `at`, at most `len`, up to the first gap or
/// the end of the space.
pub fn read_mapped(prog: &ConsoleProgram, at: &Address, len: u64) -> Vec<u8> {
    let Some(space) = at.get_space() else { return Vec::new() };
    let Some(room) = space.get_highest().checked_sub(at.get_offset()) else { return Vec::new() };
    let len = len.min(room.saturating_add(1));
    if let Some(bytes) = prog.read_bytes_at(at, len as usize) {
        return bytes;
    }
    // Whether the first n bytes are all mapped only turns false once.
    let held = longest(len, |n| prog.read_bytes_at(at, n as usize).is_some());
    prog.read_bytes_at(at, held as usize).unwrap_or_default()
}

/// How many bytes just below `at`, at most `len`, are mapped without a gap.
pub fn mapped_before(prog: &ConsoleProgram, at: &Address, len: u64) -> u64 {
    let Some(space) = at.get_space() else { return 0 };
    longest(len.min(at.get_offset()), |n| {
        prog.read_bytes_at(&Address::new(Rc::clone(space), at.get_offset() - n), n as usize).is_some()
    })
}

/// The largest `n` up to `limit` that `holds`, which is true below some `n` and
/// false above it; 0 is taken to hold.
fn longest(limit: u64, holds: impl Fn(u64) -> bool) -> u64 {
    let (mut lo, mut hi) = (0, limit);
    while lo < hi {
        let mid = hi - (hi - lo) / 2;
        if holds(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// The default data space of a memory map that keeps its data
/// apart from its code. There a data address and a code address with the same
/// number are different places.
pub fn separate_data_space(prog: &ConsoleProgram) -> Option<&Rc<AddrSpace>> {
    if prog.image_view().is_none() {
        return None;
    }
    let manage = prog.arch().manage();
    let data = manage.get_default_data_space()?;
    let code = manage.get_default_code_space()?;
    (!Rc::ptr_eq(data, code)).then_some(data)
}

/// Resolve the function a request names. A numeric selector is an address in
/// the target's units, and so is every address in the error.
pub fn resolve_body_entry(prog: &ConsoleProgram, selector: &EntrySelector) -> Result<FunctionEntry, String> {
    match selector {
        EntrySelector::Numeric(address) => {
            let offset = prog.input_code_offset(*address).map_err(|e| e.explain().to_string())?;
            prog.resolve_body_entry(&EntrySelector::Numeric(offset))
                .map_err(|error| error.diagnostic(prog, Some(*address)))
        }
        _ => prog.resolve_body_entry(selector).map_err(|error| error.diagnostic(prog, None)),
    }
}
