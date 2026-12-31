//! (kuna `calleevote`) A callee parameter takes the type every caller passes.
//!
//! `protoorder` carries what a callee's own recovery found out to its callers.
//! This is the other direction. A whole-binary run decompiles every caller of a
//! function, so after the first pass it knows the type each caller gave the
//! value it passes in every argument slot. Where the callee typed a parameter
//! only as `void *` or an integer, and every call to it passes the same
//! committed pointer -- a record with a layout, a synthesized `struct_N *` the
//! ledger shares, a `char *` -- the callee is decompiled once more with that
//! type as one more vote for its input. A name with no layout behind it (the
//! `FILE` shell `libctypes` interns) is not one: it would say no more about the
//! object than `void *` does, and the refusals that read the pointee's members
//! have nothing to read.
//!
//! "Every call" is a claim about the whole program, so it is checked against
//! the call graph rather than against what the decompiles happened to see: the
//! recorded call sites must be exactly the direct calls and tail jumps the
//! cross-reference walk finds, and a function whose address is taken in code
//! or stored in the image has callers nobody can list and states nothing. The
//! walk reads one instruction at a time, which sees every address taken in
//! code only on x86-64, so on any other architecture nothing is stated.
//!
//! The same closed caller set lets `structsynth` read a lone field: a pointer
//! parameter that the function reads at exactly one constant offset other than
//! zero is a record field, where a function reached through a pointer takes the
//! generic `void *` its contract declares (`fields`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};

use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;

/// What the complete caller set of a function may decide about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CalleeVoteMode {
    /// Nothing flows from callers to a callee.
    #[default]
    Off,
    /// A parameter every caller passes the same committed pointer to takes it.
    Types,
    /// `types`, and a lone constant-offset field of a closed function's pointer
    /// parameter is a record field.
    Fields,
}

impl CalleeVoteMode {
    /// The option token.
    pub fn as_str(self) -> &'static str {
        match self {
            CalleeVoteMode::Off => "off",
            CalleeVoteMode::Types => "types",
            CalleeVoteMode::Fields => "fields",
        }
    }

    /// Does a whole-binary run record and decide anything?
    pub fn is_on(self) -> bool {
        self != CalleeVoteMode::Off
    }

    /// Does a closed function's lone field make a record?
    pub fn fields(self) -> bool {
        self == CalleeVoteMode::Fields
    }
}

/// (kuna) Parse `option calleevote off|types|fields`.
pub struct OptionCalleeVote;

impl OptionCalleeVote {
    /// The option name.
    pub const NAME: &'static str = "calleevote";

    /// Parse + validate the value.
    pub fn apply(&self, p1: &str) -> kuna_base::error::KunaResult<(CalleeVoteMode, String)> {
        let mode = match p1 {
            "off" => CalleeVoteMode::Off,
            "types" => CalleeVoteMode::Types,
            "fields" => CalleeVoteMode::Fields,
            other => {
                return Err(kuna_base::error::KunaError::parse(format!(
                    "Unknown calleevote value: {other} (expected off|types|fields)"
                )))
            }
        };
        Ok((mode, format!("Caller-to-callee parameter typing set to {}", mode.as_str())))
    }
}

/// A value in one storage location with the type its function gave it.
#[derive(Debug, Clone)]
pub struct Typed {
    pub addr: Address,
    pub size: int4,
    pub ct: Rc<Datatype>,
    /// A pointer to a pointer that is the address of one of the caller's own
    /// frame objects (`&v4`), or, for a statement, passed so by some caller.
    pub frame: bool,
    /// The argument is the constant zero, a null pointer to any pointer type.
    pub null: bool,
    /// (`callerptr`) The caller holds the argument as an address for a reason of
    /// its own ([`crate::kuna_callerptr::provably_a_pointer`]).
    pub proven: bool,
    /// (`callerptr`) A statement that says the value is a pointer because every
    /// caller passes one ([`crate::kuna_callerptr::pointer_vote`]).
    pub by_class: bool,
    /// (`ptrptr`) A pointer to a pointer the caller holds only because
    /// `ptrptr` built it ([`crate::kuna_ptrptr::introduced`]), or, for a
    /// statement, passed so by some caller.
    pub made: bool,
}

/// One direct call: the caller, the call instruction, and what each argument
/// slot carried (`None` where the storage or the type could not be read).
#[derive(Debug, Clone)]
pub struct CallSite {
    pub caller: uintb,
    pub at: uintb,
    pub args: Vec<Option<Typed>>,
    /// An argument is cast to the type the callee's own recovery gave its
    /// parameter ([`crate::kuna_structheadless::view_cast`]).
    pub viewed: bool,
}

/// The types every caller agreed on, for the callee's own inputs.
#[derive(Debug)]
pub struct CallerTypes {
    pub inputs: Vec<Typed>,
    /// (`callerptr`) The statement holds [`crate::kuna_callerptr::pointer_vote`]'s
    /// votes and nothing else new: every committed type in it repeats the
    /// function's own type or the statement it already had.
    pub pointers_only: bool,
    /// (`structheadless`) A committed type in the statement that is new is a
    /// pointer to a record read only past its start.
    pub new_headless: bool,
    /// (`structheadless`) Every committed type in the statement that is new is
    /// such a record: `structheadless off` would state nothing new.
    pub headless_only: bool,
    /// (`libctypes`) Every committed type in the statement that is new is a
    /// pointer to a record `libctypes glibc` laid out from its own table:
    /// without the layouts that record is a fieldless shell, no commitment, and
    /// nothing new would be stated ([`decide`]).
    pub libc_only: bool,
}

