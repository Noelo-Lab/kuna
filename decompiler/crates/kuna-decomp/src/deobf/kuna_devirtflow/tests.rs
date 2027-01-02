//! The exploration's limits on a counting loop (`rax += 1; jmp self`): the
//! work budget, the memory bound and the wall-clock backstop each end it with
//! the header caveat naming that limit.

use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace, ConstantSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use super::super::kuna_devirtualize::caveats_of;
use super::super::kuna_symemu::RawOp;
use super::*;

const LOOP: u64 = 0x1000;

struct Counter {
    cst: Rc<AddrSpace>,
    reg: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
}

impl Counter {
    fn new() -> Self {
        let reg = AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, 0, 0, 0);
        let ram = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 3, 0, 0, 0);
        Counter { cst: Rc::new(ConstantSpace::new()), reg: Rc::new(reg), ram: Rc::new(ram) }
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size }
    }
}

impl SymImage for Counter {
    fn read_bytes(&self, _addr: u64, _buf: &mut [u8]) -> bool {
        false
    }
    fn is_writable(&self, _addr: u64) -> bool {
        false
    }
}

impl SymTarget for Counter {
    fn lift(&self, addr: u64) -> Result<Rc<LiftedInsn>, String> {
        if addr != LOOP {
            return Err(format!("nothing at {addr:#x}"));
        }
        let rax = Self::vn(&self.reg, 0, 8);
        let ops = vec![
            RawOp { opc: OpCode::CPUI_INT_ADD, out: Some(rax.clone()), ins: vec![rax, Self::vn(&self.cst, 1, 8)] },
            RawOp { opc: OpCode::CPUI_BRANCH, out: None, ins: vec![Self::vn(&self.ram, LOOP, 8)] },
        ];
        Ok(Rc::new(LiftedInsn { addr, len: 4, ops, asm: "ADD RAX,1; JMP".into() }))
    }
    fn ptr_size(&self) -> u8 {
        8
    }
    fn space_by_index(&self, _index: i32) -> Option<Rc<AddrSpace>> {
        None
    }
    fn is_foreign_code(&self, _addr: u64) -> bool {
        false
    }
    fn is_executable(&self, addr: u64) -> bool {
        addr == LOOP
    }
    fn is_mapped(&self, addr: u64) -> bool {
        addr == LOOP
    }
    fn userop_name(&self, _index: u64) -> Option<String> {
        None
    }
    fn is_function_entry(&self, _addr: u64) -> bool {
        false
    }
    fn callee_cleans(&self) -> bool {
        false
    }
    fn declared_pop(&self, _addr: u64) -> Option<u32> {
        None
    }
    fn bytecode_like(&self, _addr: u64) -> bool {
        false
    }
    fn noreturn_interrupt(&self, _vector: u64) -> bool {
        false
    }
}

fn abi() -> Abi {
    Abi {
        ptr_size: 8,
        sp: 0x20,
        return_reg: 0,
        clobbers: Vec::new(),
        flag_regs: (0x200, 0x216),
        gprs: vec![0, 0x20],
        big_endian: false,
        df: None,
        stack_args: 0,
        call_home_words: 0,
        call_arg_words: 0,
        pc: None,
        fixed_flags: Vec::new(),
        callee_saved: Vec::new(),
        fixed_regs: Vec::new(),
        args: Vec::new(),
        vector_clobbers: Vec::new(),
        x87_stack: Vec::new(),
        vector_args: Vec::new(),
        vector_returns: Vec::new(),
        x87_args: Vec::new(),
    }
}

/// Explore the loop with `limit` applied to the default configuration: the
/// statistics and the work done.
fn explore_counting(limit: impl FnOnce(&mut Config)) -> (Stats, u64) {
    let target = Counter::new();
    let mut config = Config { trace: None, ..Config::default() };
    limit(&mut config);
    let mut explorer = Explorer::new(&target, abi(), config, LOOP);
    explorer.probe = false;
    explorer.run();
    (explorer.stats, explorer.arena.work())
}

fn explore(limit: impl FnOnce(&mut Config)) -> Stats {
    explore_counting(limit).0
}

#[test]
fn unlimited_loop_reaches_its_fixpoint() {
    let stats = explore(|_| {});
    assert!(stats.converged);
    assert_eq!(stats.cut_short, None);
    assert_eq!(caveats_of(&stats), None);
}

#[test]
fn work_budget_ends_the_exploration_and_names_itself() {
    let stats = explore(|c| c.max_work = 1);
    assert_eq!(stats.cut_short, Some(Limit::Work));
    assert!(!stats.converged);
    let caveat = caveats_of(&stats).expect("a caveat");
    assert!(caveat.contains("exploration cut short by its work budget"), "{caveat}");
}

