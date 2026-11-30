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

The boundary fixtures include an output-only declaration, a call through a
locally defined PLT symbol, untouched and snapshotted stack arguments, and
an AArch64 trap on the path that cannot return.

Rebuild with Clang 21.1.8 and GNU ld 2.47.20260726 (GNU ld 2.46 reproduces the
x86-64 and i386 objects byte for byte). Set `CC` and `LD` to
those tools and `TMPDIR` to a writable scratch directory. Run these commands
in the fixture directory.

```sh
set -eu
: "${CC:?}" "${LD:?}" "${TMPDIR:?}"
build() {
    triple=$1 emulation=$2 source=$3 output=$4 pic=$5
    shift 5
    compile() {
        "$CC" --target="$triple" -O2 -ffreestanding -fno-ident "$@"
    }
    link() {
        "$LD" -m "$emulation" --build-id=none --hash-style=both -z max-page-size=4096 "$@"
    }
    compile -fPIC -c provider.c -o "$TMPDIR/provider.o"
    link -shared -soname libc.so.6 -o "$TMPDIR/libc.so.6" "$TMPDIR/provider.o"
    compile "$pic" -c "$source.c" -o "$TMPDIR/$source.o"
    set -- "$@" "$TMPDIR/$source.o"
    if [ "$output" = wrappers.so ]; then
        compile -fPIC -fno-plt -c got.c -o "$TMPDIR/got.o"
        set -- "$@" "$TMPDIR/got.o"
    fi
    link -o "$output" "$@" "$TMPDIR/libc.so.6"
}
build x86_64-linux-gnu elf_x86_64 wrappers wrappers.so -fPIC -shared
build i386-linux-gnu elf_i386 wrappers i386-wrappers.so -fPIC -shared
build mips-linux-gnu elf32btsmip wrappers mips-wrappers.so -fPIC -shared
build x86_64-linux-gnu elf_x86_64 boundaries boundaries.so -fPIC -shared
build i386-linux-gnu elf_i386 boundaries i386-boundaries.elf -fno-pic -E -e untouched -I /lib/ld-linux.so.2
build aarch64-linux-gnu aarch64linux boundaries aarch64-boundaries.so -fPIC -shared
build powerpc-linux-gnu elf32ppclinux boundaries ppc32-boundaries.elf -fno-pic -E -e untouched --secure-plt -I /lib/ld.so.1
sha256sum *.so *.elf
```

SHA-256 digests

```text
9e4de87132795c82d6c71de6723067a738cf4ad2bed1daf3c22fdd32b1fabe07  aarch64-boundaries.so
018a368fd1bd7ac311ce7caa994f62fa3243f4f02f30eff8191fc4fcda811ec5  boundaries.so
b239f3dc576da6d47147998b009f808d141a78289ebad28c3f710384bc6db4cc  i386-wrappers.so
f749c8ba6e4775d6bba5481e85ddac4c6f4823a51c6750c09328450d6df40970  mips-wrappers.so
e0344009b650147fb4f5fb0a0fcdca1d34111bdedf7865956885de60fc19df72  wrappers.so
6622e347473ca0bb913aceda5ac7b32b9f937e2a9dbe39f9325ff5158a514560  i386-boundaries.elf
2b0aafdd3dfe00601f3dffe417d310e1f2ae3b19032610d797d226e0a28b196b  ppc32-boundaries.elf
```
