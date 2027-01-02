//! Render an unnamed incoming-stack address of AMD64 or AArch64 through the
//! compiler builtin that gives the stack pointer the function was entered with.
//!
//! Carmel's compiler has no such builtin. A function that uses the address of the
//! return address its caller saved ([`saved_return`]) takes the stack pointer from its
//! environment instead, once, before anything else runs ([`declaration`]).

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::architecture::Architecture;
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;

/// What the AArch64 body calls its entry stack pointer. GCC's CFA is that
/// address, but Clang lowers `__builtin_dwarf_cfa` to the frame pointer there,
/// so an export's header picks the builtin by compiler.
pub(crate) const ENTRY_SP_DEFINE: &str = "#if defined(__clang__) && defined(__aarch64__)\n\
     #define KUNA_ENTRY_SP __builtin_sponentry()\n\
     #else\n\
     #define KUNA_ENTRY_SP __builtin_dwarf_cfa()\n\
     #endif\n";

/// Does the target enter a function with its stack pointer at the caller's
/// area, as AArch64 does?
pub(crate) fn is_aarch64(arch: &Architecture) -> bool {
    arch.archid.starts_with("AARCH64:")
}

/// The stack pointer's register name, the C for a fixed address of the frame,
/// that address relative to the entry stack pointer, and the first offset that
/// is surely the caller's.
///
/// The AMD64 CFA is entry RSP + 8. Locals and the saved return address are not
/// incoming caller storage, and retain their existing symbol handling. An
/// AArch64 function is entered with nothing pushed, so offset 0 is both the end
/// of its locals and the start of the caller's area: which one an address there
/// means is not known, and it keeps its storage name.
fn entry(arch: &Architecture, fd: &Funcdata) -> Option<(&'static str, &'static str, i64, i64)> {
    if is_aarch64(arch) {
        return Some(("sp", "KUNA_ENTRY_SP", 0, 1));
    }
    let proto = fd.get_func_proto();
    (arch.archid == "x86:LE:64:default:gcc"
        && proto.has_model()
        && proto.model().get_name() == "__stdcall"
        && proto.model().get_extra_pop() == 8)
        .then_some(("RSP", "__builtin_dwarf_cfa()", 8, 8))
}

/// The C for the stack address `loc`, when it is in the caller's area.
pub(crate) fn address(
    arch: &Architecture,
    fd: &Funcdata,
    loc: &Address,
    ptr_size: int4,
) -> Option<String> {
    // Ghidra's getC() rewrites the punctuation in this one variable token to `_`.
    if arch.remote_scope.is_some() || ptr_size != 8 {
        return None;
    }
    let (register, builtin, builtin_at, first) = entry(arch, fd)?;
    let stack = arch.manage().get_stack_space()?;
    let space = loc.get_space()?;
    if !std::rc::Rc::ptr_eq(stack, space)
        || space.get_addr_size() != 8
        || space.get_word_size() != 1
        || !space.stack_grows_negative()
        || space.num_spacebase() != 1
    {
        return None;
    }
    let base = space.get_spacebase(0).ok()?;
    if base.size != 8
        || arch
            .translate()
            .get_register_name(base.space.as_ref()?, base.offset, 8)
            != register
    {
        return None;
    }
    let at = i64::try_from(loc.get_offset()).ok().filter(|&at| at >= first)?;
    Some(match at - builtin_at {
        0 => format!("((char *){builtin})"),
        offset => format!("((char *){builtin} + {offset:#x})"),
    })
}

/// The function of the environment that gives a Carmel function the stack pointer it was
/// entered with.
pub(crate) const ENTRY_SP: &str = "entryStackPointer";
/// The local that keeps the result, if the function has no other use for the name.
pub(crate) const ENTRY_LOCAL: &str = "entryStack";
/// The start of the warning, which has a kind of its own.
pub(crate) const INCOMPLETE: &str = "Incomplete without entryStackPointer";

/// A loop cursor can start at the incoming SP, copied directly or cast to an
/// element pointer, without a stack-space PTRSUB.
pub(crate) fn copied_sp(fd: &Funcdata, op: crate::context::OpId) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(copy) = fd.obank().get(op) else { return false };
    if !matches!(copy.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) || copy.not_printed() {
        return false;
    }
    let Some(input) = copy.get_in(0).and_then(|v| fd.vbank().get(v)) else { return false };
    if !input.is_input() || !input.is_spacebase() {
        return false;
    }
    let Some(stack) = fd.get_arch().manage().get_stack_space() else { return false };
    if stack.num_spacebase() != 1 || !stack.stack_grows_negative() || stack.get_word_size() != 2 {
        return false;
    }
    let Ok(base) = stack.get_spacebase(0) else { return false };
    base.size == 2 && input.get_size() == 2 && input.get_offset() == base.offset
        && base.space.as_ref().is_some_and(|s| std::rc::Rc::ptr_eq(s, input.get_space()))
}

