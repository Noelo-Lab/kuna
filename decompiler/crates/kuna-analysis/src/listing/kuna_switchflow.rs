//! (kuna) `switchflow` — a jump table whose base or range check lies past
//! where [`super::kuna_switchtable`]'s straight walk back from the dispatch
//! stops.
//!
//! # The gap
//!
//! The dispatch slice steps back one decoded instruction at a time and stops
//! at the first one that does not fall into the next, and the range-check
//! search stops sixteen instructions up. Three shapes every x86-64 compiler
//! emits sit behind one or the other:
//!
//! ```text
//! lea  jt(%rip),%r12            ; hoisted out of the loop
//! loop: ...
//!       jne  1f
//!       call branch_b
//!       jmp  2f                 ; <- the slice stops here
//! 1:    call branch_a
//! 2:    cmp  $7,%r13d; ja default; movslq (%r12,%rax,4),%rax; add %r12,%rax; jmp *%rax
//! ```
//!
//! the `if/else` merge above (clang `-O2`, MSVC `/O2`); MSVC's one `LEA
//! RDI,[__ImageBase]` shared by two switches, the second dispatched after the
//! first one's case bodies end in `jmp`; and `if (op < 8) { ...; switch (op) }`,
//! whose check is forty instructions above the jump. Each lost the whole
//! switch, and every call its case bodies make.
//!
//! # The rule
//!
//! Each widening runs only where the straight read finds no table.
//!
//! * **Crossing.** Where the slice reaches the head of a block nothing is
//!   known to fall into, and the walk has decoded exactly one branch into that
//!   head (a conditional branch's taken side, a `jmp`, a switch case), the
//!   slice goes on from that branch, but only when the instructions gathered
//!   so far read no table as they are and would read one once every register
//!   they still want held a constant ([`missing_base`]), and that read's index
//!   has the checked range check below or a mask. The base is then the one
//!   thing missing, so a jump through a pointer, a virtual call or a returned
//!   function pointer is followed no further than before. A function entry is
//!   not crossed.
//! * **A checked range check.** A read that crossed, and any check past the
//!   sixteen-instruction window (up to [`MAX_FAR_GUARD_INSNS`] above the
//!   jump), counts only when no decoded branch enters the run between the
//!   check and the jump and the comparison reads the register the table is
//!   indexed by ([`Selector`]), or one that register was copied from just
//!   above the comparison (MSVC's `mov r10d,ecx; cmp ecx,8; jae default; ...
//!   mov ecx,[rdx+r10*4+rvas]`, [`copied_above`]). Its count is exact: `jae`
//!   after `cmp $c` admits `c` cases, `ja` `c + 1`.
//! * **Several branches from one run.** A head several decoded branches enter
//!   is crossed like one entered once when every one of them sits in a single
//!   straight run that nothing else enters and that writes nothing the slice
//!   still wants ([`one_run`]): MSVC's `if (a && b && c) { ...; continue; }`
//!   above a switch sends each failed test to the dispatch. The run may end in
//!   a table jump with the head among its cases: a switch whose `default` body
//!   is also the target of the table's unused values, entered by the range
//!   check's `ja` and by the jump right below it. Every path into the
//!   head then passes the run's first branch with the same values. The straight
//!   code past the last decoded branch, which the walk may decode only later,
//!   must not reach the head once it changes them.
//! * **A two-level table.** Where the table's index is a byte or halfword read
//!   out of a constant map (`movzx eax, byte ptr [rdi+rbx+map]; mov ecx,
//!   [rdi+rax*4+table]`), the checked range check bounds the map's index
//!   ([`MapRead`]), and the table holds one entry per value the map's checked
//!   entries take: they must be every value up to the largest ([`map_cases`]).
//!   The map's index must be scaled by exactly the entry width, and a map the
//!   code sign-extends is not followed: either reads other entries than the
//!   checked ones.
//! * **A bound held in a register.** Where the range check compares the
//!   table index against a register rather than a constant (MSVC keeps the
//!   last case in `r12d` when case bodies set the selector from it: `mov
//!   r12d,8; ...; cmp ecx,r12d; ja default`), the register's constant is the
//!   bound when every decoded path into the comparison carries that one
//!   constant ([`held_constant`]). The read waits until the dispatching body's
//!   walk has drained, so those paths are all decoded but the ones only
//!   unread tables reach.

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_decomp::kuna_fasthash::FxHashMap;
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate;

