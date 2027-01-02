use std::{cell::RefCell, rc::Rc};

use crate::carmel_machine;

use kuna_base::{address::Address, error::KunaError, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    memstate::MemoryState,
    translate::Translate,
};

const NOP: u32 = 0x2bec00;

struct Machine {
    cpu: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
    code: Rc<AddrSpace>,
    data: Rc<AddrSpace>,
}

impl Machine {
    fn new(issues: &[[u32; 2]], registers: &[(&str, u64)], words: &[(u64, u64)]) -> Self {
        let bytes = issues
            .iter()
            .flatten()
            .chain(&[NOP; 12])
            .flat_map(|word| word.to_le_bytes().into_iter().take(3))
            .collect();
        let sleigh = carmel_machine::program(bytes, &[]);
        let manager = sleigh.base().manager_rc();
        let code = Rc::clone(manager.get_space_by_name("CODE").unwrap());
        let data = Rc::clone(manager.get_space_by_name("DATA").unwrap());
        let mut memory = carmel_machine::memory(&sleigh, &["unique", "register", "DATA"]);
        let trans: Rc<dyn Translate> = sleigh;
        for name in [
            "wbReadyN", "wbYoungN", "d2P0", "d2P1", "d2P2", "estNow", "estPrior", "estOlder", "lateD1",
            "lateD2", "lateDA", "lateOF",
        ] {
            memory.set_value_by_name(name, 0).unwrap();
        }
        for &(name, value) in registers {
            memory.set_value_by_name(name, value).unwrap();
        }
        let est = memory.get_value_by_name("est").unwrap();
        memory.set_value_by_name("ceNext", est).unwrap();
        for &(at, value) in words {
            memory.set_value(&data, at * 2, 2, value).unwrap();
        }
        let state = Rc::new(RefCell::new(memory));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        let cpu = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
        Machine { cpu, state, code, data }
    }

    fn enter(&mut self, issue: usize) -> Result<(), KunaError> {
        self.cpu.set_execute_address(&Address::new(Rc::clone(&self.code), issue as u64 * 6))
    }

    fn run(&mut self, issues: usize) {
        self.enter(0).unwrap();
        for _ in 0..issues {
            self.cpu.execute_instruction().unwrap();
        }
    }

    fn get(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }

    fn word(&self, at: u64) -> u64 {
        self.state.borrow().get_value(&self.data, at * 2, 2).unwrap()
    }
}

#[test]
fn every_width_round_trips_across_address_zero() {
    let issues = [
        [0x303782, NOP],      // push(a1)
        [NOP, 0x302752],      // push(gb1), right side
        [0x303438, NOP],      // push(r1, rf4)
        [0x819e99, 0xca0000], // push(x1, a1h)
        [NOP, NOP],
        [NOP, NOP],
        [0x809ac7, 0xca0000], // pop(a2h, btr2)
        [0x303140, NOP],      // pop(rm0, r4)
        [0x302656, NOP],      // pop(gb3)
        [NOP, 0x303388],      // pop(a4), right side
    ];
    // ecfg.S limits a stored long word, but not a pushed one.
    let mut cpu = Machine::new(
        &issues,
        &[
            ("a1", 0xa5_8001_1234),
            ("a2", 0x11_2222_3333),
            ("a3", 0x22_3333_4444),
            ("ecfg", 8),
            ("est", 0x0104),
            ("r1", 0x5123),
            ("rf4", 0x7654),
            ("x1", 0),
            ("sp", 0),
        ],
        &[(0xfffb, 0xa55a)],
    );
    cpu.run(6);
    assert_eq!(cpu.get("sp"), 0xfff9);
    let stack = [0, 0xffff, 0xfffe, 0xfffd, 0xfffc, 0xfffb, 0xfffa].map(|at| cpu.word(at));
    assert_eq!(stack, [0x8001, 0x1234, 0xffa5, 0x5123, 0x7654, 0, 0x8001]);
    assert_eq!(cpu.get("est"), 0x0104);
    for _ in 0..4 {
        cpu.cpu.execute_instruction().unwrap();
    }
    assert_eq!(cpu.get("sp"), 0);
    assert_eq!((cpu.get("a2"), cpu.get("btr2")), (0x11_0000_3333, 0x8001));
    assert_eq!((cpu.get("rm0"), cpu.get("r4")), (0x123, 0x7654));
    assert_eq!((cpu.get("a3"), cpu.get("a4")), (0xa5_3333_4444, 0xff_8001_1234));
    // Z1 of a2h and M2 of a4. Both sticky L bits stay.
    assert_eq!(cpu.get("est"), 0x050c);
}

#[test]
fn a_popped_bound_reaches_a_push_after_three_issues() {
    // pop(rl2); push(rl2) at distances 1, 2 and 3.
    let push = [0x302722, NOP];
    let mut cpu = Machine::new(&[[0x302622, NOP], push, push, push], &[("rl2", 0x1111), ("sp", 0x200)], &[(0x201, 0x4000)]);
    cpu.run(6);
    assert_eq!([0x201, 0x200, 0x1ff].map(|at| cpu.word(at)), [0x1111, 0x1111, 0x4000]);
    // An accumulator half and ff1 are new for the next issue: pop(a0l); push(a0l); pop(ff1); push(ff1).
    let issues = [[0x302660, NOP], [0x302760, NOP], [NOP, NOP], [0x30266c, NOP], [0x30276c, NOP]];
    let mut cpu = Machine::new(&issues, &[("a0l", 0x1111), ("ff1", 0x2222), ("sp", 0x200)], &[(0x201, 0x4000)]);
    cpu.run(2);
    assert_eq!((cpu.get("sp"), cpu.word(0x201)), (0x200, 0x4000));
    cpu.state.borrow_mut().set_value(&cpu.data, 0x201 * 2, 2, 0x5555).unwrap();
    for _ in 0..3 {
        cpu.cpu.execute_instruction().unwrap();
    }
    cpu.state.borrow_mut().set_value(&cpu.data, 0x201 * 2, 2, 0x6666).unwrap();
    for _ in 0..2 {
        cpu.cpu.execute_instruction().unwrap();
    }
    assert_eq!(cpu.word(0x201), 0x4000);
    assert_eq!((cpu.get("a0l"), cpu.get("ff1"), cpu.get("sp")), (0x4000, 0x4000, 0x200));
}

#[test]
fn sides_of_one_issue_share_ports_and_accumulators() {
    // a1h = 5 || pop(a1l): the right word fills both halves.
    let mut cpu = Machine::new(&[[0x31920a, 0x302662]], &[("a1", 0x12_3456_789a), ("sp", 0x200)], &[(0x201, 0x9655)]);
    cpu.run(1);
    assert_eq!((cpu.get("a1"), cpu.get("sp"), cpu.get("est")), (0x12_ffff_9655, 0x201, 0x400));
    // push(rm0) || a0l = r1 reads one port twice; r5 has its own.
    for (right, stored, half) in [(0x31a002, 0, 0), (0x31a00a, 0x123, 0x5555)] {
        let mut cpu = Machine::new(&[[0x302724, right]], &[("rm0", 0x123), ("r1", 0x1111), ("r5", 0x5555), ("sp", 0x200)], &[]);
        cpu.run(3);
        assert_eq!((cpu.word(0x200), cpu.get("a0l")), (stored, half));
    }
    // pop(r1, r5) || r1 = 3: the load lands behind the constant.
    let mut cpu = Machine::new(&[[0x303022, 0x310206]], &[("sp", 0x200)], &[(0x201, 0x5151), (0x202, 0x1212)]);
    cpu.run(1);
    assert_eq!((cpu.get("r1"), cpu.get("r5"), cpu.get("sp")), (0x1212, 0x5151, 0x202));
}

