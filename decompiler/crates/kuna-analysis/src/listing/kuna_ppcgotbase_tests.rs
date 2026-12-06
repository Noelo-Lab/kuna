use super::*;

fn vn(space: &Rc<AddrSpace>, offset: u64, size: u32) -> VarnodeData {
    VarnodeData { space: Some(Rc::clone(space)), offset, size }
}

fn op(opcode: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> FullOp {
    FullOp { opcode, out, ins }
}

const ENTRY: u64 = 0x10000;
const MAPPED: [(u64, u64); 2] = [(0x10000, 0x10100), (0x30000, 0x30100)];
/// r14 to r31.
const PRESERVED: [(u64, u64); 1] = [(0x38, 0x80)];
const LR: u64 = 0x1020;
const SP: u64 = 1;
const R30: u64 = 30;
const READ: XrefKind = XrefKind::Read;

/// At 0xfff0, the word Clang stores ahead of a function: the distance from
/// the idiom's fall-through (0x10004) to the base 0x38000. At 0xfff4, a word
/// that is itself a mapped address.
static POOL: [u8; 8] = [0x00, 0x02, 0x7f, 0xfc, 0x00, 0x03, 0x00, 0x10];

/// A GOT at 0x30000 whose second word is the `blrl` before `_GLOBAL_OFFSET_TABLE_`.
static GOT: [u8; 16] = [0, 0, 0, 0, 0x4e, 0x80, 0x00, 0x21, 0, 0, 0, 0, 0, 0, 0, 0];

struct Isa {
    c: Rc<AddrSpace>,
    r: Rc<AddrSpace>,
    u: Rc<AddrSpace>,
    ram: Rc<AddrSpace>,
    pool: PoolImage<'static>,
    got: GotImage<'static>,
}

impl Isa {
    fn new() -> Self {
        Isa {
            c: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT)),
            r: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
            u: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL)),
            ram: Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
            pool: PoolImage::from_ranges(vec![(0xfff0, 0xfff8, &POOL[..])], 4, false).unwrap(),
            got: GotImage::of(0x30000, &GOT[..], false),
        }
    }
    fn machine(&self) -> Machine<'_> {
        Machine { register: Rc::clone(&self.r), data_index: Some(2), preserved: &PRESERVED, pool: &self.pool, got: Some(&self.got), mapped: &MAPPED, extents: vec![(0x10000, 0x10100)] }
    }
    fn k(&self, v: u64) -> VarnodeData {
        vn(&self.c, v, 4)
    }
    fn reg(&self, n: u64) -> VarnodeData {
        vn(&self.r, if n == LR { LR } else { n * 4 }, 4)
    }
    fn t(&self) -> VarnodeData {
        vn(&self.u, 0x19c00, 4)
    }
    /// `bcl 20,31,$+4` at `at`.
    fn idiom(&self, at: u64) -> Vec<FullOp> {
        vec![
            op(OpCode::CPUI_COPY, Some(self.reg(LR)), vec![self.k(at + 4)]),
            op(OpCode::CPUI_BRANCH, None, vec![vn(&self.ram, at + 4, 4)]),
        ]
    }
    fn mflr(&self, d: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_COPY, Some(self.reg(d)), vec![self.reg(LR)])]
    }
    /// `or d,s,s`, as the lift states it.
    fn mr(&self, d: u64, s: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_INT_OR, Some(self.reg(d)), vec![self.reg(s), self.reg(s)])]
    }
    fn or(&self, d: u64, a: u64, b: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_INT_OR, Some(self.reg(d)), vec![self.reg(a), self.reg(b)])]
    }
    fn trap(&self) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_CALLOTHER, None, vec![self.k(0x4c), self.k(0x1f), self.reg(0), self.reg(0)])]
    }
    fn addis(&self, d: u64, s: u64, imm: u64) -> Vec<FullOp> {
        vec![
            op(OpCode::CPUI_INT_LEFT, Some(vn(&self.u, 0x21400, 4)), vec![self.k(imm), self.k(16)]),
            op(OpCode::CPUI_INT_ADD, Some(self.reg(d)), vec![self.reg(s), vn(&self.u, 0x21400, 4)]),
        ]
    }
    fn addi(&self, d: u64, s: u64, imm: u32) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_INT_ADD, Some(self.reg(d)), vec![self.reg(s), self.k(u64::from(imm))])]
    }
    fn add(&self, d: u64, a: u64, b: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_INT_ADD, Some(self.reg(d)), vec![self.reg(a), self.reg(b)])]
    }
    fn lwz(&self, d: u64, s: u64, disp: i32) -> Vec<FullOp> {
        vec![
            op(OpCode::CPUI_INT_ADD, Some(self.t()), vec![self.reg(s), self.k(u64::from(disp as u32))]),
            op(OpCode::CPUI_LOAD, Some(self.reg(d)), vec![self.k(2), self.t()]),
        ]
    }
    fn stw(&self, v: u64, s: u64, disp: i32) -> Vec<FullOp> {
        vec![
            op(OpCode::CPUI_INT_ADD, Some(self.t()), vec![self.reg(s), self.k(u64::from(disp as u32))]),
            op(OpCode::CPUI_STORE, None, vec![self.k(2), self.t(), self.reg(v)]),
        ]
    }
    fn bl(&self) -> Vec<FullOp> {
        self.bl_to(0x10080)
    }
    fn bl_to(&self, to: u64) -> Vec<FullOp> {
        vec![
            op(OpCode::CPUI_COPY, Some(self.reg(LR)), vec![self.k(0)]),
            op(OpCode::CPUI_CALL, None, vec![vn(&self.ram, to, 4)]),
        ]
    }
    fn beq(&self, to: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_CBRANCH, None, vec![vn(&self.ram, to, 4), self.reg(3)])]
    }
    fn b(&self, to: u64) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_BRANCH, None, vec![vn(&self.ram, to, 4)])]
    }
    fn blr(&self) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_RETURN, None, vec![self.reg(LR)])]
    }
    fn bctr(&self) -> Vec<FullOp> {
        vec![op(OpCode::CPUI_BRANCHIND, None, vec![self.reg(9)])]
    }
    /// GCC's prologue: the base 0x38000 in `reg`, complete at 0x10010.
    fn gcc(&self, reg: u64) -> Vec<Vec<FullOp>> {
        vec![self.stw(R30, SP, 8), self.idiom(ENTRY + 4), self.mflr(reg), self.addis(reg, reg, 2), self.addi(reg, reg, 0x7ff8)]
    }
}

