# Two functions that call each other, so a decompile-all cannot finish both callees first, and
# a callee that zeroes xmm2 with vxorpd, as gcc and clang do for 0.0 in AVX code. even takes rcx
# alone; odd calls it with rdx as ext left it and a product in xmm2.
#
#   clang --target=x86_64-pc-windows-gnu -c unsetarg_avx_pe_x86_64.s -o unsetarg_avx_pe_x86_64.obj
.intel_syntax noprefix
.macro func name
 .globl \name
 .def \name; .scl 2; .type 32; .endef
 .balign 16
\name:
.endm
.text
func even
 sub rsp,0x28
 vmovsd xmm1,[rcx+0x10]
 vaddsd xmm0,xmm1,xmm1
 mov rax,rcx
 vmovsd [rcx+8],xmm0
 mov ecx,[rcx+0x20]
 test ecx,ecx
 je 1f
 vxorpd xmm2,xmm2,xmm2
 vmaxsd xmm1,xmm1,xmm2
 vmovsd [rax+0x18],xmm1
1: mov edx,[rax+0x24]
 test edx,edx
 jne 2f
 mov dword ptr [rax+0x24],3
 add rsp,0x28
 ret
2: mov rcx,[rax+0x28]
 mov [rsp+0x30],rax
 call odd
 mov rax,[rsp+0x30]
 mov dword ptr [rax+0x24],3
 add rsp,0x28
 ret
func odd
 push rbx
 sub rsp,0x20
 mov rbx,rcx
 mov edx,5
 call ext
 vmovsd xmm1,[rbx+8]
 vmulsd xmm2,xmm1,[rbx+0x10]
 vsubsd xmm1,xmm1,xmm2
 vmovsd [rbx+0x18],xmm1
 mov rcx,rbx
 call even
 mov dword ptr [rbx+0x24],2
 add rsp,0x20
 pop rbx
 ret
