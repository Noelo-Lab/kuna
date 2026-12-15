//! (kuna) `guardvalue` — a jump table's range check on the index's value
//! where the code holds that value in another register.
//!
//! # The gap
//!
//! [`super::kuna_switchtable`]'s range-check search takes the nearest
//! conditional branch above a dispatch whatever it compares, and past sixteen
//! instructions one that compares the register the index is followed up to
//! through copies and scaling ([`super::kuna_switchflow::Selector`]). clang
//! computes the range check and the index separately when the register that
//! holds the first is needed in between (`llvm::PPCTargetLowering::
//! LowerAsmOperandForConstraint` in libLLVM, issue #2226):
//!
//! ```text
//! movzbl (%rcx),%r9d
//! lea    -0x49(%r9),%eax          ; the selector, for the check
//! cmp    $0x7,%al                 ; eight cases
//! ja     default
//! mov    0x18(%rsi),%eax          ; eax is reused
//! ...
//! cmp    $0x40,%r11               ; another value
//! ja     wide
//! ...
//! add    $-0x49,%r9d              ; the selector again, as the index
//! lea    jt(%rip),%rcx
//! movslq (%rcx,%r9,4),%r9
//! add    %rcx,%r9
//! notrack jmp *%r9
//! ```
//!
//! Where the `cmp $0x40` sat within sixteen instructions of the jump it was
//! read as the range check, and the table ran on for 65 entries into the next
//! one, to case addresses inside instructions; where it sat further up, no
//! check was read and the switch lost all eight cases.
//!
//! # The rule
//!
//! [`number`] numbers the values of the straight run above the dispatch, as
//! far as the far range-check search reaches: each is a root (a value the run
//! does not compute from another, such as a load, or what a register holds
//! where the run starts) plus a constant, reduced to a width, so `lea
//! -0x49(%r9),%eax` and `add $-0x49,%r9d` after `movzbl (%rcx),%r9d` are the
//! same value. Copies, extensions, truncation, the constant multiple that
//! scales the index, and two loads of one address with no store or call
//! between them keep a value; anything else starts a new root. A decoded
//! branch from inside the run into it brings its values along; at an address
//! any other branch enters, every value starts over.
//!
//! [`Values::index_check`] then steps up the run from the dispatch over every
//! conditional branch that leaves it, pairing each with its comparison as
//! [`super::kuna_switchtable`]'s search does, and takes the checks whose
//! selector has the index's root, nearest first, each narrowing what the ones
//! below let through, until the index takes a run of values below `n`, which
//! may leave the table's first entries unused. With a byte or
//! halfword root every root value is tried; otherwise the selector must be at
//! least as wide as the index, and the index values each check admits are an
//! arc of the circle of the index's width. `cmp $7,%al` on `movzbl` less 0x49
//! admits 0x49 to 0x50, so the index is 0 to 7 although only its low byte is
//! compared; with `lea 5(%r9)` the byte wraps, 251 to 255 pass as well, and the
//! check bounds nothing; `cmp $0x41,%al; jb` above `cmp $0x5a,%al; ja` bounds
//! the byte less 0x41 to 26 entries. A 32- or 64-bit index in the top half of
//! its range would read before the table or gigabytes past it, so those values
//! are no entries: `cmp $0xff,%esi; ja` bounds `lea -1(%rsi),%eax` to 255. A
//! check of another value on the way is passed over, since the paths it sends
//! away never reach the dispatch, and so is one a branch from above it into the
//! run below it bypasses.
//!
//! The count is asked for only where the nearest check compares another value
//! than the index the search follows, or no check is read at all, and only on
//! the walk's own jumps, where it knows which addresses its branches enter.
//! There it replaces the nearest check's count, for a table that is code of
//! its own function throughout and ends where nothing else does (the caller's
//! `ends_clear`): an outer check admits more values than a switch inside it
//! whose `default` the compiler knows is unreachable has entries. Where the
//! index's own checks provably do not bound it, no table is read, unless the
//! nearest check's count is past the table cap: that bounds nothing either,
//! and the table is read as far as its entries are code, as before (clang 21's
//! libclang-cpp checks `lea -0x3f(%rcx),%edx; cmp $0xfffffffb,%edx; jae`
//! above a 26-entry table indexed by ecx less 0x2b); a check of
//! fewer bytes than the index has, of a value the run does not know to be
//! narrow, decides nothing, since the code may know more, and nor do checks
//! none of which bounds the index from above, unless the width of what it is
//! computed from leaves no more entries than a table holds. The count is read
//! once the function's walk has drained (`Reach::revalue`), since a branch it
//! decodes later may enter the run below a check.

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use super::kuna_switchflow::{Entry, MAX_FAR_GUARD_INSNS};
use super::kuna_switchtable::{
    condition_when, constant_in, falls_through, feeders, is_constant, key_of, keys_overlap, leaves_registers_unknown,
    leaving_branch, mask, previous, survives, Key, MAX_GUARD_INSNS,
};
use super::xrefs::{decode, FullCapture, FullOp};

