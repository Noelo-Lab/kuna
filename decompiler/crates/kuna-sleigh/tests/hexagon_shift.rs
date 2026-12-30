//! Hexagon shifts, rotates, bit operations and bitfields on one input each.
//! Expected values are from qemu-hexagon.
use kuna_base::{address::Address, error::KunaResult};
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    globalcontext::ContextInternal,
    loadimage::RawLoadImage,
    memstate::{MemoryHashOverlay, MemoryState},
    sleigh::Sleigh,
    translate::Translate,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

/// `register` after one word, run with r1:0, r3:2, the count in r3 or r4, and a
/// field width of 12 in r5.
fn execute(sla: &[u8], word: u32, count: u64, register: &str) -> KunaResult<u64> {
    // The emulator fetches the next instruction after the last step.
    let bytes = [word, 0x7f00c000].into_iter().flat_map(u32::to_le_bytes).collect();
    let mut sleigh = Sleigh::new(Box::new(RawLoadImage::from_bytes("word", bytes)), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(sla)?;
    let manager = sleigh.base().manager_rc();
    let start = Address::new(Rc::clone(manager.get_space_by_name("ram").unwrap()), 0);
    let trans: Rc<dyn Translate> = Rc::new(sleigh);
    let mut state = MemoryState::new(Rc::clone(&trans));
    for name in ["ram", "register", "unique"] {
        let space = Rc::clone(manager.get_space_by_name(name).unwrap());
        state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(space, 8, 64, 64, None))));
    }
    // Bits 12:8 hold Rt. Only r3 is a count and a source.
    let r3 = if word >> 8 & 31 == 3 { count } else { 0x9abcdef0 };
    for (name, value) in
        [("R0", 0x11223344), ("R1", 0x55667788), ("R2", 0x80f1e2d3), ("R3", r3), ("R4", count), ("R5", 12), ("P1", 0)]
    {
        state.set_value_by_name(name, value)?;
    }
    let state = Rc::new(RefCell::new(state));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    emulator.set_execute_address(&start)?;
    emulator.execute_instruction()?;
    let value = state.borrow().get_value_by_name(register);
    value
}

