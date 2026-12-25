use kuna_base::space::{ConstantSpace, OtherSpace, UniqueSpace};

use super::*;

fn to<const N: usize>(known: [u64; N], proven: bool) -> Targets {
    Targets { known: BTreeSet::from(known), proven }
}

type Op = (OpCode, Option<VarnodeData>, Vec<VarnodeData>);

const EAX: u64 = 0;
const ECX: u64 = 4;
const ESP: u64 = 0x10;
const EBP: u64 = 0x14;
const EIP: u64 = 0x284;

/// The p-code SLEIGH gives the instructions a `finally` block is made of.
struct Fx {
    constant: Rc<AddrSpace>,
    register: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    unique: Rc<AddrSpace>,
}

impl Fx {
    fn new() -> Fx {
        Fx {
            constant: Rc::new(ConstantSpace::new()),
            register: Rc::new(OtherSpace::new(1)),
            ram: Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 3, 0, 0, 0)),
            unique: Rc::new(UniqueSpace::new(2, 0, false)),
        }
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size: 4 }
    }

    fn reg(&self, at: u64) -> VarnodeData {
        Fx::vn(&self.register, at)
    }

    fn con(&self, value: u64) -> VarnodeData {
        Fx::vn(&self.constant, value)
    }

    fn push(&self, value: VarnodeData) -> Vec<Op> {
        let saved = Fx::vn(&self.unique, 0x100);
        vec![
            (OpCode::CPUI_COPY, Some(saved.clone()), vec![value]),
            (OpCode::CPUI_INT_SUB, Some(self.reg(ESP)), vec![self.reg(ESP), self.con(4)]),
            (OpCode::CPUI_STORE, None, vec![self.con(3), self.reg(ESP), saved]),
        ]
    }

    fn pop(&self, to: u64) -> Vec<Op> {
        let loaded = Fx::vn(&self.unique, 0x200);
        vec![
            (OpCode::CPUI_LOAD, Some(loaded.clone()), vec![self.con(3), self.reg(ESP)]),
            (OpCode::CPUI_INT_ADD, Some(self.reg(ESP)), vec![self.reg(ESP), self.con(4)]),
            (OpCode::CPUI_COPY, Some(self.reg(to)), vec![loaded]),
        ]
    }

    fn ret(&self) -> Vec<Op> {
        let mut ops = self.pop(EIP);
        ops.push((OpCode::CPUI_RETURN, None, vec![self.reg(EIP)]));
        ops
    }

    fn jump(&self, by: u64) -> Vec<Op> {
        vec![(OpCode::CPUI_BRANCHIND, None, vec![self.reg(by)])]
    }

    fn call(&self, target: u64) -> Vec<Op> {
        let mut ops = self.push(self.con(0x1005));
        ops.push((OpCode::CPUI_CALL, None, vec![Fx::vn(&self.ram, target)]));
        ops
    }

    /// Run instructions in a row, each call popping its return address and `callee` bytes.
    fn run(&self, insns: &[Vec<Op>], callee: i64) -> Step {
        let mut last = Step::default();
        for ops in insns {
            last = step(ops, &self.reg(ESP), last.state);
            if last.call.is_some() {
                last.state.return_from_call(Some(4 + callee));
            }
        }
        last
    }
}

fn goes_to(step: &Step) -> Option<Vec<u64>> {
    step.leaves.as_ref()?.1.as_ref().map(|to| to.any.iter().copied().collect())
}

#[test]
fn both_exits_of_a_finally_block_take_the_pushed_address() {
    let f = Fx::new();
    let push = f.push(f.con(0x4010));
    let newer = f.run(&[push.clone(), f.call(0x2000), f.pop(EAX), f.jump(EAX)], 0);
    assert_eq!(goes_to(&newer), Some(vec![0x4010]));
    let older = f.run(&[push, f.call(0x2000), f.ret()], 0);
    assert_eq!(goes_to(&older), Some(vec![0x4010]));
    assert!(older.state.slots.is_empty());
}

