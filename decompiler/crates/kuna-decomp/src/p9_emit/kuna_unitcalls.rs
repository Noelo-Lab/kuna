//! (kuna) The p-code helpers, user-defined operations and imports a
//! function's C calls by name with no prototype, so a project header can
//! declare each one.
//!
//! The printer spells three things as calls nothing declared, so a unit that
//! named one did not compile: an op C has no operator for, as a helper named
//! after it and its operand sizes (`SCARRY4(a,b)`, `SUB168(x,8)`,
//! `CONCAT44(hi,lo)`); a SLEIGH user-defined operation, by its name
//! (`invalidInstructionException()`); and a RETURN the engine planted where the
//! bytes would not decode, by the failure (`halt_baddata()`). Each is declared
//! with no fixed parameters, `extern T name(KUNA_ANY_ARGS);`, because the
//! printed arguments are whatever the binary passed and a prototype would
//! reject a faithful call. The recompile prelude defines `KUNA_ANY_ARGS` as
//! `...` where `()` means no parameters (C23, and the c2x modes of gcc 13 and
//! clang 16 on) and as nothing before. `T` is the op's output, spelled as the
//! float of its width where a user-defined operation's output is a float, or
//! `void` without one; a name called both with and without an output, or at two
//! output sizes, takes the widest, and at one width the `undefinedN` spelling.
//! `strcmp` and `memcmp` are `int`, since `strcmp(a,b) < 0` reads the sign.
//!
//! The printer keeps one [`Calls`] for the function it is printing, starts it
//! empty with each function and answers it from `PrintC::unit_calls`, which
//! [`crate::kuna_callprototypes::declarations`] reads to put the declarations
//! with the function's other call declarations.
//!
//! An import the code calls with no known prototype is also called by a name
//! nothing declared: the loader names an import's GOT slot after it, so a
//! `call *slot` prints as a call by the import's name
//! (`__libc_start_main(main)`). [`crate::kuna_callprototypes::declarations`]
//! records each such call in a [`Calls`] of its own, and declares it as
//! `extern T name(KUNA_ANY_ARGS);`, at the type of the call's output, spelled
//! as the float of its width where that output is a float. On a PE an import
//! with a declared prototype is declared with it (`wintypes`,
//! [`crate::kuna_callprototypes::declared_import`]).
//!
//! The header writes the imports in a block of their own ([`header_block`]),
//! one per name across every function at the widest type a call has, and the
//! helpers and operations in a second block the same way, but only when the
//! including code defines `KUNA_DECLARE_HELPERS`: code that compiles an export
//! often brings its own definitions (a `CONCAT44` macro, `static inline` x87
//! conversions, `<unistd.h>`'s `syscall`), which a declaration would contradict.
//! Each helper is also skipped where the including code defined its name as a
//! macro, and where the header already declares the name, as an import
//! included. An import is skipped only where the header already declares it.
//!
//! Limits:
//! - An output with no `undefinedN` or float spelling (9 or 12 bytes) is not
//!   declared, for a helper or an import, and neither are the float constants
//!   the printer spells `NAN`, `INFINITY` and `FLOAT_UNKNOWN`, so a unit that
//!   holds one still does not compile.
//! - A name that is a C keyword (MIPS's `break`) or not a C identifier (an
//!   import spelled with its library) is not declared; the call the body
//!   prints still does not compile.
//! - Code that defines `KUNA_DECLARE_HELPERS` and also includes a C library
//!   header that declares an operation's name (`syscall`, `sin`, `sleep`,
//!   `wait`) gets two declarations that disagree, and so does code that
//!   includes a header declaring an import kuna has no prototype for.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::ops::Range;

use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

