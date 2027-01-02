//! Unit tests for the callee entry-liveness probe.

use super::*;

#[test]
fn incomplete_summary_proves_nothing() {
    let d = CalleeEntryDead::default();
    assert!(!d.is_complete());
}

#[test]
fn summary_with_no_terminator_proves_nothing() {
    // A walk whose every path closes back onto an already-visited address ends
    // complete, with no reads and no cuts.  The cut test is a conjunction, so
    // over an empty list it holds for every register at once.
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let complete_no_cuts =
        CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true);
    assert!(complete_no_cuts.is_complete());
    assert!(!complete_no_cuts.proves_dead(&Address::new(Rc::clone(&reg), 8), 8));

    // The same summary with one terminator that wrote RCX still proves it dead.
    let mut cut = ByteSet::new();
    for b in 8u64..16 {
        cut.insert((3, b));
    }
    let one_cut =
        CalleeEntryDead::from_parts(3, Vec::new(), vec![cut.into_iter().collect()], true);
    assert!(one_cut.proves_dead(&Address::new(reg, 8), 8));
}

/// A callee that leaves for a target nothing accounts for can still be carrying
/// the caller's value out with it, unless it wrote the register first.
/// `argclobber` reads exactly this before deleting a trailing argument, and the
/// direct-call arm is what the reviewer's two-frame counterexamples land on: a
/// NAMED target is not an accounted-for one.
#[test]
fn an_unaccounted_transfer_keeps_the_register_unproven() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let rdx = Address::new(Rc::clone(&reg), 8);
    let target = Address::new(Rc::clone(&reg), 0x1000);
    let rdx_bytes: Vec<(int4, u64)> = (8u64..16).map(|b| (3, b)).collect();
    let cut: Vec<(int4, u64)> = rdx_bytes.clone();
    let base = || CalleeEntryDead::from_parts(3, Vec::new(), vec![cut.clone()], true);
    let free = |d: &CalleeEntryDead, a: TargetAnswer| {
        let mut once = Some(a);
        fold_node(d, 3, move |_| once.take().unwrap_or(TargetAnswer::Unaccounted))
            .transfer_free(&rdx, 8)
    };

    // No transfer at all: nothing can leave, so the register is free.
    assert!(free(&base(), TargetAnswer::Unaccounted));

    // A tail call through a pointer, reached without writing rdx.
    assert!(!free(&base().with_opaque_cut(Vec::new()), TargetAnswer::Unaccounted));

    // The same transfer, with rdx written on the way to it.
    assert!(free(&base().with_opaque_cut(rdx_bytes.clone()), TargetAnswer::Unaccounted));

    // A DIRECT call whose target nothing accounts for -- an import with no
    // signature -- is the same hole, and the one the recovered prototype cannot
    // see: the callee renders with two parameters either way.
    let forwards = base().with_named_cut(target.clone(), Vec::new());
    assert!(!free(&forwards, TargetAnswer::Unaccounted));

    // Declared, so the recovery was typed against it.
    assert!(free(&forwards, TargetAnswer::Accounted));

    // Recovered, so the question is asked of the target in turn -- and its own
    // answer carries: a target that forwards to a hole is one too.
    let denied = fold_node(
        &CalleeEntryDead::from_parts(3, Vec::new(), vec![cut.clone()], true)
            .with_opaque_cut(Vec::new()),
        3,
        |_| TargetAnswer::Unaccounted,
    );
    assert!(!free(&forwards, TargetAnswer::Through(denied)));
    let clean = fold_node(&base(), 3, |_| TargetAnswer::Unaccounted);
    assert!(free(&forwards, TargetAnswer::Through(clean)));

    // ... unless the register was written before the forwarding call.
    let written_first = base().with_named_cut(target, rdx_bytes);
    let denied2 = fold_node(
        &CalleeEntryDead::from_parts(3, Vec::new(), vec![cut.clone()], true)
            .with_opaque_cut(Vec::new()),
        3,
        |_| TargetAnswer::Unaccounted,
    );
    assert!(free(&written_first, TargetAnswer::Through(denied2)));

    // An incomplete walk says nothing, in this direction too.
    let incomplete = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), false);
    assert!(!free(&incomplete, TargetAnswer::Unaccounted));
}

/// A forwarder that calls its target reads what the target takes, for the
/// bytes it has not written by the call; `passthrough` reads this, and only
/// `proves_input` answers differently for it.
#[test]
fn a_call_forwards_what_its_target_takes() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let (rdi, rsi) = (Address::new(Rc::clone(&reg), 0x38), Address::new(Rc::clone(&reg), 0x30));
    let target = Address::new(Rc::clone(&reg), 0x1000);
    let narrow = Rc::new(vec![(3, 0x38, 8), (3, 0x30, 8)]);
    let rsi_bytes: Vec<(int4, u64)> = (0x30u64..0x38).map(|b| (3, b)).collect();
    let forwarder = |written: Vec<(int4, u64)>| {
        CalleeEntryDead::from_parts(3, Vec::new(), vec![written.clone()], true).with_named_cut(target.clone(), written)
    };
    let through = |d: &CalleeEntryDead, t: Option<Rc<Vec<RegRead>>>| match add_reads_through(d, |_, _| t.clone()) {
        Some(reads_live) => CalleeEntryDead { reads_live, ..d.clone() },
        None => d.clone(),
    };

    let fwd = forwarder(Vec::new());
    assert!(!fwd.proves_input(&rdi, 8));
    let t = through(&fwd, Some(Rc::clone(&narrow)));
    assert!(t.proves_input(&rdi, 8) && t.proves_input(&rsi, 8));
    assert_eq!(t.live_input_width(&rdi, 8), Some(8));
    assert!(!t.proves_read(&rdi, 8));

    // A byte written before the call is the forwarder's own value.
    let t = through(&forwarder(rsi_bytes), Some(Rc::clone(&narrow)));
    assert!(t.proves_input(&rdi, 8) && !t.proves_input(&rsi, 8));

    // A register the forwarder reads itself keeps the width it reads it at: the
    // target's wider read of it adds nothing, while `rdi` still comes through.
    let reads_esi = CalleeEntryDead::from_parts(3, vec![(3, 0x30, 4)], vec![Vec::new()], true)
        .with_named_cut(target.clone(), Vec::new());
    assert_eq!(reads_esi.live_input_width(&rsi, 8), Some(4));
    let t = through(&reads_esi, Some(Rc::clone(&narrow)));
    assert!(t.proves_input(&rdi, 8));
    assert_eq!(t.live_input_width(&rsi, 8), Some(4));

    // A target that takes nothing, or an indirect call, adds nothing.
    assert!(add_reads_through(&fwd, |_, _| Some(Rc::new(Vec::new()))).is_none());
    let opaque = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true).with_opaque_cut(Vec::new());
    assert!(add_reads_through(&opaque, |_, _| Some(Rc::clone(&narrow))).is_none());

    // An incomplete forwarder proves nothing whatever its targets take.
    let mut broken = forwarder(Vec::new());
    broken.complete = false;
    assert!(add_reads_through(&broken, |_, _| Some(Rc::clone(&narrow))).is_none());
}

