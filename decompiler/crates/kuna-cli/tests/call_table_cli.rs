use crate::common;

/// `calltable`: an unchecked table of functions behind an indexed call is a
/// call table that ends where it runs into the next switch's table; an
/// unchecked jump table of 16-aligned labels and an entry on a switch case
/// nothing calls are not functions.
#[test]
fn call_table_targets_are_functions_and_switch_cases_are_not() {
    let binary = common::fixture("calltable_x86_64");
    let list = |extra: &[&str]| {
        let mut args = vec!["functions", binary.as_str(), "--json"];
        args.extend_from_slice(extra);
        let (out, stderr, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "{stderr}");
        ["0x401040", "0x401070", "0x401080", "0x4010a0", "0x4010b0", "0x4010ce", "0x4010d4"]
            .map(|a| out.contains(&format!("\"{a}\"")))
    };
    assert_eq!(list(&[]), [false, true, true, false, false, false, false]);
    assert_eq!(list(&["--option", "calltable", "off"]), [true, false, false, false, false, false, false]);
}

/// `calltable`: an unchecked call table ends at the next table its code names
/// even when nothing decoded that code (`ops` runs into the table of `bsw`,
/// reached only through `ops`), and the walk votes a switch table it read
/// without a count by the strict rule, so `sw`'s table running into a table of
/// known functions stays a switch.
#[test]
fn call_table_ends_at_the_next_named_table_and_uncounted_switches_stay_switches() {
    let binary = common::fixture("calltable_split_x86_64");
    let (out, stderr, rc) = common::run_kuna(&["functions", binary.as_str(), "--json"]);
    assert_eq!(rc, 0, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let listed: Vec<&str> = doc["functions"].as_array().unwrap().iter().map(|f| f["address_hex"].as_str().unwrap()).collect();
    assert!(listed.contains(&"0x401050"), "h0, reached only through ops: {listed:?}");
    let bsw = ["0x401138", "0x401150", "0x401160", "0x401170", "0x401180", "0x401190", "0x4011a0", "0x4011b0"];
    for case in bsw {
        assert!(!listed.contains(&case), "{case} is a case of bsw: {listed:?}");
    }
    for case in ["0x401138", "0x401160", "0x401268", "0x401290"] {
        let (out, stderr, rc) = common::run_kuna(&["xrefs", binary.as_str(), "--to", case, "--json"]);
        assert_eq!(rc, 0, "{stderr}");
        let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
        let kinds: Vec<&str> = doc["xrefs"].as_array().unwrap().iter().map(|x| x["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["jump"], "{case} is a switch case");
    }
}

/// `calltable`: the walk does not decode the cases of an i386 switch, so the gap
/// walk lists a block of `casecode_i386` that only a branch of a case leads to.
/// It is no function; the nine entries near it may be, and stay.
#[test]
fn a_block_an_i386_case_branches_to_is_not_a_function() {
    let binary = common::fixture("casecode_i386");
    let block = "0x11315";
    let kept = [
        "0x1131f", // reached like the block, but a word of data holds it
        "0x11350", // a case jumps to it after it has torn down the frame
        "0x1135b", // the same, on a condition
        "0x11380", // behind the padding after a call that never returns
        "0x113a8", // right behind such a call
        "0x113fb", // a case jumps to it, after a callee took its arguments off
        "0x11450", "0x11470", "0x11490", // tail-called through a table
    ];
    let list = |binary: &str, extra: &[&str]| {
        let mut args = vec!["functions", binary, "--json", "--mode", "reliable"];
        args.extend_from_slice(extra);
        let (out, stderr, rc) = common::run_kuna(&args);
        assert_eq!(rc, 0, "{stderr}");
        let listed = |at: &str| out.contains(&format!("\"{at}\""));
        (listed(block), kept.map(listed))
    };
    assert_eq!(list(&binary, &["--option", "calltable", "off"]), (true, [true; 9]));
    assert_eq!(list(&binary, &[]), (false, [true; 9]));

    // The word of data still counts when no section header covers it.
    let mut image = std::fs::read(&binary).unwrap();
    let headers = u32::from_le_bytes(image[0x20..0x24].try_into().unwrap()) as usize;
    image[headers + 2 * 40..headers + 3 * 40].fill(0); // .data
    let path = common::scratch_file("casecode-no-data-header", "elf");
    std::fs::write(&path, image).unwrap();
    let listed = list(path.to_str().unwrap(), &[]);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(listed, (false, [true; 9]));
}
