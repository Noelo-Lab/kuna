# A small 32-bit program in the shape Delphi 2009 and later compile and link: a `TObject`
# class table, an `.itext` section, and functions in Delphi's `register` convention, which
# passes the first three parameters that fit one in EAX, EDX and ECX and the others on the
# stack. Written by hand; the names in the comments are the functions' Delphi headers.
#
#   printf 'LIBRARY kernel32.dll\nEXPORTS\nCloseHandle@4\n' > k.def
#   llvm-dlltool -m i386 -k -d k.def -l k.lib
#   clang -target i686-pc-windows-msvc -c delphi_register_pe_i386.s -o d.obj
#   lld-link /entry:start /subsystem:console /nodefaultlib /brepro /machine:x86 \
#     /safeseh:no /fixed /out:delphi_register_pe_i386.exe d.obj k.lib

        .intel_syntax noprefix

        .macro function name
        .p2align 4, 0xcc
\name:
        .endm

        .text
        function object_method
        ret

        function scale_sum              # function(A, B, C: Integer): Integer
        imul eax, edx
        sub eax, ecx
        ret

        function widen                  # function(A, B: Integer): Int64
        imul edx
        ret

        function weigh                  # function(P: PInteger; Factor: Double): Double
        push ebp
        mov ebp, esp
        fild dword ptr [eax]
        fmul qword ptr [ebp + 8]
        pop ebp
        ret 8

        function on_event               # function(A, B: Integer): Integer; stdcall
        push ebp
        mov ebp, esp
        mov eax, [ebp + 8]
        shl eax, 4
        or eax, [ebp + 12]
        pop ebp
        ret 8

        function use_integers           # function(A, B: Integer): Integer
        push ebx
        push esi
        mov esi, edx
        mov ebx, eax
        mov ecx, 7
        mov edx, esi
        mov eax, ebx
        call scale_sum
        mov edx, esi
        call widen
        mov [counter], eax
        mov [counter + 4], edx
        pop esi
        pop ebx
        ret

        function use_double             # function: Double
        mov eax, offset counter
        push 0x40080000                 # 3.0
        push 0
        call weigh
        fadd st(0), st(0)
        ret

        function use_stdcall            # function(A, B: Integer): Integer
        push edx
        push eax
        call on_event
        push eax                        # the import's argument
        mov eax, 5                      # not an argument
        call _CloseHandle@4
        ret

        .section .itext, "xr"
        .globl _start
_start: mov edx, 6
        mov eax, 9
        call use_integers
        call use_double
        fstp qword ptr [counter]
        mov edx, 6
        mov eax, 9
        call use_stdcall
        ret

        .p2align 2
object_header:
        .long object_table, 0, 0, 0, 0, 0, 0, 0, object_name, 4, 0
        .rept 11
        .long object_method
        .endr
object_table:
object_name:
        .byte 7
        .ascii "TObject"

        .data
        .p2align 3
counter:
        .quad 0
