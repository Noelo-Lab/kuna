//! (kuna) Itanium constructor and destructor recovery from vptr stores — the
//! refinement of `itaniumrtti` that names `C::C` and `C::~C`.
//!
//! A constructor or destructor of a polymorphic class `C` is the one kind of
//! function that writes `C`'s vptr — the address of the first slot of `C`'s
//! primary sub-vtable — into the object it was called on. Materializing the
//! constant is not evidence: at `-O2` a factory that inlines `new C(...)`, or a
//! caller that builds a `C` on its stack, does that too. So a candidate is lifted
//! to p-code and walked along its fall-through path from the entry with a small
//! symbolic state — the first parameter is `this`, the stack pointer is the frame
//! base, spills to the frame are followed, and a call keeps only what the calling
//! convention leaves untouched — and only a STORE of a vptr constant through
//! `this + off` counts. A factory stores through `operator new`'s result and a
//! stack builder through its own frame; neither is `this`. The fall-through path
//! is a real execution path, so a store seen on it is one the function performs.
//!
//! # Which name
//!
//! * A function in `C`'s own primary sub-vtable whose stores make it `C`'s —
//!   all of them, and also those before its first call or conditional branch —
//!   is shaped like one of its virtual destructors, `C::~C`, the name a symbol
//!   table gives both the complete-object (`D1`) and the deleting (`D0`) one,
//!   which replaces its slot-index name. A virtual method that inlined a
//!   destructor behind a test (a `Release` checking its count before `delete
//!   this`) stores only after it, and one that rebuilds `*this` by placement new
//!   and goes on to build a polymorphic member, or a derived class, stores that
//!   vptr too. The ABI puts `D0` in the slot after `D1`, and `D0` stores too (it
//!   inlined `D1`), calls `D1`, or, for clang's abstract class, only traps. So a
//!   class's destructors are named from two neighbouring shaped slots, or from
//!   one whose next slot calls it or traps, and that next slot is named too when
//!   it calls it. Any other shaped slot — alone, beside a `D1` its own neighbour
//!   calls, a third, or two apart — is a method carrying a constructor's or
//!   destructor's code (`reinit() { new (this) C(); }`, `delete this`), and the
//!   class's destructors are left alone. A destructor takes only `this`; a
//!   virtual method returning `C` by value builds it in the return slot it is
//!   passed first, reads its own `this` from the second parameter, and returns
//!   the slot's address, so a slot that reads or writes through a second
//!   parameter, or returns `this` in a return register of its own, is not shaped.
//! * A function in no vtable that stores `C`'s vptr is a constructor `C::C` —
//!   but only once `C`, or a base of `C`, is known to have a virtual destructor.
//!   Without one, the same store is what a non-virtual destructor does, and
//!   nothing in the store tells the two apart, so the function is left alone.
//!   And only when every such store goes through `this` read back from a slot the
//!   function itself spilled it to, the shape of code that inlines nothing. An
//!   optimized function that stores the vptr through its first parameter may be
//!   a constructor or a helper a constructor or destructor was inlined into (a
//!   by-value factory's return slot, a placement-new helper, the constructor of a
//!   class whose first member is a `C`, a `delete p` wrapper), and the stores are
//!   the same, so it is left alone. A `this` stored to a second frame slot is an
//!   inlined callee's parameter (an always_inline constructor) unless a call
//!   follows, which makes it the compiler's own spill across that call. A
//!   constructor calls nothing before its stores but its bases' constructors,
//!   each passed `this`; a store after calls none of which was is an optimized
//!   by-value return slot spilled across them. When `C` has a base, every store
//!   must also follow a call, the base constructor's: a destructor stores first,
//!   and a pure virtual one sits in no slot.
//! * A function the symbol table already names keeps that name: the pass never
//!   adds a second name beside it, which the call-site lookup could prefer.
//! * A function storing vptrs of classes that are not one inheritance chain, or a
//!   vtable slot of another class that stores `C`'s vptr (an inlined `clone`), is
//!   left alone.
//!
//! Where several classes' primary vptrs are stored at offset 0 — an inlined base
//! constructor ahead of the derived one — the most-derived class owns the
//! function. Both halves run where the Listing is built ([`ItaniumCtorsPass`]);
//! without it nothing is named.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_decomp::fspec::{effect_type, ProtoModel, PrototypePieces, EXTRAPOP_UNKNOWN};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::PcodeEmit;

use crate::listing::Listing;
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, SymFact, SymKind};

/// How far the walk follows one candidate from its entry. A vptr store sits in
/// the first few dozen instructions of a constructor even at `-O0`.
const MAX_INSNS: usize = 256;

/// A destructor stores its vptr before anything else it does.
const MAX_DTOR_INSNS: usize = 48;

/// The constructor/destructor half of `itaniumrtti`. The vtable graph is
/// recovered at load, before the Listing exists and before the image is attached
/// to the decoder; the walk needs the decoder and the constructors' candidates
/// need the Listing, so both are named here. It answers to the same option.
/// A destructor's slot already carries its slot-index name by then; the commit
/// replaces a slot-index name with a real one.
#[derive(Default)]
pub struct ItaniumCtorsPass;

impl AnalysisPass for ItaniumCtorsPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "itaniumrtti"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        let Some(listing) = ctx.listing else {
            return out;
        };
        let classes = super::kuna_itaniumrtti::recovered_classes(ctx);
        if classes.is_empty() {
            return out;
        }
        if let Some(walker) = Walker::new(ctx) {
            let (mut symbols, has_virtual_dtor, mut members) = destructor_slots(&walker, &classes);
            let (ctors, ctor_members) = constructors(&walker, listing, &classes, &has_virtual_dtor);
            symbols.extend(ctors);
            members.extend(ctor_members);
            symbols.retain(|s| !named_already(ctx, s.addr));
            out.symbols = symbols;
            if ctx.arch.itaniumrtti_types {
                super::kuna_itaniumclasses::emit(&walker, &classes, &members, &mut out);
            }
        }
        out
    }
}

/// Does the symbol table already give the function at `addr` a name other than a
/// placeholder, an entry-table slot or a vtable slot index?
fn named_already(ctx: &AnalysisCtx, addr: u64) -> bool {
    let Some(space) = ctx.arch.manage().get_default_code_space() else {
        return false;
    };
    let at = Address::new(Rc::clone(space), addr);
    ctx.arch
        .symboltab
        .function_display_name_across_scopes(&at)
        .is_some_and(|name| !is_structural_name(&name))
}

