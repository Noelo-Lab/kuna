//! (kuna) C for data accesses of the program memory of a target of
//! [`crate::kuna_wordc`].
//!
//! CODE and DATA are two memories there, and one number names a word of each. A CODE
//! word has 24 bits and a 24-bit address. `ccarm` has pointers to DATA only, of 16
//! bits, so `*p` for a CODE address would read another memory. The C calls a
//! function instead: `code_read(n)`, which returns the word without a sign, and
//! `code_write(n, v)`. The address stays an integer: [`accesses`] keeps type
//! inference from making a pointer of it.
//!
//! The processor copies only whole pairs of CODE words, an even one and the odd one
//! behind it, to or from three DATA words. `code_write` therefore keeps the other
//! word of its pair. A program that stores both gets `code_write_pair(n, even, odd)`
//! ([`pairs`]), which is one copy like the original and reads nothing.
//!
//! For `ccarm` the project defines the functions that it calls, once
//! ([`definitions`]): how a pair is packed, and that one word is written with the
//! other word of its pair. They are ordinary functions: the compiler reserves only
//! one word for a local array in an `_inline` function. The copy of a pair is no C.
//! `kuna_code_get_pair(to, n)` and `kuna_code_put_pair(n, from)` are external, and
//! the program does not link until its user supplies them. Each has to finish the
//! copy before it returns, so that a read behind a write gets the new words. For
//! another compiler, and for an access of another size, the functions above are
//! external themselves.

use std::borrow::Cow;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::op::pcodeop_addlflags::kuna_postinc;

/// Bytes of a CODE word.
const WORD: i32 = 3;
/// Bits of the address of one.
const ADDRESS_BITS: u32 = 24;

pub(crate) const READ: &str = "code_read";
pub(crate) const WRITE: &str = "code_write";
pub(crate) const WRITE_PAIR: &str = "code_write_pair";

/// Whether `op` is a `LOAD` or `STORE` of CODE that C has no pointer for.
pub(crate) fn accesses(fd: &Funcdata, op: OpId) -> bool {
    let arch = fd.get_arch();
    if !arch.code_calls {
        return false;
    }
    fd.obank().get(op)
        .filter(|o| matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE))
        .and_then(|o| fd.vbank().get(o.get_in(0)?))
        .and_then(|space| arch.manage().get_space(space.get_offset() as i32))
        .is_some_and(|space| space.get_name() == "CODE")
}

/// An access as the C calls it.
pub(crate) struct Access {
    pub name: Cow<'static, str>,
    /// The address: what the casts and the truncation to 24 bits were applied to,
    /// since the functions use no other bits.
    pub at: VarnodeId,
}

pub(crate) fn access(fd: &Funcdata, op: OpId) -> Option<Access> {
    if !accesses(fd, op) {
        return None;
    }
    let o = fd.obank().get(op)?;
    let (name, value) = if o.code() == OpCode::CPUI_LOAD { (READ, o.get_out()?) } else { (WRITE, o.get_in(2)?) };
    let size = fd.vbank().get(value)?.get_size();
    let name = if size == WORD { Cow::Borrowed(name) } else { Cow::Owned(format!("{name}{size}")) };
    Some(Access { name, at: crate::kuna_extports::number(fd, o.get_in(1)?, ADDRESS_BITS)? })
}

/// Whether the value of `op` is one whole CODE word without a sign, so that the C
/// of the call has no other bits.
pub(crate) fn reads_word(fd: &Funcdata, op: OpId) -> bool {
    access(fd, op).is_some_and(|access| access.name == READ)
}

