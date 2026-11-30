# Declared call results

The x86-64 ELF shared object contains optimized wrappers compiled without
debug information. `provider.c` supplies the imported symbols at link time.
The unused result in `discard` compiles to the same jump as `length`.
The stage test supplies the former's caller-side declaration. The same call
appears in a private callback. `regular` is a weak, protected export.

The i386 fixture passes its arguments on the stack. `replaced` writes a
literal pointer into its incoming slot before copying it to the call. The MIPS
O32 epilogue includes a compiler-spec mode switch that copies the return
register onto itself.

Rebuild with Clang 21.1.8 and GNU ld 2.47.20260726. Set `CC` and `LD` to
those tools and `TMPDIR` to a writable scratch directory. Run these commands
in the fixture directory.

```sh
set -eu
: "${CC:?}" "${LD:?}" "${TMPDIR:?}"
build() {
    triple=$1 emulation=$2 output=$3
    "$CC" --target="$triple" -O2 -ffreestanding -fPIC -fno-ident \
        -c provider.c -o "$TMPDIR/provider.o"
    "$LD" -m "$emulation" --build-id=none -z max-page-size=4096 -shared \
        -soname libc.so.6 -o "$TMPDIR/libc.so.6" "$TMPDIR/provider.o"
    "$CC" --target="$triple" -O2 -ffreestanding -fPIC -fno-ident \
        -c wrappers.c -o "$TMPDIR/wrappers.o"
    set -- "$TMPDIR/wrappers.o"
    if [ "$emulation" = elf_x86_64 ]; then
        "$CC" --target="$triple" -O2 -ffreestanding -fPIC -fno-ident -fno-plt \
            -c got.c -o "$TMPDIR/got.o"
        set -- "$@" "$TMPDIR/got.o"
    fi
    "$LD" -m "$emulation" --build-id=none -z max-page-size=4096 -shared \
        -o "$output" "$@" "$TMPDIR/libc.so.6"
}
build x86_64-linux-gnu elf_x86_64 wrappers.so
build i386-linux-gnu elf_i386 i386-wrappers.so
build mips-linux-gnu elf32btsmip mips-wrappers.so
sha256sum wrappers.so i386-wrappers.so mips-wrappers.so
```

SHA-256 digests

```text
e0344009b650147fb4f5fb0a0fcdca1d34111bdedf7865956885de60fc19df72  wrappers.so
b239f3dc576da6d47147998b009f808d141a78289ebad28c3f710384bc6db4cc  i386-wrappers.so
f749c8ba6e4775d6bba5481e85ddac4c6f4823a51c6750c09328450d6df40970  mips-wrappers.so
```
