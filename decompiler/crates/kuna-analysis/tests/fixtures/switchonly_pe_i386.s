# Functions that only the cases of a switch call. Each moves a value to %ebx before it makes its frame, and
# the last byte of that instruction is the byte of a `ret`. Behind them a jump through a table of functions,
# which reads the same as the switch.
#   clang --target=i386-pc-windows-msvc -c -o switchonly_pe_i386.obj switchonly_pe_i386.s
#   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no /fixed /base:0x400000 /timestamp:0 \
#     /out:switchonly_pe_i386.exe switchonly_pe_i386.obj
.text
.macro function name
.p2align 4, 0xcc
.globl \name
\name:
.endm

function _start
    pushl 4(%esp)
    call dispatches
    addl $4, %esp
    ret

# switch (a) with two cases.
function dispatches
    movl 4(%esp), %eax
    cmpl $1, %eax
    ja 9f
    jmpl *cases(,%eax,4)
case0:
    addl $5, %eax
    call moves
    jmp 9f
case1:
    addl $6, %eax
    call adds
9:  ret

# mov ebx, eax is 89 c3.
function moves
    pushl %ebx
    movl %eax, %ebx
    subl $32, %esp
    movl %ebx, (%esp)
    movl $7, 4(%esp)
    call sums
    addl %ebx, %eax
    addl $32, %esp
    popl %ebx
    ret

# add ebx, eax is 01 c3.
function adds
    pushl %ebx
    movl $1, %ebx
    addl %eax, %ebx
    subl $32, %esp
    movl %ebx, (%esp)
    movl $9, 4(%esp)
    call sums
    addl %ebx, %eax
    addl $32, %esp
    popl %ebx
    ret

function sums
    movl 4(%esp), %eax
    addl 8(%esp), %eax
    ret

# return picked[a](b), where nothing else names the three functions.
function picks
    pushl %ebp
    movl %esp, %ebp
    movl 8(%ebp), %eax
    popl %ebp
    cmpl $2, %eax
    ja 9f
    jmpl *picked(,%eax,4)
9:  xorl %eax, %eax
    ret

.macro adder name by
function \name
    pushl %ebp
    movl %esp, %ebp
    movl 12(%ebp), %eax
    addl $\by, %eax
    popl %ebp
    ret
.endm
adder one 1
adder two 2
adder three 3

.section .rdata,"dr"
.p2align 2
cases: .long case0, case1
.long 0
picked: .long one, two, three
.long 0
