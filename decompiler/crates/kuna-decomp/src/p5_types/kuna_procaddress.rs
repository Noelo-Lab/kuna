//! (kuna `wintypes`) What `GetProcAddress(h,"Name")` returns: a pointer to the
//! API the table declares under `Name`.
//!
//! The SDK declares the result `FARPROC`, a pointer to a function of no stated
//! parameters, so a call through the variable that holds it has no prototype:
//! on x86 the arguments pushed for it stay behind as stores to locals, and the
//! bytes the callee pops are unknown, which leaves return addresses in the
//! frame (`v38 = (void *)0x401902`). Where the name is a literal the table
//! declares, the call's result is typed as a pointer to that declaration
//! ([`output_type`]), and the variable takes the API's name through the
//! library naming pass (`kuna_libcnames`). `FARPROC` is `void *` in the
//! table, so the assignment needs no cast. A call through it takes the
//! declaration, purge included, while its trials are still open
//! ([`declare_early`], from `ActionActiveParam`), so its stack arguments are
//! found on the first pass. Types arrive only after the trials close, so
//! `ActionDeindirect` giving it later would have to restart the function; it
//! still does for a target the early walk does not follow, unless only memory
//! typed that target ([`typed_by_memory`]).
//!
//! The type is declined where it could be wrong:
//! - the name is not a literal in read-only memory (an ordinal, a computed
//!   string, a writable one the program may rewrite);
//! - a value or a storage location the result reaches also holds the result
//!   of a `GetProcAddress` for another name: one variable, two prototypes;
//!   the function's return value counts as one location;
//! - the result is kept in a global, which other functions read;
//! - arithmetic is done on the result (`p + 5` skips into the API): the
//!   result keeps `FARPROC`, though a call through it unchanged is declared;
//! - the module handle comes from `LoadLibrary`/`GetModuleHandle` of a
//!   literal library that does not export the name as the SDK declares it,
//!   or of `NULL`, the image itself.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{Datatype, TypeFactory};
use crate::fspec::{Containment, FuncCallSpecs, FuncProto, PrototypePieces, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::funcdata_varnode::op_iop_decode;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};

/// The table's declaration of the API `name` for an image of the language
/// `archid`, and whether it is `__cdecl`.
pub type Prototype = fn(name: &str, archid: &str, types: &dyn TypeFactory, word_size: uint4) -> Option<(PrototypePieces, bool)>;

/// Whether the library `dll` (a file name, `kernel32.dll`, or its stem) exports
/// `name` as the SDK declares it; `None` when the table does not cover it.
pub type Exports = fn(name: &str, dll: &str) -> Option<bool>;

/// The table, as one function's decompile reads it.
pub struct SdkApi {
    pub prototype: Prototype,
    pub exports: Exports,
    pub archid: String,
    pub word_size: uint4,
    /// The pointer type built for each name, `None` for one the table refuses.
    built: RefCell<FxHashMap<String, Option<Rc<Datatype>>>>,
    /// The (space, offset) of each callee declared as the table's
    /// `GetProcAddress`.
    resolvers: OnceCell<Vec<(int4, u64)>>,
    /// The answers of [`Exports`], by name and library.
    exported: RefCell<FxHashMap<(String, String), Option<bool>>>,
}

impl SdkApi {
    pub fn new(prototype: Prototype, exports: Exports, archid: String, word_size: uint4) -> SdkApi {
        SdkApi {
            prototype,
            exports,
            archid,
            word_size,
            built: RefCell::new(FxHashMap::default()),
            resolvers: OnceCell::new(),
            exported: RefCell::new(FxHashMap::default()),
        }
    }

    /// [`Exports`], asked once per name and library.
    fn exports(&self, name: &str, dll: &str) -> Option<bool> {
        let key = (name.to_string(), dll.to_string());
        if let Some(&known) = self.exported.borrow().get(&key) {
            return known;
        }
        let known = (self.exports)(name, dll);
        self.exported.borrow_mut().insert(key, known);
        known
    }

    /// Is the callee at `entry` the table's `GetProcAddress`?
    fn resolves(&self, fd: &Funcdata, entry: &Address) -> bool {
        let resolvers = self.resolvers.get_or_init(|| {
            let protos = &fd.get_arch().callee_protos;
            protos
                .iter()
                .filter(|(_, _, p)| p.kuna_library_table && p.name == "GetProcAddress" && p.intypes.len() == 2)
                .map(|(space, offset, _)| (*space, *offset))
                .collect()
        });
        entry.get_space().is_some_and(|space| resolvers.contains(&(space.get_index(), entry.get_offset())))
    }

