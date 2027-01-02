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
fn a_product_with_a_constant_folds_when_the_mask_sits_inside_the_other_factor() {
    for value in ["b", "(b ^ c)", "((b | c) - (b & c))"] {
        for (by, rest) in [("#fffffffb", "#4"), ("#5", "#fffffffa")] {
            let not = format!("(a | ~{value})");
            let hidden = format!(
                "((({by} & ~a) & {value}) * ({by} | (~a & {value}))) + ({by} & {not}) * ((~a & {value}) & {rest})"
            );
            let plain = simplify(&format!("(~a & {value}) * {by} + (d - d)"));
            assert!(plain.is_some());
            assert_eq!(simplify(&hidden), plain, "{hidden}");
        }
    }
}

#[test]
fn products_with_a_mask_inside_a_chain_keep_their_values_on_all_inputs() {
    assert_proofs_hold(2_000, |arena, rng, leaves| {
        let op = [BinOp::And, BinOp::Or, BinOp::Xor][rng.below(3) as usize];
        let other = arena.not(leaves[1]);
        let not = {
            let (a, b) = (arena.not(leaves[0]), arena.not(other));
            let flipped = [BinOp::Or, BinOp::And][usize::from(op == BinOp::Or)];
            arena.bin(flipped, a, b)
        };
        let factors: Vec<ExprId> = (0..4)
            .map(|_| {
                let bits = arena.constant(rng.next());
                if rng.below(3) == 0 {
                    return arena.bin(BinOp::And, not, bits);
                }
                let masked = arena.bin(op, leaves[0], bits);
                arena.bin(op, masked, other)
            })
            .collect();
        let left = arena.bin(BinOp::Mul, factors[0], factors[1]);
        let right = arena.bin(BinOp::Mul, factors[2], factors[3]);
        arena.bin(BinOp::Add, left, right)
    });
}

#[test]
fn a_factor_whose_read_bits_are_all_set_is_a_constant() {
    assert_eq!(
        simplify("(a * #7 ^ #2) + (a * (a | #7) & #2) * #2").as_deref(),
        Some("((a * #7) + #2)")
    );
    assert_eq!(simplify("a & (b | #ffffffdf)"), None);
}

#[test]
fn low_bits_of_products_with_set_bits_keep_their_values_on_all_inputs() {
    assert_proofs_hold(2_000, |arena, rng, leaves| {
        let factors = [0, 1].map(|i| {
            let ones = arena.constant(rng.next());
            let set = arena.bin(BinOp::Or, leaves[i], ones);
            let beside = random_linear(arena, rng, leaves);
            let op = [BinOp::Add, BinOp::Mul][rng.below(2) as usize];
            arena.bin(op, set, beside)
        });
        let product = arena.bin(BinOp::Mul, factors[0], factors[1]);
        let low = arena.constant((2 << rng.below(3)) - 1);
        let read = arena.bin(BinOp::And, product, low);
        let beside = random_linear(arena, rng, leaves);
        arena.bin(BinOp::Add, read, beside)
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
