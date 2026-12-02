# Two input objects require distinct TOC groups. The first supplies enough
# imports for the wrong TOC base to reach a different valid jump slot.
.abiversion 2
.section .toc,"aw"
.balign 8
.Lslot:
.if second
.space 65520
.else
.space 256
.endif

.text
.altmacro
.macro call_service number
    bl service_\number
    nop
.endm

.macro enter name
    .globl \name
    .type \name,@function
\name:
    addis 2,12,.TOC.-\name@ha
    addi 2,2,.TOC.-\name@l
    .localentry \name,.-\name
    ld 9,.Lslot@toc(2)
    mflr 0
    std 0,16(1)
    stdu 1,-32(1)
.endm

.if second
    enter sample
    bl service_46
    nop
.else
    enter populate
    .set index,0
    .rept 64
    call_service %index
    .set index,index+1
    .endr
.endif
    addi 1,1,32
    ld 0,16(1)
    mtlr 0
    blr
.if second
    .size sample,.-sample
.else
    .size populate,.-populate
.endif
.section .note.GNU-stack,"",@progbits
