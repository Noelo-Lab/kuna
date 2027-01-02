//! C definitions of the DATA objects, with the values they start with.
//!
//! Each definition fixes the DATA address (`_at`). That decides the bank too: the
//! compiler documents no bank specifier beside `_at`, and the locator would count
//! the address from the start of the bank. A comment keeps the declared one.
//!
//! An object without an initializer at a fixed address is reserved storage: the
//! compiler neither clears nor fills it. So an object whose contents are not all
//! known gets no initializer, and a comment gives the words that are. An address
//! in an initializer is written as the object or function it is; anything else
//! keeps its number.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::rc::Rc;

use kuna_analysis::loader::carmel_image::startup::Word;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::dtype::{type_metatype, Datatype, DatatypeKind};
use kuna_decomp::kuna_wordc::{declaration, members, Member};
use kuna_decomp::varnode::varnode_flags;

use super::{Address, ConsoleProgram, KunaError, KunaResult, Space};
use crate::kuna_projectfunctionnames::{free_global_name, identifier};

const WORD: i32 = Space::Data.word_bytes() as i32;
/// Columns after which a list is broken into lines.
const WIDTH: usize = 96;
/// Characters of a string literal. A longer text is a list.
const MAX_STRING: usize = 200;

/// The C text of a value, or why C has none.
type Value = Result<String, &'static str>;

struct Object {
    name: String,
    word: usize,
    words: usize,
    ty: Rc<Datatype>,
    bank: Option<&'static str>,
    /// Why there is no definition.
    refused: Option<&'static str>,
}

struct Writer<'a> {
    arch: &'a Architecture,
    data: &'a [Word],
    /// In address order.
    objects: Vec<Object>,
    /// C names of the exported functions, by byte offset in CODE.
    functions: &'a BTreeMap<u64, String>,
    /// Objects some initializer refers to.
    referenced: BTreeSet<usize>,
    /// Whether the current object can hold string literals.
    strings: bool,
}

