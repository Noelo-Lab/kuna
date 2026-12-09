# Mangled Thumb function names

`names-thumb` is a linked Thumb ELF whose two functions have odd symbol values:
`start` calls `basic::tick`, whose symbol-table name is the mangled
`_ZN5basic4tickEi`.

clang 23.1.4 (Fedora 23.1.4-1.fc45) and GNU ld 2.45 (Fedora 2.45-5.fc45) built it.
SHA-256: `baacba75227e8550c2dd23467bbb864dde2719f0bb85885a2924622c8714143c`.

```sh
set -eu
clang --target=thumbv7m-none-eabi -mthumb -O1 -ffreestanding -fno-exceptions -fno-ident -c names.cpp -o names.o
arm-none-eabi-ld -e start -o names-thumb names.o
```
