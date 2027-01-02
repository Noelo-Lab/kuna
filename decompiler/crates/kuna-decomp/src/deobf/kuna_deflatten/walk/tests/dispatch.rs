use super::*;
use kuna_base::space::UniqueSpace;

const FIRST: u64 = 0x1010;
const SLOT: Loc = Loc {
    place: Place::Frame,
    at: -8,
    size: 8,
};

fn ladder() -> Program {
    with_labels(&[99, 0, 1, 2, 1, 4, 5, 6, 7])
}

fn with_labels(labels: &[u64]) -> Program {
    let mut p = Program::new();
    let space = Rc::new(UniqueSpace::new(1, 0, false));
    let tmp = |offset| Program::vn(&space, offset, 8);
    let flag = Program::vn(&space, 40, 1);
    for (i, label) in labels.iter().copied().enumerate() {
        let start = 0x1000 + 16 * i as u64;
        p.put(
            start,
            vec![
                op(
                    CPUI_INT_ADD,
                    Some(tmp(0)),
                    vec![p.reg(SP), p.num((-8i64) as u64)],
                ),
                op(CPUI_LOAD, Some(tmp(8)), vec![p.num(3), tmp(0)]),
                op(CPUI_COPY, Some(tmp(16)), vec![tmp(8)]),
                op(CPUI_INT_SUB, Some(tmp(24)), vec![tmp(16), p.num(label)]),
                op(CPUI_INT_EQUAL, Some(p.reg(TEST)), vec![tmp(24), p.num(0)]),
            ],
        );
        p.put(
            start + 4,
            vec![
                op(CPUI_BOOL_NEGATE, Some(flag.clone()), vec![p.reg(TEST)]),
                op(
                    CPUI_CBRANCH,
                    None,
                    vec![Program::vn(&p.ram, start + 16, 8), flag.clone()],
                ),
            ],
        );
        p.finish(start + 8);
    }
    p.finish(0x1000 + labels.len() as u64 * 16);
    p
}

fn evaluate_test(opc: OpCode, out: u32, width: u32, inputs: &[u64]) -> Option<u64> {
    if opc == CPUI_BOOL_NEGATE {
        Some(inputs[0] ^ 1)
    } else {
        evaluate(opc, out, width, inputs)
    }
}

fn indexed<'a>(p: &'a Program, abi: &'a Abi) -> Walker<'a> {
    let mut w = Walker::new(p, abi, &evaluate_test, scratch(p), 0x1000);
    w.states.insert(SLOT);
    w.tracked.push(SLOT);
    w.tests.extend((0..9).map(|i| (0x1004 + i * 16, 1)));
    w.chains = super::super::dispatch::Chains::find(&w);
    w
}

#[test]
fn matches_first_duplicate_and_runs_the_final_comparison_on_a_miss() {
    let p = ladder();
    let abi = abi();
    let mut w = indexed(&p, &abi);
    for (value, selected) in [(0, FIRST), (1, 0x1020), (6, 0x1070), (42, 0x1080)] {
        let mut facts = w.entry_facts();
        facts.write(SLOT, Val::Const(value));
        let input = w.location(&p.reg(INPUT)).unwrap();
        let atom = Atom {
            at: (FIRST, 1),
            input: None,
        };
        facts.set_bits(input, Rc::new(Bits::of(atom, 0xff)));
        assert_eq!(w.chains.select(&w, FIRST, &mut facts), Some(selected));
        assert_eq!(facts.bits(input).is_some(), selected == FIRST);
        let trace = |w: &mut Walker<'_>| {
            let mut at = (0x1000, 0);
            let mut f = facts.clone();
            let mut path = vec![];
            loop {
                path.push(at.0);
                assert!(path.len() <= 20);
                let (_, exit) = w.step(at, f.clone(), false).unwrap();
                let Exit::Jump((next, after)) = exit else {
                    break;
                };
                at = next;
                f = after;
            }
            (path, f)
        };
        let (fast, after) = trace(&mut w);
        assert_eq!(fast[2], selected);
        let chains = std::mem::take(&mut w.chains);
        let (ordinary, expected) = trace(&mut w);
        w.chains = chains;
        assert_eq!(fast.last(), ordinary.last());
        assert!(after == expected);
    }
}

#[test]
fn the_state_and_instruction_counts_include_skipped_comparisons() {
    let labels: Vec<_> = (0..100u64).collect();
    let mut p = with_labels(&labels);
    let abi = abi();
    for label in [1, 30, 31, 32, 33, 65, 99, 101] {
        p.put(
            0xffc,
            vec![
                op(
                    CPUI_INT_ADD,
                    Some(p.reg(RESULT)),
                    vec![p.reg(SP), p.num((-8i64) as u64)],
                ),
                op(
                    CPUI_STORE,
                    None,
                    vec![p.num(3), p.reg(RESULT), p.num(label)],
                ),
            ],
        );
        let graph = |fast: bool| {
            let mut w = indexed(&p, &abi);
            w.entry = 0xffc;
            w.tests.extend((0..100).map(|i| (0x1004 + i * 16, 1)));
            if !fast {
                w.states.clear();
            }
            w.explore().unwrap();
            w.graph().unwrap().0
        };
        let fast = graph(true);
        let slow = graph(false);
        assert_eq!(fast.instructions(), slow.instructions());
        assert_eq!(fast.states, slow.states, "label {label}");
        assert_eq!(fast.refusal(), slow.refusal());
        if label >= 30 {
            assert!(fast.blocks.len() < slow.blocks.len());
        }
    }
}

#[test]
fn unknowns_middle_entries_and_side_effects_keep_the_ordinary_path() {
    let mut p = ladder();
    let abi = abi();
    let w = indexed(&p, &abi);
    let mut facts = w.entry_facts();
    assert_eq!(w.chains.select(&w, FIRST, &mut facts), None);
    facts.write(SLOT, Val::Const(5));
    assert_eq!(w.chains.select(&w, FIRST + 16, &mut facts), None);
    drop(w);
    for change in 0..5 {
        let mut changed = ladder();
        match change {
            0 => {
                changed.entries.insert(0x1044);
            }
            1 => changed.insns.get_mut(&0x1044).unwrap()[1].ins[0].offset = FIRST,
            2 => changed.insns.get_mut(&0x1040).unwrap()[0].ins[1].offset = 0,
            3 => changed.insns.get_mut(&0x1040).unwrap()[4].opc = CPUI_INT_NOTEQUAL,
            _ => changed.insns.get_mut(&0x1040).unwrap()[3].out = Some(p.reg(RESULT)),
        }
        let w = indexed(&changed, &abi);
        assert_eq!(w.chains.select(&w, FIRST, &mut facts), None);
    }
    p.insns
        .get_mut(&0x1040)
        .unwrap()
        .push(op(CPUI_STORE, None, vec![]));
    let w = indexed(&p, &abi);
    assert_eq!(w.chains.select(&w, FIRST, &mut facts), None);
}
