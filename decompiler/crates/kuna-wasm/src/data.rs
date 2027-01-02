//! The Data tab's documents: `data` (the labelled, typed items in a window of
//! the image around an address, with its bytes and what its pointer words point
//! at) and `uses` (the instructions that use the data in a range).

use std::rc::Rc;

use kuna_analysis::kuna_imageview::ImageView;
use kuna_console::assertions::Outcome;
use kuna_base::address::Address;
use kuna_console::disasm::{hex, mapped_run_end, read_upto};
use kuna_console::engine::ConsoleProgram;
use kuna_console::inspect::{data_uses_in, secondary_uses_in, section_rows, SectionRow};
use kuna_decomp::dtype::Datatype;

use crate::inspect::{is_code, place_units, read_place, section_json, target_json};
use crate::json::{arr, assertions_json, Obj};
use kuna_console::disasm::{mapped_before, read_mapped};

use crate::units::{code_addr, more_around, separate_data_space, unit_addr, unit_bytes, Place};

/// The most bytes one `data` window spans.
pub const DATA_MAX: u64 = 16 * 1024;
/// How far a centred window reaches before the item it shows.
const BEFORE: u64 = 128;
/// How many bytes a centred window spans at least.
const SPAN: u64 = 512;
/// The longest C string a pointer word's target is read for.
const TEXT_MAX: usize = 96;
/// The most fields a struct's layout lists.
const FIELD_MAX: usize = 256;

/// One global data symbol: its name, byte offset and type.
struct Item {
    name: String,
    address: u64,
    ty: Rc<Datatype>,
}

impl Item {
    fn end(&self) -> u64 {
        self.address.saturating_add(u64::try_from(self.ty.get_size()).unwrap_or(0).max(1))
    }
}

/// The global scope's whole data symbols in the code space `data` reads, with
/// those of the namespaces below it, by address: the labels the program's
/// symbol table, debug info and the session's `data` directives give.
fn items(prog: &ConsoleProgram) -> Vec<Item> {
    let mut out: Vec<Item> = prog
        .global_data_symbol_specs()
        .into_iter()
        .map(|(name, ty, addr)| Item { name, address: addr.get_offset(), ty })
        .collect();
    sort(&mut out);
    out
}

fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| a.address.cmp(&b.address).then_with(|| b.ty.get_size().cmp(&a.ty.get_size())));
}

/// [`items`] in the space of `at`.
fn items_in(prog: &ConsoleProgram, at: &Address) -> Vec<Item> {
    let Some(space) = at.get_space() else { return Vec::new() };
    let mut out: Vec<Item> = prog.data_symbol_specs_in(space.get_index() as usize)
        .into_iter()
        .map(|(name, ty, addr)| Item { name, address: addr.get_offset(), ty })
        .collect();
    sort(&mut out);
    out
}

/// `type [N]`/`type *`/`ret (*)(args)` with `name` put where C declares it.
pub fn declare(type_name: &str, name: &str) -> String {
    if let Some(at) = type_name.find("(*") {
        return format!("{}{name}{}", &type_name[..at + 2], &type_name[at + 2..]);
    }
    let (front, back) = type_name.split_at(type_name.find('[').unwrap_or(type_name.len()));
    let front = front.trim_end();
    let gap = if front.ends_with('*') { "" } else { " " };
    format!("{front}{gap}{name}{back}")
}

