use super::super::extend::sign_extended;
use super::super::formula::{full_table, table_ops, Spelling, MAX_MEMBERS};
use super::super::shiftby::Toward;
use super::*;

const TOWARD: [(OpCode, Toward); 2] = [
    (CPUI_INT_LEFT, Toward::Left),
    (CPUI_INT_RIGHT, Toward::Right),
];

impl Sample {
    fn shift_by(&mut self, code: OpCode, a: VarnodeId, by: VarnodeId) -> VarnodeId {
        self.op(code, &[a, by])
    }

    fn shifted_pair(&mut self, code: OpCode) -> [VarnodeId; 3] {
        let (a, b, by) = (self.vars[0], self.vars[1], self.vars[2]);
        [self.shift_by(code, a, by), self.shift_by(code, b, by), by]
    }

    fn with_bytes(width: i32) -> Self {
        let mut s = Self::new(width, 0);
        s.vars = (0..2)
            .map(|i| input(&mut s.fd, 1, 0x900 + 0x100 * i))
            .collect();
        s
    }

    fn extended(&mut self, code: OpCode, a: VarnodeId) -> VarnodeId {
        self.op(code, &[a])
    }

    fn value(&self, vn: VarnodeId, inputs: &[(VarnodeId, u64)]) -> u64 {
        if let Some(&(_, value)) = inputs.iter().find(|(input, _)| *input == vn) {
            return value;
        }
        if let Some(constant) = constant_value(&self.fd, vn) {
            return constant;
        }
        let (code, read) = def_of(&self.fd, vn).expect("an operation");
        let of = |i: usize| self.value(read[i], inputs);
        let value = match code {
            CPUI_COPY | CPUI_INT_ZEXT => of(0),
            CPUI_SUBPIECE => of(0) >> (8 * of(1)),
            CPUI_INT_SEXT => sign_extended(of(0), size(&self.fd, read[0])),
            CPUI_INT_NEGATE => !of(0),
            CPUI_INT_2COMP => of(0).wrapping_neg(),
            CPUI_INT_ADD => of(0).wrapping_add(of(1)),
            CPUI_INT_SUB => of(0).wrapping_sub(of(1)),
            CPUI_INT_MULT => of(0).wrapping_mul(of(1)),
            CPUI_INT_AND => of(0) & of(1),
            CPUI_INT_OR => of(0) | of(1),
            CPUI_INT_XOR => of(0) ^ of(1),
            CPUI_INT_LEFT => of(0) << of(1),
            CPUI_INT_RIGHT => of(0) >> of(1),
            other => panic!("unexpected {other:?}"),
        };
        value & calc_mask(size(&self.fd, vn))
    }
}

#[test]
fn shifts_by_one_amount_are_joined_below_a_bitwise_operator_and_a_left_shift_below_a_sum() {
    for (shift, join, plain) in [
        (CPUI_INT_LEFT, CPUI_INT_AND, Some("((a & b) << c)")),
        (CPUI_INT_LEFT, CPUI_INT_XOR, Some("((a ^ b) << c)")),
        (CPUI_INT_LEFT, CPUI_INT_ADD, Some("((a + b) << c)")),
        (CPUI_INT_RIGHT, CPUI_INT_AND, Some("((a & b) >> c)")),
        (CPUI_INT_RIGHT, CPUI_INT_OR, Some("((a | b) >> c)")),
        (CPUI_INT_RIGHT, CPUI_INT_ADD, None),
        (CPUI_INT_LEFT, CPUI_INT_MULT, None),
    ] {
        let mut s = Sample::new(4, 3);
        let [a, b, _] = s.shifted_pair(shift);
        let root = s.op(join, &[a, b]);
        assert_eq!(s.simplified(root).as_deref(), plain, "{shift:?} {join:?}");
    }
}

#[test]
fn shifts_by_two_amounts_are_not_joined() {
    for (code, _) in TOWARD {
        let mut s = Sample::new(4, 4);
        let (a, b, c, d) = (s.vars[0], s.vars[1], s.vars[2], s.vars[3]);
        let (a, b) = (s.shift_by(code, a, c), s.shift_by(code, b, d));
        let root = s.op(CPUI_INT_XOR, &[a, b]);
        assert_eq!(s.simplified(root), None);
    }
}

