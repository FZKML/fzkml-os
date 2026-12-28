# BIOS stage 2, 16-bit part (ADR 0004, "The BIOS path").
#
# Entered from stage 1 at 1000:0000 in real mode, DL = boot drive. It sets
# up segments and a stack below 0x7C00, initialises COM1, enables A20
# (INT 15h AX=2401h, then port 0x92, then checks), checks the CPU baseline,
# collects E820, enters unreal mode, reads the kernel, initramfs and
# command line by LBA through the bounce buffer at 0x70000 and copies them
# to 16 MiB and up, after checking that E820 reports usable memory there,
# builds identity page tables for the low 4 GiB at 0x80000, enters long mode
# and calls `stage2_main` (Rust) with the handoff block at 0x86000. No BIOS
# call is made after leaving real mode.
#
# The code is linked at its linear address (0x10000 + offset) but runs
# with CS = DS = ES = 0x1000, so data is addressed as `sym - B`.
#
# Physical memory used:
#   0x00500-0x07BFF  real-mode stack
#   0x07E00-0x07FFF  boot map, read by stage 1
#   0x10000-0x6FFFF  stage 2
#   0x70000-0x7FFFF  bounce buffer (real mode), then the long-mode stack
#   0x80000-0x85FFF  temporary page tables (PML4, PDPT, 4 PDs)
#   0x86000-0x86FFF  handoff block: see `handoff` in main.rs
#   0x1000000-       KERNEL.ELF, INITRD.IMG, CMDLINE.TXT, page-aligned

    .set    B, 0x10000
    .set    BOUNCE_SEG, 0x7000
    .set    BOUNCE, 0x70000
    .set    CHUNK, 64                   # sectors per read: 32 KiB
    .set    TABLES, 0x80000
    .set    HANDOFF, 0x86000
    .set    HANDOFF_SEG, 0x8600
    .set    E820_OFF, 128               # entries start here in the handoff block
    .set    E820_MAX, 128
    .set    E820_CALLS, 1024
    .set    FILES, 0x1000000
    .set    BOOTMAP, 0x7E00
    .set    COM1, 0x3F8

    .section .text.stage2_entry, "awx"
    .code16
    .globl  stage2_entry
stage2_entry:
    cli
    movw    %cs, %ax
    movw    %ax, %ds
    movw    %ax, %es
    xorw    %ax, %ax
    movw    %ax, %ss
    movw    $0x7C00, %sp
    sti
    cld
    movb    %dl, (drive - B)

    call    com1_init
    movw    $(msg_hello - B), %si
    call    print

    call    enable_a20
    movw    $(err_a20 - B), %si
    jc      fail
    call    check_cpu
    movw    $(err_cpu - B), %si
    jc      fail
    call    e820                        # sets SI on failure
    jc      fail
    call    unreal
    # The bounce buffer, the page tables and the handoff block. Stage 1 has
    # already loaded stage 2 below them.
    movl    $BOUNCE, %eax
    movl    $(HANDOFF + 0x1000), %edx
    call    check_usable
    movw    $(err_low - B), %si
    jc      fail

    # Files, per the boot map at 0x7E00: records at +16, 48 bytes each.
    movl    $FILES, %eax
    movl    %eax, (dest - B)
    xorw    %bx, %bx                    # record index 0, 1, 2
1:
    pushw   %bx
    call    load_record
    popw    %bx
    incw    %bx
    cmpw    $3, %bx
    jb      1b
    movl    $(HANDOFF + 24), %ebx         # kernel length, low dword
    movl    %fs:(%ebx), %eax
    testl   %eax, %eax
    movw    $(err_missing - B), %si
    jz      fail

    call    build_tables
    movw    $(msg_long - B), %si
    call    print

    # Long mode, straight from real mode.
    cli
    movl    $TABLES, %eax
    movl    %eax, %cr3
    movl    %cr4, %eax
    orl     $0x20, %eax                 # PAE
    movl    %eax, %cr4
    movl    $0xC0000080, %ecx
    rdmsr
    orl     $0x900, %eax                # LME, NXE
    wrmsr
    movl    %cr0, %eax
    orl     $0x80000001, %eax           # PG, PE
    movl    %eax, %cr0
    ljmpl   $0x08, $long_entry