/// The layout of `ty` the page decodes values with: `{kind, size, type}` plus
/// `signed` (integers and enums), `to` (a pointer's target, one level),
/// `elem`/`count` (arrays) and `fields` (structs and unions, by offset).
fn layout_json(prog: &ConsoleProgram, ty: &Rc<Datatype>, depth: usize) -> String {
    use kuna_decomp::dtype::type_metatype::*;
    let arch = prog.arch();
    let mut base = Rc::clone(ty);
    for _ in 0..8 {
        match base.get_typedef() {
            Some(next) if !Rc::ptr_eq(next, &base) => base = Rc::clone(next),
            _ => break,
        }
    }
    let size = base.get_size();
    let kind = match base.get_metatype() {
        TYPE_BOOL => "bool",
        TYPE_INT | TYPE_UINT if base.is_char_print() => "char",
        TYPE_INT | TYPE_UINT => "int",
        TYPE_FLOAT => "float",
        TYPE_PTR | TYPE_PTRREL => "pointer",
        TYPE_CODE => "code",
        TYPE_ARRAY => "array",
        TYPE_STRUCT => "struct",
        TYPE_UNION => "union",
        TYPE_ENUM_INT | TYPE_ENUM_UINT => "enum",
        TYPE_VOID => "void",
        _ => "unknown",
    };
    let mut o = Obj::new()
        .str("kind", kind)
        .num("size", size)
        .str("type", &kuna_decomp::printc::type_to_c_string(arch, ty));
    if matches!(base.get_metatype(), TYPE_INT | TYPE_ENUM_INT) {
        o = o.bool("signed", true);
    } else if matches!(base.get_metatype(), TYPE_UINT | TYPE_ENUM_UINT | TYPE_BOOL) {
        o = o.bool("signed", false);
    }
    match kind {
        "pointer" => {
            if let Some(to) = base.get_ptr_to() {
                o = o.raw("to", &layout_json(prog, &to, 0));
            }
        }
        "array" if depth > 0 => {
            if let (Some(elem), Some(count)) = (base.get_array_base(), base.num_elements()) {
                o = o.raw("elem", &layout_json(prog, &elem, depth - 1)).num("count", count);
            }
        }
        "struct" | "union" if depth > 0 => {
            let n = usize::try_from(base.num_depend()).unwrap_or(0).min(FIELD_MAX);
            let fields = arr((0..n).filter_map(|i| {
                let f = base.get_field(i32::try_from(i).ok()?)?;
                Some(
                    Obj::new()
                        .str("name", &f.name)
                        .num("offset", f.offset)
                        .raw("type", &layout_json(prog, &f.field_type, depth - 1))
                        .end(),
                )
            }));
            o = o.raw("fields", &fields);
        }
        _ => {}
    }
    o.end()
}

/// The section holding `addr`: the allocated section table's row, else none.
fn section_of(sections: &[SectionRow], addr: u64) -> Option<&SectionRow> {
    sections.iter().find(|s| addr >= s.address && addr - s.address < s.size.max(1))
}

/// The window a `data` request shows: `[addr, addr + len)` when the caller
/// names a length, else about [`SPAN`] bytes from [`BEFORE`] ahead of the item
/// holding `addr`, widened to whole items at both ends; never more than
/// [`DATA_MAX`] bytes, never outside the section (or mapped run) holding `addr`.
/// An address a memory map leaves out gets the part of its gap nearby.
/// All are byte offsets, and the start is a whole address unit.
fn window(prog: &ConsoleProgram, sections: &[SectionRow], all: &[Item], at: &Address, unit: u64, len: Option<u64>) -> (u64, u64) {
    let addr = at.get_offset();
    let (lo, hi) = if !is_code(prog, at) {
        // No section table describes the other spaces, only what is mapped.
        match read_mapped(prog, at, DATA_MAX).len() as u64 {
            0 => gap(prog, at),
            held => (addr - mapped_before(prog, at, DATA_MAX), addr + held),
        }
    } else {
        match (section_of(sections, addr), mapped_run_end(prog, addr)) {
            (Some(s), _) => (s.address, s.address.saturating_add(s.size.max(1))),
            (None, Some((end, _))) => (addr.saturating_sub(BEFORE), end),
            (None, None) if prog.image_view().is_some() => gap(prog, at),
            (None, None) => (addr.saturating_sub(BEFORE), addr.saturating_add(SPAN)),
        }
    };
    if let Some(len) = len {
        let start = addr.max(lo);
        return (start, start.saturating_add(len.min(DATA_MAX)).min(hi));
    }
    let holder = all.iter().filter(|i| i.address <= addr && addr < i.end()).max_by_key(|i| i.address);
    let (first, last) = holder.map_or((addr, addr.saturating_add(1)), |i| (i.address, i.end()));
    let mut start = if last.saturating_sub(first) > DATA_MAX { addr } else { first }.saturating_sub(BEFORE);
    start = (start.max(lo) & !0xf).max(lo);
    if let Some(i) = all.iter().find(|i| i.address < start && start < i.end()) {
        if last.saturating_sub(i.address) <= DATA_MAX {
            start = i.address.max(lo);
        }
    }
    start -= start % unit;
    let mut end = last.max(start.saturating_add(SPAN)).min(start.saturating_add(DATA_MAX)).min(hi);
    if let Some(i) = all.iter().find(|i| i.address < end && end < i.end()) {
        if i.end().saturating_sub(start) <= DATA_MAX {
            end = i.end().min(hi);
        }
    }
    (start, end.max(start))
}

