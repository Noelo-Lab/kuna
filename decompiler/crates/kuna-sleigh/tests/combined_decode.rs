//! Paired decode must preserve text, p-code and context while avoiding a second
//! image read for instructions that have no context commits or delay slots.
use kuna_base::{
    address::Address,
    error::{KunaError, KunaResult},
};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit, Translate},
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

const BASE: u64 = 0x1000;
struct Bytes {
    data: Vec<u8>,
    reads: Rc<Cell<usize>>,
    fail: bool,
}
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-combined-decode"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        self.reads.set(self.reads.get() + 1);
        if self.fail {
            return Err(KunaError::data_unavail("unmapped instruction"));
        }
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(BASE)
                .and_then(|off| self.data.get(off as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

fn engine(spec: &str, bytes: &[u8], context: &[(&str, u32)]) -> (Sleigh, Rc<Cell<usize>>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors").join(spec)).unwrap();
    let reads = Rc::new(Cell::new(0));
    let image = Bytes {
        data: bytes.to_vec(),
        reads: Rc::clone(&reads),
        fail: false,
    };
    let mut engine = Sleigh::new(Box::new(image), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(&sla).unwrap();
    for &(name, value) in context {
        engine.set_context_default(name, value);
    }
    (engine, reads)
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Text(Option<(String, String)>);
impl AssemblyEmit for Text {
    fn dump(&mut self, _: &Address, mnemonic: &str, body: &str) {
        self.0 = Some((mnemonic.into(), body.into()));
    }
}
#[derive(Default, Debug, PartialEq, Eq)]
struct Ops(Vec<String>);
impl PcodeEmit for Ops {
    fn dump(&mut self, _: &Address, op: OpCode, out: Option<&VarnodeData>, vars: &[VarnodeData]) {
        let var = |v: &VarnodeData| {
            (
                v.space.as_ref().map(|s| s.get_name().to_string()),
                v.offset,
                v.size,
            )
        };
        self.0.push(format!(
            "{op:?} {:?} {:?}",
            out.map(var),
            vars.iter().map(var).collect::<Vec<_>>()
        ));
    }
}
fn addr(engine: &Sleigh, offset: u64) -> Address {
    Address::new(
        Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap()),
        BASE + offset,
    )
}

fn compare(spec: &str, bytes: &[u8], context: &[(&str, u32)], offsets: &[u64]) -> (usize, usize) {
    let (old, old_reads) = engine(spec, bytes, context);
    let (new, new_reads) = engine(spec, bytes, context);
    for &offset in offsets {
        let a = addr(&old, offset);
        let b = addr(&new, offset);
        let mut old_ops = Ops::default();
        let mut new_ops = Ops::default();
        let mut old_text = Text::default();
        let mut new_text = Text::default();
        let old_len = old
            .one_instruction(&mut old_ops, &a)
            .map_err(|e| format!("{e:?}"));
        if old_len.is_ok() {
            let _ = old.print_assembly(&mut old_text, &a);
        }
        let translate: &dyn Translate = &new;
        let new_len = translate
            .one_instruction_with_assembly(&mut new_ops, &mut new_text, &b)
            .map_err(|e| format!("{e:?}"));
        assert_eq!(new_len, old_len, "{spec} at {offset:#x}");
        assert!(
            new_len.is_ok(),
            "case must actually decode: {spec} at {offset:#x}"
        );
        assert_eq!(new_ops, old_ops, "p-code: {spec} at {offset:#x}");
        assert_eq!(new_text, old_text, "assembly: {spec} at {offset:#x}");
        for target in 0..bytes.len() as u64 {
            let old_context =
                old.with_context_db_mut(|db| db.get_context(&addr(&old, target)).to_vec());
            let new_context =
                new.with_context_db_mut(|db| db.get_context(&addr(&new, target)).to_vec());
            assert_eq!(new_context, old_context, "context at {target:#x}");
        }
    }
    (old_reads.get(), new_reads.get())
}

const HEXAGON: &str = "Hexagon/data/languages/hexagon.sla";

#[test]
fn packet_end_uses_one_external_decode_for_all_sections() {
    // { r0 = add(r1,#1); r1 = add(r0,#2) }
    let bytes = [0x20, 0x40, 1, 0xb0, 0x41, 0xc0, 0, 0xb0];
    let (sleigh, reads) = engine(HEXAGON, &bytes, &[]);
    let mut ops = Ops::default();
    sleigh.one_instruction(&mut ops, &addr(&sleigh, 0)).unwrap();
    let mut key = None;
    let before = reads.get();
    let len = sleigh
        .one_instruction_reusable(&mut ops, &mut Text::default(), &addr(&sleigh, 4), &mut key)
        .unwrap();
    assert_eq!(len, 4);
    assert_eq!(reads.get() - before, 2);
    assert!(key.is_none(), "the preceding word is not part of a local decode key");
}

#[test]
fn packet_end_requires_the_entire_referenced_word() {
    #[derive(Debug)]
    struct Gap;
    impl kuna_sleigh::loadimage::ImageBytes for Gap {
        fn fill_span(&self, _: &mut [u8], _: u64) -> usize {
            unreachable!("the decoder reads the load image")
        }
        fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
            hi <= BASE + 3 || lo >= BASE + 4
        }
    }

    let bytes = [0x20, 0x40, 1, 0xb0, 0x41, 0xc0, 0, 0xb0];
    // Retain a real packet context, then check the end against a mapping
    // that no longer covers the final byte of the first instruction.
    let (sleigh, _) = engine(HEXAGON, &bytes, &[]);
    sleigh.one_instruction(&mut Ops::default(), &addr(&sleigh, 0)).unwrap();
    let mut ops = Ops::default();
    let error = sleigh.one_instruction_checked(&mut ops, &addr(&sleigh, 4), &Gap).unwrap_err();
    assert!(matches!(error, KunaError::DataUnavail { .. }), "{error:?}");
    assert!(ops.0.is_empty());
}

/// A machine at the first of `words`, and its registers.
fn hexagon_machine(words: &[u32], inputs: &[(&str, u64)]) -> (EmulatePcodeCache, Rc<RefCell<MemoryState>>) {
    // The emulator fetches the next instruction after the last step.
    let bytes: Vec<_> = words.iter().copied().chain([0x529fc000]).flat_map(u32::to_le_bytes).collect();
    let (sleigh, _) = engine(HEXAGON, &bytes, &[]);
    let start = addr(&sleigh, 0);
    let manager = sleigh.base().manager_rc();
    let trans: Rc<dyn Translate> = Rc::new(sleigh);
    let mut state = MemoryState::new(Rc::clone(&trans));
    for name in ["ram", "register", "unique"] {
        let space = Rc::clone(manager.get_space_by_name(name).unwrap());
        state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(
            space, 8, 64, 64, None,
        ))));
    }
    for &(name, value) in inputs {
        state.set_value_by_name(name, value).unwrap();
    }
    let state = Rc::new(RefCell::new(state));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    emulator.set_execute_address(&start).unwrap();
    (emulator, state)
}

