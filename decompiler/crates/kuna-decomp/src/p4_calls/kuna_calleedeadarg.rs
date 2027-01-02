//! (kuna) Drop a recovered call argument the callee's own body proves it never
//! reads.
//!
//! # The symptom
//!
//! One Mach-O arm64 crackme, decompiled by kuna, contradicts itself inside a
//! single file:
//!
//! ```text
//! int _secret_function(void);          // the header kuna itself emits
//! ...
//!   v3 = scanf("%d",&v2);
//!   if (v2 == 0x539)
//!     _secret_function(v3);            // called with an argument anyway
//! ```
//!
//! That is not C: the declaration and the call cannot both be right, so the
//! export does not recompile and an agent reading the output cannot tell whether
//! the callee consumes the passed value. The disassembly settles it — the callee
//! is `stp x29,x30,[sp,#-0x10]!; mov x29,sp; adrp x0,…; add x0,x0,#0xeec; bl
//! printf; …`, which OVERWRITES `x0` before it ever reads it.
//!
//! # Why the call site invents the argument
//!
//! `ActionActiveParam` recovers an unlocked callee's argument list from the
//! CALLER's data flow alone (`FuncCallSpecs::checkInputTrialUse`, `fspec.cc:5592`):
//! a trial is *active* when the ABI's argument register holds a value the caller
//! wrote and does not otherwise use. Here `w0` holds `scanf`'s return value,
//! nothing else consumes it, and `AncestorRealistic` returns `pop_solid` for a
//! Varnode defined by a CALL — so the trial is admitted. Every ingredient of that
//! decision is on the caller's side of the call, and on the caller's side the
//! evidence really is ambiguous: a live argument register at a call to an
//! unprototyped callee is exactly what a real argument looks like. The
//! `entrymainproto` record already names this as kuna's standing behaviour
//! ("at any unprototyped callee reached with a live argument register").
//!
//! `calleearity`/`calleearityfwd` cannot help: they reconcile a call against a
//! SIBLING call to the same callee in the same function, they are only ever
//! additive, and here there is exactly one call site.
//!
//! # The evidence this pass adds
//!
//! The callee's own body, read directly. [`probe_callee_entry_dead`] decodes the
//! callee starting at its entry and answers one question per register range:
//! *does every path from the entry WRITE these bytes before reading them?* If it
//! does, the register is dead on entry and cannot be carrying a parameter.
//!
//! That evidence alone is not enough to act on, and the second half is what keeps
//! this pass off real argument lists. The veto also requires the value in the
//! register to be an earlier call's **leftover result** — not something the
//! caller loaded, computed, or received as its own parameter
//! ([`is_leftover_call_result`]). Two reasons. It is the shape the symptom is
//! actually made of, since only a value the caller never placed can be an
//! argument by coincidence. And a caller that DID place a value there is passing
//! an argument the callee happens to ignore (`int dm_init(bool of_live)` built
//! with `of_live` compiled out is a real one): dropping it would be a judgement
//! about the source, and — worse — dropping a LEADING one punches a hole in the
//! register argument list that `ParamListStandard::fillinMap`'s positional rules
//! read as the end of the list, taking every later argument with it. Measured on
//! u-boot ARM, requiring only the callee evidence emptied the argument lists of
//! `do_bootm(ctx->cmdtp,0,v2,bootm_argv)` and
//! `ubifs_scan_a_node(a0,v9,v11,a1,v1,1)` exactly that way.
//!
//! With both conditions met the trial is scored `no-use` like any other
//! definitely-unused trial — the CALL input is freed and the argument
//! disappears.
//!
//! This is the same shape of evidence as the callee-body probe `rustabi` takes
//! for the call OUTPUT seam ([`crate::kuna_rustabi::probe_callee_return_writes`]),
//! and it is taken the same way: from the driver, right after the flow build,
//! because the per-function `ArchContext` the pipeline runs against carries the
//! load image but no translator. Results are cached per callee entry on the
//! `Architecture`, so each distinct body is decoded once per run.
//!
//! # What the walk can prove, and what it refuses to
//!
//! The claim is one-sided: `dead` means *no counter-example was found on a walk
//! that covered every path*, and everything the walk cannot see makes it decline.
//!
//! * Each path carries the set of register bytes already written on it. A read of
//!   a byte not in that set is a **read-before-write** and vetoes those bytes for
//!   the whole callee.
//! * Every path ENDS somewhere — at a `RETURN`, at a nested
//!   `CALL`/`CALLIND`, at a `CALLOTHER` with no output or a system call's (one
//!   that only computes a value, such as AArch64's fixed-point `scvtf`, is read
//!   through), at an unresolved `BRANCHIND`, at a `LOAD`/
//!   `STORE` naming the register space (an indexed register file), or at an
//!   undecodable instruction — and the register must already be WRITTEN when it
//!   does (a `CALLOTHER` with no output that a direct `CALL` handed a stack
//!   argument follows in its own instruction, Thumb `bl`'s mode switch, ends
//!   nothing). Past that point the walk is not reading the code that runs, so only
//!   bytes already written stay provable. That is what lets a body which
//!   overwrites `x0` and then calls `printf` still prove `x0` dead, while a body
//!   whose first act is a call proves nothing.
//! * Requiring the write is not the same as requiring the absence of a read, and
//!   the difference is load-bearing. A callee whose entire body is `ret` reads
//!   nothing at all, so a "never read" rule would declare EVERY register dead
//!   there and delete the arguments of every stub, thunk and placeholder in the
//!   image — which is exactly what the `stackreturn` datatest (three callees
//!   that are one `c3` byte each) catches. The claim this pass makes is the
//!   positive one: the callee demonstrably CLOBBERS the register, so the value
//!   the caller left there cannot be reaching it.
//! * An instruction whose p-code contains an internal (constant-space) branch is
//!   scored against the set it was ENTERED with plus its writes no such branch
//!   may skip, and credits no other: a conditionally-executed write must not hide
//!   a later read.
//! * A predicated instruction branches to the next one, and the walk goes on
//!   down both paths. Each side of a conditional branch knows the condition, so
//!   of two moves on opposite conditions no path skips both ([`flagpaths`]).
//! * A walk that records NO terminator at all proves nothing either, and this
//!   one is easy to read the wrong way round: the "written before every
//!   terminator" test is a conjunction, so over an empty list it holds for every
//!   register at once. Every path closing back onto an already-visited address
//!   is what a body that is one endless loop does — and what a PE import's IAT
//!   slot does when its pointer bytes are decoded as instructions, which is
//!   where the argument lists of `CloseHandle` and `Process32NextW` went.
//! * The instruction budget, a too-large written set or a too-large cut list
//!   abandon the whole summary, which then proves nothing at all.
//!
//! Only the `register` space is answered. A `ram`-space (global) trial would need
//! the walk to model memory, which it does not, so those keep today's answer.
//!
//! Default-**on**: this only ever REMOVES an argument, and only against a decoded
//! body that contradicts it. Flip `off` to restore the pre-option rendering.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::marshal::ElementId;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uint4};
use kuna_num::opbehavior::{FloatFormatProvider, OpBehavior};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// Marshaling element `<calleedeadarg>` (kuna 4000+ range; 4139 was the previous
/// high-water mark).
pub const ELEM_CALLEEDEADARG: ElementId = ElementId::new("calleedeadarg", 4140);

/// How many machine instructions one callee probe decodes before abandoning the
/// summary. Every path normally ends at the callee's first call or return, so
/// this bound is reached only by a branchy argument-free prologue — a body whose
/// answer would be "may read" almost surely.
const MAX_PROBE_INSTRUCTIONS: u32 = 192;

/// How many distinct register bytes one path may accumulate before the summary
/// declares itself incomplete.
const MAX_WRITTEN_BYTES: usize = 4096;

/// How often the walk takes one instruction for different flag values
/// ([`flagpaths`]) before it stops telling them apart there.
const MAX_FLAG_VISITS: usize = 4;

/// How many cuts one summary keeps before declaring itself incomplete.
const MAX_CUTS: usize = 64;

mod byteset;
use byteset::ByteSet;
mod bitinsert;
mod flagpaths;
use flagpaths::FlagPath;
mod stackargs;
use stackargs::{FirstStackArg, Stored, Temps};

/// What a bounded decode of a callee body proves about its entry liveness.
///
/// Consumed through [`Self::proves_dead`], which answers `false` for everything
/// the walk could not cover, so an incomplete summary never vetoes an argument.
#[derive(Clone, Debug, Default)]
pub struct CalleeEntryDead {
    /// Every user op ends its path, one that only computes a value too.
    stops_at_user_ops: bool,
    /// Every path runs on as if nothing were known of the condition flags.
    ignores_flags: bool,
    /// Did the walk read on past a user op that computes a value?
    past_user_op: bool,
    /// The `register` space's manager index — the only space this summary
    /// answers for. `-1` when the image has no register space.
    reg_idx: int4,
    /// Register byte ranges some path READS before writing — `(space, offset, size)`.
    reads: Vec<(int4, u64, int4)>,
    /// The same, minus the reads whose value provably cannot matter: `xor
    /// ecx,ecx`, `and edx,0` and `or rdx,-1` all write a CONSTANT, but their
    /// p-code says `ECX = ECX ^ ECX`, so a walk that counts every read calls a
    /// scratch register an input.  `reads` keeps them, because dropping a read
    /// can only make [`Self::proves_dead`] answer `true` more often and that
    /// direction deletes arguments; [`Self::proves_input`] reads this one
    /// instead.
    reads_live: Vec<(int4, u64, int4)>,
    /// The individual register bytes the reads in [`Self::reads_live`] found
    /// unwritten. A read is recorded whole when ANY byte of it is unwritten, so
    /// `mov 0x8(%rbx),%cl; lea -0x4(%rcx),%edx` records all of `rcx` although
    /// only the bytes above `cl` were never written. Two more reads are left out
    /// because they consume no value: a register compared with itself
    /// (`sbb %ecx,%ecx` sets its flags from `ecx < ecx`), and a register stored
    /// by an instruction that stores several (`push {r0, r1, r4, lr}`, which gcc
    /// emits to reserve stack with dead registers). Read by
    /// [`Self::reads_low_byte`].
    live_read_bytes: ByteSet,
    /// [`Self::live_read_bytes`] without the reads of a register a path only
    /// pushes as an alignment pad ABOVE a call's stack arguments: `push %rdx` of
    /// a register the body never set, ahead of `__snprintf_chk`'s three stack
    /// arguments. The pad is told from a real forwarded stack argument by the
    /// call's stack-argument count ([`at_call`]), which comes from the format
    /// resolver. Read by [`Self::reads_low_byte`] with `pads`.
    unpadded_read_bytes: ByteSet,
    /// The register bytes left out of [`Self::live_read_bytes`] because the
    /// read only stored them with a single store. A variadic callee whose
    /// register save gcc bounds to the `va_arg`s it can reach stores just those
    /// (`str x2, [sp, #24]`), and only where a caller marks its variadic calls
    /// (SysV's `xor %eax,%eax`) is a store alone evidence. Read by
    /// [`Self::reads_low_byte`].
    stored_read_bytes: ByteSet,
    /// The register bytes some read only copies into a temporary that an
    /// instruction storing several values stores on the stack: AArch64 `stp
    /// x1, x2, [sp, #40]`, which SLEIGH lifts as two copies and two stores
    /// ([`copied_to_stack`]). Such a read stays in [`Self::live_read_bytes`],
    /// since a pair before a call can be a spill the walk never sees reloaded.
    /// Read by [`Self::only_paired`].
    paired_read_bytes: ByteSet,
    /// The register bytes an instruction that stores several registers stores
    /// together with a register above them in the register file: gcc's
    /// Cortex-M `push {r3, lr}` keeping the stack 8-byte aligned. A variadic
    /// register save stores the argument registers in a store of their own, the
    /// last one highest, beneath the incoming stack arguments (`push {r0, r1,
    /// r2, r3}; push {lr}`), so such a store is no save. Read by
    /// [`Self::stores_below_another`].
    stored_below_bytes: ByteSet,
    /// The register bytes an instruction that stores several registers stores
    /// as the highest of them, the shape of a register save (`stm r0!, {r1, r2,
    /// r3}`). Read by [`Self::stores_below_another`].
    stored_top_bytes: ByteSet,
    /// Did some path reach an instruction the walk could not decode? A body
    /// decoded in the wrong instruction set reads registers at random before it
    /// breaks. Read by [`Self::reads_low_byte`].
    undecodable: bool,
    /// For every path terminator — a `RETURN` as much as a nested call or an
    /// unresolved branch — the register bytes already written on the way to it.
    /// A range is only dead if it is fully written before EVERY one of them, and
    /// an EMPTY list is no evidence at all rather than every range dead (see
    /// [`Self::proves_dead`]).
    cuts: Vec<ByteSet>,
    /// The subset of [`Self::cuts`] taken where control left for code the walk
    /// could not NAME: an indirect call or tail call, a `CALLOTHER`, an indexed
    /// register-file access, an undecodable instruction. Nothing a caller left
    /// in a register survives one of these provably. Read by
    /// [`resolve_forward_transfer`].
    opaque_cuts: Vec<ByteSet>,
    /// How many of [`Self::opaque_cuts`] are an indirect jump (`BRANCHIND`).
    /// Read by [`Self::is_trampoline`].
    jumps: usize,
    /// Each indirect jump among [`Self::opaque_cuts`]: its index there and the
    /// jump's own address. Read by [`Self::never_takes_but_handed_bound`].
    jump_cuts: Vec<(usize, Address)>,
    /// The direct-call targets a walk carried past calls ([`probe_through_calls`])
    /// ended a path at because it was not told what they write.
    unresolved: Vec<Address>,
    /// The subset of [`Self::cuts`] taken at a DIRECT call, with the target's
    /// entry address. Naming the target is not the same as accounting for what
    /// is forwarded to it — the callee's own recovery only accounted for a
    /// target whose prototype it knew — so each of these is resolved against
    /// that target by [`resolve_forward_transfer`], recursively.
    named_cuts: Vec<(Address, ByteSet)>,
    /// The indices into [`Self::named_cuts`] of the calls the path set up with
    /// a stack argument ([`stackargs`]).
    stack_arg_cuts: Vec<usize>,
    /// How many of [`Self::opaque_cuts`] are a user op inside an instruction
    /// that goes on to return unconditionally, such as ARM's `bx lr` switching
    /// the instruction set on its way back. Read by [`Self::returns_untouched`].
    returning_opaque: usize,
    /// The register reads such an instruction makes after its user op, which
    /// [`Self::reads`] does not see.
    return_reads: Vec<(int4, u64, int4)>,
    /// Register bytes some instruction writes only after a branch inside it,
    /// a conditionally executed write (ARM `vmovgt`, a Thumb IT block) that
    /// the walk credits on both paths, where nothing on that path wrote them
    /// before. Read by [`Self::proves_dead_firmly`].
    cond_written: ByteSet,
    /// Did a path end inside an instruction that had already branched, such as
    /// ARM's conditional `bxlt lr`, so the path skipping it was never walked?
    lost: bool,
    /// The paths that skip a conditional return, walked on their own from the
    /// bytes written before its branch when the probe was asked to follow them.
    /// Read only by [`Self::returns_untouched`].
    skipped: Option<Box<CalleeEntryDead>>,
    /// The bytes written where a path reached a system-call user op (`svc`),
    /// whose kernel reads registers no p-code input names. Kept when the walk
    /// is abandoned, since each one is positive evidence. Read by
    /// [`Self::traps_unwritten`].
    trap_cuts: Vec<ByteSet>,
    /// [`Self::live_read_bytes`] without the reads that only keep the value: a
    /// push, and a copy into a temporary the instruction then stores (x86
    /// lifts `mov [rsp+0x28],rsi` so). Read by [`Self::prefix_reads_low_byte`].
    consumed_read_bytes: ByteSet,
    /// [`Self::consumed_read_bytes`] as an abandoned walk had recorded them
    /// when it stopped: each byte was read, before any write of it, on a path
    /// the walk decoded from the entry. Read by [`Self::prefix_reads_low_byte`].
    prefix_read_bytes: ByteSet,
    /// The register bytes some read saves, as a variadic's register save does: it
    /// stores them alone or as the highest register of a store, or copies them into
    /// a temporary the instruction then stores. An alignment pad is left out, and a
    /// byte written behind a loop as in [`Self::used_read_bytes`]. Kept when the walk
    /// is abandoned. Read by [`Self::saves_low_byte`].
    saved_read_bytes: ByteSet,
    /// [`Self::consumed_read_bytes`] without the reads that do not show the callee
    /// using what it was handed: those whose value reaches nothing outside the
    /// instruction ([`ops_that_need_values`]), and those of a byte an instruction
    /// wrote behind a loop of its own, which [`skip_end`] does not credit (x86
    /// `bsf r8,rdx` counts zero bits in one). Kept when the walk is abandoned. Read
    /// by [`Self::uses_low_byte`] and [`Self::used_low_byte_before_giving_up`].
    used_read_bytes: ByteSet,
    /// Did the walk cover every path with nothing abandoned?
    complete: bool,
}

