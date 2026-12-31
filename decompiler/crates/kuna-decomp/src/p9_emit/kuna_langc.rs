//! (kuna) The c-language policy objects: the concrete half of the output-language
//! seam for C.
//!
//! [`CSpeller`] carries the declarator algorithm transcribed from
//! `PrintC::pushTypeStart` / `pushTypeEnd` (printc.cc:265/314) plus
//! `buildTypeStack` (printc.cc:143), together with the kuna `realtypes`/`ctypes`
//! relabelling (DIV-5/DIV-6). The bodies are moved verbatim out of `printc.rs`,
//! which now keeps only thin dispatchers so its existing free-function callers
//! and their tests are unchanged.

use std::borrow::Cow;
use std::rc::Rc;

use kuna_base::types::int4;

use crate::dtype::{type_metatype, Datatype};
use crate::kuna_langtypes::{SpellCtx, TypeSpeller};

/// The c-language type speller.
pub struct CSpeller;

/// The singleton reached through `OutLang::C.speller()`.
pub static C_SPELLER: CSpeller = CSpeller;

/// The part of a C declarator that surrounds its identifier.
///
/// C's prefix (`*`) and postfix (`[]`/`()`) operators have opposite binding
/// directions.  Keeping the two halves explicit lets us add modifiers from the
/// outside of the type toward its base without losing that precedence.  In
/// particular, a postfix applied after an ungrouped pointer must wrap the WHOLE
/// declarator accumulated so far: `*a` + `[4]` becomes `(*a)[4]`, while
/// `a[4]` + `*` becomes `*a[4]`.
#[derive(Default)]
struct CDeclarator {
    front: String,
    back: String,
    /// A pointer prefix has been added since the last postfix grouped it.
    ungrouped_pointer: bool,
}

impl CDeclarator {
    fn pointer(&mut self) {
        self.front.insert(0, '*');
        self.ungrouped_pointer = true;
    }

    fn qualified_pointer(&mut self, qualifiers: u8) {
        // We are walking from the outer type toward the base.  A newly reached
        // pointer belongs nearest the base type, so it prefixes the complete
        // declarator already accumulated around the identifier.
        if qualifiers == 0 {
            self.pointer();
            return;
        }
        let text = crate::kuna_typequal::spelling(qualifiers);
        let gap = if self.front.is_empty() { "" } else { " " };
        self.front.insert_str(0, &format!("* {text}{gap}"));
        self.ungrouped_pointer = true;
    }

    fn postfix(&mut self, suffix: &str) {
        if self.ungrouped_pointer {
            // Group the complete current declarator, including any postfixes
            // already accumulated.  Closing before `self.back` would turn
            // `*a[2]` + `[3]` into `(*a)[2][3]` instead of `(*a[2])[3]`.
            self.front.insert(0, '(');
            self.back.push(')');
            self.ungrouped_pointer = false;
        }
        self.back.push_str(suffix);
    }
}

