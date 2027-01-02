//! (kuna `stringcalls`) The word and byte halves of an inlined copy or fill are
//! one call, and one of a whole string is `strcpy` or `strcat`.
//!
//! Microsoft's compilers before Visual Studio 2005 expand `strcat(d, s)` inline
//! as
//!
//! ```text
//!     mov edi, s ; or ecx, -1 ; xor eax, eax ; repne scasb    ; n = strlen(s)
//!     not ecx ; sub edi, ecx ; mov esi, edi ; mov edx, ecx    ; m = n + 1
//!     mov edi, d ; or ecx, -1 ; repne scasb ; dec edi         ; d + strlen(d)
//!     mov ecx, edx ; shr ecx, 2 ; rep movsd                   ; m & ~3 bytes
//!     mov ecx, edx ; and ecx, 3 ; rep movsb                   ; the last m & 3
//! ```
//!
//! `strcpy` is the same without the second search and `memcpy(d, s, m)` is the
//! two copies alone. [`kuna_strlenscan`](crate::kuna_strlenscan) and
//! [`kuna_repstring`](crate::kuna_repstring) turn each instruction into its
//! builtin; this pass puts them together.
//!
//! * **Halves.** Two copies (or two fills with one byte) in one run of blocks
//!   with no branch between them are one when the second starts, at both ends,
//!   where the first stops, the lengths are `m & ~3` and `m & 3` of one `m`
//!   (constants too: fills of 32 and 140 bytes are two fields), the whole does
//!   not overlap its source where the halves do not, and no op between them reads
//!   or writes memory a pointer can reach.
//! * **Strings.** A copy of `m = strlen(s) + 1` bytes from `s` is `strcpy(d, s)`
//!   when nothing between the `strlen` and the copy writes memory: the only zero
//!   among the bytes copied is the last. When its destination is `t + strlen(t)`,
//!   of a `strlen` with nothing writing memory before the copy either, it is
//!   `strcat(t, s)`.
//! * **Literals.** `strcat(t, "text")` is expanded as `strlen(t)` and a store of
//!   each word of the literal after it. When the stores that follow a `strlen`
//!   take their values from read-only memory, each as far into one literal as it
//!   writes past the string's end, and write all of it through its terminator,
//!   they are the call. It matters beyond the name: in the function's own frame
//!   the word's offset would fold into the slot of the buffer, and lay the buffer
//!   out as one variable for each word.
//!
//! Addresses and lengths are compared as sums, so the `(s + n + 1) - m` the
//! compiler computes for the source is `s`. What computed them is removed when
//! nothing else reads it, the `strlen` included.

use std::cell::RefCell;
use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::kuna_stringcalls::is_routine;
use crate::kuna_strlenscan::{mask, PURE};
use crate::kuna_strloop::{constant, copied, indirect_on, insert, sum_of, Affine};
use crate::op::{pcodeop_addlflags, PcodeOp};
use crate::varmap::AliasChecker;
use crate::varnode::Varnode;
use crate::userop::{BUILTIN_MEMCMP, BUILTIN_MEMCPY, BUILTIN_MEMSET, BUILTIN_STRCAT, BUILTIN_STRCMP, BUILTIN_STRCPY, BUILTIN_STRLEN};

/// (kuna) `ActionStrMerge`: join the halves of an inlined copy or fill, and name
/// the copy of a whole string (option `stringcalls`).
pub struct ActionStrMerge {
    base: ActionBase,
}

impl ActionStrMerge {
    pub fn new(g: impl Into<String>) -> Self {
        Self { base: ActionBase::new(0, "strmerge", g) }
    }
}

