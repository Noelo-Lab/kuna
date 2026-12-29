//! (kuna `machomain`) What the calls of a Mach-O `main` take of the arguments
//! `dyld` passed it.
//!
//! A `main` that only hands its arguments on, `return run(argc, argv);`, reads
//! none of them: the registers still hold them when it reaches `run`. Its own
//! recovery sees a call of `run` with no argument set up, and declares
//! `int main(void)`. Declaring the arguments instead makes each a value every
//! call may be handed, and `ign(); puts(argv[1]);` then prints `ign(argc)`.
//!
//! The callee settles both. [`seed`] walks `main`'s raw p-code for the calls an
//! argument register reaches unwritten, no other call before them, and asks the
//! callee about it ([`Asked`]): a declaration names what it takes, and otherwise
//! its instructions are read, through the calls and tail calls they hand the
//! register on to, up to a read, a write or a return.
//!
//! - A register some callee takes is an argument of `main`, so the drive
//!   declares it. A callee the walk cannot answer for (an import with no
//!   declaration, an indirect call) may take `argc` and `argv`; `envp` and
//!   `apple` need a callee shown to take them. Where it is shown to, the call
//!   passes it ([`hands_on`]).
//! - A register the callee is shown not to take is no argument of that call
//!   ([`shed`]), as long as no later register is: the list has no holes.
//!
//! The same walk notes the registers `main`'s own instructions read, so the drive
//! declares such a `main` before its pipeline runs, not by running it twice.

use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::fspec::{FuncCallSpecs, PrototypePieces};
use crate::funcdata::Funcdata;
use crate::kuna_calleedeadarg::{compares_with_itself, is_value_erasing, skip_input, EntryEmit, RawOp};
use crate::kuna_elfmaindecl::Slot;

/// How many instructions one question may read.
const MAX_INSTRUCTIONS: usize = 4096;

/// How many the questions of one `main` may read together, so that one that
/// dispatches to hundreds of callees is not held up by them.
const MAX_IN_ALL: usize = 8 * MAX_INSTRUCTIONS;

/// How many of the runtime's arguments an unanswered call may take: the two a
/// `main` is declared with.
const ASSUMED: usize = 2;

/// The variadic library functions whose last named parameter is a format.
const FORMATTED: [&str; 6] = ["syslog", "err", "errx", "warn", "warnx", "NSLog"];

/// What the calls of one `main` take of its arguments.
#[derive(Debug, Default)]
pub struct Handed {
    /// The runtime's arguments, in order.
    slots: Vec<Slot>,
    /// By a call's address, the arguments that reach it unwritten: those the
    /// callee does not take, and those it is shown to.
    sites: Vec<(u64, Mask, Mask)>,
    /// Does the target pass every variable argument on the stack?
    stack_variadics: bool,
}

/// What a callee does with a value the caller left in an argument register.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Take {
    No,
    Unknown,
    Yes,
}

/// The argument registers a question is about, one bit each.
type Mask = u16;

/// Find the calls that `fd`'s runtime arguments reach, and what each takes.
///
/// Returns through which argument to lock the declaration, before the pipeline
/// runs: the last one a call takes, or may take, or an instruction reads. `None`
/// where no call does and the instructions read the first arguments or none:
/// those the pipeline recovers, less any whose value nothing uses.
///
/// Runs right after the flow build, on the lifted p-code: that is the last point
/// the translator can read a callee at. A convention that passes them on the
/// stack leaves nothing for a call to be handed in place.
pub fn seed(arch: &Architecture, fd: &mut Funcdata, slots: &[Slot]) -> Option<usize> {
    if slots.iter().any(|s| s.addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)) {
        fd.kuna_set_main_handed(Some(Rc::default()));
        return None;
    }
    let (calls, read) = reached_calls(fd, slots);
    let (mut through, mut left) = (0, MAX_IN_ALL);
    let mut handed = Handed { slots: slots.to_vec(), stack_variadics: stack_variadics(arch), ..Handed::default() };
    for (op, live, constants) in calls {
        let Some(site) = fd.obank().get(op).map(|o| o.get_addr().get_offset()) else { continue };
        let takes = call_takes(arch, fd, op, slots, live, &constants, &mut left);
        let (mut unread, mut taken) = (0, 0);
        for (i, take) in takes.into_iter().enumerate().filter(|(i, _)| live & (1 << i) != 0) {
            match take {
                Take::Yes => {
                    through = through.max(i + 1);
                    taken |= 1 << i;
                }
                Take::Unknown if i < ASSUMED => through = through.max(i + 1),
                Take::Unknown => {}
                Take::No => unread |= 1 << i,
            }
        }
        handed.sites.push((site, unread, taken));
    }
    fd.kuna_set_main_handed(Some(Rc::new(handed)));
    let first_ones = read & (read + 1) == 0;
    (through > 0 || !first_ones).then(|| through.max((Mask::BITS - read.leading_zeros()) as usize))
}

