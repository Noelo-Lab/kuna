//! (kuna) `passthrough` at an indirect call: the registers every function its
//! slot is known to hold takes.
//!
//! A direct call asks its callee. An indirect call has no callee to ask, but
//! `call *releasers(,%rax,8)` or `call *runtime_hook(%rip)` names the memory
//! slot its target is loaded from, and the program says what that slot holds:
//! the function addresses the image initializes it with, and the ones the
//! program's own stores write into it. When every non-NULL one of them takes a
//! register `R` (a declared library prototype -- `free` takes `rdi` -- or a
//! recovered one whose body reads `R`), a register the calling function only
//! forwards to the call is an argument of it, on the terms a direct call has.
//!
//! # What is walked
//!
//! [`seed`] runs where the translator is reachable, before the pipeline. It
//! walks the function's own instructions once ([`scan`]) tracking the registers
//! that hold a constant, a masked index, or a value loaded from such a slot. A
//! `CALLIND` whose target is a load from `base`, or from `base + index * scale`
//! with an index the code masks (`which & 1`), names its slot. The same walk,
//! taken over every function symbol the image has once per run, and over every
//! address a walked call targets ([`program_facts`]), lists the constant stores
//! into memory, the constants a call is handed in an argument register, and the
//! functions whose address the code takes.
//!
//! # What is refused
//!
//! * an indexed slot whose index the code does not mask, or masks above 64
//!   entries, or whose scale is not the pointer width;
//! * a slot word holding a non-NULL value that is no function symbol, or one
//!   a store of another width writes, or one the loader cannot read (unknown, not zero);
//! * every slot, when the loader's fixup coverage is not complete (some relocation table
//!   unread, or no list), since the image's bytes are then no run-time value; and a slot
//!   word a load-time fixup the loader did not apply writes;
//! * a slot known to hold more than [`MAX_TARGETS`] functions;
//! * a slot none of whose functions counts (below), as a `.bss` hook only a setter fills;
//! * a known function whose declaration is variadic, or places a parameter itself or where
//!   the model has no place, since what it takes is then not read, or two known functions
//!   with no register in common.
//!
//! # Who can write the slot
//!
//! The known functions are all the slot can hold when every writer is known. Then each of
//! them counts, by its declaration or by what its body's recovery states, and one that has
//! neither refuses the slot. A writer is not known when
//!
//! * a walk sees a store of a value it cannot name, or of the storing function's own
//!   parameter (a setter) while a caller is not seen: one passes a non-constant, there is
//!   none, another module can call the setter, or its address is taken, sits in a data word
//!   or is named by a cut function's bytes;
//! * the data symbol that holds the slot (the slot itself, without one) has an address the
//!   program hands to a call or tail jump, stores as a value or returns, adds an unbounded
//!   term to, or loses at a join of two paths, in a select or in an operation the walk does
//!   not follow (a store through it is one no walk sees), or one a data word of the image
//!   points into (the ranges the loader's program headers and dynamic section name as metadata
//!   aside, never a section by its name; a region that cannot be read counts as one that does);
//! * another module can write it: a shared library exports it, or an executable whose
//!   loader checks do not pass ([`ClosedWorld::Closed`]: no dynamic-loading entry point in
//!   its symbol tables, and either no `PT_INTERP` and no `PT_DYNAMIC` or every `DT_NEEDED`
//!   entry exactly a known system soname; `LD_PRELOAD`-style interposition is outside the
//!   analysis). A loader that reports nothing is [`ClosedWorld::Open`];
//! * a cut function's bytes name the object, a cut function's extent is unknown or above
//!   [`MAX_CUT_BYTES`], or the walks decode more than [`MAX_PROGRAM_INSNS`].
//!
//! Then only the functions with a declared prototype count (a library's, debug information's
//! or the user's), not one a decompile parked (`protoorder lock`, `callbacktype`), so that
//! the answer does not depend on which bodies were decompiled before. The argument is then
//! possible, not certain: C lets a program store a pointer to a function of another type and
//! convert it back. jansson's `do_free`, which starts as `free` and which
//! `json_set_alloc_funcs` replaces, is such a slot.
//!
//! A store loaded from an import's GOT slot names that import, as does a table word
//! an absolute relocation fills with an undefined function plus zero (`R_X86_64_64
//! free`): its library prototype is on the image's PLT stub or GOT slot of that name, or in
//! [`Architecture::unplaced_prototypes`] when only data names the import.
//!
//! A jump through one fixed word (`jmp *hook(%rip)`) is a tail call where flow makes it
//! one, and names its slot like a call. The function still counts as cut, as the jump
//! may also go to a label of its own.
//!
//! A function whose walk is cut (an undecodable instruction, an indirect jump,
//! the instruction budget) may store into any slot and call any function from the
//! part no walk decoded. The walk itself keeps every register that holds a slot's
//! address where it is cut as an escape. [`sweep`] reads the constants of an
//! instruction starting at every byte of the extent (up to the next function the walks
//! know) that lies outside the instructions the walk decoded, whose constants the walk
//! recorded. It runs only for a slot with no other unknown writer, over at most
//! [`MAX_SWEEP_BYTES`] of extents; past that no slot's writers are all known. The image's
//! data words are read once for the pointers into a slot's object or to a setter.
//!
//! Enabling `lazyfuncs` disables this recovery: its function symbols depend on the
//! decompiles before. An address assembled from two constants, a function with no
//! symbol and no direct call, and a data word not aligned to the pointer width
//! are not seen.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::loadimage::ImportWord;

use crate::architecture::Architecture;
use crate::fspec::PrototypePieces;
use crate::funcdata::Funcdata;

macro_rules! tell {
    ($($a:tt)*) => {{
        use std::io::Write;
        let line = format!("{}\n", format_args!($($a)*));
        let _ = std::fs::OpenOptions::new().append(true).create(true).open(std::env::var("KUNA_IND_TRACE").unwrap()).and_then(|mut f| f.write_all(line.as_bytes()));
    }};
}

#[path = "near.rs"]
mod near;
pub(crate) use near::Refs;

thread_local!(static LIFT: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) });

fn mode() -> &'static str {
    static M: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    M.get_or_init(|| std::env::var("KUNA_IND").unwrap_or_else(|_| "full".into()))
}
fn trace() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var_os("KUNA_IND_TRACE").is_some())
}
fn pre() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var_os("KUNA_IND_PRE").is_some())
}

/// The most entries of an indexed slot taken as its extent.
const MAX_ENTRIES: u64 = 64;
/// Instructions one function's walk decodes.
const MAX_INSNS: usize = 8000;
/// The most bytes of a cut function whose bytes are swept for what they name.
const MAX_CUT_BYTES: u64 = 1 << 20;
/// The most instructions the walks of one run decode in all, past which the image's
/// facts are incomplete and any slot may have another writer.
const MAX_PROGRAM_INSNS: usize = 4_000_000;
/// The most bytes of cut functions' extents swept in one run, past which every
/// slot may have another writer.
const MAX_SWEEP_BYTES: u64 = 1 << 21;
/// The most bytes of data segments read for the pointers they hold: a segment's
/// size is the image's to choose, so past it any slot may be pointed to.
const MAX_DATA_BYTES: u64 = 1 << 28;
/// The most functions a slot is known to hold, past which it is refused: an image can hand a
/// setter any number of them.
const MAX_TARGETS: usize = 1024;
/// How far below a slot word the resolver looks for a store that overlaps it: the
/// widest single store an instruction makes (an AVX-512 register). The walk records
/// whatever width it is given; this is the consumer's lookback.
const MAX_STORE: u64 = 64;

