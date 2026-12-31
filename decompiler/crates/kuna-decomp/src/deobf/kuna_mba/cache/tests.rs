use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};

use super::super::super::kuna_residuerules::tests::{check, fixture_in, input};
use super::super::super::kuna_residuerules::{constant_value, def_of, insert};
use super::super::expr::BinOp;
use super::super::normal::Poly;
use super::super::RuleMba;
use super::*;
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

struct Function {
    fd: Funcdata,
    anchor: OpId,
    vars: Vec<VarnodeId>,
}

impl Function {
    fn new() -> Self {
        let (mut fd, anchor) = fixture_in(|arch| arch.deobfuscate_mba = true);
        let vars = (1..=4).map(|i| input(&mut fd, 4, 0x100 * i)).collect();
        Self { fd, anchor, vars }
    }

    fn op(&mut self, code: OpCode, a: VarnodeId, b: VarnodeId) -> VarnodeId {
        insert(&mut self.fd, self.anchor, code, 4, &[a, b])
    }

    fn two_hidden_xors(&mut self) -> VarnodeId {
        let [a, b, c, d] = self.vars[..] else {
            panic!("four inputs")
        };
        let either = self.op(CPUI_INT_OR, c, d);
        let both = self.op(CPUI_INT_AND, c, d);
        let right = self.op(CPUI_INT_SUB, either, both);
        let either = self.op(CPUI_INT_OR, a, b);
        let both = self.op(CPUI_INT_AND, a, b);
        let left = self.op(CPUI_INT_SUB, either, both);
        self.op(CPUI_INT_ADD, left, right)
    }

    fn spelling(&self, vn: VarnodeId) -> String {
        if let Some(i) = self.vars.iter().position(|&v| v == vn) {
            return format!("v{i}");
        }
        if let Some(c) = constant_value(&self.fd, vn) {
            return format!("{c:#x}");
        }
        let (code, inputs) = def_of(&self.fd, vn).expect("an operation");
        let inputs: Vec<String> = inputs.into_iter().map(|i| self.spelling(i)).collect();
        format!("{code:?}({})", inputs.join(", "))
    }

    fn rewrite(&mut self, rule: &mut RuleMba, root: VarnodeId) -> String {
        let vars = self.vars.clone();
        check(&mut self.fd, rule, root, &vars).expect("a rewrite");
        self.spelling(root)
    }
}

#[test]
fn a_tree_with_one_operation_to_save_is_solved_only_if_a_value_it_reads_could_replace_it() {
    let mut f = Function::new();
    let [a, b, c, _] = f.vars[..] else {
        panic!("four inputs")
    };
    let either = f.op(CPUI_INT_OR, a, b);
    let both = f.op(CPUI_INT_AND, a, b);
    let sum = f.op(CPUI_INT_ADD, a, b);
    let part = f.op(CPUI_INT_AND, sum, c);
    for read_again in [either, both, sum, part] {
        f.op(CPUI_INT_XOR, read_again, c);
    }
    let needs_a_new_sum = f.op(CPUI_INT_ADD, either, both);
    let already_read = f.op(CPUI_INT_OR, sum, part);
    let vars = f.vars.clone();
    let mut rule = RuleMba::new("analysis");
    assert_eq!(check(&mut f.fd, &mut rule, needs_a_new_sum, &vars), None);
    assert_eq!(rule.cache.solved, 0);
    check(&mut f.fd, &mut rule, already_read, &vars).expect("a rewrite");
    assert_eq!(def_of(&f.fd, already_read), Some((CPUI_COPY, vec![sum])));
    assert_eq!(rule.cache.solved, 1);
}

#[test]
fn a_tree_solved_twice_is_solved_once_and_gives_the_same_operations() {
    let mut f = Function::new();
    let (first, second) = (f.two_hidden_xors(), f.two_hidden_xors());
    let mut rule = RuleMba::new("analysis");
    let solved = f.rewrite(&mut rule, first);
    let once = rule.cache.solved;
    assert_eq!(f.rewrite(&mut rule, second), solved);
    assert_eq!(rule.cache.solved, once);

    let mut uncached = Function::new();
    let root = uncached.two_hidden_xors();
    assert_eq!(
        uncached.rewrite(&mut RuleMba::new("analysis"), root),
        solved
    );
}

