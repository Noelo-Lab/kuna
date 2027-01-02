//! Original encoding and executable p-code checks for Octeon integer extensions.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-octeon-core"
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
    fn load_fill(&mut self, out: &mut [u8], addr: &Address) -> KunaResult<()> {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = addr
                .get_offset()
                .checked_sub(0x1000)
                .and_then(|offset| self.0.get(offset as usize + i))
                .copied()
                .unwrap_or(0);
        }
        Ok(())
    }
}

struct Machine {
    emulator: EmulatePcodeCache,
    state: Rc<RefCell<MemoryState>>,
    ram: Rc<AddrSpace>,
    breaks: Rc<RefCell<BreakTableCallBack>>,
}

impl Machine {
    fn new(spec: &str, branch: u32, slot: u32) -> Self {
        let sla = read_sla(spec);
        let bytes: Vec<_> = [branch, slot, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        let mut sleigh = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&sla).unwrap();
        let manager = sleigh.base().manager_rc();
        let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
        let trans: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&trans));
        for name in ["ram", "register", "unique"] {
            let space = Rc::clone(manager.get_space_by_name(name).unwrap());
            state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(
                space, 8, 64, 64, None,
            ))));
        }
        let state = Rc::new(RefCell::new(state));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        let emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks.clone());
        Machine {
            emulator,
            state,
            ram,
            breaks,
        }
    }

    fn step(&mut self, registers: &[(&str, u64)]) -> u64 {
        {
            let mut state = self.state.borrow_mut();
            for (name, value) in registers {
                state.set_value_by_name(name, *value).unwrap();
            }
        }
        self.emulator
            .set_execute_address(&Address::new(Rc::clone(&self.ram), 0x1000))
            .unwrap();
        self.emulator.execute_instruction().unwrap();
        self.emulator.get_execute_address().get_offset()
    }

    fn read(&self, name: &str) -> u64 {
        self.state.borrow().get_value_by_name(name).unwrap()
    }
}

fn read_sla(spec: &str) -> Vec<u8> {
    let directory = std::env::var_os("OCTEON_TEST_SLA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../specs/Ghidra/Processors/MIPS/data/languages")
        });
    std::fs::read(directory.join(format!("{spec}.sla"))).unwrap()
}

const SPECS: [&str; 4] = ["octeonbe", "octeonplusbe", "octeon2be", "octeon3be"];

struct UseropCapture {
    inputs: Rc<RefCell<Vec<Vec<u64>>>>,
    old: u64,
}

impl kuna_sleigh::emulate::BreakCallBack for UseropCapture {
    fn pcode_callback(
        &mut self,
        emulator: &mut dyn kuna_sleigh::emulate::EmulateMemory,
        op: &kuna_num::pcoderaw::PcodeOpRaw,
    ) -> KunaResult<bool> {
        let state = emulator.get_memory_state();
        let inputs = (1..op.num_input())
            .map(|i| state.borrow().get_value_data(op.get_input(i))).collect::<KunaResult<Vec<_>>>()?;
        self.inputs.borrow_mut().push(inputs);
        if let Some(output) = op.get_output() {
            state.borrow_mut().set_value_data(output, self.old)?;
        }
        Ok(true)
    }
}

#[test]
fn kernel_scratch_transfers_preserve_each_selector_and_read_width() {
    // mtc0/dmtc0 a0,$31,sel followed by mfc0/dmfc0 v0,$31,sel.
    let value = 0x1234_5678_8000_0017;
    let other = 0xface_cafe_1122_3344;
    for spec in ["octeon2be", "octeon3be"] {
        let registers = ["KScratch1", "KScratch2", "KScratch3", "KScratch4"];
        let count = if spec == "octeon3be" { 4 } else { 3 };
        let registers = &registers[..count];
        let mut inputs: Vec<_> = registers.iter().map(|&name| (name, other)).collect();
        inputs.extend([("a0", value), ("zero", 37)]);
        for (index, &written) in registers.iter().enumerate() {
            let sel = index as u32 + 2;
            for write in [0x4084_f800, 0x40a4_f800] {
                for (read, expected) in [(0x4002_f800, 0xffff_ffff_8000_0017), (0x4022_f800, value)]
                {
                    let mut machine = Machine::new(spec, write | sel, read | sel);
                    machine.step(&inputs);
                    machine.emulator.execute_instruction().unwrap();
                    for &name in registers {
                        assert_eq!(machine.read(name), if name == written { value } else { other });
                    }
                    assert_eq!(machine.read("v0"), expected);
                }
            }
            // A deliberately nonzero backing slot catches both reading and writing $zero.
            for read_zero in [0x4000_f800, 0x4020_f800] {
                let mut machine = Machine::new(spec, read_zero | sel, 0x4080_f800 | sel);
                machine.step(&inputs);
                assert_eq!(machine.read("zero"), 37);
                machine.emulator.execute_instruction().unwrap();
                for &name in registers {
                    assert_eq!(machine.read(name), if name == written { 0 } else { other });
                }
            }
        }
    }
}

