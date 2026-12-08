# `--types` fixture

`curlish.so` is `curlish.c` built on x86-64 Linux with clang 22 and lld:

```bash
clang -O2 -c curlish.c -o curlish.o && ld.lld -shared -o curlish.so curlish.o
```

SHA-256 `7478204e368315d7f2ca2f48555d290074c29d168c9b8d1ff28ce19671583730`, 3088 bytes.
That clang enables `-fcf-protection` by default; add it to rebuild with one
that does not (clang 21 with it emits the same `fetch` and the same IBT PLT).

The headers are what `tests/types_header.rs` loads over it: `curl.h` (the
library), `app.h` (the caller), `bad.h` (one line that does not parse),
`macro.h` (needs a preprocessor) and `dir/` (a directory of headers).

`items.so` is `items.c` built the same way with clang 21.1.8 and lld 21.1.8,
`-fcf-protection` given:

```bash
clang --target=x86_64-linux-gnu -O2 -fcf-protection -c items.c -o items.o && ld.lld -shared -o items.so items.o
```

SHA-256 `3df234ccd2d38856bfeffaf222603384c27d046dcdf8b7e6008f32ea69392c9b`, 2128 bytes.
`item_value` reads the second word of its argument. `opaque.h` declares `struct
Item` and `union Cell` without a layout, and `forward.h` declares `struct Item`
before a definition that also declares a variable.

`layout.so` is `layout.c` built the same way as `items.so`, with `layout.h`
beside it; its static assertions pin the layouts the compiler chose:

```bash
clang --target=x86_64-linux-gnu -O2 -fcf-protection -c layout.c -o layout.o && ld.lld -shared -o layout.so layout.o
```

SHA-256 `fe1acad588eef34479d47ecc442e5feb0a163121cd77795dd47c8b3f8bd2302c`, 2240 bytes.
`item_value` reads `value` at offset 16 of a record whose member states
`_Alignas(16)`, and `wire_len` reads `len` at offset 1 of a packed record.

`pragma.so` is `pragma.c` built with Ubuntu clang 14.0.0 and the LLD 20.1.8 that
rustc 1.90 ships, with `pragma.h` beside it; its static assertions pin the
layouts:

```bash
LLD=$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld
clang-14 --target=x86_64-linux-gnu -O2 -fcf-protection -c pragma.c -o pragma.o && "$LLD" -flavor gnu -shared -o pragma.so pragma.o
```

SHA-256 `217e638bd8b0471ca0380c720388e7a32ed12ccec302e0df19dd9cf374de356a`, 2424 bytes.
`pragma.h` lays `struct Hdr` out under `#pragma pack(push, 1)` (`port` at 5)
and `struct Pair` under a nested `pack(push, 2)` (`b` at 2), and ends
`struct Msg` in GNU's zero-length array (`data` at 4).

`pragma_open.h` is a header only, read against `pragma.so`. GCC 11 and Clang 14
lay its first three records out differently: `b` of `MacroPacked` at 4 and 1
(only Clang expands `PACKVAL`), `b` of `ValueFirst` at 2 and 4 (only GCC reads
`push, 2, nm`); `Bits` is 8 bytes under the `pack(push, 4)` continued over two
lines and 12 without a pack.
