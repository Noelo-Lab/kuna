//! Verified Go string inputs as one joined `string` parameter (`gostringargs`).

use crate::common;
use crate::common::linux_host::OnLinux;
use kuna_console::engine::bootstrap_from_object;
use kuna_console::ifacedecomp::{execute, register_decomp_commands, IfaceDecompData, DECOMPILE_MODULE};
use kuna_console::ifaceterm::ConsoleCommands;
use kuna_decomp::kuna_langfacet::LangFacet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}
fn projection() -> PathBuf {
    root().join("tests/fixtures/go-string-projection/amd64")
}
fn signatures() -> PathBuf {
    root().join("tests/fixtures/go-dwarf-signatures/compressed")
}
fn load(binary: &Path, grouped: bool) -> kuna_console::engine::ConsoleProgram {
    let mut program = bootstrap_from_object(binary.to_str().unwrap(), "",
        &[root().join("specs").display().to_string()]).unwrap();
    program.arch_mut().set_kuna_option("godwarfsig", "on").unwrap();
    program.arch_mut().set_kuna_option("gostringargs", if grouped { "on" } else { "off" }).unwrap();
    program.commit_pending_analysis().unwrap();
    program
}
fn decompile(binary: &Path, names: &[&str], grouped: bool, language: &str) -> Vec<String> {
    let mut commands = vec![format!("option outlang {language}")];
    let prefix = commands.len();
    for name in names {
        commands.extend([format!("load function {name}"), "decompile".into(), "print C".into()]);
    }
    let mut status = ConsoleCommands::into_status(commands);
    register_decomp_commands(&mut status);
    kuna_console::kuna_console::register_kuna_commands(&mut status);
    status.get_data_mut(DECOMPILE_MODULE).unwrap().as_any_mut()
        .downcast_mut::<IfaceDecompData>().unwrap().conf = Some(load(binary, grouped));
    for _ in 0..prefix {
        execute(&mut status);
        assert!(!status.inerror, "{}", status.optr);
    }
    names.iter().map(|name| {
        for _ in 0..2 {
            execute(&mut status);
            assert!(!status.inerror, "{name}: {}", status.optr);
        }
        let start = status.optr.len();
        execute(&mut status);
        assert!(!status.inerror, "{name}: {}", status.optr);
        status.optr[start..].trim().to_string()
    }).collect()
}

const GROUPED: &[&str] = &["main.Length", "main.ByteOr", "main.Forward", "main.FromPrefix",
    "main.FromOther", "main.HeaderData", "main.UnsafeFirst"];

#[test]
fn default_off_keeps_the_two_words() {
    let off = decompile(&projection(), &["main.Length", "main.Forward"], false, "go");
    assert!(off[0].contains("func Length(s_data *byte, s_len int64) int64"), "{}", off[0]);
    assert!(off[1].contains("return ByteOr(s_data,s_len,i,fallback)"), "{}", off[1]);
    let program = load(&projection(), false);
    assert!(program.arch().types().find_by_name("__kuna_go_string").unwrap().is_none());
}

#[test]
fn a_grouped_string_is_one_joined_parameter() {
    let program = load(&projection(), true);
    let arch = program.arch();
    let entry = program.lookup_symbol("main.ByteOr").unwrap();
    let pieces = arch.symboltab.function_proto_pieces_across_scopes(&entry).unwrap();
    assert_eq!(pieces.innames, ["s", "i", "fallback"]);
    assert_eq!(pieces.input_storage.len(), 1);
    let (slot, storage) = &pieces.input_storage[0];
    assert_eq!(*slot, 0);
    let ty = storage.type_.as_ref().unwrap();
    assert_eq!(ty.get_name(), "__kuna_go_string");
    assert_eq!(arch.types().kuna_lang_facet(ty.get_name()), Some(LangFacet::GoStringArgument));
    assert!(LangFacet::GoStringArgument.go_string_fields(ty).is_some());
    let join = arch.manage().find_join(storage.addr.get_offset()).unwrap();
    assert_eq!(join.num_pieces(), 2);
    for (index, register) in [b"RBX", b"RAX"].into_iter().enumerate() {
        let piece = join.get_piece(index as i32);
        let expected = arch.get_register_varnode(register).unwrap().get_addr();
        assert_eq!((piece.offset, piece.size), (expected.get_offset(), 8));
    }
    assert!(arch.symboltab.function_go_string_input(&entry).is_none());
}