#[test]
fn exception_pc_transfers_use_the_register_width() {
    let value = 0x1234_5678_8000_0017;
    let inputs = [
        ("a0", value),
        ("EPC", 0x123),
        ("ErrorEPC", 0xabc),
        ("zero", 37),
    ];
    for spec in SPECS {
        for (field, saved, other) in [(0, "EPC", "ErrorEPC"), (0x8000, "ErrorEPC", "EPC")] {
            for write in [0x4084_7000, 0x40a4_7000] {
                for (read, expected) in [(0x4002_7000, 0xffff_ffff_8000_0017), (0x4022_7000, value)] {
                    let mut machine = Machine::new(spec, write | field, read | field);
                    machine.step(&inputs);
                    assert_eq!(machine.read(saved), value);
                    machine.emulator.execute_instruction().unwrap();
                    assert_eq!(machine.read("v0"), expected);
                    assert_eq!(machine.read(other), if field == 0 { 0xabc } else { 0x123 });
                }
            }
        }
        for read_zero in [0x4000_7000, 0x4020_7000] {
            let mut machine = Machine::new(spec, read_zero, 0x4080_7000);
            machine.step(&inputs);
            assert_eq!(machine.read("zero"), 37);
            machine.emulator.execute_instruction().unwrap();
            assert_eq!(machine.read("EPC"), 0);
        }
    }
}

#[test]
fn status_writes_drop_reserved_bits_and_respect_coprocessor_presence() {
    for (generation, spec) in SPECS.into_iter().enumerate() {
        for write in [0x4084_6000, 0x40a4_6000] {
            for (config, expected_fp, expected_cu2) in [(0, false, false), (1, true, false),
                                                        (0x40, false, true), (0x41, true, true)] {
                let mut machine = Machine::new(spec, write, 0x4002_6000);
                machine.step(&[("a0", 0xffff_ffff_e407_0006), ("Config1", config)]);
                machine.emulator.execute_instruction().unwrap();
                let mut expected = 6;
                if generation < 2 || expected_cu2 { expected |= 0x4000_0000; }
                if generation >= 2 && expected_fp { expected |= 0x2400_0000; }
                assert_eq!(machine.read("Status"), expected);
                assert_eq!(machine.read("v0"), expected);
            }
        }
    }
}

#[test]
fn exception_returns_select_the_saved_pc_and_clear_its_level() {
    use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
    use kuna_sleigh::translate::{AssemblyEmit, PcodeEmit};

    #[derive(Default)]
    struct Mnemonic(String);
    impl AssemblyEmit for Mnemonic {
        fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
            self.0 = mnemonic.to_owned();
        }
    }

    struct Reads {
        epc: VarnodeData,
        count: usize,
    }
    impl PcodeEmit for Reads {
        fn dump(
            &mut self,
            _: &Address,
            _: OpCode,
            _: Option<&VarnodeData>,
            inputs: &[VarnodeData],
        ) {
            self.count += inputs.iter().filter(|v| **v == self.epc).count();
        }
    }

    let words = [0x4200_0018_u32, 0x4200_0058]; // eret, eretnc
    for spec in SPECS {
        let bytes = words.into_iter().flat_map(u32::to_be_bytes).collect();
        let mut sleigh = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&read_sla(spec)).unwrap();
        let ram = sleigh
            .base()
            .manager_rc()
            .get_space_by_name("ram")
            .unwrap()
            .clone();
        for (i, word) in words.iter().enumerate() {
            let mut reads = Reads {
                epc: sleigh.get_register_data("EPC").unwrap(),
                count: 0,
            };
            let addr = Address::new(ram.clone(), 0x1000 + i as u64 * 4);
            let mut mnemonic = Mnemonic::default();
            let decoded = sleigh.print_assembly(&mut mnemonic, &addr);
            let lifted = sleigh.one_instruction(&mut reads, &addr);
            if i == 1 && spec != "octeon3be" {
                assert!(decoded.is_err() && lifted.is_err(), "{spec} accepted {word:08x}");
                continue;
            }
            decoded.unwrap();
            lifted.unwrap();
            assert_eq!(mnemonic.0, ["eret", "eretnc"][i]);
            assert_eq!(reads.count, 1, "{spec} {word:08x}");

            let mut machine = Machine::new(spec, *word, 0);
            machine.breaks.borrow_mut().register_pcode_callback("setISAMode",
                Rc::new(RefCell::new(UseropCapture {
                    inputs: Rc::new(RefCell::new(Vec::new())),
                    old: 0,
                })),
            ).unwrap();
            let epc = 0xffff_ffff_8000_2000;
            let error_epc = 0xffff_ffff_8000_3000;
            for (levels, target, remaining) in [
                (0, epc, 0), (2, epc, 0), (4, error_epc, 0), (6, error_epc, 2),
            ] {
                let flags = 0x0040_0001;
                let next = machine.step(&[("Status", flags | levels),
                    ("EPC", epc), ("ErrorEPC", error_epc)]);
                assert_eq!(next, target, "{spec} {word:08x} levels={levels}");
                assert_eq!(machine.read("Status"), flags | remaining);
            }
        }
    }
}