/// A target's read counts only for a parameter its own statement takes: a
/// variadic's register-save prologue reads every argument register, and the
/// ones past its named parameters are nothing a forwarder hands it.
#[test]
fn a_target_takes_only_what_it_stated() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let long = Rc::new(crate::dtype::Datatype::new(8, crate::dtype::type_metatype::TYPE_INT));
    let (rdi, rsi) = (Address::new(Rc::clone(&reg), 0x38), Address::new(Rc::clone(&reg), 0x30));
    let stated = crate::kuna_protoorder::RecoveredTypes {
        inputs: vec![(rdi.clone(), 8, Rc::clone(&long)), (rsi.clone(), 8, long)],
        arguments: Vec::new(),
        arity_sound: true,
        takes_nothing: false,
        takes_nothing_else: false,
        no_stack_argument: false,
        output: None,
        result: None,
        vararg_tail: vec![rsi],
        reads: Vec::new(),
        passes: Vec::new(), spilled: Vec::new(), live: None, used: Vec::new(), cut_short: false, returning_leaf: false,
        priors: Vec::new(),
        made: Vec::new(),
    };
    // `edi` is a read of the stated `rdi`.
    assert!(takes(&stated, &(3, 0x38, 4)));
    // `rsi` is stated only as a variadic tail, `rcx` not at all.
    assert!(!takes(&stated, &(3, 0x30, 8)));
    assert!(!takes(&stated, &(3, 0x08, 8)));
    // Another space's bytes are not the register.
    assert!(!takes(&stated, &(4, 0x38, 8)));
}

/// `xor ecx,ecx`, `and edx,0` and `or rdx,-1` all write a CONSTANT into the
/// register they read, and their p-code reads it.  The read is formal — the
/// result does not depend on it — so it is kept out of the
/// [`CalleeEntryDead::proves_input`] set, while [`CalleeEntryDead::proves_read`]
/// still counts it: dropping a read can only make `proves_dead` answer `true`
/// more often, and that direction deletes arguments.
#[test]
fn a_constant_writing_idiom_is_not_a_live_read() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let vd = |off: u64, sz: u32| VarnodeData {
        space: Some(Rc::clone(&reg)),
        offset: off,
        size: sz,
    };
    let cspace = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_CONSTANT,
        "const",
        false,
        8,
        1,
        0,
        0,
        0,
        0,
    ));
    let selfop = |opc: OpCode| RawOp {
        opc,
        out: Some(vd(8, 4)),
        ins: vec![vd(8, 4), vd(8, 4)],
    };
    assert!(is_value_erasing(&selfop(OpCode::CPUI_INT_XOR)));
    assert!(is_value_erasing(&selfop(OpCode::CPUI_INT_SUB)));
    // Two different registers is an ordinary read of both.
    assert!(!is_value_erasing(&RawOp {
        opc: OpCode::CPUI_INT_XOR,
        out: Some(vd(8, 4)),
        ins: vec![vd(8, 4), vd(0x10, 4)],
    }));
    // `x & x` and `x | x` return x, so the self form of those is a real read.
    assert!(!is_value_erasing(&selfop(OpCode::CPUI_INT_AND)));
    assert!(!is_value_erasing(&selfop(OpCode::CPUI_INT_OR)));

    let konst = |k: u64, sz: u32| VarnodeData {
        space: Some(Rc::clone(&cspace)),
        offset: k,
        size: sz,
    };
    let with = |opc: OpCode, k: VarnodeData| RawOp {
        opc,
        out: Some(vd(0x10, 8)),
        ins: vec![vd(0x10, 8), k],
    };
    // `and rdx,0` is zero and `or rdx,-1` is all ones, whatever rdx held.
    assert!(is_value_erasing(&with(OpCode::CPUI_INT_AND, konst(0, 8))));
    assert!(is_value_erasing(&with(OpCode::CPUI_INT_OR, konst(u64::MAX, 8))));
    // ...but `and rdx,0xff` and `or rdx,1` both keep bits of rdx.
    assert!(!is_value_erasing(&with(OpCode::CPUI_INT_AND, konst(0xff, 8))));
    assert!(!is_value_erasing(&with(OpCode::CPUI_INT_OR, konst(1, 8))));
    // The all-ones mask is per operand width: 0xffffffff fills a 4-byte
    // constant and leaves the top half of an 8-byte one alone.
    assert!(is_value_erasing(&RawOp {
        opc: OpCode::CPUI_INT_OR,
        out: Some(vd(0x10, 4)),
        ins: vec![vd(0x10, 4), konst(0xffff_ffff, 4)],
    }));
    assert!(!is_value_erasing(&with(OpCode::CPUI_INT_OR, konst(0xffff_ffff, 8))));
}

