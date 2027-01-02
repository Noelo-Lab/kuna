use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace, ConstantSpace};

use super::super::super::kuna_symstate::SymImage;
use super::*;

mod dispatch;

const SP: u64 = 0x20;
const INPUT: u64 = 0x38;
const STATE: u64 = 0x40;
const RESULT: u64 = 0x48;
const SECOND: u64 = 0x10;
const TEST: u64 = 0x200;
const LENGTH: u32 = 4;

struct Program {
    constants: Rc<AddrSpace>,
    registers: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    insns: BTreeMap<u64, Vec<RawOp>>,
    table: BTreeMap<u64, u8>,
    entries: BTreeSet<u64>,
}

impl Program {
    fn new() -> Self {
        let space = |name, size, index| {
            let kind = spacetype::IPTR_PROCESSOR;
            Rc::new(AddrSpace::new(kind, name, false, size, 1, index, 0, 0, 0))
        };
        Program {
            constants: Rc::new(ConstantSpace::new()),
            registers: space("register", 4, 2),
            ram: space("ram", 8, 3),
            insns: BTreeMap::new(),
            table: BTreeMap::new(),
            entries: BTreeSet::new(),
        }
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64, size: u32) -> VarnodeData {
        VarnodeData {
            space: Some(Rc::clone(space)),
            offset,
            size,
        }
    }

    fn reg(&self, offset: u64) -> VarnodeData {
        let size = if offset == TEST { 1 } else { 8 };
        Self::vn(&self.registers, offset, size)
    }

    fn num(&self, value: u64) -> VarnodeData {
        Self::vn(&self.constants, value, 8)
    }

    fn put(&mut self, at: u64, ops: Vec<RawOp>) {
        self.insns.insert(at, ops);
    }

    fn set(&mut self, at: u64, reg: u64, value: u64) {
        let ops = vec![op(CPUI_COPY, Some(self.reg(reg)), vec![self.num(value)])];
        self.put(at, ops);
    }

    fn change(&mut self, at: u64, opc: OpCode, reg: u64, by: VarnodeData) {
        let ops = vec![op(opc, Some(self.reg(reg)), vec![self.reg(reg), by])];
        self.put(at, ops);
    }

    fn goto(&mut self, at: u64, to: u64) {
        let ops = vec![op(CPUI_BRANCH, None, vec![Self::vn(&self.ram, to, 8)])];
        self.put(at, ops);
    }

    fn goto_if(&mut self, at: u64, opc: OpCode, reg: u64, value: u64, to: u64) {
        let ops = vec![
            op(
                opc,
                Some(self.reg(TEST)),
                vec![self.reg(reg), self.num(value)],
            ),
            op(
                CPUI_CBRANCH,
                None,
                vec![Self::vn(&self.ram, to, 8), self.reg(TEST)],
            ),
        ];
        self.put(at, ops);
    }

    fn compare_then_goto(&mut self, at: u64, opc: OpCode, reg: u64, value: u64, to: u64) {
        self.goto_if(at, opc, reg, value, to);
        let branch = self.insns.get_mut(&at).unwrap().split_off(1);
        self.put(at + LENGTH as u64, branch);
    }

    fn finish(&mut self, at: u64) {
        let ops = vec![op(CPUI_RETURN, None, vec![self.num(0)])];
        self.put(at, ops);
    }
}

