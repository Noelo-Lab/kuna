//! The C of an exported project for data accesses of Carmel's program memory.
use std::process::Command;

use kuna_decomp::kuna_codespace::definitions;

use crate::common;

const N: [u32; 2] = [0x2bec00; 2];
const RETURN: [u32; 2] = [0x2bd800, 0x2bec00];

/// `movp2d(*r0++, a0, pairs)`
fn to_data(pairs: u32) -> [u32; 2] {
    [0x880000 | pairs << 1, 0xc3e042]
}

/// `movd2p(a0, *r0++, pairs)`
fn to_code(pairs: u32) -> [u32; 2] {
    [0x900000 | pairs << 1, 0xc3c220]
}

/// `*r1++ = a0l`
const STORE_NEXT: [u32; 2] = [0x315220, 0x2bec00];

/// Select two copies in a raw image. The worker pool takes a located image
/// instead: give it an entry that calls both copies.
fn export(first: &[[u32; 2]], second: &[[u32; 2]], options: &[&str]) -> (String, String) {
    let mut code = [0x2bec00u32; 0x20];
    let located = options.contains(&"--jobs");
    let (start, next) = if located {
        // At 0x40 call 0x48, then at 0x42 call 0x54.
        code[..6].copy_from_slice(&[0x800008, 0xcf8200, 0x800012, 0xcf8200, 0x2bd800, 0x2bec00]);
        (8, 20)
    } else {
        (0, 0x10)
    };
    for (at, issues) in [(start, first), (next, second)] {
        code[at..at + 2 * issues.len()].copy_from_slice(issues.as_flattened());
    }
    let bytes = if located {
        crate::carmel_data::image_with_code(&crate::carmel_data::TABLE, &code)
    } else {
        code.iter().flat_map(|word| word.to_le_bytes().into_iter().take(3)).collect()
    };
    let file = common::scratch_file("carmel-codespace", if located { "abs" } else { "bin" });
    std::fs::write(&file, bytes).unwrap();
    let out = tempfile::tempdir().unwrap();
    let mut argv = vec!["decompile-project", file.to_str().unwrap(), "-o", out.path().to_str().unwrap()];
    if !located {
        argv.extend(["--raw-image", "--target", "Carmel:LE:24:default", "--base", "0x0", "--addr", "0x0", "--addr", "0x10"]);
    }
    argv.extend(options);
    let (stdout, stderr, status) = common::run_kuna(&argv);
    assert_eq!(status, 0, "{argv:?}\n{stderr}\n{stdout}");
    std::fs::remove_file(&file).unwrap();
    let mut texts = [String::new(), String::new()];
    let mut folders = vec![out.path().to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
            match entry.extension().and_then(|end| end.to_str()) {
                _ if entry.is_dir() => folders.push(entry),
                Some("c") => texts[0] += &std::fs::read_to_string(entry).unwrap(),
                Some("h") => texts[1] += &std::fs::read_to_string(entry).unwrap(),
                _ => {}
            }
        }
    }
    texts.into()
}

fn defined(c: &str, name: &str) -> usize {
    c.matches(&format!("\nunsigned long {name}(unsigned long n")).count() + c.matches(&format!("\nvoid {name}(unsigned long n")).count()
}

/// No pointer reaches the words, in any layout, and each function that the calls
/// need is defined once.
#[test]
fn a_copied_code_word_is_not_a_data_word_with_its_address() {
    let fetch = [to_data(1), N, N, RETURN];
    let patch = [to_code(1), N, N, RETURN];
    for options in [&[][..], &["--stream"], &["--jobs", "2"], &["--layout", "per-function"]] {
        let (c, h) = export(&fetch, &patch, options);
        // Two words are read, the odd one at the next address.
        assert_eq!(c.matches("= code_read(").count(), 2, "{options:?}: {c}");
        assert_eq!(c.lines().filter(|line| line.contains("= code_read(") && line.contains(" + 1")).count(), 1, "{options:?}: {c}");
        assert!(h.contains("extern void programCopyError(unsigned int reason);"), "{options:?}: {h}");
        // Both go back in one copy.
        assert_eq!(c.lines().filter(|line| line.trim_start().starts_with("code_write_pair(")).count(), 1, "{options:?}: {c}");
        assert!(!c.contains("undefined3 *") && !c.contains("(unsigned long *)") && !c.contains("code_write("), "{options:?}: {c}");
        for (name, times) in [("code_read", 1), ("code_write_pair", 1), ("code_write", 0)] {
            assert_eq!(defined(&c, name), times, "{options:?}: {name}: {c}");
            assert_eq!(h.matches(&format!(" {name}(unsigned long n")).count(), times, "{options:?}: {name}: {h}");
        }
        // The program's user supplies the copy of a pair.
        for copy in ["kuna_code_get_pair", "kuna_code_put_pair"] {
            assert_eq!(c.matches(&format!("extern void {copy}(")).count(), 1, "{options:?}: {copy}: {c}");
            assert!(!c.contains(&format!("\nvoid {copy}(")), "{options:?}: {copy}: {c}");
        }
        assert!(!c.contains("asm(") && !h.contains("asm("), "{options:?}: {h}\n{c}");
    }
}