impl CalleeEntryDead {
    /// Does this summary *prove* the callee never reads any byte of
    /// `[addr, addr+size)` before writing it?
    pub fn proves_dead(&self, addr: &Address, size: int4) -> bool {
        if !self.complete || size <= 0 {
            return false;
        }
        // No path terminator was recorded, so no path was seen ENDING with the
        // register written and the conjunction over `cuts` below would hold
        // vacuously — for every register at once.  A walk reaches here when the
        // revisit rule closes every path back onto an already-visited address,
        // which is what a body that is one endless loop does, and what data
        // decoded as instructions usually does.
        if self.cuts.is_empty() {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size as u64);
        if end < off {
            return false;
        }
        if self
            .reads
            .iter()
            .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
        {
            return false;
        }
        self.cuts.iter().all(|c| (off..end).all(|b| c.contains(&(idx, b))))
    }

    /// Does this summary show some path READING any byte of `[addr, addr+size)`
    /// before writing it — the callee consuming the register as an input?
    ///
    /// The mirror of [`Self::proves_dead`] and the evidence
    /// [`crate::p4_calls::kuna_calleearitylive`] extends an argument list on.
    /// An incomplete walk clears `reads`, so it answers `false` there too.
    pub fn proves_read(&self, addr: &Address, size: int4) -> bool {
        if !self.complete || size <= 0 {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size as u64);
        if end < off {
            return false;
        }
        self.reads
            .iter()
            .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
    }

    /// Does this summary show some path reading any byte of `[addr, addr+size)`
    /// before writing it, for a value that can actually reach something?
    ///
    /// [`Self::proves_read`] with the register-zeroing idiom excluded, and the
    /// evidence [`crate::p4_calls::kuna_calleearitybody`] recovers an argument
    /// list on.  The distinction matters there and only there: that rule takes
    /// a read as proof of an INPUT with no sibling call to check it against, and
    /// an API-resolution stub whose prologue is `xor ecx,ecx; lea rdx,[..]; call`
    /// would otherwise be read as taking a first argument it discards, and a
    /// body reached through `or rdx,-1` as taking a second.
    pub fn proves_input(&self, addr: &Address, size: int4) -> bool {
        if !self.complete || size <= 0 {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size as u64);
        if end < off {
            return false;
        }
        self.reads_live
            .iter()
            .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
    }

    /// Does some path read the LOW byte of `[addr, addr+size)` before writing
    /// it, for a value that can reach something?
    ///
    /// [`Self::proves_input`] narrowed to the byte every integer or pointer
    /// argument occupies, so a wide read of a register whose low byte the
    /// callee wrote first (`mov 0x8(%rbx),%cl; lea -0x4(%rcx),%edx`) is not an
    /// input, and without the reads [`Self::live_read_bytes`] leaves out. A
    /// read that only stores the register counts with `stores`, and one that
    /// only pushes it as an alignment pad above a call's stack arguments
    /// ([`Self::unpadded_read_bytes`]) does not count with `pads`. A walk that
    /// met an undecodable instruction answers `false`. Read by
    /// [`crate::p4_calls::kuna_calleereadarg`].
    pub fn reads_low_byte(&self, addr: &Address, size: int4, stores: bool, pads: bool) -> bool {
        if !self.complete || self.undecodable || size <= 0 {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let low = if addr.is_big_endian() {
            addr.get_offset().wrapping_add(size as u64 - 1)
        } else {
            addr.get_offset()
        };
        let live = if pads { &self.unpadded_read_bytes } else { &self.live_read_bytes };
        live.contains(&(self.reg_idx, low))
            || (stores && self.stored_read_bytes.contains(&(self.reg_idx, low)))
    }

    /// Does every read of the LOW byte of `[addr, addr+size)` only store it on
    /// the stack in a pair ([`Self::paired_read_bytes`]), with no read
    /// consuming it? gcc's
    /// AArch64 variadic save is `stp x1, x2` .. `stp x5, x6`, then `str x7`.
    pub fn only_paired(&self, addr: &Address, size: int4) -> bool {
        let Some(sp) = addr.get_space() else { return false };
        if size <= 0 || self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let low = if addr.is_big_endian() {
            addr.get_offset().wrapping_add(size as u64 - 1)
        } else {
            addr.get_offset()
        };
        let key = (self.reg_idx, low);
        self.paired_read_bytes.contains(&key) && !self.consumed_read_bytes.contains(&key)
    }

    /// Does some path read the LOW byte of `[addr, addr+size)` before writing
    /// it, by an op that consumes the value rather than keeps it
    /// ([`Self::consumed_read_bytes`]), on a walk that finished or on the paths
    /// a walk abandoned part way had decoded by then?
    ///
    /// A store is no such read, nor a push, nor a copy the instruction only
    /// stores: a variadic callee's register save stores every argument
    /// register for a `va_list` whatever the caller put there. A read on a decoded path from the entry, of a byte nothing on
    /// that path wrote first, is a read of the caller's value whatever the paths
    /// the walk never reached do: they can only add reads. So only the claim of
    /// an absence needs the whole body, and this positive one does not. A walk
    /// that met an undecodable instruction answers `false`, as
    /// [`Self::reads_low_byte`] does.
    pub fn prefix_reads_low_byte(&self, addr: &Address, size: int4) -> bool {
        let reads = if self.complete { &self.consumed_read_bytes } else { &self.prefix_read_bytes };
        !self.undecodable && self.low_byte(addr, size).is_some_and(|b| reads.contains(&b))
    }

    /// Does some path the walk decoded, finished or not, save the LOW byte of
    /// `[addr, addr+size)` ([`Self::saved_read_bytes`]) before writing it?
    pub fn saves_low_byte(&self, addr: &Address, size: int4) -> bool {
        self.low_byte(addr, size).is_some_and(|b| self.saved_read_bytes.contains(&b))
    }

    /// Does the body demonstrably use the value it is handed in the LOW byte of
    /// `[addr, addr+size)` ([`Self::used_read_bytes`]), on a finished walk? A push,
    /// a store and an instruction that only names the register do not. Read by
    /// [`crate::p4_calls::kuna_sharedslot`] and [`crate::p4_calls::kuna_unsetarg`].
    pub fn uses_low_byte(&self, addr: &Address, size: int4) -> bool {
        self.answers() && self.low_byte(addr, size).is_some_and(|b| self.used_read_bytes.contains(&b))
    }

    /// [`Self::uses_low_byte`] of a walk that gave up, on the paths it had decoded by then.
    pub fn used_low_byte_before_giving_up(&self, addr: &Address, size: int4) -> bool {
        !self.complete && !self.undecodable && self.low_byte(addr, size).is_some_and(|b| self.used_read_bytes.contains(&b))
    }

    /// The register byte that holds the least significant byte of
    /// `[addr, addr+size)`, or `None` outside the register space.
    fn low_byte(&self, addr: &Address, size: int4) -> Option<(int4, u64)> {
        let space = addr.get_space()?.get_index();
        if size <= 0 || self.reg_idx < 0 || space != self.reg_idx {
            return None;
        }
        let last = if addr.is_big_endian() { size as u64 - 1 } else { 0 };
        Some((self.reg_idx, addr.get_offset().wrapping_add(last)))
    }

    /// Does some path store the LOW byte of `[addr, addr+size)`, unwritten,
    /// with an instruction that also stores a register above it
    /// ([`Self::stored_below_bytes`]), and no path store it alone or as the
    /// highest register of a store (clang -Oz's `push {r3, r4, lr}` pad beside
    /// its `stm r0!, {r1, r2, r3}` save)? Read by
    /// [`crate::p4_calls::kuna_calleereadarg`].
    pub fn stores_below_another(&self, addr: &Address, size: int4) -> bool {
        if !self.complete || size <= 0 {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let low = if addr.is_big_endian() {
            addr.get_offset().wrapping_add(size as u64 - 1)
        } else {
            addr.get_offset()
        };
        let key = (self.reg_idx, low);
        self.stored_below_bytes.contains(&key)
            && !self.stored_read_bytes.contains(&key)
            && !self.stored_top_bytes.contains(&key)
    }

    /// How many bytes of `[addr, addr+size)`, counted from its least
    /// significant end, the widest counted read of that end consumes, rounded
    /// up to a power of two. `None` unless [`Self::reads_low_byte`] holds.
    pub fn low_read_width(&self, addr: &Address, size: int4) -> Option<int4> {
        if !self.reads_low_byte(addr, size, true, false) {
            return None;
        }
        let (off, end) = (addr.get_offset(), addr.get_offset().wrapping_add(size as u64));
        let low = if addr.is_big_endian() { end - 1 } else { off };
        let width = self
            .reads_live
            .iter()
            .filter(|&&(idx, roff, rsz)| idx == self.reg_idx && roff <= low && low < roff + rsz as u64)
            .map(|&(_, roff, rsz)| {
                if addr.is_big_endian() {
                    end - roff.max(off)
                } else {
                    (roff + rsz as u64).min(end) - off
                }
            })
            .max()
            .unwrap_or(1);
        Some((width as u32).next_power_of_two().min(size as u32) as int4)
    }

    /// Mark byte `b` of the register file written before every read of it, so
    /// a test can stand up a partial write followed by a wide read.
    #[cfg(test)]
    pub(crate) fn with_written_byte(mut self, b: u64) -> Self {
        self.live_read_bytes.remove(&(self.reg_idx, b));
        self.unpadded_read_bytes.remove(&(self.reg_idx, b));
        self
    }

    /// How many low bytes of `[addr, addr+size)` the reads [`Self::proves_input`]
    /// counts consume: the widest such read, measured from `addr`.
    ///
    /// `None` when no counted read overlaps the range, when the walk is
    /// incomplete, or when an overlapping read starts above `addr` (on a
    /// big-endian register file the low bytes are not at `addr`).
    pub fn live_input_width(&self, addr: &Address, size: int4) -> Option<int4> {
        if !self.proves_input(addr, size) {
            return None;
        }
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size as u64);
        let mut width = 0u64;
        for &(ridx, roff, rsz) in &self.reads_live {
            if ridx != idx || roff >= end || roff + rsz as u64 <= off {
                continue;
            }
            if roff != off {
                return None;
            }
            width = width.max(rsz as u64);
        }
        (width > 0).then(|| width.min(size as u64) as int4)
    }

    /// The written sets recorded where control left for a target the walk could
    /// not name, read by [`resolve_forward_transfer`].
    fn opaque_cuts(&self) -> &[ByteSet] {
        &self.opaque_cuts
    }

    /// The direct-call terminators: target entry, and the bytes written on the
    /// way to it. Read by [`resolve_forward_transfer`].
    fn named_cuts(&self) -> &[(Address, ByteSet)] {
        &self.named_cuts
    }

    /// Every register byte some path reads before writing, ignoring the
    /// register-zeroing idiom ([`Self::reads_live`]).
    fn read_bytes(&self) -> ByteSet {
        let mut out = ByteSet::new();
        for &(idx, off, sz) in &self.reads_live {
            for b in off..off + sz.max(0) as u64 {
                out.insert((idx, b));
            }
        }
        out
    }

    /// Did the walk complete? (Diagnostics and tests.)
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Can the walk answer for the body's reads: it completed and decoded every
    /// instruction it reached?
    pub fn answers(&self) -> bool {
        self.complete && !self.undecodable
    }

    /// [`Self::proves_dead`] without leaning on a conditionally executed write:
    /// every path writes the range by instructions that always run.
    pub fn proves_dead_firmly(&self, addr: &Address, size: int4) -> bool {
        let (idx, off) = (self.reg_idx, addr.get_offset());
        self.proves_dead(addr, size)
            && !(off..off.wrapping_add(size as u64)).any(|b| self.cond_written.contains(&(idx, b)))
    }

    /// Did this walk itself follow every path, including the one past a
    /// conditional return or call?
    pub fn walked_every_path(&self) -> bool {
        self.complete && !self.lost && self.skipped.is_none()
    }

    /// Does this body call nothing and only return, leaving
    /// `[addr, addr+size)` unread on the way? A user op that leads straight to
    /// an unconditional return hands nothing on.
    pub fn returns_untouched(&self, addr: &Address, size: int4) -> bool {
        let Some(sp) = addr.get_space() else { return false };
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size.max(0) as u64);
        size > 0
            && end > off
            && !self.cuts.is_empty()
            && sp.get_index() == idx
            && self.leaves_untouched(idx, off, end)
    }

