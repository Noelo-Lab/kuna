use super::*;
use crate::listing::decode::decode_one;
use crate::listing::{DiscoveredFunction, Insn};
use kuna_base::{address::Address, error::KunaResult};
use kuna_sleigh::{globalcontext::ContextInternal, loadimage::LoadImage, sleigh::Sleigh};
use std::path::PathBuf;

const BASE: u64 = 0x1000;

struct Bytes(Vec<u8>);

impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-aif-gap"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(BASE)
                .and_then(|off| self.0.get(off as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

fn arm(bytes: Vec<u8>) -> (Sleigh, Rc<AddrSpace>) {
    sleigh("ARM/data/languages/ARM7_le.sla", bytes, &[("TMode", 0), ("LRset", 0)])
}

/// A decoder for `spec` (under the processors directory) over `bytes` at [`BASE`].
fn sleigh(spec: &str, bytes: Vec<u8>, context: &[(&str, u32)]) -> (Sleigh, Rc<AddrSpace>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs/Ghidra/Processors");
    let sla = std::fs::read(root.join(spec)).unwrap_or_else(|e| panic!("AIF tests require built specs: {spec}: {e}"));
    let mut engine = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(&sla).unwrap();
    for &(name, value) in context {
        engine.set_context_default(name, value);
    }
    let space = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
    (engine, space)
}

fn padding_fixture(size: usize, count: usize) -> (Sleigh, Rc<AddrSpace>, Listing) {
    let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(size / 4);
    let mut funcs = Vec::new();
    let mut insns = Vec::new();
    for i in 0..count {
        let offset = i * 16;
        bytes[offset..offset + 8].copy_from_slice(&[7, 0, 0xa0, 0xe3, 0x1e, 0xff, 0x2f, 0xe1]);
        funcs.push(DiscoveredFunction {
            entry: BASE + offset as u64,
            name: None,
            from_symbol: true,
            has_no_return: false,
            call_fixup: None,
        });
    }
    let (engine, space) = arm(bytes);
    for func in &funcs {
        for addr in [func.entry, func.entry + 4] {
            let decoded = decode_one(&engine, addr, &space, true, false).unwrap();
            let c = crate::listing::classify::classify(&decoded.ops, addr, decoded.len);
            insns.push(Insn {
                addr,
                len: decoded.len,
                fall_through: c.fall_through,
                flow: c.flow,
                call_count: c.calls().len() as u32,
                flows: c.flows,
                mnemonic: decoded.mnemonic.into(),
                operands: decoded.operands,
                pcode: None,
            });
        }
    }
    let listing =
        Listing::from_model_for_test(insns, funcs, Vec::new(), vec![(BASE, BASE + size as u64)]);
    (engine, space, listing)
}

#[test]
fn rejected_padding_does_not_retain_the_scanned_image() {
    for size in [4096, 65536] {
        let (engine, space, listing) = padding_fixture(size, 20);
        let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
        let entries = run_aif_with_decoder(&listing, &mut decoder, true, false, None);
        assert!(entries.is_empty(), "padding is not a function");
        assert!(
            decoder.decoded_addresses.len() > size / 8,
            "the gap scan must actually run"
        );
        assert!(
            decoder.peak_cache_len <= 8,
            "retained {} decodes for {size} bytes of rejected padding",
            decoder.peak_cache_len
        );
    }
}

#[test]
fn aif_activation_boundary_does_not_hide_the_gap_scan() {
    for count in [19, 20, 21] {
        let (engine, space, listing) = padding_fixture(4096, count);
        let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
        assert!(run_aif_with_decoder(&listing, &mut decoder, true, false, None).is_empty());
        assert_eq!(decoder.decoded_addresses.is_empty(), count < 20);
    }
}

fn legacy_walk(
    listing: &Listing,
    decoder: &mut GapDecoder,
    strict: bool,
    corroborate: bool,
) -> Vec<u64> {
    if listing.function_count() < MINIMUM_FUNCTION_COUNT || listing.num_instructions() == 0 {
        return Vec::new();
    }
    let hist = build_fingerprint_histogram(listing, decoder);
    if !hist.values().any(|&count| count >= FINGERPRINT_THRESHOLD) {
        return Vec::new();
    }
    let mut entries = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    let mut linear = kuna_aiflinear::LinearDecode::default();
    let mut cursor = listing.first_undefined_after(0);
    while let Some(start) = cursor {
        if kuna_aifstrict::is_hole_start(listing, start) {
            linear.restart_at_hole(start);
        }
        linear.reach(decoder, listing, None, start);
        let hi = listing
            .next_instruction_start_after(start)
            .unwrap_or(u64::MAX);
        let mut advanced = if strict {
            kuna_aifstrict::next_probe_after(start, hi)
        } else {
            start.saturating_add(1)
        };
        if (!strict || kuna_aifstrict::probe_allowed(listing, start)) && !claimed.contains(&start) {
            decoder.linear_run = None;
            let probe = if linear.splits(decoder, listing, None, start) {
                Probe::Reject
            } else {
                probe_gap_start(decoder, listing, &hist, start, hi, corroborate, None)
            };
            let body = match probe {
                Probe::Accept(body) => {
                    entries.insert(start);
                    Some(body)
                }
                Probe::Uncorroborated(body) => Some(body),
                Probe::Reject => None,
            };
            if let Some(body) = body {
                advanced = body.last().copied().unwrap_or(start).saturating_add(1);
                if let Some(&last) = body.last() {
                    linear.restart(last);
                }
                claimed.extend(body);
            }
        }
        cursor = listing
            .first_undefined_after(advanced.saturating_sub(1))
            .filter(|&next| next > start);
    }
    entries.into_iter().collect()
}

fn hidden_fixture(kind: &str) -> (Sleigh, Rc<AddrSpace>, Listing) {
    let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(1024);
    let mut funcs = Vec::new();
    let prefix = [7, 0, 0xa0, 0xe3, 1, 0, 0x80, 0xe2];
    for i in 0..20 {
        let offset = i * 16;
        bytes[offset..offset + 8].copy_from_slice(&prefix);
        bytes[offset + 8..offset + 12].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
        funcs.push(DiscoveredFunction {
            entry: BASE + offset as u64,
            name: None,
            from_symbol: true,
            has_no_return: false,
            call_fixup: None,
        });
    }
    let entry = BASE + 0x400;
    bytes[0x400..0x408].copy_from_slice(&prefix);
    let branch = |from: u64, to: u64, call: bool| {
        let offset = ((to as i64 - from as i64 - 8) >> 2) as u32 & 0x00ff_ffff;
        ((if call { 0xeb00_0000 } else { 0xea00_0000 }) | offset).to_le_bytes()
    };
    let last = match kind {
        "call" => branch(entry + 8, BASE, true),
        "backward" => branch(entry + 8, BASE, false),
        "forward" | "sparse" => branch(entry + 8, BASE + 0x800, false),
        "loop" => branch(entry + 8, entry, false),
        "escape" => branch(entry + 8, BASE + 0x2000, false),
        "leaf" => [0x1e, 0xff, 0x2f, 0xe1],
        _ => panic!("unknown synthetic case"),
    };
    bytes[0x408..0x40c].copy_from_slice(&last);
    bytes[0x40c..0x410].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
    bytes[0x804..0x808].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
    let (engine, space) = arm(bytes);
    let insns = funcs
        .iter()
        .flat_map(|f| [f.entry, f.entry + 4, f.entry + 8])
        .map(|addr| {
            let d = decode_one(&engine, addr, &space, true, false).unwrap();
            let c = crate::listing::classify::classify(&d.ops, addr, d.len);
            Insn {
                addr,
                len: d.len,
                fall_through: c.fall_through,
                flow: c.flow,
                call_count: c.calls().len() as u32,
                flows: c.flows,
                mnemonic: d.mnemonic.into(),
                operands: d.operands,
                pcode: None,
            }
        })
        .collect();
    let ranges = if kind == "sparse" {
        vec![(BASE, BASE + 0x600), (BASE + 0x800, BASE + 0x1000)]
    } else {
        vec![(BASE, BASE + 0x1000)]
    };
    (
        engine,
        space,
        Listing::from_model_for_test(insns, funcs, Vec::new(), ranges),
    )
}

#[test]
fn mixed_call_and_branch_preserve_local_paths_without_promoting_callees() {
    use crate::listing::model::RawOp;
    use kuna_base::space::spacetype;
    use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};

    let (engine, space) = arm(vec![
        0x00, 0xf0, 0x20, 0xe3, // replaced by mixed p-code below
        0x1e, 0xff, 0x2f, 0xe1, // fall-through return
        0x00, 0xf0, 0x20, 0xe3, // branch target: nop
        0x1e, 0xff, 0x2f, 0xe1, // branch path return
    ]);
    let callee = BASE + 0x20;
    let gap_end = BASE + 0x10;
    let listing = Listing::from_model_for_test(
        Vec::new(), Vec::new(), Vec::new(), vec![(BASE, callee + 4)],
    );
    let target = |offset| Some(VarnodeData { space: Some(Rc::clone(&space)), offset, size: 4 });
    for (call, jump, direct_callee, has_fall, terminal, relative_skip) in [
        (OpCode::CPUI_CALL, OpCode::CPUI_BRANCH, Some(callee), false, false, None),
        (OpCode::CPUI_CALLIND, OpCode::CPUI_CBRANCH, None, true, false, None),
        (OpCode::CPUI_CALL, OpCode::CPUI_CBRANCH, Some(callee), false, true, Some(false)),
        (OpCode::CPUI_CALL, OpCode::CPUI_CBRANCH, Some(callee), false, true, Some(true)),
    ] {
        let mut ops = vec![
            RawOp { opcode: call, in0: direct_callee.and_then(target) },
            RawOp { opcode: jump, in0: target(BASE + 8) },
        ];
        match relative_skip {
            Some(false) => ops.swap(0, 1),
            Some(true) => ops.insert(0, RawOp {
                opcode: OpCode::CPUI_CBRANCH,
                in0: Some(VarnodeData {
                    space: Some(Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT))),
                    offset: 2,
                    size: 4,
                }),
            }),
            None => {}
        }
        if terminal {
            ops.push(RawOp { opcode: OpCode::CPUI_RETURN, in0: None });
        }
        let c = crate::listing::classify::classify(&ops, BASE, 4);
        let probe = Rc::new(ProbedInsn {
            len: 4, encoded_len: 4, kind: c.flow.kind, is_call: c.flow.is_call,
            is_terminal: c.flow.is_terminal, fall_through: c.fall_through,
            post_call_branches: kuna_callresume::candidate(c.flow, c.fall_through, !c.branches().is_empty())
                && kuna_callresume::all_branches_after_call(&ops),
            call_count: c.calls().len(), flows: c.flows.clone(), mnemonic: Rc::from("CALL"),
            operands: String::new(), reusable: None,
        });
        let call_listing = Listing::from_insns_for_test(vec![Insn {
            addr: BASE, len: 4, flow: c.flow, fall_through: c.fall_through,
            call_count: c.calls().len() as u32, flows: c.flows,
            mnemonic: Default::default(), operands: String::new(), pcode: None,
        }], false);
        let called: BTreeSet<_> = direct_callee.into_iter().collect();
        assert_eq!(kuna_framecalls::independently_called(&call_listing, [BASE], &BTreeMap::new()), called);
        let prefixes = BTreeMap::from([(BASE, Rc::clone(&probe))]);
        assert_eq!(kuna_framecalls::independently_called(&listing, [BASE], &prefixes), called);

        let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
        decoder.cache.insert(BASE, Some(probe));
        let expected = BTreeSet::from([BASE, BASE + 8, BASE + 12])
            .into_iter().chain(has_fall.then_some(BASE + 4)).collect();
        assert_eq!(
            check_valid_subroutine_strict(&mut decoder, &listing, BASE, BASE, gap_end),
            Some(expected),
        );
    }
}

