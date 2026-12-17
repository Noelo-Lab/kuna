//! (kuna `crtnames`) Name the C library's string and memory routines by what they do.
//!
//! A compiler newer than the fingerprint table, or a routine whose jump table hides
//! its body from a fingerprint, leaves `strcpy` and `memcpy` unnamed. Each is a leaf
//! with a loop, and its whole effect is a return value and the bytes it writes. So a
//! function of that shape is run ([`super::kuna_pcodevm`]) on a fixed set of
//! [`vectors`], and one that does on every vector exactly what one [`ROUTINES`] entry
//! specifies, and what no other entry does, has its name. The vectors put strings
//! against the end of a page, differ after a terminator or by a high bit, and fill
//! every register and argument the routine does not take with changing garbage. One
//! that reads a variable of the image (the runtime picks its vector loops by one) is
//! run again with other values in it, so that a program's copy loop with a mode or a
//! key is not taken for `strcpy`.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_sleigh::loadimage::ImageBytes;
use kuna_sleigh::sleigh::Sleigh;

use super::extent::Step;
use super::kuna_insnmemo::InsnMemo;
use super::kuna_pcodevm::{Image, Machine, Memory, Stop};

const PAGE: u64 = 0x1000;
/// The mapped bytes of an area: the end of its page.
const AREA: usize = 0x400;
/// Two areas for the arguments and the stack, with an unmapped page around each, and
/// the two of the [`long_vectors`].
const PAGES: u64 = 32;
/// Units in the longest string: more than a buffer a program's own copy stops at.
const LONG: u64 = 4200;
/// P-code operations the first vector may take. Each later one may take as many more, up
/// to [`LAST_BUDGET`]: a loop without an end stops at the first, and the search for a
/// character of a set takes the product of two lengths.
const BUDGET: u32 = 40_000;
const LAST_BUDGET: u32 = 500 * BUDGET;
/// More instructions than any routine of the set has.
const MAX_BODY: usize = 1024;

/// More bytes than `__security_check_cookie` has.
const CHECK: u64 = 0x30;

/// What the variables of the image are tried as, besides the constants the function
/// compares with: on every [`STRIDE`]th vector, and mixed on the [`more_vectors`].
const STATES: &[u64] = &[0, 1, 2, 3, 5, 0x20, 0x0101_0101_0101_0101, u64::MAX];
const STRIDE: usize = 11;

/// What a routine returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Returned {
    Value(u64),
    /// An `int` of which only the sign is specified.
    Sign(std::cmp::Ordering),
}

/// A routine's result, and for one that writes its effect on memory, or `None` where C
/// leaves the call undefined: an unterminated string, an access past a buffer, or an
/// overlap.
#[derive(Clone, Copy)]
enum Effect {
    Reads(fn(&Memory, [u64; 3]) -> Option<Returned>),
    Writes(fn(&mut Memory, [u64; 3]) -> Option<Returned>),
}
use Effect::{Reads, Writes};