/// Record `insns`, four bytes apart from [`ENTRY`], in the order given, with
/// the edges their own p-code states, and answer `(instruction, address, kind)`.
/// `funcs` are the entries besides [`ENTRY`], as instruction indices.
fn walk(isa: &Isa, insns: &[Vec<FullOp>], order: impl Iterator<Item = usize>, cases: &[(usize, usize)], funcs: &[usize]) -> Vec<(u64, u64, XrefKind)> {
    record(&isa.machine(), insns, order, cases, funcs)
}

fn record(m: &Machine, insns: &[Vec<FullOp>], order: impl Iterator<Item = usize>, cases: &[(usize, usize)], funcs: &[usize]) -> Vec<(u64, u64, XrefKind)> {
    let mut g = GotBase::default();
    let at = |i: usize| ENTRY + 4 * i as u64;
    for i in order {
        let ops = &insns[i];
        let target = |code: OpCode| ops.iter().find(|o| o.opcode == code).map(|o| o.ins[0].offset).filter(|&to| to != at(i) + 4 || ops.len() == 2);
        let stops = ops.iter().any(|o| matches!(o.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND));
        let branches: Vec<u64> = target(OpCode::CPUI_BRANCH).or(target(OpCode::CPUI_CBRANCH)).into_iter().collect();
        g.step(m, at(i), 4, (!stops).then_some(at(i) + 4), &branches, ops);
    }
    for &(from, to) in cases {
        g.cases(at(from), &[at(to)]);
    }
    let funcs: BTreeSet<u64> = funcs.iter().map(|&i| at(i)).chain([ENTRY]).collect();
    g.finish(m, &funcs)
}

fn refs(isa: &Isa, insns: &[Vec<FullOp>]) -> Vec<(u64, u64, XrefKind)> {
    walk(isa, insns, 0..insns.len(), &[], &[])
}

#[test]
fn a_load_and_a_store_through_the_derived_base_are_a_read_and_a_write() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, -0x8000), isa.stw(3, R30, -0x7ffc)]);
    assert_eq!(refs(&isa, &body), [(0x10014, 0x30000, READ), (0x10018, 0x30004, XrefKind::Write)]);
}