#[test]
fn a_callee_that_pops_its_arguments_leaves_the_slot_below_them() {
    let f = Fx::new();
    let insns = [f.push(f.con(0x4010)), f.push(f.reg(ECX)), f.call(0x2000), f.ret()];
    assert_eq!(goes_to(&f.run(&insns, 4)), Some(vec![0x4010]));
    // One that pops nothing leaves the argument on top, and a callback's address its callee popped is gone.
    assert_eq!(goes_to(&f.run(&insns, 0)), None);
    assert_eq!(goes_to(&f.run(&[f.push(f.con(0x4010)), f.call(0x2000), f.ret()], 4)), None);
}

#[test]
fn paths_that_meet_keep_every_constant_and_forget_what_one_does_not_know() {
    let f = Fx::new();
    let pushed = |value: VarnodeData| f.run(&[f.push(value)], 0).state;
    let met = pushed(f.con(0x4010)).meet(&pushed(f.con(0x4020)));
    assert_eq!(goes_to(&step(&f.ret(), &f.reg(ESP), met)), Some(vec![0x4010, 0x4020]));
    let met = pushed(f.con(0x4010)).meet(&pushed(f.reg(ECX)));
    assert_eq!(goes_to(&step(&f.ret(), &f.reg(ESP), met)), None);
}

#[test]
fn an_overwritten_slot_and_a_loaded_stack_pointer_forget_the_constant() {
    let f = Fx::new();
    let push = f.push(f.con(0x4010));
    let store = vec![(OpCode::CPUI_STORE, None, vec![f.con(3), f.reg(ESP), f.reg(ECX)])];
    assert_eq!(goes_to(&f.run(&[push.clone(), store, f.ret()], 0)), None);
    let load = f.copy(ESP, EBP);
    assert_eq!(goes_to(&f.run(&[push, load, f.ret()], 0)), None);
}

#[test]
fn a_constant_no_push_put_on_the_stack_is_not_followed() {
    let f = Fx::new();
    let load = vec![(OpCode::CPUI_COPY, Some(f.reg(EAX)), vec![f.con(0x4010)])];
    let jump = f.run(&[load, f.jump(EAX)], 0);
    assert_eq!(goes_to(&jump), None);
    assert!(!jump.falls_through);
}

/// A function whose instructions are one byte long each, and whose cleanup at 0x9000 pops nothing.
struct Listed {
    esp: VarnodeData,
    code: BTreeMap<u64, kuna_calleepurge::Decoded>,
    entry: Option<u64>,
}

impl Listed {
    /// Runs of instructions, each from its address on.
    fn new(f: &Fx, runs: Vec<(u64, Vec<Vec<Op>>)>) -> Listed {
        let placed = runs.into_iter().flat_map(|(at, insns)| (at..).zip(insns));
        Listed { esp: f.reg(ESP), code: placed.map(|(at, ops)| (at, Rc::new((ops, 1)))).collect(), entry: None }
    }

    fn proven(&self, cases: &Cases) -> PushedJumps {
        walk_function(self, 0x1000, cases, &mut { BUDGET }).0
    }
}

impl Code for Listed {
    fn esp(&self) -> &VarnodeData {
        &self.esp
    }
    fn decode(&self, at: u64) -> Option<kuna_calleepurge::Decoded> {
        self.code.get(&at).cloned()
    }
    fn callee_pop(&self, target: u64) -> Option<i64> {
        (target == 0x9000).then_some(4)
    }
    fn is_no_return(&self, _: u64) -> bool {
        false
    }
    fn is_entry(&self, at: u64) -> bool {
        self.entry == Some(at)
    }
}

impl Fx {
    fn go(&self, target: u64) -> Vec<Op> {
        vec![(OpCode::CPUI_BRANCH, None, vec![Fx::vn(&self.ram, target)])]
    }

    fn go_if(&self, target: u64) -> Vec<Op> {
        vec![(OpCode::CPUI_CBRANCH, None, vec![Fx::vn(&self.ram, target), self.reg(0x206)])]
    }

    fn copy(&self, to: u64, from: u64) -> Vec<Op> {
        vec![(OpCode::CPUI_COPY, Some(self.reg(to)), vec![self.reg(from)])]
    }

