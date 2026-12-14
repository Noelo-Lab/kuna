//! `--option outline report` lists each inlined copy of a helper with the
//! out-of-line twin it repeats, and a `--jobs 4` run lists the same ones.
use crate::common;

use serde_json::Value;

fn reports(jobs: &str) -> Vec<(String, String)> {
    let path = common::fixture("outlinetwin_gcc_O2_x86_64");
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

#[test]
fn every_inline_site_is_reported_once_and_jobs_agree() {
    let serial = reports("1");
    let names: Vec<&str> = serial.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(names, ["site_a", "site_b", "site_c", "site_d"], "{serial:#?}");
    assert!(serial.iter().all(|r| r.1.contains("repeats clamp_mix at 0x1230: 114 ops")), "{serial:#?}");
    assert!(serial[3].1.contains("3 interleaved instructions"), "{serial:#?}");
    assert_eq!(reports("4"), serial);
}
