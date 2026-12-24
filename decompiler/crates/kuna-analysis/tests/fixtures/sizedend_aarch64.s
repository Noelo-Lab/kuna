// Fixture for `sizedend` (listing/kuna_sizedend.rs): code after a sized
// function symbol that the Listing walk reaches only by falling through a call.
// Each exported function below is sized; the code after it has no symbol.
//
//   ends_in_call  ends in `bl fail`; `hidden` follows and only `install`
//                 takes its address (as JNI_OnLoad stores a RegisterNatives
//                 pointer)                                   -> entry at hidden
//   padded        the same, with two `nop`s of padding before `hidden2`
//                                                             -> entry at hidden2
//   short_size    states 8 bytes and ends in `bl fail`, but its `cbz` lands
//                 inside the code after the stated end: that code is its
//                 own                                         -> no entry
//   runs_back     the code after it branches back into it: its out-of-line
//                 block                                       -> no entry
//   falls_in      its last instruction is an `add` that runs on past its
//                 stated end                                  -> no entry
//
// `fail` calls the import `abort` through a register, so nothing proves it
// no-return and the walk follows the fall-through of every `bl fail`.
//
// Built with the Android NDK r29 clang 21.0.0 and its ld.lld:
//   clang --target=aarch64-linux-gnu -c sizedend_aarch64.s -o s.o
//   ld.lld -shared --strip-all -z max-page-size=0x1000 --build-id=none s.o -o sizedend_aarch64.so

        .text
        .p2align 2

        .globl  fail
        .type   fail, %function
fail:
        adrp    x16, :got:abort
        ldr     x16, [x16, :got_lo12:abort]
        br      x16
        .size   fail, .-fail

        .globl  ends_in_call
        .type   ends_in_call, %function
ends_in_call:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        cbz     x0, 1f
        add     w0, w0, #1
        ldp     x29, x30, [sp], #16
        ret
1:      bl      fail
        .size   ends_in_call, .-ends_in_call

.Lhidden:
        sub     sp, sp, #32
        stp     x29, x30, [sp, #16]
        add     x29, sp, #16
        mov     w8, wzr
2:      add     w8, w8, w0
        subs    w0, w0, #1
        b.ne    2b
        mov     w0, w8
        ldp     x29, x30, [sp, #16]
        add     sp, sp, #32
        ret

        .globl  padded
        .type   padded, %function
padded:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        cbnz    x0, 3f
        ldp     x29, x30, [sp], #16
        ret
3:      bl      fail
        .size   padded, .-padded
        nop
        nop

.Lhidden2:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        lsl     w0, w0, #2
        ldp     x29, x30, [sp], #16
        ret

        .globl  short_size
        .type   short_size, %function
short_size:
        cbz     w0, 4f
        bl      fail
        .size   short_size, 8
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        mov     w0, #9
        ldp     x29, x30, [sp], #16
4:      mov     w0, #7
        ret

        .globl  runs_back
        .type   runs_back, %function
runs_back:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        cbz     x0, 6f
5:      ldp     x29, x30, [sp], #16
        ret
6:      bl      fail
        .size   runs_back, .-runs_back
        mov     w0, #3
        b       5b

        .globl  falls_in
        .type   falls_in, %function
falls_in:
        stp     x29, x30, [sp, #-16]!
        mov     x29, sp
        add     w0, w0, #5
        .size   falls_in, .-falls_in
        add     w0, w0, #6
        ldp     x29, x30, [sp], #16
        ret

        .globl  install
        .type   install, %function
install:
        adrp    x8, .Lhidden
        add     x8, x8, :lo12:.Lhidden
        str     x8, [x0]
        adrp    x8, .Lhidden2
        add     x8, x8, :lo12:.Lhidden2
        str     x8, [x0, #8]
        ret
        .size   install, .-install
