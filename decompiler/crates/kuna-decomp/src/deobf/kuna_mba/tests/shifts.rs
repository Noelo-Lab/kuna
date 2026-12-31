use super::*;

#[test]
fn a_shift_is_pushed_through_the_bits_and_pulled_out_of_the_answer() {
    for shifted_first in [true, false] {
        let mut s = Sample::new(4, 2);
        let (a, b) = (s.vars[0], s.vars[1]);
        let either = if shifted_first {
            let (a, b) = (s.shift(CPUI_INT_RIGHT, a, 5), s.shift(CPUI_INT_RIGHT, b, 5));
            s.op(CPUI_INT_OR, &[a, b])
        } else {
            let either = s.op(CPUI_INT_OR, &[a, b]);
            s.shift(CPUI_INT_RIGHT, either, 5)
        };
        let both = s.op(CPUI_INT_AND, &[a, b]);
        let both = s.shift(CPUI_INT_RIGHT, both, 5);
        let root = s.op(CPUI_INT_SUB, &[either, both]);
        assert_eq!(s.simplified(root).as_deref(), Some("((a ^ b) >> #5)"));
    }
}

#[test]
fn a_shared_shift_is_pulled_out_of_every_bitwise_answer() {
    for (code, plain) in [
        (CPUI_INT_AND, "((a & b) >> #3)"),
        (CPUI_INT_OR, "((a | b) >> #3)"),
    ] {
        let mut s = Sample::new(4, 2);
        let (a, b) = (s.vars[0], s.vars[1]);
        let (a, b) = (s.shift(CPUI_INT_RIGHT, a, 3), s.shift(CPUI_INT_RIGHT, b, 3));
        let one = s.op(code, &[a, b]);
        let other = s.op(CPUI_INT_XOR, &[a, b]);
        let both = s.op(CPUI_INT_AND, &[one, other]);
        let either = s.op(CPUI_INT_OR, &[one, other]);
        let sum = s.op(CPUI_INT_ADD, &[both, either]);
        let root = s.op(CPUI_INT_SUB, &[sum, other]);
        assert_eq!(s.simplified(root).as_deref(), Some(plain));
    }
}

#[test]
fn a_difference_of_shifted_bits_keeps_one_shift() {
    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let (a, b) = (s.shift(CPUI_INT_RIGHT, a, 5), s.shift(CPUI_INT_RIGHT, b, 5));
    let either = s.op(CPUI_INT_OR, &[a, b]);
    let root = s.op(CPUI_INT_SUB, &[either, a]);
    assert_eq!(s.simplified(root).as_deref(), Some("(((a | b) ^ a) >> #5)"));
}

#[test]
fn mask_and_shift_rounds_are_not_checked_bit_by_bit_for_spellings_that_lose() {
    let mut algebra = Algebra::new(u64::MAX);
    let (mut x, mut y) = (algebra.arena.leaf(), algebra.arena.leaf());
    for (round, (left, right)) in [(1, 1), (2, 2), (3, 3), (4, 4)].into_iter().enumerate() {
        let lanes = 0x0101_0101_0101_0101_u64 << round;
        let kept = algebra.arena.constant(lanes);
        let kept = algebra.arena.bin(BinOp::And, x, kept);
        let rest = algebra.arena.constant(!lanes);
        let rest = algebra.arena.bin(BinOp::And, y, rest);
        let both = algebra.arena.bin(BinOp::Or, kept, rest);
        let up = algebra.arena.shl(both, left);
        let down = algebra.arena.shr(both, right);
        let mixed = algebra.arena.bin(BinOp::Xor, up, down);
        y = algebra.arena.bin(BinOp::Xor, x, mixed);
        let low = algebra.arena.constant(lanes.wrapping_mul(3));
        let low = algebra.arena.bin(BinOp::And, y, low);
        x = algebra.arena.bin(BinOp::Add, both, low);
    }
    let root = algebra.arena.bin(BinOp::Xor, x, y);
    let out = algebra.simplify(root);
    assert_eq!(out, root);
    let (maps, nodes) = (algebra.bit_maps.computed(), algebra.arena.len());
    assert!(maps < 200, "{maps} bit maps for {nodes} nodes");
}

#[test]
fn a_complemented_shift_joins_the_shift_it_is_anded_with() {
    let mut algebra = Algebra::new(0xffff_ffff);
    let (a, b) = (algebra.arena.leaf(), algebra.arena.leaf());
    let (x, y) = (algebra.arena.shr(a, 5), algebra.arena.shr(b, 5));
    let flipped = algebra.arena.not(x);
    let reach = algebra.arena.constant(0x07ff_ffff);
    for (other, plain) in [(y, "((v1 And ~v0) >> 5)"), (reach, "(~v0 >> 5)")] {
        let root = algebra.arena.bin(BinOp::And, flipped, other);
        let out = algebra.respell_shifts(root, root);
        assert_eq!(describe(&algebra.arena, out), plain);
    }
}

