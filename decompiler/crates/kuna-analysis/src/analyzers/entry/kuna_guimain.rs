//! (kuna) `pemain`, decoded half: `WinMain`, `wWinMain` and `DllMain` named by the
//! arguments the image's own C runtime startup passes them (P1 program prep).
//!
//! [`super::kuna_pemain`] names the user entry where the runtime leaves a name to
//! go by. The startups of the MSVC runtimes before `__ImageBase`, and of the
//! compilers that copy them, name nothing, but they pass their user entry
//! arguments only a startup computes:
//!
//! ```text
//!   exit(WinMain(GetModuleHandleA(NULL), NULL, command_line,
//!                si.dwFlags & STARTF_USESHOWWINDOW ? si.wShowWindow : SW_SHOWDEFAULT))
//!   retcode = DllMain(hDllHandle, dwReason, lpreserved)  beside _CRT_INIT and _pRawDllMain
//! ```
//!
//! The pass reads i386 images; the x86-64 runtimes pass `&__ImageBase` instead.
//! The code at the entry point is decoded, and what each register and frame slot
//! may hold ([`Atom`]) is carried through it to a fixed point, joining at every
//! merge. A claim needs every one of:
//!
//! - **`WinMain`** (a GUI-subsystem program, not a DLL): the one image function
//!   that the calls whose first argument is only what `GetModuleHandleA`/`W`
//!   returned for a null name, whose second is only null and whose fourth is
//!   `STARTUPINFO.wShowWindow` as `GetStartupInfoA`/`W` filled it (or that or
//!   `SW_SHOWDEFAULT`) reach directly, whose result a later call takes as its first
//!   argument (an image function, or an import spelled `exit`). The image imports
//!   one family of command-line routines, `_acmdln`/`GetCommandLineA` for `WinMain`
//!   or `_wcmdln`/`GetCommandLineW` for `wWinMain`; both or neither refuses.
//! - **`DllMain`** (a DLL): in the entry point's code, or in the one function it
//!   hands its three arguments to, an indirect call through a data word with those
//!   arguments (`_pRawDllMain`), at least two image functions called with exactly
//!   them, and exactly one of those whose result the code may return.
//! - Every return the callee's code reaches releases the bytes its `__stdcall`
//!   declaration states (`ret 0x10`, `ret 0xc`), and it has one.
//!
//! The machine assumes what compiled code does: a callee keeps `ebx`, `esi`,
//! `edi` and `ebp`, writes its caller's frame only through an address it is passed
//! and in its own argument slots, and paths meet at one stack depth. A short image
//! routine that calls nothing (`_SEH_prolog`, `_chkstk`) runs in place; another
//! image function releases what its returns state; after any other call the stack
//! pointer is counted from a fresh base, lined up with the other side at the next
//! merge. An instruction that branches inside itself falls through. Anything it
//! cannot follow is unknown, and an unknown argument refuses the claim.
//!
//! The refusals of `pemain` apply as well: a callee outside every executable
//! section or at an import, a callee that carries a function symbol (COFF symbol,
//! export), and an image that already has a symbol spelled with the name.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{PcodeEmit, Translate};
use object::read::{Object, ObjectSection, ObjectSymbol};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

use super::{executable_sections, existing_function_addrs, in_executable_section};

/// (kuna) The decoded half of the PE user-entry naming (`pemain`).
pub struct GuiMainPass;

impl AnalysisPass for GuiMainPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "pemain"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        if let Some(code_space) = ctx.arch.manage().get_default_code_space() {
            if let Some((vma, name)) =
                gui_main(ctx.file, ctx.bytes, ctx.arch.translate(), code_space)
            {
                out.entries.push(vma);
                out.entry_names.push((vma, name.to_string()));
            }
        }
        out
    }
}

/// The most instructions one function's walk reads, counting each again when a
/// merge changes what it starts with.
const MAX_STEPS: usize = 20_000;
/// The most distinct instructions in one walk.
const MAX_INSNS: usize = 4096;
/// The most things one value may be before it is only unknown.
const MAX_ATOMS: usize = 6;
/// The most instructions of a routine the walk runs in place.
const MAX_LEAF: usize = 64;
/// The bytes above a call's stack pointer taken as its argument slots.
const ARG_WINDOW: i64 = 0x40;

const IMAGE_FILE_DLL: u16 = 0x2000;
const SUBSYSTEM_GUI: u16 = 2;
/// `SW_SHOWDEFAULT`.
const SHOW_DEFAULT: u64 = 10;
/// `sizeof(STARTUPINFOA)` and the offset of its `wShowWindow`.
const STARTUPINFO_SIZE: i64 = 0x44;
const SHOW_WINDOW: i64 = 0x30;

/// The user entry the startup's arguments show, once every refusal is applied.
pub(crate) fn gui_main(
    file: &object::File,
    bytes: &[u8],
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
) -> Option<(u64, &'static str)> {
    if file.format() != object::BinaryFormat::Pe {
        return None;
    }
    // The x86-64 runtimes pass `&__ImageBase`, not a module handle.
    if file.architecture() != object::Architecture::I386 {
        return None;
    }
    let (characteristics, subsystem) = pe_header(bytes)?;
    let imports: Vec<(u64, String)> = crate::loader::format::resolve_imports(file, bytes)
        .into_iter()
        .map(|s| (s.addr, String::from_utf8_lossy(&s.name).into_owned()))
        .collect();
    let named = |n: &str| imports.iter().any(|(_, i)| i == n);
    let dll = characteristics & IMAGE_FILE_DLL != 0;
    let name = if dll {
        "DllMain"
    } else if subsystem == SUBSYSTEM_GUI
        && (named("GetModuleHandleA") || named("GetModuleHandleW"))
        && (named("GetStartupInfoA") || named("GetStartupInfoW"))
    {
        let narrow = named("_acmdln") || named("GetCommandLineA");
        let wide_line = named("_wcmdln") || named("GetCommandLineW");
        match (narrow, wide_line) {
            (true, false) => "WinMain",
            (false, true) => "wWinMain",
            _ => return None,
        }
    } else {
        return None;
    };

    let execs = executable_sections(file);
    let mut import_slots: Vec<u64> = imports.iter().map(|(a, _)| *a).collect();
    import_slots.sort_unstable();
    import_slots.dedup();
    let data = |at: u64| {
        !in_executable_section(&execs, at)
            && file
                .sections()
                .any(|s| s.address() <= at && at < s.address().saturating_add(s.size()))
    };
    let code = Code::new(
        translate,
        code_space,
        &execs,
        &imports,
        &import_slots,
        &data,
    )?;
    let entry = file.entry();
    let target = if dll {
        code.dll_main(entry)?
    } else {
        code.win_main(entry)?
    };

    if !code.local(target) {
        return None;
    }
    if existing_function_addrs(file, bytes)
        .binary_search(&target)
        .is_ok()
    {
        return None;
    }
    if file
        .symbols()
        .chain(file.dynamic_symbols())
        .any(|s| s.name() == Ok(name))
    {
        return None;
    }
    if let Ok(exports) = file.exports() {
        if exports.iter().any(|e| e.name() == name.as_bytes()) {
            return None;
        }
    }
    Some((target, name))
}

/// `(Characteristics, Subsystem)` from the PE headers.
fn pe_header(bytes: &[u8]) -> Option<(u16, u16)> {
    let word = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let pe = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if bytes.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    // The optional header follows the 20-byte file header; Subsystem is at 0x44 in
    // both the PE32 and the PE32+ layout.
    Some((word(pe + 0x16)?, word(pe + 0x18 + 0x44)?))
}

