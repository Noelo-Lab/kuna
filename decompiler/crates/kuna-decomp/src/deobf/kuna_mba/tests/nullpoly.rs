use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::super::normal::{AtomSet, Poly};
use super::*;

const X: AtomSet = 0b01;
const Y: AtomSet = 0b10;

#[test]
fn a_polynomial_that_is_always_zero_is_removed() {
    for (obfuscated, plain) in [
        ("a + (a * a + a) * #80000000", "a"),
        ("b + a * (a + #1) * (a + #2) * #80000000", "b"),
        ("a * (a + #1) * (a + #2) * #80000000", "#0"),
        ("a + b + a * (a - #1) * b * (b - #1) * #40000000", "(a + b)"),
        ("((a * a + a) * #80000000 + a) ^ b", "(a ^ b)"),
        (
            "(a + (a * a + a) * #80000000) & (a * #ffffffff + #ffffffff)",
            "#0",
        ),
        ("a * a * #80000000", "(a * #80000000)"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_product_of_consecutive_values_is_removed_from_a_64_bit_sum() {
    let mut s = Sample::new(8, 2);
    let root = s.build("b + a * (a + #1) * (a + #2) * #8000000000000000");
    assert_eq!(s.simplified(root).as_deref(), Some("b"));
}

#[test]
fn a_polynomial_that_is_only_nearly_zero_stays() {
    for text in [
        "a + (a * a + a) * #40000000",
        "b + a * (a + #1) * (a + #2) * #40000000",
        "a + b + a * (a - #1) * b * (b - #1) * #20000000",
        "((a * a + a) * #40000000 + a) ^ b",
        "a * a * #40000000",
        "a * a * #c0000000 + b + b * #2",
    ] {
        assert_eq!(simplify(text), None, "{text}");
    }
}

fn power(variable: AtomSet, exponent: usize, coef: u64, bits: u32) -> Poly {
    let mut poly = Poly {
        mask: calc_mask(bits as i32 / 8),
        ..Poly::default()
    };
    poly.add_term(vec![variable; exponent], coef, poly.mask);
    poly
}

#[test]
fn a_power_past_the_degree_bound_is_left_as_it_is() {
    let top = 1 << 31;
    let linear = power(X, 1, top, 32);
    assert_eq!(*power(X, 8, top, 32).reduced(), linear);
    let past = power(X, 9, top, 32);
    assert!(matches!(past.reduced(), Cow::Borrowed(_)));
    assert!(!past.is_the_same_function_as(&linear));
}

#[test]
fn a_coefficient_near_zero_is_not_respelled() {
    for coef in [0xffff_ffff, 3, 1 << 30] {
        let square = power(X, 2, coef, 32);
        assert!(matches!(square.reduced(), Cow::Borrowed(_)), "{coef:#x}");
    }
    let square = power(X, 2, 0xc000_0000, 32);
    assert!(square.without_null_terms().is_none());
}

fn evaluate_poly(poly: &Poly, x: u64, y: u64) -> u64 {
    let value = |set: AtomSet| match set {
        X => x,
        Y => y,
        _ => x & y,
    };
    let linear = poly.linear.iter().flat_map(|(&set, coefs)| {
        coefs
            .iter()
            .enumerate()
            .map(move |(b, &c)| c.wrapping_mul(value(set) >> b & 1) << b)
    });
    let products = poly
        .products
        .iter()
        .map(|(key, &c)| key.iter().fold(c, |p, &set| p.wrapping_mul(value(set))));
    linear
        .chain(products)
        .fold(poly.constant, u64::wrapping_add)
        & poly.mask
}

fn function_of(poly: &Poly) -> Vec<u8> {
    let mask = poly.mask;
    (0..=mask)
        .flat_map(|x| (0..=mask).map(move |y| evaluate_poly(poly, x, y) as u8))
        .collect()
}

fn fingerprint(values: &[u8]) -> u64 {
    let mut state = DefaultHasher::new();
    values.hash(&mut state);
    state.finish()
}

fn random_coefficient(rng: &mut Rng, bits: u32, mask: u64) -> u64 {
    match rng.below(4) {
        0 => rng.next() & mask,
        1 => mask,
        _ => (1 + 2 * rng.below(2)) << (u64::from(bits) - 1 - rng.below(3)) & mask,
    }
}

fn random_poly(rng: &mut Rng, bits: u32, variables: &[AtomSet]) -> Poly {
    let mask = (1 << bits) - 1;
    let mut poly = Poly {
        mask,
        constant: rng.below(2) * random_coefficient(rng, bits, mask),
        ..Poly::default()
    };
    for _ in 0..1 + rng.below(3) {
        let mut factors: Vec<AtomSet> = (0..1 + rng.below(4))
            .map(|_| variables[rng.below(variables.len() as u64) as usize])
            .collect();
        factors.sort_unstable();
        poly.add_term(factors, random_coefficient(rng, bits, mask), mask);
    }
    poly.drop_zeros()
}

fn plus_a_falling_product(rng: &mut Rng, bits: u32, poly: &Poly) -> Poly {
    let degree = 2 + rng.below(3);
    let in_x = rng.below(degree + 1);
    let scale = (1 << (u64::from(bits) - 1 - rng.below(4))) & poly.mask;
    let roots = (0..in_x)
        .map(|root| (X, root))
        .chain((0..degree - in_x).map(|root| (Y, root)));
    let terms = roots.fold(vec![(Vec::new(), scale)], |terms, (variable, root)| {
        terms
            .into_iter()
            .flat_map(|(factors, c): (Vec<AtomSet>, u64)| {
                let mut raised = factors.clone();
                raised.push(variable);
                raised.sort_unstable();
                [(raised, c), (factors, c.wrapping_mul(root).wrapping_neg())]
            })
            .collect()
    });
    let mut sum = poly.clone();
    for (factors, c) in terms {
        sum.add_term(factors, c, poly.mask);
    }
    sum.drop_zeros()
}

#[test]
fn polynomials_are_one_function_exactly_when_their_reduced_forms_are_equal() {
    let mut rng = Rng(0x6e75_6c6c_706f_6c79);
    for (bits, rounds) in [(4, 4000), (8, 200)] {
        let mut forms = BTreeMap::new();
        let (mut same, mut different, mut reduced) = (0, 0, 0);
        for _ in 0..rounds {
            let f = random_poly(&mut rng, bits, &[X, Y]);
            let g = plus_a_falling_product(&mut rng, bits, &f);
            let (values, other) = (function_of(&f), function_of(&g));
            assert_eq!(
                f.is_the_same_function_as(&g),
                values == other,
                "{f:?} and {g:?}"
            );
            same += usize::from(values == other);
            different += usize::from(values != other);
            for (poly, values) in [(f, values), (g, other)] {
                let form = poly.reduced().into_owned();
                reduced += usize::from(matches!(poly.reduced(), Cow::Owned(_)));
                assert_eq!(function_of(&form), values, "{poly:?} became {form:?}");
                assert!(matches!(form.reduced(), Cow::Borrowed(_)), "{form:?}");
                let parts = (form.constant, form.linear, form.products);
                let known = forms
                    .entry(fingerprint(&values))
                    .or_insert_with(|| parts.clone());
                assert_eq!(*known, parts, "{poly:?}");
            }
        }
        assert!(same > rounds / 8, "{same} equal pairs at {bits} bits");
        assert!(different > rounds / 8, "{different} unequal at {bits} bits");
        assert!(reduced > rounds / 4, "{reduced} reduced at {bits} bits");
    }
}

#[test]
fn the_product_proof_never_accepts_different_values_beside_a_nearly_null_term() {
    let mut rng = Rng(0x6e65_6172_6e75_6c6c);
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..10_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_product(&mut algebra.arena, &mut rng, &leaves);
        let value = random_bits(&mut algebra.arena, &mut rng, &leaves, 2);
        let one = algebra.arena.constant(1);
        let next = algebra.arena.bin(BinOp::Add, value, one);
        let pair = algebra.arena.bin(BinOp::Mul, value, next);
        let scaled = algebra
            .arena
            .scaled(pair, [2, 4, 8, 12][rng.below(4) as usize]);
        let g = algebra.arena.bin(BinOp::Add, f, scaled);
        let proven = algebra.proven_equal(f, g);
        let simplified = algebra.simplify(g);
        assert!(
            agree_everywhere(&algebra.arena, g, simplified),
            "{}",
            describe(&algebra.arena, g)
        );
        if proven {
            accepted += 1;
            assert!(
                agree_everywhere(&algebra.arena, f, g),
                "{}",
                describe(&algebra.arena, g)
            );
        } else {
            refused += 1;
        }
    }
    assert!(accepted > 2_000, "{accepted} accepted");
    assert!(refused > 2_000, "{refused} refused");
}

#[test]
fn reducing_keeps_the_value_over_conjunctions_and_per_bit_coefficients() {
    let mut rng = Rng(0x7065_7262_6974_7321);
    let mut reduced = 0;
    for _ in 0..3000 {
        let mut poly = random_poly(&mut rng, 4, &[X, Y, X | Y]);
        let coefs = (0..4).map(|b| rng.next() & (0xf >> b)).collect();
        let set = [X, Y, X | Y][rng.below(3) as usize];
        poly.linear.insert(set, coefs);
        let form = poly.reduced();
        reduced += usize::from(matches!(form, Cow::Owned(_)));
        assert_eq!(function_of(&form), function_of(&poly), "{poly:?}");
    }
    assert!(reduced > 500, "{reduced} reduced");
}
