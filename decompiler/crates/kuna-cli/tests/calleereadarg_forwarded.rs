//! A callee the callee-read rule takes past gcc's alignment pad (`push {r3,
//! r4, r5, lr}`) leaves the registers `passthrough` forwards to it to
//! `passthrough`, which forwards the float registers beside them as well
//! (cleanflight's `biquadFilterUpdate` handing `biquadFilterInit` all five),
//! and is not handed the padded register itself unless it may hand that on.
use crate::common;
use object::write::{Object, Symbol, SymbolSection};
use object::{
    Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};
use std::process::Command;

/// A Thumb hard-float object (Tag_ABI_VFP_args: VFP registers), GNU as for
/// cortex-m4 with fpv4-sp-d16:
///
/// ```text
/// init:    push {r3, r4, r5, lr}      @ gcc's alignment pad
///          vpush {d8}; mov r4, r0; vmov s16, r1; vmov.f32 s17, s1; mov r5, r2
///          vcvt.f32.u32 s16, s16; vmul.f32 s16, s16, s0; vmov.f32 s0, s16
///          bl sinf; vdiv.f32 s0, s0, s17; cmp r5, #1; bne 1f
///          vadd.f32 s0, s0, s0
/// 1:       vstr s0, [r4]; movs r3, #0; str r3, [r4, #4]
///          vpop {d8}; pop {r3, r4, r5, pc}
/// sinf:    vmul.f32 s0, s0, s0; bx lr
/// update:  push {r4, r5, r6, lr}; mov r4, r0; ldr r6, [r0, #4]; ldr r5, [r0, #8]
///          bl init; str r6, [r4, #4]; str r5, [r4, #8]; pop {r4, r5, r6, pc}
/// ```
fn image() -> Vec<u8> {
    thumb_object(
        &[
            0xb538, 0xed2d, 0x8b02, 0x4604, 0xee08, 0x1a10, 0xeef0, 0x8a60, 0x4615, 0xeeb8, 0x8a48,
            0xee28, 0x8a00, 0xeeb0, 0x0a48, 0xf000, 0xf80d, 0xee80, 0x0a28, 0x2d01, 0xd101, 0xee30,
            0x0a00, 0xed84, 0x0a00, 0x2300, 0x6063, 0xecbd, 0x8b02, 0xbd38, 0xee20, 0x0a00, 0x4770,
            0xb570, 0x4604, 0x6846, 0x6885, 0xf7ff, 0xffd9, 0x6066, 0x60a5, 0xbd70,
        ],
        &[
            ("init", 0x00, 0x3c),
            ("sinf", 0x3c, 0x06),
            ("update", 0x42, 0x12),
        ],
        true,
    )
}

/// A Thumb object of `code` with a Thumb function symbol per `(name, offset,
/// size)`, and the VFP-arguments build attribute when `hard_float`.
fn thumb_object(code: &[u16], symbols: &[(&str, u64, u64)], hard_float: bool) -> Vec<u8> {
    let mut object = Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
    let text = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
    let bytes: Vec<_> = code.iter().copied().flat_map(u16::to_le_bytes).collect();
    object.append_section_data(text, &bytes, 4);
    for &(name, value, size) in symbols {
        object.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: value + 1,
            size,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
    }
    if hard_float {
        let attributes =
            object.add_section(Vec::new(), b".ARM.attributes".to_vec(), SectionKind::Other);
        object.append_section_data(attributes, b"A\x11\0\0\0aeabi\0\x01\x07\0\0\0\x1c\x01", 1);
    }
    object.write().unwrap()
}