impl CallerTypes {
    /// The statement for an input in exactly this storage.
    pub fn at(&self, addr: &Address, size: int4) -> Option<&Typed> {
        self.inputs.iter().find(|t| t.size == size && &t.addr == addr)
    }
}

/// The run's record: what each function's own recovery gave its parameters,
/// what every call passed, and what was decided.
#[derive(Debug, Default)]
pub struct Ledger {
    /// The whole-binary driver is recording the decompiles it runs.
    pub recording: bool,
    /// Callee key -> the direct calls recorded to it.
    pub sites: HashMap<(int4, uintb), Vec<CallSite>>,
    /// Caller offset -> the callee keys [`record`] filed its calls under, so
    /// replacing or forgetting one function's calls reads only those lists,
    /// not every call the run recorded.
    called: HashMap<uintb, Vec<(int4, uintb)>>,
    /// Function key -> the parameters its first decompile recovered; absent
    /// for a declared, variadic or failed function, which is never voted on.
    pub own: HashMap<(int4, uintb), Vec<Typed>>,
    /// Function key -> the types its callers stated.
    pub stated: HashMap<(int4, uintb), Rc<CallerTypes>>,
    /// Functions whose callers are all known direct calls.
    pub closed: HashSet<(int4, uintb)>,
    /// Function key -> the statement the body the driver kept was printed with.
    applied: HashMap<(int4, uintb), Rc<CallerTypes>>,
}

impl Ledger {
    /// Drop what the function at `key` recorded: its parameters, the calls it
    /// makes and what its callers stated about it. Its callees then have fewer
    /// recorded calls than the graph lists and state nothing, which is the
    /// answer for a body the driver discarded, and a later decompile of it
    /// takes no vote.
    pub fn forget(&mut self, key: (int4, uintb)) {
        self.own.remove(&key);
        self.stated.remove(&key);
        self.applied.remove(&key);
        self.drop_calls_from(key.1);
    }

    /// Drop every call recorded from the function at offset `caller`.
    fn drop_calls_from(&mut self, caller: uintb) {
        for callee in self.called.remove(&caller).unwrap_or_default() {
            if let Some(sites) = self.sites.get_mut(&callee) {
                sites.retain(|s| s.caller != caller);
            }
        }
    }

    /// Replace the calls recorded from the function at offset `caller` with
    /// `calls`, each filed under its callee in order.
    fn file_calls(&mut self, caller: uintb, calls: impl IntoIterator<Item = ((int4, uintb), CallSite)>) {
        self.drop_calls_from(caller);
        let mut called = Vec::new();
        for (callee, site) in calls {
            self.sites.entry(callee).or_default().push(site);
            called.push(callee);
        }
        called.sort_unstable();
        called.dedup();
        if !called.is_empty() {
            self.called.insert(caller, called);
        }
    }

    /// The function at `key` was decompiled again and that body kept: remember
    /// the statement it was printed with. The batch decompiles a function again
    /// after the rounds are over -- the convergence sweep -- and [`seed`] hands
    /// that decompile whatever `stated` holds, so this is what a later
    /// [`decline`] has to put back.
    pub fn keep(&mut self, key: (int4, uintb)) {
        if let Some(stated) = self.stated.get(&key) {
            let stated = Rc::clone(stated);
            self.applied.insert(key, stated);
        }
    }

    /// Decline to vote on the function at `key`: the driver will not decompile
    /// it again, so no later round proposes it, while what it recorded as a
    /// CALLER stays -- its own callees still see the call it makes, exactly as
    /// for a function nothing was ever stated about.
    ///
    /// The statement just decided goes with it, since no body will be printed
    /// with it -- but only back to the one the function's kept body WAS printed
    /// with, where an earlier round already bought it a redo. Dropping that one
    /// too would leave the convergence sweep printing a body without the vote
    /// the batch's own output used.
    pub fn decline(&mut self, key: (int4, uintb)) {
        self.own.remove(&key);
        match self.applied.get(&key) {
            Some(applied) => {
                let applied = Rc::clone(applied);
                self.stated.insert(key, applied);
            }
            None => {
                self.stated.remove(&key);
            }
        }
    }
}

impl Ledger {
    /// The callers that cast an argument to what one of `callees` took it as. The
    /// cast is stale once the callee is printed with another type.
    pub fn viewers<'a>(&'a self, callees: impl IntoIterator<Item = &'a (int4, uintb)>) -> BTreeSet<uintb> {
        let sites = callees.into_iter().filter_map(|key| self.sites.get(key)).flatten();
        sites.filter(|site| site.viewed).map(|site| site.caller).collect()
    }

    /// (`callerptr`) Is the statement about the function at `key` made of
    /// pointer-class votes alone?
    pub fn pointers_only(&self, key: (int4, uintb)) -> bool {
        self.stated.get(&key).is_some_and(|s| s.pointers_only)
    }

    /// (`structheadless`) Is the statement about the function at `key` new in
    /// records read past their start and in nothing else?
    pub fn headless_only(&self, key: (int4, uintb)) -> bool {
        self.stated.get(&key).is_some_and(|s| s.headless_only)
    }

    /// (`libctypes`) Is the statement about the function at `key` new in
    /// pointers to libc records the table laid out and in nothing else?
    pub fn libc_only(&self, key: (int4, uintb)) -> bool {
        self.stated.get(&key).is_some_and(|s| s.libc_only)
    }

    /// [`forget_statements_naming`] over the ledger.
    pub fn forget_naming(&mut self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let names_one = |t: &Typed| crate::kuna_protoorder::names_type(&t.ct, names);
        for stated in self.stated.values_mut() {
            if stated.inputs.iter().any(names_one) {
                let inputs: Vec<Typed> = stated.inputs.iter().filter(|t| !names_one(t)).cloned().collect();
                let pointers_only = stated.pointers_only && inputs.iter().any(|t| t.by_class);
                let new_headless = stated.new_headless
                    && inputs.iter().any(|t| crate::kuna_structsynth::points_at_headless_record(&t.ct));
                let headless_only = stated.headless_only && new_headless;
                let libc_only = stated.libc_only;
                *stated = Rc::new(CallerTypes { inputs, pointers_only, new_headless, headless_only, libc_only });
            }
        }
        self.stated.retain(|_, stated| !stated.inputs.is_empty());
    }
}

