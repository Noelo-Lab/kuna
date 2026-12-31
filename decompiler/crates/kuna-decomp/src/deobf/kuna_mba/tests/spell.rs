use super::super::formulas::{literal, Formulas};
use super::*;

const WIDTH: i32 = 4;

fn written(s: &Sample, tree: &Tree, e: ExprId) -> String {
    let arena = &tree.algebra.arena;
    match arena.node(e) {
        Node::Const(c) => {
            let signed = c as u32 as i32;
            if signed < 0 {
                format!("-{:x}", signed.unsigned_abs())
            } else {
                format!("{signed:x}")
            }
        }
        Node::Leaf(_) => s.show(tree.values[&e]),
        Node::Not(a) => format!("~{}", written(s, tree, a)),
        Node::Shr(a, by) => format!("({} >> {by})", written(s, tree, a)),
        Node::Shl(a, by) => format!("({} << {by})", written(s, tree, a)),
        Node::Amount(_) | Node::ShiftBy(..) => unreachable!("these trees shift by constants"),
        Node::Bin(BinOp::Mul, a, _) if arena.is_negation(e) => format!("-{}", written(s, tree, a)),
        Node::Bin(op, a, b) => {
            let symbol = match op {
                BinOp::Add => '+',
                BinOp::Mul => '*',
                BinOp::And => '&',
                BinOp::Or => '|',
                BinOp::Xor => '^',
            };
            format!("({} {symbol} {})", written(s, tree, a), written(s, tree, b))
        }
    }
}

impl Sample {
    fn respelled(&mut self, root: VarnodeId) -> Option<String> {
        let vars = self.vars.clone();
        check(
            &mut self.fd,
            &mut RuleMba::spelling("analysis"),
            root,
            &vars,
        )?;
        Some(self.show(root))
    }
}

fn spelled(text: &str) -> String {
    let mut s = Sample::new(WIDTH, 4);
    let root = s.build(text);
    let mut tree = Tree::new(WIDTH, Method::Full);
    let e = tree.import(&s.fd, root, 0).expect("a tree");
    let best = tree.algebra.shortest_spelling(e);
    assert!(tree.algebra.printed_size(best) <= tree.algebra.printed_size(e));
    written(&s, &tree, best)
}