impl Action for ActionStrMerge {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        grouplist.contains(self.get_group()).then(|| Box::new(Self { base: self.base.clone() }) as Box<dyn Action>)
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().string_calls {
            return 0;
        }
        let mut calls = Vec::new();
        let mut lengths = Vec::new();
        for o in data.obank().iter_code(CPUI_CALLOTHER) {
            match builtin(data, o) {
                Some(BUILTIN_MEMCPY | BUILTIN_MEMSET) => calls.push(o),
                Some(BUILTIN_STRLEN) => lengths.push(o),
                _ => {}
            }
        }
        let mut changed = fold_signs(data);
        if calls.is_empty() && lengths.is_empty() {
            self.base.count += changed;
            return (changed != 0) as ApplyResult;
        }
        let frame = Frame(RefCell::new(data.build_alias_checker_deferred()));
        for &call in &calls {
            while let Some(second) = other_half(data, &frame, call) {
                if join_halves(data, call, second).is_err() {
                    return (changed != 0) as ApplyResult;
                }
                changed += 1;
            }
        }
        for &call in &calls {
            let Some(text) = whole_string(data, &frame, call) else { continue };
            if name_string(data, call, &text).is_err() {
                break;
            }
            changed += 1;
        }
        for length in lengths {
            let Some(literal) = appended(data, &frame, length) else { continue };
            if append(data, &literal).is_err() {
                break;
            }
            changed += 1;
        }
        self.base.count += changed;
        (changed != 0) as ApplyResult
    }
}

/// `(0 < r) == (r < 0)` of the result `r` of a compare is `r == 0`: gcc makes
/// `(0 < r) - (r < 0)` of the flags `repz cmpsb` leaves. Returns how many tests
/// it rewrote.
fn fold_signs(data: &mut Funcdata) -> i32 {
    let zero = |v: Option<VarnodeId>| v.and_then(|v| constant(data, v)) == Some(0);
    let mut tests = Vec::new();
    for call in data.obank().iter_code(CPUI_CALLOTHER) {
        if !matches!(builtin(data, call), Some(BUILTIN_MEMCMP | BUILTIN_STRCMP)) {
            continue;
        }
        let Some(r) = op(data, call).and_then(|p| p.get_out()) else { continue };
        let sign = |above: bool| {
            data.vbank().get(r).into_iter().flat_map(|n| n.descend_iter()).find_map(|u| {
                let p = op(data, u).filter(|p| p.code() == CPUI_INT_SLESS)?;
                let (a, b) = (p.get_in(0), p.get_in(1));
                (if above { zero(a) && b == Some(r) } else { a == Some(r) && zero(b) }).then(|| p.get_out())?
            })
        };
        let (Some(above), Some(below)) = (sign(true), sign(false)) else { continue };
        for u in data.vbank().get(above).into_iter().flat_map(|n| n.descend_iter()) {
            let Some(p) = op(data, u) else { continue };
            let both = [(0, 1), (1, 0)].iter().any(|&(i, j)| p.get_in(i) == Some(above) && p.get_in(j) == Some(below));
            if matches!(p.code(), CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL) && both {
                tests.push((u, r));
            }
        }
    }
    let mut done = 0;
    for (test, r) in tests {
        let zero = data.new_constant(data.vbank().get(r).map_or(4, |v| v.get_size()), 0);
        if data.op_set_input(test, r, 0).is_err() || data.op_set_input(test, zero, 1).is_err() {
            break;
        }
        done += 1;
    }
    done
}

fn op(data: &Funcdata, id: OpId) -> Option<&PcodeOp> {
    data.obank().get(id).filter(|o| !o.is_dead())
}

/// The builtin a live CALLOTHER names.
pub(crate) fn builtin(data: &Funcdata, id: OpId) -> Option<u32> {
    let o = op(data, id).filter(|o| o.code() == CPUI_CALLOTHER)?;
    u32::try_from(constant(data, o.get_in(0)?)?).ok()
}

/// The most blocks in a row an inlined copy is followed over.
const MAX_BLOCKS: usize = 8;

/// How an op touches memory the builtins may touch.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Touch {
    No,
    Reads,
    Writes,
}