#[test]
fn other_cp0_writes_keep_the_existing_handler() {
    let value = 0x1234_5678_8000_0017;
    for (spec, rd, sel) in [
        ("mips64be", 14, 0),
        ("octeon2be", 14, 1),
        ("octeon2be", 24, 1),
        ("octeon3be", 10, 1),
        ("octeon3be", 30, 1),
        ("mips64be", 31, 2),
        ("octeonbe", 31, 2),
        ("octeonplusbe", 31, 3),
        ("mips64be", 31, 0),
        ("octeon2be", 31, 1),
        ("octeonplusbe", 4, 2),
        ("octeonbe", 16, 4),
        ("octeon2be", 25, 4),
        ("octeon2be", 8, 1),
        ("octeon3be", 29, 0),
        ("mips64be", 31, 4),
        ("octeonbe", 31, 4),
        ("octeonplusbe", 31, 5),
        ("octeon2be", 31, 5),
        ("octeon3be", 31, 6),
        ("octeon3be", 30, 2),
    ] {
        let word = 0x4084_0000 | (rd << 11) | sel;
        let mut machine = Machine::new(spec, word, 0);
        let inputs = Rc::new(RefCell::new(Vec::new()));
        machine
            .breaks
            .borrow_mut()
            .register_pcode_callback(
                "setCopReg",
                Rc::new(RefCell::new(UseropCapture {
                    inputs: Rc::clone(&inputs),
                    old: 0,
                })),
            )
            .unwrap();
        machine.step(&[("a0", value)]);
        let calls = inputs.borrow();
        assert_eq!(calls.len(), 1, "{spec} {word:08x}");
        assert_eq!(calls[0][0], 0);
        assert_eq!(calls[0][2], value);
    }
}

/// GNU Octeon II encoding fields; independent callback results probe the
/// instruction boundary without implementing the atomic arithmetic again.
#[test]
fn atomic_operands_are_captured_before_aliased_outputs_and_word_results_sign_extend() {
    for spec in ["octeon2be", "octeon3be"] {
        for (word, name, width, constant) in [
            (0x7000009fu32, "octeon_fetch_add32", 4, Some(1)),
            (0x700000df, "octeon_fetch_add64", 8, Some(1)),
            (0x7000019f, "octeon_fetch_add32", 4, Some(0xffffffff)),
            (0x700001df, "octeon_fetch_add64", 8, Some(u64::MAX)),
            (0x7000029f, "octeon_exchange32", 4, Some(0xffffffff)),
            (0x700002df, "octeon_exchange64", 8, Some(u64::MAX)),
            (0x7000039f, "octeon_exchange32", 4, Some(0)),
            (0x700003df, "octeon_exchange64", 8, Some(0)),
            (0x7000049f, "octeon_fetch_add32", 4, None),
            (0x700004df, "octeon_fetch_add64", 8, None),
            (0x7000059f, "octeon_exchange32", 4, None),
            (0x700005df, "octeon_exchange64", 8, None),
        ] {
            for dest in [0u32, 4, 5, 8] {
                for source in if constant.is_some() { vec![0] } else { vec![0, 4, 5] } {
                    let mut machine = Machine::new(spec, word | (4 << 21) | (source << 16) | (dest << 11), 0);
                    let inputs = Rc::new(RefCell::new(Vec::new()));
                    let old = if width == 4 { 0x80000001 } else { 0x8000000144556677 };
                    machine.breaks.borrow_mut().register_pcode_callback(name,
                        Rc::new(RefCell::new(UseropCapture { inputs: Rc::clone(&inputs), old }))).unwrap();
                    machine.step(&[("zero",37), ("a0",0x2000), ("a1",0xfedcba9876543210), ("t0",99)]);
                    let operand = constant.unwrap_or(match source { 0 => 0, 4 => 0x2000, _ => 0xfedcba9876543210 });
                    let operand = if width == 4 { operand & 0xffffffff } else { operand };
                    assert_eq!(*inputs.borrow(), vec![vec![0x2000, operand]], "{spec} {word:08x}");
                    let expected = if width == 4 { 0xffffffff80000001 } else { old };
                    assert_eq!(machine.read("zero"), 37, "architectural zero must discard only the output");
                    for (reg, number, initial) in [("a0",4,0x2000), ("a1",5,0xfedcba9876543210), ("t0",8,99)] {
                        assert_eq!(machine.read(reg), if dest == number { expected } else { initial });
                    }
                }
            }
        }
    }
}

#[test]
fn reserved_atomic_fields_do_not_acquire_another_instruction_meaning() {
    use kuna_sleigh::translate::AssemblyEmit;
    struct Discard;
    impl AssemblyEmit for Discard {
        fn dump(&mut self, _: &Address, _: &str, _: &str) {}
    }
    for spec in ["octeonplusbe", "octeon2be", "octeon3be"] {
        for (word, reserved) in [(0x70850018u32, 6..16), (0x70850019, 6..16),
            (0x7080409f, 16..21), (0x708043df, 16..21),
            (0x7080071f, 11..21), (0x7080075f, 11..21), (0x10f, 11..26)] {
            for bit in reserved {
                let word = word | (1 << bit);
                let mut sleigh = Sleigh::new(Box::new(Bytes(word.to_be_bytes().to_vec())), Box::new(ContextInternal::new()));
                sleigh.initialize_from_sla(&read_sla(spec)).unwrap();
                let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
                assert!(sleigh.print_assembly(&mut Discard, &Address::new(ram, 0x1000)).is_err(),
                    "{spec} accepted reserved encoding {word:08x}");
            }
        }
    }
}

