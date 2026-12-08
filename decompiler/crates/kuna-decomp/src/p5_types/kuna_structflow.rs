//! (kuna `structmerge flow`) One record for every parameter a pointer reaches
//! through a call.
//!
//! # The gap
//!
//! `structsynth` measures one function at a time, and the ledger shares a
//! `struct_N` between two functions only by SHAPE: one reader's claims must be a
//! subset of the other's, within growth bounds. A function rarely touches more
//! than a few members of the record it is handed, so the record a program passes
//! down a call chain is declared once per function with that function's few
//! fields, and the readers of one object are given several names. `du` hands
//! its `FTS *` to `process_file`, which reads five of its members, while the
//! gnulib `fts_*` functions it calls read the rest.
//!
//! Shape is weak evidence, which is why the ledger needs its bounds. A pointer
//! passed from one function to another is not: the caller's argument and the
//! callee's parameter hold the SAME object, so their records are one record.
//!
//! # Summaries
//!
//! After each decompile of a whole-program callee-first run, [`record`] files
//! the function's summary in the architecture's [`Ledger`]:
//!
//! * the synthesized record each parameter was given, if any;
//! * every pointer value passed unchanged to a direct call (`parameter ->
//!   argument`, or any other value of the function: a call's result, a loaded
//!   field, a phi), with the synthesized record that value has, if any;
//! * every field loaded from a parameter at a constant offset and passed on;
//! * what each `RETURN` returns, in the same terms.
//!
//! # The merge
//!
//! After the batch, [`decide`] joins, through every recorded call, the value
//! passed with the parameter it lands in -- but only where the callee ALREADY
//! types that parameter as a synthesized record. Pointer-ness and record-ness
//! are never invented here: a parameter `structsynth` left untyped joins
//! nothing, so a generic `void *` sink (`free`, a hash-table insert) does not
//! fuse every record passed to it. The caller's value need not be typed itself,
//! since one value handed to two callees is one object, but it must be a
//! pointer and not a constant.
//!
//! Two classes join only when their records agree wherever both claim:
//! the same field at every shared offset and no claim over bytes the other
//! claims at a different offset, the conflict test `structmerge siblings` uses
//! ([`crate::kuna_structmerge::shared_claims`]). An edge whose two sides
//! disagree is dropped, so a dispatcher handing one value to the handler of each
//! variant keeps the variants apart wherever their layouts differ. Edges are
//! taken in a fixed order (caller, call, argument), so the answer depends on the
//! program and not on the decompile order.
//!
//! The union of every record in a class is minted through the ledger, and a
//! record's readers take it only within a growth cap: the union claims at most
//! [`MAX_CLAIM_GROWTH`] times the fields and is at most [`MAX_SIZE_GROWTH`]
//! times the size of the record the reader had. The cap is looser than the
//! ledger's own (two and four), because the evidence is identity rather than
//! shape, but it bounds what one wrong edge can do to a reader.
//!
//! The convergence sweep then decompiles again every function naming a record
//! that was merged away, callees first. A redone parameter whose own measured
//! layout the union contains, field for field, and whose unclaimed bytes the
//! union lays out as the reader's own layout does ([`fits`]), is typed with
//! the union. A reader that hands `&p->member` on (to a call, a `RETURN` or a
//! store) keeps its own record when the union claims bytes there the reader
//! did not: those bytes are an object of their own, and a claim there would
//! retype the address handed on (gnulib `fts_stat` passes `&p->fts_stat` to
//! `fstatat`). A caller whose parameter took its type from the callee reads the
//! callee's new prototype the same way it read the old one.
//!
//! # Limits
//!
//! Only a pointer passed unchanged (offset 0) joins: `&p->member` handed to a
//! callee is a record inside a record, and a returned pointer is not followed.
//! The summaries record both for the parts that will. Only parameters are
//! retyped: a local that holds a call's result keeps the record the ledger gives
//! it. The sweep is one pass with the batch's line budget, so a function the
//! budget does not reach keeps the record it had, which still exists. Like the
//! sweep itself the merge needs one process that decompiles the whole program
//! callee first: `kuna decompile`, `--jobs N`, `--stream` and `protoorder
//! off|lock` behave as `off`.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, intb, uint4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::p5_types::kuna_structsynth::ledger::{self, FieldKey, Layout, Member};

