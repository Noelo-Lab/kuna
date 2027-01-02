//! A sectionless executable with an unwind segment and two A32 regions.
use crate::common;
use serde_json::Value;

fn image(little: bool) -> Vec<u8> {
    let mut b = vec![0u8; 168];
    b[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 1, if little { 1 } else { 2 }, 1]);
    for (at, n) in [(16, 2u16), (18, 40), (40, 52), (42, 32), (44, 2)] {
        let word = if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        };
        b[at..at + 2].copy_from_slice(&word);
    }
    let mut put = |at: usize, n: u32| {
        let word = if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        };
        b[at..at + 4].copy_from_slice(&word);
    };
    put(20, 1);
    put(24, 0x10000);
    put(28, 52);
    for (i, n) in [
        1, 128, 0x10000, 0x10000, 40, 40, 5, 4, // PT_LOAD
        0x70000001, 152, 0x10018, 0x10018, 16, 16, 4, 4, // PT_ARM_EXIDX
    ]
    .into_iter()
    .enumerate()
    {
        put(52 + 4 * i, n);
    }
    for (i, n) in [
        0xe92d4010, 0xe24dd008, 0xe1a04000, 0xe28dd008, 0xe8bd8010, 0xe12fff1e, 0x7fffffe8,
        0x8001a8b0, // 0x10000, advance 8, pop r4 and lr, finish
        0x7ffffff4, 1, // 0x10014, cantunwind
    ]
    .into_iter()
    .enumerate()
    {
        put(128 + 4 * i, n);
    }
    b
}

