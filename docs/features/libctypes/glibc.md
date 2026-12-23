# `libctypes glibc` — the published field layouts

`opaque` gives each named libc aggregate its real width and no members. That is enough to keep the pointer-arithmetic seam honest, and
it says nothing about what is at an offset: the refill body of an inlined `getc`
reads `f->field_0x8` (since the incomplete-type fix, the word `((unsigned char
**)f)[1]`), and the value it loads is `unsigned char *` only because the cast
that used to be there said so.

`glibc`, the default on an x86-64 glibc ELF, installs the real x86-64 members of
the aggregates whose layout the platform publishes in an installed header and an
application is meant to read. It started with nine (`FILE`, `stat`, `timespec`,
`timeval`, `tm`, `passwd`, `group`, `option`, `dirent`); the third round below
adds `stat64`, `addrinfo`, `hostent`, `servent`, `pollfd`, `fd_set`, `msghdr`,
`iovec`, `utsname`, `rlimit`, `rusage`, `itimerval`, `utimbuf`, `statvfs`,
`statvfs64`, `sigaction` and `sigset_t`, and moves the default.

```
$ kuna decompile-all O2/coreutils/stripped/fmt --addr 0x2f30 --option libctypes opaque
void sub_2f30(FILE *a0)
{
  ...
  v6 = *(unsigned char **)&a0->field_0x8;
  if (*(unsigned char **)&a0->field_0x10 <= v6)
    v4 = __uflow(a0);
  else {
    *(unsigned char **)&a0->field_0x8 = &v6[1];

$ kuna decompile-all O2/coreutils/stripped/fmt --addr 0x2f30 --option libctypes glibc
void sub_2f30(FILE *a0)
{
  ...
  v6 = (unsigned char *)a0->_IO_read_ptr;
  if (a0->_IO_read_end <= v6)
    v4 = __uflow(a0);
  else {
    a0->_IO_read_ptr = (char *)&v6[1];
```

The second half of the value is that a loaded field carries the FIELD's type,
not the cast's. `stat::st_size` is a signed `long`, so a wrapper that returns
`-1` on failure stops printing its sentinel as an unsigned bit pattern
(`decompiler/crates/kuna-analysis/tests/fixtures/libctypes_glibc_x86_64`, the
stage fixture, console spelling):

```
- unsigned long size_of(char *a0,stat *a1)        + int8 size_of(char *a0,stat *a1)
-   if (!stat(a0,a1))                             +   if (!stat(a0,a1))
-     return *(unsigned long *)&a1->field_0x30;   +     return a1->st_size;
-   return 0xffffffffffffffff;                    +   return -1;
```

## Provenance — every offset was measured, not remembered

`.scratch`-built program, compiled and run on the machine this was written on
against the installed headers. It is reproduced here in full because the tables
in `kuna_libctypes/glibc.rs` are a transcription of its output and nothing else.

```c
#define _GNU_SOURCE
#include <stdio.h>
#include <stddef.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <pwd.h>
#include <grp.h>
#include <getopt.h>
#include <dirent.h>
#include <gnu/libc-version.h>

#define F(S,M) printf("%-10s %-22s off=0x%-4zx size=%zu\n", #S, #M, offsetof(S,M), sizeof(((S*)0)->M))
#define SZ(S)  printf("== %-12s sizeof=%zu align=%zu\n", #S, sizeof(S), _Alignof(S))
/* ... one F() per member of FILE, struct stat, struct timespec, struct timeval,
       struct tm, struct passwd, struct group, struct option, struct dirent ... */
```

Output (`glibc 2.35`, x86-64):

```
== FILE         sizeof=216 align=8
FILE       _flags                 off=0x0    size=4
FILE       _IO_read_ptr           off=0x8    size=8
FILE       _IO_read_end           off=0x10   size=8
FILE       _IO_read_base          off=0x18   size=8
FILE       _IO_write_base         off=0x20   size=8
FILE       _IO_write_ptr          off=0x28   size=8
FILE       _IO_write_end          off=0x30   size=8
FILE       _IO_buf_base           off=0x38   size=8
FILE       _IO_buf_end            off=0x40   size=8
FILE       _IO_save_base          off=0x48   size=8
FILE       _IO_backup_base        off=0x50   size=8
FILE       _IO_save_end           off=0x58   size=8
FILE       _markers               off=0x60   size=8
FILE       _chain                 off=0x68   size=8
FILE       _fileno                off=0x70   size=4
FILE       _flags2                off=0x74   size=4
FILE       _old_offset            off=0x78   size=8
FILE       _cur_column            off=0x80   size=2
FILE       _vtable_offset         off=0x82   size=1
FILE       _shortbuf              off=0x83   size=1
FILE       _lock                  off=0x88   size=8
FILE       _offset                off=0x90   size=8
FILE       _codecvt               off=0x98   size=8
FILE       _wide_data             off=0xa0   size=8
FILE       _freeres_list          off=0xa8   size=8
FILE       _freeres_buf           off=0xb0   size=8
FILE       __pad5                 off=0xb8   size=8
FILE       _mode                  off=0xc0   size=4
FILE       _unused2               off=0xc4   size=20
== struct stat  sizeof=144 align=8
struct stat st_dev  off=0x0 size=8      struct stat st_blksize off=0x38 size=8
struct stat st_ino  off=0x8 size=8      struct stat st_blocks  off=0x40 size=8
struct stat st_nlink off=0x10 size=8    struct stat st_atim    off=0x48 size=16
struct stat st_mode off=0x18 size=4     struct stat st_mtim    off=0x58 size=16
struct stat st_uid  off=0x1c size=4     struct stat st_ctim    off=0x68 size=16
struct stat st_gid  off=0x20 size=4     (__pad0 @ 0x24, __glibc_reserved[3] @ 0x78)
struct stat st_rdev off=0x28 size=8
struct stat st_size off=0x30 size=8
== struct timespec sizeof=16  tv_sec @0x0  tv_nsec @0x8
== struct timeval  sizeof=16  tv_sec @0x0  tv_usec @0x8
== struct tm       sizeof=56  tm_sec@0x0 tm_min@0x4 tm_hour@0x8 tm_mday@0xc tm_mon@0x10
                              tm_year@0x14 tm_wday@0x18 tm_yday@0x1c tm_isdst@0x20
                              tm_gmtoff@0x28 tm_zone@0x30
== struct passwd   sizeof=48  pw_name@0x0 pw_passwd@0x8 pw_uid@0x10 pw_gid@0x14
                              pw_gecos@0x18 pw_dir@0x20 pw_shell@0x28
== struct group    sizeof=32  gr_name@0x0 gr_passwd@0x8 gr_gid@0x10 gr_mem@0x18
== struct option   sizeof=32  name@0x0 has_arg@0x8 flag@0x10 val@0x18
== struct dirent   sizeof=280 d_ino@0x0 d_off@0x8 d_reclen@0x10 d_type@0x12 d_name@0x13[256]
```

