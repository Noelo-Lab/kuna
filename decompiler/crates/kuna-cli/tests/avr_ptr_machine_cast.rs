//! A pointer into a space Kuna does not print as a host address converts to
//! the machine value the program holds, not to a truncated host pointer.
//!
//! The image is an AVR8 `lpm` loop over a 16-byte table at code byte 0x40.
//! `Z` is the byte-addressed `codebyte` pointer, a space other than the
//! default data space, and the guard tests bit 6 of the pointer value.  The
//! machine value of `Z` is its byte address in that space (0x40 onward).
//! `(unsigned short)Z` would truncate the host address of the table instead,
//! so the cast must be relative to the object: the machine value is the
//! table's address plus the distance from the table.

use std::process::Command;

use crate::common;

const IMAGE: [u8; 80] = [
    0xe0, 0xe4, 0xf0, 0xe0, 0x94, 0x91, 0xe6, 0xff, 0x01, 0xc0, 0x23, 0x95, 0x31, 0x96, 0x80, 0xe0,
    0xe0, 0x38, 0xf8, 0x07, 0xb9, 0xf7, 0x08, 0x95, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
];

/// The cast the printer emits for the guard, spelled against the object.
const MACHINE_CAST: &str = "(unsigned short)(((char *)Z - (char *)tbl) + 0x40)";

#[test]
fn a_codebyte_pointer_cast_uses_the_machine_address() {
    let path = common::scratch_file("avr-ptr-machine-cast", "bin");
    std::fs::write(&path, IMAGE).unwrap();
    let binary = path.to_string_lossy().into_owned();
    let sp = common::repo_root().join("specs");
    let sp = sp.to_str().unwrap();

    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile",
        &binary,
        "0x0",
        "--addr",
        "--raw-image",
        "--target",
        "avr8:LE:16:default:gcc",
        "--base",
        "0",
        "--assert",
        "data [codebyte,0x40] unsigned char tbl[16]",
        "--sleighpath",
        sp,
    ]);
    assert_eq!(code, 0, "decompile failed: {stderr}");
    assert!(
        stdout.contains(MACHINE_CAST),
        "the pointer-to-integer cast still converts the host pointer:\n{stdout}"
    );
    assert!(
        !stdout.contains("(unsigned short)Z &"),
        "the truncated host-pointer cast is still printed:\n{stdout}"
    );
    let _ = std::fs::remove_file(&path);

    // Run the printed expression itself: a pointer five bytes into the table
    // must read back as machine address 0x45.
    if Command::new("cc").arg("--version").output().is_err() {
        eprintln!("no C compiler; the printed expression is checked by spelling only");
        return;
    }
    let dir = std::env::temp_dir().join(format!("kuna-avr-ptr-cast-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = dir.join("roundtrip.c");
    let exe = dir.join("roundtrip");
    std::fs::write(
        &c,
        format!(
            "#include <stdio.h>\n\
             unsigned char tbl[16];\n\
             int main(void)\n{{\n\
             \x20 unsigned char *Z = tbl + 5;\n\
             \x20 printf(\"%u\\n\", {MACHINE_CAST});\n\
             \x20 return 0;\n}}\n"
        ),
    )
    .unwrap();
    let build = Command::new("cc")
        .args(["-std=gnu11", "-w", "-o"])
        .arg(&exe)
        .arg(&c)
        .output()
        .expect("spawn cc");
    assert!(
        build.status.success(),
        "the printed cast did not compile:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe).output().expect("run round trip");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "69");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The AVR8 `code` space is word-addressed.  A function pointer printed as
/// `target` is a host pointer; its machine value is a code word address, so the
/// same object-relative form must use the space's units, not bytes.
const CODE_IMAGE: [u8; 14] = [
    0xe0, 0xe8, 0xf0, 0xe0, 0x09, 0x95, 0xe7, 0xff, 0xfd, 0xcf, 0x32, 0x96, 0xfb, 0xcf,
];

#[test]
fn a_code_word_pointer_cast_uses_the_word_address() {
    let path = common::scratch_file("avr-code-ptr-cast", "bin");
    std::fs::write(&path, CODE_IMAGE).unwrap();
    let binary = path.to_string_lossy().into_owned();
    let sp = common::repo_root().join("specs");
    let sp = sp.to_str().unwrap();
    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile",
        &binary,
        "0x0",
        "--addr",
        "--raw-image",
        "--target",
        "avr8:LE:16:default:gcc",
        "--base",
        "0",
        "--define-function",
        "0x80=target",
        "--sleighpath",
        sp,
    ]);
    assert_eq!(code, 0, "decompile failed: {stderr}");
    let wanted = "(unsigned short)(((char *)Z - (char *)target) / 2 + 0x80)";
    assert!(stdout.contains(wanted), "code-space cast is not in space units:\n{stdout}");
    assert!(!stdout.contains("(unsigned short)Z &"), "{stdout}");
    let _ = std::fs::remove_file(&path);
    if Command::new("cc").arg("--version").output().is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("kuna-avr-code-cast-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = dir.join("roundtrip.c");
    let exe = dir.join("roundtrip");
    std::fs::write(
        &c,
        "#include <stdio.h>\nvoid target(void) {}\nint main(void)\n{\n  void *Z = (void *)target;\n  printf(\"%u\\n\", (unsigned short)(((char *)Z - (char *)target) / 2 + 0x80));\n  return 0;\n}\n",
    )
    .unwrap();
    let build = Command::new("cc")
        .args(["-std=gnu11", "-w", "-o"])
        .arg(&exe)
        .arg(&c)
        .output()
        .expect("spawn cc");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe).output().expect("run round trip");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "128");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The AVR8 `code` space with a nonzero distance: `Z` starts five words past
/// `target`, so the byte distance the host pointer prints (10) is divided by
/// the space's two-byte word before the object's address is added.
const CODE_OFFSET_IMAGE: [u8; 14] = [
    0xe5, 0xe8, 0xf0, 0xe0, 0x09, 0x95, 0xe7, 0xff, 0xfd, 0xcf, 0x32, 0x96, 0xfb, 0xcf,
];

#[test]
fn a_code_word_pointer_five_words_in_uses_the_word_distance() {
    let path = common::scratch_file("avr-code-offset-cast", "bin");
    std::fs::write(&path, CODE_OFFSET_IMAGE).unwrap();
    let binary = path.to_string_lossy().into_owned();
    let sp = common::repo_root().join("specs");
    let sp = sp.to_str().unwrap();
    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile", &binary, "0x0", "--addr", "--raw-image", "--target",
        "avr8:LE:16:default:gcc", "--base", "0",
        "--assert", "data [code,0x80] unsigned char obj[16]", "--sleighpath", sp,
    ]);
    assert_eq!(code, 0, "decompile failed: {stderr}");
    let wanted = "(unsigned short)(((char *)Z - (char *)obj) / 2 + 0x80)";
    assert!(stdout.contains(wanted), "the word distance is not scaled by the word size:\n{stdout}");
    assert!(!stdout.contains("((char *)Z - (char *)obj) + 0x80"), "{stdout}");
    let _ = std::fs::remove_file(&path);
    if Command::new("cc").arg("--version").output().is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("kuna-avr-code-offset-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = dir.join("roundtrip.c");
    let exe = dir.join("roundtrip");
    std::fs::write(
        &c,
        "#include <stdio.h>\nunsigned char obj[16];\nint main(void)\n{\n  void *Z = (char *)obj + 10;\n  printf(\"%u\\n\", (unsigned short)(((char *)Z - (char *)obj) / 2 + 0x80));\n  return 0;\n}\n",
    )
    .unwrap();
    let build = Command::new("cc")
        .args(["-std=gnu11", "-w", "-o"]).arg(&exe).arg(&c)
        .output().expect("spawn cc");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe).output().expect("run round trip");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "133");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same table walk preceded by an unrelated SRAM pointer: the argument in