/// How many instructions above the dispatch the run is numbered over: the far
/// search's window, and the instructions above its last check that may set
/// the root a narrow comparison needs.
const MAX_RUN_INSNS: usize = MAX_FAR_GUARD_INSNS + MAX_GUARD_INSNS;

/// The widest root whose values a narrow comparison is tried over.
const MAX_TRIED_ROOT_BYTES: u32 = 2;

/// A value the run computes: `scale * low_width(root + bias)`, where the root
/// is below `2^(8 * bytes)` for its own byte count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sym {
    root: u32,
    bias: u64,
    width: u32,
    scale: u64,
}

impl Sym {
    /// The value before the constant multiple that scales an index.
    fn unscaled(self) -> Sym {
        Sym { scale: 1, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Addr {
    Const(u64),
    Sym(Sym),
}

/// What each register, temporary and loaded address holds at one point.
#[derive(Debug, Clone, Default)]
struct State {
    vals: Vec<(Key, Sym)>,
    loads: Vec<(u64, Addr, u32, Sym)>,
}

impl State {
    /// Keeps only what `other` holds as well.
    fn meet(&mut self, other: &State) {
        self.vals.retain(|v| other.vals.contains(v));
        self.loads.retain(|l| other.loads.contains(l));
    }

    fn write(&mut self, key: Key, sym: Sym) {
        self.vals.retain(|(k, _)| !keys_overlap(*k, key));
        self.vals.push((key, sym));
    }
}

/// An op of the run, by (instruction, op index).
type Site = (u64, usize);

/// The values of the straight run above one dispatch ([`number`]).
pub(super) struct Values {
    /// The run, in address order, the dispatch last.
    run: Vec<(u64, Vec<FullOp>)>,
    /// The decoded branches from the run to an instruction below in it, as
    /// (source, target).
    edges: Vec<(u64, u64)>,
    /// Each root's byte count.
    roots: Vec<u32>,
    /// Each comparison's two inputs, by (instruction, op); `None` for a constant.
    compares: Vec<(Site, [Option<Sym>; 2])>,
    /// The table index, unscaled.
    index: Sym,
}

/// The values of the straight run that ends at the dispatch `from`, whose
/// table-address sum adds `index` (instruction, op, varnode), or `None` when
/// that sum is not in the run.
#[allow(clippy::too_many_arguments)]
pub(super) fn number(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data: Option<&Rc<AddrSpace>>,
    decoded: &dyn Fn(u64) -> bool,
    entered: &dyn Fn(u64) -> Entry,
    preserved: &[(u64, u64)],
    from: u64,
    index: (u64, usize, Key),
) -> Option<Values> {
    let mut run: Vec<(u64, Vec<FullOp>)> = Vec::new();
    let mut cap = FullCapture::default();
    let mut cur = from;
    for step in 0..MAX_RUN_INSNS {
        let Some(len) = decode(translate, cur, code_space, &mut cap) else { break };
        if run.last().is_some_and(|(below, _)| cur.wrapping_add(u64::from(len)) != *below)
            || (step > 0 && !falls_through(cap.ops()))
        {
            break;
        }
        run.push((cur, cap.ops().to_vec()));
        let Some(above) = previous(decoded, cur) else { break };
        cur = above;
    }
    run.reverse();
    if !run.iter().any(|(at, _)| *at == index.0) {
        return None;
    }
    let starts: Vec<u64> = run.iter().map(|(at, _)| *at).collect();
    let mut num = Numbering { roots: Vec::new(), data };
    let mut compares = Vec::new();
    let mut found: Option<Sym> = None;
    let mut state = State::default();
    // Branches from inside the run to an instruction below: (target, source, values).
    let mut pending: Vec<(u64, u64, State)> = Vec::new();
    let mut edges = Vec::new();
    for (k, (at, ops)) in run.iter().enumerate() {
        if k > 0 {
            let mut srcs: Vec<u64> = pending.iter().filter(|p| p.0 == *at).map(|p| p.1).collect();
            srcs.sort_unstable();
            srcs.dedup();
            let inside = match entered(*at) {
                Entry::Unentered => srcs.is_empty(),
                Entry::One(src) => srcs == [src],
                Entry::Many { first, last, count } => {
                    srcs.len() == count as usize && srcs.first() == Some(&first) && srcs.last() == Some(&last)
                }
                Entry::Several => false,
            };
            if inside {
                for (_, _, s) in pending.iter().filter(|p| p.0 == *at) {
                    state.meet(s);
                }
            } else {
                state = State::default();
            }
            pending.retain(|p| p.0 != *at);
        }
        // A temporary lives in its own instruction.
        state.vals.retain(|(k, _)| matches!(k, Key::Reg(..)));
        // A `cmov` or `rep` skips part of its own instruction: what it writes
        // may be the old value or the new one.
        let skips = ops.iter().any(|op| op.opcode == OpCode::CPUI_CBRANCH && op.ins.first().is_some_and(is_constant));
        for (i, op) in ops.iter().enumerate() {
            match op.opcode {
                OpCode::CPUI_CBRANCH => {
                    if let Some(dest) = op.ins.first().filter(|d| !is_constant(d)) {
                        if dest.offset > *at && starts.binary_search(&dest.offset).is_ok() {
                            pending.push((dest.offset, *at, state.clone()));
                            edges.push((*at, dest.offset));
                        }
                    }
                    continue;
                }
                OpCode::CPUI_BRANCH | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => continue,
                _ => {}
            }
            if leaves_registers_unknown(op.opcode) {
                state.vals.retain(|(k, _)| survives(*k, preserved));
                state.loads.clear();
            }
            if op.opcode == OpCode::CPUI_STORE {
                state.loads.clear();
            }
            if (*at, i) == (index.0, index.1) {
                found = Some(num.read_key(index.2, &mut state).unscaled());
            }
            if matches!(
                op.opcode,
                OpCode::CPUI_INT_LESS
                    | OpCode::CPUI_INT_LESSEQUAL
                    | OpCode::CPUI_INT_SLESS
                    | OpCode::CPUI_INT_SLESSEQUAL
            ) {
                let mut ins = [None, None];
                for (slot, vn) in ins.iter_mut().zip(&op.ins) {
                    *slot = (!is_constant(vn)).then(|| num.read(vn, &mut state)).flatten();
                }
                compares.push(((*at, i), ins));
            }
            let Some(out) = op.out.as_ref() else { continue };
            let Some(key) = key_of(out, data) else { continue };
            let sym = if skips { num.fresh(out.size) } else { num.eval(op, &mut state) };
            state.write(key, sym);
        }
    }
    let index = found?;
    Some(Values { run, edges, roots: num.roots, compares, index })
}

/// The roots handed out so far.
struct Numbering<'d> {
    roots: Vec<u32>,
    data: Option<&'d Rc<AddrSpace>>,
}

impl Numbering<'_> {
    fn fresh(&mut self, size: u32) -> Sym {
        let width = size.clamp(1, 8);
        self.roots.push(width);
        Sym { root: (self.roots.len() - 1) as u32, bias: 0, width, scale: 1 }
    }

    /// Whether `s` is its root exactly, with nothing added and nothing cut off.
    fn exact(&self, s: Sym) -> bool {
        s.bias == 0 && s.scale == 1 && s.width >= self.roots[s.root as usize]
    }

    fn truncate(&mut self, s: Sym, size: u32) -> Sym {
        if s.scale != 1 {
            return self.fresh(size);
        }
        Sym { width: s.width.min(size), ..s }
    }

    /// What `vn` holds; a register nothing set yet holds a root of its own.
    fn read(&mut self, vn: &VarnodeData, state: &mut State) -> Option<Sym> {
        if is_constant(vn) {
            return None;
        }
        let key = key_of(vn, self.data)?;
        Some(self.read_key(key, state))
    }

    fn read_key(&mut self, key: Key, state: &mut State) -> Sym {
        if let Some(&(_, s)) = state.vals.iter().find(|(k, _)| *k == key) {
            return s;
        }
        let big = self.data.is_some_and(|d| d.is_big_endian());
        let (class, off, size) = split(key);
        let wider = state.vals.iter().find_map(|&(k, s)| {
            let (c, o, sz) = split(k);
            let low = if big { o.checked_add(u64::from(sz.saturating_sub(size))) == Some(off) } else { o == off };
            (c == class && sz > size && low).then_some(s)
        });
        let s = match wider {
            Some(s) => self.truncate(s, size),
            None => self.fresh(size),
        };
        state.vals.push((key, s));
        s
    }

    /// The value `op` writes.
    fn eval(&mut self, op: &FullOp, state: &mut State) -> Sym {
        let size = op.out.as_ref().map_or(8, |o| o.size);
        if size > 8 {
            return self.fresh(size);
        }
        let constant = |i: usize| op.ins.get(i).filter(|vn| is_constant(vn)).map(|vn| vn.offset & mask(vn.size));
        let mut input = |this: &mut Self, i: usize| op.ins.get(i).and_then(|vn| this.read(vn, state));
        match op.opcode {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => match input(self, 0) {
                Some(s) => s,
                None => self.fresh(size),
            },
            // A sign extension keeps a value whose top bit the root leaves clear.
            OpCode::CPUI_INT_SEXT => match (input(self, 0), op.ins.first()) {
                (Some(s), Some(vn)) if self.exact(s) && self.roots[s.root as usize] < vn.size => s,
                _ => self.fresh(size),
            },
            OpCode::CPUI_SUBPIECE if constant(1) == Some(0) => match input(self, 0) {
                Some(s) => self.truncate(s, size),
                None => self.fresh(size),
            },
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                let sub = op.opcode == OpCode::CPUI_INT_SUB;
                let (s, c) = match (constant(0), constant(1)) {
                    (None, Some(c)) => (input(self, 0), if sub { c.wrapping_neg() } else { c }),
                    (Some(c), None) if !sub => (input(self, 1), c),
                    _ => (None, 0),
                };
                match s {
                    Some(s) if s.scale == 1 && s.width >= size => {
                        Sym { bias: s.bias.wrapping_add(c), width: size, ..s }
                    }
                    Some(s) if self.exact(s) => Sym { bias: c, width: size, ..s },
                    _ => self.fresh(size),
                }
            }
            OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT => {
                let (s, c) = match (constant(0), constant(1)) {
                    (None, Some(c)) => (input(self, 0), c),
                    (Some(c), None) if op.opcode == OpCode::CPUI_INT_MULT => (input(self, 1), c),
                    _ => (None, 0),
                };
                let by = match op.opcode {
                    OpCode::CPUI_INT_LEFT => u32::try_from(c).ok().and_then(|c| 1u64.checked_shl(c)),
                    _ => Some(c),
                };
                match (s, by) {
                    (Some(s), Some(by)) if s.scale == 1 && by != 0 => Sym { scale: by, ..s },
                    _ => self.fresh(size),
                }
            }
            OpCode::CPUI_LOAD => {
                let addr = match op.ins.get(1) {
                    Some(vn) if is_constant(vn) => Some(Addr::Const(vn.offset)),
                    Some(vn) => self.read(vn, state).map(Addr::Sym),
                    None => None,
                };
                let (Some(space), Some(addr)) = (constant(0), addr) else { return self.fresh(size) };
                if let Some(&(.., s)) = state.loads.iter().find(|l| (l.0, l.1, l.2) == (space, addr, size)) {
                    return s;
                }
                let s = self.fresh(size);
                state.loads.push((space, addr, size, s));
                s
            }
            _ => self.fresh(size),
        }
    }
}

