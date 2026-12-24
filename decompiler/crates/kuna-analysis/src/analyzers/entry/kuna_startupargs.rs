//! (kuna) `pemain` and `elfmain`, when nothing names the C runtime: the user
//! entry function read out of the arguments the startup code passes (P1 program
//! prep).
//!
//! The other shapes of [`super::kuna_pemain`] and [`super::kuna_elfmain`] are
//! anchored on a name, an imported accessor or `__libc_start_main`. A runtime
//! linked into a stripped image has none. What its startup still states is what it
//! passes, and every startup comes from one of these source lines:
//!
//! ```text
//!   main(*__p___argc(), *__p___argv(), _get_initial_narrow_environment())   MSVC, UCRT
//!   __initenv = envp;  main(argc, argv, envp)         MinGW; MSVC before the UCRT
//!   WinMain(&__ImageBase, NULL, command_line, show)   MSVC, GUI
//!   __libc_start_main(main, sp[0], &sp[1], ...)       ELF, with the initial sp
//! ```
//!
//! So the code the entry point reaches is decoded, what each register and stack
//! slot holds ([`Val`]) is carried from instruction to instruction, and the one
//! call whose arguments have such a form names the function.
//!
//! ## What a claim needs
//!
//! **PE** ([`pe_user_entry`]). The callee is the image's own code, the call is made
//! by the entry point's code or by a function at most [`MAX_DEPTH`] calls below it,
//! and no other callee at that depth qualifies. Its arguments are
//!
//! - a 4-byte count read through one call's result, a pointer read through a second
//!   one's and a third call's result, from three different callees; or
//! - a 4-byte count and two pointers read from three different globals, the third
//!   of which the startup has just copied somewhere else; or
//! - the image base, null and a value that is not a constant.
//!
//! Any program could pass those, so what the callee returns must also become the
//! exit status: the startup hands it (`exit(main(...))`) to the import `exit` or
//! `ExitProcess`, or to a routine of the image that hands it on to one of those
//! ([`Reader::ends_with`]). The startup does not test it, and on its other paths only
//! returns it ([`exits_with`]): none ends the program with anything else. In the first
//! and the third form it may return it on all of them, to a caller that does the above
//! (MSVC's debug runtime keeps `invoke_main` out of line).
//!
//! **ELF** ([`elf_main`]). The second argument is the word the initial stack pointer
//! points at and the third the address of the word after it. Those are `argc` and
//! `argv` as the kernel leaves them; only the code at the entry point can pass them
//! on, and only a C runtime takes them behind the address of a function.
//!
//! Each instruction is read once, on the first path that reaches it, so a value is
//! one the startup holds on some run. x86 and x86-64 only.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use crate::listing::xrefs::{decode, FullCapture, FullOp};

/// How many calls below the entry point the user entry may be called from:
/// `mainCRTStartup -> __scrt_common_main -> __scrt_common_main_seh -> invoke_main`.
const MAX_DEPTH: usize = 3;

/// How many calls below the startup's `exit` the program may end:
/// `exit -> common_exit -> exit_or_terminate_process`, or `exit -> doexit ->
/// __crtExitProcess`, with a jump thunk or a wrapper between.
const MAX_EXIT_DEPTH: usize = 4;

/// The most instructions read in one function, or after one call.
const MAX_FUNCTION_INSNS: usize = 2048;

/// The most instructions read in one image.
const MAX_INSNS: usize = 20_000;

/// The most instructions read of an ELF `_start`.
const MAX_START_INSNS: usize = 128;

/// The most instructions in a PC thunk (`mov ebx,[esp]; ret`).
const MAX_THUNK_INSNS: usize = 2;

/// The code of one image.
pub(super) struct Startup<'a> {
    pub(super) translate: &'a dyn Translate,
    pub(super) code_space: &'a Rc<AddrSpace>,
    /// Whether the image is 64-bit.
    pub(super) wide: bool,
    /// Where it starts.
    pub(super) entry: u64,
    /// Accepts an address in the image's own code.
    pub(super) local: &'a dyn Fn(u64) -> bool,
    /// The import slot that the pointer at this image address leads to (MinGW's
    /// `.refptr`).
    pub(super) slot: &'a dyn Fn(u64) -> Option<u64>,
}