fn execute_packet(words: &[u32], inputs: &[(&str, u64)], expected: &[(&str, u64)]) -> u64 {
    let (mut emulator, state) = hexagon_machine(words, inputs);
    for (i, _) in words.iter().enumerate() {
        emulator.execute_instruction().unwrap();
        if i + 1 < words.len() {
            for &(name, value) in inputs {
                assert_eq!(state.borrow().get_value_by_name(name).unwrap(), value, "early {name}");
            }
        }
    }
    for &(name, value) in expected {
        assert_eq!(state.borrow().get_value_by_name(name).unwrap(), value, "{name}");
    }
    emulator.get_execute_address().get_offset()
}

/// Run until control passes the last word.
fn execute_loop(words: &[u32], expected: &[(&str, u64)]) {
    let (mut emulator, state) = hexagon_machine(words, &[("USR", 0), ("P3", 0)]);
    let end = BASE + 4 * words.len() as u64;
    let mut steps = 0;
    while emulator.get_execute_address().get_offset() != end {
        emulator.execute_instruction().unwrap();
        steps += 1;
        assert!(steps < 200, "the loop does not end");
    }
    for &(name, value) in expected {
        assert_eq!(state.borrow().get_value_by_name(name).unwrap(), value, "{name}");
    }
}

#[test]
fn a_shared_loop_end_repeats_the_outer_loop_when_the_inner_one_is_done() {
    // { r0 = #0; r2 = #0 } { loop1(1f,#3) }
    // 1: { r2 = add(r2,#1); loop0(2f,#2) }
    // 2: { r0 = add(r0,#1); nop }:endloop0:endloop1
    execute_loop(
        &[0x28002802, 0x6920c00b, 0x69004012, 0xb002c022, 0xb0008020, 0x7f008000, 0x7f00c000],
        &[("R0", 6), ("R2", 3), ("LC0", 1), ("LC1", 1)],
    );
    // The same with loop1(1f,#4) and loop0(2f,#1).
    execute_loop(
        &[0x28002802, 0x6920c028, 0x69004011, 0xb002c022, 0xb0008020, 0x7f008000, 0x7f00c000],
        &[("R0", 4), ("R2", 4), ("LC0", 1), ("LC1", 1)],
    );
}