/// The registers every function a call's slot is known to hold takes, in the order the
/// first of them takes them, with the width each takes.
#[derive(Clone, Debug, Default)]
pub struct IndirectCall {
    /// `(register storage, bytes)`.
    pub takes: Vec<(Address, int4)>,
}

/// The memory a loaded call target comes from: one word at `base`, or with a
/// non-zero `scale` the `max + 1` words `base + i * scale`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Slot {
    base: u64,
    size: u32,
    scale: u64,
    max: u64,
}

impl Slot {
    fn extent(&self) -> u64 {
        if self.scale == 0 {
            self.size as u64
        } else {
            self.max.saturating_add(1).saturating_mul(self.scale)
        }
    }

    /// How many pointers the slot is, or `None` for more than [`MAX_ENTRIES`] or for
    /// words of another width.
    fn words(&self) -> Option<u64> {
        match self.scale {
            0 => Some(1),
            n if n == self.size as u64 && self.max < MAX_ENTRIES => Some(self.max + 1),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Val {
    Const(u64),
    Idx(u64),
    Scaled(u64, u64),
    Elem(u64, u64, u64),
    /// A constant plus a term the walk cannot bound: a pointer into the object at the constant.
    Base(u64),
    Loaded(Slot),
    Param(u64, u32),
}

/// What a store into memory writes, as far as the walk can say.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Stored {
    Unknown,
    Target(u64),
    /// The storing function's own incoming register `(offset, size)`, unmodified.
    Param(u64, u32),
}

/// The constant address a value is, or is an offset from.
fn addr_of(v: &Val) -> Option<u64> {
    match v {
        Val::Const(c) | Val::Elem(c, _, _) | Val::Base(c) => Some(*c),
        _ => None,
    }
}

type Key = (int4, u64, u32);
type State = HashMap<Key, Val>;

struct Raw {
    opc: OpCode,
    out: Option<VarnodeData>,
    ins: Vec<VarnodeData>,
}

#[derive(Default)]
struct Emit {
    ops: Vec<Raw>,
    internal_flow: bool,
}

impl kuna_sleigh::translate::PcodeEmit for Emit {
    fn dump(&mut self, _addr: &Address, opc: OpCode, outvar: Option<&VarnodeData>, vars: &[VarnodeData]) {
        if matches!(opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
            && vars
                .first()
                .and_then(|v| v.space.as_ref())
                .is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
        {
            self.internal_flow = true;
        }
        self.ops.push(Raw {
            opc,
            out: outvar.cloned(),
            ins: vars.to_vec(),
        });
    }
}

/// What one function's walk found.
#[derive(Default)]
pub(crate) struct FnFacts {
    calls: BTreeMap<u64, Option<Slot>>,
    stores: Vec<(u64, u32, Stored)>,
    escapes: BTreeSet<u64>,
    /// The code addresses the code takes, so that a call the walk does not see may go there.
    taken: BTreeSet<u64>,
    sites: Vec<(u64, Vec<(u64, u32, u64)>)>,
    /// The walk was cut (an undecodable instruction, an indirect jump, the
    /// budget): the `(offset, length)` of each instruction it did decode.
    cut: Option<Vec<(u64, u32)>>,
    /// The instructions the walk decoded.
    insns: usize,
    /// Every instruction the walk decoded, `(offset, length)`, sorted.
    lens: Vec<(u64, u32)>,
    /// The calls some argument register still holds its own incoming value at.
    forwards: BTreeMap<u64, bool>,
}

/// What the calls of one function pass it.
#[derive(Default)]
struct Passed {
    /// The calls and tail jumps to it.
    calls: usize,
    /// By argument register, how many of them pass a constant there, and which.
    constants: BTreeMap<(u64, u32), (usize, BTreeSet<u64>)>,
}

/// What the whole image's walks found.
#[derive(Default)]
pub(crate) struct ProgramFacts {
    stores: BTreeMap<u64, BTreeSet<(u32, Stored, u64)>>,
    escaped: BTreeSet<u64>,
    taken: BTreeSet<u64>,
    sites: BTreeMap<u64, Passed>,
    /// The cut functions whose bytes [`cut_refs`] sweeps: `(space, entry, end, facts)`.
    cuts: Vec<(Rc<AddrSpace>, u64, u64, Rc<FnFacts>)>,
    /// The bytes of those extents.
    cut_bytes: u64,
    /// Every constant a cut function's bytes name, decoded or not, read when a
    /// slot is first a candidate; `None` past [`MAX_SWEEP_BYTES`].
    swept: std::cell::OnceCell<Option<BTreeSet<u64>>>,
    /// The facts are incomplete: a cut function's extent is unknown or above
    /// [`MAX_CUT_BYTES`], or the walks decoded more than [`MAX_PROGRAM_INSNS`]. Any slot
    /// may be written.
    blind: bool,
    /// The instructions the walks decoded.
    insns: usize,
    /// The sorted words of the image's data segments that lie inside the image.
    data: std::cell::OnceCell<Option<Vec<u64>>>,
}

fn mask(size: u32) -> u64 {
    if size >= 8 {
        u64::MAX
    } else {
        (1u64 << (size * 8)) - 1
    }
}

fn key(v: &VarnodeData) -> Option<Key> {
    Some((v.space.as_ref()?.get_index(), v.offset, v.size))
}

fn val(st: &State, v: &VarnodeData, code_idx: int4) -> Option<Val> {
    let sp = v.space.as_ref()?;
    if sp.get_type() == spacetype::IPTR_CONSTANT {
        return Some(Val::Const(v.offset & mask(v.size)));
    }
    if sp.get_index() == code_idx {
        return Some(Val::Loaded(Slot {
            base: v.offset,
            size: v.size,
            scale: 0,
            max: 0,
        }));
    }
    st.get(&key(v)?).copied()
}

/// The value an op writes, when the walk can say it.
fn compute(op: &Raw, st: &State, code_idx: int4) -> Option<Val> {
    let out_size = op.out.as_ref()?.size;
    let a = op.ins.first().and_then(|v| val(st, v, code_idx));
    let b = op.ins.get(1).and_then(|v| val(st, v, code_idx));
    let in_bits = op.ins.first().map_or(0, |v| v.size * 8);
    match op.opc {
        OpCode::CPUI_COPY => a,
        OpCode::CPUI_INT_ZEXT => match a {
            Some(Val::Const(c)) => Some(Val::Const(c)),
            Some(Val::Idx(m)) => Some(Val::Idx(m)),
            Some(Val::Base(c)) => Some(Val::Base(c)),
            _ => None,
        },
        OpCode::CPUI_INT_SEXT => match a {
            Some(Val::Const(c)) if in_bits > 0 && c < (1u64 << (in_bits - 1)) => Some(Val::Const(c)),
            Some(Val::Idx(m)) if in_bits > 0 && m < (1u64 << (in_bits - 1)) => Some(Val::Idx(m)),
            Some(Val::Base(c)) => Some(Val::Base(c)),
            _ => None,
        },
        OpCode::CPUI_SUBPIECE if b == Some(Val::Const(0)) => match a {
            Some(Val::Const(c)) => Some(Val::Const(c & mask(out_size))),
            Some(Val::Idx(m)) => Some(Val::Idx(m.min(mask(out_size)))),
            Some(Val::Base(c)) => Some(Val::Base(c)),
            _ => None,
        },
        OpCode::CPUI_INT_AND => match (a, b) {
            (Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x & y)),
            (Some(Val::Idx(i)), Some(Val::Const(m))) | (Some(Val::Const(m)), Some(Val::Idx(i))) => {
                Some(Val::Idx(i.min(m)))
            }
            (_, Some(Val::Const(m))) | (Some(Val::Const(m)), _) => Some(Val::Idx(m)),
            _ => None,
        },
        OpCode::CPUI_INT_MULT => match (a, b) {
            (Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x.wrapping_mul(y) & mask(out_size))),
            (Some(Val::Idx(m)), Some(Val::Const(k))) | (Some(Val::Const(k)), Some(Val::Idx(m))) if k > 0 => {
                Some(Val::Scaled(k, m))
            }
            _ => None,
        },
        OpCode::CPUI_INT_LEFT => match (a, b) {
            (Some(Val::Idx(m)), Some(Val::Const(k))) if k < 32 => Some(Val::Scaled(1u64 << k, m)),
            _ => None,
        },
        OpCode::CPUI_INT_ADD => match (a, b) {
            (Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x.wrapping_add(y) & mask(out_size))),
            (Some(Val::Const(c)), Some(Val::Scaled(s, m))) | (Some(Val::Scaled(s, m)), Some(Val::Const(c))) => {
                Some(Val::Elem(c, s, m))
            }
            (Some(Val::Const(c)), Some(Val::Idx(m))) | (Some(Val::Idx(m)), Some(Val::Const(c))) => {
                Some(Val::Elem(c, 1, m))
            }
            _ => a.as_ref().and_then(addr_of).or_else(|| b.as_ref().and_then(addr_of)).map(Val::Base),
        },
        OpCode::CPUI_INT_SUB => match (a, b) {
            (Some(Val::Const(x)), Some(Val::Const(y))) => Some(Val::Const(x.wrapping_sub(y) & mask(out_size))),
            _ => a.as_ref().and_then(addr_of).map(Val::Base),
        },
        OpCode::CPUI_LOAD if op.ins.first().map(|v| v.offset as int4) == Some(code_idx) => match b {
            Some(Val::Const(base)) => Some(Val::Loaded(Slot {
                base,
                size: out_size,
                scale: 0,
                max: 0,
            })),
            Some(Val::Elem(base, scale, max)) => Some(Val::Loaded(Slot {
                base,
                size: out_size,
                scale,
                max,
            })),
            _ => None,
        },
        _ => None,
    }
}

