use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};

use super::*;
use crate::context::{ArchContext, TypeOp};
use crate::op::pcodeop_flags;

const COMPARISONS: [OpCode; 6] = [
    CPUI_INT_EQUAL,
    CPUI_INT_NOTEQUAL,
    CPUI_INT_LESS,
    CPUI_INT_LESSEQUAL,
    CPUI_INT_SLESS,
    CPUI_INT_SLESSEQUAL,
];
const EDGES: [u64; 7] = [0, 1, 4, 0x7f, 0x80, 0xfe, 0xff];

fn compares(code: OpCode, a: u64, b: u64, size: i32) -> bool {
    let shift = 64 - size * 8;
    let (sa, sb) = ((a << shift) as i64, (b << shift) as i64);
    match code {
        CPUI_INT_EQUAL => a == b,
        CPUI_INT_NOTEQUAL => a != b,
        CPUI_INT_LESS => a < b,
        CPUI_INT_LESSEQUAL => a <= b,
        CPUI_INT_SLESS => sa < sb,
        _ => sa <= sb,
    }
}

fn the_one_result(results: impl Iterator<Item = bool>) -> Option<bool> {
    let (mut yes, mut no) = (false, false);
    for result in results {
        yes |= result;
        no |= !result;
    }
    (yes != no).then_some(yes)
}

struct Graph {
    data: Funcdata,
    ram: Rc<AddrSpace>,
}

impl Graph {
    fn new() -> Self {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager
            .insert_space(Rc::new(UniqueSpace::new(1, 0, false)))
            .unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        manager.insert_space(Rc::clone(&ram)).unwrap();
        let entry = Address::new(Rc::clone(&ram), 0x1000);
        let arch = Rc::new(ArchContext::new(manager));
        let data = Funcdata::new("range", "range", arch, entry, 0x1000_0000, 0x40).unwrap();
        Graph { data, ram }
    }

    fn blocks<const N: usize>(&mut self, edges: &[(usize, usize)]) -> [BlockId; N] {
        let root = self.data.bblocks_root_pub();
        let blocks = [(); N].map(|_| self.data.bblocks_mut().new_block_basic(root));
        for &(from, to) in edges {
            self.data.bblocks_mut().add_edge(blocks[from], blocks[to]);
        }
        self.data.bblocks_mut().set_start_block(root, blocks[0]);
        blocks
    }

    fn input(&mut self, size: i32) -> VarnodeId {
        let at = Address::new(Rc::clone(&self.ram), 0x100);
        let vn = self.data.new_varnode(size, &at, None);
        self.data.set_input_varnode(vn).unwrap()
    }

    fn op(
        &mut self,
        block: BlockId,
        code: OpCode,
        inputs: &[VarnodeId],
        size: i32,
    ) -> (OpId, VarnodeId) {
        let at = Address::new(Rc::clone(&self.ram), 0x1000);
        let op = self.data.new_op(inputs.len() as i32, at);
        let flags = if code == CPUI_CBRANCH {
            pcodeop_flags::branch
        } else {
            0
        };
        self.data
            .obank_mut()
            .change_opcode(op, TypeOp::new(code, flags, format!("{code:?}")));
        for (slot, &input) in (0..).zip(inputs) {
            self.data.op_set_input(op, input, slot).unwrap();
        }
        let out = self.data.new_unique_out(size, op).unwrap();
        self.data.op_insert(op, block, None);
        (op, out)
    }

    fn test(
        &mut self,
        block: BlockId,
        code: OpCode,
        x: VarnodeId,
        k: u64,
        constant_is_left: bool,
    ) -> (OpId, VarnodeId) {
        let size = self.data.vbank().get(x).unwrap().get_size();
        let k = self.data.new_constant(size, k & calc_mask(size));
        let inputs = if constant_is_left { [k, x] } else { [x, k] };
        self.op(block, code, &inputs, 1)
    }

    fn branch(&mut self, block: BlockId, condition: VarnodeId, flipped: bool) {
        let target = self.data.new_constant(8, 0x1100);
        let (branch, _) = self.op(block, CPUI_CBRANCH, &[target, condition], 1);
        if flipped {
            self.data.op_flip_condition(branch);
        }
    }
}

fn evaluate(code: OpCode, a: u64, k: u64) -> u64 {
    let value = match code {
        CPUI_INT_ADD => a + k,
        CPUI_INT_OR => a | k,
        CPUI_INT_REM => a % k,
        CPUI_INT_SREM => (a as u8 as i8).wrapping_rem(k as u8 as i8) as u8 as u64,
        CPUI_INT_DIV => a / k,
        CPUI_INT_RIGHT => a.checked_shr(k as u32).unwrap_or(0),
        CPUI_INT_NEGATE => !a,
        CPUI_INT_2COMP => a.wrapping_neg(),
        _ => a,
    };
    value & 0xff
}

