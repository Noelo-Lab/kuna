//! Render an unnamed incoming-stack address of AMD64 or AArch64 through the
//! compiler builtin that gives the stack pointer the function was entered with.

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::architecture::Architecture;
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