fn split(key: Key) -> (u8, u64, u32) {
    match key {
        Key::Reg(off, size) => (0, off, size),
        Key::Tmp(off, size) => (1, off, size),
    }
}

impl Values {
    /// The case count the range checks up the run state for the index's
    /// value: `Some(Some(n))` where the checks of a value with the index's
    /// root, from the nearest up, bound the index to a run of values below
    /// `n`, `Some(None)` where they provably do not, and `None` when no check
    /// within [`MAX_FAR_GUARD_INSNS`] of the dispatch compares such a value,
    /// or one compares fewer bytes of it than the index has and its root is
    /// wider than a halfword, which the code may know to be in range, or none
    /// bounds it from above (or the index is left in two pieces, or in a run
    /// above zero that ends past a table's cap). Each
    /// further check narrows what the ones below it let through, so `cmp
    /// $0x41,%al; jb` above `cmp $0x5a,%al; ja` bounds an index of the byte
    /// less 0x41 to 26 entries. A branch into the run below it is no check:
    /// both its sides go on to the dispatch.
    pub(super) fn index_check(&self, data: Option<&Rc<AddrSpace>>, max_entries: usize) -> Option<Option<usize>> {
        let (from, _) = self.run.last()?;
        let mut bound = Bound::new(self, max_entries);
        let (mut seen, mut unknown) = (false, false);
        for b in (0..self.run.len() - 1).rev().take(MAX_FAR_GUARD_INSNS) {
            let (at, ops) = &self.run[b];
            let len = self.run[b + 1].0.wrapping_sub(*at);
            let Some(j) = u32::try_from(len).ok().and_then(|len| leaving_branch(ops, *at, len)) else { continue };
            if ops[j].ins.first().is_some_and(|dest| dest.offset > *at && dest.offset <= *from) {
                continue;
            }
            let want: Vec<Key> = ops[j].ins.get(1).and_then(|vn| key_of(vn, data)).into_iter().collect();
            let (reads, feeding) = feeders(&ops[..j], want, data);
            let mut checks = self.checks(&[], &feeding, ops, j, *at, data);
            let mut cmp = *at;
            if checks.is_empty() {
                // The comparison is in the nearest instruction above that
                // writes what the condition reads.
                let reads: Vec<Key> = reads.into_iter().filter(|k| matches!(k, Key::Reg(..))).collect();
                let writer = (0..b).rev().find_map(|a| {
                    let (wat, wops) = &self.run[a];
                    let writes = wops.iter().filter_map(|op| op.out.as_ref().and_then(|vn| key_of(vn, data)));
                    let written: Vec<Key> = writes.filter(|w| reads.iter().any(|r| keys_overlap(*r, *w))).collect();
                    (!written.is_empty()).then_some((*wat, wops, written))
                });
                if let Some((wat, wops, written)) = writer {
                    let (_, feeding) = feeders(wops, written, data);
                    checks = self.checks(wops, &feeding, ops, j, wat, data);
                    cmp = wat;
                }
            }
            // A branch from above the branch into the run past the
            // comparison reaches the dispatch without this check.
            if self.edges.iter().any(|&(src, to)| src < *at && to > cmp) {
                continue;
            }
            for check in checks {
                match bound.admit(check) {
                    Admit::Cases(n) => return Some(Some(n)),
                    Admit::Unbounded => seen = true,
                    Admit::Unknown => unknown = true,
                }
            }
        }
        (seen && !unknown).then_some(None)
    }

