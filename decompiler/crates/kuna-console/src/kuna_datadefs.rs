//! (kuna) C definitions, with their initial values, of the data a program keeps
//! in memories apart from its code.
//!
//! A dump of such a memory (`--raw-region mem:0x200:rw:sram.bin`) gives the
//! values its objects start with. The C reads those objects by name whether or
//! not a load of one folds to a constant, so the export defines each object the
//! header declares, at the declaration the header gives it, and each other
//! object a caller typed.
//!
//! The bytes come from the object's own memory. An object is defined only when
//! the image holds every byte of it: C gives a static object with no
//! initializer the value zero, and fills a short initializer with zeros, which
//! would state bytes nobody read. One held in part keeps the bytes that are in
//! a comment, and one not held at all only has its declaration. So does
//! volatile storage: a dump of a device register is no value it starts with.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::dtype::{type_metatype, Datatype, DatatypeKind};
use kuna_decomp::kuna_dataspace::{self, DataSpace};
use kuna_decomp::printc::declaration_of;
use kuna_decomp::varnode::varnode_flags;

use crate::engine::{ByteRun, ConsoleProgram};
use crate::kuna_projectfunctionnames::identifier;
use crate::project::GlobalRow;

/// Columns after which a list is broken into lines.
const WIDTH: usize = 96;
/// Characters of a string literal. A longer text is a list.
const MAX_STRING: usize = 200;

/// The C text of a value, or why it has none.
type Value = Result<String, &'static str>;

/// How the value of an object is spelled.
enum Shape {
    Typed(Rc<Datatype>),
    /// The declared type's text, for storage no symbol covers.
    Text { ty: String, integer: bool },
}

struct Object<'a> {
    space: &'a Rc<AddrSpace>,
    offset: u64,
    size: usize,
    name: String,
    declaration: String,
    shape: Shape,
}

/// The typed symbols of `space`, by offset.
fn symbols(prog: &ConsoleProgram, space: &AddrSpace) -> BTreeMap<u64, Vec<(String, Rc<Datatype>)>> {
    let mut out: BTreeMap<u64, Vec<_>> = BTreeMap::new();
    for (name, ty, address) in prog.locked_data_symbols_in(space.get_index() as usize) {
        out.entry(address.get_offset()).or_default().push((name, ty));
    }
    out
}

/// The definitions of the objects `rows` declares and, unless the export is a
/// `selection`, of the other typed objects. `functions` are the C names the
/// export defines, by byte address. Empty for a program with no such data.
pub(crate) fn definitions(
    prog: &ConsoleProgram,
    rows: &[GlobalRow],
    functions: &BTreeMap<u64, String>,
    selection: bool,
) -> String {
    let arch = prog.arch();
    let mut out = String::new();
    for space in kuna_dataspace::separate(arch.manage()) {
        let Some(place) = DataSpace::of(arch.manage(), space) else { continue };
        let typed = symbols(prog, space);
        let mut objects: Vec<Object> = Vec::new();
        let mut taken: BTreeSet<&str> = functions.values().map(String::as_str).collect();
        taken.extend(rows.iter().map(|row| row.global.name.as_str()));
        for row in rows.iter().filter(|row| row.global.space.as_ref() == Some(&place)) {
            let (global, Some(declaration)) = (row.global, &row.declared) else { continue };
            let symbol = typed.get(&global.address).into_iter().flatten().find(|(name, ty)| {
                *name == global.name && declaration_of(arch, ty, name) == *declaration
            });
            let shape = match symbol {
                Some((_, ty)) => Shape::Typed(Rc::clone(ty)),
                None => {
                    let ty = crate::kuna_globaltypes::type_of(declaration, &global.name).unwrap_or_default();
                    let record = global.aggregate.then(|| arch.types().find_by_name(&ty).ok().flatten()).flatten();
                    match record {
                        Some(ty) => Shape::Typed(ty),
                        None => Shape::Text { ty, integer: global.integer },
                    }
                }
            };
            let size = match &shape {
                Shape::Typed(ty) => i64::from(ty.get_size()),
                Shape::Text { .. } => global.size,
            };
            objects.push(Object {
                space,
                offset: global.address,
                size: usize::try_from(size).unwrap_or(0),
                name: global.name.clone(),
                declaration: declaration.clone(),
                shape,
            });
        }
        if !selection {
            // A place the header has a line for is settled by that line.
            let named: BTreeSet<u64> =
                rows.iter().filter(|r| r.global.space.as_ref() == Some(&place)).map(|r| r.global.address).collect();
            for (&offset, symbols) in typed.iter().filter(|&(offset, _)| !named.contains(offset)) {
                let [(name, ty)] = symbols.as_slice() else { continue };
                if !identifier(name) || !taken.insert(name) {
                    continue;
                }
                objects.push(Object {
                    space,
                    offset,
                    size: usize::try_from(ty.get_size()).unwrap_or(0),
                    name: name.clone(),
                    declaration: declaration_of(arch, ty, name),
                    shape: Shape::Typed(Rc::clone(ty)),
                });
            }
        }
        objects.sort_by_key(|object| object.offset);
        let shared = overlapping(&objects);
        for (n, object) in objects.iter().enumerate() {
            define(prog, object, &place, shared.contains(&n), functions, &mut out);
        }
    }
    if !out.is_empty() {
        out.insert_str(
            0,
            "\n/* Initial values of data outside the code space, from the bytes the image holds.\n   \
             An object it does not hold has only its declaration. */\n",
        );
    }
    out
}

