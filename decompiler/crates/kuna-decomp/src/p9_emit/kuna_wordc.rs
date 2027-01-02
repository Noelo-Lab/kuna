//! (kuna) C for a target whose `char` is a whole machine word, today only
//! Carmel: its compiler, `ccarm`, has 16-bit `char`, `short` and `int`, 32-bit
//! `long`, and no wider integer.
//!
//! The project header must give a DATA object the extent it has in the image.
//! The general prelude assumes 8-bit bytes, so `ccarm` gets typedefs of its own
//! ([`prelude`]) and other compilers keep the general ones. A record is printed
//! with every bit it does not name accounted for ([`members`]), since the
//! position of a bit field follows from the ones before it.

use std::fmt::Write as _;
use std::rc::Rc;

use crate::architecture::Architecture;
use crate::dtype::{Datatype, DatatypeKind, TypeBitField, TypeField};
use crate::printc::{declaration_text, sanitize_type_name, RealTypeCtx};

/// One part of a structure, in the order C lays them out.
pub enum Member<'a> {
    Field(&'a TypeField),
    Bits(&'a TypeBitField),
    /// Whole words without a name, as a byte offset and size.
    Padding { offset: i32, size: i32 },
    /// Bits without a name inside one word. `implied` when the next member
    /// starts a word anyway.
    Gap { start: i32, bits: i32, implied: bool },
}

/// The members of a structure in words of `word` bytes, with no bit left out,
/// or None when C cannot give them these places.
pub fn members(ct: &Datatype, word: i32) -> Option<Vec<Member<'_>>> {
    let DatatypeKind::Struct { field, bitfield } = &ct.kind else { return None };
    if word <= 0 {
        return None;
    }
    let bits = word.checked_mul(8)?;
    let mut placed = Vec::with_capacity(field.len() + bitfield.len());
    for f in field {
        let size = f.field_type.get_size();
        if f.offset < 0 || size <= 0 || f.offset % word != 0 || size % word != 0 {
            return None;
        }
        placed.push((f.offset.checked_mul(8)?, size.checked_mul(8)?, Member::Field(f)));
    }
    for b in bitfield {
        let within = b.least_sig_bit >= 0 && b.num_bits > 0 && b.least_sig_bit <= bits - b.num_bits;
        if b.is_big_endian || b.byte_size != word || b.byte_offset < 0 || b.byte_offset % word != 0 || !within {
            return None;
        }
        placed.push((b.byte_offset.checked_mul(8)?.checked_add(b.least_sig_bit)?, b.num_bits, Member::Bits(b)));
    }
    placed.sort_by_key(|&(start, ..)| start);
    let mut out = Vec::with_capacity(placed.len());
    let mut at = 0;
    for (start, size, member) in placed {
        if start < at {
            return None;
        }
        fill(&mut out, at, start, bits, matches!(member, Member::Field(_)));
        out.push(member);
        at = start.checked_add(size)?;
    }
    let end = ct.get_size().checked_mul(8)?;
    if at > end || end % bits != 0 {
        return None;
    }
    fill(&mut out, at, end, bits, true);
    Some(out)
}

/// Cover the bits from `at` to `end`. `aligned` when what follows starts a word.
fn fill(out: &mut Vec<Member<'_>>, mut at: i32, end: i32, word: i32, aligned: bool) {
    while at < end {
        let whole = (end - at) / word * word;
        if at % word == 0 && whole > 0 {
            out.push(Member::Padding { offset: at / 8, size: whole / 8 });
            at += whole;
        } else {
            let bits = (word - at % word).min(end - at);
            // Words of padding are an ordinary member, which starts a word too.
            let implied = (at + bits) % word == 0 && (aligned || end - at > bits);
            out.push(Member::Gap { start: at, bits, implied });
            at += bits;
        }
    }
}

/// The body of `struct name`, or None when [`members`] has none.
pub(crate) fn structure(ct: &Rc<Datatype>, name: &str, rt: &RealTypeCtx) -> Option<String> {
    let word = rt.model.char_size;
    let mut out = format!("struct {name} {{\n");
    for member in members(ct, word)? {
        let _ = match member {
            Member::Field(f) => {
                writeln!(out, "    {};", declaration_text(&f.field_type, &sanitize_type_name(&f.name), rt.clone()))
            }
            Member::Bits(b) => {
                let text = declaration_text(&b.field_type, &sanitize_type_name(&b.name), rt.clone());
                writeln!(out, "    {text} : {};", b.num_bits)
            }
            Member::Padding { offset, size } => writeln!(out, "    undefined2 _pad{offset:x}[{}];", size / word),
            Member::Gap { bits, implied: false, .. } => writeln!(out, "    unsigned int : {bits};"),
            Member::Gap { .. } => Ok(()),
        };
    }
    out.push_str("};\n");
    Some(out)
}

/// `ty name` as the exported C spells it, or the type alone without a name.
pub fn declaration(arch: &Architecture, ty: &Rc<Datatype>, name: &str) -> String {
    let text = declaration_text(ty, name, RealTypeCtx::from_arch(arch, arch.print().out_lang()));
    text.trim_end().to_string()
}

/// Scalar widths alone do not identify a compiler or its pointer ABI.
pub fn applies(arch: &Architecture) -> bool {
    arch.archid.starts_with("Carmel:")
}