/// An address as a value and a distance from it, or a constant alone.
fn split(fd: &Funcdata, mut at: VarnodeId) -> Option<(Option<VarnodeId>, u64)> {
    let mut distance = 0u64;
    loop {
        let vn = fd.vbank().get(at)?;
        if vn.is_constant() {
            return Some((None, distance.wrapping_add(vn.get_offset())));
        }
        if vn.get_size() < WORD {
            return Some((Some(at), distance));
        }
        let Some(def) = vn.get_def().and_then(|def| fd.obank().get(def)) else { return Some((Some(at), distance)) };
        match def.code() {
            OpCode::CPUI_CAST | OpCode::CPUI_COPY if fd.vbank().get(def.get_in(0)?)?.get_size() >= WORD => {}
            OpCode::CPUI_INT_ADD => match fd.vbank().get(def.get_in(1)?).filter(|step| step.is_constant()) {
                Some(step) => distance = distance.wrapping_add(step.get_offset()),
                None => return Some((Some(at), distance)),
            },
            _ => return Some((Some(at), distance)),
        }
        at = def.get_in(0)?;
    }
}

/// The stores of an even CODE word with the store of the odd word behind it, where
/// the C can make both at the first: no other statement stands between them, and no
/// read of CODE. `silent` tells which operations are no statement.
pub(crate) fn pairs(fd: &Funcdata, silent: impl Fn(OpId) -> bool) -> Vec<(OpId, OpId)> {
    if !fd.get_arch().code_calls {
        return Vec::new();
    }
    let store = |op: OpId| {
        // A store that also steps its address stays a statement of its own.
        fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE && o.get_addlflags() & kuna_postinc == 0)?;
        access(fd, op).filter(|access| access.name == WRITE)?;
        fd.obank().get(op)?.get_in(1)
    };
    let mut found = Vec::new();
    for even in fd.obank().iter_code(OpCode::CPUI_STORE) {
        let Some(at) = store(even) else { continue };
        if fd.vbank().get(at).is_none_or(|v| v.get_nz_mask() & 1 != 0) {
            continue;
        }
        let mut next = fd.bb_op_next(even);
        while let Some(op) = next.filter(|&op| {
            fd.obank().get(op).is_some_and(|o| {
                !o.is_call() && !matches!(o.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE | OpCode::CPUI_CALLOTHER)
                    && o.get_addlflags() & kuna_postinc == 0 && silent(op)
            })
        }) {
            next = fd.bb_op_next(op);
        }
        let Some((odd, behind)) = next.and_then(|op| Some((op, store(op)?))) else { continue };
        let adjacent = split(fd, at).zip(split(fd, behind)).is_some_and(|((base, first), (other, second))| {
            base == other && second.wrapping_sub(first) & ((1 << ADDRESS_BITS) - 1) == 1
        });
        if adjacent {
            found.push((even, odd));
        }
    }
    found
}

/// The declaration of `name` for `ccarm`, if it is one of these functions.
pub(crate) fn declaration(name: &str) -> Option<String> {
    Some(match name {
        "programCopyError" => "extern void programCopyError(unsigned int reason); /* must stop */\n",
        READ => "extern unsigned long code_read(unsigned long n); /* the CODE word at n */\n",
        WRITE => "extern void code_write(unsigned long n, unsigned long v);\n",
        WRITE_PAIR => "extern void code_write_pair(unsigned long n, unsigned long even, unsigned long odd); /* n is even */\n",
        _ => return None,
    }.to_owned())
}

// C has no statement for the copy itself, so whoever builds the program supplies it.
// Without these two the link fails.
const GET: &str = "\
extern void kuna_code_get_pair(unsigned int *to, unsigned long n); /* copies the CODE pair at the even n to to[0..2] */
unsigned long code_read(unsigned long n)
{
    unsigned int w[3];
    kuna_code_get_pair(w, n & 0xfffffe);
    return n & 1 ? (unsigned long)w[2] << 8 | w[1] >> 8 : (unsigned long)(w[1] & 0xff) << 16 | w[0];
}
";

const PUT: &str = "\
extern void kuna_code_put_pair(unsigned long n, const unsigned int *from); /* copies from[0..2] to the CODE pair at the even n */
void code_write_pair(unsigned long n, unsigned long even, unsigned long odd)
{
    unsigned int w[3];
    w[0] = (unsigned int)even;
    w[1] = (unsigned int)(even >> 16) & 0xff | (unsigned int)odd << 8;
    w[2] = (unsigned int)(odd >> 8);
    kuna_code_put_pair(n & 0xfffffe, w);
}
";

