use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};

use super::*;
use crate::context::{ArchContext, TypeOp};
use crate::dtype::{type_metatype, Datatype};
use crate::jumptable::JumpTable;
use crate::kuna_body::{BodyPolicy, RecoveredBody};

const RECOVERED: BodyPolicy = BodyPolicy {
    guard_stack_stores: false,
    join_stack_inputs: false,
    direct_spills: false,
    inputs_by_dataflow: false,
    restructure_after_deadcode: false,
    residue_rules: false,
    loads_before_frame_writes: false,
    fold_opaque_predicates: true,
};

struct OddTest {
    data: Funcdata,
    test: OpId,
    x: VarnodeId,
}

#[derive(Clone, Copy, Debug)]
enum Flag {
    Unequal,
    NotEqual,
    NoDifference,
    NoSum,
    NoNegation,
    Equal,
}

impl OddTest {
    fn new(mode: OpaquePredicateMode, mba_named: bool, body: Option<BodyPolicy>) -> OddTest {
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
        let mut arch = ArchContext::new(manager);
        arch.opaque_predicate = mode;
        arch.deobfuscate_mba = mba_named;
        let entry = Address::new(Rc::clone(&ram), 0x1000);
        let mut data = Funcdata::new(
            "odd",
            "odd",
            Rc::new(arch),
            entry.clone(),
            0x1000_0000,
            0x40,
        )
        .unwrap();
        data.kuna_set_body(body.map(|policy| Rc::new(RecoveredBody::with_policy(policy))));
        let root = data.bblocks_ref().root.unwrap();
        let block = data.bblocks_mut().new_block_basic(root);
        let end = data.new_op(1, entry);
        data.op_set_opcode(end, TypeOp::new(OpCode::CPUI_RETURN, 0, "RETURN"));
        data.op_insert(end, block, None);
        let kind = Rc::new(Datatype::new(4, type_metatype::TYPE_UNKNOWN));
        let x = data.vbank_mut().create(4, Address::new(ram, 0x100), kind);
        let x = data
            .vbank_mut()
            .set_input(x, &mut |_, _, _| Ok(()))
            .unwrap();
        let one = data.new_constant(4, 1);
        let zero = data.new_constant(4, 0);
        let (_, next) = insert(&mut data, end, OpCode::CPUI_INT_ADD, 4, [x, one]);
        let (_, product) = insert(&mut data, end, OpCode::CPUI_INT_MULT, 4, [x, next]);
        let one = data.new_constant(4, 1);
        let (_, low) = insert(&mut data, end, OpCode::CPUI_INT_AND, 4, [product, one]);
        let (test, _) = insert(&mut data, end, OpCode::CPUI_INT_NOTEQUAL, 1, [low, zero]);
        OddTest { data, test, x }
    }

    fn beside_an_ordering(flag: Flag, join: Option<OpCode>, mba_named: bool) -> OddTest {
        let mut odd = OddTest::new(OpaquePredicateMode::On, mba_named, None);
        let (end, data) = (odd.test, &mut odd.data);
        let five = data.new_constant(4, 5);
        let (_, multiple) = insert(data, end, OpCode::CPUI_INT_LEFT, 4, [odd.x, five]);
        let bound = data.new_constant(4, 0x7ff8);
        let (test, mut out) = match flag {
            Flag::Unequal => insert(data, end, OpCode::CPUI_INT_NOTEQUAL, 1, [multiple, bound]),
            Flag::Equal | Flag::NotEqual => {
                insert(data, end, OpCode::CPUI_INT_EQUAL, 1, [multiple, bound])
            }
            Flag::NoDifference | Flag::NoSum | Flag::NoNegation => {
                let (code, by) = match flag {
                    Flag::NoSum => (OpCode::CPUI_INT_ADD, 0xffff_8008),
                    _ => (OpCode::CPUI_INT_SUB, 0x7ff8),
                };
                let mut by = data.new_constant(4, by);
                let mut code = code;
                if matches!(flag, Flag::NoNegation) {
                    let minus = data.new_constant(4, 0xffff_ffff);
                    let (_, copy) = insert(data, end, OpCode::CPUI_COPY, 4, [by]);
                    by = insert(data, end, OpCode::CPUI_INT_MULT, 4, [copy, minus]).1;
                    code = OpCode::CPUI_INT_ADD;
                }
                let (_, difference) = insert(data, end, code, 4, [multiple, by]);
                let zero = data.new_constant(4, 0);
                insert(data, end, OpCode::CPUI_INT_EQUAL, 1, [difference, zero])
            }
        };
        if !matches!(flag, Flag::Unequal | Flag::Equal) {
            out = insert(data, end, OpCode::CPUI_BOOL_NEGATE, 1, [out]).1;
        }
        if let Some(join) = join {
            let bound = data.new_constant(4, 0x7ff8);
            let (_, order) = insert(data, end, OpCode::CPUI_INT_LESSEQUAL, 1, [bound, multiple]);
            insert(data, end, join, 1, [order, out]);
        }
        odd.test = test;
        odd
    }