/// What pointers can reach of the function's frame.
struct Frame(RefCell<Option<AliasChecker>>);

impl Frame {
    /// Can a pointer reach the slot `v` is in?
    fn reached(&self, data: &Funcdata, v: &Varnode) -> bool {
        let mut checker = self.0.borrow_mut();
        let Some(checker) = checker.as_mut() else { return true };
        let mut access = data.alias_gather_access();
        let last = v.get_offset().wrapping_add(v.get_size().max(1) as u64 - 1);
        [v.get_offset(), last].into_iter().any(|at| {
            checker.has_local_alias(Some((Rc::clone(v.get_space()), at)), &mut access)
                || checker.has_parameter_alias(at, &mut access)
        })
    }
}

fn touch(data: &Funcdata, frame: &Frame, id: OpId) -> Touch {
    let Some(o) = op(data, id) else { return Touch::No };
    match o.code() {
        CPUI_LOAD => Touch::Reads,
        CPUI_STORE | CPUI_CALL | CPUI_CALLIND => Touch::Writes,
        CPUI_CALLOTHER => match builtin(data, id) {
            Some(BUILTIN_STRLEN | BUILTIN_STRCMP | BUILTIN_MEMCMP) => Touch::Reads,
            _ => Touch::Writes,
        },
        CPUI_INDIRECT | CPUI_BRANCH => Touch::No,
        _ => {
            // No builtin touches a slot no pointer reaches, such as an argument
            // pushed for a later call. What a slot holds on entry, as a parameter
            // does, is a value: `other_half` checks that it is not written.
            let shared = |v: VarnodeId, read: bool| {
                data.vbank().get(v).filter(|n| !(read && n.is_read_only())).is_some_and(|n| {
                    let slot = n.get_space().get_type() == spacetype::IPTR_SPACEBASE && n.is_addr_tied();
                    n.is_persist() || (slot && !(read && n.is_input()) && frame.reached(data, n))
                })
            };
            if o.get_out().is_some_and(|v| shared(v, false)) {
                Touch::Writes
            } else if (0..o.num_input()).filter_map(|i| o.get_in(i)).any(|v| shared(v, true)) {
                Touch::Reads
            } else {
                Touch::No
            }
        }
    }
}

/// The ops that run after `first` and before anything branches or joins: the
/// rest of its block, and the blocks it alone leads to that only it leads to.
fn following(data: &Funcdata, first: OpId) -> Vec<OpId> {
    let graph = data.bblocks_ref();
    let Some(mut block) = op(data, first).and_then(|p| p.get_parent()) else { return Vec::new() };
    let mut ops: Vec<OpId> = data.bb_ops(block).into_iter().skip_while(|&o| o != first).skip(1).collect();
    for _ in 0..MAX_BLOCKS {
        if graph.block(block).size_out() != 1 {
            break;
        }
        let next = graph.block(block).get_out(0);
        if graph.block(next).size_in() != 1 {
            break;
        }
        ops.extend(data.bb_ops(next));
        block = next;
    }
    ops
}

/// The ops between `first` and `second`, `None` when `second` does not follow.
fn between(data: &Funcdata, first: OpId, second: OpId) -> Option<Vec<OpId>> {
    let mut ops = following(data, first);
    let at = ops.iter().position(|&o| o == second)?;
    ops.truncate(at);
    Some(ops)
}

/// Are `a` and `b` one value: the same varnode, constant, or pure op of the same
/// values?
fn same(data: &Funcdata, a: VarnodeId, b: VarnodeId, depth: u32) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (constant(data, a), constant(data, b)) {
        return x == y && data.vbank().get(a).map(|v| v.get_size()) == data.vbank().get(b).map(|v| v.get_size());
    }
    let def = |v: VarnodeId| op(data, data.vbank().get(v)?.get_def()?);
    let (Some(p), Some(q)) = (def(a), def(b)) else { return false };
    depth < 8
        && p.code() == q.code()
        && PURE.contains(&p.code())
        && p.num_input() == q.num_input()
        && (0..p.num_input())
            .all(|i| matches!((p.get_in(i), q.get_in(i)), (Some(x), Some(y)) if same(data, x, y, depth + 1)))
}

