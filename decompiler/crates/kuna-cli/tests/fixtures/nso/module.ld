ENTRY(_start)
PHDRS {
  code PT_LOAD FLAGS(5);
  ro PT_LOAD FLAGS(4);
  rw PT_LOAD FLAGS(6);
  dyn PT_DYNAMIC FLAGS(6);
}
SECTIONS {
  . = 0;
  .text : {
    HIDDEN(_start = .);
    LONG(0x14000000 + ((nnMain - _start) / 4)) /* b nnMain */
    LONG(mod0 - _start)
    *(.text .text.*)
  } :code
  .plt : { *(.plt) } :code
  . = ALIGN(0x1000);
  .rodata : {
    HIDDEN(mod0 = .);
    LONG(0x30444f4d)
    LONG(ADDR(.dynamic) - mod0)
    LONG(ADDR(.bss) - mod0)
    LONG(ADDR(.bss) + SIZEOF(.bss) - mod0)
    LONG(ADDR(.eh_frame_hdr) - mod0)
    LONG(ADDR(.eh_frame_hdr) + SIZEOF(.eh_frame_hdr) - mod0)
    LONG(module_object - mod0)
    *(.rodata .rodata.*)
  } :ro
  .hash : { *(.hash) } :ro
  .dynsym : { *(.dynsym) } :ro
  .dynstr : { *(.dynstr) } :ro
  .rela.dyn : { *(.rela.dyn) } :ro
  .relr.dyn : { *(.relr.dyn) } :ro
  .rela.plt : { *(.rela.plt) } :ro
  .eh_frame_hdr : { *(.eh_frame_hdr) } :ro
  .eh_frame : { *(.eh_frame) } :ro
  . = ALIGN(0x1000);
  .data : { *(.data .data.*) } :rw
  .dynamic : { *(.dynamic) } :rw :dyn
  .got : { *(.got .got.plt) } :rw
  .bss (NOLOAD) : {
    *(.bss .bss.*)
    . = ALIGN(16);
    HIDDEN(module_object = .);
    . += 0x100;
  } :rw
  /DISCARD/ : { *(.comment .note.*) }
}