/// Drop from the call `fc` the trailing arguments that are `main`'s own
/// incoming ones, in registers its callee does not take, and the variable ones
/// past those its constant format converts.
///
/// The second are the slots an unoptimized AArch64 `main` spills its arguments
/// to: they follow the outgoing ones, and a declared argument is a value there.
pub fn shed(fc: &mut FuncCallSpecs, data: &Funcdata) {
    let Some(handed) = data.kuna_main_handed() else { return };
    let Some(call) = data.obank().get(fc.get_op()) else { return };
    let site = call.get_addr().get_offset();
    let end = converted_end(data, handed, fc);
    let (unread, taken) = handed.sites.iter().find(|(at, ..)| *at == site).map_or((0, 0), |&(_, u, t)| (u, t));
    let on_stack = handed.stack_variadics && fc.is_dotdotdot();
    if unread == 0 && end.is_none() {
        return;
    }
    let registers = match fc.proto().has_model() {
        true => super::kuna_passthrough::general_arg_registers(fc.proto().model()),
        false => Vec::new(),
    };
    let active = fc.get_active_input();
    let mut own = Vec::new();
    let mut kept = (Mask::BITS - taken.leading_zeros()) as usize;
    for i in 0..active.get_num_trials() {
        let trial = active.get_trial(i);
        if !trial.is_active() {
            continue;
        }
        let (at, size) = (trial.get_address(), trial.get_size());
        let stack = at.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE);
        if stack && end.is_some_and(|end| at.get_offset() >= end) {
            own.push((i, usize::MAX));
            continue;
        }
        if stack && on_stack {
            continue;
        }
        let slot = handed.slots.iter().position(|s| overlaps(at, size, &s.addr, s.size));
        let mine = slot.filter(|p| {
            unread & (1 << p) != 0 && call.get_in(trial.get_slot()).is_some_and(|vn| own_argument(data, vn, at, size))
        });
        if let Some(p) = mine {
            own.push((i, p));
        } else if let Some(p) = slot {
            kept = kept.max(p + 1);
        } else if stack || registers.iter().any(|(a, s)| overlaps(at, size, a, *s)) {
            kept = usize::MAX;
        }
    }
    for (i, p) in own {
        if p >= kept {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// Does the call `idx` hand on `main`'s own argument in `[addr, addr+size)`, its
/// value `vn` there, to a callee shown to take it?
pub fn hands_on(data: &Funcdata, idx: int4, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let Some(handed) = data.kuna_main_handed() else { return false };
    let Some(call) = data.obank().get(data.get_call_specs(idx).get_op()) else { return false };
    let site = call.get_addr().get_offset();
    let taken = handed.sites.iter().find(|(at, ..)| *at == site).map_or(0, |&(_, _, taken)| taken);
    handed.slots.iter().enumerate().any(|(i, s)| taken & (1 << i) != 0 && overlaps(addr, size, &s.addr, s.size))
        && own_argument(data, vn, addr, size)
}

/// Where the stack arguments of the variadic call `fc` end: one eight-byte slot
/// for each argument its constant format converts, on a target that passes
/// every variable argument there.
fn converted_end(data: &Funcdata, handed: &Handed, fc: &FuncCallSpecs) -> Option<u64> {
    if !handed.stack_variadics || !fc.is_dotdotdot() || !fc.proto().is_input_locked() || !takes_format(fc.get_name()) {
        return None;
    }
    let format = fc.proto().get_param(fc.proto().num_params().checked_sub(1)?)?;
    let active = fc.active_input();
    let index = active.which_trial(&format.get_address(), format.get_size());
    let call = data.obank().get(fc.get_op())?;
    let vn = (index >= 0).then(|| call.get_in(active.get_trial(index).get_slot())).flatten()?;
    let (value, width) = super::kuna_varargforward::constant_value(data, vn, 0)?;
    converted(data, value, width, call.get_addr()).map(|n| 8 * n as u64)
}

/// How many arguments the constant format at `value` converts.
fn converted(data: &Funcdata, value: u64, width: int4, point: &Address) -> Option<usize> {
    let format = super::kuna_formatwitness::pointed_readonly_format(data, value, width, point)?;
    match format.contains(&b'%') {
        true => super::kuna_formatwitness::printf_argument_count(&format),
        false => Some(0),
    }
}

fn overlaps(a: &Address, asize: int4, b: &Address, bsize: int4) -> bool {
    a.overlap(0, b, bsize) >= 0 || b.overlap(0, a, asize) >= 0
}

/// Is `vn` nothing but the function's own incoming value of the register
/// `[addr, addr+size)`, whole or put together from its pieces?
fn own_argument(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let mut todo = vec![vn];
    let mut seen = Vec::new();
    while let Some(cur) = todo.pop() {
        if seen.contains(&cur) {
            continue;
        }
        if seen.len() >= 32 {
            return false;
        }
        seen.push(cur);
        let Some(v) = data.vbank().get(cur) else { return false };
        if v.is_input() {
            if !overlaps(v.get_addr(), v.get_size(), addr, size) {
                return false;
            }
            continue;
        }
        let Some(op) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
                todo.extend(op.get_in(0));
            }
            OpCode::CPUI_PIECE | OpCode::CPUI_MULTIEQUAL => todo.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
            _ => return false,
        }
    }
    true
}