/// [`CalleeEntryDead::low_read_width`] measures a read from the register's
/// least significant end: `mov %eax,%esi` reads four bytes of `rax`, `test
/// %al,%al` one, and a read of `ah` alone does not read the low byte at all.
/// On a big-endian register file the low end is the last byte.
#[test]
fn a_read_is_measured_from_the_low_end() {
    let space = |big: bool| {
        Rc::new(kuna_base::space::AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "register",
            big,
            8,
            1,
            3,
            kuna_base::space::addrspace_flags::hasphysical,
            1,
            1,
        ))
    };
    let summary = |off: u64, sz: int4| CalleeEntryDead {
        reg_idx: 3,
        reads_live: vec![(3, off, sz)],
        live_read_bytes: (off..off + sz as u64).map(|b| (3, b)).collect(),
        complete: true,
        ..CalleeEntryDead::default()
    };
    let le = Address::new(space(false), 0);
    assert_eq!(summary(0, 4).low_read_width(&le, 8), Some(4));
    assert_eq!(summary(0, 1).low_read_width(&le, 8), Some(1));
    assert_eq!(summary(0, 8).low_read_width(&le, 8), Some(8));
    assert_eq!(summary(1, 1).low_read_width(&le, 8), None);
    let be = Address::new(space(true), 0x18);
    assert_eq!(summary(0x1c, 4).low_read_width(&be, 8), Some(4));
    assert_eq!(summary(0x18, 4).low_read_width(&be, 8), None);
}

/// The run-length byte set answers every query a `BTreeSet<(int4, u64)>` of
/// the same bytes does, so the summaries it stores read as before.
#[test]
fn the_byte_set_matches_a_tree_set_of_the_same_bytes() {
    use std::collections::BTreeSet;
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let check = |set: &ByteSet, tree: &BTreeSet<(int4, u64)>| {
        assert_eq!(set.len(), tree.len());
        assert_eq!(set.iter().collect::<Vec<_>>(), tree.iter().copied().collect::<Vec<_>>());
        assert_eq!(set.clone().into_iter().collect::<Vec<_>>(), tree.iter().copied().collect::<Vec<_>>());
    };
    for round in 0..300 {
        let mut a = (ByteSet::new(), BTreeSet::new());
        let mut b = (ByteSet::new(), BTreeSet::new());
        let span = 8 + round % 64;
        for _ in 0..(next(80) + 1) {
            let byte = (next(3) as int4, next(span));
            let (set, tree) = if next(2) == 0 { (&mut a.0, &mut a.1) } else { (&mut b.0, &mut b.1) };
            if next(5) == 0 {
                assert_eq!(set.remove(&byte), tree.remove(&byte));
            } else {
                assert_eq!(set.insert(byte), tree.insert(byte));
            }
            let probe = (next(3) as int4, next(span + 2));
            assert_eq!(set.contains(&probe), tree.contains(&probe));
        }
        check(&a.0, &a.1);
        check(&b.0, &b.1);
        assert_eq!(a.0.is_subset(&b.0), a.1.is_subset(&b.1));
        assert_eq!(b.0.is_subset(&a.0), b.1.is_subset(&a.1));
        assert!(a.0.is_subset(&a.0.union(&b.0)));
        check(&a.0.union(&b.0), &a.1.union(&b.1).copied().collect());
        check(&a.0.difference(&b.0), &a.1.difference(&b.1).copied().collect());
        check(&a.0.intersection(&b.0), &a.1.intersection(&b.1).copied().collect());
        let extended: ByteSet = a.1.iter().copied().chain(b.1.iter().copied()).collect();
        check(&extended, &a.1.union(&b.1).copied().collect());
        let (mut joined, mut moved) = (a.0.clone(), b.0.clone());
        joined.append(&mut moved);
        assert_eq!(joined, a.0.union(&b.0));
        assert_eq!(moved.len(), 0);
    }
    let mut edge = ByteSet::new();
    assert!(edge.insert((0, u64::MAX)));
    assert!(edge.insert((0, u64::MAX - 1)));
    assert!(edge.contains(&(0, u64::MAX)));
    assert_eq!(edge.len(), 2);
    assert!(edge.remove(&(0, u64::MAX)));
    assert_eq!(edge.iter().collect::<Vec<_>>(), vec![(0, u64::MAX - 1)]);
}

/// A forward-transfer answer reads its terminators only through their meet:
/// a range written before every one of them is free, one any of them left
/// unwritten is not, and no terminator at all leaves every unread range free.
#[test]
fn a_forward_transfer_reads_its_cuts_as_one_meet() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let rcx = Address::new(Rc::clone(&reg), 8);
    let rdx = Address::new(Rc::clone(&reg), 0x10);
    let both = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true)
        .with_opaque_cut((8..0x18).map(|b| (3, b)).collect())
        .with_opaque_cut((8..0x10).map(|b| (3, b)).collect());
    let fwd = fold_node(&both, 3, |_| TargetAnswer::Accounted);
    assert!(fwd.transfer_free(&rcx, 8));
    assert!(!fwd.transfer_free(&rdx, 8), "the second cut left rdx unwritten");
    let none = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true);
    assert!(fold_node(&none, 3, |_| TargetAnswer::Accounted).transfer_free(&rdx, 8));
    assert!(!ForwardTransfer::denied(3).transfer_free(&rcx, 8));
    let through = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true)
        .with_named_cut(Address::new(Rc::clone(&reg), 0x1000), (0x10..0x18).map(|b| (3, b)).collect());
    let fwd = fold_node(&through, 3, |_| TargetAnswer::Through(fold_node(&both, 3, |_| TargetAnswer::Accounted)));
    assert!(fwd.transfer_free(&rcx, 8));
    assert!(fwd.transfer_free(&rdx, 8), "the call site wrote rdx before the call");
}