/// The name, how many of the first arguments are pointers, and the effect. `memmove` is
/// `memcpy`, as in the table: the runtime has one body for both.
const ROUTINES: &[(&str, usize, Effect)] = &[
    ("strlen", 1, Reads(|m, [s, ..]| length(m, s, 1, u64::MAX).map(Returned::Value))),
    ("wcslen", 1, Reads(|m, [s, ..]| length(m, s, 2, u64::MAX).map(Returned::Value))),
    ("strnlen", 1, Reads(|m, [s, n, _]| length(m, s, 1, n).map(Returned::Value))),
    ("wcsnlen", 1, Reads(|m, [s, n, _]| length(m, s, 2, n).map(Returned::Value))),
    ("strcpy", 2, Writes(|m, [d, s, _]| append(m, d, d, s, 1, u64::MAX))),
    ("wcscpy", 2, Writes(|m, [d, s, _]| append(m, d, d, s, 2, u64::MAX))),
    ("strcat", 2, Writes(|m, [d, s, _]| append(m, d, d + length(m, d, 1, u64::MAX)?, s, 1, u64::MAX))),
    ("wcscat", 2, Writes(|m, [d, s, _]| append(m, d, d + 2 * length(m, d, 2, u64::MAX)?, s, 2, u64::MAX))),
    ("strncat", 2, Writes(|m, [d, s, n]| append(m, d, d + length(m, d, 1, u64::MAX)?, s, 1, n))),
    ("wcsncat", 2, Writes(|m, [d, s, n]| append(m, d, d + 2 * length(m, d, 2, u64::MAX)?, s, 2, n))),
    ("strncpy", 2, Writes(|m, [d, s, n]| pad_copy(m, d, s, n, 1))),
    ("wcsncpy", 2, Writes(|m, [d, s, n]| pad_copy(m, d, s, n, 2))),
    ("strcmp", 2, Reads(|m, [a, b, _]| compare(m, a, b, u64::MAX, 1))),
    ("wcscmp", 2, Reads(|m, [a, b, _]| compare(m, a, b, u64::MAX, 2))),
    ("strncmp", 2, Reads(|m, [a, b, n]| compare(m, a, b, n, 1))),
    ("wcsncmp", 2, Reads(|m, [a, b, n]| compare(m, a, b, n, 2))),
    ("strchr", 1, Reads(|m, [s, c, _]| find(m, s, c & 0xff, 1, false))),
    ("wcschr", 1, Reads(|m, [s, c, _]| find(m, s, wide(c)?, 2, false))),
    ("strrchr", 1, Reads(|m, [s, c, _]| find(m, s, c & 0xff, 1, true))),
    ("wcsrchr", 1, Reads(|m, [s, c, _]| find(m, s, wide(c)?, 2, true))),
    ("strstr", 2, Reads(|m, [s, t, _]| search(m, s, t, 1))),
    ("wcsstr", 2, Reads(|m, [s, t, _]| search(m, s, t, 2))),
    ("strspn", 2, Reads(|m, [s, set, _]| span(m, s, set, 1, true).map(Returned::Value))),
    ("wcsspn", 2, Reads(|m, [s, set, _]| span(m, s, set, 2, true).map(Returned::Value))),
    ("strcspn", 2, Reads(|m, [s, set, _]| span(m, s, set, 1, false).map(Returned::Value))),
    ("wcscspn", 2, Reads(|m, [s, set, _]| span(m, s, set, 2, false).map(Returned::Value))),
    ("strpbrk", 2, Reads(|m, [s, set, _]| first_of(m, s, set, 1))),
    ("wcspbrk", 2, Reads(|m, [s, set, _]| first_of(m, s, set, 2))),
    ("memcpy", 2, Writes(|m, [d, s, n]| if apart(d, n, s, n) { transfer(m, d, s, n) } else { None })),
    (
        "memset",
        1,
        Writes(|m, [d, c, n]| {
            m.get_mut(d, usize::try_from(n).ok()?)?.fill(c as u8);
            Some(Returned::Value(d))
        }),
    ),
    (
        "memcmp",
        2,
        Reads(|m, [a, b, n]| {
            let n = usize::try_from(n).ok()?;
            Some(Returned::Sign(m.get(a, n)?.cmp(m.get(b, n)?)))
        }),
    ),
    (
        "memchr",
        1,
        Reads(|m, [s, c, n]| {
            let at = m.get(s, usize::try_from(n).ok()?)?.iter().position(|&b| b == c as u8);
            Some(Returned::Value(at.map_or(0, |at| s + at as u64)))
        }),
    ),
];

fn unit(m: &Memory, at: u64, width: u64) -> Option<u64> {
    m.get(at, width as usize).map(|bytes| bytes.iter().rev().fold(0, |value, &b| value << 8 | u64::from(b)))
}

/// The `wchar_t` in an argument, or `None` for an `int` that holds none.
fn wide(c: u64) -> Option<u64> {
    (c as u32 <= 0xffff).then_some(c & 0xffff)
}

fn length(m: &Memory, s: u64, width: u64, limit: u64) -> Option<u64> {
    let mut n = 0;
    while n < limit && unit(m, s + n * width, width)? != 0 {
        n += 1;
    }
    Some(n)
}

/// Whether two ranges share no byte.
fn apart(a: u64, a_size: u64, b: u64, b_size: u64) -> bool {
    a.saturating_add(a_size) <= b || b.saturating_add(b_size) <= a
}

fn transfer(m: &mut Memory, to: u64, from: u64, size: u64) -> Option<Returned> {
    let bytes = m.get(from, usize::try_from(size).ok()?)?.to_vec();
    m.get_mut(to, bytes.len())?.copy_from_slice(&bytes);
    Some(Returned::Value(to))
}

/// Copy the string `s`, at most `limit` units of it, and a terminator to `to`.
fn append(m: &mut Memory, result: u64, to: u64, s: u64, width: u64, limit: u64) -> Option<Returned> {
    let size = length(m, s, width, limit)? * width;
    if !apart(result, to - result + size + width, s, size + width) {
        return None;
    }
    transfer(m, to, s, size)?;
    m.get_mut(to + size, width as usize)?.fill(0);
    Some(Returned::Value(result))
}

fn pad_copy(m: &mut Memory, d: u64, s: u64, n: u64, width: u64) -> Option<Returned> {
    let copied = length(m, s, width, n)? * width;
    let total = n.checked_mul(width)?;
    if !apart(d, total, s, copied + width) {
        return None;
    }
    m.get_mut(d, usize::try_from(total).ok()?)?.fill(0);
    transfer(m, d, s, copied)
}

fn compare(m: &Memory, a: u64, b: u64, limit: u64, width: u64) -> Option<Returned> {
    let mut n = 0;
    while n < limit {
        let (x, y) = (unit(m, a + n * width, width)?, unit(m, b + n * width, width)?);
        if x != y || x == 0 {
            return Some(Returned::Sign(x.cmp(&y)));
        }
        n += 1;
    }
    Some(Returned::Sign(std::cmp::Ordering::Equal))
}

