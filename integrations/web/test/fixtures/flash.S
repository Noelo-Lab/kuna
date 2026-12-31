; AVR flash in two parts with a gap between them, for the Intel HEX tests:
;   avr-gcc -mmcu=atmega328p -nostdlib -Wl,--section-start=.reset=0,--section-start=.text=0x200,-e,reset flash.S -o flash.elf
;   avr-objcopy -O ihex flash.elf flash.hex
	.section .reset,"ax",@progbits
	.global reset
reset:	jmp main
	.section .text,"ax",@progbits
	.global main
main:	call bump
	lds r24, 0x0200
	sts 0x0201, r24
1:	rjmp 1b
	.global bump
bump:	lds r24, 0x0200
	inc r24
	sts 0x0200, r24
	ldi r30, lo8(greeting)
	ldi r31, hi8(greeting)
	lpm r25, Z
	ret
	.byte 0xff
greeting:
	.asciz "hello, flash"
