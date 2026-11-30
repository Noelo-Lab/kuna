use super::*;

#[test]
fn apply_parses_each_value_and_reports() {
    assert_eq!(OptionChainAssoc.apply("tree").unwrap().0, ChainAssoc::Tree);
    let (mode, msg) = OptionChainAssoc.apply("flat").unwrap();
    assert_eq!(mode, ChainAssoc::Flat);
    assert_eq!(msg, "Short-circuit chain grouping set to flat");
    assert_eq!(OptionChainAssoc.apply("").unwrap().0, ChainAssoc::Flat);
    assert!(OptionChainAssoc.apply("on").is_err());
    assert_eq!(OptionChainAssoc::NAME, "chainassoc");
    assert_eq!(ChainAssoc::default(), ChainAssoc::Flat);
}

fn rpn(tok: &'static OpToken, visited: i32) -> ReversePolish {
    ReversePolish { tok, visited, paren: false, op: None, id: 0, id2: 0 }
}

#[test]
fn only_a_same_operator_right_operand_is_a_chain_continuation() {
    use tokens::{BINARY_PLUS, BOOLEAN_AND, BOOLEAN_OR};
    assert!(same_chain_right(&rpn(&BOOLEAN_AND, 1), &BOOLEAN_AND));
    assert!(same_chain_right(&rpn(&BOOLEAN_OR, 1), &BOOLEAN_OR));
    assert!(!same_chain_right(&rpn(&BOOLEAN_AND, 0), &BOOLEAN_AND));
    assert!(!same_chain_right(&rpn(&BOOLEAN_AND, 1), &BOOLEAN_OR));
    assert!(!same_chain_right(&rpn(&BOOLEAN_OR, 1), &BOOLEAN_AND));
    assert!(!same_chain_right(&rpn(&BINARY_PLUS, 1), &BINARY_PLUS));
}

#[test]
fn an_operand_next_to_the_chain_operator_is_parenthesized_only_when_it_binds_looser() {
    use tokens::{
        ASSIGNMENT, BOOLEAN_AND, BOOLEAN_NOT, BOOLEAN_OR, COMMA, CONDITIONAL, EQUAL, FUNCTION_CALL, LESS_THAN,
        TYPECAST,
    };
    for same in [&BOOLEAN_AND, &BOOLEAN_OR] {
        assert!(!chain_operand_paren(same, same));
        for tighter in [&EQUAL, &LESS_THAN, &BOOLEAN_NOT, &TYPECAST, &FUNCTION_CALL] {
            assert!(!chain_operand_paren(same, tighter), "{} {}", same.print1, tighter.print1);
        }
        for looser in [&CONDITIONAL, &ASSIGNMENT, &COMMA] {
            assert!(chain_operand_paren(same, looser), "{} {}", same.print1, looser.print1);
        }
    }
    assert!(chain_operand_paren(&BOOLEAN_AND, &BOOLEAN_OR));
    assert!(!chain_operand_paren(&BOOLEAN_OR, &BOOLEAN_AND));
}

/// Evaluate `a && (b && c)` or `(a && b) && c` (`||` when `or`) the way C
/// does, logging which operands were read.
fn eval(vals: [bool; 3], or: bool, right_nested: bool, log: &mut Vec<usize>) -> bool {
    let mut read = |i: usize| {
        log.push(i);
        vals[i]
    };
    let op = |l: bool, r: &mut dyn FnMut() -> bool| if or { l || r() } else { l && r() };
    if right_nested {
        let a = read(0);
        op(a, &mut || {
            let b = read(1);
            op(b, &mut || read(2))
        })
    } else {
        let a = read(0);
        let ab = op(a, &mut || read(1));
        op(ab, &mut || read(2))
    }
}

#[test]
fn both_groupings_read_the_same_operands_in_the_same_order_and_agree() {
    for or in [false, true] {
        for bits in 0..8u8 {
            let vals = [bits & 1 != 0, bits & 2 != 0, bits & 4 != 0];
            let (mut nested, mut flat) = (Vec::new(), Vec::new());
            let r1 = eval(vals, or, true, &mut nested);
            let r2 = eval(vals, or, false, &mut flat);
            assert_eq!((r1, &nested), (r2, &flat), "or={or} vals={vals:?}");
        }
    }
}

#[test]
fn a_clause_that_kept_its_parentheses_drops_them_only_for_the_same_operator() {
    use tokens::{BOOLEAN_AND, BOOLEAN_NOT, BOOLEAN_OR, EQUAL, LESS_EQUAL};
    let clause = ChainSlot { tok: &BOOLEAN_AND, clause: true };
    assert!(!clause.paren(&BOOLEAN_AND));
    for other in [&BOOLEAN_OR, &EQUAL, &LESS_EQUAL, &BOOLEAN_NOT] {
        assert!(clause.paren(other), "{}", other.print1);
    }
    let bare = ChainSlot { tok: &BOOLEAN_AND, clause: false };
    assert!(!bare.paren(&BOOLEAN_AND) && !bare.paren(&EQUAL) && bare.paren(&BOOLEAN_OR));
}