fn find(m: &Memory, s: u64, c: u64, width: u64, last: bool) -> Option<Returned> {
    let mut found = 0;
    for n in 0..=length(m, s, width, u64::MAX)? {
        let at = s + n * width;
        if unit(m, at, width)? == c {
            found = at;
            if !last {
                break;
            }
        }
    }
    Some(Returned::Value(found))
}

fn search(m: &Memory, s: u64, t: u64, width: u64) -> Option<Returned> {
    let (n, size) = (length(m, s, width, u64::MAX)?, (length(m, t, width, u64::MAX)? * width) as usize);
    let t = m.get(t, size)?;
    let at = (0..=n).map(|n| s + n * width).find(|&at| m.get(at, size) == Some(t));
    Some(Returned::Value(at.unwrap_or(0)))
}

/// How many units at `s` are in the string `set`, or with `inside` false are not.
fn span(m: &Memory, s: u64, set: u64, width: u64, inside: bool) -> Option<u64> {
    let set =
        (0..length(m, set, width, u64::MAX)?).map(|n| unit(m, set + n * width, width)).collect::<Option<Vec<_>>>()?;
    let n = length(m, s, width, u64::MAX)?;
    Some((0..n).find(|n| unit(m, s + n * width, width).is_some_and(|c| set.contains(&c)) != inside).unwrap_or(n))
}

fn first_of(m: &Memory, s: u64, set: u64, width: u64) -> Option<Returned> {
    let at = s + span(m, s, set, width, false)? * width;
    Some(Returned::Value(if unit(m, at, width)? == 0 { 0 } else { at }))
}

/// One call: the areas its arguments point into, and the arguments.
struct Vector {
    memory: Memory,
    args: [u64; 3],
}

const SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// A fixed sequence of numbers without pattern (xorshift64).
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn pick(&mut self, from: &[u64]) -> u64 {
        from[self.below(from.len() as u64) as usize]
    }

    /// The mapped end of the page at `page`, with a terminator of every width here and
    /// there.
    fn area(&mut self, page: u64) -> (u64, Vec<u8>) {
        let mut bytes = Vec::new();
        self.fill(&mut bytes);
        (page + PAGE - AREA as u64, bytes)
    }

    /// `bytes` to what [`Self::area`] maps.
    fn fill(&mut self, bytes: &mut Vec<u8>) {
        bytes.clear();
        for _ in 0..AREA / 8 {
            let word = if self.below(4) == 0 { 0 } else { self.next() };
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }

    /// What a register or argument the routine does not take may hold.
    fn garbage(&mut self) -> u64 {
        let any = self.next();
        self.pick(&[0, 1, any, u64::MAX, any & 0x7f])
    }
}

/// Where area `index` now holds `units` and a terminator: near its start or against its
/// end.
fn place(noise: &mut Noise, memory: &mut Memory, index: usize, units: &[u64], width: u64) -> u64 {
    let size = (units.len() as u64 + 1) * width;
    let (base, _) = memory.blocks[index];
    let at = match noise.below(3) {
        0 => base + AREA as u64 - size,
        _ => base + noise.below(40) * width,
    };
    for (n, unit) in units.iter().chain([&0]).enumerate() {
        let at = at + n as u64 * width;
        memory
            .get_mut(at, width as usize)
            .expect("inside the page")
            .copy_from_slice(&unit.to_le_bytes()[..width as usize]);
    }
    at
}

const LENGTHS: &[u64] = &[0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23, 31, 32, 33, 40];
const SIZES: &[u64] =
    &[0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64, 65, 100, 127, 128, 129, 200, 257, 300];
/// Letters, and units that a signed or a narrower compare orders otherwise.
const NARROW: &[u64] = &[0x61, 0x62, 0x41, 1, 0x7f, 0x80, 0xff];
const WIDE: &[u64] = &[0x61, 0x62, 0x41, 0x6100, 0x100, 0x7fff, 0x8000, 0xff80, 0xffff];

/// Calls with strings of [`LONG`] units, which one that stops at a count does not read
/// to the end. The first area is followed by room to append the second to it.
fn long_vectors(base: u64) -> Vec<Vector> {
    let mut noise = Noise(SEED);
    let mut all = Vec::new();
    for width in [1, 2] {
        let mut letters: Vec<u64> = (0..LONG).map(|_| noise.pick(&[0x61, 0x62, 0x63, 0x64])).collect();
        // Whole pages, which have the string after the first 16 bytes.
        let string = |letters: &[u64], size: u64| {
            let mut bytes = vec![0; 16];
            bytes.extend(letters.iter().flat_map(|c| c.to_le_bytes().into_iter().take(width)));
            bytes.resize((16 + size as usize * width).next_multiple_of(PAGE as usize), 0);
            bytes
        };
        let (a, b) = (base + 8 * PAGE, base + 20 * PAGE);
        let second = string(&letters, LONG + 1);
        letters[LONG as usize - 1] = 0x7a;
        let first = string(&letters, 2 * LONG + 1);
        let (memory, size) = (|second| Memory { blocks: vec![(a, first.clone()), (b, second)] }, LONG * width as u64);
        let (a, b) = (a + 16, b + 16);
        all.push(Vector { memory: memory(second.clone()), args: [a, b, LONG] });
        all.push(Vector { memory: memory(second), args: [a, 0x7a, size] });
        all.push(Vector { memory: memory(string(&[0x7a], 2)), args: [a, b, 2] });
    }
    all
}