#[test]
fn a_word_read_relative_to_the_idiom_completes_the_base() {
    let isa = Isa::new();
    let body = [isa.idiom(ENTRY), isa.mflr(R30), isa.lwz(3, R30, -0x14), isa.add(R30, 3, R30), isa.lwz(3, R30, -0x8000)];
    assert_eq!(refs(&isa, &body), [(0x10010, 0x30000, READ)]);
    let twice = [isa.idiom(ENTRY), isa.mflr(R30), isa.mr(4, R30), isa.add(R30, 4, R30), isa.lwz(3, R30, 0xfff8)];
    assert_eq!(0x10004 + 0x10004 + 0xfff8, 0x30000);
    assert_eq!(refs(&isa, &twice), []);
}

#[test]
fn a_displacement_word_is_not_itself_a_base() {
    let isa = Isa::new();
    let body = [isa.idiom(ENTRY), isa.mflr(R30), isa.lwz(R30, R30, -0x10), isa.lwz(9, R30, 0)];
    assert_eq!(0x10004 - 0x10, 0xfff4);
    assert_eq!(refs(&isa, &body), []);
}

#[test]
fn a_body_that_loops_back_to_its_entry_still_starts_with_nothing() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, -0x8000), isa.b(ENTRY)]);
    assert_eq!(refs(&isa, &body), [(0x10014, 0x30000, READ)]);
}

#[test]
fn an_access_is_filed_only_when_it_lands_in_the_image() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, 0x100), isa.lwz(9, 4, -0x8000), isa.stw(9, SP, -0x8000)]);
    assert_eq!(refs(&isa, &body), []);
}

#[test]
fn a_register_the_body_never_derives_is_no_base() {
    let isa = Isa::new();
    let body = [isa.addis(R30, R30, 3), isa.addi(R30, R30, 0x7ff8), isa.lwz(9, R30, -0x8000)];
    assert_eq!(refs(&isa, &body), []);
    let mut other = isa.gcc(R30);
    other[1][0] = op(OpCode::CPUI_COPY, Some(isa.reg(LR)), vec![isa.k(ENTRY + 12)]);
    other.push(isa.lwz(9, R30, -0x8000));
    assert_eq!(refs(&isa, &other), []);
    let mut unlinked = isa.gcc(R30);
    unlinked[1][1] = op(OpCode::CPUI_COPY, Some(isa.reg(4)), vec![isa.reg(5)]);
    unlinked.push(isa.lwz(9, R30, -0x8000));
    assert_eq!(refs(&isa, &unlinked), []);
}

#[test]
fn a_path_that_skips_the_idiom_brings_nothing_to_the_join() {
    let isa = Isa::new();
    let body = [isa.beq(0x10014), isa.idiom(ENTRY + 4), isa.mflr(R30), isa.addis(R30, R30, 2), isa.addi(R30, R30, 0x7ff8), isa.lwz(9, R30, -0x8000)];
    assert_eq!(refs(&isa, &body), []);
}

#[test]
fn an_idiom_behind_an_early_exit_holds_where_it_dominates() {
    let isa = Isa::new();
    let body = [isa.beq(0x1001c), isa.idiom(ENTRY + 4), isa.mflr(R30), isa.addis(R30, R30, 2), isa.addi(R30, R30, 0x7ff8), isa.lwz(9, R30, -0x8000), isa.lwz(R30, SP, 8), isa.blr()];
    assert_eq!(refs(&isa, &body), [(0x10014, 0x30000, READ)]);
}

#[test]
fn a_write_of_the_base_ends_it_on_its_own_path_only() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.beq(0x10028), isa.lwz(9, R30, -0x8000), isa.lwz(R30, SP, 8), isa.lwz(9, R30, -0x8000), isa.blr(), isa.lwz(9, R30, -0x7ffc), isa.lwz(R30, SP, 8), isa.blr()]);
    assert_eq!(refs(&isa, &body), [(0x10018, 0x30000, READ), (0x10028, 0x30004, READ)]);
}

#[test]
fn a_load_through_the_base_that_overwrites_it_is_still_a_read() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(R30, R30, -0x8000), isa.lwz(9, R30, -0x7ffc)]);
    assert_eq!(refs(&isa, &body), [(0x10014, 0x30000, READ)]);
}