    /// Does no path read `[addr, addr+size)` before writing it, or leave for
    /// code the walk did not read with any of those bytes still unwritten? A
    /// RETURN hands the register back unread, so it needs no write first.
    pub fn never_takes(&self, addr: &Address, size: int4) -> bool {
        let Some(sp) = addr.get_space() else { return false };
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size.max(0) as u64);
        size > 0
            && end > off
            && !self.cuts.is_empty()
            && sp.get_index() == idx
            && self.takes_none(idx, off, end)
    }

    /// Does every path write `[addr, addr+size)` before it leaves for other
    /// code (a call, a tail call, an indirect jump or a system call), so no
    /// callee can be handed the caller's value in the register? A RETURN may
    /// leave it unwritten. Read by [`crate::p4_calls::kuna_calleereadarg`].
    pub fn writes_before_leaving(&self, addr: &Address, size: int4) -> bool {
        let Some(sp) = addr.get_space() else { return false };
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size.max(0) as u64);
        size > 0
            && end > off
            && !self.cuts.is_empty()
            && sp.get_index() == idx
            && self.writes_before_cuts(idx, off, end)
    }

    /// [`Self::writes_before_leaving`] over register bytes `[off, end)`,
    /// including the paths past a conditional return in [`Self::skipped`].
    fn writes_before_cuts(&self, idx: int4, off: u64, end: u64) -> bool {
        let written = |c: &ByteSet| (off..end).all(|b| c.contains(&(idx, b)));
        self.complete
            && !self.lost
            && !(off..end).any(|b| self.cond_written.contains(&(idx, b)))
            && self.opaque_cuts.iter().all(written)
            && self.named_cuts.iter().all(|(_, c)| written(c))
            && self.trap_cuts.iter().all(written)
            && self.skipped.as_deref().map_or(true, |s| s.writes_before_cuts(idx, off, end))
    }

    /// [`Self::never_takes`], except that a path may end at a direct call with
    /// a byte of `[addr, addr+size)` unwritten: the targets of those calls are
    /// returned, and the range is taken only where one of their bodies takes
    /// it. `None` where this body itself may take it.
    pub fn never_takes_but_handed(&self, addr: &Address, size: int4) -> Option<Vec<Address>> {
        let handed = self.handed_on(addr, size, &|_| None, false)?;
        Some(handed.into_iter().map(|(target, _)| target).collect())
    }

    /// [`Self::never_takes_but_handed`], where an indirect jump `bound` names a
    /// destination for hands the range on to it as a direct call does: a PLT
    /// stub's jump, which the image binds to the stub's definition, reached by
    /// a call or a tail jump to the stub. Each target comes with whether a path
    /// reaches it by a call that returns to this body (`true`), after which the
    /// body may read the range again, or only by a jump (`false`). A read whose
    /// result is a constant whatever the register held (`pxor %xmm1,%xmm1`,
    /// `xor ecx,ecx`) takes nothing here ([`Self::proves_input`]'s reads).
    pub fn never_takes_but_handed_bound(
        &self,
        addr: &Address,
        size: int4,
        bound: &dyn Fn(&Address) -> Option<Address>,
    ) -> Option<Vec<(Address, bool)>> {
        self.handed_on(addr, size, bound, true)
    }

    /// [`Self::never_takes_but_handed_bound`], counting every read with `live`
    /// false, as [`Self::never_takes_but_handed`] always has.
    fn handed_on(
        &self,
        addr: &Address,
        size: int4,
        bound: &dyn Fn(&Address) -> Option<Address>,
        live: bool,
    ) -> Option<Vec<(Address, bool)>> {
        let sp = addr.get_space()?;
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size.max(0) as u64);
        if size <= 0 || end <= off || self.cuts.is_empty() || sp.get_index() != idx {
            return None;
        }
        let mut handed = Vec::new();
        self.takes_none_but_handed(idx, off, end, bound, live, &mut handed).then_some(handed)
    }

    /// [`Self::takes_none`], collecting the direct-call targets, and the
    /// destinations `bound` names for indirect jumps, that a path hands the
    /// unwritten range to instead of failing there.
    fn takes_none_but_handed(
        &self,
        idx: int4,
        off: u64,
        end: u64,
        bound: &dyn Fn(&Address) -> Option<Address>,
        live: bool,
        handed: &mut Vec<(Address, bool)>,
    ) -> bool {
        let overlaps = |reads: &[(int4, u64, int4)]| {
            reads
                .iter()
                .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
        };
        let written = |c: &ByteSet| (off..end).all(|b| c.contains(&(idx, b)));
        if !self.complete
            || self.lost
            || overlaps(if live { &self.reads_live } else { &self.reads })
            || overlaps(&self.return_reads)
            || (off..end).any(|b| self.cond_written.contains(&(idx, b)))
        {
            return false;
        }
        for (i, c) in self.opaque_cuts.iter().enumerate() {
            if written(c) {
                continue;
            }
            let jump = self.jump_cuts.iter().find(|(j, _)| *j == i).map(|(_, at)| at);
            let Some(target) = jump.and_then(bound) else { return false };
            if !handed.contains(&(target.clone(), false)) {
                handed.push((target, false));
            }
        }
        for (target, c) in &self.named_cuts {
            if !written(c) && !handed.contains(&(target.clone(), true)) {
                handed.push((target.clone(), true));
            }
        }
        self.skipped.as_deref().map_or(true, |s| s.takes_none_but_handed(idx, off, end, bound, live, handed))
    }

    /// Is this body a trampoline: every path it has leaves through an indirect
    /// jump (through a GOT slot or a register), none returns, calls or runs a
    /// user op, and nothing is read before it is written? What such a body
    /// writes is its own business; every other register goes to the real
    /// target untouched. Read by [`crate::p4_calls::kuna_calleefilledarg`].
    pub fn is_trampoline(&self) -> bool {
        self.only_jumps() && self.reads.is_empty() && self.return_reads.is_empty()
    }

    /// The register bytes every path of this body writes before it ends,
    /// whatever ends it; nothing for a walk that cannot answer for every path.
    fn written_on_every_path(&self) -> ByteSet {
        if !self.answers() || self.lost || self.cuts.is_empty() {
            return ByteSet::new();
        }
        let mut all = self.cuts[0].clone();
        for cut in &self.cuts[1..] {
            all = all.intersection(cut);
        }
        match self.skipped.as_deref() {
            Some(late) if late.cuts.is_empty() => all,
            Some(late) => all.intersection(&late.written_on_every_path()),
            None => all,
        }
    }

    /// Does every path this body has leave through an indirect jump, none
    /// returning, calling or running a user op? A PLT stub that reads its GOT
    /// register is one; [`Self::is_trampoline`] also asks that it read nothing.
    pub fn only_jumps(&self) -> bool {
        self.complete
            && !self.lost
            && self.skipped.is_none()
            && !self.cuts.is_empty()
            && self.cuts.len() == self.jumps
            && self.named_cuts.is_empty()
            && self.trap_cuts.is_empty()
            && self.returning_opaque == 0
    }

    /// Does some path reach a system call with a byte of `[addr, addr+size)`
    /// still holding the caller's value, so the kernel may read it?
    pub fn traps_unwritten(&self, addr: &Address, size: int4) -> bool {
        let Some(sp) = addr.get_space() else { return false };
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size.max(0) as u64);
        sp.get_index() == idx
            && self.trap_cuts.iter().any(|c| (off..end).any(|b| !c.contains(&(idx, b))))
    }

    /// [`Self::never_takes`] over register bytes `[off, end)`, including the
    /// paths past a conditional return handed to [`Self::skipped`].
    fn takes_none(&self, idx: int4, off: u64, end: u64) -> bool {
        let overlaps = |reads: &[(int4, u64, int4)]| {
            reads
                .iter()
                .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
        };
        let written = |c: &ByteSet| (off..end).all(|b| c.contains(&(idx, b)));
        self.complete
            && !self.lost
            && !overlaps(&self.reads)
            && !overlaps(&self.return_reads)
            && !(off..end).any(|b| self.cond_written.contains(&(idx, b)))
            && self.opaque_cuts.iter().all(written)
            && self.named_cuts.iter().all(|(_, c)| written(c))
            && self.skipped.as_deref().map_or(true, |s| s.takes_none(idx, off, end))
    }

    /// Does every path this walk covered, and every path past a conditional
    /// return it handed to [`Self::skipped`], end at a return without reading
    /// or conditionally writing register bytes `[off, end)`?
    fn leaves_untouched(&self, idx: int4, off: u64, end: u64) -> bool {
        let overlaps = |reads: &[(int4, u64, int4)]| {
            reads
                .iter()
                .any(|&(ridx, roff, rsz)| ridx == idx && roff < end && off < roff + rsz as u64)
        };
        self.complete
            && !self.lost
            && self.named_cuts.is_empty()
            && self.opaque_cuts.len() == self.returning_opaque
            && !overlaps(&self.reads)
            && !overlaps(&self.return_reads)
            && !(off..end).any(|b| self.cond_written.contains(&(idx, b)))
            && self.skipped.as_deref().map_or(true, |s| s.leaves_untouched(idx, off, end))
    }

    /// Drop the spare capacity the walk left, since the run keeps the summary
    /// for every later caller of the callee.
    fn shrink_to_fit(&mut self) {
        let sets = [
            &mut self.live_read_bytes,
            &mut self.unpadded_read_bytes,
            &mut self.prefix_read_bytes,
            &mut self.saved_read_bytes,
            &mut self.consumed_read_bytes,
            &mut self.stored_read_bytes,
            &mut self.paired_read_bytes,
            &mut self.stored_below_bytes,
            &mut self.stored_top_bytes,
            &mut self.cond_written,
            &mut self.used_read_bytes,
        ];
        for set in sets {
            set.shrink_to_fit();
        }
        for cut in self.cuts.iter_mut().chain(&mut self.opaque_cuts).chain(&mut self.trap_cuts) {
            cut.shrink_to_fit();
        }
        for (_, cut) in &mut self.named_cuts {
            cut.shrink_to_fit();
        }
        self.reads.shrink_to_fit();
        self.reads_live.shrink_to_fit();
        self.return_reads.shrink_to_fit();
        self.cuts.shrink_to_fit();
        self.opaque_cuts.shrink_to_fit();
        self.jump_cuts.shrink_to_fit();
        self.named_cuts.shrink_to_fit();
        self.stack_arg_cuts.shrink_to_fit();
        self.trap_cuts.shrink_to_fit();
        if let Some(skipped) = self.skipped.as_deref_mut() {
            skipped.shrink_to_fit();
        }
    }

    /// Record one unnameable-transfer terminator, so a consumer of this
    /// evidence can unit-test the forwarding case without a translator.
    #[cfg(test)]
    pub(crate) fn with_opaque_cut(mut self, written: Vec<(int4, u64)>) -> Self {
        self.opaque_cuts.push(written.into_iter().collect());
        self
    }

    /// Record one indirect-jump terminator at `at`, for the same reason.
    #[cfg(test)]
    pub(crate) fn with_jump_cut(mut self, at: Address, written: Vec<(int4, u64)>) -> Self {
        let cut: ByteSet = written.into_iter().collect();
        self.jump_cuts.push((self.opaque_cuts.len(), at));
        self.opaque_cuts.push(cut.clone());
        self.cuts.push(cut);
        self.jumps += 1;
        self
    }

    /// Record one system-call terminator, for the same reason.
    #[cfg(test)]
    pub(crate) fn with_trap_cut(mut self, written: Vec<(int4, u64)>) -> Self {
        let cut: ByteSet = written.into_iter().collect();
        self.opaque_cuts.push(cut.clone());
        self.cuts.push(cut.clone());
        self.trap_cuts.push(cut);
        self
    }

    /// Record one direct-call terminator, for the same reason.
    #[cfg(test)]
    pub(crate) fn with_named_cut(mut self, target: Address, written: Vec<(int4, u64)>) -> Self {
        self.named_cuts.push((target, written.into_iter().collect()));
        self
    }

    /// Build a summary by hand, so a module that only CONSUMES this evidence can
    /// unit-test its own decisions without standing up a translator.
    #[cfg(test)]
    pub(crate) fn from_parts(
        reg_idx: int4,
        reads: Vec<(int4, u64, int4)>,
        cuts: Vec<Vec<(int4, u64)>>,
        complete: bool,
    ) -> Self {
        CalleeEntryDead {
            reg_idx,
            reads_live: reads.clone(),
            live_read_bytes: reads
                .iter()
                .flat_map(|&(idx, off, sz)| (off..off + sz.max(0) as u64).map(move |b| (idx, b)))
                .collect(),
            unpadded_read_bytes: reads
                .iter()
                .flat_map(|&(idx, off, sz)| (off..off + sz.max(0) as u64).map(move |b| (idx, b)))
                .collect(),
            consumed_read_bytes: reads
                .iter()
                .flat_map(|&(idx, off, sz)| (off..off + sz.max(0) as u64).map(move |b| (idx, b)))
                .collect(),
            reads,
            cuts: cuts.into_iter().map(|c| c.into_iter().collect()).collect(),
            opaque_cuts: Vec::new(),
            jumps: 0,
            jump_cuts: Vec::new(),
            unresolved: Vec::new(),
            named_cuts: Vec::new(),
            stack_arg_cuts: Vec::new(),
            returning_opaque: 0,
            return_reads: Vec::new(),
            cond_written: ByteSet::new(),
            lost: false,
            skipped: None,
            trap_cuts: Vec::new(),
            stored_read_bytes: ByteSet::new(),
            paired_read_bytes: ByteSet::new(),
            stored_below_bytes: ByteSet::new(),
            stored_top_bytes: ByteSet::new(),
            undecodable: false,
            prefix_read_bytes: ByteSet::new(),
            saved_read_bytes: ByteSet::new(),
            used_read_bytes: ByteSet::new(),
            stops_at_user_ops: false,
            ignores_flags: false,
            past_user_op: false,
            complete,
        }
    }

    /// This summary as a walk abandoned after recording its reads leaves it.
    #[cfg(test)]
    pub(crate) fn abandoned(mut self) -> Self {
        self.complete = false;
        self.prefix_read_bytes = std::mem::take(&mut self.consumed_read_bytes);
        self
    }

    /// This summary with a path ending at a direct call to `target`, the bytes
    /// `written` already written there.
    #[cfg(test)]
    pub(crate) fn with_handed(mut self, target: Address, written: Vec<(int4, u64)>) -> Self {
        let cut: ByteSet = written.into_iter().collect();
        self.cuts.push(cut.clone());
        self.named_cuts.push((target, cut));
        self
    }

    /// Turn the read of byte `b` into one that only stored it.
    #[cfg(test)]
    pub(crate) fn with_stored_byte(mut self, b: u64) -> Self {
        if self.live_read_bytes.remove(&(self.reg_idx, b)) {
            self.unpadded_read_bytes.remove(&(self.reg_idx, b));
            self.consumed_read_bytes.remove(&(self.reg_idx, b));
            self.stored_read_bytes.insert((self.reg_idx, b));
        }
        self
    }

    /// Record that some path also saves byte `b`, whatever else reads it.
    #[cfg(test)]
    pub(crate) fn with_saved_byte(mut self, b: u64) -> Self {
        self.saved_read_bytes.insert((self.reg_idx, b));
        self
    }

    /// Turn the read of byte `b` into one that only stores it in a pair
    /// (`stp x1, x2, [sp, #40]`).
    #[cfg(test)]
    pub(crate) fn with_paired_byte(mut self, b: u64) -> Self {
        self.consumed_read_bytes.remove(&(self.reg_idx, b));
        self.paired_read_bytes.insert((self.reg_idx, b));
        self
    }

    /// Turn the read of byte `b` into one a multi-register store made with a
    /// register above it (`push {r3, lr}`).
    #[cfg(test)]
    pub(crate) fn with_stored_below_byte(mut self, b: u64) -> Self {
        self.live_read_bytes.remove(&(self.reg_idx, b));
        self.unpadded_read_bytes.remove(&(self.reg_idx, b));
        self.stored_below_bytes.insert((self.reg_idx, b));
        self
    }

    /// Record that a multi-register store stores byte `b` as its highest
    /// register (`stm r0!, {r1, r2, r3}`).
    #[cfg(test)]
    pub(crate) fn with_stored_top_byte(mut self, b: u64) -> Self {
        self.live_read_bytes.remove(&(self.reg_idx, b));
        self.unpadded_read_bytes.remove(&(self.reg_idx, b));
        self.stored_top_bytes.insert((self.reg_idx, b));
        self
    }

    /// Turn the read of byte `b` into a push nothing read back, so a consumer
    /// can unit-test `pads` without a translator.
    #[cfg(test)]
    pub(crate) fn with_padded_byte(mut self, b: u64) -> Self {
        self.unpadded_read_bytes.remove(&(self.reg_idx, b));
        self
    }

    /// Record that some path met an undecodable instruction, so a consumer
    /// can unit-test its refusal without a translator.
    #[cfg(test)]
    pub(crate) fn with_undecodable(mut self) -> Self {
        self.undecodable = true;
        self
    }
}

/// What a caller's value in a register can reach once the callee has it.
///
/// [`CalleeEntryDead`] answers for ONE body; this answers for the bodies that
/// body goes on to call, which is what a recovered parameter list is short
/// about. It is a conjunction of byte sets: a register range is *transfer free*
/// when it is written before every terminator that leads somewhere unaccounted
/// for, and is not read anywhere the resolution walked.
#[derive(Clone, Debug)]
pub struct ForwardTransfer {
    /// The register-space manager index this answers for.
    reg_idx: int4,
    /// The bytes every unaccounted-for terminator in the closure has already
    /// written: a range is transfer free only if each terminator's written set
    /// contains it, so their meet is all a query reads. `None` when there is no
    /// such terminator.
    cut_meet: Option<ByteSet>,
    /// Bytes read before being written somewhere in the closure, on a path that
    /// carried the caller's value there.
    forbidden: ByteSet,
}

impl ForwardTransfer {
    /// The answer that proves nothing: a single empty cut set leaves no range
    /// transfer free.
    fn denied(reg_idx: int4) -> Self {
        ForwardTransfer { reg_idx, cut_meet: Some(ByteSet::new()), forbidden: ByteSet::new() }
    }

    /// Add one terminator that had written `written` on the way to it.
    fn cut(&mut self, written: &ByteSet) {
        self.cut_meet = Some(match self.cut_meet.take() {
            Some(meet) => meet.intersection(written),
            None => written.clone(),
        });
    }