/// The unmapped bytes around the unmapped `at`: from at most [`BEFORE`] ahead
/// of it to at most [`SPAN`] after it.
fn gap(prog: &ConsoleProgram, at: &Address) -> (u64, u64) {
    let addr = at.get_offset();
    let held = |offset: &u64| {
        at.get_space().is_some_and(|space| !read_mapped(prog, &Address::new(Rc::clone(space), *offset), 1).is_empty())
    };
    let lowest = addr.saturating_sub(BEFORE);
    let highest = addr.saturating_add(SPAN);
    let start = (lowest..addr).rev().find(held).map_or(lowest, |last| last + 1);
    (start, (addr..highest).find(held).unwrap_or(highest))
}

/// The NUL-terminated printable text at `addr`, when there is some.
fn c_string(prog: &ConsoleProgram, addr: u64) -> Option<String> {
    let mut bytes = Vec::new();
    let end = mapped_run_end(prog, addr).map_or(TEXT_MAX as u64, |(end, _)| end.saturating_sub(addr));
    let got = read_upto(prog, addr, (TEXT_MAX as u64).min(end) as usize + 1, &mut bytes);
    bytes.truncate(got);
    let nul = bytes.iter().position(|&b| b == 0)?;
    let text = &bytes[..nul];
    let printable = |b: &u8| (0x20..0x7f).contains(b) || matches!(b, b'\t' | b'\n' | b'\r');
    (!text.is_empty() && text.iter().all(printable)).then(|| String::from_utf8_lossy(text).into_owned())
}

struct Pointer {
    at: u64,
    value: u64,
    code: bool,
}

/// Resolve aligned pointers in display order. Both canonical functions and
/// items are sorted by address. Equal function addresses take the first name,
/// while overlapping symbols take the last containing item in that order.
fn target_names<'a>(
    pointers: &[Pointer],
    items: &'a [Item],
    functions: &'a [(u64, String)],
) -> Vec<(Option<&'a str>, u64)> {
    if pointers.len() <= 4 {
        return pointers
            .iter()
            .map(|p| {
                let i = functions.partition_point(|(addr, _)| *addr < p.value);
                if let Some((_, name)) = functions.get(i).filter(|(addr, _)| *addr == p.value) {
                    return (Some(name.as_str()), 0);
                }
                let end = items.partition_point(|item| item.address <= p.value);
                items[..end]
                    .iter()
                    .rev()
                    .find(|item| p.value < item.end())
                    .map_or((None, 0), |item| (Some(item.name.as_str()), p.value - item.address))
            })
            .collect();
    }

    let mut order: Vec<_> = (0..pointers.len()).collect();
    order.sort_unstable_by_key(|&i| pointers[i].value);
    let mut names = vec![(None, 0); pointers.len()];
    let mut functions = functions.iter().peekable();
    let mut items = items.iter().peekable();
    let mut active = Vec::new();
    for i in order {
        let value = pointers[i].value;
        while functions.next_if(|(addr, _)| *addr < value).is_some() {}
        if let Some((_, name)) = functions.peek().copied().filter(|(addr, _)| *addr == value) {
            names[i] = (Some(name.as_str()), 0);
            continue;
        }
        // A shorter, later item can hide an outer one. Once it expires,
        // the next unexpired item below it becomes visible again.
        while let Some(item) = items.next_if(|item| item.address <= value) {
            if value < item.end() {
                active.push(item);
            }
        }
        while active.last().is_some_and(|item| item.end() <= value) {
            active.pop();
        }
        if let Some(item) = active.last() {
            names[i] = (Some(item.name.as_str()), value - item.address);
        }
    }
    names
}