The four rows this output shows that the tables do NOT carry — `stat::__pad0`,
`stat::__glibc_reserved`, `FILE::__pad5`, `FILE::_unused2` — are measured here on
purpose: the width they occupy has to be accounted for, and the reason they are
left out is a judgement, not an omission. See the first of the three rules below.

### Third round: the program reads the tables

The first-round program above is a transcription source; the third round
replaces it with one that cannot drift from the tables. `crosscheck.py`, beside
this file, parses `GLIBC_LAYOUTS` out of `glibc.rs` and the widths out of
`NAMED_AGGREGATES`, generates the `offsetof`/`sizeof`/`_Alignof` program for
every row it finds (with `_GNU_SOURCE` and `_LARGEFILE64_SOURCE`, the macros the
member spellings assume), builds it with the host `cc` and compares:

```
$ python3 docs/features/libctypes/crosscheck.py | tail -1
173 rows in 26 aggregates, 0 mismatches
```

## What is NOT laid out

`DIR`, `mbstate_t`, `termios`, `sockaddr` and `pthread_mutex_t` keep the sized
opaque shell under `glibc` too: glibc publishes no layout for `DIR` at all, and
the rest are unions of reserved words no caller reads by name. `fd_set`'s member
is spelled `fds_bits`, its name under `_GNU_SOURCE`; without a feature macro the
header calls it `__fds_bits`, so a printed `set.fds_bits[0]` compiles against
the header a GNU program is built with. `utsname`'s sixth member is the same
case: `domainname` under `__USE_GNU`, `__domainname` otherwise. It was a hole at
first, which printed `strcpy(a0,&name.field_0x145)` against a definition that
called those bytes `_pad145`; the row makes the access and the definition one
spelling, `name.domainname`.

## Three rules the tables obey

**No row glibc reserves for itself.** `stat::__pad0`, `stat::__glibc_reserved`,
`_IO_FILE::__pad5` and `_IO_FILE::_unused2` are measured like every other row and
then deliberately left out, so those offsets stay holes and print in the neutral
offset form. The reason is in the sweep below: over sixteen binaries the reserved
rows fired **28** times, and not one of those 28 was worth having. Nineteen were
whole-struct copies spilling padding, where `v12.__glibc_reserved[0] =
v13.__glibc_reserved[0]` says exactly as much as `v12._120_8_ = v13._120_8_`;
eight were lies (below); one was an address computation the name made harder to
read, `(long)v32.__glibc_reserved + v10 * 4 + -0x78` where the hole gives
`(long)&v32.st_dev + v10 * 4`. A member no program may read has no truthful use
that carries information, so naming it can only cost.

The rule has one member it does not cover: `sigset_t::__val`, the set's own
sixteen words rather than padding beside a value. The only thing a body does
with it is copy a mask a word at a time — `act.sa_mask = caught_signals` is
sixteen word moves — and without the member each word prints through a cast
(`*(unsigned long *)((long)&act.sa_mask + 0x18)`); with it,
`act.sa_mask.__val[3]`. On the first corpus run of the third round, before the
member existed, 537 of the 711 casts through a libc member were those copies.

**One self-reference.** `_IO_FILE::_chain` and `_IO_FILE::_freeres_list` are
`struct _IO_FILE *` in the header and `void *` here. Completing a struct re-keys
it into a new `Rc` (`TypeFactory::set_fields_struct`), so a `FILE *` built
against the shell WHILE the shell is being filled would be stranded on the
incomplete one and the program would carry two stream types. Nothing reads
`_chain`; the cost is a name, the alternative is a split type. `addrinfo::ai_next`
is the exception, because every `getaddrinfo` caller walks it
(`for (p = res; p; p = p->ai_next)`): `addrinfo` is declared first
(`kuna_declare_record`), `ai_next` is built against the declaration, and the
completion is filled into that same declaration, so there is one `addrinfo` and
the walk reads it with no cast (`glibc_addrinfo_links_to_itself`).

**At most one level of by-value nesting.** `stat` holds three `timespec`s by
value, `rusage` and `itimerval` two `timeval`s and `sigaction` a `sigset_t`, and
none of those holds an aggregate, so the recursive mint terminates by
construction rather than by a depth counter, and `dependent_order`'s
definition-before-use walk stays finite. Both properties are unit-tested
(`glibc_layouts_nest_at_most_one_level`).

## The target gate

