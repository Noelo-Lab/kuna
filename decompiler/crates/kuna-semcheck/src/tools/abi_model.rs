//! `abi-model`: where kuna's calling-convention model puts a declared
//! prototype's parameters and return value, and what it says a call preserves,
//! kills and pops. `decompiler/crates/kuna-semcheck/scripts/cspec_check.py` compares this with code a
//! compiler generated for the same prototype, run under Unicorn, so a wrong
//! `.cspec` (which both sides of the check otherwise trust) shows up.

use kuna_base::space::spacetype;
use kuna_console::engine::ConsoleProgram;
use kuna_decomp::fspec::{effect_type, FuncProto};
use kuna_decomp::funcdata::Funcdata;
use serde_json::{json, Value};

use crate::session;
use crate::storage::Storage;

/// Decompile each of `functions` of `binary` after the `parse line`
/// declarations `decls`, and describe its prototype as kuna's model assigns it.
pub fn describe(
    binary: &str,
    functions: &[String],
    decls: &[String],
    options: &[(String, String)],
    spec_roots: &[String],
) -> Result<Vec<Value>, String> {
    let mut lines = session::load_lines(binary, options);
    lines.extend(decls.iter().map(|d| format!("parse line {d}")));
    for f in functions {
        lines.push(format!("load function {f}"));
        lines.push("decompile".to_string());
    }
    let mut out = Vec::new();
    session::drive(lines, None, spec_roots, |prog, fd| out.push(prototype(prog, fd)))?;
    Ok(out)
}

fn prototype(prog: &ConsoleProgram, fd: &Funcdata) -> Value {
    let proto = fd.get_func_proto();
    let params: Vec<Value> = (0..proto.num_params())
        .filter_map(|i| proto.get_param(i))
        .map(|p| location(prog, &p.get_address(), p.get_size(), p.get_type().map(|t| t.get_name().to_string())))
        .collect();
    let out = proto.get_output();
    let output = (out.get_size() > 0).then(|| location(prog, &out.get_address(), out.get_size(), out.get_type().map(|t| t.get_name().to_string())));
    json!({
        "function": fd.get_name(),
        "model": proto.get_model_name(),
        "dotdotdot": proto.is_dotdotdot(),
        "params": params,
        "output": output,
        "unaffected": effects(prog, proto, effect_type::UNAFFECTED),
        "killedbycall": effects(prog, proto, effect_type::KILLEDBYCALL),
        "extrapop": proto.get_extra_pop(),
        "model_extrapop": proto.model().get_extra_pop(),
    })
}

fn location(prog: &ConsoleProgram, addr: &kuna_base::address::Address, size: i32, ty: Option<String>) -> Value {
    let Some(st) = Storage::at(addr, size.max(0) as u32) else {
        return json!({"size": size, "type": ty, "pieces": []});
    };
    json!({"size": size, "type": ty, "pieces": st.pieces(prog).iter().map(|p| piece(prog, p)).collect::<Vec<_>>()})
}

fn piece(prog: &ConsoleProgram, p: &Storage) -> Value {
    if p.space.get_type() == spacetype::IPTR_SPACEBASE {
        let bits = 8 * u32::from(p.space.get_addr_size());
        let off = if bits < 64 && p.off >> (bits - 1) & 1 == 1 { p.off as i64 - (1i64 << bits) } else { p.off as i64 };
        return json!({"space": "stack", "offset": off, "size": p.size});
    }
    json!({"space": p.space.get_name(), "name": p.name(prog), "base": base(prog, p), "offset": p.off, "size": p.size})
}

/// The smallest named register at least as wide that starts where `p` does:
/// a 4-byte `int` in a RISC-V `a0` has no name of its own.
fn base(prog: &ConsoleProgram, p: &Storage) -> Option<String> {
    let sleigh = prog.arch().translate().as_sleigh()?;
    [p.size, 2, 4, 8, 16, 32].into_iter().filter(|&n| n >= p.size).find_map(|n| {
        let name = sleigh.base().get_register_name(&p.space, p.off, n as i32);
        (!name.is_empty()).then(|| String::from_utf8_lossy(&name).into_owned())
    })
}

fn effects(prog: &ConsoleProgram, proto: &FuncProto, kind: u32) -> Vec<Value> {
    proto
        .model()
        .effect_list()
        .iter()
        .filter(|e| e.get_type() == kind)
        .filter_map(|e| Storage::at(&e.get_address(), e.get_size() as u32))
        .map(|s| piece(prog, &s))
        .collect()
}
