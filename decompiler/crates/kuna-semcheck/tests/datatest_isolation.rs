//! One datatest's `option` commands never reach the next datatest run in the
//! same process. `kuna-ppc32picimports-abi` ends on `option ppc32picimports
//! abi`, a load-time option the console exports to the environment; the runtime
//! test loads its first image before it sets the option itself, so a leak made
//! its first `check` agree in `corpus --jobs 1` and stay `UNKNOWN` in a worker
//! process of its own. Its own `[[test]]`, since it changes the environment and
//! the working directory: the scripts name their images from the repository root.

use std::path::PathBuf;

use kuna_decomp::kuna_loadoptions::EnvSnapshot;
use kuna_semcheck::{check_datatest, Options};

fn labels(test: &str) -> Vec<(String, String)> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
    std::env::set_current_dir(&repo).unwrap();
    let specs = repo.join("specs").to_string_lossy().into_owned();
    let path = repo.join("tests/stages").join(format!("{test}.xml"));
    let res = check_datatest(&path.to_string_lossy(), &[specs], &Options::default());
    assert_eq!(res.error, None, "{test}");
    res.reports.iter().map(|r| (r.function.clone(), r.verdict.label())).collect()
}

#[test]
fn a_datatest_does_not_load_under_the_previous_ones_options() {
    let env = EnvSnapshot::capture();
    let alone = labels("kuna-ppc32picimports-runtime");
    labels("kuna-ppc32picimports-abi");
    assert_eq!(EnvSnapshot::capture(), env, "a datatest's options stayed in the environment");
    assert_eq!(labels("kuna-ppc32picimports-runtime"), alone);
}
