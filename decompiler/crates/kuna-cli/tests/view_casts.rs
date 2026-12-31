//! Two functions that touch other members of one record each take it as a type of
//! their own. The call casts one to the other, and the exported project keeps its
//! meaning at -O2 without `-fno-strict-aliasing`.
use crate::common;
use common::process;
use crate::common::process::Capped;
use std::process::Command;

const RUNS: &str = "
#include <stdio.h>
#include <string.h>
int main(void) {
  static int m[24];
#define T(f) (memset(m, 0, sizeof m), m[4] = 7, ((int (*)(void *))f)(m))
  printf(\"%d %d %d %d\\n\", T(both), T(words), T(apart), T(same));
  return 0;
}
";

#[test]
fn a_record_is_cast_to_the_type_its_callee_takes() {
    let dir = common::scratch_file("viewcast", "dir");
    let (_, stderr, code) =
        common::run_kuna(&["decompile-project", &common::fixture("viewcast_x86_64"), "-o", dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{stderr}");
    let source = std::fs::read_to_string(dir.join("viewcast_x86_64.c")).unwrap();
    let header = std::fs::read_to_string(dir.join("viewcast_x86_64.h")).unwrap();
    // One record against another, and against the words the callee reads.
    assert!(source.contains("  poke((struct_"), "{source}");
    assert!(source.contains("  shift(&a0->field_0x0);"), "{source}");
    // `swap` was printed with the record its only caller passes, and that caller
    // was printed again without the cast to what `swap` had been.
    assert!(source.contains("  swap(a0);"), "{source}");
    // Two shorts over one int keep the type error.
    assert!(source.contains("  half(a0);"), "{source}");
    assert!(header.contains("} KUNA_ALIASED;"), "{header}");
    let source = source.replace("  half(a0);", "  half((void *)a0);");
    std::fs::write(dir.join("run.c"), format!("{source}struct_0 *cell;\n{RUNS}")).unwrap();
    for cc in ["gcc", "clang"] {
        if process::optional_output(Command::new(cc).arg("--version")).is_none() {
            continue;
        }
        for level in ["-O0", "-O2"] {
            let exe = dir.join("run");
            let out = Command::new(cc)
                .args(["-std=gnu11", "-w", level, "-Werror=incompatible-pointer-types", "-o"])
                .arg(&exe)
                .arg(dir.join("run.c"))
                .capped_output()
                .expect("spawn the C compiler");
            assert!(out.status.success(), "{cc} {level}: {}\n{source}", String::from_utf8_lossy(&out.stderr));
            let ran = process::required_output(&mut Command::new(&exe));
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "957 476 196618 436\n", "{cc} {level}\n{source}");
        }
    }
}