    /// A finally block at `at` left by `ret`, whose cleanup calls `cleanup`, with its handler and the code after it.
    fn block(&self, at: u64, cleanup: u64) -> (u64, Vec<Vec<Op>>) {
        let handler = [self.go(0x9000), self.go(at + 1)];
        let left = [self.push(self.con(at + 5)), self.call(cleanup), self.ret()];
        (at, left.into_iter().chain(handler).chain([self.ret()]).collect())
    }
}

#[test]
fn a_finally_block_is_followed_past_its_ret() {
    let f = Fx::new();
    let known = Listed::new(&f, vec![f.block(0x1000, 0x9000), (0x9000, vec![f.ret()])]);
    assert_eq!(known.proven(&Cases::new()), PushedJumps::from([(0x1002, to([0x1005], true))]));
}

#[test]
fn a_lost_inner_ret_leaves_the_outer_one_unproven() {
    let f = Fx::new();
    let early = vec![f.go_if(0x1010), f.push(f.con(0x1100)), f.go(0x1040)];
    let outer = vec![f.call(0x9000), f.ret()];
    let runs = vec![(0x1000, early), f.block(0x1010, 0x8000), (0x1040, outer), (0x1100, vec![f.ret()])];
    let known = PushedJumps::from([(0x1012, to([0x1015], false)), (0x1041, to([0x1100], false))]);
    assert_eq!(Listed::new(&f, runs).proven(&Cases::new()), known);
}

#[test]
fn a_ret_in_a_switch_case_is_seen_through_the_table() {
    let f = Fx::new();
    let code = Listed::new(&f, vec![(0x1000, vec![f.jump(EAX)]), f.block(0x1100, 0x9000), (0x9000, vec![f.ret()])]);
    assert_eq!(code.proven(&Cases::new()), PushedJumps::new());
    let cases = Cases::from([(0x1000, BTreeSet::from([0x1100]))]);
    assert_eq!(code.proven(&cases), PushedJumps::from([(0x1102, to([0x1105], false))]));
}

/// One path brings the address, the other something unknown: nothing says that the jump goes there, and a return may be
/// a normal one that a message's address, pushed for a call that does not come back, seems to reach.
#[test]
fn an_address_only_one_path_brings_is_not_known() {
    let f = Fx::new();
    for (order, last) in [(false, vec![f.pop(EAX), f.jump(EAX)]), (true, vec![f.pop(EAX), f.jump(EAX)]), (false, vec![f.ret()])] {
        let (one, other) = (vec![f.push(f.con(0x1100)), f.go(0x1040)], vec![f.push(f.reg(ECX)), f.go(0x1040)]);
        let (one, other) = if order { (other, one) } else { (one, other) };
        let runs = vec![(0x1000, vec![f.go_if(0x1010)]), (0x1001, one), (0x1010, other), (0x1040, last), (0x1100, vec![f.ret()])];
        assert_eq!(Listed::new(&f, runs).proven(&Cases::new()), PushedJumps::new());
    }
}

#[test]
fn an_integer_pushed_on_one_path_leaves_a_ret_a_return() {
    let f = Fx::new();
    let insns = vec![f.go_if(0x1003), f.push(f.con(1)), f.call(0x9000), f.ret()];
    assert_eq!(Listed::new(&f, vec![(0x1000, insns)]).proven(&Cases::new()), PushedJumps::new());
}

#[test]
fn a_path_that_runs_into_another_function_ends_there() {
    let f = Fx::new();
    let insns = vec![f.push(f.con(0x5000)), f.call(0x9000), f.ret()];
    let mut code = Listed::new(&f, vec![(0x1000, insns), (0x5000, vec![f.ret()])]);
    code.entry = Some(0x1002);
    assert_eq!(code.proven(&Cases::new()), PushedJumps::new());
}