/// One thing a value may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Atom {
    Const(u64),
    /// A frame address: the stack pointer at the start of the walk or after the
    /// call at this address (an epoch), plus an offset.
    Stack(u64, i64),
    /// What `GetModuleHandleA`/`W` returned for a null name.
    Module,
    /// `wShowWindow` of the record `GetStartupInfoA`/`W` filled.
    ShowWindow,
    /// A 32-bit read whose low half is `wShowWindow`.
    ShowWindowWord,
    /// The result of the call at this address.
    Ret(u64),
    /// The function an import slot holds.
    Import(u64),
    /// A pointer-width word read from this data address.
    Global(u64),
    /// The walked function's own argument.
    Param(u8),
    /// An address in another segment (`fs:[0]`), never in the frame.
    Segment,
    Unknown,
}

/// What a value may be: a short sorted set. [`Atom::Unknown`] is one member, so
/// the others it may also be survive a merge with something not followed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Val(Vec<Atom>);

impl Val {
    fn one(atom: Atom) -> Val {
        Val(vec![atom])
    }

    fn unknown() -> Val {
        Val::one(Atom::Unknown)
    }

    fn from_atoms(mut atoms: Vec<Atom>) -> Val {
        atoms.sort_unstable();
        atoms.dedup();
        if atoms.len() > MAX_ATOMS || atoms.is_empty() {
            return Val::unknown();
        }
        Val(atoms)
    }

    fn join(&self, other: &Val) -> Val {
        Val::from_atoms(self.0.iter().chain(&other.0).copied().collect())
    }

    /// The one thing it is, when it is only that.
    fn only(&self) -> Option<Atom> {
        match self.0.as_slice() {
            [a] if *a != Atom::Unknown => Some(*a),
            _ => None,
        }
    }

    fn has(&self, atom: Atom) -> bool {
        self.0.contains(&atom)
    }

    fn map(&self, f: impl Fn(Atom) -> Atom) -> Val {
        Val::from_atoms(
            self.0
                .iter()
                .map(|a| {
                    if *a == Atom::Unknown {
                        Atom::Unknown
                    } else {
                        f(*a)
                    }
                })
                .collect(),
        )
    }

    fn map2(&self, other: &Val, f: impl Fn(Atom, Atom) -> Atom) -> Val {
        if self.0.len() * other.0.len() > MAX_ATOMS * MAX_ATOMS {
            return Val::unknown();
        }
        let mut out = Vec::new();
        for a in &self.0 {
            for b in &other.0 {
                out.push(if *a == Atom::Unknown || *b == Atom::Unknown {
                    Atom::Unknown
                } else {
                    f(*a, *b)
                });
            }
        }
        Val::from_atoms(out)
    }
}

fn mask(value: u64, size: u32) -> u64 {
    if size == 0 || size >= 8 {
        value
    } else {
        value & ((1u64 << (size * 8)) - 1)
    }
}

fn sext(value: u64, size: u32) -> i64 {
    if size == 0 || size >= 8 {
        value as i64
    } else {
        let shift = 64 - size * 8;
        ((value << shift) as i64) >> shift
    }
}

/// A register or temporary: its space index and offset.
type CellKey = (i32, u64);

/// What the code may hold at one instruction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    cells: BTreeMap<CellKey, (u32, Val)>,
    /// Frame words by epoch and offset.
    frame: BTreeMap<(u64, i64), (u32, Val)>,
    /// Frame words stored at the stack pointer since the last call: its arguments.
    pushed: BTreeSet<(u64, i64)>,
    /// Frame addresses a call was passed: the callee may write from there up.
    escaped: BTreeSet<(u64, i64)>,
    /// The `wShowWindow` field of the record `GetStartupInfoA`/`W` filled, while
    /// nothing else may have written it.
    startup: Option<(u64, i64)>,
}

impl State {
    fn join(&self, other: &State) -> State {
        fn join_map<K: Ord + Copy>(
            a: &BTreeMap<K, (u32, Val)>,
            b: &BTreeMap<K, (u32, Val)>,
        ) -> BTreeMap<K, (u32, Val)> {
            let mut out = BTreeMap::new();
            for key in a.keys().chain(b.keys()) {
                let joined = match (a.get(key), b.get(key)) {
                    (Some((sa, va)), Some((sb, vb))) if sa == sb => (*sa, va.join(vb)),
                    (Some((s, v)), None) | (None, Some((s, v))) => (*s, v.join(&Val::unknown())),
                    _ => continue,
                };
                out.insert(*key, joined);
            }
            out
        }
        State {
            cells: join_map(&self.cells, &other.cells),
            frame: join_map(&self.frame, &other.frame),
            pushed: self.pushed.union(&other.pushed).copied().collect(),
            escaped: self.escaped.union(&other.escaped).copied().collect(),
            startup: if self.startup == other.startup {
                self.startup
            } else {
                None
            },
        }
    }

    /// Re-express the frame of epoch `from` in epoch `to`: `(from, x)` is
    /// `(to, x + delta)`. A word both name is either one.
    fn rebase(&mut self, from: u64, to: u64, delta: i64) {
        let key = |(e, o): (u64, i64)| if e == from { (to, o + delta) } else { (e, o) };
        let val = |v: &Val| {
            Val::from_atoms(
                v.0.iter()
                    .map(|a| match *a {
                        Atom::Stack(e, o) => {
                            let (e, o) = key((e, o));
                            Atom::Stack(e, o)
                        }
                        other => other,
                    })
                    .collect(),
            )
        };
        for (_, v) in self.cells.values_mut() {
            *v = val(v);
        }
        let mut frame: BTreeMap<(u64, i64), (u32, Val)> = BTreeMap::new();
        for (k, (s, v)) in std::mem::take(&mut self.frame) {
            let (k, v) = (key(k), val(&v));
            let merged = match frame.remove(&k) {
                Some((os, ov)) if os == s => (s, ov.join(&v)),
                Some(_) => (s, Val::unknown()),
                None => (s, v),
            };
            frame.insert(k, merged);
        }
        self.frame = frame;
        self.pushed = self.pushed.iter().map(|k| key(*k)).collect();
        self.escaped = self.escaped.iter().map(|k| key(*k)).collect();
        self.startup = self.startup.map(key);
    }

    /// Drop the temporaries: only registers live from one instruction to the next.
    fn clear_temporaries(&mut self, registers: i32) {
        self.cells.retain(|(space, _), _| *space == registers);
    }

    fn write_cell(&mut self, key: CellKey, size: u32, val: Val) {
        self.kill_cells(key, size);
        self.cells.insert(key, (size, val));
    }

    fn kill_cells(&mut self, (space, offset): CellKey, size: u32) {
        let end = offset + u64::from(size);
        let lo = (space, offset.saturating_sub(64));
        let doomed: Vec<CellKey> = self
            .cells
            .range(lo..(space, end))
            .filter(|((_, o), (s, _))| o + u64::from(*s) > offset)
            .map(|(k, _)| *k)
            .collect();
        for k in doomed {
            self.cells.remove(&k);
        }
    }