use super::kuna_poolref::PoolImage;
use super::kuna_switchtable::{
    falls_through, fold_slice, is_constant, key_of, keys_overlap, leaves_registers_unknown, mask, previous, survives,
    Fold, Key, Val, MAX_GUARD_INSNS,
};
use super::xrefs::{decode, FullCapture, FullOp};

/// How far above a dispatch a range check of its own selector may sit.
pub(super) const MAX_FAR_GUARD_INSNS: usize = 128;

/// What the walk knows about the branches into one address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Entry {
    /// No decoded branch targets it.
    Unentered,
    /// Exactly this decoded instruction branches to it.
    One(u64),
    /// Several do, from addresses `first` to `last`, filed `count` times.
    Many { first: u64, last: u64, count: u32 },
    /// It is a function entry.
    Several,
}

/// The decoded branches into each address, as the walk files them.
#[derive(Default)]
pub(super) struct Entries {
    one: FxHashMap<u64, u64>,
    many: FxHashMap<u64, (u64, u64, u32)>,
}

const SEVERAL: u64 = u64::MAX;

impl Entries {
    pub(super) fn record(&mut self, to: u64, from: u64) {
        let f = self.one.entry(to).or_insert(from);
        if *f == from {
            return;
        }
        if *f != SEVERAL {
            self.many.insert(to, (from.min(*f), from.max(*f), 2));
            *f = SEVERAL;
            return;
        }
        if let Some((first, last, count)) = self.many.get_mut(&to) {
            if from != *first && from != *last {
                *count += 1;
            }
            (*first, *last) = (from.min(*first), from.max(*last));
        }
    }

    pub(super) fn at(&self, to: u64) -> Entry {
        match self.one.get(&to) {
            None => Entry::Unentered,
            Some(&SEVERAL) => match self.many.get(&to) {
                Some(&(first, last, count)) => Entry::Many { first, last, count },
                None => Entry::Several,
            },
            Some(&from) => Entry::One(from),
        }
    }
}

/// How many instructions the run holding every branch into a head may span.
const MAX_RUN_INSNS: usize = 32;

/// The first of the branches into `head` when they all sit in one straight
/// run: from `first` to `last`, every instruction decoded and falling into the
/// next, none but `first` entered by a branch, none after `first` writing a
/// register in `need` (or calling where the calling convention does not
/// preserve one), and `count` of them branching to `head`, the last perhaps
/// through a table one of whose cases is `head`. Every path into `head` then
/// leaves the run's first branch with what `need` holds there.
/// The straight code the last branch falls into, which the breadth-first walk
/// may not have decoded yet, must not branch or fall into `head` once it is
/// entered or changes a register in `need`.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_run(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    head: u64,
    (first, last, count): (u64, u64, u32),
    need: &[Key],
    preserved: &[(u64, u64)],
) -> Option<u64> {
    if last >= head {
        return None;
    }
    let to_head = |ops: &[FullOp]| {
        ops.iter().any(|op| {
            matches!(op.opcode, OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH)
                && op.ins.first().is_some_and(|dest| !is_constant(dest) && dest.offset == head)
        })
    };
    let changes = |at: u64, ops: &[FullOp]| {
        entered(at) != Entry::Unentered
            || ops.iter().any(|op| {
                let out = op.out.as_ref().and_then(|vn| key_of(vn, data));
                (leaves_registers_unknown(op.opcode) && !need.iter().all(|k| survives(*k, preserved)))
                    || out.is_some_and(|out| need.iter().any(|k| keys_overlap(*k, out)))
            })
    };
    let tail_keeps = |mut cur: u64| {
        let mut cap = FullCapture::default();
        let mut changed = false;
        for _ in 0..MAX_FAR_GUARD_INSNS {
            if cur >= head {
                return !changed;
            }
            let Some(len) = decode(translate, cur, code_space, &mut cap) else { return false };
            changed |= changes(cur, cap.ops());
            if changed && to_head(cap.ops()) {
                return false;
            }
            if !falls_through(cap.ops()) {
                return true;
            }
            cur = cur.wrapping_add(u64::from(len));
        }
        false
    };
    let mut cap = FullCapture::default();
    let mut cur = first;
    let mut found = 0u32;
    for _ in 0..MAX_RUN_INSNS {
        let len = decode(translate, cur, code_space, &mut cap)?;
        let ops = cap.ops();
        if cur != first && changes(cur, ops) {
            return None;
        }
        // A table jump names no target; it can only be `last`, which the walk
        // filed as entering `head` from the table it read.
        found += u32::from(to_head(ops) || (cur == last && ops.iter().any(|op| op.opcode == OpCode::CPUI_BRANCHIND)));
        if cur == last {
            let kept = !falls_through(ops) || tail_keeps(cur.wrapping_add(u64::from(len)));
            return (found == count && kept).then_some(first);
        }
        if !falls_through(ops) {
            return None;
        }
        cur = cur.wrapping_add(u64::from(len));
        if !decoded(cur) || cur > last {
            return None;
        }
    }
    None
}

