//! Port of `org/jetbrains/java/decompiler/util/TextBuffer.java`.
//!
//! The text is kept as UTF-16 units, so every offset, length and line width is
//! the Java one. The tree of newline groups lives in a per-buffer arena (index 0
//! is the root). As in Java, appending a buffer shares its replacement records
//! with the copy, so a later shift of either buffer moves both (`Clone` shares
//! them the same way). The GC-driven `DebugTrace` leak checker is not ported,
//! and Java `assert`s (disabled at run time) are not either.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use crate::annotation_exprent::AnnotationExprent;
use crate::decompiler_context::DecompilerContext;
use crate::expr_processor::ExprProcessor;
use crate::field_descriptor::FieldDescriptor;
use crate::i_fernflower_logger::Severity;
use crate::i_fernflower_preferences::IFernflowerPreferences;
use crate::jthrow;
use crate::method_descriptor::MethodDescriptor;
use crate::pair::Pair;
use crate::rt::jstring::from_utf16;
use crate::rt::{
    exception, objects_hash, BitSet, JHashSet, JLinkedHashMap, JavaEq, JavaHash,
    JavaStr,
};
use crate::text_token::TextToken;
use crate::type_annotation::{PathValue, TypeAnnotation};
use crate::var_type::VarType;

/// `Boolean.getBoolean("decompiler.allow.text.buffer.to.string")`: never set.
const ALLOW_TO_STRING: bool = false;

fn units(s: &str) -> Vec<u16> {
    if s.is_ascii() {
        s.bytes().map(u16::from).collect()
    } else {
        s.utf16()
    }
}

fn push_units(sb: &mut Vec<u16>, s: &str) {
    if s.is_ascii() {
        sb.extend(s.bytes().map(u16::from));
    } else {
        sb.extend(s.utf16());
    }
}

fn text_of(u: &[u16]) -> String {
    if u.iter().all(|&c| c < 0x80) {
        u.iter().map(|&c| c as u8 as char).collect()
    } else {
        from_utf16(u)
    }
}

/// `String.indexOf(str, fromIndex)` over UTF-16 units.
fn index_of(hay: &[u16], pat: &[u16], from: i32) -> i32 {
    let n = hay.len() as i32;
    let from = from.max(0);
    if from >= n {
        return if pat.is_empty() { n } else { -1 };
    }
    if pat.is_empty() {
        return from;
    }
    let last = n - pat.len() as i32;
    let mut i = from;
    while i <= last {
        if hay[i as usize..i as usize + pat.len()] == *pat {
            return i;
        }
        i += 1;
    }
    -1
}

/// Edits run in source order. The unprocessed suffix stays put while nested
/// groups see the breaks already emitted by their parents.
struct FormatText<'a> {
    prefix: Vec<u16>,
    rest: &'a [u16],
}

impl FormatText<'_> {
    fn len(&self) -> usize {
        self.prefix.len() + self.rest.len()
    }

    fn matches(&self, at: usize, pat: &[u16]) -> bool {
        if at >= self.prefix.len() {
            return self.rest[at - self.prefix.len()..].starts_with(pat);
        }
        let before = &self.prefix[at..];
        let (left, right) = pat.split_at(before.len().min(pat.len()));
        before.starts_with(left) && self.rest.starts_with(right)
    }

    fn next_separator(&self, sep: &[u16], from: i32) -> i32 {
        let mut i = from.max(0);
        let split = self.prefix.len() as i32;
        while i < split {
            if self.matches(i as usize, sep) {
                return i;
            }
            i += 1;
        }
        let at = index_of(self.rest, sep, i - split);
        if at < 0 { -1 } else { split + at }
    }

    fn last_separator(&self, sep: &[u16], from: i32) -> i32 {
        let mut i = from.min(self.len() as i32 - sep.len() as i32);
        while i >= 0 {
            if self.matches(i as usize, sep) {
                return i;
            }
            i -= 1;
        }
        -1
    }

    fn replace(&mut self, range: std::ops::Range<usize>, text: &[u16], count: usize) {
        if range.is_empty() && (text.is_empty() || count == 0) {
            return;
        }
        if range.start < self.prefix.len() {
            // An indent after a literal separator can precede a replacement
            // at that source position. Only the overlap needs moving.
            let end = range.end.min(self.prefix.len());
            self.rest = &self.rest[range.end - end..];
            self.prefix.splice(range.start..end, text.repeat(count));
            return;
        }
        let start = range.start - self.prefix.len();
        let end = range.end - self.prefix.len();
        self.prefix.extend_from_slice(&self.rest[..start]);
        self.rest = &self.rest[end..];
        for _ in 0..count {
            self.prefix.extend_from_slice(text);
        }
    }
}

