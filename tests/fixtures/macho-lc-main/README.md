# Mach-O `LC_MAIN` entry fixtures

These fixtures test `machomain`
(`decompiler/crates/kuna-analysis/src/analyzers/entry/kuna_machomain.rs`), which names the
`LC_MAIN` entry `main` under the Mach-O `LC_MAIN` convention (`NameSource::LcMainConvention`).
It does so only when Apple's, LLVM's or Zig's linker built the image, no Go marker is present, and nothing
else names the entry.

| File | Size | SHA-256 |
| --- | --- | --- |
| `go-arm64` | 1732674 | `4a67391d0f5e9f662543992ce246eada6ae56cf94671ad0dc4ab51f9be1a3208` |
| `go-arm64-stripped` | 1145394 | `90202a858608b7e757f84868964b69060c627144f25fda26ffa36b340a93ea00` |
| `go-amd64-stripped` | 1185520 | `dab15188651cef25774504c0ad114c8bd82394514366611789c30ac721071148` |
| `c-x86_64-stripped` | 4208 | `0448853a9d65334ca8dceecb4f3a73e99bcce278959d9f6ae033267cf0c9519b` |
| `c-x86_64-entry-other-stripped` | 4208 | `9f704e9946e886246bb3998afd02e1767bcc352f0c1621185bbcfbc2a2ebc005` |
| `c-x86_64-envp-stripped` | 12536 | `0feb78a2a92ff794d0aa3a9c51292720616a1f389459fc96161808a4e7635ac1` |
| `c-arm64-envp-stripped` | 49960 | `1dcf301bad3cfe965b06f332917b34f602003669c37205603c6969ea42ee7588` |
| `c-x86_64-argv-stripped` | 12452 | `79ad4674bee6b79c07768e522d68b7497f2db76bdacd768eb73d1aefbe4c7860` |
| `c-arm64-argc-envp-stripped` | 49888 | `17e1624a454516e7b85e9cb3934b483ea5f359cf53b760eee55961ec4d093575` |
| `c-arm64-hands-on-stripped` | 49936 | `9a15815b9318bc0363ab9cbcf6705ea6dd2b141ef9f3af0dc720194f4ec54a5d` |
| `c-arm64-takes-nothing-stripped` | 49936 | `98ebe909c15519491980353f1fd0ce6e3ef0a891b2dcc05ab158391b9b8f4487` |
| `c-x86_64-takes-nothing-stripped` | 16596 | `9a78ff185ffd1f647a95d041c8f25e12cfe7e962aca3ffa140ac2ec160f0f2cc` |
| `c-x86_64-takes-six-stripped` | 16548 | `0db3721c2f32dcff263927f2c0d6cbb5d0f19752f8ef1763f4d56ecf52f14ab0` |
| `c-arm64-apple-stripped` | 49888 | `4a5161210ce1105393ddba60da6b59c72c41f01556dfa040afbfa3ca43d1ac78` |
| `c-x86_64-apple-stripped` | 16548 | `1579ff5d587ea1786432c4c2755ceef673617c330396915199be28021ff31dd6` |

## Go: `tiny.go`, go1.26.0, internal linking

```
GOFLAGS= GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=darwin GOARCH=arm64 \
  go build -trimpath -buildvcs=false -ldflags='-buildid=' -o go-arm64 tiny.go
GOFLAGS= GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=darwin GOARCH=arm64 \
  go build -trimpath -buildvcs=false -ldflags='-s -w -buildid=' -o go-arm64-stripped tiny.go
GOFLAGS= GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=darwin GOARCH=amd64 \
  go build -trimpath -buildvcs=false -ldflags='-s -w -buildid=' -o go-amd64-stripped tiny.go
```

Go's linker writes `LC_BUILD_VERSION` with no tools. It also keeps `__gopclntab` and
`__go_buildinfo` through `-s -w`.

- **darwin/arm64:** `LC_MAIN` names the runtime's `_rt0_arm64_darwin` at `0x10006eca0`, not
  `main`. The unstripped image names that address in its symbol table (`__rt0_arm64_darwin`). The
  stripped one names it only in `pclntab`.
- **darwin/amd64:** the image has `LC_UNIXTHREAD` and no `LC_MAIN`. Its `rip` is
  `_rt0_amd64_darwin` at `0x10747e0`.