#[test]
fn a_copied_or_pushed_stack_address_forgets_the_slots_from_there_up() {
    let f = Fx::new();
    let push = f.push(f.con(0x4010));
    assert_eq!(goes_to(&f.run(&[push.clone(), f.copy(EAX, ESP), f.ret()], 0)), None);
    let frame = [push.clone(), f.push(f.reg(EBP)), f.copy(EBP, ESP), f.pop(EBP), f.ret()];
    assert_eq!(goes_to(&f.run(&frame, 0)), None);
    assert_eq!(goes_to(&f.run(&[push.clone(), f.push(f.reg(ESP)), f.pop(EAX), f.ret()], 0)), None);
    // A pointer to what lies above the slot does not reach it.
    let above = vec![(OpCode::CPUI_INT_ADD, Some(f.reg(EAX)), vec![f.reg(ESP), f.con(4)])];
    assert_eq!(goes_to(&f.run(&[push, above, f.ret()], 0)), Some(vec![0x4010]));
}

/// `mov ebp, esp; push A; je 1f; mov [ebp-4], B; 1: pop eax; jmp eax`, with `before` ahead of the push.
fn rewritten(f: &Fx, before: Vec<Vec<Op>>) -> PushedJumps {
    let slot = Fx::vn(&f.unique, 0x300);
    let store = vec![
        (OpCode::CPUI_INT_ADD, Some(slot.clone()), vec![f.reg(EBP), f.con(0xffff_fffc)]),
        (OpCode::CPUI_STORE, None, vec![f.con(3), slot, f.con(0x1200)]),
    ];
    let mut insns = vec![f.copy(EBP, ESP)];
    insns.extend(before);
    let after = 0x1000 + insns.len() as u64;
    insns.extend([f.push(f.con(0x1100)), f.go_if(after + 3), store, f.pop(EAX), f.jump(EAX)]);
    let ret = |at| (at, vec![f.ret()]);
    let mut found = Listed::new(f, vec![(0x1000, insns), ret(0x1100), ret(0x1200)]).proven(&Cases::new());
    PushedJumps::from([(0, found.remove(&(after + 4)).unwrap_or_default())])
}

#[test]
fn a_slot_stored_to_off_the_frame_register_takes_the_new_value() {
    let f = Fx::new();
    let targets = |known: &[u64], proven| {
        PushedJumps::from([(0, Targets { known: known.iter().copied().collect(), proven })])
    };
    assert_eq!(rewritten(&f, vec![]), targets(&[0x1100, 0x1200], true));
    // A callee that pops an argument leaves the register's distance from the slot known.
    assert_eq!(rewritten(&f, vec![f.push(f.reg(ECX)), f.call(0x9000), f.pop(ECX)]), targets(&[0x1100, 0x1200], true));
    // One that may have popped anything does not, so the store may or may not have gone there.
    assert_eq!(rewritten(&f, vec![f.call(0x8000)]), targets(&[0x1100], false));
}

#[test]
fn a_jump_to_another_function_ends_the_walk() {
    let f = Fx::new();
    let insns = vec![f.push(f.con(0x1100)), f.call(0x9000), f.go(0x5000)];
    let mut code = Listed::new(&f, vec![(0x1000, insns), (0x1100, vec![f.ret()]), (0x5000, vec![f.ret()])]);
    assert_eq!(code.proven(&Cases::new()), PushedJumps::from([(0x5000, to([0x1100], true))]));
    assert_eq!(jumps_to(&code, 0x1000, 0x1100, &mut { BUDGET }), [0x5000]);
    code.entry = Some(0x5000);
    assert_eq!(code.proven(&Cases::new()), PushedJumps::new());
    assert!(jumps_to(&code, 0x1000, 0x1100, &mut { BUDGET }).is_empty());
}

#[test]
fn a_ret_the_walk_never_read_is_known_by_its_handler() {
    let f = Fx::new();
    let code = Listed::new(&f, vec![f.block(0x1010, 0x9000), (0x1020, vec![f.ret(), f.go(0x9000), f.go(0x1011)])]);
    assert_eq!(after_block(&code, 0x1000, 0x1012), Some(0x1015));
    // The cleanup as a function of its own returns there, and at 0x1020 no push fits the handler.
    assert_eq!((after_block(&code, 0x1011, 0x1012), after_block(&code, 0x1000, 0x1020)), (None, None));
}

