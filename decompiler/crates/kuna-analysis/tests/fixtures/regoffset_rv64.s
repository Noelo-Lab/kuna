# RISC-V `auipc xN,0`: the high half of a nearby address, and the address of
# the instruction itself.
# riscv64-linux-gnu-as -march=rv64i -o regoffset_rv64.o regoffset_rv64.s
# riscv64-linux-gnu-ld -shared -Ttext=0x10000 -z max-page-size=4096 --build-id=none -o regoffset_rv64.so regoffset_rv64.o
.text
.globl near
.type near,@function
near:
 auipc a0,0
 addi a0,a0,48
 ret
.size near,.-near
.globl self
.type self,@function
self:
 auipc a0,0
 ret
.size self,.-self
.globl jumpnear
.type jumpnear,@function
jumpnear:
 auipc t1,0
 jalr zero,-8(t1)
.size jumpnear,.-jumpnear
.globl loadnear
.type loadnear,@function
loadnear:
 auipc a0,0
 ld a0,12(a0)
 ret
.size loadnear,.-loadnear
 .balign 8
 .quad 0x1234
 .quad 0