#[test]
fn a_shift_by_a_variable_is_not_narrowed_to_the_byte_that_is_read() {
    let mut s = Sample::new(4, 3);
    let [a, b, _] = s.shifted_pair(CPUI_INT_LEFT);
    let (a, b) = (s.low_byte(a), s.low_byte(b));
    let root = s.byte_op(CPUI_INT_XOR, &[a, b]);
    assert_eq!(s.simplified(root), None);
}

#[test]
fn an_identity_below_a_shift_by_a_variable_is_solved_through_it() {
    for (code, symbol) in [(CPUI_INT_LEFT, "<<"), (CPUI_INT_RIGHT, ">>")] {
        let mut s = Sample::new(4, 3);
        let by = s.vars[2];
        let (or, and) = (s.build("a | b"), s.build("a & b"));
        let (or, and) = (s.shift_by(code, or, by), s.shift_by(code, and, by));
        let root = s.op(CPUI_INT_SUB, &[or, and]);
        let plain = format!("((a ^ b) {symbol} c)");
        assert_eq!(s.simplified(root), Some(plain));
    }
}

#[test]
fn zero_shifted_by_a_variable_is_zero_and_an_even_value_stays_even() {
    for (text, plain) in [("#0", Some("#0")), ("#1", None), ("#2", None)] {
        let mut s = Sample::new(4, 2);
        let by = s.vars[1];
        let value = s.build(text);
        let root = s.shift_by(CPUI_INT_RIGHT, value, by);
        assert_eq!(s.simplified(root).as_deref(), plain, "{text} >> b");
    }
    for (text, plain) in [("#2", Some("a")), ("#6", Some("a")), ("#1", None)] {
        let mut s = Sample::new(4, 2);
        let (a, by) = (s.vars[0], s.vars[1]);
        let value = s.build(text);
        let shifted = s.shift_by(CPUI_INT_LEFT, value, by);
        let one = s.fd.new_constant(4, 1);
        let bit = s.op(CPUI_INT_AND, &[shifted, one]);
        let root = s.op(CPUI_INT_ADD, &[a, bit]);
        assert_eq!(s.simplified(root).as_deref(), plain, "{text} << b");
    }
}

fn evaluated(arena: &Arena, e: ExprId, leaves: &[u64], amounts: &[u64]) -> u64 {
    let mask = arena.mask();
    let of = |e| evaluated(arena, e, leaves, amounts);
    let value = match arena.node(e) {
        Node::ShiftBy(toward, a, by) => {
            let Node::Amount(i) = arena.node(by) else {
                panic!("an amount");
            };
            toward.apply(of(a), amounts[i as usize], mask)
        }
        Node::Const(c) => c,
        Node::Leaf(i) => leaves[i as usize],
        Node::Amount(i) => amounts[i as usize],
        Node::Not(a) => !of(a),
        Node::Bin(op, a, b) => op.apply(of(a), of(b)),
        Node::Shr(a, by) => of(a) >> by,
        Node::Shl(a, by) => of(a) << by,
    };
    value & mask
}

fn random_shifted_by(
    arena: &mut Arena,
    rng: &mut Rng,
    inputs: (&[ExprId], &[ExprId]),
    depth: u32,
) -> ExprId {
    let (leaves, amounts) = inputs;
    if depth == 0 || rng.below(6) == 0 {
        return match rng.below(4) {
            0 => arena.constant(rng.next()),
            i => leaves[(i & 1) as usize],
        };
    }
    let a = random_shifted_by(arena, rng, inputs, depth - 1);
    let op = match rng.below(11) {
        0 => return arena.not(a),
        1 => return arena.scaled(a, 0xf),
        2 | 3 => return arena.shift_by(Toward::Left, a, amounts[rng.below(2) as usize]),
        4 | 5 => return arena.shift_by(Toward::Right, a, amounts[rng.below(2) as usize]),
        6 | 7 => BinOp::Add,
        8 => BinOp::And,
        9 => BinOp::Or,
        _ => BinOp::Xor,
    };
    let b = random_shifted_by(arena, rng, inputs, depth - 1);
    arena.bin(op, a, b)
}

