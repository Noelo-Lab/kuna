# ELF function-slot binding controls

In the protected image, the relative and absolute calls encode the same link-time
address. Loading this shared object at another base moves only the relative call
and its GOT slot. The call to the default-visible definition of `exported`
can bind to another implementation. The writable image replaces the loader's
initial `exit` pointer with a returning callback. The i386 pair reaches its
`exit` and `environ` slots from the GOT base register, as i386 PIC code does.

GNU binutils 2.46 reproduces all four images from this directory. Set `TMPDIR` to
a scratch directory before running the commands.

```sh
as --64 -o "${TMPDIR:?}/binding.o" binding.s
ld -shared -Ttext-segment=0x400000 -z relro -o binding_x86_64.so "$TMPDIR/binding.o"
ld -shared -z norelro -o writable_x86_64.so "$TMPDIR/binding.o"
as --32 -o "$TMPDIR/binding_i386.o" binding_i386.s
ld -m elf_i386 -shared -z relro -o binding_i386.so "$TMPDIR/binding_i386.o"
ld -m elf_i386 -shared -z norelro -o writable_i386.so "$TMPDIR/binding_i386.o"
readelf -Wr binding_x86_64.so
```