/// A store of DATA in a slot of the copy is made before it, and does not get
/// between the two words of a pair.
#[test]
fn a_store_in_a_slot_stays_in_front_of_the_pair() {
    let late = [to_code(1), N, STORE_NEXT, RETURN];
    let (c, _) = export(&late, &[RETURN], &[]);
    let (body, _) = c.split_once("/* CODE words").unwrap_or_else(|| panic!("{c}"));
    let pair = body.find("code_write_pair(").unwrap_or_else(|| panic!("{c}"));
    let store = body.find("*a2 = ").unwrap_or_else(|| panic!("{c}"));
    assert!(store < pair, "{c}");
    assert!(!c.contains("code_read("), "{c}");
}

/// The two functions that a user supplies, for a memory of eight words: the words of
/// a pair are three of DATA. The address they get is even and has 24 bits.
const MODEL: &str = r#"
#include <stdint.h>
#include <stdio.h>
typedef uint16_t u16; typedef uint32_t u32;
static u32 memory[8];
static int copies, bad;
void kuna_code_get_pair(u16 *to, u32 n) {
  u32 even = memory[n & 6], odd = memory[(n & 6) + 1];
  bad |= n & 1 || n >> 24;
  copies++; to[0] = even; to[1] = (odd & 0xff) << 8 | even >> 16; to[2] = odd >> 8;
}
void kuna_code_put_pair(u32 n, const u16 *from) {
  bad |= n & 1 || n >> 24;
  copies++; memory[n & 6] = (u32)(from[1] & 0xff) << 16 | from[0]; memory[(n & 6) + 1] = (u32)from[2] << 8 | from[1] >> 8;
}
"#;

const CHECK: &str = r#"
int main(void) {
  const u32 start[8] = {0x123456, 0x89abcd, 0xffffff, 0, 0x800000, 0x7fffff, 0xff, 0xff00};
  int failures = 0;
#define SAME(got, want) do { if ((got) != (want)) { failures++; printf("line %d, word %d\n", __LINE__, i); } } while (0)
  for (int i = 0; i < 8; i++) {
    for (int k = 0; k < 8; k++) memory[k] = start[k];
    SAME(code_read(i), start[i]);
    /* The step behind the last word of CODE leads to the first. */
    SAME(code_read(0x1000000 + i), start[i]);
    /* The address and the value have bits above the word. */
    copies = 0;
    code_write(0x5a000000 | i, 0xa5000000 | (start[i] ^ 0xffffff));
    SAME(copies, 2);
    for (int k = 0; k < 8; k++) SAME(memory[k], k == i ? start[k] ^ 0xffffff : start[k]);
    for (int k = 0; k < 8; k++) memory[k] = start[k];
    copies = 0;
    code_write_pair(i & 6, 0xa5c0ffee, 0x5a0f1e2d);
    SAME(copies, 1);
    for (int k = 0; k < 8; k++) SAME(memory[k], k == (i & 6) ? 0xc0ffee : k == (i | 1) ? 0x0f1e2d : start[k]);
  }
  return failures != 0 || bad;
}
"#;

#[test]
fn the_functions_pack_a_pair_like_the_processor() {
    if common::process::optional_output(Command::new("cc").arg("--version")).is_none() {
        eprintln!("skipping: no host C compiler");
        return;
    }
    let c = definitions(["void code_write(KUNA_ANY_ARGS);"]).replace("unsigned long", "u32").replace("unsigned int", "u16");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("words.c"), format!("#define _CCARM\n{MODEL}{c}{CHECK}")).unwrap();
    let built = common::process::required_output(
        Command::new("cc").args(["-std=c99", "-o", "words", "words.c"]).current_dir(dir.path()),
    );
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let run = common::process::required_output(&mut Command::new(dir.path().join("words")));
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
}