#[test]
fn a_pipelined_loop_sets_all_of_p3_after_its_prologue() {
    // { r0 = #0 } { p3 = spNloop0(1f,#4) }
    // 1: { r1 = p3 } { r0 = asl(r0,#8) } { r0 = or(r0,r1); nop }:endloop0
    // { r3 = p3 }
    for (setup, passes) in [(0x69a0c028, 0x00ffffff), (0x69c0c028, 0x0000ffff), (0x69e0c028, 0x000000ff)] {
        execute_loop(
            &[0x7800c000, setup, 0x8943c001, 0x8c00c840, 0xf1208100, 0x7f00c000, 0x8943c003],
            &[("R0", passes), ("R3", 0xff)],
        );
    }
    // { loop1(3f,#1) } between the setup and the body keeps the count of loop 0.
    execute_loop(
        &[0x7800c000, 0x69c0c030, 0x6920c109, 0x8943c001, 0x8c00c840, 0xf1208100, 0x7f00c000, 0x8943c003],
        &[("R0", 0x0000ffff), ("R3", 0xff)],
    );
}

#[test]
fn a_pipelined_loop_end_keeps_what_its_packet_writes_to_p3() {
    // { r2 = #0; r4 = #0 } { p3 = spNloop0(1f,#1) } 1: { ...; r2 = add(r2,#1) }:endloop0 { r0 = p3 }
    // The compare and the end of the prologue are ANDed.
    for setup in [0x69a0c009, 0x69c0c009] {
        for (body, p3) in [
            // p3 = cmp.eq(r2,#77)
            (&[0x750289a3, 0xb002c022][..], 0),
            // p3 = cmp.eq(r2,#0)
            (&[0x75028003, 0xb002c022], 0xff),
            // p3 = cmp.eq(r2,#77); p3 = cmp.eq(r4,#0)
            (&[0x750289a3, 0x75044003, 0xb002c022], 0),
            // p3 = and(p0,p0); p0 = cmp.eq(r2,#77)
            (&[0x6b008003, 0x750249a0, 0xb002c022], 0),
        ] {
            let words = [&[0x28022804, setup], body, &[0x8943c000]].concat();
            execute_loop(&words, &[("R0", p3)]);
        }
    }
}

#[test]
fn an_extended_loop_start_is_added_to_the_packet_address() {
    // { r0 = #0 } { jump 3f }
    // 1: { r0 = add(r0,#1); nop }:endloop0
    // { jump 4f } 3: { loop0(##1b,#5) } { jump 1b } 4: { nop }
    execute_loop(
        &[
            0x7800c000, 0x5800c008, 0xb0008020, 0x7f00c000, 0x5800c008, 0x0fff7fff, 0x6900cd21, 0x59fffff6,
            0x7f00c000,
        ],
        &[("R0", 5)],
    );
}

#[test]
fn packet_call_commits_its_partner_and_links_past_the_packet() {
    // The first word supplies a mapped target for the backwards call.
    // { r0 = add(r1,#1) } { call -4; r0 = add(r1,#17) }
    let next = execute_packet(
        &[0xb001c020, 0x5bff7ffe, 0xb001c220],
        &[("R1", 5), ("LR", 0)],
        &[("R0", 22), ("LR", BASE + 12)],
    );
    assert_eq!(next, BASE);
}

