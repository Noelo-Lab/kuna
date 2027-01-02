use super::*;
use OpaquePredicateMode::{Auto, Off, On};

pub(super) fn sample_under(mode: OpaquePredicateMode) -> Sample {
    let (mut fd, anchor) = fixture_in(|arch| {
        arch.deobfuscate_mba = true;
        arch.opaque_predicate = mode;
    });
    let vars = (1..=4).map(|i| input(&mut fd, 4, 0x100 * i)).collect();
    Sample {
        fd,
        anchor,
        width: 4,
        vars,
        built: Vec::new(),
    }
}

fn simplify_under(mode: OpaquePredicateMode, text: &str) -> Option<String> {
    let mut s = sample_under(mode);
    let root = s.build(text);
    s.simplified(root)
}

#[test]
fn a_product_with_constant_low_bits_is_folded_unless_opaque_predicates_are_kept() {
    for (obfuscated, plain) in [
        ("b + (a * a & #2)", "b"),
        ("b ^ (a * (a + #1) & #1)", "b"),
        ("(a * a & #2) | (b & ~c)", "(b & ~c)"),
        ("(a | b) + (a & b) + (c * c & #2)", "(a + b)"),
    ] {
        for mode in [Auto, On] {
            let simplified = simplify_under(mode, obfuscated);
            assert_eq!(simplified.as_deref(), Some(plain), "{obfuscated} {mode:?}");
        }
        let kept = simplify_under(Off, obfuscated);
        assert!(
            kept.is_none_or(|text| text.contains(" & #")),
            "{obfuscated}"
        );
    }
}

#[test]
fn a_predicate_beside_a_shift_by_a_variable_follows_the_setting() {
    for (mode, folds) in [(Auto, true), (On, true), (Off, false)] {
        let mut s = sample_under(mode);
        let (value, amount) = (s.vars[2], s.build("a & #1f"));
        let shifted = s.op(CPUI_INT_LEFT, &[value, amount]);
        let square = s.build("b * b & #2");
        let root = s.op(CPUI_INT_OR, &[shifted, square]);
        let simplified = s.simplified(root);
        let is_gone = simplified.as_ref().is_some_and(|text| !text.contains("b"));
        assert_eq!(is_gone, folds, "{mode:?} {simplified:?}");
    }
}

#[test]
fn a_product_whose_low_bits_change_stays_under_every_setting() {
    for text in ["b + (a * a & #4)", "b + (a * c & #2)"] {
        for mode in [Auto, On, Off] {
            assert_eq!(simplify_under(mode, text), None, "{text} {mode:?}");
        }
    }
}

#[test]
fn an_open_switch_keeps_the_predicate_under_every_setting() {
    for (mode, method, keeps) in [
        (Off, Method::Full, true),
        (Off, Method::Unreduced, true),
        (Auto, Method::Unreduced, true),
        (On, Method::Unreduced, true),
        (Auto, Method::Plain, false),
        (On, Method::Full, false),
    ] {
        let mut s = sample_under(mode);
        let root = s.build("a * (a + #1) & #1");
        let mut tree = Tree::of_value(&s.fd, root, method);
        let e = tree.import(&s.fd, root, 0).expect("a tree");
        let simplified = tree.algebra.simplify(e);
        let folded = tree.algebra.arena.as_constant(simplified) == Some(0);
        assert_eq!(folded, !keeps, "{mode:?} {method:?}");
    }
}

#[test]
fn a_tree_rejected_under_one_setting_is_not_rejected_under_the_other() {
    let fingerprint = |mode| {
        let mut s = sample_under(mode);
        let root = s.build("b + (a * a & #2)");
        let mut tree = Tree::of_value(&s.fd, root, Method::Full);
        let e = tree.import(&s.fd, root, 0).expect("a tree");
        let dying = tree.dying(&s.fd, root);
        tree.fingerprint(e, &dying, 3, (true, true))
    };
    assert_eq!(fingerprint(Auto), fingerprint(On));
    assert_ne!(fingerprint(Auto), fingerprint(Off));
}

#[test]
fn the_low_bits_of_a_product_are_called_constant_exactly_when_they_are() {
    let mut rng = Rng(0x6b1d_40f7_2e95_c8a3);
    let (mut constant, mut kept) = (0, 0);
    for _ in 0..12_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let product = random_product(&mut algebra.arena, &mut rng, &leaves);
        let low = algebra.arena.constant(1 + rng.below(3));
        let value = algebra.arena.bin(BinOp::And, product, low);
        let outcome = evaluate(&algebra.arena, value, &[0, 0], 0xf);
        let outcome = algebra.arena.constant(outcome);
        let truth = agree_everywhere(&algebra.arena, value, outcome);
        let [folds, folds_anyway] = [false, true].map(|keeps| {
            algebra.keeps_opaque_predicates = keeps;
            algebra.proofs.clear();
            let proven = algebra.proven_equal(value, outcome);
            let simplified = algebra.simplify(value);
            assert!(
                agree_everywhere(&algebra.arena, value, simplified),
                "{}",
                describe(&algebra.arena, value)
            );
            proven
        });
        assert_eq!(folds, truth, "{}", describe(&algebra.arena, value));
        assert!(truth || !folds_anyway);
        constant += usize::from(folds);
        kept += usize::from(folds && !folds_anyway);
    }
    assert!(
        constant > 1_000 && kept > 100,
        "{constant} constant, {kept} kept"
    );
}