    fn read_cell(&self, (space, offset): CellKey, size: u32) -> Val {
        match self.cells.get(&(space, offset)) {
            Some((s, v)) if *s == size => v.clone(),
            // The low part of a wider value (`ax` of `eax`).
            Some((s, v)) if *s > size => v.map(|a| match a {
                Atom::Const(c) => Atom::Const(mask(c, size)),
                Atom::Stack(..) | Atom::Import(_) | Atom::Global(_) | Atom::Segment => {
                    Atom::Unknown
                }
                other => other,
            }),
            _ => Val::unknown(),
        }
    }

    /// Store `val` at the frame word `(epoch, offset)`.
    fn write_frame(&mut self, (epoch, offset): (u64, i64), size: u32, val: Val, strong: bool) {
        let end = offset + i64::from(size);
        let overlapping: Vec<(u64, i64)> = self
            .frame
            .range((epoch, offset - 64)..(epoch, end))
            .filter(|((_, o), (s, _))| o + i64::from(*s) > offset)
            .map(|(k, _)| *k)
            .collect();
        let old = self
            .frame
            .get(&(epoch, offset))
            .filter(|(s, _)| *s == size)
            .map(|(_, v)| v.clone());
        self.touch_startup(epoch, offset, end);
        for k in overlapping {
            self.frame.remove(&k);
            self.pushed.remove(&k);
        }
        let val = match (strong, old) {
            (true, _) => val,
            (false, Some(old)) => old.join(&val),
            (false, None) => val.join(&Val::unknown()),
        };
        self.frame.insert((epoch, offset), (size, val));
    }

    /// Drop the startup record's field when `[from, to)` of `epoch` covers it.
    fn touch_startup(&mut self, epoch: u64, from: i64, to: i64) {
        if self
            .startup
            .is_some_and(|(e, field)| e == epoch && field < to && field + 4 > from)
        {
            self.startup = None;
        }
    }

    /// Forget the frame words in `[from, to)` of `epoch`.
    fn kill_frame(&mut self, epoch: u64, from: i64, to: i64) {
        // Code that pops past its return address can put a call's argument slots
        // above the walked function's own: there is nothing below them to forget.
        if from >= to {
            return;
        }
        self.touch_startup(epoch, from, to);
        let doomed: Vec<(u64, i64)> = self
            .frame
            .range((epoch, from - 64)..(epoch, to))
            .filter(|((_, o), (s, _))| o + i64::from(*s) > from)
            .map(|(k, _)| *k)
            .collect();
        for k in doomed {
            self.frame.remove(&k);
        }
    }

    /// A store through an address the machine does not know: every frame word may
    /// now be something else.
    fn blur_frame(&mut self) {
        self.startup = None;
        for (_, v) in self.frame.values_mut() {
            *v = v.join(&Val::unknown());
        }
    }
}

/// One decoded instruction.
struct Insn {
    len: u64,
    ops: Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>,
}

#[derive(Default)]
struct OpSink(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>);

impl PcodeEmit for OpSink {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        self.0.push((opc, outvar.cloned(), vars.to_vec()));
    }
}

/// Who a call reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Callee {
    /// An image function, past any jump thunks.
    Local(u64),
    /// The import whose slot this is.
    Import(u64),
    /// Through a data word.
    Global(u64),
    Unknown,
}

/// One call the walk reached, with its first four arguments.
struct CallSite {
    site: u64,
    callee: Callee,
    args: [Val; 4],
}

/// What a walk found.
#[derive(Default)]
struct Walk {
    calls: Vec<CallSite>,
    /// What the function may return, over all its returns.
    returns: Option<Val>,
    /// The state at its returns, and where they may go.
    exit: Option<(State, Val)>,
}

/// The image's code, and the conventions of its machine.
struct Code<'a> {
    translate: &'a dyn Translate,
    code_space: &'a Rc<AddrSpace>,
    execs: &'a [(u64, u64, Vec<u8>)],
    imports: &'a [(u64, String)],
    import_slots: &'a [u64],
    data: &'a dyn Fn(u64) -> bool,
    ptr: u32,
    sp: CellKey,
    result: (CellKey, u32),
    /// Registers a call keeps.
    saved: Vec<(CellKey, u32)>,
    register_space: i32,
    /// The index of the `segment` user operation.
    segment_op: Option<u64>,
    /// The base registers of `fs` and `gs`, which address the thread's block.
    segment_bases: Vec<CellKey>,
    decoded: std::cell::RefCell<HashMap<u64, Option<Rc<Insn>>>>,
    purges: std::cell::RefCell<HashMap<u64, Option<u64>>>,
    leaves: std::cell::RefCell<HashMap<u64, bool>>,
    /// Set while a leaf routine runs in place: it calls nothing, so nothing
    /// under it runs in place again.
    inlining: std::cell::Cell<bool>,
}

