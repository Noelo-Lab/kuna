//! (kuna) A register that a Carmel function preserves, read before it is written, in C.
//!
//! The convention has the function give such a register back, so its value on entry is
//! the caller's and is no argument. A body that saves one reads the register, or the
//! value before it (`pendingR7`) while the caller's last write is still hidden from
//! early readers. The C had a local for the choice and nothing to give it when no write
//! is hidden, which is the usual case. Zero would be a value that the program never had.
//!
//! The environment supplies the register instead, as it does the stack pointer of
//! [`super::kuna_callerstack`]: `entryR7()` is `r7` as this entry finds it. The body takes
//! it ahead of its other statements, and only into a local that still holds the value.
//! Where the save and its reload cancel, the local is gone and the function needs nothing.
//! It is a function and not a variable because a nested entry has another value: the C of
//! a caller drops what it leaves in a register that no prototype names, and a variable
//! would silently give the callee the outer value.
//!
//! A body calls each provider at most once, before any other statement. The parts of an
//! accumulator all come from one local per provider, so they belong to the same entry,
//! and no helper has a call as its argument.
//!
//! **Precondition:** the provider returns the newest value of the register: a result that
//! early readers do not see yet is already in it, as it is in the register of the lift
//! (`carmel-d2.sinc`). Asking does not change the value, nor any other provider's.
//!
//! The same holds for a register that the caller owns, where the body reads one that no
//! parameter covers: a declared prototype omits it, or recovery found no argument in it. The
//! prototype stays as it is. The warning names the register, since a parameter that says what
//! the callers pass is the better answer. A value that no provider can give, such as hidden
//! pipeline state or a `float`, makes the function call [`UNKNOWN`], and the program does not link.
//!
//! Limits:
//! - The project declares the provider and does not define it, so a missing one fails at link time.
//! - The value is required even where the body seems only to save it: a load from the slot,
//!   by a computed address or by a callee that got a pointer into the frame, still reads it.
//! - A function that uses the value has a convention of its own. A
//!   `param <function>::<i> <register> <type>` directive makes its callers pass it.
//! - It says nothing of the value that the function leaves in the register.

use std::collections::{BTreeMap, BTreeSet};

use super::printc::PrintC;
use kuna_base::address::Address;
use kuna_base::space::spacetype;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, VarnodeId};
use crate::dtype::type_metatype;
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;
use crate::prettyprint::{Emit, SyntaxHighlight};
use crate::varnode::varnode_flags;

/// A function of the environment that gives (part of) a register at the entry.
pub(super) struct Provider {
    pub name: &'static str,
    /// The register, as the assembler names it.
    pub(super) register: &'static str,
    ty: &'static str,
    size: i32,
    /// The local that keeps the result of a part of an accumulator.
    local: &'static str,
}

const fn word(name: &'static str, register: &'static str) -> Provider {
    Provider { name, register, ty: "unsigned int", size: 2, local: "" }
}

const fn low(name: &'static str, register: &'static str, local: &'static str) -> Provider {
    Provider { name, register, ty: "unsigned long", size: 4, local }
}

const fn guard(name: &'static str, register: &'static str, local: &'static str) -> Provider {
    Provider { name, register, ty: "unsigned int", size: 2, local }
}

const WORDS: [Provider; 7] = [
    word("entryR2", "r2"), word("entryR3", "r3"), word("entryR6", "r6"), word("entryR7", "r7"),
    word("entryRn2", "rn2"), word("entryRn3", "rn3"), word("entryRn6", "rn6"),
];
/// The other words of the core that the caller owns. It passes arguments in some. `est`
/// has the conditions: a body that changes one keeps the rest of the word.
const CALLER_WORDS: [Provider; 14] = [
    word("entryR0", "r0"), word("entryR1", "r1"), word("entryR4", "r4"), word("entryR5", "r5"),
    word("entryRn0", "rn0"), word("entryRn1", "rn1"), word("entryRn4", "rn4"), word("entryRn5", "rn5"),
    word("entryRn7", "rn7"), word("entryEst", "est"),
    word("entryBtr1", "btr1"), word("entryBtr2", "btr2"),
    word("entryEstNow", "estNow"), word("entryEstPrior", "estPrior"),
];
/// Called where a value of the entry is needed that no provider gives. It has no
/// definition, so such a program does not link, and one that is supplied must stop.
pub(super) const UNKNOWN: &str = "entryStateUnknown";
/// The accumulators: the low 32 bits and the guard byte above them.
const ACCUMULATORS: [[Provider; 2]; 3] = [
    [low("entryA3", "a3", "a3AtEntry"), guard("entryGb3", "a3", "gb3AtEntry")],
    [low("entryA4", "a4", "a4AtEntry"), guard("entryGb4", "a4", "gb4AtEntry")],
    [low("entryA5", "a5", "a5AtEntry"), guard("entryGb5", "a5", "gb5AtEntry")],
];