# Read boot-map record BX (0 kernel, 1 initramfs, 2 command line) to
# `dest`, record its address and length in the handoff block, and advance
# `dest` to the next page.
load_record:
    imulw   $48, %bx, %di
    movzwl  %di, %edi
    addl    $(BOOTMAP + 16), %edi
    movl    %fs:(%edi), %eax            # LBA, low
    movl    %eax, (rd_lba - B)
    movl    %fs:4(%edi), %eax           # LBA, high
    movl    %eax, (rd_lba + 4 - B)
    movl    %fs:12(%edi), %eax          # length, high dword: must be zero
    testl   %eax, %eax
    movw    $(err_size - B), %si
    jnz     fail
    movl    %fs:8(%edi), %ecx           # length
    cmpl    $0x20000000, %ecx           # 512 MiB at most
    ja      fail
    # handoff: [16 + 16*index] = phys (u64), [24 + 16*index] = len (u64)
    movzwl  %bx, %ebx
    shll    $4, %ebx
    addl    $(HANDOFF + 16), %ebx
    movl    (dest - B), %eax
    movl    %eax, %fs:(%ebx)
    movl    $0, %fs:4(%ebx)
    movl    %ecx, %fs:8(%ebx)
    movl    $0, %fs:12(%ebx)
    testl   %ecx, %ecx
    jz      2f
    pushl   %ecx
    call    check_room
    popl    %ecx
    movw    $(err_room - B), %si
    jc      fail
    pushl   %ecx
    call    read_file
    popl    %ecx
    movl    (dest - B), %eax
    addl    %ecx, %eax
    addl    $0xFFF, %eax
    andl    $0xFFFFF000, %eax
    movl    %eax, (dest - B)
2:
    ret

# CF clear when the ECX bytes at `dest`, in whole sectors as read_file
# copies them, are usable memory. Without this check a file larger than the
# memory at 16 MiB would be copied over memory the firmware reserved, or to
# where there is none. dest + ECX stays below 4 GiB: three files of at most
# 512 MiB from 16 MiB up.
check_room:
    movl    (dest - B), %eax
    leal    511(%eax,%ecx), %edx
    andl    $0xFFFFFE00, %edx
    # fall through

# CF clear when EAX..EDX (below 4 GiB) lies in one usable (type 1) E820
# entry and no entry of another type overlaps it: where entries overlap, the
# stricter one wins (ADR 0003). Reads the handoff block through FS.
# Clobbers EBX, ECX, ESI, EDI and BP.
check_usable:
    movl    $HANDOFF, %ebx
    movzwl  %fs:4(%ebx), %ecx           # number of entries
    movl    $(HANDOFF + E820_OFF), %edi
    xorw    %bp, %bp                    # 1 once an entry covers the range
1:
    testl   %ecx, %ecx
    jz      5f
    cmpl    $0, %fs:4(%edi)             # base at or above 4 GiB
    jne     4f
    movl    %fs:(%edi), %ebx            # base
    cmpl    %edx, %ebx
    jae     4f                          # starts after the range
    movl    %ebx, %esi
    addl    %fs:8(%edi), %esi           # end
    jc      2f
    cmpl    $0, %fs:12(%edi)
    je      3f
2:
    movl    $0xFFFFFFFF, %esi           # ends at or above 4 GiB
3:
    cmpl    %eax, %esi
    jbe     4f                          # ends before the range
    cmpl    $1, %fs:16(%edi)
    jne     6f                          # overlaps, and is not usable
    cmpl    %eax, %ebx
    ja      4f
    cmpl    %edx, %esi
    jb      4f
    movw    $1, %bp
4:
    addl    $24, %edi
    decl    %ecx
    jmp     1b
5:
    cmpw    $1, %bp                     # CF set when BP is 0
    ret