fn is_structural_name(name: &str) -> bool {
    let base = name.rsplit_once("::").map_or(name, |(_, b)| b);
    let indexed = |rest: &str| {
        let index = rest.rsplit_once('_').map_or(rest, |(_, i)| i);
        !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
    };
    ["sub_", "func_", "FUN_", "LAB_"]
        .iter()
        .any(|p| base.starts_with(p))
        || matches!(base, "_DT_INIT" | "_DT_FINI")
        || base
            .strip_prefix("_INIT_")
            .or_else(|| base.strip_prefix("_FINI_"))
            .is_some_and(indexed)
        || (name.contains("::")
            && base
                .strip_prefix("vtable_")
                .or_else(|| base.strip_prefix("vfunc_"))
                .is_some_and(indexed))
}

/// One polymorphic class, as the vtable recovery left it.
pub struct ClassVtables {
    /// The qualified class name the slot symbols use (`shapes::Circle`).
    pub name: String,
    /// No base but a primary one at offset 0, none virtual, and one sub-vtable.
    pub single: bool,
    /// Indices (into the same slice) of every transitive base class.
    pub ancestors: HashSet<usize>,
    /// The primary sub-vtable's slot targets, `None` for an imported slot.
    pub primary_slots: Vec<Option<u64>>,
    /// Every vptr value of this class: the primary first, then each secondary.
    pub vptrs: Vec<u64>,
}

/// Every `(D1 or D0 entry, class)` pair, as facts, plus the classes found to have
/// a virtual destructor. A slot is shaped like `C`'s destructor when its stores
/// make it `C`'s, all of them and also those before its first call or branch, and
/// it shows no by-value return slot.
fn destructor_slots(
    walker: &Walker,
    classes: &[ClassVtables],
) -> (Vec<SymFact>, HashSet<usize>, Vec<(u64, usize)>) {
    let owner_of = owners(classes);
    let mut walked: HashMap<u64, (Option<usize>, Vec<u64>, bool)> = HashMap::new();
    let mut walk = |f: u64| -> (Option<usize>, Vec<u64>, bool) {
        walked
            .entry(f)
            .or_insert_with(|| {
                let w = walker.walk(f, &owner_of, MAX_DTOR_INSNS);
                let all = owning_class(&pairs(w.stores.iter()), &owner_of, classes);
                let first = pairs(w.stores.iter().filter(|s| !s.after_branch));
                let first = owning_class(&first, &owner_of, classes);
                (all.filter(|_| first == all && !w.second), w.calls, w.trap)
            })
            .clone()
    };
    let mut out: Vec<SymFact> = Vec::new();
    let mut members: Vec<(u64, usize)> = Vec::new();
    let mut has_virtual_dtor: HashSet<usize> = HashSet::new();
    for (c, cls) in classes.iter().enumerate() {
        let slots = &cls.primary_slots;
        let mut shaped: Vec<(usize, u64)> = Vec::new();
        for (i, slot) in slots.iter().enumerate() {
            if let Some(f) = *slot {
                if !shaped.iter().any(|s| s.1 == f) && walk(f).0 == Some(c) {
                    shaped.push((i, f));
                }
            }
        }
        // Whether the slot after `i` calls `f`, and whether it only traps.
        let mut next = |i: usize, f: u64| match slots.get(i + 1) {
            Some(Some(n)) if *n != f => {
                let (_, calls, trap) = walk(*n);
                (calls.contains(&f), trap && calls.is_empty())
            }
            _ => (false, false),
        };
        // D1 and D0 are neighbouring slots, and D0 stores too (it inlined D1),
        // calls D1, or only traps (an abstract class's). A lone store whose
        // neighbour does neither, a pair whose second one the next slot calls, a
        // third, or two apart is a method that inlined a constructor or
        // destructor (a rebuild by placement new, `delete this`), and nothing in
        // its stores says which.
        let paired = match shaped[..] {
            [(i, f)] => {
                let (calls, trap) = next(i, f);
                calls || trap
            }
            [(i, _), (j, g)] => j == i + 1 && !next(j, g).0,
            _ => false,
        };
        if !paired {
            continue;
        }
        has_virtual_dtor.insert(c);
        let name = dtor_name(&cls.name);
        for (i, f) in shaped {
            members.push((f, c));
            out.push(SymFact {
                addr: f,
                name: name.clone(),
                kind: SymKind::Function,
                origin: crate::kuna_namesource::NameOrigin::new(crate::kuna_namesource::NameSource::Composed),
            });
            // The deleting destructor follows the complete one, and at `-O0` it
            // calls it rather than storing the vptr itself.
            if next(i, f).0 {
                if let Some(Some(n)) = slots.get(i + 1) {
                    members.push((*n, c));
                    out.push(SymFact {
                        addr: *n,
                        name: name.clone(),
                        kind: SymKind::Function,
                        origin: crate::kuna_namesource::NameOrigin::new(crate::kuna_namesource::NameSource::Composed),
                    });
                }
            }
        }
    }
    dedup(&mut out);
    (out, has_virtual_dtor, members)
}

/// The constructor names of `classes`: functions in no vtable whose `this` stores
/// make them a constructor of a class with a virtual destructor.
fn constructors(
    walker: &Walker,
    listing: &Listing,
    classes: &[ClassVtables],
    has_virtual_dtor: &HashSet<usize>,
) -> (Vec<SymFact>, Vec<(u64, usize)>) {
    let owner_of = owners(classes);
    let in_a_vtable: HashSet<u64> = classes
        .iter()
        .flat_map(|c| c.primary_slots.iter().flatten().copied())
        .collect();
    let mut candidates = candidate_functions(listing, owner_of.keys().copied());
    candidates.sort_unstable();
    candidates.dedup();

    let mut out: Vec<SymFact> = Vec::new();
    let mut members: Vec<(u64, usize)> = Vec::new();
    for entry in candidates {
        if in_a_vtable.contains(&entry) {
            continue;
        }
        let walked = walker.walk(entry, &owner_of, MAX_INSNS).stores;
        // An unoptimized constructor calls nothing before it stores but its
        // bases' constructors, each passed `this`; a by-value return slot spilled
        // across other calls is stored through the same way.
        if walked
            .iter()
            .any(|s| !s.spilled || (s.after_call && !s.after_build))
        {
            continue;
        }
        let Some(c) = owning_class(&pairs(walked.iter()), &owner_of, classes) else {
            continue;
        };
        // A constructor calls its bases' constructors before it stores its own
        // vptr; a destructor stores first, and a pure virtual one has no slot.
        if !classes[c].ancestors.is_empty() && walked.iter().any(|s| !s.after_call) {
            continue;
        }
        let virtual_dtor = has_virtual_dtor.contains(&c)
            || classes[c]
                .ancestors
                .iter()
                .any(|a| has_virtual_dtor.contains(a));
        if virtual_dtor {
            members.push((entry, c));
            out.push(SymFact {
                addr: entry,
                name: ctor_name(&classes[c].name),
                kind: SymKind::Function,
                origin: crate::kuna_namesource::NameOrigin::new(crate::kuna_namesource::NameSource::Composed),
            });
        }
    }
    dedup(&mut out);
    (out, members)
}

