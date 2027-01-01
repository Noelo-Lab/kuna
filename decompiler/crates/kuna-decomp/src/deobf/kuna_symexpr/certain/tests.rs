use super::*;

struct Slot {
    arena: ExprArena,
    sp: ExprId,
    index: ExprId,
}

impl Slot {
    fn new() -> Self {
        let mut arena = ExprArena::new();
        let sp = arena.var(VarInfo {
            pointer: true,
            ..VarInfo::new(VarKind::InitReg { offset: 0x20 }, 8, false)
        });
        let index = arena.var(VarInfo::new(VarKind::InitReg { offset: 0x28 }, 8, false));
        Slot { arena, sp, index }
    }

    fn sp_var(&self) -> VarId {
        self.arena.as_var(self.sp).expect("a variable")
    }

    fn is_small(&mut self, limits: u128) -> ExprId {
        let mut all = self.arena.cst(1, 1);
        for limit in 1..=limits {
            let limit = self.arena.cst(8, limit * 1000);
            let below = self.arena.mk_bin(CPUI_INT_LESS, self.index, limit, 1);
            all = self.arena.mk_bin(CPUI_INT_AND, all, below, 1);
        }
        all
    }

    fn one_slot_lower_when(&mut self, flag: ExprId) -> ExprId {
        let wide = self.arena.mk_un(CPUI_INT_ZEXT, flag, 8);
        let width = self.arena.cst(8, 8);
        let lower = self.arena.mk_bin(CPUI_INT_MULT, wide, width, 8);
        self.arena.mk_bin(CPUI_INT_SUB, self.sp, lower, 8)
    }
}

#[test]
fn a_slot_chosen_by_a_rarely_sampled_flag_is_not_certain() {
    let mut s = Slot::new();
    let flag = s.is_small(16);
    let address = s.one_slot_lower_when(flag);
    let sp = s.sp_var();
    assert_eq!(s.arena.affine_probe(address), Some((Some(sp), 0)));
    assert_eq!(s.arena.certain_affine(address), None);
}

#[test]
fn a_slot_behind_mixed_arithmetic_is_certain() {
    let mut s = Slot::new();
    let not = s.arena.mk_un(CPUI_INT_NEGATE, s.index, 8);
    let k = s.arena.cst(8, 0x148);
    let either = s.arena.mk_bin(CPUI_INT_OR, s.sp, s.index, 8);
    let both = s.arena.mk_bin(CPUI_INT_AND, s.sp, s.index, 8);
    let sum = s.arena.mk_bin(CPUI_INT_ADD, either, both, 8);
    let plus_not = s.arena.mk_bin(CPUI_INT_ADD, sum, not, 8);
    let address = s.arena.mk_bin(CPUI_INT_ADD, plus_not, k, 8);
    let sp = s.sp_var();
    assert_eq!(s.arena.affine(address), None);
    assert_eq!(s.arena.certain_affine(address), Some((Some(sp), 0x147)));
}

#[test]
fn values_asked_for_twice_are_computed_once() {
    let mut s = Slot::new();
    let flag = s.is_small(16);
    let address = s.one_slot_lower_when(flag);
    s.arena.certain_affine(address);
    let before = s.arena.work();
    s.arena.certain_affine(address);
    assert_eq!(s.arena.work(), before);
}