const PUT_ONE: &str = "\
void code_write(unsigned long n, unsigned long v)
{
    if (n & 1) code_write_pair(n, code_read(n - 1), v);
    else code_write_pair(n, v, code_read(n + 1));
}
";

/// The functions that the calls of a project need, given the declarations
/// [`crate::kuna_unitcalls`] made for them.
pub fn definitions<'a>(calls: impl IntoIterator<Item = &'a str>) -> String {
    let (mut get, mut put, mut one) = (false, false, false);
    for name in calls.into_iter().filter_map(crate::kuna_extports::called) {
        match name {
            READ => get = true,
            WRITE_PAIR => put = true,
            WRITE => {
                one = true;
                break;
            }
            _ => {}
        }
    }
    if !get && !put && !one {
        return String::new();
    }
    let mut out = String::from("\n/* CODE words: this compiler has pointers to DATA only, and the processor copies whole pairs.\n   \
        Supply the external functions: each copies one pair, two words of 24 bits in three of DATA, low bits first. */\n#ifdef _CCARM\n");
    if get || one { out.push_str(GET); }
    if put || one { out.push_str(PUT); }
    if one { out.push_str(PUT_ONE); }
    out.push_str("#endif\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{declaration, definitions};
    use crate::kuna_unitcalls::header_block;

    #[test]
    fn a_project_defines_what_its_calls_need_once() {
        assert_eq!(definitions(["void my_code_write(KUNA_ANY_ARGS);", "extern undefined3 code_read(KUNA_ANY_ARGS);x"]), "");
        let bodies = |text: &str| ["code_read", "code_write_pair", "code_write"]
            .map(|name| text.lines().filter(|line| !line.starts_with(' ') && line.contains(&format!(" {name}("))).count());
        let read = "undefined3 code_read(KUNA_ANY_ARGS);";
        let pair = "void code_write_pair(KUNA_ANY_ARGS);";
        let one = "void code_write(KUNA_ANY_ARGS);";
        assert_eq!(bodies(&definitions([read, read])), [1, 0, 0]);
        assert_eq!(bodies(&definitions([pair])), [0, 1, 0]);
        // One word is written with the other word of its pair.
        assert_eq!(bodies(&definitions([one])), [1, 1, 1]);
        assert_eq!(bodies(&definitions([one, pair, read])), [1, 1, 1]);
        // The copies are declared where they are needed, and never defined.
        let copies = |text: &str| ["get", "put"].map(|way| text.matches(&format!("extern void kuna_code_{way}_pair(")).count());
        assert_eq!(copies(&definitions([read])), [1, 0]);
        assert_eq!(copies(&definitions([pair])), [0, 1]);
        let all = definitions([one, pair, read]);
        assert_eq!(copies(&all), [1, 1]);
        assert!(!all.lines().any(|line| line.starts_with("void kuna_code_")) && !all.contains("asm"), "{all}");
    }

    #[test]
    fn a_program_function_with_the_name_stops_the_build() {
        let call = ["undefined3 code_read(KUNA_ANY_ARGS);"];
        assert!(header_block(call, |_| false, true).contains(&declaration("code_read").unwrap()));
        let taken = header_block(call, |name| name == "code_read", true);
        assert!(taken.contains("#error \"code_read is ") && !taken.contains("extern unsigned long code_read"), "{taken}");
        let clash = header_block(call, |name| name == "kuna_code_get_pair", true);
        assert!(clash.contains("#error \"kuna_code_get_pair is "), "{clash}");
        assert!(!header_block(call, |name| name == "kuna_code_put_pair", true).contains("#error"));
        // Nothing defines an access of another size: the link fails.
        assert!(declaration("code_read2").is_none() && definitions(["undefined2 code_read2(KUNA_ANY_ARGS);"]).is_empty());
    }
}