A field name is a claim about what is at an offset, so the layouts are installed
only where the claim is checkable: an **ELF** for **x86-64** whose `.dynstr`
names glibc (the `libc.so.6` soname, or a `GLIBC_2.x` symbol version —
`.gnu.version_r`'s version names live in `.dynstr`). musl, another libc, another
architecture and a statically linked image all fall back to the `opaque` shells.
For a static image that costs nothing: these tables are matched against IMPORTED
names only, so a static image has no named aggregate to lay out in the first
place.

Where the image's own debug info already describes the aggregate, the adoption
rule is unchanged — a held definition of the declared width is taken whole and no
published layout is installed over it. That is what `tests/stages/kuna-libctypes.xml`
passes 1-3 pin, and why passes 4/5 use a fixture built without `-g`.

A name the operator declares by hand (`--define-function 0x…=fopen`) arrives long
after load, with the image out of reach, so it cannot re-run that gate. It does
not try. The gate's answer is carried forward as a fact about the image —
`AnalysisOutput::libctypes_glibc`, set by `LibcTypesPass::run` at the moment it
checks the target, kept by the console, and handed to
`declared_libc_prototype` as its `layout` argument — and the declared path is
told, not asked.

An earlier version of this read the layout off the PROGRAM instead: the option
value plus one held aggregate whose offset-0 member carried the table's name.
That was wrong, and a 32-bit MIPS glibc image is the counterexample. `st_dev` is
at offset 0 of a MIPS32 `stat` and `tv_sec` at offset 0 of a MIPS32 `timespec`,
so the image's own debug info satisfied the program half and the target gate was
bypassed:

```
$ mipsel-linux-gnu-gcc -g -O1 -o mp2 mp2.c        # sz(const char *, struct stat *), myopen() @0x400810
$ kuna decompile-project ./mp2 -o out --define-function 0x400810=fopen --option libctypes glibc
$ sed -n '/^struct FILE {/,/^};/p' out/mp2.h
struct FILE {
    int _flags;
    undefined1 _pad4[4];
    char *_IO_read_ptr;
    undefined1 _padc[4];
    ...
    int _fileno;                 /* at 0x70 */
```

On that target `sizeof(FILE)` is not 216 and no pointer in it is 8 bytes wide —
the `_padN` filler is the emitter saying so. With the gate decision carried
forward the same command gives `typedef struct FILE FILE; /* opaque */`. Two
controls hold it there: a **statically linked** x86-64 glibc image (no `.dynstr`,
so the gate refuses) also gets the shell for a declared `fopen`, although its own
DWARF `stat` is as field-filled as it gets; and a dynamically linked x86-64
glibc image still gets the full layout for a name it never imported.

Two tests hold it: `verify_libctypes_glibc_target.rs` declares the same name
(`getgrnam` — imported by neither image, and the only thing that would name a
`group`) against both real ELFs, and the MIPS arm fails against the old heuristic
when that is reinstated. The MIPS fixture is built `-g` on purpose, because
without debug info the old code refused it too and the test would prove nothing.

The size floor an adversarial review suggested alongside this — refuse a held
aggregate whose width is not `NAMED_AGGREGATES[name].size` — is already the
adoption rule in `named_aggregate` (`usable()`), and would not have been enough
on its own: a musl x86-64 `timespec` is 16 bytes with `tv_sec` at 0, exactly like
glibc's, because that part is the kernel ABI. Only the target gate separates
them, so the target gate is what decides.

## Whole-corpus sweep — `opaque` vs `glibc`

Twenty-six binaries, whole-binary `kuna decompile-all` in both arms, in three
disjoint groups: eight picked here, eight by a first adversarial review, ten by a
second. The first sixteen are classified hunk by hunk (179 of 8,290 functions
change text); the last ten are counted, and they are where the `PTRSUB(`
counterexample comes from. Raw outputs are in `.scratch/{review2,rev3}/` of the
branch; the counts are one script, `census.py` beside this file
(`python3 docs/features/libctypes/census.py <dir>..`), and the classification is
reproduced in `corpus-hunk-classification-glibc.txt`.

| | `opaque` | `glibc` |
|---|---:|---:|
| `PTRSUB(` (the functional form the sizing rule exists to prevent) | 0 | **2** |
| `field_0x<hex>` accesses | 792 | **28** |
| `undefined8` declarations | 65 | **34** |
| stack declarations | 14,487 | 14,477 |
| piece reads (`NAME._<off>_<size>_`) | 2,946 | **2,429** |
| cross-field piece **writes** (a new shape) | 0 | 51 |
| named reserved members (`__pad0`, `__glibc_reserved`, …) | 0 | **0** |

On the classified sixteen alone the same script gives `PTRSUB(` 0/0, `field_0x`
651 → 9, piece reads 1,580 → 1,273, by-value named-aggregate locals 132 → 134.
Of the 28 surviving `field_0x` accesses, nine are in that set — four padding
bytes inside a copied `struct tm` in findutils `find`, three address forms in
`e2fsck`, two diffutils reads the reserved-row rule keeps neutral.

### `PTRSUB(` is not 0 in both arms — retraction

An earlier version of this table, of `record.json` and of the PR body said
`PTRSUB(` stays 0 in both arms everywhere. **That is false.**

```
$ kuna decompile-all O2/libselinux/stripped/libselinux.so.1 --option libctypes opaque | grep -c 'PTRSUB('
0
$ kuna decompile-all O2/libselinux/stripped/libselinux.so.1 --option libctypes glibc  | grep -c 'PTRSUB('
2
```

Both are in `sub_13530` @`0x13530`, where `v14` is a `FILE *` and `v50`/`v61` are
`int *`:

```
-                                    v50 = (int *)v14;
+                                    v50 = PTRSUB(v14,0);
```

`opaque` gives `FILE` no member at offset 0, so `RulePtrsubUndo` removes the
`PTRSUB` and the cast prints; `glibc` puts `_flags` there, the `PTRSUB` is
matching, and the printer falls back to the functional form instead of
`&v14->_flags`. That fallback is **pre-existing engine behaviour**, reachable on
`origin/main` today wherever a struct is DWARF-complete — the same library's
unstripped twin, with no libctypes value involved, emits three of them
(`kuna decompile-all O2/libselinux/compiled/libselinux.so.1 | grep -c 'PTRSUB('`
= 3, all `PTRSUB(aeref.ae,0x30)`). What the `glibc` value does is reach that
shape on a stripped image. It is rare — 2 sites in 26 binaries, all in one
function of one library — but the control claim was wrong and the number is 2.

### The cross-field piece write — a shape the hunk buckets do not name

An 8-byte load spanning two 4-byte fields is decomposed into piece writes on a
scalar local:

```c
unsigned long f(const char *p, struct stat *st){
    if (stat(p,st)) return 0;
    unsigned long v; memcpy(&v,(char *)st+0x18,8); return v; }
```
```
opaque:  return *(unsigned long *)&a1->field_0x18;
glibc:   unsigned long v1;
         v1._0_4_ = a1->st_mode;
         v1._4_4_ = a1->st_uid;
         return v1;
```

Harder to read than the neutral cast, and not one of {field name, value type
change, cast change}. 51 sites over the 26 binaries, all in the classified
sixteen (`tar` 12, `find` 7, `ls` O2 7, `ls` O0 6, `stat` 6, `du` 6, `diff` 6,
`e2fsck` 1). Piece reads still fall 2,946 → 2,429 corpus-wide, so the class is a
net win and these 51 are the part that is not. Four binaries move the other way
on the piece count — `ssh-keygen` 253 → 266, `ls` O2 146 → 151, `ls` O0 26 → 29,
`du` 138 → 139 — and `ssh-keygen`'s increase is a different shape entirely (it
has zero cross-field writes); see the swallowed-slot section below.

