//! Tests for the redo of callers that passed a slot their callee leaves out.

use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;

use super::*;
use crate::dtype::{type_metatype, Datatype};

struct NoImage;
impl LoadImage for NoImage {
    fn get_file_name(&self) -> &str {
        "none"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("none"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

const CALLER: Key = (1, 0x100);
const CALLEE: Key = (1, 0x200);

struct Run {
    arch: Architecture,
    reg: Rc<AddrSpace>,
}

impl Run {
    fn new() -> Run {
        let arch = Architecture::new("test:LE:32", Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())));
        let reg = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1,
        ));
        Run { arch, reg }
    }

    fn at(&self, slots: &[(u64, int4)]) -> Vec<(Address, int4)> {
        slots.iter().map(|&(off, size)| (Address::new(Rc::clone(&self.reg), off), size)).collect()
    }

    fn calls(&mut self, slots: &[(u64, int4)]) {
        let slots = self.at(slots);
        file(&mut self.arch.kuna_cycleargs, CALLER, Passed::from([(CALLEE, slots)]));
    }

    /// The callee finishes, stating `inputs`, with `live` still used by its body.
    fn states(&mut self, inputs: &[(u64, int4)], live: Option<&[(u64, int4)]>, cut_short: bool) {
        let live = live.map(|l| self.at(l));
        let inputs = self
            .at(inputs)
            .into_iter()
            .map(|(a, n)| (a, n, Rc::new(Datatype::new_with_align(n, n, type_metatype::TYPE_INT))))
            .collect();
        self.arch.kuna_protoorder_types.insert(CALLEE, Rc::new(RecoveredTypes {
            inputs,
            arguments: Vec::new(),
            arity_sound: false,
            takes_nothing: false,
            takes_nothing_else: false,
            no_stack_argument: false,
            output: None,
            result: None,
            vararg_tail: Vec::new(),
            reads: Vec::new(),
            passes: Vec::new(),
            spilled: Vec::new(),
            live,
            used: Vec::new(),
            cut_short,
            returning_leaf: false,
            priors: Vec::new(),
            made: Vec::new(),
        }));
        file(&mut self.arch.kuna_cycleargs, CALLEE, Passed::new());
    }

    fn redone(&mut self) -> bool {
        let due = due(&mut self.arch);
        assert!(due.is_empty() || due == BTreeSet::from([CALLER]), "{due:?}");
        !due.is_empty()
    }
}

#[test]
fn a_slot_the_callee_leaves_out_redoes_its_caller() {
    let mut run = Run::new();
    run.calls(&[(0, 2), (2, 2)]);
    assert!(!run.redone(), "nothing stated yet");
    run.states(&[(0, 2)], Some(&[(0, 2)]), false);
    assert!(run.redone());
}

#[test]
fn callers_pass_two_words_until_the_callee_joins_them() {
    for tasking in [false, true] {
        let mut run = Run::new();
        run.arch.tasking_c = tasking;
        run.calls(&[(0, 2), (2, 2)]);
        run.states(&[(0, 2), (2, 2)], Some(&[(0, 2), (2, 2)]), false);
        assert!(!run.redone());
        run.states(&[(0, 4)], Some(&[(0, 4)]), false);
        assert!(run.redone());
        run.calls(&[(0, 4)]);
        assert!(!run.redone());
    }
}

#[test]
fn a_slot_the_callee_may_take_keeps_its_caller() {
    let cases: [(&[(u64, int4)], Option<&[(u64, int4)]>, bool); 5] = [
        (&[(0, 2), (2, 2)], Some(&[(0, 2), (2, 2)]), false),
        // More than the caller passed is no surplus.
        (&[(0, 2), (2, 2), (8, 2)], Some(&[(0, 2), (2, 2), (8, 2)]), false),
        // The body still uses what arrives in the unnamed slot.
        (&[(0, 2)], Some(&[(0, 2), (2, 2)]), false),
        // Nothing says what the finished body uses.
        (&[(0, 2)], None, false),
        (&[(0, 2)], Some(&[(0, 2)]), true),
    ];
    for (i, (inputs, live, cut_short)) in cases.into_iter().enumerate() {
        let mut run = Run::new();
        run.calls(&[(0, 2), (2, 2)]);
        run.states(inputs, live, cut_short);
        assert!(!run.redone(), "case {i}");
    }
}

/// The parameter that starts at a slot names it, whatever its width.
#[test]
fn a_slot_is_named_by_the_parameter_that_starts_at_it() {
    for (passed, taken, redone) in [
        ((2, 2), (0, 4), true),  // a0h inside the long a0
        ((0, 2), (0, 4), false), // a0l where the long starts
        ((0, 4), (0, 2), false), // the long where a word is taken
        ((8, 4), (0, 4), true),  // a1 beside a0
    ] {
        let mut run = Run::new();
        run.calls(&[passed]);
        run.states(&[taken], Some(&[taken]), false);
        assert_eq!(run.redone(), redone, "{passed:?} {taken:?}");
    }
}

/// A caller that goes on passing the slot, or whose redo is dropped, is not
/// redone for the same list, nor for one that grew back.
#[test]
fn a_pair_is_redone_only_for_a_shorter_list() {
    let mut run = Run::new();
    let (one, two): (&[(u64, int4)], &[(u64, int4)]) = (&[(0, 2)], &[(0, 2), (2, 2)]);
    let all = [(0, 2), (2, 2), (8, 2)];
    run.calls(&all);
    run.states(two, Some(two), false);
    assert!(run.redone());
    let kept = passed(&run.arch, CALLER);
    restore(&mut run.arch, CALLER, kept);
    for _ in 0..3 {
        run.states(two, Some(two), false);
        assert!(!run.redone());
    }
    run.states(one, Some(one), false);
    assert!(run.redone());
    for list in [two, one, two] {
        run.states(list, Some(list), false);
        assert!(!run.redone());
    }
}
