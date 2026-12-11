//! Go `string` syntax for verified joined string arguments (`gostringargs`).

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::kuna_langtypes::SpellCtx;
use crate::printc::{declarator_parts, op_key, tokens, vn_key, PrintC};
use crate::printlanguage::{Atom, SyntaxHighlight, TagType};

/// How a read of part of a string value prints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    /// `T(len(s))`, or `T(uint64(len(s)) >> k)` for a narrower read.
    Length,
    /// `unsafe.StringData(s)`, converted to the word's type.
    Data,
    /// `T(uintptr(unsafe.Pointer(unsafe.StringData(s))) >> k)`.
    DataBits,
    /// Any other read: the bytes at its offset of a copy of the header.
    Window,
}

/// A Go struct with the string header's exact layout, for in-place word access.
const HEADER: &str = "struct { data *byte; len int64 }";

/// The data pointer and length types of a validated string argument layout.
pub(crate) fn fields(cx: &SpellCtx, ty: &Datatype) -> Option<[Rc<Datatype>; 2]> {
    if ty.get_metatype() != type_metatype::TYPE_STRUCT || ty.get_size() != 16 {
        return None;
    }
    cx.go_string_types
        .as_ref()?
        .kuna_lang_facet(ty.get_name())?
        .go_string_fields(ty)
}

/// A function literal that reinterprets a 16-byte value as a string or a
/// string as another 16-byte type. Go converts neither way, and `string(x)`
/// of a byte array would read the header bytes as text.
pub(crate) fn reinterpretation(cx: &SpellCtx, target: &Rc<Datatype>, source: &Rc<Datatype>) -> Option<String> {
    let into = fields(cx, target).is_some();
    if into == fields(cx, source).is_some() || target.get_size() != 16 || source.get_size() != 16 {
        return None;
    }
    use crate::kuna_langtypes::TypeSpeller;
    let spell = |ty: &Rc<Datatype>| crate::kuna_langgo::GO_SPELLER.declarator(cx, ty).0;
    let (to, from) = (spell(target), spell(source));
    Some(format!("func(value {from}) {to} {{ return *(*{to})(unsafe.Pointer(&value)) }}"))
}

/// The string an inlined indirect call `value` has in Go when its target was
/// typed as a function returning the string layout: the printed call is a
/// string even where its output still holds the sixteen raw bytes.
pub(crate) fn called_string(cx: &SpellCtx, fd: &Funcdata, value: VarnodeId) -> Option<Rc<Datatype>> {
    let node = fd.vbank().get(value)?;
    let def = node.get_def().filter(|_| node.is_implied())?;
    let call = fd.obank().get(def).filter(|o| o.code() == OpCode::CPUI_CALLIND)?;
    let target = fd.kuna_call_target_type(def).unwrap_or_else(|| fd.vn_type_read_facing(call.get_in(0).unwrap(), def));
    let code = target.get_ptr_to()?;
    let output = code.get_code_prototype()?.get_output_type()?;
    fields(cx, output).map(|_| Rc::clone(output))
}