#[test]
fn packet_reads_old_registers_before_committing_scalar_and_pair_results() {
    let inputs = [("R0", 10), ("R1", 30)];
    // { r0 = add(r1,#1); r1 = add(r0,#2) }
    execute_packet(&[0xb0014020, 0xb000c041], &inputs, &[("R0", 31), ("R1", 12)]);
    // { r1 = #7; r3:2 = combine(r1,r0) }
    execute_packet(&[0x780040e1, 0xf501c002], &inputs, &[("R1", 7), ("R3", 30), ("R2", 10)]);
    // { r0 = ##0x12345678; r1 = add(r0,#17) } uses an extender before
    // the middle word and commits that word from the packet end.
    execute_packet(
        &[0x01235159, 0x78004700, 0xb000c221],
        &inputs,
        &[("R0", 0x12345678), ("R1", 27)],
    );
    // Four cyclic reads with the last two adds packed into a duplex word.
    execute_packet(
        &[0xb0024021, 0xb0034022, 0x31103103],
        &[("R0", 10), ("R1", 20), ("R2", 30), ("R3", 40)],
        &[("R0", 21), ("R1", 31), ("R2", 41), ("R3", 11)],
    );
}

#[test]
fn packet_predicates_distinguish_sampled_and_forwarded_values() {
    // { p0 = cmp.eq(r0,#0); if (p0[.new]) r1 = #9 }
    for (r0, old, new) in [(0, 0, 0xff), (1, 0xff, 0)] {
        let inputs = [("R0", r0), ("R1", 42), ("P0", old)];
        for (word, guard) in [(0x7e00c121, old), (0x7e00e121, new)] {
            let value = if guard == 0 { 42 } else { 9 };
            execute_packet(&[0x75004000, word], &inputs, &[("P0", new), ("R1", value)]);
        }
    }
}

#[test]
fn plain_arm_instructions_need_one_parse_each() {
    let (old, new) = compare(
        "ARM/data/languages/ARM7_le.sla",
        &[0, 0xf0, 0x20, 0xe3, 7, 0, 0xa0, 0xe3, 1, 0, 0x80, 0xe2],
        &[("TMode", 0), ("LRset", 0)],
        &[0, 4, 8],
    );
    assert_eq!((old, new), (6, 3));
}

#[test]
fn arm_context_commits_keep_the_post_lift_assembly_parse() {
    let (old, new) = compare(
        "ARM/data/languages/ARM7_le.sla",
        &[0, 0, 0, 0xfa, 0, 0xf0, 0x20, 0xe3, 1, 0x20, 0x70, 0x47],
        &[("TMode", 0), ("LRset", 0)],
        &[0, 8],
    );
    assert!(new < old);
    assert!(
        new > 2,
        "the BLX context-writing instruction must use the fallback"
    );
}

#[test]
fn thumb_it_context_and_text_match() {
    compare(
        "ARM/data/languages/ARM7_le.sla",
        &[8, 0xbf, 1, 0x20, 0x70, 0x47],
        &[("TMode", 1), ("LRset", 0)],
        &[0, 2, 4],
    );
}