#[test]
fn memory_bound_ends_the_exploration_and_names_itself() {
    let stats = explore(|c| c.max_memory = 1);
    assert_eq!(stats.cut_short, Some(Limit::Memory));
    let caveat = caveats_of(&stats).expect("a caveat");
    assert!(caveat.contains("exploration cut short by its memory bound"), "{caveat}");
}

#[test]
fn wall_clock_backstop_ends_the_exploration_and_names_itself() {
    let stats = explore(|c| c.max_seconds = 0);
    assert_eq!(stats.cut_short, Some(Limit::Time));
    let caveat = caveats_of(&stats).expect("a caveat");
    assert!(caveat.contains("exploration cut short by its wall-clock limit"), "{caveat}");
}

struct Program {
    cst: Rc<AddrSpace>,
    reg: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    uniq: Rc<AddrSpace>,
    insns: BTreeMap<u64, Rc<LiftedInsn>>,
}

impl Program {
    fn new() -> Self {
        let reg = AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 2, 0, 0, 0);
        let ram = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 3, 0, 0, 0);
        let uniq = AddrSpace::new(spacetype::IPTR_INTERNAL, "unique", false, 4, 1, 4, 0, 0, 0);
        Program { cst: Rc::new(ConstantSpace::new()), reg: Rc::new(reg), ram: Rc::new(ram), uniq: Rc::new(uniq), insns: BTreeMap::new() }
    }

    fn reg(&self, offset: u64, size: u32) -> VarnodeData {
        Counter::vn(&self.reg, offset, size)
    }

    fn temp(&self, offset: u64, size: u32) -> VarnodeData {
        Counter::vn(&self.uniq, offset, size)
    }

    fn cst(&self, value: u64, size: u32) -> VarnodeData {
        Counter::vn(&self.cst, value, size)
    }

    fn ram_at(&self, offset: u64) -> VarnodeData {
        Counter::vn(&self.ram, offset, 8)
    }

    fn insn(&mut self, addr: u64, ops: Vec<RawOp>) {
        self.insns.insert(addr, Rc::new(LiftedInsn { addr, len: 4, ops, asm: String::new() }));
    }
}

impl SymImage for Program {
    fn read_bytes(&self, _addr: u64, _buf: &mut [u8]) -> bool {
        false
    }
    fn is_writable(&self, _addr: u64) -> bool {
        false
    }
}

impl SymTarget for Program {
    fn lift(&self, addr: u64) -> Result<Rc<LiftedInsn>, String> {
        self.insns.get(&addr).cloned().ok_or_else(|| format!("nothing at {addr:#x}"))
    }
    fn ptr_size(&self) -> u8 {
        8
    }
    fn space_by_index(&self, _index: i32) -> Option<Rc<AddrSpace>> {
        Some(Rc::clone(&self.ram))
    }
    fn is_foreign_code(&self, _addr: u64) -> bool {
        false
    }
    fn is_executable(&self, addr: u64) -> bool {
        self.insns.contains_key(&addr)
    }
    fn is_mapped(&self, addr: u64) -> bool {
        self.insns.contains_key(&addr)
    }
    fn userop_name(&self, _index: u64) -> Option<String> {
        None
    }
    fn is_function_entry(&self, _addr: u64) -> bool {
        false
    }
    fn callee_cleans(&self) -> bool {
        false
    }
    fn declared_pop(&self, _addr: u64) -> Option<u32> {
        None
    }
    fn bytecode_like(&self, _addr: u64) -> bool {
        false
    }
    fn noreturn_interrupt(&self, _vector: u64) -> bool {
        false
    }
}

fn op(opc: OpCode, out: VarnodeData, ins: Vec<VarnodeData>) -> RawOp {
    RawOp { opc, out: Some(out), ins }
}

const HALVES: u64 = 0x40;
const JOIN: u64 = 0x1040;
const CASES_AT: u64 = 0x1100;

enum Halves {
    UpperOnly(u64),
    Both { upper: u64, lower: u64 },
}