#[test]
fn atomic_generation_gates_never_admit_generic_save_restore() {
    use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
    use kuna_sleigh::translate::{AssemblyEmit, PcodeEmit};
    #[derive(Default)]
    struct Output {
        mnemonic: String,
        ops: usize,
    }
    impl AssemblyEmit for Output {
        fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
            self.mnemonic = mnemonic.into();
        }
    }
    impl PcodeEmit for Output {
        fn dump(&mut self, _: &Address, _: OpCode, _: Option<&VarnodeData>, _: &[VarnodeData]) {
            self.ops += 1;
        }
    }
    // GNU as -64 -march=octeon2: lai/laid/lad/ladd/las/lasd/lac/lacd,
    // laa/laad/law/lawd $8,($4)[,$5], followed by saa/saad $5,($4).
    let words = [
        0x7080409fu32,
        0x708040df,
        0x7080419f,
        0x708041df,
        0x7080429f,
        0x708042df,
        0x7080439f,
        0x708043df,
        0x7085449f,
        0x708544df,
        0x7085459f,
        0x708545df,
        0x70850018,
        0x70850019,
        0x7080609f,
        0x7085649f,
    ];
    let mnemonics = ["lai", "laid", "lad", "ladd", "las", "lasd", "lac", "lacd",
        "laa", "laad", "law", "lawd", "saa", "saad", "lai", "laa"];
    for spec in SPECS {
        let bytes = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut sleigh = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&read_sla(spec)).unwrap();
        let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
        for (i, word) in words.iter().enumerate() {
            let addr = Address::new(Rc::clone(&ram), 0x1000 + i as u64 * 4);
            let mut out = Output::default();
            let supported = if matches!(i, 12 | 13) {
                spec != "octeonbe"
            } else {
                matches!(spec, "octeon2be" | "octeon3be")
            };
            if supported {
                sleigh.print_assembly(&mut out, &addr).unwrap();
                assert_eq!(out.mnemonic, mnemonics[i], "{spec} {word:08x}");
                sleigh.one_instruction(&mut out, &addr).unwrap();
                assert!(out.ops > 0);
                continue;
            }
            assert!(
                sleigh.print_assembly(&mut out, &addr).is_err(),
                "{spec} {word:08x}: {}",
                out.mnemonic
            );
            assert!(
                sleigh.one_instruction(&mut out, &addr).is_err(),
                "{spec} {word:08x} lifted"
            );
            assert_eq!(
                out.ops, 0,
                "a rejected atomic must emit no stack side effects"
            );
        }
    }
    for (word, expected) in [(0x7080409fu32, "restore"), (0x7080609f, "save")] {
        let mut sleigh = Sleigh::new(
            Box::new(Bytes(word.to_be_bytes().to_vec())),
            Box::new(ContextInternal::new()),
        );
        sleigh.initialize_from_sla(&read_sla("mips64be")).unwrap();
        let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
        let mut out = Output::default();
        sleigh
            .print_assembly(&mut out, &Address::new(ram, 0x1000))
            .unwrap();
        assert_eq!(
            out.mnemonic, expected,
            "generic MIPS must retain its constructors"
        );
    }
}

#[test]
fn generic_mips_and_generation_boundaries_remain_distinct() {
    use kuna_sleigh::translate::AssemblyEmit;
    #[derive(Default)]
    struct Mnemonic(String);
    impl AssemblyEmit for Mnemonic {
        fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
            self.0 = mnemonic.into();
        }
    }
    for (opcode, generic, octeon) in [
        (0x32, "lwc2", "bbit0"),
        (0x36, "ldc2", "bbit032"),
        (0x3a, "swc2", "bbit1"),
        (0x3e, "sdc2", "bbit132"),
    ] {
        for (spec, expected) in [("mips64be", generic), ("octeonbe", octeon)] {
            let word: u32 = (opcode << 26) | (4 << 21) | 4;
            let mut sleigh = Sleigh::new(
                Box::new(Bytes(word.to_be_bytes().to_vec())),
                Box::new(ContextInternal::new()),
            );
            sleigh.initialize_from_sla(&read_sla(spec)).unwrap();
            let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
            let mut out = Mnemonic::default();
            sleigh
                .print_assembly(&mut out, &Address::new(ram, 0x1000))
                .unwrap();
            assert_eq!(out.0, expected);
        }
    }
    for spec in ["octeonbe", "octeonplusbe"] {
        let mut m = Machine::new(spec, 0x7c85_400a, 0);
        let address = Address::new(Rc::clone(&m.ram), 0x1000);
        let result = m
            .emulator
            .set_execute_address(&address)
            .and_then(|_| m.emulator.execute_instruction());
        assert!(
            result.is_err(),
            "{spec} must not accept an Octeon II indexed load"
        );
    }
}