/// `a - b`, when it is a constant.
fn distance(data: &Funcdata, a: &Affine, b: &Affine) -> Option<u64> {
    let mut gap = a.clone().less(b)?;
    // Two ops of one value cancel.
    while let Some((i, j)) = (0..gap.terms.len())
        .flat_map(|i| (i + 1..gap.terms.len()).map(move |j| (i, j)))
        .find(|&(i, j)| gap.opposite(i, j) && same(data, gap.terms[i].0, gap.terms[j].0, 0))
    {
        gap.terms.remove(j);
        gap.terms.remove(i);
    }
    gap.terms.is_empty().then_some(gap.k)
}

/// The length `m` of which `words` is `m & ~3` (or `~1`, `~7`) and `rest` the
/// remainder. A constant pair that could be such halves has their sum; any other
/// is two copies that lie side by side.
enum Whole {
    Value(VarnodeId),
    Constant(u64),
}

fn whole_length(data: &Funcdata, words: VarnodeId, rest: VarnodeId) -> Option<Whole> {
    if let (Some(a), Some(b)) = (constant(data, words), constant(data, rest)) {
        let halves = b < 8 && a % (b + 1).next_power_of_two() == 0 && a <= i32::MAX as u64;
        return halves.then_some(Whole::Constant(a + b));
    }
    let def = |v: VarnodeId| op(data, data.vbank().get(v)?.get_def()?);
    let fixed = |o: &PcodeOp| constant(data, o.get_in(1)?);
    let width = data.vbank().get(words)?.get_size();
    let all = if width >= 8 { u64::MAX } else { (1u64 << (8 * width)) - 1 };
    // `and ecx, 3` clears the high half of a 64-bit count.
    let through = |v: VarnodeId, code: OpCode| def(v).filter(|o| o.code() == code).and_then(|o| o.get_in(0)).unwrap_or(v);
    let r = def(through(rest, CPUI_INT_ZEXT)).filter(|o| o.code() == CPUI_INT_AND)?;
    let low = fixed(r).filter(|k| matches!(k, 1 | 3 | 7))?;
    let low_part = r.get_in(0)?;
    let low_whole = match def(low_part) {
        Some(o) if o.code() == CPUI_SUBPIECE && fixed(o) == Some(0) => o.get_in(0)?,
        _ => low_part,
    };
    let w = def(words)?;
    let m = match w.code() {
        CPUI_INT_AND if fixed(w)? == all & !low => w.get_in(0)?,
        CPUI_INT_MULT | CPUI_INT_LEFT => {
            let shift = (low + 1).trailing_zeros() as u64;
            let factor = if w.code() == CPUI_INT_MULT { low + 1 } else { shift };
            let half = def(w.get_in(0)?).filter(|o| o.code() == CPUI_INT_RIGHT)?;
            if fixed(w)? != factor || fixed(half)? != shift {
                return None;
            }
            half.get_in(0)?
        }
        _ => return None,
    };
    same(data, m, low_whole, 0).then_some(Whole::Value(m))
}

