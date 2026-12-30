# AArch64 `prfm` at a displacement from a register, in a shared object that
# maps the number.
# aarch64-linux-gnu-as -o regoffset_pref_a64.o regoffset_pref_a64.s
# aarch64-linux-gnu-ld -shared -Ttext=0x10000 -Tdata=0x3000 -z max-page-size=4096 --build-id=none -o regoffset_pref_a64.so regoffset_pref_a64.o
.text
.globl hint
.type hint,%function
hint:
 prfm pldl1keep,[x1,#0x3268]
 ret
.size hint,.-hint
.data
.space 4096,0