impl PrintC {
    /// `len(s)` for the length word and `unsafe.StringData(s)` for the data word.
    /// A narrower integer read inside one word is that word shifted and
    /// converted; any other read is a raw window over a copy of the string.
    pub(crate) fn push_go_string_projection(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
    ) -> bool {
        let Some(operation) = fd.obank().get(op) else {
            return false;
        };
        let (Some(output), Some(input), Some(offset)) = (
            operation.get_out(),
            operation.get_in(0),
            operation.get_in(1),
        ) else {
            return false;
        };
        let (Some(value), Some(offset), Some(result)) = (
            fd.vbank().get(input),
            fd.vbank().get(offset).filter(|vn| vn.is_constant()),
            fd.vbank().get(output),
        ) else {
            return false;
        };
        let (offset, size) = (offset.get_offset(), result.get_size() as u64);
        if value.get_size() != 16 || value.is_constant() || value.is_volatile() || size == 0 || offset + size > 16 {
            return false;
        }
        let Some([data, _]) = fields(&self.rt_ctx, &self.go_value_type(fd, arch, input, op)) else {
            return false;
        };
        let target = fd.vn_type_def_facing(output);
        let integer = target.get_size() as u64 == size && matches!(
            target.get_metatype(),
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
        );
        let shift = (offset % 8) * 8;
        let form = if offset % 8 + size > 8 {
            Projection::Window
        } else if offset == 0 && size == 8 && target.get_size() == 8 {
            Projection::Data
        } else if !integer {
            Projection::Window
        } else if offset >= 8 {
            Projection::Length
        } else {
            Projection::DataBits
        };
        match form {
            Projection::Window => self.push_go_string_window(&target, offset, op),
            Projection::Data => {
                if !matches!(target.compare(&data, 10), Ok(0)) {
                    self.push_go_conversion(&target, &data, op);
                }
                self.push_go_call("unsafe.StringData", op);
            }
            Projection::Length | Projection::DataBits => {
                self.push_cast_open(&target, op);
                if shift != 0 {
                    self.push_op(&tokens::SHIFT_RIGHT, Some(op_key(op)));
                }
                if form == Projection::Length {
                    if shift != 0 {
                        self.push_go_call("uint64", op);
                    }
                    self.push_go_call("len", op);
                } else {
                    self.push_go_call("uintptr", op);
                    self.push_go_call("unsafe.Pointer", op);
                    self.push_go_call("unsafe.StringData", op);
                }
            }
        }
        self.push_vn_ir(fd, arch, input, op);
        if shift != 0 && matches!(form, Projection::Length | Projection::DataBits) {
            self.push_constant_ir(shift, 4, op);
        }
        true
    }

    /// `func(value string) T { return *(*T)(unsafe.Add(unsafe.Pointer(&value), off)) }(s)`:
    /// the bytes at `offset` of the string header, read from a copy so the
    /// string is evaluated once and need not be addressable.
    fn push_go_string_window(&mut self, target: &Rc<Datatype>, offset: u64, op: OpId) {
        use crate::kuna_langtypes::TypeSpeller;
        let to = crate::kuna_langgo::GO_SPELLER.declarator(&self.rt_ctx, target).0;
        self.push_go_call(
            &format!("func(value string) {to} {{ return *(*{to})(unsafe.Add(unsafe.Pointer(&value), {offset})) }}"),
            op,
        );
    }

    /// A 16-byte value printed where a string is expected: the zero extension
    /// of zero is `""`, of another data word the zero-length header over it,
    /// and an implied PIECE of two words is the header they form (the exact
    /// literal when both are constant).
    pub(crate) fn push_go_string_words(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        value: VarnodeId,
        op: OpId,
        target: &Datatype,
    ) -> bool {
        let Some([data, len]) = fields(&self.rt_ctx, target) else {
            return false;
        };
        let Some(node) = fd.vbank().get(value) else {
            return false;
        };
        let Some(def) = node.get_def().and_then(|def| fd.obank().get(def)) else {
            return false;
        };
        if node.get_size() != 16 || !node.is_implied() || node.is_volatile() {
            return false;
        }
        match def.code() {
            OpCode::CPUI_INT_ZEXT => {
                let Some(input) = def.get_in(0).filter(|&input| fd.vbank().get(input).is_some_and(|vn| vn.get_size() == 8)) else {
                    return false;
                };
                if fd.vbank().get(input).is_some_and(|vn| vn.is_constant() && vn.get_offset() == 0) {
                    self.push_atom(&Atom::with_op("\"\"".to_string(), TagType::OpToken, SyntaxHighlight::const_color, op_key(op)));
                } else {
                    // A zero length over a data word: the header with its pointer kept.
                    self.push_go_header_open(op);
                    self.push_go_value_as(fd, arch, input, op, &data);
                    self.push_atom(&Atom::with_op("0".to_string(), TagType::OpToken, SyntaxHighlight::const_color, op_key(op)));
                }
                true
            }
            OpCode::CPUI_PIECE => match (def.get_in(0), def.get_in(1)) {
                (Some(high), Some(low)) => self.push_go_string_header(fd, arch, op, high, low, &data, &len),
                _ => false,
            },
            _ => false,
        }
    }

