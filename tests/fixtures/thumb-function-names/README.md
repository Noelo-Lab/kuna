# Mangled Thumb function names

`names-thumb` is a linked Thumb ELF with DWARF whose three functions have odd
symbol values: `start` calls `basic::tick`, whose symbol-table name is the
mangled `_ZN5basic4tickEi`, and `basic::helper` in an anonymous namespace,
`_ZN5basic12_GLOBAL__N_16helperEi`. DWARF names the latter `basic::helper`.

clang 23.1.4 (Fedora 23.1.4-1.fc45) and GNU ld 2.45 (Fedora 2.45-5.fc45) built it.
SHA-256: `40267d4082ee300ca9815f0ca8f665fa0a10ebef12e018ba998fd70152c61873`.

```sh
set -eu
clang --target=thumbv7m-none-eabi -mthumb -O1 -g -ffreestanding -fno-exceptions -fno-ident -c names.cpp -o names.o
arm-none-eabi-ld -e start -o names-thumb names.o
```