#[test]
fn retiring_and_span_scanning_preserve_entries_and_first_decode_order() {
    for kind in [
        "leaf", "call", "backward", "forward", "sparse", "loop", "escape",
    ] {
        for strict in [false, true] {
            for corroborate in [false, true] {
                let (old, old_space, old_listing) = hidden_fixture(kind);
                let (new, new_space, new_listing) = hidden_fixture(kind);
                let mut reference = GapDecoder::new(&old, old_space, old_listing.exec_ranges());
                let mut candidate = GapDecoder::new(&new, new_space, new_listing.exec_ranges());
                let want = legacy_walk(&old_listing, &mut reference, strict, corroborate);
                let got = run_aif_with_decoder(&new_listing, &mut candidate, strict, corroborate, None);
                assert_eq!(
                    got, want,
                    "{kind}, strict={strict}, corroborate={corroborate}"
                );
                let accepted = matches!(kind, "call" | "backward")
                    || (!corroborate && matches!(kind, "leaf" | "forward" | "sparse"));
                assert_eq!(got.contains(&(BASE + 0x400)), accepted, "{kind}");
                assert_eq!(candidate.decoded_addresses,reference.decoded_addresses,
                    "first-decode order changed: {kind}, strict={strict}, corroborate={corroborate}");
                assert!(candidate.peak_cache_len < reference.peak_cache_len / 2);
            }
        }
    }
}

