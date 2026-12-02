/* PowerPC64 ELFv1 code that only an export reaches. `caller` is exported and
   uncalled; it calls `.Lhidden`, which has no symbol, descriptor or unwind data,
   and returns its result. `pointer` is a local function: once the image is
   stripped, only its descriptor, whose address `table` holds, names it. */
.file "elfv1_export_roots.S"
.abiversion 1
.macro descriptor name
.section ".opd","aw"
.balign 8
.type \name,@function
\name:
.quad .Lentry\@,.TOC.@tocbase,0
.text
.balign 4
.Lentry\@:
.L\name:
.endm

.globl caller
descriptor caller
mflr 0
std 0,16(1)
stdu 1,-112(1)
bl .Lhidden
addi 1,1,112
ld 0,16(1)
mtlr 0
blr
.size caller,.-.Lcaller
.Lhidden:
addi 3,3,9
mulli 3,3,7
xori 3,3,5
blr

descriptor pointer
addi 3,3,3
mulli 3,3,11
blr
.size pointer,.-.Lpointer

.data
.balign 8
.globl table
table:
.quad pointer