/// The copy or fill that finishes what `call` starts.
fn other_half(data: &Funcdata, frame: &Frame, call: OpId) -> Option<OpId> {
    let id = builtin(data, call).filter(|id| matches!(*id, BUILTIN_MEMCPY | BUILTIN_MEMSET))?;
    let c = op(data, call)?;
    let ops = following(data, call);
    let second = ops.iter().copied().find(|&o| touch(data, frame, o) != Touch::No)?;
    if builtin(data, second) != Some(id) {
        return None;
    }
    let s = op(data, second)?;
    whole_length(data, c.get_in(3)?, s.get_in(3)?)?;
    // A frame location the second half writes must still hold, where the first
    // half is, the value the second finds in it.
    let moves = |guard: OpId| {
        op(data, guard).and_then(|p| p.get_in(0)).and_then(|v| data.vbank().get(v)).is_some_and(|v| {
            v.get_def().is_none_or(|d| indirect_on(data, d, call) || !ops.contains(&d))
        })
    };
    let effects: Vec<OpId> = ops.iter().copied().filter(|&o| indirect_on(data, o, second)).collect();
    if !effects.iter().copied().all(moves) {
        return None;
    }
    let until = ops.iter().position(|&o| o == second)?;
    let read = |v: VarnodeId| {
        data.vbank().get(v).is_some_and(|n| {
            n.is_input()
                && effects.iter().any(|&g| {
                    let written = op(data, g).and_then(|p| p.get_out()).and_then(|w| data.vbank().get(w));
                    written.is_none_or(|w| w.overlap(n) >= 0 || n.overlap(w) >= 0)
                })
        })
    };
    if ops[..until].iter().filter_map(|&o| op(data, o)).any(|p| (0..p.num_input()).filter_map(|i| p.get_in(i)).any(read)) {
        return None;
    }
    let length = sum_of(data, c.get_in(3)?)?;
    let follows = |slot: i32| {
        let (from, to) = (sum_of(data, c.get_in(slot)?)?, sum_of(data, s.get_in(slot)?)?);
        (distance(data, &to, &from.and(&length)?)? == 0).then_some(())
    };
    follows(1)?;
    if id == BUILTIN_MEMCPY {
        follows(2)?;
        // Two copies that each stop short of their source can make one that does not.
        let gap = distance(data, &sum_of(data, c.get_in(1)?)?, &sum_of(data, c.get_in(2)?)?);
        if let (Some(gap), Some(a), Some(b)) = (gap, constant(data, c.get_in(3)?), constant(data, s.get_in(3)?)) {
            let width = data.vbank().get(c.get_in(1)?)?.get_size();
            let below = mask(width) & gap.wrapping_neg();
            if gap.min(below) < a.wrapping_add(b) {
                return None;
            }
        }
    } else if constant(data, c.get_in(2)?)? != constant(data, s.get_in(2)?)? {
        return None;
    }
    Some(second)
}

fn join_halves(data: &mut Funcdata, call: OpId, second: OpId) -> KunaResult<()> {
    let length = |data: &Funcdata, o: OpId| op(data, o).and_then(|p| p.get_in(3));
    let (Some(words), Some(rest)) = (length(data, call), length(data, second)) else { return Ok(()) };
    let whole = match whole_length(data, words, rest) {
        Some(Whole::Value(m)) => m,
        Some(Whole::Constant(n)) => {
            let width = data.vbank().get(words).map_or(4, |v| v.get_size());
            data.new_constant(width, n)
        }
        None => return Ok(()),
    };
    // What the second half does to the frame, the one call now does.
    let effects: Vec<OpId> = data
        .bb_ops(op(data, second).and_then(|p| p.get_parent()).expect("a live op has a block"))
        .into_iter()
        .filter(|&o| indirect_on(data, o, second))
        .collect();
    for guard in effects {
        let (Some(before), Some(after)) = (op(data, guard).and_then(|p| p.get_in(0)), op(data, guard).and_then(|p| p.get_out()))
        else {
            continue;
        };
        let kept = data.vbank().get(before).and_then(|v| v.get_def()).is_some_and(|d| indirect_on(data, d, call));
        if kept {
            data.total_replace(after, before)?;
            data.op_destroy(guard);
        } else {
            let iop = data.new_varnode_iop(call);
            data.op_set_input(guard, iop, 1)?;
            data.op_uninsert(guard);
            data.op_insert_before(guard, call);
        }
    }
    data.op_set_input(call, whole, 3)?;
    let own = op(data, second).map_or(0, |p| p.get_addlflags()) & pcodeop_addlflags::kuna_framebuiltin;
    if let Some(p) = data.obank_mut().get_mut(call).filter(|_| own != 0) {
        p.set_additional_flag(own);
    }
    let unread: Vec<VarnodeId> =
        op(data, second).map(|p| (1..p.num_input()).filter_map(|i| p.get_in(i)).collect()).unwrap_or_default();
    data.op_destroy(second);
    sweep(data, unread.into_iter().chain([words]).collect());
    Ok(())
}