#[test]
fn decode_scope_keeps_thumb_it_state_local_and_rolls_back_failed_decodes() {
    for (spec, bytes) in [
        (
            "ARM/data/languages/ARM7_le.sla",
            [8, 0xbf, 1, 0x20, 0x70, 0x47],
        ),
        (
            "ARM/data/languages/ARM7_be.sla",
            [0xbf, 8, 0x20, 1, 0x47, 0x70],
        ),
    ] {
        let (engine, _) = engine(spec, &bytes, &[("TMode", 1), ("LRset", 0)]);
        let snapshot = || {
            engine.with_context_db_mut(|db| {
                (0..8)
                    .map(|offset| {
                        let (context, first, last) = db.get_context_bounds(&addr(&engine, offset));
                        (context.to_vec(), first, last)
                    })
                    .collect::<Vec<_>>()
            })
        };
        let before = snapshot();
        for iteration in 0..2 {
            {
                let scope = engine.decode_context_scope().unwrap();
                scope.protect_variable(b"TMode").unwrap();
                engine
                    .one_instruction(&mut Ops::default(), &addr(&engine, 0))
                    .unwrap();
                let mut conditional = Ops::default();
                engine
                    .one_instruction(&mut conditional, &addr(&engine, 2))
                    .unwrap();
                assert!(
                    conditional
                        .0
                        .iter()
                        .any(|op| op.starts_with("CPUI_CBRANCH")),
                    "{spec}/{iteration}: IT must guard the MOV: {conditional:?}"
                );
                engine
                    .one_instruction(&mut Ops::default(), &addr(&engine, 4))
                    .unwrap();
            }
            assert_eq!(snapshot(), before);
            let mut plain = Ops::default();
            engine
                .one_instruction(&mut plain, &addr(&engine, 2))
                .unwrap();
            assert!(!plain.0.iter().any(|op| op.starts_with("CPUI_CBRANCH")));
        }
        {
            let _scope = engine.decode_context_scope().unwrap();
            engine
                .one_instruction(&mut Ops::default(), &addr(&engine, 0))
                .unwrap();
            assert!(engine
                .one_instruction(&mut Ops::default(), &addr(&engine, 1))
                .is_err());
        }
        assert_eq!(snapshot(), before);
    }
}

#[test]
fn variable_length_x86_text_and_flow_match() {
    let (old, new) = compare(
        "x86/data/languages/x86-64.sla",
        &[0x48, 0x01, 0xfe, 0xb9, 0x44, 0x33, 0x22, 0x11, 0xc3],
        &[("addrsize", 2), ("opsize", 1), ("longMode", 1)],
        &[0, 3, 8],
    );
    assert_eq!((old, new), (6, 3));
}

#[test]
fn call_sweep_keeps_targets_and_does_not_affect_the_next_full_lift() {
    #[derive(Default)]
    struct Targets(Vec<u64>);
    impl PcodeEmit for Targets {
        fn only_direct_calls(&self) -> bool {
            true
        }

        fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, vars: &[VarnodeData]) {
            if op == OpCode::CPUI_CALL && !vars[0].get_addr().is_constant() {
                self.0.push(vars[0].offset);
            }
        }
    }

    // A call with restore in its slot, then a position-independent branch
    // spelled as a call. Only the former is a function-discovery seed.
    let bytes = [0x40, 0, 0, 5, 0x81, 0xe8, 0, 0, 0x40, 0, 0, 2, 1, 0, 0, 0];
    let (sparc, _) = engine("Sparc/data/languages/SparcV9_32.sla", &bytes, &[]);
    let mut calls = Targets::default();
    for offset in [0, 8] {
        assert_eq!(sparc.one_instruction(&mut calls, &addr(&sparc, offset)).unwrap(), 8);
    }
    assert_eq!(calls.0, [BASE + 20]);

    // A register add, a relative call, an indirect call, and REP MOVSB
    // with internal branches. An invalid opcode precedes the first lift.
    let bytes = [0x48, 0x01, 0xfe, 0xe8, 8, 0, 0, 0, 0xff, 0xd0, 0xf3, 0xa4, 0x06];
    let context = &[("addrsize", 2), ("opsize", 1), ("longMode", 1)];
    let (x86, _) = engine("x86/data/languages/x86-64.sla", &bytes, context);
    let (reference, _) = engine("x86/data/languages/x86-64.sla", &bytes, context);
    let mut calls = Targets::default();
    let invalid = x86.one_instruction(&mut calls, &addr(&x86, 12)).unwrap_err();
    let normal = reference.one_instruction(&mut Ops::default(), &addr(&reference, 12)).unwrap_err();
    assert_eq!(format!("{invalid:?}"), format!("{normal:?}"));
    for offset in [0, 3, 8, 10] {
        let mut full = Ops::default();
        let mut after = Ops::default();
        let length = reference.one_instruction(&mut full, &addr(&reference, offset)).unwrap();
        assert_eq!(x86.one_instruction(&mut calls, &addr(&x86, offset)).unwrap(), length);
        x86.one_instruction(&mut after, &addr(&x86, offset)).unwrap();
        assert_eq!(after, full);
    }
    assert_eq!(calls.0, [BASE + 16]);
}