### The array-index hazard, and where it goes wrong

A sized pointee makes `p[k]` step by the aggregate's width, so an index respells
an offset. There are two shapes of that and they do not behave alike.

**Member, then index** — `p->d_name[k]`. 31 sites over the sixteen binaries,
every one of them `dirent::d_name`, and every one an improvement: `d_name` is a
`char[256]`, so findutils' dotfile test goes from three offset fields to the
array it is.

```
- if ((vN->field_0x13 != '.') || ((vN->field_0x14 && (vN->field_0x14 != '.' || vN->field_0x15))))
+ if ((vN->d_name[0] != '.') || ((vN->d_name[1] && (vN->d_name[1] != '.' || vN->d_name[2]))))
-   vN = strlen(&vN->field_0x13);
+   vN = strlen(vN->d_name);
```

**Index, then member** — `p[k].member` with `k` not 0. This is the hazard the
refuters raised, and an earlier version of this file claimed every occurrence of
it was an improvement. **That was wrong**, and the binary that shows it is the
one the item spec named. It fires 10 times; **4 are true and 6 are confident
mis-names.**

e2fsprogs `e2fsck`, `init_resource_track` @ `0x339d0` — nine of the ten sites.
`gettimeofday(a0, NULL)` is the only thing in the stripped binary that says what
`a0` is, so `a0` becomes `timeval *`; it is really a
`struct resource_track *`, whose first three members happen to be `timeval`s.

```
$ kuna decompile-all O2/e2fsprogs/stripped/e2fsck --addr 0x339d0 --option libctypes opaque
  *(unsigned long *)&a0[3] = sbrk(0);
  *(unsigned long *)&a0[3].field_0x8 = 0;
  *(unsigned long *)&a0[4] = 0;
  *(unsigned long *)&a0[1] = v3;              /* and a0[1].field_0x8, a0[2], a0[2].field_0x8 */

$ kuna decompile-all O2/e2fsprogs/stripped/e2fsck --addr 0x339d0 --option libctypes glibc
  a0[3].tv_sec = sbrk(0);
  a0[3].tv_usec = 0;
  a0[4].tv_sec = 0;
  a0[1].tv_sec = v3;                          /* and a0[1].tv_usec, a0[2].tv_sec, a0[2].tv_usec */
```

The unstripped twin (`O2/e2fsprogs/compiled/e2fsck`, `iscan.c:61`) says what
those are:

```c
struct resource_track {
    struct timeval time_start, user_start, system_start;   /* 0x00, 0x10, 0x20 */
    void *brk_start;                                       /* 0x30 */
    unsigned long long bytes_read, bytes_written;          /* 0x38, 0x40 */
};
    track->brk_start = sbrk(0);
    track->bytes_read = 0;
    track->bytes_written = 0;
```

So `a0[1]` and `a0[2]` really are `timeval`s and their four `tv_sec`/`tv_usec`
names are right; `a0[3].tv_sec`, `a0[3].tv_usec` and `a0[4].tv_sec` are
`brk_start`, `bytes_read` and `bytes_written` and their names are wrong. Five
sites, where `opaque` printed a neutral offset.

diffutils `diff` at `-O2 -fno-inline`, `0x8e70` — the tenth. A `stat *` walking
`struct file_data { int desc; char const *name; struct stat stat; … }`
advances by `&v15[2].st_nlink`, which is pointer arithmetic to the next
`file_data`, not a read of `st_nlink`. `opaque` printed
`&v16[2].field_0x10`.

That same function is why the reserved rows are gone. `v15` points at the `stat`
member, so the enclosing struct's own `desc` and `name` sit at `-1` index plus
0x80 and 0x88 — inside `__glibc_reserved`. With those rows carried it read

```
    if ((int)v15[-1].__glibc_reserved[1] != -1)      /* really cmp.file[N].desc */
      v9 = (char *)v15[-1].__glibc_reserved[2];      /* really cmp.file[N].name */
```

and it now reads `*(int *)&v15[-1].field_0x80` / `*(char **)&v15[-1].field_0x88`,
which is what `opaque` says too. Eight sites recovered.

