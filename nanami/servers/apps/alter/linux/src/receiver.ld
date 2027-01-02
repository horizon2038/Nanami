ENTRY(_start)
SECTIONS
{
    . = 0;
    .entry : { KEEP(*(.utd.entry)) }
    /* local_calls::THREAD_OFFSET. The stackless entry and its read-only
       state must fit entirely in the first page, even for a private VM. */
    ASSERT(. <= 512, "UtD entry overlaps the thread snapshot")
    . = 640;
    .text : { *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .unexpected : { *(.data .data.* .bss .bss.* .got .got.* .tdata* .tbss*) }
    ASSERT(SIZEOF(.unexpected) == 0, "UtD image needs runtime relocation or writable globals")
    ASSERT(. <= 7040, "UtD code overlaps the supervisor snapshot")
    /DISCARD/ : { *(.eh_frame* .comment .note*) }
}