/// The `data` document: `{binary, address, start, size, bytes, pointer_size,
/// target, section, items:[{name, address, size, type, declaration, layout}],
/// targets:[{at, to, name, offset, text}], assertions}`. `bytes` are the
/// window's bytes as loaded (overlays applied; a section's tail past its file
/// data reads as the loader's zeros), stopping where the mapped run does.
/// `items` are the global data symbols overlapping the window. `targets` are
/// the window's pointer-aligned words that hold an address inside an allocated
/// section: the data symbol or function there (`name`, `offset` into it) and
/// the C string starting there (`text`), when there is one. A word-addressed
/// target's pointer counts words. Where its data has a space of its own the
/// image does not say which words are pointers, or into which space, and
/// `targets` is empty. A place that names its space gets the space and its
/// `unit_bytes` back. The section table is the code space's; a window in
/// another has `more_before` and `more_after` instead, whether the image holds
/// the byte on either side of `bytes`.
pub fn data_json(
    binary: &str,
    prog: &ConsoleProgram,
    place: &Place,
    len: Option<u64>,
    assertions: &[Outcome],
) -> Result<String, String> {
    let at = place.resolve(prog)?;
    let space = at.get_space().ok_or("the address has no space")?;
    let unit = if place.space.is_some() { unit_bytes(prog, space) } else { prog.code_unit_bytes() };
    let sections = if is_code(prog, &at) { section_rows(prog) } else { Vec::new() };
    let all = items_in(prog, &at);
    let (start, end) = window(prog, &sections, &all, &at, unit, len);
    let first_byte = Address::new(Rc::clone(space), start);
    let bytes = if is_code(prog, &at) && !prog.vma_bytes_mapped(start) {
        Vec::new()
    } else {
        read_place(prog, &first_byte, end.saturating_sub(start))
    };
    let got = bytes.len();
    let pointer_size = prog
        .arch()
        .manage()
        .get_default_data_space()
        .map_or(8, |s| u64::from(s.get_addr_size()));
    let big = prog.arch().archid.split(':').nth(1) == Some("BE");
    let in_window = |i: &&Item| i.address < end.max(start.saturating_add(1)) && i.end() > start;
    let shown: Vec<&Item> = all.iter().filter(in_window).collect();
    let item_rows = arr(shown.iter().map(|i| {
        let type_name = kuna_decomp::printc::type_to_c_string(prog.arch(), &i.ty);
        unit_addr(Obj::new().str("name", &i.name), "address", i.address, unit)
            .num("size", i.ty.get_size())
            .str("type", &type_name)
            .str("declaration", &declare(&type_name, &i.name))
            .raw("layout", &layout_json(prog, &i.ty, 3))
            .end()
    }));
    let mut pointers = Vec::new();
    let held = start.saturating_add(got as u64);
    let first = start.div_ceil(pointer_size.max(1)).checked_mul(pointer_size);
    let readable = (1..=8).contains(&pointer_size) && is_code(prog, &at) && separate_data_space(prog).is_none();
    if let (true, Some(first)) = (readable, first) {
        let width = pointer_size as usize;
        let mut at = first;
        while at.checked_add(pointer_size).is_some_and(|next| next <= held) {
            let k = (at - start) as usize;
            let word = &bytes[k..k + width];
            let mut value: u64 = 0;
            for i in 0..width {
                let b = if big { word[i] } else { word[width - 1 - i] };
                value = (value << 8) | u64::from(b);
            }
            if let Some(value) = value.checked_mul(unit).filter(|&v| v != 0) {
                if let Some(section) = section_of(&sections, value) {
                    pointers.push(Pointer { at, value, code: section.executable });
                }
            }
            at += pointer_size;
        }
    }
    let functions: Vec<_> = if pointers.is_empty() {
        Vec::new()
    } else {
        prog.function_entries_canonical().into_iter().map(|e| (e.addr.get_offset(), e.name)).collect()
    };
    let names = target_names(&pointers, &all, &functions);
    let targets = arr(pointers.iter().zip(names).map(|(p, (name, offset))| {
        let text = if p.code { None } else { c_string(prog, p.value) };
        code_addr(prog, code_addr(prog, Obj::new(), "at", p.at), "to", p.value)
            .opt_str("name", name)
            .num("offset", offset)
            .opt_str("text", text.as_deref())
            .end()
    }));
    let section =
        section_of(&sections, at.get_offset()).map_or_else(|| "null".to_string(), |s| section_json(prog, s));
    let document = Obj::new().str("binary", binary).addr("address", place.address);
    let mut document = unit_addr(place_units(prog, document, place, &at), "start", start, unit)
        .num("size", got)
        .num("span", end - start)
        .str("bytes", &hex(&bytes))
        .num("pointer_size", pointer_size)
        .raw("target", &target_json(prog))
        .raw("section", &section)
        .raw("items", &item_rows)
        .raw("targets", &targets);
    if !is_code(prog, &at) {
        let (before, after) = more_around(prog, &first_byte, got as u64);
        document = document.bool("more_before", before).bool("more_after", after);
    }
    Ok(document.raw("assertions", &assertions_json(assertions)).end())
}

