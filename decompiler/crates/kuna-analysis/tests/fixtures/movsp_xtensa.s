.text
.align 4
.global to_a3
to_a3: 
 _movsp a3,a2
 _or a2,a3,a3
 ret
.align 4
.global reserve
reserve:
 entry a1,32
 addi a8,a2,15
 srli a8,a8,4
 slli a8,a8,4
 sub a8,a1,a8
 mov a7,a1
 movsp a1,a8
 movi a9,7
 s8i a9,a8,0
 mov a10,a8
 mov a11,a2
 call8 use
 mov a2,a10
 retw
.align 4
.global use
use:
 entry a1,32
 add a2,a2,a3
 l8ui a2,a2,0
 retw
