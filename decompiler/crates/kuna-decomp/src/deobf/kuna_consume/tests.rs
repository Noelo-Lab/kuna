use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{Action, ActionContext, Rule};
use crate::context::{OpId, VarnodeId};
use crate::coreaction_early::{ActionNonzeroMask, ActionVarnodeProps};
use crate::coreaction_render::ActionDeadCode;
use crate::funcdata::Funcdata;
use crate::kuna_mba::RuleMba;
use crate::kuna_residuerules::tests::{evaluate, fixture, fixture_in, input, k};
use crate::kuna_residuerules::{insert, set_op, RuleResidueLogic};

struct Program {
    fd: Funcdata,
    anchor: OpId,
    inputs: [VarnodeId; 3],
}

impl Program {
    fn new((mut fd, anchor): (Funcdata, OpId)) -> Self {
        let inputs = [0x100, 0x200, 0x300].map(|at| input(&mut fd, 4, at));
        Self { fd, anchor, inputs }
    }

    fn op(&mut self, code: OpCode, width: i32, operands: &[VarnodeId]) -> VarnodeId {
        insert(&mut self.fd, self.anchor, code, width, operands)
    }

    fn constant(&mut self, value: u64) -> VarnodeId {
        k(&mut self.fd, 4, value)
    }

    fn returning(&mut self, value: VarnodeId) {
        self.fd
            .op_set_input(self.anchor, value, 0)
            .expect("the returned value");
        self.fd.op_heritage().expect("heritage");
        self.run(ActionDeadCode::boxed("deadcode"));
        self.run(ActionNonzeroMask::boxed("analysis"));
    }

    fn run(&mut self, mut action: Box<dyn Action>) {
        action.apply(&mut self.fd, &mut ActionContext::new());
    }

    fn consumed(&self, vn: VarnodeId) -> u64 {
        self.fd.vbank().get(vn).expect("a live value").get_consume()
    }

    fn may_set(&self, vn: VarnodeId) -> u64 {
        self.fd.vbank().get(vn).expect("a live value").get_nz_mask()
    }

    fn def(&self, vn: VarnodeId) -> OpId {
        let v = self.fd.vbank().get(vn).expect("a live value");
        v.get_def().expect("an operation")
    }

    fn rewrite(&mut self, root: VarnodeId, mut rule: impl Rule) {
        let op = self.def(root);
        assert_eq!(rule.apply_op(op, &mut self.fd), 1);
    }

    fn value_after_cleanup(&mut self, root: VarnodeId, values: [u32; 3]) -> u64 {
        self.run(ActionNonzeroMask::boxed("analysis"));
        self.run(ActionVarnodeProps::boxed("base"));
        let known: Vec<_> = self.inputs.into_iter().zip(values.map(u64::from)).collect();
        evaluate(&self.fd, root, &known)
    }
}

const SAMPLES: [[u32; 3]; 3] = [
    [1, 0, 7],
    [0, 7, 1],
    [0x1234_5678, 0x9abc_def0, 0x0f0f_0f0f],
];

fn read_in_full_after_a_read_of_its_low_bit<const N: usize>(
    fixture: (Funcdata, OpId),
    mut mixed: impl FnMut(&mut Program) -> ([VarnodeId; N], VarnodeId),
    rule: impl Rule,
    expected: fn([u32; 3]) -> u32,
) {
    let mut p = Program::new(fixture);
    let (read_low, first) = mixed(&mut p);
    let (_, second) = mixed(&mut p);
    let one = p.constant(1);
    let low = p.op(CPUI_INT_AND, 4, &[first, one]);
    let rest = p.op(CPUI_INT_NEGATE, 4, &[second]);
    let root = p.op(CPUI_INT_XOR, 4, &[low, rest]);
    p.returning(root);
    assert_eq!(read_low.map(|vn| p.consumed(vn)), [1; N]);

    p.rewrite(root, rule);
    let consumed = read_low.map(|vn| p.consumed(vn));
    for values in SAMPLES {
        let value = p.value_after_cleanup(root, values);
        assert_eq!(value, u64::from(expected(values)));
    }
    assert_eq!(consumed, [0xffff_ffff; N]);
}