    /// A pointer to the declaration of `name`, built once.
    fn pointer(&self, types: &dyn TypeFactory, name: &str) -> Option<Rc<Datatype>> {
        if let Some(done) = self.built.borrow().get(name) {
            return done.clone();
        }
        let built = (self.prototype)(name, &self.archid, types, self.word_size).and_then(|(pieces, cdecl)| {
            let code = if cdecl {
                types.get_type_code_proto_named(&pieces, "__cdecl")
            } else {
                types.get_type_code_proto(&pieces)
            };
            types.get_type_pointer(types.get_size_of_pointer(), code.ok()?, self.word_size).ok()
        });
        self.built.borrow_mut().insert(name.to_string(), built.clone());
        built
    }
}

/// The names a `GetProcAddress` result may take, interned for the naming pass.
fn intern(name: &str) -> &'static str {
    thread_local! {
        static NAMES: RefCell<FxHashSet<&'static str>> = RefCell::new(FxHashSet::default());
    }
    NAMES.with(|names| {
        if let Some(&held) = names.borrow().get(name) {
            return held;
        }
        let held: &'static str = Box::leak(name.to_string().into_boxed_str());
        names.borrow_mut().insert(held);
        held
    })
}

/// Is `fc` a call to the `GetProcAddress` the load declared from the table?
fn is_get_proc_address(fd: &Funcdata, sdk: &SdkApi, fc: &FuncCallSpecs) -> bool {
    fd.obank().get(fc.get_op()).is_some_and(|o| o.code() == OpCode::CPUI_CALL && o.num_input() == 3)
        && sdk.resolves(fd, fc.get_entry_address())
}

/// The value `vn` is, through copies and casts: a constant's, or the address
/// of a global the printer spells as one (`PTRSUB(0,#addr)`).
fn constant(fd: &Funcdata, mut vn: VarnodeId) -> Option<u64> {
    for _ in 0..4 {
        let v = fd.vbank().get(vn)?;
        if v.is_constant() {
            return Some(v.get_offset());
        }
        let def = fd.obank().get(v.get_def()?)?;
        match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => vn = def.get_in(0)?,
            OpCode::CPUI_PTRSUB => {
                let base = fd.vbank().get(def.get_in(0)?)?;
                let offset = fd.vbank().get(def.get_in(1)?)?;
                return (base.is_constant() && offset.is_constant())
                    .then(|| base.get_offset().wrapping_add(offset.get_offset()));
            }
            _ => return None,
        }
    }
    None
}

/// The text spelled at `addr` of the image, in bytes of `wide` width, up to
/// its terminator: visible ASCII, and spaces where `path` (a file name such
/// as `C:\Program Files\x.dll`).
fn literal(fd: &Funcdata, addr: u64, wide: bool, path: bool) -> Option<String> {
    let arch = fd.get_arch();
    let space = arch.manage.get_default_data_space()?;
    let loader = arch.loader.as_ref()?;
    let mut image = loader.try_borrow_mut().ok()?;
    let width = if wide { 2 } else { 1 };
    let mut bytes = [0u8; 2 * 264];
    let bytes = &mut bytes[..width * if path { 264 } else { 128 }];
    image.load_fill(bytes, &Address::new(Rc::clone(space), addr)).ok()?;
    let mut out = String::new();
    for unit in bytes.chunks(width) {
        let c = if wide { u16::from_le_bytes([unit[0], unit[1]]) } else { u16::from(unit[0]) };
        if c == 0 {
            return (!out.is_empty()).then_some(out);
        }
        let c = char::from_u32(u32::from(c)).filter(|c| c.is_ascii_graphic() || (path && *c == ' '))?;
        out.push(c);
    }
    None
}

/// Is the `size` bytes at `addr` of the image read-only, so that what the
/// program reads there at run time is what the image holds?
fn read_only(fd: &Funcdata, addr: u64, size: usize) -> bool {
    let arch = fd.get_arch();
    let Some(space) = arch.manage.get_default_data_space() else { return false };
    let at = Address::new(Rc::clone(space), addr);
    let size = int4::try_from(size).unwrap_or(int4::MAX);
    arch.query_global_properties(&at, size, &Address::new_invalid()) & crate::varnode::varnode_flags::readonly != 0
}

/// The API `GetProcAddress` call `op` asks for: a literal the table declares,
/// in read-only memory (a writable name may be rewritten before the call).
fn asked(fd: &Funcdata, op: OpId) -> Option<String> {
    let addr = constant(fd, fd.obank().get(op)?.get_in(2)?)?;
    let name = literal(fd, addr, false, false)?;
    let mut chars = name.chars();
    let identifier = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    (identifier && read_only(fd, addr, name.len() + 1)).then_some(name)
}