/// Is `ct` a pointer to a pointer?
fn points_at_a_pointer(ct: &Datatype) -> bool {
    ct.get_ptr_to().is_some_and(|p| p.get_metatype() == type_metatype::TYPE_PTR)
}

/// Is `ct` a pointer to the `go.typedesc` shell (the `internal/abi.Type` base
/// record `gotypes`/`gotypeglobals` interns, named exactly `go.typedesc`)?
///
/// A Go interface value is a two-word `(type, data)` pair, and `&type:T`
/// descriptor-global values -- the type word -- flow into calls to the runtime
/// and stdlib `any`-taking functions (`runtime.gopanic(e any)`,
/// `fmt.(*pp).printArg`, `encoding/binary.Read`, `sync/atomic.(*Value).Store`,
/// `encoding/json.MarshalIndent`). The callee-vote machinery then commits that
/// `go.typedesc *` onto the callee's interface type-word parameter, where the
/// truth is a bare word (the itab/type pointer of an `any`). A `go.typedesc` is
/// a synthesized descriptor shell -- not a value type anything is ever declared
/// as -- so it is provably never a real parameter type, and committing it is
/// always the interface-monomorphization error. (The genuine runtime type
/// `abi.Type`, which reflect/runtime functions legitimately take by pointer, is
/// a different, real type and is untouched: only the literal `go.typedesc`
/// shell is refused.) Measured on the vet corpus: 19 functions commit a
/// `go.typedesc *` parameter, every one wrong, with no legitimate use.
pub(crate) fn is_go_typedesc_pointer(ct: &Datatype) -> bool {
    ct.get_ptr_to().is_some_and(|p| p.get_name() == "go.typedesc")
}

fn key_of(a: &Address) -> Option<(int4, uintb)> {
    Some((a.get_space()?.get_index(), a.get_offset()))
}

/// Is `ct` a pointer a caller commits to: a named record or union that carries
/// its layout, a character, or a pointer to a character pointer? An incomplete
/// shell -- `FILE` as `libctypes` interns it without `glibc` layouts -- is a
/// name and nothing else, so it is not a commitment.
pub fn committed(ct: &Datatype) -> bool {
    if ct.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    let Some(pt) = ct.get_ptr_to() else { return false };
    match pt.get_metatype() {
        type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION => {
            !pt.get_name().is_empty() && !pt.is_incomplete()
        }
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => pt.get_size() == 1 && pt.is_char_print(),
        type_metatype::TYPE_PTR => pt.get_ptr_to().is_some_and(|c| c.get_size() == 1 && c.is_char_print()),
        _ => false,
    }
}

/// Does `ct` say no more about a pointer-width value than that it is one: a
/// pointer to nothing (`void *`, `undefined1 *`), a plain integer of that
/// width, or a record synthesized from one field read, which the callers'
/// record replaces?
pub fn uncommitted(ct: &Datatype, ptr_size: int4) -> bool {
    uncommitted_under(ct, ptr_size, false)
}

/// [`uncommitted`], and with `headless` (`structheadless`) a record
/// synthesized from reads past its start too. What replaces that partial view
/// is a type the callers state from outside the recovery -- a `char **`, a
/// `char *`, a named record -- and never another function's synthesized record,
/// which is one more partial view ([`decide_ledger_under`]).
pub fn uncommitted_under(ct: &Datatype, ptr_size: int4, headless: bool) -> bool {
    match ct.get_metatype() {
        type_metatype::TYPE_PTR => {
            ct.get_ptr_to().is_some_and(|p| {
                matches!(p.get_metatype(), type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN)
            }) || crate::kuna_structsynth::points_at_lone_record(ct)
                || (headless && crate::kuna_structsynth::points_at_headless_record(ct))
        }
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN => {
            ct.get_size() == ptr_size
        }
        _ => false,
    }
}

/// The same type: one factory entry, or the same name and shape all the way
/// down its pointer chain. A layout comparison alone would equate two records
/// that merely have the same size.
pub(crate) fn same_type(a: &Datatype, b: &Datatype) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    match (a.get_ptr_to(), b.get_ptr_to()) {
        (Some(pa), Some(pb)) => a.get_size() == b.get_size() && same_type(&pa, &pb),
        (None, None) => a.get_name() == b.get_name() && a.compare(b, 10).is_ok_and(|c| c == 0),
        _ => false,
    }
}

