# i386 position-independent code: an x87 instruction in an image whose code
# keeps the GOT's address in %ebx.
# i686-linux-gnu-as -o regoffset_x87_pic.o regoffset_x87_pic.s
# i686-linux-gnu-ld -shared -z max-page-size=4096 --build-id=none -Ttext=0x2000 -o regoffset_x87_pic.so regoffset_x87_pic.o
.text
.type __x86.get_pc_thunk.bx,@function
__x86.get_pc_thunk.bx:
 mov (%esp),%ebx
 ret
.size __x86.get_pc_thunk.bx,.-__x86.get_pc_thunk.bx
.globl negate
.type negate,@function
negate:
 push %ebx
 call __x86.get_pc_thunk.bx
 add $_GLOBAL_OFFSET_TABLE_,%ebx
 lea value@GOTOFF(%ebx),%eax
 fldl (%eax)
 fchs
 pop %ebx
 ret
.size negate,.-negate
.globl half
.type half,@function
half:
 fldl 4(%esp)
 fchs
 ret
.size half,.-half
.data
value:
 .double 0.5
