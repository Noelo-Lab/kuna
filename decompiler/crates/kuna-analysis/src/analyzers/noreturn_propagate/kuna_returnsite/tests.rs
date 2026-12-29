//! The scan over hand-built p-code, for a 32-bit machine whose call pushes its
//! return address. The fixture `retpoline_x86_64` runs it on decoded code.

use super::super::tests::rinsn;
use super::*;
use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};

struct Machine {
    constants: Rc<AddrSpace>,
    temporaries: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    registers: Rc<AddrSpace>,
}

/// The call, five bytes long, the address after it, and its callee.
const SITE: u64 = 0x100;
const AFTER: u64 = 0x105;
const CALLEE: u64 = 0x900;
/// A place in the callee a branch goes to, and one outside it.
const ASIDE: u64 = 0x980;
const ELSEWHERE: u64 = 0x2000;

impl Machine {
    fn new() -> Self {
        let space = |name, index| {
            Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                name,
                false,
                4,
                1,
                index,
                addrspace_flags::hasphysical,
                1,
                1,
            ))
        };
        Machine {
            constants: Rc::new(ConstantSpace::new()),
            temporaries: Rc::new(UniqueSpace::new(1, 0, false)),
            ram: space("ram", 2),
            registers: space("register", 3),
        }
    }

    fn at(space: &Rc<AddrSpace>, offset: u64) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size: 4 }
    }

    fn esp(&self) -> VarnodeData {
        Self::at(&self.registers, 0x10)
    }

    fn eax(&self) -> VarnodeData {
        Self::at(&self.registers, 0x20)
    }

    fn ecx(&self) -> VarnodeData {
        Self::at(&self.registers, 0x24)
    }

    fn k(&self, value: i32) -> VarnodeData {
        Self::at(&self.constants, u64::from(value as u32))
    }

    fn op(code: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> Op {
        Op { opcode: code, out, ins }
    }

    fn load(&self, out: VarnodeData, from: VarnodeData) -> Op {
        Self::op(OpCode::CPUI_LOAD, Some(out), vec![self.k(2), from])
    }

    fn store(&self, to: VarnodeData, value: VarnodeData) -> Op {
        Self::op(OpCode::CPUI_STORE, None, vec![self.k(2), to, value])
    }

    /// `ESP = ESP + by`.
    fn adjust(&self, by: i32) -> Op {
        Self::op(OpCode::CPUI_INT_ADD, Some(self.esp()), vec![self.esp(), self.k(by)])
    }

    fn push(&self, value: VarnodeData) -> Vec<Op> {
        vec![self.adjust(-4), self.store(self.esp(), value)]
    }

    fn pop(&self, out: VarnodeData) -> Vec<Op> {
        vec![self.load(out, self.esp()), self.adjust(4)]
    }

    fn ret(&self) -> Vec<Op> {
        let eip = Self::at(&self.temporaries, 0x80);
        let mut ops = self.pop(eip.clone());
        ops.push(Self::op(OpCode::CPUI_RETURN, None, vec![eip]));
        ops
    }

    fn jump(&self, through: VarnodeData) -> Op {
        Self::op(OpCode::CPUI_BRANCHIND, None, vec![through])
    }

    fn call(&self) -> Op {
        Self::op(OpCode::CPUI_CALL, None, vec![Self::at(&self.ram, CALLEE)])
    }

    fn call_through(&self, pointer: VarnodeData) -> Op {
        Self::op(OpCode::CPUI_CALLIND, None, vec![pointer])
    }

    fn goto(&self, to: u64) -> Op {
        Self::op(OpCode::CPUI_BRANCH, None, vec![Self::at(&self.ram, to)])
    }

    /// A branch to `to` on a flag nothing in the callee wrote.
    fn branch(&self, to: u64) -> Op {
        let flag = VarnodeData { size: 1, ..Self::at(&self.registers, 0x200) };
        Self::op(OpCode::CPUI_CBRANCH, None, vec![Self::at(&self.ram, to), flag])
    }

    /// `out = a code b`.
    fn binary(code: OpCode, out: VarnodeData, a: VarnodeData, b: VarnodeData) -> Op {
        Self::op(code, Some(out), vec![a, b])
    }

    /// `code $by,(%esp)`: a sum written back over the return address.
    fn rewrite(&self, code: OpCode, by: i32) -> Vec<Op> {
        let word = Self::at(&self.temporaries, 0x100);
        vec![
            self.load(word.clone(), self.esp()),
            Self::binary(code, word.clone(), word.clone(), self.k(by)),
            self.store(self.esp(), word),
        ]
    }

    /// The call instruction at `site`, five bytes long.
    fn site(&self, site: u64, transfer: Op) -> (u64, (u32, Vec<Op>)) {
        let mut call = self.push(self.k((site + 5) as i32));
        call.push(transfer);
        (site, (5, call))
    }

    /// The scan over the direct call at [`SITE`] and the code at each address in
    /// `code`, whose instructions are one byte long.
    fn engine(&self, code: Vec<(u64, Vec<Vec<Op>>)>) -> Engine<'static> {
        let mut insns = BTreeMap::from([self.site(SITE, self.call())]);
        for (start, body) in code {
            insns.extend((start..).zip(body).map(|(at, ops)| (at, (1, ops))));
        }
        Engine { source: Source::Listed(insns), sp: self.esp() }
    }

    /// Does the callee whose first instructions are `callee` leave?
    fn leaves(&self, callee: Vec<Vec<Op>>) -> bool {
        self.leaves_with(callee, vec![])
    }

    /// [`Machine::leaves`], with `aside` at [`ASIDE`].
    fn leaves_with(&self, callee: Vec<Vec<Op>>, aside: Vec<Vec<Op>>) -> bool {
        self.engine(vec![(CALLEE, callee), (ASIDE, aside)]).leaves(SITE, CALLEE)
    }
}

