use super::super::cases::AmountValues;
use super::super::shiftby::Toward;
use super::*;

impl Sample {
    fn power(&mut self, base: u64, exponent: VarnodeId) -> VarnodeId {
        let base = self.fd.new_constant(4, base);
        self.op(CPUI_INT_LEFT, &[base, exponent])
    }

    fn masked_amount(&mut self, value: VarnodeId) -> VarnodeId {
        let kept = self.fd.new_constant(4, 0x1f);
        self.op(CPUI_INT_AND, &[value, kept])
    }
}

#[test]
fn an_amount_that_is_zero_in_every_case_shifts_nothing() {
    for (chosen, plain) in [
        ("(b & #1) ^ #1f", Some("a")),
        ("(b & #2) ^ #1f", Some("a")),
        ("(b & #1) ^ #3", None),
    ] {
        let mut s = Sample::new(4, 2);
        let a = s.vars[0];
        let exponent = s.build(chosen);
        let power = s.power(2, exponent);
        let by = s.masked_amount(power);
        let root = s.op(CPUI_INT_LEFT, &[a, by]);
        assert_eq!(s.simplified(root).as_deref(), plain, "2 << ({chosen})");
    }
}

#[test]
fn two_amounts_with_a_known_sum_shift_by_that_sum() {
    for (base, rest, plain) in [
        (2, "~a & #1f", Some("b")),
        (1, "~a & #1f", Some("(b ^ #80000000)")),
        (1, "~a & #f", None),
    ] {
        let mut s = Sample::new(4, 2);
        let (amount, rest) = (s.build("a & #1f"), s.build(rest));
        let power = s.power(base, amount);
        let power = s.op(CPUI_INT_LEFT, &[power, rest]);
        let root = s.op(CPUI_INT_XOR, &[power, s.vars[1]]);
        assert_eq!(s.simplified(root).as_deref(), plain, "{base} << a << rest");
    }
}

#[test]
fn a_number_has_no_bit_in_common_with_a_value_shifted_left_by_it() {
    for (shifted, plain) in [
        ("b", Some("b")),
        ("#ffffffff", Some("b")),
        ("b + a", Some("b")),
    ] {
        let mut s = Sample::new(4, 2);
        let amount = s.build("a & #1f");
        let shifted = s.build(shifted);
        let shifted = s.op(CPUI_INT_LEFT, &[shifted, amount]);
        let both = s.op(CPUI_INT_AND, &[shifted, amount]);
        let root = s.op(CPUI_INT_LEFT, &[s.vars[1], both]);
        assert_eq!(s.simplified(root).as_deref(), plain);
    }
}

#[test]
fn a_right_shift_by_a_constant_in_disguise_is_that_shift() {
    let mut s = super::predicate::sample_under(OpaquePredicateMode::Auto);
    let square = s.build("b * b");
    let by = s.build("#2");
    let even = s.op(CPUI_INT_AND, &[square, by]);
    let flipped = s.build("#6");
    let by = s.op(CPUI_INT_XOR, &[even, flipped]);
    let root = s.op(CPUI_INT_RIGHT, &[s.vars[0], by]);
    assert_eq!(s.simplified(root).as_deref(), Some("(a >> #6)"));
}

struct Case<'a> {
    arena: &'a Arena,
    amounts: &'a AmountValues,
    leaves: [u64; 2],
}

impl Case<'_> {
    fn value(&self, e: ExprId) -> u64 {
        let value = match self.arena.node(e) {
            Node::Const(c) => c,
            Node::Leaf(i) => self.leaves[i as usize],
            Node::Amount(_) => self.value(self.amounts[&e]),
            Node::Not(a) => !self.value(a),
            Node::Bin(op, a, b) => op.apply(self.value(a), self.value(b)),
            Node::Shr(a, by) => self.value(a) >> by,
            Node::Shl(a, by) => self.value(a) << by,
            Node::ShiftBy(toward, a, by) => {
                toward.apply(self.value(a), self.value(by), self.arena.mask())
            }
        };
        value & self.arena.mask()
    }
}

fn random_with_shifts(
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
    let a = random_with_shifts(arena, rng, inputs, depth - 1);
    let choices = if amounts.is_empty() { 8 } else { 13 };
    let op = match rng.below(choices) {
        0 => return arena.not(a),
        1 => return arena.shr(a, 1 + rng.below(3) as u32),
        2 => return arena.shl(a, 1 + rng.below(3) as u32),
        3 => BinOp::Mul,
        4 => BinOp::Add,
        5 => BinOp::And,
        6 => BinOp::Or,
        7 => BinOp::Xor,
        i => {
            let toward = if i == 8 { Toward::Right } else { Toward::Left };
            let by = amounts[rng.below(amounts.len() as u64) as usize];
            return arena.shift_by(toward, a, by);
        }
    };
    let b = random_with_shifts(arena, rng, inputs, depth - 1);
    arena.bin(op, a, b)
}

#[test]
fn every_tree_settled_by_cases_agrees_on_all_inputs() {
    for mask in [0xf, 0x3f] {
        let mut rng = Rng(0x0123_9876_5555_1111 ^ mask);
        let mut changed = 0;
        for _ in 0..12_000 {
            let mut algebra = Algebra::new(mask);
            let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
            let mut amounts = AmountValues::new();
            let mut known = Vec::new();
            for _ in 0..3 {
                let value = random_with_shifts(&mut algebra.arena, &mut rng, (&leaves, &known), 2);
                let amount = algebra.arena.amount();
                amounts.insert(amount, value);
                known.push(amount);
            }
            let f = random_with_shifts(&mut algebra.arena, &mut rng, (&leaves, &known), 3);
            let mut steps = 1 << 19;
            let settled =
                algebra.settled_in_every_case(&amounts, f, &mut steps, &mut BTreeMap::new());
            if settled == f {
                continue;
            }
            changed += 1;
            for a in 0..=mask {
                for b in 0..=mask {
                    let case = Case {
                        arena: &algebra.arena,
                        amounts: &amounts,
                        leaves: [a, b],
                    };
                    assert_eq!(
                        case.value(f),
                        case.value(settled),
                        "{} became {}",
                        describe(&algebra.arena, f),
                        describe(&algebra.arena, settled)
                    );
                }
            }
        }
        assert!(changed > 1_000, "{changed} changed under {mask:#x}");
    }
}
