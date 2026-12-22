//! The scan over hand-built p-code, for a 32-bit machine whose call pushes its
//! return address. The fixture `retpoline_x86_64` runs it on decoded code.

use super::*;
use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};

struct Machine {
    constants: Rc<AddrSpace>,
    temporaries: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    registers: Rc<AddrSpace>,
}

/// The address after the call at 0x100.
const AFTER: u64 = 0x105;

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
        Op { code, out, ins }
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
        Self::op(OpCode::CPUI_CALL, None, vec![Self::at(&self.ram, 0x900)])
    }

    /// The first step of `callee`, entered by a call, that ends the scan.
    fn enter(&self, callee: Vec<Vec<Op>>) -> Step {
        let mut call = self.push(self.k(AFTER as i32));
        call.push(self.call());
        let mut state = State::entered_by(&call, &self.esp(), AFTER).expect("the call pushes its return address");
        callee.iter().flatten().map(|op| state.apply(op)).find(|step| *step != Step::On).unwrap_or(Step::On)
    }
}

#[test]
fn the_three_retpoline_bodies_leave() {
    let m = Machine::new();
    let stored = vec![vec![m.store(m.esp(), m.eax())], m.ret()];
    assert_eq!(m.enter(stored), Step::Left, "mov %eax,(%esp); ret");
    assert_eq!(m.enter(vec![vec![m.adjust(4)], m.ret()]), Step::Left, "lea 4(%esp),%esp; ret");
    assert_eq!(m.enter(vec![vec![m.adjust(4), m.jump(m.eax())]]), Step::Left, "add $4,%esp; jmp *%eax");
}

#[test]
fn a_target_read_from_memory_leaves_too() {
    let m = Machine::new();
    let read = vec![vec![m.load(m.eax(), m.ecx()), m.store(m.esp(), m.eax())], m.ret()];
    assert_eq!(m.enter(read), Step::Left, "mov (%ecx),%eax; mov %eax,(%esp); ret");
}

/// `addl $5,(%esp); ret` returns past the data that follows the call.
#[test]
fn a_changed_return_address_leaves() {
    let m = Machine::new();
    let sum = Machine::op(OpCode::CPUI_INT_ADD, Some(m.eax()), vec![m.eax(), m.k(5)]);
    let skip = vec![vec![m.load(m.eax(), m.esp()), sum, m.store(m.esp(), m.eax())], m.ret()];
    assert_eq!(m.enter(skip), Step::Left);
}

#[test]
fn an_ordinary_callee_comes_back() {
    let m = Machine::new();
    assert_eq!(m.enter(vec![m.ret()]), Step::Unseen, "ret");
    assert_eq!(m.enter(vec![vec![m.load(m.ecx(), m.esp())], m.ret()]), Step::Unseen, "a PC thunk");
    assert_eq!(m.enter(vec![vec![m.jump(m.eax())]]), Step::Unseen, "an import stub's jmp");
    let framed = vec![m.push(m.ecx()), vec![m.adjust(-16), m.store(m.esp(), m.eax()), m.call()]];
    assert_eq!(m.enter(framed), Step::Unseen, "a frame, then a call");
    let leaf = vec![m.push(m.ecx()), m.pop(m.ecx()), m.ret()];
    assert_eq!(m.enter(leaf), Step::Unseen, "push %ecx; pop %ecx; ret");
    let jump = vec![m.push(m.eax()), m.ret()];
    assert_eq!(m.enter(jump), Step::Unseen, "push %eax; ret, a jump that leaves the return address on top");
}

/// The return address may travel: what counts is where control goes with it.
#[test]
fn a_return_address_carried_in_a_register_comes_back() {
    let m = Machine::new();
    assert_eq!(m.enter(vec![m.pop(m.ecx()), vec![m.jump(m.ecx())]]), Step::Unseen, "pop %ecx; jmp *%ecx");
    let moved = vec![m.pop(m.ecx()), m.pop(m.eax()), m.push(m.ecx()), vec![m.jump(m.eax())]];
    assert_eq!(m.enter(moved), Step::Unseen, "a thunk that drops its argument");
}

/// A stack pointer the scan cannot follow ends it, and says nothing.
#[test]
fn an_unknown_stack_pointer_says_nothing() {
    let m = Machine::new();
    let switched = vec![vec![Machine::op(OpCode::CPUI_COPY, Some(m.esp()), vec![m.eax()])], m.ret()];
    assert_eq!(m.enter(switched), Step::Unseen);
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
