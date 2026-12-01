//! Unit tests for the `passthrough` option surface and the decisions the module
//! makes without a function in front of it: which ranges a claim covers
//! ([`overlaps_claim`]), which forwarded registers extend a
//! settled argument list ([`extension`], [`extension_past_gaps`]), and the width a callee's body says it
//! consumes ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::live_input_width`]).
//! The end-to-end behaviour is
//! `tests/cli/passthrough-gives-a-forwarding-function-its-parameter.json` and
//! its option-off arm.

use super::*;

use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;
use kuna_base::space::{spacetype, AddrSpace};
use std::rc::Rc;

const REG: int4 = 3;
const RDI: u64 = 0x38;
const RAX: u64 = 0x0;

fn reg_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, REG, 0, 0, 0))
}

fn ram_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 1, 0, 0, 0))
}

fn op(n: u64) -> OpId {
    slotmap::KeyData::from_ffi((1u64 << 32) | n).into()
}

fn claim(sp: &Rc<AddrSpace>, off: u64, size: int4, args: &[u64], rets: &[u64]) -> PassThroughClaim {
    PassThroughClaim {
        body_touches: false,
        beside_own: false,
        addr: Address::new(Rc::clone(sp), off),
        size,
        arg_owners: args.iter().map(|&n| op(n)).collect(),
        ret_owners: rets.iter().map(|&n| op(n)).collect(),
    }
}

#[test]
fn late_linking_preserves_existing_forwarded_register_claims() {
    use crate::context::ArchContext;
    use kuna_base::space::{AddrSpaceManager, ConstantSpace, UniqueSpace};

    let mut manage = AddrSpaceManager::new();
    manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manage.insert_space(Rc::new(UniqueSpace::new(2, 0, false))).unwrap();
    let ram = ram_space();
    let reg = reg_space();
    manage.insert_space(Rc::clone(&ram)).unwrap();
    manage.insert_space(Rc::clone(&reg)).unwrap();
    let mut arch = ArchContext::new(manage);
    arch.pass_through = true;
    let mut data = Funcdata::new("f", "f", Rc::new(arch), Address::new(ram, 0x1000), 0x10000000, 0).unwrap();
    data.kuna_set_passthrough_claims(vec![claim(&reg, RDI, 8, &[1], &[])]);
    claim_untouched_registers_late(&mut data);
    let claims = data.kuna_passthrough_claims();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].arg_owners, vec![op(1)]);
    claim_untouched_registers_late(&mut data);
    assert_eq!(data.kuna_passthrough_claims().len(), 1);
}

#[test]
fn option_parses_on_and_off_and_rejects_anything_else() {
    let parse = |v| OptionPassThrough.apply(v).map(|(on, imports, _)| (on, imports)).ok();
    assert_eq!(parse("on"), Some((true, true)));
    assert_eq!(parse("off"), Some((false, false)));
    assert_eq!(parse("bodies"), Some((true, false)));
    assert!(OptionPassThrough.apply("args").is_err());
    assert_eq!(OptionPassThrough::NAME, "passthrough");
}

#[test]
fn no_claim_overlaps_nothing() {
    let sp = reg_space();
    let a = Address::new(Rc::clone(&sp), RDI);
    assert!(!overlaps_claim(&[], &a, 8));
}

#[test]
fn a_claim_covers_every_overlapping_width_and_nothing_beside_it() {
    let sp = reg_space();
    let claims = [claim(&sp, RDI, 4, &[1], &[])];
    let rdi = Address::new(Rc::clone(&sp), RDI);
    let rsi = Address::new(Rc::clone(&sp), 0x30);
    assert!(overlaps_claim(&claims, &rdi, 8), "rdi overlaps a claimed edi");
    assert!(overlaps_claim(&claims, &rdi, 1), "and so does dil");
    assert!(!overlaps_claim(&claims, &rsi, 8), "rsi does not");
    let ram = Address::new(ram_space(), RDI);
    assert!(!overlaps_claim(&claims, &ram, 8), "the same offset in another space does not");
}

#[test]
fn a_return_claim_covers_the_return_register() {
    let sp = reg_space();
    let claims = [claim(&sp, RAX, 8, &[], &[7])];
    let rax = Address::new(Rc::clone(&sp), RAX);
    assert!(overlaps_claim(&claims, &rax, 8), "the RETURN trial is the pass's own");
    assert!(overlaps_claim(&claims, &rax, 4), "eax too");
}

#[test]
fn a_return_claim_the_body_touches_leaves_call_site_trials_to_scoring() {
    let sp = reg_space();
    let r0 = Address::new(Rc::clone(&sp), RAX);
    let mut touched = claim(&sp, RAX, 4, &[], &[7]);
    touched.body_touches = true;
    assert!(!holds_trials(&[touched.clone()], &r0, 4), "the option-off run has these trials too");
    assert!(holds_trials(&[claim(&sp, RAX, 4, &[], &[7])], &r0, 4), "an untouched return register is the claim's alone");
    touched.arg_owners.push(op(1));
    assert!(holds_trials(&[touched], &r0, 4), "a forwarded argument always holds its trials");
}

fn facts(reads: Vec<(int4, u64, int4)>) -> CalleeEntryDead {
    CalleeEntryDead::from_parts(REG, reads, vec![vec![]], true)
}

#[test]
fn the_width_is_what_the_callee_body_reads() {
    let sp = reg_space();
    let rdi = Address::new(Rc::clone(&sp), RDI);
    assert_eq!(facts(vec![(REG, RDI, 4)]).live_input_width(&rdi, 8), Some(4), "mov %edi,..: an int");
    assert_eq!(facts(vec![(REG, RDI, 8)]).live_input_width(&rdi, 8), Some(8), "movzbl (%rdi): a pointer");
    assert_eq!(
        facts(vec![(REG, RDI, 1), (REG, RDI, 4)]).live_input_width(&rdi, 8),
        Some(4),
        "the widest read decides"
    );
}

