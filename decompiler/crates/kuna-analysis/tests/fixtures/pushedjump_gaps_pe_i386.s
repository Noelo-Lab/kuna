# Delphi try/finally blocks in functions nothing calls, which only the search of the gaps between known functions
# finds, and pushed addresses whose jump goes somewhere else.
#   clang --target=i386-pc-windows-msvc -c -o pushedjump_gaps_pe_i386.obj pushedjump_gaps_pe_i386.s
#   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no /fixed /base:0x400000 /timestamp:0 \
#     /out:pushedjump_gaps_pe_i386.exe pushedjump_gaps_pe_i386.obj
.text
.macro function name
.p2align 4, 0xcc
.globl \name
\name:
.endm

# A try block around `work`, whose cleanup calls `release` and leaves by ret, and the end of its function.
.macro block add, then=work, pad=0
    pushl %ebx
    xorl %eax, %eax
    pushl %ebp
    pushl $2f
    pushl %fs:(%eax)
    movl %esp, %fs:(%eax)
    call work
    movl %eax, %ebx
    xorl %eax, %eax
    popl %edx
    popl %ecx
    popl %ecx
    movl %edx, %fs:(%eax)
    pushl $3f
1:  movl $cell, %eax
    call release
    .fill \pad, 1, 0x90
    ret
2:  jmp handle_finally
    jmp 1b
3:  xchgl %eax, %ebx
    addl $\add, %eax
    call \then
    popl %ebx
    popl %ebp
    ret
.endm

function _start
    call known_1
    call known_2
    call known_3
    call known_4
    call rewritten
    call hand_call
    .irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16
    call small_\n
    .endr
    ret

function handle_finally
    movl $1, %eax
    ret

# void release(int *p) { *p = 0; }, its argument in EAX.
function release
    movl $0, (%eax)
    ret

# int work(int a) { return a + cell; }, its argument in EAX.
function work
    addl cell, %eax
    ret

# Four functions with a block, whose code after it opens alike.
.irp n, 1,2,3,4
function known_\n
    movl cell, %eax
    pushl %ebp
    movl %esp, %ebp
    block 0x10\n
.endr

# More functions, so there are enough for the search to compare with.
.irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16
function small_\n
    movl cell, %eax
    addl $\n, %eax
    ret
.endr

# Nothing calls this one, and no known function opens like it.
function rare
    cmpl $0, cell
    bswapl %eax
    pushl %ebp
    movl %esp, %ebp
    block 0x201

# Nothing calls this one either, but it opens like the four, and the code after its block is aligned like a function.
function uncalled
    movl cell, %eax
    pushl %ebp
    movl %esp, %ebp
    block 0x301, last, 3

# int last(int a) { return a + 9; }, its argument in EAX.
function last
    addl $9, %eax
    ret

# The pushed address is replaced through the frame register on one path: int rewritten(int a) returns 0x401 or 0x402.
function rewritten
    pushl %ebp
    movl %esp, %ebp
    pushl $2f
    cmpl $0, 8(%ebp)
    je 1f
    movl $3f, -4(%ebp)
1:  popl %eax
    jmpl *%eax
2:  movl $0x401, %eax
    popl %ebp
    ret
3:  movl $0x402, %eax
    popl %ebp
    ret

# A call of `reached` by hand: only the jump goes there, and its ret comes back to the pushed address.
function hand_call
    pushl $1f
    pushl $1
    call takes_one
    jmp reached
    .byte 0xcc, 0xcc, 0xcc
1:  pushl %ebx
    call work
    movl $0x501, cell
    popl %ebx
    movl $0x502, %eax
    ret

# void __stdcall takes_one(int a) { cell = a; }
function takes_one
    movl 4(%esp), %eax
    movl %eax, cell
    ret $4

function reached
    addl $3, cell
    call calls_after
    ret

# Nothing calls this one, which opens like the four and has two blocks. The cleanup of the second is aligned like a
# function and opens like the small ones.
function uncalled_pair
    movl cell, %eax
    pushl %ebp
    movl %esp, %ebp
    xorl %eax, %eax
    pushl %ebp
    pushl $2f
    pushl %fs:(%eax)
    movl %esp, %fs:(%eax)
    call work
    xorl %eax, %eax
    popl %edx
    popl %ecx
    popl %ecx
    movl %edx, %fs:(%eax)
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  xorl %eax, %eax
    pushl %ebp
    pushl $5f
    pushl %fs:(%eax)
    movl %esp, %fs:(%eax)
    call work
    xorl %eax, %eax
    popl %edx
    popl %ecx
    popl %ecx
    movl %edx, %fs:(%eax)
    .fill 2, 1, 0x90
    pushl $6f
4:  movl cell, %eax
    addl $7, %eax
    call last
    ret
5:  jmp handle_finally
    jmp 4b
6:  movl $0x601, %eax
    popl %ebp
    ret

# Only the code after its block calls the four functions of one opening.
function calls_after
    pushl %ebp
    movl %esp, %ebp
    xorl %eax, %eax
    pushl %ebp
    pushl $2f
    pushl %fs:(%eax)
    movl %esp, %fs:(%eax)
    call work
    xorl %eax, %eax
    popl %edx
    popl %ecx
    popl %ecx
    movl %edx, %fs:(%eax)
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  call after_1
    call after_2
    call after_3
    call after_4
    popl %ebp
    ret

.irp n, 1,2,3,4
function after_\n
    pushl $1
    pushl $2
    movl cell, %ecx
    leal \n(%ecx), %eax
    popl %ecx
    popl %ecx
    ret
.endr

# Nothing calls this one, and no known function opens like it, but its middle is aligned and opens like those four.
function middle
    bswapl %ecx
    cmpl $0, cell
    je 1f
    notl %ecx
    jmp 1f
.p2align 4, 0xcc
1:  pushl $1
    pushl $2
    movl cell, %ecx
    leal 7(%ecx), %eax
    popl %ecx
    popl %ecx
    ret

.data
cell:
    .long 5
