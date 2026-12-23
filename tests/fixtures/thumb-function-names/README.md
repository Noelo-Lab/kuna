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

## Versioned names

`libversioned-thumb.so` is a Thumb shared object whose `.symtab` keeps GNU ld
symbol versions on its names: `lib::scale` is `_ZN3lib5scaleEii@@V2`, and
`lib::scale_old` is both the local `_ZN3lib9scale_oldEii` and
`_ZN3lib5shiftEii@V1`. `ver_entry` calls both.

clang 21.1.8 (Ubuntu 21.1.8-6ubuntu1) and GNU ld 2.44 (Debian) built it.
SHA-256: `f6206dacac1c398fcdfa95c56e6a46ce2809b47d5932e4855ccfe570be923082`.

```sh
set -eu
clang --target=armv7a-linux-gnueabihf -mthumb -O1 -fPIC -ffreestanding -fno-exceptions -fno-rtti -fno-ident -c versioned.cpp -o versioned.o
arm-linux-gnueabihf-ld -shared --version-script versioned.map -z max-page-size=4096 -z noseparate-code --hash-style=gnu -o libversioned-thumb.so versioned.o
```
