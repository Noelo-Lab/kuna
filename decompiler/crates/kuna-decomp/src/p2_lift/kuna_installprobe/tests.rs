//! Tests for the bookkeeping that decides when a bit-test switch's install is
//! probed before the restart.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};

use super::*;

fn at(off: u64) -> Address {
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, addrspace_flags::hasphysical, 1, 1));
    Address::new(ram, off)
}

fn record(bits: bool) -> KunaLoweredSwitchRecord {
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

/// Detection's own request, then the offer, as `record_bits` makes them.
fn offered(probe: &mut InstallProbe, recs: &[KunaLoweredSwitchRecord]) {
    probe.note_restart_request();
    probe.offer(recs);
}

#[test]
fn a_lone_bit_record_on_a_pass_that_dropped_a_call_is_probed() {
    let mut probe = InstallProbe::default();
    probe.note_dropped_call();
    offered(&mut probe, &[record(true)]);
    assert_eq!(probe.take_sole().map(|r| r.len()), Some(1));
}

#[test]
fn a_pass_that_dropped_no_call_is_not_probed() {
    let mut probe = InstallProbe::default();
    offered(&mut probe, &[record(true)]);
    assert!(probe.take_sole().is_none());
}

#[test]
fn a_later_restart_request_withdraws_the_probe() {
    let mut probe = InstallProbe::default();
    probe.note_dropped_call();
    offered(&mut probe, &[record(true)]);
    probe.note_restart_request();
    assert!(probe.take_sole().is_none());
}

#[test]
fn an_earlier_restart_request_does_not() {
    let mut probe = InstallProbe::default();
    probe.note_restart_request();
    probe.note_dropped_call();
    offered(&mut probe, &[record(true)]);
    assert!(probe.take_sole().is_some());
}

#[test]
fn a_second_record_or_a_cascade_is_not_probed() {
    let mut probe = InstallProbe::default();
    probe.note_dropped_call();
    offered(&mut probe, &[record(false), record(true)]);
    assert!(probe.take_sole().is_none());
    offered(&mut probe, &[record(false)]);
    assert!(probe.take_sole().is_none());
}

#[test]
fn a_probe_is_taken_once() {
    let mut probe = InstallProbe::default();
    probe.note_dropped_call();
    offered(&mut probe, &[record(true)]);
    assert!(probe.take_sole().is_some());
    assert!(probe.take_sole().is_none());
}
