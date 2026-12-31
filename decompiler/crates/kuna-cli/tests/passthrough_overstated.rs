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
    let functions = [(1, "sink5", 8), (9, "waitS", 24), (0x21, "wait", 20), (0x35, "wait_tail", 2), (0x37, "user", 26)];
    decompile_image("passthrough-overstated", CODE, &[(0, "$t")], &functions, options)
}

fn decompile_image(name: &str, code: &str, modes: &[(u64, &str)], functions: &[(u64, &str, u64)], options: &[&str]) -> String {
    let code: Vec<u8> = (0..code.len()).step_by(2).map(|i| u8::from_str_radix(&code[i..i + 2], 16).unwrap()).collect();
    let path = common::scratch_file(name, "elf");
    std::fs::write(&path, arm_images::elf(&code, modes, functions)).unwrap();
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
    // Without the callee-first order the wrappers declare `unsigned int a0`, which
    // the batch casts to waitS's `unsigned int *`.
    for (options, call) in
        [(&[][..], "waitS(a0,a1);"), (&["--option", "protoorder", "off"][..], "waitS((unsigned int *)a0,a1);")]
    {
        let text = decompile_all(options);
        let wait = function(&text, "wait");
        assert!(params(wait) == 2 && wait.contains(&format!("{call}\n")), "{options:?}\n{text}");
        let tail = function(&text, "wait_tail");
        assert!(params(tail) == 2 && tail.contains(&format!("{call} // tail-call")), "{options:?}\n{text}");
        assert!(!text.contains("waitS()"), "{options:?}\n{text}");
    }
    let text = decompile_all(&["--option", "passthrough", "off"]);
    assert!(function(&text, "wait").contains("waitS();\n"), "{text}");
}

/// clang 14 `aarch64-linux-gnu` assembly of a gcc-style variadic callee and a
/// wrapper that tail-calls it, in an object file:
///
/// ```text
/// vfmt:  stp x29,x30,[sp,#-96]!; mov x29,sp; stp x1,x2,[sp,#40];
///        stp x3,x4,[sp,#56]; stp x5,x6,[sp,#72]; str x7,[sp,#88];
///        add x1,sp,#40; bl vsink; ldp x29,x30,[sp],#96; ret
/// vsink: ldrb w0,[x0]; ldr x1,[x1]; add x0,x0,x1; ret
/// ctx:   cbz x1,1f; cbz x0,1f; ldrb w0,[x0]; add x0,x0,x1; ret
///     1: mov x0,#0; b vfmt
/// user:  stp x29,x30,[sp,#-16]!; mov x29,sp; mov x1,#5; bl ctx;
///        mov x1,#7; bl vfmt; ldp x29,x30,[sp],#16; ret
/// ```
///
/// `vfmt` reads only `x0`; its register save stores `x1`..`x6` in pairs and
/// `x7` alone, so `vfmt` is recovered with eight parameters, a list that is no
/// arity claim. `ctx` passes `vfmt` nothing but `x0`.
const VARIADIC_A64: &str = "fd7bbaa9fd030091e18b02a9e39303a9e59b04a9e72f00f9e1a3009100000094fd7bc6a8c0035fd6\
                            00004039210040f90000018bc0035fd6\
                            a10000b4800000b4000040390000018bc0035fd6000080d200000014\
                            fd7bbfa9fd030091a10080d200000094e10080d200000094fd7bc1a8c0035fd6";

fn variadic_object() -> Vec<u8> {
    use object::write::{Object, Relocation, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags, SymbolKind, SymbolScope};
    let code: Vec<u8> =
        (0..VARIADIC_A64.len()).step_by(2).map(|i| u8::from_str_radix(&VARIADIC_A64[i..i + 2], 16).unwrap()).collect();
    let mut obj = Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
    let text = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    obj.append_section_data(text, &code, 4);
    let mut symbols = std::collections::BTreeMap::new();
    for (name, value, size) in [("vfmt", 0x00, 0x28), ("vsink", 0x28, 0x10), ("ctx", 0x38, 0x1c), ("user", 0x54, 0x20)] {
        let id = obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        symbols.insert(name, id);
    }
    let (call, jump) = (object::elf::R_AARCH64_CALL26, object::elf::R_AARCH64_JUMP26);
    for (offset, name, r_type) in [(0x1c, "vsink", call), (0x50, "vfmt", jump), (0x60, "ctx", call), (0x68, "vfmt", call)] {
        let relocation = Relocation { offset, symbol: symbols[name], addend: 0, flags: RelocationFlags::Elf { r_type } };
        obj.add_relocation(text, relocation).unwrap();
    }
    obj.write().unwrap()
}