impl<'a> Code<'a> {
    fn new(
        translate: &'a dyn Translate,
        code_space: &'a Rc<AddrSpace>,
        execs: &'a [(u64, u64, Vec<u8>)],
        imports: &'a [(u64, String)],
        import_slots: &'a [u64],
        data: &'a dyn Fn(u64) -> bool,
    ) -> Option<Code<'a>> {
        let reg = |name: &str| -> Option<(CellKey, u32)> {
            let r = translate.get_register(name).ok()?;
            Some(((r.space.as_ref()?.get_index(), r.offset), r.size))
        };
        let regs = |names: &[&str]| names.iter().map(|n| reg(n)).collect::<Option<Vec<_>>>();
        let (sp, result, saved) = (
            reg("ESP")?,
            reg("EAX")?,
            regs(&["EBX", "ESI", "EDI", "EBP"])?,
        );
        let register_space = sp.0 .0;
        let mut user_ops = Vec::new();
        translate.get_user_op_names(&mut user_ops);
        let segment_op = user_ops
            .iter()
            .position(|n| n == "segment")
            .map(|i| i as u64);
        let segment_bases = ["FS_OFFSET", "GS_OFFSET"]
            .iter()
            .filter_map(|n| reg(n))
            .map(|(k, _)| k)
            .collect();
        Some(Code {
            translate,
            code_space,
            execs,
            imports,
            import_slots,
            data,
            ptr: 4,
            sp: sp.0,
            result,
            saved,
            register_space,
            segment_op,
            segment_bases,
            decoded: Default::default(),
            purges: Default::default(),
            leaves: Default::default(),
            inlining: Default::default(),
        })
    }

    fn local(&self, at: u64) -> bool {
        in_executable_section(self.execs, at) && self.import_slots.binary_search(&at).is_err()
    }

    fn import_name(&self, slot: u64) -> Option<&str> {
        self.imports
            .iter()
            .find(|(a, _)| *a == slot)
            .map(|(_, n)| n.as_str())
    }

    fn bytes(&self, at: u64, len: usize) -> Option<&[u8]> {
        self.execs.iter().find_map(|(lo, hi, data)| {
            let end = at.checked_add(len as u64)?;
            (at >= *lo && end <= *hi)
                .then(|| data.get((at - lo) as usize..(end - lo) as usize))
                .flatten()
        })
    }

    fn decode(&self, at: u64) -> Option<Rc<Insn>> {
        if let Some(hit) = self.decoded.borrow().get(&at) {
            return hit.clone();
        }
        let insn = (|| {
            if !in_executable_section(self.execs, at) {
                return None;
            }
            let mut sink = OpSink::default();
            let addr = Address::new(Rc::clone(self.code_space), at);
            let len = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.translate.one_instruction(&mut sink, &addr)
            }))
            .ok()?
            .ok()?;
            (len > 0).then(|| {
                Rc::new(Insn {
                    len: len as u64,
                    ops: sink.0,
                })
            })
        })();
        self.decoded.borrow_mut().insert(at, insn.clone());
        insn
    }

    /// Where a direct call to `at` lands: past up to four `jmp rel32` thunks to an
    /// image function, or the import a `jmp [slot]` thunk reaches.
    fn resolve(&self, mut at: u64) -> Callee {
        for _ in 0..5 {
            if self.import_slots.binary_search(&at).is_ok() {
                return Callee::Import(at);
            }
            match self.bytes(at, 6) {
                Some([0xE9, d @ ..]) => {
                    let disp = i32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                    at = (at + 5).wrapping_add(disp as i64 as u64);
                }
                Some([0xFF, 0x25, d @ ..]) => {
                    let word = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                    let slot = u64::from(word);
                    return if self.import_slots.binary_search(&slot).is_ok() {
                        Callee::Import(slot)
                    } else {
                        Callee::Unknown
                    };
                }
                _ => break,
            }
        }
        if self.local(at) {
            Callee::Local(at)
        } else {
            Callee::Unknown
        }
    }

    fn space_of(vn: &VarnodeData) -> Option<&Rc<AddrSpace>> {
        vn.space.as_ref()
    }

    /// The code address a branch or call varnode names.
    fn ram_target(&self, vn: &VarnodeData) -> Option<u64> {
        let space = vn.space.as_ref()?;
        (space.get_type() == spacetype::IPTR_PROCESSOR && space.get_index() != self.register_space)
            .then_some(vn.offset)
    }

    /// Whether the instruction at `at` branches inside itself (a `rep` prefix,
    /// `cmpxchg`'s p-code): every reader takes it as falling through to the next
    /// instruction, so the leaf test, the purge reader and the walk see one graph.
    fn internal(&self, at: u64, insn: &Insn) -> bool {
        insn.ops.iter().any(|(opc, _, ins)| {
            matches!(opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
                && ins
                    .first()
                    .is_some_and(|d| Self::is_const(d) || self.ram_target(d) == Some(at))
        })
    }

    fn is_const(vn: &VarnodeData) -> bool {
        Self::space_of(vn).is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
    }

    fn is_cell(&self, vn: &VarnodeData) -> Option<CellKey> {
        let space = Self::space_of(vn)?;
        let index = space.get_index();
        (index == self.register_space || space.get_type() == spacetype::IPTR_INTERNAL)
            .then_some((index, vn.offset))
    }

    /// The value of an input varnode.
    fn read(&self, st: &State, vn: &VarnodeData) -> Val {
        if Self::is_const(vn) {
            return Val::one(Atom::Const(mask(vn.offset, vn.size)));
        }
        if let Some(key) = self.is_cell(vn) {
            if self.segment_bases.contains(&key) {
                return Val::one(Atom::Segment);
            }
            return st.read_cell(key, vn.size);
        }
        // A direct read of memory: an import slot or a data word.
        if vn.size == self.ptr {
            if self.import_slots.binary_search(&vn.offset).is_ok() {
                return Val::one(Atom::Import(vn.offset));
            }
            if (self.data)(vn.offset) {
                return Val::one(Atom::Global(vn.offset));
            }
        }
        Val::unknown()
    }

    fn write(&self, st: &mut State, vn: &VarnodeData, val: Val) {
        if let Some(key) = self.is_cell(vn) {
            st.write_cell(key, vn.size, val);
        }
    }

    /// A load of `size` bytes from `addr`.
    fn load(&self, st: &State, addr: &Val, size: u32) -> Val {
        let Some(at) = addr.only() else {
            return Val::from_atoms(
                addr.0
                    .iter()
                    .map(|a| self.load_atom(st, *a, size))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .flat_map(|v| v.0)
                    .collect(),
            );
        };
        Val::from_atoms(self.load_atom(st, at, size).0)
    }

    fn load_atom(&self, st: &State, at: Atom, size: u32) -> Val {
        match at {
            Atom::Stack(epoch, offset) => {
                if let Some((s, v)) = st.frame.get(&(epoch, offset)) {
                    return if *s == size {
                        v.clone()
                    } else {
                        Val::unknown()
                    };
                }
                if st.startup == Some((epoch, offset)) {
                    return Val::one(match size {
                        2 => Atom::ShowWindow,
                        4 => Atom::ShowWindowWord,
                        _ => Atom::Unknown,
                    });
                }
                Val::unknown()
            }
            Atom::Const(a) if size == self.ptr && self.import_slots.binary_search(&a).is_ok() => {
                Val::one(Atom::Import(a))
            }
            Atom::Const(a) if size == self.ptr && (self.data)(a) => Val::one(Atom::Global(a)),
            _ => Val::unknown(),
        }
    }

    fn store(&self, st: &mut State, addr: &Val, size: u32, val: Val) {
        let sp = st.read_cell(self.sp, self.ptr).only();
        match addr.only() {
            Some(Atom::Stack(epoch, offset)) => {
                st.write_frame((epoch, offset), size, val, true);
                if sp == Some(Atom::Stack(epoch, offset)) {
                    st.pushed.insert((epoch, offset));
                }
            }
            Some(Atom::Const(_) | Atom::Segment) => {}
            _ => {
                for a in &addr.0 {
                    match a {
                        Atom::Stack(epoch, offset) => {
                            st.write_frame((*epoch, *offset), size, val.clone(), false)
                        }
                        Atom::Const(_) | Atom::Segment => {}
                        _ => st.blur_frame(),
                    }
                }
            }
        }
    }

    fn binary(&self, opc: OpCode, a: &Val, b: &Val, size: u32, same: bool) -> Val {
        use OpCode::*;
        match opc {
            CPUI_INT_ADD => a.map2(b, |x, y| match (x, y) {
                (Atom::Const(p), Atom::Const(q)) => Atom::Const(mask(p.wrapping_add(q), size)),
                (Atom::Stack(e, o), Atom::Const(c)) | (Atom::Const(c), Atom::Stack(e, o)) => {
                    Atom::Stack(e, o.wrapping_add(sext(c, size)))
                }
                (Atom::Segment, Atom::Const(_)) | (Atom::Const(_), Atom::Segment) => Atom::Segment,
                _ => Atom::Unknown,
            }),
            CPUI_INT_SUB => a.map2(b, |x, y| match (x, y) {
                (Atom::Const(p), Atom::Const(q)) => Atom::Const(mask(p.wrapping_sub(q), size)),
                (Atom::Stack(e, o), Atom::Const(c)) => {
                    Atom::Stack(e, o.wrapping_sub(sext(c, size)))
                }
                _ => Atom::Unknown,
            }),
            CPUI_INT_XOR if same => Val::one(Atom::Const(0)),
            CPUI_INT_XOR => a.map2(b, |x, y| match (x, y) {
                (Atom::Const(p), Atom::Const(q)) => Atom::Const(p ^ q),
                _ => Atom::Unknown,
            }),
            CPUI_INT_OR => a.map2(b, |x, y| match (x, y) {
                (Atom::Const(p), Atom::Const(q)) => Atom::Const(p | q),
                _ => Atom::Unknown,
            }),
            CPUI_INT_AND => a.map2(b, |x, y| match (x, y) {
                (Atom::Const(p), Atom::Const(q)) => Atom::Const(p & q),
                (_, Atom::Const(0)) | (Atom::Const(0), _) => Atom::Const(0),
                (Atom::ShowWindowWord | Atom::ShowWindow, Atom::Const(0xffff))
                | (Atom::Const(0xffff), Atom::ShowWindowWord | Atom::ShowWindow) => {
                    Atom::ShowWindow
                }
                _ => Atom::Unknown,
            }),
            _ => Val::unknown(),
        }
    }

    /// A comparison or boolean operation, on constants only: it decides branches
    /// such as `_chkstk`'s one-page test.
    fn compare(opc: OpCode, a: &Val, b: &Val, size: u32) -> Val {
        use OpCode::*;
        a.map2(b, |x, y| {
            let (Atom::Const(p), Atom::Const(q)) = (x, y) else {
                return Atom::Unknown;
            };
            let (sp, sq) = (sext(p, size), sext(q, size));
            let hit = match opc {
                CPUI_INT_EQUAL => p == q,
                CPUI_INT_NOTEQUAL => p != q,
                CPUI_INT_LESS => p < q,
                CPUI_INT_LESSEQUAL => p <= q,
                CPUI_INT_SLESS => sp < sq,
                CPUI_INT_SLESSEQUAL => sp <= sq,
                CPUI_INT_CARRY => mask(p.wrapping_add(q), size) < p,
                CPUI_INT_SCARRY => {
                    let r = sext(mask(p.wrapping_add(q), size), size);
                    (sp < 0) == (sq < 0) && (r < 0) != (sp < 0)
                }
                CPUI_INT_SBORROW => {
                    let r = sext(mask(p.wrapping_sub(q), size), size);
                    (sp < 0) != (sq < 0) && (r < 0) != (sp < 0)
                }
                CPUI_BOOL_AND => p != 0 && q != 0,
                CPUI_BOOL_OR => p != 0 || q != 0,
                CPUI_BOOL_XOR => (p != 0) != (q != 0),
                _ => return Atom::Unknown,
            };
            Atom::Const(u64::from(hit))
        })
    }

    /// The frame word holding the `index`th stack argument, at a call whose
    /// return address is at `sp`.
    fn stack_arg(&self, st: &State, sp: Atom, index: i64) -> Val {
        match sp {
            Atom::Stack(e, o) => self.load_atom(
                st,
                Atom::Stack(e, o + i64::from(self.ptr) * (index + 1)),
                self.ptr,
            ),
            _ => Val::unknown(),
        }
    }

    /// The first four arguments of a call made at `sp`.
    fn call_args(&self, st: &State, sp: Option<Atom>) -> [Val; 4] {
        std::array::from_fn(|i| sp.map_or_else(Val::unknown, |sp| self.stack_arg(st, sp, i as i64)))
    }

    /// The state after the call at `site`, which the walk does not enter. `purge`
    /// is what the callee's returns release past the return address, where known.
    fn after_call(
        &self,
        st: &mut State,
        site: u64,
        callee: Callee,
        args: &[Val; 4],
        entry_epoch: u64,
        purge: Option<u64>,
    ) {
        let sp = st.read_cell(self.sp, self.ptr).only();
        let name = match callee {
            Callee::Import(slot) => self.import_name(slot),
            _ => None,
        };
        let get_module = matches!(name, Some("GetModuleHandleA" | "GetModuleHandleW"));
        let get_startup = matches!(name, Some("GetStartupInfoA" | "GetStartupInfoW"));
        let get_line = matches!(name, Some("GetCommandLineA" | "GetCommandLineW"));
        let modelled = get_module || get_startup || get_line;
        let purge = if get_line {
            Some(0)
        } else if modelled {
            Some(4)
        } else {
            purge
        };
        let ret = if get_module && args[0].only() == Some(Atom::Const(0)) {
            Atom::Module
        } else {
            Atom::Ret(site)
        };
        if get_startup {
            st.startup = match args[0].only() {
                Some(Atom::Stack(e, o)) => {
                    st.kill_frame(e, o, o + STARTUPINFO_SIZE);
                    Some((e, o + SHOW_WINDOW))
                }
                _ => None,
            };
        }
        if !modelled {
            // What the callee may write: its argument slots and, from each address
            // it is passed, everything above.
            let stack_atoms = |v: &Val| -> Vec<(u64, i64)> {
                v.0.iter()
                    .filter_map(|a| match a {
                        Atom::Stack(e, o) => Some((*e, *o)),
                        _ => None,
                    })
                    .collect()
            };
            let mut escaped: Vec<(u64, i64)> = args.iter().flat_map(stack_atoms).collect();
            if let Some(Atom::Stack(e, o)) = sp {
                let window: Vec<Val> = st
                    .frame
                    .range((e, o)..(e, o + ARG_WINDOW))
                    .map(|(_, (_, v))| v.clone())
                    .collect();
                escaped.extend(window.iter().flat_map(stack_atoms));
                // Not the walked function's own arguments, above its return address.
                let top = if e == entry_epoch { 0 } else { i64::MAX };
                st.kill_frame(e, o, (o + ARG_WINDOW).min(top));
            }
            for k in std::mem::take(&mut st.pushed) {
                st.frame.remove(&k);
            }
            st.escaped.extend(escaped);
            for &(e, o) in &st.escaped.clone() {
                // A local's address reaches the locals above it, not the arguments;
                // nor, from below it, the startup record, an object of its own.
                let top = if e == entry_epoch && o < 0 {
                    0
                } else {
                    i64::MAX
                };
                let startup = st.startup;
                st.kill_frame(e, o, top);
                if startup.is_some_and(|(se, so)| se == e && o < so - SHOW_WINDOW) {
                    st.startup = startup;
                }
            }
        }
        st.pushed.clear();
        // The callee keeps the saved registers and nothing else.
        let saved = &self.saved;
        let register_space = self.register_space;
        st.cells.retain(|(space, offset), (size, _)| {
            *space == register_space
                && saved.iter().any(|((_, so), ss)| {
                    *offset >= *so && offset + u64::from(*size) <= so + u64::from(*ss)
                })
        });
        let (result, result_size) = self.result;
        st.write_cell(result, result_size, Val::one(ret));
        // The return address is popped, then what the callee releases. Without that
        // the stack pointer starts a new epoch at this call.
        let next_sp = match (sp, purge) {
            (Some(Atom::Stack(e, o)), Some(p)) => {
                Atom::Stack(e, o + i64::from(self.ptr) + p as i64)
            }
            _ => Atom::Stack(site, 0),
        };
        st.write_cell(self.sp, self.ptr, Val::one(next_sp));
    }
}