/// A literal stored word by word after the end of a string, its terminator and
/// all: the string, where the literal is in the image, and the stores in the
/// order they run.
struct Appended {
    length: OpId,
    onto: VarnodeId,
    literal: u64,
    stores: Vec<OpId>,
}

/// The literal the code after the `strlen` `length` appends to its string. Every
/// store takes its value from read-only memory, as far into the literal as it
/// writes past the string's end; together they write each byte of it once, the
/// last the only zero; and nothing between the `strlen` and the last of them
/// touches memory otherwise, but for reads before the first.
fn appended(data: &Funcdata, frame: &Frame, length: OpId) -> Option<Appended> {
    if is_routine(data, "strcat") {
        return None;
    }
    let p = op(data, length)?;
    let onto = p.get_in(1)?;
    let end = sum_of(data, onto)?.and(&sum_of(data, p.get_out()?)?)?;
    let space = data.get_arch().manage().get_default_data_space()?;
    let mut literal = None;
    let mut stores = Vec::new();
    let mut written: Vec<Option<u8>> = Vec::new();
    for o in following(data, length) {
        let store = op(data, o).filter(|p| p.code() == CPUI_STORE);
        let Some(p) = store else {
            match touch(data, frame, o) {
                Touch::Reads if stores.is_empty() => continue,
                Touch::No => continue,
                _ => return None,
            }
        };
        let at = usize::try_from(distance(data, &sum_of(data, p.get_in(1)?)?, &end)?).ok().filter(|&at| at < MAX_LITERAL)?;
        let value = data.vbank().get(copied(data, p.get_in(2)?))?;
        if !value.is_read_only() || value.get_space().get_index() != space.get_index() {
            return None;
        }
        let from = value.get_offset().wrapping_sub(at as u64);
        if *literal.get_or_insert(from) != from {
            return None;
        }
        let mut bytes = vec![0u8; value.get_size() as usize];
        data.get_arch().loader_fill(&mut bytes, value.get_addr()).ok()?;
        written.resize(written.len().max(at + bytes.len()), None);
        for (slot, byte) in written[at..].iter_mut().zip(bytes) {
            if slot.replace(byte).is_some() {
                return None;
            }
        }
        stores.push(o);
        if let Some(text) = written.iter().copied().collect::<Option<Vec<u8>>>() {
            if text.contains(&0) {
                let whole = text.iter().position(|&b| b == 0) == Some(text.len() - 1) && text.len() > 1;
                let found = Appended { length, onto, literal: literal?, stores };
                return (whole && guards_move(data, &found.stores)).then_some(found);
            }
        }
    }
    None
}

/// The longest literal one append may write, terminator included.
const MAX_LITERAL: usize = 0x400;

/// The INDIRECTs heritage put on the store `by`.
fn guards(data: &Funcdata, by: OpId) -> Vec<OpId> {
    let Some(block) = op(data, by).and_then(|p| p.get_parent()) else { return Vec::new() };
    data.bb_ops(block).into_iter().filter(|&o| indirect_on(data, o, by)).collect()
}