/// A declared return type and its [`rank_of`], by which the widest of two
/// calls is kept.
type Returns = (i32, &'static str);

/// The words C reserves, which no declaration can use as a name.
const C_KEYWORDS: &[&str] = &[
    "alignas", "alignof", "asm", "auto", "bool", "break", "case", "char", "const", "constexpr",
    "continue", "default", "do", "double", "else", "enum", "extern", "false", "float", "for",
    "goto", "if", "inline", "int", "long", "nullptr", "register", "restrict", "return", "short",
    "signed", "sizeof", "static", "static_assert", "struct", "switch", "thread_local", "true",
    "typedef", "typeof", "typeof_unqual", "union", "unsigned", "void", "volatile", "while",
    "_Alignas", "_Alignof", "_Atomic", "_BitInt", "_Bool", "_Complex", "_Decimal128",
    "_Decimal32", "_Decimal64", "_Generic", "_Imaginary", "_Noreturn", "_Static_assert",
    "_Thread_local",
];

/// The helpers and operations, or the imports, one function's C calls, by
/// name, each at the widest declared type a call has.
#[derive(Default)]
pub struct Calls(BTreeMap<String, Returns>);

impl Calls {
    /// Record that the C calls `name` for `op`. A name that is not a C
    /// identifier, such as the `CALLOTHER[0x5]` fallback, a C keyword, or an
    /// output C has no type for, is left out.
    pub fn record(&mut self, fd: &Funcdata, op: OpId, name: &str) {
        if !declarable(name) {
            return;
        }
        if let Some(returns) = fd.obank().get(op).and_then(|o| returns(fd, o.code(), o.get_out())) {
            self.note(name, signed(name, returns));
        }
    }

    /// Record a call of the helper `name`, which returns `size` bytes.
    pub(super) fn record_sized(&mut self, name: &str, size: i32) {
        if let Some(returns) = returns_of(OpCode::CPUI_COPY, Some(size), false) {
            self.note(name, returns);
        }
    }

    /// Record a call of the helper `name`, which returns the float of `size` bytes.
    pub(super) fn record_float(&mut self, name: &str, size: i32) {
        if let Some(returns) = returns_of(OpCode::CPUI_CALL, Some(size), true) {
            self.note(name, returns);
        }
    }

    /// One `T name(KUNA_ANY_ARGS);` per name recorded.
    pub fn declarations(&self) -> Vec<String> {
        self.0.iter().map(|(name, (_, ty))| format!("{ty} {name}(KUNA_ANY_ARGS);")).collect()
    }

    /// One `extern T name(KUNA_ANY_ARGS);` per name recorded, for imports.
    pub fn import_declarations(&self) -> Vec<String> {
        self.declarations().into_iter().map(|declaration| format!("extern {declaration}")).collect()
    }

    fn note(&mut self, name: &str, returns: Returns) {
        match self.0.get_mut(name) {
            Some(kept) if replaces(returns, *kept) => *kept = returns,
            Some(_) => {}
            None => {
                self.0.insert(name.to_owned(), returns);
            }
        }
    }
}

/// Whether `declaration` is one [`Calls::declarations`] or
/// [`Calls::import_declarations`] made.
pub fn is_helper(declaration: &str) -> bool {
    declaration.trim_end().ends_with("(KUNA_ANY_ARGS);")
}

/// The header's blocks of the imports and the helpers the `declarations` of
/// every function hold: one `extern` per name, at the widest type a call has,
/// skipping each name `declared` says the header already declares. The
/// imports' block always declares them; the helpers' declares each under
/// `#ifdef KUNA_DECLARE_HELPERS` and `#ifndef <name>`, and leaves out a name
/// the imports' block declares. Empty when there is neither.
///
/// With `ccarm`, that compiler gets the definition of each helper that has one
/// ([`crate::kuna_wordhelpers::definition`], [`crate::kuna_wideword::definition`],
/// [`crate::kuna_porterror::definition`], [`crate::kuna_callerstack::declaration`]) or
/// the declaration of one the project
/// ([`crate::kuna_codespace::declaration`]) or its user
/// ([`crate::kuna_porterror::declaration`]) defines.
/// Where the program has the name already, the calls would bind to that, so
/// the header stops the build.
pub fn header_block<'d>(
    declarations: impl IntoIterator<Item = &'d str>,
    declared: impl Fn(&str) -> bool,
    ccarm: bool,
) -> String {
    let define = |name: &str| {
        if !ccarm {
            return None;
        }
        crate::kuna_wordhelpers::definition(name)
            .or_else(|| crate::kuna_wideword::definition(name))
            .or_else(|| crate::kuna_porterror::definition(name))
            .or_else(|| crate::kuna_callerstack::declaration(name))
            .or_else(|| crate::p9_emit::kuna_entrysaved::declaration(name))
            .or_else(|| crate::kuna_porterror::declaration(name))
            .or_else(|| crate::kuna_codespace::declaration(name))
    };
    let entry = crate::kuna_porterror::ENTRY;
    let mut entry_called = false;
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    let mut imports: BTreeMap<&str, (i32, &str)> = BTreeMap::new();
    let mut helpers: BTreeMap<&str, (i32, &str)> = BTreeMap::new();
    for declaration in declarations.into_iter().map(str::trim).filter(|d| is_helper(d)) {
        let (widest, declaration, helper) = match declaration.strip_prefix("extern ") {
            Some(import) => (&mut imports, import, false),
            None => (&mut helpers, declaration, true),
        };
        let Some((ty, name)) = declaration.trim_end_matches("(KUNA_ANY_ARGS);").rsplit_once(' ') else {
            continue;
        };
        entry_called |= name == entry;
        if declared(name) {
            if helper && define(name).is_some() {
                taken.insert(name);
            }
            continue;
        }
        let rank = rank_of(ty);
        let kept = widest.entry(name).or_insert((rank, ty));
        if replaces((rank, ty), *kept) {
            *kept = (rank, ty);
        }
    }
    taken.extend(helpers.keys().filter(|name| imports.contains_key(*name) && define(name).is_some()));
    helpers.retain(|name, _| !imports.contains_key(name));
    if ccarm {
        for name in crate::kuna_extports::names() {
            helpers.remove(name);
            if declared(name) || imports.contains_key(name) {
                taken.insert(name);
            }
        }
        use crate::kuna_codespace::{READ, WRITE, WRITE_PAIR};
        for (provider, needed) in [
            ("kuna_code_get_pair", helpers.contains_key(READ) || helpers.contains_key(WRITE)),
            ("kuna_code_put_pair", helpers.contains_key(WRITE_PAIR) || helpers.contains_key(WRITE)),
        ] {
            if needed && (declared(provider) || imports.contains_key(provider)) {
                taken.insert(provider);
            }
        }
    }
    // The compiler gives a call of the program's function its own instruction.
    let entry_conflict = ccarm && (entry_called || helpers.contains_key(crate::kuna_porterror::CHECK) && declared(entry));
    let mut out = String::new();
    if entry_conflict {
        let _ = writeln!(out, "\n#ifdef _CCARM\n#error \"{entry} is a function of the compiler and a name of the program: rename the latter\"\n#endif");
    }
    if !taken.is_empty() {
        out.push_str("\n#ifdef _CCARM\n");
        for name in taken {
            let _ = writeln!(out, "#error \"{name} is a p-code helper of the code and a name of the program: rename one\"");
        }
        out.push_str("#endif\n");
    }
    if !imports.is_empty() {
        out.push_str("\n/* the imports the code calls with no known prototype */\n");
        for (name, (_, ty)) in imports {
            let _ = writeln!(out, "extern {ty} {name}(KUNA_ANY_ARGS);");
        }
    }
    if helpers.is_empty() {
        return out;
    }
    // A host compiler can still declare the check when ccarm cannot define it.
    let defined: BTreeMap<&str, String> = helpers
        .keys()
        .filter(|&&name| !entry_conflict || name != crate::kuna_porterror::CHECK)
        .filter_map(|&name| Some((name, define(name)?)))
        .collect();
    if !defined.is_empty() {
        out.push_str("\n/* the p-code helpers the code calls */\n#ifdef _CCARM\n");
        out.extend(defined.values().map(String::as_str));
        out.push_str("#endif\n");
    }
    out.push_str(
        "\n/* the p-code helpers, user-defined operations and halts the code calls:\n   \
         define KUNA_DECLARE_HELPERS to declare each one the including code has not\n   \
         defined as a macro */\n#ifdef KUNA_DECLARE_HELPERS\n",
    );
    for (name, (_, ty)) in helpers {
        let guard = if defined.contains_key(name) {
            format!("#if !defined({name}) && !defined(_CCARM)")
        } else {
            format!("#ifndef {name}")
        };
        let _ = write!(out, "{guard}\nextern {ty} {name}(KUNA_ANY_ARGS);\n#endif\n");
    }
    out.push_str("#endif\n");
    out
}