/// How many times as many fields as a reader's record the union may claim.
pub const MAX_CLAIM_GROWTH: usize = 4;

/// How many times a reader's record's size the union may be.
pub const MAX_SIZE_GROWTH: usize = 8;

/// How many `COPY`/`CAST` links a value is followed back to what it copies.
const MAX_COPIES: usize = 64;

/// A function's key: address space index and entry offset.
pub type Key = (int4, uintb);

/// A value of one function, as its summary names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The function's parameter in this slot.
    Param(usize),
    /// Any other value, by the creation index of the Varnode holding it. The
    /// index means something only inside one summary.
    Value(uint4),
}

/// A value passed unchanged to a direct call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    /// The value passed.
    pub from: Source,
    /// The callee.
    pub callee: Key,
    /// The argument slot it lands in.
    pub arg: usize,
    /// The call instruction.
    pub at: uintb,
}

/// A field loaded from a parameter at a constant offset and passed to a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldFlow {
    /// The parameter the field was loaded from.
    pub param: usize,
    /// The field's offset.
    pub offset: intb,
    /// The callee.
    pub callee: Key,
    /// The argument slot it lands in.
    pub arg: usize,
}

/// One parameter: where it is stored and the synthesized record it points at.
#[derive(Debug, Clone)]
pub struct Param {
    pub addr: Address,
    pub size: int4,
    pub record: Option<Rc<Datatype>>,
}

/// What one decompile of a function said about the pointers it handles.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    /// The function's parameters, in slot order.
    pub params: Vec<Param>,
    /// Every pointer value passed unchanged to a direct call.
    pub calls: Vec<Flow>,
    /// The synthesized record of each non-parameter value in [`Summary::calls`].
    pub values: BTreeMap<uint4, Rc<Datatype>>,
    /// Every field loaded from a parameter and passed on.
    pub fields: Vec<FieldFlow>,
    /// What each `RETURN` returns.
    pub returns: Vec<Source>,
}

/// The whole-program run's summaries and the merge decided from them.
#[derive(Debug, Default)]
pub struct Ledger {
    /// The whole-binary driver is recording the decompiles it runs.
    pub recording: bool,
    /// Function key -> its latest summary.
    pub summaries: BTreeMap<Key, Summary>,
    /// Function key -> the union each merged parameter takes, by storage.
    pub decided: BTreeMap<Key, Rc<Unions>>,
}

/// The unions one function's parameters take: storage, size, the union, and the
/// record the parameter had before the merge.
pub type Unions = Vec<(Address, int4, Rc<Datatype>, Rc<Datatype>)>;

/// The key of a function entry.
pub fn key_of(a: &Address) -> Option<Key> {
    Some((a.get_space()?.get_index(), a.get_offset()))
}

/// Is `ct` a pointer to a record `structsynth` minted?
fn synthesized_record(ct: &Datatype) -> Option<Rc<Datatype>> {
    let pt = ct.get_ptr_to()?;
    ledger::is_minted(&pt).then_some(pt)
}

/// The value `vn` copies, through any chain of `COPY` and `CAST`, and through a
/// call that leaves a register-held value as it was (an `INDIRECT` the call
/// does not create, over storage nothing else can reach).
fn copy_root(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..MAX_COPIES {
        let Some(v) = fd.vbank().get(vn) else { break };
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { break };
        let kept = op.code() == OpCode::CPUI_INDIRECT
            && !op.is_indirect_creation()
            && !v.is_addr_tied()
            && !v.is_persist();
        if !kept && !matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) {
            break;
        }
        let Some(src) = op.get_in(0) else { break };
        vn = src;
    }
    vn
}