/// Are `a` and `b` the same pointer chain down to a one-byte character, the
/// sign of that character alone differing (`char *`, `unsigned char *`)?
/// Callers that disagree only there agree on plain `char`.
fn same_but_character_sign(a: &Datatype, b: &Datatype) -> bool {
    match (a.get_ptr_to(), b.get_ptr_to()) {
        (Some(pa), Some(pb)) => a.get_size() == b.get_size() && same_but_character_sign(&pa, &pb),
        (None, None) => [a, b].iter().all(|t| {
            t.get_size() == 1
                && t.is_char_print()
                && matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
        }),
        _ => false,
    }
}

/// Does the pointer chain `ct` end at the target's own `char`?
fn points_at_plain_char(ct: &Datatype) -> bool {
    match ct.get_ptr_to() {
        Some(p) => points_at_plain_char(&p),
        None => ct.get_size() == 1 && ct.is_char_print() && ct.is_core_type(),
    }
}

/// Is `ct`, the type the function input `vn` carries, the one its callers
/// stated for it?
pub fn took_stated_type(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    let Some(stated) = data.kuna_calleevote_inputs() else { return false };
    let Some(v) = data.vbank().get(vn) else { return false };
    v.is_input() && stated.at(v.get_addr(), v.get_size()).is_some_and(|t| same_type(&t.ct, ct))
}

/// Record a finished decompile: every direct call it makes, replacing what an
/// earlier decompile of the same function recorded, and, the first time, the
/// function's own recovered parameters. A redo's parameters carry the votes it
/// took, so the first decompile's stay what every round decides against: each
/// statement then covers every parameter the callers agree on, not only the
/// ones the last redo left untyped.
pub fn record(arch: &mut Architecture, entry: &Address, fd: &mut Funcdata) {
    let Some(me) = key_of(entry) else { return };
    let prove = arch.caller_ptr;
    let own = if arch.kuna_calleevote.own.contains_key(&me) { None } else { own_params(arch, entry, fd) };
    let mut calls: Vec<(Address, CallSite)> = Vec::new();
    for i in 0..fd.num_calls() {
        let (callee, op, storage) = {
            let fc = fd.get_call_specs(i);
            (fc.get_entry_address().clone(), fc.get_op(), fc.final_input_storage().to_vec())
        };
        if callee.is_invalid() {
            continue;
        }
        let Some(o) = fd.obank().get(op) else { continue };
        if o.code() != OpCode::CPUI_CALL {
            continue;
        }
        let at = o.get_addr().get_offset();
        let ins: Vec<Option<VarnodeId>> = (1..o.num_input()).map(|s| o.get_in(s)).collect();
        let mut args = Vec::with_capacity(ins.len());
        let mut viewed = false;
        for (s, vn) in ins.into_iter().enumerate() {
            let (Some(vn), Some((addr, size))) = (vn, storage.get(s).cloned()) else {
                args.push(None);
                continue;
            };
            let before = fd.kuna_view_cast_before(op, s as int4 + 1).cloned();
            viewed |= before.is_some();
            let vn = before
                .as_ref()
                .and_then(|_| fd.vbank().get(vn)?.get_def())
                .and_then(|d| fd.obank().get(d).filter(|o| o.code() == OpCode::CPUI_CAST)?.get_in(0))
                .unwrap_or(vn);
            let ct = before
                .or_else(|| fd.high_get_type(vn))
                .or_else(|| fd.vbank().get(vn).map(|v| Rc::clone(v.get_type())));
            let null = fd.vbank().get(vn).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
            args.push(ct.map(|ct| {
                let frame = points_at_a_pointer(&ct) && crate::kuna_protoorder::addresses_a_frame_object(fd, vn);
                let proven = prove
                    && ct.get_metatype() == type_metatype::TYPE_PTR
                    && crate::kuna_callerptr::provably_a_pointer(fd, vn);
                let made = crate::kuna_ptrptr::introduced(fd, vn, &ct);
                Typed { addr, size, ct, frame, null, proven, by_class: false, made }
            }));
        }
        calls.push((callee, CallSite { caller: me.1, at, args, viewed }));
    }
    let ledger = &mut arch.kuna_calleevote;
    ledger.file_calls(me.1, calls.into_iter().filter_map(|(callee, site)| Some((key_of(&callee)?, site))));
    if let Some(own) = own {
        ledger.own.insert(me, own);
    }
}

/// The function's own recovered parameters, or `None` when nothing may be
/// stated about them: a declared prototype outranks every caller, a variadic's
/// slots are not its parameters, and a hidden or `this` parameter moves the
/// slot numbering.
fn own_params(arch: &Architecture, entry: &Address, fd: &Funcdata) -> Option<Vec<Typed>> {
    if arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
        return None;
    }
    let proto = fd.get_func_proto();
    if !proto.has_store() || proto.is_dotdotdot() || proto.is_input_locked() {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..proto.num_params() {
        let p = proto.get_param(i)?;
        if p.is_hidden_return() || p.is_indirect_storage() || p.is_this_pointer() || p.is_type_locked() {
            return None;
        }
        let addr = p.get_address();
        if addr.is_invalid() || p.get_size() <= 0 {
            return None;
        }
        out.push(Typed {
            addr,
            size: p.get_size(),
            ct: Rc::clone(p.get_type()?),
            frame: false,
            null: false,
            proven: false,
            by_class: false,
            made: false,
        });
    }
    Some(out)
}

