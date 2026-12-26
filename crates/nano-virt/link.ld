ENTRY(_start)

SECTIONS
{
    . = NANO_BASE;
    __image_start = .;

    .text : { KEEP(*(.text.boot)) *(.text .text.*) }
    . = ALIGN(4096);
    __text_end = .;

    .rodata : { *(.rodata .rodata.* .srodata .srodata.*) }
    . = ALIGN(4096);
    __rodata_end = .;

    .data : { *(.data .data.* .sdata .sdata.*) *(.got .got.*) }
    .bss : { *(.sbss .sbss.* .bss .bss.*) }

    /* Guarda sin mapear, pila del kernel y pila de excepciones. */
    .stacks (NOLOAD) : ALIGN(4096) {
        __guard = .;
        . += 4096;
        . += 65536;
        __stack_top = .;
        . += 16384;
        __trap_stack_top = .;
    }

    . = ALIGN(4096);
    __image_end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) }
}