/// Each call of `fd` some path from the entry reaches with an argument register
/// neither written nor behind another call, with the set of those registers and
/// the constants its block loaded for it; and the registers some instruction
/// reads on such a path.
fn reached_calls(fd: &Funcdata, slots: &[Slot]) -> (Vec<(OpId, Mask, Constants)>, Mask) {
    let n = fd.bblocks_get_size();
    let index_of = |bl| fd.bblocks_ref().block(bl).get_index() as usize;
    let all: Mask = (1 << slots.len()) - 1;
    let mut into = vec![0 as Mask; n.max(0) as usize];
    let mut calls: HashMap<OpId, (Mask, Constants)> = HashMap::new();
    let mut order = Vec::new();
    let mut read: Mask = 0;
    let mut todo = Vec::new();
    for i in 0..n {
        let b = fd.bblocks_ref().block(fd.bblocks_get_block(i));
        if b.size_in() == 0 || b.is_entry_point() {
            into[i as usize] = all;
            todo.push(i as usize);
        }
    }
    while let Some(i) = todo.pop() {
        let bl = fd.bblocks_get_block(i as int4);
        let mut live = into[i];
        let mut held = Held::default();
        let mut cur = fd.bb_op_head(bl);
        while let Some(id) = cur.filter(|_| live != 0) {
            let Some(op) = fd.obank().get(id) else { break };
            cur = op.basic_neighbours().1;
            let place = |v: VarnodeId| {
                fd.vbank().get(v).map(|v| VarnodeData {
                    space: v.get_addr().get_space().cloned(),
                    offset: v.get_offset(),
                    size: v.get_size() as u32,
                })
            };
            let ins: Vec<VarnodeData> = (0..op.num_input()).filter_map(|k| op.get_in(k).and_then(place)).collect();
            let raw = RawOp { opc: op.code(), out: op.get_out().and_then(place), ins };
            if !is_value_erasing(&raw) && !compares_with_itself(&raw) {
                for (k, s) in slots.iter().enumerate().filter(|(k, _)| live & (1 << k) != 0) {
                    let reads = |v: &VarnodeData| address_of(v).is_some_and(|a| overlaps(&a, v.size as int4, &s.addr, s.size));
                    if raw.ins.iter().any(reads) {
                        read |= 1 << k;
                    }
                }
            }
            if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                let probe = fd
                    .get_call_specs_index(id)
                    .is_some_and(|k| crate::kuna_chkstkdarwin::calls_probe(fd, fd.get_call_specs(k)));
                if !probe {
                    let known = calls.entry(id).or_insert_with(|| {
                        order.push(id);
                        (0, held.registers.clone())
                    });
                    known.0 |= live;
                    live = 0;
                }
                continue;
            }
            if let Some(out) = raw.out {
                held.write(raw.opc, &out, &raw.ins, true);
                for (k, s) in slots.iter().enumerate() {
                    if address_of(&out).is_some_and(|a| overlaps(&a, out.size as int4, &s.addr, s.size)) {
                        live &= !(1 << k);
                    }
                }
            }
        }
        if live == 0 {
            continue;
        }
        let b = fd.bblocks_ref().block(bl);
        for k in 0..b.size_out() {
            let to = index_of(b.get_out(k));
            if to < into.len() && into[to] | live != into[to] {
                into[to] |= live;
                todo.push(to);
            }
        }
    }
    let calls = order
        .into_iter()
        .filter_map(|op| calls.remove(&op).map(|(live, constants)| (op, live, constants)))
        .collect();
    (calls, read)
}