/// The x86-64 shapes the stack-argument record has to tell apart, as raw
/// p-code: a push of a computed value or a forwarded argument register in the
/// first stack-argument slot is an argument; a pushed callee-saved register
/// is a save, a register stored as it stands is a spill (also through the
/// temporary a 64-bit move copies it into), and a slot the stack pointer moved
/// away from is no argument.
#[test]
fn a_store_in_the_first_stack_slot_is_a_stack_argument() {
    let space = |tp: spacetype, name: &str, idx: i32| {
        Rc::new(kuna_base::space::AddrSpace::new(tp, name, false, 8, 1, idx, kuna_base::space::addrspace_flags::hasphysical, 1, 1))
    };
    let (reg, uniq, cspace) =
        (space(spacetype::IPTR_PROCESSOR, "register", 3), space(spacetype::IPTR_INTERNAL, "unique", 4), space(spacetype::IPTR_CONSTANT, "const", 0));
    let vd = |sp: &Rc<kuna_base::space::AddrSpace>, offset: u64, size: u32| VarnodeData { space: Some(Rc::clone(sp)), offset, size };
    let rsp = vd(&reg, 0x20, 8);
    let args: ByteSet = [0x38u64, 0x30, 0x10, 8, 0x80, 0x88].iter().flat_map(|&r| (r..r + 8).map(|b| (3, b))).collect();
    let first = FirstStackArg { sp: (0x20, 8), offset: 8, args, from_registers: false };
    let push = |value: VarnodeData| {
        vec![
            RawOp { opc: OpCode::CPUI_COPY, out: Some(vd(&uniq, 0x100, 8)), ins: vec![value] },
            RawOp { opc: OpCode::CPUI_INT_SUB, out: Some(rsp.clone()), ins: vec![rsp.clone(), vd(&cspace, 8, 8)] },
            RawOp { opc: OpCode::CPUI_STORE, out: None, ins: vec![vd(&cspace, 1, 8), rsp.clone(), vd(&uniq, 0x100, 8)] },
        ]
    };
    let sub_rsp = |n: u64| vec![RawOp { opc: OpCode::CPUI_INT_SUB, out: Some(rsp.clone()), ins: vec![rsp.clone(), vd(&cspace, n, 8)] }];
    let at_call = |insns: Vec<Vec<RawOp>>, written: ByteSet| {
        let mut stored = Stored::default();
        for ops in insns.into_iter().chain([push(vd(&cspace, 0x1000, 8))]) {
            let mut temps = Temps::default();
            for op in &ops {
                stored.track(op, &first, 3, &written, &mut temps);
            }
        }
        stored.passes_stack_argument(&first)
    };
    let rax_written: ByteSet = (0u64..8).map(|b| (3, b)).collect();
    assert!(at_call(vec![push(vd(&reg, 0, 8))], rax_written.clone()), "push %rax of a value the body loaded");
    assert!(at_call(vec![push(vd(&cspace, 0, 8))], ByteSet::new()), "push $0");
    assert!(at_call(vec![push(vd(&reg, 0x88, 8))], ByteSet::new()), "push %r9, a forwarded argument");
    assert!(!at_call(vec![push(vd(&reg, 0x18, 8))], ByteSet::new()), "push %rbx is a save");
    assert!(!at_call(vec![push(vd(&reg, 0, 8))], ByteSet::new()), "push %rax of nothing is a pad");
    assert!(!at_call(vec![push(vd(&cspace, 0, 8)), sub_rsp(8)], ByteSet::new()), "the push is no longer at the slot");
    let spill = vec![
        RawOp { opc: OpCode::CPUI_INT_SUB, out: Some(rsp.clone()), ins: vec![rsp.clone(), vd(&cspace, 8, 8)] },
        RawOp { opc: OpCode::CPUI_STORE, out: None, ins: vec![vd(&cspace, 1, 8), rsp.clone(), vd(&reg, 0, 8)] },
    ];
    assert!(!at_call(vec![spill], rax_written.clone()), "mov %rax,(%rsp) stores a register as it stands");
    let mov64 = |value: VarnodeData| {
        vec![
            RawOp { opc: OpCode::CPUI_COPY, out: Some(vd(&uniq, 0x100, 8)), ins: vec![value] },
            RawOp { opc: OpCode::CPUI_STORE, out: None, ins: vec![vd(&cspace, 1, 8), rsp.clone(), vd(&uniq, 0x100, 8)] },
        ]
    };
    assert!(!at_call(vec![sub_rsp(8), mov64(vd(&reg, 0, 8))], rax_written.clone()), "clang's canary, mov %rax,(%rsp) through a temporary");
    assert!(!at_call(vec![sub_rsp(8), mov64(vd(&reg, 0x38, 8))], ByteSet::new()), "mov %rdi,(%rsp) through a temporary");
    assert!(!at_call(Vec::new(), ByteSet::new()), "nothing stored");
}