    fn applies(mut self) -> bool {
        RuleOpaquePredicate::new("analysis").apply_op(self.test, &mut self.data) == 1
    }

    fn beside_a_switch_without_labels(mut self) -> OddTest {
        let mut table = JumpTable::new(Address::default());
        table.set_indirect_op(&self.data, self.test);
        self.data.jumpvec_mut().push(table);
        self
    }

    fn folds(mut self) -> bool {
        let applied = RuleOpaquePredicate::new("analysis").apply_op(self.test, &mut self.data);
        let test = self.data.obank().get(self.test).unwrap();
        let constant = test
            .get_in(0)
            .and_then(|v| self.data.vbank().get(v))
            .filter(|v| v.is_constant())
            .map(|v| v.get_offset());
        let folded = test.code() == OpCode::CPUI_COPY && constant == Some(0);
        assert_eq!(applied, i32::from(folded));
        folded
    }
}

fn insert<const N: usize>(
    data: &mut Funcdata,
    before: OpId,
    code: OpCode,
    size: i32,
    inputs: [VarnodeId; N],
) -> (OpId, VarnodeId) {
    let address = data.obank().get(before).unwrap().get_addr().clone();
    let op = data.new_op(N as i32, address);
    data.op_set_opcode(op, crate::typeop::type_op_for(code));
    for (slot, input) in (0..).zip(inputs) {
        data.op_set_input(op, input, slot).unwrap();
    }
    let out = data.new_unique_out(size, op).unwrap();
    data.op_insert_before(op, before);
    (op, out)
}

#[test]
fn an_inequality_that_narrows_an_ordering_to_a_strict_one_is_kept() {
    let and = Some(OpCode::CPUI_BOOL_AND);
    let or = Some(OpCode::CPUI_BOOL_OR);
    for (flag, narrowing, other) in [
        (Flag::Unequal, and, or),
        (Flag::NotEqual, and, or),
        (Flag::NoDifference, and, or),
        (Flag::NoSum, and, or),
        (Flag::NoNegation, and, or),
        (Flag::Equal, or, and),
    ] {
        let applies =
            |join, mba_named| OddTest::beside_an_ordering(flag, join, mba_named).applies();
        assert!(!applies(narrowing, true), "{flag:?}");
        assert!(applies(narrowing, false), "{flag:?}");
        assert!(applies(other, true), "{flag:?}");
        assert!(applies(None, true), "{flag:?}");
    }
}

#[test]
fn auto_leaves_native_code_alone() {
    assert!(!OddTest::new(OpaquePredicateMode::Auto, false, None).folds());
}

#[test]
fn auto_folds_in_every_function_when_mba_is_named() {
    assert!(OddTest::new(OpaquePredicateMode::Auto, true, None).folds());
}

#[test]
fn auto_folds_in_a_recovered_body_whose_policy_asks_for_it() {
    assert!(OddTest::new(OpaquePredicateMode::Auto, false, Some(RECOVERED)).folds());
    assert!(!OddTest::new(
        OpaquePredicateMode::Auto,
        false,
        Some(BodyPolicy::default())
    )
    .folds());
}

#[test]
fn an_explicit_off_wins_over_mba_and_a_recovered_body() {
    assert!(!OddTest::new(OpaquePredicateMode::Off, true, None).folds());
    assert!(!OddTest::new(OpaquePredicateMode::Off, false, Some(RECOVERED)).folds());
    assert!(!OddTest::new(OpaquePredicateMode::Off, true, Some(RECOVERED)).folds());
}

#[test]
fn on_folds_native_code() {
    assert!(OddTest::new(OpaquePredicateMode::On, false, None).folds());
}

#[test]
fn only_deobfuscation_waits_for_the_labels_of_a_switch() {
    let folds = |mode, mba_named, body| {
        OddTest::new(mode, mba_named, body)
            .beside_a_switch_without_labels()
            .folds()
    };
    assert!(folds(OpaquePredicateMode::On, false, None));
    assert!(!folds(OpaquePredicateMode::On, true, None));
    assert!(!folds(OpaquePredicateMode::Auto, true, None));
    assert!(!folds(OpaquePredicateMode::Auto, false, Some(RECOVERED)));
}

#[test]
fn the_option_reads_off_auto_on_and_takes_an_empty_value_as_on() {
    let mode = |value| OpaquePredicateMode::parse(value).map(|(mode, _)| mode).ok();
    assert_eq!(mode("off"), Some(OpaquePredicateMode::Off));
    assert_eq!(mode("auto"), Some(OpaquePredicateMode::Auto));
    assert_eq!(mode("on"), Some(OpaquePredicateMode::On));
    assert_eq!(mode(""), Some(OpaquePredicateMode::On));
    assert_eq!(mode("always"), None);
}