/// The `(parameter input, offset)` an address peels to through `COPY`, `CAST`
/// and constant pointer arithmetic.
fn peel_field(fd: &Funcdata, mut vn: VarnodeId) -> Option<(VarnodeId, intb)> {
    let mut off: intb = 0;
    for _ in 0..MAX_COPIES {
        let v = fd.vbank().get(vn)?;
        if v.is_input() {
            return Some((vn, off));
        }
        let op = fd.obank().get(v.get_def()?)?;
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => vn = op.get_in(0)?,
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
                let c = fd.vbank().get(op.get_in(1)?)?;
                if !c.is_constant() {
                    return None;
                }
                let bits = 64 - 8 * c.get_size().clamp(1, 8) as u32;
                off = off.wrapping_add(((c.get_offset() << bits) as intb) >> bits);
                vn = op.get_in(0)?;
            }
            _ => return None,
        }
    }
    None
}

/// How a summary names `root`, or `None` for a value that is not one object
/// passed unchanged: a constant, or an address computed from something else (a
/// frame slot, a member of another record, an element).
fn source_of(fd: &Funcdata, params: &[Param], root: VarnodeId) -> Option<Source> {
    let v = fd.vbank().get(root)?;
    if v.is_constant() || v.is_spacebase() {
        return None;
    }
    if v.is_input() {
        let at = params.iter().position(|p| p.size == v.get_size() && &p.addr == v.get_addr())?;
        return Some(Source::Param(at));
    }
    let op = fd.obank().get(v.get_def()?)?;
    matches!(
        op.code(),
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_LOAD | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
    )
    .then(|| Source::Value(v.get_create_index()))
}

/// The function's parameters as its recovered prototype states them.
fn params_of(fd: &Funcdata) -> Vec<Param> {
    let proto = fd.get_func_proto();
    let mut out = Vec::new();
    for i in 0..proto.num_params() {
        let Some(p) = proto.get_param(i) else { break };
        let addr = p.get_address();
        let record = p.get_type().and_then(|t| synthesized_record(t));
        out.push(Param { addr, size: p.get_size(), record });
    }
    out
}

/// File what this decompile of the function at `entry` says about the pointers
/// it handles, replacing what an earlier decompile of it filed.
pub fn record(arch: &mut Architecture, entry: &Address, fd: &mut Funcdata) {
    let Some(me) = key_of(entry) else { return };
    let params = params_of(fd);
    let mut summary = Summary { params, ..Default::default() };
    for i in 0..fd.num_calls() {
        let (callee, op) = {
            let fc = fd.get_call_specs(i);
            (fc.get_entry_address().clone(), fc.get_op())
        };
        let Some(callee) = key_of(&callee).filter(|_| !callee.is_invalid()) else { continue };
        let Some(o) = fd.obank().get(op) else { continue };
        if o.code() != OpCode::CPUI_CALL {
            continue;
        }
        let at = o.get_addr().get_offset();
        let ins: Vec<Option<VarnodeId>> = (1..o.num_input()).map(|s| o.get_in(s)).collect();
        for (arg, vn) in ins.into_iter().enumerate() {
            let Some(vn) = vn else { continue };
            let ptr = fd
                .high_get_type(vn)
                .or_else(|| fd.vbank().get(vn).map(|v| Rc::clone(v.get_type())))
                .is_some_and(|t| t.get_metatype() == type_metatype::TYPE_PTR);
            if !ptr {
                continue;
            }
            let root = copy_root(fd, vn);
            let Some(from) = source_of(fd, &summary.params, root) else { continue };
            if let Source::Value(id) = from {
                if let Some(rec) = fd.high_get_type(root).and_then(|t| synthesized_record(&t)) {
                    summary.values.insert(id, rec);
                }
                let loaded = fd.vbank().get(root).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d));
                if let Some(load) = loaded.filter(|l| l.code() == OpCode::CPUI_LOAD) {
                    if let Some((base, offset)) = load.get_in(1).and_then(|a| peel_field(fd, a)) {
                        if let Some(Source::Param(param)) = source_of(fd, &summary.params, base) {
                            summary.fields.push(FieldFlow { param, offset, callee, arg });
                        }
                    }
                }
            }
            summary.calls.push(Flow { from, callee, arg, at });
        }
    }
    for r in crate::kuna_structsynth::returned_values(fd) {
        if let Some(src) = source_of(fd, &summary.params, copy_root(fd, r)) {
            summary.returns.push(src);
        }
    }
    arch.kuna_structflow.summaries.insert(me, summary);
}