/// A branch inside an instruction skips the writes after it: x86 `cmovnz
/// %rsi,%rdi` is `CBRANCH inst_next` and then the write of `rdi`, so the path
/// that takes the branch reaches the next instruction with the caller's `rdi`
/// unwritten, and a read of it there is a read of the caller's value. Before,
/// the branch target was handed the registers written after the branch too,
/// which proved the `rdi` of gcc -O2's `free_one_of(p, q, c)` (`if (c)
/// p = q; ... free(p)`) dead and took its first argument from the call.
#[test]
fn a_branch_target_starts_from_the_registers_written_before_the_branch() {
    let reg = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "register",
        false,
        8,
        1,
        3,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let ram = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        8,
        1,
        4,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let unique = Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_INTERNAL,
        "unique",
        false,
        8,
        1,
        5,
        0,
        1,
        1,
    ));
    let r = |off: u64, sz: u32| VarnodeData { space: Some(Rc::clone(&reg)), offset: off, size: sz };
    let u = |off: u64, sz: u32| VarnodeData { space: Some(Rc::clone(&unique)), offset: off, size: sz };
    let (zf, rsi, rdi) = (r(0x206, 1), r(0x30, 8), r(0x38, 8));
    let at = Address::new(Rc::clone(&ram), 0x401292);
    let next = VarnodeData { space: Some(Rc::clone(&ram)), offset: 0x401296, size: 8 };
    // CMOVNZ RDI,RSI
    let emit = EntryEmit {
        ops: vec![
            RawOp { opc: OpCode::CPUI_BOOL_NEGATE, out: Some(u(0x28a00, 1)), ins: vec![zf] },
            RawOp { opc: OpCode::CPUI_COPY, out: Some(u(0x80500, 8)), ins: vec![rsi] },
            RawOp { opc: OpCode::CPUI_BOOL_NEGATE, out: Some(u(0x80600, 1)), ins: vec![u(0x28a00, 1)] },
            RawOp { opc: OpCode::CPUI_CBRANCH, out: None, ins: vec![next, u(0x80600, 1)] },
            RawOp { opc: OpCode::CPUI_COPY, out: Some(rdi.clone()), ins: vec![u(0x80500, 8)] },
        ],
        internal_flow: false,
    };
    let mut res = CalleeEntryDead { reg_idx: 3, ..CalleeEntryDead::default() };
    let paths = (ByteSet::new(), Pushed::default(), Stored::default(), FlagPath::default());
    let next = step_instruction(&mut res, &emit, ByteSet::new(), paths, &at, 4, None, &[], &Default::default(), None, None)
        .expect("the walk goes on");
    let written = |f: &Frame| (0x38..0x40).all(|b| f.written.contains(&(3, b)));
    assert_eq!(next.len(), 2, "the branch target and the fall-through");
    assert!(!written(&next[0]), "the taken branch skipped the write of rdi");
    assert!(written(&next[1]), "the fall-through wrote rdi");
    assert!((0x38..0x40).all(|b| res.cond_written.contains(&(3, b))), "rdi is written only on one path");
}

#[test]
fn a_write_past_an_internal_skip_always_runs() {
    let space = |kind: spacetype, idx: int4| {
        Rc::new(kuna_base::space::AddrSpace::new(kind, "s", false, 8, 1, idx, 0, 1, 1))
    };
    let (reg, unique, constant) =
        (space(spacetype::IPTR_PROCESSOR, 3), space(spacetype::IPTR_INTERNAL, 5), space(spacetype::IPTR_CONSTANT, 0));
    let v = |s: &Rc<kuna_base::space::AddrSpace>, off: u64, size: u32| VarnodeData { space: Some(Rc::clone(s)), offset: off, size };
    // AArch64 `sdiv w5, w0, w1`: the quotient of a zero divisor is skipped, and
    // x5 is written either way. `end` moves the skip past the write.
    let walk = |end: u64| {
        let emit = EntryEmit {
            ops: vec![
                RawOp { opc: OpCode::CPUI_COPY, out: Some(v(&unique, 0, 4)), ins: vec![v(&constant, 0, 4)] },
                RawOp { opc: OpCode::CPUI_INT_EQUAL, out: Some(v(&unique, 8, 1)), ins: vec![v(&reg, 8, 4), v(&constant, 0, 4)] },
                RawOp { opc: OpCode::CPUI_CBRANCH, out: None, ins: vec![v(&constant, end, 4), v(&unique, 8, 1)] },
                RawOp { opc: OpCode::CPUI_INT_SDIV, out: Some(v(&unique, 0, 4)), ins: vec![v(&reg, 0, 4), v(&reg, 8, 4)] },
                RawOp { opc: OpCode::CPUI_INT_ZEXT, out: Some(v(&reg, 0x28, 8)), ins: vec![v(&unique, 0, 4)] },
            ],
            internal_flow: true,
        };
        let at = Address::new(space(spacetype::IPTR_PROCESSOR, 1), 0x1000);
        let mut res = CalleeEntryDead { reg_idx: 3, ..CalleeEntryDead::default() };
        let paths = (ByteSet::new(), Pushed::default(), Stored::default(), FlagPath::default());
        let next = step_instruction(&mut res, &emit, ByteSet::new(), paths, &at, 4, None, &[], &Default::default(), None, None)
            .expect("the walk goes on");
        next.iter().all(|f| (0x28..0x30).all(|b| f.written.contains(&(3, b))))
    };
    assert!(walk(2), "the skip ends in front of the write");
    assert!(!walk(3), "the skip leaves the instruction");
}