impl ConsoleProgram {
    /// The definitions of the typed DATA objects, all of them or those at the
    /// byte offsets `only`, and of the untyped `words` the exported C names.
    /// Empty for other programs. `functions` are the C names the export defines,
    /// by byte offset.
    pub fn data_definitions(
        &mut self,
        functions: &BTreeMap<u64, String>,
        only: Option<&BTreeSet<u64>>,
        words: &BTreeMap<u64, String>,
    ) -> KunaResult<String> {
        if !kuna_decomp::kuna_wordc::applies(self.arch()) {
            return Ok(String::new());
        }
        self.commit_pending_analysis()?;
        let image = self.located.as_ref();
        let arch = self.arch();
        let db = &arch.symboltab;
        let global = db.get_global_scope().ok_or_else(|| KunaError::lowlevel("missing global scope"))?;
        let space = arch.manage().get_space_by_name(Space::Data.name())
            .ok_or_else(|| KunaError::lowlevel("missing Carmel DATA space"))?;
        let mut specs = db.scope_space_symbol_specs(global, space.get_index() as usize);
        specs.retain(|(_, ty, _, flags)| {
            flags & varnode_flags::typelock != 0 && ty.get_size() > 0 && ty.get_metatype() != type_metatype::TYPE_CODE
        });
        // A locked object owns its whole range, even when only a selection is printed.
        let mut covered = BTreeMap::new();
        if !words.is_empty() {
            for (_, ty, addr, _) in &specs {
                let at = addr.get_offset();
                let end = covered.entry(at).or_insert(at);
                *end = (*end).max(at + ty.get_size() as u64);
            }
        }
        let limit = Space::Data.words() as usize;
        let mut objects: Vec<Object> = specs.into_iter()
            .filter(|(_, _, addr, _)| only.is_none_or(|only| only.contains(&addr.get_offset())))
            .map(|(name, ty, addr, _)| {
                let (at, size) = (addr.get_offset(), ty.get_size());
                let whole = at % WORD as u64 == 0 && size % WORD == 0;
                Object {
                    refused: match () {
                        _ if !whole => Some("it does not cover whole words"),
                        _ if at / WORD as u64 + (size / WORD) as u64 > limit as u64 => Some("it runs beyond DATA"),
                        _ if !identifier(&name) => Some("its name is not a C identifier"),
                        _ => None,
                    },
                    word: (at / WORD as u64) as usize,
                    words: (size as u32).div_ceil(WORD as u32) as usize,
                    bank: image.and_then(|image| image.banks.get(&at)).map(|&(_, bank)| bank),
                    name,
                    ty,
                }
            })
            .collect();
        if !words.is_empty() {
            let word = kuna_decomp::kuna_worddata::object_type(arch).ok_or_else(|| KunaError::lowlevel("missing word type"))?;
            let mut ranges = covered.into_iter().peekable();
            let mut end = 0;
            for (&at, name) in words {
                while let Some((_, next)) = ranges.next_if(|&(base, _)| base <= at) {
                    end = end.max(next);
                }
                if at < end || !at.is_multiple_of(WORD as u64) || at / WORD as u64 >= limit as u64 {
                    continue;
                }
                objects.push(Object {
                    name: name.clone(), word: (at / WORD as u64) as usize, words: 1, ty: Rc::clone(&word), bank: None, refused: None,
                });
            }
        }
        // Only a flat raw image lacks a space-aware loader.
        let contents: Cow<'_, [Word]> = match image {
            Some(image) => Cow::Borrowed(&image.contents),
            None if self.raw_address_units.is_some() && self.memory_map.is_none() => Cow::Borrowed(&[]),
            None => {
                let mut data = Vec::new();
                let mut bytes = Vec::new();
                for object in &objects {
                    for word in object.word..(object.word + object.words).min(limit) {
                        let at = Address::new(Rc::clone(space), word as u64 * WORD as u64);
                        if self.read_bytes_into_at(&at, WORD as usize, &mut bytes) {
                            if data.len() <= word {
                                data.resize(word + 1, Word::Unknown);
                            }
                            data[word] = Word::Stated(u16::from_le_bytes([bytes[0], bytes[1]]));
                        }
                    }
                }
                Cow::Owned(data)
            }
        };
        objects.sort_by(|a, b| (a.word, &a.name).cmp(&(b.word, &b.name)));
        let mut expressible = HashMap::new();
        for object in &mut objects {
            if object.refused.is_none() && !fits(&object.ty, &mut expressible) {
                object.refused = Some("C does not give its type this layout");
            }
        }
        // The one that reaches furthest so far can overlap any later one.
        let mut last = 0;
        for n in 1..objects.len() {
            if objects[n].word < objects[last].word + objects[last].words {
                for overlapped in [last, n] {
                    objects[overlapped].refused = Some("it shares words with another object");
                }
            }
            if objects[n].word + objects[n].words > objects[last].word + objects[last].words {
                last = n;
            }
        }
        let mut writer = Writer {
            arch, data: &contents, objects, functions, referenced: BTreeSet::new(), strings: false,
        };
        let mut text = writer.text(image.is_some() && only.is_none());
        if image.is_some_and(|image| image.startup_failed) && !text.is_empty() {
            text.insert_str(0, "/* Invalid startup table: DATA values below are load-time values only. */\n");
        }
        Ok(text)
    }
}

/// Whether the C compiler gives `ty` its size and every member its place.
fn fits(ty: &Rc<Datatype>, known: &mut HashMap<*const Datatype, bool>) -> bool {
    use type_metatype::*;
    if let Some(&fits) = known.get(&Rc::as_ptr(ty)) {
        return fits;
    }
    let size = ty.get_size();
    let result = match &ty.kind {
        DatatypeKind::Array { arrayof, arraysize } => {
            *arraysize > 0 && arrayof.get_size().checked_mul(*arraysize) == Some(size) && fits(arrayof, known)
        }
        DatatypeKind::Struct { .. } => !ty.is_incomplete() && members(ty, WORD).is_some_and(|members| {
            members.iter().all(|member| match member {
                Member::Field(field) => fits(&field.field_type, known),
                // Any other type of a bit field is an error.
                Member::Bits(field) => {
                    let ty = &field.field_type;
                    ty.get_size() == WORD && ty.is_core_type() && !ty.is_char_print()
                        && matches!(ty.get_metatype(), TYPE_INT | TYPE_UINT)
                }
                Member::Padding { .. } | Member::Gap { .. } => true,
            })
        }),
        DatatypeKind::Union { field } => {
            !ty.is_incomplete() && field.iter().all(|field| field.offset == 0 && fits(&field.field_type, known))
                && field.iter().map(|field| field.field_type.get_size()).max() == Some(size)
        }
        DatatypeKind::Pointer { ptrto, .. } => size == if ptrto.get_metatype() == TYPE_CODE { 2 * WORD } else { WORD },
        DatatypeKind::Enum { .. } => size == WORD,
        _ => match ty.get_metatype() {
            TYPE_INT | TYPE_UINT => matches!(size, 2 | 4),
            TYPE_UNKNOWN => matches!(size, 2 | 4 | 6),
            TYPE_FLOAT => matches!(size, 4 | 8),
            _ => false,
        },
    };
    known.insert(Rc::as_ptr(ty), result);
    result
}

