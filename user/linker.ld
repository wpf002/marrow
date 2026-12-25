/* IMAGE_START, IMAGE_END and PAGE_SIZE are defined by build.rs from the constants in crates/abi. */

OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

PHDRS
{
    text PT_LOAD FLAGS(5);   /* read, execute */
    rodata PT_LOAD FLAGS(4); /* read */
    data PT_LOAD FLAGS(6);   /* read, write */
}

/* Each segment starts on a page of its own, because the kernel sets permissions by page. */
SECTIONS
{
    . = IMAGE_START;

    .text : ALIGN(PAGE_SIZE) { *(.text .text.*) } :text

    .rodata : ALIGN(PAGE_SIZE) { *(.rodata .rodata.*) } :rodata
    .got : { *(.got .got.plt) } :rodata

    .data : ALIGN(PAGE_SIZE) { *(.data .data.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data

    __image_end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note .note.*) }
}

ASSERT(__image_end <= IMAGE_END, "program does not fit below IMAGE_END")