/// What the call `op` of `main` takes of the arguments in `live`, reading at
/// most `left` instructions.
fn call_takes(
    arch: &Architecture,
    fd: &Funcdata,
    op: OpId,
    slots: &[Slot],
    live: Mask,
    constants: &Constants,
    left: &mut usize,
) -> Vec<Take> {
    let unknown = vec![Take::Unknown; slots.len()];
    let Some(fc) = fd.get_call_specs_index(op).map(|k| fd.get_call_specs(k)) else { return unknown };
    let Some(mut asked) = Asked::new(arch, fd, slots) else { return unknown };
    if fc.proto().is_input_locked() {
        let mut pieces = PrototypePieces::default();
        fc.proto().get_pieces(&mut pieces);
        pieces.name = fc.get_name().to_string();
        asked.declared(&pieces, live, constants);
        return asked.answer(left);
    }
    let entry = fc.get_entry_address().clone();
    let is_call = fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_CALL);
    if !is_call || entry.is_invalid() || entry == *fd.get_address() {
        return unknown;
    }
    asked.enter(&entry, live, constants);
    asked.answer(left)
}

/// Does the target pass every variable argument on the stack, as Apple's AArch64
/// convention does?
fn stack_variadics(arch: &Architecture) -> bool {
    arch.image_apple && arch.archid.split(':').next() == Some("AARCH64")
}

/// A register-space constant a path has set, by offset.
type Constants = HashMap<u64, u64>;

/// The constants a run of p-code holds in registers and temporaries: enough for
/// the `lea` or `mov` that loads a string's address.
#[derive(Default)]
struct Held {
    registers: Constants,
    temporaries: HashMap<u64, u64>,
}

impl Held {
    fn read(&self, v: &VarnodeData) -> Option<u64> {
        let space = v.space.as_ref()?;
        match space.get_type() {
            spacetype::IPTR_CONSTANT => Some(v.offset),
            spacetype::IPTR_INTERNAL => self.temporaries.get(&v.offset).copied(),
            _ if space.get_name() == "register" => self.registers.get(&v.offset).copied(),
            _ => None,
        }
    }

    /// `out = opc(ins)`, which a branch inside the instruction may skip unless it
    /// `runs`.
    fn write(&mut self, opc: OpCode, out: &VarnodeData, ins: &[VarnodeData], runs: bool) {
        let value = match (opc, ins) {
            (OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT, [a, ..]) => self.read(a),
            (OpCode::CPUI_INT_ADD, [a, b]) => self.read(a).zip(self.read(b)).map(|(a, b)| a.wrapping_add(b)),
            _ => None,
        };
        let Some(space) = out.space.as_ref() else { return };
        let to = match space.get_type() {
            spacetype::IPTR_INTERNAL => &mut self.temporaries,
            _ if space.get_name() == "register" => &mut self.registers,
            _ => return,
        };
        match value.filter(|_| runs) {
            Some(c) => to.insert(out.offset, c),
            None => to.remove(&out.offset),
        };
    }
}

/// A path of an [`Asked`] question, where it goes on.
struct Path {
    at: Address,
    /// The caller's registers nothing on the path wrote.
    live: Mask,
    /// Every argument register nothing wrote since the function was entered.
    unwritten: Mask,
    constants: Constants,
    /// The function the path is in, an index into [`Asked::functions`].
    function: usize,
}

