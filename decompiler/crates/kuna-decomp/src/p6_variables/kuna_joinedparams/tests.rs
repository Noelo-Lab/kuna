use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, JoinSpace, UniqueSpace, VarnodeStorage,
};

use super::{in_registers, last_storage};
use crate::fspec::ParameterPieces;

fn manager() -> AddrSpaceManager {
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    for (index, name) in [(2, "register"), (3, "DATA")] {
        let space = AddrSpace::new(
            spacetype::IPTR_PROCESSOR, name, false, 2, 1, index, addrspace_flags::hasphysical, 0, 0,
        );
        manager.insert_space(Rc::new(space)).unwrap();
    }
    manager.insert_space(Rc::new(JoinSpace::new(4, false))).unwrap();
    manager
}

fn at(manager: &AddrSpaceManager, space: &str, offset: u64) -> Address {
    Address::new(Rc::clone(manager.get_space_by_name(space).unwrap()), offset)
}

fn piece(addr: &Address, flags: u32) -> ParameterPieces {
    ParameterPieces { addr: addr.clone(), type_: None, flags }
}

/// The storage of the next argument says something only behind the function's own list.
#[test]
fn another_layout_in_front_proves_nothing_about_the_last_argument() {
    let m = manager();
    let [a0, a1, a2] = [0, 8, 16].map(|offset| at(&m, "register", offset));
    let result = piece(&Address::new_invalid(), 0);
    let list = |flags: [u32; 3]| {
        vec![result.clone(), piece(&a0, flags[0]), piece(&a1, flags[1]), piece(&a2, flags[2])]
    };
    let plain = list([0; 3]);
    assert_eq!(last_storage(&plain, &[a0.clone(), a1.clone()]), Some(&a2));
    // A parameter in another register, too few and too many of them.
    assert_eq!(last_storage(&plain, &[a0.clone(), a2.clone()]), None);
    assert_eq!(last_storage(&plain, &[a0.clone()]), None);
    assert_eq!(last_storage(&plain, &[a0.clone(), a1.clone(), a2.clone()]), None);
    // Passed as a pointer to it, or beside a hidden one.
    assert_eq!(last_storage(&list([0, 1, 0]), &[a0.clone(), a1.clone()]), None);
    assert_eq!(last_storage(&list([0, 0, 1]), &[a0.clone(), a1.clone()]), None);
    // No storage at all.
    let mut none = plain;
    none[3].addr = Address::new_invalid();
    assert_eq!(last_storage(&none, &[a0, a1]), None);
    assert_eq!(last_storage(&[result], &[]), None);
    assert_eq!(last_storage(&[], &[]), None);
}

#[test]
fn a_pair_is_in_registers_only_with_both_halves() {
    let m = manager();
    let half = |space: &str, offset| VarnodeStorage {
        space: Some(Rc::clone(m.get_space_by_name(space).unwrap())), offset, size: 4,
    };
    let join = |pieces: Vec<VarnodeStorage>| m.find_add_join(&pieces, 0).unwrap().get_unified().get_addr();
    assert!(in_registers(&m, &at(&m, "register", 0)));
    assert!(in_registers(&m, &join(vec![half("register", 8), half("register", 0)])));
    assert!(!in_registers(&m, &join(vec![half("DATA", 6), half("register", 0)])));
    assert!(!in_registers(&m, &at(&m, "DATA", 6)));
    assert!(!in_registers(&m, &Address::new_invalid()));
}
