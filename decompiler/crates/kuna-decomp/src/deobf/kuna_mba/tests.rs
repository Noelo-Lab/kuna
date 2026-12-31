use std::iter::Peekable;
use std::str::Chars;

use kuna_base::address::Address;

use super::super::kuna_residuerules::def_of;
use super::super::kuna_residuerules::tests::{check, evaluate_memo, fixture_in, input, table, Rng};
use super::expr::{Arena, BinOp, ExprId, Node};
use super::normal::UNCUT;
use super::*;
use crate::ruleaction_1::RuleAndDistribute;

mod cases;
mod dying;
mod held;
mod kept;
mod limits;
mod lowbits;
mod masked;
mod nullpoly;
mod pieces;
mod predicate;
mod repeated;
mod shared;
mod shifts;
mod spell;
mod varshift;

struct Sample {
    fd: Funcdata,
    anchor: OpId,
    width: i32,
    vars: Vec<VarnodeId>,
    built: Vec<VarnodeId>,
}

impl Sample {
    fn new(width: i32, vars: usize) -> Self {
        Self::configured(width, vars, true)
    }

    fn configured(width: i32, vars: usize, enabled: bool) -> Self {
        let (mut fd, anchor) = fixture_in(|arch| arch.deobfuscate_mba = enabled);
        let vars = (0..vars)
            .map(|i| input(&mut fd, width, 0x100 * (i as u64 + 1)))
            .collect();
        Self {
            fd,
            anchor,
            width,
            vars,
            built: Vec::new(),
        }
    }

    fn op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
        let out = insert(&mut self.fd, self.anchor, code, self.width, inputs);
        self.built.push(out);
        out
    }

    fn drop_unread(&mut self, root: VarnodeId) {
        for vn in std::mem::take(&mut self.built).into_iter().rev() {
            let unread = self
                .fd
                .vbank()
                .get(vn)
                .filter(|v| vn != root && v.descend_iter().next().is_none())
                .and_then(|v| v.get_def());
            if let Some(op) = unread {
                self.fd.op_destroy(op);
            }
        }
    }

    fn shift(&mut self, code: OpCode, a: VarnodeId, by: u64) -> VarnodeId {
        let by = self.fd.new_constant(4, by);
        self.op(code, &[a, by])
    }

    fn rotate(&mut self, a: VarnodeId, by: u64) -> VarnodeId {
        let high = self.shift(CPUI_INT_LEFT, a, by);
        let low = self.shift(CPUI_INT_RIGHT, a, 8 * self.width as u64 - by);
        self.op(CPUI_INT_OR, &[high, low])
    }

    fn build(&mut self, text: &str) -> VarnodeId {
        let mut chars = text.chars().peekable();
        let out = self.sum(&mut chars);
        assert_eq!(chars.next(), None, "trailing text in {text}");
        out
    }

    fn sum(&mut self, s: &mut Peekable<Chars>) -> VarnodeId {
        let mut left = self.product(s);
        loop {
            skip_spaces(s);
            let code = match s.peek() {
                Some('+') => CPUI_INT_ADD,
                Some('-') => CPUI_INT_SUB,
                Some('&') => CPUI_INT_AND,
                Some('|') => CPUI_INT_OR,
                Some('^') => CPUI_INT_XOR,
                _ => return left,
            };
            s.next();
            let right = self.product(s);
            left = self.op(code, &[left, right]);
        }
    }

    fn product(&mut self, s: &mut Peekable<Chars>) -> VarnodeId {
        let mut left = self.unary(s);
        loop {
            skip_spaces(s);
            if s.peek() != Some(&'*') {
                return left;
            }
            s.next();
            let right = self.unary(s);
            left = self.op(CPUI_INT_MULT, &[left, right]);
        }
    }

    fn unary(&mut self, s: &mut Peekable<Chars>) -> VarnodeId {
        skip_spaces(s);
        match s.next().expect("an operand") {
            '~' => {
                let a = self.unary(s);
                self.op(CPUI_INT_NEGATE, &[a])
            }
            '-' => {
                let a = self.unary(s);
                self.op(CPUI_INT_2COMP, &[a])
            }
            '(' => {
                let a = self.sum(s);
                skip_spaces(s);
                assert_eq!(s.next(), Some(')'));
                a
            }
            c @ 'a'..='d' => self.vars[c as usize - 'a' as usize],
            '#' => {
                let mut digits = String::new();
                while let Some(d) = s.next_if(char::is_ascii_hexdigit) {
                    digits.push(d);
                }
                let value = u64::from_str_radix(&digits, 16).expect("a hexadecimal constant");
                self.fd
                    .new_constant(self.width, value & calc_mask(self.width))
            }
            c => panic!("unexpected {c:?}"),
        }
    }

    fn show(&self, vn: VarnodeId) -> String {
        if let Some(i) = self.vars.iter().position(|&v| v == vn) {
            return char::from(b'a' + i as u8).to_string();
        }
        if let Some(c) = constant_value(&self.fd, vn) {
            return format!("#{c:x}");
        }
        let (code, inputs) = def_of(&self.fd, vn).expect("an operation");
        let mut parts: Vec<String> = match code {
            CPUI_INT_ADD => self.addends(vn).into_iter().map(|i| self.show(i)).collect(),
            _ => inputs.iter().map(|&i| self.show(i)).collect(),
        };
        let symbol = match code {
            CPUI_COPY => return parts.remove(0),
            CPUI_INT_NEGATE => return format!("~{}", parts[0]),
            CPUI_SUBPIECE => return format!("low({})", parts[0]),
            CPUI_INT_LEFT => return format!("({} << {})", parts[0], parts[1]),
            CPUI_INT_RIGHT => return format!("({} >> {})", parts[0], parts[1]),
            CPUI_INT_ADD => " + ",
            CPUI_INT_MULT => " * ",
            CPUI_INT_AND => " & ",
            CPUI_INT_OR => " | ",
            CPUI_INT_XOR => " ^ ",
            other => panic!("unexpected {other:?}"),
        };
        parts.sort_by_key(|p| (p.starts_with('#'), p.clone()));
        format!("({})", parts.join(symbol))
    }

    fn addends(&self, vn: VarnodeId) -> Vec<VarnodeId> {
        match def_of(&self.fd, vn) {
            Some((CPUI_INT_ADD, inputs)) => {
                inputs.into_iter().flat_map(|i| self.addends(i)).collect()
            }
            _ => vec![vn],
        }
    }

    fn first_phase(&mut self, root: VarnodeId) -> Option<String> {
        let vars = self.vars.clone();
        check(&mut self.fd, &mut RuleMba::new("analysis"), root, &vars)?;
        Some(self.show(root))
    }

    fn simplified(&mut self, root: VarnodeId) -> Option<String> {
        let vars = self.vars.clone();
        let first = self.first_phase(root).is_some();
        if first {
            self.drop_unread(root);
        }
        let value = def_of(&self.fd, root)
            .filter(|&(code, _)| code == CPUI_COPY)
            .map_or(root, |(_, inputs)| inputs[0]);
        let last = def_of(&self.fd, value)
            .and_then(|_| check(&mut self.fd, &mut RuleMba::last("analysis"), value, &vars));
        (first || last.is_some()).then(|| self.show(root))
    }
}