#[test]
fn retirement_keeps_future_successes_and_failures_under_changed_context() {
    let (engine, space, listing) = padding_fixture(4096, 20);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    let future = BASE + 0x400;
    let first = decoder.probe(future).unwrap();
    assert!(decoder.probe(BASE + 0x2000).is_none());
    engine.with_context_db_mut(|db| db.set_variable_default(b"TMode", 1).unwrap());
    decoder.retire_before(future);
    let cached = decoder.probe(future).unwrap();
    assert!(Rc::ptr_eq(&first, &cached));
    assert!(decoder.probe(BASE + 0x2000).is_none());
    assert_eq!(decoder.decoded_addresses, vec![future, BASE + 0x2000]);
    decoder.retire_before(future + 1);
    assert!(!decoder.cache.contains_key(&future));
    assert!(decoder.cache.contains_key(&(BASE + 0x2000)));
}

#[test]
fn validation_instruction_limit_is_unchanged() {
    for count in [MAX_FOLLOW_INSNS, MAX_FOLLOW_INSNS + 1] {
        let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(count);
        bytes[(count - 1) * 4..].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
        let (engine, space) = arm(bytes);
        let end = BASE + (count * 4) as u64;
        let listing =
            Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
        for strict in [false, true] {
            let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
            let body =
                check_valid_subroutine_with_policy(&mut decoder, &listing, BASE, BASE, end, strict, None);
            assert_eq!(body.is_some(), count == MAX_FOLLOW_INSNS);
            assert_eq!(decoder.decoded_addresses.len(), MAX_FOLLOW_INSNS);
        }
    }
}

#[test]
fn overflowing_fingerprint_end_is_rejected() {
    let (engine, space) = arm(Vec::new());
    let ranges = [(u64::MAX - 7, u64::MAX)];
    let mut decoder = GapDecoder::new(&engine, space, &ranges);
    assert!(decoder.fingerprint(u64::MAX - 7).is_none());
    assert_eq!(decoder.decoded_addresses, vec![u64::MAX - 7, u64::MAX - 3]);
}

#[test]
fn overlapping_linear_prefixes_preserve_validation_and_decode_order() {
    for backward in [false, true] {
        let count = 5000;
        let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(count);
        let tail = if backward {
            0xeafffffcu32.to_le_bytes()
        } else {
            [0x1e, 0xff, 0x2f, 0xe1]
        };
        bytes[(count - 1) * 4..].copy_from_slice(&tail);
        let (old, old_space) = arm(bytes.clone());
        let (new, new_space) = arm(bytes);
        let end = BASE + (count * 4) as u64;
        let listing =
            Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
        for strict in [false, true] {
            let mut reference = GapDecoder::new(&old, Rc::clone(&old_space), listing.exec_ranges());
            let mut candidate = GapDecoder::new(&new, Rc::clone(&new_space), listing.exec_ranges());
            for i in (0..200).chain([1002, 1003, 4000, 4500]) {
                let entry = BASE + i * 4;
                reference.linear_run = None;
                candidate.retire_before(entry);
                let want = check_valid_subroutine_with_policy(
                    &mut reference,
                    &listing,
                    entry,
                    entry,
                    end,
                    strict,
                    None,
                );
                let got = check_valid_subroutine_with_policy(
                    &mut candidate,
                    &listing,
                    entry,
                    entry,
                    end,
                    strict,
                    None,
                );
                assert_eq!(got, want, "entry {i}, backward={backward}, strict={strict}");
                assert_eq!(got.is_some(), !backward && i >= 1002);
            }
            assert_eq!(candidate.decoded_addresses, reference.decoded_addresses);
            assert!(
                candidate.validation_steps < reference.validation_steps / 100,
                "{} versus {} visits",
                candidate.validation_steps,
                reference.validation_steps
            );
        }
    }
}

#[test]
fn cached_prefix_replays_deferred_branches_and_call_information() {
    for kind in ["forward", "backward", "call"] {
        let count = 5000;
        let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(count);
        for i in (0..count - 1).step_by(32) {
            let target = if kind == "forward" { count - 1 } else { 4 };
            let displacement = (target as i32 - i as i32 - 2) as u32 & 0x00ff_ffff;
            let opcode = if kind == "call" {
                0xeb00_0000
            } else {
                0x1a00_0000
            };
            bytes[i * 4..i * 4 + 4].copy_from_slice(&(opcode | displacement).to_le_bytes());
        }
        bytes[(count - 1) * 4..].copy_from_slice(&[0x1e, 0xff, 0x2f, 0xe1]);
        let (old, old_space) = arm(bytes.clone());
        let (new, new_space) = arm(bytes);
        let end = BASE + (count * 4) as u64;
        let listing =
            Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
        for strict in [false, true] {
            let mut reference = GapDecoder::new(&old, Rc::clone(&old_space), listing.exec_ranges());
            let mut candidate = GapDecoder::new(&new, Rc::clone(&new_space), listing.exec_ranges());
            for i in (0..100).chain([1002, 1003, 4000, 4500]) {
                let entry = BASE + i * 4;
                reference.linear_run = None;
                candidate.retire_before(entry);
                let want = check_valid_subroutine_with_policy(
                    &mut reference,
                    &listing,
                    entry,
                    entry,
                    end,
                    strict,
                    None,
                );
                let got = check_valid_subroutine_with_policy(
                    &mut candidate,
                    &listing,
                    entry,
                    entry,
                    end,
                    strict,
                    None,
                );
                assert_eq!(got, want, "{kind}, entry {i}, strict={strict}");
                if i == 0 {
                    assert_eq!(got.is_some(), kind == "call" && !strict);
                }
            }
            assert_eq!(candidate.decoded_addresses, reference.decoded_addresses);
            assert!(candidate.validation_steps < reference.validation_steps / 30);
        }
    }
}

