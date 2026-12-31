//! `entry-register <func> <register> <value>`: the value a register holds each
//! time one function is entered, or with `*` for `<func>` each time any is.
//!
//! `set track` states a value for the whole program or an address range, in the
//! database every analysis reads. This directive is for a function's own
//! decompile ([`kuna_decomp::kuna_entryregister`]).

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::dtype::type_metatype;
use kuna_decomp::fspec::Containment;
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_entryregister::{fits, leave_out, overlaps};
use kuna_decomp::varnode::varnode_flags;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::TrackedContext;

use crate::assertions::{resolve_proto_target, Body, Directive, Outcome, ProtoTarget};
use crate::engine::ConsoleProgram;

/// What a directive names to mean every function.
const EVERY: &str = "*";

pub(crate) fn apply(prog: &mut ConsoleProgram, func: &str, register: &str, value: u64) -> Result<(), String> {
    if func == EVERY {
        return apply_to_every(prog, register, value);
    }
    let ProtoTarget::At(entry, name) = resolve_proto_target(prog, func)? else {
        return Err(format!("no function is named {func:?}"));
    };
    // A tracked value covers `[entry, entry + 1)`, as for `set track`.
    if entry.get_offset() == u64::MAX {
        return Err(format!("{name} starts at the last address there is, which no tracked range can end after"));
    }
    let arch = prog.arch();
    let loc = storage_for(arch, register, value)?;
    if !states_parameters(prog, func) && may_pass_argument(arch, &loc) {
        return Err(format!(
            "{register} can hold an argument of {name}, so its signature would lose a parameter that its \
             callers pass; state the prototype of {name} as well"
        ));
    }
    let stated = TrackedContext { loc, val: value };
    if is_new(arch.stated_entry_registers.get(&entry).map_or(&[], Vec::as_slice), &stated, register, &name)? {
        prog.arch_mut().stated_entry_registers.entry(entry).or_default().push(stated);
        prog.callwide_unavailable("stated entry register values require a new complete image proof");
    }
    Ok(())
}

fn apply_to_every(prog: &mut ConsoleProgram, register: &str, value: u64) -> Result<(), String> {
    let arch = prog.arch();
    let loc = storage_for(arch, register, value)?;
    if may_pass_argument(arch, &loc) {
        return Err(format!(
            "{register} can hold an argument, so functions would lose a parameter that their callers pass; \
             name the functions it holds for"
        ));
    }
    let stated = TrackedContext { loc, val: value };
    if is_new(&arch.assumed_entry_registers, &stated, register, "every function")? {
        prog.arch_mut().assumed_entry_registers.push(stated);
        prog.callwide_unavailable("stated entry register values require a new complete image proof");
    }
    Ok(())
}

/// Whether `earlier` lacks the value `new`; an error if it has another for the storage.
fn is_new(earlier: &[TrackedContext], new: &TrackedContext, register: &str, name: &str) -> Result<bool, String> {
    match earlier.iter().find(|old| overlaps(&old.loc, &new.loc)) {
        None => Ok(true),
        Some(old) if old.loc == new.loc && old.val == new.val => Ok(false),
        Some(_) => {
            Err(format!("an earlier directive already states a value for the storage of {register} in {name}"))
        }
    }
}

/// What `run` answers without the values stated for `entry` alone, or `None`
/// if there are none. What is stated of their storage for every function does
/// not hold for this one either.
pub(crate) fn without_own<T>(
    prog: &mut ConsoleProgram,
    entry: &Address,
    run: impl FnOnce(&mut ConsoleProgram) -> T,
) -> Option<T> {
    let own = prog.arch_mut().stated_entry_registers.remove(entry)?;
    let assumed = prog.arch().assumed_entry_registers.clone();
    leave_out(&mut prog.arch_mut().assumed_entry_registers, &own);
    let answer = run(prog);
    prog.arch_mut().assumed_entry_registers = assumed;
    prog.arch_mut().stated_entry_registers.insert(entry.clone(), own);
    Some(answer)
}