    /// Can a value the caller left in `[addr, addr+size)` reach code that reads
    /// it without the callee's own recovery having accounted for the read?
    ///
    /// `true` says it cannot.  A summary that is incomplete, one that answers
    /// for another space, and one the resolution declined all answer `false`.
    pub fn transfer_free(&self, addr: &Address, size: int4) -> bool {
        if size <= 0 {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        if self.reg_idx < 0 || sp.get_index() != self.reg_idx {
            return false;
        }
        let (idx, off) = (self.reg_idx, addr.get_offset());
        let end = off.wrapping_add(size as u64);
        if end < off {
            return false;
        }
        if (off..end).any(|b| self.forbidden.contains(&(idx, b))) {
            return false;
        }
        self.cut_meet.as_ref().is_none_or(|c| (off..end).all(|b| c.contains(&(idx, b))))
    }

    /// Does a value the caller left in `[addr, addr+size)` reach a read of it in
    /// some body of the closure?
    pub fn reaches_read(&self, addr: &Address, size: int4) -> bool {
        let same = addr.get_space().is_some_and(|sp| self.reg_idx >= 0 && sp.get_index() == self.reg_idx);
        let off = addr.get_offset();
        same && (off..off.saturating_add(size.max(0) as u64)).any(|b| self.forbidden.contains(&(self.reg_idx, b)))
    }
}

/// How many callee bodies one resolution walks before giving up.
const MAX_FORWARD_NODES: usize = 32;

/// Resolve what `entry`'s body can forward, following its direct calls.
///
/// [`CalleeEntryDead`] ends every path at the callee's first call, so on its own
/// it says nothing about what happens past one. Naming the target is not an
/// answer either — the callee's recovered parameter list is short exactly when
/// the recovery could not see what the target reads. So the question is asked of
/// the target, and only three things let the register through:
///
/// * the target carries a **declared, non-variadic** prototype (a library
///   signature, DWARF, a console declaration), which is authoritative about what
///   it reads and is there for a target with no body to read;
/// * the target's own body answers it, recursively — it neither reads the
///   register nor forwards it anywhere unaccounted for;
/// * the register is already written when control reaches the call, so what is
///   forwarded is the callee's own value.
///
/// Everything else is a hole: an import whose PLT stub jumps through its GOT
/// slot, an undecodable body, a recursive component, an indirect transfer, a
/// probe that ran out of budget. A `protoorder lock`-parked prototype is parked
/// with `first_var_arg_slot` set, so it reads as variadic here and is never
/// mistaken for a declaration.
pub fn resolve_forward_transfer(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
) -> ForwardTransfer {
    let mut visiting: Vec<(int4, u64)> = Vec::new();
    let mut budget = MAX_FORWARD_NODES;
    resolve_node(arch, entry, reg_idx, &mut visiting, &mut budget)
}

/// What one direct-call target answers about the register it is handed.
pub enum TargetAnswer {
    /// Its prototype accounts for what it reads: a source declaration.
    Accounted,
    /// Nothing accounts for it: an import with no signature, a body this run
    /// never decompiled, a recursive component.
    Unaccounted,
    /// A prototype this run recovered, with the same question answered of it.
    Through(ForwardTransfer),
}

/// Fold one body's terminators, with each direct-call target already answered,
/// into what the body can forward.
///
/// Split out from [`resolve_node`] so the fold can be read — and tested —
/// without an `Architecture` behind it.
fn fold_node(
    dead: &CalleeEntryDead,
    reg_idx: int4,
    mut answer: impl FnMut(&Address) -> TargetAnswer,
) -> ForwardTransfer {
    if !dead.is_complete() || dead.reg_idx != reg_idx {
        return ForwardTransfer::denied(reg_idx);
    }
    let mut out = ForwardTransfer { reg_idx, cut_meet: None, forbidden: dead.read_bytes() };
    for c in dead.opaque_cuts() {
        out.cut(c);
    }
    for (target, written) in dead.named_cuts() {
        match answer(target) {
            TargetAnswer::Accounted => {}
            TargetAnswer::Unaccounted => out.cut(written),
            TargetAnswer::Through(sub) => {
                if let Some(meet) = &sub.cut_meet {
                    out.cut(&meet.union(written));
                }
                out.forbidden.append(&mut sub.forbidden.difference(written));
            }
        }
    }
    out
}

/// One node of [`resolve_forward_transfer`]'s walk.
fn resolve_node(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
    visiting: &mut Vec<(int4, u64)>,
    budget: &mut usize,
) -> ForwardTransfer {
    let Some(sp) = entry.get_space() else { return ForwardTransfer::denied(reg_idx) };
    let key = (sp.get_index(), entry.get_offset());
    // A cycle in the closure is a recursive component: the recovery of every
    // member of it is short about the others, so nothing is proven.
    if visiting.contains(&key) || *budget == 0 {
        return ForwardTransfer::denied(reg_idx);
    }
    *budget -= 1;
    let Some(dead) = probe_cached(arch, entry, reg_idx) else {
        return ForwardTransfer::denied(reg_idx);
    };
    visiting.push(key);
    let out = fold_node(&dead, reg_idx, |target| {
        if target.get_space().is_none() {
            return TargetAnswer::Unaccounted;
        }
        if declared_accounts_for_its_reads(arch, target) {
            return TargetAnswer::Accounted;
        }
        TargetAnswer::Through(resolve_node(arch, target, reg_idx, visiting, budget))
    });
    visiting.pop();
    out
}

/// Does a source declaration state what the function at `entry` reads?
///
/// True only for a non-variadic prototype parked on its function symbol. A
/// variadic one says nothing about the registers past its named parameters, and
/// `protoorder lock` parks its recovered lists with the variadic slot set at the
/// end of the recovered list for exactly that reason — so a recovered list
/// parked there is never mistaken for a declaration here.
fn declared_accounts_for_its_reads(
    arch: &crate::architecture::Architecture,
    entry: &Address,
) -> bool {
    match arch.symboltab.function_proto_pieces_across_scopes(entry) {
        Some(pieces) => !pieces.has_open_input_tail(),
        None => false,
    }
}

/// How many levels of direct calls [`reads_through_calls`] follows.
const MAX_THROUGH_DEPTH: u32 = 3;

/// One register read, `(space index, offset, size)`.
type RegRead = (int4, u64, int4);

/// [`reads_through_calls`]'s memo for one caller: what each target, asked at
/// each remaining depth with or without a stack argument, is shown to take.
type ThroughMemo = HashMap<(int4, u64, u32, bool), Rc<Vec<RegRead>>>;

/// (kuna `passthrough`) The probe of `entry`'s body, with what each of its
/// direct calls hands a target shown to take it.
///
/// A forwarder that calls its target (`call f; ret`, or a tail call the spec
/// models as a call) reads nothing itself, yet what its target takes is what it
/// was handed. A target's read counts for the register bytes nothing on the
/// forwarder's path wrote before that call ([`add_reads_through`]), and only
/// where the target's own `protoorder` statement takes that register on the
/// terms `passthrough` asks of a callee, or, where it stated nothing, its body
/// takes it ([`taken_reads`]): a variadic's
/// register-save prologue reads every argument register, and a forwarder into
/// one would otherwise be read as taking them all. A call the forwarder hands a
/// stack argument fills the register file, so there the whole run stands
/// ([`stackargs`]). Calls are followed
/// [`MAX_THROUGH_DEPTH`] deep, so a cycle of calls ends. Only
/// [`CalleeEntryDead::reads_live`] grows, so `proves_dead` and `proves_read`
/// answer exactly as the plain probe does. Statements accumulate over a run, so
/// only the probes are cached for the run and the fold is memoized per caller.
pub fn reads_through_calls(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
    memo: &mut ThroughMemo,
) -> Option<Rc<CalleeEntryDead>> {
    let dead = probe_cached(arch, entry, reg_idx)?;
    let reads = add_reads_through(&dead, |t, full| taken_reads(arch, t, reg_idx, MAX_THROUGH_DEPTH - 1, full, memo));
    Some(match reads {
        Some(reads_live) => Rc::new(CalleeEntryDead { reads_live, ..(*dead).clone() }),
        None => dead,
    })
}

/// The live reads of the function at `entry`, its own direct calls followed
/// `depth` more levels, kept where its statement takes a parameter: an
/// arity-sound list naming the register, not as a variadic tail. A function
/// that stated nothing is read by its body: the leading run of the default
/// model's argument registers it takes
/// ([`crate::p4_calls::kuna_passthrough::taken_run`]), the whole file only at a
/// call that also passes a stack argument (`full`).
fn taken_reads(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
    depth: u32,
    full: bool,
    memo: &mut ThroughMemo,
) -> Option<Rc<Vec<RegRead>>> {
    let sp = entry.get_space()?;
    let key = (sp.get_index(), entry.get_offset());
    if let Some(r) = memo.get(&(key.0, key.1, depth, full)) {
        return Some(Rc::clone(r));
    }
    let taken = match arch.kuna_protoorder_types.get(&key).cloned() {
        Some(stated) if stated.arity_sound => {
            let dead = probe_cached(arch, entry, reg_idx)?;
            let through = if depth == 0 {
                None
            } else {
                add_reads_through(&dead, |t, full| taken_reads(arch, t, reg_idx, depth - 1, full, memo))
            };
            let reads = through.unwrap_or_else(|| dead.reads_live.clone());
            reads.into_iter().filter(|r| takes(&stated, r)).collect()
        }
        None if arch.pass_through => {
            let dead = probe_cached(arch, entry, reg_idx)?;
            let through = if depth == 0 {
                None
            } else {
                add_reads_through(&dead, |t, full| taken_reads(arch, t, reg_idx, depth - 1, full, memo))
            }
            .map(|reads_live| CalleeEntryDead { reads_live, ..(*dead).clone() });
            match arch.default_fp().cloned() {
                Some(model) if dead.complete => {
                    let regs = crate::p4_calls::kuna_passthrough::general_arg_registers(&model);
                    let mut run = crate::p4_calls::kuna_passthrough::taken_run(&dead, through.as_ref(), &regs, full);
                    // A variadic's prologue saves the registers behind the ones
                    // it names, whatever its caller left there.
                    if let Some(k) = arch.kuna_protoorder_variadic.get(&key).and_then(|named| named.named_general) {
                        run.truncate(k as usize);
                    }
                    let reads = through.as_ref().map_or(&dead.reads_live, |t| &t.reads_live);
                    reads.iter().filter(|r| run.iter().any(|(a, s)| overlaps_read(a, *s, r))).copied().collect()
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    let out = Rc::new(taken);
    memo.insert((key.0, key.1, depth, full), Rc::clone(&out));
    Some(out)
}

/// Does `read` overlap `[a, a+size)`?
fn overlaps_read(a: &Address, size: int4, &(ridx, off, sz): &RegRead) -> bool {
    let end = off + sz.max(0) as u64;
    a.get_space().is_some_and(|s| s.get_index() == ridx) && a.get_offset() < end && off < a.get_offset() + size.max(0) as u64
}

/// Does `stated` take a parameter that `read` overlaps, other than a variadic tail?
fn takes(stated: &crate::kuna_protoorder::RecoveredTypes, &(ridx, off, sz): &RegRead) -> bool {
    let end = off + sz.max(0) as u64;
    stated.inputs.iter().any(|(a, size, _)| {
        a.get_space().is_some_and(|s| s.get_index() == ridx)
            && a.get_offset() < end
            && off < a.get_offset() + (*size).max(0) as u64
            && !stated.vararg_tail.contains(a)
    })
}

/// Where the default model passes a call's first stack argument, for the probe
/// to record the calls a body hands one ([`stackargs`]). `None` without a stack
/// pointer in the register space, a stack parameter in the model, or a
/// general-purpose argument register for a whole run to fill (i386 cdecl).
fn first_stack_arg(arch: &crate::architecture::Architecture, reg_idx: int4) -> Option<FirstStackArg> {
    let stack = arch.manage().get_stack_space()?;
    if stack.num_spacebase() < 1 {
        return None;
    }
    let sp = stack.get_spacebase(0).ok()?;
    if sp.space.as_ref()?.get_index() != reg_idx {
        return None;
    }
    let model = arch.default_fp()?;
    let offset = model
        .input()
        .get_entry()
        .iter()
        .find_map(|e| (e.get_space().get_type() == spacetype::IPTR_SPACEBASE).then(|| e.get_base() as i64))?;
    let args: ByteSet = crate::p4_calls::kuna_passthrough::general_arg_registers(model)
        .iter()
        .flat_map(|(a, size)| {
            let idx = a.get_space().map_or(-1, |s| s.get_index());
            (a.get_offset()..a.get_offset() + (*size).max(0) as u64).map(move |b| (idx, b))
        })
        .collect();
    let from_registers = crate::p4_calls::kuna_passthrough::stores_registers_as_arguments(&arch.archid);
    (args.len() > 0).then(|| FirstStackArg { sp: (sp.offset, sp.size), offset, args, from_registers })
}

/// The entry-liveness probe of `entry`, from the run's cache or taken now.
///
/// An import's address slot is the callee of a resolved `call [slot]`, but
/// it holds an address, not code: its probe proves nothing, as for a body
/// that does not decode. Decoded, the bytes of an x64 IAT entry (the RVA of
/// the import's name) read `rcx` or `rdx` (`30 59` is `xor [rcx],bl`).
pub(crate) fn probe_cached(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
) -> Option<Rc<CalleeEntryDead>> {
    let sp = entry.get_space()?;
    let key = (sp.get_index(), entry.get_offset());
    if !arch.kuna_callee_dead_cache.contains_key(&key) && arch.kuna_is_import_slot(entry) {
        let none = CalleeEntryDead { reg_idx, complete: false, undecodable: true, ..CalleeEntryDead::default() };
        arch.kuna_callee_dead_cache.insert(key, Rc::new(none));
    }
    if !arch.kuna_callee_dead_cache.contains_key(&key) {
        let follow = crate::kuna_armfloatargs::applies(arch);
        let traps = crate::kuna_syscallregs::userop_ids(
            &arch.userops,
            crate::kuna_syscallregs::SyscallFamily::from_archid(&arch.archid),
        );
        let first = first_stack_arg(arch, reg_idx);
        let probed = probe_walk(
            arch.translate(),
            entry,
            reg_idx,
            follow,
            &traps,
            &arch.format_stack_args,
            first.as_ref(),
            None,
            None,
        );
        arch.kuna_callee_dead_cache.insert(key, Rc::new(probed));
    }
    arch.kuna_callee_dead_cache.get(&key).cloned()
}

/// The entry walk of `entry` carried past every call that returns: where the
/// plain walk ends a path at a direct call, this one goes on after it with the
/// register bytes the callee writes on every path ([`Through`]), so a register
/// still holding the caller's value is followed to a later read, call, tail
/// jump or system call. GCC keeps a value in a call-clobbered register across a
/// call to a local function whose clobbers it knows (`-fipa-ra`), so nothing
/// short of the callee's own writes ends the caller's value there. A call to a
/// thunk the dynamic linker resolves (an import's slot, or a body that only
/// jumps) ends the path, since no caller can keep a value across one. `None`
/// where the walk cannot settle what its calls write within a few rounds.
pub(crate) fn probe_through_calls(
    arch: &mut crate::architecture::Architecture,
    entry: &Address,
    reg_idx: int4,
) -> Option<CalleeEntryDead> {
    const ROUNDS: usize = 8;
    let follow = crate::kuna_armfloatargs::applies(arch);
    let traps = crate::kuna_syscallregs::userop_ids(
        &arch.userops,
        crate::kuna_syscallregs::SyscallFamily::from_archid(&arch.archid),
    );
    let first = first_stack_arg(arch, reg_idx);
    let mut through = Through::new();
    for _ in 0..ROUNDS {
        let walked = probe_walk(
            arch.translate(),
            entry,
            reg_idx,
            follow,
            &traps,
            &arch.format_stack_args,
            first.as_ref(),
            None,
            Some(&through),
        );
        if walked.unresolved.is_empty() {
            return Some(walked);
        }
        for target in walked.unresolved {
            let Some(sp) = target.get_space() else { return None };
            let key = (sp.get_index(), target.get_offset());
            if through.contains_key(&key) {
                continue;
            }
            let callee = probe_cached(arch, &target, reg_idx);
            let thunk = arch.kuna_is_import_slot(&target) || callee.as_ref().is_some_and(|c| c.only_jumps());
            let writes = if thunk { None } else { Some(callee.map_or_else(ByteSet::new, |c| c.written_on_every_path())) };
            through.insert(key, writes);
        }
    }
    None
}

/// `dead`'s live reads plus what each direct call's target takes of the bytes
/// still unwritten at that call, or `None` when that adds nothing.
///
/// A read that overlaps a byte written before the call is dropped whole, and so
/// is one that overlaps a byte `dead` reads itself: that register is already
/// proven an input, and a deeper read could only change how wide it is taken
/// (openssh `channel_by_id` pushes all of `rsi` for a variadic `%d`, which would
/// make `channel_send_open(ssh, int id)`'s `id` 64 bits). An incomplete summary
/// adds nothing, and neither does an indirect transfer, which names no target.
/// `target` is also told whether the call passes a stack argument.
fn add_reads_through(
    dead: &CalleeEntryDead,
    mut target: impl FnMut(&Address, bool) -> Option<Rc<Vec<RegRead>>>,
) -> Option<Vec<RegRead>> {
    if !dead.complete || dead.named_cuts.is_empty() {
        return None;
    }
    let idx = dead.reg_idx;
    let own = dead.read_bytes();
    let mut reads = dead.reads_live.clone();
    let before = reads.len();
    for (i, (t, written)) in dead.named_cuts.iter().enumerate() {
        let Some(inner) = target(t, dead.stack_arg_cuts.contains(&i)) else { continue };
        for &(ridx, off, sz) in inner.iter() {
            let covered = |b: u64| written.contains(&(idx, b)) || own.contains(&(idx, b));
            if ridx != idx || (off..off + sz.max(0) as u64).any(covered) {
                continue;
            }
            if !reads.contains(&(ridx, off, sz)) {
                reads.push((ridx, off, sz));
            }
        }
    }
    (reads.len() > before).then_some(reads)
}

/// One decoded p-code op, kept in emission order.
pub(crate) struct RawOp {
    pub(crate) opc: OpCode,
    pub(crate) out: Option<VarnodeData>,
    pub(crate) ins: Vec<VarnodeData>,
}

/// Recording sink for [`probe_callee_entry_dead`]: the raw p-code of ONE machine
/// instruction, in order, plus whether that instruction branches inside itself.
#[derive(Default)]
pub(crate) struct EntryEmit {
    pub(crate) ops: Vec<RawOp>,
    pub(crate) internal_flow: bool,
}

impl kuna_sleigh::translate::PcodeEmit for EntryEmit {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        if matches!(opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH) {
            if let Some(sp) = vars.first().and_then(|v| v.space.as_ref()) {
                if sp.get_type() == spacetype::IPTR_CONSTANT {
                    self.internal_flow = true;
                }
            }
        }
        self.ops.push(RawOp { opc, out: outvar.cloned(), ins: vars.to_vec() });
    }
}

/// A pending path: where to resume and what is already written on the way there.
struct Frame {
    at: Address,
    written: ByteSet,
    /// Bytes written behind a loop inside their own instruction, which
    /// [`Self::written`] lacks. See [`CalleeEntryDead::used_read_bytes`].
    looped: ByteSet,
    pushed: Pushed,
    stored: Stored,
    flags: FlagPath,
}

/// What a path had done when the walk took an instruction.
struct Visit {
    written: ByteSet,
    flags: FlagPath,
    pushed: Pushed,
}

/// The stack slots a path has pushed registers into, and which register bytes
/// it never wrote went there, while nothing has read the slot back.
#[derive(Clone, Default, PartialEq)]
struct Pushed {
    /// The stack pointer the pushes moved, `(offset, size)` in the register space.
    sp: Option<(u64, u32)>,
    /// Each slot as `(offset from the current stack pointer, width, bytes)`.
    slots: Vec<(i64, i64, ByteSet)>,
}

impl Pushed {
    /// Count every pending push as a read after all: something read the stack
    /// in a way the walk cannot place, or the path left for code it does not see.
    fn flush(&mut self, res: &mut CalleeEntryDead) {
        for (_, _, mut bytes) in self.slots.drain(..) {
            res.unpadded_read_bytes.append(&mut bytes);
        }
    }

    /// Count the pushes in `[off, off+size)` as reads: the stack was read there.
    fn read_back(&mut self, res: &mut CalleeEntryDead, off: i64, size: i64) {
        let (hit, keep): (Vec<_>, Vec<_>) =
            self.slots.drain(..).partition(|(o, w, _)| *o < off + size && off < *o + *w);
        self.slots = keep;
        for (_, _, mut bytes) in hit {
            res.unpadded_read_bytes.append(&mut bytes);
        }
    }

    /// The stack pointer moved down by `d` bytes (up, for a negative `d`); a
    /// slot it moved back past is dropped (the frame released it).
    fn shift(&mut self, d: i64) {
        for slot in &mut self.slots {
            slot.0 += d;
        }
        self.slots.retain(|(o, _, _)| *o >= 0);
    }

    /// Is `v` the stack pointer itself?
    fn is_sp(&self, v: &VarnodeData, reg_idx: int4) -> bool {
        self.sp.is_some_and(|(off, size)| {
            v.offset == off && v.size == size && v.space.as_ref().is_some_and(|s| s.get_index() == reg_idx)
        })
    }

    /// Follow one op's use of the stack pointer. `derived` holds the offset from
    /// it of every temporary computed from it so far in this instruction (`None`
    /// when not a constant), `pushing` the bytes the instruction's push copied,
    /// and `moved` how far the instruction has moved the stack pointer down.
    fn track(
        &mut self,
        op: &RawOp,
        res: &mut CalleeEntryDead,
        derived: &mut HashMap<u64, Option<i64>>,
        pushing: &mut ByteSet,
        moved: &mut i64,
    ) {
        let reg_idx = res.reg_idx;
        let unique = |v: &VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL);
        let at = |v: &VarnodeData| -> Option<Option<i64>> {
            if self.is_sp(v, reg_idx) {
                Some(Some(0))
            } else if unique(v) {
                derived.get(&v.offset).copied()
            } else {
                None
            }
        };
        let constant = |v: &VarnodeData| {
            v.space.as_ref().filter(|s| s.get_type() == spacetype::IPTR_CONSTANT).map(|_| {
                let bits = 64 - 8 * v.size.min(8);
                ((v.offset << bits) as i64) >> bits
            })
        };
        // The constant operand of `base + c` or `c + base`, and `base - c`.
        let offset = |op: &RawOp, base: &dyn Fn(&VarnodeData) -> bool| -> Option<i64> {
            match (op.opc, op.ins.as_slice()) {
                (OpCode::CPUI_INT_ADD, [a, b]) if base(a) => constant(b),
                (OpCode::CPUI_INT_ADD, [a, b]) if base(b) => constant(a),
                (OpCode::CPUI_INT_SUB, [a, b]) if base(a) => constant(b).map(|c| -c),
                _ => None,
            }
        };
        if op.out.as_ref().is_some_and(|o| self.is_sp(o, reg_idx)) {
            let step = offset(op, &|v| self.is_sp(v, reg_idx)).map(|c| -c);
            match step {
                Some(d) => {
                    self.shift(d);
                    *moved += d;
                }
                None => self.flush(res),
            }
            return;
        }
        match op.opc {
            OpCode::CPUI_LOAD => match op.ins.get(1).and_then(at) {
                Some(Some(off)) => {
                    let size = op.out.as_ref().map_or(1, |o| o.size as i64);
                    self.read_back(res, off, size);
                }
                Some(None) => self.flush(res),
                None => {}
            },
            OpCode::CPUI_STORE => {
                if op.ins.get(2).and_then(at).is_some() {
                    self.flush(res);
                    return;
                }
                if let (Some(Some(off)), Some(value)) = (op.ins.get(1).and_then(at), op.ins.get(2)) {
                    let size = value.size as i64;
                    self.slots.retain(|(o, w, _)| !(*o < off + size && off < *o + *w));
                    if unique(value) {
                        self.slots.push((off, size, std::mem::take(pushing)));
                    }
                }
            }
            _ => {
                let from = op.ins.iter().filter_map(at).next();
                let Some(from) = from else {
                    if let Some(o) = op.out.as_ref().filter(|o| unique(o)) {
                        derived.remove(&o.offset);
                    }
                    return;
                };
                match op.out.as_ref() {
                    Some(o) if unique(o) => {
                        let off = match (op.opc, from) {
                            (OpCode::CPUI_COPY, d) => d,
                            (_, Some(d)) => offset(op, &|v| at(v).is_some()).map(|c| d + c),
                            _ => None,
                        };
                        derived.insert(o.offset, off);
                    }
                    Some(o) if o.size > 1 => self.flush(res),
                    _ => {}
                }
            }
        }
    }

    /// At a call: classify the registers pushed for it. `n` is the number of
    /// stack arguments the call takes (from the format resolver, `None` when
    /// unknown). The slots rise without a gap from the return address the call
    /// pushed `moved` bytes below them; the lowest `n` of that run are the stack
    /// arguments the callee reads, so they COUNT as reads, and any slot above
    /// them is an alignment pad the call never reads, so it does NOT. A gap, or
    /// an unknown `n`, leaves every slot a read -- the conservative answer, since
    /// without positive evidence a push is treated as a real read.
    fn at_call(&mut self, res: &mut CalleeEntryDead, moved: i64, n: Option<usize>) {
        self.slots.sort_by_key(|s| s.0);
        let mut next = moved;
        for (off, width, mut bytes) in self.slots.drain(..) {
            let contiguous = off == next;
            if contiguous {
                next += width;
            }
            let pad = contiguous && matches!(n, Some(n) if off - moved >= 8 * n as i64);
            if !pad {
                res.unpadded_read_bytes.append(&mut bytes);
            }
        }
    }
}

/// Decode a callee body and report which register bytes it is *proven* never to
/// read before writing (C++ has no analogue).
///
/// The walk starts at `entry`, follows fall-through and resolved machine branch
/// targets, and ends a path at a `RETURN`, a nested call, an unresolved indirect
/// branch, a register-file `LOAD`/`STORE`, or an undecodable instruction —
/// recording, at each of those, the bytes already written on the way there. Only
/// bytes written before EVERY such terminator stay provable. It abandons the
/// whole summary — proving nothing — on the instruction budget or a runaway
/// written/cut set.
pub fn probe_callee_entry_dead<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
) -> CalleeEntryDead {
    probe_entry(tr, entry, reg_idx, false)
}

/// [`probe_callee_entry_dead`], with `follow` also walking the paths that skip
/// a conditional return into [`CalleeEntryDead::skipped`].
pub fn probe_entry<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
    follow: bool,
) -> CalleeEntryDead {
    probe_entry_with(tr, entry, reg_idx, follow, &[], &std::collections::BTreeMap::new())
}

/// Probe a raw call continuation using only instruction starts and byte lengths
/// admitted by that caller's partition and bounds.
pub(super) fn probe_entry_raw_caller<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
    instruction_len: &dyn Fn(&Address) -> Option<u32>,
) -> CalleeEntryDead {
    probe_walk(
        tr, entry, reg_idx, false, &[], &std::collections::BTreeMap::new(), None, Some(instruction_len), None,
    )
}