/// A node of the merge: one value of one function.
type Node = (Key, Source);

/// How much a claim states about the bytes it covers, for two claims over the
/// same bytes; `None` for a type only an identical claim agrees with (a float,
/// an enumeration, a record).
fn strength(k: &FieldKey) -> Option<u8> {
    if k.pointer {
        return Some(3);
    }
    if k.opaque {
        return Some(2);
    }
    match k.ty.split(':').next().unwrap_or("") {
        "TYPE_INT" | "TYPE_UINT" | "TYPE_BOOL" => Some(1),
        "TYPE_UNKNOWN" => Some(0),
        _ => None,
    }
}

/// Which of two claims at one offset the union keeps: `Some(true)` for `a`,
/// `Some(false)` for `b`, `None` where they disagree.
///
/// Two readers of one object may each type a member only as far as their own
/// use shows: one dereferences it as `char *`, another only adds to it as a
/// `long`. Claims of one width agree when one states more than the other -- a
/// typed pointer over an opaque one over an integer over undefined bytes -- since
/// C converts between them without changing a bit; between two integers or two
/// opaque pointers of one width the smaller spelling is kept, so the answer does
/// not depend on the order. Two different typed pointers, a float, or another
/// width at the same offset are different members.
fn stronger(a: &FieldKey, b: &FieldKey) -> Option<bool> {
    if a == b {
        return Some(true);
    }
    if a.offset != b.offset || a.width != b.width {
        return None;
    }
    let (sa, sb) = (strength(a)?, strength(b)?);
    match sa.cmp(&sb) {
        std::cmp::Ordering::Greater => Some(true),
        std::cmp::Ordering::Less => Some(false),
        std::cmp::Ordering::Equal if sa == 1 || sa == 2 => Some(a.ty <= b.ty),
        std::cmp::Ordering::Equal => None,
    }
}

/// Do two claims at different offsets cover a common byte?
fn overlaps(a: &FieldKey, b: &FieldKey) -> bool {
    a.offset < b.offset.saturating_add(b.width) && b.offset < a.offset.saturating_add(a.width)
}

/// Does `union` hold every claim of `own`, the same or stated more strongly?
fn covers(union: &Layout, own: &Layout) -> bool {
    union.size >= own.size
        && own.fields.iter().all(|w| union.fields.iter().any(|u| u.offset == w.offset && stronger(u, w) == Some(true)))
}

/// One class of the merge: the records its members carry, and their union.
#[derive(Clone, Default)]
struct Class {
    /// The records a parameter of the class carries, by name: the readers a
    /// union retypes.
    params: BTreeMap<String, Rc<Datatype>>,
    /// Every record in the class, a parameter's or another value's.
    records: BTreeSet<String>,
    /// The union's claims, by offset, as the ledger spells them and as typed.
    claims: BTreeMap<int4, (FieldKey, Rc<Datatype>)>,
    /// Offsets of claims that point at their own record.
    selfs: BTreeSet<int4>,
    /// The largest member's size.
    size: int4,
}