6:
    stc
    ret

# Read ECX bytes from LBA `rd_lba` to linear `dest` through the bounce
# buffer, CHUNK sectors at a time. Whole sectors are copied; the next file
# starts on the next page, so the tail is harmless.
read_file:
    movl    (dest - B), %eax
    movl    %eax, (rd_dest - B)
    addl    $511, %ecx
    shrl    $9, %ecx                    # sectors
1:
    movl    %ecx, %eax
    cmpl    $CHUNK, %eax
    jbe     2f
    movl    $CHUNK, %eax
2:
    movw    %ax, (dap_count - B)
    movw    $0, (dap_off - B)
    movw    $BOUNCE_SEG, (dap_seg - B)
    movl    (rd_lba - B), %edx
    movl    %edx, (dap_lba - B)
    movl    (rd_lba + 4 - B), %edx
    movl    %edx, (dap_lba + 4 - B)
    pushl   %ecx
    pushl   %eax
    movw    $(dap - B), %si
    movb    $0x42, %ah
    movb    (drive - B), %dl
    int     $0x13
    popl    %eax
    popl    %ecx
    movw    $(err_read - B), %si
    jc      fail
    # The BIOS may have left protected mode with 64 KiB limits (SeaBIOS
    # runs its disk code in 32-bit mode): restore the flat FS limit.
    pushl   %eax
    call    unreal
    popl    %eax
    # Copy EAX sectors from BOUNCE to rd_dest, a dword at a time, through
    # FS (base 0, 4 GiB limit in unreal mode).
    pushl   %ecx
    movl    %eax, %ecx
    shll    $7, %ecx                    # dwords
    movl    $BOUNCE, %esi
    movl    (rd_dest - B), %edi
3:
    movl    %fs:(%esi), %edx
    movl    %edx, %fs:(%edi)
    addl    $4, %esi
    addl    $4, %edi
    decl    %ecx
    jnz     3b
    movl    %edi, (rd_dest - B)
    popl    %ecx
    addl    %eax, (rd_lba - B)
    adcl    $0, (rd_lba + 4 - B)
    subl    %eax, %ecx
    jnz     1b
    ret

# Identity-map 0-4 GiB with 2 MiB pages: PML4 at TABLES, PDPT at +0x1000,
# four page directories at +0x2000.
build_tables:
    movl    $TABLES, %edi
    movl    $(6 * 1024), %ecx
1:
    movl    $0, %fs:(%edi)
    addl    $4, %edi
    decl    %ecx
    jnz     1b
    movl    $TABLES, %edi
    movl    $(TABLES + 0x1003), %fs:(%edi)
    movl    $(TABLES + 0x1000), %edi
    movl    $(TABLES + 0x2003), %eax
    movl    $4, %ecx
2:
    movl    %eax, %fs:(%edi)
    addl    $0x1000, %eax
    addl    $8, %edi
    decl    %ecx
    jnz     2b
    movl    $(TABLES + 0x2000), %edi
    movl    $0x83, %eax                 # present, writable, 2 MiB
    movl    $2048, %ecx
3:
    movl    %eax, %fs:(%edi)
    addl    $0x200000, %eax
    addl    $8, %edi
    decl    %ecx
    jnz     3b
    ret

# Unreal mode: load FS and GS from a flat 4 GiB descriptor in protected
# mode, return to real mode, set their bases to 0. The limits stay.
unreal:
    cli
    lgdtl   (gdt_ptr - B)
    movl    %cr0, %eax
    orb     $1, %al
    movl    %eax, %cr0
    jmp     1f
1:
    movw    $0x10, %bx
    movw    %bx, %fs
    movw    %bx, %gs
    andb    $0xFE, %al
    movl    %eax, %cr0
    jmp     2f
2:
    xorw    %ax, %ax
    movw    %ax, %fs
    movw    %ax, %gs
    sti
    ret