#[test]
fn a_test_behind_a_branch_on_the_same_value_is_decided_exactly() {
    for outer in COMPARISONS {
        for inner in COMPARISONS {
            for (first, second) in EDGES.iter().flat_map(|a| EDGES.map(|b| (*a, b))) {
                for shape in 0..16u32 {
                    let [on_true, flipped, outer_left, inner_left] =
                        [1, 2, 4, 8].map(|bit| shape & bit != 0);
                    let mut g = Graph::new();
                    let arms = if on_true {
                        [(0, 2), (0, 1)]
                    } else {
                        [(0, 1), (0, 2)]
                    };
                    let [head, arm, _] = g.blocks::<3>(&arms);
                    let x = g.input(1);
                    let (_, condition) = g.test(head, outer, x, first, outer_left);
                    g.branch(head, condition, flipped);
                    let (test, _) = g.test(arm, inner, x, second, inner_left);
                    let holds = |code, k, left: bool, v| {
                        let (a, b) = if left { (k, v) } else { (v, k) };
                        compares(code, a, b, 1)
                    };
                    let reaching = (0..=0xff)
                        .filter(|&v| holds(outer, first, outer_left, v) == (on_true != flipped));
                    let expected =
                        the_one_result(reaching.map(|v| holds(inner, second, inner_left, v)));
                    assert_eq!(
                        proven_result(&g.data, test),
                        expected,
                        "{outer:?} {first:#x} then {inner:?} {second:#x}, shape {shape:04b}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_proof_from_the_operations_below_a_test_agrees_with_every_input() {
    let operations = [
        CPUI_INT_ADD,
        CPUI_INT_OR,
        CPUI_INT_REM,
        CPUI_INT_SREM,
        CPUI_INT_DIV,
        CPUI_INT_RIGHT,
        CPUI_INT_NEGATE,
        CPUI_INT_2COMP,
        CPUI_COPY,
    ];
    let constants = [1, 3, 7, 0x10, 0x7f, 0x80, 0xf0];
    let mut proven = 0;
    for (one, two) in operations.iter().flat_map(|a| operations.map(|b| (*a, b))) {
        for (k1, k2) in constants.iter().flat_map(|a| constants.map(|b| (*a, b))) {
            for extension in [None, Some(CPUI_INT_ZEXT), Some(CPUI_INT_SEXT)] {
                let mut g = Graph::new();
                let [block] = g.blocks::<1>(&[]);
                let mut value = g.input(1);
                for (code, k) in [(one, k1), (two, k2)] {
                    let is_unary = matches!(code, CPUI_INT_NEGATE | CPUI_INT_2COMP | CPUI_COPY);
                    let k = g.data.new_constant(1, k);
                    let inputs = [value, k];
                    value = g
                        .op(
                            block,
                            code,
                            if is_unary { &inputs[..1] } else { &inputs },
                            1,
                        )
                        .1;
                }
                if let Some(code) = extension {
                    value = g.op(block, code, &[value], 2).1;
                }
                let size = if extension.is_some() { 2 } else { 1 };
                let result = |x: u64| {
                    let byte = evaluate(two, evaluate(one, x, k1), k2);
                    match extension {
                        Some(CPUI_INT_SEXT) => byte as u8 as i8 as i16 as u16 as u64,
                        _ => byte,
                    }
                };
                for code in COMPARISONS {
                    for k in [0, 1, 8, 0x7f, 0x80, 0xff, 0xff80] {
                        let k = k & calc_mask(size);
                        let (test, _) = g.test(block, code, value, k, false);
                        let Some(claimed) = proven_result(&g.data, test) else {
                            continue;
                        };
                        proven += 1;
                        let all =
                            the_one_result((0..=0xff).map(|x| compares(code, result(x), k, size)));
                        assert_eq!(
                            Some(claimed),
                            all,
                            "{one:?} {k1:#x}, {two:?} {k2:#x}, {extension:?}, {code:?} {k:#x}"
                        );
                    }
                }
            }
        }
    }
    assert!(proven > 1000, "{proven}");
}

#[test]
fn the_operations_on_value_sets_match_the_values_in_them() {
    let sets: Vec<ValueSet> = EDGES
        .iter()
        .flat_map(|&k| {
            [CPUI_INT_NOTEQUAL, CPUI_INT_LESS, CPUI_INT_SLESS]
                .into_iter()
                .filter_map(move |code| solutions(code, 1, k, false))
        })
        .collect();
    let image = |set: &ValueSet, f: &dyn Fn(u64) -> u64, claimed: &ValueSet, size: i32| {
        let exact: Vec<u64> = (0..=0xff).filter(|&v| set.contains(v)).map(f).collect();
        (0..=calc_mask(size)).all(|v| claimed.contains(v) == exact.contains(&v))
    };
    for set in &sets {
        assert!((0..=0xff).all(|v| set.complement().contains(v) != set.contains(v)));
        assert!(image(set, &|v| v ^ 0x80, &set.with_flipped_sign(), 1));
        assert!(image(set, &|v| !v & 0xff, &set.inverted(), 1));
        assert!(image(set, &|v| v, &set.zero_extended(2), 2));
        assert!(image(
            set,
            &|v| v as u8 as i8 as u16 as u64,
            &set.sign_extended(2),
            2
        ));
        for k in EDGES {
            assert!(image(set, &|v| (v + k) & 0xff, &set.plus(k), 1));
        }
        for other in &sets {
            let both = set.meet(other);
            assert!((0..=0xff).all(|v| both.contains(v) == (set.contains(v) && other.contains(v))));
        }
    }
}

#[test]
fn a_loop_exit_decides_the_unsigned_test_behind_it() {
    let mut g = Graph::new();
    let [_, head, body, exit] = g.blocks::<4>(&[(0, 1), (1, 3), (1, 2), (2, 1)]);
    let counter = g.input(4);
    let (_, runs) = g.test(head, CPUI_INT_SLESSEQUAL, counter, 4, false);
    g.branch(head, runs, false);
    let (inside, _) = g.test(body, CPUI_INT_SLESS, counter, 5, false);
    let (behind, _) = g.test(exit, CPUI_INT_LESSEQUAL, counter, 4, false);
    let (open, _) = g.test(exit, CPUI_INT_LESSEQUAL, counter, 5, false);
    assert_eq!(proven_result(&g.data, inside), Some(true));
    assert_eq!(proven_result(&g.data, behind), Some(false));
    assert_eq!(proven_result(&g.data, open), None);
}

#[test]
fn a_sign_flag_waits_until_its_overflow_flag_is_merged() {
    let mut g = Graph::new();
    let [block] = g.blocks::<1>(&[]);
    let x = g.input(4);
    let high = g.data.new_constant(4, 0x8000_0000);
    let (_, negative) = g.op(block, CPUI_INT_OR, &[x, high], 4);
    let (sign, sign_flag) = g.test(block, CPUI_INT_SLESS, negative, 0, false);
    assert_eq!(proven_result(&g.data, sign), Some(true));
    let five = g.data.new_constant(4, 5);
    let (_, overflow) = g.op(block, CPUI_INT_SBORROW, &[x, five], 1);
    g.op(block, CPUI_INT_NOTEQUAL, &[overflow, sign_flag], 1);
    assert_eq!(proven_result(&g.data, sign), None);
}

#[test]
fn a_result_that_enters_a_join_is_folded_only_without_the_branches() {
    let mut g = Graph::new();
    let [head, arm, join] = g.blocks::<3>(&[(0, 2), (0, 1), (1, 2)]);
    let x = g.input(4);
    let (_, zero) = g.test(head, CPUI_INT_EQUAL, x, 0, false);
    g.branch(head, zero, false);
    let (again, seen) = g.test(arm, CPUI_INT_EQUAL, x, 0, false);
    let (never, dead) = g.test(arm, CPUI_INT_LESS, x, 0, false);
    assert_eq!(proven_result(&g.data, again), Some(true));
    g.op(join, CPUI_MULTIEQUAL, &[zero, seen], 1);
    g.op(join, CPUI_MULTIEQUAL, &[zero, dead], 1);
    assert_eq!(proven_result(&g.data, again), None);
    assert_eq!(proven_result(&g.data, never), Some(false));
}

#[test]
fn a_block_two_branches_reach_learns_nothing_from_either() {
    let mut g = Graph::new();
    let [head, _, join] = g.blocks::<3>(&[(0, 2), (0, 1), (1, 2)]);
    let x = g.input(4);
    let (_, small) = g.test(head, CPUI_INT_LESS, x, 4, false);
    g.branch(head, small, false);
    let (again, _) = g.test(join, CPUI_INT_LESS, x, 4, false);
    assert_eq!(proven_result(&g.data, again), None);
}

#[test]
fn only_the_halves_a_branch_settles_are_used() {
    for (joint, on_true, decided) in [
        (CPUI_BOOL_AND, true, Some(true)),
        (CPUI_BOOL_AND, false, None),
        (CPUI_BOOL_OR, true, None),
        (CPUI_BOOL_OR, false, Some(false)),
    ] {
        let mut g = Graph::new();
        let arms = if on_true {
            [(0, 2), (0, 1)]
        } else {
            [(0, 1), (0, 2)]
        };
        let [head, arm, _] = g.blocks::<3>(&arms);
        let x = g.input(4);
        let y = g.op(head, CPUI_COPY, &[x], 4).1;
        let (_, first) = g.test(head, CPUI_INT_LESS, x, 9, false);
        let (_, second) = g.test(head, CPUI_INT_SLESS, y, 3, false);
        let (_, both) = g.op(head, joint, &[first, second], 1);
        g.branch(head, both, false);
        let (test, _) = g.test(arm, CPUI_INT_LESSEQUAL, x, 8, false);
        assert_eq!(proven_result(&g.data, test), decided, "{joint:?} {on_true}");
    }
}