pub(super) fn owners(classes: &[ClassVtables]) -> HashMap<u64, (usize, bool)> {
    let mut m = HashMap::new();
    for (c, cls) in classes.iter().enumerate() {
        for (i, &v) in cls.vptrs.iter().enumerate() {
            m.insert(v, (c, i == 0));
        }
    }
    m
}

fn dedup(out: &mut Vec<SymFact>) {
    out.sort_by(|a, b| (a.addr, &a.name).cmp(&(b.addr, &b.name)));
    out.dedup_by(|a, b| a.addr == b.addr && a.name == b.name);
}

impl Walk {
    /// Every `(vptr, offset)` the walk saw stored through `this`.
    pub(super) fn this_stores(&self) -> impl Iterator<Item = (u64, i64)> + '_ {
        self.stores.iter().map(|s| (s.vptr, s.off))
    }
}

/// The functions that may materialize a vptr: those with an instruction whose
/// decoded operand names a vptr value or its 4 KiB page (the first half of an
/// `adrp`/`add` pair). The Listing keeps control-flow edges only, and its
/// operand text is the cheap superset; the p-code walk decides.
fn candidate_functions(listing: &Listing, vptrs: impl Iterator<Item = u64>) -> Vec<u64> {
    if !listing.has_assembly() {
        return Vec::new();
    }
    let mut wanted: HashSet<u64> = HashSet::new();
    for v in vptrs {
        wanted.insert(v);
        wanted.insert(v & !0xfff);
    }
    let mut out: Vec<u64> = Vec::new();
    for (&addr, insn) in listing.instructions() {
        if hex_literals(&insn.operands).any(|x| wanted.contains(&x)) {
            if let Some(f) = listing.function_containing(addr) {
                out.push(earliest_entry(listing, f.entry));
            }
        }
    }
    out
}

/// The entry a function really starts at when the Listing holds two for it: a
/// prologue pattern can file a start just past an entry the code falls through
/// from (`endbr64` before `push rbp`), and `function_containing` answers the
/// nearer one.
pub(super) fn earliest_entry(listing: &Listing, entry: u64) -> u64 {
    let mut best = entry;
    let mut at = entry;
    for _ in 0..4 {
        let Some(prev) = listing.instruction_before(at) else {
            break;
        };
        if prev.fall_through != Some(at) || prev.flow.is_jump || prev.flow.is_call {
            break;
        }
        at = prev.addr;
        if listing.function_at(at).is_some() {
            best = at;
        }
    }
    best
}

/// Every `0x…` literal in a disassembly operand string.
pub(super) fn hex_literals(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.match_indices("0x").filter_map(move |(i, _)| {
        let digits = &text[i + 2..];
        let end = digits
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(digits.len());
        u64::from_str_radix(&digits[..end], 16).ok()
    })
}

/// The class a function's `this` stores make it a constructor or destructor of:
/// the most-derived class whose primary vptr is stored at offset 0, provided every
/// stored vptr belongs to it or to one of its bases.
fn owning_class(
    stores: &[(u64, i64)],
    owner_of: &HashMap<u64, (usize, bool)>,
    classes: &[ClassVtables],
) -> Option<usize> {
    let stored: HashSet<usize> = stores
        .iter()
        .filter_map(|(v, _)| owner_of.get(v))
        .map(|o| o.0)
        .collect();
    let primaries: HashSet<usize> = stores
        .iter()
        .filter(|(_, off)| *off == 0)
        .filter_map(|(v, _)| owner_of.get(v).filter(|o| o.1).map(|o| o.0))
        .collect();
    let mut owners = primaries.iter().copied().filter(|&c| {
        stored
            .iter()
            .all(|&o| o == c || classes[c].ancestors.contains(&o))
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner)
}

fn leaf(class: &str) -> &str {
    class.rsplit("::").next().unwrap_or(class)
}

fn ctor_name(class: &str) -> String {
    format!("{class}::{}", leaf(class))
}

fn dtor_name(class: &str) -> String {
    format!("{class}::~{}", leaf(class))
}

/// A fold key: storage space index, offset and width.
type Key = (usize, u64, u32);

/// One lifted instruction: its p-code and its length.
type Ops = Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>;

/// What one walk saw: every vptr stored through `this`, every call target it can
/// name, whether it ended in a trap (an exception raised and jumped through), and
/// whether `this` was a by-value return slot (memory reached through the second
/// parameter, or `this` returned).
#[derive(Default)]
pub(super) struct Walk {
    pub(super) stores: Vec<Store>,
    pub(super) calls: Vec<u64>,
    pub(super) trap: bool,
    pub(super) second: bool,
    /// Every load and store through `this`: offset, width, and whether the
    /// value moves through a floating-point register.
    pub(super) accesses: Vec<(i64, u32, bool)>,
    /// The constant size of each `operator delete(this, size)` call.
    pub(super) deletes: Vec<u64>,
    /// Every load through `this`: offset, width, and whether the value moves
    /// through a floating-point register or feeds a floating-point operation.
    pub(super) reads: Vec<(i64, u32, bool)>,
    /// Every store through `this`: offset, width, whether the value moves
    /// through a floating-point register, and what was stored.
    pub(super) writes: Vec<(i64, u32, bool, Stored)>,
    /// Whether the walk returned `this`, as a function returning by value
    /// returns the result slot it was passed.
    pub(super) returns_this: bool,
    /// Whether the walk loaded or stored through the second parameter.
    pub(super) via_second: bool,
    /// Whether any operation of the walk read the second parameter.
    pub(super) uses_second: bool,
    /// Where the jump that ended the walk went, when `this` (plus any offset)
    /// was still in its register: the method an adjustor or incremental-link
    /// thunk forwards to.
    pub(super) tail: Option<u64>,
    /// The last store into `this`'s first word, and whether a conditional
    /// branch came before it.
    pub(super) head: Option<(Stored, bool)>,
    /// Every direct call after that store that was passed `this` itself.
    pub(super) passed_on: Vec<u64>,
}

/// What a store through `this` wrote, as far as the walk can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stored {
    /// A constant, or a value loaded from a constant address (a `.refptr`
    /// slot holding a vftable's address) plus any constant: that address.
    Addr(u64),
    /// An address inside the object itself.
    Inside,
    /// Anything else.
    Other,
}