/// The output width a declared type stands for, by which the widest of two is
/// kept: [`returns_of`]'s spellings.
fn rank_of(ty: &str) -> i32 {
    match ty {
        "void" => -1,
        "bool" => 1,
        "float" | "int" => 4,
        "double" => 8,
        "long double" => 16,
        _ => ty.strip_prefix("undefined").and_then(|n| n.parse().ok()).unwrap_or(0),
    }
}

/// Whether `new` replaces `kept` as a name's declared type: a wider output, or
/// at the same width the `undefinedN` spelling, which takes the integer
/// operators a float spelling does not, so the choice is the same in any order.
fn replaces(new: (i32, &str), kept: (i32, &str)) -> bool {
    new.0 > kept.0 || (new.0 == kept.0 && new.1.starts_with("undefined") && !kept.1.starts_with("undefined"))
}

pub(crate) fn declarable(name: &str) -> bool {
    is_identifier(name) && !C_KEYWORDS.contains(&name)
}

/// Give a jump stub's `proto` and its definition in `code` an unknown parameter
/// list, `(KUNA_ANY_ARGS)`, where kuna recovered `(void)`. A stub's body only
/// jumps through the import's slot, so kuna sees no parameter, while its
/// callers pass the import's arguments, which `(void)` would refuse.
/// Both change, or neither: the definition is the line that starts with the
/// prototype's declarator. A stub kuna recovered parameters for is left as it
/// is, and so is a declarator whose last `(void)` is not the function's own, as
/// in a function returning a function pointer. Before C23, clang warns at a
/// call that passes arguments to `()` (`-Wdeprecated-non-prototype`); it
/// compiles. Returns the bytes of the old `code` it rewrote, the definition's
/// `void`, so a caller holding a map of the code's tokens can follow the edit.
pub fn unknown_stub_params(proto: &mut Option<String>, code: &mut Option<String>) -> Option<Range<usize>> {
    let (Some(proto), Some(code)) = (proto.as_mut(), code.as_mut()) else {
        return None;
    };
    let declarator = proto.trim().trim_end_matches(';').to_owned();
    let head = declarator
        .strip_suffix("(void)")
        .filter(|head| head.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))?;
    let at = definition_line(code, &declarator)?;
    let open = format!("{head}(KUNA_ANY_ARGS)");
    code.replace_range(at..at + declarator.len(), &open);
    *proto = proto.replacen(&declarator, &open, 1);
    let void = at + head.len() + 1;
    Some(void..void + "void".len())
}