fn op(opc: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> RawOp {
    RawOp { opc, out, ins }
}

impl SymImage for Program {
    fn read_bytes(&self, addr: u64, buf: &mut [u8]) -> bool {
        let bytes = buf.iter_mut().zip(addr..);
        bytes.fold(true, |all, (byte, at)| match self.table.get(&at) {
            Some(&held) => {
                *byte = held;
                all
            }
            None => false,
        })
    }
    fn is_writable(&self, _addr: u64) -> bool {
        false
    }
}

impl SymTarget for Program {
    fn lift(&self, addr: u64) -> Result<Rc<LiftedInsn>, String> {
        let ops = self.insns.get(&addr).cloned();
        let ops = ops.ok_or_else(|| format!("nothing at {addr:#x}"))?;
        Ok(Rc::new(LiftedInsn {
            addr,
            len: LENGTH,
            ops,
            asm: String::new(),
        }))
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
        self.insns.contains_key(&addr)
    }
    fn is_mapped(&self, addr: u64) -> bool {
        self.insns.contains_key(&addr) || self.table.contains_key(&addr)
    }
    fn userop_name(&self, _index: u64) -> Option<String> {
        None
    }
    fn is_function_entry(&self, addr: u64) -> bool {
        self.entries.contains(&addr)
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
        sp: SP,
        return_reg: 0,
        clobbers: Vec::new(),
        vector_clobbers: Vec::new(),
        x87_stack: Vec::new(),
        flag_regs: (TEST, TEST + 0x16),
        gprs: vec![0, SP],
        big_endian: false,
        df: None,
        stack_args: 0,
        call_home_words: 0,
        call_arg_words: 0,
        pc: None,
        fixed_flags: Vec::new(),
        callee_saved: vec![(SP, 8), (STATE, 8)],
        fixed_regs: Vec::new(),
        args: Vec::new(),
        vector_args: Vec::new(),
        vector_returns: Vec::new(),
        x87_args: Vec::new(),
    }
}

fn evaluate(opc: OpCode, _out: u32, _width: u32, inputs: &[u64]) -> Option<u64> {
    Some(match (opc, inputs) {
        (CPUI_COPY, [a]) => *a,
        (CPUI_INT_ADD, [a, b]) => a.wrapping_add(*b),
        (CPUI_INT_SUB, [a, b]) => a.wrapping_sub(*b),
        (CPUI_INT_MULT, [a, b]) => a.wrapping_mul(*b),
        (CPUI_INT_AND, [a, b]) => a & b,
        (CPUI_INT_EQUAL, [a, b]) => (a == b) as u64,
        (CPUI_INT_LESS, [a, b]) => (a < b) as u64,
        _ => return None,
    })
}

fn walk(program: &Program) -> Result<Graph, String> {
    walk_with(program, &abi())
}

fn walk_with(program: &Program, abi: &Abi) -> Result<Graph, String> {
    Walker::new(program, abi, &evaluate, scratch(program), 0x1000).run()
}

fn copies_of(graph: &Graph, at: u64) -> usize {
    graph.blocks.iter().filter(|b| b.at.0 == at).count()
}

fn tests_left(graph: &Graph) -> Vec<u64> {
    let branches = graph
        .blocks
        .iter()
        .filter(|b| matches!(b.exit, Exit::Branch { .. }));
    let mut at: Vec<u64> = branches.map(|b| b.at.0).collect();
    at.dedup();
    at
}

fn dispatcher(program: &mut Program, bodies: [u64; 3], end: u64) {
    program.goto_if(0x1010, CPUI_INT_EQUAL, STATE, 1, bodies[0]);
    program.goto_if(0x1014, CPUI_INT_EQUAL, STATE, 2, bodies[1]);
    program.goto_if(0x1018, CPUI_INT_EQUAL, STATE, 3, bodies[2]);
    program.goto(0x101c, end);
}

fn counting_loop() -> Program {
    let mut program = Program::new();
    program.set(0x1000, STATE, 1);
    program.goto(0x1004, 0x1010);
    dispatcher(&mut program, [0x1100, 0x1200, 0x1300], 0x1400);
    program.set(0x1100, RESULT, 0);
    program.set(0x1104, STATE, 2);
    program.goto(0x1108, 0x1010);
    program.goto_if(0x1200, CPUI_INT_EQUAL, INPUT, 0, 0x1210);
    program.set(0x1204, STATE, 3);
    program.goto(0x1208, 0x1010);
    program.set(0x1210, STATE, 4);
    program.goto(0x1214, 0x1010);
    let one = program.num(1);
    program.change(0x1300, CPUI_INT_ADD, RESULT, one.clone());
    program.change(0x1304, CPUI_INT_SUB, INPUT, one);
    program.set(0x1308, STATE, 2);
    program.goto(0x130c, 0x1010);
    program.finish(0x1400);
    program
}

#[test]
fn compare_chain_leaves_only_the_test_of_the_input() {
    let graph = walk(&counting_loop()).unwrap();
    assert_eq!(graph.states, 4);
    assert_eq!(tests_left(&graph), [0x1200]);
    assert_eq!((graph.undecided_tests, graph.open_jumps), (0, 0));
    assert_eq!(graph.rounds, Rounds::OnlyDispatch);
    assert_eq!(graph.refusal(), None);
}

#[test]
fn state_chosen_by_one_bit_becomes_a_branch() {
    let mut program = counting_loop();
    let one = program.num(1);
    let input = program.reg(INPUT);
    let state = program.reg(STATE);
    let pick = vec![
        op(CPUI_INT_AND, Some(state.clone()), vec![input, one]),
        op(
            CPUI_INT_ADD,
            Some(state.clone()),
            vec![state, program.num(3)],
        ),
    ];
    program.put(0x1200, pick);
    program.goto(0x1204, 0x1010);
    let graph = walk(&program).unwrap();
    assert_eq!(tests_left(&graph), [0x1200]);
    assert_eq!(graph.undecided_tests, 0);
}

#[test]
fn jump_table_is_read_for_every_state() {
    let mut program = counting_loop();
    for (row, body) in [0x1400u64, 0x1100, 0x1200, 0x1300, 0x1400]
        .into_iter()
        .enumerate()
    {
        let bytes = body.to_le_bytes();
        let at = 0x5000 + 8 * row as u64;
        program.table.extend((at..).zip(bytes));
    }
    let to = program.reg(RESULT + 8);
    let space = program.num(3);
    let jump = vec![
        op(
            CPUI_INT_MULT,
            Some(to.clone()),
            vec![program.reg(STATE), program.num(8)],
        ),
        op(
            CPUI_INT_ADD,
            Some(to.clone()),
            vec![to.clone(), program.num(0x5000)],
        ),
        op(CPUI_LOAD, Some(to.clone()), vec![space, to.clone()]),
        op(CPUI_BRANCHIND, None, vec![to]),
    ];
    program.put(0x1010, jump);
    let graph = walk(&program).unwrap();
    assert_eq!(tests_left(&graph), [0x1200]);
    assert_eq!(graph.open_jumps, 0);
}

#[test]
fn register_that_also_decides_other_tests_gives_way_to_the_state() {
    let loc = |at| Loc {
        place: Place::Register,
        at,
        size: 8,
    };
    let (state, shared) = (loc(STATE as i64), loc(RESULT as i64));
    let dispatched = |set_on_the_way: Vec<Loc>| {
        let tests = [(0x10, 0), (0x20, 0), (0x30, 0)];
        let other = (0x90, 0);
        let undecided = Undecided {
            sites: BTreeMap::from([
                (state, BTreeSet::from(tests)),
                (shared, tests.into_iter().chain([other]).collect()),
            ]),
            in_a_row: vec![
                (tests[0], tests[1], Vec::new()),
                (tests[1], tests[2], Vec::new()),
                (other, tests[0], set_on_the_way),
            ],
            ..Undecided::default()
        };
        undecided.dispatch(0, |_| true)
    };
    assert_eq!(dispatched(vec![state]), [state]);
    assert_eq!(dispatched(Vec::new()), [shared]);
}

#[test]
fn state_chosen_before_the_loop_is_compared_where_it_is_used() {
    let choice = RESULT + 8;
    let mut program = counting_loop();
    program.goto_if(0x1000, CPUI_INT_EQUAL, INPUT, 0, 0x1030);
    program.set(0x1004, choice, 3);
    program.goto(0x1008, 0x1038);
    program.set(0x1030, choice, 4);
    program.goto(0x1034, 0x1038);
    program.set(0x1038, STATE, 1);
    program.goto(0x103c, 0x1010);
    let chosen = vec![program.reg(choice)];
    program.put(
        0x1200,
        vec![op(CPUI_COPY, Some(program.reg(STATE)), chosen)],
    );
    program.goto(0x1204, 0x1010);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.refusal(), None);
    let compared = graph.blocks.iter().filter_map(|block| match &block.exit {
        Exit::Switch { on, cases, .. } => Some((block.at.0, on.offset, cases[0].0, cases.len())),
        _ => None,
    });
    assert_eq!(compared.collect::<Vec<_>>(), [(0x1200, STATE, 3, 1)]);
    assert_eq!(copies_of(&graph, 0x1100), 1);
}