/// One vptr constant stored at `this + off`.
struct Store {
    vptr: u64,
    off: i64,
    /// `this` was read back from the frame slot the function spilled it to.
    spilled: bool,
    /// A call came before the store on the walk.
    after_call: bool,
    /// A call or a conditional branch came before the store on the walk.
    after_branch: bool,
    /// A call that was passed `this` came before the store on the walk.
    after_build: bool,
}

fn pairs<'s>(stores: impl Iterator<Item = &'s Store>) -> Vec<(u64, i64)> {
    stores.map(|s| (s.vptr, s.off)).collect()
}

/// What the walk knows a register or frame slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    Const(u64),
    /// `this` plus a byte offset.
    This(i64),
    /// `this` plus a byte offset, read back from a frame slot the function stored
    /// it to.
    Spilled(i64),
    /// A spilled `this` stored to a second frame slot: an inlined callee's
    /// parameter home, not `this`, until a call shows it was the compiler's own
    /// spill across that call.
    Respilled(i64),
    /// The second parameter plus a byte offset.
    Second(i64),
    /// The stack pointer at entry plus a byte offset.
    Sp(i64),
}

#[derive(Default)]
struct State {
    regs: HashMap<Key, Val>,
    frame: HashMap<(i64, u32), Val>,
}

/// The per-binary facts every walk shares: where `this` and the stack pointer
/// live, what a call leaves intact, and how much a call pops.
pub(super) struct Walker<'a> {
    pub(super) ctx: &'a AnalysisCtx<'a>,
    deleters: std::cell::RefCell<HashMap<u64, bool>>,
    sp: Key,
    this_reg: Option<Key>,
    /// `this` passed in memory: its frame offset from the entry stack pointer.
    this_slot: Option<(i64, u32)>,
    /// Where a second pointer parameter arrives. A destructor has none; a method
    /// returning its class by value finds its `this` there, behind the return slot.
    second_reg: Option<Key>,
    second_slot: Option<(i64, u32)>,
    /// The pointer return register, when `this` arrives in another register: a
    /// method returning its class by value returns the slot's address in it.
    ret_reg: Option<Key>,
    extrapop: i64,
}

impl<'a> Walker<'a> {
    fn new(ctx: &'a AnalysisCtx<'a>) -> Option<Self> {
        Self::with_model(ctx, ctx.arch.default_fp()?)
    }

    /// A walker whose `this` and second parameter arrive where `model` puts
    /// them (MSVC's x86 methods use `__thiscall`, not the default model).
    pub(super) fn with_model(ctx: &'a AnalysisCtx<'a>, model: &Rc<ProtoModel>) -> Option<Self> {
        let stack = ctx.arch.manage().get_stack_space()?;
        let base = stack.get_spacebase(0).ok()?;
        let sp = (
            base.space.as_ref()?.get_index() as usize,
            base.offset,
            base.size,
        );
        let types = ctx.arch.types();
        let (_, word_size) = ctx.arch.data_org();
        let void = types.get_type_void().ok()?;
        let ptr = types
            .get_type_pointer(types.get_size_of_pointer(), void, word_size)
            .ok()?;
        let pieces = PrototypePieces {
            name: String::new(),
            outtype: Some(Rc::clone(&ptr)),
            intypes: vec![Rc::clone(&ptr), ptr],
            innames: vec!["this".to_string(), "second".to_string()],
            first_var_arg_slot: -1,
            output_storage: None,
            input_storage: Vec::new(),
            kuna_library_names: None,
            kuna_library_table: false,
            void_prototype_source: None,
        };
        let mut assigned = Vec::new();
        model
            .assign_parameter_storage(&pieces, &mut assigned, false, types, ctx.arch.manage())
            .ok()?;
        let home = |k: usize| -> Option<(Option<Key>, Option<(i64, u32)>)> {
            let p = assigned.get(k)?;
            let space = p.addr.get_space()?;
            let size = p.type_.as_ref()?.get_size() as u32;
            Some(if space.get_index() == stack.get_index() {
                let bits = size.saturating_mul(8).min(64);
                (None, Some((sign_extend(p.addr.get_offset(), bits), size)))
            } else {
                (
                    Some((space.get_index() as usize, p.addr.get_offset(), size)),
                    None,
                )
            })
        };
        let (this_reg, this_slot) = home(1)?;
        let (second_reg, second_slot) = home(2).unwrap_or_default();
        let ret_reg = home(0)
            .and_then(|(r, _)| r)
            .filter(|r| this_reg.is_some_and(|t| t != *r));
        let extrapop = model.get_extra_pop();
        let extrapop = if extrapop == EXTRAPOP_UNKNOWN {
            0
        } else {
            i64::from(extrapop)
        };
        Some(Walker {
            ctx,
            deleters: Default::default(),
            sp,
            this_reg,
            this_slot,
            second_reg,
            second_slot,
            ret_reg,
            extrapop,
        })
    }

