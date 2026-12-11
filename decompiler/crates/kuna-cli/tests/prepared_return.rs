use crate::common;

fn decompile_as(image: &str, function: &str, target: Option<&str>) -> String {
    let image = common::fixture(image);
    let mut args = vec!["decompile", &image, function];
    if let Some(target) = target {
        args.extend(["--target", target]);
    }
    let (out, err, rc) = common::run_kuna(&args);
    assert_eq!(rc, 0, "{function}\n{err}\n{out}");
    out
}

fn decompile(function: &str) -> String {
    decompile_as("preparedreturn_ppc32.so", function, None)
}

/// GCC's PPC32 stack-protector epilogue sets `r3` to the return value before
/// the canary test, and the failing arm calls a handler the image defines.
#[test]
fn a_return_value_is_no_argument_of_the_stack_protector_handler() {
    let out = decompile("sum");
    assert!(out.contains("    __stack_chk_fail_local(); // no-return\n"), "{out}");
    assert!(out.starts_with("int sum(int a0,unsigned int a1)\n"), "{out}");
}

/// The handler follows `twice`, and the call took its return value with it.
#[test]
fn a_function_before_the_handler_keeps_its_return_value() {
    let out = decompile("twice");
    assert!(out.starts_with("int twice(unsigned int a0)\n"), "{out}");
    assert!(out.contains("    __stack_chk_fail_local(); //"), "{out}");
    assert!(out.contains("  return (unsigned int)v3 + (unsigned int)v4;\n"), "{out}");
}

/// An e500 register is eight bytes and a call takes its low word: the value
/// the function returns is the wider one, and the word the call leaves is
/// joined with the half above it whether or not anything reads the whole.
#[test]
fn an_e500_word_in_a_wider_register_is_followed() {
    let e500 = Some("PowerPC:BE:32:e500");
    let out = decompile_as("preparedreturn_ppc32.so", "sum", e500);
    assert!(out.contains("    __stack_chk_fail_local(); // no-return\n"), "{out}");
    let out = decompile_as("preparedreturn_ppc32_calls.so", "early", e500);
    assert!(out.contains("  quiet();\n"), "{out}");
    let out = decompile_as("preparedreturn_ppc32_calls.so", "used", e500);
    assert!(out.contains("  return quiet(a0 * 3) + 1;\n"), "{out}");
    let out = decompile_as("preparedreturn_ppc32_calls.so", "reads", e500);
    assert!(out.contains("  take(a0 * 3);\n"), "{out}");
}