impl TypeSpeller for CSpeller {
    /// Real C name for a residual `TYPE_UNKNOWN` base, or `None` when the gate is
    /// off / the type is not unknown. Conservative on sign (multi-byte unknowns
    /// are unsigned, since the real sign is genuinely unknown); a pointer-to-
    /// unknown base relabels through the same size table as a scalar, so the
    /// pointee keeps its width and `void` is only the residual fallback.
    fn relabel(
        &self,
        cx: &SpellCtx,
        dt: &Rc<Datatype>,
        under_pointer: bool,
    ) -> Option<Cow<'static, str>> {
        if dt.get_metatype() == type_metatype::TYPE_UNKNOWN {
            if !cx.enabled {
                return None;
            }
            if cx.ccarm {
                return crate::kuna_wordc::integer(dt.get_size(), false)
                    .or(under_pointer.then_some("void")).map(Cow::Borrowed);
            }
            return self.unknown_base(dt.get_size(), under_pointer, &cx.model);
        }
        // An address in the frame has no pointee of its own.
        if cx.ccarm && under_pointer && dt.get_metatype() == type_metatype::TYPE_SPACEBASE {
            return Some(Cow::Borrowed("void"));
        }
        // (kuna `ctypes`) Every OTHER core type -- the named `int4`/`uint1`/
        // `float8`/`code` vocabulary -- spells as the target's own C type.
        // Restricted to core types so a user-defined or DWARF-recovered type keeps
        // the name it was declared with; that name is already C.
        // The compiler spec has no named 24-bit C integer. A loop address
        // is an anonymous integer, not a user typedef to preserve.
        let code_word = cx.ccarm && dt.get_size() == 3 && dt.get_name().is_empty();
        if !cx.ctypes || !(dt.is_core_type() || code_word) {
            return None;
        }
        if cx.ccarm {
            match dt.get_metatype() {
                type_metatype::TYPE_CODE => return None,
                type_metatype::TYPE_INT if !dt.is_char_print() => {
                    return crate::kuna_wordc::integer(dt.get_size(), true).map(Cow::Borrowed);
                }
                type_metatype::TYPE_UINT => return crate::kuna_wordc::integer(dt.get_size(), false).map(Cow::Borrowed),
                _ => {}
            }
        }
        crate::kuna_ctypes::core_type_spelling(
            &cx.model,
            dt.get_metatype(),
            dt.get_size(),
            dt.is_char_print(),
        )
        .map(Cow::Borrowed)
    }

    fn anonymous(&self, dt: &Rc<Datatype>) -> String {
        match dt.get_metatype() {
            type_metatype::TYPE_VOID => "void".to_string(),
            _ => format!("undefined{}", dt.get_size()),
        }
    }

    /// The stack is built base-up exactly as `buildTypeStack`; pointer modifiers
    /// go on the front (`*`), array modifiers on the tail (`[N]`), and a `*`
    /// front nested inside an array tail is parenthesised -- the precedence the
    /// RPN `ptr_expr`/`array_expr` tokens encode. Stored code prototypes supply
    /// function suffixes through the same `CDeclarator::postfix` grouping rule.
    fn declarator(&self, cx: &SpellCtx, ct: &Rc<Datatype>) -> (String, String) {
        // buildTypeStack: walk to the base (named) type, recording the modifiers.
        let mut stack: Vec<(Rc<Datatype>, u8)> = Vec::new();
        let mut cur = Rc::clone(ct);
        loop {
            let qualifiers = cur.c_qualifiers();
            if let Some(base) = cur.qualified_base() {
                cur = Rc::clone(base);
            }
            stack.push((Rc::clone(&cur), qualifiers));
            if !cur.get_name().is_empty() {
                break; // base type
            }
            let next = match cur.get_metatype() {
                type_metatype::TYPE_PTR => cur.get_ptr_to(),
                type_metatype::TYPE_ARRAY => cur.get_array_base(),
                type_metatype::TYPE_CODE => cur
                    .get_code_prototype()
                    .filter(|proto| proto.has_store())
                    .and_then(|proto| proto.get_output_type().cloned()),
                _ => None, // other anonymous type: stop
            };
            match next {
                Some(n) => cur = n,
                None => break,
            }
        }
        // The base type's display name (anonymous -> `undefined<N>` / `void`).
        let (base, qualifiers) = stack.last().expect("declarator: non-empty stack");
        // (kuna) realtypes: relabel a residual TYPE_UNKNOWN base as a real C type
        // by size. Under a pointer modifier the same size table applies, so the
        // pointee width survives into the declaration; only a residual size with
        // no natural C type degrades to `void` there (the `*` chain is laid out by
        // the walk below).
        let under_pointer = stack[..stack.len() - 1]
            .iter()
            .rev()
            .map(|(m, _)| m)
            .take_while(|m| m.get_metatype() != type_metatype::TYPE_CODE)
            .any(|m| matches!(m.get_metatype(), type_metatype::TYPE_PTR));
        let definition_name = if cx.c_type_definition {
            crate::printc::c_type_definition_name(base)
        } else {
            None
        };
        let base_name = if let Some(name) = definition_name {
            name.into_owned()
        } else if let Some(n) = self.relabel(cx, base, under_pointer) {
            n.into_owned()
        } else if base.get_name().is_empty() {
            self.anonymous(base)
        } else {
            base.get_display_name().to_string()
        };
        // (kuna `libctypes`) A record named like a libc function keeps its
        // keyword: `struct stat64 *`, beside the function `stat64`.
        let base_name = if cx.spells_tag(base) { format!("struct {base_name}") } else { base_name };

        let qualifier_text = crate::kuna_typequal::spelling(*qualifiers);
        let base_name = if qualifier_text.is_empty() {
            base_name
        } else {
            format!("{qualifier_text} {base_name}")
        };

        // Walk modifiers OUTERMOST-to-base (`stack[0]..stack[len-2]`).  This is
        // the order in which a C declarator is built around its identifier.  A
        // pointer followed inward by an array postfix must be grouped;
        // the mirror ordering is an array of pointers and must not be grouped.
        let mut decl = CDeclarator::default();
        for (ct_mod, qualifiers) in stack.iter().take(stack.len() - 1) {
            match ct_mod.get_metatype() {
                type_metatype::TYPE_PTR => decl.qualified_pointer(*qualifiers),
                type_metatype::TYPE_ARRAY => {
                    let n = ct_mod.num_elements().unwrap_or_else(|| {
                        let base = ct_mod
                            .get_array_base()
                            .map(|b| b.get_size())
                            .unwrap_or(1)
                            .max(1);
                        ct_mod.get_size() / base
                    });
                    decl.postfix(&format!("[{n}]"));
                }
                type_metatype::TYPE_CODE => {
                    let proto = ct_mod
                        .get_code_prototype()
                        .expect("code modifier prototype");
                    let mut params = Vec::new();
                    for i in 0..proto.num_params() {
                        let ty = proto
                            .get_param(i)
                            .and_then(|param| crate::kuna_indirectargs::source_type(proto, param));
                        let text = ty
                            .map(|ty| {
                                let (front, back) = self.declarator(cx, &ty);
                                format!("{front}{back}")
                            })
                            .unwrap_or_else(|| "undefined1".to_string());
                        params.push(text);
                    }
                    if proto.states_no_parameters() {
                        // `f()`: before C23 a list of `...` alone is no C.
                    } else if proto.is_dotdotdot() {
                        params.push("...".to_string());
                    } else if params.is_empty() {
                        params.push("void".to_string());
                    }
                    decl.postfix(&format!("({})", params.join(",")));
                }
                _ => {}
            }
        }
        // `<base> <front>` with a single separating space before any `*` modifiers
        // (the `type_expr_space` token); a bare base type has no trailing space
        // here (the caller adds the space before the identifier).
        let front_full = if decl.front.is_empty() {
            base_name
        } else {
            format!("{base_name} {}", decl.front)
        };
        (front_full, decl.back)
    }

    fn type_name(&self, cx: &SpellCtx, t: &Rc<Datatype>) -> (String, String) {
        if t.qualified_base().is_some() {
            return self.declarator(cx, t);
        }
        // (kuna) realtypes: a scalar residual TYPE_UNKNOWN (the named `xunknownN`
        // core type or an anonymous `undefined<N>`) becomes its real C type by size.
        if let Some(n) = self.relabel(cx, t, false) {
            return (n.into_owned(), String::new());
        }
        let name = t.get_name();
        if !name.is_empty() {
            if cx.spells_tag(t) {
                return (format!("struct {name}"), String::new());
            }
            return (name.to_string(), String::new());
        }
        match t.get_metatype() {
            // An anonymous pointer renders as `<pointee> *` (recursively), exactly
            // as `push_cast_type` does for a `(char *)` cast. `declarator` walks
            // the modifier chain to the named base and lays out both halves; a
            // pointer to an array keeps its `)[N]` suffix for after the name.
            type_metatype::TYPE_PTR | type_metatype::TYPE_CODE => self.declarator(cx, t),
            _ => (self.anonymous(t), String::new()),
        }
    }

    /// Size -> standard-C name for an unknown value. `None` for sizes with no
    /// natural single C type (3/5/6/7/10/16...), which keep the `undefined<N>`
    /// form; under a pointer those residual sizes fall back to `void` (the
    /// modifier walk adds the `*` chain), since `void *` is the only spelling that
    /// carries no width claim. A pointee whose size *does* have a natural type
    /// keeps it, so the declaration agrees with the stride the index/cast
    /// expressions were built from.
    fn unknown_base(
        &self,
        size: int4,
        under_pointer: bool,
        model: &crate::kuna_ctypes::CDataModel,
    ) -> Option<Cow<'static, str>> {
        // Go's 64-bit model gives int and long the same width and names no
        // four-byte rank. Keep the C spelling of a word and a double word;
        // only promote the word when int is too narrow to carry it.
        let name = match size {
            1 if model.char_size == 1 => Some("char"),
            2 if model.short_size == 2 => Some("unsigned short"),
            4 if model.int_size >= 4 => Some("unsigned int"),
            8 if model.long_size == 8 => Some("unsigned long"),
            _ => model.integer_spelling(size, false),
        };
        name.or(under_pointer.then_some("void")).map(Cow::Borrowed)
    }
}

