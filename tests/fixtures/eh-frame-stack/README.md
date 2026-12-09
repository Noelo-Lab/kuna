# Labels inside functions whose `.eh_frame` states the stack

Each function has an FDE. `.Lpush` (x86-64) pushes the stack arguments of an
eight-argument call at the body's stack, and `.Lframe` (i386) opens a second
frame one push and a pad below the entry, so the stack pointer there is a
multiple of 16. `.Lsave` in each `shrink` saves registers after a
shrink-wrapped early exit, where the stack is still the one the call left.
`tail` (x86-64) is entered only by `jumper`'s jump. The `-stripped` copies
have no symbol table, so nothing sizes the functions around the labels.

`ehfall64` holds labels where the table states no stack-pointer offset the
rule may read, so the rule without it applies: `.Lstart` in the image entry's
FDE, which the kernel enters without a call, `.Ldeep` after five nested
`remember_state` (gimli evaluates four), and `.Lfp`, where the frame address
is `rbp+16`. gdb puts each buffer at entry - 0x28.

GNU as and ld 2.38 built them:

```sh
set -eu
as --64 -o ehstack64.o ehstack64.s
ld --build-id=none -z noseparate-code -o ehstack64 ehstack64.o
as --32 -o ehstack32.o ehstack32.s
ld -m elf_i386 --build-id=none -z noseparate-code -o ehstack32 ehstack32.o
as --64 -o ehfall64.o ehfall64.s
ld --build-id=none -z noseparate-code -o ehfall64 ehfall64.o
for f in ehstack64 ehstack32 ehfall64; do objcopy --strip-all "$f" "$f-stripped"; done
rm ehstack64.o ehstack32.o ehfall64.o ehfall64
```