#[test]
fn state_read_directly_from_memory_is_known_unless_the_loader_fills_it_in() {
    let mut program = counting_loop();
    program.table.extend((0x6000..).zip(2u64.to_le_bytes()));
    let slot = Program::vn(&program.ram, 0x6000, 8);
    program.put(
        0x1308,
        vec![op(CPUI_COPY, Some(program.reg(STATE)), vec![slot])],
    );
    assert_eq!(walk(&program).unwrap().refusal(), None);
    program.entries.insert(0x6000);
    assert!(walk(&program).unwrap().refusal().is_some());
}

fn inner_switch(bounds_check: bool) -> Program {
    let mut program = counting_loop();
    let (row, to) = (RESULT + 8, RESULT + 16);
    let low_bits = program.num(if bounds_check { u64::MAX } else { 3 });
    let pick = vec![program.reg(INPUT), low_bits];
    program.put(0x1300, vec![op(CPUI_INT_AND, Some(program.reg(row)), pick)]);
    if bounds_check {
        program.goto_if(0x1304, CPUI_INT_LESS, row, 4, 0x1310);
        program.goto(0x1308, 0x1390);
    } else {
        program.goto(0x1304, 0x1310);
    }
    let space = program.num(3);
    let jump = vec![
        op(
            CPUI_INT_MULT,
            Some(program.reg(to)),
            vec![program.reg(row), program.num(8)],
        ),
        op(
            CPUI_INT_ADD,
            Some(program.reg(to)),
            vec![program.reg(to), program.num(0x6000)],
        ),
        op(
            CPUI_LOAD,
            Some(program.reg(to)),
            vec![space, program.reg(to)],
        ),
        op(CPUI_BRANCHIND, None, vec![program.reg(to)]),
    ];
    program.put(0x1310, jump);
    for (row, body) in [0x1340u64, 0x1390, 0x1360, 0x1390].into_iter().enumerate() {
        let at = 0x6000 + 8 * row as u64;
        program.table.extend((at..).zip(body.to_le_bytes()));
    }
    for body in [0x1340, 0x1360, 0x1390] {
        let amount = program.num(body);
        program.change(body, CPUI_INT_ADD, RESULT, amount);
        program.set(body + 4, STATE, 2);
        program.goto(body + 8, 0x1010);
    }
    program
}

#[test]
fn switch_inside_a_state_becomes_a_choice_between_its_rows() {
    for bounds_check in [false, true] {
        let graph = walk(&inner_switch(bounds_check)).unwrap();
        assert_eq!(graph.refusal(), None);
        let mut switches = graph.blocks.iter().filter_map(|block| match &block.exit {
            Exit::Switch { cases, other, .. } => Some((cases, graph.blocks[*other].at.0)),
            _ => None,
        });
        let (cases, other) = switches.next_back().unwrap();
        let cases: Vec<(u64, u64)> = cases
            .iter()
            .map(|&(row, to)| (row, graph.blocks[to].at.0))
            .collect();
        assert_eq!((cases, other), (vec![(0, 0x1340), (2, 0x1360)], 0x1390));
        let kept = graph.blocks.iter().flat_map(|block| &block.ops);
        assert_eq!(
            kept.filter(|op| op.out.as_ref().is_some_and(|o| o.offset == 0x3000))
                .count(),
            1
        );
    }
}

fn rows_chosen(graph: &Graph) -> Vec<(u64, Vec<u64>)> {
    let switches = graph.blocks.iter().filter_map(|block| match &block.exit {
        Exit::Switch { on, cases, .. } => Some((on.offset, cases.iter().map(|c| c.0).collect())),
        _ => None,
    });
    switches.collect()
}

#[test]
fn switch_reached_along_two_checked_paths_has_the_rows_of_both() {
    let mut program = inner_switch(true);
    let (row, one) = (RESULT + 8, program.num(1));
    program.goto_if(0x1300, CPUI_INT_EQUAL, INPUT, 7, 0x1320);
    program.goto_if(0x1304, CPUI_INT_LESS, row, 3, 0x1310);
    program.change(0x1320, CPUI_INT_ADD, RESULT, one);
    program.goto_if(0x1324, CPUI_INT_LESS, row, 4, 0x1310);
    program.goto(0x1328, 0x1390);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.refusal(), None);
    assert_eq!(rows_chosen(&graph), [(0x3000, vec![0, 2])]);
}

#[test]
fn switch_on_a_copy_of_the_checked_value_is_bounded_by_the_check() {
    let mut program = inner_switch(true);
    let (row, checked) = (RESULT + 8, RESULT + 24);
    let copies = vec![
        op(CPUI_COPY, Some(program.reg(row)), vec![program.reg(INPUT)]),
        op(
            CPUI_COPY,
            Some(program.reg(checked)),
            vec![program.reg(INPUT)],
        ),
    ];
    program.put(0x1300, vec![op(CPUI_CALL, None, vec![program.num(0x7000)])]);
    program.goto_if(0x1304, CPUI_INT_LESS, checked, 4, 0x1310);
    program.put(0x1008, copies);
    program.goto(0x1004, 0x1008);
    program.goto(0x100c, 0x1010);
    let mut abi = abi();
    abi.callee_saved = [SP, STATE, RESULT, INPUT, row, checked]
        .map(|at| (at, 8))
        .to_vec();
    let graph = walk_with(&program, &abi).unwrap();
    assert_eq!(rows_chosen(&graph), [(0x3000, vec![0, 2])]);
}

#[test]
fn switch_whose_table_address_is_kept_in_the_frame_is_read() {
    let mut program = inner_switch(true);
    let (base, to, space) = (RESULT + 24, RESULT + 16, program.num(3));
    let slot = vec![space.clone(), program.reg(SP), program.num(0x6000)];
    program.put(0x1008, vec![op(CPUI_STORE, None, slot)]);
    program.goto(0x1004, 0x1008);
    program.goto(0x100c, 0x1010);
    let mut jump = program.insns[&0x1310].clone();
    jump[1].ins[1] = program.reg(base);
    let load = vec![space, program.reg(SP)];
    jump.insert(0, op(CPUI_LOAD, Some(program.reg(base)), load));
    assert_eq!(jump[2].out, Some(program.reg(to)));
    program.put(0x1310, jump);
    assert_eq!(
        rows_chosen(&walk(&program).unwrap()),
        [(0x3000, vec![0, 2])]
    );
}

