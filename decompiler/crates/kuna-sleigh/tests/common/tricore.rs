//! Runs one TriCore instruction through its p-code.
use std::{cell::RefCell, path::PathBuf, rc::Rc};

use kuna_base::address::Address;
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::RawLoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};

/// Every bit of PSW that an arithmetic instruction can set.
const STATUS: [(&str, u64); 5] = [("C", 1 << 31), ("V", 1 << 30), ("SV", 1 << 29), ("AV", 1 << 28), ("SAV", 1 << 27)];

pub type Values = &'static [(&'static str, u64)];

/// An instruction, its encoding, the registers before and after it, and the
/// status flags before and after it. A name such as `0xd00000c0` in the values
/// after it is a word of memory.
pub type Case = (&'static str, &'static [u8], Values, Values, &'static str, &'static str);

fn status(names: &str) -> u64 {
    names.split_whitespace().map(|name| STATUS.iter().find(|(flag, _)| *flag == name).unwrap().1).sum()
}

/// `memory` holds words at 0xd00000c0.
pub fn check(cases: &[Case], memory: &[u32]) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/tricore/data/languages/tricore.sla")).unwrap();
    for &(name, code, before, after, set, expected) in cases {
        let image = RawLoadImage::from_bytes(name, [code, &[0; 16]].concat());
        let mut sleigh = Sleigh::new(Box::new(image), Box::new(ContextInternal::new()));
        sleigh.initialize_from_sla(&sla).unwrap();
        let manager = sleigh.base().manager_rc();
        let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
        let trans: Rc<dyn Translate> = Rc::new(sleigh);
        let mut state = MemoryState::new(Rc::clone(&trans));
        for space in ["ram", "register", "unique"] {
            let space = Rc::clone(manager.get_space_by_name(space).unwrap());
            state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(space, 8, 64, 512, None))));
        }
        for (word, at) in memory.iter().zip((0xd000_00c0u64..).step_by(4)) {
            state.set_value(&ram, at, 4, u64::from(*word)).unwrap();
        }
        for (register, value) in before {
            state.set_value_by_name(register, *value).unwrap();
        }
        state.set_value_by_name("PSW", status(set)).unwrap();
        let state = Rc::new(RefCell::new(state));
        let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
        let mut cpu = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
        cpu.set_execute_address(&Address::new(Rc::clone(&ram), 0)).unwrap();
        cpu.execute_instruction().unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let state = state.borrow();
        for (register, value) in after {
            let found = match register.strip_prefix("0x") {
                Some(at) => state.get_value(&ram, u64::from_str_radix(at, 16).unwrap(), 4).unwrap(),
                None => state.get_value_by_name(register).unwrap(),
            };
            assert_eq!(found, *value, "{name} {before:x?}: {register} = {found:#x}, not {value:#x}");
        }
        let flags = state.get_value_by_name("PSW").unwrap();
        for (flag, bit) in STATUS {
            assert_eq!(flags & bit != 0, status(expected) & bit != 0, "{name} {before:x?}: PSW.{flag}");
        }
    }
}
