use std::rc::Rc;

use super::*;
use crate::dtype::TypeFactoryImpl;
use crate::p6_variables::funcdata_spacebase::spacebase_tests::{build_fd, reg_addr};

#[test]
fn an_expression_too_deep_to_type_counts_as_signed() {
    let mut fd = build_fd();
    let input = fd.new_varnode(4, &reg_addr(&fd, 0x100), None);
    let mut top = fd.set_input_varnode(input).expect("an input");
    let chain: Vec<_> = (0..2 * DEPTH)
        .map(|_| {
            let op = fd.new_op(1, reg_addr(&fd, 0x1000));
            fd.op_set_opcode_code(op, OpCode::CPUI_INT_NEGATE);
            fd.op_set_input(op, top, 0).expect("the operand");
            top = fd.new_unique_out(4, op).expect("the result");
            (top, op)
        })
        .collect();
    let strat = CastStrategyC::new(Rc::new(TypeFactoryImpl::new()));
    let mut typed = |(vn, op): (VarnodeId, OpId)| c_int(&mut fd, &strat, vn, op);
    assert_eq!(typed(chain[DEPTH as usize - 1]), Some((true, 4)));
    assert_eq!(typed(chain[2 * DEPTH as usize - 1]), Some((false, 4)));
}