#[test]
fn delay_slots_keep_the_original_length_and_assembly() {
    let (old, new) = compare(
        "Sparc/data/languages/SparcV9_32.sla",
        &[0x81, 0xc7, 0xe0, 8, 0x81, 0xe8, 0, 0],
        &[],
        &[0],
    );
    assert_eq!(old, new, "delay-slot assembly must use the fallback");
    assert!(
        old >= 3,
        "decode the instruction, its slot, and its assembly"
    );
}

#[test]
fn failed_lift_does_not_emit_assembly_or_redecode() {
    let (mut engine, reads) = engine("ARM/data/languages/ARM7_le.sla", &[], &[("TMode", 0)]);
    engine.set_loader(Box::new(Bytes {
        data: Vec::new(),
        reads: Rc::clone(&reads),
        fail: true,
    }));
    let mut text = Text::default();
    assert!(engine
        .one_instruction_with_assembly(&mut Ops::default(), &mut text, &addr(&engine, 0))
        .is_err());
    assert_eq!(text, Text::default());
    assert_eq!(reads.get(), 1);
}

#[test]
fn mips_mode_switch_and_delay_slot_keep_the_sequential_result() {
    let (old, new) = compare(
        "MIPS/data/languages/mips32be.sla",
        &[0x74, 0, 4, 2, 0, 0, 0, 0, 0xec, 0x98, 0xea, 0x12],
        &[("ISA_MODE", 0), ("RELP", 1), ("REL6", 0)],
        &[0, 8],
    );
    assert!(new < old);
    assert!(
        new >= 4,
        "JALX must retain its delay-slot and assembly parses"
    );
}

#[test]
fn repeated_relative_branches_are_resolved_at_each_address() {
    let bytes = [0, 0, 0, 0xea].repeat(16);
    compare(
        "ARM/data/languages/ARM7_le.sla",
        &bytes,
        &[("TMode", 0), ("LRset", 0)],
        &[0, 4, 8, 12],
    );
    let (engine, _) = engine(
        "ARM/data/languages/ARM7_le.sla",
        &bytes,
        &[("TMode", 0), ("LRset", 0)],
    );
    let mut first = Ops::default();
    let mut second = Ops::default();
    engine
        .one_instruction_with_assembly(&mut first, &mut Text::default(), &addr(&engine, 0))
        .unwrap();
    engine
        .one_instruction_with_assembly(&mut second, &mut Text::default(), &addr(&engine, 4))
        .unwrap();
    assert_ne!(
        first, second,
        "equal encodings have different PC-relative targets"
    );
}

#[test]
fn repeated_bytes_respect_changed_context_and_replaced_images() {
    let bytes = [0, 0xf0, 0x20, 0xe3].repeat(8);
    let (mut cached, _) = engine("ARM/data/languages/ARM7_le.sla", &bytes, &[("TMode", 0)]);
    cached
        .one_instruction_with_assembly(&mut Ops::default(), &mut Text::default(), &addr(&cached, 0))
        .unwrap();
    for mode in [1, 0] {
        cached.set_context_default("TMode", mode);
        let (fresh, _) = engine("ARM/data/languages/ARM7_le.sla", &bytes, &[("TMode", mode)]);
        let mut got = Text::default();
        let mut want = Text::default();
        let a =
            cached.one_instruction_with_assembly(&mut Ops::default(), &mut got, &addr(&cached, 0));
        let b = fresh.one_instruction(&mut Ops::default(), &addr(&fresh, 0));
        if b.is_ok() {
            let _ = fresh.print_assembly(&mut want, &addr(&fresh, 0));
        }
        assert_eq!(
            a.map_err(|e| format!("{e:?}")),
            b.map_err(|e| format!("{e:?}"))
        );
        assert_eq!(got, want);
    }
    cached.set_loader(Box::new(Bytes {
        data: [7, 0, 0xa0, 0xe3].repeat(8),
        reads: Rc::new(Cell::new(0)),
        fail: false,
    }));
    let mut got = Text::default();
    cached
        .one_instruction_with_assembly(&mut Ops::default(), &mut got, &addr(&cached, 0))
        .unwrap();
    assert!(got.0.unwrap().0.starts_with("mov"));
}