    /// A word of a named string variable. A write goes through the equivalent
    /// header layout of the addressable variable; a read projects the value.
    /// Any other access to the variable's bytes is a raw window over it.
    pub(crate) fn push_go_string_word(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        name: &str,
        symbol: &Rc<Datatype>,
        offset: i32,
        vn: VarnodeId,
        op: OpId,
    ) -> bool {
        let Some(fields) = fields(&self.rt_ctx, symbol) else {
            return false;
        };
        let Some(value) = fd.vbank().get(vn) else {
            return false;
        };
        let size = value.get_size();
        if offset < 0 || size <= 0 || size >= 16 || offset + size > 16 || value.is_volatile() {
            return false;
        }
        let write = fd.obank().get(op).and_then(|operation| operation.get_out()) == Some(vn);
        let actual = if write {
            fd.vn_type_def_facing(vn)
        } else {
            self.go_value_type(fd, arch, vn, op)
        };
        let spelling = |ty: &Rc<Datatype>| declarator_parts(ty, self.rt_ctx.clone()).0;
        let word = size == 8 && matches!(offset, 0 | 8);
        let field = &fields[(offset / 8).min(1) as usize];
        if word && write && spelling(&actual) == spelling(field) {
            self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
            self.push_header_view(name, vn, op);
            self.push_atom(&Atom::with_op(
                ["data", "len"][(offset / 8) as usize].to_string(),
                TagType::OpToken,
                SyntaxHighlight::var_color,
                op_key(op),
            ));
            return true;
        }
        if word && !write && offset == 8 && matches!(
            actual.get_metatype(),
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
        ) {
            self.push_cast_open(&actual, op);
            self.push_go_call("len", op);
            self.push_variable(name, vn, op);
            return true;
        }
        if word && !write && offset == 0 {
            if spelling(&actual) != spelling(field) {
                self.push_go_conversion(&actual, field, op);
            }
            self.push_go_call("unsafe.StringData", op);
            self.push_variable(name, vn, op);
            return true;
        }
        let Ok(pointer) = arch.types().get_type_pointer(8, Rc::clone(&actual), 1) else {
            return false;
        };
        self.push_op(&tokens::DEREFERENCE, Some(op_key(op)));
        self.push_cast_open(&pointer, op);
        self.push_go_call("unsafe.Add", op);
        self.push_op(&tokens::COMMA, Some(op_key(op)));
        self.push_go_call("unsafe.Pointer", op);
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        self.push_variable(name, vn, op);
        self.push_constant_ir_fmt_sign(offset as u64, 0, op, crate::printc::display_format::NONE, false);
        true
    }

