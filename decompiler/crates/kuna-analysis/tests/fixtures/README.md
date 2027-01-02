# ELF test fixtures

Small, real, dynamically-linked ELF binaries used by the loader gates in
`loadimage_object.rs`'s test module (PLT/GOT import-name resolution — see
`src/elf_plt.rs`), the analysis-pass unit tests (`s1_demangle`, `s1_protos`,
`s1_entry`, …), and the console e2e gates
(`kuna-console/tests/verify_w11_elf_plt_names.rs`,
`kuna-console/tests/verify_s1_entry.rs`).

The XML datatest corpus cannot exercise these: it embeds raw bytechunks with
explicit `<symbol>` definitions and never constructs an `ObjectLoadImage`, so the
ELF loader (and thus PLT resolution) is off that path. These fixtures drive the
real ELF parser.

| File | What | Exercises |
|---|---|---|
| `seededentry_le32` | synthetic stripped ARM32 ELF (468 bytes; generator `seededentry_le32.py`, regenerate with `python3 seededentry_le32.py`), SHA-256 `98a7b9e1c7f31b9ab608a6deff3764c396aca7b5298fe4bbc8b15629ede99d37`: A32 `_start` at `0x10100` (`bx lr`), followed by unreferenced Thumb caller/callee (`0x10110`/`0x10120`) and A32 caller/callee (`0x10130`/`0x10140`) | caller-seeded discovery roots, ARM/Thumb mode painting, and function removal (`ConsoleProgram::seed_function`, `ConsoleProgram::remove_function`); read by `kuna-console/tests/verify_seededentry.rs` |
| `assert_storage_aarch64.so` | built from `assert_storage_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj assert_storage_aarch64.s -o a.o`; `ld.lld -shared -Bsymbolic -z max-page-size=0x1000 a.o -o assert_storage_aarch64.so`, Ubuntu LLVM version 21.1.8), SHA-256 `d25feb0ad46b8fccfc6345281ba439811753ed819ae335a228ecea262f39bbdd` | linked AArch64 shared object, 1824 bytes; readelf -s: pick at 0x1264 (8 bytes, `str w1,[x0,#24]; ret`) and read_back at 0x126c (24 bytes), which calls pick directly at 0x1274 and loads through the returned pointer; read by `kuna-cli/tests/assert_storage_names.rs` |
| `dwarfframebase_clang_O0_x86_64.so`, `dwarfframebase_clang_O2_x86_64.so`, `dwarfframebase_clang_O0_i386.so`, `dwarfframebase_clang_O0_aarch64.so`, `dwarfframebase_clang_O0_arm.so`, `dwarfframebase_method_x86_64.so` | built from `dwarfframebase.c`, the last from `dwarfframebase_method.cc`: `clang --target=<T> -O0 -g -fPIC -ffile-compilation-dir=. -c dwarfframebase.c -o x.o` (`-O2` for the second; T is `x86_64-linux-gnu`, `i386-linux-gnu`, `aarch64-linux-gnu` or `armv7-linux-gnueabihf`), then `ld.lld -shared -Bsymbolic -z max-page-size=4096 x.o` (clang and ld.lld 21.1.8). SHA-256, in that order: `430a9007967121a5c953ba0a13d0f4bf7711c7f24cd58eb8f4faa6ca115a9036`, `7ebeef91a557bba6e53c220661e5fe53ebc669c04b043ab3a17de493acdae342`, `f725d7c2f29a449100d182883be3cfedca443ea449ad644902d9c5371c229687`, `e138d87b353346bcf78eb8e0b3e70462d427289d3453636bc5e2252b59009c31`, `ef51ddfb2b02f75f4b0d821c8561cf753a335af61ffb09eed73dbf40c4dbe958`, `24126d26570c059159c7186e848c18b0a6619189205fa643f75ab5e9ca328356` | llvm-dwarfdump: `pick`'s frame base is RBP, RSP, EBP, W29 or R11, and `spread`'s at -O2 is `DW_OP_call_frame_cfa, DW_OP_consts -32, DW_OP_plus`; the unwind table is `.debug_frame` on ARM and `.eh_frame` elsewhere; read by `kuna-cli/tests/dwarf_frame_base.rs` |
| `dwarfframebase_gcc_O2_x86_64.so`, `dwarfframebase_gcc_O2_dwarf2_x86_64.so` | built from `dwarfframebase.c`: `x86_64-linux-musl-gcc -O2 -g -fPIC -ffreestanding -fdebug-prefix-map=$PWD=. -c dwarfframebase.c -o x.o` (`-gdwarf-2` too for the second), linked as above (GCC 14.2.0); SHA-256, in that order: `beaeafe99b2a8321cf00406b685b599aa3df789e9e5aa3f7fe8b73b207cb3a79`, `b09efec4df9a76c34432ea90a95b5b955dcd7a3e406389bff7307ff63ce458e4` | llvm-dwarfdump: every function's frame base is `DW_OP_call_frame_cfa`, and in the DWARF 2 image a location list, except `leaf`'s, which is `DW_OP_breg7 RSP+8`; read by `kuna-cli/tests/dwarf_frame_base.rs` |
| `dwarfcrossunit_x86_64.so` | built from `dwarfcrossunit_a.c` and `dwarfcrossunit_b.c` by the command in the first (clang and ld.lld 21.1.8, `-O1 -g -flto`), SHA-256 `0ce2c0bbc346f984792a0f31ff3f34d87598006e4860f248201dac2bc4f6e4fc` | x86-64 shared object of two units; llvm-dwarfdump -v: `room`'s `int` and the members of the second unit's `item` and `list` are named by `DW_FORM_ref_addr` in the first unit; read by `kuna-console/tests/verify_dwarfcrossunit.rs` |
| `dwarfcrossunit_shop_lto_x86_64.so`, `dwarfcrossunit_shop_types4_x86_64.so`, `dwarfcrossunit_shop_types5_x86_64.so` | built from `dwarfcrossunit_shop_b.cc` by the commands in it (clang and ld.lld 21.1.8); SHA-256 `11e1875cdc661470b908fd65eec2eaa3246097f27c6aa19fb76f4e837612571d` (link-time optimization, with `dwarfcrossunit_shop_a.cc`), `b871439c8a358a724f18cc9aa538ab460d443aae0cb5c87191d2a4954cc6e6a6` (DWARF 4 type units) and `93c7bbe64305bf9dc8928ba0fb5f1ffdbd55b33bcc1462b7dd9f3192f2aa8606` (DWARF 5 type units) | x86-64 shared objects whose namespaced structs are in the other file's unit (`DW_FORM_ref_addr`) or in type units (`DW_FORM_ref_sig8`, in `.debug_types` for DWARF 4); read by `kuna-console/tests/verify_dwarfcrossunit.rs` |
| `dwarfcrossunit_scope_gcc_x86_64.so` | built from `dwarfcrossunit_scope.cc` by the command in it (g++ 11.4.0, GNU ld 2.38), SHA-256 `66f5c7c62cbe303d673fafb8e10bd54d0b969f73ace0e80d4dd21c1def8895a0` | x86-64 shared object with three DWARF 5 type units, each defining a struct `node` at its top level; llvm-dwarfdump: each has a `DW_AT_specification` that refers to a declaration in `tree`, `list` or `graph`; read by `kuna-console/tests/verify_dwarfcrossunit.rs` |
| `return_hint_noarg_aarch64.so` | built from `return_hint_noarg.c` with Ubuntu `aarch64-linux-gnu-gcc` 15.2.0 `-O2 -fPIC -fno-optimize-sibling-calls -shared -nostdlib -Wl,-z,max-page-size=0x1000,--build-id=none`, SHA-256 `362b86d3b84f5d07062d2c4a964e62d133e933b234312dd12392702c0cc84c43` | AArch64 shared object, 5992 bytes; h at 0x2c0 calls the imports g (0x2cc) and then f (0x2d4) through their PLT stubs, with g's result still in x0 at the second call; k at 0x2e8 copies its own argument to x19 and calls f (0x2f8) with that argument still in x0; read by `tests/stages/kuna-returnhintcaller.xml` as the controls for a stated return on a callee that takes no argument |
| `wholeinputarg_a64.o` | 936-byte AArch64 **`.o`** (ET_REL, not linked) assembled from `wholeinputarg_a64.s` with GNU as 2.46 (`aarch64-linux-gnu-as -o wholeinputarg_a64.o wholeinputarg_a64.s`); SHA-256 `3861a1ae536083aab9cdd077f0fed531622433e795c81c5d009c4476de9f8a92`; declarations in `wholeinputarg_a64.h` | `g` (left undeclared, recovered as `int g(int a0)`) reads only `w0`; `f2(long n)` calls it with `x0` untouched, `fwd2(char *p, void *fp)` and `sfld(struct S s, void *fp)` tail-call `fp` with `x0` untouched, and all three state a 4-byte return. Under `decompile-all --types wholeinputarg_a64.h`, `fwd2` passes `p` whole while `f2` keeps `g((int)n)` and `sfld` keeps `s.a`. `tests/cli/wholeinputarg-passes-a-stated-pointer-whole.json` |
| `thumbplt_arm_gcc.so`, `thumbplt_arm_gcc_stripped.so` | 5,392- and 4,776-byte ARM shared objects built from `thumbplt.c` with Ubuntu GCC 15.2.0 and GNU ld 2.46 (`arm-linux-gnueabihf-gcc -O2 -fPIC -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000`, Thumb-2 by default; the second is `arm-linux-gnueabihf-strip` of the first; SHA-256 `16e0ccc12b8ed71caa2c95e7966ce0673724cf8fcfeb48faf45e98ab9f42f153`, `5b86cf00d4d09c1186f47de4ab9d684ae0225bf5b0becd1b9b029ce683f190b2`) | **The Thumb entry of an ARM PLT stub** (`loader/elf_plt.rs (arm_thumb_entry)`). `ext_one` and `chk_one` tail-call an import and an export of the image with `b.w`, which goes to the four-byte `bx pc; b .` in front of each ARM stub (0x1ac, 0x1bc); `ext_two` calls the stub itself with `blx` (0x1b0). Both entries carry the name, the tail calls print it, and `xrefs --to ext` lists the jump and the call |
| `return_hint_caller_aarch64.so`, `return_hint_caller_arm.so`, `return_hint_caller_ppc32.so`, `return_hint_caller_x86_64.so` | built from `return_hint_caller.c` with Ubuntu GCC 15.2.0 (`aarch64-linux-gnu-gcc`, `arm-linux-gnueabihf-gcc`, `powerpc-linux-gnu-gcc`, `x86_64-linux-gnu-gcc`), each `-O2 -fPIC -fno-optimize-sibling-calls -shared -nostdlib -Wl,-z,max-page-size=0x1000,--build-id=none`; SHA-256 `1cc6b67c639e4a767070c32a7a666331a5542350e34dd832cd4ef3205278e3cf` (AArch64), `2532fa6e13503b56fd105b1f4a8d3c84a9fc8a3d70ce062fc38dda8345d778ee` (ARM), `ed463cfa4247f92058facf4c798573eb94ecf626135d352148f051f9a10748cb` (PowerPC32), `84dce53eb8eb7077e7d175c110409da82df7975160429bc172ca34cd3b3e13dd` (x86-64) | shared objects of 5-14 KB; nm -D: alloc_node at 0x3e0, 0x258, 0x250, 0x10b0 and alloc_sub at 0x420, 0x26c, 0x2c0, 0x10e0 respectively (PowerPC32 calls them through the PIC stubs at 0x560 and 0x5a0, and the stage test states only the first); add_node, add_sub and add_default keep an incoming argument in a callee-saved register across `lookup` and copy it into the first argument register just before the call, and add_default's first call passes a literal 0; read by `tests/stages/kuna-returnhintcaller.xml` |
| `boundschecked_aarch64_le.so`, `boundschecked_aarch64_be.so` | built from `boundschecked_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj boundschecked_aarch64.s -o b.o`; `ld.lld -shared -z max-page-size=0x1000 b.o -o boundschecked_aarch64_le.so`, and `-triple=aarch64_be` with `ld.lld -shared -EB` for `_be.so`, Ubuntu LLVM version 21.1.8), SHA-256 `710f0f88b868be2a267ba71b1adb0cb8a44cba46cc288b875b8c2fedf91285a9` (LE) and `c4b658cb6a7c995aa737e7c3861a1c79aea2ada9eec247381ab9722a6a76e178` (BE) | linked AArch64 shared objects, 4264 bytes each; readelf -s: clear_obj at 0x15e0 (60 bytes), dup_obj at 0x161c, shift_obj at 0x1664, dup_name at 0x16ac (72 bytes each), add_name at 0x16f4 (52), join at 0x1728 (84), format_pair at 0x177c (56), all GLOBAL; the .dynsym imports are alloc, memcpy_s, memmove_s, memset_s, sprintf_s, strcat_s, strcpy_s, strncat_s and strncpy_s; each caller is the GCC 15 -O2 -fPIC code for the C in the source's header, and the four-argument calls load the shared size into x3 and copy it into x1; read by `kuna-cli/tests/bounds_checked_prototypes.rs` (which also rebuilds both from the source when `llvm-mc` and `ld.lld` are installed) and `tests/stages/kuna-boundschecked.xml` |
| `boundschecked_own_aarch64.so` | built from `boundschecked_own_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj boundschecked_own_aarch64.s -o b.o`; `ld.lld -shared -z max-page-size=0x1000 b.o -o boundschecked_own_aarch64.so`, Ubuntu LLVM version 21.1.8; the source is clang 21.1.8 `-O2 -fPIC -fno-optimize-sibling-calls` output for the C in its header), SHA-256 `6f96c23e7b5f8ff7fa75022ef80a25475b4ca5fb277dd0a5da8652c69e442df0` | linked AArch64 shared object, 2792 bytes; readelf -s: memset_s at 0x13a8 (24 bytes), strcpy_s at 0x13c0 (28), clear_obj at 0x13dc (52), copy_name at 0x1410 (24), all GLOBAL and DEFINED; clear_obj and copy_name call memset_s(void *, int) and strcpy_s(char *, const char *) through their PLT stubs at 0x1450 and 0x1470; the .dynsym imports are alloc and sink; read by `kuna-cli/tests/bounds_checked_prototypes.rs` |
| `boundschecked_thumb.so` | built from `boundschecked_thumb.s` (`llvm-mc -triple=thumbv7-linux-gnueabihf -filetype=obj boundschecked_thumb.s -o b.o`; `ld.lld -shared -z max-page-size=0x1000 b.o -o boundschecked_thumb.so`, Ubuntu LLVM version 21.1.8), SHA-256 `d8afd36f1db19343f8c078639e78637349c185b8dfc677305300c82f0c93c565` | linked 32-bit ARM shared object, 1984 bytes; readelf -s: clear_obj at 0x1231 (26 bytes) and dup_obj at 0x124b (28 bytes), both Thumb and GLOBAL; the .dynsym imports are alloc, memcpy_s and memset_s; each caller is the GCC 15 -O2 -fPIC Thumb-2 code for the C in the source's header (`movs r3,#64; movs r2,#0; mov r1,r3; bl memset_s`), and dup_obj pushes r3 to keep the stack aligned; read by `kuna-cli/tests/bounds_checked_prototypes.rs` and `tests/stages/kuna-boundschecked.xml` |
| `byte_store_width_x86_64.so`, `byte_store_width_aarch64.so`, `byte_store_width_ppc32.so` | built from `byte_store_width.c` with Ubuntu GCC 15.2.0 (`x86_64-linux-gnu-gcc`, `aarch64-linux-gnu-gcc`, `powerpc-linux-gnu-gcc`), each `-O2 -fPIC -fno-optimize-sibling-calls -shared -nostdlib -Wl,-z,max-page-size=0x1000,--build-id=none`; SHA-256 `df05040fa6839e150648fc994d0777697f41879e34931d233f2388354d478dc5` (x86-64), `56097e50489eddb7436b85b583dc1694afba4a6a1d67fd5ba784a17fe4d3cc63` (AArch64), `6b80c04bbbf52ebbbd1cbedb4c0d6d32da21f68b0a768645ff3a192eb08f57f8` (PowerPC32) | shared objects of 5-14 KB; nm -D: alloc_node at 0x1050, 0x2e0 and 0x1d0 (PowerPC32 calls it through the PIC stub at 0x310); fill writes the 4-byte integer 3 and fill_text the 4 bytes of "abc" with its NUL at +0x18 of the node alloc_node returns; read by `tests/stages/kuna-bytestorewidth.xml` |
| `byte_store_runs_x86_64.so`, `byte_store_runs_aarch64.so` | built from `byte_store_runs.c` with Ubuntu GCC 15.2.0 (`x86_64-linux-gnu-gcc`, `aarch64-linux-gnu-gcc`), each `-O2 -fPIC -fno-optimize-sibling-calls -shared -nostdlib -Wl,-z,max-page-size=0x1000,--build-id=none`; SHA-256 `0a1cbb0c1f3dba5475d2e6aaa62ab3877b752c8d0d36c2a240b9f3c170cbabb5` (x86-64), `1c0d459bf3507f259dcaff85b3c6098bc9c4af4aece09e14fda4c17cd3e32c96` (AArch64) | shared objects of 6-14 KB; nm -D: alloc_node at 0x1050 and 0x3c0; at +0x18 of the node alloc_node returns, `put3`, `put100` and `put8000` store one integer, `put_fill` stores `-1`, `put_pair` stores 3 and 5 into adjacent words (a compiler barrier keeps them two stores), `put_text` stores `"\x1b[31mERR"` with its NUL in two stores, `put_mixed` stores 100 beside `"abc"` in the same array, and `put_wide` stores the UTF-16 text `"A\0B\0"` in one 4-byte store; read by `tests/stages/kuna-bytestoreruns.xml` |
| `ctype_header_names_x86_64.elf` | x86-64 relocatable ELF from `ctype_header_names.c` (`cc -c -g -gdwarf-4 -O0 -fdebug-prefix-map="$PWD"=. ctype_header_names.c`, followed by equal-length, NUL-terminated DWARF string replacements `elm_tag` → `elm.tag`, `elm_alias` → `elm.alias`, `elm_ref` → `elm.ref`), SHA-256 `0cc3d14746e76a548f73d098e4f1599a350b28b10f62915de92cfb1d68dc4fc0` | `print C types` references the same declared C alias in scalar pointers, arrays of pointers and pointers to arrays (`tests/stages/kuna-ctype-header-names.xml`). |
| `ppc32_stack_chk_local_be.o` | built from `ppc32_stack_chk_local_be.s` (`llvm-mc -triple=powerpc-unknown-linux-gnu -filetype=obj ppc32_stack_chk_local_be.s -o ppc32_stack_chk_local_be.o`, Ubuntu LLVM version 21.1.8), SHA-256 `e34a6ba278a540f2100f335c2867c14f32dba1d873f9f09cb35f2d4bc3bd870c` | ELF32 big-endian PowerPC relocatable object; defines global function r6; has an R_PPC_REL24 relocation against undefined symbol __stack_chk_fail_local; r3 is set (mulli 3,3,3) before the branch to the call; read by `kuna-cli/tests/stack_chk_fail_local.rs` and `tests/stages/kuna-stackchklocal.xml` |
| `ppc32_stack_chk_local_le.o` | built from `ppc32_stack_chk_local_le.s` (`llvm-mc -triple=powerpcle-unknown-linux-gnu -filetype=obj ppc32_stack_chk_local_le.s -o ppc32_stack_chk_local_le.o`, Ubuntu LLVM version 21.1.8), SHA-256 `a944a1c90b2f535ec424c48d3c8a49680c657530e65b521c1309080ad4393cf8` | ELF32 little-endian PowerPC relocatable object; defines global function r6; has an R_PPC_REL24 relocation against undefined symbol __stack_chk_fail_local; r3 is set (mulli 3,3,3) before the branch to the call; read by `kuna-cli/tests/stack_chk_fail_local.rs` and `tests/stages/kuna-stackchklocal.xml` |
| `ppc32_stack_chk_local_linked_be.so`, `ppc32_stack_chk_local_linked_le.so` | built from `ppc32_stack_chk_local_linked.s` (`llvm-mc -triple=powerpc-unknown-linux-gnu -filetype=obj ppc32_stack_chk_local_linked.s -o p.o`; `ld.lld -shared -z max-page-size=0x1000 p.o -o ppc32_stack_chk_local_linked_be.so`, and the same with `-triple=powerpcle-unknown-linux-gnu` for `_le.so`, Ubuntu LLVM version 21.1.8), SHA-256 `4b6d867f6ecfd2a62083ed9ff0e2ec1688148f99b27c5b6702b1b0b5d1d49533` (BE) and `9e19f6d135cc8aa73e697bb5d557d7cd9bd2c463c151eca45190a2f7c79ae7e3` (LE) | linked ELF32 PowerPC shared objects, 1696 bytes each; readelf -s: r6 at 0x11c4 with size 52 (GLOBAL), the same body as `ppc32_stack_chk_local_*.o`, its `bl` resolved to __stack_chk_fail_local at 0x11f8 with size 16 (LOCAL HIDDEN, in .symtab only), whose body ends in `bl` to the `__stack_chk_fail` PLT call stub at 0x1208; __stack_chk_fail is the only .dynsym import; read by `kuna-cli/tests/stack_chk_fail_local.rs` and `tests/stages/kuna-stackchklocal.xml`; that cargo test also rebuilds both from `ppc32_stack_chk_local_linked.s` when `llvm-mc` and `ld.lld` are installed and checks the rebuilt images the same way |
| `prefixed_noreturn_aarch64` | built from `prefixed_noreturn_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj prefixed_noreturn_aarch64.s -o p.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e probe p.o -o prefixed_noreturn_aarch64`, Ubuntu LLVM version 21.1.8), SHA-256 `e9445cf6d2489b9ea65a2de7e8baa44b97e6b85a3bad858adbfa390d1b92b4fb` | linked AArch64 ELF, about 5 KB; readelf -s: probe at 0x10000 with size 28, plain at 0x10020 with size 28; the last instruction of probe is `bl stub___stack_chk_fail` at 0x10018, followed by 4 zero bytes outside the symbol; the last instruction of plain is `bl __stack_chk_fail`; keeps_count and keeps_exit call mystack_chk_fail_count and handle_exit, then return 9; all four callees are defined FUNC symbols whose body is a bare ret; read by `kuna decompile-all` when checking the `<prefix>__` proxy rule in `p2_lift/kuna_noreturn_externmatch.rs`, and by `tests/stages/kuna-prefixed-noreturn.xml` |
| `gapwalkcallee_aarch64` | built from `gapwalkcallee_aarch64.c` with Ubuntu `aarch64-linux-gnu-gcc` 13.3.0 `-O2 -mbranch-protection=pac-ret -nostdlib -static -Wl,-z,max-page-size=0x1000,--build-id=none`, then `aarch64-linux-gnu-strip -R .eh_frame` (GNU Binutils 2.42), SHA-256 `07807a177d720373c81e31668f049c20d2d2f9e5586db51698e71e1f450ebbfe` | stripped static AArch64 executable, 4624 bytes, no `.eh_frame`; helper at 0x4001b0 is called with `bl` only from h1 (0x4001d0) and h2 (0x400200), which are reached only through a function-pointer table in `.data.rel.ro` and open with `paciasp`, so only the gap walk finds them; c1..c20 and leaf are reached from `_start` by direct calls; read by `tests/stages/kuna-gapwalk-callee.xml` |
| `gapwalkswitch_i386` | built from `gapwalkswitch_i386.c` with Ubuntu gcc 11.4.0 and GNU strip 2.38 (commands in the file), SHA-256 `e86e7bb3de417459b7476d1152e93d85dbcaf88c92c63c3f689937e137879044` | Case blocks the gap walk accepts do not turn their switch into a call table, and the `pop` after an opening `call .+5` is no function. |
| `poolpic_thumb` | built from `poolpic_thumb.s` with Ubuntu LLVM 21.1.8 (commands in the file), SHA-256 `3f9f6c16a7f1957c9e449f22351daffffe848f294b819fe20c276908860ebcf9` | A literal-pool offset of a position-independent Thumb image is no code pointer, so the function behind the address it spells keeps its entry. |
| `poolrel_thumb` | built from `poolrel_thumb.s` with Ubuntu LLVM 21.1.8 (commands in the file), SHA-256 `c239c011358b07e6a208a6729e98dd70a8597a2c8adf9fdcd1b81428c330092d` | A literal-pool word an `R_ARM_RELATIVE` relocation covers is a code pointer, so the function only it names is found. |
| `poolrelr_thumb` | `poolrel_thumb` linked with `--pack-dyn-relocs=relr`, SHA-256 `3d99f339eb9abadbda9afd4be03d0ce6e354ee42c3610962ef4406c8b2e57391` | A packed relative relocation (`.relr.dyn`) covers a literal-pool word like any other. |
| `gapwalkmode_arm` | built from `gapwalkmode_arm.s` with Ubuntu LLVM 21.1.8 (commands in the file), SHA-256 `3ea5e199eee40587a97c15b1ea96a4e1fc53b91235ad5d589d262191dfd04873` | A call spelled by Thumb code the gap walk read as A32 adds no function. |
| `gapwalkloop_i386` | built from `gapwalkloop_i386.c` with Ubuntu gcc 11.4.0 and GNU strip 2.38 (commands in the file), SHA-256 `4411d9b4e8d7ac60a907d74f8786f212d95ccb69b1b7f3fb1b4f7e8154ce296e` | Case blocks that go back into the loop around their switch are no functions, although the switch has no stack frame. |
| `callbacktable_x64` | built from `callbacktable_x64.c` with Ubuntu clang 14.0.0 and GNU strip 2.38 (commands in the file), SHA-256 `4fa3635256c9cd6f1f4443f872662005ce3d2ae8df07c3f3b1ea9c15e8cb5577` | Handlers that tail-call their dispatcher are functions, although the dispatcher itself is in no function list and counts as code of the function before it. |
| `calltailtable_x64` | built from `calltailtable_x64.c` with Ubuntu clang 14.0.0 and GNU ld and strip 2.38 (commands in the file), SHA-256 `b785bb5c95b75f6e11d1673c037073a58ea509c8db99fb17478a1f9164dc674d` | Functions the gap walk finds stay functions when a range-checked table of tail calls dispatches to them. |
| `nextcall_i386` | built from `nextcall_i386.c` with Ubuntu clang 14.0.0 and GNU ld and strip 2.38 (commands in the file), SHA-256 `6375d4bc46c82e948b5b6d336ff78dd61e415dad8998f52cc244790a407bf9cc` | A function that only calls the function right after it is a thunk to it, not a program-counter read. |
| `switchextent_aarch64` | built from `switchextent_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj switchextent_aarch64.s -o s.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e guarded s.o -o switchextent_aarch64`, LLVM 22.1.8), SHA-256 `6aaa64b4350413649b2dbc506eb17ecb8f77d87907eaed3104e2ea14325ee3f1` | linked AArch64 ELF, 5.5 KB; readelf -s: guarded at 0x10000, entering at 0x10048, pick at 0x10088, unchecked at 0x10090, last at 0x10118. Compact jump tables (`adr` base, byte or halfword offsets, `lsl #2`) in `.rodata` at 0x11158: `guarded` behind `cmp w0,#3; b.hi`; `entering` whose `cmp w0,#2; b.ls` branches into the dispatch block; `unchecked` dispatching twice on `pick`'s result through `tab_first` (3 halfwords at 0x11160) and `tab_second` (4 at 0x11166), nothing bounding either; `last` through `tab_last` (2 at 0x1116e) followed by a byte array it reads. `switchextent` (`listing/kuna_switchextent.rs`, `p2_lift/kuna_switchextent.rs`): the first unchecked table ends at the function's second; a function's last table, and one followed only by data it reads, stay computed calls. `tests/stages/kuna-switchextent-a64.xml` is the stage test; `kuna-cli/tests/switchextent_cli.rs` decompiles each and reads the walk's jump references |
| `sizedend_aarch64.so` | built from `sizedend_aarch64.s` (`clang --target=aarch64-linux-gnu -c sizedend_aarch64.s -o s.o`; `ld.lld -shared --strip-all -z max-page-size=0x1000 --build-id=none s.o -o sizedend_aarch64.so`, Android NDK r29 clang 21.0.0 and its ld.lld), SHA-256 `5b860e78f6602f178e7004a64bf851ac14aecefcc0e84b59df3fa46c1896e5a6` | stripped AArch64 shared object, 2800 bytes, only `.dynsym`; readelf --dyn-syms: fail at 0x13e0 (12 bytes), ends_in_call at 0x13ec (28), padded at 0x1434 (24), short_size at 0x1468 (8), runs_back at 0x1488 (24), falls_in at 0x14a8 (12), install at 0x14c0 (28). ends_in_call and padded end in `bl fail`, which jumps to `abort` through its GOT slot; a function with no symbol follows each (0x1408, and 0x1454 after two `nop`s), and install stores both addresses. short_size states 8 bytes and its `cbz` lands in the code after them, the code after runs_back branches back into it, and falls_in's last instruction runs on past its end. `sizedend` (`listing/kuna_sizedend.rs`): read by `tests/stages/kuna-sizedend.xml` |
| `sizedend_pool_arm.so` | built from `sizedend_pool_arm.s` (`arm-linux-gnueabihf-gcc-12 -shared -nostdlib -s -Wl,--build-id=none -Wl,-z,max-page-size=0x1000 -o sizedend_pool_arm.so sizedend_pool_arm.s`, Debian 12 gcc 12.2.0, binutils 2.40), SHA-256 `fe46b3ee21b730b9c9de85c3eaf86146f92b15795be6df2ac2558d83f8a12a6a` | stripped ARMv7 Thumb shared object, 4668 bytes, only `.dynsym`; readelf --dyn-syms: fatal_reset at 0x169 (4 bytes), start_app at 0x16d (12), helper at 0x181 (4). start_app ends in `bl fatal_reset`, and the two words its `ldr`s read lie at 0x178, outside its size and before helper. `sizedend` (`listing/kuna_sizedend.rs`): read by `tests/stages/kuna-sizedend.xml` |
| `countedwalk_aarch64.so` | built from `countedwalk.c` (recipe in its header): Android NDK r29 clang 21.0.0 `--target=aarch64-linux-android21 -O2 -fPIC -fno-asynchronous-unwind-tables -c` and its ld.lld `-shared -z max-page-size=0x1000 --build-id=none`; SHA-256 `9806a96adabc339de9d5814de2f4087e5da19276c84c0ecee9f57692326260a4` | AArch64 shared object, 3,128 bytes; chacha20_xor at 0x1240 keeps ChaCha20's 64-byte keystream block at `sp + 0x40` (stack - 0xa0) and XORs `min(len, 64)` bytes of it through a 32-byte vector path, an 8-byte loop and a byte loop, the two loops walking the block with post-indexed loads ended by counters. `countedwalk` (`p6_variables/kuna_countedwalk.rs`): read by `tests/stages/kuna-countedwalk.xml` |
| `signedchar_aarch64.so`, `signedchar_macho_arm64.dylib` | built from `signedchar.c` (recipes in its header): Android NDK r29 clang 21.0.0 `--target=aarch64-linux-android21 -O2 -fPIC -fno-asynchronous-unwind-tables -c` and its ld.lld `-shared -z max-page-size=0x1000 --build-id=none`; Apple clang 21.0.0 (clang-2100.5.3.3, MacOSX SDK 27.3) `-O2 -arch arm64 -mmacosx-version-min=12.0 -fno-stack-protector -fno-asynchronous-unwind-tables -dynamiclib`; SHA-256 `df4a72ff85344ad7417768df001a09c0b3d99643c79028dd15a2cae29dbbd79b` (ELF) and `607f3567079f75a46d69e20957c47ad2b3724b1cda49145e7f88ce1b415c8b82` (Mach-O) | an AArch64 shared object of 2736 bytes, whose plain `char` is unsigned, and an arm64 Mach-O dylib of 17040 bytes, whose plain `char` is signed, holding the same functions (ELF / Mach-O): hash_bytes (0x134c / 0x2d8) xors a byte loaded with `ldrsb` into a 64-bit hash, byte_at (0x138c / 0x318) returns one, high_clear (0x1394 / 0x320) tests a byte's sign after `sxtb`, less (0x13a8 / 0x334) compares two, quarter (0x13c4 / 0x350) shifts one arithmetically, below (0x13d0 / 0x35c) compares one with -100, and count_a (0x13e4 / 0x370) compares text bytes for equality; read by `tests/stages/kuna-signedchar.xml` |
| `swiftenumcase_aarch64` | built from `swiftenumcase_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj swiftenumcase_aarch64.s -o s.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e dispatch s.o -o swiftenumcase_aarch64`, LLVM 22.1.8), SHA-256 `8314072f915b6b377b72c78678e16d2e435e9b8d82f0bdc0c6060889420ae2bd` | linked AArch64 ELF, 5.5 KB; readelf -s: dispatch at 0x10000, consume at 0x1006c, Shape_accessor at 0x10074, swift_getEnumCaseMultiPayload at 0x10080. `dispatch` keeps `Shape_accessor`'s result in x20 across a call, passes it to `swift_getEnumCaseMultiPayload` and indexes `tab_shape` (3 halfwords at 0x11088, `adr` base, `lsl #2`) with the case, no range check and no table after it; four halfwords follow. `swift5_type_metadata` names `shape_descriptor` (0x110a4), an enum descriptor whose accessor is Shape_accessor with 2 payload cases and 1 empty case. `switchextent` (`p2_lift/kuna_switchextent.rs`, `enum_calls`): the table has the enum's three cases; off, or with `swiftmetadata` off, it stays a computed call. `kuna-cli/tests/switchextent_cli.rs` decompiles it |
| `switchnext_aarch64` | built from `switchnext_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj switchnext_aarch64.s -o sn.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e name_of sn.o -o switchnext_aarch64`, LLVM 22.1.8), SHA-256 `3e272923fd2d109c54867ffbc3a6aedede106441b66b2839e018fca35b4d6373` | linked AArch64 ELF, 5.5 KB; readelf -s: name_of at 0x10000, next_kind at 0x10034. `name_of` indexes `tab_names` (3 halfwords at 0x110dc) with `x0 & 0xff` and no range check, and its table is its function's last; `next_kind`'s table follows at 0x110e2, then zero bytes. `switchextent` (`p2_lift/kuna_switchextent.rs`, `later_tables`): the byte-masked table ends at the next function's table, three cases instead of phantom cases with next_kind's code. `tests/stages/kuna-switchnext-a64.xml` is the stage test |
| `switchnextcsel_aarch64` | built from `switchnextcsel_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj switchnextcsel_aarch64.s -o snc.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e name_of snc.o -o switchnextcsel_aarch64`, Ubuntu LLVM version 21.1.8), SHA-256 `44f8d810fdda21275d7a0e336e798ba9d4b5f829bf5448781d0cad2b4c721ddf` | linked AArch64 ELF, 5.1 KB; readelf -s: name_of at 0x10000, pick at 0x10034. `name_of` indexes `tab_names` (3 bytes at 0x11084) with `x0 & 0xff` and no range check, and its table is its function's last; `pick`'s byte table follows at 0x11087, its index picked by a `csel`/`csinc` chain over constants and added to the table's address before the load. `switchextent` (`p2_lift/kuna_switchextent.rs`, `later_tables`): the extent fold takes a value written after a branch inside one instruction as unknown, so it names pick's table and name_of ends at it, three cases instead of phantom ones. `tests/stages/kuna-switchnextcsel-a64.xml` is the stage test |
| `riscv_fpstruct_lp64`, `riscv_fpstruct_lp64f`, `riscv_fpstruct_lp64d` | linked RISC-V64 ELFs built from `riscv_fpstruct.c` (`clang-21 --target=riscv64-unknown-elf -march=<m> -mabi=<abi> -O2 -g -fno-inline -c riscv_fpstruct.c -o <abi>.o`; `ld.lld-21 -e _start --build-id=none <abi>.o -o riscv_fpstruct_<abi>`, with `-march` rv64imac, rv64imafc and rv64gc for lp64, lp64f and lp64d; Ubuntu LLVM version 21.1.8), SHA-256 `2493fde0883338f9f924fd3e8cf534017ade0e1802586a9a6a265c00911ff9d9`, `e85c7fbcd6087c4b4db06cd701d0b3aacbf0c201ab5c5acc7ea2e5c9b1108c4a`, `ed971c0a668bea06d45c3ec30e75c64aaf86b3add8032e736583e93d0254b89e` | about 4 KB each, with DWARF; the header's float ABI is soft, single and double. `put_ld` stores the fields of a `{ long, double }` and `put_fi` those of a `{ float, int }`; lp64 passes both in integer registers, lp64f passes the double in a1 and the float in fa0, lp64d uses a0 + fa0 and fa0 + a0. Read by `tests/stages/kuna-riscv-narrow-float-struct.xml` for the narrow-float gate of the RISC-V direct-field rules (`p4_calls/kuna_riscvfloatabi.rs`) |
| `prefixed_noreturn_x86_64` | built from `prefixed_noreturn_x86_64.s` (`llvm-mc -triple=x86_64 -filetype=obj prefixed_noreturn_x86_64.s -o p.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e probe p.o -o prefixed_noreturn_x86_64`, Ubuntu LLVM version 21.1.8), SHA-256 `d5f4ac84405e3477912a680d046da42c76950c566204cb1895a3f66c6bd0028d` | linked x86_64 ELF, about 5 KB; readelf -s: probe at 0x10000 with size 20, plain at 0x10018 with size 20; the last instruction of probe is `call stub___stack_chk_fail`, followed by 4 zero bytes outside the symbol; the last instruction of plain is `call __stack_chk_fail`; keeps_count and keeps_exit call mystack_chk_fail_count and handle_exit, then return 9; all four callees are defined FUNC symbols whose body is a bare ret; read by `kuna decompile-all` when checking the `<prefix>__` proxy rule in `p2_lift/kuna_noreturn_externmatch.rs`, by `tests/stages/kuna-prefixed-noreturn.xml`, and by `kuna-cli/tests/assert_storage_names.rs`, whose `keeps_count` takes `return` directives naming x86-64 registers |
| `prefixed_unsized_aarch64` | built from `prefixed_unsized_aarch64.s` (`llvm-mc -triple=aarch64 -filetype=obj prefixed_unsized_aarch64.s -o p.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e probe p.o -o prefixed_unsized_aarch64`, Ubuntu LLVM version 21.1.8), SHA-256 `7cefacd84672e2b82b980f09eda7c33655c65686e192d5897c13e9b01b63107a` | linked AArch64 ELF, about 5 KB; readelf -s: probe (0x10000), hops, counts and leaves, each of size 28 and ending at a `bl` that 4 zero bytes follow outside the symbol, and keeps_mid, which calls stub___stack_chk_fail and returns 9; the callees stub___stack_chk_fail, mystack_chk_fail_count and machine__exit are FUNC symbols of size 0 whose body is a bare ret, and hop___assert_fail, also of size 0, starts with a branch over a nop into its own `mov w0,#3; ret`; read by `tests/stages/kuna-prefixed-unsized.xml` for the unsized half of the `<prefix>__` proxy rule in `p2_lift/kuna_noreturn_externmatch.rs` |
| `prefixed_unsized_x86_64` | built from `prefixed_unsized_x86_64.s` (`llvm-mc -triple=x86_64 -filetype=obj prefixed_unsized_x86_64.s -o p.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e probe p.o -o prefixed_unsized_x86_64`, Ubuntu LLVM version 21.1.8), SHA-256 `c0be5f3eac06fbc33a2b4b5e647a638aa4727ba0577ca7b1ce095cc19be7888c` | linked x86_64 ELF, about 5 KB; the same functions as `prefixed_unsized_aarch64` (probe, hops, counts and leaves of size 20, keeps_mid of size 16; the four callees of size 0, hop___assert_fail starting with a `jmp` over a nop); read by `tests/stages/kuna-prefixed-unsized.xml` |
| `prefixed_unsized_thumb` | built from `prefixed_unsized_thumb.s` (`llvm-mc -triple=armv7a-linux-gnueabihf -filetype=obj prefixed_unsized_thumb.s -o p.o`; `ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e probe p.o -o prefixed_unsized_thumb`, Ubuntu LLVM version 21.1.8), SHA-256 `345cba84d65bf94e6c3560aa1bd9dea25be85617361dcc3678e5aa8ab322b4c8` | linked ARM ELF, about 5 KB; readelf -s: the Thumb probe at 0x10001 with size 14, ending at `bl tstub___stack_chk_fail`; the ARM-mode wide at 0x10014 with size 24, ending at `blx wide___stack_chk_fail`; tstub___stack_chk_fail, a Thumb FUNC of size 0 (`mov pc,lr; nop`), and wide___stack_chk_fail, a Thumb FUNC of size 8 (`mov pc,lr` and three nops); read by `tests/stages/kuna-prefixed-unsized.xml` for the Thumb-bit symbol lookups of the `<prefix>__` proxy rule |
| `rust_minimal_dwarf_names_x86_64` | Rust minimal DWARF plus a genuine imported libc `write`; reproduction in `rust_minimal_dwarf.build.sh` | Rust's namespaced four-argument `write` retains its identity and all four arguments. |
| `rust_minimal_dwarf_x86_64`, `rust_full_dwarf_x86_64` | Two-function static ELFs built with rustc 1.90.0 minimal/full debug information; source and reproduction script: `rust_minimal_dwarf.rs`, `rust_minimal_dwarf.build.sh` | Minimal DWARF preserves the computed argument to `add_input`; full DWARF retains the named `u64` parameter and return type. |
| `address_taken_stack_buffers_macho` | exact 50,080-byte Mach-O x86-64 witness from RE challenge `64c8b272b25df8732eebc2a6` (SHA-256 `979555f6b20fc5f024358ef26603f4c25e8db326941f86af30726eca9fea453e`) | JSON variable-use attribution for address-only stack arrays: `_main`'s 30-byte key buffer (the `__strcpy_chk` object size) and 40-byte input buffer are passed to copy/input/compare calls but have no direct scalar Varnodes. Their `line_numbers` and instruction `addresses` must include those emitted uses, while unused frame slots stay empty. `tests/cli/address-taken-stack-buffers.json` pins the exact witness |
| `katavm_level1_x86_64` | exact unmodified `KataVM_L1` x86-64 ELF from challenge `605443e333c5d42c3d016f59` (28,682 bytes, SHA-256 `95c300aedc728b643bf97c39b5e8db88e9ddc40bf4cf337cd6c777929684a5f9`) | the unsigned-byte lowered-switch label witness at `0x12d0`: its selector is an `unsigned char`, and the unsigned range chain includes opcode `0x8b`. the recovery (`kuna_loweredswitchlabels.rs`) renders `case 0x8b` where the legacy case-bit guess printed the impossible `case -0x75`; `loweredswitch off` retains the original `v17 != 0x8b` chain. `tests/cli/unsigned-byte-vm-selector.json` and `tests/stages/ghdec-unsigned-byte-vm-selector.xml` pin the exact witness |
| `katavm_level1_x86_64` | exact unmodified `KataVM_L1` x86-64 ELF from challenge `605443e333c5d42c3d016f59` (28,682 bytes, SHA-256 `95c300aedc728b643bf97c39b5e8db88e9ddc40bf4cf337cd6c777929684a5f9`) | the unsigned-byte lowered-switch label witness at `0x12d0`: its selector is an `unsigned char`, and the unsigned range chain includes opcode `0x8b`. `loweredswitchlabels` must render `case 0x8b`, while explicit ablation restores the impossible `case -0x75`; `loweredswitch off` retains the original `v17 != 0x8b` chain. `tests/cli/unsigned-byte-vm-selector.json` and `tests/stages/ghdec-unsigned-byte-vm-selector.xml` pin the exact witness |
| `devirt_vm_x86_64` | synthetic static x86-64 ELF (74,304 bytes; generator `devirt_vm_x86_64.py`, regenerate with `python3 devirt_vm_x86_64.py`, GNU as/ld 2.42; SHA-256 `6f9b87083f59551dd3359720b36810d7370a1753231d011e2bc6b35d73ad856e`): `func` in `.text` is the stub `push 0x5a17; jmp vm_entry` into a stack-machine interpreter in a 64 KiB executable `.vmp0`, dispatched by `push [handlers+op*8]; ret`; its bytecode sits in a 256-byte block of seeded random filler and computes `return arg0 == 0 ? 7 : arg0 + 5`, the JZ selecting the next virtual PC by `cmov` | VM devirtualization (`deobfuscate devirtualize`, `deobf/kuna_devirtualize.rs`): `auto` detects the jump into the large foreign code section, forks on the cmov-selected virtual PC and recovers both returns; `off` leaves an empty body. `tests/stages/kuna-devirtualize.xml` is the two-pass stage test |
| `devirt_vm2_x86_64` | synthetic static x86-64 ELF (75,312 bytes; generator `devirt_vm2_x86_64.py`, regenerate with `python3 devirt_vm2_x86_64.py`, GNU as/ld 2.38; SHA-256 `1705e18111c3c2b85043b3e06fbda502171a653b92c86ac3da21bcb5c8298f2d`): one push/ret-dispatched stack-machine interpreter in a 64 KiB executable `.vmp0` and twenty-one protected functions `f_*`, each the stub `push key; jmp vm_entry` whose key selects a hand-written bytecode program in its own 256-byte block of seeded random filler; the programs are counted loops whose exit tests are a `setl` or an equality the virtual JZ selects on by `cmov`, a branch on memory written earlier, correlated branches, two branches to one label, native System V calls (`ext`, `setv`) between uses of a value and on a local's address, a read-only table (`tbl`) and a stack array indexed by a loop counter, a writable global (`g_flag`, `g_side`), stores through a pointer argument, a loop that grows the stack, a virtual jump through an argument, and `f_epi`, whose two virtual exits leave for the stub's native tail (`add rax, 1; mov rdi, rax; call fin; pop rbx; ret`), one at the `add` and one past it, `f_sel`, whose `SEL` handler picks the next VPC arithmetically from the low bit of a flag two paths stored as 1 and 0 and from a comparison, `f_mba` and `f_spbit` (Themida-style handlers over mixed boolean-arithmetic stack addresses), and `f_out`, which hands `ext7` (a function of the image) a local's address in its seventh, stack-passed argument and its pointer argument in RDI, and tests both after the call | VM devirtualization soundness (`deobfuscate devirtualize`, `deobf/kuna_devirtflow.rs`): `tests/stages/kuna-devirtualize-sound.xml` pins the sound decompilation of twenty of them and the header warning that reports what the program may miss; `f_arr` shows the decompiler's own stack-alias gap (see the stage test) |
| `devirt_bitscan_x86_64` | x86-64 ELF (5,368 bytes; source `devirt_bitscan_x86_64.c`; SHA-256 `5636c4e3f1be51f76d50bd04c42995d5e7ef18564a42b552a3a402d346b23046`): two interpreters whose handlers run `bsr` and `bsf`, one on constants and one on its argument | loops inside one instruction (`kuna_symemu/oploop.rs`): `tests/stages/kuna-devirtualize-bitscan.xml` |
| `devirt_condwrite_x86_64` | static x86-64 ELF (1,600 bytes; source `devirt_condwrite_x86_64.c`, clang 22.1.8 with lld: `clang -target x86_64-linux-gnu -O0 -fno-pic -ffreestanding -fno-stack-protector -fuse-ld=lld -nostdlib -static -Wl,-e,pick -Wl,--build-id=none devirt_condwrite_x86_64.c -o devirt_condwrite_x86_64`; SHA-256 `8684d70bc32834b1fb8fb2d6617a29c3d06571f87097fe61f28452e8b86c9472`): one interpreter that selects a value with `cmov` | a write an instruction may skip (`deobf/kuna_devirtemit.rs`): `tests/stages/kuna-devirtualize-condwrite.xml` |
| `devirt_alias_x86_64` | static x86-64 ELF (1,560 bytes; source `devirt_alias_x86_64.c`, clang 22.1.8 with lld: `clang -target x86_64-linux-gnu -O0 -fno-pic -ffreestanding -fno-stack-protector -fuse-ld=lld -nostdlib -static -Wl,-e,two_pointers -Wl,--build-id=none devirt_alias_x86_64.c -o devirt_alias_x86_64`; SHA-256 `e2f745b62baeb4f1db31e2fd9fe1fd5ae667a1de4bf440c9ef0b34011ac28984`): one switch-dispatched interpreter that stores through two pointer arguments and reads the first one back | stores that may alias in a devirtualized body (`deobf/kuna_devirtalias.rs`): `tests/stages/kuna-devirtualize-alias.xml` checks that the return reads `*p` again |
| `devirt_floatcalls_x86_64.exe` | synthetic PE32+ (generator `devirt_floatcalls_x86_64.py`, regenerate with `python3 devirt_floatcalls_x86_64.py`; SHA-256 `9b2b517024cc088a8fa98fecbe811482611bc8836845e9370f5998624ec7572b`): four stubs into a second code section that keep or pass a float across a call | registers a call destroys (`deobf/kuna_devirtualize.rs`): `tests/stages/kuna-devirtualize-floatcalls.xml` |
| `devirt_slotchoice_x86_64` | dynamically linked x86-64 ELF (4,600 bytes; source `devirt_slotchoice_x86_64.c`, built with zig 0.17.1 (clang 22.1.8): `zig cc -target x86_64-linux-gnu -O0 -g0 -fno-sanitize=undefined -fno-stack-protector -rdynamic -Wl,--build-id=none -Wl,--strip-debug devirt_slotchoice_x86_64.c -o devirt_slotchoice_x86_64`; SHA-256 `e6e6c2e5800e67c1075d1da994f09dcbfbb0d8203d061074fb7f8cecc4f319c2`): a switch-dispatched interpreter with a handler that stores to one of two stack slots, chosen by 12 comparisons | a stack address that holds for nearly every input (`deobf/kuna_symexpr/certain.rs`): `tests/stages/kuna-devirtualize-slotchoice.xml` checks that the argument chooses the slot |
| `devirt_store_x86_64` | dynamically linked x86-64 ELF (5,784 bytes; source `devirt_store_x86_64.c`, built with zig 0.17.1 (clang 22.1.8): `zig cc -target x86_64-linux-gnu -O0 -g0 -fno-sanitize=undefined -fno-stack-protector -rdynamic -Wl,--build-id=none -Wl,--strip-debug devirt_store_x86_64.c -o devirt_store_x86_64`; SHA-256 `cfe9556f964876351c0e65aed088b53ce6be680b1d20099d0deb9c29f38009da`): two functions that are their own switch-dispatched stack-machine interpreter and overwrite a local through its address; `store_through_a_keyed_address` keeps the address XOR-ed with a key that is 0x55 or 0 and returns `a + 5`, `store_on_each_branch` encodes it as `(p ^ 0x1234567) + 0x111` or `p + 0x222`, decodes it on the same condition and returns `a + 5` or `a + 9` | stores through encoded frame addresses in a devirtualized body (`p3_dataflow/kuna_framestores.rs`): `tests/stages/kuna-devirtualize-store.xml` checks that each return reads the slot after the store |
| `devirt_mba_x86_64` | dynamically linked x86-64 ELF (7,736 bytes; source `devirt_mba_x86_64.c`, built with zig 0.17.1 (clang 22.1.8): `zig cc -target x86_64-linux-gnu -O0 -g0 -fno-sanitize=undefined -fno-stack-protector -rdynamic -Wl,--build-id=none -Wl,--strip-debug devirt_mba_x86_64.c -o devirt_mba_x86_64`; SHA-256 `40be317a633573374658660e9f257f517d120b59bb10e7f64b710db5acaae444`): three functions that are their own switch-dispatched stack-machine interpreter; `respelled_then_virtualized` runs a program that spells `a + b` as `(a ^ b) + (a & b) * 2`, `virtualized_then_respelled` runs a plain sum through handlers whose additions are respelled, and `respelled_around_the_vm` does both around a counted loop | mixed boolean-arithmetic in a devirtualized body (`option mba`, `deobf/kuna_mba.rs`): `tests/stages/kuna-mba-devirtualize.xml` prints them with the arithmetic left as respelled (`option mba off`) and simplified |
| `explicit_branch_assertion_pe_i386.exe` | exact unmodified 266,240-byte PE32/i386 witness from RE challenge `5ab77f5f33c5d40ad448c834` (`crkme.exe`, SHA-256 `9031b8200481747e7ddb5cd5fc2a74030cd04052770bfa23d857a0662a58bc06`) | explicit flow-override precedence at `0x40d126`: the machine instruction calls a return-address-discarding fragment, so `flow 0x40d126 branch` must follow its re-entry into the function rather than letting `tailcalljump` reinterpret the resulting branch as a call. `kuna-cli/tests/explicit_branch_assertion_cli.rs` pins the full-body and option-off controls, plus two near misses in `sub_401090` that must keep the `jmp 0x407b20` tail call at `0x401148`: a `branch` fact refused at that `jmp`, and one applied at the trampoline call `0x40109a` |
| `te_entrythumbflow_arm.te` | synthetic UEFI TE image (3.7 KB; generator `te_entrythumbflow_arm.py`, regenerate with `python3 te_entrythumbflow_arm.py`), machine `ARM` (`0x1c0`), `AddressOfEntryPoint` `0x1001` with the Thumb bit set, one `.text` holding a Thumb `movs r0,#7; bx lr` at `0x401000` followed by an A32 `bx lr` at `0x401004`; the same layout `loadimage_te::synthetic` builds in the crate tests | the entry-reachable Thumb context walk (`entrythumbflow`, default-on, DIV-153; `--option entrythumbflow off` restores the defect, where the Thumb entry decodes as A32). `tests/stages/kuna-entrythumbflow.xml` is the two-pass stage test; `kuna-console/tests/verify_te_image.rs` the e2e over the wider synthetic set |
| `arm_interwork_le32`, `arm_interwork_bl_first_le32` | synthetic stripped ARM32 ELFs (360 bytes each; generator `arm_interwork_le32.py`, regenerate with `python3 arm_interwork_le32.py`), no symbol table: an A32 entry at `0x2000000` runs `blx 0x2000040` (a Thumb `movs r0,#7; bx lr`) and then `bl 0x2000080` (an A32 `add r0,r0,#1; bx lr`), and the second image makes the same two calls in the other order | the `flowmode` paint (`listing/kuna_flowmode.rs`): the even entry proves A32 and the `blx` proves Thumb for its own target only. In the second image the `bl` is the first call, so under `flowmode on` it proves the A32 helper, which the walk had left in the Thumb the `blx` wrote. In the first (GH-780's layout) the `bl` follows a call and is proven only under `flowmode aftercall`, once the Thumb helper is proven to return. By default `armwalkmode` (`listing/kuna_armwalkmode.rs`) already decodes both helpers in their own mode during the walk, so the flowmode passes run with it off. `tests/stages/kuna-armwalkmode.xml` and `tests/stages/kuna-flowmode.xml` are the stage tests; `kuna-cli/tests/arm_interwork_cli.rs` builds the same layouts in several variants |
| `arm_funcmode_le32`, `arm_funcmode_nocall_le32`, `arm_funcmode_mapsyms_le32`, `arm_funcmode_sizes_le32` | synthetic ARM32 ELFs (552/552/608/552 bytes; generator `arm_funcmode_le32.py`, regenerate with `python3 arm_funcmode_le32.py`) on the `arm_interwork_le32` layout plus STT_FUNC symbols `entry` (0x2000000), `thumb_helper` (0x2000041) and `arm_helper` (0x2000080): the first is GH-842's image, the second replaces the `blx` with a `nop`, the third adds `$a`/`$t`/`$a` mapping symbols, the fourth sizes `entry` past the Thumb symbol and `arm_helper` at 0 | the `armfuncmode` paint (`loader/kuna_armfuncmode.rs`): A32 over the even `arm_helper` symbol's size stops the Thumb mode of `thumb_helper` from reaching it (an extent is cut at the next function symbol, a size-0 symbol is skipped); the mapping-symbol image is left to `arm_markers`. `tests/stages/kuna-armfuncmode.xml` is the stage test |
| `arm_funcmode_helper_o2_le32.so` | 1.2 KB stripped armel shared object from `arm_funcmode_helper_thumb.c` (`-mthumb`), `arm_funcmode_helper_arm.c` (`-marm`) and `arm_funcmode_helper_thumb2.c` (`-mthumb`): `clang --target=armv7a-linux-gnueabihf -O2 -fPIC -c` each, `rust-lld -flavor gnu -shared -Bsymbolic`, `llvm-strip --strip-all`; SHA-256 `df00287a165f3f2706e226a079a28e37562a19f8e86830c9f79d3658df441c0e`. The A32 export `a_func` calls the unsymbolized A32 static `s_static` at `0x1020c` with `bl` | `armfuncmode`: a direct A32 branch target before the next function symbol stays A32 (`a32_reach`); `tests/stages/kuna-armfuncmode.xml` pass 10 and `kuna-cli/tests/arm_interwork_cli.rs` |
| `arm_funcmode_noreturn_le32.so`, `arm_funcmode_stackprot_le32.so` | stripped armel shared objects from `arm_funcmode_noreturn.c` and `arm_funcmode_stackprot.c` (`clang --target=armv7a-linux-gnueabihf -O2 -fPIC -c`, the second with `-fstack-protector-all`; `rust-lld -flavor gnu -shared -Bsymbolic`; `llvm-strip --strip-all`; SHA-256 `96dee121533847d70956dbdd731383b99f97705a439b42ba5b53efd33f737f63` and `46bd975d3a6696ef94ae343b8af3b7409dc505469af68fbd351ec25f4feb3748`). The A32 export calls an unsymbolized A32 helper that ends in a call to `abort` / `__stack_chk_fail`, and an unsymbolized Thumb `t_help` follows it | `armfuncmode`: a run of `a32_reach` ends at a call that never returns, and adds nothing when it meets no stop, so `t_help` keeps Thumb; `tests/stages/kuna-armfuncmode.xml` passes 11/12. In the xref walk the stack-protected image's calls to `__stack_chk_fail` end fall-through, and its `sink` stub at `0x10480`, which `t_last`'s Thumb paint reaches, decodes in the A32 a `blx` wrote at the stub below it; `kuna-console/tests/verify_xref_walkmode.rs` |
| `arm_funcmode_pool_le32` | synthetic ARM32 ELF (604 bytes; generator `arm_funcmode_pool_le32.py`) whose A32 `a_func` loads `0x0A000000` from its literal pool, a word shaped like an A32 `b`, followed by an unsymbolized Thumb `t_s` | `armfuncmode`: words a PC-relative `ldr` loads are data, so `t_s` keeps Thumb; stage pass 13 |
| `arm_walkmode_mapsyms_le32` | synthetic ARM32 ELF (580 bytes; generator `arm_walkmode_mapsyms_le32.py`) with `$t`/`$d`/`$a` mapping symbols: the Thumb `t_caller` ends in `bl t_fail` (which returns, so nothing marks it no-return) and falls through into a `$d` pool word that reads as a Thumb `b 0x02000048`, inside the A32 `a_func` at `0x02000040` | the carrying xref walk (`listing/kuna_walkcontext.rs`) decodes an edge into a span a mapping symbol states in that span's mode, so `a_func`'s `beq` at `0x02000048` and `b` at `0x02000054` stay A32 rows. `kuna-console/tests/verify_xref_walkmode.rs` |
| `arm_interwork_stubs_o0_le32`, `arm_interwork_stubs_o2_le32` | 4.9 KB stripped armel shared objects built from `arm_interwork_stubs_le32.c` at `-O0` and `-O2` (`arm-linux-gnueabi-gcc -fPIC -shared -nostdlib -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000 -Wl,--hash-style=gnu`, then `arm-linux-gnueabi-strip`; Debian gcc 14.2.0, binutils 2.44, SHA-256 `4094cfb9b27d2222e7c0db6fb499fa3f2576081e281c022185df1b11a5429e9a` and `287921c183c3d94b5339b4b37070b2ed9eb22e8101ced8e09e8a81c54dbe0622`), `.dynsym` only: every exported function has an even address, the exported Thumb functions are A32 `ldr ip,[pc,#4]; add ip,ip,pc; bx ip` linker stubs, `t_ptr_only` is reached only through a pointer table, and A32 helpers sit between the Thumb functions | `flowmode` on an image no symbol paints (`listing/kuna_flowmode.rs`): under `aftercall` the even export `arm_export`, which calls three functions that return, proves itself A32 over the Thumb a `blx` below it wrote; by default and under `on` it keeps the walk's decode. The pointer-only `t_ptr_only` keeps the Thumb the walk gives it. In the xref walk the even exports decode as A32 and `t_ptr_only` in the Thumb the `blx` to `t_called` wrote. `kuna-cli/tests/arm_interwork_cli.rs`, `kuna-console/tests/verify_xref_walkmode.rs` |
| `arm_static_thumb_so_o0_le32`, `arm_static_thumb_so_o2_le32` | 4.8 KB stripped armel shared objects built from `arm_static_thumb_so_le32.c` at `-O0` and `-O2` (three objects, `-DPART=1` and `3` with `-mthumb`, `-DPART=2` with `-marm`, each `arm-linux-gnueabi-gcc -fPIC -march=armv7-a -c`; linked `-fPIC -shared -nostdlib -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000 -Wl,--hash-style=gnu`, then `arm-linux-gnueabi-strip -s`; Debian gcc 14.2.0, binutils 2.44, SHA-256 `c9af786bf78a75ff33b0239f36993493270b958e35c3f4bceb7a03cd2c4f45b5` and `58c32dfa2019329c3a163e35c56210178c685bef62dd46814d9572da9992dbc2`), `.dynsym` only: the Thumb export `thumb_first`, the A32 export `arm_export`, then the static Thumb `t_static` and `t_static2`, reached only through a pointer table, and the Thumb export `thumb_export` | an image whose Thumb export paints it is outside `flowmode` (`listing/kuna_flowmode.rs`), so the static Thumb functions after the A32 export keep the Thumb the first export's paint gives them. `kuna-cli/tests/arm_interwork_cli.rs` decompiles both statics in both |
| `arm_pointer_thumb_exe_le32` | 0.9 KB stripped static armel executable built from `arm_pointer_thumb_exe_le32.c` (`-DPART=1 -marm` and `-DPART=2 -mthumb`, each `arm-linux-gnueabi-gcc -O0 -march=armv7-a -fno-pic -c`; linked `-nostdlib -static -no-pie -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000`, then `arm-linux-gnueabi-strip -s`; SHA-256 `557839f929410415a44da6c7a6dd0ebdf877376ca0f514df923c0f9f9a235be0`): an A32 `_start` at `0x100d8` calls the Thumb `t0` at `0x1013c` through `blx`, and reaches the Thumb `t_ptr` at `0x10172` only through a pointer table | code nothing proves is never painted by `flowmode` (`listing/kuna_flowmode.rs`), and no flow carries `armwalkmode`'s mode to it: `t_ptr` decodes in the Thumb the `blx` wrote from `t0` onwards. `kuna-cli/tests/arm_interwork_cli.rs`, `tests/stages/kuna-armwalkmode.xml` pass 4, `kuna-console/tests/verify_xref_walkmode.rs` |
| `arm_noreturn_fallthrough_thumb_le32`, `arm_noreturn_fallthrough_arm_le32` | 5.3 KB stripped armel shared objects built from `arm_noreturn_fallthrough_le32.c` (`-DPART=1,2,4` with `-mthumb` and `-DPART=3` with `-marm` for the first, linked in that part order 1,2,3,4; `-DPART=5,6` with `-marm` and `-DPART=7,4` with `-mthumb` for the second, linked 5,6,7,4; each `arm-linux-gnueabi-gcc -O2 -fPIC -march=armv7-a -c`; linked `-shared -march=armv7-a -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000 -Wl,--hash-style=gnu`, then `arm-linux-gnueabi-strip -s`; Debian gcc 14.2.0, binutils 2.44, SHA-256 `a7a26cd8a13a9be6f2e52af1bee4602a31beea18d7d860a986975abc64a9883f` and `32df9fa303dead4ba85e862e854a1429ecc654c8f7e13e4c6fe19b7a3a77ef2d`): a function ending in a call to the `noreturn` `fatal`, followed by a function of the other mode that only a `blx` reaches, the A32 `arm_hidden` at `0x4bc` after the Thumb `thumb_last`, and the Thumb `thumb_hidden` at `0x4a4` after the A32 `arm_last` | a call that never returns is not followed into the next function, so each keeps the mode its `blx` gives it, alone and in `decompile-all`. `kuna-cli/tests/arm_interwork_cli.rs` |
| `arm_noreturn_site_le32` | 5.3 KB stripped armel shared object built from `arm_noreturn_site_le32.c` (`-DPART=1` and `3` with `-marm`, `3` also with `-fno-inline`, `-DPART=2` and `4` with `-mthumb`, each `arm-linux-gnueabi-gcc -O2 -fPIC -march=armv7-a -c`; linked 1,2,3,4 with `-shared -march=armv7-a -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000 -Wl,--hash-style=gnu`, then `arm-linux-gnueabi-strip -s`; Debian gcc 14.2.0, binutils 2.44, SHA-256 `c832480ef0f57ab580941f67d670a91c05601e37c9f1325eaf74200403cbcbd9`), `.dynsym` only: the A32 exports `api` and `api2`, the Thumb `th_helper` and `t2`, the A32 `report_bad` and `a_last` at `0x50c`, which calls `report_bad` (it returns) and then `__builtin_unreachable()`, and the Thumb `u` at `0x524`, called only from `t2` | a call whose callee returns but which does not return at its site: `flowmode on` proves nothing after it, so `u` keeps the Thumb decode the walk gives it, alone and in `decompile-all`. `kuna-cli/tests/arm_interwork_cli.rs` |
| `arm_exception_end_le32` | 5.3 KB stripped armel shared object built from `arm_exception_end_le32.c` (`-DPART=1`, `2` and `4` with `-marm`, `-DPART=3` and `5` with `-mthumb`, each `arm-linux-gnueabi-gcc -O0 -fPIC -march=armv7-a -c`; linked 1,2,3,4,5 with `-shared -march=armv7-a -Wl,-z,max-page-size=0x1000 -Wl,-z,common-page-size=0x1000 -Wl,--hash-style=gnu`, then `arm-linux-gnueabi-strip -s`; Debian gcc 14.2.0, binutils 2.44, SHA-256 `86906d13431ac65fa5d39ea03cc93521e212956c92698ebd5a6b9a150d9fc0dc`), `.dynsym` only: the A32 export `api2`, which calls `puts` and then the static Thumb `u` and `v` with `blx`; the A32 export `my_exit`, which ends in `svc #0` and `__builtin_unreachable()`, followed by `u` at `0x510`; and the A32 export `my_trap`, which ends in `bkpt #1` and `__builtin_unreachable()`, followed by its literal pool and `v` at `0x56c` | an exception-generating instruction the compiler emits nothing after: `flowmode` never proves the instruction after a user-defined p-code operation, so `u` and `v` keep the Thumb decode the walk gives them under every value, alone and in `decompile-all`. `kuna-cli/tests/arm_interwork_cli.rs` |
| `arm_unsized_export_le32` | 5.2 KB stripped armel shared object built from `arm_unsized_export_le32.c` (`-DPART=1,3` with `-mthumb`, `-DPART=2` with `-marm`, each `arm-linux-gnueabi-gcc -O2 -fPIC -march=armv7-a -c`; linked 1,2,3 as above, then `arm-linux-gnueabi-strip -s`; SHA-256 `959350e06e8b801eb02b34d459f1fd873c772725a8f2fc4ea51c45b8b746fbac`): the Thumb export `thumb_first`, the A32 assembly export `asm_nosz` with no `.size`, then the static Thumb `tsum` at `0x410` and `tpop` at `0x430` | an A32 symbol with no size paints nothing over the static Thumb code after it, so both statics decompile in `decompile-all`. `kuna-cli/tests/arm_interwork_cli.rs` |
| `armderef_arm_le32` | 1.8 KB static A32 executable with a `.got`, built from `armderef_arm_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc`: `-DPART=1` with `-O2 -marm -march=armv7-a -fPIC`, `-DPART=2` with `-O2 -marm -march=armv6 -fno-pic`, linked `-nostdlib -static -no-pie`; commands in the source; SHA-256 `0fa6146b0a6de7d6b38d91688fa883ba19d3426121b6eb3b0ce1149e4cb4e564`), not stripped | **Accesses through a held address** (`armderef`, `listing/kuna_picpool.rs`; e2e `kuna-console/tests/verify_armderef.rs`, `tests/stages/kuna-armderef.xml`). `pic_read`@`0x10098`, `pic_write`@`0x100cc` and `pic_keep`@`0x100f0` load `g_cfg`@`0x111d8` and `g_tab`@`0x11198` from their GOT slots (`ldr rX,[r3,r2]`) and read and write them at constant offsets, `pic_keep` after a `bl` from r4; `abs_read`@`0x1011c`, `abs_write`@`0x1012c` and `_start`@`0x10158` (ARMv6, no `movw`/`movt`) load `g_cfg` from a literal-pool word, `abs_write` into r5 across two calls |
| `armv4t_thumb_pe.exe` | project-authored ARMv4T Thumb PE32 image from `armv4t_thumb_pe.s` | PE machine `0x01c2` architecture recovery, odd Thumb entry normalization, container-derived `TMode=1`, explicit `--target` compatibility checks, and ARM/Thumb CLI override behavior |
| `armveneeralias_le32` | 1.7 KB ARM32 shared object built from `armveneeralias_le32.s` (`clang --target=armv7a-linux-gnueabihf -c` + `ld.lld -shared`, LLD 14.0.0, SHA-256 `5e1e6da0a68538079ea4caa6f222ace0b11555bdd5b1ebe65fdd1d128d9fe746`): the exported `answer` shares its address with the local ARM veneer name `__answer_from_arm`, which `.symtab` lists first, and a Thumb `caller` reaches `answer` through the PLT | ELF names that share an address: the loader keeps the later ones as aliases (`ObjectLoadImage::func_symbol_aliases`), so `answer` selects the veneer's body instead of its PLT stub while the reported name stays `__answer_from_arm`. `tests/stages/kuna-elfaliasnames.xml` is the stage test; `kuna-cli/tests/elf_symbol_aliases.rs` covers the synthetic linked/relocatable matrix built by `arm_aliases.rs` |
| `elfaliasclash_x86_64` | 16 KB dynamic x86-64 PIE built from `elfaliasclash_x86_64.c` + `elfaliasclash_b_x86_64.c` (`gcc -O1`, Ubuntu gcc 11.4.0, SHA-256 `3b99d2b6ec4ad89d8301c41ac0973eee8132ca6f748b10a55f0b361e9cf926a3`): `shared` is both a global alias of `twin` (same address) and a static function of its own | a same-address alias spelled like another function's own name never takes that name over: `shared` still selects the static function at `0x1155`. `tests/stages/kuna-elfaliasnames.xml` and `kuna-cli/tests/elf_symbol_aliases.rs` |
| `et_rel_status_arm.o` | project-authored ARM32 **ET_REL** object from `et_rel_status_arm.s` | architecture-specific `R_ARM_CALL`/data relocation application and return recovery when a status value is both returned on the normal path and passed to an explicit no-return call on a terminal guard-failure path; `status_caller` consumes the recovered result |
| `et_rel_status_aarch64.o` | project-authored AArch64 **ET_REL** object from `et_rel_status_aarch64.s` | `R_AARCH64_CALL26`, page/low-12 relocation application, and the same status-return/no-return-path recovery shape on the 64-bit ABI; `status_caller` consumes the recovered result |
| `et_rel_calls_sparc.o` | project-authored 32-bit SPARC **ET_REL** object from `et_rel_calls_sparc.s` | `R_SPARC_WDISP30` calls to a local function and an undefined extern, and `R_SPARC_HI22`/`R_SPARC_LO10` pairs addressing a `.data` global and a `.rodata` literal (`kuna-console/tests/verify_et_rel_sparc_calls.rs`) |
| `entry_selectors_x86_64.o` | synthetic x86-64 **ET_REL** object produced from `entry_selectors_{a,b}_x86_64.s` | relocatable-object entry selection: two local `STT_FUNC` definitions share the name `duplicate_local` and raw offset zero but live in distinct `.text.selector_a` / `.text.selector_b` sections, so name and bare-offset selection must report both candidates while a section-qualified selector is exact |
| `fauxware` | classic non-PIE x86-64, not stripped (the angr `fauxware` sample) | `.plt` classic stubs (`FF 25` rip-rel), `.symtab` defined functions; `.eh_frame` FDE starts (`s1_entry`: 7 FDE starts incl. `_start`/`main`/`register_tm_clones`) |
| `cet_pie_x86_64` | PIE x86-64 with CET (`.plt.sec`) | `endbr64; FF 25` CET stubs, naming at the `.plt.sec` call target |
| `dataptrs_so_x86_64.so` | 14 KB x86-64 shared object built from `dataptrs_so.c` (`gcc -O2 -shared -fPIC -nostdlib -Wl,--build-id=none`, Ubuntu gcc 11.4.0, SHA-256 `20623345ed5635c5c28fee150a14d205919c2d82a630bda76f1895116a648eae`; `.provenance` beside it): a table of an exported and a static function, a string pointer, and the table's `.got` slot | data-held pointers from every dynamic relocation kind: `R_X86_64_64` against the preemptible `audit_target`, `R_X86_64_RELATIVE` for the static and the string, `R_X86_64_GLOB_DAT` for the data symbol. `loader/kuna_dataptrs/tests.rs` and `kuna-cli/tests/xrefs_data_refs_cli.rs` |
| `dataptrs_textptr_i386.exe` | 2 KB i386 PE assembled from `dataptrs_textptr.s` (`clang -target i686-pc-windows-msvc`, `rust-lld -flavor link /brepro /dynamicbase`, clang 14.0.0 + LLD 20.1.8, SHA-256 `e4f447d1ba243b22b96f12a22c55c9dcec5476effb338aab3320e5b9034fce66`; `.provenance` beside it): relocated `push`/`mov`/`jmp` operands in `.text`, and a `.text` pointer table five bytes after the `mov` that loads the same function | an x86 instruction operand is the instruction's row, a word past the instruction is still a pointer row. `kuna-cli/tests/xrefs_data_refs_cli.rs` |
| `stripped_dynamic_x86_64` | PIE x86-64, `.symtab` stripped (only `.dynsym`) | PLT resolution with no `.symtab` (dynsym/rela.plt only); entry discovery (`s1_entry`): `e_entry`=0x1160, `DT_INIT`=0x1000, `DT_FINI`=0x1464, INIT/FINI_ARRAY ptrs, `_start`→`main` idiom → 0x1405, `.eh_frame` FDE starts — `sub_1405` (main) decompiles without `--addr` |
| `lazyfuncs_tail_mips32_be` | 1.1 KB stripped static MIPS32 big-endian executable from `lazyfuncs_tail_mips32_be.c` (`mipsel-linux-gnu-gcc -EB -O2 -fno-pic -mno-abicalls -nostdlib -static -fno-toplevel-reorder -Wl,--build-id=none`, then `strip --strip-all`; Ubuntu gcc 10.3.0, binutils 2.38, SHA-256 `07bd736e461c385ae582de5404e4a611ec4425129e6fb5cb2c2f15f54810e658`): `__start` at `0x400110` calls `f` at `0x400184`, which tail-branches (`j`) to `g` at `0x40018c`, a `long long` sign extension returned in `v0:v1` | `lazyfuncs`: `bejoin evidence` reads `f`'s `j` to the parked entry `g` as the tail call it is at a Function and takes `g`'s verdict, so `__start` joins `f`'s pair `v0:v1` high word first with the option on and off. `tests/cli/lazyfuncs-keeps-bejoin-tail-verdict.json` |
| `cpp_mangled_x86_64` | non-PIE x86-64 C++, not stripped | symbol demangling (`s1_demangle`): a defined `.symtab` C++ method `_ZN3foo3Bar3bazEi` must surface name-only as `foo::Bar::baz` |
| `msvc_rtti_x64.exe` / `msvc_rtti_x86.exe` | linked Windows PE (PE32+/x86-64 and PE32/x86), polymorphic C++ (`Shape` base + `Box` derived, virtual method), source `msvc_rtti.cpp` | MSVC RTTI / vftable class-name recovery (`s1_rtti`, `--option rtti on`): the `CompleteObjectLocator` → RTTI3/2/1 → RTTI0 graph in `.rdata`/`.data` recovers `Box`/`Shape` + labels `Box::vftable` / `<Class>::RTTI_Type_Descriptor` / `Box::RTTI_Complete_Object_Locator`. Exercises BOTH the x64 IBO32 image-base-relative ref path (name offset 16) and the x86 raw-VA path (name offset 8). VMAs pinned below |
| `userentry_pe_x86_64.exe`, `userentry_pe_i386.exe` | 6 KB PE32+/x86-64 and PE32/i386 console programs, not stripped, assembled from the `.s` file beside each, whose head gives the two commands (mingw-w64 gcc 15, GNU ld 2.45; SHA-256 `c5394fa006cb54cc43b2edc354657b2bc25d62fbfadee19ac5b2b1556f8a7600` and `bb19086056f21c6b3be23fc43088c32c6368ce42f9e565e3cdc1aca17dcf9e4a`). The COFF symbol table names `main`, `wmain` and `WinMain` (`_main` and `_WinMain@16` on i386) and a startup that calls them. x86-64 `main` calls `probe`, which reads no argument but may jump through a pointer, with its own arguments still in their registers, and then `bump` with a pointer in rcx; `wmain` hands argc and argv to `count` the same way; `WinMain` stores hInstance in a zeroed record on its frame and passes the record on | The declarations a PE names its entry functions by (`entrymainproto`): `tests/stages/kuna-entrymainproto.xml`, `kuna-console/tests/verify_entrymainproto.rs` |
| `entrycalls_pe_x86_64.exe`, `entrycalls_pe_i386.exe` | 6 KB PE32+/x86-64 and PE32/i386 console programs, not stripped, assembled from the `.s` file beside each, whose head gives the two commands (mingw-w64 gcc 15, GNU ld 2.45; SHA-256 `7ba531fb26fa5d4796e256f174a35e8f564257007d739d457ab5a523f4dc6344` and `9f495b60f6bc0b353cce0e0541fa5f00790e2a07705f5cde45291dec1af3b928`). Each calls its own `main` again, with no argument, right after a call that has some; the startup passes it three (on i386 the last is pushed ahead of the call that fetches the one before). x86-64 `restart` ends in a jump to `main`, and `wmain` passes the register argc came in on whole. i386 `_thunks` calls a `__stdcall` and a `__fastcall` function, named by their decorated symbols, through jump thunks | The calls of a declared entry function (`entrymainproto`) and a thunk's convention (`thunknames`): `tests/stages/kuna-entrymainproto.xml` |
| `guimain_pe_i386.exe`, `guimain_dll_i386.dll` | 2 KB PE32/i386 GUI program and DLL, stripped, hand-assembled from the `.asm` beside each (nasm 2.15: `nasm -f bin -I . -o guimain_pe_i386.exe guimain_pe_i386.asm`, and the same for the DLL; SHA-256 `a89a0e16cc28e8da314ca60dcbc06cb989fd26aed07a782c28bd8754cab929a2` and `0745dfaa5eae621277dcff627f39ab3459ffb22a82aa2494ace1876b7d1c8d8c`). The program's startup builds its frame with a `_SEH_prolog`-style helper, calls `Sleep` on one path only, and calls `exit(WinMain(GetModuleHandleA(NULL), NULL, line, si.dwFlags & 1 ? si.wShowWindow : 10))` (`WinMain`@`0x401140`, `ret 0x10`) after `init_app(GetModuleHandleA(NULL), 0)`; the DLL's entry point hands its arguments to a hook through a data word, to `crt_init`@`0x4010c0` and to `DllMain`@`0x4010e0` (`ret 0xc`) and returns what `DllMain` returns | `WinMain` and `DllMain` named from the arguments the startup passes (`pemain`, `kuna_guimain.rs`): `tests/stages/kuna-guimain.xml`, `kuna-console/tests/verify_guimain.rs`, which patches out one fact at a time |
| `pe_cookiecheck_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `pe_cookiecheck_x86_64.py`, regenerate with `python3 pe_cookiecheck_x86_64.py`) whose `main` carries the MSVC `/GS` prologue and epilogue: it stores `__security_cookie ^ rsp` in its frame, sets `EAX` to zero, and calls `__security_check_cookie` (`cmp rcx,[cookie]; rol rcx,0x10; test cx,0xffff; ret`, whose failure path tail-jumps into a `mov ecx,2; int 0x29` `__fastfail` stub). The CRT startup is `crtmain_x86_64.py`'s, so `entrymainproto` gives `main` its argc/argv/envp prototype and its `RET` has a return value to lose | The return-register narrowing (`kuna_calleeretpreserves`, DIV-133): `sub_140001080(...); return 0;` instead of `return sub_140001080(v1);`. `tests/cli/main-returns-invented-cookie.json` is the CLI probe; the seam itself is pinned by `tests/stages/kuna-calleeretpreserves.xml` |
| `pe_double_score_return_x86_64.exe` | hand-assembled PE32+/x86-64 (3.5 KB; generator `pe_double_score_return_x86_64.py`) whose internal score function uses the authoritative `0x140003150`/`log@0x14000904f`/`cookie@0x140008140` VMAs, accumulates `log` in XMM6 through a loop and post-log volatile calls, divides it, copies it to XMM0, then calls a locked-void `/GS` checker. The cookie slot crosses the loop and the failure tail contains a nested call before `int 0x29` | Locked-void ABI-output preservation, including the loop-carried exact-cookie proof; the generator also carries both an ordinary callee and an exact cookie-shaped callee that really clobber XMM0 as negative controls. `tests/cli/declaring-double-score-return.json` promotes the unchanged two-assert `a-cc4fdb4b53b3` acceptance onto this in-repo twin, and `tests/stages/kuna-declaring-double-score-return.xml` pins the stage seam |
| `pe_void_cookie_multi_exit_x86_64.exe` | faithful 16 KB PE32+/x86-64 witness from RE challenge `68b94ba38fac2855fe6fbada` (`crackme1.exe`, SHA-256 `16512154b0c419b2e4b064dbabd4932251ec5e0e11e14302d86821dca1ade1f0`). `sub_1400012f0` has three constant-result exits converging through a shared `/GS` cookie call; the saved cookie crosses a nested multi-phi loop SCC before the epilogue cancel | the exact locked-void `/GS` call-site proof across a nested phi SCC and preservation of the caller's EAX constants. `tests/cli/void-cookie-check-prototype.json` pins the faithful acceptance |
| `pe_explicit_double_score_return_x86_64.exe` | refined variant of `pe_double_score_return_x86_64.exe` (3.5 KB; generator `pe_explicit_double_score_return_x86_64.py`) that round-trips XMM0's low dword through stack/XMM1 after the final double copy, forcing heritage to split the declared 8-byte return into two 4-byte cells without changing its value; it also exports `score` | Exact-cookie preservation of the adjacent `ContainsUnjustified` refinement cell, gated by the caller's locked declared output. `tests/cli/explicit-double-score-prototype.json` pins the three-prototype CLI path and `tests/stages/kuna-declaring-double-score-return.xml` carries locked-caller and option-off controls |
| `pe_chainedunwind_x86_64.exe`, `pe_chainedunwind_loop_x86_64.exe`, `pe_chainedunwind_plainft_x86_64.exe` | hand-assembled PE32+/x86-64 (2 KB each; generators `pe_chainedunwind*.py`, regenerate with `python3 <name>.py`) whose `.pdata` splits ONE logical function across two `RUNTIME_FUNCTION` records, the second carrying `UNWIND_INFO` with `UNW_FLAG_CHAININFO` | The chained-record entry skip (`pdatachained`, default-on, GH-403; `--option pdatachained off` restores the defect). The three differ only in what the primary's last instruction is, which is what decides the shape of the damage the bogus entry causes: a conditional branch (`} while ;`, invalid C), a loop latch (the decompile fails outright), and an ordinary fall-through (the second half of the function silently disappears). `kuna-console/tests/verify_pdatachained.rs` is the two-pass e2e over all three; `tests/cli/pe-chained-unwind-truncates-function.json` is the CLI probe. No Windows toolchain on this host, hence the byte-by-byte generators (same pattern as `crtmain_x86_64.py`) |
| `pe_rexthunk_x86_64.exe`, `pe_rexthunk_far_x86_64.exe`, `pe_rexthunk_reach_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB, 1.5 KB and 5.6 KB; generators `pe_rexthunk*.py`, regenerate with `python3 <name>.py`). `pe_rexthunk_x86_64.exe` has two imports, `KERNEL32.dll!InitializeSListHead` (IAT slot `0x140002050`) and `ExitProcess` (`0x140002058`): a wrapper at `0x140001030` that ends in the REX.W tail jump `48 ff 25` through the first slot (the MSVC `__scrt_initialize_type_info` shape), a bare `ff 25` linker thunk through the same slot at `0x140001040`, a function at `0x140001050` ending in `jmp qword ptr [rax+0x48]` (`48 ff 60 48`) directly followed by the bare `ExitProcess` thunk at `0x140001057`, and an entry calling all of them. `pe_rexthunk_far_x86_64.exe` is a contiguous three-thunk table at `0x140001020` whose IAT is at `0x180002060`, so each displacement's high byte is `40`, with no call to any thunk. `pe_rexthunk_reach_x86_64.exe` puts ten real thunks each directly after a function ending in `48 ff 60 48` and reaches each through one shape only: a `.rdata` or `.data` pointer, `mov rax, imm64; call rax`, a function table, a pointer inside `.text`, a `.pdata` record, an export, an `E9` stub, a pointer tail jump, or a short jump (`GetCurrentThreadId`, the one shape that is not counted); `0x140001170` and `0x140001150` end in a no-return call through an `imm64` and a `.text` pointer directly followed by another function | The REX-prefixed import-thunk rejection (`rexthunk`, default-on; `--option rexthunk off` restores the defect, an `InitializeSListHead` function at `0x140001038`, one byte into the wrapper's jump). The other thunks are the negatives: the `ExitProcess` thunk follows a `48` byte and keeps its name, and the call its no-return fact, because the entry calls it; the far table's `Sleep` and `ExitProcess` thunks follow a `40` byte and keep their names because the six bytes before each are the previous thunk; the reach fixture's thunks keep their names, and its two no-return calls stay `ExitProcess(0); // no-return` without absorbing the next function, because the image references each thunk. `kuna-console/tests/verify_rexthunk.rs` is the two-pass e2e; `tests/cli/pe-rex-tail-jump-phantom-thunk.json` is the CLI probe, and the two `pe-rex-tail-jump-option-off-*.json` probes check that `--option rexthunk off` reaches the loader from `decompile` and `decompile-all` |
| `pe_ordinal_i386.exe` | hand-assembled PE32/i386 (4.5 KB; generator `pe_ordinal_i386.py`) whose every import is by ordinal: `OLEAUT32.dll` #2 and #6 (IAT `0x401000`/`0x401004`), `WS2_32.dll` #23 and #115 (`0x401010`/`0x401014`), `MYLIB.dll` #7 (`0x401020`) and `OLEAUT32.dll` #9999 (`0x401028`); the entry at `0x401200` calls each slot through `call dword ptr [slot]` | PE import-by-ordinal naming (`peordinal`, default-on): the covered slots render `SysFreeString(SysAllocString(...))`, `socket(2,1,6)`, `WSAStartup(0x202,0)`, while `MYLIB_Ordinal_7` and `OLEAUT32_Ordinal_9999` keep the synthesized names; `--option peordinal off` restores `OLEAUT32_Ordinal_2` etc. `loader/kuna_peordinal.rs` has the unit test; `tests/cli/pe-ordinal-imports*.json` are the CLI probes |
| `pe_iatincode_readonly_i386.exe` | hand-assembled PE32/i386 (1 KB; generator `pe_iatincode_readonly_i386.py`) with two functions, import descriptors, INT, hint/name strings and three IAT slots all in one executable/read, non-writable section. The entry nests `GetModuleHandleA(0)` inside `VirtualAlloc(0x40, ...)`; the second function makes two distinguishable `GetDlgItemTextA` calls | external-reference identity outranks both `litpoolconst` and program-wide `readonly` folding. With `peimportcall off`, calls remain raw calls to their on-disk name RVAs; default/on and on+readonly preserve the exact nested named calls. `kuna-console/tests/verify_pe_import_readonly.rs` is the e2e and `tests/cli/pe-import-calls-become.json` is the promoted acceptance |
| `arraycoverwidth_x86_64` | project-authored non-PIE x86-64 ELF from `arraycoverwidth_x86_64.s` (`-nostdlib -Ttext=0x100000 -e vm`, 5 KB): two 16-byte stack banks zeroed with `movaps`, escaped to `sink` so nothing is dead, then swapped with the `movdqa/movdqa/movaps/movaps` quartet | the array-cover width render (`arraycoverwidth`, default-on; `--option arraycoverwidth off` restores the defect). It is the reduction of the crackmes.one `KataVM_L1` VM-interpreter witness whose sixteen-byte bank swap printed `v30[0] = v32[0];`, a one-byte lvalue for a sixteen-byte copy. `vm`@`0x100000`, `sink`@`0x100049`; the trailing `movzbl 0x3(%rsp)` is the genuine one-byte in-element read that must KEEP its `[3]` subscript. `tests/cli/16-byte-vm-state.json` is the CLI probe, `tests/stages/kuna-arraycoverwidth.xml` the two-pass stage test |
| `ptrarraydecl_x86_64` | project-authored x86-64 PIE ELF from `ptrarraydecl_x86_64.c` (`gcc -O2 -g -fno-stack-protector -fcf-protection=none -fno-inline`, 19 KB) whose DWARF types nest pointers with arrays: `get_row` returns `char (*)[16]`, `use_rows` keeps a `char (*)[16]` local and a `char (*[2])[16]` stack array, `get_names` returns `char *(*)[3]`, and `use_names` keeps the mirror `char *[2]` array of pointers | C declarator precedence in the declarations built around a name: the return type closes after the parameter list (`char (* get_row(int i))[16]`) and a local keeps its suffix after the name and array count (`char (*pair [2])[16];`). `use_names` is the negative control. `kuna-console/tests/verify_ptrarray_declarators.rs` is the end-to-end gate |
| `splitstorekeep_x86_64` | project-authored non-PIE x86-64 ELF from `splitstorekeep_x86_64.s` (`-nostdlib -no-pie -Wl,--build-id=none -Wl,-Ttext=0x100000 -e copy31`, 4.8 KB): `copy31`@`0x100000` copies 31 bytes of stack with four 8-byte moves at offsets 0, 8, 15 and 23, so the middle two overlap on byte 15; `copy32`@`0x100042` is the same shape at 32 bytes, where the four moves tile `[0,32)` and none of them overlaps; `sink`@`0x100084` | the refinement-split store mark (`kuna_splitstorekeep`, DIV-153): without it `copy31` emits only the head store and the tail store with the fifteen bytes between them never written. It is the reduction of the crackmes.one `0xJam3z-Medium` witness whose `sub_15dc` copied a 31-byte password buffer and lost bytes 8..22. `copy32` is the control: refinement never fires on it. `tests/cli/31-byte-buffer-copy.json` is the CLI probe, `tests/stages/kuna-splitstorekeep.xml` the stage test |
| `pe_subcommuteshift_x86_64.exe` | minimal PE32+ generated by `pe_subcommuteshift_x86_64.py`; its `.text` is the exact 9,024-byte `crackme_shroud.exe` `sub_1406fa160` bytechunk from `tests/stages/kuna-subcommuteshift.xml`, mapped at the original `0x1406fa160`, with virtual `.bss` covering `usage`@`0x1408f1c08` | the closure-grade `cancelling-byte-arithmetic-splits` acceptance. The cancellation fold joins the complete `"Usage: %s <password>\n"` initializer. The generator consumes the stage bytes rather than carrying an independent transcription, so the two regression layers cannot drift. |
| `checker_stack_aggregate_x86_64` | project-authored non-PIE x86-64 ELF with DWARF from `checker_stack_aggregate_x86_64.c` (`cc -g -O0 -nostdlib -no-pie -fno-stack-protector -Wl,--build-id=none -Wl,-e,_start ...`, 11 KB): `stack_aggregate` writes the two 4-byte halves of one declared 8-byte local, passes its address to `sink`, then reads the low half | the P9 scalar-piece declaration fallback. The address expression creates a constant-only HighVariable with the symbol's full width; it must not masquerade as the whole storage sibling that will declare the local. Before the fix both real halves were suppressed and the body used undeclared `local`; `tests/cli/checker-uses-stack-aggregate.json` and `tests/stages/re-checker-stack-aggregate.xml` cover the reduced RE-friction witness |
| `sharedslot_gap_pe_x86_64.obj` | 872-byte Windows x64 COFF object from `sharedslot_gap_pe_x86_64.c` (command in its header, Ubuntu clang 14.0.0), SHA-256 `7b7781dc8af573fba81c47db21a0af90c291354b0ccdc041f19fedd71ba06d63` | `gapped` leaves a `double` argument in xmm1 where it arrived and computes in xmm0 and xmm2 before a call that takes an `int`, that `double`, a pointer and an `int`; `tests/cli/a-pointer-behind-an-untouched-double-does-not-take-its-place.json` checks that the pointer does not print as the `double` |
| `stack_struct_adjacent_a64.o` | 1 KB AArch64 relocatable object from `stack_struct_adjacent.c` (`clang --target=aarch64-linux-gnu -O2 -fomit-frame-pointer -fno-asynchronous-unwind-tables -c`): `adjacent` passes the addresses of two adjacent locals, a `{short, short}` pair and an `int`, to two calls; one 8-byte store zeroes both and one 8-byte load reloads both | the `stackstruct` rule that one access never joins two addresses that each reach a call at their own start; `kuna-cli/tests/stack_struct.rs` |
| `constselectjump_x86_64` | project-authored non-PIE x86-64 ELF from `constselectjump_x86_64.s` (`-nostdlib -no-pie -Ttext=0x100000 -e csjmp`, 5 KB): `csjmp`@`0x100000` selects between two code addresses with `movabs`/`movabs`/`cmovz` and jumps through the register (`jmp *%r9`), the two arms at `0x100020` and `0x100030` returning `a1 + 1` and `a1 - 1` | the constant-select indirect-branch recovery (`constselectjump`, default off, carried by `--mode aggressive`; `--option constselectjump off` restores the defect, where the whole function is `(*v1)(); // jump-as-call` and neither arm is decoded). It is the reduction of the crackmes.one `5b52f6eb33c5d41c0b8ae55f` Mach-O `LOL` decoder at `0x10003c9e0`, whose entire nine-line body was the computed call over the two already-constant targets `0x10003ca26` / `0x10003cb26`. `tests/cli/conditional-indirect-branches-hide.json` is the CLI probe, `tests/stages/re-constselectjump.xml` the two-pass stage test |
| `segmentgap_i386` | hand-assembled i386 ELF (4.3 KB; generator `segmentgap_i386.py`, regenerate with `python3 segmentgap_i386.py`): one `R E` `PT_LOAD` `[0x8048000,0x8048014)` ending mid-page, an unmapped hole, then a `RW` `PT_LOAD` at `0x804a000` | the listing's end-of-mapped-memory clip (ungated -- a query, not a decode). It is the reduction of the crackmes.one `5ee1f28c33c5d449d91ae7c0` `keygenme` witness, whose `R E` segment stops at `0x80d1904`. Unfixed, `kuna disassemble 0x8048000 --addr --count 30` runs to `0x804803f` with twenty-two `ADD byte ptr [EAX],AL` rows read out of the loader's zero fill. The last mapped byte is a lone `0x00` on purpose: the `add [eax],al` the translator reads there STRADDLES the boundary and must list as `.byte`. `tests/cli/disassembly-fabricates-zero-byte.json` is the CLI probe, `kuna-cli/tests/disassemble_cli.rs` the e2e |
| `funcbound_cutoff_i386` | byte-identical 5,208-byte sectionless static i386 ELF from crackmes.one `trace_p` (provenance beside it): callback `0x8048820`, discovered next entry `0x80488a5`, overlapping junk branch target `0x80488de` | the `funcboundflow` effective-cutoff bookkeeping: targets at or beyond the same-space discovered boundary resolve to the missing-op halt, while in-extent missing ops keep their hard error. `kuna-console/tests/verify_funcbounds.rs` is the e2e and `tests/cli/success-report-callback-fails.json` is the promoted acceptance |
| `unsetarg_avx_pe_x86_64.obj` | 490-byte Windows x64 COFF object from `unsetarg_avx_pe_x86_64.s` (command in its header, Ubuntu clang 14.0.0), SHA-256 `646b0664059049f1e8a9f807731143ad933853513ffb84c9ef6ccbdb368bf235` | `odd` and `even` call each other, and `even` zeroes xmm2 with `vxorpd` while `odd` leaves a product there and an unset rdx; `tests/cli/a-callee-that-zeroes-a-register-with-vxorpd-does-not-take-it.json` checks that the call passes neither |
| `utf8prompt_x86_64` | project-authored non-PIE x86-64 ELF from `utf8prompt_x86_64.s` (`-nostdlib -no-pie -Wl,-Ttext=0x100000 -e prompt_user`, 9 KB): `prompt_user`@`0x100000` loads `prompt`@`0x101000` — `＿φ( °-°)/ so what was the magical keycombination? `, opening with U+FF3F, U+03C6 and two U+00B0 — then the ASCII-only control `plain`@`0x101038` | the UTF-8 reading of the string inventory's 1-byte width (`kuna strings --encoding utf8|all`, ungated — a report, not a decode). It is the reduction of the crackmes.one `6736b3a09b533b4c22bd2b9f` `no-standards` witness, whose prompt at `0x2000` was reported at `0x200c` with 43 of its 50 characters, `xrefs_count 0` and no functions, although `kuna xrefs --to 0x2000` found the entry routine's `LEA` all along. `plain` is the control: pure ASCII, so it must read identically under both. `tests/cli/utf-8-prompt-loses.json` is the CLI probe, `kuna-cli/tests/strings_cli.rs` the e2e |
| `coldentry_x86_64` | project-authored non-PIE x86-64 ELF from `coldentry_x86_64.s` (`gcc -nostdlib -static -no-pie -Wl,-Ttext=0x401000 -Wl,--build-id=none`, then `strip -s`, 9 KB): a `.cold` fragment FDE `[0x401000, 0x401018)` holding two `mov $n,%edi; call die; ud2` paths, `die`@`0x401020`, and `check`@`0x401030`, which enters the first path with `je 0x401000` and the second with `je 0x40100c`, both forced to `rel32` with `{disp32}` | the multi-entry cold-fragment entry recovery (`coldentry`, default-on; e2e `kuna-console/tests/verify_coldentry.rs`). Default lists `sub_40100c`; `--option coldentry off` restores the defect, where only the FDE start `sub_401000` is found. The reduction of Ubuntu 22.04 `/bin/bash`, whose cold region ahead of `main` holds 18 such second entries. Hand-written asm so the jumps are `rel32` and the fragment layout cannot drift |
| `codescalar_x86_64` | project-authored non-PIE x86-64 ELF from `codescalar_x86_64.s` (`-nostdlib -Wl,-Ttext=0x100000 -e codebyte`, 5 KB): `codebyte`@`0x100001` calls through `rbx` (`call *%rbx`) and stores the call's `al` back through the same register, `databyte`@`0x100016` is byte-for-byte the same function except that it calls `sink`@`0x100000` DIRECTLY | the `code`-pointee value-type guard (`codescalar`, default-on, DIV-138; `--option codescalar off` restores the defect, `void v1; // al` plus `v1 = (void)(*a0)();`). It is the reduction of the crackmes.one `5ab77f5f33c5d40ad448c834` `crkme.exe` INT3-detection stub at `0x44ac6b`. `databyte` is the control: nothing types its pointer `code *`, so it is identical in both passes. `tests/cli/decompiler-emits-void-scalar.json` is the CLI probe, `tests/stages/kuna-codescalar.xml` the two-pass stage test |
| `emptystrconst_x86_64` | project-authored stripped non-PIE x86-64 ELF from `emptystrconst_x86_64.c` (`gcc -O0 -no-pie -fno-builtin` then `strip`, 14 KB): `probe`@`0x401136` calls `strlen` three times, on a 64-byte blob `maze`@`0x402020` whose first row is zeroes, on `merged`@`0x402060` which is a GENUINE `""` stored as the leading NUL of `"Report bugs to: %s\n"`, and on `"Hi"` | the zero-character string-constant decline (`emptystrconst`, default-on; `--option emptystrconst off` restores the defect, where BOTH the blob and the real empty string print `strlen("")` on consecutive lines). It is the reduction of the crackmes.one `Sabloom Text 6.exe` witness whose 585-byte packed maze at `0x403550` printed `v16 = ""; v21 = "";`. Stripped on purpose: an unstripped build names `maze`/`merged` and never reaches `pushPtrCharConstant`. `tests/cli/binary-maze-pointer-becomes.json` is the CLI probe, `tests/stages/kuna-emptystrconst.xml` the two-pass stage test |
| `decodehalt_x86_64` | project-authored non-PIE x86-64 ELF from `decodehalt_x86_64.s` (`-nostdlib -no-pie -Wl,--build-id=none -Wl,-Ttext=0x100000 -e stub`, 9.6 KB): `stub`@`0x100000` is a self-decrypting stub - it XORs 0x20 bytes of `payload`@`0x101000` in place and transfers control there with `push $payload; pop %rbx; jmp *%rbx` - and the first byte of `payload` AT LOAD TIME is `0x06`, which is not an instruction in 64-bit mode | the decode-failure halt rendering (`kuna_decodehalt`, DIV-151; the defect was `switch(0x101000) { case 0x101000: return; }` with no warning anywhere). It is the reduction of the crackmes.one `5ab77f5c33c5d40ad448c65c` `Defender.exe` stub at `0x401746`, whose payload is ciphertext at load time for the same reason. The XOR loop is load-bearing: it is what the acceptance's `while (` clause reads, and it is why kuna cannot decode the jump target. `tests/cli/undecodable-encrypted-code-becomes.json` is the CLI probe, `tests/stages/kuna-decodehalt.xml` the stage test |
| `pe_pdata_arm64.exe` | hand-assembled ARM64 PE32+ (1.5 KB; generator `pe_pdata_arm64.py`) with four functions and four 8-byte ARM `{BeginAddress, UnwindData}` `.pdata` records | The machine-dependent `.pdata` record stride (ungated). Read at the x64 stride of 12 the 32-byte directory yields two entries, one of them only because record 0 sits at offset 0; at the ARM stride all four functions are discovered |
| `pdb_prog.exe` + `pdb_prog.pdb` (+ `pdb_prog_mismatch.pdb`) | x86-64 Windows PE built `-g -gcodeview` with its matching `.pdb`, source `pdb_prog.c` | PE PDB metadata recovery (`s1_pdb`, default-on since DIV-129): a stripped `FUN_<addr>` → its real name `pdb_demo_compute` from the PDB `S_PUB32`/`S_GPROC32` stream, gated by the GUID/age fingerprint check. The `.pdb` is vendored **beside** the `.exe` and the EXE's CodeView record names it, so the sidecar search finds it with no `kuna_pdb_path` (which still works for a `.pdb` kept elsewhere). `pdb_prog_mismatch.pdb` (a different content-hash GUID) drives the negative gate (mismatch → no rename), copied to the sidecar name in a scratch directory. VMA/GUID pinned below |
| `pdb_cpp.exe` + `pdb_cpp.pdb` | x86-64 Windows PE (2.5 KB) built from `pdb_cpp.cpp` as freestanding MSVC-ABI C++, with its matching `.pdb` | PDB C++ names: every function is named only by a decorated `S_PUB32` public (`??0Box@app@@QEAA@H@Z`), which the pass demangles into its namespace (`app::Box::Box`); the `??_G` scalar deleting destructor reads `app::Box::scalar_deleting_destructor`, and the two `operator delete` overloads (`0x140001030`, `0x140001040`) stay two listed functions. Recipe below |
| `importcall_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `importcall_pe_x86_64.py`) whose entry passes the exported `worker_proc` to `CreateThread` and closes the handle, both through KERNEL32 IAT slots | Ghidra mode's import-slot resolution: the ghidra-sim oracle answers each slot as Java does (a one-byte `<externrefsymbol>`, then the function from getExternalRef), and the call must print as the import and `worker_proc` by name (`kuna-ghidra/tests/ghidra_sim_e2e.rs`) |
| `callfixup_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `callfixup_pe_x86_64.py`) whose entry calls the exported `__chkstk`, then makes a Control Flow Guard virtual call through a read-only `__guard_dispatch_icall_fptr` slot holding the exported `_guard_dispatch_icall_nop` | Ghidra mode's call-fixups: with the host's `<inject>` tags both helper calls are replaced, and the guarded call prints as the virtual call it dispatches (`kuna-ghidra/tests/ghidra_sim_e2e.rs`) |
| `importslot_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `importslot_pe_x86_64.py`), SHA-256 `45981c45a00d1ec3979c0b85d3f2b4b3accec4ec794fcf66c4d9474e6cb53ad3`. It imports `terminate` (api-ms-win-crt-runtime), `__std_terminate` (vcruntime140) and `DefWindowProcW` (user32). The unbound IAT slots of the first two, at 0x140002000 and 0x140002018, hold their hint/name RVAs 0x2120 and 0x2130. Decoded, those bytes are `and [rcx],ah` and `xor [rcx],ah`, and a `c3` follows each address table. `jmp [slot]` thunks sit at 0x140001000 and 0x140001010. `guarded`@0x140001020 calls the `__std_terminate` thunk on a negative argument and otherwise returns `x + 1`, and `crash`@0x140001040 calls `terminate` through its slot when its argument is zero. `wndproc`@0x140001080 calls `DefWindowProcW` through its slot (0x140002030) with its four inputs unchanged | the callee-body probes never decode an import slot (`infra/architecture.rs (Architecture::kuna_is_import_slot)`), so `passthrough` gives neither thunk a parameter and `crash` calls `terminate()`, `__std_terminate` is on the PE no-return list, and the Win32 table's `DefWindowProcW` row gives `wndproc`'s call its four arguments; backs `tests/stages/kuna-importslot.xml` |
| `homeslot_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `homeslot_pe_x86_64.py`) whose entry stores the exported `worker_proc` into the home slot at entry `rsp+0x18` and passes the slot's address to the exported `consume` | Ghidra mode with a declared callee: the store survives `calleeprotostack` because the slot's address escapes (`kuna-ghidra/tests/ghidra_sim_e2e.rs`; the bytes also back `tests/stages/kuna-calleeprotostack-homeslot.xml`) |
| `homespill_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (2 KB; generator `homespill_pe_x86_64.py`, bytes from `llvm-mc -triple=x86_64` of the listing in its comments), no symbols: the entry at 0x140001000 calls 0x140001100, which spills `ecx`, `edx`, `r8d`, `r9b` to their home slots and passes the reloaded `r9b` fifth of nine arguments to the four-parameter 0x140001200; 0x140001300 spills two parameters and reads neither, 0x140001340 spills `edx` and `xmm0` and reads `edx`, 0x140001380 stores `rbx`, `r8` into `rcx`'s slot and a zeroed `r9`, 0x1400013c0 spills `rdx` and then keeps a local in that slot | Windows x64 home-slot spills are parameters (`p4_calls/kuna_homespill.rs`), and a `prototype` assertion that repeats the callee's own declaration changes only that call (`kuna-cli/tests/homespill_assert.rs`); the bytes also back `tests/stages/kuna-homespill-win64.xml` |
| `floatparam_retreg2_x86_64.o` | built from `floatparam_retreg2_x86_64.s` (`llvm-mc -triple=x86_64-linux-gnu -filetype=obj -o floatparam_retreg2_x86_64.o floatparam_retreg2_x86_64.s`, Ubuntu LLVM version 14.0.0), SHA-256 `11d6ddc587305b46bf768070d35e960f5b1749dc5531bfa592235758a86cde63` | x86-64 relocatable object, 560 bytes; `callee` (7 bytes) loads `eax` from `(%rdi)` and `xmm0` from `(%rsi)` and returns, `caller` calls it and converts the `xmm0` it hands back; a callee recovered returning in `eax` while its caller reads `xmm0`, read by `kuna-cli/tests/decompile_all_cli.rs` (`a_return_stated_in_another_register_is_not_reinterpreted`) |
| `indexedfloat_x86_64.o`, `indexedfloat_win64.obj`, `indexedfloat_a64.o`, `indexedfloat_armhf.o` | built from `indexedfloat.c` by Ubuntu clang 14.0.0 with `-O2 -fno-asynchronous-unwind-tables -c` and no target (x86-64 SysV), `--target=x86_64-pc-windows-msvc`, `--target=aarch64-linux-gnu` and `--target=armv7a-linux-gnueabihf -mfloat-abi=hard` respectively; SHA-256 `7e16a3f0b94428dbee532b153cb479e4ebaee81b99a2c303cbfb007a802d79a9`, `c10d4ef73277759a132f1e5050957b904c808bcd4e102dfed9ad796bdb3cbf66`, `0358d4b76adbd5e60a0309e6a80dee4fdc95ee9749aff9468449c7f93c87ed16`, `68d24dd3a9b7c413284881135b07fe7a8be5653e87f3b09e98b0130497f6a28b` | relocatable objects under 1 KB each; `at` and `mem` return a `float` loaded by index through a parameter (`movss xmm0,[rdi+rax*4]`, `ldr s0,[x0,w1,uxtw #2]`), `atd` a `double`, and `iat`/`upun2` an integer element in the general return register; the element pointer rule typed the float bases `unsigned int *` and the whole-binary run returned them as `unsigned int` (`atd` on hard-float ARM as a union over `unsigned long long *`), read by `kuna-cli/tests/decompile_all_cli.rs` (`an_element_returned_as_a_float_keeps_its_float_return`) |
| `pe_pdbinterior_x86_64.exe` + `pe_pdbinterior_x86_64.pdb` | hand-assembled PE32+/x86-64 (2.5 KB) and its matching sidecar PDB (8 KB, an MSF container with 512-byte blocks), both written by generator `pe_pdbinterior_x86_64.py` (regenerate with `python3 pe_pdbinterior_x86_64.py`; no toolchain). `_start` calls twenty `mov eax,imm ; mov edx,-1 ; cmp ; cmovnz ; ret` helpers `pick_00`..`pick_19`; `cascade_leaf`@`0x1400011c0` (56 bytes) is called by nothing, has no `.pdata`, and only the PDB names it (`S_PUB32` + an `S_GPROC32` with its code length). `static_leaf`@`0x140001340` is the same code with only an `S_LPROC32` (no public); the public `handler_leaf`@`0x140001380` has a helper-shaped block after its last `ret` (`0x1400013a0`), `caller_leaf`@`0x1400013c0` only calls its inner routine (`0x1400013d0`), `noreturn_leaf`@`0x140001400` calls the public `abort`@`0x1400013f0` before its block (`0x140001410`), `indirect_leaf`@`0x140001440` and `fastfail_leaf`@`0x140001480` put a gap-walk block after a targetless call (an indirect `call [rip]` and `int 0x29`), `_start` calls both `called_leaf`@`0x1400014c0` and its interior `0x1400014d0`, and `pubinside_leaf`@`0x140001500` carries a second `S_PUB32` (`pub_inside`@`0x140001510`) at its interior; three more `S_LPROC32` records carry extents no body can have: `absurd_length`@`0x140001540` (length `0xfffffff0`), `past_text`@`0x140001548` (runs past `.text`'s end at `0x140001550`) and `in_rdata`@`0x140002008`. The CodeView record and the PDB info stream share GUID `414E554B-4450-4942-4E54-4552494F5231`, age 1 | `pdbinterior` (GH-468, the reduction of `ab_o2.exe`'s `cascade_switch`): with `aif strict` (the `auto`/aggressive default) the gap walk accepts `0x1400011d0`, the fall-through `mov eax,10 ; mov edx,-1` inside the leaf that matches the helpers' fingerprint, and `funcboundflow` cuts the `0x1000` case. `--option pdbinterior off` (or `pdb off`) shows `sub_1400011d0` and the truncated render; the default rejects it from the PDB procedure extent. The same walk finds `0x140001350` inside `static_leaf`; the `pdb` pass names `static_leaf` from its module-stream `S_LPROC32`, so the extent applies and the entry is rejected (with `pdb off` it is the code's only function and stays). It also finds `0x1400013a0`, `0x1400013d0`, `0x140001410`, `0x140001450` and `0x140001490`, which the default keeps because no procedure's own flow decodes them (the last three sit past a call it cannot prove returns); `0x1400014d0` stays because `_start` calls it, and `pub_inside`@`0x140001510` stays because its interior public blocks `pubinside_leaf`'s extent. The three impossible extents are never used and name no function, and a copy whose CodeView age is changed commits the `pdb off` inventory. e2e `kuna-console/tests/verify_pdbinterior.rs`, probes `tests/cli/pdb-leaf-interior-entry.json` and `tests/cli/pdb-interior-keeps-unreached-entries.json` |
| `cpp_noreturn_x86_64` | non-PIE x86-64 C++, not stripped (source `cpp_noreturn_x86_64.cpp`) | the **no-return × demangle cross-pass seam** (`s1_loader::noreturn` + `s1_demangle`): `.dynsym` carries the mangled no-return imports `_ZSt9terminatev` (demangled `std::terminate`) and `__cxa_throw`, both UND (`.dynsym` address 0) — their real FunctionSymbols are installed at the PLT stubs `_ZSt9terminatev@plt`=`0x401070`, `__cxa_throw@plt`=`0x4010a0`. The no-return scan emits those **stub addresses** under the raw names, so the commit resolves the *demangled* funcsym **by address** (`find_function_across_scopes`); a name lookup of the mangled string would miss. e2e: `fail()` (`_Z4failv`=`0x401196`, demangled `fail`) tail-calls `std::terminate()` → `void fail(void)` with the `Subroutine does not return` warning and no dead fall-through; `main`=`0x4011a3` |
| `eh_lsda_x86_64` | non-PIE x86-64 C++ try/catch, **`.symtab` stripped** (source `eh_lsda_x86_64.cpp`) | `.eh_frame` LSDA landing-pad discovery (`s1_entry::EhFrameLsdaPass`, gated `--option eh_frame_full on`, the GccExceptionAnalyzer full `.gcc_except_table` markup): the `zPLR` CIE's `L` augmentation points each FDE at its LSDA in `.gcc_except_table` (`may_throw`@`0x40218c`, `guarded`@`0x402198`); the call-site tables decode to landing pads `0x4012bf` (may_throw cleanup), `0x4012e2` (guarded catch dispatch), `0x401352`/`0x401366` (guarded cleanup) — all `endbr64`, all **mid-function** (reached only by the unwinder, so NOT FDE pcBegins; the FDE-start oracle misses them). e2e (`verify_eh_frame_full`): with `--option eh_frame_full on`, `0x4012e2` registers as `sub_4012e2` and decompiles by name; default-off it is absent (discovery byte-identical to FDE-pcBegin only). FDE pcBegins (function starts): `may_throw`=`0x401256`, `guarded`=`0x4012d6`, `main`=`0x40137a` |
| `noreturn_caughtloop_x86_64` | 10.8 KB static x86-64 ELF with symbols, built from `noreturn_caughtloop_x86_64.cpp`, compiled once with `-DLOOPS` and once without, and the C++ runtime stubs `noreturn_landingpad_rt.c` (recipe in the `.cpp`; Ubuntu clang 14.0.0 `--target=x86_64-linux-gnu -O2 -fno-pic -fexceptions`, GNU ld 2.38 `-static --eh-frame-hdr`), SHA-256 `01cc4e0baf8fe67ed2a280e2d23877c7db35d968fab82afed6f2b140deaaf24e` | an exception ends an endless loop and a caller goes on (`noreturn_propagate`): `run` (0x4010a0) and `run_drain` (0x4010c0) call the loops `pump` (0x401040) and `drain` (0x401060, with a cleanup pad) in a `try` block and return `seen + 7` and `seen + 8` after it; `idle` (0x4010e0) calls `spin` (0x401090) with nothing to catch. Read by `tests/stages/kuna-noreturnpads.xml` |
| `noreturn_caughtwrap_x86_64`, `noreturn_caughtwrap_x64.exe`, `noreturn_caughtwrap_x86.exe`, `noreturn_caughtwrap_mipsel.so`, `noreturn_caughtwrap_aarch64.so` | 3.7 KB static x86-64 ELF, 6.0 KB PE x64, 5.5 KB PE x86, and 5.4 KB MIPS32 and 7.0 KB AArch64 shared libraries, all with symbols, built from `noreturn_caughtwrap.cpp` in three parts (`PART` 1 to 3), with stubs for the C++ and SEH runtime (recipe in the `.cpp`; Ubuntu clang and lld 21.1.8, `-O1`, `clang-cl /O1 /EHs`), SHA-256 `7bbf9e65da728b48be0a26a4adbb8f7fe7070fb7c544ea0ed5bfd90df7bb1e53`, `cf468555b54d33ee675ad5d3f9e95e69577f367f16d6db40ca416c75cb243a6e`, `ecb59b35a57bb3d533097531bbe10b6c05fcd130e204acb3a1d0d30e2902a8e6`, `bd5c1797f4f4af632d7c558dde9345def91d5016ce4be1d47adf8c1d8dde9d75`, `7da0f3535b95d0a49ff12e965e507b3e9aff0b4aaf59d635e0b798294c3e7c36` | a caller goes on after an exception from an endless loop behind two wrappers, the inner of which can also exit (`run`, and `run_seh` with `__except`), or called directly (`run_loop`, `run_seh_loop`; through the GOT in the two libraries), or through a pointer (`run_ptr`), or after a Linux static key's jump (`run_key`, x86-64 ELF) (`noreturn_propagate`). Read by `tests/stages/kuna-noreturnpads.xml` |
| `noreturn_landingpad_x86_64` | 7.1 KB static x86-64 ELF with symbols, built from `noreturn_landingpad_x86_64.cpp` and the C++ runtime stubs `noreturn_landingpad_rt.c` (recipe in the `.cpp`; clang 22.1.2 `--target=x86_64-linux-gnu -O2 -fno-pic -fexceptions`, LLD 21.1.8 `-static --eh-frame-hdr`), SHA-256 `132cd7b1a9d04b0e45ccc7195a53d759188d2cd40ea60e24d36996e6a7858128` | exception resumption points (`noreturn_propagate/kuna_resume.rs`): each C++ function's FDE names its LSDA in `.gcc_except_table`. `caught` (0x4010b0) calls the throwing `raise_code` and its catch-all pad at 0x4010b6 returns 1; `caught_self` (0x4010d0) throws itself, so its pad (0x4010ee) follows `call __cxa_throw` and the listing decodes it as the call's fall-through; `caught_loop` (0x401040) calls `maybe_raise` in an endless loop and its pad (0x401059) follows the loop's jump, so no flow decodes it; `guarded` (0x401110) and `self_guarded` (0x401140) run `~Guard` in their pads and resume unwinding through `_Unwind_Resume`; `use_caught`, `use_caught_self` and `use_caught_loop` return 3, 4 and 5 after their calls. Read by `tests/stages/kuna-noreturnpads.xml` |
| `cppproto_x86_64` | non-PIE x86-64 C++ built `-O0 -g`, not stripped (source `cppproto_x86_64.cpp`) | the DWARF **C++ prototype** arm (`s1_dwarf::kuna_cppproto`, `--option cppproto`, default-on; e2e `verify_cppproto`). Every interesting function is a subprogram DEFINITION whose name is NOT on the definition DIE: `db::inner::scaled_add`@`0x401156` (namespace, `DW_AT_specification`), `Account::deposit`@`0x4011b2` (out-of-line member + artificial `this` typed by a `DW_TAG_class_type`), `Account::available`@`0x40120c` (`const` member -> `const Account *const`, the four-DIE qualifier chain that blew the type-mapper depth cap), `Account::bump`@`0x401232` (`const` member with a `DW_TAG_reference_type` parameter), `Account::make_id`@`0x401264` (`static` member, no artificial `this`). `maxof<int>`@`0x4014aa` / `maxof<double>`@`0x4014ca` DO carry their own `DW_AT_name`, but kuna files the demangled name as `maxof`, so only the ADDRESS-keyed prototype park reaches them. `probe_virtual_call`@`0x40127e` takes a `Shape *` (`void *` before the class arm) |
| `cppsig_x86_64.so` | x86-64 C++ **shared library**, `-O0 -fPIC -fno-inline`, then `strip --strip-all` (source `cppsig_x86_64.cpp`) | the DEMANGLED C++ **signature** arm (`s1_demangle::kuna_cppsig`, `--option cppsig off\|proven\|inferred`, default `proven`; e2e `verify_cppsig`). Fully stripped, so there is no DWARF and no `.symtab` — the exported `.dynsym` mangled names are the only signature source, which is the situation the feature exists for. One function per shape of the `this` decision: `sig::Account::Account` (ctor, `C1`/`C2`) and `sig::Account::~Account` (dtor, `D1`/`D2`) and `sig::Account::balance` (`_ZNK`, `const`) are PROVEN and recover `Account *this` at the default; `sig::Account::deposit` (plain member) and `sig::combine` (namespaced free function) are AMBIGUOUS and need `inferred`, which then gets both right (`this` on the member, none on the free function); `sig::Account::rate` (STATIC member) is the measured cost — refused by `proven`, given a spurious `this` by `inferred`. `sig_global` is an unqualified global (no `this` possible). `balance` also pins the return-type contract: `unsigned int` must survive the input-only prototype lock |
| `selfplt_x86_64.so` | 14 KB x86-64 **shared library** that calls its own export through its PLT stub, `gcc -O2 -shared -fPIC` (gcc 11.4) then `strip --strip-all` (source `selfplt_x86_64.c`, SHA-256 `a82d31bfe4f52948d89a4b635a86b464d2064ef292053ebc109045293239e44d`): default semantic interposition makes `bump_twice`/`bump_and_read` reach `bump` (0x1120) only through `bump@plt` (0x1050, GOT slot 0x4018) | `kuna xrefs --to bump` answering for the export over its own stub and slot (`XrefIndex::export_alias_class`, issue #1031) while `--to 0x1120`/`--to 0x1050` keep their by-address answers; e2e `kuna-cli/tests/xrefs_own_export_plt.rs`. `pltlocal`: `decompile-all` builds `bump_and_read`'s call at `bump`'s body and passes `bump(a0)`; `bump` is recovered `void`, which proves no return, so its own stub is unproven, in a project too (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_bindnow_x86_64.so` | 2.7 KB x86-64 **shared library**, `zig cc -O0 -fPIC -shared -Wl,-z,now` (zig 0.16.0) then `llvm-objcopy --strip-debug` (source `pltstub_bindnow_x86_64.c`, SHA-256 `e486c1f21909fec8afcb680c8ff466513516b8ecd2f9abd085baf4af6b36e687`): `call_it` (0x1400) calls its own export `export_it` (0x13d0) through `export_it@plt` (0x1430), and `-z now` makes its GOT slot (0x2578) read-only with the export's address | `pltlocal` stub decompiled at its own address: the stub is a tail call to `export_it`, not a copy of the export's body; decompiled alone, its export is stated by a decompile of the export by itself, which types its `printf` argument, so the stub prints the same signature alone (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_bfd_x86_64.so` | 6 KB x86-64 **shared library** from `pltstub_bindnow_x86_64.c`, `gcc -O2 -fPIC -shared -fcf-protection=full -Wl,-z,now -Wl,-z,noseparate-code` (gcc 11.4, GNU ld 2.38) then `strip --strip-all` (SHA-256 `a753a48b6c24de334fcc668c617bbc4906c1b3e942496eeab1a8b2d63de92a8b`): GNU ld puts `.plt.sec` ahead of `.text`, so `export_it@plt` (0x580) comes before `export_it` (0x660) and a callee-first `decompile-all` plans the stub first | the stub waits for its export to be filed and is decompiled again, so its tail call passes the export's statement with no warning (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_sweep_x86_64.so` | 6 KB x86-64 **shared library**, `gcc -O2 -fPIC -shared -fno-inline -fno-optimize-sibling-calls -fcf-protection=full -Wl,-z,now -Wl,-z,noseparate-code` (gcc 11.4, GNU ld 2.38) then `strip --strip-all` (source `pltstub_sweep_x86_64.c`, SHA-256 `c0b26776b1611c3fcaf874f7777836938c4596b659d3fd813cba207233c0f303`): `get_ab` (0x5c0) mints a four-field structure that `big` (0x600) supersedes, and `use_ab` (0x5e0) calls `get_ab` through `get_ab@plt` (0x4f0, `.plt.sec`) | the `structsynth` sweep forgets `get_ab`'s statement and decompiles the stub again only after `get_ab`, so the stub keeps `return get_ab(a0); // tail-call` (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_pair_aarch64.so` | 6 KB AArch64 **shared library**, `aarch64-linux-gnu-gcc -O2 -fPIC -shared -Wl,-z,now` (gcc 15.2 cross, GNU ld; source `pltstub_pair_aarch64.c`, command in its first comment, SHA-256 `d2c1eaf6c178105a019a197117a0b371420ab745be18f8f7dee255e36770ad60`): its export `mkpair` (0x660) returns a two-register struct in x0:x1, and `use_pair` (0x6a0) calls it through `mkpair@plt` (0x540) | nothing proves the export's recovered parameter list complete, so the stub is unproven (`gottailcall: unproven tail call: its export's recovered parameter list is not proven complete`) (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_bindnow_dwarf_x86_64.so` | 3.9 KB x86-64 **shared library** from `pltstub_bindnow_x86_64.c`, built by the zig command in its first comment with `-g -ffile-prefix-map=$PWD=.` added and without `-Wl,-S` or the strip (zig 0.16.0, run in this directory, SHA-256 `ab2170595ff1d0215dbac9a970bf6c0c20fa980eaf5a63ef9e190f7391222c5f`): the same code at the same addresses as `pltstub_bindnow_x86_64.so`, with DWARF that declares `int export_it(int x)` | a bound stub of an export whose prototype is declared passes its arguments and hands back its return, with no warning (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_ibt_x86_64.so`, `pltstub_bindnow_aarch64.so`, `pltstub_lazy_x86_64.so` | x86-64 CET (`-fcf-protection=full`, `.plt.sec`), AArch64 and x86-64 `-z lazy` **shared libraries** from one source (`pltstub_variants.c`, commands in its first comment; zig 0.16.0, SHA-256 `0618f1e613f73ff8174d1fde0b165cb3284942fd1b2e1d3c0c1d045af24d0fcd`, `f7abfbd474d1dcf9e7077a16c94c6315415286cbbb59eefe957084048991262c`, `dbcf284e4bf69fa924fc52e73e2258367b618182e10b9d43533e457d6a44114e`): `call_it` and `tail_it` reach `export_it` through its PLT stub (0x1550, 0x10490, 0x14c0) | the stub is a tail call to its export whether the image binds its slot at load or lazily (on AArch64 once `formatstring full` closes the export's `printf`), and a caller's tail call through the stub is kept; decompiled alone or in a project, the CET stub is declared `export_it_plt` (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_lazy_aarch64.so`, `pltstub_noplt_aarch64.so` | AArch64 `-z lazy` and AArch64 `-fno-plt` **shared libraries** from `pltstub_variants.c` (commands in its first comment; zig 0.16.0, SHA-256 `941749c746ca9aaec097eb6364520c70c6b362cbf9c287150d5c6006a87a736a`, `75bb175f7cf6a58da00c9f254c69fa0d4c2f306cd7cabe40e00f7cd4337818f6`): the lazy build reaches `export_it` (0x10454) through its stub (0x104d0), whose writable slot leads to the lazy resolver until the first call binds it; the `-fno-plt` build has no stub, and `export_it` (0x1041c) calls `printf` with `ldr x8,[x8,#slot]; blr x8`, leaving printf's own address in x8, the indirect-result register | the lazily bound stub is a tail call to its export, and printf, whose prototype returns in registers, takes no argument from x8 (`kuna-cli/tests/pltlocal_cli.rs`) |
| `hiddenret_import_aarch64.so` | 4 KB AArch64 **shared library**, `zig cc -target aarch64-linux-gnu -O2 -g -ffile-prefix-map=$PWD=. -fPIC -shared -nostdlib -fno-sanitize=undefined -o hiddenret_import_aarch64.so hiddenret_import_aarch64.c` in this directory (zig 0.16.0; the same command is the first comment of the source `hiddenret_import_aarch64.c`; `-ffile-prefix-map` keeps the build directory out of the DWARF, so any directory gives the same bytes; SHA-256 `bdb5aa348ee3f7b337a0d3fcd18deb5a01bc82d33318328920c1e7ed81b24892`): `use_big` (0x10314) points x8 at a stack buffer (`add x8, sp, #0x8`) and calls the import `make_big` through its PLT stub (`bl make_big@plt`), so no body in the image settles x8 | With `--assert 'prototype make_big struct big make_big(int n, ...)'` AAPCS64 returns the 24-byte struct through the buffer x8 points at, so the call keeps it, `make_big(&v1,2,x,x + 1);`; with `long make_big(int n, ...)` the callee returns in x0 and x8 is no argument, `make_big(2,x,x + 1);` (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_stack_x86_64.so` | 2.8 KB x86-64 **shared library**, `zig cc -O0 -fPIC -shared -Wl,-z,now` (zig 0.16.0; source `pltstub_stack_x86_64.c`, run the command in its first comment in this directory, SHA-256 `80596bcd66cb9231d74a20df9a05c37da2460545fc33ed930aabce8fa494e191`): its export `export_stack` (0x13d0) takes seven integers, the seventh on the stack, and `call_stack` (0x1420) calls it through `export_stack@plt` (0x1470), which forwards the stack argument untouched | the seventh argument is on the stack, and `passthrough` proves only a list of registers complete, so the stub is unproven (`gottailcall: unproven tail call: its export's recovered parameter list is not proven complete`), and passes six of its seven arguments with that warning (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_void_x86_64.so` | 2.7 KB x86-64 **shared library**, `zig cc -O0 -fPIC -shared -Wl,-z,now` (zig 0.16.0; source `pltstub_void_x86_64.c`, run the command in its first comment in this directory, SHA-256 `eb967ce4eaa2c77528a2f2430f55fb7d35cd871e800394400b83a50bd3de3741`): its export `tick` (0x13b0) takes and returns nothing, and `call_tick` (0x13d0) calls it through `tick@plt` (0x13f0) | `protoorder` states no `void(void)` recovery, so nothing states the export's prototype and the stub is unproven (`gottailcall: unproven tail call: ...`) (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_leaf_x86_64.so` | 3.0 KB x86-64 **shared library**, built by the zig command in its first comment (zig 0.16.0; source `pltstub_leaf_x86_64.c`, run in this directory, SHA-256 `867625c6d6a2f494b59424ac159549b2fbf5d0284bdfa008808c5c0c6409b6fe`): `answer` (0x1500) returns 7 and calls nothing, `ask` (0x1510) takes nothing but calls `answer` through `answer@plt` (0x15d0), `half` (0x1520) reads only its `double` in `XMM0`, `first` (0x1530) only its stack argument, a 24-byte record, `shut` (0x1540) hands its argument register to `syscall` and reads it nowhere else, and `call_all` (0x1550) calls all five through their stubs (`ask@plt` 0x15e0, `half@plt` 0x15f0, `first@plt` 0x1600, `shut@plt` 0x1610) | only an export whose body proves it takes nothing gives its stub an empty list: `unsigned long answer_plt(void)` prints, as `answer` does, `ask`'s and `shut`'s stubs are unproven, and neither `half`'s nor `first`'s stub prints taking nothing (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_handed_x86_64.so` | 2.4 KB x86-64 **shared library**, built by the zig command in its first comment (zig 0.16.0; source `pltstub_handed_x86_64.c`, run in this directory, SHA-256 `b12b075fe0779aa5acd1d85fb84c59d39cd0d4179294d015d6e6ed08134aa892`): `mix` (0x1380) uses its `int` and hands its `double`, unread, in `XMM0` to the import `ext_scale` (`ext_scale@plt` 0x13e0), and `call_mix` (0x13a0) calls it through `mix@plt` (0x13d0) | a stub whose export's recovered list misses a register the export hands on is unproven: `mix` prints `int mix(int a0)` and `mix_plt`'s tail call says its list is unproven (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_ipra_x86_64.so` | 6.0 KB x86-64 **shared library**, built by the GCC command in its first comment (GCC 14.2.0, `x86_64-linux-musl-gcc`; source `pltstub_ipra_x86_64.c`, run in this directory, SHA-256 `0bf2e4b3594728ab1733367f79d1059da261d1af6e0ad40481b7a39b205b3ff1`): `fb` (0x4d0) reads its `double` in XMM0 after a call to the local `barrier`, which GCC knows leaves it alone (`-fipa-ra`), `fd` (0x4f0) reads `c` in RDX after it, and `fx` (0x520) and `fz` (0x540) call the local `helper` and read nothing past their lists after it; each is called through its stub (0x480, 0x470, 0x4a0, 0x490) | a stub whose export may read a register after a call that leaves it alone is unproven (`fb`, `fd`); `fz_plt` and `fx_plt` print (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_later_x86_64.so`, `pltstub_later_aarch64.so` | 5.9 KB x86-64 and 66 KB AArch64 **shared libraries**, built by the GCC commands in the first comment of their source (GCC 14.2.0, `x86_64-linux-musl-gcc` and `aarch64-linux-musl-gcc`; source `pltstub_later.c`, run in this directory, SHA-256 `566b58b6459ca75a4896a578fbc7e9269e712456dbf535294acdf6ff0dd16a41` and `72fa625796b9acf4f1758540ca2ae83d25ac9e7b5af8caae3d0644acfad9b650`): `l1` and `l3` keep `x` across a call to a local function that leaves it alone (`-fipa-ra`) and jump to `use@plt`, `l2` jumps to the local `suse`, `l4` calls `use@plt`, and `sy` hands `b` to the kernel after the call; each is called through its stub (x86-64 0x480, 0x460, 0x470, 0x450, 0x490; AArch64 0x450, 0x430, 0x440, 0x420, 0x460), and `use` through 0x440 and 0x410 | a stub whose export hands a register on, unread, after a call that returns is unproven; `use_plt` prints (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_sibstack_x86_64.so` | 5.7 KB x86-64 **shared library**, built by the GCC command in its first comment (GCC 14.2.0; source `pltstub_sibstack_x86_64.c`, run in this directory, SHA-256 `b78ffeeb35624f93cc0bea83f004ac05b3b9101d0baef5be4be5d7b13fe2e7b9`): `fs` (0x370) jumps to `g@plt` (0x350), handing on the stack argument `s` that `g` (0x360) reads; `call_fs` calls `fs` through `fs@plt` (0x340) | a stub whose export hands its stack on by a tail call to a callee not proven to read no stack argument is unproven (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_fmtloop_x86_64.so` | 3.5 KB x86-64 **shared library**, built by the zig command in its first comment (zig 0.16.0; source `pltstub_fmtloop_x86_64.c`, run in this directory, SHA-256 `f05616e4ea7acadedb799366557238fa72572ed5822cf48fe6ff88a6386e68f0`): `show` (0x1540) computes its `printf` format, a string's address plus 2, in its entry block and holds it across a branch, and `call_show` (0x1590) calls it through `show@plt` (0x15d0) | under `formatstring full` a stub decompiled alone takes what the format loop finds in its export: `show` and `show_plt` print `char *a0` alone, and with `call_show` in `decompile-all`; the load-time resolver alone finds no format here (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_alone_x86_64.so` | 2.4 KB x86-64 **shared library**, built by the zig command in its first comment (zig 0.16.0; source `pltstub_alone_x86_64.c`, run in this directory, SHA-256 `8a83bee2505761a192c6907e4b70580506d867a515b4189d02a0c641b7fd4846`): `length` (0x13b0) walks a list, `count` (0x13d0) jumps to it through `length@plt` (0x1400), and `call_count` (0x13e0) calls `count` through `count@plt` (0x1410) | decompiled alone, a stub prints what its export prints decompiled alone, on the text and `--json` paths: `count`'s argument and result come only from `length`'s contract, which `count`'s own decompile states first (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_dwarf_x86_64.so` | 15 KB x86-64 **shared library** with DWARF, built by the GCC command in its first comment (GCC 11.4.0; source `pltstub_dwarf_x86_64.c`, run in this directory, SHA-256 `995eef2743c98fc1a5b39be42ec970a0e7f36531c629b9aeac475ac6689e9df7`): the lazily bound stubs `put` (0x1010) and `scale` (0x1020), which the debug info gives their exports' prototypes | a stub that declares a prototype of its own is still a tail call to its export, `return scale(x,times); // tail-call`, and not a jump through its slot (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_early_riscv64.so` | 5 KB RISC-V 64 **shared library**, built by the GCC command in its first comment (GCC 12.2.0; source `pltstub_early_riscv64.c`, run in this directory, SHA-256 `61d3bc76137363812630f2d45941e1f1d56e8f219e2baae1405e93256c8e0cec`): `put` (0x320) stores the `double` that the export `number` (0x392) returns, and calls it through its PLT stub (0x310) in a case of a `switch`, a call the call graph does not have; `both` and `twice` lie in `.init`, below the stubs, so the callee-first plan decompiles `put`, then `number`, then the stub | `put`, which held the call's result as an integer, is decompiled again with the stub it reads, and stores the result's bits, `((union { double from; unsigned long long to; }){ .from = number(a0) }).to`, not the value converted to `unsigned long` (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_buf_riscv64.so` | 5 KB RISC-V 64 **shared library**, built by the GCC command in its first comment (GCC 12.2.0; source `pltstub_buf_riscv64.c`, run in this directory, SHA-256 `508fa0799427ee65ee1b7b25afc2bad959e7716e60c966eed3fd935aac5b2690`): the export `buf_init` (0x2a0, stub 0x290) returns a 16-byte structure in a0:a1 that only its callers show | the export keeps the return its callers read, which its stub's own reads of a0 and a1 withdrew, and the stub takes it (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltstub_convert_x86_64.so` | 13 KB x86-64 **shared library**, built by the GCC command in its first comment (GCC 12.2.0; source `pltstub_convert_x86_64.c`, run in this directory, SHA-256 `90448b843d55502f5864193b7ca0f033931bd580c113ec404723883cf9beeb00`): `tv_age` (0x1090, stub 0x1010) returns what `tv_diff` returns, converted, and `tv_old` compares it | a stub whose export converts the value it returns takes the export's return: `long tv_age_plt(struct_0 *a0)` (`kuna-cli/tests/pltlocal_cli.rs`) |
| `calltarget_fields_x86_64.so` | 2.7 KB x86-64 **shared library**, `zig cc -O2 -fPIC -shared -Wl,-z,now -Wl,-S` (zig 0.16.0; source `calltarget_fields_x86_64.c`, run the command in its first comment in this directory, SHA-256 `1fd06758ec8e4db3f5997297c3be297cff5495bef9539479de59bd5b899bdf41`): `release_one` (0x1440) and `release_two` (0x1470) call through the record's `release` (0x20) with one argument and with two, `notify_one` (0x14a0) and `notify_two` (0x14d0) call through `notify` (0x18) with one, and `finish` (0x1500) takes the record and calls `release_two` through its PLT stub | `calltargettype` casts each call through a synthesized record's field in a function printed alone, and an export declares `notify`, whose calls agree, and keeps `release` `void *` with its calls cast (`kuna-cli/tests/decompile_all_cli.rs`) |
| `calltarget_sites_x86_64.so` | 5.2 KB x86-64 **shared library**, `gcc -Os -fPIC -shared -nostdlib -Wl,-s` (GCC 13.3.0; source `calltarget_sites_x86_64.c`, run the command in its first comment in this directory, SHA-256 `b012886c71d3ae3c4ece3b0c37ef15af2005be1c8415bdf337ae76b6fe8b7718`): `sized` (0x410) passes a cast argument through the record's `notify` (0x18), and `fetch` (0x431) calls through `post` (0x20) in a tail that prints at each of two returns | `calltargettype`: neither the argument's cast nor the second print of a call keeps a field from its declaration (`kuna-cli/tests/decompile_all_cli.rs`) |
| `jumptable_one_x86_64` | 1.7 KB static x86-64 executable assembled from `jumptable_one_x86_64.s` (`zig cc -target x86_64-linux-gnu -nostdlib -static -no-pie`, zig 0.16.0, run in this directory, SHA-256 `2eaa8f6f0292230a4e3e728c99fd0aa8e415e10d263e26d09227073682ab2e25`): `one_entry` (0x100113b) holds a real jump table of one entry (a bounds check, a load from `.rodata`, `jmp *%rax`) and is no PLT stub | a one-entry jump table of a function that is no bound stub stays a `switch`, not a tail call (`kuna-cli/tests/pltlocal_cli.rs`) |
| `pltlocal_aarch64.so` | 2.5 KB AArch64 **shared library** assembled from `pltlocal_aarch64.s` (GH-1342's reproducer verbatim; `clang --target=aarch64-linux-gnu -c` + `ld.lld -shared`, LLD 23.1.4, SHA-256 `cbd01bf6f90cd6cc36ffb651f6b898acdd6147f998486a24379d4c679a5fcbfb`, `pltlocal_aarch64.provenance`): `timer_wrapper` (0x10308) forwards its own x0/x1/w2/w3 to `timer_helper@plt` (0x10380) and tail-jumps to `send_helper@plt` (0x10390), whose `R_AARCH64_JUMP_SLOT` relocations name the defined `timer_helper` (0x10344) and `send_helper` (0x10354) | `pltlocal`: a call through a stub the image's own relocation binds to its own definition is built at the definition, so `decompile-all` renders `timer_helper(a0,a1,a2,a3)`; e2e `kuna-cli/tests/pltlocal_cli.rs`, stage test `tests/stages/kuna-pltlocal.xml` |
| `itaniumctors_O0_x86_64.so`, `itaniumctors_O2_x86_64.so` | x86-64 C++ **shared libraries** from one source (`itaniumctors_x86_64.cpp`), `-O0` and `-O2`, `-fPIC -fvisibility=hidden -fvisibility-inlines-hidden`, then `strip --strip-all` (g++ 13.3.0) | `itaniumrtti` constructor/destructor recovery from vptr stores (`rtti::kuna_itaniumctors`, needs `--option listing on`; stage `kuna-itaniumctors.xml`, e2e `verify_itaniumctors`). `zoo::Animal` declares its virtual destructor after a virtual method (D1/D0 at slots 1/2) and has a copy constructor; `zoo::Dog` has a `clone` slot that constructs; `zoo::Counter` is polymorphic without a virtual destructor, so its constructor and destructor are indistinguishable and stay unnamed; `zoo::Cat` inherits `Animal` and `Named` (at +16). At `-O2` the constructors are inlined into `make_dog`/`make_cat`/`use_all`, which store the vptr through `operator new`'s result, never `this`, and must keep their own names |
| `itaniumctors_wrap_O2_x86_64.so`, `itaniumctors_wrap_O0sym_x86_64.so` | x86-64 C++ **shared libraries** from `itaniumctors_wrap_x86_64.cpp`, `-fPIC -fvisibility=hidden -fvisibility-inlines-hidden`: `clang++ -O2` then `strip --strip-all` (clang 14.0.0, binutils 2.38, SHA-256 `f559511ec823d634d06998919d85f38ddf46103d1e339a3a3089af2ddd356a94`), and `g++ -O0` NOT stripped (g++ 11.4.0, SHA-256 `422a2b08fa285b191993f0ff93ba932ddaf2943d0cab9c09c9c9e21846fff088`) | `itaniumrtti` constructor naming refuses what only looks like a constructor (stage `kuna-itaniumctors.xml` #11-#15, e2e `verify_itaniumctors`). At `-O2` `kit::Gadget`'s destructor keeps its vptr store, and `make_gadget` (by-value return slot), `place_gadget` (placement new), `kit::Holder::Holder` (first member is a Gadget) and `drop_widget` (`delete p` of a final class) all store a vptr through their first parameter as a constructor does; none spilled `this`, so all stay `sub_`. In the unstripped `-O0` build the always_inline constructor is inlined into `kit::Holder::Holder`, whose own symbol must stay its only name |
| `itaniumctors_impostor_O0_x86_64.so`, `itaniumctors_impostor_O2_x86_64.so` | x86-64 C++ **shared libraries** from `itaniumctors_impostor_x86_64.cpp`, `-O0` and `-O2`, `-fPIC -fvisibility=hidden -fvisibility-inlines-hidden`, then `strip --strip-all` (g++ 11.4.0, binutils 2.38, Ubuntu 22.04; SHA-256 `15c67ee48daaf3166d5d7b7f8eef022422b688b0a7a5f7a5b4aaf4beb21dd9c2` and `4db74b277932fdbfb423de4443031439520bb3aa4d95187ec389411e1ccb2212`) | `itaniumrtti` refuses functions that store their class's vptr through `this` as a constructor or destructor does but are neither (e2e `verify_itaniumctors`). At `-O0`: `imp::Mid::~Mid`, a pure virtual destructor no vtable slot holds, stores Mid's vptr before calling `Base::~Base`, and `imp::Holder::Holder` reads `this` back from the inlined always_inline `Gadget` constructor's parameter slot; both stay `sub_`, while `imp::Mid::Mid` is named. At `-O2`: `Obj::Release` (`delete this` behind the reference count), `Cell::reset` (destroy and rebuild `*this`) and `Once::Release` (`delete this` in a final class, the same code as `Once`'s deleting destructor) keep their slot names, and so do `Once`'s destructors, while `Obj`'s are named |
| `itaniumctors_rebuild_O2_x86_64.so`, `itaniumctors_rebuild_clang_O2_x86_64.so` | x86-64 C++ **shared libraries** from `itaniumctors_rebuild_x86_64.cpp`, `-O2 -fPIC -fvisibility=hidden -fvisibility-inlines-hidden`, built with g++ and with clang++, then `strip --strip-all` (g++ 11.4.0, clang 14.0.0, binutils 2.38, Ubuntu 22.04; SHA-256 `19907035f424ba1f57620e54650f6cb06c8f12787981628ecbe99a82d19b5ec3` and `1d4021912b2129324e6305b48aedfedb41e3ebdcf12371639a87393f930c25f1`) | `itaniumrtti` names no virtual method `C::~C` for storing its class's vptr before any call or branch (e2e `verify_itaniumctors`): `Again::reinit`, `Fresh::reinit`, `Fill::reinit` (placement-new rebuilds), `Redo::reset` and `Grow::reset` (destroy and rebuild), `Self::destroy` (`delete this` with a non-virtual destructor) and `Base::morph` (builds a `Derived` in place) keep their slot names; `Fill` and `Grow` go on to store a polymorphic member's vptr, `Base::morph` a `Derived` one. `Base`'s own destructors are named, and so is `Iface::~Iface`, whose deleting destructor clang emits as a trap because `Iface` is abstract |
| `itaniumctors_byvalue_O2_x86_64.so`, `itaniumctors_byvalue_O2_i386.so` | C++ **shared libraries** from `itaniumctors_byvalue.cpp`: `g++ -O2 -fPIC -fvisibility=hidden -fvisibility-inlines-hidden` (x86-64), and `clang++ -target i386-linux-gnu -O2 -fno-pic -fno-exceptions -fno-asynchronous-unwind-tables -nostdinc++ -fvisibility=hidden -fvisibility-inlines-hidden -c` linked with `ld -m elf_i386 -shared -z notext` (i386), then `strip --strip-all` (g++ 11.4.0, clang 14.0.0, binutils 2.38, Ubuntu 22.04; SHA-256 `5d4a48d55ed08b41915d24564dce861a40d339d70690db8a65c6638136ad31f6` and `f83f4e1eb9e53bf278e54a6dd138619c79dd3dcd8081467be067cf4f4be6636f`) | `itaniumrtti` names nothing from a by-value return slot (e2e `verify_itaniumctors`). Virtual methods returning their own class by value (`Vec::scaled`/`shifted`, `Num::twice`/`half`, `Color::darker`/`brighter`, `Copy::copy` beside a trapping method) store the class's vptr through the slot passed first and read `this` from the second parameter, and keep their slot names on both; `Zero::zero`/`unit` read no `*this` and keep theirs on x86-64, where they return the slot. `Pair`'s destructors are named beside two such methods. `Pager::collect` stores a `List`'s vptr through its return slot spilled across calls it was not passed to and stays `sub_` |
| `itaniumrtti_x86_64.so` | x86-64 C++ **shared library**, `-O0 -fPIC -fvisibility=hidden -fvisibility-inlines-hidden`, then `strip --strip-all` (source `itaniumrtti_x86_64.cpp`) | Itanium (GCC/Clang) RTTI + vtable recovery (`s1_rtti::kuna_itaniumrtti`, `--option itaniumrtti on`, default-off; e2e `verify_itaniumrtti`). Hidden visibility is load-bearing: without it every implicit class method is emitted WEAK and *exported*, so `.dynsym` alone would name them and the recovery would have nothing to prove. Hidden **and** stripped, the only defined dynamic symbols are `probe_shapes` / `probe_widget` / `probe_generic`, so every class name, vtable and virtual method has to come from the `.rela.dyn` `__cxxabiv1` anchor or from nowhere. Covers all three typeinfo flavours — `shapes::Shape` (`__class_type_info`, no bases), `shapes::Circle` (`__si_class_type_info`), `shapes::Widget` (`__vmi_class_type_info`, `Loggable` at +0 and `Drawable` at +16, so the vtable object carries a SECOND sub-vtable of `this`-adjusting thunks with `offset-to-top = -16`) — plus the two naming hazards that silently cost recovery: `shapes::Vec<int>` / `shapes::Vec<double>` (distinct classes whose NAME-ONLY demangling collides) and `(anonymous namespace)::Hidden` (a TU-local type, whose ABI type-name string carries the leading `*` marker). `shapes::Shape::perimeter` is inherited unchanged by `Circle`, so it also pins the defining-base slot attribution |
| `itaniumrtti_gotslot_arm.so` | ARM32 (armhf) C++ **shared library** from `itaniumrtti_gotslot.cpp`: `clang++-21 --target=armv7a-linux-gnueabihf -mfloat-abi=hard -fPIC -O2 -nostdinc++ -c`, linked with `ld.lld-21 -shared` and the version script in the source header, then `llvm-strip-21 --strip-all` (clang/lld 21.1.8; SHA-256 `28d02d8ed9400c9cefb9f17716dd61820dd2c76213b5a065914b14951de3afe3`) | `itaniumrtti` takes no GOT slot for a vtable (stage `kuna-itaniumrtti-gotslot.xml`). `typeid(Tag)` loads Tag's typeinfo through an `R_ARM_RELATIVE` GOT slot; the slot before it is `ext_a`'s `GLOB_DAT` import slot (reads 0, like an offset-to-top) and the slots after it hold `local_fn`, `ext_b`'s import slot and `other_fn`, so before the fix Tag got a three-slot "vtable" in `.got`. `Real`'s vtable in `.data.rel.ro` is still recovered |
| `dwarf_stripped_x86_64` | non-PIE x86-64, **`.symtab`/`.dynsym` FUNC names removed but `.debug_*` kept** | DWARF recovery (`s1_dwarf`): names + typed signatures of `add_values`/`compute`/`main` come **only** from `.debug_info` (the funcsym stream has none) |
| `switchtab_x86_64` | non-PIE x86-64, dense `switch(x){0..7}` | address/jump tables (`addrtable`): an absolute 8-byte jump table in `.rodata` at vma `0x402008` (`jmp *0x402008(,%rdi,8)`) |
| `rust_hello_x86_64` | tiny `#![no_std]` rustc PIE (x86-64), **not stripped** | source-language detection (`s1_sourcelang`): `.comment` carries `rustc version 1.90.0 …` (the faithful `ElfRustSourceLanguage` comment path) AND `.symtab` carries a Rust-mangled symbol `_ZN5nostd1m12rusty_helper17h…E` (the legacy `_ZN…17h<hex>E` heuristic) — both detection paths fire |
| `rust_scalarpair_x86_64` | tiny `#![no_std]` rustc **non-PIE** (`-C relocation-model=static`) x86-64, **not stripped** (source `rust_scalarpair_x86_64.rs`) | the rustc **two-register `ScalarPair` return** (`option rustabi`, P4; e2e `kuna-console/tests/verify_rustabi_pair.rs`). `prod`@`0x201270` is `fn(u32) -> Result<u32,u32>`, compiled to the branchless discriminant/payload pair `xor %eax,%eax; setb %al` (RAX, the tag) + `lea 0x7(%rdi),%edx; cmovae %ecx,%edx` (RDX, the payload). `cons`@`0x201290` is the `match` that consumes it, calling `prod` **directly** (`e8 rel32`, which the static relocation model buys) and reading the payload out of RDX after `test $0x1,%al`. Both are `#[inline(never)]`; a volatile-guarded `_start`@`0x2012b0` keeps them from being optimized away. `.comment` carries the `rustc version` record, so `option rustabi auto` fires here without `always`. The same two functions are the `<bytechunk>` in `tests/stages/kuna-rustabi.xml` |
| `rust_clobber_pair_x86_64` | tiny `#![no_std]` rustc **non-PIE** (`-C relocation-model=static`) x86-64, **not stripped**, two `global_asm!` functions (source `rust_clobber_pair_x86_64.rs`) | the `option rustabi` **call-seam NEGATIVE**: `scalar_callee`@`0x201240` is `movq %rdi,%rax; addq $7,%rax; ret` — it provably never writes RDX — while `pair_shaped_reader`@`0x201250` calls it and then reads RDX twice and tests the low byte of RAX, which is byte for byte the caller-side shape of a real `ScalarPair` consumer. Nothing at the call site separates the two, so the seam decodes the callee (`probe_callee_return_writes`) and refuses the pair; the function must render identically with the option off and on. Hand-written asm because no compiler emits a read of a caller-saved register the callee never sets. The same two functions are the second `<bytechunk>` in `tests/stages/kuna-rustabi.xml` |
| `dwarfvariants_x86_64` | tiny `#![no_std]` rustc **non-PIE** x86-64 built with **`-C debuginfo=2`**, **not stripped** (source `dwarfvariants_x86_64.rs`) | DWARF **`DW_TAG_variant_part`** import (part of `option dwarf`, P1; e2e `kuna-console/tests/verify_dwarfvariants.rs`, stage `tests/stages/kuna-dwarfvariants.xml`). Eight `#[inline(never)]` functions, one per shape the importer has to answer for: `ret_result`@`0x201220` (`Result<u32,u32>`, tag u32 @0 / payload @4, discr 0=`Ok` 1=`Err`), `ret_option`@`0x201240` (`Option<u32>`, a FIELDLESS `None` variant), `ret_niche`@`0x201250` (`Option<&u32>`, NICHE-encoded: `Some` is the DEFAULT variant with no `DW_AT_discr_value`, and its payload overlaps the discriminant), `ret_three`@`0x201260` (THREE variants, one fieldless), `ret_multi`@`0x201290` (a variant with TWO fields), `list_len`@`0x2012c0` (RECURSIVE: `enum List { Cons(u32, *const List), Nil }`), `ret_plain`@`0x2012e0` (a fieldless enum, which rustc emits as `DW_TAG_enumeration_type` and this pass must never see), `ret_pair`@`0x201300` (a plain C-shaped struct, which must be byte-identical either way). The whole file carries **10 `DW_TAG_variant_part`s and 0 NESTED ones** |
| `dwarfvariants_overlay_x86_64` | tiny `#![no_std]` rustc **non-PIE** x86-64 built with **`-C debuginfo=2`**, **not stripped** (source `dwarfvariants_overlay_x86_64.rs`) | The variant-part import's **NAMING RULE** — what the importer is allowed to name, as opposed to what it can read (e2e `kuna-console/tests/verify_dwarfvariants.rs`, stage `tests/stages/kuna-dwarfvariants.xml`). A union member selects itself by OFFSET and the discriminant is never consulted, so a variant name is sound only where exactly one variant claims the bytes. `r16`@`0x201220` and `use16`@`0x201240` are a `Result<u64,u64>` producer/consumer pair (size 16, tag u64 @0, `Ok` discr 0 and `Err` discr 1 BOTH with `__0` at 8) — the case where it is NOT sound, and this binary rendered `Ok` ten times and `Err` never before the suppression; `put_res`@`0x201260` writes the same payload through a pointer so the store is a field path (`(dst->payload).field_0x8.__0`, no variant named); `put_opt`@`0x201280` does the same for an `Option<u64>`, whose only payload-carrying variant is `Some`, so `(dst->payload).Some.__0` is FORCED and must survive. `_start`@`0x2012a0`. Carries **6 `DW_TAG_variant_part`s** |
| `arm_thumb_le32.o` | bare ARM Thumb **`.o`** (ET_REL, EABI5, LE) — **not linked** (no PT_LOAD; see note) | ARM/Thumb decode-mode markers (`s1_loader::arm_markers`): `.symtab` carries the `$t.0` Thumb mapping symbol at `.text+0x0` AND STT_FUNC syms `thumb_add`@`0x1` / `_start`@`0x15` (LSB-set, the Thumb odd-address convention). The pass emits a `TMode=1` paint for `$t.0` (at `0x0`) and for each LSB-set FUNC normalized to even (`0x0`, `0x14`) |
| `fid_thumb_probe.o` | 396-byte ARM32 relocatable object assembled from `fid_thumb_probe.s` (`clang --target=armv7a-linux-gnueabihf -c fid_thumb_probe.s`; the five Thumb instructions are the bytes that matter, other assemblers differ only in headers and attributes; SHA-256 `ded2b242f8417896ac846cb509ab5b32b3d664766845afef5e51d6276f0c5e7d`): the Thumb `thumb_probe` at odd symbol value `0x1`, size 10 | `kuna fid build` decodes an odd ARM32 function symbol as Thumb at its even address; `kuna-cli/tests/fid_cli.rs` builds a database from it and matches the same bytes in a linked Thumb image |
| `arm_thumb_linked_le32` | **LINKED** ARM Thumb ET_EXEC (LE, `-static -nostdlib`) — one PT_LOAD R E at `0x10000` (so `ObjectLoadImage` loads it, unlike the bare `.o`) | ARM/Thumb decode **e2e** (`s1_loader::arm_markers` + the commit seam, `kuna-console/tests/verify_arm_thumb_decode.rs`): the `$t`@`0x100b8` mapping symbol + the LSB-set FUNCs `compute`@`0x100b9` (→ even `0x100b8`) / `_start`@`0x100d7` (→ even `0x100d6`) drive a `TMode=1` paint, so `load function compute` Thumb-decodes `compute(x)` to `return a0 * 3 + 7;` (an ARM-mode misdecode of the same bytes is garbage), and the Thumb-FUNC re-home makes `_start`'s `bl` to compute's even entry render `compute(5)`. **The deferred Increment-8/17 decode e2e, now built in-container** |
| `arm_thumb_switch_le32` | **LINKED** ARM Thumb ET_EXEC (LE, `-Os -static -nostdlib`), 1304 bytes, source `arm_thumb_switch_le32.c` | ARM/Thumb **jump table + `<callotherfixup>` injection** e2e (`tests/stages/ghdec-isamode-inject.xml`): `dispatch`@`0x100cc` compiles to `tbb [pc,r0]` (the table bytes inline at `0x100d6`) with eight table-reachable case blocks, four of which hold a pair of `bl`s. Both `tbb` and Thumb-2 `bl` lower through SLEIGH `SetThumbMode` → the `setISAMode` CALLOTHER, which `ARM.cspec`'s `<callotherfixup targetop="setISAMode">` declares to be a NOP, so the emitted C must contain no `setISAMode`. Before the P2 injection-drain fix its `dispatch` carried eight `setISAMode(1);` statements. `f0`=`0x100b8`, `f1`=`0x100bc`, `f2`=`0x100c2`, `f3`=`0x100c6`, `_start`=`0x1014e` |
| `mcount_x86_64` | static, non-PIE x86-64, `gcc -pg` (`-O0`), `.debug_*` stripped | call-fixup auto-apply (`s1_callfixup`): the `-pg` prologue emits a direct `call mcount` to the weak `mcount` FUNC symbol (0x44a710); `main` is at 0x401795. The cspec (`x86-64-gcc.cspec`) registers `<callfixup name="mcount"><target name="mcount"/>` (body `temp:1 = 0;`), so tagging `main`'s `mcount` callee with that fixup's inject id dissolves the profiling call — `kuna decompile … main` then shows no `mcount();` line. Also carries `__fentry__` (0x44a770, the `fentry`-fixup target) |
| `fmt_x86_64` | non-PIE x86-64, `gcc -O0`, not stripped (source `fmt_x86_64.c`) | format-string varargs typing (`s1_formatstring`; the load-time resolver is the default `formatstring static`, and `formatstring full` adds the `FormatStringAnalyzer` loop): `main`=0x401136 calls `printf("%d %s\n", argc, argv[0])` (`printf@plt`=0x401040; the `"%d %s\n"` format constant is at `.rodata` vma 0x402004). The default reads the `"%d %s\n"` constant out of the image at load (and `--option formatstring full` reads it off the lifted `CALL` and re-decompiles); either way it parses `%d`→int / `%s`→char\*, installs a per-call-site prototype override, and the call renders `printf("%d %s\n",a0,(char *)*a1)` (the `%d` arg as a plain `int`, the `%s` arg cast to `char *`) instead of the untyped `printf("%d %s\n",(uint8)a0,*a1)` that `formatstring off` leaves. `tests/stages/kuna-formatstring-static.xml` passes 1-3 |
| `operand_refs_x86_64` | non-PIE x86-64, `gcc -no-pie -fno-pic -mcmodel=large -O0`, not stripped (source `operand_refs_x86_64.c`) | scalar/operand reference markup (`s1_operand_refs`, `ScalarOperandAnalyzer` family, **gated off** by default): `main`=0x40112e materializes the address of the short `.rodata` string `"hi"`@`0x402004` with `movabs $0x402004,%rax` (the large code model puts the absolute address DIRECTLY in code as a bare immediate — the `ScalarOperandAnalyzer` case; a RIP-relative `lea` would not surface a bare scalar, faithful to the Ghidra gate). It passes it to the **no-prototype** `mystery`=0x401106. `"hi"` is 2 chars (< 4), so the always-on `StringLiteralPass` skips it and only `operand_refs` types the scalar operand. With `--option operand_refs on` the call renders `mystery("hi")`; default-off `mystery(0x402004)`. Drives `kuna-console/tests/verify_operand_refs.rs` |
| `short_utf16_window_pe_x86_64.exe` | PE32+/x86-64 (5,038 bytes; source `short_utf16_window_pe_x86_64.s`) with entry `0x401000`, short UTF-16 `ID` at `0x402000`, adjacent UTF-16 `OLLYDBG` at `0x402008`, and ASCII `ASCII` at `0x402018` | assertion/global-data precedence for `short-utf-16-window`: aggressive `operand_refs` first plants `char[2]` over the short UTF-16 address, then `data 0x402000 wchar_t window_class[3]` must replace that exact non-function mapping so the first call renders `L"ID"`. The adjacent wide and ASCII calls are width controls. Driven independently by `verify_short_utf16_window.rs`, `tests/stages/kuna-short-utf16-window.xml`, and `tests/cli/short-utf-16-window.json` |
| `fmt_aarch64` | PIE AArch64, `gcc -O0 -fno-stack-protector`, not stripped (source `fmt_aarch64.c`, same C as `fmt_x86_64`) | format-string varargs typing **cross-arch** (`s1_formatstring` half B, **gated off**): `main`=0x754 calls `printf("%d %s\n", argc, argv[0])` (`printf@plt`=0x630); the format address is materialized by `adrp x0,0; add x0,x0,#0x7a8` so the format constant is at `.rodata` vma 0x7a8. With `--option formatstring on` the call renders `printf("%d %s\n",a0,(char *)*a1)` (default-off leaves the `%s` arg untyped). Drives `kuna-console/tests/verify_formatstring_crossarch.rs` |
| `fmt_arm` | PIE ARM (32-bit, Thumb), `gcc -O0 -fno-stack-protector`, not stripped (source `fmt_arm.c`, same C as `fmt_x86_64`) | format-string varargs typing **cross-arch — the read-only literal-pool case** (`s1_formatstring` half B, **gated off**): `main`=0x504 (Thumb, `main`=0x505 in `.symtab`) calls `printf("%d %s\n", argc, argv[0])` (`printf@plt`=0x3e4). The format address is loaded **PC-relatively from the read-only literal pool** (`ldr r3,[pc,#20]` reads the `.word 0xb0` at 0x52c; `add r3,pc` → pc(0x51c)+0xb0 = format constant at `.rodata` vma 0x5cc), so the format-arg varnode is a memory LOAD that constant-folds only under `readonlypropagate`. With `--option formatstring on` the loop enables read-only propagation for the decompile so the call renders `printf("%d %s\n",a0,(char *)*a1)` (default-off leaves the format pointer the unresolved `(char *)(dat_52c + 0x51c)`). Drives `kuna-console/tests/verify_formatstring_crossarch.rs` |
| `fmt_riscv64` | PIE RISC-V64 (RVC, lp64d), `gcc -O0 -fno-stack-protector`, not stripped (source `fmt_riscv64.c`, same C as `fmt_x86_64`) | format-string varargs typing **cross-arch** (`s1_formatstring` half B, **gated off**): `main`=0x668 calls `printf("%d %s\n", argc, argv[0])` (`printf@plt`=0x5a0); the format address is materialized by `auipc a0,0x0; addi a0,a0,32` (pc 0x688 + 32) so the format constant is at `.rodata` vma 0x6a8. With `--option formatstring on` the call renders `printf("%d %s\n",a0,(char *)*a1)` (default-off leaves the `%s` arg untyped; the default `%d` cast is `(int8)`). Drives `kuna-console/tests/verify_formatstring_crossarch.rs` |
| `fmtjoin_x86_64` | 16 KB dynamic x86-64 ELF built from `fmtjoin_x86_64.c` (`gcc -O2`, gcc 11.4, not stripped, SHA-256 `01c49344ad10de7c2e715e053493117b46b8f315d063243b6c1ced27c0839d7a`) | two `printf` sites whose load-time format answer the first decompile must overrule (`formatstring static`, default): `report`=0x1210 picks its format on a jump table whose case bodies jump back to the join the default path falls into, so the window before the call at 0x1236 sees only `"default %ld\n"`; `show`=0x1370 calls `printf("got %s\n", buf)` from an `alloca` frame, where a prototype closed from the start picked up the pushed return-address slot as an extra argument (the open tail no longer does, so that override is kept). The post-drive audit withdraws `report`'s override, and off, static and full all render `__printf_chk(1,v1,a1,a2)` and `__printf_chk(1,"got %s\n",v3)`. `tests/stages/kuna-formatstring-static.xml` passes 4-6 |
| `fmtabi_armhf` | 7,972-byte dynamic ARM32 hard-float PIE built from `fmtabi_armhf.c` (`arm-linux-gnueabihf-gcc -O2 -marm`, gcc 13.3 in the `decbench-compile` image, not stripped, SHA-256 `bbec51715b90bc7c052b7675a225296f9a602cd407aa50c944d4bedab07bdd78`) | the variadic ABI rule of `formatstring`: a `%f` vararg travels in `r2:r3` and a named `double` in `d0`, so a closed prototype must not claim it. `f_conv`=0x544 (`printf("x=%f\n", (double)x)`) and `f_sum`=0x564 (`printf("sum=%f a=%f\n", a + b, a)`) tail-call `__printf_chk` and render identically under off, static and full; `f_is`=0x594 (`%d %s`) is still typed `f_is(int4 a0,char *a1)`. `tests/stages/kuna-formatstring-static.xml` passes 10-12 |
| `fmtedge_x86_64` | 16 KB dynamic x86-64 PIE built from `fmtedge_x86_64.c` (`gcc -O2`, gcc 11.4, not stripped, SHA-256 `2c6b640e46f5dae08fb3238654c8b52ea7a248e160ed91e20b94f32882a5d463`) | two format strings `formatstring` must not take at face value: `show`=0x11d0 passes `fmtbuf`, a `.data` array initialized to `"v=%d\n"` and rewritten to `"v=%s\n"` before the call, so it is not read and `show(unsigned long a0)` renders as under off; `wide`=0x11f0 prints `%lc`, typed as an int-sized `wint_t` so no `(char)` cast appears. `tests/stages/kuna-formatstring-static.xml` passes 13-14 |
| `fmtlf_x86_64` | 16 KB dynamic x86-64 PIE built from `fmtlf_x86_64.c` (`gcc -O2`, gcc 11.4, not stripped, SHA-256 `faefa267e1f7c4ea14417d9147b403478cb6d48febcededf9af222822097f048`) | `%lf` is a `double` (`formatstring`): `l` has no effect on a floating printf conversion and asks scanf for a `double *`. `show` (`printf("value=%lf n=%d\n", d, n)`) and `show2` (`%d` then `%lf`) tail-call `__printf_chk` and render `show(float8 a0,int4 a1)` under the default and full, where an `unsigned long` reading moved the double out of `xmm0` and added two phantom parameters; `rd` (`sscanf(s, "%lf", &d)`) returns `float8`. `tests/stages/kuna-formatstring-static.xml` passes 15-17 |
| `fmtlf_armhf` | 8,096-byte dynamic ARM32 hard-float PIE built from `fmtlf_armhf.c` (same C as `fmtlf_x86_64`; `arm-linux-gnueabihf-gcc -O2 -marm`, gcc 13.3 in the `decbench-compile` image, not stripped, SHA-256 `42322acb311664485cf0d940d518b4cf796b4e8442448a532634c78704ac34c2`) | the ARM half of the `%lf` case: a floating vararg is declined on ARM (see `fmtabi_armhf`), so `show` and `show2` render what `formatstring off` renders (with `armfloatreturn` and `armfloatargs` on, `formatstring full` resolves them to `show(double a0,int a1)` and `show2(double a0,int a1)`; `kuna-cli/tests/arm_float_arguments.rs`; and under `armfloatargs` alone `show2`'s stack-passed `%lf` makes it `show2(double a0,unsigned int a1)`, `tests/stages/kuna-arm-stack-vararg-double.xml`), while `rd`'s `sscanf("%lf")` pointer is typed `double *`, its local is `float8` (it was `int4 v1[3]`) and off's phantom trailing argument goes. `tests/stages/kuna-formatstring-static.xml` passes 18-20 |
| `fmtvalist_x86_64` | 16 KB dynamic x86-64 PIE built from `fmtvalist_x86_64.c` (`gcc -O2 -flto=auto -D_FORTIFY_SOURCE=2`, gcc 11.4, not stripped, SHA-256 `35e08e30416c0a799f863ffa17a66db1a88ac5c942b271f0ac3754710dd1d7d0`) | a resolved format call must not free its phantoms for the calls around it (`formatstring`): `credits`=0x11f0 is gnulib's `version_etc` shape, whose `va_list` sits in the lowest outgoing stack slots at the `"%s (%s) %s\n"` call. Open, that call claims the three slots and the `fprintf` calls in the jump-table `switch` are refused them; closed from the start it left them to three of those calls, which grew three phantom arguments each. With the open tail shed after scoring, the default and full print the version line with its three strings and the switch calls as off does. `tests/stages/kuna-formatstring-static.xml` passes 27-29 |
| `fmtslots_x86_64` | 16 KB dynamic x86-64 PIE built from `fmtslots_x86_64.c` (`clang -O2`, Ubuntu clang 14.0.0, not stripped, SHA-256 `ac1867578522468d01020c0553a483efa7609d000a8061bcaa05725abdbbe414`) | outgoing stack argument slots around a resolved format call (`formatstring`): clang keeps `read_int`'s `int a = 5` and `read_chars`'s two `char`s in the slot its `push rax` makes, the call's first outgoing stack argument slot. Closed from the start, the format prototype let the value stored before the call reach the return (`return 6;`, `return 0;`); scored with the open tail, off, the default and full all return what was read. `show9` prints nine doubles and an int, and its ninth double goes on the stack behind four unused integer registers; the default and full keep it. `tests/stages/kuna-formatstring-static.xml` passes 30-32 |
| `fmtld_android_x86_64.so` | 14,208-byte x86-64 Android shared object built from `fmtld_android_x86_64.c` (`clang-14 --target=x86_64-linux-android21 -O2 -fPIC -fno-stack-protector`, linked with GNU ld 2.38 `-shared --build-id=none`; the source carries the NDK's `.note.android.ident` note as top-level asm, so no NDK is needed; not stripped, SHA-256 `4d2f566ada6b905c5c025b10e93d9d7b8852069ff64e97157090df72ebba3b07`) | a `long double` vararg on Android x86-64 (`formatstring`): there it is an IEEE binary128 passed in an XMM register, not the x87 value in a stack slot. `ratio`, `mid` and `last` pass a `%Lf`/`%.1Lf` value left in `xmm0` by the soft-float helpers, `ratio0` is `ratio` under `optnone`, and `plain` prints a `%d` and a `%f`. Every mode declines the four long double sites, so none reads a stack slot or prints a `float10`; the default and full still type `plain`. `tests/stages/kuna-formatstring-android.xml` |
| `fmtld_x86_64` | 16,232-byte dynamic x86-64 PIE built from `fmtld_x86_64.c` (`gcc -O2`, Ubuntu GCC 11.4.0, not stripped, SHA-256 `3f36ac2ee75d844daa787bd0c6a6d13067fb4709ab01a9d7795df9d38ce18296`) | a `long double` vararg on x86-64 System V (`formatstring`): it travels in a 16-byte, 16-aligned stack slot whatever registers are free. `ratio` prints `%.1Lf`, `pair` an int on each side of a `%Lf`, `wide` five ints, a `%Lf` and an int, so the fifth int and the int after the long double go on the stack around its padded slot, and `two` prints `%*Lf %Lg`. The default and full pass each computed long double as one argument and keep every int; off drops the long double and every argument after it, with the parameters they came from. `nonfmt`'s call to `vsum`, variadic with no format, and `lld`'s `%Ld` are not typed, so both render as off. `tests/stages/kuna-formatstring-static.xml` passes 33-35 |
| `fmtloop_x86_64` | 16,208-byte dynamic x86-64 PIE built from `fmtloop_x86_64.c` (`gcc -O2 -D_FORTIFY_SOURCE=2`, Ubuntu GCC 11.4.0, not stripped, SHA-256 `a947a24888bdf9cfe9abd195070b0c6953a5c5e1bcd21b2272604c8e512bc2d2`) | a format pointer in a callee-saved register (`formatstring`): `list_names`=0x11a0 and `list_flush`=0x1200 loop over a string array and `fprintf` each string, with the format in `r12`, set before the loop, so the call's block only copies `r12` into `rdx`. The load-time resolver takes `r12`'s one reaching write; without it the calls printed `__fprintf_chk(a0,1,"%s\n")` without the string the loop also tests. `tests/stages/kuna-formatstring-register.xml` |
| `fmtzu_pe_x86_64.exe` | hand-assembled PE32+/x86-64 (1.5 KB; generator `fmtzu_pe_x86_64.py`, regenerate with `python3 fmtzu_pe_x86_64.py`) exporting `show_zu`=0x140001020 and `show_td`=0x140001060, each `printf("%zu\n", (n << 32) \| 5)` (`%td` for the second) through an `FF 25` veneer over the `msvcrt.dll` IAT slot, the format in `.rdata` | `%z`/`%t` are pointer-width on LLP64 (`formatstring`): Win64 `long` is 4 bytes but `size_t` and `ptrdiff_t` are 8, and sized as a `long` the call printed `5` and the function lost its parameter. Under off, the default and full both print `a0 << 0x20 \| 5` with an `int8` parameter. `tests/stages/kuna-formatstring-static.xml` passes 21-23 |
| `resonly_dll_x86_64.dll`, `resonly_dll_i386.dll` | 1,536-byte resource-only PE32+ and PE32 DLLs built from `resonly_dll.rc` (`llvm-rc /fo r.res resonly_dll.rc`, then `lld-link /dll /noentry /noimplib /brepro /machine:x64 /out:resonly_dll_x86_64.dll r.res` and the same with `/machine:x86` for `_i386.dll`; Homebrew LLVM 22.1.2 `llvm-rc`, LLD 21.1.8); SHA-256 `ccb5e3c71305ad725fe428a7c919239c871a5288dbfa6da964f279b299ad2fb4` (x86-64) and `dbb682a64b6093850456483f148ee38935b0992c995fb1f9b7c52ca4e43db6eb` (i386) | no code: `.rdata` and `.rsrc` only, `AddressOfEntryPoint` 0 (no entry point), `ImageBase` 0x180000000 and 0x10000000; `object` reports the image base as the entry, and `analyzers::entry::image_entry_vma` answers none (its unit test, and `kuna-cli/tests/pe_without_entry.rs`: no `functions --summary --json` entry) |
| `lowalign_pe_x86_64.dll` | 3,072-byte PE32+ DLL built from `lowalign_pe.c` with zig 0.16.0 (clang and LLD 21.1.8: `zig cc -target x86_64-windows-gnu -O1 -c`, then `zig lld-link /dll /noentry /nodefaultlib /brepro /align:0x200 /filealign:0x200 /machine:x64`; SHA-256 `813db2e8eb360930d947ea52e8733724b658bb9f5e660a53d4fc787cf418bb02`) | a PE whose SectionAlignment (0x200) is below the page: `.text`, `.rdata`, `.data` and `.pdata` sit at RVAs 0x400 to 0xa00, each sharing a page with the header, so Wine maps the image flat and ReactOS merges the sections' protections. `ObjectLoadImage::segment_records` states no region's access (`loadimage_object.rs`, `a_pe_off_page_alignment_states_no_access`) |
| `ifunc_plt_x86_64.so` | 3,824-byte x86-64 shared object built from `ifunc_plt.c` with zig 0.16.0 (clang and LLD 21.1.8: `zig cc -target x86_64-linux-gnu -O0 -fPIC -fno-sanitize=undefined -shared -nostdlib -Wl,--build-id=none`; SHA-256 `24df1fd62ee1644d63562d2251d64aa0680892b3b5335c9ece460e9c84e90238`) | an IFUNC called through the PLT: `g` and `h` call the hidden IFUNC `f` through the `.iplt` stub at 0x1450, which jumps through slot 0x2528, filled by an `R_X86_64_IRELATIVE` with resolver 0x1400. No symbol names the stub; the loader composes `ifunc_1400` for it (`loadimage_object.rs`, `an_ifunc_stubs_name_is_composed`) |
| `pe_dataexport_x86_64.dll` | 2,048-byte PE32+ DLL built from `pe_dataexport.c` and `pe_dataexport.def` (`clang -target x86_64-pc-windows-msvc -O1 -c pe_dataexport.c -o d.obj`, then `lld-link /dll /noentry /nodefaultlib /noimplib /brepro /machine:x64 /def:pe_dataexport.def /out:pe_dataexport_x86_64.dll d.obj`; Homebrew clang 22.1.2, LLD 21.1.8); SHA-256 `0b7af4e0484439bd9e5c90293c4c929c18b895762a0f42b66703a024f2438835` | exports data and no code, and has no COFF symbol table: `exported_name` at 0x180001000 (`.rdata`), and `exported_counter` at 0x180002000 (`.data`), which the `.def` exports a second time as `counter_alias`. Its export table is all that names them: each has a data record with no size and no binding, `counter_alias` first in the table and `exported_counter` marked `loader_alias` (`kuna-console/tests/verify_name_sources.rs`, `a_pe_data_export_has_a_record`) |
| `gnu_unique_x86_64.o`, `gnu_unique_x86_64.so` | 520-byte x86-64 relocatable object assembled from `gnu_unique.s` (`clang -target x86_64-linux-gnu -c gnu_unique.s -o gnu_unique_x86_64.o`, Homebrew clang 22.1.2) and the 1,904-byte shared object linked from it (`ld.lld -shared --build-id=none`, LLD 21.1.8); SHA-256 `cb20ceb64601d1e368dba3a97c39cab8da7620fc6fae2be465d7d8bfcfaad510` and `ba6a7731fb1b722fbadfd4f6ffc2cce4a555dd15818b9b2f9584affc6d68d66a` | `uniq_counter` is a `STB_GNU_UNIQUE` object (`@gnu_unique_object`) and `plain_counter` a `STB_GLOBAL` one, in `.symtab` and the shared object's `.dynsym`: their data records read `unknown` and `global` (`kuna-console/tests/verify_name_sources.rs`, `an_elf_binding_the_records_cannot_state_is_unknown`) |
| `strippedlocals_x86_64` | 2,096-byte x86-64 static executable built from `strippedlocals.c` with GCC 14.2.0 and GNU ld 2.44 (`x86_64-linux-musl-gcc -g -gdwarf-4 -O1 -fdebug-prefix-map=$PWD=. -nostdlib -static -Wl,-x -Wl,--build-id=none`); SHA-256 `1c5ee46411c960b32366751877d03f908e6e947708cceab9bd71f1eb4d75e21f` | variables only debug information names: `ld -x` drops the local `counter` and `total` from `.symtab` and keeps their DWARF, and the linker's `__bss_start` and `_edata` sit on the first byte of one of them. That variable's data record is unmarked and both markers' are marked (`kuna-console/tests/verify_name_sources.rs`) |
| `plt_riscv64` | dynamically-linked RISC-V64 PIE (RVC, lp64d), not stripped (source `plt_riscv64.c`) | RISC-V PLT/GOT import naming end-to-end (`elf_plt::decode_riscv`): `main`=`0x6b8` calls `puts@plt`=`0x5e0` (`auipc t3,0x2; ld t3,-1472(t3); jalr t1,t3; nop` → GOT slot `0x2020`) and `printf@plt`=`0x5f0` (→ GOT `0x2028`); both are `R_RISCV_JUMP_SLOT` relocs in `.rela.plt` naming `puts`/`printf`. **Linked dynamic exe with PT_LOAD** (the RISC-V analog of the x86 `fauxware` PLT e2e and the MIPS linked fixture) — drives `kuna-console/tests/verify_riscv64_plt.rs`, which decompiles `main` to `puts("hello"); printf("%d\n",(int8)a0);` (not `sub_5e0`/`sub_5f0`) |
| `mips_gp_le32` | dynamically-linked MIPS32 **LE** ET_DYN (`-O1 -no-pie`), not stripped | MIPS `$gp` recovery via per-function `t9` tracking (`s1_loader::mips_markers`): the PIC `_init`@`0x4004cc` / `_fini`@`0x400800` compute `gp = _gp_disp + t9` (`lui gp; addiu gp; addu gp,gp,t9`); without `t9` the `$gp`-relative GOT load reads `*(int4 *)(v1 /* t9 */ + 0x10b94)` (unresolved). The pass seeds `t9 = func_entry` per function (`assumeT9EntryAddress`), so the commit's tracked-register arm + `ActionConstbase` fold gp and the load resolves to a concrete GOT slot (`dat_411060`). `main`@`0x400704`, `bump`@`0x4006f0`. `_gp` symbol = `0x419030` = `.got`(`0x411040`) + `0x7ff0` (the MIPS GP bias) — cross-checked by `recover_gp_value`. **Linked ET_DYN with PT_LOAD** (unlike the ARM `.o`): the decode e2e works in-env (this host has a MIPS toolchain) |
| `switch_cutrow_mipsel` | 1,524-byte static MIPS32 LE executable built from `switch_cutrow_mipsel.c`, compiled under the name `cutrow.c` (`clang --target=mipsel-linux-gnu -Os -fno-pic -mno-abicalls -c`, Ubuntu clang 14.0.0, then `mipsel-linux-gnu-ld -e pick`, GNU ld 2.38; SHA-256 `d452ab409ac6a0ea685d0c9552f01ea62e1c88242b752204e7cf9aea7979e2b7`) | a jump table whose flow-time rows were cut short: `pick` bounds `mode` to 0..5, then switches on `map[mode] - 9` through a 9-entry table. Mode 3 reads map value 4, outside that table, so the flow-time sanity check keeps only modes 0..2, while modes 4 and 5 still dispatch to row 0's target. The late row check must not label the table with modes 0..2 alone (`kuna-cli/tests/compact_switch_cli.rs` `cut_row_index_is_still_dispatched`) |
| `switch_cutrow_unread_mipsel` | 1,544-byte static MIPS32 LE executable built from `switch_cutrow_unread_mipsel.c` under that name, with the same recipe as `switch_cutrow_mipsel` (SHA-256 `8e047669cba8cb164c5120193436e640c9916df935df2ef21b83a4e491a23400`) | the `switch_cutrow_mipsel` shape with map `{13, 15, 9, 4, 17, 17}`: modes 4 and 5 read table entry 8, which none of the kept modes 0..2 read, and still dispatch to mode 0's target. The late row check must count an entry a cut row read when a guard bounds the flow-time range (`kuna-cli/tests/compact_switch_cli.rs` `cut_row_reading_an_unread_entry_is_still_dispatched`) |
| `switch_cutrow_guarded_x86_64` | 9,384-byte static x86-64 executable built from `switch_cutrow_guarded_x86_64.c` under that name (`clang -Os -fno-pie -c`, Ubuntu clang 14.0.0, then `ld -e pick -Ttext=0x434100`, GNU ld 2.38; SHA-256 `756c970f237fd4b742ddeb0b71358504c538ce423577c943630f2c46dd144d44`) | the cut-row shape with map `{15, 17, 9, 30, 18, 19}` behind a second switch: `map[mode] - 9 < 9` sends modes 3, 4 and 5 away before the table, but modes 4 and 5 would read the first switch's table, whose first entry is the body mode 2 reaches by `goto`. The late row check must not count a cut row that a guard on its path rejects, or it drops correct index labels and, at this text address, prints the table as the string literal `"kAC"` (`kuna-cli/tests/compact_switch_cli.rs` `cut_row_a_later_guard_sends_away_keeps_index_labels`) |
| `switch_cutrow_default_x86_64` | 9,400-byte static x86-64 executable built from `switch_cutrow_default_x86_64.c` under that name (`gcc -O1 -fno-pie -c`, gcc 11.4.0, then `ld -e pick -Ttext=0x404100`, GNU ld 2.38; SHA-256 `31f4b27d9aff51599ea3a19064e3ca8644d9137ab22110f70077acd3ec4eced8`) | a plain `switch (map[mode])` with map `{12, 10, 13, 10, 12, 21, 15}`: mode 5 reads past the 9-entry table, so the flow-time rows stop at mode 4, while mode 6 still dispatches to the default block that modes 0 and 4 reach. The late row check must not reject the index labels for a value that reaches the default block; at this text address the table otherwise prints as the string literal `"7A@"` (`kuna-cli/tests/compact_switch_cli.rs` `cut_row_reaching_the_default_keeps_index_labels`) |
| `switch_cutrow_labelled_x86_64` | 9,392-byte static x86-64 executable built from `switch_cutrow_labelled_x86_64.c` under that name, with the same recipe as `switch_cutrow_default_x86_64` (SHA-256 `4bcc8e72a5fd12732bb1a26cb63bfba7008ecd9b623811f5e5d9a02a4fef0e80`) | a `switch (map[mode])` over a 5-entry table with map `{2, 3, 6, 3, 10}`: GCC compares `map[mode]` in memory with the table's last index and reloads it for the dispatch, so the guard bounds the reloaded entry and the switch is over `map[mode]` with index labels; mode 2's entry 6 reaches the default instead of a row past the table. The table's first entry spells `7A@`, and the scalar-operand pass must not type it `char[4]`, or the printed code indexes a string literal (`kuna-cli/tests/compact_switch_cli.rs` `reloaded_map_entry_bounded_by_its_guard_is_the_switch_value`) |
| `switch_shared_epilogue_mipsel` | 1,764-byte static MIPS32 LE executable built from `switch_shared_epilogue_mipsel.c` under that name (`mipsel-linux-gnu-gcc -O1 -fno-pic -mno-abicalls -G0 -c`, gcc 10.3.0, then `mipsel-linux-gnu-ld -e pick`, GNU ld 2.38; SHA-256 `697c7569dc511038eff2f1bccd4f09afea5b386b7ceb9b1f0a02f91736691e6f`) | a `switch (map[mode])` with map `{7, 19, 5, 16, 10, 1, 19}` whose case bodies all end in the shared epilogue at 0x40017c. Modes 0 and 5 reach table entry 0x4001a8. Mode 1's map value 19 is sent away by the table guard, so the table is built over the map value rather than over `mode`, which would cut it at mode 1 and label the cases by address. Once the case body at 0x4001a8 takes in a copy of the epilogue, its block starts at 0x40017c, so no case may be labelled by that block start (`kuna-cli/tests/compact_switch_cli.rs` `address_labels_are_the_table_values_not_the_block_starts`) |
| `switch_nop_case_x86_64` | 9,384-byte static x86-64 executable assembled from `switch_nop_case_x86_64.s`, which is `gcc -O1 -fno-pie -S` (gcc 11.4.0) of `switch_nop_case_x86_64.c` with a `nop` added after `.L7:` and `.L8:`, then `as` and `ld -e pick -Ttext=0x404100` (GNU Binutils 2.38; SHA-256 `59f9ddf30074606516e257822cd53db48f5c6d80be8cd0d35b8e9b87bbd7f319`) | the `switch_cutrow_labelled_x86_64` shape whose two dispatched cases start with a `nop`, which has no p-code, so their blocks start one byte past the table values 0x404153 and 0x404162. The guarded `map[mode]` still labels them by index, as cases 2 and 3 (`kuna-cli/tests/compact_switch_cli.rs` `index_labels_hold_at_a_case_starting_with_a_nop`) |
| `switch_nop_case_mipsel` | 1,756-byte static MIPS32 LE executable assembled from `switch_nop_case_mipsel.s`, which is `mipsel-linux-gnu-gcc -O1 -fno-pic -mno-abicalls -G0 -S` (gcc 10.3.0) of `switch_nop_case_mipsel.c` with a `nop` added after `$L7:`, then `mipsel-linux-gnu-as` and `mipsel-linux-gnu-ld -e pick` (GNU Binutils 2.38; SHA-256 `02c2ad36905b37e957876a352d5e9ae0a12480fefd13ec6c5e845e88385be29d`) | the `switch_shared_epilogue_mipsel` code with map `{7, 0, 5, 19, 10, 1, 0}`, whose case at the table value 0x4001a8 starts with a `nop`. Mode 3's map value cuts the table, and modes 5 and 6 reach only cases earlier modes reach, so the switch stays over `mode` and its cases are labelled by address: the label must be 0x4001a8, not the shared epilogue's 0x40017c (`kuna-cli/tests/compact_switch_cli.rs` `address_labels_hold_at_a_mips_case_starting_with_a_nop`) |
| `switch_maprow_mipsel` | 1,596-byte static MIPS32 LE executable built from `switch_maprow_mipsel.c` under that name (`clang --target=mipsel-linux-gnu -Os -fno-pic -mno-abicalls -G0 -c`, Ubuntu clang 14.0.0, then `mipsel-linux-gnu-ld -e pick`, GNU ld 2.38; SHA-256 `f495fdeda32c694de7f2dee8ac22b40898302d19ba85da03e68b62171ea558ca`) | `pick` bounds `mode` to 0..4, loads `map[mode]` from `{12, 1, 13, 14, 12}`, and a second guard bounds `map[mode] - 8` to the 7-entry table. Mode 1's map value 1 is sent away by that guard, so a table over `mode` is cut at mode 1 and loses the bodies modes 2 and 3 reach; the table must be built over the map value (`kuna-cli/tests/compact_switch_cli.rs` `map_value_a_guard_sends_away_keeps_later_rows`) |
| `switch_maprow_reload_x86_64` | 9,176-byte static x86-64 executable built from `switch_maprow_reload_x86_64.c` under that name (`gcc -O2 -fno-pie -fcf-protection=none -fno-asynchronous-unwind-tables -c`, gcc 11.4.0, then `ld -e pick`, GNU ld 2.38; SHA-256 `d9b69136caa913dc9e9cae08c456f3f90431e22443e3abdf2880c6cc4cce45e4`) | the same dispatch in GCC's shape: `cmpw $0xa` checks `map[mode]` in memory and `movzwl` reloads it to index the 11-entry table. Modes 3 and 5 are sent away by that check, and mode 6 reaches a body no earlier mode does. The guard bounds the reloaded value only through an equal address (`kuna-cli/tests/compact_switch_cli.rs` `reloaded_map_value_bounds_the_table`) |
| `switch_maprow_far_x86_64` | 9,160-byte static x86-64 executable built from `switch_maprow_far_x86_64.c` under that name, with the same recipe as `switch_maprow_reload_x86_64` (SHA-256 `4154bb969bb65f0ba84a4bdd63658373f56474b9103aabe95ab672cf7859b7e3`) | `map[mode] - 12` indexes a 9-entry table; mode 1's map value 60000 is sent away by the table guard, and its row would read far outside the image, so a table over `mode` cannot be built and the dispatch printed as a call (`kuna-cli/tests/compact_switch_cli.rs` `map_value_reading_outside_the_image_keeps_the_switch`) |
| `switch_maprow_signbit_x86_64` | 9,128-byte static x86-64 executable built from `switch_maprow_signbit_x86_64.c` under that name (`clang -O2 -fno-pic -fno-asynchronous-unwind-tables -c`, Ubuntu clang 14.0.0, then `ld -e pick`, GNU ld 2.38; SHA-256 `27a3106778f80ac03392699afd94a5dc0f2c32c76d951b5fd69abc147e193837`) | `switch (map[mode])` over the byte map `{240, 1, 241, 241, 241}`; mode 1's value is sent away by the table guard. A switch over the map value would print labels such as 0xf0 against a signed `char`, which never match, so the switch must stay over `mode` (`kuna-cli/tests/compact_switch_cli.rs` `map_value_at_the_sign_bit_keeps_the_index_switch`) |
| `switch_maprow_signbit_gcc_x86_64` | 9,200-byte static x86-64 executable built from `switch_maprow_signbit_gcc_x86_64.c` under that name, with the same recipe as `switch_maprow_reload_x86_64` (SHA-256 `4387586de8499ccfd70d17baf7ae49993f976ee62891a33a4692d464b9099573`) | GCC's shape for the byte map `{208, 204, 203, 213, 217, 206}`: mode 4's value is sent away and cuts the table, which still loses mode 5's row. The switch must stay over `mode` so that modes 0 to 4 keep their cases (`kuna-cli/tests/compact_switch_cli.rs` `reloaded_map_value_at_the_sign_bit_keeps_the_index_switch`) |
| `plt_ppc64le` | dynamically-linked PowerPC64 **ELFv2** (little-endian) PIE, not stripped (source `plt_ppc64le.c`) | PowerPC64 PLT/import-name resolution end-to-end (`elf_plt::decode_ppc_text` / `decode_ppc64_stubs`): ELFv2 has **no `.plt` code section** — `.plt` is a NOBITS data table (the runtime GOT) and the linker synthesizes the call stubs inline in `.text`. `main`=`0x8bc` `bl`s the `puts@plt` stub `0x680` and the `printf@plt` stub `0x660`; each stub is `std r2,24(r1); addis r12,r2,off@ha; ld r12,off@l(r12); mtctr r12; bctr`, loading a `.plt` slot `TOC_base(.got+0x8000=0x27f00) + (off@ha<<16) + off@l` = `0x1fef0` (puts) / `0x1fef8` (printf), both `R_PPC64_JMP_SLOT` relocs in `.rela.plt`. The console e2e (`kuna-console/tests/verify_ppc64_plt.rs`) decompiles `main` to `puts(...); printf(...)` not `sub_680`/`sub_660` — the `.text`-synthesized PLT stubs (previously a documented seam) **are** statically resolvable. **Linked ET_DYN/PIE with PT_LOAD** |
| `elfv1_initfini_be`, `elfv1_initfini_le` | built from `elfv1_initfini.c` with GCC 15.3.0 and GNU ld 2.43.1 (`powerpc64-e5500-linux-gnu-gcc` for big-endian; `powerpc64le-power8-linux-gnu-gcc -mabi=elfv1` for little-endian), each with `-O2 -fPIE -pie -nostdlib -fno-asynchronous-unwind-tables -Wl,-e,start -Wl,-init,at_init -Wl,-fini,at_fini -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code -Wl,--build-id=none` and then `strip`; SHA-256 `506dde8503d0ef005342f565786e56227f54d2eb1d2b90d0731186a06d7c772f` and `0a3ed234e45b7cf192c385278fe2e69ee76d6e9c836fee59eed8ce2999044704` | stripped PowerPC64 ELFv1 PIEs, 5,088 bytes each, whose five functions are reachable only through `.opd` descriptors: `e_entry` (`start`, 0x3d0), `DT_INIT` (0x390), `DT_FINI` (0x3b0), `DT_INIT_ARRAY[0]` (0x370) and `DT_FINI_ARRAY[0]` (0x350); no `.eh_frame` FDEs and no function symbols. Entry discovery must seed each code word (`analyzers/entry`) |
| `elfv1_symbol_extent_be.so`, `elfv1_symbol_extent_le.so` | assembled from `elfv1_symbol_extent.S` with GCC 15.3.0 and GNU ld 2.43.1 (`powerpc64-e5500-linux-gnu-gcc` for big-endian; `powerpc64le-power8-linux-gnu-gcc -mabi=elfv1` for little-endian), each with `-shared -nostdlib -s -Wl,-e,driver -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code -Wl,--build-id=none` and that toolchain's default `-Wl,--hash-style=both`; with that flag spelled out, Ubuntu's `powerpc-linux-gnu-gcc -m64` (GCC 15.2.0, GNU ld 2.46) reproduces both files byte for byte, with `-mlittle-endian -mabi=elfv1` for the little-endian one; SHA-256 `fc2f33944b602c10de6ffcbae261eff5652513ca5f0fdf251451e7339d41fb43` and `e4063d87570e13cad405790da665e5f7ff134e98bc640e9651283de7a921adf8` | stripped PowerPC64 ELFv1 libraries, 8,800 bytes each, whose `.dynsym` symbols name descriptors and state the size of the code. The prefix that 25 leaves share also occurs inside `sample` (0x1068, 28 bytes) and `exact24` (0x10e4, 24 bytes), neither a start; behind `sample` in a routine with no symbol (0x1084); under the symbol `inner` inside `outer` (0x10a0); at call targets inside `entered` (0x10bc, called by the entry) and `reached` (0x1128, called only by the uncalled export `caller`); at the code of a descriptor with no symbol inside `local` (0x1144); and behind the 8 bytes of `dotted` (0x10d4), whose descriptor symbol states 24 and whose `.dotted` symbol 8 (`analyzers/entry`, `kuna-elfv1-symbolextent`) |
| `elfv1_export_roots_be.so`, `elfv1_export_roots_le.so`, `elfv1_export_roots_be_stripped.so`, `elfv1_export_roots_le_stripped.so` | assembled from `elfv1_export_roots.S` with GCC 15.3.0 and GNU ld 2.43.1 (`powerpc64-e5500-linux-gnu-gcc` for big-endian; `powerpc64le-power8-linux-gnu-gcc -mabi=elfv1` for little-endian), each with `-shared -nostdlib -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code -Wl,--build-id=none`, and `-s` for the stripped pair; SHA-256 `cd881e9353f14c92b7296f305a4a14003b57654ba6dbb543847c756cf5a2fe5e`, `2fc77a5c5a8e1ca5b72e3f7bf346491edea0293d20f00cd829c3ad4dd4f476b2`, `4ce93cd9d0ebfb7bfb7b7545bfd0ca3ed3add725a918975204410e27beb6de42` and `af83123378f4faf85921f45f02bd2b1283164c0c7d9fe40990edec6b439c62d9` in that order. GCC 13.3.0 with GNU ld 2.42 (`powerpc-linux-gnu-gcc -m64`, adding `-mlittle-endian -mabi=elfv1` for little-endian) reproduces them byte for byte with the same flags plus `-Wl,--hash-style=both`, which the toolchain above applies by default | PowerPC64 ELFv1 code that only an export reaches: the uncalled export `caller` calls `.Lhidden` (0x288), which has no symbol, descriptor or unwind data, and returns its result; in the stripped pair only a descriptor, whose address `table` holds, names the local `pointer` (0x298). `kuna-cli/tests/elfv1_entries.rs` |
| `elfv1_fill_be.so`, `elfv1_fill_le.so`, `elfv1_fill_be_stripped.so`, `elfv1_fill_le_stripped.so` | assembled from `elfv1_fill.S` with GCC 15.3.0 and GNU ld 2.43.1 (`powerpc64-e5500-linux-gnu-gcc` for big-endian; `powerpc64le-power8-linux-gnu-gcc -mabi=elfv1` for little-endian), each with `-shared -nostdlib -Wl,-e,driver -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code -Wl,--build-id=none`, and `-s` for the stripped pair; SHA-256 `827b04479dd2d2b8b7668227ad87686610588124ce330b6d0fa3396e56ee582b`, `634cd9067ff843bf79070ab2470aefe8bbef5d201c0119327c8bfd6339bac5b8`, `360300484e6ef8d25ee8c562ebe329bcd1d848163a84c3c97333c87af70a0216` and `829f6496a8450bfee74805eb04fad2068af5afbb3dade05d95330894f35c1fb0` in that order. GCC 13.3.0 with GNU ld 2.42 (`powerpc-linux-gnu-gcc -m64`, adding `-mlittle-endian -mabi=elfv1` for little-endian) reproduces them byte for byte with the same flags plus `-Wl,--hash-style=both`, which the toolchain above applies by default | PowerPC64 ELFv1 fill between functions: 24 leaves open with two `nop`s, so a run of fill shares their fingerprint; the fill behind `short` (0xdbc) ends in the group-ending `ori 2,2,0` and the fill behind `after` (0xdd0) in `ori 1,1,0`, and neither is a start (`aif/kuna_aifnoppad`, `kuna-cli/tests/elfv1_entries.rs`) |
| `entrymain_aarch64` | stripped DYNAMIC PIE AArch64 (`int main(int,char**){return c;}`), no unwind tables, `-fvisibility=hidden` (source `entrymain.c`) | cross-arch `_start`→`main` idiom (`s1_entry` oracle 4, Increment 23): `main` is in **no** symbol table — recovered only via `_start`@`0x600`'s `adrp x0,0x10000; ldr x0,[x0,#4080]` → GOT slot `0x10ff0` whose `R_AARCH64_RELATIVE` addend is `main`@`0x714`. The `.eh_frame` FDEs (still present from crt1) do NOT cover `0x714` — oracle 4 is the sole source. e2e: `sub_714` decompiles to `unsigned int sub_714(unsigned int a0){return a0;}` |
| `entrymain_arm` | stripped DYNAMIC PIE ARM/Thumb (same source), no unwind tables, `-fvisibility=hidden` | cross-arch `_start`→`main` idiom + Thumb decode-mode paint (`s1_entry` oracle 4): `.eh_frame` is empty (just the terminator), `main` in no symbol table. `_start`@`0x3dd` (Thumb) loads `r0` GOT-relatively (`.got`@`0x10fd0` + `0x28` = slot `0x10ff8`, `R_ARM_RELATIVE` in-place value `0x4d9` = `main`@`0x4d8` with the Thumb LSB). The discovery pass masks the LSB for the entry AND emits a `TMode=1` `ContextPaint` at `0x4d8` (no `$t` survives stripping), so the body decodes as Thumb. e2e: `sub_4d8` → `unsigned int sub_4d8(unsigned int a0){return a0;}` (a `void {return;}` stub means the Thumb paint regressed) |
| `entrymain_riscv64` | stripped DYNAMIC PIE RISC-V RV64GC (same source), no unwind tables, `-fvisibility=hidden` | cross-arch `_start`→`main` idiom (`s1_entry` oracle 4): `main` in no symbol table (hidden visibility — a plain build leaves `main` a `.dynsym` GLOBAL FUNC that strip cannot remove). `_start`@`0x550` loads `a0` via `auipc a0,0x2; ld a0,-1318(a0)` → GOT slot `0x2030` whose `R_RISCV_RELATIVE` addend is `main`@`0x608`. e2e: `sub_608` → `int8 sub_608(int4 a0){return (int8)a0;}` |
| `initarray_aarch64_lld` | 2 KB stripped AArch64 PIE built from `initarray.c` with Clang 21.1.8 and LLD 21.1.8 (`clang-21 --target=aarch64-linux-gnu -O1 -fPIE -fno-stack-protector -fno-unwind-tables -fno-asynchronous-unwind-tables -c`, `ld.lld-21 -pie --build-id=none`, `llvm-strip-21 --strip-all`; SHA-256 `f716f59a2b00a68a7d67bd55d5de4f58d6bfe16182a07505c007879b762b1c22`) | **Array elements stated only by their relocations** (`analyzers/entry/kuna_arrayrelocs.rs`). The `.init_array` and `.fini_array` words are zero in the file; their `R_AARCH64_RELATIVE` addends are the constructor at 0x10278 and the destructor at 0x1028c, which nothing else names |
| `initarray_ppc_gcc` | 5 KB stripped PPC32 PIE built from `initarray.c` with GCC 15.2.0 and binutils 2.46 (`powerpc-linux-gnu-gcc -O1 -fPIE -pie -nostdlib -fno-stack-protector -fno-asynchronous-unwind-tables -Wl,--build-id=none -Wl,-z,max-page-size=0x1000`, `powerpc-linux-gnu-strip --strip-all`; SHA-256 `bf49114149c560cae8a6d43e7714bc7c886c6e99a04f472c5edb1d9c98765b3a`) | The same for four-byte elements: GNU ld leaves the PPC32 array words zero, with `R_PPC_RELATIVE` addends 0x190 and 0x1d4 |
| `plt_aarch64` | linked, dynamic AArch64 ET_EXEC (`-no-pie`), not stripped (source `plt_aarch64.c`) | AArch64 PLT/import-name resolution end-to-end (`s1_loader::elf_plt::decode_aarch64`): the standard GNU `ld` 16-byte veneer (`adrp x16, GOT_page; ldr x17,[x16,#lo12]; add x16,x16,#lo12; br x17`). `main`@`0x400604` calls `puts("hello")` (`puts@plt`@`0x4004d0`, GOT slot `0x411018`) and `printf("%d\n", argc)` (`printf@plt`@`0x4004e0`, GOT slot `0x411020`); both `R_AARCH64_JUMP_SLOT` in `.rela.plt`. The console e2e (`kuna-console/tests/verify_aarch64_plt.rs`) asserts the call sites render `puts(`/`printf(` not `sub_4004d0`/`sub_4004e0` — the first **linked** AArch64 PLT proof (the decoder was previously synthetic-byte-unit-only). **Linked ET_EXEC with PT_LOAD** (unlike the ARM `.o`): the decode e2e works in-env (this container has the AArch64 toolchain + linker) |
| `plt_sparc64` | linked, dynamic SPARC v9 / ELF64 **big-endian** ET_EXEC, not stripped (source `plt_sparc64.c`) | SPARC PLT/import-name resolution end-to-end (`s1_loader::elf_plt::decode_sparc`): the standard 32-byte SPARC veneer (`sethi %hi(...),%g1; b,a %xcc,<resolver>; nop*6`), preceded by a 4-slot (`0x80`-byte) reserved PLT0 header. SPARC's `R_SPARC_JMP_SLOT` `r_offset` **is** the PLT entry address (the linker rewrites the in-place stub at resolution time), so the decoder strides the `.plt` in 32-byte steps and records any `sethi %g1`-headed entry whose address is a known relocation — stub == name-map key. `main`@`0x100750` calls `puts("hello")` (`puts@plt`@`0x2021c0`) and `printf("%d\n", argc)` (`printf@plt`@`0x2021a0`); both `R_SPARC_JMP_SLOT` in `.rela.plt` naming `puts`/`printf`. The console e2e (`kuna-console/tests/verify_sparc_plt.rs`) asserts the call sites render `puts(`/`printf(` not `sub_2021c0`/`sub_2021a0` — the first **linked** SPARC PLT proof. **Linked ET_EXEC with PT_LOAD**: the decode e2e works in-env (this container has the SPARC toolchain + linker) |
| `plt_mips32` | linked, dynamic MIPS32 **big-endian** ET_EXEC (`-O0`), not stripped (source `plt_mips32.c`) | MIPS o32 import-name resolution end-to-end (`s1_loader::elf_plt::resolve_mips_imports`, Increment 27): **no `.plt` / no `R_MIPS_JUMP_SLOT`** — the o32 ABI calls libc imports indirectly through a `$gp`-relative GOT slot (`lw $t9, off($gp); jalr $t9`). The stub→name correspondence is the dynamic-symbol GOT layout (`DT_MIPS_LOCAL_GOTNO`=6, `DT_MIPS_GOTSYM`=5, `DT_PLTGOT`=`0x411020`): `got_index(i)=6+(i-5)`. `main`@`0x400700` calls `puts` (dynidx 7 → GOT slot `0x411040` → stub `0x400800`) and `printf` (dynidx 8 → GOT slot `0x411044` → stub `0x4007f0`). `resolve_mips_imports` names each `.MIPS.stubs` stub (= the GOT slot's static contents = the dynsym `st_value`) and marks the GOT external slots constant; `bootstrap_from_object` turns on `readonlypropagate` for MIPS so the GOT load folds and the call resolves. The console e2e (`kuna-console/tests/verify_mips_plt.rs`) asserts the call sites render `puts(`/`printf(` not `(*(code *)(dat_411040 & ...))(...)`. **Linked ET_EXEC with PT_LOAD**: the decode e2e works in-env (the container has the MIPS toolchain) |
| `cortexm_ccm_vectors_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (357 bytes; generator `cortexm_ccm_vectors_le32.py`, regenerate with `python3 cortexm_ccm_vectors_le32.py`) | the **widened Cortex-M vector-table signature** (`s1_entry` oracle 6, `--option cortexmvectors on`, default-off). Reproduces in one file all three reasons the shipped signature rejects real STM32 firmware: `.isr_vector`@`0x08000000` is `SHF_ALLOC` only **and** sits in a read-only `PT_LOAD` (so it is neither `SHF_EXECINSTR` nor inside a `PF_X` load — cleanflight/betaflight); its `word[0]` is `0x1000fff0`, a stack in STM32F4 **CCM RAM**, outside the architectural SRAM window (cleanflight/betaflight); and its `word[1]` (`Reset_Handler|1` = `0x08008001`) is **not** `e_entry`, which the link script points at `_start`@`0x08008011` (crazyflie/nuttx). `.text`@`0x08008000` holds five two-instruction Thumb bodies `movs r0,#k ; bx lr` for k = 1/7/11/21/0 at `0x08008000`/`04`/`08`/`0c`/`10`, four of them reachable ONLY through a vector slot. `kuna-console/tests/verify_cortexmvectors.rs` is the two-pass e2e: default (option off) registers ONLY `sub_8008010` and even that produces no C (nothing paints `TMode=1`, so the Thumb halfwords are read as A32); with the option on all five register and each decompiles to its constant (`sub_8008004` -> `return 7;`). No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_ptrentry_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (405 bytes; generator `cortexm_ptrentry_le32.py`, regenerate with `python3 cortexm_ptrentry_le32.py`) | **pointer-referenced function entries** (`aif::kuna_ptrentry`, `--option ptrentry on`, default-off). Its vector table is the *shipped*-signature shape (`.text`@`0x08000000` is `AX`, `word[0]` = `0x20001000`, `word[1]` = `e_entry` = `0x08000041`), so nothing here depends on `cortexmvectors`. Carries the two shapes the option must tell apart: `LEAF`@`0x08000048` (`movs r0,#7 ; bx lr`) is reachable ONLY through a `.rodata` function-pointer word at `0x08000060` — no `BL`, no frame prologue, two instructions, so every shipped stage rejects it; and `SWCASE`@`0x0800005c`, byte-for-byte the same shape, whose pointer word at `0x08000058` lies in the **same discovered function** as its target, i.e. the `ldr pc,[pc,r]` switch-table layout that must stay rejected. `reset`@`0x08000040` `BL`s `callee`@`0x08000050` so the walk finds both on its own. `kuna-console/tests/verify_ptrentry.rs` is the two-pass e2e: default registers only `sub_8000040`/`sub_8000050` and `LEAF`'s bytes produce no C at all; with the option on `sub_8000048` registers and decompiles to `return 7;` while `sub_800005c` stays undiscovered either way. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_aifstrict_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (581 bytes; generator `cortexm_aifstrict_le32.py`, regenerate with `python3 cortexm_aifstrict_le32.py`) | **The AIF gap-cursor aligned slide** (`aif::kuna_aifstrict`, `--option aif strict`, which the `aggressive` preset sets; `aif on` restores the defect, GH-299). Same vector-table and 20-helper scaffolding as `cortexm_poolentry_le32` above — the *shipped*-signature vector shape, so nothing depends on `cortexmvectors`, and twenty `movs r0,#k ; movs r1,#k ; movs r2,#k ; bx lr` helpers at `0x080000a0` that clear both of AIF's floors. Two shapes: **THE DEFECT** (`A`@`0x08000140` loads `POOL1`@`0x08000148` = `0x20001000`; the byte-granular cursor rejects `POOL1`, slides one byte, and accepts `0x0800014a`, where the pool word's HIGH halfword `0x2000` decodes as `movs r0,#0` and completes the helpers' fingerprint — and because an accept advances the cursor past the accepted body, the real `B`@`0x0800014c` is never probed, so the phantom REPLACES it; under `aif strict`, `0x0800014a` is 2-mod-4 and not a hole start, the slide goes straight to `B`, and `B` is recovered); and **THE CONTROL** (`C`/`POOL2`@`0x0800015c`/`D`@`0x08000160`, identical except `D` opens `movs ; adds`, a fingerprint nothing shares, so the *aligned* probe at the pool end is REJECTED in both passes — `strict` declines to probe addresses that cannot be instruction boundaries, it never lowers the acceptance bar). `kuna-console/tests/verify_aifstrict.rs` is the two-pass e2e (`aif on`, then `aif strict`) over both. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_aifcorroborate_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (1,165 bytes; generator `cortexm_aifcorroborate_le32.py`, regenerate with `python3 cortexm_aifcorroborate_le32.py`) | **The AIF accept corroboration test** (`aif::kuna_aifcorroborate`, `--option aif precise`, the aligned cursor plus the test; in no preset, GH-313). Same *shipped*-signature vector table as the fixtures above, so nothing depends on `cortexmvectors`, but the fingerprint histogram is stocked with **two** counts on purpose: twenty `movs r0,#k ; movs r1,#k ; movs r2,#k ; bx lr` helpers at `0x08000160` give `movs ; movs` a count of 20 (past AIF's floor of 4, below the corroboration threshold of 50) and fifty `movs r0,#k ; adds r1,#k ; adds r2,#k ; bx lr` helpers at `0x08000200` give `movs ; adds` a count of exactly 50; the reset vector `BL`s all seventy so the walk discovers them. Three shapes follow in the trailing undefined gap, one per branch of `startCount >= 50 || corroborated`: **THE DEFECT** (`U`@`0x08000390` opens `movs ; movs` (20), calls nothing, jumps nowhere and only reaches `bx lr` — upstream's `AggressiveInstructionFinderAnalyzer.java:367` refuses exactly this and kuna never ported it, so it is accepted under `aif strict` and refused under `aif precise`); **THE CORROBORATED CONTROL** (`V`@`0x0800039c`, the SAME count-20 prologue but its third instruction is a `bl` into the discovered `H1`, so upstream's "calls always add info" keeps it in BOTH passes — same count, opposite verdict, which is what proves `precise` tests corroboration rather than raising the count floor); and **THE COUNT CONTROL** (`W`@`0x080003a8`, as uncorroborated as `U` but opening the count-50 fingerprint, so `50 >= 50` keeps it in both passes). `U`'s own interior at `0x08000392` is deliberately a count-50 `movs ; adds` prologue that still reaches the same `bx lr`: a byte cursor released into `U`'s body after refusing it would accept it on the count branch (dropping the reject-claims-its-body pairing turns a 361-entry mid-body cut into a 222-entry mid-body RISE on the 3.4 MB PE witness), and the aligned cursor `precise` runs never probes it, so it is absent in both passes. `kuna-console/tests/verify_aifcorroborate.rs` is the two-pass e2e (`aif strict`, then `aif precise`) over all three shapes plus the cursor pairing. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_poolentry_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (601 bytes; generator `cortexm_poolentry_le32.py`, regenerate with `python3 cortexm_poolentry_le32.py`) | **ARM literal-pool inference** (`aif::kuna_poolentry`, `--option poolentry on`, default-off). Its vector table is the *shipped*-signature shape (`.text`@`0x08000000` is `AX`, `word[0]` = `0x20001000`, `word[1]` = `e_entry` = `0x08000041`), so nothing here depends on `cortexmvectors`. Twenty `movs r0,#k ; movs r1,#k ; movs r2,#k ; bx lr` helpers at `0x080000a0`, all `BL`-reached from the reset vector, clear AIF's two floors at once — `MINIMUM_FUNCTION_COUNT` (20) and `FINGERPRINT_THRESHOLD` (4 functions sharing the `movs ; movs` / 4-byte prologue fingerprint). Three shapes follow: **PHANTOM** (`A`@`0x08000140` loads `POOL1`@`0x08000148` = `0x20001000`, whose HIGH halfword `0x2000` decodes as a dead `movs r0,#0`, so AIF accepts `0x0800014a` and jumps past `B`@`0x0800014c`, which is never probed — with the option on the entry MOVES from `sub_800014a` to `sub_800014c`); **UNPAIRED** (`C`/`POOL2`@`0x0800015c`/`D`@`0x08000160`, identical except `D` opens `movs ; adds`, a fingerprint nothing shares, so no replacement entry exists and the `sub_800015e` phantom must be KEPT — the pairing invariant that takes corpus bodies-destroyed from 531 to 0); and **SPLIT** (`G`@`0x08000168`'s literal resolves onto `F`@`0x08000170`'s own first word, which the Listing never decoded, so the entry moves 4 bytes in to `sub_8000174` and loses `movs r0,#7 ; movs r1,#8` — the single disclosed residue of the corpus measurement, pinned as current behaviour). `kuna-console/tests/verify_poolentry.rs` is the two-pass e2e over all three, plus an `aif off` inertness pin. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_tailcall_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (437 bytes; generator `cortexm_tailcall_le32.py`, regenerate with `python3 cortexm_tailcall_le32.py`) | **tail-call function entries** (`listing::kuna_tailcallentry`, `--option tailcallentry on`, default-off). Its vector table is the *shipped*-signature shape (`.isr_vector`@`0x08000000` is `AX` in a `PF_X` load, `word[0]` = `0x20008000`, `word[1]` = `e_entry` = `0x08008001`), so nothing here depends on `cortexmvectors`. `.text`@`0x08008000` holds one genuine tail call plus the three near-miss shapes the containment model must keep rejecting — every one of the four is reached ONLY by an unconditional `B`, so the naive rule takes all four. `TAIL`@`0x08008020` (`movs r0,#0x2a ; bx lr`) is branched to from `_start`@`0x08008000` across the discovered entry `helper`@`0x08008010`, so it crosses a function boundary and is **accepted**; `.Lbody`@`0x08008038` stays inside `loopfn`@`0x08008030`'s own entry-ordered region (the rotated-loop-head case) and is rejected; `EPI`@`0x08008058` opens `pop {r4,pc}` (a shared epilogue) and is rejected; `SPIN`@`0x08008060` (`movs r0,#0 ; b .`) never terminates and is rejected. `kuna-console/tests/verify_tailcallentry.rs` is the two-pass e2e: default registers five functions and emits `TAIL`'s body inside `sub_8008000`; with the option on `sub_8008020` registers and decompiles to `return 0x2a;` while the other three stay undiscovered. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `cortexm_falseentry_le32` | hand-assembled, **stripped** bare-metal ARM Cortex-M ELF32 (569 bytes; generator `cortexm_falseentry_le32.py`, regenerate with `python3 cortexm_falseentry_le32.py`) | **interior entries** (`listing::kuna_falseentry`, always on with `listing` + `funcstart_patterns`). Same *shipped*-signature vector table as the fixtures above. The prologue-pattern and frame scans plant three entries inside real functions: `0x08008026`, a `push {r4,lr}` after `clamp`'s predicated `it eq; bxeq lr` (run into by its skip); `0x08008046`, a `push {r4,lr}` after `pick`'s `bx lr` that only `pick`'s `cbz` reaches; and `0x08008084`, the frame push of `handler`@`0x08008080`, which only a `.rodata` pointer reaches and whose `ldr; cbz` prefix sits in the gap the planted entry splits. `orphan`@`0x08008068` is a pattern-only function after `fatal`'s `bl spin` (never returns) and a `nop`, and must stay. `kuna-console/tests/verify_falseentry.rs` pins the inventory (the three planted entries gone, `handler` an entry of its own and decompiling whole); `tests/cli/false-entry-inside-shrink-wrapped-function.json` is the CLI probe. No cross toolchain on this host emits a bare-metal STM32 link layout, hence the byte-by-byte generator |
| `function_boundary_return_x86_64` | hand-written ELF64 assembly (source `function_boundary_return_x86_64.s`; rebuild with `as` + `ld` commands in the source header) | **shared return at a real function boundary.** `shared_wrapper` reaches the one-byte STT_FUNC `callable_ret` only by fall-through, while `ret_caller` calls that same RET directly, proving the entry is genuine and must remain inventoried. `after_ret` makes flow beyond the admitted RET visible. `ordinary_first` falls into an ordinary MOV entry and is the hard-bound control: default must not absorb `ordinary_next` (11 vs 22 with `funcboundflow off`). The direct- and computed-branch entry pairs prove that instruction-terminal branches are still bounded because following them can consume more code. |
| `entry_ret_dispatch_i386` | project-authored static i386 ELF from `entry_ret_dispatch_i386.s` (`gcc -m32 -nostdlib -no-pie -Wl,-e,entry_dispatch`, 9 KB), whose ELF entry is `entry_dispatch`@`0x8049000` | `entryretdispatch` (DIV-168). `entry_dispatch` is three `push <continuation>; push [slot]; ret` links, reduced from the bm3 entry stub; all three calls and both later continuations must be recovered. `ordinary_ret`, `immediate_ret`, `incoming_return_ret`, `computed_ret`, and `constant_ret` preserve ordinary RET, RET-immediate, copied incoming-return-address, slot-computed RET, and unrelated constant-target RET semantics. `adjusted_fallthrough_ret` discards an exact fall-through push and `unrelated_fallthrough_store_ret` writes it to unrelated memory. `negative_displacement_ret` overwrites the continuation through `[eax-4]` and would execute the helper twice, `conditional_bypass_ret` has a path reaching RET without setup, and `partial_sp_ret` destroys the ESP relation through a partial SP write; all remain returns. `kuna-cli/tests/entry_ret_dispatch_cli.rs` covers the recovery and explicit RETURN precedence; `tests/stages/kuna-entryretdispatch.xml` is the stage case; `tests/cli/entry-point-ret-dispatch.json` is the promoted acceptance. |
| `funcstart_patterns_x86_64` | **stripped**, statically-linked **x86-64** ELF, `gcc -O2 -fno-asynchronous-unwind-tables -fcf-protection=none -no-pie -fno-pic -fno-stack-protector` (source `funcstart_patterns_x86_64.c`) | the **full byte-pattern function-start** pass (`s1_entry::FuncStartPatternPass`, `--option funcstart_patterns on`, default-off): a `static` helper `widget`@**`0x401130`** has the prologue `push rbx; mov rbx,rdi` (`53 48 89 fb`) preceded by an 8-byte NOP pad (`0f 1f 84 00 00 00 00 00`). That is the FULL upstream `<patternpairs>` postpattern `0x534889fb` (PUSH RBX; MOV RBX,RDI) gated by the NOP prepattern `0x0f1f840000000000` — but it is **not** one of the three bare x86-64 prologues the always-on minimal oracle (`entry_disc` oracle 5) ports, and `widget` carries **no symbol** (stripped, `static`), **no `.eh_frame` FDE** (`-fno-asynchronous-unwind-tables`), and is not `e_entry`/INIT/FINI/`main`. So `widget` is discoverable **only** via the full pattern set: `kuna-console/tests/verify_funcstart_patterns.rs` asserts `sub_401130` is found + decompilable with `--option funcstart_patterns on` and **NOT** registered by default. The other helper `ext`@`0x401170` is `T`/global (stripped). Pinned VMAs read from the un-stripped build's `nm` (`widget`=`0x401130`, `ext`=`0x401170`, `main`=`0x401020`). |
| `callproto_x86_64` | x86-64 shared object, not stripped (2736 bytes; source `callproto_x86_64.c`, which carries the build recipe) | A call-site prototype. `report`@`0x1370` calls the variadic function pointer `logger` (slot `0x2458`) at `0x1392` and again by a tail jump through `r8` at `0x13b0`, where the target register is read as a fifth argument. Drives `kuna-cli/tests/call_site_prototype.rs`; `tests/stages/kuna-callproto.xml` embeds its `.rodata` and `.text` |
| `aif_gap_x86_64` | **STRIPPED** dynamic PIE x86-64 (`-O0`), no unwind tables (source `aif_gap_x86_64.c`) | Aggressive Instruction Finder gap-walk (`s1_aif`, the third Listing/xref consumer; the kuna analog of Ghidra's `AggressiveInstructionFinderAnalyzer`, **gated off** by default). 24 handlers `h0..h23` are called DIRECTLY from `main` (`sub_13c9`, recovered via the PIE `_start`→`main` `lea rdi,[rip+main]` idiom), so the recursive-descent Listing walk reaches them — clearing Ghidra's `MINIMUM_FUNCTION_COUNT` (20, here `function_count`=33) — and their identical `push rbp; mov rsp,rbp; mov edi,-0x14(rbp); …` prologue stocks the function-start fingerprint histogram (one bucket shared by 25 functions, ≥ the acceptance threshold 4). `hidden_handler`@`0x13ae` is the gap target: it is in **no** symbol table (stripped), has **no** `.eh_frame` FDE (built `-fno-asynchronous-unwind-tables`), and is **never** the target of a static CALL — its address lives ONLY in the const `.rodata` function-pointer `table`@`0x3df0` (slot 1=`0x3df8`, an `R_X86_64_RELATIVE` reloc → `0x13ae`), which `main` indexes with a `volatile` (unfoldable) value and calls via `call *reg`. So entry-disc + funcsyms + the static walk all miss it (`main` renders the call as `(**(code **)(…0x3df0))(…)`, unresolved). With `--option listing on --option aif on`, AIF's gap-walk fingerprint-matches `hidden_handler`'s prologue + valid-subroutine-checks it (a clean `ret`, 11 instructions) and emits it as a discovered entry → `sub_13ae`, decompilable by name. Default (off) leaves it undiscovered (byte-identical parity). Drives `kuna-console/tests/verify_aif.rs` |
| `aif_inside_insn_x86_64` | 4.8 KB stripped static x86-64 ELF built from `aif_inside_insn_x86_64.s` (`llvm-mc -triple=x86_64 -filetype=obj aif_inside_insn_x86_64.s -o a.o`; `ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start a.o -o a`; `llvm-strip --strip-all a -o aif_inside_insn_x86_64`; LLVM 22.1.2, LLD 21.1.8), SHA-256 `baad18ee5a2892c61327ff7afbd0715150340edc6573fc3491974608644c632d` | the gap walk's linear decode (`aif/kuna_aiflinear.rs`): `_start` calls 24 functions (0x401090..0x401200) that open with `push r15; push rbx`, so the fingerprint (PUSH, PUSH, 3 bytes) is common; nothing reaches `hidden` (0x401220), which opens like musl's `pthread_create` with the rare `push r15; pxor xmm0,xmm0`, and whose `push r14` at 0x40122b puts `56` at the 4-aligned 0x40122c, where `56 41 55` reads as `push rsi; push r13`; `found` (0x401260) is unreferenced and opens with the common pair at an instruction boundary. Read by `tests/stages/kuna-aiflinear.xml` |
| `alignednew_x86_64` | tiny non-PIE x86-64 ET_EXEC built `-nostdlib -static` from hand-written asm (source `alignednew_x86_64.s`), not stripped | the **forward** direction of call-site argument reconciliation (`option calleearityfwd`, DIV-103, P4; e2e `kuna-cli/tests/decompile_cli.rs`, stage `tests/stages/kuna-calleearityfwd.xml`, promoted probe `tests/cli/argument-recovery-knobs-still.json`). MSVC's aligned `operator new` shape on SysV: `caller`@`0x401010` calls `callee`@`0x401000` from BOTH arms of `cmp $0x1000,%rdi`. The large arm writes a fresh `rdi` (`lea 0x27(%rdi),%rax; cmp %rdi,%rax; jbe bail; mov %rax,%rdi; call`) and keeps its argument; the small arm passes `rdi` live-in (`test %rdi,%rdi; jz zero; call`), so `Funcdata::only_op_use` rejects the trial on the guard's `CPUI_CBRANCH` and the argument is dropped. The small arm is laid out SECOND and reached by a forward branch, which is what puts its call spec FIRST in `qlst` order: `calleearity` (which reconciles only against an already-final sibling) has no witness yet and declines, and only the end-of-pass retry rescues it. Default renders `callee(a0)` / `callee(a0 + 0x27)`; `--option calleearityfwd off` and `--option calleearity off` both restore `callee();`. Hand-written asm because no compiler emits this shape without a libc allocator behind it |
| `covercopy_x86_64` | non-PIE x86-64, `gcc -O0 -no-pie -fno-pic -fno-stack-protector`, not stripped (source `covercopy_x86_64.c`) | the two **P6 Cover-extension miscompilations** (`kuna-console/tests/verify_cover_miscompile.rs`, DIV-47). `lookup_service` has three `return name;` guards sharing one `-O0` epilogue with a `lookup()` call clobbering the return register in between — checks the returned pointer and warning count across all failed and successful lookup paths by executing emitted C (`Merge::checkCopyPair`'s dominance range needs `addRefPoint`, `merge.cc:1121`; without it the emitted C returns NULL where the binary returns the parameter). `two_selects` has two `cond ? g_step : 0` phis both inlined into one `emit(...)` argument — pins that they stay two variables (`Merge::markImplied` must dirty its operands' Covers, `merge.cc:1595-1605`, and a Varnode `coverdirty` must reach its HighVariable, `varnode.cc:377-378`; without it the argument subtracts the second select twice). Both assertions are on the VALUE-carrying statement, not a line count |
| `hostile_size_low32_x86_64` / `hostile_size_neg_x86_64` / `hostile_size_sane_x86_64` | three byte-identical non-PIE x86-64 programs (`gcc -no-pie -nostdlib -e main`, sources beside them) differing ONLY in the `st_size` of the data symbol `g_a`@`0x402000`: `0x100000000`, `0xfffffff0`, and `8` | the **symbol-extent clamp** (GH-339, `kuna-console/tests/verify_hostile_symbol_sizes.rs`). `st_size` is a 64-bit ELF field no header check validates, and arm 4a of `commit_analysis_output` narrows it to the type factory's `int4`. Narrowing BEFORE the clamp let two classes through: low-32-zero truncated to a size-0 type, which `add_symbol_internal` rejects — and because the commit applies its arms in place with `?`, that one symbol aborted the WHOLE commit (`kuna functions` exited 1 with nothing, and the stash is `mem::take`n so a retry commits nothing); sign-bit-set truncated to a NEGATIVE size that indexed the type factory's caches out of bounds and aborted the PROCESS (exit 101). All three fixtures must now load with `g_a` named. The sizes come from the assembler (`.size g_a, …`) — nothing is byte-patched after the link, so they rebuild reproducibly. Neither parity corpus can cover this: both are symbol-less bytechunks that never construct an `ObjectLoadImage` |
| `switchtable_i386` / `switchtable_x86_64` | two tiny non-PIE ELF `dispatch` routines built `gcc -nostdlib -no-pie -Wl,-Ttext=0x100000 -e dispatch` from hand-written asm (sources `switchtable_i386.s` / `switchtable_x86_64.s`), 9 KB each | **jump-table following** in the on-demand xref walk (`listing/kuna_switchtable.rs`; e2e `kuna-console/tests/verify_switchtable.rs`, CLI probe `tests/cli/string-ownership-misses-literal.json`). Each is the reduction of crackmes.one/60be2ad433c5d410b8842c95, whose window procedure dispatches `JMP dword ptr [EAX*0x4 + 0x4017c4]` and whose case bodies — and the literals they push — were invisible to `kuna xrefs` / `kuna strings`. Four cases push a distinct literal and the default arm pushes a fifth; the default arm is reached by the `JA`, so it was always attributed and is the control. The two differ in table stride (`.long` / `.quad`) and in how the literal is materialized (`PUSH imm32` / RIP-relative `LEA`). VMAs pinned in the e2e: `dispatch`@`0x100000` and the table@`0x101000` in both; the dispatch is `0x100009` (i386) / `0x100007` (x86-64) |
| `overlaplocals_i386` | project-authored static i386 ELF assembled from `overlaplocals_i386.s` (`as --32`, then `ld -m elf_i386 --build-id=none`), with `overlap_bytes` copying three ten-byte literals through EAX/AX/AL/AH into escaped stack buffers inside a loop | the receive-side invariant for overlapping subregister locals: each two-byte owner is declared once and both byte-piece references bind to that whole object under default, Ghidra naming, `dedupvardecls off`, and whole-binary JSON output. The fixture is independently authored under this repository's Apache-2.0 license and contains no dataset bytes. The promoted cases are `tests/cli/overlapping-subregister-temporaries-receive.json` and its `overlapping-subregister-locals-{ghidra,dedup-off,whole-binary-json}.json` siblings |
| `switchtable_pic_x86_64` (ELF, 9 KB, source `switchtable_pic_x86_64.s`, same `gcc -nostdlib -no-pie -Wl,-Ttext=0x100000 -e dispatch` recipe) / `pe_switchdelta_x86_64.exe` (PE32+, 3 KB, generator `pe_switchdelta_x86_64.py`, regenerate with `python3 pe_switchdelta_x86_64.py`) | the **delta-encoded** jump table (GH-456, same module and e2e as the pair above; CLI probe `tests/cli/xrefs-callees-not-complete.json`). Neither half of the shipped rule holds on these: the table base is materialized by an instruction of its own — so the dispatch names no address at all — and the entries are signed 32-bit displacements rather than pointers. The ELF is the gcc form (`lea jt(%rip),%rdx; movslq (%rdx,%rax,4),%rax; add %rdx,%rax; jmp *%rax`, base == table) with four cases each `LEA`ing a distinct literal; the PE is the MSVC form (`LEA RDX,[__ImageBase]; MOV ECX,[RDX + RBX*0x4 + 0x2000]; ADD RCX,RDX; JMP RCX`, base != table) whose four case bodies each hold a direct `CALL` nothing else in the image reaches, which is the reporter's missing-callee symptom. `.pdata` gives the PE's functions RUNTIME_FUNCTIONs so the inventory finds them without symbols. VMAs pinned in the e2e: `dispatch`@`0x100000` / `0x140001040`, the branch at `0x100015` / `0x14000105d`, the table at `0x101000` / `0x140002000`. No Windows toolchain on this host, hence the byte-by-byte PE generator |
| `switchtable_gcc_x86_64` (ELF, 10 KB, source `switchtable_gcc_x86_64.s`, same recipe with `-e o0_dispatch`) | the jump-table dispatches gcc emits that the reference walk could not read: the `-O0` chain (base in the unscaled index slot, `cltq` of `eax`, range check ten instructions up), `-O2` with the case bodies' pushes scheduled between the `ja` and the jump, a flag-neutral store between the compare and its `ja` with a `sub` in the chain, a base hoisted into `%r13` across a call, a `.cold` fragment that reaches its parent's dispatch before the parent's prologue, a `jb` check that bounds the selector from below ahead of an adjacent table, and an `and`-masked index under a lower-bound-only check. Every case body calls or tail-jumps to a function nothing else reaches. `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` builds the C repro with gcc and Clang |
| `switchflow_x86_64` (ELF, 7 KB, source `switchflow_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e hoisted`; binutils 2.38) | jump-table dispatches whose base or range check lies past the reference walk's straight step back from the jump (issue #1824, `listing/kuna_switchflow.rs`): clang's base hoisted above a loop and an if/else whose taken arm follows the other arm's `jmp` (`hoisted`), MSVC's one `__ImageBase`-style base for two switches, the second dispatched after the first's case `jmp`s (`shared`), a range check twenty instructions up (`far_guard`), and MSVC's far `jae` on the register the table index was copied from, whose table is followed by `shared`'s, measured from the same base (`far_copy`); and four that read nothing: a far check of another register (`far_other`), a far check a branch bypasses (`far_joined`), a base above a block boundary under a check of the byte count rather than the index (`crossed_other`), and a far check of the register a call then returns in (`far_call`). Every case body calls or tail-jumps to a function nothing else reaches; the tables sit in `.text`, as MSVC places them. `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs --to` |
| `switchflow2_x86_64` (ELF, 8 KB, source `switchflow2_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e map_after`; binutils 2.38) | more jump-table dispatches whose base lies past a block boundary (issue #1824 follow-up, `listing/kuna_switchflow.rs`): MSVC's byte-index switch, whose range check bounds a byte table that maps ten selector values onto a four-entry jump table, dispatched after another switch's case `jmp`s on the same base, its jump table followed by another measured from that base (`map_after`), and a dispatch block three branches of an `&&` chain enter, under a base hoisted above the loop (`chain`); and five that read nothing: a byte table that skips a value (`map_sparse`), a check of another register than the byte table's index (`map_other`), a run that loads another base between its branches into the dispatch block (`chain_write`), a run another branch enters between them (`chain_entered`), and branches into the dispatch block from two runs (`chain_split`). Appended after those (so their addresses hold): MSVC's halfword-index switch, its halfword table indexed `*2` and its jump table followed by another (`map_half`), and three that read nothing: a byte table indexed `*2` (`map_stride`), a halfword table indexed `*1` (`map_unscaled`), a sign-extended byte table (`map_movsx`), and a run that loads another base past the branches the walk has decoded when it reaches the dispatch (`chain_late`). `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs --to` |
| `switchflow3_x86_64` (ELF, 7 KB, source `switchflow3_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e held`; binutils 2.38) | jump tables from issue #1824's second follow-up (`listing/kuna_switchflow.rs`), each followed by another table: MSVC's range check against a register that holds one constant on every decoded path into the loop head (`held`), which is read, as is the same check with `jae`, which admits one case fewer and whose table is followed by a case address measured from the same base (`held_jae`, appended after the tables so the addresses above hold); and nine that read nothing: three indexes built from comparisons with no range check, whose table an unreachable `default` would size by the case labels, a `cmov` plus a `setae` (`region`), clang 21's `seta`/`sbb`/`seta` (`region_sbb`), and clang's 0, 1, 2 or 4 from `lea` of twice a `setae` and two `cmov`s (`region_hole`), a bound register the loop's latch overwrites (`held_write`), a check of two registers neither of which is the index (`held_other`), a loop head two branches enter (`held_two`), a bound register set from an argument (`held_arg`), an index that adds a loaded byte (`region_load`), and an index a branch enters halfway through (`region_join`). `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs --to` |
| `switchflow4_x86_64` (ELF, 9 KB, source `switchflow4_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e chain_skip`; binutils 2.38) | jump tables of a switch in a loop as gcc 11, clang 14, clang 21 and clang-cl build issue #1824's `bound_in_register` and `loop_ifelse_switch` (`listing/kuna_switchchain.rs`), each followed by another table: a range check above a check of another argument (`chain_skip`), the same with the base set ahead of the loop a `jmp` enters (`chain_jmp`), a base set ahead of a loop whose head holds the check (`loop_base`), and one kept in a callee-saved register across the loop's calls (`loop_calls`); a range check above a check of memory, which the chain rule passes up and the index's own check up the run (`listing/kuna_guardvalue.rs`) reads (`chain_memory`); and three that read nothing: a second check of a value computed from the index, which leaves two of the four values the first admits (`chain_derived`), a base the latch sets to another table (`loop_write`), and a base in a register a call on the latch does not preserve (`loop_clobber`); appended after the tables, a check that admits six values above a four-entry table, as an unreachable `default` leaves it, followed by the next function's table (`chain_short`, then `chain_next`, whose own table is read) or by the same function's second table (`chain_pair`); appended after those, the same wider check above a table followed by a second switch's whose base is set ahead of a loop and kept across a call, which reads nothing (`chain_named`), `cmp $4,%dl; jb` into the dispatch with the error path falling through ahead of it, each table followed by the next (`chain_jb`, `chain_jb_next`), and a loop whose head reads its table and whose latch, entered by every case and fallen into from the last one's `and $1`, reads nothing (`loop_mask`). `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs --to` |
| `switchflow5_x86_64` (ELF, 7 KB, source `switchflow5_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e shared_plain`; binutils 2.38) | MSVC's switch whose `default` body is also one of its own table's targets, entered by the range check's `ja` and by the table jump right below it, with an `&&` chain in that body ahead of a second switch on the same base (issue #1824's third follow-up, `listing/kuna_switchflow.rs`): after a plain table (`shared_plain`) and after a byte-index one (`shared_map`), both read; and three that read nothing: a run that loads the second table's base between the `ja` and the table jump (`shared_write`), a run another branch enters between them (`shared_entered`), and a case body that loads another base and jumps into the `default` body (`shared_case`). Every second-switch case body calls a routine with no symbol that nothing else reaches. `kuna-console/tests/verify_switchtable.rs` pins each dispatch's exact case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs --to` |
| `switchcount_x86_64` (ELF, 9 KB, source `switchcount_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e _start`; binutils 2.38; SHA-256 `ea724a791365bc2ae26ffef840d76ff79a66414f0437e4519b88daae217c8cb4`) | jump tables laid out back to back, each case body calling a routine with no symbol (0x1000d0 to 0x1001c0) that nothing else reaches (issue #1824, `listing/kuna_switchtable.rs`): `abs_ja` (0x100020, `cmp $3; ja`), `abs_open` (0x100049, no range check) and `abs_jae` (0x10006a, `cmp $4; jae`) jump through absolute tables the instruction names (`jmp *t(,%rax,8)`), `rel_jae` (0x100093, `cmp $4; jae`) through a relative table. The word after `abs_jae`'s table names `lone_ae` (0x1001d0) and the fifth word of `rel_jae`'s names `lone_re` (0x1001e0), routines nothing reaches. `abs_latch` (0x1001eb, `cmp $3; ja`, not called) jumps through its absolute table at its loop's head and again at the latch (0x10022a), which one case body enters through `and $1`. Each table has four cases: read to the first word that is not code, `abs_ja`'s ran on to 13 entries and `abs_open`'s to 9, and a `jae` read as `ja` took the routine after it as a fifth case. The `and $1` on one path into the latch must not bound its table. `kuna-console/tests/verify_switchtable.rs` pins each dispatch's cases and callees, `kuna-cli/tests/switchextent_cli.rs` each dispatch's jumps through `kuna xrefs --from` with `switchextent` on and off, and `tests/stages/kuna-switchcount.xml` the functions listed |
| `byteguard_x86_64` (ELF, 11 KB, source `byteguard_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e _start`; binutils 2.38; SHA-256 `ca67d64fda929fae0a737c164a1640233a1d6dc6fcec632f4245584560282475`) | jump tables whose range check compares the index's value in another register (issue #2226, `listing/kuna_guardvalue.rs`), as clang builds libLLVM's `PPCTargetLowering::LowerAsmOperandForConstraint`: `movzbl (%rcx),%r9d; lea -0x49(%r9),%eax; cmp $7,%al; ja`, then eax reused, a check of another value (`cmp $0x40,%r11; ja`) and `add $-0x49,%r9d` ahead of the `movslq` table read. Each table is followed by the next and every case body calls its own `t_*` routine. Read, eight cases: the byte check with the other check within sixteen instructions of the jump (`near_other`, read as 56 entries before), the same with `cmp $7,%eax` (`near_dword`), the byte check past sixteen instructions (`far_other`, read as none before), and `cmp $0x49,%al; jb` above `cmp $0x50,%al; ja` on a copy of the byte (`two_sided`, read as 64 entries before); read, eight entries, the first two going to the default: `lea -0x4b(%r9),%eax; cmp $5,%al`, which lets the index be 2 to 7 (`unused_head`, placed after the callees with its own, not called from `_start`, whose table comes first, read as 64 entries before); read nothing: `lea 5(%r9)`, whose byte wraps, with and without the near check (`near_wrap`, `far_wrap`), a byte check of a 32-bit load (`far_wide`), and a path loading another index jumping in below the check (`far_join`). Read as before, four cases: `cmp $-5,%edx; jae` on `lea -0x3f(%rcx),%edx` above `add $-0x2b,%ecx`, which bounds nothing and states a count past the table cap, so the table, which sits in `.text`, is read as far as its entries are code (`wide_open`, clang 21's libclang-cpp, after `unused_head`'s callees and not called from `_start`). `kuna-console/tests/verify_switchtable.rs` pins each dispatch's case list and each callee's caller; `kuna-cli/tests/xrefs_switch_case_calls.rs` checks the same through `kuna xrefs` |
| `unreadtable_x86_64` (ELF, 9 KB, source `unreadtable_x86_64.s`, `as` then `ld -Ttext=0x100000 --build-id=none -e resolved`; binutils 2.38) | computed jumps for the reference walk's unread-table record (issue #1824, `listing/kuna_unreadtable.rs`): three that index a jump table the walk cannot read, gcc `-fipa-ra`'s base kept in caller-saved `%r8` across a call (`caller_saved`), a float-derived index no range check bounds (`unguarded`) and glibc strcpy's `bsf`-derived one (`bit_index`); one whose table it reads (`resolved`); and nine that index none: a tail call through a field, an argument, an import slot read by the jump and by a load ahead of it, a virtual method, a returned pointer, an array of function pointers passed in, and a table of functions in `.data` dispatched before and after the epilogue (`via_*`). Every case body and jump target is a function nothing else reaches. `kuna-cli/tests/xrefs_unread_tables.rs` checks the `coverage.notes` `kuna xrefs` gives each |
| `picpool_arm_le32` | 1,297-byte A32 ARM ELF assembled byte by byte by `picpool_arm_le32.py` (no ARM cross toolchain on this host), mapped entirely under 0x1000 | **PIC pool composition** in the on-demand xref walk (`listing/kuna_picpool.rs`; e2e `kuna-console/tests/verify_picpool.rs`, CLI probe `tests/cli/arm-pic-literal-pool.json`). The reduction of crackmes.one/68d40081224c0ec5dcedc2d2, whose `main` forms every string address as `ldr rX,[pool] ; add rX,pc,rX` — the pool word is a signed displacement, not a pointer, so following it as one declines and the literals were referenced by nothing. `uses_prompt`@`0x420` is the adjacent pair and `scheduled`@`0x430` the same pair with two instructions in between; `no_pc`@`0x448` is the control, `add r0,r0,#4` on a word whose sum IS a mapped literal. The low mapping is load-bearing: it holds the `checkOperands` 4096 floor off the composed address, as the witness does |
| `branchtable_arm_le32` | 73 KB static A32 ARM ELF built from `branchtable_arm_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc -O2 -marm -fPIC -no-pie`, command in the source; SHA-256 `93b3aa37fc16c266959a8e8d4f47a117e96fcdae82aeff124b185f7f84bb5126`), a fixed-address executable mapped at 0x10000 | **A32 jump tables in the reference walk** (`listing/kuna_a32switch.rs`, read by `listing/xrefs.rs`; e2e `kuna-console/tests/verify_branchtable.rs`). `add_dispatch`@`0x100fc` switches through `addls pc,pc,r5,lsl #2` and a table of `b` instructions, `ldr_dispatch`@`0x10274` through `ldrls pc,[pc,r5,lsl #2]` and a table of words; both make the GOT base in r6 before the dispatch, and each of the five cases reads a callback's slot through it, calls `set_timeout` and forms a string. `early_dispatch`@`0x103ec` branches into its `addls` dispatch ahead of the `cmp` guard, so the walk reaches the dispatch first. The dispatch is written with `asm goto` because GCC 14 compresses ARM-state switch tables to bytes |
| `a32tablefp_arm_le32` | 5.4 KB static A32 ARM ELF assembled from `a32tablefp_arm_le32.S` (GCC 14.2 `arm-linux-musleabihf-gcc`, `-c` then `-nostdlib -static -no-pie -Wl,-Ttext=0xff000`, command in the source; SHA-256 `1443ee449bd6b23570d491d707ebe1692ab8b8c68c3b20e0b7f6f0fa903a1ac1`), mapped at 0xff000 | **Predicated computed jumps that are no A32 table** (`listing/kuna_a32switch.rs`, `listing/xrefs.rs`; e2e `kuna-console/tests/verify_branchtable.rs`). `guarded`@`0xff014` falls through `bl __stack_chk_fail` into a pool whose word `0x000ff128`@`0xff020` decodes as `andeq pc,pc,r8,lsr #2`; `slots8`@`0xff028` dispatches through `addls pc,pc,r0,lsl #3`, `unscaled`@`0xff05c` through `add pc,pc,r0` behind `bhi`, and `oddword`@`0xff07c` through an `ldrls` table whose third word has bit 0 set |
| `a32compact_arm_le32` | 8.8 KB static A32 ARM ELF built from `a32compact_arm_le32.c` (GCC 14.3 Buildroot `arm-linux-gcc -marm -march=armv7-a -Os -fpie -ffreestanding -nostdlib -static`, command in the source; SHA-256 `817f59c8541bc6ad27a7af2c67c933890ecc128633f6b5cffe486a5a8b02aea3`) | **A32 compact switch tables** (`listing/kuna_switchtable.rs`; e2e `kuna-console/tests/verify_branchtable.rs`). `byte_dispatch`@`0x100a0` dispatches at `0x100b8` through `ldrb r0,[r3,r0]; add pc,pc,r0,lsl #2` over 14 byte offsets in `.rodata` at `0x11db8`, reached through a literal-pool offset from the PC; `half_dispatch`@`0x10114` doubles its index after `cmp r0,#5; bhi` and dispatches at `0x10134` through `ldrh`. Each case calls its own `mark_*` |
| `a32compactslot_arm_le32` | 960-byte static A32 ARM ELF assembled from `a32compactslot_arm_le32.S` (Debian binutils 2.44 `arm-linux-gnueabihf-as -march=armv7-a`, then `arm-linux-gnueabihf-ld -static -e _start`, command in the source; SHA-256 `3be8e5fd702dfaa7a0618b1975b4798ac811cb5949a02982e7b4d1c7dc8fef89`) | **`ptrentry` and the A32 compact-switch slot** (`analyzers/aif/kuna_ptrentry.rs`; e2e `kuna-console/tests/verify_ptrentry.rs`). `dispatch`@`0x10064` dispatches at `0x1007c` through `ldrb r0,[r3,r0]; add pc,pc,r0,lsl #2`; the nop slot at `0x10080` precedes the first case at `0x10084`, and `other`'s literal pool holds `0x10081` |
| `interior_xref_arm_le32` | 2148-byte static A32 ARM ELF assembled from `interior_xref_arm_le32.S` (Debian binutils 2.44 `arm-linux-gnueabihf-as -march=armv7-a`, then `arm-linux-gnueabihf-ld -static -e _start`, command in the source; SHA-256 `9cf3b9bc681168792a3e986ca84ca6dce24fb54052597e17a08eed0a8b7a4ebe`) | **A gap-walk start inside a sized function symbol, walked as that symbol's code** (`listing/xrefs.rs`; `kuna-cli/tests/xref_body_ownership.rs`). `dispatch`@`0x10270` (64 bytes) jumps at `0x1027c` through `add pc,pc,r3` to a case at `0x10284` that opens with the `push {r4, lr}; mov r4, r0` prologue of `f00`..`f23`, forms `message`@`0x102b4` at `0x10290` and calls `sink`@`0x1026c` at `0x10294`; the `$d` words at `0x102a0` decode as the same case calling `decoy`@`0x102b0` |
| `interior_adrtable_thumb`, `interior_adrtable_thumb_nomap` | 1956- and 1808-byte static Thumb-2 ARM ELFs assembled from `interior_adrtable_thumb.S` (Debian binutils 2.44 `arm-linux-gnueabihf-as -march=armv7-a`, `arm-linux-gnueabihf-ld -static -e _start`; the `_nomap` copy then has every `$a`/`$d`/`$t` mapping symbol stripped by `arm-linux-gnueabihf-objcopy`, commands in the source; SHA-256 `64f9a0890751582edfb3b884e11412cbbedaff560e7a4d6fe9028c572ce1914b` and `56f5e7f590ccbc70ff59b83edb9d5eafc79299289753d5d62f0912de042575e8`) | **An interior walk needs a mapping symbol to say its start is code** (`listing/xrefs.rs`; `kuna-cli/tests/xref_body_ownership.rs`). `dispatch`@`0x101a6` jumps through `adr r3, table; ldr.w r5, [r3, r5, lsl #2]; add r3, r5; bx r3` to a case at `0x101c4` that calls `sink`@`0x101a4` at `0x101cc`; the table's words from `0x101b8`, under `$d`, decode as the same case calling `decoy`@`0x101d8`. Without mapping symbols neither is walked |
| `interior_table_i386` | 1892-byte static i386 ELF assembled from `interior_table_i386.S` (Debian binutils 2.44 `as --32`, then `ld -m elf_i386 -n -static -e _start`; SHA-256 `a37f755a9b8c6e5d714118b678ed3a308f4f7ed7cee7c72aa488cb43e8e7e6a6`) | **An image without mapping symbols walks no interior start** (`listing/xrefs.rs`; `kuna-cli/tests/xref_body_ownership.rs`). `disp`@`0x804806d` jumps through `table`@`0x80480d0`, read at an index and offset by a register, to cases at `0x8048090` and `0x80480b0` that call `sink`@`0x8048060` at `0x804809b` and `0x80480bb`; the bytes from `0x80480e0` decode as a case calling `decoy`@`0x8048068` and nothing reads them; neither the cases nor those bytes are walked |
| `predjump_arm_le32` | 1.6 KB static ARM ELF (A32 and Thumb-2) built from `predjump_arm_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc -O2 -marm -fPIC -no-pie`, command in the source; SHA-256 `8bf1b1c714fb61c6de64b79b38417cf1deda04f4026363bf80f44d7a2e12db29`), a fixed-address executable mapped at 0x10000, with a one-word `.got` so picpool reads its Thumb literal copies | **Predicated computed jumps beside A32 jump tables** (`listing/classify.rs` `Classified::predicated_skip`, read by `listing/xrefs.rs` and `listing/walk.rs`; e2e `kuna-console/tests/verify_predjump.rs`). `pool_skip`@`0x10094` (A32) and `pool_skip_t`@`0x100ac` (Thumb, `it ne`) load a pool offset, skip a predicated `bxne r3` and form a string with `add rN,pc,r2` after it; `bail`@`0x100c0` exits through `bxne r0` or `bl abort` and `bail_caller`@`0x10114` calls it; `unguarded`@`0x100d8` is an `ldr pc,[pc,r0,lsl #2]` table with no range check right after `pool_tail`'s pool word. The functions are written in top-level asm |
| `gotxref_arm_le32` | 71 KB static A32 ARM ELF built from `gotxref_arm_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc -O2 -marm -fPIC -no-pie`, command in the source; SHA-256 `7fd54d44cf3d1e1464abd08a9d593f59d2ac94225a50dc2f2eff311b0aaecfb2`), a fixed-address executable mapped at 0x10000 | **GOT bases and mapped-looking displacements** in `picpool` (`listing/kuna_picpool.rs`; e2e `kuna-console/tests/verify_gotxref.rs`). `arm_timers`@`0x100cc` makes the GOT base in r6 around a call, keeps it across a call and a branch join, and reads the slots of `on_expire` and `on_rearm` through it (`ldr r3,[r6,r3]`), which the linker filled with no relocation; `_start` reads `table`'s slot the same way. `table` sits between the code and the strings so every string displacement is itself a mapped address, which must be composed with the PC and never filed as a pointer |
| `gotxref_thumb_le32` | 73 KB static Thumb-2 ARM ELF built from `gotxref_thumb_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc -O2 -mthumb -march=armv7-a+fp -fPIC -no-pie`, command in the source; SHA-256 `1c40aee5537ecf6b073a3278ca0bf5ba27eba51afd4a7188b95b3fbd5bf56047`), a fixed-address executable mapped at 0x10000 | The Thumb counterpart of `gotxref_arm_le32` for `picpool` (e2e `kuna-console/tests/verify_gotxref_thumb.rs`). Thumb's literal loads (16-bit and `ldr.w`) lift as copies out of the image, not loads. `arm_timers`@`0x100f8` makes the GOT base in r6 and reads the slots of `on_expire` and `on_rearm` across a call and a join; `pick_timer`@`0x10164` dispatches through a `tbb` table whose cases each read a callback slot through the dispatch's base; `far_timer`@`0x10218` makes its base and a string with `ldr.w`; the slot words carry the Thumb bit |
| `regoffset_ppc32.so`, `regoffset_ppc32` | 17.3 KB PPC32 shared object and 8.8 KB static PPC32 ELF, both from `regoffset_ppc32.s` (GNU Binutils for Ubuntu 2.46 `powerpc-linux-gnu-as -mppc`, then `powerpc-linux-gnu-ld -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none` with `-shared` or with `-e field`, commands in the source; SHA-256 `8bc1093d4f7bb9cc33c31af470b0f484f32d6529fb48f3adbd8c891f6f16673e` and `7b1324da7f1dd4920bddbac6bb979c51699291986b91af2e8ec2880f7d30af55`), with `.data` mapped at 0x3000 so the number 0x3268 is a mapped address | **Register offsets** in the constant scan (`listing/kuna_regoffset.rs`; CLI probes `tests/cli/xrefs-register-displacement-is-no-reference.json` and its five siblings; stage test `tests/stages/kuna-regoffset.xml`). `field`@`0x10000` is `lhz r3,0x3268(r3)` and `field_address`@`0x10010` `addi r3,r3,0x3268`, displacements from a register, which file nothing in the shared object; `absolute`@`0x10008` is `lhz r3,0x3268(0)` and `constant`@`0x10018` `li r3,0x3268`, which do name the address. The fixed-address link keeps every row, `field` and `pair`@`0x10020` (`lis r9,0; lhz r3,0x3268(r9)`) among them |
| `regoffset_ppc32_textrel.so` | 17.4 KB PPC32 shared object from `regoffset_ppc32.s` with one more word of `.text` holding an address (`.long field`), so the link sets `DT_TEXTREL` (same tools and flags as `regoffset_ppc32.so`, commands in the source; SHA-256 `92cd516ecfe4ade8206defdaad20c4c8f4167b084793d2470fda684932e2bcb6`) | **Register offsets**: a shared object whose code the loader relocates is not position-independent and keeps its rows (CLI probe `tests/cli/xrefs-text-relocated-image-displacement-is-a-reference.json`). `pair`@`0x10020` is `lis r9,0; lhz r3,0x3268(r9)` |
| `regoffset_mips32.so` | 9.4 KB big-endian MIPS32 shared object assembled from `regoffset_mips32.s` (Ubuntu clang 21.1.8 `--target=mips-linux-gnu -c`, then Ubuntu LLD 21.1.8 `ld.lld -shared -Ttext=0x10000 --section-start=.data=0x3000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `db6e187a249ec4bae62534a95b14f879036a1ae512ec9f90262b7a1112e75332`), with `.data` mapped at 0x3000 | The MIPS side of `regoffset_ppc32.so` (CLI probes `tests/cli/xrefs-mips-*.json`). `field`@`0x10000` is `lhu v0,0x3268(a0)`; `absolute`@`0x1000c` is `lhu v0,0x3268(zero)`, which lifts as the zero register plus the constant; `slot_field`@`0x10018` has the load of `field` in the delay slot of `jr ra`, lifted with it as one eight-byte instruction |
| `regoffset_rv64.so` | 9.6 KB RV64 shared object assembled from `regoffset_rv64.s` (GNU Binutils for Ubuntu 2.46 `riscv64-linux-gnu-as -march=rv64i`, then `riscv64-linux-gnu-ld -shared -Ttext=0x10000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `ef97ccacdd553753862676bcfd90bae570f804882a4ba87503a9dce30a4e36c9`) | **Register offsets**: `auipc xN,0` as the high half of a nearby address files no reference to itself (CLI probes `tests/cli/xrefs-riscv-*.json`). `near`@`0x10000` completes it with `addi`, `loadnear`@`0x1001c` with `ld`, `jumpnear`@`0x10014` with `jr`; `self`@`0x1000c` is `auipc a0,0; ret`, the address of the instruction, and keeps its row |
| `regoffset_x87` | 4.6 KB static x86-64 ELF assembled from `regoffset_x87.s` (GNU Binutils for Ubuntu 2.46 `x86_64-linux-gnu-as`, then `x86_64-linux-gnu-ld -Ttext=0x401000 -z max-page-size=4096 --build-id=none -e absolute`, commands in the source; SHA-256 `9db5560e0dcd926cf49cb9f0aa949739f0509a3b016db61a6fcc8700bd5d015b`) | **Register offsets**: `absolute`@`0x401000` is `fabs`, whose lift, like every x87 instruction's, copies its address into the FPU's instruction pointer and which files nothing (`tests/cli/xrefs-x87-instruction-is-no-self-reference.json`); `own`@`0x401003` is `mov eax,0x401003`, an immediate that is the instruction's address, and keeps its row (`tests/cli/xrefs-own-address-immediate-is-a-reference.json`) |
| `regoffset_x87_pic.so` | 12.8 KB i386 shared object assembled from `regoffset_x87_pic.s` (GNU Binutils for Debian 2.40 `i686-linux-gnu-as`, then `i686-linux-gnu-ld -shared -z max-page-size=4096 --build-id=none -Ttext=0x2000`, commands in the source; SHA-256 `8255ce00bb971b0ffa5371cdac7908494498b35db72f1ec9ecdddd02be5dfdd8`) | **Register offsets**: `negate`@`0x2004` makes the GOT base in `%ebx`, which turns on the base-relative scan (`listing/kuna_picbase.rs`) for the image; `half`@`0x201c` is `fldl 4(%esp); fchs; ret`, whose x87 instructions file nothing under it (`tests/cli/xrefs-x87-in-pic-code-is-no-self-reference.json`) |
| `regoffset_udf_arm.so` | 9.1 KB ARM shared object assembled from `regoffset_udf_arm.s` (GNU Binutils for Ubuntu 2.46 `arm-linux-gnueabihf-as`, then `arm-linux-gnueabihf-ld -shared -Ttext=0x10000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `b5b56b353252d8f661d3d8ff4cc15d2a2e31416ad9c6e1f4457276607c658e92`) | **Register offsets**: `udf` hands the processor the address it runs at and files no reference to itself. `trap_thumb`@`0x10000` is Thumb `udf #254`, `trap_arm`@`0x10004` A32 `udf #1` (`tests/cli/xrefs-thumb-udf-is-no-self-reference.json`, `tests/cli/xrefs-arm-udf-is-no-self-reference.json`) |
| `regoffset_pref_a64.so` | 13.6 KB AArch64 shared object assembled from `regoffset_pref_a64.s` (GNU Binutils for Ubuntu 2.46 `aarch64-linux-gnu-as`, then `aarch64-linux-gnu-ld -shared -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `830c634b1daf58588f564f33133f0ab1aee8af5ad6ca294c7564f37f1aba2d73`), with `.data` mapped at 0x3000 | **Register offsets**: `hint`@`0x10000` is `prfm pldl1keep,[x1,#0x3268]`, a displacement whose sum goes to a processor operation (`tests/cli/xrefs-aarch64-prefetch-displacement-is-no-reference.json`) |
| `regoffset_pref_mips32.so` | 9.3 KB big-endian MIPS32 shared object assembled from `regoffset_pref_mips32.s` (Ubuntu clang 21.1.8 `--target=mips-linux-gnu -c`, then Ubuntu LLD 21.1.8 `ld.lld -shared -Ttext=0x10000 --section-start=.data=0x3000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `5b42ac506c4886d5e31f2554cb1d4ebded0816b2af181948c4578d7d580d2d81`), with `.data` mapped at 0x3000 | **Register offsets**: `hint`@`0x10000` is `pref 0,0x3268(a0)` and `left`@`0x1000c` an unpaired `lwl v0,0x3268(a0)`, which aligns the sum before the read (`tests/cli/xrefs-mips-prefetch-displacement-is-no-reference.json`, `tests/cli/xrefs-mips-unaligned-load-displacement-is-no-reference.json`) |
| `regoffset_gotpage_mips32.so` | 9.9 KB big-endian MIPS32 shared object assembled from `regoffset_gotpage_mips32.s` (Debian clang 21 `--target=mips-linux-gnu -c`, then LLD 21 `ld.lld -shared -Ttext=0x2000 --section-start=.rodata=0x3000 -z max-page-size=4096 --build-id=none`, commands in the source; SHA-256 `be5890a51f89b2da0e6e4e642df93ad5a2b747c51ba9ff5995576fe6da5333a3`) | **The GOT's page 0** (`listing/kuna_mipspage.rs`; CLI probes `tests/cli/xrefs-mips-*got-page-zero*.json` and `xrefs-mips-displacement-beside-a-got-page-is-no-reference.json`). `callback`@`0x2008` loads the page of `helper`@`0x2000`, 0, from the GOT and adds its low half in a delay slot; `lookup`@`0x2020` adds an index to the page of `table`@`0x3268` and reads through its low half past a branch: both constants are the address. `field`@`0x2048` loads the same page and reads 0x3268 bytes into another pointer, which is no reference |
| `regoffset_gotpage_mips32_nosec.so` | `regoffset_gotpage_mips32.so` with `e_shoff`, `e_shnum` and `e_shstrndx` set to 0 (SHA-256 `a0f159a4a38464b13b20d4dba9388c59bc3771fbb58455fa9ce5e5f7e3cbd110`) | **A MIPS image whose GOT is not found** keeps every row (CLI probe `tests/cli/xrefs-mips-got-page-zero-without-section-headers-is-a-reference.json`) |
| `regoffset_gotpath_mips32.so` | 9.8 KB big-endian MIPS32 shared object assembled from `regoffset_gotpath_mips32.s` (tools and flags of `regoffset_gotpage_mips32.so`, commands in the source; SHA-256 `1ef2e23883366023a1e1a30cfc541b28faf445999b28a4cb42f079cfc0bda11f`) | **The GOT's page 0 along the control flow** (`listing/kuna_mipspage.rs`; CLI probe `tests/cli/xrefs-mips-got-page-loaded-in-a-delay-slot-is-a-reference.json`). `pick`@`0x2000` loads the page of a string in a branch's delay slot and completes it at the branch's target, past another write of the register |
| `picodd_thumb_le32` | 67 KB static Thumb-2 ARM ELF built from `picodd_thumb_le32.c` and `picodd_thumb_le32.ld` (GCC 10.3.1 `arm-none-eabi-gcc -Os -mcpu=cortex-m4 -mthumb -fPIC -nostdlib`, command in the source; SHA-256 `57b53ac8260b2286f2f5de5d4986f97a35c59c42bbd35a6ed647054af8048fb4`), `.rodata` linked into `.text` at 0x10000 | **The Thumb bit of a PC-composed address** in `picpool` (e2e `kuna-console/tests/verify_gotxref_thumb.rs`). The strings `"ab"`@`0x100a9` and `"ij"`@`0x100af` sit at odd addresses inside the executable section under a `$d` mapping symbol and must be filed at those addresses, not one byte low; `local_cb`'s PC-composed pointer and `f3`'s GOT slot word carry bit 0 and must name the even entries |
| `gotslot_arm_clang.so`, `gotslot_thumb_clang.so` | 3 KB ARM32 shared objects, A32 and Thumb-2, built from `gotslot.c` with Clang 21.1.8 and LLD 21.1.8 (`clang-21 --target=armv7-linux-gnueabihf` [`-mthumb`] `-O1 -fPIC -fno-stack-protector -fno-unwind-tables -fno-asynchronous-unwind-tables -c`, then `ld.lld-21 -shared --build-id=none`; SHA-256 `55fbda645e35a63df355b9832a81c060b39783c8f499e8f4a3a2f0d695edd519`, `928b6d3583d97132d674beafce145fa179f4c0e7cd83bd9d22b8982110511abd`) | **A GOT slot read through an address computed from the PC with no base register** (`listing/kuna_picpool.rs`; e2e `kuna-cli/tests/xrefs_got_slots.rs`). `read_shared`, `write_shared` and `twice` load the slot of the undefined `shared_count`, `read_own` and `twice` that of `own_count`, `through_handler` that of `handler`. A32 reads with `ldr r0,[pc,#a]; ldr r0,[pc,r0]`, Thumb with `add r0,pc; ldr r0,[r0]` |
| `gotslot_ppc_clang.so` | 3 KB PPC32 shared object built from `gotslot.c` with Clang 21.1.8 and LLD 21.1.8 (`clang-21 --target=powerpc-linux-gnu` `-O1 -fPIC -fno-stack-protector -fno-unwind-tables -fno-asynchronous-unwind-tables -c`, then `ld.lld-21 -shared --build-id=none`; SHA-256 `55e41042c46a65fbb5321dd0b5dce5bfd72a161c77edfe96b974732733b94230`) | **A GOT slot read through the pointer a PPC32 function derives from its own address** (`listing/kuna_ppcgotbase.rs`; e2e `kuna-cli/tests/xrefs_got_slots.rs`). The same accesses as `gotslot_arm_clang.so`, through r30 after `bcl 20,31,$+4; mflr r30; lwz r3,-24(r30); add r30,r3,r30`; `twice` uses the base again after a call |
| `gotslot_riscv64_gcc.so` | 7 KB RV64 shared object built from `gotslot.c` with GCC 15.2.0 and binutils 2.46 (`riscv64-linux-gnu-gcc-15 -O2 -fPIC -fno-stack-protector -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000`; SHA-256 `cd58914373a6afb1f90d47847f60113517e120acdbca7ab60bc78d49926d3f83`) | **An import's slot found by name** (`loader/kuna_importdataslots.rs`; CLI probe `xrefs-riscv-got-import-data-by-name.json`). `shared_count`'s GOT entry is an `R_RISCV_64` word at 0x1fd8, the machine having no `GLOB_DAT`; `shared_step` is called through a `JUMP_SLOT` and is no data import |
| `importkinds_riscv64_gcc.so`, `importkinds_riscv64_gcc_untyped.so` | 7 KB RV64 shared objects built from `importkinds.c` with GCC 15.2.0 and binutils 2.46. The first is linked against a library that defines its imports with types and versions: `riscv64-linux-gnu-gcc-15` with the flags of `gotslot_riscv64_gcc.so`, `-Wl,--version-script=importkinds_provider.map -Wl,-soname,libprovider.so -o libprovider.so importkinds_provider.c`, then the same flags with `-DVERSIONED -o importkinds_riscv64_gcc.so importkinds.c -L. -lprovider`. The second is `importkinds.c` alone with those flags (SHA-256 `0f9085ff06f77e74561f422472dd019a9010b4aca382d3446700df344c68d1e6`, `4936c7c23a5514a02b84c8dffaa4b06274428d5537b381c6494f99e3fb60fb08`) | **What an import's name may select** (`loader/kuna_importdataslots.rs`; CLI probes `xrefs-import-name-of-two-versions-is-refused.json`, `xrefs-function-import-with-got-word-is-no-data-name.json`). `counted` is a data import with one GOT word. `stepped` has a `JUMP_SLOT` and a GOT word for its address, typed `FUNC` in the first build and untyped in the second: not a data import in either. `value@V1` and `value@V2` are two imports under one name, selected by neither |
| `gotslot_ppc64_gcc.so`, `gotslot_ppc64le_gcc.so`, `gotslot_ppc64le_clang.so`, `gotslot_ppc64le_gcc_nopie` | 4 to 6 KB PowerPC64 builds of `gotslot.c`. Shared objects: big-endian ELFv1 and little-endian ELFv2 with GCC 15.2.0 and binutils 2.46 (`powerpc64le-linux-gnu-gcc` [`-mbig-endian -mabi=elfv1`] `-O2 -fPIC -fno-stack-protector -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000`), and little-endian with Clang 21.1.8 and LLD 21.1.8 (`clang-21 --target=powerpc64le-linux-gnu -O1 -fPIC -fno-stack-protector -fno-unwind-tables -fno-asynchronous-unwind-tables -c`, then `ld.lld-21 -shared --build-id=none`). The last is a position-dependent executable: `gotslot_provider.c` built as `libprovider.so` with the GCC flags and `-Wl,-soname,libprovider.so`, then `powerpc64le-linux-gnu-gcc -O2 -fno-pie -no-pie -fno-stack-protector -fno-asynchronous-unwind-tables -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000 -Wl,-e,read_shared gotslot.c -L. -lprovider` (SHA-256 `4a69cba7920af05fc238d6b965ae2d8fcc1ee998061ab88faf1ec08b784a5d78`, `84c00def3d98a6e75787e62140b99aef879601b6632928d064cbdffe51937f60`, `3cd6cd4258039eeed8dcf168ed9c1cb1ee85440abcf02c89ece12ff072339b5b`, `d9180ba8416d95481aeb1b80f2287a3db5a84a0994e2cef0157b4da5889e8c9d`) | **A TOC word read through r2** (`listing/kuna_ppc64toc.rs`; e2e `kuna-cli/tests/xrefs_ppc64_toc.rs`, CLI probes `xrefs-ppc64-toc-import-data-by-name.json` and `xrefs-ppc64-toc-section-import-data-by-name.json`). The accesses of `gotslot_arm_clang.so` as `ld r9,-0x7ff8(r2)`. `shared_count`'s entry is an `R_PPC64_ADDR64` word, at 0x1f08 in `.got` under GNU ld and at 0x20710 in `.toc` under LLD. The ELFv2 libraries open each function with the global entry `addis r2,r12,ha; addi r2,r2,lo`, which the linker rewrote to `lis r2,hi; addi r2,r2,lo` in the executable; the ELFv1 one names its functions through `.opd` |
| `toc_switch_ppc64_called.so` | Synthetic stripped ELFv1 library built from `toc_switch_called.c` with GCC 15.2.0 and binutils 2.46. Run `powerpc64le-linux-gnu-gcc -O2 -fPIC -shared -nostdlib -fno-stack-protector -fno-asynchronous-unwind-tables -Wl,--build-id=none,-z,max-page-size=0x1000 -mcmodel=small -mbig-endian -mabi=elfv1 -s toc_switch_called.c -o toc_switch_ppc64_called.so`. The call in `run` and the first descriptor in `.opd` identify the unnamed switch at 0x370. |
| `toc_switch_ppc64_small.so`, `toc_switch_ppc64_medium.so`, `toc_switch_ppc64le_small.so`, `toc_switch_ppc64le_medium.so` | Synthetic PowerPC64 ELFv1 (big-endian) and ELFv2 (little-endian) switches built from `toc_switch.c` with GCC 15.2.0 and binutils 2.46. For each `model` in `small medium`, run `powerpc64le-linux-gnu-gcc -O2 -fPIC -shared -nostdlib -fno-stack-protector -fno-asynchronous-unwind-tables -Wl,--build-id=none,-z,max-page-size=0x1000 -mcmodel=$model -mbig-endian -mabi=elfv1 toc_switch.c -o toc_switch_ppc64_$model.so` and repeat with `-mlittle-endian -mabi=elfv2` and `-o toc_switch_ppc64le_$model.so`. The small model loads the table pointer from a relocated slot. The medium model forms it from r2. Each case reads a different import. |
| `toc_access_ppc64_gcc.so`, `toc_access_ppc64le_gcc.so`, `toc_access_ppc64le_clang.so` | 3 to 6 KB PowerPC64 shared objects built from `toc_access.c`: big-endian ELFv1 and little-endian ELFv2 with the GCC commands of `gotslot_ppc64_gcc.so`, and little-endian with its Clang and LLD commands (SHA-256 `971fad7e40d2479d9fd2ab6cba8b4662f05990e9e1d07947af299d3165cd9cb0`, `f7c56e60a6e8961eae211c725c235b468a0e65f01834ec1d2ae9bd6f2e3ea706`, `d319d571965a699b9a76a92277625bf19ba2980ad87b7d4e0ad69d25422d52c1`) | **A TOC offset split over two instructions**. `far_bytes` is 128 KB of `.bss`, so its end and `near_count` after it are reached with `addis r9,r2,2` and a load, store or `addi` through r9. `through` calls a pointer and reads `near_count` after it: ELFv1 loads the callee's TOC pointer (`ld r2,8(r9)`) and reloads its own with `ld r2,40(r1)`, ELFv2 reloads with `ld r2,24(r1)`. LLD maps the constant table `primes` at 0x35c, in the first page |
| `toc_offset_ppc64le` | PowerPC64 ELFv2 executable from `toc_offset_ppc64le.s` and the adjacent `toc_entry_ppc64le.so` (GNU binutils 2.46, commands in the source, SHA-256 `0b241e7656c92ccc21552ba8e23cc77470c91a0ae4cbfbf36926796115ab61db`) | Both global entries set the TOC to 0x23000. Their low halves fall in `.rodata`. Only `read_far` reads `value` at 0x22000. |
| `toc_rules_ppc64le.so`, `toc_entry_ppc64le.so`, `toc_isel_ppc64le.so` | 7, 13 and 5 KB PowerPC64 ELFv2 shared objects assembled from `toc_rules_ppc64le.s`, `toc_entry_ppc64le.s` and `toc_isel_ppc64le.s` (binutils 2.46, commands in the sources; SHA-256 `34eb681556ca1e1f68a99a50c56826c9949d7326e08b9c720388a9336cdd0a8b`, `209ed17994eb953e2545e083c08c97a81543c36a05986676f345abfeeac939c5`, `1501cd71b391489c307eb70f4eca78b3d645a9f3ab41c4fe35a17dde6dced63a`) | **Where r2 is believed** (`listing/kuna_ppc64toc.rs`). Filed: a read behind a global entry that computes the TOC base, one after a reload from the save slot, one after `or r2,r2,r2` and one after `ori r2,r2,0`, both loads through one high half, the accesses past a conditional branch and a conditional return, one through a high half of zero and one through a copy of r2, an address whose low part is zero (left in the same register or another), a load through two high parts, and an update-form load as one read. Not filed: a read behind a global entry that a jump from a refused function lands on, a read behind an entry pair that computes something else, with r2 used as a scratch register, in a function that jumps away with a foreign r2 or is entered between the foreign write and the reload (not even its other reads), in the bodies such a function goes on in by a jump or by running into the next, after a reload of a scratch r2 it stored in the save slot, after a call with no reload, after a reload from the other ABI's slot, through a high half whose register was written, joined by another path, carried round a loop, carried over a call or carried past a trap into code called from elsewhere, and a copy of a half as an address. The second file's one function sits 0x10000 below the TOC base, so its entry pair ends in `addi r2,r2,0`. The third selects between r2 and another register with `isel` and loads through the result: no read, under a language that decodes it |
| `toc_scratch_ppc64le.so` | 6 KB PowerPC64 ELFv2 shared object assembled from `toc_scratch_ppc64le.s` (binutils 2.46, commands in the source; SHA-256 `3aa17ced513330d075b5529276bd206366f047859c05b3478771cbc93abf016f`) | **Uses of r2 that refuse a function** (`listing/kuna_ppc64toc.rs`). Filed: a read after r2 is saved, loaded for a call through a register and reloaded; the read before a call through a register that no reload follows, and the one behind the entry pair such a call runs into; a read before r2 is loaded for a jump through a register; and a read in a function that follows a refused one behind words that are not code. Not filed: the read after the unreloaded call, a read after a reload of a scratch r2 that another function stored in the save slot before jumping in, behind an entry pair whose second half a jump or the function's own loop lands on, after another register or a word was stored in the save slot, after a store made while r2 was away through a copy of r1, an index or a moved r1, after r1 moved without a store, and after a conditional jump through a register with r2 loaded |
| `toc_pcrel_ppc64le.so` | 6 KB PowerPC64 ELFv2 shared object built from `toc_pcrel.c` twice with GCC 15.2.0 and binutils 2.46: `powerpc64le-linux-gnu-gcc -O2 -fPIC -fno-stack-protector -fno-asynchronous-unwind-tables`, once with `-mcpu=power10 -freorder-blocks-and-partition -DPCREL` added, then `powerpc64le-linux-gnu-gcc -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000` on the pc-relative object and the other (SHA-256 `048a7609ec033e9163de03949f40ef16e787bcdc88d89a5934cd5f7590880a58`) | **Pc-relative code has no TOC pointer** (`listing/kuna_tocreach.rs`). `hot` loads the address of `shared_record` into r2 with `pld`, and `hot.cold`, a part with its own symbol, reads four fields through it: none is a TOC access. `read_near` opens with an entry pair, and its read of `near_count` is filed |
| `toc_cold_ppc64le.so`, `toc_cold_stripped_ppc64le.so` | 6 and 5 KB PowerPC64 ELFv2 shared object built from `toc_cold.c` twice with GCC 15.2.0 and binutils 2.46: `powerpc64le-linux-gnu-gcc -O2 -fPIC -fno-stack-protector -fno-asynchronous-unwind-tables -mtraceback=no -freorder-blocks-and-partition -fno-toplevel-reorder`, once with `-mcpu=power10 -DPOWER10` added, then `powerpc64le-linux-gnu-gcc -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000` on the plain object and the other; and the same after `powerpc64le-linux-gnu-strip` (SHA-256 `b684729c221d0dee0d69000ff3c970c12b574b42dddb0aa3c17cfff15da48f44`, `c35d92add82ee0ab00cbb3771b42377c46b8572c4f02fd691fa8a9fbfaee66e1`) | **r2 is the TOC pointer only where the code states it** (`listing/kuna_tocreach.rs`). No instruction is pc-relative, yet `hot_field.cold` and `hot_word.cold` each read four fields through an r2 their hot part loaded from its argument: none is a TOC access. `fatal` ends in a call that does not return and runs on into the first of them, which in the stripped file no symbol separates. `checked.cold` has no entry pair either, but `checked`, which has one, jumps to it: its write and read are filed, as are those of `checked` and `fatal` and the linker stub's read |
| `toc_order_ppc64le.so` | 5 KB PowerPC64 ELFv2 shared object built from `toc_order.c` with GCC 15.2.0 and binutils 2.46: `powerpc64le-linux-gnu-gcc -O2 -fPIC -fvisibility=hidden -fno-stack-protector -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000` (SHA-256 `6b38c87ff48912f3a710f9b8daef26e689cdf05d995e5102d7bb7d882cac8fde`) | **The TOC rule stays out of the decompilation order** (`listing/xrefs.rs`, `build_call_order_in`). `arm` takes the address of `expire` through the TOC pointer, and `expire` calls `arm`. `kuna xrefs` lists the address; a whole-program decompilation that followed it would order the two the other way and number their records the other way |
| `toc_runs_on_ppc64le.so` | 5 KB PowerPC64 ELFv2 shared object built from `toc_runs_on.c` four times with GCC 15.2.0 and binutils 2.46: `powerpc64le-linux-gnu-gcc -O2 -fPIC -fno-stack-protector -fno-asynchronous-unwind-tables -mtraceback=no` with `-DTRAP`, with `-mcpu=power10 -freorder-blocks-and-partition -DPOWER10 -DHOT=hot_trap`, with nothing added, and with the Power10 options and `-DHOT=hot_call`, then `powerpc64le-linux-gnu-gcc -shared -nostdlib -s -Wl,--build-id=none -Wl,-z,max-page-size=0x1000` on the four in that order (SHA-256 `5d3731447d2230b0023cf53c541f2af1810c7d2212e41d277254795f423fd3d4`) | **A function that ends without a branch** (`listing/kuna_tocreach.rs`). `ends_in_trap` ends in `trap` and `ends_in_call` in a `bctrl` that does not return, each right in front of the cold part of `hot_trap` or `hot_call`, whose four reads go through an r2 loaded from an argument. Their own write, and write and read, are the only rows |
| `toc_other_base_ppc64le.so` | 5 KB PowerPC64 ELFv2 shared object, assembled and linked stripped from `toc_other_base_ppc64le.s` with binutils 2.46 (commands in the source; SHA-256 `022c2cee8d671d4f0efbd7aae0144595b9f1faded4f77e5465feef5bba7a980c`) | **A save of r2 does not say whose it is** (`listing/kuna_tocreach.rs`). The entry pairs of `other_save` and `caller` state a base 0x10000 below the image's, as code of an embedded program does. `caller` calls `other_save` behind its pair, which no symbol names, and there it saves r2 at `24(r1)` and reads through it: no row. `own` reads `word` through the image's own base |
| `gotslot_ppc_gcc_twoslots.so` | 6 KB PPC32 shared object built from `gotslot.c` and `gotslot_second.c` with GCC 15.2.0 and binutils 2.46 (`powerpc-linux-gnu-gcc -O2 -fPIC` and the flags of `gotslot_ppc_gcc_bigpic.so`; SHA-256 `7a97a18c1ff56c3fa6b5b523fbd9b3d83c2e48d18745a2471129f43764c18a39`) | **An import kept in two slots** (CLI probe `xrefs-import-data-in-two-slots-answers-for-both.json`). Each unit has its own `.got2` word for `shared_count` (0x1f4c, 0x1f58), and the name answers for both |
| `gotslot_ppc_gcc_bigpic.so`, `gotslot_ppc_gcc_smallpic.so`, `gotslot_ppc_gcc_bssplt.so` | 6 KB PPC32 shared objects built from `gotslot.c` with GCC 15.2.0 and binutils 2.46 (`powerpc-linux-gnu-gcc -O2 -fPIC`, `-fpic` or `-fpic -mbss-plt`, `-fno-stack-protector -fno-asynchronous-unwind-tables -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000`; SHA-256 `179fc53c1f431d4365adbc139a62cffc26c2e7bb0d7e81594dc6ca0474b886f5`, `1c2b2e84b7cdcb9b1015f87764e312a2ce58059697010426f2a9143d3c06a8a0`, `aff786d654a63d23b1b889f934dbf2a69048dd27403cf4e709e4e2c439f99fd8`) | The GCC forms of the same accesses. The first two take r30 from `bcl 20,31,$+4; mflr r30; addis; addi`, pointing 0x8000 past `.got2` under `-fPIC` (`lwz r9,-0x8000(r30)`) and at `.got` under `-fpic` (`lwz r9,-0xc(r30)`); the third calls the `blrl` in the word before the GOT (`bl _GLOBAL_OFFSET_TABLE_@local-4; mflr r30; lwz r9,-16(r30)`) |
| `gotslot_ppc_gcc_bigpic_stripped.so` | `gotslot_ppc_gcc_bigpic.so` after `powerpc-linux-gnu-strip` (binutils 2.46; SHA-256 `22ee807071931dca119ad08eba1cf4f10877fe20c6570974f4f2729cf43b8c1c`) | **A function sized only by a dynamic symbol**. With no `.symtab`, `.dynsym` alone states the extent of `twice`, whose read of `own_count`'s slot follows a call |
| `gotslot_ppc_rules.so` | 5 KB PPC32 shared object assembled from `gotslot_ppc_rules.s` (GCC 15.2.0 and binutils 2.46, commands in the source; SHA-256 `63eccccfb72e2eea569e2dfcfea4aeef19ce602a1b0217f52b23970d42153d1b`) | **Where a PPC32 base is believed** (`listing/kuna_ppcgotbase.rs`). Each case reads or writes its own word of `slots`. Filed: a read before the register is rewritten, a store, a read behind an early exit that precedes the prologue, one on each of two return paths that restore r30, one after an idiom reached by a jump, both loads of a pair whose second overwrites the base, and one through a copy of the base made with `mr`. Not filed: a read with no idiom, at a join one path reaches without it, after the rewrite, through a base in r9, in a cold part under its own symbol and in the parent's tail it jumps back into, in code with no symbol past the end of a function whose last call does not return, past a `trap` or a conditional branch in a function no symbol sizes, and at a join in a called function that follows a call that does not return, where the value left by the function before agrees with the one its own path derives |
| `gotslot_arm_rules.so` | 2 KB A32 shared object assembled from `gotslot_arm_rules.s` (Clang 21.1.8 and LLD 21.1.8, commands in the source; SHA-256 `3e9f2afebdd4ee62f997a8c0fc0652761c94627165274e4c0ede7800628c32aa`) | **Where an A32 PC-relative load is believed** (`listing/kuna_picpool.rs`). `direct` reads a `.data` word with `ldr r0,[pc,r0]`; `overwritten` writes the register between the pool load and that load, and `joined` hands it a different pool word on each path: neither files a read |
| `xreffp_arm_le32` | 77 KB dynamic ARM ELF (A32, one Thumb-2 function) built from `xreffp_arm_le32.c` (GCC 14.2 `arm-linux-musleabihf-gcc -O2 -marm -march=armv7-a+fp -fPIC -no-pie`, command in the source; SHA-256 `33c2504a9e043837b83c7668ab36b4e602bff2bb198728af6980a96839ff8e92`), a fixed-address executable mapped at 0x10000 that links musl's `libc.so` | **Reference-walk false positives on ARM** (`listing/kuna_pltstub.rs`, `listing/xrefs.rs`; e2e `kuna-console/tests/verify_xreffp.rs`). Each import is called through a GNU ld PLT stub (`printf@plt`@`0x10310`: `add ip,pc,#0,12; add ip,ip,#0x12000; ldr pc,[ip,#0xcf4]!`, slot `0x2300c`); `table` sits between the stubs and the GOT, so the stub's `0x12000` lands in it. `clamp`@`0x1054c` and `pick`@`0x10560` hold predicated A32 instructions (`movlt`, `ldrne`), `pick_t`@`0x10570` a Thumb-2 `it ne; ldrne`, and `main` two `movle`/`movgt` pairs; `next_branch`@`0x1057c` holds a real `bne` whose label is the next instruction |
| `xreffp_strip_arm_le32` | 420 B stripped static ARM ELF (A32, three Thumb-2 functions) built from `xreffp_strip_arm_le32.S` (GCC 14.2 `arm-linux-musleabihf-gcc -march=armv7-a+fp -nostdlib -static -Wl,--build-id=none -s`, command in the source; SHA-256 `ca57e3366b1d95b19b80690d4c2b1a73e1d5da0afe895955fe1a26f4ca2e727a`), mapped at 0x10000; `_start`@`0x10054` is its only seed | **Condition skips on a stripped ARM image** (`listing/xrefs.rs`; e2e `kuna-console/tests/verify_xreffp.rs`). Every function but `_start` is found from a call. `falls_in`@`0x10070` ends in `moveq` whose skip runs into `found_by_call`@`0x10078`; `dispatch_last`@`0x10080` is an A32 table dispatch (`addls pc,pc,r0,lsl #2`@`0x10084`) whose skip runs into `after_dispatch`@`0x10088`; `it_branch`@`0x100a4` (Thumb) holds `it eq; beq.w`@`0x100a8` whose label is the next instruction, and calls `it_return`@`0x100ba` (Thumb), whose `it ne; bxne lr`@`0x100be` has no fall-through, so its skip is the one way into `thumb_next`@`0x100c0` |
| `xrefiplt_arm_le32` | 532 B stripped static ARM ELF (A32) built from `xrefiplt_arm_le32.S` (GCC 14.2 `arm-linux-musleabihf-gcc -march=armv7-a+fp -nostdlib -static -Wl,--build-id=none -s`, command in the source; SHA-256 `10d395e9877830a902ad724f910d50b5994f4b20ccb623380f0979bda48f253c`), mapped at 0x10000 | **An IFUNC stub in `.iplt`** (`listing/kuna_pltstub.rs`; e2e `kuna-console/tests/verify_xreffp.rs`). `pick` is a GNU IFUNC declared in assembly, so the static link puts its stub at `0x1007c` in `.iplt` (`add ip,pc,#0,12; add ip,ip,#0x1000; ldr pc,[ip,#0x20]!`, slot `0x110a4` in `.got`); `_start`@`0x10088` calls it |
| `retpushedhalf_x86_64` | 4.8 KB static ELF assembled from `retpushedhalf_x86_64.s` (`as && ld`), holding `xordec` -- the WeeperVM four-argument decryptor reduced to its prologue/epilogue, with an alignment `push %r8` popped into `RDX` -- and the control `regmove`, whose `RDX = R8` is an ordinary `mov` | the push-only placement rejection (`retpushedhalf`, default-on, DIV-156; `--option retpushedhalf off` restores the defect, where `xordec` grows a fifth argument and a 128-bit return). `tests/stages/kuna-retpushedhalf.xml` is the two-pass stage test; `tests/cli/alignment-push-pop-invents.json` the promoted RE-friction probe |
| `raw_compat_int80_x86_64` | deterministic 17-byte headerless x86-64 image generated by `raw_compat_int80_x86_64.py`: `ENDBR64; MOV EAX,1; MOV EBX,0; INT 0x80; RET`, mapped at `0x1000` by the CLI probe | Linux's i386 compatibility entry from long mode (`linuxsyscall`): syscall 1 must render as standalone `sys_exit(0);`, never native x86-64 `write` or a generic `syscall()`. `tests/cli/linux-compatibility-int-0x80.json` is the promoted probe; `tests/stages/kuna-linuxsyscall-x64-compat.xml` adds a native `SYSCALL` control |
| `raw_endptrbound_x86_64` | deterministic 271-byte headerless Win64 image generated by `raw_endptrbound_x86_64.py`, mapped at `0x140001000` by the CLI probes: `walk`@`0x140001000` walks an 8-byte stack buffer bytewise to one past its end, and that end address is also the object handed to `push_back`@`0x140001100`; `midpoint`@`0x140001080` counts its loop in `EBX` and compares the pointer against the same address only to skip a call inside the loop | the pointer-walk end bound (`endptrbound`): `walk`'s bound must render on its own buffer (`&v1[8]`), never as the neighbour, while `midpoint`'s comparison, which controls no loop exit, must not invent an 8-byte array. `tests/cli/endptrbound-walk-bound.json` and `tests/cli/endptrbound-midpoint-compare.json` are the probes; `tests/stages/kuna-endptrbound.xml` is the two-pass stage test |
| `callpopret_i386` | 4.8 KB static i386 ELF assembled from `callpopret_i386.s` (`gcc -m32 -nostdlib -static -Wl,-e,_start`), holding `dllname` -- a `call` over the inline NUL-separated `kernel32.dll` import-name table -- and `getptr`, the `pop eax; inc eax; ret` fragment that returns its pointer to the grandparent | the return-address-popping call transfer (`kuna_callpopret`, DIV-163; the defect was the name table decoding as `in(...)` port reads and stores through undefined registers). `tests/stages/kuna-callpopret.xml` is the stage test; `tests/cli/call-pop-pointer-helper.json` the promoted RE-friction probe |
| `gh657_x86_64` | 5.0 KB static ELF assembled from `gh657_x86_64.s` (`as && ld`), holding `helper` (returns `x + k`, the global at `0x4010ec`) and two callers that write `k` around the call: `target` writes it between the call and its single use, `target2` between the use and the return the folded expression would land in | the call-return fold's barrier set (`foldcallret`, default-on, GH-657): neither caller may emit the call inside the expression that follows the write, since the binary evaluates it before. `tests/cli/foldcallret-sinks-call-past.json` is the probe; `tests/stages/kuna-foldcallret-barrier.xml` the stage test |
| `expandload_zext_x86_64` | 16 KB dynamic x86-64 ELF built from `expandload_zext_x86_64.c` (`gcc -O2`, SHA-256 `e611f76729caf4506a4edc56343ce40b4c8b0dbe37250b45d89e703c222ce7dc`); `f` hands `sink` a zero-extended 16-bit field (`movzwl 0x68(%rdi),%edi`) read through a pointer its other uses type `unsigned int *` | `RuleExpandLoad` keeps the narrow load: `sink(*(unsigned short *)&a0[0x1a])`, never the sign-extending `(short)a0[0x1a]`. `kuna-cli/tests/decompile_all_cli.rs` `a_zero_extended_narrow_load_round_trips_through_the_printed_c` compiles the printed `f` and checks `sink` receives 0x9abc |
| `castarith_gcc_O0_x86_64`, `castarith_clang_O0_x86_64`, `castarith_gcc_O2_x86_64` | 17 KB dynamic x86-64 ELFs built from `castarith_x86_64.c` with `-std=gnu11` (`gcc -O0`, SHA-256 `4067493cbcf54e9d84da496a500273f3f304b698b4b611990894c3b5c2c3dc20`; `clang -O0`, `cd92318ae531fe2d7b3f08d799035b57b4702c59dcdf92ad3fa2d989a6b967da`; `gcc -O2`, `b181228b25c024135cc4f254e55f8b500a180971b879061501cfb47a9f67eaab`); 24 functions read and write through `(char *)p + K` at widths 1, 2, 4 and 8, signed and unsigned, float and double loads and stores, negative and non-whole offsets, a pointer passed, compared, stepped in a loop and subtracted, a base typed as another pointer, a record base, loaded bytes and words widened for a compare and an index, an integer base, and (`far_idx`) 8-, 4- and 2-byte reads at element indexes -2^31, -(2^32-1), -(2^31-1) and +2^31, which `main` reads through a 48 GiB `MAP_NORESERVE` map | `castarith` prints a pointer plus whole elements as `((T *)p)[k]` and keeps the integer form for a non-whole offset (and for the subtracted pointer, which kuna types as an integer, the integer base, and a negative index of 2^31 elements or more, which C would read as an `unsigned int` and step forward); a byte widened under the subscript prints `(int)((unsigned char *)a0)[0x11]`, with no `(unsigned int)` that `castimplied` leaves out of the integer form. `kuna-cli/tests/decompile_all_cli.rs` `a_pointer_plus_whole_elements_round_trips_through_the_printed_c` compiles the printed functions between the fixture's own prelude and `main`, with the option on and off, and checks the output equals the binary's |
| `castindex_gcc_O0_x86_64`, `castindex_clang_O0_x86_64`, `castindex_gcc_O2_x86_64` | 17-22 KB dynamic x86-64 ELFs built from `castindex_x86_64.c` with `-std=gnu11` (`gcc -O0`, SHA-256 `1686098f1aad6e02439b8a367369be0b76b6e865ce7d9f99f3dc012f8b5a828a`; `clang -O0`, `c530960379d5adb38431941cf8cfe3797910d34266e550f389f034d93551badc`; `gcc -O2`, `113e7ec373d70d7ab562f09a0f3937ed7e8eec52b4063cff254cad073d88b170`); 25 functions read and write through `(char *)p + i * sizeof(T)` at widths 1, 2, 4 and 8, signed, unsigned and double, with `int`, `unsigned int`, `short`, `signed char`, `unsigned char` and `long` indexes (negative where signed; `main` also reads an `unsigned int` index with its top bit set through a 24 GiB `MAP_NORESERVE` map), a record stride, a scale that is not the element's size, a byte offset read at 8 bytes, and differences of two `char *` (from `strchr`/`strrchr`) divided, shifted, compared signed and unsigned and passed as a length, beside a `long *` difference, and a textbook base64 decoder whose `malloc`ed global table is indexed by an input byte (bytes `0x80` and up, and a table filler with the sign bit set, so a sign-extended index or an unsigned element would print a different checksum) | `castindex` prints a pointer plus a variable index as `((T *)p)[i]` and a `char *` difference as `p - q`, and keeps the integer form for the record stride, the non-matching scale, the byte offset and the `long *` difference, and prints the decoder's lookups as `((char *)b64_table)[*(unsigned char *)(...)]` instead of `*(char *)((unsigned long)*(unsigned char *)(...) + (long)b64_table)`. `kuna-cli/tests/decompile_all_cli.rs` `a_variable_index_and_a_byte_pointer_difference_round_trip_through_the_printed_c` compiles the printed functions between the fixture's own prelude and `main`, with the option on and off, and checks the output equals the binary's |
| `narrowload_gcc_O0_x86_64`, `narrowload_clang_O0_x86_64`, `narrowload_gcc_O2_x86_64`, `narrowload_clang_O2_x86_64` | 16 KB dynamic x86-64 PIEs built from `narrowload_x86_64.c` with `-std=gnu11` (`gcc -O0`, SHA-256 `681db944dfdb99b06ddb5ff034ade6ed3fc8aafe0badc5fe3875f19413a54bfe`; `clang -O0`, `e1d36efbbfd3860c3d8d48218dc5beb7109ebace428ab6c22f0be42e83ad906a`; `gcc -O2`, `ff6caaee682e347b66d6437a0db06940b3d8570f2edda62b5aa89c9ecf5162af`; `clang -O2`, `ed48fc5ace64f974f9063d56f89fd13f6aec330c4abf3722e33b5af182e72b11`); 17 functions read the low two bytes (unsigned and signed), the low byte and a masked byte of a record's 4-byte field, and the low half and a masked byte of its 8-byte field, on a path that never reads the whole field; the low half and a masked byte of the `long` one past a walk; two bytes and a masked byte past a callee's `unsigned int` element; and write one, two and four bytes the same ways. `main` hands each an object that ends at the last byte the function touches, at the end of a readable page | kuna printed a narrow read as the whole field or element truncated or masked (`(unsigned short)a0->field_0x8`, `(a0->field_0x8 & 0x2000) != 0`, `(int)a0[a1]`), which faults at the page end. `kuna-cli/tests/decompile_all_cli.rs` `a_narrow_read_round_trips_through_the_printed_c` compiles the printed functions against the export's header with gcc and clang, links the fixture's own prelude and `main`, with `elemptr` on and off, and checks the output equals the binary's |
| `narrowload_dwarf_gcc_O0_x86_64`, `narrowload_dwarf_clang_O0_x86_64`, `narrowload_dwarf_gcc_O2_x86_64`, `narrowload_dwarf_clang_O2_x86_64` | 18-20 KB dynamic x86-64 PIEs with DWARF, built from `narrowload_dwarf_x86_64.c` with `-std=gnu11 -g` (`gcc -O0`, SHA-256 `38c40fc4738459667e3ded7d894f5ba4e3185eee635c80771e071537edc71f0f`; `clang -O0`, `d31c2d06f2e35acc1a16a3b1e4396b47bc74ede96cda4bcf84d499cc4e553f86`; `gcc -O2`, `515737a06520a3ebeddf42b0fc09b4d7ff5cf1ffc2d5614b1ceb15113f4f5abd`; `clang -O2`, `a2bfddd6898380f527d21ffb90fd1bca684f526086fd5f3121a3613f9c2fa237`); 3 functions mask one byte of a declared record's 4-byte field through a call's result, a loop's phi and a pointer read out of another record. `main` hands each an object that ends at that byte, at the end of a readable page | a widening gated on the declared record alone printed `(src(k)->flags & 0x8100) == 0x8000` and `(r_1->flags & 0x81) != 0x80`, which fault at the page end (main printed them wide with `elemptr` off). `kuna-cli/tests/decompile_all_cli.rs` `a_narrow_read_of_a_declared_record_round_trips_through_the_printed_c` runs the same round trip as the stripped fixture, with `elemptr` on and off |
| `castarith_enum_gcc_O0_x86_64`, `castarith_enum_gcc_O2_x86_64`, `castarith_enumclass_gpp_O2_x86_64` | 18-23 KB dynamic x86-64 ELFs with DWARF: the first two built from `castarith_enum_x86_64.c` with `-std=gnu11 -g` (`gcc -O0`, SHA-256 `6995507181a07599abc4111966652f51332458aa35084c4173f72a8cddb18bb3`; `gcc -O2`, `ee7ebd2055fadda0b807bfbe55cb8c0eb1d0495ec261949688f4b3c11d546719`), the third from `castarith_enum_x86_64.cc` with `g++ -g -O2` (`79af37261b45a0e093261303b87ad72b1bb6520d095e25469d802dafc87205c5`); gcc 11.4. `rd_color`, `rd_mark` and `rd_level` read a packed 1-byte enum, a packed 2-byte enum and a plain 4-byte enum at `(char *)p + 3`, `+ 6` and `+ 8`, `pass_color` passes `(color *)((char *)p + 5)` on, and `rd_enum_class` reads C++ `enum class : uint8_t` and `enum class : uint16_t` values at `+ 5` and `+ 6` | `castarith` keeps the integer form for an enum element: kuna prints every enum as a plain `enum`, which C sizes as an `int`, so `((color *)p)[3]` would read 12 bytes past `p`, not 3. `kuna-cli/tests/decompile_all_cli.rs` `an_enum_element_keeps_the_integer_form_and_round_trips` compiles kuna's enum typedefs, the prelude and the printed functions with the option on and off, and checks the output equals the binary's; the C++ build is checked for spelling |
| `globalref_x86_64` | 16 KB non-PIE x86-64 ELF built from `globalref_x86_64.c` (`gcc -O0 -fno-builtin -fno-pie -no-pie -Wl,-Ttext-segment=0x30000000 -Wl,-x`, SHA-256 `a3979205c3a966c6b95cd8eb396d4866cfd43a95ff706c5e31a20ab4e432a48c`); its file-scope data has no symbol, and ten callers hand the address of a record, two scalars, a table and its one-past-the-end, a `.bss` buffer, a pointer compare and a non-string `char` array to a callee or libc, plus two controls that also read the storage directly or divide by the address | `globalref`: a pointer-typed constant into program data prints as `&dat_<addr>` (`put(&dat_30004070)`, `memset(&dat_300040c0,0x78,8)`) and the `decompile-project` header declares it (`extern struct_0 dat_30004070;`); the controls keep `(T *)0x...`. `tests/stages/kuna-globalref.xml` is the two-pass stage test; `kuna-cli/tests/decompile_all_cli.rs` `a_constant_address_named_as_a_global_round_trips_through_the_printed_c` compiles the printed callers against the export's header with each `dat_<addr>` placed at `<addr>` and checks they print what the binary prints |
| `globalref_views_x86_64` | 16 KB non-PIE x86-64 ELF built from `globalref_views_x86_64.c` (`gcc -O0 -fno-builtin -fno-pie -no-pie -Wl,-Ttext-segment=0x30000000 -Wl,-x`, gcc 11.4, SHA-256 `382b13212df0fdd1352e340a292ff6e28e59d6237fd4a0479096aae7fcad934f`); its file-scope data has no symbol: a record zeroed as bytes and set as an `int`, an `unsigned int` doubled through an `int *`, an `unsigned char` set through a `char *`, a walk over an `int[4]` to its end, and the `long` after it, which another function passes on; and storage read directly beside a view of another type: the low word of a 64-bit value another function adds to, an `unsigned int` bumped through an `int *` and passed to a `long` parameter, an `unsigned short` table indexed by one function and read slot by slot, and an `unsigned int` table whose first element is set through an `int *` and compared to zero | `globalref views`: an address read at two types, or at another type than its direct reads, is named once and read through casts (`zero((char *)&dat_30004030,0xc)`, `dbl((int *)&dat_3000403c)`), where `on` keeps `(T *)0x...`; the walk's end bound keeps its address (`v2 != (int *)0x30004060`), which `on` prints as the next object. `tests/stages/kuna-globalref-views.xml` is the two-pass stage test; `kuna-cli/tests/decompile_all_cli.rs` `an_address_read_at_two_types_round_trips_through_the_printed_c` compiles the printed callers under `on` and `views` and checks they print what the binary prints |
| `globalref_flash_armv7m` | 5 KB Thumb-only (Cortex-M4) freestanding ARM ELF built from `globalref_flash_armv7m.c` with Debian's `arm-linux-gnueabihf-gcc` 12.2 (`-O2 -mcpu=cortex-m4 -mthumb -mfloat-abi=soft -nostdlib -ffreestanding -static -Wl,-x` and the linker script in the source's header, which places `.rodata` in `.text` as Cortex-M startup scripts do; SHA-256 `827842070581632e57d15dc6330b58f7b9b446a8b14d4d04f987439ca95e943e`); a 16-byte key and a record in flash, a record and a function pointer in `.bss`, and a Thumb function pointer passed as `void *`; runs under `qemu-arm -cpu cortex-m4` | `globalref views` names an even address in an M-profile image's executable sections (`mix(&dat_1012c,a0)`, `load((uint4 *)&dat_21000,&dat_1013c)`) and never an odd one, which is a Thumb code pointer (`handler` + 1 is no `dat_` object). `tests/stages/kuna-globalref-views.xml`; `kuna-analysis` `loader::kuna_globalref` `only_a_thumb_only_image_has_flash_objects` checks the flash ranges |
| `callpush_gcc_O0_x86_64`, `callpush_gcc_O2_x86_64`, `callpush_clang_O0_x86_64`, `callpush_clang_O2_x86_64` | 16 KB dynamic x86-64 ELFs built from `callpush_x86_64.c` with `-std=gnu11` (`gcc -O0`, SHA-256 `e38361dc439e6aee85dd5490aee028a27ccd482f79942af90c19c9bb6b391456`; `gcc -O2`, `7893b3687219912158764b97f2d88021733a784626ab61b4c6f9f8a4224fe182`; `clang -O0`, `33ae7ec8ba7fe487f10dae74ccc5dc68c71b671f00b5ff4803d7f3bbddc7bdb2`; `clang -O2`, `20280d87be7481c45775303fb1a9196c98d60f461584080ecbde57f61892e700`; gcc 11.4, clang 14); `joined`, `stacked`, `twice` and `pc_here` each call `alloca` and then make calls through the moved stack pointer: `stacked` calls in a loop and passes `spread` two stack arguments, `twice` allocates again after a call, and `pc_here` runs `call 1f; 1: pop` and reads the pushed word back | `callpush` deletes the store each call makes of its own return address through a stack pointer the frame cannot track, and keeps the stack-argument stores and the push `call 1f` reads back. `tests/stages/kuna-callpush.xml` pins the gcc -O0 build in both arms; `kuna-cli/tests/decompile_all_cli.rs` `a_calls_own_return_address_push_is_part_of_the_call` checks all four builds: off prints every listed return-address store, on prints none, both make the same calls and keep the other stores |
| `signfield_zext_x86_64` | 16 KB dynamic x86-64 ELF built from `signfield_zext_x86_64.c` (`gcc -O2`, SHA-256 `ef09d82bc6923b77b0606de0229bab665d971b9eec5ffff6af386aa7a80c442a`); `f` reads one 16-bit field at `0xc` twice through the same pointer: into a signed comparison (`cmpw $0x2,0xc(%rdi)`), and after a call, zero-extended into `sink`'s 32-bit argument (`movzwl 0xc(%rbx),%edi`) | `structsynth` gives a field a signedness only when every read of its width agrees, so `field_0xc` is `unsigned short` and `sink(a0->field_0xc)` zero-extends as the binary does; taking the signed read's `short` made the printed call hand `sink` 4294941372. `kuna-cli/tests/decompile_all_cli.rs` `a_sign_contested_synthesized_field_round_trips_through_the_printed_c` compiles the printed `f` with its `structdefs` definition and checks `sink` receives 0x9abc |
| `unionfield_fp_x86_64` | 16 KB dynamic x86-64 ELF built from `unionfield_fp_x86_64.c` (`gcc -O2`, SHA-256 `6e47fe5afbaee90b87d05741a70629ba9db61d93c8a242cb39e5248bf4a33d32`); `vread` reads one 8-byte union member at `0x8` as a `double` (`movsd 0x8(%rdi)`) and as a `long` converted to `double` (`cvtsi2sdq 0x8(%rdi)`) | `structsynth` makes a field read both as a float and as a non-float raw bytes, so `field_0x8` is `char field_0x8[8]` and the double read prints `*(double *)a0->field_0x8`; a `long field_0x8` printed the value conversion `(double)a0->field_0x8`. `kuna-cli/tests/decompile_all_cli.rs` `a_float_and_integer_union_field_round_trips_through_the_printed_c` compiles the printed `vread` with its `structdefs` definition and compares every tag against the union read directly |
| `castimplied_gcc_O0_x86_64`, `castimplied_clang_O0_x86_64` | 17 KB dynamic x86-64 ELFs built from `castimplied_x86_64.c` (`gcc -O0`, SHA-256 `90810e213bb2a5560b51fe421dea22ce2d2631fd108e3199dc40961b3d23a24a`; `clang -O0`, `72428c082a9159f4f91ea8cfc43fc3c84c81b3f599664212788d259c69226088`); functions that widen a value into a libc argument (`memchr`, `strchr`, `toupper`), into a local of the wider type, out through `return`, and under another conversion, and three that must keep a cast: a sign change under a widening, a `size_t` argument from an `int`, a varargs `printf` argument | `castimplied` leaves out exactly the casts C's own conversion performs (`memchr(a0,a1,a2)`, `v1 = *(char *)(a0 + v2)`, `return a0`, `(int)(unsigned char)to_uchar(...)`) and keeps `(long)(int)a0`, `return (int)a0`, `(long)a2` and `printf("%ld\n",(long)a0)`. `kuna-cli/tests/decompile_all_cli.rs` `an_implied_cast_round_trips_through_the_printed_c` compiles the printed functions with the option off and on, with gcc and clang, and checks each build prints what the binary prints |
| `castnarrow_gcc_O0_x86_64`, `castnarrow_gcc_O2_x86_64`, `castnarrow_clang_O0_x86_64`, `castnarrow_clang_O2_x86_64` | 17 KB dynamic x86-64 ELFs built from `castnarrow_x86_64.c` with `-std=gnu11` (`gcc -O0`, SHA-256 `d0b255b76435771ee2a167ebc9726c14e640d00fa14c05c37c746468500f6f06`; `gcc -O2`, `d903a058b2e0428e29a7c947712ffec4ab2a03d92b9c6b8f3f0e07672c917b0d`; `clang -O0`, `ba64a1cc80039fb381eb6e650e4eb0af2dd1a46c5262844aa2240370fc088527`; `clang -O2`, `be0ccd062af16960c5aabc9f5a72e6a92ec19482678588996a2e7adfdece351a`); functions that narrow a `long` into an `unsigned int` local (unconditionally, on one path, and from the low half of a stack array `sscanf` fills), into `short` and `unsigned char` locals, an `unsigned int` into an `int`, bytes stored through a `char *`, the `int` arguments of `toupper` and `abs`, and a `return` from functions the test asserts return `int` and `short`, plus three that must keep their cast: a store into `unsigned int *` of a value narrowed to `int`, a narrowed operand of an addition, and one of a comparison | `castnarrow` leaves out the narrowing C's own assignment, argument or return conversion performs (`v1 = a0;`, `v1 = v3;`, `*a1 = a0;`, `toupper(a0)`, `return x;`) and keeps `*a1 = (int)a0;` and `(int)a0` under `+`. `kuna-cli/tests/castnarrow_round_trip.rs` compiles the printed functions beside the source with the option off and on, with gcc and clang at -O0 and -O2, and checks every function computes what the source computes |
| `sdivpow2_gcc_O0_x86_64`, `sdivpow2_gcc_O2_x86_64`, `sdivpow2_clang_O2_x86_64` | 2-3 KB x86-64 relocatable objects built from `sdivpow2_x86_64.c` with `-std=gnu11 -fno-inline -c` (gcc 11.4 `-O0`, SHA-256 `929f7e8284b85b4efd7914bbdc1b692af857ee80236820b7df1962130e375449`; gcc 11.4 `-O2`, `5a00e55cee47af23655cbe9f8b0881dd1d0b06056a8372da81ea5f72130642f6`; clang 14 `-O2`, `2cc423930f1549cfab979ded79c1a0311e1796b0255780856ebb0d24760ab573`); signed divisions of `int` and `long` by 2, 8, 1024 and the largest positive power of two, `(bytes + 512) / 1024`, `x / 8 * 8`, a quotient and remainder by 16, and `bits[n / 64] >> (n % 64)`, each but the halving compiled to a `lea; test; cmovs` (or `cmovns`) correction before the `sar` | every function prints its division with no branch (`return a0 / 8;`, `return (a0 + 0x200) / 0x400;`, `a0[a1 / 0x40]`). `kuna-cli/tests/sdivpow2_round_trip.rs` compiles the printed functions beside the source with gcc and clang at -O0 and -O2 and checks each computes what the source computes, at the most negative value, zero and around each power |
| `selectarith_gcc_O2_x86_64` | 2.7 KB x86-64 relocatable object built from `selectarith_x86_64.c` with `-std=gnu11 -fno-inline -c` (gcc 11.4 `-O2`, SHA-256 `510a4de6b14ef353bee93f2afccde798f0ee24960257397c56280577aaafa20a`); choices between two constants gcc computes without a branch: `cmp; sbb; and` (-10 or 0, 0x2cc or -1, `'\\'` or `'/'`), `sbb` from a constant (4 or 5, 1 or 2 stored to a global), `setcc; lea` (4 or 1, 1 or -1, 7 or 3 passed to a call), an unsigned borrow returned whole and with its low byte cleared, two 64-bit selects, a search of a constant table unrolled to three tests and a returned `setcc; lea` that is the whole body of the third test's `if`, and the sum of two comparisons | `option selectarith` (default `auto`) prints each returned select as two returns (`if (!a0) return -10; return 0;`, inside braces where it is an `if`'s whole body), the stored and passed ones as `?:` and the sum as its arithmetic. `kuna-cli/tests/selectarith_round_trip.rs` compiles the printed functions beside the source with gcc and clang at -O0 and -O2, under `auto` and `ternary`, and checks each computes what the source computes on both truth values and at the boundaries of each comparison |
| `strlenscan_gcc9_O1_x86_64`, `strlenscan_gcc9_Os_x86_64`, `strlenscan_gcc9_O1_i386` | 17 KB / 17 KB / 16 KB dynamic ELFs built from `strlenscan.c` with Ubuntu 20.04's gcc 9.4 (`-O1`, SHA-256 `bebfa93d43b6f86e0466176aca292a306de3121be84b0e7ed59d7a0c9159c3fe`; `-Os`, `27874724ed48b0525dc0c9142013c88fbd761a4cc294550f0e02ba53a9dc6e61`; `-m32 -O1`, `6c155e895ace3039ee6367fc303fa132141d7d31d733387276d75c2084c920c3`; all `-fno-pie -no-pie`), whose `strlen` calls gcc 9 expands inline as `or rcx,-1; xor eax,eax; repnz scasb; not rcx` (ECX on i386): a bare length, a suffix test, a copy sized by the length, the last character, a weighted sum of two lengths, a length followed by a store, by a call and by a `free`, an inlined `strcat` (a length then two byte stores), and a length on each side of a branch read after the join, plus two hand-written `repnz scasb` scans that are no string length: one for '/', one whose raw count is returned | `strlenscan` prints `strlen(s)` for the lengths, each taken where its scan was, and leaves both scans as loops. `kuna-cli/tests/strlenscan_round_trip.rs` checks that text with the option off and on and compiles the printed x86-64 functions beside the source with gcc and clang at -O0 and -O2, checking every function computes what the source computes |
| `stringcalls_pe_x86_64.exe` | 3 KB PE32+ written by `nasm -f bin` (2.15) from `stringcalls_pe_x86_64.asm`, whose header states the build line: string and memory routines expanded inline in the instruction shapes of MSVC (byte loops for `strlen`, `wcslen`, `strcmp`, `strcpy` and `wcscpy`; `repne scasb` with `rep movsd` and `rep movsb` for `strcpy`, `strcat` and `memcpy`; a literal copied and one compared; `repe cmpsd`), three loops that are none of them, and the exports that name the functions. `kuna-cli/tests/stringcalls_round_trip.rs` compiles the printed functions. |
| `repstring_x86_64`, `repstring_i386` | 2 KB static ELFs built from `repstring.c` with gcc 15.3 and lld 22 (`-Os -minline-all-stringops -fno-pic -fcf-protection=none`, linked `ld.lld -e fill32` and stripped to the function symbols; x86-64 SHA-256 `e64b59c1811d1f95e215f3b843658829768e8a0dcca39d1462458bd97f6ce353`, `-m32` `22b4c901720a588375904b93996bcf38c720a409db25e7f1a799ba4ea46152ad`): fills (`rep stosd` of a mixed word and of zero, `rep stosb`), copies (`rep movsd`, one returning the final destination) and compares (`repz cmpsb` for equality, order, a run-time length, with no flags set up first, and one whose final pointer is returned). `tests/stages/kuna-repstring.xml` and `kuna-repstring-i386.xml` hold their `.rodata` and `.text`; `kuna-cli/tests/repstring_round_trip.rs` compiles the printed x86-64 functions. |
| `rettriangle_gcc_O0_x86_64`, `rettriangle_gcc_O2_x86_64`, `rettriangle_clang_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `rettriangle.c` with `-fstack-protector-strong` (`gcc -O0`, SHA-256 `f20b3d88dd1c1ae31d2e244621d877e55ce927940906fd9885e7cca5f6658f75`; `gcc -O2`, `677603bae644385255b198f86f0f6280fd9b82a6a18490bcf95a5b02feba126f`; `clang -O0`, `b6d7cfb4e50065224449d3560429ba2bcfecb85aab20f721e60dc4e2f0f2ff4c`): `if (ok) celebrate(); return 0;`, the same `if` behind a stack-protected buffer, a source guard clause that compiles to the same shape, and two conditions before one return | `rettriangle` keeps one return at the join of a one-block `if`. `kuna-cli/tests/rettriangle_round_trip.rs` checks the returns printed with the option off and on and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, checking each returns and calls what the source does |
| `retshape_gcc_O2_x86_64` | 16 KB dynamic x86-64 ELF built from `retshape.c` with gcc 11.4 (`gcc -O2`, stack protector on by default, SHA-256 `96cd2264afe3f66e3effe4acc608be6e3f93b83ae2b38bc926ca6bac746d0c93`): a three-test `\|\|` guard whose shared `return 0` the splitters give each test, two guards each checking a call's result with their own `return;`, an error arm and a call arm joined by the stack-protector check before one exit, and a one-armed update of the returned value | `returndup auto` folds the three guards into one `\|\|` guard, keeps the two calling guards apart, returns in each arm of `describe` and keeps `wrap_add`'s update; `returndup record` prints the binary's guards and merged return. `tests/stages/kuna-retshape-guards.xml` and `kuna-retshape-arms.xml` load it whole; `kuna-cli/tests/retshape_round_trip.rs` checks the forms printed with `record` and `auto` and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, checking each returns and stores what the source does |
| `armtail_gcc_O2_x86_64` | 16 KB dynamic x86-64 ELF built from `armtail.c` with gcc 11.4 (`gcc -O2`, SHA-256 `11381a22bc133d568b5c6badfb01da7819291cd1c100c3266e5a1f2ec43e7046`): `check`, whose nested `if (m != 3) { note(..); work(m); } return -1;` gcc gives an epilogue of its own (structuring recovers the guard `if (a1 == 3) return -1;`), then two top-level guards; `reset`, a void function, and `pick`, a returned variable | `armtail` (the default) prints `check`'s nested block wrapped (`if (a1 != 3) { ... } return -1;`), `armtail off` the guard; the top-level guards are `tailform`'s and print the same either way, as do `reset` and `pick`. `tests/stages/kuna-armtail.xml` loads it whole; `kuna-cli/tests/armtail_round_trip.rs` compiles both printings beside the source with gcc and clang at -O0 and -O2 and checks each returns, calls and writes what the source does |
| `guardfold_gcc_O2_x86_64` | 16 KB dynamic x86-64 ELF built from `guardfold.c` with gcc 11.4 (`gcc -O2`, SHA-256 `b0d2a560817b9b22675132bf29efff06a910e5773f3e96bc20aab96281527cd4`): a guard `if (bits > 16 \|\| s->bits + (unsigned)bits > 32) return -2;` whose second test loads and adds before it compares, and a function that names an array entry and compares it with a parameter in a guard of its own | `guardfold` (the default) prints `prime`'s one `\|\|` guard with the load and the sum in front of the second test, and `pick`'s two guards; `guardfold off` prints `prime`'s two guards. `tests/stages/kuna-guardfold.xml` loads it whole; `kuna-cli/tests/guardfold_round_trip.rs` compiles both printings beside the source with gcc and clang at -O0 and -O2 and checks each returns and stores what the source does |
| `errtail_gcc_O2_x86_64` | 16 KB dynamic x86-64 ELF built from `errtail.c` with gcc 11.4 (`gcc -O2`, SHA-256 `ad771130c2ec2de35901c32e105fd67dbb9bdd84ef6d961245c4b168a9adecaa`): `commit`, a chain of `if (!step(p, k)) { free(p); return 0; }` guards whose `free; return 0` tails gcc cross-jumps into shared blocks; `report`, an if/else whose arms share a tail call; `both`, one `\|\|` guard | `errtail` (the default) prints `commit`'s guards one after another, `errtail off` the nested ifs; `report` and `both` keep their shared tail either way. `tests/stages/kuna-errtail.xml` loads it whole; `kuna-cli/tests/errtail_round_trip.rs` compiles both printings beside the source and checks each returns and frees what the source does |
| `boolret_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELF built from `boolret.c` with gcc 11.4 (`gcc -O0`, SHA-256 `6dbbaf8d8cdfc5fc051ce461462876e40d0e75f97fe1aa7fed6c5ce717fc4be1`): four functions whose whole body is a short-circuit test gcc materializes as a jump to a block that sets 1 and a block that sets 0 (one written as an `if` returning 0), and three that keep their `if`: a simple condition, two guards, and a guard after a store | `boolbranch return` prints the first four as one return of the condition (`return !(...)` where the guard returns 0); `boolbranch keep` prints a guard and two returns. `kuna-cli/tests/boolret_round_trip.rs` checks both forms and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, checking each returns and stores what the source does |
| `boolrettree_gcc_O2_x86_64` | 16 KB dynamic x86-64 ELF built from `boolrettree.c` with gcc 11.4 (`gcc -O2 -fno-inline`, SHA-256 `65cdf0b8562c3c26221e71997fffcc496ede0292033b85700d4032952bcdeb53`): short-circuit results gcc materializes as a guard returning 0 and a `setcc` value (`match`, `neither`, `all3`, `chain_calls`), and neighbours that keep their form: a returned call result known 0 only by the branch (`both`), a statement before the last test (`any3`, `any_neg`), a constant 5 (`pick`), a branch-free select of two values (`two_values`) and a simple test (`same`) | `boolbranch tree` prints the first four as one return of an `&&` expression; `boolbranch return` prints a guard and a return. `kuna-cli/tests/boolrettree_round_trip.rs` checks both forms and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, checking each returns what the source does and calls the helpers as often |
| `bitswitch_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELF built from `bitswitch.c` with gcc 11.4 (`gcc -O0`, SHA-256 `42efd2e57b4e9297ae439daa0117c01937eb876265328ad969f61242301bf191`): seven switches whose cases share bodies, which gcc lowers to a range check on `x - min` and a test of one bit of a constant mask per body: one mask (`one_mask`), two masks (`two_masks`), two masks over an `unsigned char` from `'a'` (`offset_char`), three masks from 100 (`three_masks`), two masks from 40 whose arms update a global (`counted`), and two loops over pointers whose null test `continue`s (`still_open`, openssh's `channel_still_open`) or `break`s (`first_open`) in front of a switch with `continue`, `return` and `abort()` arms | `loweredswitch auto` prints each as its switch, the loops' null tests in front of it; `loweredswitch on` prints the bit tests. `kuna-cli/tests/bitswitch_round_trip.rs` checks both forms and compiles the printed functions beside the source with gcc (and clang when installed) at -O0, checking every input from the lowest case value minus 2 to 66 above it, and the loops on arrays with null entries first, in the middle and last, `abort` turned into a `longjmp` |
| `tailform_gcc_O2_x86_64`, `tailform_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `tailform.c` with gcc 11.4 (`gcc -O2`, SHA-256 `0dfccde1d7bb217f6c90c331008a9bfe00b5ebabab40e5c0e9bf7eb2189ab76c`; `gcc -O0`, `8f82b34192b106a6483d78be64044d6b076578961b88c7659dcf33c99d3fd9cf`): a one-statement void tail that becomes a tail jump, two calls before `return 0`, a compound condition whose arm repeats the final `return 0`, a condition before a sibling call, an argument returned on both paths, a six-statement void body behind a NULL check, a list walk with a long body and one behind a guard clause, and `return -1` against `return 0` | `tailform` prints the short tails wrapped (`if (!a0) note();`, `if ((int)a0) { record(a0); record(a1); } return 0;`), drops the repeated return and puts the long body behind `if (!a0) return;`; the list walks' guards stay `looptest`'s (`while (a0)`). `tests/stages/kuna-tailform.xml` holds the -O2 `.text`; `kuna-cli/tests/tailform_round_trip.rs` checks the form printed with the option off and on and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, checking each returns and stores what the source does |
| `tailnoret_gcc_O2_x86_64`, `tailnoret_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `tailnoret.c` with gcc 11.4 (`gcc -O2 -fno-reorder-blocks-and-partition`, which keeps the fatal paths in their functions, SHA-256 `c876ee300614062bb52463761cf86fbc4f15a23eba86672f30d1d49097e926e9`; `gcc -O0`, `7922a044e4912ad1da1de3afedc8637c74c0e518e09b6fa96e7678aab011bb00`): `if (r < 0) abort(); return r;`, a two-statement `fprintf`/`exit` arm before a valued return, two `abort` tests in a row, the test of a found list node after its loop, and a void store behind an `abort` test | `tailform` prints the call that does not return as the `if` body and the return after it (`if (!v2) { __fprintf_chk(..); exit(2); } return v2 + 7;`). `tests/stages/kuna-tailform-noreturn.xml` loads the -O2 image; `kuna-cli/tests/tailform_noreturn_round_trip.rs` checks the form printed with the option off and on and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, `abort` and `exit` replaced by a `longjmp`, checking each returns, stores and stops where the source does |
| `noreturn_loop_x86_64` | 5.5 KB static x86-64 ELF with symbols, built from `noreturn_loop_x86_64.s` (`llvm-mc -triple=x86_64 -filetype=obj noreturn_loop_x86_64.s -o n.o`; `ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start n.o -o noreturn_loop_x86_64`; LLVM 22.1.2, LLD 21.1.8), SHA-256 `e132b4655be57316ad10f5c723f096dcf245d7e4228647c4936a233ba334ad1b` | an endless loop does not return (`noreturn_propagate`): no name is on a no-return list. `spin_exit` (0x401030) is musl's `_Exit` (`exit_group`, then `exit` in a loop), `wrap_exit` (0x401050) is musl's `exit` (two returning helpers, then `spin_exit`), and `caller_a` (0x401090) and `caller_b` (0x4010b0) end in a call to `wrap_exit` followed by padding. The controls each have a caller with code after the call: `halt_wait` (`hlt; ret`), `loop_exit` (a loop with an exit to a return), `loop_tail` (a loop with a conditional tail call to a returning function), `loop_jump` (a loop through an unresolved `jmp *%rcx`) and `trap` (`ud2`). Read by `tests/stages/kuna-noreturnloop.xml` |
| `retpoline_x86_64` | 6.0 KB static x86-64 ELF with symbols, built from `retpoline_x86_64.s` (`llvm-mc -triple=x86_64 -filetype=obj retpoline_x86_64.s -o r.o`; `ld.lld -static -z max-page-size=0x1000 -Ttext=0x401000 -e _start r.o -o retpoline_x86_64`; LLVM 22.1.2, LLD 21.1.8), SHA-256 `150d132de634aa822a6fd20f7499546de81eec75e71217197eff1f1604645ece` | the loop after a call proves nothing when the callee does not come back to it (`noreturn_propagate/kuna_returnsite.rs`). `thunk_store` (0x401030, `mov %r11,(%rsp); ret`), `thunk_drop` (0x401050, `lea 8(%rsp),%rsp; ret`) and `thunk_jump` (0x401070, `add $8,%rsp; jmp *%r11`) are the retpolines compilers emit, and `mixed` (0x4010e0) has one beside a path that never returns; each has a caller with code after the call. The controls loop after a call that does come back, so they and their callers do not return: `spin_after_helper` (an ordinary helper), `spin_after_pc` (a callee that reads its return address), `spin_after_rewrite` (one that writes the same value over it) and `spin_after_carry` (one that pops it and jumps back through the register on both ways of a branch). Read by `tests/stages/kuna-retpoline.xml` |
| `fatalchain_gcc_O2_x86_64`, `fatalchain_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `fatalchain.c` with gcc 11.4 (`gcc -O2 -fno-reorder-blocks-and-partition`, SHA-256 `7c68b5b53dee72b8dd2eafeefd371ffbaea05156734df4ddd248bb37fa5ac301`; `gcc -O0`, `1d2ed5efba27de3541d5e3671ef321292b88e7bae5c1ef001d4c08974a4116e8`): chains of tests `(r = put(..)) != 0 || ..` that all branch to the no-return `fatal`, alone (`reply`), before the rest of the function (`compose`), two after a single test (`twice`), and one whose second test makes four calls first (`wide`) | `condfold noreturn` prints each chain as one `if` over the `||` chain with `fatal` as its body and the rest after it; `wide` keeps its ladder. `tests/stages/kuna-fatalchain.xml` loads both images; `kuna-cli/tests/fatalchain_round_trip.rs` checks the form printed with `condfold off` and the default and compiles the printed functions beside the source with gcc and clang at -O0 and -O2, `put` failing at each call in turn and `exit` replaced by a `longjmp`, checking each returns, stores and stops where the source does |
| `chainfold_gcc_O2_x86_64`, `chainfold_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `chainfold.c` with gcc 11.4 (`gcc -O2 -fno-reorder-blocks-and-partition`, SHA-256 `44066128b4c7bb15de7925e1b3cdf9df10a07ea90253fb5996715ae1fddbe39a`; `gcc -O0`, `f4a70e49d309bd748180ab917a2698b3d385acea9a4682360e6b8dbaf4824675`): chains of tests `(r = put(..)) != 0 || ..` that all branch to one error block `note(r); return -1;` (`send`) or `note(r); return;` (`store`, and `commit`, which stores `order = 1` between its two calls and is defined after `main` so the other functions keep their addresses), the helpers `noipa` so gcc keeps the call ABI | `condfold auto` prints the -O2 `store` chain as one condition and `commit`'s store as a comma operand of it and keeps the -O0 ladders, which the unoptimized detector flags. `tests/stages/kuna-chainfold.xml` loads both images; the second test of `kuna-cli/tests/fatalchain_round_trip.rs` compiles the printed functions beside the source with gcc and clang at -O0 and -O2, `put` failing at each call in turn, and compares results, stores and the call order |
| `o0fold_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELF built from `o0fold.c` with gcc 11.4 (`gcc -O0`, SHA-256 `aa623b64e8a22291612b0ed4f98821505fd78ff53a7d1380c8a1dc9c187360aa`): `show` tests `get_in(m) == 0 \|\| get_in(m) == get_out(m)` before an if/else, and `add` sends three tests to its `cleanup:` label with `goto cleanup;` | `condfold auto` folds `show`'s chain into one condition, which removes the goto the ladder needs to reach the shared arm, and leaves `add`'s tests and its gotos alone; `condfold noreturn` prints the ladder and the goto. `tests/stages/kuna-o0fold.xml` loads the image; the third test of `kuna-cli/tests/fatalchain_round_trip.rs` compiles the printed functions beside the source with gcc and clang at -O0 and -O2, `strdup` failing at each call in turn, and compares `col`, the list entry, the `strdup` calls and the frees |
| `nestand_gcc_O2_x86_64`, `nestand_gcc_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `nestand.c` with gcc 11.4 (`gcc -O2 -fno-reorder-blocks-and-partition`, SHA-256 `00312ce3ebc89a2b15f0c425db8e3d99a8f6c4576b09923b69e1a495cd76ddcb`; `gcc -O0`, `27cfbd263be7fc9ea64b42019ff6d95d581e44daef032358874f2e16bc8cb346`): `nobody` and `path` test a global or a byte and then a call or a load inlined into the second comparison, `chained` tests a two-test chain and then a call, and `outer_else`, `inner_else`, `second` and `kept` put an `else` on either `if`, a second statement in the outer body, or an assignment before the inner test; the helpers are `noipa` so gcc keeps the calls | `condfold auto` prints `nobody` and `path` at both levels and the -O2 `chained` as one `&&` condition and keeps the other nests; `condfold noreturn` prints every nest. `tests/stages/kuna-nestand.xml` loads both images |
| `castternary_gcc_O0_x86_64`, `castternary_clang_O0_x86_64` | 17 KB dynamic x86-64 ELFs built from `castternary_x86_64.c` (`gcc -O0`, SHA-256 `6677cce45d4c629af42a9b77dabd8424efbabc56eb66183217e4ac603c945adf`; `clang -O0`, `54ee5fdc0d0f500626fbed01e96dc587a15e2ba3d8300fe8f7fac8a2ae41cd23`); a textbook base64 decoder (`in[i] != '=' ? table[(unsigned char)in[i]] : 0`, four per quantum) and functions whose conditional puts a `char`, `unsigned char`, `short`, `int` or `unsigned int` arm against an `int`, negative, `0xffffffff`, `0xffffffffffffffff` or `3000000000` constant, a second cast, or a `-5` that must keep the `(long)`; gcc -O0 keeps each result in a register, so its build prints conditionals, while clang -O0 spills it and most of its diamonds print as if/else | `castternary` leaves out the arm widening the conditional performs (`v2 = (...) ? *(char *)(...) : 0`, `c ? *(unsigned char *)p : 0xffffffff`, `c ? (unsigned long)a0 : a1`) and keeps `(long)*(int *)(...) : -5` and `(unsigned int)(a0 < a1)`. `kuna-cli/tests/decompile_all_cli.rs` `a_conditional_arm_cast_round_trips_through_the_printed_c` compiles the printed functions with the option off and on, with gcc and clang at -O0 and -O2, and checks each build prints what the binary prints |
| `globalstore_gcc_O0_x86_64`, `globalstore_gcc_O2_x86_64`, `globalstore_clang_O2_x86_64` | 21 KB non-PIE x86-64 ELFs built from `globalstore_x86_64.c` (`gcc -O0 -fno-pie -no-pie`, SHA-256 `b39c95109beafa4fec63a924dd0039c08e9d1e6c4c4c900e7dff11135f70c512`; `gcc -O2 -fno-pie -no-pie`, `71d0812d79bfc908efcab22c0a9917d35907b51826d3ab8b43c251846a342a77`; `clang -O2 -fno-pie -no-pie`, `e69d55bdf39927e8e095f8257fa41fd49c9c77ab4faa3fb19d0a661861935677`); functions store a register value to a `volatile int`, `volatile unsigned`, `volatile unsigned char` or plain global and then read it through a logical or arithmetic shift, an unsigned or signed divide/remainder/compare, a widening (`w_sext`, and `w_first`, cron's `first_word`), a conversion to `double` (`w_i2f`) or a byte compare against `0xfd` (`w_eqc`), or reach one of those through `+` or `^` (`w_sadd`, `w_xordiv`, `w_f`, `w_sidx`, `w_cond`), or compare a short or byte computed with `+`, `-`, `~` or `^` against a constant a fold moves across that operator (`w_fold16`, `w_fold8`, `w_neg16`, `w_sub16`, `w_not16`, `w_xor16`) or test the carry of `u + 5` (`w_carry16`), or or two compares that merge into `u < 2` (`w_meld16`), across a branch merge, a straight line, a loop and two store orderings; `w_alias` stores a `strtoul` result to a global before a pointer store that may alias it; `w_realias`, `w_rephi`, `w_reboth` and `w_recopy` store to a plain `int` and then store through a pointer that may point at it, so the compiler loads the global back; `w_ohoist`, `w_oif` and `w_oloop` store through such a pointer, load a plain global, store a new value to it and still use the value they loaded | a value a sign-sensitive operation reads keeps its own variable instead of merging into the global it is stored to, and the store stays where the binary makes it: `else { u = init*3; sink = u; r = (int)(u >> 4); }` prints `sink = a0 * 3; v1 = (unsigned int)(a0 * 3) >> 4;` rather than re-reading `sink >> 4`, `w_sadd` prints `v1 = a0 * 3 + 1 >> 4;` rather than `usink + 1 >> 4`, `w_fold16` prints `v1 = (short)(a0 * 3) == -1;` rather than `hsink == -1`, `w_first` prints `v3 = 1 - retsel; retsel = v3; v2 = v3 * 0x20001L;`, and `w_alias` keeps `res = v2;` ahead of `*a0 = 7;`; the load the binary makes after the pointer store still reads the global (`w_realias` prints `if (gre <= -1)`, `w_recopy` prints `gre2 = gre;`), and a value loaded before such a store is not copied out above the pointer store (`w_oif` prints `v1 = gold + 1;` after `*a1 = a2;`, not `v1 = gold;` at the top). `kuna-cli/tests/decompile_all_cli.rs` `a_value_read_by_a_sign_sensitive_op_is_not_re_read_from_a_global` gives each global its real type and checks the gcc and clang builds print what the binary prints (clang -O2's `w_first`, gcc -O0's `w_rephi`, and `w_ohoist` outside gcc -O2, `w_oif` at gcc -O2 and `w_oloop` outside gcc -O0 are kept from the source: their other defects are outside this test) |
| `globalptrstores_x86_64.o` | 18 KB x86-64 relocatable object built from `globalptrstores_x86_64.py` (`gcc -O2 -c`, Ubuntu gcc 11.4.0, SHA-256 `fe45ce13e3bf7486d1b892b446dfb0b553be4dce6b25ab3e49d8f56c95f82eb4`): `big` stores a pointer to a global 200 times, each store followed by a store through another pointer, a load through the global and an early return | decompile time of a global with many kept stores (issue #818): `tests/cli/repeated-global-pointer-stores-decompile-fast.json` bounds the wall time and pins the load through the global after the pointer store |
| `castwiden_gcc_O0_x86_64`, `castwiden_clang_O0_x86_64`, `castwiden_gcc_O2_x86_64` | 17 KB dynamic x86-64 ELFs built from `castwiden_x86_64.c` (`gcc -O0`, SHA-256 `14bc32f7fc9b436c551b7409f4c1016cf4d9877ffc828b8775fa69ce1ac85356`; `clang -O0`, `941e8ebe73b5790e37b7aa2ba2b3868c5d92d2b4fe1f479a9bd3864ea51af96f`; `gcc -O2 -fno-inline`, `610e6932ec7411570dab72578cc31824429a346377845246160809bc09895855`); functions that widen a 32-bit or narrower value to 64 bits beside a loaded or field `long`, beside a literal, into a store, an assignment, a `memchr` length and a return, one beside a negated literal past `int` (`-0x80000000L`), and three that must keep their cast (a shift, a comparison, a zero-extension beside a signed `long`) | `castwiden` leaves out a widening C's usual arithmetic or assignment conversion performs (`a1 + ((long *)a0)[1]`, `((long *)a0)[1] = a1;`) and, with `literal`, prints the 8-byte literal beside one with its suffix (`a0 * 0xcL + 7`). `kuna-cli/tests/decompile_all_cli.rs` `an_implied_widening_round_trips_through_the_printed_c` compiles the printed functions with each option value under gcc and clang at -O0 and -O2 and checks they print what the fixture prints |
| `castsign_gcc_O0_x86_64`, `castsign_clang_O0_x86_64`, `castsign_gcc_O1_x86_64`, `castsign_clang_O1_x86_64` | 16 KB dynamic x86-64 ELFs built from `castsign_x86_64.c` (`gcc -O0`, SHA-256 `75a6c91c265cac25d9bb7a7a995d3dbba71019ee570d6d643023c98ccdc9c6d9`; `clang -O0`, `8ec7854cf7f37bd1676daac5f471b327cda3a154bcc31f21f87468fec2bd3117`; `gcc -O1`, `90d052a17af8e91e519e888bbe69ce1ed08831e73e1347efeb24af322ae49ff3`; `clang -O1`, `f6a3cb9c04602b758c4101d1f3c2659c63239518c28c178f9478d96f726a5b6b`); functions that keep a length or index taken from `strlen`, an unsigned char table or an unsigned int table and compare it signed (a stack slot at `-O0`, a register at `-O1`, used as a pointer index), and two that must stay unsigned: a value compared both ways, a value shifted logically | every signed-only variable here is also decremented, incremented or offset, so `castsign` leaves each declaration as it was; the only change it makes is dropping the `(unsigned long)` on `v1 = *(unsigned int *)(...)` into a local `signedness` already declared `long`. `kuna-cli/tests/decompile_all_cli.rs` `a_signed_only_variable_round_trips_through_the_printed_c` compiles the printed functions with the option off and on, with gcc and clang at `-O0` and `-O2`, and checks each build prints what the binary prints |
| `castsign_dwarf_gcc_O0_x86_64` | 18 KB dynamic x86-64 ELF with DWARF, built from `castsign_dwarf_x86_64.c` (`gcc -O0 -g`, SHA-256 `cf4de1b0a10d2698c4833efd223cf98a6e0ee53ddf989fe72fec2d368cf75cc3`); `sign_of` keeps a value the source declares `unsigned long` and only compares signed | kuna locks a DWARF local's type, so `castsign` must leave `unsigned long n;` and its `(long)n` alone; with the debug info stripped the same slot is declared `long`. `kuna-cli/tests/decompile_all_cli.rs` `castsign_leaves_a_locked_declaration_alone` |
| `dwarf2_members_x86_64.o` | 3.1 KB x86-64 relocatable object with DWARF 2, built from `dwarf2_members_x86_64.c` (`gcc -O1 -gdwarf-2 -gno-record-gcc-switches -fdebug-prefix-map=$PWD=. -c`, Ubuntu gcc 15.2.0, SHA-256 `ad0d89864a97e343d0f94891e192883df869b7eb778337526a9b5bc0ac636a99`); every member location is a `DW_OP_plus_uconst` expression | DWARF 2 member and bitfield offsets: `second` returns `p->b` and `high_bits` returns `f->hi`. `kuna-cli/tests/dwarf_member_layout.rs` |
| `dwarf_addrx_x86_64`, `dwarf_addrx_aarch64_be` | 3.0 KB and 2.7 KB static ELFs with DWARF 5 and no symbols for their statics, built from `dwarf_addrx.c` (`clang --target=<triple> -O1 -gdwarf-5 -ffreestanding -fno-pic -nostdlib -no-pie -fdebug-compilation-dir=. -fuse-ld=lld -Wl,--no-dynamic-linker -Wl,--discard-all`, clang 22.1.8; the x86-64 image also carries the `endbr64`s of `-fcf-protection=full`, and Ubuntu clang 21.1.8 given that flag emits the same instructions and DWARF at other addresses; SHA-256 `f6029eef46409ddd0d75e400ac5eb58799e0fc79b674b9f9b49e734cf7ae7dec` and `20495bf35b28e386b6f0eacfee7daed9b087f7f7489f6b3868e5e11fbc5f2905`) | A static global located by `DW_OP_addrx` takes its DWARF name on either byte order (`tests/stages/kuna-dwarf-addrx.xml`). |
| `dwarf_static_member_x86_64.o` | 2.9 KB x86-64 relocatable object with DWARF 4, built from `dwarf_static_member_x86_64.cpp` (`g++ -O1 -gdwarf-4 -gno-record-gcc-switches -fdebug-prefix-map=$PWD=. -c`, Ubuntu g++ 15.2.0, SHA-256 `57c9cacf1bf9ba9605bc901cd15f3e6e7a7238c15a76bcd7031250909bdbb557`); `Counter::instances` is an external, declaration-only `DW_TAG_member` without a location | a static data member is not part of the layout: `first_of` returns `c->first`, not the static member at offset 0. `kuna-cli/tests/dwarf_member_layout.rs` |
| `dwarf_bitfields_ppc_dwarf4.o`, `dwarf_bitfields_mips_dwarf5.o`, `dwarf_bitfields_x86_64.o` | 3.8, 4.2 and 4.5 KB relocatable objects built from `dwarf_bitfields.c`: 32-bit PowerPC with DWARF 4 (`powerpc-linux-gnu-gcc -O1 -gdwarf-4 -gno-record-gcc-switches -fdebug-prefix-map=$PWD=. -c`, Ubuntu gcc 15.2.0, SHA-256 `7684e2a4934584a26b95c990d4475a106b12e5862d390303d27c33b9819ca7ff`), MIPS32 o32 big-endian with DWARF 5 (`clang --target=mips-linux-gnu -O1 -gdwarf-5 -fdebug-prefix-map=$PWD=. -c`, Ubuntu clang 21.1.8, SHA-256 `603c18cdae57e34ba1a3594c60a2b39118b08fc17e573d6d9722be4a981bb36a`) and x86-64 with DWARF 4 (`gcc -O1 -gdwarf-4 -gno-record-gcc-switches -fdebug-prefix-map=$PWD=. -c`, Ubuntu gcc 15.2.0, SHA-256 `2ec71912032709d4abb8023735601913f60f4915f22f6cc09803b7eb8e0b0327`); GCC spells each bitfield with `DW_AT_bit_offset`, clang with `DW_AT_data_bit_offset` | bitfields are placed in the target's bit order and listed in memory order: `get_lo`, `get_hi`, `get_b`, `get_count` and `get_c` return `p->lo`, `p->hi`, `p->b`, `p->count` and `s->c`, and `set_b` stores `p->b = v`. Before, big-endian reads printed masks (PowerPC `get_hi` and `get_wide` failed with LOSS-131) and x86-64 `get_c` printed `ZPULL(*s,6,4)`. `kuna-cli/tests/dwarf_member_layout.rs` |
| `castsign_wrap_gcc_O0_x86_64`, `castsign_wrap_clang_O0_x86_64`, `castsign_wrap_gcc_O1_x86_64` | 16 KB dynamic x86-64 ELFs built from `castsign_wrap_x86_64.c` (`gcc -O0`, SHA-256 `739ef7f2259678d34d3d3a9f5090b987d1de4bdbd0af481e8a1c37a6761b5cf0`; `clang -O0`, `5f532b0625b03bfa8b9638014e63b2f571659e5fbdb6499e3cc53c6638d5fbd2`; `gcc -O1`, `5fc9e77bf29f3d58058f599cadf70654df131e15d82151fafe6c4f16c62094a5`); values read with `strtoul` and compared signed. Five do unsigned arithmetic on the value (`(long)(v - 1) >= 0`, `(long)(v + 1) > (long)v`, `(long)(deadline - now) > 0`, `(long)--v >= 0`, and a 32-bit `(int)(v - 1) >= 0`); `sign_of` and `sign_of32` only compare it; `peek` also indexes a string with it | `castsign` must leave the five arithmetic shapes unsigned, since declaring them signed turns wrapping arithmetic into signed overflow that gcc (at `-O0`) and clang (at `-O2`) fold, and must declare `sign_of`'s, `sign_of32`'s and `peek`'s value signed (at `-O1` `peek`'s is a register local). `a_signed_only_variable_round_trips_through_the_printed_c` feeds them `2^63 - 1`, `2^63`, `2^63 + 1` and the 32-bit edges and checks every gcc/clang `-O0`/`-O2` build of the printed C prints what the binary prints; `castsign_leaves_a_locked_declaration_alone` asserts types on `sign_of` and `peek` |
| `castsign_eq_gcc_O0_x86_64`, `castsign_eq_clang_O0_x86_64` | 16 KB dynamic x86-64 ELFs built from `castsign_eq_x86_64.c` (`gcc -O0`, SHA-256 `89a76af97c5a0fc3d3e9eff3eaa263acdcc9e93d56a3d235448cf16c30ad49e3`; `clang -O0`, `48223377293e92e4aa464b148a558cd65cc85d9725bbfde0fe90c1945184e114`); values read with `ntohl` or `strtoul`, compared signed, and compared for equality with a constant whose top bit is set (`v == 3000000000u`, `v == 10000000000000000000UL`, `v != ...`, `(v \| 0x80000) == ...`); `c_eq7` compares with `7` instead | kuna prints those constants as decimal literals, whose C type is wider than the declaration, so `castsign` must leave the four values unsigned: declared signed, `v` is sign-extended to the literal's type and the comparison is false for every input. `c_eq7` is still declared `long`. `a_signed_only_variable_round_trips_through_the_printed_c` checks every gcc/clang `-O0`/`-O2` build of the printed C prints what the binary prints |
| `castobject_gcc_O0_x86_64`, `castobject_clang_O0_x86_64`, `castobject_gcc_O2_x86_64`, `castobject_clang_O2_x86_64` | 16 KB dynamic x86-64 ELFs built from `castobject_x86_64.c` (`gcc -O0`, SHA-256 `fcd6501b6b1c2a81af5771825dd5dffb37d606e1d994c25d2ef4b60ffbb3a32d`; `clang -O0`, `ecbe4ab912f646d6b79c0bfa96c811c39c730d4811177230838698fcd9b41d55`; `gcc -O2 -U_FORTIFY_SOURCE`, so `getgroups` is not the `__getgroups_chk` no header declares, `3db01795141767cae8083a64f1f04f0ca759753025e60606257c155044f6c361`; `clang -O2`, `876b9749b0ba82ea8e38a57681577dbd2e9277ee53d1375d055adafa8de56196`); an `int status` filled by `waitpid`/`wait` and read with the `WIFEXITED`/`WEXITSTATUS` tests, compared and divided signed, kept in a pointer before the call, read one byte at a time, incremented as `unsigned int`; an `int` that two `pthread_setcancelstate` calls fill; and objects that start with a parameter's value (`waitpid` on a pid with no child and `getgroups` with a size of 0 leave it in place) read signed only, or also by a logical shift, an unsigned compare, a zero-extension, a signed compare of a `gid_t`, or a logical shift of the value stored into the object | `castobject` must declare `exit_code`'s status and `init_signed`'s object `int` at `-O0` (`waitpid(a0,&v1,0)` instead of `(int *)&v1`) and leave every other function as it was: at `-O2` the status is shifted right logically, which an `int` would cast back, and every other object has a reader that wants it unsigned. `kuna-cli/tests/decompile_all_cli.rs` `an_out_parameter_local_round_trips_through_the_printed_c` compiles the printed functions with the option off and on, with gcc and clang at `-O0` and `-O2`, and checks each build prints what the binary prints over values with the top bit set |
| `foldcallret_sc_gcc_O0_x86_64`, `foldcallret_sc_clang_O0_x86_64`, `foldcallret_sc_clang_O2_x86_64` | 16 KB dynamic x86-64 ELFs built from `foldcallret_sc_x86_64.c` (`gcc -O0`, SHA-256 `5053cd2d60a9202e3abb2ee8f4ea6510e9ec793d5ce0f00dd2ae8bb51d9f089c`; `clang -O0`, `ec7c99b1a154aaaca316fd378140b7f5d0236a74f1ceaff8e3d45136e46eafd4`; `clang -O2`, `624653c5f513113899610ccbfe4b296f8f71d2394c4547fd280cc46b1b704c36`); `w1f` and `w4f` always call `tick` and combine its result with `a > 5` through a non-short-circuit `&` | `foldcallret` never folds `tick` into the right-hand operand of the `&&`/`||` the printer emits (GH-684): gcc -O0 and clang -O2 keep `v1 = tick(a0);`, clang -O0 (call on the left) still folds. `kuna-cli/tests/decompile_all_cli.rs` `a_call_in_a_short_circuit_operand_round_trips_through_the_printed_c` compiles the printed functions and checks both calls are made (`2 0`) |
| `structsynthchain_x86_64` | 15.8 KB non-PIE x86-64 ELF built from `structsynthchain_x86_64.c` (`gcc -O2 -no-pie -fno-stack-protector -fcf-protection=none -fno-inline -fno-reorder-functions`, symbols kept, SHA-256 `6dd4ba2be931f9ee31ba0d636613aad25cf7e40646c2e2df0ade0dbb740501c7`) holding three readers of one record in address order: `fb` claims four fields, `fa` two of them, `fc` eight that include `fb`'s four | `structsynth`'s convergence sweep under `decompile-all`: `fc` supersedes `fb`'s structure and the sweep moves `fb` onto it, while `fc` is past the growth bound for `fa`, so `fa` keeps the structure it was first given (`struct_0`) and no third name is minted. `tests/cli/structsynth-sweep-mints-no-third-name.json` pins it |
| `retypeenum_x86_64` | 16 KB dynamic x86-64 ELF built from `retypeenum_x86_64.c` (`gcc -O0`, gcc 11.4), SHA-256 `e0a5e504ca542eb9eb4327b6adc68429f7a69c076e50783377cdc469b2009419`: `step` keeps an `enum state` in an `int`, `pick` an `enum color` | a `type` directive retyping such a local to its enumeration names the constants it meets (`v1 = RUN`, not `v1 = 3`), because the retype reaches type inference. `kuna-cli/tests/stable_local_names.rs` |
| `sharednames_x86_64` | 16 KB dynamic x86-64 ELF built from `sharednames_x86_64.c` (`gcc -O2 -fno-inline`, gcc 11.4), SHA-256 `235899af744baead72b0ac083a0606cd161314b545b62a89ed081c01c6665a0d`: `sprint_status` holds an `unsigned int` and its returned `int` length both in `eax` | two `name` directives giving both one name print `dup` and `dup_1`, but the print a later directive resolves against declares the pair once; a directive naming either is rejected rather than applied to the other. `kuna-cli/tests/stable_local_names.rs` |
| `resizelocal_x86_64` | 5.4 KB static x86-64 ELF built from `resizelocal_x86_64.c` (`gcc -O0`, gcc 12.2; flags in the source), SHA-256 `2ffc7b369d5a6d3847788162e24841e047b21958a40f112bb51204c397eb347e`: four adjacent bytes a loop updates, one eight-byte store over a byte, a byte, a halfword and a word, two words passed by address, and a word that indexes another local's bytes | a `type` directive that gives a stack local another width, or is refused. `kuna-cli/tests/stable_local_names.rs`; `tests/stages/kuna-resizelocal-*.xml` holds the same `four` and `split` for x86-64, AArch64, ARM and big-endian MIPS |
| `resizeindex_x86_64` | 5.7 KB static x86-64 ELF built from `resizeindex_x86_64.c` (`clang -O1`, clang 14.0; flags in the source), SHA-256 `a7676114b9c98b18e6be73bcd78db5d3cd613dc7937992bc5ff4b0714dfedf63`: two indexes whose constant is folded into the stack address of the local before the array, one from a local's own address, and a word whose low byte holds nothing | a `type` directive that resizes a local and would move an index to another one is undone, and so is one the output does not show. `kuna-cli/tests/stable_local_names.rs`; `tests/stages/kuna-resizelocal-index.xml` holds the same code |
| `resizearray_x86_64` | 5.2 KB static x86-64 ELF built from `resizearray_x86_64.c` (`gcc -O1`, one function at `-O0`, gcc 11.4; flags in the source), SHA-256 `1dc9057730ae7664cb6fdf3146821aade1e30b9fdc250213805583f19118854d`: an array of records beside a local, indexed with and without a constant folded into its address | the array keeps its extent when a `type` directive resizes the local. `kuna-cli/tests/stable_local_names.rs`; `tests/stages/kuna-resizelocal-array.xml` holds the same code |
| `resizewide_x86_64` | 5.2 KB static x86-64 ELF built from `resizewide_x86_64.c` (`gcc -O1`, one function at `-O0`, gcc 11.4; flags in the source), SHA-256 `106bb292f06da2fee29ce9a926ba1db47347d6a7df0b12a531a55ea6d20b2e1d`: eight bytes passed by address whose second byte or upper word is a local of its own, alone and beside eight other locals | a `type` directive reads the width of a local from its declaration, and of ten resizes only those at fault are refused. `kuna-cli/tests/stable_local_names.rs` |
| `resizenext_x86_64` | 5.1 KB static x86-64 ELF built from `resizenext_x86_64.c` (`gcc -O0`, gcc 12.2; flags in the source), SHA-256 `bdd3cdea4081561d416e8c4ca7c06f2688647e7fb0aa8295077cbb977d9e7cf0`: two locals passed by address, the second where an array ends, eight bytes a loop indexes before another array, and a halfword that starts a structure cleared by eight-byte stores | a scalar `type` over an array whose end is only the next local's address applies, an index into it stays on it, and a type of the declared width is no resize. `kuna-cli/tests/stable_local_names.rs` |
| `resizeparam_x86_64` | 6.0 KB static x86-64 ELF with DWARF built from `resizeparam_x86_64.c` (`gcc -O0 -g`, gcc 12.2; flags in the source), SHA-256 `dbd3fdfa8fd80fd9ed93d19f15c5518064ee15152ed383314bddb84002820dde`: `count` keeps its parameter `n` in a stack slot of the same name, before unused bytes | a `type` that widens the slot, printed `n_1`, keeps that name for its parts. `kuna-cli/tests/stable_local_names.rs` |
| `resizewalk_i386` | 4.6 KB static i386 ELF built from `resizewalk_i386.c` (`gcc -O2`, gcc 12.2; flags in the source), SHA-256 `522c54a036ccb635522ffab285437ef87d892b151583ea1c3b430739b44b077f`: `bytesloop` walks two stack words by a byte pointer to their end | a scalar `type` over an array whose end the function names is refused, and an array of bytes applies. `kuna-cli/tests/stable_local_names.rs` |
| `retypeoutparam_x86_64` | 16 KB dynamic x86-64 ELF built from `retypeoutparam_x86_64.c` (`clang -O2`, Ubuntu clang 14.0.0), SHA-256 `482211f32b666a84c3e4ee291e5933de18f97d3bc70d68516938c870947cf73e`: `rd` and `rdn` keep a `char` and an `int` the code only passes to `read` by address | a `type` directive retyping such a local has no instance to carry the type to, so the local's stack Symbol takes it. `kuna-cli/tests/stable_local_names.rs` |
| `retypehalves_x86_64` | 16 KB dynamic x86-64 ELF built from `retypehalves_x86_64.c` (`gcc -O2`, gcc 11.4), SHA-256 `8598d8ad6ab4ef0bcf81ef4dfe622e0ab95fad1903e657b04d5dc797dc53d9bb`: `control` reads its variadic argument as an `int` for some commands and as a pointer for others | the argument's register save slot is read whole and by halves through the `va_list`, and is one variable with the parameter it arrived in, `unsigned long a2`; a `type` directive retyping it to `long` types the whole one, which the signature prints. `kuna-cli/tests/stable_local_names.rs` |
| `retypeptr_x86_64` | 16 KB dynamic x86-64 ELF built from `retypeptr_x86_64.c` (`gcc -O0`, gcc 11.4; `walk` carries `optimize("O2")`), SHA-256 `5a7bbfd3fc65b4a0d2b9db5cf9b80665e4eb993b932489579b7e002d49bbbb34`: `squeeze` copies a string through two `char *` cursors, `walk` steps a `long *` | a `type` directive retyping such a pointer to a structure pointer reaches type inference, which reshapes the code around it; the variable keeps its name and number (`walk`'s cursor is found by its lock where the keys miss it, `squeeze`'s stays declared where the loop could inline it). `kuna-cli/tests/stable_local_names.rs` |
| `retypestackptr_arm_le32`, `retypestackptr_ppc32` | 5 KB ARM32 little-endian and PowerPC32 big-endian shared objects built from `retypestackptr.c` with `arm-linux-gnueabi-gcc` 15.2 (`-DSAVED="r4"`, SHA-256 `907b5316bfa4a8d63d69d0ec3ca644804a108936f73457e38c143f0686fbccad`) and `powerpc-linux-gnu-gcc` 15.2 (`-DSAVED="r29"`, SHA-256 `ff3eccfea924dc879f943f0de5eeed227884f28f5113e4ec94e5c7d8ad2e6db3`), both `-O2 -shared -fPIC -nostdlib -fno-builtin -fno-stack-protector -Wl,--build-id=none -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code`: `probe` keeps `&frame[1]` of a 24-byte stack array in a callee-saved register (`int *v1; // r4` on ARM, `int *v2; // r29` on PowerPC) and passes it to four calls | a `type` directive retyping that register local to a pointer to a record; the local keeps its number and the stated type. `kuna-cli/tests/stable_local_names.rs` |
| `retypestackchoose_arm_le32` | 5 KB ARM32 little-endian shared object built from `retypestackchoose.c` with `arm-linux-gnueabihf-gcc` 12.2 (Debian 12.2.0-14), same flags as `retypestackptr`, SHA-256 `ba72d21cab8e759c4a1de2746e46468f65bfd6f89d4cb643f56075e522dbc209`: `choose` keeps `&frame[1]` or `&frame[6]` of a 48-byte stack array in `r4` (`char *v1; // r4`), and the first decompile lays out `char v3 [20]` and `char v4 [20]` at the two targets | a `type` directive retyping that local to a pointer to a bodiless struct keeps the frame variables its old `char *` laid out, so `name v3`/`name v4` still bind after it. `kuna-cli/tests/stable_local_names.rs` |
| `emptyarms_x86_64.o`, `emptyarms_a64.o` | x86-64 and AArch64 objects, 1400 and 1456 bytes, built from `emptyarms.c` by `x86_64-linux-musl-gcc -O0 -c` and `aarch64-linux-musl-gcc -O0 -c` (GCC 14.2.0), SHA-256 `f9885bffaec99705db026c74d1a242b0761177fa7ca2e3c1f8d7a7a6e51d5dcd` and `bcf04e923874453747eb9467c19e5e2a758665d91853dc723b4babd23904a56a`: `pick` has a branch whose two arms do the same, inside one arm of another branch. `tests/cli/branch-around-two-equal-arms.json` and `tests/cli/branch-around-two-equal-arms-a64.json` check it. |
| `noreturn_names_x86_64.so`, `noreturn_names_plt_x86_64.so` | shared x86-64 ELFs, 3.4 and 3.7 KB, built from `noreturn_names_x86_64.c` by the commands in it (Apple clang 21.0.0, LLD 22.1.2), SHA-256 `8928bd452a1ef2bdd4b34f0922997fc1227707b0042a9bf63eb75d9bdf89de92` and `3822ee9ae42f97f22124e79254bc5e648c3ca4a580406e3fd15ca811e5193d1b`: the program's own `panic`, `err` and `verr` return and its `errx` loops; the second file reaches them through its PLT. `tests/stages/kuna-noreturnnames.xml` checks which calls end their caller. |
| `pushpad_x86_64` | 16 KB dynamic x86-64 ELF built from `pushpad_x86_64.c` (`gcc -O2`, gcc 11.4; `show` carries `optimize("Os")`), SHA-256 `a1f0ebcad46bd504a4724a83082daadd5ce75fae5d48bcb1ae1f10d36640d0b5`: `show` pushes an `rdx` it never set to align the three stack arguments of `__snprintf_chk`, and `run` holds an end pointer it also compares in `rdx` at its call to `show` | `pushpadread`: the format string of `__snprintf_chk` says it takes three stack arguments, so the pad pushed above them is no read of `rdx` and `show(&p,cells)` keeps two arguments; `--option pushpadread off` restores the phantom third. Needs the Listing on for the format resolver. `tests/stages/kuna-pushpadread.xml` passes 1-2 |
| `pushpadfwd_x86_64` | 16 KB dynamic x86-64 ELF built from `pushpadfwd_x86_64.c` (`gcc -O2`), SHA-256 `eb3beef73f9b3b1106951f82bc27275c02e308ad81f64a95512b30d929e806d5`: `report` forwards its third argument as the sixth of `printf`'s variadic arguments, its seventh counting the format (pushed exactly as a pad is), and `forward` forwards its third as the ninth of a same-binary nine-parameter callee `nine` | `pushpadread` must NOT drop a real forwarded argument: both survive on the default -- the format count places `report`'s below `printf`'s stack arguments, and `nine`'s arity is unknown to the resolver so the push counts as a read. `tests/stages/kuna-pushpadread.xml` passes 3-4 |
| `elfmainnamed_x86_64`, `elfmainnamed_stripped_x86_64` | 16 KB dynamic x86-64 PIE built from `elfmainnamed_x86_64.c` (`gcc -O2`, gcc 11.4, SHA-256 `23dc9dea791cc6afe9073ef17a4954df7aaa01f743b7a8e04134d0a8f8e462b4`), and the same image after `strip` (SHA-256 `d3a098ab783f1ac2a36f1865755c451f079aacc3ff2fad4223c1e9e2543096e6`): `main` at `0x1080` reads `argc` and `argv[1]` and never `envp` | `elfmain` on an executable that names its own `main`, declared with the parameters its own analysis recovers: the unstripped build prints `int main(int argc,char **argv)` with `score(argv[1])`; `--option elfmain off` restores the body-driven `unsigned int main(int a0,struct_0 *a1)` with `score(a1->field_0x8)`. `tests/stages/kuna-elfmain-named.xml`, `tests/cli/elf-main-symbol-declared.json` |
| `label_table_tail_x86_64.so` | built from `label_table_tail.c` by the commands in it (clang 22.1.2, LLD 21.1.8), SHA-256 `9d9a73bb88033ed9d2aa6f79740a5adc4abc37276981f6c9acc019e9bce47fcd` | shared x86-64 ELF library, 2.1 KB: an interpreter whose mask is wider than its table of five labels, with the dynamic section right behind the table. The tags there are small numbers, which are addresses in a read-only segment. `tests/stages/kuna-labeltabletail.xml` checks that the table ends at its last label. |
| `guarded_row_x86_64` | built from `guarded_row_x86_64.s` by the commands in it (clang and LLD 21.1.8), SHA-256 `104267dfa8b4320962d19408894ebcf55b940cb917820efc0e073af95669f9af` | static x86-64 ELF, 1.1 KB: a switch over four values that checks its index, with one row in a writable, not executable segment. `tests/stages/kuna-labeltabletail.xml` checks that the row stays. |
| `elfmainvoid_x86_64` | 16 KB x86-64 PIE built from `elfmainvoid_x86_64.c` (`gcc -O2`, SHA-256 `199dd5a680bb545924d09056899a54f02bfa67d755722dc208f58ad9659864f1`): `main` at `0x1060` reads no argument and calls `tick()` | `elfmain` declares no parameter the analysis did not recover: the default names it `int main(void)` and the `tick()` call takes no argument (declaring argc/argv/envp would hand it a phantom one); `--option elfmain off` gives `unsigned long main(void)`. `tests/stages/kuna-elfmain-named.xml` passes 3-4 |
| `elfmainfwd_x86_64`, `elfmainargv_x86_64` | x86-64 PIEs built from `elfmainfwd_x86_64.c` (`gcc -O2`, SHA-256 `63c9faf42e88748cddf8f030d41d7cc861ffdb77450078fef86a4be15f1b708e`; with `-DARGV_ONLY`, SHA-256 `f127984f6b00eacb163316b71ec42b2a9e7c6733ec30135e1b14328e3020fff4`): the first `main` hands `argc` and `argv` unchanged to its first call `count`, the second reads only `argv`, after a call to `ping()` | `elfmain` leaves both exactly as the analysis finds them: `unsigned long main(unsigned long a0,unsigned long a1)` with `count(a0,a1)` (a 32-bit `argc` would leave half of that argument unassigned), and `void main(unsigned long a0,void *a1)` with `ping();` (declaring the unread slot `argc` would make it live). `tests/stages/kuna-elfmain-named.xml` passes 5-6 |
| `switch_first_slot_x86_64` | built from `switch_first_slot_x86_64.s` by the command in it (zig 0.16.0, with clang and LLD 21.1.8), SHA-256 `8923cf5a21e5aa720a85282a15cf0def7b7a73b8f8c1b299473a323c06c687ed` | linked static x86-64 executable, 960 bytes: `state` enters a loop around a switch with a constant index, and its four-entry table of offsets is in `.rodata`. `tests/stages/kuna-switchfirstslot.xml` checks that the whole table is recovered. |
| `partial_table_x86_64.so` | built from `partial_table_x86_64.c` by the command in it (clang 22.1.2, LLD 21.1.8), SHA-256 `8ab466ec2064a3a11d924a03ed3b3d9dd6fd38c0620b8e5606284b5252671516` | shared x86-64 ELF, 3.8 KB: jumps through tables of functions whose index the code bounds, with an entry that a relocation of `free` fills, one that `set_writable` fills and a null between two functions, and three tables that end at or inside their bound. `tests/stages/kuna-parttable.xml` checks which jumps stay unresolved. |
| `partial_table_x86_64.o` | the same source built by `clang-14 --target=x86_64-linux-gnu -O2 -fPIC -fcf-protection=none -fno-asynchronous-unwind-tables -fno-ident -c` (clang 14.0.0), SHA-256 `d01f4b6508047675b983177a4bd9e4a0699dc74b8d000af13cc8531786c3c75c` | relocatable x86-64 ELF, 2.9 KB: its constant tables are in `.data.rel.ro`, which is a writable section. `tests/stages/kuna-parttable-labels.xml` checks that `by_tail` stays a switch. |
| `switch_self_loop_gcc_x86_64.o`, `switch_self_loop_clang_x86_64.o` | relocatable x86-64 objects built from `switch_self_loop_x86_64.c` (`gcc -O2 -fno-pie -fcf-protection=none -c`, Ubuntu GCC 15.2.0, SHA-256 `c337cf15258979362b8f0447ed1b3799d9d6bb57a1c2b08fe4671703376d8f95`; `clang -O2 -fno-pie -fcf-protection=none -c`, Ubuntu clang 21.1.8, SHA-256 `186cdc4c72008e138d05dc044cb6ec7bbaa4af00b82621622b627815b5976697`): `self_loop` and `self_loop_exit` dispatch on `next_selector(x)` through one jump table at the loop head, every case but the default loops back to that dispatch, and two cases of `self_loop_exit` leave to a shared tail; `mixed_loop` and `direct_mixed` add a case that restarts an enclosing loop, and `direct_mixed`/`direct_loop` dispatch on a masked selector, so Clang's empty case jumps straight back to the dispatch block; `nested_switch` runs such a dispatch loop as case 0 of another switch | a switch that is its own loop header keeps its loop in the region structurer (`p8_structure/region_structurer.rs`, `try_switch_cases`), including beside a case that continues an enclosing loop and as a case of another switch. `kuna-cli/tests/switch_self_loop_cli.rs` links each object with a driver and compares it with the emitted C at -O0/-O2; `tests/stages/kuna-switchselfloop.xml` pins the loop |
| `pushedjump_gaps_pe_i386.exe` | 2 KB i386 PE built from `pushedjump_gaps_pe_i386.s` by the commands in it (clang 14.0.0, LLD 20.1.8), SHA-256 `26f38dcd75ddec35f5faacc40c2d386cfa6b3569de3096b05547d0c55b3382c0`: `finally` blocks in called functions and in two that nothing calls, one of which opens like no other, and in one that has two, a pushed address replaced through the frame register, and one a jump to another function returns to. Used by `tests/stages/kuna-pushedjump-gaps.xml`. |
| `pushedjump_pe_i386.exe` | 10 KB i386 PE built from `pushedjump_pe_i386.s` by the commands in it (clang 22.1.2, LLD 21.1.8), SHA-256 `fd8e78bd406d1d5d014a17eda959087c9a9c3ce38d856b3b4c49d4b65fe9c041`: functions that leave a Delphi `finally` block by jumping to an address they pushed, in each way the compiler writes it, in a switch case and behind 8,300 `nop`s, beside a pushed callback and a `push; ret` to another function. Used by `tests/stages/kuna-pushedjump.xml`. |
| `aliasoverlap_x86_64` | 16 KB dynamic x86-64 ELF built from `aliasoverlap_x86_64.c` (`gcc -O2`, SHA-256 `e24bcd948b6b9f460d7e262090e2b86ac7dc87d113e62bad0897b2cd852585e4`; `clang -O2` emits the same six instruction pairs); each function reads memory, then stores near the read: `inside` a byte into the 4-byte read at `p+7`, `below` 4 bytes at `p+5`, `indexed` one `unsigned` element into an 8-byte read, while `after`, `before` and `next` store on an adjacent byte or element | a load is not printed after a store that overwrites any of its bytes: the first three keep `v1 = <load>;` ahead of the store, the last three keep the load folded into the `return`. `kuna-cli/tests/decompile_all_cli.rs` `a_load_is_not_printed_after_a_store_into_its_bytes` compiles the six printed functions and checks each against its source |
| `elemindex_x86_64` | 14 KB stripped dynamic x86-64 ELF built from `elemindex_x86_64.c` (`gcc -O2 -fomit-frame-pointer -fno-stack-protector -s`, gcc 11.4.0, SHA-256 `d0ff52ec9172769251e0fc622e079c104395665f2938c75caa8686e31fc129c3`); GH-1063's source rebuilt for ELF: four functions index a `uint64_t` array at elements 4 and 0x1a through a `void *`, a `uint64_t *`, a variable index and a global pointer table | the 8-byte element cast `((long *)a0)[4]` under every mode and every `auto` size: `--mode fast` and an `auto` run padded to the `reliable` and `fast` tiers carry `ctypes`, so no `int8`/`uint8` reaches the C, while an explicit `--mode reliable` keeps the catalog spelling. `kuna-cli/tests/ctypes_per_arch.rs` |
| `splitload_x86_64` | 20 KB dynamic x86-64 ELF with DWARF built from `splitload_x86_64.c` (`gcc -O2 -g`, SHA-256 `beacc2e0ee55e2fd0ffdf52d1c513aba04756bcb140b263ae8e9d54ad1b24c6a`; `clang -O2 -g` emits the same pairs); each function reads the four `char` fields at `s+7` of a `struct S *` as one `unsigned`: `intospan` then stores a byte into `s->c9`, `otherptr` stores into `t->c9`, `acrosscall` calls `sink(s)`, which bumps `s->c8`, and `plain` returns the read directly | a read whose COPY lies past a store or a call is not split into per-field reads at that COPY: the first three print `v1 = *(unsigned int *)&s->c7;` ahead of the store or call, and `plain` still splits (`v1._0_1_ = s->c7;`). `kuna-cli/tests/decompile_all_cli.rs` `a_split_load_is_not_moved_past_a_store_or_a_call` compiles the four printed functions (partial writes rewritten as byte stores) and checks each against its source, with `otherptr` called as `otherptr(s, s)` |
| `piecehi_gcc_O0_x86_64`, `piecehi_clang_O0_x86_64`, `piecehi_gcc_O2_x86_64`, `piecehi_clang_O2_x86_64` | 16 KB dynamic x86-64 ELFs built from `piecehi_x86_64.c` (`gcc -O0`, SHA-256 `322633b91c74e89336c876c0bc15a4d4d615bced66bc9942cccd5b7f4425e7b1`; `clang -O0`, `ec55215e4eeca21e96c96aa0030a500b7c5a5203cb0a891b7423ae5e36b1878c`; `gcc -O2`, `72ac0e6e68bdb74481869f544b90c83ae054ae6887fbb9d9c763ec4568c9b6c1`; `clang -O2`, `2b7f48b673c6e08c945652d3e44f216f8609fea8aec11c90f90cd4422c68b4c9`); eight functions that each return a 64-bit value built from two 32-bit halves (`((u64)hi << 32) | lo`) in RAX: from two arguments, from the third or sixth argument, from a sum in either half, and after the low half's address is passed to `waitpid` | The return keeps all eight bytes and every argument that feeds it: the return-pair repair used to read an argument register in the returned value as the caller's leftover, so `join_lo_hi` printed `unsigned int join_lo_hi(unsigned int a0) { return a0; }` at -O0 and `join_hi_sum` printed `return a0 + 1;` at -O2. `kuna-cli/tests/decompile_all_cli.rs` `a_value_built_in_one_return_register_round_trips_through_the_printed_c` compiles the printed functions with gcc and clang and checks they print what the fixture prints |
| `protoorder_x86_64` | 9 KB static x86-64 ELF assembled from `protoorder_x86_64.s` (`as && ld`): `callee` reads its first argument as bytes and its second as a number and `caller` passes both without typing either; `thunk` under-recovers (one parameter, five passed), `overrec` over-recovers, `vfmt` is a variadic whose register-save prologue reads every argument register | `protoorder` (`p4_calls/kuna_protoorder.rs`): off, `caller`'s parameter is `unsigned long`; by default it takes `callee`'s recovered `unsigned char *` and `_start` passes `(unsigned char *)0x402000`; no call gains or loses an argument (`thunk(a0,1,2,3,4)` keeps all five); `lock` declines `vfmt`'s saturated list. `tests/cli/protoorder-*.json`, `kuna-cli/tests/decompile_all_cli.rs` |
| `protoorder_cycles_x86_64` | 9 KB static x86-64 ELF assembled from `protoorder_cycles_x86_64.s` (`as && ld`, symbols kept, SHA-256 `6a45512de067c0fb7e56097c5cd3c0dbd7c605e113c4ff3a4d23b5d5767570ff`): `strwalk` calls itself and reads its argument one byte at a time, `even`/`odd` call each other and do the same, and `wrap`/`wrap2` spill their argument and hand it on (the -O0 shape of every caller of gnulib's self-recursive `quotearg_buffer_restyled`); `rtarget` calls itself after writing rdx, `rkeep` forwards rdx untouched into its own recursion, and `rcaller`/`kcaller` pass each an rdx nobody set (a clobber on one path, an `idivl` remainder on the other) | `protoorder cycles` (`kuna-cli/src/decompile_all.rs` `plan_from_components`): under `types` a function in a call-graph cycle states nothing, so `wrap(unsigned long a0)`, `wrap2(unsigned long a0)` and `rtarget(a0,5,v3)`; under `cycles` `wrap(char *a0)`, `wrap2(char *a0)`, and `argclobber` drops the clobbered argument (`rtarget(a0,5)`) because the recursive callee's stated list and body say rdx is free, while `rkeep(a0,5,v3)` keeps it in both. `tests/cli/protoorder-cycles-*.json`, `kuna-cli/tests/decompile_all_cli.rs` |
| `delphi_register_pe_i386.exe` | 3 KB i386 PE built from the clean-room `delphi_register_pe_i386.s` by the commands in it, SHA-256 `d6cb93f99b27ca55c45a9f5bd3a1ac78f0fe078a47e7ea57b2ac625f5af096e6`: the class table of `TObject` and an `.itext` section, as Delphi 2009 and later write them, and functions in Delphi's `register` convention. Used by `tests/stages/kuna-delphiregister.xml` and the tests of `loader/kuna_delphiprogram.rs`. |
| `protoorder_cyclestruct_x86_64` | 16 KB dynamic x86-64 PIE built from `protoorder_cyclestruct_x86_64.c` (`gcc -O2 -fno-inline`, symbols kept, no DWARF, SHA-256 `7b7ce35c2c064285d759484bb98af47a0b49b0d5590229564c0d844054f20ba0`): `walk` calls itself on each child and reads fields 0x0 and 0x20 through its argument, and `look`, decompiled after it, reads 0x8 as well, so its larger layout supersedes the structure `walk` minted and the `structsynth` convergence sweep decompiles `walk` again | `protoorder cycles` (`kuna-cli/src/decompile_all.rs` `converge_callee_first`, `p4_calls/kuna_protoorder.rs` `forget_statements_naming`/`seed_protoorder_types`): the redo must not read `walk`'s own first-pass statement, which typed its recursive argument as the superseded `struct_0 *` while its parameter took the survivor; `walk` and `look` name the same one structure under `types` and `cycles`. `kuna-cli/tests/decompile_all_cli.rs` `a_redone_recursive_function_reads_no_statement_of_its_own` |
| `protoorder_stackarray_x86_64` | 14 KB dynamic x86-64 ELF built from `protoorder_stackarray_x86_64.c` (`gcc -O0`, stripped): a `char buf[256]` whose address reaches callees that read it as `int *` and `short *` | a pointer vote is refused at a frame address, so `buf` stays one slot (an earlier vote split it into `char [20]` + `unsigned int [61]`). `tests/cli/protoorder-types-keeps-a-stack-array-whole.json` |
| `protoorder_stackstruct_x86_64` | 14 KB dynamic x86-64 ELF built from `protoorder_stackstruct_x86_64.c` (`gcc -O0`, stripped): coreutils tail's `tail_bytes` shape, a byte count its callee types `void *` because it compares it with the address of `.init` | the vote is refused on an integer-used value, so `struct stat` stays whole and no `st_blksize` local is read unwritten. `tests/cli/protoorder-types-keeps-a-stack-struct-whole.json` |
| `protoorder_codeptr_thumb_le32` | 448-byte stripped Thumb ELF assembled byte by byte by `protoorder_codeptr_thumb_le32.py`: `caller` hands `peek`, which reads bytes through its argument, the Thumb address `target\|1` | a pointer vote is refused on a constant inside a function's code, so the call prints `sub_8120(0x8131)`, never `&sub_8130[1]`. `tests/cli/protoorder-types-refuses-a-pointer-into-code.json` |
| `protoorder_floatgpr_mipsel` | 8 KB dynamic MIPS32 o32 little-endian ELF built from `protoorder_floatgpr_mipsel.c` (`mipsel-linux-gnu-gcc -O2 -fno-inline -fno-ipa-ra`, symbols kept, no DWARF): `h(int, float)` takes its float in a general register, and each `g*` passes a word's bits to it while also adding, comparing, truncating, taking bytes out of or storing the same word as an integer | a float vote is refused on a value any integer op computes with, truncates or extracts bytes from, or that is stored, so `v1 + 3`, `v1 < 0x3fc00000`, `v1 == 0x3fc00001`, `(short)((unsigned int)v1 >> 0x10)` and `a2[1] = v1` stay integer (the vote printed `(int)v1 + 3`, `v1 == 1.5000001`, the shift on a `float v1` and `a2[1] = (int)v1`). `tests/cli/protoorder-types-keeps-a-float-in-a-gpr-an-integer.json`, `tests/cli/protoorder-types-keeps-extracted-float-bits-an-integer.json`, `tests/cli/protoorder-off-float-in-a-gpr.json`, `kuna-cli/tests/decompile_all_cli.rs` (compiles the printed callers and compares them with the source) |
| `protoorder_floatreg_armhf.o` | 1 KB ARM hard-float **`.o`** (ET_REL, not linked) built from `protoorder_floatreg_armhf.c` (`clang --target=armv7a-linux-gnueabihf -mfloat-abi=hard -mfpu=vfpv3 -O2 -fno-inline -c`): `pick` passes 1500.0, 1000.0 or `gf`'s result to `h1(float)` in `s0` | a float vote on a value another call produces is refused only outside a float-class register, so the constants print as `1500.0` and `1000.0` rather than their bits (`0x447a0000`). `tests/cli/protoorder-types-keeps-a-float-in-a-float-register.json` |
| `armfloatreturn_armhf.o` | 2.0 KB ARM hard-float **`.o`** (ET_REL, not linked) built from `armfloatreturn_armhf.c` (`clang --target=armv7a-linux-gnueabihf -marm -mfloat-abi=hard -mfpu=vfpv3-d16 -O2 -fno-optimize-sibling-calls -c`, clang 14; SHA-256 `308e5ef3e81f14dae99d0c217cadddc9626802f2ab55d0a4fb31dcc5bad57c25`); `.ARM.attributes` says `Tag_ABI_VFP_args=1` | `armfloatreturn`: `fixed` returns 1.5 in `d0`, `scale` takes and returns a double, `narrow` converts a double to a float in `s0`, `keep` returns an integer in `r0` while writing `d0`, `twocalls`/`twocallsf` pass their parameter to a first call and a computed value in the same register to a second, `bump` returns an int in `r0` while `half`'s double is still in `d0`, `second` leaves `d0` unused below the double it returns, `w2` reads two floats as the halves of `d0`, and `a3`/`a7`/`a6` return `half`'s result on one path and a computed double on the other. `tests/stages/kuna-arm-float-return.xml` is the two-pass stage test; `kuna-cli/tests/arm_float_returns.rs` pins the callee-first (`decompile-all`) cases |
| `armfloat_preset_hard.o`, `armfloat_preset_soft.o`, `armfloat_preset_m4f.o` | 2.0, 2.3 and 1.0 KB ARM **`.o`** files (ET_REL, not linked) built from `armfloat_preset.c` (`clang --target=armv7a-linux-gnueabihf -mfloat-abi=hard -mfpu=vfpv3-d16 -O2 -c` and `clang --target=armv7a-linux-gnueabi -mfloat-abi=soft -O2 -c`) and `armfloat_preset_m4f.c` (`clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard -O2 -c`), clang 14; SHA-256 `e8780a2804700d8afa9dc406660ab1c676a40ac34f2bc1b9db1aebf46ea6b76e`, `77343661ba09bd0f01ba4879fb2d5f3c6d0c5a77b602c845ec65cc55fc4eae51` and `6d61a14a7898351faadf4840bfef6af8b22d1d7a4fef49d37a21be360422ac79`; the hard-float objects say `Tag_ABI_VFP_args=1`, the soft-float one carries no VFP attribute | `armfloatreturn` and `armfloatargs` as members of the `aggressive` preset: `scale(double)`, `mix(int, double, float)` and `backfill(float, double, float)` take and return their doubles whole under the preset and lose them with both options off; `copysign_bits` builds its float from its inputs' bits and keeps float parameters; `payload` returns a NaN with a payload, which keeps its bits; `wrap` is a tail call to `inner` that forwards its two floats and returns `inner`'s float to `use_wrap`; `scale_err` narrows a double on one exit and returns `oflow`'s float through a tail call on the other; `from_bits` hands back an integer in `s0`, and `from_bits_o0` (`optnone`) does so through an unoptimized stack spill; `save_vfp` stores the whole VFP bank; `set8f` stores its eight float arguments with one `vstmia r0,{s0-s7}`; `getpar` (hard-float only, written in assembly after gcc 11 -O2's code for libmpg123's `mpg123_getpar`) is an int getter that loads a double into `d0` on one path; the M4F `fixit` is a base-standard function that computes through `__aeabi_dcmplt` and `__aeabi_d2lz`. On the soft-float object neither option fires. `tests/stages/kuna-armfloat-preset.xml`, `kuna-cli/tests/arm_float_returns.rs` |
| `armfloat_preset_m7.o` | 1.0 KB ARM **`.o`** (ET_REL) built from `armfloat_preset_m7.c` with `arm-none-eabi-gcc -mcpu=cortex-m7 -mthumb -mfpu=fpv5-d16 -mfloat-abi=hard -O2 -c` (gcc 10.3); SHA-256 `9b99e3eacd60f0c80a7d1753c81566b6c0e60c75369d08bf7a889f4ffc37af83`; `Tag_ABI_VFP_args=1` | gcc shapes for the `aggressive` preset's `armfloatreturn`/`armfloatargs` (after a leading `first`): `neg_trunc` widens its float into `d0` to subtract it and returns the converted difference in `r0`; `to_ticks` hands a double it computed in `d7` to `__aeabi_d2lz` in `r0:r1`, a helper that keeps the base standard even when declared with a `double` parameter. `tests/stages/kuna-armfloat-preset.xml` |
| `armfloatargs_m4f.o` | 1.2 KB Cortex-M4F hard-float **`.o`** (ET_REL, not linked) built from `armfloatargs_m4f.c` (`clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfloat-abi=hard -mfpu=fpv4-sp-d16 -O0 -c`, clang 14; SHA-256 `5261e2a04769327643b521b42c46a0627e9b6c2618182f4cc238ad7b51b56638`) | `armfloatargs` on a single-precision FPU: `scale(int *, double, int)` receives its double in `d0` and hands it to `__aeabi_dmul` as two integer words, and `use` calls it. The option must leave this shape as `armfloatreturn` alone prints it rather than turn the words into integer-typed parameters no caller passes; `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_calls_{arm-O0,arm-O2,thumb-O0,thumb-O2,thumb-Os}.o` | 1.6-2.1 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_calls.c` (`clang --target=armv7a-linux-gnueabihf` or `--target=thumbv7a-linux-gnueabihf -mthumb`, `-mfloat-abi=hard -mfpu=vfpv3-d16 -fno-inline -c` at the level in the name, clang 14; SHA-256 `261e3bcf…` arm-O0, `ea7652ac…` arm-O2, `82b38ac9…` thumb-O0, `abd2f2dc…` thumb-O2, `f6f4a402…` thumb-Os) | `armfloatargs` call contracts: `x3(float, float, float, double)` passes its double to `k7` in another register, `v2` is a non-leaf callee whose `s3` is the back-fill slot, `fn5(float, float, double)` ignores its second float (spilled at -O0, so a parameter there), and `yd(float, double, double)` ignores its first double. Each call prints exactly its callee's parameters and the printed C, compiled on the host, computes the source's `top`. `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_words_{arm-O2,thumb-O2,thumb-Os}.o` | 1.3 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_words.c` (same flags as `armfloatargs_calls_*`, clang 14; SHA-256 `5c562990…` arm-O2, `73ab1aed…` thumb-O2, `9c31aaae…` thumb-Os) | `armfloatargs` with a stated double the call holds as two words: `w8` and `w10` return a float and reuse the double they hand `wl(double, float)` in d0, so heritage reads d0 as two s-register words. Each call must pass one double and the float (before: `wl(SUB84(a0,0),SUB84(a0,4),0x40600000)`), and the printed C, compiled on the host, computes the source's `top`. `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_hole_{arm-O2,thumb-O2,thumb-Os}.o` | 1.2 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_hole.c` (same flags, clang 14; SHA-256 `c1acb6e8…` arm-O2, `f8754546…` thumb-O2, `9a9fd4a3…` thumb-Os) | `armfloatargs` at a direct caller: `hole6(double, double, double, float, double, double)` leaves s7 as its back-fill slot and `top` writes s7 only after the call, for `fill6`. The call must pass exactly six arguments and `top` keep its one `int` parameter (before: a seventh argument read from an unwritten s7 and eight phantom parameters on `top`). `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_ignored_{arm-O1,arm-O2,thumb-O2,thumb-Os}.o` | 1.9-2.0 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_ignored.c` (same flags as `armfloatargs_calls_*`, clang 14; SHA-256 `d2b9b3c1…` arm-O1, `c790fe45…` arm-O2, `bc917c53…` thumb-O2, `19b5463c…` thumb-Os) | `armfloatargs` with callees that never read a stated input: `w3`, `u1`, `u2` and `u3` take floats, which stay in s0 (and s1) at a call to a callee that ignores its leading double, so d0 there is the wrapper's float plus an s1 it never writes, held as two words (`w3`) or as one d0 read (`u1`, `u2`, `u3`); `top` calls `k3(float, float, float)`, which ignores its second float, with `q2`'s float result still in s0 and the s1 above it; and `wk` calls `kd(double, float)`, which ignores its double, after a call, holding nothing of its own for s1. Each ignored argument must be zero, each wrapper keep its float parameters and each float result stay a float (before: `float w3(double a0)` calling `i4(a0,v1,v1,5.25)`, `top` passing `CONCAT44` of an unset register, and `k3(v6,(int)((unsigned long long)v5 >> 0x20),v6 + 7.0)` with `q2`'s result printed as `unsigned long long`, and `wk`'s `gk` result the same way), and the printed C, compiled on the host, computes the source's `top`. `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_passthrough_{arm-O2,thumb-O2,thumb-Os}.o` | 1.6-1.7 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_passthrough.c` (same flags as `armfloatargs_calls_*`, clang 14; SHA-256 `35a7235a…` arm-O2, `15a1591b…` thumb-O2, `0a0d030e…` thumb-Os) | `armfloatargs` with callees that hand their first parameter back on some path: `clampf` and `clampd` return early through `bxlt lr` before writing s0/d0, and `pickf` writes s0 only under a condition (`vmovgt.f32 s0,s1`). Each wrapper passes an earlier call's result there, which must reach the call rather than a zero, and the printed C, compiled on the host, computes the source's `top`. `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_stored_{arm,thumb}.o`, `armfloatargs_merged_store.o` | 1.6 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_stored.c` (`arm-linux-gnueabihf-gcc -O2 -marm` or `-mthumb`, `-mfpu=vfpv3-d16 -c`, Ubuntu GCC 15.2.0; SHA-256 `c107232c…` arm, `978676ee…` thumb) and 0.8 KB authored `armfloatargs_merged_store.s` (`arm-linux-gnueabihf-as`, GNU as 2.46; SHA-256 `54a95ae1…`); `Tag_ABI_VFP_args=1` | double parameters a function only stores: `put_g` is `vstr d0,[r3]; bx lr`, which becomes a copy of `d0` into `g` that nothing reads again, `put_gv` stores to a second global, `put_two` stores `d0` and `d1`, `put_ref` stores `d0` to a stack slot whose address it passes to `use_ref`, `sel` and `zero_if` store a double a select or an if merges first, `put_gf` is the float control, and `call_put` passes `put_g` the double it computes. Each must keep its doubles rather than read an uninitialized `d0`. `scaled`, glibc's `printf_size` shape, writes `d5` only in a loop and stores it only where the loop ran, and must take no double parameter; `put_mmio` writes `d0` to `0x50000000`, which the stage test marks volatile. `tests/stages/kuna-arm-stored-double.xml`, `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_opaque_{arm,thumb}.o`, `armfloatargs_opaque.so`, `armfloatargs_opaque_split.o` | 2.2-2.4 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) and a 6.3 KB linked ARM shared object (ET_DYN, imports through PLT stubs) built from `armfloatargs_opaque.c` (`arm-linux-gnueabihf-gcc -O2 -marm` or `-mthumb`, `-mfpu=vfpv3-d16 -c`; the `.so` with `-fPIC -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000` and `armfloatargs_opaque_split.s` linked in; Ubuntu GCC 15.2.0), and a 0.9 KB authored `.o` from `armfloatargs_opaque_split.s` (`arm-linux-gnueabihf-as`, GNU as 2.46); SHA-256 `345a42d5…` arm, `181a6772…` thumb, `abeb7d7f…` so, `148939bc…` split; `Tag_ABI_VFP_args=1` | `armfloatargs` at calls to callees nothing describes (undefined symbols, PLT imports, a function pointer): `scale_d`, `load_d`, `conv_d`, `two_d`, `mixed_id`, `indirect_d`, `moved_d` and `mixed_fd` write the `d` registers they pass for the call and must pass them, `mixed_fd` without its `s1` back-fill slot; `chain_d` hands on an earlier call's result, `forward_d` its own entry `d0`, and `after_store` stores its double before a call that takes none, and none may pass a double; `ign` never reads `d0`, so `call_ign` passes it nothing. In the authored object `pieced_f` (glibc's `acospif` shape) computes a float into `s0` for `invalidf` while it writes `d0` whole elsewhere, and `guard_d` and `guard_spin` (glibc's `drand48` shape) call `__stack_chk_fail` and `spin`, which never return, with the double they return still in `d0`; each must keep its prototype. `tests/stages/kuna-arm-opaque-double.xml` |
| `armfloatargs_opaque_o0_{arm,thumb}.o`, `armfloatargs_opaque_noreturn.o` | 1.3-1.4 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_opaque_o0.c` (`arm-linux-gnueabihf-gcc -O0 -fno-pie -mword-relocations -marm` or `-mthumb`, `-mfpu=vfpv3-d16 -c`; Debian GCC 12.2.0-14), and a 0.9 KB authored `.o` from `armfloatargs_opaque_noreturn.s` (`arm-linux-gnueabihf-as`, GNU as 2.40); SHA-256 `9a1f36a2…` arm, `fa4f1d2f…` thumb, `ca30667a…` noreturn; `Tag_ABI_VFP_args=1` | `armfloatargs` at opaque calls, two shapes that must not invent arguments: at -O0, `o0_fd`, `o0_fp` and `o0_fdd` compute a float and doubles in scratch registers that still hold values at the call, which must leave `s1` the back-fill slot, so no call passes `s1` and no function gains a float parameter for it; in the authored object `guard_shared` and `tail_shared` (glibc strtod's `round_and_return` shape) share one call to `__stack_chk_fail` between a path that leaves the entry `d0` and one that leaves the result they return, and that call, which does not return, must take no double. `tests/stages/kuna-arm-opaque-double.xml` |
| `armfloatargs_variadic_{arm,thumb}.o` | 1.6 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_variadic.c` (`arm-linux-gnueabihf-gcc -O2 -marm` or `-mthumb`, `-mfpu=vfpv3-d16 -c`, Ubuntu GCC 15.2.0; SHA-256 `514f2039…` arm, `aed27903…` thumb); `Tag_ABI_VFP_args=1` | doubles handed on whole in a core register pair: `show2` moves its `d0` to `r2:r3` for a variadic `consume` with `vmov r2,r3,d0`, `caller` forwards to it, `show_d1` moves `d1`, `show3` moves `d0` beside a `d1` it stores for the call, `pun` hands `d0`'s bits to a 64-bit integer in `r0:r1`; controls `two_f` (two floats moved one by one) and `show_f` (a double the function computes); `tests/stages/kuna-arm-variadic-double.xml`, `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_stackvararg_{arm,thumb}.o` | 1.8 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_stackvararg.c` (`arm-linux-gnueabihf-gcc -O2 -marm` or `-mthumb`, `-mfpu=vfpv3-d16 -c`, Ubuntu GCC 15.2.0, which fortifies `printf` to `__printf_chk`; SHA-256 `c1eced6c…` arm, `d94d9632…` thumb); `Tag_ABI_VFP_args=1` | a double handed to a printf-style callee on the stack: `show_s` stores its `d0` to `[sp]` with `vstr d0,[sp]` for a `%lf`, because `__printf_chk`'s flag and format take `r0` and `r1` and `m` and `n` take `r2` and `r3`; `call_s` computes the double it passes; `caller_s` forwards all three but passes none, as on main, and is not asserted; controls `show_ll` (a `long long` the core registers store to the same slot, still printed as two words as on main), `show_bits` (a double's bits printed with `%llx` from the same `vstr d0,[sp]`) `show_two` (two floats printed as one `%llx`) and `show_mut` (a format in writable data, rewritten to `%llx` before the call); `tests/stages/kuna-arm-stack-vararg-double.xml`, `kuna-cli/tests/arm_float_arguments.rs` |
| `armfloatargs_early_{arm-O2,thumb-O2,thumb-O1}.o` | 1.5-1.7 KB ARM and Thumb hard-float **`.o`** files (ET_REL, not linked) built from `armfloatargs_early.c` (same flags as `armfloatargs_calls_*`, clang 14; SHA-256 `98e7f3b6…` arm-O2, `37f828b2…` thumb-O2, `bd0c24e5…` thumb-O1) | `armfloatargs` with leaf callees that return early through `bxgt lr` (`it gt; bxgt lr` in Thumb): `C2(float, float, float, float, int)` never reads its second float, which `W2` leaves holding what `GF2` left in s1 beside its float result, so that argument is zero and `GF2` still returns a float (before: `C2(5.5,(int)((unsigned long long)v1 >> 0x20),(int)v1,...)`); `C9(float, float, float, int)` reads its second float only past the early return, so `W9` keeps passing its own; `C3(float, double, double, float, int)` writes d0 with `vmov.f64 d0,d2` before a conditional `vmoveq.f64 d0,d1`, so it never reads its first double and `W3` passes zero there rather than `GF3`'s float result widened to 64-bit integer bits (before: `C3(v1,0.0,(double)(float)v1,a0)`). The printed C, compiled on the host, computes the source's `top`. `kuna-cli/tests/arm_float_arguments.rs` |
| `protoorder_floatstore_x86_64` | 16 KB dynamic x86-64 PIE built from `protoorder_floatstore_x86_64.c` (`gcc -O2 -fno-inline`, symbols kept, no DWARF): `fill` loads `fp[3]`, passes it to `h(int, float)` in `xmm0` and stores it into `s->f` beside the int `s->i` | a float vote is refused on a value that is stored, so the store through the `int *` kuna gives `s` stays `v1[1] = v3` (the vote printed `v1[1] = (int)v3`, a value conversion). `tests/cli/protoorder-types-keeps-a-stored-float-bitwise.json` |
| `passthrough_bodyreads_x86_64` | 16 KB dynamic non-PIE x86-64 built from `passthrough_bodyreads_x86_64.c` (`gcc -O2 -fno-inline -fno-pie -no-pie -fcf-protection=none`, symbols kept, no DWARF, SHA-256 `cbdf9b956d51d98891ae9768726175835b49be205e194bb9d4723a3ee00095b7`) | `passthrough` and `calleereadarg` on a callee's body reads: `mix` calls itself with `key` untouched in edx, `validfd` reads `fd` only to pass it to `fcntl`'s declared parameter, `check` forwards edi to it untouched and `pick` loads the value into edi and also compares it. `tests/cli/passthrough-keeps-an-argument-the-callee-body-takes.json` and its option-off arm; `tests/stages/kuna-bodyreads.xml` is `mix` alone |
| `floatret_x86_64` | 14 KB dynamic x86-64 PIE built from `floatret_x86_64.c` (`clang -O0 ... -lm`, stripped, SHA-256 `ea646664f2ef20a5a654ee8d68e2d9f739f05e6c9b615cd21c13fc08d3d49a22`): `getf`/`getd` return a global in `xmm0`, `qnan` returns `nanf("")` through the PLT, `wrapd` and `wrapi` hand back their callee's result (`call; ret`), `pick` returns `x < 0 ? qnan() : x * 2` | a value returned or received in a float-class register is a float of that width (`kuna_floatreg`), an import stub's jump hands back the stub's float unconverted, a global returned there stays an integer (another function may read it as one), and a function a caller reads a result from is decompiled again to return it (`kuna_voidret`). Before, `qnan`/`wrapd`/`wrapi` were `void` beside `v1 = (float)sub_1150()`. `kuna-cli/tests/decompile_all_cli.rs` `a_float_register_return_and_a_read_void_result_round_trip` compiles the printed functions, the stub included, against the fixture's own data with gcc and clang and compares the bits they return with the fixture's |
| `floatret_cm4.o` | 2 KB Cortex-M4F Thumb **`.o`** built from `floatret_cm4.c` (`clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfloat-abi=hard -O2 -c`, SHA-256 `79336407e43b016799478c45d8ead97245d3cca106fb0d9b28c01ef80a833f07`): `qnanf_` loads 0x7fc00000 into `s0`, `logish` tail-calls it on its error path (crazyflie's `logf` shape), `qp`/`sn`/`nn` return NaNs with a payload, signalling and negative, `third` loads a `double` into `d0`, and `put`/`put2` store `core`'s float through an untyped pointer | the NaN in `s0` is a float and prints `NAN`, so `logish` returns `qnanf_()` rather than `(float)qnanf_()` of an `unsigned int`, which evaluated to 2143289344.0; a NaN `NAN` cannot spell keeps its bits, the low half of `d0` is not a float, and `core`'s float is stored as a float, not converted into an `unsigned int`. `a_nan_returned_in_s0_round_trips` compiles the printed functions on the host; `tests/cli/float-register-return-is-a-float.json` is the probe and `tests/stages/kuna-floatret.xml` the stage test |
| `floatret_wrap_gcc_O0`, `floatret_wrap_clang_O0`, `floatret_wrap_gcc_O2` | 16 KB dynamic x86-64 PIEs built from `floatret_wrap.c` (`gcc -O0`, `clang -O0`, `gcc -O2`; not stripped; SHA-256 `a1a7c04c6510f3a413911d1db3ac9f08d48eb0a5d21853590060017c06f7bec6`, `ce62dc681ef3ae403fe096887a165b2c92e7bda75497e482dac92097f8f2a8f4`, `51c4764b5d0e5a4a153f17023c7aa2d180fa337a93147899889336f3c3f455e0`): `set_tz` and `restore_cwd` return one of two calls' `int` results, `gi_as_f`/`set_gi_bits` move a float's bits through the `int` global `gi`, and `wrapneg`/`wrapabs`/`wrapnegd`/`twice` hand back a callee that computes on the bits (`xorps`, `andps`) | a wrapper returns no wider than every path sets (`eax`, not the `rax` its calls leave half unset), a global is not typed a float, and a callee's integer result is returned as it is rather than converted by value. `a_wrapper_returns_its_callees_result_round_trip` compiles the printed functions with gcc and clang and compares the bits they return with the fixture's |
| `floatret_stale_gcc_O0` | 16 KB dynamic x86-64 PIE built from `floatret_stale.c` (`gcc -O0`, not stripped, SHA-256 `242c8cf68221b043ea19e480716e7cb4628e37297a379d7169bb0667fbed1a8b`): `find` and `slot` hand back what `lookup` and `slot_of` return (`call; ret`), and `set_e`, `get_c`, `put` and `take` reach a field through that result | a caller decompiled before its wrapper was redone to return a `long *` is decompiled again, so it no longer prints `*(unsigned int *)(find(a0) + 0x20)`, which C scales by the pointee, and a caller that keeps the result as an integer converts it. `a_reader_of_a_redone_wrapper_round_trips` compiles the printed functions with gcc and clang against the fixture's `lookup` and `slot_of` and compares what they print with the fixture's |
| `floatret_calls_clang_O0`, `floatret_calls_gcc_O0` | 16 KB dynamic x86-64 PIEs built from `floatret_calls.c` (`clang -O0`, `gcc -O0`; not stripped; SHA-256 `0bc504c32882dcef00521b997e59dfa1268ca48e80c6f8d525b02a9c27c38bbe`, `5b2b09d4768ab3502546546c290824fba70eb8303d87d2c556847923ec2255f7`): `signbit_` hands its `xmm0` float to `f2u`, which keeps the bits as an `unsigned int`; `pass` returns its argument; `fetch` writes `p[1] = p[0] + 1` and hands `*(float *)p` to `pass`; `use` passes two floats to `mk` and `mk`'s `struct { float, float }` to `first_of`; `call_f2u` returns what `f2u` returns | a float is typed at a function boundary only where every call the value crosses takes or returns a float, so no caller converts by value what the binary hands on as bits (`f2u(a0)` of a `float a0` beside `unsigned int f2u(unsigned int)`), a float vote never retypes a pointer the function also moves integers through, and a wrapper never returns a register its callee only clobbers. `a_float_crossing_an_integer_call_round_trips` compiles the printed functions with gcc and clang and compares their bits with the fixture's |
| `floatret_put_cm4.o`, `floatret_put_a64.o` | 1 KB Cortex-M4F Thumb and AArch64 **`.o`** files built from `floatret_put.c` (`clang --target=thumbv7em-none-eabihf -mcpu=cortex-m4 -mfloat-abi=hard -O2 -c`, `clang --target=aarch64-linux-gnu -O2 -c`; SHA-256 `8d71a76a8420f1d342e14ce6bd05f57d481961f5a5845fdbfe1a0f8efa5c8055`, `da2a132126a4b10f4c656c903557c5ea6f7668e105313d2823666b048c099965`): `putf2` moves its three `s0`..`s2` floats into `r0`..`r2` (`vmov`, `fmov`) and tail-calls `put3`, which stores them as `u32` | a float parameter handed on to an integer parameter stays the integer it is to the callee, rather than `putf2(float a0,..) { put3(a0,..); }`, which converts by value. `a_float_handed_on_to_an_integer_parameter_round_trips` compiles the printed functions on the host and compares the stored bits |
| `floatret_pair_gcc_O2` | 14 KB dynamic x86-64 PIE built from `floatret_pair.c` (`gcc -O2`, stripped, SHA-256 `377e0ee79b51753b19928f28e6908865f5f83d688a5e5f90d70edb4c6afa8f10`): `k2`, `k3` and `kc` return `{1.0f, 2.0f}` in `xmm0` as a `struct { float, float }`, the first two floats of a `struct { float, float, float }` and a `float _Complex`, and each reader copies the eight bytes into a `uint64_t` global and shifts out the upper half | a float return a reader keeps as an integer is withdrawn even where the reader's conversion took over the call's output, and a caller never converts a float statement into an integer, so the callees stay `unsigned long` returning `0x400000003f800000` rather than `double` beside `dat_4040 = (unsigned long)sub_11d0()`, which stores 2. `a_float_pair_held_as_an_integer_round_trips` compiles the printed functions with gcc and clang and compares what they store with the fixture's |
| `floatret_chain_gcc_O1`, `floatret_chain_mips_O0` | 14 KB dynamic x86-64 PIE and 10 KB dynamic MIPS32 little-endian executable built from `floatret_chain.c` (`gcc -O1` and `mipsel-linux-gnu-gcc -O0`, both stripped; SHA-256 `c25167507888bd7f056e88b1e860b9db0ac26a01861ce70bd0d2790501fc0c80`, `a2b66661e102f141ea86ee67b70f3f485166a9a80630123502a291e68d0e2704`): `wrapd` hands on the `double` `getd` returns (`call; ret`), `wrap2` hands on `wrapd`'s, `wrapf` the `float` of `getf` and `wrapp` the `struct { float, float }` of `getp`, and each reader copies the bits into an integer global | a float return is withdrawn together with the callees whose float it hands on, so no wrapper of the chain stays `double` beside a reader's `dat_40a0 = sub_1156(a0,a1)`, which stores 2 for 2.25. `a_float_handed_on_through_wrappers_to_an_integer_round_trips` compiles the printed x86-64 functions with gcc and clang and compares what they store with the fixture's, and runs the printed MIPS chain the same way on the fixture's `float` array mapped at a 32-bit address: its reader stores `40100000` (2.25f's bits), where a `float` chain stored 2 |
| `floatret_pair32_i386_O2.o`, `floatret_pair32_arm_O0.o` | 1.4 KB i386 and 1.4 KB ARM (EABI, little-endian) relocatable objects built from `floatret_pair32.c` (`clang --target=i386-linux-gnu -O2 -c` and `clang --target=arm-linux-gnueabi -O0 -c`, clang 14; SHA-256 `7f5e571d5554a91e07e00dce4ef76ecbbcbea00aa9b6bd84ee0e4594b7cc206b`, `13bb0519ff0419e264d3ae738ccd6c02b097b61c8a8ec356d258658493cdcf1a`): `use` reads a 64-bit result in two registers from `hi` (`call zsum; or $0xff,%edx`) and from `wrap` (`call ins16; ret`) | a return the callers read in two registers is returned whole or not at all, so `hi` returns `unsigned long long` with its `0xff00000000` and `wrap` never returns the low half alone. `a_pair_return_handed_on_stays_whole_round_trips` compiles the printed `zsum` and `hi` with gcc and clang and compares what `hi` returns with the source |
| `floatret_beside_gcc_O2` | 14 KB dynamic x86-64 PIE built from `floatret_beside.c` (`gcc -O2`, stripped, SHA-256 `4dd0e08f6919aed3b063a1070eb5ed0c1debd498c0d24948b0966a6efed53369`): `getf` returns a packed global's float on one path and `0.0f` on the other, each path with its own `ret` | a value read from a global refuses the float-register vote even where another path returns a constant in the same register, so `getf` stays `unsigned int` rather than `float` around the global. `a_float_return_beside_a_global_read_stays_an_integer` pins the spelling |
| `floatret_restart_pe_i386.exe` | hand-assembled PE32/i386 (8.5 KB; generator `floatret_restart_pe_i386.py`, SHA-256 `0801b867e709b39c741856b306c05f4d8250613edf083cf01542b488c015dea6`) in minipig's MinGW `-O0` shape, every import called as `mov eax,[iat]; call eax`: `f` returns `GetStdHandle`'s handle on its one returning path and calls `ExitProcess` on the other, and the entry hands what `f` returns to `ExitProcess` | `f` is decompiled again to return `eax`, and that decompile restarts once `ExitProcess` resolves; the restart starts from the prototype `f` was given, so it returns the handle as the restarted pass types it (`unsigned int`, `return 0xffffffff;`). `a_restart_returns_what_the_restarted_pass_recovers` also patches the returning path to load through the handle: the pass before the restart returned `eax` joined with what the unresolved call left, and the first pass's output once survived as `int sub_401020(..)` around a bare `return;`; that variant returns the handle alone (`return 0xffffffff;`), which the entry reads |
| `floatret_handon_gcc_O1` | 16 KB dynamic x86-64 PIE built from `floatret_handon.c` (`gcc -O1`, gcc 11.4, not stripped, SHA-256 `3cd9339afa66f2512f65e1c105702768649475f9e4dc69e3d45053b47a0f7340`): `key_ssh_name` passes `key_type_plain`'s `int` to `type_name` and returns `type_name`'s pointer (`call; call; ret`), and `main` reads all of `rax` | the wrapper names only the `eax` of the first call's result, and a return trial sized by that name returned `unsigned int key_ssh_name(..)`, which cuts the pointer to 32 bits; the forced return is planted at the `rax` its caller reads. `a_pointer_handed_on_past_an_int_call_round_trips` compiles the printed functions with gcc and clang against a key table whose string lies above 4 GiB and compares the pointer they return |
| `floatret_twopath_gcc_O1` | 16 KB dynamic x86-64 PIE built from `floatret_twopath.c` (`gcc -O1 -fno-inline`, gcc 11.4, against a `libtwopath.so` built from `floatret_twopath_lib.c`; not stripped, SHA-256 `f979dc334145664eee077e8291df41ac4add3c8ec73c90dd29e0e1dede06d502`): `wrap` tests `pick`'s `int` and returns one of two `getname` calls' pointers through one shared `ret`, and `main` reads all of `rax` | the planted `rax` was refined at the `eax` the body names and each half merged on its own: each path wrote the upper half of `getname`'s pointer into `dat_4`, a register piece printed as a global, before `return CONCAT44(dat_4,v2)`. Such a trial is refused and `wrap` stays `void`, as before a caller asked for its result. `a_return_merged_in_pieces_stays_void` |
| `floatret_parse_gcc_O1.o`, `floatret_parse_armel.o` | 2.2 KB x86-64 and 1.5 KB soft-float ARM **`.o`** files built from `floatret_parse.c` (`gcc -O1 -c`, gcc 11.4; `clang --target=armv7-linux-gnueabi -mfloat-abi=soft -O1 -c`, clang 14; SHA-256 `e4454fca3f390a11dfa05c48e36ff2d49a729de330c80263e4c808dbd85d6435`, `3eacae1cf97f633e7e355b90cd7167dbbfda7fada465873d2f337f48db28b3fb`): `parse`, `parse2` and `parsef` return what `strtod` and `strtof` return, `rp` and `rpf` keep the bits as integers and `rp2` stores the `double` | with `libcsigs` disabled neither callee has a seeded declaration, so a wrapper returning their result stays `void` rather than `unsigned long parse(..) { return strtod(a0,0); }`, which converts the `double` by value against `<stdlib.h>`. `a_return_of_an_undeclared_float_callee_stays_void` checks this with `libcsigs off`; `a_known_float_import_preserves_its_floating_return` checks default x86-64 `double`/`float` returns and the ARM ABI exclusion |
| `floatret_softfp_armv7` | 3.2 KB dynamic ARMv7 executable built from `floatret_softfp.c` (`clang --target=armv7a-linux-gnueabi -mfloat-abi=softfp -mfpu=vfpv3-d16 -O1 -c`, clang 14, linked with `ld.lld -e __start` against a `libm.so.6` built the same way from `floatret_softfp_stub.c`; SHA-256 `b07a5957f03074731d8a5f73735dc8a31e60635bac291186c32bd3b807584a69`); `.ARM.attributes` states `Tag_FP_arch: VFPv3-D16` and no `Tag_ABI_VFP_args` | the image has an FPU and passes doubles in core registers, and the libc table's `double` rows are not seeded on ARM: `pw` keeps `pow(a2,a3,a0,a1)` and `rd` keeps `strtod`'s `r0:r1` result, where the rows printed `pow(v1,v2)` of unset `d0`/`d1`. `soft_float_imports_keep_their_core_register_values` |
| `floatret_armrows_soft`, `floatret_armrows_hard` | 4.9 KB dynamic ARMv7 executables built from `floatret_armrows.c` (`clang --target=armv7a-linux-gnueabi -mfloat-abi=soft -O1 -c` and `clang --target=armv7a-linux-gnueabihf -mfloat-abi=hard -mfpu=vfpv3-d16 -O1 -c`, clang 14), each linked with GNU ld 2.42 (`arm-linux-gnueabihf-ld -e __start`, in the `decbench-compile` image) against a `libc.so.6` built the same way from `floatret_armrows_stub.c`, then stripped; SHA-256 `92df0f79f8e5cac475e8274185f1f02580e2f2b3bee4cde2b43b476d48b28ce9`, `1327322bc349f92c387f7c7f10c51e0f951aaac2e6c40c5e6206a4c63cb0caa5`: `clampd` returns `strtod`'s result or 0, `parse` returns `strtod`'s, and `rd`/`rp` copy their bits into a `uint64_t` | ARM gets none of the libc table's `double` rows. With them the soft image printed `double sub_10224(..)` beside `rd`'s `unsigned long long v1 = sub_10224()`, which converts 2.25 to 2, where `clampd` otherwise returns the right `CONCAT44(v2,v1)`; the hard image printed `unsigned int sub_101f0(..)` returning `SUB84(v1,0)`, the low half of `d0`. `arm_images_get_no_double_libc_rows` |
| `protoorder_floatpointee_x86_64` | 16 KB dynamic x86-64 PIE built from `protoorder_floatpointee_x86_64.c` (`gcc -O2 -fno-inline`, symbols kept, no DWARF, SHA-256 `4dcdf4fc9990870be79aeed722c88f0f986be801fbdd9c481b78e91e1b0e1f6c`): `dsum`, `norm` and `use` read their argument as `double *`, `struct P *` and `struct M *`, and `u1`, `u2`, `s3`, `cp1`, `cp3`, `cp5` write that memory with integer bits first (through a union, by `memcpy` from integer parameters, by struct assignment) | a pointer vote is refused where the caller's accesses disagree with a float or composite pointee, so the stores stay bitwise: never `(double)(a1 + 1)`, `(float)v2` or `NAN`, and `s3` keeps `unsigned long` parameters in `rsi`/`rdx`. `kuna-cli/tests/decompile_all_cli.rs` `a_float_pointee_keeps_the_callers_integer_stores_round_trip` compiles the six printed callers, default and `--option protoorder off`, and compares the bytes they store with the source's; `tests/cli/protoorder-types-keeps-a-float-pointee-bitwise.json` is the probe |
| `protoorder_narrowvote_x86_64` | 16 KB dynamic x86-64 PIE built from `protoorder_narrowvote_x86_64.c` (`gcc -O2 -fno-inline`, symbols kept, no DWARF, SHA-256 `6c0b1c906cfb2c96e5210178c98ed6d41aaccd6359657d7e5ef61cdfe7e8c0ed`): `peek` reads one byte through its argument, so its recovered parameter is `unsigned char *`, and `fill` stores the eight bytes of `"ustar  "` and a four-byte count through the buffer it hands `peek` | a vote whose pointee is a non-character primitive narrower than a constant the caller stores through the pointer at a fixed place is refused, so `fill` keeps its eight-byte store `*(unsigned long *)(a0 + 0x10) = 0x2020726174737575` instead of eight byte stores. `kuna-cli/tests/decompile_all_cli.rs` `a_byte_pointee_vote_keeps_the_callers_wide_stores`, default and `--option ptrfromuse off`; `tests/cli/protoorder-types-keeps-a-wide-store-whole.json` is the probe |
| `protoorder_widefill_x86_64` | 24 KB dynamic x86-64 PIE built from `protoorder_widefill_x86_64.c` (`gcc -O2 -fno-inline`, symbols kept, no DWARF, SHA-256 `ca48818092626783e00d2f69b91c88ed4d6833ddd2ba0398ad9df7faf955ef90`): `peek` reads one byte through its argument, so its recovered parameter is `unsigned char *`; `fill_words` stores an eight-byte constant at each word of the buffer it hands `peek`, and `fill_many` stores 520 eight-byte constants at fixed places, more addresses than the vote's access walk follows | a vote whose pointee is a non-character primitive narrower than a constant the caller stores through the pointer is refused at any stride, and refused when the walk gives up, so `fill_words` keeps `unsigned long *a0` and `*v2++ = 0x102030405060708;` and `fill_many` its eight-byte stores. `kuna-cli/tests/decompile_all_cli.rs` `a_byte_pointee_vote_keeps_word_fills_and_long_callers_whole`, default and `--option ptrfromuse off`; `tests/cli/protoorder-types-keeps-a-word-fill-whole.json` is the probe |
| `protoorder_bytecursor_x86_64` | 16 KB dynamic x86-64 PIE built from `protoorder_bytecursor_x86_64.c` (`gcc -O0`, gcc 11.4, symbols kept, no DWARF, SHA-256 `fb96ec1002efa4131fcda71997531ffa8642474f416a287ef1e225edf6531fed`): `sum_words` reads its argument a word at a time, so its recovered parameter is `int *`; `scramble` reads and writes the buffer it hands `sum_words` a byte at a time; `xor_words` walks its buffer eight bytes at a time over a loop-carried offset, then a byte tail | a wider vote is refused for a mutable byte cursor with no whole-element access, so `scramble` prints `char *a0` and `a0[v1] = a0[v1] ^ 0x5a;` instead of casting each access from `int *`; a wide access over a scalar merge's step keeps the vote, so `xor_words` keeps `int *a0` instead of a `long` handed to `sum_words`. `kuna-cli/tests/decompile_all_cli.rs` `a_byte_cursor_refuses_a_word_vote_unless_it_walks_whole_words` |
| `irreducible_x86_64` | 5,008-byte non-PIE x86-64 built from `irreducible_x86_64.c` (`gcc -O0 -nostdlib -nostartfiles -e irreducible`, SHA-256 `3ef272099901ec20081010317d3f80e06bd4a568af804c7af5d52b22b3cd2e70`) | the Rust back-end's **unrepresentable goto** report (GH-668). Its one function is a loop with two entries, which no structured form folds, so the structurer keeps one residual `goto`: C spells it `goto label_40102e;` and Rust renders a diverging `panic!("kuna: unstructured goto to ...")`. Pins the stderr note and the per-function `unstructured_gotos` JSON count, and the C control that reports nothing and counts zero (`kuna-cli/tests/unstructured_goto_cli.rs`, `tests/cli/rust-output-reports-its-unstructured-gotos.json`) |
| `globalpointee_gcc_O0_x86_64`, `globalpointee_gcc_O2_x86_64`, `globalpointee_clang_O2_x86_64` | 16-21 KB non-PIE x86-64 ELFs built from `globalpointee_x86_64.c` (`gcc -O0 -fno-pie -no-pie`, SHA-256 `0b619fad23db76598b524012e8a17589c64960a9f3d316d4d645bd4c57a5856f`; `gcc -O2 -fno-pie -no-pie`, `e28df2fb55966fa1dbb0f59140128e46d5a5cc74be688a244053f692cd0ceef3`; `clang -O2 -fno-pie -no-pie`, `d52876da50b5fb614e3a9d1fc8ace838354c826f94563c5ad355f3924cd2ac90`); functions store an `int *`, `short *`, `char *`, `long *` or record pointer to a `char *`, `short *`, `int *`, `long *`, `struct rec *` or `void *` global and read or write through the value, before a call (`m_call`), inside a branch (`m_join`) and a loop (`m_loop`); `g_reread` reads through the global as its source does, `g_alias` reads it after a store through a pointer that may point at it, and `g_reload`, `g_write`, `g_before`, `g_diff`, `g_twice`, `g_old` and `g_branch` also read the value from its register around such a store | a pointer stored to a global keeps its own variable, so a dereference never takes the global's pointee type: `p_int` prints `a0 = &a0[a1]; gc = a0; return a0[2] + a0[1];` rather than `gc = &a0[a1]; return gc[2] + gc[1];`, and `g_alias` keeps its load `return gi[1];` rather than `return (&a0[a1])[1];`; `g_reload` prints `*a2 = a0; return v1 + gi[1];` rather than reading the register after the pointer store. `tests/stages/kuna-globalpointee.xml` pins the spellings; `kuna-cli/tests/global_pointee.rs` compiles each build's printed functions with gcc and clang at -O0 and -O2 against the fixture's own `main`, with every global declared as in the source, and checks they print what the binary prints |
| `bejoin_ppc32_be.o`, `bejoin_arm32_be.o`, `bejoin_sparc32_be.o`, `bejoin_mips32_be.o`, `bejoin_ppc32_le.o`, `bejoin_arm32_le.o` | ~1 KB ELF32 relocatable objects built from `bejoin.c`: `clang` 14 `-O2 -c` for `--target=powerpc-linux-gnu` (SHA-256 `6e94d2176d781b5f68e6453f21f6f48df4432cc95dffa0e79cac3fbb0c05ad86`), `armeb-linux-gnueabi` (`34a3b583bd2d29e03ea6aff751f2d5ac1a827b653e04769bb79bdc099b09fa9e`), `sparc-linux-gnu -fintegrated-as` (`09a17f2359afda3dc60c256876f6d620baea6fb929426240ff349809e158066e`), `powerpcle-linux-gnu` (`5595cdd3c99d927e15f871e737f65a862136ddd14054b2d9782baaaee244ddd1`) and `arm-linux-gnueabi` (`f6b3635132b3d31caeec3ea9839be9ea6afb65763c985ac3a89d637380e74b71`), and `mipsel-linux-gnu-gcc` 10.3 `-EB -O2 -fno-pic -mno-abicalls -c` (`a1370c87acc67c97d8b60cea9ba11464af46e97babb5abf3d8fd8f902892bc40`); `wide_mul` and `triple` return a 64-bit product in two registers, `add_one` takes and returns a `long long`, `triple_plus` adds to the pair a call to `triple` returns, and `same`/`keep_zero` return one `int` (SPARC's `restore` also hands the second argument back in `%o1`) | Every big-endian ABI here returns the high word in the FIRST register (PowerPC r3, MIPS o32 `$2`, SPARC `%o0`, ARM r0), and return recovery and the call-output pair joined it as the low word: `wide_mul` printed `CONCAT44(a1 * a0,(int)(... >> 0x20))`, the halves swapped, The little-endian builds are controls. `kuna-cli/tests/decompile_all_cli.rs` `a_big_endian_register_pair_round_trips_through_the_printed_c` compiles the printed functions with gcc and clang at `-O0` and `-O2` and checks each against the source's arithmetic (MIPS `add_one`/`triple_plus` are left out: kuna drops a half of the first, and in the second cannot follow MIPS's unrelocated call). SPARC `keep_zero` and `same` printed the second argument `restore` hands back shifted into the high word on their `return 0` path until the uncomputed-half repair read the folded zero (#796) |
| `bejoin_carry_arm32_be.o`, `bejoin_carry_arm32_le.o` | ~1 KB ELF32 relocatable objects built from `bejoin_carry.c` with `clang` 14 `-O2 -c` for `--target=armeb-linux-gnueabi` (SHA-256 `c88f8e512b6e49af30bac58b224f8b8976320834e557012819d37228f4842a1b`) and `arm-linux-gnueabi` (`34c7e5254225960b627675e5b1dc290c8241e99fcc87f88e2cc389efadbb15c4`); `carry_b`, `carry_if` and `carry_low` return an argument's low word as a `unsigned long long` after (or around) a call to `ext`, carrying it in a callee-saved register (`mov r4,r1; bl ext; mov r0,#0; mov r1,r4`) | On ARM big-endian r1 is both the second argument and the low word of the returned pair. Joined first register low, all three printed `return (unsigned long long)a1 << 0x20;`; the move back into r1 makes the argument a value the function returns, not the register left as it arrived, so the pair joins in the ABI's order. The little-endian build is the control (`return a1`). `kuna-cli/tests/decompile_all_cli.rs` `an_argument_carried_across_a_call_into_the_low_word_is_returned` compiles the printed functions with gcc and clang at `-O0` and `-O2` and checks each against the source |
| `bejoin_avr.bin` | 14-byte raw image: the `.text` of `bejoin_avr.c` built with `clang` 14 `-O2 -c --target=avr -mmcu=atmega328p` and extracted with `llvm-objcopy -O binary -j .text` (SHA-256 `e02a8baaf552f9706c2cd04325ab0a18ad25bef9efed0a9408a03d8fcd5cc4ed`); `negate` at word 0x0, `addk` at word 0x4; load it with `--raw-image --target avr8:LE:16:default:gcc --base 0` | AVR's gcc ABI returns an `int` in R25:R24 with the HIGH byte in R25, the first register of `avr8gcc.cspec`'s `<join reversesignif="true">` output rule, although the target is little-endian. The pair joined R25 as the low byte (`return CONCAT11(a1,a0);`), and with the order right the contiguous pair names `R25R24`, a global because AVR maps its registers into data memory, which printed as `return R25R24;`. `kuna-cli/tests/decompile_all_cli.rs` `an_avr_register_pair_joins_high_byte_first_as_a_value` compiles both functions with gcc and clang at `-O0` and `-O2` against the source's 16-bit arithmetic |
| `bejoin_window_sparc32_O0.o`, `bejoin_window_sparc32_O2.o` | ~1 KB ELF32 relocatable objects built from `bejoin_window.c` with `clang` 14 `-fintegrated-as -c --target=sparc-linux-gnu` at `-O0` (SHA-256 `c616f1dcf114cc8c3a9e39e429df779c15586c690fdd192ceb13e9d0b177e4d8`) and `-O2` (`db2f0133fca855282e4598d168c2ab63292d522b0a5aebed02541786ad5535f8`); `mark`, `back4`, `zero_after`, `one_after` and `sum_or` each return one `int` and leave something else in `%i1`: `-O0` `mark` zeroes it to store a byte (`mov %g0,%i1`), `-O2` `back4`'s loop exits on the zero byte it last loaded there, `zero_after`/`one_after` keep the second argument there after passing it to a call, and `-O2` `sum_or` keeps the second argument there on its `return -1` path and counts its loop down there on the other | SPARC's `restore` copies `%i1` back to `%o1` on every return, so these seem to return the pair `%o0:%o1`. Joined in the ABI's order (high word in `%o0`) the leftover became the low word and `mark` and `back4` printed `return (unsigned long long)x << 0x20;`; joined first register low, as they still are, they return `%o0`. `kuna-cli/tests/decompile_all_cli.rs` `a_big_endian_function_returning_one_register_keeps_it` compiles `-O0` `mark` and `zero_after` and `-O2` `back4`, `zero_after` and `one_after` with gcc and clang at `-O0` and `-O2` and checks each against the source. `zero_after` and `one_after` printed the second argument shifted into the high word on their `return 0` path until the uncomputed-half repair read the folded zero (#796); `-O0` `one_after` and `-O2` `sum_or` still print the pair of the result and a value the function also used in `%i1`, as before |
| `bejoin_window64_sparc32_O0.o`, `bejoin_window64_sparc32_O2.o` | ~1 KB ELF32 relocatable objects built from `bejoin_window64.c` with `clang` 14 `-fintegrated-as -c --target=sparc-linux-gnu` at `-O0` (SHA-256 `ca144dd293e72411b5d209bbaa47e73dc1e2e7f37cc24227281fb0493f7fed22`) and `-O2` (`32e27bf9c5f0a57ff30aed4b51252a1cd4af0b3e08ff08d9d96cd85ed91bbbb5`); `neg_one`, `k_one`, `status64`, `bool64`, `sel_const`, `mix2` and `mix3` return a `long long` whose low word they put in `%o1` on purpose: through `restore`'s destination register (`restore %g0,1,%o1`), or in `%i1` for `restore` to hand back and read by nothing else (`mov 10,%i1`, `mix2`'s product) | Joined first register low, `k_one`, `status64` and `bool64` printed `return 0x100000000;`, `sel_const` `return (unsigned long long)v1 << 0x20;`, `mix2`'s `(u64)x << 32` `return a0;` and its product `CONCAT44(low,high)`, and `mix3`'s `0x500000000` `return 5;`. `kuna-cli/tests/decompile_all_cli.rs` `a_low_word_a_sparc_function_returns_on_purpose_is_part_of_the_value` requires every function to keep its parameters, compiles them with gcc and clang at `-O0` and `-O2`, and checks each against the source, called as `long long` |
| `bejoin_zero_mips32_O0.o` | 1.3 KB ELF32 relocatable object built from `bejoin_zero.c` with `clang` 14 `-O0 -c --target=mips-linux-gnu` (SHA-256 `d83637112f172470b12d7bae519c7c05130320784c244d4cb37869ad2cb50614`); `realeof` and `both` return an `int` and leave a literal zero in `$3` (clang -O0 materializes zero in `$2` and `$3` and overwrites `$2`), and `hi_only` returns `(unsigned long long)x << 32`, the same shape on purpose | Joined in the ABI's order the zero became the low word and `both` printed `return (unsigned long)v1 << 0x20;`; joined first register low, as it still is, the pair narrows to the `bool` in `$2`. `hi_only` prints its high word alone, as before. `kuna-cli/tests/decompile_all_cli.rs` `a_big_endian_function_returning_one_register_keeps_it` compiles `realeof` and `both` with gcc and clang at `-O0` and `-O2` against the source; `tests/stages/kuna-bejoin-mips.xml` holds its bytes |
| `bejoin_narrow_sparc32_O0.o`, `bejoin_narrow_sparc32_O2.o` | ~1.3 KB ELF32 relocatable objects built from `bejoin_narrow.c` with `clang` 14 `-fintegrated-as -c --target=sparc-linux-gnu` at `-O0` (SHA-256 `691e05bb9aaf031d59b78db4f67524c7eef62330b827e05647dc92b63f9723cb`) and `-O2` (`6d444a6a6795594ea9677057357112dde853005e79141f1b6dad16e3d87ac679`); each function returns one value in `%o0` while `%i1` holds something else: `bound` (zlib's `deflateBound` shape) the second argument on one path and values it computed on the others, `pgetc_like` (dash's `__pgetc`) and `expand` (SQLite's `selectExpander`) a pointer or a loop position, and the byte readers the second argument | Joined in the ABI's order, `bound`'s pairs came back with their halves swapped under its `int` return and the byte readers returned `char`; joined first register low, as they still are, C's truncation and the byte narrowing keep `%o0`. `kuna-cli/tests/decompile_all_cli.rs` `a_big_endian_function_returning_one_register_keeps_it` compiles `bound`, `ibyte`, `ubyte`, `ihalf` and `ibyte_leaf` with gcc and clang at `-O0` and `-O2` against the source; `pgetc_like` and `expand` still print a pair of the value and `%i1`, as before; `tests/stages/kuna-bejoin-sparc.xml` holds the `-O2` bytes |
| `bejoin_cmp_arm32_be_O0.o`, `bejoin_cmp_arm32_be_O2.o` | ~1 KB ELF32 relocatable objects built from `bejoin_cmp.c` with `clang` 14 `-c --target=armeb-linux-gnueabi` at `-O0` (SHA-256 `44a2a51a55d509cec4426763957a25ece5c690040daf80d1788cd93998d9420b`) and `-O2` (SHA-256 `7515602fa6e94b1b711df4486cd00d799ebfb972f111416aac7858a38d24c834`); `big`, `ge64`, `lt64` and `sat` compare 64-bit values and return an `int` in r0, leaving the low words' difference in r1 | Joined in the ABI's order the difference became the low word and C's truncation returned it (`big` printed `CONCAT14(flag,0x7fffffff - a1)`). A first register holding a comparison's result, or a difference no borrow ties the first register to, keeps the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `a_64_bit_comparison_keeps_its_int_result_in_the_first_register` compiles all four with gcc and clang at `-O0` and `-O2` against the source |
| `bejoin_tradeoff_ppc32_O2.o`, `bejoin_tradeoff_mips32_O0.o` | ~1-2 KB ELF32 relocatable objects built from `bejoin_tradeoff.c` with `clang` 14 `-O2 -c --target=powerpc-linux-gnu` (SHA-256 `3c47537412dbc61dab8006f7824670998cedeb4c4fc0f3ef91b0bebd1631de72`) and `mipsel-linux-gnu-gcc` 10.3 `-EB -O0 -fno-pic -mno-abicalls -c` (SHA-256 `b61e296c335825126de0288e5497c949bd2f784434f991ffb58a42d9d02dfaa4`); `sum_hi` and `mulhi` return the high word of a 64-bit temporary as an `int` and compile to the same registers as `sum64` and `uwide_mul`, which return it whole; `ltz` returns a flag | The trade-off `option bejoin` makes: on, both of each pair read as the `long long`; off, the default, both read as the `int`. `kuna-cli/tests/decompile_all_cli.rs` `bejoin_reads_an_ints_stale_low_half_as_the_long_long_it_matches` runs each mode's readings, compiled with gcc and clang at `-O0` and `-O2`, against the source; `ltz` reads as its `int` either way |
| `bejoin_spill_ppc32_O0.o`, `bejoin_spill_sparc32_O0.o`, `bejoin_handoff_ppc32_O2.o`, `bejoin_handoff_mips32_O2.o`, `bejoin_discard_sparc32_O0.o`, `bejoin_discard_mips32_O1.o` | ~1-2 KB ELF32 relocatable objects from `bejoin_spill.c` (`clang` 14 `-O0`, PowerPC and SPARC), `bejoin_handoff.c` (`clang` 14 `-O2`, PowerPC and MIPS o32) and `bejoin_discard.c` (`clang` 14 `-O0` SPARC, `mipsel-linux-gnu-gcc` 10.3 `-EB -O1` MIPS o32); recipe and SHA-256 in `bejoin_residue.provenance` | GH-904/GH-815: an argument widened after a call and reloaded from the frame (`widen`, `uwiden`, `local`, beside the `int`s `local_hi` and `sign`), a pair passed straight on to `__floatundidf` (`to_dbl`), a sign test of a wrapper read as returning the whole value (`sign_of`), and two reloaded extensions that are no return (`keep` stores its pair with `std %i0`, `drop` discards a `volatile long long` reloaded into `$2:$3`). `tests/stages/kuna-bejoin-residue.xml` |
| `bejoin_trunc_sparc32_O0.o`, `bejoin_trunc_sparc32_O2.o`, `bejoin_trunc_ppc32_O0.o`, `bejoin_trunc_ppc32_O1.o`, `bejoin_trunc_ppc32_O2.o`, `bejoin_trunc_arm32_be_O0.o` | ~1-2 KB ELF32 relocatable objects built from `bejoin_trunc.c` with `clang` 14 `-c` for `--target=sparc-linux-gnu -fintegrated-as` at `-O0` (SHA-256 `b4dddb6d7eb66089f09f9b847be9c8eb3547a2b9947c8699fd724d6b1c7f6e10`) and `-O2` (`4a1389e01e5a8f2a36d50172bad23b39ade9a63466ec6d4f64f627a74d470772`), `--target=powerpc-linux-gnu` at `-O0` (`15ab4858863f0bc805f0fa50908d7dbea30ba8338b529ffda892aad76af2c6a3`), `-O1` (`d013dde6a7830527613a51bcb2032307f7bb1d5c9d0456f6b576f0225f8ee90d`) and `-O2` (`332573d0a9e71d8c01721cdd8b766df31dad1c7ed1bdcbfa0b1bf1f304da878b`), and `--target=armeb-linux-gnueabi` at `-O0` (`403c0c95b41aa1b31b8679e1183fd5265fd227a265de4250a50ea28ebdcbd80a`); `fits_int`, `lua_fits` and `ovf` return an `int` flag and leave the sum or product their 64-bit test computed in the second register, `pick`, `min_len` and `tabs` return `(int)` of a 64-bit value, and `pick64` and `tabs64` return that value whole | Joined in the ABI's order, the flags returned the leftover sum (`fits_int` printed `return a1 + 0x80000000;` on SPARC `-O2`) and the `-O0` truncations the high word, because clang `-O0` reloads the temporary's low word into the first register (`lwz 4,12(31); lwz 3,16(31)`), the reverse of the `long long` (`lwz 3,12(31); lwz 4,16(31)`). A literal 0 or 1 a branch chose, a leading-zero count shifted to its top bit, and a reversed reload of a stack temporary keep the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `a_branch_chosen_flag_or_an_int_truncation_keeps_its_int_in_the_first_register` compiles every function with gcc and clang at `-O0` and `-O2` against the source (PowerPC `-O1`/`-O2` `pick64` and `tabs64` are left out: they narrow to one register for an unrelated reason) |
| `bejoin_code_sparc32_O2.o`, `bejoin_code_ppc32_O1.o`, `bejoin_code_ppc32_O2.o`, `bejoin_code_arm32_be_O2.o` | ~1-2 KB ELF32 relocatable objects built from `bejoin_code.c` with `clang` 14 `-c` for `--target=sparc-linux-gnu -fintegrated-as -O2` (SHA-256 `b89f58c2d83236e26fb657dfcfd9b3bd551a059b80f6abe56becbf8928b0fd03`), `--target=powerpc-linux-gnu` at `-O1` (`00b32c00366e47fcaf7ab013d353a05bcfa06018a6729a10e8cec7f52acaa386`) and `-O2` (`53d0c342e4f3a8b292591369aeba696941cf34b5705224f2930b7bef47d43b75`), and `--target=armeb-linux-gnueabi -O2` (`bf6a310917123d00a3e0801f05e056bbfc7b65e91d4ef0e470b3105f3c5bb614`); `chk_err`, `chk_m1`, `st_code2`, `fits_neg`, `ovf_m1` and `d_code` are `int` range and overflow checks that return a literal (34, -1, 22) or a negated flag and leave the sum or difference they tested in the second register, and `add_k`, `d64`, `mul_k`, `clamp_ll` and `zsum` are the `long long` values those sums belong to | Joined in the ABI's order, the checks returned the leftover sum (`chk_err` printed `return a1 + 0x80000000;` on SPARC `-O2`; ARM big-endian `d_code` returns the `adcs` result in r0 on the path where it is zero, `adcs r0,r0,#0; movne r0,#22`). A low-word sum whose carry a branch or the first register tests, beside a first register worked out from comparisons and literals without that carry, keeps the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `a_range_check_returning_any_literal_or_flag_keeps_its_int_in_the_first_register` compiles every function with gcc and clang at `-O0` and `-O2` against the source (ARM big-endian leaves out `ovf_m1` and `clamp_ll`, which print wrong there with the option on or off) |
| `bejoin_div_arm32_be_O0.o`, `bejoin_div_arm32_be_v6_Os.o`, `bejoin_div_arm32_be_v7_O2.o` | ~2-3 KB ELF32 relocatable objects built from `bejoin_div.c` with `clang` 14 `-c --target=armeb-linux-gnueabi` at `-O0` (SHA-256 `61e363cd4e67686117d8eb4310f748f08f630fb081a2823e8a10f1f28fc6bd54`), `-march=armv6 -Os` (`a3cda50a4b0f167b370afca39023201d0ef9749c58cea78d9b67a038d8c30391`) and `-march=armv7-a -O2` (`f323601ffd707d342f86dbae8b6700aa766db59bdbff80fede4cefd40c9bb195`); `ud10` to `ud7_ptr` divide an `int` by a constant, `um7` takes a remainder, and `m3`, `mk` to `mk5` return a 64-bit product, as it is or with terms added or shifted | A division by a constant multiplies by a magic number and shifts the product's high half down, and `umull`/`smull` leave the product's low half in r1 (`umull r1,r0,r2,r3; lsr r0,r0,#3` for `a / 10` at `-O0`; `umull r1,r2,r0,r1; sub; add ...,lsr #1; lsr r0,r0,#2` for `a / 7` on ARMv6 and v7). Joined in the ABI's order, each returned that low half (`ud10` printed `CONCAT44(a0 / 10,a0 * -0x33333333)`); a high half shifted down on its way to the first register keeps the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `a_division_by_a_constant_keeps_its_quotient_in_the_first_register` compiles every function with gcc and clang at `-O0` and `-O2` against the source; the 64-bit products keep their fix |
| `bejoin_hiop_ppc32_O2.o`, `bejoin_hiop_arm32_be_v7_O2.o`, `bejoin_hiop_sparc32_O0.o`, `bejoin_hiop_mips32_O0.o`, `bejoin_hiop_mips32_clang_O0.o` | ~2-5 KB ELF32 relocatable objects built from `bejoin_hiop.c` with `clang` 14 `-c` for `--target=powerpc-linux-gnu -O2` (SHA-256 `8d6a67c0849654edcb6dccf5c4ee61512245a91656a9463f2b5db233cc2909c6`), `--target=armeb-linux-gnueabi -march=armv7-a -O2` (`60e821dc38449186feaf3fff56136890c01a14b7e1adbe1d053e1c83294d4af7`), `--target=sparc-linux-gnu -fintegrated-as -O0` (`222eb61328b15f869a742f50f4705a105630cb6468e26874e559c47004c0133e`) and `--target=mips-linux-gnu -O0` (`a39c9ec2b328ef19bdbf1660d392ed9c87ad175e03c8f639d4f5ae58bd86e768`), and with `mipsel-linux-gnu-gcc` 10.3 `-EB -O0 -fno-pic -mno-abicalls` (`b8d7b2cf8e22e84b08992c6cd4a2e150361d907b91604a4b90cceeee9fe55723`); `xy_shr48` to `hash64` return an `int` worked out from the high half of a 64-bit sum, difference, product or other temporary, and `xy_add`, `xy_sub`, `neg64`, `pm` and `pack8` return the 64-bit value | Each `int` leaves the temporary's low half in the second register: `(u32)((x + y) >> 48)` is `addc 4,6,4; adde 3,5,3; srwi 3,3,16` on PowerPC, ARM's `umull r1,r0` leaves the low half of a product the first register masks, gcc -O0 on MIPS masks `$2` alone, and clang -O0 on MIPS reloads a hash's spilled `mfhi` into `$3`. Joined in the ABI's order, each returned that half as its low word (`xy_shr48` printed `CONCAT44(a2 + a0 + CARRY4(a3,a1) >> 0x10,a3 + a1)`); a first register that works a sum's high word over, applies a literal operation to a value the low word never reads, or reads the low half of the product whose high half is the low word keeps the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `an_int_worked_out_from_the_high_half_of_a_temporary_keeps_it` compiles every function that prints with the source's word count with gcc and clang at `-O0` and `-O2` against the source; the 64-bit returns keep their fix |
| `bejoin_shr_arm32_be_O0.o`, `bejoin_shr_arm32_be_v6_Os.o`, `bejoin_shr_arm32_be_v7_O2.o` | ~2 KB ELF32 relocatable objects built from `bejoin_shr.c` with `clang` 14 `-c --target=armeb-linux-gnueabi` at `-O0` (SHA-256 `2c0d0be476f6743d73374dfbd5c6a65d91839238f9e7a557458053c6fc63b0a3`), `-march=armv6 -Os` (`d6074695a00dd0b4d4d6eae3e6b4c41c974f60e390a55bca95de12d231f949a4`) and `-march=armv7-a -O2` (`6a27f11e9247ead157f04425e332f054ca317d37639d33c37a0a4296d8b90726`); `avg_u` to `mid64` return an `int` that is a 64-bit sum, difference or product shifted right by one, and `avg64`, `mshr1_64` and `sshr33` return the shifted 64-bit value | ARM big-endian computes the `int`s in the reverse register pair, low half in r0 (`adds r0,r1,r0; adc r1,r2,#0; lsrs r1,r1,#1; rrx r0,r0`), and leaves the stale `r1 >> 1` in the second register. Joined in the ABI's order, that word became the low word (`avg_u` printed `(unsigned long long)(...) << 0x20`); a low word that is a right shift whose dropped bits reach the first register keeps the first-register-low join. `kuna-cli/tests/decompile_all_cli.rs` `a_shift_that_carries_into_the_first_register_keeps_the_int` compiles every function with gcc and clang at `-O0` and `-O2` against the source; the 64-bit returns keep their fix |
| `bejoin_order_ppc32_O2.o`, `bejoin_order_sparc32_O2.o`, `bejoin_order_mips32_O2`, `bejoin_order_mips32_O2_longcalls` | ~1-2 KB: `bejoin_order.c` built with `clang` 14 `-O2 -c` for `--target=powerpc-linux-gnu` (SHA-256 `a547342d278688beaaa7a3a355bef3abd6c6ba677b3c3d383259a2463625f8d3`) and `--target=sparc-linux-gnu -fintegrated-as` (`117981247d90c72d3d37ae55843337ebe971fc957ee6d1be9bcdcf2c2c9b43da`), and static MIPS images linked by `mipsel-linux-gnu-gcc` 10.3 `-EB -O2 -fno-pic -mno-abicalls -nostdlib -static -DLINK -Wl,-e,__start` (`1c4b9a384593b8bf106818b42201d37d393af070f2afdbe5b8a79fd1ee90cefc`) and the same with `-mlong-calls` (`3e406e0bcbbf63f03d17cdfc9045f044ba566794daebb8abbdb2c7d2bb0470ee`), whose calls load the callee's address into `$2` and `jalr` it; `D_mix` and `E_self` sit before `widen` and `self`, whose sign-extended `long long` they read both words of, and `self` reads its own pair back | A call reads its callee's pair the way the callee's own RETURN joins it only if both are decided from the callee alone: with the join taken from the callee's own recovery, `widen` printed `return a0;` and `D_mix`, decompiled first, still read the low word as the high one. `kuna-cli/tests/decompile_all_cli.rs` `bejoin_evidence_reads_a_callee_pair_alike_in_every_run` takes each caller from a whole `decompile-all`, `--functions`, `--jobs 2` and a single `kuna decompile`, and compiles it beside its callee with gcc and clang at `-O0` and `-O2` against the source (`E_self` on MIPS only: on SPARC kuna drops `self`'s recursive argument, and on PowerPC its low word, as on main). The `-mlong-calls` callers make an indirect call the pipeline resolves to its callee only mid-pass, and read no verdict until the driver took the verdict of a callee such a call asked about and, the callee proven, ran the pass again |
| `bejoin_noreturn_mips32_Os` | 1.9 KB static MIPS image: `bejoin_noreturn.c` linked by `mipsel-linux-gnu-gcc` 10.3 `-EB -Os -fno-pic -mno-abicalls -nostdlib -static -DLINK -Wl,-e,__start` (SHA-256 `532d303ce3b5eed6c16a141a050bbaf45ecdb140d5eb4d6ffefa40ccff1f9711`), with out-of-line `exit` and `abort` stubs; `chk` and `chk2` return an `int` and call `exit` on one path, and `zk` returns a `long long` product and calls `abort` on one path | gcc computes `chk`'s exit argument from `b + 1`, made in the delay slot of the branch to the RETURN (`beqz a0; addiu v1,a1,1`), so `return 0` finds `b + 1` in `$3` beside the zero in `$2`, the shape of a zero-extended `long long`, and the evidence read `chk` as returning `b + 1`. Only the exit path reads it, and a value any path reads proves nothing; `zk`'s product, made in the same kind of delay slot, is read by nothing and still joins in the ABI's order. An object file leaves `exit` unresolved, so the image is linked. `kuna-cli/tests/decompile_all_cli.rs` `a_value_only_a_no_return_path_reads_proves_nothing` requires `chk` and `chk2` to print as with `bejoin off` and compiles all three with gcc and clang at `-O0` and `-O2` against the source |
| `bejoin_jump_mips32_O2.o` | 2.1 KB ELF32 relocatable object built from `bejoin_jump.c` with `mipsel-linux-gnu-gcc` 10.3 `-EB -O2 -fno-pic -mno-abicalls -c` (SHA-256 `8d2bdc0fc8ed8c9db784e74cc684b12098ddfc7d5ebc61bae77f867e6470422f`); `pick` switches over a jump table the object leaves to relocations and returns `"???"` by default, and `zb` returns its second argument zero-extended | gcc copies `len` into `$3` before the switch (`move v1,a1`) for the case that passes it on, and the unrecovered table hides that case, so the default path leaves the copy beside the pointer in `$2`: the registers `zb` returns on purpose. Joined in the ABI's order, `pick` printed `return a1;`. A function with an indirect jump flow could not follow keeps the first-register-low join for a low word nothing visible reads, made before the jump. `kuna-cli/tests/decompile_all_cli.rs` `an_unrecovered_switch_keeps_a_pointers_register` checks `pick` against the default (`bejoin` off) and compiles `zb` with gcc and clang at `-O0` and `-O2` |
| `bejoin_reload_arm32_be_O0.o` | 2.0 KB ELF32 relocatable object built from `bejoin_reload.c` with `arm-linux-gnueabi-gcc` 11.4 `-mbig-endian -O0 -c` (SHA-256 `097580ac36ce02962ecafd61a22e76c51df18febc27a6912894504b3b500af89`); `hi_local`, `hi_lo_stored` and `hi_named` return the high word of a `long long` they load whole into a stack temporary, `hi_use` calls `hi_local`, and `ll_copy` returns the `long long` itself; `ll_kept` returns `ll_copy`'s value through a local, `ll_passed` returns it at once, and `hi_kept` returns its high word through a local; `__atomic_load_8` stands in for libatomic's, and `ll_atomic` and `hi_atomic` return a relaxed `__atomic_load_n` of a `u64` and its high word | gcc -O0 reloads the temporary into `r0:r1` (`ldmia r1,{r0,r1}`) and then moves the `int` back into `r0` out of the stack slot it kept it in (`str r3,[fp,#-20]; ...; ldr r3,[fp,#-20]; mov r0,r3`), and `hi_lo_stored` stores the low word on from its own slot (`ldr r3,[fp,#-20]; str r3,[r2]`), so the pair holds both loaded words as `ll_copy`'s does. A move of the value a register already held, through a stack slot or not, proves nothing when the other register's latest write is no such move, and a reload of a spilled low word that anything reads is a read of it. `hi_kept` reloads `ll_copy`'s pair into `r0:r1` and moves only the `int` back into `r0` the same way, while `ll_kept` stores the pair, reloads it into `r2:r3` and moves both words back (`mov r1,r3; mov r0,r2`), and `ll_passed` moves both through `r2:r3`: a pair moved back whole is the callee's pair handed back. gcc -O0 moves a libcall's pair back whole the same way (`mov r3,r1; mov r2,r0; mov r1,r3; mov r0,r2`), and `hi_atomic` then moves the `int` back into `r0` once more (`mov r3,r0; ...; mov r0,r3`), so it is told apart from `ll_atomic` only by how many times each register was moved back. `kuna-cli/tests/decompile_all_cli.rs` `an_int_kept_in_a_stack_slot_proves_no_loaded_pair` requires the three `int`s and `hi_use` to print as with `bejoin off`, `ll_copy` to return its `long long` whole, `ll_kept` and `ll_passed` to return `ll_copy(a0)` and `hi_kept` not to, and `ll_atomic` to return `__atomic_load_8(a0,0)` and `hi_atomic` not to |
| `bejoin_callers_ppc32_O2`, `bejoin_callers_arm32_be_O2.o` | 1.9 KB static PowerPC ELF and 1.6 KB ARM big-endian relocatable object built from `bejoin_callers.c`: `powerpc-linux-gnu-gcc` 13.3 `-O2 -nostdlib -static -Wl,-e,c_add -Wl,--build-id=none` (SHA-256 `f6c4a0498f688b64ad40c9138fe6af71043af03b5098d498f434f0b643db07f7`) and `arm-linux-gnueabi-gcc` 11.4 `-mbig-endian -march=armv7-a -marm -O2 -c` (SHA-256 `5ddcf472c4521c8bc51f9377c3981528add9bca9af0d1a3ba3f85e5f79fb4af0`); `add64` returns a 64-bit sum and `add_hi` its high word, `umul64` a 64-bit product and `umul_hi` its high word, `keep` an `int` that never touches its second argument's register, `pass` returns `add64`'s value through a frame of its own, and each `c_*` stores or adds what one of them returns | The sum and its high word compile to the same bytes (`addc 4,4,6; adde 3,3,5`, `adds r1,r1,r3; adc r0,r0,r2`), and so do ARMv7's product and its high word (`umull r1,r0,r1,r0`), so only their callers tell them apart: `c_add` and `c_mul` store both words, `c_hi` and `c_mulhi` only the first register. gcc keeps `c_keep`'s `b` in `r1` across `bl keep` (IPA-RA), so a read of the second register after a call to a function that never writes it proves nothing. `tests/stages/kuna-bejoin-callers.xml` checks the PowerPC image with `bejoin callers` (the default) and `evidence`, and `kuna-cli/tests/decompile_all_cli.rs` `bejoin_callers_read_a_pair_alike_in_every_run` requires every function to print the same in a whole `decompile-all`, `--functions`, `--jobs 2` and a single `kuna decompile`, `add64`, `umul64` and `pass` to return their value high word first and to compute it when compiled beside the source, and `add_hi`, `umul_hi` and `keep` to print as with `bejoin evidence` |
| `bejoin_unreach_ppc32_O1`, `bejoin_unreach_arm32_be_O2` | 1.6 KB static PowerPC ELF built from `bejoin_unreach.c` with `powerpc-linux-gnu-gcc` 13.3 `-O1 -nostdlib -static -Wl,-e,_start -Wl,--build-id=none` (SHA-256 `b2e288f02266ced10ca7c59c2b5a896d52cdd4b623f193e08b01c53809f91f9a`) and 1.3 KB static ARM big-endian ELF built from `bejoin_unreach_arm.c` with `arm-linux-gnueabi-gcc` 11.4 `-mbig-endian -O2 -nostdlib -static -Wl,-e,_start -Wl,--build-id=none` (SHA-256 `c2b7a44f1c50a56f063cc02a72fafa2622703cf124e07eaabc82ac94eff2c8ee`); `hi` and `hj` return the high word of a 64-bit sum, `u_unr`, `u_sw` and `u_pool` call one of them ahead of `__builtin_unreachable()`, and `c_hi` adds what they return | gcc lays out other code right after a call that does not return: the block a `bne` reaches after `u_unr`'s `bl hi` (`add 3,7,4`), the jump table's next case after `u_sw`'s `bl hj` (`mulli 3,4,3`), and on ARM the literal pool after `u_pool`'s `bl hi` (`.word 0x00020110` decodes as `andeq r0,r2,r0,lsl r1`). Each reads the second return register for a value of its own, and read as a caller of the callee's pair it proved `hi` and `hj` 64 bits wide under `bejoin callers`: they returned `CONCAT44(a0 + a2 + ..,a1 + a3)` and ARM's `c_hi` returned `(int)((unsigned long long)hi(a0,a1,a2,a3) >> 0x20) + 1`. `kuna-cli/tests/decompile_all_cli.rs` `bejoin_callers_ignore_code_a_call_does_not_return_to` requires every function to print as with `bejoin evidence`, in a whole `decompile-all` and a single `kuna decompile` |
| `bejoin_unreach_strip_ppc32_O2`, `bejoin_unreach_cold_ppc32_O2`, `bejoin_unreach_thumb_be_O2` | 1.5 KB and 1.6 KB static PowerPC ELFs built from `bejoin_unreach_ppc.c` with `powerpc-linux-gnu-gcc` 13.3 `-O2 -fno-toplevel-reorder -nostdlib -static -Wl,-e,_start -Wl,--build-id=none`, the first with `-Wl,-x` (SHA-256 `f5aacdaae94fd0bbd1cb31cad520bcd2ef357056cc02c7938b7b8b3f28ef7ad9`), the second with `-freorder-blocks-and-partition` (SHA-256 `042f53afe1d64da875ad32b4e949a891a1cec26c512780e3c01bb69f327c0fec`), and a 1.2 KB static big-endian Thumb (armv5t, BE32) ELF built from `bejoin_unreach_thumb.c` with `arm-linux-gnueabi-gcc` 11.4 `-mbig-endian -mthumb -O2 -nostdlib -static -Wl,-e,_start -Wl,--build-id=none` (SHA-256 `bfeac4a2324ccdbc9e257ca4dedb36df89ce9d737a0feaa7f7479c13201a1e95`); `hi` returns the high word of a 64-bit sum, `u_tail`, `u_cold` and `u_pool` call it ahead of `__builtin_unreachable()`, and `c_hi` adds what it returns | Code that does not follow a call that does not return, past the shapes `bejoin_unreach_ppc32_O1` covers: with the local symbols discarded, the static `s_next` right after `u_tail`'s `bl hi` (`add 3,3,4`, its second argument); in `u_cold.cold`, the rare block the hot part enters right after the `bl hi` (`mr 3,4`); and on Thumb the literal pool after `u_pool`'s `bl hi`, whose word `0x00080123` decodes as `movs r0,r1`. Read as a caller of the pair they proved `hi` 64 bits wide under `bejoin callers`, and `c_hi` returned `.. + (int)((unsigned long long)v1 >> 0x20)` (Thumb: `(int)((unsigned long long)hi(a0,a1,a2,a3) >> 0x20) + 1`). `kuna-cli/tests/decompile_all_cli.rs` `bejoin_callers_ignore_code_a_call_does_not_return_to` requires every function to print as with `bejoin evidence` |
| `poolfallthru_arm_le32`, `poolfallthru_arm_be32` | 5 KB ARM32 little- and big-endian shared objects built from `poolfallthru.c` with `arm-linux-gnueabi-gcc` 15.2 `-O2 -march=armv5te -shared -fPIC -nostdlib -fno-builtin -Wl,--build-id=none -Wl,-z,max-page-size=0x1000 -Wl,-z,noseparate-code` (SHA-256 `f125440088b21e53d177bd3ff8ea6c00772e8a157c14fa56fb02f5a6886c74c0`), and the same with `-mbig-endian -Wl,-EB` (SHA-256 `155d2eb40f793e6f29c18a86b6cc820c523f3f0ffc5aea97cb4cc03f08f8e863`); `probe` ends `bl use; bl die` with no epilogue, and its five PC-relative literal words follow the second call (armv5te has no `movw`), the first four decoding as instructions and `0x0002cbb2` as nothing | a call whose fall-through is the function's own literal pool does not return (`funcboundflow`, from the Listing's `poolextents`): the walk followed it, decoded the pool and printed `halt_baddata(); // warn: Bad instruction - Truncating control flow here` after `die();`. `kuna-cli/tests/pool_fallthrough.rs`, `tests/stages/kuna-poolfallthru.xml` |
| `poolguards_arm_le32`, `poolguards_arm_be32` | 6 KB ARM32 little- and big-endian shared objects assembled from `poolguards.s` with `arm-linux-gnueabi-as` 2.45 and linked by `arm-linux-gnueabi-gcc` 15.2 (commands in the source; SHA-256 `67fdfaec1c79537cf9274a65f6f8c42d9f65a82d8beefce72cca13a7578e2eed` and `e5665c8c7d0fe30d9c155fda49775df64bee79d90abe6d105dea99c6e37c64e8`); `die` is an undefined import whose PLT stub ends in a computed jump, `sink` is hidden and returns. One function per condition of the literal-pool fall-through bound, each violating exactly one -- `cond_call` (the call is conditional), `labelled_word` (a branch targets the word), `halfword_read` (read a halfword at a time), `live_gap` (the gap is real code), `wide_gap` (the gap is wider than the padding allowance), `data_word` (the word is in a writable executable section), `returning_callee` (the callee provably returns and the pool's only load sits past a call, so the word after the second call is code) and `unproven_reader` (the pool's only reader sits past a call nothing proves returns) -- beside the bounded `bounded_call`, `pad_call` (one instruction of padding), `indirect_call` (`blx`), `two_pools` (two call-and-pool sites), `wide_literal` (a `vldr` doubleword), `ordered_loads` (the pool's load sits in a block after the call) and `junk_pointer` (the pool word spells a load of live code after a returning call, which stays), and `svc_junk`, where a data word after a non-returning `svc` spells a load of the returning call's fall-through and `return 5` must stay | each condition of the `funcboundflow` pool bound holds a fall-through on its own, in both byte orders, and a load decoded past a user operation witnesses nothing. `kuna-cli/tests/pool_fallthrough.rs`, `tests/stages/kuna-poolfallthru.xml` |
| `poolcase_thumb1_le32` | 1 KB static Thumb-1 (cortex-m0) little-endian ELF assembled from `poolcase_thumb1.s` with `arm-linux-gnueabihf-as` 2.40 and linked by `arm-linux-gnueabihf-ld -e _start --build-id=none` (SHA-256 `b9ef2e41c84e10a92dbc80ffda05837ab8c065e8805ab5c0e6450c6382e5a69f`); `dispatch` switches through libgcc's `__gnu_thumb1_case_uqi` (copied verbatim) and ends `blx r4` then `adds r0,r0,r5; adds r0,r0,#7; pop {r4,r5,pc}` | the helper returns past the case table after its `bl` (`add lr,r1; bx lr`), so the table bytes are no code; read as code, the table halfword `0x4808` spelled `ldr r0,[pc,#32]`, a load of the live `adds` after `blx r4`, and `funcboundflow` cut `dispatch` there and printed it `void`. `kuna-cli/tests/pool_fallthrough.rs` `a_case_table_after_a_call_is_no_code` requires `return (*a1)(..) + v2 + 7;` and no pool bound |
| `bejoin_unreach_eh_ppc32_O2`, `bejoin_unreach_eh_arm32_be_O2`, `bejoin_unreach_eh_arm32_be_O2_obj` | Built from `bejoin_unreach_eh.cc`: a 1.4 KB static PowerPC ELF (`clang++` 14 `--target=powerpc-linux-gnu -O2 -fno-pic -c`, linked by `powerpc-linux-gnu-gcc` 13.3 `-nostdlib -static -Wl,-e,_start -Wl,--build-id=none -Wl,--unresolved-symbols=ignore-all`; SHA-256 `18628e24d222caa2993b3757d9e1057db6670edda91afe29192864b05e176887`), and the 1.9 KB big-endian ARM object of `arm-none-eabi-g++` 10.3 `-mbig-endian -O2 -c` (`_obj`, SHA-256 `5e5dd4bbcb64a61f43e53acb34fb96eb5bc271bd28118e64731339ff283af0f1`) with the 1.7 KB static ELF `arm-none-eabi-gcc -mbig-endian -nostdlib -static -Wl,-e,_start -Wl,--build-id=none -Wl,-z,max-page-size=16 -Wl,--unresolved-symbols=ignore-all` links it into (SHA-256 `b6012a6ddb348b0f750dea4e576e96503283d46cbc5b18aea6f38cafcf24ed29`); `may_throw` and the C++ runtime stay unresolved. `hi` returns the high word of a 64-bit sum, `u_eh` calls it ahead of `__builtin_unreachable()` inside a `try`, and `c_hi` adds what it returns | The compilers lay the `catch` landing pad out right after `u_eh`'s call of `hi`, and it opens by comparing the exception selector the unwinder leaves in the second return register (`cmplwi 4,2`, `cmp r1,#1`). Read as a caller of the pair it proved `hi` 64 bits wide under `bejoin callers`, and `c_hi` returned `(int)((unsigned long long)hi(a0,a1,a2,a3) >> 0x20) + 1`. The pads come from the `.eh_frame` FDE's LSDA in `.gcc_except_table` (PowerPC) and from the `.ARM.exidx` entry's `.ARM.extab` data (ARM). `kuna-cli/tests/decompile_all_cli.rs` `bejoin_callers_ignore_code_a_call_does_not_return_to` requires every function to print as with `bejoin evidence` |
| `bejoin_unreach_hidden_ppc32_O2`, `bejoin_unreach_hidden_arm32_be_O2` | 2.2 KB static PowerPC ELF and 1.7 KB static ARM big-endian ELF built from `bejoin_unreach_hidden.c` with the local symbols discarded: `powerpc-linux-gnu-gcc` 13.3 `-O2 -freorder-blocks-and-partition -fno-toplevel-reorder -nostdlib -static -Wl,-e,_start -Wl,--build-id=none -Wl,-z,max-page-size=16 -Wl,-x` (SHA-256 `b4921f3c7586df64db3075e82107f7563548988e5fd1e0a39f0f44be6229d84f`) and `arm-linux-gnueabi-gcc` 11.4 `-mbig-endian -marm -O2 -fno-toplevel-reorder -nostdlib -static -Wl,-e,_start -Wl,--build-id=none -Wl,-z,max-page-size=16 -Wl,-x` (SHA-256 `f146e81c6bac940792dbc9cb954e836d4f80e9aea2c2cafdae6139c19d713fe0`); `hi_p`, `hi_t` and `hi_c` return the high word of a 64-bit sum, `u_ptr` and `u_tl` call `hi_p` and `hi_t` ahead of `__builtin_unreachable()`, each followed by a static function that only a pointer (`s_ptr`) or `t_tl`'s tail call (`s_tl`) reaches, `u_cold` calls `hi_c` the same way in its rare part, and `c_hi` adds what the three return | With the local symbols gone, the static function after each call lies inside the extent of the function before it, up to the next symbol, and no direct call marks its entry: its first instructions read its second argument (`add 3,3,4`, `add r0,r0,r1`, `stw 4,..`). On PowerPC the rare part `u_cold.cold` lost its symbol too, and the rare block the hot part enters follows its `bl hi_c` (`mr 3,4`). Read as a caller of the pair they proved `hi_p`, `hi_t` and (PowerPC) `hi_c` 64 bits wide under `bejoin callers`, and `c_hi` returned `(int)((unsigned long long)v1 >> 0x20) + ..`; each function's symbol states its size, which ends its extent before the static function and leaves the rare part in none. `kuna-cli/tests/decompile_all_cli.rs` `bejoin_callers_ignore_code_a_call_does_not_return_to` requires every function to print as with `bejoin evidence` |
| `ptrslot_gcc_O1_x86_64`, `ptrslot_gcc_O1_large_x86_64`, `ptrslot_clang_O1_x86_64`, `ptrslot_gcc_O1_i386` | 15-16 KB non-PIE x86-64 ELFs and a 1.9 KB static i386 ELF built from `ptrslot.c` (gcc 11.4 / clang 14): `gcc -O1 -fno-pie -no-pie -Wl,--section-start=.text=0x404140`, SHA-256 `5c55d254d111c1466bb1c54254430420c0a5685a60a5eb3602ce9cec331c18a6`; the same with `-mcmodel=large`, `a8d0ebb61a0d6f1596d479852227e6b7d3ede9471bc5557b6e3b22207ef6cc79`; `clang -O1 -fno-pie -no-pie -Wl,--section-start=.text=0x404140`, `24a7b813e34b5255c02a30397ea4b6d8914488e4f43e018df0b9e1dbfc679828`; `gcc -m32 -O1 -fno-pie -no-pie -nostdlib -static -Wl,-e,main -Wl,--section-start=.text=0x21414140 -Wl,--section-start=.rodata=0x21414300`, `238a83deb9c175f74765a95ae9f2f6ceec86f6761922264c9bdbe144544316a8`. `tbl` holds three function pointers and NULL; the text addresses are chosen so the first entry's bytes are printable (`26 42 40 00 ..` = `"&B@"` for gcc, `30 42 40 00 ..` for clang, and `@AA!KAA!VAA!` across the whole i386 table). `call` indexes the table, `pass` hands its address to `pick`, `keep` stores it; built with `-DPTRSLOT_HARNESS` the source supplies everything else and a `main` that prints what each does | a pointer-aligned slot holding an address of the image is never planted as `char[N]`, by the scalar-operand pass (x86-64, 3-character runs) or the string pass (i386): the functions print `&tbl[a0 * 8UL]`, `pick(tbl,a0)` and `*a0 = tbl` rather than `&"&B@"[a0 * 8UL]`, `pick("&B@",a0)` and `*a0 = "&B@"`. `kuna-cli/tests/pointer_table_strings.rs` compiles the x86-64 builds' printed functions with gcc and clang at -O0 and -O2 against the harness and checks they do what the binary does; `kuna_ptrslot`'s and `operand_refs`' unit tests read the slots directly |
| `widecodes_gcc_O1_x86_64`, `widecodes_gcc_O1_stripped_x86_64`, `widecodes_clang_O2_x86_64`, `widecodes_clang_O2_stripped_x86_64` | 14-16 KB x86-64 ELFs built from `widecodes.c` (gcc 11.4 / clang 14): `gcc -O1 -fno-pie -no-pie`, SHA-256 `fbfe82b3ec94e0c9fe3f6829b69b27f32737d0e3861ceb6e1ddef692625a159a`, and its `strip` copy, `d26974246079612a10d70a47d88d9c6991eec906019e2d61e9f8b1bc96d172c7`; `clang -O2` (PIE), `021d222bcdc6b87a52e6ed87ddaffc93a91b37ec10147fe58d3a797ed1f16973`, and its `strip` copy, `37bacb44912b9ae8bb403d1cde87f534ffd3184c07ace20ba3f39fe226b4af0e`. `codes` (`int {65, 66, 67, 68}`), `halves` (`short {104, 105, 106, 0}`), `mixed` (`int {65, 1000}`) and `L"hellow"` each begin with a one-character run; `go`, `go16`, `gomixed` and `wide` pass their addresses. `narrow` passes the literals `"x"` and `"y"` and `opened` passes `"x"` and an entry of `modes` (`{"w", "a", "ab"}`); both compilers lay `"x"`, `"w"` and `"a"` side by side (gcc `78 00 79 00 77 00 61 00`, clang `78 00 77 00 61 00`), and `"ab"` ends that run before it is long enough to read as a UTF-16 string. Built with `-DWIDECODES_HARNESS` the source supplies everything else and a `main` that prints what each stores | the scalar-operand pass plants no `char[2]` over an array of character codes (`sum(codes,a0)`, not `sum("A",a0)`; `lenw(&dat_402010)`, not `lenw("h")`) yet keeps the genuine literals (`pair("x","y")`, and `pair("x",v1)`, whose neighbour only a pointer slot of `modes` reaches); `mixed` is told apart only by its symbol, so the stripped builds still read it as `"A"`. `kuna-cli/tests/wide_element_strings.rs` compiles the unstripped builds' printed functions with gcc and clang at -O0 and -O2 against the harness and checks they do what the binary does, and checks the stripped builds' spellings; `operand_refs`' unit tests plant from all four builds directly |
| `widecodes_switch_clang_O2_x86_64`, `widecodes_tail_gcc_O2_x86_64` | 15-16 KB x86-64 ELFs: `widecodes_switch.c` built with `clang -O2` (PIE, clang 14), SHA-256 `0d8c61c4a0337c50bb32abb5e5cbbd49a83d822c9f928800746c7f66254952a4`, and `widecodes_tail.c` built with `gcc -O2 -fno-pie -no-pie` (gcc 11.4), `cc06617d37226acad1dc21a407689dbc8d3f1a8d9454e7a151fc1c4f2b17d0d2`. In the first, `usea` passes `"a"`, which the merged string section lays before `"b"` .. `"f"` (`61 00 62 00 63 00`), and only `name`'s lookup table reaches `"b"`: clang stores it at 0x2010 as 32-bit offsets from the table's start (`f4 ff ff ff` = `"a"`). In the second, `"A"` ends the string block at 0x402004 and `int t[3] = {66, 67, 68}` starts at 0x402008, so the bytes read `41 00 00 00 42 00 00 00` | the scalar-operand pass keeps both one-character literals (`settag("a")`, `sink("A")`): a relative table's entries count as pointers to `"b"`, and a symbol starting at the would-be second element makes it an object of its own. `kuna-cli/tests/wide_element_strings.rs` checks the spellings; `operand_refs`' unit tests read the table and plant from both |
| `widecodes_rec_gcc_O2_x86_64`, `widecodes_overread_clang_O2_stripped_x86_64` | 14-16 KB x86-64 PIE ELFs: `widecodes_rec.c` built with `gcc -O2` (gcc 11.4), SHA-256 `f3880b0b4e674423b109d68cb06ac8ff4afb3501b32885cf2e7ae0837748057d`, and `widecodes_overread_a.c` with `widecodes_overread_b.c` built with `clang -O2` (clang 14) and stripped, `5e9a21a6ed0cae4ebb1cb9d507a90a2c4bc7757b3d9b571cec0475d4764db79a`. In the first, `struct rec r = {8, 12, L"hellow"}` at 0x2020: the ints read as offsets from the struct point at the wide string's "h" and "e", and `usename` passes `r.name` (0x2028). In the second, `name`'s seven-entry lookup table at 0x2014 ends right where `L"Pest"` starts, and `'P'` (0x50) read as an eighth offset lands on `L"word"[1]`, the neighbour of the `L"word"` that `use3` passes | neither is taken for a relative table that holds the wide string's second unit, so `usename` prints `sink(0x2028)` and `use3` an address, not `"h"` or `"w"`: a 4-byte run never consults such a table, and a table read stops at a small positive character code. `kuna-cli/tests/wide_element_strings.rs` checks the spellings; `operand_refs`' unit tests read both |
| `widestr32_gcc_O2_x86_64`, `widestr32_gcc_O2_stripped_x86_64`, `widestr32_clang_O2_x86_64`, `widestr32_clang_O2_stripped_x86_64`, `widestr32_aarch64_O2.o`, `widestr32_arm32_O2.o`, `widestr32_mips32_be_O2` | Built from `widestr32.c` (gcc 11.4, clang 14, mipsel-linux-gnu-gcc 10.3): `gcc -O2 -fno-pie -no-pie`, SHA-256 `d8a3f11ea15ac5390c560de01e6e1bd0afacbf54297d81b758ca0534776026a9`, and its `strip` copy, `c13d242d355ca9f2002e354b4b04303096a014dcd7ff05fc10facbce9a359c22`; `clang -O2` (PIE), `f9a44a6016957a30af85ae9d2256c8276a3211dc7b5f19ea5fd30a5af2466da2`, and its `strip` copy, `e0d10de41b060216e3eb63cf95a1170b6a21b62e4212bf3b6debc5a607331eac`; `clang --target=aarch64-linux-gnu -O2 -c`, `bd501d33d770f862d5cb0cd353e08f86eef442a8015f89b143aa442479cea928`; `clang --target=armv7-linux-gnueabihf -O2 -c`, `a9c1d1d2def710eac6a97ea51ada47f013ac965af598be264b04c02fe37d5b18`; `mipsel-linux-gnu-gcc -O2 -EB -nostdlib -static -Wl,-e,main` (big-endian), `88412d416334acbad94b98710165a828333545cf3d50b2b4e247bc3be4445feb`. `wide`, `wide32`, `ornull`, `suffix` and `first` pass `L"hellow"`, `U"char32-text"`, `L"(NULL)"`, `L"xbind"` and its merged tail `L"bind"`, and `L"first-msg"` to the image's own hash functions; `pick` reads `L"first-msg"` or `L"second-msg"` from the pointer table `msgs` and `row` a row of `rows` (`L"alpha"`, `L"bravo"`) at a computed index; `table` and `weekly` pass `codes` (`int {72, 101, 108, 108, 111, 0}`, which spells "Hello") and `weeks` (`int {52, 53, ..}`) to `sum`; `code` is a switch that compilers turn into a lookup table of character codes (`h e l p z 0 q`), which clang lays out right before `L"hellow"` and names nothing. Built with `-DWIDESTR32_HARNESS` the source supplies everything else and a `main` that prints what each stores | `option widestrings32` plants a `wchar4[N]` at each literal an operand or a pointer slot names, so the calls print `hashw(L"hellow")` rather than `hashw(0x402004)`, while `codes`, `weeks`, `rows` and the switch table keep their names or addresses: declared objects are never planted, an address code adds a computed index to (`rows`, the switch table) never, a two-character run never; stripped, the operand at `codes` plants it as `L"Hello"`. In the clang build the operand at `L"hellow"` starts the literal inside the run `L"qhellow"`; `L"second-msg"`, which follows `L"first-msg"`, is reached only through clang's table of relative offsets, whose entries back it. In the objects their `.rodata.str4.4` backs every literal; in the MIPS image, whose code builds addresses with `lui`/`addiu`, only the two literals `msgs` holds are planted. `tests/stages/kuna-widestrings32.xml` decompiles the gcc build with the option off and on and the clang build with it on; `kuna-cli/tests/wide_string32_literals.rs` compiles the unstripped x86-64 builds' printed functions with gcc and clang at -O0 and -O2 against the harness and checks the other builds' spellings; `kuna_widestrings32`'s unit tests plant from the builds directly |
| `widestr32_tables_gcc_O2_stripped`, `widestr32_tables_gcc_O2_nopie_stripped`, `widestr32_tables_gcc_O0_stripped`, `widestr32_tables_clang_O2_stripped` | Built from `widestr32_tables.c` (gcc 11.4, clang 14) and `strip`ped: `gcc -O2` (PIE), SHA-256 `7c2b503bb84f8c76a9ca2b4c722ac314eace2c0a825030c5a59e047bf30380f4`; `gcc -O2 -fno-pie -no-pie`, `f97dbf239d74fe9ec4f0b446ac035c8e2b3dbe7a4e453b3a1d23f9e47e85ffad`; `gcc -O0`, `d3ec0c18cc79a1272501c084c4077f26ea8ff1db9fe2a4fff90cc112932487a8`; `clang -O2`, `0a87a160358f56074bf704fbc8b712a4c53ed8ae60c78ac441e0d681389a286f`. Five `int` tables of character codes that run on past their zero, each read past it: `passed` (`{97, 98, 99, 100, 101, 0, 7, 8}`) passed whole to `sum`, `spilled` indexed through a pointer the -O0 build keeps on the stack, `inner` indexed by `idx` and passed from its third element, `peeled` walked by a loop whose first element gcc peels, and `keys` (`{'q', 'w', 'e', 'r', 't', 'y', 0, 'z', 'x', 27}`) held by the struct `s`, indexed by `pick` and passed to `sum`; `control` passes the literal `L"control"` | `option widestrings32` plants none of the tables: what follows `passed`, `spilled`, `peeled` and `keys` after their zero is a character code that opens no zero-terminated printable run, and `inner` also holds a table base; `L"control"`, followed by the format string `printf`'s operand names, is planted. `kuna-cli/tests/wide_string32_literals.rs` checks every build by default and with `operand_refs` off (`--mode reliable --option widestrings32 on`); `kuna_widestrings32`'s unit tests take each rule apart on the PIE build |
| `widestr32_named_gcc_O2_stripped`, `widestr32_named_gcc_O0_stripped`, `widestr32_named_clang_O2_nopie_stripped` | Built from `widestr32_named.c` (gcc 11.4, clang 14) and `strip`ped: `gcc -O2` (PIE), SHA-256 `c10687103e9c10b88d73b506aa604399b91ddd6f102544bbbc977e06d6f8af82`; `gcc -O0`, `1912436c9f3659163264fad2636be3b5e4e42de45fa1d1111971cbb23d0d4538`; `clang -O2 -fno-pie -no-pie`, `5b488bcc67708945696d795f9190cec8eefdd464c4ecd0ddd43b83fb1fff99aa`. `tbl` (`{97, 98, 99, 100, 101, 0, 7, 8}`) is passed whole by `use` and from `&tbl[6]` by `tail`; `k` is a struct whose `int codes[6]` end in a zero, followed by `count` (5), which `show` is passed; `control` passes `L"control"` | `option widestrings32` plants neither table although something names the element after each zero: a follower that only an operand or a data slot names must open a string, the next literal, and 7 and 5 do not; `L"control"` is planted. `kuna-cli/tests/wide_string32_literals.rs` checks every build by default and with `operand_refs` off |
| `widestr32_fields_gcc_O2_nopie_stripped`, `widestr32_fields_gcc_O2_stripped`, `widestr32_fields_clang_O2_nopie_stripped`, `widestr32_fields_clang_O2_stripped` | Built from `widestr32_fields.c` (gcc 11.4, clang 14) and `strip`ped: `gcc -O2 -fno-pie -no-pie`, SHA-256 `d45df1317f298b0e733ab98628f1c02a604f3b8842e324046a5a0fb2ac5993ea`; `gcc -O2` (PIE), `a9e7898277136714960e7d34d0b0a62bb49e51840c7a235a4a86a2d66070df98`; `clang -O2 -fno-pie -no-pie`, `5ce3324fc28a22797230560d8006a39de1eb12b9e7de7b410d9cc2d5e5213e31`; `clang -O2`, `5528764e7245102a5cc05e098006f07e83678a3957d2572aff3482f42a9a853d`. Three structs whose `int codes[6]` (`{97, 98, 99, 100, 101, 0}`) are followed by a field the code names: `kd`'s negative `delta`, passed by `showd`; `kp`'s string pointer `name` (`0x402039` in the non-PIE builds, whose bytes read `"9 @"`), passed by `showp`; and `kj`'s bounds `-3840, -3900`, which read as offsets back into the code, `lo` passed by `showd`; `control` passes `L"control"` | `option widestrings32` plants none of the structs: a follower that only an operand or a data slot names must open a string (a zero-terminated wide run, or a narrow string of four characters or more), and -5, a pointer and -3840 do not; `L"control"` is planted. `kuna-cli/tests/wide_string32_literals.rs` checks every build by default and with `operand_refs` off |
| `storealias_gcc_O0_x86_64`, `storealias_gcc_O2_x86_64`, `storealias_clang_O2_x86_64` | 21-26 KB non-PIE x86-64 ELFs built from `storealias_x86_64.c` (`gcc -O0 -fno-pie -no-pie`, SHA-256 `75161a9ded2d05c7d64001d87f88954c06e34f303c90a2e73f78b039a9eb10f7`; `gcc -O2 -fno-pie -no-pie`, `04010027866b855b363d06470bb55186c74d82f02c5bf66840c89e3a35d583e2`; `clang -O2 -fno-vectorize -fno-slp-vectorize -fno-unroll-loops -fno-pie -no-pie`, `17fc90520caf5e1ebcd6f1f84a78a30caa617f192dd8dd7163f2b69fc9285eb8`; Ubuntu gcc 11.4.0, Ubuntu clang 14.0.0); functions store a parameter, a constant or a value used once to an `int`, `short`, `unsigned char` or `long` global, store through a pointer that may point at it (an `int`, a `char` into the `int`, one on a branch, several in a loop) and read the global back (`s_`), read the global before such a store and use the value after it (`l_`), store to the global and then through the pointer before a call (`w_`), read the global, store through the pointer and store the value plus one (`w_inc`), or load through the pointer and then store to the global (`r_order`), on a branch (`r_cond`), on two branches to two globals (`r_two`) or in a loop (`r_loop`), or store to the global and then load through the pointer: in a loop (`e_after`), before a call (`e_call`), on a branch that stores again before a call (`e_reg`, and `w_dead`/`w_dead2` storing again to the same global), or before a return block that -O0 shares with another path (`w_epi`); `w_big` and `w_big2` store to twelve globals and make 120 pointer stores before storing to `gk`, more than heritage guards; the harness aims every pointer at the global itself; the clang build does not unroll loops, since an unrolled loop overwrites a store the next load reads (#825) | `option indexaliasguard global`: the load after the pointer store prints as the global (`return gi >> 4;`, not `a0 * 3 >> 4` or `0`), a value read before the store keeps its own variable (`v1 = gi; *a0 = a1; return v1;`, not `return gi;`), the store to the global stays in front of the pointer store (`gi = a0; *a1 = a2; touch();`), the increment uses the value read before the pointer store (`v1 = gi; *a0 = a1; gi = v1 + 1;`, not `gi += 1;`), and the pointer load stays in front of the global store (`v1 = *a0; gi = a1; return v1;`), also when that store is on a branch or in a loop (`v1 = *a0; if (a2) gi = a1; return v1 + a2;`, not `return *a0 + a2;`), and a store to the global stays in front of a pointer load before a call (`gi = a0; v1 = *a1; touch();`, not `v1 = *a1; gi = a0; touch();`) and before a shared return block (`gi = a2; return *a1;`), while `w_big`'s `gk` keeps the `load` output. `kuna-cli/tests/store_alias.rs` compiles the printed functions of all three builds with gcc and clang at -O0 and -O2, with every global declared as in the source, and checks they print what the binary prints (`w_dead` and `w_dead2` from the -O2 builds only: at -O0 their first store is lost, #825); `tests/stages/kuna-storealias.xml` decompiles the gcc -O2 and -O0 builds at `load` and at the default |
| `globalloadguard_gcc_O0_x86_64`, `globalloadguard_gcc_O2_x86_64`, `globalloadguard_clang_O2_x86_64` | 16 KB non-PIE x86-64 ELFs built from `globalloadguard_x86_64.c` (`gcc -O0 -fno-pie -no-pie`, SHA-256 `814e74510d6d9b8b13ddd6521e7aba113ac057507ba0bff1e5a69cd3ffd44c03`; `gcc -O2 -fno-pie -no-pie`, `d293d5794671f8f0e6c82269d9f6dd1b1537d639827d55e7f2d6e0e61ccd0943`; `clang -O2 -fno-pie -no-pie`, `0b635c54340c181ebaa16e24395bda379540533d9ab995bb57cf9a2b5051c102`; Ubuntu gcc 11.4.0, clang 14.0.0); each function stores to an `int`, `short`, `unsigned char` or `long` global, loads through a pointer and stores to the global again: in a loop (`d_loop`, `d_index`, `d_two`, `d_iter`, `d_pre`, `d_inc`, `d_while`), on a branch (`d_branch`, `d_short`, `d_byte`, `d_long`, `d_cond`, `d_sel`), with the second store computed from the first (`d_phi`), in a straight line returning what was loaded (`d_load`, `d_twice`), or storing the loaded value to the global after a store to another global (`d_mv`); `main` aims every pointer at the global | a store to a global that a pointer load may read is kept when the global is stored again after the load (`option indexaliasguard global`): `d_loop` prints `gi = v1; v4 += *a0; gi = v2;` in its loop where `load` printed no store at all, and `d_load` prints `gi = a0; v1 = *a1; gi = a2; return v1;` where `load` printed `gi = a2; return *a1;`. `tests/stages/kuna-globalloadguard.xml` pins the spellings; `kuna-cli/tests/global_load_guard.rs` compiles the printed functions of each build with gcc and clang at -O0 and -O2 and runs them against `main` |
| `msvcsig_protos_i386.exe` | 2 KB PE32/i386 assembled from `msvcsig_protos_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (the `pe32.inc` writer plus a `.data` section, as the issue ships it) (`nasm -f bin -I . -o msvcsig_protos_i386.exe msvcsig_protos_i386.asm`, nasm 2.15.05, SHA-256 `9d694bc7e699c08cf048a63e896a5786e8efb13cceac669e93c0ef43ea689c9c`; the clean-room repro of Noelo-Lab/kuna#990) | four MSVC-mangled imports from `arr.dll` called through the IAT: a `__thiscall` member, a `__thiscall` copy constructor, a `__cdecl` free function and a `__cdecl` function returning a class by value and taking one by value. `tests/stages/kuna-msvcsig.xml` pins `msvcsig` off (no `this`, the copy constructor swallowing the next call's pushes) and on (`Arr::IsValid(a0)`, `Arr::Arr((Arr *)&v1,a2)`, `MakeStack(a1)` with its hidden return pointer typed), with `msvcbyval` off; `tests/stages/kuna-msvcbyval.xml` pins `msvcbyval` off (`MakeStack(a1)`) and on (`Arr::Arr((Arr *)&v1,a1); MakeStack(a0,v1,a1,a2);`) |
| `msvcbyval_i386.exe` | 2 KB PE32/i386 assembled from `msvcbyval_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o msvcbyval_i386.exe msvcbyval_i386.asm`, nasm 2.15.05, SHA-256 `3149c000de8f4a19bd261983c337e22043c6ef7980f943b883ce01668f9fce13`; clean-room, for Noelo-Lab/kuna#990) | four functions calling MSVC `__cdecl` imports from `arr.dll` that take a class by value: `Wide` copy-constructs an 8-byte `Pair` into a slot reserved with `sub esp,8` for `Join(Pair, Pair &)` (`add esp,0xc`); `Late` defers `Note(1)`'s pop into `MakeStack`'s `add esp,0x14`; `Folded` has no frame pointer and its `add esp,0x14` also releases the local `MakeStack` returns into; `Fresh` passes `GetArr()` by value, `GetArr` returning straight into the slot through its hidden pointer. `tests/stages/kuna-msvcbyval.xml` pins `msvcbyval` off (`Join()`, `MakeStack(a1)`) and on (`Join(v1,a0)`, `MakeStack(a0,v1,a1,a2)`), and both cleanups that over-state `MakeStack`'s arguments declined in both passes |
| `hostpop_pe_i386.exe` | 1.5 KB PE32/i386 assembled from `hostpop_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o hostpop_pe_i386.exe hostpop_pe_i386.asm`, nasm 2.15.05, SHA-256 `0c86b7c70e02e490ac55d1427339e6c7c957f2b446b918a9812f766ab60bde85`; clean-room, for Noelo-Lab/kuna#2119 and #2120) | MSVC 8 `/O2` shapes whose calls pop their own arguments. `nested`@`0x401000` pushes `outer8`'s last three arguments, then calls `inner` (`ret 4`), whose result is `outer8`'s fifth argument (`ret 0x20`); `point_in`@`0x4010b0` calls `lookup` (`ret 8`, reads only its first argument) and then reads its own `x` and `y`. `opaque`@`0x401150` jumps through a pointer to a `ret 8` body; `joined`@`0x401160` calls it on one path only, so the paths meet level only if it popped its 8 bytes. `delphi`@`0x4011a0` calls a stub that jumps through a pointer (`hook`@`0x401190`), then pushes a continuation and `ret`s to it before its `ret 8`, as Delphi's try/finally exit does; `after`@`0x4011c0` calls it and then reads its own argument. `kuna-ghidra/tests/ghidra_sim_e2e.rs` (`ghidra_sim_x86_callee_pops_come_from_the_host`) serves `inner`/`outer8` with Ghidra's unlocked default prototype and `lookup` with a locked one-parameter one, each with the extrapop Ghidra's purge analysis records; `ghidra_sim_x86_host_pops_yield_to_the_callee_and_the_caller` serves `inner`, `opaque` and `delphi` (locked with its two parameters) wrong pops |
| `msvcbyval_ce_i386.exe` | 2 KB PE32/i386 assembled from `msvcbyval_ce_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o msvcbyval_ce_i386.exe msvcbyval_ce_i386.asm`, nasm 2.15.05, SHA-256 `971491843291ab9b8364e3b417638ba70109bf65d6f2965feb33715787875da0`; clean-room, for the Noelo-Lab/kuna#990 review) | fifteen functions whose cleanup or reservation must not be read as a by-value class size: a `pop ecx;pop ecx` cleanup (0x401000), `sub esp` padding above a class-last argument (0x401130), dead `push ecx` locals above the arguments (0x4011e0), an ebp local released by the cleanup (0x401040/0x401150), a frameless `push ecx` local whose address goes to `Fill` and that the cleanup releases (0x401210), and a cleanup split as `add esp,8; add esp,4` (0x401240) -- all declined; plus the cases that stay sized (an 8-byte class after a 4-byte slot, `Take4(5,v1)` at 0x401190; `Put(v1,v2)` from a 6-byte class at 0x4010f0, `Take3(5,v1)` at 0x401110, `__thiscall` with a live `ecx` at 0x401090, a loop at 0x4010c0, a plain 8-byte struct `Take(*a0,5)` at 0x401260). `tests/stages/kuna-msvcbyval.xml` asserts the declines (`Sink()`, `Take3(5)`, shift8's four-parameter signature, `Take(*a1,a1[1],v1)`, `Take(*a0,a0[1],5)`) and the sized `Take4(5,v1)`, `Put(v1,v2)` and `Take(*a0,5)` |
| `repframecopy_pe_i386.exe` | 2 KB PE32/i386 assembled from `repframecopy_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o repframecopy_pe_i386.exe repframecopy_pe_i386.asm`, nasm 2.15.05, SHA-256 `b528a5e27e823b98cee7b8ff80d7ad7c8d3152c489565ed4a11ef58c07996527`; clean-room, for Noelo-Lab/kuna#1562) | `rep movsd` copies with a constant count: a frame-pointer caller copying `*src` into a local and the local into the outgoing area for `fill8(r, b)` (0x401070), a `__stdcall` passing its own by-value parameter on (0x401130), the entry passing a global table by value (0x401180); and the moves left as loops: a 32-dword by-value copy (0x4010b0), a global-to-pointer copy (0x4010d0), a by-value copy of a local a `rep stosd` zeroed (0x4010f0) and of one an indexed loop filled (0x401150); after the entry, big_draw (0x401240) calls paint3(a, b, 3) before a 32-dword by-value copy, shift_pass (0x401270) shifts nine slots at the stack pointer down one with an overlapping copy, and the register-argument (Delphi-convention) callers d_virtual (0x401300), d_ptr (0x401340) and d_direct (0x401370) copy a record into a bottom-of-frame local before a virtual call or a call to reg_sum that reads no stack. `tests/stages/kuna-repframecopy.xml` pins the calls' arguments, the eight loops and that no call after the Delphi-style locals gains a stack argument; `tests/stages/kuna-calleeargs.xml` pins `calleeargs` off (`paint3()`) and on (`paint3(a0,a1,3)`) on big_draw |
| `calleepopslot_i386.exe` | 2 KB PE32/i386 assembled from `calleepopslot_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o calleepopslot_i386.exe calleepopslot_i386.asm`, nasm 2.15.05, SHA-256 `2d782f1038a19f141788b1d4ae7b9d0a82faadacc1fdbeaa718369d25e0ef192`; the clean-room repro of Noelo-Lab/kuna#991) | one function calling three MSVC-mangled imports from `arr.dll`: `Note` (`__cdecl`), `Load` (`__cdecl`, returns a class in a slot pushed with `push ecx`) and `Arr::operator=` (`__thiscall`, `ret 8`, pops the hidden return pointer and that slot). `tests/stages/kuna-calleepopslot.xml` pins `calleepopslot` off (`Load` credited with popping the slot, `v1 = &v1;`, `operator=()` with no arguments) and on (`operator=(v1)`, both `Note` calls with their arguments) |
| `calleepopframe_pe_i386.exe` | 2 KB PE32/i386 assembled from `calleepopframe_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o calleepopframe_pe_i386.exe calleepopframe_pe_i386.asm`, nasm 2.15.05, SHA-256 `1e9832ca6127bb305ad72c0a37dd343a33f5b5bbbf9f6194ef636a68d562c9d0`; the clean-room repro of Noelo-Lab/kuna#1029) | one GCC-style fixed-frame function (arguments written with `mov [esp+k]`) taking `path` and `folder`: `memset` through a `jmp [msvcrt!memset]` thunk, then `RegOpenKeyExA` filling a key slot, `RegQueryValueExA` forwarding `folder`, and `RegCloseKey` on both paths, each advapi32 call followed by the `sub esp,n` that re-reserves what it popped. `tests/stages/kuna-calleepopframe.xml` pins `calleepopframe` off (one parameter, `RegCloseKey(v5)` on the size buffer) and on (`RegQueryValueExA(v3,a1,0,0,v1,v4)`, `RegCloseKey(v3)`); `pe_iat`'s unit test reads `memset` as its only C runtime import |
| `declaredpop_pe_i386.exe` | 2.0 KB PE32/i386 assembled from `declaredpop_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o declaredpop_pe_i386.exe declaredpop_pe_i386.asm`, nasm 2.15.05, SHA-256 `c6b6d2912e370c95fbfda619bbef789fd572ca2d2f04794846ada9d86d371e2f`; clean-room) | a declared `__stdcall` import whose pop the stack solver gets as an exact equation, in a function with guessed pops. `launch` (0x401000) is the MSVC shape of setuptools' cli-32.exe launcher: `GetModuleFileNameA`, a `strlen` taken as a pointer difference, then a `__cdecl` helper whose pop and stack reads cannot be read off its code. `tests/stages/kuna-declaredpop.xml` checks `GetModuleFileNameA(NULL,Filename,0x100)` and `sub_401080(Filename,0)` |
| `popmix_pe_i386.exe` | 2 KB PE32/i386 assembled from `popmix_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o popmix_pe_i386.exe popmix_pe_i386.asm`, nasm 2.15.05, SHA-256 `3b14649311006c9c467561add9b98546a3f98e8790bcaa6dbf16bb188bcdc8f0`; clean-room) | undeclared C runtime imports beside a declared `__stdcall` one, in a function with guessed pops. `pick` (0x401000) calls `srand(GetTickCount())`, `memset` and an internal helper that takes its character in EBX and whose pop cannot be read off its code, then `RegOpenKeyExA`, `RegQueryValueExA` and `RegCloseKey`, takes two inline `strlen`s as pointer differences, and calls `rand` twice through EBX; `srand`, `rand`, `memset`, `strcat` and `puts` come from `msvcr80.dll`. `tests/stages/kuna-popmix.xml` checks `srand(GetTickCount())` and the name buffer at `stack - 0x164` |
| `popmix_gcc_pe_i386.exe` | 2 KB PE32/i386 assembled from `popmix_gcc_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o popmix_gcc_pe_i386.exe popmix_gcc_pe_i386.asm`, nasm 2.15.05, SHA-256 `9f0a9817af3c1294a664a28a025cd47240385b64c949481b0b08f979437fb917`; clean-room) | a GCC frame that calls an undeclared C runtime import and an image function whose declaration states a pop its code contradicts. `emit` (0x401000) calls `localeconv` through a thunk and `conv` (0x401080, `__cdecl`, a plain `ret`) on one path, then `mix` (0x4010a0, whose pop cannot be read off its code) and `puts` with an ESP-relative buffer after the join; `localeconv` and `puts` come from `msvcrt.dll`. `tests/stages/kuna-popmix-gcc.xml` declares `conv` as `mbrtowc` and checks the buffer at `stack - 0x1c` |
| `popmix_near_pe_i386.exe` | 2 KB PE32/i386 assembled from `popmix_near_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o popmix_near_pe_i386.exe popmix_near_pe_i386.asm`, nasm 2.15.05, SHA-256 `404769f062f993922afef273961f687ad0492c09c2d61761d524032fadb7453c`; clean-room) | near misses of the `__cdecl` binding of C runtime imports. `emit` (0x401000) is `popmix_gcc_pe_i386.asm`'s, except that it calls `localeconv` through EAX loaded from the import's slot; `fls` (0x4010b0) addresses its frame from ESP and calls `msvcr90.dll`'s `___fls_getvalue@4`, which pops its argument, then `puts` with a stack buffer; `member` (0x4010e0) does the same with a `__thiscall` member `msvcp60.dll` exports by ordinal 100. `tests/stages/kuna-popmix-near.xml` declares `conv` as `mbrtowc` and checks every buffer at `stack - 0x1c` |
| `thunkpop_pe_i386.exe` | 2 KB PE32/i386 assembled from `thunkpop_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o thunkpop_pe_i386.exe thunkpop_pe_i386.asm`, nasm 2.15.05, SHA-256 `a2b55e680524ace39e0ec12b82a594aba80ce4d7b1c246df3bb582a6125fa8a3`; the clean-room repro of Noelo-Lab/kuna#2119) | the MSVC `/O2` shape of a `__stdcall` export `point_in(id, x, y)` (0x401000): on its error path it calls `SetLastError` through the thunk `jmp [__imp_SetLastError]` (0x4010c0); otherwise, inside `EnterCriticalSection`/`LeaveCriticalSection`, it calls `lookup` (0x4010a0), which reads one argument and pops two (`ret 8`), and compares `x` and `y` with SSE loads in a loop. Live Ghidra 12.1.2 types `lookup` as `FUN_004010a0(uint param_1)` with a purge of 8; `integrations/ghidra/live-smoke/kuna_vs_stock.py` with `KUNA_SMOKE_FUNCTIONS=FUN_00401000` then shows whether kuna reads `x` and `y` as `param_2` and `param_3`. The simulated wire of `kuna-ghidra/tests` does not reproduce the shape: with the same prototypes it keeps `lookup`'s pop with or without the thunk's |
| `slotreg_pe_i386.exe` | 2 KB PE32/i386 assembled from `slotreg_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o slotreg_pe_i386.exe slotreg_pe_i386.asm`, nasm 2.15.05, SHA-256 `b7926e9ca4faf686e18e352742f960714765bb90282bd9a1682284f121dd190b`; clean-room) | imports called through a register loaded from their IAT slot, as MSVC /O2 calls an import it uses more than once: `prot` (0x401000) calls VirtualProtect through ESI twice, `close_all` (0x401040) CloseHandle through EDI in a loop, `free_two` (0x401070) msvcrt's `__cdecl` free through ESI twice with one `add esp,8`, `note_two` (0x401090) an undeclared import, and `short_push` (0x4010b0) pushes two of VirtualProtect's four arguments. `tests/stages/kuna-slotdeindirect.xml` pins the declared calls and the two that keep their own arguments |
| `slotreg_pe_x86_64.exe` | 2 KB PE32+/x86-64 assembled from `slotreg_pe_x86_64.asm`, which inlines a PE32+ header and closes its sections with `pe32_data_end.inc` (`nasm -f bin -I . -o slotreg_pe_x86_64.exe slotreg_pe_x86_64.asm`, nasm 2.15.05, SHA-256 `4e67702a849d26b2a3791aa4ab05157e23e58994adb1b9fd9fd7733d20a1e979`; clean-room) | `prot` (0x140001000) is zig cc -O2's code for two VirtualProtect calls through RBX, `write_two` (0x140001050) calls WriteFile through RBX twice with its fifth argument at `[rsp+0x20]`, and `note_two` (0x1400010b0) calls an undeclared import through RBX. `tests/stages/kuna-slotdeindirect.xml` pins the declared calls and the undeclared one |
| `cxx_alloc_x86_64` | built from `cxx_alloc_x86_64.cc` against `libcxx_alloc_x86_64_stub.so` (from `cxx_alloc_x86_64_stub.c`, not committed) with the recipe in the source's header (`zig cc`/`zig c++ -target x86_64-linux-gnu.2.38 -O1`, then `llvm-objcopy --strip-debug`; Homebrew zig, clang/LLD 21.1.8 per `.comment`; zig 0.16.0's own clang/LLD 21.1.0 rebuilds every section but `.comment` byte-identically), SHA-256 `a4e0e7293439f3db0c4fb27f957d95243523257309092d18a2c9a618c6abc897` | x86-64 ELF executable, 4408 bytes; the .dynsym imports _Znwm, _ZdlPvm, _Znam and _ZdaPv through the PLT; make (0x1001600) calls `new`, drop (0x1001630) tail-calls the sized `delete`, make_array (0x1001650) tail-calls the overflow-checked `new[]` and drop_array (0x1001670) tail-calls `delete[]`; read by `kuna-cli/tests/cxx_allocation_operators.rs` and `tests/stages/kuna-cxxalloc.xml` |
| `cxx_alloc_pe_i386.exe` | 2 KB PE32/i386 assembled from `cxx_alloc_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o cxx_alloc_pe_i386.exe cxx_alloc_pe_i386.asm`, nasm 2.15.05, SHA-256 `417e0e6fd66d8be70862c822d1a665f3f1d97e5bb83f1c62ac797a928d0025e6`; clean-room) | a MinGW-style fixed frame (arguments written with `mov [esp+k]`) that imports _Znwj, _Znaj, _ZdlPvj and _ZdaPv from libstdc++-6.dll through `jmp [iat]` thunks: 0x401000 is `t = new char[n]; copy3(t, a, n); r = cmp3(t, b, n); delete[] t;` and 0x401050 is `v = new Node; fill2(v, x); delete v;` with the sized `delete`, copy3, cmp3 and fill2 being defined in the image. `tests/stages/kuna-cxxalloc.xml` pins every argument; read as `__stdcall`, each operator would pop its own argument and move every later `[esp+k]` by 4 |
| `msvcretlock_i386.exe` | 2 KB PE32/i386 assembled from `msvcretlock_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o msvcretlock_i386.exe msvcretlock_i386.asm`, nasm 2.15.05, SHA-256 `3be963669843d164a2627115d1c74229cbaef655c99e4d13cd5c73fe26a9d7ea`; clean-room) | one function calling three MSVC-mangled imports from `arr.dll`: `void Arr::Reset()` (`__thiscall`, explicit `void`), the default constructor `Arr::Arr()` (`__thiscall`, no return type in its name) and `Use(Arr *)`. Reset and the constructor share one C signature and Reset's IAT slot comes first. `decompile_cli.rs` checks the constructor's returned `this` is still what Reset, Use and the return read |
| `x87intrinsic_i386.obj` | 1,271-byte VC8 COFF object from `x87intrinsic_i386.c` (`cl /O2 /c`, Visual C++ 2005 SP1, SHA-256 `74c7a2d5715e20cc6ed7431a499eb556248189f7bdb9c9e5f514e42bfa1fb4bf`); its only externs are the `__CI*` intrinsics and `__fltused` | `x87intrinsics` (`tests/stages/kuna-x87intrinsics.xml`): `_polar` calls `__CIcos`, `__CIsin` and `__CIsqrt` with their operand in `ST0`, and `_angles` calls `__CIatan2`, `__CIpow` and `__CIfmod` with `y` in `ST1` and `x` in `ST0`; each intrinsic is bound by name to its x87 model |
| `x87import_pe_i386.exe` | 2 KB PE32/i386 assembled from `x87import_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o x87import_pe_i386.exe x87import_pe_i386.asm`, nasm 2.15.05, SHA-256 `5d246aa8228a74cb0fe6c058f31a49cdb4e09818ed5a56dae3fba45bf04f119a`; clean-room) | `x87intrinsics` (`tests/stages/kuna-x87intrinsics.xml`): `spin` calls `Sleep(1)` from `kernel32.dll` and then `_CIcos`, imported from `msvcr90.dll` through a `jmp` thunk, on a value it loads into `ST0`; the intrinsic keeps its x87 model instead of the C runtime's `__cdecl`, which would read its operand off the caller's stack |
| `calleereginputs_pe_i386.exe` | 2 KB PE32/i386 assembled from `calleereginputs_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o calleereginputs_pe_i386.exe calleereginputs_pe_i386.asm`, nasm 2.15.05, SHA-256 `e41adaf4445b8f6acc21fa9ec82a2c587af7027e1b9f78eabfbcc23293d43442`; clean-room) | `calleereginputs` (`tests/stages/kuna-calleereginputs.xml`): calls to callees that read ECX (and EDX) where the caller's own data flow does not show the register is an argument. `forward` (0x401050) passes its own `this` to the `__thiscall` `obj_set` without touching ECX; `inherited` (0x401060) loads ECX from an ESI it never set; `reload` (0x4010f0) pushes p for a `__cdecl` call and loads the pushed slot back as the next call's `this`; `drift` (0x401090) calls the import `FooBar(3)` and a `ret 8` callee whose pop the stack solver can only guess, then constructs a local; `fastcaller` (0x4010c0) passes ECX and EDX to a `__fastcall` callee; `partial` (0x401130) calls `low_word`, which sets CX before it copies all of ECX, after a call that clobbers ECX. Off, no call has a register operand; the default keeps every stack argument and adds ECX (and EDX), and `low_word` takes no register |
| `calleeregpushedx_pe_i386.exe` | 2 KB PE32/i386 assembled from `calleeregpushedx_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o calleeregpushedx_pe_i386.exe calleeregpushedx_pe_i386.asm`, nasm 2.15.05, SHA-256 `2489dad299013b05b0d68b676d850b7b40dd5649643e18c26617a5ea0095a9fd`; clean-room) | `calleereginputs custom` (`kuna-cli/tests/calleereginputs_custom.rs`, `tests/cli/calleereginputs-custom-keeps-an-edx-pushed-for-an-import.json`): `openkey` (0x401000) reads an object in ESI and pushes its incoming EDX as the subkey argument of `RegOpenKeyA` from `advapi32.dll` (no built-in prototype), behind a `push ecx` slot whose address is the result argument; both calls in the entry (0x401020) set ESI and EDX. `custom` leaves `openkey` as `on` prints it, `RegOpenKeyA(v1,a1,&v2)`, rather than giving it an ESI-only model that prints `RegOpenKeyA(v1)` |
| `sharedpush_pe_i386.exe` | 2 KB PE32/i386 assembled from `sharedpush_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o sharedpush_pe_i386.exe sharedpush_pe_i386.asm`, nasm 2.15.05, SHA-256 `cf98271e880ad08c776cbb91f0960f9dd567db7ae92cda5404f6bdc14215b3cf`; clean-room) | `sharedpush` (`tests/stages/kuna-sharedpush.xml`): one push above a branch feeds a call on each arm. `pick` (0x401000) pushes 0x14 for `malloc` from `msvcrt.dll` or an internal wrapper, then the result for `free` or another wrapper; `cases` (0x401040) pushes i in a loop for `toupper` through the import table or `tolower` through a register; `rejoin` (0x401080) calls `Note` from `note.dll` after `malloc` on one path, on the slot `malloc` took; `guarded` (0x4010a0) runs a control-flow guard check (target in `ECX`) and the guarded call on the slot `free` takes on the other arm; `deeper` (0x401100) pushes 3 above the shared 0x14 for `Note`, one slot deeper than `malloc`'s argument; `outer` (0x401120) pushes p once for `free` and for the second argument of `pair` (0x401150), whose first is the result of `guard_nop`. Every wrapper and `tolower` take their push; `Note`, the guard check and `guard_nop` do not |
| `sharedpush_regparm_pe_i386.exe` | 2 KB PE32/i386 assembled from `sharedpush_regparm_pe_i386.asm` with the `pe32_data.inc`/`pe32_data_end.inc` image writer (`nasm -f bin -I . -o sharedpush_regparm_pe_i386.exe sharedpush_regparm_pe_i386.asm`, nasm 2.15.05, SHA-256 `fc75f41370ce535c36ad8edefecdd3197903df7f48d8a9173805f43b23d459b8`; clean-room) | `sharedpush` (`tests/stages/kuna-sharedpush-regparm.xml`): the shape of wine's `MSVCRT_longjmp`. `longjmp_like` (0x401060) calls `IsBadReadPtr` from `kernel32.dll`, re-reserves the outgoing area with `push edx; push edx`, then calls `local_unwind` (0x401000, arguments in `EAX`/`EDX`/`ECX`, declared by the test with three stack parameters) on one arm and a one-argument `__stdcall` callee through `jmp->unwind` on the other, which must not take the padding slot; `declared_ok` (0x401040) pushes p above a branch for `stack_free` (0x401030, reads its stack argument) and a call through a register, which both take it; `declared_this` (0x4010f0) does the same for `this_free` (0x4010e0), a `__thiscall` member that reads `ECX` and takes p on the stack, declared by the test with `this` as a stack parameter |
| `thiscall_pe_i386.exe`, `thiscall_pe_i386_c.obj` | 2,560-byte stripped PE32/i386 with no imports (SHA-256 `2916e70de9a08c6ebd54e0af969e041fc93b624b55070f777bd20cfc65d38b83`), linked with `lld-link` from `thiscall_pe_i386_c.obj` and the `jmp` stub in `thiscall_pe_i386.s` (recipe in the `.s`); the object is 1,797-byte VC8 COFF from `thiscall_pe_i386.cpp` (`cl /O2 /c`, Visual C++ 2005 SP1, SHA-256 `650ee644b93b7666702410fa5178106dc82c9f720fe8ed776a7b94bb195930ca`) | `calleereginputs` (`tests/stages/kuna-calleereginputs.xml`): `use` (`0x401040`) constructs a local `B` (`B::B` at `0x401020`, `this` = `&buf`) and calls `V::len2` on a local `V` through the stub at `0x4010a8`; off, the constructor is handed `v`'s fields and the method nothing; on, each call takes its `this` |
| `kernel_bugtable_x86_64.ko` | 7.9 KB Linux x86-64 kernel module (`ET_REL`) built against a 7.3 kernel (`CONFIG_DEBUG_BUGVERBOSE`, relative pointers, the 16-byte `bug_entry` with a format field) from `kernel_bugtable_x86_64.c` (recipe in the file: `make -C /lib/modules/$(uname -r)/build M=$PWD modules`, then `strip --strip-debug`; built with Gentoo GCC 15.3.0 against a `7.3.0-rc7-00253-gd398b041a17b-dirty` tree, so it reproduces byte-for-byte only from that tree; SHA-256 `dab4daa681b95baafa76aa2e54de1667846ce0f89c746e87568ed06dfb058efb`): `kwarn_check` (`.text+0x10`) has one `WARN_ON` (`ud2` at `.text+0x35`, flags `0x901`, line 9) and one `BUG_ON` (`ud2` at `.text+0x4a`, flags `0`, line 11), both named in `__bug_table` with six `R_X86_64_PC32` relocations; the undefined `__fentry__` and `__x86_return_thunk` are `NOTYPE UND` | the `__bug_table` reader (`kernelbug`, always on; `tests/stages/kuna-kernelbug.xml`): the WARN prints `__WARN("kwarn_bugsite.c",9)` and falls through, the BUG prints `BUG()` and ends the path, and the undefined profiling hook and return thunk take their cspec call-fixups |
| `embedded_blobs_x86_64.so` | 3.2 KB stripped x86-64 shared object built from `embedded_blobs_x86_64.c` (recipe in the file: `clang -O2 -fcf-protection=full -c`, `ld.lld -shared`, `llvm-strip`; clang and LLD 22.1.8, also byte-identical from clang and LLD 21, SHA-256 `1765fc8fc7b63f252ca8d84e23001f43da58e4a202514a5bd523b8e98ffd0dd2`): six `.rodata` arrays, each returned with its size by one function. Five are whole files: a 1x1 PNG at `0x3c0` (69 bytes, `get_logo`), a 3x2 GIF at `0x410` (47, `get_icon`), an 8x8 JPEG at `0x440` (331, `get_photo`), a two-entry zip at `0x590` (297, `get_archive`) and a gzip at `0x6c0` (86, `get_packed`). `broken` at `0x720` is the PNG without its `IEND` chunk (`get_broken`). The image and archive bytes were generated for this fixture (Pillow, Info-ZIP, gzip) | the embedded-file scan (`blobs`; `tests/stages/kuna-blobs.xml`, `kuna-cli/tests/blobs_cli.rs`): `kuna blobs` lists the five files with exact lengths and owners and not `broken`; by default each getter returns `png_3c0`, `gif_410`, `jpeg_440`, `zip_590`, `gzip_6c0`, and `get_broken` returns `0x720` |
| `zextarg_x86_64` | Built from `zextarg_x86_64.c` with `gcc -O2` (gcc 11.4, PIE, not stripped), SHA-256 `d8c1aebc1a8a4ea4f1090af3d51e3e11b8d5362c010a8174a078d48ffc0dba3e`. `zext_arg` passes a 32-bit `int` (an arithmetic shift reads it signed) to `sinkl(long)` after `mov edi,edi`; `sext_arg` passes one after `movsxd rdi,edi` | the int-wide trimmed-argument cast (`p9_emit/kuna_truncarg.rs`): under `decompile-all`'s callee-first statement that `sinkl` reads all of `rdi`, `zext_arg` prints `sinkl((unsigned int)v)` and `sext_arg` keeps `sinkl((long)v)`. `tests/cli/zero-extended-int-argument-keeps-its-extension.json` pins it |
| `go116_stackabi_x86_64` | 836 KB stripped linux/amd64 Go executable built from `go116_stackabi.go` (as `main.go` in a module whose `go.mod` reads `module f` / `go 1.16`) with go1.16.15 (`CGO_ENABLED=0 go build -trimpath -ldflags='-s -w -buildid=' .`; reproduces byte-for-byte, SHA-256 `2710d616ec833e26918ec678b31992bf93908999622c7b89e62ed9a67cebc2f7`), the last release whose amd64 calls pass every argument on the stack. Its build-info blob is the pointer form | the Go stack-ABI default (`kuna-cli/tests/go_stack_abi.rs`): `main.main` prints `main.add3(dat_4c8048,2,7);`, not `main.add3();`, and reads no goroutine register |
| `tailcallee_fwd_aarch64` | project-authored AArch64 ELF from `tailcallee_fwd_aarch64.c` (`clang --target=aarch64-linux-gnu -O2 -nostdlib -ffreestanding -static -fuse-ld=lld -Wl,-e,forward -Wl,--build-id=none`, symbols kept, 1.3 KB): `forward`@`0x21015c` is `ldr x8,[x3]; cbz x8,L; b target`, a tail call to `target`@`0x21012c` that passes its five argument registers through untouched | `protoorder` tail callees on a narrowed batch (`kuna-cli/tests/tail_callee_batch_cli.rs`): `decompile-all --addr 0x21015c` and `decompile --json` print `target(a0,a1,a2,a3,a4)`; with `protoorder off`, `target()` |
| `calltable_x86_64` | project-authored stripped x86-64 ELF from `calltable_x86_64.s` (`as` + `ld`, `strip -s`; binutils 2.38): `sw`@`0x401030` switches through a 3-case table whose first case (`0x401040`, `push rbp; mov rbp,rsp`) a prologue scan takes for a function; `disp`@`0x401060` calls through an unchecked table of the functions `fa`@`0x401070` and `fb`@`0x401080`, which runs on into the table of `sw2`@`0x4010c0` (cases `0x4010ce`, `0x4010d4`); `usw`@`0x401090` jumps through an unchecked table of its own 16-aligned labels `0x4010a0` and `0x4010b0` | `calltable` (`kuna-cli/tests/call_table_cli.rs`): with the option `fa`/`fb` are functions and the case, the labels and `sw2`'s cases are not; without it only the case is a function |
| `casecode_i386` | project-authored stripped static i386 ELF, 1.5 KB, from `casecode_i386.s` by the command in its header (zig 0.16.0), SHA-256 `5c447416ceabdd7ad0590b175402b689e4fa743f83eb2b40095ae1f7f6dc7810`: 24 called functions share an opening pair, and so do ten entries only the gap walk finds: a block that a case branches to (`0x11315`), one that a word of data names too (`0x1131f`), two functions that a case tail-calls (`0x11350`, `0x1135b`), two functions behind a call that never returns, with and without padding (`0x11380`, `0x113a8`), one that a case tail-calls after a callee took its arguments off (`0x113fb`) and three that a dispatcher tail-calls through a table (`0x11450`, `0x11470`, `0x11490`) | `calltable` (`kuna-cli/tests/call_table_cli.rs`): `0x11315` is not a function, the other nine are |
| `calltable_split_x86_64` | project-authored stripped x86-64 ELF from `calltable_split_x86_64_ops.c`, `calltable_split_x86_64_bsw.c` and `calltable_split_x86_64_sw.c`, in that order (`gcc -O2 -fno-pie -no-pie -fno-asynchronous-unwind-tables -fcf-protection=none -nostdlib -static`, then `strip -s`; gcc 11.4, binutils 2.38): `run`@`0x401070` calls through the unchecked table `ops` of `h0`@`0x401050`, `h1`..`h3`, which runs on into the table of `bsw`@`0x401120`, a switch reached only through `h0` (cases `0x401138`, `0x401150`, `0x401160`..`0x4011b0`); `sw`@`0x401250` jumps through its 8-case table (cases `0x401268`, `0x401280`, `0x401290`..`0x4012e0`), which runs on into `ftab`, a table of `fa`..`ff`, which the entry calls directly | `calltable` (`kuna-cli/tests/call_table_cli.rs`): `h0` is a function, no case of `bsw` is, and no case of `bsw` or `sw` is reached by a call in `kuna xrefs` |
| `checked_arith_x86_64` | built from `checked_arith_x86_64.c` (`zig cc -target x86_64-linux-musl -O0 -g0 -fsanitize=signed-integer-overflow -fsanitize-trap=signed-integer-overflow -nostdlib -static -o checked_arith_x86_64 checked_arith_x86_64.c`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`), SHA-256 `c3c29be0302075b35f81baa12014b205547deaea549244735241550f84f6308e` | static x86-64 ELF, 1440 bytes, no imports; readelf -s: scale at 0x1001200 (60 bytes) and _start at 0x1001240; scale checks its multiply and its add with `seto` and traps with `ud1`, so its C calls SCARRY4 and invalidInstructionException; read by `kuna-cli/tests/project_unit_calls.rs` |
| `widestore_x86_64.so` | built from `widestore_x86_64.s` by the commands in it (LLVM 22.1.2, LLD 21.1.8), SHA-256 `d85906b7381d7c948987baba6fc1a982c25192f5aeee8def8201aa964e4ada61` | linked x86-64 shared object, 5.6 KB; readelf -s: clear_words at 0x10000, clear_range at 0x10010, store_twice at 0x10030, store_once at 0x10040. 16-byte stores through a pointer: of zero at an offset, of zero in a loop that steps the pointer, and of an `aesenc` result once and twice; read by `kuna-cli/tests/stack_struct.rs` |
| `plain_immediate_x86_64.so` | built from `plain_immediate_x86_64.s` by the commands in it (LLVM 22.1.2, LLD 21.1.8), SHA-256 `9b1cf4d61590b3ef71f512c83be5d21bc20606d5e4a61414706837db8b816639` | linked x86-64 shared object, 5.6 KB, no relocations; readelf -s: callback at 0x10000, keep at 0x10010, keep_tag at 0x10020, keep_number at 0x10030, keep_callback at 0x10040. `keep_tag` and `keep_number` pass the plain numbers 0x10000 and 0x10010 to `keep`, and `keep_callback` passes `callback`'s address, formed by a `lea`; read by `kuna-cli/tests/project_unit_calls.rs` |
| `request_order_x86_64` | built from `request_order_x86_64.c` (`zig cc -target x86_64-linux-musl -O1 -g0 -fno-sanitize=undefined -nostdlib -static -o request_order_x86_64 request_order_x86_64.c`, then `llvm-objcopy --strip-debug request_order_x86_64`, zig 0.16.0 with clang/LLD 21.1.8; a rebuild differs only in `.comment`), SHA-256 `d0136247e422b9d6dcb1f607f7fb869a9d9b2eac7898ed33790a3762d66dd6d7` | static x86-64 ELF, 1864 bytes, no imports; readelf -s: take at 0x1001290 (18 bytes), forward at 0x10012b0 (15), twice at 0x10012c0 (26), both at 0x10012e0 (34), _start at 0x1001310; `forward` tail-calls `take`, so deciding it states `take`'s prototype for the functions decided after it, and `twice` calls `take` and goes on, so decided first only its own body types its argument; read by `kuna-console/tests/verify_forgetdecompiles.rs`, where `twice` decided after `forward` takes `take`'s structure and, after `kuna_forget_decompiles` and `forget_minted`, states what it stated first |
| `restart_struct_twice_a64` | assembled and linked from `restart_struct_twice_a64.s` by the commands in its header (binutils 2.44: `aarch64-linux-musl-as`, then `aarch64-linux-musl-ld -static -Ttext=0x36a20 --build-id=none -z max-page-size=0x1000 -z norelro`), which give the same bytes every time, SHA-256 `ac6bb3a67d9526d5d7f1925d0f7493b1bca427ab61e7b65db779fb62f59ef426` | static AArch64 ELF, 3952 bytes, no imports; readelf -s: PredictorSetupEncode at 0x36a20 (496 bytes, libtiff 4.5's, gcc 12 -O2, from the corpus libtiff.so.6.0.2), _start at 0x36c10, sum_fields at 0x36c20 (28); PredictorSetupEncode is decompiled with a restart to recover its switch, and the pass the restart discards measures another layout than the one its parameter is typed with; sum_fields reads three fields of its parameter and writes a fourth, so a project export mints its structure after PredictorSetupEncode's; read by `kuna-cli/tests/decompile_project_cli.rs` (jobs_project_names_synthesized_structs_as_the_serial_export_does), where a `--jobs` export numbers both structures as the serial export does |
| `pseudo_names_x86_64` | built from `pseudo_names_x86_64.c` (`zig cc -target x86_64-linux-musl -O0 -g0 -fno-sanitize=undefined -nostdlib -static -o pseudo_names_x86_64 pseudo_names_x86_64.c`, then `llvm-objcopy --strip-debug pseudo_names_x86_64`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`), SHA-256 `e3c106a62bbabc12939612f4d9d3dbb3ac8112e6542a1e09baa9e1587c9ca944` | static x86-64 ELF, 1536 bytes, no imports; readelf -s: undecodable at 0x1001240 (22 bytes), nan_bits at 0x1001260, inf_bits at 0x1001270, _start at 0x1001280; undecodable holds the byte 0x06 (`push es`, which 64-bit mode removed), so its C calls halt_baddata(); nan_bits and inf_bits read a NaN and an infinity from `.rodata`; read by `kuna-cli/tests/project_unit_calls.rs` |
| `plt_import_x86_64` | built from `plt_import_x86_64.c`, linked against a stub library built from `plt_import_x86_64_stub.c` (`zig cc -target x86_64-linux-musl -O0 -g0 -nostdlib -shared -fPIC -o libplt_import_stub.so plt_import_x86_64_stub.c`, then `zig cc -target x86_64-linux-musl -O0 -g0 -fno-sanitize=undefined -nostdlib -o plt_import_x86_64 plt_import_x86_64.c -L. -lplt_import_stub` and `llvm-objcopy --strip-debug plt_import_x86_64`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`, which names the clang and LLD build; only the program is committed), SHA-256 `e2a3d05f8a66905271dac7f861faf30e91955596ec1cad6e2ac13173775644a3` | dynamic x86-64 ELF, 2864 bytes, one import; readelf -s: main at 0x1001380, _start at 0x10013b0 (its own: it exits with a syscall); `main` calls `strfry`, which no prototype table lists, through its PLT stub at 0x10013e0, which jumps through the GOT slot 0x10024f8 (`R_X86_64_JUMP_SLOT strfry`); exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `plt_import_aarch64` | built from `plt_import_aarch64.c`, linked against a stub library built from `plt_import_aarch64_stub.c` (`aarch64-linux-musl-gcc -O0 -g0 -nostdlib -shared -fPIC -o libplt_import_stub.so plt_import_aarch64_stub.c`, then `aarch64-linux-musl-gcc -O0 -g0 -nostdlib -no-pie -Wl,-z,max-page-size=4096 -o plt_import_aarch64 plt_import_aarch64.c -L. -lplt_import_stub` and `aarch64-linux-musl-strip --strip-debug plt_import_aarch64`, GCC 14.2.0 with GNU ld 2.44; only the program is committed), SHA-256 `ff2dd2675afd2875700ea2405beac22c5da28a25696279cbd855669d0c609cc7` | dynamic AArch64 ELF, 6288 bytes, one import; readelf -s: main at 0x4002f0, _start at 0x400318 (its own: it exits with a syscall); `main` calls `strfry`, which no prototype table lists, through its PLT entry at 0x4002e0 (`adrp x16; ldr x17, [x16]; add x16, x16, #0x0; br x17`), which jumps through the GOT slot 0x402000 (`R_AARCH64_JUMP_SLOT strfry`); exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `plt_import_aarch64_bti_pac` | the same program and stub library as `plt_import_aarch64`, linked with `aarch64-linux-musl-gcc -O0 -g0 -mbranch-protection=standard -nostdlib -no-pie -Wl,-z,max-page-size=4096 -Wl,-z,pac-plt -o plt_import_aarch64_bti_pac plt_import_aarch64.c -L. -lplt_import_stub` and `aarch64-linux-musl-strip --strip-debug plt_import_aarch64_bti_pac` (GCC 14.2.0 with GNU ld 2.44), SHA-256 `d3d3f4e16ea089d558fc4b2fb09931c22cda3318ebcfbe12c4a027b343e380db` | dynamic AArch64 ELF, 6416 bytes, one import, `readelf -n`: "AArch64 feature: BTI, PAC"; main at 0x400388, _start at 0x4003b8; `strfry`'s PLT entry at 0x400370 is GNU ld's BTI and PAC form, `bti c; adrp x16; ldr x17, [x16]; add x16, x16, #0x0; autia1716; br x17`, through the GOT slot 0x402000 (`R_AARCH64_JUMP_SLOT strfry`); exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `plt_import_aarch64_lld_pauth` | the same program and stub library as `plt_import_aarch64`, built for the `aarch64-linux-pauthtest` target (clang 22.1.2, so each object carries the PAuth ABI note) and linked by lld (`zig ld.lld`, LLD 21.1.8) with `-z pac-plt`; the exact commands are in `plt_import_aarch64.c`; a rebuild is byte-identical, SHA-256 `aca6c59a4d7c8a5327949887476bd088730785b2780e9c70575012f577087a61` | dynamic AArch64 ELF, 2960 bytes, one import; readelf -s: main at 0x201394, _start at 0x2013d0; `strfry`'s PLT entry at 0x201440 is lld's PAuth ABI form, `adrp x16; ldr x17, [x16, #0x550]; add x16, x16, #0x550; braa x17, x16; nop; nop`, through the GOT slot 0x203550 (`R_AARCH64_JUMP_SLOT strfry`); no `bti c` and no `autia1716`, and a nonzero slot offset; exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `plt_shaped_aarch64` | built from `plt_shaped_aarch64.c` by the command in its first comment (`zig cc -target aarch64-linux-musl -O0 -g0 -ffreestanding -fno-sanitize=undefined -nostdlib -static -no-pie -Wl,-z,max-page-size=4096 -o plt_shaped_aarch64 plt_shaped_aarch64.c`, run in this directory, zig 0.16.0 with clang/LLD 21.1; a rebuild is byte-identical), SHA-256 `a24d933f582a416d9e0db8ad4919cabdf59f5dc7b60e53fe30fd78ef1a26757c` | static AArch64 ELF, 1744 bytes, no dynamic section and no import; readelf -s: `plt_shaped` at 0x100122c is a PLT entry's four instructions (`adrp x16; ldr x17, [x16, #0x2b0]; add x16, x16, #0x2b0; br x17`) through `slot`, a pointer in `.data`; `main` (0x1001254) calls it with an argument; `project_unit_calls` requires `plt_shaped(KUNA_ANY_ARGS)`: no import is bound to it, but kuna cannot read where `slot` points, so its jump forwards what its caller passed |
| `jump_stubs_x86_64` | built from `jump_stubs_x86_64.c` (`zig cc -target x86_64-linux-musl -O0 -g0 -fno-sanitize=undefined -nostdlib -static -o jump_stubs_x86_64 jump_stubs_x86_64.c`, then `llvm-objcopy --strip-debug jump_stubs_x86_64`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`, which names the clang and LLD build), SHA-256 `0a490277c94fea00c16c70ddd350edaf37a152bbc5c9183f3fb6bc8a035e5f3c` | static x86-64 ELF, 1736 bytes, no imports; readelf -s: ibt_stub at 0x1001240 (`endbr64; jmp *slot`), bnd_stub at 0x100124a (`endbr64; bnd jmp *slot`, GNU ld's `.plt.sec` form), plain_stub at 0x1001255 (`jmp *slot`), main at 0x1001280, which passes each stub two arguments, _start at 0x10012e0; `slot` is initialised statically, so only the stubs read it; exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `got_import_x86_64` | built from `got_import_x86_64.c`, linked against a stub library built from `got_import_x86_64_stub.c` (`zig cc -target x86_64-linux-musl -O0 -g0 -nostdlib -shared -fPIC -o libgot_import_stub.so got_import_x86_64_stub.c`, then `zig cc -target x86_64-linux-musl -O0 -g0 -fno-plt -fno-sanitize=undefined -nostdlib -o got_import_x86_64 got_import_x86_64.c -L. -lgot_import_stub` and `llvm-objcopy --strip-debug got_import_x86_64`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`, which names the clang and LLD build; only the program is committed), SHA-256 `2fd2b33307be0d4449daec566216901c63023bd223d5c410935711e135147ec5` | dynamic x86-64 ELF, 2752 bytes, two imports; readelf -s: main at 0x10013d0, _start at 0x10013f0 (its own: it spins after the call); `_start` passes `main` to `__libc_start_main` with `call *0x10ef(%rip)`, through the slot at 0x10024f0 (`R_X86_64_GLOB_DAT __libc_start_main`), as glibc's crt1.o does, and `main` returns 1 more than `got_value` returns, called with `call *0x1103(%rip)`, through the slot at 0x10024e8 (`R_X86_64_GLOB_DAT got_value`); no prototype table lists either import; exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `twotype_global_x86_64` | built from `twotype_global_x86_64.c` (`zig cc -target x86_64-linux-musl -O2 -g0 -nostdlib -fno-sanitize=undefined -o twotype_global_x86_64 twotype_global_x86_64.c`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`, which names the clang and LLD build), SHA-256 `85b47780e327a5c51de2a99cd1161bd6518ee854031e9c703873596de4755057` | static x86-64 ELF, 1744 bytes; readelf -s: `quarter` at 0x1001290, `scaled` at 0x10012b0, `set_mode` at 0x10012c0, `main` at 0x10012d0, `_start` at 0x10012f0 (its own: it spins after the call), and the two-byte global `mode` at 0x1002302; `quarter` divides `mode` as a signed `short` (it tests the sign before it shifts), while `scaled` shifts it as an `unsigned short` and `set_mode` stores one, so the functions read one global at two types; exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |
| `twotype_bytes_x86_64` | built from `twotype_bytes_x86_64.c` (`zig cc -target x86_64-linux-musl -O2 -g0 -nostdlib -fno-sanitize=undefined -o twotype_bytes_x86_64 twotype_bytes_x86_64.c`, zig 0.16.0 with clang/LLD 21.1; a rebuild differs only in `.comment`, which names the clang and LLD build), SHA-256 `c007de002f3ebbc753152ecd679bfd5af484174b7f2b2bc7830dd3c58123b382` | static x86-64 ELF, 2448 bytes; readelf -s: `doubled` at 0x1001360, `bits` at 0x1001380, `set_bits` at 0x10013a0, `set_handler` at 0x10013b0, `fire` at 0x10013c0, `armed` at 0x10013e0, `tag` at 0x1001400, `twice` at 0x1001420, `main` at 0x1001430, `_start` at 0x1001490 (its own: it spins after the call), the four-byte global `level` at 0x10024c4 and the eight-byte global `handler` at 0x10024c8; `doubled` adds `level` as a `float`, while `bits` divides the `unsigned int` of its bits and `set_bits` stores one; `fire` calls through `handler`, while `set_handler` stores it as an integer, `armed` compares it with zero and `tag` shifts it, so the functions read each global at two types C does not let alias; exercised by `project_unit_calls` (`kuna-cli/tests/project_unit_calls.rs`) |

Provenance: `fauxware`, `cet_pie_x86_64`, `stripped_dynamic_x86_64` copied
verbatim from `bs-artifacts/binaries/` (`fauxware`, `debug_symbol`,
`debug_symbol_mod_stripped` respectively). `cpp_mangled_x86_64` was built locally
with `g++ -O0 -no-pie -fno-pic` from a tiny `namespace foo { struct Bar { void
baz(int); }; } void foo::Bar::baz(int){...} int main(){...}` source.
`entry_selectors_x86_64.o` is project-authored synthetic assembly under the
repository's Apache-2.0 license. It is reproducible with
`as --64 -o entry_selectors_a_x86_64.o entry_selectors_a_x86_64.s`, the matching
command for `entry_selectors_b_x86_64.s`, then
`ld -r -o entry_selectors_x86_64.o entry_selectors_a_x86_64.o
entry_selectors_b_x86_64.o`; the two intermediate objects are not retained.
`et_rel_status_arm.o` and `et_rel_status_aarch64.o` are project-authored
synthetic assembly under the repository's Apache-2.0 license. Regenerate them
with `arm-linux-gnueabi-as -o et_rel_status_arm.o et_rel_status_arm.s` and
`aarch64-linux-gnu-as -o et_rel_status_aarch64.o et_rel_status_aarch64.s`.
`et_rel_calls_sparc.o` is authored the same way; regenerate it with
`sparc64-linux-gnu-as -32 -Av8 -o et_rel_calls_sparc.o et_rel_calls_sparc.s`.
These two committed objects provide the end-to-end ARM/AArch64 status-return
proof. In-memory relocation and layout tests cover the complete supported
ARM/AArch64/PowerPC64/SPARC and generic-width matrix, REL/RELA addends, both byte
orders, local and external targets, interworking, bounds/range/alignment errors,
missing TOCs, malformed encodings, and bounded diagnostic aggregation; no
proprietary object is part of the regression suite.
`armv4t_thumb_pe.exe` is project-authored synthetic assembly under the same
license. Regenerate it with `clang --target=thumbv4t-windows-msvc -c
armv4t_thumb_pe.s -o armv4t_thumb_pe.obj`, then `lld-link /machine:arm
/entry:entry /subsystem:native /nodefaultlib /timestamp:0
/out:armv4t_thumb_pe.exe armv4t_thumb_pe.obj`, and finally change the PE COFF
Machine field from ARMNT (`0x01c4`) to THUMB (`0x01c2`); the intermediate object
is not retained. The four instruction bytes are independently authored and the
fixture contains no vendor input.
The ARM input-context CLI regressions also generate small ELF and THUMB COFF
images in memory from project-authored instruction bytes using `object::write`
(`kuna-cli/tests/common/arm_images.rs`, same Apache-2.0 license). Their mapping
symbols deliberately exercise conflicting and mixed ARM/Thumb metadata;
generated files are scratch artifacts and are not repository fixtures.
`cpp_noreturn_x86_64`: `g++ -O0 -no-pie -fno-pic -o cpp_noreturn_x86_64
cpp_noreturn_x86_64.cpp` (source vendored alongside) — a `fail()` that tail-calls
`std::terminate()` plus a `throw` (→ `__cxa_throw`); both are mangled no-return
`.dynsym` imports the demangle pass renames, so they verify the address-resolved
no-return commit. `cppproto_x86_64` (24408 bytes, source vendored alongside as
`cppproto_x86_64.cpp`): `g++ -O0 -g -no-pie -fno-pic -o cppproto_x86_64
cppproto_x86_64.cpp`. `-O0` keeps every member function out of line (so each
definition DIE really does carry only `DW_AT_specification`), `-g` keeps
`.debug_info`, and `-no-pie` fixes the VMAs pinned above.
`cppsig_x86_64.so` (source vendored alongside as `cppsig_x86_64.cpp`): `g++ -O0
-shared -fPIC -fno-inline -o cppsig_x86_64.so cppsig_x86_64.cpp` then `strip
--strip-all cppsig_x86_64.so`. A SHARED library so the mangled names survive in
`.dynsym`, `--strip-all` so nothing else does, and `-fno-inline` so every body
stays reachable and distinct. `sig::combine` deliberately calls no member
function: an intra-library call to an exported member emits a PLT stub carrying
the same mangled name, and `load function <name>` would then resolve to the stub.
`itaniumrtti_x86_64.so` (source vendored alongside as `itaniumrtti_x86_64.cpp`):
`g++ -O0 -g0 -fPIC -shared -fvisibility=hidden -fvisibility-inlines-hidden -o
itaniumrtti_x86_64.so itaniumrtti_x86_64.cpp` then `strip --strip-all
itaniumrtti_x86_64.so`. A SHARED library so `.rela.dyn` keeps the undefined
`_ZTVN10__cxxabiv1*_type_infoE` relocations that anchor the whole recovery,
`-fvisibility=hidden` so no class method leaks into `.dynsym` (the two `probe_*`
entry points carry an explicit `visibility("default")` attribute), and
`--strip-all` so nothing else survives. Addresses are NOT pinned: the tests
assert on recovered NAMES, which is what the feature produces.

`rdtsc_zero_extend_x86_64` (4664 bytes, source vendored alongside as
`rdtsc_zero_extend_x86_64.s`): `as -o rdtsc_zero_extend_x86_64.o
rdtsc_zero_extend_x86_64.s && ld -o rdtsc_zero_extend_x86_64
rdtsc_zero_extend_x86_64.o`. The one function seeds nonzero upper halves in
RAX/RDX, executes `RDTSC`, and recombines EDX:EAX, so correct x86-64 lifting
reduces its return value to exactly `rdtsc()`.

`eh_lsda_x86_64` (14744 bytes, source vendored alongside as
`eh_lsda_x86_64.cpp`): `g++ -O1 -no-pie -fno-pic -fexceptions -o eh_lsda_x86_64
eh_lsda_x86_64.cpp` then `strip eh_lsda_x86_64` (drops `.symtab`; keeps
`.eh_frame` + `.gcc_except_table`). The source is a `guarded()` with a
`try { may_throw(x); } catch (const std::runtime_error&) {...} catch (int) {...}`
over an out-of-line throwing helper — `-fexceptions` (default for C++) emits the
`zPLR`-augmented FDEs whose `L` char points each FDE at an LSDA in
`.gcc_except_table`, and the `catch` blocks become the landing pads. `-no-pie`
keeps the landing-pad VMAs fixed/deterministic for the pinned test consts; `-O1`
keeps it small (14 KB) while still emitting all four landing pads. The landing
pads (`0x4012bf`/`0x4012e2`/`0x401352`/`0x401366`) were decoded by hand from the
`.gcc_except_table` call-site tables and cross-checked against `objdump -d`
(every one is an `endbr64`) and `readelf --debug-dump=frames` (the FDE LSDA
augmentation-data pointers `8c 21 40 00`=`0x40218c`, `98 21 40 00`=`0x402198`).
**Pin the landing-pad VMAs as test consts.** `dwarf_stripped_x86_64`: `cc -g -O0 -no-pie -fno-pic t.c -o x` then
`objcopy --wildcard --strip-symbol='*' x dwarf_stripped_x86_64` (empties the symbol
table, keeps `.debug_*` — so DWARF is the sole name source; `t.c` = three funcs
`add_values`/`compute`/`main`). `switchtab_x86_64`: `gcc -O1 -no-pie -fno-pic s.c`
with a `switch(argc){case 0..7}`. `rust_hello_x86_64`: built with rustc 1.90.0
(`1159e78c4 2025-09-14`, x86_64-unknown-linux-gnu) as a freestanding `#![no_std]`
`#![no_main]` binary —
`rustc -C panic=abort -C opt-level=1 -C codegen-units=1 --target x86_64-unknown-linux-gnu -C link-args=-nostartfiles tiny.rs -o rust_hello_x86_64`
where `tiny.rs` defines a `#[panic_handler]`, a `#[no_mangle] black_box`, a
`mod m { #[inline(never)] pub fn rusty_helper(x:u64)->u64 {…} }`, and a
`#[no_mangle] _start`. The `#![no_std]` form keeps it tiny (2576 bytes, kept
**un**stripped so the Rust-mangled symbol survives) while still emitting the
`rustc version` `.comment` record and a `_ZN…17h<hex>E` symbol.

`rust_scalarpair_x86_64` (2088 bytes, source vendored alongside as
`rust_scalarpair_x86_64.rs`): built with the same rustc 1.90.0 as
`rust_hello_x86_64` —
`rustc -C opt-level=2 -C panic=abort -C relocation-model=static -C link-args=-nostartfiles --edition 2021 rust_scalarpair_x86_64.rs -o rust_scalarpair_x86_64`.
`-C relocation-model=static` is load-bearing twice: it makes `cons`'s call to
`prod` a **direct** `e8 rel32` (a PIE cdylib routes it through the GOT, which no
`<bytechunk>` can reproduce) and it fixes the VMAs, so the stage testcase can
embed the bytes at their real addresses. `_start` reads a `static mut` through
`read_volatile` and stores the result through `write_volatile`, which is the
cheapest way to stop `-C opt-level=2` from constant-folding the whole program
away — without it the linker emits a two-byte `jmp .` and nothing else.

`rust_clobber_pair_x86_64` (1800 bytes, source vendored alongside as
`rust_clobber_pair_x86_64.rs`): same rustc 1.90.0 and the same
`-C relocation-model=static` reason as `rust_scalarpair_x86_64` — a direct
`e8 rel32` call and fixed VMAs, so the stage testcase can embed the bytes. Both
functions are `global_asm!` with explicit `.type`/`.size` directives, without
which the linker emits them as zero-sized `NOTYPE` symbols and kuna does not see
them as functions at all.

`dwarfvariants_x86_64` (10560 bytes, source vendored alongside as
`dwarfvariants_x86_64.rs`): built with the same rustc 1.90.0 as the fixtures
above but with **debug info on**, which is the whole point --
`rustc -C opt-level=1 -C debuginfo=2 -C relocation-model=static -C panic=abort
-C link-arg=-nostartfiles -C link-arg=-static dwarfvariants_x86_64.rs -o
dwarfvariants_x86_64`. `-C debuginfo=2` is what emits the `DW_TAG_variant_part`
DIEs; without it a Rust binary carries no type DIEs at all and the
variant-part import recovers nothing (this is stated as a limitation, not engineered
around). `-C opt-level=1` rather than `2` keeps each `#[inline(never)]` function
a recognisable one-shape body; `-C relocation-model=static` fixes the VMAs so the
stage testcase can name addresses. `#![no_std]` + `-C link-arg=-nostartfiles`
keeps the image at 10 KB with the full DWARF still present.

`dwarfvariants_overlay_x86_64` (8256 bytes, source vendored alongside as
`dwarfvariants_overlay_x86_64.rs`): same recipe and same reasons as
`dwarfvariants_x86_64` above --
`rustc -C opt-level=1 -C debuginfo=2 -C relocation-model=static -C panic=abort
-C target-feature=+crt-static -C link-arg=-nostartfiles
dwarfvariants_overlay_x86_64.rs -o dwarfvariants_overlay_x86_64`. It exists as a
SECOND fixture rather than extra functions in the first because the first one's
VMAs are pinned by the stage testcase and by this table.

`arm_thumb_le32.o` (904 bytes, source vendored alongside as `arm_thumb_le32.c`):
built with `clang --target=arm-linux-gnueabihf -mthumb -nostdlib -c
arm_thumb_le32.c -o arm_thumb_le32.o`. The two `__attribute__((target("thumb")))`
functions force Thumb codegen so the assembler lays the `$t` mapping symbol; the
FUNC symbols carry the LSB-set st_value Thumb convention. **It is a bare ET_REL
`.o`, NOT a linked executable** — this build host has no ARM linker (no lld;
gold/mold are x86-only builds; system `ld` rejects `armelf_linux_eabi`). The
symbol scan unit-tests against the `.o` (which `object` parses fine); the decode
**e2e** uses the LINKED `arm_thumb_linked_le32` (below).

`arm_thumb_linked_le32` (1080 bytes, source vendored alongside as
`arm_thumb_linked_le32.c`): the LINKED counterpart to the bare `.o`, built **in
the `kuna-dev` container** (arm-linux-gnueabihf-gcc 11.4.0) with
`arm-linux-gnueabihf-gcc -mthumb -static -nostdlib -e _start arm_thumb_linked_le32.c -o arm_thumb_linked_le32`.
`-mthumb` forces Thumb codegen (the assembler lays the `$t` mapping symbol; the
linker records the STT_FUNC symbols at `entry|1`); `-static -nostdlib -e _start`
keeps it tiny and self-contained. It is a real **ET_EXEC with a PT_LOAD R E
segment** (`readelf -h` Type EXEC / Machine ARM; `readelf -l` one LOAD R E at
`0x10000`), so `ObjectLoadImage` (segments-only) loads it — the property the bare
`.o` lacked. `compute` is `x*3 + 7` (non-trivial Thumb arithmetic) so a correct
Thumb decode is visibly distinct from an ARM-mode misdecode. Drives the deferred
Increment-8/17 decode **e2e** (`kuna-console/tests/verify_arm_thumb_decode.rs`).

`arm_thumb_switch_le32` (1304 bytes, source vendored alongside as
`arm_thumb_switch_le32.c`): the jump-table sibling of `arm_thumb_linked_le32`,
built the same way **in the `kuna-dev` container** with
`arm-linux-gnueabihf-gcc -mthumb -Os -static -nostdlib -e _start arm_thumb_switch_le32.c -o arm_thumb_switch_le32`.
`-Os` is what makes gcc pick the dense `tbb [pc,r0]` form (a `-O0` build lowers
the same `switch` into a compare cascade with no table), and the four
`__attribute__((noinline))` leaf helpers keep a real `bl` inside the
table-reachable case blocks. That combination — a recovered jump table plus an
injected user-op inside the blocks only the table reaches — is the shape that
exposed the P2 injection-drain gap; the stage testcase
`tests/stages/ghdec-isamode-inject.xml` loads this file and asserts the emitted
C carries no `setISAMode`.

`mcount_x86_64`: `gcc -pg -static -O0 -o mcount_x86_64 t.c` (t.c = `int
main(){return 0;}`), then `strip --strip-debug` (drops `.debug_*` but keeps
`.symtab`, so the `mcount`/`__fentry__`/`main` FUNC symbols survive). It is
**static** on purpose: a dynamic `-pg` build resolves `mcount` to an *indirect*
GOT call (`call *0x…(%rip)`), which has no named-`mcount` FunctionSymbol at the
call target, so the name-matched fixup cannot bind — only the static build emits a
direct `call mcount` to a real `mcount` FUNC symbol. Static glibc makes this
fixture larger (~896 KB) than the others; that size is the unavoidable cost of a
self-contained direct-`call mcount` target.

`alignednew_x86_64` (source vendored alongside as `alignednew_x86_64.s`): built
locally with
`gcc -nostdlib -static -no-pie -Wl,-Ttext=0x401000 -o alignednew_x86_64 alignednew_x86_64.s`
and NOT stripped, so `callee` / `caller` / `_start` are `STT_FUNC` and the probe
can select `caller` by name. The two things that must not drift if it is ever
rebuilt: `callee` has to be reached from BOTH arms of the size test (one witness,
one loser), and the losing arm has to be the one laid out SECOND and entered by a
forward branch, because that is what makes its call spec finalize first and so
puts it out of `calleearity`'s reach. VMAs: `callee`=`0x401000`,
`caller`=`0x401010`, `_start`=`0x401050`.

`aif_gap_x86_64` (source vendored alongside as `aif_gap_x86_64.c`): built locally
with
`gcc -O0 -fpie -pie -fcf-protection=none -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables -o aif_gap_x86_64 aif_gap_x86_64.c`
then `strip aif_gap_x86_64`. The 24 `h0..h23` handlers share an identical prologue
(they differ only by an operand immediate, the operand-insensitive fingerprint
equivalence class) and are all called directly from `main` so the Listing walk
reaches them (≥ 20 functions); `hidden_handler` is referenced ONLY from the const
`.rodata` function-pointer `table` (an `R_X86_64_RELATIVE` reloc) and called
indirectly, so no oracle / static CALL reaches it — it is the AIF gap target. The
`-fno-asynchronous-unwind-tables -fno-unwind-tables` flags strip the `.eh_frame`
FDEs from the program functions (so the `.eh_frame` FDE entry oracle cannot find
`hidden_handler`); `-fcf-protection=none` keeps the prologues `endbr64`-free so the
fingerprint is the plain frame setup. The VMAs (`hidden_handler`=`0x13ae`,
`main`=`0x13c9`, `h0`=`0x1129`, `table`=`0x3df0`) are pinned by
`kuna-console/tests/verify_aif.rs`. **PIE** so the `_start`→`main`
`lea rdi,[rip+main]` idiom (`s1_entry` oracle 4) recovers `main` and seeds the walk.

**No Go fixture is vendored** (the Golang no-return list, Increment 15). Go ELF
binaries are unavoidably large — `go build` emits **~1.1 MB** un-stripped (the
whole runtime is statically embedded) and **~750 KB** stripped — and the
coverage tradeoff is forced: a *stripped* Go binary keeps `.go.buildinfo` (so
`detect_compiler` ⇒ `Go`) but drops `.symtab` entirely (so there is no
`runtime.gopanic` FUNC symbol for the no-return matcher), while only the
*un-stripped* 1.1 MB build carries both. Rather than vendor a 1.1 MB blob, the Go
e2e (`s1_loader::noreturn::tests::real_go_binary_detected_and_flags_runtime_gopanic`)
**builds a tiny real Go program at test runtime** (`go build` into an isolated
temp dir with a private GOCACHE/GOPATH), **guarded on `go` being on PATH** —
skipping cleanly otherwise (the same off-host-toolchain posture as the ARM-link
follow-up). It asserts both halves on a genuine Go binary: `detect_compiler == Go`
AND `runtime.gopanic`/`runtime.throw`/`runtime.goexit.abi0` flagged no-return
under the Go arm but not the C arm. The list-parse/matching logic itself is pinned
hermetically (no fixture, always runs) by `golang_list_gated_on_go_detection` and
the `s1_sourcelang` list tests.

`fmt_x86_64` (~16 KB, source vendored alongside as `fmt_x86_64.c`): built with
`gcc -no-pie -fno-stack-protector -O0 -o fmt_x86_64 fmt_x86_64.c` where
`fmt_x86_64.c` = `int main(int argc,char**argv){printf("%d %s\n", argc,
argv[0]); return 0;}` (kept **un**stripped so `main`/`printf` resolve by name).
The `-no-pie` keeps the format-string constant a fixed absolute address
(`.rodata` vma 0x402004) so the per-call-site format-constant read is
deterministic. Drives the `FormatStringAnalyzer` half-B console gate
(`kuna-console/tests/verify_s1_formatstring.rs`).

`operand_refs_x86_64` (~15 KB, source vendored alongside as
`operand_refs_x86_64.c`): built with
`gcc -no-pie -fno-pic -mcmodel=large -fno-stack-protector -O0 -o operand_refs_x86_64 operand_refs_x86_64.c`,
kept **un**stripped so `main`/`mystery` resolve by name. The
**`-mcmodel=large`** is load-bearing: it forces gcc to materialize the `"hi"`
string address with a `movabs $0x402004,%rax` (a bare 64-bit immediate — the
address appears DIRECTLY in code), the exact case `ScalarOperandAnalyzer` reads as
a `Scalar` operand. Under the default small/medium model gcc `-O0` emits a
RIP-relative `lea 0xNNN(%rip)` instead, which computes the address as `pc +
displacement` (no bare scalar surfaces), so the pass would correctly find nothing —
faithful to Ghidra's `ADDRESSES_DO_NOT_APPEAR_DIRECTLY_IN_CODE` gate. `mystery` is
`__attribute__((noinline))` so it survives as a real `.text` function with **no
known prototype** (absent from the libproto table), and `"hi"` is 2 chars (< the
`StringLiteralPass` `min_len` 4) — so the `mystery("hi")` literal renders ONLY when
`operand_refs` types the operand, isolating this pass's contribution from
`s1_strings` + libproto. `main`@`0x40112e`, `mystery`@`0x401106`, the `"hi"` string
@`0x402004` (4-byte data prefix at `0x402000`). **Pin the VMAs as test consts**
(`nm`/`objdump -d`/`objdump -s -j .rodata`). Drives
`kuna-console/tests/verify_operand_refs.rs`.

`fmt_aarch64` (8880 bytes), `fmt_arm` (7816 bytes), `fmt_riscv64` (8472 bytes) —
the **cross-arch** counterparts of `fmt_x86_64`, each built in the `kuna-dev`
container from the same one-line source (`fmt_<arch>.c` =
`int main(int argc,char**argv){printf("%d %s\n", argc, argv[0]); return 0;}`),
kept **un**stripped so `main`/`printf` resolve by name. They drive the cross-arch
`FormatStringAnalyzer` half-B gate (`kuna-console/tests/verify_formatstring_crossarch.rs`).
Build commands (single root container invocation, `apt-get update` so the RISC-V
dev package — `crt1.o` + headers, not in the base image — is installable):
`docker run --rm --user root -v "$PWD":/w -w /w kuna-dev bash -lc 'apt-get update
>/dev/null && apt-get install -y --no-install-recommends libc6-dev-riscv64-cross
>/dev/null; F=decompiler/crates/kuna-analysis/tests/fixtures;
aarch64-linux-gnu-gcc -O0 -fno-stack-protector $F/fmt_aarch64.c -o $F/fmt_aarch64;
arm-linux-gnueabihf-gcc -O0 -fno-stack-protector $F/fmt_arm.c -o $F/fmt_arm;
riscv64-linux-gnu-gcc -O0 -fno-stack-protector $F/fmt_riscv64.c -o $F/fmt_riscv64'`
(Ubuntu gcc 11.4.0 for all three). All three link **dynamic PIE** (the default;
`-no-pie` is unnecessary here since the format-constant read goes through the
recovered IR, not a fixed absolute VMA). On AArch64/RISC-V the format address is
materialized directly (`adrp+add` / `auipc+addi`); on **ARM** it is loaded from a
read-only PC-relative literal pool, so the format-string loop enables
`readonlypropagate` for the decompile (see `verify_formatstring_crossarch.rs`).

`mips_gp_le32` (7684 bytes, source vendored alongside as `mips_gp_le32.c`): built
with `mipsel-linux-gnu-gcc -O1 -no-pie -o mips_gp_le32 mips_gp_le32.c` (Ubuntu
mipsel-linux-gnu-gcc 10.3.0). The dynamic (`-no-pie` but PIC libc) link keeps it
small (7684 bytes) while still emitting the PIC `$gp` prologue (`lui gp; addiu gp;
addu gp,gp,t9` in `_init`/`_fini`) and a `lw t9,-N(gp)` GOT call in `main` — the
`$gp`-relative loads `t9`-tracking must resolve. A **static** build (`-static`)
also works but is ~672 KB (static glibc), so the dynamic form is vendored. `t9.c`
uses a global `counter` + a `printf` call so the prologue sets `$gp`. The `_gp`
LOCAL symbol survives (not stripped) so `recover_gp_value` can read it.
`mips16_le32` (1584 bytes, source vendored alongside as `mips16_le32.c`): built
in the dev container with
`mips-linux-gnu-gcc -mips16 -O1 -no-pie -nostdlib -ffreestanding mips16_le32.c -o mips16_le32`
(Ubuntu mips-linux-gnu-gcc 10.3.0; big-endian — the `_le32` name follows the
sibling `mips_gp_le32`'s convention, endianness is in the ELF header).
**Freestanding** because the container ships the MIPS *runtime* libc but no
`libc6-dev` (no `crt1.o`/headers), so a normal libc link fails — and a decode
fixture needs no runtime, only a decodable MIPS16 body. `m16_square` is
`__attribute__((mips16)) int m16_square(int n){return n*n+3;}` (8 bytes:
`mult a0,a0; mflo v0; jr ra; addiu v0,3`); on this toolchain its STT_FUNC is
recorded at the EVEN entry (`0x400130`) with `st_other & 0xf0 == STO_MIPS_MIPS16`
(the binutils MIPS16 marker) — **not** an LSB-set odd address — exactly the
`MIPS_ElfExtension.applyIsaMode` st_other branch. Drives the MIPS16 `ISA_MODE`
painting unit tests (`s1_loader::mips_markers`) + the console e2e gate
(`kuna-console/tests/verify_mips16_isa.rs`), where it decodes to
`return a0 * a0 + 3;` (MIPS16) vs an empty `void` body (MIPS32 misdecode, the
BEFORE state).
`plt_aarch64` (9056 bytes, source vendored alongside as `plt_aarch64.c`): built
with `aarch64-linux-gnu-gcc -O0 -no-pie plt_aarch64.c -o plt_aarch64` (Ubuntu
aarch64-linux-gnu-gcc 11.4.0, in the `kuna-dev` container —
`docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc 'aarch64-linux-gnu-gcc -O0
-no-pie decompiler/crates/kuna-analysis/tests/fixtures/plt_aarch64.c -o
decompiler/crates/kuna-analysis/tests/fixtures/plt_aarch64'`). The `-no-pie` keeps
it ET_EXEC with fixed PLT/GOT VMAs so the pinned stub/GOT consts in
`verify_aarch64_plt.rs` are deterministic; `main`/`puts`/`printf` are kept
**un**stripped so the local `main` resolves and the `.dynsym` import names back the
PLT veneers. Drives the AArch64 PLT import-name console gate
(`kuna-console/tests/verify_aarch64_plt.rs`).

`plt_riscv64` (8520 bytes, source vendored alongside as `plt_riscv64.c`): built
with `riscv64-linux-gnu-gcc -O0 plt_riscv64.c -o plt_riscv64`
(`riscv64-linux-gnu-gcc 11.4.0`). `plt_riscv64.c` =
`int main(int argc,char**argv){ puts("hello"); printf("%d\n", argc); return 0; }`
— a normal dynamic RISC-V64 PIE (RVC, lp64d ABI), kept **un**stripped so `main`
resolves by name. It has a real `.plt` + `.rela.plt` (`DT_PLTGOT`=`0x2008`); the
`puts`/`printf` `R_RISCV_JUMP_SLOT` relocations name the GOT slots `0x2020`/`0x2028`,
and the 16-byte `auipc t3; ld t3,lo(t3); jalr t1,t3; nop` PLT veneers
(`puts@plt`=`0x5e0`, `printf@plt`=`0x5f0`) are exactly the form `elf_plt::decode_riscv`
recognizes. Drives the RISC-V PLT import-name console e2e
(`kuna-console/tests/verify_riscv64_plt.rs`). The build host's `kuna-dev` image ships
`libc6-riscv64-cross` (the shared libs) but not the dev package, so the cross-link needs
`libc6-dev-riscv64-cross` (headers + `crt1.o`) installed in the build container —
the exact build command (single root container invocation) is:
`docker run --rm --user root -v "$PWD":/w -w /w kuna-dev bash -lc 'apt-get update >/dev/null
&& apt-get install -y --no-install-recommends libc6-dev-riscv64-cross >/dev/null
&& riscv64-linux-gnu-gcc -O0 decompiler/crates/kuna-analysis/tests/fixtures/plt_riscv64.c
-o decompiler/crates/kuna-analysis/tests/fixtures/plt_riscv64'`.

`plt_sparc64` (12936 bytes, source vendored alongside as `plt_sparc64.c`): built
with `sparc64-linux-gnu-gcc -O0 plt_sparc64.c -o plt_sparc64`. `plt_sparc64.c` =
`int main(int argc,char**argv){ puts("hello"); printf("%d\n", argc); return 0; }`
— a normal dynamic SPARC v9 / ELF64 **big-endian** EXEC, kept **un**stripped so
`main` resolves by name. It has a real `.plt` (`0x202100`, 32-byte entries) +
`.rela.plt`; the `puts`/`printf` `R_SPARC_JMP_SLOT` relocations have `r_offset`
equal to their PLT entry addresses (`0x2021c0`/`0x2021a0` — on SPARC the linker
rewrites the in-place stub at resolution time, so the relocation offset IS the call
target, not a separate GOT word), and the 32-byte `sethi %hi(...),%g1; b,a %xcc,
<resolver>; nop*6` veneers are exactly the form `elf_plt::decode_sparc` recognizes.
Drives the SPARC PLT import-name console e2e (`kuna-console/tests/verify_sparc_plt.rs`).
Like the RISC-V fixture, the `kuna-dev` image ships `sparc64-linux-gnu-gcc` but not
the SPARC libc dev package, so the cross-link needs `libc6-dev-sparc64-cross`
(headers + `crt1.o`) installed in the build container — the exact build command
(single root container invocation) is:
`docker run --rm --user root -v "$PWD":/w -w /w kuna-dev bash -lc 'apt-get update >/dev/null
&& apt-get install -y --no-install-recommends libc6-dev-sparc64-cross >/dev/null
&& sparc64-linux-gnu-gcc -O0 decompiler/crates/kuna-analysis/tests/fixtures/plt_sparc64.c
-o decompiler/crates/kuna-analysis/tests/fixtures/plt_sparc64'`.

`sparc32_plt_synth.rs` constructs a deterministic ELF32/BE executable in memory,
without an assembler, linker or cross toolchain. Its SPARC or SPARC32Plus `main`
calls `puts` and `printf` through consecutive 12-byte PLT slots at `0x10230` and
`0x1023c`. `.plt` has `sh_entsize=0`, as in GNU-linked SPARC32 images;
`R_SPARC_JMP_SLOT` relocations supply both names. The console test above pins the
printed calls and verifies that absent relocations, invalid slot heads and a
truncated final slot do not invent imports.

`entrymain_aarch64` / `entrymain_arm` / `entrymain_riscv64` (each <7 KB, shared
source `entrymain.c` = `int main(int c,char**v){return c;}`): the cross-arch
`_start`→`main` idiom fixtures (Increment 23). Built in the `kuna-dev` container
to recover `main` ONLY via the libc-start idiom — DYNAMIC (real crt1 `_start` →
`__libc_start_main(main,…)`), unwind tables dropped (`-fno-asynchronous-unwind-tables
-fno-unwind-tables`, to keep `main` out of `.eh_frame`), `-fvisibility=hidden`
(so `main` is not exported in `.dynsym`), then stripped:

```
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc '\
  <triple>-gcc -O0 -fno-asynchronous-unwind-tables -fno-unwind-tables \
    -fvisibility=hidden entrymain.c -o <out> && <triple>-strip <out>'
```

with triples `aarch64-linux-gnu`, `arm-linux-gnueabihf`, `riscv64-linux-gnu`. The
RISC-V cross-libc is not in the base image — install it first (the same package
the MIPS/RISC-V ports used): `sudo apt-get update && sudo apt-get install -y
libc6-dev-riscv64-cross`. Two non-obvious flags are load-bearing: **`-fvisibility=hidden`**
(plain builds leave `main` a `.dynsym` GLOBAL FUNC — on AArch64/ARM strip removes
it, but on RISC-V `.dynsym` entries are load-bearing and survive strip, so without
hidden visibility `main` would already be a funcsym and oracle 4 could not be shown
to contribute it); **`-fno-*-unwind-tables`** isolates oracle 4 from the `.eh_frame`
FDE oracle (AArch64/RISC-V still carry crt1 FDEs, but none cover `main`; ARM's
`.eh_frame` is fully empty). VMAs (`_start`/`main`/GOT slot) are pinned as test
consts in `s1_entry`'s tests + `kuna-console/tests/verify_crossarch_entry_main.rs`
(read via container `objdump`/`readelf`/`nm` at build time). Unlike the ARM `.o`,
these are LINKED PIE executables (ET_DYN + PT_LOAD), so the decode e2e runs.

`plt_ppc64le` (~21 KB, source vendored alongside as `plt_ppc64le.c`): built with
`powerpc64le-linux-gnu-gcc -O0 plt_ppc64le.c -o plt_ppc64le`
(Ubuntu powerpc64le-linux-gnu-gcc 11.4.0, in the `kuna-dev` container).
`plt_ppc64le.c` = `int main(int argc,char**argv){ puts("hello"); printf("%d\n",
argc); return 0; }` — a normal dynamic PPC64le **ELFv2** PIE, kept **un**stripped
so `main` resolves by name. ELFv2 has no `.plt` code section, so the linker
synthesizes the TOC-relative call stubs inline in `.text`
(`std r2,24(r1); addis r12,r2,off@ha; ld r12,off@l(r12); mtctr r12; bctr`) and the
`.plt` (NOBITS) slots carry the `puts`/`printf` `R_PPC64_JMP_SLOT` relocations —
exactly the form `elf_plt::decode_ppc64_stubs` recognizes (TOC base = `.got` vma +
`0x8000`, the ELFv2 convention). Drives the PowerPC64 PLT import-name console e2e
(`kuna-console/tests/verify_ppc64_plt.rs`). The build host's `kuna-dev` image ships
the ppc64el runtime libc but not the dev package, so the cross-link needs
`libc6-dev-ppc64el-cross` (headers + `crt1.o`) installed in the build container —
the exact build command (single root container invocation) is:
`docker run --rm --user root -v "$PWD":/w -w /w kuna-dev bash -lc 'apt-get update >/dev/null
&& apt-get install -y --no-install-recommends libc6-dev-ppc64el-cross >/dev/null
&& powerpc64le-linux-gnu-gcc -O0 decompiler/crates/kuna-analysis/tests/fixtures/plt_ppc64le.c
-o decompiler/crates/kuna-analysis/tests/fixtures/plt_ppc64le'`.

`plt_mips32` (7580 bytes, source vendored alongside as `plt_mips32.c`): built with
`mips-linux-gnu-gcc -O0 plt_mips32.c -o plt_mips32` (Ubuntu mips-linux-gnu-gcc
10.3.0, big-endian). `plt_mips32.c` =
`int main(int argc,char**argv){ puts("hello"); printf("%d\n", argc); return 0; }`
— a normal dynamic MIPS32 executable, kept **un**stripped so `main` resolves by
name. `-O0` keeps the libc calls **plain** `puts`/`printf` (an `-O1`+ build pulls
in glibc's fortified `__printf_chk`). It has **no `.plt` and no `R_MIPS_JUMP_SLOT`
relocations** — the o32 lazy-binding layout uses `.MIPS.stubs` + a `$gp`-relative
GOT, so import names come from the dynamic-symbol GOT correspondence
(`DT_MIPS_LOCAL_GOTNO`/`DT_MIPS_GOTSYM`/`DT_PLTGOT`), exactly the form
`elf_plt::resolve_mips_imports` decodes. Drives the MIPS import-name console e2e
(`kuna-console/tests/verify_mips_plt.rs`). The build host's `kuna-dev` image ships
`libc6-mips-cross` (the shared libs) but not the dev package, so the cross-link
needs `libc6-dev-mips-cross` (headers + `crt1.o`) installed in the build
container — the exact build command (single root container invocation) is:
`docker run --rm --user root -v "$PWD":/w -w /w kuna-dev bash -lc 'apt-get update >/dev/null
&& apt-get install -y --no-install-recommends libc6-dev-mips-cross >/dev/null
&& mips-linux-gnu-gcc -O0 decompiler/crates/kuna-analysis/tests/fixtures/plt_mips32.c
-o decompiler/crates/kuna-analysis/tests/fixtures/plt_mips32'`.

## PE (Windows) fixtures — the multi-format loader (PR-3+4)

`pe_imports.exe` (non-stripped, 487 KB) and `pe_imports_stripped.exe` (`-s`,
38 KB) are **linked Windows PE32+** executables for the PE import-naming gate
(`kuna-console/tests/verify_pe_imports.rs`, design §3.2). Both are built from
`pe_imports.c` =
`int main(int argc,char**argv){ puts("hello"); printf("%d\n", argc); return 0; }`
with MinGW-w64 in the `kuna-dev` container (`x86_64-w64-mingw32-gcc`, shipped by
the dev image):

```bash
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc \
  'x86_64-w64-mingw32-gcc -O1 pe_imports.c \
     -o decompiler/crates/kuna-analysis/tests/fixtures/pe_imports.exe'
# stripped variant (the PR-4 IAT-naming proof): add `-s`.
```

ImageBase `0x140000000`. `main`@`0x140001592` calls `puts` through a MinGW thunk
veneer@`0x140007240` (`FF 25` `jmp [rip+disp]` → the `__imp_puts` IAT slot
@`0x14000d33c`) and a *local* MinGW `printf` wrapper@`0x140001550` (a `.text`
function, **not** an import — it internally calls `vfprintf`). In the
**non-stripped** exe the COFF symtab names the thunk (`puts`) and the wrapper
(`printf`); in the **stripped** exe those names are gone, so the `puts` call is
named **only** by `s1_loader::pe_iat`'s Import-Directory walk + `FF 25` thunk
decode — that's the load-bearing PR-4 proof. The local `printf` wrapper stays
`sub_<addr>` in the stripped binary (correctly — it is not an import). The PE
exe is the only non-ELF binary in this tree large enough to statically link the
MinGW CRT (≈0.5 MB), on par with the existing `mcount_x86_64` (0.9 MB).
**Pin the VMAs as test consts** (`x86_64-w64-mingw32-objdump -d/-p`).

`pe_noreturn_import.exe` (6173 B, PE32+/x86-64, source `pe_noreturn_import.c`) is the
PE **import-call binding** fixture (`--option peimportcall`, `tests/stages/ghdec-peimportcall.xml`).
Its point is the one call shape `pe_imports.exe` does not have: a *direct indirect*
`call [__imp_ExitProcess]` through an Import Address Table slot, forced with
`__declspec(dllimport)` (the shape MSVC emits for every Win32 call, and the shape kuna
could not resolve — the CALLIND target is the contents of a global, so `ActionDeindirect`
needs `Varnode::externref` on it). `bail`@`0x140001000` ends in that call; `tally`@`0x140001010`
is deliberately the next function in `.text` and deliberately contains a loop, so an overrun
past the unbound call is visible in one line of C; `entry`@`0x140001040` calls `bail` under a
condition, so the dead fall-through after the bound no-return call is visible too. ImageBase
`0x140000000`, IAT slot `0x140005038`, MinGW `FF 25` veneer `0x140001070`. The same two
call sites make it the **IAT call-edge** fixture (`kuna-console/tests/verify_iatcall.rs`,
CLI probe `tests/cli/imported-call-has-no-callee-edge.json`, GH-456): each is a call edge
to `ExitProcess` rather than a read of a pointer. The veneer's `JMP qword ptr
[0x140005038]` is a jump edge to the same import slot, recovering its forwarding
call-graph edge while unified inbound queries exclude it as alias-internal. Built with
MinGW-w64 in the `kuna-dev` container (the same toolchain as
`pe_imports.exe`):

```bash
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc \
  'x86_64-w64-mingw32-gcc -O1 -nostdlib -Wl,-e,entry \
     decompiler/crates/kuna-analysis/tests/fixtures/pe_noreturn_import.c \
     -o decompiler/crates/kuna-analysis/tests/fixtures/pe_noreturn_import.exe -lkernel32'
```

`libcsigs_pe_x86_64.exe` (1536 B, generated by the adjacent Python script) is
the duplicate-name libc-prototype fixture. Its caller at `0x140001000` reaches
`memcmp` through the `FF 25` veneer at `0x140001080`; the import resolver also
names the IAT slot at `0x140002050` as imported `memcmp`, while reporting a
same-named defined export at `0x140001060` with distinct provenance. The caller
keeps RDX and R8 live through a length comparison, then calls the veneer with
RCX set last. Previously, a by-name prototype park reached only one of the
symbols and rendered `memcmp(0x140002100)`; the import/export spelling collision
now suppresses that unsafe global park. Parking the three-argument `libcsigs`
prototype on both provenance-confirmed import addresses—but not on the defined export—
renders `memcmp((void *)0x140002100,(void *)0x140002110,3)`. Regenerate with:

```bash
python3 decompiler/crates/kuna-analysis/tests/fixtures/libcsigs_pe_x86_64.py
```

`coff_obj.obj` (Intel amd64 COFF object, <1 KB) is a **pre-link COFF object** for
the PR-5 object-loader gate (`kuna-console/tests/verify_coff_object.rs`,
design §3.6). Built (no new packages — `clang` ships in `kuna-dev`):

```bash
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc \
  'clang -target x86_64-pc-windows-gnu -O1 -c coff_obj.c \
     -o decompiler/crates/kuna-analysis/tests/fixtures/coff_obj.obj'
```

`coff_obj.c` =
`int compute(int x){ return x*3+1; }` /
`int run(int n){ const char *s="hi"; puts(s); return compute(n)+(int)s[0]; }`.
COFF symtab (`objdump -t`): `compute`@`.text`+0x0, `run`@+0x10, `puts` an
**undefined** external (section 0) — a pre-link object has no IAT, so `puts` is an
unresolved *symbol*, not an address (`CoffFormat::resolve_imports` empty, §3.6).
The `"hi"` literal lands in `.rdata` (the format-agnostic string pass's input).
`compute` sits at `.text`+0, exercising the defined-function-at-VMA-0 case the
loader's `is_undefined()` funcsym skip handles (an `addr == 0` skip would have
dropped it). Proves a COFF `.obj` loads and decompiles a function **resolved by
its COFF-symtab name**.

`msvc_mangled.obj` (Intel amd64 COFF object, <1 KB) is a **COFF object carrying
MSVC C++ mangled symbols** for the PR-9 demangler gate
(`kuna-console/tests/verify_msvc_demangle.rs` +
`loadimage_object::tests::msvc_mangled_coff_symbols_are_demangled_name_only`,
design §5.5). `cl.exe` is unavailable on Linux, but `clang -target
x86_64-pc-windows-msvc` emits the *same* `?`-prefixed MSVC mangling (the MSVC C++
ABI — verified `objdump -t`), so this is a **real** MSVC fixture, not a hand-faked
symtab. Built (no new packages — `clang` ships in `kuna-dev`):

```bash
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc \
  'clang -target x86_64-pc-windows-msvc -O1 -c msvc_mangled.cpp \
     -o decompiler/crates/kuna-analysis/tests/fixtures/msvc_mangled.obj'
```

`msvc_mangled.cpp` =
`int Bar::foo(int x){ return x*3+1; }` (member, `?foo@Bar@@QEAAHH@Z`) /
`int ns::g(int a,int b){ return a*b+7; }` (namespaced, `?g@ns@@YAHHH@Z`) /
`int freefunc(int x){ return x+42; }` (free, `?freefunc@@YAHH@Z`). The loader's
MSVC demangle arm rewrites each `?`-symbol to its qualified name-only form
(`Bar::foo`, `ns::g`, `freefunc`); `freefunc` decompiles to `a0 + 0x2a` resolved
by that demangled name. Note `strip_version` (the glibc `@@VERSION` stripper) is
guarded to NOT truncate a leading-`?` name (MSVC uses `@` structurally), or every
MSVC symbol would arrive at the demangler cut to `?foo`.

`msvc_rtti_x64.exe` (3584 B, PE32+/x86-64) and `msvc_rtti_x86.exe` (3072 B, PE32/x86)
are **linked Windows PEs carrying the real MSVC C++ RTTI / vftable ABI** in
`.rdata`/`.data`, for the MSVC RTTI class-name recovery gate
(`kuna-console/tests/verify_rtti.rs`, the `s1_rtti` pass, `--option rtti on`). Both
are the same source `msvc_rtti.cpp` (one polymorphic base class `Shape` + one
derived class `Box` with a virtual method) linked for two arches — proving the
recovery is arch-independent (x64 = image-base-relative `IBO32` refs + RTTI0 name at
offset 16; x86 = raw-VA refs + name at offset 8). `cl.exe` is unavailable on Linux,
but `clang -target {x86_64,i686}-pc-windows-msvc -fuse-ld=lld` emits the *same* MSVC
C++ RTTI ABI (the real `CompleteObjectLocator` / RTTI{0..3} bytes in `.rdata`,
verified by `objdump -s -j .rdata`), so these are **real** RTTI PEs, not hand-faked
tables. The `msvc_mangled.obj` recipe already proved `clang` emits the MSVC C++ ABI;
a *linked* PE with a populated `.rdata` is the new need — supplied by `-fuse-ld=lld`
(`lld-link`) + a one-cell inline-asm stub for the CRT `type_info` vftable
(`??_7type_info@@6B@`) the RTTI Type Descriptors reference, so the image links
freestanding (`-nostdlib`) while keeping the genuine RTTI bytes. Built in `kuna-dev`
(no new packages — `clang` + `lld-link` ship in the image):

```bash
docker run --rm -v "$PWD":/w -w /w kuna-dev bash -lc '
  F=decompiler/crates/kuna-analysis/tests/fixtures
  clang -target x86_64-pc-windows-msvc -fuse-ld=lld -O1 -nostdlib \
    -Wl,-subsystem:console -Wl,-entry:mainCRTStartup \
    $F/msvc_rtti.cpp -o $F/msvc_rtti_x64.exe
  clang -target i686-pc-windows-msvc   -fuse-ld=lld -O1 -nostdlib \
    -Wl,-subsystem:console -Wl,-entry:mainCRTStartup \
    $F/msvc_rtti.cpp -o $F/msvc_rtti_x86.exe'
```

Pinned VMAs (from `x86_64-w64-mingw32-objdump -s -j .rdata/.data -d -j .text` + `-p` ImageBase):

| | ImageBase | Box `TypeDescriptor` (RTTI0) | Shape `TypeDescriptor` | Box `CompleteObjectLocator` (RTTI4) | Box vftable | Box vftable slot 0 (`Box::area`) |
|---|---|---|---|---|---|---|
| **x64** | `0x140000000` | `0x140003010` (`.?AUBox@@`) | `0x140003030` (`.?AVShape@@`/`.?AUShape@@`) | `0x140002020` | `0x140002010` | `0x140001040` |
| **x86** | `0x400000` | `0x403010` (`.?AUBox@@`) | `0x403030` (`.?AUShape@@`) | `0x402010` | `0x40200c` | `0x401030` |

With `--option rtti on` the recovery labels the Box `TypeDescriptor`
`Box::RTTI_Type_Descriptor`, the COL `Box::RTTI_Complete_Object_Locator`, the vftable
`Box::vftable`, and the Shape `TypeDescriptor` `Shape::RTTI_Type_Descriptor` — so
`Box`/`Shape` surface as recovered C++ class names; default-off (`rtti off`) they are
absent (the parity proof). The `.?A…@@` names demangle through the existing MSVC
demangler via the Ghidra `RttiUtil` `??_R0…@8` wrap (clang renders `struct` classes
as `.?AU…`; both `V`/`U` recover the bare name).

**vftable discovery + virtual-method naming (R3).** Each recovered class's vftable is
walked from its `Box::vftable` base (`VfTableModel.getVfTableCount`), bounding the slot
array at the first NULL / non-`.text` slot. The Box vftable holds exactly one slot —
`Box::area` (`return side*side;`, the pinned slot-0 target above: `0x140001040` x64 /
`0x401030` x86) — which R3 names `Box::vfunc_0` (a `SymKind::Function`) and marks the
slot array read-only. The slots are **absolute VAs on both arches** (NOT the `IBO32`
displacements the COL/RTTI inter-struct refs use): the x64 vftable cell at `0x140002010`
holds the full 8-byte `0x140001040`, the x86 cell at `0x40200c` the 4-byte `0x401030`.
`kuna-console/tests/verify_rtti.rs` asserts `Box::vfunc_0` exists AND a function symbol
resolves at the slot-0 target VA (the virtual dispatch now points at a named method),
absent with `rtti off`. The slot function's stem is `vfunc_`, never `vftable_`: only the
table data object wears a `vftable` name, so a function inventory never reports an
executable range as a vtable.

## Mach-O (Apple) fixtures — the multi-format loader (PR-6+7, the Mach-O headline)

`macho_imports` (x86-64, 16 KB) and `macho_imports_arm64` (arm64, 49 KB) are
**linked Mach-O** executables for the Mach-O import-naming gate
(`kuna-console/tests/verify_macho_imports.rs`, design §3.3). Both are the *same*
source `macho_imports.c` =
`int compute(int n){return n*3+7;} int main(int argc,char**argv){ printf("%d\n", compute(argc)); return 0; }`
(`printf` declared, no header) linked for two arches — proving the `__stubs`
naming is arch-independent. Built in the `kuna-dev` container with bare `clang`
(no macOS SDK) + the rustup-bundled `ld64.lld` (an LLD darwin flavor); the
classic `S_SYMBOL_STUBS` indirect-symbol layout PR-7 walks is what `ld64.lld`
emits. `-undefined dynamic_lookup` lets `_printf` stay external:

```bash
# (x86_64; arm64 = -target arm64-apple-macos11 + -arch arm64)
clang -target x86_64-apple-macos11 -O1 -c macho_imports.c -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch x86_64 -platform_version macos 11.0 11.0 \
       -undefined dynamic_lookup -e _main -o macho_imports m.o
```

ImageBase `0x100000000` (PIE). `main` reaches `printf` by a **direct branch to
the `__TEXT,__stubs` entry** — x86-64 `callq 0x1000005cc`, arm64
`bl 0x1000005a0` — so there is no slot to constant-fold; naming the stub entry
(`sec.addr + i*reserved2`) is enough and arch-independent. The name comes from
the `LC_DYSYMTAB` indirect-symbol table → `LC_SYMTAB` (`_printf`, `_` stripped).
Pinned VMAs (x86-64): `_compute`@`0x1000005a0`, `_main`@`0x1000005b0`, the
`printf` stub@`0x1000005cc`. The defined `_main` keeps its leading `_` (it comes
from the `file.symbols()` funcsym source, not the stub resolver). **Pin the VMAs
as test consts** (`llvm-objdump --macho -d` / `llvm-otool -Iv`).

`macho_import_slots` (x86-64, 13 KB) isolates the direct import-pointer call
shape for `peimportcall`. `_call_slots`@`0x1000003c0` first calls
`_objc_msgSend` through the typed `__DATA_CONST,__got` non-lazy symbol-pointer
entry at `0x100001000`, then calls through an ordinary 16-byte
`__DATA,__objc_msgrefs` record at `0x100002000`. Both pointers name the same
undefined symbol at link time, but only the first appears in `LC_DYSYMTAB`'s
typed indirect-symbol table. The fixture therefore proves both the binding and
the exclusion of arbitrary Objective-C message-reference data. Rebuild with:

```bash
clang -target x86_64-apple-macos11 -c macho_import_slots.s -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch x86_64 -platform_version macos 11.0 11.0 \
       -undefined dynamic_lookup -e _call_slots -o macho_import_slots m.o
```

`macho_alias_names_arm64` (arm64, 17 KB) is GH #1357's witness: several `nlist`
names at one entry. `_audit_export_a`/`_audit_export_b`@`0x240` (external),
`_audit_local_a`/`_audit_local_b`@`0x248` (local), and two objects' local
`_audit_shared`/`_audit_both` labels, one of them the only name at `0x25c`.
Before the fix only the first name at an address selected it. Sources
`macho_alias_names.s` and `macho_alias_names_other.s`; recipe, toolchain and
SHA-256 in `macho_alias_names_arm64.provenance`. Pinned by
`loadimage_object/alias_tests.rs (macho_and_pe_alias_names_survive)` and
`kuna-cli/tests/macho_alias_names_cli.rs`.

`macho_datasyms_arm64` (arm64, 33 KB) is GH #1339's witness: two external
`__DATA,__data` globals (`_audit_global`@`0x100004000`, `_audit_message`@`0x100004008`)
beside `_audit_read`@`0x1000003c8` and `_main`@`0x1000003d4`. An external
defined `nlist` entry is a Mach-O export, so before the fix both globals entered
the function stream and decompiled by name; `__mh_execute_header`@`0x100000000`
(numbered into `__text`, addressed before it) did too. Source
`macho_datasyms.c`; recipe, toolchain and SHA-256 in
`macho_datasyms_arm64.provenance` (the `macho_imports` recipe with
`-fixup_chains`). Pinned by `loadimage_object.rs
(macho_data_exports_are_not_function_entries)` and
`kuna-cli/tests/name_miss_cli.rs`.

`macho_datawidth_arm64` (arm64, 33 KB) reads two external `__DATA,__data`
globals with 32-bit accesses: `_origin`@`0x100004000` (an 8-byte struct) and
`_counter`@`0x100004008`. An `nlist` has no size, so the data symbol's guessed
extent (to the next symbol, at most 8 bytes) is what lets `_counter += 1` and
the struct's first field read by name; the field's in-place increment is a
partial access whose left side must render as a store
(`*(int *)&_origin += 1`). Source `macho_datawidth.c`; recipe, toolchain and
SHA-256 in `macho_datawidth_arm64.provenance`. Pinned by
`kuna-cli/tests/name_miss_cli.rs (a_macho_global_reads_by_name_at_its_width)`.

`macho_trie_exports_arm64` and `macho_trie_exports_info_arm64` (arm64, 33 KB
each) are GH #1349's witnesses: dylibs stripped of every `nlist` entry whose export
trie still names `_audit_exported_function`@`0x328`, `_audit_caller`@`0x340` and
the data export `_audit_exported_data`@`0x4000`. The first carries
`LC_DYLD_EXPORTS_TRIE` and `LC_FUNCTION_STARTS`; the second is the classic
`LC_DYLD_INFO_ONLY` layout with no function starts, so its trie is the only record
of its functions. Source `macho_trie_exports.c`; recipe, toolchain and SHA-256 in
`macho_trie_exports_arm64.provenance`. Pinned by `loadimage_object.rs
(macho_trie_names_survive_a_stripped_symbol_table)` and
`kuna-cli/tests/macho_trie_names_cli.rs`.

`macho_trie_partial_arm64` (arm64, 17 KB) is the partly stripped shape: its
`nlist` keeps `_audit_export_a`@`0x240` and its trie also names
`_audit_export_b` (same entry) and `_audit_caller`@`0x248`. Linked from
`macho_trie_partial.s`, then `macho_trie_partial_arm64.py` drops the other two
`nlist` entries; recipe and SHA-256 in `macho_trie_partial_arm64.provenance`.
Pinned by `loadimage_object.rs (macho_trie_names_fill_a_partial_symbol_table)`
and `kuna-cli/tests/macho_trie_names_cli.rs`.

`adrnext_{aarch64,macho_arm64,x86_64,arm,rv64,ppc32,mips,mips64,sh4}` (each under 2 KB but
the 16 KB dylib) are GH #1360's witnesses: an instruction that forms the
address of the instruction after it (`adr x0,.+4`, `lea rax,[rip]`, `mov
eax,offset`, `adr.w`, an `auipc`+`addi` that ends right before its label,
SuperH `mova` alone and in the delay slot of `rts` and `bt/s`) beside
every spelling of a link whose return address must not be a reference (`bl`,
`blr`, `blx`, `call`, `call $+5`, `syscall`, `mov lr,pc`, `jal t0`, `bcl 20,31`,
a `bl` to the next instruction, MIPS `bal` and `nal`, MIPS64 `nal`, whose
compiler spec names no return-address register, and SuperH `bsr`). Sources
`adrnext_<arch>.S` and `adrnext_macho.s` (the issue's own assembly); the SuperH
image is synthetic, written by `adrnext_sh4.py` (regenerate with `python3
adrnext_sh4.py`; no SuperH toolchain here). Recipe, toolchains and SHA-256s in
`adrnext.provenance`. Pinned by
`kuna-cli/tests/xrefs_cli.rs (an_address_of_the_next_instruction_is_a_data_reference,
no_link_references_the_return_address_it_leaves)`.

`chkstkdarwin_macho_arm64` (arm64, 33 KB) calls the Darwin stack probe
`___chkstk_darwin` and reads argument registers after it: `_big_frame` (a
20,000-byte frame) and `_vla_last` (a variable-length array) through its
`__got` slot, as Apple clang emits them, and `_probe_stub` with `bl` through its
`__stubs` entry. Source `chkstkdarwin.c`; recipe, toolchain and SHA-256 in
`chkstkdarwin_macho_arm64.provenance` (Apple clang, which needs macOS). Pinned
by `tests/stages/kuna-chkstkdarwin.xml`.

`macho_stubs_stripped_arm64` (arm64, 33 KB; generator
`macho_stubs_stripped_arm64.py`, regenerate with `python3 macho_stubs_stripped_arm64.py`)
is `chkstkdarwin_macho_arm64` with every indirect-symbol entry overwritten with
`INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS`, the way `strip` leaves a stub whose
undefined `nlist` it dropped while the chained-fixups bind on the `__got` slot stays.
Pins `stubbinds` (`loader/kuna_stubbinds.rs`): the `__stubs` entry at `0x100000520`
is `sub_100000520` from the indirect-symbol walk and `__chkstk_darwin` from the bind
on `0x100004000`; `tests/stages/kuna-stubbinds.xml` is the two-pass stage test.
SHA-256 `3431ceec04e811d5c7a04b8b21d9f346077bb5faed9e7191f66610fcc25829f3`.

`thunknames_aarch64` (static AArch64 ELF, 3 KB; source `thunknames_aarch64.c`,
rebuild with `clang --target=aarch64-linux-gnu -O1 -g -c -o tn.o thunknames_aarch64.c`
then `clang --target=aarch64-linux-gnu -nostdlib -static -fuse-ld=lld
-Wl,-e,drop_box -Wl,--build-id=none -o thunknames_aarch64 tn.o`) holds two
symbol-less `b` thunks: `0x21019c` jumps to `release_box` (DWARF prototype
`long (long *, long)`), `0x2101a0` jumps to `0x21019c`, and `drop_box` /
`drop_two` call them. Pins `thunknames` (`kuna-console/src/engine/kuna_thunknames.rs`);
`tests/stages/kuna-thunknames.xml` is the two-pass stage test.
SHA-256 `e845b50d98652a01219b518126a06d3c8c9fd2ef42ee3a24b3c3570f1a9f49a5`.

`thunknames_mips` (static MIPS32 little-endian ELF, 1 KB; source
`thunknames_mips.S`, rebuild with `mipsel-linux-gnu-gcc -mno-abicalls -fno-pic
-c -o tm.o thunknames_mips.S` then `mipsel-linux-gnu-ld -static -e mips_caller
--build-id=none -o thunknames_mips tm.o`, GNU binutils 2.38) holds two
symbol-less `j release_box` entries: `0x4000e0` has a `nop` in its delay slot
(a thunk, renamed `j_release_box`) and `0x4000e8` has `addiu $a0,$a0,16` there
(a `this` adjustor, left `sub_4000e8`). `mips_caller` calls both. Pins the
delay-slot rule of `thunknames`; `tests/stages/kuna-thunknames.xml` passes 3-4.
SHA-256 `a5ea1f23af005151f08ffc647131b4bfc64ec586c6b94b3248ff1009d2791136`.

`chkstkdarwin_macho_arm64e` (arm64e, 33 KB) reaches the probe through an
`__auth_ptr` slot, the way an arm64e link calls it: `_big_e` with
`adrp x16; ldr x16,[x16,#off]; blraaz x16` and `_vla_e` with
`adrp x17; add x17,x17,#off; ldr x16,[x17]; blraa x16,x17`, each reading its
argument registers after the call. Built from `chkstkdarwin_arm64e.s` with the
`macho_arm64e_auth` recipe (clang 17.0.0 + LLD 17.0.0 from the `swift:6.0-jammy`
image):

```bash
clang -target arm64-apple-macos11 -march=armv8.5-a -c chkstkdarwin_arm64e.s -o a.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
         -undefined dynamic_lookup -e _main -o a_arm64 a.o
python3 macho_arm64e_auth.py a_arm64 chkstkdarwin_macho_arm64e
```

SHA-256 `6aabe3856ff8a876ab1efb20b8ebfff307b7484324bc38c2b26c4075b17303bc`.
`chkstkdarwin_elf_aarch64` (AArch64 ELF, 4.7 KB) is the control: `caller` calls
a defined `___chkstk_darwin` that returns 7 and returns its result plus one.
Built from `chkstkdarwin_elf_aarch64.s` (`clang --target=aarch64-linux-gnu -c`;
`ld.lld --image-base=0x8000 -z max-page-size=0x1000 -Ttext=0x10000 -e caller`,
same image), SHA-256
`2245d930f64b5b03d27212879636665fd43669d95f3830839de38d31bd36a780`. Both are
pinned by `tests/stages/kuna-chkstkdarwin.xml`.

## dyld shared cache (`dyld_cache_arm64e/`)

`dyld_cache_arm64e/` (about 29 KB in three files) is a synthetic two-image arm64e
dyld shared cache, split the way iOS 16 splits one: `dyld_shared_cache_arm64e`
(header, image table, `__TEXT`/`__DATA`/`__LINKEDIT` mappings, v3 slide info),
`.01` (a `__TEXT_STUBS` stub island), and `.symbols` (the local symbols).
`/usr/lib/libcaller.dylib` calls `/usr/lib/libcallee.dylib`'s `callee_add`
through the island at `0x180008800` and through a coalesced `__got` slot. That
slot's v3 chain links a plain pointer to an authenticated one. Its `helper_local`
is a `<redacted>` placeholder in its own symbol table, named only by `.symbols`.
It drives the `kuna_dyldcache` unit tests and `tests/stages/kuna-dyldcrossrefs.xml`.
No Apple toolchain is needed: `dyld_cache_arm64e.py` assembles the files from
the public `dyld_cache_format.h` layouts and hand-encodes the A64 bodies.
Regenerate with:

```bash
python3 dyld_cache_arm64e.py
```

### A dyld shared cache image with Objective-C metadata (`dyld_cache_objc/`, `dyld_cache_objc_v16/`)

`dyld_cache_objc/` and `dyld_cache_objc_v16/` (28 KB each, one file) are the
fixtures for `tests/stages/kuna-dyldcacheobjc.xml`: a two-image arm64e cache
whose stripped `libgreeter.dylib` carries ObjC metadata the way a cache lays it
out. The selector strings (`greet:`, `count`, `shout`) and type strings live in
`libobjc.A.dylib`'s `__OBJC_RO` region at `0x180030100`, outside every
libgreeter segment. The small method list in `__objc_methlist` carries
`0x40000000` (selectors as offsets from the selector base), `0x20000000` (type
strings too) and the uniqued and sorted flags in its two low bits.
`class_ro_t.baseMethods` has its low bit set and names a relative list of lists
(`entsize 8, count 2`): the first entry reaches that list, the second a list in
libobjc whose one method, `shout`, has its IMP in libobjc too. One
`__objc_stubs` entry loads the `count` selector through a `__objc_selrefs` slot.
The first cache's header names an ObjCOptimizationHeader (`objcOptsOffset` at
464) with `relativeMethodSelectorBaseAddressOffset`; the `_v16` cache's header
ends at `0x1D0`, before that field, so only libobjc's `objc_opt_t`
(`__objc_opt_ro`, version 16, the base at +0x28 relative to the record) says
where the selectors are. No Apple toolchain is needed. Regenerate both with:

```bash
python3 dyld_cache_objc.py
```

**Pinned VMAs:** `-[Greeter greet:]`@`0x180001800` (`n * 3 + 7`),
`-[Greeter count]`@`0x180001810` (`42`), a tail call to the stub@`0x180001820`,
a tail call to `-[Greeter shout]`@`0x180001830`, method list@`0x180001900`,
`objc_msgSend$count`@`0x180001a00`, `-[Greeter shout]`@`0x180002810`,
`class_t`@`0x180010100`, list of lists@`0x180010300`, `objc_opt_t`@`0x180030000`,
ObjCOptimizationHeader@`0x180030800`.

## Mach-O fat/universal + arm64e (PR-8)

The fat/universal + arm64e gate (`kuna-console/tests/verify_macho_fat.rs`, design
§3.4 / §3.7) reuses the two thin `macho_imports*` slices above:

- **`macho_fat`** (2-slice universal, ~97 KB) wraps `macho_imports` (x86-64,
  slice 0) + `macho_imports_arm64` (arm64, slice 1) behind a big-endian
  `fat_header` + two `fat_arch` records. `llvm-lipo`/`lipo` are **absent** in the
  container, so the fat wrapper is **hand-built** directly from the two real thin
  slices (the fat format is just a header + per-slice
  `{cputype,cpusubtype,offset,size,align}`; both slices page-aligned at
  `2^14`). The dispatch peels one slice (default x86-64; `--slice arm64` selects
  the other) before `object::File::parse`, which cannot parse a fat header.
  Rebuild: the Python snippet in `Increment 45` of the retired analysis-port log (git history)
  (read each thin slice's header, emit the wrapper) — or `llvm-lipo a b -create
  -output macho_fat` if a `lipo` is available.

- **`macho_arm64e`** (~49 KB) is the `macho_imports_arm64` fixture with its header
  `cpusubtype` flipped to `CPU_SUBTYPE_ARM64E` (2). arm64e is binary-compatible
  arm64 (same encodings plus PAC), so the real arm64 code decodes under the
  AppleSilicon v8.5-A superset spec. With `--option macho-arm64e on` the loader
  selects `AARCH64:LE:64:AppleSilicon`; off ⇒ generic `v8A`. The **load +
  spec-selection path is real**; only the cpusubtype is synthesized (no
  `clang -arch arm64e` SDK in-container — a genuine Apple-toolchain arm64e binary
  is a follow-up). Rebuild: copy `macho_imports_arm64` and overwrite the 4-byte
  cpusubtype at offset 8 with little-endian `2`.

## Mach-O Objective-C metadata (the `s1_objc` headline)

`macho_objc` (x86-64, ~16 KB) is a self-contained Objective-C Mach-O for the
ObjC metadata-recovery gate (`kuna-console/tests/verify_objc.rs`, the kuna
analog of Ghidra's `ObjcTypeMetadataAnalyzer`). Source `macho_objc.m` uses a
**root class** (`objc_root_class`) so it needs **no macOS SDK / Foundation** —
bare `clang` synthesizes the `__objc_*` metadata from the `@interface`/
`@implementation` alone:

```objc
__attribute__((objc_root_class)) @interface Greeter @end
@implementation Greeter
- (int)greet:(int)n { return n*3+7; }
@end
int main(){ return 0; }
```

Built in the `kuna-dev` container (or on a host with `clang` + the rustup
`ld64.lld`) with the **exact `macho_imports` recipe**, plus `-x` (strip local
symbols) so the IMP `-[Greeter greet:]` has NO leftover symbol — only the
`__objc_*` metadata recovers the name:

```bash
clang -target x86_64-apple-macos11 -fobjc-arc -O1 -c macho_objc.m -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch x86_64 -platform_version macos 11.0 11.0 \
       -undefined dynamic_lookup -x -e _main -o macho_objc m.o
```

ImageBase `0x100000000` (PIE). The metadata chain the pass walks:
`__DATA_CONST,__objc_classlist[0]` → `class_t`@`0x100003000` →
(`data & ~0x7`) `class_ro_t`@`0x100003098` → `.name`=`"Greeter"`,
`.baseMethods` → the **small/relative** `method_list_t`@`0x10000066c`
(`entsizeAndFlags=0x8000000c`, count 1) → `method_t` selector `"greet:"`
(via a selref), types `"i20@0:8i16"`, **IMP**@`0x100000640`. The metaclass
(`isa`@`0x100003028`) has no `+` methods. **Pinned VMAs** (`llvm-objdump
--macho -d` / a manual Mach-O parse): IMP `-[Greeter greet:]`@`0x100000640`,
`class_t Greeter`@`0x100003000`, `class_ro_t`@`0x100003098`,
`method_list_t`@`0x10000066c`. With `--option objc on` the IMP renders
`-[Greeter greet:]`; off, it is `sub_100000640`. x86-64, **no chained fixups**
(the clang on this toolchain emits classic `LC_DYLD_INFO_ONLY` rebase opcodes,
like `macho_imports`) — so this slice is also the **no-op proof** for the
chained-fixup resolver (the resolver yields an empty overlay here, and `read_ptr`
reads raw section words exactly as before).

`macho_objc_odd_imp` is the x86-64 low-bit regression twin. Its assembly source
is the same root-class metadata shape with one byte before the method label, so
the absolute `method_t.imp` is the valid odd address `0x100000641`. The byte at
`0x100000640` is padding; decompiling there demonstrates the incorrect rounding,
while the odd entry returns `n * 3 + 7`. Rebuild it without an Apple SDK:

```bash
clang -target x86_64-apple-macos11 -c macho_objc_odd_imp.s -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch x86_64 -platform_version macos 11.0 11.0 \
       -undefined dynamic_lookup -x -e _main -o macho_objc_odd_imp m.o
```

### `macho_objc_arm64` — the chained-fixup + arm64 slice (PR-O0 + PR-O2)

`macho_objc_arm64` (arm64, ~49 KB) is the **same `macho_objc.m` source** built for
arm64 **with a real `LC_DYLD_CHAINED_FIXUPS`** — the prerequisite for arm64 ObjC.
The only build-recipe change vs the x86-64 slice is the `-arch arm64` target and
the **`-fixup_chains`** linker flag, which makes `ld64.lld` emit chained fixups
(`LC_DYLD_CHAINED_FIXUPS` + `LC_DYLD_EXPORTS_TRIE`) instead of the classic
`LC_DYLD_INFO_ONLY` rebase opcodes:

```bash
clang -target arm64-apple-macos11 -fobjc-arc -O1 -c macho_objc.m -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
       -undefined dynamic_lookup -x -e _main -o macho_objc_arm64 m.o
```

Confirm it carries the chained fixups: `llvm-otool -l macho_objc_arm64 | grep
CHAINED` (or a load-command dump shows `LC_DYLD_CHAINED_FIXUPS dataoff=0xc000
datasize=0x80`). ImageBase `0x100000000` (PIE), `DYLD_CHAINED_PTR_64` (format 2,
4-byte stride). The metadata chain (read through the resolver): `__DATA_CONST,
__objc_classlist[0]` (a chained-fixup slot resolving to) → `class_t`@`0x100008000`
→ (`data & ~0x7`) `class_ro_t`@`0x100008098` → `.name`=`"Greeter"`, `.baseMethods`
→ the small/relative `method_list_t`@`0x100000618` → selector `"greet:"`, types
`"i20@0:8i16"`, **IMP**@`0x1000005f0`. **Pinned VMAs:** IMP@`0x1000005f0`,
`class_t`@`0x100008000`, `class_ro_t`@`0x100008098`, classlist slot@`0x100004000`
(raw word `0x0000000100008000`, resolves to `0x100008000`); `class_t.isa`
slot@`0x100008000` (raw word `0x0020000100008028`, **resolves to `0x100008028`** —
the raw word would be garbage without the resolver, since the `next=4` field leaks
into the high bits). With `--option objc on` the IMP renders `-[Greeter greet:]`;
off, it is `sub_1000005f0`.

The resolver (PR-O0, `s1_loader/format/macho/chained.rs`) handles plain rebase
(`DYLD_CHAINED_PTR_64`/`_64_OFFSET`) + arm64e auth-rebase
(`DYLD_CHAINED_PTR_ARM64E`/`_USERLAND`, PAC bits stripped); **bind/import-ordinal
chains are out of scope** (an external symbol's runtime address is unknown
statically, so a bind slot is left unresolved — the consumer reads the raw word
and falls back, never a wrong address). The container's in-tree `ld64.lld` emits a
`DYLD_CHAINED_PTR_64` (format 2) arm64 fixture; the arm64e auth-rebase path is
covered by the resolver's synthetic-bit-pattern unit tests
(`decode_arm64e_auth_rebase_strips_pac` et al.) since the in-container linker does
not emit an arm64e auth-fixup slice; `macho_arm64e_auth` below converts an arm64
link into one.

### `macho_arm64e_auth` — arm64e authenticated fixups and pointer-auth code

`macho_arm64e_auth` (~49 KB) is a real `CPU_SUBTYPE_ARM64E | PTRAUTH_ABI` image
(`llvm-objdump` prints `E PAC00`) with `DYLD_CHAINED_PTR_ARM64E_USERLAND24`
fixups. `ld64.lld` cannot link arm64e, so `macho_arm64e_auth.s` is linked as arm64
and `macho_arm64e_auth.py` converts the result: it flips the cpusubtype and
re-encodes every `DYLD_CHAINED_PTR_64` chain entry in the arm64e layout (8-byte
stride) in place. The code is the assembler's own pointer-auth instructions.

```bash
clang -target arm64-apple-macos11 -march=armv8.5-a -c macho_arm64e_auth.s -o a.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
         -undefined dynamic_lookup -e _main -o a_arm64 a.o
python3 macho_arm64e_auth.py a_arm64 macho_arm64e_auth
```

ImageBase `0x100000000`, `SG_READ_ONLY` on `__DATA_CONST`, no `LC_DYSYMTAB`
indirect entries (nothing goes through a stub). **Pinned VMAs:** `_helper`
`0x100000410`, `_helper2` `0x100000418`, `_tail_auth` `0x100000420` (an
`autibsp; eor x16,x30,x30,lsl #1; tbz x16,#62; brk #0xc471` check before its
tail call), `_call_auth_ptr` `0x100000448` (`blraaz` through `__auth_ptr`),
`_call_table` `0x100000468` (`blraa x8, x9` through `__const[0]`),
`_strip_check` `0x10000048c` (`autda; xpacd; cmp; b.eq; brk #0xc472`), `_main`
`0x1000004b0`. Fixups: `__const[0]`@`0x100004000` an authenticated rebase to
`_helper` (key IA, address-diversified, diversifier `0x1234`),
`__const[1]`@`0x100004008` an authenticated bind of `_ext_func`,
`__const[2]`@`0x100004010` a plain bind of `_ext_data` with addend 16,
`__auth_ptr[0]`@`0x100004018` an authenticated bind of `_ext_func`,
`__data[0]`@`0x100008000` a plain rebase to `_helper2`.

### `macho_arm64e_brk` — pointer-auth trap immediates behind ordinary guards

`macho_arm64e_brk` (16,912 bytes) is an arm64e image whose `brk #0xc47x` traps
are NOT pointer-auth checks: `_check` (`0x100000290`) is `cmp w0, #0x2a; b.ne;
mov w0, #1; ret; brk #0xc470`, `_check_x0` (`0x1000002a4`) is the bit test of
`x0` rather than `x30` (`eor x16, x0, x0, lsl #1; tbz x16, #62; brk #0xc472`),
and `_main` (`0x1000002b8`) returns 0. `ptrauthtrap` must leave both guards
(stage test `tests/stages/kuna-ptrauthtrap.xml`). It has no fixups, so only the
header's cpusubtype is flipped to `CPU_SUBTYPE_ARM64E | CPU_SUBTYPE_PTRAUTH_ABI`
after an arm64 link (Ubuntu clang 14.0.0, the rustup toolchain's `rust-lld`
20.1.8 in its `darwin` flavor standing in for `ld64.lld`):

```bash
clang -target arm64-apple-macos11 -c macho_arm64e_brk.s -o b.o
rust-lld -flavor darwin -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
         -undefined dynamic_lookup -e _main -o b_arm64 b.o
python3 -c "import struct; d = bytearray(open('b_arm64', 'rb').read()); \
struct.pack_into('<I', d, 8, 0x80000002); open('macho_arm64e_brk', 'wb').write(d)"
```

SHA-256 `3a7043abd1cdf6452a49b7fd82877aa7bb9b195c9dd9ec01cba3aa5ef9eca9d2`.

`macho_ptrslots_arm64` and `macho_ptrslots_offset_arm64` (arm64, 33 KB each)
are GH #1333's source plus one imported pointer, so their `__DATA,__data` holds
two chained-fixup rebases (`_audit_label_ptr`@`0x100004000` -> `0x100000440`,
`_audit_func_ptr`@`0x100004008` -> `_audit_target`@`0x1000003c8`) and one bind
(`_audit_import_ptr`@`0x100004010` -> `_audit_imported`). The first is
`ld64.lld`'s `DYLD_CHAINED_PTR_64` layout; the second, generated from it by
`macho_ptrslots_offset_arm64.py`, is Apple `ld64`'s `DYLD_CHAINED_PTR_64_OFFSET`
layout, whose rebase words hold image-base offsets. Source `macho_ptrslots.c`;
recipe, toolchain and SHA-256s in `macho_ptrslots_arm64.provenance`. Pinned by
`loadimage_object.rs (macho_chained_fixups_are_applied_to_the_image)`,
`chained.rs (fixture_rebases_and_binds)` and `tests/verify_dynrelocs_gate.rs`.

### `macho_objc_refs_arm64` — selector, class and super references + `__objc_stubs`

`macho_objc_refs_arm64` (arm64, ~50 KB) is the fixture for the ObjC reference-slot
naming (`analyzers/objc/kuna_objcrefs.rs`, stage test `tests/stages/kuna-objcrefs.xml`).
Source `macho_objc_refs.m`: two root classes (`Base` with `+tag`, `-greet:`,
`-count`; `Derived : Base` whose `-greet:` calls `[super greet:n]`), an `@interface
Remote` with **no implementation** (so its `_OBJC_CLASS_$_Remote` is an undefined
symbol resolved by dynamic lookup — a chained **bind** slot in `__objc_classrefs`),
and four plain functions: `use` (a selref send + a stub send), `tag` (a classref
receiver through a stub), `use2` (a stub send with an argument), `remote` (the bind
classref). The committed `macho_objc_refs_arm64.s` is `clang -S` output with three
sends hand-routed through linker stubs — the open-source clang has no
`-fobjc-msgsend-selector-stubs`, so the `adrp/ldr x1` selref load is deleted and the
`bl _objc_msgSend` replaced by `bl "_objc_msgSend$count"` (likewise `$tag`,
`$greet:`); `ld64.lld -objc_stubs_fast` then synthesizes the `__objc_stubs` section
and the selrefs the stubs load:

```bash
clang -target arm64-apple-macos11 -fno-objc-arc -O1 -S macho_objc_refs.m -o macho_objc_refs_arm64.s
# edit: route the `count`, `tag` and second `greet:` sends through `_objc_msgSend$<sel>`
clang -target arm64-apple-macos11 -c macho_objc_refs_arm64.s -o refs.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains -objc_stubs_fast \
         -undefined dynamic_lookup -x -e _main -o macho_objc_refs_arm64 refs.o
```

ImageBase `0x100000000`, `DYLD_CHAINED_PTR_64` chained fixups, `SG_READ_ONLY` on
`__DATA_CONST`. **Pinned VMAs:** `__objc_stubs`@`0x1000008c0` (three 32-byte
entries: `objc_msgSend$count`@`0x1000008c0`, `$greet:`@`0x1000008e0`,
`$tag`@`0x100000900`), `__objc_methname`@`0x100000942` (`count`, `tag`, `greet:`,
`isa`), `__objc_superrefs`@`0x1000081f0` (one slot → `class_t Derived`@`0x100008050`),
`__objc_selrefs`@`0x1000081f8` (six slots), `__objc_classrefs`@`0x100008228` (slot 0 a
rebase → `Derived`, slot 1 `0x100008230` a bind → `_OBJC_CLASS_$_Remote`),
`-[Derived greet:]` IMP@`0x1000007ec`. With `objc on` the super send reads
`objc_msgSendSuper2(&v1, sel_greet_, arg1)` with `_OBJC_CLASS_$_Derived` in the super
struct, `_use` calls `objc_msgSend$count(a0)`, `_use2` calls
`objc_msgSend$greet:(a0, 5)` and `_remote` sends to `classRef_Remote`; off, the slots
are `dat_1000081f8`/`dat_1000081f0`/`dat_100008230` and the stub is `sub_1000008c0`.

### `macho_bind_only_arm64` — a chained-fixup image with no rebase

`macho_bind_only_arm64` (arm64, ~33 KB) carries `LC_DYLD_CHAINED_FIXUPS` whose only
fixup is a **bind**: `macho_bind_only.c` is `extern int ext; void *p = &ext;` plus an
empty `main`, so the `__data` slot `p`@`0x100004000` binds `_ext` by dynamic lookup
and nothing else in the image holds a pointer. It pins that a bind-only image is
still *chained* (its slot words are packed entries, never pointers) even though the
rebase overlay is empty. Build: `clang -target arm64-apple-macos11 -O1 -c
macho_bind_only.c -o bo.o` then the `macho_objc_refs_arm64` link line without
`-objc_stubs_fast`.

### `macho_swift_names_arm64` — Swift runtime class name + Swift 5 symbol (`swiftdemangle`)

`macho_swift_names_arm64` (arm64, ~50 KB) is the Swift name-demangling fixture
(`tests/stages/kuna-swiftdemangle.xml`). No Swift toolchain is needed: its source
`macho_swift_names.m` is the `macho_objc.m` root class with two additions. The
class carries the Swift runtime name `_TtC4main7Greeter` through
`__attribute__((objc_runtime_name(...)))` — the spelling swiftc gives an `@objc
class Greeter` in module `main`, so `class_ro_t.name` is a `_Tt` name the way it
is in every Swift app — and the exported C function `count_words` carries the
Swift 5 symbol `_$s4main10countWords2ofS2i_tF` (`main.countWords(of: Swift.Int)
-> Swift.Int`, checked against `swift-demangle`) through an `asm` label. Same
recipe as `macho_objc_arm64` (chained fixups, `-x`):

```bash
clang -target arm64-apple-macos11 -fobjc-arc -O1 -c macho_swift_names.m -o m.o
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
"$LLD" -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
       -undefined dynamic_lookup -x -e _main -o macho_swift_names_arm64 m.o
```

**Pinned VMAs:** IMP `-[... greet:]`@`0x1000005f0`,
`$s4main10countWords2ofS2i_tF`@`0x1000005fc`, `_main`@`0x100000608`. With
`swiftdemangle` on (default) the two functions decompile as
`-[main.Greeter greet:]` (`--option objc on`) and `main.countWords(of:)`; with
`--option swiftdemangle off` they keep `-[_TtC4main7Greeter greet:]` and
`$s4main10countWords2ofS2i_tF`. The `_OBJC_CLASS_$__TtC4main7Greeter` data
symbol keeps the linker's spelling either way.

### `macho_rust_names_v0_x86_64` — rustc's v0 and legacy names with the Mach-O underscore

`macho_rust_names_v0_x86_64` (x86-64, 17,824 bytes, SHA-256
`1fc84594323408a137acc424dfcc02349b35de8c0990ef3f5e6a4084d792dfe5`) is a linked
`no_std` Rust executable from `macho_rust_names.rs`, its own crate mangled v0.
Mach-O prepends `_` to every symbol, so its names read `__RNv…` and the
precompiled `core` names read `__ZN4core…17h…E`. The panic handler is the v0
`__RNvCsj4CZ6flxxfE_7___rustc17rust_begin_unwind`, which every recent rustc
image carries whatever mangling the crate picks. Built with rustup's stable
rustc 1.90.0 (1159e78c4 2025-09-14), its `x86_64-apple-darwin` std and its
`rust-lld` (an LLD darwin flavor); `-S` drops the stabs that would record the
build directory, and the output is byte-identical across rebuilds:

```bash
rustc +stable --target x86_64-apple-darwin --crate-type staticlib \
      --crate-name macho_rust_names -C opt-level=1 -C panic=abort \
      -C codegen-units=1 -C symbol-mangling-version=v0 \
      -o libm_v0.a macho_rust_names.rs
LLD=$(rustc +stable --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld
"$LLD" -flavor darwin -arch x86_64 -platform_version macos 11.0 11.0 \
       -e _start -dead_strip -S -o macho_rust_names_v0_x86_64 libm_v0.a
```

**Pinned VMAs:** `macho_rust_names::geometry::manhattan`@`0x100000470`,
`macho_rust_names::sum_points`@`0x1000004a0`, `macho_rust_names::nth_x`@`0x1000004f0`,
`_start`@`0x100000520` (a C name, kept as the symbol table spells it),
`__rustc::rust_begin_unwind`@`0x100000560`. Read by
`tests/stages/kuna-macho-rust-names.xml`.

### `macho_swift_objcthunk_arm64` — Swift vtable slots named from `@objc` thunks (`swiftobjcthunk`)

`macho_swift_objcthunk_arm64` (arm64 iOS dylib, ~66 KB) is the fixture of
`kuna-console/tests/verify_swiftobjcthunk.rs`. `macho_swift_objcthunk.swift`
(classes `Replay` and `Sub`, `-Onone`) has `@objc` properties, an `@objc`
method, an `@objc class func` and an override; `macho_swift_objcthunk_probe.swift`
(`-O`) has a private class whose `doesNotRecognizeSelector:` thunk inlines the
override (a `super` send) and calls the non-`@objc` `refresh()` directly.
Built with swiftc 6.4.2 against the iPhoneOS 16.5 SDK. The SDK's Foundation
overlay is not needed: a one-line `Foundation` module (`@_exported import
ObjectiveC`) stands in for it, and `-resource-dir` points at a directory holding
only the toolchain's `apinotes`, `clang` and `shims`, so the SDK's own Swift
modules are used. Linked with `-x`, so no Swift function keeps a symbol; the
pinned VMAs come from the same link without `-x`.

```bash
echo '@_exported import ObjectiveC' > Foundation.swift
SW="swiftc -resource-dir $RD -target arm64-apple-ios16.0 -sdk $SDK"
$SW -parse-as-library -emit-module -module-name Foundation Foundation.swift -emit-module-path mods/Foundation.swiftmodule
$SW -I mods -Onone -parse-as-library -emit-object -module-name objcfix macho_swift_objcthunk.swift -o t.o
$SW -I mods -O -parse-as-library -emit-object -module-name objcfix macho_swift_objcthunk_probe.swift -o probe.o
ld64.lld -arch arm64 -platform_version ios 16.0 16.5 -dylib -o macho_swift_objcthunk_arm64 t.o probe.o \
         -syslibroot $SDK -L$SDK/usr/lib/swift -L$SDK/usr/lib -lswiftCore -lobjc -lSystem \
         -install_name @rpath/t.dylib -x
```

**Pinned VMAs:** `Replay.scrollView` getter/setter `0x4060`/`0x4130`, `Replay.count`
getter/setter `0x428c`/`0x4340`, `Replay.addFrame(timestamp:label:)` `0x4410`,
`Replay.make()` `0x4708`, `Sub.addFrame(timestamp:label:)` `0x49bc`,
`Probe.refresh()` `0x4c10`. With `swiftmetadata` on they are named
`objcfix.Replay.scrollView.getter`, …, `objcfix.Replay.addFrameWithTimestamp:label:`,
`objcfix.Replay.make`, `objcfix.Sub.addFrameWithTimestamp:label:`, and
`Probe.refresh()` stays `objcfix.Probe.vtable#3.method`; `--option swiftobjcthunk
off` gives every one its positional `vtable#N.kind` name.

### `macho_swift_objcthunk_inlined_arm64` — `@objc` thunks with inlined bodies (`swiftobjcthunk`)

`macho_swift_objcthunk_inlined_arm64` (arm64 iOS dylib, ~66 KB) is the second
fixture of `kuna-console/tests/verify_swiftobjcthunk.rs`, built from
`macho_swift_objcthunk_inlined.swift` with `-O -wmo`, the release default. In
`Gone` and `Kept` the `@objc tap()` thunk holds `tap`'s inlined body, a direct
call to the non-`@objc` `handle()`; `Gone.tap`'s own slot is left empty, and
`Kept.tap`'s survives (a subclass overrides it) as a branch to `handle()`.
`Pure.run()` is not inlined into its thunk, and the public `Sym.act(_:)` keeps
its exported symbol. No Apple SDK is needed: the source uses `-parse-stdlib`
and a two-file stand-in for the `ObjectiveC` module, so the swift:6.0 image
builds it byte-identically.

```bash
mkdir -p sdk/usr/include/objc
printf '%s\n' 'typedef struct objc_class *Class;' '__attribute__((objc_root_class))' \
  '@interface NSObject {' '  Class isa;' '}' '+ (instancetype)alloc;' '- (instancetype)init;' '@end' \
  > sdk/usr/include/objc/NSObject.h
printf 'module ObjectiveC [system] {\n  header "objc/NSObject.h"\n  export *\n}\n' > sdk/usr/include/module.modulemap
D="docker run --rm -u $(id -u):$(id -g) -e HOME=$PWD -v $PWD:$PWD -w $PWD swift:6.0"
$D swiftc -parse-stdlib -module-cache-path $PWD/mc -module-name objt -target arm64-apple-ios16.0 -sdk $PWD/sdk \
   -Xfrontend -disable-implicit-concurrency-module-import -Xfrontend -disable-implicit-string-processing-module-import \
   -O -wmo -parse-as-library -emit-object macho_swift_objcthunk_inlined.swift -o t.o
$D ld64.lld -arch arm64 -platform_version ios 16.0 16.5 -dylib -undefined dynamic_lookup \
   -install_name @rpath/objt.dylib -x -o macho_swift_objcthunk_inlined_arm64 t.o
```

**Pinned VMAs:** `Gone.handle()` `0x4000` and `Kept.handle()` `0x4054` stay
`objt.Gone.vtable#3.method` / `objt.Kept.vtable#3.method` (not `tap`),
`Pure.run()` `0x4118` is `objt.Pure.run`, and `Sym.act(_:)` `0x4280` keeps
`objt.Sym.act(_:)` rather than the selector's `act:`.

### `macho_cstringconst_arm64` — short literals nothing types `char *` (`cstringconst`)

`macho_cstringconst_arm64` (arm64 dylib at base 0, ~50 KB, from
`macho_cstringconst.c`) passes string literals where nothing gives them a
character-pointer type: `emit` passes `" ("` to a call through an untyped
function pointer whose other call site passes an integer in that slot, and
`choose` picks between `".SH"` and what an untyped callee returns, then passes
the choice to the same pointer. The literals are shorter than the string pass's
minimum and, at base 0, below the pointer lower bound, so they print as `0x610`
and `0x613` unless `cstringconst` reads them from the `__cstring` section
(`kuna-console/tests/verify_cstringconst.rs`). Built with clang 20 and `ld64.lld`:

```bash
clang -target arm64-apple-macos11 -O1 -fno-inline -c macho_cstringconst.c -o m.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
         -dylib -install_name @rpath/cs.dylib -o macho_cstringconst_arm64 m.o
llvm-strip -x macho_cstringconst_arm64
```

**Pinned VMAs:** `_emit`@`0x508`, `_choose`@`0x55c`, `__cstring`@`0x610` (`" ("`
at `0x610`, `".SH"` at `0x613`).

`macho_cstringconst_guard_arm64` (arm64 dylib at base 0, ~50 KB, from
`macho_cstringconst_guard.c`) passes integers that land inside `__cstring`
without being literals: `sized` hands `setvbuf`, which declares a `size_t`,
`0x58b` (the first byte of `"hello world"`), and `mid` passes `0x58d` (two
bytes into it) through the untyped `sink`; `lit` passes the literals `"id"` and
`"hello world"` to the same pointer. With `cstringconst` on, the two integers
stay integers and `lit`'s arguments print as literals. Built with clang 21 and
the rustup `ld64.lld` (LLD 20.1.8), SHA-256
`26d6d99dcaf49a04d3c42ba8587a1827e7775bc9d53b593d65eeae49b7d7e8cb`:

```bash
clang -target arm64-apple-macos11 -O1 -fno-inline -c macho_cstringconst_guard.c -o m.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
         -dylib -install_name @rpath/csg.dylib -o macho_cstringconst_guard_arm64 m.o
llvm-strip -x macho_cstringconst_guard_arm64
```

**Pinned VMAs:** `_sized`@`0x510`, `_mid`@`0x520`, `_lit`@`0x538`,
`__cstring`@`0x588` (`"id"` at `0x588`, `"hello world"` at `0x58b`).

### `macho_gotdata` — data imports read through `__got` (`importdata`)

`macho_gotdata` (arm64, ~50 KB) reads two imported **data** symbols through
`__DATA_CONST,__got`, for the `importdata` option
(`kuna-console/tests/verify_importdata.rs`). Source `macho_gotdata.c` declares
`extern int imported_counter;` and `extern const char *imported_name;`; at `-O1`
both readers inline into `_main`. It was built with `zig cc`, which the
devcontainer does not ship, then `llvm-strip -x` to drop the STABS debug map and
local symbols, which named the build directories:

```
zig cc -target aarch64-macos -O1 -Wl,-undefined,dynamic_lookup \
       -o macho_gotdata macho_gotdata.c
llvm-strip -x macho_gotdata
```

Each read is `adrp/ldr` of the `__got` slot (the slot holds the import's address)
followed by `ldr` through it. **Pinned VMAs:** `_main`@`0x100000448`, the `__got`
slots `imported_counter`@`0x100004000` and `imported_name`@`0x100004008`. With
`--option importdata on`, `_main` reads `imported_counter` / `imported_name`; off,
it reads `*dat_100004000` / `*dat_100004008`.

`macho_gotdata_local` (arm64, ~50 KB, from `macho_gotdata_local.c`) is the case
where the slot pointer is a named local: `_read_thrice`@`0x100000510` loads the
`imported_counter` slot (`__got`@`0x100004000`) into `x19` and reads through it
across three calls. With `importdata` on, the first read is of the slot itself and
renders `imported_counter`; the two reads through the local stay `*v1`, so the
local's assignment keeps its readers. Built with clang 14 and the `ld64.lld` that
ships with the Rust toolchain:

```bash
LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
clang -target arm64-apple-macos11 -O1 -c macho_gotdata_local.c -o m.o
"$LLD" -arch arm64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
       -e _main -o macho_gotdata_local m.o
```

### `macho_dataslots_arm64` — data-import slots by their mangling (`machodataslots`)

`macho_dataslots_arm64` (arm64, ~50 KB, from `macho_dataslots.c`) reads, through
`__got` slots, three imported data objects whose mangling says what they are — an
Objective-C class object (`_OBJC_CLASS_$_NSObject`), a Swift type's metadata
(`_$sSSN`), a C++ static data member (`__ZNSt3__15ctypeIcE2idE`) — plus the plain
C `imported_counter`, and `main` calls `imported_call` through its stub. The
indirect-symbol walk names every slot; the three marked ones are not function
inventory entries, and `importdata` renders each read as the import
(`kuna-console/tests/verify_machodataslots.rs`). Built with clang 20 and `ld64.lld`:

```bash
clang -target arm64-apple-macos11 -O1 -c macho_dataslots.c -o m.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
         -e _main -o macho_dataslots_arm64 m.o
llvm-strip -x macho_dataslots_arm64
```

**Pinned VMAs:** `_read_objc_class`@`0x100000510`, `_read_swift_metadata`@`0x100000520`,
`_read_cpp_static_member`@`0x100000530`, `_read_counter`@`0x100000540`, the stub
`imported_call`@`0x100000554`; `__got` slots `OBJC_CLASS_$_NSObject`@`0x100004000`,
`$sSSN`@`0x100004008`, `std::__1::ctype<char>::id`@`0x100004010`,
`imported_counter`@`0x100004018`.

### `macho_dataslotaddr_arm64` — data-import addresses passed on (`importdata`)

`macho_dataslotaddr_arm64` (arm64, ~50 KB, from `macho_dataslotaddr.c`) loads two
`__got` slots, an Objective-C class object (`_OBJC_CLASS_$_NSObject`) and a Swift
protocol witness table (`_$s7SwiftUI5ColorVAA4ViewAAWP`), and passes the two
addresses to an imported call without dereferencing them; `importdata` renders each
as `&<import>` (`kuna-console/tests/verify_machodataslots.rs`). Built with clang 22
and `ld64.lld`:

```bash
clang -target arm64-apple-macos11 -O1 -c macho_dataslotaddr.c -o m.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
         -e _main -o macho_dataslotaddr_arm64 m.o
llvm-strip -x macho_dataslotaddr_arm64
```

**Pinned VMAs:** `_pass_addresses`@`0x100000510`; `__got` slots
`$s7SwiftUI5ColorVAA4ViewAAWP`@`0x100004000`, `OBJC_CLASS_$_NSObject`@`0x100004008`.

### `swift_metadata_elf` — a stripped Swift executable (`swiftmetadata`)

`swift_metadata_elf` (x86-64 ELF, 14 KB) is the Swift runtime-metadata fixture
(`tests/stages/kuna-swiftmetadata.xml`, `kuna-console/tests/verify_swiftmetadata.rs`).
Its source `swift_metadata_elf.swift` declares a struct, an enum, a protocol
with a default, a class hierarchy with an override, and a struct conforming
to a local protocol and to `Hashable`, and a `main` that uses them all (so
`-O` keeps them). Built with the swiftly 6.3 toolchain and stripped of every
symbol, so only the `swift5_*` sections can name its functions:

```bash
swiftc -O -module-name metafix swift_metadata_elf.swift -o metafix
llvm-strip --strip-all -o swift_metadata_elf metafix
```

The build records the toolchain's library directory as `DT_RUNPATH`. After the
build that `.dynstr` string was overwritten in place with `$ORIGIN` padded with
NULs, so no offset or section size moved.

**Pinned VMAs** (the unstripped `metafix` symbol table, the oracle the tests
hold the pass to): `$s7metafix5PointVMa` (Point's metadata accessor)@`0x30b0`,
`$s7metafix6AnimalCMa`@`0x30d0`, `$s7metafix6AnimalC4legsSivg` (vtable slot 0,
a getter)@`0x2f60`, `$s7metafix6AnimalCACycfC` (slot 3, init)@`0x3100`,
`$s7metafix6AnimalC5soundSSyF` (slot 4)@`0x2fe0`, `$s7metafix3DogC5soundSSyF`
(Dog's slot 4)@`0x3000`, the `Square: Hashable` witnesses `hash(into:)`@`0x2ab0`
and `==`@`0x2b00`. With `--option swiftmetadata on` they decompile as
`metafix.Point.type_metadata_accessor`, `metafix.Animal.vtable#4.method`,
`<metafix.Square:Swift.Hashable>.hash(into:)`, …; off, they are `sub_<addr>`.
The `Square: Shape` (local protocol) witness table is a relocated pointer table,
which an ELF file carries as `R_X86_64_RELATIVE` addends; the pass reads those
like a Mach-O's chained-fixup rebases, so its slots are named too.

### `macho_cfstring` — Core Foundation constant strings (`cfstrings`)

`macho_cfstring` (arm64, ~50 KB) is a self-contained Mach-O carrying three
`__builtin_CFString` constants in `__DATA_CONST,__cfstring`, for the `cfstrings`
pass (`kuna-console/tests/verify_cfstring.rs`, `tests/stages/kuna-cfstrings.xml`).
Source `macho_cfstring.c` hand-builds each struct `{ ___CFConstantStringClassReference,
0x7c8 (8-bit), "<text>", <length> }` and a getter returning its address. The second
string (39 characters) is longer than one 32-byte entry and the third entry sits
right behind it: the guard that a long string never hides its neighbour. It was
built with `zig cc`, which bundles its own Mach-O linker and needs no macOS SDK
(the devcontainer does not ship zig), then `llvm-strip -S` from LLVM 20 to drop
the STABS debug map, which named the build directories (LLVM 14's `-S` leaves
Mach-O STABS in place):

```
zig cc -target aarch64-macos -O0 -Wl,-undefined,dynamic_lookup \
       -o macho_cfstring macho_cfstring.c
llvm-strip -S macho_cfstring
```

`zig cc` links a classic `LC_DYLD_INFO` image, so each entry's `char *` (into
`__TEXT,__cstring`) is a raw word (the chained path has no fixture here; it was
checked on arm64 and arm64e iOS binaries). **Pinned VMAs:** `_get_greeting`@`0x100000538` → entry@`0x100004008`
("cfstring hello"), `_get_long`@`0x100000544` → entry@`0x100004028` ("a constant
string longer than one entry"), `_get_after`@`0x100000550` → entry@`0x100004048`
("after the long one"). With `--option cfstrings on` each getter returns
`CFSTR("...")` of its string (`annotate` adds `/* cfstring@0x<entry> */`); off, it
returns the entry by its data symbol (`&_kGreeting`).

### `elf_gotdata_x86_64.so` / `elf_gotdata_aarch64.so` — ELF GOT data imports

Two `-fPIC` shared objects (~3.5 KB each) built from `elf_gotdata.c`, for the ELF
half of `importdata` (pass `elfgotimports`; `kuna-console/tests/verify_elfgotimports.rs`,
`tests/stages/kuna-elfgotimports.xml`). Each reads `imported_counter`, `environ` and
`stdout` through `R_*_GLOB_DAT` slots it leaves undefined, and `exported_value`,
which it defines (a `GLOB_DAT` to a defined, preemptible symbol). The committed
files were built with clang and LLD 22.1.8 (their `.comment` section says so), no
libc; the devcontainer's older clang + lld take the same recipe but may lay the
image out differently, so the pinned VMAs below are the committed files':

```
clang --target=x86_64-linux-gnu  -O1 -fPIC -shared -fuse-ld=lld -nostdlib \
      -Wl,--build-id=none -o elf_gotdata_x86_64.so  elf_gotdata.c
clang --target=aarch64-linux-gnu -O1 -fPIC -shared -fuse-ld=lld -nostdlib \
      -Wl,--build-id=none -o elf_gotdata_aarch64.so elf_gotdata.c
```

**Pinned VMAs.** x86-64: `get_counter`@`0x1580`, `get_env`@`0x1590`,
`get_out`@`0x15a0`, `get_exported`@`0x15b0`, `addr_exported`@`0x15c0`; GOT slots
`imported_counter`@`0x2680`, `environ`@`0x2688`, `stdout`@`0x2690`. AArch64:
`get_counter`@`0x104e4` … `addr_exported`@`0x10524` (stride 0x10); GOT slots
`0x205c0`/`0x205c8`/`0x205d0`. With `--option importdata on` the three reads are
`imported_counter` / `environ` / `stdout`; off they are `*dat_<slot>`.
`exported_value` / `&exported_value` read the same either way.

### `elf_slotvalues_x86_64.so` / `elf_slotvalues_aarch64.so` — an import's address from its slot

Two `-fPIC` shared objects (~4 KB each) built from `elf_slotvalues.c`, for the
slot-value arm of `importdata` (`tests/stages/kuna-importslotvalues.xml`). `setup`
stores `read`'s and `memcpy`'s addresses, `&imported_counter` and `hook`'s address
into hidden globals, each loaded from the import's `R_*_GLOB_DAT` slot. Each is
linked against a stub library built from `elf_slotvalues_stub.c`, so the
undefined symbols take the types its definitions give them: `read` and `memcpy`
`STT_FUNC`, `imported_counter` `STT_OBJECT`. `hook`, weak and defined nowhere,
stays `STT_NOTYPE`. The stub is not committed; the fixtures name it only as
`DT_NEEDED`. Built with zig 0.16.0:

```
for t in x86_64 aarch64; do
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -Wl,--build-id=none \
         -Wl,-soname,libslotvalues_stub.so -o libslotvalues_stub_$t.so elf_slotvalues_stub.c
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -Wl,--build-id=none \
         -o elf_slotvalues_$t.so elf_slotvalues.c libslotvalues_stub_$t.so
done
```

**Pinned VMAs.** x86-64: `setup`@`0x1420`; slots `read`@`0x2530`,
`memcpy`@`0x2538`, `imported_counter`@`0x2540`, `hook`@`0x2548`. AArch64:
`setup`@`0x10404`; slots `0x20518`/`0x20520`/`0x20528`/`0x20530`. With
`importdata` on, `setup` prints `g_read = read;`, `g_copy = memcpy;`,
`g_counter = &imported_counter;` and `g_hook = dat_<slot>;`; off, every store
reads `dat_<slot>`.

### `elf_gotaddr_x86_64.so` / `elf_gotaddr_aarch64.so` — an import's address, never read

Two `-fPIC` shared objects (3560 and 3728 bytes) built from `elf_gotaddr.c`, for the
project export's declaration of a data import the code only takes the address of
(`kuna-cli/tests/project_unit_calls.rs`). `reap` returns `wait(&imported_counter)`:
the address is loaded from the import's `R_*_GLOB_DAT` slot and nothing reads the
object. Each is linked against a stub library built from `elf_gotaddr_stub.c`, so
`imported_counter` is an `STT_OBJECT` and `wait` an `STT_FUNC`; the stub is not
committed. Built with zig 0.16.0 (clang/LLD 21.1); a rebuild is byte-identical:

```
for t in x86_64 aarch64; do
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wl,--build-id=none \
         -Wl,-soname,libgotaddr_stub.so -o libgotaddr_stub_$t.so elf_gotaddr_stub.c
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wl,--build-id=none \
         -o elf_gotaddr_$t.so elf_gotaddr.c libgotaddr_stub_$t.so
done
```

SHA-256: `elf_gotaddr_x86_64.so` `95a074d9e9878b0deaaf4cc1237f028b059f829408d7133519be45c2c4fafa51`,
`elf_gotaddr_aarch64.so` `dc5d837f86ac2e8d26284e02dc7da4312ea455219bead60c04da1e29bb661891`.
`reap`@`0x1360` (x86-64) and `0x1034c` (AArch64); GOT slots `imported_counter`@`0x24b0`
and `0x204a0`. The export prints `pid = wait(&imported_counter);`.

### `elf_gotedge_x86_64.so` / `elf_gotedge_aarch64.so` — an import's address with no sized type, or two

Two `-fPIC` shared objects (4072 and 4288 bytes) built from `elf_gotedge.c` at `-O0`, for the
project export's refusal to guess a data import's declaration
(`kuna-cli/tests/project_unit_calls.rs`). `drop` calls `free(&imported_blob)`, whose
parameter is a `void *`, so the address points to no sized type. `both` calls
`getline((char **)&imported_pair, 0, 0)` and `wait(&imported_pair)`, two imported
functions whose parameters point to different types, and `-O0` loads the address from the
import's `R_*_GLOB_DAT` slot once for each. Each is linked against a stub library built from
`elf_gotedge_stub.c`, so the imports are `STT_OBJECT` and `STT_FUNC`; the stub is not
committed. Built with zig 0.16.0; a rebuild is byte-identical:

```
for t in x86_64 aarch64; do
  zig cc -target $t-linux-gnu -O0 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wl,--build-id=none \
         -Wl,-soname,libgotedge_stub.so -o libgotedge_stub_$t.so elf_gotedge_stub.c
  zig cc -target $t-linux-gnu -O0 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wno-free-nonheap-object \
         -Wl,--build-id=none -o elf_gotedge_$t.so elf_gotedge.c libgotedge_stub_$t.so
done
```

SHA-256: `elf_gotedge_x86_64.so` `cdc814d5abca25bb2e60a14d4bc29e80bc924d5418dd972e84dc352aa9f43f80`,
`elf_gotedge_aarch64.so` `8fd4a153c322be91104ec2c05cb70659a28c616bcfc3339e01d97858ef0f8e39`.

### `elf_gotnull_x86_64.so` / `elf_gotnull_aarch64.so` — a data import named like a prelude macro

Two `-fPIC` shared objects (3304 and 3464 bytes) built from `elf_gotnull.c` at `-O1`, for the
project export's refusal of a data import whose name the recompile prelude defines as a
macro (`kuna-cli/tests/project_unit_calls.rs`). `get_null` reads an imported object named
`NULL` through its `R_*_GLOB_DAT` slot, and `get_counter` reads `imported_counter`. Each is
linked against a stub library built from `elf_gotnull_stub.c`, which defines both as objects;
the stub is not committed. Built with zig 0.16.0; a rebuild is byte-identical:

```
for t in x86_64 aarch64; do
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wl,--build-id=none \
         -Wl,-soname,libgotnull_stub.so -o libgotnull_stub_$t.so elf_gotnull_stub.c
  zig cc -target $t-linux-gnu -O1 -fPIC -shared -nostdlib -fdebug-compilation-dir=. -Wl,--build-id=none \
         -o elf_gotnull_$t.so elf_gotnull.c libgotnull_stub_$t.so
done
```

SHA-256: `elf_gotnull_x86_64.so` `d2e98d599d5516d5d92bf668e7530be10f4e3df344e2068a8cb9295a1cd654b3`,
`elf_gotnull_aarch64.so` `3defcd1d2559851cec1a2bb3c35cd2e94bb2bb52a3b7e9c9ea85ec2e49d9b1c0`.

### `macho_objc_meta_arm64` — categories, a protocol, ivars

`macho_objc_meta_arm64` (arm64, ~51 KB) is the fixture for the ObjC category /
protocol / instance-layout recovery (`analyzers/objc/kuna_objccats.rs`,
`kuna_objcprotos.rs`, `kuna_objcivars.rs`; stage test `tests/stages/kuna-objcmeta.xml`).
Source `macho_objc_meta.m`: root class `Base { Class isa; int count; double ratio;
id name; }` with `-count`/`-setCount:`/`-ratio`; protocol `Greeter` (`-greet:`
required, `-wave` optional); category `Base(Extra) <Greeter>` (`-greet:`,
`+extraTag`); `@interface Remote` with **no implementation** and its category
`Remote(Extra)` (`-remoteGreet:`, `+remoteTag`), so the category's class is an
imported (bind) class; `Sub : Remote { int x; id tag; }` whose `-[Sub x]` reads
`x` through the `__objc_ivar` offset variable (non-fragile, the superclass being
external) while `Base`'s own methods use direct offsets; `use` sends `wave` through
a linker stub. The committed `.s` is `clang -S` output with that one send routed
through `_objc_msgSend$wave` and the `.globl` dropped from the `_OBJC_IVAR_$_`
symbols so `-x` strips them as a shipped app does:

```bash
clang -target arm64-apple-macos11 -fno-objc-arc -O1 -S macho_objc_meta.m -o macho_objc_meta_arm64.s
# edit: route the `wave` send through `_objc_msgSend$wave`; delete the `.globl _OBJC_IVAR_$_*` lines
clang -target arm64-apple-macos11 -c macho_objc_meta_arm64.s -o meta.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains -objc_stubs_fast \
         -undefined dynamic_lookup -x -e _main -o macho_objc_meta_arm64 meta.o
```

**Pinned VMAs:** `-[Base ratio]`@`0x100000830`, `-[Base(Extra) greet:]`@`0x10000083c`,
`-[Sub x]`@`0x100000860` (reads the offset variable `Sub::x`@`0x100008388`),
`objc_msgSend$wave`@`0x1000008e0`, `__objc_catlist`@`0x100004020` (two entries),
`__objc_protolist`@`0x100004008` (`Greeter`), `__objc_ivar`@`0x100008378` (six
offset variables). With `objc on` the categories render `-[Base(Extra) greet:]` /
`+[Remote(Extra) remoteTag]`, `self` is `Base *` / `Sub *` and the ivars read
`self->ratio`, `self->x`; with `objcivars off` `self` stays `objc_object *` and
`-[Sub x]` reads `(int8)self + (int8)Sub::x`; with `objc off` the category methods
are `sub_10000083c`… and the ivar load is `dat_100008388`.

### `macho_objc_sdk_arm64` + `objc_sdk/Widget.h` — signatures from headers

`macho_objc_sdk_arm64` (arm64, ~50 KB) is the fixture for the `objcsdk` header
reader (`analyzers/objc/kuna_objcsdk.rs`, stage test `tests/stages/kuna-objcsdk.xml`).
Source `macho_objc_sdk.m`: a root class `Widget` **declared and never implemented**
(`setAlpha:`, `setFrame:`, `setTag:`, `isHidden`, `frame`, `insertSubview:atIndex:`)
and one function `style` that sends all six, every send routed through a linker stub
(the `.s` is `clang -S` output with each `adrp/ldr x1` selref load dropped and the
`bl _objc_msgSend` replaced by `bl "_objc_msgSend$<sel>"`), so nothing in the image
types the selectors. `objc_sdk/Widget.h` is a **hand-written** stand-in for an SDK
header (no Apple text): `typedef`s (`CGFloat`, `NSInteger`, `NS_ENUM`, an
`NSString *` typed enum, an opaque struct), a protocol with an `@optional` section,
and an `@interface` with an ivar block, properties with `getter=` / `readonly` /
`API_AVAILABLE(...)` trailers, a block parameter and by-value `CGRect`s. The
`CGRect` in the `.m` is a local four-double struct standing in for CoreGraphics'.

```bash
clang -target arm64-apple-macos11 -fno-objc-arc -O1 -S macho_objc_sdk.m -o macho_objc_sdk_arm64.s
# edit: route every send through `_objc_msgSend$<sel>` (drop the selref loads)
clang -target arm64-apple-macos11 -c macho_objc_sdk_arm64.s -o sdk.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains -objc_stubs_fast \
         -undefined dynamic_lookup -x -e _main -o macho_objc_sdk_arm64 sdk.o
```

**Pinned VMAs:** `_style`@`0x100000500`, `__objc_stubs`@`0x1000005a0` (six 32-byte
entries, `objc_msgSend$frame` first), `__objc_selrefs`@`0x100008000`. With `objc on`
alone `style` reads `objc_msgSend$setAlpha:();`; with `option objcsdk
decompiler/crates/kuna-analysis/tests/fixtures/objc_sdk` it reads
`objc_msgSend$setAlpha:(a1,a0);`, `v1 = objc_msgSend$frame(a1);` as a `CGRect` and
`objc_msgSend$setFrame:(a1,v1.x,v1.y,v1.width + 10.0,v1.height);`.

### `macho_objc_forin_arm64` + `objc_sdk/Enumeration.h` — a struct passed by address

`macho_objc_forin_arm64` (arm64, ~50 KB) is the fixture for struct-pointer
parameters read from headers (`analyzers/objc/kuna_objcsdk.rs`,
`analyzers/objc/encoding.rs`, stage test `tests/stages/kuna-objcforin.xml`).
Source `macho_objc_forin.m`: a root class `Bag` **declared and never implemented**
and one function `visit_all` whose `for (id item in bag)` loop sends
`countByEnumeratingWithState:objects:count:` with the address of the stack
enumeration state, every send routed through a linker stub (the `.s` is `clang -S`
output with each `adrp/ldr x1` selref load dropped and each `bl _objc_msgSend`
replaced by `bl "_objc_msgSend$<sel>"`). `objc_sdk/Enumeration.h` is a
**hand-written** stand-in for the SDK's fast-enumeration declarations (no Apple
text): the state as a `typedef struct { ... } NSFastEnumerationState;` and the
selector with an array parameter.

```bash
clang -target arm64-apple-macos11 -fno-objc-arc -O1 -S macho_objc_forin.m -o macho_objc_forin_arm64.s
# edit: route every send through `_objc_msgSend$<sel>` (drop the selref loads)
clang -target arm64-apple-macos11 -c macho_objc_forin_arm64.s -o forin.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains -objc_stubs_fast \
         -undefined dynamic_lookup -x -e _main -o macho_objc_forin_arm64 forin.o
```

**Pinned VMAs:** `_visit_all`@`0x100000550`, `__objc_stubs`@`0x100000680`
(`countByEnumeratingWithState:objects:count:` first, then `visit:`). With `objc on`
alone the state is eight loose words and the element reads
`*(unsigned long *)(v6 + v5 * 8)`; with `option objcsdk
decompiler/crates/kuna-analysis/tests/fixtures/objc_sdk` it is one
`NSFastEnumerationState v1` and the loop reads `v1.itemsPtr[v5]` and
`*v1.mutationsPtr`.

### `macho_objc_types_arm64` — declarations typed by class

`macho_objc_types_arm64` (arm64, ~50 KB) is the fixture for class-typed
declarations (`analyzers/objc/kuna_objcprops.rs`, stage test
`tests/stages/kuna-objctypes.xml`). Source `macho_objc_types.m`: `Base { Class
isa; int count; }` with a synthesized `count` property (attributes `Ti,N,Vcount`),
`Holder : Base { Base *inner; }` with a synthesized `inner` property
(`T@"Base",N,Vinner`), and `-[Holder innerCount]` reading `inner->count`,
`[inner count]` and `[[self inner] count]`; the `.s` routes the `inner` send
through `_objc_msgSend$inner` (same recipe as `macho_objc_meta_arm64`, `-x`
link). **Pinned VMAs:** `-[Holder innerCount]`@`0x100000740`, `-[Holder
inner]`@`0x100000798`, `-[Holder setInner:]`@`0x1000007a0`, `objc_msgSend$inner`@
`0x1000007c0`. With `objc on` the body reads `v1 = self->inner->count;`, the
getter is `Base * -[Holder inner](Holder *self, …)` and the setter takes `Base
*arg1`; with `objcivars off` the getter keeps its `Base *` return (the property
declares it) but `self` is untyped; with `objc off` everything is
`sub_<addr>(void *a0)`.

### `macho_objc_direct_arm64` — direct methods

`macho_objc_direct_arm64` (arm64, ~50 KB) is the fixture for the receiver of a
direct method (`analyzers/objc/kuna_objcdirect.rs`, stage test
`tests/stages/kuna-objcdirect.xml`). Source `macho_objc_direct.m`: `Label {
Class isa; int flags; Label *next; }` with `-[Label bump:]` and `+[Label
scale:]` declared `__attribute__((objc_direct))` and an ordinary `-[Label
flags]`. The instance method list holds `flags` alone; the two direct methods
are C functions (`bump:` takes `self` in `x0` and `n` in `w1`, with the nil
check the compiler puts in a direct method) that only their local symbols name,
so the link keeps local symbols (no `-x`):

```bash
clang -target arm64-apple-macos11 -fno-objc-arc -O1 -c macho_objc_direct.m -o direct.o
ld64.lld -arch arm64 -platform_version macos 11.0 11.0 -fixup_chains \
         -undefined dynamic_lookup -e _main -o macho_objc_direct_arm64 direct.o
```

**Pinned VMAs:** `-[Label bump:]`@`0x1000006e0`, `+[Label scale:]`@`0x1000006fc`,
`-[Label flags]`@`0x100000728`. With `objc on` `bump:` reads
`int -[Label bump:](Label *self,int a1)` with `self->flags = self->flags + a1;`
and `return self->next->flags;`.

## Stripped-PE / stripped-Mach-O entry discovery (PR-12+13)

The multi-format **entry-discovery** gate
(`kuna-console/tests/verify_multiformat_entry.rs`, design §4.1 / §5.3) proves a
*stripped* PE/Mach-O recovers its function starts with **no `--addr`**, exactly
as a stripped ELF does (`verify_s1_entry`). The two PE/Mach-O *import* fixtures
above are reused, plus one new stripped Mach-O:

- **PE:** `pe_imports_stripped.exe` (already above) — fully stripped (0 symbols,
  0 exports). The `s1_entry` PE oracles recover its functions from the entry
  point (`AddressOfEntryPoint`@`0x1400014f0`) and the **`.pdata`** exception
  directory (97 `RUNTIME_FUNCTION` records — the `.eh_frame` analog), incl.
  `main`@`0x140001592`. A bare load finds nothing; the oracles find dozens.

- **Mach-O:** `macho_func_starts_stripped` (x86-64, 16 KB) is a **stripped**
  Mach-O whose `helper`@`0x100000590` is `static` (file-local), so `ld64.lld -x`
  removes its symbol — leaving **`LC_FUNCTION_STARTS`** as the only source that
  recovers it. `macho_func_starts_stripped.c` =
  `static int helper(int n){return n*7+3;} int main(int argc,char**argv){ printf("%d\n", helper(argc)); return 0; }`.

  ```bash
  LLD=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/gcc-ld/ld64.lld
  clang -target x86_64-apple-macos11 -O0 -fno-inline -c macho_func_starts_stripped.c -o m.o
  "$LLD" -arch x86_64 -platform_version macos 11.0 11.0 -undefined dynamic_lookup \
         -e _main -x -dead_strip -o macho_func_starts_stripped m.o
  ```

  `LC_FUNCTION_STARTS` decodes (ULEB128 deltas off `__TEXT`@`0x100000000`) to
  `[0x100000550 (_main, still symboled — the entry), 0x100000590 (helper,
  stripped)]`. `collect_entries` skips the symboled `_main` and **discovers
  `0x100000590`** — the never-symboled `helper` — the load-bearing PR-13 proof.

- **Mach-O, `__unwind_info` only:** `macho_unwind_only_arm64` (arm64, 16 KB) is
  linked with `-no_function_starts -x`, so neither `LC_FUNCTION_STARTS` nor a
  symbol names its four `static` `uw_*` functions; only `__TEXT,__unwind_info`
  records their starts (each has its own stack size, so the linker does not fold
  their entries). It is the `unwindstarts` witness
  (`kuna-console/tests/verify_unwindstarts.rs`, `tests/stages/kuna-unwindstarts.xml`):
  off, the inventory is `__mh_execute_header` + `_main`; on, the four starts are
  added. Source and recipe in `macho_unwind_only_arm64.c`:

  ```bash
  clang -target arm64-apple-macos11 -O1 -fno-stack-protector -funwind-tables \
        -c macho_unwind_only_arm64.c -o t.o
  ld64.lld -arch arm64 -platform_version macos 11.0 11.0 \
        -no_function_starts -x -e _main -o macho_unwind_only_arm64 t.o
  ```

## DWARF on MinGW-PE / Mach-O (PR-11)

The multi-format **DWARF** gate (`kuna-console/tests/verify_multiformat_dwarf.rs`,
design §5.2 / §8 PR-11) proves the `s1_dwarf` pass (gimli) recovers DWARF function
names + typed signatures on PE and Mach-O, not just ELF. Both fixtures are the
per-format analog of `dwarf_stripped_x86_64`: the function names live **only** in
the debug sections (the symtab FUNC entries are stripped/renamed, `.debug_*` kept),
so a recovery by name is unambiguously DWARF-sourced. Shared source (no headers,
so it cross-compiles to macOS without an SDK; `pe_dwarf.c` / `macho_dwarf.c` carry
the identical bodies + their build recipes):
`int first_byte(char *label){return label[0];} int add(int a,int b){return a+b;} int main(void){return first_byte("kuna")+add(2,3);}`.

- **`pe_dwarf.exe`** (MinGW `-g`, ~70 KB): MinGW emits standard `.debug_*` sections
  in the PE, which `object::section_by_name(".debug_info")` finds verbatim. Built
  in the `kuna-dev` container, then the COFF-symtab FUNC entries removed (keeping
  `.debug_*`):

  ```bash
  x86_64-w64-mingw32-gcc -g -O0 pe_dwarf.c -o pe_g.exe
  x86_64-w64-mingw32-objcopy --strip-symbol first_byte --strip-symbol add \
      --strip-symbol main  pe_g.exe  pe_dwarf.exe
  ```

  Pinned VMAs (ImageBase `0x140000000`): `first_byte`@`0x140001550`,
  `add`@`0x140001564`. DWARF recovers `int4 first_byte(char *a0)` by name; a
  by-`load addr 0x140001550` decompile (the no-DWARF-name baseline) renders the
  engine's `sub_140001550` placeholder.

- **`macho_dwarf.o`** (clang `-g`, relocatable, ~2 KB): the DWARF lands in the
  `__DWARF,__debug_*` sections; `object` maps gimli's `.debug_info` → the Mach-O
  short-name `__debug_info` (its documented rule), so the *same* section loader
  reads it. A Mach-O object with `SUBSECTIONS_VIA_SYMBOLS` won't let strip drop
  its FUNC symbols (they delimit subsections), so `--redefine-sym` **renames** them
  instead (`_first_byte`→`_l0`, `_add`→`_l1`) — DWARF still names them, the symtab
  no longer does:

  ```bash
  clang -target x86_64-apple-macos11 -g -O0 -c macho_dwarf.c -o macho_dwarf.o
  llvm-objcopy --redefine-sym _first_byte=_l0 --redefine-sym _add=_l1 macho_dwarf.o
  ```

  Pinned VMAs (section-relative in the object): `first_byte`@`0x0`, `add`@`0x20`.
  Same DWARF recovery + `char *` type; `load addr 0x0` is the `sub_0` baseline.

`funcstart_patterns_x86_64` (source vendored alongside as
`funcstart_patterns_x86_64.c`): built + stripped with

  ```
  gcc -O2 -fno-asynchronous-unwind-tables -fcf-protection=none \
      -no-pie -fno-pic -fno-stack-protector \
      funcstart_patterns_x86_64.c -o funcstart_patterns_x86_64
  strip funcstart_patterns_x86_64
  ```

  The `-fno-asynchronous-unwind-tables` drops the helpers' `.eh_frame` FDEs (so the
  entry-discovery FDE oracle does not find them), `-fcf-protection=none` drops the
  ENDBR64 prefix (so the prologue is the bare `push rbx; mov rbx,rdi` shape), and
  `static` + `strip` removes every symbol for `widget`/`ext`. The `widget` helper's
  `-O2` prologue is exactly `push rbx; mov rbx,rdi` (`53 48 89 fb`) at the
  16-aligned `0x401130`, immediately preceded by gcc's 8-byte inter-function NOP
  pad `0f 1f 84 00 00 00 00 00`. That pair is the FULL upstream x86-64gcc
  `<patternpairs>` (postpattern `0x534889fb`, prepattern `0x0f1f840000000000`) but
  not a minimal-oracle shape, so `widget` is recovered ONLY by
  `--option funcstart_patterns on`. Pinned VMAs (read from the un-stripped build's
  `nm`): `widget`=`0x401130`, `ext`=`0x401170`, `main`=`0x401020`.

## PE CodeView / PDB debug record (s1_pdb PR-P0)

`pdb_min.exe` (x86-64 PE, ~2.5 KB) is a **PE carrying a CodeView/RSDS debug
record** for the PDB CodeView extractor gate
(`kuna-analysis::s1_pdb::codeview::tests::extract_pdb_min_exe_rsds_record`). When
`clang -gcodeview` builds a PE, `lld-link` writes an RSDS record (PDB GUID + age)
plus the `.pdb` path into the PE's `IMAGE_DIRECTORY_ENTRY_DEBUG` directory — the
fingerprint a later PDB-consuming pass uses to find + gate the external `.pdb`.
This fixture carries only that *record*; the matching `.pdb` is **not** needed for
PR-P0 (it lands with the PR-P1 pass). Built freestanding (own entry, no CRT) so it
links with `clang`/`lld-link` on Linux without the MSVC CRT libs (`kuna-dev`):

```bash
# (run from a clean dir; /pdbaltpath keeps the recorded path a bare filename)
clang -target x86_64-pc-windows-msvc -g -gcodeview -fuse-ld=lld -nostdlib \
      -Xlinker /entry:mainCRTStartup -Xlinker /subsystem:console \
      -Xlinker /pdbaltpath:pdb_min.pdb \
      pdb_min.c -o pdb_min.exe   # then discard the emitted pdb_min.pdb
```

`pdb_min.c` = `int add(int a,int b){return a+b;} int mainCRTStartup(void){return add(2,3);}`
(`mainCRTStartup` is the freestanding entry, so no CRT/`main` is needed). The RSDS
record, confirmed via `llvm-readobj --coff-debug-directory pdb_min.exe`:
GUID (raw 16 bytes) = `63 39 AC 61 48 FF 24 90 4C 4C 44 20 50 44 42 2E`
(canonical text `61AC3963-FF48-9024-4C4C-44205044422E`, the Microsoft mixed-endian
form), Age = `1`, PDBFileName = `pdb_min.pdb`. The GUID is content-hash-derived, so
**a rebuild produces a different GUID** — pin the checked-in binary's values as
test consts (re-read with `llvm-readobj` if you ever rebuild it).

## PE + matching PDB — the PDB-consuming pass (s1_pdb PR-P1)

`pdb_prog.exe` (x86-64 PE, ~2.5 KB) **plus its matching `pdb_prog.pdb`** (~72 KB)
is the end-to-end fixture for the PDB-consuming pass (`s1_pdb::PdbPass`, `--option
pdb on`), the kuna analog of Ghidra's `PdbUniversalAnalyzer` — the **stripped
`FUN_<addr>` → real name** recovery. When `clang -g -gcodeview` builds a PE,
`lld-link` writes BOTH the RSDS CodeView record (into the PE) **and** the matching
`.pdb` (the symbol+type streams). kuna's loader does not name functions from the
COFF symbol table, so the uniquely-named `pdb_demo_compute` is a stripped
`FUN_<addr>` *without* the `.pdb`; only the PDB `S_PUB32`/`S_GPROC32` stream
recovers it. Built freestanding (own entry, no CRT) so it links on Linux without
the MSVC CRT libs (`kuna-dev`):

```bash
# (run from a clean dir; /pdbaltpath keeps the recorded path a bare filename)
F=decompiler/crates/kuna-analysis/tests/fixtures
clang -target x86_64-pc-windows-msvc -g -gcodeview -fuse-ld=lld -nostdlib -O1 \
      -Xlinker /entry:mainCRTStartup -Xlinker /subsystem:console \
      -Xlinker /pdbaltpath:pdb_prog.pdb -Xlinker /debug \
      $F/pdb_prog.c -o $F/pdb_prog.exe      # lld-link also emits pdb_prog.pdb
```

`pdb_prog.c` defines `pdb_demo_compute(int,int)` (the distinctively-named function
the rename proves) + the freestanding entry `mainCRTStartup`. The fixture's pinned
values (read with kuna's own `s1_pdb::codeview` extractor + the `pdb` crate — the
`kuna-dev` image has no `llvm-readobj`):
- **ImageBase** = `0x140000000`; **`pdb_demo_compute` VMA** = `0x140001000` (RVA
  `0x1000`); `mainCRTStartup` VMA = `0x140001010`.
- CodeView/PDB **GUID** = `A192EC48-382A-DFBA-4C4C-44205044422E`, **Age** = `1`,
  PDBFileName = `pdb_prog.pdb` (the EXE record and the `.pdb`'s own
  `pdb_information().guid/age` agree — the fingerprint gate passes).

`pdb_prog_mismatch.pdb` (~72 KB, source `pdb_mismatch.c`, a *different* program so
its content-hash GUID differs — `3395B1A2-F530-116C-4C4C-44205044422E`) is the
**fingerprint-gate negative** fixture: supplied for `pdb_prog.exe`, its GUID does
NOT match the EXE's CodeView record, so the pass rejects it (no rename). The
matching `.exe` is not vendored (only the mismatched `.pdb` is needed). `verify_pdb.rs`
proves both: matching `.pdb` → `pdb_demo_compute`; mismatch `.pdb` → still
`FUN_*`. Note that `pdb_prog.pdb` living beside `pdb_prog.exe` is load-bearing —
that IS the sidecar the default search finds — so a test that wants the stripped
names either passes `option pdb off` or copies the EXE somewhere on its own. The GUID is content-hash-derived, so **a rebuild produces a different
GUID** — re-read both with the `s1_pdb` extractor + `pdb` crate and re-pin if you
rebuild.

`pdb_cpp.exe` (x86-64 PE, 2.5 KB) and its `pdb_cpp.pdb` are the C++ counterpart:
a namespace, a class with a virtual destructor (so the compiler emits the `??_G`
scalar deleting destructor), and its own `operator new`/`operator delete`, so it
links with no CRT. Every name is a decorated public in the `.pdb`. Built in a clean
`ubuntu:22.04` container with the fixtures directory mounted at the `/w` path the
other PDB fixtures record:

```bash
clang++-14 --target=x86_64-pc-windows-msvc -O1 -fno-rtti -fno-exceptions \
    -ffreestanding -gcodeview -g -c pdb_cpp.cpp -o /tmp/pdb_cpp.o
lld-link-14 /entry:mainCRTStartup /subsystem:console /nodefaultlib /debug \
    /pdbaltpath:pdb_cpp.pdb /out:pdb_cpp.exe /pdb:pdb_cpp.pdb /tmp/pdb_cpp.o
```

`tailcallsaved_i386` (~4.5 KB, source `tailcallsaved_i386.s`, `gcc -m32 -nostdlib
-no-pie -Wl,--build-id=none`) is the `tailcallsaved` witness: `classify` pushes
`%ebx` and `%esi` for a `-8` frame, and the run ending at its `jmp .Ljoin` is the
`addl $8,%esp` that discards the two arguments of the `call helper` above it, so
the two stack-pointer deltas cancel while both saved registers are still on the
stack and `.Ljoin` is an ordinary block of `classify`. `tests/cli/argument-cleanup-creates-false.json`
proves the whole function is kept (`| 7` from `.Ljoin`); read on the deltas alone it
ended at `return sub_804901d();` with a `tailcallframe: recovered tail call` warning.

NB: a `.pdb` (MSF container) has a minimum multi-stream page-table overhead, so
`pdb_prog.pdb` / `pdb_prog_mismatch.pdb` are ~72 KB each — the two PDBs are the only
fixtures over 32 KB (a PDB cannot be made smaller). All other fixtures are under 32
KB. **Pin load-bearing VMAs as test consts** (read via `objdump`/`readelf`/the
`s1_pdb` extractor at build time) — addresses shift across toolchains.
# `push_immediate_ret_i386` / `push_immediate_ret_i386.exe`

The ELF assembly fixture and generated PE32 image are in-repo twins of
CryptoME's unpacking entry:
an ordinary unpacker call followed by `push <encrypted OEP>; ret`. The target
section is mapped but carries the witness's encrypted bytes and no function
symbol, so a correct recovery exposes the address without inventing a static
callee. The remaining symbols are negative controls for ordinary return,
argument push before a later return, stack adjustment, stack overwrite,
computed target, conditional bypass, and the two-push call-emulation shape. The
PE fixture is generated by `push_immediate_ret_i386.py`; it preserves the input
format and mapped encrypted-target behavior of the original witness.

### Mapped ELF x86 flow boundaries

`mapped_flow_boundary_32.elf` and `mapped_flow_boundary_64.elf` are synthetic
ELF images generated by `python3 mapped_flow_boundary.py` (Apache-2.0, authored
for this repository; no third-party binary input). Each has a conditional
`mov eax,7; ret` path and a `mov ebx,5` path ending at its mapped extent.
`mapped_flow_straddle_32.elf` and `mapped_flow_straddle_64.elf` append three
zero padding bytes to the same code, so the `mov ebx,5` path decodes one mapped
`add [eax],al` and then reaches a `00` whose ModRM byte is past the mapped end,
the tail shape of a real i386 image whose last instruction is `mov cs,eax`.

`lifetimes_stack_x86_64` is authored assembly for #810: Pair/Handle reuse of one physical stack slot, an escaped global pointer, writes around calls, a partial-byte update, branches, a loop, and an indirect writer. Its `_start` checks native results; the `.S` header gives the rebuild command and `.kuna` supplies only declared types/prototypes/globals.

`lifetimes_objects_x86_64` tests logical identities for unchanged contents,
same-layout reuse, branch and loop definition families, and a partial-byte
overwrite. The assembly has six native checks; CLI tests compile emitted C
verbatim with GCC and Clang at O0/O2. Rebuild with the command in its `.S` header.

`lifetimes_temporaries_x86_64` holds multiply results at one native instruction
address and makes numeric temporaries explicit. The source `.S` gives its build
command. `_start` checks a 64-bit product and an overflowing 32-bit product;
CLI controls execute the emitted scalar C and check names on the 128-bit fallback.

`lifetimes_parameter_x86_64` covers #810 parameter-area reuse: the seventh Boolean input remains distinct from two later four-byte keys at the same stack address. Its native entry checks false -> 21 and true -> 99; CLI tests execute unchanged emitted C after ordinary and logical naming/type assertions. Rebuild with the command in the `.S` header.

`lifetimes_parameter_views_x86_64` checks eight native outcomes for aggregate
reuse of the same Boolean parameter slot: complete Pair-to-Handle replacement,
an incoming byte beside a written field, a narrow byte store, and an escaped
pointer that observes the later Handle. The CLI regressions execute unchanged
C with both compilers after logical names and types. Its `.S` header gives the
rebuild command.

`lifetimes_parameter_variants_x86_64` checks ten native outcomes for escaped
scalar parameter storage, equal-width double-to-Handle reuse, a Pair spanning
two incoming parameters, a replacement inside that Pair, and a read inside an
incoming 64-bit word. CLI tests compile unchanged C with GCC and Clang at O0/O2
after logical name/type assertions in both orders. Rebuild from its `.S` header.

`stackhome_alias_x86_64` covers #1121: a Windows x64 `reuse` stores call keys in
RCX's home slot and in its fifth argument's slot, so the overlapping stack entries
`stackviews` creates are listed out of address order. Its `_start` checks the native
logs `[12, 10, 11]` and `[12]`; `kuna-cli/tests/stack_home_aliases.rs` runs the C
printed with `stackviews on` under GCC and Clang at O0/O2. Rebuild from its `.S` header.

`storecopyeffects.c` and `storecopyeffects_{clang_O0_aarch64,clang_O2_aarch64,gcc_O0_x86_64,gcc_O2_x86_64}.o` reproduce direct stores whose pointers resolve after memory SSA guards were created. Build with `clang --target=aarch64-linux-gnu -O0|-O2 -fno-strict-aliasing -c storecopyeffects.c` and `gcc -O0|-O2 -fno-strict-aliasing -fno-pie -c storecopyeffects.c` (clang 14.0.0, gcc 11.4.0). `kuna-cli/tests/store_copy_effects.rs` recompiles the printed functions with a callback recording and changing `gi`, checking stores between calls, aliasing and distinct pointers, loads before a later store, branches, and a dead-store control. Define `STORECOPY_DRIVER` to run the original source; add `STORECOPY_HARNESS` to replace its functions with the printed C.

### Spilled pointers to local arrays

`spillstoreguard.c` exercises writes through a pointer spilled to the stack,
including constant-initialized destinations and neighbors, snapshots before
the write, disjoint elements, pointer reassignment,
repeated writes, and exported memory effects. A callback changes the pointer
through its address, and a conditional pointer writes outside the returned
element. `spilled_stack_stores.rs` recompiles the printed C with gcc and clang
at O0/O2 and checks it against the source, including output-buffer canaries.

The object fixtures were compiled at `-O0` and `-O2` with
`-fno-stack-protector -c spillstoreguard.c`: native gcc and clang for x86-64,
and clang with `--target=aarch64-linux-gnu`, `thumbv7em-none-eabi`,
`mipsel-linux-gnu`, `powerpc-linux-gnu`, and `i386-linux-gnu`. The test omits
the callback function on MIPS and PowerPC, whose external-call relocations
are not recovered from these objects; the local alias checks still run there.

`globalorder_x86_64.c` and `globalorder_trace_x86_64.c` are source-only fixtures
for the Linux x86-64 CLI roundtrip tests in `globalorder_cli.rs`. The tests build
GCC and Clang O0/O2 originals and printed-C rebuilds, checking returns and final
globals for aliasing and disjoint pointers, calls, repeated stores, and conditional
stores. A child-process hardware watchpoint separately compares the volatile
switch's actual write sequence and its read/write access sequence, including
extra writes whose final value is overwritten. Four watchpoints also check a
UID load followed by two flag stores and two UID stores, plus a scaled value
stored after its flag. The watchpoint is enabled after
the child initializes the global and disabled by process exit; no external binary
or root privileges are required. Installed compilers must build the fixtures.

### `wrappedstackaggregate.c`

Four Clang 14 objects cover Thumb little endian and ARM big endian at `-O0`
and `-O2`:

```sh
clang --target=thumbv7em-none-eabi -O0 -fno-stack-protector -c wrappedstackaggregate.c -o wrappedstackaggregate_clang_O0_thumb.o
clang --target=armebv7-none-eabi -O0 -fno-stack-protector -c wrappedstackaggregate.c -o wrappedstackaggregate_clang_O0_arm_be.o
# Repeat both commands with -O2 and O2 output names.
```

The CLI regression executes printed C after translating exact byte-piece
assignments to `memcpy`. It checks null/live callbacks, field-pointer identity,
all incoming fields, callback mutations, 16/12/8/4-byte register prefixes,
all-stack parameters, and two different struct types. Freestanding 32-bit
GCC/Clang executables preserve the target pointer/struct layout.

`wrapped_stack_tests` also covers main-entry and physical-piece mappings,
scope snapshots, same-size retyping, rejected size changes, removal, and
distinct wire storage for same-size symbols. The console regression checks
the actual serialized dataflow graph and a second decompilation of the same
function. The CLI also checks a caller with no locked function prototype.
Set `KUNA_WRAPPED_WIRE_DUMP` to
export its serialized function; the optional Ghidra smoke script
`integrations/ghidra/live-smoke/WrappedStackStorage.java` decodes the storage
with Ghidra's own consumer. Wrapped locals use temporary unique storage in
Ghidra because its stack-variable model cannot span entry SP=0.

### Partial global stores

`partial_global_load_x86_64.c` is compiled by the CLI round-trip test with GCC and Clang at `-O0` and `-O2` (`-fno-pie -no-pie -fno-strict-aliasing`). It covers partial global stores followed by an aliasing pointer read and a whole-object clear, including high/low halves, mixed byte/short offsets, branches, affine offsets, pointer phis, calls, repeated reads, volatile storage, disjoint pointers, and register/stack-passed pointer arguments alongside unrelated local spills. Printed C is rebuilt under both compilers and levels; return values and final global memory must match the native executable.

`partial_global_excluded_x86_64.c` covers repeated reads through pointers fetched from memory or returned by a call, including a memory-only pointer phi cycle and unrelated spilled local pointers. The CLI test links a separate callback stub and builds with GCC/Clang at `-O0`/`-O2`. These controls retain the existing global-store sequence with `indexaliasguard` off: only the whole-object clear, pending separate pointer provenance recovery. A machine spacebase input used by the local spill cannot establish incoming-pointer provenance.

### Discontiguous ARM xref caller

`arm_xref_bodies.py` generates little- or big-endian ARM ELF executables from
authored instruction words under Apache-2.0, without compiler or binary inputs.
The entry calls functions at `0x1500` and `0x1600`; the first branches past the
second to a direct call and an indirect call at `0x1750`. Both functions are
established by ordinary calls, independently of frame recovery. Tests generate
the images in Cargo scratch directories; no generated binary is retained.

### Authored ARM frame-recovery graphs

`arm_xref_roots.py` and `arm_context_graph.py` generate ARM/Thumb ELF
executables from authored instruction words under Apache-2.0, without compiler
or binary inputs; the generators' docstrings list their variants. The
`noreturnpool` variant places two frames that each end with a conditional
return, a call to a stub that never returns and literal-pool words: the first
pool decodes as valid instructions that fall into the next frame, the second
does not decode. Tests generate the images in Cargo scratch directories; no
generated binary is retained.
`lifetimes_partial_windows_x64` is an asset-free Windows-ABI ELF for #810.
It initializes a three-byte RGB object in the home area, then reuses the same
eight bytes for a pointer. Native controls include blue255; the CLI test executes
emitted C with GCC and Clang at O0/O2, including a logical object rename.
Rebuild with the command in its `.S` header.

`lifetimes_register_domains_x86_64` is authored assembly for #809. RAX holds
three byte-hash operands, a branch-selected Node pointer and an independent
return pointer. The native entry checks both pointer choices and the hash.
Its emitted C must compile without integer/pointer conversion errors and match
the native outcomes. Rebuild using the `.S` header; `.kuna` supplies declarations.

`lifetimes_stack_representations_x86_64` checks #810 representation transfers
through declared float/double layouts, a constant XOR and an indirect writer.
Its native entry checks thirteen results and their exact 32/64-bit words,
including negative values and signed zeros. Emitted C must preserve those bits
without treating physical call-effect INDIRECT markers as assignments.

`lifetimes_stack_snapshots_x86_64` caches a callback-mutated eight-byte word,
then reuses the frame bytes for a four-byte integer and a pointer-containing
Handle. The cached value must retain a scalar type and its original bits.
Native controls cover full-word and low-half writes across a carry; emitted C
also checks wrapping and high bits with GCC and Clang at O0/O2, before and after
name/type replay. Rebuild using the `.S` header.
The same fixture publishes a loaded frame pointer into a declared queue, with
opaque callees and mixed-width reuse. The queue's end pointer must keep its
declared pointee type rather than adopting the frame's byte-array storage view.

`sparc_external_tail.s` / `sparc_external_tail.o`: synthetic five-instruction SPARC32 external tail call with `HI22`/`LO10` relocations and an untyped provider. Rebuild with `llvm-mc -triple=sparc -filetype=obj sparc_external_tail.s -o sparc_external_tail.o`. Used by `tests/stages/kuna-sparc-external-tail.xml`.

`listing_fallthrough_x86_64.elf` and `listing_fallthrough_aarch64.elf` are
self-contained ELF images generated by `listing_fallthrough.py` with 2,048 NOPs,
spanning multiple instruction-store chunks.
`_start` returns 7; `bulk` walks the NOPs and returns 3. The generator accepts
an arbitrary NOP count for measuring whole-image Listing setup independently
of the selected function. Regenerate with
`python3 listing_fallthrough.py x86_64 2048 listing_fallthrough_x86_64.elf`
and the corresponding `aarch64` command.

### MSVC incremental-link thunk table

`thunk_table_pe_i386.exe` (1,536 bytes, PE32/i386, SHA-256
`62bed72199b0d6587b9ee6b66b62084319534542f5eb64de7720840bcaeb4214`) is a clean-room
reduction of an MSVC `/INCREMENTAL` image (GH-992): three 5-byte `jmp rel32` thunks
at `0x401000`/`0x401005`/`0x40100a`, then `sum`@`0x401010` (`push ebp` frame),
`leaf`@`0x401030` (no frame) and `start`@`0x401040`. The entry point and every call go
to a thunk. `pe32.inc`/`pe32_end.inc` are a minimal PE32 writer for `nasm -f bin`.
Rebuild from this directory with nasm 2.15:
`nasm -f bin -I . -o thunk_table_pe_i386.exe thunk_table_pe_i386.asm`.
Used by `tests/stages/kuna-thunkentry.xml` and `kuna-cli/tests/thunk_entries_cli.rs`
(`--option thunkentry`).

`iltentry_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`1f7e0971cac06ecc4d0127f44bd27a31c6face06bca9b598c9f3b052a60a93c8`) is a clean-room
incremental-link table: `start`@`0x401000` calls stub 0 only, `int3` fill pads to the
16 `jmp rel32` stubs at `0x401010`..`0x40105b`, and each stub `k` jumps to its body at
`0x401060 + 0x10*k` (`push ebp; mov ebp,esp; mov eax,3k+1; imul eax,[ebp+8]; pop ebp;
ret 4`). `.rdata` holds only the `/Brepro` debug directory. Source and recipe (clang +
lld-link) in `iltentry_pe_i386.s`. Used by `tests/stages/kuna-iltentry.xml`.

### Stripped MSVC `__ftol` helpers

`ftolsig_pe_i386.exe` (1,536 bytes, PE32/i386, no symbols, SHA-256
`68559d65abb1e49f19a12ccbe022df303ee07bf1d262434da3cb7eb77fa47f6f`) links
`ftolsig_pe_i386.s` with `ftolsig_pe_i386_f.obj` (730 bytes, SHA-256
`5fa947469a01549a75ca8bd37966488855197f567a2e4dbb781ca3129850a05d`), which is
`ftolsig_pe_i386.c` compiled by Visual C++ 2005 SP1 (`cl /O2 /c`): `_f`@`0x401150`
calls `__ftol2_sse` twice. The `.s` reassembles the VS2005 `libcmt` `ftol2.obj`
(`__ftol2_sse`@`0x401070`, `__ftol2_pentium4`@`0x401079`, `__ftol2_sse_excpt`@`0x40108c`,
`__ftol2`@`0x4010a6`) and `ftol.obj` (`__ftol`@`0x401120`) byte for byte, plus
`_ftol_unknown`@`0x401060`, the same contract in bytes no signature knows. The `.obj`'s
CodeView record carries the path it was compiled at. Recipe (clang + lld-link) in the
`.s`. Used by `tests/stages/kuna-msvcftolsig.xml`.

### A this-only call inside a framed virtual call

`epilogcleanup_pe_i386.exe` (2,560 bytes, PE32/i386, SHA-256
`0fc9190e9a244015d59d4fd1926ac54c2ed94991ca0d4dabfe4b6365b0c61af7`) is clean-room:
`steer`@`0x401000` reserves a 16-byte frame, pushes `extra` for the virtual
`Obj::message` (`ret 0x10`), calls the this-only `angle`@`0x401040` (`fld [ecx]; ret`),
pushes the remaining arguments, calls through the vtable, and ends `pop edi; pop esi;
add esp,0x10; ret 0xc`. `consts`@`0x401060` defers a `__cdecl` cleanup past
`push 3; pop ebx`. Source and recipe (clang + lld-link) in
`epilogcleanup_pe_i386.s`. Used by `tests/stages/kuna-calleeargs.xml` (#33-#37).

### Where a caller writes a callee-saved register argument

`calleeregflow_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`13a98cb4f65f9b0d97e96eb592745366b134a5c6c6fc64e969f8d8e62c5abed3`) is clean-room
(`nasm -f bin -I . -o calleeregflow_pe_i386.exe calleeregflow_pe_i386.asm`, NASM
2.15.05): `esiptr`@`0x401000` reads a pointer in ESI and is called with ESI set before
a call to `helper`@`0x401010` (which never touches ESI), as a loop pointer rewritten
after each call, and in the call's own block. `esiafter`@`0x401030`'s ESI crosses a
call to `esinear`@`0x401020`, which reads ESI itself; `ediskip`@`0x401040`'s EDI is set
on one arm of a branch; `ebxloop`@`0x401050` is called in a loop whose back edge
crosses its own call with no rewrite of EBX. Used by
`kuna-cli/tests/calleereginputs_custom.rs` (#2122).

### EAX, EDX and ECX arguments of a static function

`calleeregeax_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`fa205ca4a77da055bec2baf3be154430244c4d843c5a52723d04a4a5c13497ac`) is clean-room
(`nasm -f bin -I . -o calleeregeax_pe_i386.exe calleeregeax_pe_i386.asm`, NASM
2.15.05): `eaxarg`@`0x401000` adds a stack argument to EAX, `chained`@`0x401010` is
called with the previous call's result in EAX, `edxlate`@`0x401020` and
`ecxlate`@`0x401030` read EDX or ECX only past a branch, and `forward`@`0x401060`
hands its EAX on to `eaxarg`. `slot`@`0x401040` pushes EAX only to reserve a local,
`eaxhalf`@`0x401070` is called first thing in `unset`@`0x4010a0`, and
`sehish`@`0x401080` links an SEH frame through `fs:[0]`. `bytelocal`@`0x401160`
keeps ECX only in the slot its `push ecx` reserves, clears that slot's top byte
and hands its address to `setbyte`@`0x401180`; `stackarg`@`0x401190` tests EDX and
pushes ECX for `cdeclsum`@`0x4011b0`. The `.data` string
`Acmecor` is a slot a test overwrites with a vendor name.
`calleeregrich_pe_i386.exe` (2,048 bytes, SHA-256
`0dbc3ecd9385f04eaf1119787607141cc6f298ceadd0e1b66883974a8e468367`) is the same
source built with `-DRICH`, which puts a Rich header (a made-up `@comp.id` and
key) between the DOS and PE headers, so it stands for an image Microsoft's linker
wrote. Both used by `kuna-cli/tests/calleereginputs_custom.rs` (#2122).

### Register arguments that would cost a call or a prototype one of its own

`calleeregloss_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`2e1c996bcd21ba4b70bf50315f49d949f8405f43234f30d513ecb7ad18f2a4a8`) is clean-room
(`nasm -f bin -DRICH -I . -o calleeregloss_pe_i386.exe calleeregloss_pe_i386.asm`,
NASM 2.15.05, with a Rich header): `guessed`@`0x401050` pushes a string for the first
of two calls to `take`@`0x401020` (`ret 4`), calls through a global whose pop nothing
states, reloads `[esp+4]` and loads EDI through it for `ediarg`@`0x401030`. The stack
solver guesses that `take` pops nothing, which puts the reload on the string's slot.
`fine`@`0x4010a0` sets EDI for `plain`@`0x401040` with a `mov`. `probed`@`0x4010c0`
reads ECX and EDX after it calls `probe`@`0x401100`, which takes EAX bytes off its
caller's stack and keeps both; `relayed`@`0x401120` does too, but only hands ECX on to
`reader`@`0x401150`. Used by `kuna-cli/tests/calleereginputs_custom.rs`
(#2122).

`calleeregkeep_pe_i386.exe` (3,072 bytes, PE32/i386, SHA-256
`453e82b9e4f21c4a14769e1828e2b08b9ba79fbe388ecac23170bdf82c4245c5`) is clean-room
(`nasm -f bin -DRICH -I . -o calleeregkeep_pe_i386.exe calleeregkeep_pe_i386.asm`,
NASM 2.15.05, with a Rich header). `message`@`0x401050` takes ESI and ECX and pushes
ECX for an import below a `sub esp,40h`; `guts`@`0x401080` takes ECX and EDX and stores
EDX into a structure it hands to a callback. `guess_stub`@`0x401110`,
`guess_ptr`@`0x401170` and `guess_wide`@`0x4011d0` have the shape of `guessed` above,
with the string pushed for an import's `jmp [iat]` stub (`0x4010e0`), for a pointer, and
for a callee that pops two arguments and reads one (`0x4010f0`). `keeps`@`0x401220` holds
a pointer in EDX across a call to `mix`@`0x401240`, which takes EAX and EBX and writes
EBX unsaved. `trap`@`0x401250` takes EDI and ends one path in an `int3`, and
`init`@`0x401290` takes ESI and passes three arguments to `report`@`0x4012c0`, which
reads four: `on` prints the slot their `push ecx` reserves there. `rest`@`0x4012e0`
calls both, then `nonzero`@`0x401380`, a bool function padded with `add eax,0` and
`nop dword [eax+eax+0]`; `byval`@`0x4013e0`, which builds a by-value argument in the
slot its framed `push ecx` reserves; and `tagged`@`0x401420`, which passes that slot
to `pick`, which pops it but does not read it. None of the three reads a register,
while `relay`@`0x401440` and `relay2`@`0x401450` push ECX below their frame for a
callee that reads it, or that pops nothing and may be variadic. Used by
`kuna-cli/tests/calleereginputs_custom.rs` (#2122).

`calleeregstack_pe_i386.exe` (2,560 bytes, PE32/i386, SHA-256
`d87553a0623457b7858bf694a8e4012fa856bd2e80cabd0905d4c20102acea74`) is clean-room
(`nasm -f bin -DRICH -I . -o calleeregstack_pe_i386.exe calleeregstack_pe_i386.asm`,
NASM 2.15.05, with a Rich header). `handed`@`0x401070`, `cleaned`@`0x401090`,
`imported`@`0x4010a0` and `again`@`0x4010b0` take EAX and only push it, for a stdcall
callee, a cdecl one, `Sleep`, and a stdcall one before a call of itself;
`pair`@`0x401210` takes ECX and EDX so.
`reserved`@`0x4010e0`, `tagged`@`0x401100`, `floated`@`0x401110`, `built`@`0x401130`,
`zeroed`@`0x401150` and `unset`@`0x401170` push a register that is no argument of
theirs. Used by `kuna-cli/tests/calleereginputs_custom.rs` (#2122).

`calleeregbound_pe_i386.exe` (7,680 bytes, PE32/i386, SHA-256
`c2b403f07afdafe0721848cd4a137e2396218249daf70a38aa4f6375b30b1eec`) is clean-room
(`nasm -f bin -DRICH -I . -o calleeregbound_pe_i386.exe calleeregbound_pe_i386.asm`,
NASM 2.15.05, with a Rich header). `small`@`0x4010b0` and `huge`@`0x401130` take EAX;
`huge` has about 1,200 instructions. `saves`@`0x4010d0` saves ESI and EDI and reads
them past a call of `fail`@`0x4010c0`, which does not return: another of its calls
has padding after it. `inlined`@`0x401110`, which nothing refers to, calls
`lone`@`0x401120` without setting the EAX it takes. Used by
`kuna-cli/tests/calleereginputs_custom.rs` (#2122).

### Calls through the vtable of the object in ECX

`vcall_pe_i386.exe` (3,072 bytes, PE32/i386, SHA-256
`64e715fcf394071e1e4c9b019c1b055293c1d8ce13842e39336617b42ae3ff1b`) is clean-room:
`vcall`@`0x401000` calls a virtual member (`mov eax,[ecx]; push 5; call [eax+8]`),
`comcall`@`0x401010` a COM method that pushes the interface last,
`reserve`@`0x401020` a virtual member whose `push ecx` only reserves the slot
`fstp [esp]` fills, `ctable`@`0x401040` a C `__cdecl` table call the caller cleans
up after (`add esp,4`), `comcopy`@`0x401050` a COM method whose interface is
pushed from the register ECX was copied from, `comesi`@`0x401060` five COM calls
through ESI copied from ECX before the first of them, `crosscall`@`0x4010a0` a C
table call through ESI copied from ECX before a call that clobbers ECX,
`ecxcopy`@`0x4010c0` a virtual member whose ECX is copied from ESI before the vtable
is loaded from ESI, `gccsret`@`0x4010d0` a GCC (before 4.7) `__cdecl` member
returning a class, `this` stored at `[esp+4]` behind the hidden return pointer,
`latecopy`@`0x4011f0` a virtual member whose ECX is copied from EBX after the
vtable is loaded from EBX and the argument pushed, `lateother`@`0x401210` a call
through EBX's vtable with a second object loaded into ECX, `vepilog`@`0x401230` a
virtual member followed by another call and an epilogue that frees a frame slot
with `pop ecx`, `vouter`@`0x401250` `o->child()->take(1, 2)`, whose pushes
for `take` precede the virtual `child()` call, `vseh`@`0x401270` a virtual
member under an SEH frame whose epilogue unlinks it (`mov fs:[0],ecx`) and pops
a slot into ECX right after the call, and `vdefer`@`0x4012c0` a C `__cdecl` table
call whose cleanup is deferred past the next `__cdecl` call (`push 6; call cfn;
add esp,8`).
Source and recipe (clang + lld-link) in `vcall_pe_i386.s`. Used by
`tests/stages/kuna-calleereginputs.xml` (#18-#40) and
`decompiler/crates/kuna-cli/tests/calleereginputs_custom.rs`.

### AIF fragment of a known function

`aifbracket_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`e31f558b5ea6e9cf90810d398f0eac449c3e9a9768d182e9d78869c1df7c21f9`) is a clean-room
reduction of the GH-299 mid-body AIF entry: `start`@`0x401000` calls 22 leaf functions
(`mov eax,[esp+4]; add eax,imm8; ret`) and `dispatch`@`0x4011f0`, whose block
`.case`@`0x4011fd` is reached only through `jmp dword [ebp+12]` and opens with the leaves'
prologue before jumping back to `dispatch`'s `.join`@`0x401206`. `shared`@`0x401210`, behind
a pointer in `.rdata` and after int3 padding, also jumps to `.join`. With `aifbracket` off the
gap walk lists `sub_4011fd`; on, only `shared` stays. Rebuild from this directory with
nasm 2.15: `nasm -f bin -I . -o aifbracket_pe_i386.exe aifbracket_pe_i386.asm`. Used by
`tests/stages/kuna-aifbracket.xml`.

### AIF candidates on nop padding

`aifnoppad_pe_i386.exe` (2,048 bytes, PE32/i386, SHA-256
`0f1d68cb4dccae8c032fcf70640f38c95afab3a0516988c2a3c9dbd3a1e54259`) is a clean-room
reduction of the GH-299 padding entries: `start`@`0x401000` calls five stubs that open with
nine nops (so `nop, nop` is a shared prologue fingerprint), 16 hot-patchable leaves
(`mov edi,edi; push ebp; ...`), `relay`@`0x401220` and `hot`@`0x401230`. `relay` ends with
`ret 4` at `0x401228`, and eight nops pad to `hot`. `dead`@`0x401239` (unreferenced, opens
with `mov edi,edi` right after `hot`'s return) and `lone`@`0x40124c` (unreferenced, behind
six nops, with a prologue nothing else shares) are only found by the gap walk. With
`aifnoppad` off it lists `sub_401228` and `sub_401248` on the padding; on, it lists
`sub_401239` and `sub_40124c`. Rebuild from this directory with nasm 2.15:
`nasm -f bin -I . -o aifnoppad_pe_i386.exe aifnoppad_pe_i386.asm`. Used by
`tests/stages/kuna-aifnoppad.xml`.

### Predicated calls in a Thumb image

`condcall_le32` (500 bytes, ELF32/ARM, stripped, SHA-256
`21a41e22f33ce563c5cd6ca2060f6d678882852c35aa1e53148d350fa88bf9d2`) is a clean-room
reduction of the GH-299 predicated-call entries. `.text` opens with a Cortex-M vector table
whose reset vector is `_start`@`0x8110`, which calls `f1`@`0x8122`, `f2`@`0x8132`,
`f3`@`0x8142` (each `push {r7,lr}; bl ext; cmp r0,#n; it gt; blgt ext; pop {r7,pc}`) and
`other`@`0x8152`, which calls `ext`@`0x8164` (`adds r0,#1; bx lr`) twice. Before the fix the
`pop` after each `blgt` was listed as a function and `ext` became no-return. Regenerate from
this directory with `python3 condcall_le32.py` (no cross toolchain). Used by
`tests/stages/kuna-condcall.xml`.

### Thumb tbb switch behind the walk

`thumbswitch_le32` (804 bytes, ELF32/ARM, stripped, SHA-256
`928ec9eea909ef5e49d8bbebc255cbdba87df23d5fa4dd657c0f5de24e6f29bc`) is a clean-room
reduction of the GH-299 Cortex-M mid-body entries. `.text` opens with a Cortex-M vector table
whose reset vector is `_start`@`0x8110`, which calls 22 leaves (`push {r4,lr}; movs r4,#n;
adds r0,r0,r4; pop {r4,pc}`), `dispatch`@`0x8226` (`cmp r0,#3; bhi default; tbb [pc,r0]`,
four cases), `dispatch2`@`0x8254` (`cmp r0,#3; bcs default2; tbb [pc,r0]`, three cases and a
zero pad byte) and `dispatch3`@`0x8274` (`cmp r0,#3; bge default3; tbb [pc,r0]`, three cases
and a byte that reads as an offset to the unreferenced `lone3`@`0x8290`). Case 1 of the first
two (`0x8238`, `0x8264`) opens with the leaves' prologue and ends in its own `pop {r4,pc}`.
With `thumbswitch` off the walk stops at every `tbb` and the gap walk lists `sub_8238` and
`sub_8264`; on, the first two tables are read and their cases decoded as the dispatchers' code,
while the signed `bge` bounds nothing and `lone3` stays a function. Regenerate from this
directory with `python3 thumbswitch_le32.py` (no cross toolchain). Used by
`tests/stages/kuna-thumbswitch.xml`.

### Bounded i386 switch coverage before AIF

`x86listingswitch_i386` (8,448 bytes, stripped ELF32/i386, SHA-256
`804262970b981f41cadc18051cf62ee812312e60cd78d936a806ec0883f9e74e`) is
built from `x86listingswitch_i386.s` using the commands in its header. The entry
calls 24 leaves and `dispatch` at `0x100400`, whose unsigned four-case table
at `0x101000` is followed by an independent callback word. Case blocks at
`0x100440`, `0x100460`, `0x1004b0`, and `0x1004d0` surround the independent
function at `0x100480` and a gap. With `fast_funcdisc` off to isolate AIF,
`x86listingswitch` off lists the four cases as functions and misses the helper
at `0x100510`; on removes those case entries and discovers the helper while
keeping the independent function. The native entry checks every case, unsigned
out-of-range inputs, and the helper's marker write. Console tests compile the
actual emitted dispatcher and helper at O0/O2, exercise refusal and rollback
controls, and compare full/lean serial/parallel partitions. Used by
`tests/stages/kuna-x86listingswitch.xml`.

### A literal pool word in front of a function

`poolslide_le32` (704 bytes, ELF32/ARM, stripped, SHA-256
`73e935673fed7e49355bbda53ac363d6dc0ede3e9a49f5a2e162b1fcc41c7f04`) is a clean-room
reduction of the GH-299 literal-pool entries. `.text` opens with a Cortex-M vector table whose
reset vector is `_start`@`0x8110`, which calls 22 leaves (`movs r3,#n; adds r0,r0,r3; bx lr`),
`user`@`0x81fc` (`ldr r0,[pc,#0]; bx lr`), which loads the pool word at `0x8200`
(`0x20000124`), `taker`@`0x820c` (`adr r1,h3; adds r1,#1; bx r1`) and `namer`@`0x821c`, which
loads the pool words at `0x8224` (the address of the string `"A0pG"`@`0x822c`) and `0x8228`
(`0x20000124`). The unreferenced `lone`@`0x8204` (`adds r0,r0,r1; lsls r0,r0,#1; bx lr`)
follows the first pool, and `h3`@`0x8214` follows `taker`. A pool word's high half reads as
`movs r0,#0`, which with `lone`'s `adds`, or with the string's bytes (`adds r0,#0x41; bx lr`),
is the leaves' prologue. With `aifpoolslide` off a `mode reliable` gap walk lists `sub_8202`
and `sub_822a` on the pool words; on, it lists `sub_8204`, refuses the entry the string would
get, and keeps `h3`, whose address `adr` takes, at `0x8214`. Regenerate from this directory
with `python3 poolslide_le32.py` (no cross toolchain). Used by
`tests/stages/kuna-aifpoolslide.xml`.

### Return values a caller reads

`callerreads_x86_64_gcc_O2` (16,280 bytes, PIE x86-64, not stripped) is built from
`callerreads.c` with gcc 11.4: `gcc -O2 -o callerreads_x86_64_gcc_O2 callerreads.c`.
`triple` stores `a * 3` to `gi` from `eax` and returns it, `keep` loads `*p` into `eax`,
stores it to `gj` and `x + 1` to `gi` and returns it, `same` tail-calls `strcmp`, and
`scale` stores `a * 5` from `eax` without returning it. `main` reads `eax` after the first
three calls and ignores it after `scale`. With `callerreads` off a single-function
decompile prints all four `void`; on, `triple`, `keep` and `same` return `int` and `scale`
stays `void`. Used by `tests/stages/kuna-callerreads.xml`.

`keptarg_aarch64_clang_O1` and `keptarg_arm_clang_O1` (static, not stripped) are built
from `keptarg.c` with clang 22.1.8 and lld: `clang --target=T -O1 -ffreestanding -fno-pic
-static -nostdlib -fuse-ld=lld -Wl,-e,_start -Wl,--build-id=none -fno-stack-protector
-fno-asynchronous-unwind-tables -fno-ident`, with `T` `aarch64-unknown-linux-gnu`, or
`armv7a-unknown-linux-gnueabihf` and `-marm`. `keep_or_call` and `store_or_call` leave
their first argument in the return register on one path and tail-call `mix` on the other;
`store_only` never writes that register. Each has a caller that computes with the register
after the call, and `weak` keeps clang from using the argument there instead.
`pass_keep_or_call`, which stands before the caller that computes, only hands the result to
`mix`, and so does the one caller of `keep_or_mix`, a copy of `keep_or_call`. Used by
`tests/stages/kuna-keptarg.xml`, `tests/stages/kuna-keptarg-arm.xml` and
`decompiler/crates/kuna-cli/tests/kept_argument_returns.rs`.

`retvalue_x86_64_gcc_O2` (16,296 bytes, PIE x86-64, not stripped) is built from
`retvalue.c` with gcc 11.4: `gcc -O2 -o retvalue_x86_64_gcc_O2 retvalue.c`.
`make_cell` stores through the pointer `malloc` returned and returns it, `skip_blanks`
loads through the pointer it advances and returns it, `lookup` walks a list through the
cursor it returns, and `main` reads `rax` after each call. `reset` is `movl $0,gi;
xor %eax,%eax; movl $0,gj; ret` and `main` ignores its result; `push_cell` is
`make_cell` with a store to a global, and `main` ignores its result too. Used by
`tests/stages/kuna-retvalue.xml`.

### Functions reached only through a pointer the program takes

`pe_addrtaken_x86_64.exe` (4,096 bytes, PE32+/x86-64, SHA-256
`76d162509b080bba63ccb999d857d7c4a3d3313c401effc5b202121aac8067b8`) is a clean-room
reduction of the GH-1039 witness. `.pdata` describes only `_start`@`0x140001052`, which
calls `register`@`0x140001030`. `register` stores `lea rax,[0x140001040]` to a global and
`_start` calls the handler at `0x140001040` through it; `pre_a`@`0x140001000` and
`pre_b`@`0x140001010` are named only by relocated `.rdata` words ahead of the first
`RUNTIME_FUNCTION`. The look-alikes: a UTF-16 string at `0x140001020` (relocated and
lea'd), `runon`@`0x140001050` (lea'd, falls into `_start`), the interior address
`0x140001043`, a lea'd data blob shaped like a MinGW delay-import descriptor at
`0x1400010a0`, the computed-goto return block `0x1400010c0` (`add rsp,0x28 ; ret`) that
`interp`@`0x1400010b0` takes and jumps to through `rax`, a relocated stub past the last record at `0x1400010d0` and a lea'd
string at `0x1400010e0`. With `addrtakenentry` off the inventory is `_start`, `register`
and `interp`; on, it adds `pre_a`, `pre_b` and the handler and nothing else. Regenerate from this directory
with `python3 pe_addrtaken_x86_64.py`. Used by `tests/stages/kuna-addrtakenentry.xml` and
the `kuna_pereloccode` unit tests.

`libcnames_x86_64` (17,040 bytes, SHA-256
`45c441dd4db008a5ce8888744c43af9be5aab4a54bf3792ddb5df4a369619466`) and `libcnames_O0_x86_64`
(17,024 bytes, SHA-256 `2b91f417e177f44ff6c08c5a966bc47f7c7d11a1eb3c22ebeb7391e83c9fd343`) are
`libcnames_x86_64.c` built with Ubuntu gcc 11.4, `-O2 -fno-inline -fno-stack-protector` and
`-O0 -fno-stack-protector` (the default `_FORTIFY_SOURCE` turns the `-O2` `fgets` into
`__fgets_chk`), symbols kept. Its functions meet `open`, `read`, `write`, `close`, `strlen`,
`malloc`, `memcpy`, `fopen`, `fgets`, `strcmp`, `getpid`, `localtime`, `access` and `printf` in the
shapes the `libcnames` naming pass reads: a result held in a local, a local passed whole, two calls
naming one local, one local `strcmp` takes as `s2` and then as `s1`, a result named like a global
(`pid`) in a function that reads it and in one that does not, results whose type is the typedef `tm`, and a parameter named like a keyword (`type`).
Used by `tests/stages/kuna-libcnames.xml` and `kuna-cli/tests/library_names.rs`.

`libcnames_win32_i386.exe` (2,560 bytes, SHA-256
`5fbf1f268c6260e507fca4e05bdb289277e4d90128b94573d9cbe8bdad84179b`) and `libcnames_win32_x86_64.exe`
(3,072 bytes, SHA-256 `fc0d67734102db76d9f37754210de8797f384462d5aba445ef9ad9c2eb882401`) are
`libcnames_win32.c` built with Ubuntu clang 14.0.0 `-O2 -fno-builtin` for `i686-pc-windows-msvc` and
`x86_64-pc-windows-msvc`, linked by lld-link against `kernel32` import libraries llvm-dlltool 14 made
(the recipe is in the source header). Every Win32 call goes through the import table (`call [slot]`),
the shape whose `win32sigs` prototype `ActionDefaultParams` reads from the slot the call's own
instruction loads, and meets `CreateFileW`, `ReadFile`, `WriteFile`, `CloseHandle`, `GetProcessHeap`,
`HeapAlloc`, `HeapFree`, `LoadLibraryW`, `GetProcAddress`, `FreeLibrary`, `GetLastError`, `GetStdHandle`
and `ExitProcess` in the shapes the `libcnames` naming pass reads. Used by
`tests/stages/kuna-libcnames-win32.xml`.

`arm_frame_pool.py` generates the stripped A32 `arm_frame_pool_le32` fixture: a loaded literal that decodes as `mov r0,#0` precedes a caller that copies its input before saving LR. `arm_frame_pool` verifies frame reconciliation keeps the true entry and incoming value. `arm_frame_retain_le32` is generated by `arm_frame_retain.py`; the stage inventory test compares `armframes off` with the default A32 recovery and preserves its prior tail target.

`arm_frame_switch.py` generates a stripped A32 image whose disconnected frame dispatches a guarded `ldrls pc` switch and calls a routine that saves LR one instruction after its entry. The `arm_frame_switch` CLI tests generate it at run time; frame recovery must keep the case blocks and the late `push` inside their functions.

`lowpage_{macho_arm64,x86_64,rv64,i386,arm}` (each under 2.2 KB but the 33 KB
dylib) are GH #1364's witnesses: zero-based images that keep code or constants
below `0x1000`, where an address formed from the PC (`adrp` + `add`/`ldr`, `adr`,
`lea [rip]`, `auipc` + `addi`/`lw`, an i386 GOT-relative `lea`/`mov`, A32 and Thumb
`adr`) is a reference and the same value as a plain immediate in each image's
`control_number(s)` is not. Sources `lowpage_macho.s`, `lowpage_<arch>.S` and
`lowpage_arm.ld`; recipe, toolchain and SHA-256s in `lowpage.provenance`. Pinned by
`kuna-cli/tests/xrefs_low_page.rs`.

`rust_integer_conversions_x86_64` contains 49 authored primitive-conversion probes, with source-true prototype assertions and native C/Rust harnesses. Its provenance file records compiler flags and hashes; helpers are a separate translation unit.

`rust_integer_context_x86_64` contains fifteen authored shift, loop, and cast-boundary probes. The native C/Rust harness checks all 64 shift counts, boundary words, nested shifts, and exact callback counts. `rust_integer_context.provenance.json` records the compiler command and hashes.

`rust_store_value_harness.c` and `.rs` compare 33 complete Rust bodies emitted from the existing `go_store_value_x86_64` fixture with C at O0/O2. They check all destination and guard bytes, sibling fields, nested fields, and exact pointer/value callback counts over 324 boundary pairs. `array_store` retains an existing raw-pointer indexing error and is excluded from native compilation.

`array_address_x86_64` is an authored x86-64 ELF built with `cc -O2 -g -fno-inline -fno-pie -no-pie array_address.c array_address_helpers.c -o array_address_x86_64` (SHA-256 `477ee45558cae15d4412e642e4a6ec3bc0afbed8d1bba3d425cb17fb9b80edbc`). Its 33 functions cover array addresses and pointer-to-integer array decay. `array_address.kuna` supplies prototypes; `array_address_harness.c` and `.rs` compare complete emitted bodies at O0/O2 over readable and PROT_NONE memory, with one-past addresses, nested arrays, callback order and modular pointer bits.

### `swift_types_elf` — a stripped Swift executable with layouts (`swifttypes`)

`swift_types_elf` (x86-64 ELF, 18 KB) is the Swift type-layout fixture
(`tests/stages/kuna-swifttypes.xml`, `kuna-console/tests/verify_swifttypes.rs`).
Its source `swift_types_elf.swift` declares a struct of mixed field types
(`Pixel`: a nested struct, a `Double`, a `Bool`, a `UInt8`, a `String`, a class
reference and an optional class reference), a class hierarchy whose stored
properties are read through `self` in vtable getters (`Animal`, `Dog`,
`Sprite`), and a struct read through `self` in a protocol witness
(`Pixel.area()`). Built like `swift_metadata_elf`:

```bash
swiftc -O -module-name typefix swift_types_elf.swift -o typefix
llvm-strip --strip-all -o swift_types_elf typefix
```

Its `DT_RUNPATH` was blanked after the build the same way (`$ORIGIN` padded with
NULs in `.dynstr`).

**Expected layouts** (the unstripped code's own offsets: `Pixel.area()` reads
`0(%r13)`, `8(%r13)`, `0x19(%r13)`; `Sprite.count.getter` reads `0x60(%r13)`):
`typefix.Point {x@0, y@8}` 16 bytes; `typefix.Pixel {at@0: Point, alpha@16:
double, on@24: bool, tag@25: uint1, label@32: Swift.String, owner@48: Animal *,
shadow@56: Dog *}` 64 bytes; `typefix.Animal {isa, refcounts, legs@16,
name@24}` 40 bytes; `typefix.Dog {super@0: Animal, tricks@40}` 48 bytes;
`typefix.Sprite {isa, refcounts, origin@16: Point, pixel@32: Pixel, count@96,
mate@104}` 112 bytes.

**Pinned VMAs** (the unstripped `typefix` symbol table): `$s7typefix5PointVMa`
(Point's accessor)@`0x4110` returning `$s7typefix5PointVN`@`0x5318`,
`$s7typefix5PointVWV`@`0x52b0`, `$s7typefix5PixelVN`@`0x5398`,
`$s7typefix6SpriteCN`@`0x6790`, `$s7typefix6SpriteC5countSivg` (vtable slot 6,
a getter)@`0x3e60`, `$s7typefix6SpriteC6originAA5PointVvg` (slot 0)@`0x3cb0`,
`$s7typefix6AnimalC4legsSivg`@`0x37f0`, and the `Pixel: Shape` witnesses
`area()`@`0x2cc0` and `name.getter`@`0x2ce0`. With `swiftmetadata on` (the
layout arm `swifttypes` is on by default) the getters decompile as
`long typefix.Sprite.vtable#6.getter(typefix.Sprite *self) { … return
self->count; }` and the accessor as `swift.type_metadata *
typefix.Point.type_metadata_accessor(long request) { return
&typefix.Point.type_metadata; }`; with `swifttypes off` the getter takes no
parameter and reads `*(long *)(v2 + 0x60)`.

### `swift_ext_types_elf` — a struct nested in an extension (`swifttypes`)

`swift_ext_types_elf` (x86-64 ELF, 9.5 KB, stripped) is the fixture for a type
whose context descriptor's parent is an extension context
(`kuna-console/tests/verify_swifttypes.rs`). Its source
`swift_ext_types_elf.swift` declares `extension Int { struct Pair { lo, hi } }`
and a struct `Holder { pair: Int.Pair; count: Int }`:

```bash
swiftc -O -module-name extfix swift_ext_types_elf.swift -o swift_ext_types_elf
llvm-strip --strip-all swift_ext_types_elf
```

SHA-256: `6935ca9260321b3ed56912a451185edb29091c5e3c9c87e56cc821b3c21eec1e`.

**Expected layouts:** `Swift.Int.Pair {lo@0, hi@8}` 16 bytes and
`extfix.Holder {pair@0: Swift.Int.Pair, count@16}` 24 bytes; before the
extension context resolved, `pair` was untyped. `Holder`'s metadata accessor
(`0x2300`, `lea; xor %edx,%edx; ret`) is the last instruction of `.text`, so
only ten bytes follow its entry.

### `swift_icf_elf` — a stripped Swift executable with folded code (`swiftmetadata`)

`swift_icf_elf` (x86-64 ELF, 12 KB) is the identical-code-folding fixture
(`tests/stages/kuna-swifticf.xml`). Its source `swift_icf_elf.swift` declares
protocols `Tagged` and `Keyed` and structs whose witnesses the linker folds:
`Alpha.tag` and `Beta.tag` are both `{ 7 }` (one protocol member, two types),
`Delta.tag` and `Delta.describe()` are both `{ d * 3 }` (one type, two
members), and `Gamma.key` is its own `{ k + 11 }`. Built with function sections
and the linker's folding:

```bash
swiftc -O -module-name icffix -use-ld=lld -Xfrontend -function-sections \
  -Xlinker --icf=all swift_icf_elf.swift -o icffix
llvm-strip --strip-all -o swift_icf_elf icffix
```

Its `DT_RUNPATH` was blanked after the build the same way as
`swift_metadata_elf`'s (`$ORIGIN` padded with NULs in `.dynstr`).

**Pinned VMAs** (the unstripped `icffix` symbol table): the `Tagged.tag.getter`
witnesses of `Alpha` and `Beta` both at `0x27f0`, `Delta`'s `tag.getter` and
`describe()` witnesses both at `0x2ab0`, `Gamma`'s `Keyed.key.getter` witness
at `0x2850`, `Alpha`'s `describe()` at `0x2800`. With `swiftmetadata on` they
decompile as `<*:icffix.Tagged>.requirement#0(void)`,
`<icffix.Delta:icffix.Tagged>.requirement#0.merged#2(void)` and
`<icffix.Gamma:icffix.Keyed>.requirement#0(swift.type_metadata *Self, void
*witness_table, icffix.Gamma *self)`.
### `swift_call_elf` / `swift_call_syms_elf` — Swift methods, witnesses and a throwing call (`swiftcall`)

`swift_call_elf` (x86-64 ELF, 16 KB, stripped) and `swift_call_syms_elf` (the
same link with its symbols, 29 KB) are the Swift calling-convention fixtures
(`tests/stages/kuna-swiftcall.xml`, `kuna-cli/tests/swift_call_cli.rs`). Their
source `swift_call_elf.swift` declares a class method of two arguments
(`Account.deposit(_:fee:)`), a throwing one (`Account.withdraw(_:)`), a final
method that calls another on its own `self` (`Account.settle(_:)` calling
`fee(for:)`), a mutating struct method (`Counter.advance(by:times:)`, `self` in
r13) and a non-mutating one (`Counter.peek(_:)`, `self` exploded into its
trailing arguments), and a protocol whose witnesses a struct and a class
provide; `run` calls them and wraps the throwing call in `try?`. Built with the
swiftly 6.3 toolchain:

```bash
swiftc -O -module-name callfix swift_call_elf.swift -o swift_call_syms_elf
llvm-strip --strip-all -o swift_call_elf swift_call_syms_elf
```

Both blobs' `DT_RUNPATH` was blanked after the build the same way as
`swift_metadata_elf`'s (`$ORIGIN` padded with NULs in `.dynstr`); the checksums
are of the blanked files.

SHA-256: `swift_call_elf` `7daa276007f3cd21a6d9a35c4557507f7efc6713f595240e94c9b6e8da72dc30`,
`swift_call_syms_elf` `e7e52786c446aa427673fbcf192d71bd7111578421f556c4efa43ff27b848b1a`.

**Pinned VMAs** (the symbol table of `swift_call_syms_elf`):
`$s7callfix7AccountC7deposit_3feeS2i_SitF` (vtable slot 7)@`0x3830`,
`$s7callfix7AccountC8withdrawyS2iKF` (slot 8, throws)@`0x3870`,
`$s7callfix7AccountC6settleyS2iF`@`0x35e0`, `$s7callfix7AccountC3fee3forS2i_tF`@`0x38f0`,
`$s7callfix7CounterV7advance2by5timesySi_SitF`@`0x3660`,
`$s7callfix7CounterV4peekyS2iF`@`0x3680`, the `bump` witnesses
`$s7callfix7CounterVAA8PingableA2aDP4bumpyySiFTW`@`0x2ff0` and
`$s7callfix7AccountCAA8PingableA2aDP4bumpyySiFTW`@`0x3060`, and
`$s7callfix3runySiAA7AccountC_AA7CounterVzSitF`@`0x3490`, which sets r13 for
the virtual `deposit` call at `0x34c5`, zeroes r12 (`xor %r12d,%r12d`) before
the throwing virtual call at `0x34de` and tests it after. With `swiftmetadata
on` (`swiftcall` is on by default) the class method decompiles as
`callfix.Account.vtable#7.method(callfix.Account *self,long a1,long a2)` and
passes `self` to the virtual calls it makes on itself, the struct witness
writes `self->step`, the class witness takes `callfix.Account **self`, and
`run` passes `a0` to both virtual calls and keeps `if (v4) {
swift_release(v4); v2 = -1; }`; with symbols, `advance` takes `callfix.Counter
*self` and `run` passes it `a1`, `peek` gains no `self`, and `settle` hands its
own `self` to both `fee(for:)` calls. With `swiftcall off` the methods read
`self` from an unnamed r13, the calls pass none, and `run` returns the throwing
call's result unchecked.

### `swift_call_helper_elf` — a mutating struct call after a runtime helper (`swiftcall`)

`swift_call_helper_elf` (x86-64 ELF, 17 KB, with symbols) is the fixture for the
`swiftself` value a runtime helper call preserves (`tests/stages/kuna-swiftcall.xml`).
Its source `swift_call_helper_elf.swift` calls the mutating
`Counter.bump()` after `swift_beginAccess`, which runs between the caller
setting r13 and the call, straight-line in `once` and in a loop in `loop`:

```bash
swiftc -O -module-name helperfix swift_call_helper_elf.swift -o swift_call_helper_elf
```

Its `DT_RUNPATH` was blanked after the build the same way; the checksum is of the
blanked file.

SHA-256: `aac515b2332292701091ea7e55a4044ecb884eed10e0dd9819a862597bac942f`.

**Pinned VMAs:** `$s9helperfix4onceySiAA7CounterVz_AA3BoxCtF`@`0x2440`,
`$s9helperfix4loopySiAA7CounterVz_AA3BoxCSitF`@`0x2480`,
`$s9helperfix7CounterV4bumpyyF`@`0x2640`. With `swiftmetadata on` both calls
decompile as `helperfix.Counter.bump()(a0)`; with `swiftcall off` they pass
nothing.

### `swift_call_native_elf` — a Swift executable with C code using r12 and a class-bound protocol (`swiftcall`)

`swift_call_native_elf` (x86-64 ELF, 12 KB, SHA-256
`364ca3ac1ba7169e7f94cb680cb56d4cd8b5b3b73448a2c97560be7083f65b8a`) is built
from `swift_call_native_elf.swift` and `swift_call_native_helper.c`:

```bash
gcc -c -O1 swift_call_native_helper.c -o helper.o
swiftc -O -wmo -module-name nativefix -no-toolchain-stdlib-rpath \
  swift_call_native_elf.swift helper.o -o nativefix
llvm-objcopy --strip-all nativefix swift_call_native_elf
```

(swiftc 6.4.2, gcc 11.4.0.) `native_counter` (`0x10dc`) and `native_arm`
(`0x10fe`) zero r12, make an unrelated call and read r12 back as a value,
which no throwing call's caller does: `tests/stages/kuna-swiftcall.xml` pins
that their `__swiftcall_throws` rule stays off, so the zero stays a zero.
`<nativefix.Impl:nativefix.ClassOnly>.requirement#0` (`0xe70`) is the witness
of a class-bound protocol on a class, whose `self` is the reference itself.

### `swift_call_arm64_elf` — arm64 callers that test x21 after a throwing call (`swiftcall`)

`swift_call_arm64_elf` (arm64 ELF shared object, 11 KB, SHA-256
`5e58fe72a4d5881da74cbfc03126d367e293b6be4c2a1f077d5664a35feb813c`) is built
from `swift_call_arm64_elf.swift` and `swift_call_arm64_select.s` with the
x86-64 Linux swiftc 6.4.2 toolchain, which carries no arm64 standard library,
so the Swift part is compiled as its own minimal standard library:

```bash
swiftc -frontend -c -parse-stdlib -module-name Swift \
  -target aarch64-unknown-linux-gnu -Onone swift_call_arm64_elf.swift -o swiftpart.o
clang --target=aarch64-linux-gnu -c swift_call_arm64_select.s -o select.o
ld.lld -shared -o swift_call_arm64_elf swiftpart.o select.o
```

`Swift.doCatch(_:)` (`0x1120c`) is swiftc's debug-build caller: after the call
it copies x21 to x8, stores x8 and then tests x21 itself with `cbnz`.
`select_error` (`0x112d4`) is hand-written: the select an optimized build makes
on the error register (swiftc's x86-64 output for `(try? f(x)) ?? 7` on a typed
throw is `test r12, r12; cmovne`), here `cmp x21, #0; csel`, whose zero the
arm64 instruction loads into a temporary before comparing. With `swiftmetadata
on` both keep their error path: `doCatch` releases the error and calls `altv`,
and `select_error` returns 7 when x21 is set.

### `swift_helpers_arm64_elf` — swiftc's instantiation helpers and a lazy witness table accessor (`swifthelpers`)

`swift_helpers_arm64_elf` (arm64 ELF shared object, 9.4 KB, SHA-256
`005e06b621d27ab324be83d286e4267236d8101837544a1bbd9eb92c01f1e1b6`) is built from
`swift_helpers_arm64_elf.swift` with the x86-64 Linux swiftc 6.4.2 toolchain,
compiled as its own minimal standard library like `swift_call_arm64_elf`:

```bash
swiftc -frontend -c -parse-stdlib -module-name hf \
  -target aarch64-unknown-linux-gnu -O swift_helpers_arm64_elf.swift -o hx.o
ld.lld -shared -o hx.so hx.o          # LLD 22.1.8
llvm-objcopy --strip-all hx.so swift_helpers_arm64_elf
```

`hf.useBox(_:)` (`0x1194c`) calls `__swift_instantiateConcreteTypeFromMangledName`
(`0x112e4`, the one-argument form) on the cache at `0x31da0` for `hf.Box<hf.Unit>`
and the lazy witness table accessor of `hf.Box<hf.Unit> : hf.Shape` (`0x11328`,
cache `0x31e30`), which calls the `Abstract` helper (`0x11388`). Stripping
removes all of their names. `hf.pair(_:)` (`0x11ab8`) keeps the result of the
generic `hf.Cell` metadata accessor for two `swift_allocObject` calls.

### `swift_call_leaf_elf` — a mutating struct call after a Swift leaf call (`swiftcall`)

`swift_call_leaf_elf` (x86-64 ELF, 18 KB, with symbols) is the fixture for the
`swiftself` value a Swift callee that never reads the register leaves set
(`tests/stages/kuna-swiftcall.xml`). Its source `swift_call_leaf_elf.swift`
calls the mutating `Counter.bump(_:)`, whose enum argument leaves it without a
declared signature, after the leaf `tick(_:)` (`lea (%rdi,%rdi,2),%rax; inc
%rax; ret`), which runs between `once` setting r13 and the call:

```bash
swiftc -O -module-name leaffix swift_call_leaf_elf.swift -o swift_call_leaf_elf
```

SHA-256: `1ba763c5d3b5707bba6d8fc58f3125312745f30e8e8d63eb05ea5e6dd39c3e93`.

**Pinned VMAs:** `$s7leaffix4onceySiAA7CounterVz_SitF`@`0x2630`,
`$s7leaffix4tickyS2iF`@`0x2800`, `$s7leaffix7CounterV4bumpyyAA4StepOF`@`0x27c0`.
With `swiftmetadata on` the call decompiles as `leaffix.Counter.bump(_:)(a0,v1,0)`.

### `swift_witness_elf` — value witness tables of a struct, an enum and a generic struct (`valuewitness`)

`swift_witness_elf` (x86-64 ELF PIE, 15 KB, stripped) is the fixture of
`kuna-console/tests/verify_valuewitness.rs`. Its source `swift_witness_elf.swift`
holds `Pair` (a struct with a reference), `Shape` (a multi-payload enum, so
its table has the enum witnesses), the generic `Holder<T>`, whose table is in
its metadata pattern, and `swapIn<T>`, which moves and copies a `T` through
its metadata argument's table. Built with swiftc 6.4.2:

```bash
swiftc -O -module-name witfix swift_witness_elf.swift -o w
llvm-strip --strip-all w -o swift_witness_elf
```

SHA-256: `fd04bf395eddf3f020d11d9c07832e41f561fbba30f579e48d430a3cdaecca26`.

**Pinned VMAs** (from the same link before stripping): `$s6witfix4PairVwxx`
(destroy) `0x2970`, `$s6witfix5ShapeOwug` (getEnumTag) `0x2cc0`,
`$s6witfix6HolderVwtk` (initializeWithTake) `0x2ec0`, and `witfix.swapIn<A>`
`0x3580`, which decompiles as `(*v1->initializeWithTake)(v2,a0,a2)` and
`(*v1->initializeWithCopy)(a0,a1,a2)`.

### `swift_outlined_macho` — outlined value-witness helpers (`valuewitness`)

`swift_outlined_macho` (arm64 iOS Mach-O dylib, 71 KB, local symbols stripped)
is the second fixture of `kuna-console/tests/verify_valuewitness.rs`. Its source
`swift_outlined_macho.swift` holds structs and an enum that carry resilient
Foundation values (`Date`, `URL`, `UUID`), so swiftc copies, moves and destroys
them through outlined helpers that call one value witness. Built with swiftc
6.4.2 and the iOS 17 SDK:

```bash
swiftc -O -module-name witfix -emit-library -target arm64-apple-ios17.0 \
  swift_outlined_macho.swift -o w.dylib
llvm-strip -x w.dylib -o swift_outlined_macho
```

SHA-256: `15bbaa6a68ffb0a4f1d9a8475d3780a10c271a2ac303d5b2fb4e61f6b022aaf2`.

**Pinned VMAs** (from the same link before stripping): `outlined destroy of
witfix.Slot` `0x53f8`, `merged outlined init with copy of witfix.Stamp`
`0x4918`, `merged outlined init with take of witfix.Stamp` `0x4970`, and
`outlined init with copy of Foundation.URL?` `0x4a40`, which fetches its
metadata through `__swift_instantiateConcreteTypeFromMangledName` and stays
unnamed.

### `swift_call_free_elf` — a mutating struct call after a module function (`swiftcall`)

`swift_call_free_elf` (x86-64 ELF, 18 KB, with symbols) is the fixture for the
`swiftself` value a call to a Swift function of the module, not a member, leaves
set (`tests/stages/kuna-swiftcall.xml`). Its source `swift_call_free_elf.swift`
is `swift_call_leaf_elf.swift` with the leaf replaced by `spin(_:)`, whose body
branches (`test %rdi,%rdi; jle`), so the straight-line read of the callee's body
does not apply; `once` sets r13 (`mov %rdi,%r13`), calls `spin` and then
`Counter.bump(_:)`. Built with the swiftly 6.3 toolchain:

```bash
swiftc -O -module-name freefix swift_call_free_elf.swift -o swift_call_free_elf
```

Its `DT_RUNPATH` was blanked after the build the same way as
`swift_metadata_elf`'s (`$ORIGIN` padded with NULs in `.dynstr`); the checksum is
of the blanked file.

SHA-256: `b9f8e94c95950dda727c67e0cf527ea4650e5218f40b724503d0432ace708787`.

**Pinned VMAs:** `$s7freefix4onceySiAA7CounterVz_SitF`@`0x2610`,
`$s7freefix4spinyS2iF`@`0x27c0`, `$s7freefix7CounterV4bumpyyAA4StepOF`@`0x2780`.
With `swiftmetadata on` the call decompiles as `freefix.Counter.bump(_:)(a0,v1,0)`.

### `swift_call_spill_elf` — callers that spill the error register before testing it (`swiftcall`)

`swift_call_spill_elf` (x86-64 ELF, 11 KB, stripped, SHA-256
`b2079e1eb1793dc33332865221e30b16291533ef2cfd1f805c001d676bf95d79`) is built from
`swift_call_spill_elf.swift` and `swift_call_spill_helper.c`:

```bash
gcc -c -O1 swift_call_spill_helper.c -o helper.o
swiftc -O -wmo -module-name spillfix -no-toolchain-stdlib-rpath \
  swift_call_spill_elf.swift helper.o -o spillfix
llvm-objcopy --strip-all spillfix swift_call_spill_elf
```

(swiftc 6.3, gcc 15.3.0.) `spill_test` (`0x2836`) zeroes r12, calls the
throwing Swift function `risky` (`0x2800`), stores r12 to `8(%rsp)`, reuses r12
and tests the value it reloads from the slot: with `swiftmetadata on` the call
is a throwing call and the `-1` error path survives. `spill_moved` (`0x2874`)
moves rsp between the store and the reload, so the reload reads another slot
and its test is not the error test.

### `swift_call_hook_elf` — a C function pointer called from Swift (`swiftcall`)

`swift_call_hook_elf` (x86-64 ELF, 11 KB, stripped, SHA-256
`c058c4f13f17825674ee2476c104ba01274479951c571b44657dceaadfd4ffcf`) is the fixture for the convention an
indirect call gets in a Swift image (`kuna-console/tests/verify_swiftcall.rs`).
Its source `swift_call_hook_elf.swift` stores a `@convention(c)` closure in a
class field and calls it, and dispatches a class method through the object:

```bash
swiftc -O -wmo -module-name hookfix -no-toolchain-stdlib-rpath \
  swift_call_hook_elf.swift -o hookfix
llvm-objcopy --strip-all hookfix swift_call_hook_elf
```

**Pinned VMAs** (the unstripped symbol table): `callHook(_:_:)`@`0x22f0`, whose
`callq *0x10(%r14)` calls the C function pointer, and `measure(_:)`@`0x2320`,
whose `movq (%rdi),%rax; movq %rdi,%r13; callq *0x40(%rax)` dispatches `area()`.
With `swiftmetadata on` the first call keeps the C model and the second takes
`__swiftcall`.

### `stackcookie_pe_i386.exe` — MSVC frame cookies below a call

`stackcookie_pe_i386.exe` (3,072 bytes, PE32/i386, SHA-256
`79dcafcff03c495a9097c0ad099a2fec38ae2afff009e5082c47c4fdb65cf2a6`) is clean-room:
`gsseh`@`0x401000` pushes a `/GS` cookie (`mov eax,[___security_cookie]; xor eax,esp;
push eax`) below an SEH frame and calls a function pointer with one pushed argument,
cleaned up after it; `gsthis`@`0x401050` calls a method on `this+8` with no stack
argument under the same frame; `gsebp`@`0x401090` stores the cookie at `[ebp-4]`
(`xor eax,ebp`) and checks it in ECX before returning. Three functions push a real
argument shaped like the cookie: `keyarg`@`0x401130` (`key ^ esp` through a pointer,
no SEH frame), `keyread`@`0x401150` (the same to a direct callee that reads it, under
an SEH frame with a cookie) and `copyarg`@`0x4011a0` (a copy read back from the
cookie's slot after a call, under the same frame). Two more push one in the body
of an SEH function, through a pointer: `sehkey`@`0x4011f0` (`key ^ esp` and `7`,
under a frame with a cookie) and `sehebp`@`0x401240` (`key ^ ebp`, under an EBP
frame with no cookie). Source and recipe (clang +
lld-link) in `stackcookie_pe_i386.s`. Used by `tests/stages/kuna-stackcookie.xml`.

### `sehthiscall_pe_i386.exe` — MSVC `__thiscall` methods under SEH whose callees pop

`sehthiscall_pe_i386.exe` (3,584 bytes, PE32/i386, SHA-256
`f5d9aa13914f02368906fa734dd0b8d406195d2f1699b14c81f7ea8587ff3877`) is clean-room and
follows MSVC 8's `/O2 /GS /EHsc` prologue and epilogue (GH-2121). `runseh`@`0x401020`,
`runseh2`@`0x4010e0` and `runseh3`@`0x401170` are `__thiscall` methods with stack
parameters that link an SEH frame into `fs:[0]`, push a `/GS` cookie and call `__thiscall`
helpers ending in `ret 8`. Each also calls a destructor that frees through an import:
`dtor`@`0x401000` calls `??3@YAXPAX@Z` (`__cdecl`, from `msvcr80.dll`) and cleans up
after it, and `hdtor`@`0x4011d0` calls `?Release@@YGXPAX@Z` (`__stdcall`, from
`refcount.dll`), which pops its own argument. `runseh4`@`0x401330` and `runseh5`@`0x401390`
share `runseh3`'s frame. Each calls a framed destructor whose helper calls an import that a
declared pop alone gets wrong. `wdtor`@`0x4013f0` calls `_Check_C_return`@`0x401410`, which
calls `?_Throw_C_error@std@@YAXH@Z` (from `msvcp140.dll`). That import is `[[noreturn]]`,
and no cleanup follows the call. `gdtor`@`0x401430` calls `Publish`@`0x401440`, which calls
`int __fastcall Report(float, int)` (`?Report@@YIHMH@Z`) and pops the float that MSVC passes
on the stack. `runseh6`@`0x401460` shares the frame too, and its destructor
`fdtor`@`0x4014c0` calls `CheckFail`@`0x4014e0`, which calls `?Fail@@YAXH@Z` (from
`refcount.dll`): it does not return, is on no no-return list, and no cleanup follows. Built from `sehthiscall_pe_i386.s` with
clang 21, llvm-dlltool import libraries and lld-link (recipe in the `.s` header). Used by
`tests/stages/kuna-sehthiscall.xml`.

### `gscookie_pe_i386.exe` — the x86 `/GS` cookie check and the MSVC STL throwers

`gscookie_pe_i386.exe` (3,584 bytes, PE32/i386, SHA-256
`c87c548057076fe1bd3dcdbf2d14b3ed809b570fecdb4d24c724b3240e5f587b`) is clean-room and
follows the VS2015-2019 CRT's `__security_check_cookie`@`0x401100` (`cmp ecx,[cookie]`, a
`jne` over `ret`, `jmp __report_gsfailure`), `__report_gsfailure`@`0x401110` (an
`IsProcessorFeaturePresent` call, then the registers, flags and the caller's stack pointer
stored into a global CONTEXT) and `__raise_securityfailure`@`0x4011a0`. `launch`@`0x401000`
is `std::thread`'s launch helper under an SEH frame: it keeps the `_beginthreadex` handle
in its lowest local and calls `?_Throw_Cpp_error@std@@YAXH@Z` (from `msvcp140.dll`) twice
with no cleanup after either call. `total`@`0x4010c0` keeps a helper's result in its lowest
local. In both, ESP at the cookie check points at that local. `total_ilt`@`0x401240` is
`total` as an incremental link builds it: it calls a copy of the check through a `jmp`
stub@`0x401280`, and that copy's failure jump reaches the report through another.
`look`@`0x4012a0` has the check's bytes but jumps to `take`@`0x4012b0`, which reads
`[esp+4]`, and `user`@`0x4012c0` stores 7 there before calling it. Built from
`gscookie_pe_i386.s` with clang 21, llvm-dlltool import libraries and lld-link (recipe in
the `.s` header). Used by `tests/stages/kuna-gscookie.xml`.

### `byvalreuse_pe_i386.exe` — a by-value block reusing an earlier call's pushes

`byvalreuse_pe_i386.exe` (3,072 bytes, PE32/i386, SHA-256
`ab97c60f4da5d68072681c34334fff46e3bd0a60a1274984f4c84112631ab249`) is clean-room:
`byval`@`0x401000` copies a 32-byte struct with `rep movsd` into an outgoing block that
reuses the 12 bytes an earlier `__cdecl` call's pushes left on the stack (`sub esp,0x14`),
then calls the `__thiscall` method `take`@`0x401040`, which ends in `ret 0x20` and hands
its argument's address to a helper called through a pointer, so the purge walk cannot
settle its stack effect. `cleanup`@`0x4010d0`, `local`@`0x401100` and
`nested`@`0x401130` copy a struct with `rep movsd` at the stack pointer before a call
whose callee's own returns pop nothing (a `__cdecl` callee the caller cleans up after, an
unrelated call after a bottom-of-frame local, `g(0)` inside `f(g(0), t)`). `stray`@`0x4011d0`
does the same for a `__cdecl` callee `nf`@`0x401200` whose cold path ends in a call that
does not return, so its walk runs on through the `int3` padding into the `__stdcall`
neighbour's `ret 0x20`; `quit`@`0x401240` passes one to the `__stdcall` `qtake`@`0x401260`
(`ret 0x20`), whose other path ends in a call to `exit`@`0x401230` (named by the test);
`settle`@`0x401280` calls the `__stdcall` `note`@`0x4012b0` (`ret 4`, which the walk proves)
before its block for `take`, and `unsettled`@`0x4012c0` calls the `__stdcall`
`guess`@`0x4012f0` (`ret 4`, through a pointer, which the walk cannot settle) before its
block for `take`. Source and recipe in `byvalreuse_pe_i386.s`: clang 17 and lld-link 17 (the
`swift:6.0-jammy` Docker image ships both) reproduce it byte for byte; Ubuntu's clang 14
does not. Used by `tests/stages/kuna-repframecopy.xml` (#14-#22).

### `retpop_pe_i386.exe` — a `__stdcall` callee whose `ret 4` is its only pop evidence

`retpop_pe_i386.exe` (2,560 bytes, PE32/i386, SHA-256
`7670db6ad064bf35ce9ec9055432934ca104ae738f0a83f28907ef3311dff64d`) is clean-room:
`guess`@`0x401070` is `__stdcall` (`ret 4`) and calls `sink` through a pointer, removing
that argument itself (`add esp,4`), so the purge walk cannot place the stack pointer at
its return. `only`@`0x401030` calls `guess(r)` and returns its second parameter;
`twice`@`0x401050` calls `guess` twice and returns its second parameter. Source and
recipe in `retpop_pe_i386.s` (Homebrew clang 22 and lld-link). Used by
`tests/stages/kuna-calleepurge.xml` (#11 and #12, with `retpop` off and on).

### `callerbalance_pe_i386.exe` — undeclared imports whose pops only their callers prove

`callerbalance_pe_i386.exe` (3,584 bytes, PE32/i386, SHA-256
`2f698e7ec48ba72afb4c827f9487880c536df56ae103357cd366a6e1d5701026`) is clean-room. Its
functions call imports of an invented `pops.dll`, through a thunk (`jmp [slot]`) or through
the slot. In `one`@`0x401000`, `two`@`0x401030`, `stored`@`0x401060` and `mixed`@`0x401300`
the stack pointer at the `ret` proves what every callee pops. It proves nothing in
`framed`@`0x401090` (a frame pointer), `partial`@`0x4010e0` and `joined`@`0x401360` (a
callee that pops one of its three arguments), `failing`@`0x401150`, `before`@`0x401220` and
`after`@`0x401270` (a callee that never returns), and `jumps`@`0x401190` and
`pushed`@`0x4012c0` (a `ret` that jumps to a pushed value). Source and recipe in
`callerbalance_pe_i386.s` (Homebrew clang 22 and lld-link). Used by
`tests/stages/kuna-callerbalance.xml`.

### `interiorflow_pe_i386.exe`, `interiorseh_pe_i386.dll` — where a function's code ends (#2122)

Both are written byte for byte by their generators (`python3 interiorflow_pe_i386.py`,
`python3 interiorseh_pe_i386.py`). `interiorflow_pe_i386.exe` (1,024 bytes, SHA-256
`846061ffbe3c0672f8fd2f64a3a6b6961c1f414858c36e44726673193c6d41e5`): the entry `sub_401000`
jumps through a four-word table in `.text` at `0x401040`, its cases call `0x401070`,
`0x401080`, `0x401090` and `0x4010a0` placed after the table, and its default case calls all
four. `interiorseh_pe_i386.dll` (1,536 bytes, SHA-256
`49a3cb771486e889e582f9b724897ef3b2a483480419db3d3c18197ff7451dbe`) exports `SehInline`
(`0x10001000`, which stores its exception frame to `fs:[0]` itself) and `SehHelper`
(`0x10001060`, which installs it through a `__SEH_prolog4`-shaped helper at `0x100010a0`);
each places an `__except` block after its `ret 4` (`0x10001049`, `0x10001085`) that only the
scope table in `.rdata` reaches. Used by `kuna-cli/tests/decompile_cli.rs`.

### `dwarfpop_vararg_pe_i386.exe` — variadic slots and a cleanup pop once every pop is right

`dwarfpop_vararg_pe_i386.exe` (20,723 bytes, PE32/i386 with DWARF, SHA-256
`3948b609b3173d203d474d8c67ce5bffd9cf9a05dd4112c528663045cc6e9206`) is built from
`dwarfpop_vararg_pe_i386.c` with MinGW-w64 GCC 15.2.0 (build line in the source).
`setfuncs`@`0x401390` passes `checkversion` a `double` across two outgoing slots and then
the variadic `error` an argument in the upper one. `errorfb`@`0x401000` and
`lexerror`@`0x4010d0` (both `-O0`) leave an earlier call's argument in a slot a later
`pushfstring` does not use. `conv`@`0x40116a` is assembly without debug information that
calls `ctor`, frees its argument with `pop edx` and returns its own in EAX.
`next1`@`0x401184` (regparm, like lua's `check_next1`) and `pcallk`@`0x4011ab`
(like lua's `finishpcall`) are assembly too: their epilogue's `pop edx` frees the
slot that held their last call's argument. `tempo`@`0x4014f0` passes the variadic
`trace` two pointers in the slots its next call writes a `double` across.
`wide`@`0x401580` passes `trace` a `double` (`%f`) and a `long long` (`%lld`, `%I64d`)
from a struct, each after `takes_d` wrote a `double` across the same slots.
`setloc`@`0x4011d0` (`-O0`, like lua's `os_setlocale`) calls the msvcrt `setlocale`
import through EAX after `optstring` and `checkoption`, whose returns prove they pop
nothing. `wide_ld`@`0x4016e0` passes `trace` a `long double` (`%Lf`) after
`takes_d2` wrote a `double` across its first slot, and `strlist`@`0x401760` passes
`vjoin`, which walks a NULL-terminated list of strings, a first string `"%lld"`.
Used by `tests/stages/kuna-varargstale.xml`.

### `varargstale_ld_x86_64` — a stack-passed long double on x86-64, off target

`varargstale_ld_x86_64` (18,168 bytes, x86-64 PIE with DWARF, dynamically linked
against glibc, SHA-256
`bf56df87c705fe259428769600d159df3dd2108174d14e5e54d3c1b1b5d430c6`) is built from
`varargstale_ld_x86_64.c` with Ubuntu GCC 11.4.0 (build line in the source). `human`
passes `sprintf` the `long double` `adjust_value` returns, on the stack where
`adjust_value`'s own argument was, the shape of coreutils `human_readable`. The x86-32
variadic-slot rules must not run there. Used by `tests/stages/kuna-varargstale.xml`.

### `dwarfpop_settle_pe_i386.exe` — declared MinGW callees among guessed pops

`dwarfpop_settle_pe_i386.exe` (15,963 bytes, PE32/i386 with DWARF, SHA-256
`18a3dcf4c194c7a2dc2417673d161635dd7dd5329fa0b83e6d4d381533225529`) is built from `dwarfpop_settle_pe_i386.c` with
MinGW-w64 GCC 15.2.0 (build line in the source). `smtp_send`@`0x401060` calls `lstrcpyA`
and `htons` through registers and the GCC-local `resolve` and `send_server`, which take
their arguments in EAX/EDX/ECX. `setfuncs`@`0x401220` calls `checkstack`@`0x401000`,
assembly without debug information that reads three arguments and pops none, between
declared callees. Used by `tests/stages/kuna-dwarfpopsettle.xml`.

### `vcmp_carry_a32.o` — ARM conditions on the carry after `vcmp`

`vcmp_carry_a32.o` (620 bytes, ELF32 little-endian ARM relocatable, SHA-256
`066344f66e6f1508962ff4139087e0eed36e27019a7e8c4bcfa51d70e95237ec`) is built from
`vcmp_carry_a32.s` (`clang --target=armv7a-linux-gnueabihf -mfloat-abi=hard
-mfpu=vfpv3-d16 -c vcmp_carry_a32.s -o vcmp_carry_a32.o`, clang 22.1.8). `a32_hi`,
`a32_ls`, `a32_cs` and `a32_cc` branch on that condition after `vcmp.f64 d0, d1;
vmrs APSR_nzcv, fpscr`, and `a32_cs_zero` on `cs` after `vcmpe.f32 s0, #0`; each
returns 5 when the branch is taken and 3 otherwise. Used by
`tests/stages/kuna-vcmp-carry.xml`.

### `framerecord_a64.so` — an AArch64 frame record in optimized and unoptimized code

`framerecord_a64.so` (6168 bytes, SHA-256
`7657181b50ff256b5cd767f0484798afc343d117a8b93606b969ff4b0c1f304b`) is
`framerecord_a64_o2.c` and `framerecord_a64_gr.c` at -O2, `framerecord_a64_o0.c` at -O0,
`framerecord_a64_clang.c` at Clang's -O2 and the authored `framerecord_a64_exit.s`, linked
together; Ubuntu GCC 15.2.0, GNU as 2.46 and Ubuntu clang 21.1.8, not stripped:

```sh
aarch64-linux-gnu-gcc -O2 -fno-stack-protector -fPIC -c framerecord_a64_o2.c -o o2.o
aarch64-linux-gnu-gcc -O0 -fPIC -c framerecord_a64_o0.c -o o0.o
aarch64-linux-gnu-gcc -c framerecord_a64_exit.s -o frx.o
aarch64-linux-gnu-gcc -O2 -mgeneral-regs-only -fno-stack-protector -fPIC -c framerecord_a64_gr.c -o gr.o
clang-21 --target=aarch64-linux-gnu -O2 -fPIC -c framerecord_a64_clang.c -o clang.o
aarch64-linux-gnu-gcc -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=4096 \
  -Wl,-z,norelro o2.o o0.o frx.o gr.o clang.o -o framerecord_a64.so
```

`sample` and `pass` (-O2) store a pointer to a frame slot before a call and reload it
once after it, `escaped` (-O2) reloads a local whose address escaped after a store
through another pointer, and `logwrap` (-O2) copies its `va_list` through the frame at
another width, as `logcopy` (-O2 `-mgeneral-regs-only`) does at the same width through two
general registers; `pick` (Clang -O2) addresses a local through x29; `local`, `kept` and `plain` (-O0) home a local, store a parameter they
reload only after a call, and touch no frame slot. `early` restores the record on an
early exit that has its own copy of the epilogue. All ten set up the frame record.
`tests/stages/kuna-framerecord.xml` pins which of them the unoptimized-code detector
calls unoptimized.

### `fwdwidth_a64.so`, `fwdwidth_arm.so` — an argument forwarded to a call whose result is returned

`fwdwidth_a64.so` (6288 bytes, SHA-256
`c7948092f3f1a1c11441462feffb4e1c2f88c5b73c8abdc29f6211ff3b7b0b27`) is `fwdwidth_a64.c`
built by Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
aarch64-linux-gnu-gcc -O2 -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none \
  -Wl,-z,max-page-size=4096 -Wl,-z,norelro fwdwidth_a64.c -o fwdwidth_a64.so
```

`enabled`, `keyed` and `mixed` are `mov w2,w1; mov w1,#1; b <callee>`: each leaves its
first argument in `x0` for the callee and returns the callee's result. `flag_of` returns
`unsigned int` and `key_of` `unsigned long`, and both hand `x0` on to the undefined `find`;
`mix` adds its first parameter as `w0`. `called` is `enabled` with the tail call turned
off, so it calls `flag_of` with `bl` and returns. `pick` tail-calls `mix` on one path and
`count`, which reads none of its first parameter, on the other. `fthird` leaves a `double`
in `d0` for `third`, which returns `float`. `relay` calls the static `lock`, which GCC
knows leaves `x0` alone, and then tail-calls `flag_at` with `x0` still untouched
(`bl lock; ldp x29,x30,[sp],#16; b flag_at`). `keep` hands its pointer to `setk` beside a
`double` and then tail-calls `get`, which takes nothing (`fadd d0,d0,d0; bl setk; b get`).
`both_ways` is `enabled` on one path and `keep` on the other (`cbnz w1` to `mov w2,w1;
mov w1,#1; b flag_of`, else `fadd d0,d0,d0; bl setk; b get`). `guarded` is `enabled`
behind a test whose other arm ends in the undefined `fail`, declared `noreturn`
(`cbz w1` to `fadd d0,d0,d0; bl fail`).
Two functions are assembly in the source, for an instruction order GCC does not emit:
`handed` passes `get`'s result on (`bl get; mov w1,#1; mov w2,#7; b fwd_u`), and `last`
calls the undefined `tick` before `twice` (`mov w1,#3; bl tick; b twice`).

`fwdwidth_arm.so` (1876 bytes, SHA-256
`dc20e5ffd052635180a527b4bb426ad31175aee7db5b0035d449c93486794e9f`) is `fwdwidth_arm.c`
built by Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
arm-linux-gnueabi-gcc -O2 -marm -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none \
  -Wl,-z,max-page-size=4096 -Wl,-z,norelro fwdwidth_arm.c -o fwdwidth_arm.so
```

`enabled_s` and `mixed_s` are `mov r2,r1; mov r1,#1; b <callee>` around callees that
return `unsigned short` in `r0`: `flag_s` hands `r0` on to the undefined `find`, and
`mix_s` adds its first parameter and cuts the sum to 16 bits.

Used by `tests/stages/kuna-passthrough-narrowret.xml`,
`tests/stages/kuna-passthrough-lockedparam.xml`,
`tests/cli/forwarded-parameter-keeps-the-register-width.json`,
`tests/cli/forwarded-argument-beside-a-double-survives-a-claimed-result.json`,
`tests/cli/forwarded-argument-survives-beside-a-widened-path.json`,
`tests/cli/asserted-parameter-keeps-the-tail-call-result.json`,
`tests/cli/asserted-narrow-parameter-keeps-the-tail-call-result.json`,
`tests/cli/asserted-parameter-leaves-the-forwarded-register-whole.json` and
`tests/cli/asserted-parameter-keeps-the-tail-call-result-on-arm.json`.

### `fwdlock_a64be.so` — wrappers that tail-call with their parameters still in place

`fwdlock_a64be.so` (3256 bytes, SHA-256
`c1b653ec8490602566ad97c751638dadf41c289bad0c194f398952ee612a9d2f`) is `fwdlock.c` built by
Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
aarch64-linux-gnu-gcc -O2 -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none \
  -Wl,-z,max-page-size=4096 -Wl,-z,norelro -mbig-endian fwdlock.c -o fwdlock_a64be.so
```

`enabled`, `keyed`, `mixed` and `stored` are `mov w2,w1; mov w1,#1; b <callee>` around the
hidden `flag_of` (`unsigned int`), `key_of` (`unsigned long`), `mix` (`unsigned int`, its
first parameter read as `w0`) and `put` (`void`). `stepped` computes its first argument in
the return register before the jump (`mov w2,w1; add x0,x0,#0x18; mov w1,#1; b flag_of`).
`scaled` leaves its `double` in `d0` for `scale`, which returns `double` there
(`add w0,w0,#1; b scale`). The callees read their parameters themselves and import nothing.

Used by `tests/stages/kuna-passthrough-lockedparam.xml`,
`tests/cli/asserted-parameter-keeps-the-big-endian-tail-call-result.json`,
`tests/cli/asserted-parameter-leaves-a-void-tail-call-void.json` and
`tests/cli/asserted-parameter-leaves-a-written-result-register-alone.json`.

### `passthrough_regfiles_x86_64.so`, `passthrough_regfiles_aarch64.so` — arguments bound across register files

Both are `passthrough_regfiles.c` built by zig 0.16.0 (`zig cc -target <arch>-linux-gnu.2.38 -O2
-fPIC -shared -fno-sanitize=undefined -Wl,-z,now -Wl,-S`): `passthrough_regfiles_x86_64.so`
(3752 bytes, SHA-256 `e85ed3bc42a1dc50eff7df252f1f86a154cf31b1b254bd0be73e6f19e91aceff`) and
`passthrough_regfiles_aarch64.so` (3584 bytes, SHA-256
`d73b3fa9be5420e5386875d3f71aeed56ed0ca3e8de02e245d8c93bacf702f1e`). Each `call_*` export calls a hidden
`noinline` callee: `call_scale` hands its own `double` on and loads an `int`, `call_halve` hands its
`int` on and loads a `double`, `call_put` is `call_scale` as a tail jump, `call_mix` hands its `int`
on and loads a `double` for a callee that passes its `double` unread to the undefined `ext_scale`;
`call_lerp`, `call_both` and `call_fwd` are the controls. Used by
`tests/cli/passthrough-binds-arguments-across-register-files.json` and its `-aarch64` twin.

### `passthrough_slotwrite_x86_64.so` — a float argument slot inside a whole written `xmm0`

`passthrough_slotwrite_x86_64.s` assembled and linked by zig 0.16.0 (`zig cc -target
x86_64-linux-gnu.2.38 -shared -nostdlib -Wl,-S -Wl,-z,now`), 1816 bytes, SHA-256
`064625dc50b315e921f94917745a1684c3f639c8e865545a01c9caf8b3de239c`: gcc -O2 shapes that write all of
`xmm0` before a call reads its `XMM0_Qa` slot (`pxor` in front of `cvtss2sd` and `cvtsi2sdl`, `movq
%rax,%xmm0`, `movapd %xmm1,%xmm0`), each calling a local `ly(double,int)`. Used by
`tests/cli/passthrough-takes-a-float-slot-in-a-written-register.json`.

### `passthrough_floattail_x86_64.so` — a `double` a callee hands to a variadic tail

`passthrough_floattail.c` built as `passthrough_regfiles`, 2672 bytes, SHA-256
`f32cc1df6b9ac1bc1182f6b864115ad70af839a12f75b8a7d7fa0ec99ba2b463`: the hidden `dtostr` hands its
`double` to `snprintf`'s tail with `mov $1,%eax`, and `dump` hands its own `double` on untouched.
Used by `tests/cli/passthrough-takes-a-double-a-callee-hands-to-a-variadic-tail.json`.

### `passthrough_handedresult_x86_64.so`, `passthrough_handedresult_aarch64.so` — a call result handed straight on

`passthrough_handedresult.c` built as `passthrough_regfiles`: `passthrough_handedresult_x86_64.so`
(2808 bytes, SHA-256 `c7e9bc8b5bf77b651a4c2d93120582556919a5fa0bda0d4ee88105eeeb257cac`) and
`passthrough_handedresult_aarch64.so` (2856 bytes, SHA-256
`5e18d85297c5ddb6e5a32a5f1ea2a1e28b7882d60a70de36bcbb08a5e69a5de7`): `get_fixed` tail-calls the hidden
`fixed(void *,double,const char *)` with `strtod`'s result still in `xmm0`/`d0`. Used by
`tests/cli/passthrough-passes-a-call-result-handed-straight-on.json` and its `-aarch64` twin.

### `passthrough_stackargs_x86_64.so`, `passthrough_stackargs_aarch64.so` — calls with stack arguments bound to their slots

`passthrough_stackargs.c` built as `passthrough_regfiles`: `passthrough_stackargs_x86_64.so` (2968
bytes, SHA-256 `92213d0128307ec5524c2ca6d35d4633e7ee9d41278cbd31f5b60c7be56aa963`) and
`passthrough_stackargs_aarch64.so` (2896 bytes, SHA-256
`a1df6152dce24119e5c616d3956c714ae1f319b59e6483a916332abe38f497c4`). Each hidden callee takes nine
integers, so every call passes stack arguments behind its registers: `call_sc9` hands its own
`double` on and loads the integers, `call_mix9` hands its first integer on and loads a `double` for
a callee that passes it unread to the undefined `ext_scale`, and `call_mix9b` loads every argument
itself. Used by `tests/cli/passthrough-binds-a-call-with-stack-arguments.json`, its `-aarch64`
twin and `tests/cli/passthrough-off-leaves-a-call-with-stack-arguments-as-scored.json`.

### `varargsave_leftover_x86_64.so`, `varargsave_vacopy_aarch64.so`, `varargsave_clangframe_x86_64.so` — register-save prologues

`varargsave_leftover_x86_64.s` (gcc -O2's shape of libtiff `TIFFErrorExtR`: three named parameters,
`rcx` left holding the save area at a handler call) assembled as `passthrough_slotwrite`, 2440
bytes, SHA-256 `6ea1e8d939379d7927561adee1e28b5e77c7ef39915e2c3174561639440f44d9`.
`varargsave_vacopy_aarch64.s` (gcc's shape of jansson's AArch64 `error_set`: the `va_list` copied
through `q0` and `q1` for `vsnprintf`) assembled by zig 0.16.0 (`zig cc -target
aarch64-linux-gnu.2.38 -shared -Wl,-S -Wl,-z,now`), 2624 bytes, SHA-256
`01f182bb5fe8d05b3809f6d14c3021f64a375ace5ecd3239fe69423c2b063d1e`. `varargsave_clangframe.c` built as
`passthrough_regfiles` for x86-64, 2752 bytes, SHA-256
`012d01f4bb76451eae44fc1d7e65965bbd9332bb2089ef147e445096b9e3a7a2`: clang's save area starts at the
stack pointer. Used by `tests/cli/varargsave-gives-an-unfoldable-prologue-its-named-parameters.json`,
`tests/cli/varargsave-keeps-the-saves-of-a-va-list-copied-through-q-registers.json` and
`tests/cli/varargsave-folds-a-clang-frame-at-the-save-area.json`.

### `varargsave_vrtop_aarch64.so` — a top a later call reads past `vsnprintf`

`varargsave_vrtop_aarch64.s` assembled as `varargsave_vacopy_aarch64`, 2448 bytes, SHA-256
`f9d393865c4bb318e600f50bf884aa6e7584af353039213019c325e2721a2498`: `err_peek` is `err_set` from
`varargsave_vacopy_aarch64.s` with a call to the hidden `peek_vr` after `vsnprintf`, which takes the
`q1` the model does not say `vsnprintf` kills, reads its low half (`__vr_top`) and loads the `q7`
save slot below it. Used by
`tests/cli/varargsave-keeps-the-saves-a-later-call-reads-through-q1-aarch64.json`.

### `varargsave_namedstack_x86_64.so` — a System V variadic function with a named argument on the stack

`varargsave_namedstack_x86_64.s` assembled as `varargsave_vacopy_aarch64` for x86-64 (`zig cc -target
x86_64-linux-gnu.2.38 -shared -Wl,-S -Wl,-z,now`), 2288 bytes, SHA-256
`25ed47c77e39fbe2c8a76ae0d4c7fd49b3d2a9d8b8d86657beeb58ec59a74828`: gcc -O2's shape of the hidden
`f7(long a, ..., long f, long g, ...)`, whose seventh named integer `g` is on the stack
(`overflow_arg_area` is the entry stack pointer plus 16), and of `call7`, which calls it as `f7(q, 2,
3, 4, 5, 6, 7, 2.5, 9L)`, and `call7i`, as `f7(q, 2, 3, 4, 5, 6, 7, 9L)`. Used by
`tests/cli/varargsave-refuses-the-arguments-past-a-named-list-with-a-stack-argument.json`.

`varargsave_namedstackread_x86_64.s` is the same with `f7` reading `g` (`addq 224(%rsp), %rdi`),
assembled the same way, 2304 bytes, SHA-256 `762bd5edbec389fe9c88e7bcf77097d1f165620a2dff2745ace9b681c5a01e30`: the
recovered prototype holds `g` at `stack:8`. Used by
`tests/cli/varargsave-binds-a-named-stack-argument-the-body-reads.json`.
`varargsave_namedstackint_x86_64.s` is that with `g` an `int`, read with `movslq` and stored by the
calls as four bytes, assembled the same way, 2304 bytes, SHA-256
`3aafb857d90f15dedcd74f11a99b37e5b4ce6d8c8a8bb92232667f06e6c29e85`: the four bytes at `stack:8` take the whole
eight-byte slot. Used by `tests/cli/varargsave-binds-a-narrow-named-stack-argument-in-its-whole-slot.json`.

### `varargsave_gap_x86_64.so` — variadic functions whose named list may lack named parameters

`varargsave_gap.c` built as `passthrough_regfiles`, 3904 bytes, SHA-256
`04b5ec7b469fbf790ed30c7b5875f1c4e17dfdf55b76090028e25ece81a85b08`: the hidden `eset(e, line, col, pos, code, msg, ...)` hands its six
named integers on unread and prints `(...)`; `vfd(double d, int n, ...)` never reads `n` and prints
`(double a0,...)`; `logw(lvl, fmt, ...)` hands both named registers on. `calle_d` calls
`eset(e, 1, 2, 3, 4, "%f", 2.5)`, `calle_i` `eset(e, 1, 2, 3, 4, "%d", 7L)`, `callb` `vfd(1.0, 5,
2.5)`, `callb_i` `vfd(1.0, 5, 9L)`, and `calla_d` and `calla_i` call `logw`. Used by
`tests/cli/varargsave-refuses-a-variadic-tail-an-incomplete-named-list-cannot-place.json`.

### `passthrough_storeonly_x86_64.so`, `passthrough_storeonly_aarch64.so` — an argument the callee only stores

`passthrough_storeonly_<arch>.s` assembled and linked by zig 0.16.0 (`zig cc -target
<arch>-linux-gnu -shared -nostdlib -s -Wl,--build-id=none`), 2136 and 2792 bytes, SHA-256
`f095865b8adbafb3530474c9b4a31278c975eb3c063499e89b2624ae24543392` and
`24062029bf9b93d0f7f38feb1a26f7619a62b6b5e7e17f02c2b97cbbe2f9946b`: libtiff
`TIFFWriteDirectoryTagData`'s shape. `put` takes eight arguments (nine on AArch64), the last on the
stack, uses `r8` (`x4`) only by storing its low half into the record `rdx` (`x2`) points at, and is
longer than the bounded entry walk reads; `put_empty` hands its first three on untouched and passes
constants after them. Used by `tests/cli/passthrough-keeps-an-argument-its-callee-only-stores.json`
and its `-aarch64` twin.

### `passthrough_userop_x86_64.so`, `passthrough_userop_aarch64.so` — callees read past a user op

`passthrough_userop_<arch>.s` built as `passthrough_storeonly`, 2080 and 2296 bytes, SHA-256
`e15a95fe2c83b98647c9fb1c5a5911e43024c6fb89f2fa62e1088d76f9783b71` and
`f35d3f9933b7298362390c4083c713fbc584a2acda29a2692b8328ed54134352`: `lab16` stores through registers
its wrapper `lab` hands on untouched, after a user op with an output (AArch64 `scvtf s1,s1,#8`,
x86-64 `crc32l`), as libtiff `TIFFCIELab16ToXYZ` does; `fenced` (AArch64 `dmb ish`) and `trapped`
(`svc #0`, `syscall`) read `x2` (`rdx`) only past a user op the entry walk still stops at. Used by
`tests/cli/passthrough-reads-a-callee-past-a-user-op-that-computes-a-value.json` and its
`-aarch64` twin.

### `callargs_hiddenret_aarch64.so` — forwards to a callee that returns a struct through `x8`

`callargs_hiddenret_aarch64.c`, 5152 bytes, SHA-256
`683e9a53151ee5c0f29969109fe4c8bb8376db841366aaaf8d84031b7d41fa0c`:
the recipe is its first comment. `fwd` leaves the `x8` its caller set to `mk`, whose recovered list starts with it. Used by
`tests/cli/passthrough-keeps-arguments-behind-an-untouched-x8-aarch64.json`.

### `callargs_badtail_armhf.so` — a body cut at a bad instruction

`callargs_badtail_armhf.s`, 4632 bytes, SHA-256
`e29beaf59dedf19ea452675f889ef7486e719064c5bb21d7ea268fbd4925a6c3`:
the recipe is its first comment. `pack` copies `r0` only for its last call, past the bytes where its decompile stops. Used by
`tests/cli/passthrough-keeps-an-argument-a-body-cut-short-does-not-use-arm.json`.

### `callargs_varstub_aarch64.so` — a PLT stub of a variadic function

`callargs_varstub_aarch64.c`, 5296 bytes, SHA-256
`936204f9e0b401dd9831240a428a93672da1aa6f88b0760fa25dbec6fab1337a`:
the recipe is its first comment. `get_field(t, tag, ...)` hands its `va_list` to a callee, so its save area stays and it states two parameters. Used by
`tests/cli/passthrough-hands-every-register-through-a-variadic-stub-aarch64.json`.

### `callargs_cutforward_x86_64.so` — a wrapper of a body cut at a bad instruction

`callargs_cutforward.c`, 5104 bytes, SHA-256
`9151214e50cb43ca5f268edeb7dac83026d6a36a1a70d86af5de3ce48abc96f7`:
the recipe is its first comment. `fwd` hands on its three arguments untouched. Used by
`tests/cli/passthrough-forwards-to-a-callee-whose-body-is-cut-short-x86-64.json`.

### `callargs_cutforward_riscv64.so` — a wrapper of a body cut at a bad instruction

`callargs_cutforward.c`, 5192 bytes, SHA-256
`f3be29a11b6b08799b3320a30464e366db0699a641b4dcc070f9b759ede3eb41`:
the recipe is its first comment. `fwd` hands on its three arguments untouched. Used by
`tests/cli/passthrough-forwards-to-a-callee-whose-body-is-cut-short-riscv64.json`.

### `callargs_xr_aarch64.so` — the indirect result register `x8`

`callargs_xr_aarch64.s` built as `passthrough_storeonly`, 1960 bytes, SHA-256
`5e7dabbb1c4854efb9f38d6e085e1dfda5e8b4bd8ae95ba5db1c650468a532ce`: `big_make` writes its result
through `x8`, which `use_big` sets to its buffer before the call. Used by
`tests/cli/passthrough-binds-x8-where-the-callee-writes-its-result-through-it-aarch64.json`.

### `callargs_cmov_x86_64.so`, `callargs_predicated_arm.so`, `callargs_csel_aarch64.so` — callees that select their pointer in one instruction

`callargs_cmov_x86_64.s`, `callargs_predicated_arm.s` and `callargs_csel_aarch64.s` built as
`passthrough_storeonly` (the ARM one `-target arm-linux-gnueabihf -mcpu=cortex_a7`), 1832, 1488 and
1856 bytes, SHA-256 `a0a94c17f384fa56cd59822dd05f166c21b5710b7d897e8b809bdf9be31140d9`,
`e2e787bbab442c2706303432491bdd547da5f19a672bd488e1da3bd9f40e9e6d` and
`dd5545497c633f049a5d9e548e15516f6c93166cb5872b2903fe57ef45e5b90d`: a use-after-free test's
`free_one_of`, `if (c) p = q;` before reading `p` and handing it on. gcc's `cmovne %rsi,%rdi`
(x86-64), A32 `movne r0, r1` and a Thumb `it ne; movne r0, r1` lift to `CBRANCH inst_next` and then
the write, so on the path that takes the branch the register still holds the caller's value, which
the callee then reads. Each caller passes the results of two earlier calls and its own `c`.
AArch64's `csel` branches inside the instruction and is the guard: it already kept all three. Used by
`tests/cli/calleedeadarg-keeps-a-register-a-conditional-move-leaves-unwritten.json` and its `-arm`
and `-aarch64` twins.

### `callargs_unreadfirst_aarch64.so` — a callee that never reads its first parameter

`callargs_unreadfirst_aarch64.s` built as `passthrough_storeonly`, 1688 bytes, SHA-256
`8883b17200763f852b7a427585c448f6445a767bf827eff986d5cfca0764a257`: libtiff's
`_TIFFfreeExt(tif, p)`, `mov x0, x1; b release`, which never reads `tif`. `grow` passes NULL there
and leaves it in the `x0` a failed `realloc_ext` returned. `free_ext`'s own recovered list names
`x0`, so the call keeps it in front of `p`. Used by
`tests/cli/calleedeadarg-keeps-a-register-its-callee-states-but-never-reads-aarch64.json`.

### `callargs_x8leftover_aarch64.so` — a value left in `x8` at a call whose callee returns nothing through it

`callargs_x8leftover_aarch64.s` built as `passthrough_storeonly`, 1704 bytes, SHA-256
`3b353dc1325d3723e5d41d0ecb4cee2bcb4bcb1f51b7cee7b5b668d4b8246fc0`: musl's `static_init_tls`
reaches `__copy_tls` with the mmap syscall number still in `x8`. `copy_out` (`__copy_tls`) hands that
`x8` untouched to `cp` (`memcpy`), which writes `x8` before reading it, so `leftover`'s first call
passes only the pointer. `hand_off` jumps through a pointer the entry walk cannot follow with `x8`
untouched, so its call refuses `x8` with a warning. Used by
`tests/cli/passthrough-drops-an-x8-its-callee-hands-only-to-calls-that-never-read-it-aarch64.json`.

### `callargs_unprovenlist_aarch64.so` — a recovered list that is no sound claim of arity

`callargs_unprovenlist_aarch64.c`, 2616 bytes, SHA-256
`ebce1e2885fb42d098f0d34b527626d90ba402194953bdf6ce9709f14c7add0c`:
the recipe is its first comment. `report(error, lex, code, fmt, ...)` passes its own variadic tail to
`vsnprintf`'s stand-in, and its recovered list carries a double in front. `check`'s two calls pass none,
and keep their integers. Used by
`tests/cli/passthrough-keeps-the-arguments-an-unproven-list-names-aarch64.json`.

### `leftover_pe_x86_64.exe` — a register still holding something from before a call

`leftover_pe_x86_64.s`, 5847 bytes, SHA-256
`52ba8b4e10bfb8258dc0bb94b43b525b9890e43fe598e864468b55c295eeabc9`:
the recipe is its first comment. `leftover_arg`, `plain_text`, `writable_text` and `unset_return` leave
a register as an earlier instruction set it; `rewritten_arg`, `parameter_arg`, `writable_value` and
`zero_return` write it on one path or on all. Used by `tests/stages/kuna-leftover.xml`.

### `callargs_slots_pe_x86_64.exe` — one Windows x64 slot, two registers

`callargs_slots_pe_x86_64.c`, 3584 bytes, SHA-256
`e664d670c41b72cb6184c26c07c4235013861d5af52e04ac3e511301f6338894`:
the recipe is its first comment. `wrap(double x, int m, int n)` hands `x` on untouched and is recovered
taking it in `rcx`, the integer register of `xmm0`'s slot. Used by
`tests/cli/passthrough-binds-both-registers-of-a-windows-x64-slot.json`.

### `callargs_words_i386` — one stack double where the callee reads two words

`callargs_words_i386.c`, 8664 bytes, SHA-256
`eb568648a5cac16c0c5b2218c5333cf71db99336e34626e93abb5d09f76fe1f3`:
the recipe is its first comment. `take` reads its double as two 4-byte words, and three more arguments
follow it. Used by
`tests/cli/passthrough-binds-stack-arguments-by-their-bytes.json`.

### `callargs_countedxmm_x86_64.so` — a double moved into a whole `xmm0` for a variadic call

`callargs_countedxmm_x86_64.c`, 13368 bytes, SHA-256
`c460daf13dcf3c31c266448269519204401723e72444bb7ca3ea2ff7cdd5ae69`:
the recipe is its first comment. `caller` counts two vector registers in `al` and loads the first with
`movq %rcx,%xmm0`, a 16-byte write. Used by
`tests/cli/floatcalls-passes-the-double-a-variadic-call-counts-in-a-whole-xmm0.json`.

### `callargs_unreadarg_x86_64.so` — an unread argument computed for the call, and one that is not

`callargs_unreadarg_x86_64.c`, 13608 bytes, SHA-256
`e1c69f507c84db11fdab6346b34697fd7453ba0211f28c6533c35ecf3a26a85a`:
the recipe is its first comment. `drop` passes a `0` that `hash_remove` never reads; `rem` leaves the
remainder of its `idiv` in `edx` at a call of the two-parameter `half`. Used by
`tests/cli/passthrough-keeps-an-unread-argument-computed-for-the-call.json`. `callargs_unreadarg_plt_x86_64.so` (13904 bytes, SHA-256
`bff715a1fe2290ce2364ca062502c2b67ce9edef3729963b95bacfdb24e7991e`) is the same source linked without
`-Bsymbolic`: `rem` calls `half` through its PLT stub and keeps the remainder,
`tests/cli/passthrough-keeps-a-leftover-register-where-another-object-can-interpose.json`.

### `callargs_ite_arm.so` — two moves on opposite conditions

`callargs_ite_arm.c`, 5340 bytes, SHA-256
`2283ac94b9bc3fd265c5ecde8872b2e30bce3913c13fccc1446dfe3d74e5a69d`:
the recipe is its first comment. `set` fills `r3` with `ite ne; movne r3, #1; moveq r3, #0`, so no run
reads the caller's `r3`. Used by
`tests/cli/calleedeadarg-follows-no-path-that-skips-both-moves-of-an-ite-arm.json`.

### `callargs_mrs_arm` — a register an instruction clears before it branches

`callargs_mrs_arm.s`, 4784 bytes, SHA-256
`a29c14f4d5094ed3a42fe887e8661eacba86d7e347723708573a6293e08cabc1`:
the recipe is its first comment. `ticks` opens with `mrs r0, IPSR`, which lifts to a write of `r0`, a
branch on the mode, and an `or` into `r0`. Used by
`tests/cli/calleedeadarg-credits-the-write-an-instruction-makes-before-it-branches-arm.json`.

### `callargs_interpose_x86_64.so`, `callargs_interpose_aarch64.so` — an unread argument at calls another object can interpose

`callargs_interpose_<arch>.s` built as `passthrough_storeonly`, 2416 and 2448 bytes, SHA-256
`f7fc69956e091a4d7be2aab137f970e2359d148320587f73d5b6ccea489c5374` and
`8bdc81f5cc6cf59237a6454f8fcece4dbdff0c2fb6aaa71129f405beb8918cc8`: `sum_pub` and `sum_prot` are one
body that never reads the third argument register. `sum_pub` is a default-visibility export,
`sum_prot` a protected one. `via_plt` reaches `sum_pub` through its PLT stub, `via_got` and
`call_got` through its GOT slot (`jmp`/`call *sum_pub@GOTPCREL(%rip)`; AArch64 `adrp; ldr; br`/`blr
x16`), where another object's `sum_pub` may read it. `direct` branches to `sum_prot`, and
`via_alias` straight to `sum_pub` through the local alias gcc's `-fno-semantic-interposition` emits,
so both run the body kuna reads. Each caller computes a `5` into that register for its call alone,
and every call keeps it. Used by `tests/cli/passthrough-keeps-an-unread-argument-where-another-object-can-interpose.json` and its
`-aarch64` twin.

### `callargs_vecpiece_x86_64.so` — a `double` handed on as the low half of whole `xmm` registers

`callargs_vecpiece_x86_64.s` built as `passthrough_storeonly`, 1560 bytes, SHA-256
`5a70c5e83552536c96805f12b86fb3e737703ed3846d16b8e239765a95091e26`: libtiff `DoubleToRational`'s
shape. `ratio` copies its incoming `double` aside with `movapd %xmm0,%xmm7`, compares it against
`pxor %xmm0,%xmm0`, and hands it back with `movapd %xmm7,%xmm0` before calling `gcd(x, 0, 1)`.
`pxor` reads all of `xmm0`, so the slot `gcd` states reaches the call as the low half of a `PIECE`
of copies of the incoming register. Used by
`tests/cli/passthrough-forwards-a-double-held-in-the-low-half-of-a-vector-register.json`.

### `callargs_floatpast_x86_64.so` — a `double` written into `xmm0` for a callee that leaves `xmm0` alone

`callargs_floatpast_x86_64.s` built as `passthrough_storeonly`, 1640 bytes, SHA-256
`41bfd93ab614710f9da231d92c00ca39ad04ced50654070087200d3431badeb1`: jansson `pack`'s shape.
`load_all` loads each `double`'s bits into `rbp`, calls `mk` with `xmm0` zeroed, then `movq
%rbp,%xmm0` for `setv(obj, v)`. `setv` stores the `double` and never writes `xmm0`, so the value
lives on past the call into the loop's merge, and the call is not its one use. `setv`'s statement
names `xmm0` and its body reads it, so the call passes both. Used by
`tests/cli/passthrough-takes-a-stated-float-slot-whose-value-outlives-the-call.json`.

### `callargs_savedslot_aarch64` — the save slot of `x2` read as a `double`

`callargs_savedslot_aarch64.c`, 1384 bytes, SHA-256
`a8ad892c7f34ec16103ebcea232659cb9f979e8a33ea52fd7066ff194fac6e04`:
the recipe is its first comment. `take` prints the slot as a `double` parameter, and `first` and the caller of both pass an `int` there. Used by
`tests/cli/passthrough-types-no-general-argument-by-its-variadic-save-slot-aarch64.json`.

### `callargs_unreadlead_aarch64` — a first parameter the callee never reads

`callargs_unreadlead_aarch64.c`, 1112 bytes, SHA-256
`a37ff0651adfbd0bd59b96acc5db1df2fb32a02abf01062a77b5b5055954a63e`:
the recipe is its first comment. `show`'s call of `digits` has the result of `width` in `x0`, and `buf + 1` and `v` behind it. Used by
`tests/cli/calleedeadarg-keeps-the-arguments-behind-a-parameter-the-callee-ignores-aarch64.json`.

### `callargs_jumptable_ppc.so` — a parameter read only behind a jump table

`callargs_jumptable_ppc.c`, 67108 bytes, SHA-256
`e9def70478347db38d10ed7b96840cba9ec673397c5e752137d12efab9ec0c6c`:
the recipe is its first comment. lua's `luaK_dischargevars` in small: `act`'s printed body never names the pointer in `r3` that its list has. Used by
`tests/cli/passthrough-hands-on-a-register-read-behind-a-jump-table-ppc.json`.

### `callargs_delayslot_sparc64` — a branch whose delay slot sets the flags again

`callargs_delayslot_sparc64.s`, 688 bytes, SHA-256
`f362fe0e6e8a21e46d8ab941b3978b3a88a98229079ffd33c992776198e266fe`:
`llvm-mc -triple=sparcv9 -filetype=obj`, then `ld.lld -m elf64_sparc -e use -s`. `live`'s first branch
tests a compare its delay slot replaces, and the callee walk judged it by the second one, so the path
that loads through `p` was left out. Used by
`tests/cli/calleedeadarg-judges-a-branch-by-the-flags-before-its-delay-slot-sparc64.json`.

### `callargs_mixedvec_x86_64.so` — a vector parameter the recovered list lacks

`callargs_mixedvec_x86_64.c`, 13496 bytes, SHA-256
`947b1981792c9812e30474e994853b634a5068d7e0b96ea510fab72691465ca5`:
the recipe is its first comment. `mix`'s list has the `double` of `xmm1` and not the vector of `xmm0`
in front of it, so it is no sound claim of arity. Used by
`tests/cli/passthrough-keeps-a-vector-an-unproven-list-lacks-x86_64.json`.

### `callargs_phantomfloat_arm.so` — a first `double` no caller passes

`callargs_phantomfloat_arm.c`, 5172 bytes, SHA-256
`7eb8f929ed78e5ee4f0056153b63cb09229885627553cd898cd53edee29009b2`:
the recipe is its first comment. `peek` recovers with a `double` in `d0` in front of its pointer. Used by
`tests/cli/passthrough-keeps-the-arguments-behind-a-double-no-caller-passes-arm.json`.

### `callargs_structfloats_aarch64.so` — a struct of four floats handed on, and variadic doubles

`callargs_structfloats_aarch64.c`, 2912 bytes, SHA-256
`2a6e4362e46c8461194feecea7bf5cb11f37ed26cd55186efe0137aed8bd1c53`:
the recipe is its first comment. `create` passes the four registers `get` returned to `make`; `put`
passes a `double` to a variadic function whose recovered list is its register-save area. Used by
`tests/cli/passthrough-hands-on-a-returned-struct-of-floats-aarch64.json`.

### `callargs_forwarddouble_x86_64.so` — a `double` the callee only hands on

`callargs_forwarddouble_x86_64.c`, 13496 bytes, SHA-256
`477575aebcbf00a2c7f82eb997cf6a5707a97bfd683adc0f7ac5357c5600e43d`:
the recipe is its first comment. `forward` never touches the `xmm0` it hands to `leaf`, so its recovered list has two integers. Used by
`tests/cli/passthrough-keeps-a-double-the-callee-only-hands-on-x86_64.json`.

### `callargs_twodoubles_pe_x86_64.exe` — two kept doubles moved back into `xmm0` and `xmm1`

`callargs_twodoubles_pe_x86_64.c`, 4096 bytes, SHA-256
`aba08dce043071493553a5004b6b16772084e73f34c0b84689f95ecdac597fad`:
the recipe is its first comment. cephes's `struve` in small: `why(v, x)` follows a call that wrote `xmm0`. Used by
`tests/cli/passthrough-passes-two-kept-doubles-pe-x86_64.json`.

### `callargs_savednarrow_pe_x86_64.exe` — an `int` passed in a register the caller also saves

`callargs_savednarrow_pe_x86_64.c`, 3584 bytes, SHA-256
`351ed4ae4f1cb45932e3eb9261ce8d8fa7802a7427a59326de9b5618e526d0c8`:
the recipe is its first comment. cephes's `cabs` in small: `scale` states the four bytes of `rdx` it reads, of the eight the call holds. Used by
`tests/cli/passthrough-keeps-an-int-the-caller-also-saves-pe-x86_64.json`.

### `callargs_replacedreg_aarch64.so` — a register filled piece by piece

`callargs_replacedreg_aarch64.s`, 4824 bytes, SHA-256
`468bb84134dfbed59afc9d3b5a8b1ec830a3901f3645cb2be275058d1ef7f81a`:
`aarch64-linux-gnu-gcc -Wl,-z,max-page-size=4096 -shared -nostdlib -s`. `sub` returns two floats through an `x0` that `bfxil` and `bfi` replace. Used by
`tests/cli/calleedeadarg-reads-no-register-two-bit-inserts-replace-aarch64.json`.

### `fwdbyte_a64.so`, `fwdbyte_a64be.so`, `fwdbyte_arm.so`, `fwdbyte_ppc.so`, `fwdbyte_ppc64le.so` — an argument forwarded to a call whose one-byte result is returned

All five are `fwdbyte.c` built by Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
F="-O2 -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=4096 -Wl,-z,norelro"
aarch64-linux-gnu-gcc $F fwdbyte.c -o fwdbyte_a64.so
aarch64-linux-gnu-gcc $F -mbig-endian fwdbyte.c -o fwdbyte_a64be.so
arm-linux-gnueabi-gcc $F -marm fwdbyte.c -o fwdbyte_arm.so
powerpc-linux-gnu-gcc $F fwdbyte.c -o fwdbyte_ppc.so
powerpc64le-linux-gnu-gcc $F -DEXPORTED fwdbyte.c -o fwdbyte_ppc64le.so
```

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `fwdbyte_a64.so` | 4440 | `02a5f0637f9068a26772395b42a8a3255960fdbe1fcf731aaf6913d6034adfec` |
| `fwdbyte_a64be.so` | 4440 | `c6ad7d3fa3d3da306a038e30d29adba9f99c79be039f285a8ff98dbd00605dd2` |
| `fwdbyte_arm.so` | 2504 | `1cb44e17ade032a37dc42574e6bc24920d53e50dc61261de3982b6ae0373eabc` |
| `fwdbyte_ppc.so` | 3880 | `146f2c511e2a0ffa068e31fb2e237e3bf31b7efd5eb821512b3709542bd0cb51` |
| `fwdbyte_ppc64le.so` | 6320 | `c12a452a00b25ea3c9c6be5d15cbb66ab3f761b3ef546c982622c89c9899f90a` |

`has_one`, `kind_one`, `skind_one`, `flag_one`, `sflag_one` and `mixed_b` each load two
arguments and jump to their callee (`mov w2,w1; mov w1,#1; b has` on AArch64, `mov r2,r1;
mov r1,#1; b has` on ARM, `mr r5,r4; li r4,1; b has` on PPC32), leaving the first argument
in its register and returning the callee's result. `has` returns `_Bool`, `kind_b`
`unsigned char`, `skind_b` `signed char`, `flag_h` `unsigned short` and `sflag_h` `short`,
and each hands its first parameter on to the undefined `find`; `mix_b` adds its
`unsigned char` first parameter. `has_locked` calls the undefined `lock` before `has`,
`has_if` returns 0 itself on one path and tail-calls `has` on the other, and `has_called`
calls `has`, then `lock`, and returns the saved result. The callees are hidden so that
the ARM and PPC32 wrappers reach them with a plain branch. `fwdbyte_ppc64le.so` is built
with `-DEXPORTED`, which leaves them exported: each wrapper there calls its callee through
the linker's stub and returns (`bl`, `ld r2,24(r1)`, epilogue, `blr`), and a whole-image run
states the callees' results at one and two bytes of the 8-byte `r3`.

Used by `tests/stages/kuna-passthrough-byteret.xml`,
`tests/cli/forwarded-parameter-keeps-the-register-width-behind-a-one-byte-result.json`,
`tests/cli/forwarded-parameter-behind-a-one-byte-result-keeps-the-big-endian-result.json`,
`tests/cli/forwarded-parameter-keeps-a-four-byte-register-behind-a-one-byte-result.json`,
`tests/cli/forwarded-parameter-keeps-an-eight-byte-register-behind-a-two-byte-result.json`,
`tests/cli/asserted-parameter-keeps-a-big-endian-one-byte-tail-call-result.json`,
`tests/cli/asserted-parameter-keeps-a-bool-tail-call-result-on-arm.json`,
`tests/cli/asserted-narrow-parameter-keeps-the-tail-call-result-on-ppc32.json` and
`tests/stages/kuna-passthrough-lockedparam.xml` (`fwdbyte_ppc.so`).

### `fwdread_a64.so`, `fwdread_a64be.so`, `fwdread_arm.so`, `fwdread_thumb.so`, `fwdread_ppc.so`, `fwdread_x64.so` — an argument forwarded to a call that reads it and whose one-byte result is returned

All six are `fwdread.c` built by Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
F="-O2 -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=4096 -Wl,-z,norelro"
aarch64-linux-gnu-gcc $F fwdread.c -o fwdread_a64.so
aarch64-linux-gnu-gcc $F -mbig-endian fwdread.c -o fwdread_a64be.so
arm-linux-gnueabi-gcc $F -marm fwdread.c -o fwdread_arm.so
arm-linux-gnueabihf-gcc $F -Os -mthumb fwdread.c -o fwdread_thumb.so
powerpc-linux-gnu-gcc $F fwdread.c -o fwdread_ppc.so
x86_64-linux-gnu-gcc $F fwdread.c -o fwdread_x64.so
```

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `fwdread_a64.so` | 7112 | `b1bc96ee8f4be024af0eba15226a7b6358b19f22ffbdf2a34b4d4131f1b06d0e` |
| `fwdread_a64be.so` | 7112 | `05977c0130ac9ff7349a5be6bffc8518a64f2cd1546bda8f45ba013132f9f5be` |
| `fwdread_arm.so` | 4468 | `25eb727225208c62d6a9507b46722de98dac9c6c9c4aeb488600a32a78d46e82` |
| `fwdread_thumb.so` | 4148 | `499e7c6f3626db4c77e1252ec7ea44f047b122e11bbbb20b8cf159d65327784c` |
| `fwdread_ppc.so` | 6700 | `e54e226e758cc5bf1122c5bbd5b813c1b8558b57c521fae2e06fc4296f6e6599` |
| `fwdread_x64.so` | 12688 | `3950387bd9672180c5a225daada1f0ff691bbbe33a329387c31c26e88ebf7b24` |

The source is `fwdbyte.c` with callees that read their first parameter instead of handing it
on. `chk_one`, `kind_one`, `skind_one`, `flag_one` and `sflag_one` each load two arguments
and jump to their callee (`mov w2,w1; mov w1,#1; b chk` on AArch64, `mov r2,r1; mov r1,#1;
b chk` on ARM, `mr r5,r4; li r4,1; b chk` on PPC32, `mov edx,esi; mov esi,1; jmp chk` on
x86-64), leaving the first argument in its register and returning the callee's result.
`chk` returns `_Bool`, `kind_b` `unsigned char`, `skind_b` `signed char`, `flag_h`
`unsigned short` and `sflag_h` `short`, and each loads a field through its first parameter.
`below_seven`, `digit_seven` and `wdigit_seven` load 7 and jump to `_Bool` callees whose
first parameter is an `int`, an `unsigned char` and an `unsigned short`; the x86-64 build
extends the two narrow ones first (`movzx edi,dil`, `movzx edi,di`). `chk_after` calls
`chk`, stores 1 to the undefined `touched` and returns the saved result, and `flagged_set`
stores first and then jumps to `_Bool flagged(struct node *)`; `kind_set` does the same
around `kind_b`. `is_idle` jumps to `_Bool idle(void)`, which takes no parameter.
`same_step` passes the result of the undefined `step` to `_Bool same(struct node *)` (`blx
step; pop; b same` in the Thumb build), so the return register reaches `same` as an earlier
call's result. `cond_same` stores to `touched` on one path and jumps to `same` on both,
`same_sw` is a switch that jumps to `same` on two arms, one of them after a store, and to
`idle` on the other two, and `two_calls` calls the undefined `note` and jumps to `idle` on
one path and jumps to `same` on the other. `pick` jumps to `unsigned char uc(struct node *)`
on one path and to `same` on the other and `pick2` swaps the two, so one result has
producers of two types; `pick_fw` jumps to `pick`, `pick_big` compares its result with 9,
`pick_sc` does the same around `signed char sc(struct node *)`, `pick_wide` around
`unsigned int wide(struct node *)`, `pick3` is a switch over `same`, `uc` and `flagged`,
and `pick_ext` jumps to the undefined `ext_b`, which states nothing. The callees are hidden so
that the ARM, Thumb and PPC32 wrappers reach them with a plain branch. An x86-64 result is
in `eax`, part of no argument register.

Used by `tests/stages/kuna-passthrough-readret.xml`,
`tests/cli/forwarded-parameter-a-callee-reads-keeps-the-big-endian-result.json`,
`tests/cli/forwarded-parameter-a-callee-reads-returns-its-bool-from-a-four-byte-register.json`,
`tests/cli/forwarded-parameter-a-callee-reads-returns-its-bool-on-ppc32.json`,
`tests/cli/forwarded-parameter-a-callee-reads-returns-its-bool-on-thumb.json`,
`tests/cli/forwarded-narrow-parameter-returns-the-callee-bool.json`,
`tests/cli/forwarded-narrow-parameter-returns-the-callee-bool-on-thumb.json`,
`tests/cli/forwarded-parameter-a-callee-reads-leaves-another-result-register-alone.json`,
`tests/cli/claimed-result-of-a-callee-without-parameters-stays-bool.json`,
`tests/cli/claimed-result-after-an-earlier-call-keeps-its-return-statement.json`,
`tests/cli/claimed-result-after-a-store-keeps-its-return-statement.json`,
`tests/cli/claimed-bool-result-after-a-conditional-store-keeps-its-return-statement.json`,
`tests/cli/claimed-bool-results-on-several-paths-keep-their-return-statements.json`,
`tests/cli/claimed-results-of-two-types-leave-the-function-its-unsigned-char.json`,
`tests/cli/claimed-results-of-two-types-leave-the-function-its-unsigned-char-on-ppc32.json`,
`tests/cli/claimed-results-of-two-types-leave-the-function-its-unsigned-char-on-thumb.json` and
`tests/cli/claimed-results-of-two-types-keep-the-big-endian-results.json`.

### `fwddead_a64.so` — a claimed tail call on a path removed as unreachable

`fwddead_a64.so` (3032 bytes, SHA-256
`d73dfd8ffd7a22cd4636319b030eb72665f26bd61af4db5482d8dac737487c5c`) is `fwddead.c` built by
Ubuntu GCC 15.2.0 with GNU ld 2.46, not stripped:

```sh
aarch64-linux-gnu-gcc -O2 -fno-stack-protector -fPIC -shared -nostdlib -Wl,--build-id=none \
  -Wl,-z,max-page-size=4096 -Wl,-z,norelro fwddead.c -o fwddead_a64.so
```

The callees are `fwddead.c`'s own hidden `_Bool same(struct node *)`, `_Bool idle(void)` and
`unsigned char uc(struct node *)`, named as in `fwdread.c` with bodies of their own. The four
wrappers are assembled in a file-scope `__asm__`.
`dead_arm` is `mov w9,#0; cbnz w9,1f; b same; 1: b idle` and `dead_uc` the same with `b uc`, so
each has a second tail call on a branch never taken. `live_both` (`cbnz w1,1f; b same; 1: b
idle`) and `live_uc` (`cbnz w1,1f; b same; 1: b uc`) take either branch.

Used by `tests/cli/claimed-bool-result-beside-an-unreachable-tail-call-stays-bool.json`.

### `copiedconst_a64_le.so`, `copiedconst_a64_be.so`, `copiedconst_t32.so`, `copiedconst_a64_le.o`, `copiedconst_x64.so` — a constant passed in two argument registers

`copiedconst_a64_le.so` (4880 bytes, SHA-256
`9262b59492df63413a910fd81592839b6791be9965481d8c658a8c1a07000dfd`) and `copiedconst_a64_be.so`
(4880 bytes, SHA-256 `3ba183117f4ad1d74bb04fa48bc86cf9d5e3f4807c345e4fbe41cc0173738c0e`) are
AArch64 shared objects built from `copiedconst_a64.s` (`llvm-mc -triple=aarch64`, or
`aarch64_be`, `-filetype=obj`, then `ld.lld -shared --no-relax`, with `-EB` for big
endian; LLVM and LLD 21.1.8). `copiedconst_t32.so` (2384 bytes, SHA-256
`ebe13e70ce6379246d6e591021b7b852ec23a25bc51bd8380d3b3188fa98692b`) is the Thumb-2 twin from
`copiedconst_t32.s` (`-triple=thumbv7a-linux-gnueabihf`, `ld.lld -shared`), and
`copiedconst_a64_le.o` (2576 bytes, SHA-256
`1aa20e7da5d39b788b659391ce30010dcc1db304442bac255ca72f2271e7cbcb`) is the little-endian
relocatable object before the link. `ext1` to `ext5` are undefined, so each is a PLT import
(an undefined function of the object), and take one to five arguments. `twice`
passes 64 twice as GCC -O2 does (`mov x3,#64; mov w2,#0; mov x1,x3`), and `twice_word`
passes 17 twice in 32-bit registers. The other functions put a value in a later argument
register and copy it into an earlier one where the later register is scratch: a
tail-duplicated call (`merged`), a value held across a call to the hidden system-call stub
`local1` (`kept`), a swap (`swap`), a staged load (`staged`), a constant behind unset
registers (`hole`), a constant also stored (`stored`), an address `adrp` and `add` build
(`built`), a constant waiting in x2 while x1 moves into x0 (`ordered`), 1 << 32 in x3 of
which `mov w1,w3` copies only the low half (`narrow`), two literal-pool
words staged through r2 and r3 (`pooled`), and GCC -O0's own instructions for `*p = 1;
return accept(fd, NULL, NULL);`, which stage the first NULL through r3 for glibc's
transparent union (`optnull`). `sctty`, in ARM state in the Thumb-2 image, is the
`ioctl(0, TIOCSCTTY, 0)` GCC -O2 gives a caller that ignores the result: `ioctl` is a libc
variadic kuna knows the prototype of, and its third argument is the constant in r2. `lowered` is Clang 21 -O0's own instructions for a
three-way switch on a parameter, one arm of which passes 64 twice (`mov w4,#64; mov
w3,w4`) and one reads the global `g` through the GOT, which kuna re-rolls from its compare
tree. `widths` is GCC 7.5 -O1's own instructions for `if (e == -3) return ext4(p, 5,
(unsigned)e, (unsigned long)e); return 0;` with `e` the fourth parameter: it sets -3 in x3 and
copies its low half into w2 (`mov x3,#-3; mov w2,w3`), -3 at both widths.
`copiedconst_x64.so` (2576 bytes, SHA-256
`d5a1b91c170dd88b0ceb2bde318add2a26b473d912c4997fcc9f50cc36b40b6f`), from `copiedconst_x64.s`
(`llvm-mc -triple=x86_64`, `ld.lld -shared`), is GCC 15.2's `-O0 -fomit-frame-pointer` code for
`open("f", h)`, which stages the literal's address through rdx: x86-64 is not a target the rule
serves. Two rebuilds give the same bytes. Used by `tests/stages/kuna-copiedconst.xml`.

### `importtestedarg_x64.so` — undeclared imports whose arguments the caller also tests
`importtestedarg_x64.so` (14312 bytes, SHA-256
`58fca73ed42819ea2d81aa7f357d5a990ea49364d1f8c28f390cb84212491382`), from `importtestedarg_x64.s`
(GNU as and ld 2.38, `as importtestedarg_x64.s -o t.o && ld -shared t.o -o importtestedarg_x64.so`),
calls the undefined `elapsed`, `ext0`, `ext1`, `ext2` and `dval` through the PLT. `newer` is clang -O2's
code for `if (s[0] == r[0] && s[1] == r[1]) return 0; return elapsed(s[0], r[0]) > 0.0;`: both
values are loaded into `rdi` and `rsi`, compared, and passed. `zeroed` clears `eax` before the
same compare, `single` tests a field in `rdi` and tail-calls `ext1` with it, and `later` moves
`elapsed`'s result whole (`movapd %xmm0,%xmm1`) before adding it. The controls pass nothing:
`stored` also stores the value to a global, `returned` also returns it, `other` loads it into
`rdi` and calls `ext0` on one path and tail-calls `ext1` on the other, `incoming` tests the
caller's own `rdi`, and `gap` tests a loaded `rsi` while `rdi` still holds the caller's argument.
`half` multiplies `dval`'s `double` by 0.5, `bits` byte-swaps its bits (`movq %xmm0,%rax; bswap
%rax`), and `magnitude` joins them with integer bits in `xmm0` before clearing the sign bit.
The `.s` names itself with `.file`, so two builds give the same bytes. Used by
`tests/stages/kuna-importtestedarg.xml` and `kuna-cli/tests/import_tested_args.rs`.

### `libmprotos_{x64,i386,a64}.so` — callers of `<math.h>` imports and `difftime`
Three shared objects built from `libmprotos.c`, whose nine functions each call one import through
the PLT: `fmod`, `log10`, `fmodf`, `lround`, `frexp`, `sincos` (a tail call), `difftime`, `exp`
and `pow`. On x86-64 `grown` and `raised` keep their first argument in `r14` across
`__errno_location` and move it back whole (`movq %r14,%xmm0`) before `exp` or `pow`, then
tail-call the unknown `rescale` with the result `movapd`'d back into `xmm0`. The assembly is
`gcc -O2 -fPIC -fno-builtin -fno-asynchronous-unwind-tables -S`: GCC 11.4 for `libmprotos_x64.s`,
Debian GCC 12.2 for `libmprotos_i386.s` and `aarch64-linux-gnu-gcc` 12.2 for `libmprotos_a64.s`.
Each is linked with no libraries, so the imports stay undefined:
`as libmprotos_x64.s -o t.o && ld -shared t.o -o libmprotos_x64.so` (14712 bytes, SHA-256
`ffa5a690fd2e936f072550ec552e889c3cbfc53b623013e3ee0d07eb648137f8`),
`as --32 libmprotos_i386.s -o t.o && ld -m elf_i386 -shared t.o -o libmprotos_i386.so` (13884 bytes,
`14d1406c24fab93587315ccb7bff1ab962394ea828e3c5f1a7538660bd35f094`), with GNU binutils 2.38, and
`aarch64-linux-gnu-as libmprotos_a64.s -o t.o && aarch64-linux-gnu-ld -shared -z max-page-size=4096
t.o -o libmprotos_a64.so` (6640 bytes,
`7fb8afd35c2093ccf6bf58209a1f489348a437bd6132c117f03e3aa10cc223de`), with GNU binutils 2.40. Two
rebuilds give the same bytes. Used by `tests/stages/kuna-libmprotos.xml` and the `libcsigs` unit
tests.

### `gotimports_{x64,i386,a64}.so` — imports called through their GOT slots
Three shared objects built from `gotimports.c` with `-fno-plt`, so each import is called through its
GOT slot (`call *f@GOTPCREL(%rip)`, `call *f@GOT(%ecx)`, `adrp x4,:got:f; ldr x4,[x4,
:got_lo12:f]; blr x4`) rather than a PLT stub. `later` loads `s[0]` and `r[0]`, compares them and
passes them to the undeclared `elapsed`; `scaled_fmod` and `minutes` call the declared `fmod` and
`difftime`; `twice` passes 64 twice to the undeclared `ext4`, which AArch64 GCC sets once in `x3` and
copies into `x1`. The assembly is `gcc -O2 -fPIC -fno-plt -fno-builtin
-fno-asynchronous-unwind-tables -S` (with `-fno-unwind-tables` for AArch64): GCC 11.4 for
`gotimports_x64.s`, Debian GCC 12.2 for `gotimports_i386.s` and `aarch64-linux-gnu-gcc` 12.2 for
`gotimports_a64.s`. Each is linked with no libraries, so the imports stay undefined:
`as gotimports_x64.s -o t.o && ld -shared t.o -o gotimports_x64.so` (14000 bytes, SHA-256
`1fc221889c2ce2e8ee727571526e14fb77cf13e73b8cc71e4c4754a4c5c59195`) with GNU binutils 2.38,
`as --32 gotimports_i386.s -o t.o && ld -m elf_i386 -shared t.o -o gotimports_i386.so` (13508 bytes,
`853c511ed5a1f532b0edc8befe8f2f8f3486222e89969d2ae1def224252828e9`) and
`aarch64-linux-gnu-as gotimports_a64.s -o t.o && aarch64-linux-gnu-ld -shared -z max-page-size=4096
t.o -o gotimports_a64.so` (5808 bytes,
`2296a6c2739e5a4eb9b17a554c0163a15ffe628051bdcac140172afc0559824b`) with GNU binutils 2.40. Two
rebuilds give the same bytes. Used by `tests/stages/kuna-gotimportcalls.xml`.

### `latereads_x64.so` — register arguments found after dead-code removal began
One x86-64 shared object built from `latereads.c`. Each function calls the unknown `use2`
with `xmm1` set and `xmm0` holding something other than what was last written to it.
`twice` leaves `sin`'s result in `xmm0`. `second` moves `b` back into `xmm0` from `rbp` after
calling `tan`. `reloaded` moves `x` back from `r14` after calling the unknown `fetch`. The
assembly is GCC 11.4 `gcc -O1 -fPIC -fno-builtin -fno-asynchronous-unwind-tables -S`. It is
linked with no libraries: `as latereads_x64.s -o t.o && ld -shared t.o -o latereads_x64.so`
(13992 bytes, SHA-256 `3e670ecbae5bcb925dcea3b2638a81446bce7e6ec8efdc3eb92117977b223908`),
with GNU binutils 2.38. Two rebuilds give the same bytes. Used by
`tests/stages/kuna-libmprotos.xml`.

### `preparedreturn_*.so` — a return value placed before a branch whose other arm calls

Four shared objects, not stripped, built by Ubuntu GCC 15.2.0 and GNU Binutils 2.46:

```sh
F="-shared -nostdlib -Wl,--build-id=none -Wl,-z,max-page-size=0x1000"
powerpc-linux-gnu-gcc -O2 -fPIC -fstack-protector-all $F preparedreturn_ppc32.c -o preparedreturn_ppc32.so
powerpc-linux-gnu-gcc $F preparedreturn_ppc32_calls.s -o preparedreturn_ppc32_calls.so
aarch64-linux-gnu-gcc $F preparedreturn_a64.s -o preparedreturn_a64.so
arm-linux-gnueabihf-gcc $F preparedreturn_arm.s -o preparedreturn_arm.so
```

`preparedreturn_ppc32.so` (5504 bytes, SHA-256
`449e332ea7b52ed7278ff9834702f6f15eb8ef62e60ad877ccfff15540c5ca71`) holds `sum` and `twice`, whose
stack-protector epilogues set `r3` to the return value, test the canary and call the hidden
`__stack_chk_fail_local` the image defines after them (it calls `__stack_chk_fail` through a
secure-PLT stub; `after` keeps that stub from directly following the handler). `preparedreturn_ppc32_calls.so` (5308 bytes, SHA-256
`d6261a382b6fb73da9558d366d517baa38d0ce6dc374db8b1fac66d6595defaf`) is authored: each caller runs
`mulli r3,r3,3; cmpwi r4,0; bne 1f; blr` and calls on the other arm. `early` calls `quiet` (`blr`),
`relayed` calls `relay` (which calls `quiet`), `reads` calls `take` (`addi r3,r3,1`), `outside`
the undefined `ext_note`, `used` calls `quiet` and adds 1 to what it hands back, `second` loads
`r4` and calls `later` (`mr r3,r4; li r4,0`), `forcall` computes the value on the calling arm only,
and in `shared` two checks with their own return values branch to one calling arm.
`preparedreturn_a64.so` (5768 bytes, SHA-256
`52d95b5bddb65473206c0000e728cd00a19281f5530fce247b7198765f2f6e0c`) is the same shape authored for
AArch64 (`add w0,w0,w0,lsl 1; cbnz w1,1f; ret`): `early`, `reads` and `used` as above, and
`counted` calling `bump`, which increments a global, `stored`, which does it with a double in
`d0` and calls `record` (`str d0,[x1]`), and `copied`, which holds the value in `w19` and copies it to
`w0` on each arm before calling `reset` (`mov w0,0`). `preparedreturn_arm.so` (5320 bytes, SHA-256
`87447750ea53ff9e6ff6bcde0ae115f896aec54456a9fbd0d98b896e89535252`) is authored ARM-state code: `differ`
(`cmp r0,#0; moveq r0,#7; cmp r1,#0; bxeq lr; b total`) and `inverse` (`bxne lr`) return `r0`
conditionally ahead of a tail call to `total`, which loads a global into `r0`, `early` calls
the Thumb `still`, and the Thumb `moved` copies its value into `r0` ahead of the branch (`mov r0,r2`). Each `.s` names itself with `.file`, so two builds give the same bytes. Used by `tests/stages/kuna-preparedreturn.xml`
and `kuna-cli/tests/prepared_return.rs`.

## structflow_x86_64

`structflow_x86_64` (16048 bytes, SHA-256
`6e4f1081660b099388ac7256f9c406ecbd4f002217d256259806643b7de5d418`) is built from `structflow_x86_64.c` with
`gcc -O2 -fno-inline -fno-stack-protector -fcf-protection=none -o structflow_x86_64 structflow_x86_64.c`
(symbols kept, no DWARF). `job_run` hands one `struct job *` to `job_name`, which reads the name and
the length, and to `job_due`, which reads the name and the deadline. Neither reader's fields contain
the other's. Used by `kuna-cli/tests/structmerge_flow.rs`.

## vftableshape_pe_x64.exe

`vftableshape_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`7f85d4ccf33b45eb323e793f02ec1f22660fe460cff8c4a1b6bb711381f79237`) is built from
`vftableshape_pe_x64.cpp` as C++ without RTTI (`/GR-`), freestanding, with no symbols:

```bash
clang-cl --target=x86_64-pc-windows-msvc /GR- /GS- /O2 /EHs-c- /Zl /Brepro /c \
  vftableshape_pe_x64.cpp /Fovftableshape_pe_x64.obj
lld-link /entry:start /subsystem:console /nodefaultlib /opt:icf /opt:ref /Brepro \
  /out:vftableshape_pe_x64.exe vftableshape_pe_x64.obj
```

(clang 21.1.8.) `.rdata` holds the C dispatch table `driver_ops` at `0x140002000`, whose address
`driver_init` (`0x140001010`) stores through its pointer parameter, then the vftables of `Shape`
(`0x140002020`), `Circle` (`0x140002040`), `Square` (`0x140002060`), `Red` and `Blue` (one table at
`0x140002080`: `/OPT:ICF` folded their methods and then their tables) and `Widget`'s three tables
back to back at `0x1400020a0`, `0x1400020b8` and `0x1400020c0`, which its constructor
(`0x1400011a0`) stores at `this+0`, `+0x10` and `+0x18`. `Circle`'s destructor (`0x1400010e0`) stores
its table too. Used by `tests/stages/kuna-vftableshape.xml`.

## vftableshape_lookalike_pe_x64.exe

`vftableshape_lookalike_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`e565e98df3e264182048f638ec506c34a100321aac20381f23c3a30850cfe0cb`) is built from
`vftableshape_lookalike_pe_x64.cpp` like `vftableshape_pe_x64.exe` above, at image base `0x150000000`
so that no address collides with that fixture's in the shared stage test:

```bash
clang-cl --target=x86_64-pc-windows-msvc /GR- /GS- /O2 /EHs-c- /Zl /Brepro /c \
  vftableshape_lookalike_pe_x64.cpp /Fovftableshape_lookalike_pe_x64.obj
lld-link /entry:start /subsystem:console /nodefaultlib /opt:icf /opt:ref /Brepro /base:0x150000000 \
  /out:vftableshape_lookalike_pe_x64.exe vftableshape_lookalike_pe_x64.obj
```

(clang 21.1.8.) `.rdata` holds seven constant function-pointer tables that code stores into an object
the way a vftable is stored, then the real vftables. `calc_ops` (`0x150002000`, functions of two ints)
is stored at `this+8` by `Calc`'s constructor (`0x150001000`); `machine_steps` (`0x150002020`, handlers
of a `Ctx` whose first field is an int) at `this+8` by `Machine`'s constructor (`0x150001070`);
`engine_steps` (`0x150002040`) at `this+0` by the constructor of the non-polymorphic `Engine`
(`0x1500010d0`); `sorter_cmps` (`0x150002060`, comparators of the ints a sorter points at) through
its first parameter by `sorter_init` (`0x150001100`). The C tables `buf_ops` (`0x150002070`, whose
`b_reset` stores a pointer into its `Buf` argument at that argument's offset 0), `cur_ops`
(`0x150002080`, whose `c_rewind` stores the address of the global `g_area` there) and `rec_cmps`
(`0x150002090`, comparators whose `r_w` compares the double at offset 0 with `ucomisd`) are stored at
offset 0 by `bufmgr_init` (`0x150001140`), `curmgr_init` (`0x150001150`) and `recsort_init`
(`0x150001170`). The vftables are `Calc`'s (`0x1500020c0`), `Machine`'s (`0x1500020d0`) and `AB`'s two,
which its constructor (`0x1500013a0`) stores at `this+0` (`0x1500020e0`) and `this+8` (`0x1500020f0`,
whose slots are adjustor thunks). Used by `tests/stages/kuna-vftableshape.xml`.

## vftabletypes_pe_x64.exe

`vftabletypes_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`d5adf41dcff67ad2f9b2875e570d8aa34d071d49e26380cf2edcaccea9efa3ee`) is built from
`vftabletypes_pe_x64.cpp` like `vftableshape_pe_x64.exe` above, at image base `0x160000000`:

```bash
clang-cl --target=x86_64-pc-windows-msvc /GR- /GS- /O2 /EHs-c- /Zl /Brepro /c \
  vftabletypes_pe_x64.cpp /Fovftabletypes_pe_x64.obj
lld-link /entry:start /subsystem:console /nodefaultlib /opt:icf /opt:ref /Brepro /base:0x160000000 \
  /out:vftabletypes_pe_x64.exe vftabletypes_pe_x64.obj
```

(clang 21.1.8.) The vftables are `Button`'s (`0x160002010`), `Widget`'s, which is also `Panel`'s first
(`0x160002030`), `Panel`'s second, for `Listener` (`0x160002048`), and `Leaf`'s (`0x160002060`).
`Button::press` is at `0x160001410`, `Panel::on_event` at `0x160001460`, `Leaf::draw` at `0x1600014a0`
and `Widget::measure` at `0x1600013e0`. `made_here` (`0x1600010c0`) constructs
the `Button` it calls, `on_stack` (`0x160001160`) a `Panel` in its frame, and `either` (`0x1600011f0`) a
`Button` or a `Leaf`. `rebuilt` (`0x160001270`) calls a virtual method on its parameter, then constructs
a `Widget` in its place. `use_widget` (`0x160001080`) and `fire` (`0x1600010b0`) call through a
parameter. `file_use` (`0x160001050`) calls through the C callback table `disk_ops` (`0x160002000`).
Used by `tests/stages/kuna-vftabletypes.xml` and `kuna-cli/tests/vftable_types.rs`.

## vftablereuse_pe_x64.exe

`vftablereuse_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`30f0fb2503cd411b6075bfd14a9a3ed715baf85ca6dfc017888a61b44faf782a`) is built from
`vftablereuse_pe_x64.cpp` like `vftabletypes_pe_x64.exe` above, at image base `0x170000000`. Its objects
change class where the code around them does not show it:

- `scopes` (`0x170001060`) has a `Square` (`0x170002000`) and then a `Circle` (`0x170002020`) in one stack
  slot, and `scopes_poly` (`0x170001110`) a `Square` and a `Poly` (`0x170002030`), whose constructor
  (`0x170001170`) branches before it stores the table.
- `Add`'s constructor (`0x170001230`) inlines its base's: it stores `Node`'s table (`0x170002040`), then
  after an if/else its own (`0x170002050`). `File`'s (`0x1700012e0`) has a `lock inc` between `Counted`'s
  table (`0x170002060`) and its own (`0x170002070`). `use_add` (`0x1700011f0`) and `use_file`
  (`0x1700012a0`) make one of each and call it.
- `State::run` (`0x170001350`) is in one table (`0x170002090`) and calls `become_done` (`0x170001310`), which
  builds a `Done` (`0x170002080`) in the object. `start` (`0x170001390`) calls `run` and then `name`.

Used by `tests/stages/kuna-vftablereuse.xml`.

## vftablecontext_pe_x64.exe, vftablecontext_od_pe_x64.exe

`vftablecontext_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`b263b4262b368907cd1c177d4dd8541eaf4779a8b1286831d9c4efea682d2368`) is built from
`vftablecontext_pe_x64.cpp` like `vftabletypes_pe_x64.exe` above, at image base `0x180000000`.
`vftablecontext_od_pe_x64.exe` (4608 bytes, SHA-256
`a249ee2476f48aa4d4d3b177ff248c20ee04ef01f7c59be011c30b9d8e672fa8`) is the same source
built with `/Od` in place of `/O2`, at `0x190000000`. Its tables hold functions that run on an object
which does not hold that table:

- `stream_ops` (`0x180002050`): `sink_use` (`0x180001000`) calls it with the sink's context, a `Stream`.
  `s_push` (`0x180001410`) and `s_flush` (`0x180001440`) call the stream's own virtual methods.
- `conn_ops` (`0x180002000`): the context's first member points at plain data, which `c_avail`
  (`0x180001290`), `c_title` (`0x1800012a0`) and `c_left` (`0x1800012c0`) read. `port_use` is at
  `0x180001060`.
- `filter_vtbl` (`0x180002020`) is a filter's interface, in its first word, and `rend_ops`
  (`0x180002038`) its helpers, at `0x10`. `r_start` (`0x180001350`) and `r_stop` (`0x180001370`) are
  helpers that call the interface, and `f_state` (`0x180001330`) an interface method that calls helpers.

`either_word` (`0x1800010f0`) keeps the stream's vftable or the stream in one variable.

In the `/Od` build `s_flush` is at `0x190001670`, `c_avail` at `0x1900013e0`, `c_title` at `0x190001400`
and `c_left` at `0x190001450`. Used by `tests/stages/kuna-vftablecontext.xml`.

## vftabledeclared_pe_x64.exe

`vftabledeclared_pe_x64.exe` (14626 bytes, PE32+/x86-64, SHA-256
`e0e8c4f11e1a494a0fe1b78b72414ff8f01c908da01195b068d2e9c6d13d3bba`) has debug info that declares a C
interface, `Stream`, and the union that holds one. `copy_out` (`0x1a0001010`) and `put_in`
(`0x1a0001060`) call its methods; `poke` (`0x1a0001080`) calls slot 8 of an object passed as `void *`.
The table of `Shape`, which has no RTTI, is longer than the interface's. Built with mingw-w64 gcc 15.2
and binutils 2.45, in the directory of the source:

```bash
x86_64-w64-mingw32-g++ -O2 -g -gdwarf-4 -gno-column-info -fdebug-prefix-map=$PWD=. \
  -fno-rtti -fno-exceptions -fno-asynchronous-unwind-tables -ffreestanding -nostdlib \
  -Wl,-e,start,--no-insert-timestamp,--image-base,0x1a0000000,--disable-dynamicbase \
  -o vftabledeclared_pe_x64.exe vftabledeclared_pe_x64.cpp -lgcc
```

Used by `tests/stages/kuna-vftabletypes.xml`.

## vftablepast_pe_x64.exe

`vftablepast_pe_x64.exe` (3072 bytes, PE32+/x86-64, stripped, SHA-256
`56095d194c30bd9b981b1ea1728d03b5c89562487edb493539b349513162ad55`): the constructor of `Packet` (`0x1b0001100`)
stores its table and three members, then clears the 32 bytes of `body` at 0x40 with two vector stores.
Built with mingw-w64 gcc 15.2 and binutils 2.45:

```bash
x86_64-w64-mingw32-g++ -O2 -fno-rtti -fno-exceptions -fno-asynchronous-unwind-tables \
  -ffreestanding -nostdlib -s \
  -Wl,-e,start,--no-insert-timestamp,--image-base,0x1b0000000,--disable-dynamicbase \
  -o vftablepast_pe_x64.exe vftablepast_pe_x64.cpp -lgcc
```

Used by `tests/stages/kuna-vftabletypes.xml`.

## vftablewide_pe_x64.exe, vftablewide_pe_x86.exe

`vftablewide_pe_x64.exe` (3072 bytes, PE32+/x86-64, SHA-256
`883c71f5f5f1358f0d76d11afa6b1b76e1a363d3597b48dce7d194313344a0de`) and `vftablewide_pe_x86.exe`
(2560 bytes, PE32/i386, SHA-256
`c0714100f3987864e73648bcd911e64d0c9a44ce5fb6215480d1b3a6241e68c5`), stripped, are both built from
`vftablewide.cpp`. The constructors of `Sized` (`0x1c0001160`, `0x1d01080`) and `Named` (`0x1c0001120`,
`0x1d010a0`) clear two members with one store of 16 or 8 bytes and then set the first. `Blank`'s
(`0x1c00010f0`, `0x1d010c0`) only clears them. Built with mingw-w64 gcc 15.2 and binutils 2.45, and with
clang-cl and lld-link 21:

```bash
x86_64-w64-mingw32-g++ -O2 -fno-rtti -fno-exceptions -fno-asynchronous-unwind-tables \
  -ffreestanding -nostdlib -s \
  -Wl,-e,start,--no-insert-timestamp,--image-base,0x1c0000000,--disable-dynamicbase \
  -o vftablewide_pe_x64.exe vftablewide.cpp -lgcc

clang-cl --target=i686-pc-windows-msvc /GR- /GS- /O2 /EHs-c- /Zl /Brepro /c vftablewide.cpp \
  /Fovftablewide_pe_x86.obj
lld-link /entry:start /subsystem:console /nodefaultlib /opt:icf /opt:ref /safeseh:no /Brepro \
  /base:0x1d00000 /out:vftablewide_pe_x86.exe vftablewide_pe_x86.obj
```

Used by `tests/stages/kuna-vftabletypes.xml`.

## vftablearray_pe_x64.exe, vftablearray_pe_x86.exe

`vftablearray_pe_x64.exe` (3072 bytes, PE32+/x86-64, SHA-256
`b287510e37ec5013abc309020ebe2469892875e9258fa9773494fade87c73ed8`) and `vftablearray_pe_x86.exe`
(2560 bytes, PE32/i386, SHA-256
`f54f808d8b43ddbecb6527d6005998c4276424e87ad124f7a0c7a2a77e04a8d8`), stripped, are built from
`vftablearray.cpp` with clang-cl and lld-link 21. `Poly::set` (`0x1e0001000`, `0x1f01000`) and
`Poly::get` (`0x1e0001030`, `0x1f01020`) index an array member behind the vftable pointer.

```bash
# x86_64, x64, 0x1e0000000; for x86: i686, x86, 0x1f00000 and /safeseh:no
clang-cl --target=x86_64-pc-windows-msvc /GR- /GS- /O2 /EHs-c- /Zl /Brepro /c vftablearray.cpp \
  /Fovftablearray_pe_x64.obj
lld-link /entry:start /subsystem:console /nodefaultlib /opt:icf /opt:ref /Brepro /base:0x1e0000000 \
  /out:vftablearray_pe_x64.exe vftablearray_pe_x64.obj
```

Used by `tests/stages/kuna-vftabletypes.xml`.

## vftablefill_pe_x64.exe, vftablefill_pe_x86.exe

`vftablefill_pe_x64.exe` (4096 bytes, PE32+/x86-64, SHA-256
`1b878b0907454ec9cd3b5e627b362228374bc180a3c1df3c03bb26ce6bbc49e1`) and `vftablefill_pe_x86.exe`
(3072 bytes, PE32/i386, SHA-256
`b359c0b4114e9e5c3d448e6b45d59e78b48debf6592afaa6536e1a9f115087ac`), stripped, are built from
`vftablefill.cpp` like `vftablearray_pe_x64.exe` above, but with `/Od` and at image bases `0x1f0000000` and
`0x2000000`. `Filled::Filled` (`0x1f0001340`, `0x20012b0`) calls `Poly`'s constructor and then fills an
array member in a loop. `carry` (`0x1f0001020`) indexes an array of plain structures and `fill`
(`0x1f00010e0`) one of objects with a vftable pointer, as does `again` (`0x1f0001170`), which computes the
element's address again for the call. Used by `kuna-cli/tests/vftable_types.rs` and, for x86,
`tests/stages/kuna-vftabletypes.xml`.

## ownvftable_x86_64

`ownvftable_x86_64` (3144 bytes, ELF/x86-64, SHA-256
`f997431023a38b6233ed3f6c2c812d1044a1e25b99b62e3207ee7d3caf454c13`) is a program whose debug info
has a `struct vftable_t` of its own. Built with Ubuntu gcc 11.4 and binutils 2.38:

```bash
F="-O2 -fno-stack-protector -fcf-protection=none -fno-asynchronous-unwind-tables"
gcc $F -c ownvftable_x86_64.c -o a.o
gcc -g $F -c ownvftable_x86_64_table.c -o b.o
gcc -static -nostdlib -no-pie -Wl,--build-id=none -Wl,-z,noseparate-code -o ownvftable_x86_64 a.o b.o
```

Only the second file has debug info, so `take` gets the type of the table from `use_table`'s prototype.
Used by `kuna-cli/tests/vftable_types.rs`.

## structnest_x86_64

`structnest_x86_64` (16152 bytes, SHA-256
`8797fcd64d01f79ae62a057e28c93b008cada136d8d62401edebad37017abb4a`) is built from `structnest_x86_64.c` with
`gcc -O2 -fno-inline -fno-stack-protector -fcf-protection=none -o structnest_x86_64 structnest_x86_64.c`
(symbols kept, no DWARF). `main` hands one owner to `owner_name` and `owner_uid`, one job to
`job_owner` and `job_due`, and one node to `node_key` and `parent_key`. `job_owner` passes the job's
`own` member to `owner_name`, and `parent_key` passes the node's `parent` member to `node_key`. Used by
`kuna-cli/tests/structmerge_flow.rs`.

## structctor_x86_64

`structctor_x86_64` (16248 bytes, SHA-256
`872804fc65b4961d355246bd9f0a4c076f32460a768ad952b5c1ab69b49c146e`) is built from `structctor_x86_64.c` with
`gcc -O1 -fno-inline -fno-stack-protector -fcf-protection=none -o structctor_x86_64 structctor_x86_64.c`
(symbols kept, no DWARF). `job_new` returns the job it allocated or NULL, `job_open` hands that job on, and
`job_wait` writes a member of it `job_new` leaves alone and passes it to `job_due`. `job_code` returns an error
code or a job, `job_inner` the address of a job's member, and `box_new` a block whose tag `put_point` and
`put_text` read as two records. Used by `kuna-cli/tests/structmerge_flow.rs`.

## structstale_x86_64, structbudget_x86_64

`structstale_x86_64` (16160 bytes, SHA-256
`6fe09a3e94402422cdf473012ef79ec1fe992a662374cb5d9ddbade3f28a1c71`) is built from `structstale_x86_64.c` with
`gcc -O0 -fno-stack-protector -fcf-protection=none -o structstale_x86_64 structstale_x86_64.c`, and
`structbudget_x86_64` (33256 bytes, SHA-256
`cb6f8831aa1e7513e161b39736f6f6d837ec2588c4203994ed83c70a22468c15`) from `structbudget_x86_64.c` with
`gcc -O2 -fno-stack-protector -fcf-protection=none -o structbudget_x86_64 structbudget_x86_64.c`, each then
`strip --strip-debug` (symbols kept). In the first, callers index what `node_new` and `rec_ensure` return as an
`int *`; in the second, `slab_new` has thirty callers of about a hundred lines. Used by
`kuna-cli/tests/structmerge_flow.rs`.

### `crtnames_pe_i386.exe`, `crtnames_pe_x64.exe` — a static runtime with no symbols

`crtnames_pe_i386.exe` (2,560 bytes, PE32/i386, SHA-256
`30291541b31b601dba02ca087d544f09a6dbf8f8ef4eef209b0b93386758b568`) and
`crtnames_pe_x64.exe` (3,072 bytes, PE32+/x86-64, SHA-256
`316fe19054e5e1ca9ae75b5e1bf8bf7ab67911e67a3818fc2bfa48a3684ec029`) are clean-room. Each
has one function with an 8 KB buffer (`work`@`0x401000`, `0x140001000`) that calls `Fill`
(from `fill.dll`) between the stack probe (`0x401050`, `0x140001060`) and the cookie check
(`0x401080`, `0x1400010b0`), written with the instructions of the Visual C++ runtime's.
The check jumps to a handler that calls `TerminateProcess` (`0x401090`, `0x1400010d0`), and
the load configuration names the cookie. In the i386 file `watch`@`0x4010b0` has the
check's instructions on another global, and `scratch`@`0x4010e0` calls the probe with
a size it computes, through a jump at `0x401110`. Built from the `.s` files with clang 21,
llvm-dlltool import libraries and lld-link (recipe in their headers). Used by
`tests/stages/kuna-crtnames.xml`.

## wintypes_i386, wintypes_x86_64

`wintypes_i386.exe` (4096 bytes, SHA-256
`ab19af9bf1fd489ec8cf80f74881b5dac7a6ba7f79c6a7640d6d909991cfd18e`) and `wintypes_x86_64.exe` (5120 bytes,
SHA-256 `ea561543faa7e805733449f69dd694e12947fa8492986a54a53f38c21aec1ef8`) are built from `wintypes.c`,
whose header comment gives the commands (Ubuntu clang 14.0.0, `llvm-dlltool` 14, the Rust toolchain's
LLD). The source declares the Windows functions it imports itself, so no SDK is needed. Neither image has
symbols. Used by `tests/stages/kuna-wintypes.xml` and `kuna-cli/tests/windows_types.rs`.

## wintypes_rects_x86_64

`wintypes_rects_x86_64.exe` (2560 bytes, SHA-256
`d99e12b9f098c7ecb392d43e03f7096f961c0c8ebae2368290521dc036cdaca2`) is built from `wintypes_rects.c` the same
way: four `RECT`s that `GetWindowRect` fills through a pointer a loop advances. No symbols. Used by
`tests/stages/kuna-wintypes.xml`.

## sdkrecord_find_i386, sdkrecord_mbi_x86_64

`sdkrecord_find_i386.exe` (3584 bytes, SHA-256
`944c0abbb8375919f24404216f6ba6fa74edb18cc724a0512850061c0b7614b8`) is assembled from
`sdkrecord_find_i386.s`, a directory walk laid out as an unoptimizing compiler lays it out, around one
`WIN32_FIND_DATAA` that `FindFirstFileA` or `FindNextFileA` fills on each turn of the loop.
`sdkrecord_mbi_x86_64.exe` (2560 bytes, SHA-256
`9bc1853a2e84c98c13faa520eb6d60485bfd34b9ec9ffa0b9ef38da263bfc673`) is built from `sdkrecord_mbi.c` at
`-O0`: a `MEMORY_BASIC_INFORMATION` cleared member by member and handed to `VirtualQuery` as the address
and as the record. Each header comment gives the commands (Ubuntu clang 14.0.0, `llvm-dlltool` 14, the
Rust toolchain's LLD); no SDK header is needed. No symbols. Used by `tests/stages/kuna-sdkrecord.xml`.

### `crtbehave_pe_i386.exe`, `crtbehave_pe_x64.exe` — routines known only by what they do

`crtbehave_pe_i386.exe` (3,072 bytes, PE32/i386, SHA-256
`d04d9a0ea95a189e3f3b5d2121bc78c2d7f2e06686608f3e9da02ed0638d2487`) and
`crtbehave_pe_x64.exe` (3,072 bytes, PE32+/x86-64, SHA-256
`daf45f4aa35ad2c106bcf17294e007597290e0233c818a2914796c8d0bb1f8fe`) are clean-room and
import nothing. Their string and memory routines were written for them: in the i386 file
a `strcpy`@`0x401040`, a `strcmp`@`0x4010c0` and a `memcpy`@`0x4010e0` with a jump table,
with four functions that differ from one of them in one way and a thunk
(`0x401140`–`0x4011e0`); in the x64 file an SSE2 `strchr`@`0x140001050`, a
`strcspn`@`0x1400010c0` with a `/GS` cookie, a `memset`@`0x140001150` that reads a mode
variable, a `memmove`@`0x140001180`, and a near miss (`0x1400011b0`). Built from the
`.s` files with clang and lld-link (recipe in their headers). Used by
`tests/stages/kuna-crtbehave.xml`.

### `crtbehave_near_pe_i386.exe` — functions that are almost a string routine

`crtbehave_near_pe_i386.exe` (3,072 bytes, PE32/i386 at 0x10000000, SHA-256
`7f786c159c238f31b9549cd09cb3ac03f8b8cc55c5e675c00074016b2b643eb6`) is clean-room and imports
nothing. Each of seven functions does what a C routine does on short calls and differs on
others: a `strcpy` that stops after 0x1fff bytes (`0x10001040`), a `strlen` that
counts in 16 bits (`0x10001080`), a `memset` that changes its byte by a variable it
compares without a branch (`0x100010a0`), a `strcmp` that folds case by a variable
(`0x10001100`), a `wcscmp` that folds the Latin-1 capitals (`0x10001140`), a
`wcscpy` whose other path, chosen by a variable, runs an x87 instruction
(`0x100011c0`) and a `wcslen` whose other path, chosen by a variable, starts with a VEX
instruction (`0x100012b0`). A copy that handles overlap (`0x10001210`), one that copies
forwards (`0x10001240`) and a `strnlen` whose VEX path is chosen by the variable that
the code after a `cpuid` writes (`0x100012e0`) are routines. Built from the `.s` file
with clang and lld-link (recipe in its header). Used by `tests/stages/kuna-crtbehave.xml`.

## winconstants_i386, winconstants_x86_64, winconstants_ambiguous_i386

`winconstants_i386.exe` (3072 bytes, SHA-256
`b74298335edf74ec5e87a1a43720a6e22a5703cd3dc67816282e24f94f9812e6`) and `winconstants_x86_64.exe` (3584 bytes, SHA-256
`0cff1762419faa5b85b21f3faf3e323ab7f6b7fec1ee0ebc8db6ff960467404d`) are built from `winconstants.c`, and
`winconstants_ambiguous_i386.exe` (2560 bytes, SHA-256
`964c7bfb1a80b5fbe51782aa48a5bc4460a3a943f85807e3c1cc72819dd34394`) from `winconstants_ambiguous.c`, the
same way as `wintypes` above (each header comment gives the commands). Every constant is a number in a
slot the Windows metadata ties to a set of values; in the second source, a value the metadata names twice
or with a member of another set. No symbols. Used by `tests/stages/kuna-winconstants.xml` and
`kuna-cli/tests/windows_types.rs`.

## procaddress_i386, procaddress_x86_64, procaddress_declined_i386

`procaddress_i386.exe` (3072 bytes, SHA-256
`b55a1c3f07b1c388ee63c4ba5103ffd11daed6cf9a489c2be65f902a163127b0`) and `procaddress_x86_64.exe` (3072 bytes, SHA-256
`3a2a5c8e42dede3fd30d02d3abe917dc5230237f424665e2d6647782ff0cb4fe`) are built from `procaddress.c`, and
`procaddress_declined_i386.exe` (3072 bytes, SHA-256
`4da1a6a93ac03a422a001149e3dd4f6a800425039d482d14a3021d1222726d8c`) from `procaddress_declined.c`, with clang
14 and lld-link (each header comment gives the commands). Pointers `GetProcAddress` returns for a literal
name, and calls through them; in the second source, results whose pointer is not the named API's
declaration (a writable name the program rewrites, a library path with spaces, an address past the API's
start, one function returning two names' results, two names' results in a table read at a computed index).
No symbols. Used by `tests/stages/kuna-procaddress.xml`.

## fileptr_i386, fileptr_x86_64, fileptr_ucrt_x86_64

`fileptr_i386.exe` (2560 bytes, SHA-256
`67bbe46b0851eed260a5d26bdcc8012d85e97ed37dafb0649397881e4948ef9b`), `fileptr_x86_64.exe` (3072 bytes, SHA-256
`28de54c2574d26e3c6f2b5fd56c133d44252f3868cf8db93d8201c211e3e6477`) and `fileptr_ucrt_x86_64.exe` (3072 bytes,
SHA-256 `dcbb9252af282aadd7513ab851eebb3e56ca4fbea7c945213f85ee3753a83cda`) are built from `fileptr.c` with clang
14, llvm-dlltool 14 and lld-link (the header comment gives the commands), the first two against import
libraries made from `msvcrt_streams.def` (`msvcrt.dll`), the third with `-DUCRT` against one made from
`ucrt_streams.def` (`api-ms-win-crt-stdio-l1-1-0.dll`). The source declares the stream record and functions
itself, so no SDK or runtime header is used. A file's byte count through `fopen`, `fgetc` and `fclose`;
`fprintf` and `fputs` to `stderr` and `stdout` taken from `__iob_func()` (`__acrt_iob_func` in the third);
a helper that reads `_flag`, `_ptr` and `_base` as the runtime's flush does; and a reader whose one pointer
is a stream or a string. No symbols. Used by `tests/stages/kuna-fileptr.xml` and the `msvcrt` unit tests of
`libctypes`.

## fileptr_ctrl_i386, fileptr_ctrl_x86_64

`fileptr_ctrl_i386.exe` (2560 bytes, SHA-256
`eb67200a97bc397960a375013d7be2785117f0af81ebd02e2d5b9dc7f360ed11`) and `fileptr_ctrl_x86_64.exe` (2560 bytes,
SHA-256 `8ffcd18e2b9919d9a9b6dd8f4715a8ee241d5654e2f91c06109673e3638a22e9`) are built from `fileptr_ctrl.c`
with the tools and `msvcrt.dll` import libraries of `fileptr.c` (the header comment gives the commands). A
stream object's control call takes one `void *` that is a stream (`_fileno`), the address the caller wants the
stream written to, or a file name (`fopen`), by command. No symbols. Used by `tests/stages/kuna-fileptr.xml`.

## crtstart_pe_i386.exe

`crtstart_pe_i386.exe` (3,072 bytes, PE32/i386, no symbols, SHA-256
`6b995d1c96c22d2ef4ef082ef23b0f922807619a39ffbd56013b68e25d06bac7`) is a clean-room reduction of the
startup code of a 32-bit MSVC program. Nothing calls `pre_c_init` (`0x4012ce`), `post_pgo_init`
(`0x4012f1`) and `pre_cpp_init` (`0x4012f9`): they are the words of two initializer tables in
`.rdata`, whose ends `common_main` (`0x401305`) passes to `run_table_e` and `run_table`.
`common_main` is reached only by the `jmp` that ends the entry point (`0x401386`), `report`
(`0x401260`) and `flush` (`0x4012b0`) only by the one that ends `check_cookie` and `finish`. `push
eax; call`, which four wrappers open with, also stands on a 4-byte boundary inside `pre_c_init`
(`0x4012e0`) and inside the `__except` filter of `common_main` (`0x401354`), which alone calls
`filter_helper` (`0x4015b0`). Three lookalikes are no functions: the code addresses `0x40121b` and
`0x401105`, whose table `add_up` only sums; `left.tail` (`0x401240`), a block of `left` behind
`right`; and `hop.after` (`0x4013b6`), where `drop_return` jumps back to, behind the call of it and
a byte nothing executes. Three functions nothing names start right behind a constant that decodes as
code: `behind_factor` (`0x401480`) behind the factor `scaled` multiplies by, `behind_iid`
(`0x4014b8`) behind the interface identifier `identifier` returns, and `except_handler` (`0x4014d8`)
behind the text `VC20XC00`, as MSVC lays out `_except_handler3`. `split.far` (`0x401490`) is a block
of `split` that uses no frame and jumps back into it. Four more build no frame and open with the
common pair behind bytes that decode, without a break, as code that runs into them: `behind_text`
(`0x401510`) behind a string, `behind_odd_iid` (`0x401540`) behind an identifier and an odd number
of zeros, `behind_table` (`0x401580`) behind `mov edi,edi` and a switch table, and `behind_fill`
(`0x4015a0`) behind the `add eax,0` MASM aligns with.
Rebuild from this directory with nasm 3.01:
`nasm -f bin -I . -o crtstart_pe_i386.exe crtstart_pe_i386.asm`. Used by
`tests/stages/kuna-crtstart.xml` and `tests/cli/msvc-x86-startup-functions.json`.

## startupmain (a startup whose C runtime is linked in)

Nine stripped images, each one startup that calls `main` with nothing in the image naming the C
runtime. In every one but the GUI form `main` is `return argc < 2 ? 0 : length(argv[1]);`. Used by
`kuna-console/tests/verify_startupmain.rs` and `tests/stages/kuna-startupmain.xml`.

| File | Startup | Bytes | SHA-256 |
|---|---|---|---|
| `startupmain_pe_i386.exe` | MSVC, static UCRT: `main(*p_argc(), *p_argv(), environment())`; `main`@`0x4010b0`, called at `0x40103c` | 2048 | `e87ced7dbb0e8d7132a926353053b77661235886c73eb7aea8797c0719830d2d` |
| `startupmain_gui_pe_i386.exe` | the same, GUI: `wWinMain(&__ImageBase, NULL, command_line(), show)`; `wWinMain`@`0x4010b0` | 2048 | `e5d04ce4eef8aeaa0e0ecc628d5f3d27a04640583be731e4f2b030f0865e3ef6` |
| `startupmain_pe_x86_64.exe` | MinGW-w64, UCRT: `*p_initenv() = envp; main(argc, argv, envp)`; `main`@`0x140001090` | 2048 | `1311c8865240f74b5be85339c2f1673c7e83f38e531195276607dbfa3ba34e1b` |
| `startupmain_doexit_pe_i386.exe` | the first, whose `exit` is `doexit(status, 0, 0)` with `TerminateProcess` and `ExitProcess`; `main`@`0x401100` | 2048 | `20f5921e32a9f78946e16afa799b292b8cd2fa1dc6a46d79b2fc5bf6c27fbc0d` |
| `startupmain_refptr_pe_x86_64.exe` | the MinGW-w64 one, whose `exit` calls through a pointer to the import slot; `main`@`0x1400010a0` | 2048 | `446ff70a273fabba839f7cfc2fc2f798658ba7cec3da15fbf75fec951dd726d0` |
| `startupmain_wrapped_pe_x86_64.exe` | MSVC, static UCRT, behind an entry point that jumps through a zero word; `main`@`0x1400010c0` | 2048 | `f9fe807075f62e809cdb5005103fbbe441fd8682d960b2a6117926425c1b3e42` |
| `startupmain_x86_64` | glibc's `_start`, non-PIE static; `main`@`0x400100` | 512 | `2650fcd8af0a41d591186dc9e3fcbe4c0314fcda4299d7c330bd6407394fe677` |
| `startupmain_musl_x86_64` | musl's `_start` and `_start_c`, which jumps to the runtime; `main`@`0x400100` | 512 | `55db6f93d0d8f8876963720e2d926721e094029da20ed08181ac347a94e8f1d9` |
| `startupmain_i386` | glibc's position-independent i386 `_start`, with its PC thunk; `main`@`0x80480f0` | 488 | `e47f0146c9968f0d6e2931e6d399421717668ab322406829fead5bbb69d4e877` |

The PE images are assembled from this directory with nasm 3.01, the ELF ones with gcc 11.4.0
(Ubuntu 22.04):

```bash
nasm -f bin -I . -o startupmain_pe_i386.exe startupmain_pe_i386.asm
nasm -f bin -I . -DGUI=1 -o startupmain_gui_pe_i386.exe startupmain_pe_i386.asm
nasm -f bin -I . -DDOEXIT=1 -o startupmain_doexit_pe_i386.exe startupmain_pe_i386.asm
nasm -f bin -I . -o startupmain_pe_x86_64.exe startupmain_pe_x86_64.asm
nasm -f bin -I . -DREFPTR=1 -o startupmain_refptr_pe_x86_64.exe startupmain_pe_x86_64.asm
nasm -f bin -I . -DWRAPPED=1 -o startupmain_wrapped_pe_x86_64.exe startupmain_pe_x86_64.asm
F="-nostdlib -static -s -Wl,--build-id=none -Wl,-z,noseparate-code -no-pie"
gcc $F -o startupmain_x86_64 startupmain.S
gcc $F -DMUSL -o startupmain_musl_x86_64 startupmain.S
gcc $F -m32 -o startupmain_i386 startupmain.S
```

## stack_arguments_x86_64.so and stack_arguments_aarch64.so

`stack_arguments_x86_64.so` (2112 bytes, SHA-256
`8fd3264a33c17c86f81d0c11310ab575796ccd99a94cee7ceaea867c0939b2b1`) and `stack_arguments_aarch64.so` (1968 bytes,
SHA-256 `a2058e69b470193576df7e143933358940afe7cdd520c619732cdf439effc82c`) are built from `stack_arguments.c` with
zig 0.16.0 (clang/LLD 21.1):

```
zig cc -target x86_64-linux-gnu -O1 -g0 -fPIC -shared -nostdlib -Wl,-Bsymbolic -Wl,--strip-debug \
  -fomit-frame-pointer -fno-sanitize=undefined -o stack_arguments_x86_64.so stack_arguments.c
```

and the same with `-target aarch64-linux-gnu`. Its functions pass stack arguments whose value, or
whose slot, they also use otherwise. Used by `kuna-cli/tests/calleereadarg_forwarded.rs`.

## stale_stack_arguments_armhf.so, stale_stack_arguments_aarch64.so

`stale_stack_arguments_armhf.so` (4672 bytes, SHA-256
`eb7cd0a1e9fc3902d5edbee169b169a1a2f34a408f62880ae025b7f40c0ae2ac`) is built from `stale_stack_arguments.c` with
Debian's arm-linux-gnueabihf-gcc 12.2.0:

```
arm-linux-gnueabihf-gcc -O2 -fPIC -shared -nostdlib -Wl,-Bsymbolic -Wl,--build-id=none -s \
  -fno-stack-protector -o stale_stack_arguments_armhf.so stale_stack_arguments.c
```

`stale_stack_arguments_aarch64.so` (5000 bytes, SHA-256
`9d52d02796e0639e5429fbe6f07661c0fb7ee5b6cebe188a92c9f25e5196d016`) is the same with
aarch64-linux-gnu-gcc 12.2.0 and `-Wl,-z,max-page-size=4096`. Its functions call a variadic
function while an earlier call's arguments, or their own locals, lie where a `va_arg` could be
read. Used by `kuna-cli/tests/calleereadarg_forwarded.rs`.

## variadic_error_win64.dll

`variadic_error_win64.dll` (3072 bytes, SHA-256
`5fd7ccd6861fbc7466ddb81fb3443fa718b009aeb69f8aec0b528c2228697cf3`) is built from `variadic_error.c` with
x86_64-w64-mingw32-gcc 16.2.0:

```
x86_64-w64-mingw32-gcc -O2 -fno-asynchronous-unwind-tables -nostdlib -shared -s \
  -Wl,--no-insert-timestamp -Wl,-e,0 variadic_error.c -o variadic_error_win64.dll
```

`fail` is variadic and does not return. Used by `kuna-cli/tests/calleereadarg_forwarded.rs`.

## variadic_registers_x86_64.so

`variadic_registers_x86_64.so` (2472 bytes, SHA-256
`ac79b2002cfdd13b34f39042db58c1b92a3be175e508ae5cb40a7718e1ebabec`) is built from `variadic_registers.c` with
zig 0.16.0 (clang/LLD 21.1):

```
zig cc -target x86_64-linux-gnu -O1 -g0 -fPIC -shared -nostdlib -Wl,-Bsymbolic -Wl,--strip-debug \
  -fomit-frame-pointer -fno-sanitize=undefined -o variadic_registers_x86_64.so variadic_registers.c
```

Its two variadic functions hand their named parameters and a `va_list` on to a function that
takes them. Used by `kuna-cli/tests/calleereadarg_forwarded.rs`.

## `conditional_jump_hexagon.elf`: a return behind a conditional jump

```
clang --target=hexagon-unknown-elf -mv60 -O2 -mno-packets -fno-align-functions \
  -fno-unroll-loops -c conditional_jump_hexagon.c -o conditional_jump_hexagon.o
ld.lld -Ttext=0x20000 -e caller conditional_jump_hexagon.o -o conditional_jump_hexagon.elf
```

clang and LLD 23.1.7; 66,156 bytes, SHA-256
`70b1020ccd5ffb366964b977aba4601f3f57d5f43fc294cc7770f00a58b50e9c`. Used by
`kuna-cli/tests/hexagon_conditional_jump.rs`.

## `object_hexagon.o`, `object_pic_hexagon.o`: references in an object file

```
clang --target=hexagon-unknown-elf -mv66 -O2 -c object_hexagon.c -o object_hexagon.o
clang --target=hexagon-unknown-elf -mv66 -O2 -fPIC -c object_hexagon.c -o object_pic_hexagon.o
```

clang 23.1.7; 1,452 and 1,608 bytes, SHA-256
`28199a928a9fbef4a7f98f9752111ac9df06a52a2e1967093d795f26596afe9c` and
`bd1054f0c8f38852d41cfbcaff74792259fddd8e3e4e1fca867987699fe7070e`. Used by `kuna-cli/tests/hexagon_object.rs`.
## switchonly_pe_i386

`switchonly_pe_i386.exe` (2048 bytes, SHA-256
`323eb138805acc00581a3fab3bec8e4c3a5ab87d414ae2e8834ccf291c575e5e`) is built from `switchonly_pe_i386.s` with the
commands in its first comment (clang 22.1.2, LLD 21.1.8). Only the cases of a `switch` call its functions `moves`
(0x401040) and `adds` (0x401060), and in each the instruction before the frame is made ends in the byte of a `ret`.
`picks` (0x4010a0) jumps through a table of the three functions behind it, which nothing else names. Used by
`kuna-console/tests/verify_falseentry.rs`.
## `packet_start_hexagon.so`: a function nothing refers to

```
clang --target=hexagon -mcpu=hexagonv60 -O2 -ffreestanding -fno-stack-protector -fPIC -c packet_start_hexagon.c -o s.o
ld.lld -shared --image-base=0 -z norelro -z max-page-size=4096 --strip-all --build-id=none --hash-style=sysv s.o -o packet_start_hexagon.so
```

clang and LLD 23.1.7; 2,884 bytes, SHA-256
`7c81e37a4f62f37f0dac4fa2279e26f8b24beaee70ac8458cfc193564c9aa85e`. `hidden` is at
0x11e0. Used by `kuna-cli/tests/hexagon_packet_start.rs`.
## leftover_second_return_i386.elf

```
clang --target=i386-linux-gnu -O2 -ffreestanding -fno-pic -fno-asynchronous-unwind-tables -c leftover_second_return.c -o l.o
ld.lld --image-base=0x10000 -e use --strip-debug --build-id=none l.o -o leftover_second_return_i386.elf
```

clang and LLD 23.1.7; 704 bytes, SHA-256
`ef12811d2022d897e696a14b50c08f7bb2d767a53c991b067c03f457b9dac59b`. Used by
`kuna-cli/tests/leftover_second_return.rs`.
### `recursivefloat_i386.o` — a recursive function that returns a double its callee left in ST0

`recursivefloat_i386.o` (672 bytes, ELF32/i386 relocatable, SHA-256
`d8bdb46087279eae6ecee652e656984d4c968c4ec603ca9aa479ec71212d6651`) is built from
`recursivefloat_i386.c` (Homebrew clang 22.1, recipe in the file). `last` returns what it
got from itself or from a function pointer, and copies a double behind the call; `store`
reads the result. Used by `kuna-cli/tests/x87_empty_return.rs`.

## kept_register_x86_64

```
gcc -O2 -ffreestanding -nostdlib -static -fno-asynchronous-unwind-tables -fcf-protection=none \
  -Wl,--build-id=none -Wl,-e,mix4 -Wl,-z,noseparate-code kept_register.c -o kept_register_x86_64
```

gcc 16.2.1; 1,136 bytes, SHA-256
`6410733bf65f752f6edc4eb327cc864ab8f495ea8c06108be1c29731ca29bce4`. Used by
`kuna-cli/tests/leftover_second_return.rs`.
`viewcast_x86_64` is built from `viewcast_x86_64.c` by the gcc command in its first line (gcc 15.2.0,
SHA-256 `6f6db374eb2d84f98bd0262296bca834b94dc1180218c9fec39ade11c5b688d4`). Its functions touch
different members of one record, so each takes it as another type. Used by
`kuna-cli/tests/view_casts.rs`.

## `movsp_xtensa.elf`: Xtensa `MOVSP` in a linked program

```
xtensa-esp32-elf-as movsp_xtensa.s -o movsp_xtensa.o
xtensa-esp32-elf-ld -n -Ttext=0x10000 -e to_a3 movsp_xtensa.o -o movsp_xtensa.elf
xtensa-esp32-elf-objcopy -R .xtensa.info -R .xt.prop movsp_xtensa.elf
```

GNU binutils from crosstool-NG esp-2021r2-patch5, SHA-256
`e2688adbeedf06dfa91430cb3b1b75e5afbb9a8c34331364ee0f8fb8f6738fb5`. Used by
`kuna-cli/tests/target_selection_cli.rs`.