/// The low 32 bits of an accumulator that can pass an argument, where a body reads part or
/// all of one that no parameter covers. The guard byte above them is [`super::kuna_entryguard`]'s.
const ARGUMENTS: [Provider; 3] =
    [low("entryA0", "a0", "a0AtEntry"), low("entryA1", "a1", "a1AtEntry"), low("entryA2", "a2", "a2AtEntry")];

/// The provider of the low 32 bits of accumulator `number`.
pub(super) fn argument(number: usize) -> &'static Provider {
    &ARGUMENTS[number]
}

/// The declaration of the provider `name`. It has no definition, so the program does not
/// link until the user supplies one.
pub(crate) fn declaration(name: &str) -> Option<String> {
    if name == UNKNOWN {
        return Some("/* A function needs a register as the original program enters it, and this C has no way to take it.\n   \
             If you supply this function, it must not return. */\nextern void entryStateUnknown(void);\n".to_owned());
    }
    if let Some(number) = crate::p4_calls::kuna_callguards::BEHIND_CALL.iter().position(|guard| *guard == name) {
        if number == crate::p4_calls::kuna_callguards::EST {
            return Some("/* Supply EST as the preceding call left it, or stop if unknown. */\n\
                         extern unsigned int callEst(void);\n".to_owned());
        }
        return Some(format!(
            "/* Bits 39 to 32 of a{number} as the call in the statement before left them. The C has no way to take them.\n   \
             If you supply this function, it must know them or stop; 0 is not a default. */\n\
             extern unsigned int {name}(void);\n",
        ));
    }
    let provider = WORDS.iter().chain(&CALLER_WORDS).chain(ACCUMULATORS.iter().flatten()).chain(&ARGUMENTS).find(|p| p.name == name)?;
    if matches!(provider.register, "estNow" | "estPrior") {
        let age = if provider.register == "estNow" { "most recent" } else { "preceding" };
        return Some(format!(
            "/* Supply the {age} EST sample before entry, with bit 15 set if valid.\n   \
             Return a clear validity bit only for an empty slot. Stop if the history is unknown. */\n\
             extern unsigned int {name}(void);\n",
        ));
    }
    let part = match (provider.size, provider.local) {
        (4, _) => "the low 32 bits of ",
        (_, "") => "",
        _ => "bits 39 to 32 of ",
    };
    Some(format!(
        "/* Supply this function. Return {part}{} as the original program enters the calling function.\n   \
         It can be asked again in one entry: return the same value, and change nothing.\n   \
         A nested or recursive entry has its own value. Stop if it is not known; 0 is not a default. */\n\
         extern {} {name}(void);\n",
        provider.register, provider.ty,
    ))
}