/// The addresses that go into `op` and that its result `computed` no longer names, though it
/// may hold them: a store through that result is one the walk cannot place. A number below the
/// address, as a comparison or a small mask gives, holds none, and neither does what a load
/// reads or the subtracted side of a difference.
fn lost_addresses(op: &Raw, st: &State, computed: Option<Val>) -> Vec<u64> {
    let most = match (op.opc, computed) {
        (OpCode::CPUI_LOAD, _) | (_, Some(Val::Const(_))) => return Vec::new(),
        (_, Some(Val::Idx(m))) => m,
        (OpCode::CPUI_CALLOTHER, _) => u64::MAX,
        _ => op.out.as_ref().map_or(u64::MAX, |out| mask(out.size)),
    };
    let kept = computed.as_ref().and_then(addr_of);
    let pointers = if op.opc == OpCode::CPUI_INT_SUB { 1 } else { op.ins.len() };
    let mut lost = Vec::new();
    for v in op.ins.iter().take(pointers) {
        let Some(read) = key(v) else { continue };
        let held = st.iter().filter(|(k, _)| overlaps(k, &read)).filter_map(|(_, v)| addr_of(v));
        lost.extend(held.filter(|&c| c <= most.min(mask(v.size)) && Some(c) != kept));
    }
    lost
}

/// The function a stored value names: a constant address, or the GOT slot of an
/// import it was loaded from, whose symbol carries the import's library prototype.
fn stored_target(cx: &Cx, v: Option<Val>) -> Stored {
    match v {
        Some(Val::Const(c)) => Stored::Target(c),
        Some(Val::Loaded(s)) if s.scale == 0 && cx.arch.function_import_slots.contains(&(cx.code_idx, s.base)) => {
            Stored::Target(s.base)
        }
        Some(Val::Param(o, s)) => Stored::Param(o, s),
        _ => Stored::Unknown,
    }
}

/// The argument registers holding a constant in `st`, as `(offset, size, value)`.
fn site_args(cx: &Cx, st: &State) -> Vec<(u64, u32, u64)> {
    st.iter()
        .filter_map(|(k, v)| match v {
            Val::Const(c) if k.0 == cx.reg_idx && cx.args.contains(&(k.1, k.2)) => Some((k.1, k.2, *c)),
            _ => None,
        })
        .collect()
}

/// The slot-object addresses the state holds where the walk ends early, in any register or
/// temporary: the part the walk cannot follow may store through any of them.
fn jump_escapes(st: &State) -> BTreeSet<u64> {
    st.values().filter_map(addr_of).collect()
}

fn overlaps(a: &Key, b: &Key) -> bool {
    a.0 == b.0 && a.1 < b.1 + b.2 as u64 && b.1 < a.1 + a.2 as u64
}

struct Cx<'a> {
    arch: &'a Architecture,
    reg_idx: int4,
    code_idx: int4,
    reg_space: Rc<AddrSpace>,
    args: Vec<(u64, u32)>,
    /// The executable segments `(start, size)`; empty when the image names none.
    code: Vec<(u64, u64)>,
}

impl Cx<'_> {
    fn in_code(&self, c: u64) -> bool {
        self.code.is_empty() || self.code.iter().any(|&(start, size)| c.wrapping_sub(start) < size)
    }

    fn survives_call(&self, k: &Key) -> bool {
        k.0 != self.reg_idx
            || self.arch.default_fp().is_some_and(|m| {
                m.has_effect(&Address::new(Rc::clone(&self.reg_space), k.1), k.2 as int4)
                    == crate::fspec::effect_type::UNAFFECTED
            })
    }
}

/// The code addresses the value `v` of an instruction gives the program, other than the
/// return address `next`: a constant, or what the words `v` is loaded from hold in the image
/// (a GOT word, a literal-pool word or an initialized pointer).
fn functions_named(cx: &Cx, entry: &Address, next: u64, v: Option<Val>) -> Vec<u64> {
    let mut named = match (v, entry.get_space()) {
        (Some(Val::Const(c)), _) if c != next => vec![c],
        (Some(Val::Loaded(s)), Some(space)) if s.size == space.get_addr_size() => (0..s.words().unwrap_or(0))
            .filter_map(|i| s.base.checked_add(i * s.scale))
            .filter_map(|w| read_word(cx.arch, &Address::new(Rc::clone(space), w), s.size))
            .collect(),
        _ => Vec::new(),
    };
    named.retain(|&c| cx.in_code(c));
    named
}

/// Record the slot the call or tail jump at `off` loads its target from: none once two
/// paths to it disagree.
fn note_call(calls: &mut BTreeMap<u64, Option<Slot>>, off: u64, slot: Option<Slot>) {
    calls.entry(off).and_modify(|prev| *prev = prev.filter(|p| Some(*p) == slot)).or_insert(slot);
}