#[test]
fn switch_without_a_bound_stays_an_open_jump() {
    let mut program = inner_switch(true);
    program.goto(0x1304, 0x1310);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.open_jumps, 1);
}

fn compare_before_each_jump(program: &mut Program) {
    let states = [
        (0x1010, 1, 0x1100),
        (0x1018, 2, 0x1200),
        (0x1020, 3, 0x1300),
    ];
    for (at, state, body) in states {
        program.compare_then_goto(at, CPUI_INT_EQUAL, STATE, state, body);
    }
    program.goto(0x1028, 0x1400);
}

#[test]
fn trying_both_results_of_a_comparison_does_not_make_the_state_known() {
    let mut program = counting_loop();
    compare_before_each_jump(&mut program);
    assert_eq!(walk(&program).unwrap().refusal(), None);
    let input = vec![program.reg(INPUT)];
    let unknown = vec![op(CPUI_COPY, Some(program.reg(STATE)), input)];
    program.put(0x1308, unknown);
    assert!(walk(&program).unwrap().refusal().is_some());
}

#[test]
fn state_overwritten_with_an_unknown_value_is_refused() {
    let mut program = counting_loop();
    let input = program.reg(INPUT);
    program.change(0x1308, CPUI_INT_ADD, STATE, input);
    assert!(walk(&program).unwrap().refusal().is_some());
}

fn pushing_call(program: &Program, to: u64, back: u64) -> Vec<RawOp> {
    let sp = program.reg(SP);
    vec![
        op(
            CPUI_INT_SUB,
            Some(sp.clone()),
            vec![sp.clone(), program.num(8)],
        ),
        op(
            CPUI_STORE,
            None,
            vec![program.num(3), sp, program.num(back)],
        ),
        op(CPUI_CALL, None, vec![Program::vn(&program.ram, to, 8)]),
    ]
}

fn popping_return(program: &Program, arguments: u64) -> Vec<RawOp> {
    let sp = program.reg(SP);
    let to = Program::vn(&program.registers, 0x900, 8);
    let top = vec![program.num(3), sp.clone()];
    let up = |by| {
        let ins = vec![sp.clone(), program.num(by)];
        op(CPUI_INT_ADD, Some(sp.clone()), ins)
    };
    vec![
        op(CPUI_LOAD, Some(to.clone()), top),
        up(8),
        up(arguments),
        op(CPUI_RETURN, None, vec![to]),
    ]
}

fn state_in_the_frame(call: Vec<RawOp>, address_given_to_the_callee: bool) -> Program {
    let mut program = counting_loop();
    let slot = |program: &Program| {
        let above = vec![program.reg(SP), program.num(0x10)];
        op(CPUI_INT_ADD, Some(program.reg(SECOND)), above)
    };
    let space = program.num(3);
    let load = vec![
        slot(&program),
        op(
            CPUI_LOAD,
            Some(program.reg(STATE)),
            vec![space.clone(), program.reg(SECOND)],
        ),
        op(CPUI_COPY, Some(program.reg(SECOND)), vec![program.num(0)]),
    ];
    program.put(0x100c, load);
    for (jump, state) in [
        (0x1000, 1),
        (0x1104, 2),
        (0x1204, 3),
        (0x1210, 4),
        (0x1308, 2),
    ] {
        let store = vec![
            slot(&program),
            op(
                CPUI_STORE,
                None,
                vec![space.clone(), program.reg(SECOND), program.num(state)],
            ),
        ];
        program.put(jump, store);
        program.goto(jump + 4, 0x100c);
    }
    let mut ops = call;
    if address_given_to_the_callee {
        ops.insert(0, slot(&program));
        program.goto(0x1308, 0x100c);
    }
    program.put(0x1300, ops);
    program
}

fn callee_with_a_branch(stores_through: u64) -> Program {
    let program = Program::new();
    let mut program = state_in_the_frame(pushing_call(&program, 0x9000, 0x1304), true);
    program.goto_if(0x9000, CPUI_INT_EQUAL, INPUT, 0, 0x9010);
    let below = vec![program.reg(SP), program.num(8u64.wrapping_neg())];
    let value = vec![program.num(3), program.reg(stores_through), program.num(7)];
    let store = vec![
        op(CPUI_INT_ADD, Some(program.reg(RESULT)), below),
        op(CPUI_STORE, None, value),
    ];
    program.put(0x9004, store);
    program.goto(0x9008, 0x9010);
    program.put(0x9010, popping_return(&program, 0));
    program
}

#[test]
fn callee_that_writes_only_its_own_frame_leaves_the_state_known() {
    let changed = |stores_through| {
        let program = callee_with_a_branch(stores_through);
        let graph = walk_with(&program, &abi_with_second_register()).unwrap();
        tests_left(&graph).contains(&0x1010)
    };
    assert!(!changed(RESULT));
    assert!(changed(SECOND));
}

fn abi_with_second_register() -> Abi {
    let mut abi = abi();
    abi.gprs = vec![0, SECOND, SP];
    abi
}

#[test]
fn callee_given_the_address_of_the_state_in_a_register_may_change_it() {
    let changed = |given| {
        let call = pushing_call(&Program::new(), 0x9000, 0x1304);
        let program = state_in_the_frame(call, given);
        let graph = walk_with(&program, &abi_with_second_register()).unwrap();
        tests_left(&graph).contains(&0x1010)
    };
    assert!(changed(true));
    assert!(!changed(false));
}