fn lookup(bytes: &[u8], pc: &str) -> Value {
    let path = common::scratch_file("arm-unwind", "elf");
    std::fs::write(&path, bytes).unwrap();
    let (out, err, status) =
        common::run_kuna(&["arm-unwind", path.to_str().unwrap(), pc, "--json"]);
    assert_eq!(status, 0, "{err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn earlier_compact_record_and_exact_cantunwind_in_both_orders() {
    for little in [true, false] {
        let bytes = image(little);
        let doc = lookup(&bytes, "0x10004");
        assert_eq!(doc["status"], "compact", "{doc}");
        assert_eq!(doc["relation"], "earlier");
        assert_eq!(doc["record"]["start"], 0x10000);
        assert_eq!(doc["record"]["end"], 0x10014);
        assert_eq!(doc["record"]["file_offset"], 152);
        assert_eq!(doc["recipe"]["vsp_delta"], 16);
        assert_eq!(doc["recipe"]["restores"][1]["offset"], 12);
        let skip = lookup(&bytes, "0x10014");
        assert_eq!(skip["status"], "cantunwind");
        assert_eq!(skip["relation"], "exact");
    }
}

fn put(b: &mut [u8], offset: usize, word: u32) {
    b[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

fn sectioned() -> Vec<u8> {
    let mut b = image(true);
    b.extend_from_slice(b"\0.shstrtab\0.text\0.ARM.exidx\0");
    let sh = b.len();
    b.resize(sh + 160, 0);
    put(&mut b, 32, sh as u32);
    put(&mut b, 46, 40 | (4 << 16));
    b[50] = 1;
    for (i, fields) in [
        [1, 3, 0, 0, 168, 28, 0, 0, 1, 0],
        [11, 1, 6, 0x10000, 128, 24, 0, 0, 4, 0],
        [17, 0x70000001, 0x82, 0x10018, 152, 16, 2, 0, 4, 0],
    ]
    .iter()
    .enumerate()
    {
        for (j, &word) in fields.iter().enumerate() {
            put(&mut b, sh + (i + 1) * 40 + j * 4, word);
        }
    }
    b
}

#[test]
fn table_sources_must_agree_on_extent_and_backing() {
    let mut bytes = sectioned();
    let both = lookup(&bytes, "10000");
    assert_eq!(both["table"]["source"], "section+segment", "{both}");
    put(&mut bytes, 84, 0);
    assert_eq!(lookup(&bytes, "10000")["table"]["source"], "section");
    put(&mut bytes, 68, 32); // the last row is in the zero fill
    assert_eq!(lookup(&bytes, "10000")["status"], "malformed");
    for (at, word) in [(88, 144), (92, 0x10014), (100, 8), (104, 8)] {
        let mut bytes = sectioned();
        put(&mut bytes, at, word);
        let doc = lookup(&bytes, "10000");
        assert_eq!(doc["status"], "malformed", "{doc}");
        assert!(doc["recipe"].is_null());
    }
    let mut bytes = image(true);
    put(&mut bytes, 84, 0);
    assert_eq!(lookup(&bytes, "10000")["status"], "missing");
}

#[test]
fn reject_partial_unsorted_duplicate_and_reserved_starts() {
    for (at, word) in [
        (160, 0x7fffffe0),
        (160, 0x7fffffdc),
        (152, 0xffffffe8),
        (100, 12),
    ] {
        let mut b = image(true);
        put(&mut b, at, word);
        if at == 100 {
            put(&mut b, 104, 12);
        }
        assert_eq!(lookup(&b, "10000")["status"], "malformed");
    }
}

#[test]
fn text_names_the_record_and_its_recipe() {
    let path = common::scratch_file("arm-unwind-text", "elf");
    std::fs::write(&path, image(true)).unwrap();
    let (out, err, status) = common::run_kuna(&["arm-unwind", path.to_str().unwrap(), "0x10004"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        out,
        "# pc 0x10004: compact, mode unknown\n\
         table 0x10018, 16 bytes, from segment\n\
         record 0x10018 covers 0x10000..0x10014, descriptor 0x8001a8b0 (earlier start)\n\
         \x20 vsp+0: advance to vsp+8\n\
         \x20 vsp+8: pop r4, lr\n\
         \x20 vsp+16: finish, pc from lr\n"
    );
}

#[test]
fn incomplete_and_non_arm_records_are_distinct() {
    let mut bytes = image(true);
    put(&mut bytes, 156, 0x8001c980);
    let doc = lookup(&bytes, "10000");
    assert_eq!(doc["status"], "partial");
    assert_eq!(doc["recipe"]["operations"][1]["remaining"], "c980");
    assert!(doc["recipe"]["vsp_delta"].is_null());
    put(&mut bytes, 156, 0x8101a8b0);
    assert_eq!(lookup(&bytes, "10000")["status"], "unsupported");
    put(&mut bytes, 152, 0x7fffffe9);
    assert_eq!(lookup(&bytes, "10004")["status"], "unsupported");
    put(&mut bytes, 152, 0x7fffffec);
    assert_eq!(lookup(&bytes, "10000")["status"], "uncovered");
    put(&mut bytes, 160, 0x7ffffff8); // sentinel immediately after code
    assert_eq!(lookup(&bytes, "10018")["status"], "outside_code");
}

#[test]
fn names_are_optional_and_empty_loads_do_not_own_bytes() {
    let mut b = sectioned();
    b[50] = 0;
    assert_eq!(lookup(&b, "10000")["status"], "compact");
    let mut b = image(true);
    b[44] = 3;
    b[116..148].fill(0);
    put(&mut b, 116, 1);
    put(&mut b, 124, 0x1001c);
    assert_eq!(lookup(&b, "10000")["status"], "compact");
}

#[test]
fn extended_header_count_hits_budget_before_section_processing() {
    let mut b = sectioned();
    b[48] = 0;
    put(&mut b, 196 + 20, 65537);
    assert_eq!(lookup(&b, "10000")["reason"], "header budget");
}

#[test]
fn untagged_row_does_not_override_mode_at_query() {
    let mut b = sectioned();
    b[48] = 5;
    for n in [0u32, 11, 0, 0, 396, 32, 1, 1, 4, 16] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.resize(428, 0);
    put(&mut b, 412, 1);
    put(&mut b, 416, 0x10005);
    put(&mut b, 420, 8);
    put(&mut b, 424, 0x20012); // tagged STT_FUNC in .text
    assert_eq!(lookup(&b, "10008")["status"], "unsupported");
    assert_eq!(lookup(&b, "10000")["mode"], "unknown");
    put(&mut b, 416, 0x10004);
    assert_eq!(lookup(&b, "10008")["mode"], "a32");
    put(&mut b, 424, 0x20000);
    for tag in [b't', b'd'] {
        b[169..172].copy_from_slice(&[b'$', tag, 0]);
        assert_eq!(lookup(&b, "10008")["status"], "unsupported");
    }
}

#[test]
fn a_missing_header_offset_or_unmapped_row_start_cannot_supply_a_recipe() {
    for at in [28, 32] {
        let mut b = sectioned();
        put(&mut b, at, 0);
        assert_eq!(lookup(&b, "10000")["status"], "malformed");
    }
    let mut b = image(true);
    put(&mut b, 152, 0x7fffffe4); // 0xfffc has no executable mapping
    assert_eq!(lookup(&b, "10000")["status"], "malformed");
}

#[test]
fn mapping_symbols_describe_the_interior_of_a_function() {
    let mut b = sectioned();
    b[48] = 5;
    for n in [0u32, 2, 0, 0, 396, 48, 1, 2, 4, 16] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.resize(444, 0);
    put(&mut b, 412, 1);
    put(&mut b, 416, 0x10004);
    put(&mut b, 424, 0x20000);
    put(&mut b, 428, 11);
    put(&mut b, 432, 0x10001);
    put(&mut b, 436, 12);
    put(&mut b, 440, 0x20012);
    b[169..172].copy_from_slice(b"$d\0");
    assert_eq!(lookup(&b, "10004")["mode"], "data");
    b[170] = b'a';
    assert_eq!(lookup(&b, "10004")["status"], "compact");
    put(&mut b, 424, 0xffff0000);
    assert_eq!(lookup(&b, "10004")["status"], "unsupported");
}

#[test]
fn a_thumb_only_profile_prevents_a32_recipes() {
    let mut b = sectioned();
    b[48] = 5;
    for n in [0u32, 0x70000003, 0, 0, 396, 18, 0, 0, 1, 0] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    // AEABI file attributes, Tag_CPU_arch_profile = M.
    b.extend_from_slice(b"A\x11\0\0\0aeabi\0\x01\x07\0\0\0\x07M");
    let result = lookup(&b, "10000");
    assert_eq!(result["status"], "unsupported", "{result}");
}

#[test]
fn a_dynamic_thumb_symbol_survives_section_stripping() {
    let mut b = image(true);
    b[44] = 3;
    b[116..148].fill(0);
    for (i, n) in [2, 168, 0x10028, 0x10028, 32, 32, 4, 4]
        .into_iter()
        .enumerate()
    {
        put(&mut b, 116 + i * 4, n);
    }
    // DT_SYMTAB, DT_SYMENT, DT_HASH, DT_NULL.
    for n in [6u32, 0x10048, 11, 16, 4, 0x10068, 0, 0] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.resize(232, 0);
    put(&mut b, 220, 0x10001);
    put(&mut b, 224, 12);
    put(&mut b, 228, 0x20012);
    for n in [1u32, 2, 1, 0, 0] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    put(&mut b, 68, 124);
    put(&mut b, 72, 124);
    let result = lookup(&b, "10004");
    assert_eq!(result["mode"], "thumb", "{result}");
    assert_eq!(result["status"], "unsupported");
}