    /// The comparisons among `writer[feeding]` (or `branch[feeding]` with an
    /// empty `writer`), in the instruction at `cmp`, of a selector with the
    /// index's root against a constant, each with what it lets through to the
    /// branch at `at` ([`admitted`]); one where that does not follow is left
    /// out.
    fn checks(
        &self,
        writer: &[FullOp],
        feeding: &[usize],
        branch: &[FullOp],
        at: usize,
        cmp: u64,
        data: Option<&Rc<AddrSpace>>,
    ) -> Vec<Check> {
        let mut out = Vec::new();
        for &i in feeding {
            let Some((_, ins)) = self.compares.iter().find(|(site, _)| *site == (cmp, i)) else { continue };
            let Some((side, size, lo, hi, signed)) = admitted(writer, i, branch, at, data) else { continue };
            if let Some(sel) = ins[side].filter(|s| s.root == self.index.root && s.scale == 1) {
                out.push(Check { sel, size, lo, hi, signed });
            }
        }
        out
    }
}

/// One comparison of a value with the index's root: the selector `sel`, of
/// `size` bytes, is let through from `lo` to `hi` in the order of that width,
/// signed or not.
#[derive(Debug, Clone, Copy)]
struct Check {
    sel: Sym,
    size: u32,
    lo: u64,
    hi: u64,
    signed: bool,
}