type FormatCache = Option<(String, String, Rc<[u16]>, Rc<[u16]>)>;

thread_local! {
    static FORMAT_CACHE: RefCell<FormatCache> = const { RefCell::new(None) };
}

fn format_units(line_separator: &str, indent: &str) -> (Rc<[u16]>, Rc<[u16]>) {
    FORMAT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((sep, ind, sep_units, ind_units)) = cache.as_ref() {
            if sep == line_separator && ind == indent {
                return (sep_units.clone(), ind_units.clone());
            }
        }
        let sep_units: Rc<[u16]> = units(line_separator).into();
        let ind_units: Rc<[u16]> = units(indent).into();
        *cache = Some((
            line_separator.to_string(),
            indent.to_string(),
            sep_units.clone(),
            ind_units.clone(),
        ));
        (sep_units, ind_units)
    })
}

struct Replacement {
    my_start: Cell<i32>,
    my_length: i32,
    my_dedent: bool,
}

#[derive(Clone)]
struct NewlineGroup {
    my_parent: Option<usize>,
    my_start: i32,
    my_length: i32,
    my_base_indent: i32,
    my_extra_indent: i32,
    my_children: Vec<usize>,
    my_replacements: Vec<Rc<Replacement>>,
    my_tokens: Vec<TextToken>,
}

impl NewlineGroup {
    fn new(parent: Option<usize>, start: i32, base_indent: i32, extra_indent: i32) -> NewlineGroup {
        NewlineGroup {
            my_parent: parent,
            my_start: start,
            my_length: 0,
            my_base_indent: base_indent,
            my_extra_indent: extra_indent,
            my_children: Vec::new(),
            my_replacements: Vec::new(),
            my_tokens: Vec::new(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct BytecodeMappingKey {
    my_bytecode_offset: i32,
    my_class: Option<String>,
    my_method: Option<String>,
}

impl BytecodeMappingKey {
    fn new(bytecode_offset: i32, class_name: Option<String>, method_key: Option<String>) -> Self {
        BytecodeMappingKey {
            my_bytecode_offset: bytecode_offset,
            my_class: class_name,
            my_method: method_key,
        }
    }
}

impl JavaEq for BytecodeMappingKey {
    fn java_equals(&self, other: &Self) -> bool {
        self == other
    }
}

impl JavaHash for BytecodeMappingKey {
    fn java_hash(&self) -> i32 {
        objects_hash(&[
            self.my_bytecode_offset,
            self.my_class.java_hash(),
            self.my_method.java_hash(),
        ])
    }
}

impl std::fmt::Display for BytecodeMappingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.my_class.as_deref().unwrap_or("null"),
            self.my_method.as_deref().unwrap_or("null"),
            self.my_bytecode_offset
        )
    }
}

/// Java source text under construction, with its span marks and bytecode mapping.
#[derive(Clone)]
pub struct TextBuffer {
    my_line_separator: Rc<[u16]>,
    my_indent: Rc<[u16]>,
    my_preferred_line_length: i32,
    my_groups: Vec<NewlineGroup>,
    my_current_group: usize,
    my_has_reformatted: bool,
    my_string_builder: Vec<u16>,
    my_bytecode_offset_mapping: JLinkedHashMap<BytecodeMappingKey, i32>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        TextBuffer::new()
    }
}

const ROOT: usize = 0;

impl TextBuffer {
    fn assemble(
        line_separator: &str,
        indent: &str,
        preferred_line_length: i32,
        string_builder: Vec<u16>,
    ) -> TextBuffer {
        let (my_line_separator, my_indent) = format_units(line_separator, indent);
        TextBuffer {
            my_line_separator,
            my_indent,
            my_preferred_line_length: preferred_line_length,
            my_groups: vec![NewlineGroup::new(None, 0, 0, 0)],
            my_current_group: ROOT,
            my_has_reformatted: false,
            my_string_builder: string_builder,
            my_bytecode_offset_mapping: JLinkedHashMap::new(),
        }
    }

    fn from_context(string_builder: Vec<u16>) -> TextBuffer {
        let line_separator = DecompilerContext::get_new_line_separator().to_string();
        let indent = DecompilerContext::get_property(IFernflowerPreferences::INDENT_STRING)
            .unwrap_or_else(|| "null".to_string());
        let preferred =
            DecompilerContext::get_int_option(IFernflowerPreferences::PREFERRED_LINE_LENGTH);
        TextBuffer::assemble(&line_separator, &indent, preferred, string_builder)
    }

