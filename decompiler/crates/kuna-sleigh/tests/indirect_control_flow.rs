//! Computed jumps, calls and returns take their target in addressable units,
//! so a word-addressed program counter reaches the byte offset it names.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulateMemory, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

/// Code at the given byte offsets and zeros elsewhere.
struct Code(Vec<(u64, Vec<u8>)>);
impl LoadImage for Code {
    fn get_file_name(&self) -> &str {
        "synthetic-indirect-flow"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (at, byte) in (addr.get_offset()..).zip(out) {
            *byte = self
                .0
                .iter()
                .find_map(|(start, code)| code.get(at.checked_sub(*start)? as usize))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

struct Machine {
    emulator: EmulatePcodeCache,
    code: Rc<AddrSpace>,
}

impl Machine {
    fn new(sla: &str, code: &[(u64, &[u8])], registers: &[(&str, u64)]) -> Self {
        Self::with_context(sla, code, registers, &[])
    }

    fn with_context(sla: &str, code: &[(u64, &[u8])], registers: &[(&str, u64)], context: &[(&str, u32)]) -> Self {
        let specs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs/Ghidra/Processors");
        let image = Code(code.iter().map(|(at, bytes)| (*at, bytes.to_vec())).collect());
        let mut sleigh = Sleigh::new(Box::new(image), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&std::fs::read(specs.join(sla)).unwrap()).unwrap();
        for &(name, value) in context {
            sleigh.set_context_default(name, value);
        }
        let manager = sleigh.manager_rc();
        let code = Rc::clone(manager.get_default_code_space().unwrap());
        let translate: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&translate));
        for name in ["mem", "ram", "DATA", "HWSTACK", "register", "unique"] {
            if let Some(space) = manager.get_space_by_name(name) {
                state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(
                    Rc::clone(space),
                    8,
                    64,
                    1024,
                    None,
                ))));
            }
        }
        for (name, value) in registers {
            state.set_value_by_name(name, *value).unwrap();
        }
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&translate))));
        let emulator = EmulatePcodeCache::new(translate, manager, Rc::new(RefCell::new(state)), breaks);
        Machine { emulator, code }
    }

    fn start(&mut self, at: u64) {
        self.emulator.set_execute_address(&Address::new(Rc::clone(&self.code), at)).unwrap();
    }

    fn reg(&self, name: &str) -> u64 {
        self.emulator.get_memory_state().borrow().get_value_by_name(name).unwrap()
    }

    fn step(&mut self) -> u64 {
        self.emulator.execute_instruction().unwrap();
        self.emulator.get_execute_address().get_offset()
    }
}

const AVR8: &str = "Atmel/data/languages/avr8.sla";
const AVR8_EIND: &str = "Atmel/data/languages/avr8eind.sla";
const RISCV: &str = "RISCV/data/languages/riscv.ilp32d.sla";

/// Targets from word 0x8000 up have byte offsets wider than the 16-bit PC.
#[test]
fn avr_ijmp_reaches_the_word_in_z() {
    for word in [0x0123, 0x7fff, 0x8000, 0xffff] {
        let mut machine = Machine::new(AVR8, &[(0x200, &[0x09, 0x94])], &[("Z", word)]);
        machine.start(0x200);
        assert_eq!(machine.step(), word * 2, "ijmp to word {word:#x}");
    }
}

/// Both calls push a word address, which `ret` takes back. The target of a
/// direct `call` is already a byte offset.
#[test]
fn avr_calls_return_to_the_next_instruction() {
    let ret: (u64, &[u8]) = (0x181bc, &[0x08, 0x95]);
    let calls: [(&str, &[u8]); 2] = [("icall", &[0x09, 0x95]), ("call", &[0x0e, 0x94, 0xde, 0xc0])];
    for (name, call) in calls {
        for site in [0x200, 0xfffe, 0x10200] {
            let mut machine = Machine::new(AVR8, &[(site, call), ret], &[("Z", 0xc0de), ("SP", 0x800)]);
            machine.start(site);
            assert_eq!(machine.step(), 0x181bc, "{name}");
            assert_eq!(machine.step(), site + call.len() as u64, "ret after {name} at {site:#x}");
            assert_eq!(machine.reg("SP"), 0x800);
        }
    }
}

#[test]
fn avr_relative_call_saves_the_full_word_link() {
    // rcall +1 from the penultimate word wraps the target to word 0.
    // rcall . is a separate constructor used to allocate stack space.
    for (site, opcode, target) in [(0x1fffc, 1, 0), (0x10200, 0, 0x10202)] {
        let code: [(u64, &[u8]); 2] = [(site, &[opcode, 0xd0]), (target, &[0x08, 0x95])];
        let mut machine = Machine::new(AVR8, &code, &[("SP", 0x800)]);
        machine.start(site);
        assert_eq!(machine.step(), target);
        assert_eq!(machine.step(), site + 2);
    }
}

