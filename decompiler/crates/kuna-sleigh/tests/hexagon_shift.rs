//! Hexagon scalar instructions, each on a few fixed inputs.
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

/// The registers `wanted` after the packet `words`, run on `inputs`.
fn execute(sla: &[u8], words: &[u32], inputs: &[(&str, u64)], wanted: &[&str]) -> KunaResult<Vec<u64>> {
    // The emulator fetches the next instruction after the last step.
    let bytes = words.iter().copied().chain([0x7f00c000]).flat_map(u32::to_le_bytes).collect();
    let mut sleigh = Sleigh::new(Box::new(RawLoadImage::from_bytes("", Vec::new())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(sla)?;
    let manager = sleigh.base().manager_rc();
    let ram = Rc::clone(manager.get_space_by_name("ram").unwrap());
    let mut image = RawLoadImage::from_bytes("words", bytes);
    image.attach_to_space(Rc::clone(&ram));
    sleigh.set_loader(Box::new(image));
    let start = Address::new(ram, 0);
    let trans: Rc<dyn Translate> = Rc::new(sleigh);
    let mut state = MemoryState::new(Rc::clone(&trans));
    for name in ["ram", "register", "unique"] {
        let space = Rc::clone(manager.get_space_by_name(name).unwrap());
        state.set_memory_bank(Rc::new(RefCell::new(MemoryHashOverlay::new(space, 8, 64, 64, None))));
    }
    for &(name, value) in inputs {
        state.set_value_by_name(name, value)?;
    }
    let state = Rc::new(RefCell::new(state));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut emulator = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    emulator.set_execute_address(&start)?;
    for _ in words {
        emulator.execute_instruction()?;
    }
    let state = state.borrow();
    wanted.iter().map(|name| state.get_value_by_name(name)).collect()
}

fn hexagon_sla() -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    std::fs::read(root.join("specs/Ghidra/Processors/Hexagon/data/languages/hexagon.sla")).unwrap()
}

#[test]
fn shifts_and_bitfields_match_qemu() {
    let sla = hexagon_sla();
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
            // r1:0, r3:2, the count in r3 or r4, and a field width of 12 in r5. Bits
            // 12:8 hold Rt. Only r3 is a count and a source.
            let r3 = if word >> 8 & 31 == 3 { count } else { 0x9abcdef0 };
            let inputs =
                [("R0", 0x11223344), ("R1", 0x55667788), ("R2", 0x80f1e2d3), ("R3", r3), ("R4", count), ("R5", 12), ("P1", 0)];
            let actual = execute(&sla, &[word], &inputs, &[register]).unwrap()[0];
            if actual != expected {
                wrong.push(format!("{word:#x} by {count:#x}: {actual:#x}, not {expected:#x}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// (packet, r1:0 and p3:0 after it)
type Case = (&'static [u32], u64, u64);

fn check(cases: &[Case]) {
    let sla = hexagon_sla();
    let inputs = [
        ("R0", 0x11223344),
        ("R1", 0x95667788),
        ("R2", 0x80f1e2d3),
        ("R3", 0x9abcdef0),
        ("R4", 0x7ffe8001),
        ("R5", 0xc3d4e5f6),
        ("R6", 0xa5c3),
        ("R7", 0x17),
        ("P0", 0x5a),
        ("P1", 0x3c),
        ("P2", 0xf1),
        ("P3", 0x81),
    ];
    let mut wrong = Vec::new();
    for &(words, pair, predicates) in cases {
        match execute(&sla, words, &inputs, &["R1R0", "P0", "P1", "P2", "P3"]) {
            Ok(after) => {
                let bytes = after[1..].iter().rev().fold(0, |all, byte| all << 8 | byte);
                if (after[0], bytes) != (pair, predicates) {
                    wrong.push(format!("{words:x?}: {:#x} {bytes:#x}, not {pair:#x} {predicates:#x}", after[0]));
                }
            }
            Err(error) => wrong.push(format!("{words:x?}: {error:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn products_averages_carries_and_predicates_match_qemu() {
    check(&[
        // r1 = mpy(r2.h,r3.l):rnd
        (&[0xec22c341], 0x10695ff011223344, 0x81f13c5a),
        // r1 = mpy(r2.l,r3.h):<<1:rnd
        (&[0xeca2c321], 0x171581e811223344, 0x81f13c5a),
        // r1:0 = mpy(r2.h,r3.h):rnd
        (&[0xe422c360], 0x0000000032432afc, 0x81f13c5a),
        // r1:0 = mpy(r2.l,r3.h):<<1:rnd
        (&[0xe4a2c320], 0x00000000171581e8, 0x81f13c5a),
        // r1 = mpyu(r2.h,r3.l):<<1
        (&[0xecc2c341], 0xe093bfe011223344, 0x81f13c5a),
        // r1:0 += mpyu(r2.l,r3.h):<<1
        (&[0xe6c2c320], 0x956677892355352c, 0x81f13c5a),
        // r1 = -mpyi(r2,#200)
        (&[0xe082d901], 0x4306cb2811223344, 0x81f13c5a),
        // r1 -= add(r2,#-2)
        (&[0xe282dfc1], 0x147494b711223344, 0x81f13c5a),
        // r1:0 = packhl(r2,r3)
        (&[0xf582c300], 0x80f19abce2d3def0, 0x81f13c5a),
        // r1:0 = mask(p2)
        (&[0x8600c200], 0xffffffff000000ff, 0x81f13c5a),
        // r1 = or(#3,asl(r1,#5))
        (&[0xde01c52a], 0xaccef10311223344, 0x81f13c5a),
        // r1 = or(#3,lsr(r1,#5))
        (&[0xde01c53a], 0x04ab33bf11223344, 0x81f13c5a),
        // r1 = vavgh(r2,r3)
        (&[0xf702c301], 0x8dd6e0e111223344, 0x81f13c5a),
        // r1 = vavgh(r2,r3):rnd
        (&[0xf722c301], 0x8dd7e0e211223344, 0x81f13c5a),
        // r1 = vnavgh(r3,r2)
        (&[0xf762c301], 0x0ce5fe0e11223344, 0x81f13c5a),
        // r1:0 = vavgh(r3:2,r5:4)
        (&[0xd342c440], 0xaf48e2730077b16a, 0x81f13c5a),
        // r1:0 = vavgh(r3:2,r5:4):rnd
        (&[0xd342c460], 0xaf48e2730078b16a, 0x81f13c5a),
        // r1:0 = vnavgh(r5:4,r3:2)
        (&[0xd382c400], 0x148c03837f86ce97, 0x81f13c5a),
        // r1:0 = vnavgw(r5:4,r3:2)
        (&[0xd382c460], 0x148c03837f864e97, 0x81f13c5a),
        // r1 = tableidxh(r2,#5,#3):raw
        (&[0x8742c3a1], 0x9566779a11223344, 0x81f13c5a),
        // r1 = tableidxw(r2,#5,#3):raw
        (&[0x8782c3a1], 0x956677d811223344, 0x81f13c5a),
        // r1 = tableidxd(r2,#5,#3):raw
        (&[0x87c2c3a1], 0x9566775811223344, 0x81f13c5a),
        // r1:0 = add(r3:2,r5:4,p3):carry
        (&[0xc2c2c460], 0x5e91c4e700f062d5, 0xfff13c5a),
        // r1:0 = sub(r3:2,r5:4,p3):carry
        (&[0xc2e2c460], 0xd6e7f8fa00f362d2, 0x00f13c5a),
        // r1:0 = add(r3:2,r5:4,p0):carry
        (&[0xc2c2c400], 0x5e91c4e700f062d4, 0x81f13cff),
        // r1:0 = sub(r3:2,r5:4,p0):carry
        (&[0xc2e2c400], 0xd6e7f8fa00f362d1, 0x81f13c00),
        // r1 = p3:0
        (&[0x6a04c001], 0x81f13c5a11223344, 0x81f13c5a),
        // p3:0 = r2
        (&[0x6222c004], 0x9566778811223344, 0x80f1e2d3),
        // r1:0 = vraddub(r3:2,r5:4)
        (&[0xe842c420], 0x0000069600000524, 0x81f13c5a),
        // r1:0 += vraddub(r3:2,r5:4)
        (&[0xea42c420], 0x95667e1e11223868, 0x81f13c5a),
        // r1:0 += vmpybsu(r2,r3)
        (&[0xe7c2c320], 0x48666c84f71e0914, 0x81f13c5a),
        // r1:0 += vmpybu(r2,r3)
        (&[0xe782c320], 0xe2662884d51ef914, 0x81f13c5a),
        // p0 = and(p1,!p2)
        (&[0x6b62c100], 0x9566778811223344, 0x81f13c0c),
        // p0 = or(p1,!p2)
        (&[0x6be2c100], 0x9566778811223344, 0x81f13c3e),
        // p1 = and(p3,!p1)
        (&[0x6b61c301], 0x9566778811223344, 0x81f1815a),
        // r1:0 = vavgh(r3:2,r5:4):crnd
        (&[0xd342c480], 0xaf48e2730078b16a, 0x81f13c5a),
        // r1:0 = vavgw(r3:2,r5:4)
        (&[0xd362c400], 0xaf48e2730078316a, 0x81f13c5a),
        // r1:0 = vavguw(r3:2,r5:4)
        (&[0xd362c460], 0xaf48e2738078316a, 0x81f13c5a),
        // r1:0 = vavguw(r3:2,r5:4):rnd
        (&[0xd362c480], 0xaf48e2738078316a, 0x81f13c5a),
        // r1:0 = vavguh(r3:2,r5:4)
        (&[0xd342c4a0], 0xaf48e2738077b16a, 0x81f13c5a),
        // r1:0 = vavguh(r3:2,r5:4):rnd
        (&[0xd342c4c0], 0xaf48e2738078b16a, 0x81f13c5a),
        // r1:0 = vavgub(r3:2,r5:4)
        (&[0xd342c400], 0xaec8e1f37ff7b16a, 0x81f13c5a),
        // r1:0 = vavgub(r3:2,r5:4):rnd
        (&[0xd342c420], 0xafc8e2f380f8b16a, 0x81f13c5a),
        // r1:0 = vavgw(r3:2,r5:4):rnd
        (&[0xd362c420], 0xaf48e2730078316a, 0x81f13c5a),
        // r1:0 = vavgw(r3:2,r5:4):crnd
        (&[0xd362c440], 0xaf48e2730078316a, 0x81f13c5a),
    ]);
}

#[test]
fn unpacking_loads_match_qemu() {
    let sla = hexagon_sla();
    // memd(r2+#0) = r5:4 comes before each load.
    let cases: &[(&[u32], u64)] = &[
        // r1:0 = memb_fifo(r2+#1)
        (&[0x9082c020], 0xe255667788112233),
        // r1:0 = memh_fifo(r2+#2)
        (&[0x9042c020], 0x80f1556677881122),
        // r1 = memubh(r2+#2)
        (&[0x9062c021], 0x008000f111223344),
        // r1:0 = memubh(r2+#4)
        (&[0x90a2c020], 0x009a00bc00de0070),
        // r1 = membh(r2+#2)
        (&[0x9022c021], 0xff80fff111223344),
        // r1:0 = membh(r2+#4)
        (&[0x90e2c020], 0xff9affbcffde0070),
        // r1:0 = membh(r3<<#1+##0x800100)
        (&[0x84004, 0x9ce3d080], 0xff80fff1ffe2ffd3),
    ];
    let inputs = [("R1R0", 0x5566778811223344), ("R2", 0x800100), ("R3", 0), ("R5R4", 0x9abcde7080f1e2d3)];
    let mut wrong = Vec::new();
    for &(load, expected) in cases {
        let words: Vec<u32> = [0xa1c2c400].iter().chain(load).copied().collect();
        let actual = execute(&sla, &words, &inputs, &["R1R0"]).unwrap()[0];
        if actual != expected {
            wrong.push(format!("{load:x?}: {actual:#x}, not {expected:#x}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Two instructions of a packet have different conditions, and the pointer
/// follows the condition of its own load.
#[test]
fn an_address_advances_under_the_condition_of_its_instruction() {
    let sla = hexagon_sla();
    // { if (p1) r3 = add(r4,r5); if (!p2) r6 = memw(r17++#4) }
    let words = [0xfb044523, 0x9b91ec26];
    for (p1, p2, r17) in [(0xff, 0xff, 0x100), (0xff, 0, 0x104), (0, 0xff, 0x100), (0, 0, 0x104)] {
        let inputs = [("P1", p1), ("P2", p2), ("R3", 7), ("R4", 1), ("R5", 2), ("R6", 9), ("R17", 0x100)];
        let r3 = if p1 == 0 { 7 } else { 3 };
        let r6 = if p2 == 0 { 0 } else { 9 };
        assert_eq!(execute(&sla, &words, &inputs, &["R3", "R6", "R17"]).unwrap(), [r3, r6, r17], "{p1} {p2}");
    }
}