/// `r25:r24` is copied to X, dereferenced with `ld`, and its bit 6 tested.  Only
/// a pointer formed from `tbl` is measured from `tbl`; the argument is not, so
/// its cast keeps the plain spelling.
const UNRELATED_IMAGE: [u8; 80] = [
    0xdc, 0x01, 0x3c, 0x91, 0xa6, 0xff, 0x33, 0x95, 0xe0, 0xe4, 0xf0, 0xe0, 0x94, 0x91, 0xe6, 0xff,
    0x01, 0xc0, 0x23, 0x95, 0x31, 0x96, 0x80, 0xe0, 0xe0, 0x38, 0xf8, 0x07, 0xb9, 0xf7, 0x83, 0x2d,
    0x08, 0x95, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10,
];

#[test]
fn an_unrelated_pointer_is_not_measured_from_the_object() {
    let path = common::scratch_file("avr-ptr-unrelated-cast", "bin");
    std::fs::write(&path, UNRELATED_IMAGE).unwrap();
    let binary = path.to_string_lossy().into_owned();
    let sp = common::repo_root().join("specs");
    let sp = sp.to_str().unwrap();
    let (stdout, stderr, code) = common::run_kuna(&[
        "decompile",
        &binary,
        "0x0",
        "--addr",
        "--raw-image",
        "--target",
        "avr8:LE:16:default:gcc",
        "--base",
        "0",
        "--assert",
        "data [codebyte,0x40] unsigned char tbl[16]",
        "--sleighpath",
        sp,
    ]);
    assert_eq!(code, 0, "decompile failed: {stderr}");
    assert!(stdout.contains(MACHINE_CAST), "the table pointer lost its machine value:\n{stdout}");
    assert!(
        stdout.contains("(unsigned short)R25R24 & 0x40"),
        "the unrelated argument is no longer a plain cast:\n{stdout}"
    );
    assert!(
        !stdout.contains("(char *)R25R24 - (char *)tbl"),
        "the unrelated argument is measured from tbl:\n{stdout}"
    );
    let _ = std::fs::remove_file(&path);
}