#[test]
fn a_value_an_mba_rewrite_reads_in_more_bits_is_wanted_in_them() {
    read_in_full_after_a_read_of_its_low_bit(
        fixture_in(|arch| arch.deobfuscate_mba = true),
        |p| {
            let [a, b, _] = p.inputs;
            let eight = p.constant(8);
            let scaled = p.op(CPUI_INT_MULT, 4, &[b, eight]);
            let flipped = p.op(CPUI_INT_NEGATE, 4, &[scaled]);
            let sum = p.op(CPUI_INT_ADD, 4, &[a, b]);
            ([scaled], p.op(CPUI_INT_XOR, 4, &[sum, flipped]))
        },
        RuleMba::new("analysis"),
        |[a, b, _]| (a.wrapping_add(b) ^ b.wrapping_mul(8)) | 1,
    );
}

#[test]
fn a_value_a_residue_rewrite_reads_in_more_bits_is_wanted_in_them() {
    read_in_full_after_a_read_of_its_low_bit(
        fixture(true),
        |p| {
            let [a, b, c] = p.inputs;
            let two = p.constant(2);
            let doubled = p.op(CPUI_INT_MULT, 4, &[c, two]);
            let sum = p.op(CPUI_INT_ADD, 4, &[b, doubled]);
            let held = p.op(CPUI_COPY, 4, &[sum]);
            let flipped = p.op(CPUI_INT_NEGATE, 4, &[held]);
            ([doubled, sum, held], p.op(CPUI_INT_XOR, 4, &[a, flipped]))
        },
        RuleResidueLogic::new("analysis"),
        |[a, b, c]| (a ^ b.wrapping_add(c.wrapping_mul(2))) | 1,
    );
}

#[test]
fn a_rewrite_wants_no_more_bits_than_its_new_reader_needs() {
    let mut p = Program::new(fixture(false));
    let word = p.op(CPUI_COPY, 4, &[p.inputs[0]]);
    let second_byte = p.constant(0xff00);
    let masked = p.op(CPUI_INT_AND, 4, &[word, second_byte]);
    let eight = p.constant(8);
    let moved = p.op(CPUI_INT_RIGHT, 4, &[masked, eight]);
    let one = p.constant(1);
    let low = p.op(CPUI_INT_AND, 4, &[moved, one]);
    p.returning(low);
    assert_eq!(p.consumed(word), 0x100);

    let op = p.def(low);
    set_op(&mut p.fd, op, CPUI_COPY, &[moved]);
    let consumed = [moved, masked, word].map(|vn| p.consumed(vn));
    assert_eq!(consumed, [0xffff_ffff, 0xffff_ff00, 0xff00]);
}

#[test]
fn the_zero_bits_a_reader_relied_on_are_wanted_from_the_new_operation() {
    let mut p = Program::new(fixture(false));
    let [a, _, _] = p.inputs;
    let flipped = p.op(CPUI_INT_NEGATE, 4, &[a]);
    let byte = p.constant(0xff);
    let low = p.op(CPUI_INT_AND, 4, &[flipped, byte]);
    let held = p.op(CPUI_COPY, 4, &[low]);
    p.returning(held);
    let v = p.fd.vbank_mut().get_mut(low).expect("a live value");
    v.set_consume(0xff);
    assert_eq!([low, held].map(|vn| p.may_set(vn)), [0xff, 0xff]);

    let upper = p.constant(0xffff_ff00);
    let raised = p.op(CPUI_INT_OR, 4, &[a, upper]);
    let op = p.def(low);
    set_op(&mut p.fd, op, CPUI_INT_NEGATE, &[raised]);
    assert_eq!(p.consumed(raised), 0xffff_ffff);
    assert_eq!(
        [low, held].map(|vn| p.may_set(vn)),
        [0xffff_ffff, 0xffff_ffff],
        "the clean-up derives what a return needs from this"
    );
}