#[test]
fn every_rewrite_of_a_tree_with_shifts_by_variables_agrees_on_all_inputs_and_amounts() {
    let mut rng = Rng(0x5151_cafe_0123_4567);
    let mut changed = 0;
    for _ in 0..12_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let amounts = [algebra.arena.amount(), algebra.arena.amount()];
        let f = random_shifted_by(&mut algebra.arena, &mut rng, (&leaves, &amounts), 4);
        let simplified = algebra.simplify(f);
        if simplified == f {
            continue;
        }
        changed += 1;
        for row in 0..256u64 * 25 {
            let (values, by) = (row / 25, row % 25);
            let (values, by) = ([values >> 4, values & 0xf], [by / 5, by % 5]);
            assert_eq!(
                evaluated(&algebra.arena, f, &values, &by),
                evaluated(&algebra.arena, simplified, &values, &by),
                "{} became {}",
                describe(&algebra.arena, f),
                describe(&algebra.arena, simplified)
            );
        }
    }
    assert!(changed > 1_500, "{changed} changed");
}

#[test]
fn a_shift_by_at_least_the_width_leaves_nothing() {
    for (_, toward) in TOWARD {
        for by in 0..200 {
            let kept = toward.apply(0xff, by, 0xff);
            assert_eq!(kept == 0, by >= 8, "{toward:?} by {by}");
        }
    }
}

#[test]
fn an_extension_is_solved_as_the_value_below_it() {
    for (extension, text, plain) in [
        (CPUI_INT_ZEXT, "or-and", "INT_ZEXT(a) ^ INT_ZEXT(b)"),
        (CPUI_INT_SEXT, "or-and", "INT_SEXT(a) ^ INT_SEXT(b)"),
        (CPUI_INT_ZEXT, "or+and", "INT_ZEXT(a) + INT_ZEXT(b)"),
        (CPUI_INT_SEXT, "or+and", "INT_SEXT(a) + INT_SEXT(b)"),
    ] {
        let mut s = Sample::with_bytes(4);
        let (a, b) = (s.vars[0], s.vars[1]);
        let or = s.byte_op(CPUI_INT_OR, &[a, b]);
        let and = s.byte_op(CPUI_INT_AND, &[a, b]);
        let (or, and) = (s.extended(extension, or), s.extended(extension, and));
        let join = if text == "or-and" {
            CPUI_INT_SUB
        } else {
            CPUI_INT_ADD
        };
        let root = s.op(join, &[or, and]);
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        assert_eq!(RuleMba::last("analysis").apply_op(op, &mut s.fd), 1);
        let (code, inputs) = def_of(&s.fd, root).unwrap();
        let symbol = if code == CPUI_INT_XOR { "^" } else { "+" };
        let mut sides: Vec<String> = inputs
            .iter()
            .map(|&i| {
                let (code, inputs) = def_of(&s.fd, i).unwrap();
                format!(
                    "{}({})",
                    format!("{code:?}").trim_start_matches("CPUI_"),
                    s.show(inputs[0])
                )
            })
            .collect();
        sides.sort();
        assert_eq!(sides.join(&format!(" {symbol} ")), plain, "{text}");
    }
}

#[test]
fn a_sum_that_can_carry_out_of_the_narrow_value_is_not_read_as_a_wide_sum() {
    for extension in [CPUI_INT_ZEXT, CPUI_INT_SEXT] {
        let mut s = Sample::with_bytes(4);
        let (a, b) = (s.vars[0], s.vars[1]);
        let sum = s.byte_op(CPUI_INT_ADD, &[a, b]);
        let sum = s.extended(extension, sum);
        let (a, b) = (s.extended(extension, a), s.extended(extension, b));
        let wide = s.op(CPUI_INT_ADD, &[a, b]);
        let root = s.op(CPUI_INT_SUB, &[sum, wide]);
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        RuleMba::last("analysis").apply_op(op, &mut s.fd);
        assert!(def_of(&s.fd, root).is_none_or(|(code, _)| code != CPUI_COPY));
    }
}

fn random_narrow(s: &mut Sample, rng: &mut Rng, depth: u64) -> VarnodeId {
    if depth == 0 || rng.below(5) == 0 {
        return match rng.below(5) {
            0 => s.fd.new_constant(1, rng.next() & 0xff),
            i => s.vars[(i & 1) as usize],
        };
    }
    let a = random_narrow(s, rng, depth - 1);
    let code = [
        CPUI_INT_ADD,
        CPUI_INT_SUB,
        CPUI_INT_AND,
        CPUI_INT_OR,
        CPUI_INT_XOR,
        CPUI_INT_NEGATE,
        CPUI_INT_RIGHT,
        CPUI_INT_LEFT,
    ][rng.below(8) as usize];
    match code {
        CPUI_INT_NEGATE => s.byte_op(code, &[a]),
        CPUI_INT_RIGHT | CPUI_INT_LEFT => {
            let by = s.fd.new_constant(4, 1 + rng.below(7));
            s.byte_op(code, &[a, by])
        }
        _ => {
            let b = random_narrow(s, rng, depth - 1);
            s.byte_op(code, &[a, b])
        }
    }
}

