//! Tests for the bookkeeping that decides when a bit-test switch's install is
//! probed before the restart.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

use super::*;
use crate::context::ArchContext;

fn build_fd(entry: u64) -> Funcdata {
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    m.insert_space(Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1)))
        .unwrap();
    let glb = Rc::new(ArchContext::new(m));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    Funcdata::new("func", "func", glb, Address::new(ram, entry), 0x10000000, 0x40).unwrap()
}

fn record(fd: &Funcdata, bits: bool) -> KunaLoweredSwitchRecord {
    let at = |off: u64| Address::new(Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap()), off);
    KunaLoweredSwitchRecord {
        branch_addr: at(0x1001),
        var_addr: at(0x4000),
        var_size: 1,
        case_vals: vec![0x2d, 0x30, 0x5f],
        case_targets: vec![at(0x2000), at(0x2000), at(0x2000)],
        default_target: at(0x3000),
        signed_labels: true,
        value: crate::p2_lift::kuna_loweredswitchvalue::ValueCheck::default(),
        load_at: None,
        spine: Vec::new(),
        returns: Vec::new(),
        linear: false,
        shape_without: None,
        base_shape: false,
        retry: false,
        bits,
        calls: Vec::new(),
        compiled: Some((true, true)),
    }
}

/// Detection's own restart request, then its offer, as `record_bits` makes them.
fn offered(fd: &mut Funcdata, recs: &[KunaLoweredSwitchRecord]) {
    fd.set_restart_pending(true);
    offer(fd, recs);
}

#[test]
fn a_lone_bit_record_on_a_pass_that_dropped_a_call_is_probed() {
    let mut fd = build_fd(0x1000);
    let rec = record(&fd, true);
    fd.set_flag_raw(crate::funcdata::funcdata_flags::kuna_dropped_call);
    offered(&mut fd, &[rec]);
    assert_eq!(take_sole(&mut fd).map(|r| r.len()), Some(1));
}

#[test]
fn a_pass_that_dropped_no_call_is_not_probed() {
    let mut fd = build_fd(0x1000);
    let rec = record(&fd, true);
    offered(&mut fd, &[rec]);
    assert!(take_sole(&mut fd).is_none());
}

#[test]
fn a_later_restart_request_disarms_the_probe() {
    let mut fd = build_fd(0x1000);
    let rec = record(&fd, true);
    fd.set_flag_raw(crate::funcdata::funcdata_flags::kuna_dropped_call);
    offered(&mut fd, &[rec]);
    fd.set_restart_pending(true);
    assert!(take_sole(&mut fd).is_none());
}

#[test]
fn a_second_record_or_a_cascade_is_not_probed() {
    let mut fd = build_fd(0x1000);
    let (cascade, bits) = (record(&fd, false), record(&fd, true));
    fd.set_flag_raw(crate::funcdata::funcdata_flags::kuna_dropped_call);
    offered(&mut fd, &[cascade.clone(), bits]);
    assert!(take_sole(&mut fd).is_none());
    offered(&mut fd, &[cascade]);
    assert!(take_sole(&mut fd).is_none());
}

#[test]
fn a_probe_is_taken_once_and_only_by_its_function() {
    let mut fd = build_fd(0x1000);
    let mut other = build_fd(0x5000);
    let rec = record(&fd, true);
    fd.set_flag_raw(crate::funcdata::funcdata_flags::kuna_dropped_call);
    offered(&mut fd, std::slice::from_ref(&rec));
    other.set_flag_raw(crate::funcdata::funcdata_flags::kuna_install_probe);
    assert!(take_sole(&mut other).is_none());
    offered(&mut fd, std::slice::from_ref(&rec));
    assert!(take_sole(&mut fd).is_some());
    assert!(take_sole(&mut fd).is_none());
}

#[test]
fn clear_forgets_the_dropped_call_and_the_probe() {
    let mut fd = build_fd(0x1000);
    let rec = record(&fd, true);
    fd.set_flag_raw(crate::funcdata::funcdata_flags::kuna_dropped_call);
    offered(&mut fd, std::slice::from_ref(&rec));
    fd.clear();
    assert!(!fd.kuna_dropped_call());
    assert!(take_sole(&mut fd).is_none());
    offered(&mut fd, &[rec]);
    assert!(take_sole(&mut fd).is_none());
}