/// [`probe_entry`], recording where a path reaches one of the system-call user
/// ops `traps` ([`CalleeEntryDead::traps_unwritten`]). `stack_args` gives the
/// stack-argument count of each format call by its VMA, so a register the callee
/// only pushes above a call's arguments (an alignment pad) is told from one it
/// forwards as a stack argument.
pub fn probe_entry_with<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
    follow: bool,
    traps: &[uint4],
    stack_args: &std::collections::BTreeMap<u64, usize>,
) -> CalleeEntryDead {
    probe_walk(tr, entry, reg_idx, follow, traps, stack_args, None, None, None)
}

/// What a walk carried past calls ([`probe_through_calls`]) knows of each direct
/// call's target, by `(space index, offset)`: the register bytes it writes on
/// every path, after which the path goes on, or `None` for a target that ends
/// the path (a thunk the dynamic linker resolves, so no caller keeps a value in
/// a call-clobbered register across it).
pub(super) type Through = HashMap<(int4, u64), Option<ByteSet>>;

/// [`probe_entry_with`], also recording, with `first`, each direct call the
/// path hands a stack argument ([`stackargs`]).
///
/// A walk that reads on past a user op may run out of instructions where one
/// that ends there would not: box2d's `b2UpdateBodyMassData` meets AArch64's
/// `movi` early on. The shorter walk then answers. So does the one that does not
/// tell the condition flags apart where only they lead a path into bytes that
/// do not decode: such a path is no evidence against what the others read.
#[allow(clippy::too_many_arguments)]
fn probe_walk<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
    follow: bool,
    traps: &[uint4],
    stack_args: &std::collections::BTreeMap<u64, usize>,
    first: Option<&FirstStackArg>,
    raw_caller: Option<&dyn Fn(&Address) -> Option<u32>>,
    through: Option<&Through>,
) -> CalleeEntryDead {
    let probe = |stop, blind| probe_once(tr, entry, reg_idx, follow, traps, stack_args, first, raw_caller, through, stop, blind);
    let res = probe(false, false);
    if res.undecodable {
        let blind = probe(false, true);
        return if blind.answers() { blind } else { res };
    }
    if res.complete || !res.past_user_op {
        return res;
    }
    let short = probe(true, false);
    if short.complete { short } else { res }
}

/// [`probe_walk`], ending every path at a user op with `stops_at_user_ops`, and
/// blind to the condition flags with `ignores_flags`.
#[allow(clippy::too_many_arguments)]
fn probe_once<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    reg_idx: int4,
    follow: bool,
    traps: &[uint4],
    stack_args: &std::collections::BTreeMap<u64, usize>,
    first: Option<&FirstStackArg>,
    raw_caller: Option<&dyn Fn(&Address) -> Option<u32>>,
    through: Option<&Through>,
    stops_at_user_ops: bool,
    ignores_flags: bool,
) -> CalleeEntryDead {
    let fresh = || CalleeEntryDead { reg_idx, complete: true, stops_at_user_ops, ignores_flags, ..CalleeEntryDead::default() };
    let mut res = fresh();
    let Some(entry_space) = entry.get_space() else {
        res.complete = false;
        return res;
    };
    if entry_space.get_type() != spacetype::IPTR_PROCESSOR || reg_idx < 0 {
        res.complete = false;
        return res;
    }
    let start = vec![Frame {
        at: entry.clone(),
        written: ByteSet::new(),
        looped: ByteSet::new(),
        pushed: Pushed::default(),
        stored: Stored::default(),
        flags: FlagPath::default(),
    }];
    let mut skips = Vec::new();
    let skip_to = if follow { Skips::Aside(&mut skips) } else { Skips::Dropped };
    walk(tr, &mut res, start, skip_to, traps, stack_args, first, raw_caller, through);
    if res.complete && !skips.is_empty() {
        let mut late = fresh();
        walk(tr, &mut late, skips, Skips::Walked, traps, stack_args, first, raw_caller, through);
        res.skipped = Some(Box::new(late));
    }
    if !res.complete {
        if !res.undecodable {
            res.prefix_read_bytes = std::mem::take(&mut res.consumed_read_bytes);
        }
        res.consumed_read_bytes.clear();
        res.reads.clear();
        res.reads_live.clear();
        res.live_read_bytes.clear();
        res.unpadded_read_bytes.clear();
        res.stored_read_bytes.clear();
        res.paired_read_bytes.clear();
        res.stored_below_bytes.clear();
        res.stored_top_bytes.clear();
        res.cuts.clear();
        res.opaque_cuts.clear();
        res.jumps = 0;
        res.jump_cuts.clear();
        res.named_cuts.clear();
        res.stack_arg_cuts.clear();
        res.returning_opaque = 0;
        res.return_reads.clear();
        res.cond_written.clear();
        res.skipped = None;
    }
    res.shrink_to_fit();
    res
}

/// Where a walk sends the paths that skip a conditional return.
enum Skips<'a> {
    /// Not walked: the path ends with the return, and [`CalleeEntryDead::lost`] records it.
    Dropped,
    /// Collected for a separate walk.
    Aside(&'a mut Vec<Frame>),
    /// Walked here, as any other path.
    Walked,
}

/// Walk every path from `todo` into `res`.
#[allow(clippy::too_many_arguments)]
fn walk<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    res: &mut CalleeEntryDead,
    mut todo: Vec<Frame>,
    mut skips: Skips<'_>,
    traps: &[uint4],
    stack_args: &std::collections::BTreeMap<u64, usize>,
    first: Option<&FirstStackArg>,
    raw_caller: Option<&dyn Fn(&Address) -> Option<u32>>,
    through: Option<&Through>,
) {
    let mut visited: HashMap<(int4, u64), Vec<Visit>> = HashMap::new();
    let mut budget = MAX_PROBE_INSTRUCTIONS;
    let follow = !matches!(skips, Skips::Dropped);
    let mut found = Vec::new();
    while let Some(mut frame) = todo.pop() {
        let Some(sp) = frame.at.get_space() else {
            res.complete = false;
            break;
        };
        let offset = frame.at.get_offset();
        let expected_len = match raw_caller {
            Some(instruction_len) => {
                let Some(len) = instruction_len(&frame.at) else { continue };
                Some(len)
            }
            None => None,
        };
        let key = (sp.get_index(), offset);
        // A revisit whose incoming written set is a SUPERSET of one already
        // processed adds nothing: the earlier, more conservative pass recorded
        // at least every read-before-write this one would, where it allowed
        // every flag value this one does.
        let seen = visited.entry(key).or_default();
        if seen.len() >= MAX_FLAG_VISITS {
            frame.flags = FlagPath::default();
        }
        if let Some(prev) = seen.iter().find(|v| v.written.is_subset(&frame.written) && v.flags.covers(&frame.flags)) {
            // That pass also finds what reads back the same pushes.
            if prev.pushed != frame.pushed {
                frame.pushed.flush(res);
            }
            continue;
        }
        // Walked again for its flags alone, an instruction costs no budget.
        let again = seen.iter().any(|v| v.written.is_subset(&frame.written));
        seen.push(Visit { written: frame.written.clone(), flags: frame.flags.clone(), pushed: frame.pushed.clone() });
        if (budget == 0 && !again) || res.cuts.len() > MAX_CUTS || frame.written.len() > MAX_WRITTEN_BYTES {
            res.complete = false;
            break;
        }
        budget -= u32::from(!again);
        let mut emit = EntryEmit::default();
        let len = match tr.one_instruction(&mut emit, &frame.at) {
            Ok(n) if n > 0 => n,
            // Undecodable: the path ends where the walk cannot see.
            _ => {
                res.undecodable = true;
                frame.pushed.flush(res);
                res.opaque_cuts.push(frame.written.clone());
                res.cuts.push(frame.written);
                continue;
            }
        };
        if expected_len.is_some_and(|expected| len as u32 != expected) {
            continue;
        }
        if let Some(reg) = bitinsert::fills(tr, &emit, &frame.at, len, res.reg_idx) {
            bitinsert::forget(&mut emit, &reg, res.reg_idx);
        }
        let skip = if follow { Some(&mut found) } else { None };
        let paths = (frame.looped, frame.pushed, frame.stored, frame.flags);
        match step_instruction(res, &emit, frame.written, paths, &frame.at, len, skip, traps, stack_args, first, through) {
            // The path that skips a predicated write goes first: it has the
            // smaller written set, so the one that ran it is a superset where
            // the two meet, and costs no second walk of what follows.
            Some(mut next) => {
                if next.len() == 2 && next[0].at == next[1].at {
                    next.reverse();
                }
                todo.extend(next)
            }
            None => break,
        }
        match &mut skips {
            Skips::Dropped => {}
            Skips::Aside(out) => out.append(&mut found),
            Skips::Walked => todo.append(&mut found),
        }
    }
}