impl Check {
    /// Whether the selector's value `v` (zero-extended from its width) passes.
    fn passes(&self, v: u64) -> bool {
        let o = if self.signed { sign_flip(v, self.size) } else { v & mask(self.size) };
        (self.lo..=self.hi).contains(&o)
    }
}

/// What the checks admitted so far leave of the index: with a byte or
/// halfword root, the root values every check lets through; otherwise the
/// index values, as one arc of the circle of the index's width.
struct Bound<'v> {
    values: &'v Values,
    roots: Option<Vec<bool>>,
    arc: Option<(u128, u128)>,
    /// Whether a check so far sends the values above a limit away.
    upper: bool,
    max_entries: usize,
}

impl<'v> Bound<'v> {
    fn new(values: &'v Values, max_entries: usize) -> Self {
        let bytes = values.roots[values.index.root as usize];
        let roots = (bytes <= MAX_TRIED_ROOT_BYTES).then(|| vec![true; 1usize << (8 * bytes)]);
        Bound { values, roots, arc: None, upper: false, max_entries }
    }

    /// `n` cases where a check bounds the index from above, or where the width
    /// of what it is computed from leaves no more than a table holds, as the
    /// near rule's `jb` past a byte check has it; otherwise nothing is known.
    fn cases(&self, n: usize) -> Admit {
        if self.upper || n <= self.max_entries { Admit::Cases(n) } else { Admit::Unknown }
    }