/// Decide what the callers of every recorded function state about it.
///
/// `expected` answers, for a function, the addresses of every direct call and
/// tail jump to it from another function, or `None` when its address escapes.
/// A function whose recorded calls are not exactly those states nothing, and
/// neither does a parameter some caller passes anything but the one committed
/// pointer the others pass. A first statement that only repeats the types the
/// function already has (a one-field record its callers pass back to it) is
/// not made, since decompiling it again would change nothing. `printed_by`
/// answers whether the body of any of the functions at the given addresses, as
/// the run holds it now, spells a type name ([`keep_own_records`]). Returns the
/// functions whose statement is new or changed.
pub fn decide(
    arch: &mut Architecture,
    expected: &dyn Fn((int4, uintb)) -> Option<Vec<uintb>>,
    printed_by: &mut dyn FnMut(&[uintb], &str) -> bool,
) -> Vec<(int4, uintb)> {
    let ptr_size = arch.types().get_size_of_pointer();
    let headless = arch.struct_headless.fires();
    let pointers = crate::kuna_callerptr::void_pointer(arch);
    let decided = decide_ledger_with(&arch.kuna_calleevote, ptr_size, headless, pointers.as_ref(), expected);
    let mut changed = Vec::new();
    for (key, mut stated) in decided {
        if keep_own_records(&arch.kuna_calleevote, key, &mut stated, arch.types(), printed_by) {
            let old = arch.kuna_calleevote.stated.get(&key);
            let own = arch.kuna_calleevote.own.get(&key);
            let repeats = |t: &Typed| {
                own.is_some_and(|own| own.iter().any(|p| p.addr == t.addr && p.size == t.size && same_type(&p.ct, &t.ct)))
            };
            if stated.inputs.is_empty()
                || (old.is_none() && stated.inputs.iter().all(repeats))
                || old.is_some_and(|old| same_inputs(old, &stated))
            {
                continue;
            }
        }
        stated.libc_only = new_only_in_libc_layouts(&arch.kuna_calleevote, key, &stated, arch.types());
        arch.kuna_calleevote.stated.insert(key, Rc::new(stated));
        changed.push(key);
    }
    changed
}

/// (`libctypes`) Drop a vote for a pointer to a record the table laid out at a
/// parameter the function's own recovery types as a struct of the program's
/// when a caller's body spells that struct, and say whether one was dropped.
/// Such a caller printed its argument cast to the struct, and if the round does
/// not decompile it again the cast stays against the new prototype, which does
/// not compile: sulogin's `main` hands `sushell` its `passwd` as the `struct_2`
/// `sushell` reads past its start. A caller that printed no cast (dpkg's
/// `secure_remove`, decompiled before `secure_unlink_statted` had a type)
/// passes the record the vote states. Neither counts a caller whose cast is a
/// recorded view of the argument, which the driver decompiles again
/// ([`Ledger::viewers`]).
fn keep_own_records(
    ledger: &Ledger,
    key: (int4, uintb),
    stated: &mut CallerTypes,
    types: &dyn TypeFactory,
    printed_by: &mut dyn FnMut(&[uintb], &str) -> bool,
) -> bool {
    let Some(own) = ledger.own.get(&key) else { return false };
    let viewers = ledger.viewers([&key]);
    let sites = ledger.sites.get(&key).into_iter().flatten().map(|c| c.caller);
    let callers: Vec<uintb> = sites.filter(|c| *c != key.1 && !viewers.contains(c)).collect();
    let before = stated.inputs.len();
    stated.inputs.retain(|t| {
        if t.by_class || !t.ct.get_ptr_to().is_some_and(|r| crate::kuna_libcfit::laid_out(&r, types)) {
            return true;
        }
        let mine = own.iter().find_map(|p| {
            (p.addr == t.addr && p.size == t.size)
                .then(|| p.ct.get_ptr_to())
                .flatten()
                .filter(|r| r.get_metatype() == type_metatype::TYPE_STRUCT)
        });
        mine.is_none_or(|r| !printed_by(&callers, r.get_name()))
    });
    stated.inputs.len() != before
}

/// Do two statements state the same types at the same places?
fn same_inputs(a: &CallerTypes, b: &CallerTypes) -> bool {
    a.inputs.len() == b.inputs.len()
        && a.inputs.iter().zip(&b.inputs).all(|(x, y)| x.addr == y.addr && x.frame == y.frame && same_type(&x.ct, &y.ct))
}

/// (`libctypes`) Is every committed type `stated` holds that the function's
/// own recovery and its previous statement lack a pointer to a record the
/// table laid out? Those votes exist only because `libctypes glibc` made the
/// record a commitment, so the driver charges their redos to a budget of their
/// own and they never take one from a statement the binary would get without
/// the layouts (gpasswd's `commonio_update`, whose callers pass `char **`).
fn new_only_in_libc_layouts(ledger: &Ledger, key: (int4, uintb), stated: &CallerTypes, types: &dyn TypeFactory) -> bool {
    if stated.pointers_only || stated.headless_only {
        return false;
    }
    let own = ledger.own.get(&key);
    let old = ledger.stated.get(&key);
    let repeats = |t: &Typed| {
        own.is_some_and(|own| own.iter().any(|p| p.addr == t.addr && p.size == t.size && same_type(&p.ct, &t.ct)))
            || old.is_some_and(|old| old.inputs.iter().any(|o| o.addr == t.addr && o.frame == t.frame && same_type(&o.ct, &t.ct)))
    };
    let mut new = stated.inputs.iter().filter(|t| !t.by_class && !repeats(t)).peekable();
    new.peek().is_some()
        && new.all(|t| t.ct.get_ptr_to().is_some_and(|r| crate::kuna_libcfit::laid_out(&r, types)))
}