/// Walk `entry`'s instructions, every path, joining states by intersection.
fn scan<T: kuna_sleigh::translate::Translate + ?Sized>(tr: &T, entry: &Address, cx: &Cx) -> FnFacts {
    let mut facts = FnFacts::default();
    let mut cands: BTreeSet<u64> = BTreeSet::new();
    let mut complete = true;
    let mut tail_jump = false;
    let mut taken: BTreeSet<u64> = BTreeSet::new();
    let mut visited: HashMap<u64, State> = HashMap::new();
    let entry_state: State = cx
        .args
        .iter()
        .map(|&(o, s)| ((cx.reg_idx, o, s), Val::Param(o, s)))
        .collect();
    let mut lens: Vec<(u64, u32)> = Vec::new();
    let mut todo: Vec<(Address, State)> = vec![(entry.clone(), entry_state)];
    let mut budget = MAX_INSNS;
    while let Some((at, mut st)) = todo.pop() {
        let off = at.get_offset();
        if let Some(prev) = visited.get(&off) {
            let merged: State = prev
                .iter()
                .filter(|(k, v)| st.get(*k) == Some(*v))
                .map(|(k, v)| (*k, *v))
                .collect();
            // An address a join drops may still be the pointer a later store writes
            // through: the walk loses where that store goes, so the address escapes.
            cands.extend(
                prev.iter()
                    .chain(st.iter())
                    .filter(|(k, v)| merged.get(*k) != Some(*v))
                    .filter_map(|(_, v)| addr_of(v)),
            );
            if merged.len() == prev.len() {
                continue;
            }
            st = merged;
        }
        visited.insert(off, st.clone());
        if budget == 0 {
            complete = false;
            cands.extend(todo.iter().map(|(_, st)| st).chain([&st]).flat_map(jump_escapes));
            break;
        }
        budget -= 1;
        facts.insns += 1;
        st.retain(|k, _| k.0 == cx.reg_idx);
        let mut emit = Emit::default();
        let t0 = std::time::Instant::now();
        let lifted = tr.one_instruction(&mut emit, &at);
        LIFT.with(|l| l.set(l.get() + t0.elapsed().as_secs_f64()));
        let len = match lifted {
            Ok(n) if n > 0 => n,
            _ => {
                complete = false;
                cands.extend(jump_escapes(&st));
                continue;
            }
        };
        lens.push((off, len as u32));
        let next = off.wrapping_add(len as u64);
        let mut written: Vec<Key> = Vec::new();
        let mut replaced: Vec<u64> = Vec::new();
        let mut targets: Vec<(Address, State)> = Vec::new();
        let mut ends = false;
        for op in &emit.ops {
            match op.opc {
                OpCode::CPUI_STORE if op.ins.first().map(|v| v.offset as int4) == Some(cx.code_idx) => {
                    let ptr = op.ins.get(1).and_then(|v| val(&st, v, cx.code_idx));
                    let value = op.ins.get(2);
                    let stored = value.and_then(|v| val(&st, v, cx.code_idx));
                    if let Some(c) = stored.as_ref().and_then(addr_of) {
                        if c != next {
                            cands.insert(c);
                        }
                    }
                    taken.extend(functions_named(cx, entry, next, stored));
                    match ptr {
                        Some(Val::Const(a)) => {
                            let size = value.map_or(0, |v| v.size);
                            facts.stores.push((a, size, stored_target(cx, stored)));
                        }
                        Some(Val::Elem(base, _, _)) | Some(Val::Base(base)) => {
                            facts.escapes.insert(base);
                        }
                        _ => {}
                    }
                    continue;
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    let mut own_slot: Option<(u64, u64)> = None;
                    if op.opc == OpCode::CPUI_CALL {
                        if let Some(t) = op
                            .ins
                            .first()
                            .filter(|v| v.space.as_ref().is_some_and(|s| s.get_index() == cx.code_idx))
                        {
                            facts.sites.push((t.offset, site_args(cx, &st)));
                        }
                    }
                    if op.opc == OpCode::CPUI_CALLIND {
                        let slot = match op.ins.first().and_then(|v| val(&st, v, cx.code_idx)) {
                            Some(Val::Loaded(s)) => Some(s),
                            _ => None,
                        };
                        own_slot = slot.map(|s| (s.base, s.base.saturating_add(s.extent())));
                        taken.extend(functions_named(cx, entry, next, slot.map(Val::Loaded)));
                        note_call(&mut facts.calls, off, slot);
                        let fwd = st.iter().any(|(k, v)| matches!(v, Val::Param(o, s) if k.0 == cx.reg_idx && k.1 == *o && k.2 == *s));
                        facts.forwards.entry(off).and_modify(|f| *f &= fwd).or_insert(fwd);
                    }
                    for (k, v) in st.iter() {
                        if let Some(c) = addr_of(v) {
                            let inside = own_slot.is_some_and(|(lo, hi)| (lo..hi).contains(&c));
                            if !inside && k.0 == cx.reg_idx && cx.args.iter().any(|(o, s)| overlaps(k, &(k.0, *o, *s)))
                            {
                                cands.insert(c);
                            }
                        }
                    }
                    st.retain(|k, _| cx.survives_call(k));
                    continue;
                }
                OpCode::CPUI_RETURN => {
                    cands.extend(st.values().filter_map(addr_of));
                    ends = true;
                    continue;
                }
                OpCode::CPUI_BRANCHIND => {
                    // `jmp *hook(%rip)`: a tail call where flow makes it one.
                    let slot = match op.ins.first().and_then(|v| val(&st, v, cx.code_idx)) {
                        Some(Val::Loaded(s)) if s.scale == 0 => Some(s),
                        _ => None,
                    };
                    // The part no walk decodes may store through any register: every
                    // slot address a register holds escapes, not only an argument's.
                    let own = |c: &u64| slot.is_some_and(|s| c.wrapping_sub(s.base) < s.extent());
                    cands.extend(jump_escapes(&st).into_iter().filter(|c| !own(c)));
                    if let Some(s) = slot {
                        taken.extend(functions_named(cx, entry, next, Some(Val::Loaded(s))));
                        note_call(&mut facts.calls, off, slot);
                        let fwd = st.iter().any(|(k, v)| matches!(v, Val::Param(o, s) if k.0 == cx.reg_idx && k.1 == *o && k.2 == *s));
                        facts.forwards.entry(off).and_modify(|f| *f &= fwd).or_insert(fwd);
                        tail_jump = true;
                    } else {
                        complete = false;
                    }
                    ends = true;
                    continue;
                }
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    if let Some(sp) = op.ins.first().and_then(|v| v.space.as_ref()) {
                        if sp.get_type() != spacetype::IPTR_CONSTANT {
                            let target = Address::new(Rc::clone(sp), op.ins[0].offset);
                            if target != *entry && cx.arch.symboltab.find_function_across_scopes(&target).is_some() {
                                facts.sites.push((target.get_offset(), site_args(cx, &st)));
                                for (k, v) in st.iter() {
                                    if let Some(c) = addr_of(v) {
                                        if k.0 == cx.reg_idx && cx.args.iter().any(|(o, s)| overlaps(k, &(k.0, *o, *s)))
                                        {
                                            cands.insert(c);
                                        }
                                    }
                                }
                            } else {
                                targets.push((target, st.clone()));
                            }
                            if op.opc == OpCode::CPUI_BRANCH {
                                ends = true;
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let computed = compute(op, &st, cx.code_idx);
            cands.extend(lost_addresses(op, &st, computed));
            let Some(out) = op.out.as_ref() else { continue };
            if out.space.as_ref().is_some_and(|s| s.get_index() == cx.code_idx) {
                if let Some(c) = computed.as_ref().and_then(addr_of) {
                    if c != next {
                        cands.insert(c);
                    }
                }
                taken.extend(functions_named(cx, entry, next, computed));
                facts.stores.push((out.offset, out.size, stored_target(cx, computed)));
                continue;
            }
            let Some(k) = key(out) else { continue };
            taken.extend(functions_named(cx, entry, next, computed));
            replaced.extend(st.iter().filter(|(o, _)| overlaps(o, &k)).filter_map(|(_, v)| addr_of(v)));
            replaced.extend(computed.as_ref().and_then(addr_of));
            st.retain(|o, _| !overlaps(o, &k));
            written.push(k);
            if let Some(v) = computed {
                st.insert(k, v);
            }
        }
        // A select (`csel`): which of the values a register gets is not known, so each
        // address among them escapes, as at a join.
        if emit.internal_flow {
            cands.extend(replaced);
            for k in &written {
                st.remove(k);
            }
        }
        for t in targets {
            todo.push(t);
        }
        if !ends {
            todo.push((&at + len as i64, st));
        }
    }
    facts.escapes.extend(cands);
    facts.taken = taken;
    if !complete {
        facts.calls.clear();
    }
    if !complete || tail_jump {
        facts.cut = Some(lens.clone());
    }
    lens.sort_unstable();
    lens.dedup();
    facts.lens = lens;
    facts
}

fn reg_context(arch: &Architecture) -> Option<Cx<'_>> {
    let reg_space = Rc::clone(arch.manage().get_space_by_name("register")?);
    let code_idx = arch.manage().get_default_code_space()?.get_index();
    let args = arch
        .default_fp()
        .map(|m| {
            super::general_arg_registers(m)
                .into_iter()
                .map(|(a, s)| (a.get_offset(), s as u32))
                .collect()
        })
        .unwrap_or_default();
    Some(Cx {
        arch,
        reg_idx: reg_space.get_index(),
        code_idx,
        reg_space,
        args,
        code: code_segments(arch),
    })
}

/// The executable segments of the image, as `(start, size)`.
fn code_segments(arch: &Architecture) -> Vec<(u64, u64)> {
    arch.translate()
        .loader_rc()
        .try_borrow()
        .map(|l| l.get_segments())
        .unwrap_or_default()
        .into_iter()
        .filter(|&(_, _, flags)| flags & kuna_sleigh::loadimage::section_flags::CODE != 0)
        .map(|(start, size, _)| (start, size))
        .collect()
}

/// Every constant and code address one decoded instruction names.
fn note_refs(ops: &[Raw], cx: &Cx, out: &mut BTreeSet<u64>) {
    let mut st = State::new();
    for op in ops {
        for (j, v) in op.ins.iter().enumerate() {
            let Some(sp) = v.space.as_ref() else { continue };
            if sp.get_type() == spacetype::IPTR_CONSTANT {
                if j > 0 || !matches!(op.opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE) {
                    out.insert(v.offset & mask(v.size));
                }
            } else if sp.get_index() == cx.code_idx {
                out.insert(v.offset);
            }
        }
        if let Some(o) = op.out.as_ref().filter(|o| o.space.as_ref().is_some_and(|s| s.get_index() == cx.code_idx)) {
            out.insert(o.offset);
        }
        let computed = compute(op, &st, cx.code_idx);
        match &computed {
            Some(Val::Loaded(s)) => {
                out.insert(s.base);
            }
            Some(v) => out.extend(addr_of(v)),
            None => {}
        }
        if let Some(k) = op.out.as_ref().and_then(key) {
            st.retain(|o, _| !overlaps(o, &k));
            if let Some(v) = computed {
                st.insert(k, v);
            }
        }
    }
}

/// What a cut function's remainder can name: the constants of an instruction
/// starting at every byte of `entry..end` outside the instructions the walk decoded
/// (it recorded their constants itself), since the walk does not know where its
/// remainder starts. A byte inside a decoded instruction is not a start.
fn sweep<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    space: &Rc<AddrSpace>,
    entry: u64,
    end: u64,
    decoded: &[(u64, u32)],
    cx: &Cx,
    out: &mut BTreeSet<u64>,
) {
    let lens: HashMap<u64, u32> = decoded.iter().copied().collect();
    let mut at = entry;
    while at < end {
        if let Some(&l) = lens.get(&at) {
            at += l.max(1) as u64;
            continue;
        }
        let mut emit = Emit::default();
        let _ = tr.one_instruction(&mut emit, &Address::new(Rc::clone(space), at));
        note_refs(&emit.ops, cx, out);
        at += 1;
    }
}

/// The constants swept from the cut functions' remainders ([`sweep`]), on first use;
/// `None` when their extents total more than [`MAX_SWEEP_BYTES`] or no register
/// context is known.
fn cut_refs<'a>(prog: &'a ProgramFacts, arch: &Architecture) -> Option<&'a BTreeSet<u64>> {
    prog.swept
        .get_or_init(|| {
            if prog.cut_bytes > MAX_SWEEP_BYTES {
                return None;
            }
            let mut out = BTreeSet::new();
            if !prog.cuts.is_empty() {
                let cx = reg_context(arch)?;
                for (space, from, end, f) in &prog.cuts {
                    sweep(arch.translate(), space, *from, *end, f.cut.as_deref().unwrap_or(&[]), &cx, &mut out);
                }
            }
            Some(out)
        })
        .as_ref()
}

