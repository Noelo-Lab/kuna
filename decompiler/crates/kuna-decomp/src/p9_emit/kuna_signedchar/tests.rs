use super::*;

/// The targets whose C ABI makes plain `char` unsigned.
#[test]
fn plain_char_is_unsigned_on_arm_powerpc_and_risc_v() {
    for id in [
        "AARCH64:LE:64:v8A:default",
        "AARCH64:BE:64:v8A:default",
        "AARCH64:LE:32:ilp32:default",
        "AARCH64:LE:64:v8A:golang",
        "ARM:LE:32:v8:default",
        "ARM:LE:32:v7:default",
        "ARM:LE:32:v4t:apcs",
        "PowerPC:BE:32:default:default",
        "PowerPC:BE:64:A2ALT:elfv2",
        "PowerPC:LE:64:default:default",
        "RISCV:LE:64:RV64GC:gcc",
        "RISCV:LE:32:RV32GC:gcc",
    ] {
        assert!(plain_char_unsigned(id, false, false), "{id}");
    }
}

/// Apple's and Microsoft's ABIs keep plain `char` signed, and so do the other
/// processors.
#[test]
fn plain_char_stays_signed_elsewhere() {
    for id in [
        "AARCH64:LE:64:AppleSilicon:default",
        "AARCH64:LE:64:v8A:windows",
        "ARM:LE:32:v8:windows",
        "PowerPC:BE:32:default:macosx",
        "PowerPC:BE:32:default:windows",
        "x86:LE:64:default:gcc",
        "x86:LE:32:default:windows",
        "MIPS:BE:32:default:default",
        "sparc:BE:64:default:default",
        "68000:BE:32:default:default",
    ] {
        assert!(!plain_char_unsigned(id, false, false), "{id}");
    }
    assert!(!plain_char_unsigned("AARCH64:LE:64:v8A:default", true, false), "an Apple image");
    assert!(!plain_char_unsigned("ARM:LE:32:v7:default", true, false), "armv7 iOS");
}

/// A compiler spec that declares an unsigned `char` marks any target.
#[test]
fn the_compiler_spec_can_declare_an_unsigned_char() {
    assert!(plain_char_unsigned("Hexagon:LE:32:default:default", false, true));
    assert!(!plain_char_unsigned("Hexagon:LE:32:default:default", false, false));
}
