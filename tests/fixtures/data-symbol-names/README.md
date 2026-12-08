# Mangled data symbol names

`names-cxx` is a linked x86-64 C++ executable whose data objects carry mangled
symbol-table names: a namespace variable, a static member, an anonymous-namespace
variable, a function-local static with its guard variable, and two static locals
of one function that share a name. `clash-cxx` has data whose demangled names
clash: a namespace variable named like a global one, namespace variables named
`restrict` and `_Bool`, and a static local named like a member function.
`names-legacy.o` and `names-v0.o` are x86-64
Rust objects whose statics are mangled with the legacy and the v0 scheme.

g++ 11.4.0 (Ubuntu 11.4.0-1ubuntu1~22.04.3) and GNU ld 2.38 built the C++ image,
and rustc 1.90.0 built the Rust objects.

```sh
set -eu
g++ -O2 -fno-ident -o names-cxx names.cpp
g++ -O2 -fno-ident -o clash-cxx clash.cpp
rustc --crate-type=lib --crate-name names --emit=obj -C opt-level=2 -C panic=abort -C relocation-model=static -o names-legacy.o names.rs
rustc --crate-type=lib --crate-name names --emit=obj -C opt-level=2 -C panic=abort -C relocation-model=static \
    -C symbol-mangling-version=v0 -o names-v0.o names.rs
```