    /// A field of the string layout reached through a pointer, read through
    /// the equivalent header struct: `(*struct { ... })(unsafe.Pointer(p)).len`.
    pub(crate) fn push_go_string_member(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        base: VarnodeId,
        container: &Datatype,
        offset: i64,
        value: bool,
        object: Option<u32>,
    ) -> bool {
        if fields(&self.rt_ctx, container).is_none() || !matches!(offset, 0 | 8) {
            return false;
        }
        if !value {
            self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        }
        self.push_op(&tokens::OBJECT_MEMBER, Some(op_key(op)));
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax(format!("(*{HEADER})"), TagType::TypeToken, SyntaxHighlight::type_color));
        self.push_go_call("unsafe.Pointer", op);
        match object {
            Some(mods) => {
                self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
                self.push_vn_ir_m(fd, arch, base, op, mods);
            }
            None => self.push_vn_ir(fd, arch, base, op),
        }
        self.push_atom(&Atom::with_op(
            ["data", "len"][(offset / 8) as usize].to_string(),
            TagType::OpToken,
            SyntaxHighlight::var_color,
            op_key(op),
        ));
        true
    }

    /// `(*struct { data *byte; len int64 })(unsafe.Pointer(&name))`.
    fn push_header_view(&mut self, name: &str, vn: VarnodeId, op: OpId) {
        self.push_op(&tokens::FUNCTION_CALL, Some(op_key(op)));
        self.push_atom(&Atom::syntax(format!("(*{HEADER})"), TagType::TypeToken, SyntaxHighlight::type_color));
        self.push_go_call("unsafe.Pointer", op);
        self.push_op(&tokens::ADDRESSOF, Some(op_key(op)));
        self.push_variable(name, vn, op);
    }

    fn push_variable(&mut self, name: &str, vn: VarnodeId, op: OpId) {
        self.push_atom(&Atom::with_op_vn(
            name.to_string(),
            TagType::VarToken,
            SyntaxHighlight::var_color,
            op_key(op),
            vn_key(vn),
        ));
    }

    /// A string assembled from separate words keeps both words exactly.
    pub(crate) fn push_go_string_piece(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
    ) -> bool {
        let Some(operation) = fd.obank().get(op) else {
            return false;
        };
        if operation.code() != OpCode::CPUI_PIECE {
            return false;
        }
        let (Some(output), Some(high), Some(low)) = (
            operation.get_out(),
            operation.get_in(0),
            operation.get_in(1),
        ) else {
            return false;
        };
        let Some([data, len]) = fields(&self.rt_ctx, &fd.vn_type_def_facing(output)) else {
            return false;
        };
        self.push_go_string_header(fd, arch, op, high, low, &data, &len)
    }

    /// The literal of two constant words, or the header literal reinterpreted
    /// in place: no length or pointer check can panic, and each word is
    /// evaluated once, data first.
    #[allow(clippy::too_many_arguments)]
    fn push_go_string_header(
        &mut self,
        fd: &Funcdata,
        arch: &Architecture,
        op: OpId,
        high: VarnodeId,
        low: VarnodeId,
        data: &Rc<Datatype>,
        len: &Rc<Datatype>,
    ) -> bool {
        if [high, low]
            .iter()
            .any(|&input| fd.vbank().get(input).is_none_or(|vn| vn.get_size() != 8))
        {
            return false;
        }
        let constant = |input| fd.vbank().get(input).filter(|vn| vn.is_constant()).map(|vn| vn.get_offset());
        if let (Some(pointer), Some(size)) = (constant(low), constant(high)) {
            if let Some(text) = literal(arch, pointer, size) {
                self.push_atom(&Atom::with_op(text, TagType::OpToken, SyntaxHighlight::const_color, op_key(op)));
                return true;
            }
        }
        self.push_go_header_open(op);
        self.push_go_value_as(fd, arch, low, op, data);
        self.push_go_value_as(fd, arch, high, op, len);
        true
    }

    /// `*(*string)(unsafe.Pointer(&struct { data *byte; len int64 }{` with its
    /// close; the data word and then the length follow.
    fn push_go_header_open(&mut self, op: OpId) {
        static VIEW: crate::printlanguage::OpToken =
            crate::printc::op_token("", "}))", 2, 66, false, crate::printlanguage::TokenType::Postsurround, 0, 0);
        self.push_op(&VIEW, Some(op_key(op)));
        self.push_atom(&Atom::with_op(
            format!("*(*string)(unsafe.Pointer(&{HEADER}{{"),
            TagType::OpToken,
            SyntaxHighlight::no_color,
            op_key(op),
        ));
        self.push_op(&tokens::COMMA, Some(op_key(op)));
    }
}

/// The longest constant string read back from the image as a literal.
const MAX_LITERAL: u64 = 4096;

/// The exact Go literal of a constant header: `""` for the zero header, and
/// otherwise the bytes of a read-only image range. Pointer identity is not
/// reproduced; every other constant header keeps its raw words.
pub(crate) fn literal(arch: &Architecture, pointer: u64, size: u64) -> Option<String> {
    use std::fmt::Write;
    if pointer == 0 && size == 0 {
        return Some("\"\"".to_string());
    }
    if size == 0 || size > MAX_LITERAL || pointer == 0 {
        return None;
    }
    let space = arch.manage().get_default_data_space()?;
    let address = kuna_base::address::Address::new(std::rc::Rc::clone(space), pointer);
    let end = pointer.checked_add(size - 1)?;
    let last = kuna_base::address::Address::new(std::rc::Rc::clone(space), end);
    if end > space.get_highest()
        || !arch.is_global_read_only(&address, i32::try_from(size).ok()?)
        || !arch.is_global_read_only(&address, 1)
        || !arch.is_global_read_only(&last, 1)
    {
        return None;
    }
    let mut bytes = vec![0u8; size as usize];
    arch.translate().loader_rc().borrow_mut().load_fill(&mut bytes, &address).ok()?;
    let mut text = String::with_capacity(bytes.len() + 2);
    text.push('"');
    for byte in bytes {
        match byte {
            b'"' => text.push_str("\\\""),
            b'\\' => text.push_str("\\\\"),
            0x20..=0x7e => text.push(byte as char),
            b'\n' => text.push_str("\\n"),
            b'\t' => text.push_str("\\t"),
            _ => {
                let _ = write!(text, "\\x{byte:02x}");
            }
        }
    }
    text.push('"');
    Some(text)
}
