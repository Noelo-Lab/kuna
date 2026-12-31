//! `int f()`: a declaration that states a return type and no parameter list.
//!
//! C (before C23) reads `f()` as saying nothing of the parameters, unlike
//! `f(void)`. Parked as an open list it would still replace what the program
//! already knows of them: debug information, a library signature, or the inputs
//! recovered from the callee's body. As C composes two declarations of one
//! function, a list stated before stays, under the new return type; with none,
//! the declaration states the return value alone, as a `return` directive does.

use std::rc::Rc;

use kuna_decomp::architecture::Architecture;
use kuna_decomp::fspec::{parameter_pieces_flags, ParameterPieces, ProtoModel, PrototypePieces};

use crate::assertions::ProtoTarget;
use crate::engine::ConsoleProgram;

/// Whether `pieces` are a declaration with an empty parameter list, `f()`.
pub(crate) fn states_no_parameters(pieces: &PrototypePieces) -> bool {
    pieces.intypes.is_empty() && pieces.first_var_arg_slot == PrototypePieces::RECOVERED_INPUT_TAIL
}

/// Settles a declaration `f()` of `target` on what is stated of it already, and
/// returns the calling convention to park with it. `None` when the declaration
/// repeats what the C runtime declares of `main`, so there is nothing to park.
/// Any other declaration is left as it is.
pub(crate) fn settle(
    prog: &ConsoleProgram,
    target: &ProtoTarget,
    pieces: &mut PrototypePieces,
    model: Option<&Rc<ProtoModel>>,
) -> Option<Option<Rc<ProtoModel>>> {
    if !states_no_parameters(pieces) {
        return Some(model.cloned());
    }
    let arch = prog.arch();
    let held = target.address().and_then(|entry| arch.symboltab.function_proto_pieces_across_scopes(entry));
    if let Some(held) = held.filter(|held| states_a_list(held)) {
        *pieces = PrototypePieces { outtype: pieces.outtype.take(), output_storage: None, ..held.clone() };
        let kept = || arch.function_prototype_model_for(target.address(), target.name());
        return Some(model.or_else(kept).cloned());
    }
    let runtime = arch.elfmain_main_decl.as_ref().filter(|(main, _)| Some(main) == target.address());
    if held.is_none() && model.is_none() && runtime.is_some_and(|(_, main)| same_scalar(main, pieces)) {
        return None;
    }
    if let Some(output) = output(arch, pieces, model) {
        pieces.outtype = None;
        pieces.first_var_arg_slot = -1;
        pieces.output_storage = Some(output);
    }
    Some(model.cloned())
}

/// Whether `held` says which parameters the function takes, `(void)` included.
pub(crate) fn states_a_list(held: &PrototypePieces) -> bool {
    !held.intypes.is_empty() || (held.outtype.is_some() && !held.has_open_input_tail())
}

fn same_scalar(a: &PrototypePieces, b: &PrototypePieces) -> bool {
    let kind = |pieces: &PrototypePieces| pieces.outtype.as_ref().map(|ty| (ty.get_size(), ty.get_metatype()));
    kind(a) == kind(b)
}

/// The storage the convention returns `pieces`' type in. `None` for a value
/// returned through a hidden pointer, which is a parameter to state.
fn output(arch: &Architecture, pieces: &PrototypePieces, model: Option<&Rc<ProtoModel>>) -> Option<ParameterPieces> {
    let returned = PrototypePieces { outtype: pieces.outtype.clone(), first_var_arg_slot: -1, ..Default::default() };
    let model = model
        .cloned()
        .or_else(|| kuna_decomp::kuna_typedcallabi::undeclared_model_for(arch, &returned))
        .or_else(|| arch.default_fp().cloned())?;
    let mut storage = Vec::new();
    model.assign_parameter_storage(&returned, &mut storage, false, arch.types(), arch.manage()).ok()?;
    let indirect = parameter_pieces_flags::INDIRECTSTORAGE | parameter_pieces_flags::HIDDENRETPARM;
    let [output] = storage.as_slice() else { return None };
    (output.flags & indirect == 0).then(|| ParameterPieces {
        flags: parameter_pieces_flags::TYPELOCK,
        ..output.clone()
    })
}