/// What an import does with the program, as far as the exit status is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Import {
    /// Ends it with its first argument.
    Exit,
    /// `GetCurrentProcess`.
    CurrentProcess,
    /// Ends the process that is its first argument with its second.
    Terminate,
    Other,
}

/// Which function a PE startup calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UserEntry {
    Main,
    /// `wide` when the command line it is handed is read in 2-byte characters.
    WinMain { wide: bool },
}

/// What a call reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Callee {
    /// The code at this address, which may be an import's jump thunk.
    Code(u64),
    /// What the word at this address points at, such as an import slot.
    Slot(u64),
    Unknown,
}

/// What a register or stack slot holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Val {
    Const(u64),
    /// An unknown value, told apart by its number, plus an offset.
    Unknown(u32, i64),
    /// Read from an image address, this many bytes wide.
    Global(u64, u32),
    /// Returned by the call at this address.
    Result(u64),
    /// Read through what the call at this address returned, this many bytes wide.
    Through(u64, u32),
}

/// A register or temporary: its space and offset.
type Cell = (i32, u64);

/// What the code holds at one instruction.
#[derive(Clone, Default)]
struct State {
    cells: BTreeMap<Cell, (u32, Val)>,
    /// Stack words, by the unknown and the offset their address is.
    stack: BTreeMap<(u32, i64), Val>,
    /// Globals whose value has been stored somewhere else in memory.
    copied: BTreeSet<u64>,
}

/// Where one instruction goes next.
struct Step {
    next: u64,
    falls: bool,
    branches: Vec<u64>,
    call: Option<Callee>,
    /// Where an indirect jump out of the function leads.
    tail: Option<Callee>,
    returns: bool,
}

/// One call the code makes.
struct Call {
    site: u64,
    callee: Callee,
    args: [Val; 4],
    /// Where it returns to, and what the code holds there.
    next: u64,
    after: State,
}

impl Call {
    /// The callee of a direct call.
    fn target(&self) -> Option<u64> {
        match self.callee {
            Callee::Code(at) => Some(at),
            _ => None,
        }
    }
}

/// The calling convention's registers.
struct Abi {
    ptr: u32,
    sp: Cell,
    result: Cell,
    /// Empty where every argument is on the stack.
    args: Vec<Cell>,
    /// Registers a call leaves unknown.
    clobbered: Vec<Cell>,
    /// The i386 frame pointer.
    frame: Option<Cell>,
}

impl Abi {
    /// `None` when `startup` is not x86.
    fn new(startup: &Startup, sysv: bool) -> Option<Abi> {
        let cell = |name: &str| {
            let reg = startup.translate.get_register(name).ok()?;
            Some((reg.space.as_ref()?.get_index(), reg.offset))
        };
        let cells = |names: &[&str]| names.iter().map(|name| cell(name)).collect::<Option<Vec<_>>>();
        let (ptr, sp, result, args, clobbered) = match (startup.wide, sysv) {
            (false, _) => (4, "ESP", "EAX", &[][..], &["ECX", "EDX"][..]),
            (true, false) => (8, "RSP", "RAX", &["RCX", "RDX", "R8", "R9"][..], &["R10", "R11"][..]),
            (true, true) => {
                (8, "RSP", "RAX", &["RDI", "RSI", "RDX", "RCX"][..], &["R8", "R9", "R10", "R11"][..])
            }
        };
        let args = cells(args)?;
        let clobbered = args.iter().copied().chain(cells(clobbered)?).collect();
        let frame = if startup.wide { None } else { Some(cell("EBP")?) };
        Some(Abi { ptr, sp: cell(sp)?, result: cell(result)?, args, clobbered, frame })
    }
}

/// What a walk does after a call.
enum After {
    /// The call returns.
    Next,
    /// It does not; the other paths go on.
    PathEnds,
    /// The walk has seen enough.
    Stop,
}