    /// Walk the function at `entry` along its fall-through path for at most
    /// `limit` instructions.
    pub(super) fn walk(&self, entry: u64, owner_of: &HashMap<u64, (usize, bool)>, limit: usize) -> Walk {
        let mut st = State::default();
        st.regs.insert(self.sp, Val::Sp(0));
        if let Some(k) = self.this_reg {
            st.regs.insert(k, Val::This(0));
        }
        if let Some(slot) = self.this_slot {
            st.frame.insert(slot, Val::This(0));
        }
        if let Some(k) = self.second_reg {
            st.regs.insert(k, Val::Second(0));
        }
        if let Some(slot) = self.second_slot {
            st.frame.insert(slot, Val::Second(0));
        }
        let mut walk = Walk::default();
        let (mut called, mut branched, mut built) = (false, false, false);
        // Registers holding a value loaded from a constant address (plus a
        // constant), by that address; only [`Walk::writes`] reads it.
        let mut loaded: BTreeMap<Key, u64> = BTreeMap::new();
        let mut at = entry;
        for _ in 0..limit {
            let Some((ops, len)) = self.lift(at) else {
                break;
            };
            let mut conditional = false;
            let mut leaves = false;
            let mut raised = None;
            for (i, (opc, out, ins)) in ops.iter().enumerate() {
                walk.uses_second |= ins.iter().any(|v| matches!(self.value(&st, v), Some(Val::Second(_))));
                match opc {
                    OpCode::CPUI_CBRANCH => {
                        conditional = true;
                        branched = true;
                    }
                    OpCode::CPUI_BRANCH | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => {
                        walk.trap |= *opc == OpCode::CPUI_BRANCHIND
                            && raised.is_some()
                            && ins.first().and_then(key_of) == raised;
                        let returns_this = *opc == OpCode::CPUI_RETURN
                            && self.ret_reg.and_then(|k| st.regs.get(&k)) == Some(&Val::This(0));
                        walk.second |= returns_this;
                        walk.returns_this |= returns_this;
                        if *opc == OpCode::CPUI_BRANCH && !conditional {
                            if let Some(n) = ins
                                .first()
                                .filter(|t| !is_constant(t))
                                .and_then(|t| self.deleted_size(&st, t.offset))
                            {
                                walk.deletes.push(n);
                            }
                            if matches!(self.this_reg.and_then(|k| st.regs.get(&k)), Some(Val::This(_))) {
                                walk.tail = ins.first().filter(|t| !is_constant(t)).map(|t| t.offset);
                            }
                        }
                        leaves = !conditional;
                        conditional = true;
                    }
                    OpCode::CPUI_CALL => {
                        if let Some(target) = ins.first().filter(|t| !is_constant(t)) {
                            walk.calls.push(target.offset);
                            if matches!(self.this_reg.and_then(|k| st.regs.get(&k)), Some(Val::This(0) | Val::Spilled(0))) {
                                walk.passed_on.push(target.offset);
                            }
                            if let Some(n) = self.deleted_size(&st, target.offset) {
                                walk.deletes.push(n);
                            }
                        }
                        built |= self.passes_this(&st);
                        self.after_call(&mut st);
                        loaded.clear();
                        called = true;
                    }
                    OpCode::CPUI_CALLIND => {
                        if let Some(Val::Const(t)) = ins.first().and_then(|t| self.value(&st, t)) {
                            walk.calls.push(t);
                        }
                        built |= self.passes_this(&st);
                        self.after_call(&mut st);
                        loaded.clear();
                        called = true;
                    }
                    OpCode::CPUI_STORE => {
                        let second = self.through_second(&st, ins);
                        walk.second |= second;
                        walk.via_second |= second;
                        if let (Some(o), Some(v)) = (self.through_this(&st, ins), ins.get(2)) {
                            let float = self.moves_float(&ops, i, v, false);
                            walk.accesses.push((o, v.size, float));
                            let stored = match self.value(&st, v) {
                                Some(Val::Const(c)) => Stored::Addr(c),
                                Some(Val::This(_) | Val::Spilled(_)) => Stored::Inside,
                                _ => key_of(v)
                                    .and_then(|k| loaded.get(&k).copied())
                                    .map_or(Stored::Other, Stored::Addr),
                            };
                            walk.writes.push((o, v.size, float, stored));
                            if o <= 0 && o.saturating_add(i64::from(v.size)) > 0 {
                                walk.head = Some((if o == 0 { stored } else { Stored::Other }, branched));
                                walk.passed_on.clear();
                            }
                        }
                        let order = (called, called || branched, built);
                        self.store(&mut st, ins, owner_of, &mut walk.stores, order)
                    }
                    _ => {
                        if *opc == OpCode::CPUI_LOAD {
                            let second = self.through_second(&st, ins);
                            walk.second |= second;
                            walk.via_second |= second;
                            if let (Some(o), Some(v)) = (self.through_this(&st, ins), out.as_ref()) {
                                let float = self.moves_float(&ops, i, v, true);
                                walk.accesses.push((o, v.size, float));
                                // Also a value an x87 or SSE operation consumes
                                // straight from memory (`ucomisd xmm0,[rcx]`).
                                let used = float || feeds_float(&ops, i, v);
                                walk.reads.push((o, v.size, used));
                            }
                        }
                        if *opc == OpCode::CPUI_CALLOTHER {
                            raised = out.as_ref().and_then(key_of);
                            loaded.clear();
                        }
                        self.track_loaded(&st, &mut loaded, *opc, out.as_ref(), ins, conditional);
                        self.step(&mut st, *opc, out.as_ref(), ins, conditional)
                    }
                }
            }
            if leaves || len == 0 {
                break;
            }
            at += len;
        }
        walk
    }

    /// Keep [`Walker::walk`]'s map of registers loaded from a constant
    /// address: a LOAD from one, or a COPY of a memory varnode (how SLEIGH
    /// lifts a RIP-relative or absolute load), starts an entry, a COPY or the
    /// addition of a constant carries it, and any other write to the register
    /// ends it.
    fn track_loaded(
        &self,
        st: &State,
        loaded: &mut BTreeMap<Key, u64>,
        opc: OpCode,
        out: Option<&VarnodeData>,
        ins: &[VarnodeData],
        conditional: bool,
    ) {
        let Some(k) = out.and_then(key_of) else { return };
        let ram = self.ctx.arch.manage().get_default_code_space().map(|s| s.get_index());
        let carried = |v: Option<&VarnodeData>| {
            let v = v?;
            if ram.is_some() && v.space.as_ref().map(|s| s.get_index()) == ram {
                return Some(v.offset);
            }
            key_of(v).and_then(|s| loaded.get(&s).copied())
        };
        let from = match opc {
            OpCode::CPUI_LOAD => match ins.get(1).and_then(|a| self.value(st, a)) {
                Some(Val::Const(a)) => Some(a),
                _ => None,
            },
            OpCode::CPUI_COPY => carried(ins.first()),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD => {
                match (ins.first(), ins.get(1)) {
                    (a, Some(b)) if is_constant(b) => carried(a),
                    (Some(a), b) if is_constant(a) && opc != OpCode::CPUI_INT_SUB => carried(b),
                    _ => None,
                }
            }
            _ => None,
        };
        let (space, off, size) = k;
        let hi = off.wrapping_add(u64::from(size));
        loaded.retain(|&(s, o, sz), _| s != space || o.wrapping_add(u64::from(sz)) <= off || o >= hi);
        if let Some(a) = from.filter(|_| !conditional) {
            loaded.insert(k, a);
        }
    }

    /// Does this LOAD or STORE go through the second parameter?
    fn through_second(&self, st: &State, ins: &[VarnodeData]) -> bool {
        matches!(
            ins.get(1).and_then(|a| self.value(st, a)),
            Some(Val::Second(_))
        )
    }

