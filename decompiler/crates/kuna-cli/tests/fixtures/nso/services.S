.text
.global nnMain
.type nnMain, %function
nnMain:
    b heap
.size nnMain, .-nnMain

.p2align 4
.type heap, %function
heap:
    str x0, [sp, #-16]!
    svc #1
    ldr x2, [sp], #16
    str x1, [x2]
    ret
.size heap, .-heap

.type event, %function
event:
    stp x0, x1, [sp, #-16]!
    svc #0x45
    ldp x3, x4, [sp], #16
    str w1, [x3]
    str w2, [x4]
    ret
.size event, .-event

.type query, %function
query:
    str x1, [sp, #-16]!
    svc #6
    ldr x2, [sp], #16
    str w1, [x2]
    ret
.size query, .-query
