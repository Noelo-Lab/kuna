//! `--option outline report` lists each inlined copy of a helper with the
//! out-of-line twin it repeats, and a `--jobs 4` run lists the same ones.
//! Functions written alike that are not inline sites report nothing.
use crate::common;

use serde_json::Value;

fn reports_in(fixture: &str, jobs: &str) -> Vec<(String, String)> {
    let path = common::fixture(fixture);
    let (out, err, code) = common::run_kuna(&[
        "decompile-all", &path, "--json", "--no-vars", "--jobs", jobs,
        "--option", "protoorder", "off", "--option", "outline", "report",
    ]);
    assert_eq!(code, 0, "{err}");
    let doc: Value = serde_json::from_str(&out).expect("decompile-all JSON");
    let mut rows = Vec::new();
    for f in doc["functions"].as_array().unwrap() {
        for w in f["warnings"].as_array().into_iter().flatten() {
            let msg = w["message"].as_str().unwrap_or("");
            if msg.contains("outline report:") {
                rows.push((f["name"].as_str().unwrap().to_string(), msg.to_string()));
            }
        }
    }
    rows
}

fn reports(jobs: &str) -> Vec<(String, String)> {
    reports_in("outlinetwin_gcc_O2_x86_64", jobs)
}

#[test]
fn every_inline_site_is_reported_once_and_jobs_agree() {
    let serial = reports("1");
    let names: Vec<&str> = serial.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(names, ["site_a", "site_b", "site_c", "site_d"], "{serial:#?}");
    assert!(serial.iter().all(|r| r.1.contains("repeats clamp_mix at 0x1230: 114 ops")), "{serial:#?}");
    assert!(serial[3].1.contains("3 interleaved instructions"), "{serial:#?}");
    assert_eq!(reports("4"), serial);
}

#[test]
fn functions_written_alike_are_not_reported() {
    // get_hex/get_ip and int_user/ip_of share a lookup but tail-call different
    // functions; flush_all is down_all with one flag changed; mix_reg pushes a
    // register where mix_of pushes 0; fifo_close calls close_fd in the middle
    // of fifo_of's body; list_enabled tests one more flag in list_builtins'
    // loop; any_closed negates the flag any_open tests. ip_user and mix_user
    // hold copies, and so do user_call and w4, whose own instructions gcc
    // places inside the inlined body.
    let rows = reports_in("outlinetwin_siblings_gcc_O2_x86_64", "1");
    let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(names, ["ip_user", "mix_user", "user_call", "w4"], "{rows:#?}");
    assert!(rows[0].1.contains("repeats ip_of at 0x1420"), "{rows:#?}");
    assert!(rows[1].1.contains("repeats mix_of at 0x14e0"), "{rows:#?}");
    assert!(rows[2].1.contains("repeats helper_call at 0x1b10"), "{rows:#?}");
    assert!(rows[3].1.contains("repeats helper_loop at 0x1b80"), "{rows:#?}");
}