/// RCALL +1 at the last word reaches word 1. The return goes to word 0,
/// not to the first byte beyond the part's flash.
#[test]
fn avr_call_and_return_wrap_on_the_same_word_boundary() {
    for (sla, last) in [(AVR8, 0x3fff), (AVR8, 0xffff), (AVR8_EIND, 0x1ffff)] {
        let code: [(u64, &[u8]); 2] = [(last * 2, &[0x01, 0xd0]), (2, &[0x08, 0x95])];
        let mut machine = Machine::with_context(sla, &code, &[("SP", 0x800)], &[("flashMask", last as u32)]);
        machine.start(last * 2);
        assert_eq!(machine.step(), 2, "call from {last:#x}");
        assert_eq!(machine.step(), 0, "return after {last:#x}");
        assert_eq!(machine.reg("SP"), 0x800);
    }
}

/// The 22-bit program counter: EIND supplies the bits above Z, and the second
/// call site needs a return address wider than 16 bits.
#[test]
fn avr_eicall_reaches_the_extended_word_and_returns() {
    for site in [0x200, 0x20200] {
        let code: [(u64, &[u8]); 2] = [(site, &[0x19, 0x95]), (0x7ffffe, &[0x08, 0x95])];
        let mut machine = Machine::new(AVR8_EIND, &code, &[("Z", 0xffff), ("EIND", 0x3f), ("SP", 0x800)]);
        machine.start(site);
        assert_eq!(machine.step(), 0x7ffffe, "eicall at {site:#x}");
        assert_eq!(machine.step(), site + 2, "ret after eicall at {site:#x}");
    }
}

/// A byte-addressed program counter is taken as it is.
#[test]
fn riscv_targets_stay_byte_offsets() {
    let ret: (u64, &[u8]) = (0x8124, &[0x67, 0x80, 0x00, 0x00]);
    let mut machine = Machine::new(RISCV, &[(0x200, &[0x67, 0x80, 0x02, 0x00]), ret], &[("t0", 0x8124)]);
    machine.start(0x200);
    assert_eq!(machine.step(), 0x8124, "jr t0");

    let call: (u64, &[u8]) = (0x200, &[0xe7, 0x80, 0x02, 0x00, 0x13, 0x00, 0x00, 0x00]);
    let mut machine = Machine::new(RISCV, &[call, ret], &[("t0", 0x8124)]);
    machine.start(0x200);
    assert_eq!(machine.step(), 0x8124, "jalr t0");
    assert_eq!(machine.step(), 0x204, "ret");
}

fn pic_round_trip(
    sla: &str,
    site: u64,
    call: &[u8],
    target: u64,
    ret: &[u8],
    registers: &[(&str, u64)],
) {
    let mut machine = Machine::new(sla, &[(site, call), (target, ret)], registers);
    machine.start(site);
    assert_eq!(machine.step(), target, "{sla} call {call:02x?} at {site:#x}");
    assert_eq!(machine.step(), site + call.len() as u64, "{sla} return after {site:#x}");
}

/// Page selection affects the callee, not the return word saved on the hardware stack.
#[test]
fn pic_paged_calls_return_to_the_next_word() {
    for sla in ["PIC/data/languages/pic12c5xx.sla", "PIC/data/languages/pic16c5x.sla"] {
        // CALL 0x24 on page 1 (word 0x224); RETLW 0x5a.
        pic_round_trip(sla, 0x100, &[0x24, 0x09], 0x448, &[0x5a, 0x08], &[("PA", 1)]);
    }
    for sla in ["PIC/data/languages/pic16.sla", "PIC/data/languages/pic16f.sla"] {
        // CALL 0x124 with page bits 3 (word 0x1924); RETURN.
        pic_round_trip(sla, 0x100, &[0x24, 0x21], 0x3248, &[8, 0], &[("PCLATH", 0x1b)]);
    }
    // CALLW takes the low byte of the target from W.
    pic_round_trip("PIC/data/languages/pic16f.sla", 0x100, &[0x0a, 0], 0x1a6, &[8, 0], &[("W", 0xd3)]);
}

/// At word 0x8100, truncating the byte offset before converting loses bit 15 of the link.
#[test]
fn pic17_direct_and_long_calls_preserve_the_high_return_bit() {
    let sla = "PIC/data/languages/pic17c7xx.sla";
    // CALL within the current 8K-word page; LCALL to word 0x4224 via PCLATH.
    pic_round_trip(sla, 0x10200, &[0x24, 0xe1], 0x10248, &[2, 0], &[]);
    pic_round_trip(sla, 0x10200, &[0x24, 0xb7], 0x8448, &[2, 0], &[("PCLATH", 0x42)]);
}

#[test]
fn pic18_and_pic24_keep_their_distinct_return_units() {
    // PIC18 RCALL +0x24 saves the next byte address.
    pic_round_trip("PIC/data/languages/pic18.sla", 0x200, &[0x24, 0xd8], 0x24a, &[0x12, 0], &[]);

    // PIC24 CALL saves PC + 2 via W0 and PC + 4 for a two-instruction-word direct call.
    let sla = "PIC/data/languages/PIC24F.sla";
    let ret = &[0, 0, 6, 0];
    pic_round_trip(sla, 0x20200, &[0, 0, 1, 0], 0x10244, ret, &[("W15", 0x800), ("W0", 0x8122)]);
    let direct = &[0x22, 0x81, 2, 0, 0x12, 0, 0, 0];
    pic_round_trip(sla, 0x20200, direct, 0x250244, ret, &[("W15", 0x800)]);
}