The price is the other nineteen, and they are worth naming because a review
counted four of them as mis-names too. `dpkg-statoverride`'s `v12.__pad0` /
`v12.__glibc_reserved[k]` lines are **not** mis-names: `v12` really is a
`struct stat`, filled by the `fstat(v2,&v12)` three lines above, and the source
assigns the whole struct to a global, so the compiler copies its padding as well.
Those four names were right. The other fifteen are the same shape in coreutils
`stat`, findutils `find` and `tar`. All nineteen go back to the offset form, and
that is the trade — a copy of padding is the one place the name tells a reader
nothing:

```
  dat_100c0 = v12.st_gid;
- dat_100c4 = v12.__pad0;          + dat_100c4 = v12._36_4_;
  dat_100c8 = v12.st_rdev;
```

**The hazard is inherent, not a bug in a table.** A pointee named from one call
site is a claim about the whole object, and when the object is bigger than the
claim, every offset past the aggregate is mis-attributed. The reserved rows made
it worse and are gone; the rest of it (`tv_sec` for `brk_start`) is the cost of
`glibc` over `opaque` and is one of the reasons `opaque` stays the default.

### The rest of the hunks

Field names that actually land, across the sixteen binaries: `tm_*`, `d_name`,
`d_type`, `pw_*`, `gr_*`, `d_ino`, plus the `_IO_*` and `st_*` families.
`option`'s members (`name`, `has_arg`, `flag`, `val`) appear nowhere: a
`getopt_long` table is a static initializer these programs never read back
through the pointer.

| class | hunks |
|---|---:|
| a field name replaces an offset (`->field_0x8` → `->_IO_read_ptr`, `._0_8_` → `.st_dev`) | 613 |
| a cast or a literal is respelled (`*v2 = 10` → `*v2 = '\n'`, `0xffffffffffffffff` → `-1`) | 20 |
| a declaration takes the field's type (`long *` → `unsigned long *`, `undefined8` → `long`) | 12 |
| the classifier's `OTHER` | 239 |

The 239 are what the classifier's declaration regex does not match: declaration-list
churn — a stack slot regrouped, a local retyped, a `// rax` comment gained or lost.
They were reviewed by grouping into 137 distinct normalized shapes; every one is
declaration churn except the three printer respellings below. The index shapes
(41 sites) cut across these classes and are counted above.

### A slot the compiler reuses is named wrong in one half

e2fsck's `ext2fs_add_journal_inode3` @ `0x61c00` holds both a `struct stat` (for
its `fstat`) and a `struct ext2_inode`, and the compiler gives them one stack
slot. kuna types that slot `stat` in **both** arms — the declaration is already
wrong under `opaque` — but `opaque` reads the inode half as neutral offsets and
`glibc` names them.

```
- if (v18._28_4_)            + if (v18.st_uid)                /* i_gid */
- v18._26_2_ = 1;            + v18.st_mode._2_2_ = 1;         /* i_links_count */
- v18._0_2_ = 0x8180;        + v18.st_dev._0_2_ = 0x8180;     /* i_mode */
- v18._32_4_ |= 0x80000;     + v18.st_gid |= 0x80000;         /* i_flags */
```

It is the same failure as the index hazard with a different cause: a claim about
an object, made from one call site, applied past what the claim covers. The
slot rule of chapter 06 now gives such a slot back what it had before the
layouts: two bytes from inside `st_dev` are another object's, so the stripped
build prints the inode's words at byte offsets of a fieldless `stat`, as
`opaque` does (fixture `journal`, stage #80).

### Three printer respellings

One shape in the residue looked like a defect and is not. In coreutils `stat`,
`*(unsigned int *)&v10[3] & 0xf000` becomes `v10[3] & 0xf000` once the pointee
goes from `long` to `unsigned long`. That is a pre-existing property of the
printer, not of this change, and it reproduces on `main` with no libctypes
involved at all:

```c
int f_u(unsigned long *p){ return (*(unsigned int *)&p[3] & 0xf000) == 0x4000; }
int f_s(long *p)         { return (*(unsigned int *)&p[3] & 0xf000) == 0x4000; }
```

```
int4 f_u(uint8 *p) { return (int4)((p[3] & 0xf000) == 0x4000); }
int4 f_s(int8 *p)  { return (int4)((*(uint4 *)&p[3] & 0xf000) == 0x4000); }
```

`*(char *)&vN[4]` → `(char)vN[4]` is the same class. The third is a loss: in
that same e2fsck function a 4-byte-element copy loop walks `&v18.st_rdev`, which
is now 8 bytes wide, so the increment stops being an element step.

```
- v19 = (unsigned int *)&v18.field_0x28;  v2 = &v19[1];                  *v20 = *v19;
+ v19 = &v18.st_rdev;                     v2 = (uint8 *)((int8)v19 + 4);  *v20 = (int4)*v19;
```

### Swallowed stack slots: the class that costs declarations

A frame slot grows and absorbs its neighbours, and every use of the absorbed
slots becomes a piece accessor on the survivor. Corpus-wide the stack
declaration count moves **14,487 → 14,477**, and only five of the 26 binaries
move at all:

| | `opaque` | `glibc` | |
|---|---:|---:|---:|
| shadow `useradd` | 158 | 151 | −7 |
| openssh `ssh-keygen` | 1,241 | 1,239 | −2 |
| `kmod` | 314 | 312 | −2 |
| cronie `crond` | 205 | 204 | −1 |
| findutils `find` | 1,032 | 1,034 | +2 |

The other 21 are unchanged. Three shapes hide in that net, and only the first is
a recovery.

**A real aggregate.** `kmod` `sub_9e20` @ `0x9e20`: three slots become the
`timeval[2]` that is actually there (32 bytes at `-0x3bb8`, covering exactly
them), at a cost of two declarations.

```
- char *v48; // stack - 0x3bb8     int v76; // stack - 0x3bb0     undefined4 v77; // stack - 0x3bac
+ timeval v47 [2]; // stack - 0x3bb8
```

**Plain pointers — no aggregate involved.** openssh `ssh-keygen` `sub_14bc0` @
`0x14bc0` (`do_gen_krl`): three unrelated slots, two of them `char *`, merge into
one byte array and every use becomes a piece accessor. This one is a straight
regression — `char *v27` said more than `v26._8_8_` does — and it is the whole of
`ssh-keygen`'s piece-read increase (33 of its 266 glibc piece reads are
`v26._N_N_`, against 8 for the slot they replaced).