## C: `main.c`, Apple clang 21.0.0 (clang-2100.5.3.3), Apple ld (ld-27200)

```
clang -arch x86_64 -mmacosx-version-min=11.0 -O1 -o c-x86_64-stripped main.c
strip c-x86_64-stripped
clang -arch x86_64 -mmacosx-version-min=11.0 -O1 -Wl,-e,_other -o c-x86_64-entry-other-stripped main.c
strip c-x86_64-entry-other-stripped
```

`LC_BUILD_VERSION` lists tool `LD` (3). After `strip`, the symbol table and the export trie hold
only `__mh_execute_header`.

- **`c-x86_64-stripped`:** `LC_MAIN` is `main`, at `0x100000350`.
- **`c-x86_64-entry-other-stripped`:** linked with `-e _other`, so `LC_MAIN` is `other`, at
  `0x100000340`. The image does not record `-e`, so `machomain` still names that entry `main`.
  This is the pass's documented limit.

## C: `envp.c`, the same toolchain

```
clang -arch x86_64 -mmacosx-version-min=11.0 -O1 -o c-x86_64-envp-stripped envp.c
strip c-x86_64-envp-stripped
clang -arch arm64 -mmacosx-version-min=11.0 -O1 -o c-arm64-envp-stripped envp.c
strip c-arm64-envp-stripped
```

`main` reads all three of the C runtime's arguments, `argc`, `argv` and `envp`, so the
convention's declaration names all three. `LC_BUILD_VERSION` lists tool `LD` (3).

- **`c-x86_64-envp-stripped`:** `LC_MAIN` is `main`, at `0x100000560`.
- **`c-arm64-envp-stripped`:** `LC_MAIN` is `main`, at `0x100000568`.

## C: `argv.c`, Ubuntu clang 21.1.8 and LLVM's `ld64.lld` 21.1.8

```
clang-21 -target x86_64-apple-macos10.11 -O1 -c -o argv.o argv.c
ld64.lld-21 -arch x86_64 -platform_version macos 10.11 10.11 -no_exported_symbols \
  -undefined dynamic_lookup -o c-x86_64-argv-stripped argv.o
clang-21 -target arm64-apple-macos11 -O1 -DENVP -c -o envponly.o argv.c
ld64.lld-21 -arch arm64 -platform_version macos 11.0 11.0 -no_exported_symbols \
  -undefined dynamic_lookup -o c-arm64-argc-envp-stripped envponly.o
llvm-strip-21 --strip-all c-x86_64-argv-stripped c-arm64-argc-envp-stripped
```

The arguments `main` reads are not the first ones, so the declaration is stated through the last
one it reads.

- **`c-x86_64-argv-stripped`:** reads `argv` and not `argc`. Built for macOS 10.11, it has
  `LC_VERSION_MIN_MACOSX` and no `LC_BUILD_VERSION`, which would name the linker.
- **`c-arm64-argc-envp-stripped`:** reads `argc` and `envp` and not `argv`. `LC_BUILD_VERSION`
  lists tool `LLD` (4).

## C: `handoff.c`, the same toolchain

```
clang-21 -target <arch>-apple-macos11 -<opt> -D<case> -c -o handoff.o handoff.c
ld64.lld-21 -arch <arch> -platform_version macos 11.0 11.0 -no_exported_symbols \
  -undefined dynamic_lookup -o <file> handoff.o
llvm-strip-21 --strip-all <file>
```

`LC_BUILD_VERSION` lists tool `LLD` (4). The tests are `tests/cli/mach-o-main-*.json`.

- **`c-arm64-hands-on-stripped`** (`-O2 -DHANDS_ON`): `main` reads neither argument, and passes
  both to `run`, at `0x100000560`.
- **`c-arm64-takes-nothing-stripped`, `c-x86_64-takes-nothing-stripped`** (`-O2 -DTAKES_NOTHING`):
  `main` reads only `argv`, after a call of `hello(void)`.
- **`c-x86_64-takes-six-stripped`** (`-O2 -DTAKES_SIX`): `main` reads no argument, and passes
  all four with two constants to a function of six.
- **`c-arm64-apple-stripped`** (`-O0 -DAPPLE`) and **`c-x86_64-apple-stripped`** (`-O2 -DAPPLE`):
  `main` reads `argv` and `dyld`'s fourth argument, `apple`.

Every build above is reproducible: a second build gives the same SHA-256.