struct Reader<'a> {
    startup: &'a Startup<'a>,
    abi: Abi,
    cap: FullCapture,
    unknowns: u32,
    budget: usize,
    /// The widths of the reads through a pointer, other than of a stack slot the
    /// code has written, for [`Self::reads_wide_characters`].
    through: BTreeSet<u32>,
    /// The exit status [`Self::ends_with`] follows, and whether the code computes
    /// with it rather than only passing it on.
    status: Option<Val>,
    computed: bool,
}

impl<'a> Reader<'a> {
    fn new(startup: &'a Startup<'a>, sysv: bool) -> Option<Reader<'a>> {
        Some(Reader {
            startup,
            abi: Abi::new(startup, sysv)?,
            cap: FullCapture::default(),
            unknowns: 0,
            budget: MAX_INSNS,
            through: BTreeSet::new(),
            status: None,
            computed: false,
        })
    }

    fn unknown(&mut self) -> Val {
        self.unknowns += 1;
        Val::Unknown(self.unknowns, 0)
    }

    fn is_memory(&self, space: &AddrSpace) -> bool {
        space.get_index() == self.startup.code_space.get_index()
    }

    fn read_cell(&mut self, state: &mut State, cell: Cell, size: u32) -> Val {
        match state.cells.get(&cell) {
            Some(&(width, val)) if width >= size => match val {
                Val::Const(v) if size < 8 => Val::Const(v & ((1u64 << (8 * size)) - 1)),
                val => val,
            },
            _ => {
                let val = self.unknown();
                state.cells.insert(cell, (size, val));
                val
            }
        }
    }

    fn read(&mut self, state: &mut State, vn: &VarnodeData) -> Val {
        let Some(space) = &vn.space else { return self.unknown() };
        if space.get_type() == spacetype::IPTR_CONSTANT {
            return Val::Const(vn.offset);
        }
        if self.is_memory(space) {
            return Val::Global(vn.offset, vn.size);
        }
        self.read_cell(state, (space.get_index(), vn.offset), vn.size)
    }

    fn write(&mut self, state: &mut State, vn: &VarnodeData, val: Val) {
        let Some(space) = &vn.space else { return };
        if self.is_memory(space) {
            if let Val::Global(at, _) = val {
                if at != vn.offset {
                    state.copied.insert(at);
                }
            }
            return;
        }
        let cell = (space.get_index(), vn.offset);
        if cell == self.abi.sp {
            // What the stack pointer has moved past is dead.
            if let Val::Unknown(id, top) = val {
                state.stack.retain(|&(base, at), _| base != id || at >= top);
            }
        }
        let end = vn.offset.saturating_add(u64::from(vn.size));
        let overlapped: Vec<Cell> = state
            .cells
            .range((cell.0, vn.offset.saturating_sub(16))..(cell.0, end))
            .filter(|(&(_, at), &(width, _))| at + u64::from(width) > vn.offset)
            .map(|(&cell, _)| cell)
            .collect();
        for cell in overlapped {
            state.cells.remove(&cell);
        }
        state.cells.insert(cell, (vn.size, val));
    }

    fn load(&mut self, state: &mut State, ptr: Val, size: u32) -> Val {
        if let Val::Unknown(id, at) = ptr {
            if let Some(&val) = state.stack.get(&(id, at)) {
                return val;
            }
        }
        self.through.insert(size);
        match ptr {
            Val::Const(at) => Val::Global(at, size),
            Val::Result(site) => Val::Through(site, size),
            Val::Unknown(id, at) => {
                let val = self.unknown();
                state.stack.insert((id, at), val);
                val
            }
            Val::Global(at, width) if width == self.abi.ptr => match (self.startup.slot)(at) {
                Some(slot) => Val::Global(slot, size),
                None => self.unknown(),
            },
            Val::Global(..) | Val::Through(..) => self.unknown(),
        }
    }

    /// The value of a computation.
    fn compute(&mut self, state: &mut State, op: &FullOp) -> Val {
        let Some(first) = op.ins.first() else { return self.unknown() };
        let same = op.ins.get(1) == Some(first);
        let a = self.read(state, first);
        let b = op.ins.get(1).map(|vn| self.read(state, vn));
        // `xor ecx,ecx` drops the old value.
        let reads = match op.opcode {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_SUBPIECE => false,
            OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB => !same,
            _ => true,
        };
        self.computed |= reads && self.status.is_some_and(|status| a == status || b == Some(status));
        // A constant operand, sign-extended from the operation's width.
        let signed = |v: u64| {
            let bits = 64 - 8 * first.size.clamp(1, 8);
            ((v << bits) as i64) >> bits
        };
        let shifted = |val: Val, by: i64| match val {
            Val::Const(v) => Some(Val::Const(v.wrapping_add_signed(by))),
            Val::Unknown(id, at) => Some(Val::Unknown(id, at.wrapping_add(by))),
            _ => None,
        };
        let val = match (op.opcode, a, b) {
            (OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT, val, _) => Some(val),
            (OpCode::CPUI_SUBPIECE, val, Some(Val::Const(0))) => Some(val),
            (OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB, _, _) if same => Some(Val::Const(0)),
            (OpCode::CPUI_INT_ADD, val, Some(Val::Const(by))) => shifted(val, signed(by)),
            (OpCode::CPUI_INT_ADD, Val::Const(by), Some(val)) => shifted(val, signed(by)),
            (OpCode::CPUI_INT_SUB, val, Some(Val::Const(by))) => shifted(val, signed(by).wrapping_neg()),
            _ => None,
        };
        val.unwrap_or_else(|| self.unknown())
    }

    /// Decode the instruction at `at` and carry `state` over it. At a call `state`
    /// becomes what the callee starts with.
    fn step(&mut self, at: u64, state: &mut State) -> Option<Step> {
        self.budget = self.budget.checked_sub(1)?;
        let mut cap = std::mem::take(&mut self.cap);
        let len = decode(self.startup.translate, at, self.startup.code_space, &mut cap)?;
        let next = at.wrapping_add(u64::from(len));
        let mut step = Step { next, falls: true, branches: Vec::new(), call: None, tail: None, returns: false };
        // Past a branch inside the instruction (a `cmov`, a `rep`) a write may not
        // happen.
        let mut maybe = false;
        for op in cap.ops() {
            let target = op.ins.first().and_then(|vn| {
                (vn.space.as_ref()?.get_type() != spacetype::IPTR_CONSTANT).then_some(vn.offset)
            });
            step.falls = true;
            match op.opcode {
                OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH => match target {
                    Some(to) => {
                        step.falls = op.opcode == OpCode::CPUI_CBRANCH;
                        step.branches.push(to);
                    }
                    None => maybe = true,
                },
                OpCode::CPUI_BRANCHIND => {
                    step.falls = false;
                    step.tail = Some(self.through_slot(state, op));
                }
                OpCode::CPUI_RETURN => {
                    step.falls = false;
                    step.returns = true;
                }
                OpCode::CPUI_CALL => step.call = Some(target.map_or(Callee::Unknown, Callee::Code)),
                OpCode::CPUI_CALLIND => step.call = Some(self.through_slot(state, op)),
                OpCode::CPUI_STORE => {
                    let (Some(ptr), Some(val)) = (op.ins.get(1), op.ins.get(2)) else { continue };
                    match (self.read(state, ptr), self.read(state, val)) {
                        (Val::Unknown(id, at), val) => {
                            state.stack.insert((id, at), val);
                        }
                        (ptr, Val::Global(from, _)) if ptr != Val::Const(from) => {
                            state.copied.insert(from);
                        }
                        _ => {}
                    }
                }
                opcode => {
                    let Some(out) = &op.out else { continue };
                    let val = match op.ins.get(1) {
                        _ if maybe => self.unknown(),
                        Some(ptr) if opcode == OpCode::CPUI_LOAD => {
                            let ptr = self.read(state, ptr);
                            self.load(state, ptr, out.size)
                        }
                        _ => self.compute(state, op),
                    };
                    self.write(state, out, val);
                }
            }
        }
        self.cap = cap;
        Some(step)
    }

    /// What the indirect call or jump `op` reaches.
    fn through_slot(&mut self, state: &mut State, op: &FullOp) -> Callee {
        match op.ins.first().map(|vn| self.read(state, vn)) {
            Some(Val::Global(slot, width)) if width == self.abi.ptr => Callee::Slot(slot),
            _ => Callee::Unknown,
        }
    }

    /// Whether the call whose callee starts with `state` is an i386 function's first
    /// act and builds its frame (`push size; push table; call __SEH_prolog4`).
    /// Returns the frame.
    fn builds_frame(&mut self, state: &mut State) -> Option<(Cell, Val)> {
        let frame = self.abi.frame.filter(|cell| !state.cells.contains_key(cell))?;
        let Val::Unknown(id, -12) = self.read_cell(state, self.abi.sp, 4) else { return None };
        match (state.stack.get(&(id, -8)), state.stack.get(&(id, -4))) {
            (Some(Val::Const(table)), Some(Val::Const(size))) if size < table => Some((frame, Val::Unknown(id, -4))),
            _ => None,
        }
    }

    /// What the code holds when the call at `site` returns, from what its callee
    /// started with.
    fn return_from(&mut self, site: u64, state: &mut State) {
        let ptr = self.abi.ptr;
        if let Some((frame, base)) = self.builds_frame(state) {
            // The locals are below it, and the stack pointer below those.
            let top = self.unknown();
            state.cells.insert(frame, (ptr, base));
            state.cells.insert(self.abi.sp, (ptr, top));
        } else if let Val::Unknown(id, at) = self.read_cell(state, self.abi.sp, ptr) {
            state.cells.insert(self.abi.sp, (ptr, Val::Unknown(id, at.wrapping_add(i64::from(ptr)))));
            state.stack.remove(&(id, at));
        }
        for cell in &self.abi.clobbered {
            state.cells.remove(cell);
        }
        state.cells.insert(self.abi.result, (ptr, Val::Result(site)));
    }

    /// The first four arguments a function starts with.
    fn arguments(&mut self, state: &mut State) -> [Val; 4] {
        let ptr = self.abi.ptr;
        if let [a, b, c, d] = self.abi.args[..] {
            return [a, b, c, d].map(|cell| self.read_cell(state, cell, ptr));
        }
        let top = self.read_cell(state, self.abi.sp, ptr);
        [1, 2, 3, 4].map(|n| match top {
            // The return address is on top of them.
            Val::Unknown(id, at) => {
                state.stack.get(&(id, at.wrapping_add(n * i64::from(ptr)))).copied().unwrap_or_else(|| self.unknown())
            }
            _ => self.unknown(),
        })
    }

    /// Follow the code from `start`, holding `state` there, to the returns of its
    /// function, and report each call to `on_call`, which answers what follows it.
    /// Returns what the result register holds at each return.
    fn follow(&mut self, start: u64, state: State, on_call: &mut dyn FnMut(Call) -> After) -> Vec<Val> {
        let mut returned = Vec::new();
        let mut seen = BTreeSet::new();
        let mut work = vec![(start, state)];
        while let Some((at, mut state)) = work.pop() {
            if seen.len() >= MAX_FUNCTION_INSNS || !seen.insert(at) {
                continue;
            }
            let Some(step) = self.step(at, &mut state) else { continue };
            if let Some(callee) = step.call.or(step.tail) {
                let args = self.arguments(&mut state);
                self.return_from(at, &mut state);
                match on_call(Call { site: at, callee, args, next: step.next, after: state.clone() }) {
                    After::Next => {}
                    After::PathEnds => continue,
                    After::Stop => return returned,
                }
            }
            if step.returns {
                let (result, ptr) = (self.abi.result, self.abi.ptr);
                returned.push(self.read_cell(&mut state, result, ptr));
            }
            work.extend(step.branches.into_iter().map(|to| (to, state.clone())));
            if step.falls {
                work.push((step.next, state));
            }
        }
        returned
    }

    /// What a function called with `args` starts with.
    fn entered(&mut self, args: [Val; 4]) -> State {
        let ptr = self.abi.ptr;
        let mut state = State::default();
        for (&cell, val) in self.abi.args.iter().zip(args) {
            state.cells.insert(cell, (ptr, val));
        }
        self.unknowns += 1;
        let stack = self.unknowns;
        state.cells.insert(self.abi.sp, (ptr, Val::Unknown(stack, 0)));
        if self.abi.args.is_empty() {
            state.stack.extend((1..).zip(args).map(|(n, val)| ((stack, n * i64::from(ptr)), val)));
        }
        state
    }

    /// Whether `routine`, called with `args`, hands `status` to an import that ends
    /// the program with it, itself or through the routines it hands it on to. One
    /// that tests it first (`if (error) ExitProcess(error);`) is no `exit`.
    fn ends_with(
        &mut self,
        routine: u64,
        args: [Val; 4],
        status: Val,
        ends: &dyn Fn(Callee) -> Option<Import>,
        depth: usize,
    ) -> bool {
        let state = self.entered(args);
        let mut ended = false;
        let mut inner = Vec::new();
        let mut itself = BTreeSet::new();
        (self.status, self.computed) = (Some(status), false);
        self.follow(routine, state, &mut |call| {
            match (ends(call.callee), call.args) {
                (Some(Import::Exit), [code, ..]) => ended |= code == status,
                (Some(Import::Terminate), [Val::Result(process), code, ..]) => {
                    ended |= code == status && itself.contains(&process);
                }
                (Some(Import::CurrentProcess), _) => {
                    itself.insert(call.site);
                }
                (None, args) if args.contains(&status) => inner.extend(call.target().map(|t| (t, args))),
                _ => {}
            }
            if ended { After::Stop } else { After::Next }
        });
        self.status = None;
        if self.computed {
            return false;
        }
        ended
            || depth > 0
                && inner.into_iter().any(|(target, args)| {
                    (self.startup.local)(target) && self.ends_with(target, args, status, ends, depth - 1)
                })
    }

    /// Whether the routine at `entry`, or the first routine below it that reads
    /// characters through a pointer, reads them two bytes at a time and never one.
    fn reads_wide_characters(&mut self, entry: u64) -> bool {
        let mut routines = vec![entry];
        for _ in 0..MAX_DEPTH {
            self.through.clear();
            let mut callees = Vec::new();
            for start in routines {
                self.follow(start, State::default(), &mut |call| {
                    callees.extend(call.target());
                    After::Next
                });
            }
            match (self.through.contains(&1), self.through.contains(&2)) {
                (false, false) => routines = callees,
                (narrow, _) => return !narrow,
            }
        }
        false
    }

    /// What the code holds after a call to a PC thunk at `callee`, which hands its
    /// own return address back in a register and leaves the others alone.
    fn through_thunk(&mut self, callee: u64, mut state: State) -> Option<State> {
        let mut at = callee;
        for _ in 0..MAX_THUNK_INSNS {
            let step = self.step(at, &mut state)?;
            if step.returns {
                return Some(state);
            }
            if step.call.is_some() || !step.branches.is_empty() {
                return None;
            }
            at = step.next;
        }
        None
    }
}