# E820 into the handoff block; CF and a message in SI on failure. ES:DI
# walks the entries. The loader must see the whole list: an entry it dropped
# could reserve memory that another one calls usable. So one entry more than
# fit is an error; the handoff page has room for the firmware to write it.
# So is a list that has not ended after E820_CALLS calls.
e820:
    pushw   %es
    movw    $HANDOFF_SEG, %ax
    movw    %ax, %es
    movw    $E820_OFF, %di
    xorl    %ebx, %ebx
    xorw    %bp, %bp
    movw    $E820_CALLS, (e820_left - B)
1:
    movl    $1, %es:20(%di)             # ACPI 3.0 attributes: valid by default
    movl    $0xE820, %eax
    movl    $24, %ecx
    movl    $0x534D4150, %edx           # "SMAP"
    int     $0x15
    jc      3f
    cmpl    $0x534D4150, %eax
    jne     4f
    movl    %es:8(%di), %eax
    orl     %es:12(%di), %eax
    jz      2f                          # empty
    cmpl    $20, %ecx
    jbe     5f
    testl   $1, %es:20(%di)             # "ignore this entry"
    jz      2f
5:
    movw    $(err_many - B), %si
    cmpw    $E820_MAX, %bp
    jae     8f
    incw    %bp
    addw    $24, %di
2:
    testl   %ebx, %ebx
    jz      6f
    movw    $(err_endless - B), %si
    decw    (e820_left - B)
    jnz     1b
    jmp     8f
3:
    testw   %bp, %bp                    # CF after the last entry ends the list
    jnz     6f
4:
    movw    $(err_e820 - B), %si
8:
    popw    %es
    stc
    ret
6:
    movw    $(err_e820 - B), %si        # for an empty list
    movw    %bp, %es:4
    movw    $0, %es:6
    movl    $0x324B5A46, %es:0          # "FZK2", the handoff magic
    movb    (drive - B), %al
    movb    %al, %es:8
    popw    %es
    testw   %bp, %bp
    jz      7f
    clc
    ret
7:
    stc
    ret

# A20: already on, else INT 15h AX=2401h, else port 0x92; CF if still off.
enable_a20:
    call    a20_on
    jnc     1f
    movw    $0x2401, %ax
    int     $0x15
    call    a20_on
    jnc     1f
    inb     $0x92, %al
    orb     $2, %al
    andb    $0xFE, %al
    outb    %al, $0x92
    call    a20_on
1:
    ret

# CF clear when 0000:0500 and FFFF:0510 are different bytes.
a20_on:
    pushw   %ds
    pushw   %es
    xorw    %ax, %ax
    movw    %ax, %ds
    notw    %ax
    movw    %ax, %es
    movb    0x0500, %cl
    movb    %es:0x0510, %ch
    movb    $0x00, 0x0500
    movb    $0xFF, %es:0x0510
    movb    0x0500, %al
    movb    %cl, 0x0500
    movb    %ch, %es:0x0510
    popw    %es
    popw    %ds
    cmpb    $0xFF, %al
    je      1f
    clc
    ret
1:
    stc
    ret

# Long mode (CPUID 80000001h EDX.LM), NX (EDX.NX) and PAE (1h EDX.PAE).
check_cpu:
    movl    $0x80000000, %eax
    cpuid
    cmpl    $0x80000001, %eax
    jb      1f
    movl    $0x80000001, %eax
    cpuid
    btl     $29, %edx
    jnc     1f
    btl     $20, %edx
    jnc     1f
    movl    $1, %eax
    cpuid
    btl     $6, %edx
    jnc     1f
    clc
    ret
1:
    stc
    ret

com1_init:
    movw    $(COM1 + 1), %dx
    movb    $0x00, %al
    outb    %al, %dx                    # no interrupts
    movw    $(COM1 + 3), %dx
    movb    $0x80, %al
    outb    %al, %dx                    # DLAB
    movw    $COM1, %dx
    movb    $0x01, %al
    outb    %al, %dx                    # 115200 baud
    movw    $(COM1 + 1), %dx
    movb    $0x00, %al
    outb    %al, %dx
    movw    $(COM1 + 3), %dx
    movb    $0x03, %al
    outb    %al, %dx                    # 8N1
    movw    $(COM1 + 2), %dx
    movb    $0xC7, %al
    outb    %al, %dx                    # FIFOs
    movw    $(COM1 + 4), %dx
    movb    $0x03, %al
    outb    %al, %dx
    ret