fn random_wide(s: &mut Sample, rng: &mut Rng, depth: u64) -> VarnodeId {
    if depth == 0 || rng.below(5) == 0 {
        let narrow = random_narrow(s, rng, 2);
        let code = [CPUI_INT_ZEXT, CPUI_INT_SEXT][rng.below(2) as usize];
        return s.extended(code, narrow);
    }
    let a = random_wide(s, rng, depth - 1);
    let b = random_wide(s, rng, depth - 1);
    let code = [
        CPUI_INT_ADD,
        CPUI_INT_SUB,
        CPUI_INT_AND,
        CPUI_INT_OR,
        CPUI_INT_XOR,
    ][rng.below(5) as usize];
    s.op(code, &[a, b])
}

#[test]
fn every_rewrite_across_extensions_is_an_identity_on_all_byte_inputs() {
    let mut rng = Rng(0x0bad_f00d_1111_2222);
    let mut fired = 0;
    for _ in 0..1_500 {
        let mut s = Sample::with_bytes(2);
        let root = random_wide(&mut s, &mut rng, 3);
        let Some(op) = s.fd.vbank().get(root).unwrap().get_def() else {
            continue;
        };
        let mut rule = RuleMba::last("analysis");
        let code = s.fd.obank().get(op).unwrap().code();
        if !rule.get_op_list().contains(&code) {
            continue;
        }
        let (a, b) = (s.vars[0], s.vars[1]);
        let value = |s: &Sample, row: u64| s.value(root, &[(a, row >> 8), (b, row & 0xff)]);
        let before: Vec<u64> = (0..65536).map(|row| value(&s, row)).collect();
        let text = s.show_any(root);
        if rule.apply_op(op, &mut s.fd) == 0 {
            continue;
        }
        fired += 1;
        for (row, &expected) in before.iter().enumerate() {
            let after = value(&s, row as u64);
            assert_eq!(after, expected, "{text} became {}", s.show_any(root));
        }
    }
    assert!(fired > 150, "fired {fired}");
}

#[test]
fn a_constant_is_extended_by_its_sign() {
    for value in 0..256u64 {
        assert_eq!(sign_extended(value, 1), value as i8 as u64);
    }
}