#[track_caller]
fn assert_spelled(cases: &[(&str, &str)]) {
    let wrong: Vec<String> = cases
        .iter()
        .map(|&(text, wanted)| (text, wanted, spelled(text)))
        .filter(|(_, wanted, got)| wanted != got)
        .map(|(text, wanted, got)| format!("{text}: want {wanted}, got {got}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_common_factor_is_taken_out() {
    assert_spelled(&[
        ("a * b + (c - a * d)", "(c + (a * (b + -d)))"),
        ("a * #a + a * b * #a", "((a * ~b) * -a)"),
        ("a * b * #3 + a * b * #fffffffe", "(a * b)"),
        ("a * a * #1b + a + b - a * a * #1b", "(a + b)"),
        ("a * b + a * #3 + b * #3 + #9", "((b + 3) * (a + 3))"),
    ]);
}

#[test]
fn a_constant_joins_the_complement_of_a_term_with_its_multiplier() {
    assert_spelled(&[
        ("(a & b) * #3 + #3", "(~(a & b) * -3)"),
        ("(a & b) * #3 + #2", "(((a & b) * 3) + 2)"),
        ("(a ^ b) + a + #1", "((a ^ b) + -~a)"),
        ("a * b - c - #1", "((a * b) + ~c)"),
        ("a + b + #1", "((a + b) + 1)"),
        ("#0 - a * a - #1", "~(a * a)"),
        ("(a | b) ^ ~(c + #1)", "((a | b) ^ ~(c + 1))"),
        ("(a | b) ^ ~(c - #1)", "((a | b) ^ -c)"),
    ]);
}

#[test]
fn a_bitwise_term_has_its_shortest_formula() {
    assert_spelled(&[
        ("a ^ (a | b)", "(b & ~a)"),
        ("(a & b) - a", "((a & b) + -a)"),
        ("a | ~(a | b)", "(a | ~b)"),
        ("a & (b ^ (b | c)) & d", "(d & (a & (c & ~b)))"),
    ]);
}

#[test]
fn a_complemented_sum_is_a_negation() {
    assert_spelled(&[
        ("(a * #2 & (a - #1)) - a", "((a * 2) | -a)"),
        ("a + (b | ~(a + #1)) + #1", "((b & (a + 1)) + -1)"),
    ]);
}

#[test]
fn a_flip_under_a_mask_and_a_constant_beside_it_are_one_constant() {
    assert_spelled(&[
        ("((a ^ #14) & #f4) + #3", "((a & f4) ^ 17)"),
        ("((a ^ #14) & #f4) + #4", "(((a ^ 14) & f4) + 4)"),
    ]);
}

#[test]
fn a_formula_computes_its_table_and_none_is_shorter() {
    for members in 1..=3 {
        let sizes = [1, 2, 1, 2, 1, 2];
        let formulas = Formulas::of(members, &sizes);
        let every = ((1u32 << (1 << members)) - 1) as u16;
        for table in 1..every {
            let size = formulas.size(table);
            let complement = formulas.size(!table & every);
            assert!(size <= complement + 1 && complement <= size + 1);
            let below = match (literal(members, table), formulas.step(table)) {
                (Some((_, complemented)), _) => 1 + u32::from(complemented),
                (None, Some((op, a, b))) => {
                    assert_eq!(op.apply(a.into(), b.into()) as u16, table);
                    1 + formulas.size(a) + formulas.size(b)
                }
                (None, None) => 1 + complement,
            };
            assert_eq!(size, below, "{table:#x} of {members}");
        }
    }
}

fn random_tree(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId], depth: u32) -> ExprId {
    if depth == 0 || rng.below(6) == 0 {
        let i = rng.below(leaves.len() as u64 + 1) as usize;
        return match leaves.get(i) {
            Some(&leaf) => leaf,
            None => arena.constant([1, 15, 2, rng.next()][rng.below(4) as usize]),
        };
    }
    let a = random_tree(arena, rng, leaves, depth - 1);
    match rng.below(9) {
        0 => arena.not(a),
        1 => {
            let coef = [15, 2, 3, 14][rng.below(4) as usize];
            arena.scaled(a, coef)
        }
        i => {
            let b = random_tree(arena, rng, leaves, depth - 1);
            let op = [
                BinOp::Add,
                BinOp::Add,
                BinOp::Add,
                BinOp::Mul,
                BinOp::And,
                BinOp::Or,
                BinOp::Xor,
            ][i as usize - 2];
            arena.bin(op, a, b)
        }
    }
}

#[test]
fn every_spelling_is_the_same_function_and_no_longer() {
    let mut rng = Rng(0x7e57_5be1_1ab1_e5ed);
    let mut shorter = 0;
    for round in 0..12_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = match round % 4 {
            0 => random_linear(&mut algebra.arena, &mut rng, &leaves),
            1 => random_product(&mut algebra.arena, &mut rng, &leaves),
            _ => random_tree(&mut algebra.arena, &mut rng, &leaves, 4),
        };
        let g = algebra.shortest_spelling(f);
        assert!(
            agree_everywhere(&algebra.arena, f, g),
            "{} and {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, g)
        );
        let (before, after) = (algebra.printed_size(f), algebra.printed_size(g));
        assert!(after <= before);
        shorter += usize::from(after < before);
    }
    assert!(shorter > 5_000, "{shorter} shorter");
}

#[test]
fn a_spelling_over_three_inputs_is_the_same_function() {
    let mut rng = Rng(0x0dd5_ba11_c0de_f00d);
    for _ in 0..1_500 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [0; 3].map(|_| algebra.arena.leaf());
        let f = random_tree(&mut algebra.arena, &mut rng, &leaves, 4);
        let g = algebra.shortest_spelling(f);
        let agree = (0..4096u64).all(|row| {
            let inputs = [row & 0xf, row >> 4 & 0xf, row >> 8];
            evaluate(&algebra.arena, f, &inputs, 0xf) == evaluate(&algebra.arena, g, &inputs, 0xf)
        });
        assert!(
            f == g || agree,
            "{} and {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, g)
        );
    }
}

#[test]
fn a_kept_value_is_read_and_not_respelled() {
    let mut s = Sample::new(WIDTH, 3);
    let kept = s.build("a ^ (a | b)");
    let c = s.vars[2];
    let root = s.op(CPUI_INT_ADD, &[kept, c]);
    s.op(CPUI_INT_MULT, &[kept, c]);
    let mut tree = Tree::new(WIDTH, Method::Full);
    let e = tree.import(&s.fd, root, 0).expect("a tree");
    let dying = tree.dying(&s.fd, root);
    tree.prefer_survivors(&s.fd, &dying);
    assert_eq!(tree.algebra.shortest_spelling(e), e);
}

