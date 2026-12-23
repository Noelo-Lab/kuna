use super::*;

fn leaves(n: usize) -> Vec<VarnodeId> {
    let mut map: slotmap::SlotMap<VarnodeId, ()> = slotmap::SlotMap::with_key();
    (0..n).map(|_| map.insert(())).collect()
}

fn leaf(id: VarnodeId, size: i32) -> Expr {
    Expr::Leaf(id, size)
}

fn op(code: OpCode, size: i32, args: Vec<Expr>) -> Expr {
    simplify(Expr::Op { code, size, args })
}

#[test]
fn comparison_forms_normalize() {
    let v = leaves(2);
    let n = leaf(v[0], 4);
    let zero = konst(4, 0);
    let one = konst(4, 1);
    let ne = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![n.clone(), zero.clone()]));
    let eqz = cond_of(&op(OpCode::CPUI_INT_EQUAL, 1, vec![zero.clone(), n.clone()]));
    assert_eq!(ne, eqz.clone().negate());
    let lt0 = cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![zero.clone(), n.clone()]));
    assert_eq!(lt0, ne);
    let lt1 = cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![n.clone(), one.clone()]));
    assert_eq!(lt1, eqz);
    let gt = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![zero.clone(), n.clone()]));
    let le = cond_of(&op(OpCode::CPUI_INT_SLESSEQUAL, 1, vec![n.clone(), zero.clone()]));
    assert_eq!(gt, le.negate());
    let bare = cond_of(&n);
    assert_eq!(bare, ne);
}

#[test]
fn signed_and_unsigned_tests_stay_apart() {
    let v = leaves(1);
    let n = leaf(v[0], 4);
    let zero = konst(4, 0);
    let s = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![zero.clone(), n.clone()]));
    let ne = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![zero, n]));
    assert_ne!(s, ne);
}

#[test]
fn pointer_end_test_reduces_to_count() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let n = leaf(v[1], 8);
    let end = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), n.clone(), konst(8, 8)]);
    let entry = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![base.clone(), end]));
    let guard = cond_of(&op(OpCode::CPUI_INT_EQUAL, 1, vec![n.clone(), konst(8, 0)])).negate();
    assert_eq!(entry, guard);
    let plain = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_MULT, 8, vec![n.clone(), konst(8, 8)])]);
    let wraps = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![base.clone(), plain]));
    assert_ne!(wraps, guard);
}

#[test]
fn widened_count_cannot_wrap() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let n = leaf(v[1], 4);
    let scaled = op(OpCode::CPUI_INT_MULT, 8, vec![op(OpCode::CPUI_INT_ZEXT, 8, vec![n.clone()]), konst(8, 0x10)]);
    let end = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), scaled]);
    let entry = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![end, base]));
    let guard = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![n, konst(4, 0)]));
    assert_eq!(entry, guard);
}

#[test]
fn constants_fold_after_substitution() {
    let v = leaves(1);
    let n = leaf(v[0], 4);
    let sub = op(OpCode::CPUI_SUBPIECE, 4, vec![konst(8, 0), konst(4, 0)]);
    let entry = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![sub, n.clone()]));
    let guard = cond_of(&op(OpCode::CPUI_INT_SLESSEQUAL, 1, vec![n, konst(4, 0)])).negate();
    assert_eq!(entry, guard);
    let always = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0), konst(4, 16)]));
    assert_eq!(always, Cond::of_bool(true));
    let negative = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0xffff_ffff), konst(4, 0)]));
    assert_eq!(negative, Cond::of_bool(true));
}

#[test]
fn loads_compare_by_time() {
    let v = leaves(1);
    let addr = leaf(v[0], 8);
    let ops: Vec<OpId> = {
        let mut map: slotmap::SlotMap<OpId, ()> = slotmap::SlotMap::with_key();
        (0..2).map(|_| map.insert(())).collect()
    };
    let at_header = |at| Expr::Load { addr: Box::new(addr.clone()), size: 4, at };
    assert_eq!(at_header(None), at_header(None));
    assert_ne!(at_header(Some(ops[0])), at_header(None));
    assert_ne!(at_header(Some(ops[0])), at_header(Some(ops[1])));
}