/// Does the decompile `data` of a jump stub leave unknown what the stub
/// forwards, so that a `(void)` kuna recovered for it says nothing? It does
/// where kuna could not follow the stub's jump: the flow treated the jump as a
/// call through the slot (a call whose jump table failed, `Treating indirect
/// jump as call`), as at an import's PLT stub. It does too where the stub took
/// a tail call to the export its image binds it to whose arguments nothing
/// proved ([`crate::kuna_gottailcall::left_unproven`]). It does not where kuna resolved
/// the jump: the flow followed a one-destination table into the destination's
/// body, whose reads the recovered prototype states, or `gottailcall` took a
/// tail call to a function a callee-first run filed as taking and returning
/// nothing, or whose statement it checked against this decompile. A `(void)`
/// there is what kuna proved: `void tick(void)`, which tail-calls `bump`
/// through its GOT slot in an `-fno-plt` build. It reads every comment of the
/// program, so ask it of a stub only.
pub fn stub_forwards_unknown(arch: &Architecture, data: &Funcdata) -> bool {
    let unfollowed = (0..data.num_calls()).any(|i| {
        let call = data.get_call_specs(i);
        call.is_bad_jump_table() && data.obank().get(call.get_op()).is_some_and(|op| !op.is_dead())
    });
    unfollowed || crate::kuna_gottailcall::left_unproven(arch, data)
}

/// Does the decompile `data` do nothing but jump where kuna could not follow:
/// its one call is the jump the flow treated as a call through a slot (a call
/// whose jump table failed), and it stores nothing to memory? Whatever its
/// code's shape, such a function hands its caller's arguments on as they came:
/// a PLT entry or header on any architecture (ARM's `add ip, pc; ldr pc`,
/// RISC-V's `auipc t3; ld t3; jalr t1, t3`, a PowerPC64 call stub or its
/// `__glink_PLTresolve`), a Mach-O or IFUNC stub, or a thunk through a pointer
/// kuna cannot read. A register written to compute the target, or a save to
/// the stack frame, is no store to memory; a user-defined operation (a trap, an
/// undefined instruction) is more than the jump.
pub fn only_forwards(data: &Funcdata) -> bool {
    let obank = data.obank();
    let live = |id: OpId| obank.get(id).is_some_and(|op| !op.is_dead());
    let mut calls = (0..data.num_calls()).map(|i| data.get_call_specs(i)).filter(|call| live(call.get_op()));
    calls.next().is_some_and(|call| call.is_bad_jump_table())
        && calls.next().is_none()
        && !obank.iter_code(OpCode::CPUI_STORE).any(live)
        && !obank.iter_code(OpCode::CPUI_CALLOTHER).any(live)
}

/// The address of the slot the jump of `data` that kuna could not follow reads
/// its target from, where that address is fixed: the target is the word at a
/// constant address of the data space, read directly or through a LOAD of a
/// constant pointer. `None` where the slot is reached through a register (a
/// TOC or GOT base) or the target is computed.
pub fn forwarded_slot(arch: &Architecture, data: &Funcdata) -> Option<u64> {
    let ram = arch.manage().get_default_data_space()?;
    let call = (0..data.num_calls()).map(|i| data.get_call_specs(i)).find(|call| call.is_bad_jump_table())?;
    let op = data.obank().get(call.get_op()).filter(|op| !op.is_dead())?;
    let target = data.vbank().get(op.get_in(0)?)?;
    match target.get_def().and_then(|def| data.obank().get(def)) {
        None => (!target.is_constant() && target.get_space().get_index() == ram.get_index())
            .then(|| target.get_offset()),
        Some(load) if load.code() == OpCode::CPUI_LOAD => {
            let pointer = data.vbank().get(load.get_in(1)?)?;
            pointer.is_constant().then(|| pointer.get_offset())
        }
        Some(_) => None,
    }
}