#[test]
fn grouped_strings_print_go_string_syntax() {
    let on = decompile(&projection(), GROUPED, true, "go");
    let expect = [
        ("func Length(s string) int64", "return int64(len(s))"),
        ("func ByteOr(s string, i int64, fallback byte) byte",
            "return *(*byte)(unsafe.Add(unsafe.Pointer(unsafe.StringData(s)),i * 1))"),
        ("func Forward(s string, i int64, fallback byte) byte", "return ByteOr(s,i,fallback)"),
        ("func FromPrefix(s string, prefix int64, i int64, fallback byte) byte",
            "return ByteOr(*(*string)(unsafe.Pointer(&struct { data *byte; len int64 }{unsafe.StringData(s),prefix})),i,fallback)"),
        ("func FromOther(s string, i int64, fallback byte) byte", "return ByteOr(\"other\",i,fallback)"),
        ("func HeaderData(s string) uint64", "uint64(uintptr(unsafe.Pointer(unsafe.StringData(s))))"),
        ("func UnsafeFirst(s string) byte", "return *unsafe.StringData(s)"),
    ];
    for (body, (signature, line)) in on.iter().zip(expect) {
        assert!(body.contains(signature) && body.contains(line), "{body}");
        assert!(!body.contains("__kuna_go_string") && !body.contains("range") && !body.contains("unsafe.String("), "{body}");
    }
    let two = decompile(&signatures(), &["main.shiftedTwoStrings", "main.twoStringForward", "main.stringCount"], true, "go");
    assert!(two[0].contains("func shiftedTwoStrings(bias int64, a string, factor float64, b string) int64"), "{}", two[0]);
    assert!(two[1].contains("return twoStringBits(a,b)"), "{}", two[1]);
    assert!(two[2].contains("for ") && !two[2].contains("range"), "{}", two[2]);
}

#[test]
fn c_and_rust_print_the_struct() {
    let c = decompile(&projection(), &["main.FromPrefix", "main.FromOther"], true, "c");
    assert!(c[0].contains("uint1 main.FromPrefix(__kuna_go_string s,int8 prefix,int8 i,uint1 fallback)"), "{}", c[0]);
    assert!(c[0].contains("return main.ByteOr((__kuna_go_string)CONCAT88(prefix,s.str),i,fallback);"), "{}", c[0]);
    assert!(c[1].contains("(__kuna_go_string)CONCAT88(5,&dat_46dc92)"), "{}", c[1]);
    let rust = decompile(&projection(), &["main.Length"], true, "rust");
    assert!(rust[0].contains("unsafe fn main_Length(mut s: __kuna_go_string) -> i64"), "{}", rust[0]);
}

#[test]
fn malformed_and_unrelated_contracts_are_unchanged() {
    let names = ["main.rawStringWords", "main.stringWrongOrder", "main.stringShortPiece",
        "main.stringLookalike", "main.stringNameCollision", "main.threeStringPairs",
        "main.twoStringWrongKind", "main.fromWord", "main.mix", "main.scale"];
    for language in ["go", "c"] {
        assert_eq!(decompile(&signatures(), &names, false, language),
            decompile(&signatures(), &names, true, language), "{language}");
    }
    let explicit = ["main.ExplicitWords"];
    assert_eq!(decompile(&projection(), &explicit, false, "go"), decompile(&projection(), &explicit, true, "go"));
}

const NARROW: &[&str] = &["main.lenLow", "main.lenHigh", "main.dataByte", "main.straddle"];

