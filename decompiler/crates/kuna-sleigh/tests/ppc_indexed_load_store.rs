//! Synthetic byte-reversed, reserving and cache-inhibited indexed loads and stores, checked by
//! running their p-code on known registers and memory.
use kuna_base::space::{spacetype, AddrSpace, RegisterLookup};
use kuna_base::{address::Address, error::KunaResult};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    loadimage::LoadImage,
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit},
};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc};

struct Bytes(Vec<u8>);
impl LoadImage for Bytes {
    fn get_file_name(&self) -> &str {
        "synthetic-ppc-indexed"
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

#[derive(Default)]
struct Mnemonic(String);
impl AssemblyEmit for Mnemonic {
    fn dump(&mut self, _: &Address, mnemonic: &str, _: &str) {
        self.0 = mnemonic.to_string();
    }
}

/// Runs straight-line p-code. Bytes never written read as 0.
struct Machine {
    ram: Rc<AddrSpace>,
    state: BTreeMap<(i32, u64), u8>,
    stored: Option<(u64, u32)>,
}

impl Machine {
    fn read(&self, v: &VarnodeData) -> u64 {
        let space = v.space.as_ref().unwrap();
        if space.get_type() == spacetype::IPTR_CONSTANT {
            return v.offset;
        }
        (0..v.size as u64).fold(0, |value, i| {
            let at = if space.is_big_endian() { i } else { v.size as u64 - 1 - i };
            let byte = self.state.get(&(space.get_index(), v.offset + at)).copied().unwrap_or(0);
            value << 8 | byte as u64
        })
    }

    fn write(&mut self, v: &VarnodeData, value: u64) {
        let space = v.space.as_ref().unwrap();
        for i in 0..v.size as u64 {
            let at = if space.is_big_endian() { v.size as u64 - 1 - i } else { i };
            self.state.insert((space.get_index(), v.offset + at), (value >> (8 * i)) as u8);
        }
    }

    fn memory(&self, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(&self.ram)), offset, size }
    }
}

impl PcodeEmit for Machine {
    fn dump(&mut self, _: &Address, code: OpCode, out: Option<&VarnodeData>, vars: &[VarnodeData]) {
        let arg = |i: usize| self.read(&vars[i]);
        let value = match code {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => arg(0),
            OpCode::CPUI_INT_ADD => arg(0).wrapping_add(arg(1)),
            OpCode::CPUI_INT_OR => arg(0) | arg(1),
            OpCode::CPUI_INT_LEFT => arg(0) << arg(1),
            OpCode::CPUI_SUBPIECE => arg(0) >> (8 * arg(1)),
            OpCode::CPUI_LOAD => self.read(&self.memory(arg(1), out.unwrap().size)),
            OpCode::CPUI_STORE => {
                let (offset, size) = (arg(1), vars[2].size);
                let value = arg(2);
                self.stored = Some((offset, size));
                let target = self.memory(offset, size);
                return self.write(&target, value);
            }
            other => panic!("unexpected p-code op {other:?}"),
        };
        self.write(out.unwrap(), value);
    }
}

const RS: u64 = 0x1122_3344_5566_7788;
const BASE: u64 = 0x2000;
const INDEX: u64 = 0x40;

