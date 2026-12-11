/* Big-endian MIPS64. Assemble with GNU as:
   ${AS} -EB -64 -march=octeon epc.S -o epc.o */
.set noreorder
.text
.globl exchange_epc
.type exchange_epc,@function
exchange_epc:
    dmfc0   $2,$14,0
    mtc0    $4,$14,0
    ehb
    mfc0    $8,$14,0
    sd      $8,0($5)
    dmfc0   $8,$14,0
    sd      $8,8($5)
    jr      $31
    nop
.size exchange_epc,.-exchange_epc

.globl replace_epc
.type replace_epc,@function
replace_epc:
    mtc0    $4,$14,0
    ehb
    dmtc0   $5,$14,0
    ehb
    mfc0    $2,$14,0
    jr      $31
    nop
.size replace_epc,.-replace_epc

.globl clear_epc
.type clear_epc,@function
clear_epc:
    mtc0    $0,$14,0
    ehb
    jr      $31
    nop
.size clear_epc,.-clear_epc

.globl resume_error
.type resume_error,@function
resume_error:
    ori     $8,$0,6
    dmtc0   $8,$12
    mtc0    $4,$30
    ehb
    eret
.size resume_error,.-resume_error

.globl resume_normal
.type resume_normal,@function
resume_normal:
    ori     $8,$0,6
    dmtc0   $8,$12
    ehb
    ori     $8,$0,3
    mtc0    $8,$12
    ehb
    sw      $8,0($5)
    dmtc0   $4,$14
    ehb
    eret
.size resume_normal,.-resume_normal

/* The stage image loads this text at 0x1000. */
.balign 16
.globl resume_local
.type resume_local,@function
resume_local:
    ori     $8,$0,2
    mtc0    $8,$12
    ori     $8,$0,0x1000+(.Lcontinued-exchange_epc)
    dmtc0   $8,$14
    ehb
    eret
.Lcontinued:
    ori     $2,$0,42
    jr      $31
    nop
.size resume_local,.-resume_local

/* The second dispatch reaches eret without repeating the original EPC write. */
.globl resume_again
.type resume_again,@function
resume_again:
    ori $8,$0,2
    mtc0 $8,$12
    ori $8,$0,0x1000+(.Llocal-exchange_epc)
    dmtc0 $8,$14
.Ldispatch:
    ehb
    eret
.Llocal:
    bne $4,$0,.Ldone
    ori $2,$0,42
    dmtc0 $5,$14
    ori $4,$0,1
    b .Ldispatch
    nop
.Ldone:
    jr $31
    nop
.size resume_again,.-resume_again