#[test]
fn paths_that_disagree_on_the_value_leave_none_at_the_join() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.beq(0x1001c), isa.addi(R30, R30, 4), isa.lwz(9, R30, -0x8000), isa.blr()]);
    assert_eq!(refs(&isa, &body), []);
    let mut same = isa.gcc(R30);
    same.extend([isa.beq(0x1001c), isa.mr(4, 5), isa.lwz(9, R30, -0x8000), isa.beq(0x1001c), isa.blr()]);
    assert_eq!(refs(&isa, &same), [(0x1001c, 0x30000, READ)]);
}

#[test]
fn a_base_is_followed_only_in_a_register_calls_preserve() {
    let isa = Isa::new();
    for (reg, want) in [(9, &[][..]), (R30, &[(0x10014, 0x30000, READ), (0x1001c, 0x30004, READ)][..])] {
        let mut body = isa.gcc(reg);
        body.extend([isa.lwz(10, reg, -0x8000), isa.bl(), isa.lwz(10, reg, -0x7ffc)]);
        assert_eq!(refs(&isa, &body), want);
    }
}

#[test]
fn a_call_ends_a_displacement_word_in_a_register_it_does_not_preserve() {
    let isa = Isa::new();
    let clang = |call: bool| {
        let mut body = vec![isa.idiom(ENTRY), isa.mflr(R30), isa.lwz(3, R30, -0x14)];
        body.extend(call.then(|| isa.bl()));
        body.extend([isa.add(R30, 3, R30), isa.lwz(9, R30, -0x8000)]);
        refs(&isa, &body)
    };
    assert_eq!(0x10004 - 0x14, 0xfff0);
    assert_eq!(clang(false), [(0x10010, 0x30000, READ)]);
    assert_eq!(clang(true), []);
}

#[test]
fn a_second_idiom_in_the_body_derives_its_own_base() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.b(0x10020), isa.blr(), isa.blr(), isa.idiom(0x10020), isa.mflr(R30), isa.addis(R30, R30, 2), isa.lwz(9, R30, 0)]);
    assert_eq!(refs(&isa, &body), [(0x1002c, 0x30024, READ)]);
}

#[test]
fn a_resolved_dispatch_hands_its_cases_the_base() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.bctr(), isa.lwz(9, R30, -0x8000)]);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[]), []);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[(5, 6)], &[]), [(0x10018, 0x30000, READ)]);
}

#[test]
fn code_past_the_derivation_may_arrive_in_any_order() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.beq(0x10028), isa.lwz(9, R30, -0x8000), isa.lwz(R30, SP, 8), isa.lwz(9, R30, -0x8000), isa.blr(), isa.lwz(9, R30, -0x7ffc), isa.blr()]);
    let want = [(0x10018, 0x30000, READ), (0x10028, 0x30004, READ)];
    assert_eq!(refs(&isa, &body), want);
    assert_eq!(walk(&isa, &body, (0..5).chain((5..body.len()).rev()), &[], &[]), want);
}

#[test]
fn an_access_decoded_before_its_register_was_seen_derived_is_not_filed() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.push(isa.lwz(9, R30, -0x8000));
    assert_eq!(walk(&isa, &body, (0..body.len()).rev(), &[], &[]), []);
}

#[test]
fn a_function_entry_holds_nothing_whatever_runs_into_it() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, -0x8000), isa.bl(), isa.lwz(11, R30, -0x7ffc), isa.blr()]);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[]), [(0x10014, 0x30000, READ), (0x1001c, 0x30004, READ)]);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[7]), [(0x10014, 0x30000, READ)]);
}

#[test]
fn a_function_entry_holds_nothing_though_only_a_jump_reaches_it() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.beq(0x10020), isa.lwz(9, R30, -0x8000), isa.blr(), isa.lwz(9, R30, -0x7ffc), isa.blr()]);
    let both = [(0x10018, 0x30000, READ), (0x10020, 0x30004, READ)];
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[]), both);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[8]), both[..1]);
}

#[test]
fn a_value_that_runs_into_a_function_does_not_vouch_for_its_own_at_a_join() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.bl(), isa.beq(0x10030), isa.idiom(0x1001c), isa.mflr(R30), isa.addis(R30, R30, 2), isa.addi(R30, R30, 0x7fe4), isa.b(0x10030), isa.lwz(9, R30, -0x8000)]);
    assert_eq!(0x10020 + 0x20000 + 0x7fe4, 0x38004);
    assert_eq!(walk(&isa, &body, 0..body.len(), &[], &[6]), []);
}

