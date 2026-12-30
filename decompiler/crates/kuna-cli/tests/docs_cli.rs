//! Validate the embedded manual through the CLI, including a relocated binary.

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;

use serde_json::Value;

mod common;
use common::repo_root;

const REQUIRED: [&str; 7] = ["cli", "options", "agents", "phases", "modes", "jvm", "options-jvm"];

// A concurrent fork can inherit the copy's writable descriptor until exec,
// causing the relocated executable to fail with ETXTBSY even after copy returns.
static PROCESS_SETUP: Mutex<()> = Mutex::new(());

fn spawn_docs(args: &[&str]) -> Child {
    let _setup = PROCESS_SETUP.lock().unwrap();
    Command::new(env!("CARGO_BIN_EXE_kuna"))
        .arg("docs")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kuna docs")
}

fn run_docs(args: &[&str]) -> Output {
    spawn_docs(args).wait_with_output().expect("wait for kuna docs")
}

fn docs(args: &[&str]) -> String {
    let output = run_docs(args);
    assert!(
        output.status.success(),
        "kuna docs {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 document")
}

fn index() -> Vec<Value> {
    serde_json::from_str(&docs(&["--json"])).expect("JSON topic list")
}

fn source(topic: &str) -> String {
    if topic == "options" {
        let out = Command::new(env!("CARGO_BIN_EXE_kuna"))
            .args(["catalog", "--markdown"])
            .output()
            .expect("run kuna catalog --markdown");
        assert!(out.status.success());
        return String::from_utf8(out.stdout).unwrap();
    }
    std::fs::read_to_string(repo_root().join(format!("docs/{topic}.md"))).unwrap()
}

fn assert_document(topic: &str, actual: &[u8]) {
    let expected = source(topic);
    let expected = expected.as_bytes();
    assert!(
        actual == expected,
        "stale embedded {topic}: {} bytes, expected {}; first difference at byte {}",
        actual.len(),
        expected.len(),
        actual
            .iter()
            .zip(expected)
            .position(|(a, b)| a != b)
            .unwrap_or(actual.len().min(expected.len()))
    );
}

#[test]
fn embedded_docs_match_the_files_on_disk() {
    for topic in REQUIRED {
        assert_document(topic, docs(&[topic]).as_bytes());
    }
}

#[test]
fn the_topics_an_agent_needs_are_embedded_in_priority_order() {
    let rows = index();
    let topics: Vec<_> = rows
        .iter()
        .map(|row| row["topic"].as_str().unwrap())
        .collect();
    assert!(topics.starts_with(&REQUIRED), "{topics:?}");
    for row in rows {
        assert!(!row["title"].as_str().unwrap().is_empty());
        assert!(!row["summary"].as_str().unwrap().is_empty());
        assert!(row["bytes"].as_u64().unwrap() > 1024);
    }
}

#[test]
fn the_option_catalog_arrives_whole() {
    let catalog = docs(&["options"]);
    assert!(catalog.contains("## Symptom index"));
    assert!(catalog.lines().count() > 900);
}

#[test]
fn the_list_is_one_line_per_topic() {
    let list = docs(&[]);
    let lines: Vec<_> = list.lines().collect();
    let rows = index();
    assert_eq!(lines.len(), rows.len());
    for (line, row) in lines.iter().zip(rows) {
        assert_eq!(line.split_whitespace().next(), row["topic"].as_str());
        assert!(line.contains(row["summary"].as_str().unwrap()), "{line}");
    }
}

#[test]
fn the_json_list_is_the_documented_shape() {
    for row in index() {
        let object = row.as_object().expect("topic object");
        let keys: Vec<_> = object.keys().map(String::as_str).collect();
        assert_eq!(keys, ["topic", "title", "summary", "bytes"]);
        let topic = row["topic"].as_str().unwrap();
        assert_eq!(row["bytes"].as_u64(), Some(docs(&[topic]).len() as u64));
    }
}

#[test]
fn all_concatenates_every_document_verbatim() {
    let all = docs(&["--all"]);
    for topic in REQUIRED {
        assert!(
            all.contains(source(topic).trim_end_matches('\n')),
            "missing {topic}"
        );
        assert!(
            all.contains(&format!("docs/{topic}.md")),
            "missing {topic} label"
        );
    }
}

#[test]
fn an_unknown_topic_is_a_usage_error_that_names_the_real_ones() {
    let output = run_docs(&["xrefs"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    for topic in REQUIRED {
        assert!(stderr.contains(topic), "{stderr}");
    }
}

#[test]
fn the_binary_carries_its_docs_out_of_the_repo() {
    let sandbox = std::env::temp_dir().join(format!("kuna_docs_norepo_{}", std::process::id()));
    std::fs::create_dir(&sandbox).expect("create sandbox");
    let exe = sandbox.join("kuna");
    let child = {
        let _setup = PROCESS_SETUP.lock().unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_kuna"), &exe).expect("copy kuna");
        make_executable(&exe);
        Command::new(&exe)
            .current_dir(&sandbox)
            .args(["docs", "cli"])
            .env_remove("KUNA_SPECS")
            .env_remove("SLEIGHHOME")
            .env_remove("KUNA_DECOMP_DBG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run relocated kuna")
    };
    let output = child.wait_with_output().expect("wait for relocated kuna");
    let file_count = std::fs::read_dir(&sandbox).unwrap().count();
    std::fs::remove_dir_all(&sandbox).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_document("cli", &output.stdout);
    assert_eq!(file_count, 1, "docs left files behind");
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

#[test]
fn a_reader_that_walks_away_is_not_a_panic() {
    let mut child = spawn_docs(&["--all"]);
    drop(child.stdout.take().expect("stdout pipe"));
    let output = child.wait_with_output().expect("wait for kuna");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(
        output.status.success(),
        "exited {:?}: {stderr}",
        output.status.code()
    );
}
