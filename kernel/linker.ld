/* KERNEL_IMAGE_BASE and PAGE_SIZE are defined by build.rs from the constants in crates/bootinfo. */

OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

/* The kernel code model needs every symbol in the top 2 GiB. The last page stays unused so that
   the end address can't wrap to zero. */
KERNEL_IMAGE_LIMIT = 0xfffffffffffff000;

PHDRS
{
    text PT_LOAD FLAGS(5);   /* read, execute */
    rodata PT_LOAD FLAGS(4); /* read */
    data PT_LOAD FLAGS(6);   /* read, write */
}

/* memory/address_space.rs sets permissions by these symbols: text starts at KERNEL_IMAGE_BASE and
   each section ends where the next one starts. */
SECTIONS
{
    . = KERNEL_IMAGE_BASE;

    .text : ALIGN(PAGE_SIZE) { *(.text .text.*) } :text

    .rodata : ALIGN(PAGE_SIZE) { __rodata_start = .; *(.rodata .rodata.*) } :rodata
    .got : { *(.got .got.plt) } :rodata

    .data : ALIGN(PAGE_SIZE) { __data_start = .; *(.data .data.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data

    __kernel_end = .;

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note .note.*) }
}

ASSERT(__kernel_end > KERNEL_IMAGE_BASE, "kernel image is empty or wraps the address space")
ASSERT(__kernel_end <= KERNEL_IMAGE_LIMIT, "kernel image does not fit above KERNEL_IMAGE_BASE")
