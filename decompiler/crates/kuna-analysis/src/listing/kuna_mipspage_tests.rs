use super::*;

/// `code` at 0x1600, whose GOT entry at -32732(gp) holds page 0.
fn complete(code: &[u32], entry: u64) -> bool {
    complete_among(code, entry, &[])
}

/// The same in an image whose functions start at `functions`.
fn complete_among(code: &[u32], entry: u64, functions: &[u64]) -> bool {
    let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_be_bytes()).collect();
    let end = 0x1600 + bytes.len() as u64;
    let pool = PoolImage::from_ranges(vec![(0x1600, end, &bytes)], 4, false).unwrap();
    let pages = ZeroPages { code: &pool, little_endian: false, slots: vec![-32732] };
    pages.complete(end - 4, 4, || entry, |at| functions.contains(&at))
}

const LW_T9_PAGE: u32 = 0x8f99_8024; // lw t9,-32732(gp)
const ADDIU_T9: u32 = 0x2739_1600; // addiu t9,t9,0x1600
const NOP: u32 = 0;

#[test]
fn a_low_half_added_to_page_zero_is_the_address() {
    assert!(complete(&[LW_T9_PAGE, ADDIU_T9], 0x1600));
    assert!(complete(&[LW_T9_PAGE, NOP, 0x0320_f809, NOP, ADDIU_T9], 0x1600), "past a jalr on another path");
    assert!(complete(&[0x8ca2_8024, NOP, 0x9042_1600], 0x1600), "lw v0,-32732(a1); lbu v0,0x1600(v0): gp in a1");
}

#[test]
fn an_index_or_a_move_keeps_the_page() {
    // lw v0,-32732(gp); addu v0,a0,v0; lbu v0,0x1600(v0)
    assert!(complete(&[0x8f82_8024, 0x0082_1021, 0x9042_1600], 0x1600));
    // lw v0,-32732(gp); move a1,v0; lbu v0,0x1600(a1)
    assert!(complete(&[0x8f82_8024, 0x0040_2825, 0x90a2_1600], 0x1600));
    // lw v0,-32732(gp); subu v0,v0,a0; lbu v0,0x1600(v0)
    assert!(!complete(&[0x8f82_8024, 0x0044_1023, 0x9042_1600], 0x1600));
}

#[test]
fn any_other_base_is_a_displacement() {
    assert!(!complete(&[0x8f99_8028, ADDIU_T9], 0x1600), "another GOT entry");
    assert!(!complete(&[LW_T9_PAGE, 0x8c99_0000, ADDIU_T9], 0x1600), "lw t9,0(a0) after the page");
    assert!(!complete(&[LW_T9_PAGE, 0x2482_1600], 0x1600), "addiu v0,a0,0x1600");
    assert!(!complete(&[LW_T9_PAGE, ADDIU_T9], 0x1604), "a page loaded before the function");
    assert!(!complete(&[LW_T9_PAGE, 0x2402_1600], 0x1600), "li v0,0x1600");
    assert!(!complete(&[LW_T9_PAGE, 0x2739_0160], 0x1600), "below the floor of the constant scan");
}

#[test]
fn a_function_entry_is_an_address_where_the_function_loads_page_zero() {
    // lw t9,-32732(gp); sw t9,24(sp); lw t9,-32728(gp); lw t9,24(sp); addiu t9,t9,0x1600
    let spilled = [LW_T9_PAGE, 0xafb9_0018, 0x8f99_8028, 0x8fb9_0018, ADDIU_T9];
    assert!(complete_among(&spilled, 0x1600, &[0x1600]));
    assert!(!complete_among(&spilled, 0x1600, &[0x1604]), "no function starts there");
    assert!(!complete_among(&spilled, 0x1604, &[0x1600]), "no page loaded in this function");
    // lw t9,0(a0); lw v0,0x1600(t9)
    assert!(!complete_among(&[LW_T9_PAGE, 0x8c99_0000, 0x8f22_1600], 0x1600, &[0x1600]), "a load reads no function");
}