/// The arguments of the first call to `callee` in `text`.
fn arguments(text: &str, callee: &str) -> usize {
    let call = format!("{callee}(");
    let at = text.find(&call).unwrap_or_else(|| panic!("{text}")) + call.len();
    let (mut depth, mut count) = (0, 1);
    for c in text[at..].chars() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => break,
            ')' => depth -= 1,
            ',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

#[test]
fn a_forwarder_keeps_the_float_arguments_beside_the_registers_it_hands_on() {
    let path = common::scratch_file("calleereadarg-forwarded", "o");
    std::fs::write(&path, image()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", path.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let update = text
        .split("// Function: update @")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(arguments(update, "init"), 5, "{update}");
}

/// gcc's alignment pad lands the caller's `r3` in the callee's outgoing
/// stack-argument slot, so the callee's own recovery states `r3` as a
/// parameter (sqlite's `sqlite3KeyInfoAlloc(db, N, X)` recovers four). The
/// callee-read rule passes the `X` the callee reads, and `passthrough` must not
/// then hand the pad the caller's own `r3`: `multiSelectOrderByKeyInfo`
/// printed `sqlite3KeyInfoAlloc(db,N,1,a3)` and took two parameters it does not
/// have. GNU as for cortex-m4:
///
/// ```text
/// big:     adds r0, r0, r1; adds r0, r0, r2; adds r0, r0, r3
///          ldr r1, [sp]; adds r0, r0, r1; bx lr      @ reads a stack argument
/// alloc3:  push {r3, r4, r5, lr}                     @ gcc's alignment pad
///          mov r4, r1; mov r5, r2; adds r2, r1, r2; movs r3, #0; bl big
///          str r4, [r0]; str r5, [r0, #4]; pop {r3, r4, r5, pc}
/// mk2:     push {r4, lr}; mov r4, r1; ldr r0, [r0]; ldr r1, [r1]
///          movs r2, #1; add r1, r2; bl alloc3        @ alloc3(*p, *q + 1, 1)
///          movs r3, #0; str r3, [r4]; pop {r4, pc}
/// ```
fn pad_image() -> Vec<u8> {
    thumb_object(
        &[
            0x1840, 0x1880, 0x18c0, 0x9900, 0x1840, 0x4770, 0xb538, 0x460c, 0x4615, 0x188a, 0x2300,
            0xf7ff, 0xfff3, 0x6004, 0x6045, 0xbd38, 0xb510, 0x460c, 0x6800, 0x6809, 0x2201, 0x4411,
            0xf7ff, 0xffee, 0x2300, 0x6023, 0xbd10,
        ],
        &[
            ("big", 0x00, 0x0c),
            ("alloc3", 0x0c, 0x14),
            ("mk2", 0x20, 0x16),
        ],
        false,
    )
}

#[test]
fn a_padded_callee_is_not_handed_the_callers_own_pad_register() {
    let path = common::scratch_file("calleereadarg-padfwd", "o");
    std::fs::write(&path, pad_image()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", path.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mk2 = text
        .split("// Function: mk2 @")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(arguments(mk2, "alloc3"), 3, "{mk2}");
    assert_eq!(arguments(mk2, "mk2"), 2, "{mk2}");
}

/// gcc pads with `r3` whether or not it is an argument, so a padded callee
/// that still holds `r3` at a call may hand it on there: `fwd4(e, a, b, c)`
/// calls `inner4(e[0], a, b, c)` with `r2` and `r3` untouched, and `cf4` passes
/// its own `w` as `c`. Only a pad the callee overwrites before every call is
/// left out of `passthrough`. GNU as for cortex-m4 (gcc 14 -O2):
///
/// ```text
/// inner4:  mul r2, r3, r2; mla r0, r1, r0, r2; bx lr; nop
/// fwd4:    push {r3, r4, r5, lr}                     @ gcc's alignment pad
///          mov r4, r0; mov r5, r1; ldr r0, [r0]; bl inner4
///          ldr.w r3, [r4, r5, lsl #2]; add r0, r3; pop {r3, r4, r5, pc}
/// cf4:     ldr.w r1, [r0, r1, lsl #2]; adds r1, #2; beq 1f
///          push {r3, lr}; bl fwd4; adds r0, #1; pop {r3, pc}
/// 1:       mov.w r0, #-1; bx lr
/// ```
fn handed_image() -> Vec<u8> {
    thumb_object(
        &[
            0xfb03, 0xf202, 0xfb01, 0x2000, 0x4770, 0xbf00, 0xb538, 0x4604, 0x460d, 0x6800, 0xf7ff,
            0xfff4, 0xf854, 0x3025, 0x4418, 0xbd38, 0xf850, 0x1021, 0x3102, 0xd004, 0xb508, 0xf7ff,
            0xffef, 0x3001, 0xbd08, 0xf04f, 0x30ff, 0x4770,
        ],
        &[
            ("inner4", 0x00, 0x0c),
            ("fwd4", 0x0c, 0x14),
            ("cf4", 0x20, 0x18),
        ],
        false,
    )
}

#[test]
fn a_padded_callee_that_hands_r3_on_still_takes_the_callers_r3() {
    let path = common::scratch_file("calleereadarg-handed", "o");
    std::fs::write(&path, handed_image()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kuna"))
        .args(["decompile-all", path.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cf4 = text
        .split("// Function: cf4 @")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(arguments(cf4, "fwd4"), 4, "{cf4}");
    assert_eq!(arguments(cf4, "cf4"), 4, "{cf4}");
}

/// `ten` takes ten parameters, some of them on the stack. `stored` also stores each value it
/// passes, so its registers were refused and the list ended before the stack; `popped`
/// takes its last slot back into a register that it returns.
#[test]
fn a_stack_slot_the_callee_reads_is_an_argument() {
    for (fixture, callers) in [
        ("stack_arguments_x86_64.so", &["stored", "popped"][..]),
        ("stack_arguments_aarch64.so", &["stored"]),
    ] {
        let (text, err, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture)]);
        assert_eq!(code, 0, "{text}{err}");
        for caller in callers {
            let body = text.split(&format!("// Function: {caller} @")).nth(1).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(arguments(body, "ten"), 10, "{caller}: {body}");
        }
    }
}

/// `set` and `set_far` are variadic, so their own lists state every stack slot their
/// `va_arg`s can reach. What an earlier call was handed still lies in the ones a shorter
/// call does not fill, and `locals` keeps its own array there. AArch64's `set_far` has
/// eight named parameters and saves no register, so only the caller's stores tell.
#[test]
fn a_stack_slot_a_variadic_callee_could_reach_is_no_argument() {
    let decompile = |fixture: &str| {
        let (text, err, code) = common::run_kuna(&["decompile-all", &common::fixture(fixture)]);
        assert_eq!(code, 0, "{text}{err}");
        text
    };
    let body = |text: &str, name: &str| {
        text.split(&format!("// Function: {name} @")).nth(1).unwrap_or_else(|| panic!("{text}")).to_string()
    };
    let arm = decompile("stale_stack_arguments_armhf.so");
    let leftover = body(&arm, "leftover");
    assert_eq!(arguments(&leftover, "ten"), 10, "{leftover}");
    assert_eq!(arguments(&leftover, "set"), 3, "{leftover}");
    let second = leftover.split("set(").nth(2).map(|call| format!("set({call}")).unwrap_or_else(|| panic!("{leftover}"));
    assert_eq!(arguments(&second, "set"), 5, "{leftover}");
    assert_eq!(arguments(&body(&arm, "locals"), "set"), 3, "{arm}");
    let far = body(&decompile("stale_stack_arguments_aarch64.so"), "leftover_far");
    assert_eq!(arguments(&far, "twelve"), 12, "{far}");
    assert_eq!(arguments(&far, "set_far"), 9, "{far}");
}

/// `fail` is variadic and ends in a call that does not return, so the walk of its own entry
/// stops early. Handing its `va_list` on in `r9` would make `r8` and `r9` parameters of
/// `fail`, and then of `pop`, which sets neither.
#[test]
fn a_variadic_function_that_does_not_return_keeps_its_saved_registers() {
    let (text, err, code) =
        common::run_kuna(&["decompile-all", &common::fixture("variadic_error_win64.dll")]);
    assert_eq!(code, 0, "{text}{err}");
    let pop = text.split("// Function: pop @").nth(1).unwrap_or_else(|| panic!("{text}"));
    assert_eq!(arguments(pop, "pop"), 2, "{pop}");
    assert_eq!(arguments(pop, "fail"), 2, "{pop}");
}

/// `message` and `message_at` leave their named parameters in their registers for the call,
/// and `va_start` states how many there are.
#[test]
fn a_variadic_function_hands_its_named_registers_on() {
    let (text, err, code) =
        common::run_kuna(&["decompile-all", &common::fixture("variadic_registers_x86_64.so")]);
    assert_eq!(code, 0, "{text}{err}");
    for (caller, callee, count) in [("message", "format", 5), ("message_at", "format_at", 7)] {
        let body = text.split(&format!("// Function: {caller} @")).nth(1).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(arguments(body, callee), count, "{caller}: {body}");
    }
}