/// The names of the locals that keep the providers' results, by provider.
pub(super) type Snapshots = BTreeMap<&'static str, String>;
/// The C of a value, and the helper it calls with the size of its result.
type Value = (String, Option<(&'static str, i32)>);

/// The C for `size` bytes from byte `at` of an accumulator held in the locals `low` and `guard`.
fn part(low: &str, guard: &str, at: u64, size: i32, signed: bool) -> Option<Value> {
    Some(match (at, size) {
        (0, 2) => (format!("(unsigned int){low}"), None),
        (2, 2) => (format!("(unsigned int)({low} >> 0x10)"), None),
        (0, 4) => (low.to_owned(), None),
        (4, 1) if signed => (format!("SEXT12({guard})"), Some(("SEXT12", 2))),
        (4, 1) => (format!("{guard} & 0xff"), None),
        (0, 5) => (format!("CONCAT14({guard},{low})"), Some(("CONCAT14", 5))),
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum Source {
    Word(&'static Provider),
    Part { of: &'static [Provider; 2], at: u64, size: i32, signed: bool },
    /// Part of the low 32 bits of an accumulator that can pass an argument.
    Low { of: &'static Provider, at: u64, size: i32 },
}

/// A local that holds the value of a preserved register at the entry.
pub(super) struct Saved {
    pub high: HighVariableId,
    pub name: String,
    pub register: &'static str,
    /// The convention has the function give the register back.
    pub preserved: bool,
    /// The value matters only where a pointer write is in flight at the entry.
    pub pending: bool,
    source: Source,
    /// The cast a pointer needs.
    cast: String,
}

impl Saved {
    /// The providers this value is made from.
    pub(super) fn providers(&self) -> impl Iterator<Item = &'static Provider> {
        let used: &'static [Provider] = match self.source {
            Source::Word(provider) | Source::Low { of: provider, .. } => std::slice::from_ref(provider),
            Source::Part { of, at, size, .. } => match (at, size) {
                (4, _) => &of[1..],
                (_, 5) => &of[..],
                _ => &of[..1],
            },
        };
        used.iter()
    }

    pub(super) fn value(&self, taken: &Snapshots) -> Value {
        let (value, call) = match self.source {
            Source::Word(provider) => (format!("{}()", provider.name), None),
            Source::Low { of, at, size } => {
                part(taken.get(of.name).map_or("", String::as_str), "", at, size, false).expect("checked when it was found")
            }
            Source::Part { of: [low, guard], at, size, signed } => {
                let local = |provider: &Provider| taken.get(provider.name).map_or("", String::as_str);
                part(local(low), local(guard), at, size, signed).expect("checked when it was found")
            }
        };
        (format!("{}{value}", self.cast), call)
    }
}

/// Does a parameter bring `size` bytes at `addr`?
fn passed(fd: &Funcdata, addr: &Address, size: i32) -> bool {
    let within = |at: &Address, len: i32| {
        at.get_space().zip(addr.get_space()).is_some_and(|(a, b)| a.get_index() == b.get_index())
            && at.get_offset() <= addr.get_offset()
            && addr.get_offset() + size as u64 <= at.get_offset() + len as u64
    };
    let proto = fd.get_func_proto();
    if !proto.has_store() {
        return false;
    }
    (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|param| {
        let at = param.get_address();
        if at.get_space().is_none_or(|space| space.get_type() != spacetype::IPTR_JOIN) {
            return within(&at, param.get_size());
        }
        fd.get_arch().manage().find_join(at.get_offset()).is_ok_and(|join| {
            (0..join.num_pieces()).any(|i| within(&join.get_piece(i).get_addr(), join.get_piece(i).size as i32))
        })
    })
}

impl PrintC {
    /// The locals that hold a register as the function was entered with it, and the
    /// registers whose local cannot be given that value. A parameter brings its own, and
    /// `guards` are the locals of [`super::kuna_entryguard`].
    pub(super) fn entry_saved(
        &self, fd: &Funcdata, arch: &Architecture, guards: &[HighVariableId],
    ) -> (Vec<Saved>, BTreeSet<String>) {
        let mut found: Vec<Saved> = Vec::new();
        let mut unknown = BTreeSet::new();
        let cold = crate::p4_calls::kuna_coldinputs::Cold::new(fd);
        for vn in fd.vbank().iter_def_flag(varnode_flags::input) {
            let Some(v) = fd.vbank().get(vn).filter(|v| v.descend_iter().next().is_some()) else { continue };
            let (addr, size) = (v.get_addr(), v.get_size());
            // Shared state has its own name, and the frame its own address.
            if v.is_persist() || v.is_spacebase() || v.get_space().get_name() != "register" {
                continue;
            }
            let Some(high) = v.get_high().filter(|high| self.declared_local(*high).is_some() && !guards.contains(high)) else {
                continue;
            };
            if passed(fd, addr, size) {
                continue;
            }
            match self.entry_register(fd, arch, vn, high) {
                Some(mut saved) => {
                    saved.pending = !saved.preserved && cold.as_ref().is_some_and(|cold| cold.unused(vn));
                    found.push(saved);
                }
                None => {
                    let name = arch.translate().get_register_name(v.get_space(), addr.get_offset(), size);
                    unknown.insert(if name.is_empty() { format!("register {:#x}", addr.get_offset()) } else { name });
                }
            }
        }
        let order = |saved: &Saved| match saved.source {
            Source::Word(_) => (saved.register, 0),
            Source::Part { at, .. } | Source::Low { at, .. } => (saved.register, at),
        };
        found.sort_by(|a, b| order(a).cmp(&order(b)));
        (found, unknown)
    }

    fn entry_register(&self, fd: &Funcdata, arch: &Architecture, vn: VarnodeId, high: HighVariableId) -> Option<Saved> {
        let v = fd.vbank().get(vn)?;
        let size = v.get_size();
        let ty = self.declared_local(high)?.ty.clone().unwrap_or_else(|| fd.vn_type_def_facing(vn));
        if ty.get_size() != size {
            return None;
        }
        let at = |name: &str| {
            let reg = arch.get_register_varnode(name.as_bytes()).ok()?;
            let held = reg.space.as_ref()?.get_index() == v.get_space().get_index()
                && reg.offset <= v.get_offset()
                && v.get_offset() + size as u64 <= reg.offset + u64::from(reg.size);
            held.then(|| v.get_offset() - reg.offset)
        };
        let word = WORDS.iter().chain(&CALLER_WORDS).find(|p| size == p.size && at(p.register) == Some(0)).map(Source::Word);
        let low = || ARGUMENTS.iter().find_map(|of| {
            let at = at(of.register)?;
            (at + size as u64 <= 4 && part("", "", at, size, false).is_some()).then_some(Source::Low { of, at, size })
        });
        let whole = || ACCUMULATORS.iter().find_map(|of| {
            let signed = ty.get_metatype() == type_metatype::TYPE_INT;
            let at = at(of[0].register)?;
            part("", "", at, size, signed)?;
            Some(Source::Part { of, at, size, signed })
        });
        let source = word.or_else(low).or_else(whole)?;
        let register = match source {
            Source::Word(provider) | Source::Low { of: provider, .. } | Source::Part { of: [provider, _], .. } => provider.register,
        };
        let cast = match ty.get_metatype() {
            type_metatype::TYPE_PTR => {
                format!("({})", super::printc::declaration_text(&ty, "", self.rt_ctx.clone()).trim())
            }
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
            | type_metatype::TYPE_BOOL => String::new(),
            _ => return None,
        };
        Some(Saved {
            high,
            name: self.emitted_high_name(fd, high)?,
            register,
            preserved: fd.get_func_proto().has_effect(v.get_addr(), size) == effect_type::UNAFFECTED,
            pending: false,
            source,
            cast,
        })
    }

    /// Record the `providers` a body needs, and declare a local with the result of each
    /// that gives part of an accumulator.
    pub(super) fn emit_entry_snapshots(
        &mut self, fd: &Funcdata, arch: &Architecture, providers: impl Iterator<Item = &'static Provider>,
    ) -> Snapshots {
        let mut taken = Snapshots::new();
        for provider in providers {
            self.unit_calls.record_sized(provider.name, provider.size);
            if provider.local.is_empty() || taken.contains_key(provider.name) {
                continue;
            }
            let local = self.unused_local(fd, arch, provider.local, provider.name);
            self.emit.tag_line();
            self.emit.print(provider.ty, SyntaxHighlight::TypeColor);
            self.emit.print(" ", SyntaxHighlight::NoColor);
            self.emit.print(&local, SyntaxHighlight::VarColor);
            self.emit.print(" = ", SyntaxHighlight::NoColor);
            self.emit.print(provider.name, SyntaxHighlight::FuncnameColor);
            self.emit.print("();", SyntaxHighlight::NoColor);
            taken.insert(provider.name, local);
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_is_declared_and_never_defined() {
        let c = declaration("entryR7").unwrap();
        assert!(c.contains("Return r7 as") && c.ends_with("extern unsigned int entryR7(void);\n"), "{c}");
        let c = declaration("entryA5").unwrap();
        assert!(c.contains("the low 32 bits of a5") && c.contains("extern unsigned long entryA5(void);"), "{c}");
        assert!(declaration("entryGb5").unwrap().contains("bits 39 to 32 of a5"));
        assert!(declaration("entryA1").unwrap().contains("the low 32 bits of a1"));
        assert!(declaration("entryR0").unwrap().contains("Return r0 as"));
        assert!(declaration("entryBtr1").unwrap().contains("Return btr1 as"));
        assert!(declaration("entryBtr2").unwrap().contains("Return btr2 as"));
        assert!(declaration("entryEstNow").unwrap().contains("most recent EST sample"));
        assert!(declaration("entryEstPrior").unwrap().contains("preceding EST sample"));
        assert!(declaration(UNKNOWN).unwrap().contains("must not return"));
        assert_eq!(declaration("entryGuard0"), None);
    }

    #[test]
    fn a_part_of_an_accumulator_is_read_from_the_locals() {
        let c = |at, size, signed| part("low", "high", at, size, signed).map(|(value, _)| value);
        assert_eq!(c(0, 2, false).unwrap(), "(unsigned int)low");
        assert_eq!(c(2, 2, false).unwrap(), "(unsigned int)(low >> 0x10)");
        assert_eq!(c(4, 1, true).unwrap(), "SEXT12(high)");
        assert_eq!(c(0, 5, false).unwrap(), "CONCAT14(high,low)");
        // Neither half nor guard.
        assert_eq!(c(1, 2, false), None);
    }
}