/// The generation of the function mappings the walks classify branches with.
fn map_generation(arch: &Architecture) -> u64 {
    arch.symboltab.function_map_generation()
}

fn facts_of(arch: &mut Architecture, entry: &Address) -> Option<Rc<FnFacts>> {
    // A walk classifies a branch with the function mappings; a new function or alias
    // makes the walks and what was taken over them stale.
    if arch.kuna_indirect_program.as_ref().is_some_and(|(g, _)| *g != map_generation(arch)) {
        arch.kuna_indirect_scan.clear();
        arch.kuna_indirect_program = None;
    }
    let k = crate::kuna_protoorder::stated_key(entry)?;
    if !arch.kuna_indirect_scan.contains_key(&k) {
        let facts = {
            let cx = reg_context(arch)?;
            scan(arch.translate(), entry, &cx)
        };
        arch.kuna_indirect_scan.insert(k, Rc::new(facts));
    }
    arch.kuna_indirect_scan.get(&k).cloned()
}

fn program_facts(arch: &mut Architecture) -> Rc<ProgramFacts> {
    let count = map_generation(arch);
    if let Some((n, p)) = &arch.kuna_indirect_program {
        if *n == count {
            return Rc::clone(p);
        }
    }
    arch.kuna_indirect_scan.clear();
    let entries = arch.symboltab.function_entries();
    // An import slot (a GOT or IAT word) carries a FunctionSymbol but holds a
    // pointer, not a body: walk only entries in an executable segment.
    let code = code_segments(arch);
    let in_code = |o: u64| code.is_empty() || code.iter().any(|&(start, size)| o.wrapping_sub(start) < size);
    let mut prog = ProgramFacts::default();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    let mut work: Vec<Address> = Vec::new();
    for e in &entries {
        if in_code(e.get_offset()) && seen.insert(e.get_offset()) {
            work.push(e.clone());
        }
    }
    let mut cut: Vec<(Address, Rc<FnFacts>)> = Vec::new();
    // Every function the symbols name, and every address a walked call targets,
    // so a function with no symbol is walked too.
    while let Some(e) = work.pop() {
        let Some(f) = facts_of(arch, &e) else { continue };
        prog.insns += f.insns;
        if prog.insns > MAX_PROGRAM_INSNS {
            prog.blind = true;
            break;
        }
        for (a, s, v) in &f.stores {
            prog.stores.entry(*a).or_default().insert((*s, *v, e.get_offset()));
        }
        prog.escaped.extend(f.escapes.iter().copied());
        prog.taken.extend(f.taken.iter().copied());
        for (callee, args) in &f.sites {
            let passed = prog.sites.entry(*callee).or_default();
            passed.calls += 1;
            for &(o, s, c) in args {
                let (calls, constants) = passed.constants.entry((o, s)).or_default();
                *calls += 1;
                constants.insert(c);
            }
            if in_code(*callee) && seen.insert(*callee) {
                if let Some(sp) = e.get_space() {
                    work.push(Address::new(Rc::clone(sp), *callee));
                }
            }
        }
        if f.cut.is_some() {
            cut.push((e, f));
        }
    }
    if !cut.is_empty() {
        let starts: Vec<u64> = seen.iter().copied().collect();
        match reg_context(arch) {
            Some(cx) => {
                for (e, f) in &cut {
                    let from = e.get_offset();
                    let end = starts
                        .get(starts.partition_point(|&s| s <= from))
                        .copied()
                        .or_else(|| cx.code.iter().find(|&&(st, sz)| from.wrapping_sub(st) < sz).map(|&(st, sz)| st + sz));
                    let (Some(end), Some(space)) = (end, e.get_space()) else {
                        prog.blind = true;
                        break;
                    };
                    if end - from > MAX_CUT_BYTES {
                        prog.blind = true;
                        break;
                    }
                    prog.cut_bytes += end - from;
                    prog.cuts.push((Rc::clone(space), from, end, Rc::clone(f)));
                }
            }
            None => prog.blind = true,
        }
    }
    let prog = Rc::new(prog);
    arch.kuna_indirect_program = Some((count, Rc::clone(&prog)));
    prog
}

