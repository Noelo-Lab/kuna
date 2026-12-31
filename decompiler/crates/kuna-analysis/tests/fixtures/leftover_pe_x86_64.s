# x86_64-w64-mingw32-gcc 13 -nostdlib -Wl,-e,start,--build-id=none leftover_pe_x86_64.s -o leftover_pe_x86_64.exe
  .intel_syntax noprefix
  .macro function name
  .globl \name
  .def \name; .scl 2; .type 32; .endef
\name:
  .endm

  .text

function set
  mov dword ptr [rcx], edx
  ret

function printf
  mov qword ptr [rip + sink], rcx
  xor eax, eax
  ret

function leftover_arg
  push rbx
  push rsi
  sub rsp, 40
  mov rbx, rcx
  mov edx, 1
  call set
  mov rsi, rdx
  cmp qword ptr [rbx + 8], 0
  je 1f
  mov rcx, rbx
  mov rdx, qword ptr [rbx + 8]
  call qword ptr [rbx + 16]
  mov rsi, rdx
1:
  mov rcx, rbx
  mov rdx, rsi
  call qword ptr [rbx + 24]
  xor eax, eax
  add rsp, 40
  pop rsi
  pop rbx
  ret

function rewritten_arg
  push rbx
  push rsi
  sub rsp, 40
  mov rbx, rcx
  mov edx, 1
  call set
  mov esi, 2
  cmp qword ptr [rbx + 8], 0
  je 1f
  mov rcx, rbx
  mov rdx, qword ptr [rbx + 8]
  call qword ptr [rbx + 16]
  mov rsi, rdx
1:
  mov rcx, rbx
  mov rdx, rsi
  call qword ptr [rbx + 24]
  xor eax, eax
  add rsp, 40
  pop rsi
  pop rbx
  ret

function parameter_arg
  push rbx
  push rsi
  sub rsp, 40
  mov rbx, rcx
  mov rsi, rdx
  mov edx, 1
  call set
  cmp qword ptr [rbx + 8], 0
  je 1f
  mov rcx, rbx
  mov rdx, qword ptr [rbx + 8]
  call qword ptr [rbx + 16]
  mov rsi, rdx
1:
  mov rcx, rbx
  mov rdx, rsi
  call qword ptr [rbx + 24]
  xor eax, eax
  add rsp, 40
  pop rsi
  pop rbx
  ret

function plain_text
  sub rsp, 40
  mov rax, rcx
  mov r8, rdx
  xor edx, edx
  div r8
  mov qword ptr [rip + sink], rax
  lea rcx, [rip + text]
  call printf
  xor eax, eax
  add rsp, 40
  ret

function writable_text
  push rbx
  push rsi
  sub rsp, 40
  mov rbx, rcx
  call qword ptr [rip + hook]
  mov rsi, rdx
  test rbx, rbx
  je 1f
  mov rax, rbx
  mov r8d, 10
  xor edx, edx
  div r8
  mov qword ptr [rip + sink], rax
  mov rsi, rdx
1:
  mov rdx, rsi
  lea rcx, [rip + message]
  call printf
  xor eax, eax
  add rsp, 40
  pop rsi
  pop rbx
  ret

function writable_value
  sub rsp, 40
  mov rdx, qword ptr [rcx + 8]
  lea rcx, [rip + message]
  call printf
  xor eax, eax
  add rsp, 40
  ret

function unset_return
  push rbx
  sub rsp, 32
  mov rbx, rax
  test rcx, rcx
  je 1f
  call qword ptr [rcx + 16]
  mov rbx, rax
1:
  mov rax, rbx
  add rsp, 32
  pop rbx
  ret

function zero_return
  push rbx
  sub rsp, 32
  xor ebx, ebx
  test rcx, rcx
  je 1f
  call qword ptr [rcx + 16]
  mov rbx, rax
1:
  mov rax, rbx
  add rsp, 32
  pop rbx
  ret

function start
  sub rsp, 40
  lea rcx, [rip + object]
  call leftover_arg
  lea rcx, [rip + object]
  call rewritten_arg
  lea rcx, [rip + object]
  mov edx, 7
  call parameter_arg
  mov ecx, 9
  mov edx, 4
  call plain_text
  mov ecx, 9
  call writable_text
  lea rcx, [rip + object]
  call writable_value
  lea rcx, [rip + object]
  call unset_return
  lea rcx, [rip + object]
  call zero_return
  xor eax, eax
  add rsp, 40
  ret

  .section .rdata, "dr"
text:
  .asciz "nothing to fill in"

  .data
message:
  .asciz "Wrong!"
  .balign 8
hook:
  .quad 0
sink:
  .quad 0
object:
  .quad 0, 0, 0, 0