#[test]
fn narrow_reads_of_a_string_word_compile_and_match_the_header() {
    let code = decompile(&signatures(), NARROW, true, "go");
    let expect = [
        "return int32(len(s))",
        "return uint32(uint64(len(s)) >> 0x20)",
        "return byte(uintptr(unsafe.Pointer(unsafe.StringData(s))))",
        "return func(value string) uint64 { return *(*uint64)(unsafe.Add(unsafe.Pointer(&value), 4)) }(s)",
    ];
    for (body, line) in code.iter().zip(expect) {
        assert!(body.contains(line) && !body.contains("s._") && !body.contains("s.str"), "{body}");
    }
    if !go_supports_string_data() { return; }
    let check = r#"
func header(data *byte, size int) string {
  return *(*string)(unsafe.Pointer(&struct { data *byte; len int }{data, size}))
}
func main() {
  backing := [4]byte{1, 2, 3, 4}
  for _, p := range []*byte{nil, &backing[0], &backing[3]} {
    for _, n := range []int{0, 3, 0x7fffffff, 0x80000000, 0x123456789a, -1} {
      s := header(p, n)
      bits := uint64(uintptr(unsafe.Pointer(p)))
      if lenLow(s) != int32(n) || lenHigh(s) != uint32(uint64(n)>>32) || dataByte(s) != byte(bits) ||
        straddle(s) != bits>>32|uint64(n)<<32 { panic(fmt.Sprint(p, n)) }
    }
  }
}
"#;
    let file = common::scratch_file("gostringargs-narrow", "go");
    std::fs::write(&file, format!("package main\nimport (\"fmt\"; \"unsafe\")\n{}\n{check}", code.join("\n"))).unwrap();
    let output = Command::new("go").arg("run").arg(&file).on_linux().output().unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr));
}

/// Go 1.20 added `unsafe.StringData`; older toolchains skip the native check.
fn go_supports_string_data() -> bool {
    let output = match Command::new("go").arg("version").on_linux().output() {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Go toolchain absent; native string check skipped");
            return false;
        }
        Err(error) => panic!("go: {error}"),
    };
    assert!(output.status.success());
    let version = String::from_utf8_lossy(&output.stdout).to_string();
    let minor = version.split_whitespace().nth(2)
        .and_then(|tag| tag.strip_prefix("go1."))
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok());
    if minor.is_some_and(|minor| minor >= 20) {
        return true;
    }
    eprintln!("{version}: no unsafe.StringData; native string check skipped");
    false
}

#[test]
fn grouped_go_compiles_and_matches_the_source() {
    if !go_supports_string_data() { return; }
    let code = decompile(&projection(), GROUPED, true, "go");
    let check = r#"
func refByteOr(s string, i int64, fallback byte) byte {
  if uint64(i) >= uint64(len(s)) { return fallback }
  return s[i]
}
func main() {
  backing := [8]byte{'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'}
  long := ""
  for i := 0; i < 300; i++ { long += string(rune('a' + i%26)) }
  inputs := []string{"", unsafe.String(&backing[3], 0), "\x00", "a\x00b", "\xff\xfe\xfd", "é",
    "héllo wörld\x00\xc3", long}
  for _, s := range inputs {
    if Length(s) != int64(len(s)) { panic("Length") }
    if HeaderData(s) != uint64(uintptr(unsafe.Pointer(unsafe.StringData(s))))^uint64(len(s)) { panic("HeaderData") }
    if len(s) != 0 && UnsafeFirst(s) != s[0] { panic("UnsafeFirst") }
    for i := int64(-2); i < int64(len(s))+3; i++ {
      if ByteOr(s, i, 91) != refByteOr(s, i, 91) || Forward(s, i, 92) != refByteOr(s, i, 92) { panic("ByteOr") }
      want := byte(93)
      if len(s) != 0 { want = refByteOr("other", i, 93) }
      if FromOther(s, i, 93) != want { panic("FromOther") }
      for prefix := int64(-1); prefix < int64(len(s))+2; prefix++ {
        want := byte(94)
        if uint64(prefix) <= uint64(len(s)) { want = refByteOr(s[:prefix], i, 94) }
        if FromPrefix(s, prefix, i, 94) != want { panic("FromPrefix") }
      }
    }
  }
}
"#;
    let file = common::scratch_file("gostringargs-native", "go");
    std::fs::write(&file, format!("package main\nimport \"unsafe\"\n{}\n{check}", code.join("\n"))).unwrap();
    let output = Command::new("go").arg("run").arg(&file).on_linux().output().unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr));
}