/// A string literal before a union can make the target compiler emit
/// an extra word or reject the initializer. Use character lists instead.
fn has_union(ty: &Rc<Datatype>, seen: &mut HashSet<*const Datatype>) -> bool {
    match &ty.kind {
        DatatypeKind::Union { .. } => true,
        DatatypeKind::Array { arrayof, .. } => has_union(arrayof, seen),
        DatatypeKind::Struct { field, .. } => {
            seen.insert(Rc::as_ptr(ty)) && field.iter().any(|field| has_union(&field.field_type, seen))
        }
        _ => false,
    }
}

impl Writer<'_> {
    fn text(&mut self, whole: bool) -> String {
        let mut body = String::new();
        for n in 0..self.objects.len() {
            let object = &self.objects[n];
            let (word, words) = (object.word, object.words);
            if let Some(why) = object.refused {
                let name = object.name.replace("*/", "* /");
                let _ = writeln!(body, "/* {name}, {words} words at DATA:{word:#x}, is not defined: {why}{} */",
                    self.known_words(word, words));
                continue;
            }
            let ty = Rc::clone(&object.ty);
            self.strings = !has_union(&ty, &mut HashSet::new());
            let known = self.range(word, words).iter().filter(|word| word.value().is_some()).count();
            let value = match known {
                0 => Err("is not in the image"),
                _ if known < words => Err("is known only in part"),
                _ => self.value(&ty, word, 0),
            };
            let mut note = self.objects[n].bank.map(|bank| format!("declared {bank}")).into_iter().collect::<Vec<_>>();
            let _ = write!(body, "{} _at({word:#x})", self.declared(n));
            match value {
                Ok(value) => { let _ = write!(body, " = {value}"); }
                Err(why) => note.push(format!("initial value {why}{}", self.known_words(word, words))),
            }
            body.push(';');
            if !note.is_empty() {
                let _ = write!(body, " /* {} */", note.join("; "));
            }
            body.push('\n');
        }
        if whole {
            self.undeclared(&mut body);
        }
        if body.is_empty() {
            return body;
        }
        let mut out = "/* DATA objects at their word addresses */\n".to_string();
        for &n in &self.referenced {
            let _ = writeln!(out, "extern {};", self.declared(n));
        }
        out.push_str(&body);
        out
    }

    fn declared(&self, n: usize) -> String {
        declaration(self.arch, &self.objects[n].ty, &self.objects[n].name)
    }

    fn range(&self, word: usize, words: usize) -> &[Word] {
        &self.data[word.min(self.data.len())..(word + words).min(self.data.len())]
    }

    /// The known words of a range for a comment, `?` for the others.
    fn known_words(&self, word: usize, words: usize) -> String {
        let range = self.range(word, words);
        if range.iter().all(|word| word.value().is_none()) {
            return String::new();
        }
        let mut out = ":".to_string();
        for n in 0..words.min((Space::Data.words() as usize).saturating_sub(word)) {
            out.push_str(if words > 12 && n % 12 == 0 { "\n  " } else { " " });
            match range.get(n).and_then(|word| word.value()) {
                Some(value) => { let _ = write!(out, "{value:#06x}"); }
                None => out.push('?'),
            }
        }
        out
    }

    /// Backing storage for numeric pointers, not a claim about source-level array bounds.
    /// A cleared range alone is not evidence of a loaded object.
    fn undeclared(&self, out: &mut String) {
        let mut objects = self.objects.iter().peekable();
        let (mut covered, mut word) = (0, 0);
        let mut free = |word: usize| {
            while let Some(object) = objects.next_if(|object| object.word <= word) {
                covered = covered.max(object.word + object.words);
            }
            word >= covered && matches!(self.data[word], Word::Stated(_))
        };
        while word < self.data.len() {
            let start = word;
            while word < self.data.len() && free(word) {
                word += 1;
            }
            let mut at = start;
            while at < word {
                // Do not place a single array across the two DATA port zones.
                let end = if at < 0x8000 { word.min(0x8000) } else { word };
                let name = free_global_name(self.arch, format!("data_words_{at:x}"));
                let last = (at..end).rfind(|&i| self.at(i) != 0).unwrap_or(at);
                let values = list((at..=last).map(|i| format!("{:#x}", self.at(i))).collect(), 0);
                let _ = writeln!(out, "unsigned int {name}[{}] _at({at:#x}) = {values};", end - at);
                at = end;
            }
            word += 1;
        }
    }

    fn at(&self, word: usize) -> u16 {
        self.data[word].value().expect("a known word")
    }

    fn long(&self, word: usize) -> u32 {
        u32::from(self.at(word)) | u32::from(self.at(word + 1)) << 16
    }

    fn is_zero(&self, word: usize, words: usize) -> bool {
        (word..word + words).all(|word| self.at(word) == 0)
    }

    /// The initializer of a `ty` at `word`, all of whose words are known.
    fn value(&mut self, ty: &Rc<Datatype>, word: usize, depth: usize) -> Value {
        use type_metatype::*;
        let words = (ty.get_size() / WORD) as usize;
        match &ty.kind {
            DatatypeKind::Array { arrayof, .. } => {
                if self.strings && arrayof.is_char_print() && arrayof.get_size() == WORD {
                    if let Some(text) = self.string(word, words) {
                        return Ok(text);
                    }
                }
                let size = (arrayof.get_size() / WORD) as usize;
                // C fills the rest with zeros.
                let used = (1..words / size).rev().find(|&n| !self.is_zero(word + n * size, size)).unwrap_or(0) + 1;
                let items = (0..used).map(|n| self.value(arrayof, word + n * size, depth + 1)).collect::<Result<_, _>>()?;
                Ok(list(items, depth))
            }
            DatatypeKind::Struct { .. } => {
                let mut items = Vec::new();
                for member in members(ty, WORD).expect("a checked layout") {
                    items.push(match member {
                        Member::Field(field) => {
                            self.value(&field.field_type, word + (field.offset / WORD) as usize, depth + 1)?
                        }
                        Member::Padding { offset, size } => {
                            let start = word + (offset / WORD) as usize;
                            list((start..start + (size / WORD) as usize).map(|at| self.at(at).to_string()).collect(), depth + 1)
                        }
                        Member::Bits(field) => {
                            let value = self.bits(word, field.byte_offset * 8 + field.least_sig_bit, field.num_bits);
                            if field.field_type.get_metatype() == TYPE_INT && value >> (field.num_bits - 1) != 0 {
                                (i32::from(value) - (1 << field.num_bits)).to_string()
                            } else {
                                value.to_string()
                            }
                        }
                        Member::Gap { start, bits, .. } if self.bits(word, start, bits) != 0 => {
                            return Err("sets bits without a name");
                        }
                        Member::Gap { .. } => continue,
                    });
                }
                Ok(list(items, depth))
            }
            DatatypeKind::Union { field } => {
                // C can only initialize the first member.
                let first = &field[0].field_type;
                let size = (first.get_size() / WORD) as usize;
                if !self.is_zero(word + size, words - size) {
                    return Err("is not that of the first member of a union");
                }
                Ok(list(vec![self.value(&Rc::clone(first), word, depth + 1)?], depth))
            }
            DatatypeKind::Pointer { ptrto, .. } if ptrto.get_metatype() == TYPE_CODE => {
                let target = self.long(word);
                let function = self.functions.get(&(u64::from(target) * Space::Code.word_bytes() as u64));
                Ok(match function {
                    _ if target == 0 => "0".to_string(),
                    Some(name) => format!("({}){name}", declaration(self.arch, ty, "")),
                    None => format!("({}){target:#x}", declaration(self.arch, ty, "")),
                })
            }
            DatatypeKind::Pointer { .. } => {
                let target = usize::from(self.at(word));
                if target == 0 {
                    return Ok("0".to_string());
                }
                let to = ty.get_ptr_to().expect("a pointer");
                Ok(self.object_at(target, &to)
                    .unwrap_or_else(|| format!("({}){target:#x}", declaration(self.arch, ty, ""))))
            }
            DatatypeKind::Enum { namemap } => {
                let value = self.at(word);
                Ok(namemap.get(&value.into()).cloned()
                    .unwrap_or_else(|| format!("({}){}", declaration(self.arch, ty, ""), value as i16)))
            }
            _ => match (ty.get_metatype(), words) {
                (TYPE_INT, 1) => Ok((self.at(word) as i16).to_string()),
                (TYPE_INT, 2) => Ok((self.long(word) as i32).to_string()),
                (TYPE_UINT | TYPE_UNKNOWN, 1) => Ok(format!("{:#x}", self.at(word))),
                (TYPE_UINT | TYPE_UNKNOWN, 2) => Ok(format!("{:#x}UL", self.long(word))),
                (TYPE_UNKNOWN, 3) => {
                    let words: Vec<_> = (word..word + 3).map(|word| format!("{:#x}", self.at(word))).collect();
                    Ok(format!("{{{{{}}}}}", words.join(", ")))
                }
                (TYPE_FLOAT, 2) => single(f32::from_bits(self.long(word))),
                (TYPE_FLOAT, 4) => {
                    double(f64::from_bits(u64::from(self.long(word)) | u64::from(self.long(word + 2)) << 32))
                }
                _ => Err("has no C form"),
            },
        }
    }

    /// `count` bits, at most a word of them and in one word.
    fn bits(&self, word: usize, start: i32, count: i32) -> u16 {
        let bits = WORD * 8;
        let value = self.at(word + (start / bits) as usize) >> (start % bits);
        if count < bits { value & ((1 << count) - 1) } else { value }
    }

    /// The object or the part of one of type `to` at DATA word `target`.
    fn object_at(&mut self, target: usize, to: &Rc<Datatype>) -> Option<String> {
        let n = self.objects.partition_point(|object| object.word <= target).checked_sub(1)?;
        let object = &self.objects[n];
        if object.refused.is_some() || target >= object.word + object.words {
            return None;
        }
        let place = part(&object.ty, (target - object.word) as i32 * WORD, to, object.name.clone())?;
        self.referenced.insert(n);
        Some(format!("&{place}"))
    }

    /// A string literal for characters that end in zeros.
    fn string(&self, word: usize, words: usize) -> Option<String> {
        let length = (0..words).find(|&n| self.at(word + n) == 0)?;
        if length == 0 || length > MAX_STRING || !self.is_zero(word + length, words - length) {
            return None;
        }
        let mut out = "\"".to_string();
        for n in 0..length {
            match u8::try_from(self.at(word + n)).ok()? {
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                // A second question mark could start a trigraph.
                b'?' if out.ends_with('?') => out.push_str("\\?"),
                c @ (b'"' | b'\\') => out.extend(['\\', c as char]),
                c @ b' '..=b'~' => out.push(c as char),
                _ => return None,
            }
        }
        out.push('"');
        Some(out)
    }
}