/// Where `code`'s definition line starts with `declarator`: at the start of a
/// line, followed by the end of the line or a trailing comment.
fn definition_line(code: &str, declarator: &str) -> Option<usize> {
    let bytes = code.as_bytes();
    code.match_indices(declarator).map(|(at, _)| at).find(|&at| {
        (at == 0 || bytes[at - 1] == b'\n')
            && matches!(bytes.get(at + declarator.len()), None | Some(b'\n' | b' '))
    })
}

fn is_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn returns(fd: &Funcdata, code: OpCode, out: Option<VarnodeId>) -> Option<Returns> {
    let out = out.and_then(|out| fd.vbank().get(out));
    let float = out.is_some_and(|vn| vn.get_type().get_metatype() == type_metatype::TYPE_FLOAT);
    returns_of(code, out.map(|vn| vn.get_size()), float)
}

/// The type `returns` is for a call of `name`: the order a comparison gives is
/// a signed number.
fn signed(name: &str, returns: Returns) -> Returns {
    match name.trim_start_matches("builtin_") {
        "strcmp" | "memcmp" if returns.0 == 4 => (4, "int"),
        _ => returns,
    }
}

/// The declared type of a call to `code`'s helper, operation or import with an
/// output of `size` bytes, or with none; `float` says the output is typed a
/// float, which spells a user-defined operation's (`FLOAT_RINT`) or an import's
/// output as the float of its width, but not a p-code helper's (`SUB168`).
fn returns_of(code: OpCode, size: Option<i32>, float: bool) -> Option<Returns> {
    use OpCode::*;
    let Some(size) = size else {
        return Some((-1, "void"));
    };
    if matches!(code, CPUI_INT_CARRY | CPUI_INT_SCARRY | CPUI_INT_SBORROW | CPUI_FLOAT_NAN) {
        return Some((rank_of("bool"), "bool"));
    }
    let float_name = match size {
        4 => Some("float"),
        8 => Some("double"),
        10 | 16 => Some("long double"),
        _ => None,
    };
    let ty = if matches!(
        code,
        CPUI_FLOAT_ABS | CPUI_FLOAT_SQRT | CPUI_FLOAT_CEIL | CPUI_FLOAT_FLOOR | CPUI_FLOAT_ROUND
    ) {
        float_name?
    } else if let Some(ty) = float_name.filter(|_| float && matches!(code, CPUI_CALLOTHER | CPUI_CALL)) {
        ty
    } else {
        match size {
            1 => "undefined1",
            2 => "undefined2",
            3 => "undefined3",
            4 => "undefined4",
            5 => "undefined5",
            6 => "undefined6",
            7 => "undefined7",
            8 => "undefined8",
            16 => "undefined16",
            32 => "undefined32",
            _ => return None,
        }
    };
    Some((rank_of(ty), ty))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_provider_cannot_bind_to_a_function_of_the_image() {
        for name in ["ext_write", "ext_read_port", "io_write_port", "io_read"] {
            let calls = ["void ext_write_port(KUNA_ANY_ARGS);"];
            assert!(header_block(calls, |s| s == name, true).contains(&format!("#error \"{name} is ")));
            assert!(!header_block(calls, |s| s == name, false).contains("#error"));
        }
    }

    #[test]
    fn a_name_called_with_and_without_an_output_is_declared_with_the_widest() {
        let mut calls = Calls::default();
        calls.note("rdtsc", (-1, "void"));
        calls.note("rdtsc", (8, "undefined8"));
        calls.note("rdtsc", (4, "undefined4"));
        calls.note("LOCK", (-1, "void"));

        assert_eq!(
            calls.declarations(),
            ["void LOCK(KUNA_ANY_ARGS);", "undefined8 rdtsc(KUNA_ANY_ARGS);"]
        );
        assert_eq!(calls.declarations().len(), 2, "reading the set leaves it in place");
        assert!(Calls::default().declarations().is_empty());
    }

    #[test]
    fn the_header_declares_each_helper_once_at_its_widest_under_the_opt_in() {
        let declarations = [
            "void rdtsc(KUNA_ANY_ARGS);",
            "bool SCARRY4(KUNA_ANY_ARGS);",
            "undefined8 rdtsc(KUNA_ANY_ARGS);",
            "undefined4 rdtsc(KUNA_ANY_ARGS);",
            "long double FLOOR(KUNA_ANY_ARGS);",
            "int puts(char *a0);",
            "void syscall(KUNA_ANY_ARGS);",
        ];

        let block = header_block(declarations, |name| name == "syscall", false);

        assert_eq!(
            block,
            "\n/* the p-code helpers, user-defined operations and halts the code calls:\n   \
             define KUNA_DECLARE_HELPERS to declare each one the including code has not\n   \
             defined as a macro */\n#ifdef KUNA_DECLARE_HELPERS\n\
             #ifndef FLOOR\nextern long double FLOOR(KUNA_ANY_ARGS);\n#endif\n\
             #ifndef SCARRY4\nextern bool SCARRY4(KUNA_ANY_ARGS);\n#endif\n\
             #ifndef rdtsc\nextern undefined8 rdtsc(KUNA_ANY_ARGS);\n#endif\n\
             #endif\n"
        );
        assert!(is_helper(" bool SCARRY4(KUNA_ANY_ARGS); ") && !is_helper("int puts(char *a0);"));
        assert_eq!(header_block(["int puts(char *a0);"], |_| false, false), "");
    }

    #[test]
    fn the_header_always_declares_each_import_once_at_its_widest() {
        let mut calls = Calls::default();
        calls.note("got_value", (4, "undefined4"));
        assert_eq!(calls.import_declarations(), ["extern undefined4 got_value(KUNA_ANY_ARGS);"]);
        let declarations = [
            "extern void __libc_start_main(KUNA_ANY_ARGS);",
            "extern void got_value(KUNA_ANY_ARGS);",
            "extern undefined4 got_value(KUNA_ANY_ARGS);",
            "extern double scale(KUNA_ANY_ARGS);",
            "extern undefined8 strfry(KUNA_ANY_ARGS);",
            "undefined8 rdtsc(KUNA_ANY_ARGS);",
            "void syscall(KUNA_ANY_ARGS);",
            "extern undefined8 syscall(KUNA_ANY_ARGS);",
        ];

        let block = header_block(declarations, |name| name == "strfry", false);

        assert_eq!(
            block,
            "\n/* the imports the code calls with no known prototype */\n\
             extern void __libc_start_main(KUNA_ANY_ARGS);\n\
             extern undefined4 got_value(KUNA_ANY_ARGS);\n\
             extern double scale(KUNA_ANY_ARGS);\n\
             extern undefined8 syscall(KUNA_ANY_ARGS);\n\
             \n/* the p-code helpers, user-defined operations and halts the code calls:\n   \
             define KUNA_DECLARE_HELPERS to declare each one the including code has not\n   \
             defined as a macro */\n#ifdef KUNA_DECLARE_HELPERS\n\
             #ifndef rdtsc\nextern undefined8 rdtsc(KUNA_ANY_ARGS);\n#endif\n\
             #endif\n"
        );
        assert!(is_helper("extern void __libc_start_main(KUNA_ANY_ARGS);"));
        assert_eq!(header_block(["extern void exit(KUNA_ANY_ARGS);"], |name| name == "exit", false), "");
    }

    #[test]
    fn a_compiler_without_wide_operators_gets_the_definitions_used() {
        let mut calls = Calls::default();
        calls.record_sized("NOT5", 5);
        calls.record_sized("LT5", 1);
        calls.record_sized("rdtsc", 5);
        let lines = calls.declarations();
        let block = |ccarm| header_block(lines.iter().map(String::as_str), |_| false, ccarm);
        let (own, other) = (block(true), block(false));
        let (own, rest) = own.split_once("#endif\n").unwrap();
        assert!(own.contains("#ifdef _CCARM\n") && own.contains("static undefined5 NOT5(undefined5 a)\n{\n"), "{own}");
        assert!(own.contains("static int LT5(") && !own.contains("LE5(") && !own.contains("rdtsc"), "{own}");
        assert!(rest.contains("#if !defined(NOT5) && !defined(_CCARM)\nextern undefined5 NOT5(KUNA_ANY_ARGS);\n"), "{rest}");
        assert!(rest.contains("#ifndef rdtsc\n"), "{rest}");
        assert!(!other.contains("_CCARM") && !other.contains("static"), "{other}");
    }

    #[test]
    fn a_program_symbol_does_not_take_the_place_of_a_wide_helper() {
        let block = header_block([
            "undefined5 NOT5(KUNA_ANY_ARGS);", "float BITS_FLOAT(KUNA_ANY_ARGS);",
            "extern void BITS_FLOAT(KUNA_ANY_ARGS);", "undefined2 ZEXT12(KUNA_ANY_ARGS);",
        ], |name| name == "NOT5", true);
        assert!(block.contains("#error \"NOT5 ") && block.contains("#error \"BITS_FLOAT "), "{block}");
        assert!(block.contains("ZEXT12(unsigned int x)") && !block.contains("static undefined5 NOT5("), "{block}");
    }

    /// The definition line may carry a trailing comment, and a mention in a
    /// comment above it is not the definition. A recovered parameter, no
    /// definition line, or a `(void)` that is not the function's own changes
    /// neither the prototype nor the code.
    #[test]
    fn a_stub_recovered_with_no_parameters_takes_any() {
        let rewrite = |proto: &str, code: &str| {
            let (mut proto, mut code) = (Some(proto.to_owned()), Some(code.to_owned()));
            unknown_stub_params(&mut proto, &mut code);
            (proto.unwrap(), code.unwrap())
        };
        // What it returns is where the definition's `void` was.
        let old = "// was void f(void) once\nvoid f(void) // warn: bad data\n{\n}";
        let (mut proto, mut code) = (Some("void f(void);".to_owned()), Some(old.to_owned()));
        let void = unknown_stub_params(&mut proto, &mut code).expect("the stub's (void) is rewritten");
        assert_eq!((&old[void.clone()], void.start), ("void", old.find("f(void) //").unwrap() + 2));
        let (mut proto, mut code) = (Some("char *strdup(char *a0);".to_owned()), Some("char *strdup(char *a0)\n{\n}".to_owned()));
        assert_eq!(unknown_stub_params(&mut proto, &mut code), None);
        assert_eq!(
            rewrite("unsigned long strfry(void);", "unsigned long strfry(void)\n{\n  return (*dat_1002730)();\n}"),
            (
                "unsigned long strfry(KUNA_ANY_ARGS);".to_owned(),
                "unsigned long strfry(KUNA_ANY_ARGS)\n{\n  return (*dat_1002730)();\n}".to_owned()
            )
        );
        assert_eq!(
            rewrite("void f(void);", "// was void f(void) once\nvoid f(void) // warn: bad data\n{\n}").1,
            "// was void f(void) once\nvoid f(KUNA_ANY_ARGS) // warn: bad data\n{\n}"
        );
        assert_eq!(
            rewrite("char *strdup(char *a0);", "char *strdup(char *a0)\n{\n}"),
            ("char *strdup(char *a0);".to_owned(), "char *strdup(char *a0)\n{\n}".to_owned())
        );
        assert_eq!(
            rewrite("void f(void);", "// void f(void)\nint g(void)\n{\n}"),
            ("void f(void);".to_owned(), "// void f(void)\nint g(void)\n{\n}".to_owned())
        );
        assert_eq!(
            rewrite("int (*f(void))(void);", "int (*f(void))(void)\n{\n}"),
            ("int (*f(void))(void);".to_owned(), "int (*f(void))(void)\n{\n}".to_owned())
        );
        let (mut none, mut code) = (None, Some("x".to_owned()));
        unknown_stub_params(&mut none, &mut code);
        assert_eq!(code.as_deref(), Some("x"));
    }

    #[test]
    fn a_same_width_tie_keeps_the_undefined_spelling_in_either_order() {
        for (first, second) in [((8, "double"), (8, "undefined8")), ((8, "undefined8"), (8, "double"))] {
            let mut calls = Calls::default();
            calls.note("SUB168", first);
            calls.note("SUB168", second);
            assert_eq!(calls.declarations(), ["undefined8 SUB168(KUNA_ANY_ARGS);"]);
        }
        let caller = ["double SUB168(KUNA_ANY_ARGS);", "long double FLOAT_RINT(KUNA_ANY_ARGS);"];
        let other = ["undefined8 SUB168(KUNA_ANY_ARGS);", "undefined16 FLOAT_RINT(KUNA_ANY_ARGS);"];
        let forward = header_block(caller.into_iter().chain(other), |_| false, false);
        let backward = header_block(other.into_iter().chain(caller), |_| false, false);
        assert_eq!(forward, backward);
        assert!(forward.contains("extern undefined8 SUB168(KUNA_ANY_ARGS);"), "{forward}");
        assert!(forward.contains("extern undefined16 FLOAT_RINT(KUNA_ANY_ARGS);"), "{forward}");
        let wider = header_block(["undefined8 FLOAT_RINT(KUNA_ANY_ARGS);", "long double FLOAT_RINT(KUNA_ANY_ARGS);"], |_| false, false);
        assert!(wider.contains("extern long double FLOAT_RINT(KUNA_ANY_ARGS);"), "{wider}");
    }

    #[test]
    fn a_string_comparison_is_declared_signed() {
        let mut calls = Calls::default();
        for name in ["strcmp", "builtin_memcmp", "strlen"] {
            calls.note(name, signed(name, (4, "undefined4")));
        }
        assert_eq!(
            calls.declarations(),
            ["int builtin_memcmp(KUNA_ANY_ARGS);", "int strcmp(KUNA_ANY_ARGS);", "undefined4 strlen(KUNA_ANY_ARGS);"]
        );
        let lines = calls.declarations();
        let block = header_block(lines.iter().map(String::as_str), |_| false, false);
        assert!(block.contains("#ifndef strcmp\nextern int strcmp(KUNA_ANY_ARGS);\n#endif\n"), "{block}");
    }

    #[test]
    fn only_a_c_identifier_that_is_not_a_keyword_is_declared() {
        for name in ["SCARRY4", "halt_baddata", "_x", "a1", "breakpoint", "syscall"] {
            assert!(declarable(name), "{name}");
        }
        for name in ["CALLOTHER[0x5]", "r#match", "1a", "", "a-b", "break", "asm", "_Bool", "typeof"] {
            assert!(!declarable(name), "{name}");
        }
    }

    #[test]
    fn a_call_is_declared_with_the_type_of_its_output() {
        use OpCode::*;
        let cases = [
            (CPUI_INT_CARRY, Some(1), false, Some((1, "bool"))),
            (CPUI_INT_SCARRY, Some(1), false, Some((1, "bool"))),
            (CPUI_INT_SBORROW, Some(1), false, Some((1, "bool"))),
            (CPUI_FLOAT_NAN, Some(1), false, Some((1, "bool"))),
            (CPUI_INT_ZEXT, Some(1), false, Some((1, "undefined1"))),
            (CPUI_INT_SEXT, Some(2), false, Some((2, "undefined2"))),
            (CPUI_CALLOTHER, Some(3), false, Some((3, "undefined3"))),
            (CPUI_POPCOUNT, Some(4), false, Some((4, "undefined4"))),
            (CPUI_CALLOTHER, Some(5), false, Some((5, "undefined5"))),
            (CPUI_CALLOTHER, Some(6), false, Some((6, "undefined6"))),
            (CPUI_CALLOTHER, Some(7), false, Some((7, "undefined7"))),
            (CPUI_SUBPIECE, Some(8), false, Some((8, "undefined8"))),
            (CPUI_PIECE, Some(16), false, Some((16, "undefined16"))),
            (CPUI_CALLOTHER, Some(32), false, Some((32, "undefined32"))),
            (CPUI_CALLOTHER, None, false, Some((-1, "void"))),
            (CPUI_FLOAT_ABS, Some(4), false, Some((4, "float"))),
            (CPUI_FLOAT_SQRT, Some(8), false, Some((8, "double"))),
            (CPUI_FLOAT_ROUND, Some(10), false, Some((16, "long double"))),
            (CPUI_FLOAT_CEIL, Some(16), false, Some((16, "long double"))),
            (CPUI_FLOAT_FLOOR, Some(8), false, Some((8, "double"))),
            (CPUI_CALLOTHER, Some(12), false, None),
            (CPUI_FLOAT_ABS, Some(2), false, None),
            (CPUI_CALLOTHER, Some(8), true, Some((8, "double"))),
            (CPUI_CALLOTHER, Some(4), true, Some((4, "float"))),
            (CPUI_CALLOTHER, Some(10), true, Some((16, "long double"))),
            (CPUI_CALLOTHER, Some(2), true, Some((2, "undefined2"))),
            (CPUI_CALLOTHER, None, true, Some((-1, "void"))),
            (CPUI_SUBPIECE, Some(8), true, Some((8, "undefined8"))),
            (CPUI_PIECE, Some(16), true, Some((16, "undefined16"))),
            (CPUI_INT_ZEXT, Some(4), true, Some((4, "undefined4"))),
            (CPUI_CALL, None, false, Some((-1, "void"))),
            (CPUI_CALL, Some(4), false, Some((4, "undefined4"))),
            (CPUI_CALL, Some(8), true, Some((8, "double"))),
        ];
        for (code, size, float, returns) in cases {
            assert_eq!(returns_of(code, size, float), returns, "{code:?} {size:?} {float}");
        }
    }
}
