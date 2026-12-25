//! Unit tests for the callee-read argument rule: its decision over a callee
//! entry summary ([`reads_as_argument`]) and the list extension it plans
//! ([`extension`]).  The end-to-end behaviour is `tests/stages/kuna-calleereadarg.xml`,
//! `tests/stages/kuna-calleereadarg-arm.xml` and `tests/stages/kuna-pushpadread.xml`.

use super::*;

use kuna_base::space::{spacetype, AddrSpace};
use std::rc::Rc;

const REG: int4 = 3;

fn reg_space() -> Rc<AddrSpace> {
    Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, REG, 0, 0, 0))
}

fn loc(sp: &Rc<AddrSpace>, off: u64) -> (Address, int4) {
    (Address::new(Rc::clone(sp), off), 8)
}

/// A complete walk with one RETURN terminator that read `reads` first.
fn body(reads: &[u64], complete: bool) -> CalleeEntryDead {
    CalleeEntryDead::from_parts(
        REG,
        reads.iter().map(|r| (REG, *r, 8)).collect(),
        vec![Vec::new()],
        complete,
    )
}

/// `getk(int a) { return g * a; }`: the callee reads the first argument
/// register and nothing else, so the caller's value there is its argument.
#[test]
fn a_register_the_callee_reads_is_an_argument() {
    let reg = reg_space();
    let live = body(&[0x38], true);
    let (a, s) = loc(&reg, 0x38);
    assert!(reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// `g(void)`: nothing read, nothing reinstated.
#[test]
fn a_register_the_callee_never_reads_is_not() {
    let reg = reg_space();
    let live = body(&[], true);
    let (a, s) = loc(&reg, 0x38);
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// A variadic register-save prologue reads every argument register through the
/// last one; a register it saves is not evidence of an argument.
#[test]
fn a_callee_that_reads_the_last_register_of_the_class_declines() {
    let reg = reg_space();
    let live = body(&[0x30, 0x10, 0x8, 0x80, 0x88], true);
    let (a, s) = loc(&reg, 0x30);
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// zlib `inflate_table(type, lens, codes, table, bits, work)` keeps `work` with
/// `mov %r9,%r13`, and its own list states `r9`: that is its sixth parameter, also
/// where the walk stops before the end of the body.
#[test]
fn a_callee_that_states_and_uses_the_last_register_takes_it() {
    let reg = reg_space();
    let last = loc(&reg, 0x88);
    let stated = [loc(&reg, 0x80), loc(&reg, 0x88)];
    assert!(takes_last(&body(&[0x80, 0x88], true), &stated, &last));
    assert!(takes_last(&body(&[0x80, 0x88], true).abandoned(), &stated, &last));
}

/// clang -O2 for ARM, `int a1(int fd, const char *s, int fl, ...)` reading one
/// `va_arg`: `str r3, [sp, #12]` saves the register and `and r3, r3, ...` computes with
/// it. Its recovered list states `r3`, which a call need not pass.
#[test]
fn a_callee_that_saves_and_uses_the_last_register_does_not_take_it() {
    let reg = reg_space();
    let last = loc(&reg, 0x88);
    let stated = [loc(&reg, 0x80), loc(&reg, 0x88)];
    let walk = body(&[0x80, 0x88], true).with_saved_byte(0x88);
    assert!(!takes_last(&walk, &stated, &last));
    assert!(!takes_last(&walk.abandoned(), &stated, &last));
}

/// PowerPC `subfe r10,r10,r10` writes a mask from the carry alone, and glibc's
/// AArch64 `syscall` moves `x7` for the kernel: both walks use the last register, and
/// neither callee's list states it.
#[test]
fn a_callee_whose_list_lacks_the_last_register_does_not_take_it() {
    let reg = reg_space();
    assert!(!takes_last(&body(&[0x80, 0x88], true), &[loc(&reg, 0x80)], &loc(&reg, 0x88)));
}

/// mujs `js_error` on Windows x64 stores `r9` in its home slot and ends in a call that
/// does not return, so its walk is abandoned; a function that also computes with the
/// register has it as a named parameter.
#[test]
fn an_abandoned_walk_still_shows_a_save_of_the_last_register() {
    let last = loc(&reg_space(), 0x88);
    let save = body(&[0x80], true).with_saved_byte(0x88).abandoned();
    assert!(!may_save_varargs(&save, &last));
    assert!(only_saves_last(&save, &last));
    let named = body(&[0x80, 0x88], true).with_saved_byte(0x88).abandoned();
    assert!(!only_saves_last(&named, &last));
}

/// A walk that did not cover the body proves no read.
#[test]
fn an_incomplete_walk_declines() {
    let reg = reg_space();
    let live = body(&[0x38], false);
    let (a, s) = loc(&reg, 0x38);
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// No register entry of the trial's class in the model: no bound, no claim.
#[test]
fn no_class_bound_declines() {
    let reg = reg_space();
    let live = body(&[0x38], true);
    let (a, s) = loc(&reg, 0x38);
    assert!(!reads_as_argument(&live, &a, s, None, true));
}

/// A distinct arena handle; the extension only carries these.
fn vid(n: u64) -> VarnodeId {
    slotmap::KeyData::from_ffi((1u64 << 32) | n).into()
}

/// Model entry `i` of a class, with a trial whose value the caller wrote.
fn slot(reg: &Rc<AddrSpace>, i: int4, reads: bool) -> Option<Slot> {
    Some(Slot { index: i, addr: loc(reg, 0x8 * i as u64).0, size: 8, width: 8, vn: Some(vid(i as u64)), reads })
}

/// Model entry `i` with a trial that holds nothing the caller wrote.
fn empty(reg: &Rc<AddrSpace>, i: int4) -> Option<Slot> {
    Some(Slot { index: i, addr: loc(reg, 0x8 * i as u64).0, size: 8, width: 8, vn: None, reads: false })
}

fn picked(row: &[Option<Slot>], used: &[int4]) -> Vec<int4> {
    let used: HashSet<int4> = used.iter().copied().collect();
    extension(row, &used, MAX_HOLES).iter().map(|s| s.index).collect()
}

/// `ext(x)` after an empty list: the first register the callee reads.
#[test]
fn an_empty_list_gains_the_register_the_callee_reads() {
    let reg = reg_space();
    let row = vec![slot(&reg, 0, true), slot(&reg, 1, false), None];
    assert_eq!(picked(&row, &[]), vec![0]);
}

/// The list grows only up to the last register the callee reads, never into a
/// later value the caller merely holds.
#[test]
fn the_extension_stops_at_the_last_register_read() {
    let reg = reg_space();
    let row = vec![slot(&reg, 0, false), slot(&reg, 1, true), slot(&reg, 2, true), slot(&reg, 3, false)];
    assert_eq!(picked(&row, &[]), vec![0, 1, 2]);
    assert_eq!(picked(&row, &[0]), vec![1, 2]);
}

/// A partial list gains the next argument, as the `calleearitylive` witness
/// would have it.
#[test]
fn a_partial_list_gains_the_next_register() {
    let reg = reg_space();
    let row = vec![slot(&reg, 0, false), slot(&reg, 1, false), slot(&reg, 2, false), slot(&reg, 3, true)];
    assert_eq!(picked(&row, &[0, 1, 2]), vec![3]);
}

/// Nothing the callee reads past the list: nothing added.
#[test]
fn no_read_register_adds_nothing() {
    let reg = reg_space();
    let row = vec![slot(&reg, 0, false), slot(&reg, 1, false)];
    assert!(picked(&row, &[0]).is_empty());
}

/// A register with no trial, or a trial with no value, ends the run.
#[test]
fn a_hole_with_no_value_ends_the_run() {
    let reg = reg_space();
    let row = vec![None, slot(&reg, 1, true)];
    assert!(picked(&row, &[]).is_empty());
    let row = vec![slot(&reg, 0, false), empty(&reg, 1), slot(&reg, 2, true)];
    assert!(picked(&row, &[]).is_empty());
}

/// Three entries in a row the callee does not read are upstream's end of a
/// list; a read register past them is not reached.
#[test]
fn more_than_two_holes_end_the_run() {
    let reg = reg_space();
    let row =
        vec![slot(&reg, 0, false), slot(&reg, 1, false), slot(&reg, 2, false), slot(&reg, 3, true)];
    assert!(picked(&row, &[]).is_empty());
    assert_eq!(picked(&row, &[0]), vec![1, 2, 3]);
}

/// A list that is not a leading run of the class is left alone.
#[test]
fn a_list_with_a_gap_is_left_alone() {
    let reg = reg_space();
    let row = vec![slot(&reg, 0, true), slot(&reg, 1, false), slot(&reg, 2, true)];
    assert!(picked(&row, &[1]).is_empty());
}

/// clang -Os `reallymarkobject`: `mov 0x8(%rbx),%cl; lea -0x4(%rcx),%edx`
/// reads the unwritten upper bytes of rcx, but its low byte was written first,
/// so rcx carries no argument.
#[test]
fn a_wide_read_past_a_low_byte_write_is_not_an_argument() {
    let reg = reg_space();
    let live = body(&[0x8], true).with_written_byte(0x8);
    let (a, s) = loc(&reg, 0x8);
    assert!(live.proves_input(&a, s));
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// A body the walk could not decode all of (an ARM function decoded as Thumb
/// breaks into bad instruction data) proves no read.
#[test]
fn a_walk_that_met_bad_instruction_data_declines() {
    let reg = reg_space();
    let live = body(&[0x38], true).with_undecodable();
    let (a, s) = loc(&reg, 0x38);
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// gcc AArch64 bounds a variadic callee's register save to the `va_arg` it can
/// reach (`str x2, [sp, #24]`): a register only stored is evidence only where
/// callers mark their variadic calls.
#[test]
fn a_register_only_stored_counts_only_where_variadic_calls_are_marked() {
    let reg = reg_space();
    let live = body(&[0x38], true).with_stored_byte(0x38);
    let (a, s) = loc(&reg, 0x38);
    assert!(reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), false));
}

/// gcc pads an odd number of stack arguments with a push of a register it never
/// set (`push %rdx` before three pushes for `__snprintf_chk`), and the stack
/// pointer moves back past that slot after the call with nothing reading it:
/// that push is no read of the register.
#[test]
fn a_register_only_pushed_for_the_next_call_does_not_count() {
    let reg = reg_space();
    let live = body(&[0x10], true).with_padded_byte(0x10);
    let (a, s) = loc(&reg, 0x10);
    assert!(!reads_as_argument(&live, &a, s, Some(&loc(&reg, 0x88)), true));
    let read = body(&[0x10], true);
    assert!(reads_as_argument(&read, &a, s, Some(&loc(&reg, 0x88)), true));
}

/// `cliPrintf(const char *, ...)` saves its argument registers in a push of
/// their own (`push {r0, r1, r2, r3}`), the last one highest: its entry may be
/// a variadic save. gcc's `push {r3, lr}` stores the last argument register
/// beneath `lr` to keep the stack 8-byte aligned, which no save does, and a
/// body that reads the register some other way takes it as a parameter.
#[test]
fn a_last_register_pushed_beneath_another_is_no_variadic_save() {
    let reg = reg_space();
    let last = loc(&reg, 0x88);
    let save = body(&[0x80, 0x88], true).with_stored_byte(0x88);
    assert!(may_save_varargs(&save, &last));
    let multi = body(&[0x80, 0x88], true).with_written_byte(0x88);
    assert!(may_save_varargs(&multi, &last));
    let pad = body(&[0x88], true).with_stored_below_byte(0x88);
    assert!(!may_save_varargs(&pad, &last));
    let named = body(&[0x88], true);
    assert!(!may_save_varargs(&named, &last));
}

/// The callee's entry by the same test: nuttx `env_removevar(env, index)`
/// opens with gcc's `push {r3, r4, r5, lr}` pad and reads `r1` as an index, so
/// `r1` is its argument. A `push {r2, r3}` of its own stores the last register
/// highest, the save `va_arg` reads, and still declines.
#[test]
fn a_callee_that_pushes_the_last_register_beneath_another_still_takes_what_it_reads() {
    let reg = reg_space();
    let last = loc(&reg, 0x88);
    let (a, s) = loc(&reg, 0x10);
    let pad = body(&[0x10, 0x88], true).with_stored_below_byte(0x88);
    assert!(!reads_last(&pad, &last));
    assert!(reads_as_argument(&pad, &a, s, Some(&last), false));
    let save = body(&[0x10, 0x88], true).with_stored_top_byte(0x88);
    assert!(reads_last(&save, &last));
    assert!(!reads_as_argument(&save, &a, s, Some(&last), false));
    let oz = body(&[0x10, 0x80, 0x88], true).with_stored_below_byte(0x80).with_stored_below_byte(0x88);
    assert!(reads_last(&oz, &last));
}

/// clang -Oz reserves stack by pushing dead registers (`sub sp, #12; push {r3,
/// r4, lr}`) and then saves `r1`-`r3` with `stm r0!, {r1, r2, r3}`, or the
/// last one alone with `str r3, [sp, #20]`: the pad beside a save is still a
/// possible variadic save.
#[test]
fn a_pad_beside_a_save_of_the_last_register_may_still_be_a_variadic_save() {
    let reg = reg_space();
    let last = loc(&reg, 0x88);
    let stm = body(&[0x80, 0x88], true).with_stored_below_byte(0x88).with_stored_top_byte(0x88);
    assert!(may_save_varargs(&stm, &last));
    let str_ = body(&[0x88], true).with_stored_byte(0x88).with_stored_below_byte(0x88);
    assert!(may_save_varargs(&str_, &last));
}
