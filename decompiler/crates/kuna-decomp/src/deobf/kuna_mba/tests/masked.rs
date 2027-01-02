use super::*;

fn assert_proofs_hold(rounds: usize, tree: impl Fn(&mut Arena, &mut Rng, &[ExprId]) -> ExprId) {
    let mut rng = Rng(0x3c6e_f372_fe94_f82b);
    let (mut accepted, mut shorter) = (0, 0);
    for _ in 0..rounds {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = tree(&mut algebra.arena, &mut rng, &leaves);
        let accepted_result = algebra.simplify(f);
        algebra.proofs.clear();
        algebra.splits_masked_values = true;
        let simplified = algebra.simplify_once(f);
        shorter += usize::from(algebra.arena.size(simplified) < algebra.arena.size(f));
        for result in [accepted_result, simplified] {
            assert!(
                agree_everywhere(&algebra.arena, f, result),
                "{} became {}",
                describe(&algebra.arena, f),
                describe(&algebra.arena, result)
            );
        }
        let bit = algebra.arena.constant(1 << rng.below(4));
        let near = algebra.arena.bin(BinOp::Add, simplified, bit);
        assert!(!algebra.proven_equal(f, near));
        let g = tree(&mut algebra.arena, &mut rng, &leaves);
        for other in [simplified, g] {
            if algebra.proven_equal(f, other) {
                accepted += 1;
                assert!(
                    agree_everywhere(&algebra.arena, f, other),
                    "{} and {}",
                    describe(&algebra.arena, f),
                    describe(&algebra.arena, other)
                );
            }
        }
    }
    assert!(accepted > rounds / 4, "{accepted} accepted");
    assert!(shorter > rounds / 10, "{shorter} trees made shorter");
}

#[test]
fn products_of_masked_values_keep_their_values_on_all_inputs() {
    assert_proofs_hold(2_000, |arena, rng, leaves| {
        let sum = arena.bin(BinOp::Add, leaves[0], leaves[1]);
        let whole = [leaves[0], sum][rng.below(2) as usize];
        let factors: Vec<ExprId> = (0..4)
            .map(|_| {
                let bits = arena.constant(rng.next());
                let op = [BinOp::And, BinOp::Or, BinOp::Xor][rng.below(3) as usize];
                arena.bin(op, whole, bits)
            })
            .collect();
        let left = arena.bin(BinOp::Mul, factors[0], factors[1]);
        let right = arena.bin(BinOp::Mul, factors[2], factors[3]);
        arena.bin(BinOp::Add, left, right)
    });
}

#[test]
fn products_with_a_shifted_value_keep_their_values_on_all_inputs() {
    assert_proofs_hold(2_000, |arena, rng, leaves| {
        let high = arena.scaled(leaves[0], 2 << rng.below(3));
        let bits = random_bits(arena, rng, &[high, leaves[1]], 2);
        let factor = random_linear(arena, rng, &[leaves[1], high]);
        let product = arena.bin(BinOp::Mul, bits, factor);
        let beside = random_linear(arena, rng, leaves);
        arena.bin(BinOp::Add, product, beside)
    });
}

#[test]
fn sums_with_a_value_at_the_top_bits_keep_their_values_on_all_inputs() {
    assert_proofs_hold(2_000, |arena, rng, leaves| {
        let high = arena.scaled(leaves[0], 4 << rng.below(2));
        let left = random_linear(arena, rng, &[high, leaves[1]]);
        let right = random_linear(arena, rng, &[high, leaves[1]]);
        arena.bin(BinOp::Add, left, right)
    });
}

#[test]
fn a_product_past_the_top_bit_drops_out() {
    for (obfuscated, plain) in [
        (
            "(a * #80000000 & b) * (b * #2 + #ffffffff) + a * #80000000 + b",
            "((a * #80000000) | b)",
        ),
        (
            "(a * #20000 & ~b) * (a * #8000 + #ffff8001) + b",
            "((a * #20000) | b)",
        ),
        ("(a & #ffff0000) * (a & #ffff0000) + a", "a"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}