#[test]
fn the_three_retpoline_bodies_leave() {
    let m = Machine::new();
    let stored = vec![vec![m.store(m.esp(), m.eax())], m.ret()];
    assert!(m.leaves(stored), "mov %eax,(%esp); ret");
    assert!(m.leaves(vec![vec![m.adjust(4)], m.ret()]), "lea 4(%esp),%esp; ret");
    assert!(m.leaves(vec![vec![m.adjust(4), m.jump(m.eax())]]), "add $4,%esp; jmp *%eax");
}

#[test]
fn a_target_read_from_memory_leaves_too() {
    let m = Machine::new();
    let read = vec![vec![m.load(m.eax(), m.ecx()), m.store(m.esp(), m.eax())], m.ret()];
    assert!(m.leaves(read), "mov (%ecx),%eax; mov %eax,(%esp); ret");
}

/// `addl $5,(%esp); ret` returns past the data that follows the call.
#[test]
fn a_changed_return_address_leaves() {
    let m = Machine::new();
    assert!(m.leaves(vec![m.rewrite(OpCode::CPUI_INT_ADD, 5), m.ret()]), "addl $5,(%esp); ret");
    // It is still held in %eax here, but the return itself goes to the changed one.
    let sum = Machine::binary(OpCode::CPUI_INT_ADD, m.eax(), m.eax(), m.k(5));
    let skip = vec![vec![m.load(m.eax(), m.esp()), sum, m.store(m.esp(), m.eax())], m.ret()];
    assert!(m.leaves(skip));
}

/// A write over the return address says nothing by itself: the word may hold the
/// same value afterwards.
#[test]
fn a_write_that_may_keep_the_return_address_comes_back() {
    let m = Machine::new();
    for (code, by) in [(OpCode::CPUI_INT_OR, 0), (OpCode::CPUI_INT_ADD, 0), (OpCode::CPUI_INT_AND, -1)] {
        assert!(!m.leaves(vec![m.rewrite(code, by), m.ret()]), "{code:?} {by} over the word");
    }
    let there_and_back = vec![m.rewrite(OpCode::CPUI_INT_XOR, 0x55), m.rewrite(OpCode::CPUI_INT_XOR, 0x55), m.ret()];
    assert!(!m.leaves(there_and_back), "xorl $0x55,(%esp) twice");
    let copied = vec![vec![m.load(m.ecx(), m.esp()), m.store(m.esp(), m.ecx())], m.ret()];
    assert!(!m.leaves(copied), "mov (%esp),%ecx; mov %ecx,(%esp); ret");
    let byte = VarnodeData { size: 1, ..m.eax() };
    assert!(!m.leaves(vec![vec![m.store(m.esp(), byte)], m.ret()]), "movb %al,(%esp); ret");
    let unnamed = Machine::op(OpCode::CPUI_CALLOTHER, Some(m.eax()), vec![m.k(7)]);
    assert!(!m.leaves(vec![vec![unnamed, m.store(m.esp(), m.eax())], m.ret()]), "a value nothing names");
    let shifted = Machine::binary(OpCode::CPUI_INT_LEFT, m.ecx(), m.ecx(), m.k(0));
    let rotated = vec![vec![m.load(m.ecx(), m.esp()), shifted, m.store(m.esp(), m.ecx())], m.ret()];
    assert!(!m.leaves(rotated), "a sum the scan does not work out");
}