#[test]
fn arithmetic_and_zero_sources_execute() {
    let values = [
        0,
        1,
        255,
        256,
        u64::MAX,
        0x8000_0000_0000_0000,
        0x1234_5678_9abc_def0,
    ];
    for spec in SPECS {
        for function in [3, 0x28, 0x2a, 0x2b] {
            for a in values {
                for b in values {
                    for zero in [false, true] {
                        let b = if zero { 0 } else { b };
                        let word = 0x7000_0000
                            | (4 << 21)
                            | (if zero { 0 } else { 5 << 16 })
                            | (8 << 11)
                            | function;
                        let mut m = Machine::new(spec, word, 0);
                        m.step(&[("a0", a), ("a1", b), ("t0", 0x55)]);
                        let expected = match function {
                            3 => a.wrapping_mul(b),
                            0x28 => (a.wrapping_add(b)) & 255,
                            0x2a => u64::from(a == b),
                            _ => u64::from(a != b),
                        };
                        assert_eq!(
                            m.read("t0"),
                            expected,
                            "{spec} f={function:x} a={a:x} b={b:x}"
                        );
                    }
                }
            }
        }
        for a in values {
            for (f, expected) in [(0x2c, (a as u32).count_ones()), (0x2d, a.count_ones())] {
                let mut m = Machine::new(spec, 0x7080_4000 | f, 0);
                m.step(&[("a0", a)]);
                assert_eq!(m.read("t0"), u64::from(expected));
            }
        }
        for imm in [-512i64, -1, 0, 511] {
            for a in [imm as u64, (imm as u64).wrapping_add(1)] {
                for f in [0x2e, 0x2f] {
                    let word = 0x7088_0000 | (((imm as u32) & 1023) << 6) | f;
                    let mut m = Machine::new(spec, word, 0);
                    m.step(&[("a0", a)]);
                    assert_eq!(m.read("t0"), u64::from((a == imm as u64) == (f == 0x2e)));
                }
            }
        }
    }
}

#[test]
fn bit_branches_sample_before_delay_slot() {
    for spec in SPECS {
        for (opcode, high, sense) in [
            (0x32, 0, false),
            (0x36, 32, false),
            (0x3a, 0, true),
            (0x3e, 32, true),
        ] {
            for bit in [0, 3, 31] {
                for set in [false, true] {
                    let value = if set { 1u64 << (bit + high) } else { 0 };
                    let word = (opcode << 26) | (4 << 21) | (bit << 16) | 4;
                    // The slot clears the tested register. Branch outcome must
                    // still use the incoming bit, and slot effects must survive.
                    let mut m = Machine::new(spec, word, 0x3404_0000);
                    assert_eq!(
                        m.step(&[("a0", value)]),
                        if set == sense { 0x1014 } else { 0x1008 }
                    );
                    assert_eq!(m.read("a0"), 0);
                }
            }
        }
    }
}