#[test]
fn the_first_phase_leaves_a_key_on_its_side_of_a_shift() {
    let mut s = Sample::new(4, 1);
    let a = s.vars[0];
    let inner = s.fd.new_constant(4, 0x5a5a_5a5a);
    let keyed = s.op(CPUI_INT_XOR, &[a, inner]);
    let scaled = s.shift(CPUI_INT_LEFT, keyed, 2);
    let outer = s.fd.new_constant(4, 0x1234);
    let root = s.op(CPUI_INT_XOR, &[scaled, outer]);
    assert_eq!(s.first_phase(root), None);
}

#[test]
fn a_sum_below_a_left_shift_is_left_to_the_last_phase() {
    let mut s = Sample::new(4, 2);
    let sum = s.build("(a | b) + (a & b)");
    s.shift(CPUI_INT_LEFT, sum, 1);
    assert_eq!(s.first_phase(sum), None);
    assert_eq!(s.simplified(sum).as_deref(), Some("(a + b)"));
}

#[test]
fn a_key_that_cancels_across_a_rotate_is_dropped() {
    let mut s = Sample::new(4, 2);
    let (a, key) = (s.vars[0], s.vars[1]);
    let locked = s.op(CPUI_INT_XOR, &[a, key]);
    let (locked, key) = (s.rotate(locked, 7), s.rotate(key, 7));
    let root = s.op(CPUI_INT_XOR, &[locked, key]);
    assert_eq!(
        s.simplified(root).as_deref(),
        Some("((a << #7) | (a >> #19))")
    );
    assert_eq!(s.simplified(root), None);
}

#[test]
fn a_rotate_by_every_distance_drops_its_key() {
    for width in [1, 2, 4] {
        let bits = 8 * width as u64;
        for by in 1..bits {
            let mut s = Sample::new(width, 2);
            let (a, key) = (s.vars[0], s.vars[1]);
            let locked = s.op(CPUI_INT_XOR, &[a, key]);
            let (locked, key) = (s.rotate(locked, by), s.rotate(key, by));
            let root = s.op(CPUI_INT_XOR, &[locked, key]);
            let plain = format!("((a << #{by:x}) | (a >> #{:x}))", bits - by);
            assert_eq!(s.simplified(root), Some(plain), "width {width} by {by}");
        }
    }
}

#[test]
fn a_shift_above_an_addition_stays_above_it() {
    let mut s = Sample::new(4, 3);
    let (a, b, c) = (s.vars[0], s.vars[1], s.vars[2]);
    let sum = s.op(CPUI_INT_ADD, &[a, b]);
    let shifted = s.shift(CPUI_INT_RIGHT, sum, 3);
    assert_eq!(s.simplified(shifted), None);
    let either = s.op(CPUI_INT_OR, &[shifted, c]);
    let both = s.op(CPUI_INT_AND, &[shifted, c]);
    let root = s.op(CPUI_INT_ADD, &[either, both]);
    assert_eq!(s.simplified(root).as_deref(), Some("(((a + b) >> #3) + c)"));

    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let (a, b) = (s.shift(CPUI_INT_RIGHT, a, 3), s.shift(CPUI_INT_RIGHT, b, 3));
    let flipped = s.op(CPUI_INT_XOR, &[a, b]);
    let both = s.op(CPUI_INT_AND, &[a, b]);
    let carry = s.shift(CPUI_INT_LEFT, both, 1);
    let root = s.op(CPUI_INT_ADD, &[flipped, carry]);
    assert_eq!(
        s.simplified(root).as_deref(),
        Some("((a >> #3) + (b >> #3))")
    );
}

impl Sample {
    fn with_a_wide_input() -> (Self, VarnodeId) {
        let mut s = Self::new(4, 2);
        let wide = input(&mut s.fd, 8, 0x900);
        s.vars.push(wide);
        (s, wide)
    }

    fn low_word(&mut self, a: VarnodeId) -> VarnodeId {
        let skipped = self.fd.new_constant(4, 0);
        insert(&mut self.fd, self.anchor, CPUI_SUBPIECE, 4, &[a, skipped])
    }

    fn wide_shift_truncated(&mut self, wide: VarnodeId, by: u64) -> VarnodeId {
        let by = self.fd.new_constant(4, by);
        let shifted = insert(&mut self.fd, self.anchor, CPUI_INT_RIGHT, 8, &[wide, by]);
        self.low_word(shifted)
    }
}