#[test]
fn an_ordinary_callee_comes_back() {
    let m = Machine::new();
    assert!(!m.leaves(vec![m.ret()]), "ret");
    assert!(!m.leaves(vec![vec![m.load(m.ecx(), m.esp())], m.ret()]), "a PC thunk");
    assert!(!m.leaves(vec![vec![m.jump(m.eax())]]), "an import stub's jmp");
    let framed = vec![m.push(m.ecx()), vec![m.adjust(-16), m.store(m.esp(), m.eax()), m.call()]];
    assert!(!m.leaves(framed), "a frame, then a call");
    let leaf = vec![m.push(m.ecx()), m.pop(m.ecx()), m.ret()];
    assert!(!m.leaves(leaf), "push %ecx; pop %ecx; ret");
    let jump = vec![m.push(m.eax()), m.ret()];
    assert!(!m.leaves(jump), "push %eax; ret, a jump that leaves the return address on top");
}

/// The return address may travel: what counts is where control goes with it.
#[test]
fn a_return_address_carried_in_a_register_comes_back() {
    let m = Machine::new();
    assert!(!m.leaves(vec![m.pop(m.ecx()), vec![m.jump(m.ecx())]]), "pop %ecx; jmp *%ecx");
    let moved = vec![m.pop(m.ecx()), m.pop(m.eax()), m.push(m.ecx()), vec![m.jump(m.eax())]];
    assert!(!m.leaves(moved), "a thunk that drops its argument");
}

/// A jump that names the instruction after the call goes back there, whatever
/// became of the pushed word.
#[test]
fn a_jump_to_the_instruction_after_the_call_comes_back() {
    let m = Machine::new();
    let after = || m.k(AFTER as i32);
    assert!(!m.leaves(vec![vec![m.adjust(4), m.goto(AFTER)]]), "add $4,%esp; jmp after");
    assert!(!m.leaves(vec![vec![m.adjust(4), m.jump(after())]]), "add $4,%esp; jmp *$after");
    assert!(!m.leaves(vec![vec![m.adjust(4)], m.push(after()), m.ret()]), "add $4,%esp; push $after; ret");
    let either = vec![vec![m.adjust(4), m.branch(ASIDE)], vec![m.goto(AFTER)]];
    assert!(!m.leaves_with(either, vec![vec![m.goto(AFTER)]]), "both ways of a branch jump there");
    let onward = vec![vec![m.adjust(4), m.goto(ASIDE)]];
    assert!(!m.leaves_with(onward, vec![vec![m.goto(AFTER)]]), "a jump to a jump there");
}

/// While a register holds the return address, code after a branch can jump through it.
#[test]
fn a_branch_with_the_return_address_in_a_register_comes_back() {
    let m = Machine::new();
    let popped = || vec![m.pop(m.ecx()), vec![m.branch(ASIDE)], vec![m.jump(m.ecx())]];
    assert!(!m.leaves_with(popped(), vec![vec![m.jump(m.ecx())]]), "pop %ecx; jne 1f; jmp *%ecx; 1: jmp *%ecx");
    let jumped = vec![m.pop(m.ecx()), vec![m.goto(ASIDE)]];
    assert!(!m.leaves_with(jumped, vec![vec![m.jump(m.ecx())]]), "pop %ecx; jmp 1f; 1: jmp *%ecx");
    let handed_on = vec![m.pop(m.ecx()), vec![m.jump(m.eax())]];
    assert!(!m.leaves(handed_on), "pop %ecx; jmp *%eax, whose target can jump through %ecx");
    let kept = vec![m.pop(m.ecx()), vec![m.adjust(-4), m.store(m.esp(), m.ecx()), m.call()]];
    assert!(!m.leaves(kept), "pop %ecx; push %ecx; call");
}