#[test]
fn simple_callee_that_sets_the_state_through_a_pointer_is_followed() {
    let call = pushing_call(&Program::new(), 0x9000, 0x1304);
    let mut program = state_in_the_frame(call, true);
    let set = |program: &Program, value: VarnodeData| {
        let ins = vec![program.num(3), program.reg(SECOND), value];
        vec![op(CPUI_STORE, None, ins)]
    };
    let ret = popping_return(&program, 0);
    program.put(0x9004, ret);
    let ops = set(&program, program.num(2));
    program.put(0x9000, ops);
    let graph = walk_with(&program, &abi_with_second_register()).unwrap();
    assert_eq!(tests_left(&graph), [0x1200]);
    assert_eq!(copies_of(&graph, 0x9000), 0);
    let ops = set(&program, program.reg(INPUT));
    program.put(0x9000, ops);
    let graph = walk_with(&program, &abi_with_second_register()).unwrap();
    assert!(graph.refusal().is_some());
}

#[test]
fn state_below_an_aligned_stack_pointer_is_followed() {
    let call = pushing_call(&Program::new(), 0x9000, 0x1304);
    let mut program = state_in_the_frame(call, false);
    program.goto(0x1308, 0x100c);
    let state_set_again = program.insns[&0x1104].clone();
    program.put(0x1304, state_set_again);
    let sp = program.reg(SP);
    let change = |opc, by| op(opc, Some(sp.clone()), vec![sp.clone(), by]);
    let mut first = vec![
        change(CPUI_INT_AND, program.num(!31)),
        change(CPUI_INT_SUB, program.num(0x40)),
    ];
    first.extend(program.insns[&0x1000].clone());
    program.put(0x1000, first);
    let graph = walk_with(&program, &abi_with_second_register()).unwrap();
    assert_eq!(graph.refusal(), None);
    assert!(!tests_left(&graph).contains(&0x1010));
}

#[test]
fn slots_on_the_two_sides_of_an_alignment_stay_apart() {
    let program = Program::new();
    let abi = abi();
    let walker = Walker::new(&program, &abi, &evaluate, scratch(&program), 0x1000);
    let mut facts = Facts::default();
    assert!(walker.slot(&facts, -0x40, 8).is_some());
    facts.aligned_below = Some(-0x20);
    assert!(walker.slot(&facts, -0x40, 8).is_none());
    assert!(walker.slot(&facts, -0x20, 8).is_some());
    assert!(walker.slot(&facts, ALIGNED_FRAME - 8, 8).is_some());
    assert!(walker.slot(&facts, ALIGNED_FRAME - 4, 8).is_none());
}

fn junk_behind_an_opaque_predicate(one: u64) -> Program {
    let mut program = counting_loop();
    let (before, product) = (RESULT + 8, RESULT + 16);
    let (x, one) = (program.reg(INPUT), program.num(one));
    let calculate = vec![
        op(
            CPUI_INT_SUB,
            Some(program.reg(before)),
            vec![x.clone(), one],
        ),
        op(
            CPUI_INT_MULT,
            Some(program.reg(product)),
            vec![program.reg(before), x.clone()],
        ),
        op(
            CPUI_INT_AND,
            Some(program.reg(product)),
            vec![program.reg(product), program.num(1)],
        ),
    ];
    program.put(0x1308, calculate);
    program.goto_if(0x130c, CPUI_INT_EQUAL, product, 0, 0x1320);
    program.put(
        0x1310,
        vec![op(CPUI_COPY, Some(program.reg(STATE)), vec![x])],
    );
    program.goto(0x1314, 0x1010);
    program.set(0x1320, STATE, 2);
    program.goto(0x1324, 0x1010);
    program
}

#[test]
fn junk_behind_a_product_that_is_always_even_is_not_followed() {
    let graph = walk(&junk_behind_an_opaque_predicate(1)).unwrap();
    assert_eq!(graph.refusal(), None);
    assert_eq!(copies_of(&graph, 0x1310), 0);
    assert_eq!(tests_left(&graph), [0x1200]);
    let graph = walk(&junk_behind_an_opaque_predicate(2)).unwrap();
    assert_eq!(copies_of(&graph, 0x1310), 1);
}

#[test]
fn bits_of_a_value_read_again_in_a_loop_are_not_those_of_the_last_round() {
    let mut program = Program::new();
    let (old, sum) = (RESULT, RESULT + 8);
    let copy = |program: &Program, to| {
        vec![op(
            CPUI_COPY,
            Some(program.reg(to)),
            vec![program.reg(INPUT)],
        )]
    };
    let first = copy(&program, old);
    program.put(0x1000, first);
    let space = program.num(3);
    let read = vec![op(
        CPUI_LOAD,
        Some(program.reg(INPUT)),
        vec![space, program.num(0x7000)],
    )];
    program.put(0x1004, read);
    let both = vec![program.reg(old), program.reg(INPUT)];
    program.put(0x1008, vec![op(CPUI_INT_XOR, Some(program.reg(sum)), both)]);
    program.goto_if(0x100c, CPUI_INT_EQUAL, sum, 0, 0x1100);
    let again = copy(&program, old);
    program.put(0x1010, again);
    program.goto(0x1014, 0x1004);
    program.finish(0x1100);
    let graph = walk(&program).unwrap();
    assert_eq!(tests_left(&graph), [0x100c]);
}

#[test]
fn callee_given_the_address_of_the_state_deep_in_a_structure_may_change_it() {
    let changed = |stored: u64| {
        let empty = Program::new();
        let stored = empty.reg(stored);
        let third = empty.reg(RESULT);
        let put_on_the_stack = [
            op(
                CPUI_INT_ADD,
                Some(third.clone()),
                vec![empty.reg(SP), empty.num(0x400)],
            ),
            op(CPUI_STORE, None, vec![empty.num(3), third.clone(), stored]),
            op(CPUI_COPY, Some(third), vec![empty.num(0)]),
            op(CPUI_COPY, Some(empty.reg(SECOND)), vec![empty.num(0)]),
        ];
        let mut call = put_on_the_stack.to_vec();
        call.extend(pushing_call(&empty, 0x9000, 0x1304));
        let program = state_in_the_frame(call, true);
        let graph = walk_with(&program, &abi_with_second_register()).unwrap();
        tests_left(&graph).contains(&0x1010)
    };
    assert!(changed(SECOND));
    assert!(!changed(INPUT));
}