#[test]
fn parse_values() {
    assert_eq!(parse_loop_test("proven").unwrap().0, LoopTestMode::Proven);
    assert_eq!(parse_loop_test("binary").unwrap().0, LoopTestMode::Binary);
    assert_eq!(parse_loop_test("carried").unwrap().0, LoopTestMode::Carried);
    assert_eq!(parse_loop_test("assume").unwrap().0, LoopTestMode::Assume);
    assert!(parse_loop_test("on").is_err());
}

#[test]
fn pointer_order_follows_the_index() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let n = leaf(v[1], 4);
    let end = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_SEXT, 8, vec![n.clone()]), konst(8, 1)]);
    let below = cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![base.clone(), end.clone()]));
    let positive = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0), n.clone()]));
    assert_eq!(below, positive);
    let above = cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![end, base]));
    let negative = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![n, konst(4, 0)]));
    assert_eq!(above, negative);
}

#[test]
fn extensions_keep_the_order_against_a_constant() {
    let v = leaves(1);
    let n = leaf(v[0], 4);
    let wide = op(OpCode::CPUI_INT_SEXT, 8, vec![n.clone()]);
    assert_eq!(
        cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), wide])),
        cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0), n.clone()]))
    );
    let zwide = op(OpCode::CPUI_INT_ZEXT, 8, vec![n.clone()]);
    assert_eq!(
        cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![zwide.clone(), konst(8, 5)])),
        cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![n.clone(), konst(4, 5)]))
    );
    assert_ne!(
        cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![zwide, konst(8, 0x1_0000_0000)])),
        cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![n, konst(4, 0)]))
    );
}

#[test]
fn bound_is_a_multiple_of_the_step() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let n = leaf(v[1], 8);
    let ptr = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), n.clone(), konst(8, 12)]);
    assert!(multiple_of(&ptr, &base, 12));
    assert!(!multiple_of(&ptr, &base, 24));
    let scaled = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_MULT, 8, vec![n.clone(), konst(8, 16)])]);
    assert!(multiple_of(&scaled, &base, 8));
    let odd = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_MULT, 8, vec![n.clone(), konst(8, 12)])]);
    assert!(!multiple_of(&odd, &base, 12));
    let wrapped = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_ADD, 8, vec![n, konst(8, 1)])]);
    assert!(!multiple_of(&wrapped, &base, 2));
}

#[test]
fn scaled_index_is_a_multiple_of_a_wider_step() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let n = op(OpCode::CPUI_INT_SEXT, 8, vec![leaf(v[1], 4)]);
    let three = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), op(OpCode::CPUI_INT_MULT, 8, vec![n.clone(), konst(8, 3)]), konst(8, 8)]);
    assert!(multiple_of(&three, &base, 24));
    assert!(!multiple_of(&three, &base, 16));
    let wide = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), n, konst(8, 16)]);
    assert!(multiple_of(&wide, &base, 8));
    assert!(!multiple_of(&wide, &base, 32));
}

#[test]
fn widened_counts_keep_their_sign() {
    let v = leaves(2);
    let n = leaf(v[0], 4);
    let positive = cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0), n.clone()]));
    let scaled = op(OpCode::CPUI_INT_MULT, 8, vec![op(OpCode::CPUI_INT_SEXT, 8, vec![n.clone()]), konst(8, 3)]);
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), scaled])), positive);
    let full = op(OpCode::CPUI_INT_MULT, 8, vec![leaf(v[1], 8), konst(8, 3)]);
    assert_ne!(
        cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), full])),
        cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), leaf(v[1], 8)]))
    );
    let zwide = op(OpCode::CPUI_INT_ZEXT, 8, vec![n.clone()]);
    let nonzero = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![n.clone(), konst(4, 0)]));
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), zwide.clone()])), nonzero);
    assert_ne!(cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(8, 0), zwide])), positive);
    let same = op(OpCode::CPUI_INT_ZEXT, 4, vec![leaf(v[0], 4)]);
    assert_ne!(cond_of(&op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0), same])), nonzero);
}

