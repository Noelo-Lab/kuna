//! `passthrough` on Cortex-M, in the callee-first order: a callee whose
//! recovered prototype names registers its body does not take still hands its
//! wrapper the registers it does take (ChibiOS `chCondWaitTimeout` over
//! `chCondWaitTimeoutS`, where both wrappers printed `(void)`).
use crate::common;

#[path = "common/arm_images.rs"]
mod arm_images;

/// clang 14 `thumbv7em-none-eabi`, `-mcpu=cortex-m4`:
///
/// ```text
/// sink5:     ldr r3,[sp]; adds r0,r0,r1; adds r0,r0,r3; bx lr
/// waitS:     push {r3,r4,r5,lr}; mov r4,r0; mov r5,r1; ldr r2,[r4];
///            ldr r3,[r4,#4]; movs r0,#7; mov r1,r5; bl sink5;
///            ldr r1,[r4,#8]; adds r0,r0,r1; pop {r3,r4,r5,pc}
/// wait:      push {r3,lr}; movs r3,#48; msr BASEPRI,r3; bl waitS;
///            movs r3,#0; msr BASEPRI,r3; pop {r3,pc}
/// wait_tail: b waitS
/// user:      push {r4,r5,r6,lr}; mov r4,r0; mov.w r1,#-1; bl wait;
///            mov r5,r0; mov r0,r4; movs r1,#5; bl wait_tail; add r0,r5;
///            pop {r4,r5,r6,pc}
/// ```
///
/// waitS reads r0 and r1; its alignment pad leaves r3 in sink5's stack
/// argument, so it is recovered with four parameters, which fill the register
/// file and name r2 and r3.
const CODE: &str = "009b4018c018704738b504460d462268636807202946fff7f3ffa168401838bd08b53023\
                    83f31188fff7eeff002383f3118808bde8e770b504464ff0ff31fff7efff054620460521\
                    fff7f4ff284470bd";

fn decompile_all(options: &[&str]) -> String {
    let code: Vec<u8> = (0..CODE.len()).step_by(2).map(|i| u8::from_str_radix(&CODE[i..i + 2], 16).unwrap()).collect();
    let functions = [(1, "sink5", 8), (9, "waitS", 24), (0x21, "wait", 20), (0x35, "wait_tail", 2), (0x37, "user", 26)];
    let path = common::scratch_file("passthrough-overstated", "elf");
    std::fs::write(&path, arm_images::elf(&code, &[(0, "$t")], &functions)).unwrap();
    let specs = common::repo_root().join("specs");
    let mut args = vec!["decompile-all", path.to_str().unwrap(), "--sleighpath", specs.to_str().unwrap()];
    args.extend_from_slice(options);
    let (out, err, status) = common::run_kuna(&args);
    assert_eq!(status, 0, "{err}\n{out}");
    out
}

/// The function `name` as printed, from its header comment to the next.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text.find(&format!("// Function: {name} @")).unwrap_or_else(|| panic!("no {name}:\n{text}"));
    let rest = &text[start + 1..];
    &text[start..start + 1 + rest.find("// Function:").unwrap_or(rest.len())]
}

/// How many parameters the printed function's own signature names.
fn params(function: &str) -> usize {
    let sig = function.lines().nth(1).unwrap_or_default();
    let list = &sig[sig.find('(').map_or(0, |i| i + 1)..sig.rfind(')').unwrap_or(0)];
    if list.is_empty() || list == "void" {
        0
    } else {
        list.split(',').count()
    }
}

#[test]
fn a_wrapper_passes_the_registers_an_overstated_callee_takes() {
    for options in [&[][..], &["--option", "protoorder", "off"]] {
        let text = decompile_all(options);
        let wait = function(&text, "wait");
        assert!(params(wait) == 2 && wait.contains("waitS(a0,a1);\n"), "{options:?}\n{text}");
        let tail = function(&text, "wait_tail");
        assert!(params(tail) == 2 && tail.contains("waitS(a0,a1); // tail-call"), "{options:?}\n{text}");
        assert!(!text.contains("waitS()"), "{options:?}\n{text}");
    }
    let text = decompile_all(&["--option", "passthrough", "off"]);
    assert!(function(&text, "wait").contains("waitS();\n"), "{text}");
}