    /// The offset from `this` a LOAD or STORE goes through.
    fn through_this(&self, st: &State, ins: &[VarnodeData]) -> Option<i64> {
        match ins.get(1).and_then(|a| self.value(st, a))? {
            Val::This(o) | Val::Spilled(o) => Some(o),
            _ => None,
        }
    }

    /// The size passed to a call of the sized `operator delete` on `this`.
    fn deleted_size(&self, st: &State, target: u64) -> Option<u64> {
        let is_delete = *self.deleters.borrow_mut().entry(target).or_insert_with(|| {
            let Some(space) = self.ctx.arch.manage().get_default_code_space() else {
                return false;
            };
            let at = Address::new(Rc::clone(space), target);
            self.ctx
                .arch
                .symboltab
                .function_display_name_across_scopes(&at)
                .is_some_and(|name| is_sized_delete(&name))
        });
        if !is_delete {
            return None;
        }
        let this = self.this_reg.and_then(|k| st.regs.get(&k))?;
        if !matches!(this, Val::This(0) | Val::Spilled(0)) {
            return None;
        }
        match self.second_reg.and_then(|k| st.regs.get(&k))? {
            Val::Const(n) => Some(*n),
            _ => None,
        }
    }

    /// Does the value a LOAD defines or a STORE writes move through a
    /// floating-point register, directly or by a COPY within the instruction?
    fn moves_float(&self, ops: &Ops, i: usize, vn: &VarnodeData, load: bool) -> bool {
        if self.is_float_register(vn) {
            return true;
        }
        let k = key_of(vn);
        let copy = if load {
            ops[i + 1..]
                .iter()
                .find(|(op, _, ins)| *op == OpCode::CPUI_COPY && ins.first().and_then(key_of) == k)
                .and_then(|(_, out, _)| out.as_ref())
        } else {
            ops[..i]
                .iter()
                .rev()
                .find(|(op, out, _)| *op == OpCode::CPUI_COPY && out.as_ref().and_then(key_of) == k)
                .and_then(|(_, _, ins)| ins.first())
        };
        copy.is_some_and(|r| self.is_float_register(r))
    }

    /// Is `vn` a floating-point or vector register?
    fn is_float_register(&self, vn: &VarnodeData) -> bool {
        let Some(space) = vn.space.as_ref() else { return false };
        if space.get_type() != kuna_base::space::spacetype::IPTR_PROCESSOR {
            return false;
        }
        let name = self.ctx.arch.translate().get_register_name(space, vn.offset, vn.size as i32);
        is_float_register_name(&name)
    }

    /// The register `this` arrives in.
    pub(super) fn this_storage(&self) -> Option<(Address, i32)> {
        let (space, off, size) = self.this_reg?;
        let spc = self.ctx.arch.manage().get_space(space as i32)?;
        Some((Address::new(Rc::clone(spc), off), size as i32))
    }

    /// The register `this` arrives in, by name.
    pub(super) fn this_register(&self) -> Option<String> {
        let (space, off, size) = self.this_reg?;
        let spc = self.ctx.arch.manage().get_space(space as i32)?;
        let name = self.ctx.arch.translate().get_register_name(spc, off, size as i32);
        (!name.is_empty()).then_some(name)
    }

    /// Is the call about to be made passed `this` (plus an offset, or spilled)?
    fn passes_this(&self, st: &State) -> bool {
        matches!(
            self.this_reg.and_then(|k| st.regs.get(&k)),
            Some(Val::This(_) | Val::Spilled(_))
        )
    }

    fn lift(&self, vma: u64) -> Option<(Ops, u64)> {
        let space = Rc::clone(self.ctx.arch.manage().get_default_code_space()?);
        let mut l = Lifted { ops: Vec::new() };
        let len = self
            .ctx
            .arch
            .translate()
            .one_instruction(&mut l, &Address::new(space, vma))
            .ok()?;
        Some((l.ops, u64::try_from(len).ok()?))
    }

    /// A call keeps what the calling convention says it does not touch and pops
    /// what the convention says it pops.
    fn after_call(&self, st: &mut State) {
        let ctx = self.ctx;
        let Some(model) = ctx.arch.default_fp() else {
            st.regs.clear();
            return;
        };
        let sp = st.regs.get(&self.sp).copied();
        st.regs.retain(|&(space, off, size), _| {
            let Some(spc) = ctx.arch.manage().get_space(space as i32) else {
                return false;
            };
            let addr = Address::new(Rc::clone(spc), off);
            model.has_effect(&addr, size as i32) == effect_type::UNAFFECTED
        });
        if let Some(Val::Sp(o)) = sp {
            st.regs.insert(self.sp, Val::Sp(o + self.extrapop));
        }
        for v in st.frame.values_mut() {
            if let Val::Respilled(t) = *v {
                *v = Val::Spilled(t);
            }
        }
    }