/// The objects whose bytes another object has too. `objects` are by offset.
fn overlapping(objects: &[Object]) -> BTreeSet<usize> {
    let end = |object: &Object| object.offset.saturating_add(object.size as u64);
    let mut out = BTreeSet::new();
    // The one that reaches furthest so far can overlap any later one.
    let mut last = 0;
    for n in 1..objects.len() {
        if objects[n].offset < end(&objects[last]) {
            out.extend([last, n]);
        }
        if end(&objects[n]) > end(&objects[last]) {
            last = n;
        }
    }
    out
}

fn define(
    prog: &ConsoleProgram,
    object: &Object,
    place: &DataSpace,
    shared: bool,
    functions: &BTreeMap<u64, String>,
    out: &mut String,
) {
    let address = Address::new(Rc::clone(object.space), object.offset);
    if prog.arch().symboltab.get_property(&address) & varnode_flags::volatil != 0 {
        return;
    }
    let at = place.place(object.offset);
    let runs = prog.byte_runs(&address, object.size, true);
    let held: usize = runs.iter().filter(|run| run.bytes.is_some()).map(|run| run.size).sum();
    if held == 0 {
        return;
    }
    let value = match runs.as_slice() {
        _ if shared => Err("it shares bytes with another object"),
        [ByteRun { bytes: Some(bytes), .. }] => {
            let arch = prog.arch();
            let values = Values {
                cast: &|ty| declaration_of(arch, ty, ""),
                code_unit: arch.manage().get_default_code_space().map_or(1, |s| u64::from(s.get_word_size())),
                bytes,
                big: object.space.is_big_endian(),
                functions,
            };
            match &object.shape {
                Shape::Typed(ty) => values.typed(ty, 0, 0),
                Shape::Text { ty, integer } => values.text(ty, *integer),
            }
        }
        _ => Err("the image holds only a part of it"),
    };
    let why = match value {
        Ok(value) => {
            let _ = writeln!(out, "{} = {value}; /* {at} */", object.declaration);
            return;
        }
        Err(why) => why,
    };
    let _ = write!(out, "/* {}, {} bytes at {at}, is not defined: {why}", object.name, object.size);
    for run in &runs {
        for (row, chunk) in run.bytes.iter().flat_map(|bytes| bytes.chunks(16)).enumerate() {
            let from = object.offset + (run.start + row * 16) as u64;
            let _ = write!(out, "\n   {}:", place.place(from));
            for byte in chunk {
                let _ = write!(out, " {byte:02x}");
            }
        }
    }
    out.push_str(" */\n");
}

/// The bytes of one object, all of them held.
struct Values<'a> {
    /// A type's C text.
    cast: &'a dyn Fn(&Rc<Datatype>) -> String,
    /// Bytes per address a code pointer holds.
    code_unit: u64,
    bytes: &'a [u8],
    big: bool,
    functions: &'a BTreeMap<u64, String>,
}