/// The calls every candidate is tried on, with their areas from `base` and their
/// arguments cut to `mask`.
fn vectors(base: u64, mask: u64) -> Vec<Vector> {
    let mut noise = Noise(SEED);
    let mut all = Vec::new();
    let page = |n: u64| base + n * PAGE;
    for round in 0..60 {
        for (width, alphabet) in [(1, NARROW), (2, WIDE)] {
            let mut memory = Memory { blocks: vec![noise.area(page(1)), noise.area(page(3))] };
            let letters = &alphabet[..if round % 2 == 0 { 2 } else { alphabet.len() }];
            let first: Vec<u64> = (0..noise.pick(LENGTHS)).map(|_| noise.pick(letters)).collect();
            let cut = noise.below(first.len() as u64 + 1) as usize;
            let mut second = first.clone();
            match round % 6 {
                0 => {}
                1 => second.truncate(cut),
                2 => second.push(noise.pick(letters)),
                3 => second = first[cut..].iter().take(3).copied().collect(),
                4 => second.iter_mut().skip(cut).take(1).for_each(|unit| *unit = noise.pick(alphabet)),
                _ => second = (0..noise.below(4)).map(|_| noise.pick(letters)).collect(),
            }
            let a = place(&mut noise, &mut memory, 0, &first, width);
            let b = place(&mut noise, &mut memory, 1, &second, width);
            let (n, m) = (first.len() as u64, second.len() as u64);
            let count = noise.pick(&[0, 1, n, n + 1, m, m + 1, n.min(m), 64]);
            all.push(Vector { memory: memory.clone(), args: [a, b, count] });
            // One unit of the first string, its terminator, one it lacks, or a count.
            let unit = noise.pick(&[first.first().copied().unwrap_or(0), first.last().copied().unwrap_or(0), 0, 0x7a]);
            // A caller passes a `char` with its sign, in an `int`.
            let character = if width == 1 { u64::from(unit as u8 as i8 as u32) } else { unit };
            all.push(Vector { memory: memory.clone(), args: [a, character | noise.garbage() << 32, n] });
            all.push(Vector { memory, args: [a, noise.pick(&[0, 1, n / 2, n, n + 1, 64, 0x7fff]), noise.garbage()] });
        }
        let mut memory = Memory { blocks: vec![noise.area(page(1)), noise.area(page(3))] };
        let size = noise.pick(SIZES);
        let mut at = |index: usize| {
            memory.blocks[index].0 + if noise.below(2) == 0 { AREA as u64 - size } else { noise.below(64) }
        };
        let (a, b) = (at(0), at(1));
        if round % 3 != 0 {
            transfer(&mut memory, b, a, size);
            let differs = noise.below(size + 1);
            memory.get_mut(b + differs, 1).into_iter().for_each(|byte| byte[0] ^= 0x80);
        }
        all.push(Vector { memory: memory.clone(), args: [a, b, size] });
        let last = memory.get(a, size as usize).and_then(|bytes| bytes.last()).copied().unwrap_or(0);
        all.push(Vector { memory, args: [a, u64::from(last) | noise.garbage() << 8, size] });
    }
    // Every byte, at every alignment: one that changes or stops at a character of its own
    // shows it.
    for width in [1, 2, 1, 2, 1, 2, 1, 2] {
        let mut units: Vec<u64> = (1..0x100).map(|unit| if width == 1 { unit } else { unit * 0x101 }).collect();
        (1..units.len()).for_each(|n| units.swap(n, noise.below(n as u64 + 1) as usize));
        let mut memory = Memory { blocks: vec![noise.area(page(1)), noise.area(page(3))] };
        let a = place(&mut noise, &mut memory, 0, &units, width);
        let last = std::mem::replace(&mut units[0xfe], 0x20);
        let b = place(&mut noise, &mut memory, 1, &units, width);
        all.push(Vector { memory: memory.clone(), args: [a, b, 0x100] });
        all.push(Vector { memory, args: [a, last, 0xff * width] });
    }
    all.iter_mut().for_each(|vector| vector.args = vector.args.map(|argument| argument & mask));
    all
}