/// One question: which of the argument registers does the code reached from a
/// call read before writing?
struct Asked<'a> {
    arch: &'a Architecture,
    fd: &'a Funcdata,
    /// The integer argument registers in order, the runtime's arguments first.
    regs: Vec<(Address, int4)>,
    slots: usize,
    traps: Vec<u32>,
    takes: Vec<Take>,
    todo: Vec<Path>,
    /// Of each function entered, the argument registers it reads itself, and
    /// those of them that hold the caller's value.
    functions: Vec<(Mask, Mask)>,
    /// By address, [`Path::live`] and [`Path::unwritten`] of the paths through
    /// it, and the constants all of them held.
    visited: HashMap<u64, (Mask, Mask, Constants)>,
}

impl<'a> Asked<'a> {
    fn new(arch: &'a Architecture, fd: &'a Funcdata, slots: &[Slot]) -> Option<Self> {
        let model = arch.default_fp()?;
        let regs = crate::p4_calls::kuna_passthrough::general_arg_registers(model);
        let first = regs.len() <= 16
            && regs.len() >= slots.len()
            && slots.iter().zip(&regs).all(|(s, (a, size))| overlaps(&s.addr, s.size, a, *size));
        if !first {
            return None;
        }
        let traps = crate::kuna_syscallregs::userop_ids(
            &arch.userops,
            crate::kuna_syscallregs::SyscallFamily::from_archid(&arch.archid),
        );
        let slots = slots.len();
        let takes = vec![Take::No; regs.len()];
        Some(Asked { arch, fd, regs, slots, traps, takes, todo: Vec::new(), functions: Vec::new(), visited: HashMap::new() })
    }

    /// A path enters the function at `entry` with `live` not written.
    fn enter(&mut self, entry: &Address, live: Mask, constants: &Constants) {
        if let Some(pieces) = self.arch.symboltab.function_proto_pieces_across_scopes(entry) {
            let open = pieces.first_var_arg_slot == PrototypePieces::RECOVERED_INPUT_TAIL
                || (pieces.has_open_input_tail() && !pieces.kuna_library_table);
            if !open {
                let pieces = pieces.clone();
                self.declared(&pieces, live, constants);
                return;
            }
        }
        self.functions.push((0, 0));
        self.todo.push(Path {
            at: entry.clone(),
            live,
            unwritten: self.file(),
            constants: Constants::new(),
            function: self.functions.len() - 1,
        });
    }

    /// The declaration `pieces` answers for `live`: the registers of its named
    /// parameters are taken, and of a variadic one's others as many as its
    /// constant format converts.
    fn declared(&mut self, pieces: &PrototypePieces, live: Mask, constants: &Constants) {
        let mut storage = Vec::new();
        let laid = self.arch.default_fp().is_some_and(|m| {
            m.assign_parameter_storage(pieces, &mut storage, true, self.arch.types(), self.arch.manage()).is_ok()
        });
        if !laid || storage.len() != pieces.intypes.len() + 1 {
            self.note(live, Take::Unknown);
            return;
        }
        let mut named: Mask = 0;
        for p in storage.iter().skip(1) {
            let size = p.type_.as_ref().map_or(0, |t| t.get_size());
            named |= self.registers(&p.addr, size);
        }
        self.note(live & named, Take::Yes);
        let rest = live & !named;
        if !pieces.has_open_input_tail() || stack_variadics(self.arch) || rest == 0 {
            return;
        }
        let converted = storage
            .last()
            .filter(|_| storage.len() > 1 && takes_format(&pieces.name))
            .and_then(|p| constants.get(&p.addr.get_offset()))
            .and_then(|&at| converted(self.fd, at, self.arch.types().get_size_of_pointer(), self.fd.get_address()));
        let mut left = converted.unwrap_or(usize::MAX);
        for i in 0..self.regs.len() {
            if named & (1 << i) == 0 && left > 0 {
                self.note(rest & (1 << i), Take::Unknown);
                left -= 1;
            }
        }
    }

    /// The argument registers `[addr, addr+size)` overlaps.
    fn registers(&self, addr: &Address, size: int4) -> Mask {
        self.regs
            .iter()
            .enumerate()
            .filter(|(_, (a, s))| overlaps(addr, size, a, *s))
            .fold(0, |mask, (i, _)| mask | (1 << i))
    }