/// With the address nowhere, a branch leads away unless one of its paths names it.
#[test]
fn a_branch_with_the_return_address_gone_is_followed() {
    let m = Machine::new();
    let onward = vec![vec![m.adjust(4), m.goto(ASIDE)]];
    assert!(m.leaves_with(onward, vec![m.ret()]), "add $4,%esp; jmp 1f; 1: ret");
    let one_way = vec![vec![m.adjust(4), m.branch(ASIDE)], vec![m.goto(AFTER)]];
    assert!(m.leaves_with(one_way, vec![m.ret()]), "one way of the branch returns elsewhere");
    let moved = vec![vec![m.adjust(4)], vec![m.branch(CALLEE + 2), m.load(m.eax(), m.ecx())], vec![m.jump(m.eax())]];
    assert!(m.leaves(moved), "add $4,%esp; cmove (%ecx),%eax; jmp *%eax");
    let away = vec![vec![m.adjust(4), m.goto(ELSEWHERE)]];
    assert!(!m.leaves(away), "code the scan cannot read says nothing");
    let mut long = vec![vec![m.adjust(4)]];
    long.resize_with(MAX_INSNS + 4, || vec![m.load(m.eax(), m.ecx())]);
    assert!(m.leaves(long), "a long callee that dropped the address");
    let long = std::iter::repeat_with(|| vec![m.load(m.eax(), m.ecx())]).take(MAX_INSNS + 4).collect();
    assert!(!m.leaves(long), "a long callee that has not");
}

/// The pushed address is the call's own, and one site's call can push it where
/// another's does not, so no site decides for the next in either order.
#[test]
fn each_call_site_has_its_own_verdict() {
    let m = Machine::new();
    let direct = |site| rinsn(site, Some(site + 5), vec![CALLEE], true, false, false, false, false, true);
    let through = |site| rinsn(site, Some(site + 5), vec![CALLEE], true, false, false, true, true, true);
    let (indirect, linked) = (0x200, 0x300);
    let returns = |callee: Vec<Vec<Op>>| {
        let mut engine = m.engine(vec![(CALLEE, callee)]);
        let Source::Listed(insns) = &mut engine.source else { unreachable!() };
        insns.extend([m.site(indirect, m.call_through(m.eax()))]);
        insns.insert(linked, (5, vec![m.call()]));
        ReturnSites { engine: Some(engine), verdicts: RefCell::default(), unread: Unread::none() }
    };
    let thunk = || vec![vec![m.store(m.esp(), m.ecx())], m.ret()];
    let sites = [(SITE, direct(SITE), true), (indirect, through(indirect), true), (linked, direct(linked), false)];
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let returns = returns(thunk());
        for at in order {
            let (site, insn, leaves) = &sites[at];
            assert_eq!(returns.leaves(*site, insn), *leaves, "the call at {site:#x} in order {order:?}");
        }
    }
    // The instruction after one call is somewhere else to another.
    for order in [[SITE, indirect], [indirect, SITE]] {
        let returns = returns(vec![vec![m.adjust(4), m.goto(AFTER)], m.ret()]);
        let mut engine_code = returns.engine.unwrap();
        let Source::Listed(insns) = &mut engine_code.source else { unreachable!() };
        insns.insert(AFTER, (1, m.ret()));
        let returns = ReturnSites { engine: Some(engine_code), verdicts: RefCell::default(), unread: Unread::none() };
        for site in order {
            assert_eq!(returns.leaves(site, &direct(site)), site == indirect, "{site:#x} in order {order:x?}");
        }
    }
}

/// A stack pointer the scan cannot follow ends it, and says nothing.
#[test]
fn an_unknown_stack_pointer_says_nothing() {
    let m = Machine::new();
    let switched = vec![vec![Machine::op(OpCode::CPUI_COPY, Some(m.esp()), vec![m.eax()])], m.ret()];
    assert!(!m.leaves(switched));
}

/// A call that leaves its return address in a register is not looked at.
#[test]
fn a_link_register_call_is_not_followed() {
    let m = Machine::new();
    let linked = [Machine::op(OpCode::CPUI_COPY, Some(m.ecx()), vec![m.k(AFTER as i32)]), m.call()];
    assert!(State::entered_by(&linked, &m.esp(), AFTER).is_none());
    // Nor is one that pushes something else on top.
    let mut other = m.push(m.k(0x200));
    other.push(m.call());
    assert!(State::entered_by(&other, &m.esp(), AFTER).is_none());
}