/// The words of the image's data segments that lie inside the image, sorted: a
/// pointer into a slot's object, or to a function, that an initializer holds. The
/// ranges the loader's parsed structure names as metadata are skipped (never a range
/// named by a section's name); `None` when a region cannot be read.
fn data_words(arch: &Architecture, space: &Rc<AddrSpace>) -> Option<Vec<u64>> {
    let loader = arch.translate().loader_rc();
    let (segs, meta) = {
        let l = loader.try_borrow().ok()?;
        (l.get_segments(), l.kuna_metadata_ranges())
    };
    scan_data_words(&segs, &meta, space.get_addr_size() as u64, space.is_big_endian(), |at, buf| {
        loader.try_borrow_mut().is_ok_and(|mut l| l.load_fill(buf, &Address::new(Rc::clone(space), at)).is_ok())
    })
}

/// [`data_words`] over `segs` `(start, size, flags)`, reading a region with `read`.
fn scan_data_words(
    segs: &[(u64, u64, u32)],
    meta: &[(u64, u64)],
    width: u64,
    big: bool,
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
) -> Option<Vec<u64>> {
    const CHUNK: u64 = 1 << 16;
    use kuna_sleigh::loadimage::section_flags::CODE;
    let lo = segs.iter().map(|s| s.0).min().unwrap_or(0);
    let hi = segs.iter().map(|s| s.0.saturating_add(s.1)).max().unwrap_or(0);
    let data = segs.iter().filter(|s| s.2 & CODE == 0).fold(0u64, |t, s| t.saturating_add(s.1));
    if data > MAX_DATA_BYTES || width == 0 || width > 8 {
        return None;
    }
    let mut out = Vec::new();
    for &(start, size, flags) in segs {
        if flags & CODE != 0 {
            continue;
        }
        let mut off = 0;
        while off < size {
            let n = CHUNK.min(size - off);
            let mut buf = vec![0u8; n as usize];
            // A region that cannot be read is unknown, not empty.
            if !read(start + off, &mut buf) {
                return None;
            }
            let skip = (width - (start + off) % width) % width;
            let mut i = skip as usize;
            while i + width as usize <= buf.len() {
                let w = &buf[i..i + width as usize];
                let v = if big {
                    w.iter().fold(0u64, |v, b| (v << 8) | *b as u64)
                } else {
                    w.iter().rev().fold(0u64, |v, b| (v << 8) | *b as u64)
                };
                let at = start + off + i as u64;
                if v != 0 && (lo..hi).contains(&v) && !meta.iter().any(|&(a, n)| at.wrapping_sub(a) < n) {
                    out.push(v);
                }
                i += width as usize;
            }
            off += n;
        }
    }
    out.sort_unstable();
    Some(out)
}

/// Does a word of the image's data hold a value in `lo..hi`?
fn data_points_into(prog: &ProgramFacts, arch: &Architecture, space: &Rc<AddrSpace>, lo: u64, hi: u64) -> bool {
    let Some(words) = prog.data.get_or_init(|| data_words(arch, space)) else { return true };
    let at = words.partition_point(|&w| w < lo);
    words.get(at).is_some_and(|&w| w < hi)
}

/// The prototype parked on the function at `at`, one that a decompile found only with `recovered`.
fn parked<'a>(arch: &'a Architecture, at: &Address, recovered: bool) -> Option<&'a PrototypePieces> {
    let db = &arch.symboltab;
    if recovered { db.function_proto_pieces_across_scopes(at) } else { db.declared_prototype(at) }
}

/// The registers `import` takes, by the prototype [`parked`] on it. `None` without one: a
/// built-in signature describes no other library's function of that name.
fn import_takes(
    arch: &Architecture,
    space: &Rc<AddrSpace>,
    import: &ImportWord,
    recovered: bool,
) -> Option<Vec<(Address, int4)>> {
    let declared = import_declaration(arch, space, &import.name, recovered)?;
    (import.proven || !declared.kuna_library_table).then(|| declared_takes(arch, declared))
}

/// The prototype [`parked`] on the import `name`: on its PLT stub or GOT slot, or beside the
/// symbols when nothing but data names it.
fn import_declaration<'a>(
    arch: &'a Architecture,
    space: &Rc<AddrSpace>,
    name: &str,
    recovered: bool,
) -> Option<&'a PrototypePieces> {
    let db = &arch.symboltab;
    let g = db.get_global_scope()?;
    let Some(sid) = db.query_function_by_name(g, name) else {
        return arch.unplaced_prototypes.get(name);
    };
    let entry = db.entry(g, *db.symbol(sid).mapentry.first()?).addr.get_offset();
    let at = Address::new(Rc::clone(space), entry);
    let bound = arch.function_import_slots.contains(&(space.get_index(), entry))
        || arch.translate().loader_rc().try_borrow().ok()?.is_elf_import_entry(&at);
    parked(arch, &at, recovered).filter(|_| bound)
}

