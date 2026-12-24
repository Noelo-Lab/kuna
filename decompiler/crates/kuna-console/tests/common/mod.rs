/// The Linux host the C round trips build and run on (kuna-cli's copy).
#[allow(dead_code)]
#[path = "../../../kuna-cli/tests/common/linux_host.rs"]
pub mod linux_host;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The `go` on PATH as (major, minor), or None when there is none.
#[allow(dead_code)]
pub fn go_version() -> Option<(u32, u32)> {
    let output = Command::new("go")
        .args(["env", "GOVERSION"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut numbers = text[text.find("go1.")? + 2..].split(|c: char| !c.is_ascii_digit());
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

/// Whether a test that needs Go 1.`minor` or newer can run here.
#[allow(dead_code)]
pub fn go_at_least(test: &str, minor: u32) -> bool {
    let why = match go_version() {
        Some(found) if found >= (1, minor) => return true,
        Some((major, found)) => format!("needs Go 1.{minor}, found Go {major}.{found}"),
        None => "`go` not on PATH".to_string(),
    };
    skip_go(test, &why);
    false
}

/// A Go test that cannot run here skips, unless `KUNA_REQUIRE_GO` is set, as CI sets it.
#[allow(dead_code)]
pub fn skip_go(test: &str, why: &str) {
    let required = std::env::var_os("KUNA_REQUIRE_GO").is_some();
    assert!(!required, "{test}: {why}, and KUNA_REQUIRE_GO is set");
    eprintln!("{test}: skipping ({why})");
}

static NEXT_SCRATCH_ID: AtomicU64 = AtomicU64::new(0);

/// A unique generated-fixture path under cargo's own per-target scratch
/// directory, which is ignored and cleaned with the build.
pub fn scratch_file(stem: &str, extension: &str) -> PathBuf {
    let scratch_root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kuna-console");
    std::fs::create_dir_all(&scratch_root).expect("create test scratch directory");
    let id = NEXT_SCRATCH_ID.fetch_add(1, Ordering::Relaxed);
    scratch_root.join(format!("{stem}-{}-{id}.{extension}", std::process::id()))
}