/// Calls for the code no other came to, after the long ones: every alignment of the two
/// arguments, an overlap in either direction (C leaves what a copy then does undefined),
/// and every length up to 40 with the first difference at every place.
fn more_vectors(base: u64) -> Vec<Vector> {
    let mut noise = Noise(SEED);
    let (a, b) = (base + 2 * PAGE - AREA as u64, base + 3 * PAGE);
    let same = Memory { blocks: vec![noise.area(base + PAGE), (b, vec![0; AREA])] };
    // No terminator but at the end, for a count that stops first.
    let unbroken = (0..AREA - 2).map(|_| 1 + noise.below(0xff) as u8).chain([0, 0]).collect();
    let full = Memory { blocks: vec![(a, unbroken), (b, vec![0; AREA])] };
    let mut pairs = Vec::new();
    for pair in 0..0x200 {
        let (a, b) = (a + pair % 16, b + pair / 16 % 16);
        let (size, apart) = (64 + noise.below(400), 1 + noise.below(64));
        pairs.push(Vector { memory: same.clone(), args: [a, b, size] });
        pairs.push(Vector { memory: same.clone(), args: [a + apart, a, size] });
        pairs.push(Vector { memory: same.clone(), args: [a, a + apart, size] });
        pairs.push(Vector { memory: same.clone(), args: [a + apart % 4, a, 1 + pair % 40] });
        pairs.push(Vector { memory: full.clone(), args: [a, 1 + pair % 64, size] });
    }
    let mut lengths = Vec::new();
    for (size, differs) in (1..=40).flat_map(|size| (0..=size).map(move |differs| (size, differs))) {
        let (mut memory, a) = (same.clone(), a + differs % 5);
        transfer(&mut memory, b, a, size);
        memory.get_mut(b + differs, 1).into_iter().for_each(|byte| byte[0] ^= 0x80);
        lengths.push(Vector { memory, args: [a, b, size] });
    }
    // In turn, so that a round of either finds what code it runs.
    let (mut pairs, mut lengths) = (pairs.into_iter(), lengths.into_iter());
    std::iter::from_fn(|| match (pairs.next(), lengths.next()) {
        (None, None) => None,
        (one, other) => Some(one.into_iter().chain(other)),
    })
    .flatten()
    .collect()
}

/// The calls: on which every candidate is tried, with long strings, and for code none of
/// those came to.
struct Calls {
    vectors: Vec<Vector>,
    long: Vec<Vector>,
    more: Vec<Vector>,
}

/// [`PAGES`] pages the image maps no byte of, below half of a 32-bit address space: a
/// pointer plus a count stays in range.
fn free_pages(image: &dyn ImageBytes) -> Option<u64> {
    (1..0x80u64)
        .map(|n| n << 24)
        .find(|base| (0..PAGES * 8).all(|eighth| image.fill_span(&mut [0], base + eighth * (PAGE / 8)) != 0))
}

struct Convention {
    stack: &'static str,
    result: &'static str,
    /// Empty where arguments are on the stack.
    arguments: &'static [&'static str],
    saved: &'static [&'static str],
    scratch: &'static [&'static str],
}

const X86: Convention = Convention {
    stack: "ESP",
    result: "EAX",
    arguments: &[],
    saved: &["EBX", "EBP", "ESI", "EDI"],
    scratch: &["EAX", "ECX", "EDX"],
};
const X64: Convention = Convention {
    stack: "RSP",
    result: "RAX",
    arguments: &["RCX", "RDX", "R8"],
    saved: &["RBX", "RBP", "RSI", "RDI", "R12", "R13", "R14", "R15"],
    scratch: &["RAX", "R9", "R10", "R11"],
};

/// The routine of the set that `entry` is. Each name left is wrong for no vector, so
/// more than one means the vectors do not tell them apart.
fn behaves_as(
    machine: &mut Machine<'_>,
    missed: &mut dyn FnMut(&Machine<'_>) -> bool,
    entry: u64,
    base: u64,
    Calls { vectors, long, more }: &Calls,
) -> Option<&'static str> {
    let convention = if machine.pointer() == 8 { &X64 } else { &X86 };
    let convention = &Places::of(machine, convention)?;
    let mut alive: Vec<_> = ROUTINES.iter().collect();
    let mut scratch = Memory::default();
    let mut noise = Noise(SEED);
    for (passed, vector) in (0..).zip(vectors.iter().chain(long)) {
        let outcome =
            call(machine, convention, entry, base, vector, (BUDGET * (passed + 1)).min(LAST_BUDGET), &mut noise);
        alive.retain(|(_, _, effect)| agrees(*effect, vector, outcome, &machine.memory, &mut scratch));
        if alive.is_empty() {
            return None;
        }
    }
    let [(name, pointers, effect)] = alive[..] else { return None };
    let mut states: BTreeSet<u64> = BTreeSet::new();
    if machine.read_variable() {
        states.extend(STATES);
        states.extend(machine.compared());
    }
    let mut holds = |machine: &mut Machine<'_>, vector| {
        let outcome = call(machine, convention, entry, base, vector, LAST_BUDGET, &mut noise);
        // A vector loop of a newer processor is beyond the machine.
        machine.assumed.is_some() && outcome == Err(Stop::Unmodelled)
            || agrees(*effect, vector, outcome, &machine.memory, &mut scratch)
    };
    for state in &states {
        machine.assumed = Some((Rc::new([*state]), 0));
        if !vectors.iter().step_by(STRIDE).all(|vector| holds(machine, vector)) {
            return None;
        }
    }
    // Until every instruction has run: the long calls with each value, then the rest
    // with the values mixed, until a round runs no instruction that had not run.
    for state in &states {
        if !missed(machine) {
            break;
        }
        machine.assumed = Some((Rc::new([*state]), 0));
        if !long.iter().all(|vector| holds(machine, vector)) {
            return None;
        }
    }
    let states: Rc<[u64]> = states.into_iter().collect();
    let mut ran = 0;
    for (seed, vector) in (0..).zip(more) {
        if seed % 640 == 0 {
            if !missed(machine) || machine.ran() == ran {
                break;
            }
            ran = machine.ran();
        }
        machine.assumed = (!states.is_empty()).then(|| (Rc::clone(&states), seed));
        if !holds(machine, vector) {
            return None;
        }
    }
    if missed(machine) {
        return None;
    }
    machine.assumed = None;
    // A routine of the program's own may take a null pointer. The library's faults.
    let faults = |pointer: usize| {
        let memory = vectors[0].memory.clone();
        let mut args = [memory.blocks[0].0, memory.blocks[1].0, 1];
        args[pointer] = 0;
        call(machine, convention, entry, base, &Vector { memory, args }, BUDGET, &mut noise) == Err(Stop::Fault)
    };
    (0..*pointers).all(faults).then_some(name)
}