impl Class {
    /// The class of one value carrying `rec`, or `None` for a record the ledger
    /// did not mint.
    fn of(rec: Option<&Rc<Datatype>>, param: bool) -> Option<Class> {
        let mut c = Class::default();
        let Some(rec) = rec else { return Some(c) };
        let layout = ledger::layout_of(rec)?;
        let (typed, selfs, size) = crate::kuna_structmerge::claims_of(rec)?;
        for k in layout.fields {
            let ty = typed.get(&k.offset)?;
            c.claims.insert(k.offset, (k, Rc::clone(ty)));
        }
        c.selfs = selfs.into_iter().collect();
        c.size = size;
        c.records.insert(rec.get_name().to_string());
        if param {
            c.params.insert(rec.get_name().to_string(), Rc::clone(rec));
        }
        Some(c)
    }

    /// The two classes as one, or `None` where their records disagree.
    fn join(&self, other: &Class) -> Option<Class> {
        let mut out = self.clone();
        for (off, (k, ty)) in &other.claims {
            match out.claims.get(off) {
                Some((mine, _)) => {
                    if !stronger(mine, k)? {
                        out.claims.insert(*off, (k.clone(), Rc::clone(ty)));
                    }
                }
                None => {
                    if out.claims.values().any(|(m, _)| overlaps(m, k)) {
                        return None;
                    }
                    out.claims.insert(*off, (k.clone(), Rc::clone(ty)));
                }
            }
        }
        out.selfs.extend(other.selfs.iter().copied());
        out.size = self.size.max(other.size);
        out.records.extend(other.records.iter().cloned());
        for (name, rec) in &other.params {
            out.params.entry(name.clone()).or_insert_with(|| Rc::clone(rec));
        }
        Some(out)
    }

    /// The union's claims as the ledger spells them.
    fn layout(&self) -> Layout {
        Layout { size: self.size, fields: self.claims.values().map(|(k, _)| k.clone()).collect() }
    }
}

/// A union-find over the merge's nodes.
#[derive(Default)]
struct Classes {
    parent: BTreeMap<Node, Node>,
    class: BTreeMap<Node, Class>,
}

impl Classes {
    fn find(&mut self, n: Node) -> Node {
        let mut root = n;
        while let Some(&p) = self.parent.get(&root) {
            if p == root {
                break;
            }
            root = p;
        }
        let mut at = n;
        while at != root {
            at = self.parent.insert(at, root).unwrap_or(root);
        }
        root
    }

    /// Add `n` carrying `rec`, unless it is there already; `false` for a record
    /// the ledger did not mint.
    fn add(&mut self, n: Node, rec: Option<&Rc<Datatype>>) -> bool {
        if self.parent.contains_key(&n) {
            return true;
        }
        let Some(c) = Class::of(rec, matches!(n.1, Source::Param(_))) else { return false };
        self.parent.insert(n, n);
        self.class.insert(n, c);
        true
    }

    /// Join the classes of `a` and `b` unless their records disagree.
    fn union(&mut self, a: Node, b: Node) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return true;
        }
        let (Some(ca), Some(cb)) = (self.class.get(&ra), self.class.get(&rb)) else { return false };
        let Some(joined) = ca.join(cb) else { return false };
        let (keep, gone) = if ra < rb { (ra, rb) } else { (rb, ra) };
        self.parent.insert(gone, keep);
        self.class.remove(&gone);
        self.class.insert(keep, joined);
        true
    }
}