/// `char` and `int` both occupy a word. Reserve `char` for text.
pub(crate) fn integer(size: i32, signed: bool) -> Option<&'static str> {
    match (size, signed) {
        (2, true) => Some("int"),
        (2, false) => Some("unsigned int"),
        (3 | 4, true) => Some("long"),
        (3 | 4, false) => Some("unsigned long"),
        _ => None,
    }
}

/// The recompile prelude: `general` for every compiler but `ccarm`, which also
/// knows `_at`, the placement the others are to ignore.
pub(crate) fn prelude(general: &str) -> String {
    format!("{GUARD}{CCARM}#else\n{general}{IGNORED}#endif\n{}", crate::kuna_extports::DECLARATIONS)
}

/// Do not let another compiler silently accept code selected for ccarm.
pub(crate) fn tasking_prelude(dynamic_ecfg: bool) -> String {
    let mode = if dynamic_ecfg { "Read ecfg at entry unless explicitly stated. Assume pacfg = 0" } else { "ecfg = 0 and pacfg = 0" };
    format!(
        "{GUARD}{CCARM}{CONTRACT}{mode}{MODE_RULES}#else\n#error \"TASKING C requires ccarm; use --option carmelc portable for other compilers\"\n#endif\n{}",
        crate::kuna_extports::DECLARATIONS,
    )
}

const GUARD: &str = "#ifdef _CCARM\n";

/// What `kuna_carmelqueues` takes for granted. Portable C passes the state on.
const CONTRACT: &str = "\
/* What this C assumes at every call, entry and return:\n   \
   - Every earlier write has landed. pending* and next_* are 0.\n     \
     Exception: functions with a \"Pipeline:\" warning pass such writes on in them.\n   \
   - Hardware loops: a callee brings back the loop level and registers it was given.\n   \
   - A long argument or result, unsigned too, is extended by its sign to 40 bits. The compiler\n     \
     relies on it, but does not always extend a sum. This C does.\n   \
   - ";
const MODE_RULES: &str = " at entry. If the known callers set another value, that value is used\n     \
     and the function says \"every known caller sets\"; if they differ, the C reads the register.\n     \
     \"assumes\" marks a function whose text depends on a value that no known caller proves.\n     \
     \"calls an unknown function with\" marks a call through a pointer with other values. The\n     \
     function it reaches runs with those, whatever its own text says.\n   \
   Nothing is assumed about est, ccfg1, ccfg2 and ctbl, nor in interrupt handlers about ecfg and\n   \
   pacfg. Direct calls between the functions of this file were checked. Code outside it, and any\n   \
   function that a pointer reaches, must keep to these rules. One with a \"Pipeline:\" warning does not. */\n";

/// Keep ordinary memory accesses ordered around changes to the interrupt mask.
/// `R` prevents scheduling across them, `H` keeps them out of short hardware loops.
pub fn ordered(calls: &[String]) -> Option<(&'static str, &'static str)> {
    calls.iter().any(|call| matches!(call.trim(), "void _disable(KUNA_ANY_ARGS);" | "void _enable(KUNA_ANY_ARGS);"))
        .then_some(("#pragma optimize RH\n", "\n#pragma endoptimize"))
}

/// These bytes must come from the original caller on every entry. Do not
/// synthesize zero-initialized storage for them in the project.
pub fn entry_input(name: &str) -> bool {
    super::kuna_entryguard::STATE.contains(&name)
}

/// Additional storage types in a project header need the same two layouts.
pub fn is_ccarm_prelude(prelude: &str) -> bool {
    // Project headers can start with the assertions that supplied entry state.
    prelude.contains(GUARD)
}

const CCARM: &str = "\
/* kuna recompile prelude (generated): char and int are one 16-bit word */
/* Run with hardware ECFG = 0. The C variable ecfg models the original machine. */
#define bool char
#define true 1
#define false 0
#ifndef NULL
#define NULL ((void *)0)
#endif
#define KUNA_ANY_ARGS
typedef signed char int1; /* a word; 1 byte in the decompiler */
typedef unsigned char uint1; /* a word; 1 byte in the decompiler */
typedef unsigned char xunknown1; /* a word; 1 byte in the decompiler */
typedef unsigned char undefined; /* a word; 1 byte in the decompiler */
typedef unsigned char undefined1; /* a word; 1 byte in the decompiler */
typedef int int2;
typedef char wchar2; /* a character of one word */
typedef unsigned int uint2;
typedef unsigned int xunknown2;
typedef unsigned int undefined2;
typedef long int4;
typedef long wchar4;
typedef unsigned long uint4;
typedef unsigned long xunknown4;
typedef unsigned long undefined3; /* 3 bytes in the decompiler */
typedef unsigned long undefined4;
typedef struct { unsigned long lo; unsigned int hi; } undefined5; /* 5 bytes in the decompiler; hi is 0 to 0xff */
typedef struct { unsigned int w[3]; } undefined6;
typedef struct { unsigned int w[4]; } undefined7; /* 7 bytes in the decompiler */
typedef struct { unsigned int w[4]; } undefined8;
typedef undefined8 int8;
typedef undefined8 uint8;
typedef undefined8 xunknown8;
typedef struct { unsigned int w[8]; } undefined16;
typedef struct { unsigned int w[16]; } undefined32;
typedef float float4;
typedef double float8;
typedef double float10; /* sizeof differs */
typedef double float16; /* sizeof differs */
typedef void code(); /* a pointer to it is two words */
";

const IGNORED: &str = "\
/* placement in the target's memory, for its own compiler */
#define _at(address)
";

#[cfg(test)]
#[path = "kuna_wordc/tests.rs"]
mod tests;