#[test]
fn unchanged_frame_evidence_does_not_decode_or_validate_the_gap_again() {
    let (engine, space, listing) = hidden_fixture("call");
    let root = BASE + 0x404;
    let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
    let body = check_valid_subroutine_strict(&mut decoder, &listing, root, root, u64::MAX).unwrap();
    let mut frames = ArmFrames::default();
    let spans = body
        .into_iter()
        .map(|at| (at, decoder.probe(at).unwrap().len))
        .collect();
    frames.validated(root, spans, &mut decoder);
    let roots = BTreeSet::from([root]);
    let replacements = frames.reconcile(&listing, &listing, &mut decoder, &roots, &[], frame_policy());
    assert_eq!(replacements, BTreeMap::from([(root, BASE + 0x400)]));
    assert!(!decoder.decoded_addresses.is_empty());

    let mut repeated = GapDecoder::new(&engine, space, listing.exec_ranges());
    assert_eq!(
        frames.reconcile(&listing, &listing, &mut repeated, &roots, &[], frame_policy()),
        replacements
    );
    assert!(
        repeated.decoded_addresses.is_empty(),
        "unchanged evidence rescanned the gap"
    );
    assert_eq!(
        repeated.validation_steps, 0,
        "unchanged evidence revalidated frame bodies"
    );
}

#[test]
fn expanded_fingerprints_reuse_only_context_neutral_frame_instructions() {
    let (engine, space, listing) = hidden_fixture("call");
    let root = BASE + 0x404;
    let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
    decoder.full_capture = Some(Default::default());
    let body = check_valid_subroutine_strict(&mut decoder, &listing, root, root, u64::MAX).unwrap();
    let reusable: BTreeSet<_> = body
        .iter()
        .copied()
        .filter(|&at| decoder.probe(at).unwrap().reusable.is_some())
        .collect();
    assert!(
        !reusable.is_empty(),
        "the fixture must exercise certified reuse"
    );
    let spans = body
        .iter()
        .map(|&at| (at, decoder.probe(at).unwrap().len))
        .collect();
    let mut frames = ArmFrames::default();
    frames.validated(root, spans, &mut decoder);
    let unrelated = Listing::from_model_for_test(
        listing
            .instructions()
            .map(|(_, insn)| {
                let mut insn = insn.clone();
                insn.mnemonic = "unrelated".into();
                insn
            })
            .collect(),
        listing.functions().map(|(_, func)| func.clone()).collect(),
        Vec::new(),
        listing.exec_ranges().to_vec(),
    );
    let roots = BTreeSet::from([root]);
    assert!(frames
        .reconcile(&listing, &unrelated, &mut decoder, &roots, &[], frame_policy())
        .is_empty());
    let mut expanded = GapDecoder::new(&engine, space, listing.exec_ranges());
    assert_eq!(
        frames.reconcile(&listing, &listing, &mut expanded, &roots, &[], frame_policy()),
        BTreeMap::from([(root, BASE + 0x400)])
    );
    assert!(
        expanded
            .decoded_addresses
            .iter()
            .all(|at| !reusable.contains(at)),
        "corpus growth redecoded a validated frame body"
    );
}

fn frame_policy() -> GapWalk<'static> {
    GapWalk { strict: true, corroborate: false, bracket: None, noppad: false, poolslide: None }
}

#[test]
fn reconciled_prefix_keeps_its_instruction_records_as_a_frame_root() {
    let (engine, space, listing) = hidden_fixture("call");
    let root = BASE + 0x404;
    let prefix = BASE + 0x400;
    let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
    decoder.full_capture = Some(Default::default());
    let body = check_valid_subroutine_strict(&mut decoder, &listing, root, root, u64::MAX).unwrap();
    let spans = body.into_iter().map(|at| (at, decoder.probe(at).unwrap().len)).collect();
    let mut frames = ArmFrames::default();
    frames.validated(root, spans, &mut decoder);
    assert_eq!(
        frames.reconcile(&listing, &listing, &mut decoder, &BTreeSet::from([root]), &[], frame_policy()),
        BTreeMap::from([(root, prefix)]),
    );

    let mut rebuilt = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
    assert!(frames.reconcile(&listing, &listing, &mut rebuilt, &BTreeSet::from([prefix]), &[], frame_policy()).is_empty());
    assert_eq!(
        frames.replay(prefix, &engine, &space, &mut Default::default()),
        Some(4),
        "a retained body span must retain its validated decode",
    );
}

#[test]
fn a_rescan_through_the_shared_memo_decodes_nothing_again() {
    let (engine, space, listing) = hidden_fixture("call");
    let root = BASE + 0x404;
    let memo = Rc::new(crate::listing::kuna_decodememo::DecodeMemo::new(listing.exec_ranges()));
    let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
    decoder.share(Some(&memo));
    let body = check_valid_subroutine_strict(&mut decoder, &listing, root, root, u64::MAX).unwrap();
    let spans = body.into_iter().map(|at| (at, decoder.probe(at).unwrap().len)).collect();
    let mut frames = ArmFrames::sharing(&memo);
    frames.validated(root, spans, &mut decoder);
    let roots = BTreeSet::from([root]);
    let replacements = frames.reconcile(&listing, &listing, &mut decoder, &roots, &[], frame_policy());
    assert_eq!(replacements, BTreeMap::from([(root, BASE + 0x400)]));
    assert!(!decoder.decoded_addresses.is_empty());

    let mut fresh = ArmFrames::sharing(&memo);
    let mut repeated = GapDecoder::new(&engine, space, listing.exec_ranges());
    assert_eq!(fresh.reconcile(&listing, &listing, &mut repeated, &roots, &[], frame_policy()), replacements);
    assert!(repeated.decoded_addresses.is_empty(), "a rescan decoded {:x?} again", repeated.decoded_addresses);
}

