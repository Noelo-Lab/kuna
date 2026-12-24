# entrycalls_pe_i386.exe: a console program that calls its own `_main` again, for
# `entrymainproto`, and calls functions through unnamed jump thunks, for
# `thunknames`. `_start` passes `_main` three arguments, the last pushed ahead of
# the call that fetches the one before it. `_main` and `_retry` start it over with
# none, `_retry` right after a call that left three of its own in the frame. `half`
# is `__stdcall` and `mix` `__fastcall`, as their decorated names say.
#
#   i686-w64-mingw32-gcc -c -o u.o entrycalls_pe_i386.s
#   i686-w64-mingw32-ld --subsystem console -e _start --no-insert-timestamp \
#     -o entrycalls_pe_i386.exe u.o

    .text
    .macro function name
    .globl "\name"
    .def "\name"; .scl 2; .type 32; .endef
    .endm
    function _start
    function _main
    function _retry
    function _say
    function _fetch
    function _thunks
    function "?half@@YGHHHH@Z"
    function "?mix@@YIHHHHH@Z"
_start:
    pushl _argv
    call _fetch
    pushl %eax
    pushl _argc
    call _main
    addl $12, %esp
    movl %eax, _status
    call _retry
    call _thunks
    ret
    .balign 16
_main:
    cmpl $2, 4(%esp)
    jl 1f
    xorl %eax, %eax
    ret
1:  pushl $7
    pushl $_status
    pushl $_again
    call _say
    addl $12, %esp
    call _main
    addl $1, %eax
    ret
    .balign 16
_retry:
    subl $12, %esp
    movl $9, 8(%esp)
    movl $_status, 4(%esp)
    movl $_again, (%esp)
    call _say
    call _main
    movl %eax, _status
    addl $12, %esp
    ret
    .balign 16
_fetch:
    movl _argv, %eax
    ret
    .balign 16
_say:
    movl 4(%esp), %eax
    movsbl (%eax), %eax
    addl 12(%esp), %eax
    movl 8(%esp), %ecx
    movl %eax, (%ecx)
    ret
    .balign 16
_thunks:
    pushl $3
    pushl $2
    pushl $1
    call Lhalf
    pushl $6
    pushl $5
    movl $4, %edx
    movl %eax, %ecx
    call Lmix
    movl %eax, _status
    ret
    .balign 16
Lhalf: jmp "?half@@YGHHHH@Z"
    .balign 16
Lmix: jmp "?mix@@YIHHHHH@Z"
    .balign 16
"?half@@YGHHHH@Z":
    movl 4(%esp), %eax
    subl 8(%esp), %eax
    imull 12(%esp), %eax
    ret $12
    .balign 16
"?mix@@YIHHHHH@Z":
    leal (%ecx,%edx,4), %eax
    subl 4(%esp), %eax
    imull 8(%esp), %eax
    ret $8

    .data
_argc:   .long 1
_argv:   .long _argv
_status: .long 0
_again:  .asciz "Try again"