#[test]
fn interrupt_that_pushes_nothing_leaves_the_stack_pointer_alone() {
    let mut call = pushing_call(&Program::new(), 0x9000, 0x1304);
    let mut program = state_in_the_frame(call.split_off(2), false);
    program.goto(0x1308, 0x100c);
    let graph = walk_with(&program, &abi_with_second_register()).unwrap();
    assert_eq!(tests_left(&graph), [0x1200]);
}

#[test]
fn system_call_changes_registers_it_does_not_name() {
    let mut program = counting_loop();
    let call = vec![op(CPUI_CALLOTHER, None, vec![program.num(0)])];
    program.put(0x1308, call);
    let mut abi = abi();
    abi.callee_saved.retain(|&(register, _)| register == SP);
    let graph = walk_with(&program, &abi).unwrap();
    assert!(graph.refusal().is_some());
}

#[test]
fn instruction_that_names_its_result_leaves_a_shared_frame_alone() {
    let changed = |names_its_result: bool| {
        let call = pushing_call(&Program::new(), 0x9000, 0x1304);
        let mut program = state_in_the_frame(call, true);
        let result = names_its_result.then(|| program.reg(RESULT));
        let state_set_again = program.insns[&0x1104].clone();
        program.put(0x1308, state_set_again);
        program.put(
            0x130c,
            vec![op(CPUI_CALLOTHER, result, vec![program.num(0)])],
        );
        program.goto(0x1310, 0x100c);
        let graph = walk_with(&program, &abi_with_second_register()).unwrap();
        tests_left(&graph).contains(&0x1010)
    };
    assert!(changed(false));
    assert!(!changed(true));
}

#[test]
fn callee_that_only_reads_its_return_address_sets_a_preserved_register() {
    let mut program = counting_loop();
    let call = pushing_call(&program, 0x9000, 0x1304);
    program.put(0x1300, call);
    let top = vec![program.num(3), program.reg(SP)];
    let read = vec![op(CPUI_LOAD, Some(program.reg(STATE)), top)];
    program.put(0x9000, read);
    program.put(0x9004, popping_return(&program, 0));
    program.goto_if(0x1304, CPUI_INT_EQUAL, STATE, 3, 0x1500);
    program.finish(0x1500);
    assert_eq!(copies_of(&walk(&program).unwrap(), 0x1500), 0);
    program.set(0x9000, RESULT, 0);
    assert_eq!(copies_of(&walk(&program).unwrap(), 0x1500), 1);
}

fn scratch(program: &Program) -> Scratch {
    Scratch {
        flag: Program::vn(&program.registers, 0x1000, 1),
        constants: Rc::clone(&program.constants),
        code: Rc::clone(&program.ram),
        second_return: program.reg(SECOND),
        undefined: Program::vn(&program.registers, 0x2000, 8),
        rows: Program::vn(&program.registers, 0x3000, 8),
    }
}

#[test]
fn bytes_a_return_removes_with_its_address_move_the_stack_pointer() {
    let after_a_return_that_removes = |arguments: u64| {
        let mut program = Program::new();
        let top = vec![program.num(3), program.reg(SP)];
        let read = vec![op(CPUI_LOAD, Some(program.reg(STATE)), top)];
        program.put(0x9000, read);
        program.put(0x9004, popping_return(&program, arguments));
        let abi = abi();
        let walker = Walker::new(&program, &abi, &evaluate, scratch(&program), 0x1000);
        let call = LiftedInsn {
            addr: 0x1000,
            len: LENGTH,
            ops: pushing_call(&program, 0x9000, 0x1004),
            asm: String::new(),
        };
        let mut facts = walker.entry_facts();
        facts.write(walker.stack_pointer(), Val::FrameAddress(-0x28));
        facts.write(walker.frame_loc(-0x28, 8).unwrap(), Val::Const(0x1004));
        assert!(walker.call(&mut facts, &call, 2) != Called::NeverReturns);
        let taken = walker.location(&program.reg(STATE)).unwrap();
        assert_eq!(facts.read(taken), Val::Const(0x1004));
        facts.read(walker.stack_pointer())
    };
    assert_eq!(after_a_return_that_removes(0), Val::FrameAddress(-0x20));
    assert_eq!(after_a_return_that_removes(8), Val::FrameAddress(-0x18));
}

#[test]
fn a_frame_address_wraps_around_at_the_width_of_a_pointer() {
    let program = Program::new();
    let abi = Abi {
        ptr_size: 4,
        ..abi()
    };
    let walker = Walker::new(&program, &abi, &evaluate, scratch(&program), 0x1000);
    let narrow = |offset| Program::vn(&program.registers, offset, 4);
    let moved = |opc, at: i64, by: u64| {
        let mut facts = Facts::default();
        facts.write(walker.stack_pointer(), Val::FrameAddress(at));
        let by = Program::vn(&program.constants, by, 4);
        let change = op(opc, Some(narrow(RESULT)), vec![narrow(SP), by]);
        walker.result(&facts, &change, (0x1000, 0))
    };
    let far = 0x7fff_fff0;
    assert_eq!(
        moved(CPUI_INT_ADD, far, far as u64),
        Val::FrameAddress(-0x20)
    );
    assert_eq!(
        moved(CPUI_INT_SUB, -far, 0x7fff_ffe0),
        Val::FrameAddress(0x30)
    );
    let call = LiftedInsn {
        addr: 0x1000,
        len: LENGTH,
        ops: pushing_call(&program, 0x9000, 0x1004),
        asm: String::new(),
    };
    let mut facts = Facts::default();
    facts.write(walker.stack_pointer(), Val::FrameAddress(0x7fff_fffc));
    assert!(walker.call(&mut facts, &call, 2) != Called::NeverReturns);
    assert_eq!(
        facts.read(walker.stack_pointer()),
        Val::FrameAddress(-0x8000_0000)
    );
}

#[test]
fn register_set_again_before_each_test_is_not_a_state() {
    let mut program = Program::new();
    let one = program.num(1);
    for fill in 0..4u64 {
        let base = 0x1000 + 0x10 * fill;
        program.set(base, STATE, 5 + fill);
        program.goto_if(base + 4, CPUI_INT_EQUAL, STATE, 0, base + 0x10);
        program.change(base + 8, CPUI_INT_SUB, STATE, one.clone());
        program.goto(base + 12, base + 4);
    }
    program.finish(0x1040);
    assert_eq!(walk(&program).unwrap().states, 0);
}

