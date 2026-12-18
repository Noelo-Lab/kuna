//! (kuna `crtnames`) Install the C runtime names
//! [`kuna_analysis::fid::kuna_crtnames`] recovered.
//!
//! Only a placeholder function takes one, and only a name nothing else in the
//! program has: not a symbol, an export, a PDB or a configured signature
//! database. Copies of one function share its name. The named function then
//! gets what a symbol of that name would give it: the declared C prototype, under
//! `__cdecl`, and the call-fixup that names it as its target. The `/GS` cookie check
//! gets its prototype alone: a fixup drops the call and leaves the prologue's store
//! of the cookie, and `msvcstackguard` removes both.

use super::kuna_signature_names::SignatureNames;
use super::*;

const COOKIE_CHECK: &str = "__security_check_cookie";

pub(super) fn commit(
    prog: &mut ConsoleProgram,
    code_space: &Rc<AddrSpace>,
    names: &[(u64, String)],
    known_bodies: &[u64],
    owned: &SignatureNames,
) -> KunaResult<()> {
    let free: Vec<bool> = names.iter().map(|(vma, name)| !owned.blocks(prog, *vma, name)).collect();
    let cdecl = c_runtime_model(prog.arch());
    let in_ecx = cdecl.as_ref().and_then(|_| cookie_check_model(prog.arch()));
    for ((vma, name), free) in names.iter().zip(free) {
        let addr = Address::new(Rc::clone(code_space), *vma);
        let Some((sid, _)) = prog.arch().symboltab.find_function_across_scopes(&addr) else {
            continue;
        };
        let current = prog.arch().symboltab.symbol(sid).get_name().to_owned();
        // A PDB spells the x86 cookie check as `__fastcall` decorates it.
        let decorated = name == COOKIE_CHECK && current == format!("@{COOKIE_CHECK}@4");
        if !decorated {
            if !free || !is_generic_placeholder_name(&current) {
                continue;
            }
            prog.arch_mut().symboltab.rename_symbol(sid, name)?;
            // A fingerprint match is a signature's name; `crtbehave` names a
            // function from what its body does.
            let source = if known_bodies.binary_search(vma).is_ok() { NameSource::KnownBody } else { NameSource::Signature };
            prog.register_overload(name, addr.clone(), NameOrigin::new(source));
        }
        let model = if name == COOKIE_CHECK {
            &in_ecx
        } else {
            install_named_call_fixup(prog.arch_mut(), sid, name);
            &cdecl
        };
        let probe = cdecl.as_ref().filter(|_| is_stack_probe(prog.arch(), sid))
            .and_then(|_| stack_probe_prototype(prog.arch(), name));
        if let Some(pieces) = probe {
            prog.arch_mut().kuna_stack_probes.insert(*vma);
            prog.arch_mut().set_function_prototype_pieces_at(&addr, pieces);
            if let Some(model) = model {
                prog.arch_mut().set_function_prototype_model_at(&addr, Rc::clone(model));
            }
        } else if prog.seed_declared_libc_prototype(name, &addr) {
            if let Some(model) = model {
                prog.arch_mut().set_function_prototype_model_at(&addr, Rc::clone(model));
            }
        }
    }
    Ok(())
}

/// The x86 cookie check's model: `__fastcall`, popping its return address alone and
/// leaving the caller's return value in place, which the epilogue has already set.
fn cookie_check_model(arch: &Architecture) -> Option<Rc<kuna_decomp::fspec::ProtoModel>> {
    let mut model = kuna_decomp::fspec::ProtoModel::copy_named("__fastcall", arch.get_model("__fastcall")?);
    model.set_extra_pop(4);
    for name in ["EAX", "EDX", "ST0"] {
        let storage = arch.translate().probe_register(name)?;
        model.set_unaffected(kuna_sleigh::translate::varnode_data_from_storage(&storage));
    }
    Some(Rc::new(model))
}

fn is_stack_probe(arch: &Architecture, sid: kuna_decomp::database::SymbolId) -> bool {
    let fixup = arch.pcodeinjectlib.base.get_payload_id(kuna_decomp::pcodeinject::CALLFIXUP_TYPE, b"alloca_probe");
    fixup >= 0 && arch.symboltab.function_inject_id_for_symbol(sid) == fixup
}

/// What an x86 stack probe takes: the size, in EAX. A call whose size is only known
/// at run time keeps it (see [`kuna_decomp::kuna_stackprobecall`]).
fn stack_probe_prototype(arch: &Architecture, name: &str) -> Option<kuna_decomp::fspec::PrototypePieces> {
    use kuna_decomp::fspec::{parameter_pieces_flags as flags, ParameterPieces};
    let types = arch.types();
    let size = types.get_base(4, kuna_decomp::dtype::type_metatype::TYPE_UINT).ok()?;
    let eax = kuna_sleigh::translate::varnode_data_from_storage(&arch.translate().probe_register("EAX")?);
    let storage = ParameterPieces {
        addr: eax.get_addr(),
        type_: Some(Rc::clone(&size)),
        flags: flags::TYPELOCK | flags::CUSTOM_STORAGE,
    };
    Some(kuna_decomp::fspec::PrototypePieces {
        name: name.to_owned(),
        outtype: Some(types.get_type_void().ok()?),
        intypes: vec![size],
        innames: vec![String::new()],
        first_var_arg_slot: -1,
        output_storage: None,
        input_storage: vec![(0, storage)],
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    })
}