```
- char *v26; // stack - 0x100    char *v27; // stack - 0x108    char v29 [8]; // stack - 0x110
+ char v26 [24]; // stack - 0x110
+     v26._8_8_ = &v30[strspn(v30," \t")];
+     if ((!*v26._8_8_) || ((v6 = *(char *)v26._16_8_, v6 && (v6 != '-'))))
```

**A by-value aggregate lost.** shadow `useradd` `main` @ `0x6480`, the largest
single move. `opaque` recovers a 144-byte `stat` stack symbol at `-0x218`;
`glibc` does not — a neighbouring `char[16]` at `-0x268` grows to `char[128]` and
swallows it.

```
$ kuna decompile-all O2/shadow/stripped/useradd --addr 0x6480 --option libctypes opaque
  char v45 [16];   // stack - 0x268
  long v65;        // stack - 0x258    (and v66..v68)
  stat v75;        // stack - 0x218

$ kuna decompile-all O2/shadow/stripped/useradd --addr 0x6480 --option libctypes glibc
  char v44 [128];  // stack - 0x268
    v44._16_8_ = v27 / 0x15180;
    stat("/var/log/lastlog",(stat *)&v44[0x50]);
```

Both arms export 43 `variables[]` rows; the `stat` row is one of them in `opaque`
and none of them in `glibc` (`long` 7 → 4, `undefined8` 10 → 15). Two other
`useradd` functions (`0xfde0`, `0x16520`) gain a by-value `stat` that `opaque`
did not have, which is why `byvalue.py`'s count over the sixteen classified
binaries nets **132 → 134**. Read that as a count, not an invariant: it is a net
and it hides motion in both directions on the exact `variables[]` surface
decbench scores.

**The metric cannot see it.** `shadow::O2::useradd` `main` scores
`0.08064516129032258` with `{tp: 5, fp: 4, fn: 53, decomp_vars: 43}` in BOTH
arms, so the row is not in `moved.csv` and a flat sweep is not evidence that
nothing regressed. It is evidence that nothing regressed *that this metric
scores*.

## The third round, and the default

The first sweep below found the field names worth having and the metric flat,
because nine aggregates reach few of the variables decbench scores. The third
round lays out the aggregates the scored variables ARE: a `getaddrinfo` hints
record and its result list, a `pollfd`, an `fd_set`, a `struct sigaction`, a
`utsname`, a `rusage`. Most of those were wrong output before, not only
unnamed, because a fieldless or unsized record does not hold the frame object
together. With the opaque `sigaction` shell, the store to `sa_flags` lands in a
local the call never sees:

```
$ gcc -O1 -o t decompiler/crates/kuna-analysis/tests/fixtures/libctypes_layouts_x86_64.c
$ kuna decompile t install --option libctypes opaque     $ kuna decompile t install
int install(int a0,unsigned long a1)                      int install(int a0,void *a1)
{                                                         {
  char act [136]; // rsi | stack - 0xb8                     sigaction act; // rsi | stack - 0xb8
  undefined4 v2; // stack - 0x30
                                                            act.sa_flags = 0x10000000;
  v2 = 0x10000000;                                          act.sa_handler = a1;
  *(unsigned long *)act = a1;                               sigemptyset(&act.sa_mask);
  sigemptyset((sigset_t *)&act[8]);                         return sigaction(a0,&act,NULL);
  return sigaction(a0,(sigaction *)act,NULL);             }
}
```

`readable` in the same fixture returns a local `poll` never fills under
`opaque`, and `revents` under `glibc`; `uname`'s caller passes `strlen` a buffer
`uname` did not fill. The stage file pins all four (passes 15 and 16).

Over the decbench corpus (87,514 functions at `-O0`, `-O2`, `-O2 -fno-inline`;
5,947 bodies change), `glibc` against the previous default:

| | `opaque` | `glibc` |
|---|---:|---:|
| `type_match` perfect | 12,729 | 12,877 (+150 / −2) |
| better / worse | | 826 / 31 |
| debug-info variables right | | +1,099 / −44 |
| casts | 469,295 | 458,652 |
| `field_0x` through a libc-named type | 3,439 | 603 |
| casts on the lines calling `__ctype_b_loc` & co. | 2,288 | 5 |

Of the 603 left, 543 are in aggregates this file does not lay out (`obstack`
212, `utmp` 116, `termios` 75, `spwd` 60, `sockaddr` 35, `re_pattern_buffer`
30, and 15 in `mbstate_t`, `lconv` and `statfs`). The other 60 are the holes the
first rule leaves on purpose, moved by a whole-struct copy: `stat`'s
`__glibc_reserved` words (48, bash `mailstat` copying a `stat` a word at a time)
and `__pad0` (9), and the padding before `tm_gmtoff` (3).

Twenty round-trip programs, each built with gcc and clang at `-O0` and `-O2`,
decompiled, their printed functions recompiled against the real headers and
run: 70 of 80 builds give the original's output under `glibc`, 31 under
`opaque`, and each of the ten `glibc` failures fails under `opaque` too (the two
-O2 splits below, the two-element `pollfd` array, undeclared `dat_` globals).

What still goes wrong, all of it outside the tables:

