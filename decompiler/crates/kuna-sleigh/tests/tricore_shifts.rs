//! TriCore packed and arithmetic shifts, with their carry and saturation.
//! TC1.6.2 instruction set (volume 2); each result was also run on QEMU's tc37x.

#[path = "common/tricore.rs"]
mod cpu;

use cpu::Case;

#[rustfmt::skip]
const CASES: &[Case] = &[
    ("sh.h d2,d4,d5", &[0x0f, 0x54, 0x00, 0x24], &[("d4", 0x80010003), ("d5", 0x1f)], &[("d2", 0x40000001)], "", ""),
    ("sh.h d2,d4,4", &[0x8f, 0x44, 0x00, 0x28], &[("d4", 0x12345678)], &[("d2", 0x23406780)], "", ""),
    ("sha.h d2,d4,-4", &[0x8f, 0xc4, 0x3f, 0x28], &[("d4", 0x80001230)], &[("d2", 0xf8000123)], "", ""),
    ("sha.h d2,d4,d5", &[0x0f, 0x54, 0x10, 0x24], &[("d4", 0x108000), ("d5", 0x1c)], &[("d2", 0x1f800)], "", ""),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x40000001), ("d5", 1)], &[("d2", 0x80000002)], "", "V SV AV SAV"),
    ("sha d2,d4,-1", &[0x8f, 0xf4, 0x3f, 0x20], &[("d4", 0x80000001)], &[("d2", 0xc0000000)], "", "C"),
    ("sha d2,d4,0", &[0x8f, 0x04, 0x20, 0x20], &[("d4", 0x80000001)], &[("d2", 0x80000001)], "C", "AV SAV"),
    ("shas d2,d4,2", &[0x8f, 0x24, 0x40, 0x20], &[("d4", 0x20000000)], &[("d2", 0x7fffffff)], "", "V SV AV SAV"),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0xc0000000), ("d5", 2)], &[("d2", 0x80000000)], "", "V SV"),
    ("addsc.at a2,a4,d4", &[0x01, 0x44, 0x20, 0x26], &[("a4", 0xd0001000), ("d4", 0xffffffc0)], &[("a2", 0xd0000ff8)], "", ""),
    // Counts of -32, -1, 0, 1 and 31.
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x80000001), ("d5", 0x20)], &[("d2", 0xffffffff)], "", "C"),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x80000001), ("d5", 0x3f)], &[("d2", 0xc0000000)], "", "C"),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x80000001), ("d5", 0x0)], &[("d2", 0x80000001)], "", "AV SAV"),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x80000001), ("d5", 0x1)], &[("d2", 0x2)], "", "C V SV"),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x40000000), ("d5", 0x1)], &[("d2", 0x80000000)], "", "V SV AV SAV"),
    ("sha d2,d4,d5", &[0x0f, 0x54, 0x10, 0x20], &[("d4", 0x7fffffff), ("d5", 0x1f)], &[("d2", 0x80000000)], "", "C V SV AV SAV"),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x80000001), ("d5", 0x20)], &[("d2", 0xffffffff)], "", ""),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x80000001), ("d5", 0x3f)], &[("d2", 0xc0000000)], "", ""),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x80000001), ("d5", 0x0)], &[("d2", 0x80000001)], "", "AV SAV"),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x80000001), ("d5", 0x1)], &[("d2", 0x80000000)], "", "V SV"),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x40000000), ("d5", 0x1)], &[("d2", 0x7fffffff)], "", "V SV AV SAV"),
    ("shas d2,d4,d5", &[0x0f, 0x54, 0x20, 0x20], &[("d4", 0x7fffffff), ("d5", 0x1f)], &[("d2", 0x7fffffff)], "", "V SV AV SAV"),
];

#[test]
fn shifts_use_the_signed_count_in_each_half() {
    cpu::check(CASES, &[]);
}