    /// Values that do not make `0..n`: none proven where no check bounds the
    /// index from above, since the code may know more than a check of its
    /// floor.
    fn unbounded(&self) -> Admit {
        if self.upper { Admit::Unbounded } else { Admit::Unknown }
    }

    /// Narrows the bound by `c`, and gives the case count once the index takes
    /// a run of values below `n`. A 32- or 64-bit index in the top half of its range would read
    /// from before the table or gigabytes past it, so such values, which
    /// `sel - 1` makes of `sel == 0`, are left out of the count; `cmp
    /// $0xff,%esi; ja` above `lea -1(%rsi),%eax` is 255 cases.
    fn admit(&mut self, c: Check) -> Admit {
        self.upper |= c.hi < mask(c.size);
        let index = self.values.index;
        let wi = index.width.min(8);
        let ws = c.sel.width.min(c.size);
        let circle = 1u128 << (8 * wi);
        // Index values from here up read before the table.
        let before = if wi >= 4 { circle / 2 } else { circle };
        if let Some(roots) = self.roots.as_mut() {
            for (r, alive) in roots.iter_mut().enumerate() {
                *alive &= c.passes((r as u64).wrapping_add(c.sel.bias) & mask(ws));
            }
            let mut idx: Vec<u128> = roots
                .iter()
                .enumerate()
                .filter(|(_, alive)| **alive)
                .map(|(r, _)| u128::from((r as u64).wrapping_add(index.bias) & mask(wi)))
                .filter(|&i| i < before)
                .collect();
            idx.sort_unstable();
            idx.dedup();
            return match (idx.first(), idx.last()) {
                (Some(&lo), Some(&hi)) if hi - lo + 1 == idx.len() as u128 => self.run_to(lo, hi + 1),
                _ => self.unbounded(),
            };
        }
        // The index is the selector plus the difference of the biases, cut
        // to the index's width, where the selector is at least that wide.
        if ws < wi {
            return Admit::Unknown;
        }
        let d = index.bias.wrapping_sub(c.sel.bias);
        let first = if c.signed { sign_flip(c.lo, c.size) } else { c.lo };
        let len = u128::from(c.hi - c.lo) + 1;
        let new = if len >= circle { (0, circle) } else { (u128::from(first.wrapping_add(d) & mask(wi)), len) };
        let arc = match self.arc {
            None => Some(new),
            Some(old) => meet(old, new, circle),
        };
        // Index values in two arcs are past what this counts.
        let Some((start, len)) = arc else { return Admit::Unknown };
        self.arc = Some((start, len));
        match start {
            0 => self.run_to(0, len),
            // Up from `start`, short of the top half.
            s if s < before && s + len <= circle => self.run_to(s, (s + len).min(before)),
            // The arc runs up through the top of the range to 0.
            s if s >= before && s + len > circle => self.run_to(0, s + len - circle),
            _ => self.unbounded(),
        }
    }