impl Values<'_> {
    fn number(&self, at: usize, size: usize) -> u64 {
        let bytes = &self.bytes[at..at + size];
        let add = |value: u64, byte: &u8| value << 8 | u64::from(*byte);
        if self.big { bytes.iter().fold(0, add) } else { bytes.iter().rev().fold(0, add) }
    }

    fn integer(&self, at: usize, size: usize, signed: bool) -> Value {
        if !matches!(size, 1 | 2 | 4 | 8) {
            return Err("C has no integer of its width");
        }
        let value = self.number(at, size);
        if !signed {
            return Ok(match size {
                8 => format!("{value:#x}ULL"),
                4 => format!("{value:#x}U"),
                _ => format!("{value:#x}"),
            });
        }
        let shift = 64 - 8 * size as u32;
        let value = (value << shift) as i64 >> shift;
        Ok(match size {
            // The digits of the least value are no constant of its type.
            8 if value == i64::MIN => format!("({}LL - 1)", value + 1),
            4 if value == i64::from(i32::MIN) => format!("({} - 1)", value + 1),
            8 => format!("{value}LL"),
            _ => value.to_string(),
        })
    }

    /// A constant with exactly this value.
    fn float(&self, at: usize, size: usize) -> Value {
        let text = match size {
            4 => {
                let value = f32::from_bits(self.number(at, 4) as u32);
                value.is_finite().then(|| format!("{value:?}f"))
            }
            8 => {
                let value = f64::from_bits(self.number(at, 8));
                value.is_finite().then(|| format!("{value:?}"))
            }
            _ => return Err("C has no floating-point type of its width"),
        };
        text.ok_or("it is no finite floating-point number")
    }

    /// The value of storage declared as `ty`, a type's C text.
    fn text(&self, ty: &str, integer: bool) -> Value {
        let size = self.bytes.len();
        match ty {
            _ if ty.ends_with("[]") => Err("its length is not known"),
            _ if ty.ends_with('*') || ty.contains("(*)") => self.pointer(ty, 0, size),
            _ if ty == format!("undefined1 [{size}]") => {
                Ok(list(self.bytes.iter().map(|byte| format!("{byte:#x}")).collect(), 0))
            }
            "float" | "double" => self.float(0, size),
            _ if integer => self.integer(0, size, !ty.starts_with("un")),
            _ => Err("its type has no initializer here"),
        }
    }

    fn pointer(&self, ty: &str, at: usize, size: usize) -> Value {
        if size > 8 {
            return Err("its pointer is wider than an integer");
        }
        Ok(match self.number(at, size) {
            0 => "0".to_string(),
            value => format!("({ty}){value:#x}"),
        })
    }

    fn typed(&self, ty: &Rc<Datatype>, at: usize, depth: usize) -> Value {
        use type_metatype::*;
        if ty.is_incomplete() {
            return Err("its type is incomplete");
        }
        let size = ty.get_size() as usize;
        match &ty.kind {
            DatatypeKind::Array { arrayof, arraysize } => {
                let (each, count) = (arrayof.get_size() as usize, *arraysize as usize);
                if each == 0 || each * count != size {
                    return Err("C does not lay its array out this way");
                }
                if each == 1 && arrayof.is_char_print() {
                    if let Some(text) = string(&self.bytes[at..at + size]) {
                        return Ok(text);
                    }
                }
                let items = (0..count).map(|n| self.typed(arrayof, at + n * each, depth + 1));
                Ok(list(items.collect::<Result<_, _>>()?, depth))
            }
            DatatypeKind::Struct { field, bitfield } => {
                // The bits some member has.
                let mut covered = vec![0u8; size];
                let mut items = Vec::new();
                for field in field {
                    let (from, width) = (field.offset as usize, field.field_type.get_size() as usize);
                    if from + width > size || !identifier(&field.name) {
                        return Err("C cannot name every member of its type");
                    }
                    covered[from..from + width].fill(0xff);
                    items.push(format!(".{} = {}", field.name, self.typed(&field.field_type, at + from, depth + 1)?));
                }
                for bits in bitfield {
                    let (from, width) = (bits.byte_offset as usize, bits.byte_size as usize);
                    let (low, count) = (bits.least_sig_bit as usize, bits.num_bits as usize);
                    if from + width > size || width > 8 || low + count > 8 * width || !identifier(&bits.name) {
                        return Err("C cannot name every member of its type");
                    }
                    let mut value = 0u64;
                    for bit in low..low + count {
                        let byte = from + if bits.is_big_endian { width - 1 - bit / 8 } else { bit / 8 };
                        covered[byte] |= 1 << (bit % 8);
                        value |= u64::from(self.bytes[at + byte] >> (bit % 8) & 1) << (bit - low);
                    }
                    let negative = bits.field_type.get_metatype() == TYPE_INT && value >> (count - 1) == 1;
                    let value = if negative { i128::from(value) - (1 << count) } else { i128::from(value) };
                    items.push(format!(".{} = {value}", bits.name));
                }
                if self.bytes[at..at + size].iter().zip(&covered).any(|(byte, covered)| byte & !covered != 0) {
                    return Err("it sets bits no member of its type has");
                }
                Ok(list(items, depth))
            }
            DatatypeKind::Union { field } => {
                // One member is initialized, and C clears the rest.
                let zero_after = |from: usize| self.bytes[at + from..at + size].iter().all(|&byte| byte == 0);
                let held = field.iter().find(|field| {
                    let end = (field.offset + field.field_type.get_size()) as usize;
                    field.offset == 0 && identifier(&field.name) && end <= size && zero_after(end)
                });
                let field = held.ok_or("no one member of its union has all its bytes")?;
                Ok(list(vec![format!(".{} = {}", field.name, self.typed(&field.field_type, at, depth + 1)?)], depth))
            }
            DatatypeKind::Pointer { ptrto, .. } => {
                let text = (self.cast)(ty);
                if ptrto.get_metatype() == TYPE_CODE && (1..=8).contains(&size) {
                    let target = self.number(at, size).checked_mul(self.code_unit);
                    if let Some(name) = target.filter(|&at| at != 0).and_then(|at| self.functions.get(&at)) {
                        return Ok(format!("({text}){name}"));
                    }
                }
                self.pointer(&text, at, size)
            }
            DatatypeKind::Enum { namemap } if size <= 8 => {
                let value = self.number(at, size);
                match namemap.get(&value) {
                    Some(name) => Ok(name.clone()),
                    None => Ok(format!("({}){value:#x}", (self.cast)(ty))),
                }
            }
            _ => match ty.get_metatype() {
                TYPE_INT => self.integer(at, size, true),
                TYPE_UINT | TYPE_UNKNOWN => self.integer(at, size, false),
                TYPE_FLOAT => self.float(at, size),
                TYPE_BOOL if size == 1 && self.bytes[at] < 2 => Ok(self.bytes[at].to_string()),
                _ => Err("its type has no initializer here"),
            },
        }
    }
}

