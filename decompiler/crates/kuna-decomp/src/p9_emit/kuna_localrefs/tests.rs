use super::*;

#[test]
fn a_printed_reference_adds_its_line_and_the_instruction_computing_it() {
    let refs = [(7, Some(0x156a)), (9, Some(0x1600)), (11, None)];
    let lines_of = |varref: u64| match varref {
        7 => Some(vec![5]),
        11 => Some(vec![12]),
        _ => None,
    };
    let mut line_numbers = BTreeSet::from([7, 8]);
    let mut addresses = BTreeSet::from([0x157c]);
    extend_evidence(&refs, lines_of, &mut line_numbers, &mut addresses);
    assert_eq!(line_numbers, BTreeSet::from([5, 7, 8, 12]));
    assert_eq!(addresses, BTreeSet::from([0x156a, 0x157c]));
}

#[test]
fn an_unprinted_reference_adds_nothing() {
    let refs = [(3, Some(0x1000))];
    let mut line_numbers = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    extend_evidence(&refs, |_| Some(Vec::new()), &mut line_numbers, &mut addresses);
    extend_evidence(&refs, |_| None, &mut line_numbers, &mut addresses);
    assert!(line_numbers.is_empty() && addresses.is_empty());
}

fn op(code: OpCode, out: Option<Loc>, inputs: &[Loc]) -> RawOp {
    RawOp { code, out, inputs: inputs.to_vec() }
}

#[test]
fn an_instruction_that_takes_a_frame_address_computes_it() {
    let t = Loc::Temporary(0x100);
    let lea = [
        op(OpCode::CPUI_INT_ADD, Some(t), &[Loc::StackPointer, Loc::Constant]),
        op(OpCode::CPUI_COPY, Some(Loc::Register), &[t]),
    ];
    assert!(computes_frame_address(&lea));
    let frame_lea =
        [op(OpCode::CPUI_INT_ADD, Some(Loc::Register), &[Loc::Register, Loc::Constant])];
    assert!(computes_frame_address(&frame_lea));
    let copy_sp = [op(OpCode::CPUI_COPY, Some(Loc::Register), &[Loc::StackPointer])];
    assert!(computes_frame_address(&copy_sp));
    let (sp, imm) = (Loc::Temporary(0x200), Loc::Temporary(0x210));
    let staged = [
        op(OpCode::CPUI_COPY, Some(sp), &[Loc::StackPointer]),
        op(OpCode::CPUI_COPY, Some(imm), &[Loc::Constant]),
        op(OpCode::CPUI_INT_ADD, Some(Loc::Register), &[sp, imm]),
    ];
    assert!(computes_frame_address(&staged));
}

#[test]
fn an_instruction_that_only_uses_a_held_address_does_not_compute_it() {
    let t = Loc::Temporary(0x100);
    let load = [
        op(OpCode::CPUI_INT_ADD, Some(t), &[Loc::Register, Loc::Constant]),
        op(OpCode::CPUI_LOAD, Some(Loc::Register), &[Loc::Constant, t]),
    ];
    assert!(!computes_frame_address(&load));
    let register_move = [op(OpCode::CPUI_COPY, Some(Loc::Register), &[Loc::Register])];
    assert!(!computes_frame_address(&register_move));
    let r = Loc::Temporary(0x300);
    let staged_move = [
        op(OpCode::CPUI_COPY, Some(r), &[Loc::Register]),
        op(OpCode::CPUI_COPY, Some(Loc::Register), &[r]),
    ];
    assert!(!computes_frame_address(&staged_move));
    let constant = [op(OpCode::CPUI_COPY, Some(Loc::Register), &[Loc::Constant])];
    assert!(!computes_frame_address(&constant));
    let adjust =
        [op(OpCode::CPUI_INT_SUB, Some(Loc::StackPointer), &[Loc::StackPointer, Loc::Constant])];
    assert!(!computes_frame_address(&adjust));
    let store = [op(OpCode::CPUI_STORE, None, &[Loc::Constant, Loc::StackPointer, Loc::Register])];
    assert!(!computes_frame_address(&store));
}