#[test]
fn counter_with_many_values_and_few_destinations_is_not_a_state() {
    let mut program = Program::new();
    program.set(0x1000, STATE, 0);
    program.goto_if(0x1004, CPUI_INT_EQUAL, STATE, 30, 0x1100);
    program.goto_if(0x1008, CPUI_INT_EQUAL, STATE, 7, 0x1010);
    program.goto_if(0x100c, CPUI_INT_EQUAL, STATE, 9, 0x1018);
    let two = program.num(2);
    program.change(0x1010, CPUI_INT_ADD, INPUT, two);
    program.goto(0x1014, 0x1018);
    let one = program.num(1);
    program.change(0x1018, CPUI_INT_ADD, STATE, one);
    program.goto(0x101c, 0x1004);
    program.finish(0x1100);
    assert_eq!(walk(&program).unwrap().states, 0);
}

#[test]
fn walk_ends_where_another_function_starts() {
    let mut program = counting_loop();
    program.entries.insert(0x1400);
    program.set(0x1400, RESULT, 0);
    program.finish(0x1404);
    let graph = walk(&program).unwrap();
    let last = graph.blocks.iter().find(|b| b.at.0 == 0x1400).unwrap();
    assert!(matches!(last.exit, Exit::Leave));
    assert_eq!(last.ops[0].opc, CPUI_BRANCH);
    assert_eq!(copies_of(&graph, 0x1404), 0);
}

#[test]
fn counter_in_the_register_of_the_state_does_not_unroll_the_loop() {
    let mut program = counting_loop();
    let one = program.num(1);
    program.set(0x1100, INPUT, 0);
    program.change(0x1304, CPUI_INT_ADD, INPUT, one);
    program.goto_if(0x1200, CPUI_INT_EQUAL, RESULT, 0, 0x1210);
    let choose = vec![
        op(
            CPUI_INT_AND,
            Some(program.reg(STATE)),
            vec![program.reg(INPUT), program.num(1)],
        ),
        op(
            CPUI_INT_ADD,
            Some(program.reg(STATE)),
            vec![program.reg(STATE), program.num(2)],
        ),
    ];
    program.put(0x1308, choose);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.undecided_tests, 0);
    assert!(copies_of(&graph, 0x1304) <= 4);
}

#[test]
fn counter_in_the_register_that_chooses_the_state_does_not_unroll_the_loop() {
    let (choice, inner) = (RESULT + 8, RESULT + 16);
    let mut program = counting_loop();
    program.set(0x1204, choice, 3);
    program.goto(0x1208, 0x1220);
    program.set(0x1210, choice, 4);
    program.goto(0x1214, 0x1220);
    let copy = |program: &Program, to, from| {
        let ops = vec![program.reg(from)];
        vec![op(CPUI_COPY, Some(program.reg(to)), ops)]
    };
    program.put(0x1220, copy(&program, STATE, choice));
    program.goto(0x1224, 0x1010);
    program.set(0x1300, inner, 0);
    program.goto(0x1304, 0x1320);
    program.put(0x1320, copy(&program, choice, inner));
    let one = program.num(1);
    program.change(0x1324, CPUI_INT_ADD, inner, one.clone());
    program.compare_then_goto(0x1328, CPUI_INT_LESS, inner, 5, 0x1320);
    program.change(0x1330, CPUI_INT_SUB, INPUT, one);
    program.set(0x1334, STATE, 2);
    program.goto(0x1338, 0x1010);
    compare_before_each_jump(&mut program);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.refusal(), None);
    assert_eq!(copies_of(&graph, 0x1324), 1);
}

#[test]
fn string_compared_character_by_character_is_not_a_dispatcher() {
    let mut program = Program::new();
    program.set(0x1000, STATE, 0x5000);
    for loops in 0..3u64 {
        let base = 0x1100 + 0x100 * loops;
        let next = base + 0x100;
        let space = program.num(3);
        let shown = program.reg(RESULT);
        let read = vec![op(CPUI_LOAD, Some(shown), vec![space, program.reg(STATE)])];
        program.put(base, read);
        program.goto_if(base + 4, CPUI_INT_EQUAL, INPUT, 7, next);
        program.goto_if(base + 8, CPUI_INT_EQUAL, RESULT, 0, next);
        let one = program.num(1);
        program.change(base + 12, CPUI_INT_ADD, STATE, one);
        program.goto(base + 16, base);
    }
    program.goto(0x1004, 0x1100);
    program.table.extend((0x5000..).zip(*b"system\0"));
    program.finish(0x1400);
    let graph = walk(&program).unwrap();
    assert_eq!(graph.states, 0);
}

#[test]
fn state_machine_reading_input_in_every_round_is_recognised() {
    let mut program = counting_loop();
    let space = program.num(3);
    let read = vec![op(
        CPUI_LOAD,
        Some(program.reg(RESULT + 8)),
        vec![space, program.reg(INPUT)],
    )];
    program.put(0x100c, read);
    for jump in [0x1004, 0x1108, 0x1208, 0x1214, 0x130c] {
        program.goto(jump, 0x100c);
    }
    let graph = walk(&program).unwrap();
    assert_eq!(graph.rounds, Rounds::WithWorkInEach);
}

fn returned_second_register(program: &Program) -> bool {
    let graph = walk(program).unwrap();
    let last = graph.blocks.iter().find(|b| b.at.0 == 0x1400).unwrap();
    last.ops.len() == 1
}

fn state_constant_in_the_second_register() -> Program {
    let mut program = counting_loop();
    program.set(0x1000, SECOND, 4);
    program.set(0x1004, STATE, 1);
    program.goto(0x1008, 0x1010);
    let compared = vec![op(
        CPUI_INT_EQUAL,
        Some(program.reg(TEST)),
        vec![program.reg(STATE), program.reg(SECOND)],
    )];
    program.put(0x101c, compared);
    program.goto(0x1020, 0x1400);
    program
}