    pub fn new() -> TextBuffer {
        TextBuffer::from_context(Vec::new())
    }

    /// Java: `TextBuffer(int size)`.
    pub fn with_capacity(size: i32) -> TextBuffer {
        TextBuffer::from_context(Vec::with_capacity(size.max(0) as usize))
    }

    /// A buffer with explicit formatting settings instead of the current
    /// context's (not in Java; for tests and tools).
    pub fn with_format(
        line_separator: &str,
        indent: &str,
        preferred_line_length: i32,
    ) -> TextBuffer {
        TextBuffer::assemble(line_separator, indent, preferred_line_length, Vec::new())
    }

    /// Java: `append(String)`.
    pub fn append(&mut self, str: &str) -> &mut Self {
        push_units(&mut self.my_string_builder, str);
        self
    }

    /// Java: `append(char)`.
    pub fn append_char(&mut self, ch: char) -> &mut Self {
        if (ch as u32) < 0x80 {
            self.my_string_builder.push(ch as u16);
        } else {
            push_units(&mut self.my_string_builder, ch.encode_utf8(&mut [0; 4]));
        }
        self
    }

    /// Java: `append(int)`.
    pub fn append_int(&mut self, i: i32) -> &mut Self {
        self.append(&i.to_string())
    }

    pub fn append_line_separator(&mut self) -> &mut Self {
        let sep = self.my_line_separator.clone();
        self.my_string_builder.extend_from_slice(&sep);
        self
    }

    pub fn append_indent(&mut self, length: i32) -> &mut Self {
        let indent = self.my_indent.clone();
        for _ in 0..length.max(0) {
            self.my_string_builder.extend_from_slice(&indent);
        }
        self
    }

    /// Java: `appendCastTypeName(VarType, List, Set)`.
    pub fn append_cast_type_name_annotations(
        &mut self,
        type_: &VarType,
        type_annotations: &mut [Pair<VecDeque<PathValue>, AnnotationExprent>],
        filter: &JHashSet<String>,
    ) -> &mut Self {
        self.append_cast_type_name_annotations_vararg(type_, type_annotations, filter, false, true)
    }

    /// Java: `appendCastTypeName(VarType, List, Set, boolean vararg, boolean flush)`.
    pub fn append_cast_type_name_annotations_vararg(
        &mut self,
        type_: &VarType,
        type_annotations: &mut [Pair<VecDeque<PathValue>, AnnotationExprent>],
        filter: &JHashSet<String>,
        vararg: bool,
        flush: bool,
    ) -> &mut Self {
        TypeAnnotation::append_cast_type_name(self, type_, type_annotations, filter, vararg, flush);
        self
    }

    /// Java: `appendCastTypeName(VarType)`.
    pub fn append_cast_type_name(&mut self, type_: &VarType) -> &mut Self {
        let cast_name = ExprProcessor::get_cast_type_name(type_);
        self.append(&cast_name)
    }

    /// Java: `appendCastTypeName(String castName, VarType)`.
    pub fn append_cast_type_name_str(&mut self, cast_name: &str, _type: &VarType) -> &mut Self {
        self.append(cast_name)
    }

    /// Java: `appendTypeName(VarType)`.
    pub fn append_type_name(&mut self, type_: &VarType) -> &mut Self {
        let name = ExprProcessor::get_type_name(type_);
        self.append(&name)
    }

    /// Java: `appendTypeName(String name, VarType)`.
    pub fn append_type_name_str(&mut self, name: &str, _type: &VarType) -> &mut Self {
        self.append(name)
    }

    /// Java: `appendAllClasses`.
    pub fn append_all_classes(&mut self, text: &str, _qualified_name: Option<&str>) -> &mut Self {
        self.append(text)
    }

