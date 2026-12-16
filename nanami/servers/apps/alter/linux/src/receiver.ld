ENTRY(_start)
SECTIONS
{
    . = 0;
    .text : { KEEP(*(.utd.entry)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .unexpected : { *(.data .data.* .bss .bss.* .got .got.* .tdata* .tbss*) }
    ASSERT(SIZEOF(.unexpected) == 0, "UtD image needs runtime relocation or writable globals")
    ASSERT(. <= 3072, "UtD code overlaps the supervisor snapshot")
    /DISCARD/ : { *(.eh_frame* .comment .note*) }
}