/// The first op the internal branch `op`, the instruction's op `k` of `len`,
/// does not skip: past every one where it does not branch ahead inside the
/// instruction.
fn skip_end(op: &RawOp, k: usize, len: usize) -> usize {
    let internal = |v: &&VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT);
    op.ins
        .first()
        .filter(internal)
        .and_then(|v| k.checked_add(usize::try_from(v.offset).ok()?))
        .filter(|&end| end > k && end <= len)
        .unwrap_or(usize::MAX)
}

/// Does the internal branch `op`, the instruction's op `k`, go back in the instruction?
fn branches_back(op: &RawOp, k: usize) -> bool {
    let Some(v) = op.ins.first() else { return false };
    let unused = 64 - 8 * v.size.clamp(1, 8);
    let by = ((v.offset << unused) as i64) >> unused;
    v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT) && by < 0 && by.unsigned_abs() <= k as u64
}

/// Count a user op whose instruction then only computes and returns, and keep
/// the register reads it makes on the way. Answers whether it was one.
fn note_returning_user_op(res: &mut CalleeEntryDead, rest: &[RawOp]) -> bool {
    let returns = rest.last().is_some_and(|o| o.opc == OpCode::CPUI_RETURN);
    let flows = rest[..rest.len().saturating_sub(1)].iter().any(|o| {
        matches!(
            o.opc,
            OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
                | OpCode::CPUI_LOAD
                | OpCode::CPUI_STORE
        )
    });
    if !returns || flows {
        return false;
    }
    res.returning_opaque += 1;
    for o in rest {
        for v in &o.ins {
            if v.space.as_ref().is_some_and(|sp| sp.get_index() == res.reg_idx) {
                res.return_reads.push((res.reg_idx, v.offset, v.size as int4));
            }
        }
    }
    true
}

/// End a path at a return inside an instruction that may already have branched
/// past it. With `skip`, each such branch's path resumes there from the bytes
/// written before it; without, the path is lost.
fn end_at_return(
    res: &mut CalleeEntryDead,
    targets: &[Address],
    before: &[ByteSet],
    skip: Option<&mut Vec<Frame>>,
) -> Option<Vec<Frame>> {
    match skip {
        Some(out) if targets.len() == before.len() => out.extend(
            targets
                .iter()
                .zip(before)
                .map(|(t, w)| Frame {
                    at: t.clone(),
                    written: w.clone(),
                    looped: ByteSet::new(),
                    pushed: Pushed::default(),
                    stored: Stored::default(),
                    flags: FlagPath::default(),
                }),
        ),
        _ => res.lost |= !targets.is_empty(),
    }
    Some(Vec::new())
}

/// Is this op's result a CONSTANT whatever the register held — a compiler's way
/// of writing a fixed value into a register it is about to reuse?
///
/// `xor ecx,ecx` and `sub eax,eax` are how every compiler writes zero, `and
/// edx,0` the same, and `or rdx,-1` is how it writes all-ones; each of them
/// reads the register it is about to clobber, and the p-code says so. The read
/// is formal — the result does not depend on it — and counting it would make a
/// scratch register look like an incoming argument.
pub(crate) fn is_value_erasing(op: &RawOp) -> bool {
    if op.ins.len() != 2 {
        return false;
    }
    let (a, b) = (&op.ins[0], &op.ins[1]);
    let same_varnode = a.size == b.size
        && a.offset == b.offset
        && match (a.space.as_ref(), b.space.as_ref()) {
            (Some(x), Some(y)) => x.get_index() == y.get_index(),
            _ => false,
        };
    let constant = |v: &VarnodeData, want: u64| {
        v.space.as_ref().map(|s| s.get_type() == spacetype::IPTR_CONSTANT).unwrap_or(false)
            && v.offset == want
    };
    let all_ones = |v: &VarnodeData| {
        let mask = if v.size >= 8 { u64::MAX } else { (1u64 << (v.size * 8)) - 1 };
        constant(v, mask)
    };
    match op.opc {
        OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB => same_varnode,
        OpCode::CPUI_INT_AND => constant(a, 0) || constant(b, 0),
        OpCode::CPUI_INT_OR => all_ones(a) || all_ones(b),
        _ => false,
    }
}

/// Does this op compare a value with itself, so its result is the same
/// whatever the value is? x86 `sbb %ecx,%ecx` computes its carry and overflow
/// from `ecx < ecx` and `sborrow(ecx,ecx)` and its result from `ecx - ecx`.
pub(crate) fn compares_with_itself(op: &RawOp) -> bool {
    let [a, b] = op.ins.as_slice() else { return false };
    let same = a.size == b.size
        && a.offset == b.offset
        && matches!((a.space.as_ref(), b.space.as_ref()), (Some(x), Some(y)) if x.get_index() == y.get_index());
    same && matches!(
        op.opc,
        OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESSEQUAL
            | OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_SBORROW
    )
}

/// What one byte of a varnode holds inside an instruction: a constant, or byte `.1` of the
/// value op `.0` wrote, or of the register or temporary nothing in the instruction wrote
/// before (`None`, then its space and offset). `inverted` for its complement.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Constant(u8),
    Value { from: (Option<usize>, int4, u64), inverted: bool },
}

/// What the `i`-th least significant byte of `v` holds where op `k` of the instruction reads
/// it, followed back through the copies, extensions, truncations and complements before it.
fn held(ops: &[RawOp], mut k: usize, v: &VarnodeData, i: u32) -> Held {
    let (mut v, mut i, mut inverted) = (v, i, false);
    let constant = |b: u8, inverted: bool| Held::Constant(if inverted { !b } else { b });
    loop {
        let space = v.space.as_ref();
        if space.is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT) {
            return constant(if i < 8 { (v.offset >> (8 * i)) as u8 } else { 0 }, inverted);
        }
        let at = |v: &VarnodeData, i: u32| {
            let big = v.space.as_ref().is_some_and(|s| s.is_big_endian());
            v.offset + u64::from(if big { v.size - 1 - i } else { i })
        };
        let byte = at(v, i);
        let writes = |o: &RawOp| {
            o.out.as_ref().is_some_and(|w| slot(w).0 == slot(v).0 && (w.offset..w.offset + u64::from(w.size)).contains(&byte))
        };
        let Some(j) = ops[..k].iter().rposition(writes) else {
            return Held::Value { from: (None, slot(v).0, byte), inverted };
        };
        let (op, out) = (&ops[j], ops[j].out.as_ref().expect("the op writes the byte"));
        let n = (0..out.size).find(|&n| at(out, n) == byte).unwrap_or(0);
        let Some(from) = op.ins.first() else { return Held::Value { from: (Some(j), 0, u64::from(n)), inverted } };
        i = match op.opc {
            OpCode::CPUI_COPY => n,
            OpCode::CPUI_INT_NEGATE => {
                inverted = !inverted;
                n
            }
            OpCode::CPUI_INT_ZEXT if n < from.size => n,
            OpCode::CPUI_INT_ZEXT => return constant(0, inverted),
            OpCode::CPUI_SUBPIECE if op.ins.len() == 2 && op.ins[1].offset + u64::from(n) < u64::from(from.size) => {
                op.ins[1].offset as u32 + n
            }
            _ => return Held::Value { from: (Some(j), 0, u64::from(n)), inverted },
        };
        (v, k) = (from, j);
    }
}

/// Is the result of op `k` of the instruction the same whatever its registers hold?
/// [`is_value_erasing`] and [`compares_with_itself`] answer for a register the op names twice.
/// An instruction may copy one operand aside first (`vxorps xmm2,xmm2,xmm2` is `t = xmm2`, then
/// `xmm2 ^ t` in each lane) or complement it (`pandn xmm2,xmm2`), so the operands are followed
/// back to what they hold. Not where the instruction branches inside itself and may have skipped
/// a write.
fn result_is_fixed(emit: &EntryEmit, k: usize) -> bool {
    let op = &emit.ops[k];
    if is_value_erasing(op) || compares_with_itself(op) {
        return true;
    }
    let [a, b] = op.ins.as_slice() else { return false };
    let each = |test: &dyn Fn(Held, Held) -> bool| {
        !emit.internal_flow && a.size == b.size && (0..a.size).all(|i| test(held(&emit.ops, k, a, i), held(&emit.ops, k, b, i)))
    };
    let opposite = |x: Held, y: Held| {
        matches!((x, y), (Held::Value { from: f, inverted: p }, Held::Value { from: g, inverted: q }) if f == g && p != q)
    };
    match op.opc {
        OpCode::CPUI_INT_XOR
        | OpCode::CPUI_INT_SUB
        | OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_SLESS
        | OpCode::CPUI_INT_LESSEQUAL
        | OpCode::CPUI_INT_SLESSEQUAL
        | OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL
        | OpCode::CPUI_INT_SBORROW => each(&|x, y| x == y),
        OpCode::CPUI_INT_AND => each(&|x, y| x == Held::Constant(0) || y == Held::Constant(0) || opposite(x, y)),
        OpCode::CPUI_INT_OR => each(&|x, y| x == Held::Constant(0xff) || y == Held::Constant(0xff) || opposite(x, y)),
        _ => false,
    }
}

thread_local! {
    /// The engine's evaluator of each op-code ([`zero_products`]). It knows no float format, so
    /// it declines the float ops.
    static EVALUATORS: Vec<Option<Rc<dyn OpBehavior>>> = {
        struct NoFloats;
        impl FloatFormatProvider for NoFloats {
            fn get_float_format(&self, _size: i32) -> Option<&kuna_num::float::FloatFormat> {
                None
            }
        }
        let mut table = Vec::new();
        let none: Rc<dyn FloatFormatProvider> = Rc::new(NoFloats);
        kuna_num::opbehavior::register_instructions(&mut table, &none);
        table
    };
}

/// The value of an op whose inputs all hold the constants `values`, if it fits 8 bytes and the
/// engine's evaluator gives one.
fn evaluated(op: &RawOp, out: u32, values: &[u64]) -> Option<u64> {
    // A load from the constant space gives the address itself.
    if op.opc == OpCode::CPUI_LOAD {
        let space = op.ins[0].space.as_ref()?;
        return values.get(1).copied().filter(|_| space.get_index() as u64 == op.ins[0].offset);
    }
    // Wider than 8 bytes, only what an evaluator of 8 bytes still gets right: a value is then
    // one whose upper bytes are zero.
    let widens = op.opc == OpCode::CPUI_INT_SEXT && op.ins[0].size <= 8;
    let bitwise = matches!(
        op.opc,
        OpCode::CPUI_COPY
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_SUBPIECE
    );
    let narrow = out <= 8 && op.ins.iter().all(|v| v.size <= 8);
    if !narrow && !widens && !bitwise {
        return None;
    }
    let (size, of) = (out as i32, op.ins[0].size as i32);
    let n = EVALUATORS.with(|table| {
        let behavior = table.get(op.opc as usize)?.as_ref().filter(|b| !b.is_special())?;
        match *values {
            [a] if behavior.is_unary() => behavior.evaluate_unary(size, of, a).ok(),
            [a, b] if !behavior.is_unary() => behavior.evaluate_binary(size, of, a, b).ok(),
            _ => None,
        }
    })?;
    (!widens || out <= 8 || n >> 63 == 0).then_some(n & calc_mask(size))
}

/// Which ops of the instruction multiply or mask a value with zero, so that the value does not
/// count, where constants of the instruction compute the zero. x86 selects lane 0 of an unmasked
/// EVEX `vmovsd` or `vcvtss2sd`, and every lane of `vcvtps2ph`, with a mask of all ones:
/// `new * bit + old * !bit`. None where the instruction branches inside itself and may have
/// skipped a write.
fn zero_products(emit: &EntryEmit) -> Vec<bool> {
    let mut zeros = vec![false; emit.ops.len()];
    let drops = |op: &RawOp| matches!(op.opc, OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_AND);
    let literal = |v: &VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT);
    let starts = |op: &RawOp| op.out.is_some() && op.ins.iter().all(literal) || drops(op) && op.ins.iter().any(literal);
    if emit.internal_flow || !emit.ops.iter().any(drops) || !emit.ops.iter().any(starts) {
        return zeros;
    }
    let byte = |v: &VarnodeData, i: u32| {
        let big = v.space.as_ref().is_some_and(|s| s.is_big_endian());
        (slot(v).0, v.offset.wrapping_add(u64::from(if big { v.size - 1 - i } else { i })))
    };
    let mut known: BTreeMap<(int4, u64), u8> = BTreeMap::new();
    for (k, op) in emit.ops.iter().enumerate() {
        let Some(out) = op.out.as_ref() else { continue };
        let value = |v: &VarnodeData| {
            if literal(v) {
                return Some(v.offset & calc_mask(v.size as i32));
            }
            (0..v.size).rev().try_fold(0u64, |n, i| (n >> 56 == 0).then_some(n << 8 | u64::from(*known.get(&byte(v, i))?)))
        };
        zeros[k] = drops(op) && op.ins.iter().any(|v| value(v) == Some(0));
        let result = if zeros[k] {
            Some(0)
        } else {
            op.ins.iter().map(value).collect::<Option<Vec<u64>>>().and_then(|values| evaluated(op, out.size, &values))
        };
        if let Some(n) = result {
            known.extend((0..out.size).map(|i| (byte(out, i), n.checked_shr(8 * i).unwrap_or(0) as u8)));
        } else {
            let (space, first) = (slot(out).0, out.offset);
            let last = first.saturating_add(u64::from(out.size.max(1)) - 1);
            while let Some((&b, _)) = known.range((space, first)..=(space, last)).next() {
                known.remove(&b);
            }
        }
    }
    zeros
}

/// The op of the instruction the branch `op`, its op `k`, goes to inside it.
fn internal_target(op: &RawOp, k: usize) -> Option<usize> {
    let v = op.ins.first().filter(|v| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT))?;
    let unused = 64 - 8 * v.size.clamp(1, 8);
    usize::try_from(k as i64 + (((v.offset << unused) as i64) >> unused)).ok()
}

/// The bytes whose values still reach something at one point of an instruction: an effect of
/// the instruction or what it leaves in a register (`kept`), or an operand of a user op and
/// nothing else so far (`named`).
#[derive(Clone, Default, PartialEq)]
struct Reaching {
    kept: ByteSet,
    named: ByteSet,
}

/// Which ops of the instruction need the values they read: those whose result can still reach
/// something outside the instruction, a register it leaves written, memory or a branch.
///
/// The ops are walked backwards from each way out, so a temporary carries a register only up to
/// the op that overwrites it. An AVX-512 instruction copies its old destination aside for its
/// mask, and with `{z}` overwrites the copy with zero. An op whose result is fixed needs nothing
/// ([`result_is_fixed`], [`zero_products`]). The target of an indirect branch or call is needed,
/// though [`skip_input`] calls it no data read. A user op may not need its operands: compilers
/// set every bit of a vector register or clear it from itself (`vpcmpeqd ymm1,ymm1,ymm1`), and
/// `vsqrtsd xmm1,xmm1,xmm0` keeps the upper lane of one that may hold nothing. So an operand
/// that reaches only user ops, directly or through moves, is not needed either.
///
/// Every op counts where the instruction is too long, or loops too often, to tell.
fn ops_that_need_values(emit: &EntryEmit) -> Vec<bool> {
    const MOST_OPS: usize = 4096;
    const MOST_ROUNDS: usize = 8;
    let ops = &emit.ops;
    let bytes = |v: &VarnodeData| {
        let (space, first) = (slot(v).0, v.offset);
        (0..u64::from(v.size)).map(move |b| (space, first.wrapping_add(b)))
    };
    let of = |v: &VarnodeData, kind: spacetype| v.space.as_ref().is_some_and(|s| s.get_type() == kind);
    let left = Reaching { kept: left_written(ops), named: ByteSet::new() };
    let mut needs = vec![true; ops.len()];
    if ops.len() > MOST_OPS {
        return needs;
    }
    let zeros = zero_products(emit);
    let reads = |op: &RawOp, i: usize| {
        let target = i == 0 && matches!(op.opc, OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN);
        target || !skip_input(op.opc, i)
    };
    let mut entered: HashMap<usize, Reaching> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| matches!(o.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH))
        .filter_map(|(k, o)| Some((internal_target(o, k).filter(|&t| t < ops.len())?, Reaching::default())))
        .collect();
    for _ in 0..MOST_ROUNDS {
        let mut settled = true;
        let mut live = left.clone();
        for (k, op) in ops.iter().enumerate().rev() {
            let target = || internal_target(op, k).and_then(|t| entered.get(&t)).unwrap_or(&left).clone();
            let other = match op.opc {
                OpCode::CPUI_BRANCH => {
                    live = target();
                    None
                }
                OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => {
                    live = left.clone();
                    None
                }
                OpCode::CPUI_CBRANCH => Some(target()),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => Some(left.clone()),
                _ => None,
            };
            if let Some(mut other) = other {
                live.kept.append(&mut other.kept);
                live.named.append(&mut other.named);
            }
            let moves = matches!(
                op.opc,
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_NEGATE | OpCode::CPUI_SUBPIECE
            );
            let (mut kept, mut named) = (op.out.is_none() || op.opc == OpCode::CPUI_LOAD, false);
            for b in op.out.iter().flat_map(bytes) {
                kept |= live.kept.remove(&b);
                named |= live.named.remove(&b);
            }
            if op.opc == OpCode::CPUI_CALLOTHER {
                (kept, named) = (false, true);
            } else if (kept || named) && (zeros[k] || result_is_fixed(emit, k)) {
                (kept, named) = (false, false);
            } else if named && !moves {
                kept = true;
            }
            needs[k] = kept;
            if kept || named {
                let into = if kept { &mut live.kept } else { &mut live.named };
                let read = op.ins.iter().enumerate().filter(|(i, v)| reads(op, *i) && !of(v, spacetype::IPTR_CONSTANT));
                into.extend(read.flat_map(|(_, v)| bytes(v)));
            }
            if let Some(before) = entered.get_mut(&k).filter(|before| **before != live) {
                settled = false;
                *before = live.clone();
            }
        }
        if settled {
            return needs;
        }
    }
    vec![true; ops.len()]
}