#[test]
fn unknown_combinations_do_not_execute() {
    let issues = [
        [0x302720, 0x31a002], // push(rl0) || a0l = r1
        [0x303400, 0x31a00a], // push(r0, r4) || a0l = r5
        [0x302652, 0x31a042], // pop(gb1) || a1l = r1
        [0x31920a, 0x302652], // a1h = 5 || pop(gb1)
        [0x809991, 0xca0000], // pop(a1h, a1l)
        [0x80a0a4, 0xca0000], // full pop(r0, r4)
        [0x302736, NOP],      // push(sp)
    ];
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

/// A full push or pop of one operand, by its operand code.
fn pushfull(push: bool, operand: u32, low: u32) -> [u32; 2] {
    [0x800000 | (operand & 0x3f) << 16 | low, 0xcb0000 | u32::from(push) << 2 | operand >> 6]
}

const PUSHFULL_START: [(&str, u64); 7] =
    [("r1", 0x100), ("rn1", 0xffff), ("sp", 0x200), ("pacfg", 0), ("est", 0x30c4), ("ecfg", 0x38), ("ccfg1", 0x3000)];

#[test]
fn pushfull_a_pushed_place_keeps_high_low_order_and_steps_its_pointer() {
    assert_eq!(pushfull(false, 0x50, 0), [0x900000, 0xcb0001]); // pop(*(long*)r0++)
    let data = [(0xfe, 0xa0fe), (0xff, 0xa0ff), (0x100, 0x8100), (0x101, 0x9101), (0x102, 0xa102), (0xffff, 0xbfff), (0, 0xc000)];
    for (operand, low, stored, next) in [
        (0x21, 0x02, vec![0xa102], 0x100),         // *(r1+2)
        (0x31, 0xfe, vec![0x8100], 0xfe),          // *(r1+=-2): the old address
        (0x38, 0xffff, vec![0xbfff], 0x100),       // *0xffff
        (0x51, 0, vec![0x9101, 0x8100], 0x102),    // *(long*)r1++
        (0x59, 0, vec![0x9101, 0x8100], 0xfe),     // *(long*)r1--
        (0x61, 0xfe, vec![0xa0ff, 0xa0fe], 0x100), // *(long*)(r1-2)
        (0x69, 0, vec![0x8100, 0xa0ff], 0x100),    // *(long*)(r1+rn1)
        (0x71, 1, vec![0x9101, 0x8100], 0x101),    // *(long*)(r1+=1)
        (0x78, 0xffff, vec![0xc000, 0xbfff], 0x100),
        (0x8f, 0x9234, vec![0x9234], 0x100),       // a literal
    ] {
        let mut cpu = Machine::new(&[pushfull(true, operand, low), [NOP, NOP], [NOP, NOP]], &PUSHFULL_START, &data);
        cpu.run(2);
        assert_eq!((cpu.word(0x200), cpu.word(0x1ff)), (0, 0), "{operand:x}");
        cpu.cpu.execute_instruction().unwrap();
        for (down, word) in stored.iter().enumerate() {
            assert_eq!(cpu.word(0x200 - down as u64), *word, "{operand:x}");
        }
        assert_eq!((cpu.get("r1"), cpu.get("sp")), (next, 0x200 - stored.len() as u64), "{operand:x}");
        assert_eq!(cpu.word(0x200 - stored.len() as u64), 0);
        // Neither FFTS nor a limit nor a flag.
        assert_eq!(cpu.get("est") & 0x4fff, 0x00c4);
    }
}

#[test]
fn pushfull_a_popped_place_wraps_and_leaves_the_stack_and_flags() {
    let stack = [(0x201, 0x9001), (0x202, 0x7002), (0x203, 0x5a5a)];
    for (operand, low, at, long, next) in [
        (0x21, 0x02, 0x102, false, 0x100),
        (0x31, 0xfe, 0x100, false, 0xfe),
        (0x38, 0xffff, 0xffff, false, 0x100),
        (0x51, 0, 0x100, true, 0x102),
        (0x59, 0, 0x100, true, 0xfe),
        (0x61, 0xfe, 0xfe, true, 0x100),
        (0x69, 0, 0xff, true, 0x100),
        (0x71, 1, 0x100, true, 0x101),
        (0x78, 0xffff, 0xffff, true, 0x100),
    ] {
        let mut cpu = Machine::new(&[pushfull(false, operand, low), [NOP, NOP], [NOP, NOP]], &PUSHFULL_START, &stack);
        cpu.run(2);
        assert_eq!(cpu.word(at), 0, "{operand:x}");
        cpu.cpu.execute_instruction().unwrap();
        let above = (at + 1) & 0xffff;
        assert_eq!((cpu.word(at), cpu.word(above)), (0x9001, if long { 0x7002 } else { 0 }), "{operand:x}");
        assert_eq!((cpu.get("r1"), cpu.get("sp")), (next, 0x201 + u64::from(long)), "{operand:x}");
        assert_eq!([0x201, 0x202, 0x203].map(|at| cpu.word(at)), [0x9001, 0x7002, 0x5a5a]);
        assert_eq!(cpu.get("est") & 0x4fff, 0x00c4);
    }
}

#[test]
fn pushfull_a_step_obeys_the_window_of_its_pointer() {
    // Regular mode: r1 wraps in 0x100-0x103.
    let start = [("r1", 0x102), ("rm0", 3), ("pacfg", 2 << 2), ("sp", 0x200)];
    let words = [(0x102, 0x1111), (0x103, 0x2222), (0x202, 0x3333), (0x201, 0x4444)];
    for push in [true, false] {
        let mut cpu = Machine::new(&[pushfull(push, 0x51, 0), [NOP, NOP], [NOP, NOP]], &start, &words);
        cpu.run(3);
        assert_eq!(cpu.get("r1"), 0x100);
        let seen = if push { [0x200, 0x1ff] } else { [0x103, 0x102] }.map(|at| cpu.word(at));
        assert_eq!(seen, if push { [0x2222, 0x1111] } else { [0x3333, 0x4444] });
    }
}

#[test]
fn pushfull_words_and_pointers_are_old_until_they_land() {
    // push(0x1234), then pop(*0x300) one, two and three issues behind.
    for (distance, expected) in [(1, 0x5555), (2, 0x1234), (3, 0x1234)] {
        let mut issues = [[NOP, NOP]; 6];
        issues[0] = pushfull(true, 0x8f, 0x1234);
        issues[distance] = pushfull(false, 0x38, 0x300);
        let mut cpu = Machine::new(&issues, &[("sp", 0x200)], &[(0x200, 0x5555)]);
        cpu.run(6);
        assert_eq!((cpu.word(0x300), cpu.get("sp")), (expected, 0x200), "distance {distance}");
    }
    // pop(r1), then push(*(long*)(r1+2)).
    for (distance, expected) in [(1, [0x12, 0x11]), (2, [0x12, 0x11]), (3, [0x22, 0x21])] {
        let mut issues = [[NOP, NOP]; 6];
        issues[0] = [0x302602, NOP];
        issues[distance] = pushfull(true, 0x61, 2);
        let mut cpu = Machine::new(
            &issues,
            &[("r1", 0x100), ("sp", 0x200)],
            &[(0x201, 0x400), (0x102, 0x11), (0x103, 0x12), (0x402, 0x21), (0x403, 0x22)],
        );
        cpu.run(6);
        assert_eq!([cpu.word(0x201), cpu.word(0x200)], expected, "distance {distance}");
        assert_eq!((cpu.get("r1"), cpu.get("sp")), (0x400, 0x1ff));
    }
}

#[test]
fn pushfull_a_popped_limit_has_five_bits_and_serves_the_next_store() {
    // pop(fftv); *0x300 = a0l; push(fftv). FFTC watches the store, not the stack.
    let issues = [pushfull(false, 0xc5, 0), [0x900300, 0xc360e2], pushfull(true, 0xc5, 0), [NOP, NOP], [NOP, NOP]];
    for (popped, limit, large) in [(0xffe1, 1, 0x4000), (0xffff, 0x1f, 0)] {
        let start = [("fftv", 0x1f), ("a0l", 0x1000), ("ecfg", 0x10), ("est", 0), ("sp", 0x200)];
        let mut cpu = Machine::new(&issues, &start, &[(0x201, popped)]);
        cpu.run(5);
        assert_eq!((cpu.get("fftv"), cpu.word(0x201), cpu.get("sp")), (limit, limit, 0x200));
        assert_eq!((cpu.get("est") & 0x4000, cpu.word(0x300)), (large, 0x1000));
    }
}

#[test]
fn pushfull_a_slot_pushes_below_the_link_and_the_gap_retires_both() {
    // call +8 {1}; its slot pushes a long. Two unfilled clocks follow.
    let mut issues = [[NOP, NOP]; 8];
    issues[0] = [0x2b2042, NOP];
    issues[1] = pushfull(true, 0x78, 0x40);
    let mut cpu = Machine::new(&issues, &[("sp", 0x200)], &[(0x40, 0x1111), (0x41, 0x2222), (0x201, 0x5a5a)]);
    cpu.run(1);
    assert_eq!(cpu.get("sp"), 0x1fc);
    let stack = [0x201, 0x200, 0x1ff, 0x1fe, 0x1fd].map(|at| cpu.word(at));
    assert_eq!(stack, [0x5a5a, 0, 4, 0x2222, 0x1111]);
}

#[test]
fn pushfull_controls_are_read_before_the_other_side_changes_them() {
    // r1 = load(a2l, reg) || push(pacfg); push(pacfg); push(intbase) on the left.
    let issues = [[0x2c0094, 0x3027d4], [NOP, 0x3027d4], [0x3027cc, NOP], [NOP, NOP], [NOP, NOP]];
    let start = [("pacfg", 0xfff0), ("intbase", 0x1abc), ("a2l", 0x7135), ("sp", 0x200), ("pstatus", 0x10)];
    let mut cpu = Machine::new(&issues, &start, &[]);
    cpu.run(5);
    assert_eq!([0x200, 0x1ff, 0x1fe].map(|at| cpu.word(at)), [0xfff0, 0xfff8, 0x1abc]);
    assert_eq!(cpu.get("sp"), 0x1fd);
}

#[test]
fn pushfull_loop_controls_count_the_pass_two_issues_early() {
    let (count, status) = (0x3027c8, 0x3027ca);
    let run = |issues: &[[u32; 2]], steps, passes, level, end| {
        let start = [("lc", passes), ("pstatus", level), ("lea", end), ("sp", 0x200)];
        let mut cpu = Machine::new(issues, &start, &[]);
        cpu.run(steps);
        [0x200, 0x1ff, 0x1fe, 0x1fd].map(|at| cpu.word(at))
    };
    let pushes = |word| [[word, NOP], [NOP, word], [word, NOP], [NOP, word], [NOP, NOP], [NOP, NOP]];
    // The block ends in the third issue, at 4. An idle level counts nothing.
    assert_eq!(run(&pushes(count), 6, 3, 0x19, 4), [3, 2, 2, 3]);
    assert_eq!(run(&pushes(count), 6, 0, 0x19, 4), [0; 4]);
    assert_eq!(run(&pushes(count), 6, 3, 0x10, 4), [3; 4]);
    assert_eq!(run(&pushes(status), 6, 2, 0x19, 4), [0x19; 4]);
    assert_eq!(run(&pushes(status), 6, 1, 0x19, 4), [0x19, 0x10, 0x10, 0x19]);
    assert_eq!(run(&pushes(status), 6, 1, 0x1a, 4), [0x1a, 0x19, 0x19, 0x1a]);
    // Two sequential words are two issues: only the second is next to the end.
    let lone = [[0x800000 | count, count], [NOP, NOP], [NOP, NOP], [NOP, NOP]];
    assert_eq!(run(&lone, 5, 3, 0x19, 2)[..2], [3, 2]);
}

#[test]
fn pushfull_unproved_forms_do_not_execute() {
    let mut issues = vec![
        [0x3027ce, NOP], // push(user_io)
        [NOP, 0x3026ce], // pop(user_io)
        [0x302642, 0x315220], // pop(est) || *r1++ = a0l
        [0x3027c0, NOP], // no operand
        [0x3027d8, NOP],
        [0x3026d2, NOP],
        [0x30274a, NOP], // push(fftv) has no narrow form
        [0x30264c, NOP],
        [0x3027c9, NOP], // ifexe push(lc)
        [0x3027c8, 0x3027ca], // two pushes
        [0x303780, 0x3027c8], // a third stored word
        pushfull(true, 0x00, 0),  // operands with a narrow form
        pushfull(true, 0x40, 0),
        pushfull(false, 0x29, 0),
        pushfull(true, 0x88, 0),
        pushfull(false, 0x8f, 0), // pop into a literal
        pushfull(true, 0xc1, 0),
        pushfull(true, 0xd4, 0),
        pushfull(true, 0xd8, 0),  // I/O
    ];
    let [low, high] = pushfull(true, 0x38, 0x40);
    issues.push([low & 0x3fffff, high]); // ifexe
    issues.push([low, high | 8]);        // reserved
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

/// One issue, the reader at `distance` behind it, and empty issues around it.
fn pushfull_apart(writer: [u32; 2], reader: [u32; 2], distance: usize) -> [[u32; 2]; 9] {
    let mut issues = [[NOP, NOP]; 9];
    issues[0] = writer;
    issues[distance] = reader;
    issues
}

#[test]
fn pushfull_a_popped_mode_reaches_a_push_and_a_step_after_four_issues() {
    for distance in 1..=5 {
        let new = distance >= 4;
        // pop(pacfg), then push(pacfg); the same for intbase, which has 13 bits.
        for (name, pop, push, old, popped, kept) in [
            ("pacfg", 0x3026d4, 0x3027d4, 0x30, 0xfff8, 0xfff8),
            ("intbase", 0x3026cc, 0x3027cc, 0x1234, 0xffff, 0x1fff),
        ] {
            let issues = pushfull_apart([NOP, pop], [push, NOP], distance);
            let mut cpu = Machine::new(&issues, &[(name, old), ("sp", 0x200)], &[(0x201, popped)]);
            cpu.run(9);
            assert_eq!(cpu.word(0x201), if new { kept } else { old }, "{name} at {distance}");
            assert_eq!((cpu.get(name), cpu.get("sp")), (kept, 0x200));
        }
        // pop(pacfg), then push(*(long*)r1++) at the end of its window.
        let issues = pushfull_apart([0x3026d4, NOP], pushfull(true, 0x51, 0), distance);
        let start = [("pacfg", 0), ("r1", 0x102), ("rm0", 3), ("sp", 0x200)];
        let mut cpu = Machine::new(&issues, &start, &[(0x201, 2 << 2)]);
        cpu.run(9);
        assert_eq!(cpu.get("r1"), if new { 0x100 } else { 0x104 }, "step at {distance}");
    }
}

#[test]
fn pushfull_transfer_clocks_age_a_popped_mode() {
    let (pop, push) = (0x3026d4, 0x3027d4);
    let start = [("pacfg", 0x30), ("sp", 0x200)];
    // goto +8 {0} || pop(pacfg): three empty clocks, so the target is the fourth issue behind.
    let mut issues = [[NOP, NOP]; 8];
    issues[0] = [0x2b0040, pop];
    issues[4] = [push, NOP];
    let mut cpu = Machine::new(&issues, &start, &[(0x201, 0xfff8)]);
    cpu.run(4);
    assert_eq!(cpu.word(0x201), 0xfff8);
    // goto +8 {2} with the pop in the last slot: one empty clock, so old, old, new.
    let mut issues = [[NOP, NOP]; 10];
    issues[0] = [0x2b0044, NOP];
    issues[2] = [pop, NOP];
    for issue in &mut issues[4..7] {
        *issue = [push, NOP];
    }
    let mut cpu = Machine::new(&issues, &start, &[(0x201, 0xfff8)]);
    cpu.run(6);
    assert_eq!([0x201, 0x200, 0x1ff].map(|at| cpu.word(at)), [0x30, 0x30, 0xfff8]);
}

#[test]
fn pushfull_a_status_word_is_pushed_from_three_issues_before() {
    let start = [("est", 0x30c4), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("ecfg", 0), ("sp", 0x200)];
    for distance in 1..=4 {
        // pop(est), then push(est). Bit 15 does not exist.
        let issues = pushfull_apart([0x302642, NOP], [0x302742, NOP], distance);
        let mut cpu = Machine::new(&issues, &start, &[(0x201, 0xd2a5)]);
        cpu.run(9);
        assert_eq!(cpu.word(0x201), if distance >= 3 { 0x52a5 } else { 0x30c4 }, "distance {distance}");
        assert_eq!(cpu.get("est"), 0x52a5);
        // a0l = 0 sets Z1.
        let issues = pushfull_apart([0x318000, NOP], [NOP, 0x302742], distance);
        let mut cpu = Machine::new(&issues, &start, &[]);
        cpu.run(9);
        assert_eq!(cpu.word(0x200), if distance >= 3 { 0x30cc } else { 0x30c4 }, "distance {distance}");
    }
}

#[test]
fn pushfull_a_popped_status_word_wins_over_its_partner() {
    let start = [("est", 0x30c4), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("ecfg", 0x10), ("fftv", 0), ("a0l", 0x4000), ("r1", 0x300), ("sp", 0x200)];
    for issue in [
        [0x318000, 0x302642], // a0l = 0 || pop(est)
        [0x302642, 0x31ab00], // pop(est) || a0h = a0l
        [0x315220, 0x302642], // *r1++ = a0l || pop(est): FFTS would be set
    ] {
        let mut cpu = Machine::new(&[issue], &start, &[(0x201, 0x3a21)]);
        cpu.run(1);
        assert_eq!((cpu.get("est"), cpu.get("sp")), (0x3a21, 0x201), "{issue:x?}");
    }
}

#[test]
fn pushfull_a_popped_condition_stops_a_step_after_six_issues() {
    // Full mode: pop(est) clears or sets ce1; ifexe(ce1) cmp(a0l, *r0++).
    let step = [0x100000, 0xc24240];
    for distance in 1..=7 {
        for (old, popped) in [(0x1000, 0), (0, 0x1000)] {
            let issues = pushfull_apart([0x302642, NOP], step, distance);
            let start = [
                ("est", old), ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("gateHistory", if old == 0 { 0xaaaa } else { 0xffff }),
                ("ecfg", 0), ("a0l", 1), ("r0", 0x300), ("sp", 0x200),
            ];
            let mut cpu = Machine::new(&issues, &start, &[(0x201, popped)]);
            cpu.run(9);
            let passes = if distance >= 6 { popped } else { old } != 0;
            assert_eq!(cpu.get("r0"), 0x300 + u64::from(passes), "distance {distance}, new {popped:x}");
        }
    }
}

const ENI: u32 = 0x2be800;
const DISI: u32 = 0x2be802;

#[test]
fn an_interrupt_mask_changes_one_bit_of_the_status_from_either_side() {
    let words = [(ENI, 0x2a), (DISI, 0x3a)];
    for (word, status) in words {
        for old in [0x2a, 0x3a] {
            for issue in [[word, NOP], [NOP, word]] {
                let start = [("pstatus", old), ("est", 0x7fff), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("lc", 7), ("sp", 0x200)];
                let mut cpu = Machine::new(&[issue], &start, &[]);
                cpu.run(1);
                let seen = ["pstatus", "interruptMask", "est", "lc", "sp"].map(|name| cpu.get(name));
                assert_eq!(seen, [status, status >> 4 & 1, 0x7fff, 7, 0x200], "{issue:x?} from {old:x}");
            }
        }
    }
    // Two sequential words are two issues.
    let mut cpu = Machine::new(&[[0x800000 | DISI, ENI]], &[("pstatus", 0)], &[]);
    cpu.run(1);
    assert_eq!((cpu.get("pstatus"), cpu.get("interruptMask")), (0x10, 1));
    let mut cpu = Machine::new(&[[0x800000 | DISI, ENI]], &[("pstatus", 0)], &[]);
    cpu.run(2);
    assert_eq!((cpu.get("pstatus"), cpu.get("interruptMask")), (0, 0));
}

#[test]
fn a_pushed_status_has_the_mask_of_the_issue_before() {
    let push = 0x3027ca; // push(pstatus)
    for (word, old, new) in [(DISI, 0x20, 0x30), (ENI, 0x30, 0x20)] {
        for issue in [[word, push], [push, word]] {
            let mut cpu = Machine::new(&[issue, [push, NOP], [NOP, NOP], [NOP, NOP]], &[("pstatus", old), ("sp", 0x200)], &[]);
            cpu.run(4);
            assert_eq!([0x200, 0x1ff].map(|at| cpu.word(at)), [old, new], "{issue:x?}");
        }
    }
}

#[test]
fn an_interrupt_mask_leaves_the_loop_level_of_its_issue_alone() {
    // Repeat a block of four issues three times; r0++ stands in the last one.
    for (first, last, start, opened, closed) in [(DISI, ENI, 0x20, 0x39, 0x20), (ENI, DISI, 0x30, 0x29, 0x30)] {
        let code = [[0x2a0320, first], [NOP, NOP], [NOP, NOP], [NOP, NOP], [0x2c3820, last], [NOP, NOP]];
        for (issues, status, steps) in [(1, opened, 0), (5, closed | 9, 1), (13, closed, 3)] {
            let mut cpu = Machine::new(&code, &[("pstatus", start), ("r0", 0x100)], &[]);
            cpu.run(issues);
            assert_eq!((cpu.get("pstatus"), cpu.get("r0")), (status, 0x100 + steps), "{first:x} {last:x} after {issues}");
        }
    }
    // A delay issue changes the mask before the target runs.
    let code = [[0x2b0042, NOP], [DISI, NOP], [ENI, NOP], [ENI, NOP], [0x3027ca, NOP], [NOP, NOP], [NOP, NOP]];
    let mut cpu = Machine::new(&code, &[("pstatus", 0), ("sp", 0x200)], &[]);
    cpu.run(4);
    assert_eq!(cpu.word(0x200), 0x10);
}

#[test]
fn one_issue_has_one_interrupt_mask_and_no_condition_for_it() {
    let mut issues = vec![[ENI | 1, NOP], [DISI | 1, NOP], [NOP, DISI | 1], [ENI | 4, NOP]];
    issues.extend([ENI, DISI].iter().flat_map(|&left| [[left, ENI], [left, DISI]]));
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

const PUSH_LSA: u32 = 0x303604;
const PUSH_LEA: u32 = 0x303606;
const POP_LSA: u32 = 0x303204;
const POP_LEA: u32 = 0x303206;

#[test]
fn loop_addresses_take_a_long_with_zeros_above() {
    let issues = [[PUSH_LSA, NOP], [NOP, PUSH_LEA], [NOP, NOP], [NOP, NOP], [POP_LSA, NOP], [NOP, POP_LEA]];
    let start = [("lsa", 0x123456), ("lea", 0xabcdee), ("sp", 0), ("est", 0x0104)];
    let mut cpu = Machine::new(&issues, &start, &[]);
    cpu.run(4);
    assert_eq!([0, 0xffff, 0xfffe, 0xfffd].map(|at| cpu.word(at)), [0x12, 0x3456, 0xab, 0xcdee]);
    assert_eq!(cpu.get("sp"), 0xfffc);
    // The pops name them in the other order.
    let mut cpu = Machine::new(&issues, &start, &[]);
    cpu.run(6);
    assert_eq!(["lsa", "lea", "sp", "est"].map(|name| cpu.get(name)), [0xabcdee, 0x123456, 0, 0x0104]);

    // Bit 0 and the bits above 24 do not exist.
    let mut cpu = Machine::new(&[[POP_LEA, NOP]], &[("lea", 2), ("sp", 0x200)], &[(0x201, 0xcdef), (0x202, 0x45ab)]);
    cpu.run(1);
    assert_eq!((cpu.get("lea"), cpu.get("sp")), (0xabcdee, 0x202));
}

#[test]
fn a_popped_loop_address_reaches_a_push_after_four_issues() {
    for (pop, push, other, name) in [(POP_LSA, PUSH_LSA, PUSH_LEA, "lsa"), (POP_LEA, PUSH_LEA, PUSH_LSA, "lea")] {
        for distance in 1..=6 {
            for pair in [[push, NOP], [NOP, push]] {
                let start = [("lsa", 0x111110), ("lea", 0x111110), ("sp", 0x200)];
                let words = [(0x201, 0x2222), (0x202, 0x22)];
                let issues = pushfull_apart([pop, NOP], pair, distance);
                let mut cpu = Machine::new(&issues, &start, &words);
                cpu.run(9);
                let want = if distance < 4 { [0x11, 0x1110] } else { [0x22, 0x2222] };
                assert_eq!([0x202, 0x201].map(|at| cpu.word(at)), want, "{name} {distance}");
                assert_eq!(cpu.get(name), 0x222222);
            }
            // The other address does not wait.
            let start = [("lsa", 0x111110), ("lea", 0x111110), ("sp", 0x200)];
            let issues = pushfull_apart([pop, NOP], [other, NOP], distance);
            let mut cpu = Machine::new(&issues, &start, &[(0x201, 0x2222), (0x202, 0x22)]);
            cpu.run(9);
            assert_eq!([0x202, 0x201].map(|at| cpu.word(at)), [0x11, 0x1110], "{name} {distance}");
        }
    }
}

#[test]
fn loop_address_pops_in_a_row_land_one_by_one() {
    let words = [(0x201, 0x1110), (0x202, 1), (0x203, 0x2220), (0x204, 2), (0x205, 0x3330), (0x206, 3)];
    for (first, want) in [(1, [9, 0x9990]), (2, [9, 0x9990]), (3, [9, 0x9990]), (4, [1, 0x1110]), (5, [2, 0x2220]), (6, [3, 0x3330])] {
        let mut issues = [[NOP, NOP]; 9];
        issues[..first.min(3)].fill([POP_LSA, NOP]);
        issues[first] = [PUSH_LSA, NOP];
        let mut cpu = Machine::new(&issues, &[("lsa", 0x99990), ("sp", 0x200)], &words);
        cpu.run(9);
        let top = 0x200 + 2 * first.min(3) as u64;
        assert_eq!([top, top - 1].map(|at| cpu.word(at)), want, "{first}");
    }
}

#[test]
fn loop_address_pops_age_in_slots_and_empty_transfer_clocks() {
    // goto +10 and its slots; the push is the first issue at the target.
    for slots in 0..=3u32 {
        for behind in 0..=slots as usize {
            let mut issues = [[NOP, NOP]; 9];
            issues[0][0] = 0x2b0000 | 10 << 3 | slots << 1;
            issues[behind][usize::from(behind == 0)] = POP_LSA;
            issues[5] = [PUSH_LSA, NOP];
            let start = [("lsa", 0x111110), ("sp", 0x200)];
            let mut cpu = Machine::new(&issues, &start, &[(0x201, 0x2222), (0x202, 0x22)]);
            cpu.run(4);
            // Four clocks from the transfer to its target, filled or not.
            let want = if 4 - behind < 4 { [0x11, 0x1110] } else { [0x22, 0x2222] };
            assert_eq!([0x202, 0x201].map(|at| cpu.word(at)), want, "{slots} {behind}");
        }
    }
}

#[test]
fn a_loop_address_pop_names_the_level_of_its_own_issue() {
    // pop both; repeat (2) block over four issues; push both behind it.
    let mut issues = [[NOP, NOP]; 12];
    issues[0] = [POP_LSA, NOP];
    issues[1] = [POP_LEA, NOP];
    issues[2] = [0x2a0220, NOP];
    issues[3] = [PUSH_LEA, NOP];
    issues[7] = [PUSH_LSA, NOP];
    issues[8] = [PUSH_LEA, NOP];
    let start = [("lsa", 0x100), ("lea", 0x300), ("lc", 7), ("pstatus", 0x19), ("sp", 0x200)];
    let words = [(0x201, 0x1110), (0x202, 1), (0x203, 0x2220), (0x204, 2)];
    let mut cpu = Machine::new(&issues, &start, &words);
    cpu.run(3 + 2 * 4 + 5);
    // Each pass pushed the end of the inner block.
    assert_eq!([0x204, 0x203, 0x202, 0x201].map(|at| cpu.word(at)), [0, 12, 0, 12]);
    assert_eq!([0x200, 0x1ff, 0x1fe, 0x1fd].map(|at| cpu.word(at)), [1, 0x1110, 2, 0x2220]);
    assert_eq!(["lc", "pstatus", "lsa", "lea"].map(|name| cpu.get(name)), [7, 0x19, 0x11110, 0x22220]);
}

#[test]
fn a_loop_address_beside_other_work() {
    // push(lsa) || a0 = (unsigned)r1, pop(lsa) || a0 = (unsigned)intbase,
    // push(lea) || disi and x1 = *r0 || push(lea) use different paths.
    for (issue, name, want) in [
        ([PUSH_LSA, 0x30a002], "a0", 0x8001),
        ([POP_LSA, 0x30a08c], "a0", 0x1234),
        ([PUSH_LEA, 0x2be802], "pstatus", 0x10),
        ([0x31a7c0, PUSH_LEA], "x1", 0x5678),
    ] {
        let start = [("r1", 0x8001), ("intbase", 0x1234), ("r0", 0x300), ("pstatus", 0), ("lsa", 0x123456), ("lea", 0x123456), ("sp", 0x200)];
        let mut cpu = Machine::new(&[issue, [NOP, NOP], [NOP, NOP]], &start, &[(0x300, 0x5678), (0x201, 2), (0x202, 0)]);
        cpu.run(3);
        assert_eq!(cpu.get(name), want, "{issue:x?}");
        if issue[0] == POP_LSA {
            assert_eq!((cpu.get("lsa"), cpu.get("sp")), (2, 0x202));
        } else {
            assert_eq!((cpu.word(0x200), cpu.word(0x1ff), cpu.get("sp")), (0x12, 0x3456, 0x1fe), "{issue:x?}");
        }
    }
}

#[test]
fn loop_address_conflicts_and_reserved_words_do_not_execute() {
    let mut issues = vec![[PUSH_LSA, PUSH_LEA], [POP_LSA, POP_LEA], [PUSH_LSA, 0x2b2032], [PUSH_LSA, 0x315220]];
    for reader in [0x30a08c, 0x30a034] { // a0 = (unsigned)intbase, a0 = (unsigned)minmax
        issues.extend([[PUSH_LSA, reader], [reader, PUSH_LEA]]);
    }
    for writer in [
        0x313740, // minmax = a0l
        0x31a7c0, // x = *r0
        0x2bc900, // goabs(a0)
        0x2a0220, // repeat (2) block
        0x2a8020, // repeat (a0l) block
        0x2be800, // eni
        0x2be802, // disi
    ] {
        issues.extend([[POP_LSA, writer], [writer, POP_LEA]]);
    }
    for word in [PUSH_LSA & !0x1e, POP_LSA & !0x1e] {
        // ifexe, and every other code of the operand.
        issues.extend((0..32).filter(|code| *code != 2 && *code != 3).map(|code| [word | code << 1, NOP]));
        issues.extend([[word | 5, NOP], [NOP, word | 7]]);
    }
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

const PUSH_LC: u32 = 0x3027c8;
const PUSH_STATUS: u32 = 0x3027ca;
const POP_LC: u32 = 0x3026c8;
const POP_STATUS: u32 = 0x3026ca;
const EMPTY: [u32; 2] = [NOP, NOP];

#[test]
fn a_popped_loop_count_and_status_land_after_three_issues() {
    for (pop, push, name, old, word) in [(POP_LC, PUSH_LC, "lc", 7, 0x1234), (POP_STATUS, PUSH_STATUS, "pstatus", 0x19, 0x09)] {
        for distance in 1..=5 {
            for [pop, push] in [[[pop, NOP], [push, NOP]], [[NOP, pop], [NOP, push]]] {
                let start = [("lc", 7), ("pstatus", 0x19), ("lea", 0x300), ("sp", 0x200)];
                let mut cpu = Machine::new(&pushfull_apart(pop, push, distance), &start, &[(0x201, word)]);
                cpu.run(9);
                assert_eq!(cpu.word(0x201), if distance < 4 { old } else { word }, "{name} {distance}");
                assert_eq!((cpu.get(name), cpu.get("sp")), (word, 0x200));
            }
        }
    }
}

#[test]
fn a_popped_status_keeps_the_level_and_the_mask_that_exist() {
    for (word, status) in [
        (0x0009, 0x29), (0x001a, 0x3a), (0x000c, 0x2c), (0x001d, 0x39), (0x000f, 0x2b),
        (0x0002, 0x20), (0x0018, 0x30), (0xffe0, 0x20), (0xffff, 0x3b),
    ] {
        // A waiting request, bit 5, is not in the word.
        let mut cpu = Machine::new(&[[POP_STATUS, NOP]], &[("pstatus", 0x20), ("sp", 0x200)], &[(0x201, word)]);
        cpu.run(1);
        assert_eq!((cpu.get("pstatus"), cpu.get("interruptMask")), (status, word >> 4 & 1), "{word:x}");
    }
}

const LEVELS: [(&str, u64); 14] = [
    ("lc", 0x11), ("lsa", 0x1110), ("lea", 0x1120), ("lc2", 0x22), ("lsa2", 0x2210), ("lea2", 0x2220),
    ("lc3", 0x33), ("lsa3", 0x3310), ("lea3", 0x3320), ("lc4", 0x44), ("lsa4", 0x4410), ("lea4", 0x4420),
    ("pstatus", 0x19), ("sp", 0x200),
];

#[test]
fn a_push_finds_the_registers_of_a_popped_level_in_the_fourth_issue() {
    for level in 1..=4 {
        for (push, value) in [(PUSH_LC, [0x11, 0]), (PUSH_LSA, [0x10, 0x1100]), (PUSH_LEA, [0x20, 0x1100])] {
            for distance in 1..=5 {
                let seen = if distance < 4 { 1 } else { level };
                let mut cpu = Machine::new(&pushfull_apart([POP_STATUS, NOP], [push, NOP], distance), &LEVELS, &[(0x201, 0x18 | level)]);
                cpu.run(9);
                let low = cpu.word(if push == PUSH_LC { 0x201 } else { 0x200 });
                assert_eq!(low, if push == PUSH_LC { 0x11 * seen } else { value[0] + value[1] * seen }, "{level} {distance}");
            }
        }
    }
}

#[test]
fn a_pop_writes_the_registers_of_a_popped_level_from_the_third_issue() {
    for distance in 1..=5 {
        for (pop, own, other, kept) in [(POP_LC, "lc1", "lc", 0x11), (POP_LSA, "lsa1", "lsa", 0x1110), (POP_LEA, "lea1", "lea", 0x1120)] {
            let words = [(0x201, 0x1a), (0x202, 0x5678), (0x203, 0)];
            let mut cpu = Machine::new(&pushfull_apart([POP_STATUS, NOP], [pop, NOP], distance), &LEVELS, &words);
            cpu.run(9);
            let second = LEVELS.iter().find(|(name, _)| *name == format!("{other}2")).unwrap().1;
            let want = if distance < 3 { (0x5678, second) } else { (kept, 0x5678) };
            assert_eq!((cpu.get(own), cpu.get(other)), want, "{other} {distance}");
            assert_eq!(cpu.get("pstatus"), 0x1a);
        }
    }
    // pop(pstatus); nop; nop; pop(lc); push(lc): the new level, before the pop.
    let mut issues = [EMPTY; 9];
    issues[0] = [POP_STATUS, NOP];
    issues[3] = [POP_LC, NOP];
    issues[4] = [PUSH_LC, NOP];
    let mut cpu = Machine::new(&issues, &LEVELS, &[(0x201, 0x1a), (0x202, 0x5678)]);
    cpu.run(9);
    assert_eq!((cpu.word(0x202), cpu.get("lc")), (0x22, 0x5678));
}

#[test]
fn a_restored_nest_runs_on() {
    // Two openers that only mark the ends, then the restore of level 2,
    // level 1 and the level itself, six issues, and both bodies.
    let mut issues = [EMPTY; 26];
    issues[0] = [0x2a0200 | 46 << 2, NOP]; // the outer end is at 46
    issues[1] = [0x2a0200 | 40 << 2, NOP]; // the inner one at 42
    let restore = [(2, POP_STATUS), (5, POP_LEA), (6, POP_LSA), (7, POP_LC), (8, POP_STATUS), (11, POP_LEA), (12, POP_LSA), (13, POP_LC), (14, POP_STATUS)];
    for (at, word) in restore {
        issues[at] = [word, NOP];
    }
    issues[20] = [0x21bc00, NOP]; // a0 = a0 + 1, inner body at 40
    issues[22] = [0x21bc12, NOP]; // a1 = a1 + 1, outer body at 44
    let words = [0x1a, 42, 0, 40, 0, 3, 0x19, 46, 0, 44, 0, 2, 0x1a];
    let words: Vec<_> = (0x201..).zip(words).collect();
    let mut cpu = Machine::new(&issues, &[("sp", 0x200), ("pstatus", 0x10), ("a0", 0), ("a1", 0)], &words);
    for opener in 0..2 {
        cpu.enter(opener).unwrap();
    }
    cpu.enter(2).unwrap();
    for _ in 0..18 + 3 * 2 + 2 * 2 {
        cpu.cpu.execute_instruction().unwrap();
    }
    assert_eq!(["a0", "a1", "lc", "pstatus", "sp"].map(|name| cpu.get(name)), [3, 2, 0, 0x10, 0x20d]);
    assert_eq!(cpu.cpu.get_execute_address().get_offset(), 24 * 6);
}

#[test]
fn a_push_in_the_slots_finds_the_new_end_and_the_old_start() {
    // repeat (2) block, end at 12, with three slots; then two empty issues.
    for (status, old, kept) in [(0x10, 0x1110, 0x1110), (0x19, 0x2210, 0x1110), (0x1a, 0x3310, 0x2210)] {
        for (at, push, want) in [(1, PUSH_LSA, old), (3, PUSH_LSA, old), (1, PUSH_LEA, 12), (4, PUSH_LEA, 12), (1, PUSH_LC, 2)] {
            let mut issues = [EMPTY; 10];
            issues[0] = [0x2a0233, NOP];
            issues[at] = [push, NOP];
            let mut start = LEVELS;
            start[12].1 = status;
            if status == 0x1a {
                (start[0].1, start[1].1, start[2].1) = (0x22, 0x2210, 0x2220);
            }
            let mut cpu = Machine::new(&issues, &start, &[]);
            cpu.run(4);
            assert_eq!(cpu.word(if push == PUSH_LC { 0x200 } else { 0x1ff }), want, "{status:x} {at} {push:x}");
            assert_eq!(cpu.get("lsa"), 8);
            // The end of the block gives the outer registers back.
            let mut cpu = Machine::new(&issues, &start, &[]);
            cpu.run(1 + 2 * 3);
            assert_eq!(cpu.get("lsa"), if status == 0x10 { 8 } else { kept }, "{status:x}");
        }
    }
    // The third issue of the body finds the new start. Of the first two that is not known.
    for at in 4..=8 {
        let mut issues = [EMPTY; 14];
        issues[0] = [0x2a0200 | 24 << 2 | 3, NOP];
        issues[at] = [PUSH_LSA, NOP];
        let mut cpu = Machine::new(&issues, &LEVELS, &[]);
        cpu.enter(0).unwrap();
        let done = (0..8).try_for_each(|_| cpu.cpu.execute_instruction());
        assert_eq!(done.is_ok(), at >= 6, "{at}");
        if done.is_ok() {
            assert_eq!((cpu.word(0x1ff), cpu.word(0x200)), (8, 0), "{at}");
        }
    }
}

#[test]
fn a_loaded_count_reaches_a_push_after_three_issues() {
    // repeat (a1l) block, end at 24, no slots.
    for distance in 1..=5 {
        for (status, old) in [(0x10, 0x11), (0x19, 0x22)] {
            let issues = pushfull_apart([0x2a8200 | 24 << 3, NOP], [PUSH_LC, NOP], distance);
            let mut start = LEVELS.to_vec();
            start[12].1 = status;
            start.push(("a1l", 5));
            let mut cpu = Machine::new(&issues, &start, &[]);
            cpu.run(8);
            assert_eq!(cpu.word(0x200), if distance < 4 { old } else { 5 }, "{status:x} {distance}");
        }
    }
}

/// The first pass of a block from 4 to 12, opened at 0 with one slot.
fn block_with(at: usize, word: u32, status: u64, passes: u32) -> Result<(), KunaError> {
    let mut issues = [EMPTY; 12];
    issues[0] = [0x2a0000 | passes << 8 | 12 << 2 | 1, NOP];
    issues[at] = [word, NOP];
    let mut start = LEVELS;
    start[12].1 = status;
    let mut cpu = Machine::new(&issues, &start, &[(0x201, 12), (0x202, 0)]);
    cpu.enter(0)?;
    (0..1 + 5).try_for_each(|_| cpu.cpu.execute_instruction())
}

#[test]
fn the_last_pass_shows_addresses_only_without_an_outer_block() {
    // The fifth issue of the body, the last one, already finds the start.
    for (push, at) in [(PUSH_LEA, 5), (PUSH_LEA, 6), (PUSH_LSA, 6)] {
        for (status, passes, known) in [(0x10, 1, true), (0x19, 1, false), (0x19, 2, true)] {
            assert_eq!(block_with(at, push, status, passes).is_ok(), known, "{push:x} {at} {status:x} {passes}");
        }
    }
    // The third issue from the end is early enough.
    block_with(4, PUSH_LEA, 0x19, 1).unwrap();
}

#[test]
fn a_pop_needs_six_issues_before_the_end_of_a_block() {
    for (pop, word) in [(POP_LSA, 16), (POP_LEA, 16), (POP_LC, 16), (POP_STATUS, 0x19), (POP_STATUS, 0x1a), (POP_STATUS, 0x10)] {
        for distance in 1..=7 {
            // A block of eight issues from 2 to 16, on its first pass.
            let mut issues = [EMPTY; 12];
            issues[0] = [0x2a0200 | 16 << 2, NOP];
            issues[8 - distance] = [pop, NOP];
            for status in [0x10, 0x19] {
                let start = [("pstatus", status), ("sp", 0x200)];
                let mut cpu = Machine::new(&issues, &start, &[(0x201, word), (0x202, 0)]);
                cpu.enter(0).unwrap();
                let done = (0..9).try_for_each(|_| cpu.cpu.execute_instruction());
                assert_eq!(done.is_ok(), distance > 5, "{pop:x} {word:x} {distance} {status:x}");
            }
        }
    }
    // Behind the block a goto returns to its last issue. Without an open block
    // that pair is no end, however close the pop is: five issues or one.
    for (at, slots) in [(9, 0), (13, 3)] {
        let mut issues = [EMPTY; 16];
        issues[0] = [0x2a0200 | 16 << 2, NOP];
        issues[at] = [POP_STATUS, NOP];
        issues[10] = [0x2b0000 | (0x3ff & (16u32.wrapping_sub(20))) << 3 | slots << 1, NOP]; // goto 16
        let mut cpu = Machine::new(&issues, &[("pstatus", 0x10), ("sp", 0x200)], &[(0x201, 0x10)]);
        cpu.run(1 + 2 * 8 + 3);
        let left = (cpu.get("lc"), cpu.get("pstatus"), cpu.get("sp"), cpu.cpu.get_execute_address().get_offset());
        assert_eq!(left, (0, 0x10, 0x201, 18 * 3), "{slots}");
    }
    // A pop of level 0 that has landed leaves the block, and nothing is counted.
    let mut issues = [EMPTY; 12];
    issues[0] = [0x2a0200 | 16 << 2, NOP];
    issues[2] = [POP_STATUS, NOP];
    let mut cpu = Machine::new(&issues, &[("pstatus", 0x10), ("sp", 0x200)], &[(0x201, 0x10)]);
    cpu.run(9);
    let left = (cpu.get("lc"), cpu.get("pstatus"), cpu.cpu.get_execute_address().get_offset());
    assert_eq!(left, (2, 0x10, 18 * 3));
}

#[test]
fn loop_state_pops_refuse_a_partner_on_their_bus() {
    let mut issues = Vec::new();
    for pop in [POP_LC, POP_STATUS] {
        for writer in [0x2bc900, 0x2a0220, 0x2a8020, 0x2be800, 0x2be802, PUSH_LC] {
            issues.extend([[pop, writer], [writer, pop]]);
        }
        issues.push([pop | 1, NOP]); // ifexe
    }
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
    // minmax and x are on the other bus.
    let mut cpu = Machine::new(&[[POP_LC, 0x313740], [0x31a7c0, POP_LC]], &[("sp", 0x200), ("a0l", 0x4321), ("ofValid", 0)], &[(0x201, 5), (0x202, 6)]);
    cpu.run(2);
    assert_eq!((cpu.get("minmax"), cpu.get("lc"), cpu.get("sp")), (0x4321, 6, 0x202));
}

#[test]
fn a_popped_status_ends_a_region_without_interrupts() {
    // push(pstatus); disi; nop; nop; pop(pstatus).
    let issues = [[PUSH_STATUS, NOP], [0x2be802, NOP], EMPTY, EMPTY, [POP_STATUS, NOP], EMPTY, EMPTY, EMPTY];
    for (status, mask) in [(0x00, 0), (0x10, 1), (0x09, 0), (0x1a, 1)] {
        let start = [("pstatus", status), ("lea", 0x300), ("sp", 0x200)];
        let mut cpu = Machine::new(&issues, &start, &[]);
        cpu.run(2);
        assert_eq!((cpu.get("pstatus"), cpu.get("interruptMask")), (status | 0x10, 1));
        let mut cpu = Machine::new(&issues, &start, &[]);
        cpu.run(8);
        assert_eq!(["pstatus", "interruptMask", "sp"].map(|name| cpu.get(name)), [status, mask, 0x200]);
    }
}

const PUSH_ASTATUS: u32 = 0x302732;
const POP_ASTATUS: u32 = 0x302632;

#[test]
fn astatus_takes_two_bits_and_the_next_issue_finds_them() {
    for (old, word) in [(3, 0xffff), (3, 0xfffe), (3, 0x0001), (2, 0xfffe), (1, 0), (0, 0xfffc)] {
        for issue in [[[POP_ASTATUS, NOP], [PUSH_ASTATUS, NOP]], [[NOP, POP_ASTATUS], [NOP, PUSH_ASTATUS]]] {
            // Behind one empty issue, or as the slot and the target of a jump.
            let near = [issue[0], issue[1], EMPTY, EMPTY];
            let far = [[0x2b0032, NOP], issue[0], EMPTY, issue[1], EMPTY, EMPTY];
            for (issues, runs) in [(&near[..], 4), (&far[..], 4)] {
                let mut cpu = Machine::new(issues, &[("astatus", old), ("sp", 0x200), ("est", 0x104)], &[(0x201, word)]);
                cpu.run(runs);
                assert_eq!((cpu.get("astatus"), cpu.word(0x201)), (word & 3, word & 3), "{old} {word:x}");
                assert_eq!((cpu.get("sp"), cpu.get("est")), (0x200, 0x104));
            }
        }
    }
    // A pop directly behind the push reads the stack from before it.
    let mut cpu = Machine::new(&[[PUSH_ASTATUS, NOP], [POP_ASTATUS, NOP], EMPTY], &[("astatus", 3), ("sp", 0x200)], &[(0x200, 1)]);
    cpu.run(3);
    assert_eq!((cpu.get("astatus"), cpu.word(0x200), cpu.get("sp")), (1, 3, 0x200));
}

#[test]
fn arming_the_port_trap_stops_and_restoring_it_does_not() {
    for old in 0..4 {
        for word in 0..4 {
            // pop(astatus), pop(astatus, r5) and astatus = *r2.
            for (issue, at) in [([POP_ASTATUS, NOP], 0x201), ([0x3031a2, NOP], 0x202), ([0x820000, 0xc362e4], 0x500)] {
                let mut cpu = Machine::new(&[issue], &[("astatus", old), ("sp", 0x200), ("r2", 0x500)], &[(at, word)]);
                cpu.enter(0).unwrap();
                assert_eq!(cpu.cpu.execute_instruction().is_ok(), word & !old == 0, "{old} {word} {issue:x?}");
            }
        }
    }
}

#[test]
fn astatus_is_the_upper_word_of_a_pair() {
    // push(astatus, r5); nop; pop(astatus, r5) with other words between them.
    let push = [0x3035a2, NOP];
    let pop = [0x3031a2, NOP];
    let mut cpu = Machine::new(&[push, EMPTY, EMPTY], &[("astatus", 2), ("r5", 0x5555), ("sp", 0)], &[]);
    cpu.run(3);
    assert_eq!((cpu.word(0), cpu.word(0xffff), cpu.get("sp")), (2, 0x5555, 0xfffe));
    // The next issue stores the new astatus, but r5 only three issues later.
    for distance in 1..=4 {
        let start = [("astatus", 3), ("r5", 0x5555), ("sp", 0x200)];
        let mut cpu = Machine::new(&pushfull_apart(pop, push, distance), &start, &[(0x201, 0x1234), (0x202, 0xfffd)]);
        cpu.run(9);
        assert_eq!((cpu.word(0x202), cpu.word(0x201)), (1, if distance < 3 { 0x5555 } else { 0x1234 }), "{distance}");
        assert_eq!((cpu.get("astatus"), cpu.get("r5"), cpu.get("sp")), (1, 0x1234, 0x200));
    }
}

#[test]
fn astatus_beside_words_on_other_paths() {
    // push(astatus) || a0l = r5; disi || pop(astatus); push(astatus) || minmax = a0l.
    let start = [("astatus", 3), ("r5", 0x5151), ("a0l", 0x77), ("pstatus", 0), ("sp", 0x200), ("ofValid", 0)];
    let words = [(0x201, 2)];
    let mut cpu = Machine::new(&[[PUSH_ASTATUS, 0x31a00a], EMPTY, EMPTY], &start, &words);
    cpu.run(3);
    assert_eq!((cpu.word(0x200), cpu.get("a0l"), cpu.get("sp")), (3, 0x5151, 0x1ff));
    let mut cpu = Machine::new(&[[0x2be802, POP_ASTATUS]], &start, &words);
    cpu.run(1);
    assert_eq!((cpu.get("astatus"), cpu.get("pstatus"), cpu.get("sp")), (2, 0x10, 0x201));
    let mut cpu = Machine::new(&[[PUSH_ASTATUS, 0x313740], EMPTY, EMPTY], &start, &words);
    cpu.run(3);
    assert_eq!((cpu.word(0x200), cpu.get("minmax")), (3, 0x77));
}

#[test]
fn astatus_conflicts_and_reserved_words_do_not_execute() {
    let mut issues = Vec::new();
    for push in [PUSH_ASTATUS, 0x3035a0] {
        // a0l = r1, a0 = (unsigned)minmax, *r1++ = a0l and another push.
        for other in [0x31a002, 0x30a034, PUSH_LC] {
            issues.extend([[push, other], [other, push]]);
        }
        issues.push([push | 1, NOP]);
    }
    for pop in [POP_ASTATUS, 0x3031a0] {
        // r1 = a0l, minmax = a0l, x = *r0, goabs(a0), two block openers and another pop.
        for other in [0x313420, 0x313740, 0x31a7c0, 0x2bc900, 0x2a0220, 0x2a8020, POP_LC] {
            issues.extend([[pop, other], [other, pop]]);
        }
        issues.push([pop | 1, NOP]);
    }
    for word in [0x302700, 0x302600] {
        issues.extend([27, 29, 30, 31].map(|code| [word | code << 1, NOP]));
    }
    for word in [0x303400, 0x303000] {
        // The upper code has no astatus, and 14 and 15 name nothing.
        issues.extend([[word | 13 << 1, NOP], [word | 14 << 5, NOP], [word | 15 << 5, NOP], [word | 13 << 5 | 13 << 1, NOP]]);
    }
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

/// A D2 push uses the stack from before the load. Two issues later the
/// pop reads above the new pointer, not the word just pushed.
#[test]
fn a_load_of_sp_in_flight_separates_a_push_from_a_pop() {
    let issues = [
        pushfull(true, 0x8f, 0x1234), [NOP, NOP], pushfull(false, 0x38, 0x300),
        [NOP, NOP], [NOP, NOP],
    ];
    for pending in [false, true] {
        let mut cpu = Machine::new(
            &issues,
            &[("sp", 0x201), ("heldSp", 0x107), ("landedNow", 0x201), ("d2P0", u64::from(pending) << 26)],
            &[(0x107, 0xa5a5), (0x201, 0x4141), (0x202, 0x3232), (0x300, 0x4444)],
        );
        cpu.run(issues.len());
        let observed = (cpu.word(0x107), cpu.word(0x201), cpu.word(0x300), cpu.get("sp"));
        assert_eq!(observed, if pending { (0x1234, 0x4141, 0x3232, 0x202) } else { (0xa5a5, 0x1234, 0x1234, 0x201) });
    }
}

/// `pstatus = ` or `intbase = ` an accumulator half: 0 to 5 low, 8 to 13 high.
const fn state_move(place: u32, half: u32) -> u32 {
    0x31ba00 | place << 5 | half << 1
}
const TO_STATUS: u32 = state_move(5, 0);
const TO_BASE: u32 = state_move(6, 10);

#[test]
fn a_moved_status_selects_the_loop_registers_in_the_fourth_issue() {
    assert_eq!((TO_STATUS, TO_BASE), (0x31baa0, 0x31bad4));
    // The same stages as a pop: pstatus = a0l, then a push of what it selects.
    for level in 1..=4 {
        for (push, first, stride) in [(PUSH_LC, 0x11, 0x11), (PUSH_LSA, 0x1110, 0x1100), (PUSH_LEA, 0x1120, 0x1100)] {
            for distance in 1..=8 {
                for (writer, reader) in [([TO_STATUS, NOP], [push, NOP]), ([NOP, TO_STATUS], [NOP, push])] {
                    let mut start = LEVELS.to_vec();
                    start.push(("a0l", 0x18 | level));
                    let mut cpu = Machine::new(&pushfull_apart(writer, reader, distance), &start, &[]);
                    cpu.run(9 + 2);
                    let seen = if distance < 4 { 0 } else { level - 1 };
                    assert_eq!(cpu.word(if push == PUSH_LC { 0x200 } else { 0x1ff }), first + stride * seen, "{level} {distance}");
                }
            }
        }
    }
}

#[test]
fn a_moved_status_keeps_the_level_and_the_mask_that_exist() {
    for (word, status) in [
        (0x18, 0x10), (0x19, 0x19), (0x1a, 0x1a), (0x1b, 0x1b), (0x1c, 0x1c), (0x1d, 0x19), (0x1e, 0x1a), (0x1f, 0x1b),
        (0x10, 0x10), (0x13, 0x10), (0x17, 0x10), (0x09, 0x09), (0xffe0, 0),
    ] {
        for half in [1, 9] {
            let name = if half == 1 { "a1l" } else { "a1h" };
            let mut cpu = Machine::new(&[[state_move(5, half), NOP]], &[("pstatus", 0x10), (name, word)], &[]);
            cpu.run(1);
            assert_eq!((cpu.get("pstatus"), cpu.get("interruptMask")), (status, word >> 4 & 1), "{name} {word:x}");
        }
    }
}

#[test]
fn a_moved_vector_base_reaches_a_push_after_four_issues() {
    for distance in 1..=6 {
        let issues = pushfull_apart([TO_BASE, NOP], [0x3027cc, NOP], distance);
        let mut cpu = Machine::new(&issues, &[("intbase", 0x1234), ("a2h", 0x5500), ("sp", 0x200)], &[]);
        cpu.run(9);
        assert_eq!(cpu.word(0x200), if distance < 4 { 0x1234 } else { 0x1500 }, "{distance}");
    }
}

#[test]
fn a_state_move_reads_its_half_before_the_result_of_the_last_issue() {
    // a0l = 0x1a, then pstatus = a0l; and a clear of the source beside the move.
    for distance in 1..=2 {
        let mut issues = [EMPTY; 4];
        issues[0] = [0x318034, NOP];
        issues[distance] = [TO_STATUS, NOP];
        let mut cpu = Machine::new(&issues, &[("pstatus", 0x10), ("a0l", 0x19)], &[]);
        cpu.run(4);
        assert_eq!(cpu.get("pstatus"), if distance == 1 { 0x19 } else { 0x1a }, "{distance}");
    }
    let start = [("a2h", 0x1555), ("sp", 0x200), ("a2l", 0x10), ("pstatus", 0x19)];
    let mut cpu = Machine::new(&[[state_move(5, 2), 0x2c31bc], [TO_BASE, 0x2d8aaa]], &start, &[]);
    cpu.run(6);
    assert_eq!(["pstatus", "sp", "intbase", "a2"].map(|name| cpu.get(name)), [0x10, 0x1de, 0x1555, 0]);
}

#[test]
fn a_moved_status_needs_six_issues_before_the_end_of_a_block() {
    for distance in 1..=7 {
        let mut issues = [EMPTY; 12];
        issues[0] = [0x2a0200 | 16 << 2, NOP];
        issues[8 - distance] = [TO_STATUS, NOP];
        let mut cpu = Machine::new(&issues, &[("pstatus", 0x10), ("a0l", 0x19)], &[]);
        cpu.enter(0).unwrap();
        let done = (0..9).try_for_each(|_| cpu.cpu.execute_instruction());
        assert_eq!(done.is_ok(), distance > 5, "{distance}");
    }
}

/// `pstatus = *r7` and `lc = *r6`.
const LOAD_STATUS: u32 = 0x31b54e;
const LOAD_LC: u32 = 0x31b50c;
/// The words that they find, and nothing that steps a pointer.
const LOADED: [(u64, u64); 2] = [(0x300, 0x1b), (0x310, 0x777)];
const POINTERS: [(&str, u64); 2] = [("r7", 0x300), ("r6", 0x310)];

#[test]
fn a_loaded_status_selects_the_loop_registers_like_a_pop() {
    for (push, old, new) in [(PUSH_LC, 0x11, 0x33), (PUSH_LSA, 0x1110, 0x3310), (PUSH_LEA, 0x1120, 0x3320)] {
        for distance in 1..=8 {
            for (writer, reader) in [([LOAD_STATUS, NOP], [push, NOP]), ([NOP, LOAD_STATUS], [NOP, push])] {
                let start = [&LEVELS[..], &POINTERS].concat();
                let mut cpu = Machine::new(&pushfull_apart(writer, reader, distance), &start, &LOADED);
                cpu.run(9 + 2);
                let seen = cpu.word(if push == PUSH_LC { 0x200 } else { 0x1ff });
                assert_eq!(seen, if distance < 4 { old } else { new }, "{push:x} {distance}");
                assert_eq!((cpu.get("pstatus"), cpu.get("r7")), (0x1b, 0x300));
            }
        }
    }
}

#[test]
fn a_loaded_count_goes_to_the_new_level_from_the_third_issue() {
    for writer in [LOAD_STATUS, TO_STATUS] {
        for distance in 1..=6 {
            for (first, second) in [([writer, NOP], [LOAD_LC, NOP]), ([NOP, writer], [NOP, LOAD_LC])] {
                let start = [&LEVELS[..], &POINTERS, &[("a0l", 0x1b)]].concat();
                let mut cpu = Machine::new(&pushfull_apart(first, second, distance), &start, &LOADED);
                cpu.run(9);
                let counts = if distance < 3 { (0x777, 0x33) } else { (0x11, 0x777) };
                assert_eq!((cpu.get("lc1"), cpu.get("lc")), counts, "{writer:x} {distance}");
                assert_eq!(cpu.get("r6"), 0x310);
            }
        }
    }
}

#[test]
fn a_loaded_count_needs_six_issues_before_the_end_of_a_block() {
    // A block of eight issues from 2 to 16, on its first of two passes.
    for (word, left) in [(1, (0, 0x10, 18)), (7, (6, 0x19, 2))] {
        for distance in 1..=7 {
            let mut issues = [EMPTY; 12];
            issues[0] = [0x2a0200 | 16 << 2, NOP];
            issues[8 - distance] = [LOAD_LC, NOP];
            let mut cpu = Machine::new(&issues, &[&POINTERS[..], &[("pstatus", 0x10)]].concat(), &[(0x310, word)]);
            cpu.run(8);
            let end = cpu.cpu.execute_instruction();
            let at = cpu.cpu.get_execute_address().get_offset();
            if distance > 5 {
                // The word counts for this pass: 1 leaves the block, 7 goes on with 6.
                end.unwrap();
                assert_eq!((cpu.get("lc"), cpu.get("pstatus"), at / 3), left, "{word} {distance}");
            } else {
                // The chip runs on, for one more pass with the word 1. Which count it has then
                // is not measured, so the lift stops, at the last issue and not before.
                let Err(KunaError::Lowlevel { explain }) = end else { panic!("{word} {distance}: {end:?}") };
                assert_eq!((explain.as_str(), at / 3), ("Userop not hooked", 16), "{word} {distance}");
            }
        }
    }
}

#[test]
fn state_moves_refuse_a_second_write_of_their_bus_and_other_operands() {
    let mut issues = vec![[TO_STATUS, TO_BASE], [TO_BASE, TO_STATUS], [TO_STATUS, state_move(5, 1)]];
    for load in [LOAD_STATUS, LOAD_LC] {
        for other in [TO_STATUS, TO_BASE, LOAD_STATUS, LOAD_LC] {
            issues.extend([[load, other], [other, load]]);
        }
        // ifexe, and a step by rn, by 1 and by -1, each with ifexe too. Nobody measured them.
        issues.extend([1, 0x10, 0x11, 0x20, 0x21, 0x30, 0x31].map(|form| [load | form, NOP]));
        issues.extend([1, 0x10, 0x20, 0x30].map(|form| [NOP, load | form]));
    }
    issues.extend([[0x31b58e, NOP], [0x31b5ce, NOP]]); // intbase and user_io from DATA
    for other in [
        POP_LC, POP_STATUS, POP_LSA, POP_LEA,
        0x3026cc, // pop(intbase)
        0x3026d4, // pop(pacfg)
        ENI, DISI,
        0x2a0220, // repeat (2) block
        0x2a8020, // repeat (a0l) block
        0x2bd800, // return
        0x2bd810, // iret
        0x2bc900, // goabs(a0)
        0x2bcb00, // callabs(a0)
        0x2b4020, // continue
    ] {
        for state in [TO_STATUS, TO_BASE, LOAD_STATUS, LOAD_LC] {
            issues.extend([[state, other], [other, state]]);
        }
    }
    issues.extend([
        [TO_STATUS | 1, NOP], [NOP, TO_BASE | 1],   // ifexe
        [state_move(7, 0), NOP],                    // user_io has pins
        [state_move(4, 0), NOP],                    // lc
        [state_move(5, 6), NOP], [state_move(5, 14), NOP], [state_move(6, 15), NOP], // ff1, btr, x
        [state_move(8, 0), NOP],
    ]);
    let mut cpu = Machine::new(&issues, &[], &[]);
    for (at, issue) in issues.iter().enumerate() {
        assert!(matches!(cpu.enter(at), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}
