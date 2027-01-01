use std::{cell::RefCell, rc::Rc};

use crate::carmel_machine;

use kuna_base::{address::Address, error::KunaError, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    memstate::MemoryState,
    sleigh::Sleigh,
    translate::{PcodeEmit, Translate},
};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};

const NOP: [u32; 2] = [0x2bec00, 0x2bec00];
const MOVE: u32 = 0xc36000;
const MOVEU: u32 = 0xc38000;
const STORE_LITERAL: u32 = 0xc64000;
const LOAD_REG: u32 = 0xc26800;
const CMP: u32 = 0xc24000;
const CMPU: u32 = 0xc24400;
// Operand codes: a mode and a register number.
const PLAIN: u32 = 0x00;
const STEP_INDEX: u32 = 0x08;
const INCREMENT: u32 = 0x10;
const DECREMENT: u32 = 0x18;
const DISPLACED: u32 = 0x20;
const INDEXED: u32 = 0x28;
const STEP_BY: u32 = 0x30;
const FIXED: u32 = 0x38;
const LONG: u32 = 0x40;
const ACC: u32 = 0x88;
const LOW: u32 = 0x90;
const HIGH: u32 = 0x98;
const R: u32 = 0xa0;
const RN: u32 = 0xa8;

fn full(op: u32, place: u32, value: u32, low: u32) -> [u32; 2] {
    [0x800000 | (value & 0x3f) << 16 | low, op | place << 2 | value >> 6]
}

const CL_NO_PORT: u32 = 24;
const CL_NO_MAC: u128 = cl_mac(15, 15, 15, 31, 31);
const CL_NO_ALU: u128 = cl_alu(31, 31, 31, 31);

// The reference and the definition have different layouts and lengths.
fn cliw(index: u32, frame: u32, addresses: [u32; 4], access: [u32; 2], gates: u32) -> [u32; 2] {
    let [a, b, c, d] = addresses;
    let [x, y] = access;
    [
        0x800000 | (gates & 7) << 20 | c << 15 | d << 10 | (index & 1023),
        0xd00000 | frame << 16 | (index & 1024) << 5 | a << 10 | x << 8 | b << 3 | y << 1 | gates >> 3,
    ]
}

const fn cl_mac(op: u128, left: u128, right: u128, addend: u128, dst: u128) -> u128 {
    op << 18 | left << 14 | right << 10 | addend << 5 | dst
}

const fn cl_alu(op: u128, first: u128, second: u128, dst: u128) -> u128 {
    op << 15 | first << 10 | second << 5 | dst
}

fn cl_definition(mac1: u128, alu1: u128, mac2: u128, alu2: u128, moves: [u128; 2], rn: u128) -> u128 {
    mac1 << 73 | alu1 << 52 | moves[0] << 49 | rn << 47 | mac2 << 24 | alu2 << 3 | moves[1]
}

struct Machine {
    cpu: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
    code: Rc<AddrSpace>,
    data: Rc<AddrSpace>,
}

impl Machine {
    fn new(issues: &[[u32; 2]], registers: &[(&str, u64)], words: &[(u64, u64)]) -> Self {
        Self::for_program(&Self::program(issues), registers, words)
    }

    fn program(issues: &[[u32; 2]]) -> Rc<Sleigh> {
        Self::program_with_table(issues, &[])
    }

    fn with_cliw(
        issues: &[[u32; 2]],
        definitions: &[(u8, u128)],
        registers: &[(&str, u64)],
        words: &[(u64, u64)],
    ) -> Self {
        Self::for_program(&Self::program_with_table(issues, definitions), registers, words)
    }

    fn program_with_table(issues: &[[u32; 2]], definitions: &[(u8, u128)]) -> Rc<Sleigh> {
        // The decoder looks ahead of the last issue.
        let bytes = issues.iter().chain(&[NOP; 3]).flatten().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
        carmel_machine::program(bytes, definitions)
    }

    fn for_program(sleigh: &Rc<Sleigh>, registers: &[(&str, u64)], words: &[(u64, u64)]) -> Self {
        let manager = sleigh.base().manager_rc();
        let code = Rc::clone(manager.get_space_by_name("CODE").unwrap());
        let data = Rc::clone(manager.get_space_by_name("DATA").unwrap());
        let mut memory = carmel_machine::memory(sleigh, &["unique", "register", "DATA", "EXT", "IO", "CODE"]);
        let trans: Rc<dyn Translate> = sleigh.clone();
        for name in ["wbReadyN", "wbYoungN", "d2P0", "d2P1", "d2P2", "est", "ecfg", "pacfg", "fftv",
                     "estNow", "estPrior", "lateD1", "lateD2", "lateDA", "lateOF"] {
            memory.set_value_by_name(name, 0).unwrap();
        }
        for &(name, value) in registers {
            memory.set_value_by_name(name, value).unwrap();
        }
        // Unless a test says otherwise, est has not changed lately.
        if !registers.iter().any(|&(name, _)| name == "ceNext") {
            let est = memory.get_value_by_name("est").unwrap();
            memory.set_value_by_name("ceNext", est).unwrap();
        }
        for &(at, value) in words {
            memory.set_value(&data, at * 2, 2, value).unwrap();
        }
        let state = Rc::new(RefCell::new(memory));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        let cpu = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
        Machine { cpu, state, code, data }
    }

    fn enter(&mut self, at: u64) -> Result<(), KunaError> {
        self.cpu.set_execute_address(&Address::new(Rc::clone(&self.code), at * 3))
    }

    fn run(self, issues: usize) -> Self {
        self.run_at(0, issues)
    }

    fn run_at(mut self, at: u64, issues: usize) -> Self {
        self.enter(at).unwrap();
        for _ in 0..issues {
            self.cpu.execute_instruction().unwrap();
        }
        self
    }

    fn get(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }

    fn word(&self, at: u64) -> u64 {
        self.state.borrow().get_value(&self.data, at * 2, 2).unwrap()
    }

    /// A CODE word as a program reads it. The decoder has its own image.
    fn stored_code(&self, at: u64) -> u64 {
        self.state.borrow().get_value(&self.code, at * 3, 3).unwrap()
    }

    fn with_code(self, words: &[(u64, u64)]) -> Self {
        for &(at, value) in words {
            self.state.borrow_mut().set_value(&self.code, at * 3, 3, value).unwrap();
        }
        self
    }
}

#[test]
fn narrow_stack_copies_sample_the_old_address_in_either_lane() {
    let regs = [("sp", 0x503), ("r5", 0x100), ("rn5", 3), ("r1", 0x200), ("rn1", 9), ("ecfg", 0x20)];
    let words = [(0x100, 0x8137), (0x103, 0x9123), (0x503, 0xcafe), (0x200, 0x1234), (0x209, 0x4321)];
    // Neither an SR1 store nor a transfer of an accumulator: all sixteen bits survive.
    for (push, pop, from, to, r5, r1) in [
        (0x30278a, 0x302682, 0x8137, 0x200, 0x100, 0x200),
        (0x30279a, 0x302692, 0x8137, 0x200, 0x103, 0x209),
        (0x3027aa, 0x3026b2, 0x8137, 0x200, 0x101, 0x1ff),
        (0x3027ba, 0x3026a2, 0x8137, 0x200, 0xff, 0x201),
        (0x3027ea, 0x3026e2, 0x9123, 0x209, 0x100, 0x200),
    ] {
        for side in 0..2 {
            for gap in 0..=2 {
                let mut code = [NOP; 6];
                code[0][side] = push;
                code[gap + 1][1 - side] = pop;
                let cpu = Machine::new(&code, &regs, &words).run(code.len());
                assert_eq!((cpu.get("sp"), cpu.get("r5"), cpu.get("r1")), (0x503, r5, r1), "{code:x?}");
                assert_eq!(cpu.word(0x503), from, "{code:x?}");
                assert_eq!(cpu.word(to), if gap == 0 { 0xcafe } else { from }, "{code:x?}");
                assert_eq!(cpu.word(0x409 - to), if to == 0x200 { 0x4321 } else { 0x1234 });
            }
        }
    }
}

#[test]
fn a_pop_to_data_beside_update_sr1_has_no_result() {
    const UPDATE_SR1: u32 = 0x2bd400;
    let runs = |word| {
        [[word, UPDATE_SR1], [UPDATE_SR1, word]].map(|issue| {
            Machine::new(&[issue, NOP], &[("sp", 0x500)], &[]).enter(0).is_ok()
        })
    };
    // pop(*r1), pop(*(r1+rn1)), pop(*(long*)r1)
    for pop in [0x302682, 0x3026e2, 0x303302] {
        assert_eq!(runs(pop), [false; 2], "{pop:x}");
    }
    // push(*r1), pop(r1)
    for other in [0x302782, 0x302602] {
        assert_eq!(runs(other), [true; 2], "{other:x}");
    }
}

#[test]
fn a_narrow_long_uses_both_stack_words_and_one_index_step() {
    let regs = [("sp", 0x701), ("r0", 0xffff), ("rn0", 4), ("r4", 0x100), ("rn4", 7), ("ecfg", 0x20)];
    let words = [(0xffff, 0x9821), (0, 0x81ff), (0x700, 0x1111), (0x701, 0x2222), (0x100, 0x3333), (0x101, 0x4444)];
    for (push, pop, r0, r4) in [(0x303700, 0x303308, 0xffff, 0x100), (0x303710, 0x303318, 3, 0x107)] {
        for side in 0..2 {
            for gap in 0..=1 {
                let mut code = [NOP; 5];
                code[0][side] = push;
                code[gap + 1][1 - side] = pop;
                let cpu = Machine::new(&code, &regs, &words).run(code.len());
                assert_eq!((cpu.get("sp"), cpu.get("r0"), cpu.get("r4")), (0x701, r0, r4), "{code:x?}");
                assert_eq!((cpu.word(0x700), cpu.word(0x701)), (0x9821, 0x81ff));
                let expected = if gap == 0 { (0x1111, 0x2222) } else { (0x9821, 0x81ff) };
                assert_eq!((cpu.word(0x100), cpu.word(0x101)), expected, "{code:x?}");
            }
        }
    }
}

#[test]
fn addresses_and_steps_of_a_load() {
    // a2l = *(r1+2), as an assembler writes it.
    assert_eq!(full(MOVE, LOW + 2, DISPLACED + 1, 2), [0xa10002, 0xc36248]);
    // Static channels keep CE1 and CE2 set while the load changes bank one.
    let registers = [
        ("r1", 0xffff), ("rn1", 3), ("est", 0x7fff), ("a2", 0x1122334455),
        ("ccfg1", 0x2000), ("ccfg2", 0x2000),
    ];
    for (mode, low, at, next) in [
        (PLAIN, 0, 0xffff, 0xffff),
        (STEP_INDEX, 0, 0xffff, 2),
        (INCREMENT, 0, 0xffff, 0),
        (DECREMENT, 0, 0xffff, 0xfffe),
        (DISPLACED, 0x80, 0xff7f, 0xffff),
        (INDEXED, 0, 2, 0xffff),
        (STEP_BY, 0x7f, 0xffff, 0x7e),
        (FIXED, 0x4321, 0x4321, 0xffff),
    ] {
        let machine = Machine::new(&[full(MOVE, HIGH + 2, mode + 1, low)], &registers, &[(at, 0x8001)]).run(1);
        assert_eq!((machine.get("a2"), machine.get("r1")), (0x1180014455, next), "mode {mode:x}");
        // Z and E clear, M set, the sticky L kept, the other bank untouched.
        assert_eq!(machine.get("est"), 0x7fd4);
    }
}

#[test]
fn late_pointer_reaches_the_shifter_and_the_shared_arithmetic_port() {
    // r1 = DATA[0x245]; consumers at distance one, two and three.
    let load = full(MOVE, R + 1, FIXED, 0x245);
    for (op, old, new) in [
        ([0x390082, NOP[1]], 4, 6),           // a0l = (unsigned)r1 << 1
        ([0xa10000, 0xf12121], 20, 40),       // a0l = (unsigned)a0l << r1
        ([0xa10000, 0x912141], 4, 6),         // a0l = r0 + r1 (both read r1)
        ([0xa10000, 0xf12141], 8, 24),        // a0l = (unsigned)r0 << r1 (both read r1)
    ] {
        for (distance, expected) in [(1, old), (2, old), (3, new)] {
            let mut issues = [load, NOP, NOP, NOP];
            issues[distance] = op;
            let m = Machine::new(&issues, &[("a0l", 5), ("r0", 11), ("r1", 2)], &[(0x245, 3)])
                .run(distance + 1);
            assert_eq!(m.get("a0l"), expected, "{op:x?} at +{distance}");
        }
    }
}

/// The p-code of a shift by a constant has one direction only. It has to give what the
/// shift by a register gives for the same count.
#[test]
fn a_shift_by_a_constant_equals_one_by_a_register() {
    const VALUES: [u64; 9] =
        [0, 1, 0x80, 0x7fff_ffff, 0x8000_0000, 0xff_8000_0000, 0x7f_ffff_ffff, 0x80_0000_0001, 0xa5_5a3c_c3e7];
    for (constant, register) in [(0x3e0000, 0x3ff002), (0x3a0000, 0x3bf002)] {
        // a0 <<= a1l, signed and (unsigned)
        let by_register = Machine::program(&[[register, NOP[1]], NOP]);
        for count in 0..0x80 {
            let by_constant = Machine::program(&[[constant | count << 1, NOP[1]], NOP]);
            for (a0, ecfg, est) in VALUES.into_iter().flat_map(|a0| [0, 4, 8].map(|ecfg| (a0, ecfg, 0x7fff * (a0 & 1)))) {
                let registers = [("a0", a0), ("a1l", count.into()), ("ecfg", ecfg), ("est", est)];
                let [x, y] = [&by_constant, &by_register].map(|program| {
                    let m = Machine::for_program(program, &registers, &[]).run(2);
                    (m.get("a0"), m.get("est"))
                });
                assert_eq!(x, y, "{constant:x} by {count:#x}: a0 {a0:#x} ecfg {ecfg} est {est:#x}");
            }
        }
    }
}

#[test]
fn widths_and_a_long_across_the_end_of_data() {
    let words = [(0xffff, 0x5678), (0, 0x8234), (1, 0x9abc)];
    for (op, value, low, wide, next) in [
        (MOVE, PLAIN, 0, 0x5678, 0xffff),
        (MOVE, STEP_BY, 2, 0x5678, 1),
        (MOVE, LONG + INCREMENT, 0, 0xff82345678, 1),
        (MOVE, LONG + DECREMENT, 0, 0xff82345678, 0xfffd),
        (MOVE, LONG + FIXED, 0xffff, 0xff82345678, 0xffff),
        (MOVE, LONG + FIXED, 0, 0xff9abc8234, 0xffff),
        (MOVE, FIXED, 1, 0xffffff9abc, 0xffff),
        (MOVEU, FIXED, 1, 0x9abc, 0xffff),
    ] {
        let machine = Machine::new(&[full(op, ACC, value, low)], &[("r0", 0xffff)], &words).run(1);
        assert_eq!((machine.get("a0"), machine.get("r0")), (wide, next));
        assert_eq!(machine.get("est"), if wide >> 39 == 1 { 0x10 } else { 0 });
    }
}

#[test]
fn full_comparisons_sample_before_the_step_and_extend_at_source_width() {
    let init = [("r1", 0xffff), ("a1h", 5), ("a2", 0xffff800000), ("est", 0x4c4)];
    let data = [(0xffff, 0xffff), (0, 0xff80), (7, 0xfff9)];
    for (op, first, second, low, flags, next) in [
        (CMP, FIXED, HIGH + 1, 7, 0x10, 0xffff),
        (CMPU, FIXED, HIGH + 1, 7, 1, 0xffff),
        (CMP, INCREMENT + 1, R + 1, 0, 8, 0),
        (CMPU, R + 1, INCREMENT + 1, 0, 9, 0),
        (CMP, INCREMENT + 1, 0x8f, 0xffff, 8, 0),
        (CMP, ACC + 2, LONG + INCREMENT + 1, 0, 0x10, 1),
        (CMPU, LONG + FIXED, ACC + 2, 0xffff, 0, 0xffff),
        (CMP, LONG + INCREMENT + 1, ACC + 2, 0, 0, 1),
    ] {
        let issue = full(op, first, second, low);
        let m = Machine::new(&[issue], &init, &data).run(1);
        assert_eq!((m.get("est"), m.get("r1")), (0x4c4 | flags, next), "{issue:x?}");
    }
}

#[test]
fn comparison_replaces_only_the_flags_of_its_signedness() {
    let memory = [(7, 0xffff), (8, 0xffff)];
    let init = [("a2l", 5), ("a3", 0x8000000000), ("est", 0x4ff)];
    for (op, first, second, flags) in [
        (CMP, LOW + 2, FIXED, 0x4e5),       // A positive difference clears V, Z, M.
        (CMPU, LOW + 2, FIXED, 0x4f6),      // A borrow clears C and Z.
        (CMPU, ACC + 3, LONG + FIXED, 0x4f7), // Only the guard makes a3 larger.
    ] {
        let m = Machine::new(&[full(op, first, second, 7)], &init, &memory).run(1);
        assert_eq!(m.get("est"), flags);
    }
    // 0x7fffffffff - (-1) sets V and M; L depends on the limiting mode.
    for (mode, sticky) in [(0, 4), (4, 0), (8, 0), (0x28, 4)] {
        let init = [("a0", 0x7fffffffff), ("est", 0x421), ("ecfg", mode)];
        let m = Machine::new(&[full(CMP, ACC, LONG + FIXED, 7)], &init, &memory).run(1);
        assert_eq!(m.get("est"), 0x433 | sticky, "mode {mode:x}");
    }
}

#[test]
fn comparisons_see_the_two_distinct_memory_and_pointer_boundaries() {
    let init = [("a2l", 17), ("r1", 7)];
    let data = [(7, 3), (8, 17), (9, 8)];
    let compare = full(CMP, PLAIN + 1, LOW + 2, 0);
    let store = full(MOVE, FIXED, LOW + 2, 7);
    let mut m = Machine::new(&[store, compare, compare], &init, &data).run(2);
    assert_eq!((m.get("est"), m.word(7)), (16, 3));
    m.cpu.execute_instruction().unwrap();
    assert_eq!((m.get("est"), m.word(7)), (8, 17));

    let load = full(MOVE, R + 1, FIXED, 9);
    let mut m = Machine::new(&[load, compare, compare, compare], &init, &data).run(1);
    for flags in [16, 16, 8] {
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.get("est"), flags);
    }
}

#[test]
fn a_predicated_comparison_can_step_without_changing_flags() {
    for channel in 0..2 {
        let [lo, hi] = full(CMP, LOW, INCREMENT, 0);
        let issue = [(lo & 0x3fffff) | (channel << 22), hi];
        for (early, current, step, flags) in [(0, 1, 0, 0), (1, 0, 1, 0), (1, 1, 1, 8)] {
            let init = [
                ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel)),
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("a0l", 17), ("r0", 9),
            ];
            let m = Machine::new(&[issue], &init, &[(9, 17)]).run(1);
            assert_eq!((m.get("r0"), m.get("est") & 0x3f), (9 + step, flags));
        }
    }
    let [lo, hi] = full(CMP, LONG + INCREMENT, ACC, 0);
    let gated = [lo & 0x3fffff, hi];
    // Dynamic false permits a long step after its mode reaches D1.
    for (mode, next) in [(0x1000, 1), (0x2000, 0xffff)] {
        let init = [("ccfg1", mode), ("r0", 0xffff), ("est", 0x10), ("a0", 7)];
        let m = Machine::new(&[NOP, NOP, NOP, NOP, gated], &init, &[(0xffff, 7), (0, 0)]).run(5);
        assert_eq!((m.get("r0"), m.get("est")), (next, 0x10));
    }
}

#[test]
fn loop_address_stores_sample_in_d1_and_reach_both_words_in_wb() {
    for (pop, source, name) in [(0x303204, 0xd2, "lsa"), (0x303206, 0xd3, "lea")] {
        for distance in 1..=5 {
            let mut issues = [NOP; 8];
            issues[0] = [pop, NOP[1]];
            issues[distance] = full(MOVE, LONG + FIXED, source, 0xffff);
            let regs = [(name, 0x907652), ("sp", 0x200), ("ecfg", 0x18), ("est", 0x104)];
            let words = [(0x201, 0xcdef), (0x202, 0x45ab), (0xffff, 0x5678), (0, 0x1234)];
            let mut m = Machine::new(&issues, &regs, &words).run(distance + 2);
            assert_eq!([m.word(0xffff), m.word(0)], [0x5678, 0x1234]);
            m.cpu.execute_instruction().unwrap();
            let pair = if distance < 4 { [0x7652, 0x90] } else { [0xcdee, 0xab] };
            assert_eq!([m.word(0xffff), m.word(0)], pair, "{name} {distance}");
            assert_eq!((m.get(name), m.get("est")), (0xabcdee, 0x104));
        }
    }
}

#[test]
fn a_long_loop_address_store_gates_its_step_and_its_result_separately() {
    let [lo, hi] = full(MOVE, LONG + INCREMENT, 0xd3, 0);
    for (early, current, next, words) in [
        (0, 1, 0x301, [0xfade, 0xcafe]),
        (1, 0, 0x303, [0xfade, 0xcafe]),
        (1, 1, 0x303, [0x8003, 0x62]),
    ] {
        let code = [[lo & 0x3fffff, hi], NOP, NOP];
        let regs = [("r0", 0x301), ("lea", 0xc50006), ("ccfg1", 0x2000), ("gateHistory", early << 6),
                    ("est", current << 12), ("ecfg", 0x38)];
        let m = Machine::new(&code, &regs, &[(0x301, 0xfade), (0x302, 0xcafe)]).run(3);
        assert_eq!((m.get("r0"), [m.word(0x301), m.word(0x302)]), (next, words));
        assert_eq!((m.get("lea"), m.get("est")), (0xc50006, current << 12));
    }
}

#[test]
fn a_literal_store_gates_the_step_and_bypasses_store_scaling() {
    let [lo, hi] = full(STORE_LITERAL, INCREMENT, 0, 0xb001);
    for (first, early, current, step, written) in [
        (lo, 0, 0, 1, 0xb001),
        (lo & 0x3fffff, 0, 1, 0, 0x55aa),
        (lo & 0x3fffff, 1, 0, 1, 0x55aa),
        (lo & 0x3fffff, 1, 1, 1, 0xb001),
    ] {
        let init = [("r0", 0xffff), ("ccfg1", 0x2000), ("gateHistory", early << 6),
                    ("est", current << 12), ("ecfg", 0x30), ("fftv", 0)];
        let mut m = Machine::new(&[[first, hi], NOP, NOP], &init, &[(0xffff, 0x55aa)]).run(2);
        assert_eq!((m.get("r0"), m.word(0xffff)), ((0xffff + step) & 0xffff, 0x55aa));
        m.cpu.execute_instruction().unwrap();
        assert_eq!((m.word(0xffff), m.get("est")), (written, current << 12));
    }
}

#[test]
fn a_mode_load_changes_one_field_before_the_loaded_pointer_arrives() {
    let read = [0x31a002, NOP[1]]; // a0l = r1
    let init = [("a2l", 0x7135), ("r0", 0x400), ("rn0", 3), ("r1", 0x120), ("pacfg", 0xfff0)];
    let data = [(0x400, 0x7135), (0x403, 0x7135)];
    for issue in [
        [0x2c0094, NOP[1]], // r1 = load(a2l, reg)
        [NOP[0], 0x2c0444], // r1 = load(*(r0+rn0), reg)
        [0x2c0944, NOP[1]], // r1 = load(*(r0+=rn0), reg)
        full(LOAD_REG, R + 1, FIXED, 0x400),
        full(LOAD_REG, R + 1, DISPLACED, 3),
        full(LOAD_REG, R + 1, STEP_BY, 3),
        full(LOAD_REG, R + 1, LOW + 2, 0),
    ] {
        let mut m = Machine::new(&[issue, read, read, read], &init, &data).run(1);
        assert_eq!(m.get("pacfg"), 0xfff8);
        let steps = issue[0] == 0x2c0944 || issue == full(LOAD_REG, R + 1, STEP_BY, 3);
        assert_eq!(m.get("r0"), if steps { 0x403 } else { 0x400 });
        for expected in [0x120, 0x120, 0x7135] {
            m.cpu.execute_instruction().unwrap();
            assert_eq!(m.get("a0l"), expected);
        }
    }
    // OF sees the old half at distance one and the EX result at two.
    for load in [[0x2c0092, NOP[1]], full(0xc26400, R + 1, LOW + 2, 0)] {
        for (distance, expected) in [(1, 0x7135), (2, 3)] {
            let mut issues = [NOP, NOP, load, NOP, NOP, read];
            issues[2 - distance] = [0x318406, NOP[1]];
            let m = Machine::new(&issues, &init, &data).run(issues.len());
            assert_eq!((m.get("a0l"), m.get("pacfg")), (expected, 0xfff4));
        }
    }
}

#[test]
fn a_mode_load_changes_the_window_after_both_sides_sample_it() {
    // r1 = load(a2l, reg) || r2 == r1+1; r3 == r1+1; nop; r4 == r1+1.
    let program = [[0x2c0094, 0x2c38a2], [0x2c38e2, NOP[1]], NOP, [0x2c3922, NOP[1]]];
    let init = [("r1", 0x127), ("rm0", 7), ("a2l", 0x237)];
    let m = Machine::new(&program, &init, &[]).run(4);
    assert_eq!((m.get("r2"), m.get("r3"), m.get("r4")), (0x128, 0x120, 0x230));
}

#[test]
fn a_loaded_pointer_is_old_for_two_issues() {
    let store = |register, at| full(MOVE, FIXED, register, at);
    // r1 = *r1++. The step shows at once, the loaded word three issues later.
    let machine = Machine::new(
        &[full(MOVE, R + 1, INCREMENT + 1, 0), store(R + 1, 0x200), store(R + 1, 0x201), store(R + 1, 0x202), NOP, NOP],
        &[("r1", 0x100)],
        &[(0x100, 0x4567)],
    )
    .run(6);
    assert_eq!([0x200, 0x201, 0x202].map(|at| machine.word(at)), [0x101, 0x101, 0x4567]);
    // The address, the index and the stored word all come from before the load.
    let machine = Machine::new(
        &[full(MOVE, RN + 1, FIXED, 0x100), full(MOVE, STEP_INDEX + 1, RN + 1, 0), NOP, NOP],
        &[("r1", 0x300), ("rn1", 5)],
        &[(0x100, 0x4567)],
    )
    .run(4);
    assert_eq!((machine.word(0x300), machine.get("r1"), machine.get("rn1")), (5, 0x305, 0x4567));
    // goto over a pair: the three lost clocks age the load.
    let machine = Machine::new(
        &[full(MOVE, R + 1, FIXED, 0x100), [0x2b0020, NOP[1]], store(R, 0x200), store(R + 1, 0x200), NOP, NOP],
        &[("r0", 7), ("r1", 8)],
        &[(0x100, 0x4567)],
    )
    .run(5);
    assert_eq!(machine.word(0x200), 0x4567);
}

#[test]
fn a_late_load_in_a_call_slot_reaches_the_callee_with_its_old_value() {
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = [0x31a002, NOP[1]];
    for slots in 0..=3 {
        let mut code = [NOP, [0x2b2040 | (slots << 1), NOP[1]], NOP, NOP, NOP, read, read, read, NOP];
        code[if slots == 0 { 0 } else { slots as usize + 1 }] = load;
        let mut m = Machine::new(&code, &[("r1", 7), ("sp", 0x700)], &[(0x445, 0x4567)]).run(2);
        assert_eq!(m.cpu.get_execute_address().get_offset(), 30);
        for distance in 1..=3 {
            m.cpu.execute_instruction().unwrap();
            assert_eq!(m.get("a0l"), if distance < slots { 7 } else { 0x4567 }, "{slots} {distance}");
        }
    }
}

#[test]
fn a_load_before_entry_can_change_the_result_of_a_pointer_exchange() {
    // r0 = 23 || r1 = 52; r0 == r1 || r1 == r0; a0l = r1.
    // An OF result landing with either D2 write leaves that pointer at ffff.
    let exchange = [[0x31002e, 0x310268], [0x2c3802, 0x2c3840], [0x31a002, NOP[1]]];
    for (reg, gap, expected) in [(R, 0, 23), (R, 1, 0xffff), (R + 1, 0, 0xffff), (R + 1, 1, 23)] {
        for idle in [0, 2] {
            let mut code = vec![full(MOVE, reg, FIXED, 0x445)];
            code.extend_from_slice(&[NOP; 3][..gap + idle]);
            code.extend_from_slice(&exchange);
            let machine = Machine::new(&code, &[("r0", 7), ("r1", 9)], &[(0x445, 0x4567)]).run(code.len());
            assert_eq!(machine.get("a0l"), if idle == 0 { expected } else { 23 }, "{reg:x} {gap} {idle}");
        }
    }
}

#[test]
fn conditional_jump_samples_before_its_partner_and_ages_the_last_slot_on_both_paths() {
    // a0l = 23 || if (eq1) goto 8 {1}; r1 = DATA[0x245].
    // The literal clears Z. The slot's late write has aged three clocks
    // by the first issue on either continuation.
    let load = full(MOVE, R + 1, FIXED, 0x245);
    let read = [0x31a002, NOP[1]];
    for branch in [[0x31802e, 0x281c21], [0x800008, 0xce4838]] {
        for (est, next) in [(0, 4), (8, 8)] {
            let mut m = Machine::new(
                &[branch, load, read, NOP, read],
                &[("r1", 2), ("est", est)],
                &[(0x245, 3)],
            ).run(1);
            assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3, "{branch:x?}");
            m.cpu.execute_instruction().unwrap();
            assert_eq!(m.get("a0l"), 3);
        }
    }
}

#[test]
fn exponent_counts_guard_bits_and_testbit_sees_the_old_value() {
    for (input, expected) in [
        (0, 0), (1, 30), (0xffffffffff, 31), (0x40000000, 0),
        (0x80000000, 0xffff), (0x8000000000, 0xfff8), (0x7fffffffff, 0xfff8),
    ] {
        // a2l = exp(a0) || testbit(a2, 15)
        let init = [("a0", input), ("a2", 0x128000), ("est", 0xfff)];
        let m = Machine::new(&[[0x304620, 0x30f11e]], &init, &[]).run(1);
        assert_eq!(m.get("a2"), 0x120000 | expected);
        let flags = if expected == 0 { 8 } else if expected & 0x8000 != 0 { 16 } else { 0 };
        assert_eq!(m.get("est"), (0xfff & !(0x18 | (8 << 6))) | flags);
    }
    let m = Machine::new(&[[0x304402, 0x30f03e]], &[("a1", 0x80000000)], &[]).run(1);
    assert_eq!((m.get("a0"), m.get("est")), (0xffffffffff, 16 | (8 << 6)));
}
#[test]
fn accumulator_steps_sample_both_inputs_before_writing_and_keep_the_guard_bits() {
    // a0 = inc(a1) || a1 = dec(a0)
    let pair = [0x21bc02, 0x213c10];
    let m = Machine::new(&[pair], &[("a0", 0), ("a1", 0xffffffffff)], &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("est")), (0, 0xffffffffff, 9 | (16 << 6)));
    let m = Machine::new(&[pair], &[("a0", 0x8000000000), ("a1", 0x7fffffffff)], &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (0x8000000000, 0x7fffffffff));
    assert_eq!(m.get("est"), 0x36 | (0x27 << 6));
}

#[test]
fn indexed_repeat_wraps_without_stepping_and_allows_a_distinct_read_port() {
    let step = [0x21bc00, NOP[1]];
    for owner in [[0x2bc702, NOP[1]], [0x2bc428, 0x31a042], [0x31a042, 0x2bc428]] {
        let code = [owner, NOP, NOP, NOP, step, NOP];
        let init = [("a0", 3), ("r1", 0xffff), ("rn1", 3), ("r4", 4)];
        let m = Machine::new(&code, &init, &[(2, 4)]).run(1);
        assert_eq!((m.get("a0"), m.get("r1")), (7, 0xffff));
        if owner[0] != 0x2bc702 {
            assert_eq!(m.get("a1l"), 0xffff);
        }
    }
}

#[test]
fn full_memory_repeat_reads_before_the_slots_and_executes_each_slot_once() {
    for owner in [[0xa10004, 0xcf1800], [0xb84904, 0xcf1800]] {
        let program = [owner, [0x31020e, NOP[1]], [0x315040, NOP[1]], NOP, [0x21ac20, NOP[1]], NOP];
        let init = [("r1", 0x4900), ("r2", 0x4904), ("a0", 3)];
        let m = Machine::new(&program, &init, &[(0x4904, 7)]).run(1);
        assert_eq!((m.get("a0"), m.word(0x4904)), (10, 3));
        assert_eq!(m.cpu.get_execute_address().get_offset(), 30);
    }
}

#[test]
fn a_register_repeat_samples_before_three_slots_and_skips_the_odd_partner() {
    for (owner, input) in [(0x2bc402, "a1l"), (0x2bc426, "r3"), (0x2bc622, "r1")] {
        for n in [0, 1, 5] {
            let code = [
                [owner, NOP[1]], [0x31820e, NOP[1]], [0x31060e, NOP[1]], [0x21bc24, NOP[1]],
                [0xa1bc00, 0x21bc00], NOP,
            ];
            let init = [(input, if input == "r1" { 0x401 } else { n }), ("a0", 8), ("a2", 0), ("lc", 9)];
            let m = Machine::new(&code, &init, &[(0x401, n)]).run(1);
            assert_eq!((m.get("a0"), m.get("a2"), m.get("lc")), (8 + n, 1, 9));
            assert_eq!(m.cpu.get_execute_address().get_offset(), if n == 0 { 27 } else { 30 });
            if input == "r1" {
                assert_eq!(m.get("r1"), 0x402);
            }
        }
    }
}
/// Repeats that read their count, the register or word it is in, and three slots
/// with the body, which runs `a2 += 1` and leaves `a0 += 1` in a skipped partner.
/// The last number is the word behind the pair of the body.
fn counted_singles() -> Vec<(Vec<[u32; 2]>, &'static str, u64)> {
    const STEP: u32 = 0x21bc24; // a2 += 1
    const SKIPPED: u32 = 0x21bc00; // a0 += 1
    const FIRST: u32 = 0x800000; // the first of two issues in a pair
    let tails: [(&[[u32; 2]], u64); 3] = [
        // Slots in three pairs. The body is one word, then two.
        (&[NOP, NOP, NOP, [FIRST | STEP, SKIPPED], NOP], 10),
        (&[NOP, NOP, NOP, [STEP, NOP[1]], NOP], 10),
        // Two slots in a pair and one in front of the body.
        (&[[FIRST | NOP[0], NOP[1]], [FIRST | NOP[0], STEP], NOP, NOP, NOP], 6),
    ];
    let owners = [([0x2bc402, NOP[1]], "a1l"), ([0x2bc426, NOP[1]], "r3"), ([0xb84904, 0xcf1800], "0x4904")];
    owners
        .iter()
        .flat_map(|&(owner, count)| tails.iter().map(move |&(tail, end)| ([&[owner][..], tail].concat(), count, end)))
        .collect()
}

#[test]
fn a_counted_single_repeat_runs_its_body_and_leaves_its_pair() {
    for (code, count, end) in counted_singles() {
        for n in [0, 1, 2, 7] {
            let init: &[(&str, u64)] = if count == "0x4904" { &[] } else { &[(count, n)] };
            let init = [&[("a0", 0), ("a2", 0), ("lc", 9)][..], init].concat();
            let m = Machine::new(&code, &init, &[(0x4904, n)]).run(1);
            assert_eq!((m.get("a2"), m.get("a0"), m.get("lc")), (n, 0, 9), "{code:x?} {n}");
            // A count of zero does not skip the partner of a one-word body.
            let one_word = code[4][0] >> 23 == 1 && end == 10;
            assert_eq!(target(&m), if n == 0 && one_word { end - 1 } else { end }, "{code:x?} {n}");
        }
    }
}

/// The word behind the body is known once the slots are read.
#[test]
fn a_counted_single_repeat_leaves_by_direct_branches() {
    #[derive(Default)]
    struct Branches(Vec<(OpCode, String, u64)>);
    impl PcodeEmit for Branches {
        fn dump(&mut self, _: &Address, code: OpCode, _: Option<&VarnodeData>, ins: &[VarnodeData]) {
            if matches!(code, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND) {
                self.0.push((code, ins[0].space.as_ref().unwrap().get_name().to_string(), ins[0].offset));
            }
        }
    }
    let branches = |code: &[[u32; 2]]| {
        let sleigh = Machine::program(code);
        let space = Rc::clone(sleigh.base().manager_rc().get_space_by_name("CODE").unwrap());
        let mut found = Branches::default();
        let length = sleigh.one_instruction(&mut found, &Address::new(space, 0)).unwrap();
        (length as u64, found.0)
    };
    for (code, _, end) in counted_singles() {
        let (length, found) = branches(&code);
        assert_eq!(found.last(), Some(&(OpCode::CPUI_BRANCH, "CODE".to_string(), end * 3)), "{code:x?}");
        assert!(!found.iter().any(|b| b.0 == OpCode::CPUI_BRANCHIND), "{code:x?}");
        // The exit for a count of zero is the end of the group, not rounded.
        assert!(found.contains(&(OpCode::CPUI_CBRANCH, "CODE".to_string(), length)), "{code:x?}");
    }
    // A jump through an accumulator has slots as well, and stays indirect.
    let (_, found) = branches(&[[0x2bc900, NOP[1]], NOP, NOP, NOP, NOP]);
    assert_eq!(found.last().map(|b| b.0), Some(OpCode::CPUI_BRANCHIND), "{found:?}");
}

#[test]
fn block_counts_read_the_accumulator_in_of_and_the_pointer_in_d2() {
    for (producer, open, name, distance) in [
        ([0x318006, NOP[1]], 0x2a8064, "a0l", 2),
        (full(MOVE, R, FIXED, 0x4321), 0x2aa064, "r0", 3),
    ] {
        for gap in 1..=3 {
            let mut program = vec![NOP; gap + 8];
            program[0] = producer;
            program[gap] = [open, NOP[1]];
            let m = Machine::new(&program, &[(name, 5)], &[(0x4321, 3)]).run(gap + 1);
            assert_eq!(m.get("lc"), if gap < distance { 5 } else { 3 });
        }
    }
}

#[test]
fn one_pass_one_issue_overwrites_the_enclosing_restart_address() {
    let step = [0x21bc00, NOP[1]];
    let inner = [0x21bc12, NOP[1]];
    let code = [
        [0x2a0353, NOP[1]], NOP, NOP, NOP, step,
        [0x2a0123, NOP[1]], NOP, NOP, NOP, inner, NOP, NOP,
    ];
    let m = Machine::new(&code, &[("pstatus", 0x10), ("a0", 0), ("a1", 0)], &[]).run(9);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("pstatus")), (1, 3, 0x10));
    assert_eq!(m.cpu.get_execute_address().get_offset(), 22 * 3);
}

#[test]
fn nested_blocks_restore_each_outer_end_and_count() {
    let step = [0x21bc00, NOP[1]];
    // Three outer passes. Two inner passes per outer pass. Ends one issue apart.
    let code = [
        [0x2a0353, NOP[1]], NOP, NOP, NOP, step,
        [0x2a0223, NOP[1]], NOP, NOP, NOP, step, step, NOP,
    ];
    let m = Machine::new(&code, &[("pstatus", 0x10), ("a0", 0)], &[]).run(16);
    assert_eq!((m.get("a0"), m.get("lc"), m.get("pstatus")), (12, 0, 0x10));
    assert_eq!(m.cpu.get_execute_address().get_offset(), 22 * 3);
}

#[test]
fn four_blocks_restore_three_distinct_banks() {
    let mut program = [NOP; 21];
    // The last four issues close one level each, innermost first.
    for level in 0..4 {
        let at = level * 4;
        let distance = 2 * (19 - level - at);
        program[at][0] = 0x2a0203 | ((distance as u32) << 2);
        program[19 - level][0] = 0x21bc00 + 0x12 * level as u32;
    }
    let init = [("pstatus", 0x10), ("a0", 0), ("a1", 0), ("a2", 0), ("a3", 0)];
    let m = Machine::new(&program, &init, &[]).run(45);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("a2"), m.get("a3")), (2, 4, 8, 16));
    assert_eq!((m.get("lc"), m.get("lsa"), m.get("lea"), m.get("pstatus")), (0, 8, 38, 0x10));
    assert_eq!(m.cpu.get_execute_address().get_offset(), 40 * 3);
}

#[test]
fn one_pass_retains_the_old_start_only_for_a_single_issue() {
    for (last, steps, start) in [([0x21ac20, NOP[1]], 2, 0x432), ([0xa1ac20, 0x21ac20], 3, 8)] {
        let code = [[0x2a0123, NOP[1]], NOP, NOP, NOP, last, NOP];
        let init = [("pstatus", 0x10), ("lsa", 0x432), ("a0", 23)];
        let m = Machine::new(&code, &init, &[]).run(steps);
        assert_eq!((m.get("a0"), m.get("lsa"), m.get("pstatus")), (22 + steps as u64, start, 0x10));
        assert_eq!(m.cpu.get_execute_address().get_offset(), 30);
    }
}

#[test]
fn a_block_opener_with_a_large_partner_marks_the_end_on_first_decode() {
    // The loop commits both end addresses before resolving the indexed partner.
    let program = [
        [0x2a0320, 0x10d652], NOP, NOP, NOP, [0x2c3820, NOP[1]], NOP,
    ];
    let init = [("r0", 0x100), ("r1", 0x800), ("rn1", 3), ("a1h", 7), ("pstatus", 0x10)];
    let m = Machine::new(&program, &init, &[(0x800, 5)]).run(13);
    assert_eq!((m.get("a2h"), m.get("r1")), (12, 0x803));
    assert_eq!((m.get("r0"), m.get("lc"), m.get("pstatus")), (0x103, 0, 0x10));
    assert_eq!(m.cpu.get_execute_address().get_offset(), 30);
}

#[test]
fn a_loop_end_belongs_to_one_program_only() {
    let mut code = [NOP; 8];
    code[0][0] = 0x2a0321; // repeat (3) block to word 8, one slot
    assert_eq!(Machine::new(&code, &[("pstatus", 0x10)], &[]).run(1).get("lea"), 8);

    // At word 8 this program may branch. A second machine still sees a NOP there.
    code[0] = NOP;
    code[4][0] = 0x2b0020;
    let branch = Machine::new(&code, &[], &[]);
    let plain = Machine::new(&[NOP; 8], &[], &[]);
    assert_eq!(branch.run_at(8, 1).cpu.get_execute_address().get_offset(), 12 * 3);
    assert_eq!(plain.run_at(8, 1).cpu.get_execute_address().get_offset(), 10 * 3);
}

#[test]
fn block_skips_the_slots_on_later_passes_and_finishes_both_halves() {
    let step = [0x2c3820, NOP[1]];
    for open in [[0x2a0321, NOP[1]], [NOP[1], 0x2a0321], [0xb00008, 0xce0800]] {
        let program = [open, step, step, step, [0xac3820, 0x2c3820], NOP];
        let init = [("r0", 0x100), ("pstatus", 0x10)];
        let m = Machine::new(&program, &init, &[]).run(1);
        assert_eq!((m.get("lc"), m.get("lsa"), m.get("lea"), m.get("pstatus")), (3, 4, 8, 0x19));
        let m = Machine::new(&program, &init, &[]).run(13);
        assert_eq!(m.cpu.get_execute_address().get_offset(), 30);
        assert_eq!((m.get("r0"), m.get("lc"), m.get("pstatus")), (0x10d, 0, 0x10));
    }
}

#[test]
fn repeat_single_runs_the_issue_not_the_pair_and_leaves_the_block_count_alone() {
    let init = [("r0", 0x100), ("r1", 0x5555), ("lc", 7)];
    for repeat in [[0x2bc003, NOP[1]], [NOP[1], 0x2bc003], [0x800003, 0xcec000]] {
        for body in [[0x2c3820, NOP[1]], [0xac3820, 0x310202]] {
            let m = Machine::new(&[repeat, body, NOP], &init, &[]).run(1);
            assert_eq!(m.cpu.get_execute_address().get_offset(), 12);
            assert_eq!((m.get("r0"), m.get("r1"), m.get("lc")), (0x103, 0x5555, 7));
        }
    }
    let m = Machine::new(&[[0xabc003, 0x2c3820], NOP], &init, &[]).run(1);
    assert_eq!(m.cpu.get_execute_address().get_offset(), 6);
    assert_eq!(m.get("r0"), 0x103);

    // The first pass reads the old pointer, the next pass sees its update.
    let load = full(MOVE, LOW, INCREMENT, 0);
    let m = Machine::new(&[[0x2bc002, NOP[1]], load, NOP], &init, &[(0x100, 7), (0x101, 9)]).run(1);
    assert_eq!((m.get("r0"), m.get("a0l")), (0x102, 9));
}

#[test]
fn counted_slot_rejects_a_second_transfer_even_without_slots_of_its_own() {
    for inner in [0x281c20, 0x288020, 0x2bd800, 0x2be000, 0x2a0220] {
        let mut m = Machine::new(&[[0x281c21, NOP[1]], [inner, NOP[1]]], &[], &[]);
        let err = m.enter(0).unwrap_err();
        assert!(err.to_string().contains("Control transfer in a counted delay slot"), "{inner:x}: {err}");
        m.enter(2).unwrap();
    }
}

#[test]
fn a_transfer_cannot_own_the_last_pair_of_a_block() {
    for last in [[0x2bd800, NOP[1]], [NOP[1], 0x281c20], [0x800008, 0xcf8000], [0x800003, 0xcec000]] {
        let mut m = Machine::new(&[[0x2a0220, NOP[1]], NOP, NOP, NOP, last, NOP], &[], &[]);
        m.enter(0).unwrap();
        assert!(matches!(m.enter(8), Err(KunaError::Unimpl { .. })), "{last:x?}");
    }
}

#[test]
fn conditional_jump_retires_the_store_in_its_second_slot_on_either_path() {
    let store = full(MOVE, FIXED, HIGH + 2, 0x245);
    let load = full(MOVE, LOW, FIXED, 0x245);
    // ce2 is static. SR1 halves -8192, whose top six bits then equal -4.
    for (est, next, fftv) in [(0, 6, 4), (0x2000, 10, 3)] {
        let mut m = Machine::new(
            &[[0x28502a, NOP[1]], NOP, store, load, NOP, load],
            &[("a2h", 0xe000), ("ecfg", 0x30), ("ccfg2", 0x2000), ("est", est), ("fftv", fftv)],
            &[(0x245, 0x1234)],
        ).run(1);
        assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3);
        assert_eq!(m.get("est") & 0x4000, if fftv == 3 { 0x4000 } else { 0 });
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.get("a0l"), 0xf000);
    }
}

#[test]
fn conditional_call_saves_even_when_false_and_moves_sp_only_after_the_slots() {
    let sample = [0x2c3e00, NOP[1]]; // r0 == sp
    for call in [[0x288022, NOP[1]], [NOP[1], 0x288022], [0x800008, 0xce5200]] {
        for (carry, next, sp) in [(0, 6, 0), (1, 8, 0xfffe)] {
            let m = Machine::new(
                &[call, NOP, sample, NOP, NOP],
                &[("est", carry), ("sp", 0), ("r0", 5)],
                &[(0, 0x1234), (0xffff, 0x5678)],
            ).run(1);
            assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3, "{call:x?}");
            assert_eq!((m.get("r0"), m.get("sp")), (0, sp));
            assert_eq!((m.word(0), m.word(0xffff)), (0, 6));
        }
    }
}

#[test]
fn interrupt_return_pops_the_link_and_clears_only_one_mask() {
    for (opcode, conditional, irq, limit) in [
        (0x2bd800, false, false, 5), (0x2bd810, false, true, 5),
        (0x2be000, true, false, 6), (0x2be200, true, true, 6),
    ] {
        for slots in 0..=limit {
            let mut issues = [NOP; 12];
            issues[0][0] = opcode | if conditional { slots } else { slots << 1 };
            if slots > 0 {
                issues[slots as usize][0] = 0x2c3e00; // r0 == sp
            }
            let program = Machine::program(&issues);
            for bits in 0..8 {
                let (carry, inside, mask) = (bits & 1, (bits >> 1) & 1, bits >> 2);
                let taken = !conditional || carry != 0;
                let end = irq && taken;
                let after = if end && inside == 0 { 0 } else { mask };
                let registers = [
                    ("sp", 0xfffe), ("est", carry), ("r0", 9), ("insideException", inside),
                    ("pstatus", 0x20 | mask << 4), ("interruptMask", mask),
                ];
                let m = Machine::for_program(&program, &registers, &[(0xffff, 18), (0, 0)]).run(1);
                assert_eq!(target(&m), if taken { 18 } else { 2 + 2 * u64::from(slots) });
                assert_eq!(m.get("sp"), if taken { 0 } else { 0xfffe });
                // Only the unconditional transfer has popped sp in its slots.
                let slot_sp = if conditional { 0xfffe } else { 0 };
                assert_eq!(m.get("r0"), if slots == 0 { 9 } else { slot_sp }, "{opcode:x} {slots}");
                assert_eq!(m.get("insideException"), if end { 0 } else { inside });
                assert_eq!(m.get("pstatus"), 0x20 | after << 4);
                assert_eq!(m.get("interruptMask"), after);
            }
        }
    }
}

#[test]
fn conditional_return_reads_the_wrapped_link_before_its_slots() {
    for slots in 0..=6 {
        let mut issues = [NOP; 10];
        issues[0][0] = 0x2be000 | slots;
        if slots != 0 {
            issues[slots as usize][0] = 0x2c3e00; // r0 == sp
        }
        for (carry, next, sp) in [(0, 2 + u64::from(slots) * 2, 0xfffe), (1, 16, 0)] {
            let m = Machine::new(
                &issues, &[("est", carry), ("sp", 0xfffe), ("r0", 5)], &[(0xffff, 16), (0, 0)],
            ).run(1);
            assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3, "{slots} slots");
            assert_eq!(m.get("sp"), sp);
            assert_eq!(m.get("r0"), if slots == 0 { 5 } else { 0xfffe });
        }
    }
}

#[test]
fn predicated_move_requires_both_early_and_current_enables_for_an_accumulator() {
    let gated = |place| {
        let [lo, hi] = full(MOVE, place, FIXED, 0x100);
        [lo & !0x800000, hi]
    };
    for early in [false, true] {
        for current in [false, true] {
            let init = [
                ("ccfg1", 0x2000), ("gateHistory", u64::from(early) << 6),
                ("est", u64::from(current) << 12), ("a0", 0x12345678), ("r0", 7),
            ];
            let enabled = early && current;
            for (issue, expected) in [
                (gated(LOW), 0x12348ace), (gated(ACC), 0xffffff8ace),
                (gated(0x80), 0xce12345678),
                ([0x31c003, NOP[1]], 1), ([0x318003, NOP[1]], 0x12340001),
            ] {
                let m = Machine::new(&[issue], &init, &[(0x100, 0x8ace)]).run(1);
                assert_eq!(m.get("a0"), if enabled { expected } else { 0x12345678 }, "{issue:x?}");
            }
            let m = Machine::new(&[gated(R)], &init, &[(0x100, 0x8ace)]).run(1);
            assert_eq!(m.get("r0"), if early { 0x8ace } else { 7 });
        }
    }
}

#[test]
fn unary_alignment_depends_on_both_operands_and_the_gate_precedes_writeback() {
    let init = [("a1", 0x7fff), ("a2", 0x8000000000), ("r1", 0xffff)];
    for (op, dest, src, value) in [
        (0xc23400, ACC, LOW + 1, 0x8000),
        (0xc23400, LOW, LOW + 1, 0x8000),
        (0xc22800, ACC, ACC + 2, 0x8000000000),
        (0xc22000, LOW, ACC + 2, 0xfff8),
        (0xc22400, LOW, LONG + 1, 0x1233),
        (0xc23000, ACC, R + 1, 1),
    ] {
        let m = Machine::new(&[full(op, dest, src, 0)], &init, &[(0xffff, 0), (0, 0x1234)]).run(1);
        assert_eq!(m.get(if dest == ACC { "a0" } else { "a0l" }), value, "{op:x}/{src:x}");
    }
    for (gate, ce, stepped, result) in [(0, 0x2000, 1, 7), (0xffff, 0, 2, 7), (0xffff, 0x2000, 2, 0xfffd)] {
        let mut issue = full(0xc23000, LOW, INCREMENT + 1, 0);
        issue[0] ^= 0xc00000;
        let init = [("ccfg2", 0x2000), ("gateHistory", gate), ("est", ce), ("r1", 1), ("a0l", 7)];
        let m = Machine::new(&[issue], &init, &[(1, 3)]).run(1);
        assert_eq!((m.get("r1"), m.get("a0l")), (stepped, result));
    }
}

#[test]
fn full_unary_flags_precede_the_accumulator_limit() {
    for (op, input, mode, flags) in [
        (0xc23400, 0x7fffffffff, 0, 0x36),
        (0xc22400, 0x8000000000, 0, 0x27),
        (0xc22800, 0x8000000000, 0, 0x36),
        (0xc23000, 0, 4, 9),
        (0xc23400, 0x7fffffff, 4, 0x24),
        (0xc22000, 0x8000000000, 0, 0x10),
    ] {
        let init = [("a1", input), ("ecfg", mode)];
        let m = Machine::new(&[full(op, ACC, ACC + 1, 0)], &init, &[]).run(1);
        assert_eq!(m.get("est"), flags, "{op:x}");
    }
}

#[test]
fn word_rotations_into_accumulators_exchange_the_sign_with_carry() {
    for (op, value, carry, result) in [
        (0xc23800, 0xffff, 0, 0xfffffefffe),
        (0xc23800, 0x1234, 1, 0x12468),
        (0xc23c00, 0xfffe, 0, 0x7fffffff),
        (0xc23c00, 3, 1, 0xff80000001),
    ] {
        let init = [("est", carry), ("a1l", value)];
        let m = Machine::new(&[full(op, ACC, LOW + 1, 0)], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("est") & 1), (result, value >> 15));
    }
    let m = Machine::new(&[full(0xc22c00, LOW, ACC + 1, 0)], &[("a1", 0xffffff0000)], &[]).run(1);
    assert_eq!((m.get("a0l"), m.get("est") & 0x38), (0, 8));
    let m = Machine::new(&[full(0xc23c00, LOW, ACC + 1, 0)], &[("a1", 2)], &[]).run(1);
    assert_eq!((m.get("a0l"), m.get("est") & 0x38), (0, 0));
}

#[test]
fn a_memory_sum_retains_its_load_when_both_register_ports_cancel() {
    let init = [("a0l", 7), ("r0", 0x100), ("r1", 0x106), ("r5", 0x900)];
    let data = [(0x900, 5), (0x100, 17)];
    // a0l += *r5++; a1l = *r0 - r1
    let m = Machine::new(&[[0x10842a, 0x048840]], &init, &data).run(1);
    assert_eq!((m.get("a0l"), m.get("r5"), m.get("a1l")), (12, 0x901, 0xff0b));
    // a0l = r0 + *r5 || a1l = r1 - *r0
    let m = Machine::new(&[[0x10800a, 0x008840]], &init, &data).run(1);
    assert_eq!((m.get("a0l"), m.get("a1l")), (5, 0xffef));
}

#[test]
fn double_reads_chain_each_pointer_independently_across_the_pair() {
    let init = [("r0", 0xffff), ("r4", 0x8000), ("rm0", 0), ("rm4", 0)];
    let data = [(0xffff, 13), (0, 2), (0x8000, 7), (0x7fff, 10)];
    // a0l = *r0++ - *r4-- || a1l = *r0++ + *r4--
    let m = Machine::new(&[[0x018438, 0x118c38]], &init, &data).run(1);
    assert_eq!((m.get("a0l"), m.get("a1l")), (6, 12));
    assert_eq!((m.get("r0"), m.get("r4")), (1, 0x7ffe));
    // a0 = *r0++ - *r0; the second word is at zero.
    let m = Machine::new(&[[0x010400, NOP[1]]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("r0")), (11, 0));
    let m = Machine::new(&[[0x050400, NOP[1]]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("r0")), (0xfffffffff5, 0));
}

#[test]
fn a_call_slot_loads_the_arriving_store_and_steps_before_callee_entry() {
    let store = full(MOVE, FIXED, LOW + 3, 0x500);
    let program = [
        store, [0x2b2042, NOP[1]], [0x110462, NOP[1]], NOP, NOP,
        [0x31a442, NOP[1]], full(MOVE, LOW + 2, FIXED, 0x500),
    ];
    let init = [("a3l", 11), ("r1", 0x500), ("sp", 0x700)];
    let data = [(0x500, 2), (0x501, 7), (0x502, 23)];
    let m = Machine::new(&program, &init, &data).run(4);
    assert_eq!((m.get("a0"), m.get("r1")), (18, 0x502));
    assert_eq!((m.get("a1l"), m.get("a2l")), (23, 11));
}

#[test]
fn guard_moves_keep_four_bytes_and_store_a_signed_word() {
    let init = [("a2", 0x5712345678), ("r0", 0x400), ("rn0", 5), ("est", 0x31)];
    let data = [(0x400, 0x1281), (0x405, 0x1281)];
    for issue in [
        full(MOVE, 0x82, FIXED, 0x400), [0x31ae80, NOP[1]],
        [NOP[0], 0x31bd20], [0x801281, 0xc64208],
    ] {
        let m = Machine::new(&[issue], &init, &data).run(1);
        assert_eq!((m.get("a2"), m.get("est")), (0x8112345678, 0x31));
        let store = full(MOVE, FIXED, 0x82, 0x406);
        let m = Machine::new(&[issue, store, NOP, NOP], &init, &data).run(4);
        assert_eq!(m.word(0x406), 0xff81);
    }
    let store = full(MOVE, FIXED, 0x82, 0x406);
    let m = Machine::new(&[store, NOP, NOP], &[("a2", 0x8100000000), ("ecfg", 0x30)], &[]).run(3);
    assert_eq!((m.word(0x406), m.get("est") & 0x4000), (0xffc0, 0x4000));
    let m = Machine::new(&[[0x31ae80, 0x31a440]], &init, &data).run(1);
    assert_eq!((m.get("a2"), m.get("a1l")), (0x8112345678, 0x1281));
    // The indexed partner uses old r0 even when the other load advances it.
    let program = [[0x31dca0, 0x31de30]];
    let m = Machine::new(&program, &init, &[(0x400, 0x8001), (0x405, 3)]).run(1);
    assert_eq!((m.get("a2"), m.get("r0")), (0xffffff8001, 0x401));
    assert_eq!(m.get("a3"), 3);
}

#[test]
fn mode_moves_mask_the_word_and_feed_the_next_issue() {
    let init = [("a1l", 7), ("a2l", 3), ("est", 0x45)];
    let program = [[0x80ffc1, 0xc64300], [0x416114, NOP[1]]];
    let m = Machine::new(&program, &init, &[]).run(2);
    assert_eq!((m.get("ecfg"), m.get("a0")), (1, 42));
    let m = Machine::new(&[[0x80fffb, 0xc64314]], &init, &[]).run(1);
    assert_eq!((m.get("fftv"), m.get("est")), (27, 0x45));
    for (gate, updated) in [(0, false), (0xffff, true)] {
        let mut load = full(MOVE, 0xc0, INCREMENT, 0);
        load[0] &= 0x3fffff;
        let init = [("ccfg1", 0x2000), ("gateHistory", gate), ("r0", 0x900), ("ecfg", 1)];
        let m = Machine::new(&[load], &init, &[(0x900, 0xffc4)]).run(1);
        assert_eq!((m.get("ecfg"), m.get("r0")), if updated { (4, 0x901) } else { (1, 0x900) });
    }
}

#[test]
fn full_gate_stops_the_access_at_five_but_the_result_at_one() {
    for channel in 0..2 {
        for (old, new) in [(0x3000, 0x2000), (0x1000, 0x2000), (0x2000, 0x3000), (0x2000, 0x1000)] {
            for distance in 1..=6 {
                let mut issues = vec![NOP; distance + 1];
                issues[0] = [0x800000, 0xcde000 | (channel << 9) | (new >> 6)];
                let mut load = full(MOVE, LOW + 3, INCREMENT + 1, 0);
                load[0] = (load[0] & 0x3fffff) | (channel << 22);
                issues[distance] = load;
                let open = if distance < 5 { old != 0x2000 } else { new != 0x2000 };
                let init = [
                    ("ccfg1", old as u64), ("ccfg2", old as u64), ("ctbl", 0),
                    ("gateHistory", if old == 0x2000 { 0 } else { 0xffff }),
                    ("r1", 0x400), ("a3l", 0x2357),
                ];
                let m = Machine::new(&issues, &init, &[(0x400, 0xabcd)]).run(issues.len());
                assert_eq!(m.get("r1"), 0x400 + u64::from(open), "{old:x} -> {new:x} at {distance}");
                assert_eq!(m.get("a3l"), 0x2357);
            }
        }
    }
}

#[test]
fn clears_sample_the_old_value_and_do_not_set_zero() {
    let init = [
        ("a0", 0x3123456789), ("a2", 0xfecafefeed), ("a3", 7), ("a5", 55),
        ("btr1", 0x2357), ("btr2", 0x9231), ("est", 0x55),
    ];
    let m = Machine::new(&[[0x2d8124, NOP[1]], [0x2db800, 0x2db800]], &init, &[]).run(2);
    assert_eq!((m.get("a2"), m.get("a3"), m.get("a5")), (0x8000, 0, 0x8000));
    assert_eq!((m.get("a0"), m.get("btr1"), m.get("btr2"), m.get("est")), (0x3123456789, 0, 0, 0x55));
    let m = Machine::new(&[[0x2d8800, 0x31aa20]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1l")), (0, 0x6789));
}

#[test]
fn every_condition_selector_picks_the_flag_of_its_channel() {
    let program = Machine::program(&[NOP]);
    // V, C, L, M, Z, E and CE, interleaved by channel. The last two codes
    // read zero even if the top EST bits are set by a previous instruction.
    for (select, bit) in [1, 7, 0, 6, 2, 8, 4, 10, 3, 9, 5, 11, 12, 13, 16, 16].into_iter().enumerate() {
        for high in [false, true] {
            let set = 1u64 << bit;
            let flags = if high { set & 0xffff } else { !set & 0xffff };
            let cfg = 0x1000 | (select as u64 * 0x111);
            let init = [("ccfg1", cfg), ("ccfg2", cfg), ("ctbl", 0x0180), ("est", flags)];
            let m = Machine::for_program(&program, &init, &[]).run(1);
            assert_eq!(m.get("est") & 0x3000, if high && bit < 16 { 0x1000 } else { 0x2000 }, "{select} {flags:x}");
        }
    }
}

#[test]
fn condition_tables_sample_the_other_channel_and_preserve_unselected_bits() {
    // ce2 = !ce1, ce1 = ce2, then load opposite static tables from z1.
    let set = |which: u32, config: u32, bits: u32| [
        0x800000 | ((config & 63) << 16) | bits,
        0xcde000 | (which << 9) | (config >> 6),
    ];
    let init = [("est", 8), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("ctbl", 0x55aa)];
    for invalid in [set(0, 0, 0), set(2, 0x3e80, 0), set(1, 0x30f0, 0), set(3, 0x3000, 0x100)] {
        let mut m = Machine::new(&[invalid], &init, &[]);
        assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{invalid:x?}");
    }
    let jump = [0x281018, NOP[1]]; // if (ce1) goto 8
    let m = Machine::new(&[set(0, 0x3800, 0xf0), jump, NOP, NOP, NOP], &init, &[]).run(2);
    assert_eq!(m.cpu.get_execute_address().get_offset(), 8 * 3);
    let second = set(1, 0x3c00, 0x0f);
    let first = set(0, 0x3d00, 0xf0);
    let m = Machine::new(&[second], &init, &[]).run(1);
    assert_eq!((m.get("ctbl"), m.get("est")), (0xfaa, 0x2008));
    let m = Machine::new(&[second, first], &init, &[]).run(2);
    assert_eq!((m.get("ctbl"), m.get("est")), (0xff0, 0x3008));
    let m = Machine::new(&[set(3, 0x3800, 0xf0)], &init, &[]).run(1);
    assert_eq!((m.get("ctbl"), m.get("est")), (0xff0, 0x1008));
    for (issues, est) in [(1, 8), (2, 0x3008)] {
        let m = Machine::new(&[set(2, 0x1800, 0xf0), NOP], &init, &[]).run(issues);
        assert_eq!((m.get("ccfg1"), m.get("ccfg2"), m.get("est")), (0x1800, 0x1800, est));
    }
}

#[test]
fn consecutive_accesses_use_a_linear_second_address_and_one_window_correction() {
    let init = [("r0", 0x403), ("pacfg", 2), ("rm0", 3), ("rn0", 3), ("a0l", 11), ("a0h", 22)];
    let words = [(0x403, 7), (0x404, 9), (0x400, 5)];
    for (second, expected) in [(0x31a440, 0x404), (0x31a450, 0x402), (0x31a460, 0x401), (0x31a470, 0x403)] {
        let m = Machine::new(&[[0x31a420, second]], &init, &words).run(1);
        assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r0")), (7, 9, expected));
    }
    let m = Machine::new(&[[0x315210, 0x315200], NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x403), m.word(0x404), m.get("r0")), (22, 11, 0x401));
    let m = Machine::new(&[[0x31a430, 0x31a470]], &init, &[(0x403, 7), (0x402, 6)]).run(1);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r0")), (7, 6, 0x401));
    let m = Machine::new(&[[0x31a420, 0x315210], NOP, NOP], &init, &words).run(3);
    assert_eq!((m.get("a0l"), m.word(0x403), m.get("r0")), (7, 22, 0xffff));
}
#[test]
fn narrow_access_samples_before_parallel_steps_and_writes() {
    // *r1++ = a0l || a0l = *r2++; a1l = *r2 || *r3 = a0l.
    let init = [("a0l", 0x8123), ("r1", 0x401), ("r2", 0x401), ("r3", 0x401)];
    let words = [(0x401, 0x23), (0x402, 0x45)];
    let program = [[0x315220, 0x31a424], [0x31a444, 0x315060], NOP, NOP];
    let m = Machine::new(&program, &init, &words).run(2);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r1"), m.get("r2")), (0x23, 0x45, 0x402, 0x402));
    assert_eq!(m.word(0x401), 0x23);
    let m = Machine::new(&program, &init, &words).run(3);
    assert_eq!(m.word(0x401), 0x8123);
    let m = Machine::new(&program, &init, &words).run(4);
    assert_eq!(m.word(0x401), 0x23);

    // Both stores hit one word. Right wins. The index and pre-step
    // destination are sampled before the left post-increment.
    let m = Machine::new(
        &[[0x315220, 0x315142], NOP, NOP],
        &[("a0l", 7), ("a1l", 11), ("r1", 0x400), ("r2", 0x400), ("rn2", 5)], &[],
    ).run(3);
    assert_eq!((m.word(0x400), m.get("r1"), m.get("r2")), (11, 0x401, 0x405));
}

#[test]
fn narrow_indexed_words_wrap_without_moving_the_pointer() {
    // a2h = *(r5+rn5) || *(r5+rn5) = a2h; then read on both sides of retirement.
    let read = [0x31ac0a, NOP[1]];
    let later = [NOP[0], 0x31ac1a];
    let code = [[0x31acaa, 0x3164b4], read, later];
    let init = [("r5", 0xffff), ("rn5", 3), ("pacfg", 0x400), ("a2h", 0x4123)];
    let m = Machine::new(&code, &init, &[(2, 0x8156)]).run(3);
    assert_eq!((m.get("r5"), m.get("rn5")), (0xffff, 3));
    assert_eq!((m.get("a2h"), m.get("a0l")), (0x8156, 0x8156));
    assert_eq!((m.get("a1l"), m.word(2)), (0x4123, 0x4123));
}

#[test]
fn an_indexed_access_neither_consumes_nor_supplies_a_step() {
    let init = [("r0", 0x403), ("rn0", 3), ("pacfg", 3), ("rl0", 0x400), ("rm0", 3)];
    let words = [(0x403, 7), (0x406, 9)];
    for (step, end) in [(0x31a420, 0x400), (0x31a410, 0x402)] {
        for pair in [[step, 0x31ac10], [0x31ac10, step]] {
            let m = Machine::new(&[pair], &init, &words).run(1);
            assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r0")), (7, 9, end));
        }
    }
}

#[test]
fn indexed_load_reads_the_old_index_until_the_pop_reaches_d2() {
    let code = [[0x302610, 0x31ac00], [0x31ac10, NOP[1]], [0x31ac20, NOP[1]], [0x31ac30, NOP[1]]];
    let init = [("r0", 0x400), ("rn0", 3), ("sp", 0x800)];
    let m = Machine::new(&code, &init, &[(0x801, 6), (0x403, 7), (0x406, 9)]).run(4);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.get("a2l"), m.get("a3l")), (7, 7, 7, 9));
}

#[test]
fn a_pointer_store_samples_data_before_the_step_and_shares_the_read_port() {
    // *r1++ = r1 || *r1++ = rn7
    let code = [[0x314442, 0x31445e], NOP, NOP];
    let init = [("r1", 0x400), ("rn7", 0x4567)];
    let m = Machine::new(&code, &init, &[]).run(3);
    assert_eq!((m.word(0x400), m.word(0x401), m.get("r1")), (0x400, 0x4567, 0x402));

    // Two data reads from the lower pointer bank both give zero.
    let code = [[0x314442, 0x31a004], NOP, NOP];
    let init = [("r1", 0x400), ("r2", 0x1234), ("a0l", 7)];
    let m = Machine::new(&code, &init, &[(0x400, 0xaaaa)]).run(3);
    assert_eq!((m.word(0x400), m.get("a0l"), m.get("r1")), (0, 0, 0x401));
}

#[test]
fn a_resumed_of_read_uses_only_the_saved_half() {
    for i in 0..6 {
        for high in [false, true] {
            let name = format!("a{i}{}", if high { 'h' } else { 'l' });
            let prior = format!("ofA{}", &name[1..]);
            let program = [[word_move(REG_HALF, 0, i + if high { 8 } else { 0 }), NOP[1]], NOP, NOP];
            let bit = 1 << (2 * i + u32::from(high));
            for (valid, expected) in [(bit, 0x1234), (0x1fff ^ bit, 0x6789)] {
                let m = Machine::new(&program, &[(&name, 0x6789), (&prior, 0x1234), ("ofValid", valid)], &[])
                    .run(program.len());
                assert_eq!(m.get("r0"), expected, "{name} mask {valid:x}");
            }
        }
    }
    for (valid, expected) in [(0x1000, 0x1234), (0x0fff, 0x6789)] {
        let init = [("sp", 0x700), ("minmax", 0x6789), ("ofMinmax", 0x1234), ("ofValid", valid)];
        let m = Machine::new(&[PUSH_MINMAX, NOP, NOP], &init, &[]).run(3);
        assert_eq!(m.word(0x700), expected);
    }
}

#[test]
fn a_pointer_move_reads_in_of_and_reaches_d2_three_issues_later() {
    let produce = [0x318006, NOP[1]]; // a0l = 3
    let copy = [0x313400, NOP[1]]; // r0 = a0l
    for (gap, value) in [(0, 5), (1, 3)] {
        let mut code = [NOP, NOP, copy, [0x31a040, NOP[1]], [0x31a080, NOP[1]], [0x31a0c0, NOP[1]]];
        code[1 - gap] = produce;
        let m = Machine::new(&code, &[("a0l", 5), ("r0", 7)], &[]).run(code.len());
        assert_eq!((m.get("a1l"), m.get("a2l"), m.get("a3l")), (7, 7, value));
    }
}

#[test]
fn both_pointer_write_ports_sample_before_arbitration() {
    let init = [("a1l", 0x111), ("a2l", 0x222), ("r1", 0x410), ("r6", 0x411), ("r2", 7), ("sp", 0x800)];
    let data = [(0x410, 0x111), (0x411, 0x222), (0x801, 0x333), (0x802, 0x444)];
    for (pair, other, expected) in [
        ([0x313442, 0x3134c4], "r6", (0x111, 0x222)), // r2 and r6
        ([0x313442, 0x313464], "r3", (0, 0)),
        ([0x312882, 0x3128cc], "r3", (0, 0)), // loads through r1 and r6
        ([0x313442, 0x313544], "rn2", (0, 0)),
        ([0x313442, 0x313744], "minmax", (0, 0)),
        // Pop sharing is inferred from the same write-port rule.
        ([0x302604, 0x313464], "r3", (0, 0)),
        ([0x313442, 0x302606], "r3", (0, 0)),
        ([0x303040, 0x313464], "r4", (0, 0x333)), // pop(r2,r4) and write r3
        ([0x313442, 0x303060], "r4", (0, 0x333)),
    ] {
        let m = Machine::new(&[pair], &init, &data).run(1);
        assert_eq!((m.get("r2"), m.get(other)), expected, "{pair:x?}");
        if pair.contains(&0x302604) || pair.contains(&0x302606) {
            assert_eq!(m.get("sp"), 0x801);
        }
    }
    let code = [[0x313442, 0x313444], [0x31a004, NOP[1]], NOP, [0x31a044, NOP[1]]];
    let m = Machine::new(&code, &init, &data).run(4);
    assert_eq!((m.get("a0l"), m.get("a1l")), (7, 0));
}

#[test]
fn narrow_load_steps_before_writing_the_same_pointer() {
    let code = [[0x312862, NOP[1]], [0x31a002, NOP[1]], [0x31a042, NOP[1]], [0x31a082, NOP[1]]];
    let m = Machine::new(&code, &[("r1", 0x410)], &[(0x410, 0x555)]).run(4);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.get("a2l")), (0x411, 0x411, 0x555));
}

#[test]
fn factor_loads_and_minmax_do_not_set_accumulator_flags() {
    let code = [[0x31a582, 0x31a5cc], [0x313742, NOP[1]], [0x302734, NOP[1]], NOP, NOP];
    let init = [("r1", 0x410), ("r6", 0x411), ("a1l", 0x789), ("sp", 0x800), ("est", 0x123)];
    let m = Machine::new(&code, &init, &[(0x410, 0x111), (0x411, 0x222)]).run(5);
    assert_eq!((m.get("ff1"), m.get("ff2"), m.word(0x800)), (0x111, 0x222, 0x789));
    assert_eq!(m.get("est") & 0xfff, 0x123);
}

#[test]
fn divide_step_uses_both_the_exact_and_the_wrapped_sign() {
    let max = 0x7fffffffff;
    let min = 0x8000000000;
    for (a, b, rest, bit) in [(max, min, 0xfffffffffe, 0), (min, max, 0, 1), (5, 5, 0, 1), (4, 5, 8, 0)] {
        let init = [("a1", a), ("a2", b), ("est", 0x369), ("btr1", 0x8765), ("btr2", 3)];
        for (side, pair) in [[0x302414, NOP[1]], [NOP[0], 0x302414]].into_iter().enumerate() {
            let m = Machine::new(&[pair], &init, &[]).run(1);
            assert_eq!((m.get("a1"), m.get("est") & 0xfff), (rest, 0x369));
            let histories = if side == 0 { (0xeca | bit, 3) } else { (0x8765, 6 | bit) };
            assert_eq!((m.get("btr1"), m.get("btr2")), histories);
        }
    }
}

#[test]
fn full_divide_reuses_the_old_value_and_advances_history_each_pass() {
    let pair = full(0xc32000, ACC, ACC + 1, 0);
    let init = [("a0", 5), ("a1", 3), ("btr1", 7)];
    let m = Machine::new(&[[0x2bc003, NOP[1]], pair, NOP], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("btr1")), (4, 62));
    let same = full(0xc32000, ACC, ACC, 0);
    let m = Machine::new(&[same], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("btr1")), (0, 15));
    let overflow = [("a0", 0x7fffffffff), ("a1", 0x8000000000), ("btr1", 7)];
    let m = Machine::new(&[pair], &overflow, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("btr1")), (0xfffffffffe, 14));
}

#[test]
fn full_divide_selects_history_independently_of_the_gate() {
    for bank in 0..2 {
        let op = 0xc32000 | bank << 10;
        let pair = full(op, ACC, ACC + 1, 0);
        assert_eq!(full_text(pair, &[]), format!("btr{} = a0 / a1", bank + 1));
        let init = [("a0", 5), ("a1", 3), ("btr1", 7), ("btr2", 9), ("est", 0x369)];
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("a1"), m.get("est") & 0xfff), (4, 3, 0x369));
        let shifted = if bank == 0 { (15, 9) } else { (7, 19) };
        assert_eq!((m.get("btr1"), m.get("btr2")), shifted);
        for gate in 0..2 {
            for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
                let (mut d1, mut ex) = ([!early; 2], [!current; 2]);
                (d1[gate], ex[gate]) = (early, current);
                let mut state = guarded_state(0x2000, d1, ex).to_vec();
                state.extend([("a0", 5), ("r1", 0x400), ("btr1", 7), ("btr2", 9)]);
                let mut pair = full(op, ACC, LONG + INCREMENT + 1, 0);
                pair[0] = (pair[0] & 0x3fffff) | (gate as u32) << 22;
                let m = Machine::new(&[pair], &state, &[(0x400, 3), (0x401, 0)]).run(1);
                assert_eq!(m.get("r1"), if early { 0x402 } else { 0x400 });
                assert_eq!(m.get("est"), state[3].1);
                assert_eq!(m.get("a0"), if early && current { 4 } else { 5 });
                assert_eq!((m.get("btr1"), m.get("btr2")), if early && current { shifted } else { (7, 9) });
            }
        }
    }
}

/// One divide step on 40 bits, from the definition: subtract the divisor in
/// bits 30 to 15, keep the difference unless it is negative, shift the bit in.
fn low_step(value: i64, divisor: i16) -> i64 {
    let rest = value - (i64::from(divisor) << 15);
    let next = if rest >= 0 { rest << 1 | 1 } else { value << 1 };
    next << 24 >> 24
}

#[test]
fn a_full_divide_by_a_word_keeps_the_quotient_in_the_dividend() {
    const DIVIDE: u32 = 0xc30000;
    assert_eq!(full(DIVIDE, ACC + 3, RN, 0), [0xa80000, 0xc3022e]);
    assert_eq!(full_text(full(DIVIDE, ACC + 3, RN, 0), &[]), "a3 /= rn0");
    let init = [("a3", 0x20000), ("rn0", 3), ("r1", 0x400), ("rn1", 0x20), ("a1h", 5), ("ff2", 2), ("est", 0x369), ("btr1", 7), ("btr2", 9)];
    let words = [(0x400, 3), (0x402, 4), (0x420, 1), (0x500, 6)];
    for (value, low, divisor, r1) in [
        (RN, 0, 3, 0x400), (R + 1, 0, 0x400, 0x400), (HIGH + 1, 0, 5, 0x400), (0x97, 0, 2, 0x400),
        (PLAIN + 1, 0, 3, 0x400), (INCREMENT + 1, 0, 3, 0x401), (STEP_INDEX + 1, 0, 3, 0x420),
        (DISPLACED + 1, 2, 4, 0x400), (STEP_BY + 1, 0xfe, 3, 0x3fe), (INDEXED + 1, 0, 1, 0x400), (FIXED, 0x500, 6, 0x400),
    ] {
        let m = Machine::new(&[full(DIVIDE, ACC + 3, value, low)], &init, &words).run(1);
        assert_eq!(m.get("a3"), low_step(0x20000, divisor) as u64 & 0xff_ffff_ffff, "{value:x}");
        assert_eq!((m.get("r1"), m.get("est") & 0xfff, m.get("btr1"), m.get("btr2")), (r1, 0x369, 7, 9), "{value:x}");
    }
    // a3 <<= 16 || repeat (15) single, as a routine for 16-bit fractions starts.
    for (dividend, divisor) in [(0x1234_i64, 0x4321_i16), (0x7ffe, 0x7fff), (1, 3), (0, 9)] {
        let code = [[0x3e1b20, 0x2bc00f], full(DIVIDE, ACC + 3, RN, 0), NOP];
        let m = Machine::new(&code, &[("a3", dividend as u64), ("rn0", divisor as u64)], &[]).run(1);
        let want = (0..15).fold(dividend << 16, |value, _| low_step(value, divisor));
        assert_eq!(m.get("a3"), want as u64 & 0xff_ffff_ffff, "{dividend:x} {divisor:x}");
        assert_eq!(m.get("a3l"), (dividend << 15) as u64 / divisor as u64, "{dividend:x} {divisor:x}");
    }
    // A pointer loaded from DATA arrives after three issues.
    for distance in 1..=4 {
        let code = apart(full(MOVE, RN, FIXED, 0x402), distance, full(DIVIDE, ACC + 3, RN, 0));
        let m = Machine::new(&code, &init, &words).run(distance + 1);
        let divisor = if distance < 3 { 3 } else { 4 };
        assert_eq!(m.get("a3") as i64, low_step(0x20000, divisor), "distance {distance}");
    }
    for gate in 0..2 {
        for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
            let (mut d1, mut ex) = ([!early; 2], [!current; 2]);
            (d1[gate], ex[gate]) = (early, current);
            let mut state = guarded_state(0x2000, d1, ex).to_vec();
            state.extend([("a3", 0x20000), ("r1", 0x400)]);
            let m = Machine::new(&[gated(full(DIVIDE, ACC + 3, INCREMENT + 1, 0), gate as u32)], &state, &words).run(1);
            let want = if early && current { low_step(0x20000, 3) } else { 0x20000 };
            assert_eq!((m.get("r1"), m.get("a3") as i64), (0x400 + u64::from(early), want), "{gate} {early} {current}");
        }
    }
    // Not a word, not an accumulator, no known register, or reserved bits.
    for word in [
        full(DIVIDE, ACC + 3, ACC, 0), full(DIVIDE, ACC + 3, LONG, 0), full(DIVIDE, ACC + 3, 0x8f, 3), full(DIVIDE, ACC + 3, 0xb8, 0),
        full(DIVIDE, ACC + 3, 0x96 + 8, 0), full(DIVIDE, LOW, RN, 0), full(DIVIDE, ACC + 6, RN, 0), full(DIVIDE | 1 << 10, ACC, RN, 0),
        full(DIVIDE | 1 << 11, ACC, RN, 0), full(DIVIDE | 1 << 12, ACC, RN, 0),
    ] {
        let result = Machine::new(&[word], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn a_guarded_divide_steps_in_d1_but_updates_both_results_in_ex() {
    for side in 0..2 {
        for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
            let (mut d1, mut ex) = ([!early; 2], [!current; 2]);
            (d1[side], ex[side]) = (early, current);
            let mut init = guarded_state(0x2000, d1, ex).to_vec();
            let est = init[3].1;
            let open = early && current;
            init.extend([("a0", 0x20000), ("a1", 3), ("r0", 0x400), ("btr1", 7), ("btr2", 9)]);
            let run = |word| Machine::new(&[on_side(side, word)], &init, &[(0x400, 3)]).run(1);
            // a0 /= *r0++: the quotient bit goes straight into a0.
            let m = run(0x302021);
            assert_eq!(m.get("r0"), 0x400 + u64::from(early));
            assert_eq!(m.get("a0"), if open { 0x10001 } else { 0x20000 });
            assert_eq!((m.get("btr1"), m.get("btr2"), m.get("est")), (7, 9, est));
            // btr = a0 / a1: the quotient bit goes only to this side's history.
            let m = run(0x302403);
            assert_eq!(m.get("a0"), if open { 0x3fffa } else { 0x20000 });
            assert_eq!(m.get("btr1"), if open && side == 0 { 15 } else { 7 });
            assert_eq!(m.get("btr2"), if open && side == 1 { 19 } else { 9 });
            assert_eq!(m.get("est"), est);
        }
    }
}

#[test]
fn a_guarded_divide_refuses_a_second_writer_of_the_dividend() {
    for pair in [[0x302403, 0x302302], [0x302302, 0x302403], [0x302303, 0x302403]] {
        let mut machine = Machine::new(&[pair], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn the_quotient_enters_the_low_half_after_sixteen_steps() {
    let code = [[0x2bc010, NOP[1]], [0x302302, NOP[1]]];
    let m = Machine::new(&code, &[("a0", 100), ("a1l", 7)], &[]).run(1);
    assert_eq!((m.get("a0l"), m.get("a0h")), (100 / 7, 100 % 7));
    let m = Machine::new(&[[0x302302, 0x302434]], &[("a0", 0x7fffffffff), ("a1l", 0xffff), ("a3", 5), ("a2", 4)], &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a3"), m.get("btr2") & 1), (0xfffe, 2, 1));
}

#[test]
fn divide_word_sources_sample_before_writes_and_steps() {
    let init = [("a0", 0x20000), ("a1l", 3), ("r1", 0xffff), ("rn1", 3)];
    for (op, end) in [(0x302302, 0xffff), (0x302202, 0xffff), (0x302012, 2)] {
        let m = Machine::new(&[[0x31820a, op]], &init, &[(2, 3), (0xffff, 3)]).run(1);
        assert_eq!((m.get("a0"), m.get("a1l"), m.get("r1")), (0x10001, 5, end));
    }
    let m = Machine::new(&[[0x302512, NOP[1]]], &init, &[(0xffff, 4), (0, 0xffff)]).run(1);
    assert_eq!((m.get("a0"), m.get("r1"), m.get("btr1") & 1), (0x5fff8, 2, 1));
}

#[test]
fn register_products_take_signs_and_fraction_mode_from_their_own_issue() {
    let inputs = [("a1h", 16), ("a2h", 32), ("x1", 17), ("x2", 23)];
    for pair in [[0x30d600, 0x41679c], [0x41679c, 0x30d600]] {
        let m = Machine::new(&[pair], &inputs, &[]).run(1);
        assert_eq!((m.get("a3"), m.get("x1"), m.get("x2")), (1024, 17, 23));
    }
    let init = [("r0", 0xffff), ("r4", 0xffff), ("a1l", 0xffff), ("a0", 10), ("ff1", 3)];
    let m = Machine::new(&[[0x59d002, 0x496242]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (10u64.wrapping_sub(65535) & 0xffffffffff, 0xffffff0001));
    assert_eq!((m.get("x1"), m.get("x2")), (0xffff, 0xffff));
    let m = Machine::new(&[[0x5cd162, 0x42c302]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("x1"), m.get("a1l")), (13, 3, 0xffff));
}

#[test]
fn multiplier_flags_describe_the_sum_before_limiting() {
    for (op, mode, value, flags) in [
        (0x416114, 1, 0x80000000, 0x20),
        (0x416114, 5, 0x7fffffff, 0x24),
        (0x4d6114, 5, 0x80000000, 0x20),
        (0x42c114, 1, 0x8000, 0x24),
    ] {
        let init = [("a1l", 0x8000), ("a2l", 0x8000), ("ecfg", mode)];
        let m = Machine::new(&[[op, NOP[1]]], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("est") & 63), (value, flags));
    }
    let init = [("a1l", 1), ("a2l", 1), ("a0", 0x7fffffffff), ("a3", 0x8000000000)];
    let m = Machine::new(&[[0x58d114, 0x5cd714]], &init, &[]).run(1);
    assert_eq!(m.get("est") & 0xfff, 0x36 | (0x27 << 6));
}

#[test]
fn pointer_factors_read_in_d2_and_feed_x_in_the_next_issue() {
    for distance in 1..=3 {
        let mut code = vec![full(MOVE, R, FIXED, 0x400)];
        code.resize(distance, NOP);
        code.extend([[0x416002, NOP[1]], [0x416542, NOP[1]]]);
        let init = [("r0", 3), ("a1l", 5), ("x1", 41)];
        let m = Machine::new(&code, &init, &[(0x400, 7)]).run(code.len());
        let factor = if distance < 3 { 3 } else { 7 };
        assert_eq!((m.get("x1"), m.get("a0"), m.get("a2")), (factor, 5 * factor, 5 * factor));
    }
}

#[test]
fn rounded_products_limit_after_the_tie_and_clear_the_low_half() {
    let init = [("a1h", 0x100), ("a2h", 0x80), ("a3", 0x7fff0000), ("ecfg", 6)];
    let m = Machine::new(&[[0x50d79c, 0x55619c]], &init, &[]).run(1);
    assert_eq!((m.get("a3"), m.get("a0"), m.get("est") & 0x3f), (0x7fff0000, 0x10000, 0x24));
    let m = Machine::new(&[[0x51d79c, 0x56d19c]], &init, &[]).run(1);
    assert_eq!((m.get("a3"), m.get("a0h"), m.get("est") & 1), (0x7fff0000, 1, 1));
    let init = [("a1h", 0xffff), ("a2h", 2), ("a3", 0xfffffe0001), ("ecfg", 1)];
    for (op, expected) in [(0x33d79c, 0xfffffffffa), (0x52d79c, 0xfffffffffa), (0x53d79c, 0x3fffa)] {
        let m = Machine::new(&[[op, NOP[1]]], &init, &[]).run(1);
        assert_eq!(m.get("a3"), expected);
    }
}

#[test]
fn rounded_carry_and_overflow_include_the_rounding_increment() {
    let init = [("ff1", 0xffff), ("a2h", 0x4000), ("a3", 0x5555)];
    let m = Machine::new(&[[0x55676c, NOP[1]], [0x41614c, NOP[1]]], &init, &[]).run(1);
    assert_eq!((m.get("a3"), m.get("x1"), m.get("est") & 63), (0, 0xffff, 9));
    let init = [("a1h", 0x8000), ("a2h", 0x8000), ("ecfg", 1)];
    let m = Machine::new(&[[0x56c79c, NOP[1]]], &init, &[]).run(1);
    assert_eq!((m.get("a3l"), m.get("est") & 63), (0x8000, 0x24));
    let init = [("a1h", 1), ("a2h", 1), ("a3", 0x7fffffffff)];
    let m = Machine::new(&[[0x51d79c, NOP[1]]], &init, &[]).run(1);
    assert_eq!((m.get("a3"), m.get("est") & 63), (0x8000000000, 0x37));
}

#[test]
fn auxiliary_products_latch_only_the_first_factor() {
    let init = [("ff1", 0xffff), ("r5", 0xfffe), ("rn1", 5), ("x1", 7), ("x2", 11)];
    let m = Machine::new(&[[0x45508a, 0x415312]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a3"), m.get("x1"), m.get("x2")), (0xffffff0002, 55, 0xffff, 11));
    let m = Machine::new(&[[0x41504a, 0x415352]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a3"), m.get("x1"), m.get("x2")), (4, 25, 0xfffe, 5));
    let m = Machine::new(&[[0x41504a, 0x415312], [0x58e012, 0x5ce30a]], &init, &[]).run(2);
    assert_eq!((m.get("a0"), m.get("a3")), (0xfffffffffa, 77));
}

#[test]
fn a_repeated_memory_factor_updates_once_and_latches_the_loaded_word() {
    let init = [("r0", 0x400), ("x1", 9), ("x2", 7), ("ff1", 5)];
    let data = [(0x400, 0xffff), (0x401, 3)];
    let m = Machine::new(&[[0x45d060, 0x41d320]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("a3")), (0xffffff0001, 21));
    assert_eq!((m.get("r0"), m.get("x1"), m.get("x2")), (0x402, 0xffff, 7));
    let m = Machine::new(&[[0x41d0a0, 0x58eb60]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("a3")), (0xfffffffffb, 9));
    assert_eq!((m.get("r0"), m.get("x1"), m.get("x2")), (0x402, 5, 3));
}

#[test]
fn indexed_factors_use_the_linear_address_before_a_partner_step() {
    let init = [("r1", 0xffff), ("rn1", 3), ("x1", 7), ("x2", 5), ("ff2", 9), ("a3", 4)];
    let data = [(2, 0xfffe), (0xffff, 3)];
    let m = Machine::new(&[[0x41f412, 0x41d322]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("a3"), m.get("r1")), (4, 15, 0));
    assert_eq!((m.get("x1"), m.get("x2")), (0xfffe, 5));
    let m = Machine::new(&[[0x59f0f2, 0x43e802]], &init, &data).run(1);
    assert_eq!((m.get("a3"), m.get("a0l"), m.get("r1")), (4 + 9 * 65534, 0xffff, 0xffff));
    assert_eq!((m.get("x1"), m.get("x2")), (9, 5));
}

#[test]
fn the_empty_product_port_is_not_the_square_of_the_side_latch() {
    for x in [7, 0x7fff, 0xb003] {
        for mode in [0, 1] {
            let init = [("a0", 12), ("a3", 29), ("x1", x), ("x2", x), ("ecfg", mode)];
            let m = Machine::new(&[[0x415068, 0x58e368]], &init, &[]).run(1);
            assert_eq!((m.get("a0"), m.get("a3")), (0, 30));
            assert_eq!((m.get("x1"), m.get("x2")), (x, x));
            let m = Machine::new(&[[0x59e068, 0x4d5368]], &init, &[]).run(1);
            assert_eq!((m.get("a0"), m.get("a3")), (12, 0));
        }
    }
}

#[test]
fn mode_writes_reach_the_partner_before_it_limits_the_sum() {
    let inc = 0x21ac20; // a0l = inc(a0l), not inc(r0)
    for (mode, old, new) in [(0x302640, 0, 4), (0x30d604, 0, 4), (0x30c604, 4, 0), (0x30e604, 4, 0)] {
        for pair in [[mode, inc], [inc, mode]] {
            let code = [pair, [0x302740, NOP[1]], NOP, NOP];
            let m = Machine::new(&code, &[("ecfg", old), ("a0l", 0x7fff), ("sp", 0x403)], &[(0x404, 0xffc4)]).run(4);
            let saved = if mode == 0x302640 { 0x404 } else { 0x403 };
            assert_eq!((m.get("ecfg"), m.word(saved)), (new, new));
            assert_eq!(m.get("a0l"), if new == 4 { 0x7fff } else { 0x8000 });
        }
    }
    let m = Machine::new(&[[0x30d61e, NOP[1]], [NOP[0], 0x30f61e]], &[("ecfg", 5)], &[]).run(2);
    assert_eq!((m.get("ecfg"), m.get("est") & 0x200), (5, 0x200));
}

#[test]
fn a_push_saves_the_mode_from_before_a_bit_beside_it() {
    const PUSH: u32 = 0x302740; // push(ecfg)
    let init = |ecfg: u64| [("ecfg", ecfg), ("sp", 0x403), ("a0l", 0x7fff)];
    // clearbit, setbit, changebit and testbit of ecfg
    for (op, change) in [
        (0x30c600, (|old, bit| old & !bit) as fn(u64, u64) -> u64),
        (0x30d600, |old, bit| old | bit),
        (0x30e600, |old, bit| old ^ bit),
        (0x30f600, |old, _| old),
    ] {
        for bit in 0..6 {
            for old in [0, 0x15, 0x2a, 0x3f] {
                let word = op | bit << 1;
                for pair in [[PUSH, word], [word, PUSH]] {
                    let new = change(old, 1 << bit);
                    // The push of the next issue finds the changed word.
                    let m = Machine::new(&[pair, [PUSH, NOP[1]], NOP, NOP], &init(old), &[]).run(4);
                    let seen = (m.word(0x403), m.word(0x402), m.get("ecfg"), m.get("sp"));
                    assert_eq!(seen, (old, new, new, 0x401), "{pair:x?} from {old:x}");
                }
            }
        }
    }
    // push(ecfg) || setbit(ecfg,2); a0l = inc(a0l); pop(ecfg); a0l = inc(a0l): limited, then not.
    for pair in [[PUSH, 0x30d604], [0x30d604, PUSH]] {
        let inc = [0x21ac20, NOP[1]];
        let code = [pair, inc, NOP, [0x302640, NOP[1]], inc];
        let m = Machine::new(&code, &init(0), &[]).run(4);
        assert_eq!((m.get("a0l"), m.get("ecfg"), m.get("sp")), (0x7fff, 0, 0x403));
        let m = Machine::new(&code, &init(0), &[]).run(5);
        assert_eq!((m.get("a0l"), m.get("ecfg")), (0x8000, 0));
        // As two serial words the change stands an issue behind the push, or before it.
        let serial = [[pair[0] | 0x800000, pair[1]], NOP, NOP];
        let m = Machine::new(&serial, &init(0), &[]).run(4);
        assert_eq!((m.word(0x403), m.get("ecfg")), (if pair[0] == PUSH { 0 } else { 4 }, 4));
    }
}

#[test]
fn est_bits_write_one_flag_on_either_side() {
    for bit in 0..16 {
        let mask = (1u64 << bit) & 0x7fff;
        for (op, clear, set) in [(0x30c640, 0, 0), (0x30d640, mask, mask), (0x30e640, mask, 0)] {
            let word = op | bit << 1;
            for (old, new) in [(0x2a55 & !mask, clear), (0x55aa | mask, set)] {
                let expected = (old & !mask) | new;
                for side in 0..2 {
                    let m = Machine::new(&[on_side(side, word)], &sr1_state(old, 9), &[]).run(1);
                    assert_eq!((m.get("est"), m.get("ecfg")), (expected, 9), "{word:x} {old:x} {side}");
                }
            }
        }
    }
    // A serial pair changes both bits. A parallel pair has only one bit unit.
    let code = [[0xb0c644, 0x30d650]];
    let m = Machine::new(&code, &sr1_state(4, 0), &[]).run(2);
    assert_eq!(m.get("est"), 0x100);
    for other in [0x30d650, 0x30c602, 0x30f000] {
        for pair in [[0x30c644, other], [other, 0x30c644]] {
            let mut m = Machine::new(&[pair], &[], &[]);
            assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{pair:x?}");
        }
    }
}

#[test]
fn the_gate_of_an_est_change_is_the_early_one() {
    for side in 0..2 {
        for (op, bit) in [(0x30d645, 4), (0x30c651, 0x100), (0x30e64b, 0x20)] {
            for (early, current) in STAGES {
                let mut init = held_conditions(side, early, current);
                let (_, old) = init.iter_mut().find(|(name, _)| *name == "est").unwrap();
                if op == 0x30d645 {
                    *old &= !bit;
                }
                let old = *old;
                let m = Machine::new(&[on_side(side, op)], &init, &[]).run(1);
                assert_eq!(m.get("est"), if early { old ^ bit } else { old }, "{side} {op:x} {early} {current}");
            }
        }
        // Static and dynamic both ignore a false predicate on a status bit.
        for (mode, mask) in [(0x3000, 4), (0x1000, 4), (0x2000, 0)] {
            let mut code = [NOP; 7];
            code[6] = on_side(side, 0x30d645);
            let init = [("ccfg1", mode), ("ccfg2", mode), ("ctbl", 0), ("est", 0x40)];
            let m = Machine::new(&code, &init, &[]).run(7);
            assert_eq!(m.get("est"), 0x40 | mask, "{side} {mode:x}");
        }
    }
}

#[test]
fn a_status_edit_reaches_a_condition_before_a_store() {
    // if (eq1) goto 8, with Z1 changed from 0 to 1 or from 1 to 0.
    for (op, old, new) in [(0x30d646, 0x101, 0x109), (0x30c646, 0x109, 0x101)] {
        for side in 0..2 {
            for distance in 0..=4 {
                let mut code = [NOP; 8];
                code[0][side] = op;
                code[distance][1 - side] = 0x281c20;
                let m = Machine::new(&code, &sr1_state(old, 0), &[]).run(distance + 1);
                let z = (if distance == 0 { old } else { new }) & 8;
                let next = 2 * (distance + 1) as u64 + if z != 0 { 6 } else { 0 };
                assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3, "{op:x} {side} +{distance}");
                let mut code = [NOP; 7];
                code[0][side] = op;
                code[distance][1 - side] = 0x302742; // push(est)
                let mut init = sr1_state(old, 0);
                init.push(("sp", 0x402));
                let m = Machine::new(&code, &init, &[]).run(distance + 3);
                assert_eq!(m.word(0x402), if distance < 3 { old } else { new }, "{op:x} {side} +{distance}");
            }
        }
    }
}

#[test]
fn a_bit_of_est_follows_the_fft_clear_but_loses_to_a_pop() {
    for (op, after) in [(0x30c65c, 0), (0x30d65c, 0x4000), (0x30e65c, 0x4000)] {
        for old in [0x1102, 0x5102] {
            for pair in [[op, UPDATE_SR1], [UPDATE_SR1, op]] {
                let m = Machine::new(&[pair], &sr1_state(old, 3), &[]).run(1);
                assert_eq!((m.get("est"), m.get("ecfg")), (0x1102 | after, 3 | (old >> 9 & 0x20)), "{pair:x?} {old:x}");
            }
            for pair in [[op, 0x302642], [0x302642, op]] {
                let mut init = sr1_state(old, 3);
                init.push(("sp", 0x401));
                let word = 0x41 | (0x4000 ^ after);
                let m = Machine::new(&[pair], &init, &[(0x402, word)]).run(1);
                assert_eq!((m.get("est"), m.get("sp")), (word, 0x402), "{pair:x?} {old:x}");
            }
        }
    }
}

#[test]
fn a_condition_stops_a_mode_bit_in_full_mode_only() {
    let inc = 0x21ac20; // a0l = inc(a0l)
    for (op, old, new) in [(0x30c604, 4, 0), (0x30d604, 0, 4), (0x30e604, 0, 4), (0x30e604, 4, 0)] {
        // static, dynamic, full with a false and with a true condition
        for (mode, est, runs) in [(0x3000, 0, true), (0x1000, 0, true), (0x2000, 0, false), (0x2000, 0x3000, true)] {
            let left = if runs { new } else { old };
            for side in 0..2 {
                for partner in [0x302740, inc] {
                    let mut code = [NOP; 9];
                    code[6][side] = op | 1;
                    code[6][1 - side] = partner;
                    let init = [("ccfg1", mode), ("ccfg2", mode), ("ctbl", 0), ("est", est), ("ecfg", old), ("sp", 0x403), ("a0l", 0x7fff)];
                    let m = Machine::new(&code, &init, &[]).run(9);
                    assert_eq!(m.get("ecfg"), left, "{op:x} {mode:x} {est:x} side {side}");
                    if partner == inc {
                        assert_eq!(m.get("a0l"), if left == 4 { 0x7fff } else { 0x8000 });
                    } else {
                        assert_eq!((m.word(0x403), m.get("sp")), (old, 0x402));
                    }
                }
            }
        }
        // The condition is that of five issues ago, of the side of the word.
        for side in 0..2 {
            for (early, current) in STAGES {
                let mut init = held_conditions(side, early, current).to_vec();
                init.push(("ecfg", old));
                let m = Machine::new(&[on_side(side, op | 1)], &init, &[]).run(1);
                assert_eq!(m.get("ecfg"), if early { new } else { old }, "{op:x} side {side} {early} {current}");
            }
        }
    }
}

#[test]
fn a_mode_bit_refuses_a_second_writer_and_a_condition() {
    const POP: u32 = 0x302640; // pop(ecfg)
    let bits = [0x30c604, 0x30d604, 0x30e604, 0x30f604];
    let mut issues = vec![[0x302740; 2], [0x302740, POP], [POP, 0x302740]];
    for bit in bits {
        issues.extend([[bit, POP], [POP, bit]]);
        issues.extend(bits.map(|other| [bit, other]));
        issues.extend([[0x302741, bit], [bit, 0x302741]]); // ifexe push(ecfg)
        issues.extend([[UPDATE_SR1, bit | 1], [bit | 1, UPDATE_SR1], [bit | 1, POP], [POP, bit | 1]]);
    }
    issues.extend([[0x30f605, NOP[1]], [NOP[0], 0x30f605]]); // ifexe testbit(ecfg,2)
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

#[test]
fn a_stored_word_is_old_for_one_issue() {
    // *r4-- = r4; then three loads of the word.
    let load = |place| full(MOVE, place, FIXED, 0x100);
    let machine =
        Machine::new(&[full(MOVE, DECREMENT + 4, R + 4, 0), load(LOW), load(HIGH), load(LOW + 1)], &[("r4", 0x100)], &[(0x100, 0x55)])
            .run(4);
    assert_eq!((machine.get("a0l"), machine.get("a0h"), machine.get("a1l")), (0x55, 0x100, 0x100));
    assert_eq!(machine.get("r4"), 0xff);
}

#[test]
fn window_registers_and_their_use() {
    for (code, name, kept) in [
        (0xb0, "rl0", 0xffff), (0xb1, "rl2", 0xffff), (0xb2, "rm0", 0xfff), (0xb3, "rm2", 0xfff),
        (0xb4, "rl4", 0xffff), (0xb5, "rl6", 0xffff), (0xb6, "rm4", 0xfff), (0xb7, "rm6", 0xfff),
        (0xb8, "rf0", 0xffff), (0xbc, "rf4", 0xffff),
    ] {
        let machine =
            Machine::new(&[full(MOVE, code, FIXED, 0x100), NOP, NOP, full(MOVE, FIXED, code, 0x200), NOP, NOP], &[(name, 1)], &[(0x100, 0xf123)])
                .run(6);
        assert_eq!((machine.get(name), machine.word(0x200)), (0xf123 & kept, 0xf123 & kept), "{name}");
    }
    // A long step leaves the special window by one word. An indexed address ignores it.
    let window = [("r3", 0x105), ("rn3", 4), ("rl2", 0x100), ("rm2", 5), ("pacfg", 0xc0)];
    let words = [(0x105, 1), (0x106, 2), (0x109, 3)];
    let machine = Machine::new(&[full(MOVE, ACC, LONG + INCREMENT + 3, 0)], &window, &words).run(1);
    assert_eq!((machine.get("a0"), machine.get("r3")), (0x20001, 0x101));
    let machine = Machine::new(&[full(MOVE, ACC, INDEXED + 3, 0)], &window, &words).run(1);
    assert_eq!((machine.get("a0"), machine.get("r3")), (3, 0x105));
}

#[test]
fn accumulator_store_limits_before_selecting_the_high_word_and_wraps() {
    let store = full(MOVE, LONG + INCREMENT + 3, ACC + 1, 0);
    for (ecfg, acc, high, low, flags) in [
        (8, 0x0100000001, 0x7fff, 0xffff, 4),
        (8, 0xfeaaaaaaaa, 0x8000, 0, 4),
        (0x38, 0x0190001235, 0xc800, 0x91a, 0x4000),
        (0x10, 0x000001ffff, 1, 0xffff, 0),
    ] {
        let initial = [("a1", acc), ("r3", 0xffff), ("ecfg", ecfg)];
        let m = Machine::new(&[store, NOP, NOP], &initial, &[(0xffff, 77), (0, 88)]).run(3);
        assert_eq!((m.word(0xffff), m.word(0), m.get("r3")), (low, high, 1));
        assert_eq!((m.get("est"), m.get("a1")), (flags, acc));
        let word = full(MOVE, FIXED, ACC + 1, 0x110);
        let m = Machine::new(&[word, NOP, NOP], &initial, &[(0x110, 77)]).run(3);
        assert_eq!((m.word(0x110), m.get("est")), (high, flags));
    }
}

#[test]
fn a_stored_pointer_is_scaled_and_watched() {
    for (ecfg, value, stored, est) in [
        (0x00, 0x13aa, 0x13aa, 0), (0x10, 0x13aa, 0x13aa, 0x4000), (0x30, 0x13aa, 0x09d5, 0),
        (0x20, 0x8001, 0xc000, 0), (0x10, 0xf000, 0xf000, 0x4000), (0x10, 0xf400, 0xf400, 0),
    ] {
        let registers = [("r1", 0x300), ("r6", value), ("ecfg", ecfg), ("fftv", 3)];
        let machine = Machine::new(&[full(MOVE, PLAIN + 1, R + 6, 0), NOP, NOP], &registers, &[]).run(3);
        assert_eq!((machine.word(0x300), machine.get("est")), (stored, est), "ecfg {ecfg:x}, r6 {value:x}");
    }
}

fn long_load(acc: u32, mode: u32, pointer: u32) -> u32 {
    0x31d800 | acc << 7 | mode << 4 | pointer << 1
}

fn long_store(acc: u32, mode: u32, pointer: u32) -> u32 {
    0x31e800 | mode << 7 | pointer << 4 | acc << 1
}

fn on_side(side: usize, word: u32) -> [u32; 2] {
    let mut pair = NOP;
    pair[side] = word;
    pair
}

// Narrow word moves: an accumulator half, an address register or DATA.
const HALF_REG: u32 = 0x31a000;
const HALF_DATA: u32 = 0x31a400;
const REG_HALF: u32 = 0x313400;
const REG_DATA: u32 = 0x312800;
const DATA_REG: u32 = 0x314000;
const DATA_DATA: u32 = 0x314800;
// Address registers beyond r and rn.
const BOUNDS: [(u32, &str, u64); 10] = [
    (16, "rl0", 0xffff), (17, "rl2", 0xffff), (18, "rm0", 0xfff), (19, "rm2", 0xfff),
    (20, "rl4", 0xffff), (21, "rl6", 0xffff), (22, "rm4", 0xfff), (23, "rm6", 0xfff),
    (24, "rf0", 0xffff), (28, "rf4", 0xffff),
];
const MINMAX: u32 = 26;

fn word_move(form: u32, to: u32, from: u32) -> u32 {
    form | to << (if form == REG_HALF { 5 } else { 6 }) | from << 1
}

#[test]
fn a_moved_bound_is_old_for_two_issues() {
    let init = [("a1l", 0xf456), ("r1", 0x400), ("est", 0x123)];
    for (code, name, kept) in BOUNDS {
        for side in 0..=1 {
            let read = |half| on_side(side, word_move(HALF_REG, half, code));
            let store = |place| on_side(side, word_move(DATA_REG, place, code));
            for produce in [word_move(REG_HALF, code, 1), word_move(REG_DATA, code, 1)] {
                let mut init = init.to_vec();
                init.extend([(name, 0x123), ("r5", 0x500)]);
                let program = [on_side(side, produce), read(2), read(3), read(12)];
                let m = Machine::new(&program, &init, &[(0x400, 0xf456)]).run(1);
                assert_eq!(m.get("est") & 0xfff, 0x123);
                let m = Machine::new(&program, &init, &[(0x400, 0xf456)]).run(4);
                assert_eq!((m.get("a2l"), m.get("a3l"), m.get("a4h")), (0x123, 0x123, 0xf456 & kept), "{name}");
                // The store reads its data in D2 as well: *r5++ three times.
                let program = [on_side(side, produce), store(21), store(21), store(21), NOP, NOP];
                let m = Machine::new(&program, &init, &[(0x400, 0xf456)]).run(6);
                assert_eq!([0x500, 0x501, 0x502].map(|at| m.word(at)), [0x123, 0x123, 0xf456 & kept], "{name}");
            }
        }
    }
    // minmax has no D2 delay.
    for produce in [word_move(REG_DATA, MINMAX, 1), word_move(REG_HALF, MINMAX, 1)] {
        for side in 0..=1 {
            let read = on_side(1 - side, word_move(HALF_REG, 2, MINMAX));
            let m = Machine::new(&[on_side(side, produce), read], &init, &[(0x400, 0xf456)]).run(2);
            assert_eq!((m.get("minmax"), m.get("a2l")), (0xf456, 0xf456));
        }
    }
}

#[test]
fn a_bound_takes_the_half_from_before_the_preceding_issue() {
    let produce = [0x318206, NOP[1]]; // a1l = 3
    let copy = [word_move(REG_HALF, 17, 1), NOP[1]];
    for (code, value) in [([NOP, produce, copy], 5), ([produce, NOP, copy], 3)] {
        assert_eq!(Machine::new(&code, &[("a1l", 5), ("rl2", 7)], &[]).run(3).get("rl2"), value);
    }
    // Neither side of an exchange sees the other's result.
    let swap = [word_move(REG_HALF, 17, 1), word_move(HALF_REG, 1, 17)];
    let m = Machine::new(&[swap], &[("a1l", 0x8005), ("rl2", 7), ("est", 4)], &[]).run(1);
    // Of the right flags only those of a positive word: none.
    assert_eq!((m.get("a1l"), m.get("rl2"), m.get("est") & 0xfff), (7, 0x8005, 4));
}

#[test]
fn bounds_share_the_data_ports_of_their_pointer_group() {
    let init = [
        ("a1l", 0x111), ("a2l", 0x222), ("r1", 0x401), ("r2", 0x2222), ("r4", 0x400), ("r6", 0x6666),
        ("rm2", 0xa02), ("minmax", 0xc01),
    ];
    // *r4 = left || *r1 = right
    for (left, right, stored) in [
        (19, 2, (0, 0)), (2, 19, (0, 0)), (19, 19, (0, 0)), (MINMAX, 19, (0, 0)), (19, MINMAX, (0, 0)),
        (MINMAX, 2, (0, 0)), (19, 6, (0xa02, 0x6666)), (6, MINMAX, (0x6666, 0xc01)),
    ] {
        let pair = [word_move(DATA_REG, 4, left), word_move(DATA_REG, 1, right)];
        let m = Machine::new(&[pair, NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x400), m.word(0x401)), stored, "{left} {right}");
    }
    for (left, right, names, values) in [
        (19, 19, ("rm2", "rm2"), (0, 0)),
        (17, 3, ("rl2", "r3"), (0, 0)),
        (MINMAX, 18, ("minmax", "rm0"), (0, 0)),
        (17, 6, ("rl2", "r6"), (0x111, 0x222)),
    ] {
        let pair = [word_move(REG_HALF, left, 1), word_move(REG_HALF, right, 2)];
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!((m.get(names.0), m.get(names.1)), values, "{pair:x?}");
    }
}

#[test]
fn a_bound_and_a_copy_age_across_the_empty_clocks_of_a_jump() {
    // The producer is in the last filled slot of a jump to the fifth issue.
    let init = [("rl2", 7), ("r1", 0x400), ("r4", 0x500)];
    for (slots, bounds, words) in [
        (1, [9, 9, 9], [9, 9, 9]),
        (2, [7, 9, 9], [9, 9, 9]),
        (3, [7, 7, 9], [5, 9, 9]),
    ] {
        for (read, from, expected) in [(HALF_REG, 17, bounds), (HALF_DATA, 1, words)] {
            let read = |half| [word_move(read, half, from), NOP[1]];
            let mut code = [[0x2b0040 | (slots as u32) << 1, NOP[1]], NOP, NOP, NOP, read(2), read(3), read(4)];
            code[slots] = [word_move(REG_DATA, 17, 4), word_move(DATA_DATA, 1, 4)];
            let m = Machine::new(&code, &init, &[(0x400, 5), (0x500, 9)]).run(4);
            assert_eq!(["a2l", "a3l", "a4l"].map(|name| m.get(name)), expected, "{slots} slots");
        }
    }
}

#[test]
fn a_copy_steps_both_pointers_and_bypasses_store_scaling() {
    let init = [("r1", 0x400), ("rn1", 5), ("r4", 0x500), ("rn4", 0xfff0), ("ecfg", 0x30), ("fftv", 0), ("est", 0x3b)];
    for (to, first) in [(1, 0x400), (9, 0x405), (17, 0x401), (25, 0x3ff)] {
        for (from, second) in [(4, 0x500), (12, 0x4f0), (20, 0x501), (28, 0x4ff)] {
            for side in 0..=1 {
                let code = [on_side(side, word_move(DATA_DATA, to, from)), NOP, NOP];
                let m = Machine::new(&code, &init, &[(0x500, 0x8123)]).run(3);
                assert_eq!((m.word(0x400), m.get("r1"), m.get("r4")), (0x8123, first, second));
                assert_eq!(m.get("est") & 0x4fff, 0x3b);
            }
        }
    }
    // The next issue still loads the old word.
    let load = |half| [word_move(HALF_DATA, half, 1), NOP[1]];
    let code = [[word_move(DATA_DATA, 1, 4), NOP[1]], load(0), load(1)];
    let m = Machine::new(&code, &init, &[(0x400, 7), (0x500, 9)]).run(3);
    assert_eq!((m.get("a0l"), m.get("a1l")), (7, 9));
    // *r1 = *r4 || *r4 = *r1
    let code = [[word_move(DATA_DATA, 1, 4), word_move(DATA_DATA, 4, 1)], NOP, NOP];
    let m = Machine::new(&code, &init, &[(0x400, 7), (0x500, 9)]).run(3);
    assert_eq!((m.word(0x400), m.word(0x500)), (9, 7));
}

#[test]
fn a_copy_separates_the_steps_of_its_read_and_its_store() {
    let init = [("a1l", 7), ("r1", 0x400), ("r4", 0x500)];
    // One pointer in both places: two steps collide.
    for (to, from, end) in [(1, 17, 0x401), (17, 1, 0x401), (25, 1, 0x3ff), (17, 17, 0xffff), (25, 17, 0xffff)] {
        let m = Machine::new(&[[word_move(DATA_DATA, to, from), NOP[1]], NOP, NOP], &init, &[(0x400, 9)]).run(3);
        assert_eq!((m.word(0x400), m.get("r1")), (9, end), "{to} {from}");
    }
    // A store on the other side sees the step of the first store, whatever
    // way the read went.
    let copy = |to, from| word_move(DATA_DATA, to, from);
    let half = |mode: u32| 0x315022 | mode << 8; // *r1 = a1l
    for (pair, first, second, end) in [
        ([copy(25, 20), half(0)], (0x400, 9), (0x3ff, 7), 0x3ff),
        ([copy(25, 20), half(3)], (0x400, 9), (0x3ff, 7), 0x3fe),
        ([copy(17, 28), half(2)], (0x400, 9), (0x401, 7), 0x402),
        ([half(3), copy(1, 20)], (0x400, 7), (0x3ff, 9), 0x3ff),
    ] {
        let m = Machine::new(&[pair, NOP, NOP], &init, &[(0x500, 9)]).run(3);
        assert_eq!((m.word(first.0), m.word(second.0), m.get("r1")), (first.1, second.1, end), "{pair:x?}");
    }
    // a0l = *r4-- || *r1 = *r4
    let m = Machine::new(&[[word_move(HALF_DATA, 0, 28), copy(1, 4)], NOP, NOP], &init, &[(0x500, 9), (0x4ff, 8)]).run(3);
    assert_eq!((m.get("a0l"), m.word(0x400), m.get("r4")), (9, 8, 0x4ff));
}

#[test]
fn word_moves_without_a_known_result_do_not_execute() {
    let half = |code| word_move(HALF_REG, 0, code);
    let bound = |code| word_move(REG_HALF, code, 1);
    let mut words = vec![
        [0x31a1e2, NOP[1]], // ff2 = rl2
        [NOP[0], 0x31a1f0], // ff2 = rf0
        [word_move(HALF_REG, 6, MINMAX), NOP[1]],
        [0x31364c, NOP[1]], // rm0 = ff1
        [word_move(REG_HALF, 24, 14), NOP[1]],
        [0x312246, NOP[1]], // rn1 = r3
        [0x31201a, NOP[1]], // r0 = rn5
        [half(17), word_move(HALF_REG, 1, 2)], // no result for rl beside r2
        [half(24), word_move(HALF_REG, 1, MINMAX)],
        [bound(24), word_move(REG_HALF, 2, 2)], // or for a second write beside rf
        [word_move(REG_HALF, 2, 2), bound(24)],
        [bound(24), 0x303000], // pop(r0, r4)
        [0x303000, bound(24)],
        [bound(28), 0x303000],
        [0x303000, bound(28)],
        [0x2c41fc, half(18)], // link(r0, -2)
        [0x2c41fc, half(MINMAX)],
        [0x303400, half(MINMAX)], // push(r0, r4)
        [0x303400, half(20)],
        [word_move(DATA_DATA, 1, 4), 0x303780], // push(a0)
        [word_move(DATA_DATA, 1, 2), word_move(HALF_DATA, 0, 3)], // three low addresses
    ];
    // sp, astatus, ff12 and the two empty codes.
    for code in [25, 27, 29, 30, 31] {
        words.extend([half(code), bound(code), word_move(DATA_REG, 1, code), word_move(REG_DATA, code, 1)].map(|word| [word, NOP[1]]));
    }
    for word in words {
        let result = Machine::new(&[word, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
    // In contrast to rn1 = r3, a move from a half into rn3 does write it.
    let m = Machine::new(&[[NOP[0], 0x313562]], &[("rn3", 9), ("a1l", 23)], &[]).run(1);
    assert_eq!(m.get("rn3"), 23);
    // The other pointer group stays available beside link(r0, -2).
    let m = Machine::new(&[[0x2c41fc, half(22)]], &[("rm4", 0x44), ("sp", 0x800)], &[]).run(1);
    assert_eq!(m.get("a0l"), 0x44);
}

#[test]
fn a_narrow_long_steps_by_two_and_crosses_the_end_of_data() {
    // a0 = *(long*)(r6+=rn6) and *(long*)r1 = a4, as an assembler writes them.
    assert_eq!(long_load(0, 1, 6), 0x31d81c);
    assert_eq!(long_store(4, 0, 1), 0x31e818);
    let words = [(0xffff, 0x5678), (0, 0x8234), (2, 0x3333), (3, 0x4444)];
    for side in 0..2 {
        for (pointer, index) in [("r1", "rn1"), ("r6", "rn6")] {
            let number = pointer[1..].parse().unwrap();
            for (mode, wide, flags, next) in [
                (0, 0xff82345678, 0x10, 0xffff),
                (1, 0xff82345678, 0x10, 2),
                (2, 0xff82345678, 0x10, 1),
                (3, 0xff82345678, 0x10, 0xfffd),
                (5, 0x44443333, 0, 0xffff),
            ] {
                let init = [
                    (pointer, 0xffff), (index, 3), ("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                    ("a5", 0x1122334455), ("ecfg", 0x3f),
                ];
                let m = Machine::new(&[on_side(side, long_load(5, mode, number))], &init, &words).run(1);
                assert_eq!((m.get("a5"), m.get(pointer), m.get(index)), (wide, next, 3), "mode {mode}, {pointer}");
                // The sticky L and the flags of the other side stay.
                let shift = 6 * side;
                assert_eq!(m.get("est"), 0x7fff & !(0x3b << shift) | flags << shift);

                let init = [(pointer, 0xffff), (index, 3), ("a5", 0x8765432100)];
                let code = [on_side(side, long_store(5, mode, number)), NOP, NOP];
                let at = if mode == 5 { 2 } else { 0xffff };
                let m = Machine::new(&code, &init, &words).run(2);
                assert_eq!((m.word(at), m.get(pointer)), (if mode == 5 { 0x3333 } else { 0x5678 }, next));
                let m = Machine::new(&code, &init, &words).run(3);
                assert_eq!((m.word(at), m.word((at + 1) & 0xffff)), (0x2100, 0x6543), "mode {mode}, {pointer}");
                assert_eq!((m.get("a5"), m.get("est")), (0x8765432100, 0));
            }
        }
    }
}

#[test]
fn a_narrow_long_corrects_the_step_but_not_its_second_word() {
    let words = [(0x105, 1), (0x106, 2), (0x100, 3), (0x101, 4), (0x8000, 5), (0x8001, 6)];
    for (setting, start, mode, value, next) in [
        (3, 0x105, 2, 0x20001, 0x101),
        (2, 0x105, 2, 0x20001, 0x101),
        (3, 0x100, 3, 0x40003, 0x104),
        (1, 0x8000, 1, 0x60005, 0x4000), // reversed carry
        (1, 0x8000, 2, 0x60005, 0x8002), // only an indexed step reverses it
        (0, 0x8000, 1, 0x60005, 0),
    ] {
        let init = [("r3", start), ("rn3", 0x8000), ("rl2", 0x100), ("rm2", 5), ("pacfg", setting << 6), ("a1", value)];
        let m = Machine::new(&[[long_load(0, mode, 3), NOP[1]]], &init, &words).run(1);
        assert_eq!((m.get("a0"), m.get("r3")), (value, next), "window {setting}, mode {mode}");
        let m = Machine::new(&[[NOP[0], long_store(1, mode, 3)], NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(start), m.word(start + 1)), (value & 0xffff, value >> 16));
        assert_eq!(m.get("r3"), next);
    }
}

#[test]
fn whole_accumulator_moves_watch_the_high_word_after_scaling() {
    // SR1 brings bit 32 down; moving a1h alone does not.
    for (acc, threshold, high, flags, half, half_flags) in [
        (0x00ffffffff, 2, 0x7fff, 0x4000, 0xffff, 0),
        (0xff00000000, 2, 0x8000, 0x4000, 0, 0),
        (0x007fffffff, 20, 0x3fff, 0, 0x3fff, 0),
        (0xff80000000, 20, 0xc000, 0, 0xc000, 0),
        (0x0080000000, 20, 0x4000, 0, 0xc000, 0),
        (0xff7fffffff, 16, 0xbfff, 0x4000, 0x3fff, 0),
        (0, 2, 0, 0, 0, 0),
        (0x007fffffff, 2, 0x3fff, 0x4000, 0x3fff, 0x4000),
    ] {
        let init = [("r4", 0x4901), ("a1", acc), ("fftv", threshold), ("ecfg", 0x30)];
        let low = acc >> 1 & 0xffff;
        for (op, first, second, est) in [
            (full(MOVE, LONG + FIXED, ACC + 1, 0x4901), low, high, flags),
            (full(MOVE, PLAIN + 4, ACC + 1, 0), high, 0x369c, flags),
            (full(MOVE, PLAIN + 4, HIGH + 1, 0), half, 0x369c, half_flags),
        ] {
            let m = Machine::new(&[op, NOP, NOP], &init, &[(0x4902, 0x369c)]).run(3);
            assert_eq!((m.word(0x4901), m.word(0x4902), m.get("est")), (first, second, est), "{op:x?} {acc:x}");
        }
        let unit = cl_mac(4, CL_X, CL_X, CL_ACC + 1, CL_PORT);
        for def in [one_alu(1, cl_alu(36, 17, 31, 24)), macs(unit, CL_NO_MAC), macs(CL_NO_MAC, unit)] {
            for long in [false, true] {
                let m = alu_machine(def, long, &init[1..], &[(0x401, 0x369c)]);
                let at = if long { 0x8000 } else { 0x400 };
                let expected = if long { (low, high, flags) } else { (high, 0x369c, flags) };
                assert_eq!((m.word(at), m.word(at + 1), m.get("est")), expected, "CLIW long={long} {acc:x}");
            }
        }
    }
}

#[test]
fn a_cliw_move_limits_only_without_sr1() {
    let def = one_alu(1, cl_alu(36, 17, 31, 24));
    for (acc, limited, shifted) in [(0x0080000000, 0x7fff, 0x4000), (0xff7fffffff, 0x8000, 0xbfff)] {
        for (ecfg, word, limit) in [(0x18, limited, 0x100), (0x38, shifted, 0)] {
            let m = alu_machine(def, false, &[("a1", acc), ("ecfg", ecfg)], &[(0x400, 0xaaaa)]);
            assert_eq!((m.word(0x400), m.get("est") & 0x104), (word, limit), "{acc:x} {ecfg:x}");
        }
    }
}

#[test]
fn a_scaled_long_store_reaches_push_est_after_two_empty_issues() {
    for acc in [0x00ffffffff, 0x007fffffff] {
        let init = [("a1", acc), ("fftv", 2), ("ecfg", 0x30), ("r4", 0x4901), ("sp", 0x402)];
        for gap in 0..6 {
            let mut code = [NOP; 9];
            code[0][0] = long_store(1, 0, 4);
            code[gap + 1][0] = 0x302742; // push(est)
            let m = Machine::new(&code, &init, &[(0x402, 0xabcd)]).run(gap + 4);
            assert_eq!(m.word(0x402), if gap < 2 { 0 } else { 0x4000 }, "gap={gap}");
        }
    }
}

#[test]
fn a_narrow_long_store_shifts_the_guard_into_the_high_word() {
    // The last two controls have bits 32 and 31 alike.
    let store = long_store(1, 0, 4);
    for (acc, high) in [
        (0x0080000000, 0x4000), (0x00ffffffff, 0x7fff), (0xff7fffffff, 0xbfff),
        (0x0100000000, 0x8000), (0xff80000000, 0xc000), (0x007fffffff, 0x3fff),
    ] {
        for (at, pair) in [
            (0x4901, on_side(0, store)), (0xc901, on_side(0, store)),
            (0x4901, on_side(1, store)), (0x4901, [store, 0x31aa46]), // a2l = a3l
        ] {
            for ecfg in [0, 0x20, 0x38] {
                let init = [("a1", acc), ("r4", at), ("ecfg", ecfg)];
                let data = [(at - 1, 0xbeef), (at, 0xaaaa), (at + 1, 0x5555), (at + 2, 0xcafe)];
                let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
                let expected = if ecfg == 0 { (acc & 0xffff, acc >> 16 & 0xffff) } else { (acc >> 1 & 0xffff, high) };
                assert_eq!((m.word(at), m.word(at + 1)), expected, "{acc:x} {pair:x?} ecfg={ecfg:x}");
                assert_eq!((m.word(at - 1), m.word(at + 2), m.get("a1")), (0xbeef, 0xcafe, acc));
            }
        }
    }
}

#[test]
fn a_narrow_long_store_marks_the_limit_on_its_own_side() {
    for side in 0..2 {
        let limited = 4 << (6 * side);
        for (ecfg, acc, high, low, flags) in [
            (8, 0x0100000001, 0x7fff, 0xffff, limited),
            (0xc, 0xfeaaaaaaaa, 0x8000, 0, limited),
            (8, 0xff80000000, 0x8000, 0, 0),
            (4, 0x0100000001, 0, 1, 0), // ALIM does not limit a move
            (0x38, 0x0190001235, 0xc800, 0x91a, 0x4000),
            (0x20, 0x0000000003, 0, 1, 0),
            (0x10, 0x000001ffff, 1, 0xffff, 0),
            (0x18, 0x0100000001, 0x7fff, 0xffff, limited),
            (0x18, 0x0104000001, 0x7fff, 0xffff, limited | 0x4000),
        ] {
            let code = [on_side(side, long_store(1, 2, 3)), NOP, NOP];
            let m = Machine::new(&code, &[("a1", acc), ("r3", 0x300), ("ecfg", ecfg)], &[]).run(3);
            assert_eq!((m.word(0x300), m.word(0x301), m.get("r3")), (low, high, 0x302), "ecfg {ecfg:x}, {acc:x}");
            assert_eq!((m.get("a1"), m.get("est")), (acc, flags), "ecfg {ecfg:x}, {acc:x}");
        }
    }
    // setbit(ecfg,3) already limits the store beside it.
    let init = [("a1", 0x0100000001), ("r3", 0x300)];
    let m = Machine::new(&[[0x30d606, long_store(1, 0, 3)], NOP, NOP], &init, &[]).run(3);
    assert_eq!((m.word(0x300), m.word(0x301), m.get("est")), (0xffff, 0x7fff, 0x100));
}

#[test]
fn a_narrow_long_reads_a_popped_pointer_and_index_after_three_issues() {
    let words = [(0x801, 0x20), (0x200, 1), (0x201, 2), (0x20, 3), (0x21, 4), (0x210, 5), (0x211, 6), (0x220, 7), (0x221, 8)];
    let init = [("sp", 0x800), ("r1", 0x200), ("rn1", 0x10), ("a3", 0x90008)];
    for (pop, mode, old, new, kept, landed) in [
        (0x302602, 0, 0x20001, 0x40003, 0x200, 0x20),
        (0x302612, 5, 0x60005, 0x80007, 0x210, 0x220),
    ] {
        for (distance, value, at) in [(1, old, kept), (2, old, kept), (3, new, landed)] {
            let mut code = [[pop, NOP[1]], NOP, NOP, NOP, NOP, NOP];
            code[distance] = [long_load(0, mode, 1), NOP[1]];
            let m = Machine::new(&code, &init, &words).run(4);
            assert_eq!(m.get("a0"), value, "{pop:x} at +{distance}");
            code[distance] = [NOP[0], long_store(3, mode, 1)];
            let m = Machine::new(&code, &init, &words).run(6);
            assert_eq!((m.word(at), m.word(at + 1)), (8, 9), "{pop:x} at +{distance}");
        }
    }
    // The pop lands after a step at distance one and with a step at distance two.
    for (distance, value, end) in [(1, 0x20001, 0x20), (2, 0x20001, 0xffff), (3, 0x40003, 0x22)] {
        let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP, NOP, NOP];
        code[distance] = [long_load(0, 2, 1), NOP[1]];
        let m = Machine::new(&code, &init, &words).run(6);
        assert_eq!((m.get("a0"), m.get("r1")), (value, end), "step at +{distance}");
    }
}

#[test]
fn each_half_of_a_narrow_long_store_is_old_for_one_issue() {
    let words = [(0x2ff, 0x10), (0x300, 0x11), (0x301, 0x12), (0x302, 0x13)];
    let init = [("a0", 0x77665544), ("a1l", 0x99), ("r1", 0x300), ("r2", 0x301), ("r5", 0x2ff), ("r6", 0x301)];
    for (pointer, old, new, late) in [
        (1, 0x120011, 0x77665544, 0x995544),
        (2, 0x130012, 0x137766, 0x130099),
        (5, 0x110010, 0x55440010, 0x55440010),
        (6, 0x130012, 0x137766, 0x130099),
    ] {
        // *(long*)r1 = a0; *r2 = a1l overwrites the high word one issue later.
        for (distance, value) in [(1, old), (2, new), (3, late)] {
            let mut code = [[long_store(0, 0, 1), NOP[1]], NOP, NOP, NOP];
            code[1] = [0x315042, NOP[1]];
            code[distance] = if distance == 1 { [long_load(2, 0, pointer), NOP[1]] } else { [NOP[0], long_load(2, 0, pointer)] };
            let m = Machine::new(&code, &init, &words).run(4);
            assert_eq!(m.get("a2"), value, "r{pointer} at +{distance}");
        }
    }
}

#[test]
fn an_accumulator_from_a_narrow_long_is_new_in_ex_and_old_in_of() {
    let init = [("r1", 0x300), ("a0", 5), ("r0", 9)];
    for (distance, copied) in [(1, 5), (2, 0x11)] {
        let mut code = [[long_load(0, 0, 1), 0x31aa20], [0x31aa40, NOP[1]], NOP];
        code[distance][1] = 0x313400; // r0 = a0l
        let m = Machine::new(&code, &init, &[(0x300, 0x11), (0x301, 0x12)]).run(3);
        // a1l = a0l beside the load, a2l = a0l one issue later.
        assert_eq!((m.get("a1l"), m.get("a2l"), m.get("r0")), (5, 0x11, copied), "+{distance}");
    }
}

#[test]
fn narrow_long_pairs_sample_before_either_side_writes() {
    let words = [(0x300, 0x11), (0x301, 0x8012), (0x8400, 0x21), (0x8401, 0x22)];
    let init = [("r4", 0), ("a0", 0x3344), ("a2l", 0xc03), ("r1", 0x300), ("r5", 0x300), ("r6", 0x8400), ("sp", 0x800)];
    // Exchange a0 with one long word through both pointer banks.
    for side in 0..2 {
        let mut pair = [long_store(0, 2, 1), long_load(0, 3, 5)];
        if side == 1 {
            pair.swap(0, 1);
        }
        let m = Machine::new(&[pair, NOP, NOP], &init, &words).run(3);
        assert_eq!((m.get("a0"), m.word(0x300), m.word(0x301)), (0xff80120011, 0x3344, 0));
        assert_eq!((m.get("r1"), m.get("r5")), (0x302, 0x2fe));
    }
    let m = Machine::new(&[[long_load(0, 1, 1), long_load(1, 2, 6)]], &init, &words).run(1);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("r6")), (0xff80120011, 0x220021, 0x8402));
    assert_eq!(m.get("est"), 0x10);
    // The right side wins one destination. A half also replaces the rest.
    for (pair, value) in [
        ([long_load(0, 0, 1), 0x31aa04], 0xc03),
        ([0x31aa04, long_load(0, 0, 1)], 0xff80120011),
        ([long_load(0, 0, 1), long_load(0, 0, 6)], 0x220021),
    ] {
        let m = Machine::new(&[pair], &init, &words).run(1);
        assert_eq!(m.get("a0"), value, "{pair:x?}");
    }
    // A register read, a step in the other bank and one stack word fit beside a long.
    let m = Machine::new(&[[long_load(0, 0, 1), 0x31a082], [long_store(0, 0, 1), 0x2c8010], NOP], &init, &words).run(2);
    assert_eq!((m.get("a2l"), m.get("r4")), (0x300, 1));
    let m = Machine::new(&[[long_store(0, 0, 1), 0x302664], NOP, NOP], &init, &[(0x801, 0x55)]).run(3);
    assert_eq!((m.get("a2l"), m.get("sp"), m.word(0x300)), (0x55, 0x801, 0x3344));
    let m = Machine::new(&[[0x302764, long_load(2, 0, 1)], NOP, NOP], &init, &words).run(3);
    assert_eq!((m.get("a2"), m.get("sp"), m.word(0x800)), (0xff80120011, 0x7ff, 0xc03));
}

#[test]
fn lone_narrow_longs_are_two_issues_with_left_flags() {
    let init = [("r1", 0x300), ("r2", 0x500), ("a3", 0x0100000000), ("ecfg", 8)];
    let words = [(0x300, 0x11), (0x301, 0x12)];
    let code = [[0x800000 | long_load(0, 2, 1), long_store(0, 2, 2)], [0x800000 | long_store(3, 0, 1), long_store(3, 0, 2)], NOP, NOP];
    let m = Machine::new(&code, &init, &words).run(2);
    assert_eq!((m.get("a0"), m.get("r1"), m.get("r2"), m.get("est")), (0x120011, 0x302, 0x502, 0));
    let m = Machine::new(&code, &init, &words).run(6);
    assert_eq!((m.word(0x500), m.word(0x501)), (0x11, 0x12));
    assert_eq!((m.word(0x302), m.word(0x303), m.word(0x503), m.get("est")), (0xffff, 0x7fff, 0x7fff, 4));
}

#[test]
fn empty_transfer_clocks_retire_a_narrow_long_store() {
    let init = [("r1", 0x300), ("a0", 0x770066)];
    for (slots, first) in [(3, 0x120011), (2, 0x770066), (1, 0x770066)] {
        // goto 10 with the store in its last slot, then two loads.
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = [long_store(0, 0, 1), NOP[1]];
        code[5][0] = long_load(1, 0, 1);
        code[6][1] = long_load(2, 0, 1);
        let m = Machine::new(&code, &init, &[(0x300, 0x11), (0x301, 0x12)]).run(3);
        assert_eq!((m.get("a1"), m.get("a2")), (first, 0x770066), "{slots} slots");
    }
}

#[test]
fn a_copy_from_the_other_bank_fits_beside_a_narrow_long() {
    let copy = |target: u32, source: u32| 0x2c3800 | target << 6 | source << 1;
    let init = [
        ("r0", 0x300), ("r1", 0x900), ("r2", 0x700), ("r5", 0x400), ("rn5", 6), ("rn4", 0), ("a0", 0x80010002), ("a1", 0x30004), ("ecfg", 0),
    ];
    let words = [(0x300, 0x11), (0x301, 0x8012), (0x400, 5), (0x700, 6)];
    // a2 = *(long*)r0++ || r2 == r5
    let load = [long_load(2, 2, 0), copy(2, 5)];
    assert_eq!(load, [0x31d920, 0x2c388a]);
    assert_eq!(full_text(load, &[]), "a2 = *(long*)r0++ || r2 == r5");
    // *(long*)r5++ = a1 || rn5 == r1
    let store = [long_store(1, 2, 5), copy(13, 1)];
    assert_eq!(store, [0x31e952, 0x2c3b42]);
    // *(long*)(r5+rn5) = a0 || rn4 == r2, and the same with rn5 as the target.
    let indexed = [long_store(0, 5, 5), copy(12, 2)];
    assert_eq!(indexed, [0x31ead0, 0x2c3b04]);
    let own_index = [long_store(0, 5, 5), copy(13, 2)];
    for swap in [false, true] {
        let run = |mut issue: [u32; 2]| {
            if swap {
                issue.swap(0, 1);
            }
            // The copy is new in the next issue: a3l = *r2, a5h = rn5.
            Machine::new(&[issue, [0x31a4c4, 0x31a35a], NOP, NOP], &init, &words).run(4)
        };
        let m = run(load);
        assert_eq!((m.get("a2"), m.get("r0"), m.get("r2"), m.get("r5")), (0xff80120011, 0x302, 0x400, 0x400), "{swap}");
        assert_eq!(m.get("a3l"), 5, "{swap}");
        let m = run(store);
        assert_eq!((m.word(0x400), m.word(0x401), m.get("r5"), m.get("rn5")), (4, 3, 0x402, 0x900), "{swap}");
        assert_eq!(m.get("a5h"), 0x900, "{swap}");
        let m = run(indexed);
        assert_eq!((m.word(0x406), m.word(0x407), m.get("r5"), m.get("rn4"), m.get("rn5")), (2, 0x8001, 0x400, 0x700, 6), "{swap}");
        let m = run(own_index);
        assert_eq!((m.word(0x406), m.word(0x407), m.get("rn5")), (2, 0x8001, 0x700), "{swap}");
        // A pointer from three units or one written twice has no known result.
        for refused in [
            [long_load(2, 2, 0), copy(2, 1)], [long_load(2, 2, 0), copy(0, 5)], [long_load(2, 0, 0), copy(0, 5)],
            [long_store(1, 2, 5), copy(5, 1)], [long_store(1, 5, 5), copy(12, 6)],
        ] {
            let issue = if swap { [refused[1], refused[0]] } else { refused };
            let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
        }
    }
}

#[test]
fn a_narrow_long_refuses_another_address_in_its_bank_and_a_third_store() {
    let mut words = vec![];
    for long in [long_load(1, 0, 1), long_load(1, 2, 1), long_store(1, 0, 1), long_store(1, 1, 1), long_load(1, 5, 1)] {
        for other in [
            long_load(0, 0, 2),
            long_store(0, 0, 1),
            0x31a402,     // a0l = *r1
            0x31ac04,     // a0l = *(r2+rn2)
            0x315040,     // *r2 = a0l
            0x2c8040,     // r1++
            0x310402,     // r2 = 1
            0x311002,     // rn0 = 1
            0x2c386a,     // r1 == r5+1
            0x2c3e00,     // r0 == sp
            0x2c3c02,     // sp == r1
            0x2c43fe,     // link(r1, -1)
        ] {
            words.extend([[long, other], [other, long]]);
        }
    }
    for other in [
        long_store(0, 0, 5),
        0x3150a0, // *r5 = a0l
        0x302760, // push(a0l)
        0x302740, // push(ecfg)
        0x302752, // push(gb1)
        0x302708, // push(r4)
        0x302730, // push(rf0)
        0x302734, // push(minmax)
        0x303780, // push(a0)
        0x30378c, // push(ff12)
        0x2c4bfe, // link(r5, -1)
        0x2b2032, // call
        0x28a020, // if (..) call
        0x2bcb00, // callabs(a0)
    ] {
        words.extend([[long_store(1, 0, 1), other], [other, long_store(1, 0, 1)]]);
    }
    for word in [
        long_load(6, 0, 1), long_load(7, 0, 1), long_store(6, 0, 1), long_store(7, 0, 1),
    ] {
        words.extend([on_side(0, word), on_side(1, word)]);
    }
    for mode in [4, 6, 7] {
        words.extend([on_side(0, long_load(0, mode, 1)), on_side(1, long_store(0, mode, 1))]);
    }
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn other_operands_and_reserved_bits_have_no_effects() {
    let load = full(MOVE, LOW, FIXED, 0x100);
    let mut words = vec![
        full(0xc32800, ACC, ACC + 1, 0), // reserved divide bits
        full(0xc33000, ACC, ACC + 1, 0),
        [0x2d8000, NOP[1]], // no selection
        [0x2d9800, NOP[1]], // reserved clear selector
        [0x2d8800, 0x2d9000], // two clears of a0
        [0x2d8200, 0x31aa20], // clear and write a1l
        [0x2d8800, 0x21bc02], // clear and increment a0
        [0x318003, 0x31a200], // gated a0l and a0h
        [0x31c003, 0x31a000], // gated a0 and a0l
        [0x31802e, 0x2d8800], // write a0l and clear
        [NOP[1], 0x304402], // exp is left only
        [0x30f000, 0x30f002], // one bit unit
        [0x2bc000, NOP[1]], // zero immediate repeat
        [0x2a0200, NOP[1]], // block ends at its own opener
        [0x2a0204, NOP[1]],
        [0xa00000, 0xce0000],
        [0xa00001, 0xce0000],
        [0x800000, 0xcec000],
        [0x2bc003, 0x2bc002], // two repeats
        [0x2bc420, 0x302734], // push(minmax) and repeat(r0)
        [0x302734, 0x2bc420],
        [0x31a582, 0x31a58c], // duplicate ff1
        [0x31a582, 0x30266c],
        [0x30266c, 0x31a582],
        [0x31a582, 0x30338c],
        [0x30338c, 0x31a582],
        [0x302630, 0x313442], // unresolved rf0 conflict
        [0x313442, 0x302630],
        [0x303180, 0x313442],
        [0x313442, 0x303180],
        [0x2bc420, 0x31a002], // same pointer data port as the count
        [0x31a002, 0x2bc420],
        [0x2aa064, 0x31a002],
        [0x31a002, 0x2aa064],
        [0x2c0094, 0x2c0414], // two mode loads
        [0x2c0030, NOP[1]], // reserved half
        [0x31ae80, 0x31dca0], // guard and its accumulator
        [0x31dca0, 0x31ae80],
        [0x31ae80, 0x31a480],
        [0x31a480, 0x31ae80],
        [0x315220, 0x303780], // store beside push(a0)
        [0x2b2032, 0x315220], // call and a third store
        [0x31340c, NOP[1]], // no established ff, btr or x to pointer path
        [0x31340e, NOP[1]],
        [0x31341c, NOP[1]],
        [0x31341e, NOP[1]],
        [0x316400, 0x303780], // indexed store beside push(a0)
        [0x2b2032, 0x316400],
        [0x282820, NOP[1]], // input pin
        [0x280023, NOP[1]], // three conditional slots
        [0x800008, 0xce4100], // reserved pad
        [0x800008, 0xce5800], // three conditional slots
        full(CMP, DISPLACED, 0x8f, 2),
        full(CMPU, STEP_BY, 0x8f, 3),
        full(CMP, FIXED, 0x8f, 4),
        full(CMPU, LONG, LOW + 2, 0),
        full(CMP, 0xc1, PLAIN, 0),
        full(STORE_LITERAL, DISPLACED, 0, 2),
        full(STORE_LITERAL, STEP_BY, 0, 3),
        full(STORE_LITERAL, FIXED, 0, 4),
        full(STORE_LITERAL, LONG, 0, 4),
        full(LOAD_REG, R + 2, LONG, 0),
        full(LOAD_REG, R + 2, LOW + 6, 0),
        full(MOVE, ACC + 6, FIXED, 0),
        full(MOVE, LOW + 6, LOW, 0), // ff1 = a0l has no path
        full(MOVE, ACC, LOW + 6, 0),
        
        full(MOVE, 0xbb, FIXED, 0),
        full(MOVE, R, LONG, 0),
        full(MOVE, LOW, LONG, 0),
        full(MOVE, LONG, R, 0),
        full(MOVE, FIXED, 0xbb, 0),
        full(MOVEU, R, FIXED, 0),
        full(MOVEU, 0xb2, FIXED, 0),
        full(MOVEU, LOW, FIXED, 0),
        full(MOVEU, ACC, LONG, 0),
        full(MOVEU, FIXED, R, 0),
    ];
    words.extend((10..13).map(|bit| [load[0], load[1] | 1 << bit]));
    for word in words {
        // Map all four slots, so a missing tail cannot mask a bad decode.
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

const JUMP: u32 = 0xcf4000;
const CALL: u32 = 0xcf4400;

/// A full jump or call to an absolute address, with its encoded slots.
fn absolute(op: u32, value: u32, low: u32, slots: u32) -> [u32; 2] {
    [0x800000 | (value & 0x3f) << 16 | low, op | slots << 11 | value >> 6]
}

fn target(m: &Machine) -> u64 {
    m.cpu.get_execute_address().get_offset() / 3
}

#[test]
fn an_absolute_target_is_the_accumulator_from_before_the_last_issue() {
    // a0 = 40 or a1 = 40; the old accumulators lead to 30 and, past the ignored byte, to 32.
    let (old, other) = (30, 0xab_ff00_0020);
    for (producer, issue, before) in [
        ([0x31c050, NOP[1]], [0x2bc900, NOP[1]], old),
        ([0x31c250, NOP[1]], [NOP[1], 0x2bc910], other),
        ([0x31c050, NOP[1]], [0x2bcb00, NOP[1]], old),
        ([0x31c250, NOP[1]], [NOP[1], 0x2bcb10], other),
        // A full word that names another accumulator still jumps through a0.
        ([0x31c050, NOP[1]], absolute(JUMP, ACC, 0, 0), old),
        ([0x31c050, NOP[1]], absolute(JUMP, ACC + 2, 0, 0), old),
        ([0x31c050, NOP[1]], absolute(CALL, ACC + 3, 0, 0), old),
        ([0x31c250, NOP[1]], absolute(CALL, ACC + 1, 0, 0), old),
    ] {
        for distance in 1..=3 {
            let mut code = [NOP; 24];
            code[0] = producer;
            code[distance] = issue;
            let init = [("a0", old), ("a1", other), ("a2", 36), ("a3", 38), ("sp", 0x700)];
            let m = Machine::new(&code, &init, &[]).run(distance + 1);
            let new = if producer[0] == 0x31c250 && issue[1] & 0x800000 != 0 { old } else { 40 };
            let expected = if distance == 1 { before & 0xffffff } else { new };
            assert_eq!(target(&m), expected, "{issue:x?} at +{distance}");
        }
    }
    // a1 = 40 || goabs(a1): both read before either writes.
    let m = Machine::new(&[[0x31c250, 0x2bc910], NOP, NOP], &[("a1", 6), ("ofValid", 0)], &[]).run(1);
    assert_eq!((target(&m), m.get("a1")), (6, 40));
}

#[test]
fn an_absolute_target_in_data_wraps_and_steps_its_pointer() {
    let words = [(0xffff, 20), (0, 0xff00), (7, 22), (8, 0), (9, 24), (10, 0)];
    let init = [("r1", 0xffff), ("rn1", 8), ("r4", 7), ("a0", 0), ("sp", 0x700)];
    for (issue, expected, next) in [
        ([0x2bc810, NOP[1]], 20, 0xffff),          // goabs(*(long*)r1)
        ([NOP[1], 0x2bca90], 20, 7),               // callabs(*(long*)(r1+=rn1))
        ([0x2bc810, 0x31080a], 20, 0xffff),        // goabs(*(long*)r1) || r4 = 5
        ([0x2bc810, 0x31a448], 20, 0xffff),        // goabs(*(long*)r1) || a1l = *r4
        ([0x31a448, 0x2bc890], 20, 7),             // a1l = *r4 || goabs(*(long*)(r1+=rn1))
        (absolute(JUMP, LONG + PLAIN + 1, 0, 0), 20, 0xffff),
        (absolute(CALL, LONG + STEP_INDEX + 1, 0, 0), 20, 7),
        (absolute(JUMP, LONG + INCREMENT + 1, 0, 0), 20, 1),
        (absolute(CALL, LONG + DECREMENT + 1, 0, 0), 20, 0xfffd),
        (absolute(JUMP, LONG + DISPLACED + 1, 10, 0), 24, 0xffff),
        (absolute(CALL, LONG + INDEXED + 1, 0, 0), 22, 0xffff),
        (absolute(JUMP, LONG + STEP_BY + 1, 0x80, 0), 20, 0xff7f),
        (absolute(CALL, LONG + FIXED, 7, 0), 22, 0xffff),
        (absolute(JUMP, LONG + FIXED, 0xffff, 0), 20, 0xffff),
    ] {
        let mut code = [NOP; 16];
        code[0] = issue;
        let m = Machine::new(&code, &init, &words).run(1);
        assert_eq!((target(&m), m.get("r1")), (expected, next), "{issue:x?}");
    }
}

#[test]
fn an_absolute_target_waits_for_its_pointer_and_for_the_stored_word() {
    let init = [("r1", 0x100), ("a2l", 26), ("sp", 0x700)];
    let words = [(0x100, 20), (0x101, 0), (0x200, 22), (0x201, 0), (0x300, 0x200)];
    let load = full(MOVE, R + 1, FIXED, 0x300);
    let store = full(MOVE, FIXED, LOW + 2, 0x100);
    for issue in [
        [0x2bc810, NOP[1]],
        [NOP[1], 0x2bca10],
        absolute(JUMP, LONG + 1, 0, 0),
        absolute(CALL, LONG + 1, 0, 0),
    ] {
        for (producer, visible, new) in [(load, 3, 22), (store, 2, 26)] {
            for distance in 1..=4 {
                let mut code = [NOP; 16];
                code[0] = producer;
                code[distance] = issue;
                let m = Machine::new(&code, &init, &words).run(distance + 1);
                let expected = if distance < visible { 20 } else { new };
                assert_eq!(target(&m), expected, "{producer:x?} {issue:x?} at +{distance}");
            }
        }
    }
}

#[test]
fn an_absolute_call_counts_encoded_pairs_but_runs_five_slots() {
    let step = [0x21aca4, NOP[1]]; // a2l = inc(a2l)
    for slots in 0..8 {
        for (call, jump, cap) in [
            ([0x2bcb00 | slots << 1, NOP[1]], [0x2bc900 | slots << 1, NOP[1]], 5),
            ([NOP[1], 0x2bcb00 | slots << 1], [NOP[1], 0x2bc900 | slots << 1], 5),
            (absolute(CALL, ACC, 0, slots), absolute(JUMP, ACC, 0, slots), 5),
        ] {
            for (issue, sp) in [(call, 0xfffe), (jump, 0)] {
                let mut code = [step; 24];
                code[0] = issue;
                let init = [("a0", 40), ("a2", 0), ("sp", 0)];
                let old = [(0, 0x1234), (0xffff, 0x5678)];
                let mut m = Machine::new(&code, &init, &old).run(1);
                assert_eq!((target(&m), m.get("a2")), (40, u64::from(slots.min(cap))), "{issue:x?}");
                assert_eq!(m.get("sp"), sp);
                for _ in 0..2 {
                    m.cpu.execute_instruction().unwrap();
                }
                let link = if sp == 0 { (0x1234, 0x5678) } else { (0, 2 + 2 * u64::from(slots)) };
                assert_eq!((m.word(0), m.word(0xffff)), link, "{issue:x?}");
            }
        }
    }
}

#[test]
fn an_absolute_call_in_one_word_depends_on_its_half_of_the_pair() {
    let step = [0x21aca4, NOP[1]];
    for slots in 0..8 {
        // The first of two sequential words runs three slots, its partner among them.
        let mut code = [step; 24];
        code[0] = [0xabcb00 | slots << 1, 0x21aca4];
        let init = [("a0", 41), ("a2", 0), ("sp", 0x700)];
        let mut m = Machine::new(&code, &init, &[]).run(1);
        assert_eq!((target(&m), m.get("a2")), (41, u64::from(slots.min(3))));
        m.cpu.execute_instruction().unwrap(); // the odd target is a NOP alone
        assert_eq!((target(&m), m.get("a2")), (42, u64::from(slots.min(3))));
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.word(0x6ff), 2 + 2 * u64::from(slots));
        // Entering at the second word runs up to five and saves the same address.
        code[0] = [0xabec00, 0x2bcb00 | slots << 1];
        let mut m = Machine::new(&code, &init, &[]);
        m.enter(1).unwrap();
        m.cpu.execute_instruction().unwrap();
        assert_eq!((target(&m), m.get("a2")), (41, u64::from(slots.min(5))));
        m.cpu.execute_instruction().unwrap();
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.word(0x6ff), 2 + 2 * u64::from(slots));
    }
}

#[test]
fn an_absolute_jump_ages_late_results_by_its_unfilled_clocks() {
    // The last slot loads r1. Six clocks separate the jump from its target.
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = [0x31a002, NOP[1]]; // a0l = r1
    for slots in 1..=5_u64 {
        for issue in [
            [0x2bc910 | (slots as u32) << 1, NOP[1]],
            [0x2bcb10 | (slots as u32) << 1, NOP[1]],
            absolute(JUMP, LONG + FIXED, 0x500, slots as u32),
            absolute(CALL, LONG + FIXED, 0x500, slots as u32),
        ] {
            let mut code = [read; 20];
            code[0] = issue;
            code[1..=slots as usize].fill(NOP);
            code[slots as usize] = load;
            let init = [("a1", 20), ("r1", 7), ("sp", 0x700)];
            let data = [(0x445, 0x4567), (0x500, 20), (0x501, 0)];
            let mut m = Machine::new(&code, &init, &data).run(1);
            assert_eq!(target(&m), 20);
            for distance in 1..=3 {
                m.cpu.execute_instruction().unwrap();
                let clocks = distance + 5 - slots;
                assert_eq!(m.get("a0l"), if clocks < 3 { 7 } else { 0x4567 }, "{issue:x?} {distance}");
            }
        }
    }
}

#[test]
fn only_full_mode_stops_an_absolute_jump_and_then_no_clock_is_lost() {
    let load = full(MOVE, R + 2, FIXED, 0x445);
    let read = [0x31a004, NOP[1]]; // a0l = r2
    let [low, high] = absolute(JUMP, LONG + INCREMENT + 1, 0, 1);
    for (issue, channel, step) in [
        ([0x2bc893, NOP[1]], 0, 8), // ifexe(ce1) goabs(*(long*)(r1+=rn1)) {1}
        ([NOP[1], 0x2bc893], 1, 8),
        ([low & 0x3fffff, high], 0, 2),
        ([low & 0x3fffff | 0x400000, high], 1, 2),
    ] {
        for (mode, ce, jumps) in [(1, 0, true), (3, 0, true), (3, 1, true), (2, 0, false), (2, 1, true)] {
            let mut code = [read; 20];
            code[..5].fill(NOP);
            code[5] = issue;
            code[6] = load;
            let init = [
                ("ccfg1", mode << 12), ("ccfg2", mode << 12), ("ctbl", 0), ("est", ce << (12 + channel)),
                ("gateHistory", 0), ("r1", 0x500), ("rn1", 8), ("r2", 7), ("sp", 0x700),
            ];
            let mut m = Machine::new(&code, &init, &[(0x445, 0x4567), (0x500, 24), (0x501, 0)]).run(6);
            let case = format!("{issue:x?} mode {mode} ce {ce}");
            assert_eq!(target(&m), if jumps { 24 } else { 14 }, "{case}");
            assert_eq!(m.get("r1"), if jumps { 0x500 + step } else { 0x500 }, "{case}");
            for distance in 1..=3 {
                m.cpu.execute_instruction().unwrap();
                assert_eq!(m.get("a0l"), if jumps || distance == 3 { 0x4567 } else { 7 }, "{case} {distance}");
            }
        }
    }
}

#[test]
fn unproved_absolute_transfers_have_no_effects() {
    for word in [
        [0x2bcb01, NOP[1]],              // a guarded call has not been observed
        [0x2bca11, NOP[1]],
        [0x2bc960, NOP[1]],              // no accumulator 6
        [0x2bc980, NOP[1]],
        [0x2bc900, 0x2bcb00],            // two transfers
        [0x2bcb00, 0x302740],            // two uses of the stack
        // A long target uses both address units of its bank.
        [0x302512, 0x31a440],            // long divisor and a word through the same bank
        [0x31a440, 0x302512],
        [0x31a440, 0x2bc810],            // a1l = *r0
        [0x2bc810, 0x31a440],
        [0x2bca90, 0x31a422],
        [0x31000a, 0x2bc810],            // r0 = 5
        [0x2bc810, 0x31000a],
        [0x2bca10, 0x31020a],
        [0x2bc810, 0x31100a],            // rn0 = 5
        absolute(JUMP, ACC + 6, 0, 0),
        absolute(JUMP, LOW, 0, 0),
        absolute(JUMP, R + 1, 0, 0),
        absolute(CALL, PLAIN + 1, 0, 0),
        absolute(CALL | 1 << 2, ACC, 0, 0), // reserved bits
        absolute(CALL | 1 << 9, ACC, 0, 0),
        [0x080000, CALL | 2],
    ] {
        let mut machine = Machine::new(&[word, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn an_absolute_jump_reads_a_long_replaced_in_the_last_slot_of_a_call() {
    // callabs(a1) at 0, then goabs(*(long*)r1) at 20. The last store
    // replaces both halves across the end of DATA. CALL4 leaves one clock.
    let init = [("a1", 20), ("r1", 0xffff), ("a0", 0x20022), ("sp", 0x600)];
    for (slots, pc) in [(4, 0x20022), (5, 0x10018)] {
        // The emulator fetches the target as soon as the jump executes.
        let mut code = vec![NOP; (pc as usize / 2) + 4];
        code[0][0] = 0x2bcb10 | (slots << 1);
        code[slots as usize][1] = long_store(0, 0, 1);
        code[10][0] = 0x2bc810;
        let m = Machine::new(&code, &init, &[(0xffff, 24), (0, 1)]).run(2);
        assert_eq!((target(&m), m.word(0xffff), m.word(0)), (pc, 34, 2));
        assert_eq!((m.get("sp"), m.word(0x5ff), m.word(0x600)), (0x5fe, u64::from(slots * 2 + 2), 0));
    }
}

/// A lone product or an accumulation into its destination.
/// `head` is the top byte; a factor drops bit 6 of its general code.
fn product(head: u32, place: u32, first: u32, second: u32, low: u32) -> [u32; 2] {
    let word = |code: u32| code >> 7 << 6 | code & 63;
    [0x800000 | (word(second) & 63) << 16 | low, head << 16 | place << 8 | word(first) << 1 | word(second) >> 6]
}

fn product_with_addend(op: u32, place: u32, first: u32, second: u32, addend: u32) -> [u32; 2] {
    let word = |code: u32| code >> 7 << 6 | code & 63;
    [0x800000 | word(first) << 15 | word(second) << 8 | addend, 0xcb8000 | op << 8 | place]
}

const LITERAL: u32 = 0x8f;
const REPEATED: u32 = 0x8e;

#[test]
fn full_products_take_signs_per_factor_and_repeat_an_operand_once() {
    // a2 = a2l * 3; a0 = a1l * a2h + a4.
    assert_eq!(product(0xb0, ACC + 2, LOW + 2, LITERAL, 3), [0x8f0003, 0xb08aa5]);
    assert_eq!(product_with_addend(8, ACC, LOW + 1, HIGH + 2, ACC + 4), [0xa8da8c, 0xcb8888]);
    let init = [("a1l", 0xffff), ("a2l", 0xfffe), ("a3", 0x100000000), ("r0", 0x400)];
    for (sign, value) in [(0, 2), (1, 0xffffff0002), (2, 0xfffffe0002), (3, 0xfffd0002u64)] {
        for low in [0, 0xffff] {
            let m = Machine::new(&[product(0xb0 | sign, ACC, LOW + 1, LOW + 2, low)], &init, &[]).run(1);
            assert_eq!((m.get("a0"), m.get("x1")), (value, 0));
        }
        let m = Machine::new(&[product(0xb0 | sign, ACC, LOW + 1, LITERAL, 0xfffe)], &init, &[]).run(1);
        assert_eq!(m.get("a0"), value);
        for (op, expected) in [(8 | sign, 0x100000000 + value), (12 | sign, 0x100000000u64.wrapping_sub(value))] {
            let m = Machine::new(&[product_with_addend(op, ACC, LOW + 1, LOW + 2, ACC + 3)], &init, &[]).run(1);
            assert_eq!(m.get("a0"), expected & 0xffffffffff);
        }
    }
    for (sign, value) in [(0, 1), (1, 0xffffff0001), (2, 0xffffff0001), (3, 0xfffe0001)] {
        let m = Machine::new(&[product(0xb0 | sign, ACC, REPEATED, INCREMENT, 0)], &init, &[(0x400, 0xffff)]).run(1);
        assert_eq!((m.get("a0"), m.get("r0"), m.get("x1")), (value, 0x401, 0xffff));
    }
}

#[test]
fn full_product_addends_align_by_width_and_fraction_mode() {
    let data = [(0xffff, 0x5678), (0, 0x8234)];
    for (mode, word, half, down, long) in
        [(0, 22, 0, 0xffffff8243, 0xff82345687), (1, 0x7001e, 7, 0xffffff8252, 0xff82345696u64)]
    {
        let init = [
            ("a1l", 3), ("a2l", 5), ("a3l", 7), ("a0h", 7), ("a4", 0xff82345678), ("r5", 0xffff), ("ecfg", mode),
        ];
        let run = |issue| Machine::new(&[issue], &init, &data).run(1);
        assert_eq!(run(product_with_addend(8, ACC, LOW + 1, LOW + 2, LOW + 3)).get("a0"), word);
        assert_eq!(run(product(0xa8, HIGH, LOW + 1, LOW + 2, 0)).get("a0h"), half);
        assert_eq!(run(product(0xa7, ACC + 4, LOW + 1, LOW + 2, 0)).get("a4"), down);
        let m = run(product_with_addend(7, ACC, LOW + 1, LOW + 2, LONG + INCREMENT + 5));
        assert_eq!((m.get("a0"), m.get("r5")), (down, 1));
        let m = run(product_with_addend(8, ACC, LOW + 1, LOW + 2, LONG + DECREMENT + 5));
        assert_eq!((m.get("a0"), m.get("r5")), (long, 0xfffd));
    }
}

#[test]
fn full_product_flags_round_before_limiting_and_ignore_the_limit_when_unsigned() {
    for (op, addend, mode, value, flags) in [
        (0, 0x7fff8000, 0, 0x80000000, 0x20),
        (0, 0x7fff8000, 4, 0x7fff0000, 0x24),
        (8, 0x7fffffff, 4, 0x7fffffff, 0x24),
        (11, 0x7fffffff, 4, 0x80000000, 0x20),
        (8, 0x7fffffffff, 0, 0x8000000000, 0x36),
        (12, 1, 0, 0, 9),
        (1, 0xffffff8001, 0, 0, 8u64),
    ] {
        let init = [("a1l", 1), ("a2l", 1), ("a3", addend), ("ecfg", mode)];
        let m = Machine::new(&[product_with_addend(op, ACC, LOW + 1, LOW + 2, ACC + 3)], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("est")), (value, flags), "{op:x} {addend:x} {mode}");
    }
    let init = [("a1l", 0x4000), ("a2l", 0x4000), ("a0h", 0x7fff), ("ecfg", 1)];
    let m = Machine::new(&[product(0xa8, HIGH, LOW + 1, LOW + 2, 0)], &init, &[]).run(1);
    assert_eq!((m.get("a0h"), m.get("est")), (0x9fff, 0x24));
}

#[test]
fn half_a_unit_can_cancel_the_carry_or_overflow_of_a_rounded_product() {
    for (minus, sum, factor, value, flags) in [
        (1, 0xffffffffff, 0, 0, 8),                    // no borrow, then a carry
        (0, 0xffffffffff, 0xffff, 0, 8),               // two carries
        (1, 0x8000000000, 1, 0x8000000000, 0x31),      // below the least value and back
        (0, 0x8000000000, 0xffff, 0x8000000000, 0x31),
        (0, 0x7fffffffff, 0, 0x8000000000, 0x36u64),   // only the half overflows
    ] {
        let init = [("a0", sum), ("a1l", factor), ("a2l", 1), ("r1", 0x400), ("ff1", 1)];
        for issue in [
            product_with_addend(minus, ACC, LOW + 1, LOW + 2, ACC),
            [dual(0x500000 | minus << 16, 0, 1, 22), NOP[1]], // round(a0 += *r1 * ff1)
        ] {
            let m = Machine::new(&[issue], &init, &[(0x400, factor)]).run(1);
            assert_eq!((m.get("a0"), m.get("est")), (value, flags), "{issue:x?} {sum:x} {factor:x}");
        }
        for mode in [0, 0x20] {
            let issue = product_with_addend(minus, PLAIN + 4, LOW + 1, LOW + 2, ACC);
            let mut init = init.to_vec();
            init.extend([("r4", 0x900), ("ecfg", mode)]);
            let m = Machine::new(&[issue, NOP, NOP], &init, &[]).run(3);
            assert_eq!(m.get("est") & 0x33, flags & 0x33, "{sum:x} {factor:x} {mode:x}");
        }
    }
    // SR1 moves the half up a bit. Its own carry then depends on it.
    for (mode, sum, stored, flags) in [(0, 0x18000, 2, 0), (0x20, 0x18000, 1, 0), (0, 0xffffff7fff, 0xffff, 0x10), (0x20, 0xffffff7fff, 0, 9u64)] {
        let issue = product_with_addend(0, PLAIN + 4, LOW + 1, LOW + 2, ACC);
        let m = Machine::new(&[issue, NOP, NOP], &[("a0", sum), ("r4", 0x900), ("ecfg", mode)], &[]).run(3);
        assert_eq!((m.word(0x900), m.get("est")), (stored, flags), "{sum:x} {mode:x}");
    }
}

#[test]
fn two_full_factors_share_a_pointer_in_operand_order() {
    let data = [(0x3ff, 7), (0x400, 3), (0x401, 5), (0x405, 11)];
    let init = [("r0", 0x400), ("rn0", 5)];
    for (first, second, value, next) in [
        (PLAIN, INCREMENT, 9, 0x401),
        (INCREMENT, PLAIN, 15, 0x401),
        (INCREMENT, INCREMENT, 15, 0x402),
        (INCREMENT, DECREMENT, 15, 0x400),
        (DECREMENT, STEP_INDEX, 21, 0x405),
        (INCREMENT, INDEXED, 33, 0x401),
        (STEP_INDEX, PLAIN, 9, 0x405),
        (STEP_INDEX, INDEXED, 33, 0x405),
        (STEP_INDEX, INCREMENT, 9, 0xffff),
        (STEP_INDEX, DECREMENT, 9, 0xffff),
        (STEP_INDEX, STEP_INDEX, 9, 0xffff),
    ] {
        for issue in [product(0xb0, ACC, first, second, 0), product_with_addend(8, ACC, first, second, ACC + 1)] {
            let m = Machine::new(&[issue], &init, &data).run(1);
            assert_eq!((m.get("a0"), m.get("r0"), m.get("x1")), (value, next, 3), "{first:x} {second:x}");
        }
    }
    // The second access leaves the window; the pointer gets one correction.
    let init = [("r0", 0x400), ("rm0", 1), ("rl0", 0x3ff), ("pacfg", 3)];
    let m = Machine::new(&[product(0xb0, ACC, INCREMENT, INCREMENT, 0)], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("r0")), (15, 0x400));
    // *(r1+2) takes the low displacement and *(r4-3) the high one.
    let init = [("r1", 0x3fe), ("r4", 0x404)];
    let m = Machine::new(&[product(0xb0, ACC, DISPLACED + 1, DISPLACED + 4, 0xfd02)], &init, &data).run(1);
    assert_eq!(m.get("a0"), 15);
}

#[test]
fn full_products_gate_the_step_and_latch_before_the_result() {
    // ifexe(ce2) a3 = *r0 * 0x1234, then with a step.
    assert_eq!([product(0xb0, ACC + 3, PLAIN, LITERAL, 0x1234)[0] & 0x7fffff, 0xb08b01], [0x0f1234, 0xb08b01]);
    let [lo, hi] = product(0xb0, ACC + 3, INCREMENT, LITERAL, 0x1234);
    for (condition, channel) in [(0, 0), (0x400000, 1)] {
        for early in [0, 1] {
            for current in [0, 1u64] {
                let est = current << (12 + channel) | 4;
                let init = [
                    ("r0", 0x400), ("a3", 9), ("x1", 7), ("est", est), ("gateHistory", early << (6 + channel)),
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ];
                let m = Machine::new(&[[lo & 0x3fffff | condition, hi]], &init, &[(0x400, 0xffff)]).run(1);
                assert_eq!((m.get("r0"), m.get("x1")), if early == 1 { (0x401, 0xffff) } else { (0x400, 7) });
                let ran = early & current == 1;
                assert_eq!(m.get("a3"), if ran { 0xffffffedcc } else { 9 });
                assert_eq!(m.get("est"), if ran { est | 0x10 } else { est });
            }
        }
    }
}

#[test]
fn full_products_read_pointers_early_and_feed_x_in_the_next_issue() {
    for distance in 1..=3 {
        for (first, old, new) in [(R + 1, 0x300, 0x400), (PLAIN + 1, 13, 17)] {
            let mut code = vec![full(MOVE, R + 1, FIXED, 0x200)];
            code.resize(distance, NOP);
            // a0 = first * 3; a2 = x1 * a1l.
            code.extend([product(0xb0, ACC, first, LITERAL, 3), product(0xb0, ACC + 2, 0x9e, LOW + 1, 0)]);
            let init = [("r1", 0x300), ("a1l", 2)];
            let m = Machine::new(&code, &init, &[(0x200, 0x400), (0x300, 13), (0x400, 17)]).run(code.len());
            let factor = if distance < 3 { old } else { new };
            assert_eq!((m.get("a0"), m.get("x1"), m.get("a2")), (3 * factor, factor, 2 * factor));
        }
    }
    // One register port: both factors are r2. One register twice is itself.
    for (second, value) in [(R + 2, 25), (R + 1, 9), (RN + 1, 49), (R + 5, 33)] {
        let init = [("r1", 3), ("r2", 5), ("rn1", 7), ("r5", 11)];
        let m = Machine::new(&[product(0xb0, ACC, R + 1, second, 0)], &init, &[]).run(1);
        assert_eq!(m.get("a0"), value);
    }
}

#[test]
fn full_products_refuse_operands_without_an_established_effect() {
    for word in [
        product(0xb0, ACC + 6, LOW, LOW + 1, 0),
        product(0xb0, ACC, LOW + 4, LOW, 0),                // a4l is no factor
        product(0xb0, ACC, 0x9f, LOW, 0),                   // x2
        product(0xb0, ACC, LOW, 0x9e, 0),                   // x1 on the right
        product(0xb0, ACC, FIXED, LITERAL, 0x400),          // one field, two uses
        product(0xb0, ACC, DISPLACED, FIXED + 1, 0x400),
        product(0xa7, LOW, LOW + 1, LOW + 2, 0),            // shifted addend of 16 bits
        product(0xa4, ACC, LOW + 1, LOW + 2, 0),            // reserved operation
        product_with_addend(7, ACC, LOW, LOW + 1, LOW + 2),
        product_with_addend(8, ACC, DISPLACED, LOW, ACC),   // no room for a displacement
        product_with_addend(8, ACC, LOW, LITERAL, ACC),
        product_with_addend(8, ACC, PLAIN, PLAIN + 1, PLAIN + 2), // a third address in one bank
        product_with_addend(8, ACC, PLAIN + 1, LOW, LONG + 2), // a long uses both low units
        product_with_addend(8, ACC, LOW, PLAIN + 5, LONG + 6), // and both high units
        product_with_addend(12, ACC, LOW, PLAIN, LONG + INCREMENT),
        product_with_addend(8, LONG + 1, PLAIN + 2, LOW, ACC),
        product(0xb0, LONG + 2, REPEATED, PLAIN + 2, 0),    // the chip keeps the old low word
        product(0xa8, LONG + 2, REPEATED, PLAIN + 2, 0),
        product_with_addend(8, PLAIN + 1, PLAIN + 2, LOW, PLAIN + 3),
        product_with_addend(8, ACC, R + 1, LOW, RN + 1),    // two registers on one read port
        product(0xa8, DISPLACED + 1, FIXED, LOW, 0x400),
        product(0xb0, FIXED, LOW, LITERAL, 0x400),
        product(0xb0, DISPLACED + 1, DISPLACED + 2, DISPLACED + 5, 0),
        product_with_addend(8, DISPLACED + 1, LOW, LOW + 1, ACC),
        product_with_addend(8, FIXED, LOW, LOW + 1, ACC),
        product(0xb0, R + 1, LOW, LOW + 1, 0),              // no other destination
        product(0xa8, 0x86, PLAIN, LOW, 0),
        product_with_addend(1, 0x87, LOW, PLAIN, ACC),
        [0xa8da8c, 0xcb9888],                               // reserved bits
    ] {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn the_product_at_a_branch_target_reads_the_older_word_and_the_latest_pointer() {
    // A transfer with no empty clocks. The last slot stores through r0++,
    // so r0 has stepped but DATA[0x400] is still 7 on entry to the target.
    let store = full(MOVE, INCREMENT, LOW + 2, 0);
    let mul = product(0xb0, ACC, PLAIN, FIXED, 0x400);
    for (count, expected) in [(4, 33), (5, 21)] {
        let mut code = [NOP; 16];
        code[0] = [0x2bc910 | (count << 1), NOP[1]];
        code[count as usize] = store;
        code[10] = mul;
        let init = [("a1", 20), ("r0", 0x400), ("a2l", 11)];
        let mut m = Machine::new(&code, &init, &[(0x400, 7), (0x401, 3)]).run(2);
        assert_eq!((m.get("a0"), m.get("x1"), m.get("r0")), (expected, 3, 0x401));
        assert_eq!(m.word(0x400), if count == 5 { 7 } else { 11 });
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.word(0x400), 11);
    }
}

#[test]
fn each_side_selects_its_own_operation_before_matching_factors() {
    // a3 = a4 + a5 || a0 = a1l * a2l. The sum's operation code is
    // outside the range of sign choices at the second multiplier.
    let m = Machine::new(&[[0x130dca, 0x416114]], &[("a4", 4), ("a5", 5), ("a1", 7), ("a2", 0xfffe)], &[]).run(1);
    assert_eq!((m.get("a3"), m.get("a0")), (9, 0xfffffffff2));
}

#[test]
fn a_third_read_in_one_zone_stops_instead_of_returning_the_wrong_operands() {
    let word = 0x31a448; // a1l = *r4
    let long = long_load(0, 0, 1);
    let three = product_with_addend(8, ACC, PLAIN + 1, PLAIN + 4, PLAIN + 2);
    let pair = product_with_addend(8, ACC, PLAIN + 1, LOW + 1, LONG + 4);
    for zone in [0, 0x8000] {
        let init = [("r1", zone + 0x300), ("r2", zone + 0x201), ("r4", zone + 0x400), ("r6", zone + 0x400),
            ("sp", zone + 0x3ff), ("a0", 0x1234), ("a1", 7)];
        let words = [(zone + 0x300, 2), (zone + 0x301, 3), (zone + 0x400, 5), (zone + 0x401, 6), (zone + 0x201, 9)];
        for issue in [[long, word], [word, long], [long, long_load(1, 2, 6)], [long, 0x302664],
            [word, 0x2bd800], three, pair,
            [long, in_place(ADD, 17, PLAIN + 4)],
            [both_in_place(ADD, PLAIN + 1, PLAIN + 4), word],
            [dual(0x418000, 0, INCREMENT + 1, INCREMENT + 4), dual(0x418000, 1, INCREMENT + 1, INCREMENT + 4)],
            [long, at_pointer(SETBIT, 2, 4, 1)], [at_index(CHANGEBIT, 4, 0), long],
            [compare_data(0, Pair::Steps(1, 4)), word], [word, compare_data(1, Pair::AccLong(0, 1))]] {
            let mut m = Machine::new(&[issue], &init, &words);
            m.enter(0).unwrap();
            let err = m.cpu.execute_instruction().unwrap_err();
            assert!(err.to_string().contains("Userop not hooked"), "{issue:x?}: {err}");
            assert_eq!(m.get("a0"), 0x1234);
        }
        // Two words in the same bank are legal. Read the third from the
        // other zone. Only the accumulated reads of this issue count.
        let loads = [0x31a402, word];
        let m = Machine::new(&[loads, loads], &init, &words).run(2);
        assert_eq!((m.get("a0l"), m.get("a1l")), (2, 5));
        let mut far = init;
        far[1].1 ^= 0x8000;
        let mut data = words;
        data[4].0 ^= 0x8000;
        assert_eq!(Machine::new(&[three], &far, &data).run(1).get("a0"), 19);
        let mut disabled = three;
        disabled[0] &= !0x800000;
        assert_eq!(Machine::new(&[disabled], &init, &words).run(1).get("a0"), 0x1234);
    }
}

#[test]
fn count_each_half_of_a_long_in_its_own_zone() {
    let loads = [long_load(0, 0, 1), long_load(1, 0, 4)];
    let words = [(0xffff, 2), (0, 5), (0x7fff, 6), (0x8000, 7)];
    let m = Machine::new(&[loads], &[("r1", 0xffff), ("r4", 0x7fff)], &words).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (0x50002, 0x70006));
}

const RMW1: u32 = 0x86;
const RMW2: u32 = 0x87;

fn full_sum(op: u32, dst: u32, left: u32, right: u32, low: u32) -> [u32; 2] {
    [0x800000 | (right & 63) << 16 | low, 0x800000 | op << 17 | dst << 9 | left << 1 | right >> 7]
}

fn full_logic(op: u32, dst: u32, left: u32, right: u32, low: u32) -> [u32; 2] {
    [0x800000 | (right & 63) << 16 | low, 0xe00000 | op << 18 | dst << 10 | left << 2 | right >> 6]
}

#[test]
fn full_arithmetic_samples_in_address_order_even_for_a_reversed_subtraction() {
    let init = [("r0", 0x40), ("r1", 0x80), ("r4", 0x300)];
    let words = [(0x40, 5), (0x41, 17), (0x83, 0xfffe), (0x2fb, 8)];
    // Two displacement bytes, first positive, second negative.
    let sum = full_sum(8, ACC, DISPLACED + 1, DISPLACED + 4, 0xfb03);
    assert_eq!(sum, [0xa4fb03, 0x911042]);
    let rev = full_sum(1, LOW + 1, INCREMENT, INCREMENT, 0);
    let m = Machine::new(&[sum, rev], &init, &words).run(2);
    assert_eq!((m.get("a0"), m.get("a1l"), m.get("r0")), (6, 12, 0x42));
    // A displacement step still uses the address after the unit step.
    let add = full_sum(8, LOW, INCREMENT, STEP_BY, 3);
    let m = Machine::new(&[add], &init, &words).run(1);
    assert_eq!((m.get("a0l"), m.get("r0")), (22, 0x44));
}

#[test]
fn word_and_wide_carry_borrow_and_magnitude_use_their_own_binary_points() {
    for (op, flags, expected, status) in [
        (9, 1, 1, 0), (13, 1, 0, 8), (13, 64, 1, 0), // add with C1 or C2
        (2, 0, 0xffff, 16), (6, 64, 0, 9), (3, 1, 0, 9), (7, 1, 0xffff, 16),
    ] {
        let issue = full_sum(op, LOW, LOW + 1, LOW + 2, 0);
        let m = Machine::new(&[issue], &[("est", flags), ("a1", 0), ("a2", 0)], &[]).run(1);
        assert_eq!((m.get("a0l"), m.get("est") & 0x3f), (expected, status), "{op} {flags}");
    }
    let init = [("a1", 0x8000000000), ("a2", 3), ("est", 64)];
    for issue in [full_sum(11, ACC, ACC + 1, ACC + 2, 0), full_sum(10, ACC, ACC + 2, ACC + 1, 0)] {
        let m = Machine::new(&[issue], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("est") & 0x3f), (0x8000000003, 0x36));
    }
    let wide = full_sum(13, ACC, ACC + 1, LOW + 2, 0);
    assert_eq!(Machine::new(&[wide], &init, &[]).run(1).get("a0"), 0x8000000004);
}

#[test]
fn logic_uses_the_high_half_only_for_a_wide_source_into_a_word() {
    let init = [("a1", 0x808feeabc0), ("a0l", 0x0fff), ("r4", 0x500), ("est", 7), ("ecfg", 0x3c)];
    let to_half = full_logic(1, LOW + 2, ACC + 1, LOW, 0);
    let to_mem = full_logic(0, PLAIN + 4, ACC + 1, LOW, 0);
    let to_acc = full_logic(2, ACC + 3, LOW + 1, LITERAL, 0xffff);
    let m = Machine::new(&[to_half, to_mem, to_acc, NOP], &init, &[]).run(2);
    assert_eq!((m.get("a2l"), m.get("est") & 0x403f), (0xfee, 0x4017));
    let m = Machine::new(&[to_half, to_mem, to_acc, NOP], &init, &[]).run(4);
    assert_eq!((m.get("a3"), m.word(0x500), m.get("est") & 0x3f), (0x543f, 0x8fff, 7));
}

#[test]
fn sum_into_data_uses_the_limiter_then_the_store_unit() {
    let add = full_sum(8, PLAIN + 1, LOW + 2, LITERAL, 1);
    for (mode, stored, flags) in [(0, 0x8000, 0x24), (4, 0x7fff, 0x24), (8, 0x7fff, 0x24),
        (0x28, 0x4000, 0x24), (0x2c, 0x3fff, 0x24)] {
        let init = [("ecfg", mode), ("a2l", 0x7fff), ("r1", 0x30)];
        let m = Machine::new(&[add, NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x30), m.get("est") & 0x3f), (stored, flags), "{mode:x}");
    }
    let sum = full_sum(8, LONG + FIXED, ACC + 1, ACC + 2, 0xffff);
    let m = Machine::new(&[sum, NOP, NOP], &[("a1", 0x7fffffffff), ("a2", 1), ("ecfg", 8)], &[]).run(3);
    assert_eq!((m.word(0xffff), m.word(0)), (0xffff, 0x7fff));
}

#[test]
fn full_read_modify_write_reuses_its_address_and_does_not_forward_a_store() {
    let seed = full(STORE_LITERAL, PLAIN + 2, 0, 11);
    let add = full_sum(8, RMW1, INCREMENT + 2, LITERAL, 1);
    assert_eq!(add, [0x8f0001, 0x910c25]);
    let prior = full(MOVE, LOW + 3, FIXED, 0x200);
    let next = full(MOVE, LOW + 4, FIXED, 0x200);
    let m = Machine::new(&[seed, add, prior, next], &[("r2", 0x200)], &[(0x200, 3)]).run(4);
    assert_eq!((m.get("r2"), m.get("a3l"), m.get("a4l"), m.word(0x200)), (0x201, 11, 4, 4));
    // A separate write and read through the same register are independent
    // uses of the old address, and the two updates collide.
    for issue in [full_sum(8, INCREMENT, INCREMENT, LOW + 2, 0), full_sum(8, RMW2, INCREMENT, INCREMENT, 0)] {
        let m = Machine::new(&[issue, NOP, NOP], &[("r0", 7), ("a2l", 4)], &[(7, 4), (8, 0xffff)]).run(3);
        assert_eq!((m.get("r0"), m.word(7), m.word(8)), (0xffff, 8, 0xffff));
    }
}

#[test]
fn a_false_ex_gate_keeps_the_full_logic_step_but_not_flags_or_the_store() {
    let [lo, hi] = full_logic(2, RMW1, INCREMENT, LITERAL, 0x2020);
    for (early, current, step, stored, flags) in [(0, 1, 0, 0x2020, 0), (1, 0, 1, 0x2020, 0), (1, 1, 1, 0, 8)] {
        let init = [("r0", 0x40), ("ccfg2", 0x2000), ("gateHistory", early << 7), ("est", current << 13)];
        let m = Machine::new(&[[(lo & 0x3fffff) | 0x400000, hi], NOP, NOP], &init, &[(0x40, 0x2020)]).run(3);
        assert_eq!((m.get("r0"), m.word(0x40), m.get("est") & 0x3f), (0x40 + step, stored, flags));
    }
}

// A product of two pointer operands, or of one and a register code.
fn dual(op: u32, acc: u32, left: u32, right: u32) -> u32 {
    op | acc << 11 | left << 6 | right << 1
}

#[test]
fn a_dot_product_pair_walks_each_vector_once_and_corrects_the_window_once() {
    // a0 += *r0++ * *r4++ || a1 += *r0++ * *r4++, twice, with r0 in a window of two words.
    let step = dual(0x584000, 0, INCREMENT, INCREMENT + 4);
    let pair = [step, step | 1 << 11];
    let init = [
        ("r0", 0x401), ("rl0", 0x400), ("rm0", 1), ("pacfg", 3), ("r4", 0x8000), ("a0", 10), ("a1", 20),
    ];
    // The second word lies behind the window: only the final pointer is corrected.
    let data = [(0x400, 99), (0x401, 3), (0x402, 0xfffe), (0x8000, 5), (0x8001, 7), (0x8002, 1), (0x8003, 2)];
    let m = Machine::new(&[pair], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("r0"), m.get("r4")), (25, 6, 0x401, 0x8002));
    assert_eq!((m.get("x1"), m.get("x2")), (3, 0xfffe));
    let m = Machine::new(&[pair, pair], &init, &data).run(2);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("r0"), m.get("r4")), (28, 2, 0x401, 0x8004));
}

#[test]
fn both_factors_can_use_one_pointer() {
    let init = [("r1", 0x400), ("rn1", 5)];
    let data = [(0x400, 3), (0x401, 7), (0x405, 11)];
    for (word, product, next) in [
        (dual(0x418000, 0, INCREMENT + 1, PLAIN + 1), 21, 0x401),
        (dual(0x418000, 0, INCREMENT + 1, INCREMENT + 1), 21, 0x402),
        (dual(0x418000, 0, INCREMENT + 1, STEP_INDEX + 1), 21, 0x405),
        (dual(0x418000, 0, PLAIN + 1, INCREMENT + 1), 9, 0x401),
        (dual(0x418000, 0, STEP_INDEX + 1, PLAIN + 1), 9, 0x405),
        (dual(0x418000, 0, STEP_INDEX + 1, INCREMENT + 1), 9, 0xffff),
        (0x41e000 | (INCREMENT + 1) << 4 | 1 << 1, 33, 0x401), // *r1++ * *(r1+rn1)
        (0x41c000 | 1 << 6 | (INCREMENT + 1) << 1, 33, 0x401), // *(r1+rn1) * *r1++
        (0x41f000 | 1 << 4 | 1 << 1, 121, 0x400),              // *(r1+rn1) * *(r1+rn1)
    ] {
        for pair in [[word, NOP[1]], [NOP[0], word]] {
            let m = Machine::new(&[pair], &init, &data).run(1);
            assert_eq!((m.get("a0"), m.get("r1")), (product, next), "{word:x}");
        }
    }
}

#[test]
fn memory_product_modes_and_operand_layouts() {
    let init = [("a0", 100), ("r1", 0x400), ("r5", 0x900), ("ff1", 3)];
    let data = [(0x400, 0xfffe), (0x900, 3)];
    for word in [
        dual(0x580000, 0, 1, 22), // *r1 * ff1
        dual(0x584000, 0, 1, 5),
        0x589000 | 1 << 4 | 5 << 1,
        0x58a000 | 1 << 6 | 5 << 1,
        0x58b000 | 1 << 6 | 22 << 1,
        0x58c000 | 1 << 4 | 5 << 1,
    ] {
        let m = Machine::new(&[[word, NOP[1]]], &init, &data).run(1);
        assert_eq!((m.get("a0"), m.get("x1")), (94, 0xfffe), "{word:x}");
    }
    let c = 0x1234_5678i64;
    let init = [("a0", c as u64), ("r1", 0x400), ("r5", 0x900)];
    let data = [(0x400, 0xfffe), (0x900, 0x8001)];
    for mode in [0, 1] {
        // Signed, signed by unsigned, unsigned by signed, unsigned.
        let [ss, su, us, uu] = [65534i64, -65538, -2147352578, 2147483646].map(|product| product << mode);
        let round = |sum: i64| (sum + 0x8000) & !0xffff;
        for (op, sum) in [
            (0x584000, c + ss), (0x594000, c + su), (0x5a4000, c + us), (0x5b4000, c + uu),
            (0x5c4000, c - ss), (0x5d4000, c - su), (0x5e4000, c - us), (0x5f4000, c - uu),
            (0x418000, ss), (0x458000, su), (0x498000, us), (0x4d8000, uu),
            (0x334000, (c >> 16) + ss), (0x524000, (c >> 16) + su), (0x534000, (c >> 16) + us),
            (0x504000, round(c + ss)), (0x514000, round(c - ss)), (0x558000, round(ss)),
        ] {
            let mut init = init.to_vec();
            init.push(("ecfg", mode));
            let m = Machine::new(&[[dual(op, 0, 1, 5), NOP[1]]], &init, &data).run(1);
            assert_eq!(m.get("a0"), sum as u64 & 0xff_ffff_ffff, "{op:x} in mode {mode}");
        }
        for (op, sum) in [(0x430000, ss), (0x4b0000, us), (0x570000, round(ss))] {
            let init = [("a2", 0x1122334455), ("r1", 0x400), ("r5", 0x900), ("ecfg", mode)];
            let m = Machine::new(&[[dual(op, 10, 1, 5), NOP[1]]], &init, &data).run(1);
            assert_eq!((m.get("a2h"), m.get("a2l")), (sum as u64 >> 16 & 0xffff, 0x4455), "{op:x}");
        }
    }
}

#[test]
fn a_memory_product_sees_each_producer_at_its_own_distance() {
    // r1 is both the address and the second factor.
    let square = [dual(0x410000, 0, 1, 1), NOP[1]];
    let init = [("r1", 0x400), ("a0l", 5), ("a1l", 9)];
    let data = [(0x245, 0x500), (0x400, 3), (0x500, 7)];
    for (distance, expected) in [(1, 3 * 0x400), (2, 3 * 0x400), (3, 7 * 0x500)] {
        let mut code = [full(MOVE, R + 1, FIXED, 0x245), NOP, NOP, NOP];
        code[distance] = square;
        let m = Machine::new(&code, &init, &data).run(distance + 1);
        assert_eq!(m.get("a0"), expected, "pointer at +{distance}");
    }
    // *r1 = a0l; a1 = *r1 * a1l
    for (distance, expected) in [(1, 27), (2, 45)] {
        let mut code = [[0x315020, NOP[1]], NOP, NOP];
        code[distance] = [dual(0x410000, 1, 1, 17), NOP[1]];
        let m = Machine::new(&code, &init, &data).run(distance + 1);
        assert_eq!(m.get("a1"), expected, "store at +{distance}");
    }
    // a0l = 3 beside or in front of a1 = *r1 * a0l; then a2 = x * a1l
    let use_half = dual(0x410000, 1, 1, 16);
    let m = Machine::new(&[[0x318006, use_half], [NOP[0], 0x416542]], &init, &data).run(2);
    assert_eq!((m.get("a1"), m.get("a2")), (15, 45));
    let m = Machine::new(&[[0x318006, NOP[1]], [use_half, NOP[1]]], &init, &data).run(2);
    assert_eq!(m.get("a1"), 9);
}

#[test]
fn a_shared_register_port_clears_only_the_register_factors() {
    let init = [("r1", 0x400), ("r5", 0x900), ("r2", 7), ("rn3", 11), ("rn7", 13), ("a0", 40), ("a1", 50)];
    let data = [(0x400, 3), (0x900, 5)];
    let left = dual(0x580000, 0, INCREMENT + 1, 2); // a0 += *r1++ * r2
    for (code, sums) in [(11, (40, 50)), (15, (61, 115))] {
        let m = Machine::new(&[[left, dual(0x580000, 1, DECREMENT + 5, code)]], &init, &data).run(1);
        assert_eq!((m.get("a0"), m.get("a1")), sums);
        assert_eq!((m.get("x1"), m.get("x2"), m.get("r1"), m.get("r5")), (3, 5, 0x401, 0x8ff));
    }
}

#[test]
fn x_as_the_second_factor_is_neither_its_old_word_nor_the_new_one() {
    let old = 0x1357;
    let init = [("r1", 0x400), ("rn1", 3), ("r4", 0x900), ("x1", old), ("x2", old),
        ("a0", 0x1234_5678), ("a1l", 5), ("a2", 0x11_2233_4455)];
    let data = [(0x400, 0xfffe), (0x403, 7), (0x900, 0x1111), (0x901, 0x2222)];
    let next = 0x416542; // a2 = x * a1l
    for mode in [0, 1] {
        let mut init = init.to_vec();
        init.push(("ecfg", mode));
        for (op, sum, flags) in [
            (0x450000, 0, 8), (0x490000, 0, 8), (0x4d0000, 0, 8),
            (0x590000, 0x1234_5678, 0), (0x5a0000, 0x1234_5678, 0), (0x5b0000, 0x1234_5678, 0),
        ] {
            let word = dual(op, 0, INCREMENT + 1, 20);
            for (side, pair, reader) in [(0, [word, NOP[1]], [next, NOP[1]]), (1, [NOP[0], word], [NOP[0], next])] {
                let m = Machine::new(&[pair, reader], &init, &data).run(1);
                assert_eq!((m.get("a0"), m.get("r1")), (sum, 0x401), "{word:x} on side {side}");
                assert_eq!(m.get("est") >> (6 * side) & 0x3f, flags, "{word:x} on side {side}");
                let latches = if side == 0 { (0xfffe, old) } else { (old, 0xfffe) };
                assert_eq!((m.get("x1"), m.get("x2")), latches, "{word:x} on side {side}");
                let m = Machine::new(&[pair, reader], &init, &data).run(2);
                assert_eq!(m.get("a2"), (-10i64 << mode) as u64 & 0xff_ffff_ffff, "{word:x} on side {side}");
            }
        }
        // a2h = *(r1+rn1) * (unsigned)x
        let m = Machine::new(&[[0x469468, NOP[1]]], &init, &data).run(1);
        assert_eq!((m.get("a2h"), m.get("a2l"), m.get("x1"), m.get("r1")), (0, 0x4455, 7, 0x400));
        // *(long*)r4 = (unsigned)*r1++ * x
        let m = Machine::new(&[[0x489268, NOP[1]], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(0x900), m.word(0x901), m.get("x1"), m.get("r1")), (0, 0, 0xfffe, 0x401));
    }
}

#[test]
fn unproved_memory_products_have_no_effects() {
    let two = dual(0x584000, 0, 0, 1); // *r0 * *r1
    for pair in [
        [dual(0x580000, 0, 1, 20), NOP[1]], // x as the second factor of a signed sum
        [dual(0x410000, 0, 1, 20), NOP[1]], // of a signed product
        [dual(0x5e0000, 0, 1, 20), NOP[1]], // of a difference
        [dual(0x500000, 0, 1, 20), NOP[1]], // of a rounded sum
        [dual(0x520000, 0, 1, 20), NOP[1]], // beside a shifted addend
        [dual(0x550000, 0, 1, 20), NOP[1]], // of a rounded product
        [dual(0x490000, 0, 1, 20) | 1, NOP[1]], // with ifexe
        [0x495028, NOP[1]],                 // a0 = (unsigned)x * x, not its square
        [0x4950a8, NOP[1]],                 // a0 = (unsigned)ff1 * x
        [dual(0x580000, 0, 1, 21), NOP[1]], // a4l
        [dual(0x410000, 0, 1, 29), NOP[1]], // a5h
        [dual(0x580000, 0, 1, 30), NOP[1]], // op1
        [dual(0x584000, 6, 1, 5), NOP[1]],
        [dual(0x430000, 14, 1, 5), NOP[1]],
        [two, dual(0x580000, 1, 2, 22)],    // a third address in r0-r3
        [two | 1, dual(0x580000, 0, 5, 22)], // a second write beside a conditional one
        [0x40781a & !0xe | 2, NOP[1]],      // *(long*)r0 = sqr(*(r1+rn1))
        [NOP[0], 0x58d1e2],                 // op1 as the first factor
    ] {
        let mut machine = Machine::new(&[pair], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn a_long_product_limits_only_signed_factors_and_scales_both() {
    // *(long*)r0 = *r4 * *r6; the bank of the factors is not that of the result.
    let signed = 0x40c000 | 2 << 1;
    let unsigned = signed | 3 << 18;
    let init = [("r0", 0xffff), ("r4", 0x900), ("r6", 0x902), ("est", 0x4c4)];
    for (word, factors, mode, stored, flags) in [
        (signed, (0xfffe, 3), 0, 0xffff_fffa, 0x4d4),
        (unsigned, (0xfffe, 3), 0, 0x2_fffa, 0x4c4),
        (signed, (0x8000, 0x8000), 1, 0x8000_0000, 0x4e4),
        (signed, (0x8000, 0x8000), 9, 0x7fff_ffff, 0x4e4),    // S
        (unsigned, (0x8000, 0x8000), 9, 0x8000_0000, 0x4e4),
        (signed, (0x8000, 0x8000), 5, 0x7fff_ffff, 0x4e4),    // ALIM
        (unsigned, (0x8000, 0x8000), 5, 0x8000_0000, 0x4e4),
        (signed, (0x8000, 0x8000), 0x21, 0x4000_0000, 0x4e4), // SR1
        (unsigned, (0xffff, 0xffff), 0x21, 0xfffe_0001, 0x4e4),
    ] {
        let mut init = init.to_vec();
        init.push(("ecfg", mode));
        let data = [(0x900, factors.0), (0x902, factors.1)];
        let m = Machine::new(&[[word, NOP[1]], NOP, NOP], &init, &data).run(3);
        // The long word wraps from the end of DATA.
        assert_eq!(m.word(0) << 16 | m.word(0xffff), stored, "{word:x} in mode {mode:x}");
        assert_eq!((m.get("est") & 0xfff, m.get("x1")), (flags, factors.0), "{word:x} in mode {mode:x}");
    }
}

#[test]
fn a_rounded_word_moves_up_the_unit_with_its_scale() {
    // round(*(r4+=rn4) = *r1++ * r2)
    let word = 0x548000 | (STEP_INDEX + 4) << 11 | (INCREMENT + 1) << 6 | 2 << 1;
    for (factor, mode, stored) in [
        (0x100, 0, 1), (0x100, 0x20, 1), (0x180, 0, 2), (0x180, 0x20, 1), (0x80, 0x20, 0), (0x80, 0, 1),
    ] {
        let init = [("r1", 0x400), ("r2", factor), ("r4", 0x900), ("rn4", 5), ("ecfg", mode)];
        let m = Machine::new(&[[NOP[0], word], NOP, NOP], &init, &[(0x400, 0x100)]).run(3);
        assert_eq!(m.word(0x900), stored, "{factor:x} in mode {mode:x}");
        assert_eq!((m.get("r1"), m.get("r4"), m.get("x2")), (0x401, 0x905, 0x100));
    }
}

#[test]
fn a_second_store_follows_the_step_of_the_first_store_alone() {
    // round(rmw1 = *r4-- * *r1..) || round(*r1 = ff1 * ff2)
    let right = 0x56b000 | 1 << 8 | 2 << 6 | 23 << 1;
    for (left, next) in [(STEP_INDEX, 0x403), (INCREMENT, 0x401)] {
        let left = dual(0x570000, 6, DECREMENT + 4, left + 1);
        let init = [("r1", 0x400), ("rn1", 3), ("r4", 0x900), ("ff1", 0x4000), ("ff2", 0x2000)];
        let data = [(0x400, 0x4000), (0x3ff, 0x5555), (0x900, 0x4000)];
        let m = Machine::new(&[[left, right], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(0x400), m.word(0x3ff), m.word(0x900)), (0x800, 0x5555, 0x1000));
        assert_eq!((m.get("r1"), m.get("r4")), (next, 0x8ff));

        // *r4 = a0l must use the decrement of the changed word, even
        // though the left side also read through r1 after choosing r4.
        let mut init = init.to_vec();
        init.push(("a0l", 0x2711));
        let m = Machine::new(&[[left, 0x315080], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(0x8ff), m.word(0x900), m.get("r4")), (0x2711, 0x1000, 0x8ff));
    }
}

#[test]
fn a_rounded_product_can_replace_either_factor() {
    let init = [("r1", 0x400), ("r5", 0x900), ("rn1", 3)];
    let data = [(0x400, 0x4000), (0x403, 0x3000), (0x900, 0x2000)];
    for (word, at, value, next) in [
        (dual(0x570000, 6, INCREMENT + 1, PLAIN + 5), 0x400, 0x800, 0x401),
        (dual(0x570000, 7, INCREMENT + 1, PLAIN + 5), 0x900, 0x800, 0x401),
        (dual(0x570000, 6, INCREMENT + 1, INCREMENT + 1), 0x400, 0x1000, 0xffff), // read and write
        (dual(0x570000, 7, INCREMENT + 1, PLAIN + 1), 0x400, 0x1000, 0x401),
        (0x578000 | 6 << 9 | 1 << 6 | 5 << 1, 0x403, 0x600, 0x400), // round(rmw1 = *(r1+rn1) * *r5)
    ] {
        let m = Machine::new(&[[word, NOP[1]], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(at), m.get("r1"), m.get("r5")), (value, next, 0x900), "{word:x}");
    }
}

#[test]
fn a_condition_stops_a_product_before_the_read_or_before_the_result() {
    let old = [("a0", 100), ("r1", 0x400), ("r4", 0x900), ("r2", 7), ("x1", 9), ("ccfg1", 0x2000)];
    let data = [(0x400, 3), (0x900, 0x5555)];
    for (history, ce, early, late) in [(0, 0x1000, false, false), (0xffff, 0, true, false), (0xffff, 0x1000, true, true)] {
        let mut init = old.to_vec();
        init.extend([("gateHistory", history), ("est", ce | 0x3f)]);
        // ifexe(ce1) a0 += *r1++ * r2
        let m = Machine::new(&[[dual(0x580001, 0, INCREMENT + 1, 2), NOP[1]]], &init, &data).run(1);
        assert_eq!((m.get("r1"), m.get("x1")), if early { (0x401, 3) } else { (0x400, 9) });
        assert_eq!((m.get("a0"), m.get("est") & 0x3f), if late { (121, 4) } else { (100, 0x3f) });
        // ifexe(ce1) round(*r4 = *r1++ * r2)
        let store = 0x548001 | 4 << 11 | (INCREMENT + 1) << 6 | 2 << 1;
        let m = Machine::new(&[[store, NOP[1]], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(0x900), m.get("r1")), (if late { 0 } else { 0x5555 }, 0x400 + u64::from(early)));
    }
}

#[test]
fn only_a_step_admitted_in_d1_reaches_the_other_side() {
    let data = [(0x400, 3), (0x401, 7), (0x8000, 11)];
    for (early, current) in STAGES {
        let init = [
            &held_conditions(0, early, current)[..],
            &[("r1", 0x400), ("rn1", 3), ("r5", 0x8000), ("a0l", 1), ("a1l", 2), ("a2l", 13)],
        ].concat();
        let run = |left, right| Machine::new(&[[left, right], NOP, NOP], &init, &data).run(3);
        let next = 0x400 + u64::from(early);
        let second = if early { 7 } else { 3 };
        // A load, a zero-extending load and a copy all send the same read step.
        for left in [0x31a423, 0x30a823, index_from_step(5, INCREMENT + 1) | 1] {
            for (right, pointer) in [(0x31a442, next), (0x31a462, next + 1), (0x31a452, 0x403)] {
                let m = run(left, right);
                assert_eq!((m.get("a1l"), m.get("r1")), (second, pointer), "{left:x} {right:x} {early}/{current}");
            }
        }
        // A grouped r1++ conflicts only with a step admitted by D1.
        let m = run(0x31a423, 0x2c8040);
        assert_eq!(m.get("r1"), if early { 0xffff } else { 0x401 });
        let m = run(half_pointer(ADDL, 0, 2, 1) | 1, half_pointer(ADDL, 1, 0, 1));
        assert_eq!((m.get("a1l"), m.get("r1")), (2 + second, next));
        // EX can cancel the first store without cancelling its step.
        let m = run(0x315223, 0x315224);
        assert_eq!((m.word(next), m.get("r1")), (13, next + 1));
        if early { assert_eq!(m.word(0x400), if current { 2 } else { 3 }); }
        let m = run(step_from_index(INCREMENT + 1, 5) | 1, 0x315022);
        assert_eq!((m.word(next), m.get("r1")), (2, next));
        // Opposite kinds share the old address, not the step. Two index
        // updates of the same kind also need two independent adders.
        let m = run(0x31a423, 0x315224);
        assert_eq!((m.word(0x400), m.get("r1")), (13, if early { 0xffff } else { 0x401 }));
        let best = choice_word(MAX, 9, 0, 1);
        for (left, right) in [
            (best, best),
            (limit_round(LIMIT_WORD, 9, 0), limit_lim(LIMIT_WORD, 9, 1)),
        ] {
            let m = run(left | 1, right);
            assert_eq!(m.get("r1"), if early { 0xffff } else { 0x403 }, "{left:x}");
        }
    }
}

#[test]
fn a_guarded_in_place_change_steps_only_the_store_path() {
    let step = in_place(ADD, 16, INCREMENT) | 1;
    for (early, current) in STAGES {
        let init = [&held_conditions(0, early, current)[..], &[("r0", 0x400), ("a0l", 1), ("a1l", 2)]].concat();
        let run = |left, right| Machine::new(&[[left, right], NOP, NOP], &init, &[(0x400, 10), (0x401, 20)]).run(3);
        let next = 0x400 + u64::from(early);
        let m = run(step, in_place(ADD, 17, INCREMENT));
        assert_eq!((m.word(next), m.get("r0")), (if early { 22 } else { 12 }, next + 1));
        for left in [step, change_one_word(NARROW_INC, 2, 0) | ON_CE] {
            let m = run(left, 0x31a440);
            assert_eq!((m.get("a1l"), m.get("r0")), (10, next));
            assert_eq!(m.word(0x400), if early && current { 11 } else { 10 });
        }
    }
}

#[test]
fn a_second_side_can_chain_its_own_reads_beside_an_unrelated_step() {
    let data = [(0x400, 5), (0x401, 6), (0x8000, 3), (0x8001, 7)];
    for early in [false, true] {
        let init = [&held_conditions(0, early, true)[..], &[("r0", 0x400), ("r5", 0x8000), ("a0", 2)]].concat();
        // a1 = *(long*)r0++ || a0 += *r5++ * *r5++
        for first in [0x31d8a0, 0x31d8a1] {
            let m = Machine::new(&[[first, 0x58456a]], &init, &data).run(1);
            assert_eq!((m.get("a0"), m.get("r5")), (23, 0x8002));
            assert_eq!(m.get("r0"), if first & 1 == 0 || early { 0x402 } else { 0x400 });
        }
    }
    // *(long*)(r1+=rn1) = (unsigned)*(r5+=rn5) * (unsigned)*(r5+=rn5)
    for pair in [[NOP[0], 0x4cd2aa], [0x4cd2aa, NOP[1]]] {
        let init = [("r1", 0x400), ("rn1", 4), ("r5", 0x8000), ("rn5", 1)];
        let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
        assert_eq!((m.get("r1"), m.get("r5"), m.word(0x400), m.word(0x401)), (0x404, 0xffff, 9, 0));
    }
    // The right load follows the left decrement. r2 shares rn3's read port;
    // r6 does not. The two DATA words reach x1 and x2 in either case.
    let init = [("r3", 0x400), ("rn3", 3), ("r5", 0x8001), ("r2", 0x4000), ("r6", 0x4000), ("a5h", 1)];
    let data = [(0x400, 5), (0x401, 6), (0x8000, 0x2000), (0x8001, 0x7000)];
    for (right, values) in [(0x426d44, (0, 0, 0)), (0x426d4c, (0x5000, 1, 0x800))] {
        let m = Machine::new(&[[0x48af56, right], NOP, NOP], &init, &data).run(3);
        assert_eq!((m.get("r3"), m.get("r5"), m.get("x1"), m.get("x2")), (0x403, 0x8001, 0x7000, 0x2000));
        assert_eq!((m.word(0x400), m.word(0x401), m.get("a5h")), values);
    }
    // A direct write colliding with the first step leaves the next address unknown.
    for direct in [0x2c3e0a, 0x2c4bf8] { // r5 == sp, link(r5, -4)
        for product in [0x48d7a2, 0x58474a] {
            let result = Machine::new(&[[direct, product]], &init, &data).enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{direct:x} {product:x}: {result:?}");
        }
    }
}

#[test]
fn a_step_behind_a_conditional_one_sees_whether_it_happened() {
    let data = [(0x400, 3), (0x401, 7), (0x402, 11)];
    let init = [("r1", 0x400), ("rn1", 2), ("ff1", 1), ("ccfg1", 0x2000), ("est", 0x1000)];
    for (first, second, stopped, taken) in [
        (INCREMENT, INCREMENT, (3, 0x401), (7, 0x402)),
        (INCREMENT, PLAIN, (3, 0x400), (7, 0x401)),
        (INCREMENT, STEP_INDEX, (3, 0x402), (7, 0x402)),
        (STEP_INDEX, INCREMENT, (3, 0x401), (3, 0xffff)),
    ] {
        for (history, expected) in [(0, stopped), (0xffff, taken)] {
            // ifexe(ce1) a0 = *r1.. * ff1 || a1 = *r1.. * ff1
            let pair = [dual(0x410001, 0, first + 1, 22), dual(0x410000, 1, second + 1, 22)];
            let mut init = init.to_vec();
            init.push(("gateHistory", history));
            let m = Machine::new(&[pair], &init, &data).run(1);
            assert_eq!((m.get("a1"), m.get("r1")), expected, "{first:x} {second:x} after {history:x}");
            assert_eq!(m.get("a0"), if history == 0 { 0 } else { 3 });
        }
    }
    // Two steps of the right side alone do not depend on the left one.
    let pair = [dual(0x410001, 0, INCREMENT + 5, 22), dual(0x418000, 1, INCREMENT + 1, INCREMENT + 1)];
    let m = Machine::new(&[pair], &init, &data).run(1);
    assert_eq!((m.get("a1"), m.get("r1")), (21, 0x402));
}

// A comparison with DATA, by the shape of its two operands. Codes as in the
// full word: a mode and a register, or a register of the arithmetic list.
#[derive(Clone, Copy, Debug)]
enum Pair {
    Indexed(u32, u32),
    IndexedStep(u32, u32),
    StepIndexed(u32, u32),
    Steps(u32, u32),
    WordIndexed(u32, u32),
    WordStep(u32, u32),
    LongAcc(u32, u32),
    AccLong(u32, u32),
}

fn compare_data(unsigned: u32, operands: Pair) -> u32 {
    0x208000 | unsigned << 13 | match operands {
        Pair::Indexed(a, b) => 0x1d80 | a << 4 | b << 1,
        Pair::IndexedStep(a, b) => 0x1400 | a << 6 | b << 1,
        Pair::StepIndexed(a, b) => 0x1000 | a << 4 | b << 1,
        Pair::Steps(a, b) => a << 6 | b << 1,
        Pair::WordIndexed(a, b) => 0x1200 | a << 4 | b << 1,
        Pair::WordStep(a, b) => 0x800 | a << 6 | b << 1,
        Pair::LongAcc(a, b) => 0x1c00 | a << 4 | b << 1,
        Pair::AccLong(a, b) => 0x1e00 | a << 5 | b << 1,
    }
}

fn beside_nop(side: usize, word: u32) -> [u32; 2] {
    let mut pair = NOP;
    pair[side] = word;
    pair
}

#[test]
fn a_comparison_with_data_subtracts_the_second_operand_on_either_side() {
    // cmpu(*(r0+rn0), *(r5+rn5)); cmp(*r5++, *(r0+rn0)); cmpu(rn0, *(r7+rn7));
    // cmp(r1, *r4--); cmp(*(long*)r0, a2); cmp(a0, *(long*)r6).
    assert_eq!(compare_data(1, Pair::Indexed(0, 5)), 0x20bd8a);
    assert_eq!(compare_data(0, Pair::StepIndexed(INCREMENT + 5, 0)), 0x209150);
    assert_eq!(compare_data(1, Pair::WordIndexed(8, 7)), 0x20b28e);
    assert_eq!(compare_data(0, Pair::WordStep(1, DECREMENT + 4)), 0x208878);
    assert_eq!(compare_data(0, Pair::LongAcc(0, 2)), 0x209c04);
    assert_eq!(compare_data(0, Pair::AccLong(0, 6)), 0x209e0c);
    for side in 0..2 {
        for (pair, at, other, r1, r6) in [
            (Pair::Indexed(1, 6), 2, 0x310, 0xffff, 0x300),
            (Pair::IndexedStep(1, INCREMENT + 6), 2, 0x300, 0xffff, 0x301),
            (Pair::StepIndexed(DECREMENT + 1, 6), 0xffff, 0x310, 0xfffe, 0x300),
            (Pair::Steps(STEP_INDEX + 1, INCREMENT + 6), 0xffff, 0x300, 2, 0x301),
            (Pair::Steps(PLAIN + 6, DECREMENT + 1), 0x300, 0xffff, 0xfffe, 0x300),
            (Pair::WordIndexed(26, 1), 0x7777, 2, 0xffff, 0x300),
            (Pair::WordStep(26, INCREMENT + 1), 0x7777, 0xffff, 0, 0x300),
        ] {
            for (first, second, signed, unsigned) in [(0x8001, 3, 0x10, 1), (3, 0x8001, 0, 0), (7, 7, 8, 9)] {
                for (op, mask, flags) in [(0, 0x1a, signed), (1, 9, unsigned)] {
                    let init = [
                        ("r1", 0xffff), ("rn1", 3), ("r6", 0x300), ("rn6", 0x10), ("a2h", first),
                        ("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                    ];
                    let issue = beside_nop(side, compare_data(op, pair));
                    let m = Machine::new(&[issue], &init, &[(at, first), (other, second)]).run(1);
                    let shift = 6 * side;
                    assert_eq!(m.get("est"), 0x7fff & !(mask << shift) | flags << shift, "{pair:?} {first:x} {second:x}");
                    assert_eq!((m.get("r1"), m.get("r6")), (r1, r6), "{pair:?}");
                }
            }
        }
    }
}

#[test]
fn a_comparison_names_every_word_register() {
    let names = [
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "rn0", "rn1", "rn2", "rn3", "rn4", "rn5", "rn6", "rn7",
        "a0l", "a1l", "a2l", "a3l", "a4l", "a5l", "ff1", "ff2", "a0h", "a1h", "a2h", "a3h", "a4h", "a5h",
    ];
    for (code, name) in names.into_iter().enumerate() {
        // The register may also be the pointer or the index of the access.
        for (pair, at) in [(Pair::WordStep(code as u32, 3), 0x400), (Pair::WordIndexed(code as u32, 3), 0x420)] {
            let value = match name { "r3" => 0x400, "rn3" => 0x20, _ => 0x5a5a };
            let init = [("r3", 0x400), ("rn3", 0x20), (name, value)];
            for (word, flags) in [(value, 9), (value + 1, 0), (value - 1, 1)] {
                let m = Machine::new(&[[compare_data(1, pair), NOP[1]]], &init, &[(at, word)]).run(1);
                assert_eq!(m.get("est"), flags, "{name}, {pair:?}, {word:x}");
            }
        }
    }
}

#[test]
fn two_words_through_one_pointer_step_once_each() {
    let window = [("r0", 0x403), ("rn0", 3), ("pacfg", 3), ("rl0", 0x400), ("rm0", 3)];
    let words = [(0x403, 7), (0x404, 9), (0x406, 5)];
    for (pair, flags, end) in [
        // The second word is outside the window; one correction covers both steps.
        (Pair::Steps(INCREMENT, INCREMENT), 0x10, 0x401),
        (Pair::Steps(INCREMENT, PLAIN), 0x10, 0x404),
        (Pair::Steps(PLAIN, INCREMENT), 8, 0x400),
        (Pair::Steps(PLAIN, PLAIN), 8, 0x403),
        // An index starts from the old pointer.
        (Pair::StepIndexed(INCREMENT, 0), 0, 0x400),
        (Pair::IndexedStep(0, INCREMENT), 0x10, 0x400),
        (Pair::Indexed(0, 0), 8, 0x403),
    ] {
        let m = Machine::new(&[[compare_data(0, pair), NOP[1]]], &window, &words).run(1);
        assert_eq!((m.get("est"), m.get("r0")), (flags, end), "{pair:?}");
    }
    // The right side goes on from the left one: 7 with 9, then 9 with 7.
    let first = compare_data(0, Pair::WordStep(16, INCREMENT));
    let second = compare_data(0, Pair::WordStep(17, INCREMENT));
    let init = [("r0", 0x403), ("a0l", 9), ("a1l", 7)];
    let m = Machine::new(&[[first, second]], &init, &words).run(1);
    assert_eq!((m.get("est"), m.get("r0")), (0x400, 0x405));
}

#[test]
fn a_comparison_samples_before_its_partner_and_both_lose_a_shared_port() {
    let words = [(0x400, 0x401), (0x500, 0), (0x501, 0x8000)];
    let init = [("r1", 0x400), ("r2", 0x800), ("r4", 0x500), ("a0l", 5), ("est", 0)];
    // cmp(r1, *r1++) uses the old pointer for both operands.
    let m = Machine::new(&[[compare_data(0, Pair::WordStep(1, INCREMENT + 1)), NOP[1]]], &init, &words).run(1);
    assert_eq!((m.get("est"), m.get("r1")), (0x10, 0x401));
    // cmpu(r1, *r4) || a1l = r2: both registers read as zero, the word does not.
    for pair in [Pair::WordStep(1, 4), Pair::WordIndexed(1, 4)] {
        for side in 0..2 {
            let mut issue = [0x31a044, 0x31a044];
            issue[side] = compare_data(1, pair);
            let m = Machine::new(&[issue], &init, &words).run(1);
            assert_eq!(((m.get("est") >> (6 * side)) & 9, m.get("a1l")), (9, 0), "{pair:?}");
        }
    }
    // a0l = *r4 beside cmp(a0l, *r4): the old half, then the new one.
    let test = compare_data(0, Pair::WordStep(16, 4));
    let m = Machine::new(&[[0x31a408, test], [test, NOP[1]]], &init, &words).run(1);
    assert_eq!((m.get("a0l"), m.get("est")), (0, 8));
    let m = Machine::new(&[[0x31a408, test], [test, NOP[1]]], &init, &words).run(2);
    assert_eq!(m.get("est") & 0x3f, 8);
}

#[test]
fn a_comparison_sees_stores_after_one_issue_and_loaded_pointers_after_two() {
    // *r1 = a1l; the new word is 9.
    let init = [("a0l", 9), ("a1l", 9), ("r1", 0x400), ("r5", 0x400), ("r7", 0x700), ("sp", 0x800)];
    let words = [(0x400, 4), (0x801, 0x600), (0x600, 9)];
    for (pair, old) in [
        (Pair::WordStep(16, 5), 0),
        (Pair::WordIndexed(16, 5), 0),
        (Pair::Steps(5, INCREMENT + 1), 8),
    ] {
        for (distance, flags) in [(1, old), (2, 8), (3, 8)] {
            let mut code = [[0x315022, NOP[1]], NOP, NOP, NOP];
            code[distance] = [compare_data(0, pair), NOP[1]];
            let m = Machine::new(&code, &init, &words).run(distance + 1);
            assert_eq!(m.get("est"), flags, "{pair:?} at +{distance}");
        }
    }
    // pop(r1) reaches the pointer and the register operand together.
    for (distance, by_pointer, by_register) in [(1, 0, [9, 0]), (2, 0, [9, 0]), (3, 8, [1, 9])] {
        let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP];
        code[distance] = [compare_data(0, Pair::WordStep(16, 1)), NOP[1]];
        let m = Machine::new(&code, &init, &words).run(distance + 1);
        assert_eq!(m.get("est"), by_pointer, "+{distance}");
        code[distance] = [compare_data(1, Pair::WordStep(1, 7)), NOP[1]];
        for (word, flags) in [0x400, 0x600].into_iter().zip(by_register) {
            let m = Machine::new(&code, &init, &[(0x801, 0x600), (0x700, word)]).run(distance + 1);
            assert_eq!(m.get("est"), flags, "+{distance}");
        }
    }
    // The pop hides a step at distance one and collides with one at distance two.
    for (distance, flags, end) in [(1, 0, 0x600), (2, 0, 0xffff), (3, 8, 0x601)] {
        let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP, NOP, NOP];
        code[distance] = [NOP[0], compare_data(0, Pair::WordStep(16, INCREMENT + 1))];
        let m = Machine::new(&code, &init, &words).run(6);
        assert_eq!((m.get("est") >> 6, m.get("r1")), (flags, end), "step at +{distance}");
    }
}

#[test]
fn a_long_comparison_extends_only_the_word_and_steps_by_the_index() {
    let words = [(0xffff, 0x5678), (0, 0x8234)];
    let init = [("r1", 0xffff), ("rn1", 3), ("r6", 0xffff), ("rn6", 5)];
    for side in 0..2 {
        for (acc, signed, unsigned) in [
            // Flags of the long word minus the accumulator.
            (0xff82345678, 8, 0),
            (0x0082345678, 0x10, 9),
            (0xff82345677, 0, 0),
            (0xff82345679, 0x10, 0),
            (0x0082345679, 0x10, 0),
            (0x0082345677, 0x10, 1),
        ] {
            for (pair, r1, r6) in [
                (Pair::LongAcc(1, 5), 0xffff, 0xffff),
                (Pair::LongAcc(STEP_INDEX + 1, 5), 2, 0xffff),
                (Pair::LongAcc(STEP_INDEX + 6, 5), 0xffff, 4),
            ] {
                for (op, flags) in [(0, signed), (1, unsigned)] {
                    let mut init = init.to_vec();
                    init.push(("a5", acc));
                    let m = Machine::new(&[beside_nop(side, compare_data(op, pair))], &init, &words).run(1);
                    assert_eq!(m.get("est"), flags << (6 * side), "{pair:?} {acc:x}");
                    assert_eq!((m.get("r1"), m.get("r6"), m.get("a5")), (r1, r6, acc));
                }
            }
        }
        // The accumulator first: 0x7fffffffff - (-1) sets V and M, and L by the mode.
        for (mode, sticky) in [(0, 4), (4, 0), (8, 0), (0x28, 4)] {
            let init = [("r6", 0x300), ("rn6", 2), ("a3", 0x7fffffffff), ("ecfg", mode)];
            let issue = beside_nop(side, compare_data(0, Pair::AccLong(3, STEP_INDEX + 6)));
            let m = Machine::new(&[issue], &init, &[(0x300, 0xffff), (0x301, 0xffff)]).run(1);
            assert_eq!((m.get("est"), m.get("r6")), ((0x12 | sticky) << (6 * side), 0x302), "mode {mode:x}");
        }
        for (acc, unsigned) in [(0x00fffffffe, 0), (0x00ffffffff, 9), (0x0100000000, 1)] {
            let issue = beside_nop(side, compare_data(1, Pair::AccLong(3, 6)));
            let m = Machine::new(&[issue], &[("r6", 0x300), ("a3", acc)], &[(0x300, 0xffff), (0x301, 0xffff)]).run(1);
            assert_eq!(m.get("est"), unsigned << (6 * side), "{acc:x}");
        }
    }
}

#[test]
fn each_half_of_a_compared_long_follows_its_own_store() {
    // *r2 = a1l changes the high half. An addition and the other bank fit beside it.
    let init = [("a0", 0x90004), ("a1l", 9), ("r2", 0x401), ("r5", 0x400)];
    for (distance, flags) in [(1, 0), (2, 8), (3, 8)] {
        let mut code = [[0x315042, NOP[1]], NOP, NOP, NOP];
        code[distance] = [compare_data(0, Pair::AccLong(0, 5)), NOP[1]];
        let m = Machine::new(&code, &init, &[(0x400, 4), (0x401, 7)]).run(distance + 1);
        assert_eq!(m.get("est"), flags, "+{distance}");
    }
    let m = Machine::new(&[[compare_data(0, Pair::AccLong(0, 5)), 0x2c8040]], &[("r5", 0x400), ("r1", 3)], &[(0x400, 0), (0x401, 0)]).run(1);
    assert_eq!((m.get("est"), m.get("r1")), (8, 4));
}

#[test]
fn lone_comparisons_use_left_flags_and_a_transfer_ages_the_store() {
    let less = compare_data(0, Pair::WordStep(16, INCREMENT + 1));
    let init = [("a0l", 5), ("r1", 0x400)];
    let code = [[0x800000 | less, less], NOP];
    let words = [(0x400, 6), (0x401, 5)];
    let m = Machine::new(&code, &init, &words).run(1);
    assert_eq!((m.get("est"), m.get("r1")), (0x10, 0x401));
    let m = Machine::new(&code, &init, &words).run(2);
    assert_eq!((m.get("est"), m.get("r1")), (8, 0x402));
    let mut m = Machine::new(&code, &init, &words);
    m.enter(1).unwrap();
    m.cpu.execute_instruction().unwrap();
    assert_eq!((m.get("est"), m.get("r1")), (0x10, 0x401));
    // goto 10 with *r1 = a0l in its last slot, then the comparison.
    for (slots, flags) in [(3, 0x10), (2, 8), (1, 8)] {
        let mut code = [NOP; 6];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = [0x315020, NOP[1]];
        code[5][0] = less;
        let m = Machine::new(&code, &init, &words).run(2);
        assert_eq!((m.get("est"), m.get("r1")), (flags, 0x401), "{slots} slots");
    }
}

fn compare_registers(unsigned: u32, first: u32, second: u32) -> u32 {
    0x209800 | unsigned << 13 | first << 5 | second << 1
}

fn compare_accumulators(unsigned: u32, first: u32, second: u32) -> u32 {
    0x209d00 | unsigned << 13 | first << 4 | second << 1
}

#[test]
fn a_guarded_comparison_steps_in_d1_and_writes_its_flags_in_ex() {
    assert_eq!(compare_accumulators(0, 4, 2) | ON_CE, 0x209d45);
    // The word for cmp, r1 and r6 after their steps, and which operand r1 points at.
    let forms = [
        (compare_accumulators(0, 4, 2), 0x400, 0x300, 1),
        (compare_registers(0, 16, 9), 0x400, 0x300, 1), // cmp(a0l,a1h)
        (compare_registers(0, 11, 9), 0x400, 0x300, 1), // cmp(rn3,a1h)
        (compare_data(0, Pair::Indexed(1, 6)), 0x400, 0x300, 1),
        (compare_data(0, Pair::IndexedStep(1, INCREMENT + 6)), 0x400, 0x301, 1),
        (compare_data(0, Pair::StepIndexed(DECREMENT + 1, 6)), 0x3ff, 0x300, 1),
        (compare_data(0, Pair::Steps(STEP_INDEX + 1, INCREMENT + 6)), 0x402, 0x301, 1),
        (compare_data(0, Pair::WordIndexed(16, 1)), 0x400, 0x300, 2),
        (compare_data(0, Pair::WordStep(16, INCREMENT + 1)), 0x401, 0x300, 2),
        (compare_data(0, Pair::LongAcc(STEP_INDEX + 1, 2)), 0x402, 0x300, 1),
        (compare_data(0, Pair::AccLong(4, STEP_INDEX + 6)), 0x400, 0x302, 1),
    ];
    // Both operands of every form, and the flags of cmp and cmpu.
    for (first, second, signed, unsigned) in [(7, 7, 8, 9), (0x8001, 7, 0x10, 1), (7, 0x8001, 0, 0)] {
        let high = |word: u64| if word & 0x8000 != 0 { 0xffff } else { 0 };
        let wide = |word: u64| if word & 0x8000 != 0 { 0xffffff0000 | word } else { word };
        for (cmp, r1, r6, operand) in forms {
            for (word, mask, flags) in [(cmp, 0x1a, signed), (cmp | 0x2000, 9, unsigned)] {
                let low = if operand == 1 { first } else { second };
                let data = [(0x400, low), (0x401, high(low)), (0x402, low), (0x300, second), (0x301, high(second)), (0x302, second)];
                let registers = [
                    ("a0l", first), ("a1h", second), ("rn3", first), ("a4", wide(first)), ("a2", wide(second)),
                    ("r1", 0x400), ("rn1", 2), ("r6", 0x300), ("rn6", 2), ("a5l", 0), ("a3l", 0x8123), ("ecfg", 0),
                ];
                for side in 0..2 {
                    let shift = 6 * side;
                    let run = |word: u32, state: &[(&'static str, u64)]| {
                        // The partner moves a3l into a5l and writes its own flags.
                        let mut pair = [0x31aaa6; 2];
                        pair[side] = word;
                        let m = Machine::new(&[pair], &[&registers[..], state].concat(), &data).run(1);
                        assert_eq!(m.get("a5l"), 0x8123, "{word:x} on side {side}");
                        ["est", "r1", "r6"].map(|name| m.get(name))
                    };
                    let beside = |est: u64| est & !(0x3b << (6 - shift)) | 0x10 << (6 - shift);
                    let written = |est: u64| est & !(mask << shift) | flags << shift;
                    let what = format!("{word:x} of {first:x} and {second:x} on side {side}");
                    let always = [("est", 0x3fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
                    assert_eq!(run(word, &always), [written(beside(0x3fff)), r1, r6], "{what}");
                    for (early, current) in STAGES {
                        let state = held_conditions(side, early, current);
                        let est = beside(state[3].1);
                        let expected = [
                            if early && current { written(est) } else { est },
                            if early { r1 } else { 0x400 }, if early { r6 } else { 0x300 },
                        ];
                        assert_eq!(run(word | ON_CE, &state), expected, "{what}, D1 {early}, EX {current}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_guarded_wide_comparison_keeps_the_guard_byte_and_the_sticky_flag() {
    // The low words agree. Only bit 32 differs, and then only the sign of a difference that overflows.
    for (first, second, flags) in [(0x0100000007, 7, 0), (7, 0x0100000007, 0x10), (7, 7, 8), (0x7fffffffff, 0xffffffffff, 0x16)] {
        for side in 0..2 {
            for current in [false, true] {
                let mut state = held_conditions(side, true, current);
                state[3].1 &= 0x3000;
                let est = state[3].1;
                let init = [&state[..], &[("a4", first), ("a2", second), ("ecfg", 0)]].concat();
                let m = Machine::new(&[on_side(side, 0x209d45)], &init, &[]).run(1);
                assert_eq!(m.get("est"), if current { est | flags << (6 * side) } else { est }, "{first:x} {second:x}");
                assert_eq!((m.get("a4"), m.get("a2")), (first, second));
            }
        }
    }
}

#[test]
fn a_guarded_comparison_sees_a_condition_at_one_for_flags_and_at_five_for_steps() {
    let word = compare_data(0, Pair::WordStep(16, INCREMENT + 1)) | ON_CE; // cmp(a0l,*r1++)
    for side in 0..2usize {
        for full in [false, true] {
            for opens in [false, true] {
                // ce1 or ce2 = a constant, in static or full mode.
                let mode = if full { 0x2000 } else { 0x3000 };
                let set = [0x800000 | if opens { 0xff } else { 0 }, 0xcde000 | (side as u32) << 9 | mode >> 6];
                let init = [
                    ("ccfg1", u64::from(mode)), ("ccfg2", u64::from(mode)), ("ctbl", if opens { 0 } else { 0xffff }),
                    ("est", if opens { 0 } else { 0x3000 }), ("gateHistory", if full && opens { 0 } else { 0xffff }),
                    ("a0l", 7), ("r1", 0x400), ("pacfg", 0),
                ];
                let check = |code: &[[u32; 2]], count, early: bool, what: &str| {
                    let m = Machine::new(code, &init, &[(0x400, 7)]).run(count);
                    let expected = (0x400 + u64::from(early), if early && opens { 8 << (6 * side) } else { 0 });
                    assert_eq!((m.get("r1"), m.get("est") & 0xfff), expected, "side {side}, full {full}, opens {opens}, {what}");
                };
                for distance in [1, 4, 5] {
                    let mut code = vec![NOP; distance + 1];
                    (code[0], code[distance]) = (set, on_side(side, word));
                    // Before the new condition arrives D1 still uses the old one, which is the opposite.
                    check(&code, distance + 1, !full || (distance >= 5) == opens, &format!("+{distance}"));
                }
                // goto 10 without slots: its empty clocks age the condition as well.
                let mut code = [NOP; 12];
                (code[0], code[1], code[5]) = (set, [0x2b0000 | 8 << 3, NOP[1]], on_side(side, word));
                check(&code, 3, !full || opens, "behind a jump");
            }
        }
    }
    // ce1 = dynamic(z1): the second comparison runs only if the one before it found equal words.
    for (second, flags) in [(5, 0), (6, 0x10)] {
        let set = [0x880080, 0xcde062];
        let code = [set, NOP, NOP, NOP, NOP, [compare_registers(0, 16, 9), NOP[1]], [compare_registers(0, 18, 11) | ON_CE, NOP[1]]];
        let init = [("a0l", 5), ("a1h", second), ("a2l", 2), ("a3h", 1), ("est", 0), ("ccfg1", 0x1000), ("ccfg2", 0x1000), ("gateHistory", 0xffff)];
        // 2 - 1 clears M and Z. Without it M of 5 - 6 stays.
        assert_eq!(Machine::new(&code, &init, &[]).run(7).get("est") & 0x1a, flags, "{second}");
    }
}

#[test]
fn a_guarded_comparison_shares_pointers_and_ports_like_other_guarded_words() {
    // ifexe(ce1) cmp(a0l,*r0++) || cmp(a0h,*r0++), then with the guard on the right.
    let [left, right] = [16, 24].map(|half| compare_data(0, Pair::WordStep(half, INCREMENT)));
    let data = [(0x400, 7), (0x401, 9)];
    let registers = [("a0l", 7), ("a0h", 9), ("r0", 0x400), ("pacfg", 0), ("ecfg", 0)];
    for (early, current) in STAGES {
        let state = |side| {
            let mut state = held_conditions(side, early, current);
            state[3].1 &= 0x3000;
            [&state[..], &registers].concat()
        };
        let m = Machine::new(&[[left | ON_CE, right]], &state(0), &data).run(1);
        let mine = if early && current { 8 } else { 0 };
        // Stopped in D1, the left side leaves the first word to the right one: 9 - 7.
        let other = if early { 8 << 6 } else { 0 };
        assert_eq!((m.get("est") & 0xfff, m.get("r0")), (mine | other, 0x401 + u64::from(early)), "D1 {early}, EX {current}");
        let m = Machine::new(&[[left, right | ON_CE]], &state(1), &data).run(1);
        assert_eq!((m.get("est") & 0xfff, m.get("r0")), (8 | mine << 6, 0x401 + u64::from(early)), "D1 {early}, EX {current}");
    }
    // The word in DATA is old one issue behind its store and new at two.
    for (distance, flags) in [(1, 0), (2, 8)] {
        let mut code = [[0x315022, NOP[1]], NOP, NOP];
        code[distance] = [compare_data(0, Pair::WordStep(16, 1)) | ON_CE, NOP[1]];
        let init = [&held_conditions(0, true, true)[..4], &[("gateHistory", 0xffff), ("a0l", 9), ("a1l", 9), ("r1", 0x400), ("ecfg", 0)]].concat();
        let m = Machine::new(&code, &init, &[(0x400, 4)]).run(distance + 1);
        assert_eq!(m.get("est") & 0x1a, flags, "+{distance}");
    }
    // A side that full mode stops may leave its port and its address units free.
    let port = compare_data(1, Pair::WordStep(1, 4));
    let long = compare_data(0, Pair::LongAcc(1, 0));
    for pair in [
        [port | ON_CE, 0x31a044], [port, 0x31a045], [0x31a044, port | ON_CE], [port | ON_CE, port | ON_CE],
        [compare_registers(0, 1, 0) | ON_CE, 0x31a044], [0x31a044, compare_registers(0, 1, 0) | ON_CE],
        [long | ON_CE, 0x31a402], [0x31a402, long | ON_CE], [long | ON_CE, long | ON_CE],
        [compare_data(0, Pair::Steps(1, 2)) | ON_CE, 0x31a400],
        [0x302648, 0x209d45], [0x209d45, 0x302644], // pop(ctbl), pop(ccfg1)
    ] {
        let result = Machine::new(&[pair, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn comparisons_without_known_operands_or_address_units_do_not_execute() {
    let mut words = vec![];
    for op in [0, 0x2000] {
        for side in 0..2 {
            for word in [
                0x2096ee, 0x209604, // an indexed word and a register
                0x208f80, 0x208fc0, // register codes 30 and 31
                0x2093e0, 0x2093f0,
                0x209c0c, 0x209c0e, 0x209ec0, 0x209ee0, // no a6 or a7
                0x209d60, 0x209d0c, 0x209bd0, 0x209a1c,
                0x2096ef, 0x208f81, 0x2093e1, 0x209c0d, 0x209ec1, 0x209d61, 0x209d0d, 0x209bd1, 0x209a1d, // the same with ifexe
            ] {
                words.push(beside_nop(side, word | op));
            }
        }
    }
    let long = compare_data(0, Pair::LongAcc(1, 0));
    let stepped = compare_data(1, Pair::AccLong(0, STEP_INDEX + 1));
    for (word, others) in [
        (compare_data(0, Pair::Steps(1, 2)), vec![0x31a400, 0x2c8040, 0x209c04]),
        (compare_data(0, Pair::Indexed(1, 1)), vec![0x31a402]),
        (long, vec![0x31a402, 0x31ac04, 0x315040, 0x2c8040, 0x310402, 0x311002, long]),
        (stepped, vec![0x31a404, 0x2c8040, 0x310402, long]),
    ] {
        for other in others {
            words.extend([[word, other], [other, word]]);
        }
    }
    for word in words {
        let mut m = Machine::new(&[word, NOP, NOP], &[], &[]);
        let result = m.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}


// Bit instructions. A full word takes the place of a move and a five-bit number.
const FULL_TESTBIT: u32 = 0xcd0000;
const FULL_SETBIT: u32 = 0xcd0400;
const FULL_CHANGEBIT: u32 = 0xcd0800;
const FULL_CLEARBIT: u32 = 0xcd0c00;
// Narrow operations, then the places *rN, *(rN+=rnN), *rN++, *rN--, *(rN+rnN) and aN.
const CLEARBIT: u32 = 0x30c000;
const SETBIT: u32 = 0x30d000;
const CHANGEBIT: u32 = 0x30e000;
const TESTBIT: u32 = 0x30f000;

fn at_pointer(op: u32, mode: u32, r: u32, bit: u32) -> u32 {
    op | 0x800 | mode << 9 | r << 6 | bit << 1
}
fn at_index(op: u32, r: u32, bit: u32) -> u32 {
    op | 0x400 | r << 6 | bit << 1
}
fn at_acc(op: u32, a: u32, bit: u32) -> u32 {
    op | a << 7 | bit << 1
}

#[test]
fn bit_instructions_change_one_bit_and_only_the_zero_flag_of_their_side() {
    // An assembler writes setbit(*r0, 2), clearbit(*(r0+rn0), 3) and changebit(a0, 1) like this.
    assert_eq!([at_pointer(SETBIT, 0, 0, 2), at_index(CLEARBIT, 0, 3), at_acc(CHANGEBIT, 0, 1)], [0x30d804, 0x30c406, 0x30e002]);
    assert_eq!(full(FULL_TESTBIT, HIGH + 5, 3, 0), [0x830000, 0xcd0274]);
    for (side, zero) in [(0, 8), (1, 0x200)] {
        let pair = |word| if side == 0 { [word, NOP[1]] } else { [NOP[0], word] };
        for old in [0, 0x7fff] {
            // All other flags survive, the FFT latch included.
            let flags = |z| if z { old | zero } else { old & !zero };
            for (op, before, after, z) in [
                (CLEARBIT, 0x0010, 0, true),
                (CLEARBIT, 0x8010, 0x8000, false),
                (SETBIT, 0, 0x0010, false),
                (CHANGEBIT, 0x0010, 0, true),
                (CHANGEBIT, 0x8000, 0x8010, false),
                (TESTBIT, 0x0010, 0x0010, false),
                (TESTBIT, 0xffef, 0xffef, true),
            ] {
                let init = [("r5", 0x300), ("rn5", 4), ("est", old), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
                for (word, at) in [(at_pointer(op, 0, 5, 4), 0x300), (at_index(op, 5, 4), 0x304)] {
                    let m = Machine::new(&[pair(word), NOP, NOP], &init, &[(at, before)]).run(3);
                    assert_eq!((m.word(at), m.get("est")), (after, flags(z)), "{word:x} side {side}");
                }
                // Bit 20, below guard bits that count for Z.
                for guard in [0, 0x80_0000_0000] {
                    let init = [("a3", before << 16 | guard), ("est", old), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
                    let m = Machine::new(&[pair(at_acc(op, 3, 20))], &init, &[]).run(1);
                    let z = z && (guard == 0 || op == TESTBIT);
                    assert_eq!((m.get("a3"), m.get("est")), (after << 16 | guard, flags(z)), "{op:x} {guard:x}");
                }
            }
        }
    }
}

#[test]
fn full_bit_instructions_reach_halves_long_words_and_registers() {
    let init = [("a2", 0x8000010000), ("r1", 0xffff), ("rn5", 0x0008), ("est", 0x0f3f)];
    let data = [(0xffff, 0x0001), (0, 0x0000), (0x245, 0x0100)];
    let words = |m: &Machine| (m.word(0xffff), m.word(0), m.word(0x245));
    for (op, place, bit, low, a2, stored, r1, z) in [
        (FULL_CLEARBIT, HIGH + 2, 0, 0, 0x8000000000, (1, 0, 0x100), 0xffff, true),
        (FULL_SETBIT, LOW + 2, 15, 0, 0x8000018000, (1, 0, 0x100), 0xffff, false),
        (FULL_CLEARBIT, ACC + 2, 16, 0, 0x8000000000, (1, 0, 0x100), 0xffff, false),
        (FULL_CHANGEBIT, FIXED, 8, 0x245, 0x8000010000, (1, 0, 0), 0xffff, true),
        (FULL_SETBIT, LONG + INCREMENT + 1, 27, 0, 0x8000010000, (1, 0x800, 0x100), 1, false),
        (FULL_CLEARBIT, LONG + STEP_BY + 1, 0, 0xfe, 0x8000010000, (0, 0, 0x100), 0xfffd, true),
        (FULL_TESTBIT, LONG + PLAIN + 1, 31, 0, 0x8000010000, (1, 0, 0x100), 0xffff, true),
        (FULL_TESTBIT, DECREMENT + 1, 0, 0, 0x8000010000, (1, 0, 0x100), 0xfffe, false),
        (FULL_TESTBIT, RN + 5, 3, 0, 0x8000010000, (1, 0, 0x100), 0xffff, false),
        (FULL_TESTBIT, R + 1, 0, 0, 0x8000010000, (1, 0, 0x100), 0xffff, false),
        // A word has no bit above 15: testbit finds a zero, the others change nothing.
        (FULL_TESTBIT, R + 1, 16, 0, 0x8000010000, (1, 0, 0x100), 0xffff, true),
        (FULL_SETBIT, LOW + 2, 18, 0, 0x8000010000, (1, 0, 0x100), 0xffff, true),
        (FULL_CHANGEBIT, HIGH + 2, 27, 0, 0x8000010000, (1, 0, 0x100), 0xffff, false),
        (FULL_CLEARBIT, PLAIN + 1, 16, 0, 0x8000010000, (1, 0, 0x100), 0xffff, false),
    ] {
        let issue = full(op, place, bit, low);
        let m = Machine::new(&[issue, NOP, NOP], &init, &data).run(3);
        // Dynamic channels follow the flags. Compare the twelve flags alone.
        let est = if z { 0x0f3f } else { 0x0f37 };
        assert_eq!((m.get("a2"), words(&m), m.get("r1"), m.get("est") & 0xfff), (a2, stored, r1, est), "{issue:x?}");
    }
}

#[test]
fn a_changed_word_is_stored_whole_and_unscaled_two_issues_later() {
    // SR1, S and FFTC change what an accumulator stores, not this.
    let init = [("r4", 0x300), ("ecfg", 0x38), ("fftv", 0)];
    let set = |bit| [at_pointer(SETBIT, 0, 4, bit), NOP[1]];
    let load = full(MOVE, LOW, FIXED, 0x300);
    for (gap, expected) in [(0, 0x8010), (1, 0x8012), (2, 0x8012)] {
        // The second change starts from the old word at distance one, and the first is lost.
        let mut issues = vec![set(1)];
        issues.extend(vec![NOP; gap]);
        issues.extend([set(4), NOP, NOP]);
        let m = Machine::new(&issues, &init, &[(0x300, 0x8000)]).run(gap + 4);
        assert_eq!((m.word(0x300), m.get("est") & 0x4000), (expected, 0), "gap {gap}");
    }
    let mut m = Machine::new(&[set(1), load, load], &init, &[(0x300, 0x8000)]).run(2);
    assert_eq!(m.get("a0l"), 0x8000);
    m.cpu.execute_instruction().unwrap();
    assert_eq!(m.get("a0l"), 0x8002);
    // An ordinary store in front, halved by SR1, is overwritten in the same way.
    for (gap, expected) in [(0, 0x0010), (1, 0x0912)] {
        let mut issues = vec![full(MOVE, PLAIN + 4, LOW + 2, 0)];
        issues.extend(vec![NOP; gap]);
        issues.extend([set(4), NOP, NOP]);
        let m = Machine::new(&issues, &[("r4", 0x300), ("ecfg", 0x20), ("a2l", 0x1204)], &[(0x300, 0)]).run(gap + 4);
        assert_eq!(m.word(0x300), expected, "store, gap {gap}");
    }
}

#[test]
fn bit_operands_follow_the_accumulator_and_pointer_boundaries() {
    // a1 = 0 in the issue before, and beside: EX reads the new value, then the old one.
    let clear = 0x318200; // a1l = 0
    let test = at_acc(TESTBIT, 1, 0);
    let init = [("a1l", 1)];
    let m = Machine::new(&[[clear, test], NOP], &init, &[]).run(1);
    assert_eq!(m.get("est") & 0x200, 0);
    let m = Machine::new(&[[clear, NOP[1]], [test, NOP[1]]], &init, &[]).run(2);
    assert_eq!(m.get("est") & 8, 8);
    // A loaded pointer arrives at the address three issues later.
    let load = full(MOVE, R + 1, FIXED, 0x245);
    for (distance, z) in [(1, 0), (2, 0), (3, 8)] {
        for word in [[at_pointer(TESTBIT, 0, 1, 0), NOP[1]], full(FULL_TESTBIT, PLAIN + 1, 0, 0)] {
            let mut issues = [load, NOP, NOP, NOP];
            issues[distance] = word;
            let m = Machine::new(&issues, &[("r1", 0x300)], &[(0x245, 0x310), (0x300, 1), (0x310, 2)]).run(distance + 1);
            assert_eq!(m.get("est") & 8, z, "distance {distance}");
        }
    }
}

#[test]
fn a_word_changed_in_place_counts_as_a_write_of_its_pointer() {
    let init = [("r0", 0x300), ("rn0", 4), ("a2l", 0x5555)];
    let data = [(0x300, 0), (0x301, 0), (0x304, 0)];
    let words = |m: &Machine| [0x300, 0x301, 0x304].map(|at| m.word(at));
    let load = 0x31a4a0; // a2l = *r0++
    let store = 0x315204; // *r0++ = a2l
    for (pair, stored, next) in [
        // Two steps of unlike kinds leave ffff; both use the old address.
        ([load, at_pointer(SETBIT, 2, 0, 1)], [2, 0, 0], 0xffff),
        ([store, at_pointer(SETBIT, 2, 0, 1)], [0x5555, 2, 0], 0x302),
        ([store, at_pointer(SETBIT, 0, 0, 1)], [0x5555, 2, 0], 0x301),
        ([load, at_pointer(TESTBIT, 2, 0, 1)], [0, 0, 0], 0x302),
        ([at_pointer(SETBIT, 2, 0, 1), NOP[1]], [2, 0, 0], 0x301),
        ([at_pointer(SETBIT, 1, 0, 1), NOP[1]], [2, 0, 0], 0x304),
        ([at_index(SETBIT, 0, 1), NOP[1]], [0, 0, 2], 0x300),
    ] {
        let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
        assert_eq!(m.get("r0"), next, "{pair:x?}");
        assert_eq!(words(&m), stored, "{pair:x?}");
    }
}

#[test]
fn a_false_condition_stops_the_store_and_only_full_mode_the_step() {
    let narrow = |side: usize, word: u32| {
        let mut pair = NOP;
        pair[side] = word | 1;
        pair
    };
    let gated = |side: usize, [low, high]: [u32; 2]| [(low & 0x3fffff) | (side as u32) << 22, high];
    for side in 0..2 {
        let z = if side == 0 { 8 } else { 0x200 };
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let init = [
                ("gateHistory", early << (6 + side)), ("est", current << (12 + side)),
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r4", 0x300), ("a1", 2),
            ];
            let both = early & current == 1;
            let run = |issue| Machine::new(&[issue, NOP, NOP], &init, &[(0x300, 2)]).run(3);
            for (issue, zero) in [
                (narrow(side, at_pointer(CLEARBIT, 2, 4, 1)), z),
                (gated(side, full(FULL_CLEARBIT, INCREMENT + 4, 1, 0)), 8),
            ] {
                let m = run(issue);
                assert_eq!(m.get("r4"), 0x300 + early, "{issue:x?}");
                assert_eq!((m.word(0x300), m.get("est") & 0xfff), if both { (0, zero) } else { (2, 0) }, "{issue:x?}");
            }
            for (issue, zero) in [
                (narrow(side, at_acc(CLEARBIT, 1, 1)), z),
                (gated(side, full(FULL_CLEARBIT, LOW + 1, 1, 0)), 8),
            ] {
                let m = run(issue);
                assert_eq!((m.get("a1"), m.get("est") & 0xfff), if both { (0, zero) } else { (2, 0) }, "{issue:x?}");
            }
            let m = run(narrow(side, at_pointer(TESTBIT, 3, 4, 0)));
            assert_eq!((m.get("r4"), m.get("est") & 0xfff), (0x300 - early, if both { z } else { 0 }));
        }
    }
    // In dynamic mode the pointer always moves and the flags of the issue before decide.
    let issues = [[at_acc(TESTBIT, 1, 0), NOP[1]], narrow(0, at_pointer(SETBIT, 2, 4, 3)), NOP, NOP];
    for (a1, word) in [(0, 10), (1, 2)] {
        let init = [("gateHistory", 0xffff), ("ccfg1", 0x1888), ("ctbl", 0x80), ("ccfg2", 0x1000), ("r4", 0x300), ("a1", a1)];
        let m = Machine::new(&issues, &init, &[(0x300, 2)]).run(4);
        assert_eq!((m.word(0x300), m.get("r4")), (word, 0x301), "a1 {a1}");
    }
}

#[test]
fn a_store_beside_a_guarded_bit_change_does_not_wait_for_its_condition() {
    // ifexe(ce1) clearbit(*r0++, 0) || *r1 = a2l
    let change = at_pointer(CLEARBIT, 2, 0, 0) | 1;
    assert_eq!((change, full_text([change, 0x315024], &[])), (0x30cc01, "ifexe(ce1) clearbit(*r0++,0x0) || *r1 = a2l".into()));
    for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        for (store, step) in [(0x315024, 0), (0x315224, 1)] {
            let init = [
                ("gateHistory", early << 6), ("est", current << 12 | 0x2000), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ("r0", 0x300), ("r1", 0x400), ("a2l", 0x5555),
            ];
            let m = Machine::new(&[[change, store], NOP, NOP], &init, &[(0x300, 3), (0x400, 9)]).run(3);
            let changed = if early & current == 1 { 2 } else { 3 };
            assert_eq!((m.word(0x300), m.word(0x400)), (changed, 0x5555), "{store:x} {early} {current}");
            assert_eq!((m.get("r0"), m.get("r1")), (0x300 + early, 0x400 + step), "{store:x} {early} {current}");
        }
    }
    // *r0 = a2l, *r0++ = a2l and a2l = *r0++ depend on whether r0 has moved.
    for other in [0x315004, 0x315204, 0x31a4a0] {
        let result = Machine::new(&[[change, other], NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{other:x}: {result:?}");
    }
    // A register read on the right does not use the address unit of the step.
    let init = [("gateHistory", 0), ("est", 0), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r0", 0x300), ("r1", 0x1234)];
    let m = Machine::new(&[[change, 0x31a002], NOP, NOP], &init, &[(0x300, 3)]).run(3);
    assert_eq!((m.get("a0l"), m.get("r0"), m.word(0x300)), (0x1234, 0x300, 3));
}

#[test]
fn unproved_bit_forms_keep_their_text_but_have_no_pcode() {
    let set = at_pointer(SETBIT, 0, 0, 1);
    for issue in [
        [set, at_acc(TESTBIT, 1, 1)],                      // one bit unit
        [at_pointer(SETBIT, 2, 0, 1) | 1, 0x310006],       // full mode could stop the first step of r0
        [at_acc(SETBIT, 1, 1) | 1, 0x31aa24],              // a guarded write beside a1l = a2l
        [0x31aa24, at_acc(SETBIT, 1, 1) | 1],
        [set | 0x20, NOP[1]],                              // reserved pad
        [at_acc(SETBIT, 1, 1) | 0x40, NOP[1]],
        [at_acc(SETBIT, 6, 1), NOP[1]],
        full(FULL_SETBIT, R + 1, 1, 0),
        full(FULL_CLEARBIT, RN + 1, 1, 0),
        full(FULL_SETBIT, 0x96, 1, 0),                     // ff1
        full(FULL_TESTBIT, 0x97, 1, 0),
        full(FULL_SETBIT, ACC + 6, 1, 0),
        full(FULL_SETBIT, LOW, 0x21, 0),
        [0x810000, 0xcd1648],
        [0x810000, 0xcd0649],
    ] {
        let mut m = Machine::new(&[issue, NOP], &[], &[]);
        assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

#[test]
fn a_serial_test_leaves_the_other_word_for_the_next_issue() {
    let first = at_acc(TESTBIT, 2, 4) | 0x800000;
    let next = at_acc(SETBIT, 2, 4);
    let mut m = Machine::new(&[[first, next]], &[("a2", 1)], &[]).run(1);
    assert_eq!(m.cpu.get_execute_address().get_offset(), 3);
    assert_eq!((m.get("a2"), m.get("est") & 8), (1, 8));
    m.cpu.execute_instruction().unwrap();
    assert_eq!((m.get("a2"), m.get("est") & 8), (17, 0));
}

#[test]
fn a_test_in_the_last_call_slot_keeps_its_flags_and_the_link() {
    let probe = [0x2c3e00, at_acc(TESTBIT, 2, 7)]; // r0 == sp in the same issue
    for (carry, next, sp) in [(0, 6, 0x300), (1, 8, 0x2fe)] {
        for (a2, z) in [(0x100, 0x200), (0x180, 0)] {
            let m = Machine::new(
                &[[0x288022, NOP[1]], NOP, probe, NOP, NOP],
                &[("sp", 0x300), ("a2", a2), ("est", carry | (0x200 ^ z))],
                &[(0x2ff, 0x1234), (0x300, 0x5678)],
            ).run(1);
            assert_eq!(m.cpu.get_execute_address().get_offset(), next * 3);
            assert_eq!((m.get("est") & 0x201, m.get("r0"), m.get("sp")), (z | carry, 0x300, sp));
            assert_eq!((m.word(0x2ff), m.word(0x300)), (6, 0));
        }
    }
}

/// Narrow shifts with a DATA operand: the opcode and the place of the destination.
type ShiftShape = (u32, u32);
const SHIFT_INDEXED_ACC: ShiftShape = (0x3bf800, 8);
const SHIFT_LONG_ACC: ShiftShape = (0x3be000, 9);
const SHIFT_INDEXED_HALF: ShiftShape = (0x3bd000, 8);
const SHIFT_ACC_LONG: ShiftShape = (0x3bc000, 8);
const SHIFT_WORD_ACC: ShiftShape = (0x3b8000, 10);
const SHIFT_REG_LONG: ShiftShape = (0x3b4000, 10);
const SHIFT_REG_WORD: ShiftShape = (0x3b0000, 10);
const SHIFT_WORD_HALF: ShiftShape = (0x3a8000, 10);

/// The count is a half or ff. A signed shift sets `sign`.
fn shift_narrow(sign: u32, (op, at): ShiftShape, dst: u32, src: u32, count: u32) -> u32 {
    op | sign << 18 | dst << at | src << 5 | count << 1
}

/// Operand codes as in `full`, but 0x86 shifts the source in place and 0x8f is the literal.
fn shift_full(sign: u32, dst: u32, src: u32, count: u32, low: u32) -> [u32; 2] {
    [0x800000 | (count & 0x3f) << 16 | low, 0xf00000 | sign << 17 | dst << 9 | src << 1 | count >> 7]
}

fn shift_alone(word: u32) -> [u32; 2] {
    [word, NOP[1]]
}

#[test]
fn shifts_from_data_extend_at_the_width_of_the_operands() {
    // As an assembler writes them.
    assert_eq!(shift_narrow(1, SHIFT_INDEXED_ACC, 0, 0, 8), 0x3ff810); // a0 = *(r0+rn0) << a0h
    assert_eq!(shift_narrow(1, SHIFT_LONG_ACC, 0, 10, 4), 0x3fe148); // a0 = *(long*)(r2+=rn2) << a4l
    assert_eq!(shift_narrow(1, SHIFT_INDEXED_HALF, 0, 6, 4), 0x3fd0c8); // a0l = *(r6+rn6) << a4l
    assert_eq!(shift_narrow(0, SHIFT_ACC_LONG, 0, 0, 3), 0x3bc006); // *(long*)r0 = (unsigned)a0 << a3l
    assert_eq!(shift_narrow(1, SHIFT_WORD_ACC, 0, 8, 7), 0x3f810e); // a0 = *(r0+=rn0) << ff2
    assert_eq!(shift_narrow(1, SHIFT_REG_LONG, 0, 4, 8), 0x3f4090); // *(long*)r0 = r4 << a0h
    assert_eq!(shift_narrow(1, SHIFT_REG_WORD, 0, 7, 0), 0x3f00e0); // *r0 = r7 << a0l
    assert_eq!(shift_narrow(1, SHIFT_WORD_HALF, 0, 7, 13), 0x3e80fa); // a0l = *r7 << a5h
    let init = [("r1", 0x300), ("rn1", 2), ("a4l", 4), ("est", 0x0fc6), ("a0", 0x7755556666)];
    let words = [(0x300, 0xf123), (0x301, 0x8abc), (0x302, 0x0456)];
    for (sign, shape, value, flags) in [
        (1, SHIFT_WORD_ACC, 0xffffff1230, 0x11),
        (0, SHIFT_WORD_ACC, 0xf1230, 0),
        (1, SHIFT_LONG_ACC, 0xf8abcf1230, 0x31),
        (0, SHIFT_LONG_ACC, 0x08abcf1230, 0x20),
        (1, SHIFT_INDEXED_ACC, 0x4560, 0),
        (1, SHIFT_WORD_HALF, 0x7755551230, 0x31),
        (0, SHIFT_WORD_HALF, 0x7755551230, 0x21),
        (1, SHIFT_INDEXED_HALF, 0x7755554560, 0),
    ] {
        let m = Machine::new(&[shift_alone(shift_narrow(sign, shape, 0, 1, 4))], &init, &words).run(1);
        assert_eq!(m.get("a0"), value, "{shape:x?}, sign {sign}");
        // V, the sticky L and the flags of the right side stay.
        assert_eq!((m.get("est"), m.get("r1")), (0x0fc6 | flags, 0x300), "{shape:x?}, sign {sign}");
    }
}

#[test]
fn shifts_into_data_take_their_carry_from_the_width_of_the_destination() {
    let init = [("r1", 0x300), ("a2l", 0xf123), ("a3", 0xff8abcf123), ("a4l", 4)];
    for (sign, shape, src, low, high, flags) in [
        (1, SHIFT_REG_WORD, 18, 0x1230, 0x7777, 0x31),
        (0, SHIFT_REG_WORD, 18, 0x1230, 0x7777, 0x21),
        (1, SHIFT_REG_LONG, 18, 0x1230, 0xffff, 0x11),
        (0, SHIFT_REG_LONG, 18, 0x1230, 0x000f, 0),
        (1, SHIFT_ACC_LONG, 3, 0x1230, 0xabcf, 0x31),
    ] {
        let code = [shift_alone(shift_narrow(sign, shape, 1, src, 4)), NOP, NOP];
        let m = Machine::new(&code, &init, &[(0x301, 0x7777)]).run(3);
        assert_eq!((m.word(0x300), m.word(0x301), m.get("est")), (low, high, flags), "{shape:x?}, sign {sign}");
    }
    // Shifts by 18 and by -16: only a long has bit 32 beside it, an accumulator bit 40.
    for (sign, value, count, long, wide, stored) in [
        (1, 0x4001, 18, 0x21, 0x20, 0x00040000),
        (1, 0x8001, 16, 0x11, 0x11, 0x80010000),
        (1, 1, 17, 0, 0, 0x00020000),
        (0, 0x8001, 17, 0x21, 0x20, 0x00020000),
        (1, 0x8001, 0x70, 0x11, 0x11, 0xffffffff),
        (0, 0x8001, 0x70, 9, 9, 0),
        (1, 0x8001, 63, 8, 9, 0),
        (1, 0x8001, 0, 0x11, 0x11, 0xffff8001),
    ] {
        let init = [("r1", 0x300), ("a2l", value), ("a4l", count), ("est", u64::from(count == 0))];
        let code = [shift_alone(shift_narrow(sign, SHIFT_REG_LONG, 1, 18, 4)), NOP, NOP];
        let m = Machine::new(&code, &init, &[]).run(3);
        assert_eq!((m.word(0x301) << 16 | m.word(0x300), m.get("est")), (stored, long), "{value:x} << {count}");
        let code = [shift_full(sign, ACC, FIXED, 0xc0 | 0x14, 0x400)];
        let m = Machine::new(&code, &init, &[(0x400, value)]).run(1);
        assert_eq!(m.get("est"), wide, "a0 = {value:x} << {count}");
    }
}

#[test]
fn a_shift_count_is_the_signed_low_seven_bits_of_its_word() {
    let value: i64 = 0x7f_1234_8001 << 24 >> 24;
    let half = i64::from(value as i16);
    let by = |value: i64, count: i64| match count {
        40.. => 0,
        0.. => value << count,
        _ => value >> (-count).min(63),
    };
    // a0 = a3 << a4l; *(long*)r1 = a2l << a4l
    let program = Machine::program(&[
        shift_full(1, ACC, ACC + 3, 0xd4, 0),
        shift_alone(shift_narrow(1, SHIFT_REG_LONG, 1, 18, 4)),
        NOP,
        NOP,
    ]);
    for count in -64..64 {
        for noise in [0, 0x80, 0x5500, 0xff80] {
            let word = count as u64 & 0x7f | noise;
            let init = [("a2l", half as u64 & 0xffff), ("a3", value as u64 & 0xffffffffff), ("a4l", word), ("r1", 0x300)];
            let m = Machine::for_program(&program, &init, &[]).run(4);
            let stored = m.word(0x301) << 16 | m.word(0x300);
            let expected = (by(value, count) as u64 & 0xffffffffff, by(half, count) as u64 & 0xffffffff);
            assert_eq!((m.get("a0"), stored), expected, "{count} from {word:x}");
        }
    }
}

#[test]
fn narrow_shifts_step_like_other_accesses() {
    let words = [(0xffff, 0x11), (0, 0x22), (2, 0x33)];
    for (pointer, index, number) in [("r1", "rn1", 1), ("r6", "rn6", 6)] {
        let init = [(pointer, 0xffff), (index, 3), ("a4l", 4), ("a2", 0x155)];
        for (mode, next) in [(0, 0xffff), (1, 2), (2, 0), (3, 0xfffe)] {
            for shape in [SHIFT_WORD_ACC, SHIFT_WORD_HALF] {
                let m = Machine::new(&[shift_alone(shift_narrow(1, shape, 0, mode << 3 | number, 4))], &init, &words).run(1);
                assert_eq!((m.get("a0l"), m.get(pointer)), (0x110, next), "mode {mode}, {pointer}");
            }
        }
        for (mode, next) in [(0, 0xffff), (1, 2)] {
            let m = Machine::new(&[shift_alone(shift_narrow(1, SHIFT_LONG_ACC, 0, mode << 3 | number, 4))], &init, &words).run(1);
            assert_eq!((m.get("a0"), m.get(pointer)), (0x2200110, next), "mode {mode}, {pointer}");
            for (shape, src, high) in [(SHIFT_REG_WORD, 18, 0x22), (SHIFT_REG_LONG, 18, 0), (SHIFT_ACC_LONG, 2, 0)] {
                let code = [shift_alone(shift_narrow(1, shape, mode << 3 | number, src, 4)), NOP, NOP];
                let m = Machine::new(&code, &init, &words).run(3);
                assert_eq!((m.word(0xffff), m.word(0), m.get(pointer)), (0x1550, high, next), "mode {mode}, {pointer}");
            }
        }
    }
}

#[test]
fn a_stored_shift_is_limited_or_halved_behind_its_flags() {
    for (sign, value, ecfg, stored, flags) in [
        (1, 0x5000, 0, 0xa000, 0x20),
        (1, 0x5000, 4, 0x7fff, 0x24),
        (1, 0x5000, 8, 0x7fff, 0x24),
        (1, 0x5000, 0xc, 0x7fff, 0x24),
        (1, 0x5000, 0x20, 0x5000, 0x20),
        (1, 0x5000, 0x28, 0x5000, 0x20),
        (1, 0x5000, 0x24, 0x3fff, 0x24),
        (1, 0xa000, 0, 0x4000, 0x31),
        (1, 0xa000, 4, 0x8000, 0x35),
        (1, 0xa000, 8, 0x8000, 0x35),
        (1, 0xa000, 0x20, 0xa000, 0x31),
        (1, 0xa000, 0x24, 0xc000, 0x35),
        (1, 0xe000, 0x20, 0xe000, 0x11),
        (0, 0xa000, 0x0c, 0x4000, 0x21),
        (0, 0xa000, 0x2c, 0x4000, 0x21),
    ] {
        let init = [("r1", 0x300), ("a2l", value), ("a3", u64::from(value > 0x7fff) * 0xff00000000 | value << 16), ("a4l", 1), ("ecfg", ecfg)];
        let code = [shift_alone(shift_narrow(sign, SHIFT_REG_WORD, 1, 18, 4)), NOP, NOP];
        let m = Machine::new(&code, &init, &[]).run(3);
        assert_eq!((m.word(0x300), m.get("est")), (stored, flags), "{value:x}, ecfg {ecfg:x}");
        if sign == 1 {
            // The same number in bits 16 to 31 of an accumulator, into a word and a long.
            let low = u64::from(stored & 0xff == 0xff) * 0xffff;
            let code = [shift_full(1, PLAIN + 1, ACC + 3, 0xd4, 0), NOP, NOP];
            let m = Machine::new(&code, &init, &[]).run(3);
            assert_eq!((m.word(0x300), m.get("est")), (stored, flags), "high {value:x}, ecfg {ecfg:x}");
            let code = [shift_alone(shift_narrow(1, SHIFT_ACC_LONG, 1, 3, 4)), NOP, NOP];
            let m = Machine::new(&code, &init, &[]).run(3);
            assert_eq!((m.word(0x301), m.word(0x300), m.get("est")), (stored, low, flags), "long {value:x}, ecfg {ecfg:x}");
        }
    }
    // Bit 32 of a wide number is not C after a right shift, but SR1 still brings it down.
    for (ecfg, stored) in [(0, 0x8000), (0x20, 0x4000), (4, 0x7fff), (8, 0x7fff)] {
        let init = [("r1", 0x300), ("a3", 0x0100018000), ("a4l", 0x7f), ("ecfg", ecfg)];
        let m = Machine::new(&[shift_full(1, PLAIN + 1, ACC + 3, 0xd4, 0), NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x300), m.get("est") & !4), (stored, 0x21), "ecfg {ecfg:x}");
    }
    // SR1 scales a signed shift before the test but leaves a logical shift alone.
    for (sign, ecfg, level, seen) in [(1, 0x10, 23, 1), (1, 0x10, 24, 0), (1, 0x30, 19, 1), (1, 0x30, 20, 0), (0, 0x10, 23, 1)] {
        let init = [("r1", 0x300), ("a2l", 0x5000), ("a4l", 1), ("ecfg", ecfg), ("fftv", level)];
        let m = Machine::new(&[shift_alone(shift_narrow(sign, SHIFT_REG_WORD, 1, 18, 4)), NOP, NOP], &init, &[]).run(3);
        assert_eq!(m.get("est") >> 14, seen, "ecfg {ecfg:x}, fftv {level}");
    }
}

#[test]
fn shifts_read_late_pointers_and_stored_words_at_their_own_stage() {
    // pop(r1), then a shift through r1 or of r1 itself.
    let init = [("sp", 0x800), ("r1", 0x200), ("a4l", 4), ("a2l", 0x155)];
    let words = [(0x801, 0x20), (0x200, 1), (0x201, 2), (0x20, 3), (0x21, 4)];
    for distance in 1..=3 {
        let new = distance == 3;
        let run = |issue: [u32; 2]| {
            let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP, NOP, NOP];
            code[distance] = issue;
            Machine::new(&code, &init, &words).run(6)
        };
        for (issue, old, late) in [
            (shift_alone(shift_narrow(1, SHIFT_WORD_ACC, 0, 1, 4)), 0x10, 0x30),
            (shift_alone(shift_narrow(1, SHIFT_LONG_ACC, 0, 1, 4)), 0x200010, 0x400030),
            (shift_full(1, ACC, PLAIN + 1, 0xd4, 0), 0x10, 0x30),
            (shift_full(1, ACC, LOW + 4, PLAIN + 1, 0), 8, 0x20),
        ] {
            assert_eq!(run(issue).get("a0"), if new { late } else { old }, "{issue:x?} at +{distance}");
        }
        for issue in [
            shift_alone(shift_narrow(1, SHIFT_REG_WORD, 1, 18, 4)),
            shift_full(1, PLAIN + 1, LOW + 2, 0xd4, 0),
        ] {
            assert_eq!(run(issue).word(if new { 0x20 } else { 0x200 }), 0x1550, "{issue:x?} at +{distance}");
        }
        // *r5 = r1 << a4l
        let m = run(shift_alone(shift_narrow(1, SHIFT_REG_WORD, 5, 1, 4)));
        assert_eq!(m.word(0), if new { 0x200 } else { 0x2000 }, "data at +{distance}");
    }
    // The count is ready one issue after a move into a half, and after a load of ff1.
    let init = [("r1", 0x300), ("r2", 0x400), ("a4l", 1), ("ff1", 1)];
    for (producer, count) in [(0x318804, 4), (0x31a584, 6)] {
        let shift = shift_narrow(1, SHIFT_WORD_ACC, 0, 1, count);
        let m = Machine::new(&[[NOP[0], producer], [shift, NOP[1]]], &init, &[(0x300, 3), (0x400, 2)]);
        if count == 6 {
            assert_eq!(m.run(2).get("a0"), 12);
            let m = Machine::new(&[[shift, producer]], &init, &[(0x300, 3), (0x400, 2)]).run(1);
            assert_eq!((m.get("a0"), m.get("ff1")), (6, 2));
        } else {
            let m = Machine::new(&[[producer, NOP[1]], [shift, NOP[1]]], &init, &[(0x300, 3)]).run(2);
            assert_eq!(m.get("a0"), 12);
        }
    }
    // A stored shift is old for one issue, also for a shift in place.
    let init = [("r1", 0x300), ("a2l", 5), ("a4l", 1)];
    for (distance, loaded, last) in [(1, 6, 6), (2, 20, 20)] {
        let mut code = [NOP; 5];
        code[0] = shift_alone(shift_narrow(1, SHIFT_REG_WORD, 1, 18, 4));
        code[distance] = shift_alone(shift_narrow(1, SHIFT_WORD_ACC, 0, 1, 4));
        assert_eq!(Machine::new(&code, &init, &[(0x300, 3)]).run(5).get("a0"), loaded);
        code[distance] = shift_full(1, 0x86, PLAIN + 1, 0xd4, 0);
        assert_eq!(Machine::new(&code, &init, &[(0x300, 3)]).run(5).word(0x300), last);
    }
}

#[test]
fn full_shifts_take_any_one_operand_from_data() {
    let init = [("r1", 0x300), ("r2", 0x400), ("rn1", 2), ("a0l", 3), ("a2l", 4), ("a3", 0x12345678)];
    let words = [(0x300, 0x1234), (0x301, 0x5678), (0x302, 0x9), (0x405, 0x104), (0x400, 0xfffc), (0xffff, 0x8001), (0, 0x7)];
    for (issue, value, next) in [
        (shift_full(1, ACC, INCREMENT + 1, 0xcf, 3), 0x91a0, 0x301),
        (shift_full(1, ACC, LONG + STEP_BY + 1, 0xd2, 0xfe), 0x567812340, 0x2fe),
        (shift_full(1, ACC, LONG + FIXED, 0xd2, 0xffff), 0x78001 << 4, 0x300),
        (shift_full(1, LOW, INDEXED + 1, 0xcf, 1), 0x12, 0x300),
        (shift_full(1, LOW, LOW, DISPLACED + 2, 5), 0x30, 0x300),
        (shift_full(1, LOW, ACC + 3, PLAIN + 2, 0), 0x123, 0x300),
        (shift_full(1, ACC, 0x8f, PLAIN + 2, 0xff80), 0xfffffffff8, 0x300),
        // r1 stays the source: the operand beside it only looks like r2 in the same field.
        (shift_full(1, LOW, R + 1, DISPLACED + 2, 5), 0x3000, 0x300),
    ] {
        let m = Machine::new(&[issue], &init, &words).run(1);
        assert_eq!((m.get("a0"), m.get("r1")), (value, next), "{issue:x?}");
    }
    for (issue, at, low, high, next) in [
        (shift_full(1, 0x86, INCREMENT + 1, 0xcf, 3), 0x300, 0x91a0, 0x5678, 0x301),
        (shift_full(1, 0x86, LONG + INCREMENT + 1, 0xcf, 3), 0x300, 0x91a0, 0xb3c0, 0x302),
        (shift_full(1, 0x86, LONG + FIXED, 0xd2, 0xffff), 0xffff, 0x0010, 0x78, 0x300),
        (shift_full(1, DISPLACED + 1, LOW + 2, 0xd2, 1), 0x301, 0x40, 9, 0x300),
        (shift_full(1, LONG + STEP_BY + 1, ACC + 3, 0xd2, 1), 0x300, 0x6780, 0x2345, 0x301),
        (shift_full(1, PLAIN + 1, 0x8f, 0xd2, 0xfff1), 0x300, 0xff10, 0x5678, 0x300),
        (shift_full(0, LONG + PLAIN + 1, 0x8f, 0xd2, 0xfff1), 0x300, 0xff10, 0xf, 0x300),
        // *r1++ = r1 << 1 stores the old pointer at its old place.
        (shift_full(1, INCREMENT + 1, R + 1, 0xcf, 1), 0x300, 0x600, 0x5678, 0x301),
    ] {
        let m = Machine::new(&[issue, NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(at), m.word((at + 1) & 0xffff), m.get("r1")), (low, high, next), "{issue:x?}");
    }
}

#[test]
fn a_condition_stops_the_access_in_d1_and_the_shift_in_ex() {
    let words = [(0x300, 3)];
    for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
        let bits = |on: bool, at: u32| u64::from(on) << at;
        let both = early && current;
        for channel in 0..2 {
            let init = [
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", bits(early, 6 + channel)),
                ("est", bits(current, 12 + channel) | 0x80), ("r1", 0x300), ("rn1", 2), ("a0", 0x500000006), ("a2l", 5), ("a4l", 1),
            ];
            let gated = |[low, high]: [u32; 2]| [low & 0x3fffff | channel << 22, high];
            let mut loads = vec![
                (gated(shift_full(1, ACC, INCREMENT + 1, 0xd4, 0)), 6, 0x301),
                (gated(shift_full(1, ACC, LOW + 2, 0xd4, 0)), 10, 0x300),
                (gated(shift_full(1, ACC, ACC, 0xcf, 1)), 0xa0000000c, 0x300),
                (gated(shift_full(1, ACC, LOW + 2, INCREMENT + 1, 0)), 40, 0x301),
            ];
            let mut stores = vec![
                (gated(shift_full(1, INCREMENT + 1, LOW + 2, 0xd4, 0)), 10, 0x301),
                (gated(shift_full(1, 0x86, INCREMENT + 1, 0xd4, 0)), 6, 0x301),
            ];
            if channel == 0 {
                loads.extend([
                    (shift_alone(shift_narrow(1, SHIFT_WORD_ACC, 0, 0x11, 4) | 1), 6, 0x301),
                    (shift_alone(shift_narrow(1, SHIFT_WORD_HALF, 0, 9, 4) | 1), 0x500000006, 0x302),
                    ([0x3ff009, NOP[1]], 0xa0000000c, 0x300), // a0 <<= a4l
                    ([0x3e0003, NOP[1]], 0xa0000000c, 0x300), // a0 <<= 1
                    ([0x3fa249, NOP[1]], 10, 0x300),         // a0 = a2l << a4l
                    ([0x3c1203, NOP[1]], 10, 0x300),         // a0 = a2l << 1
                    ([0x3ec249, NOP[1]], 0x50000000a, 0x300), // a0l = a2l << a4l
                    ([0x3d0903, NOP[1]], 0x50000000a, 0x300), // a0l = a2l << 1
                ]);
                stores.push((shift_alone(shift_narrow(1, SHIFT_REG_WORD, 9, 18, 4) | 1), 10, 0x302));
            }
            for (issue, value, next) in loads {
                let m = Machine::new(&[issue], &init, &words).run(1);
                assert_eq!(m.get("a0"), if both { value } else { 0x500000006 }, "{issue:x?}, {early} {current}");
                assert_eq!(m.get("r1"), if early { next } else { 0x300 }, "{issue:x?}, {early} {current}");
            }
            for (issue, value, next) in stores {
                // The suppressed shift would clear C and set nothing.
                let mut init = init;
                init[3].1 |= 1;
                let m = Machine::new(&[issue, NOP, NOP], &init, &words).run(3);
                assert_eq!((m.word(0x300), m.get("est") & 1), if both { (value, 0) } else { (3, 1) }, "{issue:x?}, {early} {current}");
                assert_eq!(m.get("r1"), if early { next } else { 0x300 }, "{issue:x?}, {early} {current}");
            }
        }
    }
    // A dynamic condition takes the flags of the issue before.
    for (literal, result) in [(0, 10), (1, 7)] {
        let init = [("ccfg1", 0x18ee), ("ctbl", 0x10), ("gateHistory", 0xffff), ("a0", 7), ("a2l", 5), ("a4l", 1)];
        let m = Machine::new(&[[0x318600 | literal << 1, NOP[1]], [0x3fa249, 0x31aa24]], &init, &[]).run(2);
        assert_eq!((m.get("a0"), m.get("a1l")), (result, 5), "a3l = {literal}");
    }
    // Full mode: the step follows the condition five issues later.
    for (old, new) in [(0x3000u32, 0x2000u32), (0x2000, 0x3000), (0x2000, 0x1000)] {
        for distance in 1..=6 {
            let mut issues = vec![NOP; distance + 3];
            issues[0] = [0x800000, 0xcde000 | new >> 6];
            issues[distance] = shift_alone(shift_narrow(1, SHIFT_REG_WORD, 9, 18, 4) | 1);
            let open = if distance < 5 { old != 0x2000 } else { new != 0x2000 };
            let init = [
                ("ccfg1", u64::from(old)), ("ctbl", 0), ("gateHistory", if old == 0x2000 { 0 } else { 0xffff }),
                ("r1", 0x300), ("rn1", 2), ("a2l", 5), ("a4l", 1),
            ];
            let m = Machine::new(&issues, &init, &words).run(issues.len());
            assert_eq!((m.get("r1"), m.word(0x300)), (0x300 + 2 * u64::from(open), 3), "{old:x} -> {new:x} at {distance}");
        }
    }
}

#[test]
fn a_shift_and_its_partner_sample_before_either_writes() {
    let init = [("r1", 0x300), ("r2", 7), ("r3", 9), ("a0", 5), ("a1l", 6), ("a4l", 1)];
    let words = [(0x300, 0x11), (0x301, 0x12)];
    let load = shift_narrow(1, SHIFT_WORD_ACC, 0, 1, 4);
    // a0 = *r1 << a4l || *r1 = a0l
    let m = Machine::new(&[[load, 0x315020], NOP, NOP], &init, &words).run(3);
    assert_eq!((m.get("a0"), m.word(0x300)), (0x22, 5));
    // a0 = *r1++ << a4l || a1l = *r1++
    let m = Machine::new(&[[load | 0x200, 0x31a462]], &init, &words).run(1);
    assert_eq!((m.get("a0"), m.get("a1l"), m.get("r1")), (0x22, 0x12, 0x302));
    // *r1 = a0l << a4l || *r1 = a1l leaves the word of the right side.
    let m = Machine::new(&[[shift_narrow(1, SHIFT_REG_WORD, 1, 16, 4), 0x315022], NOP, NOP], &init, &words).run(3);
    assert_eq!(m.word(0x300), 6);
    // Two readers of one register port both get zero.
    let m = Machine::new(&[[shift_narrow(1, SHIFT_REG_WORD, 1, 2, 4), 0x31a046], NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x300), m.get("a1l"), m.get("est") & 8), (0, 0, 8));
    // a0l = *r1 << a4l || a0h = a1l: the right side also takes the other half.
    let half = shift_narrow(1, SHIFT_WORD_HALF, 0, 1, 4);
    let m = Machine::new(&[[half, 0x31ab02]], &init, &words).run(1);
    assert_eq!(m.get("a0"), 0x60000);
    // Alone in an odd word it is still the left side.
    let mut m = Machine::new(&[[0x800000 | NOP[0], load]], &init, &words);
    m.enter(1).unwrap();
    m.cpu.execute_instruction().unwrap();
    assert_eq!((m.get("a0"), m.cpu.get_execute_address().get_offset()), (0x22, 6));
}

#[test]
fn empty_transfer_clocks_retire_a_stored_shift() {
    let init = [("r1", 0x300), ("a2l", 5), ("a4l", 1)];
    for (slots, first) in [(3, 6), (2, 20), (1, 20)] {
        // goto 10 with the store in its last slot, then a shift of the stored word.
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = shift_alone(shift_narrow(1, SHIFT_REG_WORD, 1, 18, 4));
        code[5] = shift_alone(shift_narrow(1, SHIFT_WORD_ACC, 0, 1, 4));
        let m = Machine::new(&code, &init, &[(0x300, 3)]).run(2);
        assert_eq!(m.get("a0"), first, "{slots} slots");
    }
}

#[test]
fn other_shift_operands_have_no_effects() {
    let load = shift_narrow(1, SHIFT_WORD_ACC, 0, 1, 4);
    let mut words = vec![
        shift_full(1, 0x86, LOW, 0xd4, 0),
        shift_full(1, 0x87, PLAIN + 1, 0xd4, 0),
        shift_full(1, 0x86, 0x8f, 0xd4, 0),
        shift_full(1, R + 1, PLAIN + 1, 0xd4, 0),
        shift_full(1, ACC + 6, PLAIN + 1, 0xd4, 0),
        shift_full(1, LOW + 6, PLAIN + 1, 0xd4, 0),
        shift_full(1, PLAIN + 1, 0xb0, 0xd4, 0),
        shift_full(1, PLAIN + 1, ACC + 6, 0xd4, 0),
        shift_full(1, PLAIN + 1, LOW, 0xc8, 0),
        shift_full(1, PLAIN + 1, LOW, 0xde, 0),
        shift_full(1, PLAIN + 1, 0x8f, 0xcf, 0),
        shift_full(1, LOW, 0x8f, FIXED, 0x300),
        shift_full(1, LOW, DISPLACED + 1, 0xcf, 1),
        shift_full(1, FIXED, LOW, 0xcf, 1),
        shift_full(1, 0x86, STEP_BY + 1, 0xcf, 1),
        shift_alone(shift_narrow(1, SHIFT_WORD_ACC, 6, 1, 4)),
        shift_alone(shift_narrow(1, SHIFT_WORD_HALF, 7, 1, 4)),
        shift_alone(shift_narrow(1, SHIFT_INDEXED_HALF, 14, 1, 4)),
        shift_alone(shift_narrow(1, SHIFT_LONG_ACC, 0, 1, 6)),
        shift_alone(shift_narrow(1, SHIFT_ACC_LONG, 1, 6, 4)),
        shift_alone(shift_narrow(1, SHIFT_REG_WORD, 1, 30, 4)),
        shift_alone(shift_narrow(1, SHIFT_REG_LONG, 1, 16, 14)),
        [NOP[0], load], // only the left side has a shifter
        [shift_narrow(1, SHIFT_ACC_LONG, 1, 0, 4), 0x3150a0], // a third stored word
        [shift_narrow(1, SHIFT_LONG_ACC, 0, 1, 4), 0x31a444], // a third address of one bank
        // A step or a register port that full mode may withdraw.
        [load | 0x201, 0x31aa24],
        [shift_narrow(1, SHIFT_REG_WORD, 1, 2, 4) | 1, 0x31aa24],
        // A second write to an accumulator that a condition may leave alone.
        [load | 1, 0x31aa04],
        [shift_narrow(1, SHIFT_WORD_HALF, 0, 1, 4) | 1, 0x31ab04],
        [0x3e0003, 0x31aa04],
    ];
    let gated: Vec<_> = words[..15].iter().map(|&[low, high]| [low & 0x3fffff, high]).collect();
    words.extend(gated);
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn full_shifts_read_both_operands_before_any_pointer_steps() {
    // As an assembler writes them: *(r3+=rn3) = ff2 << *r2++ and *r5-- = (unsigned)*(r3+rn3) << a1l.
    assert_eq!(shift_full(1, STEP_INDEX + 3, 0x97, INCREMENT + 2, 0), [0x920000, 0xf2172e]);
    assert_eq!(shift_full(0, DECREMENT + 5, INDEXED + 3, 0xd1, 0), [0x910000, 0xf03a57]);
    let init = [("r1", 0x300), ("rn1", 2), ("r2", 0x502), ("r4", 0x400), ("r5", 0x600), ("a2l", 4)];
    let words = [
        (0x2ff, 7), (0x300, 0x1234), (0x301, 0x5678), (0x302, 9), (0x3fe, 0x7f), (0x400, 3), (0x401, 0x77), (0x502, 4),
    ];
    for (issue, at, low, high, flags, ends) in [
        (shift_full(1, INCREMENT + 4, INCREMENT + 1, 0xcf, 3), 0x400, 0x91a0, 0x77, 0x20, (0x301, 0x401)),
        (shift_full(1, LONG + PLAIN + 4, PLAIN + 1, INCREMENT + 2, 0), 0x400, 0x2340, 1, 0, (0x300, 0x400)),
        // Bits 16 to 31 of a long; C is bit 32 for either width of the destination.
        (shift_full(1, PLAIN + 4, LONG + PLAIN + 1, 0xd2, 0), 0x400, 0x6781, 0x77, 0x21, (0x300, 0x400)),
        (shift_full(1, LONG + INCREMENT + 4, LONG + INCREMENT + 1, 0xd2, 0), 0x400, 0x2340, 0x6781, 0x21, (0x302, 0x402)),
        // In place, with the count in DATA.
        (shift_full(1, 0x86, INCREMENT + 1, DECREMENT + 4, 0), 0x300, 0x91a0, 0x5678, 0x20, (0x301, 0x3ff)),
        // The first operand with a displacement takes the low byte.
        (shift_full(1, DISPLACED + 4, DISPLACED + 1, 0xd2, 0xff01), 0x401, 0x70, 0, 0, (0x300, 0x400)),
        (shift_full(1, DISPLACED + 4, PLAIN + 1, STEP_BY + 2, 0x0201), 0x401, 0x2340, 0, 0x21, (0x300, 0x400)),
        (shift_full(1, 0x86, STEP_BY + 1, DISPLACED + 4, 0xfe05), 0x300, 0x091a, 0x5678, 0, (0x305, 0x400)),
        (shift_full(1, FIXED, PLAIN + 1, PLAIN + 4, 0x480), 0x480, 0x91a0, 0, 0x20, (0x300, 0x400)),
        (shift_full(1, PLAIN + 4, 0x8f, PLAIN + 2, 5), 0x400, 0x50, 0x77, 0, (0x300, 0x400)),
        // One pointer for both ways: each access uses it as it was, and two steps collide.
        (shift_full(1, PLAIN + 1, INCREMENT + 1, 0xcf, 3), 0x300, 0x91a0, 0x5678, 0x20, (0x301, 0x400)),
        (shift_full(1, INCREMENT + 1, PLAIN + 1, 0xcf, 3), 0x300, 0x91a0, 0x5678, 0x20, (0x301, 0x400)),
        (shift_full(1, INCREMENT + 1, INCREMENT + 1, 0xcf, 3), 0x300, 0x91a0, 0x5678, 0x20, (0xffff, 0x400)),
        (shift_full(1, 0x86, DECREMENT + 1, PLAIN + 1, 0), 0x300, 0, 0x5678, 8, (0x2ff, 0x400)),
        (shift_full(1, 0x86, INCREMENT + 1, INCREMENT + 1, 0), 0x300, 0, 0x5678, 8, (0xffff, 0x400)),
    ] {
        let m = Machine::new(&[issue, NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(at), m.word(at + 1), m.get("est")), (low, high, flags), "{issue:x?}");
        assert_eq!((m.get("r1"), m.get("r4")), ends, "{issue:x?}");
    }
    // Two reads in a row: the count uses the pointer behind the first unit step.
    for (first, second, value, end) in [
        (INCREMENT, PLAIN, 0x12, 0x301),
        (INCREMENT, INCREMENT, 0x12, 0x302),
        (INCREMENT, STEP_INDEX, 0x12, 0x302),
        (INCREMENT, INDEXED, 0x246800, 0x301),
        (PLAIN, INDEXED, 0x246800, 0x300),
        (STEP_INDEX, INCREMENT, 0, 0xffff),
    ] {
        let issue = shift_full(1, ACC, first + 1, second + 1, 0);
        let m = Machine::new(&[issue], &init, &words).run(1);
        assert_eq!((m.get("a0"), m.get("r1")), (value, end), "{first:x} {second:x}");
    }
}

#[test]
fn full_shifts_between_data_words_keep_the_timing_of_each_access() {
    // pop(r1), then r1 as source, count and destination beside another operand.
    let init = [("sp", 0x800), ("r1", 0x200), ("r4", 0x400), ("r5", 0x500)];
    let words = [(0x801, 0x20), (0x200, 1), (0x20, 2), (0x400, 3), (0x500, 0x55)];
    for distance in 1..=3 {
        let new = distance == 3;
        for (issue, at, old, late) in [
            (shift_full(1, PLAIN + 5, PLAIN + 1, PLAIN + 4, 0), 0x500, 8, 16),
            (shift_full(1, PLAIN + 5, PLAIN + 4, PLAIN + 1, 0), 0x500, 6, 12),
            (shift_full(1, PLAIN + 1, PLAIN + 4, 0xcf, 1), if new { 0x20 } else { 0x200 }, 6, 6),
        ] {
            let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP, NOP, NOP];
            code[distance] = issue;
            let m = Machine::new(&code, &init, &words).run(6);
            assert_eq!(m.word(at), if new { late } else { old }, "{issue:x?} at +{distance}");
        }
    }
    // *r5 = *r4 << 1, then a shift that reads *r5 as its source or count.
    for (distance, source, count) in [(1, 0xaa, 0), (2, 12, 192)] {
        let mut code = [shift_full(1, PLAIN + 5, PLAIN + 4, 0xcf, 1), NOP, NOP];
        code[distance] = shift_full(1, ACC, PLAIN + 5, 0xcf, 1);
        assert_eq!(Machine::new(&code, &init, &words).run(3).get("a0"), source);
        code[distance] = shift_full(1, ACC, PLAIN + 4, PLAIN + 5, 0);
        assert_eq!(Machine::new(&code, &init, &words).run(3).get("a0"), count);
    }
    // D1 admits both steps, EX only the stored word and the flags.
    for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
        for channel in 0..2 {
            let init = [
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", u64::from(early) << (6 + channel)),
                ("est", u64::from(current) << (12 + channel) | 1), ("r1", 0x300), ("r4", 0x400), ("r5", 0x500),
            ];
            let [low, high] = shift_full(1, INCREMENT + 5, INCREMENT + 1, DECREMENT + 4, 0);
            // r4 and r5 share a group, so both of its address units are in use.
            let code = [[low & 0x3fffff | channel << 22, high], NOP, NOP];
            let m = Machine::new(&code, &init, &[(0x300, 5), (0x400, 1), (0x500, 0x55)]).run(3);
            let step = u64::from(early);
            assert_eq!((m.get("r1"), m.get("r4"), m.get("r5")), (0x300 + step, 0x400 - step, 0x500 + step));
            assert_eq!((m.word(0x500), m.get("est") & 1), if early && current { (10, 0) } else { (0x55, 1) });
        }
    }
}

#[test]
fn full_shifts_stop_at_a_third_word_from_one_zone() {
    // *(long*)r1 <<= *r4, with the count in the same zone and in the other one.
    for (at, allowed) in [(0x400, false), (0x8400, true)] {
        let init = [("r1", 0x300), ("r4", at)];
        let issue = shift_full(1, 0x86, LONG + 1, PLAIN + 4, 0);
        let mut m = Machine::new(&[issue, NOP, NOP], &init, &[(0x300, 0x1234), (0x301, 1), (at, 4)]);
        m.enter(0).unwrap();
        let result = m.cpu.execute_instruction();
        assert_eq!(result.is_ok(), allowed, "{at:x}: {result:?}");
        if allowed {
            m.cpu.execute_instruction().unwrap();
            m.cpu.execute_instruction().unwrap();
            assert_eq!((m.word(0x300), m.word(0x301)), (0x2340, 0x11));
        } else {
            assert!(result.unwrap_err().to_string().contains("Userop not hooked"));
            assert_eq!(m.get("wbYoungN"), 0);
        }
    }
}

#[test]
fn full_shifts_refuse_operands_that_compete_for_a_field_or_an_address() {
    let mut words = vec![
        shift_full(1, FIXED, FIXED, 0xd2, 0x300),
        shift_full(1, FIXED, DISPLACED + 1, 0xd2, 0x300),
        shift_full(1, STEP_BY + 1, PLAIN + 4, FIXED, 0x300),
        shift_full(1, LOW, FIXED, DISPLACED + 1, 0x300),
        shift_full(1, DISPLACED + 1, DISPLACED + 4, DISPLACED + 2, 1),
        shift_full(1, DISPLACED + 1, PLAIN + 4, 0xcf, 1),
        shift_full(1, PLAIN + 1, FIXED, 0xcf, 1),
        shift_full(1, PLAIN + 1, 0x8f, STEP_BY + 4, 1),
        // Three address units of one group. A long takes two.
        shift_full(1, PLAIN + 1, PLAIN + 2, PLAIN + 3, 0),
        shift_full(1, PLAIN + 1, INCREMENT + 1, INCREMENT + 1, 0),
        shift_full(1, LONG + 1, PLAIN + 2, 0xd2, 0),
        shift_full(1, 0x86, LONG + 5, PLAIN + 4, 0),
        shift_full(1, 0x87, PLAIN + 1, PLAIN + 4, 0),
    ];
    let gated: Vec<_> = words.iter().map(|&[low, high]| [low & 0x3fffff, high]).collect();
    words.extend(gated);
    for word in words {
        let result = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn a_shift_with_two_steps_of_one_pointer_keeps_the_access_order() {
    let init = [("r1", 0x300), ("a2l", 2)];
    let data = [(0x300, 3), (0x301, 1)];
    for (dst, src, count, at_end, value) in [
        // Two reads: a first unit step chains, a constant step does not.
        (LOW, INCREMENT + 1, STEP_BY + 1, 0x303, 6),
        (LOW, STEP_BY + 1, PLAIN + 1, 0x302, 24),
        (LOW, STEP_BY + 1, INCREMENT + 1, 0xffff, 24),
        // A read and a write both take the old address.
        (INCREMENT + 1, STEP_BY + 1, 0xd2, 0xffff, 12),
        (STEP_BY + 1, INCREMENT + 1, 0xd2, 0xffff, 12),
        (0x86, INCREMENT + 1, STEP_BY + 1, 0xffff, 24),
    ] {
        let issue = shift_full(1, dst, src, count, 2);
        let m = Machine::new(&[issue, NOP, NOP], &init, &data).run(3);
        let output = if dst == LOW { m.get("a0l") } else { m.word(0x300) };
        assert_eq!((m.get("r1"), output, m.word(0x301)), (at_end, value, 1), "{issue:x?}");
    }
}

const EXTRACTS: u32 = 0x7a;
const EXTRACTZ: u32 = 0x7b;
const INSERT: u32 = 0x7c;
// The control of a field: a long (0 to 0x3f), an accumulator, ff12 or a
// literal (length, position).
const FIELD_LITERAL: u32 = 0x4f;
const FIELD_FF12: u32 = 0x56;

fn field(op: u32, to: u32, from: u32, control: u32, low: u32) -> [u32; 2] {
    [0x800000 | (control & 0x3f) << 16 | low, op << 17 | to << 9 | from << 1 | control >> 6]
}

fn gated_field(issue: [u32; 2], channel: u32) -> [u32; 2] {
    [(issue[0] & 0x3fffff) | channel << 22, issue[1]]
}

fn set_register(m: &Machine, name: &str, value: u64) {
    m.state.borrow_mut().set_value_by_name(name, value).unwrap();
}

// One bit at a time. A signed extract repeats the last bit of its field.
fn field_bits(op: u32, old: u64, source: u64, length: u32, position: u32) -> u64 {
    let bit = |at: i32| match at {
        i32::MIN..=-1 => 0,
        0..=39 => source >> at & 1,
        _ => source >> 39 & u64::from(op != EXTRACTZ),
    };
    let (length, place) = ((length & 31) as i32, (position & 31) as i32);
    let mut result = 0;
    for at in 0..40 {
        let value = if op == INSERT {
            let shift = (position & 127) as i32;
            let shift = if shift < 64 { shift } else { shift - 128 };
            if at >= place && at < place + length { bit(at - shift) } else { old >> at & 1 }
        } else if at < length {
            bit(at + place)
        } else if op == EXTRACTS {
            if place + length > 40 { 1 } else { bit(place + length - 1) }
        } else {
            0
        };
        result |= value << at;
    }
    result
}

#[test]
fn field_lengths_take_five_bits_and_an_insert_moves_by_seven() {
    let old = 0x5a3c965ae1;
    let check = |m: &mut Machine, op: u32, source: u64, length: u32, position: u32| {
        set_register(m, "a0", old);
        set_register(m, "est", 0x7fff);
        m.cpu.execute_instruction().unwrap();
        let expected = field_bits(op, old, source, length, position);
        let zero = u64::from(expected == 0) << 3;
        let flags = if op == INSERT { 0x7ff7 | zero } else { 0x7fe7 | zero | expected >> 39 << 4 };
        assert_eq!((m.get("a0"), m.get("est")), (expected, flags), "{op:x} {source:x} {length},{position}");
    };
    let positions = [0, 1, 15, 16, 24, 31, 32, 39, 63, 64, 100, 127, 128];
    for op in [EXTRACTS, EXTRACTZ, INSERT] {
        for source in [0x9a89abcdef, 0x6576543210] {
            let init = [("a1", source), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
            // The same field from an accumulator and from ff12, then from a literal.
            let registers = [field(op, ACC, ACC + 1, 0x4a, 0xffff), field(op, ACC, ACC + 1, FIELD_FF12, 0)];
            let mut named = Machine::new(&registers, &init, &[]);
            for length in [0, 1, 8, 16, 31, 32, 0xff] {
                for position in positions {
                    named.enter(0).unwrap();
                    for (low, high) in [("a2l", "a2h"), ("ff2", "ff1")] {
                        set_register(&named, low, length.into());
                        set_register(&named, high, position.into());
                        check(&mut named, op, source, length, position);
                    }
                }
                for group in positions.chunks(4) {
                    let issues: Vec<_> =
                        group.iter().map(|position| field(op, ACC, ACC + 1, FIELD_LITERAL, length << 8 | position)).collect();
                    let mut m = Machine::new(&issues, &init, &[]);
                    m.enter(0).unwrap();
                    for &position in group {
                        check(&mut m, op, source, length, position);
                    }
                }
            }
        }
    }
}

#[test]
fn a_half_takes_sixteen_bits_of_a_field_with_the_sign_of_all_forty() {
    let init = [("a0", 0x1122334455), ("a1", 0xff12348001), ("r2", 0x8421), ("ff2", 0x7f00), ("est", 0x7c0)];
    for (issue, value, flags) in [
        (field(EXTRACTZ, LOW, LOW + 1, FIELD_LITERAL, 0x0501), 0x1122330000, 8),
        (field(EXTRACTZ, LOW, LOW + 1, FIELD_LITERAL, 0x100f), 0x112233ffff, 0),  // a word repeats its sign above bit 15
        (field(EXTRACTZ, LOW, LOW + 1, FIELD_LITERAL, 0x2000), 0x1122330000, 8),  // 32 is an empty field
        (field(EXTRACTS, HIGH, LOW + 1, FIELD_LITERAL, 0x040c), 0x11fff84455, 16),
        (field(EXTRACTS, HIGH, R + 2, FIELD_LITERAL, 0x0506), 0x11fff04455, 16),
        (field(EXTRACTZ, HIGH, R + 2, FIELD_LITERAL, 0x0a05), 0x1100214455, 0),
        (field(EXTRACTS, LOW, ACC + 1, FIELD_LITERAL, 0x1111), 0x112233891a, 16),
        (field(EXTRACTS, LOW, ACC + 1, FIELD_LITERAL, 0x111c), 0x112233fff1, 16),
        (field(EXTRACTZ, ACC, LOW + 7, FIELD_LITERAL, 0x0808), 0x7f, 0),
        (field(INSERT, LOW, LOW + 1, FIELD_LITERAL, 0x0404), 0x1122334415, 0),
        (field(INSERT, HIGH, R + 2, FIELD_LITERAL, 0x080c), 0x1112334455, 0),
        (field(INSERT, LOW, LOW + 1, FIELD_LITERAL, 0x1010), 0x1122334455, 0), // beyond the half
        (field(INSERT, LOW, LOW + 1, FIELD_LITERAL, 0x0f01), 0x1122330003, 0),
        (field(INSERT, LOW, LOW + 7, FIELD_LITERAL, 0x0800), 0x1122334400, 0),
    ] {
        let m = Machine::new(&[issue], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("est")), (value, 0x7c0 | flags), "{issue:x?}");
    }
}

#[test]
fn a_field_reads_one_word_or_long_before_its_step() {
    let data = [(0xffff, 0x1234), (0, 0x8765), (0x102, 0xf00f)];
    // a2: four bits at 8; a3: four bits at 16.
    let init = [("r1", 0xffff), ("rn1", 0x103), ("a2", 0x80004), ("a3", 0x100004)];
    for (op, from, control, low, value, next) in [
        (EXTRACTZ, INCREMENT + 1, FIELD_LITERAL, 0x0804, 0x23, 0),
        (EXTRACTZ, LONG + INCREMENT + 1, FIELD_LITERAL, 0x100c, 0x7651, 1),
        (EXTRACTS, LONG + DECREMENT + 1, FIELD_LITERAL, 0x0c14, 0xfffffff876, 0xfffd),
        (EXTRACTS, INDEXED + 1, FIELD_LITERAL, 0x080c, 0xffffffffff, 0xffff),
        (EXTRACTZ, STEP_INDEX + 1, 0x4a, 0, 2, 0x102),
        (EXTRACTZ, DISPLACED + 1, 0x4a, 1, 7, 0xffff),
        (EXTRACTZ, STEP_BY + 1, 0x4a, 0x80, 2, 0xff7f),
        (EXTRACTZ, LONG + FIXED, 0x4b, 0xffff, 5, 0xffff),
    ] {
        let issue = field(op, ACC, from, control, low);
        let m = Machine::new(&[issue], &init, &data).run(1);
        assert_eq!((m.get("a0"), m.get("r1")), (value, next), "{issue:x?}");
    }
}

#[test]
fn a_field_in_data_keeps_its_neighbours_and_ignores_the_arithmetic_modes() {
    let data = [(0xffff, 0x5ae1), (0, 0x3c96), (1, 0x7777)];
    let init = [("a1", 0x9a89abcdef), ("a2", 0x100010), ("r1", 0xffff), ("ecfg", 0x3f), ("fftv", 0), ("est", 0x3a)];
    for (op, to, control, low, words, next, est) in [
        (INSERT, INCREMENT, FIELD_LITERAL, 0x0804, (0x5ef1, 0x3c96), 0, 0x32),
        (INSERT, LONG + INCREMENT, FIELD_LITERAL, 0x0c0c, (0xfae1, 0x3cde), 1, 0x32),
        (INSERT, LONG, 0x4a, 0, (0x5ae1, 0xcdef), 0xffff, 0x32),
        (INSERT, FIXED - 1, 0x4a, 0xffff, (0x5ae1, 0x3c96), 0xffff, 0x32), // the mask is above the word
        (EXTRACTS, DECREMENT, FIELD_LITERAL, 0x0804, (0xffde, 0x3c96), 0xfffe, 0x32),
        (EXTRACTS, LONG + DECREMENT, FIELD_LITERAL, 0x0804, (0xffde, 0xffff), 0xfffd, 0x32),
        (EXTRACTZ, LONG + INCREMENT, FIELD_LITERAL, 0x0000, (0, 0), 1, 0x2a),
        (EXTRACTZ, FIXED - 1, 0x4a, 0xffff, (0x89ab, 0x3c96), 0xffff, 0x22),
    ] {
        let issue = field(op, to + 1, ACC + 1, control, low);
        let mut m = Machine::new(&[issue, NOP, NOP], &init, &data).run(1);
        assert_eq!((m.word(0xffff), m.word(0)), (0x5ae1, 0x3c96), "{issue:x?}: too early");
        m.cpu.execute_instruction().unwrap();
        m.cpu.execute_instruction().unwrap();
        assert_eq!((m.word(0xffff), m.word(0), m.word(1)), (words.0, words.1, 0x7777), "{issue:x?}");
        assert_eq!((m.get("r1"), m.get("est")), (next, est), "{issue:x?}");
    }
}

#[test]
fn an_insert_in_data_misses_a_store_of_the_preceding_issue() {
    // DATA[0x100] = a1l, then insert(*r1, a3l, 8, 4), then a load.
    let store = full(MOVE, FIXED, LOW + 1, 0x100);
    let insert = field(INSERT, PLAIN + 1, LOW + 3, FIELD_LITERAL, 0x0804);
    let load = |half| full(MOVE, half + 4, FIXED, 0x100);
    let init = [("a1l", 0x1234), ("a3l", 0xffcd), ("r1", 0x100)];
    for (distance, updated) in [(1, 0xacdf), (2, 0x1cd4), (3, 0x1cd4)] {
        let mut issues = [store, NOP, NOP, NOP, NOP, NOP];
        issues[distance] = insert;
        issues[distance + 1] = load(LOW);
        issues[distance + 2] = load(HIGH);
        let m = Machine::new(&issues, &init, &[(0x100, 0xabcf)]).run(distance + 3);
        // The next issue still sees what the insert found, or the store beside it.
        assert_eq!((m.get("a4l"), m.get("a4h"), m.word(0x100)), (0x1234, updated, updated), "{distance}");
    }
}

#[test]
fn field_operands_arrive_at_their_own_stage() {
    // A loaded pointer reaches the address and the source three issues later.
    let late = full(MOVE, R + 1, FIXED, 0x245);
    let data = [(0x245, 0x300), (0x200, 0x1111), (0x300, 0x2222)];
    // A step loses to a load that is still to land. With the one that lands
    // in the same clock it leaves ffff.
    for (distance, at, word, next) in [(1, 0x200, 0x1111, 0x300), (2, 0x200, 0x1111, 0xffff), (3, 0x300, 0x2222, 0x301)] {
        let run = |issue| {
            let mut issues = [late, NOP, NOP, NOP, NOP, NOP];
            issues[distance] = issue;
            Machine::new(&issues, &[("r1", 0x200), ("a3l", 0xf), ("a1h", 0)], &data).run(6)
        };
        assert_eq!(run(field(EXTRACTZ, LOW, R + 1, FIELD_LITERAL, 0x0c00)).get("a0l"), at);
        assert_eq!(run(field(EXTRACTZ, LOW, PLAIN + 1, FIELD_LITERAL, 0x0400)).get("a0l"), word & 15);
        let m = run(field(INSERT, INCREMENT + 1, LOW + 3, FIELD_LITERAL, 0x0404));
        assert_eq!((m.word(at), m.get("r1")), (word | 0xf0, next), "{distance}");
    }
    // An accumulator is new in the next issue, as source and as control.
    let m = Machine::new(
        &[[0x31c02a, NOP[1]], field(EXTRACTZ, LOW + 1, ACC, FIELD_LITERAL, 0x0401)],
        &[("a0", 0)],
        &[],
    ).run(2);
    assert_eq!(m.get("a1l"), 10);
    let m = Machine::new(
        &[[0x31c008, NOP[1]], field(INSERT, ACC, ACC, 0x48, 0), field(EXTRACTZ, LOW + 1, LOW, 0x4a, 0)],
        &[("a0", 0), ("a2", 0x20002)],
        &[],
    ).run(3);
    assert_eq!((m.get("a0"), m.get("a1l")), (4, 1));
    // The source is the pointer from before the step of the destination.
    let own = field(INSERT, INCREMENT + 1, R + 1, FIELD_LITERAL, 0x0800);
    let m = Machine::new(&[own, NOP, NOP], &[("r1", 0x1fe)], &[(0x1fe, 0xaa55)]).run(3);
    assert_eq!((m.get("r1"), m.word(0x1fe)), (0x1ff, 0xaafe));
}

#[test]
fn a_gated_field_steps_early_and_writes_late() {
    let init = [("a1", 0xcd), ("r1", 0x100), ("a0", 7), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
    for channel in 0..2 {
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let mut init = init.to_vec();
            init.push(("gateHistory", early << (6 + channel)));
            init.push(("est", current << (12 + channel) | 8));
            let open = early & current == 1;
            let est = current << (12 + channel) | if open { 0 } else { 8 };
            for op in [EXTRACTS, EXTRACTZ, INSERT] {
                let store = gated_field(field(op, INCREMENT + 1, ACC + 1, FIELD_LITERAL, 0x0404), channel);
                let m = Machine::new(&[store, NOP, NOP], &init, &[(0x100, 0x1111)]).run(3);
                let value = match op { EXTRACTS => 0xfffc, EXTRACTZ => 0xc, _ => 0x11d1 };
                assert_eq!(m.get("r1"), 0x100 + early);
                assert_eq!(m.word(0x100), if open { value } else { 0x1111 }, "{store:x?}");
                assert_eq!(m.get("est") & 8, est & 8);
                let load = gated_field(field(op, LOW, INCREMENT + 1, FIELD_LITERAL, 0x0404), channel);
                let m = Machine::new(&[load], &init, &[(0x100, 0x1111)]).run(1);
                assert_eq!(m.get("r1"), 0x100 + early);
                let value = if op == INSERT { 0x17 } else { 1 };
                assert_eq!((m.get("a0"), m.get("est")), (if open { value } else { 7 }, est));
            }
        }
    }
}

#[test]
fn fields_without_an_established_operand_have_no_effects() {
    let mut words = Vec::new();
    for op in [EXTRACTS, EXTRACTZ, INSERT] {
        for (to, from, control, low) in [
            (LONG, LONG + 1, FIELD_LITERAL, 0x0804), // four uses of the address units of one bank
            (LOW, INCREMENT + 2, PLAIN + 2, 0),
            (DISPLACED, DISPLACED + 1, DISPLACED + 4, 0), // three displacements
            (FIXED, DISPLACED, 0x48, 0x100),
            (RMW2, PLAIN + 1, PLAIN + 4, 0),
            (LOW, DISPLACED, FIELD_LITERAL, 0x0804),      // a literal and a displacement
            (LOW, FIXED, FIELD_LITERAL, 0x0804),
            (STEP_BY, LOW, FIELD_LITERAL, 0x0804),
            (ACC + 6, LOW, FIELD_LITERAL, 0x0804),
            (LOW + 6, LOW, FIELD_LITERAL, 0x0804),
            (R, LOW, FIELD_LITERAL, 0x0804),
            (LOW, 0x8f, 0x48, 0),
            (LOW, HIGH + 6, FIELD_LITERAL, 0x0804),
            (LOW, 0xb0, FIELD_LITERAL, 0x0804),
            (LOW, LOW, 0x4e, 0),
            (LOW, LOW, 0x50, 0),
        ] {
            words.push(field(op, to, from, control, low));
        }
    }
    words.push(field(INSERT, RMW1, PLAIN + 1, FIELD_LITERAL, 0x0804));
    for word in words.iter().copied().chain(words.iter().map(|&word| gated_field(word, 1))) {
        let result = Machine::new(&[word, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn a_field_moves_between_two_places_in_data() {
    let data = [
        (0x200, 0x5ae1), (0x201, 0x3c96), (0x202, 0x7777), (0x82ff, 0x0b), (0x8300, 0x1234), (0x8301, 0x8765),
    ];
    let init = [("r1", 0x200), ("rn1", 1), ("r4", 0x8300), ("rn4", 2), ("a2", 0x80004)];
    for (op, to, from, control, low, words, r1, r4) in [
        (EXTRACTZ, INCREMENT + 1, PLAIN + 4, FIELD_LITERAL, 0x0804, (0x23, 0x3c96), 0x201, 0x8300),
        (EXTRACTS, LONG + DECREMENT + 1, INCREMENT + 4, FIELD_LITERAL, 0x0404, (3, 0), 0x1fe, 0x8301),
        (EXTRACTZ, PLAIN + 1, LONG + DECREMENT + 4, FIELD_LITERAL, 0x100c, (0x7651, 0x3c96), 0x200, 0x82fe),
        (EXTRACTZ, INDEXED + 1, STEP_INDEX + 4, FIELD_LITERAL, 0x0800, (0x5ae1, 0x34), 0x200, 0x8302),
        (INSERT, INCREMENT + 1, DECREMENT + 4, FIELD_LITERAL, 0x0804, (0x5341, 0x3c96), 0x201, 0x82ff),
        (INSERT, LONG + 1, LONG + INCREMENT + 4, FIELD_LITERAL, 0x0c0c, (0x4ae1, 0x3c23), 0x200, 0x8302),
        // The destination takes the low byte, the source the high one.
        (INSERT, DISPLACED + 1, DISPLACED + 4, 0x4a, 0xff01, (0x5ae1, 0x3b96), 0x200, 0x8300),
        // One pointer for both: a read and a write see the same address,
        // and two steps collide.
        (EXTRACTZ, INCREMENT + 1, PLAIN + 1, FIELD_LITERAL, 0x0804, (0xae, 0x3c96), 0x201, 0x8300),
        (EXTRACTZ, INCREMENT + 1, INCREMENT + 1, FIELD_LITERAL, 0x0804, (0xae, 0x3c96), 0xffff, 0x8300),
        (INSERT, PLAIN + 1, INCREMENT + 1, FIELD_LITERAL, 0x0804, (0x5e11, 0x3c96), 0x201, 0x8300),
        (INSERT, DECREMENT + 1, INCREMENT + 1, FIELD_LITERAL, 0x0804, (0x5e11, 0x3c96), 0xffff, 0x8300),
        // The place of the source: one access and one step.
        (EXTRACTZ, RMW1, INCREMENT + 1, FIELD_LITERAL, 0x0804, (0xae, 0x3c96), 0x201, 0x8300),
        (EXTRACTS, RMW1, LONG + DECREMENT + 1, FIELD_LITERAL, 0x100c, (0xc965, 0xffff), 0x1fe, 0x8300),
    ] {
        let issue = field(op, to, from, control, low);
        let mut m = Machine::new(&[issue, NOP, NOP], &init, &data).run(2);
        assert_eq!((m.word(0x200), m.word(0x201)), (0x5ae1, 0x3c96), "{issue:x?}: too early");
        m.cpu.execute_instruction().unwrap();
        assert_eq!((m.word(0x200), m.word(0x201), m.word(0x202)), (words.0, words.1, 0x7777), "{issue:x?}");
        assert_eq!((m.get("r1"), m.get("r4")), (r1, r4), "{issue:x?}");
    }
}

#[test]
fn a_field_takes_its_length_and_position_from_data() {
    let data = [(0x400, 8), (0x401, 4), (0x8300, 0x1234), (0x8400, 0xcd), (0x8500, 8), (0x8501, 4)];
    let init = [("a0", 0), ("a1l", 0x1234), ("r2", 0x400), ("r4", 0x8300), ("r5", 0x8400)];
    for (issue, name, value, next) in [
        (field(EXTRACTZ, LOW, LOW + 1, PLAIN + 2, 0), "a0l", 0x23, 0x400),
        (field(EXTRACTS, HIGH, LOW + 1, DECREMENT + 2, 0), "a0h", 0x23, 0x3fe),
        (field(INSERT, ACC, PLAIN + 5, FIXED, 0x400), "a0", 0xcd0, 0x400),
    ] {
        let m = Machine::new(&[issue], &init, &data).run(1);
        assert_eq!((m.get(name), m.get("r2")), (value, next), "{issue:x?}");
    }
    let insert = field(INSERT, PLAIN + 4, INCREMENT + 5, INCREMENT + 2, 0);
    let m = Machine::new(&[insert, NOP, NOP], &init, &data).run(3);
    assert_eq!((m.word(0x8300), m.get("r5"), m.get("r2")), (0x1cd4, 0x8401, 0x402));
    // The same four reads in one zone.
    let mut near = init;
    near[2].1 = 0x8500;
    let mut m = Machine::new(&[insert, NOP, NOP], &near, &data);
    m.enter(0).unwrap();
    let err = m.cpu.execute_instruction().unwrap_err();
    assert!(err.to_string().contains("Userop not hooked"), "{err}");
    assert_eq!((m.word(0x8300), m.get("r5"), m.get("wbYoungN")), (0x1234, 0x8400, 0));
}

#[test]
fn both_steps_of_a_gated_field_precede_its_result() {
    for op in [EXTRACTS, EXTRACTZ, INSERT] {
        let issue = gated_field(field(op, INCREMENT + 1, DECREMENT + 4, FIELD_LITERAL, 0x0404), 1);
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            let init = [
                ("r1", 0x100), ("r4", 0x200), ("ccfg2", 0x2000),
                ("gateHistory", early << 7), ("est", current << 13 | 8),
            ];
            let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x100, 0x1111), (0x200, 0x25)]).run(3);
            assert_eq!((m.get("r1"), m.get("r4")), (0x100 + early, 0x200 - early));
            let open = early & current == 1;
            let value = if op == INSERT { 0x1151 } else { 2 };
            assert_eq!((m.word(0x100), m.get("est") & 0x3f), if open { (value, 0) } else { (0x1111, 8) });
        }
    }
}

#[test]
fn a_field_from_data_misses_the_store_of_the_preceding_issue() {
    let seed = full(STORE_LITERAL, PLAIN + 4, 0, 0x5670);
    let copy = field(EXTRACTZ, INCREMENT + 1, PLAIN + 4, FIELD_LITERAL, 0x0804);
    let init = [("r1", 0x100), ("r4", 0x200)];
    let m = Machine::new(&[seed, copy, copy, NOP, NOP], &init, &[(0x200, 0x1230)]).run(5);
    assert_eq!((m.word(0x100), m.word(0x101), m.get("r1")), (0x23, 0x67, 0x102));
}

const LIMIT_ACC: u32 = 0x300;
const LIMIT_HALF: u32 = 0x200;
const LIMIT_LONG: u32 = 0x100;
const LIMIT_WORD: u32 = 0;
const ROUND: u32 = 0xc2c000;
const LIM: u32 = 0xc2e000;

fn limit_round(kind: u32, place: u32, acc: u32) -> u32 {
    0x303800 | kind | place << 4 | acc << 1
}

fn limit_lim(kind: u32, place: u32, acc: u32) -> u32 {
    0x303c00 | kind | place << 4 | acc << 1
}

#[test]
fn a_rounded_register_limits_after_the_tie_and_takes_the_flags_of_the_sum() {
    // a3 = round(a1), a3l = lim(a1), as an assembler writes them.
    assert_eq!((limit_round(LIMIT_ACC, 3, 1), limit_lim(LIMIT_HALF, 3, 1)), (0x303b32, 0x303e32));
    for side in 0..2 {
        let shift = 6 * side;
        for (kind, mode, value, wide, flags) in [
            (0, 0, 0x0000018000, 0x0000020000, 0),
            (0, 2, 0x0000018000, 0x0000020000, 0),
            (0, 0, 0x0000008000, 0x0000010000, 0),
            (0, 2, 0x0000008000, 0, 8),
            (0, 2, 0x0000008001, 0x0000010000, 0),
            (0, 0, 0xffffff8000, 0, 9),
            (0, 0, 0xffffff7fff, 0xffffff0000, 0x10),
            (0, 0, 0x7fffffffff, 0x8000000000, 0x36),
            (0, 8, 0x7fffffffff, 0x8000000000, 0x32),
            (0, 0x28, 0x7fffffffff, 0x8000000000, 0x36),
            (0, 0, 0x007fff9000, 0x0080000000, 0x20),
            (0, 4, 0x007fff9000, 0x007fff0000, 0x24),
            (0, 4, 0xfe7fff8765, 0xff80000000, 0x34),
            (0, 0x20, 0x0000008000, 0x0000010000, 0), // SR1 scales stores alone
            (1, 0x3f, 0x0100001234, 0x007fffffff, 0x24),
            (1, 0, 0x8000000000, 0xff80000000, 0x34),
            (1, 0, 0xff80000000, 0xff80000000, 0x10),
            (1, 0, 0x0000001234, 0x0000001234, 0),
            (1, 0, 0, 0, 8),
        ] {
            let op = if kind == 0 { limit_round } else { limit_lim };
            for est in [0, 0x7fff] {
                let init = [("a1", value), ("a3", 0x1122334455), ("ecfg", mode), ("est", est), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
                let m = Machine::new(&[on_side(side, op(LIMIT_ACC, 3, 1))], &init, &[]).run(1);
                assert_eq!((m.get("a3"), m.get("a1")), (wide, value), "{kind} {mode:x} {value:x}");
                assert_eq!(m.get("est"), est & !(0x3b << shift) | flags << shift, "{kind} {mode:x} {value:x}");
                // A half counts E as a lost result and takes Z from its own bits.
                let lost = kind == 0 && flags & 0x20 != 0 && mode & 4 == 0 && mode & 0x28 != 8;
                let zero = u64::from((wide >> 16) == 0) << 3;
                let half = flags & !8 | zero | u64::from(lost) << 2;
                for (place, kept) in [(3, 0x1122330000 | wide >> 16 & 0xffff), (11, 0x1100004455 | wide & 0xffff0000)] {
                    let m = Machine::new(&[on_side(side, op(LIMIT_HALF, place, 1))], &init, &[]).run(1);
                    assert_eq!(m.get("a3"), kept, "{kind} {mode:x} {value:x}");
                    assert_eq!(m.get("est"), est & !(0x3b << shift) | half << shift, "{kind} {mode:x} {value:x}");
                }
            }
        }
    }
}

#[test]
fn a_rounded_store_scales_its_unit_and_a_limited_one_does_not_scale() {
    for side in 0..2 {
        for (kind, mode, value, high, low, flags) in [
            (0, 0, 0x0012348000, 0x1235, 0, 0),
            (0, 0x20, 0x007fff0001, 0x4000, 0, 0x24),
            (0, 0x24, 0x007fff0001, 0x3fff, 0, 0x24),
            (0, 0x20, 0xffffff4000, 0, 0, 9),
            (0, 0x20, 0x0000210000, 0x0011, 0, 0),
            (0, 0x22, 0x0000210000, 0x0010, 0, 0),
            (0, 0x22, 0x0000210001, 0x0011, 0, 0),
            (0, 8, 0x0122441234, 0x7fff, 0, 0x24),
            (0, 0xc, 0xfeddbbedcc, 0x8000, 0, 0x34),
            (0, 0x28, 0x0122441234, 0x9122, 0, 0x24),
            (0, 8, 0x7fffffffff, 0x7fff, 0, 0x36),
            (0, 0, 0x7fffffffff, 0, 0, 0x36),
            // Before S the first two high words are small, not 0x7fff or 0x8000.
            (0, 0x18, 0x0108009999, 0x7fff, 0, 0x24),
            (0, 0x18, 0xfef8101234, 0x8000, 0, 0x34),
            (0, 0x18, 0x011fffffff, 0x7fff, 0, 0x4024),
            (0, 0x1c, 0x0108009999, 0x7fff, 0, 0x4024),
            (0, 0x38, 0x0012ee8000, 0x0977, 0, 0),
            (0, 0x10, 0x0012001234, 0x1200, 0, 0x4000),
            (0, 0x30, 0x0012001234, 0x0900, 0, 0),
            (0, 0x30, 0x001fff0001, 0x1000, 0, 0x4000),
            (1, 0x2c, 0x0100001234, 0x7fff, 0xffff, 0x24),
            (1, 0x20, 0xfe00001234, 0x8000, 0, 0x34),
            (1, 0x20, 0x0004560001, 0x0456, 1, 0),
            (1, 0x30, 0x0012345678, 0x1234, 0x5678, 0x4000),
        ] {
            let op = if kind == 0 { limit_round } else { limit_lim };
            let flags = flags & 0x4000 | (flags & 0x3f) << (6 * side);
            let init = [("a1", value), ("r2", 0xffff), ("rn2", 2), ("ecfg", mode), ("fftv", 3)];
            for (place, next) in [(2, 0xffff), (10, 1)] {
                let code = [on_side(side, op(LIMIT_WORD, place, 1)), NOP, NOP];
                let m = Machine::new(&code, &init, &[(0xffff, 0x5a), (0, 0xa5)]).run(3);
                assert_eq!((m.word(0xffff), m.word(0), m.get("r2")), (high, 0xa5, next), "{kind} {mode:x} {value:x}");
                assert_eq!((m.get("est"), m.get("a1")), (flags, value), "{kind} {mode:x} {value:x}");
                let code = [on_side(side, op(LIMIT_LONG, place, 1)), NOP, NOP];
                let m = Machine::new(&code, &init, &[(0xffff, 0x5a), (0, 0xa5)]).run(3);
                assert_eq!((m.word(0xffff), m.word(0), m.get("r2")), (low, high, next), "{kind} {mode:x} {value:x}");
                assert_eq!((m.get("est"), m.get("a1")), (flags, value), "{kind} {mode:x} {value:x}");
            }
        }
    }
    // Z of a limited word covers the stored half, that of a long all bits.
    for (kind, flags) in [(LIMIT_WORD, 8), (LIMIT_LONG, 0)] {
        let m = Machine::new(&[on_side(0, limit_lim(kind, 2, 1))], &[("a1", 0x1234)], &[]).run(1);
        assert_eq!(m.get("est"), flags);
    }
}

#[test]
fn limits_read_accumulators_in_ex_and_their_pointer_in_d2() {
    // a0h = 3 reaches the next issue. Its own partner still rounds the old half.
    let init = [("a0", 0x70000), ("r1", 0x300), ("r5", 0x400), ("a1", 9)];
    let code = [[0x319006, limit_round(LIMIT_WORD, 1, 0)], [limit_lim(LIMIT_LONG, 5, 0), NOP[1]], NOP, NOP];
    let m = Machine::new(&code, &init, &[]).run(4);
    assert_eq!((m.word(0x300), m.word(0x400), m.word(0x401)), (7, 0, 3));

    // a1l = lim(a0) is new for a2l = a1l at once, for r0 = a1l one issue later.
    for (distance, pointer) in [(1, 9), (2, 7)] {
        let mut code = [[limit_lim(LIMIT_HALF, 1, 0), NOP[1]], [0x31aa42, NOP[1]], NOP];
        code[distance][1] = 0x313402;
        let m = Machine::new(&code, &init, &[]).run(3);
        assert_eq!((m.get("a2l"), m.get("r0")), (7, pointer), "+{distance}");
    }

    // The next issue reads the old word: a2l = *r1.
    for op in [limit_round, limit_lim] {
        for (distance, word) in [(1, 0x55), (2, 7)] {
            let mut code = [[NOP[0], op(LIMIT_WORD, 1, 0)], NOP, NOP];
            code[distance][0] = 0x31a482;
            let m = Machine::new(&code, &init, &[(0x300, 0x55)]).run(3);
            assert_eq!(m.get("a2l"), word, "+{distance}");
        }
        // pop(r1) moves the store after three issues.
        for kind in [LIMIT_WORD, LIMIT_LONG] {
            for (distance, at) in [(1, 0x300), (2, 0x300), (3, 0x20)] {
                let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP, NOP, NOP];
                code[distance] = [NOP[0], op(kind, 1, 0)];
                let init = [("a0", 0x70000), ("r1", 0x300), ("sp", 0x800)];
                let m = Machine::new(&code, &init, &[(0x801, 0x20)]).run(6);
                let high = at + u64::from(kind == LIMIT_LONG);
                assert_eq!(m.word(high), 7, "+{distance}");
            }
        }
    }
}

#[test]
fn limits_take_a_mode_from_their_own_issue_and_step_through_a_window() {
    // setbit(ecfg,2) limits, setbit(ecfg,5) scales and setbit(ecfg,1) settles the tie.
    for (bit, acc, value, stored) in [(4, 0x007fff9000, 0x7fff, 0x7fff), (10, 0x0000210000, 0x21, 0x11), (2, 0x0000208000, 0x20, 0x20)] {
        for side in 0..2 {
            let init = [("a0", acc), ("r1", 0x300)];
            for op in [limit_round(LIMIT_HALF, 1, 0), limit_round(LIMIT_WORD, 1, 0)] {
                let mut pair = [0x30d600 | bit; 2];
                pair[side] = op;
                let m = Machine::new(&[pair, NOP, NOP], &init, &[]).run(3);
                let got = if op & 0x300 == LIMIT_HALF { (m.get("a1l"), value) } else { (m.word(0x300), stored) };
                assert_eq!(got.0, got.1, "bit {bit}, side {side}");
            }
        }
    }
    for (setting, start, index, next) in [(0, 0x105, 1, 0x106), (2, 0x105, 1, 0x100), (3, 0x105, 1, 0x100), (1, 0x8000, 0x8000, 0x4000)] {
        for kind in [LIMIT_WORD, LIMIT_LONG] {
            let init = [("a0", 0x70000), ("r3", start), ("rn3", index), ("rl2", 0x100), ("rm2", 5), ("pacfg", setting << 6)];
            let m = Machine::new(&[[limit_round(kind, 11, 0), NOP[1]], NOP, NOP], &init, &[]).run(3);
            assert_eq!((m.word(start + u64::from(kind != 0)), m.get("r3")), (7, next), "window {setting}");
        }
    }
}

#[test]
fn colliding_limits_keep_the_right_side_and_refuse_unknown_halves() {
    let init = [("a0", 0x0000070000), ("a1", 0x0000090000), ("r1", 0x300), ("rn1", 1), ("a2", 0x1122334455)];
    for (pair, value) in [
        ([limit_round(LIMIT_ACC, 2, 0), limit_lim(LIMIT_ACC, 2, 1)], 0x90000),
        ([limit_lim(LIMIT_HALF, 2, 1), limit_round(LIMIT_ACC, 2, 0)], 0x70000),
        ([limit_lim(LIMIT_HALF, 10, 1), limit_round(LIMIT_HALF, 10, 0)], 0x1100074455),
    ] {
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!(m.get("a2"), value, "{pair:x?}");
    }
    // Two stores to one word, then two steps of one pointer.
    for (place, next) in [(1, 0x300), (9, 0xffff)] {
        let pair = [limit_round(LIMIT_WORD, place, 0), limit_lim(LIMIT_WORD, place, 1)];
        let m = Machine::new(&[pair, NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x300), m.get("r1")), (9, next));
    }
    let long = limit_round(LIMIT_LONG, 1, 0);
    let mut words = vec![
        [limit_round(LIMIT_HALF, 2, 0), limit_round(LIMIT_HALF, 10, 1)],
        [limit_round(LIMIT_ACC, 2, 0), limit_lim(LIMIT_HALF, 2, 1)],
        [long, 0x31a404],                       // a0l = *r2
        [limit_lim(LIMIT_WORD, 2, 0), long],
        [long, limit_lim(LIMIT_WORD, 5, 0)],    // a third stored word
        [limit_round(LIMIT_LONG, 5, 0), long],
        full(LIM, ACC, LONG, 0),
        full(LIM, ACC, LOW + 1, 0),
        full(ROUND, ACC, PLAIN, 0),
        full(ROUND, ACC, R, 0),
        full(ROUND, R, ACC, 0),
        full(ROUND, LONG, LONG, 0),
        full(ROUND, ACC + 6, ACC, 0),
        full(LIM, ACC, ACC + 6, 0),
        full(LIM | 1 << 10, ACC, ACC, 0),
    ];
    for op in [limit_round, limit_lim] {
        words.extend([6, 7].map(|n| [op(LIMIT_ACC, 0, n), NOP[1]]));
        words.extend([6, 8].map(|n| [op(LIMIT_ACC, n, 0), NOP[1]]));
        words.push([op(LIMIT_HALF, 14, 0), NOP[1]]);
    }
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn a_guarded_limit_writes_only_if_both_samples_pass() {
    for op in [limit_round, limit_lim] {
        let word = [op(LIMIT_ACC, 1, 0) | 1, NOP[1]];
        for (mode, early, current, writes) in [
            (0x2000, 0, 1, false), (0x2000, 1, 0, false), (0x2000, 1, 1, true),
            (0x3000, 0, 1, false), (0x3000, 1, 0, false), (0x3000, 1, 1, true),
        ] {
            let est = current << 12 | 0x1b;
            let init = [("a0", 0x0170000), ("a1", 0x55), ("ccfg1", mode), ("ccfg2", 0x2000), ("gateHistory", early << 6), ("est", est)];
            let m = Machine::new(&[word], &init, &[]).run(1);
            assert_eq!(m.get("a1"), if writes { 0x170000 } else { 0x55 }, "{mode:x} {early} {current}");
            assert_eq!(m.get("est"), if writes { current << 12 } else { est });
        }
    }
}

#[test]
fn full_limits_step_before_their_condition_decides_the_result() {
    // a1 = lim(a2) and *(long*)r2++ = round(a2), as an assembler places the operands.
    assert_eq!(full(LIM, ACC + 1, ACC + 2, 0), [0x8a0000, 0xc2e226]);
    let init = [("a2", 0x0100008000), ("a1", 0x1122334455), ("r2", 0xffff), ("rn2", 3), ("ecfg", 4)];
    let words = [(0xffff, 0x8000), (0, 0x0012)];
    for (op, place, value, wide, flags) in [
        (LIM, ACC + 1, ACC + 2, 0x7fffffff, 0x24),
        (LIM, LOW + 1, ACC + 2, 0x1122337fff, 0x24),
        (ROUND, ACC + 1, ACC + 2, 0x7fff0000, 0x24),
        (ROUND, HIGH + 1, LONG + INCREMENT + 2, 0x1100134455, 0),
        (ROUND, ACC + 1, LONG + STEP_INDEX + 2, 0x130000, 0),
        (ROUND, ACC + 1, LONG + DISPLACED + 2, 0, 8),
    ] {
        let m = Machine::new(&[full(op, place, value, 1)], &init, &words).run(1);
        assert_eq!((m.get("a1"), m.get("est")), (wide, flags), "{op:x} {place:x} {value:x}");
        let next = match value { 0x52 => 1, 0x4a => 2, _ => 0xffff };
        assert_eq!(m.get("r2"), next);
    }
    for (op, high, low) in [(ROUND, 0x7fff, 0), (LIM, 0x7fff, 0xffff)] {
        for (mode, displacement, at, next) in [
            (PLAIN, 0, 0xffff, 0xffff), (STEP_INDEX, 0, 0xffff, 2), (DISPLACED, 0x80, 0xff7f, 0xffff),
            (INDEXED, 0, 2, 0xffff), (STEP_BY, 0x7f, 0xffff, 0x7e), (FIXED, 0xffff, 0xffff, 0xffff),
        ] {
            let word = Machine::new(&[full(op, mode + 2, ACC + 2, displacement), NOP, NOP], &init, &[]).run(3);
            assert_eq!((word.word(at), word.get("r2")), (high, next), "{op:x} {mode:x}");
            let long = Machine::new(&[full(op, LONG + mode + 2, ACC + 2, displacement), NOP, NOP], &init, &[]).run(3);
            assert_eq!((long.word(at), long.word((at + 1) & 0xffff), long.get("r2")), (low, high, next), "{op:x} {mode:x}");
        }
        // A false EX sample stops the store and flags, a false D1 sample the step too.
        let [lo, hi] = full(op, LONG + INCREMENT + 2, ACC + 2, 0);
        for (early, current, next, written) in [(0, 1, 0xffff, 0x55), (1, 0, 1, 0x55), (1, 1, 1, high)] {
            let mut gated = init.to_vec();
            gated.extend([("ccfg1", 0x2000), ("gateHistory", early << 6), ("est", current << 12)]);
            let m = Machine::new(&[[lo & 0x3fffff, hi], NOP, NOP], &gated, &[(0, 0x55)]).run(3);
            assert_eq!((m.get("r2"), m.word(0)), (next, written));
            assert_eq!(m.get("est") & 0x3f != 0, written != 0x55);
        }
    }
}

/// `ifexe(ce1)` or `ifexe(ce2)` in front of a full word.
fn gated([lo, hi]: [u32; 2], channel: u32) -> [u32; 2] {
    [lo & 0x3fffff | channel << 22, hi]
}
const ECFG: u32 = 0xc0;
const EST: u32 = 0xc1;
const PACFG: u32 = 0xda;
const INTBASE: u32 = 0xd6;

/// A producer at every distance in front of a reader, in straight code.
fn apart(producer: [u32; 2], distance: usize, reader: [u32; 2]) -> Vec<[u32; 2]> {
    let mut issues = vec![NOP; distance + 1];
    issues[0] = producer;
    issues[distance] = reader;
    issues
}

#[test]
fn a_copy_in_data_converts_the_width_and_reads_before_either_step() {
    let init = [("r0", 0x400), ("rn0", 3), ("r4", 0x500), ("rn4", 0xffff), ("ecfg", 0x38), ("est", 4)];
    let data = [
        (0x400, 0x1111), (0x401, 0x2222), (0x4ff, 0x7777), (0x500, 0x8765), (0x501, 0x4321), (0x502, 0x5555),
        (0xffff, 0x9abc), (0, 0xdef0),
    ];
    // Neither SR1, S nor the FFT detector touches a copy. fftv is 0 here.
    for (place, value, low, stored, pointers) in [
        (INCREMENT, PLAIN + 4, 0, vec![(0x400, 0x8765)], (0x401, 0x500)),
        (PLAIN, STEP_INDEX + 4, 0, vec![(0x400, 0x8765)], (0x400, 0x4ff)),
        (INDEXED, DECREMENT + 4, 0, vec![(0x403, 0x8765)], (0x400, 0x4ff)),
        (DISPLACED, DISPLACED + 4, 0x0102, vec![(0x402, 0x4321)], (0x400, 0x500)),
        (STEP_BY, STEP_BY + 4, 0xff07, vec![(0x400, 0x8765)], (0x407, 0x4ff)),
        (DISPLACED, STEP_BY + 4, 0x02ff, vec![(0x3ff, 0x8765)], (0x400, 0x502)),
        (PLAIN, DISPLACED + 4, 0x0002, vec![(0x400, 0x5555)], (0x400, 0x500)),
        (FIXED, INCREMENT + 4, 0x600, vec![(0x600, 0x8765)], (0x400, 0x501)),
        (INCREMENT, FIXED, 0x502, vec![(0x400, 0x5555)], (0x401, 0x500)),
        (LONG, PLAIN + 4, 0, vec![(0x400, 0x8765), (0x401, 0xffff)], (0x400, 0x500)),
        (PLAIN, LONG + INCREMENT + 4, 0, vec![(0x400, 0x4321)], (0x400, 0x502)),
        (LONG + INCREMENT, LONG + DECREMENT + 4, 0, vec![(0x400, 0x8765), (0x401, 0x4321)], (0x402, 0x4fe)),
        (LONG, LONG + FIXED, 0xffff, vec![(0x400, 0x9abc), (0x401, 0xdef0)], (0x400, 0x500)),
        // The store never follows the step of the read, or the reverse.
        (INCREMENT + 4, PLAIN + 4, 0, vec![(0x500, 0x8765)], (0x400, 0x501)),
        (PLAIN + 4, DECREMENT + 4, 0, vec![(0x500, 0x8765)], (0x400, 0x4ff)),
        (INCREMENT + 4, INCREMENT + 4, 0, vec![(0x500, 0x8765)], (0x400, 0xffff)),
        (STEP_BY + 4, STEP_BY + 4, 0x0102, vec![(0x500, 0x8765)], (0x400, 0xffff)),
        (STEP_INDEX + 4, DECREMENT + 4, 0, vec![(0x500, 0x8765)], (0x400, 0xffff)),
    ] {
        let m = Machine::new(&[full(MOVE, place, value, low), NOP, NOP], &init, &data).run(3);
        let case = format!("{place:x} = {value:x}, {low:x}");
        assert_eq!((m.get("r0"), m.get("r4"), m.get("est")), (pointers.0, pointers.1, 4), "{case}");
        for (at, word) in stored {
            assert_eq!(m.word(at), word, "{case} at {at:x}");
        }
    }
    // Both operands take the pointer that a load has not reached yet.
    let program = [full(MOVE, R + 4, FIXED, 0x502), full(MOVE, PLAIN, INCREMENT + 4, 0), NOP, NOP];
    let m = Machine::new(&program, &init, &data).run(4);
    assert_eq!((m.word(0x400), m.get("r4")), (0x8765, 0x5555));
}

#[test]
fn a_move_of_the_flags_takes_them_from_two_issues_back() {
    // a0l = 0 replaces C, M and E of 0x31 by Z.
    let zero = [0x318000, NOP[1]];
    let store = full(MOVE, FIXED, EST, 0x500);
    let run = |program: &[[u32; 2]], issues| Machine::new(program, &[("est", 0x31)], &[(0x500, 7)]).run(issues).word(0x500);
    for (distance, word) in [(1, 0x31), (2, 0x31), (3, 8), (4, 8)] {
        let mut program = apart(zero, distance, store);
        program.extend([NOP; 2]);
        assert_eq!(run(&program, program.len()), word, "distance {distance}");
    }
    // At a cold start est has been settled for long.
    assert_eq!(run(&[store, NOP, NOP], 3), 0x31);
    // The empty clocks of a jump count, its filled slots count as issues.
    for (slots, word) in [(1, 8), (2, 0x31), (3, 0x31)] {
        let mut program = [NOP; 8];
        program[0] = [0x2b0040 | slots << 1, NOP[1]];
        program[slots as usize] = zero;
        program[4] = store;
        assert_eq!(run(&program, 4), word, "{slots} slots");
    }
}

#[test]
fn loaded_flags_work_in_the_next_issue_but_stop_an_access_from_the_sixth() {
    let load = full(MOVE, EST, FIXED, 0x500);
    for channel in 0..2 {
        let bit = 0x1000_u64 << channel;
        for (old, new) in [(bit, 0), (0, bit)] {
            for distance in 1..=7 {
                let program = apart(load, distance, gated(full(MOVE, LOW + 3, INCREMENT + 1, 0), channel));
                let init = |mode: u64| [
                    ("ccfg1", mode), ("ccfg2", mode), ("est", old | 0x20), ("r1", 0x400), ("a3l", 7),
                    ("gateHistory", if mode == 0x3000 || old != 0 { 0xffff } else { 0 }),
                ];
                let data = [(0x400, 0x1234), (0x500, new | 0x8401)];
                let m = Machine::new(&program, &init(0x2000), &data).run(program.len());
                let open = if distance < 6 { old } else { new } != 0;
                assert_eq!(m.get("r1"), 0x400 + u64::from(open), "{old:x} -> {new:x} at {distance}");
                assert_eq!(m.get("a3l"), if open && new != 0 { 0x1234 } else { 7 });
                // A static condition never stops the access. The result obeys at once.
                let m = Machine::new(&program, &init(0x3000), &data).run(program.len());
                assert_eq!((m.get("r1"), m.get("a3l")), (0x401, if new != 0 { 0x1234 } else { 7 }));
            }
        }
    }
    let m = Machine::new(&[load], &[("ccfg1", 0x3000), ("ccfg2", 0x3000), ("est", 0x31)], &[(0x500, 0xffff)]).run(1);
    assert_eq!(m.get("est"), 0x7fff);
    // The three empty clocks of a jump age the condition like issues do.
    for (target, open) in [(2, true), (3, false)] {
        let mut program = [NOP; 8];
        program[0] = load;
        program[1] = [0x2b0010, NOP[1]];
        program[target] = gated(full(MOVE, LOW + 3, INCREMENT + 1, 0), 0);
        let init = [("ccfg1", 0x2000), ("est", 0x1000), ("r1", 0x400), ("gateHistory", 0xffff)];
        let m = Machine::new(&program, &init, &[(0x500, 0), (0x400, 1)]).run(target + 1);
        assert_eq!(m.get("r1"), 0x400 + u64::from(open), "distance {}", target + 3);
    }
}

#[test]
fn a_loaded_pointer_mode_steps_from_the_fourth_issue_and_a_literal_from_the_next() {
    // A window of one word holds r1 in place. Linear mode does not.
    let step = full(MOVE, LOW + 3, INCREMENT + 1, 0);
    let init = [("r1", 0x400), ("rm0", 0), ("a2l", 8), ("est", 4)];
    let data = [(0x500, 8), (0x400, 7)];
    let literal = full(STORE_LITERAL, PACFG, 0, 8);
    for (producer, first) in [(full(MOVE, PACFG, FIXED, 0x500), 4), (full(MOVE, PACFG, LOW + 2, 0), 4), (literal, 1)] {
        for distance in 1..=5 {
            let m = Machine::new(&apart(producer, distance, step), &init, &data).run(distance + 1);
            assert_eq!(m.get("r1"), if distance < first { 0x401 } else { 0x400 }, "{producer:x?} at {distance}");
        }
    }
    // A half written by the preceding issue still supplies its old value.
    let half = [0x318400 | 4 << 1, NOP[1]]; // a2l = 4
    for (distance, mode) in [(1, 8), (2, 4)] {
        let mut program = apart(half, distance, full(MOVE, PACFG, LOW + 2, 0));
        program.extend([NOP; 4]);
        let m = Machine::new(&program, &init, &data).run(program.len());
        assert_eq!((m.get("pacfg"), m.get("est")), (mode, 4), "distance {distance}");
    }
    // The older load lands over a younger literal, until it has landed.
    for (distance, mode) in [(1, 8), (2, 8), (4, 0x30)] {
        let mut program = apart(full(MOVE, PACFG, FIXED, 0x500), distance, full(STORE_LITERAL, PACFG, 0, 0x30));
        program.extend([NOP; 4]);
        assert_eq!(Machine::new(&program, &init, &data).run(program.len()).get("pacfg"), mode, "distance {distance}");
    }
    // Two loads in a row land in turn, and the clocks of a jump age both.
    let program = [full(MOVE, PACFG, FIXED, 0x500), full(MOVE, INTBASE, FIXED, 0x501), NOP, NOP, NOP, NOP];
    let data = [(0x500, 8), (0x501, 0xffff), (0x400, 7)];
    for (issues, seen) in [(4, (0, 0)), (5, (8, 0)), (6, (8, 0x1fff))] {
        let m = Machine::new(&program, &init, &data).run(issues);
        assert_eq!((m.get("pacfg"), m.get("intbase")), seen, "after {issues}");
    }
    for (slots, next) in [(1, 0x400), (2, 0x401)] {
        let mut program = [NOP; 8];
        program[0] = [0x2b0040 | slots << 1, NOP[1]];
        program[slots as usize] = full(MOVE, PACFG, FIXED, 0x500);
        program[5] = step;
        assert_eq!(Machine::new(&program, &init, &data).run(3).get("r1"), next, "{slots} slots");
    }
}

#[test]
fn moves_keep_the_bits_of_each_register_and_flag_only_accumulators() {
    let init = [("est", 0x7fff), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("a1l", 0xfedc), ("r0", 0x400)];
    let data = [(0x400, 0xfedc)];
    for (code, name, kept, half) in [
        (R + 3, "r3", 0xfedc, true), (RN + 7, "rn7", 0xfedc, true), (0xb0, "rl0", 0xfedc, true),
        (0xb3, "rm2", 0xedc, true), (0xb8, "rf0", 0xfedc, true), (0xbc, "rf4", 0xfedc, true),
        (0xba, "minmax", 0xfedc, true), (ECFG, "ecfg", 0x1c, true), (0xc4, "ctbl", 0xfedc, false),
        (0xc5, "fftv", 0x1c, false), (0xc6, "btr1", 0xfedc, true), (0xc7, "btr2", 0xfedc, true),
        (0x96, "ff1", 0xfedc, false), (0x97, "ff2", 0xfedc, false), (0x9e, "x1", 0xfedc, false), (0x9f, "x2", 0xfedc, false),
    ] {
        let mut sources = vec![PLAIN];
        if half { sources.push(LOW + 1); }
        for value in sources {
            let m = Machine::new(&[full(MOVE, code, value, 0)], &init, &data).run(1);
            assert_eq!((m.get(name), m.get("est")), (kept, 0x7fff), "{name} = {value:x}");
        }
    }
    for (code, name, kept) in [
        (R + 3, "r3", 0xfedc), (0xb6, "rm4", 0xedc), (0xba, "minmax", 0xfedc), (ECFG, "ecfg", 0x1c),
        (0xc5, "fftv", 0x1c), (INTBASE, "intbase", 0x1edc), (PACFG, "pacfg", 0xfedc),
        (0xc2, "ccfg1", 0x3edc), (0xc3, "ccfg2", 0x3edc), (0xc4, "ctbl", 0xfedc),
    ] {
        let m = Machine::new(&[full(STORE_LITERAL, code, 0, 0xfedc)], &init, &data).run(1);
        assert_eq!((m.get(name), m.get("est")), (kept, 0x7fff), "{name} = literal");
    }
    // x2 and btr2 belong to the second unit: Z2 and M2, not Z1 and M1.
    for (code, name, side) in [
        (0x9e, "x1", 0), (0x9f, "x2", 6), (0xc6, "btr1", 0), (0xc7, "btr2", 6), (0xba, "minmax", 0),
        (ECFG, "ecfg", 0), (PACFG, "pacfg", 0), (INTBASE, "intbase", 0), (R + 5, "r5", 0), (0xb5, "rl6", 0),
    ] {
        for (word, flag) in [(0, 8), (0x1c, 0)] {
            let init = [("est", 0x7fff), ("ccfg1", 0x3000), ("ccfg2", 0x3000), (name, word), ("a2", 0xffffffffff)];
            let est = 0x7fff & !(0x3b << side) | flag << side;
            let m = Machine::new(&[full(MOVE, ACC + 2, code, 0)], &init, &[]).run(1);
            assert_eq!((m.get("a2"), m.get("est")), (word, est), "a2 = {name}");
            let m = Machine::new(&[full(MOVE, HIGH + 2, code, 0)], &init, &[]).run(1);
            assert_eq!((m.get("a2"), m.get("est")), (0xff0000ffff | word << 16, est), "a2h = {name}");
        }
    }
    // Every one of them can go to DATA, with the scaling of a plain store.
    for (code, name) in [
        (0x96, "ff1"), (0x97, "ff2"), (0x9e, "x1"), (0x9f, "x2"), (0xc2, "ccfg1"), (0xc3, "ccfg2"), (0xc4, "ctbl"),
        (0xc5, "fftv"), (0xc6, "btr1"), (0xc7, "btr2"), (0xba, "minmax"), (PACFG, "pacfg"), (INTBASE, "intbase"), (0xd4, "lc"),
    ] {
        let init = [("ecfg", 0x20), (name, 0x1c)];
        let m = Machine::new(&[full(MOVE, FIXED, code, 0x500), NOP, NOP], &init, &[]).run(3);
        assert_eq!(m.word(0x500), 0x0e, "*0x500 = {name}");
    }
}

#[test]
fn an_accumulator_moves_whole_or_with_its_high_word() {
    for (value, half, flags, sticky) in [
        (0x0012345678, 0x1234, 0x00, 0), (0x0100000000, 0, 0x20, 4), (0xff80000000, 0x8000, 0x10, 0),
        (0xfe00000000, 0, 0x30, 4), (0x0000008000, 0, 0x00, 0), (0, 0, 0x08, 0),
    ] {
        for (ecfg, limits) in [(0, false), (4, true), (8, true), (0x28, false)] {
            let init = [("a1", value), ("a3", 0x5511112222), ("ecfg", ecfg)];
            let m = Machine::new(&[full(MOVE, LOW + 3, ACC + 1, 0)], &init, &[]).run(1);
            let zero = if value == 0x8000 { 8 } else { 0 };
            let latch = if limits { 0 } else { sticky };
            assert_eq!((m.get("a3"), m.get("est")), (0x5511110000 | half, flags | zero | latch), "a3l = {value:x}, {ecfg:x}");
            let m = Machine::new(&[full(MOVE, ACC + 3, ACC + 1, 0)], &init, &[]).run(1);
            assert_eq!((m.get("a3"), m.get("est")), (value, flags), "a3 = {value:x}");
        }
    }
}

#[test]
fn a_half_reaches_a_control_register_from_the_second_issue_on() {
    let write = [0x318200 | 3 << 1, NOP[1]]; // a1l = 3
    for (code, name) in [(ECFG, "ecfg"), (0xba, "minmax"), (R + 2, "r2"), (0xb8, "rf0")] {
        for (distance, value) in [(1, 5), (2, 3)] {
            let program = apart(write, distance, full(MOVE, code, LOW + 1, 0));
            assert_eq!(Machine::new(&program, &[("a1l", 5)], &[]).run(distance + 1).get(name), value, "{name} at {distance}");
        }
    }
    // An accumulator, btr or DATA takes the half that the issue before wrote.
    let program = [write, full(MOVE, 0xc6, LOW + 1, 0)];
    assert_eq!(Machine::new(&program, &[("a1l", 5)], &[]).run(2).get("btr1"), 3);
}

#[test]
fn a_condition_stops_early_results_in_d1_and_late_ones_in_ex() {
    let data = [(0x400, 0x8123), (0x401, 0x4567), (0x500, 0x1357)];
    for channel in 0..2 {
        for early in [0, 1u64] {
            for current in [0, 1u64] {
                let est = current << (12 + channel);
                let init = [
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", est), ("gateHistory", early << (6 + channel)),
                    ("r0", 0x400), ("r4", 0x500), ("a1", 0x0112345678), ("a2", 9), ("ff1", 9), ("btr1", 9), ("rn3", 9),
                    ("ecfg", 0x10), ("fftv", 0),
                ];
                let ran = early & current == 1;
                let run = |word| Machine::new(&[gated(word, channel), NOP, NOP], &init, &data).run(3);
                // Registers outside the accumulators need only the first test.
                for (word, name, value) in [
                    (full(MOVE, 0x96, INCREMENT, 0), "ff1", 0x8123), (full(MOVE, RN + 3, INCREMENT, 0), "rn3", 0x8123),
                    (full(MOVE, RN + 3, LOW + 1, 0), "rn3", 0x5678), (full(STORE_LITERAL, RN + 3, 0, 77), "rn3", 77),
                ] {
                    let m = run(word);
                    assert_eq!(m.get(name), if early == 1 { value } else { 9 }, "{word:x?}");
                    let stepped = word == full(MOVE, 0x96, INCREMENT, 0) || word == full(MOVE, RN + 3, INCREMENT, 0);
                    assert_eq!((m.get("r0"), m.get("est")), (0x400 + u64::from(stepped && early == 1), est));
                }
                // The others also need the second. Their steps do not.
                for (word, name, value, flags) in [
                    (full(MOVE, ACC + 2, LONG + INCREMENT, 0), "a2", 0x45678123, 0),
                    (full(MOVE, ACC + 2, ACC + 1, 0), "a2", 0x0112345678, 0x20),
                    (full(MOVEU, ACC + 2, INCREMENT, 0), "a2", 0x8123, 0),
                    (full(0xc6c000, ACC + 2, 0, 0x8001), "a2", 0x8001, 0),
                    (full(STORE_LITERAL, ACC + 2, 0, 0x8001), "a2", 0xffffff8001, 0x10),
                    (full(MOVE, 0xc6, INCREMENT, 0), "btr1", 0x8123, 0),
                ] {
                    let m = run(word);
                    assert_eq!((m.get(name), m.get("est")), if ran { (value, est | flags) } else { (9, est) }, "{word:x?}");
                    let step = match (word[0] >> 16 & 0x3f, word[1] & 3) { (0x10, 1) => 2, (0x10, 0) => 1, _ => 0 };
                    assert_eq!(m.get("r0"), 0x400 + step * early, "{word:x?}");
                }
                // A suppressed store leaves neither the word nor FFTS or L.
                for (word, stored, flags, r4) in [
                    (full(MOVE, INCREMENT + 4, LOW + 1, 0), 0x5678, 0x4000, 0x501),
                    (full(MOVE, INCREMENT + 4, ACC + 1, 0), 0x1234, 0x4000, 0x501),
                    (full(MOVE, INCREMENT + 4, INCREMENT, 0), 0x8123, 0, 0x501),
                    (full(MOVE, LONG + INCREMENT + 4, LONG, 0), 0x8123, 0, 0x502),
                    (full(STORE_LITERAL, INCREMENT + 4, 0, 5), 5, 0, 0x501),
                ] {
                    let m = run(word);
                    assert_eq!((m.word(0x500), m.get("est")), if ran { (stored, est | flags) } else { (0x1357, est) }, "{word:x?}");
                    assert_eq!(m.get("r4"), if early == 1 { r4 } else { 0x500 }, "{word:x?}");
                }
            }
        }
    }
}

#[test]
fn a_loop_register_shows_the_pass_that_the_fetch_has_counted() {
    // The reader stands at CODE word 2. The last pair of the block starts at lea.
    for (lea, lc, count, status) in [
        (2, 3, 2, 0x1a), (4, 3, 2, 0x1a), (6, 3, 3, 0x1a), (0, 3, 3, 0x1a),
        (4, 1, 0, 0x19), (6, 1, 1, 0x1a),
    ] {
        let init = [("pstatus", 0x1a), ("lea", lea), ("lc", lc)];
        let program = [NOP, full(MOVE, LOW, 0xd5, 0), NOP, NOP];
        assert_eq!(Machine::new(&program, &init, &[]).run(2).get("a0l"), status, "lea {lea}, lc {lc}");
        let program = [NOP, full(MOVE, FIXED, 0xd4, 0x500), NOP, NOP, NOP];
        assert_eq!(Machine::new(&program, &init, &[]).run(4).word(0x500), count, "lea {lea}, lc {lc}");
    }
    let program = [NOP, full(MOVE, LOW, 0xd5, 0)];
    assert_eq!(Machine::new(&program, &[("pstatus", 0x19), ("lea", 4), ("lc", 1)], &[]).run(2).get("a0l"), 0x10);
}

#[test]
fn full_moves_without_a_known_effect_do_not_execute() {
    let cases = [
        full(MOVE, 0xb9, LOW, 0), full(MOVE, LOW, 0xb9, 0), full(MOVE, LONG, 0xb9, 0), // astatus and an accumulator
        full(STORE_LITERAL, 0xb9, 0, 0),
        full(MOVE, 0xd7, PLAIN, 0), full(MOVE, 0xd7, LOW, 0), full(MOVE, LOW, 0xd7, 0), // user_io
        full(STORE_LITERAL, 0xd7, 0, 1),
        full(MOVE, 0xd4, PLAIN, 0), full(MOVE, 0xd5, PLAIN, 0), full(MOVE, 0xd5, LOW, 0), // lc, pstatus
        // Not a row of operands: from one register to another, and flags to an accumulator.
        full(MOVE, R + 1, R, 0), full(MOVE, 0x9e, LOW, 0), full(MOVE, LOW, EST, 0), full(MOVE, LOW, 0xc2, 0),
        full(MOVE, EST, LOW, 0), full(MOVE, 0x80, LOW, 0), full(MOVE, LONG, LOW, 0), full(MOVE, LONG, ECFG, 0),
        full(MOVE, 0xbe, PLAIN, 0), full(MOVE, 0xc8, PLAIN, 0), full(MOVE, 0xbf, PLAIN, 0), full(MOVE, LOW, 0xce, 0),
        // One low half cannot hold an address and something else.
        full(MOVE, FIXED, FIXED, 0x400), full(MOVE, DISPLACED, FIXED, 1), full(MOVE, FIXED, STEP_BY + 4, 1),
        // A long takes both address units of its bank.
        full(MOVE, LONG, PLAIN + 1, 0), full(MOVE, PLAIN + 4, LONG + 5, 0), full(MOVE, LONG, LONG + 1, 0),
        full(STORE_LITERAL, EST, 0, 1), full(0xc6c000, LOW, 0, 1),
        [0x810000, full(STORE_LITERAL, LOW, 0, 1)[1]], [0x800001, full(STORE_LITERAL, LOW, 0, 1)[1] | 1],
    ];
    for word in cases.into_iter().flat_map(|word| [word, gated(word, 0), gated(word, 1)]) {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn an_update_in_the_last_call_or_return_slot_can_still_be_in_flight() {
    // Both transfers land at word 12. Fill every possible last slot
    // with pacfg = *0x500; *r1++ sees the new mode four clocks later.
    let init = [("r1", 0x400), ("rm0", 0), ("sp", 0x700)];
    let data = [(0x500, 8), (0x701, 12), (0x702, 0), (0x400, 9)];
    for (transfer, clocks) in [(0x2b2060, 3), (0x2bd800, 5)] {
        for slots in 1..=clocks {
            for delay in 0..=3 {
                let mut code = [NOP; 10];
                code[0] = [transfer | (slots as u32) << 1, NOP[1]];
                code[slots] = full(MOVE, PACFG, FIXED, 0x500);
                code[6 + delay] = full(MOVE, LOW + 3, INCREMENT + 1, 0);
                let m = Machine::new(&code, &init, &data).run(2 + delay);
                let mode = clocks - slots + 1 + delay >= 4;
                assert_eq!((m.get("r1"), m.get("a3l")), (if mode { 0x400 } else { 0x401 }, 9),
                    "{transfer:x} slots={slots} delay={delay}");
            }
        }
    }
}

/// Both channels in one held mode, with their conditions now and five issues ago.
fn guarded_state(mode: u64, early: [bool; 2], current: [bool; 2]) -> [(&'static str, u64); 5] {
    let pair = |on: [bool; 2]| u64::from(on[0]) | u64::from(on[1]) << 1;
    [("ccfg1", mode), ("ccfg2", mode), ("ctbl", 0), ("est", 0xfff | pair(current) << 12), ("gateHistory", pair(early) << 6)]
}

#[test]
fn a_guarded_move_stops_its_result_in_ex_and_the_rest_only_in_d1() {
    let old = 0x1234567890;
    let registers = [
        ("a0", old), ("a1", 0x55aaaa8123), ("a2", 0x0100000005), ("r1", 0x400), ("rn1", 3), ("r0", 7),
        ("ff1", 7), ("minmax", 7), ("pacfg", 0), ("ecfg", 0),
    ];
    let words = [(0x400, 0x8ace), (0x401, 7), (0x403, 0x42)];
    // The word, a0 with the flags that go with it, and r1 behind the step.
    let results = [
        (0x31aa02, 0x1234568123, Some(0x10), 0x400), // a0l = a1l
        (0x31a212, 0x1200037890, Some(0), 0x400),    // a0h = rn1
        (0x31d062, 0xffffff8123, Some(0x10), 0x400), // a0 = a1l
        (0x31d012, 3, Some(0), 0x400),               // a0 = rn1
        (0x31d044, 0x0100000005, Some(0x20), 0x400), // a0 = a2
        (0x30a062, 0x8123, Some(0), 0x400),          // a0 = (unsigned)a1l
        (0x31a422, 0x1234568ace, Some(0x10), 0x401), // a0l = *r1++
        (0x31a412, 0x1234568ace, Some(0x10), 0x403), // a0l = *(r1+=rn1)
        (0x31ac02, 0x1234560042, Some(0), 0x400),    // a0l = *(r1+rn1)
        (0x31dc22, 0xffffff8ace, Some(0x10), 0x401), // a0 = *r1++
        (0x31de02, 0x42, Some(0), 0x400),            // a0 = *(r1+rn1)
        (0x31ae32, 0xce34567890, None, 0x3ff),       // gb0 = *r1--
        (0x31bd02, 0x4234567890, None, 0x400),       // gb0 = *(r1+rn1)
        (long_load(0, 2, 1), 0x78ace, Some(0), 0x402),
        (0x31c1fc, 0xfffffffffe, Some(0x10), 0x400), // a0 = -2, on the left only
        (0x30b1fc, 0xfe, Some(0), 0x400),
        (0x319002, 0x1200017890, Some(0), 0x400),
    ];
    // The address of a stored word and the words from there on.
    let stores = [
        (0x315222, 0x400, 0x8123, 7, 0x401), // *r1++ = a1l
        (0x314452, 0x400, 3, 7, 0x401),      // *r1++ = rn1
        (0x316422, 0x403, 0x8123, 0, 0x400), // *(r1+rn1) = a1l
        (long_store(2, 2, 1), 0x400, 5, 0, 0x402),
    ];
    // Written before EX: a false condition stops them in full mode only.
    let early_writes = [
        (0x313402, "r0", 0x8123, 0x400), // r0 = a1l
        (0x312822, "r0", 0x8ace, 0x401), // r0 = *r1++
        (0x31000a, "r0", 5, 0x400),
        (0x31a5a2, "ff1", 0x8ace, 0x401),
        (0x313742, "minmax", 0x8123, 0x400),
    ];
    for side in 0..2 {
        for case in 0..4 {
            let (early, current) = (case & 1 != 0, case & 2 != 0);
            // The other channel says the opposite.
            let (mut d1, mut ex) = ([!early; 2], [!current; 2]);
            (d1[side], ex[side]) = (early, current);
            let mut init = guarded_state(0x2000, d1, ex).to_vec();
            init.extend(registers);
            let est = init[3].1;
            let run = |word: u32| {
                let mut memory = words.to_vec();
                memory.push((0x404, 0));
                Machine::new(&[on_side(side, word | 1), NOP, NOP], &init, &memory).run(3)
            };
            let what = |word: u32| format!("{word:x} on side {side}, D1 {early}, EX {current}");
            for (number, &(word, value, flags, next)) in results.iter().enumerate() {
                if side == 1 && number >= 14 {
                    continue;
                }
                let m = run(word);
                let (wide, status) = match (early && current, flags) {
                    (false, _) => (old, est),
                    (true, None) => (value, est),
                    (true, Some(flags)) => (value, est & !(0x3b << (6 * side)) | flags << (6 * side)),
                };
                assert_eq!((m.get("a0"), m.get("est")), (wide, status), "{}", what(word));
                assert_eq!(m.get("r1"), if early { next } else { 0x400 }, "{}", what(word));
            }
            for (word, at, first, second, next) in stores {
                let m = run(word);
                let kept = (if at == 0x400 { 0x8ace } else { 0x42 }, if at == 0x400 { 7 } else { 0 });
                let stored = (m.word(at), m.word(at + 1));
                assert_eq!(stored, if early && current { (first, second) } else { kept }, "{}", what(word));
                assert_eq!((m.get("r1"), m.get("est")), (if early { next } else { 0x400 }, est), "{}", what(word));
            }
            for (word, name, value, next) in early_writes {
                let m = run(word);
                assert_eq!(m.get(name), if early { value } else { 7 }, "{}", what(word));
                assert_eq!((m.get("r1"), m.get("a0"), m.get("est")), (if early { next } else { 0x400 }, old, est), "{}", what(word));
            }
        }
    }
}

#[test]
fn a_guarded_move_sees_a_new_condition_at_one_in_ex_and_at_five_in_d1() {
    for side in 0..2 {
        for old in [0u32, 0x1000, 0x2000, 0x3000] {
            for new in [0x1000, 0x2000, 0x3000] {
                for opens in [false, true] {
                    for distance in 1..=6 {
                        let table = if opens { 0xff } else { 0 };
                        let set = [0x800000 | table, 0xcde000 | (side as u32) << 9 | new >> 6];
                        // Dynamic and static modes never stop D1; the others hold the old condition.
                        let early = if distance < 5 { old & 0x1000 != 0 || !opens } else { new & 0x1000 != 0 || opens };
                        let init = [
                            ("ccfg1", u64::from(old)), ("ccfg2", u64::from(old)), ("ctbl", if opens { 0 } else { 0xffff }),
                            ("est", if opens { 0 } else { 0x3000 }),
                            ("gateHistory", if old & 0x1000 != 0 || !opens { 0xffff } else { 0 }),
                            ("r1", 0x400), ("r2", 7), ("a3l", 0x2357), ("a4l", 9),
                        ];
                        let run = |word: u32| {
                            let mut code = vec![NOP; distance + 4];
                            code[0] = set;
                            code[distance] = on_side(side, word | 1);
                            let count = code.len();
                            Machine::new(&code, &init, &[(0x400, 0xabcd)]).run(count)
                        };
                        let what = format!("side {side}, {old:x} -> {new:x}, opens {opens}, distance {distance}");
                        let step = 0x400 + u64::from(early);
                        {
                            let m = run(0x31a4e2); // a3l = *r1++
                            assert_eq!((m.get("r1"), m.get("a3l")), (step, if early && opens { 0xabcd } else { 0x2357 }), "{what}");
                        }
                        {
                            let m = run(0x315226); // *r1++ = a3l
                            assert_eq!((m.get("r1"), m.word(0x400)), (step, if early && opens { 0x2357 } else { 0xabcd }), "{what}");
                        }
                        let m = run(0x313446); // r2 = a3l
                        assert_eq!(m.get("r2"), if early { 0x2357 } else { 7 }, "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_guarded_move_asks_for_the_flags_of_the_issue_before() {
    // ce1 follows z1 dynamically. a0l = a1l; ifexe(ce1) a2l = a3l; ifexe(ce1) a4l = a3l.
    let code = [[0x31aa02, NOP[1]], [0x31aa47, NOP[1]], [0x31aa87, NOP[1]]];
    for (zero, second, third) in [(0, 9, 5), (1, 4, 5)] {
        let init = [
            ("ccfg1", 0x1ff8), ("ccfg2", 0x1000), ("ctbl", 2), ("gateHistory", 0xffff), ("est", 0),
            ("a1l", zero), ("a2l", 4), ("a3l", 9), ("a4l", 5),
        ];
        let m = Machine::new(&code, &init, &[]).run(3);
        // The first guarded move clears Z, so the second one stays closed.
        assert_eq!((m.get("a2l"), m.get("a4l")), (second, third));
    }
    // A move cannot open or close the other side of its own issue: ce2 follows z1.
    for (before, after) in [(8, 9), (0, 4)] {
        for value in [0, 1] {
            let init = [
                ("ccfg1", 0x1000), ("ccfg2", 0x1ff8), ("ctbl", 0x200), ("gateHistory", 0xffff), ("est", before),
                ("a1l", value), ("a2l", 4), ("a3l", 9),
            ];
            let m = Machine::new(&[[0x31aa02, 0x31aa47]], &init, &[]).run(1);
            assert_eq!((m.get("a0l"), m.get("a2l")), (value, after));
        }
    }
}

#[test]
fn guarded_partners_sample_together_and_act_alone() {
    let words = [(0x400, 0x11), (0x401, 0x22), (0x402, 0x33)];
    for case in 0..16 {
        let bit = |n: u32| case >> n & 1 != 0;
        let (d1, ex) = ([bit(0), bit(1)], [bit(2), bit(3)]);
        let open = [d1[0] && ex[0], d1[1] && ex[1]];
        let mut init = guarded_state(0x2000, d1, ex).to_vec();
        init.extend([("a0l", 5), ("a1l", 6), ("a2l", 7), ("r1", 0x400), ("r2", 0x401), ("pacfg", 0), ("ecfg", 0)]);
        // a1l = a0l || a0l = a1l
        let m = Machine::new(&[[0x31aa21, 0x31aa03]], &init, &words).run(1);
        assert_eq!((m.get("a1l"), m.get("a0l")), (if open[0] { 5 } else { 6 }, if open[1] { 6 } else { 5 }), "{case:x}");
        // *r1++ = a0l || *r2++ = a1l: a suppressed first store leaves the queue to the second.
        let m = Machine::new(&[[0x315221, 0x315243], NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(0x400), m.word(0x401)), (if open[0] { 5 } else { 0x11 }, if open[1] { 6 } else { 0x22 }), "{case:x}");
        assert_eq!((m.get("r1"), m.get("r2")), (0x400 + u64::from(d1[0]), 0x401 + u64::from(d1[1])), "{case:x}");
        // a0l = *r1++ || a1l = *r1++: the second load follows the step of the first.
        let m = Machine::new(&[[0x31a422, 0x31a463]], &init, &words).run(1);
        assert_eq!((m.get("a0l"), m.get("a1l")), (0x11, if open[1] { 0x22 } else { 6 }), "{case:x}");
        assert_eq!(m.get("r1"), 0x401 + u64::from(d1[1]), "{case:x}");
        // The left side alone has ifexe: r5 = a0l || a2l = r5.
        let init = [&init[..], &[("r5", 0x77)]].concat();
        let m = Machine::new(&[[0x3134a1, 0x31a08a], NOP, NOP, NOP], &init, &words).run(4);
        assert_eq!((m.get("a2l"), m.get("r5")), (0x77, if d1[0] { 5 } else { 0x77 }), "{case:x}");
    }
}

#[test]
fn a_guarded_move_keeps_the_stages_of_its_operands() {
    // A static false condition: r0 = a0l is still made, from the a0l before the last issue.
    let init = [&guarded_state(0x3000, [false; 2], [false; 2])[..], &[("a0l", 5), ("r0", 7), ("a5l", 9), ("ecfg", 0x10), ("fftv", 0)]].concat();
    let init: Vec<_> = init.into_iter().map(|(name, value)| (name, if name == "gateHistory" { 0xffff } else { value })).collect();
    for (gap, value) in [(0, 5), (1, 3)] {
        let mut code = [NOP, NOP, [0x313401, NOP[1]], [0x31a040, NOP[1]], [0x31a080, NOP[1]], [0x31a0c0, NOP[1]]];
        code[1 - gap] = [0x318006, NOP[1]]; // a0l = 3
        let m = Machine::new(&code, &init, &[]).run(code.len());
        assert_eq!((m.get("a1l"), m.get("a2l"), m.get("a3l")), (7, 7, value));
    }
    // *r0 = a5l under a condition: a load sees the word two issues later or not at all.
    for open in [false, true] {
        let mut init = guarded_state(0x3000, [true; 2], [open; 2]).to_vec();
        init.extend([("a5", 0x7fff), ("r0", 0x300), ("ecfg", 0x10), ("fftv", 0)]);
        let code = [[NOP[0], 0x31500b], [0x31a400, NOP[1]], [NOP[0], 0x31a440]];
        let m = Machine::new(&code, &init, &[(0x300, 0x11)]).run(3);
        assert_eq!((m.get("a0l"), m.get("a1l")), (0x11, if open { 0x7fff } else { 0x11 }));
        // The FFT detector sees only a word that is stored.
        assert_eq!(m.get("est") & 0x4000, if open { 0x4000 } else { 0 });
    }
}

#[test]
fn a_guarded_move_behind_a_transfer_counts_its_clocks() {
    // ce1 = full(false), then goto 20 with its slots, or the condition in the last slot.
    let set = [0x800000, 0xcde080];
    let init = [
        ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("ctbl", 0), ("est", 0x3000), ("gateHistory", 0xffff), ("r1", 0x400), ("a3l", 7),
    ];
    for slots in 0..4u32 {
        for inside in [false, true] {
            if inside && slots == 0 {
                continue;
            }
            let mut code = [NOP; 12];
            code[usize::from(!inside)] = [0x2b0000 | (20 - 2 * u32::from(!inside)) << 3 | slots << 1, NOP[1]];
            code[if inside { slots as usize } else { 0 }] = set;
            code[10] = [0x31a4e3, NOP[1]]; // ifexe(ce1) a3l = *r1++
            let m = Machine::new(&code, &init, &[(0x400, 0xabcd)]).run(if inside { 2 } else { 3 });
            // Outside: five clocks from the condition to the target. Inside: four less the slots.
            assert_eq!((m.get("r1"), m.get("a3l")), (0x400 + u64::from(inside), 7), "{slots} slots, inside {inside}");
        }
    }
}

#[test]
fn unproved_guarded_moves_have_no_effects() {
    let mut words = vec![
        [0x31aa03, 0x31aa04], // two writes of a0l
        [0x31aa04, 0x31aa03],
        [0x31aa03, 0x31ab04], // a0l and a0h
        [0x31ab04, 0x31aa03],
        [0x31aa03, 0x31d064], // a0l and a0
        [0x31d063, 0x31aa04],
        [0x31d064, 0x31d063],
        [0x31ae23, 0x31aa04], // gb0 and a0l
        [0x31aa04, 0x31ae23],
        [0x30b003, 0x31aa04],
        [0x31a001, 0x31a044], // two reads through one pointer port
        [0x31a000, 0x31a045],
        [0x313403, 0x313424], // two writes through one
        [0x313402, 0x313425],
        [0x313403, 0x302602], // pop(r1)
        [0x302602, 0x313403],
        [0x313403, 0x303040], // pop(r2, r4)
        [0x303040, 0x313403],
        [0x312801, 0x313424],
        [0x31a423, 0x31020a], // r1 = 5
        [0x31020b, 0x31a462],
        [0x31020b, 0x31020a],
        [long_store(0, 0, 1) | 1, 0x3150a0],
        [long_load(0, 0, 1) | 1, 0x31a404],
        [0x31a583, 0x31a58c], // ff1 twice
        [NOP[0], 0x31c003],   // literals on the right
        [NOP[0], 0x30b003],
        [NOP[0], 0x318003],
    ];
    // Reserved halves and accumulators, and sources without a path.
    for word in [
        0x31aac3, 0x31abe3, 0x31abcd, 0x31abdd, 0x31abdf, 0x31a383, 0x31a3c3, 0x31d663, 0x31d04d, 0x31d06d, 0x30a66d, 0x31dd83, 0x31afc3, 0x31bd63,
        0x31340d, 0x31341d, 0x31cc03,
    ] {
        words.extend([on_side(0, word), on_side(1, word)]);
    }
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

// addl, subl, addh and subh of a word, and the two bit field tests. A register operand:
// r0-r7 are 0-7, rn0-rn7 8-15, a0l-a5l 16-21, a0h-a5h 24-29.
const SUBL: u32 = 0;
const ADDL: u32 = 1;
const ADDH: u32 = 2;
const SUBH: u32 = 3;
const FULL_SUBL: u32 = 0xc20000;
const FULL_SUBH: u32 = 0xc20400;
const FULL_TESTBF0: u32 = 0xc20800;
const FULL_TESTBF1: u32 = 0xc20c00;
const FULL_ADDL: u32 = 0xc21000;
const FULL_ADDH: u32 = 0xc21400;

fn half_register(op: u32, acc: u32, word: u32) -> u32 {
    0x300000 | op << 11 | acc << 6 | word << 1
}
fn half_pointer(op: u32, acc: u32, mode: u32, r: u32) -> u32 {
    0x300400 | op << 11 | acc << 6 | mode << 4 | r << 1
}
fn half_index(op: u32, acc: u32, r: u32) -> u32 {
    0x300600 | op << 11 | acc << 4 | r << 1
}
fn field_pointer(all: u32, mode: u32, r: u32, word: u32) -> u32 {
    0x306000 | all << 12 | mode << 9 | r << 6 | word << 1
}
fn field_half(all: u32, half: u32, word: u32) -> u32 {
    0x306800 | all << 12 | half << 6 | word << 1
}
fn field_index(all: u32, r: u32, word: u32) -> u32 {
    0x306c00 | all << 12 | r << 6 | word << 1
}
fn field_long(all: u32, step: u32, r: u32, acc: u32) -> u32 {
    0x306e00 | all << 12 | step << 7 | r << 4 | acc << 1
}
fn field_acc(all: u32, first: u32, acc: u32) -> u32 {
    0x306f00 | all << 12 | first << 4 | acc << 1
}

#[test]
fn a_half_sum_aligns_its_word_and_limits_the_accumulator_alone() {
    // As an assembler writes subl(a0, *(r2+rn2)), addh(a0, *r2) and subl(a5, *(r3+=-2)).
    assert_eq!([half_index(SUBL, 0, 2), half_pointer(ADDH, 0, 0, 2)], [0x300604, 0x301404]);
    assert_eq!(full(FULL_SUBL, ACC + 5, STEP_BY + 3, 0xfe), [0xb300fe, 0xc20234]);
    for (op, wide, word, mode, result, flags) in [
        (ADDL, 0x10000, 0xffff, 0, 0x1ffff, 0),
        (SUBL, 0x10000, 0xffff, 0, 1, 1),
        (ADDH, 0x10000, 0xffff, 0, 0, 9),
        (SUBH, 0x10000, 0xffff, 0, 0x20000, 0),
        (SUBL, 5, 6, 0, 0xffffffffff, 0x10),
        // The sum outgrows 32 bits. Only ALIM holds it, S and SR1 are for stores.
        (ADDH, 0x7fff0000, 1, 0, 0x80000000, 0x20),
        (ADDH, 0x7fff0000, 1, 0x28, 0x80000000, 0x20),
        (ADDH, 0x7fff0000, 1, 4, 0x7fffffff, 0x24),
        // It outgrows 40 bits. S keeps that out of L.
        (ADDL, 0x7fffffffff, 1, 0, 0x8000000000, 0x36),
        (ADDL, 0x7fffffffff, 1, 8, 0x8000000000, 0x32),
    ] {
        let init = [("a3", wide), ("ecfg", mode), ("r5", 0x300), ("rn5", 4), ("a1h", word), ("rn2", word),
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
        let data = [(0x300, word), (0x304, word)];
        for side in 0..2 {
            for narrow in [half_register(op, 3, 25), half_register(op, 3, 10), half_pointer(op, 3, 0, 5), half_index(op, 3, 5)] {
                let m = Machine::new(&[on_side(side, narrow)], &init, &data).run(1);
                assert_eq!((m.get("a3"), m.get("est")), (result, flags << (6 * side)), "{narrow:x} side {side}");
            }
        }
        let wide_op = [FULL_SUBL, FULL_ADDL, FULL_ADDH, FULL_SUBH][op as usize];
        for (from, low) in [(HIGH + 1, 0), (RN + 2, 0), (PLAIN + 5, 0), (FIXED, 0x304), (DISPLACED + 5, 4), (0x8f, word as u32)] {
            let issue = full(wide_op, ACC + 3, from, low);
            let m = Machine::new(&[issue], &init, &data).run(1);
            assert_eq!((m.get("a3"), m.get("est")), (result, flags), "{issue:x?}");
        }
    }
}

#[test]
fn field_tests_compare_unsigned_words_and_write_only_the_zero_flag() {
    let run = |issue, init: &[(&str, u64)], data: &[(u64, u64)], old: u64| {
        let mut all = vec![("est", old), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
        all.extend_from_slice(init);
        Machine::new(&[issue], &all, data).run(1).get("est")
    };
    for (first, mask, none, every) in [(0x0f0f, 0x0f00, false, true), (0x0f0f, 0x1f00, false, false), (0x0f0f, 0xf0f0, true, false),
        (0x8000, 0x8000, false, true), (7, 0, true, true)] {
        let init = [("a1l", first), ("r2", mask), ("r5", 0x300), ("rn5", 4), ("ff1", first)];
        let data = [(0x300, first), (0x304, first)];
        for (all, zero) in [(0, none), (1, every)] {
            for old in [0, 0x7fff] {
                for (side, bit) in [(0, 8), (1, 0x200)] {
                    let after = if zero { old | bit } else { old & !bit };
                    for word in [field_half(all, 1, 2), field_half(all, 6, 2), field_pointer(all, 0, 5, 2), field_index(all, 5, 2)] {
                        assert_eq!(run(on_side(side, word), &init, &data, old), after, "{word:x} side {side}");
                    }
                }
                let after = if zero { old | 8 } else { old & !8 };
                let op = [FULL_TESTBF0, FULL_TESTBF1][all as usize];
                for (place, from, low) in [(LOW + 1, R + 2, 0), (FIXED, R + 2, 0x304), (LOW + 1, 0x8f, mask as u32)] {
                    assert_eq!(run(full(op, place, from, low), &init, &data, old), after);
                }
            }
        }
    }
    // A long has no sign in a test: the guard bits of a mask find nothing in it.
    let init = [("r1", 0xffff), ("a2", 0xff80000000), ("a3", 0x80000000), ("a4", 0xff80000000)];
    let data = [(0xffff, 0), (0, 0x8000)];
    for (issue, zero) in [
        ([field_long(1, 0, 1, 2), NOP[1]], 0),
        ([field_long(1, 0, 1, 3), NOP[1]], 8),
        ([field_long(0, 0, 1, 2), NOP[1]], 0),
        ([field_acc(1, 4, 2), NOP[1]], 8),
        ([field_acc(1, 3, 2), NOP[1]], 0),
        (full(FULL_TESTBF1, LONG + 1, ACC + 2, 0), 0),
        (full(FULL_TESTBF1, LONG + 1, ACC + 3, 0), 8),
        (full(FULL_TESTBF0, LOW + 3, ACC + 2, 0), 8),
    ] {
        assert_eq!(run(issue, &init, &data, 0), zero, "{issue:x?}");
    }
}

#[test]
fn half_operations_follow_the_boundaries_of_their_operands() {
    // The accumulator is that of the issue before. Beside a write it is the old one.
    let clear = 0x318000 | 1 << 9; // a1l = 0
    let init = [("a1", 7), ("a2l", 5), ("r4", 0x200)];
    for (issues, a1) in [(vec![[clear, NOP[1]], on_side(1, half_register(ADDL, 1, 18))], 5), (vec![on_side(0, half_register(ADDL, 1, 17))], 14)] {
        let count = issues.len();
        assert_eq!(Machine::new(&issues, &init, &[]).run(count).get("a1"), a1);
    }
    // A loaded pointer reaches the address and the data port after three issues, a stored word after two.
    let load = full(MOVE, R + 1, FIXED, 0x245);
    for (distance, by_pointer, by_word) in [(1, 9, 0x300), (2, 9, 0x300), (3, 0x20, 0x310)] {
        for (word, result) in [(half_pointer(ADDL, 0, 0, 1), by_pointer), (half_register(ADDL, 0, 1), by_word)] {
            let mut issues = [load, NOP, NOP, NOP];
            issues[distance] = on_side(0, word);
            let m = Machine::new(&issues, &[("r1", 0x300)], &[(0x245, 0x310), (0x300, 9), (0x310, 0x20)]).run(distance + 1);
            assert_eq!(m.get("a0"), result, "distance {distance}");
        }
    }
    let store = full(MOVE, FIXED, LOW + 2, 0x200);
    for (distance, a0) in [(1, 9), (2, 5)] {
        for issue in [on_side(1, half_pointer(ADDL, 0, 0, 4)), full(FULL_ADDL, ACC, PLAIN + 4, 0)] {
            let mut issues = [store, NOP, NOP];
            issues[distance] = issue;
            assert_eq!(Machine::new(&issues, &init, &[(0x200, 9)]).run(distance + 1).get("a0"), a0);
        }
    }
    // Two reads through one pointer step it twice, the second one address later.
    let init = [("r0", 0x300), ("a0", 0), ("r1", 0x340)];
    let data = [(0x300, 1), (0x301, 2), (0x302, 4), (0x340, 0x7001)];
    let m = Machine::new(&[[half_pointer(ADDL, 0, 2, 0), half_pointer(ADDL, 1, 2, 0)]], &init, &data).run(1);
    assert_eq!((m.get("a0"), m.get("a1"), m.get("r0")), (1, 2, 0x302));
    let m = Machine::new(&[full(FULL_TESTBF0, INCREMENT, INCREMENT, 0)], &init, &data).run(1);
    assert_eq!((m.get("est") & 8, m.get("r0")), (8, 0x302));
    let m = Machine::new(&[full(FULL_TESTBF1, LONG + INCREMENT, PLAIN + 4, 0)], &[("r0", 0x300), ("r4", 0x8000)],
        &[(0x300, 0x11), (0x301, 0), (0x8000, 0x10)]).run(1);
    assert_eq!((m.get("est") & 8, m.get("r0")), (8, 0x302));
}

#[test]
fn a_guard_admits_the_step_in_d1_and_the_sum_or_flag_in_ex() {
    for side in 0..2 {
        let z = 8 << (6 * side);
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let init = [("gateHistory", early << (6 + side)), ("est", current << (12 + side)), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                        ("r4", 0x300), ("a1", 7), ("a2l", 4)];
            let both = early & current == 1;
            let gate = |[low, high]: [u32; 2]| [(low & 0x3fffff) | (side as u32) << 22, high];
            for (issue, a1, flag) in [
                (on_side(side, half_pointer(ADDL, 1, 2, 4) | 1), 10, 0),
                (on_side(side, field_pointer(0, 2, 4, 18) | 1), 7, z),
                (gate(full(FULL_ADDL, ACC + 1, INCREMENT + 4, 0)), 10, 0),
                (gate(full(FULL_TESTBF0, INCREMENT + 4, LOW + 2, 0)), 7, 8),
            ] {
                let m = Machine::new(&[issue], &init, &[(0x300, 3)]).run(1);
                let expected = if both { (a1, flag) } else { (7, 0) };
                assert_eq!((m.get("a1"), m.get("est") & 0xfff, m.get("r4")), (expected.0, expected.1, 0x300 + early), "{issue:x?}");
            }
        }
    }
}

#[test]
fn half_operations_count_the_reads_of_a_zone() {
    let init = [("r1", 0x300), ("r4", 0x400), ("r5", 0x8400), ("a0", 0x1234)];
    let data = [(0x300, 0xffff), (0x301, 0xffff), (0x400, 1), (0x401, 2), (0x8400, 1)];
    let word = |r| half_pointer(ADDL, 0, 0, r);
    for (issue, reads) in [
        ([field_long(1, 0, 1, 3), word(4)], 3),
        ([field_long(1, 0, 1, 3), word(5)], 0),
        ([word(1), half_pointer(ADDL, 2, 0, 4)], 0),
        (full(FULL_TESTBF1, LONG + 1, PLAIN + 4, 0), 3),
        (full(FULL_TESTBF1, LONG + 1, PLAIN + 5, 0), 0),
    ] {
        let mut m = Machine::new(&[issue], &init, &data);
        m.enter(0).unwrap();
        let result = m.cpu.execute_instruction();
        if reads == 3 {
            assert!(result.unwrap_err().to_string().contains("Userop not hooked"), "{issue:x?}");
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn unproved_half_operations_have_no_pcode() {
    for issue in [
        [half_register(ADDL, 0, 1) | 1, half_register(ADDL, 1, 2)],     // full mode can free the port
        [half_register(ADDL, 1, 18) | 1, half_register(ADDL, 1, 19)],   // or stop a first write of a1
        [half_register(ADDL, 6, 1), NOP[1]],
        [half_register(ADDL, 0, 30), NOP[1]],
        [half_index(ADDL, 0, 1) | 0x80, NOP[1]],
        [field_half(0, 14, 1), NOP[1]],
        [field_acc(0, 6, 1), NOP[1]],
        [field_acc(0, 0, 1) | 0x80, NOP[1]],
        [field_long(0, 0, 1, 6), NOP[1]],
        full(FULL_ADDL, LOW, R + 1, 0),
        full(FULL_ADDL, PLAIN, R + 1, 0),
        full(FULL_ADDH, ACC, ACC + 1, 0),
        full(FULL_ADDH, ACC, LONG, 0),
        full(FULL_TESTBF0, R + 1, LOW, 0),
        full(FULL_TESTBF0, LOW, FIXED, 0x300),
        full(FULL_TESTBF0, LOW, LONG, 0),
        full(FULL_TESTBF0, DISPLACED, 0x8f, 3),
        full(0xc21800, LOW, LOW, 0),
    ] {
        let mut m = Machine::new(&[issue, NOP], &[], &[]);
        assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

#[test]
fn a_status_pop_follows_the_partner_result_but_precedes_the_next_ex() {
    let pop = 0x302642;
    for (old, new) in [(0x2000, 0), (0, 0x2000)] {
        let init = [
            ("sp", 0x400), ("a0", 5), ("a1", 26), ("est", old), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
            ("gateHistory", 0xffff),
        ];
        for (op, result) in [(0x31aa02, 26), (half_register(ADDL, 0, 17), 31), (at_acc(CLEARBIT, 0, 0), 4)] {
            let m = Machine::new(&[[pop, op | 1], [NOP[0], 0x31aa43]], &init, &[(0x401, new | 0x200)]).run(2);
            assert_eq!(m.get("a0"), if old != 0 { result } else { 5 }, "{op:x}");
            assert_eq!(m.get("a2l"), if new != 0 { 26 } else { 0 }, "{op:x}");
            assert_eq!(m.get("est") & 0x2200, if new == 0 { 0x200 } else { new }, "{op:x}");
        }
    }
}

const POP_CCFG1: u32 = 0x302644;
const POP_CCFG2: u32 = 0x302646;
const POP_CTBL: u32 = 0x302648;

#[test]
fn condition_registers_go_through_the_stack_with_their_own_bits() {
    let codes = [(4, "ccfg1", 0x3fff), (6, "ccfg2", 0x3fff), (8, "ctbl", 0xffff)];
    for (code, name, kept) in codes {
        let (push, pop) = (0x302740 | code, 0x302640 | code);
        for side in 0..2 {
            let init = [("sp", 0xffff), (name, 0x1234), ("est", 0x0fff)];
            let m = Machine::new(&[on_side(side, push), NOP, NOP], &init, &[]).run(3);
            assert_eq!((m.word(0xffff), m.get("sp"), m.get(name)), (0x1234, 0xfffe, 0x1234), "push {name}");
            let m = Machine::new(&[on_side(side, pop)], &init, &[(0, 0xffff)]).run(1);
            assert_eq!((m.get(name), m.get("sp"), m.get("est") & 0xfff), (kept, 0, 0xfff), "pop {name}");
        }
        // The next push already finds the popped word. A pop misses the push just before it.
        let init = [("sp", 0x400), (name, 0x1111)];
        let m = Machine::new(&[[pop, NOP[1]], [push, NOP[1]], NOP, NOP], &init, &[(0x401, 0xe222)]).run(4);
        assert_eq!((m.word(0x401), m.get("sp")), (0xe222 & kept, 0x400), "{name}");
        for (distance, value) in [(1, 0x0222), (2, 0x1111)] {
            let m = Machine::new(&apart([push, NOP[1]], distance, [pop, NOP[1]]), &init, &[(0x400, 0x0222)]).run(distance + 1);
            assert_eq!((m.get(name), m.get("sp")), (value, 0x400), "{name} at {distance}");
        }
    }
    // static(ce1 = v1), then push(ccfg1)
    let code = [[0x800000, 0xcde0c0], [0x302744, NOP[1]], NOP, NOP];
    assert_eq!(Machine::new(&code, &[("sp", 0x400)], &[]).run(4).word(0x400), 0x3000);
}

#[test]
fn a_popped_mode_counts_from_the_next_issue_in_ex_and_from_the_fifth_in_d1() {
    // The old condition is L, which moves keep, the new one Z. One move at `writer` turns Z over.
    const POP: usize = 4;
    for (channel, pop) in [POP_CCFG1, POP_CCFG2].into_iter().enumerate() {
        for reader in POP + 1..=POP + 7 {
            for writer in 0..reader {
                let mut code = vec![NOP; reader + 1];
                code[POP] = [pop, NOP[1]];
                code[writer][0] = 0x31aa02; // a0l = a1l
                if writer == POP { code[POP][1] = pop; }
                code[reader] = on_side(channel, 0x31a4e3); // ifexe a3l = *r1++
                let program = Machine::program(&code);
                for case in 0..128u64 {
                    let bit = |n: u64| case >> n & 1 != 0;
                    let (old, new) = (case & 3, case >> 2 & 3);
                    let (limited, zero) = (bit(4), bit(5));
                    let first = if old < 2 { limited } else { bit(6) };
                    let flag = |after: isize| zero != (after >= writer as isize);
                    // CE as each issue finds it in EX.
                    let mut held = vec![first];
                    for issue in 0..=reader {
                        let mode = if issue > POP { new } else { old };
                        let next = match mode {
                            2 | 3 => held[issue],
                            _ if issue > POP => flag(issue as isize - 1),
                            _ => limited,
                        };
                        held.push(next);
                    }
                    let arrived = reader - POP >= 5;
                    let early = match if arrived { new } else { old } {
                        1 | 3 => true,
                        2 => held[reader - 4],
                        _ if arrived => flag(reader as isize - 6),
                        _ => limited,
                    };
                    let init = [
                        (["ccfg1", "ccfg2"][channel], old << 12 | 0x444), (["ccfg2", "ccfg1"][channel], 0x3000), ("ctbl", 0x8080),
                        ("est", u64::from(limited) << 2 | u64::from(zero) << 3 | u64::from(first) << (12 + channel)),
                        ("gateHistory", if old & 1 != 0 || first { 0xffff } else { 0 }),
                        ("sp", 0x500), ("r1", 0x400), ("a1l", u64::from(zero)), ("a3l", 7),
                    ];
                    let data = [(0x501, new << 12 | 0xc888), (0x400, 0x1234)];
                    let m = Machine::for_program(&program, &init, &data).run(reader + 1);
                    let open = early && held[reader + 1];
                    let seen = (m.get("r1"), m.get("a3l"));
                    let expected = (0x400 + u64::from(early), if open { 0x1234 } else { 7 });
                    assert_eq!(seen, expected, "ce{} {old} -> {new}, L {limited}, Z {zero} until {writer}, CE {first}, reader {reader}", channel + 1);
                }
            }
        }
    }
}

/// How a word at 0x501 gets into a condition register, with r4 = 0x501 and sp = 0x500.
fn condition_writers(place: u32) -> [[u32; 2]; 4] {
    let pop = match place {
        0xc2 => POP_CCFG1,
        0xc3 => POP_CCFG2,
        _ => POP_CTBL,
    };
    [full(MOVE, place, PLAIN + 4, 0), full(MOVE, place, FIXED, 0x501), [pop, NOP[1]], [NOP[0], pop]]
}

/// A write that opens or closes `ifexe a3l = *r1++`: place, old mode and table, old CE, new word.
/// `steps` and `loads` are the state before and after it.
struct GateChange {
    place: u32,
    mode: u64,
    table: u64,
    ce: bool,
    word: u64,
    steps: [bool; 2],
    loads: bool,
}

fn gate_changes(channel: usize) -> [GateChange; 10] {
    let place = 0xc2 + channel as u32;
    let own = [0x00ff, 0xff00][channel];
    let change = |place, mode, table, ce, word, steps, loads| GateChange { place, mode, table, ce, word, steps, loads };
    [
        change(place, 0x3888, 0, false, 0x2888, [true, false], false), // static to full, CE clear
        change(place, 0x2888, 0, false, 0x3888, [false, true], false), // full to static, CE clear
        change(place, 0x2888, 0xffff, false, 0x1888, [false, true], true), // full to dynamic, table true
        change(0xc4, 0x0888, own, true, own ^ 0xffff, [true, false], false), // mode zero, table to false
        change(0xc4, 0x0888, own ^ 0xffff, false, own, [false, true], true), // mode zero, table to true
        // Into mode zero the table decides, not the old CE.
        change(place, 0x2888, own, false, 0x0888, [false, true], true),
        change(place, 0x2888, 0, true, 0x0888, [true, false], false),
        change(place, 0x3888, own, false, 0x0888, [true, true], true),
        change(place, 0x3888, 0, true, 0x0888, [true, false], false),
        change(place, 0x0888, 0, false, 0x3888, [false, true], false), // mode zero to static
    ]
}

fn run_gate_change(change: &GateChange, channel: usize, program: &Rc<Sleigh>, issues: usize) -> (u64, u64) {
    let mut init = [("ccfg1", 0x3000), ("ccfg2", 0x3000), ("ctbl", change.table), ("est", u64::from(change.ce) << (12 + channel)),
        ("gateHistory", if change.steps[0] { 0xffff } else { [0xaaaa, 0x5555][channel] }),
        ("sp", 0x500), ("r1", 0x400), ("r4", 0x501), ("a3l", 7)];
    init[channel].1 = change.mode;
    let m = Machine::for_program(program, &init, &[(0x501, change.word), (0x400, 0x5678)]).run(issues);
    (m.get("r1"), m.get("a3l"))
}

#[test]
fn a_direct_write_of_a_mode_or_table_reaches_a_pointer_step_at_five() {
    let load = 0x31a4e3; // ifexe a3l = *r1++
    for channel in 0..2 {
        for change in gate_changes(channel) {
            for writer in condition_writers(change.place) {
                for distance in 1..=8 {
                    for stall in [false, true] {
                        if stall && distance == 1 {
                            continue;
                        }
                        let mut code = apart(writer, distance, on_side(channel, load));
                        if stall {
                            code[1] = [0x31a504, 0x31a54c]; // a4l = *r2 || a5l = *r6, one bank
                        }
                        let step = change.steps[usize::from(distance >= 5)];
                        let expected = (0x400 + u64::from(step), if step && change.loads { 0x5678 } else { 7 });
                        assert_eq!(run_gate_change(&change, channel, &Machine::program(&code), code.len()), expected,
                            "ce{} {writer:x?} = {:x} over mode {:x}, table {:x}, at +{distance}, stall {stall}",
                            channel + 1, change.word, change.mode, change.table);
                    }
                }
            }
        }
    }
}

#[test]
fn two_narrow_issues_in_a_pair_count_as_two_behind_a_popped_mode_or_table() {
    const SERIAL: u32 = 0x800000;
    for change in gate_changes(0) {
        let pop = condition_writers(change.place)[2][0];
        for distance in 1..=8 {
            for odd in [0, 1] {
                // The writer is the first or the second word of its pair.
                let mut words = vec![NOP[0]; (odd + distance + 2) & !1];
                (words[odd], words[odd + distance]) = (pop, 0x31a4e3);
                let code: Vec<_> = words.chunks(2).map(|pair| [pair[0] | SERIAL, pair[1]]).collect();
                let step = change.steps[usize::from(distance >= 5)];
                let expected = (0x400 + u64::from(step), if step && change.loads { 0x5678 } else { 7 });
                assert_eq!(run_gate_change(&change, 0, &Machine::program(&code), odd + distance + 1), expected,
                    "{pop:x} = {:x} over mode {:x}, at +{distance}, odd {odd}", change.word, change.mode);
            }
        }
    }
}

#[test]
fn a_ce_bit_changed_in_est_reaches_results_at_one_and_a_pointer_step_at_six() {
    const SERIAL: u32 = 0x800000;
    let load = 0x31a4e3; // ifexe a3l = *r1++
    for channel in 0..2usize {
        let bit = (12 + channel as u32) << 1;
        // setbit, clearbit and changebit in full mode
        for (op, new) in [(0x30d640, true), (0x30c640, false), (0x30e640, true), (0x30e640, false)] {
            let word = op | bit;
            let (est, history) = if new { (0x0fff, 0) } else { (0x3fff, 0xffff) };
            let init = [("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", est), ("gateHistory", history), ("r1", 0x400), ("a3l", 7)];
            let seen = |program: &Rc<Sleigh>, issues: usize| {
                let m = Machine::for_program(program, &init, &[(0x400, 0x5678)]).run(issues);
                (m.get("r1"), m.get("a3l"))
            };
            let expected = |distance: usize| {
                let step = (distance >= 6) == new;
                (0x400 + u64::from(step), if step && new { 0x5678 } else { 7 })
            };
            for distance in 1..=8 {
                for side in 0..2 {
                    let code = apart(on_side(side, word), distance, on_side(channel, load));
                    assert_eq!(seen(&Machine::program(&code), code.len()), expected(distance), "{word:x}, side {side}, at +{distance}");
                }
                // Narrow issues ask for ce1 on the left side only.
                if channel == 0 {
                    for odd in [0, 1] {
                        let mut words = vec![NOP[0]; (odd + distance + 2) & !1];
                        (words[odd], words[odd + distance]) = (word, load);
                        let code: Vec<_> = words.chunks(2).map(|pair| [pair[0] | SERIAL, pair[1]]).collect();
                        assert_eq!(seen(&Machine::program(&code), odd + distance + 1), expected(distance), "{word:x}, odd {odd}, at +{distance}");
                    }
                }
            }
            // In the slot of goto {1}, two empty clocks before its target.
            for issue in 4..=8 {
                let mut code = [NOP; 9];
                code[0] = [0x2b0042, NOP[1]];
                code[1] = [word, NOP[1]];
                code[issue] = on_side(channel, load);
                assert_eq!(seen(&Machine::program(&code), issue - 2), expected(issue - 1), "{word:x} in a slot, issue {issue}");
            }
        }
    }
}

/// An issue that sets or clears ce1 in full mode. A load finds its word at 0x501 or 0x502, a pop on the stack.
fn ce_writer(kind: &str, value: bool) -> [u32; 2] {
    match kind {
        "pop" => [0x302642, NOP[1]],
        "load" => full(MOVE, EST, FIXED, if value { 0x501 } else { 0x502 }),
        "bit" => [if value { 0x30d658 } else { 0x30c658 }, NOP[1]],
        "cliw" => plain_cliw(u32::from(value), 0),
        _ => [0x800000 | if value { 0xff } else { 0 }, 0xcde080], // full(ce1 = ..)
    }
}

#[test]
fn a_step_obeys_each_ce_bit_that_est_had_five_clocks_before() {
    // The moves of definition 0 clear ce1, those of definition 1 set it.
    let moves = |code| cl_definition(CL_NO_MAC, CL_NO_ALU, CL_NO_MAC, CL_NO_ALU, [code, 0], 0);
    let definitions = [(0, moves(2)), (1, moves(3))];
    let kinds = ["pop", "load", "bit", "cliw", "full"];
    for first in kinds {
        for second in kinds {
            for (old, one, two) in (0..8).map(|n| (n & 1 != 0, n & 2 != 0, n & 4 != 0)) {
                for gap in 1..=2 {
                    for distance in 1..=8 {
                        let mut code = vec![NOP; gap + distance + 1];
                        code[0] = ce_writer(first, one);
                        code[gap] = ce_writer(second, two);
                        code[gap + distance] = [0x31a4e3, NOP[1]]; // ifexe(ce1) a3l = *r1++
                        // est behind each issue, and what D1 takes for it one clock later.
                        let (mut est, mut early) = (old, vec![old; 6]);
                        for issue in 0..gap + distance {
                            let write = match issue {
                                0 => Some((first, one)),
                                _ if issue == gap => Some((second, two)),
                                _ => None,
                            };
                            let before = est;
                            est = write.map_or(est, |(_, value)| value);
                            early.push(if matches!(write, Some(("full", _))) { est } else { before });
                        }
                        let step = early[early.len() - 5];
                        // A pop moves sp, so the second one finds the next word.
                        let (mut at, mut words) = (0x500, vec![(0x400, 0x5678), (0x501, 0x1000), (0x502, 0)]);
                        for (_, value) in [(first, one), (second, two)].into_iter().filter(|(kind, _)| *kind == "pop") {
                            at += 1;
                            words.push((at + 0x100, u64::from(value) << 12));
                        }
                        let init = [("ccfg1", 0x2000), ("ccfg2", 0x3000), ("est", u64::from(old) << 12), ("sp", 0x600),
                            ("gateHistory", if old { 0xffff } else { 0 }), ("r1", 0x400), ("a3l", 7)];
                        let m = Machine::with_cliw(&code, &definitions, &init, &words).run(code.len());
                        assert_eq!((m.get("r1"), m.get("a3l")), (0x400 + u64::from(step), if step && est { 0x5678 } else { 7 }),
                            "{first} {one}, {second} {two} {gap} behind it, CE {old}, at +{distance}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_changed_ce_bit_and_a_popped_mode_beside_it_keep_their_own_distances() {
    // setbit(est, 12) beside a pop that makes the full mode of one condition mode zero, table true.
    let edit = 0x30d640 | 12 << 1;
    for (channel, pop, first) in [(0, POP_CCFG1, 5), (1, POP_CCFG1, 0), (0, POP_CCFG2, 6), (1, POP_CCFG2, 5)] {
        for issue in [[pop, edit], [edit, pop]] {
            for distance in [4, 5, 6, 7] {
                let init = [("ccfg1", 0x2888), ("ccfg2", 0x2888), ("ctbl", 0xffff), ("est", 0), ("gateHistory", 0),
                    ("sp", 0x500), ("r1", 0x400), ("a3l", 7)];
                let code = apart(issue, distance, on_side(channel, 0x31a4e3)); // ifexe a3l = *r1++
                let m = Machine::new(&code, &init, &[(0x501, 0x0888), (0x400, 0x5678)]).run(distance + 1);
                let step = first != 0 && distance >= first;
                assert_eq!(m.get("r1"), 0x400 + u64::from(step), "{issue:x?}, ce{} at +{distance}", channel + 1);
            }
        }
    }
}

#[test]
fn a_step_behind_a_call_obeys_the_ce_bit_that_the_callee_left() {
    // The empty clocks and slots of the return put every write in front of it far enough back.
    for value in [false, true] {
        let set = [0x800000 | if value { 0xff } else { 0 }, 0xcde080]; // full(ce1 = ..)
        let edit = [if value { 0x30d658 } else { 0x30c658 }, NOP[1]];
        for (writer, before, slots, behind) in [set, edit].into_iter()
            .flat_map(|w| (0..3).flat_map(move |b| (0..=5).flat_map(move |s| (1..=6).map(move |k| (w, b, s, k)))))
        {
            let mut code = vec![NOP; 24];
            code[0] = [0x800000 | 20, 0xcf8200];
            code[behind] = on_side(0, 0x31a4e3); // ifexe(ce1) a3l = *r1++
            code[10] = writer;
            code[11 + before] = [0x2bd800 | (slots as u32) << 1, NOP[1]];
            let init = [("ccfg1", 0x2888), ("ccfg2", 0x3888), ("ctbl", 0), ("est", u64::from(!value) << 12),
                ("gateHistory", if value { 0 } else { 0xffff }), ("sp", 0x500), ("r1", 0x400), ("a3l", 7)];
            let m = Machine::new(&code, &init, &[(0x400, 0x5678)]).run(3 + before + behind);
            assert_eq!((m.get("r1"), m.get("a3l")), if value { (0x401, 0x5678) } else { (0x400, 7) },
                "{writer:x?}, {before} issues, return {{{slots}}}, issue {behind} behind the call");
        }
    }
}

#[test]
fn a_move_of_est_to_data_behind_a_call_takes_what_the_callee_left() {
    for value in [false, true] {
        let edit = [if value { 0x30d658 } else { 0x30c658 }, NOP[1]];
        for (before, slots, behind) in (0..3).flat_map(|b| (0..=5).flat_map(move |s| (1..=3).map(move |k| (b, s, k)))) {
            let mut code = vec![NOP; 24];
            code[0] = [0x800000 | 20, 0xcf8200];
            code[behind][0] = 0x302742; // push(est)
            code[10] = edit;
            code[11 + before] = [0x2bd800 | (slots as u32) << 1, NOP[1]];
            let old = u64::from(!value) << 12;
            let init = [("ccfg1", 0x2888), ("ccfg2", 0x3888), ("ctbl", 0), ("est", old),
                ("estNow", 0x8000 | old), ("estPrior", 0x8000 | old), ("sp", 0x500)];
            let m = Machine::new(&code, &init, &[]).run(6 + before + behind);
            assert_eq!(m.word(0x500) >> 12 & 1, u64::from(value), "{before} issues, return {{{slots}}}, issue {behind}");
        }
    }
}

#[test]
fn a_callee_that_writes_no_condition_returns_a_history_of_the_current_ones() {
    // C computes gateHistory behind such a call from est and the modes. The caller writes
    // CE1 up to three issues before the call, or in a slot of it (`at` 1 to 3).
    for (mode, value) in [0x2888, 0x3888, 0x1888].into_iter().flat_map(|m| [(m, false), (m, true)]) {
        for (at, before, slots) in (-3..=3).flat_map(|w| (0..3).flat_map(move |b| (0..=5).map(move |s| (w, b, s)))) {
            let mut code = vec![NOP; 24];
            code[3] = [0x800000 | (20 - 6), 0xcf8200 | 3 << 11];
            code[(3 + at) as usize][0] = if at == 0 { code[3][0] } else if value { 0x30d658 } else { 0x30c658 };
            code[10 + before] = [0x2bd800 | (slots as u32) << 1, NOP[1]];
            let init = [("ccfg1", mode), ("ccfg2", 0x2888), ("ctbl", 0), ("est", u64::from(!value) << 12),
                ("gateHistory", if value { 0 } else { 0xffff }), ("sp", 0x500)];
            let m = Machine::new(&code, &init, &[]).run(4 + before + 1);
            let (est, modes) = (m.get("est"), m.get("ccfg1") >> 12 & 1 | m.get("ccfg2") >> 11 & 2);
            assert_eq!(m.get("gateHistory") & 0x3ff, ((est >> 12 & 3 | modes) * 0x5555) & 0x3ff,
                "mode {mode:x}, CE {value} at {at}, {before} issues, return {{{slots}}}");
            assert_eq!(m.get("ceNext") >> 12 & 3 | modes, est >> 12 & 3 | modes);
        }
    }
    // Mode zero asks the table in every clock: a flag that the callee changes stops the caller's step.
    for stopped in [false, true] {
        let mut code = vec![NOP; 24];
        code[0] = [0x800000 | 20, 0xcf8200];
        code[1] = on_side(0, 0x31a4e3); // ifexe(ce1) a3l = *r1++
        if stopped { code[10] = [0x30c640, NOP[1]]; } // clearbit(est, 0)
        code[12] = [0x2bd800, NOP[1]];
        // C1 three times; the table is true only for 7.
        let init = [("ccfg1", 0x0222), ("ccfg2", 0x3888), ("ctbl", 0x80), ("est", 0x1001), ("estNow", 0x9001),
            ("estPrior", 0x9001), ("gateHistory", 0xffff), ("sp", 0x500), ("r1", 0x400)];
        let m = Machine::new(&code, &init, &[]).run(5);
        assert_eq!(m.get("r1"), 0x400 + u64::from(!stopped));
    }
}

#[test]
fn a_literal_condition_word_acts_like_a_loaded_one_at_every_distance() {
    for place in [0xc2, 0xc3, 0xc4] {
        for channel in 0..2 {
            // ifexe a3l = *r1++ asks D1 and EX, push(ccfg1), push(ccfg2) and push(ctbl) the word itself.
            for reader in [on_side(channel, 0x31a4e3), [0x302744, NOP[1]], [0x302746, NOP[1]], [0x302748, NOP[1]]] {
                for (distance, old, flags) in (1..=7).flat_map(|d| (0..4u64).flat_map(move |m| [0, 8, 0x3000, 0x3008].map(move |f| (d, m, f)))) {
                    for word in [0x0888u32, 0xd888, 0x2888, 0x3888, 0x8080, 0x7f7f] {
                        let init = [
                            ("ccfg1", old << 12 | 0x888), ("ccfg2", old << 12 | 0x888), ("ctbl", 0x8080), ("est", flags),
                            ("gateHistory", if old & 1 != 0 || flags & 0x3000 != 0 { 0xffff } else { 0 }),
                            ("sp", 0x500), ("r1", 0x400), ("a3l", 7),
                        ];
                        let data = [(0x501, u64::from(word)), (0x400, 0x5678)];
                        let run = |writer| {
                            let mut code = apart(writer, distance, reader);
                            code.extend([NOP; 2]);
                            let m = Machine::new(&code, &init, &data).run(code.len());
                            (["ccfg1", "ccfg2", "ctbl", "est", "r1", "a3l", "sp"].map(|name| m.get(name)), m.word(0x500))
                        };
                        assert_eq!(run(full(STORE_LITERAL, place, 0, word)), run(full(MOVE, place, FIXED, 0x501)),
                            "place {place:x} = {word:x}, reader {reader:x?} at +{distance}, mode {old}, est {flags:x}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_literal_mode_and_table_decide_later_results_and_steps() {
    // Results obey the new word in the next issue, a pointer step in the fifth.
    // For a literal the fifth is inferred from the measured load and pop.
    for channel in 0..2usize {
        let (name, place) = [("ccfg1", 0xc2), ("ccfg2", 0xc3)][channel];
        let guarded = on_side(channel, 0x31a4e3); // ifexe a3l = *r1++
        for distance in 1..=7 {
            let stops_step = distance >= 5;
            // Static false to full, with CE clear: the word stays, the step stops later.
            let init = [("ccfg1", 0x3000), ("ccfg2", 0x3000), ("gateHistory", 0xffff), ("r1", 0x400), ("a3l", 7)];
            let m = Machine::new(&apart(full(STORE_LITERAL, place, 0, 0x2000), distance, guarded), &init, &[(0x400, 0x5678)]).run(distance + 1);
            assert_eq!((m.get("r1"), m.get("a3l")), (if stops_step { 0x400 } else { 0x401 }, 7), "{name} at +{distance}");
            // A dynamic condition takes its own byte of the new table at once.
            for (table, open) in [(0x00ffu32, channel == 0), (0xff00, channel == 1)] {
                let init = [("ccfg1", 0x1000), ("ccfg2", 0x1000), ("ctbl", if open { 0 } else { 0xffff }), ("gateHistory", 0xffff), ("r1", 0x400), ("a3l", 7)];
                let m = Machine::new(&apart(full(STORE_LITERAL, 0xc4, 0, table), distance, guarded), &init, &[(0x400, 0x5678)]).run(distance + 1);
                assert_eq!((m.get("r1"), m.get("a3l")), (0x401, if open { 0x5678 } else { 7 }), "ctbl = {table:x}, ce{} at +{distance}", channel + 1);
            }
        }
        // The guard of the literal itself asks D1 alone: a false CE in EX does not keep the old word.
        for (early, current) in [(false, false), (false, true), (true, false), (true, true)] {
            for (place, target, kept) in [(0xc2, "ccfg1", 0x1abc), (0xc3, "ccfg2", 0x1abc), (0xc4, "ctbl", 0x9abc), (0xc5, "fftv", 0x1c)] {
                let mut d1 = [!early; 2];
                let mut ex = [!current; 2];
                d1[channel] = early;
                ex[channel] = current;
                let mut init = guarded_state(0x2000, d1, ex).to_vec();
                init.push(("fftv", 3));
                let old = init.iter().rev().find(|(n, _)| *n == target).unwrap().1;
                let m = Machine::new(&[gated(full(STORE_LITERAL, place, 0, 0x9abc), channel as u32)], &init, &[]).run(1);
                assert_eq!(m.get(target), if early { kept } else { old }, "ifexe(ce{}) {target}, D1 {early}, EX {current}", channel + 1);
            }
        }
    }
    // Neighbours keep their own words, and the last of two writes stays.
    let code = [full(STORE_LITERAL, 0xc4, 0, 0x35a6), full(STORE_LITERAL, 0xc5, 0, 0xffff), full(STORE_LITERAL, 0xc2, 0, 0x1046),
        full(STORE_LITERAL, 0xc3, 0, 0x1157), full(STORE_LITERAL, 0xc4, 0, 0xc91e), NOP];
    let m = Machine::new(&code, &[("sp", 0x500)], &[]).run(6);
    assert_eq!(["ctbl", "fftv", "ccfg1", "ccfg2"].map(|name| m.get(name)), [0xc91e, 0x1f, 0x1046, 0x1157]);
    // A pop behind a literal wins, and one in front of it loses, in either half of its pair.
    for side in 0..2 {
        for (literal_first, value) in [(true, 0x1234), (false, 0x35a6)] {
            let literal = full(STORE_LITERAL, 0xc4, 0, 0x35a6);
            let pop = on_side(side, POP_CTBL);
            let code = if literal_first { [literal, pop] } else { [pop, literal] };
            assert_eq!(Machine::new(&code, &[("sp", 0x500)], &[(0x501, 0x1234)]).run(2).get("ctbl"), value, "side {side}");
        }
    }
}

#[test]
fn a_table_load_does_not_select_ffts_or_the_snapshot_marker() {
    // Mode zero asks about both snapshots. The old decision stays in
    // flight for four clocks. Only the table changes on the fifth.
    for load in [[POP_CTBL, NOP[1]], full(MOVE, 0xc4, FIXED, 0x501)] {
        for channel in 0..2 {
            for distance in 3..=6 {
                let mut code = vec![NOP];
                code.extend(apart(load, distance, on_side(channel, 0x31a4e3))); // ifexe a3l = *r1++
                let program = Machine::program(&code);
                for (old, table, passes) in [(0xffff, 0xaaaa, false), (0, 0x5555, true)] {
                    let init = [
                        ("ccfg1", 14), ("ccfg2", 15), ("ctbl", old), ("est", 0x4000 | (old & 0x3000)),
                        ("gateHistory", old), ("sp", 0x500), ("r1", 0x400), ("a3l", 7),
                    ];
                    let m = Machine::for_program(&program, &init, &[(0x501, table), (0x400, 0x1234)]).run(code.len());
                    let step = if distance < 5 { !passes } else { passes };
                    assert_eq!((m.get("r1"), m.get("a3l")), (0x400 + u64::from(step), if step && passes { 0x1234 } else { 7 }),
                        "{load:x?}, channel {channel}, +{distance}, table {table:x}");
                }
            }
        }
    }
}

#[test]
fn a_popped_table_reopens_only_conditions_that_are_looked_up() {
    let load = 0x31a4e3; // ifexe a3l = *r1++
    for channel in 0..2 {
        for mode in 0..4u64 {
            for (old, new) in [(0, 0xffff), (0xffff, 0)] {
                for distance in 1..=6 {
                    let init = [
                        ("ccfg1", mode << 12), ("ccfg2", mode << 12), ("ctbl", old), ("est", old & 0x3000),
                        ("gateHistory", if mode & 1 != 0 { 0xffff } else { old }), ("sp", 0x500), ("r1", 0x400), ("a3l", 7),
                    ];
                    let code = apart([POP_CTBL, NOP[1]], distance, on_side(channel, load));
                    let m = Machine::new(&code, &init, &[(0x501, new), (0x400, 0x1234)]).run(distance + 1);
                    let early = mode & 1 != 0 || (if mode == 0 && distance >= 5 { new } else { old }) != 0;
                    let current = (if mode < 2 { new } else { old }) != 0;
                    let seen = (m.get("r1"), m.get("a3l"));
                    assert_eq!(seen, (0x400 + u64::from(early), if early && current { 0x1234 } else { 7 }), "mode {mode}, {old:x}, at {distance}");
                }
            }
        }
    }
    // The empty clocks behind a slot age the popped mode: full, with ce1 clear.
    for (issue, step) in [(5, 1), (6, 0)] {
        let mut code = [NOP; 8];
        code[0] = [0x2b0042, NOP[1]]; // goto {1}
        code[1] = [POP_CCFG1, NOP[1]];
        code[issue] = [load, NOP[1]];
        let init = [("ccfg1", 0x3000), ("est", 0), ("gateHistory", 0xffff), ("sp", 0x500), ("r1", 0x400)];
        let m = Machine::new(&code, &init, &[(0x501, 0x2000)]).run(issue - 2);
        assert_eq!(m.get("r1"), 0x400 + step, "issue {issue}");
    }
}

#[test]
fn mode_zero_reads_the_flags_across_empty_transfer_clocks() {
    // The final slot leaves two empty clocks or just one. With one,
    // the first issue at the target must carry the lookup out of the gap.
    for (slot, branch) in [(1, 0x2b0042), (2, 0x2b0044)] {
        for (side, config, pop) in [(0, "ccfg1", POP_CCFG1), (1, "ccfg2", POP_CCFG2)] {
            for issue in 4..=9 {
                let mut code = [NOP; 10];
                code[0] = [branch, NOP[1]];
                code[issue] = on_side(side, 0x31a4e3); // ifexe a3l = *r1++
                let run = |code: &[[u32; 2]], init: &[(&str, u64)]| {
                    let m = Machine::new(code, init, &[(0x501, 0), (0x400, 0x1234)]).run(issue - 2);
                    (m.get("r1"), m.get("a3l"))
                };
                // Static false still steps. The popped table test is always true.
                code[slot] = [pop, NOP[1]];
                let init = [(config, 0x3000), ("ctbl", 0xffff), ("est", 0), ("gateHistory", 0xffff), ("sp", 0x500), ("r1", 0x400)];
                assert_eq!(run(&code, &init), (0x401, 0x1234), "ce{} pop in slot {slot} at {issue}", side + 1);
                // Keep mode zero throughout. The slot sets Z1 or M1, six clocks from D1.
                code[slot] = [0x31aa02, NOP[1]]; // a0l = a1l
                let expected = if issue >= slot + 6 { (0x401, 0x1234) } else { (0x400, 9) };
                for (selector, input) in [(0x888, 0), (0x666, 0x8000)] {
                    let init = [(config, selector), ("ctbl", 0x8080), ("est", 0), ("gateHistory", 0), ("a1l", input), ("r1", 0x400), ("a3l", 9)];
                    assert_eq!(run(&code, &init), expected, "ce{} selector {selector:x} in slot {slot} at {issue}", side + 1);
                }
            }
        }
    }
}

#[test]
fn a_popped_condition_beside_a_word_that_asks_for_it_has_no_effects() {
    let guarded = 0x31aa47; // ifexe a2l = a3l
    for (issue, runs) in [
        ([POP_CCFG1, guarded], true), ([guarded, POP_CCFG2], true),
        ([POP_CCFG2, guarded], false), ([guarded, POP_CCFG1], false),
        ([POP_CTBL, guarded], false), ([guarded, POP_CTBL], false),
        ([POP_CCFG1, 0x281000], false),           // if (ce1) goto
        ([0x281000, POP_CCFG2], false),
        ([POP_CCFG2, 0x280001], true),            // if (c1) goto {1}: the low bit is no guard
        ([POP_CCFG1, 0x302c10], false),           // trace(ce1)
        ([POP_CCFG1, 0x302c11], false),           // ifexe(ce2) trace(ce1)
        ([0x302c51, POP_CCFG2], false),           // ifexe(ce1) trace(ce2)
        ([0x302c50, POP_CTBL], false),            // trace(ce2)
        ([POP_CCFG1, 0x302c00], true),            // trace(c1)
        ([POP_CCFG1, 0x302744], false),           // two uses of the stack
        ([POP_CCFG1 | 1, NOP[1]], false),
        ([0x302745, NOP[1]], false),
    ] {
        let mut m = Machine::new(&[issue, NOP, NOP], &[], &[]);
        let result = m.enter(0);
        assert_eq!(result.is_ok(), runs, "{issue:x?}: {result:?}");
        assert!(runs || matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    // The other channel obeys its own, unchanged condition.
    let init = [("ccfg1", 0x3000), ("ccfg2", 0x3000), ("est", 0x2000), ("gateHistory", 0xffff), ("a3l", 9), ("sp", 0x400)];
    let m = Machine::new(&[[POP_CCFG1, guarded]], &init, &[(0x401, 0x1000)]).run(1);
    assert_eq!((m.get("a2l"), m.get("ccfg1")), (9, 0x1000));
}

#[test]
fn a_popped_condition_reaches_the_step_of_a_move_or_half_sum_at_six() {
    for (old, new) in [(0x2000, 0), (0, 0x2000)] {
        let init = [
            ("sp", 0x400), ("a0", 5), ("r1", 0x500), ("est", old), ("ccfg2", 0x2000),
            ("gateHistory", if old != 0 { 0xffff } else { 0 }),
        ];
        for (op, result) in [(0x31a422, 26), (half_pointer(ADDL, 0, 2, 1), 31)] {
            for distance in [5, 6] {
                let mut issues = [NOP; 7];
                issues[0] = [0x302642, NOP[1]];
                issues[distance] = [NOP[0], op | 1];
                let m = Machine::new(&issues, &init, &[(0x401, new), (0x500, 26)]).run(distance + 1);
                let step = (if distance == 6 { new } else { old }) != 0;
                assert_eq!(m.get("r1"), 0x500 + u64::from(step), "{op:x} at +{distance}");
                assert_eq!(m.get("a0"), if step && new != 0 { result } else { 5 }, "{op:x} at +{distance}");
            }
        }
    }
}

#[test]
fn a_guarded_narrow_limit_steps_by_the_early_condition_and_writes_by_both() {
    for (side, op, kind) in (0..2).flat_map(|side| {
        [(limit_round as fn(u32, u32, u32) -> u32), limit_lim].into_iter().flat_map(move |op| {
            [LIMIT_WORD, LIMIT_LONG, LIMIT_HALF, LIMIT_ACC].map(|kind| (side, op, kind))
        })
    }) {
        // The place is a1, a1l or *(r1+=rn1).
        let place = if kind < LIMIT_HALF { 9 } else { 1 };
        let word = op(kind, place, 0) | 1;
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let est = current << (12 + side) | 0x6db;
            let init = [
                ("a0", 0x0100001234), ("a1", 0x1122334455), ("r1", 0x300), ("rn1", 5), ("ecfg", 0), ("est", est),
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", early << (6 + side)),
            ];
            let data = [(0x300, 0x55), (0x301, 0x66)];
            let m = Machine::new(&[on_side(side as usize, word), NOP, NOP], &init, &data).run(3);
            let open = early & current == 1;
            let text = format!("{word:x} side {side} early {early} current {current}");
            assert_eq!(m.get("r1"), 0x300 + if kind < LIMIT_HALF { 5 * early } else { 0 }, "{text}");
            let lim = word >> 10 & 1 == 1;
            let (high, low) = if lim { (0x7fff, 0xffff) } else { (0, 0) };
            let flags = if lim || kind != LIMIT_ACC { 0x24 } else { 0x20 };
            let wide = if lim { 0x007fffffff } else { 0x0100000000 };
            let (acc, words) = match kind {
                _ if !open => (0x1122334455, [0x55, 0x66]),
                LIMIT_WORD => (0x1122334455, [high, 0x66]),
                LIMIT_LONG => (0x1122334455, [low, high]),
                LIMIT_HALF => (0x1122330000 | high, [0x55, 0x66]),
                _ => (wide, [0x55, 0x66]),
            };
            assert_eq!((m.get("a1"), [m.word(0x300), m.word(0x301)]), (acc, words), "{text}");
            // L was clear. The other side keeps its flags.
            let kept = est & !(0x3b << (6 * side));
            assert_eq!(m.get("est"), if open { kept | flags << (6 * side) } else { est }, "{text}");
        }
    }
}

#[test]
fn a_full_mode_reaches_the_step_of_a_narrow_limit_after_five_issues() {
    // CE1 has just become false: the pointer steps for four more issues, the store stops at once.
    for distance in 1..=6 {
        let mut code = vec![NOP; 9];
        code[distance - 1] = [limit_round(LIMIT_LONG, 9, 0) | 1, NOP[1]];
        let init = [
            ("a0", 0x70000), ("r1", 0x300), ("rn1", 5), ("est", 0), ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("gateHistory", 0xffff),
        ];
        let m = Machine::new(&code, &init, &[(0x300, 0x55), (0x301, 0x66)]).run(8);
        assert_eq!(m.get("r1"), if distance < 5 { 0x305 } else { 0x300 }, "+{distance}");
        assert_eq!((m.word(0x300), m.word(0x301), m.get("est")), (0x55, 0x66, 0));
    }
}

#[test]
fn a_suppressed_limit_leaves_the_other_side_alone() {
    let start = |gates: u64| {
        [
            ("a0", 0x70000), ("a1", 0x90000), ("a2", 0x1122334455), ("r1", 0x300), ("r5", 0x400), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
            ("gateHistory", gates << 6), ("est", gates << 12),
        ]
    };
    // Both sides guarded: each has its own condition.
    let pair = [limit_round(LIMIT_WORD, 1, 0) | 1, limit_lim(LIMIT_WORD, 5, 1) | 1];
    for gates in 0..4 {
        let m = Machine::new(&[pair, NOP, NOP], &start(gates), &[(0x300, 0x55), (0x400, 0x66)]).run(3);
        let want = (if gates & 1 != 0 { 7 } else { 0x55 }, if gates & 2 != 0 { 9 } else { 0x66 });
        assert_eq!((m.word(0x300), m.word(0x400)), want, "{gates}");
    }
    // The right result replaces the left one in a2 only if its condition holds.
    for (gates, value) in [(1, 0x70000), (3, 0x90000)] {
        let m = Machine::new(&[[limit_round(LIMIT_ACC, 2, 0), limit_lim(LIMIT_ACC, 2, 1) | 1]], &start(gates), &[]).run(1);
        assert_eq!(m.get("a2"), value);
    }
    let one = |place: u32| limit_round(LIMIT_WORD, place, 0) | 1;
    for pair in [
        [limit_round(LIMIT_ACC, 2, 0) | 1, limit_lim(LIMIT_ACC, 2, 1)],
        [limit_round(LIMIT_HALF, 2, 0) | 1, limit_lim(LIMIT_HALF, 2, 1)],
        [one(9), 0x310206],                    // r1 = 3
        [limit_round(LIMIT_LONG, 9, 0) | 1, 0x31a402], // a long and *r1
        [limit_round(LIMIT_LONG, 1, 0) | 1, limit_lim(LIMIT_WORD, 5, 0) | 1],
    ] {
        let result = Machine::new(&[pair, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn a_long_in_data_rounds_into_data_and_steps_both_pointers() {
    // *(r1+5) = round(*(long*)(r5+3)), as an assembler places the operands.
    assert_eq!(full(ROUND, DISPLACED + 1, LONG + DISPLACED + 5, 0x0305), [0xa50305, 0xc2c085]);
    let words = [
        (0x400, 0x8000), (0x401, 0x0012), (0x403, 0x9000), (0x404, 0x7fff), (0x405, 0x0001), (0x406, 0xffff), (0xffff, 0xc000), (0, 0x0021),
    ];
    let init = [("r1", 0x300), ("rn1", 0xfffe), ("r5", 0x400), ("rn5", 5), ("ecfg", 0)];
    for (place, source, low, at, high, r1, r5) in [
        (PLAIN + 1, INCREMENT + 5, 0, 0x300, 0x0013, 0x300, 0x402),
        (INCREMENT + 1, DECREMENT + 5, 0, 0x300, 0x0013, 0, 0x3fe),
        (STEP_INDEX + 1, STEP_INDEX + 5, 0, 0x300, 0x0013, 0x2fe, 0x405),
        (DISPLACED + 1, DISPLACED + 5, 0x03ff, 0x2ff, 0x8000, 0x300, 0x400),
        (STEP_BY + 1, STEP_BY + 5, 0x0302, 0x300, 0x0013, 0x302, 0x403),
        (INDEXED + 1, INDEXED + 5, 0, 0x2fe, 0xffff, 0x300, 0x400),
        (DECREMENT + 1, FIXED, 0xffff, 0x300, 0x0022, 0, 0x400),
        (FIXED, INCREMENT + 1, 0x500, 0x500, 0x0013, 0x402, 0x400),
    ] {
        for long in [0, LONG] {
            let mut init = init;
            if place == FIXED {
                init[0].1 = 0x400;
            }
            let unit = 1 + u64::from(long != 0);
            let r1 = match place & 0x38 { INCREMENT => 0x300 + unit, DECREMENT => 0x300 - unit, _ => r1 };
            let issue = full(ROUND, long + place, LONG + source, low);
            let mut m = Machine::new(&[issue, NOP, NOP], &init, &words).run(2);
            assert_eq!((m.get("r1"), m.get("r5"), m.word(at)), (r1, r5, 0), "{issue:x?}");
            m.cpu.execute_instruction().unwrap();
            assert_eq!((m.word(at), m.word(at + 1)), if long != 0 { (0, high) } else { (high, 0) }, "{issue:x?}");
        }
    }
    // A store limits by S, or halves by SR1 behind a wider unit.
    for (mode, value, high, flags) in [
        (0, 0x7fff_9000, 0x8000, 0x24), (4, 0x7fff_9000, 0x7fff, 0x24), (8, 0x7fff_9000, 0x7fff, 0x24), (0x20, 0x7fff_0001, 0x4000, 0x24),
        (2, 0x0002_8000, 2, 0), (0, 0xffff_8000, 0, 9), (0x10, 0x4000_0000, 0x4000, 0x4000),
    ] {
        let init = [("r1", 0x300), ("r5", 0x400), ("ecfg", mode), ("fftv", 3)];
        let m = Machine::new(&[full(ROUND, LONG + 1, LONG + 5, 0), NOP, NOP], &init, &[(0x400, value & 0xffff), (0x401, value >> 16), (0x300, 0x55)]).run(3);
        assert_eq!((m.word(0x300), m.word(0x301), m.get("est")), (0, high, flags), "{mode:x} {value:x}");
    }
}

#[test]
fn a_guarded_copy_reads_old_words_and_steps_only_with_its_early_condition() {
    let copy = full(ROUND, INCREMENT + 1, LONG + INCREMENT + 5, 0);
    for channel in 0..2 {
        let issue = [copy[0] & 0x3fffff | (channel as u32) << 22, copy[1]];
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            let est = current << (12 + channel) | 0x1b;
            let init = [
                ("r1", 0x300), ("r5", 0x400), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", early << (6 + channel)), ("est", est),
            ];
            let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x400, 0), (0x401, 7), (0x300, 0x55)]).run(3);
            assert_eq!((m.get("r1"), m.get("r5")), (0x300 + early, 0x400 + 2 * early));
            let open = early & current == 1;
            assert_eq!((m.word(0x300), m.get("est")), if open { (7, current << (12 + channel)) } else { (0x55, est) });
        }
    }
    // *0x401 = 9 reaches the copy after two issues.
    for (distance, word) in [(1, 7), (2, 9)] {
        let mut code = [full(MOVE, FIXED, LOW + 2, 0x401), NOP, NOP, NOP, NOP];
        code[distance] = full(ROUND, PLAIN + 1, LONG + PLAIN + 5, 0);
        let m = Machine::new(&code, &[("r1", 0x300), ("r5", 0x400), ("a2l", 9)], &[(0x400, 0), (0x401, 7)]).run(5);
        assert_eq!(m.word(0x300), word, "+{distance}");
    }
    for issue in [
        full(ROUND, PLAIN + 1, LONG + PLAIN + 1, 0), // three address units of one bank
        full(ROUND, LONG + 1, LONG + 2, 0),
        full(ROUND, FIXED, LONG + FIXED, 0x400),
        full(ROUND, DISPLACED + 1, LONG + FIXED, 0x400),
        full(ROUND, PLAIN + 1, PLAIN + 5, 0),
        full(LIM, PLAIN + 1, LONG + 5, 0),
    ] {
        let result = Machine::new(&[issue, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

const LIM8: u32 = 0xc3a000;

#[test]
fn byte_limits_keep_each_half_apart_and_ignore_the_store_modes() {
    // *(long*)r1++ = lim8(a2), as an assembler places the operands.
    assert_eq!(full(LIM8, LONG + INCREMENT + 1, ACC + 2, 0), [0x8a0000, 0xc3a146]);
    for (value, high, low, limited) in [
        (0, 0, 0, 0),
        (5, 0, 5, 0),
        (0x00ff_00ff, 0xff, 0xff, 0),
        (0x0100_0100, 0xff, 0xff, 4),
        (0x7fff_ffff, 0xff, 0, 4),
        (0xff80000000, 0, 0, 4),
        (0x0100000000, 0, 0, 0), // the guard byte does not count
        (0xff7fff8000, 0xff, 0, 4),
        (0x0000007fff, 0, 0xff, 4),
    ] {
        for mode in 0..64 {
            let init = [("a2", value), ("r1", 0xffff), ("ecfg", mode), ("fftv", 0), ("est", 0x3b)];
            let m = Machine::new(&[full(LIM8, LONG + INCREMENT + 1, ACC + 2, 0), NOP, NOP], &init, &[]).run(3);
            assert_eq!((m.word(0xffff), m.word(0), m.get("r1"), m.get("a2")), (low, high, 1, value), "{value:x} {mode:x}");
            assert_eq!(m.get("est"), 0x3b | limited);
        }
    }
    // A word fills the low half. The other bank can step beside the long.
    let init = [("r1", 0x300), ("r6", 0x8500), ("rn6", 3), ("a3", 0x1234_ffff), ("r7", 0x45), ("ecfg", 0)];
    let data = [(0x8500, 0x0f8f), (0x8503, 0x12), (0x305, 0x77)];
    for (source, low, r6) in [
        (PLAIN + 6, 0xff, 0x8500), (INCREMENT + 6, 0xff, 0x8501), (STEP_INDEX + 6, 0xff, 0x8503), (INDEXED + 6, 0x12, 0x8500),
        (LOW + 3, 0, 0x8500), (HIGH + 3, 0xff, 0x8500), (R + 7, 0x45, 0x8500),
    ] {
        let m = Machine::new(&[full(LIM8, LONG + DISPLACED + 1, source, 4), NOP, NOP], &init, &data).run(3);
        assert_eq!((m.word(0x304), m.word(0x305), m.get("r6")), (low, 0, r6), "{source:x}");
        assert_eq!(m.get("est"), if low == 0x12 || low == 0x45 { 0 } else { 4 });
    }
    let [low, high] = full(LIM8, LONG + INCREMENT + 1, INCREMENT + 6, 0);
    for (early, current) in [(0, 1), (1, 0), (1, 1)] {
        let mut gated = init.to_vec();
        gated.extend([("ccfg1", 0x2000), ("gateHistory", early << 6), ("est", current << 12)]);
        let m = Machine::new(&[[low & 0x3fffff, high], NOP, NOP], &gated, &[(0x8500, 0x0f8f), (0x300, 0x55)]).run(3);
        assert_eq!((m.get("r1"), m.get("r6")), (0x300 + 2 * early, 0x8500 + early));
        assert_eq!((m.word(0x300), m.get("est") & 4), if early & current == 1 { (0xff, 4) } else { (0x55, 0) });
    }
    for issue in [
        full(LIM8, ACC, ACC + 1, 0),
        full(LIM8, PLAIN + 1, ACC + 1, 0),
        full(LIM8, LONG + 1, LONG + 5, 0),
        full(LIM8, LONG + 1, PLAIN + 2, 0), // three address units of one bank
        full(LIM8, LONG + 1, FIXED, 0x300),
        full(LIM8, LONG + 1, ACC + 6, 0),
        full(LIM8, LONG + 1, 0x8f, 3),
        full(LIM8 | 1 << 10, LONG + 1, ACC, 0),
        full(LIM, ACC + 1, INCREMENT + 4, 0),
        full(ROUND, LONG + STEP_BY + 1, R + 2, 0xee),
    ] {
        let result = Machine::new(&[issue, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

#[test]
fn the_fft_test_belongs_to_the_store_issue_not_its_writeback() {
    // *r4 = a1l on the right; *r1 = (unsigned)r4 << a4h on the left.
    // The top six bits are 20. Equality with the threshold is not enough.
    for (store, r4) in [([NOP[0], 0x315082], 0x300), ([0x3b0498, NOP[1]], 0x5001)] {
        for (old, new) in [(19, 20), (20, 19)] {
            let init = [
                ("a1l", 0x5001), ("a4h", 0), ("r4", r4), ("r1", 0x300), ("sp", 0x400),
                ("ecfg", 0x10), ("fftv", old),
            ];
            for change in [full(STORE_LITERAL, 0xc5, 0, new as u32), [0x850000, 0xcb0003]] {
                for (pair, threshold) in [([change, store], new), ([store, change], old)] {
                    let code = [pair[0], pair[1], NOP, NOP];
                    let m = Machine::new(&code, &init, &[(0x300, 1), (0x401, 0x8000 | new)]).run(4);
                    assert_eq!((m.word(0x300), m.get("fftv")), (0x5001, new));
                    assert_eq!(m.get("est") & 0x4000 != 0, threshold < 20, "{pair:x?}");
                }
            }
        }
    }
}

const MINBTR: u32 = 0;
const MINUBTR: u32 = 1;
const MIN: u32 = 4;
const MINU: u32 = 5;
const MAXBTR: u32 = 8;
const MAXUBTR: u32 = 9;
const MAX: u32 = 12;
const MAXU: u32 = 13;

fn choose(op: u32, operands: u32) -> u32 {
    0x220000 | op << 13 | operands
}
/// Halves 0-5 are the low and 8-13 the high ones, words 0-15 r and rn, 16-31 the halves with ff.
fn choose_words(op: u32, half: u32, word: u32) -> u32 {
    choose(op, 0x800 | half << 6 | word << 1)
}
fn choose_accs(op: u32, first: u32, second: u32) -> u32 {
    choose(op, 0xf80 | first << 4 | second << 1)
}

#[test]
fn a_choice_keeps_its_first_operand_on_a_tie_and_flags_the_difference() {
    assert_eq!(choose_words(MAX, 3, 18), 0x2388e4); // max(a3l,a2l)
    // The flags are those of second - first: C 1, V 2, L 4, Z 8, M 16, E 32.
    for (first, second, signed, unsigned) in [
        (5, 5, (5, 5, 8), (5, 5, 9)),
        (5, 4, (4, 5, 16), (4, 5, 0)),
        (4, 5, (4, 5, 0), (4, 5, 1)),
        (0x8000, 0x7fff, (0x8000, 0x7fff, 0), (0x7fff, 0x8000, 0)),
        (0x7fff, 0x8000, (0x8000, 0x7fff, 16), (0x7fff, 0x8000, 1)),
    ] {
        for (op, value, flags, kept) in [
            (MIN, signed.0, signed.2, 0x25), (MAX, signed.1, signed.2, 0x25),
            (MINU, unsigned.0, unsigned.2, 0x36), (MAXU, unsigned.1, unsigned.2, 0x36),
        ] {
            let word = choose_words(op, 3, 18);
            for (side, issue) in [[word, NOP[1]], [NOP[0], word]].into_iter().enumerate() {
                let init = [("a3", 0x7711110000 | first), ("a2l", second), ("est", 0xfff), ("btr1", 7), ("btr2", 7), ("ecfg", 12)];
                let m = Machine::new(&[issue], &init, &[]).run(1);
                assert_eq!(m.get("a3"), 0x7711110000 | value, "{op} {first:x} {second:x}");
                let shift = 6 * side;
                assert_eq!(m.get("est"), 0xfff & !(0x3f << shift) | (kept | flags) << shift, "{op} {first:x} {second:x}");
                assert_eq!((m.get("btr1"), m.get("btr2")), (7, 7));
            }
        }
    }
}

#[test]
fn a_choice_shifts_one_decision_into_the_history_of_its_side() {
    // The bit is one only if the second operand replaced the first.
    for (op, decisions) in [(MINBTR, [0, 1, 0, 0]), (MINUBTR, [0, 1, 0, 1]), (MAXBTR, [1, 0, 0, 1]), (MAXUBTR, [1, 0, 0, 0])] {
        for ((first, second), bit) in [(4, 5), (5, 4), (5, 5), (0x8000, 0x7fff)].into_iter().zip(decisions) {
            let init = [("a0l", first), ("a1l", second), ("a2l", first), ("a3l", second), ("btr1", 0x8001), ("btr2", 0x4002)];
            let issue = [choose_words(op, 0, 17), choose_words(op, 2, 19)];
            let m = Machine::new(&[issue], &init, &[]).run(1);
            assert_eq!((m.get("btr1"), m.get("btr2")), (2 | bit, 0x8004 | bit), "{op} {first:x} {second:x}");
            let chosen = if bit == 1 { second } else { first };
            assert_eq!((m.get("a0l"), m.get("a2l")), (chosen, chosen));
        }
    }
    // Two in a row append to the history, and the second compares the first's result.
    let word = choose_words(MAXBTR, 0, 17);
    let code = [[word, NOP[1]], [choose_words(MAXBTR, 0, 18), NOP[1]], [word, NOP[1]]];
    let m = Machine::new(&code, &[("a0l", 1), ("a1l", 5), ("a2l", 9), ("btr1", 0)], &[]).run(3);
    assert_eq!((m.get("a0l"), m.get("btr1")), (9, 6));
}

#[test]
fn a_choice_follows_any_arithmetic_on_the_left() {
    let init = [("a0l", 3), ("a1l", 5), ("a3", 0), ("a4", 7), ("a5", 9)];
    // The left side computes a3 = a4 + a5, a4 - a5, a4 & a5 and a4 ^ a5.
    for (left, value) in [(0x130dca, 16), (0x030dca, 0xfffffffffe), (0x630dca, 1), (0x6f0dca, 14)] {
        let m = Machine::new(&[[left, choose_words(MAX, 0, 17)]], &init, &[]).run(1);
        assert_eq!((m.get("a3"), m.get("a0l")), (value, 5), "{left:x}");
    }
}

#[test]
fn both_choices_sample_before_either_writes() {
    // max(a0l,a1l) || min(a1l,a0l) sorts the pair.
    let sort = [choose_words(MAX, 0, 17), choose_words(MIN, 1, 16)];
    for (a, b) in [(1, 2), (2, 1), (0x8000, 1), (3, 3)] {
        let m = Machine::new(&[sort], &[("a0l", a), ("a1l", b)], &[]).run(1);
        let (low, high) = if (a as u16 as i16) < (b as u16 as i16) { (a, b) } else { (b, a) };
        assert_eq!((m.get("a0l"), m.get("a1l")), (high, low));
    }
}

#[test]
fn a_wide_choice_compares_and_copies_the_guard_bits() {
    for (op, first, second, value, flags) in [
        (MIN, 0x0080000000, 0xff00000000, 0xff00000000, 16),
        (MAX, 0x0080000000, 0xff00000000, 0x0080000000, 16),
        (MINU, 0x0080000000, 0xff00000000, 0x0080000000, 1),
        (MAXU, 0x0080000000, 0xff00000000, 0xff00000000, 1),
        // The difference leaves 40 bits. The choice does not.
        (MIN, 0x8000000000, 0x7fffffffff, 0x8000000000, 2 | 4 | 16),
        (MAX, 0x8000000000, 0x7fffffffff, 0x7fffffffff, 2 | 4 | 16),
    ] {
        for (mode, sticky) in [(0, 4), (4, 0), (8, 0), (0x28, 4)] {
            let init = [("a0", first), ("a4", second), ("ecfg", mode)];
            let m = Machine::new(&[[NOP[0], choose_accs(op, 0, 4)]], &init, &[]).run(1);
            assert_eq!((m.get("a0"), m.get("a4")), (value, second), "{op}");
            assert_eq!(m.get("est"), (flags & !4 | flags & sticky) << 6, "{op} {mode}");
        }
    }
    let m = Machine::new(&[[choose_accs(MAXBTR, 5, 5), NOP[1]]], &[("a5", 0x8123456789), ("btr1", 1)], &[]).run(1);
    assert_eq!((m.get("a5"), m.get("btr1"), m.get("est")), (0x8123456789, 2, 8));
}

#[test]
fn a_choice_reads_a_loaded_pointer_three_issues_later() {
    for distance in 1..=3 {
        for word in [[choose_words(MAX, 0, 1), NOP[1]], [NOP[0], choose_words(MAX, 0, 1)]] {
            let mut code = vec![full(MOVE, R + 1, FIXED, 0x245)];
            code.resize(distance, NOP);
            code.push(word);
            let m = Machine::new(&code, &[("a0l", 4), ("r1", 5)], &[(0x245, 7)]).run(code.len());
            assert_eq!(m.get("a0l"), if distance < 3 { 5 } else { 7 });
        }
    }
    // A step in the last issue is new at once. Both sides on one data port read zero.
    let m = Machine::new(&[[0x2c9040, NOP[1]], [choose_words(MIN, 0, 1), choose_words(MAX, 1, 9)]],
        &[("a0l", 4), ("a1l", 0xfffe), ("r0", 9), ("r1", 9), ("rn1", 9)], &[]).run(2);
    assert_eq!((m.get("a0l"), m.get("a1l")), (0, 0));
}

#[test]
fn a_choice_with_a_word_steps_once_and_keeps_both_addresses_apart() {
    let read = |op, half: u32, mode: u32, pointer: u32| choose(op, 0x1800 | half << 6 | mode << 4 | pointer << 1);
    let indexed = |op, half: u32, pointer: u32| choose(op, 0xe00 | half << 4 | pointer << 1);
    let words = [(0x400, 6), (0x401, 0xfffe), (0x403, 9)];
    let init = [("r1", 0x400), ("rn1", 3), ("a0", 0x1100050005), ("a2h", 7)];
    for (mode, next) in [(0, 0x400), (1, 0x403), (2, 0x401), (3, 0x3ff)] {
        // The word wins on the left, the half on the right.
        let m = Machine::new(&[[read(MAX, 8, mode, 1), NOP[1]]], &init, &words).run(1);
        assert_eq!((m.get("a0"), m.get("r1"), m.get("est")), (0x1100060005, next, 0));
        let m = Machine::new(&[[NOP[0], read(MAXBTR, 10, mode, 1)]], &[("btr2", 0), init[0], init[1], init[3]], &words).run(1);
        assert_eq!((m.get("a2h"), m.get("r1"), m.get("btr2"), m.get("est")), (7, next, 0, 16 << 6));
    }
    // max(a0l,*r1++) || min(a2h,*r1++): the second access is one word on.
    let m = Machine::new(&[[read(MAX, 0, 2, 1), read(MIN, 10, 2, 1)]], &init, &words).run(1);
    assert_eq!((m.get("a0l"), m.get("a2h"), m.get("r1")), (6, 0xfffe, 0x402));
    let m = Machine::new(&[[indexed(MAXU, 0, 1), indexed(MINU, 10, 1)]], &init, &words).run(1);
    assert_eq!((m.get("a0l"), m.get("a2h"), m.get("r1")), (9, 7, 0x400));
}

#[test]
fn choices_without_an_established_result_are_refused() {
    let writes_low = |op| choose_words(op, 0, 17);
    for issue in [
        [choose_words(MAX, 6, 17), NOP[1]],
        [choose_words(MAX, 0, 30), NOP[1]], // the other side's operands
        [choose_words(MAX, 0, 31), NOP[1]],
        [choose_accs(MAX, 6, 0), NOP[1]],
        [choose_accs(MAX, 0, 6), NOP[1]],
        [choose_words(2, 0, 17), NOP[1]],
        [choose_words(3, 0, 17), NOP[1]], // the address form needs a word in memory
        [choose_words(6, 0, 17), NOP[1]],
        // An unsigned word on the right, and bits above it that the left side enables.
        [choose_accs(MAX, 0, 1), writes_low(MAXU)],
        [choose_words(MAX, 8, 17), writes_low(MINU)],
    ] {
        let result = Machine::new(&[issue, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    // The signed word supplies its sign, as for the other arithmetic.
    let init = [("a0", 0x1122334455), ("a1l", 0x8000), ("a1h", 0)];
    let m = Machine::new(&[[choose_words(MAX, 8, 25), writes_low(MIN)]], &init, &[]).run(1);
    assert_eq!(m.get("a0"), 0x11ffff8000);
}

// The operations that also keep an address in minmax.
const MINUM: u32 = 3;
const MINM: u32 = 6;
const MAXM: u32 = 14;
const MAXUM: u32 = 15;
const PUSH_MINMAX: [u32; 2] = [0x302734, NOP[1]];

/// half = op(half, source, r) with a bare r, or r+=rn for pointer numbers from 8.
fn keep_half(op: u32, half: u32, source: u32, pointer: u32) -> u32 {
    0x240000 | op << 14 | half << 9 | source << 5 | pointer << 1
}
fn keep_acc(op: u32, acc: u32, source: u32, pointer: u32) -> u32 {
    0x242000 | op << 14 | acc << 8 | source << 5 | pointer << 1
}
fn keep_read(op: u32, half: u32, mode: u32, pointer: u32) -> u32 {
    choose(op, 0x1800 | half << 6 | mode << 4 | pointer << 1)
}

/// *r = op(first, second) with an r+=rn step for places from 8. Halves as above.
fn choice_word(op: u32, place: u32, first: u32, second: u32) -> u32 {
    0x240000 | op << 14 | place << 9 | first << 5 | second << 1
}
fn choice_long(op: u32, place: u32, first: u32, second: u32) -> u32 {
    0x242000 | op << 14 | place << 7 | first << 4 | second << 1
}

#[test]
fn a_stored_choice_flags_the_exchanged_difference_and_keeps_its_last_operand_on_a_tie() {
    assert_eq!((choice_word(MIN, 0, 6, 4), choice_long(MINBTR, 0, 3, 0)), (0x2500c8, 0x242030));
    // The flags are those of first - last. The words need both compares.
    for (first, last, signed, unsigned) in [
        (5, 5, (5, 5, 8), (5, 5, 9)),
        (5, 4, (4, 5, 0), (4, 5, 1)),
        (4, 5, (4, 5, 16), (4, 5, 0)),
        (0x8000, 0x7fff, (0x8000, 0x7fff, 16), (0x7fff, 0x8000, 1)),
        (0x7fff, 0x8000, (0x8000, 0x7fff, 0), (0x7fff, 0x8000, 0)),
    ] {
        for (op, value, flags, kept) in [
            (MIN, signed.0, signed.2, 0x25), (MAX, signed.1, signed.2, 0x25),
            (MINU, unsigned.0, unsigned.2, 0x36), (MAXU, unsigned.1, unsigned.2, 0x36),
        ] {
            // The history takes a one only if the first operand is the better one.
            let taken = u64::from(first != last && value == first);
            for (op, history) in [(op, 7), (op - 4, 14 | taken)] {
                for side in 0..2 {
                    for (word, long) in [(choice_word(op, 1, 6, 12), 0), (choice_long(op, 1, 0, 3), 1)] {
                        let init = [
                            ("ff1", first), ("a4h", last), ("a0", first << 16 | 3), ("a3", last << 16 | 3),
                            ("r1", 0x300), ("est", 0xfff), ("btr1", 7), ("btr2", 7), ("ecfg", 0),
                        ];
                        // Two positive longs: only the words with bit 15 set differ from them.
                        if long == 1 && (first | last) >> 15 == 1 {
                            continue;
                        }
                        let m = Machine::new(&[on_side(side, word), NOP, NOP], &init, &[(0x300, 1), (0x301, 2)]).run(3);
                        let words = if long == 1 { (3, value) } else { (value, 2) };
                        let text = format!("{op} {first:x} {last:x} side {side} long {long}");
                        assert_eq!((m.word(0x300), m.word(0x301)), words, "{text}");
                        assert_eq!(m.get("est"), 0xfff & !(0x3f << (6 * side)) | (kept | flags) << (6 * side), "{text}");
                        let both = if side == 0 { (history, 7) } else { (7, history) };
                        assert_eq!((m.get("btr1"), m.get("btr2")), both, "{text}");
                        assert_eq!((m.get("ff1"), m.get("a4h"), m.get("r1")), (first, last, 0x300));
                    }
                }
            }
        }
    }
}

#[test]
fn a_stored_long_choice_compares_all_forty_bits() {
    for (op, first, last, value, flags) in [
        (MIN, 0x0080000000, 0xff00000000, 0x00000000, 0),
        (MAX, 0x0080000000, 0xff00000000, 0x80000000, 0),
        (MINU, 0x0080000000, 0xff00000000, 0x80000000, 0),
        (MAXU, 0x0080000000, 0xff00000000, 0x00000000, 0),
        // first - last leaves 40 bits: V, and L without a limiting mode.
        (MAX, 0x7fffffffff, 0x8000000000, 0xffffffff, 2 | 4 | 16),
        (MIN, 0x8000000000, 0x7fffffffff, 0x00000000, 2 | 4),
    ] {
        let init = [("a0", first), ("a4", last), ("r5", 0xffff)];
        let m = Machine::new(&[[NOP[0], choice_long(op, 5, 0, 4)], NOP, NOP], &init, &[(0xffff, 9), (0, 9)]).run(3);
        assert_eq!(m.word(0xffff) | m.word(0) << 16, value, "{op}");
        assert_eq!(m.get("est"), flags << 6, "{op}");
    }
}

#[test]
fn a_stored_choice_scales_then_tests_the_fft_threshold_then_saturates() {
    const S: u64 = 8;
    const FFTC: u64 = 0x10;
    const SR1: u64 = 0x20;
    for (op, ecfg, value, fftv, long, l, ffts) in [
        (MAX, 0, 0x0123456789, 0, 0x23456789, 0, 0),
        (MAX, 4, 0x0123456789, 0, 0x23456789, 0, 0), // ALIM leaves a choice alone
        (MAX, S, 0x0123456789, 0, 0x7fffffff, 4, 0),
        (MIN, S, 0xfe00000000, 0, 0x80000000, 4, 0),
        (MIN, S, 0xff80000000, 0, 0x80000000, 0, 0),
        (MAX, S | SR1, 0x0123456789, 0, 0x91a2b3c4, 0, 0),
        (MAXU, S, 0x0123456789, 0, 0x23456789, 0, 0),
        (MINU, SR1, 0x0180000002, 0, 0xc0000001, 0, 0),
        // The top six bits are 20, or 10 behind SR1. Equality is not enough.
        (MAX, FFTC, 0x0050000000, 19, 0x50000000, 0, 1),
        (MAX, FFTC, 0x0050000000, 20, 0x50000000, 0, 0),
        (MAX, FFTC | SR1, 0x0050000000, 9, 0x28000000, 0, 1),
        (MINU, FFTC | SR1, 0x0050000000, 10, 0x28000000, 0, 0),
        // Before S: zero becomes +31, and -32 the same.
        (MAX, FFTC | S, 0x0100000000, 3, 0x7fffffff, 4, 0),
        (MIN, FFTC | S, 0x0080000000, 31, 0x7fffffff, 4, 1),
    ] {
        for side in 0..2 {
            let init = [("a1", value), ("a2", value), ("ecfg", ecfg), ("fftv", fftv), ("r4", 0x100)];
            let m = Machine::new(&[on_side(side, choice_long(op, 4, 1, 2)), NOP, NOP], &init, &[]).run(3);
            let text = format!("{op} {ecfg:x} {value:x} {fftv}");
            assert_eq!(m.word(0x100) | m.word(0x101) << 16, long, "{text}");
            // A tie sets Z, and an unsigned one C.
            let flags = (if op & 1 == 1 { 9 } else { 8 }) | l;
            assert_eq!(m.get("est"), flags << (6 * side) | ffts << 14, "{text}");
        }
    }
    for (op, ecfg, stored) in [(MIN, SR1, 0xc001), (MINU, SR1, 0x4001), (MAX, S, 0x8002), (MAXU, S, 0x8002)] {
        let init = [("a1h", 0x8002), ("a2l", 0x8002), ("ecfg", ecfg), ("r4", 0x100)];
        let m = Machine::new(&[[choice_word(op, 4, 9, 2), NOP[1]], NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x100), m.get("est") & 4), (stored, 0), "{op} {ecfg:x}");
    }
}

#[test]
fn a_stored_choice_steps_through_its_window_and_reaches_a_load_after_two_issues() {
    let load = full(MOVE, LOW + 5, FIXED, 0x305);
    for (word, step) in [(choice_word(MAX, 9, 0, 1), true), (choice_long(MAX, 9, 2, 3), true), (choice_word(MAX, 1, 0, 1), false)] {
        for side in 0..2 {
            for distance in 0..=2 {
                let mut code = vec![on_side(side, word)];
                code.resize(distance + 1, NOP);
                code.extend([load, NOP]);
                let init = [
                    ("a0l", 5), ("a1l", 9), ("a2", 5), ("a3", 9), ("r1", 0x305), ("rn1", 1), ("a5", 0),
                    ("rl0", 0x300), ("rm0", 5), ("pacfg", 8), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", 0x3000),
                ];
                let m = Machine::new(&code, &init, &[(0x305, 7), (0x306, 7)]).run(distance + 2);
                assert_eq!(m.get("a5"), if distance == 0 { 7 } else { 9 }, "{word:x} side {side} +{distance}");
                assert_eq!(m.get("r1"), if step { 0x300 } else { 0x305 }, "{word:x}");
            }
        }
    }
    // A pointer from a load is new in the third issue.
    for distance in 1..=3 {
        let mut code = vec![full(MOVE, R + 1, FIXED, 0x245)];
        code.resize(distance, NOP);
        code.extend([[choice_word(MIN, 1, 0, 1), NOP[1]], NOP, NOP]);
        let m = Machine::new(&code, &[("a0l", 5), ("a1l", 9), ("r1", 0x300)], &[(0x245, 0x310), (0x300, 0), (0x310, 0)]).run(distance + 3);
        assert_eq!((m.word(0x300), m.word(0x310)), if distance < 3 { (5, 0) } else { (0, 5) }, "+{distance}");
    }
    // Two stored words keep their order.
    let init = [("a0l", 5), ("a1l", 9), ("r1", 0x300), ("r4", 0x300)];
    let m = Machine::new(&[[choice_word(MIN, 1, 0, 1), choice_word(MAX, 4, 0, 1)], NOP, NOP], &init, &[]).run(3);
    assert_eq!((m.word(0x300), m.get("est")), (9, 0x410));
}

fn every_narrow_choice() -> Vec<u32> {
    let mut rows = Vec::new();
    for op in [MINBTR, MINUBTR, MIN, MINU, MAXBTR, MAXUBTR, MAX, MAXU] {
        rows.extend([
            choose_words(op, 0, 17), choose_words(op, 8, 2), choose_accs(op, 0, 1),
            choose(op, 0x1800 | 9 << 1), choose(op, 0xe00 | 1 << 1),
            choice_word(op, 9, 0, 1), choice_long(op, 9, 0, 1), choice_word(op, 1, 1, 0), choice_long(op, 1, 1, 0),
        ]);
    }
    for op in [MINBTR, MINUBTR, MIN, MINU, MAXBTR, MAXUBTR, MAX, MAXU] {
        // In place through r1+rn1 or r1+=rn1, with r2+rn2, r2++ or a1l.
        rows.extend([0xf14, 0x1e94, 0xc62, 0x1c64, 0x262, 0x1264].map(|operands| choose(op, operands)));
    }
    for op in [MINUM, MINM, MAXM, MAXUM] {
        rows.extend([
            keep_half(op, 0, 1, 9), keep_acc(op, 0, 1, 9), keep_read(op, 0, 1, 1), choose(op, 0xe00 | 1 << 1),
        ]);
    }
    rows
}

#[test]
fn a_guarded_choice_steps_by_the_early_condition_and_writes_by_both() {
    let seen = |m: &Machine| {
        let names = ["a0", "a1", "est", "btr1", "btr2", "minmax", "r1", "r2"];
        (names.map(|name| m.get(name)), [m.word(0x300), m.word(0x301)])
    };
    // All cases execute straight-line pairs. Share the program, never the registers or DATA.
    let mut pairs = Vec::new();
    let mut entries = Vec::new();
    for word in every_narrow_choice() {
        for side in 0..2 {
            entries.push((word, side, 2 * pairs.len() as u64));
            pairs.extend([on_side(side, word), NOP, NOP, on_side(side, word | 1), NOP, NOP]);
        }
    }
    let program = Machine::program(&pairs);
    for (word, side, at) in entries {
        for (first, last) in [(0x1100050005, 0x2200090009), (0x2200090009, 0x1100050005)] {
            for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let init = [
                    ("a0", first), ("a1", last), ("r1", 0x300), ("rn1", 1), ("r2", 7), ("minmax", 7), ("btr1", 5), ("btr2", 5),
                    ("est", current << (12 + side) | 0x924), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", early << (6 + side)),
                ];
                let words = [(0x300, 6), (0x301, 8)];
                let run = |at| seen(&Machine::for_program(&program, &init, &words).run_at(at, 3));
                let plain = run(at);
                let guarded = run(at + 6);
                if early & current == 1 {
                    assert_eq!(guarded, plain, "{word:x} side {side}");
                } else {
                    let [step, other] = if early == 1 { [plain.0[6], plain.0[7]] } else { [0x300, 7] };
                    let old = [first, last, current << (12 + side) | 0x924, 5, 5, 7, step, other];
                    assert_eq!(guarded, (old, [6, 8]), "{word:x} side {side} {early}{current}");
                }
            }
        }
    }
}

#[test]
fn a_full_mode_reaches_the_step_of_a_choice_after_five_issues() {
    // CE1 has just become false: the pointer steps for four more issues, the results stop at once.
    for word in [choice_word(MAXBTR, 9, 0, 1), choice_long(MAX, 9, 0, 1), keep_read(MAXM, 0, 1, 1)] {
        for distance in 1..=6 {
            let mut code = vec![NOP; 9];
            code[distance - 1] = [word | 1, NOP[1]];
            let init = [
                ("a0", 1), ("a1", 9), ("r1", 0x300), ("rn1", 5), ("est", 0), ("btr1", 5), ("minmax", 7),
                ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("gateHistory", 0xffff),
            ];
            let m = Machine::new(&code, &init, &[(0x300, 0x55), (0x301, 0x66)]).run(8);
            assert_eq!(m.get("r1"), if distance < 5 { 0x305 } else { 0x300 }, "{word:x} +{distance}");
            assert_eq!((m.word(0x300), m.word(0x301), m.get("a0"), m.get("est")), (0x55, 0x66, 1, 0));
            assert_eq!((m.get("btr1"), m.get("minmax")), (5, 7));
        }
    }
}

#[test]
fn two_guarded_choices_have_their_own_conditions() {
    let pair = [choice_word(MAX, 1, 0, 1) | 1, choice_word(MIN, 5, 0, 1) | 1];
    let sort = [choose_words(MAX, 0, 17) | 1, choose_words(MIN, 1, 16) | 1];
    for gates in 0..4 {
        let init = [
            ("a0l", 5), ("a1l", 9), ("r1", 0x300), ("r5", 0x400), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
            ("gateHistory", gates << 6), ("est", gates << 12),
        ];
        let m = Machine::new(&[pair, NOP, NOP], &init, &[(0x300, 1), (0x400, 2)]).run(3);
        let want = (if gates & 1 != 0 { 9 } else { 1 }, if gates & 2 != 0 { 5 } else { 2 });
        assert_eq!((m.word(0x300), m.word(0x400)), want, "{gates}");
        let m = Machine::new(&[sort], &init, &[]).run(1);
        let want = (if gates & 1 != 0 { 9 } else { 5 }, if gates & 2 != 0 { 5 } else { 9 });
        assert_eq!((m.get("a0l"), m.get("a1l")), want, "{gates}");
    }
}

#[test]
fn stored_and_guarded_choices_refuse_a_conflict_that_is_not_established() {
    let step = choice_word(MAX, 9, 0, 1);
    for issue in [
        [choice_word(MAX, 1, 14, 1), NOP[1]], // reserved operands
        [choice_word(MAX, 1, 1, 14), NOP[1]],
        [choice_long(MAX, 1, 6, 1), NOP[1]],
        [choice_long(MAX, 1, 1, 6), NOP[1]],
        [choice_word(2, 1, 0, 1), NOP[1]],
        [choice_long(MAX, 1, 0, 1), choice_word(MAX, 5, 0, 1)], // three stored words
        [choice_word(MAX, 5, 0, 1), choice_long(MAX, 1, 0, 1)],
        [0x302642, choice_word(MAX, 1, 0, 1)], // pop(est) before a store that sets FFTS
        [0x302642, choice_long(MAX, 1, 0, 1)],
        [choice_long(MAX, 1, 0, 1), 0x310206], // r1 = 3 in the bank of a long
        [step | 1, 0x310206],
        [choose_words(MAX, 0, 17) | 1, choose_words(MAX, 0, 18)], // one accumulator
        [choose_words(MAX, 0, 17) | 1, choose_words(MAX, 8, 18)],
        [choose_words(MAX, 0, 17), choose_words(MAX, 0, 18) | 1],
        [choose_accs(MAX, 0, 1), choose_accs(MAX, 0, 2) | 1],
        [choose_words(MAX, 0, 1) | 1, choose_words(MAX, 1, 9)], // one data port
        [choose_words(MAX, 0, 1), choose_words(MAX, 1, 9) | 1],
        [keep_read(MAXM, 0, 0, 1) | 1, 0x302634], // pop(minmax)
        [keep_read(MAXM, 0, 0, 1) | 1, keep_read(MAXM, 1, 0, 5) | 1],
    ] {
        let result = Machine::new(&[issue, NOP, NOP, NOP], &[("sp", 0x700)], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    // Two steps of one pointer without a condition end at 0xffff, as for the other stores.
    let init = [("a0l", 5), ("a1l", 9), ("r1", 0x300), ("rn1", 5)];
    let m = Machine::new(&[[step, step], NOP, NOP], &init, &[]).run(3);
    assert_eq!(m.get("r1"), 0xffff);
}

#[test]
fn minmax_from_ex_is_new_one_issue_later_than_from_a_move_or_pop() {
    assert_eq!((keep_half(MINM, 0, 1, 7), keep_acc(MINM, 0, 0, 7)), (0x25802e, 0x25a00e));
    let init = [("a0l", 1), ("a1l", 5), ("a4l", 0x400), ("r1", 0x400), ("minmax", 7), ("sp", 0x700)];
    let taken = keep_half(MAXM, 0, 1, 1);
    for (producer, sp, first) in [
        ([taken, NOP[1]], 0x700, 2),
        ([NOP[0], taken], 0x700, 2),
        ([keep_read(MAXM, 0, 0, 1), NOP[1]], 0x700, 2),
        ([choose(MAXM, 0xe00 | 2), NOP[1]], 0x700, 2), // rn1 is zero
        ([keep_acc(MAXM, 0, 1, 1), NOP[1]], 0x700, 2),
        ([0x313748, NOP[1]], 0x700, 1), // minmax = a4l
        ([0x302634, NOP[1]], 0x701, 1), // pop(minmax)
    ] {
        for distance in 1..=3 {
            let mut code = vec![producer];
            code.resize(distance, NOP);
            code.extend([PUSH_MINMAX, NOP, NOP]);
            let init: Vec<_> = init.iter().copied().chain([("a0h", 0), ("gb0", 0), ("a1h", 0), ("gb1", 0), ("rn1", 0)]).collect();
            let m = Machine::new(&code, &init, &[(0x400, 5), (0x701, 0x400)]).run(code.len());
            let expected = if distance < first { 7 } else { 0x400 };
            assert_eq!(m.word(sp), expected, "{producer:x?} at +{distance}");
            // cmp(minmax, 0x400) reads at the same stage.
            code[distance] = [0x8f0400, 0xc242ea];
            let m = Machine::new(&code, &init, &[(0x400, 5), (0x701, 0x400)]).run(distance + 1);
            assert_eq!(m.get("est") & 8 != 0, expected == 0x400, "{producer:x?} at +{distance}");
        }
    }
    // The producer's own issue reads the old address on either side.
    for issue in [[taken, PUSH_MINMAX[0]], [PUSH_MINMAX[0], taken]] {
        let m = Machine::new(&[issue, NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x700), m.get("minmax")), (7, 0x400));
    }
}

#[test]
fn only_the_clocks_a_transfer_loses_age_the_kept_address() {
    let init = [("a0l", 1), ("a1l", 5), ("r1", 0x400), ("minmax", 7), ("sp", 0x700)];
    let taken = [keep_half(MAXM, 0, 1, 1), NOP[1]];
    for (slots, target, expected) in [(0u32, 1u32, 0x400), (1, 2, 0x400), (2, 3, 0x400), (3, 4, 7)] {
        // goto beside or in front of maxm in its last slot, push first behind it.
        let mut code = vec![NOP; target as usize + 4];
        code[0] = [0x2b0000 | target << 4 | slots << 1, NOP[1]];
        if slots == 0 {
            code[0][1] = taken[0];
        } else {
            code[slots as usize] = taken;
        }
        code[target as usize] = PUSH_MINMAX;
        let m = Machine::new(&code, &init, &[]).run(4);
        assert_eq!(m.word(0x700), expected, "{slots}");
    }
}

#[test]
fn only_a_taken_second_operand_changes_the_kept_address() {
    for (first, second, taken) in [(5, 5, [0, 0, 0, 0]), (5, 4, [1, 1, 0, 0]), (4, 5, [0, 0, 1, 1]), (0x8000, 1, [0, 1, 1, 0])] {
        for (op, taken) in [MINM, MINUM, MAXM, MAXUM].into_iter().zip(taken) {
            let init = [
                ("a0", first << 16 | 0x1100000009), ("a1h", second), ("ff1", second), ("r5", 0x500), ("rn5", 3), ("minmax", 7),
                ("btr1", 9), ("btr2", 9),
            ];
            let half = 0x1100000009 | (if taken == 1 { second } else { first }) << 16;
            let kept = if taken == 1 { 0x500 } else { 7 };
            for (word, next) in [
                (keep_half(op, 8, 9, 5), 0x500), (keep_half(op, 8, 6, 13), 0x503),
                (keep_read(op, 8, 0, 5), 0x500), (keep_read(op, 8, 1, 5), 0x503),
                (keep_read(op, 8, 2, 5), 0x501), (keep_read(op, 8, 3, 5), 0x4ff),
            ] {
                for issue in [[word, NOP[1]], [NOP[0], word]] {
                    let m = Machine::new(&[issue], &init, &[(0x500, second)]).run(1);
                    assert_eq!((m.get("a0"), m.get("minmax"), m.get("r5")), (half, kept, next), "{word:x} {first:x} {second:x}");
                    assert_eq!((m.get("btr1"), m.get("btr2")), (9, 9));
                }
            }
        }
    }
    let init = [("a0", 0x7fffffffff), ("a3", 0x8000000000), ("r6", 0x600), ("minmax", 7)];
    let m = Machine::new(&[[keep_acc(MINM, 0, 3, 6), NOP[1]]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("minmax"), m.get("est")), (0x8000000000, 0x600, 2 | 4));
}

#[test]
fn a_bare_address_does_not_share_a_step_with_a_word_read() {
    let init = [("a0l", 1), ("a1l", 5), ("a2l", 0), ("r1", 0x400), ("rn1", 3), ("minmax", 7)];
    let words = [(0x400, 8), (0x401, 9), (0x403, 6)];
    let read = keep_read(MAX, 2, 2, 1); // max(a2l,*r1++)
    for (source, kept) in [(1, 0x400), (0, 7)] {
        for (pointer, next) in [(1, 0x401), (9, 0xffff)] {
            let bare = keep_half(MAXM, 0, source, pointer);
            for issue in [[read, bare], [bare, read]] {
                let m = Machine::new(&[issue], &init, &words).run(1);
                assert_eq!((m.get("minmax"), m.get("r1"), m.get("a2l")), (kept, next, 8), "{issue:x?}");
            }
        }
    }
    // A pointer that a load still holds back is old here, too.
    for distance in 2..=3 {
        let mut code = vec![full(MOVE, R + 1, FIXED, 0x401)];
        code.resize(distance, NOP);
        code.push([keep_half(MAXM, 0, 1, 1), NOP[1]]);
        let m = Machine::new(&code, &init, &words).run(code.len());
        assert_eq!(m.get("minmax"), if distance < 3 { 0x400 } else { 9 });
    }
}

#[test]
fn a_second_writer_or_a_chained_address_of_minmax_is_refused() {
    let taken = keep_half(MAXM, 0, 1, 1);
    for issue in [
        [taken, keep_half(MINM, 2, 1, 5)],
        [taken, 0x313748],
        [0x313748, taken],
        [taken, word_move(REG_DATA, MINMAX, 1)],
        [word_move(REG_DATA, MINMAX, 1), taken],
        [taken, 0x313749], // gated register move
        [0x313749, taken],
        [taken, 0x302634],
        [0x302634, taken],
        [keep_read(MAX, 2, 2, 1), keep_read(MAXM, 0, 0, 1)], // its address would follow the first step
        [keep_half(MAXM, 6, 1, 1), NOP[1]], // a result in ff1
        [keep_half(MAXM, 0, 14, 1), NOP[1]],
        [keep_acc(MAXM, 6, 0, 1), NOP[1]],
        [keep_acc(MAXM, 0, 6, 1), NOP[1]],
    ] {
        let result = Machine::new(&[issue, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

// Codes of a full choice. The next higher one compares unsigned numbers.
const FULL_MINBTR1: u32 = 0;
const FULL_MINM: u32 = 2;
const FULL_MIN: u32 = 4;
const FULL_MAXM: u32 = 6;
const FULL_MAXBTR1: u32 = 8;
const FULL_MINBTR2: u32 = 10;
const FULL_MAX: u32 = 12;
const FULL_MAXBTR2: u32 = 14;

/// op(first, second), into the first one.
fn full_choice(op: u32, first: u32, second: u32, low: u32) -> [u32; 2] {
    full(0xc28000 | op << 10, first, second, low)
}
/// place = op(first, second), sources from ACC, LOW and HIGH.
fn choice_to_data(op: u32, place: u32, first: u32, second: u32, low: u32) -> [u32; 2] {
    [0x800000 | (first & 1) << 21 | (second & 31) << 16 | low, 0xc80000 | op << 12 | place << 4 | (first & 31) >> 1]
}
/// first = op(second, address): 0 minm, 2 maxm.
fn choice_with_address(op: u32, first: u32, second: u32, place: u32, low: u32) -> [u32; 2] {
    [0x800000 | (place & 63) << 16 | low, 0xcac000 | op << 12 | (first & 31) << 7 | (second & 31) << 2 | place >> 6]
}

#[test]
fn full_choices_name_their_history_and_keep_the_first_operand_on_a_tie() {
    assert_eq!(full_choice(FULL_MINBTR1, LONG, ACC + 5, 0), [0x8d0000, 0xc28102]);
    assert_eq!(choice_to_data(FULL_MINBTR1, STEP_BY, HIGH + 2, LOW + 6, 0xd3), [0x9600d3, 0xc8030d]);
    assert_eq!(choice_with_address(0, ACC + 5, ACC + 1, PLAIN + 3, 0), [0x830000, 0xcac6a4]);
    // Flags of second - first: C 1, V 2, L 4, Z 8, M 16, E 32.
    for (first, second, signed, unsigned) in [
        (5, 5, (0, 0, 8), (0, 0, 9)), (5, 4, (1, 0, 16), (1, 0, 0)), (4, 5, (0, 1, 0), (0, 1, 1)),
        (0x8000, 0x7fff, (0, 1, 0), (1, 0, 0)), (0x7fff, 0x8000, (1, 0, 16), (0, 1, 1)),
    ] {
        for (op, taken, flags, kept) in [
            (FULL_MINBTR1, signed.0, signed.2, 0x25), (FULL_MAXBTR1, signed.1, signed.2, 0x25),
            (FULL_MINBTR1 + 1, unsigned.0, unsigned.2, 0x36), (FULL_MAXBTR1 + 1, unsigned.1, unsigned.2, 0x36),
            (FULL_MINBTR2, signed.0, signed.2, 0x25), (FULL_MAXBTR2, signed.1, signed.2, 0x25),
            (FULL_MIN, signed.0, signed.2, 0x25), (FULL_MAX + 1, unsigned.1, unsigned.2, 0x36),
        ] {
            let init = [("a3", 0x7711110000 | first), ("r5", second), ("est", 0xfff), ("btr1", 0x8003), ("btr2", 0x8003), ("ecfg", 12)];
            let m = Machine::new(&[full_choice(op, LOW + 3, R + 5, 0)], &init, &[]).run(1);
            let history = |named: bool| if named { 6 | taken } else { 0x8003 };
            assert_eq!(m.get("a3"), 0x7711110000 | if taken == 1 { second } else { first }, "{op} {first:x} {second:x}");
            assert_eq!(m.get("est"), 0xfc0 | kept | flags, "{op} {first:x} {second:x}");
            assert_eq!(m.get("btr1"), history(op / 2 == FULL_MINBTR1 / 2 || op / 2 == FULL_MAXBTR1 / 2));
            assert_eq!(m.get("btr2"), history(op / 2 == FULL_MINBTR2 / 2 || op / 2 == FULL_MAXBTR2 / 2));
        }
    }
}

#[test]
fn a_separate_destination_exchanges_the_operands_of_the_flags_and_the_history() {
    for (first, second, bit, flags) in [(5, 5, 0, 8), (5, 4, 0, 0), (4, 5, 1, 16)] {
        // minbtr1 takes a one only if the first source is strictly smaller.
        let init = [("a1l", first), ("ff2", second), ("btr1", 1), ("r2", 0xffff)];
        let issue = choice_to_data(FULL_MINBTR1, INCREMENT + 2, LOW + 1, LOW + 7, 0);
        let mut m = Machine::new(&[issue, NOP, NOP], &init, &[(0xffff, 9)]).run(2);
        assert_eq!((m.get("btr1"), m.get("est"), m.get("r2"), m.word(0xffff)), (2 | bit, flags, 0, 9));
        m.cpu.execute_instruction().unwrap();
        assert_eq!(m.word(0xffff), 4 + (first + second) / 10);
    }
}

#[test]
fn a_choice_updates_data_in_place_with_one_step() {
    let init = [("r0", 0x40), ("r4", 0x300)];
    let words = [(0x40, 9), (0x41, 1), (0x2fe, 7)];
    // min(*r0++,*(r4+-2)): two addresses, one store.
    let m = Machine::new(&[full_choice(FULL_MIN, INCREMENT, DISPLACED + 4, 0xfe), NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x40), m.word(0x41), m.word(0x2fe), m.get("r0"), m.get("r4")), (7, 1, 7, 0x41, 0x300));
    // The first operand counts as a write: the read beside it uses the old pointer.
    let m = Machine::new(&[full_choice(FULL_MAX, INCREMENT, PLAIN, 0), NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x40), m.get("r0"), m.get("est")), (9, 0x41, 8));
    // Low word first, both across the end of DATA.
    let init = [("r1", 0xffff), ("a2", 0xffffffffff)];
    let m = Machine::new(&[full_choice(FULL_MAX, LONG + INCREMENT + 1, ACC + 2, 0), NOP, NOP], &init, &[(0xffff, 5), (0, 0x8000)]).run(3);
    assert_eq!((m.word(0xffff), m.word(0), m.get("r1")), (0xffff, 0xffff, 1));
}

#[test]
fn a_stored_choice_is_limited_only_if_signed_and_halved_by_sr1() {
    for (op, ecfg, value, low, high, flags) in [
        (FULL_MAX, 0, 0x0123456789, 0x6789, 0x2345, 8),
        (FULL_MAX, 4, 0x0123456789, 0x6789, 0x2345, 8), // ALIM leaves a choice alone
        (FULL_MAX, 8, 0x0123456789, 0xffff, 0x7fff, 12),
        (FULL_MAX, 8, 0xfe00000000, 0, 0x8000, 12),
        (FULL_MAX, 0x28, 0x0123456789, 0xb3c4, 0x91a2, 8),
        (FULL_MAX + 1, 8, 0x0123456789, 0x6789, 0x2345, 9),
        (FULL_MAX + 1, 0x20, 0x80000002, 1, 0x4000, 9),
    ] {
        let init = [("a1", value), ("a2", value), ("ecfg", ecfg)];
        let m = Machine::new(&[choice_to_data(op, LONG + FIXED, ACC + 1, ACC + 2, 0x100), NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x100), m.word(0x101), m.get("est")), (low, high, flags), "{op} {ecfg:x} {value:x}");
    }
    for (op, stored) in [(FULL_MIN, 0xc000), (FULL_MIN + 1, 0x4000)] {
        let init = [("a1l", 0x8000), ("a2l", 0x8000), ("ecfg", 0x30)];
        let m = Machine::new(&[choice_to_data(op, FIXED, LOW + 1, LOW + 2, 0x100), NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x100), m.get("est") & 0x4000), (stored, 0x4000)); // the FFT threshold is zero
    }
}

#[test]
fn a_kept_address_comes_from_before_the_step_and_reaches_of_after_two_issues() {
    let init = [("a0", 1), ("a1", 5), ("a4l", 0x405), ("r1", 0x400), ("rn1", 3), ("minmax", 7), ("sp", 0x700)];
    let words = [(0x400, 5), (0x403, 5), (0x401, 0), (0x404, 0), (0x405, 5), (0x701, 0x405)];
    let push = [0x302734, NOP[1]];
    let compare = |at| [0x8f0000 | at, 0xc242ea]; // cmp(minmax, at)
    for (producer, address, next) in [
        (full_choice(FULL_MAXM, LOW, INCREMENT + 1, 0), 0x400, 0x401),
        (full_choice(FULL_MAXM + 1, LOW, DISPLACED + 1, 5), 0x405, 0x400),
        (full_choice(FULL_MAXM, LOW, INDEXED + 1, 0), 0x403, 0x400),
        (full_choice(FULL_MAXM, LOW, FIXED, 0x405), 0x405, 0x400),
        (full_choice(FULL_MAXM, ACC, LONG + STEP_BY + 1, 0xfe), 0x400, 0x3fe),
        (choice_with_address(2, ACC, ACC + 1, STEP_BY + 1, 5), 0x400, 0x405),
        (choice_with_address(3, LOW, LOW + 1, DISPLACED + 1, 5), 0x405, 0x400),
        (choice_with_address(2, LOW, LOW + 1, FIXED, 0x9000), 0x9000, 0x400),
    ] {
        for distance in 1..=3 {
            let mut code = vec![producer];
            code.resize(distance, NOP);
            code.extend([push, NOP, NOP]);
            let m = Machine::new(&code, &init, &words).run(code.len());
            let seen = if distance == 1 { 7 } else { address };
            assert_eq!((m.word(0x700), m.get("a0l"), m.get("r1")), (seen, 5, next), "{producer:x?} at +{distance}");
            code[distance] = compare(address as u32);
            let m = Machine::new(&code, &init, &words).run(distance + 1);
            assert_eq!(m.get("est") & 8 != 0, distance > 1, "{producer:x?} at +{distance}");
        }
    }
    // A move, a load or a pop is new at once.
    for (producer, sp) in [([0x313748, NOP[1]], 0x700), ([NOP[0], 0x312e82], 0x700), ([0x302634, NOP[1]], 0x701)] {
        let m = Machine::new(&[producer, push, NOP, NOP], &init, &[(0x400, 0x405), (0x701, 0x405)]).run(4);
        assert_eq!(m.word(sp), 0x405, "{producer:x?}");
    }
    // Two filled slots leave a lost clock, three do not.
    for (slots, seen) in [(2, 0x400), (3, 7)] {
        let mut code = vec![NOP; 8];
        code[0] = [0x2b0040 | slots << 1, NOP[1]];
        code[slots as usize] = full_choice(FULL_MAXM, LOW, PLAIN + 1, 0);
        code[4] = push;
        let m = Machine::new(&code, &init, &words).run(4);
        assert_eq!(m.word(0x700), seen, "{slots} slots");
    }
}

#[test]
fn a_tie_or_a_worse_word_keeps_the_address() {
    for (op, word, taken) in [(FULL_MINM, 6, false), (FULL_MINM, 5, false), (FULL_MINM, 0xffff, true), (FULL_MINM + 1, 0xffff, false), (FULL_MAXM, 5, false)] {
        let init = [("a3h", 5), ("r6", 0x600), ("minmax", 7), ("btr1", 9), ("btr2", 9)];
        let m = Machine::new(&[full_choice(op, HIGH + 3, DECREMENT + 6, 0)], &init, &[(0x600, word)]).run(1);
        assert_eq!((m.get("minmax"), m.get("a3h")), if taken { (0x600, word) } else { (7, 5) }, "{op} {word:x}");
        assert_eq!((m.get("r6"), m.get("btr1"), m.get("btr2")), (0x5ff, 9, 9));
    }
}

#[test]
fn a_false_condition_keeps_every_result_of_a_choice_but_not_the_step() {
    let gated = |[lo, hi]: [u32; 2], channel: u32| [(lo & 0x3fffff) | channel << 22, hi];
    for channel in 0..2 {
        for (early, current, step, on) in [(0, 1, 0, false), (1, 0, 1, false), (1, 1, 1, true)] {
            let init = [
                ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel)), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ("a0l", 1), ("a1l", 9), ("r1", 0x400), ("minmax", 7), ("btr1", 1),
            ];
            let run = |issue| Machine::new(&[gated(issue, channel), NOP, NOP], &init, &[(0x400, 5)]).run(3);
            let pick = |new: u64, old: u64| if on { new } else { old };
            for issue in [full_choice(FULL_MAXM, LOW, INCREMENT + 1, 0), choice_with_address(2, LOW, LOW + 1, INCREMENT + 1, 0)] {
                let m = run(issue);
                assert_eq!((m.get("minmax"), m.get("r1"), m.get("est") & 0x3f), (pick(0x400, 7), 0x400 + step, 0));
                assert_eq!(m.get("a0l") != 1, on);
            }
            let m = run(full_choice(FULL_MINBTR1, INCREMENT + 1, LOW, 0));
            assert_eq!((m.word(0x400), m.get("btr1"), m.get("r1"), m.get("est") & 0x3f), (pick(1, 5), pick(3, 1), 0x400 + step, pick(16, 0)));
        }
    }
}

#[test]
fn a_choice_counts_the_reads_of_each_zone() {
    let init = [("r0", 0x40), ("r4", 0x8300)];
    let words = [(0x40, 1), (0x41, 2), (0x42, 3), (0x43, 4), (0x8300, 5), (0x8301, 6)];
    let m = Machine::new(&[full_choice(FULL_MAX, LONG, LONG + 4, 0), NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x40), m.word(0x41)), (5, 6));
    let mut m = Machine::new(&[full_choice(FULL_MAX, LONG, LONG + 4, 0)], &[init[0], ("r4", 0x42)], &words);
    m.enter(0).unwrap();
    assert!(m.cpu.execute_instruction().unwrap_err().to_string().contains("Userop not hooked"));
    // The bare address of maxm reads nothing.
    let m = Machine::new(&[choice_with_address(2, LOW, LOW + 1, PLAIN + 7, 0)], &[("a0l", 1), ("a1l", 2), ("r7", 0x123)], &[]).run(1);
    assert_eq!((m.get("a0l"), m.get("minmax")), (2, 0x123));
}

#[test]
fn full_choices_without_an_established_result_are_refused() {
    for issue in [
        full_choice(FULL_MIN, LONG + 5, RN + 2, 0), // a word beside a long
        full_choice(FULL_MIN, HIGH, LONG + 4, 0),
        full_choice(FULL_MAX, PLAIN, ACC, 0),
        full_choice(FULL_MIN, LOW, LITERAL, 5),
        full_choice(FULL_MIN, R + 1, LOW, 0),
        full_choice(FULL_MIN, LOW + 6, LOW, 0),
        full_choice(FULL_MIN, ACC + 6, ACC, 0),
        full_choice(FULL_MIN, LONG, LONG + 1, 0), // four addresses in one bank
        full_choice(FULL_MINM, PLAIN + 1, PLAIN + 2, 0),
        full_choice(FULL_MINM, LOW, LOW + 1, 0), // no word in DATA
        full_choice(FULL_MINM, ACC, PLAIN + 1, 0),
        choice_to_data(FULL_MIN, LOW, LOW + 1, LOW + 2, 0), // three registers
        choice_to_data(FULL_MIN, ACC, ACC + 1, ACC + 2, 0),
        choice_to_data(FULL_MIN, PLAIN, ACC + 1, ACC + 2, 0),
        choice_to_data(FULL_MIN, LONG, LOW + 1, LOW + 2, 0),
        choice_to_data(FULL_MIN, PLAIN, LITERAL, LOW, 5),
        choice_to_data(FULL_MIN, PLAIN, LOW, LITERAL, 5),
        choice_to_data(FULL_MIN, PLAIN, HIGH + 6, LOW, 0),
        choice_to_data(FULL_MINM, PLAIN, LOW, LOW + 1, 0),
        choice_with_address(1, LOW, LOW + 1, PLAIN + 1, 0), // unsigned minm
        choice_with_address(2, LOW + 6, LOW + 1, PLAIN + 1, 0),
        choice_with_address(2, LOW, ACC + 1, PLAIN + 1, 0),
        choice_with_address(2, LOW, LITERAL, PLAIN + 1, 5),
        choice_with_address(2, LOW, LOW + 1, LONG + 1, 0),
    ] {
        for issue in [issue, [issue[0] & 0x3fffff, issue[1]]] {
            let result = Machine::new(&[issue, NOP], &[], &[]).enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
        }
    }
}

#[test]
fn a_full_move_and_comparison_sample_the_kept_address_in_of() {
    let setup = [("a0l", 1), ("a1l", 5), ("a2l", 0x407), ("r1", 0x407), ("minmax", 0x123), ("sp", 0x700)];
    let minmax = 0xba;
    for (producer, first) in [
        ([keep_half(MAXM, 0, 1, 1), NOP[1]], 2),
        (full_choice(FULL_MAXM, LOW, PLAIN + 1, 0), 2),
        (full(MOVE, minmax, FIXED, 0x408), 1),
        (full(MOVE, minmax, LOW + 2, 0), 1),
        (full(STORE_LITERAL, minmax, 0, 0x407), 1),
    ] {
        for distance in 1..=2 {
            let run = |consumer| {
                let mut code = vec![producer];
                code.resize(distance, NOP);
                code.extend([consumer, NOP, NOP]);
                Machine::new(&code, &setup, &[(0x407, 5), (0x408, 0x407)]).run(code.len())
            };
            let expected = if distance < first { 0x123 } else { 0x407 };
            let copy = run(full(MOVE, LOW + 3, minmax, 0));
            assert_eq!(copy.get("a3l"), expected, "{producer:x?} +{distance}");
            assert_eq!(run(full(MOVE, FIXED, minmax, 0x409)).word(0x409), expected);
            assert_eq!(run(full(CMP, LOW + 2, minmax, 0)).get("est") & 8 != 0, distance >= first);
            assert_eq!(run(PUSH_MINMAX).word(0x700), expected);
        }
    }
}

#[test]
fn fft_uses_the_scaled_value_before_the_store_limit() {
    let add = full_sum(8, LONG + FIXED, ACC + 1, ACC + 2, 0x240);
    let max = choice_to_data(FULL_MAX, LONG + FIXED, ACC + 1, ACC + 2, 0x240);
    let min = choice_to_data(FULL_MIN, LONG + FIXED, ACC + 1, ACC + 2, 0x240);
    let shift = shift_full(1, LONG + FIXED, ACC + 1, 0xd4, 0x240);
    // The raw high words in these sums are near zero although S stores
    // 7fff or 8000. ALIM, in contrast, precedes the threshold check.
    for (op, a, b, mode, level, stored, fft) in [
        (add, 0x7fff0000, 0x7fff1234, 0x18, 3, 0x7fff, 0),
        (add, 0x7fff0000, 0x7fff1234, 0x1c, 3, 0x7fff, 1),
        (add, 0xff80000002, 0xff8000edcc, 0x18, 3, 0x8000, 0),
        (add, 0x7fff0000, 0x7fff1234, 0x30, 30, 0x7fff, 1),
        (add, 0xff80000000, 0xff80010000, 0x30, 31, 0x8000, 1),
        (add, 0x7fff0000, 0x7fff1234, 0x34, 14, 0x3fff, 1),
        (add, 0x7fff0000, 0x7fff1234, 0x34, 15, 0x3fff, 0),
        (add, 0x7fff0000, 0x00010000, 0x18, 31, 0x7fff, 1),
        (add, 0x18000000, 0x01000000, 0x38, 3, 0x0c80, 0),
        (max, 0x0101234321, 0x40000000, 0x18, 3, 0x7fff, 0),
        (min, 0xfefedcbcde, 0xffc0000000, 0x18, 3, 0x8000, 0),
        (shift, 0x20010000, 0, 0x18, 3, 0x7fff, 0),
        (shift, 0xffdfff0000, 0, 0x18, 3, 0x8000, 0),
        (shift, 0x10000000, 0, 0x18, 31, 0x7fff, 1),
    ] {
        let init = [("a1", a), ("a2", b), ("a4l", 3), ("ecfg", mode), ("fftv", level)];
        let m = Machine::new(&[op, NOP, NOP], &init, &[(0x241, 0x0123)]).run(3);
        assert_eq!((m.word(0x241), m.get("est") >> 14), (stored, fft), "{op:x?} {a:x} {mode:x}");
        if op == add && mode == 0x18 && level == 3 {
            assert_eq!(m.get("est"), if stored == 0x8000 { 0x35 } else { 0x24 });
        }
    }
    let shift = shift_alone(shift_narrow(1, SHIFT_REG_WORD, 1, 18, 4));
    for (input, threshold, high, fft) in [(0x7ff0, 3, 0x7fff, 0), (0x8010, 3, 0x8000, 0), (0x4000, 31, 0x7fff, 1)] {
        let init = [("r1", 0x240), ("a2l", input), ("a4l", 1), ("ecfg", 0x18), ("fftv", threshold)];
        let m = Machine::new(&[shift, NOP, NOP], &init, &[(0x240, 0x1234)]).run(3);
        assert_eq!((m.word(0x240), m.get("est") >> 14), (high, fft), "{input:x}");
    }
}

#[test]
fn a_product_changes_data_behind_the_limiter_and_the_store_scaling() {
    // *r0 += a0l * a1l in all modes. The word counts from bit 16 beside a fraction.
    for (op, a, b, ecfg, stored, flags) in [
        (0xa8, 0x4000, 0x4000, 0x00, 0x1000, 0),
        (0xa8, 0x4000, 0x4000, 0x01, 0x2001, 0),
        (0xa8, 0x4000, 0x4000, 0x21, 0x1000, 0),
        (0xa8, 0x8000, 0x8000, 0x01, 0x8001, 0x24),
        (0xa8, 0x8000, 0x8000, 0x05, 0x7fff, 0x24),
        (0xa8, 0x8000, 0x8000, 0x09, 0x7fff, 0x24),
        (0xa8, 0x8000, 0x8000, 0x29, 0x4000, 0x24),
        (0xa8, 0x8000, 0x8000, 0x2d, 0x3fff, 0x24),
        // An unsigned factor turns off both limiters, but SR1 still halves.
        (0xab, 0x8000, 0x8000, 0x0d, 0x8001, 0x20),
        (0xab, 0x8000, 0x8000, 0x29, 0x4000, 0x24),
    ] {
        let init = [("r0", 0x300), ("a0l", a), ("a1l", b), ("ecfg", ecfg)];
        let m = Machine::new(&[product(op, PLAIN, LOW, LOW + 1, 0), NOP, NOP], &init, &[(0x300, 1)]).run(3);
        assert_eq!((m.word(0x300), m.get("est"), m.word(0x301)), (stored, flags, 0), "{op:x} {ecfg:x}");
    }
}

#[test]
fn rounding_a_stored_product_leaves_out_the_bit_that_scaling_removes() {
    // *(long*)r0 = round(a0l * a1l + a2), at bit 16 or, with SR1, at bit 17.
    for (addend, ecfg, high) in [(0x17ffd, 0, 2), (0x17ffd, 0x20, 1), (0xfffd, 0x20, 1), (0x7ffd, 0x20, 0), (0x7ffd, 0, 1)] {
        let init = [("r0", 0x300), ("a0l", 3), ("a1l", 1), ("a2", addend), ("ecfg", ecfg)];
        let word = product_with_addend(0, LONG, LOW, LOW + 1, ACC + 2);
        let m = Machine::new(&[word, NOP, NOP], &init, &[(0x300, 0x5555), (0x301, 0x5555)]).run(3);
        assert_eq!((m.word(0x300), m.word(0x301)), (0, high), "{addend:x} {ecfg:x}");
    }
}

#[test]
fn a_product_in_data_misses_the_store_of_the_preceding_issue() {
    // *r0 += a0l * a1l adds one to the word.
    let word = product(0xa8, PLAIN, LOW, LOW + 1, 0);
    let init = [("r0", 0x300), ("a0l", 0x4000), ("a1l", 2), ("ecfg", 1)];
    for (code, value) in [(vec![word, word], 6), (vec![word, NOP, word], 7)] {
        let count = code.len() + 2;
        let code: Vec<_> = code.into_iter().chain([NOP; 2]).collect();
        assert_eq!(Machine::new(&code, &init, &[(0x300, 5)]).run(count).word(0x300), value);
    }
    // (*(long*)r0++>>16) += a0l * a1l takes the high word as its addend.
    let word = product(0xa7, LONG + INCREMENT, LOW, LOW + 1, 0);
    let init = [("r0", 0x300), ("a0l", 3), ("a1l", 5)];
    let m = Machine::new(&[word, NOP, NOP], &init, &[(0x300, 0x1234), (0x301, 0xfffe)]).run(3);
    assert_eq!((m.word(0x300), m.word(0x301), m.get("r0")), (13, 0, 0x302));
}

#[test]
fn a_gated_product_steps_early_and_stores_late() {
    // ifexe(ce1) *r0++ += *r4 * a1l
    let [lo, hi] = product(0xa8, INCREMENT, PLAIN + 4, LOW + 1, 0);
    for (early, current) in [(0, 1), (1, 0), (1, 1)] {
        let init = [
            ("r0", 0x300), ("r4", 0x200), ("a1l", 0x4000), ("x1", 7), ("ccfg1", 0x2000),
            ("gateHistory", early << 6), ("est", current << 12),
        ];
        let m = Machine::new(&[[lo & 0x3fffff, hi], NOP, NOP], &init, &[(0x200, 8)]).run(3);
        assert_eq!((m.get("r0"), m.get("x1")), if early == 1 { (0x301, 8) } else { (0x300, 7) });
        assert_eq!(m.word(0x300), 2 * (early & current));
    }
}

#[test]
fn a_changed_word_uses_a_read_port_beside_both_factors() {
    for (word, at, allowed) in [
        (product(0xa8, PLAIN + 1, PLAIN + 2, PLAIN + 5, 0), 0x400, false),
        (product(0xa8, PLAIN + 1, PLAIN + 2, PLAIN + 5, 0), 0x8400, true),
        (product(0xa8, LONG + 1, PLAIN + 5, LOW, 0), 0x400, false),
        (product(0xa8, LONG + 1, PLAIN + 5, LOW, 0), 0x8400, true),
        (product_with_addend(8, PLAIN + 1, PLAIN + 2, LOW, PLAIN + 5), 0x400, true),
    ] {
        let init = [("r1", 0x300), ("r2", 0x500), ("r5", at)];
        let mut m = Machine::new(&[word, NOP, NOP], &init, &[]);
        m.enter(0).unwrap();
        let result = m.cpu.execute_instruction();
        assert_eq!(result.is_ok(), allowed, "{word:x?} {at:x}: {result:?}");
        if !allowed {
            assert!(result.unwrap_err().to_string().contains("Userop not hooked"));
            assert_eq!(m.get("wbYoungN"), 0);
        }
    }
}

#[test]
fn product_operands_take_their_displacements_and_addresses_in_field_order() {
    // *(r1+2) += *(r5-1) * a1l; the low byte belongs to the destination.
    let word = product(0xa8, DISPLACED + 1, DISPLACED + 5, LOW + 1, 0xff02);
    let init = [("r1", 0x300), ("r5", 0x200), ("a1l", 0x4000)];
    let m = Machine::new(&[word, NOP, NOP], &init, &[(0x1ff, 12)]).run(3);
    assert_eq!(m.word(0x302), 3);

    let data = [(0x300, 3), (0x301, 5), (0x2ff, 7), (0x302, 11)];
    for (word, value, at_end) in [
        // a0 = *r1++ * a1l + *r1 and a0 = *r1 - *r1++ * a1l
        (product_with_addend(8, ACC, INCREMENT + 1, LOW + 1, PLAIN + 1), 11, 0x301),
        (product_with_addend(12, ACC, INCREMENT + 1, LOW + 1, PLAIN + 1), 0xffffffffff, 0x301),
        (product_with_addend(8, ACC, LOW + 1, DECREMENT + 1, INCREMENT + 1), 13, 0x300),
        (product_with_addend(8, ACC, INCREMENT + 1, LOW + 1, STEP_INDEX + 1), 11, 0x310),
        (product_with_addend(8, ACC, STEP_INDEX + 1, LOW + 1, INCREMENT + 1), 9, 0xffff),
        // A constant step has no second adder behind it.
        (product(0xb0, ACC, STEP_BY + 1, PLAIN + 1, 2), 9, 0x302),
        (product(0xb0, ACC, STEP_BY + 1, INCREMENT + 1, 2), 9, 0xffff),
        (product(0xb0, ACC, INCREMENT + 1, STEP_BY + 1, 2), 15, 0x303),
    ] {
        let init = [("r1", 0x300), ("rn1", 0x10), ("a1l", 2)];
        let m = Machine::new(&[word], &init, &data).run(1);
        assert_eq!((m.get("a0"), m.get("r1")), (value, at_end), "{word:x?}");
    }

    // *r1++ = a1l * a2l + *r1++: a store and a read both use the old pointer.
    let word = product_with_addend(8, INCREMENT + 1, LOW + 1, LOW + 2, INCREMENT + 1);
    let init = [("r1", 0x300), ("a1l", 0x4000), ("a2l", 8)];
    let m = Machine::new(&[word, NOP, NOP], &init, &data).run(3);
    assert_eq!((m.word(0x300), m.word(0x301), m.get("r1")), (2, 5, 0xffff));
}

#[test]
fn an_address_register_can_repeat_as_the_addend() {
    let init = [("r1", 3), ("r2", 5), ("r5", 11), ("a1l", 2)];
    for (first, second, addend, value, latched) in [
        (R + 1, LOW + 1, R + 1, 9, 3),
        (R + 1, LOW + 1, R + 5, 17, 3),
        (R + 1, R + 2, R + 5, 36, 5), // one port: both factors are r2
    ] {
        let word = product_with_addend(8, ACC, first, second, addend);
        let m = Machine::new(&[word], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("x1")), (value, latched));
    }
}

#[test]
fn product_stores_compare_the_unclipped_high_word_to_the_fft_threshold() {
    let product = product(0xb0, LONG, LOW + 2, LOW + 3, 0);
    let sum = product_with_addend(8, LONG, LOW + 2, LOW + 3, ACC + 1);
    for (op, first, second, acc, threshold, high, flags) in [
        (product, 0x8000, 0x8000, 0, 31, 0x7fff, 0x4024),
        (sum, 0x7fff, 0x7fff, 0x7fff0000, 3, 0x7fff, 0x24),
        (sum, 0x8000, 0x7fff, 0xff80000000, 3, 0x8000, 0x35),
    ] {
        let init = [("a2l", first), ("a3l", second), ("a1", acc), ("r0", 0x240),
                    ("ecfg", 0x19), ("fftv", threshold)];
        let m = Machine::new(&[op, NOP, NOP], &init, &[(0x241, 0x1234)]).run(3);
        assert_eq!((m.word(0x241), m.get("est")), (high, flags), "{op:x?} {first:x} {second:x}");
    }
}

// Narrow sums and logic with DATA. Words 16 to 29 of a register field are
// the halves and ff; a DATA field takes the modes above with its pointer.
const ADD: u32 = 4;
const ADDC: u32 = 5;
const ADD_ABS: u32 = 6;
const ABS_ADD: u32 = 7;
const SUB: u32 = 0;
const SUBB: u32 = 2;
const SUBB_REVERSED: u32 = 3;
const AND: u32 = 24;
const OR: u32 = 26;
const XOR: u32 = 27;

/// `*rN = reg op *from`
fn into_data(op: u32, to: u32, reg: u32, from: u32) -> u32 {
    op << 18 | to << 11 | reg << 6 | from << 1
}
/// `half = reg op *from`
fn into_half(op: u32, half: u32, reg: u32, from: u32) -> u32 {
    op << 18 | 0x8000 | half << 11 | reg << 6 | from << 1
}
/// `*at op= reg`
fn in_place(op: u32, reg: u32, at: u32) -> u32 {
    into_half(op, 7, reg, at)
}
/// `*at op= *from`
fn both_in_place(op: u32, at: u32, from: u32) -> u32 {
    op << 18 | 0x1b000 | at << 6 | from << 1
}

#[test]
fn sums_stored_in_data_limit_seventeen_bits_and_logic_goes_out_unscaled() {
    for (op, first, second, flags, mode, stored, status) in [
        (ADDC, 0xffff, 0, 1, 0, 0, 0x09),
        (SUBB, 5, 5, 0, 0, 0xffff, 0x10), // A clear C is a borrow.
        (SUBB, 5, 5, 1, 0, 0, 0x09),
        (SUBB_REVERSED, 5, 9, 0, 0, 3, 0x01),
        (ABS_ADD, 0x8000, 0x7fff, 0, 0, 0xffff, 0x24), // 65535 is positive and too large.
        (ADD_ABS, 0xfffb, 0xfffb, 0, 0, 0, 0x09),
        (ADD, 0x7fff, 1, 0, 0, 0x8000, 0x24),
        (ADD, 0x7fff, 1, 0, 0x04, 0x7fff, 0x24),
        (ADD, 0x7fff, 1, 0, 0x08, 0x7fff, 0x24),
        (ADD, 0x7fff, 1, 0, 0x20, 0x4000, 0x24), // SR1 halves the exact sum,
        (ADD, 0x7fff, 1, 0, 0x24, 0x3fff, 0x24), // or the limited one.
        (ADD, 0x8000, 0x8000, 0, 0x20, 0x8000, 0x35),
        (SUBB, 0x8000, 0x7fff, 0, 0x34, 0xc000, 0x4035),
        (ADDC, 0x7fff, 0x7fff, 1, 0x18, 0x7fff, 0x24),
        (ADD, 0x8000, 0x8000, 0, 0x18, 0x8000, 0x35),
        (ADDC, 0x7fff, 0x7fff, 1, 0x1c, 0x7fff, 0x4024),
        (OR, 0x8000, 1, 0, 0x2c, 0x8001, 0),
        (XOR, 0x1234, 0x1234, 1, 0, 0, 0x09), // Logic keeps C.
        (OR, 0x13aa, 0, 0, 0x30, 0x13aa, 0x4000),
        (ADD, 0x13aa, 0, 0, 0x30, 0x09d5, 0), // The detector sees the halved word.
    ] {
        for side in 0..2 {
            let issue = on_side(side, into_data(op, 4, 16, PLAIN));
            let init = [
                ("a0l", first), ("r0", 0x100), ("r4", 0x8200), ("fftv", 3),
                ("est", flags << (6 * side)), ("ecfg", mode),
            ];
            let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x100, second), (0x8200, 0x55)]).run(3);
            assert_eq!(m.word(0x8200), stored, "{op} {mode:x} on side {side}");
            let expected = (status & 0x3f) << (6 * side) | (status & 0x4000);
            assert_eq!(m.get("est"), expected, "{op} {mode:x} on side {side}");
        }
    }
}

#[test]
fn a_word_changed_in_place_is_old_for_one_issue_and_counts_as_a_write() {
    // Three increments at distances one and two: the second one is lost.
    let step = [in_place(ADD, 16, PLAIN), NOP[1]];
    let m = Machine::new(&[step, step, step, NOP, NOP], &[("a0l", 1), ("r0", 0x100)], &[(0x100, 10)]).run(5);
    assert_eq!(m.word(0x100), 12);
    let init = [("a0l", 1), ("a1l", 2), ("r0", 0x100)];
    let data = [(0x100, 10), (0x101, 20)];
    // Two changes step one pointer twice.
    let pair = [in_place(ADD, 16, INCREMENT), in_place(ADD, 17, INCREMENT)];
    let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
    assert_eq!((m.word(0x100), m.word(0x101), m.get("r0")), (11, 22, 0x102));
    // A read and a change see the same address and spoil the pointer.
    let read = into_half(ADD, 2, 17, INCREMENT);
    let write = in_place(ADD, 16, INCREMENT);
    for pair in [[read, write], [write, read]] {
        let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
        assert_eq!((m.get("a2l"), m.word(0x100), m.word(0x101)), (12, 11, 20));
        assert_eq!(m.get("r0"), 0xffff);
    }
}

#[test]
fn a_pair_changes_two_words_from_two_others() {
    let pair = [both_in_place(ADD, PLAIN, INCREMENT + 4), both_in_place(SUB, DECREMENT + 1, PLAIN + 5)];
    let init = [("r0", 0x100), ("r1", 0x201), ("r4", 0x8100), ("r5", 0x8201)];
    let data = [(0x100, 40), (0x201, 9), (0x8100, 2), (0x8201, 4)];
    let m = Machine::new(&[pair, NOP, NOP], &init, &data).run(3);
    assert_eq!((m.word(0x100), m.word(0x201)), (42, 5));
    assert_eq!((m.get("r0"), m.get("r1"), m.get("r4"), m.get("r5")), (0x100, 0x200, 0x8101, 0x8201));
}

#[test]
fn a_long_operand_of_logic_has_no_sign_and_a_long_sum_is_limited() {
    // a0 = *(long*)r0 & a1
    let mask = AND << 18 | 0x30000 | 1 << 1;
    let init = [("r0", 0xffff), ("a1", 0xffffffffff)];
    let m = Machine::new(&[[mask, NOP[1]]], &init, &[(0xffff, 1), (0, 0x8000)]).run(1);
    assert_eq!((m.get("a0"), m.get("est")), (0x80000001, 0x20));
    // *(long*)r4 = a0 - a1
    let difference = SUB << 18 | 0x33000 | 4 << 7 | 1 << 1;
    for (mode, high) in [(0, 0xffff), (8, 0x7fff)] {
        let init = [("a0", 0x100000000), ("a1", 1), ("r4", 0xffff), ("ecfg", mode)];
        let m = Machine::new(&[[difference, NOP[1]], NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0xffff), m.word(0), m.get("est")), (0xffff, high, 0x25));
    }
}

#[test]
fn each_side_adds_its_own_carry() {
    // half = a1l + a2l + carry
    let sum = |half: u32| ADDC << 18 | 0x20000 | half << 10 | 17 << 5 | 2 << 1;
    let init = [("a1l", 1), ("a2l", 2), ("est", 0x40)];
    let m = Machine::new(&[[sum(0), sum(3)]], &init, &[]).run(1);
    assert_eq!((m.get("a0l"), m.get("a3l")), (3, 4));
}

#[test]
fn a_conditional_change_separates_its_step_from_its_store() {
    for side in 0..2 {
        let issue = on_side(side, in_place(ADD, 16, INCREMENT) | 1);
        for (early, current, step, written) in [(0, 1, 0, 9), (1, 0, 1, 9), (1, 1, 1, 0)] {
            let init = [
                ("gateHistory", early << (6 + side)), ("est", current << (12 + side)),
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("a0l", 0xfff7), ("r0", 0x100),
            ];
            let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x100, 9)]).run(3);
            assert_eq!((m.get("r0"), m.word(0x100)), (0x100 + step, written));
            assert_eq!(m.get("est") & 0xfff, if written == 0 { 9 << (6 * side) } else { 0 });
        }
    }
    // A stopped left side leaves the other one its own pointer.
    let pair = [in_place(ADD, 16, INCREMENT) | 1, in_place(ADD, 16, INCREMENT + 1)];
    let init = [("gateHistory", 0), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("a0l", 5), ("r0", 0x100), ("r1", 0x200)];
    let m = Machine::new(&[pair, NOP, NOP], &init, &[(0x100, 9), (0x200, 30)]).run(3);
    assert_eq!((m.get("r0"), m.get("r1")), (0x100, 0x201));
    assert_eq!((m.word(0x100), m.word(0x200)), (9, 35));
}

#[test]
fn a_sum_at_a_branch_target_reads_the_word_changed_in_the_last_slot() {
    let change = [in_place(ADD, 18, INCREMENT), NOP[1]];
    let read = [into_half(ADD, 0, 19, PLAIN + 1), NOP[1]];
    // Four slots leave one empty clock, five leave none.
    for (count, expected) in [(4, 118), (5, 107)] {
        let mut code = [NOP; 16];
        code[0] = [0x2bc910 | (count << 1), NOP[1]];
        code[count as usize] = change;
        code[10] = read;
        let init = [("a1", 20), ("r0", 0x400), ("r1", 0x400), ("a2l", 11), ("a3l", 100)];
        let m = Machine::new(&code, &init, &[(0x400, 7)]).run(2);
        assert_eq!((m.get("a0l"), m.get("r0")), (expected, 0x401));
    }
}

#[test]
fn sums_without_an_established_result_do_not_execute() {
    let conditional = into_data(ADD, 4, 1, PLAIN) | 1; // *r4 = r1 + *r0
    let port = into_half(ADD, 0, 2, PLAIN + 5); // a0l = r2 + *r5
    let step = in_place(ADD, 16, INCREMENT) | 1;
    for pair in [
        // A side that a condition can stop, before one that depends on it.
        [step, 0x31002e], // r0 = 23 beside the step
        [conditional, port],
        [port, conditional],
        [into_half(ADD, 0, 17, PLAIN) | 1, into_half(ADD, 8, 18, PLAIN + 4)],
        [into_half(ADD, 8, 18, PLAIN + 4), into_half(ADD, 0, 17, PLAIN) | 1],
        // The operands of the left side, and accumulators six and seven.
        [NOP[0], into_data(ADD, 4, 30, PLAIN)],
        [into_half(ADD, 6, 16, PLAIN), NOP[1]],
        [ADD << 18 | 0x24000 | 4 << 10 | 16 << 5 | 15 << 1, NOP[1]],
        // *r0 = *(r1+rn1) + *(r2+rn2) needs three addresses in one bank.
        [ADD << 18 | 0x3e000 | 1 << 4 | 2 << 1, NOP[1]],
    ] {
        let result = Machine::new(&[pair, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

// Narrow operations on one operand, by bits 13 to 22.
const NARROW_DEC: u32 = 0x212000;
const NARROW_NOT: u32 = 0x216000;
const NARROW_INC: u32 = 0x21a000;
const NARROW_ROL: u32 = 0x21c000;
const NARROW_ROR: u32 = 0x21e000;
const NARROW_NEG: u32 = 0x20c000;
const NARROW_ABS: u32 = 0x20e000;
const NARROW_EXP: u32 = 0x304000;
const ON_CE: u32 = 1;

/// An operation on the word at a pointer, in place: `inc(*r1++)`.
fn change_one_word(op: u32, mode: u32, pointer: u32) -> u32 {
    let form = if [NARROW_NEG, NARROW_ABS, NARROW_EXP].contains(&op) { 0xc00 } else { 0x400 };
    op | form | 6 << 6 | mode << 4 | pointer << 1
}

#[test]
fn a_word_changed_in_place_reads_and_steps_once() {
    // inc(*r1++), neg(*r5) and inc(*(r1+rn1)), as an assembler writes them.
    assert_eq!([change_one_word(NARROW_INC, 2, 1), change_one_word(NARROW_NEG, 0, 5)], [0x21a5a2, 0x20cd8a]);
    for side in 0..2 {
        let shift = 6 * side;
        for (word, start, at, next) in [
            (0x21a582, 0xffff, 0xffff, 0xffff),
            (0x21a592, 0xffff, 0xffff, 2),
            (0x21a5a2, 0xffff, 0xffff, 0),
            (0x21a5b2, 0xffff, 0xffff, 0xfffe),
            (0x21b462, 0xffff, 2, 0xffff),
        ] {
            let init = [("r1", start), ("rn1", 3), ("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
            let code = [on_side(side, word), NOP, NOP];
            let m = Machine::new(&code, &init, &[(0xffff, 4), (2, 4)]).run(2);
            assert_eq!((m.word(at), m.get("r1")), (4, next), "{word:x}");
            let m = Machine::new(&code, &init, &[(0xffff, 4), (2, 4)]).run(3);
            assert_eq!((m.word(at), m.get("r1")), (5, next), "{word:x}");
            // C, V, Z, M and E are clear, the sticky L and the other side stay.
            assert_eq!(m.get("est"), 0x7fff & !(0x3b << shift));
        }
    }
}

#[test]
fn two_changes_of_one_word_in_a_row_count_once() {
    let step = [change_one_word(NARROW_INC, 0, 1), NOP[1]];
    for (code, value) in [
        (vec![step, step, NOP, NOP], 6),
        (vec![step, NOP, step, NOP, NOP], 7),
        (vec![step, step, step, NOP, NOP], 7),
        // Four passes of a repeated single issue.
        (vec![[0x2bc004, NOP[1]], step, NOP, NOP], 7),
    ] {
        let m = Machine::new(&code, &[("r1", 0x400)], &[(0x400, 5)]);
        let issues = if code[0] == step { code.len() } else { 3 };
        assert_eq!(m.run(issues).word(0x400), value, "{code:x?}");
    }
}

#[test]
fn stored_words_follow_the_mode_that_their_operation_obeys() {
    // op, the source, ecfg, the stored word, the flags of the side
    for (op, source, mode, stored, flags) in [
        (NARROW_INC, 0x7fff, 0, 0x8000, 0x24),
        (NARROW_INC, 0x7fff, 4, 0x7fff, 0x24),
        (NARROW_INC, 0x7fff, 8, 0x7fff, 0x24),
        (NARROW_INC, 0x7fff, 0x20, 0x4000, 0x24),
        (NARROW_INC, 0x7fff, 0x24, 0x3fff, 0x24),
        (NARROW_INC, 0xffff, 0x20, 0, 0x09),
        (NARROW_DEC, 0x8000, 0, 0x7fff, 0x35),
        (NARROW_DEC, 0x8000, 8, 0x8000, 0x35),
        (NARROW_DEC, 0x8000, 0x28, 0xbfff, 0x35),
        (NARROW_DEC, 0, 0, 0xffff, 0x10),
        (NARROW_NEG, 0x8000, 8, 0x7fff, 0x24),
        (NARROW_NEG, 0, 0, 0, 0x09),
        (NARROW_ABS, 0x8000, 0, 0x8000, 0x24),
        (NARROW_ABS, 0xfff0, 0x20, 8, 0),
        (NARROW_NOT, 0xffff, 0x2c, 0, 0x08),
        (NARROW_NOT, 0x1234, 0x2c, 0xedcb, 0x10),
        (NARROW_ROL, 0x8001, 0x2c, 3, 0x01),
        (NARROW_ROR, 0x8001, 0x2c, 0xc000, 0x11),
        (NARROW_EXP, 0x0100, 0x2c, 6, 0),
        (NARROW_EXP, 0, 0, 0, 0x08),
    ] {
        // C is set before a rotation.
        let carry = u64::from([NARROW_ROL, NARROW_ROR].contains(&op));
        let init = [("r1", 0x400), ("ecfg", mode), ("est", carry)];
        let code = [[change_one_word(op, 0, 1), NOP[1]], NOP, NOP];
        let m = Machine::new(&code, &init, &[(0x400, source)]).run(3);
        assert_eq!((m.word(0x400), m.get("est")), (stored, flags), "{op:x} {source:x} mode {mode:x}");
    }
    // FFTC sees the result after SR1, before store limiting.
    for (op, source, mode, seen) in [
        (NARROW_NOT, 0xf1aa, 0x10, false),
        (NARROW_NOT, 0x0e55, 0x10, true),
        (NARROW_ROR, 0x0b21, 0x10, false),
        (NARROW_INC, 0x13aa, 0x10, true),
        (NARROW_INC, 0x13aa, 0x30, false),
    ] {
        let init = [("r1", 0x400), ("ecfg", mode), ("fftv", 3)];
        let m = Machine::new(&[[change_one_word(op, 0, 1), NOP[1]]], &init, &[(0x400, source)]).run(1);
        assert_eq!(m.get("est") >> 14 & 1 == 1, seen, "{op:x} {source:x} mode {mode:x}");
    }
}

#[test]
fn a_narrow_result_reaches_data_from_every_source() {
    // *r1 = inc(r3); *(r1+=rn1) = neg(*r6--); *r1 = exp(a2);
    // *(long*)r1 = dec(a2); a4 = ror(*(long*)r6); a4h = rol(*(r6+rn6)).
    let init = [
        ("r1", 0xffff), ("rn1", 4), ("r3", 0x1233), ("r6", 0x8100), ("rn6", 2), ("a2", 0xff80000000),
        ("a4", 0x1122334455), ("est", 1),
    ];
    let words = [(0x8100, 5), (0x8101, 0x8000), (0x8102, 0x4001)];
    for (word, stored, flags) in [(0x21a846, 0x1234, 0), (0x20d67c, 0xfffb, 0x10), (0x305814, 0, 0x09)] {
        let m = Machine::new(&[[word, NOP[1]], NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(0xffff), m.get("est")), (stored, flags), "{word:x}");
        assert_eq!((m.get("r1"), m.get("r6")), if word == 0x20d67c { (3, 0x80ff) } else { (0xffff, 0x8100) });
    }
    let m = Machine::new(&[[0x213d14, NOP[1]], NOP, NOP], &init, &words).run(3);
    // The sum leaves 32 bits: E, and L as no mode limits it.
    assert_eq!((m.word(0xffff), m.word(0), m.get("est")), (0xffff, 0x7fff, 0x35));
    let m = Machine::new(&[[0x21f88c, NOP[1]]], &init, &words).run(1);
    assert_eq!((m.get("a4"), m.get("est")), (0xffc0000002, 0x11));
    let m = Machine::new(&[[0x21d4cc, NOP[1]]], &init, &words).run(1);
    assert_eq!((m.get("a4"), m.get("est")), (0x1180034455, 0x10));
}

#[test]
fn reads_and_stores_of_one_pointer_do_not_chain_their_steps() {
    let init = [("r1", 0x400), ("rn1", 4), ("a0l", 0x55)];
    let words = [(0x400, 7), (0x401, 20)];
    for (code, first, second, next) in [
        // *r1 = inc(*r1++): both use the old pointer.
        ([0x21a062, NOP[1]], 8, 20, 0x401),
        // *(r1+=rn1) = inc(*r1++): two adders in series do not exist.
        ([0x21a262, NOP[1]], 8, 20, 0xffff),
        // a1l = *r1++ || inc(*r1)
        ([0x31a462, 0x21a582], 8, 20, 0x401),
        // *r1++ = a0l || inc(*r1): of two stores the second is one further.
        ([0x315220, 0x21a582], 0x55, 21, 0x401),
        // inc(*r1++) || dec(*r1--)
        ([0x21a5a2, 0x2125b2], 8, 19, 0x400),
    ] {
        let m = Machine::new(&[code, NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(0x400), m.word(0x401), m.get("r1")), (first, second, next), "{code:x?}");
    }
}

#[test]
fn a_guarded_increment_does_not_stop_an_independent_load() {
    let issue = [change_one_word(NARROW_INC, 2, 1) | ON_CE, 0x31a444]; // a1l = *r2
    for gate in [0, 1] {
        let init = [("ccfg1", 0x2000), ("gateHistory", gate << 6), ("est", 0x1000), ("r1", 0x400), ("r2", 0x410)];
        let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x400, 7), (0x410, 19)]).run(3);
        assert_eq!((m.get("a1l"), m.get("r1"), m.word(0x400)), (19, 0x400 + gate, 7 + gate));
    }
}

#[test]
fn a_condition_stops_the_step_before_the_result() {
    let old = 0x1122334455u64;
    let init_at = |early: u64, current: u64, side: usize| {
        [
            ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", early << (6 + side)), ("est", current << (12 + side)),
            ("r1", 0x400), ("r2", 0x8500), ("a3", old), ("a1", 0x7fff), ("r7", 9),
        ]
    };
    for side in 0..2 {
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let (stepped, ran) = (early == 1, early & current == 1);
            for (word, result) in [
                (0x21ace2 | ON_CE, 0x1122338000),  // a3l = inc(a1l)
                (0x21aee2 | ON_CE, 0x1180004455),  // a3h
                (0x213c32 | ON_CE, 0x7ffe),        // a3 = dec(a1)
                (0x20c4ce | ON_CE, 0xfffffffff7),  // a3 = neg(r7)
                (0x21a4e4 | ON_CE, 0x112233002a),  // a3l = inc(*r2++)
            ] {
                let init = init_at(early, current, side);
                let m = Machine::new(&[on_side(side, word)], &init, &[(0x8500, 41)]).run(1);
                assert_eq!(m.get("a3"), if ran { result } else { old }, "{word:x}, side {side}, {early}{current}");
                assert_eq!(m.get("r2"), 0x8500 + u64::from(stepped && word == 0x21a4e5));
                if !ran {
                    assert_eq!(m.get("est"), current << (12 + side));
                }
            }
            // inc(*r1++) and *(long*)(r1+=rn1) = neg(a1)
            let init = init_at(early, current, side);
            let code = [on_side(side, 0x21a5a2 | ON_CE), NOP, NOP];
            let m = Machine::new(&code, &init, &[(0x400, 7)]).run(3);
            assert_eq!((m.word(0x400), m.get("r1")), (7 + u64::from(ran), 0x400 + u64::from(stepped)));
            let code = [on_side(side, 0x20dc92 | ON_CE), NOP, NOP];
            let m = Machine::new(&code, &init, &[(0x400, 7), (0x401, 8)]).run(3);
            assert_eq!((m.word(0x400), m.word(0x401)), if ran { (0x8001, 0xffff) } else { (7, 8) });
        }
    }
}

#[test]
fn a_new_condition_reaches_the_result_at_one_and_the_step_at_five() {
    for channel in 0..2 {
        for (from, to) in [(0x3000, 0x2000), (0x2000, 0x3000)] {
            for distance in 1..=6 {
                // Both modes hold CE clear. Only full mode, 0x2000, stops the step.
                let mut code = vec![NOP; distance + 3];
                code[0] = [0x800000, 0xcde000 | (channel as u32) << 9 | to >> 6];
                code[distance] = on_side(channel, change_one_word(NARROW_INC, 2, 1) | ON_CE);
                let init = [
                    ("ccfg1", from as u64), ("ccfg2", from as u64), ("ctbl", 0),
                    ("gateHistory", if from == 0x2000 { 0 } else { 0xffff }), ("r1", 0x400),
                ];
                let m = Machine::new(&code, &init, &[(0x400, 7)]).run(code.len());
                let mode = if distance < 5 { from } else { to };
                assert_eq!((m.get("r1"), m.word(0x400)), (0x400 + u64::from(mode != 0x2000), 7), "{from:x} at {distance}");
            }
        }
    }
}

#[test]
fn a_change_reads_a_late_pointer_and_an_early_accumulator() {
    for distance in 1..=4 {
        // r1 = *0x8200, then inc(*r1).
        let mut code = vec![NOP; distance + 3];
        code[0] = full(MOVE, R + 1, FIXED, 0x8200);
        code[distance] = [change_one_word(NARROW_INC, 0, 1), NOP[1]];
        let words = [(0x8200, 0x500), (0x400, 7), (0x500, 70)];
        let m = Machine::new(&code, &[("r1", 0x400)], &words).run(code.len());
        assert_eq!((m.word(0x400), m.word(0x500)), if distance < 3 { (8, 70) } else { (7, 71) });
    }
    // a1l = 42; *r1 = inc(a1l) takes the new half in the next issue.
    let code = [[0x318254, NOP[1]], [0x21a862, NOP[1]], NOP, NOP];
    let m = Machine::new(&code, &[("r1", 0x400), ("a1l", 7)], &[(0x400, 0)]).run(4);
    assert_eq!(m.word(0x400), 43);
}

#[test]
fn a_change_in_the_last_slot_of_a_call_arrives_behind_the_first_callee_issue() {
    // call 0x8 {k}; the last slot is inc(*r1). The callee loads a2l twice.
    for (slots, first) in [(1, 8), (2, 8), (3, 7)] {
        let mut code = [NOP; 12];
        code[0] = [0x2b2040 | slots << 1, NOP[1]];
        code[slots as usize] = [change_one_word(NARROW_INC, 0, 1), NOP[1]];
        code[4] = [0x31a482, NOP[1]];
        code[5] = [0x31a4c2, NOP[1]];
        let init = [("r1", 0x400), ("sp", 0x8700)];
        let m = Machine::new(&code, &init, &[(0x400, 7)]).run(3);
        assert_eq!((m.get("a2l"), m.get("a3l")), (first, 8), "{slots} slots");
    }
}

#[test]
fn full_words_store_a_result_and_step_behind_both_reads() {
    // *r3++ = exp(*r1) and *(long*)r4-- = dec(a2), as an assembler writes them.
    assert_eq!(full(0xc22000, INCREMENT + 3, PLAIN + 1, 0), [0x810000, 0xc2204c]);
    assert_eq!(full(0xc22400, LONG + DECREMENT + 4, ACC + 2, 0), [0x8a0000, 0xc22572]);
    let init = [
        ("r1", 0x400), ("rn1", 0x10), ("r2", 0x8300), ("rn2", 1), ("r5", 0x8300), ("a2", 0x8000000000), ("a1l", 0x8001), ("est", 1),
    ];
    let words = [
        (0x400, 0xffff), (0x401, 0x1233), (0x402, 0x7fff), (0x8300, 9), (0x8301, 0x55), (0x8302, 0x7000), (0x8303, 0x7fff),
    ];
    // The low byte belongs to the first operand that needs one.
    for (op, place, source, low, at, low_word, high_word, r1, r2) in [
        (0xc23400, INCREMENT + 1, INCREMENT + 2, 0, 0x400, 10, 0x1233, 0x401, 0x8301),
        (0xc23000, DISPLACED + 1, DISPLACED + 2, 0x0302, 0x402, 0x8001, 0, 0x400, 0x8300),
        (0xc22400, STEP_BY + 1, STEP_BY + 2, 0x0203, 0x400, 8, 0x1233, 0x403, 0x8302),
        (0xc23400, INDEXED + 1, INDEXED + 2, 0, 0x410, 0x56, 0, 0x400, 0x8300),
        (0xc23400, INCREMENT + 1, INCREMENT + 1, 0, 0x400, 0, 0x1233, 0xffff, 0x8300),
        (0xc23400, PLAIN + 1, INCREMENT + 1, 0, 0x400, 0, 0x1233, 0x401, 0x8300),
        (0xc23000, FIXED, R + 1, 0x400, 0x400, 0xfc00, 0x1233, 0x400, 0x8300),
        (0xc22c00, INCREMENT + 1, R + 1, 0, 0x400, 0xfbff, 0x1233, 0x401, 0x8300),
        // A word into a long rotates its sign through C at bit 16.
        (0xc23800, LONG + 1, LOW + 1, 0, 0x400, 2, 0xffff, 0x400, 0x8300),
        (0xc22800, LONG + 1, ACC + 2, 0, 0x400, 0, 0, 0x400, 0x8300),
        // A wide number leaves bits 31-16 in a word.
        (0xc23000, PLAIN + 1, LONG + 5, 0, 0x400, 0xffaa, 0x1233, 0x400, 0x8300),
    ] {
        let code = [full(op, place, source, low), NOP, NOP];
        let m = Machine::new(&code, &init, &words).run(3);
        let high_word = if at == 0x410 || at == 0x402 { m.word(at + 1) } else { high_word };
        assert_eq!((m.word(at), m.word(at + 1)), (low_word, high_word), "{op:x} {place:x} {source:x}");
        assert_eq!((m.get("r1"), m.get("r2")), (r1, r2), "{op:x} {place:x} {source:x}");
    }
}

#[test]
fn full_words_change_a_word_or_a_long_in_place() {
    const HERE: u32 = 0x86;
    for (value, at, next) in [
        (INCREMENT + 1, 0x7ffe, 0x7fff), (STEP_BY + 1, 0x7ffe, 0x8001), (DISPLACED + 1, 0x8001, 0x7ffe), (FIXED, 3, 0x7ffe),
    ] {
        for (long, stored) in [(0, (0, 0x7fff)), (LONG, (0, 0x8000))] {
            let mut issue = full(0xc23400, HERE, value | long, 3);
            let words = [(at, 0xffff), (at + 1, 0x7fff)];
            let next = if long != 0 && value < FIXED && value < DISPLACED { next + 1 } else { next };
            let m = Machine::new(&[issue, NOP, NOP], &[("r1", 0x7ffe)], &words).run(3);
            assert_eq!((m.word(at), m.word(at + 1), m.get("r1")), (stored.0, stored.1, next), "{value:x}");
            // The next issue still reads the old word.
            let m = Machine::new(&[issue, full(MOVE, LOW, FIXED, at as u32)], &[("r1", 0x7ffe)], &words).run(2);
            assert_eq!(m.get("a0l"), 0xffff);
            // ifexe(ce2), stopped in EX and in D1.
            issue[0] = issue[0] & 0x3fffff | 0x400000;
            for (gate, step) in [(0xffff, next), (0, 0x7ffe)] {
                let init = [("r1", 0x7ffe), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("gateHistory", gate), ("est", 0x1000)];
                let m = Machine::new(&[issue, NOP, NOP], &init, &words).run(3);
                assert_eq!((m.word(at), m.word(at + 1), m.get("r1"), m.get("est")), (0xffff, 0x7fff, step, 0x1000));
            }
        }
    }
}

#[test]
fn unary_words_without_an_established_result_do_not_execute() {
    let gated = 0x21ace2 | ON_CE; // ifexe(ce1) a3l = inc(a1l)
    for word in [
        [NOP[1], 0x21cc62],                 // the right side has no rotator
        [NOP[1], change_one_word(NARROW_ROR, 0, 1)],
        [NOP[1], change_one_word(NARROW_EXP, 0, 1)],
        [0x21a5c0, NOP[1]],                 // reserved half 7
        [0x21a7c0, NOP[1]],
        [0x20e83c, NOP[1]],                 // no register 30
        [gated, 0x31a2c0],                  // a3h beside a gated a3l
        [0x31a2c0, gated],
        [gated, 0x21bc30],
        [0x20c4ce | ON_CE, 0x31a008],       // full mode can free the port of r7 for r4
        [0x213d14, 0x315220],               // a long and a third stored word
        [0x213d14, 0x31a442],               // a long needs both address units of its bank
        full(0xc22000, LONG + 1, LOW, 0),   // exp has no long destination
        full(0xc23400, PLAIN, 0x8f, 3),     // nor does a store take a literal
        full(0xc23400, 0x86, ACC, 0),
        full(0xc23400, 0x87, PLAIN, 0),
        full(0xc23400, FIXED, FIXED, 0x400), // one field, two uses
        full(0xc23400, FIXED, DISPLACED + 1, 0x400),
        full(0xc23400, STEP_BY + 1, INCREMENT + 1, 1),
        full(0xc23400, LONG + 1, LONG + 2, 0),
    ] {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

/// A sum of registers alone: its word, the bank of its destination (40 or 16 bits) and its two sources.
struct RegisterSum {
    word: fn(u32) -> u32,
    result: &'static str,
    half: bool,
    sources: [&'static str; 2],
}

const REGISTER_SUMS: [RegisterSum; 5] = [
    RegisterSum { word: |op| op << 18 | 0xc3 << 10 | 1 << 4 | 2 << 1, result: "a0", half: false, sources: ["a1", "a2"] },
    RegisterSum { word: |op| op << 18 | 0x65 << 11 | 8 << 7 | 1 << 4 | 2 << 1, result: "a0h", half: true, sources: ["a1", "a2"] },
    RegisterSum { word: |op| op << 18 | 0x2b << 12 | 1 << 6 | 5 << 1, result: "a0", half: false, sources: ["a1", "r5"] },
    RegisterSum { word: |op| op << 18 | 0x14 << 13 | 9 << 6 | 10 << 1, result: "a0", half: false, sources: ["a1h", "rn2"] },
    RegisterSum { word: |op| op << 18 | 8 << 14 | 24 << 5 | 1 << 1, result: "a0l", half: true, sources: ["a0h", "a1l"] },
];

/// The documented sum: exact, with the carry of an adder of 40 bits. The result, and C V L Z M E in the order of est.
fn documented_sum(op: u32, form: &RegisterSum, raw: [u64; 2], carry: u64, limit: bool) -> (u64, u64) {
    let ones = (1i128 << 40) - 1;
    let words = form.half && form.sources[0].len() == 3;
    let at = if words { 16 } else { 0 };
    let [mut a, mut b] = [0, 1].map(|n| {
        let bits = if form.sources[n].len() == 2 && form.sources[n].starts_with('a') { 40 } else { 16 };
        (i128::from(raw[n]) << (128 - bits) >> (128 - bits)) << at
    });
    if op == 1 || op == 3 || op == 7 {
        std::mem::swap(&mut a, &mut b);
    }
    let unit = 1i128 << at;
    let taken = i128::from(carry) * unit;
    let (value, sum) = match op {
        0 | 1 => (a - b, (a & ones) + (-b - unit & ones) + unit),
        2 | 3 => (a - b - unit + taken, (a & ones) + (-b - unit & ones) + taken),
        4 => (a + b, (a & ones) + (b & ones)),
        5 => (a + b + taken, (a & ones) + (b & ones) + taken),
        _ => (a + b.abs(), (a & ones) + (b.abs() & ones)),
    };
    let low = value << 88 >> 88;
    let high = value >> 31 & 0x1ff;
    let (overflow, extended) = (low != value, high != 0 && high != 0x1ff);
    let mut result = value;
    let mut limited = !limit && (overflow || form.half && extended);
    if limit && (value >> 31 & 1) != (value >> 32 & 1) {
        result = if low < 0 { -0x8000_0000 } else { 0x7fff_ffff };
        limited = true;
    }
    let zero = if form.half { low >> 16 == 0 } else { low == 0 };
    let flags = u64::from(sum >> 40 & 1 != 0) | u64::from(overflow) << 1 | u64::from(limited) << 2
        | u64::from(zero) << 3 | u64::from(low < 0) << 4 | u64::from(extended) << 5;
    let result = if form.half { result >> 16 & 0xffff } else { result & ones };
    (result as u64, flags)
}

#[test]
fn register_sums_agree_with_an_adder_of_forty_bits() {
    let wide = [0, 1, 0xffffffffff, 0x7fffffff, 0x80000000, 0xff80000000, 0x7fffffffff, 0x8000000000, 0x123456789a];
    let word = [0, 1, 0xffff, 0x7fff, 0x8000, 0x1234];
    for form in &REGISTER_SUMS {
        let values = form.sources.map(|name| if name.len() == 2 && name.starts_with('a') { &wide[..] } else { &word[..] });
        for op in 0..8 {
            for (side, carry, limit) in [(0, 0, false), (0, 1, true), (1, 0, true), (1, 1, false)] {
                let shift = 6 * side;
                let word = (form.word)(op);
                let mut m = Machine::new(&[on_side(side, word)], &[], &[]);
                for &a in values[0] {
                    for &b in values[1] {
                        // The other side holds the opposite carry.
                        let est = carry << shift | (1 - carry) << (6 - shift);
                        let init = [("ecfg", if limit { 4 } else { 0 }), ("a0", 0), (form.sources[0], a), (form.sources[1], b), ("est", est)];
                        for (name, value) in init {
                            m.state.borrow_mut().set_value_by_name(name, value).unwrap();
                        }
                        m = m.run(1);
                        let (value, flags) = documented_sum(op, form, [a, b], carry, limit);
                        assert_eq!(
                            (m.get(form.result), m.get("est")), (value, est & !(0x3f << shift) | flags << shift),
                            "op {op} of {:?} into {}: {a:x} {b:x}, carry {carry}, limit {limit}, side {side}", form.sources, form.result
                        );
                    }
                }
            }
        }
    }
}

const GUARDED_OPS: [u32; 11] = [0, 1, 2, 3, 4, 5, 6, 7, 0x18, 0x1a, 0x1b];
const GUARDED_SOURCES: [(&str, u64); 8] = [
    ("a0", 0x0011110022), ("a1", 0x0001230456), ("a2", 0x0000050006), ("r5", 0x21), ("rn2", 0x43), ("ecfg", 0), ("a5", 9), ("r1", 0x400),
];

fn guarded_forms() -> impl Iterator<Item = (u32, u32)> {
    // Logic has no form of an accumulator and a word.
    (0..REGISTER_SUMS.len() as u32).flat_map(|form| GUARDED_OPS.map(|op| (form, op))).filter(|&(form, op)| form != 2 || op < 8)
}

#[test]
fn a_guarded_sum_of_registers_needs_both_stages_and_leaves_its_partner_alone() {
    for (form, op) in guarded_forms() {
        let word = (REGISTER_SUMS[form as usize].word)(op);
        for side in 0..2 {
            for case in 0..4 {
                let (early, current) = (case & 1 != 0, case & 2 != 0);
                let (mut d1, mut ex) = ([!early; 2], [!current; 2]);
                (d1[side], ex[side]) = (early, current);
                let mut init = guarded_state(0x2000, d1, ex).to_vec();
                init.extend(GUARDED_SOURCES);
                // The partner loads a5l through its own pointer.
                let run = |word| {
                    let mut pair = [0x31a562; 2];
                    pair[side] = word;
                    let m = Machine::new(&[pair], &init, &[(0x400, 0x8abc)]).run(1);
                    ["a0", "a1", "a2", "a5", "r1", "r5", "rn2", "est"].map(|name| m.get(name))
                };
                let expected = run(if early && current { word } else { NOP[0] });
                assert_eq!(run(word | 1), expected, "{word:x} on side {side}, D1 {early}, EX {current}");
            }
        }
    }
}

#[test]
fn a_guarded_sum_of_registers_meets_its_condition_at_one_and_at_five() {
    for (form, op) in guarded_forms().filter(|&(_, op)| op == 4 || op == 5 || op == 0x1b) {
        let word = (REGISTER_SUMS[form as usize].word)(op);
        for side in 0..2usize {
            for full in [false, true] {
                for opens in [false, true] {
                    let mode = if full { 0x2000 } else { 0x3000 };
                    let set = [0x800000 | if opens { 0xff } else { 0 }, 0xcde000 | (side as u32) << 9 | mode >> 6];
                    let mut init = vec![
                        ("ccfg1", u64::from(mode)), ("ccfg2", u64::from(mode)), ("ctbl", if opens { 0 } else { 0xffff }),
                        ("est", if opens { 0 } else { 0x3000 }), ("gateHistory", if full && opens { 0 } else { 0xffff }),
                    ];
                    init.extend(GUARDED_SOURCES);
                    let result = |code: &[[u32; 2]], count| {
                        let m = Machine::new(code, &init, &[]).run(count);
                        (m.get("a0"), m.get("est") & 0xfff)
                    };
                    for distance in [1, 4, 5] {
                        let run = |word| {
                            let mut code = vec![NOP; distance + 1];
                            (code[0], code[distance]) = (set, on_side(side, word));
                            result(&code, distance + 1)
                        };
                        let made = opens && (!full || distance >= 5);
                        assert_eq!(run(word | 1), run(if made { word } else { NOP[0] }), "{word:x}, side {side}, full {full}, opens {opens}, +{distance}");
                    }
                    // goto 10 without slots: four clocks between it and its target.
                    let run = |word| {
                        let mut code = [NOP; 12];
                        code[0] = set;
                        code[1] = [0x2b0000 | 8 << 3, NOP[1]];
                        code[5] = on_side(side, word);
                        result(&code, 3)
                    };
                    assert_eq!(run(word | 1), run(if opens { word } else { NOP[0] }), "{word:x} behind a jump, side {side}, full {full}, opens {opens}");
                }
            }
        }
    }
}

#[test]
fn a_guarded_sum_of_registers_refuses_a_shared_result_or_port() {
    let sum = |form: usize, op| (REGISTER_SUMS[form].word)(op) | 1;
    for (form, op) in guarded_forms() {
        let word = sum(form as usize, op);
        for pair in [[word, 0x31aa02], [0x31aa02, word], [word, word], [word, 0x31d044 | 1]] {
            let mut machine = Machine::new(&[pair, NOP, NOP], &[], &[]);
            let result = machine.enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
        }
    }
    // rn2 on both sides, one of them guarded: a3l = rn2 beside a0 = a1h + rn2.
    for pair in [[sum(3, 4), 0x31a0d4], [0x31a0d4, sum(3, 4)]] {
        let mut machine = Machine::new(&[pair, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

// Codes 0 to 19 test the flags of side one, 32 to 51 those of side two.
fn trace(code: u32) -> u32 {
    0x302c00 | code << 1
}
fn transfer_condition(code: u32, est: u64) -> bool {
    let flag = |bit: u32| est >> (bit + 6 * (code >> 5)) & 1 == 1;
    let (carry, less, zero) = (flag(0), flag(4) != flag(1), flag(3));
    match code & 31 {
        0 | 11 => carry,
        1 | 19 => !carry,
        2 => flag(1),
        3 => !flag(1),
        4 => flag(5),
        5 => !flag(5),
        6 => flag(2),
        7 => !flag(2),
        8 => est >> (12 + (code >> 5)) & 1 == 1,
        9 => est >> (12 + (code >> 5)) & 1 == 0,
        10 => !less,
        12 => !less && !zero,
        13 => carry && !zero,
        14 => zero,
        15 => !zero,
        16 => less || zero,
        17 => !carry || zero,
        18 => less,
        _ => unreachable!(),
    }
}

#[test]
fn trace_shifts_each_transfer_condition_into_the_history_of_its_side() {
    // Nothing here changes the flags, so one program shifts in 16 conditions.
    let codes: Vec<u32> = (0..20).chain(32..52).collect();
    for est in [0, 0x3fff, 0x1ad9, 0x2526, 0x1411, 0x2082, 0x1249, 0x2492] {
        let init = [("est", est), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("btr1", 0xc001), ("btr2", 0x4002)];
        for codes in codes.chunks(16) {
            let shifted = |old: u64| codes.iter().fold(old, |old, &code| old << 1 & 0xffff | u64::from(transfer_condition(code, est)));
            let left: Vec<_> = codes.iter().map(|&code| [trace(code), NOP[1]]).collect();
            let m = Machine::new(&left, &init, &[]).run(codes.len());
            assert_eq!((m.get("btr1"), m.get("btr2"), m.get("est")), (shifted(0xc001), 0x4002, est), "{codes:?} {est:x}");
            let right: Vec<_> = codes.iter().map(|&code| [NOP[0], trace(code)]).collect();
            let m = Machine::new(&right, &init, &[]).run(codes.len());
            assert_eq!((m.get("btr1"), m.get("btr2")), (0xc001, shifted(0x4002)), "{codes:?} {est:x}");
        }
    }
}

#[test]
fn trace_misses_the_flags_of_its_own_issue_and_feeds_the_next_one() {
    // addl(a0, r0) clears z1, then a1l = btr1 stands directly behind.
    let init = [("a0", 0), ("r0", 5), ("est", 8), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("btr1", 0), ("btr2", 0)];
    let m = Machine::new(&[[0x300800, trace(14)], [trace(14), NOP[1]]], &init, &[]).run(2);
    assert_eq!((m.get("btr2"), m.get("btr1"), m.get("est") & 8), (1, 0, 0));
    // A plain jump does not use the condition wires.
    let init = [("est", 8), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("btr1", 0), ("btr2", 0)];
    let m = Machine::new(&[[0x2b0020, trace(14)], NOP, NOP, NOP, NOP], &init, &[]).run(1);
    assert_eq!((m.get("btr2"), m.cpu.get_execute_address().get_offset()), (1, 12));
    // In dynamic mode the condition of this issue is already looked up.
    let init = [("est", 8), ("ccfg1", 0x1800), ("ccfg2", 0x1800), ("ctbl", 0xf0), ("btr1", 0), ("btr2", 0)];
    let m = Machine::new(&[[trace(8), NOP[1]]], &init, &[]).run(1);
    assert_eq!(m.get("btr1"), 1);
}

#[test]
fn two_traces_share_the_condition_of_both_codes() {
    let codes = [(47, 15), (15, 47), (14, 13), (46, 33), (12, 10), (51, 40), (8, 9)];
    let program = codes.map(|(left, right)| [trace(left), trace(right)]);
    for est in [0, 0x3fff, 0x1ad9, 0x2526, 0x0249, 0x1000] {
        let bits = codes.iter().fold(0, |old, (left, right)| old << 1 | u64::from(transfer_condition(left & right, est)));
        let init = [("est", est), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("btr1", 1), ("btr2", 2)];
        let m = Machine::new(&program, &init, &[]).run(codes.len());
        assert_eq!((m.get("btr1"), m.get("btr2")), (0x80 | bits, 0x100 | bits), "{est:x}");
    }
}

#[test]
fn a_guarded_trace_needs_its_condition_in_d1_and_ex() {
    for (side, name) in [(0, "btr1"), (1, "btr2")] {
        let issue = |word: u32| if side == 0 { [word, NOP[1]] } else { [NOP[0], word] };
        for (mode, early, current) in [(0x3000, 1, 0), (0x3000, 1, 1), (0x2000, 0, 1), (0x2000, 1, 0), (0x2000, 1, 1)] {
            let init = [
                ("est", 8 | current << (12 + side)), ("ccfg1", mode), ("ccfg2", mode),
                ("gateHistory", early << (6 + side)), ("btr1", 0), ("btr2", 0),
            ];
            let m = Machine::new(&[issue(trace(14) | 1)], &init, &[]).run(1);
            assert_eq!(m.get(name), early & current, "side {side} mode {mode:x} {early} {current}");
        }
    }
}

#[test]
fn a_trace_in_a_delay_issue_keeps_the_pending_decision() {
    // if (ce1) goto 6 {1}, with the opposite condition traced in the slot.
    for (est, target) in [(0x1000, 6), (0, 4)] {
        let init = [("est", est), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("btr1", 0), ("btr2", 0)];
        let m = Machine::new(&[[0x281019, NOP[1]], [trace(9), NOP[1]], NOP, NOP, NOP], &init, &[]).run(1);
        assert_eq!(m.get("btr1"), u64::from(est == 0));
        assert_eq!(m.cpu.get_execute_address().get_offset(), target * 3);
    }
}

#[test]
fn traces_without_an_established_effect_do_not_execute() {
    let guarded = |channels: u32, always: u32| [always << 22 | 0xf0, 0xcde0c0 | channels << 9];
    let mut refused = vec![
        [trace(27), NOP[1]],            // the input pins
        [NOP[0], trace(20) | 1],
        [trace(28), NOP[1]],            // no condition
        [trace(52), NOP[1]],
        [trace(1) | 1, trace(0)],       // a guard on one of two
        [trace(1), trace(0) | 1],
        [trace(1), 0x281018],           // beside a conditional transfer
        [0x281018, trace(1)],
    ];
    refused.extend((0..4).flat_map(|channels| [guarded(channels, 0), guarded(channels, 1)]));
    for issue in refused {
        let mut m = Machine::new(&[issue], &[], &[]);
        assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{issue:x?}");
    }
}

/// Both channels in full mode, with their conditions now and five issues ago.
fn held_conditions(side: usize, early: bool, current: bool) -> [(&'static str, u64); 5] {
    // The other channel says the opposite.
    let pair = |on: bool| if on { 1 << side } else { 2 >> side };
    [("ccfg1", 0x2000), ("ccfg2", 0x2000), ("ctbl", 0), ("est", 0xfff | pair(current) << 12), ("gateHistory", pair(early) << 6)]
}

const STAGES: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

/// Clears of a0 to a5 in one word: 0 keeps, 1 writes 0, 2 writes 0x8000.
fn clears(selectors: [u32; 6]) -> u32 {
    selectors.iter().fold(0, |word, how| word << 2 | how) << 1 | 0x2d8000
}

#[test]
fn btr_x_and_ff_take_a_word_without_flags() {
    let init = [
        ("a1l", 0x8123), ("a4h", 0x4567), ("r1", 0x400), ("rn1", 3), ("pacfg", 0),
        ("btr1", 9), ("btr2", 9), ("x1", 9), ("x2", 9), ("ff1", 9), ("ff2", 9),
    ];
    let data = [(0x400, 0x8ace), (0x403, 0x42)];
    let names = ["btr1", "btr2", "x1", "x2", "ff1", "ff2"];
    // The word, the register on each side, its value and r1 after the step. Only btr waits for EX.
    for (word, target, value, next) in [
        (0x31abc2, ["btr1", "btr2"], 0x8123, 0x400), // btr = a1l
        (0x31abd8, ["btr1", "btr2"], 0x4567, 0x400), // btr = a4h
        (0x31a782, ["btr1", "btr2"], 0x8ace, 0x400), // btr = *r1
        (0x31a7a2, ["btr1", "btr2"], 0x8ace, 0x401), // btr = *r1++
        (0x31ace2, ["btr1", "btr2"], 0x42, 0x400),   // btr = *(r1+rn1)
        (0x31a7c2, ["x1", "x2"], 0x8ace, 0x400),     // x = *r1
        (0x31a7f2, ["x1", "x2"], 0x8ace, 0x3ff),     // x = *r1--
        (0x31acf2, ["x1", "x2"], 0x42, 0x400),       // x = *(r1+rn1)
        (0x31ac62, ["ff1", "ff1"], 0x42, 0x400),     // ff1 = *(r1+rn1)
        (0x31ac72, ["ff2", "ff2"], 0x42, 0x400),
    ] {
        for side in 0..2 {
            let check = |m: &Machine, wrote: bool, stepped: bool, est: u64, what: &str| {
                for name in names {
                    let expected = if wrote && name == target[side] { value } else { 9 };
                    assert_eq!(m.get(name), expected, "{name} after {word:x} on side {side}, {what}");
                }
                let expected = (if stepped { next } else { 0x400 }, est);
                assert_eq!((m.get("r1"), m.get("est")), expected, "{word:x} on side {side}, {what}");
            };
            let always = [&init[..], &[("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)]].concat();
            check(&Machine::new(&[on_side(side, word)], &always, &data).run(1), true, true, 0x7fff, "always");
            for (early, current) in STAGES {
                let state = held_conditions(side, early, current);
                let m = Machine::new(&[on_side(side, word | 1)], &[&init[..], &state].concat(), &data).run(1);
                let wrote = early && (current || !target[0].starts_with("btr"));
                check(&m, wrote, early, state[3].1, &format!("D1 {early}, EX {current}"));
            }
        }
    }
}

#[test]
fn btr_and_x_are_new_in_the_next_issue() {
    for side in 0..2 {
        // btr = a1l beside a1l = *r1 reads the old half, one issue later the new one.
        let mut code = [on_side(side, 0x31abc2); 2];
        code[0][1 - side] = 0x31a442;
        let init = [("a1l", 5), ("r1", 0x400), ("btr1", 9), ("btr2", 9)];
        let name = ["btr1", "btr2"][side];
        assert_eq!(Machine::new(&code, &init, &[(0x400, 7)]).run(1).get(name), 5);
        assert_eq!(Machine::new(&code, &init, &[(0x400, 7)]).run(2).get(name), 7);
        // *r1 = a1l, two loads of *r1 and a copy behind each: the first load still finds the old word.
        for (load, copy) in [(0x31a782, 0x31aa5c), (0x31a7c2, 0x31aa5e)] {
            let code = [0x315022, load, copy, load, copy + 0x20].map(|word| on_side(side, word));
            let m = Machine::new(&code, &init, &[(0x400, 7)]).run(5);
            assert_eq!((m.get("a2l"), m.get("a3l")), (7, 5), "{load:x} on side {side}");
        }
    }
    // btr1 = *r1++ || btr2 = *r1++: the right side reads the next word.
    let data = [(0x400, 7), (0x401, 11)];
    let m = Machine::new(&[[0x31a7a2, 0x31a7a2]], &[("r1", 0x400)], &data).run(1);
    assert_eq!((m.get("btr1"), m.get("btr2"), m.get("r1")), (7, 11, 0x402));
    // x beside ff is fine. x and minmax have one path for both sides.
    let m = Machine::new(&[[0x31a7c2, 0x31a58a]], &[("r1", 0x400), ("r5", 0x401)], &data).run(1);
    assert_eq!((m.get("x1"), m.get("ff1")), (7, 11));
    for pair in [
        [0x31a7c2, 0x31a7ca], [0x31acf2, 0x31a7ca], [0x31a7c3, 0x31a7ca],
        [0x31a7c2, 0x312e8a], [0x312e8a, 0x31a7c2], // minmax = *r5
        [0x31ac62, 0x31a58a], [0x31a582, 0x31ac6a], // ff1 twice
    ] {
        let result = Machine::new(&[pair], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn an_accumulator_takes_a_bound_or_offset_with_its_sign() {
    for side in 0..2 {
        for (code, name, kept) in BOUNDS.into_iter().chain([(MINMAX, "minmax", 0xffff)]) {
            let word = 0x9abc & kept;
            let negative = word >> 15;
            let changed = |est: u64| est & !(0x3b << (6 * side)) | (negative * 0x10) << (6 * side);
            // a0 = the register, a0h = the register.
            for (whole, value) in [(true, (word | negative * 0xffffff0000) & 0xffffffffff), (false, 0x1200005678 | word << 16)] {
                let move_ = if whole { 0x31d000 | code << 1 } else { word_move(HALF_REG, 8, code) };
                let init = [("a0", 0x1234565678), (name, word)];
                let always = [&init[..], &[("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)]].concat();
                let m = Machine::new(&[on_side(side, move_)], &always, &[]).run(1);
                assert_eq!((m.get("a0"), m.get("est")), (value, changed(0x7fff)), "{move_:x} on side {side}");
                for (early, current) in STAGES {
                    let state = held_conditions(side, early, current);
                    let m = Machine::new(&[on_side(side, move_ | 1)], &[&init[..], &state].concat(), &[]).run(1);
                    let est = state[3].1;
                    let expected = if early && current { (value, changed(est)) } else { (0x1234565678, est) };
                    assert_eq!((m.get("a0"), m.get("est")), expected, "{move_:x} on side {side}, D1 {early}, EX {current}");
                }
            }
        }
    }
    // rm0 and r1 share a port: both sides read zero. A condition on the left leaves the port open.
    let init = [("rm0", 6), ("r1", 5), ("a0", 9), ("a1", 9)];
    let m = Machine::new(&[[0x31d024, 0x31d102]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (0, 0));
    for pair in [[0x31d025, 0x31d102], [word_move(HALF_REG, 0, 18) | 1, 0x31d102], [0x31d020, 0x31d102]] {
        let result = Machine::new(&[pair], &init, &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

#[test]
fn unsigned_moves_fill_the_accumulator_with_zeros_and_test_the_word() {
    let moves = [
        (0x30a022, 0x9001, 0, 0x400), // rl2
        (0x30a02c, 0xabc, 0, 0x400),  // rm4
        (0x30a030, 0xfff1, 0, 0x400), // rf0
        (0x30a038, 0, 8, 0x400),      // rf4
        (0x30a034, 0x8765, 0, 0x400), // minmax
        (0x30a08c, 0x1abc, 0, 0x400), // intbase
        (0x30a802, 0x8ace, 0, 0x400), // *r1
        (0x30a812, 0x8ace, 0, 0x403), // *(r1+=rn1)
        (0x30a822, 0x8ace, 0, 0x401), // *r1++
        (0x30a832, 0x8ace, 0, 0x3ff), // *r1--
        (0x30ac02, 0, 8, 0x400),      // *(r1+rn1)
    ];
    for side in 0..2 {
        for (word, value, flags, next) in moves {
            let registers = [
                ("rl2", 0x9001), ("rm4", 0xabc), ("rf0", 0xfff1), ("rf4", 0), ("minmax", 0x8765), ("intbase", 0x1abc),
                ("a0", 0x1234567890), ("r1", 0x400), ("rn1", 3),
            ];
            let words = [(0x400, 0x8ace), (0x403, 0)];
            let changed = |est: u64| est & !(0x3b << (6 * side)) | flags << (6 * side);
            let init = [&registers[..], &[("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)]].concat();
            let m = Machine::new(&[on_side(side, word)], &init, &words).run(1);
            assert_eq!((m.get("a0"), m.get("est"), m.get("r1")), (value, changed(0x7fff), next), "{word:x} on side {side}");
            for (early, current) in STAGES {
                let state = held_conditions(side, early, current);
                let init = [&registers[..], &state].concat();
                let m = Machine::new(&[on_side(side, word | 1)], &init, &words).run(1);
                let est = state[3].1;
                let result = if early && current { (value, changed(est)) } else { (0x1234567890, est) };
                assert_eq!((m.get("a0"), m.get("est")), result, "{word:x} on side {side}, D1 {early}, EX {current}");
                assert_eq!(m.get("r1"), if early { next } else { 0x400 }, "{word:x} on side {side}, D1 {early}, EX {current}");
            }
        }
    }
}

#[test]
fn an_unsigned_literal_reaches_a_window_register_in_the_next_issue() {
    for (index, name) in ["rl0", "rl2", "rm0", "rm2", "rl4", "rl6", "rm4", "rm6"].into_iter().enumerate() {
        let word = 0x3080f2 | (index as u32) << 9;
        for side in 0..2 {
            let m = Machine::new(&[on_side(side, word)], &[(name, 5), ("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)], &[]).run(1);
            assert_eq!((m.get(name), m.get("est")), (0x79, 0x7fff), "{name} on side {side}");
            // The write comes before EX: only D1 can stop it.
            for (early, current) in STAGES {
                let init = [&held_conditions(side, early, current)[..], &[(name, 5)]].concat();
                let m = Machine::new(&[on_side(side, word | 1)], &init, &[]).run(1);
                assert_eq!(m.get(name), if early { 0x79 } else { 5 }, "{name} on side {side}, D1 {early}, EX {current}");
            }
        }
    }
    // rm0 = 7 beside *r1++ and one issue before it, with r1 at the end of a window of four words.
    let init = [("r1", 0x103), ("rl0", 0x100), ("rm0", 3), ("pacfg", 0xc)];
    let step = 0x31a422;
    for pair in [[step, 0x30840e], [0x30840e, step]] {
        assert_eq!(Machine::new(&[pair], &init, &[(0x103, 1)]).run(1).get("r1"), 0x100);
    }
    assert_eq!(Machine::new(&[[0x30840e, NOP[1]], [step, NOP[1]]], &init, &[(0x103, 1)]).run(2).get("r1"), 0x104);
    // pop(rm0); rm0 = 7; a1 = (unsigned)rm0; a2 = (unsigned)rm0. The pop still lands behind the literal.
    let code = [[0x302624, NOP[1]], [0x30840e, NOP[1]], [0x30a124, NOP[1]], [0x30a224, NOP[1]]];
    let m = Machine::new(&code, &[("sp", 0x800), ("rm0", 3)], &[(0x801, 5)]).run(4);
    assert_eq!((m.get("a1"), m.get("a2"), m.get("rm0")), (7, 5, 5));
}

#[test]
fn unsigned_moves_read_pending_words_and_ports_like_signed_ones() {
    // pop(rl0) is old for two issues.
    let read = [0x30a120, NOP[1]];
    for (distance, value) in [(1, 9), (2, 9), (3, 0x8005)] {
        let mut code = [[0x302620, NOP[1]], NOP, NOP, NOP];
        code[distance] = read;
        let m = Machine::new(&code, &[("sp", 0x800), ("rl0", 9)], &[(0x801, 0x8005)]).run(4);
        assert_eq!(m.get("a1"), value, "+{distance}");
    }
    // *r1 = a1l, then a0 and a2 from the same word: old for one issue.
    let code = [[0x315022, NOP[1]], [0x30a802, NOP[1]], [NOP[0], 0x30a882]];
    let init = [("r1", 0x400), ("a1l", 0x9000), ("ecfg", 0)];
    let m = Machine::new(&code, &init, &[(0x400, 0xffff)]).run(3);
    assert_eq!((m.get("a0"), m.get("a2")), (0xffff, 0x9000));
    // rm0 and r1 share a port, and so do minmax and minmax: both sides read zero.
    let init = [("rm0", 6), ("r1", 5), ("minmax", 4), ("rm4", 3), ("a0", 9), ("a1", 9), ("est", 0)];
    for (pair, values, est) in [
        ([0x30a024, 0x30a102], (0, 0), 0x208),
        ([0x30a034, 0x30a134], (0, 0), 0x208),
        ([0x30a024, 0x30a12c], (6, 3), 0),
    ] {
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("a1")), values, "{pair:x?}");
        assert_eq!(m.get("est") & 0xfff, est, "{pair:x?}");
    }
    // a0l = *r1++ || ifexe(ce2) a1 = (unsigned)*r1++: the second load follows the step of the first.
    for (early, current) in STAGES {
        let init = [&held_conditions(1, early, current)[..], &[("r1", 0x400), ("a1", 9), ("pacfg", 0)]].concat();
        let m = Machine::new(&[[0x31a422, 0x30a863]], &init, &[(0x400, 0x11), (0x401, 0x8022)]).run(1);
        assert_eq!((m.get("a0l"), m.get("a1")), (0x11, if early && current { 0x8022 } else { 9 }));
        assert_eq!(m.get("r1"), 0x401 + u64::from(early));
    }
}

#[test]
fn an_unsigned_load_counts_as_a_read_only_if_it_runs() {
    let long = long_load(1, 0, 1);
    for other in [0x30a808, 0x30ac08] {
        for (far, pair) in [(false, [long, other]), (false, [other, long]), (true, [long, other])] {
            let at = if far { 0x8500 } else { 0x500 };
            let init = [("r1", 0x400), ("r4", at), ("rn4", 0), ("a0", 9)];
            let mut m = Machine::new(&[pair], &init, &[(0x400, 1), (0x401, 2), (at, 0x8003)]);
            m.enter(0).unwrap();
            let result = m.cpu.execute_instruction();
            assert_eq!(result.is_ok(), far, "{pair:x?}");
            assert_eq!(m.get("a0"), if far { 0x8003 } else { 9 });
        }
        // Full mode stops the third read. A condition that only EX sees does not.
        for (early, current) in STAGES {
            let init = [&held_conditions(1, early, current)[..], &[("r1", 0x400), ("r4", 0x500), ("rn4", 0), ("a0", 9)]].concat();
            let mut m = Machine::new(&[[long, other | 1]], &init, &[(0x400, 1), (0x401, 2), (0x500, 3)]);
            m.enter(0).unwrap();
            assert_eq!(m.cpu.execute_instruction().is_ok(), !early, "{other:x}, EX {current}");
        }
    }
}

#[test]
fn a_clear_writes_all_forty_bits_after_its_partner_has_read() {
    assert_eq!(clears([0, 0, 2, 1, 0, 2]), 0x2d8124); // clr(a3), clrr(a2,a5)
    let names = ["a0", "a1", "a2", "a3", "a4", "a5"];
    let old = |n: usize| 0x8765432100 + n as u64;
    let accumulators: Vec<_> = names.iter().enumerate().map(|(n, name)| (*name, old(n))).collect();
    for selectors in [[1, 0, 0, 0, 0, 0], [0, 2, 0, 0, 0, 0], [1, 2, 1, 2, 1, 2], [2, 0, 0, 1, 0, 2]] {
        let word = clears(selectors);
        let after = |n: usize, runs: bool| match selectors[n] {
            1 if runs => 0,
            2 if runs => 0x8000,
            _ => old(n),
        };
        for side in 0..2 {
            let init = [&accumulators[..], &[("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000)]].concat();
            let m = Machine::new(&[on_side(side, word)], &init, &[]).run(1);
            for n in 0..6 {
                assert_eq!(m.get(names[n]), after(n, true), "{word:x} on side {side}");
            }
            assert_eq!(m.get("est"), 0x7fff);
            for (early, current) in STAGES {
                let init = [&accumulators[..], &held_conditions(side, early, current)].concat();
                let m = Machine::new(&[on_side(side, word | 1)], &init, &[]).run(1);
                for n in 0..6 {
                    assert_eq!(m.get(names[n]), after(n, early && current), "{word:x} on side {side}, D1 {early}, EX {current}");
                }
            }
        }
    }
    // Each side has its own btr.
    for (side, mine, other) in [(0, "btr1", "btr2"), (1, "btr2", "btr1")] {
        for (early, current) in STAGES {
            let init = [&held_conditions(side, early, current)[..], &[("btr1", 0x2357), ("btr2", 0x2357)]].concat();
            let m = Machine::new(&[on_side(side, 0x2db801)], &init, &[]).run(1);
            assert_eq!((m.get(mine), m.get(other)), (if early && current { 0 } else { 0x2357 }, 0x2357));
        }
    }
    // Two sides can clear different accumulators, and a partner copies the old value.
    let m = Machine::new(&[[clears([1, 0, 2, 0, 0, 0]), clears([0, 1, 0, 0, 0, 2])]], &accumulators, &[]).run(1);
    assert_eq!(names.map(|name| m.get(name)), [0, 0, 0x8000, old(3), old(4), 0x8000]);
    for side in 0..2 {
        let mut pair = [clears([1, 0, 0, 0, 0, 0]) | 1, 0x31d140]; // a1 = a0
        if side == 1 {
            pair.swap(0, 1);
        }
        let init = [&accumulators[..], &held_conditions(side, true, true)].concat();
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("a1")), (0, old(0)));
    }
}

#[test]
fn a_cleared_accumulator_is_new_in_ex_and_old_in_of() {
    let clear = clears([1, 0, 0, 0, 0, 0]);
    for (word, open) in [(clear, true), (clear | 1, true), (clear | 1, false)] {
        // The condition is static, so the word runs even if its result is stopped.
        let init = [
            ("a0", 5), ("r0", 9), ("r2", 9), ("est", if open { 0x1000 } else { 0 }), ("ccfg1", 0x3000), ("ccfg2", 0x3000),
            ("gateHistory", 0xffff),
        ];
        // a1l = a0l || r0 = a0l, then r2 = a0l.
        let m = Machine::new(&[[word, NOP[1]], [0x31aa20, 0x313400], [0x313440, NOP[1]]], &init, &[]).run(3);
        let new = if open { 0 } else { 5 };
        assert_eq!((m.get("a1l"), m.get("r0"), m.get("r2")), (new, 5, new), "{word:x} {open}");
    }
    // ce1 follows z1: a2l = a1l decides on the clear behind it, not on the one beside it.
    for (value, before, runs) in [(0, 0, true), (1, 8, false)] {
        let init = [
            ("ccfg1", 0x1ff8), ("ccfg2", 0x1000), ("ctbl", 2), ("gateHistory", 0xffff), ("est", before),
            ("a0", 5), ("a1l", value),
        ];
        let copy = 0x31aa42;
        let m = Machine::new(&[[NOP[0], copy], [clear | 1, NOP[1]]], &init, &[]).run(2);
        // The copy on the right writes z2, so ce1 still follows the old z1.
        assert_eq!(m.get("a0"), if before == 8 { 0 } else { 5 });
        let m = Machine::new(&[[copy, NOP[1]], [clear | 1, NOP[1]]], &init, &[]).run(2);
        assert_eq!(m.get("a0"), if runs { 0 } else { 5 });
    }
}

#[test]
fn unproved_clears_and_unsigned_moves_have_no_effects() {
    let first = clears([1, 0, 0, 0, 0, 0]);
    let second = clears([0, 1, 0, 0, 0, 0]);
    let mut words = vec![
        [first, first],
        [first, clears([2, 0, 0, 0, 0, 0])],
        [clears([1, 1, 0, 0, 0, 0]), clears([0, 2, 1, 0, 0, 0])],
        [first | 1, second], // two clears with a condition
        [first, second | 1],
        [first | 1, second | 1],
        [first | 1, 0x31aa02], // a0l = a1l
        [0x31aa02, first | 1],
        [first, 0x30a802], // a0 = (unsigned)*r1
        [0x30a802, first],
        [0x30a803, first],
        [first, 0x31ae02], // gb0 = *r1
        [0x30a803, 0x31aa02], // one accumulator with a condition
        [0x31aa02, 0x30a803],
        [0x30a022, 0x30a120], // rl2 and rl0 share a port
        [0x30a022, 0x30a102],
        [0x30a025, 0x30a102], // a port that full mode can free
        [0x30a823, 0x31020a], // r1 = 5
        [0x3080f2, 0x308002], // rl0 twice
        [0x308cf3, 0x308c02],
        [NOP[0], 0x30b002], // a literal into an accumulator on the right
    ];
    // Reserved selectors, reserved accumulators, and registers that no unsigned move names.
    let mut alone = vec![0x2d8000, 0x2d9800, 0x2d9801, 0x2d8006, 0x2db802, 0x2db000, 0x30a982, 0x30a9c3, 0x30ac62, 0x30ae02, 0x30a622, 0x30a78c];
    for source in [0x19, 0x1b, 0x1d, 0x1e, 0x1f, 0x20, 0x28, 0x36, 0x37, 0x3e, 0x3f, 0x44, 0x45, 0x47, 0x4a, 0x62, 0x63, 0x7f] {
        alone.push(0x30a000 | source << 1);
    }
    for word in alone {
        words.extend([on_side(0, word), on_side(1, word), on_side(0, word | 1), on_side(1, word | 1)]);
    }
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

// Copies with an index on one side or both, and registers beside an index.
fn index_from_index(to: u32, from: u32) -> u32 {
    0x316600 | to << 4 | from << 1
}
fn index_from_step(to: u32, from: u32) -> u32 {
    0x316200 | to << 6 | from << 1
}
fn step_from_index(to: u32, from: u32) -> u32 {
    0x315800 | to << 4 | from << 1
}
fn index_from_register(to: u32, code: u32) -> u32 {
    0x316000 | to << 6 | code << 1
}
fn register_from_index(code: u32, from: u32) -> u32 {
    0x313800 | code << 4 | from << 1
}
const STEPS: [(u32, u64); 4] = [(PLAIN, 0), (STEP_INDEX, 3), (INCREMENT, 1), (DECREMENT, 0xffff)];

#[test]
fn an_index_on_either_side_of_a_copy_leaves_its_pointer_alone() {
    // *(r1+rn1) = *(r5+rn5), *(r1+rn1) = *(r5+=rn5) and *(r5+=rn5) = *(r1+rn1), as an assembler writes them.
    assert_eq!([index_from_index(1, 5), index_from_step(1, 13), step_from_index(13, 1)], [0x31661a, 0x31625a, 0x3158d2]);
    let init = [("r1", 0xffff), ("rn1", 0x402), ("r5", 0x500), ("rn5", 3), ("ecfg", 0x3c), ("est", 0x3b)];
    let words = [(0x500, 0x8123), (0x503, 0x8456), (0x401, 0x8789)];
    for side in 0..2 {
        let run = |word| Machine::new(&[on_side(side, word), NOP, NOP], &init, &words).run(3);
        let m = run(index_from_index(1, 5));
        assert_eq!((m.word(0x401), m.get("r1"), m.get("r5"), m.get("est") & 0x4fff), (0x8456, 0xffff, 0x500, 0x3b));
        for (mode, step) in STEPS {
            let m = run(index_from_step(1, mode + 5));
            assert_eq!((m.word(0x401), m.get("r1"), m.get("r5"), m.get("est") & 0x4fff), (0x8123, 0xffff, if step == 0xffff { 0x4ff } else { 0x500 + step }, 0x3b));
            let m = run(step_from_index(mode + 5, 1));
            assert_eq!((m.word(0x500), m.get("r1"), m.get("r5"), m.get("est") & 0x4fff), (0x8789, 0xffff, if step == 0xffff { 0x4ff } else { 0x500 + step }, 0x3b));
        }
    }
}

#[test]
fn an_index_uses_the_pointer_from_before_a_step_in_the_same_copy() {
    let init = [("r1", 0x400), ("rn1", 3)];
    for (mode, step) in STEPS {
        let next = if step == 0xffff { 0x3ff } else { 0x400 + step };
        let m = Machine::new(&[[index_from_step(1, mode + 1), NOP[1]], NOP, NOP], &init, &[(0x400, 9)]).run(3);
        assert_eq!((m.word(0x403), m.get("r1")), (9, next));
        let m = Machine::new(&[[step_from_index(mode + 1, 1), NOP[1]], NOP, NOP], &init, &[(0x403, 9)]).run(3);
        assert_eq!((m.word(0x400), m.get("r1")), (9, next));
    }
}

#[test]
fn steps_of_a_copy_reach_only_accesses_of_their_own_kind() {
    let init = [("r1", 0x400), ("rn1", 3), ("r5", 0x500), ("rn5", 4), ("a1l", 7)];
    let words = [(0x400, 1), (0x403, 2), (0x500, 8), (0x501, 9), (0x504, 10)];
    let half = |pointer: u32, mode: u32| 0x315002 | mode << 8 | pointer << 5; // pointer step = a1l
    for (pair, stored, ends) in [
        // *(r1+rn1) = *r5++ || a0l = *r5++ reads the next word; a store does not see the step.
        ([index_from_step(1, INCREMENT + 5), word_move(HALF_DATA, 0, 5)], vec![(0x403, 8)], (0x400, 0x501)),
        ([index_from_step(1, INCREMENT + 5), half(5, 0)], vec![(0x403, 8), (0x500, 7)], (0x400, 0x501)),
        // *r5++ = *(r1+rn1) || *r5 = a1l stores behind it.
        ([step_from_index(INCREMENT + 5, 1), half(5, 0)], vec![(0x500, 2), (0x501, 7)], (0x400, 0x501)),
        ([step_from_index(INCREMENT + 5, 1), step_from_index(DECREMENT + 5, 1)], vec![(0x500, 2), (0x501, 2)], (0x400, 0x500)),
        // The right store wins at one address.
        ([index_from_index(1, 5), index_from_step(1, 5)], vec![(0x403, 8)], (0x400, 0x500)),
        ([index_from_step(1, 5), index_from_index(1, 5)], vec![(0x403, 10)], (0x400, 0x500)),
    ] {
        let m = Machine::new(&[pair, NOP, NOP], &init, &words).run(3);
        for (at, value) in stored {
            assert_eq!(m.word(at), value, "{pair:x?} {at:x}");
        }
        assert_eq!((m.get("r1"), m.get("r5")), ends, "{pair:x?}");
    }
    let m = Machine::new(&[[index_from_step(1, INCREMENT + 5), word_move(HALF_DATA, 0, 5)]], &init, &words).run(1);
    assert_eq!(m.get("a0l"), 9);
    // *r1++ = *r5-- || *r5++ = a1l: two kinds of step on r5, though the first store steps by one, too.
    for read in [DECREMENT, STEP_INDEX] {
        let pair = [word_move(DATA_DATA, INCREMENT + 1, read + 5), half(5, 2)];
        let m = Machine::new(&[pair, NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(0x400), m.word(0x500), m.get("r1"), m.get("r5")), (8, 7, 0x401, 0xffff));
    }
}

#[test]
fn indexed_register_moves_keep_the_latency_and_the_width_of_the_register() {
    let mut registers = vec![(1, "r1", 0xffff, 0), (6, "r6", 0xffff, 0), (9, "rn1", 0xffff, 0), (14, "rn6", 0xffff, 0)];
    registers.extend(BOUNDS.map(|(code, name, kept)| (code, name, kept, 0)));
    registers.push((MINMAX, "minmax", 0xffff, 2));
    for (code, name, kept, sooner) in registers {
        for side in 0..2 {
            // register = *(r2+rn2), then *(r3+rn3) = register at each distance.
            let store = on_side(side, index_from_register(3, code));
            for distance in 1..=3 {
                let mut program = [NOP; 6];
                program[0] = on_side(side, register_from_index(code, 2));
                program[distance] = store;
                let init = [(name, 0x123), ("r2", 0x400), ("rn2", 5), ("r3", 0x500), ("rn3", 6), ("fftv", 3)];
                let m = Machine::new(&program, &init, &[(0x405, 0xf456)]).run(distance + 3);
                let value = if distance + sooner >= 3 { 0xf456 & kept } else { 0x123 };
                assert_eq!((m.word(0x506), m.get("r2"), m.get("r3")), (value, 0x400, 0x500), "{name} +{distance}");
            }
            // A stored register is halved and measured, a copied word is not.
            let init = [(name, 0x8246 & kept), ("r3", 0x500), ("rn3", 6), ("ecfg", 0x30), ("fftv", 0)];
            let m = Machine::new(&[store, NOP, NOP], &init, &[]).run(3);
            let word = ((0x8246 & kept) as u16 as i16 >> 1) as u16 as u64;
            assert_eq!(m.word(0x506), word, "{name}");
        }
    }
}

#[test]
fn indexed_register_moves_share_the_data_ports() {
    let init = [("r1", 0x111), ("rm2", 0x222), ("r6", 0x666), ("r3", 0x500), ("rn3", 6), ("r7", 0x600), ("rn7", 1), ("r4", 0x700)];
    let words = [(0x506, 5), (0x601, 6)];
    for (left, right, stored) in [(1, 19, (0, 0)), (19, 1, (0, 0)), (1, 6, (0x111, 0x666)), (6, 19, (0x666, 0x222))] {
        let m = Machine::new(&[[index_from_register(3, left), word_move(DATA_REG, 4, right)], NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x506), m.word(0x700)), stored, "{left} {right}");
        let m = Machine::new(&[[index_from_register(3, left), index_from_register(7, right)], NOP, NOP], &init, &[]).run(3);
        assert_eq!((m.word(0x506), m.word(0x601)), stored, "{left} {right}");
    }
    for (left, right, names, values) in [
        (1, 17, ("r1", "rl2"), (0, 0)), (17, 1, ("rl2", "r1"), (0, 0)), (1, 6, ("r1", "r6"), (5, 6)),
    ] {
        let m = Machine::new(&[[register_from_index(left, 3), register_from_index(right, 7)]], &init, &words).run(1);
        assert_eq!((m.get(names.0), m.get(names.1)), values);
    }
    // The memory word of a copy does not use the port that both registers need.
    let m = Machine::new(&[[index_from_index(3, 7), index_from_register(3, 1)], NOP, NOP], &init, &words).run(3);
    assert_eq!(m.word(0x506), 0x111);
}

#[test]
fn a_condition_stops_a_copy_in_d1_and_its_store_in_ex() {
    for side in 0..2 {
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let init = [
                ("gateHistory", early << (6 + side)), ("est", current << (12 + side)), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ("r1", 0x400), ("rn1", 3), ("r5", 0x500), ("rn5", 4), ("rl4", 0x77), ("r6", 0x66), ("fftv", 3),
            ];
            let words = [(0x500, 8), (0x504, 9), (0x400, 1), (0x403, 2)];
            let run = |word: u32| Machine::new(&[on_side(side, word | 1), NOP, NOP], &init, &words).run(3);
            let moved = early & current == 1;
            for (word, at, old, value, r1, r5) in [
                (index_from_index(1, 5), 0x403, 2, 9, 0, 0),
                (index_from_step(1, INCREMENT + 5), 0x403, 2, 8, 0, 1),
                (step_from_index(INCREMENT + 1, 5), 0x400, 1, 9, 1, 0),
                (word_move(DATA_DATA, INCREMENT + 1, INCREMENT + 5), 0x400, 1, 8, 1, 1),
                (index_from_register(1, 6), 0x403, 2, 0x66, 0, 0),
                (index_from_register(1, 20), 0x403, 2, 0x77, 0, 0),
                (word_move(DATA_REG, INCREMENT + 1, 20), 0x400, 1, 0x77, 1, 0),
            ] {
                let m = run(word);
                assert_eq!(m.word(at), if moved { value } else { old }, "{word:x}");
                assert_eq!((m.get("r1"), m.get("r5")), (0x400 + r1 * early, 0x500 + r5 * early), "{word:x}");
            }
            // The load of a register is complete before EX can stop it.
            for (word, name, old, value, r5) in [
                (register_from_index(6, 5), "r6", 0x66, 9, 0),
                (register_from_index(20, 5), "rl4", 0x77, 9, 0),
                (word_move(REG_DATA, 20, INCREMENT + 5), "rl4", 0x77, 8, 1),
            ] {
                let m = run(word);
                assert_eq!((m.get(name), m.get("r5")), if early == 1 { (value, 0x500 + r5) } else { (old, 0x500) }, "{word:x}");
            }
        }
    }
}

#[test]
fn a_copy_counts_its_read_but_not_its_store() {
    let read = word_move(HALF_DATA, 0, 2);
    let long = long_load(0, 0, 6);
    for zone in [0, 0x8000] {
        let init = [("r1", zone + 0x400), ("rn1", 3), ("r2", zone + 0x480), ("r5", zone + 0x500), ("rn5", 4), ("r6", zone + 0x600),
            ("r7", zone + 0x700), ("a0", 0x1234), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
        let copies = [
            (index_from_index(1, 5), 0x403), (index_from_step(1, 5), 0x403), (step_from_index(1, 5), 0x400), (word_move(DATA_DATA, 1, 5), 0x400),
        ];
        for (copy, at) in copies {
            // One read each: no fault, and the stores do not count.
            let m = Machine::new(&[[copy, read], NOP, NOP], &init, &[(zone + 0x480, 6), (zone + 0x500, 5), (zone + 0x504, 5)]).run(3);
            assert_eq!((m.word(zone + at), m.get("a0l")), (5, 6));
        }
        // A copy beside a long read has three words. Its stored word has no zone.
        for load in [register_from_index(2, 1), index_from_index(2, 1), index_from_step(2, 1), step_from_index(2, 1)] {
            for issue in [[load, long], [long, load]] {
                let mut m = Machine::new(&[issue], &init, &[]);
                m.enter(0).unwrap();
                let err = m.cpu.execute_instruction().unwrap_err();
                assert!(err.to_string().contains("Userop not hooked"), "{issue:x?}: {err}");
                let mut far = init.to_vec();
                far[0].1 ^= 0x8000;
                Machine::new(&[issue], &far, &[]).run(1);
            }
            // A copy that full mode stops reads nothing.
            let mut m = Machine::new(&[[long, load | 1]], &init, &[]);
            m.enter(0).unwrap();
            m.cpu.execute_instruction().unwrap();
        }
    }
}

#[test]
fn copies_without_a_known_effect_do_not_execute() {
    let mut issues = vec![
        [index_from_register(3, 1), word_move(DATA_REG, 4, 17)],         // no result for rl beside r1
        [register_from_index(1, 5) | 1, word_move(REG_HALF, 2, 1)],      // full mode can free a port
        [word_move(REG_HALF, 2, 1), register_from_index(1, 5) | 1],
        [index_from_register(5, 1) | 1, word_move(HALF_REG, 0, 2)],
        [index_from_index(1, 5), 0x303780],                              // two places beside push(a0)
        [index_from_index(1, 2), word_move(HALF_DATA, 0, 3)],            // three low addresses
        [register_from_index(24, 5), word_move(REG_HALF, 2, 2)],         // a second write beside rf
    ];
    // sp, astatus, ff12 and the two empty codes.
    for code in [25, 27, 29, 30, 31] {
        for word in [index_from_register(1, code), register_from_index(code, 1), word_move(DATA_REG, 1, code), word_move(REG_DATA, code, 1)] {
            issues.extend([[word, NOP[1]], [word | 1, NOP[1]], [NOP[0], word]]);
        }
    }
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

// Every narrow field: the operation, the opcode and its operands. The control
// is an accumulator (c) or a long word (l); the source an accumulator (a), a
// half (h), r+rn (i), a pointer with any step (s) or one of the bank opposite
// a long (b), or a long (l). DATA takes a result through a pointer with an
// optional += (m) or through one of the bank opposite a long (u).
const FIELD_LANES: [(u32, u32, &str); 44] = [
    (INSERT, 0x323800, "aac"), (INSERT, 0x323000, "aic"), (INSERT, 0x322000, "ahc"),
    (INSERT, 0x322800, "alc"), (INSERT, 0x32b800, "aal"), (INSERT, 0x32b000, "ail"),
    (INSERT, 0x321000, "hic"), (INSERT, 0x321800, "hac"), (INSERT, 0x320000, "asc"),
    (INSERT, 0x324000, "hhc"), (INSERT, 0x32a000, "ahl"), (INSERT, 0x328000, "abl"),
    (INSERT, 0x329000, "hil"), (INSERT, 0x325000, "hal"), (INSERT, 0x326000, "hsc"),
    (INSERT, 0x32c000, "hhl"), (INSERT, 0x32e000, "hbl"),
    (EXTRACTS, 0x357000, "aic"), (EXTRACTS, 0x35f000, "aac"), (EXTRACTS, 0x347000, "ail"),
    (EXTRACTS, 0x34f000, "aal"), (EXTRACTS, 0x35c000, "ahc"), (EXTRACTS, 0x359000, "alc"),
    (EXTRACTS, 0x355000, "hic"), (EXTRACTS, 0x35d000, "hac"), (EXTRACTS, 0x355800, "mic"),
    (EXTRACTS, 0x35f800, "mac"), (EXTRACTS, 0x354000, "asc"), (EXTRACTS, 0x35b000, "hlc"),
    (EXTRACTS, 0x358000, "hhc"), (EXTRACTS, 0x35a000, "mhc"), (EXTRACTS, 0x35e000, "ulc"),
    (EXTRACTS, 0x344000, "abl"), (EXTRACTS, 0x34c000, "ahl"), (EXTRACTS, 0x34d000, "hal"),
    (EXTRACTS, 0x34e000, "ual"), (EXTRACTS, 0x346000, "uil"), (EXTRACTS, 0x345000, "hil"),
    (EXTRACTS, 0x350000, "hsc"), (EXTRACTS, 0x352000, "msc"), (EXTRACTS, 0x342000, "ubl"),
    (EXTRACTS, 0x348000, "hhl"), (EXTRACTS, 0x34a000, "uhl"), (EXTRACTS, 0x340000, "hbl"),
];
const DATA_HALF: u32 = 0x315000;
const WIDE_MOVE: u32 = 0x31d040;

fn field_lane(op: u32, shape: &str, to: u32, from: u32, control: u32) -> u32 {
    let same = if op == INSERT { INSERT } else { EXTRACTS };
    let (_, word, _) = FIELD_LANES.into_iter().find(|&(code, _, name)| code == same && name == shape).unwrap();
    let kinds = shape.as_bytes();
    let at = if kinds[2] == b'l' { 5 } else { 4 };
    let width = match kinds[1] { b'a' | b'i' => 3, b's' => 5, _ => 4 };
    word | u32::from(op == EXTRACTZ) << 17 | to << (at + width) | from << at | control << 1
}

// The code of the same operand in a full word.
fn field_operand(kind: u8, code: u32, bank: u32) -> u32 {
    match kind {
        b'a' => ACC + code,
        b'h' => LOW + code,
        b'i' => INDEXED + code,
        b'b' | b'u' => (code & 12) << 1 | bank << 2 | code & 3,
        b'l' => LONG + code,
        _ => code,
    }
}

#[test]
fn every_narrow_field_has_the_operands_of_a_full_one() {
    // As an assembler writes them.
    assert_eq!(field_lane(INSERT, "hhc", 0, 9, 2), 0x324094); // insert(a0l, a1h, a2)
    assert_eq!(field_lane(INSERT, "hhc", 3, 4, 7), 0x32434e); // insert(a3l, a4l, ff12)
    assert_eq!(field_lane(EXTRACTS, "hhc", 1, 2, 3), 0x358126); // a1l = extracts(a2l, a3)
}

fn field_state(program: &[[u32; 2]], init: &[(&str, u64)], words: &[(u64, u64)]) -> Result<Vec<u64>, String> {
    let mut m = Machine::new(program, init, words);
    m.enter(0).map_err(|e| e.to_string())?;
    for _ in program {
        m.cpu.execute_instruction().map_err(|e| e.to_string())?;
    }
    let names = ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "a0", "a1", "a2", "a3", "a4", "a5", "est", "wbYoungN"];
    Ok(names.iter().map(|name| m.get(name)).chain(words.iter().map(|&(at, _)| m.word(at))).collect())
}

#[test]
fn narrow_fields_do_what_the_full_ones_do() {
    let mut init = vec![
        ("est", 0x4fc7), ("ecfg", 0x1ff), ("ff2", 0x2067), ("ff1", 0x7), ("a0", 0x93c51f8e27), ("a1", 0x6d0072002b),
        ("a2", 0xf1ffe45a6c), ("a3", 0x0800089d23), ("a4", 0xe7001fb4d0), ("a5", 0x000004c10a),
    ];
    let pointers = ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7"];
    let indexes = ["rn0", "rn1", "rn2", "rn3", "rn4", "rn5", "rn6", "rn7"];
    let mut words = vec![];
    // The two pointer banks name different zones.
    for n in 0..8 {
        let at = (n as u64 % 4) * 0x100 + 0x200 + (n as u64 / 4) * 0x8000;
        init.extend([(pointers[n], at), (indexes[n], 2 + n as u64 % 3)]);
        words.extend((0..6).map(|k| (at + k, (0x9e37 * (k + 7 * n as u64 + 3)) & 0xffff)));
    }
    for (index, (op, _, shape)) in FIELD_LANES.into_iter().enumerate() {
        let kinds = shape.as_bytes();
        for turn in 0..3 {
            let op = if op == EXTRACTS && turn % 2 == 0 { EXTRACTZ } else { op };
            let pick = |kind: u8, seed: usize| match kind {
                b'a' => (seed % 6) as u32,
                b'h' => [0, 13, 4, 9, 2, 11, 5, 8][seed % 8],
                b'i' => (seed % 8) as u32,
                b's' => (seed * 11 % 32) as u32,
                b'c' => [1, 7, 3, 4][seed % 4],
                _ => (seed * 5 % 16) as u32,
            };
            let to = pick(kinds[0], index + 3 * turn);
            let mut from = pick(kinds[1], index + 5 * turn + 1);
            if kinds[1] == b'h' && turn == 1 { from = 6 + index as u32 % 2; }
            let control = pick(kinds[2], index + 7 * turn + 2);
            let bank = 1 - (if kinds[1] == b'l' { from } else { control } >> 2 & 1);
            let wide = match kinds[2] {
                b'l' => control,
                _ if control == 7 => FIELD_FF12,
                _ => 0x48 + control,
            };
            let long = field(op, field_operand(kinds[0], to, bank), field_operand(kinds[1], from, bank), wide, 0);
            let short = shift_alone(field_lane(op, shape, to, from, control));
            let want = field_state(&[long, NOP, NOP], &init, &words);
            let have = field_state(&[short, NOP, NOP], &init, &words);
            // Three uses of one bank have no result either way.
            assert_eq!(have.is_err(), want.is_err(), "{op:x} {shape} {to} {from} {control}: {have:?} {want:?}");
            if let Ok(want) = want {
                assert_eq!(have.unwrap(), want, "{op:x} {shape} {to} {from} {control}");
            }
        }
    }
}

#[test]
fn a_narrow_extract_can_replace_its_own_source() {
    let init = [("r1", 0x300), ("rn1", 2), ("r5", 0x8100), ("a2", 0x40008), ("est", 0x8)];
    let words = [(0x300, 0x1234), (0x301, 0x8765), (0x302, 0xfa50), (0x8100, 8), (0x8101, 4)];
    for (shape, from, control, at, next, old) in [
        ("hic", 1, 2, 0x302, 0x300, 0xfa50),
        ("hil", 1, 5, 0x302, 0x300, 0xfa50),
        ("hsc", 17, 2, 0x300, 0x301, 0x1234),
        ("hsc", 25, 2, 0x300, 0x2ff, 0x1234),
        ("hbl", 5, 5, 0x300, 0x302, 0x1234),
        ("hbl", 1, 5, 0x300, 0x300, 0x1234),
    ] {
        for op in [EXTRACTS, EXTRACTZ] {
            let m = Machine::new(&[shift_alone(field_lane(op, shape, 6, from, control)), NOP, NOP], &init, &words).run(3);
            let value = field_bits(op, 0, if old & 0x8000 == 0 { old } else { old | 0xffffff0000 }, 8, 4) & 0xffff;
            assert_eq!((m.word(at), m.get("r1")), (value, next), "{shape} {from}");
        }
    }
    // A second word changed or stored through the same pointer comes behind it.
    let pair = [field_lane(EXTRACTZ, "hsc", 6, 25, 2), DATA_HALF | 25 << 5 | 3 << 1];
    let init = [("r1", 0x300), ("a2", 0x40008), ("a3l", 0x7777), ("est", 0)];
    let m = Machine::new(&[pair, NOP, NOP], &init, &[(0x300, 0x1234), (0x2ff, 1)]).run(3);
    assert_eq!((m.word(0x300), m.word(0x2ff), m.get("r1")), (0x23, 0x7777, 0x2fe));
}

#[test]
fn narrow_field_controls_wrap_as_the_full_ones() {
    let (old, source) = (0x5a3c965ae1, 0x9d2a96a5c3);
    for (length, position) in [(0, 0), (1, 39), (8, 31), (16, 8), (31, 9), (31, 10), (32, 5), (33, 4), (5, 64), (9, 127), (40, 200)] {
        for op in [EXTRACTS, EXTRACTZ, INSERT] {
            for alone in [false, true] {
                let init = [("a3", old), ("a1", source), ("a2", (position << 16 | length) as u64), ("est", 0xfff)];
                let word = field_lane(op, "aac", 3, 1, 2);
                // The first word of a sequential pair is on the left as well.
                let program = if alone { [[word | 0x800000, 0x2bec00], NOP] } else { [shift_alone(word), NOP] };
                let m = Machine::new(&program, &init, &[]).run(1);
                let value = field_bits(op, old, source, length, position);
                let zero = u64::from(value == 0) << 3;
                let flags = if op == INSERT { 0xff7 | zero } else { 0xfe7 | zero | value >> 39 << 4 };
                assert_eq!((m.get("a3"), m.get("est")), (value, flags), "{op:x} {length} {position}");
            }
        }
    }
}

#[test]
fn both_sides_of_a_field_pair_read_before_either_writes() {
    let init = [("a0", 0x1122), ("a1", 0x3344), ("a2", 0x40008), ("est", 0xc00), ("r0", 0x100), ("r5", 0x8300)];
    let words = [(0x100, 0xabcd), (0x101, 0x5678)];
    let insert = field_lane(INSERT, "aac", 0, 1, 2);
    let extract = field_lane(EXTRACTZ, "aac", 0, 1, 2);
    // a1 = a0 sees the old a0, the field the old a1.
    for (word, value) in [(insert, 0x1442), (extract, 0x34)] {
        let m = Machine::new(&[[word, WIDE_MOVE | 1 << 8]], &init, &[]).run(1);
        assert_eq!((m.get("a0"), m.get("a1")), (value, 0x1122));
    }
    let m = Machine::new(&[[insert, DATA_HALF | 21 << 5], NOP, NOP], &init, &[]).run(3);
    assert_eq!((m.word(0x8300), m.get("a0"), m.get("r5")), (0x1122, 0x1442, 0x8301));
    // Of two writes to one accumulator the right one gives the bits, to every
    // part that either side names.
    let half = field_lane(EXTRACTZ, "hhc", 0, 1, 2);
    let load = word_move(HALF_DATA, 8, 0);
    let m = Machine::new(&[[half, load], NOP], &init, &words).run(2);
    assert_eq!(m.get("a0"), 0xabcd0000);
    let m = Machine::new(&[[extract, WIDE_MOVE | 1 << 1], NOP], &init, &words).run(2);
    assert_eq!(m.get("a0"), 0x3344);
    // The right load reads the word behind the one of the field.
    let pair = [field_lane(EXTRACTZ, "hsc", 0, 16, 2), word_move(HALF_DATA, 3, 16)];
    let m = Machine::new(&[pair, NOP], &init, &words).run(2);
    assert_eq!((m.get("a0l"), m.get("a3l"), m.get("r0")), (0xbc, 0x5678, 0x102));
}

#[test]
fn a_right_store_continues_from_the_store_of_a_field() {
    // *r1++ = extractz(a0l, *(long*)r4) || *r1-- = a3l
    let init = [("r1", 0x300), ("r4", 0x8400), ("a0", 0xabcd), ("a2", 0x40008), ("a3l", 0x7777), ("est", 0)];
    let words = [(0x8400, 8), (0x8401, 4), (0x300, 0), (0x301, 0)];
    let pair = [field_lane(EXTRACTZ, "uhl", 9, 0, 4), DATA_HALF | 25 << 5 | 3 << 1];
    let m = Machine::new(&[pair, NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x300), m.word(0x301), m.get("r1")), (0xbc, 0x7777, 0x300));
    // *r5++ = extractz(*r6--, *(long*)r1) fills both units of both banks.
    let init = [("r1", 0x8400), ("r5", 0x300), ("r6", 0x500), ("r0", 0x700), ("a3l", 0x7777), ("est", 0)];
    let words = [(0x8400, 8), (0x8401, 4), (0x500, 0xabcd), (0x300, 0), (0x301, 0)];
    let field = field_lane(EXTRACTZ, "ubl", 9, 14, 1);
    let m = Machine::new(&[shift_alone(field), NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x300), m.get("r5"), m.get("r6")), (0xbc, 0x301, 0x4ff));
    for place in [0, 21] {
        assert!(field_state(&[[field, DATA_HALF | place << 5 | 3 << 1], NOP], &init, &words).is_err());
    }
}

#[test]
fn a_narrow_field_steps_its_pointers_once_and_in_d2() {
    // *r0 = extractz(*r1++, a2); the next issues read r1, an accumulator late.
    let step = shift_alone(field_lane(EXTRACTZ, "msc", 0, 17, 2));
    let read = |half| shift_alone(word_move(HALF_REG, half, 1));
    let init = [("r0", 0x8100), ("r1", 0x300), ("a2", 0x40008), ("est", 0)];
    let words = [(0x300, 0xabcd), (0x301, 0x1234), (0x302, 0x5678), (0x8100, 0)];
    let m = Machine::new(&[step, read(0), read(1), step, NOP, NOP], &init, &words).run(6);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.word(0x8100), m.get("r1")), (0x301, 0x301, 0x23, 0x302));
    // A pointer loaded from DATA arrives two issues later, a control at once.
    let load = shift_alone(word_move(REG_DATA, 1, 4));
    let take = |to| shift_alone(field_lane(EXTRACTZ, "hsc", to, 1, 2));
    let init = [("r4", 0x8200), ("r1", 0x300), ("a2", 0x40008), ("est", 0)];
    let m = Machine::new(&[load, take(0), take(1), take(3), take(4), NOP], &init, &[(0x8200, 0x302), words[0], words[2]]).run(6);
    assert_eq!(["a0l", "a1l", "a3l", "a4l"].map(|name| m.get(name)), [0xbc, 0xbc, 0x67, 0x67]);
    // The next issue loads the word before a store.
    let store = shift_alone(field_lane(EXTRACTZ, "mac", 1, 0, 2));
    let m = Machine::new(&[store, take(3), take(4), NOP], &[init[1], init[2], ("a0", 0x9990), init[3]], &words[..1]).run(4);
    assert_eq!((m.get("a3l"), m.get("a4l"), m.word(0x300)), (0xbc, 0x9, 0x99));
    // A field that uses the result of the one before.
    let chain = [shift_alone(field_lane(EXTRACTZ, "aac", 0, 0, 2)); 2];
    let m = Machine::new(&chain, &[("a0", 0xabcdef), ("a2", 0x4000c), ("est", 0)], &[]).run(2);
    assert_eq!(m.get("a0"), 0xcd);
}

#[test]
fn a_gated_narrow_field_steps_early_and_writes_late() {
    let words = [(0x300, 0xabcd), (0x8100, 0x1111), (0x8200, 8), (0x8201, 4)];
    let base = [("r1", 0x300), ("r4", 0x8100), ("r6", 0x8200), ("rn6", 3), ("a0", 0xabcd), ("a2", 0x40008), ("a3", 0x55), ("ccfg1", 0x2000)];
    for op in [EXTRACTZ, INSERT] {
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let mut init = base.to_vec();
            init.extend([("gateHistory", 0x3f | early << 6), ("est", current << 12 | 0x18)]);
            let open = early & current == 1;
            // a3 from *r1++ and from *(long*)(r6+=rn6).
            let word = field_lane(op, "asc", 3, 17, 2) | 1;
            let m = Machine::new(&[shift_alone(word), NOP], &init, &words).run(2);
            let source = 0xffffffabcd;
            let value = field_bits(op, 0x55, source, 8, 4);
            assert_eq!((m.get("a3"), m.get("r1")), (if open { value } else { 0x55 }, 0x300 + early));
            assert_eq!(m.get("est") & 0xff, if !open { 0x18 } else if op == INSERT { 0x10 } else { 0 });
            let word = field_lane(op, "aal", 3, 0, 14) | 1;
            let m = Machine::new(&[[word | 0x800000, 0x2bec00], NOP], &init, &words).run(1);
            assert_eq!((m.get("a3"), m.get("r6")), (if open { field_bits(op, 0x55, 0xabcd, 8, 4) } else { 0x55 }, 0x8200 + 3 * early));
        }
    }
    // A store: both steps go by the early condition.
    let word = field_lane(EXTRACTZ, "msc", 12, 17, 2) | 1;
    for (early, current) in [(0, 1), (1, 0), (1, 1)] {
        let mut init = base.to_vec();
        init.extend([("rn4", 5), ("gateHistory", 0x3f | early << 6), ("est", current << 12)]);
        let m = Machine::new(&[shift_alone(word), NOP, NOP], &init, &words).run(3);
        assert_eq!((m.get("r1"), m.get("r4")), (0x300 + early, 0x8100 + 5 * early));
        assert_eq!(m.word(0x8100), if early & current == 1 { 0xbc } else { 0x1111 });
    }
}

#[test]
fn a_gated_field_shares_only_an_executed_step_with_the_right() {
    let words = [(0x300, 0xabcd), (0x301, 0x2222), (0x8100, 0x1111), (0x500, 0x3333)];
    let load = |place| word_move(HALF_DATA, 4, place);
    let step = field_lane(EXTRACTZ, "asc", 3, 17, 2) | 1;
    let store = field_lane(EXTRACTZ, "mac", 9, 0, 2) | 1;
    for early in [0, 1] {
        let init = [
            ("r1", 0x300), ("rn1", 1), ("r2", 0x500), ("r4", 0x8100), ("a0", 0x6789), ("a2", 0x40008), ("a3", 0x55), ("ccfg1", 0x2000),
            ("gateHistory", 0x3f | early << 6), ("est", 0x1000),
        ];
        // Other pointers, also of the same bank, do not depend on the step.
        for (place, name, next, value) in [(20, "r4", 0x8101, 0x1111), (18, "r2", 0x501, 0x3333)] {
            let m = Machine::new(&[[step, load(place)], NOP], &init, &words).run(2);
            assert_eq!((m.get("a4l"), m.get(name), m.get("r1")), (value, next, 0x300 + early));
        }
        // Only a read shares the first read's unit step. The index replaces
        // both steps. A simultaneous read and store use separate adders.
        for (place, next) in [(1, 0x300 + early), (9, 0x301), (17, 0x301 + early)] {
            let m = Machine::new(&[[step, load(place)], NOP], &init, &words).run(2);
            let expected = if early == 1 { 0x2222 } else { 0xabcd };
            assert_eq!((m.get("a4l"), m.get("r1")), (expected, next), "{place} {early}");
        }
        let next = if early == 1 { 0xffff } else { 0x301 };
        let m = Machine::new(&[[step, DATA_HALF | 17 << 5], NOP, NOP], &init, &words).run(3);
        assert_eq!((m.word(0x300), m.word(0x301), m.get("r1")), (0x6789, 0x2222, next));
        let m = Machine::new(&[[store, load(17)], NOP], &init, &words).run(2);
        assert_eq!((m.get("a4l"), m.get("r1")), (0xabcd, next));
        // The accumulator that may stay as it is has no second writer.
        assert!(field_state(&[[step, WIDE_MOVE | 3 << 8], NOP], &init, &words).is_err());
    }
}

#[test]
fn a_narrow_field_counts_its_reads_per_zone() {
    // a3 = extractz(*r1, *(long*)r4), and both with a load on the right.
    let word = field_lane(EXTRACTZ, "abl", 3, 1, 4);
    let run = |high: u64, issue: [u32; 2]| {
        let init = [("r1", 0x300), ("r4", high), ("r2", 0x500), ("est", 0)];
        field_state(&[issue, NOP], &init, &[(0x300, 0xabcd), (high, 8), (high + 1, 4), (0x500, 7)])
    };
    assert_eq!(run(0x8100, shift_alone(word)).unwrap()[11], 0xbc);
    assert_eq!(run(0x8100, [word, word_move(HALF_DATA, 0, 2)]).unwrap()[11], 0xbc);
    for issue in [shift_alone(word), [word | 0x800000, 0x2bec00], [word, word_move(HALF_DATA, 0, 2)]] {
        let error = run(0x700, issue).unwrap_err();
        assert!(error.contains("Userop not hooked"), "{error}");
    }
}

#[test]
fn narrow_fields_have_no_reserved_operands_and_no_right_side() {
    let init = [("a0", 1), ("a1", 2), ("a2", 0x40008), ("r0", 0x300), ("est", 0)];
    let ok = field_lane(EXTRACTZ, "aac", 0, 1, 2);
    assert!(field_state(&[shift_alone(ok)], &init, &[]).is_ok());
    for word in [
        field_lane(EXTRACTZ, "aac", 6, 1, 2), field_lane(EXTRACTZ, "aac", 0, 6, 2), field_lane(EXTRACTZ, "aac", 0, 1, 6),
        field_lane(INSERT, "hhc", 6, 1, 2), field_lane(INSERT, "hhc", 0, 14, 2), field_lane(INSERT, "hhl", 0, 15, 0),
        field_lane(INSERT, "hac", 7, 1, 2), field_lane(EXTRACTS, "hac", 6, 1, 2), field_lane(EXTRACTS, "hsc", 14, 0, 2),
        field_lane(EXTRACTS, "aal", 0, 7, 0), 0x323400, 0x357400,
    ] {
        assert!(field_state(&[shift_alone(word)], &init, &[]).is_err(), "{word:x}");
        assert!(field_state(&[shift_alone(word | 1)], &init, &[]).is_err(), "{word:x}");
    }
    assert!(field_state(&[on_side(1, ok)], &init, &[]).is_err());
    // A field and a long word would be three stores.
    let store = field_lane(EXTRACTZ, "mac", 0, 1, 2);
    assert!(field_state(&[[store, long_store(0, 0, 4)], NOP], &init, &[]).is_err());
}

const FULL_MINMAX: u32 = 0xba;
const FFTV: u32 = 0xc5;

#[test]
fn a_full_comparison_reads_two_words_and_steps_each_pointer() {
    // cmp(*r0++, *(r5+1)) and cmpu(*(r2+21), *(r2+11)).
    assert_eq!(full(CMP, INCREMENT, DISPLACED + 5, 1), [0xa50001, 0xc24040]);
    assert_eq!(full(CMPU, DISPLACED + 2, DISPLACED + 2, 0xb15), [0xa20b15, 0xc24488]);
    for (first, second, low, at, other, r1, r5) in [
        (INCREMENT + 1, DISPLACED + 5, 1, 0xffff, 0x301, 0, 0x300),
        (DISPLACED + 1, DISPLACED + 5, 0xfe03, 2, 0x2fe, 0xffff, 0x300),
        (STEP_BY + 1, DISPLACED + 5, 0x204, 0xffff, 0x302, 3, 0x300),
        (INDEXED + 1, STEP_INDEX + 5, 0, 2, 0x300, 0xffff, 0x310),
        (DECREMENT + 1, STEP_BY + 5, 0xfd, 0xffff, 0x300, 0xfffe, 0x2fd),
        (PLAIN + 5, INCREMENT + 1, 0, 0x300, 0xffff, 0, 0x300),
        (FIXED, INCREMENT + 5, 0x1234, 0x1234, 0x300, 0xffff, 0x301),
        (PLAIN + 5, FIXED, 0x8765, 0x300, 0x8765, 0xffff, 0x300),
    ] {
        for (a, b, signed, unsigned) in [(0x8001, 3, 0x10, 1), (3, 0x8001, 0, 0), (7, 7, 8, 9)] {
            for (op, mask, flags) in [(CMP, 0x1a, signed), (CMPU, 9, unsigned)] {
                let init = [
                    ("r1", 0xffff), ("rn1", 3), ("r5", 0x300), ("rn5", 0x10),
                    ("est", 0x7fff), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ];
                let issue = full(op, first, second, low);
                let m = Machine::new(&[issue], &init, &[(at, a), (other, b)]).run(1);
                assert_eq!(m.get("est"), 0x7fff & !mask | flags, "{issue:x?} {a:x} {b:x}");
                assert_eq!((m.get("r1"), m.get("r5")), (r1, r5), "{issue:x?}");
            }
        }
    }
}

#[test]
fn two_compared_words_can_share_a_pointer() {
    let init = [("r0", 0x403), ("rn0", 3), ("pacfg", 3), ("rl0", 0x400), ("rm0", 3)];
    let words = [(0x403, 7), (0x404, 9), (0x406, 5), (0x402, 2)];
    for (first, second, low, flags, end) in [
        // The second word can lie outside the window. One correction covers both steps.
        (INCREMENT, INCREMENT, 0, 0x10, 0x401),
        (INCREMENT, PLAIN, 0, 0x10, 0x404),
        (PLAIN, INCREMENT, 0, 8, 0x400),
        (DECREMENT, DECREMENT, 0, 0, 0x401),
        (INCREMENT, STEP_INDEX, 0, 0x10, 0x402),
        (STEP_INDEX, PLAIN, 0, 8, 0x402),
        // Only a first unit step has an adder in front of the second.
        (STEP_INDEX, INCREMENT, 0, 8, 0xffff),
        // A displacement starts from the old pointer and needs no window.
        (INCREMENT, DISPLACED, 3, 0, 0x400),
        (DISPLACED, INCREMENT, 3, 0x10, 0x400),
        (INDEXED, DISPLACED, 0xff, 0, 0x403),
        (STEP_BY, DISPLACED, 0x301, 0, 0x400),
        (STEP_BY, INDEXED, 1, 0, 0x400),
        (DISPLACED, DISPLACED, 0x300, 0, 0x403),
    ] {
        let issue = full(CMP, first, second, low);
        let m = Machine::new(&[issue], &init, &words).run(1);
        assert_eq!((m.get("est"), m.get("r0")), (flags, end), "{issue:x?}");
    }
}

#[test]
fn both_compared_words_follow_their_own_store_and_pointer() {
    // One issue stores 9 over the 4 that one operand names.
    let init = [("a0l", 9), ("r1", 0x400), ("r5", 0x500), ("sp", 0x800)];
    let words = [(0x400, 4), (0x500, 4), (0x600, 9), (0x801, 0x600)];
    for (at, early, late) in [(0x400, 8, 0), (0x500, 8, 0x10)] {
        for (distance, flags) in [(1, early), (2, late), (3, late)] {
            let mut code = [full(MOVE, FIXED, LOW, at), NOP, NOP, NOP];
            code[distance] = full(CMP, PLAIN + 1, INCREMENT + 5, 0);
            let m = Machine::new(&code, &init, &words).run(distance + 1);
            assert_eq!((m.get("est"), m.get("r5")), (flags, 0x501), "{at:x} at +{distance}");
        }
    }
    // pop(r1) or pop(r5) brings the pointer to the 9 at 0x600.
    for (pop, late) in [(0x302602, 0), (0x30260a, 0x10)] {
        for (distance, flags) in [(1, 8), (2, 8), (3, late)] {
            let mut code = [[pop, NOP[1]], NOP, NOP, NOP];
            code[distance] = full(CMP, DISPLACED + 1, DISPLACED + 5, 0);
            let m = Machine::new(&code, &init, &words).run(distance + 1);
            assert_eq!(m.get("est"), flags, "{pop:x} at +{distance}");
        }
    }
}

#[test]
fn a_full_comparison_leaves_the_flags_of_the_right_side_to_the_next_issue() {
    // nop || cmp(a0l, a1l), then a full one, then a branch on each result.
    let init = [("a0l", 3), ("a1l", 5), ("r1", 0x400), ("r5", 0x401), ("est", 4)];
    let words = [(0x400, 7), (0x401, 7)];
    let code = [[NOP[0], 0x209a02], full(CMP, PLAIN + 1, PLAIN + 5, 0), [0x281c18, NOP[1]], NOP, NOP, NOP, NOP, NOP];
    let mut m = Machine::new(&code, &init, &words).run(2);
    assert_eq!(m.get("est"), 0x40c);
    m.cpu.execute_instruction().unwrap(); // if (eq1) goto 10
    assert_eq!(m.cpu.get_execute_address().get_offset(), 10 * 3);
    // The other order: the unsigned form changes C and Z of the left side alone.
    let code = [full(CMPU, PLAIN + 1, PLAIN + 5, 0), [NOP[0], 0x209a02], NOP];
    assert_eq!(Machine::new(&code, &init, &words).run(2).get("est"), 0x40d);
}

#[test]
fn a_full_comparison_takes_two_registers_from_different_ports() {
    let init = [
        ("r1", 0x11), ("rn6", 0x16), ("rl0", 0x20), ("rm2", 0x23), ("rl6", 0x25), ("rm4", 0x26), ("rf0", 0x30), ("rf4", 0x34),
        ("minmax", 0x32), ("ecfg", 0x3b), ("fftv", 0x1f), ("pacfg", 0x4000), ("a2h", 0x23),
    ];
    let window = |number: u32| 0xb0 + number;
    for (first, a, second, b) in [
        (R + 1, 0x11, window(5), 0x25),
        (window(3), 0x23, RN + 6, 0x16),
        (window(0), 0x20, window(6), 0x26),
        (window(12), 0x34, window(8), 0x30),
        (FULL_MINMAX, 0x32, RN + 6, 0x16),
        (window(12), 0x34, FULL_MINMAX, 0x32),
        (ECFG, 0x3b, R + 1, 0x11),
        (window(3), 0x23, FFTV, 0x1f),
        (FFTV, 0x1f, ECFG, 0x3b),
        (FFTV, 0x1f, PACFG, 0x4000),
        (PACFG, 0x4000, FULL_MINMAX, 0x32),
        (HIGH + 2, 0x23, window(3), 0x23),
    ] {
        for (x, p, y, q) in [(first, a, second, b), (second, b, first, a)] {
            let m = Machine::new(&[full(CMPU, x, y, 0)], &init, &[]).run(1);
            assert_eq!(m.get("est"), u64::from(p >= q) | u64::from(p == q) << 3, "{x:x} {y:x}");
        }
    }
    // pop(rm2) arrives after three issues, minmax = a0l after one.
    let words = [(0x801, 0xf007), (0x300, 7)];
    let init = [("rm2", 5), ("minmax", 5), ("a0l", 7), ("sp", 0x800), ("r4", 0x300)];
    for (write, register, news) in [(0x302626, window(3), 3), (0x313740, FULL_MINMAX, 1)] {
        for distance in 1..=3 {
            let mut code = [[write, NOP[1]], NOP, NOP, NOP];
            code[distance] = full(CMPU, register, PLAIN + 4, 0);
            let m = Machine::new(&code, &init, &words).run(distance + 1);
            assert_eq!(m.get("est"), if distance < news { 0 } else { 9 }, "{write:x} at +{distance}");
        }
    }
}

#[test]
fn a_gated_comparison_of_two_words_keeps_both_steps() {
    for channel in 0..2 {
        let [lo, hi] = full(CMPU, INCREMENT + 1, DECREMENT + 5, 0);
        let issue = [(lo & 0x3fffff) | (channel << 22), hi];
        for (early, current, step, flags) in [(0, 1, 0, 0), (1, 0, 1, 0), (1, 1, 1, 9)] {
            let init = [
                ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel)),
                ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r1", 0x400), ("r5", 0x500),
            ];
            let m = Machine::new(&[issue], &init, &[(0x400, 7), (0x500, 7)]).run(1);
            assert_eq!((m.get("r1"), m.get("r5"), m.get("est") & 0x3f), (0x400 + step, 0x500 - step, flags));
        }
    }
}

#[test]
fn compared_words_and_longs_stay_within_two_reads_of_a_zone() {
    // Two words of one bank, and a long on each border between the zones.
    let words = [(0x7ffe, 1), (0x7fff, 2), (0x8000, 3), (0xffff, 4), (0, 5)];
    for (first, second, start, flags, zones) in [
        (PLAIN + 1, DISPLACED + 1, 0x7ffe, 0x10, 0x11),
        (PLAIN + 1, INCREMENT + 1, 0x7ffe, 8, 2),
        (LONG + PLAIN + 1, ACC, 0x7fff, 8, 0x11),
        (ACC + 1, LONG + INCREMENT + 1, 0xffff, 8, 0x11),
        (LONG + FIXED, ACC + 1, 0, 8, 0x11),
    ] {
        let init = [("r1", start), ("a0", 0x30002), ("a1", 0x50004)];
        let low = if first == LONG + FIXED { 0xffff } else { 2 };
        let m = Machine::new(&[full(CMP, first, second, low)], &init, &words).run(1);
        assert_eq!(m.get("est"), flags, "{first:x} {second:x}");
        assert_eq!(m.get("readZones"), zones, "{first:x} {second:x}");
    }
}

#[test]
fn full_comparisons_refuse_unknown_pairs() {
    let window = |number: u32| 0xb0 + number;
    let mut words = vec![
        full(CMP, LITERAL, LOW, 1),           // a literal in front
        full(CMP, FIXED, FIXED, 1),           // two uses of the low 16 bits
        full(CMP, FIXED, DISPLACED + 1, 1),
        full(CMP, STEP_BY, LITERAL, 1),
        full(CMP, LONG, LONG + 4, 0),         // two longs
        full(CMP, STEP_BY + 1, PLAIN + 1, 2), // a displacement step, then its pointer
        full(CMP, STEP_BY + 6, INCREMENT + 6, 2),
        full(CMP, STEP_BY + 6, STEP_BY + 6, 2),
        full(CMP, LONG, PLAIN + 4, 0),        // a long and a word
        full(CMP, LONG, R + 4, 0),
        full(CMP, ACC, LOW + 1, 0),
        full(CMP, ACC + 6, ACC, 0),
        full(CMP, 0x80, LOW, 0),              // guard byte
        full(CMP, 0x9e, LOW, 0),              // x1
        full(CMP, LOW, 0xbb, 0),              // sp
        full(CMP, LOW, 0xc6, 0),              // btr1
        full(CMP, 0xd3, LONG, 0),             // lea and a long
        full(CMP, FULL_MINMAX, R + 3, 0),          // unknown port conflicts
        full(CMP, window(2), RN, 0),
        full(CMP, R + 5, window(4), 0),
        full(CMP, window(0), window(0), 0),
        full(CMP, FULL_MINMAX, FFTV, 0),
        full(CMP, FFTV, FULL_MINMAX, 0),
        full(CMP, ECFG, ECFG, 0),
        full(CMP, ACC, 0xd2, 0),              // lsa, lea
        full(CMP, 0xd3, ACC, 0),
    ];
    for state in [0xb9, 0xc1, 0xc2, 0xc3, 0xc4, 0xd4, 0xd5, 0xd6, 0xd7] {
        words.extend([full(CMP, state, LOW, 0), full(CMPU, PLAIN + 1, state, 0)]);
    }
    for mut word in words {
        for _ in 0..2 {
            let mut m = Machine::new(&[word, NOP, NOP], &[], &[]);
            let result = m.enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
            word[0] &= 0x3fffff; // ifexe(ce1)
        }
    }
}


#[test]
fn a_definition_runs_at_the_reference_not_at_its_table_address() {
    // Both units read the old a0l. They commit to different registers.
    let definition = cl_definition(
        cl_mac(16, 0, 1, 31, 18), cl_alu(32, 0, 1, 0),
        CL_NO_MAC, CL_NO_ALU, [0, 0], 0,
    );
    for index in [3, 0x103, 0x203, 0x303] {
        let packet = cliw(index, 12, [CL_NO_PORT; 4], [0, 0], 0);
        let issues = [packet, NOP];
        let mut m = Machine::with_cliw(&issues, &[(3, definition)], &[("a0", 6), ("a1", 7)], &[]);
        m.enter(0).unwrap();
        m.cpu.execute_instruction().unwrap();
        assert_eq!((m.get("a0"), m.get("a2")), (13, 42));
        assert_eq!(m.cpu.get_execute_address().get_offset(), 6);
    }
    // The next program has the same reference but no table.
    let packet = cliw(3, 12, [CL_NO_PORT; 4], [0, 0], 0);
    let mut m = Machine::new(&[packet, NOP], &[], &[]);
    assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })));
}

#[test]
fn cliw_the_extra_index_bit_is_not_a_proven_alias() {
    let packet = cliw(0x403, 12, [CL_NO_PORT; 4], [0, 0], 0);
    let add = one_alu(0, cl_alu(32, 0, 1, 0));
    let mut m = Machine::with_cliw(&[packet, NOP], &[(3, add)], &[("a0", 6), ("a1", 7)], &[]);
    assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })));
}

// ALU slots of a CLIW. Operand codes: a0l to a5l are 0 to 5, ff1 and ff2 6 and
// 7, a0h to a5h 8 to 13, a0 to a5 16 to 21, the ports 24 to 27, a port with
// an accumulator beside it 28 and 29, btr 30, nothing 31.

/// This operation alone in ALU1 or ALU2.
fn one_alu(side: usize, alu: u128) -> u128 {
    let at = |n| if n == side { alu } else { CL_NO_ALU };
    cl_definition(CL_NO_MAC, at(0), CL_NO_MAC, at(1), [0, 0], 0)
}

/// Ports 1 to 4 are *r0, *r4, *r5, *r1. With `long` port 1 is the long at r4.
/// The first two ports can be read. They write what a unit stores there.
fn alu_issue(definition: u128, long: bool, gates: u32) -> [[u32; 2]; 3] {
    let stores = |port: u128| [73, 52, 24, 3].iter().any(|at| [24 + port, 28 + port].contains(&(definition >> at & 31)));
    let [first, second] = [0, 1].map(|port| 1 | u32::from(stores(port)) << 1);
    let (ports, access) = if long { ([28, 0, CL_NO_PORT, CL_NO_PORT], [first; 2]) } else { ([0, 0, 1, 1], [first, second]) };
    [cliw(0, 12, ports, access, gates), NOP, NOP]
}

fn alu_machine(definition: u128, long: bool, registers: &[(&str, u64)], words: &[(u64, u64)]) -> Machine {
    let mut init = vec![("r0", 0x400), ("r1", 0x500), ("r4", 0x8000), ("r5", 0x8100)];
    init.extend_from_slice(registers);
    Machine::with_cliw(&alu_issue(definition, long, 0), &[(0, definition)], &init, words).run(3)
}

#[test]
fn cliw_word_operations_use_the_carry_and_the_flags_of_their_side() {
    // a4h = 5 op 7
    for (op, carry, value, flags) in [
        (0, 0, 0xfffe, 0x10), (1, 0, 2, 1), (2, 1, 0xfffe, 0x10), (2, 0, 0xfffd, 0x10), (3, 1, 2, 1), (3, 0, 1, 1),
        (32, 1, 12, 0), (33, 0, 12, 0), (33, 1, 13, 0), (34, 0, 12, 0), (35, 0, 12, 0),
        (9, 0, 4, 1), (45, 1, 6, 0), (14, 1, 0xfffb, 0x10), (47, 1, 5, 0), (37, 1, 0xfffa, 0x11),
        (49, 1, 5, 1), (52, 0, 7, 0), (54, 1, 2, 1), (12, 0, 0xffff, 0x10), (44, 1, 6, 0),
        (20, 1, 5, 0x11), (28, 0, 7, 0x10), (21, 1, 5, 0), (29, 1, 7, 0), (36, 1, 5, 0),
    ] {
        for side in 0..2 {
            let shift = 6 * side;
            let init = [("a2", 5), ("a3", 7), ("a4", 0x1122334455), ("est", carry << shift)];
            let m = alu_machine(one_alu(side, cl_alu(op, 2, 3, 12)), false, &init, &[]);
            assert_eq!((m.get("a4"), m.get("est")), (0x1100004455 | value << 16, flags << shift), "{op} {carry} {side}");
        }
    }
}

#[test]
fn cliw_magnitudes_and_half_sums_use_the_exact_number() {
    let run = |op, a, b| {
        let m = alu_machine(one_alu(1, cl_alu(op, 2, 3, 12)), false, &[("a2", a), ("a3", b)], &[]);
        (m.get("a4h"), m.get("est") >> 6)
    };
    assert_eq!(run(34, 10, 0xfffd), (13, 0));
    assert_eq!(run(35, 0xfffd, 10), (13, 0));
    // 0x7fff + 0x7fff fits after the shift, and -1 rounds down.
    assert_eq!(run(44, 0x7fff, 0x7fff), (0x7fff, 0));
    assert_eq!(run(44, 0xffff, 0), (0xffff, 0x10));
    assert_eq!(run(12, 3, 0), (1, 1));
}

#[test]
fn cliw_wide_sums_flag_the_sum_before_the_limit() {
    for side in 0..2 {
        for (ecfg, flags) in [(0, 0x36), (4, 0x32)] {
            let init = [("a2", 0x7fffffffff), ("a3", 1), ("ecfg", ecfg)];
            let m = alu_machine(one_alu(side, cl_alu(32, 18, 19, 20)), false, &init, &[]);
            assert_eq!((m.get("a4"), m.get("est")), (0x8000000000, flags << (6 * side)));
        }
    }
    // A wide sum reaches a half through bits 31 to 16. A word keeps its place.
    let m = alu_machine(one_alu(0, cl_alu(32, 18, 3, 12)), false, &[("a2", 0x12348000), ("a3", 0x7fff), ("a4", 0)], &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0x12340000, 0));
    let m = alu_machine(one_alu(0, cl_alu(32, 18, 19, 12)), false, &[("a2", 0x12348000), ("a3", 0x8000), ("a4", 0)], &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0x12350000, 0));
}

#[test]
fn cliw_sums_scale_and_limit_on_the_way_to_data() {
    for side in 0..2 {
        for (ecfg, value) in [(0, 0x80010000), (4, 0x7fffffff), (8, 0x7fffffff), (0x20, 0x40008000), (0x24, 0x3fffffff), (0x28, 0x40008000)] {
            let init = [("a2", 0x80000000), ("a3", 0x10000), ("ecfg", ecfg)];
            let sum = one_alu(side, cl_alu(32, 18, 19, 24));
            let m = alu_machine(sum, false, &init, &[]);
            assert_eq!((m.word(0x400), m.get("est")), (value >> 16, 0x24 << (6 * side)), "{ecfg:x} {side}");
            let m = alu_machine(sum, true, &init, &[]);
            assert_eq!((m.word(0x8000), m.word(0x8001)), (value & 0xffff, value >> 16), "{ecfg:x} {side}");
            assert_eq!(m.get("est"), 0x24 << (6 * side));
        }
    }
}

#[test]
fn cliw_ties_go_to_the_even_unit_only_without_a_sum() {
    // a4h = round(a2), a4h = round(a2 + a3), then the same into DATA.
    for (op, ecfg, half, word) in [(38, 0, 0x43, 0x43), (38, 2, 0x42, 0x42), (46, 2, 0x43, 0x43), (18, 2, 0x43, 0x43)] {
        let init = [("a2", 0x428000), ("a3", 0), ("ecfg", ecfg)];
        let m = alu_machine(one_alu(1, cl_alu(op, 18, 19, 12)), false, &init, &[]);
        assert_eq!(m.get("a4h"), half, "{op} {ecfg}");
        let m = alu_machine(one_alu(1, cl_alu(op, 18, 19, 24)), false, &init, &[]);
        assert_eq!(m.word(0x400), word, "{op} {ecfg}");
    }
    // SR1 moves the tie of a store to bit 16.
    for (op, word) in [(38, 0x20), (46, 0x21)] {
        let init = [("a2", 0x410000), ("a3", 0), ("ecfg", 0x22)];
        let m = alu_machine(one_alu(0, cl_alu(op, 18, 19, 24)), false, &init, &[]);
        assert_eq!((m.word(0x400), m.get("est")), (word, 0), "{op}");
    }
}

#[test]
fn a_cliw_choice_records_only_a_strict_first_operand() {
    // The history of the other side stays.
    for (op, first, second, value, taken) in [
        (16, 5, 7, 5, 1), (16, 7, 5, 5, 0), (16, 7, 7, 7, 0), (24, 7, 5, 7, 1), (24, 0xffff, 5, 5, 0),
        (25, 0xffff, 5, 0xffff, 1), (17, 0xffff, 5, 5, 0),
    ] {
        for side in 0..2 {
            let init = [("a2", first), ("a3", second), ("btr1", 0x4001), ("btr2", 0x4001)];
            let m = alu_machine(one_alu(side, cl_alu(op, 2, 3, 12)), false, &init, &[]);
            let mut history = [0x4001; 2];
            history[side] = 0x8002 | taken;
            assert_eq!((m.get("a4h"), [m.get("btr1"), m.get("btr2")]), (value, history), "{op} {side}");
        }
    }
}

#[test]
fn a_cliw_choice_keeps_the_address_of_its_operand_in_data() {
    for (first, second, a, word, value, kept) in [
        (26, 3, 7, 4, 4, 0x8100), (26, 3, 4, 4, 4, 0x1234), (26, 3, 3, 4, 3, 0x1234),
        // The address is that of the second operand here, though the first one wins.
        (3, 26, 3, 4, 3, 0x8100), (3, 26, 5, 4, 4, 0x1234),
    ] {
        for side in 0..2 {
            let m = alu_machine(one_alu(side, cl_alu(22, first, second, 12)), false, &[("a3", a), ("minmax", 0x1234)], &[(0x8100, word)]);
            assert_eq!((m.get("a4h"), m.get("minmax")), (value, kept), "{first} {second} {a}");
        }
    }
    // Port 2 can hold the operand, too.
    let m = alu_machine(one_alu(1, cl_alu(26, 25, 3, 12)), false, &[("a3", 7), ("minmax", 0)], &[(0x8000, 9)]);
    assert_eq!((m.get("a4h"), m.get("minmax")), (9, 0x8000));
}

#[test]
fn a_cliw_choice_extends_its_words_for_a_wide_place() {
    // ff1 and the word at r1 are signed, unless the operation is not.
    let (a0, a1, a4, ff1, word) = (0x12348001, 0x5500000003, 0xffffff0000, 0xfffe, 0xfff0);
    for (op, first, second, place, value, flags) in [
        // max(a4, a0l), max(a0l, a4), max(*ma4, ff1), max(ff1, a1l)
        (28, 20, 0, 21, 0xffffff8001, 0x10), (28, 0, 20, 21, 0xffffff8001, 0),
        (28, 27, 6, 21, 0xfffffffffe, 0x10), (28, 6, 1, 17, 3, 0x10),
        (20, 20, 0, 21, 0xffffff0000, 0x10), (20, 6, 1, 17, 0xfffffffffe, 0x10),
        (29, 6, 1, 17, 0xfffe, 1), (29, 20, 0, 21, 0xffffff0000, 1), (21, 20, 0, 21, 0x8001, 1),
    ] {
        for side in 0..2 {
            let init = [("a0", a0), ("a1", a1), ("a4", a4), ("a5", 0x7777777777), ("ff1", ff1)];
            let m = alu_machine(one_alu(side, cl_alu(op, first, second, place)), false, &init, &[(0x500, word)]);
            let name = if place == 21 { "a5" } else { "a1" };
            assert_eq!((m.get(name), m.get("est")), (value, flags << (6 * side)), "{op} {first} {second} {side}");
        }
    }
    // The difference of min(a4, a0l) leaves 40 bits. ALIM keeps L clear.
    for (ecfg, flags) in [(0, 0x16), (4, 0x12)] {
        let init = [("a0", a0), ("a4", 0x7fffffffff), ("ecfg", ecfg)];
        let m = alu_machine(one_alu(0, cl_alu(20, 20, 0, 21)), false, &init, &[]);
        assert_eq!((m.get("a5"), m.get("est")), (0xffffff8001, flags));
    }
}

#[test]
fn a_cliw_choice_of_unlike_widths_keeps_its_history_and_address() {
    for side in 0..2 {
        for (first, value, taken) in [(0xfffffffffd, 0xfffffffffe, 0), (0xfffffffffe, 0xfffffffffe, 0), (4, 4, 1)] {
            // a5 = maxbtr(a4, a0l)
            let init = [("a0", 0xfffe), ("a4", first), ("btr1", 0x4001), ("btr2", 0x4001)];
            let m = alu_machine(one_alu(side, cl_alu(24, 20, 0, 21)), false, &init, &[]);
            let mut history = [0x4001; 2];
            history[side] = 0x8002 | taken;
            assert_eq!((m.get("a5"), [m.get("btr1"), m.get("btr2")]), (value, history));
        }
        // a5 = minm(*ma3, a3), then with the operands exchanged
        for (first, second, a, value, kept) in [
            (26, 19, 5, 0xfffffffffc, 0x8100), (26, 19, 0xfffffffffc, 0xfffffffffc, 0x1234), (26, 19, 0xff00000000, 0xff00000000, 0x1234),
            (19, 26, 0xff00000000, 0xff00000000, 0x8100), (3, 26, 0x55555fff0, 0xfffffffff0, 0x8100),
        ] {
            let init = [("a3", a), ("minmax", 0x1234)];
            let m = alu_machine(one_alu(side, cl_alu(22, first, second, 21)), false, &init, &[(0x8100, 0xfffc)]);
            assert_eq!((m.get("a5"), m.get("minmax")), (value, kept), "{first} {second} {a:x}");
        }
    }
}

#[test]
fn a_cliw_choice_stores_words_as_a_long() {
    // *(long*)ma1 = min(a2l, a3l), and the unsigned maximum. SR1 halves the long.
    for (op, ecfg, long) in [(20, 0, 0xfffffffe_u64), (20, 0x20, 0xffffffff), (29, 0, 0xfffe), (29, 0x20, 0x7fff)] {
        let m = alu_machine(one_alu(1, cl_alu(op, 2, 3, 24)), true, &[("a2", 0xfffe), ("a3", 3), ("ecfg", ecfg)], &[]);
        assert_eq!((m.word(0x8000), m.word(0x8001)), (long & 0xffff, long >> 16), "{op} {ecfg:x}");
    }
}

#[test]
fn cliw_halves_have_no_carry_and_no_flags() {
    let init = [("a2", 0x00ffffffff), ("a3", 0x10001), ("est", 0xabf)];
    let m = alu_machine(one_alu(1, cl_alu(40, 18, 19, 20)), false, &init, &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0x0100000000, 0xabf));
    let m = alu_machine(one_alu(1, cl_alu(13, 19, 18, 20)), false, &init, &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0xff00020002, 0xabf));
    // The high half goes to btr1, the low one, a tie, to btr2.
    let init = [("a2", 0x10005), ("a3", 0x20005), ("btr1", 1), ("btr2", 1)];
    for (op, value, high) in [(15, 0x10005, 3), (30, 0x20005, 2)] {
        let m = alu_machine(one_alu(0, cl_alu(op, 18, 19, 20)), false, &init, &[]);
        assert_eq!((m.get("a4"), m.get("btr1"), m.get("btr2")), (value, high, 2), "{op}");
    }
}

#[test]
fn a_cliw_quotient_bit_leaves_the_dividend_alone() {
    for side in 0..2 {
        let init = [("a2", 3), ("a4", 0x30000), ("est", 0xabf), ("btr1", 1), ("btr2", 1)];
        let m = alu_machine(one_alu(side, cl_alu(7, 2, 20, 20)), false, &init, &[]);
        assert_eq!((m.get("a4"), m.get("est"), m.get("btr1"), m.get("btr2")), (0x30001, 0xabf, 1, 1));
        for place in [20, 31] {
            for (divisor, taken) in [(5, 1), (9, 0)] {
                let init = [("a2", divisor), ("a4", 7), ("est", 0xabf), ("btr1", 1), ("btr2", 1)];
                let m = alu_machine(one_alu(side, cl_alu(6, 18, 20, place)), false, &init, &[]);
                let mut history = [1; 2];
                history[side] = 2 | taken;
                assert_eq!((m.get("a4"), m.get("est"), [m.get("btr1"), m.get("btr2")]), (7, 0xabf, history));
            }
        }
    }
}

#[test]
fn the_first_cliw_alu_shifts_and_rotates() {
    let run = |op, first, place, registers: &[(&str, u64)]| {
        let m = alu_machine(one_alu(0, cl_alu(op, first, 3, place)), false, registers, &[]);
        (m.get(if place == 20 { "a4" } else { "a4h" }), m.get("est"))
    };
    let wide = |ecfg| [("a2", 0x12345678), ("a3", 4), ("ecfg", ecfg)];
    assert_eq!(run(57, 18, 20, &wide(0)), (0x123456780, 0x20));
    assert_eq!(run(57, 18, 20, &wide(4)), (0x7fffffff, 0x24));
    assert_eq!(run(56, 18, 20, &wide(4)), (0x123456780, 0x20));
    // Seven bits hold the count, so 0x7f is -1.
    let word = [("a2", 0x8001), ("a3", 0x7f), ("est", 1)];
    assert_eq!(run(57, 2, 12, &word), (0xc000, 0x11));
    assert_eq!(run(56, 2, 12, &word), (0x4000, 1));
    assert_eq!(run(62, 2, 12, &word), (3, 1));
    assert_eq!(run(63, 2, 12, &word), (0xc000, 0x11));
    assert_eq!(run(61, 2, 12, &[("a2", 3)]), (13, 0));
}

#[test]
fn cliw_fields_take_length_and_position_from_ff_or_an_accumulator() {
    for (control, registers) in [(6, [("ff2", 8), ("ff1", 4)]), (19, [("a3l", 8), ("a3h", 4)])] {
        let mut init = vec![("a2", 0xabcd), ("a4", 0x1234), ("est", 0x3f)];
        init.extend_from_slice(&registers);
        for (op, value, flags) in [(58, 0xffbc, 0x37), (59, 0xbc, 0x27)] {
            let m = alu_machine(one_alu(0, cl_alu(op, 2, control, 12)), false, &init, &[]);
            assert_eq!((m.get("a4h"), m.get("est")), (value, flags), "{op}");
        }
        // insert(*ma1, a2l, ...) reads the word that it changes.
        let m = alu_machine(one_alu(0, cl_alu(60, 2, control, 24)), false, &init, &[(0x400, 0x1234)]);
        assert_eq!((m.word(0x400), m.get("est")), (0x1cd4, 0x37));
        let m = alu_machine(one_alu(0, cl_alu(60, 2, control, 24)), true, &init, &[(0x8000, 0x1234), (0x8001, 0x5678)]);
        assert_eq!((m.word(0x8000), m.word(0x8001)), (0x1cd4, 0x5678));
        let m = alu_machine(one_alu(0, cl_alu(60, 2, control, 20)), false, &init, &[]);
        assert_eq!(m.get("a4"), 0x1cd4);
    }
}

#[test]
fn an_accumulator_beside_a_cliw_store_keeps_the_unscaled_result() {
    for side in 0..2 {
        let half = ["a0", "a1"][side];
        let run = |op, long, a, b, ecfg| {
            let init = [("a0", 0x1122334455), ("a1", 0x1122334455), ("a2", a), ("a3", b), ("ecfg", ecfg)];
            let m = alu_machine(one_alu(side, cl_alu(op, 18, 19, 28)), long, &init, &[]);
            let word = if long { m.word(0x8001) << 16 | m.word(0x8000) } else { m.word(0x400) };
            (m.get(half), word, m.get("est") >> (6 * side))
        };
        for (ecfg, word) in [(0, 0x8001), (8, 0x7fff), (0x20, 0x4000)] {
            assert_eq!(run(32, false, 0x80000000, 0x10000, ecfg), (0x1180014455, word, 0x24), "{ecfg:x}");
        }
        // A whole accumulator holds the number, so E alone sets no L.
        for (ecfg, long, flags) in [(0, 0x80010000, 0x20), (8, 0x7fffffff, 0x24), (0x20, 0x40008000, 0x20)] {
            assert_eq!(run(32, true, 0x80000000, 0x10000, ecfg), (0x80010000, long, flags), "{ecfg:x}");
        }
        // SR1 does not move the rounding here. DATA gets the cut half.
        assert_eq!(run(38, false, 0xc000, 0, 0x20), (0x1100014455, 0, 0));
        assert_eq!(run(46, false, 0xc000, 0, 0x20), (0x1100014455, 0, 0));
        // max(a2, a3) and a2 & a3
        assert_eq!(run(28, true, 0x90000000, 1, 8), (0x90000000, 0x7fffffff, 4));
        assert_eq!(run(49, true, 0x90000000, 0xf0000000, 0x28), (0x90000000, 0x90000000, 0x20));
    }
}

#[test]
fn cliw_moves_scale_registers_but_copy_data() {
    let init = [("a2", 0x1180014002), ("est", 0xabf & !0x104)];
    let run = |first, ecfg| {
        let mut registers = init.to_vec();
        registers.push(("ecfg", ecfg));
        let m = alu_machine(one_alu(1, cl_alu(36, first, 31, 24)), false, &registers, &[(0x8000, 0x8002)]);
        (m.word(0x400), m.get("est"))
    };
    let est = 0xabf & !0x104;
    assert_eq!(run(2, 0), (0x4002, est));
    assert_eq!(run(2, 0x20), (0x2001, est));
    assert_eq!(run(25, 0x20), (0x8002, est));
    // S limits an accumulator and leaves its trace in L alone.
    assert_eq!(run(18, 8), (0x7fff, est | 0x100));
    assert_eq!(run(18, 0), (0x8001, est));
}

#[test]
fn both_cliw_alus_read_before_either_writes() {
    // a2l = a3l || a3l = a2l
    let swap = cl_definition(CL_NO_MAC, cl_alu(36, 3, 31, 2), CL_NO_MAC, cl_alu(36, 2, 31, 3), [0, 0], 0);
    let m = alu_machine(swap, false, &[("a2", 5), ("a3", 0xfff9)], &[]);
    assert_eq!((m.get("a2"), m.get("a3"), m.get("est")), (0xfff9, 5, 0x10));
    // A new bit for btr1 beside a move into btr2.
    let both = cl_definition(CL_NO_MAC, cl_alu(16, 2, 3, 12), CL_NO_MAC, cl_alu(36, 2, 31, 30), [0, 0], 0);
    let m = alu_machine(both, false, &[("a2", 5), ("a3", 7), ("btr1", 1), ("btr2", 1)], &[]);
    assert_eq!((m.get("btr1"), m.get("btr2")), (3, 5));
    // a4h = btr2, with the flags of a word
    let m = alu_machine(one_alu(1, cl_alu(36, 30, 31, 12)), false, &[("a4", 7), ("btr1", 1), ("btr2", 0x8002)], &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0x80020007, 0x400));
}

#[test]
fn a_false_condition_stops_what_a_cliw_alu_writes_beside_its_result() {
    // Only the condition of its own side in EX counts.
    let alus = [cl_alu(22, 26, 3, 12), cl_alu(16, 2, 3, 13), cl_alu(16, 18, 3, 21)];
    for side in 0..2 {
        for early in [false, true] {
            for current in [false, true] {
                let mut init = held_conditions(side, early, current).to_vec();
                init.extend([("r0", 0x400), ("r1", 0x500), ("r4", 0x8000), ("r5", 0x8100), ("a2", 5), ("a3", 7)]);
                init.extend([("a4h", 1), ("a5h", 1), ("minmax", 1), ("btr1", 1), ("btr2", 1)]);
                let history = ["btr1", "btr2"][side];
                for (alu, name, place, before, value, after) in [
                    (alus[0], "minmax", "a4h", 1, 4, 0x8100), (alus[1], history, "a5h", 1, 5, 3), (alus[2], history, "a5", 0x10000, 5, 3),
                ] {
                    let definition = one_alu(side, alu);
                    let issues = alu_issue(definition, false, [8, 2][side]);
                    let m = Machine::with_cliw(&issues, &[(0, definition)], &init, &[(0x8100, 4)]).run(3);
                    let expected = if current { (value, after) } else { (before, 1) };
                    assert_eq!((m.get(place), m.get(name)), expected, "{side} {early} {current} {name}");
                }
            }
        }
    }
}

#[test]
fn cliw_multiplier_and_alu_share_one_word_selector_per_side() {
    let init = [("a0l", 2), ("a1l", 3), ("a2l", 11), ("ff1", 13), ("ff2", 17)];
    let words = [(0x400, 19), (0x8000, 23), (0x8100, 29), (0x500, 31)];
    for side in 0..2 {
        let pair = |mac, alu| if side == 0 {
            cl_definition(mac, alu, CL_NO_MAC, CL_NO_ALU, [0, 0], 0)
        } else {
            cl_definition(CL_NO_MAC, CL_NO_ALU, mac, alu, [0, 0], 0)
        };
        // a4 = 2 * 3 + addend; a5 = first + 11. Each word starts distinct.
        for (addend, first, product, sum) in [
            (6, 7, 19, 24), (7, 6, 19, 24), (7, 7, 23, 28),
            (6, 25, 5, 10), (25, 6, 5, 10), (27, 26, 5, 10), (24, 24, 25, 30),
            (2, 26, 17, 40), (24, 2, 25, 22),
        ] {
            let d = pair(cl_mac(24, 0, 1, addend, 20), cl_alu(32, first, 2, 21));
            let m = alu_machine(d, false, &init, &words);
            assert_eq!((m.get("a4"), m.get("a5")), (product, sum), "{side}: {addend}, {first}");
        }
        // The left factor and second ALU input have their own paths.
        let d = pair(cl_mac(24, 12, 1, 24, 20), cl_alu(32, 24, 7, 21));
        let m = alu_machine(d, false, &init, &words);
        assert_eq!((m.get("a4"), m.get("a5")), (58, 36));
        // The listing retains the encoded choices, not what wins on the path.
        let d = pair(cl_mac(24, 0, 1, 7, 20), cl_alu(32, 6, 2, 21));
        let text = cliw_text(plain_cliw(0, 0), (0, d));
        assert!(text.contains("a4 = a0l * a1l + ff2 || a5 = ff1 + a2l"), "{text}");
        for (mac, alu, long) in [
            (cl_mac(24, 0, 1, 23, 20), cl_alu(32, 6, 2, 21), false),
            (cl_mac(24, 0, 1, 24, 20), cl_alu(32, 7, 2, 21), true),
            (cl_mac(24, 0, 1, 7, 20), cl_alu(31, 6, 31, 31), false),
            (cl_mac(15, 15, 15, 7, 31), cl_alu(32, 6, 2, 21), false),
            (cl_mac(13, 15, 15, 7, 20), cl_alu(32, 6, 2, 21), false),
        ] {
            let d = pair(mac, alu);
            let mut m = Machine::with_cliw(&alu_issue(d, long, 0), &[(0, d)], &init, &words);
            let result = m.enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{d:x}: {result:?}");
        }
    }
}

#[test]
fn an_idle_cliw_alu_leaves_the_flags_to_the_multiplier() {
    // a2 = a0l * a1l gives a negative number.
    let product = cl_mac(16, 0, 1, 31, 18);
    let init = [("a0", 0xffff), ("a1", 1), ("a4", 7)];
    for (alu, flags) in [(CL_NO_ALU, 0x10), (cl_alu(31, 31, 31, 20), 0x10), (cl_alu(36, 0, 31, 24), 0), (cl_alu(40, 20, 20, 20), 0)] {
        let m = alu_machine(cl_definition(product, alu, CL_NO_MAC, CL_NO_ALU, [0, 0], 0), false, &init, &[]);
        assert_eq!((m.get("a2"), m.get("est")), (0xffffffffff, flags), "{alu:x}");
    }
    let m = alu_machine(one_alu(1, cl_alu(31, 31, 31, 20)), false, &[("a4", 7), ("est", 0xabf)], &[]);
    assert_eq!((m.get("a4"), m.get("est")), (0, 0xabf));
}

#[test]
fn unknown_cliw_alu_forms_are_refused() {
    let minimum = cl_alu(15, 18, 19, 20);
    let kept = |place| cl_alu(22, 26, 3, place);
    for (first, second) in [
        // ALU2 has no shifter and no pair of choices.
        (CL_NO_ALU, cl_alu(57, 2, 3, 12)),
        (CL_NO_ALU, minimum),
        // Two writes of btr2 or of minmax.
        (minimum, cl_alu(16, 2, 3, 13)),
        (kept(12), kept(13)),
        // Codes without a name, a choice of a wide operand into a word, and a
        // shift into two places.
        (cl_alu(10, 2, 3, 12), CL_NO_ALU),
        (cl_alu(20, 2, 19, 12), CL_NO_ALU),
        (cl_alu(28, 18, 3, 24), CL_NO_ALU),
        (cl_alu(57, 18, 3, 28), CL_NO_ALU),
    ] {
        let definition = cl_definition(CL_NO_MAC, first, CL_NO_MAC, second, [0, 0], 0);
        let mut m = Machine::with_cliw(&alu_issue(definition, false, 0), &[(0, definition)], &[], &[]);
        let result = m.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{first:x} {second:x}: {result:?}");
    }
}

/// The ports of one CLIW reference and the units that use them.
#[derive(Clone, Copy)]
struct PortIssue {
    frame: u32,
    codes: [u32; 4],
    access: [u32; 2],
    reads: u32,
    writes: u32,
}

/// Port `n` moves its source to `a<n-1>`. ALU1 stores a4l, or a4, to the first
/// port and ALU2 stores a5l to the second.
fn port_issue(at: u8, ports: PortIssue) -> ([u32; 2], (u8, u128)) {
    let long = |first: usize| ports.codes[first] >> 2 == 7;
    let mut macs = [CL_NO_MAC; 2];
    let mut alus = [CL_NO_ALU; 2];
    if ports.writes & 1 != 0 {
        alus[0] = cl_alu(36, if long(0) { 20 } else { 4 }, 31, 24);
    }
    if ports.writes & 2 != 0 {
        alus[1] = cl_alu(36, 5, 31, 25);
    }
    for port in (0..4u32).filter(|port| ports.reads >> port & 1 != 0) {
        let to = 16 + u128::from(port);
        // A factor is one word, so only an ALU takes a long one.
        if let Some(mac) = macs.iter_mut().find(|mac| **mac == CL_NO_MAC && !long(port as usize)) {
            *mac = cl_mac(4, 15, 8 + u128::from(port), 31, to);
        } else {
            *alus.iter_mut().find(|alu| **alu == CL_NO_ALU).unwrap() = cl_alu(36, 24 + u128::from(port), 31, to);
        }
    }
    let definition = cl_definition(macs[0], alus[0], macs[1], alus[1], [0, 0], 0);
    (cliw(at.into(), ports.frame, ports.codes, ports.access, 0), (at, definition))
}

const PORT_REGISTERS: [(&str, u64); 19] = [
    ("r0", 0x100), ("r1", 0x110), ("r2", 0x120), ("r3", 0x130),
    ("r4", 0x8200), ("r5", 0x8210), ("r6", 0x8220), ("r7", 0x8230),
    ("rn0", 3), ("rn1", 0xfffe), ("rn2", 7), ("rn4", 5), ("rn5", 9), ("rn6", 0xfffd),
    ("rf0", 8), ("rf4", 0xfff0), ("est", 0), ("a4", 0x11_2233_4455), ("a5", 0x66_7788_99aa),
];

/// Every word holds its own address plus 0x4000, so a value tells its place.
fn port_words() -> Vec<(u64, u64)> {
    (0x0f0..0x150).chain(0x81f0..0x8240).chain([0, 1, 0xfffe, 0xffff]).map(|at| (at, (at + 0x4000) & 0xffff)).collect()
}

fn port_machine(issues: &[PortIssue], changed: &[(&str, u64)]) -> Machine {
    let (mut code, definitions): (Vec<_>, Vec<_>) =
        issues.iter().enumerate().map(|(at, ports)| port_issue(at as u8, *ports)).unzip();
    code.extend([NOP; 3]);
    let registers: Vec<_> = PORT_REGISTERS.iter().chain(changed).copied().collect();
    Machine::with_cliw(&code, &definitions, &registers, &port_words())
}

const PORT_LOW: [&str; 4] = ["a0l", "a1l", "a2l", "a3l"];
const PORT_HIGH: [&str; 4] = ["a0h", "a1h", "a2h", "a3h"];
const NO: u32 = 24;
const PORT_RN: u32 = 4;
const UP: u32 = 8;
const DOWN: u32 = 12;
const BY_RF: u32 = 16;
const BY_RN: u32 = 20;
const LONG_PORT: u32 = 28;
const LOW_FIRST: u32 = 13;
const HIGH_FIRST: u32 = 14;
const SPLIT: u32 = 12;

/// Runs one reference. `from` lists port and address of each read.
fn check_ports(ports: PortIssue, changed: &[(&str, u64)], from: &[(usize, u64)], after: &[(&str, u64)]) -> Machine {
    let machine = port_machine(&[ports], changed).run(3);
    let about = format!("{:x} {:?} {:?}", ports.frame, ports.codes, ports.access);
    for &(port, at) in from {
        assert_eq!(machine.get(PORT_LOW[port - 1]), (at + 0x4000) & 0xffff, "{about}: port {port}");
    }
    for &(name, value) in after {
        assert_eq!(machine.get(name), value, "{about}: {name}");
    }
    machine
}

#[test]
fn cliw_frames_select_the_bank_of_each_port() {
    let codes = [UP + 1, DOWN + 2, BY_RF + 3, BY_RN];
    for (frames, from, after) in [
        ([0, 1, 2, 3, 12], [0x110, 0x8220, 0x8220, 0x103], [("r1", 0x111), ("r6", 0x821f), ("r7", 0x8230), ("r0", 0x100)]),
        ([4, 5, 6, 7, 13], [0x110, 0x120, 0x8220, 0x8205], [("r1", 0x111), ("r2", 0x11f), ("r7", 0x8230), ("r4", 0x8200)]),
        ([8, 9, 10, 11, 14], [0x8210, 0x8220, 0x138, 0x103], [("r5", 0x8211), ("r6", 0x821f), ("r3", 0x130), ("r0", 0x100)]),
    ] {
        for frame in frames {
            let from: Vec<_> = (1..).zip(from).collect();
            check_ports(PortIssue { frame, codes, access: [1, 1], reads: 15, writes: 0 }, &[], &from, &after);
        }
    }
}

#[test]
fn cliw_ports_share_a_pointer() {
    // Two reads through r0: the codes, the second address, and the pointer after them.
    for (codes, first, second, next) in [
        ([UP, UP], 0x100, 0x101, 0x102),
        ([DOWN, DOWN], 0x100, 0x0ff, 0x0fe),
        ([UP, DOWN], 0x100, 0x101, 0x100),
        ([UP, PORT_RN], 0x100, 0x101, 0x103),
        ([DOWN, PORT_RN], 0x100, 0x0ff, 0x103),
        ([UP, 0], 0x100, 0x101, 0x101),
        ([DOWN, 0], 0x100, 0x0ff, 0x0ff),
        ([UP, BY_RF], 0x100, 0x108, 0x101),
        ([UP, BY_RN], 0x100, 0x103, 0x101),
        ([PORT_RN, 0], 0x100, 0x100, 0x103),
        ([PORT_RN, BY_RF], 0x100, 0x108, 0x103),
        ([PORT_RN, UP], 0x100, 0x100, 0xffff),
        ([PORT_RN, PORT_RN], 0x100, 0x100, 0xffff),
        ([0, UP], 0x100, 0x100, 0x101),
        ([BY_RN, UP], 0x103, 0x100, 0x101),
        ([BY_RF, PORT_RN], 0x108, 0x100, 0x103),
    ] {
        let ports = PortIssue { frame: LOW_FIRST, codes: [codes[0], codes[1], NO, NO], access: [1, 1], reads: 3, writes: 0 };
        check_ports(ports, &[], &[(1, first), (2, second)], &[("r0", next)]);
        // The same pair on the outer ports.
        let ports = PortIssue { frame: SPLIT, codes: [codes[0], NO, NO, codes[1]], access: [1, 1], reads: 9, writes: 0 };
        check_ports(ports, &[], &[(1, first), (4, second)], &[("r0", next)]);
        let ports = PortIssue { frame: HIGH_FIRST, codes: [NO, NO, codes[0], codes[1]], access: [1, 1], reads: 12, writes: 0 };
        check_ports(ports, &[], &[(3, first), (4, second)], &[("r0", next)]);
    }
}

#[test]
fn cliw_steps_chain_whatever_the_multiplier_does() {
    // Neither its operation nor its left factor can change the addresses.
    for (pointer, op, left) in [(0, 16, 2), (1, 16, 4), (2, 16, 6), (3, 16, 8), (5, 16, 12), (7, 17, 0)] {
        let base = [0x100, 0x110, 0x120, 0x130, 0x8200, 0x8210, 0x8220, 0x8230][pointer as usize];
        let definition = cl_definition(cl_mac(op, left, 0, 31, 21), cl_alu(36, 24, 31, 16), CL_NO_MAC, cl_alu(36, 25, 31, 17), [0, 0], 0);
        let code = UP + (pointer & 3);
        let issue = cliw(0, if pointer < 4 { LOW_FIRST } else { HIGH_FIRST }, [code, code, NO, NO], [1, 1], 0);
        let machine = Machine::with_cliw(&[issue], &[(0, definition)], &PORT_REGISTERS, &port_words()).run(1);
        let name = PORT_REGISTERS[pointer as usize].0;
        assert_eq!([machine.get("a0l"), machine.get("a1l"), machine.get(name)], [base + 0x4000, base + 0x4001, base + 2], "{name}");
    }
}

#[test]
fn cliw_steps_chain_only_within_one_kind_of_access() {
    // Port 1 reads through r0++, port 2 stores through r0, then through r0++.
    for (second, next) in [(0, 0x101), (UP, 0xffff), (PORT_RN, 0xffff), (BY_RN, 0x101)] {
        let ports = PortIssue { frame: LOW_FIRST, codes: [UP, second, NO, NO], access: [1, 2], reads: 1, writes: 2 };
        let machine = check_ports(ports, &[], &[(1, 0x100)], &[("r0", next)]);
        assert_eq!(machine.word(if second == BY_RN { 0x103 } else { 0x100 }), 0x99aa);
        // The store comes first and the read second.
        let ports = PortIssue { frame: LOW_FIRST, codes: [UP, second, NO, NO], access: [2, 1], reads: 2, writes: 1 };
        let machine = check_ports(ports, &[], &[(2, if second == BY_RN { 0x103 } else { 0x100 })], &[("r0", next)]);
        assert_eq!(machine.word(0x100), 0x4455);
    }
    let ports = PortIssue { frame: LOW_FIRST, codes: [UP, UP, UP, UP], access: [2, 2], reads: 12, writes: 3 };
    let machine = check_ports(ports, &[], &[(3, 0x8200), (4, 0x8201)], &[("r0", 0x102), ("r4", 0x8202)]);
    assert_eq!([machine.word(0x100), machine.word(0x101)], [0x4455, 0x99aa]);

    // Port 2 stores in the other bank. Ports 1 and 4 still chain, 2 and 3 do not.
    let ports = PortIssue { frame: SPLIT, codes: [UP, UP, UP, UP], access: [1, 2], reads: 13, writes: 2 };
    let machine = check_ports(ports, &[], &[(1, 0x100), (3, 0x8200), (4, 0x101)], &[("r0", 0x102), ("r4", 0xffff)]);
    assert_eq!(machine.word(0x8200), 0x99aa);
    let ports = PortIssue { frame: SPLIT, codes: [UP, UP, UP, UP], access: [2, 1], reads: 14, writes: 1 };
    let machine = check_ports(ports, &[], &[(2, 0x8200), (3, 0x8201), (4, 0x100)], &[("r0", 0xffff), ("r4", 0x8202)]);
    assert_eq!(machine.word(0x100), 0x4455);

    // A port that reads and writes has one address and counts as a write.
    let ports = PortIssue { frame: LOW_FIRST, codes: [UP, UP, NO, NO], access: [3, 2], reads: 1, writes: 3 };
    let machine = check_ports(ports, &[], &[(1, 0x100)], &[("r0", 0x102)]);
    assert_eq!([machine.word(0x100), machine.word(0x101)], [0x4455, 0x99aa]);
}

#[test]
fn cliw_long_ports_take_the_pointer_behind_them() {
    // The two low bits of the first code do nothing.
    for (code, changed, low, high, next) in [
        (UP + 2, 0x120, 0x120, 0x121, 0x122),
        (DOWN + 2, 0x120, 0x120, 0x121, 0x11e),
        (PORT_RN + 2, 0x120, 0x120, 0x121, 0x127),
        (BY_RF + 2, 0x120, 0x128, 0x129, 0x120),
        (BY_RN + 2, 0x120, 0x127, 0x128, 0x120),
        (2, 0x120, 0x120, 0x121, 0x120),
        (UP + 2, 0xffff, 0xffff, 0, 1),
    ] {
        let ports = PortIssue { frame: LOW_FIRST, codes: [LONG_PORT + 1, code, NO, NO], access: [1, 1], reads: 1, writes: 0 };
        let machine = check_ports(ports, &[("r2", changed)], &[(1, low)], &[("r2", next), ("r1", 0x110)]);
        assert_eq!(machine.get("a0h"), (high + 0x4000) & 0xffff);
        let ports = PortIssue { frame: SPLIT, codes: [NO, NO, LONG_PORT, code], access: [1, 1], reads: 4, writes: 0 };
        let machine = check_ports(ports, &[("r2", changed)], &[(3, low)], &[("r2", next)]);
        assert_eq!(machine.get(PORT_HIGH[2]), (high + 0x4000) & 0xffff);
    }
    // The bank is that of the second port.
    let ports = PortIssue { frame: SPLIT, codes: [LONG_PORT, DOWN + 2, NO, UP + 2], access: [2, 2], reads: 8, writes: 1 };
    let machine = check_ports(ports, &[], &[(4, 0x120)], &[("r6", 0x821e), ("r2", 0x121)]);
    assert_eq!([machine.word(0x8220), machine.word(0x8221)], [0x4455, 0x2233]);
}

#[test]
fn cliw_pointers_follow_their_mode() {
    let pair = |first, second| PortIssue { frame: LOW_FIRST, codes: [first, second, NO, NO], access: [1, 1], reads: 3, writes: 0 };
    // The second address leaves the window. The sum of both steps is corrected once.
    let regular = [("pacfg", 2), ("rm0", 3), ("r0", 0x103)];
    check_ports(pair(UP, UP), &regular, &[(1, 0x103), (2, 0x104)], &[("r0", 0x101)]);
    check_ports(pair(UP, 0), &regular, &[(1, 0x103), (2, 0x104)], &[("r0", 0x104)]);
    check_ports(pair(BY_RN, UP), &regular, &[(1, 0x106), (2, 0x103)], &[("r0", 0x100)]);
    let special = [("pacfg", 0x30), ("rm2", 4), ("rl2", 0x11e), ("r2", 0x122)];
    check_ports(PortIssue { reads: 2, ..pair(NO, UP + 2) }, &special, &[(2, 0x122)], &[("r2", 0x11e)]);
    // Only a step by rn carries downwards.
    let reversed = [("pacfg", 1), ("rn0", 8), ("r0", 0x108)];
    check_ports(pair(PORT_RN, BY_RN), &reversed, &[(1, 0x108), (2, 0x110)], &[("r0", 0x104)]);
    check_ports(PortIssue { reads: 1, ..pair(UP, NO) }, &reversed, &[(1, 0x108)], &[("r0", 0x109)]);
}

#[test]
fn cliw_reads_only_the_ports_in_use() {
    // Three addresses in one zone, but only two words of it are read.
    let ports = PortIssue { frame: LOW_FIRST, codes: [UP, UP + 1, UP, NO], access: [1, 1], reads: 3, writes: 0 };
    let low = [("r4", 0x140)];
    check_ports(ports, &low, &[(1, 0x100), (2, 0x110)], &[("r0", 0x101), ("r1", 0x111), ("r4", 0x141)]);
    let mut machine = port_machine(&[PortIssue { reads: 7, ..ports }], &low);
    machine.enter(0).unwrap();
    assert!(machine.cpu.execute_instruction().is_err());
}

#[test]
fn cliw_ports_without_known_effects_stay_undefined() {
    let good = PortIssue { frame: LOW_FIRST, codes: [UP, NO, NO, NO], access: [1, 1], reads: 1, writes: 0 };
    let bad = [
        PortIssue { frame: 15, ..good },
        PortIssue { access: [2, 1], ..good },
        PortIssue { access: [0, 1], ..good },
        PortIssue { access: [1, 1], reads: 0, writes: 1, ..good },
        PortIssue { access: [3, 1], ..good },
        PortIssue { access: [1, 2], ..good },
        PortIssue { reads: 2, ..good },
        PortIssue { reads: 4, ..good },
        PortIssue { codes: [25, NO, NO, NO], ..good },
        PortIssue { codes: [NO, LONG_PORT, NO, NO], reads: 0, ..good },
        PortIssue { codes: [LONG_PORT, NO, NO, NO], ..good },
        PortIssue { codes: [LONG_PORT, UP, NO, NO], reads: 3, ..good },
        PortIssue { codes: [LONG_PORT, UP, NO, NO], access: [2, 1], reads: 0, writes: 1, ..good },
        PortIssue { frame: SPLIT, codes: [LONG_PORT, UP, UP + 1, NO], ..good },
        PortIssue { frame: SPLIT, codes: [UP, NO, LONG_PORT, UP + 1], ..good },
    ];
    port_machine(&[good], &[]).run(3);
    for ports in bad {
        let result = port_machine(&[ports], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{:x} {:?} {:?}: {result:?}", ports.frame, ports.codes, ports.access);
    }
}

fn cliw_text(reference: [u32; 2], definition: (u8, u128)) -> String {
    full_text(reference, &[definition])
}

fn full_text(pair: [u32; 2], table: &[(u8, u128)]) -> String {
    struct Text(String);
    impl kuna_sleigh::translate::AssemblyEmit for Text {
        fn dump(&mut self, _: &Address, name: &str, body: &str) {
            self.0 = format!("{name} {body}");
        }
    }
    let sleigh = Machine::program_with_table(&[pair], table);
    let code = Rc::clone(sleigh.base().manager_rc().get_space_by_name("CODE").unwrap());
    let mut text = Text(String::new());
    assert_eq!(sleigh.print_assembly(&mut text, &Address::new(code, 0)).unwrap(), 6);
    text.0
}

#[test]
fn cliw_listing_names_every_port() {
    for (frame, codes, want) in [
        (SPLIT, [NO, NO, NO, NO], "()"),
        (SPLIT, [UP + 1, 0, BY_RF + 1, BY_RN], "(r1++, r4, r5+rf4, r0+rn0)"),
        (HIGH_FIRST, [NO, NO, NO, DOWN], "(, , , r0--)"),
        (LOW_FIRST, [LONG_PORT, PORT_RN + 1, UP + 1, NO], "((long*)(r1+=rn1), r5++)"),
        (LOW_FIRST, [UP, NO, LONG_PORT, DOWN + 2], "(r0++, , (long*)r6--)"),
    ] {
        let ports = PortIssue { frame, codes, access: [1, 1], reads: 0, writes: 0 };
        let (reference, definition) = port_issue(0, ports);
        let text = cliw_text(reference, definition);
        assert!(text.starts_with(&format!("cliw 0x0{want}")), "{text}");
    }
}

#[test]
fn cliw_ports_see_old_pointers_and_old_data() {
    // r0 = a1l lands two issues too late for the next ones.
    let load = full(MOVE, R, LOW + 1, 0);
    let ports = PortIssue { frame: LOW_FIRST, codes: [UP, NO, NO, NO], access: [1, 1], reads: 1, writes: 0 };
    let (reference, definition) = port_issue(0, ports);
    for (gap, from, next) in [(0, 0x100, 0x120), (1, 0x100, 0xffff), (2, 0x120, 0x121)] {
        let mut issues = vec![load];
        issues.extend(std::iter::repeat(NOP).take(gap));
        issues.extend([reference, NOP, NOP, NOP]);
        let registers: Vec<_> = PORT_REGISTERS.iter().copied().chain([("a1", 0x120)]).collect();
        let machine = Machine::with_cliw(&issues, &[definition], &registers, &port_words()).run(gap + 5);
        assert_eq!((machine.get("a0l"), machine.get("r0")), (from + 0x4000, next), "{gap} between");
    }
    // A step is ready for the next issue, a store only for the one after it.
    let store = PortIssue { access: [2, 1], reads: 0, writes: 1, ..ports };
    let again = PortIssue { codes: [DOWN, NO, NO, NO], ..ports };
    let machine = port_machine(&[store, again, PortIssue { reads: 0, ..ports }], &[("r0", 0x100)]).run(6);
    assert_eq!((machine.get("a0l"), machine.get("r0"), machine.word(0x100)), (0x4101, 0x101, 0x4455));
    let read = PortIssue { codes: [BY_RN, NO, NO, NO], ..ports };
    let minus = [("rn0", 0xffff)];
    let machine = port_machine(&[store, read], &minus).run(4);
    assert_eq!(machine.get("a0l"), 0x4100);
    let machine = port_machine(&[store, PortIssue { reads: 0, ..read }, read], &minus).run(5);
    assert_eq!(machine.get("a0l"), 0x4455);
}

#[test]
fn cliw_an_earlier_step_on_r2_cannot_stop_the_chain_on_r4() {
    let ports = PortIssue {
        frame: LOW_FIRST, codes: [PORT_RN + 2, NO, UP, UP], access: [1, 1], reads: 13, writes: 0,
    };
    check_ports(ports, &[("stepMask", 0)], &[(1, 0x120), (3, 0x8200), (4, 0x8201)], &[("r2", 0x127), ("r4", 0x8202)]);
}

// Multiplier units of a CLIW. Factor codes: a0l to a3l are 0 to 3, a0h to a3h
// 4 to 7, the ports 8 to 11, ff1, ff2, rn, x. Wide codes: halves 0 to 13,
// a0 to a5 are 16 to 21, ff12 23, the ports 24 to 27, nothing 31.
const CL_X: u128 = 15;
const CL_NONE: u128 = 31;
const CL_ACC: u128 = 16;
const CL_PORT: u128 = 24;

/// One issue with these two multiplier units and nothing else.
fn macs(mac1: u128, mac2: u128) -> u128 {
    cl_definition(mac1, CL_NO_ALU, mac2, CL_NO_ALU, [0, 0], 0)
}

/// A reference without addresses.
fn plain_cliw(index: u32, gates: u32) -> [u32; 2] {
    cliw(index, 12, [CL_NO_PORT; 4], [0, 0], gates)
}

/// Port 1 is *r1, port 2 *r4.
fn ported(index: u32, access: [u32; 2]) -> [u32; 2] {
    cliw(index, 12, [1, if access[1] == 0 { CL_NO_PORT } else { 0 }, CL_NO_PORT, CL_NO_PORT], access, 0)
}

#[test]
fn cliw_products_extend_each_factor_and_flag_their_own_side() {
    let init = [("a0l", 0xffff), ("a1l", 0xfffe)];
    for (op, value, flags) in [
        (16, 2, 0),
        (17, 0xffffff0002, 0x10),
        (18, 0xfffffe0002, 0x10),
        (19, 0x00fffd0002, 0x20),
    ] {
        let unit = cl_mac(op, 0, 1, CL_NONE, CL_ACC + 2);
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, macs(unit, CL_NO_MAC))], &init, &[]).run(1);
        assert_eq!((m.get("a2"), m.get("est")), (value, flags), "{op}");
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, macs(CL_NO_MAC, unit))], &init, &[]).run(1);
        assert_eq!((m.get("a2"), m.get("est")), (value, flags << 6), "{op}");
    }
}

#[test]
fn both_cliw_products_read_before_either_writes() {
    // a0 = a1l * a2l || a1 = a0l * a2l, twice.
    let definition = macs(cl_mac(16, 1, 2, CL_NONE, CL_ACC), cl_mac(16, 0, 2, CL_NONE, CL_ACC + 1));
    let init = [("a0", 3), ("a1", 5), ("a2", 7)];
    let code = [plain_cliw(0, 0); 2];
    let m = Machine::with_cliw(&code, &[(0, definition)], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (35, 21));
    let m = Machine::with_cliw(&code, &[(0, definition)], &init, &[]).run(2);
    assert_eq!((m.get("a0"), m.get("a1")), (147, 245));
}

#[test]
fn a_cliw_product_limits_a_half_and_a_stored_word_differently() {
    // 0x8000 squared is 0x80000000 as a fraction, which needs bit 32.
    let init = |ecfg| [("a0l", 0x8000), ("a1l", 0x8000), ("r1", 0x300), ("ecfg", ecfg)];
    for (ecfg, half, word, half_flags, word_flags) in [
        (0x01, 0x8000, 0x8000, 0x24, 0x24),
        (0x05, 0x7fff, 0x7fff, 0x24, 0x24),
        (0x09, 0x8000, 0x7fff, 0x20, 0x24),
        (0x21, 0x8000, 0x4000, 0x24, 0x24),
        (0x25, 0x7fff, 0x3fff, 0x24, 0x24),
        (0x29, 0x8000, 0x4000, 0x24, 0x24),
    ] {
        let to_half = macs(cl_mac(16, 0, 1, CL_NONE, 11), CL_NO_MAC);
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, to_half)], &init(ecfg), &[]).run(1);
        assert_eq!((m.get("a3h"), m.get("a3l"), m.get("est")), (half, 0, half_flags), "{ecfg:x}");
        let to_word = macs(cl_mac(16, 0, 1, CL_NONE, CL_PORT), CL_NO_MAC);
        let code = [ported(0, [2, 0]), NOP, NOP];
        let m = Machine::with_cliw(&code, &[(0, to_word)], &init(ecfg), &[]).run(3);
        assert_eq!((m.word(0x300), m.get("est")), (word, word_flags), "{ecfg:x}");
    }
    // An unsigned factor passes both limiters, but not the scaling.
    for (ecfg, word, flags) in [(0x0d, 0x8000, 0x20), (0x29, 0x4000, 0x24)] {
        let to_word = macs(cl_mac(19, 0, 1, CL_NONE, CL_PORT), CL_NO_MAC);
        let m = Machine::with_cliw(&[ported(0, [2, 0]), NOP, NOP], &[(0, to_word)], &init(ecfg), &[]).run(3);
        assert_eq!((m.word(0x300), m.get("est")), (word, flags), "{ecfg:x}");
    }
}

#[test]
fn a_cliw_addend_has_the_scale_of_its_width() {
    // 3 * 5, plus a word, an accumulator or an accumulator moved down.
    let init = |ecfg| [("a0l", 3), ("a1l", 5), ("a2", 0x40001), ("a3l", 2), ("ecfg", ecfg)];
    for (op, addend, ecfg, value) in [
        (24, 3, 0, 17),
        (24, 3, 1, 0x2001e),
        (24, CL_ACC + 2, 1, 0x4001f),
        (28, 3, 0, 0xfffffffff3),
        (28, CL_ACC + 2, 0, 0x3fff2),
        (7, CL_ACC + 2, 0, 19),
        (7, CL_ACC + 2, 1, 34),
    ] {
        let unit = cl_mac(op, 0, 1, addend, CL_ACC + 4);
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, macs(unit, CL_NO_MAC))], &init(ecfg), &[]).run(1);
        assert_eq!(m.get("a4"), value, "{op} {addend} {ecfg}");
    }
}

#[test]
fn cliw_rounding_knows_ties_and_the_scaled_store() {
    // round(a2) breaks a tie to even with R, round(a0l * a1l + a2) does not.
    for (ecfg, start, alone, sum) in [
        (0, 0x28000, 0x30000, 0x30000),
        (2, 0x28000, 0x20000, 0x30000),
        (2, 0x18000, 0x20000, 0x20000),
        (2, 0x28001, 0x30000, 0x30000),
    ] {
        let definition = macs(
            cl_mac(6, CL_X, CL_X, CL_ACC + 2, CL_ACC + 4),
            cl_mac(0, 0, 1, CL_ACC + 2, CL_ACC + 5),
        );
        let init = [("a2", start), ("ecfg", ecfg)];
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, definition)], &init, &[]).run(1);
        assert_eq!((m.get("a4"), m.get("a5")), (alone, sum), "{ecfg:x} {start:x}");
    }
    // A stored word is rounded at bit 17 when SR1 will halve it.
    for (ecfg, start, word) in [(0, 0x17fff, 1), (0, 0x18000, 2), (0x20, 0x18000, 1), (0x20, 0xffff, 0), (0x20, 0x10000, 1)] {
        let definition = macs(cl_mac(6, CL_X, CL_X, CL_ACC + 2, CL_PORT), CL_NO_MAC);
        let init = [("a2", start), ("r1", 0x300), ("ecfg", ecfg)];
        let m = Machine::with_cliw(&[ported(0, [2, 0]), NOP, NOP], &[(0, definition)], &init, &[(0x300, 0x5555)]).run(3);
        assert_eq!(m.word(0x300), word, "{ecfg:x} {start:x}");
    }
}

#[test]
fn without_a_left_factor_the_unit_moves_adds_and_steps() {
    let init = [("a0", 0xff00010002), ("a1h", 7), ("a2h", 0), ("a2l", 9), ("ff1", 0xfffe)];
    let none = CL_NONE;
    for (unit, name, value, flags) in [
        (cl_mac(4, CL_X, 5, none, CL_ACC + 4), "a4", 7, 0),           // a4 = a1h
        (cl_mac(4, CL_X, CL_X, CL_ACC, 13), "a5h", 1, 0x34),          // a5h = a0 loses its guard bits
        (cl_mac(5, CL_X, 12, 9, 12), "a4h", 5, 1),                    // a4h = ff1 + a1h
        (cl_mac(5, CL_X, 12, CL_ACC + 2, CL_ACC + 4), "a4", 7, 1),    // a4 = ff1 + a2
        (cl_mac(8, CL_X, 5, 10, 12), "a4h", 0xfff9, 0x10),            // a4h = a2h - a1h
        (cl_mac(28, CL_X, CL_X, 10, 13), "a5h", 0xffff, 0x10),        // a5h = a2h - 1
        (cl_mac(24, CL_X, 5, none, CL_ACC + 4), "a4", 8, 0),          // a4 = a1h + 1
        (cl_mac(13, CL_X, CL_X, none, CL_ACC), "a0", 0, 8),
        (cl_mac(13, CL_X, CL_X, 9, CL_ACC + 4), "a4", 7, 0),
    ] {
        let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, macs(unit, CL_NO_MAC))], &init, &[]).run(1);
        assert_eq!((m.get(name), m.get("est")), (value, flags), "{unit:x}");
    }
    // Any other left factor multiplies, also in a move: a4 = a1h * a2l.
    let unit = cl_mac(4, 5, 2, none, CL_ACC + 4);
    let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, macs(unit, CL_NO_MAC))], &init, &[]).run(1);
    assert_eq!(m.get("a4"), 63);
}

#[test]
fn an_x_on_the_right_leaves_only_a_step_of_the_addend() {
    // Fraction mode would double a product, and the factors would show in it.
    let common = [("a0l", 3), ("a1h", 5), ("a3h", 7), ("x1", 9), ("x2", 9), ("ff1", 0xffff), ("ff2", 0xffff), ("r1", 0x300)];
    let wide = CL_ACC + 2;
    for (op, addend, dst, a2, name, value, flags) in [
        (24, wide, CL_ACC + 4, 0x12345678, "a4", 0x12345679, 0),
        (28, wide, CL_ACC + 4, 0x12345678, "a4", 0x12345677, 1),
        (28, wide, CL_ACC + 4, 0, "a4", 0xffffffffff, 0x10),
        (24, wide, CL_ACC + 4, 0x7fffffffff, "a4", 0x8000000000, 0x36),
        (24, wide, 12, 0xffff, "a4h", 1, 0),              // a4h = a2 + 1 counts from bit 0
        (24, 10, 12, 0x7fff0000, "a4h", 0x8000, 0x24),    // a4h = a2h + 1 from bit 16
        (28, 10, CL_ACC + 4, 0x80000000, "a4", 0xffffff7fff, 0x11),
        (24, 23, CL_ACC + 4, 0, "a4", 0, 9),              // a4 = ff12 + 1
        (24, CL_PORT, CL_ACC + 4, 0, "a4", 0xffffff8001, 0x10),
    ] {
        for (left, side) in [(0, 0), (5, 0), (7, 1), (CL_X, 0), (CL_X, 1)] {
            let unit = cl_mac(op, left, CL_X, addend, dst);
            let definition = if side == 0 { macs(unit, CL_NO_MAC) } else { macs(CL_NO_MAC, unit) };
            let mut init = common.to_vec();
            init.extend([("a2", a2), ("ecfg", 1)]);
            let code = [if addend == CL_PORT { ported(0, [1, 0]) } else { plain_cliw(0, 0) }];
            let m = Machine::with_cliw(&code, &[(0, definition)], &init, &[(0x300, 0x8000)]).run(1);
            assert_eq!((m.get(name), m.get("est")), (value, flags << (6 * side)), "{unit:x} {side}");
            assert_eq!((m.get("x1"), m.get("x2")), (9, 9));
        }
    }
    // a0h = *ma1 = a2 + 1: only the word in DATA is halved. A false condition stops both.
    let definition = macs(cl_mac(24, 5, CL_X, wide, 28), CL_NO_MAC);
    let init = [("a0h", 6), ("a2", 0x1ffff), ("r1", 0x300), ("ecfg", 0x20), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
    for (gates, half, word) in [(0, 2, 1), (4, 6, 8)] {
        let store = cliw(0, 12, [1, CL_NO_PORT, CL_NO_PORT, CL_NO_PORT], [2, 0], gates);
        let m = Machine::with_cliw(&[store, NOP, NOP], &[(0, definition)], &init, &[(0x300, 8)]).run(3);
        assert_eq!((m.get("a0h"), m.word(0x300)), (half, word), "{gates}");
    }
}

#[test]
fn a_cliw_nop_clears_its_destination_without_flags() {
    let definition = macs(cl_mac(15, 0, CL_X, CL_NONE, CL_ACC), cl_mac(15, CL_X, CL_X, CL_NONE, 9));
    let init = [("a0", 0x1234567890), ("a1", 0x55aa33cc77), ("x1", 5), ("est", 0x1041)];
    let m = Machine::with_cliw(&[plain_cliw(0, 0)], &[(0, definition)], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1h"), m.get("a1l"), m.get("x1")), (0, 0, 0xcc77, 5));
    assert_eq!(m.get("est") & 0xfff, 0x41);
}

#[test]
fn a_moved_word_is_scaled_only_if_a_register_supplies_it() {
    for (unit, ecfg, word, flags) in [
        (cl_mac(4, CL_X, 6, CL_NONE, CL_PORT + 1), 0x20, 0xc000, 0),      // *ma2 = a2h
        (cl_mac(4, CL_X, 8, CL_NONE, CL_PORT + 1), 0x20, 0x8001, 0),      // *ma2 = *ma1
        (cl_mac(4, CL_X, CL_X, CL_ACC + 3, CL_PORT + 1), 0, 0x2345, 0),   // *ma2 = a3
        (cl_mac(4, CL_X, CL_X, CL_ACC + 3, CL_PORT + 1), 8, 0x7fff, 4),
        (cl_mac(4, CL_X, CL_X, CL_ACC + 3, CL_PORT + 1), 0x28, 0x91a2, 0),
    ] {
        let init = [("a2h", 0x8001), ("a3", 0x0123456789), ("r1", 0x300), ("r4", 0x400), ("ecfg", ecfg)];
        let code = [ported(0, [1, 2]), NOP, NOP];
        let m = Machine::with_cliw(&code, &[(0, macs(unit, CL_NO_MAC))], &init, &[(0x300, 0x8001)]).run(3);
        assert_eq!((m.word(0x400), m.get("est")), (word, flags), "{unit:x} {ecfg:x}");
    }
}

#[test]
fn x_keeps_a_left_factor_from_data_for_the_next_cliw() {
    // a0 = *ma1 * a2l, then a1 = x * a2l. An accumulator on the left leaves x alone.
    for (left, kept) in [(8, 6), (12, 11), (2, 5)] {
        for side in 0..2 {
            let units = |unit| if side == 0 { macs(unit, CL_NO_MAC) } else { macs(CL_NO_MAC, unit) };
            let definitions = [
                (0, units(cl_mac(16, left, 2, CL_NONE, CL_ACC))),
                (1, units(cl_mac(16, CL_X, 2, CL_NONE, CL_ACC + 1))),
            ];
            let init = [("a2l", 3), ("ff1", 11), ("x1", 5), ("x2", 5), ("r1", 0x300)];
            let code = [ported(0, [1, 0]), plain_cliw(1, 0)];
            let m = Machine::with_cliw(&code, &definitions, &init, &[(0x300, 6)]).run(2);
            assert_eq!(m.get("a1"), 3 * kept, "{left} {side}");
            assert_eq!(m.get(["x1", "x2"][side]), kept);
            assert_eq!(m.get(["x2", "x1"][side]), 5);
        }
    }
}

#[test]
fn a_cliw_reads_the_old_word_behind_its_own_store() {
    // *ma2 = a0l * a1l, then a4 = *ma1 * a1l at the same address, 1 or 2 issues later.
    let definitions = [
        (0, macs(cl_mac(16, 0, 1, CL_NONE, CL_PORT + 1), CL_NO_MAC)),
        (1, macs(cl_mac(16, 8, 1, CL_NONE, CL_ACC + 4), CL_NO_MAC)),
    ];
    let init = [("a0l", 0x4000), ("a1l", 8), ("r1", 0x300), ("r4", 0x300)];
    let store = cliw(0, 12, [CL_NO_PORT, 0, CL_NO_PORT, CL_NO_PORT], [0, 2], 0);
    for (code, seen) in [(vec![store, ported(1, [1, 0])], 5), (vec![store, NOP, ported(1, [1, 0])], 2)] {
        let count = code.len();
        let m = Machine::with_cliw(&code, &definitions, &init, &[(0x300, 5)]).run(count);
        assert_eq!(m.get("a4"), 8 * seen);
    }
}

#[test]
fn a_false_condition_stops_one_cliw_product() {
    // Gate 4 belongs to MAC1, gate 1 to MAC2. Static conditions, both off.
    let definition = macs(cl_mac(16, 0, 1, CL_NONE, CL_ACC + 2), cl_mac(16, 0, 1, CL_NONE, CL_ACC + 3));
    let init = [("a0l", 3), ("a1l", 5), ("a2", 1), ("a3", 2), ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", 8)];
    for (gates, a2, a3, flags) in [(0, 15, 15, 0), (4, 1, 15, 8), (1, 15, 2, 0), (5, 1, 2, 8)] {
        let m = Machine::with_cliw(&[plain_cliw(0, gates)], &[(0, definition)], &init, &[]).run(1);
        assert_eq!((m.get("a2"), m.get("a3"), m.get("est") & 0xfff), (a2, a3, flags), "{gates}");
    }
}

#[test]
fn a_cliw_result_beside_a_stored_word_keeps_its_own_scale() {
    // a0h = *ma1 = a1l * a3l + a2 with a product of zero, or round(...).
    // MAC2 has a1h instead. The word alone is rounded at bit 17 with SR1.
    for (op, sum, ecfg, half, word, flags) in [
        (24, 0x80000000, 0x00, 0x8000, 0x8000, 0x24),
        (24, 0x80000000, 0x04, 0x7fff, 0x7fff, 0x24),
        (24, 0x80000000, 0x08, 0x8000, 0x7fff, 0x24),
        (24, 0x80000000, 0x0c, 0x7fff, 0x7fff, 0x24),
        (24, 0x80000000, 0x20, 0x8000, 0x4000, 0x24),
        (24, 0x80000000, 0x24, 0x7fff, 0x3fff, 0x24),
        (24, 0x00030000, 0x20, 3, 1, 0),
        (0, 0x7fff0001, 0x20, 0x7fff, 0x3fff, 0),
        (0, 0x0000c000, 0x20, 1, 0, 0),
        (0, 0x00018000, 0x20, 2, 1, 0),
    ] {
        for side in 0..2 {
            let unit = cl_mac(op, 1, 3, CL_ACC + 2, 28);
            let definition = if side == 0 { macs(unit, CL_NO_MAC) } else { macs(CL_NO_MAC, unit) };
            let init = [("a0l", 0x1111), ("a1l", 0), ("a3l", 9), ("a2", sum), ("r1", 0x300), ("ecfg", ecfg)];
            let m = Machine::with_cliw(&[ported(0, [2, 0]), NOP, NOP], &[(0, definition)], &init, &[]).run(3);
            assert_eq!((m.get(["a0h", "a1h"][side]), m.word(0x300)), (half, word), "{op} {sum:x} {ecfg:x} {side}");
            assert_eq!(m.get("est") & 0xfff, flags << (6 * side), "{op} {sum:x} {ecfg:x} {side}");
            assert_eq!((m.get("a0l"), m.get("a1h") * (1 - side as u64)), (0x1111, 0));
        }
    }
}

#[test]
fn a_cliw_result_beside_a_stored_long_counts_only_forty_bits_as_lost() {
    // Port 1 is a long through r4. a0 = *(long*)ma1 = round(...), sum or move.
    let long = cliw(0, 12, [28, 0, CL_NO_PORT, CL_NO_PORT], [2, 2], 0);
    for (unit, sum, ecfg, whole, both, flags) in [
        (cl_mac(24, 1, 3, 18, 28), 0x0122441234u64, 0x00, 0x0122441234, 0x22441234, 0x20),
        (cl_mac(0, 1, 3, 18, 28), 0x0122441234, 0x00, 0x0122440000, 0x22440000, 0x20),
        (cl_mac(0, 1, 3, 18, 28), 0x0122441234, 0x08, 0x0122440000, 0x7fff0000, 0x24),
        (cl_mac(0, 1, 3, 18, 28), 0x0122441234, 0x28, 0x0122440000, 0x91220000, 0x20),
        (cl_mac(0, 1, 3, 18, 28), 0x0122441234, 0x2c, 0x007fff0000, 0x3fff0000, 0x24),
        (cl_mac(4, CL_X, CL_X, 18, 28), 0x0123456789, 0x08, 0x0123456789, 0x7fffffff, 0x24),
        (cl_mac(4, CL_X, CL_X, 18, 28), 0x0123456789, 0x28, 0x0123456789, 0x91a2b3c4, 0x20),
    ] {
        let init = [("a1l", 0), ("a3l", 9), ("a2", sum), ("r4", 0x400), ("ecfg", ecfg)];
        let m = Machine::with_cliw(&[long, NOP, NOP], &[(0, macs(unit, CL_NO_MAC))], &init, &[]).run(3);
        assert_eq!((m.get("a0"), m.word(0x401) << 16 | m.word(0x400)), (whole, both), "{unit:x} {ecfg:x}");
        assert_eq!(m.get("est"), flags, "{unit:x} {ecfg:x}");
    }
}

#[test]
fn unproved_multiplier_units_have_no_effects() {
    for unit in [
        cl_mac(16, 14, 1, CL_NONE, CL_ACC),       // may rn on the left reach x?
        cl_mac(16, 0, CL_X, CL_NONE, CL_ACC),     // a product without a right factor
        cl_mac(24, 0, CL_X, CL_NONE, CL_ACC),     // nor an addend
        cl_mac(28, CL_X, CL_X, CL_NONE, CL_ACC),
        cl_mac(24, 12, CL_X, CL_ACC, CL_ACC),     // may ff1 on the left reach x?
        cl_mac(28, 14, CL_X, CL_ACC, CL_ACC),
        cl_mac(25, 0, CL_X, CL_ACC, CL_ACC),      // an unsigned factor, a rounded sum
        cl_mac(30, 0, CL_X, CL_ACC, CL_ACC),
        cl_mac(0, 0, CL_X, CL_ACC, CL_ACC),
        cl_mac(5, 0, CL_X, CL_ACC, CL_ACC),       // an add that would multiply
        cl_mac(7, 0, 1, 2, CL_ACC),               // a word moved down by 16
        cl_mac(25, 0, 1, CL_NONE, CL_ACC),        // one, added to an unsigned product
        cl_mac(15, 12, CL_X, CL_NONE, CL_NONE),   // does a nop load x?
        cl_mac(9, 0, 1, CL_NONE, CL_ACC),         // no such operation
        cl_mac(16, 0, 1, CL_NONE, CL_NONE),       // no destination
        cl_mac(16, 0, 1, CL_NONE, 30),
        cl_mac(15, CL_X, CL_X, CL_NONE, 28),      // does a nop clear both?
    ] {
        let mut m = Machine::with_cliw(&[plain_cliw(0, 0), NOP], &[(0, macs(unit, CL_NO_MAC))], &[], &[]);
        assert!(matches!(m.enter(0), Err(KunaError::Unimpl { .. })), "{unit:x}");
    }
}

/// A full block repeat. `place` is the count, `bare` a pointer without the
/// star, `end` the distance to the last pair.
fn counted_block(place: u32, bare: bool, slots: u32, end: u32) -> [u32; 2] {
    let low = 0x800000 | (place & 3) << 20 | end;
    [low, 0xce8000 | slots << 11 | u32::from(bare) << 10 | place >> 2]
}

#[test]
fn a_full_block_counts_from_data_a_half_or_a_pointer() {
    assert_eq!(counted_block(LOW + 5, false, 3, 14), [0x90000e, 0xce9825]);
    assert_eq!(counted_block(INDEXED, false, 1, 6), [0x800006, 0xce880a]);
    assert_eq!(counted_block(PLAIN, true, 1, 6), [0x800006, 0xce8c00]);
    let step = [0x21bc36, NOP[1]]; // a3 = a3 + 1
    let twice = [0xa1bc36, 0x21bc36];
    for (place, bare, name, value, index, at, next) in [
        (PLAIN + 1, false, "r1", 0x401, 0, 0x401, 0x401),
        (INCREMENT + 1, false, "r1", 0x401, 0, 0x401, 0x402),
        (DECREMENT + 6, false, "r6", 0x401, 0, 0x401, 0x400),
        (STEP_INDEX + 1, false, "r1", 0x401, 5, 0x401, 0x406),
        (INDEXED + 1, false, "r1", 0x401, 5, 0x406, 0x401),
        (LOW + 1, false, "a1l", 3, 0, 0, 3),
        (LOW + 5, false, "a5l", 3, 0, 0, 3),
        (HIGH + 2, false, "a2h", 3, 0, 0, 3),
        (HIGH + 4, false, "a4h", 3, 0, 0, 3),
        (R + 2, false, "r2", 3, 0, 0, 3),
        (R + 7, false, "r7", 3, 0, 0, 3),
        (RN + 5, false, "rn5", 3, 0, 0, 3),
        (PLAIN + 5, true, "r5", 3, 0, 0, 3),
        (INCREMENT + 6, true, "r6", 3, 0, 0, 4),
        (DECREMENT + 3, true, "r3", 3, 0, 0, 2),
        (STEP_INDEX + 1, true, "r1", 3, 8, 0, 11),
    ] {
        // Three slots, then a body whose last pair holds two issues.
        let program = [counted_block(place, bare, 3, 12), step, step, step, step, NOP, twice, NOP];
        let init = [("rn1", index), ("a3", 0), ("lc", 9), ("pstatus", 0x10), (name, value)];
        let sleigh = Machine::program(&program);
        let run = |issues| Machine::for_program(&sleigh, &init, &[(at, if at == 0 { 0 } else { 3 })]).run(issues);
        let m = run(1);
        assert_eq!((m.get("lc"), m.get("lsa"), m.get("lea"), m.get("pstatus")), (3, 8, 12, 0x19), "{place:x} {bare}");
        assert_eq!((m.get("a3"), m.get(name)), (3, next), "{place:x} {bare}");
        let m = run(13);
        assert_eq!((m.get("a3"), m.get("lc"), m.get("pstatus")), (12, 0, 0x10), "{place:x} {bare}");
        assert_eq!(target(&m), 14, "{place:x} {bare}");
    }
}

#[test]
fn the_sixth_issue_is_the_first_end_that_sees_a_loaded_count() {
    let step = [0x21bc36, NOP[1]]; // a3 = inc(a3)
    let regs = [("a1l", 2), ("a3", 8), ("r2", 2), ("r4", 0x450), ("lc", 0), ("pstatus", 0x10)];
    let data = [(0x450, 2)];
    for open in [
        [0x2a8200 | 10 << 3 | 3, NOP[1]], // a1l
        [0x2aa400 | 10 << 3 | 3, NOP[1]], // r2
        counted_block(LOW + 1, false, 3, 10),
        counted_block(R + 2, false, 3, 10),
        counted_block(INCREMENT + 4, false, 3, 10),
    ] {
        let mut code = [open, NOP, NOP, NOP, step, NOP, NOP];
        let m = Machine::new(&code, &regs, &data).run(3);
        assert_eq!((target(&m), m.get("a3")), (12, 9), "{open:x?}");
        assert_eq!(loop_state(&m), [0x19, 2, 8, 10]);
        // Same opener, slots and end address. Split the last pair into
        // two issues to put the end one clock later.
        code[5][0] |= 0x800000;
        let m = Machine::new(&code, &regs, &data).run(7);
        assert_eq!((target(&m), m.get("a3")), (12, 10), "{open:x?}");
        assert_eq!(loop_state(&m), [0x10, 0, 8, 10]);
    }
    let immediate = [0x2a0200 | 10 << 2 | 3, NOP[1]];
    let m = Machine::new(&[immediate, NOP, NOP, NOP, step, NOP, NOP], &regs, &data).run(5);
    assert_eq!((target(&m), m.get("a3"), m.get("lc")), (12, 10, 0));
}

#[test]
fn a_push_near_the_end_sees_only_a_pass_the_fetch_can_count() {
    // One pass: if fetch closed the level, lc = 0 and pstatus = 0x10.
    for (push, open, closed) in [(0x3027c8, 1, 0), (0x3027ca, 0x19, 0x10)] {
        for end in [10, 12] {
            for at in [end / 2 - 1, end / 2] {
                let mut code = [NOP; 10];
                code[0] = counted_block(LOW + 1, false, 3, end);
                code[at as usize] = [push, NOP[1]];
                let regs = [("a1l", 1), ("lc", 0), ("pstatus", 0x10), ("sp", 0x200)];
                let m = Machine::new(&code, &regs, &[]).run(6);
                assert_eq!(m.word(0x200), if end == 10 { open } else { closed }, "{push:x} {end} {at}");
            }
        }
    }
}

#[test]
fn a_full_counted_block_starts_behind_its_filled_slots() {
    let step = [0x21bc36, NOP[1]];
    for slots in 0..8 {
        let mut program = vec![step; 14];
        program[0] = counted_block(LOW + 1, false, slots, 24);
        let init = [("a1l", 2), ("a3", 0), ("pstatus", 0x10)];
        let m = Machine::new(&program, &init, &[]).run(1);
        assert_eq!((m.get("a3"), m.get("lsa"), target(&m)), (slots.into(), 2 + 2 * u64::from(slots), 2 + 2 * u64::from(slots)));
        let passes = 2 * (12 - slots as usize);
        let m = Machine::new(&program, &init, &[]).run(1 + passes);
        assert_eq!((m.get("a3"), target(&m)), (u64::from(slots) + passes as u64, 26));
    }
}

#[test]
fn a_full_block_count_sees_each_producer_at_its_own_distance() {
    // A result of the ALU stage, a pointer load, the pointer behind an
    // address, and a store.
    for (producer, place, bare, distance) in [
        ([0x318006, NOP[1]], LOW, false, 2),
        (full(MOVE, R + 1, FIXED, 0x4321), R + 1, false, 3),
        (full(MOVE, R + 1, FIXED, 0x4321), PLAIN + 1, true, 3),
        (full(MOVE, RN + 1, FIXED, 0x4321), RN + 1, false, 3),
        (full(MOVE, R + 2, FIXED, 0x4322), PLAIN + 2, false, 3),
        (full(MOVE, FIXED, HIGH + 1, 0x401), PLAIN + 2, false, 2),
    ] {
        for gap in 1..=4 {
            let mut program = vec![NOP; gap + 8];
            program[0] = producer;
            program[gap] = counted_block(place, bare, 3, 12);
            let init = [("a0", 5), ("r1", 5), ("rn1", 5), ("r2", 0x401), ("a1h", 3)];
            let words = [(0x4321, 3), (0x4322, 0x402), (0x401, 5), (0x402, 3)];
            let m = Machine::new(&program, &init, &words).run(gap + 1);
            assert_eq!(m.get("lc"), if gap < distance { 5 } else { 3 }, "{place:x} {bare} {gap}");
        }
    }
}

#[test]
fn a_full_block_count_of_zero_runs_once_and_leaves_the_level_open() {
    let step = [0x21bc36, NOP[1]];
    let program = [counted_block(PLAIN + 1, false, 1, 12), NOP, step, NOP, NOP, NOP, step, NOP];
    let init = [("r1", 0x401), ("a3", 0), ("pstatus", 0x10)];
    let m = Machine::new(&program, &init, &[(0x401, 0)]).run(6);
    assert_eq!((m.get("a3"), m.get("lc"), m.get("pstatus"), target(&m)), (2, 0xffff, 0x19, 14));
}

#[test]
fn full_block_counts_without_a_defined_operand_have_no_effects() {
    let mut words = vec![
        counted_block(LOW, false, 1, 0), // the end is the opener
        counted_block(PLAIN, false, 1, 1),
        counted_block(PLAIN, true, 1, 0),
        [0x000006, 0xce8800], // a condition
        [0x400006, 0xce8800],
    ];
    // Displacements, direct addresses, longs, whole accumulators, constants,
    // guards, ff, x, limits and the unused half codes.
    for place in [DISPLACED, STEP_BY, FIXED, LONG, ACC, 0x8f, 0x80, LOW + 6, LOW + 7, HIGH + 6, 0xb0, 0xb8, 0xba, 0xd4] {
        words.push(counted_block(place, false, 1, 6));
    }
    for place in [DISPLACED, INDEXED, STEP_BY, FIXED, LONG, LOW, R] {
        words.push(counted_block(place, true, 1, 6));
    }
    words.extend((6..10).map(|bit| [0x800006, 0xce8800 | 1 << bit]));
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
}

#[test]
fn a_full_block_lists_its_count_end_and_slots() {
    struct Text(String);
    impl kuna_sleigh::translate::AssemblyEmit for Text {
        fn dump(&mut self, _: &Address, name: &str, body: &str) {
            self.0 = format!("{name} {body}");
        }
    }
    for (word, want) in [
        (counted_block(LOW + 5, false, 3, 14), "repeat (a5l) block 0xe {3}"),
        (counted_block(INDEXED, false, 1, 6), "repeat (*(r0+rn0)) block 0x6 {1}"),
        (counted_block(DECREMENT + 6, false, 0, 0x12344), "repeat (*r6--) block 0x12344"),
        (counted_block(RN + 7, false, 7, 7), "repeat (rn7) block 0x6 {7}"),
        (counted_block(PLAIN, true, 1, 6), "repeat (r0) block 0x6 {1}"),
        (counted_block(INCREMENT + 4, true, 4, 14), "repeat (r4++) block 0xe {4}"),
        (counted_block(STEP_INDEX + 1, true, 3, 14), "repeat (r1+=rn1) block 0xe {3}"),
    ] {
        let sleigh = Machine::program(&[word]);
        let code = Rc::clone(sleigh.base().manager_rc().get_space_by_name("CODE").unwrap());
        let mut text = Text(String::new());
        assert_eq!(sleigh.print_assembly(&mut text, &Address::new(code, 0)).unwrap(), 6);
        assert_eq!(text.0, want, "{word:x?}");
    }
}

/// `(ext)port = value`
fn to_port(port: u32, value: u32, low: u32) -> [u32; 2] {
    [0x800000 | (value & 0x3f) << 16 | low, 0xccc000 | port << 2 | value >> 6]
}

/// `place = (ext)port`. The place is one bit higher than in `full`.
fn from_port(place: u32, port: u32, low: u32) -> [u32; 2] {
    [0x800000 | (port & 0x3f) << 16 | low, 0xcc8000 | place << 3 | port >> 6]
}

/// `(ext)port = literal`
fn literal_to_port(port: u32, literal: u32) -> [u32; 2] {
    [0x800000 | literal & 0x3fffff, 0xcc0000 | port << 2 | literal >> 22]
}

fn port_space(sleigh: &Sleigh) -> Rc<AddrSpace> {
    Rc::clone(sleigh.base().manager_rc().get_space_by_name("EXT").unwrap())
}

/// The machine and its EXT space, with some ports set.
fn machine_with_ports(
    issues: &[[u32; 2]], registers: &[(&str, u64)], words: &[(u64, u64)], ports: &[(u64, u64)],
) -> (Machine, Rc<AddrSpace>) {
    let sleigh = Machine::program(issues);
    let space = port_space(&sleigh);
    let machine = Machine::for_program(&sleigh, registers, words);
    for &(port, value) in ports {
        machine.state.borrow_mut().set_value(&space, port * 2, 2, value).unwrap();
    }
    (machine, space)
}

fn port_value(machine: &Machine, space: &Rc<AddrSpace>, port: u64) -> u64 {
    machine.state.borrow().get_value(space, port * 2, 2).unwrap()
}

#[test]
fn a_port_reaches_a_half_in_ex_and_a_pointer_in_of() {
    // rn6 = (ext)0x004
    assert_eq!(from_port(RN + 6, 4, 0), [0x840000, 0xcc8570]);
    let ports = [(4, 0x1234), (0x1c5, 0x8001), (0x1ff, 0)];
    for (place, port, a2, flags) in [
        (LOW + 2, 4, 0x55_6677_1234, 0),
        (HIGH + 2, 0x1c5, 0x55_8001_8899, 0x10),
        (LOW + 2, 0x1ff, 0x55_6677_0000, 8),
    ] {
        // Only L of the first bank and the whole second bank survive.
        let init = [("a2", 0x55_6677_8899), ("est", 0xfff)];
        let (m, _) = machine_with_ports(&[from_port(place, port, 0)], &init, &[], &ports);
        let m = m.run(1);
        assert_eq!((m.get("a2"), m.get("est")), (a2, 0xfc4 | flags), "{place:x} {port:x}");
    }
    // The next issue can use the half, but a pointer load in OF needs one more.
    let load = from_port(LOW, 4, 0);
    for (gap, pointer) in [(0, 7), (1, 0x1234)] {
        let mut issues = vec![load];
        issues.extend(std::iter::repeat(NOP).take(gap));
        issues.extend([full(MOVE, R + 5, LOW, 0), NOP, NOP]);
        let (m, _) = machine_with_ports(&issues, &[("a0l", 7)], &[], &ports);
        assert_eq!(m.run(gap + 4).get("r5"), pointer, "{gap} between");
    }
    let (m, _) = machine_with_ports(&[load, full(MOVE, HIGH, LOW, 0)], &[("a0l", 7)], &[], &ports);
    assert_eq!(m.run(2).get("a0"), 0x1234_1234);
    // r1 and rn1 keep their old value for two issues.
    for (place, read) in [(R + 1, R + 1), (RN + 1, RN + 1)] {
        let copy = full(MOVE, LOW, read, 0);
        let init = [("r1", 9), ("rn1", 9), ("est", 0x3f)];
        let (mut m, _) = machine_with_ports(&[from_port(place, 4, 0), copy, copy, copy], &init, &[], &ports);
        m = m.run(1);
        assert_eq!(m.get("est"), 0x3f);
        for seen in [9, 9, 0x1234] {
            m.cpu.execute_instruction().unwrap();
            assert_eq!(m.get("a0l"), seen, "{place:x}");
        }
    }
}

#[test]
fn a_port_goes_to_data_through_every_address_without_scaling() {
    for (mode, low, at, next) in [
        (PLAIN, 0, 0x100, 0x100),
        (STEP_INDEX, 0, 0x100, 0x103),
        (INCREMENT, 0, 0x100, 0x101),
        (DECREMENT, 0, 0x100, 0xff),
        (DISPLACED, 0xfe, 0xfe, 0x100),
        (INDEXED, 0, 0x103, 0x100),
        (STEP_BY, 5, 0x100, 0x105),
        (FIXED, 0x432, 0x432, 0x100),
    ] {
        // SR1 would halve a register on its way to DATA.
        let init = [("r1", 0x100), ("rn1", 3), ("ecfg", 0x30), ("fftv", 0)];
        let (m, _) = machine_with_ports(&[from_port(mode + 1, 0x47, low), NOP, NOP], &init, &[(at, 5)], &[(0x47, 0x8002)]);
        let mut m = m.run(2);
        assert_eq!((m.word(at), m.get("r1")), (5, next), "{mode:x}");
        m.cpu.execute_instruction().unwrap();
        assert_eq!((m.word(at), m.get("est")), (0x8002, 0), "{mode:x}");
    }
}

#[test]
fn a_false_condition_stops_the_step_in_d1_and_the_result_in_ex() {
    for channel in 0..2 {
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            let run = |[lo, hi]: [u32; 2]| {
                let issue = [lo & 0x3fffff | channel << 22, hi];
                let init = [
                    ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel) | 8),
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r1", 0x100), ("r2", 0x55), ("a0l", 0x66),
                ];
                machine_with_ports(&[issue, NOP, NOP, NOP], &init, &[(0x100, 0x77)], &[(3, 0x9abc)]).0.run(4)
            };
            let about = format!("{channel} {early} {current}");
            let both = early & current != 0;
            let m = run(from_port(LOW, 3, 0));
            assert_eq!((m.get("a0l"), m.get("est") & 0x3f), if both { (0x9abc, 0x10) } else { (0x66, 8) }, "{about}");
            let m = run(from_port(R + 2, 3, 0));
            assert_eq!(m.get("r2"), if early != 0 { 0x9abc } else { 0x55 }, "{about}");
            let m = run(from_port(INCREMENT + 1, 3, 0));
            assert_eq!((m.get("r1"), m.word(0x100)), (0x100 + early, if both { 0x9abc } else { 0x77 }), "{about}");
        }
    }
}

// Ports that something writes.

#[test]
fn a_port_takes_a_word_the_high_half_of_a_long_or_a_short_literal() {
    // (ext)0x0a3 = *r1 and (ext)0x46 = 0xffff
    assert_eq!(to_port(0xa3, PLAIN + 1, 0), [0x810000, 0xccc28c]);
    assert_eq!(literal_to_port(0x46, 0xffff), [0x80ffff, 0xcc0118]);
    let init = [
        ("a3", 0x12_3456_789a), ("r1", 0x100), ("rn1", 3), ("r6", 0x4321), ("rn7", 0x8765), ("ecfg", 0x3c), ("fftv", 0), ("est", 0x3f),
    ];
    let words = [(0xfe, 1), (0xff, 2), (0x100, 3), (0x101, 0x8004), (0x103, 5), (0x432, 6)];
    for (issue, port, value, next) in [
        (to_port(0, LOW + 3, 0), 0, 0x789a, 0x100),
        (to_port(0x1ff, HIGH + 3, 0), 0x1ff, 0x3456, 0x100),
        (to_port(0x40, R + 6, 0), 0x40, 0x4321, 0x100),
        (to_port(0x3f, RN + 7, 0), 0x3f, 0x8765, 0x100),
        (to_port(9, PLAIN + 1, 0), 9, 3, 0x100),
        (to_port(9, STEP_INDEX + 1, 0), 9, 3, 0x103),
        (to_port(9, INCREMENT + 1, 0), 9, 3, 0x101),
        (to_port(9, DECREMENT + 1, 0), 9, 3, 0xff),
        (to_port(9, DISPLACED + 1, 0xfe), 9, 1, 0x100),
        (to_port(9, INDEXED + 1, 0), 9, 5, 0x100),
        (to_port(9, STEP_BY + 1, 0xff), 9, 3, 0xff),
        (to_port(9, FIXED, 0x432), 9, 6, 0x100),
        (to_port(9, ACC + 3, 0), 9, 0x3456, 0x100),
        (to_port(9, LONG + INCREMENT + 1, 0), 9, 0x8004, 0x102),
        (literal_to_port(0x46, 0xffff), 0x46, 0xffff, 0x100),
        (literal_to_port(0x46, 0xc12345), 0x46, 0x2345, 0x100),
    ] {
        let (m, space) = machine_with_ports(&[issue, NOP, NOP, NOP], &init, &words, &[]);
        let m = m.run(4);
        assert_eq!((port_value(&m, &space, port), m.get("r1"), m.get("est")), (value, next, 0x3f), "{issue:x?}");
    }
}

#[test]
fn a_port_shows_a_write_to_the_third_issue_behind_it() {
    let read = |half| from_port(half, 0x47, 0);
    for write in [literal_to_port(0x47, 0x1234), to_port(0x47, LOW + 5, 0)] {
        let issues = [write, read(LOW), read(LOW + 1), read(LOW + 2), read(LOW + 3)];
        let (m, _) = machine_with_ports(&issues, &[("a5l", 0x1234)], &[], &[(0x47, 0x5678)]);
        let m = m.run(5);
        assert_eq!(["a0l", "a1l", "a2l", "a3l"].map(|name| m.get(name)), [0x5678, 0x5678, 0x1234, 0x1234]);
    }
    // One write per issue, and each has its own delay.
    let issues = [literal_to_port(0x47, 1), literal_to_port(0x47, 2), literal_to_port(0x47, 3), read(LOW), read(LOW + 1), read(LOW + 2)];
    let (m, _) = machine_with_ports(&issues, &[], &[], &[(0x47, 9)]);
    let m = m.run(6);
    assert_eq!(["a0l", "a1l", "a2l"].map(|name| m.get(name)), [1, 2, 3]);
    // The word was taken with the write, not when it arrives. DATA is separate.
    let issues = [to_port(0x47, LOW, 0), full(MOVE, LOW, LOW + 1, 0), NOP, NOP];
    let (m, space) = machine_with_ports(&issues, &[("a0l", 5), ("a1l", 6)], &[(0x47, 7)], &[]);
    let m = m.run(4);
    assert_eq!((port_value(&m, &space, 0x47), m.word(0x47), m.get("a0l")), (5, 7, 6));
}

#[test]
fn a_false_condition_leaves_a_port_alone() {
    for channel in 0..2 {
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            for ([lo, hi], step) in [(literal_to_port(3, 0x9abc), 0), (to_port(3, INCREMENT + 1, 0), early)] {
                let issue = [lo & 0x3fffff | channel << 22, hi];
                let init = [
                    ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel)),
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r1", 0x100),
                ];
                let (m, space) = machine_with_ports(&[issue, NOP, NOP, NOP], &init, &[(0x100, 0x9abc)], &[(3, 0x77)]);
                let m = m.run(4);
                let expected = if early & current != 0 { 0x9abc } else { 0x77 };
                assert_eq!((port_value(&m, &space, 3), m.get("r1")), (expected, 0x100 + step), "{issue:x?} {early} {current}");
            }
        }
    }
}

#[test]
fn a_port_move_with_an_unknown_operand_is_refused() {
    for [lo, hi] in [
        to_port(3, 0x8f, 0),          // a7
        to_port(3, 0x96, 0),          // ff1
        to_port(3, 0xb8, 0),          // rf0
        to_port(3, 0xc1, 0),          // est
        from_port(ACC, 3, 0),
        from_port(LOW + 6, 3, 0),
        from_port(LONG, 3, 0),
        from_port(0xb8, 3, 0),
        [0x800000, 0xccc000 | 1 << 11], // a reserved bit
        [0x800000, 0xcc8000 | 1 << 13],
        [0x800000, 0xcc0000 | 1 << 12],
    ] {
        for issue in [[lo, hi], [lo & 0x3fffff, hi]] {
            let result = machine_with_ports(&[issue], &[], &[], &[]).0.enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
        }
    }
}

// Writes to ports on their way through a transfer, and next to other writes.

/// The word a reader at `clock` sees, from the writes in program order.
fn port_at(writes: &[(i32, u32)], clock: i32, before: u64) -> u64 {
    writes.iter().rev().find(|&&(at, _)| at + 3 <= clock).map_or(before, |&(_, value)| value.into())
}

#[test]
fn port_and_data_writes_age_side_by_side() {
    enum Do { Port(u32, u32), Data(u32), See(u32), SeeData(u32) }
    use Do::*;
    let steps = [
        Port(0x47, 1), Port(0x47, 2), See(0x47), Port(0x48, 3), Data(0x47), See(0x47), See(0x48), SeeData(0x47),
        Port(0x47, 4), See(0x47), Port(0x47, 5), See(0x47), See(0x47), Port(0, 6), Port(0x1ff, 7), See(0x47),
        See(0), See(0x1ff), See(0), See(0x1ff), Data(0x48), See(0x48), SeeData(0x48), SeeData(0x47),
    ];
    let issues: Vec<_> = steps.iter().map(|step| match *step {
        Port(port, value) => literal_to_port(port, value),
        Data(at) => full(MOVE, FIXED, LOW + 5, at),
        See(port) => from_port(LOW, port, 0),
        SeeData(at) => full(MOVE, LOW, FIXED, at),
    }).collect();
    let ports = [(0, 0x100), (1, 0x101), (0x46, 0x146), (0x47, 0x147), (0x48, 0x148), (0x49, 0x149), (0x1fe, 0x2fe), (0x1ff, 0x2ff)];
    let (mut m, space) = machine_with_ports(&issues, &[("a5l", 0xbeef)], &[(0x47, 0x47), (0x48, 0x48)], &ports);
    for (clock, step) in steps.iter().enumerate() {
        m = if clock == 0 { m.run(1) } else { m.cpu.execute_instruction().unwrap(); m };
        let expected = match *step {
            See(port) => {
                let writes: Vec<_> = steps.iter().enumerate().filter_map(|(at, other)| match *other {
                    Port(to, value) if to == port => Some((at as i32, value)),
                    _ => None,
                }).collect();
                port_at(&writes, clock as i32, ports.iter().find(|&&(at, _)| at == u64::from(port)).unwrap().1)
            }
            SeeData(_) => 0xbeef,
            _ => continue,
        };
        assert_eq!(m.get("a0l"), expected, "issue {clock}");
    }
    let kept = [(1, 0x101), (0x46, 0x146), (0x49, 0x149), (0x1fe, 0x2fe)];
    for (port, value) in [(0, 6), (0x47, 5), (0x48, 3), (0x1ff, 7)].into_iter().chain(kept) {
        assert_eq!(port_value(&m, &space, port), value, "{port:x}");
    }
}

#[test]
fn port_writes_age_across_the_empty_clocks_of_a_jump() {
    let read = |half| from_port(half, 0x47, 0);
    for slots in 0..=3 {
        // The jump is at clock 0 and its target at clock 4.
        for mask in 1..1u32 << (slots + 1) {
            let mut code = [NOP; 9];
            code[1] = [0x2b0040 | slots << 1, NOP[1]];
            code[5] = read(LOW);
            code[6] = read(LOW + 1);
            code[7] = read(LOW + 2);
            let mut writes = Vec::new();
            for bit in (0..=slots).filter(|bit| mask & 1 << bit != 0) {
                let (issue, clock) = if bit == 0 { (0, -1) } else { (bit as usize + 1, bit as i32) };
                code[issue] = literal_to_port(0x47, 0x10 + bit);
                writes.push((clock, 0x10 + bit));
            }
            let (m, _) = machine_with_ports(&code, &[], &[], &[(0x47, 9)]);
            let m = m.run(5);
            let expected = [4, 5, 6].map(|clock| port_at(&writes, clock, 9));
            assert_eq!(["a0l", "a1l", "a2l"].map(|name| m.get(name)), expected, "{slots} slots, writes {mask:b}");
        }
    }
}

#[test]
fn port_writes_cross_a_call_and_a_return() {
    let read = |half| from_port(half, 0x47, 0);
    let write = |value| literal_to_port(0x47, value);
    // call {3} at issue 0 to issue 10; it returns to issue 4.
    let mut code = vec![NOP; 20];
    code[0] = [0x800000 | 20, 0xcf8200 | 3 << 11];
    code[1..4].copy_from_slice(&[write(1), write(2), write(3)]);
    code[4..7].copy_from_slice(&[read(LOW), read(LOW + 1), read(LOW + 2)]);
    code[10..13].copy_from_slice(&[read(HIGH), read(HIGH + 1), read(HIGH + 2)]);
    for (slots, last, expected) in [(0, 0, [3; 3]), (1, 1, [4; 3]), (3, 3, [4; 3]), (4, 4, [3, 4, 4]), (5, 5, [3, 3, 4])] {
        let mut code = code.clone();
        code[13] = [0x2bd800 | slots << 1, NOP[1]];
        if last != 0 { code[13 + last] = write(4); }
        let (m, _) = machine_with_ports(&code, &[("sp", 0x200)], &[], &[(0x47, 9)]);
        let m = m.run(8);
        assert_eq!(["a0h", "a1h", "a2h"].map(|name| m.get(name)), [1, 2, 3], "{slots} slots");
        assert_eq!(["a0l", "a1l", "a2l"].map(|name| m.get(name)), expected, "{slots} slots");
    }
}

/// `movp2d(place, code, pairs)`
fn copy_to_data(place: u32, code: u32, pairs: u32) -> [u32; 2] {
    full(0xc3e000, place, code, pairs << 1)
}

/// `movd2p(code, place, pairs)`
fn copy_to_code(code: u32, place: u32, pairs: u32) -> [u32; 2] {
    full(0xc3c000, code, place, pairs << 1)
}

const COPIED_CODE: [(u64, u64); 6] =
    [(0x7fff, 0xeeeeee), (0x8000, 0x332211), (0x8001, 0x665544), (0x8002, 0x998877), (0x8003, 0xccbbaa), (0x8004, 0xdddddd)];
const COPIED_DATA: [u64; 6] = [0x2211, 0x4433, 0x6655, 0x8877, 0xaa99, 0xccbb];

fn copied_data(at: u64) -> Vec<(u64, u64)> {
    (at..).zip(COPIED_DATA).chain([(at - 1, 0xeeee), (at + 6, 0xdddd)]).collect()
}

/// Every issue up to and including the copy has to run, except the copy.
fn copy_stops(mut m: Machine, before: usize) -> Machine {
    m.enter(0).unwrap();
    for _ in 0..before {
        m.cpu.execute_instruction().unwrap();
    }
    assert!(m.cpu.execute_instruction().is_err());
    m
}

#[test]
fn a_program_copy_to_data_packs_pairs_and_leaves_the_neighbours() {
    assert_eq!(copy_to_data(INCREMENT, ACC + 5, 1), [0x8d0002, 0xc3e042]);
    for (code, pointed) in [(ACC + 5, false), (LONG + 4, true), (LONG + INDEXED + 4, true)] {
        // Bit 0 and the top byte of the address have no effect.
        for address in [0x8000u64, 0x8001, 0xff008001] {
            for (place, next) in [(PLAIN + 1, 0x200), (INCREMENT + 1, 0x206)] {
                let at = if code == LONG + INDEXED + 4 { 0x503 } else { 0x500 };
                let init = [("r1", 0x200), ("r4", 0x500), ("rn4", 3), ("a5", if pointed { 0x9999 } else { address }), ("pstatus", 0x10)];
                let words = [(0x1ff, 0xeeee), (0x206, 0xdddd), (at, address & 0xffff), (at + 1, address >> 16)];
                let m = Machine::new(&[copy_to_data(place, code, 2), NOP, NOP, NOP], &init, &words).with_code(&COPIED_CODE).run(1);
                assert_eq!((0x200..0x206).map(|at| m.word(at)).collect::<Vec<_>>(), COPIED_DATA, "{code:x} {address:x}");
                assert_eq!((m.word(0x1ff), m.word(0x206), m.get("r1"), m.get("r4")), (0xeeee, 0xdddd, next, 0x500));
                assert_eq!((target(&m), m.get("est"), m.get("pstatus")), (6, 0, 0x10));
                assert!(COPIED_CODE.iter().all(|&(at, word)| m.stored_code(at) == word));
            }
        }
    }
}

#[test]
fn a_program_copy_to_code_unpacks_pairs_and_leaves_the_neighbours() {
    assert_eq!(copy_to_code(ACC + 1, INCREMENT, 2), [0x900004, 0xc3c224]);
    for (code, address) in [(ACC + 1, 0x8000u64), (ACC + 1, 0xab_cd00_8001), (LONG + 4, 0x8001), (LONG + INDEXED + 4, 0x8000)] {
        for (place, next) in [(PLAIN, 0x200), (INCREMENT, 0x206)] {
            let at = if code == LONG + INDEXED + 4 { 0x503 } else { 0x500 };
            let mut words = copied_data(0x200);
            words.extend([(at, address & 0xffff), (at + 1, address >> 16 & 0xffff)]);
            let init = [("r0", 0x200), ("r4", 0x500), ("rn4", 3), ("a1", if code == ACC + 1 { address } else { 0x9998 }), ("pstatus", 0x10), ("lc", 7)];
            let around = [(0x7fff, 0xeeeeee), (0x8001, 0x123456), (0x8004, 0xdddddd)];
            let m = Machine::new(&[copy_to_code(code, place, 2), NOP, NOP, NOP], &init, &words).with_code(&around).run(1);
            for (at, word) in COPIED_CODE {
                assert_eq!(m.stored_code(at), word, "{code:x} {at:x}");
            }
            for (at, word) in words {
                assert_eq!(m.word(at), word);
            }
            assert_eq!((m.get("r0"), m.get("lc"), target(&m)), (next, 7, 6));
        }
    }
}

#[test]
fn words_written_to_code_are_read_back_by_the_next_copy() {
    // Two pairs out through r0, then back through r1. The code there changes once.
    let issues = [copy_to_code(ACC + 1, INCREMENT, 2), NOP, NOP, copy_to_data(INCREMENT + 1, ACC + 1, 2), NOP, NOP, NOP];
    let init = [("r0", 0x200), ("r1", 0x300), ("a1", 0x8000)];
    let m = Machine::new(&issues, &init, &copied_data(0x200)).with_code(&[(0x8000, 0xffffff), (0x8003, 0xffffff)]).run(2);
    assert_eq!((0x300..0x306).map(|at| m.word(at)).collect::<Vec<_>>(), COPIED_DATA);
    assert_eq!((m.get("r0"), m.get("r1"), m.word(0x2ff), m.word(0x306)), (0x206, 0x306, 0, 0));
}

#[test]
fn a_copy_address_is_the_accumulator_from_before_the_last_issue() {
    // a1 = 40, then the copy; the old a1 leads to 0x8000.
    for distance in 1..=3 {
        let mut issues = [NOP; 8];
        issues[0] = [0x31c250, NOP[1]];
        issues[distance] = copy_to_data(PLAIN, ACC + 1, 1);
        let m = Machine::new(&issues, &[("a1", 0x8000), ("r0", 0x200)], &[])
            .with_code(&[(40, 0x5678), (0x8000, 0x1234)]).run(distance + 1);
        assert_eq!(m.word(0x200), if distance == 1 { 0x1234 } else { 0x5678 }, "{distance}");
        issues[distance] = copy_to_code(ACC + 1, PLAIN, 1);
        let m = Machine::new(&issues, &[("a1", 0x8000), ("r0", 0x200)], &[(0x200, 0x4321)]).run(distance + 1);
        let words = (m.stored_code(0x8000), m.stored_code(40));
        assert_eq!(words, if distance == 1 { (0x4321, 0) } else { (0, 0x4321) }, "{distance}");
    }
}

#[test]
fn the_two_issues_behind_a_copy_see_the_old_state_and_the_third_the_new() {
    let load = |half, at| full(MOVE, half, FIXED, at);
    let init = [("r1", 0x200), ("a1", 20), ("a4", 0x8000), ("a2l", 0x77), ("a5l", 8), ("ofValid", 0)];
    let old = [(0x201, 0x5555), (0x400, 1)];
    // Slots: read a destination; read the pointer. The third repeats both.
    let issues = [
        copy_to_data(INCREMENT + 1, ACC + 4, 1), load(LOW, 0x201), full(MOVE, HIGH, R + 1, 0),
        load(LOW + 3, 0x201), full(MOVE, HIGH + 3, R + 1, 0), NOP, NOP,
    ];
    let m = Machine::new(&issues, &init, &old).with_code(&COPIED_CODE).run(3);
    assert_eq!((m.get("a0l"), m.get("a0h")), (0x5555, 0x200));
    assert_eq!((m.get("a3l"), m.get("a3h")), (0x4433, 0x203));
    // The same in the other direction: both slots run once, before the copy.
    let step = [0x21bc36, NOP[1]]; // a3 = a3 + 1
    for copy in [copy_to_data(INCREMENT + 1, ACC + 4, 3), copy_to_code(ACC + 4, INCREMENT + 1, 3)] {
        let m = Machine::new(&[copy, step, step, step, NOP], &init, &old).run(1);
        assert_eq!((m.get("a3"), m.get("r1"), target(&m)), (2, 0x209, 6));
        // A store of the last slot is in DATA for the third issue. Without
        // the copy that issue is one too early.
        let store = full(MOVE, FIXED, LOW + 2, 0x400);
        let m = Machine::new(&[copy, NOP, store, load(LOW, 0x400), NOP], &init, &old).run(2);
        assert_eq!(m.get("a0l"), 0x77);
        let m = Machine::new(&[NOP, NOP, store, load(LOW, 0x400), NOP], &init, &old).run(4);
        assert_eq!(m.get("a0l"), 1);
        // Nor does it find the old accumulator: a1 = 40, goabs(a1).
        let jump = [[0x31c250, NOP[1]], [0x2bc910, NOP[1]]];
        let mut issues = [NOP; 24];
        issues[0] = copy;
        issues[2..4].copy_from_slice(&jump);
        assert_eq!(target(&Machine::new(&issues, &init, &old).run(2)), 40);
        issues[0] = NOP;
        assert_eq!(target(&Machine::new(&issues, &init, &old).run(4)), 20);
    }
}

#[test]
fn a_copied_pair_steps_like_a_long_and_a_word_in_a_window() {
    // Mode 2 has eight words from 0x200, mode 3 five words from 0x300.
    for (mode, limit, base, first, places, next) in [
        (0, 7, 0, 0x207, [0x207, 0x208, 0x209, 0x20a, 0x20b, 0x20c], 0x20d),
        (2, 7, 0, 0x206, [0x206, 0x207, 0x200, 0x201, 0x202, 0x203], 0x204),
        (2, 7, 0, 0x207, [0x207, 0x208, 0x201, 0x202, 0x203, 0x204], 0x205),
        (3, 4, 0x300, 0x304, [0x304, 0x305, 0x301, 0x302, 0x303, 0x304], 0x300),
        (0, 7, 0, 0xffff, [0xffff, 0, 1, 2, 3, 4], 5),
    ] {
        let init = [("r1", first), ("a1", 0x8000), ("pacfg", mode << 2), ("rm0", limit), ("rl0", base)];
        let m = Machine::new(&[copy_to_data(INCREMENT + 1, ACC + 1, 2), NOP, NOP, NOP], &init, &[]).with_code(&COPIED_CODE).run(1);
        // The last word at an address stays.
        for (n, at) in places.into_iter().enumerate() {
            if !places[n + 1..].contains(&at) {
                assert_eq!(m.word(at), COPIED_DATA[n], "{mode} {first:x} {at:x}");
            }
        }
        assert!((0x1f8..0x310).all(|at| places.contains(&at) || m.word(at) == 0), "{mode} {first:x}");
        assert_eq!(m.get("r1"), next, "{mode} {first:x}");
        let words = places.map(|at| (at, at ^ 0x5a5a));
        let m = Machine::new(&[copy_to_code(ACC + 1, INCREMENT + 1, 2), NOP, NOP, NOP], &init, &words).run(1);
        let [a, b, c, d, e, f] = places.map(|at| at ^ 0x5a5a);
        let expected = [a | (b & 255) << 16, b >> 8 | c << 8, d | (e & 255) << 16, e >> 8 | f << 8];
        assert_eq!([0, 1, 2, 3].map(|n| m.stored_code(0x8000 + n)), expected, "{mode} {first:x}");
        assert_eq!(m.get("r1"), next, "{mode} {first:x}");
    }
}

#[test]
fn a_slot_store_into_the_copied_words_stops_either_copy() {
    let init = [("r1", 0x207), ("a1", 0x8000), ("a2", 0x99990077), ("pacfg", 0), ("rm0", 7)];
    for (mode, hit, clear) in [(0, [0x207, 0x208, 0x209], [0x206, 0x20a, 0x201]), (2 << 2, [0x207, 0x208, 0x201], [0x200, 0x209, 0x202])] {
        let mut init = init;
        init[3].1 = mode;
        for slot in 1..=2 {
            for (at, stops) in hit.map(|at| (at, true)).into_iter().chain(clear.map(|at| (at, false))) {
                let mut issues = [copy_to_code(ACC + 1, INCREMENT + 1, 1), NOP, NOP, NOP];
                issues[slot] = full(MOVE, FIXED, LOW + 2, at);
                let m = Machine::new(&issues, &init, &[(0x207, 0x1234)]).with_code(&[(0x8000, 0xabcdef)]);
                if stops {
                    let m = copy_stops(m, 0);
                    assert_eq!((m.stored_code(0x8000), m.stored_code(0x8001)), (0xabcdef, 0), "{at:x}");
                } else {
                    let m = m.run(1);
                    assert_eq!((m.stored_code(0x8000), m.word(at.into())), (0x1234, 0x77), "{at:x}");
                }
            }
        }
    }
    // Either half of a long; a store in front of the copy is just a new word.
    let long = |at| full(MOVE, LONG + FIXED, ACC + 2, at);
    for (at, stops) in [(0x205, false), (0x206, true), (0x209, true), (0x20a, false)] {
        let m = Machine::new(&[copy_to_code(ACC + 1, PLAIN + 1, 1), long(at), NOP, NOP], &init, &[]);
        if stops { copy_stops(m, 0); } else { m.run(1); }
    }
    let m = Machine::new(&[long(0x207), copy_to_code(ACC + 1, PLAIN + 1, 1), NOP, NOP, NOP], &init, &[]).run(2);
    assert_eq!((m.stored_code(0x8000), m.stored_code(0x8001)), (0x990077, 0x99));
    // Until overlap priority is known, neither the copy nor a store wins.
    for slot in 1..=2 {
        for (at, stops) in [(0x205, false), (0x206, true), (0x207, true), (0x209, true), (0x20a, false)] {
            let mut issues = [copy_to_data(PLAIN + 1, ACC + 1, 1), NOP, NOP, NOP];
            issues[slot] = long(at);
            let m = Machine::new(&issues, &init, &[(0x207, 0x5555)]).with_code(&COPIED_CODE);
            if stops {
                assert_eq!(copy_stops(m, 0).word(0x207), 0x5555);
            } else {
                let m = m.run(1);
                assert_eq!((m.word(0x207), m.word(0x209), m.word(at.into())), (0x2211, 0x6655, 0x77));
            }
        }
    }
    // The first pass is in the second slot. In a window the third word has wrapped.
    for (at, stops) in [(0x201, true), (0x209, false)] {
        let mut init = init;
        init[3].1 = 2 << 2;
        let issues = [copy_to_data(INCREMENT + 1, ACC + 1, 1), [0x2bc002, NOP[1]], long(at), NOP, NOP];
        let m = Machine::new(&issues, &init, &[(0x201, 0x5555)]).with_code(&COPIED_CODE);
        if stops {
            let m = copy_stops(m, 0);
            assert_eq!((m.word(0x201), m.get("r1")), (0x5555, 0x207));
        } else {
            let m = m.run(1);
            assert_eq!((m.word(0x201), m.word(0x209), m.get("r1")), (0x6655, 0x77, 0x202));
        }
    }
}

#[test]
fn a_slot_that_changes_the_address_mode_stops_only_the_affected_step() {
    let init = [("r0", 0x200), ("a1", 0x8000), ("pacfg", 0)];
    for at in 1..=2 {
        for (mode, stops) in [(2, true), (2 << 2, false)] {
            for slot in [full(STORE_LITERAL, PACFG, 0, mode), full(MOVE, PACFG, FIXED, 0x400)] {
                for copy in [copy_to_data(INCREMENT, ACC + 1, 1), copy_to_code(ACC + 1, INCREMENT, 1)] {
                    let mut issues = [copy, NOP, NOP, NOP];
                    issues[at] = slot;
                    let m = Machine::new(&issues, &init, &[(0x200, 0x5555), (0x400, mode.into())]).with_code(&COPIED_CODE);
                    if stops {
                        let m = copy_stops(m, 0);
                        assert_eq!((m.word(0x200), m.stored_code(0x8000), m.get("r0")), (0x5555, 0x332211, 0x200));
                    } else {
                        let m = m.run(1);
                        assert_eq!((m.get("r0"), m.get("pacfg")), (0x203, mode.into()));
                    }
                }
            }
        }
    }
    // With no step there is no mode to consult.
    let issues = [copy_to_data(PLAIN, ACC + 1, 1), full(STORE_LITERAL, PACFG, 0, 2), NOP, NOP];
    let m = Machine::new(&issues, &init, &[]).with_code(&COPIED_CODE).run(1);
    assert_eq!((m.word(0x202), m.get("r0"), m.get("pacfg")), (0x6655, 0x200, 2));
}

#[test]
fn a_slot_that_moves_the_stepping_pointer_stops_the_copy() {
    let step = [0x2c3820, NOP[1]]; // r0++
    let load = full(MOVE, R, FIXED, 0x400);
    let limit = full(MOVE, 0xb2, FIXED, 0x400); // rm0
    for (slot, mode, stops) in [(step, 0, true), (load, 0, true), (limit, 0, false), (limit, 2, true)] {
        for at in 1..=2 {
            let init = [("r0", 0x200), ("a1", 0x8000), ("pacfg", mode), ("rm0", 7)];
            for copy in [copy_to_data(INCREMENT, ACC + 1, 1), copy_to_code(ACC + 1, INCREMENT, 1)] {
                let mut issues = [copy, NOP, NOP, NOP];
                issues[at] = slot;
                let m = Machine::new(&issues, &init, &[(0x400, 3), (0x200, 0x5555)]).with_code(&[(0x8000, 0x1111)]);
                if stops {
                    let m = copy_stops(m, 0);
                    assert_eq!((m.word(0x200), m.stored_code(0x8000)), (0x5555, 0x1111));
                } else {
                    assert_eq!(m.run(1).get("r0"), 0x203);
                }
            }
        }
    }
    // Without a step the copy keeps the address that it read.
    let init = [("r0", 0x200), ("a1", 0x8000)];
    let m = Machine::new(&[copy_to_data(PLAIN, ACC + 1, 1), step, step, NOP], &init, &[]).with_code(&COPIED_CODE).run(1);
    assert_eq!((m.word(0x200), m.word(0x202), m.word(0x203), m.get("r0")), (0x2211, 0x6655, 0, 0x202));
}

#[test]
fn a_load_in_front_of_a_copy_can_change_the_step_in_its_slots() {
    // The pointer and the window hide a load for two issues, the mode for three.
    for (dest, value, hidden) in [(R, 0x202, 2), (0xb2, 15, 2), (0xb0, 0x1ff, 2), (PACFG, 0, 3)] {
        let init = [("r0", 0x200), ("a1", 0x8000), ("pacfg", 3), ("rl0", 0x200), ("rm0", 7)];
        for distance in 1..=4 {
            for copy in [copy_to_data(INCREMENT, ACC + 1, 1), copy_to_code(ACC + 1, INCREMENT, 1)] {
                let mut issues = [NOP; 8];
                issues[0] = full(MOVE, dest, FIXED, 0x400);
                issues[distance] = copy;
                let m = Machine::new(&issues, &init, &[(0x400, value), (0x200, 0x5555)]).with_code(&COPIED_CODE);
                if distance <= hidden {
                    let m = copy_stops(m, distance);
                    assert_eq!((m.word(0x200), m.stored_code(0x8000)), (0x5555, 0x332211));
                } else {
                    let m = m.run(distance + 1);
                    assert_eq!(m.get("r0"), if dest == R { 0x205 } else { 0x203 }, "{dest:#x} at {distance}");
                }
            }
        }
    }
}

#[test]
fn a_copy_from_code_near_the_end_of_its_running_block_stops() {
    let program = |between: usize| {
        let mut issues = [NOP; 14];
        issues[0] = [0x2a0200 | 20 << 2, NOP[1]]; // repeat (2) block, last pair at 20
        issues[9 - between] = copy_to_data(INCREMENT, ACC + 1, 1);
        issues
    };
    let init = [("r0", 0x200), ("a1", 0x8000), ("pstatus", 0x10)];
    for between in 2..=5 {
        let m = Machine::new(&program(between), &init, &[(0x200, 0x5555)]).with_code(&COPIED_CODE);
        if between < 4 {
            let m = copy_stops(m, 9 - between);
            assert_eq!((m.word(0x200), m.get("r0")), (0x5555, 0x200), "{between}");
        } else {
            let m = m.run(1 + 2 * 8);
            assert_eq!((m.word(0x203), m.get("r0"), target(&m), m.get("pstatus")), (0x2211, 0x206, 22, 0x10), "{between}");
        }
    }
    // The last issue cannot be a slot.
    for between in 0..=1 {
        let mut m = Machine::new(&program(between), &init, &[]);
        m.enter(0).unwrap();
        let mut done = (0..9 - between).map(|_| m.cpu.execute_instruction());
        assert!(done.any(|step| step.is_err()), "{between}");
    }
    // Two sequential slots bring the last pair as close.
    let mut issues = program(9);
    issues[0] = [0x2a0200 | 20 << 2, NOP[1]];
    issues[8] = copy_to_data(INCREMENT, ACC + 1, 1);
    issues[9] = [0xabec00, NOP[1]];
    copy_stops(Machine::new(&issues, &init, &[]), 8);
    // The mark alone does nothing: no block runs, or another one does.
    // At 14 and 16 the slots would hold the last issue of that block.
    for (status, last, runs) in [
        (0x10, 20, true), (0x19, 60, true), (0x1a, 24, true), (0x19, 12, true), (0x19, 14, false), (0x1a, 16, false),
    ] {
        let start = [("r0", 0x200), ("a1", 0x8000), ("pstatus", status), ("lea", last), ("lc", 3)];
        let mut m = Machine::new(&program(3), &start, &[]).with_code(&COPIED_CODE);
        m.enter(0).unwrap();
        m.enter(12).unwrap();
        assert_eq!(m.cpu.execute_instruction().is_ok(), runs, "{status:x} {last}");
        assert_eq!(m.word(0x200), if runs { 0x2211 } else { 0 }, "{status:x} {last}");
    }
    // Both ends of a nest: the inner block runs, then the outer one again.
    let mut nest = [NOP; 24];
    nest[0] = [0x2a0200 | 40 << 2, NOP[1]];
    nest[1] = [0x2a0200 | 8 << 2, NOP[1]]; // from 2, last pair at 10
    nest[17] = copy_to_data(INCREMENT, ACC + 1, 1);
    copy_stops(Machine::new(&nest, &init, &[]), 2 + 2 * 4 + 11);
    nest[17] = NOP;
    nest[14] = copy_to_data(INCREMENT, ACC + 1, 1);
    let m = Machine::new(&nest, &init, &[]).with_code(&COPIED_CODE).run(2 * (1 + 2 * 4 + 13) + 1);
    assert_eq!((m.get("r0"), target(&m), m.get("pstatus")), (0x206, 42, 0x10));
}

#[test]
fn a_copy_over_the_last_issue_of_the_running_block_counts_a_pass() {
    // repeat (n) block: step, copy with two slots, last issue at 10.
    for (address, pairs, counts) in [(10, 1, true), (8, 2, true), (10, 3, true), (8, 1, false), (12, 1, false), (2, 4, false), (2, 5, true)] {
        for passes in 1..=5 {
            let mut issues = [NOP; 10];
            issues[0] = [0x2a0000 | passes << 8 | 10 << 2, NOP[1]];
            issues[1] = [0x21bc36, NOP[1]]; // a3 = a3 + 1
            issues[2] = copy_to_code(ACC + 1, PLAIN, pairs);
            let ran = if counts { passes.div_ceil(2) } else { passes };
            let init = [("r0", 0x200), ("a1", address), ("a3", 0), ("pstatus", 0x10)];
            let m = Machine::new(&issues, &init, &[]).run(1 + 3 * ran as usize);
            assert_eq!((m.get("a3"), target(&m), m.get("lc"), m.get("pstatus")), (ran.into(), 12, 0, 0x10), "{address} {pairs} {passes}");
        }
    }
    // Reading the last issue does not count.
    let mut issues = [NOP; 14];
    issues[0] = [0x2a0400 | 16 << 2, NOP[1]];
    issues[2] = copy_to_data(PLAIN, ACC + 1, 1);
    let m = Machine::new(&issues, &[("r0", 0x200), ("a1", 16), ("pstatus", 0x10)], &[]).run(1 + 4 * 6);
    assert_eq!((target(&m), m.get("pstatus")), (18, 0x10));
}

#[test]
fn a_copy_through_a_mirror_of_the_indexed_table_stops() {
    for (address, pairs, stops) in [
        (0xe803e0, 16, false), (0xe803ff, 1, false), (0xe803fe, 2, true), (0xe80400, 1, true), (0xe803e0, 17, true),
        (0xe8fffe, 1, true), (0xe90000, 1, false), (0xe7fffe, 2, false), (0x68_0400, 1, false),
    ] {
        for copy in [copy_to_data(PLAIN, ACC + 1, pairs), copy_to_code(ACC + 1, PLAIN, pairs)] {
            let m = Machine::new(&[copy, NOP, NOP, NOP], &[("r0", 0x200), ("a1", address)], &[(0x200, 0x5555)])
                .with_code(&[(address & !1, 0x1111)]);
            if stops {
                let m = copy_stops(m, 0);
                assert_eq!((m.word(0x200), m.stored_code(address & !1)), (0x5555, 0x1111), "{address:x} {pairs}");
            } else {
                let m = m.run(1);
                assert_eq!(m.word(0x200), m.stored_code(address & !1), "{address:x} {pairs}");
            }
        }
    }
}

#[test]
fn program_copies_without_an_established_result_have_no_effects() {
    let mut words = vec![copy_to_data(PLAIN, ACC, 0), copy_to_code(ACC, PLAIN, 0)];
    for step in [STEP_INDEX, DECREMENT, INDEXED] {
        words.extend([copy_to_data(step, ACC, 1), copy_to_code(ACC, step, 1)]);
    }
    for step in [STEP_INDEX, INCREMENT, DECREMENT] {
        words.extend([copy_to_data(PLAIN, LONG + step, 1), copy_to_code(LONG + step, PLAIN, 1)]);
    }
    for bad in [DISPLACED, STEP_BY, FIXED, LONG, ACC, LOW, R] {
        words.extend([copy_to_data(bad, ACC, 1), copy_to_code(ACC, bad, 1)]);
    }
    for bad in [PLAIN, LONG + DISPLACED, LONG + STEP_BY, LONG + FIXED, ACC + 6, ACC + 7, LOW, HIGH, R, RN] {
        words.extend([copy_to_data(PLAIN, bad, 1), copy_to_code(bad, PLAIN, 1)]);
    }
    for [low, high] in [copy_to_data(PLAIN, ACC, 1), copy_to_code(ACC, PLAIN, 1)] {
        words.extend([[low & !0x800000, high], [low & !0x800000 | 0x400000, high], [low | 1, high]]);
        words.extend((10..13).map(|bit| [low, high | 1 << bit]));
    }
    for word in words {
        let mut machine = Machine::new(&[word, NOP, NOP, NOP], &[], &[]);
        let result = machine.enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{word:x?}: {result:?}");
    }
    for copy in [copy_to_data(PLAIN, ACC, 1), copy_to_code(ACC, PLAIN, 1)] {
        // Not in a slot of a transfer or of another copy, nor with a transfer or a copy in its own.
        for issues in [
            [[0x281c21, NOP[1]], copy, NOP, NOP, NOP],
            [copy, copy, NOP, NOP, NOP],
            [copy, NOP, copy, NOP, NOP],
            [copy, [0x281c20, NOP[1]], NOP, NOP, NOP],
            [copy, NOP, [0x2bd800, NOP[1]], NOP, NOP],
            [copy, NOP, [0x2bc002, NOP[1]], NOP, NOP],
        ] {
            assert!(Machine::new(&issues, &[], &[]).enter(0).is_err(), "{issues:x?}");
        }
    }
    let repeat = [0x2bc002, NOP[1]];
    assert!(Machine::new(&[copy_to_code(ACC, PLAIN, 1), repeat, NOP, NOP, NOP], &[], &[]).enter(0).is_err());
    for issues in [
        [copy_to_data(PLAIN, ACC, 0), repeat, NOP, NOP, NOP],
        [copy_to_data(PLAIN, ACC, 1), [0x2bc000, NOP[1]], NOP, NOP, NOP],
        [copy_to_data(PLAIN, ACC, 1), repeat, [0x281c20, NOP[1]], NOP, NOP],
    ] {
        assert!(Machine::new(&issues, &[], &[]).enter(0).is_err(), "{issues:x?}");
    }
}

#[test]
fn a_repeated_issue_behind_a_copy_runs_once_before_it() {
    let step = [0x21bc36, NOP[1]]; // a3 = a3 + 1
    let load = full(MOVE, LOW, FIXED, 0x201);
    let init = [("r1", 0x200), ("a4", 0x8000), ("a3", 0)];
    for passes in 1..=4 {
        for repeat in [[0x2bc000 | passes, NOP[1]], [NOP[1], 0x2bc000 | passes], [0x800000 | passes, 0xcec000]] {
            let program = |body| [copy_to_data(INCREMENT + 1, ACC + 4, 2), repeat, body, NOP, NOP, NOP];
            let run = |body| Machine::new(&program(body), &init, &[(0x201, 0x5555)]).with_code(&COPIED_CODE).run(1);
            let m = run(step);
            assert_eq!((m.get("a3"), m.get("r1"), target(&m)), (passes.into(), 0x206, 6), "{passes} {repeat:x?}");
            assert_eq!((0x200..0x206).map(|at| m.word(at)).collect::<Vec<_>>(), COPIED_DATA);
            // The first pass finds the old word, the second the new one.
            assert_eq!(run(load).get("a0l"), if passes == 1 { 0x5555 } else { 0x4433 }, "{passes}");
            // A jump to the repeat runs it without the copy.
            let m = Machine::new(&program(step), &init, &[]).run_at(2, 1);
            assert_eq!((m.get("a3"), m.get("r1"), target(&m)), (passes.into(), 0x200, 6), "{passes}");
        }
    }
    // The old accumulator is one issue in front of the copy, not of the repeat.
    let issues = [[0x31c250, NOP[1]], copy_to_data(PLAIN + 1, ACC + 1, 1), [0x2bc002, NOP[1]], NOP, NOP, NOP, NOP];
    let m = Machine::new(&issues, &[("r1", 0x200), ("a1", 0x8000)], &[]).with_code(&COPIED_CODE).run(2);
    assert_eq!(m.word(0x200), 0x2211);
}

#[test]
fn passes_of_a_repeat_count_as_distance_to_the_end_of_the_block() {
    // The copy is issue 2, the repeat 3 and its body 4.
    for (passes, last, runs) in [
        (1, 5, false), (1, 6, false), (1, 7, true), (2, 5, false), (2, 6, true), (3, 5, true), (4, 5, true),
        (1, 3, false), (2, 3, false), (3, 3, false),
    ] {
        let mut issues = [NOP; 12];
        issues[0] = [0x2a0200 | last << 3, NOP[1]]; // repeat (2) block
        issues[2] = copy_to_data(INCREMENT, ACC + 1, 1);
        issues[3] = [0x2bc000 | passes, NOP[1]];
        let init = [("r0", 0x200), ("a1", 0x8000), ("pstatus", 0x10)];
        let m = Machine::new(&issues, &init, &[(0x200, 0x5555)]).with_code(&COPIED_CODE);
        if runs {
            let m = m.run(1 + 2 * (last as usize - 2));
            assert_eq!((m.get("r0"), target(&m), m.get("pstatus")), (0x206, 2 * u64::from(last) + 2, 0x10), "{passes} {last}");
        } else {
            assert_eq!(copy_stops(m, 2).word(0x200), 0x5555, "{passes} {last}");
        }
    }
}

#[test]
fn a_program_copy_lists_its_operands_and_pairs() {
    struct Text(String);
    impl kuna_sleigh::translate::AssemblyEmit for Text {
        fn dump(&mut self, _: &Address, name: &str, body: &str) {
            self.0 = format!("{name}{body}");
        }
    }
    for (word, want) in [
        ([0x8d0002, 0xc3e042], "movp2d(*r0++, a5, 0x1)"),
        ([0x900004, 0xc3c224], "movd2p(a1, *r0++, 0x2)"),
        (copy_to_data(PLAIN + 7, LONG + 3, 0x7fff), "movp2d(*r7, *(long*)r3, 0x7fff)"),
        (copy_to_code(LONG + INDEXED + 3, INCREMENT + 6, 12), "movd2p(*(long*)(r3+rn3), *r6++, 0xc)"),
        (copy_to_data(DECREMENT + 7, ACC, 1), "movp2d(*r7--, a0, 0x1)"),
        (copy_to_code(LONG + INCREMENT + 2, STEP_INDEX + 1, 0), "movd2p(*(long*)r2++, *(r1+=rn1), 0x0)"),
    ] {
        let sleigh = Machine::program(&[word]);
        let code = Rc::clone(sleigh.base().manager_rc().get_space_by_name("CODE").unwrap());
        let mut text = Text(String::new());
        assert_eq!(sleigh.print_assembly(&mut text, &Address::new(code, 0)).unwrap(), 6);
        assert_eq!(text.0, want, "{word:x?}");
    }
}

/// `bankxchg` in both forms. Bits 0 to 7 are `r0` to `r7`, 8 to 11 `rm0` to
/// `rm6`, then `a2 a3 est ecfg a0 a1 a4 a5`.
const BANK_FULL: [u32; 2] = [0x800000, 0xcb4000];
const BANK_NEAR: u32 = 0x2b8000;
/// `a2` with `est` on the left side, `a3` with `est` on the right.
const BANK_ACC: u32 = 2;

fn bank_full(names: u32) -> [u32; 2] {
    [BANK_FULL[0] | names, BANK_FULL[1]]
}

fn bank_near(addresses: u32) -> u32 {
    BANK_NEAR | addresses << 2
}

const BANKS: [(&str, &str, u64, u64); 10] = [
    ("r0", "r0s", 0x1110, 0x2220), ("rn0", "rn0s", 0x1111, 0x2221), ("r1", "r1s", 0x1112, 0x2222),
    ("rn1", "rn1s", 0x1113, 0x2223), ("rm0", "rm0s", 0x114, 0x224), ("rl0", "rl0s", 0x1115, 0x2225),
    ("a2", "a2s", 0x12_3456_789a, 0x65_4321_0fed), ("a3", "a3s", 0x01_2345_6789, 0x7e_dcba_9876),
    ("est", "ests", 0x303f, 0x4fc0), ("ecfg", "ecfgs", 0x09, 0x34),
];

fn bank_state() -> Vec<(&'static str, u64)> {
    let mut state = vec![("ccfg1", 0x3000), ("ccfg2", 0x3000), ("pacfg", 0xaaa6), ("pacfgs", 0xd)];
    state.extend(BANKS.iter().flat_map(|&(name, shadow, now, other)| [(name, now), (shadow, other)]));
    state
}

#[test]
fn an_exchange_swaps_the_registers_that_either_side_names_once() {
    // bankxchg(r0,rm0) || nop and bankxchg(a3,ecfg,r3,r6,rm2,rm4)
    assert_eq!((bank_near(0x101), bank_full(0xa648)), (0x2b8404, [0x80a648, 0xcb4000]));
    let near = |left, right| [bank_near(left), bank_near(right)];
    for (issue, taken) in [
        ([bank_near(2), NOP[1]], &["r1", "rn1"][..]),
        ([NOP[0], bank_near(1)], &["r0", "rn0"]),
        ([0x2b8404, NOP[1]], &["r0", "rn0", "rm0", "rl0"]),
        ([BANK_NEAR | BANK_ACC, NOP[1]], &["a2", "est"]),
        ([NOP[0], BANK_NEAR | BANK_ACC], &["a3", "est"]),
        ([BANK_NEAR | BANK_ACC; 2], &["a2", "a3", "est"]),
        (near(3, 2), &["r0", "rn0", "r1", "rn1"]),
        (near(0x103, 0x103), &["r0", "rn0", "r1", "rn1", "rm0", "rl0"]),
        (near(0xefc, 0xefc), &[]),
        ([BANK_NEAR, NOP[1]], &[]),
        // One serial word is an issue of its own.
        ([0x800000 | bank_near(2), bank_near(2)], &["r1", "rn1"]),
        (bank_full(0xa648), &["a3", "ecfg"]),
        (bank_full(0x4000), &["est"]),
        (bank_full(0xfffff), &["r0", "rn0", "r1", "rn1", "rm0", "rl0", "a2", "a3", "est", "ecfg"]),
        (bank_full(0xf0efc), &[]),
    ] {
        let m = Machine::new(&[issue], &bank_state(), &[]).run(1);
        for (name, shadow, now, other) in BANKS {
            let expected = if taken.contains(&name) { (other, now) } else { (now, other) };
            assert_eq!((m.get(name), m.get(shadow)), expected, "{issue:x?} {name}");
        }
        // r0 takes bits 0 and 1 of pacfg, r1 bits 2 and 3.
        let mask = 3 * u64::from(taken.contains(&"r0")) | 12 * u64::from(taken.contains(&"r1"));
        assert_eq!((m.get("pacfg"), m.get("pacfgs")), (0xaaa6 & !mask | 0xd & mask, 0xd & !mask | 0xaaa6 & mask), "{issue:x?}");
    }
}

#[test]
fn a_result_beside_an_exchange_is_lost_and_one_issue_apart_is_kept() {
    // a3l = exp(a1) || bankxchg(r1,a3,est)
    let init = [("a1", 0x80_0000_0000), ("a3", 0x1234_5678), ("a3s", 0x6789_abcd), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("ests", 0x3000), ("r1s", 0), ("rn1s", 0), ("r1", 0), ("rn1", 0), ("pacfgs", 0)];
    let m = Machine::new(&[[0x304632, 0x2b800a]], &init, &[]).run(1);
    assert_eq!((m.get("a3"), m.get("a3s"), m.get("est")), (0x6789_abcd, 0x1234_5678, 0x3000));
    let m = Machine::new(&[[0x304632, NOP[1]], [NOP[0], 0x2b800a]], &init, &[]).run(2);
    assert_eq!((m.get("a3"), m.get("a3s")), (0x6789_abcd, 0x1234_fff8));
    // The same with a2l = a1l on the right, and with clr(a2), which has no flags.
    for issue in [[BANK_NEAR | BANK_ACC, 0x31aa42], [BANK_NEAR | BANK_ACC, 0x2d8000 | 1 << 7]] {
        let m = Machine::new(&[issue], &bank_state(), &[]).run(1);
        assert_eq!((m.get("a2"), m.get("a2s"), m.get("est")), (0x65_4321_0fed, 0x12_3456_789a, 0x4fc0), "{issue:x?}");
    }
    // The partner reads the old bank: a1l = a3l.
    let m = Machine::new(&[[0x31aa26, 0x2b800a]], &bank_state(), &[]).run(1);
    assert_eq!((m.get("a1l"), m.get("a3")), (0x6789, 0x7e_dcba_9876));
}

#[test]
fn the_shadow_of_the_status_has_the_new_flags_and_the_old_dynamic_conditions() {
    // ce1 == z1 and ce2 == ~z1.
    for (literal, before, near, apart) in [(0, 0x2000, 0x2008, 0x1008), (1, 0x1008, 0x1000, 0x2000)] {
        for incoming in [0, 0x3000, 0x1000] {
            for swap in [[BANK_NEAR | BANK_ACC, NOP[1]], [NOP[0], BANK_NEAR | BANK_ACC], bank_full(0x4000)] {
                for (gap, saved) in [(0, near), (1, apart)] {
                    let mut code = vec![[0x318000 | literal << 1, NOP[1]]]; // a0l = literal
                    code.extend(vec![NOP; gap]);
                    code.push(swap);
                    let init = [
                        ("est", before), ("ests", incoming), ("ccfg1", 0x1888), ("ccfg2", 0x1888), ("ctbl", 0x0180),
                        ("a2", 0), ("a2s", 0), ("a3", 0), ("a3s", 0),
                    ];
                    let m = Machine::new(&code, &init, &[]).run(gap + 2);
                    assert_eq!((m.get("ests"), m.get("est")), (saved, incoming), "{literal} {swap:x?} {gap}");
                }
            }
        }
    }
}

#[test]
fn an_exchanged_condition_reaches_d1_after_six_issues() {
    // Full mode; ifexe(ce1) cmp(a0l, *r2++).
    let [low, high] = full(CMP, LOW, INCREMENT + 2, 0);
    for swap in [[BANK_NEAR | BANK_ACC, NOP[1]], bank_full(0x4000)] {
        for distance in 1..=7 {
            for (old, new) in [(0x1000, 0), (0, 0x1000)] {
                let mut code = vec![NOP; distance + 1];
                code[0] = swap;
                code[distance] = [low & 0x3fffff, high];
                let init = [
                    ("est", old), ("ests", new), ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("a0l", 1), ("r2", 0x300),
                    ("gateHistory", if old == 0 { 0xaaaa } else { 0xffff }), ("a2", 0), ("a2s", 0),
                ];
                let m = Machine::new(&code, &init, &[]).run(distance + 1);
                let passes = if distance >= 6 { new } else { old } != 0;
                assert_eq!(m.get("r2"), 0x300 + u64::from(passes), "{swap:x?} at {distance}, new {new:x}");
            }
        }
    }
}

#[test]
fn an_exchange_wins_over_a_load_that_lands_with_it() {
    // Two loads around bankxchg at issue 4, and a read in every other issue.
    const AT: usize = 4;
    const HALVES: [&str; 12] = ["a0l", "a1l", "a2l", "a3l", "a4l", "a5l", "a0h", "a1h", "a2h", "a3h", "a4h", "a5h"];
    for (register, shadow, swap) in [(R + 1, "r1s", bank_near(2)), (RN + 1, "rn1s", bank_near(2)), (0xb2, "rm0s", bank_near(0x100))] {
        for first in 0..=7 {
            for second in first + 1..=8 {
                if first == AT || second == AT { continue; }
                // The write of a load ends two clocks later, that of the exchange in its own.
                let loads = [(first + 2, 0x311), (second + 2, 0x322)];
                let seen = |reader: usize| {
                    let (start, word) = if reader > AT { (AT + 1, 0x222) } else { (0, 0x111) };
                    loads.iter().rev().find(|&&(end, _)| start <= end && end < reader).map_or(word, |&(_, word)| word)
                };
                let code: Vec<_> = (0..12).map(|issue| match issue {
                    AT => [swap, NOP[1]],
                    _ if issue == first => full(MOVE, register, FIXED, 0x100),
                    _ if issue == second => full(MOVE, register, FIXED, 0x101),
                    _ => full(MOVE, if issue < 6 { LOW } else { HIGH } + issue as u32 % 6, register, 0),
                }).collect();
                let init = [
                    ("r1", 0x111), ("r1s", 0x222), ("rn1", 0x111), ("rn1s", 0x222), ("rm0", 0x111), ("rm0s", 0x222),
                    ("rl0", 0), ("rl0s", 0), ("pacfgs", 0),
                ];
                let m = Machine::new(&code, &init, &[(0x100, 0x311), (0x101, 0x322)]).run(12);
                assert_eq!(m.get(shadow), seen(AT), "loads at {first} and {second}");
                for reader in (0..12).filter(|reader| ![first, second, AT].contains(reader)) {
                    assert_eq!(m.get(HALVES[reader]), seen(reader), "{shadow}: loads at {first} and {second}, read at {reader}");
                }
            }
        }
    }
    // Beside the exchange r1 = a3l lands later, in the new bank.
    let code = [[0x313426, bank_near(2)], NOP, NOP, full(MOVE, LOW, R + 1, 0)];
    for (issues, end) in [(2, None), (4, Some(0x55))] {
        let m = Machine::new(&code, &[("a3l", 0x55), ("r1", 0x111), ("r1s", 0x222), ("rn1", 0), ("rn1s", 0), ("pacfgs", 0)], &[]).run(issues);
        assert_eq!(m.get("r1s"), 0x111);
        if let Some(word) = end { assert_eq!(m.get("a0l"), word); }
    }
}

#[test]
fn an_exchange_takes_the_pointer_mode_of_its_clock() {
    // pacfg = *0x100 reaches D1 four issues later; bankxchg(r1) at `distance`.
    for (distance, mode, shadow) in [(1, 0x5555, 8), (2, 0x5555, 8), (3, 0x555d, 8), (4, 0x555d, 4), (5, 0x555d, 4)] {
        let mut code = vec![NOP; 8];
        code[0] = full(MOVE, PACFG, FIXED, 0x100);
        code[distance] = [bank_near(2), NOP[1]];
        let init = [("pacfg", 0xaaaa), ("pacfgs", 0xc), ("r1", 0), ("r1s", 0), ("rn1", 0), ("rn1s", 0)];
        let m = Machine::new(&code, &init, &[(0x100, 0x5555)]).run(8);
        assert_eq!((m.get("pacfg"), m.get("pacfgs")), (mode, shadow), "distance {distance}");
    }
}

#[test]
fn an_exchange_holds_on_both_ends_of_a_transfer() {
    let read = |half| full(MOVE, half, R + 1, 0);
    let swap = [bank_near(2), NOP[1]];
    let init = [("r1", 0x111), ("r1s", 0x222), ("rn1", 0), ("rn1s", 0), ("pacfgs", 0), ("sp", 0x400)];
    // Beside a jump its slots already see the new bank; in a slot the next issue does.
    for slots in 0..=3usize {
        for at in 0..=slots {
            let mut code = vec![[0x2b0040 | (slots as u32) << 1, NOP[1]], NOP, NOP, NOP, read(LOW)];
            for slot in 1..=slots { code[slot] = read(LOW + slot as u32); }
            if at == 0 { code[0][1] = swap[0]; } else { code[at] = swap; }
            let m = Machine::new(&code, &init, &[]).run(2);
            assert_eq!((m.get("a0l"), m.get("r1s")), (0x222, 0x111), "{slots} slots, exchange at {at}");
            for slot in (1..=slots).filter(|&slot| slot != at) {
                assert_eq!(m.get(["a1l", "a2l", "a3l"][slot - 1]), if slot > at { 0x222 } else { 0x111 }, "{slots}, {at}, {slot}");
            }
        }
    }
    // call {1} exchanges and return {1} exchanges back.
    let mut code = vec![NOP; 12];
    code[0] = [0x800000 | 16, 0xcf8200 | 1 << 11];
    code[1] = swap;
    code[2] = read(LOW + 1);
    code[8] = read(LOW);
    code[9] = [0x2bd802, NOP[1]];
    code[10] = bank_full(2);
    let m = Machine::new(&code, &init, &[]).run(4);
    assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r1s"), m.get("sp")), (0x222, 0x111, 0x222, 0x400));
    // A branch asks the condition of the old bank: if (eq1) goto the third issue.
    for (old, new) in [(8, 0), (0, 8)] {
        let code = [[0x281c10, BANK_NEAR | BANK_ACC], NOP, NOP];
        let status = [("est", old | 0x3000), ("ests", new | 0x3000), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("a3", 0), ("a3s", 0)];
        let m = Machine::new(&code, &status, &[]).run(1);
        assert_eq!((target(&m), m.get("est")), (if old != 0 { 4 } else { 2 }, new | 0x3000));
    }
}

#[test]
fn an_exchange_refuses_a_condition_and_an_order_that_is_not_established() {
    let mut issues = vec![
        [bank_near(2) | 1, NOP[1]], [NOP[0], bank_near(2) | 1],
        [2, 0xcb4000], [0x900002, 0xcb4000], [0x800002, 0xcb4001],
    ];
    for pop in [POP_CCFG1, POP_CCFG2] {
        issues.extend([[BANK_NEAR | BANK_ACC, pop], [pop, BANK_NEAR | BANK_ACC]]);
    }
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    // Without est the two do not meet.
    let m = Machine::new(&[[POP_CCFG1, bank_near(2)]], &[("sp", 0x500), ("r1", 1), ("r1s", 2), ("rn1", 0), ("rn1s", 0), ("pacfgs", 0)], &[(0x501, 0x3000)]).run(1);
    assert_eq!((m.get("r1"), m.get("ccfg1")), (2, 0x3000));
}

/// Steps for a pair of `r0` to `r3` and one of `r4` to `r7`: 0 none, 1 `+=rn`, 2 `++`, 3 `--`.
fn pointer_group(low: u32, high: u32, steps: [u32; 4]) -> u32 {
    let [a, b, c, d] = steps;
    0x2c8000 | low << 12 | high << 9 | a << 7 | b << 5 | c << 3 | d << 1
}

/// `to == from + offset`. 0x20 to 0x27 are `r0` to `r7`, 0x3b is `sp`.
fn address_full(to: u32, from: u32, offset: u32) -> [u32; 2] {
    [0x800000 | offset, 0xc00000 | from << 9 | to << 2]
}

const POINTER_FILE: [(&str, u64); 17] = [
    ("r0", 0x100), ("r1", 0x210), ("r2", 0x320), ("r3", 0x430), ("r4", 0x540), ("r5", 0x650), ("r6", 0x760), ("r7", 0x870),
    ("rn0", 2), ("rn1", 3), ("rn2", 4), ("rn3", 5), ("rn4", 6), ("rn5", 7), ("rn6", 8), ("rn7", 9), ("sp", 0x980),
];

#[test]
fn a_guarded_address_is_written_unless_d1_stops_it() {
    // ifexe(ce1) before r5--, r5 == r5+rn5 and r0 == r5.
    assert_eq!(pointer_group(0, 0, [0, 0, 0, 3]) | 1, 0x2c8007);
    let narrow: [(u32, &[(&str, u64)]); 13] = [
        (0x2c8006, &[("r5", 0x64f)]),
        (0x2c395a, &[("r5", 0x657)]),
        (0x2c380a, &[("r0", 0x650)]),
        (0x2c3b1a, &[("rn4", 0x657)]), // rn4 == r5+rn5
        (0x2c38e2, &[("r3", 0x211)]), // r3 == r1+1
        (0x2c38f2, &[("r3", 0x20f)]), // r3 == r1-1
        (0x2c3e04, &[("r2", 0x980)]), // r2 == sp
        (0x2c3c06, &[("sp", 0x430)]), // sp == r3
        (0x2c321c, &[("r1", 8)]), // r1 == rn6
        (0x2c31fa, &[("sp", 0x97d)]), // sp == sp-3
        (0x2c2c0a, &[("r6", 0x765)]), // r6 == r6+5
        (pointer_group(6, 4, [2, 1, 3, 1]), &[("r2", 0x321), ("r3", 0x435), ("r5", 0x64f), ("r6", 0x768)]),
        (pointer_group(2, 2, [1, 0, 0, 2]), &[("r0", 0x102), ("r7", 0x871)]),
    ];
    let full = [
        (address_full(0x23, 0x20, 0x26), ("r3", 0x126)), (address_full(0x25, 0x25, 0xfffe), ("r5", 0x64e)),
        (address_full(0x22, 0x3b, 4), ("r2", 0x984)), (address_full(0x3b, 0x26, 1), ("sp", 0x761)),
    ];
    for channel in 0..2 {
        let mut cases: Vec<([u32; 2], Vec<(&str, u64)>)> =
            narrow.iter().map(|&(word, new)| (beside_nop(channel, word | 1), new.to_vec())).collect();
        cases.extend(full.iter().map(|&([low, high], new)| ([low & 0x3fffff | (channel as u32) << 22, high], vec![new])));
        for (issue, new) in cases {
            // Early condition five issues before, condition in EX, mode.
            for (early, current, mode) in [(0, 0, 2u64), (0, 1, 2), (1, 0, 2), (1, 1, 2), (1, 0, 3)] {
                let mut init = POINTER_FILE.to_vec();
                init.extend([
                    ("ccfg1", mode << 12), ("ccfg2", mode << 12), ("est", current << (12 + channel) | 0x3f),
                    // The other channel says the opposite.
                    ("gateHistory", [0xaaaa, 0x5555][channel ^ early]),
                ]);
                let m = Machine::new(&[issue], &init, &[]).run(1);
                for (name, old) in POINTER_FILE {
                    let expected = new.iter().find(|&&(changed, _)| early != 0 && changed == name).map_or(old, |&(_, word)| word);
                    assert_eq!(m.get(name), expected, "{issue:x?} {name}: early {early}, current {current}, mode {mode}");
                }
                assert_eq!(m.get("est"), current << (12 + channel) | 0x3f, "{issue:x?}");
            }
        }
    }
}

#[test]
fn a_guarded_address_asks_five_issues_back_and_reaches_the_next_one() {
    // full(ce1 = 0) or full(ce1 = 1), then ifexe(ce1) at `distance` and a read of its pointer behind it.
    for [issue, read] in [
        [[0x2c8007, NOP[1]], full(MOVE, LOW, R + 5, 0)],
        [[0x2c395b, NOP[1]], full(MOVE, LOW, R + 5, 0)],
        [[address_full(0x25, 0x24, 0)[0] & 0x3fffff, address_full(0x25, 0x24, 0)[1]], full(MOVE, LOW, R + 5, 0)],
    ] {
        let new = match issue[0] { 0x2c8007 => 0x64f, 0x2c395b => 0x657, _ => 0x540 };
        for opens in [false, true] {
            for distance in 1..=6 {
                let mut code = vec![NOP; distance + 2];
                code[0] = [0x800000 | if opens { 0xff } else { 0 }, 0xcde000 | 0x2000 >> 6];
                code[distance] = issue;
                code[distance + 1] = read;
                let mut init = POINTER_FILE.to_vec();
                init.extend([
                    ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("est", if opens { 0 } else { 0x1000 }),
                    ("gateHistory", if opens { 0xaaaa } else { 0xffff }), ("ctbl", if opens { 0 } else { 0xffff }),
                ]);
                let m = Machine::new(&code, &init, &[]).run(distance + 2);
                let moved = (distance >= 5) == opens;
                assert_eq!(m.get("a0l"), if moved { new } else { 0x650 }, "{issue:x?} at {distance}, opens {opens}");
            }
        }
    }
    // In a slot of a jump, and the target reads the pointer.
    for slots in 1..=3 {
        for history in [0, 0xffff] {
            let mut code = [[0x2b0040 | slots << 1, NOP[1]], NOP, NOP, NOP, full(MOVE, LOW, R + 5, 0)];
            code[slots as usize][0] = 0x2c8007;
            let mut init = POINTER_FILE.to_vec();
            init.extend([("ccfg1", 0x2000), ("ccfg2", 0x3000), ("est", 0), ("gateHistory", history)]);
            let m = Machine::new(&code, &init, &[]).run(2);
            assert_eq!(m.get("a0l"), if history == 0 { 0x650 } else { 0x64f }, "{slots} slots, {history:x}");
        }
    }
    // A load of r5 one issue before stays on top; without it the window applies.
    for (history, seen, wrapped) in [(0, 0x650, 0x657), (0xffff, 0x651, 0x650)] {
        let mut init = POINTER_FILE.to_vec();
        init.extend([("ccfg1", 0x2000), ("ccfg2", 0x3000), ("est", 0), ("gateHistory", history)]);
        let step = [pointer_group(0, 0, [0, 0, 0, 2]) | 1, NOP[1]];
        let code = [full(MOVE, R + 5, FIXED, 0x100), step, full(MOVE, LOW, R + 5, 0), full(MOVE, LOW + 1, R + 5, 0)];
        let m = Machine::new(&code, &init, &[(0x100, 0x1234)]).run(4);
        assert_eq!((m.get("a0l"), m.get("a1l"), m.get("r5")), (seen, 0x1234, 0x1234));
        init.extend([("r5", 0x657), ("rm4", 7), ("pacfg", 2 << 10)]);
        let m = Machine::new(&[step], &init, &[]).run(1);
        assert_eq!(m.get("r5"), wrapped);
    }
}

#[test]
fn a_stopped_step_leaves_the_pointer_to_the_other_side() {
    let down = pointer_group(0, 0, [0, 0, 0, 3]);
    let up = pointer_group(0, 0, [0, 0, 0, 2]);
    let load = 0x31a42a; // a0l = *r5++
    // r0, r4 and r5 start at 0x100, 0x540 and 0x650.
    for (issue, gate, stopped, taken) in [
        ([down | 1, up], 0, [0x100, 0x540, 0x651], [0x100, 0x540, 0xffff]),
        ([up, down | 1], 1, [0x100, 0x540, 0x651], [0x100, 0x540, 0xffff]),
        ([down | 1, down | 1], 0, [0x100, 0x540, 0x64f], [0x100, 0x540, 0xffff]),
        // Each pointer decides for itself: r0++, r4-- or r0+=rn0, r5-- beside r0--, r4++.
        ([pointer_group(0, 0, [2, 0, 3, 0]) | 1, pointer_group(0, 0, [3, 0, 2, 0])], 0, [0xff, 0x541, 0x650], [0xffff, 0xffff, 0x650]),
        ([pointer_group(0, 0, [1, 0, 0, 3]) | 1, pointer_group(0, 0, [3, 0, 2, 0])], 0, [0xff, 0x541, 0x650], [0xffff, 0x541, 0x64f]),
        ([down | 1, load], 0, [0x100, 0x540, 0x651], [0x100, 0x540, 0xffff]),
        ([load, down | 1], 1, [0x100, 0x540, 0x651], [0x100, 0x540, 0xffff]),
        // r5 == r5+rn5 on the right asks its own condition.
        ([up, 0x2c395b], 1, [0x100, 0x540, 0x651], [0x100, 0x540, 0xffff]),
    ] {
        for (history, expected) in [([0xaaaa, 0x5555][gate], stopped), (0xffff, taken)] {
            let mut init = POINTER_FILE.to_vec();
            init.extend([("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", 0), ("gateHistory", history)]);
            let m = Machine::new(&[issue], &init, &[(0x650, 0x77)]).run(1);
            assert_eq!(["r0", "r4", "r5"].map(|name| m.get(name)), expected, "{issue:x?} after {history:x}");
            // A step without an access does not move the address of the other side.
            if issue.contains(&load) { assert_eq!(m.get("a0l"), 0x77); }
        }
    }
}

#[test]
fn guarded_addresses_without_an_established_result_are_refused() {
    let mut issues = vec![
        [0x2c8001, NOP[1]], [0x2cb007, NOP[1]], [0x2cf007, NOP[1]], [0x2c8607, NOP[1]], [0x2c8e07, NOP[1]], // no step, reserved pairs
        [0x2c395b, 0x2c380a | 5 << 6], [0x2c395b, 0x2c8004 | 2], // a direct write and a second one of r5
        [0x2c3c07, 0x30270c], [0x30270c, 0x2c31fb], // sp beside push(r6)
        [pointer_group(0, 0, [0, 0, 2, 2]) | 1, pointer_group(0, 5, [0, 0, 2, 0])], // three pointers of one group
    ];
    let [low, high] = address_full(0x25, 0x20, 1);
    issues.extend([[low & 0x3fffff | 1 << 16, high], [low & 0x3fffff, high | 1], [low & 0x3fffff, 0xc00000 | 0x28 << 2 | 0x20 << 9]]);
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

// Narrow add2 and sub2: two accumulators, or one of them a long word of DATA.
const ADD2: u32 = 0x200000;
const SUB2: u32 = 0x202000;

fn pair_accs(op: u32, dst: u32, first: u32, second: u32) -> u32 {
    op | 0x1000 | dst << 7 | first << 4 | second << 1
}
/// `dst = op(*(long*)at, second)`. An `at` of 8 to 15 steps its pointer by rn.
fn pair_first(op: u32, dst: u32, at: u32, second: u32) -> u32 {
    op | 0x800 | dst << 8 | at << 4 | second << 1
}
fn pair_last(op: u32, dst: u32, first: u32, at: u32) -> u32 {
    op | dst << 8 | first << 5 | at << 1
}
fn pair_store(op: u32, at: u32, first: u32, second: u32) -> u32 {
    op | 0x1800 | at << 7 | first << 4 | second << 1
}

#[test]
fn halves_of_accumulators_pass_no_carry_and_no_mode_limits_them() {
    for (op, first, second, value) in [
        (ADD2, 0x018000ffff, 0x0080000002, 0x0200000001),
        (SUB2, 0x0080000002, 0x018000ffff, 0xff00000003),
        (ADD2, 0x007fffffff, 0x0000010001, 0x0080000000),
        (SUB2, 0x0000000000, 0x0000000001, 0x000000ffff),
        (SUB2, 0x0000000001, 0x0000010000, 0xffffff0001),
        (ADD2, 0xffffffffff, 0x0000010001, 0x0000000000),
        (ADD2, 0x7fffff0000, 0x0000010000, 0x8000000000),
    ] {
        for side in 0..2 {
            for (ecfg, est) in [(0, 0), (0x3f, 0x4fff)] {
                let init = [("a1", first), ("a2", second), ("a3", 5), ("ecfg", ecfg), ("est", est), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
                let m = Machine::new(&[on_side(side, pair_accs(op, 3, 1, 2))], &init, &[]).run(1);
                assert_eq!((m.get("a3"), m.get("est")), (value, est), "{op:x} {first:x} {second:x} on side {side}");
                assert_eq!((m.get("a1"), m.get("a2")), (first, second));
            }
        }
    }
}

#[test]
fn a_pair_of_halves_reads_before_its_partner_writes() {
    let init = [("a0", 0x50006), ("a1", 0x30001), ("a5", 0x90001), ("a2", 0x100), ("r2", 0x300)];
    // a0 = add2(a0,a1) || a1 = sub2(a0,a1)
    let m = Machine::new(&[[pair_accs(ADD2, 0, 0, 1), pair_accs(SUB2, 1, 0, 1)]], &init, &[]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (0x80007, 0x20005));
    // The same words one after the other.
    let serial = [0x800000 | pair_accs(ADD2, 0, 0, 1), pair_accs(SUB2, 1, 0, 1)];
    let m = Machine::new(&[serial], &init, &[]).run(2);
    assert_eq!((m.get("a0"), m.get("a1")), (0x80007, 0x50006));
    // subl(a2,*r2++) || a3 = sub2(a5,a0). Only the left side has flags.
    assert_eq!(pair_accs(SUB2, 3, 5, 0), 0x2031d0);
    let m = Machine::new(&[[0x3004a4, 0x2031d0]], &init, &[(0x300, 0x100)]).run(1);
    assert_eq!((m.get("a2"), m.get("a3"), m.get("r2"), m.get("est")), (0, 0x4fffb, 0x301, 9));
    // One destination: the right side wins, and a half replaces all of it.
    for (pair, value) in [
        ([pair_accs(ADD2, 2, 0, 1), pair_accs(SUB2, 2, 0, 1)], 0x20005),
        ([pair_accs(ADD2, 2, 0, 1), 0x31aa40], 6), // a2l = a0l
        ([0x31aa40, pair_accs(ADD2, 2, 0, 1)], 0x80007),
    ] {
        let m = Machine::new(&[pair], &init, &[]).run(1);
        assert_eq!(m.get("a2"), value, "{pair:x?}");
    }
}

#[test]
fn a_long_operand_of_a_pair_is_signed_and_steps_after_the_read() {
    let words = [(0x300, 1), (0x301, 0x8000), (0xffff, 7), (0, 2)];
    for side in 0..2 {
        for (word, pointer, value) in [
            (pair_first(SUB2, 4, 9, 2), 0x300, 0xff7fffffff),
            (pair_last(SUB2, 4, 2, 9), 0x300, 0x0080010001),
            (pair_first(ADD2, 4, 9, 2), 0x300, 0xff80010003),
            (pair_last(ADD2, 4, 2, 1), 0xffff, 0x0000030009),
        ] {
            let init = [("a2", 0x10002), ("r1", pointer), ("rn1", 0x10)];
            let m = Machine::new(&[on_side(side, word)], &init, &words).run(1);
            assert_eq!((m.get("a4"), m.get("est")), (value, 0), "{word:x} on side {side}");
            assert_eq!(m.get("r1"), if pointer == 0x300 { 0x310 } else { pointer });
        }
    }
    // The source can be the destination, and both sides can load.
    let init = [("a0", 0x10002), ("a1", 0x30004), ("r1", 0x300), ("r4", 0x8400)];
    let pair = [pair_first(ADD2, 0, 1, 0), pair_last(SUB2, 1, 0, 4)];
    let m = Machine::new(&[pair], &init, &[(0x300, 5), (0x301, 6), (0x8400, 1), (0x8401, 1)]).run(1);
    assert_eq!((m.get("a0"), m.get("a1")), (0x70007, 1));
}

#[test]
fn a_stored_pair_is_only_scaled_and_watched() {
    // The high sum 0x7fff + 1 leaves 16 bits, the low one does not.
    for (ecfg, low, high, flags) in [
        (0, 3, 0x8000, 0), (0x0c, 3, 0x8000, 0), (0x20, 1, 0x4000, 0), (0x2c, 1, 0x4000, 0),
        (0x10, 3, 0x8000, 0x4000), (0x30, 1, 0x4000, 0x4000),
    ] {
        for side in 0..2 {
            let init = [("a0", 0x7fff0001), ("a1", 0x10002), ("r4", 0x8400), ("rn4", 2), ("ecfg", ecfg), ("fftv", 3)];
            let code = [on_side(side, pair_store(ADD2, 12, 0, 1)), NOP, NOP];
            let m = Machine::new(&code, &init, &[]).run(3);
            assert_eq!((m.word(0x8400), m.word(0x8401)), (low, high), "{ecfg:x} on side {side}");
            assert_eq!((m.get("est"), m.get("r4")), (flags, 0x8402), "{ecfg:x} on side {side}");
        }
    }
    // Bit 16 moves into the low word, and the guard byte into the high one.
    let init = [("a0", 0x0100030000), ("a1", 0), ("r1", 0xffff), ("ecfg", 0x20)];
    let m = Machine::new(&[on_side(0, pair_store(SUB2, 1, 0, 1)), NOP, NOP], &init, &[]).run(3);
    assert_eq!((m.word(0xffff), m.word(0)), (0x8000, 0x8001));
}

#[test]
fn a_pair_sees_each_producer_at_its_own_distance() {
    // A stored pair is old for one issue, its step is not.
    let init = [("a0", 0x50006), ("a1", 0x10001), ("r1", 0x300), ("rn1", 2), ("r2", 0x300)];
    let words = [(0x300, 0x11), (0x301, 0x12), (0x302, 0x21), (0x303, 0x22), (0x801, 0x302)];
    for (distance, seen) in [(1, 0x120011), (2, 0x60007)] {
        let mut code = [[pair_store(ADD2, 9, 0, 1), NOP[1]], NOP, NOP];
        code[distance] = [NOP[0], pair_last(ADD2, 4, 3, 2)];
        let m = Machine::new(&code, &init, &words).run(3);
        assert_eq!((m.get("a4"), m.get("r1")), (seen, 0x302), "+{distance}");
    }
    let code = [[pair_first(ADD2, 3, 9, 5), NOP[1]], [pair_first(ADD2, 4, 9, 5), NOP[1]]];
    let m = Machine::new(&code, &init, &words).run(2);
    assert_eq!((m.get("a3"), m.get("a4"), m.get("r1")), (0x120011, 0x220021, 0x304));
    // pop(r1) arrives after two issues.
    for (distance, seen) in [(1, 0x120011), (2, 0x120011), (3, 0x220021)] {
        let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP];
        code[distance][0] = pair_first(ADD2, 4, 1, 5);
        let mut init = init.to_vec();
        init.push(("sp", 0x800));
        let m = Machine::new(&code, &init, &words).run(4);
        assert_eq!(m.get("a4"), seen, "+{distance}");
    }
    // r0 = a0l reads one stage earlier than the next pair does.
    for (distance, copied) in [(1, 6), (2, 7)] {
        let mut code = [[pair_accs(ADD2, 0, 0, 1), NOP[1]], [pair_accs(ADD2, 4, 0, 1), NOP[1]], NOP, NOP];
        code[distance][1] = 0x313400;
        let m = Machine::new(&code, &init, &[]).run(4);
        assert_eq!((m.get("a4"), m.get("r0")), (0x70008, copied), "+{distance}");
    }
}

#[test]
fn a_stored_pair_ages_across_a_jump() {
    let init = [("a0", 0x50006), ("a1", 0x10001), ("r1", 0x300)];
    for (slots, seen) in [(3, 0x120011), (2, 0x60007), (1, 0x60007)] {
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = [pair_store(ADD2, 1, 0, 1), NOP[1]];
        code[5][0] = pair_first(ADD2, 4, 1, 5);
        let m = Machine::new(&code, &init, &[(0x300, 0x11), (0x301, 0x12)]).run(2);
        assert_eq!(m.get("a4"), seen, "{slots} slots");
    }
}

#[test]
fn a_false_condition_stops_a_pair_but_ex_not_its_step() {
    for side in 0..2 {
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            let init = [
                ("gateHistory", early << (6 + side)), ("est", current << (12 + side)), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ("a0", 0x7fff0001), ("a1", 0x10002), ("r1", 0x300), ("rn1", 4), ("ecfg", 0x10), ("fftv", 3),
            ];
            let words = [(0x300, 0x11), (0x301, 0x12)];
            let (step, written) = (0x300 + 4 * early, early & current == 1);
            let m = Machine::new(&[on_side(side, pair_first(ADD2, 0, 9, 1) | 1)], &init, &words).run(1);
            assert_eq!((m.get("a0"), m.get("r1")), (if written { 0x130013 } else { 0x7fff0001 }, step));
            let m = Machine::new(&[on_side(side, pair_store(ADD2, 9, 0, 1) | 1), NOP, NOP], &init, &words).run(3);
            assert_eq!((m.word(0x300), m.word(0x301)), if written { (3, 0x8000) } else { (0x11, 0x12) });
            assert_eq!((m.get("r1"), m.get("est") & 0x4fff), (step, if written { 0x4000 } else { 0 }));
        }
    }
}

#[test]
fn pairs_without_an_established_result_do_not_execute() {
    let sum = pair_accs(ADD2, 0, 0, 1);
    let mut pairs = vec![
        // A condition on either of two writes to one accumulator.
        [sum | 1, pair_accs(SUB2, 0, 0, 1)],
        [sum, pair_accs(SUB2, 0, 0, 1) | 1],
        [sum | 1, 0x31a840], // a0l = a0l
        // Two longs of one bank, and a third stored word.
        [pair_first(ADD2, 0, 1, 1), pair_last(ADD2, 2, 1, 2)],
        [pair_store(ADD2, 1, 0, 1), pair_first(ADD2, 0, 2, 1)],
        [pair_store(ADD2, 1, 0, 1), pair_store(ADD2, 5, 0, 1)],
        [pair_store(ADD2, 1, 0, 1), 0x3150a0], // *r5 = a0l
    ];
    for word in [
        pair_accs(ADD2, 6, 0, 1), pair_accs(ADD2, 0, 7, 1), pair_accs(SUB2, 0, 0, 6),
        pair_first(ADD2, 6, 1, 0), pair_first(SUB2, 0, 1, 7), pair_last(ADD2, 7, 0, 1), pair_last(ADD2, 0, 6, 1),
        pair_store(ADD2, 1, 6, 0), pair_store(ADD2, 1, 0, 7),
        sum | 0x400,  // neither a long nor an accumulator
        sum | 0x4000, // two operations without a name
        sum | 0x6000,
    ] {
        pairs.extend([on_side(0, word), on_side(1, word)]);
    }
    for pair in pairs {
        let result = Machine::new(&[pair, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{pair:x?}: {result:?}");
    }
}

/// A full add2 (0) or sub2 (1). Each operand is `LONG` with a mode or `ACC`.
fn full_pair(op: u32, dst: u32, first: u32, second: u32, low: u32) -> [u32; 2] {
    let [dst, first, second] = [dst, first, second].map(|code| code - LONG);
    [0x800000 | (second & 63) << 16 | low, 0xc40000 | op << 15 | dst << 8 | first << 1 | second >> 6]
}

#[test]
fn a_full_pair_of_halves_agrees_with_the_narrow_one() {
    for (op, first, second, value) in [
        (0, 0x018000ffff, 0x0080000002, 0x0200000001),
        (1, 0x0080000002, 0x018000ffff, 0xff00000003),
        (0, 0x007fffffff, 0x0000010001, 0x0080000000),
        (1, 0x0000000000, 0x0000000001, 0x000000ffff),
        (0, 0x7fffff0000, 0x0000010000, 0x8000000000),
    ] {
        for (ecfg, est) in [(0, 0), (0x3f, 0x4fff)] {
            let init = [("a1", first), ("a2", second), ("a5", 5), ("ecfg", ecfg), ("est", est), ("ccfg1", 0x2000), ("ccfg2", 0x2000)];
            let full = full_pair(op, ACC + 5, ACC + 1, ACC + 2, 0);
            for issue in [full, [pair_accs(ADD2 | op << 13, 5, 1, 2), NOP[1]]] {
                let m = Machine::new(&[issue], &init, &[]).run(1);
                assert_eq!((m.get("a5"), m.get("est")), (value, est), "{issue:x?} {first:x} {second:x}");
            }
            // The destination can be a source, and the condition 11 always holds.
            let mut again = full_pair(op, ACC + 2, ACC + 1, ACC + 2, 0);
            again[0] |= 0xc00000;
            let m = Machine::new(&[again], &init, &[]).run(1);
            assert_eq!((m.get("a2"), m.get("est")), (value, est));
        }
    }
}

#[test]
fn a_full_pair_reads_two_longs_and_steps_behind_them() {
    let init = [("a0", 0x50006), ("a1", 0x10002), ("r1", 0x300), ("r3", 0x300), ("r4", 0x8400), ("rn4", 3), ("r5", 0x8411), ("r6", 0xffff)];
    let words = [(0x300, 1), (0x301, 0x8000), (0x303, 7), (0x304, 9), (0x8400, 2), (0x8401, 3), (0x83fb, 4), (0x83fc, 5), (0xffff, 6), (0, 0x10)];
    for (issue, value, steps) in [
        (full_pair(1, ACC + 2, LONG + INCREMENT + 1, LONG + STEP_INDEX + 4, 0), 0xff7ffdffff, (0x302, 0x8403)),
        (full_pair(1, ACC + 2, LONG + STEP_INDEX + 4, LONG + DECREMENT + 1, 0), 0x0080030001, (0x2fe, 0x8403)),
        // The first displacement is the low byte.
        (full_pair(0, ACC + 2, LONG + DISPLACED + 1, LONG + DISPLACED + 4, 0xfb03), 0x000e000b, (0x300, 0x8400)),
        (full_pair(0, ACC + 2, LONG + DISPLACED + 4, LONG + STEP_BY + 1, 0x03fb), 0xff80050005, (0x303, 0x8400)),
        (full_pair(0, ACC + 2, LONG + PLAIN + 6, ACC + 1, 0), 0x00110008, (0x300, 0x8400)),
        (full_pair(1, ACC + 2, ACC + 1, LONG + FIXED, 0xffff), 0xfffff1fffc, (0x300, 0x8400)),
    ] {
        let m = Machine::new(&[issue], &init, &words).run(1);
        assert_eq!((m.get("a2"), m.get("est")), (value, 0), "{issue:x?}");
        assert_eq!((m.get("r1"), m.get("r4")), steps, "{issue:x?}");
    }
    // *(long*)r4++ = add2(a0,a1) and *(long*)(r5+=-0x11) = add2(*(long*)r3++,a0)
    let store = full_pair(0, LONG + INCREMENT + 4, ACC, ACC + 1, 0);
    assert_eq!(store, [0x890000, 0xc41491]);
    let m = Machine::new(&[store, NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x8400), m.word(0x8401), m.get("r4")), (8, 6, 0x8402));
    let both = full_pair(0, LONG + STEP_BY + 5, LONG + INCREMENT + 3, ACC, 0xef);
    assert_eq!(both, [0x8800ef, 0xc43527]);
    let m = Machine::new(&[both, NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x8411), m.word(0x8412)), (7, 0x8005));
    assert_eq!((m.get("r3"), m.get("r5")), (0x302, 0x8400));
    let fixed = full_pair(1, LONG + FIXED, ACC, LONG + PLAIN + 3, 0xffff);
    let m = Machine::new(&[fixed, NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0xffff), m.word(0)), (5, 0x8005));
}

#[test]
fn a_full_stored_pair_is_only_scaled_and_watched() {
    for (ecfg, low, high, flags) in [
        (0, 3, 0x8000, 0), (0x0c, 3, 0x8000, 0), (0x20, 1, 0x4000, 0), (0x2c, 1, 0x4000, 0),
        (0x10, 3, 0x8000, 0x4000), (0x30, 1, 0x4000, 0x4000),
    ] {
        let init = [("a0", 0x7fff0001), ("r1", 0x300), ("r4", 0x8400), ("ecfg", ecfg), ("fftv", 3)];
        let issue = full_pair(0, LONG + PLAIN + 4, LONG + PLAIN + 1, ACC, 0);
        let m = Machine::new(&[issue, NOP, NOP], &init, &[(0x300, 2), (0x301, 1)]).run(3);
        assert_eq!((m.word(0x8400), m.word(0x8401), m.get("est")), (low, high, flags), "{ecfg:x}");
    }
}

#[test]
fn a_full_pair_sees_each_producer_at_its_own_distance() {
    let init = [("a0", 0x50006), ("a1", 0x10001), ("r1", 0x300), ("r2", 0x300), ("sp", 0x800)];
    let words = [(0x300, 0x11), (0x301, 0x12), (0x302, 0x21), (0x303, 0x22), (0x801, 0x302)];
    let store = full_pair(0, LONG + INCREMENT + 1, ACC, ACC + 1, 0);
    let load = |pointer| full_pair(0, ACC + 4, LONG + PLAIN + pointer, ACC + 3, 0);
    for (distance, seen) in [(1, 0x120011), (2, 0x60007)] {
        let mut code = [store, NOP, NOP];
        code[distance] = load(2);
        let m = Machine::new(&code, &init, &words).run(3);
        assert_eq!((m.get("a4"), m.get("r1")), (seen, 0x302), "+{distance}");
        // The step itself is there for the next issue.
        code[distance] = load(1);
        assert_eq!(Machine::new(&code, &init, &words).run(3).get("a4"), 0x220021, "+{distance}");
    }
    // pop(r1) arrives after two issues.
    for (distance, seen) in [(1, 0x120011), (2, 0x120011), (3, 0x220021)] {
        let mut code = [[0x302602, NOP[1]], NOP, NOP, NOP];
        code[distance] = load(1);
        assert_eq!(Machine::new(&code, &init, &words).run(4).get("a4"), seen, "+{distance}");
    }
    // r0 = a0l does not see a sum of the issue before it.
    for (distance, copied) in [(1, 6), (2, 7)] {
        let mut code = [full_pair(0, ACC, ACC, ACC + 1, 0), NOP, NOP, NOP];
        code[distance] = [0x313400, NOP[1]];
        assert_eq!(Machine::new(&code, &init, &[]).run(4).get("r0"), copied, "+{distance}");
    }
    // The store ages in the slots and the empty clocks of a jump.
    let still = full_pair(0, LONG + PLAIN + 1, ACC, ACC + 1, 0);
    for (slots, seen) in [(3, 0x120011), (2, 0x60007), (1, 0x60007)] {
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = still;
        code[5] = load(2);
        assert_eq!(Machine::new(&code, &init, &words).run(2).get("a4"), seen, "{slots} slots");
    }
}

#[test]
fn a_false_condition_stops_a_full_pair_but_ex_not_its_steps() {
    for channel in 0..2 {
        for (early, current) in [(0, 1), (1, 0), (1, 1)] {
            let init = [
                ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel)), ("ccfg1", 0x2000), ("ccfg2", 0x2000),
                ("a0", 0x7fff0001), ("r1", 0x300), ("r4", 0x8400), ("ecfg", 0x10), ("fftv", 3),
            ];
            let words = [(0x300, 2), (0x301, 1), (0x8400, 0x11), (0x8401, 0x12)];
            let written = early & current == 1;
            let steps = (0x300 + 2 * early, 0x8400 + 2 * early);
            let gate = |[lo, hi]: [u32; 2]| [lo & 0x3fffff | (channel as u32) << 22, hi];
            let store = gate(full_pair(0, LONG + INCREMENT + 4, LONG + INCREMENT + 1, ACC, 0));
            let m = Machine::new(&[store, NOP, NOP], &init, &words).run(3);
            assert_eq!((m.word(0x8400), m.word(0x8401)), if written { (3, 0x8000) } else { (0x11, 0x12) });
            assert_eq!(((m.get("r1"), m.get("r4")), m.get("est") & 0x4fff), (steps, if written { 0x4000 } else { 0 }));
            let load = gate(full_pair(1, ACC, LONG + INCREMENT + 4, LONG + INCREMENT + 1, 0));
            let m = Machine::new(&[load], &init, &words).run(1);
            assert_eq!((m.get("a0"), (m.get("r1"), m.get("r4"))), (if written { 0x11000f } else { 0x7fff0001 }, steps));
        }
    }
}

#[test]
fn full_pairs_without_an_established_result_do_not_execute() {
    let mut issues = vec![
        // Two operations without a name.
        full_pair(2, ACC, ACC, ACC + 1, 0),
        full_pair(3, ACC, ACC, ACC + 1, 0),
        // Two longs of one bank, the second one through the same pointer.
        full_pair(0, ACC, LONG + PLAIN + 1, LONG + PLAIN + 2, 0),
        full_pair(0, LONG + INCREMENT + 1, LONG + PLAIN + 1, ACC, 0),
        full_pair(0, LONG + PLAIN + 4, LONG + PLAIN + 1, LONG + PLAIN + 5, 0),
        // The sixteen bits hold one address or two displacements.
        full_pair(0, LONG + FIXED, LONG + DISPLACED + 1, ACC, 0x300),
        full_pair(0, ACC, LONG + FIXED, LONG + FIXED, 0x300),
        full_pair(0, LONG + FIXED, LONG + PLAIN + 1, LONG + PLAIN + 4, 0x300),
    ];
    // gb0, rmw1, rmw2, the empty accumulators, a constant, a0l, r0, rl0, sp and ff12.
    for code in [0x80, 0x86, 0x87, 0x8e, 0x8f, 0x90, 0xa0, 0xb0, 0xbb, 0xbe] {
        issues.extend([full_pair(0, code, ACC, ACC + 1, 0), full_pair(0, ACC, code, ACC + 1, 0), full_pair(1, ACC, ACC + 1, code, 0)]);
    }
    for issue in issues {
        let mut conditional = issue;
        conditional[0] &= !0x800000;
        for issue in [issue, conditional] {
            let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
        }
    }
    // Four words fit into two zones, but not into one.
    let issue = full_pair(0, ACC, LONG + PLAIN + 1, LONG + PLAIN + 4, 0);
    for (pointer, fits) in [(0x8400, true), (0x400, false)] {
        let mut m = Machine::new(&[issue], &[("r1", 0x300), ("r4", pointer), ("a0", 5)], &[(0x300, 1), (pointer, 2)]);
        m.enter(0).unwrap();
        assert_eq!(m.cpu.execute_instruction().is_ok(), fits);
        assert_eq!(m.get("a0"), if fits { 3 } else { 5 });
    }
}

#[test]
fn astatus_moves_between_data_and_its_two_bits() {
    let data = [(0x400, 0xfffd), (0x500, 9)];
    let load = full(MOVE, 0xb9, INCREMENT, 0);
    let store = full(MOVE, FIXED, 0xb9, 0x500);
    // The next issue stores the new bits. A store halves them like any register.
    for (ecfg, word) in [(0, 1), (0x20, 0)] {
        let init = [("astatus", 3), ("r0", 0x400), ("ecfg", ecfg), ("est", 0x104)];
        let m = Machine::new(&[load, store, NOP, NOP], &init, &data).run(4);
        assert_eq!((m.get("astatus"), m.word(0x500), m.get("r0"), m.get("est")), (1, word, 0x401, 0x104), "{ecfg:x}");
    }
    // A load asks for its condition in D1 only, a store in EX too.
    for channel in 0..2 {
        for early in [0, 1u64] {
            for current in [0, 1u64] {
                let init = [
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("est", current << (12 + channel)),
                    ("gateHistory", early << (6 + channel)), ("astatus", 3), ("r0", 0x400), ("ecfg", 0),
                ];
                let m = Machine::new(&[gated(load, channel), NOP, NOP], &init, &data).run(3);
                assert_eq!((m.get("astatus"), m.get("r0")), if early == 1 { (1, 0x401) } else { (3, 0x400) });
                let m = Machine::new(&[gated(store, channel), NOP, NOP], &init, &data).run(3);
                assert_eq!(m.word(0x500), if early & current == 1 { 3 } else { 9 });
            }
        }
    }
}

const UPDATE_SR1: u32 = 0x2bd400;
/// `*r2 = a0l`, which sets FFTS for a large word if FFTC is on.
const WATCHED: u32 = 0x315040;

/// Both conditions are static, so `est` keeps its CE bits.
fn sr1_state(est: u64, ecfg: u64) -> Vec<(&'static str, u64)> {
    vec![("est", est), ("ecfg", ecfg), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("fftv", 3), ("a0l", 0x4000), ("r2", 0x300)]
}

#[test]
fn update_sr1_moves_one_bit_and_keeps_the_others() {
    for ecfg in [0, 0x1f, 0x20, 0x3f] {
        for est in [0, 0x3fff, 0x4000, 0x7fff] {
            let scaled = ecfg & 0x1f | est >> 9 & 0x20;
            for issue in [[UPDATE_SR1, NOP[1]], [NOP[0], UPDATE_SR1], [0x800000 | UPDATE_SR1, NOP[1]]] {
                let m = Machine::new(&[issue], &sr1_state(est, ecfg), &[]).run(1);
                assert_eq!((m.get("ecfg"), m.get("est")), (scaled, est & 0x3fff), "{issue:x?} {est:x} {ecfg:x}");
            }
        }
    }
    // update_sr1 || max(a2,a1), then the same with the sides exchanged.
    for (issue, flags) in [([UPDATE_SR1, 0x238fa2], 0x400), ([0x238fa2, UPDATE_SR1], 0x10)] {
        let mut init = sr1_state(0x4000, 0);
        init.extend([("a1", 5), ("a2", 9)]);
        let m = Machine::new(&[issue], &init, &[]).run(1);
        assert_eq!((m.get("ecfg"), m.get("est"), m.get("a2")), (0x20, flags, 9), "{issue:x?}");
    }
    // The condition of the partner and a push read their own old bits.
    let mut init = sr1_state(0x5000, 0);
    init.push(("sp", 0x800));
    let m = Machine::new(&[[UPDATE_SR1, 0x302742], NOP, NOP], &init, &[]).run(3); // push(est)
    assert_eq!((m.word(0x800), m.get("est"), m.get("ecfg")), (0x5000, 0x1000, 0x20));
}

#[test]
fn update_sr1_sees_a_large_store_after_two_issues() {
    for (distance, scaled) in [(1, 0x10), (2, 0x30), (3, 0x30)] {
        for side in 0..2 {
            let mut code = vec![NOP; distance + 1];
            code[0] = on_side(side, WATCHED);
            code[distance] = on_side(1 - side, UPDATE_SR1);
            let m = Machine::new(&code, &sr1_state(0, 0x10), &[]).run(distance + 1);
            // At distance one the bit is lost: it is cleared, but not copied.
            assert_eq!((m.get("ecfg"), m.get("est")), (scaled, 0), "+{distance}");
        }
    }
    // Two serial words are two issues.
    let m = Machine::new(&[[0x800000 | WATCHED, UPDATE_SR1]], &sr1_state(0, 0x10), &[]).run(2);
    assert_eq!((m.get("ecfg"), m.get("est")), (0x10, 0));
    // Two in a row both copy the old bit.
    let update = [UPDATE_SR1, NOP[1]];
    for (code, scaled) in [(vec![update, update], 0x20), (vec![update, NOP, update], 0)] {
        let count = code.len();
        let m = Machine::new(&code, &sr1_state(0x4000, 0), &[]).run(count);
        assert_eq!((m.get("ecfg"), m.get("est")), (scaled, 0), "{count}");
    }
    // The next store obeys SR1, the one before it does not.
    for (code, stored) in [([update, on_side(0, WATCHED), NOP, NOP], 0x2000), ([on_side(0, WATCHED), update, NOP, NOP], 0x4000)] {
        let m = Machine::new(&code, &sr1_state(0x4000, 0), &[]).run(4);
        assert_eq!((m.word(0x300), m.get("ecfg")), (stored, 0x20));
    }
}

#[test]
fn update_sr1_counts_the_empty_clocks_of_a_jump() {
    for (slots, scaled) in [(3, 0x10), (2, 0x30), (1, 0x30)] {
        // goto 10 with the store in its last slot.
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize][0] = WATCHED;
        code[5][0] = UPDATE_SR1;
        let m = Machine::new(&code, &sr1_state(0, 0x10), &[]).run(2);
        assert_eq!((m.get("ecfg"), m.get("est")), (scaled, 0), "{slots} slots");
        // update_sr1 works in a slot, too.
        code[slots as usize][0] = UPDATE_SR1;
        code[5] = NOP;
        let m = Machine::new(&code, &sr1_state(0x4000, 0), &[]).run(1);
        assert_eq!((m.get("ecfg"), m.get("est")), (0x20, 0), "{slots} slots");
    }
}

#[test]
fn a_mode_bit_beside_update_sr1_sets_sr1() {
    let bit = |op: u32, n: u32| op | n << 1;
    let [clear, set, change] = [0x30c600, 0x30d600, 0x30e600];
    for (word, ecfg) in [(bit(set, 1), 0x0b), (bit(clear, 0), 0x08), (bit(change, 3), 0x01), (bit(change, 2), 0x0d), (bit(set, 5), 0x29)] {
        for est in [0, 0x4000] {
            for pair in [[UPDATE_SR1, word], [word, UPDATE_SR1]] {
                let m = Machine::new(&[pair], &sr1_state(est, 9), &[]).run(1);
                assert_eq!((m.get("ecfg"), m.get("est")), (ecfg | 0x20, 0), "{pair:x?} {est:x}");
            }
            // One issue apart FFTS decides.
            let m = Machine::new(&[[word, NOP[1]], [UPDATE_SR1, NOP[1]]], &sr1_state(est, 9), &[]).run(2);
            assert_eq!(m.get("ecfg"), ecfg & 0x1f | est >> 9);
        }
    }
}

#[test]
fn an_exchange_beside_update_sr1_leaves_ffts_set() {
    let swap = BANK_NEAR | BANK_ACC;
    for (old, other) in [(0x1005, 0x2041), (0x1005, 0x6041), (0x5005, 0x2041), (0x5005, 0x6041)] {
        let mut init = sr1_state(old, 1);
        init.extend([("ests", other), ("a2", 0), ("a2s", 0), ("a3", 0), ("a3s", 0)]);
        let run = |code: &[[u32; 2]]| {
            let m = Machine::new(code, &init, &[]).run(code.len());
            (m.get("est"), m.get("ests"), m.get("ecfg"))
        };
        let scaled = |est: u64| 1 | est >> 9 & 0x20;
        for pair in [[UPDATE_SR1, swap], [swap, UPDATE_SR1]] {
            assert_eq!(run(&[pair]), (other | 0x4000, old, scaled(old)), "{pair:x?} {old:x} {other:x}");
        }
        let [update, swap] = [[UPDATE_SR1, NOP[1]], [swap, NOP[1]]];
        assert_eq!(run(&[update, swap]), (other, old & 0x3fff, scaled(old)));
        // Directly behind the exchange the bit still comes from the first bank.
        assert_eq!(run(&[swap, update]), (other & 0x3fff, old, scaled(old)));
        assert_eq!(run(&[swap, NOP, update]), (other & 0x3fff, old, scaled(other)));
    }
}

#[test]
fn update_sr1_refuses_what_has_no_known_order() {
    let mut issues = vec![[UPDATE_SR1; 2]];
    for word in [
        WATCHED,
        long_store(0, 0, 1),
        in_place(ADD, 16, PLAIN),
        pair_store(ADD2, 1, 0, 1),
        0x302740, // push(ecfg)
        0x302640, // pop(ecfg)
        0x302642, // pop(est)
        0x30f600, // testbit(ecfg,0)
        0x30c60a, // clearbit(ecfg,5)
        0x30e60a, // changebit(ecfg,5)
        0x30d605, // ifexe(..) setbit(ecfg,2)
    ] {
        issues.extend([[UPDATE_SR1, word], [word, UPDATE_SR1]]);
    }
    // ifexe does not stand here, and the other bits are reserved.
    for bit in 0..10 {
        issues.extend([on_side(0, UPDATE_SR1 | 1 << bit), on_side(1, UPDATE_SR1 | 1 << bit)]);
    }
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

// The 24-bit addresses of IO. How soon a device answers is not measured:
// these tests pin the order of the documented stages, as for EXT.

/// `place = (io)at`
fn from_io(place: u32, at: u32) -> [u32; 2] {
    [0x800000 | at & 0x3fffff, 0xc64400 | place << 2 | at >> 22]
}

/// `(io)at = value`
fn to_io(at: u32, value: u32) -> [u32; 2] {
    [0x800000 | at & 0x3fffff, 0xc68000 | value << 2 | at >> 22]
}

/// Runs `count` issues with some words of IO and EXT set, and gives both spaces.
fn run_outside(
    issues: &[[u32; 2]], registers: &[(&str, u64)], words: &[(u64, u64)], io: &[(u64, u64)], ports: &[(u64, u64)], count: usize,
) -> (Machine, Rc<AddrSpace>, Rc<AddrSpace>) {
    let sleigh = Machine::program(issues);
    let space = Rc::clone(sleigh.base().manager_rc().get_space_by_name("IO").unwrap());
    let ext = port_space(&sleigh);
    let m = Machine::for_program(&sleigh, registers, words);
    for &(at, value) in io {
        m.state.borrow_mut().set_value(&space, at * 3, 2, value).unwrap();
    }
    for &(at, value) in ports {
        m.state.borrow_mut().set_value(&ext, at * 2, 2, value).unwrap();
    }
    (m.run(count), space, ext)
}

fn io_value(m: &Machine, space: &Rc<AddrSpace>, at: u64) -> u64 {
    m.state.borrow().get_value(space, at * 3, 2).unwrap()
}

#[test]
fn io_words_name_all_24_bits_of_an_address() {
    struct Text(String);
    impl kuna_sleigh::translate::AssemblyEmit for Text {
        fn dump(&mut self, _: &Address, name: &str, body: &str) {
            self.0 = format!("{name}{body}");
        }
    }
    for (word, bytes, want) in [
        (from_io(LOW, 0x64026c), [0xa4026c, 0xc64641], "a0l=(io)0x64026c"),
        (from_io(HIGH, 0x64026c), [0xa4026c, 0xc64661], "a0h=(io)0x64026c"),
        (to_io(0x404702, LOW + 2), [0x804702, 0xc68249], "(io)0x404702=a2l"),
        (from_io(STEP_INDEX + 4, 0x8700cf), [0x8700cf, 0xc64432], "*(r4+=rn4)=(io)0x8700cf"),
        (to_io(0xffffff, INDEXED + 1), [0xbfffff, 0xc680a7], "(io)0xffffff=*(r1+rn1)"),
        (to_io(0, RN + 7), [0x800000, 0xc682bc], "(io)0x0=rn7"),
        // The same place with a literal, two bits lower in the second word.
        ([0x80026c, 0xc64240], [0x80026c, 0xc64240], "a0l=0x26c"),
    ] {
        assert_eq!(word, bytes, "{want}");
        let sleigh = Machine::program(&[word]);
        let code = Rc::clone(sleigh.base().manager_rc().get_space_by_name("CODE").unwrap());
        let mut text = Text(String::new());
        assert_eq!(sleigh.print_assembly(&mut text, &Address::new(code, 0)).unwrap(), 6);
        assert_eq!(text.0.replace(' ', ""), want);
    }
}

#[test]
fn a_word_of_io_reaches_each_destination_like_one_of_ext() {
    let io = [(0x64026c, 0x8001), (0xffffff, 0), (0x26c, 0x1111)];
    for (place, at, a2, flags) in [
        (LOW + 2, 0x64026c, 0x55_6677_8001, 0x10),
        (HIGH + 2, 0x64026c, 0x55_8001_8899, 0x10),
        (LOW + 2, 0xffffff, 0x55_6677_0000, 8),
        (LOW + 2, 0x26c, 0x55_6677_1111, 0),
    ] {
        let init = [("a2", 0x55_6677_8899), ("est", 0xfff)];
        let (m, ..) = run_outside(&[from_io(place, at)], &init, &[(0x26c, 7)], &io, &[(0x6c, 8)], 1);
        assert_eq!((m.get("a2"), m.get("est")), (a2, 0xfc4 | flags), "{place:x} {at:x}");
    }
    // The literal that differs in two bits reads nothing.
    let (m, ..) = run_outside(&[[0x80026c, 0xc64240]], &[], &[], &io, &[], 1);
    assert_eq!(m.get("a0l"), 0x26c);
    for place in [R + 1, RN + 1] {
        let copy = |to| full(MOVE, to, place, 0);
        let init = [("r1", 9), ("rn1", 9), ("est", 0x3f)];
        let (m, ..) = run_outside(&[from_io(place, 0x64026c), copy(LOW + 3), copy(LOW + 4), copy(LOW + 5)], &init, &[], &io, &[], 4);
        assert_eq!(["a3l", "a4l", "a5l"].map(|name| m.get(name)), [9, 9, 0x8001], "{place:x}");
    }
    // No scaler on the way to DATA, and the word arrives like a store.
    for (mode, at, next) in [(PLAIN, 0x100, 0x100), (STEP_INDEX, 0x100, 0x103), (INCREMENT, 0x100, 0x101), (DECREMENT, 0x100, 0xff), (INDEXED, 0x103, 0x100)] {
        let init = [("r1", 0x100), ("rn1", 3), ("ecfg", 0x30), ("fftv", 0)];
        for (count, word) in [(2, 5), (3, 0x8001)] {
            let (m, ..) = run_outside(&[from_io(mode + 1, 0x64026c), NOP, NOP], &init, &[(at, 5)], &io, &[], count);
            assert_eq!((m.word(at), m.get("r1"), m.get("est")), (word, next, 0), "{mode:x}");
        }
    }
}

#[test]
fn a_word_goes_to_io_and_to_no_other_space() {
    let init = [("a3", 0x12_3456_789a), ("r1", 0x100), ("rn1", 3), ("r6", 0x4321), ("rn7", 0x8765), ("ecfg", 0x3c), ("est", 0x3f)];
    let words = [(0x100, 3), (0x103, 5), (0x46, 0x46)];
    for (value, expected, next) in [
        (LOW + 3, 0x789a, 0x100), (HIGH + 3, 0x3456, 0x100), (R + 6, 0x4321, 0x100), (RN + 7, 0x8765, 0x100),
        (PLAIN + 1, 3, 0x100), (STEP_INDEX + 1, 3, 0x103), (INCREMENT + 1, 3, 0x101), (DECREMENT + 1, 3, 0xff), (INDEXED + 1, 5, 0x100),
    ] {
        // One address in every space, the same with a high bit set, and the last one.
        for at in [0x46, 0x800046, 0x400046, 0xffffff] {
            let issues = [to_io(at, value), NOP, NOP, NOP];
            let other = u64::from(at) ^ 0x800000;
            for (count, seen) in [(3, 9), (4, expected)] {
                let (m, io, ext) = run_outside(&issues, &init, &words, &[(at.into(), 9), (other, 0x77)], &[(0x46, 0x88)], count);
                assert_eq!((io_value(&m, &io, at.into()), io_value(&m, &io, other)), (seen, 0x77), "{value:x} {at:x} {count}");
                assert_eq!((m.word(0x46), port_value(&m, &ext, 0x46)), (0x46, 0x88));
                assert_eq!((m.get("r1"), m.get("est")), (next, 0x3f));
            }
        }
    }
}

#[test]
fn io_and_ext_writes_keep_their_order_and_their_space() {
    // Two reads behind a write still come before it, also when writes to both
    // spaces follow each other.
    let (at, port) = (0x640047, 0x47);
    let write = |io: bool, value| if io { to_io(at, value) } else { to_port(port, value, 0) };
    let read = |io: bool, half| if io { from_io(half, at) } else { from_port(half, port, 0) };
    let init = [("a4l", 1), ("a5l", 2)];
    for first in [false, true] {
        for second in [false, true] {
            for seen in [false, true] {
                let issues = [write(first, LOW + 4), write(second, LOW + 5), read(seen, LOW), read(seen, LOW + 1), read(seen, LOW + 2), read(seen, LOW + 3)];
                let (m, ..) = run_outside(&issues, &init, &[], &[(at.into(), 9)], &[(port.into(), 9)], 6);
                let mut writes = Vec::new();
                if first == seen { writes.push((0, 1)); }
                if second == seen { writes.push((1, 2)); }
                let expected = [2, 3, 4, 5].map(|clock| port_at(&writes, clock, 9));
                assert_eq!(["a0l", "a1l", "a2l", "a3l"].map(|name| m.get(name)), expected, "{first} {second} {seen}");
            }
        }
    }
}

#[test]
fn io_writes_age_across_a_jump_a_call_and_a_return() {
    let at = 0x640047;
    let reads = [from_io(LOW, at), from_io(LOW + 1, at), from_io(LOW + 2, at)];
    let names = ["a0l", "a1l", "a2l"];
    for slots in 0..=3 {
        for slot in 0..=slots {
            // A jump at clock 0 to clock 4. Slot 0 is the issue before it.
            let mut code = [NOP; 9];
            code[1] = [0x2b0040 | slots << 1, NOP[1]];
            code[5..8].copy_from_slice(&reads);
            code[if slot == 0 { 0 } else { slot as usize + 1 }] = to_io(at, LOW + 5);
            let (m, ..) = run_outside(&code, &[("a5l", 7)], &[], &[(at.into(), 9)], &[], 5);
            let clock = if slot == 0 { -1 } else { slot as i32 };
            assert_eq!(names.map(|name| m.get(name)), [4, 5, 6].map(|now| port_at(&[(clock, 7)], now, 9)), "{slots} {slot}");
        }
    }
    // call {3} with the write in its last slot, then a return with one in slot 5.
    let mut code = vec![NOP; 20];
    code[0] = [0x800000 | 20, 0xcf8200 | 3 << 11];
    code[3] = to_io(at, LOW + 5);
    code[4..7].copy_from_slice(&reads);
    code[10..13].copy_from_slice(&[from_io(HIGH, at), from_io(HIGH + 1, at), from_io(HIGH + 2, at)]);
    code[13] = [0x2bd800 | 5 << 1, NOP[1]];
    code[18] = to_io(at, LOW + 4);
    let (m, ..) = run_outside(&code, &[("sp", 0x200), ("a5l", 7), ("a4l", 8)], &[], &[(at.into(), 9)], &[], 8);
    let call = [4, 5, 6].map(|clock| port_at(&[(3, 7)], clock, 9));
    assert_eq!(["a0h", "a1h", "a2h"].map(|name| m.get(name)), call);
    assert_eq!(names.map(|name| m.get(name)), [7, 7, 8]);
}

#[test]
fn a_false_condition_stops_an_io_move_like_an_ext_move() {
    for channel in 0..2 {
        for (early, current) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let run = |word| {
                let init = [
                    ("gateHistory", early << (6 + channel)), ("est", current << (12 + channel) | 8),
                    ("ccfg1", 0x2000), ("ccfg2", 0x2000), ("r1", 0x100), ("r2", 0x55), ("a0l", 0x66),
                ];
                run_outside(&[gated(word, channel), NOP, NOP, NOP], &init, &[(0x100, 0x77)], &[(0x640003, 0x9abc)], &[], 4)
            };
            let both = early & current != 0;
            let about = format!("{channel} {early} {current}");
            let (m, ..) = run(from_io(LOW, 0x640003));
            assert_eq!((m.get("a0l"), m.get("est") & 0x3f), if both { (0x9abc, 0x10) } else { (0x66, 8) }, "{about}");
            let (m, ..) = run(from_io(R + 2, 0x640003));
            assert_eq!(m.get("r2"), if early != 0 { 0x9abc } else { 0x55 }, "{about}");
            let (m, ..) = run(from_io(INCREMENT + 1, 0x640003));
            assert_eq!((m.get("r1"), m.word(0x100)), (0x100 + early, if both { 0x9abc } else { 0x77 }), "{about}");
            let (m, io, _) = run(to_io(0x640003, INCREMENT + 1));
            assert_eq!((m.get("r1"), io_value(&m, &io, 0x640003)), (0x100 + early, if both { 0x77 } else { 0x9abc }), "{about}");
        }
    }
}

#[test]
fn an_io_move_with_an_unknown_operand_is_refused() {
    let mut words = Vec::new();
    // Displacements and direct addresses, longs, a0, a guard, ff1, rl0, rf0, minmax and est.
    for operand in [DISPLACED, STEP_BY, FIXED, LONG, LONG + INCREMENT, ACC, 0x80, LOW + 6, HIGH + 6, 0xb0, 0xb8, 0xba, 0xc1] {
        words.extend([from_io(operand, 0x46), to_io(0x46, operand)]);
    }
    // Bits without a known use beside the operation.
    words.extend([12, 13].map(|bit| [0x800046, from_io(LOW, 0)[1] | 1 << bit]));
    words.extend((10..14).map(|bit| [0x800046, to_io(0, LOW)[1] | 1 << bit]));
    for [lo, hi] in words {
        for issue in [[lo, hi], [lo & 0x3fffff, hi]] {
            let result = Machine::new(&[issue], &[], &[]).enter(0);
            assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
        }
    }
}

/// `*(ra+rna) = op(.., *(rb+rnb))`, in place.
fn change_index_index(op: u32, a: u32, b: u32) -> u32 { choose(op, 0xf00 | a << 4 | b << 1) }
/// Modes: 0 `*r`, 1 `*(r+=rn)`, 2 `*r++`, 3 `*r--`. Registers as in `choose_words`.
fn change_step_index(op: u32, mode: u32, a: u32, b: u32) -> u32 { choose(op, 0x1e00 | mode << 7 | a << 4 | b << 1) }
fn change_index_reg(op: u32, a: u32, reg: u32) -> u32 { choose(op, 0xc00 | a << 6 | reg << 1) }
fn change_index_step(op: u32, a: u32, mode: u32, b: u32) -> u32 { choose(op, 0x1c00 | a << 6 | mode << 4 | b << 1) }
fn change_step_reg(op: u32, mode: u32, a: u32, reg: u32) -> u32 { choose(op, mode << 9 | a << 6 | reg << 1) }
fn change_steps(op: u32, first: u32, a: u32, second: u32, b: u32) -> u32 {
    choose(op, 0x1000 | first << 9 | a << 6 | second << 4 | b << 1)
}

#[test]
fn a_choice_in_place_has_the_values_and_flags_of_one_in_a_register() {
    // min(*(r5+rn5),*(r1+rn1))
    assert_eq!(change_index_index(MIN, 5, 1), 0x228f52);
    // Share the program, never the registers or DATA.
    let mut code = Vec::new();
    let mut entries = Vec::new();
    for op in [MIN, MAX, MINU, MAXU, MINBTR, MAXBTR, MINUBTR, MAXUBTR] {
        for (word, at) in [
            (change_index_index(op, 1, 5), 0x303), (change_step_index(op, 0, 1, 5), 0x300),
            (change_index_reg(op, 1, 18), 0x303), (change_index_step(op, 1, 0, 6), 0x303),
            (change_step_reg(op, 0, 1, 18), 0x300), (change_steps(op, 0, 1, 0, 6), 0x300),
        ] {
            for side in 0..2 {
                entries.push((op, word, at, side, 2 * code.len() as u64));
                code.extend([on_side(side, word), NOP, NOP]);
            }
        }
    }
    let program = Machine::program(&code);
    for (first, second, signed, unsigned) in [
        (5, 5, (5, 5, 8), (5, 5, 9)),
        (5, 4, (4, 5, 16), (4, 5, 0)),
        (4, 5, (4, 5, 0), (4, 5, 1)),
        (0x8000, 0x7fff, (0x8000, 0x7fff, 0), (0x7fff, 0x8000, 0)),
        (0x7fff, 0x8000, (0x8000, 0x7fff, 16), (0x7fff, 0x8000, 1)),
    ] {
        for &(op, word, at, side, start) in &entries {
            // Bit 0 of the code compares unsigned numbers, bit 3 is a maximum, bit 2 has no history.
            let ((low, high, flags), kept) = if op & 1 == 0 { (signed, 0x25) } else { (unsigned, 0x36) };
            let value = if op & 8 == 0 { low } else { high };
            let init = [
                ("r1", 0x300), ("rn1", 3), ("r5", 0x8400), ("rn5", 2), ("r6", 0x8402), ("a2l", second),
                ("est", 0xfff), ("btr1", 5), ("btr2", 5), ("ecfg", 12), ("minmax", 7),
            ];
            let words = [(0x300, 0x55), (0x303, 0x66), (0x8400, 0x77), (0x8402, second), (at, first)];
            let m = Machine::for_program(&program, &init, &words).run_at(start, 3);
            let shift = 6 * side;
            assert_eq!((m.word(at), m.word(0x8402)), (value, second), "{word:x} {first:x} {second:x}");
            assert_eq!(m.get("est"), 0xfff & !(0x3f << shift) | (kept | flags) << shift, "{word:x} {first:x} {second:x}");
            // One bit enters the history of the side if the second operand was taken.
            let mut history = [5, 5];
            if op & 4 == 0 {
                history[side] = 10 | u64::from(value != first);
            }
            assert_eq!([m.get("btr1"), m.get("btr2")], history, "{word:x} {first:x} {second:x}");
            assert_eq!((m.get("r1"), m.get("r6"), m.get("minmax")), (0x300, 0x8402, 7));
        }
    }
}

#[test]
fn a_choice_in_place_steps_like_a_store() {
    let init = [("r1", 0x300), ("rn1", 3), ("r5", 0x8400), ("rn5", 0xfffe), ("a2l", 0x20), ("a3l", 0x30)];
    let words = [(0x300, 5), (0x301, 6), (0x303, 9), (0x8400, 7), (0x83fe, 8)];
    for (word, place, value, r1, r5) in [
        (change_steps(MAX, 2, 1, 3, 5), 0x300, 7, 0x301, 0x83ff),
        (change_steps(MAX, 1, 1, 1, 5), 0x300, 7, 0x303, 0x83fe),
        (change_step_index(MAX, 3, 1, 5), 0x300, 8, 0x2ff, 0x8400),
        (change_index_step(MIN, 1, 2, 5), 0x303, 7, 0x300, 0x8401),
        (change_step_reg(MAX, 2, 1, 18), 0x300, 0x20, 0x301, 0x8400),
        // The word is a store, the other operand a read: both use the old pointer.
        (change_steps(MAX, 2, 1, 0, 1), 0x300, 5, 0x301, 0x8400),
        (change_step_index(MAX, 2, 1, 1), 0x300, 9, 0x301, 0x8400),
        // Two steps of opposite kinds have no adder in series.
        (change_steps(MAX, 2, 1, 2, 1), 0x300, 5, 0xffff, 0x8400),
    ] {
        for side in 0..2 {
            let m = Machine::new(&[on_side(side, word), NOP, NOP], &init, &words).run(3);
            assert_eq!((m.word(place), m.get("r1"), m.get("r5")), (value, r1, r5), "{word:x} side {side}");
        }
    }
    // Two changes through one pointer are two stores.
    let pair = [change_step_reg(MAX, 2, 1, 18), change_step_reg(MAX, 2, 1, 19)];
    let m = Machine::new(&[pair, NOP, NOP], &init, &words).run(3);
    assert_eq!((m.word(0x300), m.word(0x301), m.get("r1")), (0x20, 0x30, 0x302));
    // An index wraps at the end of DATA, also in the word that a loop would use.
    let init = [("r5", 0x8001), ("rn5", 0x8001), ("r1", 0x300), ("rn1", 0)];
    let m = Machine::new(&[[0x228f52, NOP[1]], NOP, NOP], &init, &[(2, 9), (0x300, 4)]).run(3);
    assert_eq!((m.word(2), m.get("est")), (4, 0x10));
}

#[test]
fn a_choice_in_place_is_scaled_and_watched_even_if_nothing_changes() {
    for (op, ecfg, stored, watched) in [
        (MIN, 0, 0x8002, 0), (MIN, 0x20, 0xc001, 0), (MIN, 0x30, 0xc001, 0x4000), (MAX, 0x30, 0, 0),
        (MINU, 0x30, 0, 0), (MAXU, 0x20, 0x4001, 0), (MAXU, 0x30, 0x4001, 0x4000), (MIN, 0x0c, 0x8002, 0),
    ] {
        let init = [("r1", 0x300), ("a2l", 1), ("ecfg", ecfg), ("fftv", 3)];
        let m = Machine::new(&[[change_step_reg(op, 0, 1, 18), NOP[1]], NOP, NOP], &init, &[(0x300, 0x8002)]).run(3);
        assert_eq!((m.word(0x300), m.get("est") & 0x4000), (stored, watched), "{op} {ecfg:x}");
    }
}

#[test]
fn a_choice_in_place_is_old_for_one_issue() {
    let change = [change_step_reg(MAX, 0, 1, 18), NOP[1]];
    let init = [("r1", 0x300), ("a2l", 9), ("a3l", 7)];
    for (distance, seen) in [(1, 5), (2, 9)] {
        let mut code = [change, NOP, NOP, NOP, NOP];
        code[distance][1] = 0x31a402; // a0l = *r1
        let m = Machine::new(&code, &init, &[(0x300, 5)]).run(3);
        assert_eq!(m.get("a0l"), seen, "+{distance}");
        // A second choice compares the old word in the next issue, and stores last.
        code[distance] = [change_step_reg(MAX, 0, 1, 19), NOP[1]];
        let m = Machine::new(&code, &init, &[(0x300, 5)]).run(5);
        assert_eq!(m.word(0x300), if distance == 1 { 7 } else { 9 }, "+{distance}");
    }
    for (slots, seen) in [(3, 5), (2, 9), (1, 9)] {
        let mut code = [NOP; 7];
        code[0][0] = 0x2b0050 | slots << 1;
        code[slots as usize] = change;
        code[5][0] = 0x31a402;
        let m = Machine::new(&code, &init, &[(0x300, 5)]).run(2);
        assert_eq!(m.get("a0l"), seen, "{slots} slots");
    }
    // A loaded pointer reaches the address three issues later.
    for distance in 1..=3 {
        let mut code = vec![full(MOVE, R + 1, FIXED, 0x245)];
        code.resize(distance, NOP);
        code.extend([change, NOP, NOP]);
        let m = Machine::new(&code, &init, &[(0x245, 0x301), (0x300, 5), (0x301, 5)]).run(code.len());
        assert_eq!((m.word(0x300), m.word(0x301)), if distance < 3 { (9, 5) } else { (5, 9) }, "+{distance}");
    }
}

#[test]
fn choices_in_place_without_an_established_result_are_refused() {
    let change = change_step_reg(MAX, 0, 1, 18);
    let mut issues = vec![
        [change_step_reg(MAX, 0, 1, 30), NOP[1]], // the operands of the left side
        [NOP[0], change_index_reg(MAX, 1, 31)],
        [choice_long(MAX, 5, 0, 1), change], // three stored words
        [change, choice_long(MAX, 5, 0, 1)],
        [0x302642, change], // pop(est) before a store that sets FFTS
        [change_steps(MAX, 0, 1, 0, 2), change_step_reg(MIN, 0, 3, 18)], // three addresses in one bank
        [change_step_reg(MAX, 2, 1, 18) | 1, 0x310206], // r1 = 3 behind a step that can stop
    ];
    for op in [2, MINUM, MINM, 7, 10, 11, MAXM, MAXUM] {
        // No form of these keeps an address.
        issues.extend([
            change_index_index(op, 5, 1), change_step_index(op, 0, 1, 5), change_index_reg(op, 1, 18),
            change_index_step(op, 1, 0, 5), change_step_reg(op, 0, 1, 18), change_steps(op, 0, 1, 0, 5),
        ].map(|word| [word, NOP[1]]));
    }
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
}

#[test]
fn a_pointer_copied_and_stepped_by_a_kept_address_is_lost() {
    // `rN == rnM`
    let copy = |to: u32, index: u32| 0x2c3200 | to << 4 | index << 1;
    assert_eq!((copy(2, 5), keep_half(MAXUM, 1, 2, 10)), (0x2c322a, 0x27c254));
    let pointers = [(2, 5, "r2", "rn2"), (6, 1, "r6", "rn6"), (7, 7, "r7", "rn7")];
    let mut code = Vec::new();
    let mut entries = Vec::new();
    for op in [MINM, MAXM, MINUM, MAXUM] {
        for (pointer, index, r, rn) in pointers {
            let [step, plain] = [8 + pointer, pointer].map(|place| keep_acc(op, 0, 4, place));
            let copy = copy(pointer, index);
            entries.push((op, r, rn, 2 * code.len() as u64));
            code.extend([
                [copy, step], [step, copy], // the two writes meet
                [copy, plain], [plain, copy], // one write
                [step, NOP[1]], [copy, NOP[1]], // the step, then the copy
                [step, NOP[1]], // and the step behind it
            ]);
        }
    }
    let program = Machine::program(&code);
    for (first, second) in [(4, 9), (9, 4), (4, 4), (4, 0xffffffffff)] {
        for stride in [5, 0xfffc, 0] {
            for &(op, r, rn, at) in &entries {
                let below = second < first || (op == MINM || op == MAXM) && second == 0xffffffffff;
                let taken = first != second && below == (op == MINM || op == MINUM);
                // `r7 == rn7` copies its own stride.
                let copied = if r == "r7" { stride } else { 0x777 };
                let init = [
                    ("rn5", 0x777), ("rn1", 0x777), ("minmax", 0x1357), ("a0", first), ("a4", second), (r, 0x620), (rn, stride),
                ];
                let run = |issue: u64, count| {
                    let m = Machine::for_program(&program, &init, &[]).run_at(at + 2 * issue, count);
                    (m.get(r), m.get("minmax"), m.get("a0"))
                };
                let kept = |address| if taken { address } else { 0x1357 };
                let value = if taken { second } else { first };
                let note = format!("{op} {r} {stride:x} {first:x} {second:x}");
                // Whatever the two writes are, also for a stride of zero and on a tie.
                assert_eq!([run(0, 1), run(1, 1)], [(0xffff, kept(0x620), value); 2], "{note}");
                assert_eq!([run(2, 1), run(3, 1)], [(copied, kept(0x620), value); 2], "{note}");
                assert_eq!(run(4, 1), (0x620 + stride & 0xffff, kept(0x620), value), "{note}");
                assert_eq!(run(4, 2), (copied, kept(0x620), value), "{note}");
                assert_eq!(run(5, 2), (copied + stride & 0xffff, kept(copied), value), "{note}");
            }
        }
    }
    // A condition that can stop the left side leaves the meeting open.
    let result = Machine::new(&[[keep_acc(MAXM, 0, 4, 10) | 1, copy(2, 5)]], &[], &[]).enter(0);
    assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{result:?}");
}

const GOTO_NEAR: u32 = 0x2b0000;

/// `continue` with its target `distance` words ahead.
fn next_pass(distance: u32, slots: u32) -> u32 {
    0x2b4000 | distance << 3 | slots << 1
}

/// The block at words 40 to 62 is open on `level`, with `count` passes left.
fn open_levels(level: u64, count: u64) -> Vec<(&'static str, u64)> {
    vec![
        ("pstatus", 0x10 | level | u64::from(level != 0) << 3), ("lc", count), ("lsa", 40), ("lea", 62),
        ("lc1", 11), ("lc2", 12), ("lc3", 13), ("lsa1", 0x100), ("lsa2", 0x200), ("lsa3", 0x300),
        ("lea1", 0x110), ("lea2", 0x210), ("lea3", 0x310), ("r0", 0), ("sp", 0x700),
    ]
}

fn loop_state(m: &Machine) -> [u64; 4] {
    ["pstatus", "lc", "lsa", "lea"].map(|name| m.get(name))
}

/// The next address and the loop registers behind `continue` to word 50.
fn continued(level: u64, count: u64) -> (u64, [u64; 4]) {
    match (level, count) {
        (0, _) => (50, [0x10, count, 40, 62]),
        (_, 2..) => (40, [0x18 | level, count - 1, 40, 62]),
        (1, _) => (50, [0x10, 0, 40, 62]),
        _ => (50, [0x18 | (level - 1), 9 + level, (level - 1) * 0x100, (level - 1) * 0x100 + 0x10]),
    }
}

#[test]
fn continue_starts_the_next_pass_or_leaves_the_block() {
    // continue to 22 words ahead, one slot
    assert_eq!(next_pass(22, 1), 0x2b40b2);
    let step = [0x2c8100, NOP[1]]; // r0++
    for side in 0..2 {
        for level in 0..5 {
            for count in [0, 1, 2, 3, 0x8000, 0xffff] {
                for slots in 0..4 {
                    let mut code = [step; 32];
                    code[0] = beside_nop(side, next_pass(50, slots));
                    let m = Machine::new(&code, &open_levels(level, count), &[]).run(1);
                    let case = format!("side {side} level {level} count {count} slots {slots}");
                    assert_eq!((target(&m), loop_state(&m)), continued(level, count), "{case}");
                    // The slots run, the stack does not move.
                    assert_eq!((m.get("r0"), m.get("sp")), (u64::from(slots), 0x700), "{case}");
                }
            }
        }
    }
    // A lone word is a slot of its own, and continue can be one of two in a row.
    for (slots, steps) in [(1, 1), (2, 2), (3, 3)] {
        let mut code = [step; 32];
        code[1] = [0x800000 | step[0], step[0]];
        code[0] = beside_nop(0, next_pass(50, slots));
        let m = Machine::new(&code, &open_levels(1, 3), &[]).run(1);
        assert_eq!((target(&m), m.get("r0")), (40, steps), "{slots} slots");
        code[0] = [0x800000 | next_pass(50, slots), step[0]];
        let m = Machine::new(&code, &open_levels(1, 1), &[]).run(1);
        assert_eq!((target(&m), m.get("r0")), (50, steps), "{slots} slots of a serial word");
    }
}

#[test]
fn the_slots_of_continue_see_the_new_count_and_can_change_the_block() {
    // a0l = pstatus, *0x500 = lc
    let reads = [full(MOVE, LOW, 0xd5, 0), full(MOVE, FIXED, 0xd4, 0x500)];
    for (count, status, seen) in [(1, 0x19, 11), (5, 0x1a, 4)] {
        let mut code = [NOP; 32];
        code[0] = beside_nop(0, next_pass(50, 2));
        code[1..3].copy_from_slice(&reads);
        let m = Machine::new(&code, &open_levels(2, count), &[]).run(4);
        assert_eq!((m.get("a0l"), m.word(0x500)), (status, seen), "count {count}");
    }
    // pop(lsa) and pop(lea) in a slot name the level that is then active. The jump is decided.
    for (pop, changed) in [(0x303204, 2), (0x303206, 3)] {
        for level in 1..5 {
            for count in [1, 2, 7] {
                let mut code = [NOP; 32];
                code[0] = beside_nop(0, next_pass(50, 2));
                code[2] = beside_nop(0, pop);
                let m = Machine::new(&code, &open_levels(level, count), &[(0x701, 0x4320), (0x702, 1)]).run(1);
                let (next, mut state) = continued(level, count);
                state[changed] = 0x14320;
                assert_eq!((target(&m), loop_state(&m)), (next, state), "{pop:x} level {level} count {count}");
            }
        }
    }
    // disi in a slot keeps its bit on both ways.
    for count in [1, 3] {
        let mut code = [NOP; 32];
        code[0] = beside_nop(0, next_pass(50, 1));
        code[1] = beside_nop(1, 0x2be802);
        let mut init = open_levels(2, count);
        init.push(("pstatus", 0xa));
        let m = Machine::new(&code, &init, &[]).run(1);
        assert_eq!((target(&m), loop_state(&m)), continued(2, count), "disi, count {count}");
    }
    // The other side reads its operands before the block changes: push(lsa).
    let mut code = [NOP; 32];
    code[0] = [0x303604, next_pass(50, 0)];
    let m = Machine::new(&code, &open_levels(2, 1), &[]).run(4);
    assert_eq!((m.word(0x6ff), m.word(0x700), m.get("lsa")), (40, 0, 0x100));
}

#[test]
fn continue_loses_the_clocks_of_goto() {
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = |half| full(MOVE, half, R + 1, 0);
    for slots in 0..4 {
        for (count, next) in [(1, 25), (3, 20)] {
            let run = |word: u32| {
                // The last slot, or the word itself without one, stands before the load of r1.
                let mut code = [NOP; 32];
                code[1] = load;
                code[1 + slots as usize] = load;
                code[1] = beside_nop(0, word);
                if slots == 0 { code[0] = load; }
                for at in 0..3 { code[next + at] = read(LOW + at as u32); }
                let mut init = open_levels(1, count);
                init.extend([("r1", 7), ("gateHistory", 0), ("ccfg1", 0x1000), ("ccfg2", 0x1000)]);
                let m = Machine::new(&code, &init, &[(0x445, 9)]).run(5);
                (["a0l", "a1l", "a2l"].map(|name| m.get(name)), m.get("gateHistory"), target(&m))
            };
            // Both ways are as long as goto to the same place.
            let jump = run(GOTO_NEAR | (next as u32 * 2 - 2) << 3 | slots << 1);
            assert_eq!(run(next_pass(48, slots)), jump, "{slots} slots, count {count}");
            assert_eq!(jump.0, if slots == 3 { [7, 7, 9] } else if slots == 2 { [7, 9, 9] } else { [9; 3] });
        }
    }
}

#[test]
fn only_full_mode_stops_continue_and_then_no_clock_is_lost() {
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = [0x31a002, NOP[1]]; // a0l = r1
    for slots in 0..4u32 {
        for side in 0..2 {
            for (mode, ce, goes) in [(1, 0, true), (3, 0, true), (3, 1, true), (2, 0, false), (2, 1, true)] {
                for count in [1, 3] {
                    let mut code = [read; 32];
                    code[..9].fill(NOP);
                    code[5] = beside_nop(side, next_pass(40, slots) | 1);
                    let last = 5 + slots as usize;
                    if slots != 0 { code[last] = load; }
                    code[last + 1] = read;
                    let mut init = open_levels(1, count);
                    init.extend([
                        ("ccfg1", mode << 12), ("ccfg2", mode << 12), ("ctbl", 0), ("est", ce << (12 + side)),
                        ("gateHistory", 0), ("r1", 7),
                    ]);
                    let mut m = Machine::new(&code, &init, &[(0x445, 9)]).run(6);
                    let case = format!("side {side} slots {slots} mode {mode} ce {ce} count {count}");
                    let next = if !goes { 12 + 2 * u64::from(slots) } else if count > 1 { 40 } else { 50 };
                    let state = if goes { continued(1, count).1 } else { [0x19, count, 40, 62] };
                    assert_eq!((target(&m), loop_state(&m)), (next, state), "{case}");
                    if slots == 1 {
                        // The load stands one issue before the next one, or three clocks.
                        m.cpu.execute_instruction().unwrap();
                        assert_eq!(m.get("a0l"), if goes { 9 } else { 7 }, "{case}");
                    }
                }
            }
        }
    }
    // full(ce1 = 0) or full(ce1 = 1) reaches continue after five issues.
    for opens in [false, true] {
        for distance in 1..=6 {
            let mut code = [NOP; 40];
            code[0] = [0x800000 | if opens { 0xff } else { 0 }, 0xcde000 | 0x2000 >> 6];
            code[distance] = beside_nop(0, next_pass(50, 0) | 1);
            let mut init = open_levels(1, 3);
            init.extend([
                ("ccfg1", 0x2000), ("ccfg2", 0x3000), ("est", if opens { 0 } else { 0x1000 }),
                ("gateHistory", if opens { 0xaaaa } else { 0xffff }), ("ctbl", if opens { 0 } else { 0xffff }),
            ]);
            let m = Machine::new(&code, &init, &[]).run(distance + 1);
            assert_eq!(m.get("lc"), if (distance >= 5) == opens { 2 } else { 3 }, "distance {distance}, opens {opens}");
        }
    }
}

#[test]
fn continue_in_a_nested_block_counts_the_inner_one() {
    let step = |acc: u32| [0x21bc00 | acc << 4 | acc << 1, NOP[1]]; // aN = inc(aN)
    let mut code = [NOP; 30];
    code[0] = [0x2a0300 | 56 << 2 | 3, NOP[1]]; // repeat (3) block to word 56
    code[4] = [0x2a0500 | 28 << 2 | 3, NOP[1]]; // repeat (5) block to word 36
    code[8] = step(0);
    code[10] = beside_nop(0, next_pass(20, 1)); // to word 40
    code[11] = step(1);
    code[12] = step(2); // never runs
    code[17] = step(2);
    code[22] = step(3); // behind the inner block
    let mut init = open_levels(0, 0);
    init.extend([("a0", 0), ("a1", 0), ("a2", 0), ("a3", 0)]);
    let mut m = Machine::new(&code, &init, &[]).run(1);
    let mut issues = 1;
    while target(&m) != 58 {
        m.cpu.execute_instruction().unwrap();
        issues += 1;
        assert!(issues < 1000);
    }
    assert_eq!(["a0", "a1", "a2", "a3"].map(|name| m.get(name)), [15, 15, 0, 3]);
    assert_eq!(loop_state(&m), [0x10, 0, 8, 56]);
}

#[test]
fn a_count_from_a_register_must_reach_continue() {
    for distance in 1..=4 {
        for count in [1, 2] {
            let mut code = [NOP; 32];
            code[0] = beside_nop(0, 0x2a8200 | 24 << 3); // repeat (a1l) block, end at 24
            let offset = 50 - 2 * distance as u32;
            for issue in [beside_nop(0, next_pass(offset, 0)), next_pass_full(offset, 0)] {
                code[distance] = issue;
                let mut init = open_levels(0, 3 - count);
                init.push(("a1l", count));
                let mut m = Machine::new(&code, &init, &[]).run(distance);
                let step = m.cpu.execute_instruction();
                if distance < 4 {
                    assert!(step.unwrap_err().to_string().contains("Userop not hooked"), "{distance} {issue:x?}");
                } else {
                    step.unwrap();
                    assert_eq!((target(&m), m.get("lc")), (if count == 1 { 50 } else { 2 }, count - 1));
                }
            }
        }
    }
}

#[test]
fn a_suppressed_continue_does_not_consume_an_unsettled_pop() {
    let mut code = [NOP; 32];
    code[4] = beside_nop(0, 0x3026c8); // pop(lc)
    code[5] = beside_nop(0, next_pass(40, 0) | 1);
    let mut init = open_levels(1, 3);
    init.extend([("ccfg1", 0x2000), ("ctbl", 0), ("est", 0), ("gateHistory", 0)]);
    let m = Machine::new(&code, &init, &[(0x701, 2)]).run(6);
    assert_eq!((target(&m), m.get("lc"), m.get("sp")), (12, 2, 0x701));
}

#[test]
fn a_loop_exit_does_not_serialize_a_simultaneous_pop() {
    let exits = [next_pass(50, 0), next_pass(50, 0) | 1, leave_if(0, 15, 50, 0)[0]];
    for pop in [0x3026c8, 0x3026ca, 0x303204, 0x303206] {
        for transfer in exits {
            for issue in [[pop, transfer], [transfer, pop]] {
                let result = Machine::new(&[issue, NOP, NOP, NOP], &[], &[]).enter(0);
                assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
            }
        }
    }
}

#[test]
fn continue_needs_a_settled_count_start_and_level_but_not_the_end() {
    // With a pass left, the next word is LSA; on the last it is the target.
    for count in [1, 2] {
        for distance in 1..=4 {
            for (pop, value) in [(0x3026c8, 3 - count), (0x3026ca, 0x10), (0x303204, 42), (0x303206, 60)] {
                let mut code = [NOP; 32];
                code[0] = beside_nop(0, pop);
                code[distance] = beside_nop(0, next_pass(50 - 2 * distance as u32, 0));
                let mut m = Machine::new(&code, &open_levels(1, count), &[(0x701, value), (0x702, 0)]).run(distance);
                let case = format!("{pop:x} distance {distance} count {count}");
                let step = m.cpu.execute_instruction();
                if distance < 4 && pop != 0x303206 {
                    assert!(step.unwrap_err().to_string().contains("Userop not hooked"), "{case}");
                    continue;
                }
                step.unwrap();
                let passes = if pop == 0x3026c8 { value } else { count };
                let start = if pop == 0x303204 { value } else { 40 };
                let back = pop != 0x3026ca && passes > 1;
                assert_eq!(target(&m), if back { start } else { 50 }, "{case}");
                assert_eq!(m.get("sp"), if pop >= 0x303200 { 0x702 } else { 0x701 }, "{case}");
                if pop == 0x303206 { assert_eq!(m.get("lea"), value, "{case}"); }
            }
        }
    }
}

#[test]
fn continue_refuses_a_second_transfer_and_the_end_of_a_block() {
    let word = next_pass(50, 0);
    for issue in [[word, word], [word, 0x2b0050], [0x2b0050, word | 1], [0x2a0208, word]] {
        let result = Machine::new(&[issue, NOP, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    for inner in [word, word | 1] {
        let mut m = Machine::new(&[[0x281c21, NOP[1]], [inner, NOP[1]], NOP, NOP], &[], &[]);
        let err = m.enter(0).unwrap_err();
        assert!(err.to_string().contains("Control transfer in a counted delay slot"), "{inner:x}: {err}");
        let mut m = Machine::new(&[[0x2a0220, NOP[1]], NOP, NOP, NOP, [inner, NOP[1]], NOP], &[], &[]);
        m.enter(0).unwrap();
        assert!(matches!(m.enter(8), Err(KunaError::Unimpl { .. })), "{inner:x}");
    }
}

/// The full `continue`, with its target `distance` words ahead.
fn next_pass_full(distance: u32, slots: u32) -> [u32; 2] {
    [0x800000 | distance, 0xcf8400 | slots << 11]
}

/// `if (condition) break` on the left, on the right or in a full word.
fn leave_if(form: usize, condition: u32, distance: u32, slots: u32) -> [u32; 2] {
    let word = 0x290000 | condition << 9 | distance << 2 | slots;
    [[word, NOP[1]], [NOP[0], word], [0x800000 | distance, 0xce4400 | condition << 2 | slots << 11]][form]
}

/// The next address and the loop registers behind a taken `break` to word 50.
fn left_block(level: u64, count: u64) -> (u64, [u64; 4]) {
    match level {
        0 | 1 => (50, [0x10, count, 40, 62]),
        _ => continued(level, 1),
    }
}

#[test]
fn a_full_continue_counts_like_the_narrow_one() {
    assert_eq!(next_pass_full(6, 1), [0x800006, 0xcf8c00]);
    let step = [0x2c8100, NOP[1]]; // r0++
    for slots in 0..8 {
        let mut code = [step; 32];
        code[0] = next_pass_full(50, slots);
        let program = Machine::program(&code);
        for level in 0..5 {
            for count in [0, 1, 2, 0xffff] {
                let m = Machine::for_program(&program, &open_levels(level, count), &[]).run(1);
                let case = format!("level {level} count {count} slots {slots}");
                assert_eq!((target(&m), loop_state(&m)), continued(level, count), "{case}");
                assert_eq!(m.get("r0"), u64::from(slots.min(3)), "{case}");
            }
        }
    }
    // Backwards, and with more than ten bits of distance.
    let [low, high] = next_pass_full(0, 0);
    for (distance, next) in [(600u32, 606), (0xfffffc, 2)] {
        let mut code = [NOP; 310];
        code[3] = [low | distance & 0x3fffff, high | distance >> 22];
        let m = Machine::new(&code, &open_levels(1, 1), &[]).run(4);
        assert_eq!(target(&m), next, "{distance:x}");
    }
    // pop(lsa) in a slot
    for count in [1, 3] {
        let mut code = [NOP; 32];
        code[0] = next_pass_full(50, 2);
        code[2] = beside_nop(0, 0x303204);
        let m = Machine::new(&code, &open_levels(2, count), &[(0x701, 0x4320), (0x702, 1)]).run(1);
        let (next, mut state) = continued(2, count);
        state[2] = 0x14320;
        assert_eq!((target(&m), loop_state(&m)), (next, state), "count {count}");
    }
}

#[test]
fn only_full_mode_stops_a_full_continue_and_then_no_clock_is_lost() {
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = [0x31a002, NOP[1]]; // a0l = r1
    for slots in 0..8u32 {
        for channel in 0..2 {
            let ran = slots.min(3) as usize;
            let mut code = [read; 40];
            code[..10].fill(NOP);
            let [low, high] = next_pass_full(40, slots);
            code[5] = [low & 0x3fffff | channel << 22, high];
            if ran != 0 { code[5 + ran] = load; }
            code[6 + ran] = read;
            let program = Machine::program(&code);
            for (mode, ce, goes) in [(1, 0, true), (3, 0, true), (2, 0, false), (2, 1, true)] {
                let mut init = open_levels(1, 3);
                init.extend([
                    ("ccfg1", mode << 12), ("ccfg2", mode << 12), ("ctbl", 0), ("est", ce << (12 + channel)),
                    ("gateHistory", 0), ("r1", 7),
                ]);
                let mut m = Machine::for_program(&program, &init, &[(0x445, 9)]).run(6);
                let case = format!("channel {channel} slots {slots} mode {mode} ce {ce}");
                let next = if goes { 40 } else { 12 + 2 * ran as u64 };
                assert_eq!((target(&m), m.get("lc")), (next, if goes { 2 } else { 3 }), "{case}");
                if ran == 0 { continue; }
                // Empty clocks fill up to three slots, but only behind a jump.
                m.cpu.execute_instruction().unwrap();
                assert_eq!(m.get("a0l"), if goes && ran == 1 { 9 } else { 7 }, "{case}");
            }
        }
    }
}

#[test]
fn break_leaves_one_level_only_when_it_jumps() {
    // if (nc1) break
    assert_eq!(leave_if(0, 1, 6, 2), [0x29021a, NOP[1]]);
    let step = [0x2c8100, NOP[1]]; // r0++
    for form in 0..3 {
        for slots in 0..3 {
            for taken in [false, true] {
                let mut code = [step; 32];
                // eq1 or neq1, with Z clear.
                code[0] = leave_if(form, 14 + u32::from(taken), 50, slots);
                let program = Machine::program(&code);
                for level in 0..5 {
                    for count in [0, 1, 3] {
                        let m = Machine::for_program(&program, &open_levels(level, count), &[]).run(1);
                        let case = format!("form {form} level {level} count {count} slots {slots} taken {taken}");
                        let stays = (2 + 2 * u64::from(slots), [0x10 | level | u64::from(level != 0) << 3, count, 40, 62]);
                        assert_eq!((target(&m), loop_state(&m)), if taken { left_block(level, count) } else { stays }, "{case}");
                        assert_eq!((m.get("r0"), m.get("sp")), (u64::from(slots), 0x700), "{case}");
                    }
                }
            }
        }
    }
}

#[test]
fn break_asks_every_condition_like_goto_and_takes_as_long() {
    let load = full(MOVE, R + 1, FIXED, 0x445);
    let read = |half| full(MOVE, half, R + 1, 0);
    // The action field of goto is zero.
    let action = [0x10000, 0x10000, 0x400];
    for condition in (0..64).filter(|condition| condition & 31 < 20) {
        let (form, slots) = (condition as usize % 3, condition / 3 % 3);
        let program = |goto: bool| {
            let mut code = [NOP; 40];
            code[4 + slots as usize] = load;
            code[4] = leave_if(form, condition, 50 - 8, slots);
            if goto { code[4][usize::from(form != 0)] &= !action[form]; }
            if slots == 0 { code[3] = load; }
            for at in 0..3 {
                code[5 + slots as usize + at] = read(LOW + at as u32);
                code[25 + at] = read(LOW + at as u32);
            }
            Machine::program(&code)
        };
        let programs = [program(false), program(true)];
        for est in [0, 0x15a5, 0x2a5a, 0x3fff, 0x1249, 0x2492] {
            let [exit, jump] = programs.each_ref().map(|program| {
                let mut init = open_levels(1, 3);
                init.extend([("r1", 7), ("est", est), ("ccfg1", 0x3000), ("ccfg2", 0x3000), ("gateHistory", 0)]);
                let mut m = Machine::for_program(program, &init, &[(0x445, 9)]).run(5);
                let (next, status) = (target(&m), m.get("pstatus"));
                for _ in 0..3 { m.cpu.execute_instruction().unwrap(); }
                (next, ["a0l", "a1l", "a2l", "gateHistory", "est"].map(|name| m.get(name)), status)
            });
            assert_eq!((exit.0, exit.1), (jump.0, jump.1), "form {form} condition {condition} est {est:x}");
            assert_eq!((exit.2, jump.2), (if exit.0 == 50 { 0x10 } else { 0x19 }, 0x19));
        }
    }
}

#[test]
fn the_slots_of_break_still_see_the_block() {
    // a0l = pstatus, *0x500 = lc
    let reads = [full(MOVE, LOW, 0xd5, 0), full(MOVE, FIXED, 0xd4, 0x500)];
    for form in 0..3 {
        let mut code = [NOP; 32];
        code[0] = leave_if(form, 15, 50, 2);
        code[1..3].copy_from_slice(&reads);
        let m = Machine::new(&code, &open_levels(2, 5), &[]).run(4);
        assert_eq!((m.get("a0l"), m.word(0x500), m.get("pstatus")), (0x1a, 5, 0x19), "form {form}");
        // What pop(lsa) or pop(lea) writes in a slot belongs to the block that closes.
        for (pop, changed) in [(0x303204, 2), (0x303206, 3)] {
            for taken in [false, true] {
                let mut code = [NOP; 32];
                code[0] = leave_if(form, 14 + u32::from(taken), 50, 2);
                code[2] = beside_nop(0, pop);
                let program = Machine::program(&code);
                for level in 1..5 {
                    let m = Machine::for_program(&program, &open_levels(level, 3), &[(0x701, 0x4320), (0x702, 1)]).run(1);
                    let mut state = if taken { left_block(level, 3).1 } else { [0x18 | level, 3, 40, 62] };
                    if !taken || level == 1 { state[changed] = 0x14320; }
                    assert_eq!(loop_state(&m), state, "form {form} {pop:x} level {level} taken {taken}");
                }
            }
        }
        // disi in a slot stays, and a slot that writes flags does not decide.
        let mut code = [NOP; 32];
        code[0] = leave_if(form, 15, 50, 2);
        code[1] = beside_nop(1, 0x2be802);
        code[2] = [0x318000, NOP[1]]; // a0l = 0 sets Z
        let mut init = open_levels(2, 3);
        init.push(("pstatus", 0xa));
        let m = Machine::new(&code, &init, &[]).run(1);
        assert_eq!((target(&m), loop_state(&m)), left_block(2, 3), "form {form}");
        // Nor does the other side of its own issue.
        if form == 2 { continue; }
        code[0][1 - form] = [0x31aa02, 0x318000][form]; // a0l = a1l or a0l = 0
        let mut init = open_levels(1, 3);
        init.push(("a1l", 0));
        assert_eq!(target(&Machine::new(&code, &init, &[]).run(1)), 50, "form {form}");
    }
}

#[test]
fn nested_blocks_survive_break_and_continue() {
    let step = |acc: u32| [0x21bc00 | acc << 4 | acc << 1, NOP[1]]; // aN = inc(aN)
    for wide in [false, true] {
        let mut code = [NOP; 30];
        code[0] = [0x2a0300 | 56 << 2 | 3, NOP[1]]; // repeat (3) block to word 56
        code[4] = [0x2a0500 | 28 << 2 | 3, NOP[1]]; // repeat (5) block to word 36
        code[8] = step(0);
        code[9] = [0x209d20, NOP[1]]; // cmp(a2, a0)
        code[10] = leave_if(if wide { 2 } else { 0 }, 14, 24, 0); // to word 44
        code[12] = if wide { next_pass_full(16, 1) } else { beside_nop(0, next_pass(16, 1)) }; // to word 40
        code[13] = step(1);
        code[15] = step(1); // never runs
        code[22] = step(3); // behind the inner block
        // The second pass of the first inner block breaks, or none does.
        for (goal, passes, counted) in [(2, 12, 11), (0, 15, 15)] {
            let mut init = open_levels(0, 0);
            init.extend([("a0", 0), ("a1", 0), ("a2", goal), ("a3", 0)]);
            let mut m = Machine::new(&code, &init, &[]).run(1);
            for issues in 0.. {
                if target(&m) == 58 { break; }
                assert!(issues < 1000);
                m.cpu.execute_instruction().unwrap();
            }
            assert_eq!(["a0", "a1", "a3"].map(|name| m.get(name)), [passes, counted, 3], "wide {wide}, goal {goal}");
            assert_eq!(loop_state(&m), [0x10, 0, 8, 56]);
        }
    }
}

#[test]
fn loop_exits_refuse_unknown_company() {
    let exit = |form| leave_if(form, 14, 50, 0);
    let mut issues = vec![
        [exit(0)[0], exit(0)[0]], [exit(0)[0], next_pass(50, 0)], [next_pass(50, 0), exit(0)[0]], [exit(0)[0], 0x2b0050],
        leave_if(0, 14, 50, 3), leave_if(2, 14, 50, 3), leave_if(0, 20, 50, 0), leave_if(2, 52, 50, 0), // slots, pins, no condition
        [exit(0)[0], 0x303204], [0x303206, exit(0)[0]], // pop(lsa), pop(lea)
        [leave_if(0, 8, 50, 0)[0], POP_CCFG1], [POP_CCFG2, leave_if(0, 41, 50, 0)[0]], // ce1 and ce2
        [exit(2)[0] & 0x3fffff, exit(2)[1]], [exit(2)[0] & 0x3fffff | 0x400000, exit(2)[1]], // ifexe
    ];
    for [low, high] in [next_pass_full(50, 0), exit(2)] {
        issues.push([low, high | 0x100]); // a reserved bit
    }
    for issue in issues {
        let result = Machine::new(&[issue, NOP, NOP, NOP, NOP], &[], &[]).enter(0);
        assert!(matches!(result, Err(KunaError::Unimpl { .. })), "{issue:x?}: {result:?}");
    }
    for inner in [next_pass_full(50, 0), exit(0), exit(1), exit(2)] {
        let mut m = Machine::new(&[[0x281c21, NOP[1]], inner, NOP, NOP], &[], &[]);
        let err = m.enter(0).unwrap_err();
        assert!(err.to_string().contains("Control transfer in a counted delay slot"), "{inner:x?}: {err}");
        let mut m = Machine::new(&[[0x2a0220, NOP[1]], NOP, NOP, NOP, inner, NOP], &[], &[]);
        m.enter(0).unwrap();
        assert!(matches!(m.enter(8), Err(KunaError::Unimpl { .. })), "{inner:x?}");
    }
}