impl Code<'_> {
    /// Join two states, first lining up their stack pointers: compiled code
    /// reaches a merge at one stack depth, so a stack pointer counted from a call's
    /// fresh epoch on one side states where that epoch lies on the other.
    fn join(&self, a: &State, b: &State, entry_epoch: u64) -> State {
        let sp_a = a.read_cell(self.sp, self.ptr).only();
        let sp_b = b.read_cell(self.sp, self.ptr).only();
        if let (Some(Atom::Stack(ea, oa)), Some(Atom::Stack(eb, ob))) = (sp_a, sp_b) {
            if ea != eb {
                let (mut a, mut b) = (a.clone(), b.clone());
                if eb != entry_epoch {
                    b.rebase(eb, ea, oa - ob);
                } else {
                    a.rebase(ea, eb, ob - oa);
                }
                return a.join(&b);
            }
        }
        a.join(b)
    }

    /// Carry what the code from `start` may hold to a fixed point, then read every
    /// call and return it reaches. `None` past the budgets.
    fn walk(&self, start: u64, init: State, entry_epoch: u64) -> Option<Walk> {
        let mut states: BTreeMap<u64, State> = BTreeMap::new();
        states.insert(start, init);
        let mut work: BTreeSet<u64> = BTreeSet::from([start]);
        let mut steps = 0usize;
        while let Some(at) = work.pop_first() {
            steps += 1;
            if steps > MAX_STEPS || states.len() > MAX_INSNS {
                return None;
            }
            let Some(insn) = self.decode(at) else {
                continue;
            };
            let st = states[&at].clone();
            for (next, out) in self.step(at, &insn, st, entry_epoch, None) {
                let merged = match states.get(&next) {
                    Some(old) => {
                        let joined = self.join(old, &out, entry_epoch);
                        if &joined == old {
                            continue;
                        }
                        joined
                    }
                    None => out,
                };
                states.insert(next, merged);
                work.insert(next);
            }
        }
        let mut walk = Walk::default();
        for (&at, st) in &states {
            if let Some(insn) = self.decode(at) {
                self.step(at, &insn, st.clone(), entry_epoch, Some(&mut walk));
            }
        }
        Some(walk)
    }

    /// Whether the function at `entry` is a short routine that calls nothing: one
    /// the walk runs in place, for what it does to the caller's frame (`_SEH_prolog`
    /// sets the caller's frame pointer, `_chkstk` moves its stack pointer).
    fn leaf(&self, entry: u64) -> bool {
        if let Some(&hit) = self.leaves.borrow().get(&entry) {
            return hit;
        }
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        let mut work = vec![entry];
        let mut returns = false;
        let mut leaf = true;
        'walk: while let Some(at) = work.pop() {
            if !seen.insert(at) {
                continue;
            }
            let Some(insn) = self.decode(at).filter(|_| seen.len() <= MAX_LEAF) else {
                leaf = false;
                break;
            };
            if self.internal(at, &insn) {
                if insn.ops.iter().any(|(opc, _, _)| {
                    matches!(
                        opc,
                        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND
                    )
                }) {
                    leaf = false;
                    break;
                }
                work.push(at + insn.len);
                continue;
            }
            let mut falls = true;
            for (opc, _, ins) in &insn.ops {
                match opc {
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND => {
                        leaf = false;
                        break 'walk;
                    }
                    OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                        if let Some(d) =
                            ins.first().filter(|d| !Self::is_const(d) && d.offset != at)
                        {
                            work.push(d.offset);
                        }
                        if *opc == OpCode::CPUI_BRANCH {
                            falls = false;
                            break;
                        }
                    }
                    OpCode::CPUI_RETURN => {
                        returns = true;
                        falls = false;
                        break;
                    }
                    _ => {}
                }
            }
            if falls {
                work.push(at + insn.len);
            }
        }
        let leaf = leaf && returns;
        self.leaves.borrow_mut().insert(entry, leaf);
        leaf
    }

    /// The state after running the leaf routine at `target` in place, from the
    /// state its call leaves at `site`, when every return goes back to `next`.
    fn inline(
        &self,
        target: u64,
        st: &State,
        site: u64,
        next: u64,
        entry_epoch: u64,
    ) -> Option<State> {
        if self.inlining.replace(true) {
            return None;
        }
        let walk = self.walk(target, st.clone(), entry_epoch);
        self.inlining.set(false);
        let (mut exit, to) = walk?.exit?;
        if to.only() != Some(Atom::Const(next)) {
            return None;
        }
        exit.pushed.clear();
        let (result, size) = self.result;
        exit.write_cell(result, size, Val::one(Atom::Ret(site)));
        Some(exit)
    }

    /// Run one instruction on `st`: the states it hands each successor. With
    /// `record`, also note its calls and returns.
    fn step(
        &self,
        at: u64,
        insn: &Insn,
        mut st: State,
        entry_epoch: u64,
        mut record: Option<&mut Walk>,
    ) -> Vec<(u64, State)> {
        use OpCode::*;
        let next = at + insn.len;
        let ram_target = |vn: &VarnodeData| self.ram_target(vn);
        let mut out = Vec::new();
        // A branch inside the instruction (a `rep` prefix, a p-code loop) is not
        // followed: what it writes is unknown.
        if self.internal(at, insn) {
            for (opc, outvar, _) in &insn.ops {
                if let Some(o) = outvar {
                    self.write(&mut st, o, Val::unknown());
                }
                if *opc == CPUI_STORE {
                    st.blur_frame();
                }
            }
            st.clear_temporaries(self.register_space);
            return vec![(next, st)];
        }
        let mut skipped: Vec<State> = Vec::new();
        let mut falls = true;
        for (opc, outvar, ins) in &insn.ops {
            let input =
                |i: usize, st: &State| ins.get(i).map_or_else(Val::unknown, |vn| self.read(st, vn));
            match opc {
                CPUI_COPY => {
                    let v = input(0, &st);
                    if let Some(o) = outvar {
                        self.write(&mut st, o, v);
                    }
                }
                CPUI_INT_ZEXT | CPUI_INT_SEXT => {
                    let (Some(o), Some(i0)) = (outvar, ins.first()) else {
                        continue;
                    };
                    let v = input(0, &st);
                    let signed = *opc == CPUI_INT_SEXT;
                    let v = v.map(|a| match a {
                        Atom::Const(c) if signed => {
                            Atom::Const(mask(sext(c, i0.size) as u64, o.size))
                        }
                        Atom::Const(c) => Atom::Const(c),
                        Atom::Stack(..) | Atom::Import(_) | Atom::Global(_) | Atom::Segment => {
                            Atom::Unknown
                        }
                        other => other,
                    });
                    self.write(&mut st, o, v);
                }
                CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_XOR | CPUI_INT_OR | CPUI_INT_AND => {
                    let Some(o) = outvar else { continue };
                    let same = ins.len() == 2 && ins[0] == ins[1];
                    let v = self.binary(*opc, &input(0, &st), &input(1, &st), o.size, same);
                    self.write(&mut st, o, v);
                }
                CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
                | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL | CPUI_INT_CARRY | CPUI_INT_SCARRY
                | CPUI_INT_SBORROW | CPUI_BOOL_AND | CPUI_BOOL_OR | CPUI_BOOL_XOR => {
                    let (Some(o), Some(i0)) = (outvar, ins.first()) else {
                        continue;
                    };
                    let v = Self::compare(*opc, &input(0, &st), &input(1, &st), i0.size);
                    self.write(&mut st, o, v);
                }
                CPUI_BOOL_NEGATE | CPUI_INT_2COMP | CPUI_INT_NEGATE => {
                    let Some(o) = outvar else { continue };
                    let v = input(0, &st).map(|a| match (opc, a) {
                        (CPUI_BOOL_NEGATE, Atom::Const(c)) => Atom::Const(u64::from(c == 0)),
                        (CPUI_INT_2COMP, Atom::Const(c)) => {
                            Atom::Const(mask(c.wrapping_neg(), o.size))
                        }
                        (CPUI_INT_NEGATE, Atom::Const(c)) => Atom::Const(mask(!c, o.size)),
                        _ => Atom::Unknown,
                    });
                    self.write(&mut st, o, v);
                }
                CPUI_LOAD => {
                    let Some(o) = outvar else { continue };
                    let v = self.load(&st, &input(1, &st), o.size);
                    self.write(&mut st, o, v);
                }
                CPUI_STORE => {
                    let (addr, val) = (input(1, &st), input(2, &st));
                    let size = ins.get(2).map_or(0, |v| v.size);
                    self.store(&mut st, &addr, size, val);
                }
                CPUI_CALLOTHER => {
                    let Some(o) = outvar else { continue };
                    let segment = ins
                        .first()
                        .is_some_and(|d| Some(d.offset) == self.segment_op);
                    self.write(
                        &mut st,
                        o,
                        Val::one(if segment {
                            Atom::Segment
                        } else {
                            Atom::Unknown
                        }),
                    );
                }
                CPUI_CALL | CPUI_CALLIND => {
                    let callee = match (opc, ins.first()) {
                        (CPUI_CALL, Some(d)) => {
                            ram_target(d).map_or(Callee::Unknown, |t| self.resolve(t))
                        }
                        _ => match input(0, &st).only() {
                            Some(Atom::Import(slot)) => Callee::Import(slot),
                            Some(Atom::Global(word)) => Callee::Global(word),
                            _ => Callee::Unknown,
                        },
                    };
                    let sp = st.read_cell(self.sp, self.ptr).only();
                    let args = self.call_args(&st, sp);
                    // A short routine runs in place; one that will not has an unknown
                    // effect on the stack pointer. Others release what their returns say.
                    let inlined = match callee {
                        Callee::Local(t) if self.leaf(t) => {
                            Some(self.inline(t, &st, at, next, entry_epoch))
                        }
                        _ => None,
                    };
                    match inlined {
                        Some(Some(post)) => st = post,
                        Some(None) => {
                            self.after_call(&mut st, at, callee, &args, entry_epoch, None)
                        }
                        None => {
                            let purge = match callee {
                                Callee::Local(t) => self.purge(t),
                                _ => None,
                            };
                            self.after_call(&mut st, at, callee, &args, entry_epoch, purge);
                        }
                    }
                    if let Some(walk) = record.as_deref_mut() {
                        walk.calls.push(CallSite {
                            site: at,
                            callee,
                            args,
                        });
                    }
                }
                CPUI_BRANCH => {
                    if let Some(t) = ins.first().and_then(ram_target) {
                        out.push((t, st.clone()));
                    }
                    falls = false;
                    break;
                }
                CPUI_CBRANCH => {
                    let taken = match input(1, &st).only() {
                        Some(Atom::Const(c)) => Some(c != 0),
                        _ => None,
                    };
                    if taken == Some(false) {
                        continue;
                    }
                    if let Some(t) = ins.first().and_then(ram_target) {
                        if taken == Some(true) {
                            out.push((t, st.clone()));
                            falls = false;
                            break;
                        }
                        if t == next {
                            skipped.push(st.clone());
                        } else {
                            out.push((t, st.clone()));
                        }
                    }
                }
                CPUI_BRANCHIND => {
                    falls = false;
                    break;
                }
                CPUI_RETURN => {
                    if let Some(walk) = record.as_deref_mut() {
                        let (key, size) = self.result;
                        let v = st.read_cell(key, size);
                        walk.returns =
                            Some(walk.returns.as_ref().map_or(v.clone(), |r| r.join(&v)));
                        let to = input(0, &st);
                        let mut exit = st.clone();
                        exit.clear_temporaries(self.register_space);
                        walk.exit = Some(match walk.exit.take() {
                            Some((e, t)) => (self.join(&e, &exit, entry_epoch), t.join(&to)),
                            None => (exit, to),
                        });
                    }
                    falls = false;
                    break;
                }
                _ => {
                    if let Some(o) = outvar {
                        self.write(&mut st, o, Val::unknown());
                    }
                }
            }
        }
        if falls {
            let end = skipped
                .iter()
                .fold(st, |acc, s| self.join(&acc, s, entry_epoch));
            out.push((next, end));
        }
        for (_, s) in &mut out {
            s.clear_temporaries(self.register_space);
        }
        out
    }

    /// The state a function starts in: its stack pointer at its own epoch, and
    /// its arguments where the calling convention puts them.
    fn entry_state(&self, entry: u64, params: bool) -> State {
        let mut st = State::default();
        st.write_cell(self.sp, self.ptr, Val::one(Atom::Stack(entry, 0)));
        if params {
            for i in 0..3u8 {
                let offset = i64::from(self.ptr) * (i64::from(i) + 1);
                st.frame
                    .insert((entry, offset), (self.ptr, Val::one(Atom::Param(i))));
            }
        }
        st
    }

    /// `WinMain(GetModuleHandle(NULL), NULL, line, show)` in the entry point's code.
    fn win_main(&self, entry: u64) -> Option<u64> {
        let walk = self.walk(entry, self.entry_state(entry, false), entry)?;
        let target = pick_win_main(&walk, |callee| self.takes_exit_status(callee))?;
        (self.purge(target)? == 0x10).then_some(target)
    }

    /// Whether a call to `callee` may be the runtime's `exit`: an image function
    /// (the static runtime's), or an import spelled as one.
    fn takes_exit_status(&self, callee: Callee) -> bool {
        match callee {
            Callee::Import(slot) => self.import_name(slot).is_some_and(takes_exit_status),
            _ => true,
        }
    }

    /// `DllMain(hinstDLL, fdwReason, lpvReserved)` in the entry point's code, or in
    /// the one image function the entry hands its arguments to.
    fn dll_main(&self, entry: u64) -> Option<u64> {
        let walk = self.walk(entry, self.entry_state(entry, true), entry)?;
        if let Some(found) = self.dispatch(&walk) {
            return Some(found);
        }
        // `_DllMainCRTStartup` that only forwards to `__DllMainCRTStartup`.
        let forwarded = forwards(&walk);
        let inner = unique(forwarded)?;
        let walk = self.walk(inner, self.entry_state(inner, true), inner)?;
        self.dispatch(&walk)
    }

    /// The runtime's dispatcher: `_pRawDllMain` called with the arguments, two or
    /// more image functions called with them, one whose result it may return.
    fn dispatch(&self, walk: &Walk) -> Option<u64> {
        let params =
            |c: &CallSite| (0..3u8).all(|i| c.args[usize::from(i)].only() == Some(Atom::Param(i)));
        let raw = walk
            .calls
            .iter()
            .any(|c| matches!(c.callee, Callee::Global(_)) && params(c));
        if !raw {
            return None;
        }
        let candidates: BTreeSet<u64> = forwards(walk).collect();
        if candidates.len() < 2 {
            return None;
        }
        let returns = walk.returns.as_ref()?;
        let returned = candidates.into_iter().filter(|target| {
            walk.calls.iter().any(|c| {
                c.callee == Callee::Local(*target) && params(c) && returns.has(Atom::Ret(c.site))
            })
        });
        let target = unique(returned)?;
        (self.purge(target)? == 0xc).then_some(target)
    }

    /// The bytes every return of the function at `entry` releases past its return
    /// address, when they agree and there is at least one.
    fn purge(&self, entry: u64) -> Option<u64> {
        if let Some(&hit) = self.purges.borrow().get(&entry) {
            return hit;
        }
        let purge = self.read_purge(entry);
        self.purges.borrow_mut().insert(entry, purge);
        purge
    }

    fn read_purge(&self, entry: u64) -> Option<u64> {
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        let mut work = vec![entry];
        let mut purge = None;
        while let Some(at) = work.pop() {
            if !seen.insert(at) {
                continue;
            }
            if seen.len() > MAX_INSNS {
                return None;
            }
            let Some(insn) = self.decode(at) else {
                continue;
            };
            if self.internal(at, &insn) {
                work.push(at + insn.len);
                continue;
            }
            let mut falls = true;
            for (opc, _, ins) in &insn.ops {
                match opc {
                    OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                        let target = ins.first().filter(|d| !Self::is_const(d)).map(|d| d.offset);
                        if let Some(t) = target.filter(|t| *t != at) {
                            work.push(t);
                        }
                        if *opc == OpCode::CPUI_BRANCH {
                            falls = false;
                            break;
                        }
                    }
                    OpCode::CPUI_BRANCHIND => {
                        falls = false;
                        break;
                    }
                    OpCode::CPUI_RETURN => {
                        let bytes = self.bytes(at, insn.len as usize)?;
                        let bytes = bytes.strip_prefix(&[0xF3]).unwrap_or(bytes);
                        let this = match bytes {
                            [0xC3] => 0,
                            [0xC2, lo, hi] => u64::from(u16::from_le_bytes([*lo, *hi])),
                            _ => return None,
                        };
                        if purge.is_some_and(|p| p != this) {
                            return None;
                        }
                        purge = Some(this);
                        falls = false;
                        break;
                    }
                    _ => {}
                }
            }
            if falls {
                work.push(at + insn.len);
            }
        }
        purge
    }
}