/// Whether a run of `vector` that came to `outcome` and left `after` did what `effect`
/// does, worked out in `scratch`.
fn agrees(effect: Effect, vector: &Vector, outcome: Result<u64, Stop>, after: &Memory, scratch: &mut Memory) -> bool {
    let (returned, expected) = match effect {
        Reads(reads) => (reads(&vector.memory, vector.args), &vector.memory),
        Writes(writes) => {
            scratch.blocks.clone_from(&vector.memory.blocks);
            (writes(scratch, vector.args), &*scratch)
        }
    };
    let Some(returned) = returned else { return true };
    outcome.is_ok_and(|value| {
        after.blocks[..2] == expected.blocks[..]
            && match returned {
                Returned::Value(expected) => value == expected,
                Returned::Sign(order) => (value as i32).cmp(&0) == order,
            }
    })
}

/// What `entry` returns for `vector`, or why it does not return with its caller's
/// registers and stack. The machine's memory holds what it wrote.
fn call(
    machine: &mut Machine<'_>,
    convention: &Places,
    entry: u64,
    base: u64,
    vector: &Vector,
    budget: u32,
    noise: &mut Noise,
) -> Result<u64, Stop> {
    let width = machine.pointer();
    // The argument areas, then the stack, each with what it held before.
    let areas = vector.memory.blocks.len();
    machine.memory.blocks.resize_with(areas + 1, Default::default);
    for (into, from) in machine.memory.blocks.iter_mut().zip(&vector.memory.blocks) {
        into.0 = from.0;
        into.1.clone_from(&from.1);
    }
    let stack = &mut machine.memory.blocks[areas];
    stack.0 = base + 6 * PAGE - AREA as u64;
    noise.fill(&mut stack.1);
    let top = stack.0 + AREA as u64 - 0x100;
    // Nothing maps the return address, which ends the run.
    let mut frame = vec![base];
    if convention.arguments.is_empty() {
        frame.extend(vector.args);
    }
    for (n, value) in frame.iter().enumerate() {
        let slot = machine.memory.get_mut(top + (n * width) as u64, width).ok_or(Stop::Fault)?;
        slot.copy_from_slice(&value.to_le_bytes()[..width]);
    }
    machine.clear();
    let saved: Vec<u64> = convention.saved.iter().map(|_| noise.garbage()).collect();
    let scratch: Vec<_> = convention.scratch.iter().map(|&at| (at, noise.garbage())).collect();
    let entered = scratch
        .into_iter()
        .chain(convention.saved.iter().copied().zip(saved.iter().copied()))
        .chain(convention.arguments.iter().copied().zip(vector.args))
        .chain([(convention.stack, top)]);
    for (at, value) in entered {
        machine.register(at).copy_from_slice(&value.to_le_bytes()[..width]);
    }
    machine.run(entry, base, budget)?;
    let mut holds = |at: usize| {
        let mut value = [0; 8];
        value[..width].copy_from_slice(machine.register(at));
        u64::from_le_bytes(value)
    };
    let mut kept = holds(convention.stack) == top + width as u64;
    for (&at, value) in convention.saved.iter().zip(saved) {
        kept &= holds(at).to_le_bytes()[..width] == value.to_le_bytes()[..width];
    }
    if kept {
        Ok(holds(convention.result))
    } else {
        Err(Stop::Unmodelled)
    }
}

/// The registers of a [`Convention`], as offsets of the machine's.
struct Places {
    stack: usize,
    result: usize,
    arguments: Vec<usize>,
    saved: Vec<usize>,
    scratch: Vec<usize>,
}