    /// The count of a table whose entries from `lo` to below `end` the index
    /// takes: `end`. One whose first entries no index reaches is no larger
    /// than a table holds (`lea -2(%rcx),%eax; cmp $6,%ax` above `movzwl
    /// %cx,%eax` takes entries 2 to 8 of nine).
    fn run_to(&self, lo: u128, end: u128) -> Admit {
        match usize::try_from(end) {
            Ok(n) if lo == 0 || n <= self.max_entries => self.cases(n),
            _ => Admit::Unknown,
        }
    }
}

/// What a check makes of the index ([`Bound::admit`]).
enum Admit {
    /// The checks so far bound it to `0..n`.
    Cases(usize),
    /// They do not.
    Unbounded,
    /// The check compares fewer bytes than the index has of a value the run
    /// does not know to be narrow, or leaves the index in two arcs, or no
    /// check so far bounds it from above.
    Unknown,
}

/// The intersection of arcs `(start, len)` of a circle of `circle` values,
/// when it is one arc.
fn meet(a: (u128, u128), b: (u128, u128), circle: u128) -> Option<(u128, u128)> {
    if a.1 >= circle {
        return Some(b);
    }
    if b.1 >= circle {
        return Some(a);
    }
    // With `a` turned to start at 0, `b` covers `[s, s + len)`, past the end
    // of the circle wrapping round to the start.
    let s = (b.0 + circle - a.0) % circle;
    let mut pieces = Vec::new();
    if s < a.1 {
        pieces.push((s, (s + b.1).min(a.1) - s));
    }
    if s + b.1 > circle {
        let end = (s + b.1 - circle).min(a.1);
        if end > 0 {
            pieces.push((0, end));
        }
    }
    match pieces.as_slice() {
        [(start, len)] if *len > 0 => Some(((start + a.0) % circle, *len)),
        _ => None,
    }
}

