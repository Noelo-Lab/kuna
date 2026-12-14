//! (kuna, issue #1971) A one-byte function has a `--define-function` spelling,
//! two in fact (`S-S` and `S+1`), and a boundaries file that does not parse is
//! refused with every bad line and the spellings a line may take.

use crate::common;

const PE: &str = "pe_addrtaken_x86_64.exe";

fn size_of(stdout: &str, name: &str) -> u64 {
    let doc: serde_json::Value = serde_json::from_str(stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    let row = doc["functions"]
        .as_array()
        .expect("functions array")
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no {name} record: {doc}"));
    row["size"].as_u64().expect("size")
}

#[test]
fn a_one_byte_function_has_a_spelling() {
    let pe = common::fixture(PE);
    for spelling in ["0x140001030-0x140001030=one", "0x140001030+1=one", "140001030+0x1=one"] {
        let (stdout, stderr, code) =
            common::run_kuna(&["functions", &pe, "--json", "--define-function", spelling]);
        assert_eq!(code, 0, "{spelling}: {stderr}");
        assert_eq!(size_of(&stdout, "one"), 1, "{spelling}");
    }
    let (stdout, stderr, code) =
        common::run_kuna(&["functions", &pe, "--json", "--define-function", "0x140001040+18=sized"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(size_of(&stdout, "sized"), 18);
}

#[test]
fn a_bad_boundaries_file_names_each_bad_line_and_the_spellings() {
    let pe = common::fixture(PE);
    let bounds = common::scratch_file("bounds", "txt");
    std::fs::write(
        &bounds,
        "0x140001000-0x140001010\n0x140001040 0x140001052\n0x140001030-0x140001030\n0x140001060-0x140001050\n",
    )
    .unwrap();
    let path = bounds.display().to_string();
    let (_, stderr, code) =
        common::run_kuna(&["functions", &pe, "--define-function", &format!("@{path}")]);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains(&format!(
            "error: --define-function @{path}: 2 of 4 declarations do not parse, so none was applied:\n  \
             {path}:2: \"0x140001040 0x140001052\": \"0x140001040 0x140001052\" is two words; write \
             0x140001040-0x140001052 if 0x140001052 is the exclusive end, or 0x140001040+0x140001052 if \
             it is the size\n  {path}:4: \"0x140001060-0x140001050\": end 0x140001050 is below start \
             0x140001060\neach line is START, START-END"
        )),
        "{stderr}"
    );
}
