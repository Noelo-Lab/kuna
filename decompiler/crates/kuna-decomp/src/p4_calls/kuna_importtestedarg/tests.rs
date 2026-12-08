//! Unit tests for the tested import argument rule: the targets it serves and
//! the gap-free run it plans. The end-to-end behaviour is
//! `tests/stages/kuna-importtestedarg.xml`.

use super::*;

use crate::p4_calls::kuna_calleereadarg::extension;
use kuna_base::space::{spacetype, AddrSpace};
use std::collections::HashSet;
use std::rc::Rc;

fn slot(reg: &Rc<AddrSpace>, i: int4, vn: Option<u64>) -> Option<Slot> {
    let vn = vn.map(|n| slotmap::KeyData::from_ffi((1u64 << 32) | n).into());
    Some(Slot { index: i, addr: Address::new(Rc::clone(reg), 0x8 * i as u64), size: 8, width: 8, vn, reads: vn.is_some() })
}

#[test]
fn only_x86_64_languages_are_served() {
    assert!(applies_to("x86:LE:64:default:gcc"));
    assert!(applies_to("x86:LE:64:default:clang"));
    for other in ["x86:LE:32:default:gcc", "AARCH64:LE:64:v8A:default", "ARM:LE:32:v8:default", "MIPS:BE:32:default:default"] {
        assert!(!applies_to(other), "{other}");
    }
}

/// `elapsed(s->sec, r->sec)` after an empty list: both tested registers, in order.
#[test]
fn an_empty_list_takes_the_leading_tested_run() {
    let reg = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 3, 0, 0, 0));
    let row = vec![slot(&reg, 0, Some(1)), slot(&reg, 1, Some(2))];
    let got: Vec<int4> = extension(&row, &HashSet::new(), 0).iter().map(|s| s.index).collect();
    assert_eq!(got, vec![0, 1]);
}

/// A register that is not only tested stops the run, and nothing after it is taken.
#[test]
fn a_register_that_is_not_only_tested_ends_the_run() {
    let reg = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 3, 0, 0, 0));
    let row = vec![slot(&reg, 0, Some(1)), slot(&reg, 1, None), slot(&reg, 2, Some(3))];
    let got: Vec<int4> = extension(&row, &HashSet::new(), 0).iter().map(|s| s.index).collect();
    assert_eq!(got, vec![0]);
}
