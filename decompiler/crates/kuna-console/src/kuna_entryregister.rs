//! `entry-register <func> <register> <value>`: the value a register holds each
//! time one function is entered.
//!
//! `set track` states a value for the whole program or an address range, in the
//! database every analysis reads. This directive is for one function's own
//! decompile ([`kuna_decomp::kuna_entryregister`]).

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::dtype::type_metatype;
use kuna_decomp::fspec::Containment;
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_entryregister::{fits, overlaps};
use kuna_decomp::varnode::varnode_flags;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::TrackedContext;

use crate::assertions::{resolve_proto_target, Body, ProtoTarget};
use crate::engine::ConsoleProgram;

pub(crate) fn apply(prog: &mut ConsoleProgram, func: &str, register: &str, value: u64) -> Result<(), String> {
    let ProtoTarget::At(entry, name) = resolve_proto_target(prog, func)? else {
        return Err(format!("no function is named {func:?}"));
    };
    // A tracked value covers `[entry, entry + 1)`, as for `set track`.
    if entry.get_offset() == u64::MAX {
        return Err(format!("{name} starts at the last address there is, which no tracked range can end after"));
    }
    let arch = prog.arch();
    let loc = storage(arch, register)?;
    if !fits(&loc, value) {
        return Err(format!("{value:#x} does not fit in {register}, which has {} bytes", loc.size));
    }
    if !states_parameters(prog, func) && may_pass_argument(arch, &loc) {
        return Err(format!(
            "{register} can hold an argument of {name}, so its signature would lose a parameter that its \
             callers pass; state the prototype of {name} as well"
        ));
    }
    let stated = arch.stated_entry_registers.get(&entry).into_iter().flatten();
    if let Some(old) = stated.clone().find(|old| overlaps(&old.loc, &loc)) {
        if old.loc == loc && old.val == value {
            return Ok(());
        }
        return Err(format!("an earlier directive already states a value for the storage of {register} in {name}"));
    }
    prog.arch_mut().stated_entry_registers.entry(entry).or_default().push(TrackedContext { loc, val: value });
    prog.callwide_unavailable("stated entry register values require a new complete image proof");
    Ok(())
}

/// The register `name`, as written or in either case, if a value can be stated for it.
fn storage(arch: &Architecture, name: &str) -> Result<VarnodeData, String> {
    let loc = [name.to_owned(), name.to_uppercase(), name.to_lowercase()]
        .iter()
        .find_map(|name| arch.get_register_varnode(name.as_bytes()).ok())
        .ok_or_else(|| format!("this target has no register {name:?}"))?;
    let Some(space) = loc.space.as_ref().filter(|space| space.get_type() == spacetype::IPTR_PROCESSOR) else {
        return Err(format!("{name} is not processor storage"));
    };
    if !(1..=8).contains(&loc.size) {
        return Err(format!("{name} has {} bytes; a value can be stated for at most 8, so name its parts", loc.size));
    }
    let stack = arch.manage().get_stack_space().and_then(|stack| stack.get_spacebase(0).ok());
    if stack.is_some_and(|base| {
        base.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())
            && base.offset < loc.offset + u64::from(loc.size)
            && loc.offset < base.offset + u64::from(base.size)
    }) {
        return Err(format!("{name} is the stack pointer, whose entry value kuna tracks symbolically"));
    }
    let volatile = (0..u64::from(loc.size)).any(|byte| {
        let at = Address::new(std::rc::Rc::clone(space), loc.offset + byte);
        arch.symboltab.get_property(&at) & varnode_flags::volatil != 0
    });
    if volatile {
        return Err(format!("{name} is volatile, so no read of it has a known value"));
    }
    Ok(loc)
}

/// Whether some convention of the target passes an argument in any part of `loc`.
fn may_pass_argument(arch: &Architecture, loc: &VarnodeData) -> bool {
    let Some(space) = loc.space.as_ref() else { return false };
    let at = Address::new(std::rc::Rc::clone(space), loc.offset);
    kuna_decomp::kuna_calleereginputs::custom_argument(arch, loc)
        || arch.proto_model_names().filter_map(|name| arch.get_model(name)).any(|model| {
            model.characterize_as_input_param(&at, loc.size as int4) != Containment::NoContainment
        })
}

/// Whether a declaration says which parameters `func` takes, so that callers
/// and the function print the same ones.
fn states_parameters(prog: &ConsoleProgram, func: &str) -> bool {
    let Ok(ProtoTarget::At(entry, _)) = resolve_proto_target(prog, func) else { return false };
    prog.arch().symboltab.function_proto_pieces_across_scopes(&entry)
        .is_some_and(|pieces| pieces.outtype.is_some() && crate::kuna_openparams::states_a_list(pieces))
}

/// Warn on the directives of `entry` when the signature recovered under their
/// values, `stated`, is not the one its callers go by, `plain`.
pub(crate) fn check_signature(prog: &mut ConsoleProgram, entry: &Address, plain: &Funcdata, stated: &Funcdata) {
    let storage = |fd: &Funcdata| {
        let proto = fd.get_func_proto();
        let output = proto.get_output();
        let returned = proto.get_output_type().is_some_and(|ty| ty.get_metatype() != type_metatype::TYPE_VOID);
        let inputs: Vec<_> = (0..proto.num_params())
            .filter_map(|i| proto.get_param(i).map(|p| (p.get_address(), p.get_size())))
            .collect();
        (returned.then(|| (output.get_address(), output.get_size())), inputs, proto.is_dotdotdot())
    };
    if storage(plain) == storage(stated) {
        return;
    }
    let slots: Vec<usize> = prog.assertions().iter().enumerate()
        .filter(|(_, d)| matches!(&d.body, Body::EntryRegister { func, .. }
            if matches!(resolve_proto_target(prog, func), Ok(ProtoTarget::At(at, _)) if at == *entry)))
        .map(|(slot, _)| slot)
        .collect();
    for slot in slots {
        prog.add_assertion_warning(slot, "the signature recovered under this value is not the one calls to the \
            function use; state its prototype so that both agree".to_owned());
    }
}