#[test]
fn a_complement_that_absorbs_the_constant_is_one_term() {
    for (obfuscated, plain) in [
        ("~a + (a & b)", "(b | ~a)"),
        ("b + ~(a | b)", "(b | ~a)"),
        ("a & (b + ~(a | b))", "(a & b)"),
        ("a | (a & b) + ~a", "#ffffffff"),
        ("~(a + ~b)", "((a * #ffffffff) + b)"),
        ("~(~a - b)", "(a + b)"),
        ("(a + b) | (a + b)", "(a + b)"),
        ("a | (b & ~a)", "(a | b)"),
        ("~(a ^ ~b)", "(a ^ b)"),
        (
            "((a + #1) & #7ffffffe) * #2 - a - (a & #1)",
            "((a + #1) & #fffffffe)",
        ),
        (
            "(c ^ (a * #ffffffff)) + a * #fffffffe + (~c & (a * #ffffffff)) * #fffffffe",
            "((a * #ffffffff) + c)",
        ),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

fn random_related(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId], sum: ExprId) -> ExprId {
    let mut e = arena.constant(rng.next());
    for _ in 0..1 + rng.below(4) {
        let bits = match rng.below(4) {
            0 => sum,
            1 => leaves[rng.below(2) as usize],
            _ => {
                let other = leaves[rng.below(2) as usize];
                let op = [BinOp::And, BinOp::Or, BinOp::Xor][rng.below(3) as usize];
                arena.bin(op, sum, other)
            }
        };
        let coef = [1, 2, 14, 15][rng.below(4) as usize];
        let term = arena.scaled(bits, coef);
        e = arena.bin(BinOp::Add, e, term);
    }
    e
}

#[test]
fn a_proof_that_uses_what_an_unknown_is_computed_from_holds_on_all_inputs() {
    let mut rng = Rng(0x3141_5926_5358_9793);
    let mut proven = 0;
    for _ in 0..20_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let scaled = algebra
            .arena
            .scaled(leaves[0], [1, 3, 15][rng.below(3) as usize]);
        let sum = algebra.arena.bin(BinOp::Add, scaled, leaves[1]);
        let f = random_related(&mut algebra.arena, &mut rng, &leaves, sum);
        let simplified = algebra.simplify(f);
        assert!(agree_everywhere(&algebra.arena, f, simplified));
        let coef = 1 + rng.below(15);
        let (of_sum, of_a) = (
            algebra.arena.scaled(sum, coef),
            algebra.arena.scaled(scaled, coef.wrapping_neg()),
        );
        let of_b = algebra.arena.scaled(leaves[1], coef.wrapping_neg());
        let added = algebra.arena.bin(BinOp::Add, f, of_sum);
        let added = algebra.arena.bin(BinOp::Add, added, of_a);
        let same = algebra.arena.bin(BinOp::Add, added, of_b);
        assert!(agree_everywhere(&algebra.arena, f, same));
        proven += usize::from(algebra.proven_equal(f, same));
        let bit = algebra.arena.constant(1 << rng.below(4));
        let near_miss = algebra.arena.bin(BinOp::Add, same, bit);
        assert!(!algebra.proven_equal(f, near_miss));
        let other = random_related(&mut algebra.arena, &mut rng, &leaves, sum);
        if algebra.proven_equal(f, other) {
            assert!(agree_everywhere(&algebra.arena, f, other));
        }
    }
    assert!(proven > 19_000, "{proven} of 20000 proven");
}

#[test]
fn the_low_bit_of_a_sum_is_the_parity_of_its_odd_terms() {
    let mut rng = Rng(0x2718_2818_2845_9045);
    let (mut proven, mut changed) = (0, 0);
    for round in 0..20_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let factor = rng.below(16);
        let (offset, other) = (rng.next(), rng.below(2));
        let arena = &mut algebra.arena;
        let scaled = arena.scaled(leaves[0], factor);
        let scaled = arena.bin(
            BinOp::Add,
            scaled,
            if other == 1 { leaves[1] } else { scaled },
        );
        let offset = arena.constant(offset);
        let sum = arena.bin(BinOp::Add, scaled, offset);
        let one = arena.constant(1);
        let mut f = random_related(arena, &mut rng, &leaves, sum);
        for bits in [sum, leaves[0], leaves[1]] {
            let bit = arena.bin(BinOp::And, bits, one);
            let bit = arena.scaled(bit, rng.next());
            f = arena.bin(BinOp::Add, f, bit);
        }
        let mut parity = offset;
        for (factor, leaf) in [(factor & other, leaves[0]), (other, leaves[1])] {
            if factor & 1 == 1 {
                parity = arena.bin(BinOp::Xor, leaf, parity);
            }
        }
        let coef = 1 + rng.below(15);
        let mut same = f;
        for (value, coef) in [(sum, coef), (parity, 16 - coef)] {
            let bit = arena.bin(BinOp::And, value, one);
            let bit = arena.scaled(bit, coef);
            same = arena.bin(BinOp::Add, same, bit);
        }
        assert!(agree_everywhere(arena, f, same), "round {round}");
        proven += usize::from(algebra.proven_equal(f, same));
        let bit = algebra.arena.constant(1 << rng.below(4));
        let near_miss = algebra.arena.bin(BinOp::Add, same, bit);
        assert!(!algebra.proven_equal(f, near_miss));
        let simplified = algebra.simplify(same);
        changed += usize::from(simplified != same);
        assert!(agree_everywhere(&algebra.arena, f, simplified));
    }
    assert!(
        proven > 15_000 && changed > 15_000,
        "{proven} proven, {changed} changed"
    );
}

#[test]
fn a_full_flip_is_spelled_as_a_complement_in_the_last_phase_only() {
    let mut s = Sample::new(4, 1);
    let root = s.build("a ^ #ffffffff");
    assert_eq!(s.first_phase(root), None);
    assert_eq!(s.simplified(root).as_deref(), Some("~a"));
    assert_eq!(simplify("a ^ #7fffffff"), None);
}

