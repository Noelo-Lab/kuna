# The normal path of a 32-bit Delphi try/finally pushes the address of the code after the block, runs the
# cleanup and leaves it by jumping to that address; and pushed code addresses that are no such thing.
#   clang --target=i386-pc-windows-msvc -c -o pushedjump_pe_i386.obj pushedjump_pe_i386.s
#   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no /fixed /base:0x400000 /timestamp:0 \
#     /out:pushedjump_pe_i386.exe pushedjump_pe_i386.obj
.text
.macro function name
.p2align 4, 0xcc
.globl \name
\name:
.endm

# Enter a try block whose handler stub is \stub, and leave it on the normal path.
.macro try stub
    xorl %eax, %eax
    pushl %ebp
    pushl $\stub
    pushl %fs:(%eax)
    movl %esp, %fs:(%eax)
.endm
.macro leave_try
    xorl %eax, %eax
    popl %edx
    popl %ecx
    popl %ecx
    movl %edx, %fs:(%eax)
.endm

function _start
    movl $3, %eax
    call jumps
    call returns
    call leaves_early
    call nested
    call unread_cleanup
    call unread_return
    call registers
    movl cell, %ecx
    pushl $1
    call transfers
    call switched
    jmp starts_more

# The runtime's handler, which calls the cleanup itself: `jmp cleanup` after each stub's jump is its way in.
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

# Newer compilers: pop eax; jmp eax.
function jumps
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    call work
    movl %eax, %ebx
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    popl %eax
    jmpl *%eax
2:  jmp handle_finally
    jmp 1b
3:  leal 7(%ebx), %eax
    popl %ebx
    popl %ebp
    ret

# Older compilers: ret.
function returns
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    call work
    movl %eax, %ebx
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  leal 9(%ebx), %eax
    popl %ebx
    popl %ebp
    ret

# An exit from inside the block pushes another address before the same cleanup.
function leaves_early
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    call work
    movl %eax, %ebx
    testl %eax, %eax
    jne 5f
    leave_try
    pushl $4f
    jmp 1f
5:  leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    popl %eax
    jmpl *%eax
2:  jmp handle_finally
    jmp 1b
3:  leal 11(%ebx), %eax
    popl %ebx
    popl %ebp
    ret
4:  movl $13, %eax
    popl %ebx
    popl %ebp
    ret

# One block inside another: the inner continuation leaves the inner block and pushes the outer one's.
function nested
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 5f
    try 2f
    call work
    movl %eax, %ebx
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    popl %eax
    jmpl *%eax
2:  jmp handle_finally
    jmp 1b
3:  leave_try
    pushl $6f
4:  movl $other, %eax
    call release
    popl %eax
    jmpl *%eax
5:  jmp handle_finally
    jmp 4b
6:  leal 17(%ebx), %eax
    popl %ebx
    popl %ebp
    ret

# The cleanup calls through a pointer, and nothing says what that call pops: the jump is left alone.
function unread_cleanup
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    call work
    movl %eax, %ebx
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call *table
    popl %eax
    jmpl *%eax
2:  jmp handle_finally
    jmp 1b
3:  leal 19(%ebx), %eax
    popl %ebx
    popl %ebp
    ret

# The same with ret, which must not be read as this function's end.
function unread_return
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    call work
    movl %eax, %ebx
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call *table
    ret
2:  jmp handle_finally
    jmp 1b
3:  leal 23(%ebx), %eax
    popl %ebx
    popl %ebp
    ret

# void keep(int (*f)(int)) { table = f; }, a callee that pops its argument.
function keep
    movl 4(%esp), %eax
    movl %eax, table
    ret $4

# Passes the address of a function no call names.
function registers
    pushl $callback
    call keep
    ret

.p2align 4, 0xcc
callback:
    pushl %ebp
    movl %esp, %ebp
    movl 8(%ebp), %eax
    addl $21, %eax
    popl %ebp
    ret

# A jump to another function, written as push and ret.
function transfers
    pushl $work
    ret

# A block in a switch case, left by ret: no path but the switch's leads to it.
function switched
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    cmpl $3, %eax
    ja 9f
    jmpl *cases(,%eax,4)
case0:
    movl $100, %eax
    jmp 9f
case1:
    try 2f
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  movl $101, %eax
    jmp 9f
case2:
    movl $102, %eax
    jmp 9f
case3:
    movl $103, %eax
9:  popl %ebx
    popl %ebp
    ret

# _start goes on here, so that the functions above keep their addresses.
function starts_more
    call entered
    call entered_cleanup
    call far_block
    ret

# The cleanup is called as a function too, and there its ret is a normal return.
function entered
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    leave_try
    pushl $3f
entered_cleanup:
    movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp entered_cleanup
3:  movl $29, %eax
    popl %ebx
    popl %ebp
    ret

# More instructions than the walk reads stand before the block, so it never sees the ret.
function far_block
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
.rept 8300
    nop
.endr
    try 2f
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  call passes_pushed
    call shares_pushes
    movl $31, %eax
    popl %ebx
    popl %ebp
    ret

# After a call through a pointer, which may pop anything, the depth its registers are restored from is a guess: it can
# be the slot of an argument it pushed. The callee takes two, by a ret past a block of its own.
function passes_pushed
    pushl %ebp
    movl %esp, %ebp
    subl $16, %esp
    pushl %ebx
    pushl %esi
    pushl %edi
    movl %eax, %esi
    movl table, %edi
    pushl $1
    call *(%edi)
    movl %eax, -8(%ebp)
    try 2f
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  movl -8(%ebp), %eax
    pushl %eax
    pushl $2
    movl %esi, %eax
    call takes_two
    movl $33, %eax
    popl %edi
    popl %esi
    popl %ebx
    movl %ebp, %esp
    popl %ebp
    ret

# int __stdcall takes_two(int a, int b) { try { cell += a; } finally { release(&cell); } return b; }
function takes_two
    pushl %ebp
    movl %esp, %ebp
    pushl %ebx
    try 2f
    movl 8(%ebp), %eax
    addl %eax, cell
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  movl 12(%ebp), %eax
    popl %ebx
    popl %ebp
    ret $8

# pops_two gets 0x46 and 0x44, as pops_one takes only 0x45.
function shares_pushes
    pushl %ebp
    movl %esp, %ebp
    pushl $0x44
    pushl $0x45
    call pops_one
    pushl $0x46
    call pops_two
    try 2f
    leave_try
    pushl $3f
1:  movl $cell, %eax
    call release
    ret
2:  jmp handle_finally
    jmp 1b
3:  movl $35, %eax
    popl %ebp
    ret

# void __stdcall pops_one(int a) { release(&a); } and pops_two(int a, int b) { release(&a); release(&b); }, by a pointer:
# only the ret says what they take.
function pops_one
    pushl %ebp
    movl %esp, %ebp
    leal 8(%ebp), %eax
    call *table
    popl %ebp
    ret $4
function pops_two
    pushl %ebp
    movl %esp, %ebp
    leal 8(%ebp), %eax
    call *table
    leal 12(%ebp), %eax
    call *table
    popl %ebp
    ret $8

.data
.globl cell
cell: .long 5
other: .long 6
table: .long release
cases: .long case0, case1, case2, case3