/// A function the entry point reaches: where it starts, and the call that
/// reached it, by its caller's index.
struct Reached {
    start: u64,
    from: Option<(usize, Call)>,
}

/// The user entry function a PE's startup calls, and which one it is. `data`
/// accepts an address in the image's data; `image_base` is `&__ImageBase`; `ends`
/// tells what an import does, `None` for the image's own code and for what is not
/// known. Where no call qualifies, `by_shape` offers a `main` found another way, taken
/// unless code the search has read hands its result to a routine that goes on.
pub(super) fn pe_user_entry(
    startup: &Startup,
    image_base: u64,
    data: &dyn Fn(u64) -> bool,
    ends: &dyn Fn(Callee) -> Option<Import>,
    by_shape: &dyn Fn() -> Option<u64>,
) -> Option<(u64, UserEntry)> {
    let mut reader = Reader::new(startup, false)?;
    let ptr = reader.abi.ptr;
    let mut reached = vec![Reached { start: startup.entry, from: None }];
    let mut known = BTreeSet::from([startup.entry]);
    let mut handed: Vec<(u64, Callee, [Val; 4])> = Vec::new();
    let mut level = 0..1;
    for _ in 0..=MAX_DEPTH {
        let mut found: Vec<(u64, UserEntry)> = Vec::new();
        for index in level.clone() {
            let mut calls: Vec<Call> = Vec::new();
            reader.follow(reached[index].start, State::default(), &mut |call| {
                calls.push(call);
                After::Next
            });
            let callee = |site: u64| calls.iter().find(|c| c.site == site).and_then(Call::target);
            let distinct = |[a, b, c]: [Option<u64>; 3]| {
                a.is_some() && b.is_some() && c.is_some() && a != b && b != c && a != c
            };
            handed.extend(calls.iter().filter_map(|call| match call.args[0] {
                Val::Result(site) => Some((callee(site)?, call.callee, call.args)),
                _ => None,
            }));
            for call in &calls {
                let Some(target) = call.target().filter(|&t| (startup.local)(t)) else { continue };
                // Which function the arguments say it is, the routine that fetches
                // its command line, and whether the result may be returned.
                let (is_main, line, may_return) = match call.args {
                    [Val::Through(argc, 4), Val::Through(argv, width), Val::Result(envp), _]
                        if width == ptr && distinct([argc, argv, envp].map(callee)) =>
                    {
                        (true, None, true)
                    }
                    [Val::Global(argc, 4), Val::Global(argv, w), Val::Global(envp, x), _]
                        if w == ptr
                            && x == ptr
                            && distinct([argc, argv, envp].map(|at| Some(at).filter(|&at| data(at))))
                            && call.after.copied.contains(&envp) =>
                    {
                        (true, None, false)
                    }
                    [Val::Const(base), Val::Const(0), line, _] if base == image_base => {
                        // A command line is fetched. A fixed string is some title.
                        if matches!(line, Val::Const(_)) {
                            continue;
                        }
                        let fetched = if let Val::Result(site) = line { callee(site) } else { None };
                        (false, fetched, true)
                    }
                    _ => continue,
                };
                // The status an import ends the program with is another routine's.
                let other_status = calls.iter().any(|end| {
                    let Val::Result(site) = end.args[0] else { return false };
                    site != call.site
                        && ends(end.callee) == Some(Import::Exit)
                        && callee(site).is_some_and(|t| t != target && (startup.local)(t))
                });
                if other_status || !exits_with(&mut reader, &reached, (index, call), may_return, ends) {
                    continue;
                }
                let kind = if is_main {
                    UserEntry::Main
                } else {
                    let line = line.filter(|&t| (startup.local)(t));
                    UserEntry::WinMain { wide: line.is_some_and(|t| reader.reads_wide_characters(t)) }
                };
                if !found.contains(&(target, kind)) {
                    found.push((target, kind));
                }
            }
            for call in calls {
                if let Some(target) = call.target().filter(|&t| (startup.local)(t)) {
                    if known.insert(target) {
                        reached.push(Reached { start: target, from: Some((index, call)) });
                    }
                }
            }
        }
        match found[..] {
            [] => {}
            [hit] => return Some(hit),
            _ => break,
        }
        level = level.end..reached.len();
    }
    let main = by_shape()?;
    reader.budget = MAX_INSNS;
    let goes_on = handed.into_iter().filter(|&(from, ..)| from == main).any(|(_, to, args)| match (ends(to), to) {
        (Some(import), _) => import != Import::Exit,
        (None, Callee::Code(to)) if (startup.local)(to) => !reader.ends_with(to, args, args[0], ends, MAX_EXIT_DEPTH),
        _ => false,
    });
    (!goes_on).then_some((main, UserEntry::Main))
}