#[test]
fn a_selection_by_a_mask_and_its_complement_is_left_as_written() {
    assert_eq!(simplify("(a & c) | (b & ~c)"), None);
    assert_eq!(simplify("~a & ~b"), None);
}

#[test]
fn a_shift_by_the_value_it_shifts_has_no_low_bit() {
    for (kept, vanishes) in [("#1", true), ("#2", false)] {
        let mut s = Sample::new(4, 2);
        let (a, b) = (s.vars[0], s.vars[1]);
        let by = s.build("a & #1f");
        let shifted = s.shift_by(CPUI_INT_LEFT, a, by);
        let kept = s.build(kept);
        let bit = s.op(CPUI_INT_AND, &[shifted, kept]);
        let masked = s.op(CPUI_INT_XOR, &[bit, b]);
        let sum = s.op(CPUI_INT_ADD, &[masked, bit]);
        let expected = vanishes.then(|| "b".to_string());
        assert_eq!(s.simplified(sum), expected);
    }
}

#[test]
fn the_low_window_proof_decides_exactly() {
    let mut rng = Rng(0x7777_0000_4242_9999);
    let (mut equal, mut different) = (0, 0);
    for _ in 0..3_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let amounts = [algebra.arena.amount(), algebra.arena.amount()];
        let mut low = |algebra: &mut Algebra| {
            let e = random_low(&mut algebra.arena, &mut rng, (&leaves, &amounts), 3);
            let kept = algebra.arena.constant(1 + rng.below(3));
            algebra.arena.bin(BinOp::And, e, kept)
        };
        let (f, g) = (low(&mut algebra), low(&mut algebra));
        let truth = (0..256u64 * 36).all(|row| {
            let (values, by) = (row / 36, row % 36);
            let (values, by) = ([values >> 4, values & 0xf], [by / 6, by % 6]);
            evaluated(&algebra.arena, f, &values, &by) == evaluated(&algebra.arena, g, &values, &by)
        });
        assert_eq!(
            algebra.equal_in_the_window(f, g),
            truth,
            "{} and {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, g)
        );
        if truth {
            equal += 1;
        } else {
            different += 1;
        }
    }
    assert!(
        equal > 100 && different > 1_000,
        "{equal} equal, {different} different"
    );
}

fn random_low(
    arena: &mut Arena,
    rng: &mut Rng,
    inputs: (&[ExprId], &[ExprId]),
    depth: u32,
) -> ExprId {
    let (leaves, amounts) = inputs;
    if depth == 0 || rng.below(6) == 0 {
        return match rng.below(4) {
            0 => arena.constant(rng.next()),
            i => leaves[(i & 1) as usize],
        };
    }
    let a = random_low(arena, rng, inputs, depth - 1);
    let op = match rng.below(8) {
        0 => return arena.not(a),
        1 => return arena.shl(a, 1),
        2 => return arena.shift_by(Toward::Left, a, amounts[rng.below(2) as usize]),
        3 => BinOp::Mul,
        4 => BinOp::Add,
        5 => BinOp::And,
        6 => BinOp::Or,
        _ => BinOp::Xor,
    };
    let b = random_low(arena, rng, inputs, depth - 1);
    arena.bin(op, a, b)
}

fn evaluated_formula(algebra: &Algebra, e: ExprId, row: u64) -> u64 {
    let leaves: Vec<u64> = (0..MAX_MEMBERS as u64).map(|i| row >> i & 1).collect();
    evaluate(&algebra.arena, e, &leaves, 1)
}

#[test]
fn every_formula_has_its_table_and_its_cost() {
    for members in 1..=MAX_MEMBERS {
        for table in 0..=full_table(members) {
            let mut algebra = Algebra::new(1);
            let atoms: Vec<ExprId> = (0..members).map(|_| algebra.arena.leaf()).collect();
            let names: Vec<usize> = (0..members).collect();
            for spelling in [Spelling::FirstFound, Spelling::FewestReads] {
                let e = algebra.build_formula(spelling, table, &names, &atoms);
                for row in 0..1u64 << members {
                    assert_eq!(
                        evaluated_formula(&algebra, e, row),
                        u64::from(table >> row & 1)
                    );
                }
                let ops = algebra.operations_of(e);
                assert!(ops <= table_ops(members, table) as usize);
            }
        }
    }
}