/// Can what each store but the last does to the frame be done by one call in the
/// place of the last? A slot's value after a store must be read only by the
/// guards of the later ones, or only after the last.
fn guards_move(data: &Funcdata, stores: &[OpId]) -> bool {
    let (Some((&last, earlier)), Some(&first)) = (stores.split_last(), stores.first()) else { return false };
    let Some(span) = between(data, first, last) else { return earlier.is_empty() };
    let later: Vec<OpId> = stores.iter().flat_map(|&s| guards(data, s)).collect();
    earlier.iter().flat_map(|&s| guards(data, s)).all(|g| {
        let Some(value) = op(data, g).and_then(|p| p.get_out()).and_then(|v| data.vbank().get(v)) else { return false };
        value.descend_iter().all(|u| later.contains(&u)) || !value.descend_iter().any(|u| later.contains(&u) || span.contains(&u))
    })
}

/// Put one `strcat` in the place of the last store of `found`.
fn append(data: &mut Funcdata, found: &Appended) -> KunaResult<()> {
    let Some((&last, earlier)) = found.stores.split_last() else { return Ok(()) };
    let width = data.vbank().get(found.onto).map_or(4, |v| v.get_size());
    let id = data.new_constant(4, BUILTIN_STRCAT as u64);
    let source = data.new_constant(width, found.literal);
    insert(data, CPUI_CALLOTHER, &[id, found.onto, source], 0, last)?;
    let ops = data.bb_ops(op(data, last).and_then(|p| p.get_parent()).expect("a live op has a block"));
    let call = ops.iter().position(|&o| o == last).and_then(|at| ops.get(at.wrapping_sub(1))).copied();
    let call = call.ok_or_else(|| KunaError::lowlevel("strmerge: no call"))?;
    let own_frame = sum_of(data, found.onto)
        .is_none_or(|a| a.terms.iter().any(|&(v, _)| data.vbank().get(v).is_none_or(|n| n.is_spacebase())));
    if let Some(p) = data.obank_mut().get_mut(call).filter(|_| own_frame) {
        p.set_additional_flag(pcodeop_addlflags::kuna_framebuiltin);
    }
    let later: Vec<OpId> = found.stores.iter().flat_map(|&s| guards(data, s)).collect();
    for guard in earlier.iter().flat_map(|&s| guards(data, s)).collect::<Vec<_>>() {
        let (Some(before), Some(after)) = (op(data, guard).and_then(|p| p.get_in(0)), op(data, guard).and_then(|p| p.get_out()))
        else {
            continue;
        };
        if data.vbank().get(after).is_some_and(|v| v.descend_iter().any(|u| later.contains(&u))) {
            data.total_replace(after, before)?;
            data.op_destroy(guard);
        } else {
            let iop = data.new_varnode_iop(call);
            data.op_set_input(guard, iop, 1)?;
            data.op_uninsert(guard);
            data.op_insert_before(guard, call);
        }
    }
    for guard in guards(data, last) {
        let iop = data.new_varnode_iop(call);
        data.op_set_input(guard, iop, 1)?;
    }
    for &store in &found.stores {
        let old: Vec<VarnodeId> = op(data, store).into_iter().flat_map(|p| [p.get_in(1), p.get_in(2)]).flatten().collect();
        data.op_destroy(store);
        sweep(data, old);
    }
    forget(data, found.length);
    Ok(())
}

/// Destroy `length`, a `strlen` the append has used, when all that is made of its
/// result is values nothing reads.
fn forget(data: &mut Funcdata, length: OpId) {
    let Some(result) = op(data, length).and_then(|p| p.get_out()) else { return };
    let mut made: Vec<OpId> = Vec::new();
    let mut work = vec![result];
    while let Some(v) = work.pop() {
        let Some(n) = data.vbank().get(v) else { return };
        if n.is_persist() || n.is_addr_tied() || n.is_auto_live() || made.len() > 64 {
            return;
        }
        for u in n.descend_iter() {
            let Some(p) = op(data, u) else { return };
            let value = PURE.contains(&p.code()) || matches!(p.code(), CPUI_PTRSUB | CPUI_PTRADD | CPUI_CAST);
            let Some(out) = p.get_out().filter(|_| value) else { return };
            if !made.contains(&u) {
                made.push(u);
                work.push(out);
            }
        }
    }
    // Readers first.
    while let Some(i) = made.iter().position(|&u| {
        op(data, u).and_then(|p| p.get_out()).and_then(|v| data.vbank().get(v)).is_none_or(|n| n.num_descend() == 0)
    }) {
        data.op_destroy(made.swap_remove(i));
    }
    if made.is_empty() {
        sweep(data, vec![result]);
    }
}

