# kuna fixture: calls of imports that nothing declares, in a 32-bit PE. What each takes off
# the stack shows only in the balance of its caller's stack. In `one`, `two`, `stored` and
# `mixed` it proves every pop; in the others it does not, and they keep the solver's guesses.
#
# Build (Homebrew clang 22 and lld-link):
#   printf 'LIBRARY pops.dll\nEXPORTS\nTakesTwo@8\nLeavesTwo\nQuiet\nFail@4\nTakesNone\nBuilds\n' > pops.def
#   llvm-dlltool -m i386 -k -d pops.def -l pops.lib
#   clang --target=i686-pc-windows-msvc -c callerbalance_pe_i386.s -o b.obj
#   lld-link /entry:start /subsystem:console /safeseh:no /nodefaultlib /Brepro \
#     /out:callerbalance_pe_i386.exe b.obj pops.lib
        .intel_syntax noprefix
        .text
        .p2align 4,0xcc
one:    push ebx                 # 0x401000: a thunk call that pops its 8 argument bytes
        sub esp, 16
        mov ebx, [esp+24]
        mov dword ptr [esp], ebx
        mov dword ptr [esp+4], 0
        mov eax, esp
        push eax
        push 7
        call thunk
        mov ecx, [esp]
        add eax, ecx
        mov ecx, [esp+4]
        add eax, ecx
        add esp, 16
        pop ebx
        ret
        .p2align 4,0xcc
two:    push ebx                 # 0x401030: the same callee twice, once on one path only
        sub esp, 16
        mov ebx, [esp+24]
        mov dword ptr [esp], ebx
        test ebx, ebx
        je 1f
        lea eax, [esp+4]
        push eax
        push 1
        call thunk
1:      mov eax, esp
        push eax
        push 7
        call thunk
        add eax, [esp]
        add esp, 16
        pop ebx
        ret
        .p2align 4,0xcc
stored: sub esp, 44              # 0x401060: a GCC frame, which stores the arguments, and a callee that pops nothing
        lea eax, [esp+28]
        mov dword ptr [esp+4], eax
        mov dword ptr [esp], 7
        mov dword ptr [esp+28], 0
        call dword ptr [__imp__LeavesTwo]
        mov eax, [esp+28]
        add esp, 44
        ret
        .p2align 4,0xcc
framed: push ebp                 # 0x401090: the frame pointer hides what the call popped, so nothing is proven
        mov ebp, esp
        sub esp, 16
        mov eax, esp
        push eax
        push 7
        call thunk
        mov eax, [esp]
        mov esp, ebp
        pop ebp
        ret
        .p2align 4,0xcc
thunk:  jmp dword ptr [__imp__TakesTwo@8]
        .globl _start
_start: push 5
        call one
        call two
        add esp, 4
        call stored
        call framed
        call others
        ret

# Calls whose pops the balance must not settle: each function keeps the text it had.
        .p2align 4,0xcc
partial: push ebx                # 0x4010e0: a GCC frame; `make` pops only its hidden result pointer
        sub esp, 40
        mov eax, [esp+48]
        mov [esp+4], eax
        mov dword ptr [esp+8], 9
        lea eax, [esp+20]
        mov [esp], eax
        call make
        sub esp, 4
        lea eax, [esp+20]
        mov [esp+4], eax
        mov dword ptr [esp], 7
        call thunk
        sub esp, 8
        add eax, [esp+20]
        add eax, [esp+24]
        add esp, 40
        pop ebx
        ret
        .p2align 4,0xcc
make:   push ebx
        sub esp, 24
        mov ebx, [esp+32]
        mov eax, [esp+36]
        mov [ebx], eax
        mov eax, [esp+40]
        mov [ebx+4], eax
        mov eax, ebx
        add esp, 24
        pop ebx
        ret 4
        .p2align 4,0xcc
failing: push ebx                # `fail` never returns, so the paths past it do not reach the joins
        sub esp, 8
        mov ebx, [esp+16]
        mov [esp], ebx
        mov dword ptr [esp+4], 9
        test ebx, ebx
        jns 1f
        push 1
        call fail
1:      cmp ebx, 5
        jne 2f
        mov eax, esp
        push eax
        call quiet
        push dword ptr [esp+4]
        call fail