fn slot_listing(
    file: &object::File, bytes: &[u8], sla: &[u8], stride: Option<core::num::NonZeroU32>,
) -> (kuna_decomp::architecture::Architecture, Rc<AddrSpace>, Listing) {
    use crate::loadimage_object::ObjectLoadImage;
    use kuna_decomp::architecture::Architecture;
    use object::Object;
    let mut loader = ObjectLoadImage::from_bytes_silent("slots", bytes).unwrap();
    let mut engine = Sleigh::new(Box::new(Bytes(Vec::new())), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(sla).unwrap();
    for (name, value) in [("addrsize", 2), ("opsize", 1), ("longMode", 1)] {
        engine.set_context_default(name, value);
    }
    engine.translate_base_mut().section_instruction_stride = stride;
    let space = Rc::clone(engine.base().manager().get_default_code_space().unwrap());
    loader.attach_to_space(Rc::clone(&space));
    engine.set_loader(Box::new(loader));
    let arch = Architecture::new("x86:LE:64:default:gcc", engine);
    let listing = Listing::build_without_image(file, &arch, arch.translate(), &[file.entry()]);
    assert!(listing.is_instruction_start(0x406023) && listing.is_instruction_start(0x407024));
    (arch, space, listing)
}

/// Replace the long padding section of the trained ELF with equal-size pairs
/// and an aligned RET. Keep the section origin and the training functions.
fn slot_pair_fixture(pair: [u8; 12], align_budget_boundary: bool) -> (kuna_decomp::architecture::Architecture, Rc<AddrSpace>, Listing, u64) {
    use object::{Object, ObjectSection};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut bytes = std::fs::read(root.join("tests/fixtures/aif_slot_edges_x86_64")).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let section = file.section_by_name(".long_padding").unwrap();
    let (offset, size) = section.file_range().unwrap();
    let length = (size - 7) as usize;
    let ret = section.address() + length as u64;
    let data = &mut bytes[offset as usize..][..size as usize];
    assert_eq!(length % pair.len(), 0);
    for chunk in data[..length].chunks_exact_mut(pair.len()) {
        chunk.copy_from_slice(&pair);
    }
    if align_budget_boundary {
        // Make both the last reachable start and its immediate predecessor
        // land on the grid. The rest of the run alternates instruction lengths.
        let boundary = length - 6 * MAX_FOLLOW_INSNS;
        for nop in data[boundary..boundary + 24].chunks_exact_mut(6) {
            nop.copy_from_slice(&[0x66, 0x0f, 0x1f, 0x44, 0, 0]);
        }
    }
    data[length..].rotate_left(1); // Move the final one-byte NOP behind the RET.
    let file = object::File::parse(&*bytes).unwrap();
    let sla = std::fs::read(root.join("../../../specs/Ghidra/Processors/x86/data/languages/x86-64.sla")).unwrap();
    let (arch, space, listing) = slot_listing(&file, &bytes, &sla, core::num::NonZeroU32::new(6));
    (arch, space, listing, ret)
}

#[test]
fn oversized_slot_starts_skip_body_validation() {
    // Both MOV/ADD pairs match the trained 12-byte fingerprint.
    let oversized = [0x2e, 0x36, 0xb8, 40, 0, 0, 0, 0x05, 2, 0, 0, 0];
    let fitting = [0x2e, 0xb8, 40, 0, 0, 0, 0x81, 0xc0, 2, 0, 0, 0];
    for pair in [oversized, fitting] {
        let (arch, space, listing, ret) = slot_pair_fixture(pair, false);
        for count in [100, 1990] {
            let start = ret - 12 * count;
            let windows = [(start, ret + 6)];
            for noppad in [true, false] {
                let mut decoder = GapDecoder::new(arch.translate(), Rc::clone(&space), &windows);
                let policy = GapWalk { strict: true, corroborate: false, bracket: None, noppad, poolslide: None };
                let entries = aif_candidates(&listing, &listing, &mut decoder, policy, &BTreeMap::new(), None, None);
                if pair == oversized {
                    assert!(entries.is_empty());
                    assert_eq!(decoder.validation_steps, 0, "{count} oversized candidates, padding={noppad}");
                } else {
                    assert_eq!(entries, [start]);
                    assert!(decoder.validation_steps > 0);
                }
            }
        }
    }
}

#[test]
fn mixed_padding_spends_one_walk_within_the_budget() {
    let nops = [0x0f, 0x1f, 0x44, 0, 0, 0x66, 0x66, 0x0f, 0x1f, 0x44, 0, 0];
    let (arch, space, listing, ret) = slot_pair_fixture(nops, true);
    for count in [3998, 3999, 4000, 4002, 6000, 7998, 8000, 8500] {
        let windows = [(ret - 6 * count, ret + 6)];
        let mut decoder = GapDecoder::new(arch.translate(), Rc::clone(&space), &windows);
        let policy = GapWalk { strict: true, corroborate: false, bracket: None, noppad: true, poolslide: None };
        let entries = aif_candidates(&listing, &listing, &mut decoder, policy, &BTreeMap::new(), None, None);
        assert_eq!(entries, [ret], "{count} padding instructions");
        // The RET itself needs one visit. No earlier suffix can reach it.
        assert_eq!(decoder.validation_steps, (count as usize + 1).min(MAX_FOLLOW_INSNS), "{count} padding instructions");
    }
}

#[test]
fn mixed_padding_before_a_trap_does_not_revalidate_each_suffix() {
    use object::{Object, ObjectSection};
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(root.join("tests/fixtures/aif_slot_edges_x86_64")).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let sla = std::fs::read(root.join("../../../specs/Ghidra/Processors/x86/data/languages/x86-64.sla")).unwrap();
    let (arch, space, listing) = slot_listing(&file, &bytes, &sla, None);
    let section = file.section_by_name(".mixed_padding").unwrap();
    let end = section.address() + section.size();
    let ret = end - 6;
    for pairs in [100, 1000, 1990] {
        // The trap is followed by two more NOPs that *can* reach the RET.
        let windows = [(ret - 18 - 12 * pairs, end)];
        let mut decoder = GapDecoder::new(arch.translate(), Rc::clone(&space), &windows);
        let policy = GapWalk { strict: false, corroborate: false, bracket: None, noppad: true, poolslide: None };
        let entries = aif_candidates(&listing, &listing, &mut decoder, policy, &BTreeMap::new(), None, None);
        assert_eq!(entries, [ret]);
        assert!(decoder.validation_steps <= 12 * pairs as usize, "{pairs} pairs took {} visits", decoder.validation_steps);
    }
}

#[test]
fn invalid_padding_suffixes_do_not_validate_bodies() {
    use object::{Object, ObjectSection};

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut bytes = std::fs::read(root.join("tests/fixtures/aif_slot_edges_x86_64")).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let padding = file.section_by_name(".long_padding").unwrap();
    let end = padding.address() + padding.size();
    let ret = end - 7; // The fixture ends with a one-byte NOP and a six-byte RET.
    let (offset, size) = padding.file_range().unwrap();
    let tail = (offset + size - 7) as usize;
    let sla = std::fs::read(root.join("../../../specs/Ghidra/Processors/x86/data/languages/x86-64.sla")).unwrap();
    for aligned in [false, true] {
        if aligned {
            bytes[tail..tail + 7].rotate_left(1); // Move only that NOP behind the RET.
        }
        let file = object::File::parse(&*bytes).unwrap();
        let (arch, space, listing) = slot_listing(&file, &bytes, &sla, core::num::NonZeroU32::new(6));
        for count in [256, 8500] {
            let windows = [(ret - 6 * count, end)];
            let mut decoder = GapDecoder::new(arch.translate(), Rc::clone(&space), &windows);
            let policy = GapWalk { strict: true, corroborate: false, bracket: None, noppad: true, poolslide: None };
            let entries = aif_candidates(&listing, &listing, &mut decoder, policy, &BTreeMap::new(), None, None);
            if aligned {
                assert_eq!(entries, [ret], "{count} padding instructions");
                assert!(decoder.validation_steps > 0);
            } else {
                assert!(entries.is_empty(), "unexpected entries after {count} NOPs: {entries:x?}");
                assert_eq!(decoder.validation_steps, 0, "off-grid run of {count} NOPs");
            }
        }
    }
}

#[test]
fn required_entry_must_be_a_reached_instruction_start() {
    let mut bytes = [0x00, 0xf0, 0x20, 0xe3].repeat(8); // eight ARM NOPs
    let ret = BASE + bytes.len() as u64;
    bytes.extend([0x1e, 0xff, 0x2f, 0xe1].repeat(2));
    let end = BASE + bytes.len() as u64;
    let (engine, space) = arm(bytes);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());

    // Prime the straight-line cache, then require starts in the cached NOPs and at the RET.
    assert!(check_valid_subroutine(&mut decoder, &listing, BASE, BASE, end).is_some());
    for (required, reached) in [(BASE + 4, true), (ret, true), (BASE + 5, false), (ret + 4, false)] {
        let body = check_valid_subroutine_with_policy(&mut decoder, &listing, BASE, BASE, end, false, Some(required));
        assert_eq!(body.is_some(), reached, "required address {required:#x}");
    }
}

