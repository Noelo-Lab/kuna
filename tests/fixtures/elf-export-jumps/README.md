# x86-64 export and PLT names

Clang 21.1.8 compiles `release` into a jump through the GOT slot for `free`.
The mixed image adds a PLT caller and a linker stub for the same slot. A
thread-local address places the TLS descriptor resolver immediately before
that stub, with a linker alignment gap between them. The
eight-byte immediate in `literal` contains the bytes of a padded PLT jump
to the slot for `strlen`. Objdump decodes that immediate as part of a move.
GNU ld 2.47.20260726 linked the images and llvm-objcopy 21.1.8 removed
the section table from the mixed image.

Run in a copy of this directory with the three tools on PATH.

```sh
set -eu
out=.
: "${CC:=clang}" "${LD:=ld}" "${OBJCOPY:=llvm-objcopy}"
"$CC" --target=x86_64-linux-gnu -O2 -fPIC -fno-plt -ffreestanding -fno-ident -c calls.c -o "$out/calls.o"
for variant in plain mixed; do
    flags=
    set --
    if test "$variant" = mixed; then
        flags=-DWITH_PLT
        set -- -T layout.ld
    fi
    "$CC" --target=x86_64-linux-gnu $flags -c entries.S -o "$out/$variant.o"
    "$LD" -m elf_x86_64 -shared -s --hash-style=both --build-id=none -z max-page-size=0x1000 "$@" -o "$out/$variant.so" "$out/calls.o" "$out/$variant.o"
done
"$OBJCOPY" --strip-sections "$out/mixed.so" "$out/mixed-noshdr.so"
```

| File | SHA-256 |
| --- | --- |
| `plain.so` | `3c5eb5f9797c14f563929eb953ef1366690dcf0917c0c2848f2507698e89fb52` |
| `mixed-noshdr.so` | `92045df5d96ec2f243884eab528d7385160f3a19fbf026a2de4d659cd54c81d0` |

| Build tool | SHA-256 of executable |
| --- | --- |
| Clang 21.1.8 | `412bbe8c60571a1eb06f48fde89635033621caeb01a9b4ee76d46711bae8e932` |
| GNU ld 2.47.20260726 | `2865846ece2642439cfae404ef930bfc5494c4babd2347757878b8f0f8f761cf` |
| llvm-objcopy 21.1.8 | `0de5f7adbb648ed88aa04f2d91bd05c08306b99a27741540cc0473cbac0a0b40` |