const CP1600: &str = "CP1600/data/languages/CP1600.sla";

/// JSR, JSRE and JSRD save the word after their three-word encoding in
/// R4, R5 or R6. The low two bits of word two control interrupts.
#[test]
fn cp1600_subroutine_links_survive_jr() {
    for (mode, link, jr, initial_i, expected_i) in [
        (0, "R4", 0xa7, 1, 1),
        (1, "R5", 0xaf, 0, 1),
        (2, "R6", 0xb7, 1, 0),
    ] {
        let call = [0, 4, mode, 0x80 | mode, 1, 0x23]; // word 0x8123
        for word in [0x100, 0x7ffd, 0x8000, 0xfffd] {
            let code: [(u64, &[u8]); 2] = [(word * 2, &call), (0x10246, &[0, jr])];
            let mut machine = Machine::new(CP1600, &code, &[(link, 0x1234), ("I", initial_i)]);
            machine.start(word * 2);
            assert_eq!(machine.step(), 0x10246, "call via {link}");
            let next = (word + 3) & 0xffff;
            assert_eq!(machine.reg(link), next, "{link} at word {word:#x}");
            assert_eq!(machine.reg("I"), expected_i);
            assert_eq!(machine.step(), next * 2, "JR {link}");
        }
    }
}

/// INCR R7 skips one word beyond the already advanced PC. Converting the
/// next byte offset in a 16-bit temporary would discard the high PC bit.
#[test]
fn cp1600_incr_pc_uses_the_full_word_address() {
    for word in [0x7fff, 0x8000, 0xfffe, 0xffff] {
        let mut machine = Machine::new(CP1600, &[(word * 2, &[0, 0x0f])], &[]);
        machine.start(word * 2);
        let next = (word + 2) & 0xffff;
        assert_eq!(machine.step(), next * 2, "INCR R7 at word {word:#x}");
        assert_eq!(machine.reg("R7"), next);
    }
}

const TOY_WORD: [&str; 2] = ["Toy/data/languages/toy_wsz_be.sla", "Toy/data/languages/toy_wsz_le.sla"];

#[test]
fn toy_word_calls_return_past_any_delay_slot() {
    for sla in TOY_WORD {
        let encode = |op: u16| if sla.ends_with("_be.sla") { op.to_be_bytes() } else { op.to_le_bytes() };
        let ret = encode(0xf400);
        let slot = encode(0x022a); // imm r2, #0x2a
        for (op, site, target) in [
            (0xf610, 0x100, 0x8765_4321),       // call r1
            (0xf610, 0xffff_ffff, 0x8765_4321), // call r1
            (0xf618, 0x8000_0000, 0x8765_4321), // calleq r1
            (0xf808, 0x8000_0000, 0x8000_0008), // call +8
            (0xa508, 0x8000_0000, 0x8000_0008), // user_five +8
            (0xf508, 0x8000_0000, 0x8000_0008), // callds +8
            (0xf5f8, 0xffff_fffe, 0xffff_fff6), // callds -8
        ] {
            let call = encode(op);
            let code: [(u64, &[u8]); 3] = [(site * 2, &call), (site * 2 + 2, &slot), (target * 2, &ret)];
            let mut machine = Machine::new(sla, &code, &[("r1", 0x8765_4321), ("Z", 1), ("lr", 7)]);
            machine.start(site * 2);
            assert_eq!(machine.step(), target * 2, "{sla} {op:#x}");
            let delayed = op >> 8 == 0xf5;
            let next = (site + if delayed { 2 } else { 1 }) & 0xffff_ffff;
            assert_eq!(machine.reg("r2"), if delayed { 0x2a } else { 0 });
            assert_eq!(machine.reg("lr"), next, "{sla} {op:#x}");
            assert_eq!(machine.step(), next * 2, "ret after {op:#x}");
        }
    }
}

#[test]
fn toy_byte_addressed_call_returns_past_the_slot_in_bytes() {
    let code: [(u64, &[u8]); 2] = [(0x200, &[0xf5, 8, 2, 0x2a]), (0x208, &[0xf4, 0])];
    let mut machine = Machine::new("Toy/data/languages/toy_be.sla", &code, &[]);
    machine.start(0x200);
    assert_eq!(machine.step(), 0x208);
    assert_eq!(machine.reg("r2"), 0x2a);
    assert_eq!(machine.reg("lr"), 0x204);
    assert_eq!(machine.step(), 0x204);
}

#[test]
fn toy_untaken_call_preserves_lr() {
    for (sla, call) in TOY_WORD.into_iter().zip([[0xf6, 0x18], [0x18, 0xf6]]) {
        let mut machine = Machine::new(sla, &[(0x200, &call)], &[("Z", 0), ("lr", 0x1234)]);
        machine.start(0x200);
        assert_eq!(machine.step(), 0x202);
        assert_eq!(machine.reg("lr"), 0x1234);
    }
}