/// Twenty functions open with two NOPs, so the fill in front of a decoded block
/// shares their fingerprint and falls into it. PowerPC's fill ends in the
/// group-ending `ori r2,r2,0`. Fill in front of a block that the function in front of
/// it reaches, directly or through a loop test behind the block, is not probed. Fill in
/// front of a block that only another function jumps to is, even when the block loops
/// to itself, since that may be a function that opens with `nop`s.
#[test]
fn padding_in_front_of_decoded_code_is_not_a_function() {
    let arm = [0xe320_f000, 0xe320_f000, 0xe3a0_0007, 0xe12f_ff1e, 0xea00_0002, 0xeaff_fffc, 0x1aff_fffd, 0xeaff_fffb, 0xea00_0003];
    let ppc = [0x6000_0000, 0x6042_0000, 0x3860_0007, 0x4e80_0020, 0x4800_0010, 0x4bff_fff8, 0x4082_fffc, 0x4bff_fff4, 0x4800_0014];
    let targets: [(&str, &[(&str, u32)], bool, [u32; 9]); 3] = [
        ("ARM/data/languages/ARM7_le.sla", &[("TMode", 0), ("LRset", 0)], false, arm),
        ("PowerPC/data/languages/ppc_64_be.sla", &[], true, ppc),
        ("PowerPC/data/languages/ppc_64_le.sla", &[], false, ppc),
    ];
    let branch = BASE + 16 * 20;
    for (spec, context, big, [nop, fill_end, mov, ret, skip, back, loop_back, far_back, skip_to_test]) in targets {
        let own = (vec![skip, nop, nop, fill_end, mov, ret], vec![branch], vec![branch, branch + 16, branch + 20],
            vec![(branch, branch + 16)]);
        let around = (vec![skip_to_test, nop, nop, fill_end, mov, loop_back, ret], vec![branch],
            vec![branch, branch + 16, branch + 20, branch + 24], vec![(branch, branch + 20), (branch + 20, branch + 16)]);
        let other = (vec![ret, nop, nop, fill_end, mov, ret, back], vec![branch, branch + 24],
            vec![branch, branch + 16, branch + 20, branch + 24], vec![(branch + 24, branch + 16)]);
        let looping = (vec![ret, nop, nop, fill_end, mov, loop_back, ret, far_back], vec![branch, branch + 28],
            vec![branch, branch + 16, branch + 20, branch + 24, branch + 28], vec![(branch + 20, branch + 16), (branch + 28, branch + 16)]);
        let cases = [("own", own), ("around", around), ("other", other), ("looping", looping)];
        for (case, (tail, extra_entries, tail_insns, jumps)) in cases {
            let words: Vec<u32> = [nop, nop, mov, ret].repeat(20).into_iter().chain(tail).collect();
            let bytes = words.iter().flat_map(|w| if big { w.to_be_bytes() } else { w.to_le_bytes() }).collect::<Vec<u8>>();
            let end = BASE + bytes.len() as u64;
            let (engine, space) = sleigh(spec, bytes, context);
            let leaves: Vec<u64> = (0..20).map(|i| BASE + 16 * i).collect();
            let insns = leaves
                .iter()
                .flat_map(|&at| [at, at + 4, at + 8, at + 12])
                .chain(tail_insns)
                .map(|addr| {
                    let decoded = decode_one(&engine, addr, &space, true, false).unwrap();
                    let c = crate::listing::classify::classify(&decoded.ops, addr, decoded.len);
                    Insn {
                        addr,
                        len: decoded.len,
                        call_count: c.calls().len() as u32,
                        fall_through: c.fall_through,
                        flow: c.flow,
                        flows: c.flows,
                        mnemonic: decoded.mnemonic.into(),
                        operands: decoded.operands,
                        pcode: None,
                    }
                })
                .collect();
            let funcs = leaves
                .into_iter()
                .chain(extra_entries)
                .map(|entry| DiscoveredFunction { entry, name: None, from_symbol: true, has_no_return: false, call_fixup: None })
                .collect();
            let jumps = jumps.into_iter()
                .map(|(from, to)| crate::listing::Reference { from, to, kind: crate::listing::RefKind::Code, op_index: None })
                .collect();
            let listing = Listing::from_model_for_test(insns, funcs, Vec::new(), vec![(BASE, end)]).with_refs_for_test(jumps);
            assert!(listing.is_instruction_start(branch + 16) && listing.function_at(branch + 16).is_none(), "{spec}");
            for noppad in [false, true] {
                let mut decoder = GapDecoder::new(&engine, Rc::clone(&space), listing.exec_ranges());
                let policy = GapWalk { strict: true, corroborate: false, bracket: None, noppad, poolslide: None };
                let found = aif_candidates(&listing, &listing, &mut decoder, policy, &BTreeMap::new(), None, None);
                let expected: &[u64] = if noppad && matches!(case, "own" | "around") { &[] } else { &[branch + 4] };
                assert_eq!(found, expected, "{spec}, {case} jump, padding classifier {}", if noppad { "on" } else { "off" });
            }
        }
    }
}