fn joining_program(arms: &[Halves]) -> Program {
    let mut p = Program::new();
    let to_join = RawOp { opc: OpCode::CPUI_BRANCH, out: None, ins: vec![p.ram_at(JOIN)] };
    for (i, arm) in arms.iter().enumerate() {
        let at = 0x1000 + 8 * i as u64;
        let taken = RawOp { opc: OpCode::CPUI_CBRANCH, out: None, ins: vec![p.ram_at(at + 8), p.reg(0x300 + i as u64, 1)] };
        p.insn(at, if i + 1 == arms.len() { Vec::new() } else { vec![taken] });
        let set = match *arm {
            Halves::UpperOnly(upper) => op(OpCode::CPUI_COPY, p.reg(HALVES + 4, 4), vec![p.cst(upper, 4)]),
            Halves::Both { upper, lower } => op(OpCode::CPUI_COPY, p.reg(HALVES, 8), vec![p.cst(upper << 32 | lower, 8)]),
        };
        p.insn(at + 4, vec![set, to_join.clone()]);
    }
    let address = p.temp(0x100, 8);
    let jump = vec![
        op(OpCode::CPUI_INT_ZEXT, address.clone(), vec![p.reg(HALVES + 4, 4)]),
        op(OpCode::CPUI_INT_MULT, address.clone(), vec![address.clone(), p.cst(4, 8)]),
        op(OpCode::CPUI_INT_ADD, address.clone(), vec![address.clone(), p.cst(CASES_AT, 8)]),
        RawOp { opc: OpCode::CPUI_BRANCHIND, out: None, ins: vec![address] },
    ];
    p.insn(JOIN, jump);
    for case in 0..8 {
        p.insn(CASES_AT + 4 * case, vec![RawOp { opc: OpCode::CPUI_BRANCH, out: None, ins: vec![p.ram_at(CASES_AT + 4 * case)] }]);
    }
    p
}

fn explored(p: &Program) -> (Explorer<'_>, FlatCfg) {
    let mut explorer = Explorer::new(p, abi(), Config { trace: None, ..Config::default() }, 0x1000);
    explorer.probe = false;
    let cfg = explorer.run();
    assert!(explorer.stats.converged);
    (explorer, cfg)
}

fn cases_reached_through_the_upper_half(arms: &[Halves]) -> Vec<u64> {
    let p = joining_program(arms);
    let (explorer, cfg) = explored(&p);
    assert_eq!(caveats_of(&explorer.stats), None);
    let reached: BTreeSet<u64> = cfg.nodes.iter().map(|n| n.key.addr).filter(|&addr| addr >= CASES_AT).collect();
    reached.into_iter().map(|addr| (addr - CASES_AT) / 4).collect()
}

#[test]
fn a_narrow_difference_is_not_a_value_of_the_whole_register() {
    let p = joining_program(&[Halves::UpperOnly(1), Halves::UpperOnly(3), Halves::Both { upper: 2, lower: 7 }]);
    let (explorer, _) = explored(&p);
    let whole = SymLoc { loc: Loc::Reg { off: HALVES }, size: 8 };
    let recorded: Vec<u128> = explorer.to_symbolize.values().filter_map(|locs| locs.get(&whole)).flatten().copied().collect();
    assert!(!recorded.is_empty() && recorded.iter().all(|value| value >> 32 != 0), "{recorded:x?}");
}

#[test]
fn a_jump_on_half_a_register_takes_the_case_of_a_path_that_set_all_of_it() {
    let arms = [Halves::UpperOnly(1), Halves::Both { upper: 2, lower: 7 }, Halves::UpperOnly(3)];
    assert_eq!(cases_reached_through_the_upper_half(&arms), [1, 2, 3]);
}

#[test]
fn nearby_locations_give_the_same_covers_and_overlaps_in_order() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut below = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let mut place = || {
        let size = [1, 4, 8, 16, u8::MAX][below(5) as usize];
        let at = below(600);
        let loc = match below(6) {
            0 => Loc::Reg { off: at },
            1 => Loc::Reg { off: u64::MAX - at },
            2 => Loc::Mem { base: None, off: at.into() },
            3 => Loc::Mem { base: Some(0), off: i128::from(at) - 300 },
            4 => Loc::Mem { base: Some(1), off: at.into() },
            _ => Loc::Mem { base: Some(1), off: i128::MIN + i128::from(at) },
        };
        SymLoc { loc, size }
    };
    let mut found = 0;
    for _ in 0..20 {
        let recorded: BTreeMap<SymLoc, ()> = (0..200).map(|_| (place(), ())).collect();
        for _ in 0..100 {
            let at = place();
            for holds in [covers, overlap] {
                let all: Vec<_> = recorded.keys().filter(|l| holds(l, &at)).collect();
                assert_eq!(near(&recorded, &at).filter(|l| holds(l, &at)).collect::<Vec<_>>(), all, "{at:?}");
                found += all.len();
            }
        }
    }
    assert!(found > 1000);
}

#[test]
fn work_budget_cuts_at_the_same_point_every_run() {
    let (full, work) = explore_counting(|_| {});
    assert!(full.rounds > 1 && work > 1);
    let (a, wa) = explore_counting(|c| c.max_work = work / 2);
    let (b, wb) = explore_counting(|c| c.max_work = work / 2);
    assert_eq!(a.cut_short, Some(Limit::Work));
    assert_eq!((a.rounds, a.nodes, a.insns, a.halts, wa), (b.rounds, b.nodes, b.insns, b.halts, wb));
}