/// x86 `bsf r8,rdx` writes `r8` behind the loop that counts the bits. A later store of `r8` saves
/// nothing the function was handed.
#[test]
fn a_store_of_what_a_loop_counted_saves_no_argument() {
    let space = |kind: spacetype, idx: int4| Rc::new(kuna_base::space::AddrSpace::new(kind, "s", false, 8, 1, idx, 0, 1, 1));
    let (reg, unique, constant, ram) = (
        space(spacetype::IPTR_PROCESSOR, 3),
        space(spacetype::IPTR_INTERNAL, 5),
        space(spacetype::IPTR_CONSTANT, 0),
        space(spacetype::IPTR_PROCESSOR, 1),
    );
    let v = |s: &Rc<kuna_base::space::AddrSpace>, off: u64, size: u32| VarnodeData { space: Some(Rc::clone(s)), offset: off, size };
    let (rcx, rdx, r8) = (v(&reg, 8, 8), v(&reg, 0x10, 8), v(&reg, 0x80, 8));
    let (count, done) = (v(&unique, 0, 8), v(&unique, 8, 1));
    let bsf = EntryEmit {
        ops: vec![
            RawOp { opc: OpCode::CPUI_COPY, out: Some(count.clone()), ins: vec![v(&constant, 0, 8)] },
            RawOp { opc: OpCode::CPUI_INT_ADD, out: Some(count.clone()), ins: vec![count.clone(), v(&constant, 1, 8)] },
            RawOp { opc: OpCode::CPUI_INT_LESS, out: Some(done.clone()), ins: vec![count.clone(), rdx] },
            RawOp { opc: OpCode::CPUI_CBRANCH, out: None, ins: vec![v(&constant, 0xffff_fffe, 4), done] },
            RawOp { opc: OpCode::CPUI_COPY, out: Some(r8.clone()), ins: vec![count] },
        ],
        internal_flow: true,
    };
    let store = EntryEmit {
        ops: vec![RawOp { opc: OpCode::CPUI_STORE, out: None, ins: vec![v(&constant, 1, 8), rcx, r8.clone()] }],
        internal_flow: false,
    };
    let at = Address::new(ram, 0x1000);
    let saved = |ops: &[&EntryEmit]| {
        let mut res = CalleeEntryDead { reg_idx: 3, ..CalleeEntryDead::default() };
        let (mut written, mut paths) = (ByteSet::new(), (ByteSet::new(), Pushed::default(), Stored::default(), FlagPath::default()));
        for emit in ops {
            let next = step_instruction(&mut res, emit, written, paths, &at, 4, None, &[], &Default::default(), None, None);
            let frame = next.and_then(|n| n.into_iter().last()).expect("the walk goes on");
            (written, paths) = (frame.written, (frame.looped, frame.pushed, frame.stored, frame.flags));
        }
        res.saved_read_bytes.contains(&(3, r8.offset))
    };
    assert!(saved(&[&store]), "the store alone saves r8");
    assert!(!saved(&[&bsf, &store]), "not behind the count");
}

/// `vxorps xmm2,xmm2,xmm2` copies an operand to a temporary and xors lane by lane, and `pandn
/// xmm2,xmm2` complements one: zero either way, whatever xmm2 held. The same instructions on
/// two registers use both.
#[test]
fn a_register_cleared_through_a_temporary_is_not_used() {
    let space = |kind: spacetype, idx: int4, big: bool| Rc::new(kuna_base::space::AddrSpace::new(kind, "s", big, 8, 1, idx, 0, 1, 1));
    for big in [false, true] {
        let (reg, unique) = (space(spacetype::IPTR_PROCESSOR, 3, big), space(spacetype::IPTR_INTERNAL, 5, big));
        let r = |off: u64, size: u32| VarnodeData { space: Some(Rc::clone(&reg)), offset: off, size };
        let u = |off: u64, size: u32| VarnodeData { space: Some(Rc::clone(&unique)), offset: off, size };
        let op = |opc: OpCode, out: VarnodeData, ins: Vec<VarnodeData>| RawOp { opc, out: Some(out), ins };
        let used = |ops: Vec<RawOp>, internal_flow: bool, off: u64| {
            let emit = EntryEmit { ops, internal_flow };
            let mut res = CalleeEntryDead { reg_idx: 3, ..CalleeEntryDead::default() };
            let at = Address::new(space(spacetype::IPTR_PROCESSOR, 1, false), 0x1000);
            let paths = (ByteSet::new(), Pushed::default(), Stored::default(), FlagPath::default());
            step_instruction(&mut res, &emit, ByteSet::new(), paths, &at, 4, None, &[], &Default::default(), None, None);
            (off..off + 8).any(|b| res.used_read_bytes.contains(&(3, b)))
        };
        // The register at 0x40 xored with the one at `b`, `by` bytes along.
        let xor = |b: u64, by: u64| {
            vec![
                op(OpCode::CPUI_COPY, u(0, 16), vec![r(b, 16)]),
                op(OpCode::CPUI_INT_XOR, r(0x40, 8), vec![r(0x40, 8), u(by, 8)]),
                op(OpCode::CPUI_INT_XOR, r(0x48, 8), vec![r(0x48, 8), u(8 - by, 8)]),
            ]
        };
        assert!(!used(xor(0x40, 0), false, 0x40), "a register xored with its own copy");
        assert!(used(xor(0x60, 0), false, 0x40) && used(xor(0x60, 0), false, 0x60), "two registers");
        assert!(used(xor(0x40, 8), false, 0x40), "the lanes of one register crossed over");
        assert!(used(xor(0x40, 0), true, 0x40), "a write the instruction may have skipped");
        let andn = |b: u64| {
            vec![
                op(OpCode::CPUI_INT_NEGATE, u(0, 8), vec![r(0x40, 8)]),
                op(OpCode::CPUI_INT_AND, r(0x40, 8), vec![u(0, 8), r(b, 8)]),
            ]
        };
        assert!(!used(andn(0x40), false, 0x40), "a register and its complement");
        assert!(used(andn(0x60), false, 0x40) && used(andn(0x60), false, 0x60), "the complement of another");
        let mut kept = xor(0x40, 0);
        kept.push(op(OpCode::CPUI_COPY, r(0x80, 8), vec![u(0, 8)]));
        assert!(used(kept, false, 0x40), "a copy the instruction also keeps");
    }
}

