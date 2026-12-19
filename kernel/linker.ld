/* KOS-103: the kernel's link layout (ADR 0003, "Kernel image requirements").
 *
 * ET_EXEC at a fixed address in the top 2 GiB, three PT_LOAD segments with
 * W^X (text R+X, rodata R, data+bss R+W), each starting on a 4 KiB page in
 * both virtual address and file offset. Built with -C relocation-model=static
 * and -C code-model=kernel (.cargo/config.toml), so there is no dynamic
 * section and nothing for a loader to relocate. */
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);  /* R+X */
    rodata PT_LOAD FLAGS(4);  /* R */
    data   PT_LOAD FLAGS(6);  /* R+W */
}

SECTIONS
{
    . = 0xFFFFFFFF80000000;
    __kernel_start = .;

    .text : ALIGN(4K)
    {
        *(.text._start)
        *(.text .text.*)
    } :text

    . = ALIGN(4K);
    /* KOS-205: segment bounds, for the kernel's own mappings (W^X). */
    __text_end = .;
    __rodata_start = .;
    .rodata :
    {
        /* KOS-210: the GNU build-ID note, read by the kernel (diag.rs) and
         * by tools/symbolize to match a backtrace to this ELF. */
        __build_id_start = .;
        KEEP(*(.note.gnu.build-id))
        __build_id_end = .;
        *(.rodata .rodata.*)
    } :rodata

    . = ALIGN(4K);
    __rodata_end = .;
    __data_start = .;
    .data :
    {
        *(.data .data.*)
        /* The GOT the linker still emits for some references: inside the
         * data segment's symbols, so the kernel's own tables map it. */
        *(.got .got.*)
    } :data

    .bss :
    {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    . = ALIGN(4K);
    __kernel_end = .;

    /DISCARD/ :
    {
        *(.eh_frame*)
        *(.note .note.*)
        *(.comment)
        *(.dynamic .dynsym .dynstr .gnu.hash .hash .interp)
    }
}
