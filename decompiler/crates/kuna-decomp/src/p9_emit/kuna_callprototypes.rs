//! C declarations for named calls with complete locked prototypes.
use crate::dtype::{type_metatype, Datatype, DatatypeKind};
use crate::{architecture::Architecture, funcdata::Funcdata};
use kuna_num::opcodes::OpCode;
use std::{collections::BTreeSet, rc::Rc};

#[derive(Default)]
pub struct Declarations {
    pub declarations: Vec<String>,
    pub callwide_prototypes: Vec<crate::kuna_callwide::ExportPrototype>,
}

/// (kuna `wintypes`) The declared prototype of the import `call` reaches through
/// its slot. The call itself took the declared parameters and no result type.
pub(crate) fn declared_import(fd: &Funcdata, call: &crate::fspec::FuncCallSpecs) -> Option<crate::fspec::PrototypePieces> {
    let proto = call.proto();
    if !fd.get_arch().sdk_types || !proto.is_input_locked() || proto.is_output_locked() {
        return None;
    }
    fd.get_arch().callee_proto_pieces(call.get_entry_address())
}

/// The declarations of `fd`'s named calls with complete prototypes and of the
/// imports it calls without one, plus the helpers and user-defined operations
/// its C calls, which `arch`'s printer recorded when it last printed a
/// function: call this right after printing `fd`.
pub fn declarations(arch: &Architecture, fd: &Funcdata) -> Result<Declarations, String> {
    let mut declarations = BTreeSet::new();
    let mut imports = crate::kuna_unitcalls::Calls::default();
    let mut traps = crate::kuna_unitcalls::Calls::default();
    let mut callwide_prototypes = Vec::new();
    if let Some(contract) = crate::kuna_callwide::definition_prototype(fd, fd.get_display_name())? {
        callwide_prototypes.push(contract);
    }
    let rt = crate::printc::RealTypeCtx::from_arch(arch, arch.print().out_lang());
    for index in 0..fd.num_calls() {
        let call = fd.get_call_specs(index);
        let Some(op) = fd.obank().get(call.get_op()) else {
            continue;
        };
        if op.is_dead() || op.code() != OpCode::CPUI_CALL {
            continue;
        }
        let name = call.fspec_printed_name(arch.kuna_name_style());
        if crate::kuna_porterror::calls_entry(arch, &name) {
            traps.record(fd, call.get_op(), &name);
        }
        let wide = crate::kuna_callwide::call_prototype(fd, call, &name)?;
        let proto = call.proto();
        let import = declared_import(fd, call);
        if wide.is_none()
            && import.is_none()
            && (!proto.has_store() || !proto.is_input_locked() || !proto.is_output_locked())
        {
            if crate::p6_variables::kuna_calleepop::is_imported(fd, call.get_entry_address()) {
                imports.record(fd, call.get_op(), &name);
            }
            continue;
        }
        let mut bytes = name.bytes();
        if !bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            if wide.is_some() {
                return Err(format!(
                    "callwide: cannot declare the printed call target {name}"
                ));
            }
            continue;
        }
        let has_wide_contract = wide.is_some();
        let mut snapshot = if let Some((snapshot, contract)) = wide {
            callwide_prototypes.push(contract);
            snapshot
        } else {
            let mut snapshot = crate::fspec::FuncProto::new();
            snapshot.copy(proto);
            snapshot
        };
        if !has_wide_contract {
            let parked = import.or_else(|| {
                let parked = fd.get_arch().callee_proto_pieces(call.get_entry_address());
                parked.filter(|pieces| pieces.has_open_input_tail())
            });
            if let Some(pieces) = parked {
                if snapshot
                    .set_pieces(&pieces, None, arch.types(), arch.manage())
                    .is_err()
                {
                    continue;
                }
            } else if call.format_arity().is_some() {
                continue;
            }
        }
        if snapshot.get_output_type().is_some_and(|t| {
            matches!(
                t.get_metatype(),
                type_metatype::TYPE_ARRAY | type_metatype::TYPE_CODE
            )
        }) {
            continue;
        }
        let mut code = Datatype::new(1, type_metatype::TYPE_CODE);
        code.kind = DatatypeKind::Code {
            proto: Some(Rc::new(snapshot)),
        };
        declarations.insert(format!(
            "{};",
            crate::printc::declaration_text(&Rc::new(code), &name, rt.clone())
        ));
    }
    declarations.extend(imports.import_declarations());
    declarations.extend(traps.declarations());
    declarations.extend(arch.print().unit_calls().declarations());
    declarations.extend(arch.print().unit_constants());
    declarations.extend(arch.print().import_data_declarations(rt, || {
        header_macros(arch)
    })?);
    Ok(Declarations {
        declarations: declarations.into_iter().collect(),
        callwide_prototypes,
    })
}

/// The macros the header of `arch`'s exported C defines, none of which C can
/// declare as a name.
pub fn header_macros(arch: &Architecture) -> BTreeSet<String> {
    prelude_macros(&crate::decompile_drive::print_c_recompile_prelude(arch))
}

/// The macros the recompile `prelude` defines, read from its own text: each
/// `#define`, and the names `<stdbool.h>` defines where the prelude includes it.
/// A data import under one of these names cannot be declared.
fn prelude_macros(prelude: &str) -> BTreeSet<String> {
    let mut macros = BTreeSet::new();
    for line in prelude.lines().map(str::trim_start) {
        if let Some(define) = line
            .strip_prefix('#')
            .map(str::trim_start)
            .and_then(|d| d.strip_prefix("define"))
        {
            let name: String = define
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && define.starts_with(char::is_whitespace) {
                macros.insert(name);
            }
        } else if line.starts_with("#include <stdbool.h>") {
            macros.extend(
                ["bool", "true", "false", "__bool_true_false_are_defined"].map(String::from),
            );
        }
    }
    macros
}

/// Project-only dependencies; ordinary per-function type inventories stay local.
pub fn type_definitions(
    arch: &Architecture,
    fd: &Funcdata,
) -> Vec<crate::decompile_drive::TypeInfo> {
    if !arch.print().options.struct_defs()
        || arch.print().out_lang() != crate::kuna_lang::OutLang::C
    {
        return Vec::new();
    }
    let rt = crate::printc::RealTypeCtx::from_arch(arch, arch.print().out_lang());
    let types = crate::kuna_structdefs::referenced_call_types(fd);
    crate::kuna_structdefs::dedup_by_name(&types)
        .iter()
        .map(|ty| crate::decompile_drive::TypeInfo {
            name: ty.get_name().to_string(),
            definition: crate::kuna_structdefs::definition_text(ty, rt.clone()),
            size: ty.get_size() as i64,
        })
        .collect()
}