/// Decide the merge from every summary filed so far: mint each class's union
/// and record, per function, the parameters that take it. Returns the names of
/// the records whose readers take a union instead, for the convergence sweep.
pub fn decide(arch: &mut Architecture) -> Vec<String> {
    let types = arch.types_rc();
    let trace = trace_on();
    let mut classes = Classes::default();
    let (mut joined, mut refused) = (0usize, 0usize);
    let summaries = &arch.kuna_structflow.summaries;
    for (&caller, summary) in summaries {
        for flow in &summary.calls {
            let Some(callee) = summaries.get(&flow.callee) else { continue };
            let Some(rec) = callee.params.get(flow.arg).and_then(|p| p.record.as_ref()) else { continue };
            let theirs = (flow.callee, Source::Param(flow.arg));
            let mine = (caller, flow.from);
            let my_rec = match flow.from {
                Source::Param(j) => summary.params.get(j).and_then(|p| p.record.as_ref()),
                Source::Value(id) => summary.values.get(&id),
            };
            if !classes.add(theirs, Some(rec)) || !classes.add(mine, my_rec) {
                continue;
            }
            let ok = classes.union(mine, theirs);
            if trace {
                eprintln!(
                    "structflow: {:#x} {:?} -> {:#x} arg {} ({} -> {}){}",
                    caller.1,
                    flow.from,
                    flow.callee.1,
                    flow.arg,
                    my_rec.map_or("-", |r| r.get_name()),
                    rec.get_name(),
                    if ok { "" } else { ": disagree" }
                );
            }
            if ok {
                joined += 1;
            } else {
                refused += 1;
            }
        }
    }
    let mut taken: BTreeMap<Node, (Rc<Datatype>, BTreeSet<String>)> = BTreeMap::new();
    for (&root, class) in &classes.class {
        if class.records.len() < 2 || class.params.is_empty() {
            continue;
        }
        let claims: BTreeMap<int4, Rc<Datatype>> = class.claims.iter().map(|(o, (_, t))| (*o, Rc::clone(t))).collect();
        let selfs: Vec<int4> = class.selfs.iter().copied().collect();
        let names = || class.records.iter().cloned().collect::<Vec<_>>().join(" ");
        let Some((fields, size)) = crate::kuna_structmerge::plan(types.as_ref(), &claims, class.size) else {
            if trace {
                eprintln!("structflow: {}: the union's claims do not lay out", names());
            }
            continue;
        };
        let minted = ledger::lookup_or_mint(
            types.as_ref(),
            fields,
            size,
            &[],
            &selfs,
            crate::kuna_structmerge::StructMergeMode::Off,
        );
        let Some((u, ul)) = minted.and_then(|u| ledger::layout_of(&u).map(|l| (u, l))) else {
            if trace {
                eprintln!("structflow: {}: the union would not mint", names());
            }
            continue;
        };
        let takers: BTreeSet<String> = class
            .params
            .iter()
            .filter(|(name, rec)| {
                name.as_str() != u.get_name()
                    && ledger::layout_of(rec).is_some_and(|own| covers(&ul, &own) && capped(&ul, u.get_size(), &own))
            })
            .map(|(name, _)| name.clone())
            .collect();
        if trace {
            eprintln!(
                "structflow: {} -> {} ({} claims, {} bytes; the union of {}): {} of {} parameter records take it",
                names(),
                u.get_name(),
                ul.fields.len(),
                u.get_size(),
                class.layout().fields.len(),
                takers.len(),
                class.params.len()
            );
        }
        if !takers.is_empty() {
            taken.insert(root, (u, takers));
        }
    }
    let mut decided: BTreeMap<Key, Unions> = BTreeMap::new();
    let mut replaced: BTreeSet<String> = BTreeSet::new();
    let nodes: Vec<Node> = classes.parent.keys().copied().collect();
    for node in nodes {
        let (key, Source::Param(j)) = node else { continue };
        let root = classes.find(node);
        let Some((u, takers)) = taken.get(&root) else { continue };
        let Some(p) = arch.kuna_structflow.summaries.get(&key).and_then(|s| s.params.get(j)) else { continue };
        let Some(rec) = p.record.as_ref().filter(|r| takers.contains(r.get_name())) else { continue };
        replaced.insert(rec.get_name().to_string());
        decided.entry(key).or_default().push((p.addr.clone(), p.size, Rc::clone(u), Rc::clone(rec)));
    }
    if trace {
        eprintln!(
            "structflow: {joined} edges joined, {refused} refused, {} records replaced, {} functions retyped",
            replaced.len(),
            decided.len()
        );
    }
    arch.kuna_structflow.decided = decided.into_iter().map(|(k, v)| (k, Rc::new(v))).collect();
    replaced.into_iter().collect()
}