#[test]
fn a_truncated_wide_shift_is_not_the_shift_of_the_truncated_value() {
    let (mut s, wide) = Sample::with_a_wide_input();
    let of_wide = s.wide_shift_truncated(wide, 5);
    let of_low = s.low_word(wide);
    let of_low = s.shift(CPUI_INT_RIGHT, of_low, 5);
    let root = s.op(CPUI_INT_XOR, &[of_wide, of_low]);
    assert_eq!(s.simplified(root), None);

    let (mut s, wide) = Sample::with_a_wide_input();
    let b = s.vars[1];
    let of_wide = s.wide_shift_truncated(wide, 5);
    let either = s.op(CPUI_INT_OR, &[of_wide, b]);
    let both = s.op(CPUI_INT_AND, &[of_wide, b]);
    let sum = s.op(CPUI_INT_ADD, &[either, both]);
    let root = s.op(CPUI_INT_SUB, &[sum, b]);
    s.simplified(root).expect("a simplification");
    assert_eq!(
        def_of(&s.fd, root),
        Some((CPUI_COPY, [of_wide].into_iter().collect()))
    );
}

#[test]
fn a_mask_below_a_right_shift_is_demanded_where_the_shift_reads_it() {
    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let low = s.fd.new_constant(4, 0xf);
    let kept = s.op(CPUI_INT_AND, &[a, low]);
    let shifted = s.shift(CPUI_INT_RIGHT, kept, 4);
    let sum = s.op(CPUI_INT_ADD, &[shifted, b]);
    let difference = s.op(CPUI_INT_SUB, &[sum, b]);
    let root = s.op(CPUI_INT_AND, &[difference, low]);
    assert_eq!(s.simplified(root).as_deref(), Some("#0"));
}

#[test]
fn ordinary_bit_shuffling_is_left_alone() {
    for bytes in [2u64, 4, 8] {
        let mut s = Sample::new(bytes as i32, 1);
        let a = s.vars[0];
        let lanes: Vec<VarnodeId> = (0..bytes)
            .map(|from| {
                let to = bytes - 1 - from;
                let moved = if to > from {
                    s.shift(CPUI_INT_LEFT, a, 8 * (to - from))
                } else {
                    s.shift(CPUI_INT_RIGHT, a, 8 * (from - to))
                };
                let lane = s.fd.new_constant(s.width, 0xff << (8 * to));
                s.op(CPUI_INT_AND, &[moved, lane])
            })
            .collect();
        let root = lanes
            .into_iter()
            .reduce(|all, lane| s.op(CPUI_INT_OR, &[all, lane]))
            .expect("a byte");
        assert_eq!(s.simplified(root), None, "a swap of {bytes} bytes");
    }

    let mut s = Sample::new(4, 1);
    let mut x = s.vars[0];
    for (code, by) in [
        (CPUI_INT_LEFT, 13),
        (CPUI_INT_RIGHT, 17),
        (CPUI_INT_LEFT, 5),
    ] {
        let moved = s.shift(code, x, by);
        x = s.op(CPUI_INT_XOR, &[x, moved]);
    }
    assert_eq!(s.simplified(x), None);
}

fn random_shifted(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId], depth: u32) -> ExprId {
    if depth == 0 || rng.below(5) == 0 {
        return match rng.below(4) {
            0 => arena.constant(rng.next()),
            i => leaves[(i & 1) as usize],
        };
    }
    let a = random_shifted(arena, rng, leaves, depth - 1);
    let bits = u64::from(arena.bits());
    let by = 1 + rng.below(bits - 1);
    match rng.below(10) {
        0 => arena.not(a),
        1 => arena.shr(a, by as u32),
        2 => arena.shifted_left(a, by),
        3 => {
            let high = arena.shifted_left(a, by);
            let low = arena.shr(a, (bits - by) as u32);
            arena.bin(BinOp::Or, high, low)
        }
        kind => {
            let b = random_shifted(arena, rng, leaves, depth - 1);
            let op = match kind {
                4 => BinOp::And,
                5 => BinOp::Add,
                6 => BinOp::Or,
                _ => BinOp::Xor,
            };
            arena.bin(op, a, b)
        }
    }
}

#[test]
fn the_bit_map_of_a_tree_is_its_value_on_all_inputs() {
    let mut rng = Rng(0x7777_1234_abcd_0001);
    for _ in 0..4_000 {
        let mut algebra = Algebra::new(0x3f);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_shifted(&mut algebra.arena, &mut rng, &leaves, 4);
        let map = algebra.bit_map(f);
        for row in 0..1u64 << 12 {
            let values = [row >> 6, row & 0x3f];
            let value_of = |e| evaluate(&algebra.arena, e, &values, 0x3f);
            assert_eq!(
                map.evaluate(0x3f, value_of),
                value_of(f),
                "{}",
                describe(&algebra.arena, f)
            );
        }
    }
}

#[test]
fn every_respelled_shift_tree_agrees_on_all_inputs() {
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    let mut changed = 0;
    for _ in 0..20_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_shifted(&mut algebra.arena, &mut rng, &leaves, 4);
        let simplified = algebra.simplify(f);
        changed += usize::from(simplified != f);
        assert!(
            agree_everywhere(&algebra.arena, f, simplified),
            "{} became {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, simplified)
        );
    }
    assert!(changed > 2_000, "{changed} changed");
}