#[test]
fn bitfields_preserve_width_and_sign() {
    // GNU as: cins $8,$4,8,7 and exts $8,$4,8,7. Unequal fields
    // independently catch swapping the position and length token slices.
    for (word, input, expected) in [
        (0x7088_3a32, u64::MAX, 0xff00),
        (0x7088_3a3a, 0x8000, (-128i64) as u64),
    ] {
        let mut m = Machine::new("octeonbe", word, 0);
        m.step(&[("a0", input)]);
        assert_eq!(m.read("t0"), expected);
    }
    for spec in SPECS {
        for p in [0u32, 8, 31] {
            for len in [0u32, 7, 31] {
                for high in [0u32, 32] {
                    if p + high + len >= 64 {
                        continue;
                    }
                    for a in [0u64, u64::MAX, 0x8000, 0x8000_0000_0000] {
                        for extract in [false, true] {
                            let f = (if extract { 0x3a } else { 0x32 }) + u32::from(high != 0);
                            let mut m =
                                Machine::new(spec, 0x7088_0000 | (len << 11) | (p << 6) | f, 0);
                            m.step(&[("a0", a), ("t0", u64::MAX)]);
                            let modulus = 1u128 << (len + 1);
                            let expected = if extract {
                                let field = ((a as u128) >> (p + high)) % modulus;
                                if field >= modulus / 2 {
                                    (field as i128 - modulus as i128) as u64
                                } else {
                                    field as u64
                                }
                            } else {
                                (((a as u128) % modulus) << (p + high)) as u64
                            };
                            assert_eq!(
                                m.read("t0"),
                                expected,
                                "{spec} p={p} len={len} high={high} extract={extract}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn indexed_loads_have_correct_width_and_extension() {
    for spec in ["octeon2be", "octeon3be"] {
        for (sa, offset, expected) in [
            (0x16, 0, -128i64 as u64),
            (6, 0, 128),
            (4, 2, -32768i64 as u64),
            (0x14, 2, 32768),
            (0, 4, u64::MAX),
            (0x10, 4, 0xffff_ffff),
            (8, 0, 0x80ff_8000_ffff_ffff),
        ] {
            let mut m = Machine::new(spec, 0x7c85_400a | (sa << 6), 0);
            m.state
                .borrow_mut()
                .set_value(&m.ram, 0x2000, 8, 0x80ff_8000_ffff_ffff)
                .unwrap();
            m.step(&[("a0", 0x2000), ("a1", offset)]);
            assert_eq!(m.read("t0"), expected, "{spec} sa={sa}");
        }
    }
}

impl Machine {
    fn capture(&mut self, name: &str, old: u64) -> Rc<RefCell<Vec<Vec<u64>>>> {
        let inputs = Rc::new(RefCell::new(Vec::new()));
        self.breaks
            .borrow_mut()
            .register_pcode_callback(
                name,
                Rc::new(RefCell::new(UseropCapture {
                    inputs: Rc::clone(&inputs),
                    old,
                })),
            )
            .unwrap();
        inputs
    }
}

#[test]
fn debug_resume_address_and_mode_are_separate_from_epc_and_status() {
    let value = 0x1234_5678_8000_0004;
    for spec in SPECS {
        for write in [0x4084_c000, 0x40a4_c000] {
            for (read, expected) in [(0x4002_c000, 0xffff_ffff_8000_0004), (0x4022_c000, value)] {
                let mut machine = Machine::new(spec, write, read);
                machine.step(&[("a0", value), ("EPC", 42)]);
                machine.emulator.execute_instruction().unwrap();
                assert_eq!(machine.read("v0"), expected);
                assert_eq!(machine.read("DEPC"), value);
                assert_eq!(machine.read("EPC"), 42);
            }
        }
        let mut machine = Machine::new(spec, 0x4200_001f, 0x2402_0001);
        machine.capture("setISAMode", 0);
        assert_eq!(
            machine.step(&[
                ("Debug", 0xc010_0081),
                ("DEPC", value),
                ("Status", 6),
                ("v0", 9)
            ]),
            value
        );
        assert_eq!(machine.read("Debug"), 0x8000_0081);
        assert_eq!(machine.read("Status"), 6);
        assert_eq!(machine.read("v0"), 9);
    }
}

#[test]
fn cp0_desave_and_userlocal_keep_the_full_source() {
    let value = 0x1234_5678_8000_0001;
    for spec in SPECS {
        for (read, expected) in [(0x4002_f800, 0xffff_ffff_8000_0001), (0x4022_f800, value)] {
            let mut m = Machine::new(spec, 0x4084_f800, read);
            m.step(&[("a0", value)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(m.read("DESAVE"), value);
            assert_eq!(m.read("v0"), expected);
        }
    }
    for spec in ["octeon2be", "octeon3be"] {
        // CP0 4,2 and hardware register 29 access the same thread pointer.
        for write in [0x4084_2002, 0x40a4_2002] {
            let mut m = Machine::new(spec, write, 0x7c02_e83b);
            m.step(&[("a0", value), ("Context", 7)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(m.read("v0"), value);
            assert_eq!(m.read("UserLocal"), value);
            assert_eq!(m.read("Context"), 7);
        }
    }
}

#[test]
fn cp0_vector_base_preserves_cpu_number_and_identity_writes_are_only_events() {
    for spec in SPECS {
        for write in [0x4084_7801, 0x40a4_7801] {
            let mut m = Machine::new(spec, write, 0x4002_7801);
            m.step(&[("a0", 0xabcd_ffff_4123_4fff), ("EBase", 0xffff_ffff_8000_025a),
                ("Status", 0x0040_0000)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(m.read("EBase"), 0xffff_ffff_8123_425a);
            assert_eq!(m.read("v0"), m.read("EBase"));
        }
    }
    for (spec, rd, sel, name) in [
        ("octeonbe", 1, 0, "Random"),
        ("octeonplusbe", 8, 0, "BadVAddr"),
        ("octeon2be", 15, 0, "PRId"),
        ("octeon2be", 16, 1, "Config1"),
        ("octeon3be", 16, 3, "Config3"),
        ("octeon3be", 8, 1, "BadInstr"),
        ("octeon3be", 8, 2, "BadInstrP"),
    ] {
        let key = rd << 11 | sel;
        for (write, expected) in [(0x4080_0000, 0), (0x40a4_0000, u64::MAX)] {
            let mut m = Machine::new(spec, write | key, 0x4000_0000 | key);
            let calls = m.capture("octeon_cp0_readonly_write", 0);
            m.step(&[("zero", 37), ("a0", u64::MAX), (name, 0x1234)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(*calls.borrow(), [vec![u64::from(rd), u64::from(sel), expected]]);
            assert_eq!(m.read(name), 0x1234);
            assert_eq!(m.read("zero"), 37);
        }
    }
}

#[test]
fn cp0_selected_controls_sample_the_applied_value() {
    // Use a distinct callback result to test the slot and event routing
    // independently of the hardware's implemented fields.
    let accepted = 0x1234_5678_8000_0001;
    for (spec, rd, sel, register) in [
        ("octeonbe", 5, 1, "PageGrain"),
        ("octeonplusbe", 18, 1, "WatchLo1"),
        ("octeon2be", 16, 4, "Config4"),
        ("octeon2be", 29, 2, "DTagHi"),
        ("octeon3be", 25, 5, "PerfCount2"),
        ("octeon3be", 27, 2, "ICacheDebug"),
    ] {
        let key = rd << 11 | sel;
        for write in [0x4084_0000, 0x40a4_0000] {
            let mut m = Machine::new(spec, write | key, 0x4022_0000 | key);
            let calls = m.capture("octeon_cp0_write", accepted);
            m.step(&[("a0", u64::MAX)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(*calls.borrow(), [vec![u64::from(rd), u64::from(sel), u64::MAX]]);
            assert_eq!(m.read(register), accepted);
            assert_eq!(m.read("v0"), accepted);
        }
    }
}

#[test]
fn cp0_reads_use_the_applied_value_and_tlb_writes_sample_the_selected_slot() {
    for spec in SPECS {
        for (rd, name) in [
            (0, "Index"),
            (2, "EntryLo0"),
            (3, "EntryLo1"),
            (5, "PageMask"),
            (7, "HWREna"),
            (9, "Count"),
            (11, "Compare"),
            (13, "Cause"),
        ] {
            let mut m = Machine::new(spec, 0x4084_0000 | rd << 11, 0x4002_0000 | rd << 11);
            let calls = m.capture("octeon_cp0_write", 0x8000_0020);
            m.step(&[("a0", u64::MAX)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(*calls.borrow(), [vec![u64::from(rd), 0, u64::MAX]]);
            assert_eq!(m.read(name), 0x8000_0020);
            assert_eq!(m.read("v0"), 0xffff_ffff_8000_0020);
        }
        for (op, name, index) in [(2, "octeon_tlbwi", 5), (6, "octeon_tlbwr", 11)] {
            let mut m = Machine::new(spec, 0x40a4_5000, 0x4200_0000 | op);
            let writes = m.capture("octeon_entryhi_write", 0x4003);
            let calls = m.capture(name, 0);
            m.step(&[
                ("Index", 5),
                ("Random", 11),
                ("EntryLo0", 7),
                ("EntryLo1", 9),
                ("PageMask", 0),
                ("a0", 0x4103),
            ]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(*writes.borrow(), [vec![0x4103]]);
            assert_eq!(*calls.borrow(), [vec![index, 0x4003, 7, 9, 0]]);
        }
    }
}

#[test]
fn cp2_ports_retain_all_bits_and_zero_discards_only_the_result() {
    for spec in SPECS {
        for port in [0, 0x7fff, 0x8000, 0xffff] {
            for rt in [0, 4] {
                let fields = rt << 16 | port;
                let mut m = Machine::new(spec, 0x48a0_0000 | fields, 0x4820_0000 | fields);
                let writes = m.capture("octeon_cp2_write64", 0);
                let reads = m.capture("octeon_cp2_read64", 0x8000_0000_1234_5678);
                m.step(&[("zero", 37), ("a0", u64::MAX)]);
                m.emulator.execute_instruction().unwrap();
                let source = if rt == 0 { 0 } else { u64::MAX };
                assert_eq!(*writes.borrow(), [vec![u64::from(port), source]]);
                assert_eq!(*reads.borrow(), [vec![u64::from(port)]]);
                assert_eq!(m.read("zero"), 37);
                assert_eq!(
                    m.read("a0"),
                    if rt == 0 {
                        u64::MAX
                    } else {
                        0x8000_0000_1234_5678
                    }
                );
            }
        }
    }
}

#[test]
fn cache_and_hazard_operations_are_events_even_without_a_memory_bank_at_the_address() {
    for spec in SPECS {
        for (word, name, expected) in [
            (0xbc9f_8000, "octeon_cache", vec![0x1_0000_0000, 31]),
            (0xcc00_ffff, "octeon_pref", vec![u64::MAX, 0]),
            (0x049f_7fff, "octeon_synci", vec![0x1_0000_ffff]),
            (0x43ff_ffe0, "octeon_wait", vec![0x7ffff]),
            (0xc0, "octeon_ehb", vec![]),
        ] {
            let mut m = Machine::new(spec, word, word);
            let calls = m.capture(name, 0);
            m.step(&[("zero", 37), ("a0", 0x1_0000_8000)]);
            m.emulator.execute_instruction().unwrap();
            assert_eq!(*calls.borrow(), [expected.clone(), expected]);
        }
    }
}

#[test]
fn guest_transfers_use_a_separate_bank_and_the_instruction_width() {
    for (field, expected) in [(0, 0xffff_ffff_8000_0001), (0x100, 0x1234_5678_8000_0001)] {
        let mut m = Machine::new("octeon3be", 0x4064_7200 | field, 0x4062_7000 | field);
        let writes = m.capture("octeon_guest_cp0_write", 0);
        let reads = m.capture("octeon_guest_cp0_read", 0x1234_5678_8000_0001);
        m.step(&[("a0", u64::MAX), ("EPC", 42)]);
        m.emulator.execute_instruction().unwrap();
        assert_eq!(*writes.borrow(), [vec![14, 0, u64::MAX]]);
        assert_eq!(*reads.borrow(), [vec![14, 0]]);
        assert_eq!(m.read("EPC"), 42);
        assert_eq!(m.read("v0"), expected);
    }
    for op in [9, 10, 11, 12, 14, 16] {
        let mut m = Machine::new("octeon3be", 0x4200_0000 | op, 0x421f_f828);
        let tlb = m.capture("octeon_guest_tlb", 0);
        let call = m.capture("octeon_hypcall", 0);
        m.step(&[("Status", 42)]);
        m.emulator.execute_instruction().unwrap();
        assert_eq!(*tlb.borrow(), [vec![u64::from(op)]]);
        assert_eq!(*call.borrow(), [vec![1023]]);
        assert_eq!(m.read("Status"), 42);
    }
}

#[test]
fn generic_cop2_forms_and_reserved_system_fields_do_not_leak_into_octeon() {
    use kuna_sleigh::translate::AssemblyEmit;
    #[derive(Default)]
    struct Name(String);
    impl AssemblyEmit for Name {
        fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
            self.0 = mnemonic.into();
        }
    }
    // GNU Octeon accepts DMFC2 and DMTC2. Its other CP2 transfer,
    // branch and function encodings are not generic MIPS operations.
    let cases = [
        (0x4802_0000u32, "mfc2", ""),
        (0x4822_ffff, "dmfc2", "dmfc2"),
        (0x4842_0000, "cfc2", ""),
        (0x4862_ffff, "mfhc2", ""),
        (0x4882_0000, "mtc2", ""),
        (0x48a2_0000, "dmtc2", "dmtc2"),
        (0x48c2_0000, "ctc2", ""),
        (0x48e2_ffff, "mthc2", ""),
        (0x4900_0000, "bc2f", ""),
        (0x4bff_ffff, "cop2", ""),
        (0x4200_0003, "tlbinv", ""),
        (0x4200_0004, "tlbinvf", ""),
        (0x4200_0042, "", ""),
        (0x4084_c008, "", ""),
        (0x4002_7809, "", ""),
        (0x4022_f808, "", ""),
        (0x4084_200a, "", ""),
        (0x40a4_9009, "", ""),
        (0x4200_0010, "rfe", "tlbgp"),
        (0x4064_2907, "", "dmfgc0"),
        (0x4064_290f, "", ""),
        (0x421f_f828, "", "hypcall"),
    ];
    for spec in SPECS.into_iter().chain(["mips64be"]) {
        let bytes = cases
            .iter()
            .flat_map(|(word, _, _)| word.to_be_bytes())
            .collect();
        let mut sleigh = Sleigh::new(Box::new(Bytes(bytes)), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&read_sla(spec)).unwrap();
        let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
        for (i, (word, generic, octeon)) in cases.iter().enumerate() {
            let expected = match spec {
                "mips64be" => *generic,
                "octeon3be" => *octeon,
                _ if matches!(*octeon, "dmfc2" | "dmtc2") => *octeon,
                _ => "",
            };
            let mut name = Name::default();
            let at = Address::new(Rc::clone(&ram), 0x1000 + 4 * i as u64);
            assert_eq!(
                sleigh.print_assembly(&mut name, &at).is_ok(),
                !expected.is_empty(),
                "{spec} {word:08x}"
            );
            assert_eq!(name.0, expected, "{spec} {word:08x}");
        }
    }
}

#[test]
fn local_counter_and_cache_commands_have_distinct_neighbors() {
    for spec in SPECS {
        let value = 0x1234_5678_8000_0001;
        let mut m = Machine::new(spec, 0x40a4_4806, 0x7c02_f83b);
        let calls = m.capture("octeon_cp0_write", value);
        m.step(&[("a0", value), ("Count", 42)]);
        m.emulator.execute_instruction().unwrap();
        assert_eq!(*calls.borrow(), [vec![9, 6, value]]);
        assert_eq!(m.read("CVMCount"), value);
        assert_eq!(m.read("v0"), value);
        assert_eq!(m.read("Count"), 42);
        for (op, register, args) in [
            (0x40a4_4807, "CVMCtl", vec![9, 7, value]),
            (0x40a4_5806, "PowThrottle", vec![11, 6, value]),
            (0x40a4_5807, "CVMMemCtl", vec![value]),
        ] {
            let mut m = Machine::new(spec, op, 0);
            let name = if args.len() == 1 { "octeon_memctl_write" } else { "octeon_cp0_write" };
            let calls = m.capture(name, 0x1234);
            m.step(&[("a0", value)]);
            assert_eq!(*calls.borrow(), [args]);
            assert_eq!(m.read(register), 0x1234);
        }
        for hint in 28..=31 {
            let mut m = Machine::new(spec, 0xcc80_0008 | hint << 16, 0);
            let name = if matches!(hint, 29 | 30) { "octeon_pref_block" } else { "octeon_pref" };
            let calls = m.capture(name, 0);
            m.step(&[("a0", 0x1000)]);
            assert_eq!(*calls.borrow(), [vec![0x1008, u64::from(hint)]]);
        }
    }
}