fn x86_64(bytes: Vec<u8>) -> (Sleigh, Rc<AddrSpace>) {
    sleigh("x86/data/languages/x86-64.sla", bytes, &[("addrsize", 2), ("opsize", 1), ("longMode", 1)])
}

/// The padding and prologue in front of a stripped static musl `pthread_create`:
/// three `nopw cs:[rax+rax]`, a `nop`, then `push r15; pxor xmm0,xmm0;
/// mov eax,0x26; push r14; push r13; ret`.
fn pthread_create_hole() -> Vec<u8> {
    let mut bytes = [0x66, 0x2e, 0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0].repeat(3);
    bytes.push(0x90);
    bytes.extend([0x41, 0x57, 0x66, 0x0f, 0xef, 0xc0, 0xb8, 0x26, 0, 0, 0, 0x41, 0x56, 0x41, 0x55, 0xc3]);
    bytes
}

#[test]
fn linear_decode_refuses_an_entry_inside_an_instruction() {
    let bytes = pthread_create_hole();
    let end = BASE + bytes.len() as u64;
    let (engine, space) = x86_64(bytes);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    let mut chain = kuna_aiflinear::LinearDecode::default();
    chain.restart(BASE);
    // `push r14` is at +0x2a: its second byte opens `push rsi; push r13`.
    for (offset, inside) in [(0x1f, false), (0x20, true), (0x2a, false), (0x2b, true), (0x2c, false)] {
        assert_eq!(chain.splits(&mut decoder, &listing, None, BASE + offset), inside, "+{offset:#x}");
    }
    // The decode keeps its instructions past the cursor and drops those behind it.
    chain.reach(&mut decoder, &listing, None, BASE + 0x2b);
    assert!(chain.splits(&mut decoder, &listing, None, BASE + 0x2b));
}

#[test]
fn linear_decode_refuses_nothing_past_zero_fill() {
    let mut bytes = vec![0; 3];
    bytes.extend(pthread_create_hole());
    let end = BASE + bytes.len() as u64;
    let (engine, space) = x86_64(bytes);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    let mut chain = kuna_aiflinear::LinearDecode::default();
    chain.restart(BASE);
    // Zero fill need not end on an instruction boundary: no evidence until a restart.
    assert!(!chain.splits(&mut decoder, &listing, None, BASE + 3 + 0x2b));
    chain.restart(BASE + 3);
    assert!(chain.splits(&mut decoder, &listing, None, BASE + 3 + 0x2b));
}

/// `sethi %hi(0xfffdc00),%g1; call .+8; save %sp,1,%sp; nop`: the `save` is the
/// call's delay slot, which `one_instruction` folds into the call's length.
#[test]
fn linear_decode_keeps_an_entry_in_a_delay_slot() {
    let bytes: Vec<u8> = [0x033f_fff7_u32, 0x4000_0002, 0x9de3_8001, 0x0100_0000]
        .iter()
        .flat_map(|word| word.to_be_bytes())
        .collect();
    let end = BASE + bytes.len() as u64;
    let (engine, space) = sleigh("Sparc/data/languages/SparcV9_32.sla", bytes, &[]);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    assert_eq!(decoder.probe(BASE + 4).map(|call| (call.len, call.encoded_len)), Some((8, 4)));
    let mut chain = kuna_aiflinear::LinearDecode::default();
    chain.restart(BASE);
    for (offset, inside) in [(2, true), (4, false), (6, true), (8, false), (0xa, true)] {
        assert_eq!(chain.splits(&mut decoder, &listing, None, BASE + offset), inside, "+{offset:#x}");
    }
}

/// Twenty functions and a switch function `S` at +0x140, each `push ebp; mov
/// ebp,esp; mov eax,[ebp+8]; pop ebp; ret` (i386), padded with int3; `table`
/// follows S's `ret` at +0x148, where MSVC puts a switch's jump table, and an
/// unreferenced function with the same body sits at the 16-aligned +0x150.
fn jump_table_hole(table: &[u32]) -> (Sleigh, Rc<AddrSpace>, Listing, u64) {
    let body = [0x55u8, 0x8b, 0xec, 0x8b, 0x45, 0x08, 0x5d, 0xc3];
    let mut bytes = vec![0xccu8; 0x160];
    let mut funcs = Vec::new();
    for i in 0..21 {
        bytes[i * 0x10..i * 0x10 + 8].copy_from_slice(&body);
        funcs.push(DiscoveredFunction {
            entry: BASE + (i * 0x10) as u64, name: None, from_symbol: true, has_no_return: false, call_fixup: None,
        });
    }
    for (i, word) in table.iter().enumerate() {
        bytes[0x148 + 4 * i..0x14c + 4 * i].copy_from_slice(&word.to_le_bytes());
    }
    bytes[0x150..0x158].copy_from_slice(&body);
    let (engine, space) = sleigh("x86/data/languages/x86.sla", bytes, &[("addrsize", 1), ("opsize", 1)]);
    let insns = funcs
        .iter()
        .flat_map(|f| [0, 1, 3, 6, 7].map(|off| f.entry + off))
        .map(|addr| {
            let d = decode_one(&engine, addr, &space, true, false).unwrap();
            let c = crate::listing::classify::classify(&d.ops, addr, d.len);
            Insn {
                addr, len: d.len, fall_through: c.fall_through, flow: c.flow, call_count: c.calls().len() as u32,
                flows: c.flows, mnemonic: d.mnemonic.into(), operands: d.operands, pcode: None,
            }
        })
        .collect();
    let listing = Listing::from_model_for_test(insns, funcs, Vec::new(), vec![(BASE, BASE + 0x160)]);
    (engine, space, listing, BASE + 0x150)
}