/// Where a `GetProcAddress` result goes: the values it reaches through
/// copies, casts and joins, and the frame and register locations of those
/// kept in storage ([`RETURNED`] for the function's return value).
struct Reach {
    values: Vec<VarnodeId>,
    stored: Vec<(i32, u64)>,
    /// Whether one is a global, which other functions read as they type it.
    global: bool,
    /// Whether arithmetic is done on one (`p + 5`, `p ^ key`): what that
    /// computes is no pointer to the API.
    adjusted: bool,
}

/// The location [`Reach::stored`] lists for the function's return value: a
/// caller reads two names' results returned from one function as one value.
const RETURNED: (i32, u64) = (-1, 0);

/// How many values a result may reach before it is followed no further.
const REACH: usize = 1024;

/// Where the result of `op` goes; `None` past [`REACH`] values.
fn reach(fd: &Funcdata, op: OpId) -> Option<Reach> {
    // Most results reach a few dozen values: size for that once.
    let mut out = Reach { values: Vec::with_capacity(64), stored: Vec::new(), global: false, adjusted: false };
    let mut seen = FxHashSet::with_capacity_and_hasher(64, Default::default());
    let mut work = results(fd, op);
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        out.values.push(vn);
        if out.values.len() > REACH {
            return None;
        }
        let Some(v) = fd.vbank().get(vn) else { continue };
        out.global |= v.is_persist();
        if v.is_addr_tied() {
            if let Some(space) = v.get_addr().get_space() {
                let at = (space.get_index(), v.get_offset());
                if !out.stored.contains(&at) {
                    out.stored.push(at);
                }
            }
        }
        for d in v.descend_iter() {
            let Some(o) = fd.obank().get(d) else { continue };
            match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
                    work.extend(o.get_out());
                }
                OpCode::CPUI_RETURN => {
                    if !out.stored.contains(&RETURNED) {
                        out.stored.push(RETURNED);
                    }
                }
                OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_RIGHT
                | OpCode::CPUI_INT_SRIGHT
                | OpCode::CPUI_INT_NEGATE
                | OpCode::CPUI_INT_2COMP => out.adjusted = true,
                _ => {}
            }
        }
    }
    Some(out)
}

/// The values the result of call `op` starts as: its output, or, before the
/// call's output is recovered, what the call creates in the storage it
/// returns in.
fn results(fd: &Funcdata, op: OpId) -> Vec<VarnodeId> {
    let Some(o) = fd.obank().get(op) else { return Vec::new() };
    if let Some(out) = o.get_out() {
        return vec![out];
    }
    let (Some(block), Some(index)) = (o.get_parent(), fd.get_call_specs_index(op)) else { return Vec::new() };
    let proto = fd.get_call_specs(index).proto();
    let pointer = fd.get_arch().types().map_or(0, |types| types.get_size_of_pointer());
    fd.bb_ops(block)
        .into_iter()
        .filter_map(|q| {
            let q = fd.obank().get(q).filter(|q| q.is_indirect_creation())?;
            let iop = fd.vbank().get(q.get_in(1)?)?;
            let created = q.get_out()?;
            let v = fd.vbank().get(created)?;
            (op_iop_decode(iop.get_offset()) == op
                && v.get_size() == pointer
                && proto.characterize_as_output(v.get_addr(), v.get_size()) == Containment::ContainsJustified)
                .then_some(created)
        })
        .collect()
}

/// The op that defines `vn`: for a value a call creates in the storage it
/// returns in, before its output is recovered ([`results`]), the call; `None`
/// for another value a call creates, an input or a constant.
fn source(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    let def = fd.vbank().get(vn)?.get_def()?;
    let o = fd.obank().get(def)?;
    if !o.is_indirect_creation() {
        return Some(def);
    }
    let call = op_iop_decode(fd.vbank().get(o.get_in(1)?)?.get_offset());
    results(fd, call).contains(&vn).then_some(call)
}

