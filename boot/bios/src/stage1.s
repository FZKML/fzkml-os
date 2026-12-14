# BIOS stage 1 (ADR 0004, "The BIOS path"). Loaded by the firmware at
# 0x7C00 from LBA 0, the protective MBR, of which it may use bytes 0-439.
#
# It keeps the boot drive (DL), checks the INT 13h extensions (AH=41h),
# reads the boot map (the sector before stage 2) to 0x7E00 and stage 2 to
# 0x10000 by LBA (AH=42h), and jumps to stage 2 at 1000:0000 with DL still
# holding the boot drive. On error it prints one letter on the screen
# (INT 10h) and on COM1, and halts:
#   L  no INT 13h extensions (no-lba)
#   M  boot map missing, or stage 2 length out of range
#   R  disk read error
#
# mkimage writes stage 2's LBA into `stage2_lba` (offset 8), after checking
# the marker at offset 2.

    .section .stage1, "awx"
    .code16
    .globl stage1_start
stage1_start:
    jmp     1f
    .ascii  "FZKST1"
stage2_lba:
    .quad   0
1:
    cli
    xorw    %ax, %ax
    movw    %ax, %ds
    movw    %ax, %es
    movw    %ax, %ss
    movw    $0x7C00, %sp
    sti
    cld
    ljmp    $0, $2f
2:
    movb    %dl, boot_drive

    movb    $0x41, %ah
    movw    $0x55AA, %bx
    int     $0x13
    jc      no_lba
    cmpw    $0xAA55, %bx
    jne     no_lba
    testb   $1, %cl
    jz      no_lba

    # The boot map: one sector at stage2_lba - 1, to 0x7E00.
    movl    stage2_lba, %eax
    movl    stage2_lba + 4, %edx
    subl    $1, %eax
    sbbl    $0, %edx
    movl    %eax, dap_lba
    movl    %edx, dap_lba + 4
    movw    $1, dap_count
    movw    $0x7E00, dap_off
    movw    $0, dap_seg
    call    read
    cmpl    $0x424B5A46, 0x7E00         # "FZKB"
    jne     bad_map
    cmpl    $0x3150414D, 0x7E04         # "MAP1"
    jne     bad_map
    movl    0x7E0C, %ecx                # stage 2 length in sectors
    testl   %ecx, %ecx
    jz      bad_map
    cmpl    $768, %ecx                  # at most 384 KiB (0x10000-0x6FFFF)
    ja      bad_map

    # Stage 2, 64 sectors (32 KiB) at a time, to 1000:0000 onwards.
    movl    stage2_lba, %eax
    movl    %eax, dap_lba
    movl    stage2_lba + 4, %eax
    movl    %eax, dap_lba + 4
    movw    $0, dap_off
    movw    $0x1000, dap_seg
3:
    movw    %cx, %ax
    cmpw    $64, %ax
    jbe     4f
    movw    $64, %ax
4:
    movw    %ax, dap_count
    pushw   %cx
    pushw   %ax
    call    read
    popw    %ax
    popw    %cx
    subw    %ax, %cx
    movzwl  %ax, %ebx
    addl    %ebx, dap_lba
    adcl    $0, dap_lba + 4
    shlw    $5, %ax                     # sectors * 512 / 16 = paragraphs
    addw    %ax, dap_seg
    testw   %cx, %cx
    jnz     3b

    movb    boot_drive, %dl
    ljmp    $0x1000, $0

read:
    movw    $dap, %si
    movb    $0x42, %ah
    movb    boot_drive, %dl
    int     $0x13
    jc      read_error
    ret

no_lba:
    movb    $'L', %al
    jmp     fail
bad_map:
    movb    $'M', %al
    jmp     fail
read_error:
    movb    $'R', %al
fail:
    movw    $0x3F8, %dx
    outb    %al, %dx
    movb    $0x0E, %ah
    movw    $0x0007, %bx
    int     $0x10
5:
    cli
    hlt
    jmp     5b

boot_drive:
    .byte   0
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