/// [`decide`] over a ledger: the statements that are new or changed.
pub fn decide_ledger(
    ledger: &Ledger,
    ptr_size: int4,
    expected: &dyn Fn((int4, uintb)) -> Option<Vec<uintb>>,
) -> Vec<((int4, uintb), CallerTypes)> {
    decide_ledger_under(ledger, ptr_size, false, expected)
}

/// [`decide_ledger`], with a headless record open to the callers' vote as
/// [`uncommitted_under`] has it.
pub fn decide_ledger_under(
    ledger: &Ledger,
    ptr_size: int4,
    headless: bool,
    expected: &dyn Fn((int4, uintb)) -> Option<Vec<uintb>>,
) -> Vec<((int4, uintb), CallerTypes)> {
    decide_ledger_with(ledger, ptr_size, headless, None, expected)
}

/// [`decide_ledger_under`], and with `pointers` (`callerptr`, the target's
/// `void *`) a pointer-width integer parameter every caller passes some pointer
/// or a null takes a pointer ([`crate::kuna_callerptr::pointer_vote`]).
pub fn decide_ledger_with(
    ledger: &Ledger,
    ptr_size: int4,
    headless: bool,
    pointers: Option<&Rc<Datatype>>,
    expected: &dyn Fn((int4, uintb)) -> Option<Vec<uintb>>,
) -> Vec<((int4, uintb), CallerTypes)> {
    let mut decided: Vec<((int4, uintb), CallerTypes)> = Vec::new();
    let mut keys: Vec<&(int4, uintb)> = ledger.own.keys().collect();
    keys.sort_unstable();
    for key in keys {
        let own = &ledger.own[key];
        if !own.iter().any(|p| uncommitted_under(&p.ct, ptr_size, headless)) {
            continue;
        }
        let trace = trace();
        let Some(mut want) = expected(*key) else {
            if trace { eprintln!("[calleevote] 0x{:x} escapes", key.1); }
            continue;
        };
        let Some(sites) = ledger.sites.get(key) else {
            if trace { eprintln!("[calleevote] 0x{:x} no recorded calls (want {})", key.1, want.len()); }
            continue;
        };
        let sites: Vec<&CallSite> = sites.iter().filter(|s| s.caller != key.1).collect();
        let mut got: Vec<uintb> = sites.iter().map(|s| s.at).collect();
        want.sort_unstable();
        want.dedup();
        got.sort_unstable();
        if got.is_empty() || got != want {
            if trace { eprintln!("[calleevote] 0x{:x} calls differ: recorded {:x?} graph {:x?}", key.1, got, want); }
            continue;
        }
        let mut inputs: Vec<Typed> = Vec::new();
        for (j, p) in own.iter().enumerate() {
            if !uncommitted_under(&p.ct, ptr_size, headless) {
                continue;
            }
            let mut agreed: Option<Rc<Datatype>> = None;
            let mut frame = false;
            let mut made = false;
            let mut mixed = false;
            let all = sites.iter().all(|s| {
                let Some(Some(a)) = s.args.get(j) else { return false };
                if a.addr != p.addr || a.size != p.size || !committed(&a.ct) {
                    return false;
                }
                frame |= a.frame;
                made |= a.made;
                let take = match &agreed {
                    None => Some(true),
                    Some(t) if same_type(t, &a.ct) => Some(false),
                    Some(t) if same_but_character_sign(t, &a.ct) => {
                        mixed = true;
                        Some(points_at_plain_char(&a.ct))
                    }
                    Some(_) => None,
                };
                match take {
                    Some(true) => agreed = Some(Rc::clone(&a.ct)),
                    Some(false) => {}
                    None => return false,
                }
                true
            });
            let all = all && !(mixed && !agreed.as_deref().is_some_and(points_at_plain_char));
            if trace {
                let seen: Vec<String> = sites.iter().map(|s| match s.args.get(j) {
                    Some(Some(a)) => {
                        format!(
                            "{}@{:x}:{}{}{}{}",
                            spell(&a.ct),
                            a.addr.get_offset(),
                            a.size,
                            if a.frame { " frame" } else { "" },
                            if a.null { " null" } else { "" },
                            if a.proven { " proven" } else { "" }
                        )
                    }
                    Some(None) => "unread".into(),
                    None => "absent".into(),
                }).collect();
                eprintln!("[calleevote] 0x{:x} param {j} ({}@{:x}:{}) callers {:?} -> {}", key.1, spell(&p.ct), p.addr.get_offset(), p.size, seen, all && agreed.is_some());
            }
            if let (true, Some(ct)) = (all, agreed) {
                if uncommitted(&p.ct, ptr_size) || crate::kuna_structheadless::gives_a_pointee(&ct) {
                    inputs.push(Typed { addr: p.addr.clone(), size: p.size, ct, frame, null: false, proven: false, by_class: false, made });
                }
            } else if let Some(void_ptr) = pointers {
                if let Some(t) = crate::kuna_callerptr::pointer_vote(&sites, j, p, void_ptr) {
                    inputs.push(t);
                }
            }
        }
        if inputs.is_empty() {
            continue;
        }
        let noop = inputs.iter().all(|t| {
            own.iter().any(|p| p.addr == t.addr && p.size == t.size && same_type(&p.ct, &t.ct))
        });
        if noop && !ledger.stated.contains_key(key) {
            continue;
        }
        let unchanged = ledger.stated.get(key).is_some_and(|old| {
            old.inputs.len() == inputs.len()
                && old.inputs.iter().zip(&inputs).all(|(a, b)| {
                    a.addr == b.addr && a.frame == b.frame && same_type(&a.ct, &b.ct)
                })
        });
        if !unchanged {
            let repeats = |t: &Typed| {
                own.iter().any(|p| p.addr == t.addr && p.size == t.size && same_type(&p.ct, &t.ct))
                    || ledger.stated.get(key).is_some_and(|old| {
                        old.inputs.iter().any(|o| o.addr == t.addr && o.frame == t.frame && same_type(&o.ct, &t.ct))
                    })
            };
            let pointers_only = inputs.iter().any(|t| t.by_class) && inputs.iter().filter(|t| !t.by_class).all(repeats);
            let headless = |t: &Typed| !t.by_class && crate::kuna_structsynth::points_at_headless_record(&t.ct);
            let new_headless = !pointers_only && inputs.iter().any(|t| headless(t) && !repeats(t));
            let headless_only = new_headless && inputs.iter().filter(|t| !t.by_class && !repeats(t)).all(headless);
            decided.push((*key, CallerTypes { inputs, pointers_only, new_headless, headless_only, libc_only: false }));
        }
    }
    decided
}