#[cfg(test)]
mod tests {
    use super::CDeclarator;

    #[derive(Clone, Copy)]
    enum Modifier {
        Pointer,
        Array(usize),
        SyntheticPostfix(&'static str),
    }

    fn spell(modifiers_outer_to_inner: &[Modifier]) -> String {
        let mut decl = CDeclarator::default();
        for modifier in modifiers_outer_to_inner {
            match modifier {
                Modifier::Pointer => decl.pointer(),
                Modifier::Array(n) => decl.postfix(&format!("[{n}]")),
                Modifier::SyntheticPostfix(suffix) => decl.postfix(suffix),
            }
        }
        format!("int {}x{}", decl.front, decl.back)
    }

    /// The generic helper must distinguish every adjacent pointer/postfix
    /// ordering. Synthetic function suffixes here fence the helper's grouping rule
    /// independently of prototype storage. The
    /// right-hand strings are declarations accepted by a C compiler.
    #[test]
    fn pointer_array_and_function_precedence_table() {
        use Modifier::{Array as A, Pointer as P, SyntheticPostfix as S};

        let cases: &[(&[Modifier], &str)] = &[
            (&[P], "int *x"),
            (&[A(2)], "int x[2]"),
            (&[P, A(2)], "int (*x)[2]"),
            (&[A(2), P], "int *x[2]"),
            (&[P, S("(void)")], "int (*x)(void)"),
            (&[S("(void)"), P], "int *x(void)"),
            (&[P, P, A(2)], "int (**x)[2]"),
            (&[P, A(2), P], "int *(*x)[2]"),
            (&[A(2), P, A(3)], "int (*x[2])[3]"),
            (&[A(2), P, S("(void)")], "int (*x[2])(void)"),
            (&[P, S("(void)"), P], "int *(*x)(void)"),
            (&[P, S("(void)"), P, A(3)], "int (*(*x)(void))[3]"),
        ];

        for (mods, expected) in cases {
            assert_eq!(spell(mods), *expected);
        }
    }