    fn note(&mut self, mask: Mask, take: Take) {
        for (i, known) in self.takes.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *known = (*known).max(take);
            }
        }
    }

    /// Every argument register.
    fn file(&self) -> Mask {
        ((1u32 << self.regs.len()) - 1) as Mask
    }

    /// Read every path, and say what became of the runtime's arguments. Takes
    /// the instructions read off `left`.
    fn answer(mut self, left: &mut usize) -> Vec<Take> {
        let mut budget = MAX_INSTRUCTIONS.min(*left);
        while let Some(mut path) = self.todo.pop() {
            if path.live == 0 {
                continue;
            }
            let key = path.at.get_offset();
            if let Some((live, unwritten, held)) = self.visited.get(&key) {
                path.constants.retain(|k, v| held.get(k) == Some(v));
                let known = (*live, *unwritten);
                path.live |= live;
                path.unwritten |= unwritten;
                if (path.live, path.unwritten) == known && path.constants.len() == held.len() {
                    continue;
                }
            }
            self.visited.insert(key, (path.live, path.unwritten, path.constants.clone()));
            if budget == 0 {
                self.note(path.live, Take::Unknown);
                continue;
            }
            budget -= 1;
            *left -= 1;
            self.step(path);
        }
        // A function that reads the last argument register is a variadic one saving
        // them all, or takes that many arguments: neither says the caller set these.
        let last = self.file() & !(self.file() >> 1);
        for (reads, taken) in std::mem::take(&mut self.functions) {
            self.note(taken, if reads & last != 0 { Take::Unknown } else { Take::Yes });
        }
        self.takes.truncate(self.slots);
        self.takes
    }

    /// One instruction of a path.
    fn step(&mut self, path: Path) {
        let Path { at, mut live, mut unwritten, constants, function } = path;
        let mut emit = EntryEmit::default();
        let len = match self.arch.translate().one_instruction(&mut emit, &at) {
            Ok(n) if n > 0 => n,
            _ => return self.note(live, Take::Unknown),
        };
        let mut held = Held { registers: constants, ..Held::default() };
        for op in &emit.ops {
            if !is_value_erasing(op) && !compares_with_itself(op) {
                for (i, v) in op.ins.iter().enumerate() {
                    if let Some(a) = address_of(v).filter(|_| !skip_input(op.opc, i)) {
                        let read = self.registers(&a, v.size as int4);
                        self.functions[function].0 |= unwritten & read;
                        self.functions[function].1 |= live & read;
                    }
                }
            }
            match op.opc {
                OpCode::CPUI_CALL => {
                    match op.ins.first().and_then(address_of) {
                        Some(target) => self.enter(&target, live, &held.registers),
                        None => self.note(live, Take::Unknown),
                    }
                    return;
                }
                OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND => return self.note(live, Take::Unknown),
                OpCode::CPUI_CALLOTHER if op.ins.first().is_some_and(|v| self.traps.contains(&(v.offset as u32))) => {
                    return self.note(live, Take::Unknown);
                }
                OpCode::CPUI_RETURN if !emit.internal_flow => return,
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                    let inside =
                        op.ins.first().and_then(|v| v.space.as_ref()).is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT);
                    if !inside {
                        match op.ins.first().and_then(address_of) {
                            Some(t) if self.arch.symboltab.function_proto_pieces_across_scopes(&t).is_some() => {
                                self.enter(&t, live, &held.registers)
                            }
                            Some(t) => {
                                self.todo.push(Path { at: t, live, unwritten, constants: held.registers.clone(), function })
                            }
                            None => self.note(live, Take::Unknown),
                        }
                        if op.opc == OpCode::CPUI_BRANCH && !emit.internal_flow {
                            return;
                        }
                    }
                }
                _ => {}
            }
            let Some(out) = &op.out else { continue };
            // A write an instruction branches around may not happen.
            held.write(op.opc, out, &op.ins, !emit.internal_flow);
            if let Some(a) = address_of(out).filter(|_| !emit.internal_flow) {
                let written = self.registers(&a, out.size as int4);
                live &= !written;
                unwritten &= !written;
            }
        }
        self.todo.push(Path { at: &at + len as i64, live, unwritten, constants: held.registers, function });
    }
}

/// Is the last named parameter of the variadic library function `name` a format?
fn takes_format(name: &str) -> bool {
    let name = name.trim_start_matches('_');
    name.ends_with("printf") || name.ends_with("scanf") || FORMATTED.contains(&name)
}

fn address_of(v: &VarnodeData) -> Option<Address> {
    let space: &Rc<AddrSpace> = v.space.as_ref()?;
    (space.get_type() == spacetype::IPTR_PROCESSOR).then(|| Address::new(Rc::clone(space), v.offset))
}
