# i386 cdecl, gcc's alloca shape (after glibc's __wcsxfrm_l):
#   unsigned xfrm(int *dest, const char *src, unsigned n)
# tag is an unsigned char frame buffer at esp+0x10. idxarr is an int array,
# heapfn(len * 4) for a long string and alloca(len * 4) otherwise; the alloca
# rounds the stack pointer down, so the block sits below tag.
# Build: as --32 -o alloca32.o alloca32.s && objcopy -O binary --only-section=.text alloca32.o alloca32.bin
# The stage test kuna-framepointee-alloca32.xml loads alloca32.bin at 0x8048000
# (xfrm 0x8048000, tagfn 0x80480b0, heapfn 0x80480c0).
    .intel_syntax noprefix
    .text
    .globl xfrm
xfrm:
    push ebp
    mov ebp, esp
    push edi
    push esi
    push ebx
    sub esp, 0x6c
    mov esi, dword ptr [ebp+12]
    mov byte ptr [esp+0x10], 0x61
    mov byte ptr [esp+0x11], 0x62
    mov byte ptr [esp+0x12], 0
    lea eax, [esp+0x10]
    mov dword ptr [esp], eax
    call tagfn
    xor ebx, ebx
    cmp byte ptr [esp+0x10], 0x80
    jae .Ldone
.Llen:
    cmp byte ptr [esi+ebx], 0
    je .Lgot
    inc ebx
    jmp .Llen
.Lgot:
    cmp ebx, 0x1000
    jbe .Lstack
    lea eax, [ebx*4]
    mov dword ptr [esp], eax
    call heapfn
    mov edi, eax
    jmp .Lhave
.Lstack:
    lea eax, [ebx*4+0x1e]
    and eax, -16
    sub esp, eax
    lea edi, [esp+0x1f]
    and edi, -16
.Lhave:
    mov dword ptr [ebp-0x48], edi
    movsx eax, byte ptr [esi]
    mov dword ptr [edi], eax
    xor ecx, ecx
.Lfill:
    cmp ecx, ebx
    jae .Lfilled
    movsx eax, byte ptr [esi+ecx]
    lea eax, [eax+eax*2]
    mov dword ptr [edi+ecx*4], eax
    inc ecx
    jmp .Lfill
.Lfilled:
    mov edx, dword ptr [ebp+8]
    xor ecx, ecx
.Lcopy:
    cmp ecx, ebx
    jae .Ldone
    cmp ecx, dword ptr [ebp+16]
    jae .Ldone
    mov eax, dword ptr [edi+ecx*4]
    mov dword ptr [edx+ecx*4], eax
    inc ecx
    jmp .Lcopy
.Ldone:
    mov eax, ebx
    lea esp, [ebp-12]
    pop ebx
    pop esi
    pop edi
    pop ebp
    ret
    .p2align 4
tagfn:
    mov eax, dword ptr [esp+4]
    movzx eax, byte ptr [eax]
    ret
    .p2align 4
heapfn:
    mov eax, dword ptr [0x804a000]
    ret