#[test]
fn the_jump_before_a_handler_leaves_for_the_address_after_it() {
    let f = Fx::new();
    let sized = |after: u64, exit: Vec<Op>| {
        let insns = [(f.push(f.con(0x1012)), 5), (f.call(0x8000), 5), (exit, 1), (f.go(0x9000), 5), (f.go(0x1005), 2)];
        let mut code = Listed::new(&f, vec![(after, vec![f.ret()])]);
        let mut at = 0x1000;
        for (ops, length) in insns {
            code.code.insert(at, Rc::new((ops, length)));
            at += length;
        }
        code
    };
    assert_eq!(exit_before(&sized(0x1012, f.ret()), 0x1012), Some((0x100a, 0x1005)));
    assert_eq!(exit_before(&sized(0x1012, f.jump(EAX)), 0x1012), Some((0x100a, 0x1005)));
    // Code that goes on into the handler, and an address that is not the one after it.
    assert_eq!(exit_before(&sized(0x1012, f.pop(EAX)), 0x1012), None);
    assert_eq!(exit_before(&sized(0x1012, f.ret()), 0x1010), None);
}

#[test]
fn a_stack_address_stored_anywhere_forgets_the_slots_from_there_up() {
    let f = Fx::new();
    let push = f.push(f.con(0x4010));
    let through_register = vec![(OpCode::CPUI_STORE, None, vec![f.con(3), f.reg(ECX), f.reg(ESP)])];
    let global = vec![(OpCode::CPUI_COPY, Some(Fx::vn(&f.ram, 0x5000)), vec![f.reg(ESP)])];
    for store in [through_register, global] {
        assert_eq!(goes_to(&f.run(&[push.clone(), store, f.ret()], 0)), None);
    }
}

#[test]
fn the_cases_of_a_switch_share_one_state_and_are_charged() {
    let f = Fx::new();
    let code = Listed::new(&f, vec![(0x1000, vec![f.push(f.con(1)), f.jump(EAX)]), (0x2000, vec![f.ret(); 1000])]);
    let cases = Cases::from([(0x1001, (0x2000..0x23e8).collect())]);
    let mut budget = BUDGET;
    let walk = Walk::run(&code, 0x1000, Some(&cases), &mut budget);
    // A case is queued for 1 and visited for 2, its slot's share included.
    assert!(BUDGET - budget > 3000);
    assert!(Rc::ptr_eq(&walk.seen[&0x2000], &walk.seen[&0x2001]));
}

#[test]
fn the_walks_of_one_flow_share_a_budget() {
    let f = Fx::new();
    let long = Listed::new(&f, vec![(0x1000, vec![f.push(f.con(0x4010)); 8192])]);
    let mut budget = FLOW_BUDGET;
    let mut walks = 0;
    while budget > 0 && walks < 100 {
        within(&mut budget, |own| walk_function(&long, 0x1000, &Cases::new(), own));
        walks += 1;
    }
    assert_eq!(walks, FLOW_BUDGET / BUDGET);
    // With nothing left a walk reads nothing.
    let short = Listed::new(&f, vec![f.block(0x1000, 0x9000), (0x9000, vec![f.ret()])]);
    assert!(within(&mut budget, |own| walk_function(&short, 0x1000, &Cases::new(), own)).0.is_empty());
}

#[test]
fn a_push_takes_no_more_than_its_share_and_a_callee_is_charged() {
    let f = Fx::new();
    let pushes = vec![f.push(f.con(0x4010)); 8192];
    let long = Listed::new(&f, vec![(0x1000, pushes)]);
    let mut budget = 4 * BUDGET;
    assert!(jumps_to(&long, 0x1000, 0x4010, &mut budget).is_empty());
    assert_eq!(budget, 3 * BUDGET);
    let called = Listed::new(&f, vec![(0x1000, vec![f.push(f.con(0x4010)), f.call(0x9000)])]);
    jumps_to(&called, 0x1000, 0x4010, &mut budget);
    assert!(budget < 3 * BUDGET - CALLEE);
}
