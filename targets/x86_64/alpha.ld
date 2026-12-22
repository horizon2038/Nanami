OUTPUT_FORMAT("elf64-x86-64")
ENTRY(_start)
PHDRS
{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}
SECTIONS
{
    . = 0x1000;
    .text ALIGN(0x1000) : { *(.text) *(.text.*) } :text
    .rodata ALIGN(0x1000) : { *(.rodata) *(.rodata.*) } :rodata
    __alpha_ro = ADDR(.rodata);
    __alpha_rw = ADDR(.data);
    .data ALIGN(0x1000) : { *(.data) *(.data.*) } :data
    .bss ALIGN(0x1000) (NOLOAD) : {
        *(.bss) *(.bss.*)
        . = ALIGN(0x1000);
        __alpha_shared_end = .;
        __alpha_environment = .;
        . += 0x10000;
        __alpha_environment_end = .;
        __ipc_buffer_start = .;
        . += 0x1000;
        __alpha_stack_start = .;
        . += 0x200000;
        __alpha_stack_end = .;
        *(.alpha_staging)
    } :data
    /DISCARD/ : { *(.eh_frame) *(.eh_frame.*) }
}
