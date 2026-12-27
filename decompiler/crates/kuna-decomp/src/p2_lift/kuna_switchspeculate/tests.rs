use std::ops::Range;

use super::Speculation;
use crate::kuna_switchextent::ExtentTables;

const ENTRIES: [u64; 2] = [0x1000, 0x1100];
const RODATA: u64 = 0x8000;

fn owner(addr: u64) -> Option<u64> {
    ENTRIES.iter().rev().copied().find(|&entry| entry <= addr)
}

fn extent(tables: &[u64]) -> ExtentTables {
    ExtentTables {
        tables: tables.to_vec(),
        starts: vec![0x1000, 0x1004, 0x1009, 0x1010, 0x1020],
        decoded_to: 0x1080,
        ..ExtentTables::default()
    }
}

type Built<'a> = Speculation<'a, fn(u64) -> Option<u64>, fn(u64, u64) -> bool>;

fn one_section(_: u64, _: u64) -> bool {
    true
}

fn sections_of_sixteen_bytes(first: u64, slot: u64) -> bool {
    first / 16 == slot / 16
}

fn speculate<T>(table: u64, tables: &[u64], read: impl Fn(Built<'_>) -> T) -> T {
    let extent = extent(tables);
    read(Speculation { entry: 0x1000, table, stride: 4, extent: &extent, owner, same_section: one_section })
}

#[test]
fn a_row_past_the_table_section_ends_the_table() {
    let extent = extent(&[]);
    let speculation: Built<'_> = Speculation {
        entry: 0x1000,
        table: RODATA,
        stride: 4,
        extent: &extent,
        owner,
        same_section: sections_of_sixteen_bytes,
    };
    let rows = [0x1004, 0x1009, 0x1010, 0x1020, 0x1004].map(Some);
    assert_eq!(speculation.leading_cases(rows), Some(4));
}

fn leading(table: u64, rows: &[u64]) -> Option<usize> {
    speculate(table, &[], |s| s.leading_cases(rows.iter().copied().map(Some)))
}

fn past_bias(tables: &[u64], rows: &[Option<u64>]) -> Option<Range<usize>> {
    speculate(RODATA, tables, |s| s.cases_past_bias(rows))
}

#[test]
fn a_row_in_another_function_ends_the_table() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1009, 0x1010, 0x1110, 0x1020]), Some(3));
}

#[test]
fn a_row_inside_an_instruction_ends_the_table() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1010, 0x1011, 0x1020]), Some(2));
}

#[test]
fn a_row_at_the_function_entry_ends_the_table() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1010, 0x1000, 0x1020]), Some(2));
}

#[test]
fn a_row_before_every_function_ends_the_table() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1010, 0x20, 0x1020]), Some(2));
}

#[test]
fn a_row_past_the_decoded_code_is_judged_by_its_owner_alone() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1081, 0x1101]), Some(2));
}

#[test]
fn a_single_row_is_no_table() {
    assert_eq!(leading(RODATA, &[0x1004, 0x1110]), None);
    assert_eq!(leading(RODATA, &[0x1110, 0x1004, 0x1009]), None);
    assert_eq!(leading(RODATA, &[]), None);
}

#[test]
fn a_row_that_cannot_be_read_ends_the_table() {
    let rows = [Some(0x1004), Some(0x1009), None, Some(0x1010)];
    assert_eq!(speculate(RODATA, &[], |s| s.leading_cases(rows)), Some(2));
}

#[test]
fn a_table_inside_the_code_ends_where_its_lowest_case_begins() {
    assert_eq!(leading(0x1010, &[0x1023, 0x1020, 0x1031, 0x1041, 0x1051, 0x1061]), Some(4));
}

#[test]
fn a_bias_folded_into_the_table_address_moves_the_first_case() {
    let rows = [Some(0x1110), None, Some(0x1011), Some(0x1004), Some(0x1009), Some(0x1020), Some(0x1110)];
    assert_eq!(past_bias(&[], &rows), Some(3..6));
}

#[test]
fn a_table_of_functions_is_no_biased_table() {
    assert_eq!(past_bias(&[], &[Some(0x1100), Some(0x1004), Some(0x1009)]), None);
}

#[test]
fn a_bias_does_not_reach_into_another_table() {
    let rows = [Some(0x1110), Some(0x1120), Some(0x1004), Some(0x1009)];
    assert_eq!(past_bias(&[], &rows), Some(2..4));
    assert_eq!(past_bias(&[RODATA + 8], &rows), None);
    assert_eq!(past_bias(&[RODATA], &rows), Some(2..4));
}

#[test]
fn a_bounded_table_is_cut_only_where_a_row_splits_an_instruction() {
    let cut = |rows: &[u64]| speculate(RODATA, &[], |s| s.rows_before_split_instruction(rows));
    assert_eq!(cut(&[0x1004, 0x1009, 0x1011, 0x1020]), Some(2));
    assert_eq!(cut(&[0x1004, 0x1110, 0x1009, 0x1020]), None);
    assert_eq!(cut(&[0x1004, 0x1011]), None);
}