/// The bytes the ops of an instruction write outside its temporaries, which it may leave
/// written. Not a register it only sets a copy of its old destination aside in, before it
/// overwrites that: x86 uses `ZmmMask`, which no program names, for each AVX-512 instruction.
/// One it read first is a real one (`xchg rax,r8` copies `r8` to `rax` and overwrites `r8`).
fn left_written(ops: &[RawOp]) -> ByteSet {
    let of = |v: &VarnodeData, kind: spacetype| v.space.as_ref().is_some_and(|s| s.get_type() == kind);
    let meets = |a: &VarnodeData, b: &VarnodeData| {
        slot(a).0 == slot(b).0 && a.offset < b.offset + b.size as u64 && b.offset < a.offset + a.size as u64
    };
    let mut left = ByteSet::new();
    for (k, op) in ops.iter().enumerate() {
        let Some(out) = op.out.as_ref().filter(|v| !of(v, spacetype::IPTR_INTERNAL)) else { continue };
        let first = Held::Value { from: (None, slot(out).0, out.offset), inverted: false };
        let aside = op.opc == OpCode::CPUI_COPY
            && !ops[..k].iter().any(|o| o.ins.iter().any(|v| meets(v, out)))
            && op.ins.first().is_some_and(|from| {
                let over = (k + 1..ops.len()).find(|&j| ops[j].out.as_ref().is_some_and(|w| meets(w, from)));
                over.is_some_and(|j| held(ops, j + 1, &VarnodeData { size: 1, ..from.clone() }, 0) != first)
            });
        for b in (0..u64::from(out.size)).map(|b| (slot(out).0, out.offset.wrapping_add(b))) {
            if aside {
                left.remove(&b);
            } else {
                left.insert(b);
            }
        }
    }
    left
}

/// Run one decoded instruction's p-code against the incoming written set.
///
/// Records every read-before-write into `res`, and returns the frames the walk
/// should continue with (empty when the path ended). `None` means the summary
/// was abandoned. With `skip`, the paths that branch past a return inside this
/// instruction are pushed there.
#[allow(clippy::too_many_arguments)]
fn step_instruction(
    res: &mut CalleeEntryDead,
    emit: &EntryEmit,
    written: ByteSet,
    (mut looped, mut pushed, mut stored, mut flags): (ByteSet, Pushed, Stored, FlagPath),
    at: &Address,
    len: i32,
    skip: Option<&mut Vec<Frame>>,
    traps: &[uint4],
    stack_args: &std::collections::BTreeMap<u64, usize>,
    first: Option<&FirstStackArg>,
    through: Option<&Through>,
) -> Option<Vec<Frame>> {
    let mut cur = written;
    let mut skipped_to = 0;
    let mut left_at = 0;
    let mut targets: Vec<Address> = Vec::new();
    let mut before: Vec<ByteSet> = Vec::new();
    let mut taken: Vec<FlagPath> = Vec::new();
    let mut ends_flow = false;
    let multi_store = emit
        .ops
        .iter()
        .filter(|o| {
            o.opc == OpCode::CPUI_STORE
                && o.ins.get(2).and_then(|v| v.space.as_ref()).is_some_and(|s| s.get_index() == res.reg_idx)
        })
        .count()
        >= 2;
    let stored_top = if multi_store {
        emit.ops
            .iter()
            .filter(|o| o.opc == OpCode::CPUI_STORE)
            .filter_map(|o| o.ins.get(2))
            .filter(|v| v.space.as_ref().is_some_and(|s| s.get_index() == res.reg_idx))
            .map(|v| v.offset)
            .max()
    } else {
        None
    };
    // An instruction that stores two or more values: AArch64 `stp x1, x2,
    // [sp, #16]` copies each register into a temporary it stores.
    let stores_several = emit.ops.iter().filter(|o| o.opc == OpCode::CPUI_STORE).count() >= 2;
    let stack = first.filter(|_| stores_several).map(|f| stack_temps(emit, f.sp, res.reg_idx));
    let push = push_copies(emit, res.reg_idx);
    if let Some((sp, _)) = &push {
        if pushed.sp.is_some_and(|s| s != *sp) {
            pushed.flush(res);
        }
        pushed.sp = Some(*sp);
    }
    let mut derived: HashMap<u64, Option<i64>> = HashMap::new();
    let mut temps = Temps::default();
    let mut this_push = ByteSet::new();
    let mut moved = 0;
    let mut needs: Option<Vec<bool>> = None;
    for (k, op) in emit.ops.iter().enumerate() {
        let pushing = push.as_ref().is_some_and(|(_, ks)| ks.contains(&k));
        // Reads. `cur` holds no write an instruction that branches inside itself
        // may have skipped (see the writes below).
        let base = &cur;
        let value_erasing = is_value_erasing(op);
        let formal = value_erasing || compares_with_itself(op);
        for (i, v) in op.ins.iter().enumerate() {
            if skip_input(op.opc, i) {
                continue;
            }
            let Some(sp) = v.space.as_ref() else { continue };
            if sp.get_index() != res.reg_idx {
                continue;
            }
            let (idx, off, sz) = (res.reg_idx, v.offset, v.size as int4);
            if (off..off + v.size as u64).any(|b| !base.contains(&(idx, b))) {
                res.reads.push((idx, off, sz));
                if !value_erasing {
                    res.reads_live.push((idx, off, sz));
                }
                let stored = op.opc == OpCode::CPUI_STORE && i == 2;
                let paired = !pushing && stack.as_ref().is_some_and(|t| copied_to_stack(emit, k, t));
                if stored && multi_store {
                    let below = stored_top.is_some_and(|top| off + v.size as u64 <= top);
                    let into = if below { &mut res.stored_below_bytes } else { &mut res.stored_top_bytes };
                    into.extend((off..off + v.size as u64).filter(|b| !base.contains(&(idx, *b))).map(|b| (idx, b)));
                }
                let highest = stored_top.map_or(true, |top| off + v.size as u64 > top);
                if (stored && highest) || (!pushing && copied_to_store(emit, k)) {
                    let unwritten = (off..off + v.size as u64)
                        .filter(|b| !base.contains(&(idx, *b)) && !looped.contains(&(idx, *b)));
                    res.saved_read_bytes.extend(unwritten.map(|b| (idx, b)));
                }
                if !formal && !(stored && multi_store) {
                    let consumed = !stored && !pushing && !copied_to_store(emit, k);
                    let used = consumed && needs.get_or_insert_with(|| ops_that_need_values(emit))[k];
                    let into = if stored { &mut res.stored_read_bytes } else { &mut res.live_read_bytes };
                    for b in off..off + v.size as u64 {
                        if !base.contains(&(idx, b)) {
                            into.insert((idx, b));
                            if consumed {
                                res.consumed_read_bytes.insert((idx, b));
                                if used && !looped.contains(&(idx, b)) {
                                    res.used_read_bytes.insert((idx, b));
                                }
                            }
                            if paired {
                                res.paired_read_bytes.insert((idx, b));
                            }
                            if !stored {
                                let unpadded = if pushing { &mut this_push } else { &mut res.unpadded_read_bytes };
                                unpadded.insert((idx, b));
                            }
                        }
                    }
                }
            }
        }
        if pushed.sp.is_some() {
            pushed.track(op, res, &mut derived, &mut this_push, &mut moved);
        }
        if let Some(first) = first {
            stored.track(op, first, res.reg_idx, base, &mut temps);
        }
        if op.opc == OpCode::CPUI_STORE {
            res.unpadded_read_bytes.append(&mut this_push);
        }
        if matches!(op.opc, OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            let n = stack_args.get(&at.get_offset()).copied();
            pushed.at_call(res, moved, n);
        }
        match op.opc {
            // Control transfer into code this walk is not reading. A direct
            // CALL is recorded with its target, so the forwarding question can
            // be asked of that target in turn; the indirect forms name nothing
            // to ask, and are recorded as opaque.
            OpCode::CPUI_CALL => {
                match op.ins.first().and_then(|v| v.space.as_ref()) {
                    Some(sp) if sp.get_type() == spacetype::IPTR_PROCESSOR => {
                        let t = Address::new(Rc::clone(sp), op.ins[0].offset);
                        res.named_cuts.push((t.clone(), cur.clone()));
                        let pads_only = stack_args.get(&at.get_offset()) == Some(&0);
                        if first.is_some_and(|f| !pads_only && stored.passes_stack_argument(f)) {
                            res.stack_arg_cuts.push(res.named_cuts.len() - 1);
                        }
                        // Carried past the call ([`probe_through_calls`]): the
                        // path goes on after it with what the callee writes on
                        // every path; a target the walk was not told about ends it.
                        if let Some(through) = through {
                            match through.get(&(sp.get_index(), t.get_offset())) {
                                Some(Some(writes)) if !emit.internal_flow && targets.is_empty() => {
                                    let after = cur.union(writes);
                                    res.cuts.push(cur);
                                    return Some(vec![Frame {
                                        at: Address::new(Rc::clone(sp), at.get_offset().wrapping_add(len as u64)),
                                        written: after,
                                        looped: ByteSet::new(),
                                        pushed: Pushed::default(),
                                        stored: Stored::default(),
                                        flags: FlagPath::default(),
                                    }]);
                                }
                                // A call this walk cannot carry past, inside an
                                // instruction with flow of its own.
                                Some(Some(_)) => res.complete = false,
                                Some(None) => {}
                                None => res.unresolved.push(t),
                            }
                        }
                    }
                    _ => res.opaque_cuts.push(cur.clone()),
                }
                res.cuts.push(cur);
                res.lost |= !targets.is_empty();
                return Some(Vec::new());
            }
            // The mode switch an interworking call makes before it (Thumb's
            // `bl`/`blx` run `setISAMode`, which the cspec fixes up to
            // nothing): a user op with no output and no trap, followed by a
            // direct CALL in its own instruction, is passed for that CALL
            // when the CALL is handed a stack argument, the one call the
            // walk records beyond its target.
            OpCode::CPUI_CALLOTHER
                if op.out.is_none()
                    && !op.ins.first().is_some_and(|v| traps.contains(&(v.offset as uint4)))
                    && emit.ops[k + 1..].iter().any(|o| o.opc == OpCode::CPUI_CALL)
                    && first.is_some_and(|f| f.from_registers && stored.passes_stack_argument(f)) => {}
            // A user op that computes a value runs no other code: AArch64's
            // fixed-point `scvtf s1, s1, #8` is `CALLOTHER 0xcc` with an output.
            // Its operands were read above, its output is written below, and the
            // path goes on, where libtiff `TIFFCIELab16ToXYZ` stores through
            // the `x4` and `x6` it was handed. A user op with no output may do
            // anything (a barrier, a cache operation, a mode switch), and a
            // system call's kernel reads registers no operand names: both still
            // end the path.
            OpCode::CPUI_CALLOTHER
                if op.out.is_some()
                    && !res.stops_at_user_ops
                    && !op.ins.first().is_some_and(|v| traps.contains(&(v.offset as uint4))) =>
            {
                res.past_user_op = true;
            }
            OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_BRANCHIND => {
                pushed.flush(res);
                if op.opc == OpCode::CPUI_CALLOTHER
                    && op.ins.first().is_some_and(|v| traps.contains(&(v.offset as uint4)))
                {
                    res.trap_cuts.push(cur.clone());
                }
                let returns = op.opc == OpCode::CPUI_CALLOTHER
                    && !emit.internal_flow
                    && note_returning_user_op(res, &emit.ops[k + 1..]);
                res.jumps += usize::from(op.opc == OpCode::CPUI_BRANCHIND);
                if op.opc == OpCode::CPUI_BRANCHIND {
                    res.jump_cuts.push((res.opaque_cuts.len(), at.clone()));
                }
                res.opaque_cuts.push(cur.clone());
                res.cuts.push(cur);
                if returns {
                    return end_at_return(res, &targets, &before, skip);
                }
                res.lost |= !targets.is_empty();
                return Some(Vec::new());
            }
            // A RETURN is a path terminator like any other: the register has to
            // be written BEFORE it, or the body has shown nothing.  A callee
            // whose whole body is `ret` reads nothing, and treating that as
            // proof would delete the arguments of every stub and thunk.
            OpCode::CPUI_RETURN => {
                pushed.flush(res);
                res.cuts.push(cur);
                return end_at_return(res, &targets, &before, skip);
            }
            // The `<spaceid>` operand's offset IS the space-manager index. An
            // access to the register space through LOAD/STORE is an indexed
            // register file: the walk cannot say which register it names.
            OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                if op.ins.first().map(|v| v.offset as int4) == Some(res.reg_idx) {
                    pushed.flush(res);
                    res.opaque_cuts.push(cur.clone());
                    res.cuts.push(cur);
                    res.lost |= !targets.is_empty();
                    return Some(Vec::new());
                }
            }
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                match op.ins.first().and_then(|v| v.space.as_ref()) {
                    // p-code-relative: stays inside this instruction, and the
                    // whole instruction is being read anyway.
                    Some(sp) if sp.get_type() == spacetype::IPTR_CONSTANT => {}
                    Some(sp) => {
                        let target = Address::new(Rc::clone(sp), op.ins[0].offset);
                        // Each side of a conditional branch, a predicated
                        // instruction's included, knows the condition from here on.
                        let cond = op.ins.get(1).filter(|_| op.opc == OpCode::CPUI_CBRANCH && !emit.internal_flow);
                        let on = |value: bool| match cond {
                            Some(c) if !res.ignores_flags => flags.assume(&emit.ops[..k], c, value, res.reg_idx),
                            _ => Some(flags.clone()),
                        };
                        let (jump, fall) = (on(true), on(false));
                        let Some(jump) = jump else { continue };
                        taken.push(jump);
                        targets.push(target);
                        // The path that takes the branch has run only the ops
                        // before it: x86 `cmovnz %rsi,%rdi` is `CBRANCH
                        // inst_next` and then the write of `rdi`, so on the
                        // branch `rdi` still holds the caller's value.
                        before.push(cur.clone());
                        if op.opc == OpCode::CPUI_BRANCH {
                            ends_flow = true;
                        }
                        match fall {
                            Some(fall) => flags = fall,
                            None => {
                                ends_flow = true;
                                break;
                            }
                        }
                    }
                    None => {
                        pushed.flush(res);
                        res.opaque_cuts.push(cur.clone());
                        res.cuts.push(cur);
                        res.lost |= !targets.is_empty();
                        return Some(Vec::new());
                    }
                }
            }
            _ => {}
        }
        if let Some(o) = op.out.as_ref().filter(|o| o.space.as_ref().is_some_and(|s| s.get_index() == res.reg_idx)) {
            flags.wrote(o.offset, o.size as u64);
        }
        // Writes. In an instruction that branches inside itself, those one of
        // its branches may skip do not always run: Thumb's `mrs r1, IPSR` clears
        // `r1`, and then ors a value into it where the mode is privileged.
        // AArch64's `sdiv` writes its result past the end of the skip.
        if emit.internal_flow && matches!(op.opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH) {
            let end = skip_end(op, k, emit.ops.len());
            skipped_to = skipped_to.max(end);
            if !branches_back(op, k) {
                left_at = left_at.max(end);
            }
        } else if k < skipped_to && k >= left_at {
            for o in op.out.iter().filter(|o| slot(o).0 == res.reg_idx) {
                looped.extend((o.offset..o.offset + o.size as u64).map(|b| (res.reg_idx, b)));
            }
        }
        if k >= skipped_to {
            if let Some(o) = &op.out {
                if let Some(sp) = o.space.as_ref() {
                    if sp.get_index() == res.reg_idx {
                        let idx = res.reg_idx;
                        for b in o.offset..o.offset + o.size as u64 {
                            if cur.insert((idx, b)) && !targets.is_empty() {
                                res.cond_written.insert((idx, b));
                            }
                        }
                        if cur.len() > MAX_WRITTEN_BYTES {
                            res.complete = false;
                            return None;
                        }
                    }
                }
            }
        }
    }
    // A branch target starts from what was written when the branch was taken,
    // not from the writes after it in the same instruction (a raw Thumb IT
    // skip, x86 `cmov`, an ARM predicated instruction): those never ran there.
    let mut before = before.into_iter();
    let mut next: Vec<Frame> = targets
        .into_iter()
        .zip(taken)
        .map(|(t, flags)| Frame {
            at: t,
            written: before.next().unwrap_or_else(|| cur.clone()),
            looped: looped.clone(),
            pushed: pushed.clone(),
            stored: stored.clone(),
            flags,
        })
        .collect();
    if !ends_flow {
        next.push(Frame { at: at + len as i64, written: cur, looped, pushed, stored, flags });
    }
    Some(next)
}

