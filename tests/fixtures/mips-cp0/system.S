/* Big-endian MIPS64. Assemble with GNU as:
   ${AS} -EB -64 -march=octeon2 system.S -o system.o */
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

begin debug_resume
    mtc0    $4,$24,0
    ehb
    mfc0    $8,$24,0
    sd      $8,0($5)
    dmfc0   $2,$24,0
finish debug_resume

begin ports
    dmtc2   $4,0x7fff
    dmfc2   $0,0x8000
    dmfc2   $0,0x8000
    dmtc2   $5,0xffff
    dmfc2   $2,0xffff
finish ports

begin maintain
    sd      $5,0($4)
    cache   0x15,-8($4)
    synci   -8($4)
    pref    0,8($4)
    ld      $2,0($4)
finish maintain

begin remap
    sd      $5,0($4)
    tlbwi
    ld      $2,0($4)
finish remap

begin issue
    mtc0    $4,$0,0
    dmtc0   $5,$10,0
    ehb
    tlbwr
    tlbp
    tlbr
    wait
    dmfc0   $2,$2,0
finish issue

begin publish
    sd      $5,0($4)
    synci   0($4)
    ld      $2,0($4)
finish publish

/* Keep the store and reload address statically known for the memory guards. */
.macro store_at_fixed_address
    ori     $4,$0,0x2000
    ori     $5,$0,7
    sd      $5,0($4)
.endm
.macro reload name
    ld      $2,0($4)
    finish  \name
.endm

begin change_asid
    store_at_fixed_address
    dmtc0   $6,$10,0
    reload change_asid

begin change_tlb
    store_at_fixed_address
    tlbwi
    reload change_tlb

begin change_cache
    store_at_fixed_address
    cache   9,0($0)
    reload change_cache

begin change_block
    store_at_fixed_address
    pref    30,4($4)
    reload change_block

begin hint_only
    store_at_fixed_address
    pref    28,4($4)
    reload hint_only

begin ordering
    store_at_fixed_address
    synci   0($4)
    reload ordering

begin counter
    dmfc0   $8,$9,6
    sd      $8,0($4)
    rdhwr   $2,$31
finish counter