#[test]
fn a_write_under_a_condition_inside_the_instruction_leaves_nothing_known() {
    let isa = Isa::new();
    let isel = vec![
        op(OpCode::CPUI_COPY, Some(isa.reg(29)), vec![isa.reg(4)]),
        op(OpCode::CPUI_CBRANCH, None, vec![isa.k(2), isa.reg(3)]),
        op(OpCode::CPUI_COPY, Some(isa.reg(29)), vec![isa.reg(R30)]),
    ];
    let mut body = isa.gcc(R30);
    body.extend([isa.mr(29, R30), isa.lwz(10, 29, -0x8000), isa.blr()]);
    assert_eq!(refs(&isa, &body), [(0x10018, 0x30000, READ)]);
    let mut body = isa.gcc(R30);
    body.extend([isel, isa.lwz(10, 29, -0x8000), isa.lwz(10, R30, -0x7ffc)]);
    assert_eq!(refs(&isa, &body), [(0x1001c, 0x30004, READ)]);
    let unsized_ = Machine { extents: Vec::new(), ..isa.machine() };
    assert_eq!(record(&unsized_, &body, 0..body.len(), &[], &[]), [(0x1001c, 0x30004, READ)]);
}

#[test]
fn a_call_to_the_blrl_before_the_got_leaves_the_got_address_in_the_link_register() {
    let isa = Isa::new();
    let thunk = |to: u64| vec![op(OpCode::CPUI_COPY, Some(isa.reg(LR)), vec![isa.k(ENTRY + 4)]), op(OpCode::CPUI_CALL, None, vec![vn(&isa.ram, to, 4)])];
    let body = [thunk(0x30004), isa.mflr(R30), isa.lwz(9, R30, 4)];
    assert_eq!(refs(&isa, &body), [(0x10008, 0x3000c, READ)]);
    let elsewhere = [thunk(0x30008), isa.mflr(R30), isa.lwz(9, R30, 4)];
    assert_eq!(refs(&isa, &elsewhere), []);
}

#[test]
fn a_write_of_the_link_register_ends_its_value_whenever_it_was_decoded() {
    let isa = Isa::new();
    let mtlr = vec![op(OpCode::CPUI_COPY, Some(isa.reg(LR)), vec![isa.reg(0)])];
    let kept = [isa.idiom(ENTRY), isa.mflr(R30), isa.lwz(9, R30, 4)];
    assert_eq!(refs(&isa, &kept), [(0x10008, 0x10008, READ)]);
    let body = [isa.idiom(ENTRY), mtlr, isa.mflr(R30), isa.lwz(9, R30, 4)];
    assert_eq!(refs(&isa, &body), []);
    assert_eq!(walk(&isa, &body, [1, 0, 2, 3].into_iter(), &[], &[]), []);
}

#[test]
fn code_no_entry_reaches_brings_nothing_to_a_join() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, -0x8000), isa.blr()]);
    assert_eq!(refs(&isa, &body), [(0x10014, 0x30000, READ)]);
    body.push(isa.b(0x10014));
    assert_eq!(refs(&isa, &body), []);
}

#[test]
fn instructions_far_apart_are_found_through_a_sorted_list() {
    let node = |vma: u32| Node { vma, written: 0, calls: false, doubtful: false, idiom: false, at: [0; 3], len: [0; 3] };
    let near = Index::new(&[node(0x1008), node(0x1000)]);
    assert!(matches!(near, Index::Dense(..)));
    assert_eq!([near.at(0x1000), near.at(0x1004), near.at(0x1008), near.at(0x1002), near.at(0xffc), near.at(0x100c)], [Some(1), None, Some(0), None, None, None]);
    let odd = Index::new(&[node(0x1002), node(0x1000)]);
    assert!(matches!(odd, Index::Sparse(..)));
    assert_eq!([odd.at(0x1000), odd.at(0x1002), odd.at(0x1004)], [Some(1), Some(0), None]);
    let far = Index::new(&[node(0xfff0_0100), node(0x1000)]);
    assert!(matches!(far, Index::Sparse(..)));
    assert_eq!([far.at(0x1000), far.at(0xfff0_0100), far.at(0x1004)], [Some(1), Some(0), None]);
}