/// The libraries a module handle is of, where `vn` is the result of
/// `LoadLibrary`/`GetModuleHandle` of a literal: their file names, lower case
/// and without a directory; `""` for `GetModuleHandle(NULL)`, the image.
fn libraries(fd: &Funcdata, vn: VarnodeId) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = FxHashSet::default();
    let mut work = vec![vn];
    while let Some(vn) = work.pop() {
        if seen.len() >= REACH || !seen.insert(vn) {
            continue;
        }
        let Some((d, o)) = source(fd, vn).and_then(|d| fd.obank().get(d).map(|o| (d, o))) else {
            continue;
        };
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => {
                work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)));
            }
            OpCode::CPUI_INDIRECT => work.extend(o.get_in(0)),
            OpCode::CPUI_CALL => {
                let Some(index) = fd.get_call_specs_index(d) else { continue };
                let entry = fd.get_call_specs(index).get_entry_address();
                let Some((callee, _)) = fd.get_arch().callee_library_declaration(entry) else { continue };
                let wide = match callee {
                    "LoadLibraryA" | "LoadLibraryExA" | "GetModuleHandleA" => false,
                    "LoadLibraryW" | "LoadLibraryExW" | "GetModuleHandleW" => true,
                    _ => continue,
                };
                let Some(at) = o.get_in(1).and_then(|n| constant(fd, n)) else { continue };
                if at == 0 {
                    found.push(String::new());
                    continue;
                }
                let Some(file) = literal(fd, at, wide, true) else { continue };
                let file = file.to_ascii_lowercase();
                found.push(file.rsplit(['\\', '/']).next().unwrap_or(&file).to_string());
            }
            _ => {}
        }
    }
    found
}

/// The API `GetProcAddress` call `op` returns a pointer to, where a call
/// through its result may be declared so: a literal the table declares, kept
/// in no global and in no value or location another name's result also
/// reaches (the function's return value included), from a module that
/// exports it as the SDK declares it.
pub fn requested(fd: &Funcdata, op: OpId) -> Option<&'static str> {
    resolve(fd, op, false)
}

/// As [`requested`], where the result itself may be typed and named as the
/// API: also no arithmetic is done on it. Asked only once the rules have run:
/// before them a test of the result (`test eax,eax`) is an AND.
pub fn typed(fd: &Funcdata, op: OpId) -> Option<&'static str> {
    resolve(fd, op, true)
}

fn resolve(fd: &Funcdata, op: OpId, typed: bool) -> Option<&'static str> {
    let sdk = fd.get_arch().sdk_api.as_ref()?;
    let calls = (0..fd.num_calls()).map(|i| fd.get_call_specs(i));
    if !calls.clone().find(|fc| fc.get_op() == op).is_some_and(|fc| is_get_proc_address(fd, sdk, fc)) {
        return None;
    }
    let name = asked(fd, op)?;
    sdk.pointer(fd.get_arch().types()?, &name)?;
    let module = fd.obank().get(op)?.get_in(1)?;
    if libraries(fd, module).iter().any(|dll| sdk.exports(&name, dll) != Some(true)) {
        return None;
    }
    let mut mine = reach(fd, op).filter(|r| !r.global && !(typed && r.adjusted))?;
    mine.values.sort_unstable();
    mine.stored.sort_unstable();
    for fc in calls {
        let other = fc.get_op();
        if other == op || !is_get_proc_address(fd, sdk, fc) || asked(fd, other).as_deref() == Some(&name) {
            continue;
        }
        let shared = reach(fd, other).is_none_or(|r| {
            r.values.iter().any(|v| mine.values.binary_search(v).is_ok())
                || r.stored.iter().any(|s| mine.stored.binary_search(s).is_ok())
        });
        if shared {
            return None;
        }
    }
    Some(intern(&name))
}

/// The prototype of `code` with the bytes its callee pops, where `code` is
/// an API's declaration a `GetProcAddress` result points to and its calling
/// convention leaves them to the parameters (`__stdcall` on x86).
pub fn with_purge(fd: &Funcdata, code: &Rc<Datatype>, proto: &Rc<FuncProto>) -> Option<Rc<FuncProto>> {
    if proto.get_extra_pop() != EXTRAPOP_UNKNOWN || !proto.is_input_locked() {
        return None;
    }
    if !declares(fd, code) {
        return None;
    }
    let mut purged = FuncProto::new();
    purged.copy(proto);
    purged.resolve_extra_pop();
    (purged.get_extra_pop() != EXTRAPOP_UNKNOWN).then(|| Rc::new(purged))
}

/// Is `code` an API's declaration a `GetProcAddress` result is typed to point to?
fn declares(fd: &Funcdata, code: &Rc<Datatype>) -> bool {
    let Some(sdk) = fd.get_arch().sdk_api.as_ref() else { return false };
    let built = sdk.built.borrow();
    built.values().flatten().any(|p| p.get_ptr_to().is_some_and(|c| Rc::ptr_eq(&c, code)))
}

