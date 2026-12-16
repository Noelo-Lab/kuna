use super::*;

fn insn(addr: u64, len: u32) -> Insn {
    Insn {
        addr,
        len,
        call_count: 0,
        fall_through: Some(addr + u64::from(len)),
        flow: crate::listing::model::FlowType { has_fallthrough: true, ..Default::default() },
        flows: vec![],
        mnemonic: "".into(),
        operands: String::new(),
        pcode: None,
    }
}

fn points(resumption: &Resumption, addr: u64, len: u32) -> Result<Vec<u64>, &'static str> {
    let mut out = Vec::new();
    resumption.points(addr, &insn(addr, len), &mut out).map(|()| out)
}

#[test]
fn a_stab_visits_every_interval_holding_the_point() {
    let spans = Spans::new(vec![(0x10, 0x100, 'a'), (0x20, 0x30, 'b'), (0x40, 0x50, 'c'), (0x60, 0x60, 'd')]);
    let hits = |addr| {
        let mut out = Vec::new();
        spans.stab(addr, |&c| out.push(c));
        out.sort_unstable();
        out
    };
    assert_eq!(hits(0x25), vec!['a', 'b']);
    assert_eq!(hits(0x30), vec!['a']);
    assert_eq!(hits(0x45), vec!['a', 'c']);
    assert_eq!(hits(0x60), vec!['a'], "an empty interval holds nothing");
    assert!(hits(0x100).is_empty());
    assert!(hits(0x0f).is_empty());
}

fn caught() -> Resumption {
    // A function at 0x1000..0x1040 whose call at 0x1008..0x100d lands at 0x1020.
    let sites = vec![Site { start: 0x1008, end: 0x100d, at: 0x1020 }];
    Resumption::from_regions(
        vec![
            Region { start: 0x1000, end: 0x1040, cover: Cover::Sites(sites) },
            Region { start: 0x1040, end: 0x1080, cover: Cover::Never },
            Region { start: 0x1080, end: 0x10c0, cover: Cover::Unknown("no table") },
        ],
        vec![],
        None,
    )
}

#[test]
fn a_call_in_a_site_resumes_at_its_landing_pad() {
    assert_eq!(points(&caught(), 0x1008, 5), Ok(vec![0x1020]));
}

#[test]
fn the_return_address_less_one_is_looked_up_too() {
    // A call that starts before the site and ends inside it (`ip - 1` is in the site).
    assert_eq!(points(&caught(), 0x1004, 5), Ok(vec![0x1020]));
    assert_eq!(points(&caught(), 0x1000, 4), Ok(vec![]));
}

#[test]
fn a_range_without_sites_resumes_nothing_and_an_unknown_one_is_refused() {
    assert_eq!(points(&caught(), 0x1048, 5), Ok(vec![]));
    assert_eq!(points(&caught(), 0x1088, 5), Err("no table"));
}

#[test]
fn an_uncovered_address_takes_the_tables_answer() {
    assert_eq!(points(&caught(), 0x2000, 5), Ok(vec![]));
    let partial = Resumption::from_regions(vec![], vec![], Some("partial"));
    assert_eq!(points(&partial, 0x2000, 5), Err("partial"));
}

#[test]
fn extra_sites_add_points_where_no_table_covers() {
    let go = Resumption::from_regions(vec![], vec![Site { start: 0x3000, end: 0x3100, at: 0x30f0 }], None);
    assert_eq!(points(&go, 0x3010, 5), Ok(vec![0x30f0]));
    assert_eq!(points(&go, 0x3100, 5), Ok(vec![]));
}

#[test]
fn an_image_wide_refusal_wins() {
    let mut refused = caught();
    refused.everywhere = Some("sjlj");
    assert_eq!(points(&refused, 0x1048, 5), Err("sjlj"));
}

#[test]
fn names_drop_import_prefixes_underscores_and_stdcall_suffixes() {
    assert_eq!(normalize("__imp___C_specific_handler"), "C_specific_handler");
    assert_eq!(normalize("__CxxFrameHandler3"), "CxxFrameHandler3");
    assert_eq!(normalize("__SEH_prolog4@8"), "SEH_prolog4");
    assert_eq!(normalize("_Unwind_SjLj_Register"), "Unwind_SjLj_Register");
    assert_eq!(normalize("name@"), "name@");
    assert_eq!(normalize("@4"), "@4");
}