/// Whether the result of `call`, made by the function at an index of `reached`,
/// becomes the program's exit status: some path hands it, as the first argument, to
/// an import that ends the program with it or to a routine that does the same; or,
/// where `may_return`, returns it to a caller for which the same holds. The other
/// paths may only return it: none may test it, end the program with something else or
/// return a constant (`if (error) ExitProcess(error); Run(); ExitProcess(0);`).
fn exits_with(
    reader: &mut Reader,
    reached: &[Reached],
    call: (usize, &Call),
    may_return: bool,
    ends: &dyn Fn(Callee) -> Option<Import>,
) -> bool {
    let mut next = Some(call);
    while let Some((index, call)) = next {
        let result = Val::Result(call.site);
        let (mut exits, mut goes_on) = (false, false);
        let mut returned = Vec::new();
        let mut known = BTreeSet::new();
        let mut starts = vec![(call.next, call.after.clone())];
        while let Some((at, state)) = starts.pop() {
            let mut handed = Vec::new();
            (reader.status, reader.computed) = (Some(result), false);
            returned.extend(reader.follow(at, state, &mut |later| {
                let passed = later.args[0] == result;
                match ends(later.callee) {
                    Some(Import::Exit) => {
                        exits |= passed;
                        goes_on |= !passed;
                        After::PathEnds
                    }
                    None if passed => {
                        handed.push(later);
                        After::PathEnds
                    }
                    _ => After::Next,
                }
            }));
            reader.status = None;
            goes_on |= reader.computed;
            for later in handed.into_iter().filter(|later| known.insert(later.site)) {
                let routine = later.target().filter(|&t| (reader.startup.local)(t));
                if routine.is_some_and(|t| reader.ends_with(t, later.args, result, ends, MAX_EXIT_DEPTH)) {
                    exits = true;
                    // It may return (`if (fatal) ExitProcess(error);`).
                    reader.follow(later.next, later.after, &mut |past| {
                        goes_on |= ends(past.callee) == Some(Import::Exit);
                        if goes_on { After::Stop } else { After::Next }
                    });
                } else {
                    starts.push((later.next, later.after));
                }
            }
        }
        if exits {
            return !goes_on && !returned.iter().any(|val| matches!(val, Val::Const(_)));
        }
        if !may_return || !returned.contains(&result) {
            return false;
        }
        next = reached[index].from.as_ref().map(|(caller, call)| (*caller, call));
    }
    false
}

