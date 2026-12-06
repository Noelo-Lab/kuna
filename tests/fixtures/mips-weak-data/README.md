# MIPS weak data pointer slots

`slots.c` is original source. The PIC loads and stores go through GOT entries.
A read-only pointer with a three-byte addend references another undefined weak
symbol without a GOT entry for that symbol. The explicit object directive and
the address-only declaration produce ELF OBJECT and NOTYPE respectively.
The controls include a defined word, a strong import, a weak call and a real
global whose name collides with a proposed slot label.

From this directory, set `CC` to Clang and `TMPDIR` to a writable scratch
directory, then run `./build.sh`. The script records the arguments for all six
objects. Clang 21.1.8 produces O32 REL and N32/N64 RELA in both byte orders.
SHA-256 digests for this build follow.

```text
412bbe8c60571a1eb06f48fde89635033621caeb01a9b4ee76d46711bae8e932  clang-21
ca7bf99742ab2c379b2ae10aee800a0bb45677097fd6df49e006bf1b52d7ae66  slots.c
0a7830ced3fd88426689a190c09b4e6473a0904573caab929f80cd70ffb6aaa3  slots-64-be.o
44f40afade447338ee76e385146797572386a6b0d690c97201086106111b4dcb  slots-64-le.o
15e6604faca6a0947dc93bc12a6bb14d761a832675c0aec3d1b314d6e5f8fe04  slots-n32-be.o
12a8f5217c68b7d383ca382c8bf495f618e8388486540a082c3ace366c32754a  slots-n32-le.o
b323d397cfd8ec7d85fcaf2e015e59a1d47703e46cccc748284c9172d0a80d70  slots-o32-be.o
976ee0ceeeacb0549c3a5bd2e99c3964a3eadc37ec8dfa38e101e0f00887b4bc  slots-o32-le.o
```