#[test]
fn reusable_lifts_require_local_reads_and_no_context_commits() {
    for (spec, bytes, context, reusable) in [
        (
            "ARM/data/languages/ARM7_le.sla",
            vec![1, 0, 0xa0, 0xe3],
            vec![("TMode", 0), ("LRset", 0)],
            true,
        ),
        (
            "ARM/data/languages/ARM7_le.sla",
            vec![0, 0, 0, 0xfa],
            vec![("TMode", 0), ("LRset", 0)],
            false,
        ),
        (
            "ARM/data/languages/ARM7_le.sla",
            vec![8, 0xbf, 1, 0x20],
            vec![("TMode", 1), ("LRset", 0)],
            false,
        ),
        (
            "Sparc/data/languages/SparcV9_32.sla",
            vec![0x81, 0xc7, 0xe0, 8, 0x81, 0xe8, 0, 0],
            vec![],
            false,
        ),
        (
            "Toy/data/languages/toy_le.sla",
            vec![0, 0x80, 1, 0],
            vec![],
            false,
        ),
    ] {
        let (old, _) = engine(spec, &bytes, &context);
        let (new, _) = engine(spec, &bytes, &context);
        let mut expected_ops = Ops::default();
        let mut expected_text = Text::default();
        let len = old
            .one_instruction_with_assembly(&mut expected_ops, &mut expected_text, &addr(&old, 0))
            .unwrap();
        let mut ops = Ops::default();
        let mut text = Text::default();
        let mut key = Some(vec![u32::MAX]);
        let actual = (&new as &dyn Translate)
            .one_instruction_reusable(&mut ops, &mut text, &addr(&new, 0), &mut key)
            .unwrap();
        assert_eq!(actual, len);
        assert_eq!(ops, expected_ops);
        assert_eq!(text, expected_text);
        assert_eq!(key.is_some(), reusable, "{spec}: {bytes:x?}");
        if let Some(key) = key {
            assert_eq!(
                key,
                new.with_context_db_mut(|db| db.get_context(&addr(&new, 0)).to_vec())
            );
        }
    }
}

#[test]
fn reuse_keys_track_effective_context_read_overrides() {
    let (engine, _) = engine(
        "ARM/data/languages/ARM7_le.sla",
        &[1, 0, 0xa0, 0xe3],
        &[("TMode", 0), ("LRset", 0)],
    );
    let at = addr(&engine, 0);
    let (word, mask) = engine.with_context_db_mut(|db| {
        let var = db.get_variable(b"TMode").unwrap();
        (var.get_word() as usize, var.get_mask() << var.get_shift())
    });
    let decode = || {
        let mut text = Text::default();
        let mut key = None;
        let len = engine.one_instruction_reusable(
            &mut Ops::default(), &mut text, &at, &mut key,
        ).unwrap();
        (len, text.0.unwrap().0, key.unwrap())
    };
    let (len, mnemonic, arm_key) = decode();
    assert_eq!((len, mnemonic.as_str()), (4, "mov"));
    assert!(engine.matches_decode_context(&at, &arm_key));

    engine.set_context_read_override(word, mask, mask);
    let (len, mnemonic, thumb_key) = decode();
    assert_eq!((len, mnemonic.as_str()), (2, "movs"));
    assert!(!engine.matches_decode_context(&at, &arm_key));
    assert_ne!(thumb_key, arm_key);
    assert!(engine.matches_decode_context(&at, &thumb_key));

    engine.with_context_db_mut(|db| db.set_variable_default(b"TMode", 1).unwrap());
    engine.set_context_read_override(word, 0, 0);
    assert!(engine.matches_decode_context(&at, &thumb_key));
    engine.set_context_read_override(word, mask, 0);
    assert!(engine.matches_decode_context(&at, &arm_key));
    assert!(!engine.matches_decode_context(&at, &thumb_key));
    assert_eq!(decode().2, arm_key);
}