/// Destroy the ops of `work`'s values that nothing reads, and what they alone
/// read: pure ops and `strlen`.
fn sweep(data: &mut Funcdata, mut work: Vec<VarnodeId>) {
    while let Some(v) = work.pop() {
        let Some(n) = data.vbank().get(v) else { continue };
        if n.num_descend() != 0 || n.is_persist() || n.is_addr_tied() || n.is_auto_live() {
            continue;
        }
        let Some(d) = n.get_def() else { continue };
        let Some(o) = op(data, d) else { continue };
        let unread = PURE.contains(&o.code())
            || matches!(o.code(), CPUI_PTRSUB | CPUI_CAST)
            || builtin(data, d) == Some(BUILTIN_STRLEN);
        if !unread {
            continue;
        }
        work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)));
        data.op_destroy(d);
    }
}

/// A copy of a whole string: the string, and the one it is added to the end of.
struct Text {
    source: VarnodeId,
    onto: Option<VarnodeId>,
}

fn whole_string(data: &Funcdata, frame: &Frame, call: OpId) -> Option<Text> {
    if builtin(data, call) != Some(BUILTIN_MEMCPY) {
        return None;
    }
    let c = op(data, call)?;
    let (dest, source) = (sum_of(data, c.get_in(1)?)?, sum_of(data, c.get_in(2)?)?);
    let length = sum_of(data, c.get_in(3)?)?;
    let unchanged = |from: OpId| between(data, from, call).is_some_and(|ops| ops.iter().all(|&o| touch(data, frame, o) != Touch::Writes));
    // A term that is the length of a string nothing has changed since: the
    // string, and the sum without it.
    let of_string = |sum: &Affine| {
        sum.terms.iter().enumerate().filter(|(_, t)| t.1 == 1).find_map(|(i, t)| {
            let d = data.vbank().get(t.0)?.get_def()?;
            if builtin(data, d) != Some(BUILTIN_STRLEN) || !unchanged(d) {
                return None;
            }
            let text = op(data, d)?.get_in(1)?;
            let mut rest = sum.clone();
            rest.terms.remove(i);
            Some((text, rest))
        })
    };
    let (text, rest) = of_string(&length)?;
    if !rest.terms.is_empty() || rest.k != 1 || distance(data, &source, &sum_of(data, text)?)? != 0 {
        return None;
    }
    let onto = of_string(&dest).and_then(|(text, rest)| {
        (distance(data, &rest, &sum_of(data, text)?)? == 0).then_some(text)
    });
    let name = if onto.is_some() { "strcat" } else { "strcpy" };
    (!is_routine(data, name)).then_some(Text { source: text, onto })
}

fn name_string(data: &mut Funcdata, call: OpId, text: &Text) -> KunaResult<()> {
    let old: Vec<VarnodeId> =
        op(data, call).map(|p| (1..p.num_input()).filter_map(|i| p.get_in(i)).collect()).unwrap_or_default();
    let id = if text.onto.is_some() { BUILTIN_STRCAT } else { BUILTIN_STRCPY };
    let id = data.new_constant(4, id as u64);
    data.op_set_input(call, id, 0)?;
    if let Some(onto) = text.onto {
        data.op_set_input(call, onto, 1)?;
    }
    data.op_set_input(call, text.source, 2)?;
    data.op_remove_input(call, 3);
    sweep(data, old);
    Ok(())
}