/// The growth cap: at most [`MAX_CLAIM_GROWTH`] times the claims and
/// [`MAX_SIZE_GROWTH`] times the size of `own`.
fn capped(union: &Layout, size: int4, own: &Layout) -> bool {
    union.fields.len() <= own.fields.len().saturating_mul(MAX_CLAIM_GROWTH)
        && size as usize <= (own.size.max(1) as usize).saturating_mul(MAX_SIZE_GROWTH)
}

/// The union decided for the parameter of `data` stored at `vn`, when it holds
/// every claim the reader measured ([`covers`]), lays the reader's own members
/// over every byte the reader accessed without claiming, and stays within the
/// growth cap of what the reader measured.
///
/// A union that fits but claims bytes whose address the reader hands on
/// ([`keeps_handed_on`]) is refused, and the reader keeps the record it had
/// before the merge ([`own_record`]): left to the ledger, the union would
/// match the reader's layout by shape and be taken anyway.
pub(crate) fn fits(
    data: &Funcdata,
    vn: VarnodeId,
    want: &Layout,
    own: &[Member],
    unclaimed: &[(int4, int4)],
) -> Option<Rc<Datatype>> {
    if !data.get_arch().struct_merge.flows() {
        return None;
    }
    let decided = data.kuna_structflow_unions()?;
    let v = data.vbank().get(vn).filter(|v| v.is_input())?;
    let (_, _, u, had) = decided.iter().find(|(addr, size, _, _)| *size == v.get_size() && addr == v.get_addr())?;
    let layout = ledger::layout_of(u)?;
    let held = ledger::members_of(u);
    let ok = covers(&layout, want)
        && capped(&layout, u.get_size(), want)
        && (unclaimed.is_empty() || ledger::keeps_unclaimed(&held, own, unclaimed));
    let handed = handed_on_offsets(data, vn);
    let taken = match ok {
        false => None,
        true if keeps_handed_on(&handed, &layout, want) => Some(Rc::clone(u)),
        true => own_record(had, want, own, unclaimed),
    };
    if trace_on() {
        eprintln!(
            "structflow: {} for a reader of {} claims in {} (hands on {:?}): {}",
            u.get_name(),
            want.fields.len(),
            data.get_name(),
            handed,
            match &taken {
                Some(t) if Rc::ptr_eq(t, u) => "taken".to_string(),
                Some(t) => format!("keeps {}", t.get_name()),
                None => "does not fit".to_string(),
            }
        );
    }
    taken
}

/// `had`, the record the parameter had before the merge, when it still holds
/// every claim the reader measured and lays the reader's members over its
/// unclaimed bytes.
fn own_record(had: &Rc<Datatype>, want: &Layout, own: &[Member], unclaimed: &[(int4, int4)]) -> Option<Rc<Datatype>> {
    let layout = ledger::layout_of(had)?;
    let held = ledger::members_of(had);
    (covers(&layout, want) && (unclaimed.is_empty() || ledger::keeps_unclaimed(&held, own, unclaimed)))
        .then(|| Rc::clone(had))
}

/// Does `union` leave alone every member whose address the reader hands on?
///
/// A reader that passes `&p->member` to a call, returns it or stores it treats
/// the bytes there as one object of their own, often a record inside the record
/// (gnulib `fts_stat` hands `&p->fts_stat` to `fstatat`). A claim another
/// reader made at those bytes, the first member of that inner object, would
/// retype the address the reader hands on, so where the reader measured no
/// member there itself it keeps its own record.
fn keeps_handed_on(handed: &BTreeSet<intb>, union: &Layout, want: &Layout) -> bool {
    handed.iter().all(|&c| {
        want.fields.iter().any(|k| k.offset as intb == c)
            || !union.fields.iter().any(|k| (k.offset as intb) <= c && c < k.offset as intb + k.width.max(1) as intb)
    })
}