#[test]
fn an_address_stays_as_the_source_wrote_it() {
    for (is_address, shown) in [
        (false, Some("(~(a & b) * #fffffffffffffff8)")),
        (true, None),
    ] {
        let mut s = Sample::new(8, 2);
        s.fd.kuna_mba_rewrote = true;
        let root = s.build("(a & b) * #8 + #8");
        if is_address {
            let space = s.fd.new_constant(8, 0);
            insert(&mut s.fd, s.anchor, CPUI_LOAD, 4, &[space, root]);
        }
        assert_eq!(s.respelled(root).as_deref(), shown);
    }
}

#[test]
fn a_function_that_was_never_rewritten_keeps_its_factors() {
    for (rewrote, shown) in [(false, None), (true, Some("((b + c) * a)"))] {
        let mut s = Sample::new(WIDTH, 3);
        s.fd.kuna_mba_rewrote = rewrote;
        let root = s.build("a * b + a * c");
        assert_eq!(s.respelled(root).as_deref(), shown);
    }
}

#[test]
fn spelling_waits_until_the_last_phase_finds_nothing_to_shorten() {
    let mut s = Sample::new(WIDTH, 2);
    s.fd.kuna_mba_rewrote = true;
    let vars = s.vars.clone();
    let cancels = s.build("(a | b) - (a & b)");
    let other = s.build("a * b + a * #3");
    let mut last = RuleMba::last("analysis");
    let mut spelling = RuleMba::spelling("analysis");
    assert!(check(&mut s.fd, &mut last, cancels, &vars).is_some());
    assert!(check(&mut s.fd, &mut spelling, other, &vars).is_none());
    assert!(check(&mut s.fd, &mut last, other, &vars).is_none());
    assert!(check(&mut s.fd, &mut spelling, other, &vars).is_some());
    assert_eq!(s.show(other), "((b + #3) * a)");
}

#[test]
fn spelling_asks_for_one_more_round_while_the_types_still_move() {
    let mut s = Sample::new(WIDTH, 2);
    s.fd.kuna_mba_rewrote = true;
    s.fd.set_type_recovery(true);
    s.fd.start_type_recovery();
    let root = s.build("a * b + a * #3");
    let op =
        s.fd.vbank()
            .get(root)
            .and_then(|v| v.get_def())
            .expect("an operation");
    let mut last = RuleMba::last("analysis");
    let mut spelling = RuleMba::spelling("analysis");
    let before = s.show(root);
    for asked in [1, 0] {
        assert_eq!(spelling.apply_op(op, &mut s.fd), asked);
        assert_eq!(s.show(root), before);
    }
    s.fd.set_kuna_infertypes_settled(true);
    assert_eq!(last.apply_op(op, &mut s.fd), 0);
    assert_eq!(spelling.apply_op(op, &mut s.fd), 1);
    assert_eq!(s.show(root), "((b + #3) * a)");
}

#[test]
fn a_spelling_undone_by_another_rule_is_not_made_again() {
    let mut s = Sample::new(WIDTH, 3);
    s.fd.kuna_mba_rewrote = true;
    let vars = s.vars.clone();
    let root = s.build("a * b + a * c");
    let mut rule = RuleMba::spelling("analysis");
    assert!(check(&mut s.fd, &mut rule, root, &vars).is_some());
    let undone = s.build("a * b + a * c");
    let (code, inputs) = def_of(&s.fd, undone).expect("a sum");
    let op =
        s.fd.vbank()
            .get(root)
            .and_then(|v| v.get_def())
            .expect("an operation");
    set_op(&mut s.fd, op, code, &inputs);
    assert!(check(&mut s.fd, &mut rule, root, &vars).is_none());
}

#[test]
fn bits_that_are_set_and_subtracted_again_are_cleared() {
    for (text, shown) in [
        ("(a | #f0f0) - #f0f0", Some("(a & #ffff0f0f)")),
        ("(a | #f0f0) - #f0f1", None),
        ("(a | #f0f0) + #f0f0", None),
    ] {
        let mut s = Sample::new(WIDTH, 1);
        let root = s.build(text);
        assert_eq!(s.respelled(root).as_deref(), shown, "{text}");
    }
}

#[test]
fn a_subtraction_from_every_bit_is_written_as_a_complement() {
    let mut s = Sample::new(WIDTH, 1);
    s.fd.kuna_mba_rewrote = true;
    let root = s.build("#ffffffff - a");
    assert_eq!(s.respelled(root).as_deref(), Some("~a"));
}
