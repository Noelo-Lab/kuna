use super::*;

const REG: u64 = 0x3000;

fn select(arena: &mut ExprArena, tag: u64, a: ExprId, b: ExprId) -> ExprId {
    let c = arena.var_of(VarKind::Merged { node: 1, tag }, 1, true);
    arena.mk_ite(c, a, b)
}

fn leaves(arena: &mut ExprArena) -> (ExprId, ExprId) {
    let entry = arena.var_of(VarKind::InitReg { offset: REG }, 4, false);
    let lost = arena.var_of(VarKind::CallClobberAt { epoch: 1, offset: REG }, 4, false);
    (entry, lost)
}

#[test]
fn shared_selects_keep_both_origins_and_respect_return_lanes() {
    let mut arena = ExprArena::new();
    let (mut a, mut b) = leaves(&mut arena);
    for tag in 0..32 {
        (a, b) = (select(&mut arena, tag, a, b), select(&mut arena, tag, b, a));
    }
    let sources = BTreeMap::new();
    let expected = Some(Origins { entry: true, leftover: true });
    assert_eq!(Lane::never_defined(&arena, &sources, &[], a, REG), expected);
    assert_eq!(Lane::never_defined(&arena, &sources, &[(REG, 4)], a, REG), None);
    // Both halves query the same value at different destinations.
    let pair = arena.mk_piece(a, a);
    assert_eq!(Lane::never_defined(&arena, &sources, &[], pair, REG - 4), None);
}

#[test]
fn a_deeper_revisit_still_reaches_the_depth_limit() {
    let mut arena = ExprArena::new();
    let (entry, lost) = leaves(&mut arena);
    let shared = select(&mut arena, 0, entry, lost);
    let mut arm = shared;
    for tag in 1..MAX_DEPTH {
        arm = select(&mut arena, tag.into(), arm, lost);
        let root = select(&mut arena, 1000, shared, arm);
        let answer = Lane::never_defined(&arena, &BTreeMap::new(), &[], root, REG);
        assert_eq!(answer.is_some(), tag + 2 <= MAX_DEPTH, "depth {}", tag + 2);
    }
}

#[test]
fn a_shared_select_cannot_hide_a_write_in_a_merge_cycle() {
    let mut arena = ExprArena::new();
    let (entry, lost) = leaves(&mut arena);
    let merge = arena.var_of(VarKind::Merged { node: 2, tag: 0 }, 4, false);
    let var = arena.as_var(merge).unwrap();
    let shared = select(&mut arena, 0, merge, lost);
    let root = select(&mut arena, 1, shared, entry);
    let mut sources = BTreeMap::from([(var, Some(BTreeSet::from([shared, entry])))]);
    assert_eq!(Lane::never_defined(&arena, &sources, &[], root, REG), Some(Origins { entry: true, leftover: true }));
    let written = arena.cst(4, 17);
    sources.insert(var, Some(BTreeSet::from([shared, entry, written])));
    assert_eq!(Lane::never_defined(&arena, &sources, &[], root, REG), None);
}
