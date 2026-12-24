//! (kuna `entrymainproto`) Apply the declarations of a PE program's own entry
//! functions ([`kuna_analysis::pass::UserEntryDecl`]) to the functions the image
//! has under those names.
//!
//! They are matched here, not where they are built, because the names come from
//! several sources (a COFF symbol, an export, a PDB, the `pemain` scan) and only
//! the finished commit has them all.

use std::rc::Rc;

use kuna_analysis::pass::UserEntryDecl;
use kuna_analysis::protos::kuna_wintypes;
use kuna_base::address::Address;
use kuna_base::space::AddrSpace;

use crate::engine::ConsoleProgram;

pub(crate) fn commit(prog: &mut ConsoleProgram, code_space: &Rc<AddrSpace>, decls: Vec<UserEntryDecl>) {
    for UserEntryDecl { spellings, image_entry, model, mut pieces, sdk_names } in decls {
        let Some((at, name)) = only_function(prog, &spellings) else { continue };
        if at.get_offset() == image_entry
            || at.get_space().map(|s| s.get_index()) != Some(code_space.get_index())
            || prog.arch().kuna_is_import_slot(&at)
            || prog.arch().symboltab.function_proto_pieces_across_scopes(&at).is_some()
        {
            continue;
        }
        if let Some(model) = model {
            // Without the convention the declaration would state the wrong cleanup.
            let Some(model) = prog.arch().get_model(model).cloned() else { continue };
            prog.arch_mut().set_function_prototype_model_at(&at, model);
        }
        pieces.name = name;
        if !sdk_names.is_empty() {
            let arch = prog.arch();
            kuna_wintypes::respell(&mut pieces, sdk_names, &arch.archid, arch.types(), arch.data_org().1);
        }
        prog.arch_mut().set_stated_entry_prototype_at(&at, pieces);
    }
}

/// The one global function that carries one of `spellings`, or `None` where no
/// function or more than one does.
fn only_function(prog: &ConsoleProgram, spellings: &[String]) -> Option<(Address, String)> {
    let symboltab = &prog.arch().symboltab;
    let global = symboltab.get_global_scope()?;
    let mut found: Option<(Address, String)> = None;
    for sid in spellings.iter().flat_map(|name| symboltab.find_by_name(global, name)) {
        let Some(at) = symboltab.function_entry_address(sid) else { continue };
        match &found {
            Some((other, _)) if *other != at => return None,
            _ => found = Some((at, symboltab.symbol(sid).get_name().to_string())),
        }
    }
    found
}
