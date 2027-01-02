use super::*;
use crate::context::ArchContext;
use kuna_base::address::Address;
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use std::rc::Rc;

fn expression(fd: &mut Funcdata, code: OpCode, size: i32, inputs: &[VarnodeId]) -> VarnodeId {
    let op = fd.new_op(inputs.len() as i32, fd.get_address().clone());
    fd.op_set_opcode_code(op, code);
    for (i, &v) in inputs.iter().enumerate() {
        fd.op_set_input(op, v, i as i32).unwrap();
    }
    let root = fd.bblocks_ref().root.unwrap();
    let block = fd.bblocks_ref().sub_block(root, 0).unwrap();
    fd.op_insert(op, block, None);
    fd.new_unique_out(size, op).unwrap()
}

#[derive(Debug, PartialEq)]
enum Case {
    Exact,
    SmallBound,
    DifferentMask,
    DifferentOverflow,
    ReversedGuard,
    NotBoolean,
    PartialMask,
    NonzeroComparison,
    OtherShift,
}

#[test]
fn only_the_matching_limiter_preserves_zero() {
    use Case::*;
    for case in [Exact, SmallBound, DifferentMask, DifferentOverflow, ReversedGuard, NotBoolean, PartialMask, NonzeroComparison, OtherShift] {
        let mut spaces = AddrSpaceManager::new();
        spaces.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        spaces.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1));
        spaces.insert_space(Rc::clone(&ram)).unwrap();
        let entry = Address::new(ram.clone(), 0x1000);
        let mut fd = Funcdata::new("test", "test", Rc::new(ArchContext::new(spaces)), entry, 0x1000_0000, 0x40).unwrap();
        let root = fd.bblocks_ref().root.unwrap();
        fd.bblocks_mut().new_block_basic(root);
        let x = fd.new_varnode(5, &Address::new(ram, 0), None);
        let x = fd.set_input_varnode(x).unwrap();
        let eight = fd.new_constant(2, 8);
        let raw = expression(&mut fd, CPUI_INT_LEFT, 5, &[x, eight]);
        let offset = fd.new_constant(4, 0);
        let low = expression(&mut fd, CPUI_SUBPIECE, 4, &[raw, offset]);
        let signed = expression(&mut fd, CPUI_INT_SEXT, 5, &[low]);
        let tested = if case == DifferentOverflow { x } else { raw };
        let cmp = if case == ReversedGuard { CPUI_INT_EQUAL } else { CPUI_INT_NOTEQUAL };
        let over = expression(&mut fd, cmp, 1, &[signed, tested]);
        let enable = fd.new_constant(1, 1);
        let guard = if case == NotBoolean { CPUI_BOOL_OR } else { CPUI_BOOL_AND };
        let active = expression(&mut fd, guard, 1, &[over, enable]);
        let extended = expression(&mut fd, CPUI_INT_ZEXT, 5, &[active]);
        let factor = fd.new_constant(5, if case == PartialMask { 0x80_0000_0000 } else { 0xff_ffff_ffff });
        let mask = expression(&mut fd, CPUI_INT_MULT, 5, &[extended, factor]);
        let inverse = expression(&mut fd, CPUI_INT_NEGATE, 5, &[mask]);
        let keep = expression(&mut fd, CPUI_INT_AND, 5, &[raw, inverse]);
        let maximum = fd.new_constant(5, if case == SmallBound { 127 } else { 0x7fff_ffff });
        let upper = if case == DifferentMask { inverse } else { mask };
        let clip = expression(&mut fd, CPUI_INT_AND, 5, &[maximum, upper]);
        let limited = expression(&mut fd, CPUI_INT_OR, 5, &[keep, clip]);
        let count = fd.new_constant(2, if case == OtherShift { 9 } else { 8 });
        let result = expression(&mut fd, CPUI_INT_SRIGHT, 5, &[limited, count]);
        let rhs = fd.new_constant(5, u64::from(case == NonzeroComparison));
        let comparison = expression(&mut fd, CPUI_INT_EQUAL, 1, &[result, rhs]);
        let op = fd.vbank().get(comparison).unwrap().get_def().unwrap();
        assert_eq!(Zero.apply_op(op, &mut fd), i32::from(case == Exact), "{case:?}");
        let lhs = fd.obank().get(op).unwrap().get_in(0).unwrap();
        if case == Exact {
            let cut = fd.vbank().get(lhs).unwrap();
            assert_eq!(cut.get_size(), 4);
            let read = fd.obank().get(cut.get_def().unwrap()).unwrap();
            assert_eq!(read.code(), CPUI_SUBPIECE);
            assert_eq!(read.get_in(0), Some(x));
        } else {
            assert_eq!(lhs, result);
        }
    }
}