# Print the NUL-terminated string at DS:SI on COM1 and the screen. It waits
# for COM1 only so long, so a port that is never ready cannot hang the
# loader. Clobbers AX, BX, CX and DX.
print:
1:
    lodsb
    testb   %al, %al
    jz      3f
    movb    %al, %bl
    movw    $(COM1 + 5), %dx
    xorw    %cx, %cx                    # 65536 tries
2:
    inb     %dx, %al
    testb   $0x20, %al
    loopz   2b
    movw    $COM1, %dx
    movb    %bl, %al
    outb    %al, %dx
    movb    $0x0E, %ah
    movw    $0x0007, %bx
    pushw   %si
    int     $0x10
    popw    %si
    jmp     1b
3:
    ret

# Print "FZKML-LOADER-ERROR " and the message at DS:SI, then stop. In the
# qemu-test build, first end the QEMU run with the failure code.
fail:
    pushw   %si
    movw    $(msg_error - B), %si
    call    print
    popw    %si
    call    print
    movw    $(msg_crlf - B), %si
    call    print
    cmpb    $0, (FZKML_QEMU_TEST - B)
    je      1f
    movb    $0x11, %al
    outb    %al, $0xF4
1:
    cli
    hlt
    jmp     1b

    .code64
long_entry:
    movw    $0x10, %ax
    movw    %ax, %ds
    movw    %ax, %es
    movw    %ax, %ss
    movw    %ax, %fs
    movw    %ax, %gs
    # The bounce buffer is free once the files are copied: 64 KiB of stack
    # for the Rust part (a debug build needs more than the 30 KiB below
    # 0x7C00).
    movq    $0x80000, %rsp
    leaq    __bss_start(%rip), %rdi
    leaq    __bss_end(%rip), %rcx
    subq    %rdi, %rcx
    xorl    %eax, %eax
    rep stosb
    movl    $HANDOFF, %edi
    call    stage2_main
1:
    cli
    hlt
    jmp     1b

    .balign 8
gdt:
    .quad   0
    .quad   0x00AF9A000000FFFF          # 0x08: 64-bit code
    .quad   0x00CF92000000FFFF          # 0x10: flat data
gdt_ptr:
    .word   gdt_ptr - gdt - 1
    .long   gdt

    .balign 4
dap:
    .byte   0x10, 0
dap_count:
    .word   0
dap_off:
    .word   0
dap_seg:
    .word   0
dap_lba:
    .quad   0
rd_lba:
    .quad   0
rd_dest:
    .long   0
dest:
    .long   0
e820_left:
    .word   0
drive:
    .byte   0

msg_hello:   .asciz "\r\nfzkml-boot-bios stage 2\r\n"
msg_long:    .asciz "stage 2: entering long mode\r\n"
msg_error:   .asciz "FZKML-LOADER-ERROR "
msg_crlf:    .asciz "\r\n"
err_a20:     .asciz "a20: cannot enable the A20 line"
err_cpu:     .asciz "unsupported-cpu: long mode, NX and PAE are required"
err_e820:    .asciz "out-of-memory: no E820 memory map"
err_many:    .asciz "out-of-memory: more than 128 E820 entries"
err_endless: .asciz "out-of-memory: the E820 memory map has no end"
err_low:     .asciz "out-of-memory: 0x70000-0x86fff is not usable memory"
err_room:    .asciz "out-of-memory: the files do not fit in usable memory at 16 MiB"
err_missing: .asciz "missing-kernel: the boot map has no KERNEL.ELF"
err_size:    .asciz "read-error: file larger than 512 MiB"
err_read:    .asciz "read-error: INT 13h read failed"