impl Places {
    fn of(machine: &mut Machine<'_>, convention: &Convention) -> Option<Self> {
        let mut at = |names: &[&str]| names.iter().map(|name| machine.place(name)).collect::<Option<Vec<_>>>();
        Some(Places {
            stack: at(&[convention.stack])?[0],
            result: at(&[convention.result])?[0],
            arguments: at(convention.arguments)?,
            saved: at(convention.saved)?,
            scratch: at(convention.scratch)?,
        })
    }
}

/// Whether the code at `entry` calls nothing but the `/GS` checks and may loop: it
/// goes backwards, repeats a string instruction or jumps through a table. One that only
/// jumps to another function is a thunk of it, not the routine.
fn is_leaf_loop(memo: &mut InsnMemo<'_>, image: &dyn ImageBytes, known: &Image, entries: &[u64], entry: u64) -> bool {
    let (mut seen, mut pending) = (HashSet::new(), vec![entry]);
    let (mut loops, mut straight) = (false, true);
    while let Some(start) = pending.pop() {
        let mut at = Some(start);
        while let Some(vma) = at.filter(|&vma| seen.insert(vma)) {
            let Some(step) = memo.step(vma) else { return false };
            let calls = step.flow.calls();
            if step.flow.flow.is_call && (calls.is_empty() || calls.iter().any(|to| !known.checks.contains(to))) {
                return false;
            }
            if seen.len() > MAX_BODY {
                return false;
            }
            loops |= step.dispatches;
            let mut code = [0; 2];
            image.fill_span(&mut code, vma);
            loops |= matches!(code, [0xf2 | 0xf3, 0x48 | 0x66 | 0xa4..=0xa7 | 0xaa | 0xab | 0xae | 0xaf]);
            straight &= step.flow.fall_through.is_some() == step.flow.branches().is_empty();
            let to_function = |to: &u64| *to != entry && entries.binary_search(to).is_ok();
            if straight && step.flow.branches().iter().any(to_function) {
                return false;
            }
            loops |= step.flow.branches().iter().any(|&to| to <= vma);
            pending.extend(step.flow.branches());
            at = step.flow.fall_through.filter(|_| !step.flow.flow.is_terminal);
        }
    }
    loops
}

/// Whether an instruction that follows one the runs went through has not been run: what
/// the function does there is not known. A failed `/GS` check is not for a call C defines.
fn missed(memo: &mut InsnMemo<'_>, known: &Image, machine: &Machine<'_>) -> bool {
    machine.passed().any(|pc| {
        let Some(step) = memo.step(pc) else { return true };
        let next = step.flow.fall_through.filter(|_| !step.flow.flow.is_terminal);
        let mut unseen = step.flow.branches().iter().copied().chain(next).filter(|&to| !machine.came_to(to));
        unseen.any(|to| {
            let fails = |step: Step| step.flow.calls().iter().any(|to| known.checks.contains(to));
            !known.cookie_check.is_some_and(|check| (check..check + CHECK).contains(&to))
                && !memo.step(to).is_some_and(fails)
        })
    })
}