#[test]
fn trees_that_differ_only_in_which_values_survive_do_not_share_an_answer() {
    let mut cache = Cache::default();
    let mut solve = |survives: bool| {
        let mut algebra = Algebra::new(calc_mask(4));
        let arena = &mut algebra.arena;
        let [x, y, z] = [arena.leaf(), arena.leaf(), arena.leaf()];
        let either = arena.bin(BinOp::Or, x, y);
        let both = arena.bin(BinOp::And, x, y);
        let negated = arena.scaled(both, arena.mask());
        let hidden = arena.bin(BinOp::Add, either, negated);
        let root = arena.bin(BinOp::Xor, hidden, z);
        if survives {
            algebra.survivors.insert(hidden);
        }
        let best = cache.simplify(&mut algebra, root);
        (best == root, cache.solved)
    };
    assert_eq!(solve(false), (false, 1));
    assert_eq!(solve(true), (true, 2));
    assert_eq!(solve(false), (false, 2));
    assert_eq!(solve(true), (true, 2));
}

#[test]
fn an_answer_that_folds_an_opaque_predicate_is_not_given_where_it_is_kept() {
    let mut cache = Cache::default();
    let mut solve = |keeps: bool| {
        let mut algebra = Algebra {
            keeps_opaque_predicates: keeps,
            ..Algebra::new(calc_mask(4))
        };
        let arena = &mut algebra.arena;
        let x = arena.leaf();
        let square = arena.bin(BinOp::Mul, x, x);
        let second = arena.constant(2);
        let root = arena.bin(BinOp::And, square, second);
        let best = cache.simplify(&mut algebra, root);
        (algebra.arena.as_constant(best), cache.solved)
    };
    assert_eq!(solve(false), (Some(0), 1));
    assert_eq!(solve(true), (None, 2));
    assert_eq!(solve(false), (Some(0), 2));
    assert_eq!(solve(true), (None, 2));
}

#[test]
fn a_known_answer_leaves_the_algebra_as_a_new_one_does() {
    let mut cache = Cache::default();
    let mut solve = || {
        let mut algebra = Algebra::new(calc_mask(4));
        let arena = &mut algebra.arena;
        let [x, y] = [arena.leaf(), arena.leaf()];
        let either = arena.bin(BinOp::Or, x, y);
        let both = arena.bin(BinOp::And, x, y);
        let (either, both) = (arena.shr(either, 3), arena.shr(both, 3));
        let negated = arena.scaled(both, arena.mask());
        let root = arena.bin(BinOp::Add, either, negated);
        let best = cache.simplify(&mut algebra, root);
        assert_ne!(best, root);
        assert!(algebra.effort > 0);
        let state = (
            algebra.fuel,
            algebra.effort,
            algebra.pushes_shifts,
            algebra.proofs,
        );
        (cache.solved, state)
    };
    let (new, known) = (solve(), solve());
    assert_eq!((new.0, known.0), (1, 1));
    assert_eq!(new.1, known.1);
}

#[test]
fn a_full_cache_starts_over_and_never_holds_an_entry_larger_than_its_limit() {
    let entry = mem::size_of::<(u32, u32)>() + 100;
    let mut cache = Bounded::new(2 * entry);
    cache.insert(1u32, 10u32, 100);
    cache.insert(2, 20, 100);
    assert_eq!((cache.get(&1), cache.get(&2)), (Some(&10), Some(&20)));
    cache.insert(3, 30, 100);
    assert_eq!(
        (cache.get(&1), cache.get(&2), cache.get(&3)),
        (None, None, Some(&30))
    );
    cache.insert(4, 40, 2 * entry);
    assert_eq!((cache.get(&3), cache.get(&4)), (Some(&30), None));
    assert_eq!(cache.bytes, entry);
}

#[test]
fn a_polynomial_read_at_another_width_is_planned_again() {
    let mut plans = Plans::default();
    let poly = Poly::default();
    let mut planned = Vec::new();
    for full in [0xff, 0xff, 0xffff, 0xff] {
        plans.of(&poly, full, Ties::KeepTheFirst, |_, full, _| {
            planned.push(full);
            None
        });
    }
    assert_eq!(planned, [0xff, 0xffff, 0xff]);
}

#[test]
fn a_plan_is_not_reused_where_ties_are_broken_differently() {
    let mut plans = Plans::default();
    let poly = Poly::default();
    let mut planned = Vec::new();
    for ties in [
        Ties::KeepTheFirst,
        Ties::TakeFewestOperands,
        Ties::TakeFewestOperands,
    ] {
        plans.of(&poly, 0xff, ties, |_, _, ties| {
            planned.push(ties);
            None
        });
    }
    assert_eq!(planned, [Ties::KeepTheFirst, Ties::TakeFewestOperands]);
}
