//! TriCore sums, differences and absolute values: flags and saturation come from
//! the exact result, and packed lanes stay apart.
//! TC1.6.2 instruction set (volume 2); each result was also run on QEMU's tc37x.

#[path = "common/tricore.rs"]
mod cpu;

use cpu::Case;

#[rustfmt::skip]
const CASES: &[Case] = &[
    ("adds d2,d4,d5", &[0x0b, 0x54, 0x20, 0x20], &[("d4", 0x7fffffff), ("d5", 1)], &[("d2", 0x7fffffff)], "", "V SV AV SAV"),
    ("subs d2,d4,d5", &[0x0b, 0x54, 0xa0, 0x20], &[("d4", 0x80000000), ("d5", 1)], &[("d2", 0x80000000)], "", "V SV AV SAV"),
    ("adds.u d2,d4,d5", &[0x0b, 0x54, 0x30, 0x20], &[("d4", 0), ("d5", 0x21)], &[("d2", 0x21)], "", ""),
    ("adds.u d2,d4,d5", &[0x0b, 0x54, 0x30, 0x20], &[("d4", 0xffffffff), ("d5", 2)], &[("d2", 0xffffffff)], "", "V SV"),
    ("subs.u d2,d4,d5", &[0x0b, 0x54, 0xb0, 0x20], &[("d4", 1), ("d5", 2)], &[("d2", 0)], "", "V SV"),
    ("rsubs.u d2,d4,5", &[0x8b, 0x54, 0x60, 0x21], &[("d4", 6)], &[("d2", 0)], "", "V SV"),
    ("adds.h d2,d4,d5", &[0x0b, 0x54, 0x20, 0x26], &[("d4", 0x7fff8000), ("d5", 0x1ffff)], &[("d2", 0x7fff8000)], "", "V SV AV SAV"),
    ("adds.hu d2,d4,d5", &[0x0b, 0x54, 0x30, 0x26], &[("d4", 0xffff0001), ("d5", 0x10001)], &[("d2", 0xffff0002)], "", "V SV"),
    ("subs.hu d2,d4,d5", &[0x0b, 0x54, 0xb0, 0x26], &[("d4", 0x1ffff), ("d5", 0x20001)], &[("d2", 0xfffe)], "", "V SV"),
    ("add d2,d4,d5", &[0x0b, 0x54, 0x00, 0x20], &[("d4", 0x7fffffff), ("d5", 1)], &[("d2", 0x80000000)], "", "V SV AV SAV"),
    ("add d2,d4,d5", &[0x0b, 0x54, 0x00, 0x20], &[("d4", 0x80000000), ("d5", 0x80000000)], &[("d2", 0)], "", "V SV"),
    ("add d2,d4,d5", &[0x0b, 0x54, 0x00, 0x20], &[("d4", 0xffffffff), ("d5", 0xffffffff)], &[("d2", 0xfffffffe)], "", ""),
    ("sub d2,d4,d5", &[0x0b, 0x54, 0x80, 0x20], &[("d4", 1), ("d5", 0x80000000)], &[("d2", 0x80000001)], "", "V SV AV SAV"),
    ("sub.b d2,d4,d5", &[0x0b, 0x54, 0x80, 0x24], &[("d4", 0x5060708), ("d5", 0x1020309)], &[("d2", 0x40404ff)], "", ""),
    ("addc d2,d4,d5", &[0x0b, 0x54, 0x50, 0x20], &[("d4", 0x7fffffff), ("d5", 0)], &[("d2", 0x80000000)], "C", "V SV AV SAV"),
    ("subc d2,d4,d5", &[0x0b, 0x54, 0xd0, 0x20], &[("d4", 0), ("d5", 1)], &[("d2", 0xffffffff)], "C", ""),
    ("subx d2,d4,d5", &[0x0b, 0x54, 0xc0, 0x20], &[("d4", 5), ("d5", 3)], &[("d2", 2)], "", "C"),
    ("subx d2,d4,d5", &[0x0b, 0x54, 0xc0, 0x20], &[("d4", 3), ("d5", 5)], &[("d2", 0xfffffffe)], "", ""),
    ("absdif d2,d4,d5", &[0x0b, 0x54, 0xe0, 0x20], &[("d4", 0x80000000), ("d5", 0x7fffffff)], &[("d2", 0xffffffff)], "", "V SV"),
    ("absdif.h d2,d4,d5", &[0x0b, 0x54, 0xe0, 0x26], &[("d4", 0x50001), ("d5", 0x10009)], &[("d2", 0x40008)], "", ""),
    ("absdifs.h d2,d4,d5", &[0x0b, 0x54, 0xf0, 0x26], &[("d4", 0x80000001), ("d5", 0x7fff0003)], &[("d2", 0x7fff0002)], "", "V SV"),
    ("abss d2,d4", &[0x0b, 0x40, 0xd0, 0x21], &[("d4", 0x80000000)], &[("d2", 0x7fffffff)], "", "V SV AV SAV"),
    ("csubn d2,d3,d4,d5", &[0x2b, 0x54, 0x30, 0x23], &[("d3", 0), ("d4", 9), ("d5", 4)], &[("d2", 5)], "", ""),
    ("csubn d2,d3,d4,d5", &[0x2b, 0x54, 0x30, 0x23], &[("d3", 1), ("d4", 9), ("d5", 4)], &[("d2", 9)], "", ""),
    ("caddn d2,d3,d4,d5", &[0x2b, 0x54, 0x10, 0x23], &[("d3", 1), ("d4", 0x7fffffff), ("d5", 1)], &[("d2", 0x7fffffff)], "V", "V"),
    ("or.ge d2,d4,d5", &[0x0b, 0x54, 0xb0, 0x22], &[("d2", 0), ("d4", 1), ("d5", 2)], &[("d2", 0)], "", ""),
    ("xor.lt d2,d4,d5", &[0x0b, 0x54, 0x10, 0x23], &[("d2", 1), ("d4", 1), ("d5", 2)], &[("d2", 0)], "", ""),
    ("parity d2,d4", &[0x4b, 0x04, 0x20, 0x20], &[("d4", 0x1000100)], &[("d2", 0x1000100)], "", ""),
    ("lt.a d2,a4,a5", &[0x01, 0x54, 0x20, 0x24], &[("a4", 1), ("a5", 0x80000000)], &[("d2", 1)], "", ""),
];

#[test]
fn sums_saturate_and_flag_on_the_exact_result() {
    cpu::check(CASES, &[]);
}
