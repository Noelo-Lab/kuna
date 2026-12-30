/* restart_struct_twice_a64: two functions, in address order. PredictorSetupEncode is the 496 bytes
   of libtiff 4.5's (gcc 12 -O2, arm64, from the corpus libtiff.so.6.0.2 at 0x36a20), whose switch
   on the predictor kuna recovers with a restart, and whose first parameter structure synthesis
   types; the pass the restart discards measures another layout first. Its call to PredictorSetup
   leaves the image. sum_fields reads three fields of another layout through its parameter and writes a fourth, so a
   project export mints its structure after PredictorSetupEncode's. Built by
     aarch64-linux-musl-as restart_struct_twice_a64.s -o restart_struct_twice_a64.o
     aarch64-linux-musl-ld -static -Ttext=0x36a20 --build-id=none -z max-page-size=0x1000 \
       -z norelro restart_struct_twice_a64.o -o restart_struct_twice_a64
   (binutils 2.44), which gives the same bytes every time. */
/* The PredictorSetupEncode bytes are libtiff's (tif_predict.c), under its license
   (libtiff 4.5.0 LICENSE.md):

   Copyright (c) 1988-1997 Sam Leffler
   Copyright (c) 1991-1997 Silicon Graphics, Inc.

   Permission to use, copy, modify, distribute, and sell this software and
   its documentation for any purpose is hereby granted without fee, provided
   that (i) the above copyright notices and this permission notice appear in
   all copies of the software and related documentation, and (ii) the names of
   Sam Leffler and Silicon Graphics may not be used in any advertising or
   publicity relating to the software without the specific, prior written
   permission of Sam Leffler and Silicon Graphics.

   THE SOFTWARE IS PROVIDED "AS-IS" AND WITHOUT WARRANTY OF ANY KIND,
   EXPRESS, IMPLIED OR OTHERWISE, INCLUDING WITHOUT LIMITATION, ANY
   WARRANTY OF MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.

   IN NO EVENT SHALL SAM LEFFLER OR SILICON GRAPHICS BE LIABLE FOR
   ANY SPECIAL, INCIDENTAL, INDIRECT OR CONSEQUENTIAL DAMAGES OF ANY KIND,
   OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
   WHETHER OR NOT ADVISED OF THE POSSIBILITY OF DAMAGE, AND ON ANY THEORY OF
   LIABILITY, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE
   OF THIS SOFTWARE. */
	.text
	.p2align 4
	.globl	PredictorSetupEncode
	.type	PredictorSetupEncode, %function
PredictorSetupEncode:
	.inst 0xa9be7bfd
	.inst 0x910003fd
	.inst 0xa90153f3
	.inst 0xaa0003f3
	.inst 0xf941f414
	.inst 0xf9403e81
	.inst 0xd63f0020
	.inst 0x350000a0
	.inst 0x52800000
	.inst 0xa94153f3
	.inst 0xa8c27bfd
	.inst 0xd65f03c0
	.inst 0xaa1303e0
	.inst 0x97ffff9c
	.inst 0x34ffff40
	.inst 0xb9400280
	.inst 0x7100081f
	.inst 0x54000320
	.inst 0x71000c1f
	.inst 0x54000060
	.inst 0x52800020
	.inst 0x17fffff4
	.inst 0xf941ce62
	.inst 0x90000001
	.inst 0xf0ffffe0
	.inst 0x91025021
	.inst 0x91000000
	.inst 0xf9001a81
	.inst 0xeb00005f
	.inst 0x54fffee0
	.inst 0xf9000e82
	.inst 0x90000001
	.inst 0xf941d662
	.inst 0xf901ce60
	.inst 0x911b4020
	.inst 0xf941de61
	.inst 0xf9001282
	.inst 0xf901d660
	.inst 0xf9001681
	.inst 0xf901de60
	.inst 0x52800020
	.inst 0x17ffffe0
	.inst 0x7940ea60
	.inst 0x7100801f
	.inst 0x54000840
	.inst 0x540005e8
	.inst 0x7100201f
	.inst 0x54000760
	.inst 0x7100401f
	.inst 0x540000a1
	.inst 0xf0ffffe0
	.inst 0x9117c000
	.inst 0xf9001a80
	.inst 0xd503201f
	.inst 0xf941ce61
	.inst 0xf0ffffe0
	.inst 0x91000000
	.inst 0xeb00003f
	.inst 0x54000160
	.inst 0xf941d662
	.inst 0xf9000e81
	.inst 0x90000001
	.inst 0xf901ce60
	.inst 0x911b4020
	.inst 0xf941de61
	.inst 0xf9001282
	.inst 0xf901d660
	.inst 0xf9001681
	.inst 0xf901de60
	.inst 0xb9401260
	.inst 0x363ff9c0
	.inst 0xf9401a81
	.inst 0xf0ffffe0
	.inst 0x9117c000
	.inst 0xeb00003f
	.inst 0x540002e0
	.inst 0xf0ffffe0
	.inst 0x91128000
	.inst 0xeb00003f
	.inst 0x54000460
	.inst 0xf0ffffe0
	.inst 0x910d4000
	.inst 0xeb00003f
	.inst 0x54fff821
	.inst 0xb0000240
	.inst 0xf947a000
	.inst 0x90000001
	.inst 0x91144021
	.inst 0xf9001a81
	.inst 0xf9024260
	.inst 0x52800020
	.inst 0x17ffffae
	.inst 0x7101001f
	.inst 0x54fffb21
	.inst 0xf0ffffe0
	.inst 0x910d4000
	.inst 0xf9001a80
	.inst 0x17ffffd5
	.inst 0xb0000240
	.inst 0xf947a000
	.inst 0x90000001
	.inst 0x91190021
	.inst 0xf9001a81
	.inst 0xf9024260
	.inst 0x52800020
	.inst 0x17ffffa0
	.inst 0xf0ffffe0
	.inst 0x911d0000
	.inst 0xf9001a80
	.inst 0x17ffffc9
	.inst 0xf0ffffe0
	.inst 0x91128000
	.inst 0xf9001a80
	.inst 0x17ffffc5
	.inst 0xb0000240
	.inst 0xf947a000
	.inst 0x90000001
	.inst 0x91169021
	.inst 0xf9001a81
	.inst 0xf9024260
	.inst 0x52800020
	.inst 0x17ffff90
	.inst 0xd503201f
	.inst 0xd503201f
	.size	PredictorSetupEncode, .-PredictorSetupEncode
	.globl	_start
_start:
	ret

	.p2align 4
	.globl	sum_fields
	.type	sum_fields, %function
sum_fields:
	ldr	x1, [x0, #8]
	ldr	w2, [x0, #16]
	ldrh	w3, [x0, #22]
	str	x1, [x0, #24]
	add	x0, x1, x2
	add	x0, x0, x3
	ret
	.size	sum_fields, .-sum_fields