#[test]
fn shifts_and_bitfields_match_qemu() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/Hexagon/data/languages/hexagon.sla")).unwrap();
    // 0x7c is -4 in the seven bits of a count, and 0x104 is 4.
    let cases: &[(u32, &str, &[(u64, u64)])] = &[
        // r1 = asl(r2,r3)
        (0xc642c381, "R1", &[(0x4, 0x0f1e2d30), (0x7c, 0xf80f1e2d), (0x104, 0x0f1e2d30), (0x28, 0x00000000)]),
        // r1 = asr(r2,r3)
        (0xc642c301, "R1", &[(0x4, 0xf80f1e2d), (0x7c, 0x0f1e2d30), (0x104, 0xf80f1e2d), (0x28, 0xffffffff)]),
        // r1 = lsl(r2,r3)
        (0xc642c3c1, "R1", &[(0x4, 0x0f1e2d30), (0x7c, 0x080f1e2d), (0x104, 0x0f1e2d30), (0x28, 0x00000000)]),
        // r1 = lsr(r2,r3)
        (0xc642c341, "R1", &[(0x4, 0x080f1e2d), (0x7c, 0x0f1e2d30), (0x104, 0x080f1e2d), (0x28, 0x00000000)]),
        // r1 += asl(r2,r3)
        (0xccc2c381, "R1", &[(0x4, 0x6484a4b8), (0x7c, 0x4d7595b5), (0x104, 0x6484a4b8), (0x28, 0x55667788)]),
        // r1 = lsl(#-5,r3)
        (0xc69dc3e1, "R1", &[(0x4, 0xffffffb0), (0x7c, 0x0fffffff), (0x104, 0xffffffb0), (0x28, 0x00000000)]),
        // r1 = setbit(r2,r3)
        (0xc682c301, "R1", &[(0x4, 0x80f1e2d3), (0x7c, 0x80f1e2d3), (0x104, 0x80f1e2d3), (0x28, 0x80f1e2d3)]),
        // r1 = clrbit(r2,r3)
        (0xc682c341, "R1", &[(0x4, 0x80f1e2c3), (0x7c, 0x80f1e2d3), (0x104, 0x80f1e2c3), (0x28, 0x80f1e2d3)]),
        // r1 = togglebit(r2,r3)
        (0xc682c381, "R1", &[(0x4, 0x80f1e2c3), (0x7c, 0x80f1e2d3), (0x104, 0x80f1e2c3), (0x28, 0x80f1e2d3)]),
        // p1 = tstbit(r2,r3)
        (0xc702c301, "P1", &[(0x4, 0xff), (0x7c, 0x0), (0x104, 0xff), (0x28, 0x0)]),
        // p1 = !tstbit(r2,r3)
        (0xc722c301, "P1", &[(0x4, 0x0), (0x7c, 0xff), (0x104, 0x0), (0x28, 0xff)]),
        // r1 = rol(r2,#7)
        (0x8c02c761, "R1", &[(0x4, 0x78f169c0)]),
        // r1 = extract(r2,#8,#24)
        (0x8de2c801, "R1", &[(0x4, 0xffffff80)]),
        // r1 = extract(r2,r5:4)
        (0xc902c441, "R1", &[(0x4, 0xfffffe2d), (0x7c, 0xfffffd30), (0x104, 0xfffffe2d), (0x28, 0x00000000)]),
        // r1 = extractu(r2,r5:4)
        (0xc902c401, "R1", &[(0x4, 0x00000e2d), (0x7c, 0x00000d30), (0x104, 0x00000e2d), (0x28, 0x00000000)]),
        // r1 = insert(r2,r5:4)
        (0xc802c401, "R1", &[(0x4, 0x55662d38), (0x7c, 0x00000000), (0x104, 0x55662d38), (0x28, 0x55667788)]),
        // r1:0 &= lsl(r3:2,r4)
        (
            0xcb42c4c0,
            "R1R0",
            &[(0x4, 0x0144670801022100), (0x7c, 0x0122458800021204), (0x104, 0x0144670801022100), (0x28, 0x5162530000000000)],
        ),
        // r1:0 = asr(r3:2,r4)
        (
            0xc382c400,
            "R1R0",
            &[(0x4, 0xf9abcdef080f1e2d), (0x7c, 0xabcdef080f1e2d30), (0x104, 0xf9abcdef080f1e2d), (0x28, 0xffffffffff9abcde)],
        ),
        // r1:0 = vasrh(r3:2,r4)
        (
            0xc342c400,
            "R1R0",
            &[(0x4, 0xf9abfdeff80ffe2d), (0x7c, 0xabc0ef000f102d30), (0x104, 0xf9abfdeff80ffe2d), (0x28, 0xffffffffffffffff)],
        ),
        // r1:0 = vasrw(r3:2,r4)
        (
            0xc302c400,
            "R1R0",
            &[(0x4, 0xf9abcdeff80f1e2d), (0x7c, 0xabcdef000f1e2d30), (0x104, 0xf9abcdeff80f1e2d), (0x28, 0xffffffffffffffff)],
        ),
        // r1 = vasrw(r3:2,r4)
        (0xc502c441, "R1", &[(0x4, 0xcdef1e2d), (0x7c, 0xef002d30), (0x104, 0xcdef1e2d), (0x28, 0xffffffff)]),
        // r1:0 = vaslh(r3:2,r4)
        (
            0xc342c480,
            "R1R0",
            &[(0x4, 0xabc0ef000f102d30), (0x7c, 0xf9abfdeff80ffe2d), (0x104, 0xabc0ef000f102d30), (0x28, 0x0000000000000000)],
        ),
        // r1:0 = rol(r3:2,#14)
        (0x8002ce60, "R1R0", &[(0x4, 0x37bc203c78b4e6af)]),
        // r1:0 = extract(r3:2,#32,#16)
        (0x8a42e000, "R1R0", &[(0x4, 0xffffffffdef080f1)]),
        // r1:0 = insert(r3:2,r5:4)
        (
            0xca02c400,
            "R1R0",
            &[(0x4, 0x5566778811222d34), (0x7c, 0x0000000000000000), (0x104, 0x5566778811222d34), (0x28, 0x5562d38811223344)],
        ),
        // r1:0 = extract(r3:2,r5:4)
        (
            0xc1c2c480,
            "R1R0",
            &[(0x4, 0xfffffffffffffe2d), (0x7c, 0xfffffffffffffd30), (0x104, 0xfffffffffffffe2d), (0x28, 0xfffffffffffffcde)],
        ),
        // r1:0 = vasrh(r3:2,#0):raw
        (0x8022c000, "R1R0", &[(0x4, 0xcd5eef78c079f16a)]),
        // r1 = mask(#5,#3)
        (0x8d00e561, "R1", &[(0x4, 0x000000f8)]),
    ];
    let mut wrong = Vec::new();
    for &(word, register, results) in cases {
        for &(count, expected) in results {
            let actual = execute(&sla, word, count, register).unwrap();
            if actual != expected {
                wrong.push(format!("{word:#x} by {count:#x}: {actual:#x}, not {expected:#x}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