/// Forget every input statement that names one of `names`, through any depth
/// of pointer: the `structsynth` convergence sweep's superseded structures. The
/// sweep decompiles a function naming one again so that it takes the
/// survivor, and a statement made before the survivor existed would give it
/// the superseded one back. The function's other inputs keep what its callers
/// stated: tar's `exclude_add_pattern_buffer (struct exclude *, char *)` is
/// redone for its record and its callers still pass the buffer as `char *`.
pub fn forget_statements_naming(arch: &mut Architecture, names: &[String]) {
    arch.kuna_calleevote.forget_naming(names);
}

/// A type's name for the trace, pointers spelled through.
fn spell(ct: &Datatype) -> String {
    match ct.get_ptr_to() {
        Some(p) => format!("{} *", spell(&p)),
        None => ct.get_name().to_string(),
    }
}

/// Is the decision trace on (`KUNA_CALLEEVOTE_TRACE=1`)?
pub fn trace() -> bool {
    std::env::var("KUNA_CALLEEVOTE_TRACE").is_ok_and(|v| v != "0" && !v.is_empty())
}

/// Copy onto `data` what its callers stated and whether its callers are all
/// known, before the pipeline runs. It applies after recording stops too: the
/// batch's convergence sweep decompiles a function again and must not drop
/// the vote its body was printed with.
pub fn seed(arch: &Architecture, data: &mut Funcdata) {
    if !arch.calleevote.is_on() {
        return;
    }
    let Some(key) = key_of(data.get_address()) else { return };
    let ledger = &arch.kuna_calleevote;
    if let Some(stated) = ledger.stated.get(&key) {
        data.kuna_set_calleevote_inputs(Some(Rc::clone(stated)));
    }
    if arch.calleevote.fields() && ledger.closed.contains(&key) {
        data.kuna_set_calleevote_closed(true);
    }
}

/// The type every caller passes for the function input `vn`, offered to
/// `Varnode::getLocalType`'s fold in place of `ct`, or `None`.
///
/// Only where the fold so far says no more than "a pointer-width value" and the
/// callee's own uses of the value do not contradict the pointer: the same
/// refusals `protoorder` applies to a callee's vote at a call site, a loaded or
/// stored member that is not one of the record's own included. A pointer to a
/// pointer some caller passes as the address of its own frame object types
/// that one object, so a callee that reaches past it (`cfg_free(&cfg)` reading
/// the members after a `char *` first one) is not taking the object's type.
pub fn input_vote(data: &Funcdata, vn: VarnodeId, ct: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let stated = data.kuna_calleevote_inputs()?;
    let v = data.vbank().get(vn)?;
    if !v.is_input() || v.is_type_lock() {
        return None;
    }
    let want = stated.at(v.get_addr(), v.get_size())?;
    // A `go.typedesc *` vote is the interface type word of an `any` argument
    // mislabeled with the descriptor it points at; it is never a real parameter
    // type, so never monomorphize a parameter to it. See
    // [`is_go_typedesc_pointer`].
    if is_go_typedesc_pointer(&want.ct) {
        return None;
    }
    let ptr_size = data.get_arch().types().map(|t| t.get_size_of_pointer()).unwrap_or(8);
    let open = uncommitted(ct, ptr_size)
        || (uncommitted_under(ct, ptr_size, data.get_arch().struct_headless.fires())
            && crate::kuna_structheadless::gives_a_pointee(&want.ct));
    let refuses = (if want.by_class {
        crate::kuna_callerptr::refuses(data, vn, &want.ct)
    } else {
        crate::kuna_protoorder::input_refuses(data, vn, &want.ct)
    }) || (want.made
        && crate::kuna_ptrptr::received_record(data, &crate::kuna_protoorder::value_family(data, vn), &want.ct));
    if !open || refuses || prints_a_table_as_a_literal(data, vn, &want.ct) {
        return None;
    }
    if want.frame && crate::kuna_protoorder::reaches_past_the_pointee(data, vn, &want.ct) {
        return None;
    }
    Some(Rc::clone(&want.ct))
}

/// How many varnodes [`prints_a_table_as_a_literal`] visits among the
/// addresses a function derives from its input before it gives up and refuses
/// the character pointer: the walk only runs for a `char *` vote, and a value
/// that reaches this many derived values is not one to commit.
const DERIVED_BUDGET: usize = 2048;