2:      mov eax, [esp]
        add eax, [esp+4]
        add esp, 8
        pop ebx
        ret
        .p2align 4,0xcc
jumps:  sub esp, 8               # the last `ret` jumps to what `quiet` returned
        mov eax, [esp+12]
        mov [esp], eax
        mov dword ptr [esp+4], 6
        lea eax, [esp]
        push eax
        call quiet
        add esp, 4
        mov ecx, [esp]
        mov edx, [esp+4]
        lea ecx, [ecx+edx*2]
        mov [table], ecx
        add esp, 8
        push eax
        ret
        .p2align 4,0xcc
quiet:  jmp dword ptr [__imp__Quiet]
        .p2align 4,0xcc
fail:   jmp dword ptr [__imp__Fail@4]
        .p2align 4,0xcc
others: push 5
        call partial
        call failing
        call jumps
        call before
        call after
        call pushed
        call mixed
        call joined
        add esp, 4
        ret
        .p2align 4,0xcc
before: push ebx                 # 0x401220: `die` never returns, so nobody removes the argument of `quiet`
        sub esp, 8
        mov ebx, [esp+16]
        mov [esp], ebx
        mov dword ptr [esp+4], 9
        test ebx, ebx
        js 1f
        cmp ebx, 77
        je 2f
        imul ebx, ebx, 3
        mov [esp], ebx
        jmp 2f
1:      mov eax, esp
        push eax
        call quiet
        mov ecx, [esp+4]
        mov [table], ecx
        call die
2:      mov eax, [esp]
        add eax, [esp+4]
        add esp, 8
        pop ebx
        ret
        .p2align 4,0xcc
after:  push ebx                 # the same with the blocks in the other order
        sub esp, 8
        mov ebx, [esp+16]
        mov [esp], ebx
        mov dword ptr [esp+4], 9
        test ebx, ebx
        jns 1f
        mov eax, esp
        push eax
        call quiet
        mov ecx, [esp+4]
        mov [table], ecx
        call die
        jmp 2f
1:      cmp ebx, 77
        je 2f
        imul ebx, ebx, 3
        mov [esp], ebx
2:      mov eax, [esp]
        add eax, [esp+4]
        add esp, 8
        pop ebx
        ret
        .p2align 4,0xcc
pushed: mov eax, [esp+4]         # `none` takes nothing, and the `ret` jumps to what was pushed
        push dword ptr [table+eax*4]
        call none
        mov ecx, [esp+8]
        mov [table], ecx
        ret
        .p2align 4,0xcc
die:    mov dword ptr [0], 1
        ret
        .p2align 4,0xcc
none:   jmp dword ptr [__imp__TakesNone]
        .p2align 4,0xcc
mixed:  push ebx                 # 0x401300: `product` and `sum` say they pop 16, and only the balance that `quiet` pops nothing
        mov ebx, [esp+8]
        push 0
        push 3600
        push 0
        push ebx
        call product
        push 0
        push 60
        push 0
        push eax
        call sum
        mov ecx, [esp+8]
        sub ecx, eax
        push ecx
        call quiet
        add esp, 4
        pop ebx
        ret
        .p2align 4,0xcc
product: mov eax, [esp+4]
        imul eax, [esp+12]
        ret 16
        .p2align 4,0xcc
sum:    mov eax, [esp+4]
        add eax, [esp+12]
        ret 16
        .p2align 4,0xcc
joined: push ebx                 # 0x401360: two arguments stored in both arms of an `if`, and a callee that pops only its result pointer
        sub esp, 40
        mov ebx, [esp+48]
        lea eax, [esp+20]
        test ebx, ebx
        je 1f
        mov [esp+4], ebx
        mov dword ptr [esp+8], 3
        jmp 2f
1:      mov dword ptr [esp+4], 7
        mov dword ptr [esp+8], 9
2:      mov [esp], eax
        call builds
        sub esp, 4
        mov eax, [esp+20]
        add eax, ebx
        add esp, 40
        pop ebx
        ret
        .p2align 4,0xcc
builds: jmp dword ptr [__imp__Builds]
        .data
table:  .long 0
