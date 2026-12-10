/* BIOS stage 2: a flat binary loaded at 0x10000 by stage 1, entered at
 * 1000:0000 in real mode. Everything is linked at its linear address; the
 * 16-bit code addresses its data as offsets from 0x10000 (DS = 0x1000). */
OUTPUT_FORMAT(binary)
ENTRY(stage2_entry)
SECTIONS
{
    . = 0x10000;
    .text : {
        KEEP(*(.text.stage2_entry))
        /* Data the 16-bit code reads, within its first 64 KiB. */
        KEEP(*(.text.stage2_flags))
        *(.text .text.*)
    }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    /* Static link: the linker fills the GOT in; it must be kept. */
    .got : { *(.got .got.*) }
    /* Not in the file: zeroed by stage2.s before the Rust part runs. */
    .bss (NOLOAD) : ALIGN(16) {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }
    /DISCARD/ : { *(.eh_frame*) *(.comment) *(.note*)}
}
/* 0x70000-0x7FFFF is the bounce buffer (ADR 0004). */
ASSERT(__bss_end <= 0x70000, "stage 2 (with .bss) runs into the bounce buffer at 0x70000")
