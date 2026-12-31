//! TriCore circular addressing steps both ways, and SWAPMSK.W returns the old word.
//! TC1.6.2 instruction set (volume 2); each result was also run on QEMU's tc37x, except
//! the halfword-aligned wraps, which QEMU does not split.

#[path = "common/tricore.rs"]
mod cpu;

use cpu::Case;

const MEMORY: [u32; 8] = [
    0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444, 0x5555_5555, 0x6666_6666, 0x7777_7777, 0x8888_8888,
];

#[rustfmt::skip]
const CASES: &[Case] = &[
    ("ld.w d2,[a4+c]-4", &[0x29, 0x42, 0x3c, 0xf5], &[("a4", 0xd00000c0), ("a5", 0x180008)], &[("d2", 0x33333333), ("a5", 0x180004)], "", ""),
    ("ld.w d2,[a4+c]-4", &[0x29, 0x42, 0x3c, 0xf5], &[("a4", 0xd00000c0), ("a5", 0x180000)], &[("d2", 0x11111111), ("a5", 0x180014)], "", ""),
    ("ld.w d2,[a4+c]8", &[0x29, 0x42, 0x08, 0x05], &[("a4", 0xd00000c0), ("a5", 0x180014)], &[("d2", 0x66666666), ("a5", 0x180004)], "", ""),
    ("swapmsk.w [a4]4,e2", &[0x49, 0x42, 0x84, 0x08], &[("a4", 0xd00000c0), ("d2", 0x11223344), ("d3", 0xffff)], &[("d2", 0x22222222), ("0xd00000c4", 0x22223344)], "", ""),
    ("ld.w d2,[a4+c]-4", &[0x29, 0x42, 0x3c, 0xf5], &[("a4", 0xcfff80c0), ("a5", 0xfffc8004)], &[("d2", 0x22222222), ("a5", 0xfffc8000)], "", ""),
    ("ld.w d2,[a4+c]8", &[0x29, 0x42, 0x08, 0x05], &[("a4", 0xcfff00c8), ("a5", 0xfffcfff8)], &[("d2", 0x11111111), ("a5", 0xfffc0004)], "", ""),
    ("ld.w d2,[a4+c]8", &[0x29, 0x42, 0x08, 0x05], &[("a4", 0xcfff80c4), ("a5", 0x80087ffc)], &[("d2", 0x11111111), ("a5", 0x80088004)], "", ""),
    // An access that runs off the end wraps, also from a halfword-aligned index
    // (volume 1, figure 8). The length is a multiple of the access size, so the
    // index of the last element stays below 0x10000 in the longest buffer too.
    ("ld.w d2,[a4+c]4", &[0x29, 0x42, 0x04, 0x05], &[("a4", 0xd00000c0), ("a5", 0xfffcfffa)], &[("d2", 0x11110000), ("a5", 0xfffc0002)], "", ""),
    ("ld.d e2,[a4+c]8", &[0x29, 0x42, 0x48, 0x05], &[("a4", 0xd00000c0), ("a5", 0xfff8fff6)], &[("d2", 0x11110000), ("d3", 0x22221111), ("a5", 0xfff80006)], "", ""),
    ("ld.da a2,[a4+c]8", &[0x29, 0x42, 0xc8, 0x05], &[("a4", 0xd00000c0), ("a5", 0xfff8fff4)], &[("a2", 0), ("a3", 0x11111111), ("a5", 0xfff80004)], "", ""),
    ("st.d [a4+c]8,e2", &[0xa9, 0x42, 0x48, 0x05], &[("a4", 0xd00000c0), ("a5", 0xfff8fff6), ("d2", 0xaabbccdd), ("d3", 0x01234567)], &[("0xd00000c0", 0x4567aabb), ("0xd00000c4", 0x22220123)], "", ""),
];

#[test]
fn a_step_wraps_in_both_directions_in_a_buffer_of_any_length() {
    cpu::check(CASES, &MEMORY);
}
