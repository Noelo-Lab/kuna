//! (kuna) The pop of a Microsoft C runtime import that no table declares.
//!
//! An i386 PE's default convention, `x86win.cspec`'s `__stdcall`, leaves each
//! call's pop to the callee, so a call to an import with no declaration has
//! its pop guessed from the pushes in front of it. The exports of a Microsoft
//! C runtime DLL are `__cdecl` and pop nothing, but a guess may credit one
//! with the argument the caller pushed for it (`srand`, `rand`, `_time64` from
//! `msvcr80.dll`), and every stack reference after the call then moves by
//! that much. [`bind`] gives such an import the spec's `__cdecl` model by
//! address, at its address-table slot and at any thunk that jumps through it,
//! so the call keeps its recovered arguments and takes an exact pop. An
//! import this pass declares is left alone: its declaration takes `__cdecl`
//! by name when the engine commits it (`c_runtime_imports`), as any table's
//! declaration of a runtime import does.
//!
//! The exceptions are what the runtime exports under another convention, as
//! the mingw-w64 import libraries decorate them (`_CxxThrowException@8`,
//! `@_malloc_crt@4`) or the export table itself does (`___fls_getvalue@4`),
//! an import by ordinal, which names no export, the compiler's 64-bit
//! arithmetic helpers, which pop their operands (`ret 16`), the helpers that
//! move the caller's stack, which the compiler spec replaces by name, and the
//! helpers that take their operand in a register (`_ftol` in `ST0`,
//! `__libm_sse2_sin` in `XMM0`). A caller pushes nothing for those, so the
//! guess is already exact. A mangled C++ name is left to its demangled
//! declaration and an x87 intrinsic to its own model.

use object::Object;

use crate::pass::{AnalysisCtx, AnalysisOutput, ModelFact};

/// The runtime exports that are not `__cdecl`.
const NOT_CDECL: &[&str] = &[
    // `__stdcall`, decorated `@N` in the mingw-w64 import libraries.
    "_CxxThrowException",
    "__CxxLongjmpUnwind",
    "_seh_longjmp_unwind",
    "_seh_longjmp_unwind4",
    "_freefls",
    "__fls_getvalue",
    "__fls_setvalue",
    "__crtCreateSemaphoreExW",
    "_CallMemberFunction0",
    "_CallMemberFunction1",
    "_CallMemberFunction2",
    "_NLG_Dispatch2",
    "_NLG_Return",
    "_adj_fdiv_m16i",
    "_adj_fdiv_m32",
    "_adj_fdiv_m32i",
    "_adj_fdiv_m64",
    "_adj_fdivr_m16i",
    "_adj_fdivr_m32",
    "_adj_fdivr_m32i",
    "_adj_fdivr_m64",
    // `__fastcall`, decorated `@name@N`.
    "_malloc_crt",
    "_calloc_crt",
    "_realloc_crt",
    // The 64-bit arithmetic helpers.
    "_alldiv",
    "_alldvrm",
    "_allmul",
    "_allrem",
    "_allshl",
    "_allshr",
    "_aulldiv",
    "_aulldvrm",
    "_aullrem",
    "_aullshr",
    // The stack-moving helpers.
    "_EH_prolog",
    "_chkstk",
    "_alloca_probe",
    "_alloca_probe_8",
    "_alloca_probe_16",
    // The helpers with a register operand, beside the `libm_sse2` family.
    "_ftol",
    "_ftol2",
    "_ftol2_sse",
    "_ftol2_sse_excpt",
];

/// Bind `__cdecl` to each of `imports` (name and address) that an i386 PE
/// imports from a Microsoft C or C++ runtime DLL and `out` declares no
/// prototype at, apart from [`NOT_CDECL`], the `libm_sse2` helpers, mangled
/// names and x87 intrinsics.
pub(super) fn bind(ctx: &AnalysisCtx, imports: &[(String, u64)], out: &mut AnalysisOutput) {
    if ctx.file.format() != object::BinaryFormat::Pe || ctx.file.architecture() != object::Architecture::I386 {
        return;
    }
    let names = crate::loader::pe_iat::import_names(ctx.bytes, &crate::loader::pe_iat::is_microsoft_runtime);
    let declared: std::collections::HashSet<u64> = out.prototypes_at.iter().map(|(addr, _)| *addr).collect();
    for (name, addr) in imports {
        if names.contains(name.as_bytes()) && !declared.contains(addr) && is_cdecl(name) {
            out.models.push(ModelFact { func_addr: *addr, model: "__cdecl", maybe_self: false, leaf_stack_inputs: None });
        }
    }
}

/// Is runtime export `name` `__cdecl`? Not when the export table itself
/// spells it decorated (`___fls_getvalue@4` in `msvcr80.dll` and
/// `msvcr90.dll` pops its argument), nor when the image imports it by ordinal
/// (`msvcp60_Ordinal_100`, a `__thiscall` member), which names no export.
fn is_cdecl(name: &str) -> bool {
    !name.starts_with('?')
        && !name.contains('@')
        && !is_ordinal_name(name)
        && !NOT_CDECL.contains(&name)
        && !name.trim_start_matches('_').starts_with("libm_sse2_")
        && !kuna_decomp::kuna_x87intrinsic::is_intrinsic(name)
}

/// Is `name` the `<DLL-stem>_Ordinal_<n>` the loader synthesizes for an import
/// by ordinal ([`crate::loader::pe_iat`])?
fn is_ordinal_name(name: &str) -> bool {
    name.rsplit_once("_Ordinal_").is_some_and(|(stem, n)| {
        !stem.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_export_is_cdecl_unless_decorated_mangled_or_a_register_helper() {
        for name in ["srand", "rand", "_time64", "memset", "_cexit", "__getmainargs"] {
            assert!(is_cdecl(name), "{name}");
        }
        for name in [
            "_CxxThrowException",
            "_malloc_crt",
            "_aulldiv",
            "_chkstk",
            "_ftol",
            "__libm_sse2_sin",
            "_libm_sse2_pow_precise",
            "?terminate@@YAXXZ",
            "___fls_getvalue@4",
            "___fls_setvalue@8",
            "_ftol2_sse_excpt",
            "msvcp60_Ordinal_100",
            "MSVCRT_Ordinal_7",
            "_CIsin",
        ] {
            assert!(!is_cdecl(name), "{name}");
        }
    }
}
