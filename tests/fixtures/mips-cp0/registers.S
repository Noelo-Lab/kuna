/* GNU as -EB -64 -march=octeon2 registers.S -o registers.o */
.set noreorder
.text
.macro begin name
.globl \name
.type \name,@function
\name:
.endm
.macro finish name
    jr      $31
    nop
.size \name,.-\name
.endm

begin save_debug
    mtc0    $4,$31,0
    ehb
    mfc0    $8,$31,0
    sd      $8,0($5)
    dmfc0   $2,$31,0
finish save_debug

begin vector_base
    mtc0    $4,$15,1
    ehb
    mfc0    $2,$15,1
finish vector_base

begin identity
    mfc0    $0,$15,0
    mtc0    $4,$15,0
    ehb
    mfc0    $2,$15,0
finish identity

begin thread_slot
    mtc0    $4,$4,2
    ehb
    rdhwr   $2,$29
finish thread_slot

begin watch_data
    dmtc0   $4,$18,1
    ehb
    dmfc0   $2,$18,1
finish watch_data

begin sample_counter
    dmfc0   $0,$25,1
    dmfc0   $0,$25,1
    dmtc0   $4,$25,1
    ehb
    dmfc0   $2,$25,1
finish sample_counter