/// The object a slot lies in: the smallest data symbol that covers its first
/// word, else the slot itself.
fn object_extent(arch: &Architecture, space: &Rc<AddrSpace>, lo: u64, hi: u64, stride: u64) -> (u64, u64) {
    let db = &arch.symboltab;
    db.get_global_scope()
        .and_then(|g| {
            let r = db.find_container_ignore_usepoint(g, &Address::new(Rc::clone(space), lo), stride as int4)?;
            let e = db.entry(g, r);
            Some((e.get_first().min(lo), e.get_last().saturating_add(1).max(hi)))
        })
        .unwrap_or((lo, hi))
}

fn read_word(arch: &Architecture, addr: &Address, size: u32) -> Option<u64> {
    let loader = arch.translate().loader_rc();
    let mut buf = [0u8; 8];
    let n = size as usize;
    loader.try_borrow_mut().ok()?.load_fill(&mut buf[..n], addr).ok()?;
    let mut v = 0u64;
    for i in 0..n {
        let b = if addr.is_big_endian() { buf[i] } else { buf[n - 1 - i] };
        v = (v << 8) | b as u64;
    }
    Some(v)
}

/// The registers the declaration `p` takes. None, which refuses the slot, where they are not
/// read from it: a variadic one, one that states its own parameter storage (`model_storage`
/// would replace it with the model's), and one the model has no place for.
fn declared_takes(arch: &Architecture, p: &PrototypePieces) -> Vec<(Address, int4)> {
    if p.first_var_arg_slot != -1 || !p.input_storage.is_empty() {
        return Vec::new();
    }
    let storage = crate::kuna_protoorder::model_storage(p, arch).unwrap_or_default();
    storage.into_iter().take_while(|(a, _)| super::is_register(a)).collect()
}

/// The registers function `target` takes by its declaration, or with `recovered` by what a
/// decompile found too; `None` when neither says.
fn target_takes(arch: &Architecture, target: &Address, recovered: bool) -> Option<Vec<(Address, int4)>> {
    if let Some(p) = parked(arch, target, recovered) {
        return Some(declared_takes(arch, p));
    }
    if !recovered {
        return None;
    }
    let stated = arch
        .kuna_protoorder_types
        .get(&crate::kuna_protoorder::stated_key(target)?)?;
    if !stated.arity_sound {
        return Some(Vec::new());
    }
    Some(
        stated
            .inputs
            .iter()
            .take_while(|(a, _, _)| {
                super::is_register(a) && !stated.vararg_tail.contains(a) && stated.reads.iter().any(|(r, _)| r == a)
            })
            .map(|(a, s, _)| (a.clone(), *s))
            .collect(),
    )
}

/// Can code outside the image write (`writable`) or name the symbol at `a`?
fn visible(arch: &Architecture, space: &Rc<AddrSpace>, a: u64, writable: bool) -> bool {
    let loader = arch.translate().loader_rc();
    let l = loader.try_borrow();
    l.map_or(true, |l| {
        l.is_externally_visible(&Address::new(Rc::clone(space), a), writable)
    })
}

/// What the words of a slot are known to hold.
struct Held {
    /// The functions, by address, and the imports only a relocation names.
    targets: BTreeSet<u64>,
    imports: BTreeSet<ImportWord>,
    /// Every store the walks saw into the words writes a function listed here.
    known: bool,
    /// The functions that store a parameter of their own into the words.
    installers: Vec<u64>,
}

/// The functions the `words` words of `slot` are known to hold. `None` when the image's
/// bytes are no run-time value there, a store writes a part of a word, or a value is no
/// function.
fn held(
    arch: &Architecture,
    prog: &ProgramFacts,
    slot: &Slot,
    words: u64,
    closed: bool,
    space: &Rc<AddrSpace>,
    fixups: &BTreeMap<u64, u8>,
) -> Option<Held> {
    let stride = slot.size as u64;
    let mut held = Held {
        targets: BTreeSet::new(),
        imports: BTreeSet::new(),
        known: true,
        installers: Vec::new(),
    };
    for w in (0..words).map(|i| slot.base + i * stride) {
        let mut image = read_word(arch, &Address::new(Rc::clone(space), w), slot.size);
        // A load-time fixup the loader did not apply writes the word at run time; an
        // absolute relocation of an import writes exactly that import.
        let mut hits = fixups
            .range(w.saturating_sub(7)..w.saturating_add(stride))
            .filter(|(&a, &n)| a.saturating_add(n as u64) > w);
        match (hits.next(), hits.next()) {
            (None, _) => {}
            (Some((&a, &n)), None) if a == w && n as u64 == stride => {
                held.imports
                    .insert(arch.translate().loader_rc().try_borrow().ok()?.kuna_import_word(w)?);
                image = Some(0);
            }
            _ => return None,
        }
        // A word the loader cannot read is unknown, not zero.
        held.targets.insert(image?);
        for (a, list) in prog.stores.range(w.saturating_sub(MAX_STORE)..w.checked_add(stride)?) {
            for (sz, v, from) in list {
                if a.saturating_add(*sz as u64) <= w {
                    continue;
                }
                if *a != w || *sz != slot.size {
                    return None;
                }
                match v {
                    Stored::Unknown => held.known = false,
                    Stored::Target(t) => {
                        held.targets.insert(*t);
                    }
                    Stored::Param(o, s) => {
                        let sites = prog.sites.get(from);
                        // Callers the walks cannot see: another module (when the closed
                        // world is not proven), a pointer in a data word.
                        let exported_fn = visible(arch, space, *from, false);
                        held.known &= (closed || !exported_fn)
                            && (exported_fn || sites.is_some())
                            && !prog.taken.contains(from)
                            && !data_points_into(prog, arch, space, *from, from.saturating_add(1));
                        held.installers.push(*from);
                        let Some(sites) = sites else { continue };
                        let (calls, constants) =
                            sites.constants.get(&(*o, *s)).map_or((0, None), |(n, c)| (*n, Some(c)));
                        held.known &= calls == sites.calls;
                        held.targets.extend(constants.into_iter().flatten().take(MAX_TARGETS + 1));
                    }
                }
                if held.targets.len() > MAX_TARGETS {
                    return None;
                }
            }
        }
    }
    held.targets.remove(&0);
    let function = |t: &u64| {
        arch.symboltab
            .find_function_across_scopes(&Address::new(Rc::clone(space), *t))
            .is_some()
    };
    held.targets.iter().all(function).then_some(held)
}

