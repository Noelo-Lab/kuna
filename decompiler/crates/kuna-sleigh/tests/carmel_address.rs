use std::{cell::RefCell, rc::Rc};

use crate::carmel_machine;

use kuna_base::address::Address;
use kuna_sleigh::{
    emulate::{BreakTableCallBack, Emulate, EmulatePcodeCache},
    translate::Translate,
};

#[test]
fn source_windows_and_stack_visibility_across_a_call() {
    // r2 == r0+1 || r3 == r1+rn1; r4 == sp || call 8 {1};
    // r5 == sp || r6 == r2; skipped pair; r0++, r1++ || r1 = 6;
    // r0 == r1 || r0 == r2. At 14, three uses of one bank.
    let words = [
        0x2c38a0u32, 0x2c38d2, 0x2c3e08, 0x2b2032, 0x2c3e0a, 0x2c3984,
        0x310000, 0x2bec00, 0x2c8140, 0x31020c, 0x2c3802, 0x2c3804,
        0x2bec00, 0x2bec00, 0x2c8140, 0x2c38a6,
        // link(r3, -4) || r4 == r3; r5 == sp; nop.
        0x2c47f8, 0x2c3906, 0x2c3e0a, 0x2bec00,
        0x2bec00, 0x2bec00,
        // leave(r3); r4 == r3; a0l = r3; r6 == r3.
        0x2c5806, 0x2bec00, 0x2c3906, 0x2bec00,
        0x31a006, 0x2bec00, 0x2c3986, 0x2bec00,
        // push(r6); nop; pop(rn0); three reads of rn0.
        0x30270c, 0x2bec00, 0x2bec00, 0x2bec00,
        0x302610, 0x2bec00, 0x31a010, 0x2bec00,
        0x31a010, 0x2bec00, 0x31a010, 0x2bec00,
        0x2bec00, 0x2bec00,
        // Unsupported partner, then a frame save and data read on one bank.
        0x2c5806, 0x2c3906, 0x2c47f8, 0x31a006, 0x31a006, 0x2c47f8,
        // Different banks: link(r3,-4) || a0l = r6.
        0x2c47f8, 0x31a00c, 0x2bec00, 0x2bec00, 0x2bec00, 0x2bec00,
    ];
    let bytes = words.into_iter().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect();
    let sleigh = carmel_machine::program(bytes, &[]);
    let manager = sleigh.base().manager_rc();
    let code = Rc::clone(manager.get_space_by_name("CODE").unwrap());
    let mut memory = carmel_machine::memory(&sleigh, &["unique", "register", "DATA"]);
    let trans: Rc<dyn Translate> = sleigh;
    let data = Rc::clone(manager.get_space_by_name("DATA").unwrap());
    for word in 0x1fe..=0x200 {
        memory.set_value(&data, word * 2, 2, 0x7654).unwrap();
    }
    let state = Rc::new(RefCell::new(memory));
    let breaks = Rc::new(RefCell::new(BreakTableCallBack::new(Rc::clone(&trans))));
    let mut cpu = EmulatePcodeCache::new(trans, manager, Rc::clone(&state), breaks);
    // r0 wraps within six words at 0x100. Adding two high bits with
    // reversed carry takes 0x8000 + 0x8000 to 0x4000.
    for (reg, value) in [
        ("r0", 0x105), ("rm0", 5), ("r1", 0x8000), ("rn1", 0x8000),
        ("pacfg", 6), ("sp", 0x200), ("r2", 0x1111), ("r3", 0x2222),
        ("wbReadyN", 0), ("wbYoungN", 0), ("rn0", 0x1234),
        ("d2P0", 0), ("d2P1", 0), ("d2P2", 0),
    ] {
        state.borrow_mut().set_value_by_name(reg, value).unwrap();
    }
    let get = |name: &str| state.borrow().get_value_by_name(name).unwrap();
    let word = |at: u64| state.borrow().get_value(&data, at * 2, 2).unwrap();
    cpu.set_execute_address(&Address::new(Rc::clone(&code), 0)).unwrap();
    cpu.execute_instruction().unwrap();
    assert_eq!((get("r2"), get("r3")), (0x100, 0x4000));
    assert_eq!((get("r0"), get("r1")), (0x105, 0x8000));
    cpu.execute_instruction().unwrap();
    assert_eq!(cpu.get_execute_address().get_offset(), 8 * 3);
    assert_eq!((get("r4"), get("r5"), get("r6")), (0x200, 0x1fe, 0x100));
    assert_eq!((word(0x1ff), word(0x200)), (6, 0));
    cpu.execute_instruction().unwrap();
    assert_eq!((get("r0"), get("r1")), (0x100, 0xffff));
    cpu.execute_instruction().unwrap();
    assert_eq!(get("r0"), 0xffff);
    assert!(matches!(
        cpu.set_execute_address(&Address::new(Rc::clone(&code), 14 * 3)),
        Err(kuna_base::error::KunaError::Unimpl { .. })
    ));
    cpu.set_execute_address(&Address::new(Rc::clone(&code), 16 * 3)).unwrap();
    cpu.execute_instruction().unwrap();
    assert_eq!((get("r3"), get("r4"), get("sp")), (0x1fd, 0x4000, 0x1fa));
    assert_eq!(word(0x1fe), 0x7654);
    cpu.execute_instruction().unwrap();
    assert_eq!((get("r5"), word(0x1fe)), (0x1fa, 0x7654));
    cpu.execute_instruction().unwrap();
    assert_eq!((word(0x1fe), word(0x1ff)), (0x4000, 6));
    cpu.execute_instruction().unwrap();
    assert_eq!(get("sp"), 0x1fe);
    cpu.execute_instruction().unwrap();
    assert_eq!(get("r4"), 0x1fd);
    cpu.execute_instruction().unwrap();
    assert_eq!(get("a0l"), 0x1fd);
    cpu.execute_instruction().unwrap();
    assert_eq!(get("r6"), 0x4000);
    for _ in 0..3 {
        cpu.execute_instruction().unwrap();
    }
    assert_eq!(get("sp"), 0x1fe);
    for expected in [0x1234, 0x1234, 0x4000] {
        cpu.execute_instruction().unwrap();
        assert_eq!(get("a0l"), expected);
    }
    for at in [44, 46, 48] {
        assert!(matches!(
            cpu.set_execute_address(&Address::new(Rc::clone(&code), at * 3)),
            Err(kuna_base::error::KunaError::Unimpl { .. })
        ));
    }
    state.borrow_mut().set_value_by_name("r6", 0x8123).unwrap();
    cpu.set_execute_address(&Address::new(code, 50 * 3)).unwrap();
    cpu.execute_instruction().unwrap();
    assert_eq!((get("a0l"), get("sp")), (0x8123, 0x1fa));
}