#[test]
fn a_value_passes_a_call_only_inside_the_extent_its_function_states() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.lwz(9, R30, -0x8000), isa.bl(), isa.lwz(11, R30, -0x7ffc), isa.beq(0x10028), isa.blr(), isa.lwz(11, R30, -0x7ff8)]);
    let within = [(0x10014, 0x30000, READ), (0x1001c, 0x30004, READ), (0x10028, 0x30008, READ)];
    let filed = |extents: &[(u32, u32)]| {
        let m = Machine::new(Some(Rc::clone(&isa.r)), Some(isa.reg(R30)), None, &PRESERVED, &isa.pool, Some(&isa.got), &MAPPED, extents.to_vec()).map(|m| Machine { data_index: Some(2), ..m }).unwrap();
        record(&m, &body, 0..body.len(), &[], &[])
    };
    assert_eq!(filed(&[]), within[..1]);
    assert_eq!(filed(&[(0x10008, 0x1000c), (0x10000, 0x1002c)]), within);
    assert_eq!(filed(&[(0x10000, 0x10010), (0x1000c, 0x1002c)]), within);
    assert_eq!(filed(&[(0x10000, 0x10018), (0x10018, 0x1002c)]), within[..1]);
    assert_eq!(filed(&[(0x10000, 0x1002c)]), within);
    assert_eq!(filed(&[(0x10000, 0x10028)]), within[..2]);
    assert_eq!(filed(&[(0x10000, 0x1001c)]), within[..1]);
    assert_eq!(filed(&[(0x10020, 0x1002c)]), within[..1]);
}

#[test]
fn the_stack_pointer_is_not_followed() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.mr(29, R30), isa.mr(SP, R30), isa.lwz(9, 29, -0x8000), isa.lwz(9, SP, -0x7ffc)]);
    let mut m = isa.machine();
    m.preserved = &[(4, 8), (0x38, 0x80)];
    assert_eq!(record(&m, &body, 0..body.len(), &[], &[]), [(0x1001c, 0x30000, READ)]);
}

#[test]
fn a_copy_made_with_or_carries_the_base() {
    let isa = Isa::new();
    let mut body = isa.gcc(R30);
    body.extend([isa.mr(29, R30), isa.lwz(9, 29, -0x8000), isa.or(28, R30, 29), isa.lwz(9, 28, -0x7ffc)]);
    assert_eq!(refs(&isa, &body), [(0x10018, 0x30000, READ)]);
}

#[test]
fn in_a_function_no_symbol_sizes_nothing_passes_a_trap_or_a_conditional_branch() {
    let isa = Isa::new();
    let filed = |ender: Vec<FullOp>, extents: &[(u32, u32)]| {
        let mut body = isa.gcc(R30);
        body.extend([isa.lwz(9, R30, -0x8000), ender, isa.lwz(11, R30, -0x7ffc), isa.lwz(11, R30, -0x7ff8)]);
        let m = Machine { extents: extents.to_vec(), ..isa.machine() };
        record(&m, &body, 0..body.len(), &[], &[])
    };
    let all = [(0x10014, 0x30000, READ), (0x1001c, 0x30004, READ), (0x10020, 0x30008, READ)];
    for ender in [isa.trap(), isa.beq(0x10020)] {
        assert_eq!(filed(ender.clone(), &[]), all[..1]);
        assert_eq!(filed(ender.clone(), &[(0x10000, 0x10024)]), all);
        assert_eq!(filed(ender, &[(0x10000, 0x1001c)]), all[..1]);
    }
    let mut jumps = isa.gcc(R30);
    jumps.extend([isa.lwz(9, R30, -0x8000), isa.b(0x10020), isa.blr(), isa.lwz(11, R30, -0x7ff8)]);
    let m = Machine { extents: Vec::new(), ..isa.machine() };
    assert_eq!(record(&m, &jumps, 0..jumps.len(), &[], &[]), [all[0], all[2]]);
}

#[test]
fn a_machine_whose_general_registers_are_not_words_records_nothing() {
    let isa = Isa::new();
    let made = |r30: Option<VarnodeData>| Machine::new(Some(Rc::clone(&isa.r)), r30, None, &PRESERVED, &isa.pool, Some(&isa.got), &MAPPED, Vec::new()).is_some();
    assert!(made(Some(isa.reg(R30))));
    assert!(!made(Some(vn(&isa.r, 0xf0, 8))));
    assert!(!made(Some(vn(&isa.r, 0x78, 8))));
    assert!(!made(Some(vn(&isa.r, 0xf0, 4))));
    assert!(!made(None));
}
