use super::*;

/// Is the row of the last instruction of `code` at 0x1600 withdrawn, where the
/// function starts at its first word, the GOT entry at -32732(gp) holds page 0
/// and the walk left the words `hidden` alone?
fn withdrawn_past(code: &[u32], hidden: std::ops::Range<usize>) -> bool {
    let at = |i: usize| 0x1600 + 4 * i as u64;
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_be_bytes()).collect();
    let pool = PoolImage::from_ranges(vec![(0x1600, at(code.len()), &bytes)], 4, false).unwrap();
    let pages = Pages { code: &pool, little_endian: false, slots: HashSet::from([-32732]) };
    let ran: Vec<usize> = (0..code.len()).filter(|i| !hidden.contains(i)).collect();
    let decoded = ran.iter().filter(|&&i| i == 0 || !is_branch(code[i - 1])).map(|&i| at(i)).collect();
    let flows: Vec<(u64, u64)> = ran.iter().filter_map(|&i| target(code[i], at(i)).map(|to| (at(i), to))).collect();
    let walk = Walk { decoded: &decoded, funcs: &BTreeSet::from([0x1600]), exec: &[(0x1600, at(code.len()))], flows: &flows };
    let mut last = code.len() - 1;
    let value = u64::from(code[last] & 0xffff);
    if last > 0 && is_branch(code[last - 1]) {
        last -= 1;
    }
    !pages.displaced(&[(at(last), value)], &walk).is_empty()
}

fn withdrawn(code: &[u32]) -> bool {
    withdrawn_past(code, 0..0)
}

const LW_A1_PAGE: u32 = 0x8f85_8024; // lw a1,-32732(gp)
const LW_A1_ARG: u32 = 0x8c85_0010; // lw a1,16(a0)
const ADDIU_A1: u32 = 0x24a5_1a20; // addiu a1,a1,0x1a20
const LI_A1: u32 = 0x2405_0001; // li a1,1
const JR_RA: u32 = RETURN;
const NOP: u32 = 0;

#[test]
fn a_page_on_any_path_keeps_the_row() {
    assert!(!withdrawn(&[LW_A1_PAGE, ADDIU_A1]));
    // beqz a0,1f; lw a1,-32732(gp); li a1,1; jr ra; move v0,a1; 1: jr ra; addiu a1,a1,0x1a20
    assert!(!withdrawn(&[0x1080_0004, LW_A1_PAGE, LI_A1, JR_RA, 0x00a0_1025, JR_RA, ADDIU_A1]), "loaded in the delay slot");
    assert!(!withdrawn(&[LW_A1_PAGE, 0x0320_f809, NOP, ADDIU_A1]), "past jalr t9");
    assert!(!withdrawn(&[0x8ca5_8024, ADDIU_A1]), "lw a1,-32732(a1): $gp in a1");
    // An index added, subtracted, or selected: addu, subu a1,a1,a0; movz a1,a0,a2
    for op in [0x00a4_2821, 0x00a4_2823, 0x0086_280a] {
        assert!(!withdrawn(&[LW_A1_PAGE, op, ADDIU_A1]), "{op:#x}");
    }
    // 1: addiu a1,a1,1; bnez a0,1b; lbu v0,0x1a20(a1)
    assert!(!withdrawn(&[LW_A1_PAGE, 0x24a5_0001, 0x1480_fffe, 0x90a2_1a20]), "around a loop");
}

#[test]
fn a_register_that_holds_something_else_is_a_displacement() {
    assert!(withdrawn(&[0x2482_1a20]), "addiu v0,a0,0x1a20: an argument");
    assert!(withdrawn(&[LW_A1_ARG, ADDIU_A1]), "a load from an argument");
    assert!(withdrawn(&[0x8f85_8028, ADDIU_A1]), "another entry of the GOT");
    assert!(withdrawn(&[LW_A1_PAGE, LW_A1_ARG, ADDIU_A1]), "written again");
    assert!(withdrawn(&[LW_A1_PAGE, 0x27a2_1a20]), "addiu v0,sp,0x1a20");
    // beqz a0,1f; lw a1,16(a0); li a1,1; 1: addiu a1,a1,0x1a20
    assert!(withdrawn(&[0x1080_0002, LW_A1_ARG, LI_A1, ADDIU_A1]), "on both paths");
    // beqzl a0,1f; lw a1,-32732(gp); li a1,1: the slot runs only when it branches
    assert!(!withdrawn(&[0x5080_0002, LW_A1_PAGE, LI_A1, ADDIU_A1]));
}

#[test]
fn what_is_not_known_keeps_the_row() {
    assert!(!withdrawn(&[0x8fa5_0018, ADDIU_A1]), "lw a1,24(sp): perhaps a spilled page");
    // ori a1,zero,0x9c64; addu a1,a1,sp; lw a1,0(a1)
    assert!(!withdrawn(&[0x3405_9c64, 0x00bd_2821, 0x8ca5_0000, ADDIU_A1]), "a spill in a frame past 32 KiB");
    assert!(!withdrawn(&[0x4405_0000, ADDIU_A1]), "mfc1 a1,$f0");
    // b 2f; nop; [1: lw a1,-32732(gp); b 2f; nop]; 2: addiu a1,a1,0x1a20
    let code = [0x1000_0004, LW_A1_ARG, LW_A1_PAGE, 0x1000_0001, NOP, ADDIU_A1];
    assert!(!withdrawn_past(&code, 2..5), "an edge from code the walk did not decode");
    // jr v0 with no known target; [lw a1,-32732(gp)]; addiu a1,a1,0x1a20
    assert!(!withdrawn_past(&[0x0040_0008, NOP, LW_A1_PAGE, ADDIU_A1], 2..3), "bytes that run on into it");
}

#[test]
fn an_unread_jump_table_may_go_anywhere_in_its_function() {
    // bnez a0,1f; lw a1,16(a0); lw a1,-32732(gp); jr v0; nop; 1: addiu a1,a1,0x1a20
    assert!(!withdrawn(&[0x1480_0004, LW_A1_ARG, LW_A1_PAGE, 0x0040_0008, NOP, ADDIU_A1]));
    assert!(withdrawn(&[0x1480_0004, LW_A1_ARG, LI_A1, 0x0040_0008, NOP, ADDIU_A1]));
}

#[test]
fn a_got_without_page_zero_leaves_nothing_to_prove() {
    let bytes = [0u8; 4];
    let pool = PoolImage::from_ranges(vec![(0x1600, 0x1604, &bytes)], 4, false).unwrap();
    let pages = Pages { code: &pool, little_endian: false, slots: HashSet::new() };
    let walk = Walk { decoded: &HashSet::new(), funcs: &BTreeSet::new(), exec: &[], flows: &[] };
    assert_eq!(pages.displaced(&[(0x1600, 0x1a20)], &walk).len(), 1);
}

#[test]
fn a_range_stops_where_the_file_does() {
    let bytes = [0u8; 8];
    let pool = PoolImage::from_ranges(vec![(0x1600, 0x1608, &bytes)], 4, false).unwrap();
    let pages = Pages { code: &pool, little_endian: false, slots: HashSet::from([-32732]) };
    let exec = [(0x1600, u64::MAX - 8), (u64::MAX - 1, u64::MAX)];
    let code = Code::new(&pages, &Walk { decoded: &HashSet::new(), funcs: &BTreeSet::new(), exec: &exec, flows: &[] });
    assert_eq!(code.ranges, [(0x1600, vec![(0, 0); 2])]);
}