/// A string literal for characters that end in zeros.
fn string(bytes: &[u8]) -> Option<String> {
    let length = bytes.iter().position(|&byte| byte == 0)?;
    if length == 0 || length > MAX_STRING || bytes[length..].iter().any(|&byte| byte != 0) {
        return None;
    }
    let mut out = "\"".to_string();
    for &byte in &bytes[..length] {
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            // A second question mark could start a trigraph.
            b'?' if out.ends_with('?') => out.push_str("\\?"),
            b'"' | b'\\' => out.extend(['\\', byte as char]),
            b' '..=b'~' => out.push(byte as char),
            _ => return None,
        }
    }
    out.push('"');
    Some(out)
}

/// A braced list on one line, or on several if it is long.
fn list(items: Vec<String>, depth: usize) -> String {
    let length: usize = items.iter().map(|item| item.len() + 2).sum();
    if length + 4 * depth <= WIDTH && !items.iter().any(|item| item.contains('\n')) {
        return format!("{{{}}}", items.join(", "));
    }
    let indent = "    ".repeat(depth + 1);
    let mut out = "{".to_string();
    let mut column = WIDTH;
    for item in items {
        // An aggregate gets a line of its own.
        if column + item.len() + 2 > WIDTH || item.contains('{') {
            let _ = write!(out, "\n{indent}");
            column = indent.len();
        } else {
            out.push(' ');
        }
        column += item.len() + 2;
        let _ = write!(out, "{item},");
    }
    out.pop();
    let _ = write!(out, "\n{}}}", "    ".repeat(depth));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(bytes: &[u8], big: bool, check: impl Fn(&Values)) {
        check(&Values { cast: &|_| String::new(), code_unit: 1, bytes, big, functions: &BTreeMap::new() });
    }

    #[test]
    fn a_number_keeps_the_byte_order_of_its_memory() {
        for (big, unsigned, signed) in [(false, "0xfe12", "-494"), (true, "0x12fe", "4862")] {
            values(&[0x12, 0xfe], big, |v| {
                assert_eq!(v.text("unsigned short", true).unwrap(), unsigned);
                assert_eq!(v.text("short", true).unwrap(), signed);
                assert_eq!(v.text("char *", false).unwrap(), format!("(char *){unsigned}"));
            });
        }
        values(&[0, 0, 0, 0x80], false, |v| {
            assert_eq!(v.text("int", true).unwrap(), "(-2147483647 - 1)");
            assert_eq!(v.text("float", false).unwrap(), "-0.0f");
        });
        values(&[0, 0, 0xc0, 0x7f], false, |v| assert!(v.text("float", false).is_err()));
        values(&[1, 2, 3], false, |v| {
            assert!(v.text("undefined3", true).is_err());
            assert_eq!(v.text("undefined1 [3]", false).unwrap(), "{0x1, 0x2, 0x3}");
            assert!(v.text("char []", false).is_err());
        });
    }

    #[test]
    fn only_text_that_ends_in_zeros_is_a_string() {
        assert_eq!(string(b"a\"??\0\0").as_deref(), Some("\"a\\\"?\\?\""));
        for other in [&b"abc"[..], b"\0\0", b"a\0b\0", b"a\x80\0"] {
            assert_eq!(string(other), None, "{other:?}");
        }
    }
}