- **A slot the compiler reuses keeps what it had before the layouts.** One
  stack slot holding the libc record at one time and something else at another
  used to become one variable typed after the record: coreutils `dd` read its
  `stat` through `sigaction` members, `tail` a `double` as a `pollfd`, `kmod`
  and `e2fsck` a `stat` as `utsname`. `kuna_libcslot` now releases a record
  whose slot is shared (chapter 06), and the slot takes what it had under
  `opaque`: a fieldless shell, an untyped address, or the record the image's
  DWARF defined. What is left is upstream of the frame: a vector copy into a
  laid-out record is split into its member words before the slot is laid out,
  so where the compiler reuses the record's bytes the words stay separate
  locals (`dd` declares `void *v103` where `opaque` declared `void *v103[3]`,
  `sort` `unsigned long cond` where it declared `cond[11]`). The same merge
  carries the `unsigned short **` that `__ctype_b_loc()` returns into a spilled
  `char *` in `tar`'s `from_header` and `decode_header` (+142 casts over twelve
  functions, against −2,932 in the 977 functions that call a ctype accessor).
- **`calleevote` carries a caller's merged slot into a callee.** Laid-out
  records are commitments the vote accepts, so a callee now takes the libc
  pointer every caller passes: 171 debug-info parameters right, 22 wrong, the
  wrong ones fed by the merge above (coreutils `copy_attr`'s path parameters
  become `stat *`). A callee whose own decompile types the parameter as a
  struct of the program's keeps that struct when a caller's body spells it,
  since that caller printed its argument cast to it and, not decompiled again,
  would keep the cast against the new prototype: sulogin's `sushell` and
  sftp-server's `stat_to_attrib` keep `struct_N *`, as without the layouts.