/// Say in the outcome of a directive for every function where it does not hold: the
/// entries that a known caller reaches with another value.
pub(crate) fn note_refuted(prog: &mut ConsoleProgram) {
    const SHOWN: usize = 8;
    let Some(refuted) = prog.arch().refuted_entry_registers.as_ref().filter(|all| !all.is_empty()) else { return };
    let notes: Vec<(usize, String)> = prog.assertions().iter().enumerate().filter_map(|(slot, directive)| {
        let Body::EntryRegister { func, register, .. } = &directive.body else { return None };
        let loc = storage(prog.arch(), register).ok().filter(|_| func == EVERY)?;
        let wrong: Vec<String> = refuted.iter().filter_map(|(entry, passed)| {
            let values: Vec<String> = passed.iter().filter(|value| value.loc == loc).map(|value| format!("{:#x}", value.val)).collect();
            let unit = u64::from(entry.get_space()?.get_word_size()).max(1);
            (!values.is_empty()).then(|| format!("{:#x} ({})", entry.get_offset() / unit, values.join(" or ")))
        }).collect();
        let more = if wrong.len() > SHOWN { ", ..." } else { "" };
        (!wrong.is_empty()).then(|| (slot, format!(
            "not applied to {} functions whose known callers pass another value: {}{more}",
            wrong.len(), wrong[..wrong.len().min(SHOWN)].join(", "),
        )))
    }).collect();
    for (slot, note) in notes {
        prog.add_assertion_warning(slot, note);
    }
}

/// The comment that a file of C opens with when it was decompiled under values
/// stated for every function: those, and the ones stated for single functions. It
/// also lists the registers that `keeps` directives name. Empty if there are none. `outcomes` are those of `directives`, in order.
pub fn file_comment(directives: &[Directive], outcomes: &[Outcome]) -> String {
    let mut stated: Vec<(&str, String)> = Vec::new();
    for (directive, _) in directives.iter().zip(outcomes).filter(|(_, outcome)| outcome.status == "applied") {
        let Body::EntryRegister { func, register, value } = &directive.body else { continue };
        let fact = if *value < 10 { format!("{register} = {value}") } else { format!("{register} = {value:#x}") };
        match stated.iter_mut().find(|(name, _)| name == func) {
            Some((_, facts)) if facts.split(", ").any(|old| old == fact) => {}
            Some((_, facts)) => *facts += &format!(", {fact}"),
            None => stated.push((func, fact)),
        }
    }
    let kept = crate::kuna_keeps::listing(directives, outcomes);
    let mut text = String::from("/* Stated by --assert, not found in the program:\n");
    let Some(every) = stated.iter().position(|(name, _)| *name == EVERY) else {
        return if kept.is_empty() { kept } else { text + &kept + "*/\n\n" };
    };
    let (_, facts) = stated.remove(every);
    text += &format!("   at the entry of every function: {facts}\n");
    let mut single: Vec<(String, String)> = Vec::new();
    for (name, facts) in stated {
        match single.iter_mut().find(|(_, same)| *same == facts) {
            Some((names, _)) => *names += &format!(", {name}"),
            None => single.push((name.to_owned(), facts)),
        }
    }
    for (names, facts) in single {
        text += &format!("   over the above, {facts} at the entry of {names}\n");
    }
    text + &kept + "*/\n\n"
}

/// [`file_comment`] for what `prog` was told.
pub fn program_comment(prog: &ConsoleProgram) -> String {
    file_comment(prog.assertions(), &prog.assertion_outcomes())
}

/// The storage of `register`, if `value` can be stated for it.
fn storage_for(arch: &Architecture, register: &str, value: u64) -> Result<VarnodeData, String> {
    let loc = storage(arch, register)?;
    if !fits(&loc, value) {
        return Err(format!("{value:#x} does not fit in {register}, which has {} bytes", loc.size));
    }
    Ok(loc)
}

/// The register `name`, as written or in either case, if a value can be stated for it.
pub(crate) fn storage(arch: &Architecture, name: &str) -> Result<VarnodeData, String> {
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
