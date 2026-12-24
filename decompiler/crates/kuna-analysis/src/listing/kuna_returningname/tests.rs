//! Unit tests for the body check of a listed name.

use super::*;
use crate::listing::model::{DiscoveredFunction, FlowKind, FlowType, Insn};

/// A 4-byte instruction that falls through.
fn plain(addr: u64, mnemonic: &str) -> Insn {
    Insn {
        addr,
        len: 4,
        call_count: 0,
        fall_through: Some(addr + 4),
        flow: FlowType { kind: FlowKind::Fallthrough, has_fallthrough: true, ..Default::default() },
        flows: Vec::new(),
        mnemonic: mnemonic.into(),
        operands: String::new(),
        pcode: None,
    }
}

fn call(addr: u64, callee: u64) -> Insn {
    let mut insn = plain(addr, "bl");
    insn.flow = FlowType { kind: FlowKind::Call, is_call: true, has_fallthrough: true, ..Default::default() };
    insn.flows = vec![callee];
    insn.call_count = 1;
    insn
}

fn ret(addr: u64) -> Insn {
    let mut insn = plain(addr, "ret");
    insn.fall_through = None;
    insn.flow = FlowType { kind: FlowKind::Return, is_terminal: true, ..Default::default() };
    insn
}

/// Does the function at 0x100 return, with `insns` decoded, a second function at
/// 0x200, and `held` never returning?
fn returns(insns: Vec<Insn>, end: Option<u64>, held: &[u64]) -> bool {
    let func = |entry| DiscoveredFunction {
        entry,
        name: None,
        from_symbol: true,
        has_no_return: false,
        call_fixup: None,
    };
    let listing = Listing::from_model_for_test(insns, vec![func(0x100), func(0x200)], Vec::new(), vec![(0, 0x1000)]);
    let f = Defined { code: 0x100, symbol: 0x100, end };
    reaches_return(&listing, &f, &held.iter().copied().collect(), &HashSet::new())
}

#[test]
fn a_call_comes_back_unless_its_callee_is_held() {
    let body = || vec![call(0x100, 0x200), ret(0x104)];
    assert!(returns(body(), None, &[]));
    assert!(!returns(body(), None, &[0x200]));
}

#[test]
fn the_code_after_the_function_is_not_its_body() {
    let mut last = plain(0x100, "nop");
    last.fall_through = Some(0x200);
    assert!(!returns(vec![last, ret(0x200)], None, &[]));
    assert!(!returns(vec![plain(0x100, "udf"), ret(0x104)], Some(0x104), &[]));
    assert!(returns(vec![plain(0x100, "nop"), ret(0x104)], Some(0x108), &[]));
}

/// clang for Windows puts an `int3` after a call that never returns.
#[test]
fn a_trap_is_no_return() {
    let mut trap = ret(0x104);
    trap.flow.is_call = true;
    assert!(!returns(vec![call(0x100, 0x200), trap], None, &[]));
}

/// A MinGW program names each import thunk with a symbol of its own.
#[test]
fn an_import_thunk_is_not_judged() {
    let bytes = include_bytes!("../../../tests/fixtures/pe_dwarf.exe");
    let file = object::File::parse(&bytes[..]).unwrap();
    let abort = 0x1_4000_26e8;
    assert!(defined(&file, &Descriptors::read(&file)).iter().any(|f| f.code == abort));
    assert!(import_addresses(&file, bytes).contains(&abort));
}

#[test]
fn contract_names_are_not_judged() {
    let bytes = include_bytes!("../../../tests/fixtures/noreturn_names_x86_64.so");
    let file = object::File::parse(&bytes[..]).unwrap();
    for name in ["panic", "_err", "_Z5panicv"] {
        assert!(is_judged(&file, name), "{name}");
    }
    for name in ["__stack_chk_fail", "_longjmp", "_Unwind_Resume", "_exit", "main", "_ZN4Menu4exitEv"] {
        assert!(!is_judged(&file, name), "{name}");
    }
}