/// A register counts as used only where its value can still leave the instruction: in a
/// register, in memory or through a branch.
#[test]
fn a_value_that_never_leaves_the_instruction_is_not_used() {
    let space = |kind: spacetype, idx: int4| Rc::new(kuna_base::space::AddrSpace::new(kind, "s", false, 8, 1, idx, 0, 1, 1));
    let (reg, unique, constant) =
        (space(spacetype::IPTR_PROCESSOR, 3), space(spacetype::IPTR_INTERNAL, 5), space(spacetype::IPTR_CONSTANT, 0));
    let v = |s: &Rc<kuna_base::space::AddrSpace>, off: u64, size: u32| VarnodeData { space: Some(Rc::clone(s)), offset: off, size };
    let (r, u, c) = (|off: u64, size: u32| v(&reg, off, size), |off: u64, size: u32| v(&unique, off, size), |off: u64, size: u32| v(&constant, off, size));
    let op = |opc: OpCode, out: VarnodeData, ins: Vec<VarnodeData>| RawOp { opc, out: Some(out), ins };
    let branch = |opc: OpCode, ins: Vec<VarnodeData>| RawOp { opc, out: None, ins };
    let used = |ops: Vec<RawOp>, off: u64| {
        let internal_flow = ops.iter().enumerate().any(|(k, o)| matches!(o.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH) && internal_target(o, k).is_some());
        let emit = EntryEmit { ops, internal_flow };
        let needs = ops_that_need_values(&emit);
        emit.ops.iter().zip(needs).any(|(o, n)| n && o.ins.iter().any(|i| slot(i) == slot(&r(off, 8))))
    };
    // `vpaddd xmm3{k1},xmm1,xmm0`: the sum of each lane, or the old one, kept aside in ZmmMask.
    let (old, mask, result, k1) = (0x40, 0x80, 0xc0, 0x100);
    let masked = |between: Vec<RawOp>, after: Vec<RawOp>| {
        let mut ops = vec![
            op(OpCode::CPUI_CALLOTHER, r(result, 8), vec![c(7, 4), r(0x48, 8), r(0x50, 8)]),
            op(OpCode::CPUI_COPY, r(mask, 8), vec![r(old, 8)]),
        ];
        ops.extend(between);
        ops.extend(after);
        ops.push(op(OpCode::CPUI_COPY, r(old, 8), vec![r(result, 8)]));
        ops
    };
    let select = || {
        vec![
            op(OpCode::CPUI_INT_MULT, u(0, 8), vec![r(k1, 8), r(result, 8)]),
            op(OpCode::CPUI_INT_MULT, u(8, 8), vec![u(0x10, 8), r(mask, 8)]),
            op(OpCode::CPUI_INT_OR, r(result, 8), vec![u(0, 8), u(8, 8)]),
        ]
    };
    let zero = || vec![op(OpCode::CPUI_COPY, r(mask, 8), vec![c(0, 8)])];
    let half = || vec![op(OpCode::CPUI_COPY, r(mask, 4), vec![c(0, 4)])];
    assert!(!used(masked(vec![], vec![]), old), "no mask");
    assert!(used(masked(vec![], select()), old), "a merging mask");
    assert!(!used(masked(zero(), select()), old), "a zeroing mask");
    assert!(used(masked(zero(), select()), k1), "the mask itself");
    assert!(used(masked(half(), select()), old), "a copy only half overwritten");
    assert!(used(masked(select(), zero()), old), "a copy overwritten after its use");
    // The zeroing skipped on one path, then the only use with it.
    let skip = |by: u64| branch(OpCode::CPUI_CBRANCH, vec![c(by, 4), u(0x20, 1)]);
    let mut skipped = vec![skip(2)];
    skipped.extend(zero());
    assert!(used(masked(skipped, select()), old), "a copy one path keeps");
    let both = vec![
        op(OpCode::CPUI_COPY, u(0, 8), vec![r(old, 8)]),
        skip(3),
        op(OpCode::CPUI_COPY, u(0, 8), vec![c(0, 8)]),
        op(OpCode::CPUI_INT_ADD, r(result, 8), vec![u(0, 8), c(1, 8)]),
    ];
    assert!(!used(both, old), "a path that reads no copy");
    // A use in front of the overwriting one, behind a branch back to it.
    let looped = |by: u64| {
        vec![
            op(OpCode::CPUI_COPY, u(0, 8), vec![r(old, 8)]),
            branch(OpCode::CPUI_BRANCH, vec![c(3, 4)]),
            op(OpCode::CPUI_INT_ADD, r(result, 8), vec![u(0, 8), c(1, 8)]),
            branch(OpCode::CPUI_BRANCH, vec![c(by, 4)]),
            branch(OpCode::CPUI_CBRANCH, vec![c(0xffff_fffe, 4), u(0x20, 1)]),
        ]
    };
    assert!(used(looped(2), old), "a use a loop comes back to");
    // `xchg rax,r8` keeps what r8 held, in rax.
    let xchg = || {
        vec![
            op(OpCode::CPUI_COPY, u(0, 8), vec![r(0, 8)]),
            op(OpCode::CPUI_COPY, r(0, 8), vec![r(old, 8)]),
            op(OpCode::CPUI_COPY, r(old, 8), vec![u(0, 8)]),
        ]
    };
    assert!(used(xchg(), old) && used(xchg(), 0), "a swap");
    // An operand of a user op is not needed, unless something computes with it on the way.
    let named = |first: RawOp| vec![first, op(OpCode::CPUI_CALLOTHER, r(result, 8), vec![c(7, 4), u(0, 8)])];
    assert!(!used(named(op(OpCode::CPUI_COPY, u(0, 8), vec![r(old, 8)])), old), "a copy for a user op");
    assert!(used(named(op(OpCode::CPUI_INT_ADD, u(0, 8), vec![r(old, 8), c(8, 8)])), old), "a sum for a user op");
    // `call rdx`, and `jmp rdx`: the target is an operand that leaves the instruction.
    let to = |opc: OpCode| vec![op(OpCode::CPUI_COPY, u(0, 8), vec![r(0x10, 8)]), branch(opc, vec![u(0, 8)])];
    assert!(used(to(OpCode::CPUI_CALLIND), 0x10), "the target of an indirect call");
    assert!(used(to(OpCode::CPUI_BRANCHIND), 0x10), "the target of an indirect jump");
    // EVEX `vmovsd xmm3,xmm2,xmm1` without a mask: new * bit + old * !bit, the bit taken from a
    // constant that is loaded from the constant space. Space 0 is that space.
    let lane = |bits: VarnodeData| {
        vec![
            op(OpCode::CPUI_COPY, r(mask, 8), vec![r(old, 8)]),
            op(OpCode::CPUI_COPY, u(0, 8), vec![bits]),
            op(OpCode::CPUI_LOAD, u(8, 8), vec![c(0, 8), u(0, 8)]),
            op(OpCode::CPUI_SUBPIECE, u(0x10, 1), vec![u(8, 8), c(0, 4)]),
            op(OpCode::CPUI_INT_AND, u(0x11, 1), vec![u(0x10, 1), c(1, 1)]),
            op(OpCode::CPUI_INT_ZEXT, u(0x18, 8), vec![u(0x11, 1)]),
            op(OpCode::CPUI_INT_MULT, u(0x20, 8), vec![u(0x18, 8), r(0x48, 8)]),
            op(OpCode::CPUI_BOOL_NEGATE, u(0x12, 1), vec![u(0x11, 1)]),
            op(OpCode::CPUI_INT_ZEXT, u(0x28, 8), vec![u(0x12, 1)]),
            op(OpCode::CPUI_INT_MULT, u(0x30, 8), vec![u(0x28, 8), r(mask, 8)]),
            op(OpCode::CPUI_INT_ADD, r(old, 8), vec![u(0x20, 8), u(0x30, 8)]),
        ]
    };
    assert!(!used(lane(c(u64::MAX, 8)), old) && used(lane(c(u64::MAX, 8)), 0x48), "a mask of ones takes the new value");
    assert!(used(lane(c(0xfe, 8)), old) && !used(lane(c(0xfe, 8)), 0x48), "a mask without the lane keeps the old one");
    assert!(used(lane(r(k1, 8)), old) && used(lane(r(k1, 8)), 0x48), "a mask in a register may take either");
    let mut skipped = lane(c(u64::MAX, 8));
    skipped.insert(1, skip(2));
    assert!(used(skipped, old), "a constant one path skips");
    // EVEX `vcvtps2ph xmm3,xmm2,0`: the mask is shifted to the bit of each lane first. Any op of
    // constants is evaluated, unless its result is undefined.
    let shifted = |opc: OpCode, bits: u64, by: u64| {
        let mut ops = lane(c(bits, 8));
        ops.insert(3, op(opc, u(8, 8), vec![u(8, 8), c(by, 4)]));
        ops
    };
    let right = |bits: u64, by: u64| shifted(OpCode::CPUI_INT_RIGHT, bits, by);
    assert!(!used(right(u64::MAX, 7), old) && used(right(u64::MAX, 7), 0x48), "a shifted mask of ones");
    assert!(used(right(0x7f, 7), old) && !used(right(0x7f, 7), 0x48), "a mask shifted past the lane");
    assert!(!used(shifted(OpCode::CPUI_INT_DIV, 9, 3), old), "a mask from a division");
    assert!(used(shifted(OpCode::CPUI_INT_DIV, 9, 0), old), "a division by zero");
    assert!(used(shifted(OpCode::CPUI_FLOAT_ADD, 9, 3), old), "a float sum");
    // `imul r8d,r8d,0`.
    let zero = vec![
        op(OpCode::CPUI_INT_SEXT, u(0, 8), vec![r(old, 4)]),
        op(OpCode::CPUI_INT_SEXT, u(8, 8), vec![c(0, 4)]),
        op(OpCode::CPUI_INT_MULT, u(0x10, 8), vec![u(0, 8), u(8, 8)]),
        op(OpCode::CPUI_SUBPIECE, r(old, 4), vec![u(0x10, 8), c(0, 4)]),
    ];
    assert!(!used(zero, old), "a product with zero");
}