#[test]
fn no_width_without_a_low_justified_read() {
    let sp = reg_space();
    let rdi = Address::new(Rc::clone(&sp), RDI);
    assert_eq!(facts(vec![]).live_input_width(&rdi, 8), None, "nothing read");
    assert_eq!(facts(vec![(REG, 0x30, 8)]).live_input_width(&rdi, 8), None, "another register read");
    assert_eq!(facts(vec![(REG, RDI + 1, 1)]).live_input_width(&rdi, 8), None, "a read above the low byte");
    let incomplete = CalleeEntryDead::from_parts(REG, vec![(REG, RDI, 8)], vec![vec![]], false);
    assert_eq!(incomplete.live_input_width(&rdi, 8), None, "an incomplete walk proves nothing");
}

const RSI: u64 = 0x30;
const RDX: u64 = 0x10;

fn regs(sp: &Rc<AddrSpace>, offs: &[u64]) -> Vec<Address> {
    offs.iter().map(|&o| Address::new(Rc::clone(sp), o)).collect()
}

#[test]
fn an_empty_list_takes_the_forwarded_first_parameter() {
    let sp = reg_space();
    let got = extension(&[], &regs(&sp, &[RDI]), &regs(&sp, &[RDI]));
    assert_eq!(got, vec![0], "gzip_base_name: jmp last_component");
}

#[test]
fn a_settled_list_is_extended_along_the_stated_order() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI, RDX]);
    assert_eq!(extension(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[RDX, RSI])), vec![1, 0]);
    assert_eq!(
        extension(&regs(&sp, &[RDI, RSI]), &stated, &regs(&sp, &[RDX])),
        vec![0],
        "only what follows the settled list"
    );
}

#[test]
fn the_extension_stops_at_the_first_register_not_forwarded() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI, RDX]);
    assert!(extension(&[], &stated, &regs(&sp, &[RSI])).is_empty(), "rdi is not forwarded: rsi would be misplaced");
    assert_eq!(extension(&[], &stated, &regs(&sp, &[RDI, RDX])), vec![0], "rsi is not forwarded: stop before rdx");
}

#[test]
fn a_list_that_already_covers_or_contradicts_the_stated_one_is_left_alone() {
    let sp = reg_space();
    let stated = regs(&sp, &[RDI, RSI]);
    assert!(extension(&regs(&sp, &[RDI, RSI]), &stated, &regs(&sp, &[RDI, RSI])).is_empty(), "sysinttostr after the sibling rescue");
    assert!(extension(&regs(&sp, &[RDI, RSI, RDX]), &stated, &regs(&sp, &[RDX])).is_empty(), "longer than stated");
    assert!(extension(&regs(&sp, &[RSI]), &stated, &regs(&sp, &[RSI])).is_empty(), "not a leading run");
}

const XMM0: u64 = 0x1200;
const XMM1: u64 = 0x1220;

fn file(k: &[u64], stated: &[u64]) -> Vec<Option<crate::dtype::type_class>> {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_GENERAL};
    stated.iter().map(|o| Some(if k.contains(o) { TYPECLASS_FLOAT } else { TYPECLASS_GENERAL })).collect()
}

#[test]
fn an_unforwarded_float_register_does_not_stop_the_core_registers() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI];
    let files = file(&[XMM0, XMM1], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDI, RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![0, 1], "movq %xmm0,%rax in the callee: rdi and rsi are still where they were");
    let offs = [XMM0, XMM1, RDI];
    let files = file(&[XMM0, XMM1], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[XMM1, RDI]), |k| files[k], |_| true);
    assert_eq!(got, vec![1], "xmm1 without xmm0 sits in the wrong register; rdi does not");
}

#[test]
fn a_gap_still_stops_its_own_register_file() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI, RDX];
    let files = file(&[XMM0], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDI, RDX]), |k| files[k], |_| true);
    assert_eq!(got, vec![0], "rsi is not forwarded: stop before rdx");
}

#[test]
fn a_register_the_model_would_place_elsewhere_is_not_taken() {
    let sp = reg_space();
    let offs = [XMM0, RDX];
    let files = file(&[XMM0], &offs);
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDX]), |k| files[k], |_| false);
    assert!(got.is_empty(), "Windows x64: without xmm0 the pointer would arrive in rcx");
    let got = extension_past_gaps(&[], &regs(&sp, &offs), &regs(&sp, &[RDX]), |k| files[k], |kept| kept != [1]);
    assert!(got.is_empty());
}

#[test]
fn a_settled_list_is_extended_past_a_float_gap_only_in_order() {
    let sp = reg_space();
    let offs = [XMM0, RDI, RSI];
    let files = file(&[XMM0], &offs);
    let stated = regs(&sp, &offs);
    let got = extension_past_gaps(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![0], "the caller's own rdi, then the forwarded rsi");
    let got = extension_past_gaps(&regs(&sp, &[RSI]), &stated, &regs(&sp, &[RDI]), |k| files[k], |_| true);
    assert!(got.is_empty(), "rdi cannot follow a settled rsi");
    let got = extension_past_gaps(&regs(&sp, &[RDI]), &stated, &regs(&sp, &[XMM0, RSI]), |k| files[k], |_| true);
    assert_eq!(got, vec![1], "xmm0 cannot follow a settled rdi; rsi still can");
}
