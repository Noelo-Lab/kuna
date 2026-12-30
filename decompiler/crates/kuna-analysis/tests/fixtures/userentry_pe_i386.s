# userentry_pe_i386.exe: a console program whose symbol table names `_main`
# and `_WinMain@16`, for `entrymainproto`. `_main` is `__cdecl`, so `_start` drops
# its three arguments, and `_WinMain@16` drops its own four.
#
#   i686-w64-mingw32-gcc -c -o u.o userentry_pe_i386.s
#   i686-w64-mingw32-ld --subsystem console -e _start --no-insert-timestamp \
#     -o userentry_pe_i386.exe u.o

    .text
    .macro function name
    .globl \name
    .def \name; .scl 2; .type 32; .endef
    .endm
    function _start
    function _main
    function _WinMain@16
    function _leave
_start:
    pushl _envp
    pushl _argv
    pushl _argc
    call _main
    addl $12, %esp
    pushl %eax
    call _leave
    addl $4, %esp
    pushl $10
    pushl _argv
    pushl $0
    pushl _argv
    call _WinMain@16
    pushl %eax
    call _leave
    addl $4, %esp
    ret
    .balign 16
_main:
    cmpl $2, 4(%esp)
    jl 1f
    movl 8(%esp), %eax
    movl 4(%eax), %eax
    movsbl (%eax), %eax
    ret
1:  movl $1, %eax
    ret
    .balign 16
_WinMain@16:
    movl 12(%esp), %eax
    movsbl (%eax), %eax
    addl 16(%esp), %eax
    ret $16
    .balign 16
_leave:
    movl 4(%esp), %eax
    movl %eax, _status
    ret

    .data
_argc:   .long 1
_argv:   .long _argv
_envp:   .long _argv
_status: .long 0