/// The `main` an ELF's `_start` hands the C runtime. `pointer` reads the pointer
/// the loaded image holds at an address (`_start` may load `main` from its GOT).
pub(super) fn elf_main(startup: &Startup, pointer: &dyn Fn(u64) -> Option<u64>) -> Option<u64> {
    let mut reader = Reader::new(startup, true)?;
    let ptr = reader.abi.ptr;
    let Val::Unknown(stack, _) = reader.unknown() else { return None };
    let (argc, argv) = (reader.unknown(), Val::Unknown(stack, i64::from(ptr)));
    let mut state = State::default();
    state.cells.insert(reader.abi.sp, (ptr, Val::Unknown(stack, 0)));
    state.stack.insert((stack, 0), argc);
    let mut mains = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut work = vec![(startup.entry, state)];
    while let Some((at, mut state)) = work.pop() {
        if seen.len() >= MAX_START_INSNS || !seen.insert(at) {
            continue;
        }
        let Some(step) = reader.step(at, &mut state) else { continue };
        // A compiler makes a jump of a last call.
        if step.call.is_some() || !step.falls {
            let [main, count, vector, _] = reader.arguments(&mut state);
            if count == argc && vector == argv {
                mains.extend(match main {
                    Val::Const(at) => Some(at),
                    Val::Global(slot, width) if width == ptr => pointer(slot),
                    _ => None,
                });
                continue;
            }
        }
        if let Some(callee) = step.call {
            let target = match callee {
                Callee::Code(at) => Some(at).filter(|&t| (startup.local)(t)),
                _ => None,
            };
            let entered = state.clone();
            let thunk = target.and_then(|t| reader.through_thunk(t, state.clone()));
            let after = thunk.unwrap_or_else(|| {
                reader.return_from(at, &mut state);
                state
            });
            work.push((step.next, after));
            work.extend(target.map(|t| (t, entered)));
            continue;
        }
        work.extend(step.branches.into_iter().map(|to| (to, state.clone())));
        if step.falls {
            work.push((step.next, state));
        }
    }
    match mains.into_iter().collect::<Vec<_>>()[..] {
        [main] if (startup.local)(main) => Some(main),
        _ => None,
    }
}