/// Whether the import `name` ends the program with the status it is passed.
pub(super) fn takes_exit_status(name: &str) -> bool {
    // The UCRT exports `exit` under a private `_o_` spelling as well.
    let name = name.strip_prefix("_o_").unwrap_or(name);
    name.trim_start_matches('_') == "exit" || name == "ExitProcess"
}

/// The bytes the i386 function at `entry` releases past its return address at
/// every return, when they agree and it has one.
pub(super) fn released_bytes(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    execs: &[(u64, u64, Vec<u8>)],
    entry: u64,
) -> Option<u64> {
    Code::new(translate, code_space, execs, &[], &[], &|_| false)?.purge(entry)
}

/// The image functions a walk calls with exactly its own three arguments.
fn forwards(walk: &Walk) -> impl Iterator<Item = u64> + '_ {
    walk.calls.iter().filter_map(|c| match c.callee {
        Callee::Local(t)
            if (0..3u8).all(|i| c.args[usize::from(i)].only() == Some(Atom::Param(i))) =>
        {
            Some(t)
        }
        _ => None,
    })
}

/// The one function the calls passing `WinMain`'s arguments reach: only the
/// module handle, only null, any command line, and `wShowWindow` or that or
/// `SW_SHOWDEFAULT`. Its result is the first argument of another call that may be
/// `exit`. A second function, or an indirect call, given those arguments refuses.
fn pick_win_main(walk: &Walk, exit: impl Fn(Callee) -> bool) -> Option<u64> {
    let show = |v: &Val| {
        v.has(Atom::ShowWindow)
            && v.0
                .iter()
                .all(|a| matches!(a, Atom::ShowWindow | Atom::Const(SHOW_DEFAULT)))
    };
    let shaped: Vec<&CallSite> = walk
        .calls
        .iter()
        .filter(|call| {
            let [h, prev, _, cmd_show] = &call.args;
            h.only() == Some(Atom::Module) && prev.only() == Some(Atom::Const(0)) && show(cmd_show)
        })
        .collect();
    let target = unique(shaped.iter().map(|call| match call.callee {
        Callee::Local(target) => Some(target),
        _ => None,
    }))??;
    let exits = shaped.iter().any(|call| {
        walk.calls.iter().any(|later| {
            later.site != call.site && later.args[0].has(Atom::Ret(call.site)) && exit(later.callee)
        })
    });
    exits.then_some(target)
}

