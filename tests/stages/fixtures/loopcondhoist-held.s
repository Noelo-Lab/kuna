    .intel_syntax noprefix
    .text
    .globl held
    .type held, @function
held:
    push rbx
    mov edi, 1
    call step
1:
    mov edi, 2
    call step
2:
    mov edi, 3
    call step
    test eax, eax
    je 1b
3:
    mov edi, 4
    call step
    test eax, eax
    je 5f
    mov edi, 5
    call step
    mov eax, 104
    pop rbx
    ret
5:
    mov edi, 6
    call step
6:
    mov edi, 7
    call step
    test eax, eax
    je 3b
    mov edi, 8
    call step
    test eax, eax
    je 5b
    mov edi, 9
    call step
    test eax, eax
    jne 6b
    jmp 2b

    .globl step
    .type step, @function
step:
    imul eax, edi, 31
    ret