/// The nonzero offsets `c` at which `p + c`, for the parameter input `vn`, is
/// passed to a call, returned or stored as a value.
fn handed_on_offsets(fd: &Funcdata, vn: VarnodeId) -> BTreeSet<intb> {
    // Calls have no op-code list of their own; their specs list every one.
    let calls = (0..fd.num_calls()).map(|i| (fd.get_call_specs(i).get_op(), 1));
    let rest = [OpCode::CPUI_RETURN, OpCode::CPUI_STORE]
        .into_iter()
        .flat_map(|opc| fd.obank().iter_code(opc).map(move |id| (id, if opc == OpCode::CPUI_STORE { 2 } else { 1 })));
    let mut out = BTreeSet::new();
    for (id, first) in calls.chain(rest).collect::<Vec<_>>() {
        let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else { continue };
        for slot in first..op.num_input() {
            let Some(input) = op.get_in(slot) else { continue };
            if let Some((root, off)) = interior_of(fd, input, 0) {
                if root == vn && off != 0 {
                    out.insert(off);
                }
            }
        }
    }
    out
}

/// [`peel_field`] that also follows a non-creating `INDIRECT`, a `PTRADD` by a
/// constant index and the inputs of a `MULTIEQUAL` that all peel to one address.
fn interior_of(fd: &Funcdata, vn: VarnodeId, depth: usize) -> Option<(VarnodeId, intb)> {
    if depth > MAX_COPIES {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    if v.is_input() {
        return Some((vn, 0));
    }
    let op = fd.obank().get(v.get_def()?)?;
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => interior_of(fd, op.get_in(0)?, depth + 1),
        OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => interior_of(fd, op.get_in(0)?, depth + 1),
        OpCode::CPUI_MULTIEQUAL => {
            let mut seen: Option<(VarnodeId, intb)> = None;
            for i in 0..op.num_input() {
                let input = op.get_in(i)?;
                if input == vn {
                    continue;
                }
                let got = interior_of(fd, input, depth + 1)?;
                if seen.is_some_and(|s| s != got) {
                    return None;
                }
                seen = Some(got);
            }
            seen
        }
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
            let c = fd.vbank().get(op.get_in(1)?)?;
            if !c.is_constant() {
                return None;
            }
            let bits = 64 - 8 * c.get_size().clamp(1, 8) as u32;
            let (root, off) = interior_of(fd, op.get_in(0)?, depth + 1)?;
            Some((root, off.wrapping_add(((c.get_offset() << bits) as intb) >> bits)))
        }
        OpCode::CPUI_PTRADD => {
            let (i, e) = (fd.vbank().get(op.get_in(1)?)?, fd.vbank().get(op.get_in(2)?)?);
            if !i.is_constant() || !e.is_constant() {
                return None;
            }
            let bits = 64 - 8 * i.get_size().clamp(1, 8) as u32;
            let index = ((i.get_offset() << bits) as intb) >> bits;
            let (root, off) = interior_of(fd, op.get_in(0)?, depth + 1)?;
            Some((root, off.wrapping_add(index.wrapping_mul(e.get_offset() as intb))))
        }
        _ => None,
    }
}

/// Hand a function about to be decompiled the unions its parameters take.
pub fn seed(arch: &Architecture, data: &mut Funcdata) {
    if !arch.struct_merge.flows() {
        return;
    }
    let Some(key) = key_of(data.get_address()) else { return };
    if let Some(unions) = arch.kuna_structflow.decided.get(&key) {
        data.kuna_set_structflow_unions(Some(Rc::clone(unions)));
    }
}

/// One `structflow:` line per decision on stderr under `KUNA_STRUCTFLOW_TRACE=1`.
fn trace_on() -> bool {
    std::env::var_os("KUNA_STRUCTFLOW_TRACE").is_some()
}

#[cfg(test)]
mod tests;
