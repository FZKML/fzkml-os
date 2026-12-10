/* BIOS stage 1: a flat binary for 0x7C00, at most 440 bytes. */
OUTPUT_FORMAT(binary)
SECTIONS
{
    . = 0x7C00;
    .stage1 : { KEEP(*(.stage1)) }
    /DISCARD/ : { *(.text*) *(.rodata*) *(.data*) *(.bss*) *(.got*) *(.eh_frame*) *(.comment) *(.note*) }
}
ASSERT(SIZEOF(.stage1) <= 440, "stage 1 exceeds the 440 bytes of the MBR code area")