/// Runs `word` and returns the mnemonic, r3, r4 and the address and bytes of a store.
fn run(spec: &str, word: u32) -> (String, u64, u64, Option<(u64, Vec<u8>)>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join(format!("specs/Ghidra/Processors/PowerPC/data/languages/{spec}.sla"))).unwrap();
    let bytes = if spec.ends_with("_le") { word.to_le_bytes() } else { word.to_be_bytes() };
    let mut sleigh = Sleigh::new(Box::new(Bytes(Vec::new())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    sleigh.set_loader(Box::new(Bytes(bytes.to_vec())));
    let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
    let addr = Address::new(Rc::clone(&ram), 0x1000);
    let mut asm = Mnemonic::default();
    assert_eq!(sleigh.print_assembly(&mut asm, &addr).unwrap(), 4, "{word:x}, {spec}");
    let register = |name: &str| {
        let reg = sleigh.get_register(name).unwrap();
        VarnodeData { space: reg.space.clone(), offset: reg.offset, size: reg.size }
    };
    let mut machine = Machine { ram, state: BTreeMap::new(), stored: None };
    for (name, value) in [("r0", 0x7000), ("r3", RS), ("r4", BASE), ("r5", INDEX)] {
        machine.write(&register(name), value);
    }
    for i in 0..8 {
        machine.write(&machine.memory(BASE + INDEX + i, 1), 0x81 + i);
        machine.write(&machine.memory(INDEX + i, 1), 0x91 + i);
    }
    let (r3, r4) = (register("r3"), register("r4"));
    assert_eq!(sleigh.one_instruction(&mut machine, &addr).unwrap(), 4, "{word:x}, {spec}");
    let stored = machine.stored.map(|(offset, size)| {
        (offset, (0..size as u64).map(|i| machine.read(&machine.memory(offset + i, 1)) as u8).collect())
    });
    (asm.0, machine.read(&r3), machine.read(&r4), stored)
}

/// `op r3,r4,r5`, or `op r3,0,r5` without a base register.
fn encode(xop: u32, base: bool) -> u32 {
    31 << 26 | 3 << 21 | if base { 4 << 16 } else { 0 } | 5 << 11 | xop << 1
}

fn check_load(spec: &str, mnemonic: &str, xop: u32, size: usize, reversed: bool) {
    for (base, first) in [(true, 0x81u64), (false, 0x91)] {
        let mut bytes: Vec<u64> = (first..first + size as u64).collect();
        if spec.ends_with("_le") != reversed {
            bytes.reverse();
        }
        let expected = bytes.iter().fold(0, |value, byte| value << 8 | byte);
        let (name, r3, r4, stored) = run(spec, encode(xop, base));
        assert_eq!(name, mnemonic, "{spec}");
        assert_eq!(r3, expected, "{mnemonic}, {spec}: {r3:#x} for {expected:#x}");
        assert_eq!(r4, BASE, "{mnemonic}, {spec}: the base register changed");
        assert_eq!(stored, None, "{mnemonic}, {spec}");
    }
}

#[test]
fn byte_reversed_loads_reverse_the_language_byte_order() {
    for spec in ["ppc_32_be", "ppc_32_le", "ppc_32_e500_be", "ppc_32_e500_le", "ppc_64_be", "ppc_64_le", "ppc_64_isa_le"] {
        check_load(spec, "lhbrx", 790, 2, true);
        check_load(spec, "lwbrx", 534, 4, true);
    }
}

#[test]
fn reserving_and_cache_inhibited_accesses_keep_their_size_and_base_register() {
    for spec in ["ppc_64_isa_be", "ppc_64_isa_le", "ppc_64_isa_altivec_be", "ppc_64_isa_altivec_le"] {
        for (mnemonic, xop, size) in [
            ("lbarx", 52, 1),
            ("lharx", 116, 2),
            ("lbzcix", 853, 1),
            ("lhzcix", 821, 2),
            ("lwzcix", 789, 4),
            ("ldcix", 885, 8),
        ] {
            check_load(spec, mnemonic, xop, size, false);
        }
        for (mnemonic, xop, size) in [("stbcix", 981, 1), ("sthcix", 949, 2), ("stwcix", 917, 4), ("stdcix", 1013, 8)] {
            let mut bytes = RS.to_be_bytes()[8 - size..].to_vec();
            if spec.ends_with("_le") {
                bytes.reverse();
            }
            for (base, offset) in [(true, BASE + INDEX), (false, INDEX)] {
                let (name, r3, r4, stored) = run(spec, encode(xop, base));
                assert_eq!(name, mnemonic, "{spec}");
                assert_eq!(stored, Some((offset, bytes.clone())), "{mnemonic}, {spec}");
                assert_eq!((r3, r4), (RS, BASE), "{mnemonic}, {spec}: a register changed");
            }
        }
    }
}