/// Would a character pointer `ct` on the function input `vn` print an address
/// constant the function holds as a string literal that is not the object
/// there? The constant takes the `char *` from the value it meets, and the
/// printer renders the readonly bytes up to the first zero as a literal: a
/// table with a zero inside comes out cut short (`return a0 == "\x01\x02";`
/// for a 16-byte table), and the literal is a new object either way. So a
/// character pointer is refused for a value the function merges with a
/// non-zero constant (`if (!s) s = table;`), and for one that it -- or an
/// address it derives from it by adds, pointer arithmetic, copies, casts or
/// merges (`p + i == (long)table`) -- compares with, adds to or subtracts from
/// a constant in read-only memory that is not a string literal kuna recovered
/// (`kuna_charptr::constant_is_string`), or adds the negation of one to
/// (`p - (long)table`). A walk that runs out of [`DERIVED_BUDGET`] refuses too.
pub(crate) fn prints_a_table_as_a_literal(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    if !ct.get_ptr_to().is_some_and(|p| p.get_size() == 1 && p.is_char_print()) {
        return false;
    }
    let family = crate::kuna_protoorder::value_family(data, vn);
    merged_with_a_constant(data, &family) || meets_an_address_constant(data, &family)
}

/// Does some member of `family` take a non-zero constant: copied from one, or
/// the engine's `PTRSUB` off the constant zero?
fn merged_with_a_constant(data: &Funcdata, family: &[VarnodeId]) -> bool {
    let nonzero = |v: Option<VarnodeId>| v.and_then(|v| data.vbank().get(v)).is_some_and(|c| c.is_constant() && c.get_offset() != 0);
    let zero = |v: Option<VarnodeId>| v.and_then(|v| data.vbank().get(v)).is_some_and(|c| c.is_constant() && c.get_offset() == 0);
    family.iter().any(|&v| {
        let Some(def) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else {
            return false;
        };
        match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => nonzero(def.get_in(0)),
            OpCode::CPUI_PTRSUB => zero(def.get_in(0)) && nonzero(def.get_in(1)),
            _ => false,
        }
    })
}

/// Is the constant `off` of `size` bytes, read at `op`, an address in
/// read-only memory -- what the printer renders as a literal -- that is not a
/// string literal kuna recovered?
fn table_address(data: &Funcdata, op: crate::context::OpId, off: uintb, size: int4) -> bool {
    let glb = data.get_arch();
    let Some(spc) = glb.manage().get_default_data_space() else { return false };
    if off < spc.get_pointer_lower_bound() || off > spc.get_pointer_upper_bound() {
        return false;
    }
    if crate::p5_types::kuna_charptr::value_is_string(data, op, off, size) {
        return false;
    }
    let Some(point) = data.obank().get(op).map(|o| o.get_addr().clone()) else { return false };
    let mut full = 0;
    glb.resolve_constant(spc, off, size, &point, &mut full).ok().filter(|a| !a.is_invalid()).is_some_and(|ram| {
        glb.query_global_properties(&ram, 1, &Address::new_invalid()) & crate::varnode::varnode_flags::readonly != 0
    })
}

/// Is a member of `family`, or an address derived from one, compared with,
/// added to or subtracted from a [`table_address`] constant, directly or as
/// the engine's `PTRSUB` off the constant zero, or added to the negation of
/// one? A difference of two pointers is a number, so the walk does not follow
/// one. Running out of [`DERIVED_BUDGET`] answers yes.
fn meets_an_address_constant(data: &Funcdata, family: &[VarnodeId]) -> bool {
    let constant_of = |other: Option<VarnodeId>| -> Option<(uintb, int4)> {
        let node = other.and_then(|o| data.vbank().get(o))?;
        let c = if node.is_constant() {
            node
        } else {
            node.get_def()
                .and_then(|d| data.obank().get(d))
                .filter(|o| o.code() == OpCode::CPUI_PTRSUB)
                .filter(|o| o.get_in(0).and_then(|b| data.vbank().get(b)).is_some_and(|b| b.is_constant() && b.get_offset() == 0))
                .and_then(|o| o.get_in(1))
                .and_then(|c| data.vbank().get(c))
                .filter(|c| c.is_constant())?
        };
        Some((c.get_offset(), c.get_size()))
    };
    let mut seen: HashSet<VarnodeId> = family.iter().copied().collect();
    let mut work: Vec<VarnodeId> = family.to_vec();
    while let Some(v) = work.pop() {
        if seen.len() > DERIVED_BUDGET {
            return true;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(o) = data.obank().get(r) else { continue };
            let other = if o.get_in(0) == Some(v) { o.get_in(1) } else { o.get_in(0) };
            let meets = |negated: bool| {
                constant_of(other).is_some_and(|(off, size)| {
                    table_address(data, r, off, size)
                        || (negated && table_address(data, r, off.wrapping_neg() & kuna_base::address::calc_mask(size), size))
                })
            };
            let carries = match o.code() {
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_SLESSEQUAL => {
                    if meets(false) {
                        return true;
                    }
                    false
                }
                OpCode::CPUI_INT_ADD => {
                    if meets(true) {
                        return true;
                    }
                    true
                }
                OpCode::CPUI_INT_SUB => {
                    if meets(false) {
                        return true;
                    }
                    o.get_in(0) == Some(v) && other.and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant())
                }
                OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INDIRECT => o.get_in(0) == Some(v),
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                _ => false,
            };
            if !carries {
                continue;
            }
            if let Some(out) = o.get_out() {
                if seen.insert(out) {
                    work.push(out);
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
