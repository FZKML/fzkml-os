/* The image of a service (ADR 0008, "Executable"): ET_EXEC at the lowest
 * address ADR 0006 allows, one segment each for text, read-only and writable
 * data. fzkml-elf checks the result before anything runs it. */
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data   PT_LOAD FLAGS(6);
    stack  PT_GNU_STACK FLAGS(6);
}

SECTIONS
{
    . = 0x10000;
    .text : { *(.text .text.*) } :text

    . = ALIGN(4096);
    .rodata : {
        /* The one static `service!` defines, found by its name. */
        . = ALIGN(8);
        __fzkml_service = .;
        KEEP(*(.rodata*FZKML_SERVICE_MAIN* .data.rel.ro*FZKML_SERVICE_MAIN*))
        __fzkml_service_end = .;
        *(.rodata .rodata.* .data.rel.ro .data.rel.ro.*)
    } :rodata

    . = ALIGN(4096);
    .data : { *(.data .data.* .got .got.*) } :data
    .bss : { *(.bss .bss.* COMMON) } :data

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note .note.*) }
}

ASSERT(__fzkml_service_end - __fzkml_service == 8,
       "a service needs exactly one fzkml_runtime::service!")