/// Whether a call through `vn`, typed as a pointer to `code`, an API's
/// declaration ([`declares`]), has that type only from memory: no value `vn`
/// may hold is the result of a `GetProcAddress` for an API declared so, and
/// one is read from memory, which is typed by what is stored there first (a
/// table of two APIs' pointers read at a computed index). Such a call keeps
/// the inputs it has. A value that is such a result on some path makes the
/// call that API's on every path, as it must be for the program to work.
pub fn typed_by_memory(fd: &Funcdata, vn: VarnodeId, code: &Rc<Datatype>) -> bool {
    if !declares(fd, code) {
        return false;
    }
    let mut memory = false;
    let mut seen = FxHashSet::default();
    let mut work = vec![vn];
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        if seen.len() > REACH {
            return false;
        }
        let Some(def) = source(fd, vn) else { continue };
        let Some(o) = fd.obank().get(def) else { continue };
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => work.extend(o.get_in(0)),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..o.num_input()).filter_map(|i| o.get_in(i))),
            OpCode::CPUI_CALL => {
                let declared = requested(fd, def).and_then(|name| {
                    let types = fd.get_arch().types()?;
                    fd.get_arch().sdk_api.as_ref()?.pointer(types, name)?.get_ptr_to()
                });
                if declared.is_some_and(|c| Rc::ptr_eq(&c, code)) {
                    return false;
                }
            }
            OpCode::CPUI_LOAD => memory = true,
            _ => {}
        }
    }
    memory
}

/// The type of the result of `op`, where it is a `GetProcAddress` the table
/// says the pointer of: [`typed`].
pub fn output_type(fd: &Funcdata, op: OpId) -> Option<Rc<Datatype>> {
    let name = typed(fd, op)?;
    let pointer = fd.get_arch().sdk_api.as_ref()?.pointer(fd.get_arch().types()?, name)?;
    let out = fd.vbank().get(fd.obank().get(op)?.get_out()?)?;
    (out.get_size() == pointer.get_size()).then_some(pointer)
}

/// The API a call through `vn` reaches, where every value `vn` may hold is
/// the result of a `GetProcAddress` [`requested`] for that one name.
fn target(fd: &Funcdata, vn: VarnodeId) -> Option<&'static str> {
    let mut name = None;
    let mut seen = FxHashSet::default();
    let mut work = vec![vn];
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        if seen.len() > REACH {
            return None;
        }
        let def = source(fd, vn)?;
        let o = fd.obank().get(def)?;
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => work.push(o.get_in(0)?),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..o.num_input()).filter_map(|i| o.get_in(i))),
            OpCode::CPUI_CALL => {
                let asked = requested(fd, def)?;
                if name.is_some_and(|n| n != asked) {
                    return None;
                }
                name = Some(asked);
            }
            _ => return None,
        }
    }
    name
}

/// Give each indirect call whose inputs are still being recovered, and whose
/// target is a `GetProcAddress` result [`requested`] for an API, the API's
/// declaration now, as `ActionDeindirect` would once types are known: while
/// the call's trials are open its stack arguments transfer, where later they
/// are gone and the function restarts. Returns how many calls it declared.
pub fn declare_early(fd: &mut Funcdata) -> int4 {
    let Some(sdk) = fd.get_arch().sdk_api.clone() else { return 0 };
    let mut count = 0;
    for i in 0..fd.num_calls() {
        let fc = fd.get_call_specs(i);
        if !fc.is_input_active() || fc.is_input_locked() {
            continue;
        }
        let op = fc.get_op();
        let Some(callee) = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALLIND).and_then(|o| o.get_in(0)) else {
            continue;
        };
        let Some(name) = target(fd, callee) else { continue };
        let Some(code) = fd.get_arch().types().and_then(|types| sdk.pointer(types, name)).and_then(|p| p.get_ptr_to()) else {
            continue;
        };
        let Some(proto) = code.get_code_prototype().cloned().and_then(|p| crate::kuna_typedcallabi::admit(fd, p)) else {
            continue;
        };
        let purged = with_purge(fd, &code, &proto);
        let proto = purged.clone().unwrap_or(proto);
        let mut fc = fd.replace_call_specs(i);
        let misread = purged.as_ref().is_some_and(|p| {
            let read = fc.get_effective_extra_pop();
            fc.get_extra_pop() == EXTRAPOP_UNKNOWN && read != EXTRAPOP_UNKNOWN && read != p.get_extra_pop()
        });
        let mut restartlog = crate::kuna_restartlog::RestartLog::new();
        let result = fc.force_set(fd, &proto, &mut restartlog);
        if misread {
            fd.set_restart_pending(true);
        }
        fd.restore_call_specs_at(i, fc);
        if result.is_ok() {
            count += 1;
        }
    }
    count
}