#[test]
fn element_pointers_compare_as_indices() {
    let v = leaves(1);
    let base = leaf(v[0], 8);
    let at = |i: u64| op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), konst(8, i), konst(8, 4)]);
    let entry = cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![at(16), at(32)]));
    assert_eq!(entry, Cond::of_bool(true));
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_LESS, 1, vec![at(16), at(32)])), Cond::of_bool(true));
    assert!(multiple_of(&at(32), &at(16), 4));
    // The 64 bytes between them are 8 steps of 8, not a whole number of 24 or 128.
    assert!(multiple_of(&at(32), &at(16), 8));
    assert!(!multiple_of(&at(32), &at(16), 24));
    assert!(!multiple_of(&at(32), &at(16), 128));
}

#[test]
fn sums_over_the_same_terms_compare_their_constants() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let i = leaf(v[1], 8);
    let off = |k: u64| op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), konst(8, k)]);
    let nested = op(OpCode::CPUI_PTRADD, 8, vec![off(4), konst(8, 0x74), konst(8, 1)]);
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_EQUAL, 1, vec![base.clone(), nested.clone()])), Cond::of_bool(false));
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_EQUAL, 1, vec![off(0x78), nested])), Cond::of_bool(true));
    let row = |k: u64| {
        op(OpCode::CPUI_INT_ADD, 8, vec![off(k), op(OpCode::CPUI_INT_MULT, 8, vec![i.clone(), konst(8, 0x50)])])
    };
    assert_eq!(cond_of(&op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![row(8), row(0x58)])), Cond::of_bool(true));
    let other = op(OpCode::CPUI_INT_ADD, 8, vec![i.clone(), konst(8, 8)]);
    assert_eq!(linear_eq(&row(8), &other), None);
    let wrap = op(OpCode::CPUI_INT_ADD, 1, vec![leaf(v[0], 1), konst(1, 0x100)]);
    assert_eq!(linear_eq(&wrap, &leaf(v[0], 1)), Some(true));
}

#[test]
fn constant_comparisons_fold() {
    assert_eq!(op(OpCode::CPUI_INT_NOTEQUAL, 1, vec![konst(4, 0), konst(4, 0)]), konst(1, 0));
    assert_eq!(op(OpCode::CPUI_INT_SLESS, 1, vec![konst(4, 0xffff_ffff), konst(4, 0)]), konst(1, 1));
    assert_eq!(op(OpCode::CPUI_INT_LESS, 1, vec![konst(4, 0xffff_ffff), konst(4, 0)]), konst(1, 0));
    assert_eq!(op(OpCode::CPUI_BOOL_AND, 1, vec![konst(1, 1), konst(1, 0)]), konst(1, 0));
}

#[test]
fn constants_of_two_widths() {
    assert!(same_value(Some(konst(8, 0)), Some(konst(4, 0))));
    assert!(same_value(Some(konst(8, 0x7f)), Some(konst(1, 0x7f))));
    assert!(!same_value(Some(konst(8, 0xffff_ffff)), Some(konst(4, 0xffff_ffff))));
    assert!(!same_value(Some(konst(4, 1)), Some(konst(4, 2))));
    assert!(!same_value(None, None));
}

#[test]
fn skip_fact_replaces_its_value() {
    let v = leaves(2);
    let p = leaf(v[0], 8);
    let n = leaf(v[1], 4);
    let fact = (p.clone(), konst(8, 0));
    let call_args = op(OpCode::CPUI_INT_ADD, 8, vec![p.clone(), konst(8, 8)]);
    assert_eq!(with_fact(call_args, Some(&fact)), konst(8, 8));
    assert_eq!(with_fact(n.clone(), Some(&fact)), n);
}