    /// Java: `appendClass`.
    pub fn append_class(&mut self, value: &str, _declaration: bool, _qualified_name: &str) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendField(String, boolean, String, String, String descriptor)`.
    pub fn append_field(
        &mut self,
        value: &str,
        _declaration: bool,
        _class_name: &str,
        _name: &str,
        _descriptor: &str,
    ) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendField(String, boolean, String, String, FieldDescriptor)`.
    pub fn append_field_descriptor(
        &mut self,
        value: &str,
        _declaration: bool,
        _class_name: &str,
        _name: &str,
        _descriptor: &FieldDescriptor,
    ) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendMethod(String, boolean, String, String, String descriptor)`.
    pub fn append_method(
        &mut self,
        value: &str,
        _declaration: bool,
        _class_name: &str,
        _name: &str,
        _descriptor: &str,
    ) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendMethod(String, boolean, String, String, MethodDescriptor)`.
    pub fn append_method_descriptor(
        &mut self,
        value: &str,
        _declaration: bool,
        _class_name: &str,
        _name: &str,
        _descriptor: &MethodDescriptor,
    ) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendVariable(String, boolean, boolean, String, String, String methodDescriptor, int, String)`.
    #[allow(clippy::too_many_arguments)]
    pub fn append_variable(
        &mut self,
        value: &str,
        _declaration: bool,
        _parameter: bool,
        _class_name: &str,
        _method_name: &str,
        _method_descriptor: &str,
        _index: i32,
        _name: &str,
    ) -> &mut Self {
        self.append(value)
    }

    /// Java: `appendVariable(String, boolean, boolean, String, String, MethodDescriptor, int, String)`.
    #[allow(clippy::too_many_arguments)]
    pub fn append_variable_descriptor(
        &mut self,
        value: &str,
        _declaration: bool,
        _parameter: bool,
        _class_name: &str,
        _method_name: &str,
        _method_descriptor: &MethodDescriptor,
        _index: i32,
        _name: &str,
    ) -> &mut Self {
        self.append(value)
    }

    fn add_token(&mut self, token: TextToken) {
        self.my_groups[self.my_current_group].my_tokens.push(token);
    }

    /// Records the current end of the text under `id`; the position follows
    /// every later edit like a token's (kuna, see `kuna_spans`).
    pub fn add_kuna_mark(&mut self, id: u32) {
        let at = self.my_string_builder.len() as i32;
        self.add_token(TextToken { start: at, id });
    }

    /// Every mark of [`TextBuffer::add_kuna_mark`] still in the text, as `(id, UTF-16 offset)`.
    pub fn kuna_marks(&self) -> Vec<(u32, i32)> {
        self.get_tokens().into_iter().map(|t| (t.id, t.start)).collect()
    }

    /// Opens a group of possible newlines that are either all taken or none.
    pub fn push_newline_group(&mut self, base_indent: i32, extra_indent: i32) -> &mut Self {
        let group = NewlineGroup::new(
            Some(self.my_current_group),
            self.my_string_builder.len() as i32,
            base_indent,
            extra_indent,
        );
        let index = self.my_groups.len();
        self.my_groups.push(group);
        self.my_groups[self.my_current_group]
            .my_children
            .push(index);
        self.my_current_group = index;
        self
    }

    /// Java: `appendPossibleNewline()`.
    pub fn append_possible_newline(&mut self) -> &mut Self {
        self.append_possible_newline_alt("")
    }

    /// Java: `appendPossibleNewline(String alternative)`.
    pub fn append_possible_newline_alt(&mut self, alternative: &str) -> &mut Self {
        self.append_possible_newline_dedent(alternative, false)
    }

    /// Java: `appendPossibleNewline(String alternative, boolean dedent)`.
    pub fn append_possible_newline_dedent(&mut self, alternative: &str, dedent: bool) -> &mut Self {
        let replacement = Rc::new(Replacement {
            my_start: Cell::new(self.my_string_builder.len() as i32),
            my_length: alternative.jlen() as i32,
            my_dedent: dedent,
        });
        self.my_groups[self.my_current_group]
            .my_replacements
            .push(replacement);
        self.append(alternative)
    }

    pub fn pop_newline_group(&mut self) -> &mut Self {
        if self.my_current_group == ROOT {
            jthrow!(IllegalStateException; "Cannot pop root group: {}", self.convert_to_string_and_allow_data_discard());
        }
        let length = self.my_string_builder.len() as i32;
        let group = &mut self.my_groups[self.my_current_group];
        group.my_length = length - group.my_start;
        self.my_current_group = group.my_parent.expect("a non-root group has a parent");
        self
    }

    pub fn prepend(&mut self, s: &str) -> &mut Self {
        let u = units(s);
        let shift = u.len() as i32;
        self.my_string_builder.splice(0..0, u);
        self.shift_mapping(shift);
        self
    }

    pub fn enclose(&mut self, left: &str, right: &str) -> &mut Self {
        self.prepend(left);
        self.append(right);
        self
    }

    pub fn enclose_with_parens(&mut self) -> &mut Self {
        self.enclose("(", ")")
    }

    pub fn contains_only_whitespaces(&self) -> bool {
        self.my_string_builder.iter().all(|&c| c == b' ' as u16)
    }

    /// Java: `addBytecodeMapping(int)`.
    pub fn add_bytecode_mapping_offset(&mut self, bytecode_offset: i32) {
        let at = self.my_string_builder.len() as i32;
        self.my_bytecode_offset_mapping
            .put_if_absent(BytecodeMappingKey::new(bytecode_offset, None, None), at);
    }

    /// Java: `addStartBytecodeMapping(int)`.
    pub fn add_start_bytecode_mapping_offset(&mut self, bytecode_offset: i32) {
        self.my_bytecode_offset_mapping
            .put_if_absent(BytecodeMappingKey::new(bytecode_offset, None, None), 0);
    }

    /// Java: `addBytecodeMapping(BitSet)`.
    pub fn add_bytecode_mapping(&mut self, bytecode_offsets: Option<&BitSet>) {
        let Some(offsets) = bytecode_offsets else {
            return;
        };
        for i in offsets.iter() {
            self.add_bytecode_mapping_offset(i as i32);
        }
    }

    /// Java: `addStartBytecodeMapping(BitSet)`.
    pub fn add_start_bytecode_mapping(&mut self, bytecode_offsets: Option<&BitSet>) {
        let Some(offsets) = bytecode_offsets else {
            return;
        };
        for i in offsets.iter() {
            self.add_start_bytecode_mapping_offset(i as i32);
        }
    }

    pub fn clear_unassigned_bytecode_mapping_data(&mut self) {
        self.my_bytecode_offset_mapping
            .retain(|key, _| key.my_class.is_some());
    }

    /// `(class, method key, bytecode offset, 0-based line)` of every bytecode
    /// mapping, in mapping order (kuna).
    pub fn kuna_bytecode_lines(&self) -> Vec<(Option<String>, Option<String>, i32, i32)> {
        let sb = &self.my_string_builder;
        let sep = &self.my_line_separator;
        let mut newline_offsets: Vec<i32> = Vec::new();
        let mut i = index_of(sb, sep, 0);
        while i != -1 {
            newline_offsets.push(i);
            i = index_of(sb, sep, i + 1);
        }
        self.my_bytecode_offset_mapping
            .iter()
            .map(|(key, &text_offset)| {
                let line_no = match newline_offsets.binary_search(&text_offset) {
                    Ok(at) | Err(at) => at as i32,
                };
                (
                    key.my_class.clone(),
                    key.my_method.clone(),
                    key.my_bytecode_offset,
                    line_no,
                )
            })
            .collect()
    }

    fn reformat_group(
        &mut self,
        text: &mut FormatText<'_>,
        group: usize,
        offset_mapping: &mut Vec<i32>,
        extra_indent: i32,
    ) {
        let mut extra_indent = extra_indent;
        let sep = self.my_line_separator.clone();
        let indent = self.my_indent.clone();
        let sep_len = sep.len() as i32;
        let indent_len = indent.len() as i32;
        let (g_start, g_length, g_base_indent, g_extra_indent) = {
            let g = &self.my_groups[group];
            (g.my_start, g.my_length, g.my_base_indent, g.my_extra_indent)
        };
        let children = self.my_groups[group].my_children.clone();
        let replacements = self.my_groups[group].my_replacements.clone();

        let mut offset = offset_mapping[g_start as usize];
        let actual_start = g_start + offset;
        let last_newline = text.last_separator(&sep, actual_start);
        let mut next_newline = text.next_separator(&sep, actual_start);
        let first_part_end = if next_newline == -1 {
            actual_start + g_length
        } else {
            next_newline.min(actual_start + g_length)
        };
        let mut group_end_without_newlines = if last_newline == -1 {
            first_part_end
        } else {
            first_part_end - last_newline
        };
        while next_newline != -1 && next_newline <= actual_start + g_length {
            let line_start = next_newline;
            next_newline = text.next_separator(&sep, next_newline + 1);
            let mut line_end = next_newline;
            if line_end == -1 || line_end > actual_start + g_length {
                line_end = actual_start + g_length;
            }
            let line_length = extra_indent + line_end - line_start - sep_len;
            if line_length > group_end_without_newlines {
                group_end_without_newlines = line_length;
            }
        }
        let add_new_lines = group_end_without_newlines > self.my_preferred_line_length;

        let original_extra_indent = extra_indent;
        if add_new_lines && !replacements.is_empty() {
            extra_indent += g_extra_indent;
        }

        let mut children_index = 0;
        let mut replacement_index = 0;
        let mut pos = g_start;
        while pos <= g_start + g_length {
            if pos != g_start {
                offset_mapping.push(offset);
            }

            let len = text.len() as i32;
            let at = pos + offset;
            if extra_indent != 0
                && at + sep_len < len
                && text.matches(at as usize, &sep)
                && (at + sep_len * 2 >= len || !text.matches((at + sep_len) as usize, &sep))
            {
                let insert_at = (at + sep_len) as usize;
                text.replace(insert_at..insert_at, &indent, extra_indent.max(0) as usize);
                offset += indent_len * extra_indent;
            }

            let mut another_pass = true;
            while another_pass {
                another_pass = false;

                if add_new_lines
                    && replacement_index < replacements.len()
                    && pos == replacements[replacement_index].my_start.get()
                {
                    let replacement = &replacements[replacement_index];
                    let from = (pos + offset) as usize;
                    let to = ((pos + offset + replacement.my_length) as usize).min(text.len());
                    text.replace(from..to, &sep, 1);
                    if replacement.my_dedent {
                        extra_indent = original_extra_indent;
                    }
                    let insert_at = (pos + offset + sep_len) as usize;
                    let count = (g_base_indent + extra_indent).max(0) as usize;
                    text.replace(insert_at..insert_at, &indent, count);
                    offset += indent_len * (g_base_indent + extra_indent) + sep_len
                        - replacement.my_length;
                    replacement_index += 1;
                    another_pass = true;
                }
                *offset_mapping.last_mut().expect("offset mapping") = offset;

                let current_pos = pos;
                if children_index < children.len()
                    && self.my_groups[children[children_index]].my_start == current_pos
                {
                    let child = children[children_index];
                    self.reformat_group(text, child, offset_mapping, extra_indent);
                    offset = *offset_mapping.last().expect("offset mapping");
                    pos += self.my_groups[child].my_length;
                    children_index += 1;
                    another_pass = true;
                }
            }
            pos += 1;
        }

        *offset_mapping.last_mut().expect("offset mapping") = offset;

        for token in &mut self.my_groups[group].my_tokens {
            let start = token.get_start();
            if start < offset_mapping.len() as i32 {
                let at = usize::try_from(start).expect("token before the start of the text");
                token.shift(offset_mapping[at]);
            }
        }
    }

    /// Takes the possible newlines of every group whose text runs past the
    /// preferred line length, keeping the mappings in step.
    pub fn reformat(&mut self) {
        if self.my_current_group != ROOT {
            jthrow!(IllegalStateException; "Cannot reformat while in a group");
        }
        if self.my_has_reformatted {
            jthrow!(IllegalStateException; "Cannot reformat twice");
        }
        self.my_has_reformatted = true;
        self.my_groups[ROOT].my_length = self.my_string_builder.len() as i32;
        let mut offset_mapping: Vec<i32> = Vec::with_capacity(self.my_string_builder.len() + 1);
        offset_mapping.push(0);
        let original = std::mem::take(&mut self.my_string_builder);
        let mut text = FormatText { prefix: Vec::new(), rest: &original };
        self.reformat_group(&mut text, ROOT, &mut offset_mapping, 0);
        self.my_string_builder = if text.prefix.is_empty() && text.rest.len() == original.len() {
            original
        } else {
            text.prefix.extend_from_slice(text.rest);
            text.prefix
        };
        self.my_bytecode_offset_mapping
            .for_each_value_mut(|_, value| *value += offset_mapping[*value as usize]);
    }

    pub fn content_equals(&self, string: &str) -> bool {
        self.my_string_builder == units(string)
    }

    pub fn convert_to_string_and_allow_data_discard(&self) -> String {
        text_of(&self.my_string_builder)
    }

    pub fn length(&self) -> i32 {
        self.my_string_builder.len() as i32
    }

    /// Drops the first `position` units (`StringBuilder.delete(0, position)`).
    pub fn set_start(&mut self, position: i32) {
        if position < 0 {
            exception::throw(
                "StringIndexOutOfBoundsException",
                format!("start 0, end {position}"),
            );
        }
        let end = (position as usize).min(self.my_string_builder.len());
        self.my_string_builder.drain(..end);
        self.shift_mapping(-position);
    }

    pub fn set_length(&mut self, position: i32) {
        if position < 0 {
            exception::throw(
                "StringIndexOutOfBoundsException",
                format!("String index out of range: {position}"),
            );
        }
        self.my_string_builder.resize(position as usize, 0);
        self.truncate_group(ROOT, position);
    }

    fn truncate_group(&mut self, group: usize, string_length: i32) {
        {
            let g = &mut self.my_groups[group];
            if g.my_start + g.my_length > string_length {
                g.my_length = string_length - g.my_start;
            }
        }
        let children = std::mem::take(&mut self.my_groups[group].my_children);
        let mut kept = Vec::with_capacity(children.len());
        for child in children {
            if self.my_groups[child].my_start <= string_length {
                self.truncate_group(child, string_length);
                kept.push(child);
            }
        }
        let g = &mut self.my_groups[group];
        g.my_children = kept;
        g.my_replacements
            .retain(|r| r.my_start.get() <= string_length);
        g.my_tokens.retain(|t| t.get_start() <= string_length);
    }

    /// Java: `append(TextBuffer buffer, String className, String methodKey)`;
    /// bytecode offsets of `buffer` not yet bound to a method are bound to this one.
    pub fn append_buffer_mapped(
        &mut self,
        buffer: &TextBuffer,
        class_name: Option<&str>,
        method_key: Option<&str>,
    ) -> &mut Self {
        if buffer.my_current_group != ROOT {
            jthrow!(IllegalArgumentException; "Can't append buffer with non-root group");
        }
        let len = self.my_string_builder.len() as i32;
        for (key, &value) in buffer.my_bytecode_offset_mapping.iter() {
            let key = if key.my_class.is_none() {
                BytecodeMappingKey::new(
                    key.my_bytecode_offset,
                    class_name.map(str::to_string),
                    method_key.map(str::to_string),
                )
            } else {
                key.clone()
            };
            self.my_bytecode_offset_mapping
                .put_if_absent(key, value + len);
        }
        let other_root = &buffer.my_groups[ROOT];
        let replacements = other_root.my_replacements.clone();
        let mut tokens = other_root.my_tokens.clone();
        let current = self.my_current_group;
        let children: Vec<usize> = other_root
            .my_children
            .iter()
            .map(|&child| self.copy_group_from(buffer, child, current))
            .collect();
        for r in &replacements {
            r.my_start.set(r.my_start.get() + len);
        }
        for token in &mut tokens {
            token.shift(len);
        }
        for &child in &children {
            self.shift_group(child, len);
        }
        let g = &mut self.my_groups[current];
        g.my_replacements.extend(replacements);
        g.my_tokens.extend(tokens);
        g.my_children.extend(children);
        self.my_string_builder
            .extend_from_slice(&buffer.my_string_builder);
        self
    }

    /// Java: `append(TextBuffer)`.
    pub fn append_buffer(&mut self, buffer: &TextBuffer) -> &mut Self {
        self.append_buffer_mapped(buffer, None, None)
    }

    fn copy_group_from(&mut self, from: &TextBuffer, group: usize, parent: usize) -> usize {
        let source = &from.my_groups[group];
        let index = self.my_groups.len();
        self.my_groups.push(NewlineGroup {
            my_parent: Some(parent),
            my_start: source.my_start,
            my_length: source.my_length,
            my_base_indent: source.my_base_indent,
            my_extra_indent: source.my_extra_indent,
            my_children: Vec::new(),
            my_replacements: source.my_replacements.clone(),
            my_tokens: source.my_tokens.clone(),
        });
        let children: Vec<usize> = source
            .my_children
            .iter()
            .map(|&child| self.copy_group_from(from, child, index))
            .collect();
        self.my_groups[index].my_children = children;
        index
    }

    fn shift_group(&mut self, group: usize, amount: i32) {
        let g = &mut self.my_groups[group];
        g.my_start += amount;
        for r in &g.my_replacements {
            r.my_start.set(r.my_start.get() + amount);
        }
        for token in &mut g.my_tokens {
            token.shift(amount);
        }
        let children = g.my_children.clone();
        for child in children {
            self.shift_group(child, amount);
        }
    }

    fn shift_mapping(&mut self, shift_offset: i32) {
        self.my_bytecode_offset_mapping
            .for_each_value_mut(|_, value| *value += shift_offset);
        self.shift_group(ROOT, shift_offset);
    }

    /// Java: `countLines()`.
    pub fn count_lines(&self) -> i32 {
        self.count_lines_from(0)
    }

    /// Java: `countLines(int from)`.
    pub fn count_lines_from(&self, from: i32) -> i32 {
        let sep = text_of(&self.my_line_separator);
        self.count(&sep, from)
    }

    /// Occurrences of `substring` found at positions above 0 from `from` on.
    pub fn count(&self, substring: &str, from: i32) -> i32 {
        let pat = units(substring);
        let mut count = 0;
        let length = pat.len() as i32;
        let mut p = from;
        loop {
            p = index_of(&self.my_string_builder, &pat, p);
            if p <= 0 {
                break;
            }
            count += 1;
            p += length;
        }
        count
    }

    pub fn count_chars(&self, c: char) -> i32 {
        let unit = c as u32;
        self.my_string_builder
            .iter()
            .filter(|&&u| u as u32 == unit)
            .count() as i32
    }

    pub fn get_tokens(&self) -> Vec<TextToken> {
        self.flatten_tokens(ROOT)
    }

    fn flatten_tokens(&self, group: usize) -> Vec<TextToken> {
        let g = &self.my_groups[group];
        let mut result = g.my_tokens.clone();
        for &child in &g.my_children {
            result.extend(self.flatten_tokens(child));
        }
        result.sort_by_key(|t| t.get_start());
        result
    }

    /// The leak check of the unported `DebugTrace`: nothing to check.
    pub fn check_leaks() {}
}

/// `toString()`: discouraged, so it warns first.
impl std::fmt::Display for TextBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !ALLOW_TO_STRING {
            DecompilerContext::get_logger()
                .write_message("Usage of TextBuffer.toString", Severity::Warn);
        }
        f.write_str(&self.convert_to_string_and_allow_data_discard())
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    // Keep the entire string in the editable prefix to exercise the old
    // in-place splices and contiguous line searches as a reference.
    fn compare(mut actual: TextBuffer) {
        let mut expected = actual.clone();
        let mut text = FormatText { prefix: std::mem::take(&mut expected.my_string_builder), rest: &[] };
        expected.my_groups[ROOT].my_length = text.len() as i32;
        let mut offsets = vec![0];
        expected.reformat_group(&mut text, ROOT, &mut offsets, 0);
        expected.my_string_builder = text.prefix;
        expected.my_bytecode_offset_mapping.for_each_value_mut(|_, value| *value += offsets[*value as usize]);

        actual.reformat();
        assert_eq!(actual.my_string_builder, expected.my_string_builder);
        assert_eq!(actual.kuna_marks(), expected.kuna_marks());
        assert_eq!(actual.kuna_bytecode_lines(), expected.kuna_bytecode_lines());
        let positions = |b: &TextBuffer| b.my_bytecode_offset_mapping.iter().map(|(_, &v)| v).collect::<Vec<_>>();
        assert_eq!(positions(&actual), positions(&expected));
    }

    #[test]
    fn nested_wraps_match_in_place_text_marks_and_bytecode_offsets() {
        for sep in ["\n", "\r\n"] {
            for width in [1, 8, 15, 20, 32, 160] {
                let mut b = TextBuffer::with_format(sep, "  ", width);
                for i in 0..4 {
                    b.append("    emit(").push_newline_group(1, 1).append_possible_newline();
                    b.add_kuna_mark(i * 2);
                    b.add_bytecode_mapping_offset(i as i32 * 2);
                    b.push_newline_group(1, 0).append("\"🦀\",").append_possible_newline_alt(" ");
                    b.append("inner(").push_newline_group(2, 1).append_possible_newline();
                    b.append("a,").append_possible_newline_alt(" ").append("value");
                    b.append_possible_newline_dedent("", true).pop_newline_group().append(")");
                    b.pop_newline_group().append_possible_newline_dedent("", true).pop_newline_group();
                    b.add_kuna_mark(i * 2 + 1);
                    b.add_bytecode_mapping_offset(i as i32 * 2 + 1);
                    b.append(");").append_line_separator();
                }
                compare(b);
            }
        }
    }

    #[test]
    fn adjacent_breaks_and_indented_literal_lines_match_in_place() {
        for sep in ["\n", "\r\n"] {
            let mut b = TextBuffer::with_format(sep, "\t", 4);
            b.push_newline_group(1, 1).append("multi").append_possible_newline().append_possible_newline();
            b.append("line").append_line_separator().append_line_separator();
            b.add_kuna_mark(0);
            b.append("text").append_line_separator().append("end");
            b.add_bytecode_mapping_offset(1);
            b.append_possible_newline_dedent("", true).pop_newline_group();
            compare(b);
        }
    }
}