/// The table's last word ends in `00`, which decodes as `add r/m8, r8` and takes
/// the next function's `55 8b` as its operand bytes, so a decode seeded at the
/// hole's first byte splits that function's first instruction.
#[test]
fn a_jump_table_at_a_hole_start_hides_no_function() {
    // 0x4012cc's low byte is `int3`, and 0x401f0f's word is `nop dword [eax+0]`:
    // padding only where the code after it starts 16-aligned.
    let tables = [
        vec![],
        vec![0x0040_1234, 0x0040_123c],
        vec![0x0040_12cc, 0x0040_123c],
        vec![0x0040_1f0f, 0x0040_123c],
    ];
    for table in tables {
        for strict in [true, false] {
            let (engine, space, listing, entry) = jump_table_hole(&table);
            let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
            let entries = run_aif_with_decoder(&listing, &mut decoder, strict, false, None);
            assert!(entries.contains(&entry), "table {table:x?}, strict {strict}: {entries:x?}");
        }
    }
}

/// A hole's first byte follows a return or a jump, so it need not be code: the
/// decode refuses inside instructions only after padding that aligns code.
#[test]
fn linear_decode_at_a_hole_refuses_only_after_padding_that_aligns_code() {
    // The hole opens at +1, so `pthread_create` starts 16-aligned, as in the gate.
    let mut bytes = vec![0xc3];
    bytes.extend(pthread_create_hole());
    let end = BASE + bytes.len() as u64;
    let (engine, space) = x86_64(bytes);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    let mut chain = kuna_aiflinear::LinearDecode::default();
    // Three `nopw cs:[rax+rax]` align `pthread_create`.
    chain.restart_at_hole(BASE + 1);
    assert!(chain.splits(&mut decoder, &listing, None, BASE + 1 + 0x2b));
    // A one-byte `nop` alone is no evidence: MSVC's `npad 1` aligns jump tables.
    chain.restart_at_hole(BASE + 1 + 0x1e);
    assert!(!chain.splits(&mut decoder, &listing, None, BASE + 1 + 0x2b));
    // After a return, the decode waits for padding again.
    let mut ret = vec![0xc3];
    ret.extend(pthread_create_hole());
    let end = BASE + ret.len() as u64;
    let (engine, space) = x86_64(ret);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    chain.restart(BASE);
    assert!(chain.splits(&mut decoder, &listing, None, BASE + 1 + 0x2b));
}

/// A table the Listing read is data, wherever it sits: here its first word,
/// `0f 1f 40 00`, is a 4-byte `nop` that ends 16-aligned, so the alignment
/// rule alone takes the second word, `3c 12 40 00`, for code, and its `00`
/// swallows the next function's `55 8b`. Named as data, the table stops the
/// decode at its first byte.
#[test]
fn linear_decode_stops_at_a_table_decoded_code_names() {
    let mut bytes = vec![0xcc; 0xc];
    bytes.extend(0x0040_1f0f_u32.to_le_bytes());
    bytes.extend(0x0040_123c_u32.to_le_bytes());
    bytes.extend([0x55, 0x8b, 0xec, 0x8b, 0x45, 0x08, 0x5d, 0xc3]);
    let end = BASE + bytes.len() as u64;
    let (engine, space) = sleigh("x86/data/languages/x86.sla", bytes, &[("addrsize", 1), ("opsize", 1)]);
    let mut listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let ranges = listing.exec_ranges().to_vec();
    let mut decoder = GapDecoder::new(&engine, space, &ranges);
    let mut chain = kuna_aiflinear::LinearDecode::default();
    chain.restart_at_hole(BASE + 0xc);
    assert!(chain.splits(&mut decoder, &listing, None, BASE + 0x14), "unnamed, the table reads as code");
    listing.set_named_data([BASE + 0xc].into());
    chain.restart_at_hole(BASE + 0xc);
    assert!(!chain.splits(&mut decoder, &listing, None, BASE + 0x14));
}

/// A literal pool is data, and the code resumes right after it: the pool's end
/// is a boundary the decode restarts at, with no padding in between.
#[test]
fn linear_decode_restarts_at_a_literal_pool_end() {
    let mut bytes = vec![0; 8];
    bytes.extend([0x41, 0x57, 0x66, 0x0f, 0xef, 0xc0, 0xb8, 0x26, 0, 0, 0, 0x41, 0x56, 0x41, 0x55, 0xc3]);
    let end = BASE + bytes.len() as u64;
    let (engine, space) = x86_64(bytes.clone());
    let (arch_engine, arch_space) = x86_64(bytes);
    let arch = kuna_decomp::architecture::Architecture::new("x86:LE:64:default:gcc", arch_engine);
    let mode = super::kuna_poolentry::DecodeMode { arch: &arch, code_space: arch_space };
    let words = super::kuna_aifpoolslide::LiteralWords::with_words(mode, [BASE, BASE + 4]);
    let listing = Listing::from_model_for_test(Vec::new(), Vec::new(), Vec::new(), vec![(BASE, end)]);
    let mut decoder = GapDecoder::new(&engine, space, listing.exec_ranges());
    let mut chain = kuna_aiflinear::LinearDecode::default();
    chain.restart_at_hole(BASE);
    // The code after the two pool words opens like `pthread_create`: `push r14`
    // at +8+0xb, whose second byte opens `push rsi; push r13`.
    assert!(chain.splits(&mut decoder, &listing, Some(&words), BASE + 8 + 0xc));
}
