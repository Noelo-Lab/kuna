use std::collections::BTreeMap;
use std::rc::Rc;

use super::super::normal::MAX_ATOMS;
use super::*;

#[test]
fn a_value_read_at_two_depths_is_one_unknown() {
    for (obfuscated, plain) in [
        (
            "((a & b) | (c | d)) - ((a & b) & (c | d))",
            "((a & b) ^ (c | d))",
        ),
        (
            "(a & b) + (c & d) - ((a & b) | (c & d))",
            "((a & b) & (c & d))",
        ),
        (
            "(a ^ b) + (c ^ d) - #2 * ((a ^ b) & (c ^ d))",
            "((a ^ b) ^ (c ^ d))",
        ),
        (
            "(a & b) + (c | d) - #2 * ~(~(a & b) | ~(c | d))",
            "((a & b) ^ (c | d))",
        ),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_shared_sum_is_expanded_when_keeping_it_whole_prints_longer() {
    let mut s = Sample::new(4, 3);
    let (b, c) = (s.vars[1], s.vars[2]);
    let same = s.op(CPUI_INT_OR, &[b, b]);
    let shared = s.op(CPUI_INT_ADD, &[c, same]);
    let sum = s.op(CPUI_INT_ADD, &[b, shared]);
    let sum = s.op(CPUI_INT_ADD, &[sum, shared]);
    let both = s.op(CPUI_INT_AND, &[c, sum]);
    let root = s.op(CPUI_INT_NEGATE, &[both]);
    assert_eq!(
        s.first_phase(root).as_deref(),
        Some("~(((b * #3) + (c * #2)) & c)")
    );
}

#[test]
fn a_shared_value_that_hides_a_shorter_sum_is_expanded() {
    let mut s = Sample::new(4, 3);
    let (a, b, c) = (s.vars[0], s.vars[1], s.vars[2]);
    let either = s.op(CPUI_INT_XOR, &[a, c]);
    let both = s.op(CPUI_INT_AND, &[a, b]);
    let shared = s.op(CPUI_INT_AND, &[both, either]);
    let sum = s.op(CPUI_INT_ADD, &[a, b]);
    let difference = s.op(CPUI_INT_SUB, &[sum, shared]);
    let flipped = s.op(CPUI_INT_NEGATE, &[difference]);
    let root = s.op(CPUI_INT_ADD, &[flipped, shared]);
    assert_eq!(
        s.first_phase(root).as_deref(),
        Some("((((a & c) | (a ^ b)) * #fffffffe) + (a ^ b) + #ffffffff)")
    );
}

#[test]
fn a_shared_value_that_is_a_sum_or_a_product_is_one_unknown() {
    assert_eq!(
        simplify("(a + b) + c * d - #2 * ((a + b) & (c * d))").as_deref(),
        Some("((a + b) ^ (c * d))")
    );
}

const ROWS: usize = 1 << 16;

fn column(arena: &Arena, e: ExprId, known: &mut BTreeMap<ExprId, Rc<[u8]>>) -> Rc<[u8]> {
    if let Some(out) = known.get(&e) {
        return out.clone();
    }
    let out: Rc<[u8]> = match arena.node(e) {
        Node::Const(c) => std::iter::repeat_n(c as u8, ROWS).collect(),
        Node::Leaf(i) => (0..ROWS).map(|row| (row >> (4 * i)) as u8 & 0xf).collect(),
        Node::Not(a) => column(arena, a, known).iter().map(|v| !v & 0xf).collect(),
        Node::Bin(op, a, b) => {
            let (a, b) = (column(arena, a, known), column(arena, b, known));
            a.iter()
                .zip(b.iter())
                .map(|(&a, &b)| op.apply(a.into(), b.into()) as u8 & 0xf)
                .collect()
        }
        Node::Shr(a, by) => column(arena, a, known).iter().map(|v| v >> by).collect(),
        Node::Shl(a, by) => column(arena, a, known)
            .iter()
            .map(|v| v << by & 0xf)
            .collect(),
        Node::Amount(_) | Node::ShiftBy(..) => panic!("a shift by a variable"),
    };
    known.insert(e, out.clone());
    out
}

fn joined(arena: &mut Arena, which: u64, p: ExprId, q: ExprId) -> ExprId {
    let and = arena.bin(BinOp::And, p, q);
    let or = arena.bin(BinOp::Or, p, q);
    let xor = arena.bin(BinOp::Xor, p, q);
    let sum = arena.bin(BinOp::Add, p, q);
    let minus_one = arena.mask();
    let (left, right) = match which {
        0 => (or, arena.scaled(and, minus_one)),
        1 => (sum, arena.scaled(and, minus_one - 1)),
        2 => (sum, arena.scaled(or, minus_one)),
        3 => (xor, arena.scaled(and, 2)),
        _ => (or, and),
    };
    arena.bin(BinOp::Add, left, right)
}

fn layered(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId; 4]) -> ExprId {
    let mut pool = vec![
        random_bits(arena, rng, &leaves[..2], 2),
        random_bits(arena, rng, &leaves[2..], 2),
        random_linear(arena, rng, &leaves[1..3]),
    ];
    let mut last = pool[0];
    for _ in 0..1 + rng.below(4) {
        let p = pool[rng.below(pool.len() as u64) as usize];
        let q = pool[rng.below(pool.len() as u64) as usize];
        last = match rng.below(8) {
            which @ 0..5 => joined(arena, which, p, q),
            5 => arena.not(p),
            6 => arena.bin(BinOp::Xor, p, q),
            _ => arena.bin(BinOp::And, p, q),
        };
        pool.push(last);
    }
    last
}

#[test]
fn trees_with_repeated_subtrees_keep_their_values_on_all_inputs() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let (mut repeating, mut shorter) = (0, 0);
    for _ in 0..600 {
        let mut algebra = Algebra::new(0xf);
        let leaves = std::array::from_fn(|_| algebra.arena.leaf());
        let f = layered(&mut algebra.arena, &mut rng, &leaves);
        repeating += usize::from(!algebra.shared_values(f, algebra.arena.depth(f)).is_empty());
        let g = algebra.simplify(f);
        shorter += usize::from(algebra.arena.size(g) < algebra.arena.size(f));
        let mut known = BTreeMap::new();
        assert!(
            column(&algebra.arena, f, &mut known) == column(&algebra.arena, g, &mut known),
            "{} became {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, g)
        );
    }
    assert!(repeating > 300, "{repeating} trees with a shared value");
    assert!(shorter > 300, "{shorter} trees made shorter");
}