    /// A store to the frame records what it holds: a register `this` becomes
    /// [`Val::Spilled`], a spilled one [`Val::Respilled`]; a `this` passed in
    /// memory is never spilled by the function itself, so it stays `This`.
    fn store(
        &self,
        st: &mut State,
        ins: &[VarnodeData],
        owner_of: &HashMap<u64, (usize, bool)>,
        found: &mut Vec<Store>,
        (after_call, after_branch, after_build): (bool, bool, bool),
    ) {
        let (Some(addr), Some(value)) = (ins.get(1), ins.get(2)) else {
            return;
        };
        let stored = self.value(st, value);
        match self.value(st, addr) {
            Some(Val::Sp(o)) => {
                let size = value.size;
                st.frame
                    .retain(|&(fo, fs), _| fo + i64::from(fs) <= o || o + i64::from(size) <= fo);
                let kept = match stored {
                    Some(Val::This(t)) if self.this_reg.is_some() => Some(Val::Spilled(t)),
                    Some(Val::Spilled(t)) => Some(Val::Respilled(t)),
                    v => v,
                };
                if let Some(v) = kept {
                    st.frame.insert((o, size), v);
                }
            }
            Some(at @ (Val::This(o) | Val::Spilled(o))) => {
                if let Some(Val::Const(v)) = stored {
                    if owner_of.contains_key(&v) {
                        found.push(Store {
                            vptr: v,
                            off: o,
                            spilled: matches!(at, Val::Spilled(_)),
                            after_call,
                            after_branch,
                            after_build,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn step(
        &self,
        st: &mut State,
        opc: OpCode,
        out: Option<&VarnodeData>,
        ins: &[VarnodeData],
        conditional: bool,
    ) {
        let value = match opc {
            OpCode::CPUI_COPY => ins.first().and_then(|v| self.value(st, v)),
            OpCode::CPUI_INT_ZEXT => match ins.first().and_then(|v| self.value(st, v)) {
                Some(Val::Const(c)) => Some(Val::Const(c)),
                _ => None,
            },
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD => self.add(st, ins, false),
            OpCode::CPUI_INT_SUB => self.add(st, ins, true),
            OpCode::CPUI_LOAD => match ins.get(1).and_then(|a| self.value(st, a)) {
                Some(Val::Sp(o)) => st
                    .frame
                    .get(&(o, out.map_or(0, |o| o.size)))
                    .copied()
                    .filter(|v| !matches!(v, Val::Respilled(_))),
                _ => None,
            },
            _ => None,
        };
        if opc == OpCode::CPUI_CALLOTHER {
            st.regs.retain(|k, _| *k == self.sp);
        }
        let Some(out) = out else { return };
        let Some(k) = key_of(out) else { return };
        kill_overlapping(&mut st.regs, &k);
        if let Some(v) = value.filter(|_| !conditional) {
            st.regs.insert(k, v);
        }
    }

    fn add(&self, st: &State, ins: &[VarnodeData], sub: bool) -> Option<Val> {
        let a = self.value(st, ins.first()?)?;
        let b = self.value(st, ins.get(1)?)?;
        let bits = ins[0].size.saturating_mul(8).min(64);
        let delta = |c: u64| {
            let d = sign_extend(c, bits);
            if sub {
                d.wrapping_neg()
            } else {
                d
            }
        };
        match (a, b) {
            (Val::Const(x), Val::Const(y)) => {
                let r = if sub {
                    x.wrapping_sub(y)
                } else {
                    x.wrapping_add(y)
                };
                Some(Val::Const(truncate(r, bits)))
            }
            (Val::This(o), Val::Const(c)) => Some(Val::This(o.wrapping_add(delta(c)))),
            (Val::Spilled(o), Val::Const(c)) => Some(Val::Spilled(o.wrapping_add(delta(c)))),
            (Val::Sp(o), Val::Const(c)) => Some(Val::Sp(o.wrapping_add(delta(c)))),
            (Val::Second(o), Val::Const(c)) => Some(Val::Second(o.wrapping_add(delta(c)))),
            (Val::Const(c), Val::Second(o)) if !sub => Some(Val::Second(o.wrapping_add(delta(c)))),
            (Val::Const(c), Val::This(o)) if !sub => Some(Val::This(o.wrapping_add(delta(c)))),
            (Val::Const(c), Val::Spilled(o)) if !sub => {
                Some(Val::Spilled(o.wrapping_add(delta(c))))
            }
            (Val::Const(c), Val::Sp(o)) if !sub => Some(Val::Sp(o.wrapping_add(delta(c)))),
            _ => None,
        }
    }

    fn value(&self, st: &State, vn: &VarnodeData) -> Option<Val> {
        if is_constant(vn) {
            return Some(Val::Const(vn.offset));
        }
        st.regs.get(&key_of(vn)?).copied()
    }
}

struct Lifted {
    ops: Ops,
}

impl PcodeEmit for Lifted {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        self.ops.push((opc, outvar.cloned(), vars.to_vec()));
    }
}

/// The floating-point and vector register files by their SLEIGH names: x86's
/// `XMM`/`YMM`/`ZMM`, `ST` and `MM`; AArch64's and ARM's `b`/`h`/`s`/`d`/`q`/`v`;
/// the `f` files of PowerPC, MIPS and RISC-V (`f0`, `fa0`, `ft0`, `fs0`).
fn is_float_register_name(name: &str) -> bool {
    let digits_from = |rest: &str| !rest.is_empty() && rest.bytes().next().is_some_and(|b| b.is_ascii_digit());
    if ["XMM", "YMM", "ZMM"].iter().any(|p| name.starts_with(p)) {
        return true;
    }
    if let Some(rest) = name.strip_prefix("ST").or_else(|| name.strip_prefix("MM")) {
        return digits_from(rest);
    }
    let mut chars = name.chars();
    match chars.next() {
        Some('b' | 'h' | 's' | 'd' | 'q' | 'v') => digits_from(chars.as_str()),
        Some('f') => {
            let rest = chars.as_str();
            let rest = rest.strip_prefix(['a', 't', 's']).filter(|r| digits_from(r)).unwrap_or(rest);
            digits_from(rest)
        }
        _ => false,
    }
}

/// `operator delete(void *, size_t)` and its aligned form, by demangled or
/// mangled name (Mach-O adds a leading underscore).
fn is_sized_delete(name: &str) -> bool {
    let bare = name.split('@').next().unwrap_or(name).trim_start_matches('_');
    bare == "operator delete"
        || bare.starts_with("operator delete(void*, unsigned long")
        || bare.starts_with("operator delete(void*, unsigned int")
        || bare.starts_with("ZdlPvm")
        || bare.starts_with("ZdlPvj")
}

fn is_constant(vn: &VarnodeData) -> bool {
    vn.space
        .as_ref()
        .is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT)
}

/// Does the instruction use the value op `i` writes to `vn`, directly or
/// through copies, as a floating-point operand (`ucomisd xmm0,[rcx]`, `addsd`,
/// an x87 `fld`)?
fn feeds_float(ops: &Ops, i: usize, vn: &VarnodeData) -> bool {
    let Some(k) = key_of(vn) else { return false };
    let mut keys = vec![k];
    for (op, out, ins) in &ops[i + 1..] {
        if !ins.iter().any(|x| key_of(x).is_some_and(|x| keys.contains(&x))) {
            continue;
        }
        if is_float_op(*op) {
            return true;
        }
        if *op == OpCode::CPUI_COPY {
            keys.extend(out.as_ref().and_then(key_of));
        }
    }
    false
}

fn is_float_op(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        CPUI_FLOAT_EQUAL
            | CPUI_FLOAT_NOTEQUAL
            | CPUI_FLOAT_LESS
            | CPUI_FLOAT_LESSEQUAL
            | CPUI_FLOAT_NAN
            | CPUI_FLOAT_ADD
            | CPUI_FLOAT_DIV
            | CPUI_FLOAT_MULT
            | CPUI_FLOAT_SUB
            | CPUI_FLOAT_NEG
            | CPUI_FLOAT_ABS
            | CPUI_FLOAT_SQRT
            | CPUI_FLOAT_INT2FLOAT
            | CPUI_FLOAT_FLOAT2FLOAT
            | CPUI_FLOAT_TRUNC
            | CPUI_FLOAT_CEIL
            | CPUI_FLOAT_FLOOR
            | CPUI_FLOAT_ROUND
    )
}

fn key_of(vn: &VarnodeData) -> Option<Key> {
    let space = vn.space.as_ref()?;
    Some((space.get_index() as usize, vn.offset, vn.size))
}

fn kill_overlapping(regs: &mut HashMap<Key, Val>, k: &Key) {
    let (space, off, size) = *k;
    let hi = off.wrapping_add(u64::from(size));
    regs.retain(|(s, o, sz), _| *s != space || o.wrapping_add(u64::from(*sz)) <= off || *o >= hi);
}

fn truncate(v: u64, bits: u32) -> u64 {
    if bits >= 64 {
        v
    } else {
        v & ((1u64 << bits) - 1)
    }
}

fn sign_extend(v: u64, bits: u32) -> i64 {
    if bits == 0 || bits >= 64 {
        return v as i64;
    }
    let shift = 64 - bits;
    ((v << shift) as i64) >> shift
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_feeding_a_float_operation_is_a_float_read() {
        use kuna_base::space::{spacetype, AddrSpace};
        let reg = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let uniq = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let vn = |s: &Rc<AddrSpace>, offset: u64, size: u32| VarnodeData {
            space: Some(Rc::clone(s)),
            offset,
            size,
        };
        let (rcx, xmm0, flag) = (vn(&reg, 0x8, 8), vn(&reg, 0x1200, 8), vn(&reg, 0x200, 1));
        // ucomisd xmm0, qword ptr [rcx]: loaded, copied, then compared.
        let ucomisd: Ops = vec![
            (OpCode::CPUI_LOAD, Some(vn(&uniq, 0x100, 8)), vec![rcx.clone()]),
            (OpCode::CPUI_COPY, Some(vn(&uniq, 0x180, 8)), vec![vn(&uniq, 0x100, 8)]),
            (OpCode::CPUI_FLOAT_NAN, Some(flag.clone()), vec![vn(&uniq, 0x180, 8)]),
        ];
        assert!(feeds_float(&ucomisd, 0, &vn(&uniq, 0x100, 8)));
        // fld qword ptr [rcx]: widened to the x87 format.
        let fld: Ops = vec![
            (OpCode::CPUI_LOAD, Some(vn(&uniq, 0x100, 8)), vec![rcx.clone()]),
            (OpCode::CPUI_FLOAT_FLOAT2FLOAT, Some(vn(&reg, 0x1100, 10)), vec![vn(&uniq, 0x100, 8)]),
        ];
        assert!(feeds_float(&fld, 0, &vn(&uniq, 0x100, 8)));
        // cmp qword ptr [rcx], rax: an integer comparison, and a float
        // operation on some other value.
        let cmp: Ops = vec![
            (OpCode::CPUI_LOAD, Some(vn(&uniq, 0x100, 8)), vec![rcx]),
            (OpCode::CPUI_INT_EQUAL, Some(flag.clone()), vec![vn(&uniq, 0x100, 8), vn(&reg, 0, 8)]),
            (OpCode::CPUI_FLOAT_NAN, Some(flag), vec![xmm0]),
        ];
        assert!(!feeds_float(&cmp, 0, &vn(&uniq, 0x100, 8)));
    }

    fn class(name: &str, ancestors: &[usize], vptrs: &[u64]) -> ClassVtables {
        ClassVtables {
            single: true,
            name: name.to_string(),
            ancestors: ancestors.iter().copied().collect(),
            primary_slots: Vec::new(),
            vptrs: vptrs.to_vec(),
        }
    }

    #[test]
    fn the_most_derived_primary_store_owns_the_function() {
        let classes = [
            class("Shape", &[], &[0x100]),
            class("Circle", &[0], &[0x200]),
        ];
        let o = owners(&classes);
        assert_eq!(
            owning_class(&[(0x100, 0), (0x200, 0)], &o, &classes),
            Some(1)
        );
        assert_eq!(owning_class(&[(0x100, 0)], &o, &classes), Some(0));
    }

    #[test]
    fn unrelated_classes_or_a_secondary_alone_own_nothing() {
        let classes = [class("A", &[], &[0x100]), class("B", &[], &[0x200, 0x210])];
        let o = owners(&classes);
        assert_eq!(owning_class(&[(0x100, 0), (0x200, 0)], &o, &classes), None);
        assert_eq!(owning_class(&[(0x210, 16)], &o, &classes), None);
        assert_eq!(
            owning_class(&[(0x200, 0), (0x210, 16)], &o, &classes),
            Some(1)
        );
        assert_eq!(owning_class(&[(0x200, 8)], &o, &classes), None);
    }

    #[test]
    fn names_follow_the_symbol_table_spelling() {
        assert_eq!(ctor_name("shapes::Circle"), "shapes::Circle::Circle");
        assert_eq!(dtor_name("shapes::Circle"), "shapes::Circle::~Circle");
        assert_eq!(dtor_name("Vec_int"), "Vec_int::~Vec_int");
    }

    #[test]
    fn operand_text_yields_its_hex_literals() {
        assert_eq!(
            hex_literals("RDX,[0x3d00]").collect::<Vec<_>>(),
            vec![0x3d00]
        );
        assert_eq!(hex_literals("x0, 0x3000").collect::<Vec<_>>(), vec![0x3000]);
        assert_eq!(
            hex_literals("RAX,qword ptr [RBP + -0x8]").collect::<Vec<_>>(),
            vec![8]
        );
        assert_eq!(hex_literals("EAX,EDX").count(), 0);
    }

    #[test]
    fn only_a_placeholder_or_slot_name_gives_way() {
        for structural in [
            "sub_14ea",
            "FUN_00101234",
            "_INIT_0",
            "_DT_FINI",
            "shapes::Circle::vtable_0",
            "shapes::Circle::vfunc_0",
            "shapes::Widget::vtable_for_Drawable_2",
            "shapes::Widget::vfunc_for_Drawable_2",
        ] {
            assert!(is_structural_name(structural), "{structural}");
        }
        for real in [
            "make_dog",
            "ce::Opt0::emplace",
            "zoo::Dog::Dog",
            "vtable_0",
            "Box::vtable",
        ] {
            assert!(!is_structural_name(real), "{real}");
        }
    }

    #[test]
    fn sign_extension_reads_a_frame_offset() {
        assert_eq!(sign_extend(0xffff_fff8, 32), -8);
        assert_eq!(sign_extend(0xffff_ffff_ffff_fff0, 64), -16);
        assert_eq!(sign_extend(8, 64), 8);
    }
}