/// The part of `object`, a `ty`, that is a `to` at byte `offset`.
fn part(ty: &Rc<Datatype>, offset: i32, to: &Rc<Datatype>, object: String) -> Option<String> {
    let same = Rc::ptr_eq(ty, to) || (!ty.get_name().is_empty() && ty.get_name() == to.get_name());
    if offset == 0 && same {
        return Some(object);
    }
    match &ty.kind {
        DatatypeKind::Array { arrayof, .. } => {
            let size = arrayof.get_size();
            part(arrayof, offset % size, to, format!("{object}[{}]", offset / size))
        }
        DatatypeKind::Struct { field, .. } => {
            let field = field.iter().find(|f| (f.offset..f.offset + f.field_type.get_size()).contains(&offset))?;
            part(&field.field_type, offset - field.offset, to, format!("{object}.{}", field.name))
        }
        _ => None,
    }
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
        if column + item.len() + 2 > WIDTH || item.starts_with('{') {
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

/// A `double` constant with exactly this value. The compiler refuses constants
/// below the normal range.
fn double(value: f64) -> Value {
    if value == 0.0 || value.is_normal() { Ok(format!("{value:?}")) } else { Err("is not a floating-point constant") }
}

/// The same for a `float`, whose constant is a `double` that C then rounds.
fn single(value: f32) -> Value {
    if value != 0.0 && !value.is_normal() {
        return Err("is not a floating-point constant");
    }
    let short = format!("{value:?}");
    let exact = short.parse::<f64>().is_ok_and(|rounded| (rounded as f32).to_bits() == value.to_bits());
    if exact { Ok(short) } else { double(value.into()) }
}