/// The stack pointer a single-register push in `emit` stores through, with the
/// ops that copy the pushed register into the temporary it stores.
///
/// x86 spells `push %rdx` as `tmp = RDX; RSP = RSP - 8; *[RSP] = tmp`: a STORE
/// through a register the same instruction moves, of a temporary a COPY of
/// another register filled.
fn push_copies(emit: &EntryEmit, reg_idx: int4) -> Option<((u64, u32), Vec<usize>)> {
    let in_regs = |v: &VarnodeData| v.space.as_ref().is_some_and(|s| s.get_index() == reg_idx);
    let same = |a: &VarnodeData, b: &VarnodeData| {
        a.offset == b.offset
            && a.size == b.size
            && matches!((a.space.as_ref(), b.space.as_ref()), (Some(x), Some(y)) if x.get_index() == y.get_index())
    };
    let mut found: Option<((u64, u32), Vec<usize>)> = None;
    for (j, store) in emit.ops.iter().enumerate() {
        let [_, addr, value] = store.ins.as_slice() else { continue };
        if store.opc != OpCode::CPUI_STORE || !in_regs(addr) || in_regs(value) {
            continue;
        }
        let moved = emit.ops[..j].iter().any(|o| {
            matches!(o.opc, OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB)
                && o.out.as_ref().is_some_and(|out| same(out, addr))
                && o.ins.first().is_some_and(|i| same(i, addr))
        });
        let copy = emit.ops[..j].iter().rposition(|o| o.out.as_ref().is_some_and(|out| same(out, value)));
        let Some(k) = copy.filter(|_| moved) else { continue };
        let copied = &emit.ops[k];
        if copied.opc != OpCode::CPUI_COPY || !copied.ins.first().is_some_and(|i| in_regs(i) && !same(i, addr)) {
            continue;
        }
        if found.as_ref().is_some_and(|(sp, _)| *sp != (addr.offset, addr.size)) {
            return None;
        }
        found.get_or_insert_with(|| ((addr.offset, addr.size), Vec::new())).1.push(k);
    }
    found
}


/// The stack pointer `sp`, and every temporary an instruction computes as it
/// plus or minus a constant, each as `(space index, offset, size)`.
fn stack_temps(emit: &EntryEmit, sp: (u64, u32), reg_idx: int4) -> Vec<(int4, u64, u32)> {
    let unique = |v: &VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL);
    let constant = |v: &VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT);
    let mut temps: Vec<(int4, u64, u32)> = vec![(reg_idx, sp.0, sp.1)];
    for op in &emit.ops {
        let Some(out) = op.out.as_ref().filter(|o| unique(o)) else { continue };
        let from = |v: &VarnodeData| temps.contains(&slot(v));
        let derived = match (op.opc, op.ins.as_slice()) {
            (OpCode::CPUI_COPY, [a]) => from(a),
            (OpCode::CPUI_INT_ADD, [a, b]) => (from(a) && constant(b)) || (constant(a) && from(b)),
            (OpCode::CPUI_INT_SUB, [a, b]) => from(a) && constant(b),
            _ => false,
        };
        let key = slot(out);
        temps.retain(|t| *t != key);
        if derived {
            temps.push(key);
        }
    }
    temps
}

/// `v` as `(space index, offset, size)`.
fn slot(v: &VarnodeData) -> (int4, u64, u32) {
    (v.space.as_ref().map_or(-1, |s| s.get_index()), v.offset, v.size)
}

/// Is op `k` of the instruction a `COPY` into a temporary the instruction only
/// stores ([`copied_to_store`]), each time at an address it computes from the
/// stack pointer (`stack`, from [`stack_temps`])? AArch64 `stp x1, x2, [sp,
/// #0x178]` of gcc's variadic save is, and `stp w2, w3, [x0, #4]` filling a
/// record the callee was handed is not.
fn copied_to_stack(emit: &EntryEmit, k: usize, stack: &[(int4, u64, u32)]) -> bool {
    if !copied_to_store(emit, k) {
        return false;
    }
    let Some(out) = emit.ops[k].out.as_ref() else { return false };
    let same = |v: &VarnodeData| {
        v.offset == out.offset
            && v.size == out.size
            && matches!((v.space.as_ref(), out.space.as_ref()), (Some(x), Some(y)) if x.get_index() == y.get_index())
    };
    emit.ops[k + 1..]
        .iter()
        .filter(|o| o.opc == OpCode::CPUI_STORE && o.ins.get(2).is_some_and(&same))
        .all(|o| o.ins.get(1).is_some_and(|a| stack.contains(&slot(a))))
}

/// Is op `k` of the instruction a `COPY` into a temporary that the
/// instruction then only stores (`mov [rsp+0x28],rsi` lifts to `$U = COPY RSI;
/// STORE [..], $U`)? Such a read keeps the value and consumes nothing.
fn copied_to_store(emit: &EntryEmit, k: usize) -> bool {
    let op = &emit.ops[k];
    let Some(out) = op.out.as_ref().filter(|_| op.opc == OpCode::CPUI_COPY) else { return false };
    if !out.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL) {
        return false;
    }
    let same = |v: &VarnodeData| {
        v.offset == out.offset
            && v.size == out.size
            && matches!((v.space.as_ref(), out.space.as_ref()), (Some(x), Some(y)) if x.get_index() == y.get_index())
    };
    let mut stored = false;
    for later in &emit.ops[k + 1..] {
        for (i, v) in later.ins.iter().enumerate() {
            if same(v) {
                if later.opc != OpCode::CPUI_STORE || i != 2 {
                    return false;
                }
                stored = true;
            }
        }
        if later.out.as_ref().is_some_and(&same) {
            break;
        }
    }
    stored
}

/// Is input `i` of `opc` an address/annotation operand rather than a data read?
pub(crate) fn skip_input(opc: OpCode, i: usize) -> bool {
    match opc {
        // Slot 0 is the branch/call destination.
        OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
        | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => i == 0,
        // Slot 0 is the userop id; slot 0 of LOAD/STORE is the space id.
        OpCode::CPUI_CALLOTHER | OpCode::CPUI_LOAD | OpCode::CPUI_STORE => i == 0,
        _ => false,
    }
}

/// Take the callee-body entry-liveness probe for every direct call in `data`,
/// before the action pipeline reaches the trial-scoring seam that needs it.
///
/// Called from the driver for the same reason
/// [`crate::kuna_rustabi::seed_callee_return_writes`] is: the per-function
/// `ArchContext` the pipeline runs against carries the load image but no
/// translator, so the probe cannot be taken lazily at the seam. Results are
/// cached on the `Architecture`, so each distinct callee body is decoded once per
/// run.
pub fn seed_callee_entry_dead(
    arch: &mut crate::architecture::Architecture,
    data: &mut Funcdata,
) {
    if crate::kuna_armfloatargs::applies(arch) && !data.get_address().is_invalid() {
        let reg_idx =
            arch.manage().get_space_by_name("register").map(|s| s.get_index()).unwrap_or(-1);
        let own = data.get_address().clone();
        if let Some(d) = (reg_idx >= 0).then(|| probe_cached(arch, &own, reg_idx)).flatten() {
            data.kuna_set_own_entry_dead(d);
        }
    }
    // `argclobber` reads this probe only as a veto on a drop its recovered-
    // prototype clause already admitted, so with nothing parked it can never
    // consult it and the decode is pure cost.
    let clobber_veto = arch.arg_clobber && !arch.kuna_protoorder_types.is_empty();
    let pass_through = arch.pass_through && !arch.kuna_protoorder_types.is_empty();
    let reg_idx =
        arch.manage().get_space_by_name("register").map(|s| s.get_index()).unwrap_or(-1);
    if reg_idx < 0 {
        return;
    }
    let mut through_memo = ThroughMemo::new();
    let mut entries: Vec<Address> = Vec::new();
    // `passthrough` asks this walk of the function's OWN body too: a register it
    // writes before reading is not a parameter it can be carrying, which is what
    // says a claim across that slot would materialize one
    // ([`crate::p4_calls::kuna_passthrough`]'s `no_hole_before`).
    // `calleereadarg` asks it too, of a function with a call to extend: one
    // that reads its last argument register on entry may be variadic, and is
    // left alone.
    if (pass_through || data.num_calls() > 0) && !data.get_address().is_invalid() {
        entries.push(data.get_address().clone());
    }
    for i in 0..data.num_calls() {
        let e = data.get_call_specs(i).get_entry_address().clone();
        if e.is_invalid() {
            continue;
        }
        entries.push(e);
    }
    for e in entries {
        let Some(sp) = e.get_space() else { continue };
        let key = (sp.get_index(), e.get_offset());
        if let Some(d) = probe_cached(arch, &e, reg_idx) {
            data.kuna_set_callee_entry_dead(&e, d);
        }
        let stated = arch.kuna_protoorder_types.get(&key);
        if (pass_through && stated.is_some_and(|s| !s.inputs.is_empty())) || (arch.pass_through && stated.is_none()) {
            if let Some(t) = reads_through_calls(arch, &e, reg_idx, &mut through_memo) {
                data.kuna_set_callee_entry_through(&e, t);
            }
        }
        // `argclobber` also needs what this callee can FORWARD, which is a walk
        // over the bodies it calls in turn and so cannot be answered at the
        // seam either.
        if clobber_veto {
            if !arch.kuna_callee_forward_cache.contains_key(&key) {
                let fwd = resolve_forward_transfer(arch, &e, reg_idx);
                arch.kuna_callee_forward_cache.insert(key, Rc::new(fwd));
            }
            if let Some(f) = arch.kuna_callee_forward_cache.get(&key) {
                data.kuna_set_callee_forward(&e, Rc::clone(f));
            }
        }
    }
}

/// How deep the leftover-return-value test walks through value-preserving ops
/// before giving up. The chain between the two calls is short but not direct:
/// on the AArch64 witness it is `INDIRECT -> INDIRECT -> INT_ZEXT -> SUBPIECE ->
/// PIECE -> INDIRECT(creation)`, six links of register-width bookkeeping around
/// the call that produced the value.
const MAX_LEFTOVER_DEPTH: u32 = 12;

/// Is `vn` a value the caller never computed *for this call* — the leftover
/// output of an EARLIER call still sitting in the register?
///
/// True only when EVERY chain back from `vn` bottoms out at a call: a `CALL`/
/// `CALLIND` output, or the INDIRECT creation `guard_calls` plants for each
/// register a call may clobber. Value-preserving and width-adjusting links
/// (`COPY`, `SUBPIECE`, `PIECE`, `INT_ZEXT`, `INT_SEXT`, a non-creation
/// `INDIRECT` standing for "survived across a call") are followed through, and
/// a `PIECE` or `MULTIEQUAL` has to have all of its inputs qualify. Anything
/// else — a constant, a `LOAD`, arithmetic, or a Varnode that is a function
/// input — answers `false`, because the caller put it there on purpose.
pub(crate) fn is_leftover_call_result(data: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    if depth >= MAX_LEFTOVER_DEPTH {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else { return false };
    if !v.is_written() {
        return false;
    }
    let Some(def) = v.get_def() else { return false };
    let Some(op) = data.obank().get(def) else { return false };
    let all_inputs = |n: int4| -> bool {
        (0..n).all(|i| match data.obank().get(def).and_then(|o| o.get_in(i)) {
            Some(x) => is_leftover_call_result(data, x, depth + 1),
            None => false,
        })
    };
    match op.code() {
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => true,
        OpCode::CPUI_INDIRECT if op.is_indirect_creation() => true,
        OpCode::CPUI_COPY
        | OpCode::CPUI_SUBPIECE
        | OpCode::CPUI_INT_ZEXT
        | OpCode::CPUI_INT_SEXT
        | OpCode::CPUI_INDIRECT => match op.get_in(0) {
            Some(next) => is_leftover_call_result(data, next, depth + 1),
            None => false,
        },
        OpCode::CPUI_PIECE => all_inputs(2),
        OpCode::CPUI_MULTIEQUAL => all_inputs(op.num_input()),
        _ => false,
    }
}

/// Does the callee's own body prove this register trial is not an argument?
///
/// The `checkInputTrialUse` register arm asks this before scoring a trial. Two
/// independent things have to hold, and the pass is only as safe as their
/// conjunction:
///
/// 1. the value in the register is an earlier call's leftover result, not
///    something the caller placed there ([`is_leftover_call_result`]); and
/// 2. the callee overwrites that register on every path from its entry, before
///    ever reading it ([`CalleeEntryDead::proves_dead`]; for a VFP register
///    with `armfloatargs` on, by instructions that always run).
///
/// Answers `false` for a non-register trial, for an
/// indirect call, and for every callee the probe could not fully cover.
pub fn trial_is_dead_in_callee(
    data: &Funcdata,
    call_idx: int4,
    slot: int4,
    trial_addr: &Address,
    trial_size: int4,
) -> bool {
    let entry = data.get_call_specs(call_idx).get_entry_address();
    if entry.is_invalid() {
        return false;
    }
    // A register the callee's own recovered list names is a slot of it, and a
    // call binds its arguments by slot: leaving this one out refuses every
    // argument behind it. libtiff arm64 `_TIFFfreeExt(tif, p)` never reads
    // `tif`, and gcc passes the NULL its caller means there in the `x0` a
    // failed `_TIFFreallocExt` left it in. The registers a variadic save area
    // only spills are no slots.
    if data.kuna_protoorder_types(entry).is_some_and(|s| {
        let saves = crate::p4_calls::kuna_passthrough::spills_registers(data.get_call_specs(call_idx).proto(), s);
        s.inputs.iter().any(|(a, n, _)| {
            a.get_space().zip(trial_addr.get_space()).is_some_and(|(x, y)| x.get_index() == y.get_index())
                && a.get_offset() < trial_addr.get_offset().wrapping_add(trial_size as u64)
                && trial_addr.get_offset() < a.get_offset().wrapping_add(*n as u64)
                && !(saves && s.spilled.contains(a))
        })
    }) {
        return false;
    }
    let call = data.get_call_specs(call_idx);
    // A body that ran into bytes that do not decode proves nothing.
    let dead = match data.kuna_callee_entry_dead(entry).filter(|d| d.answers()) {
        Some(d) if crate::kuna_armfloatargs::vfp_slot(data, call, trial_addr, trial_size) => {
            d.proves_dead_firmly(trial_addr, trial_size)
        }
        Some(d) => d.proves_dead(trial_addr, trial_size),
        None => false,
    };
    if !dead {
        return false;
    }
    // Nor is one in front of a register of its file the callee reads: no trial
    // behind an unused one is an argument. mujs's `jsV_numbertostring(J, buf, f)`
    // never reads `J`, and its calls lost `buf`.
    if data.kuna_callee_entry_dead(entry).is_some_and(|d| {
        crate::p4_calls::kuna_passthrough::registers_behind(call.proto(), trial_addr, trial_size)
            .iter()
            .any(|(a, n)| d.reads_low_byte(a, *n, true, true))
    }) {
        return false;
    }
    let op = data.get_call_specs(call_idx).get_op();
    match data.obank().get(op).and_then(|o| o.get_in(slot)) {
        Some(vn) => is_leftover_call_result(data, vn, 0),
        None => false,
    }
}

#[cfg(test)]
#[path = "kuna_calleedeadarg/tests.rs"]
mod tests;