#[test]
fn state_constant_left_in_the_second_return_register_is_not_returned() {
    let program = state_constant_in_the_second_register();
    assert!(!returned_second_register(&program));
}

#[test]
fn second_register_set_at_another_return_stays_returned_everywhere() {
    let mut program = state_constant_in_the_second_register();
    program.goto_if(0x1300, CPUI_INT_EQUAL, INPUT, 7, 0x1500);
    let input = vec![program.reg(INPUT)];
    let computed = vec![op(CPUI_COPY, Some(program.reg(SECOND)), input)];
    program.put(0x1500, computed);
    program.finish(0x1504);
    assert!(returned_second_register(&program));
}

#[test]
fn value_the_program_has_read_is_not_returned_beside_a_new_first_half() {
    let first = 0;
    let last = |change: &dyn Fn(&mut Program)| {
        let mut program = counting_loop();
        let input = program.reg(INPUT);
        let copy = op(CPUI_COPY, Some(program.reg(SECOND)), vec![input]);
        program.put(0x1100, vec![copy]);
        let second = program.reg(SECOND);
        program.change(0x1300, CPUI_INT_ADD, RESULT, second);
        let result = vec![program.reg(RESULT)];
        let result = op(CPUI_COPY, Some(program.reg(first)), result);
        program.put(0x1400, vec![result]);
        program.finish(0x1404);
        change(&mut program);
        let graph = walk(&program).unwrap();
        let end = graph.blocks.iter().find(|b| b.at.0 == 0x1404).unwrap();
        end.ops.len() == 1
    };
    assert!(!last(&|_| {}));
    assert!(last(&|program| {
        let one = program.num(1);
        program.change(0x1400, CPUI_INT_ADD, first, one);
    }));
    assert!(last(&|program| program.set(0x1300, RESULT, 1)));
}

#[test]
fn constant_only_the_caller_reads_stays_returned() {
    let mut program = counting_loop();
    program.set(0x1210, SECOND, 0);
    program.set(0x1214, STATE, 4);
    program.goto(0x1218, 0x1010);
    assert!(returned_second_register(&program));
}

fn dispatch_counting_every_pair(undecided: &Undecided) -> Vec<Loc> {
    let found: Vec<(&Loc, &BTreeSet<At>)> = undecided
        .sites
        .iter()
        .filter(|(&loc, sites)| {
            let pairs: BTreeSet<(At, At)> = undecided
                .in_a_row
                .iter()
                .filter(|(a, b, set)| {
                    let reset = set.iter().any(|s| s.overlaps(loc));
                    !reset && sites.contains(a) && sites.contains(b)
                })
                .map(|&(a, b, _)| (a, b))
                .collect();
            sites.len() >= FEWEST_TESTS && pairs.len() + 1 >= FEWEST_TESTS
        })
        .collect();
    let all: Vec<(&Loc, &BTreeSet<At>)> = found;
    let mut found = all.clone();
    for (&state, fewer) in &all {
        found.retain(|(_, sites)| {
            let extra: BTreeSet<At> = sites.difference(fewer).copied().collect();
            let mut back = Vec::new();
            for (a, b, set) in &undecided.in_a_row {
                if extra.contains(a) && fewer.contains(b) {
                    back.push(set.contains(&state));
                }
            }
            let apart = !back.is_empty() && !back.contains(&false);
            !(fewer.is_subset(sites) && 2 * fewer.len() >= sites.len() && apart)
        });
    }
    let follows_another = |sites: &BTreeSet<At>| {
        let mut larger = found.iter().filter(|(_, all)| all.len() > sites.len());
        larger.any(|(_, all)| !all.is_disjoint(sites))
    };
    let most = found.iter().map(|(_, sites)| sites.len()).max();
    let leading = found.iter().filter(|(_, sites)| !follows_another(sites));
    let large = leading.filter(|(_, sites)| SMALLEST_SHARE * sites.len() >= most.unwrap_or(0));
    large.map(|(&loc, _)| loc).collect()
}

#[test]
fn a_dispatcher_is_chosen_as_if_every_pair_were_counted() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let loc = |number: u64| Loc {
        place: Place::Register,
        at: 8 * number as i64,
        size: 8,
    };
    let mut chosen = 0;
    for _ in 0..2000 {
        let mut undecided = Undecided::default();
        for number in 0..3 {
            let sites = (0..below(6)).map(|_| (below(5), 0)).collect();
            undecided.sites.insert(loc(number), sites);
        }
        for _ in 0..below(8) {
            let (a, b) = ((below(5), 0), (below(5), 0));
            let set = (0..below(3) / 2).map(|_| loc(below(3))).collect();
            undecided.in_a_row.push((a, b, set));
        }
        let found = undecided.dispatch(0, |_| true);
        assert_eq!(found, dispatch_counting_every_pair(&undecided));
        chosen += found.len();
    }
    assert!(chosen > 100, "only {chosen} dispatchers were generated");
}

#[test]
fn a_run_of_stores_shares_the_slots_written_before() {
    let stores: u64 = 200;
    let mut program = Program::new();
    for number in 0..stores {
        let down = (8 * (number + 1)).wrapping_neg();
        let slot = vec![program.reg(SP), program.num(down)];
        let value = vec![program.num(3), program.reg(SECOND), program.num(number)];
        let ops = vec![
            op(CPUI_INT_ADD, Some(program.reg(SECOND)), slot),
            op(CPUI_STORE, None, value),
        ];
        program.put(0x1000 + LENGTH as u64 * number, ops);
    }
    program.finish(0x1000 + LENGTH as u64 * stores);
    let abi = abi();
    let mut walker = Walker::new(&program, &abi, &evaluate, scratch(&program), 0x1000);
    walker.explore().unwrap();
    let nodes = walker.nodes.len();
    assert_eq!(nodes as u64, stores + 1);
    let pages = || walker.nodes.iter().flat_map(|node| node.facts.pages());
    let seen_by_nodes: usize = pages().map(|(_, entries)| entries).sum();
    let kept: BTreeMap<usize, usize> = pages().collect();
    assert!(seen_by_nodes > 50 * nodes);
    assert!(kept.values().sum::<usize>() <= 20 * nodes);
}