/// The registers the functions `slot` is known to hold take, or `None` when nothing says.
/// Once another writer is possible only declared functions count: what a decompile finds
/// depends on which functions were decompiled before.
fn resolve(arch: &mut Architecture, slot: &Slot, space: &Rc<AddrSpace>) -> Option<IndirectCall> {
    let words = slot.words()?;
    let stride = slot.size as u64;
    let (lo, hi) = (slot.base, slot.base.checked_add(words * stride)?);
    // The image's bytes stand for a word's run-time value only when the loader read
    // every load-time fixup; partial or unknown coverage refuses the slot.
    let (coverage, closed) = {
        let loader = arch.translate().loader_rc();
        let l = loader.try_borrow().ok()?;
        (
            l.fixup_coverage(),
            matches!(l.closed_world(), kuna_sleigh::loadimage::ClosedWorld::Closed(_)),
        )
    };
    let kuna_sleigh::loadimage::FixupCoverage::Complete(fixups) = coverage else {
        return None;
    };
    let mode = mode();
    if mode == "scan" {
        let plain = |w: u64| fixups.range(w.saturating_sub(7)..w.saturating_add(stride)).next().is_none();
        let nameless = (0..words).map(|i| lo + i * stride).filter(|&w| plain(w)).any(|w| {
            let word = read_word(arch, &Address::new(Rc::clone(space), w), slot.size);
            word.is_none_or(|v| {
                v != 0 && arch.symboltab.find_function_across_scopes(&Address::new(Rc::clone(space), v)).is_none()
            })
        });
        if nameless {
            return None;
        }
    }
    let (olo, _) = object_extent(arch, space, lo, hi, stride);
    let open = [olo, lo].iter().any(|&a| visible(arch, space, a, true) || (!closed && visible(arch, space, a, false)));
    let t0 = std::time::Instant::now();
    let prog = match mode {
        "direct" => Rc::new(ProgramFacts { blind: true, ..Default::default() }),
        "scan" => {
            // The slot's own words first; its object only while no writer is unknown.
            let near = near::slot_facts(arch, slot, words, space, true);
            let undecided = !open && !near.blind && held(arch, &near, slot, words, closed, space, &fixups)?.known;
            if undecided { near::slot_facts(arch, slot, words, space, false) } else { near }
        }
        _ => program_facts(arch),
    };
    if trace() {
        tell!("IND facts mode={mode} slot={:#x} secs={:.4} insns={} lift_total={:.3} blind={}", slot.base, t0.elapsed().as_secs_f64(), prog.insns, LIFT.with(|l| l.get()), prog.blind);
    }
    let arch: &Architecture = arch;
    let held = held(arch, &prog, slot, words, closed, space, &fixups)?;
    let (olo, ohi) = object_extent(arch, space, lo, hi, stride);
    // A shared library's exported object is written by its loaders, an executable's only
    // when the loader's closed-world checks do not pass. The cut functions' bytes are read
    // last, for a slot nothing else opens.
    let known = held.known
        && !open
        && !prog.blind
        && prog.escaped.range(olo..ohi).next().is_none()
        && ![olo, lo]
            .iter()
            .any(|&a| visible(arch, space, a, true) || (!closed && visible(arch, space, a, false)))
        && !data_points_into(&prog, arch, space, olo, ohi)
        && cut_refs(&prog, arch).is_some_and(|swept| {
            swept.range(olo..ohi).next().is_none() && !held.installers.iter().any(|f| swept.contains(f))
        });
    let takes = held
        .imports
        .iter()
        .map(|import| import_takes(arch, space, import, known))
        .chain(
            held.targets
                .iter()
                .map(|&t| target_takes(arch, &Address::new(Rc::clone(space), t), known)),
        )
        .filter(|takes| known || takes.is_some())
        .reduce(|prev, next| {
            let (prev, next) = (prev?, next?);
            Some(
                prev.into_iter()
                    .filter_map(|(a, s)| next.iter().find(|(b, _)| *b == a).map(|(_, s2)| (a, s.min(*s2))))
                    .collect(),
            )
        })??;
    (!takes.is_empty()).then_some(IndirectCall { takes })
}

/// Name each indirect call of `data` whose slot every known target of takes a
/// register, before the pipeline runs. Inert with `passthrough` off.
pub fn seed(arch: &mut Architecture, data: &mut Funcdata) {
    // With `lazyfuncs` the symbols a decompile finds depend on the ones before it.
    if mode() == "off" || !arch.pass_through || arch.analysis_lazyfuncs || data.get_address().is_invalid() {
        return;
    }
    let any = data
        .obank()
        .iter_alive()
        .any(|id| data.obank().get(id).is_some_and(|o| o.code() == OpCode::CPUI_CALLIND));
    if !any {
        return;
    }
    // An import's PLT stub jumps through the word the dynamic loader binds, which no fact of
    // the image fills: the program is not walked for it.
    let loader = arch.translate().loader_rc();
    if loader.try_borrow().is_ok_and(|l| l.is_elf_import_entry(data.get_address())) {
        return;
    }
    // A stub bound to an export of the image is a call to that export (`kuna_pltlocal`).
    if crate::p4_calls::kuna_pltlocal::bound_definition(arch, data.get_address()).is_some() {
        return;
    }
    let Some(space) = data.get_address().get_space().map(Rc::clone) else {
        return;
    };
    let Some(own) = facts_of(arch, data.get_address()) else {
        return;
    };
    let mut out: HashMap<u64, Rc<IndirectCall>> = HashMap::new();
    // A function can call through one slot any number of times.
    let mut resolved: BTreeMap<Slot, Option<Rc<IndirectCall>>> = BTreeMap::new();
    for (call, slot) in own.calls.iter() {
        let Some(slot) = slot else { continue };
        let fwd = own.forwards.get(call).copied().unwrap_or(false);
        if trace() {
            tell!("IND call fn={:#x} call={call:#x} slot={:#x} scale={} fwd={fwd}", data.get_address().get_offset(), slot.base, slot.scale);
        }
        if pre() && !fwd {
            continue;
        }
        let ic = resolved.entry(*slot).or_insert_with(|| resolve(arch, slot, &space).map(Rc::new));
        if trace() {
            tell!("IND result fn={:#x} call={call:#x} slot={:#x} takes={:?}", data.get_address().get_offset(), slot.base, ic.as_ref().map(|i| i.takes.iter().map(|t| t.0.get_offset()).collect::<Vec<_>>()));
        }
        if let Some(ic) = ic {
            out.insert(*call, Rc::clone(ic));
        }
    }
    data.kuna_set_passthrough_indirect(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_indirect_jump_keeps_a_slot_address_held_by_a_non_argument_register() {
        // R12 (offset 0xa0 on x86-64) holds the slot object a switch case stores through.
        let mut st = State::new();
        st.insert((0, 0xa0, 8), Val::Const(0x404000));
        st.insert((0, 0x38, 8), Val::Param(0x38, 8));
        st.insert((0, 0x10, 8), Val::Base(0x5000));
        st.insert((0, 0x18, 8), Val::Idx(3));
        assert_eq!(jump_escapes(&st), BTreeSet::from([0x404000, 0x5000]));
    }

    fn word(v: u64) -> [u8; 8] {
        v.to_le_bytes()
    }

    #[test]
    fn a_section_named_like_metadata_does_not_hide_a_pointer_into_a_slot_object() {
        // One data segment 0x1000..0x1100 with a pointer to 0x1040 at 0x1008 (a section
        // called `.note.callbacks` that no program header names).
        let mut image = vec![0u8; 0x100];
        image[8..16].copy_from_slice(&word(0x1040));
        let segs = [(0x1000u64, 0x100u64, 0u32)];
        let read = |image: &Vec<u8>| {
            let image = image.clone();
            move |at: u64, buf: &mut [u8]| {
                let o = (at - 0x1000) as usize;
                buf.copy_from_slice(&image[o..o + buf.len()]);
                true
            }
        };
        let words = scan_data_words(&segs, &[], 8, false, read(&image)).expect("readable");
        assert_eq!(words, vec![0x1040], "a pointer in an unnamed-by-headers range is kept");
        let words = scan_data_words(&segs, &[(0x1008, 8)], 8, false, read(&image)).expect("readable");
        assert!(words.is_empty(), "a range the headers name is skipped");
        assert_eq!(scan_data_words(&segs, &[], 8, false, |_, _| false), None, "an unreadable region is unknown");
    }
}