/// The selector values the comparison at `i` in `writer` (or in `branch` with
/// an empty `writer`) lets through to the code past the branch at `at`, as
/// [`guard_cases`](super::kuna_switchtable::guard_cases) reads them: the
/// selector's side, its width, and the first and last value in the order of
/// that width, signed or not. `cmp $7,%al; ja` lets 0 to 7 through, `cmp
/// $4,%eax; jae` 0 to 3, and `cmp $-5,%r12d; jb` 0xfffffffb and up.
fn admitted(
    writer: &[FullOp],
    i: usize,
    branch: &[FullOp],
    at: usize,
    data: Option<&Rc<AddrSpace>>,
) -> Option<(usize, u32, u64, u64, bool)> {
    let ops = if writer.is_empty() { branch } else { writer };
    let op = ops.get(i)?;
    let signed = match op.opcode {
        OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL => false,
        OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL => true,
        _ => return None,
    };
    let (a, b) = (op.ins.first()?, op.ins.get(1)?);
    let (side, c) = match (constant_in(&ops[..i], a, data), constant_in(&ops[..i], b, data)) {
        (None, Some(c)) => (0, c),
        (Some(c), None) => (1, c),
        _ => return None,
    };
    let size = op.ins[side].size;
    let ord = |v: u64| if signed { sign_flip(v, size) } else { v & mask(size) };
    if c & mask(size) == 0 {
        return None;
    }
    // Taken for a selector above the constant, below it, and equal to it.
    let taken = |x: u64| condition_when(writer, i, branch, at, x, 0, data);
    let equal = u64::from(matches!(op.opcode, OpCode::CPUI_INT_LESSEQUAL | OpCode::CPUI_INT_SLESSEQUAL));
    let at_c = u64::from(condition_when(writer, i, branch, at, equal, 1, data)?);
    let (lo, hi) = match (taken(side as u64)?, taken(1 - side as u64)?) {
        (true, false) => (0, ord(c).checked_sub(at_c)?),
        (false, true) => (ord(c).checked_add(at_c)?, mask(size)),
        _ => return None,
    };
    (lo <= hi).then_some((side, size, lo, hi, signed))
}

/// `v`, a `size`-byte value, mapped to an unsigned order that keeps its signed
/// one: the sign bit flipped.
fn sign_flip(v: u64, size: u32) -> u64 {
    let bits = 8 * size.clamp(1, 8);
    (v ^ (1u64 << (bits - 1))) & mask(size)
}

#[cfg(test)]
mod tests {
    use super::meet;

    #[test]
    fn two_sided_checks_meet_in_one_arc_from_zero() {
        // `cmp $0x5a,%edi; ja` then, above it, `cmp $0x41,%edi; jb`, for an
        // index of %edi less 0x41.
        let circle = 1u128 << 32;
        let below = (0xffff_ffbf, 0x5b);
        let above = (0, circle - 0x41);
        assert_eq!(meet(below, above, circle), Some((0, 26)));
        assert_eq!(meet(above, below, circle), Some((0, 26)));
    }

    #[test]
    fn arcs_meet_only_in_one_piece() {
        assert_eq!(meet((0, 10), (20, 5), 256), None);
        assert_eq!(meet((0, 200), (150, 150), 256), None);
        assert_eq!(meet((250, 20), (0, 8), 256), Some((0, 8)));
        assert_eq!(meet((0, 256), (3, 5), 256), Some((3, 5)));
        assert_eq!(meet((7, 256), (0, 256), 256), Some((0, 256)));
    }
}