/// Exactly one distinct value across `hits`, else `None`.
fn unique<T: PartialEq + Copy>(mut hits: impl Iterator<Item = T>) -> Option<T> {
    let first = hits.next()?;
    hits.all(|h| h == first).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty range of frame words forgets nothing, and does not panic.
    #[test]
    fn an_empty_frame_range_is_not_forgotten() {
        let mut st = State::default();
        st.frame.insert((1, 8), (4, Val::one(Atom::Const(7))));
        st.kill_frame(1, 100, 0);
        st.kill_frame(1, 8, 8);
        assert_eq!(st.frame.get(&(1, 8)), Some(&(4, Val::one(Atom::Const(7)))));
        st.kill_frame(1, 8, 12);
        assert!(st.frame.is_empty());
    }

    fn call(site: u64, callee: Callee, args: [Atom; 4]) -> CallSite {
        CallSite {
            site,
            callee,
            args: args.map(Val::one),
        }
    }

    /// `WinMain`'s arguments: the module handle, null, a command line, the show state.
    fn shaped(site: u64, target: u64) -> CallSite {
        let line = Atom::Ret(0x10);
        call(
            site,
            Callee::Local(target),
            [Atom::Module, Atom::Const(0), line, Atom::ShowWindow],
        )
    }

    fn status(site: u64, callee: Callee, of: u64) -> CallSite {
        call(
            site,
            callee,
            [Atom::Ret(of), Atom::Unknown, Atom::Unknown, Atom::Unknown],
        )
    }

    const EXIT: Callee = Callee::Import(0x2000);
    const LOG: Callee = Callee::Import(0x2004);

    fn pick(calls: Vec<CallSite>) -> Option<u64> {
        let walk = Walk {
            calls,
            ..Walk::default()
        };
        pick_win_main(&walk, |callee| callee != LOG)
    }

    #[test]
    fn the_call_whose_result_is_the_exit_status_is_winmain() {
        assert_eq!(
            pick(vec![shaped(1, 0x500), status(2, EXIT, 1)]),
            Some(0x500)
        );
        assert_eq!(
            pick(vec![shaped(1, 0x500), status(2, Callee::Local(0x600), 1)]),
            Some(0x500)
        );
    }

    /// Two functions take `WinMain`'s arguments: the one whose result reaches a
    /// call is not more likely `WinMain` than the one whose result goes through
    /// memory first.
    #[test]
    fn a_second_function_with_the_arguments_refuses() {
        assert_eq!(
            pick(vec![shaped(1, 0x500), status(2, EXIT, 1), shaped(3, 0x700)]),
            None
        );
        assert_eq!(
            pick(vec![shaped(1, 0x500), shaped(3, 0x500), status(4, EXIT, 3)]),
            Some(0x500)
        );
        let indirect = call(
            3,
            Callee::Unknown,
            [
                Atom::Module,
                Atom::Const(0),
                Atom::Unknown,
                Atom::ShowWindow,
            ],
        );
        assert_eq!(
            pick(vec![shaped(1, 0x500), status(2, EXIT, 1), indirect]),
            None
        );
    }

    /// An import that takes the result is the exit routine, not one that logs it.
    #[test]
    fn a_result_another_import_takes_is_not_the_exit_status() {
        assert_eq!(pick(vec![shaped(1, 0x500), status(2, LOG, 1)]), None);
    }

    #[test]
    fn widths_outside_one_to_eight_bytes_keep_the_value() {
        assert_eq!(mask(0x1234, 0), 0x1234);
        assert_eq!(sext(0x80, 0), 0x80);
        assert_eq!(sext(0x80, 1), -0x80);
        assert_eq!(mask(0x1_0000_00ff, 4), 0xff);
    }
}