- **A slot the record shares with an object only the program describes.**
  Stripped of debug info, `tar`'s `set_stat` builds the `timespec` pair for
  gnulib's `fdutimensat` in the slot `fstat` fills, and `dump_file0` builds
  the key it hands `hash_lookup` there. Neither callee's parameter is typed, so
  no call claims the slot, and the stores printed as `buf.st_dev = ...;
  buf.st_ino = ...`. A pair handed to `write`'s `void *` or to a helper whose
  decompile states a struct of its own printed the same way, and dpkg's
  `tarobject` stored the `timeval` pair it hands `utimes` into `buf_3.st_dev`,
  since nothing else in dpkg names `timeval`. coreutils `mkdir` and
  `install` (gnulib's `make_dir_parents`) passed the `int open_result[2]`
  that `savewd_chdir` fills as `(unsigned int)buf.st_dev`. A record now keeps
  a slot it shares only on evidence that ties it to a call that takes it by
  name (chapter 06): every other call that takes an address in the slot, and
  every escape of one, lies on a path through such a call, and each of the
  function's reads and writes of the slot comes from one or reaches one. A
  call that only fills the record (`fstat`, `getrlimit`, `sigaction`'s
  `oact`) overwrites what it reaches, so only a call that reads the record
  (`mktime`, `sigaction`'s `act`, `utimes`'s pair) ties a write, and a read
  is never tied around a loop it is in. A callee's stated `int *` is another
  object, and a libc call that takes the pair directly claims it
  (`RECORD_PAIR_PARAMS`), whether or not the image names its record. Anything
  less gives the slot back, and it prints at byte offsets as under `opaque`.
  A record a call fills and the function reads, updates or builds for a call
  that reads it keeps its members (dpkg's `tarobject`, dash's `init`,
  sysvinit's `parsetm`). The cost is members where the evidence does not
  reach: a slot holding both the record and another object is given back
  whole (`make_dir_parents` reads `st_mode` at its offset), `mktime_z` reads
  its `tm` back after handing it to `save_abbr`, bash's `ulimit_builtin`
  hands its `rlimit` words to `get_limit` off the `getrlimit` path,
  `time_command` zeroes the `rusage` and `timeval` it filled on its POSIX
  path before handing them to `difftimeval`, and a member the program writes
  itself where no call reads the record is another object's for all the
  rule can tell (readline clears `sa_flags` in the `oact` it hands
  `sigaction`, setfacl's `restore` stores the owner into `st_uid`, and a
  `memset` of a `struct stat` before `lstat` fills it).
- **A byte test of `_flags` voted against `FILE *`.** `join`'s `get_line` and
  `getseq` inline `ferror_unlocked`, a one-byte read inside the `int` at offset
  0, and `protoorder` took a read inside a member as evidence against the
  record, so the stream stayed `unsigned char *`. Stripped of debug info,
  `get_line` then passed it to `readlinebuffer_delim`, which the export
  declares with `FILE *`, and no longer compiled. A read of the low bytes of an
  integer member of a laid-out record is now a test of that member
  (`kuna_libcfit::tests_a_member`), and the vote holds as it did under
  `opaque`.
- **The new votes took a redo `commonio_update` needed.** The `FILE *`,
  `passwd *` and `stat *` votes the layouts made possible were charged to
  `calleevote`'s redo budget, and stripped of debug info `gpasswd` had 6 lines
  left for the 101 of `commonio_update`: it kept `unsigned long` where its
  callers pass `char **`, and `gr_update` and `sgr_update` no longer compiled
  (`-Wint-conversion`). Such a statement now has a budget of its own (chapter
  04), so it never takes a redo from one the binary gets without the layouts.
- **gcc -O2 vector zeroing still splits a record.** `struct msghdr m = {0}` and
  a memset `addrinfo` hints record stored with 16-byte moves split at offset
  0x10, and the `addrinfo` case prints a `._4_12_` piece on a `char[16]`.

## Type recovery — the first sweep, and why the default did not move then

This sweep was re-run on the build with the reserved rows dropped and the
live-layout probe in. Every figure is identical — perfect 959 → 959, aggregate
3037.05 → 3037.60, the same 9 improved / 3 worse and the same 12 moved rows.

`scripts.decbench.typesweep`, decbench main's `TypeMatchMetric`,
`DECBENCH_NO_CACHE=1`, `KUNA_BIN` pinned to this branch's release build. Base arm
is the shipped default (`opaque`), test arm `--option libctypes glibc`.
8 projects × `O0` / `O2` / `O2 -fno-inline` = **444 slices, 10,748 scored
functions**.

| | base (`opaque`) | test (`glibc`) |
|---|---:|---:|
| `type_match` PERFECT | 959 | 959 (+0) |
| aggregate `type_match` | 3037.05 | 3037.60 (+0.55) |
| moved ONTO perfect | | 0 |
| moved OFF perfect | | 0 |
| improved (not perfect) | | 9 |
| worsened (not perfect) | | 3 |

Controls: the base arm agrees with the tree's published `type_match` on 9,505 of
10,748 (88.44% — the tree was scored before this campaign's merges); 10,590
functions hand the metric byte-identical `variables[]` in both arms and **0** of
them score differently.

**The metric is flat, and that is the expected shape.** decbench scores
`variables[]` — arguments and stack symbols. A field NAME changes neither. What
it changes is the body, and the type of a value loaded out of a field, and the
register locals that carry those are never exported. `+0.55` over 10,748
functions is noise.

### All twelve moved rows

| direction | slice | function | base → test |
|---|---|---|---|
| better | coreutils::O0::chroot | main | .731 → .769 |
| better | coreutils::O0::od | skip | .500 → .625 |
| better | coreutils::O2::od | skip | .000 → .125 |
| better | coreutils::O2-noinline::od | skip | .000 → .125 |
| better | coreutils::O2::cp | copy_internal | .090 → .130 |
| better | coreutils::O2::ginstall | copy_internal | .090 → .130 |
| better | coreutils::O2::mv | copy_internal | .090 → .130 |
| better | coreutils::O2::ginstall | install_file_in_file | .160 → .200 |
| better | gzip::O0::gzip | streamsavedir | .571 → .643 |
| **worse** | coreutils::O2-noinline::cp | copy_internal | .180 → .148 |
| **worse** | coreutils::O2-noinline::ginstall | copy_internal | .180 → .148 |
| **worse** | coreutils::O2-noinline::mv | copy_internal | .180 → .148 |

### The three worse rows are one function

`cp`, `ginstall` and `mv` are the same source. In `copy_internal` at
`-O2 -fno-inline`, three parameters the ground truth spells `char *` come out
`stat *`:

```
- unsigned long sub_9470(char *a0,char *a1,int a2,char *a3,...)
+ unsigned long sub_9470(stat *a0,stat *a1,int a2,stat *a3,...)

-   if (*a0 != '/') {
+   if ((char)a0->st_dev != '/') {
```

A pointer to a struct outranks a pointer to char in the seed fold
(`SUB_PTR_STRUCT` 4 < `SUB_PTR` 6) in **both** arms; what the published fields
change is how far that `stat *` vote travels before the fold sees it. The
fieldless shell stopped it short of these parameters and the completed one does
not.

**So the default stayed `opaque` then.** The metric gave no reason to move it, and
this is a small wrong answer the fieldless shell did not produce — which is
exactly the judgement call the option model exists for. A later flip wants that
propagation reach bounded, or this shape understood, and a sweep that is positive
rather than flat.

It also wants the two things this sweep cannot see. The six mis-named index sites
and the `useradd` by-value loss above are both invisible to `type_match` — the
first because the metric does not read the body, the second because it scores the
same `tp`/`fp`/`fn` either way. A flat sweep is evidence that nothing regressed
*that this metric scores*, and a default flip would be a decision about the C
text as much as about the number.

## What it does to a `decompile-project` export

`opaque`'s shells are deliberately INCOMPLETE, so the exported `.h` declares
`typedef struct FILE FILE; /* opaque */` and the exported `.c` then reads fields
out of a type its own header says has none. `glibc` closes that: the header emits
the real bodies, dependency-ordered, and they parse.

```
$ kuna decompile-project <fixture> -o D --option libctypes glibc
$ sed -n '41,55p' D/libctypes_glibc_x86_64.h
typedef struct FILE FILE;
typedef struct timespec timespec;
typedef struct stat stat;

struct FILE {
    int _flags;
    undefined1 _pad4[4];
    char *_IO_read_ptr;
    char *_IO_read_end;
    ...
struct stat {
    ...
    timespec st_atim;
```

`cc -std=c99 -fsyntax-only` over the generated header: **0 errors in all three
arms**. Over the generated `.c` (which has never compiled, in any arm) on the
same fixture: `off` 17 errors, `opaque` 21, `glibc` **18** — the three that
`opaque` adds are the incomplete-type reads, and filling the layout in takes them
back out.

## Speed

Third round, instructions executed (cachegrind, `decompile-all --jobs 1`) on the
campaign's eight speed binaries, `opaque` default against the `glibc` default:
982.81 G → 982.71 G, **−0.01%**, each binary between −0.26% (O0 `sshd`) and
+0.11% (O2-noinline `sshd`). The ARM `betaflight` image prints byte-identical C,
as the target gate requires.

The first round's wall-clock pairs:

Interleaved `opaque`/`glibc` pairs, minimum and median of 15 each, alternating
which arm runs first. The box was shared with another corpus sweep throughout,
which is why the minimum is the number to read.

| case | min `opaque` | min `glibc` | min Δ | median Δ |
|---|---:|---:|---:|---:|
| `fmt decompile-all` (152 fn) | 4070.4 ms | 4086.0 ms | +0.38% | +5.02% |
| `ls decompile-all` (404 fn) | 13498.2 ms | 13417.1 ms | −0.60% | −0.37% |
| `fmt functions` (load only) | 145.8 ms | 145.8 ms | −0.04% | −5.15% |

Flat. The work added is nine struct completions at load, once per program.
These numbers were taken before the reserved rows were dropped; that change
removes four field mints per program and can only subtract work, so they stand
as an upper bound. An independent min-of-N on a different box run reproduced
the same shape: `fmt` +1.17% when the measurement is load-dominated, `du`
whole-binary −1.36% at n=11.