#[test]
fn accesses_at_disjoint_offsets_of_one_base() {
    let v = leaves(2);
    let base = leaf(v[0], 8);
    let field = |k: u64| op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), konst(8, k)]);
    assert_eq!(base_offset(field(0x30), 8), (base.clone(), 0x30, 0x38));
    let elem = op(OpCode::CPUI_PTRADD, 8, vec![base.clone(), konst(8, 0x25), konst(8, 4)]);
    assert_eq!(base_offset(elem, 4), (base.clone(), 0x94, 0x98));
    let below = op(OpCode::CPUI_INT_ADD, 8, vec![base.clone(), konst(8, 0xffff_ffff_ffff_fff8)]);
    assert_eq!(base_offset(below, 8), (base.clone(), -8, 0));
    let (other, _, _) = base_offset(leaf(v[1], 8), 8);
    assert_ne!(other, base);
}

#[test]
fn guard_pins_a_wrapped_count() {
    use OpCode::*;
    let v = leaves(2);
    let (n, i) = (leaf(v[0], 4), leaf(v[1], 4));
    let z = |t: Expr| op(CPUI_INT_ZEXT, 8, vec![t]);
    let s = |t: Expr| op(CPUI_INT_SEXT, 8, vec![t]);
    let pin = |e: &Expr, g: &Cond| Lin::of(e).and_then(|l| l.pin_zext(&range_facts(g)));
    let minus = |a: Expr, k: u64| op(CPUI_INT_SUB, 4, vec![a, konst(4, k)]);
    let plus = |k: u64, a: Expr| op(CPUI_INT_ADD, 8, vec![konst(8, k), a]);
    // `(ulong)(n - 1) + 1` is `(ulong)n` when `n != 0`, `(long)n` when `n > 0`.
    let wrapped = plus(1, z(minus(n.clone(), 1)));
    let nonzero = cond_of(&op(CPUI_INT_NOTEQUAL, 1, vec![n.clone(), konst(4, 0)]));
    let positive = cond_of(&op(CPUI_INT_SLESS, 1, vec![konst(4, 0), n.clone()]));
    assert_eq!(pin(&wrapped, &nonzero), Lin::of(&z(n.clone())));
    assert_eq!(pin(&wrapped, &positive), Lin::of(&s(n.clone())));
    let below = cond_of(&op(CPUI_INT_SLESS, 1, vec![n.clone(), konst(4, 10)]));
    assert_eq!(pin(&wrapped, &below), None);
    // `(long)i + (ulong)(n - i - 1) + 1` is `(long)n` when `i < n`.
    let span = op(CPUI_INT_ADD, 8, vec![s(i.clone()), plus(1, z(minus(op(CPUI_INT_SUB, 4, vec![n.clone(), i.clone()]), 1)))]);
    let less = cond_of(&op(CPUI_INT_SLESS, 1, vec![i.clone(), n.clone()]));
    assert_eq!(pin(&span, &less), Lin::of(&s(n.clone())));
    // `(ulong)(n - 2) + 2` needs `n >= 2`, not only `n != 0`.
    let two = plus(2, z(minus(n.clone(), 2)));
    assert_eq!(pin(&two, &nonzero), None);
    let at_least_two = cond_of(&op(CPUI_INT_SLESS, 1, vec![konst(4, 1), n.clone()]));
    assert_eq!(pin(&two, &at_least_two), Lin::of(&s(n)));
}

#[test]
fn equal_extensions_keep_the_order() {
    use OpCode::*;
    let v = leaves(2);
    let (a, b) = (leaf(v[0], 4), leaf(v[1], 4));
    let ext = |c: OpCode, x: &Expr| op(c, 8, vec![x.clone()]);
    let cmp = |c: OpCode, x: Expr, y: Expr| cond_of(&op(c, 1, vec![x, y]));
    let slt = cmp(CPUI_INT_SLESS, a.clone(), b.clone());
    let ult = cmp(CPUI_INT_LESS, a.clone(), b.clone());
    assert_eq!(cmp(CPUI_INT_SLESS, ext(CPUI_INT_SEXT, &a), ext(CPUI_INT_SEXT, &b)), slt);
    assert_eq!(cmp(CPUI_INT_SLESS, ext(CPUI_INT_ZEXT, &a), ext(CPUI_INT_ZEXT, &b)), ult);
    assert_eq!(cmp(CPUI_INT_LESS, ext(CPUI_INT_SEXT, &a), ext(CPUI_INT_SEXT, &b)), ult);
    assert_eq!(cmp(CPUI_INT_LESS, ext(CPUI_INT_ZEXT, &a), ext(CPUI_INT_ZEXT, &b)), ult);
    let mixed = cmp(CPUI_INT_SLESS, ext(CPUI_INT_SEXT, &a), ext(CPUI_INT_ZEXT, &b));
    assert_ne!(mixed, slt);
    assert_ne!(mixed, ult);
}