/// A byte or halfword read out of a constant-based map whose value indexes
/// the jump table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MapRead {
    /// The load: (instruction, op).
    pub(super) at: (u64, usize),
    pub(super) map: u64,
    pub(super) width: u32,
    /// The addend of the map-address sum the fold could not value, as
    /// (instruction, op, varnode).
    pub(super) index: (u64, usize, Key),
}

/// The map read op `op` of the instruction at `at` (p-code `ops`) makes, when
/// its address folds to a constant-based map at an unknown index after the
/// slice instructions that run before it: `slice`, in execution order, less
/// the trailing ones from `at` to the jump at `from`, folded from `vals`.
#[allow(clippy::too_many_arguments)]
pub(super) fn map_read(
    slice: &[&(u64, Vec<FullOp>)],
    at: u64,
    op: usize,
    ops: &[FullOp],
    from: u64,
    vals: Vec<(Key, Val)>,
    data: Option<&Rc<AddrSpace>>,
    pool: &PoolImage,
    preserved: &[(u64, u64)],
) -> Option<MapRead> {
    let after = slice.iter().rev().take_while(|(a, _)| (at..=from).contains(a)).count();
    let insn = (at, ops.to_vec());
    let before = slice[..slice.len() - after].iter().copied();
    let fold = fold_slice(before.chain(std::iter::once(&insn)), vals, from, data, pool, preserved);
    fold.maps.into_iter().find(|m| m.at == (at, op))
}

/// How many table entries a two-level switch dispatches through when its
/// range check admits `n` map indexes: one more than the largest of the
/// first `n` map entries, which must take every value up to it and be read
/// out of the read-only image.
pub(super) fn map_cases(pool: &PoolImage, map: &MapRead, n: usize, max_entries: usize) -> Option<usize> {
    let mut seen = vec![false; max_entries];
    let mut top = 0;
    for i in 0..n as u64 {
        let at = map.map.checked_add(i.checked_mul(u64::from(map.width))?)?;
        let v = usize::try_from(pool.uword_at(at, map.width)?).ok()?;
        *seen.get_mut(v)? = true;
        top = top.max(v);
    }
    (n > 0 && seen[..=top].iter().all(|&s| s)).then_some(top + 1)
}

/// Does the slice gathered so far (`gathered`, last instruction first) reach
/// the computed jump at `from` as a table read only once every key in `need`
/// holds a constant? A slice that reads a table already, its index left
/// unknown, is not missing its base. The answer is that read's fold, which
/// carries the addend of the table-address sum it indexes by.
pub(super) fn missing_base(
    gathered: &[(u64, Vec<FullOp>)],
    need: &[Key],
    from: u64,
    data: Option<&Rc<AddrSpace>>,
    pool: &PoolImage,
    preserved: &[(u64, u64)],
) -> Option<Fold> {
    let table = |vals: Vec<(Key, Val)>| {
        let fold = fold_slice(gathered.iter().rev(), vals, from, data, pool, preserved);
        let read = !fold.call
            && match fold.dispatch {
                Some(Val::Case { .. } | Val::Relative { .. }) => true,
                Some(Val::Entry { width, .. }) => width == pool.ptr_width(),
                _ => false,
            };
        read.then_some(fold)
    };
    if table(Vec::new()).is_some() {
        return None;
    }
    table(need.iter().map(|&k| (k, Val::Const(0))).collect())
}

/// What the byte or halfword load at (instruction, op), whose instruction's
/// p-code is the slice, reads, when it is a map read ([`map_read`]).
pub(super) type MapAt<'m> = &'m dyn Fn(u64, usize, &[FullOp]) -> Option<MapRead>;

