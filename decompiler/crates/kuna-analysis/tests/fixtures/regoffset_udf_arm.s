# ARM `udf` in both instruction sets: the lift hands the processor the
# address the instruction runs at.
# arm-linux-gnueabihf-as -o regoffset_udf_arm.o regoffset_udf_arm.s
# arm-linux-gnueabihf-ld -shared -Ttext=0x10000 -z max-page-size=4096 --build-id=none -o regoffset_udf_arm.so regoffset_udf_arm.o
.syntax unified
.text
.thumb
# local: a global Thumb symbol gets an interworking veneer here
.thumb_func
.type trap_thumb,%function
trap_thumb:
 udf #254
 bx lr
.size trap_thumb,.-trap_thumb
.arm
.globl trap_arm
.type trap_arm,%function
trap_arm:
 udf #1
 bx lr
.size trap_arm,.-trap_arm