/// The routines among the functions `entries` (sorted) that `has_name` is false of, by
/// address. Functions of different code that do the same get no name: one of them is the
/// program's own.
pub(super) fn identify(
    translate: &Sleigh,
    space: &Rc<AddrSpace>,
    image: &dyn ImageBytes,
    known: &Image,
    memo: &mut InsnMemo<'_>,
    entries: &[u64],
    has_name: impl Fn(u64) -> bool,
) -> Vec<(u64, &'static str)> {
    let Some(base) = free_pages(image) else { return Vec::new() };
    let mut tools = None;
    let mut found: Vec<(u64, &'static str, Vec<u64>)> = Vec::new();
    for &entry in entries {
        if has_name(entry) || !is_leaf_loop(memo, image, known, entries, entry) {
            continue;
        }
        let (calls, machine) = tools.get_or_insert_with(|| {
            let machine = Machine::new(translate, space, image, known);
            let mask = if machine.pointer() == 8 { u64::MAX } else { u32::MAX.into() };
            (Calls { vectors: vectors(base, mask), long: long_vectors(base), more: more_vectors(base) }, machine)
        });
        machine.forget();
        let mut missed = |machine: &Machine<'_>| missed(memo, known, machine);
        if let Some(name) = behaves_as(machine, &mut missed, entry, base, calls) {
            found.push((entry, name, machine.shape(entry)));
        }
    }
    let copies = |name: &str, shape: &[u64]| found.iter().all(|(_, other, theirs)| *other != name || theirs == shape);
    found.iter().filter(|(_, name, shape)| copies(name, shape)).map(|(entry, name, _)| (*entry, *name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(effect: Effect, memory: &mut Memory, args: [u64; 3]) -> Option<Returned> {
        match effect {
            Reads(reads) => reads(memory, args),
            Writes(writes) => writes(memory, args),
        }
    }

    /// What `effect` leaves and returns on `vector`, where C defines it. A comparison
    /// returns 1 or -1.
    fn outcome(effect: Effect, vector: &Vector) -> Option<(Memory, u64)> {
        let mut memory = vector.memory.clone();
        let value = match apply(effect, &mut memory, vector.args)? {
            Returned::Value(value) => value,
            Returned::Sign(order) => order as i64 as u64,
        };
        Some((memory, value))
    }

    /// For every two routines, a call must refute the second name for code that is the
    /// first: one the second defines, where the first does otherwise or may do anything.
    #[test]
    fn the_vectors_tell_every_two_routines_apart() {
        let vectors = vectors(0x0100_0000, u64::MAX);
        let runs: Vec<Vec<_>> =
            ROUTINES.iter().map(|(_, _, effect)| vectors.iter().map(|v| outcome(*effect, v)).collect()).collect();
        for (is, (name, ..)) in ROUTINES.iter().enumerate() {
            let defined = runs[is].iter().flatten().count();
            assert!(defined >= 30, "{name} is defined on {defined} vectors");
            for (other, (theirs, ..)) in ROUTINES.iter().enumerate().filter(|(other, _)| *other != is) {
                let refuted =
                    runs[is].iter().zip(&runs[other]).any(|(does, claims)| claims.is_some() && does != claims);
                assert!(refuted, "{name} passes for {theirs}");
            }
        }
    }

    /// A program's own compare that folds case differs from the library's on some call.
    #[test]
    fn a_compare_that_folds_case_is_no_compare() {
        let vectors = vectors(0x0100_0000, u64::MAX);
        let folded = |m: &Memory, [a, b, _]: [u64; 3], width: u64| {
            let fold = |unit: u64| if (0x41..=0x5a).contains(&unit) { unit + 0x20 } else { unit };
            let mut n = 0;
            loop {
                let (x, y) = (fold(unit(m, a + n * width, width)?), fold(unit(m, b + n * width, width)?));
                if x != y || x == 0 {
                    return Some((m.clone(), x.cmp(&y) as i64 as u64));
                }
                n += 1;
            }
        };
        for (name, width) in [("strcmp", 1), ("wcscmp", 2)] {
            let (_, _, effect) = ROUTINES.iter().find(|(routine, ..)| *routine == name).expect("a routine");
            let refuted = vectors.iter().any(|vector| {
                let claims = outcome(*effect, vector);
                claims.is_some() && folded(&vector.memory, vector.args, width) != claims
            });
            assert!(refuted, "a compare that folds case passes for {name}");
        }
    }

    #[test]
    fn effects_are_those_of_the_c_library() {
        let memory = || Memory { blocks: vec![(0x100, b"xabca\0....".to_vec()), (0x200, b"ab\0\x80b\0".to_vec())] };
        let call = |name: &str, args: [u64; 3]| {
            let (_, _, effect) = ROUTINES.iter().find(|(known, ..)| *known == name).expect("a routine");
            let mut memory = memory();
            let returned = apply(*effect, &mut memory, args)?;
            Some((returned, memory.blocks[0].1.clone()))
        };
        let value = |name: &str, args| match call(name, args) {
            Some((Returned::Value(value), _)) => Some(value),
            _ => None,
        };
        assert_eq!(value("strlen", [0x100, 0, 0]), Some(5));
        assert_eq!(value("strnlen", [0x100, 3, 0]), Some(3));
        assert_eq!(value("strlen", [0x106, 0, 0]), None);
        assert_eq!(value("strchr", [0x100, 0x161, 0]), Some(0x101));
        assert_eq!(value("strrchr", [0x100, 0x61, 0]), Some(0x104));
        assert_eq!(value("strchr", [0x100, 0, 0]), Some(0x105));
        assert_eq!(value("strstr", [0x100, 0x200, 0]), Some(0x101));
        assert_eq!(value("strspn", [0x101, 0x200, 0]), Some(2));
        assert_eq!(value("strcspn", [0x100, 0x200, 0]), Some(1));
        assert_eq!(value("strpbrk", [0x200, 0x100, 0]), Some(0x200));
        let written = |name: &str, args| call(name, args).map(|(_, bytes)| bytes);
        assert_eq!(written("strcpy", [0x100, 0x200, 0]).as_deref(), Some(&b"ab\0ca\0...."[..]));
        assert_eq!(written("strncpy", [0x100, 0x200, 5]).as_deref(), Some(&b"ab\0\0\0\0...."[..]));
        assert_eq!(written("strcat", [0x100, 0x200, 0]).as_deref(), Some(&b"xabcaab\0.."[..]));
        assert_eq!(written("strncat", [0x100, 0x200, 1]).as_deref(), Some(&b"xabcaa\0..."[..]));
        assert_eq!(written("strcpy", [0x100, 0x101, 0]), None, "an overlap is undefined");
        let sign = |args| call("strcmp", args).map(|(returned, _)| returned);
        assert_eq!(
            sign([0x203, 0x100, 0]),
            Some(Returned::Sign(std::cmp::Ordering::Greater)),
            "chars compare unsigned"
        );
    }
}