/// The register holding the table index, followed up from the table-address
/// sum through copies, extensions and scaling by a constant, as the range
/// check search steps back over each instruction, and through one map read
/// ([`MapRead`]) to the map's own index. A call ends it unless the calling
/// convention preserves the register. Past a map read the index holds only
/// while the scaling it passed is the map's entry width (`stride`); a sign
/// extension of a byte or halfword (`signed`) keeps it out of a map read.
pub(super) struct Selector<'m> {
    site: Option<(u64, usize)>,
    key: Option<Key>,
    map_at: Option<MapAt<'m>>,
    map: Option<MapRead>,
    stride: Option<u64>,
    signed: bool,
}

impl<'m> Selector<'m> {
    /// `index` is the addend of the table-address sum the fold could not value:
    /// (instruction, op, varnode).
    pub(super) fn new(index: Option<(u64, usize, Key)>, map_at: Option<MapAt<'m>>) -> Self {
        Selector {
            site: index.map(|(at, op, _)| (at, op)),
            key: index.map(|(_, _, key)| key),
            map_at,
            map: None,
            stride: Some(1),
            signed: false,
        }
    }

    /// Multiplies the map index's stride by `by` once the search is past the
    /// map read; an overflow leaves it unknown.
    fn scale(&mut self, by: Option<u64>) {
        if self.map.is_some() {
            self.stride = self.stride.zip(by).and_then(|(s, by)| s.checked_mul(by));
        }
    }

    /// The map the index passed through, once the search has stepped back past it.
    pub(super) fn map(&self) -> Option<MapRead> {
        self.map
    }

    /// Steps back over the instruction at `at`, whose p-code is `ops`.
    pub(super) fn step(&mut self, at: u64, ops: &[FullOp], data: Option<&Rc<AddrSpace>>, preserved: &[(u64, u64)]) {
        let all = ops;
        let ops = match self.site {
            Some((site, upto)) if site == at => {
                self.site = None;
                &ops[..upto.min(ops.len())]
            }
            Some(_) => return,
            None => ops,
        };
        let Some(mut key) = self.key else { return };
        for (i, op) in ops.iter().enumerate().rev() {
            if leaves_registers_unknown(op.opcode) && !survives(key, preserved) {
                self.key = None;
                return;
            }
            let Some(out) = op.out.as_ref().and_then(|vn| key_of(vn, data)) else { continue };
            if !keys_overlap(out, key) {
                continue;
            }
            let input = |i: usize| op.ins.get(i).and_then(|vn| key_of(vn, data));
            let constant = |i: usize| op.ins.get(i).is_some_and(is_constant);
            if out != key {
                if op.opcode == OpCode::CPUI_INT_ZEXT && input(0) == Some(key) {
                    continue;
                }
                self.key = None;
                return;
            }
            let next = match op.opcode {
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => input(0),
                OpCode::CPUI_INT_SEXT => {
                    self.signed |= op.ins.first().is_some_and(|vn| vn.size <= 2);
                    input(0)
                }
                OpCode::CPUI_INT_MULT if constant(1) => {
                    self.scale(Some(op.ins[1].offset));
                    input(0)
                }
                OpCode::CPUI_INT_LEFT if constant(1) => {
                    self.scale(u32::try_from(op.ins[1].offset).ok().and_then(|c| 1u64.checked_shl(c)));
                    input(0)
                }
                OpCode::CPUI_INT_MULT if constant(0) => {
                    self.scale(Some(op.ins[0].offset));
                    input(1)
                }
                OpCode::CPUI_LOAD if self.map.is_none() && !self.signed && matches!(key, Key::Tmp(_, 1 | 2)) => {
                    self.map = self.map_at.and_then(|map_at| map_at(at, i, all)).filter(|m| m.index.0 == at);
                    self.map.map(|m| m.index.2)
                }
                _ => None,
            };
            let Some(next) = next else {
                self.key = None;
                return;
            };
            key = next;
        }
        self.key = Some(key);
    }

    /// The register holding the index where the search stands, once it has
    /// stepped back past the sum, and past a map read only while it indexes
    /// the map by whole entries.
    pub(super) fn key(&self) -> Option<Key> {
        let whole = self.map.is_none_or(|m| self.stride == Some(u64::from(m.width)));
        self.key.filter(|_| self.site.is_none() && whole)
    }
}