#[test]
fn a_wrapper_passes_a_variadic_callee_none_of_the_registers_its_save_stores() {
    let path = common::scratch_file("passthrough-variadic-a64", "o");
    std::fs::write(&path, variadic_object()).unwrap();
    let specs = common::repo_root().join("specs");
    for options in [&[][..], &["--option", "protoorder", "off"]] {
        let mut args = vec!["decompile-all", path.to_str().unwrap(), "--sleighpath", specs.to_str().unwrap()];
        args.extend_from_slice(options);
        let (text, err, status) = common::run_kuna(&args);
        assert_eq!(status, 0, "{err}\n{text}");
        let ctx = function(&text, "ctx");
        assert!(params(ctx) == 2 && ctx.contains("return vfmt("), "{options:?}\n{text}");
        assert!(!ctx.contains(",a2") && !ctx.contains(",a6"), "{options:?}\n{text}");
    }
}

/// arm-none-eabi-gcc `-mcpu=cortex-a9 -marm -O2 -fno-optimize-sibling-calls`
/// (`pads`: `-mthumb -Os`), linked at 0:
///
/// ```c
/// int keeps(int a, int b, int c, int d, int *user) { volatile int k = d; *user = a + b + c; return k; }
/// int hands(int a, int b, int c, int d) { int t; return keeps(a, b, c, d, &t); }
/// int gap(int a, long long b, int c) { volatile int k = a; volatile long long m = b; use(&m); return k + c; }
/// int hands_gap(int a, int pad, long long b) { return gap(a, b, 7); }
/// int pads(int a, int b, int c, long long d) { sink(a + b + c); return d >> 3; }
/// int hands_pads(int a, int b, int c) { return pads(a, b, c, 5); }
/// ```
///
/// `keeps` only stores `d` in its frame, so its parameters are no arity claim.
/// In `gap`, r1 is the padding in front of `b`, and nothing touches it. `pads`
/// saves r3 to align its stack, in front of the 64-bit `d` on the stack.
const BEFORE_STACK: &str = "\
    38b50844dde90445104400f05ae8e00840ea457038bd000008d04de2010080e008c09de50200\
    80e004308de500008ce504009de508d08de21eff2fe104e02de514d04de20cc08de200c08de5\
    f1ffffeb14d08de204f09de404e02de514d04de204008de508008de2f820cde1170000eb0400\
    9de518309de5030080e014d08de204f09de404e02de50710a0e30cd04de200108de5efffffeb\
    0cd08de204f09de430402de90540a0e30cd04de20050a0e3f040cde1d1fffffa0cd08de23080\
    bde8ec3001e3013040e3000083e51eff2fe1001090e5f03001e3013040e30320a0e3001083e5\
    002080e51eff2fe1";

#[test]
fn a_call_that_fills_the_stack_argument_passes_the_registers_in_front_of_it() {
    let functions = [
        (0x1, "pads", 22),
        (0x18, "keeps", 36),
        (0x3c, "hands", 28),
        (0x58, "gap", 44),
        (0x84, "hands_gap", 28),
        (0xa0, "hands_pads", 32),
        (0xc0, "sink", 16),
        (0xd0, "use", 28),
    ];
    let text = decompile_image("passthrough-before-stack", BEFORE_STACK, &[(0, "$t"), (0x18, "$a")], &functions, &[]);
    let hands = function(&text, "hands");
    assert!(params(hands) == 4 && hands.contains("return keeps(a0,a1,a2,a3,"), "{text}");
    // A register the callee never touches, or only saves, is no argument.
    assert!(!function(&text, "hands_gap").contains("gap(a0,a1"), "{text}");
    let pads = function(&text, "hands_pads");
    assert!(params(pads) == 3 && !pads.contains("a3"), "{text}");
}