/// A processor space at manager index `index`, for hand-built summaries.
fn processor_space(name: &str, index: int4) -> Rc<kuna_base::space::AddrSpace> {
    Rc::new(kuna_base::space::AddrSpace::new(
        spacetype::IPTR_PROCESSOR,
        name,
        false,
        8,
        1,
        index,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ))
}

#[test]
fn a_jump_the_image_binds_hands_the_register_on_to_its_definition() {
    // A tail jump to a PLT stub is followed into the stub, whose `jmp *GOT` is an indirect jump:
    // where the image binds the stub to a definition, the register goes on to that definition.
    let (reg, ram) = (processor_space("register", 3), processor_space("ram", 4));
    let rsi = Address::new(Rc::clone(&reg), 0x30);
    let stub = Address::new(Rc::clone(&ram), 0x1400);
    let def = Address::new(Rc::clone(&ram), 0x13b0);
    let bound = |at: &Address| (*at == stub).then(|| def.clone());
    let jumps = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true).with_jump_cut(stub.clone(), Vec::new());
    assert_eq!(jumps.never_takes_but_handed(&rsi, 8), None, "an indirect jump names nothing by itself");
    assert_eq!(jumps.never_takes_but_handed_bound(&rsi, 8, &bound), Some(vec![(def.clone(), false)]));
    let calls = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true).with_handed(def.clone(), Vec::new());
    assert_eq!(calls.never_takes_but_handed_bound(&rsi, 8, &bound), Some(vec![(def.clone(), true)]), "a call returns");
    let elsewhere = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true)
        .with_jump_cut(Address::new(Rc::clone(&ram), 0x2000), Vec::new());
    assert_eq!(elsewhere.never_takes_but_handed_bound(&rsi, 8, &bound), None, "a jump bound nowhere refuses");
    let writes = CalleeEntryDead::from_parts(3, Vec::new(), Vec::new(), true)
        .with_jump_cut(stub.clone(), (0x30..0x38).map(|b| (3, b)).collect());
    assert_eq!(writes.never_takes_but_handed_bound(&rsi, 8, &bound), Some(Vec::new()), "its own value goes on");
    let indirect_call = CalleeEntryDead::from_parts(3, Vec::new(), vec![Vec::new()], true).with_opaque_cut(Vec::new());
    assert_eq!(indirect_call.never_takes_but_handed_bound(&rsi, 8, &bound), None, "an indirect call names nothing");
}