/// Is `key` a copy of a register in `compared` made in the straight run just
/// above the comparison at `cmp`, with neither written in between? The copy
/// may be a zero or sign extension, or a chain of them.
#[allow(clippy::too_many_arguments)]
pub(super) fn copied_above(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    cmp: u64,
    mut key: Key,
    compared: &[Key],
) -> bool {
    let mut cap = FullCapture::default();
    let mut ends_at = cmp;
    for _ in 0..MAX_GUARD_INSNS {
        if entered(ends_at) != Entry::Unentered {
            return false;
        }
        let Some(cur) = previous(decoded, ends_at) else { return false };
        let Some(len) = decode(translate, cur, code_space, &mut cap) else { return false };
        if cur.wrapping_add(u64::from(len)) != ends_at || !falls_through(cap.ops()) {
            return false;
        }
        for op in cap.ops().iter().rev() {
            if leaves_registers_unknown(op.opcode) {
                return false;
            }
            let Some(out) = op.out.as_ref().and_then(|vn| key_of(vn, data)) else { continue };
            if compared.iter().any(|c| keys_overlap(*c, out)) {
                return false;
            }
            if !keys_overlap(out, key) {
                continue;
            }
            let input = op.ins.first().and_then(|vn| key_of(vn, data));
            if out != key {
                if op.opcode == OpCode::CPUI_INT_ZEXT && input == Some(key) {
                    continue;
                }
                return false;
            }
            let copy = matches!(op.opcode, OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT);
            let Some(src) = input.filter(|_| copy) else { return false };
            if compared.iter().any(|c| keys_overlap(*c, src)) {
                return true;
            }
            key = src;
        }
        ends_at = cur;
    }
    false
}

/// How many instructions [`held_constant`] reads over every path it follows.
const MAX_HELD_INSNS: usize = 256;

/// What one instruction's p-code does to a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sets {
    /// Leaves it as it was.
    Keeps,
    /// Sets it to this constant.
    To(u64),
    /// Anything else: another value, part of it, or a call that may.
    Changes,
}

/// What `ops` leave in register `key`: the last write that overlaps it
/// decides. A wider register set to a constant holds it in its low part
/// (`mov r12d, 8` lifts to `r12 = 8`), `xor r, r` sets zero, and `rcx =
/// zext(ecx)` after a 32-bit write leaves `ecx` alone.
pub(super) fn sets(ops: &[FullOp], key: Key, data: Option<&Rc<AddrSpace>>, preserved: &[(u64, u64)]) -> Sets {
    let big = data.is_some_and(|d| d.is_big_endian());
    let Key::Reg(off, size) = key else { return Sets::Changes };
    for op in ops.iter().rev() {
        if leaves_registers_unknown(op.opcode) && !survives(key, preserved) {
            return Sets::Changes;
        }
        let Some(out) = op.out.as_ref().and_then(|vn| key_of(vn, data)) else { continue };
        if !keys_overlap(out, key) {
            continue;
        }
        let input = op.ins.first();
        if op.opcode == OpCode::CPUI_INT_ZEXT && input.and_then(|vn| key_of(vn, data)) == Some(key) {
            continue;
        }
        let Key::Reg(o, s) = out else { return Sets::Changes };
        let low = if big { o.checked_add(u64::from(s.saturating_sub(size))) == Some(off) } else { o == off };
        if !low || s < size {
            return Sets::Changes;
        }
        return match op.opcode {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => match input.filter(|vn| is_constant(vn)) {
                Some(c) => Sets::To(c.offset & mask(c.size) & mask(size)),
                None => Sets::Changes,
            },
            OpCode::CPUI_INT_XOR if op.ins.first() == op.ins.get(1) => Sets::To(0),
            _ => Sets::Changes,
        };
    }
    Sets::Keeps
}