#[test]
fn more_shared_values_than_there_are_unknowns_are_left_to_the_plain_cut() {
    let mut algebra = Algebra::new(0xffff_ffff);
    let [a, b, c] = std::array::from_fn(|_| algebra.arena.leaf());
    let mut f = a;
    for i in 0..MAX_ATOMS as u64 + 4 {
        let s = algebra.arena.scaled(a, 2 * i + 3);
        let or = algebra.arena.bin(BinOp::Or, s, b);
        let and = algebra.arena.bin(BinOp::And, s, c);
        let term = algebra.arena.bin(BinOp::Add, or, and);
        f = algebra.arena.bin(BinOp::Add, f, term);
    }
    let g = algebra.simplify(f);
    let mut rng = Rng(0xbb67_ae85_84ca_a73b);
    for _ in 0..1000 {
        let leaves = [rng.next(), rng.next(), rng.next()];
        assert_eq!(
            evaluate(&algebra.arena, f, &leaves, 0xffff_ffff),
            evaluate(&algebra.arena, g, &leaves, 0xffff_ffff)
        );
    }
}

#[test]
fn rewrites_around_repeated_subtrees_are_identities_on_all_byte_inputs() {
    let mut rng = Rng(0x6a09_e667_f3bc_c909);
    let mut fired = 0;
    for _ in 0..400 {
        let mut s = Sample::new(1, 2);
        let p = random_tree(&mut s, &mut rng, 2);
        let q = random_tree(&mut s, &mut rng, 2);
        let and = s.op(CPUI_INT_AND, &[p, q]);
        let (left, right) = match rng.below(4) {
            0 => (s.op(CPUI_INT_OR, &[p, q]), and),
            1 => {
                let two = s.fd.new_constant(1, 2);
                let sum = s.op(CPUI_INT_ADD, &[p, q]);
                (sum, s.op(CPUI_INT_MULT, &[and, two]))
            }
            2 => {
                let or = s.op(CPUI_INT_OR, &[p, q]);
                (s.op(CPUI_INT_ADD, &[p, q]), or)
            }
            _ => {
                let minus_two = s.fd.new_constant(1, 0xfe);
                let xor = s.op(CPUI_INT_XOR, &[p, q]);
                (xor, s.op(CPUI_INT_MULT, &[and, minus_two]))
            }
        };
        let root = s.op(CPUI_INT_SUB, &[left, right]);
        let (a, b) = (s.vars[0], s.vars[1]);
        let before = table(&s.fd, &[root], a, b).remove(0);
        let text = s.show_any(root);
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        if RuleMba::last("analysis").apply_op(op, &mut s.fd) == 0 {
            continue;
        }
        fired += 1;
        for row in 0..65536u64 {
            let after = evaluate_memo(
                &s.fd,
                root,
                &[(a, row >> 8), (b, row & 0xff)],
                &mut Default::default(),
            );
            assert_eq!(
                after,
                before[row as usize],
                "{text} became {} at a={:#x} b={:#x}",
                s.show_any(root),
                row >> 8,
                row & 0xff
            );
        }
    }
    assert!(fired > 100, "fired {fired}");
}