/// The `uses` document: `{binary, address, size, uses:[{to, name, address,
/// at, kind, instruction, via}], assertions}`, the instructions that use the
/// data in `[addr, addr + len)` ([`data_uses_in`]); a use read through a pointer
/// word names that word in `via`. The items a pointer word can point at are
/// the range's data symbols, its first byte, and every byte the code names
/// directly. `place` is in its space's units and `len` in bytes. A place that
/// names its space gets the space and its `unit_bytes` back, and `to` is in
/// that space. Outside the code space only instructions that name the memory
/// are uses ([`secondary_uses_in`]).
pub fn uses_json(
    binary: &str,
    prog: &ConsoleProgram,
    view: &dyn ImageView,
    place: &Place,
    len: u64,
    assertions: &[Outcome],
) -> Result<String, String> {
    let at = place.resolve(prog)?;
    let space = at.get_space().ok_or("the address has no space")?;
    let unit = if place.space.is_some() { unit_bytes(prog, space) } else { prog.code_unit_bytes() };
    let addr = at.get_offset();
    let end = addr.saturating_add(len);
    let uses = if is_code(prog, &at) {
        let mut starts: Vec<u64> = items(prog).iter().map(|i| i.address).filter(|&a| a >= addr && a < end).collect();
        starts.push(addr);
        data_uses_in(prog, view, addr, end, &starts)
    } else {
        secondary_uses_in(prog, view, &at, end)
    };
    let rows = arr(uses.iter().map(|(to, u)| {
        let via = u.via.as_ref().map_or_else(
            || "null".to_string(),
            |(slot, name)| {
                code_addr(prog, Obj::new().opt_str("name", name.as_deref()), "address", *slot).end()
            },
        );
        unit_addr(Obj::new(), "to", *to, unit)
            .opt_str("name", u.row.name.as_deref())
            .addr("address", prog.output_code_offset(u.row.address))
            .addr("at", prog.output_code_offset(u.row.site))
            .str("kind", u.row.kind)
            .str("instruction", &u.row.instruction)
            .raw("via", &via)
            .end()
    }));
    let document = Obj::new().str("binary", binary).addr("address", place.address);
    let document = place_units(prog, document, place, &at).num("size", len).raw("uses", &rows);
    Ok(document.raw("assertions", &assertions_json(assertions)).end())
}

#[cfg(test)]
mod tests {
    use super::{declare, sort, target_names, Datatype, Item, Pointer, Rc};
    use kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN;

    #[test]
    fn pointer_batches_match_the_per_word_lookup() {
        let item = |name: &str, address, size| Item {
            name: name.into(),
            address,
            ty: Rc::new(Datatype::new(size, TYPE_UNKNOWN)),
        };
        let mut items = vec![
            item("inner", 24, 4),
            item("outer", 16, 48),
            item("alias", 24, 4),
            item("wide", 24, 16),
            item("crossing", 36, 16),
            item("point", 80, 0),
            item("saturating", u64::MAX - 2, 8),
        ];
        sort(&mut items);
        let functions = vec![(25, "first".to_string()), (25, "second".into()), (96, "last".into())];
        let values = [52, 25, 24, 28, 36, 25, 51, 40, 63, 64, 16, 80, 81, 15, 96, u64::MAX - 1, u64::MAX];
        let pointers: Vec<_> = values
            .into_iter()
            .enumerate()
            .map(|(i, value)| Pointer { at: i as u64 * 8, value, code: false })
            .collect();
        let expected: Vec<_> = pointers
            .iter()
            .map(|p| {
                let symbol = items
                    .iter()
                    .filter(|item| item.address <= p.value && p.value < item.end())
                    .max_by_key(|item| item.address);
                match (symbol, functions.iter().find(|(addr, _)| *addr == p.value)) {
                    (_, Some((_, name))) => (Some(name.as_str()), 0),
                    (Some(item), None) => (Some(item.name.as_str()), p.value - item.address),
                    _ => (None, 0),
                }
            })
            .collect();
        // Cover single lookups, both sides of the batch cutover and the
        // unsorted window including aliases and repeated targets.
        for start in 0..=pointers.len() {
            for end in start..=pointers.len() {
                assert_eq!(target_names(&pointers[start..end], &items, &functions), expected[start..end]);
            }
        }
    }

    #[test]
    fn declarations_put_the_name_where_c_does() {
        assert_eq!(declare("int", "count"), "int count");
        assert_eq!(declare("char *", "banner"), "char *banner");
        assert_eq!(declare("int [8]", "primes"), "int primes[8]");
        assert_eq!(declare("char [12]", "greeting"), "char greeting[12]");
        assert_eq!(declare("int (*)(int)", "op"), "int (*op)(int)");
        assert_eq!(declare("struct point", "origin"), "struct point origin");
        assert_eq!(declare("char *[4]", "names"), "char *names[4]");
        assert_eq!(declare("int (*)[4]", "rows"), "int (*rows)[4]");
    }
}