/// The constant register `key` holds at the comparison in the instruction at
/// `at` (whose ops ahead of the comparison are `before`) on every decoded path
/// into it.
///
/// The register is followed up the straight run above `at` to the instruction
/// that sets it to a constant `c`. From there down to the jump at `from` it
/// holds `c` until an instruction writes it, and every decoded branch into the
/// run between the set and the comparison must arrive with `c` as well: its
/// source is followed back the same way, through the branches into what it
/// passes, to a set to `c`, to an instruction already known to hold `c`, or
/// around a loop that never writes the register. Any other write, a call the
/// calling convention does not preserve it across, a function entry, an
/// address several branches enter, or code no decoded path reaches declines.
#[allow(clippy::too_many_arguments)]
pub(super) fn held_constant(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    at: u64,
    before: &[FullOp],
    key: Key,
    from: u64,
) -> Option<u64> {
    if !matches!(key, Key::Reg(..)) || sets(before, key, data, preserved) != Sets::Keeps {
        return None;
    }
    let mut cap = FullCapture::default();
    // Up the straight run to the set: `run` is the comparison and what lies
    // between, `held` the instructions after which the register holds `c`.
    let mut run: Vec<u64> = vec![at];
    let mut ends_at = at;
    let (set, c) = loop {
        if run.len() > MAX_FAR_GUARD_INSNS {
            return None;
        }
        let cur = previous(decoded, ends_at)?;
        let len = decode(translate, cur, code_space, &mut cap)?;
        if cur.wrapping_add(u64::from(len)) != ends_at || !falls_through(cap.ops()) {
            return None;
        }
        match sets(cap.ops(), key, data, preserved) {
            Sets::Keeps => run.push(cur),
            Sets::To(c) => break (cur, c),
            Sets::Changes => return None,
        }
        ends_at = cur;
    };
    // The joins between the set and the comparison.
    let mut pending: Vec<u64> = Vec::new();
    for &x in &run {
        match entered(x) {
            Entry::Unentered => {}
            Entry::One(src) => pending.push(src),
            _ => return None,
        }
    }
    let mut held: Vec<u64> = run[1..].to_vec();
    held.push(set);
    // The comparison and below it, down to the jump or the first write.
    let mut cur = at;
    while held.len() <= 2 * MAX_FAR_GUARD_INSNS {
        let len = decode(translate, cur, code_space, &mut cap)?;
        if sets(cap.ops(), key, data, preserved) != Sets::Keeps {
            break;
        }
        held.push(cur);
        cur = cur.wrapping_add(u64::from(len));
        if cur > from {
            break;
        }
    }
    let mut visited: Vec<u64> = Vec::new();
    let mut budget = MAX_HELD_INSNS;
    while let Some(src) = pending.pop() {
        let mut cur = src;
        loop {
            if held.contains(&cur) || visited.contains(&cur) {
                break;
            }
            visited.push(cur);
            budget = budget.checked_sub(1)?;
            decode(translate, cur, code_space, &mut cap)?;
            match sets(cap.ops(), key, data, preserved) {
                Sets::Keeps => {}
                Sets::To(v) if v == c => break,
                _ => return None,
            }
            let entry = entered(cur);
            match entry {
                Entry::Unentered => {}
                Entry::One(branch) => pending.push(branch),
                _ => return None,
            }
            let above = previous(decoded, cur).filter(|&p| {
                decode(translate, p, code_space, &mut cap)
                    .is_some_and(|len| p.wrapping_add(u64::from(len)) == cur && falls_through(cap.ops()))
            });
            match above {
                Some(p) => cur = p,
                None if entry == Entry::Unentered => return None,
                None => break,
            }
        }
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_branch_into_an_address_is_one_and_more_are_many() {
        let mut e = Entries::default();
        e.record(0x30, 0x10);
        e.record(0x30, 0x10);
        e.record(0x40, 0x18);
        e.record(0x40, 0x20);
        e.record(0x40, 0x10);
        e.record(0x40, 0x20);
        assert_eq!(e.at(0x30), Entry::One(0x10));
        assert_eq!(e.at(0x40), Entry::Many { first: 0x10, last: 0x20, count: 3 });
        assert_eq!(e.at(0x50), Entry::Unentered);
    }

    /// Ten map bytes taking 0..=3 need four table entries; a map that skips a
    /// value, or runs past the read-only image, gives no count.
    #[test]
    fn a_map_counts_one_entry_per_value_it_takes() {
        const MAP: [u8; 12] = [0, 1, 2, 3, 0, 1, 2, 3, 3, 2, 9, 0];
        let pool = PoolImage::from_ranges(vec![(0x2000, 0x200c, &MAP[..])], 8, true).unwrap();
        let map = |at| MapRead { at: (0, 0), map: at, width: 1, index: (0, 0, Key::Reg(0, 4)) };
        assert_eq!(map_cases(&pool, &map(0x2000), 10, 1024), Some(4));
        assert_eq!(map_cases(&pool, &map(0x2000), 11, 1024), None, "skips 4..8");
        assert_eq!(map_cases(&pool, &map(0x2004), 10, 1024), None, "past the image");
        assert_eq!(map_cases(&pool, &map(0x2000), 10, 3), None, "over the cap");
    }
}
