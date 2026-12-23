//! A function called only from a jump-table case body has its caller in
//! `kuna xrefs`, at every optimization level gcc and Clang lower the switch
//! through a table.

#![cfg(all(target_arch = "x86_64", target_os = "linux"))]

use crate::common;
use common::process;
use std::process::Command;

const SOURCE: &str = r#"#include <stdio.h>
__attribute__((noinline)) void fa(const char *s) { puts(s); }
__attribute__((noinline)) void fb(const char *s) { fputs(s, stderr); }
__attribute__((noinline)) void fc(const char *s) { printf("%s!\n", s); }
__attribute__((noinline)) void fd(const char *s) { printf("[%s]\n", s); }
__attribute__((noinline)) void fe(const char *s) { printf("<%s>\n", s); }
void dispatch(int c, const char *s) {
    switch (c) {
    case 'a': fa(s); break;
    case 'b': fb(s); break;
    case 'c': fc(s); break;
    case 'd': fd(s); break;
    case 'e': fe(s); break;
    case 'f': fa(s); fb(s); break;
    default: break;
    }
}
int main(int argc, char **argv) { dispatch(argv[0][0], argv[0]); return 0; }
"#;

/// The callers `kuna xrefs` lists for `callee`, by function name.
fn callers(binary: &std::path::Path, callee: &str, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["xrefs", binary.to_str().unwrap(), "--to", callee, "--json"];
    args.extend_from_slice(extra);
    let (stdout, stderr, rc) = common::run_kuna(&args);
    assert_eq!(rc, 0, "{stderr}\n{stdout}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    parsed["xrefs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| matches!(r["kind"].as_str(), Some("call" | "jump")))
        .filter_map(|r| r["from_function"]["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn every_case_body_callee_has_the_dispatcher_as_caller() {
    let dir = common::scratch_file("xrefs-switch-case", "dir");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("sw.c");
    std::fs::write(&source, SOURCE).unwrap();
    for cc in ["gcc", "clang"] {
        if process::optional_output(Command::new(cc).arg("--version")).is_none() {
            eprintln!("skipping {cc}: not installed");
            continue;
        }
        for opt in [&["-O0"][..], &["-O2", "-fno-inline"][..]] {
            let binary = dir.join(format!("sw-{cc}{}", opt[0]));
            process::required_output(Command::new(cc).args(opt).arg(&source).arg("-o").arg(&binary));
            for callee in ["fa", "fb", "fc", "fd", "fe"] {
                let found = callers(&binary, callee, &[]);
                assert!(
                    found.iter().any(|c| c == "dispatch"),
                    "{cc} {opt:?}: {callee} is called from a case body of dispatch; callers {found:?}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The fix on fixed bytes: gcc's `-O0` dispatch in `switchtable_gcc_x86_64`
/// (table base in the unscaled index slot, range check ten instructions up)
/// has its case callees' caller.
#[test]
fn a_far_dispatch_reaches_its_case_callees() {
    let binary = common::fixture("switchtable_gcc_x86_64");
    let path = std::path::Path::new(&binary);
    for callee in ["t_o0_0", "t_o0_1", "t_o0_2", "t_o0_3"] {
        assert_eq!(callers(path, callee, &[]), ["o0_dispatch"], "{callee}");
    }
}

/// Issue #1824 on fixed bytes (`switchflow_x86_64`): a table base hoisted above
/// an if/else `jmp`, the second of two switches on one base, a range check
/// twenty instructions up and one on a copy of the selector each give the case
/// callees their dispatcher, and a far check of another register, one a branch
/// bypasses, one a call separates from the index, and a base above a block
/// boundary under a check of another value give none.
#[test]
fn a_base_or_check_past_a_block_boundary_reaches_the_case_callees() {
    let binary = common::fixture("switchflow_x86_64");
    let path = std::path::Path::new(&binary);
    for (dispatcher, prefix) in [("hoisted", "t_h"), ("shared", "t_s2"), ("far_guard", "t_f"), ("far_copy", "t_c")] {
        for n in 0..4 {
            let callee = format!("{prefix}_{n}");
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for callee in ["t_o_0", "t_j_0", "t_x_0", "t_k_0"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}

/// Issue #1824's follow-up on fixed bytes (`switchflow2_x86_64`): a byte-index
/// switch after another switch on one base, and a dispatch block three
/// branches of an `&&` chain enter, give the case callees their dispatcher;
/// a byte table that skips a value, a check of another register, branches
/// into the block that do not all leave one run with one base, and a byte or
/// halfword table read at another scale than its width or sign-extended give
/// none.
#[test]
fn a_byte_index_table_or_a_block_one_run_enters_reaches_the_case_callees() {
    let binary = common::fixture("switchflow2_x86_64");
    let path = std::path::Path::new(&binary);
    for (dispatcher, prefix) in [("map_after", "t_m2"), ("chain", "t_c"), ("map_half", "t_h")] {
        for n in 0..4 {
            let callee = format!("{prefix}_{n}");
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for callee in ["t_p_0", "t_q_0", "t_w_0", "t_e_0", "t_s_0", "t_x_0", "t_y_0", "t_z_0", "t_l_0"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}

/// Issue #1824's second follow-up on fixed bytes (`switchflow3_x86_64`): a
/// range check against a register that holds one constant on every decoded
/// path gives the case callees their dispatcher, and a `jae` against it one
/// case fewer than a `ja`; an index built from
/// comparisons with no range check, a bound register that varies or comes
/// from an argument, a check of another register, and an index with a loaded
/// or branched-into part give none.
#[test]
fn a_register_bound_reaches_the_case_callees() {
    let binary = common::fixture("switchflow3_x86_64");
    let path = std::path::Path::new(&binary);
    for (dispatcher, prefix) in [("held", "t_h"), ("held_jae", "t_hj")] {
        for n in 0..4 {
            let callee = format!("{prefix}_{n}");
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for callee in ["t_hj_4", "t_r_0", "t_s_0", "t_v_0", "t_v_3", "t_w_0", "t_o_0", "t_t_0", "t_a_0", "t_l_0", "t_j_0"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}

/// Issue #1824's `bound_in_register` and `loop_ifelse_switch` as gcc 11,
/// clang 14, clang 21 and clang-cl build them, on fixed bytes
/// (`switchflow4_x86_64`): a range check above a check of another argument, a
/// range check on the way into a loop the dispatch heads, and a table base set
/// ahead of the loop give the case callees their dispatcher, and so does a
/// range check above a check of memory; a second check of a value computed
/// from the index, a base another decoded path sets differently or a call may
/// change, and a check wider than a table another table follows, give none. A `cmp $4,%dl; jb` into the
/// dispatch and a loop's head read through the check on the way in give the
/// callees their dispatcher; a check wider than a table whose follower only
/// the code naming its address shows gives none.
#[test]
fn a_check_or_a_base_on_the_way_into_a_loop_reaches_the_case_callees() {
    let binary = common::fixture("switchflow4_x86_64");
    let path = std::path::Path::new(&binary);
    let read = [
        ("chain_skip", "t_k"),
        ("chain_jmp", "t_c"),
        ("loop_base", "t_b"),
        ("loop_calls", "t_q"),
        ("chain_jb", "t_j"),
        ("chain_jb_next", "t_i"),
        ("loop_mask", "t_v"),
        ("chain_memory", "t_m"),
    ];
    for (dispatcher, prefix) in read {
        for n in 0..4 {
            let callee = format!("{prefix}_{n}");
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for callee in ["t_d_0", "t_d_1", "t_w_0", "t_y_0", "t_s_0", "t_p_0", "t_u_0"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}

/// Issue #2226 on fixed bytes (`byteguard_x86_64`): a byte or dword check of
/// the selector in eax, or two byte checks of a copy one each way, bound the
/// index the code recomputes in r9d, so its case callees have their
/// dispatcher although a check of another value sits nearer the jump, within
/// sixteen instructions or past them, and so do those of a table whose first
/// two entries no index reaches, and those of a table whose own check bounds
/// nothing under a count past the cap, read as before; a byte check
/// the biased value wraps, one of a 32-bit load, and one a path with another
/// index bypasses give none.
#[test]
fn a_check_of_the_index_value_in_another_register_reaches_the_case_callees() {
    let binary = common::fixture("byteguard_x86_64");
    let path = std::path::Path::new(&binary);
    for (dispatcher, p) in [("near_other", "no"), ("near_dword", "nd"), ("far_other", "fo"), ("two_sided", "ts")] {
        for n in 0..8 {
            let callee = format!("t_{p}_{n}");
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for n in 2..8 {
        let callee = format!("t_uh_{n}");
        assert_eq!(callers(path, &callee, &[]), ["unused_head"], "{callee}");
    }
    for n in 0..4 {
        let callee = format!("t_wo_{n}");
        assert_eq!(callers(path, &callee, &[]), ["wide_open"], "{callee}");
    }
    for callee in ["t_nw_0", "t_fw_0", "t_fp_0", "t_fj_0"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}

/// `near_other`'s jump lists its eight case bodies, not the 56 entries a
/// read sized by `cmp $0x40,%r11` ran on to through the tables after it.
#[test]
fn a_near_check_of_another_value_does_not_size_the_table() {
    let binary = common::fixture("byteguard_x86_64");
    let (stdout, stderr, rc) = common::run_kuna(&["xrefs", &binary, "--from", "0x100073", "--kind", "jump", "--json"]);
    assert_eq!(rc, 0, "{stderr}\n{stdout}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let mut to: Vec<u64> =
        parsed["xrefs"].as_array().unwrap().iter().filter_map(|r| r["to_address"].as_u64()).collect();
    to.sort_unstable();
    let want: Vec<u64> = (0..8).map(|i| 0x100077 + 7 * i).collect();
    assert_eq!(to, want);
}

/// Issue #1824's third follow-up on fixed bytes (`switchflow5_x86_64`): a
/// switch whose `default` body is also one of its own table's targets, entered
/// by the range check's `ja` and by the table jump right below it, gives the
/// case callees of the switch after that body's `&&` chain their dispatcher;
/// a run that loads that switch's base between the two, a run another branch
/// enters, and a case body that loads another base and jumps into the
/// `default` body give none.
#[test]
fn a_default_body_its_own_table_enters_reaches_the_case_callees() {
    let binary = common::fixture("switchflow5_x86_64");
    let path = std::path::Path::new(&binary);
    for (dispatcher, first) in [("shared_plain", 0x100380u64), ("shared_map", 0x1003c0)] {
        for n in 0..4 {
            let callee = format!("{:#x}", first + 0x10 * n);
            assert_eq!(callers(path, &callee, &[]), [dispatcher], "{callee}");
        }
    }
    for callee in ["0x100400", "0x100440", "0x100480"] {
        assert!(callers(path, callee, &[]).is_empty(), "{callee}");
    }
}
