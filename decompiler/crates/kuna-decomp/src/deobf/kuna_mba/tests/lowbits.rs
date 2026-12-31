use super::super::lowbits::{Space, READINGS};
use super::*;

#[test]
fn a_sum_split_at_its_low_bits_is_joined() {
    for (obfuscated, plain) in [
        (
            "((a + b * #2 - #1) | #1) + ((a - #1) & #1)",
            "((b * #2) + a)",
        ),
        (
            "(((b & ~a) - #1) | #1) + (((b & ~a) + #1) & #1)",
            "(b & ~a)",
        ),
        ("(((a * #8) + #1) | #1) + #1", "((a * #8) + #2)"),
        (
            "(((((a + b) - #1) & #fffffffe) + (((a + b) ^ #1) & #1)) | #1) + (((a + b) - #1) & #1)",
            "(a + b)",
        ),
        (
            "((a + b + #3) & #fffffffc) + ((a + b + #3) & #3)",
            "(a + b + #3)",
        ),
        ("((a * b - #1) | #1) + ((((a & b) ^ #1) & #1))", "(a * b)"),
        (
            "((((a - #1) | #fffffffe) * #2) - ((a - #1) ^ #fffffffe)) + #4",
            "(a + #1)",
        ),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

fn random_split(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId], steps: u32) -> ExprId {
    let mut pool: Vec<ExprId> = leaves.to_vec();
    for _ in 0..steps {
        let recent = pool.len().saturating_sub(4) as u64;
        let pick = |rng: &mut Rng| pool[(recent + rng.below(4)) as usize % pool.len()];
        let (a, b) = (pick(rng), pick(rng));
        let bitwise = [BinOp::And, BinOp::Or, BinOp::Xor][rng.below(3) as usize];
        let next = match rng.below(8) {
            0..=2 => {
                let low = [1, 1, 1, 2, 3][rng.below(5) as usize];
                let constant = arena.constant(if rng.below(2) == 0 { low } else { !low });
                arena.bin(bitwise, a, constant)
            }
            3 => {
                let constant = [1, 2, 3, u64::MAX, u64::MAX - 1][rng.below(5) as usize];
                let constant = arena.constant(constant);
                arena.bin(BinOp::Add, a, constant)
            }
            4 => {
                let coef = [2, 4, u64::MAX, u64::MAX - 1][rng.below(4) as usize];
                arena.scaled(a, coef)
            }
            5 => arena.bin(BinOp::Add, a, b),
            6 => arena.bin(BinOp::Mul, a, b),
            _ => arena.bin(bitwise, a, b),
        };
        pool.push(next);
    }
    pool[pool.len() - 1]
}

fn values(arena: &Arena, e: ExprId, bits: u32) -> Vec<u64> {
    let mask = (1 << bits) - 1;
    (0..1u64 << (2 * bits))
        .map(|row| evaluate(arena, e, &[row >> bits, row & mask], mask))
        .collect()
}

#[test]
fn equal_forms_are_equal_functions_and_near_misses_differ() {
    let mut rng = Rng(0x7a5b_33c1_9d02_4e6f);
    let (mut equal, mut proven) = (0, 0);
    for round in 0..12_000u32 {
        let bits = [4, 6][round as usize % 2];
        let mask = (1 << bits) - 1;
        let mut algebra = Algebra::new(mask);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_split(&mut algebra.arena, &mut rng, &leaves, 7);
        let g = if rng.below(2) == 0 {
            algebra.simplify(f)
        } else {
            random_split(&mut algebra.arena, &mut rng, &leaves, 3)
        };
        let of_f = values(&algebra.arena, f, bits);
        let same = of_f == values(&algebra.arena, g, bits);
        let one = algebra.arena.constant(1);
        let next = algebra.arena.bin(BinOp::Add, g, one);
        let low = algebra.arena.bin(BinOp::And, leaves[0], one);
        let nudged = algebra.arena.bin(BinOp::Add, g, low);
        let mut space = Space::new(mask, READINGS[round as usize / 2 % READINGS.len()]);
        let Some(form) = space.form(&algebra.arena, f) else {
            continue;
        };
        equal += usize::from(same);
        for (other, holds) in [(g, same), (next, false), (nudged, false)] {
            let Some(found) = space.form(&algebra.arena, other) else {
                continue;
            };
            let holds = holds || of_f == values(&algebra.arena, other, bits);
            assert!(
                form != found || holds,
                "{} and {}",
                describe(&algebra.arena, f),
                describe(&algebra.arena, other)
            );
            proven += usize::from(form == found);
        }
    }
    assert!(equal > 5_000 && proven > 5_000, "{proven} of {equal}");
}

#[test]
fn a_split_sum_keeps_its_value_when_it_is_simplified() {
    let mut rng = Rng(0x2c6e_91d5_07ab_f843);
    let mut shorter = 0;
    for round in 0..12_000u32 {
        let bits = [4, 6][round as usize % 2];
        let mut algebra = Algebra::new((1 << bits) - 1);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_split(&mut algebra.arena, &mut rng, &leaves, 9);
        let simplified = algebra.simplify(f);
        shorter += usize::from(simplified != f);
        assert_eq!(
            values(&algebra.arena, f, bits),
            values(&algebra.arena, simplified, bits),
            "{}",
            describe(&algebra.arena, f)
        );
    }
    assert!(shorter > 6_000, "{shorter} shorter");
}

#[test]
fn products_of_masked_halves_are_one_product() {
    for (obfuscated, plain) in [
        (
            "((a & #ff) * (a | #ff)) + ((a & #ffffff00) * (~a & #ff))",
            "(a * #ff)",
        ),
        ("a + (b ^ (b | c)) - (a & b)", "((a & ~b) + (c & ~b))"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_repeated_operand_folds_only_next_to_its_own_function() {
    let mut rng = Rng(0x51f0_8a37_c4d2_9be6);
    let (mut folded, mut kept) = (0, 0);
    for _ in 0..4_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let arena = &mut algebra.arena;
        let op = [BinOp::Xor, BinOp::Add][rng.below(2) as usize];
        let terms: Vec<ExprId> = (0..2 + rng.below(3))
            .map(|_| {
                let bits = random_bits(arena, &mut rng, &leaves, 1);
                let coef = [1, 1, 15, 2, 14][rng.below(5) as usize];
                arena.scaled(bits, coef)
            })
            .collect();
        let chain = terms
            .into_iter()
            .reduce(|a, b| arena.bin(op, a, b))
            .unwrap();
        let out = algebra.fold_repeated_operands(chain);
        assert!(
            agree_everywhere(&algebra.arena, chain, out),
            "{} became {}",
            describe(&algebra.arena, chain),
            describe(&algebra.arena, out)
        );
        folded += usize::from(out != chain);
        kept += usize::from(out == chain);
    }
    assert!(folded > 200 && kept > 200, "{folded} folded, {kept} kept");
}

#[test]
fn a_masked_byte_is_read_through_its_extension() {
    let mut s = Sample::new(1, 2);
    s.width = 2;
    let (a, b) = (s.vars[0], s.vars[1]);
    let (one, all) = (s.fd.new_constant(1, 1), s.fd.new_constant(2, 0xfffe));
    let low = s.byte_op(CPUI_INT_XOR, &[a, b]);
    let low = s.byte_op(CPUI_INT_AND, &[low, one]);
    let low = s.op(CPUI_INT_ZEXT, &[low]);
    let (wide, other) = (s.op(CPUI_INT_ZEXT, &[a]), s.op(CPUI_INT_ZEXT, &[b]));
    let sum = s.op(CPUI_INT_ADD, &[wide, other]);
    let high = s.op(CPUI_INT_AND, &[sum, all]);
    let root = s.op(CPUI_INT_ADD, &[high, low]);
    let before = table(&s.fd, &[root], a, b).remove(0);
    let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
    assert_eq!(RuleMba::last("analysis").apply_op(op, &mut s.fd), 1);
    assert_eq!(table(&s.fd, &[root], a, b).remove(0), before);
    assert_eq!(
        s.show_any(root),
        "CPUI_COPY(CPUI_INT_ADD(CPUI_INT_ZEXT(a), CPUI_INT_ZEXT(b)))"
    );
}