fn skip_spaces(s: &mut Peekable<Chars>) {
    while s.next_if_eq(&' ').is_some() {}
}

fn simplify(text: &str) -> Option<String> {
    let mut s = Sample::new(4, 4);
    let root = s.build(text);
    s.simplified(root)
}

#[test]
fn linear_identities_collapse_to_the_original_operation() {
    for (obfuscated, plain) in [
        ("(a | b) + (a & b)", "(a + b)"),
        ("(a ^ b) + (a & b) * #2", "(a + b)"),
        ("(a | b) - (a & b)", "(a ^ b)"),
        ("(a ^ b) + (a & b)", "(a | b)"),
        ("(a ^ b) - (~a & b) * #2", "((b * #ffffffff) + a)"),
        ("a + (a | b) + (a & b) - a - b", "a"),
        ("(a & b) + (a & ~b)", "a"),
        ("(a | b) - a + (a & b)", "b"),
        ("~a + #1 + (a | #0) + (a & b)", "(a & b)"),
        ("(a & ~b) - (~a & b) + b - a", "#0"),
        ("(a | b) + (~a | b) - ~a", "(a + b)"),
        ("(~a + a) * #7f + #f2", "#73"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_long_linear_combination_keeps_only_its_two_live_terms() {
    let text = "#4 * (~a & b) - (a ^ b) - (a | b) + #4 * ~(a | b) - ~(a ^ b) - ~b - (a | ~b) + #1 + #6 * a + #5 * ~a + (~a ^ b) + #6";
    assert_eq!(
        simplify(text).as_deref(),
        Some("(((a & b) * #2) + (a * #fffffffb))")
    );
}

#[test]
fn a_product_split_over_bitwise_halves_is_one_multiplication() {
    assert_eq!(
        simplify("(a & b) * (a | b) + (a & ~b) * (~a & b)").as_deref(),
        Some("(a * b)")
    );
}

#[test]
fn nested_layers_unfold_through_shared_and_respelled_values() {
    for (obfuscated, plain) in [
        (
            "(((a ^ b) + (a & b) * #2) | c) + (((a ^ b) + (a & b) * #2) & c)",
            "(a + b + c)",
        ),
        (
            "((a + b) ^ c) + #2 * (((a | b) + (a & b)) & c)",
            "(a + b + c)",
        ),
        (
            "((a * b) | c) + (((a & b) * (a | b) + (a & ~b) * (~a & b)) & c)",
            "((a * b) + c)",
        ),
        ("((a + b) & c) - ((#0 - a - b - #1) | c)", "(a + b + #1)"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn constant_masks_join() {
    for (obfuscated, plain) in [
        ("(a & #ff) + (a & #ffffff00)", "a"),
        ("(a & #ff) + (a & #ff00)", "(a & #ffff)"),
        ("(a | #ff) + (a & #ff) - #ff", "a"),
        ("(a ^ #ff) + #2 * (a & #ff)", "(a + #ff)"),
        ("(a & #5c) * #fffffffe + a + #5c", "(a ^ #5c)"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_masked_term_has_its_shortest_mask_and_multiplier() {
    for (obfuscated, plain) in [
        ("(a & #8) - (a & #8) * #3", "((a & #8) * #fffffffe)"),
        ("(a & #f0) - (a & #f0) * #2", "((a & #f0) * #ffffffff)"),
        ("(a & #8) * #2 + (a & #8) * #3", "((a & #8) * #5)"),
        (
            "(a & #80000000) * #2 + (a & #80000000) * #3",
            "(a & #80000000)",
        ),
        (
            "(a & #3) * #20000000 + (a & #3) * #20000000",
            "(a * #40000000)",
        ),
        (
            "((a ^ #8) & #18) * #3 - ((a ^ #8) & #18) * #5",
            "(((a ^ #8) & #18) * #fffffffe)",
        ),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

impl Sample {
    fn low_byte(&mut self, vn: VarnodeId) -> VarnodeId {
        let zero = self.fd.new_constant(4, 0);
        insert(&mut self.fd, self.anchor, CPUI_SUBPIECE, 1, &[vn, zero])
    }

    fn byte_op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
        insert(&mut self.fd, self.anchor, code, 1, inputs)
    }
}

#[test]
fn a_byte_of_wider_arithmetic_is_solved_at_the_width_it_is_read() {
    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let xor = s.op(CPUI_INT_XOR, &[a, b]);
    let and = s.op(CPUI_INT_AND, &[a, b]);
    let one = s.fd.new_constant(4, 1);
    let carry = s.op(CPUI_INT_LEFT, &[and, one]);
    let (xor, carry) = (s.low_byte(xor), s.low_byte(carry));
    let sum = s.byte_op(CPUI_INT_ADD, &[xor, carry]);
    assert_eq!(s.simplified(sum).as_deref(), Some("(low(a) + low(b))"));
}

#[test]
fn a_shifted_byte_cancels_against_its_multiple() {
    let mut s = Sample::new(4, 1);
    let a = s.vars[0];
    let five = s.fd.new_constant(4, 5);
    let shifted = s.op(CPUI_INT_LEFT, &[a, five]);
    let shifted = s.low_byte(shifted);
    let low = s.low_byte(a);
    let factor = s.fd.new_constant(1, 0xe0);
    let multiple = s.byte_op(CPUI_INT_MULT, &[low, factor]);
    let zero = s.byte_op(CPUI_INT_ADD, &[shifted, multiple]);
    let letter = s.fd.new_constant(1, 0x73);
    let sum = s.byte_op(CPUI_INT_ADD, &[zero, letter]);
    assert_eq!(s.simplified(sum).as_deref(), Some("#73"));
}

#[test]
fn a_truncation_read_elsewhere_is_kept_and_reused() {
    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let (low_a, low_b) = (s.low_byte(a), s.low_byte(b));
    s.byte_op(CPUI_INT_MULT, &[low_a, low_b]);
    let or = s.op(CPUI_INT_OR, &[a, b]);
    let or = s.low_byte(or);
    let and = s.byte_op(CPUI_INT_AND, &[low_a, low_b]);
    let sum = s.byte_op(CPUI_INT_ADD, &[or, and]);
    s.simplified(sum).expect("a simplification");
    let (code, inputs) = def_of(&s.fd, sum).unwrap();
    assert_eq!(code, CPUI_INT_ADD);
    assert!(inputs.contains(&low_a) && inputs.contains(&low_b));
}

#[test]
fn a_value_repeated_in_a_chain_of_one_bitwise_operator_is_read_once() {
    for (obfuscated, plain) in [
        ("a ^ #ff ^ a ^ b", "(b ^ #ff)"),
        ("a | b | a", "(a | b)"),
        ("(a & b) & (c & a)", "((b & c) & a)"),
        ("(a ^ b ^ a) & (c | d)", "((c | d) & b)"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn ordinary_code_is_left_alone() {
    for text in [
        "(a & #ff) + b * #4",
        "(a ^ b) + #1",
        "a * b + a",
        "(a + #f) & #fffffff0",
        "(a & #7) * #8 + (a & #38)",
        "((a + b) & c) + ((a + b) ^ d)",
        "a + b + c + d",
        "(a & b) | (c & d)",
        "(a & b) | (a & c)",
        "(a ^ b) & (a | c)",
        "~a + ~a * #2 + ~b - #4",
        "((a ^ #0a0a0a0a) * #ffffffff + #1010100) | a",
        "(#1010100 - (a ^ #0a0a0a0a)) | a",
    ] {
        assert_eq!(simplify(text), None, "{text}");
    }
}

#[test]
fn a_value_reused_below_a_truncation_is_left_alone_unless_an_input_cancels() {
    let mut s = Sample::new(4, 2);
    let (a, b) = (s.vars[0], s.vars[1]);
    let next = s.op(CPUI_INT_ADD, &[a, b]);
    let one = s.fd.new_constant(4, 1);
    let doubled = s.op(CPUI_INT_LEFT, &[a, one]);
    let (next, doubled) = (s.low_byte(next), s.low_byte(doubled));
    let sum = s.byte_op(CPUI_INT_ADD, &[next, doubled]);
    assert_eq!(s.simplified(sum), None);
}

#[test]
fn adding_the_top_bit_joins_the_masks_around_it() {
    for (obfuscated, plain) in [
        ("((a ^ #80000007) + #80000000) ^ #7", Some("a")),
        ("(a ^ #7) + #80000000", Some("(a ^ #80000007)")),
        ("(a + #7) ^ #80000000", Some("(a + #80000007)")),
        ("a + #80000000", None),
        ("(a + b) + #80000000", None),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), plain, "{obfuscated}");
    }
}

#[test]
fn a_rewritten_tree_gives_nothing_more_to_do() {
    for text in [
        "(a & #2) ^ ((((a ^ #80000001) + #80000000) ^ #1) & b)",
        "(a ^ #7) + #80000000",
        "((a ^ #80000007) + #80000000) ^ #7",
        "(((a ^ #80000001) + #80000000) | b) + (((a ^ #1) & b))",
    ] {
        let mut s = Sample::new(4, 2);
        let root = s.build(text);
        s.simplified(root).expect("a simplification");
        assert_eq!(s.simplified(root), None, "{text}");
    }
}

#[test]
fn the_last_phase_returns_to_an_operation_only_to_leave_less_of_it() {
    let mut s = Sample::new(4, 2);
    s.fd.kuna_mba_rewrote = true;
    let leaf = s.build("(a | b) - a + (a & b)");
    let root = s.build("(a ^ b) + (a & b) * #2");
    let (code, spelled) = def_of(&s.fd, root).unwrap();
    let (_, spelled_leaf) = def_of(&s.fd, leaf).unwrap();
    let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
    let mut last = RuleMba::last("analysis");

    assert_eq!(last.apply_op(op, &mut s.fd), 1);
    set_op(&mut s.fd, op, code, &spelled);
    assert_eq!(last.apply_op(op, &mut s.fd), 0);
    set_op(&mut s.fd, op, code, &spelled_leaf);
    assert_eq!(last.apply_op(op, &mut s.fd), 1);
}

#[test]
fn the_last_phase_stops_at_an_address_where_new_operations_keep_appearing() {
    let mut s = Sample::new(4, 2);
    s.fd.kuna_mba_rewrote = true;
    let mut last = RuleMba::last("analysis");
    let mut rewrites = || {
        let root = s.build("(a ^ b) + (a & b) * #2");
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        last.apply_op(op, &mut s.fd)
    };

    for _ in 0..settled::MAX_REWRITES_AT_ONE_ADDRESS {
        assert_eq!(rewrites(), 1);
    }
    assert_eq!(rewrites(), 0);
}

#[test]
fn a_mask_distributed_over_an_or_is_not_joined_again() {
    for (text, bits) in [
        ("(a * #10 | b) & c", [u64::MAX, 0xf, 0x10]),
        ("(a | b * #10) & c", [0xf, u64::MAX, 0x10]),
        ("(a | (b + (b & c))) & #ff", [0xf, u64::MAX, u64::MAX]),
    ] {
        let mut s = Sample::new(4, 3);
        for (&vn, bits) in s.vars.iter().zip(bits) {
            s.fd.vbank_mut().get_mut(vn).unwrap().set_nz_mask(bits);
        }
        let root = s.build(text);
        let op = s.fd.vbank().get(root).unwrap().get_def().unwrap();
        let distributed = RuleAndDistribute::new("analysis").apply_op(op, &mut s.fd);
        assert_eq!(distributed, 1, "{text}");
        assert_eq!(s.simplified(root), None, "{text}");
    }
}

#[test]
fn a_value_added_and_taken_away_again_drops_out() {
    for (obfuscated, plain) in [
        ("(a + b) - b", "a"),
        ("(c + ((a + b) & #7ffffff8)) - ((a + b) & #7ffffff8)", "c"),
        ("((a + b) - (c ^ #5)) + ((c ^ #5) + #9)", "(a + b + #9)"),
        (
            "(((a - #5) ^ #80000077) + (b ^ #80000000) - b ^ #77) + #5",
            "a",
        ),
        ("((a + #5 + (b ^ #80000000)) - b) ^ #80000000", "(a + #5)"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn an_inner_mask_the_outer_mask_repeats_does_not_stop_a_value_from_cancelling() {
    for (obfuscated, plain) in [
        ("(((a + b) & #ffff) - b) & #ffff", Some("(a & #ffff)")),
        ("(((a + #5) & #ffff) - (a + #4)) & #ffff", Some("#1")),
        (
            "(((a + b) & #ffff) * #3 - b * #3) & #7fff",
            Some("((a * #3) & #7fff)"),
        ),
        ("(((a + b) & #ff) - b) & #ffff", None),
        ("((a + b) & #ffff) - b", None),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), plain, "{obfuscated}");
    }
}

#[test]
fn a_difference_tested_for_its_sign_keeps_its_spelling() {
    for text in ["(a + b) - b", "(a + d) - (d + #8)"] {
        for bound in [0, u64::MAX, 5] {
            let mut s = Sample::on_the_stack(8);
            let difference = s.build(text);
            let bound_input = s.fd.new_constant(8, bound);
            insert(
                &mut s.fd,
                s.anchor,
                CPUI_INT_SLESS,
                1,
                &[difference, bound_input],
            );
            let kept = s.simplified(difference).is_none();
            assert_eq!(kept, bound != 5, "{text} against {bound:#x}");
        }
    }
}

#[test]
fn a_difference_tested_for_zero_is_kept_when_its_sides_are_compared_again() {
    for compared_again in [false, true] {
        let mut s = Sample::new(8, 4);
        let a = s.vars[0];
        let sum = s.build("a + b");
        let difference = s.op(CPUI_INT_SUB, &[sum, a]);
        let zero = s.fd.new_constant(8, 0);
        let test = |s: &mut Sample, code, inputs: &[VarnodeId]| {
            let out = insert(&mut s.fd, s.anchor, code, 1, inputs);
            insert(&mut s.fd, s.anchor, CPUI_BOOL_NEGATE, 1, &[out]);
        };
        test(&mut s, CPUI_INT_EQUAL, &[difference, zero]);
        if compared_again {
            test(&mut s, CPUI_INT_LESS, &[sum, a]);
        }
        assert_eq!(s.simplified(difference).is_none(), compared_again);
    }
}

#[test]
fn a_difference_that_is_always_zero_is_folded_whatever_reads_its_sides() {
    let mut s = Sample::new(8, 4);
    let left = s.build("(a | b) - (a & b)");
    let right = s.build("a ^ b");
    let difference = s.op(CPUI_INT_SUB, &[left, right]);
    let zero = s.fd.new_constant(8, 0);
    for (code, inputs) in [
        (CPUI_INT_EQUAL, [difference, zero]),
        (CPUI_INT_LESS, [left, right]),
    ] {
        let out = insert(&mut s.fd, s.anchor, code, 1, &inputs);
        insert(&mut s.fd, s.anchor, CPUI_BOOL_NEGATE, 1, &[out]);
    }
    assert_eq!(s.simplified(difference).as_deref(), Some("#0"));
}

#[test]
fn a_value_with_many_readers_follows_the_pieces_that_come_and_go() {
    let mut s = Sample::new(4, 3);
    let lane = s.build("a + b");
    let (b, c) = (s.vars[1], s.vars[2]);
    let readers: Vec<OpId> = (0..40)
        .map(|_| {
            let out = insert(&mut s.fd, s.anchor, CPUI_INT_XOR, 16, &[lane, c]);
            s.fd.vbank().get(out).unwrap().get_def().unwrap()
        })
        .collect();
    let low = insert(&mut s.fd, s.anchor, CPUI_PIECE, 8, &[c, b]);
    let joins_later = s.fd.vbank().get(low).unwrap().get_def().unwrap();
    insert(&mut s.fd, s.anchor, CPUI_PIECE, 16, &[low, low]);
    assert!(!is_vector_lane(&s.fd, lane));
    s.fd.op_set_opcode_code(readers[7], CPUI_PIECE);
    assert!(is_vector_lane(&s.fd, lane));
    for &reader in &readers[..20] {
        set_op(&mut s.fd, reader, CPUI_INT_XOR, &[b, c]);
    }
    assert!(!is_vector_lane(&s.fd, lane));
    s.fd.op_set_input(joins_later, lane, 0).unwrap();
    assert!(is_vector_lane(&s.fd, lane));
}

#[test]
fn a_lane_of_a_vector_is_neither_rewritten_nor_read_through() {
    for vector in [false, true] {
        for (text, plain) in [("(a ^ b) + (a & b) * #2", "(a + b)"), ("(a + b) - b", "a")] {
            let mut s = Sample::new(4, 3);
            let lane = s.build(text);
            let low = insert(&mut s.fd, s.anchor, CPUI_PIECE, 8, &[s.vars[2], lane]);
            if vector {
                insert(&mut s.fd, s.anchor, CPUI_PIECE, 16, &[low, low]);
            }
            let simplified = s.simplified(lane);
            assert_eq!(simplified.as_deref(), (!vector).then_some(plain), "{text}");
        }
    }
    for vector in [false, true] {
        let mut s = Sample::new(4, 3);
        let lane = s.build("a + b");
        let size = if vector { 16 } else { 8 };
        insert(&mut s.fd, s.anchor, CPUI_PIECE, size, &[s.vars[2], lane]);
        let b = s.vars[1];
        let difference = s.op(CPUI_INT_SUB, &[lane, b]);
        assert_eq!(s.simplified(difference).is_some(), !vector);
    }
}

#[test]
fn a_value_printed_inline_is_not_read_a_second_time() {
    for read_already in [false, true] {
        let mut s = Sample::new(4, 3);
        let (a, c) = (s.vars[0], s.vars[2]);
        let masked = s.build("a & b");
        let difference = s.op(CPUI_INT_SUB, &[masked, a]);
        s.op(CPUI_INT_MULT, &[difference, c]);
        if read_already {
            s.op(CPUI_INT_NEGATE, &[masked]);
        }
        let sum = s.op(CPUI_INT_ADD, &[a, difference]);
        assert_eq!(s.simplified(sum).is_some(), read_already);
    }
}

#[test]
fn a_new_wide_mask_is_not_worth_one_operation() {
    for shared in [false, true] {
        let mut s = Sample::new(4, 3);
        let (a, c) = (s.vars[0], s.vars[2]);
        let aligned = s.build("a & #ffffffc0");
        let within = s.op(CPUI_INT_SUB, &[a, aligned]);
        let size = s.fd.new_constant(4, 0x40);
        let rest = s.op(CPUI_INT_SUB, &[size, within]);
        let next = s.op(CPUI_INT_ADD, &[c, rest]);
        if shared {
            s.op(CPUI_INT_MULT, &[aligned, c]);
        }
        assert_eq!(s.simplified(next).is_some(), !shared, "{shared}");
    }
}

#[test]
fn a_kept_fill_of_the_same_value_is_not_spelled_a_second_way() {
    for shared in [false, true] {
        let mut s = Sample::new(4, 3);
        let c = s.vars[2];
        let wide = input(&mut s.fd, 8, 0x900);
        s.vars.push(wide);
        let fill = s.fd.new_constant(8, 0x1f);
        let filled = insert(&mut s.fd, s.anchor, CPUI_INT_OR, 8, &[wide, fill]);
        let zero = s.fd.new_constant(4, 0);
        let a = s.op(CPUI_SUBPIECE, &[wide, zero]);
        let kept = s.op(CPUI_SUBPIECE, &[filled, zero]);
        let gap = s.op(CPUI_INT_SUB, &[kept, a]);
        let one = s.fd.new_constant(4, 1);
        let size = s.op(CPUI_INT_ADD, &[gap, one]);
        let next = s.op(CPUI_INT_ADD, &[c, size]);
        if shared {
            s.op(CPUI_INT_MULT, &[kept, c]);
        }
        assert_eq!(s.simplified(next).is_some(), !shared, "{shared}");
    }
}

#[test]
fn a_value_only_xored_with_constants_is_not_split_into_masks() {
    let hash = "(b * #f + (a ^ #7)) * #16c1932f + (a ^ #3f) + c * #9aa45d40 \
        + (a ^ #f) * #f037caf1 + (a ^ #17) * #8d47fedf + (a ^ #1f) * #64e5961 \
        + (a ^ #27) * #146f4f + (a ^ #2f) * #3711 + (a ^ #37) * #7f";
    for cut in ["", " & #ffff"] {
        assert_eq!(simplify(&format!("({hash}){cut}")), None, "{cut}");
        assert!(
            simplify(&format!("({hash} + (a & b)){cut}")).is_some(),
            "{cut}"
        );
    }
    assert_eq!(
        simplify("(a ^ #f0) + a - #f0").as_deref(),
        Some("((a & #7fffff0f) * #2)")
    );
}

#[test]
fn a_function_over_its_work_budget_keeps_the_rest_of_its_expressions() {
    for (spent, rewritten) in [(0, true), (stage::MAX_WORK, false)] {
        let mut s = Sample::new(4, 4);
        let root = s.build("(a ^ b) + (a & b) * #2");
        s.fd.kuna_mba_work.set(spent);
        assert_eq!(s.simplified(root).is_some(), rewritten);
        assert_eq!(s.fd.kuna_mba_work.get() > spent, rewritten);
    }
}

#[test]
fn a_function_over_its_solver_effort_keeps_the_rest_of_its_expressions() {
    for (spent, rewritten) in [
        (0, true),
        (stage::MAX_EFFORT - 1, true),
        (stage::MAX_EFFORT, false),
    ] {
        let mut s = Sample::new(4, 4);
        let root = s.build("(a ^ b) + (a & b) * #2");
        s.fd.kuna_mba_effort.set(spent);
        assert_eq!(s.simplified(root).is_some(), rewritten);
        assert_eq!(s.fd.kuna_mba_effort.get() > spent, rewritten);
    }
}

impl Sample {
    fn on_the_stack(width: i32) -> Self {
        let mut s = Self::new(width, 4);
        let stack_pointer = s.vars[3];
        s.fd.vbank_mut()
            .get_mut(stack_pointer)
            .unwrap()
            .set_flags_pub(crate::varnode::varnode_flags::spacebase);
        s
    }

    fn slot(&mut self, offset: u64) -> VarnodeId {
        let stack_pointer = self.vars[3];
        let offset = self.fd.new_constant(self.width, offset);
        self.op(CPUI_PTRSUB, &[stack_pointer, offset])
    }

    fn low_half(&mut self, a: VarnodeId) -> VarnodeId {
        let skipped = self.fd.new_constant(4, 0);
        insert(&mut self.fd, self.anchor, CPUI_SUBPIECE, 4, &[a, skipped])
    }

    fn half_op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> VarnodeId {
        insert(&mut self.fd, self.anchor, code, 4, inputs)
    }
}

#[test]
fn a_stack_address_added_and_taken_away_again_drops_out() {
    for (obfuscated, plain) in [
        ("(a ^ #75305d7b) + (d + #c) - (d + #c)", "(a ^ #75305d7b)"),
        ("(d + #93) - (d + #94)", "#ffffffffffffffff"),
        ("a - (d + #34) + d + #34", "a"),
        (
            "(a - (d + #34)) + (b + d) + #30",
            "(a + b + #fffffffffffffffc)",
        ),
        ("a - (d + #34) + d * #2 - (d + #34) + #70", "(a + #8)"),
        ("(a | (b + d - d)) + (a & b)", "(a + b)"),
        ("((a + d) ^ b ^ b) - d", "a"),
    ] {
        let mut s = Sample::on_the_stack(8);
        let root = s.build(obfuscated);
        assert_eq!(s.simplified(root).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn addresses_of_two_locals_cancel_below_their_truncations() {
    let mut s = Sample::on_the_stack(8);
    let a = s.vars[0];
    let (upper, lower) = (s.slot(0x40), s.slot(0x38));
    let copy = s.op(CPUI_COPY, &[lower]);
    let (a, upper, lower) = (s.low_half(a), s.low_half(upper), s.low_half(copy));
    let sum = s.half_op(CPUI_INT_ADD, &[a, upper]);
    let root = s.half_op(CPUI_INT_SUB, &[sum, lower]);
    assert_eq!(s.simplified(root).as_deref(), Some("(low(a) + #8)"));
}

#[test]
fn an_element_of_a_local_array_cancels_to_its_index() {
    let mut s = Sample::on_the_stack(8);
    let a = s.vars[0];
    let array = s.slot(0x40);
    let size = s.fd.new_constant(8, 4);
    let element = s.op(CPUI_PTRADD, &[array, a, size]);
    let root = s.op(CPUI_INT_SUB, &[element, array]);
    assert_eq!(s.simplified(root).as_deref(), Some("(a * #4)"));
}

#[test]
fn a_cookie_scrambled_with_a_frame_address_is_left_alone() {
    for text in [
        "a ^ (d + #ffffffffffffffc8) ^ (d + #ffffffffffffffc8)",
        "a ^ (((d + #c) & #fffffffffffffff0) + #8) ^ (((d + #c) & #fffffffffffffff0) + #8)",
    ] {
        let mut s = Sample::on_the_stack(8);
        let root = s.build(text);
        assert_eq!(s.simplified(root), None, "{text}");
    }
}

#[test]
fn a_tree_that_would_keep_a_stack_address_is_left_alone() {
    for text in ["(a | d) + (a & d)", "a + d", "a - d + d * #2"] {
        let mut s = Sample::on_the_stack(8);
        let root = s.build(text);
        assert_eq!(s.simplified(root), None, "{text}");
    }
}

#[test]
fn the_distance_between_two_addresses_of_a_rounded_frame_is_not_a_constant() {
    let mut realigned = Sample::on_the_stack(8);
    realigned.fd.kuna_frame_realigns.push(Address::default());
    let rounded = Sample::on_the_stack(8);
    rounded.fd.kuna_frame_rounding_assumed.set(true);
    for mut s in [realigned, rounded] {
        let distance = s.build("(d + #48) - (d + #4)");
        let ordinary = s.build("(a ^ #75305d7b) + (b + #c) - (b + #c)");
        assert_eq!(s.simplified(distance), None);
        assert_eq!(s.simplified(ordinary).as_deref(), Some("(a ^ #75305d7b)"));
    }
}

#[test]
fn a_flip_and_a_constant_do_not_both_carry_the_top_bit() {
    for (obfuscated, plain) in [
        ("(a ^ #5) + (b + #28) - b", "((a ^ #5) + #28)"),
        ("(a ^ #7fffffff) + (b + #80000000) - b", "~a"),
    ] {
        assert_eq!(simplify(obfuscated).as_deref(), Some(plain), "{obfuscated}");
    }
}

#[test]
fn a_rejected_stack_address_does_not_reject_the_same_tree_of_ordinary_values() {
    let mut s = Sample::on_the_stack(8);
    let on_the_stack = s.build("((d + a) | c) + ((d + a) & c)");
    let ordinary = s.build("((b + a) | c) + ((b + a) & c)");
    let vars = s.vars.clone();
    let mut rule = RuleMba::new("analysis");
    assert_eq!(check(&mut s.fd, &mut rule, on_the_stack, &vars), None);
    check(&mut s.fd, &mut rule, ordinary, &vars).expect("a simplification");
    assert_eq!(s.show(ordinary), "(a + b + c)");
}

#[test]
fn nothing_fires_unless_the_technique_is_named() {
    let mut s = Sample::configured(4, 2, false);
    let root = s.build("(a | b) + (a & b)");
    assert_eq!(s.simplified(root), None);
}

#[test]
fn a_value_used_elsewhere_is_reused_and_is_no_saving() {
    let mut s = Sample::new(4, 3);
    let or = s.build("a | b");
    let and = s.build("a & b");
    let shared = s.op(CPUI_INT_ADD, &[or, and]);
    s.op(CPUI_INT_MULT, &[or, and]);
    assert_eq!(s.simplified(shared), None);

    let mut s = Sample::new(4, 3);
    let t = s.build("a * b");
    s.op(CPUI_INT_NEGATE, &[t]);
    let c = s.vars[2];
    let or = s.op(CPUI_INT_OR, &[t, c]);
    let and = s.op(CPUI_INT_AND, &[t, c]);
    let root = s.op(CPUI_INT_ADD, &[or, and]);
    s.simplified(root).expect("a simplification");
    let (code, inputs) = def_of(&s.fd, root).unwrap();
    assert_eq!(code, CPUI_INT_ADD);
    assert!(inputs.contains(&t) && inputs.contains(&c));
}

#[test]
fn a_rejected_tree_is_solved_once_its_other_reader_is_gone() {
    let mut s = Sample::new(4, 2);
    let or = s.build("a | b");
    let and = s.build("a & b");
    let sum = s.op(CPUI_INT_ADD, &[or, and]);
    let reader = s.op(CPUI_INT_MULT, &[or, and]);
    let vars = s.vars.clone();
    let mut rule = RuleMba::new("analysis");
    assert!(rule.walks_far());
    for _ in 0..2 {
        assert_eq!(check(&mut s.fd, &mut rule, sum, &vars), None);
    }
    let reader = s.fd.vbank().get(reader).unwrap().get_def().unwrap();
    s.fd.op_destroy(reader);
    check(&mut s.fd, &mut rule, sum, &vars).expect("a simplification");
    assert_eq!(s.show(sum), "(a + b)");
}

fn random_tree(s: &mut Sample, rng: &mut Rng, depth: u64) -> VarnodeId {
    if depth == 0 || rng.below(6) == 0 {
        return match rng.below(5) {
            0 => {
                let value = [0, 1, 0xff, 0x80, 0x7f, rng.next()][rng.below(6) as usize];
                s.fd.new_constant(1, value & 0xff)
            }
            i => s.vars[(i & 1) as usize],
        };
    }
    let a = random_tree(s, rng, depth - 1);
    let code = match rng.below(12) {
        9 => return s.shift(CPUI_INT_RIGHT, a, rng.below(9)),
        10 => return s.shift(CPUI_INT_LEFT, a, rng.below(9)),
        11 => return s.rotate(a, 1 + rng.below(7)),
        0 => return s.op(CPUI_INT_NEGATE, &[a]),
        1 => return s.op(CPUI_INT_2COMP, &[a]),
        2 => {
            let k = s.fd.new_constant(1, rng.next() & 0xff);
            return s.op(CPUI_INT_MULT, &[a, k]);
        }
        3 => CPUI_INT_MULT,
        4 => CPUI_INT_SUB,
        5 => CPUI_INT_AND,
        6 => CPUI_INT_OR,
        7 => CPUI_INT_XOR,
        _ => CPUI_INT_ADD,
    };
    let b = random_tree(s, rng, depth - 1);
    s.op(code, &[a, b])
}

#[test]
fn every_rewrite_is_an_identity_on_all_byte_inputs() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut fired = 0;
    for _ in 0..1500 {
        let mut s = Sample::new(1, 2);
        let root = random_tree(&mut s, &mut rng, 4);
        let Some(op) = s.fd.vbank().get(root).unwrap().get_def() else {
            continue;
        };
        let mut rule = RuleMba::new("analysis");
        if !rule
            .get_op_list()
            .contains(&s.fd.obank().get(op).unwrap().code())
        {
            continue;
        }
        let (a, b) = (s.vars[0], s.vars[1]);
        let before = table(&s.fd, &[root], a, b).remove(0);
        let text = s.show_any(root);
        if rule.apply_op(op, &mut s.fd) == 0 {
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
    assert!(fired > 200, "fired {fired}");
}

impl Sample {
    fn show_any(&self, vn: VarnodeId) -> String {
        match def_of(&self.fd, vn) {
            Some((code, inputs)) => {
                let parts: Vec<String> = inputs.iter().map(|&i| self.show_any(i)).collect();
                format!("{code:?}({})", parts.join(", "))
            }
            None => self.show(vn),
        }
    }
}

fn evaluate(arena: &Arena, e: ExprId, leaves: &[u64], mask: u64) -> u64 {
    let value = match arena.node(e) {
        Node::Const(c) => c,
        Node::Leaf(i) => leaves[i as usize],
        Node::Not(a) => !evaluate(arena, a, leaves, mask),
        Node::Bin(op, a, b) => op.apply(
            evaluate(arena, a, leaves, mask),
            evaluate(arena, b, leaves, mask),
        ),
        Node::Shr(a, by) => evaluate(arena, a, leaves, mask) >> by,
        Node::Shl(a, by) => evaluate(arena, a, leaves, mask) << by,
        Node::Amount(_) | Node::ShiftBy(..) => panic!("a shift by a variable"),
    };
    value & mask
}

fn describe(arena: &Arena, e: ExprId) -> String {
    match arena.node(e) {
        Node::Const(c) => format!("{c:#x}"),
        Node::Leaf(i) => format!("v{i}"),
        Node::Not(a) => format!("~{}", describe(arena, a)),
        Node::Bin(op, a, b) => format!("({} {op:?} {})", describe(arena, a), describe(arena, b)),
        Node::Shr(a, by) => format!("({} >> {by})", describe(arena, a)),
        Node::Shl(a, by) => format!("({} << {by})", describe(arena, a)),
        Node::Amount(i) => format!("n{i}"),
        Node::ShiftBy(toward, a, by) => {
            format!(
                "({} {toward:?} {})",
                describe(arena, a),
                describe(arena, by)
            )
        }
    }
}

fn random_bits(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId], depth: u32) -> ExprId {
    if depth == 0 || rng.below(4) == 0 {
        return match rng.below(3) {
            0 => arena.constant(rng.next()),
            i => leaves[i as usize - 1],
        };
    }
    let a = random_bits(arena, rng, leaves, depth - 1);
    if rng.below(5) == 0 {
        return arena.not(a);
    }
    let b = random_bits(arena, rng, leaves, depth - 1);
    arena.bin(
        [BinOp::And, BinOp::Or, BinOp::Xor][rng.below(3) as usize],
        a,
        b,
    )
}

fn random_linear(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId]) -> ExprId {
    let mut e = arena.constant(rng.next());
    for _ in 0..1 + rng.below(3) {
        let bits = random_bits(arena, rng, leaves, 2);
        let coef = arena.constant([1, 2, 8, 15, rng.next()][rng.below(5) as usize]);
        let term = arena.bin(BinOp::Mul, bits, coef);
        e = arena.bin(BinOp::Add, e, term);
    }
    e
}

fn random_product(arena: &mut Arena, rng: &mut Rng, leaves: &[ExprId]) -> ExprId {
    let a = random_linear(arena, rng, leaves);
    let b = random_linear(arena, rng, leaves);
    arena.bin(BinOp::Mul, a, b)
}

fn agree_everywhere(arena: &Arena, f: ExprId, g: ExprId) -> bool {
    (0..256u64).all(|row| {
        let leaves = [row >> 4, row & 0xf];
        evaluate(arena, f, &leaves, 0xf) == evaluate(arena, g, &leaves, 0xf)
    })
}

#[test]
fn the_linear_proof_decides_exactly_and_solutions_are_equal() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut equal = 0;
    for _ in 0..20_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_linear(&mut algebra.arena, &mut rng, &leaves);
        let mut atoms = Vec::new();
        let poly = algebra.poly(f, UNCUT, &mut atoms).expect("a normal form");
        let solved = algebra.solve(&poly, &atoms).expect("a solution");
        let g = if rng.below(2) == 0 {
            solved
        } else {
            random_linear(&mut algebra.arena, &mut rng, &leaves)
        };
        let truth = agree_everywhere(&algebra.arena, f, g);
        equal += usize::from(truth);
        assert_eq!(
            algebra.proven_equal(f, g),
            truth,
            "{} and {}",
            describe(&algebra.arena, f),
            describe(&algebra.arena, g)
        );
        let simplified = algebra.simplify(f);
        assert!(
            agree_everywhere(&algebra.arena, f, simplified),
            "{}",
            describe(&algebra.arena, f)
        );
    }
    assert!(equal > 9_000, "{equal} equal pairs");
}

#[test]
fn the_product_proof_never_accepts_different_values() {
    let mut rng = Rng(0x0fed_cba9_8765_4321);
    let mut accepted = 0;
    for _ in 0..20_000 {
        let mut algebra = Algebra::new(0xf);
        let leaves = [algebra.arena.leaf(), algebra.arena.leaf()];
        let f = random_product(&mut algebra.arena, &mut rng, &leaves);
        let simplified = algebra.simplify(f);
        assert!(
            agree_everywhere(&algebra.arena, f, simplified),
            "{}",
            describe(&algebra.arena, f)
        );
        let g = if rng.below(2) == 0 {
            simplified
        } else {
            random_product(&mut algebra.arena, &mut rng, &leaves)
        };
        if algebra.proven_equal(f, g) {
            accepted += 1;
            assert!(agree_everywhere(&algebra.arena, f, g));
        }
    }
    assert!(accepted > 2_000, "{accepted} accepted");
}