#[test]
fn sums_that_are_multiples_of_the_step() {
    use OpCode::*;
    let v = leaves(2);
    let (p, n) = (leaf(v[0], 8), leaf(v[1], 4));
    let z = |t: Expr| op(CPUI_INT_ZEXT, 8, vec![t]);
    let mul = |k: u64, t: Expr| op(CPUI_INT_MULT, 8, vec![konst(8, k), t]);
    let add = |a: Expr, b: Expr| op(CPUI_INT_ADD, 8, vec![a, b]);
    // `p + 7 + 7 * (ulong)(n - 1)` is `p` plus a multiple of 7 that cannot wrap.
    let end = add(add(p.clone(), konst(8, 7)), mul(7, z(op(CPUI_INT_SUB, 4, vec![n.clone(), konst(4, 1)]))));
    assert!(lin_multiple(&end, &p, 7));
    assert!(!lin_multiple(&end, &p, 3));
    // A signed extension can wrap, so only a power-of-two step survives it.
    let s = add(p.clone(), mul(6, op(CPUI_INT_SEXT, 8, vec![n.clone()])));
    assert!(!lin_multiple(&s, &p, 6));
    assert!(lin_multiple(&s, &p, 2));
    // `p + 8 + (m - 8 & ~7)` steps by 8.
    let m = leaf(v[1], 8);
    let masked = op(CPUI_INT_AND, 8, vec![op(CPUI_INT_SUB, 8, vec![m, konst(8, 8)]), konst(8, !7)]);
    assert!(lin_multiple(&add(add(p.clone(), konst(8, 8)), masked.clone()), &p, 8));
    assert!(!lin_multiple(&add(add(p.clone(), konst(8, 4)), masked), &p, 8));
}

#[test]
fn counts_fit_a_scaled_extension() {
    use OpCode::*;
    let v = leaves(1);
    let n = leaf(v[0], 4);
    let s = op(CPUI_INT_SEXT, 8, vec![n.clone()]);
    let lin = |e: Expr| Lin::of(&e).unwrap();
    let c = Count::fit(&lin(op(CPUI_INT_MULT, 8, vec![konst(8, 0x3a), s.clone()])), v[0], &n, CPUI_INT_SEXT).unwrap();
    assert_eq!((c.mul, c.add, c.recast, c.plain()), (0x3a, 0, false, false));
    let c = Count::fit(&lin(op(CPUI_INT_ZEXT, 8, vec![n.clone()])), v[0], &n, CPUI_INT_SEXT).unwrap();
    assert!(c.recast && !c.plain());
    assert!(Count::fit(&lin(s.clone()), v[0], &n, CPUI_INT_SEXT).unwrap().plain());
    // A 32-bit product of a 16-bit count that could pass 2^31 does not fit.
    let h = leaf(v[0], 2);
    let sh = op(CPUI_INT_SEXT, 4, vec![h.clone()]);
    let scaled = |k: u64| lin(op(CPUI_INT_MULT, 4, vec![konst(4, k), sh.clone()]));
    assert!(Count::fit(&scaled(0x7fff), v[0], &h, CPUI_INT_SEXT).is_some());
    assert!(Count::fit(&scaled(0x8000), v[0], &h, CPUI_INT_SEXT).is_none());
    let wide = leaf(v[0], 8);
    assert!(Count::fit(&lin(wide.clone()), v[0], &wide, CPUI_INT_SEXT).is_none());
}