/// The distance in words from the entry stack pointer to `loc`, if a word of the return
/// address that the caller of a Carmel function saved is there. An argument above it is
/// no part of this: it needs a parameter, and keeps its storage name until it has one.
/// In TASKING C the entry stack pointer itself counts too, such as the start value of a pointer
/// that pushes in a loop.
pub(crate) fn saved_return(arch: &Architecture, fd: &Funcdata, loc: &Address) -> Option<u64> {
    if arch.remote_scope.is_some() || !crate::kuna_wordc::applies(arch) {
        return None;
    }
    let space = loc.get_space()?;
    let unit = u64::from(space.get_word_size());
    if !std::rc::Rc::ptr_eq(arch.manage().get_stack_space()?, space)
        || !loc.get_offset().is_multiple_of(unit)
        || !(loc.get_offset() == 0 && arch.tasking_c) && fd.get_func_proto().has_effect(loc, unit as int4) != effect_type::RETURN_ADDRESS
    {
        return None;
    }
    // An address of the stack space is its distance from the entry stack pointer.
    Some(loc.get_offset() / unit)
}

/// The C for the address `words` above the entry stack pointer that `local` keeps. `int`
/// is one word for the target's compiler.
pub(crate) fn above(local: &str, words: u64) -> String {
    if words == 0 {
        return local.to_owned();
    }
    format!("((void *)((int *){local} + {words}))")
}

/// The warning for a function that takes the entry stack pointer from its environment.
pub(crate) fn note() -> String {
    format!("WARNING: {INCOMPLETE}: the environment must supply the stack pointer of the original call")
}

/// The contract of the environment. It has no definition, so the program does not link
/// until the user supplies one. The C compiler's own frame is no substitute.
pub(crate) fn declaration(name: &str) -> Option<String> {
    (name == ENTRY_SP).then(|| {
        "/* Supply this function. Each function that uses it calls it once per entry, before any other call.\n   \
         Return the DATA address in the stack pointer when the original program enters the calling function.\n   \
         The two words above that address must hold the return address of the original call.\n   \
         Preserve the entry guard bytes. A nested or recursive entry needs its own value. The stack of the rebuilt C is not a substitute. */\n\
         extern void *entryStackPointer(void);\n".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stack_provider_is_declared_only_when_required() {
        let mut calls = crate::kuna_unitcalls::Calls::default();
        calls.record_sized(ENTRY_SP, 2);
        assert_eq!(calls.declarations(), ["undefined2 entryStackPointer(KUNA_ANY_ARGS);"]);
        let call = ["undefined2 entryStackPointer(KUNA_ANY_ARGS);"];
        let ccarm = crate::kuna_unitcalls::header_block(call, |_| false, true);
        assert_eq!(ccarm.matches("extern void *entryStackPointer(void);").count(), 1, "{ccarm}");
        assert!(!ccarm.contains("asm("));
        // An import with this name is no helper, and beside one it stops the build.
        let import = "extern undefined2 entryStackPointer(KUNA_ANY_ARGS);";
        assert!(!crate::kuna_unitcalls::header_block([import], |_| false, true).contains("_CCARM"));
        let both = crate::kuna_unitcalls::header_block([call[0], import], |_| false, true);
        assert!(both.contains("#error \"entryStackPointer ") && !both.contains("__asm"), "{both}");
        // A function of the program with this name would be called instead.
        assert!(crate::kuna_unitcalls::header_block(call, |_| true, true).contains("#error \"entryStackPointer "));

        let options = |calls: &[&str]| {
            let calls: Vec<String> = calls.iter().map(|c| c.to_string()).collect();
            crate::kuna_wordc::ordered(&calls).map(|(before, _)| before)
        };
        assert_eq!(options(&call), None);
        assert_eq!(options(&[call[0], "void _enable(KUNA_ANY_ARGS);"]), Some("#pragma optimize RH\n"));
        assert_eq!(options(&["void _enable(KUNA_ANY_ARGS);"]), Some("#pragma optimize RH\n"));
        for other in [import, "undefined2 entryStackPointer(void);", "undefined2 myentryStackPointer(KUNA_ANY_ARGS);"] {
            assert_eq!(options(&[other]), None, "{other}");
        }
    }
}