    #[test]
    fn callback_pointer_does_not_erase_an_unknown_return_width() {
        use std::rc::Rc;

        use crate::dtype::{type_metatype, Datatype, DatatypeKind};
        use crate::fspec::{FuncProto, ParameterPieces};
        use crate::kuna_langtypes::{SpellCtx, TypeSpeller};

        let pointer = |to| {
            let mut ty = Datatype::new(8, type_metatype::TYPE_PTR);
            ty.kind = DatatypeKind::Pointer {
                ptrto: to,
                spaceid: None,
                truncate: None,
                wordsize: 1,
            };
            Rc::new(ty)
        };
        let callback = |output| {
            let mut proto = FuncProto::new();
            proto.attach_internal_store(Rc::new(Datatype::new(0, type_metatype::TYPE_VOID)));
            proto.set_output(&ParameterPieces { type_: Some(output), ..Default::default() });
            let mut code = Datatype::new(1, type_metatype::TYPE_CODE);
            code.kind = DatatypeKind::Code { proto: Some(Rc::new(proto)) };
            pointer(Rc::new(code))
        };
        let cx = SpellCtx { enabled: true, ..SpellCtx::OFF };
        for size in [3, 10, 16] {
            let unknown = Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN));
            assert_eq!(
                super::C_SPELLER.declarator(&cx, &callback(Rc::clone(&unknown))),
                (format!("undefined{size} (*"), ")(void)".into()),
            );
            assert_eq!(
                super::C_SPELLER.declarator(&cx, &callback(pointer(Rc::clone(&unknown)))),
                ("void *(*".into(), ")(void)".into()),
            );
            assert_eq!(
                super::C_SPELLER.declarator(&cx, &pointer(unknown)),
                ("void *".into(), "".into()),
            );
        }
    }
}
