//! x86-64 CPU setup (KOS-204): the kernel's own GDT and TSS, the IDT, and
//! the protection features.
//!
//! - GDT: null, kernel code 0x08, kernel data 0x10, user data 0x1B, user
//!   code 0x23 (the order `SYSRET` expects, for KOS-304), and the TSS at
//!   0x28.
//! - TSS: interrupt stacks IST1 (double fault), IST2 (NMI) and IST3
//!   (machine check), 16 KiB each, so those exceptions run on a known-good
//!   stack even when the current one has overflowed. No I/O bitmap.
//! - IDT: the 32 exception vectors and the 224 interrupt vectors, to the
//!   stubs in `exceptions.rs`.
//! - Protection: NX and CR0.WP are required (the loader sets them, ADR
//!   0003); SMEP, SMAP and UMIP are enabled when CPUID reports them (ADR
//!   0006). What is active is recorded in [`features`] and printed at boot.
//!
//! The tables are arrays of atomics: the kernel fills them in with ordinary
//! stores, and the CPU reads them once `lgdt`, `ltr` and `lidt` point at
//! them. They live in the kernel image and are never freed.

use core::arch::asm;
use core::arch::x86_64::__cpuid_count;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

pub(crate) const KERNEL_CS: u16 = 0x08;
pub(crate) const KERNEL_DS: u16 = 0x10;
const TSS_SELECTOR: u16 = 0x28;

/// IST indexes (1-based, as the IDT gate holds them).
pub(crate) const IST_DOUBLE_FAULT: u8 = 1;
pub(crate) const IST_NMI: u8 = 2;
pub(crate) const IST_MACHINE_CHECK: u8 = 3;
const IST_STACK_SIZE: usize = 16 * 1024;

#[repr(C, align(16))]
struct Stack([AtomicU64; IST_STACK_SIZE / 8]);

static IST_STACKS: [Stack; 3] =
    [const { Stack([const { AtomicU64::new(0) }; IST_STACK_SIZE / 8]) }; 3];

#[repr(C, align(16))]
struct Gdt([AtomicU64; 7]);
static GDT: Gdt = Gdt([const { AtomicU64::new(0) }; 7]);

/// The 104-byte 64-bit TSS, as dwords: some of its u64 fields are only
/// 4-byte aligned.
#[repr(C, align(16))]
struct Tss([AtomicU32; 26]);
static TSS: Tss = Tss([const { AtomicU32::new(0) }; 26]);

#[repr(C, align(16))]
struct Idt([AtomicU64; 512]);
static IDT: Idt = Idt([const { AtomicU64::new(0) }; 512]);

/// The protection features this CPU runs with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Features {
    pub(crate) nx: bool,
    pub(crate) wp: bool,
    pub(crate) smep: bool,
    pub(crate) smap: bool,
    pub(crate) umip: bool,
}

static NX: AtomicBool = AtomicBool::new(false);
static WP: AtomicBool = AtomicBool::new(false);
static SMEP: AtomicBool = AtomicBool::new(false);
static SMAP: AtomicBool = AtomicBool::new(false);
static UMIP: AtomicBool = AtomicBool::new(false);

/// What [`init`] found and enabled.
pub(crate) fn features() -> Features {
    Features {
        nx: NX.load(Relaxed),
        wp: WP.load(Relaxed),
        smep: SMEP.load(Relaxed),
        smap: SMAP.load(Relaxed),
        umip: UMIP.load(Relaxed),
    }
}

/// CR4 bits of the optional protection features.
const CR4_UMIP: u64 = 1 << 11;
const CR4_SMEP: u64 = 1 << 20;
const CR4_SMAP: u64 = 1 << 21;

/// The optional protection features CPUID reports, as CR4 bits.
pub(crate) fn supported_cr4() -> u64 {
    if __cpuid_count(0, 0).eax < 7 {
        return 0;
    }
    let leaf7 = __cpuid_count(7, 0);
    let bit = |register: u32, bit: u32, cr4: u64| if register & (1 << bit) != 0 { cr4 } else { 0 };
    bit(leaf7.ebx, 7, CR4_SMEP) | bit(leaf7.ebx, 20, CR4_SMAP) | bit(leaf7.ecx, 2, CR4_UMIP)
}

/// The optional protection features set in CR4 now, as CR4 bits.
pub(crate) fn enabled_cr4() -> u64 {
    read_cr4() & (CR4_SMEP | CR4_SMAP | CR4_UMIP)
}

/// IST stacks moved to guarded kernel stacks (KOS-205): start and end of
/// each, or zero while the static boot-time stack is in use.
static IST_MOVED: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// The IST stack `ist` (1-based) as an address range.
pub(crate) fn ist_stack(ist: u8) -> core::ops::Range<u64> {
    let i = usize::from(ist) - 1;
    let (start, end) = (
        IST_MOVED[2 * i].load(Relaxed),
        IST_MOVED[2 * i + 1].load(Relaxed),
    );
    if end != 0 {
        return start..end;
    }
    let s = &IST_STACKS[i];
    let start = &raw const *s as u64;
    start..start + IST_STACK_SIZE as u64
}

/// Run IST `ist` (1-based) on `stack` from now on (KOS-205: a stack with
/// a guard page below it). Called with interrupts masked.
pub(crate) fn set_ist(ist: u8, stack: core::ops::Range<u64>) {
    let i = usize::from(ist) - 1;
    IST_MOVED[2 * i].store(stack.start, Relaxed);
    IST_MOVED[2 * i + 1].store(stack.end, Relaxed);
    // The CPU reads the IST pointer from the TSS on each delivery, so the
    // change takes effect at the next exception on that IST.
    tss_set_u64(0x24 + 8 * i, stack.end);
}

fn tss_set_u64(byte_offset: usize, value: u64) {
    TSS.0[byte_offset / 4].store(value as u32, Relaxed);
    TSS.0[byte_offset / 4 + 1].store((value >> 32) as u32, Relaxed);
}

fn gate(handler: u64, ist: u8) -> (u64, u64) {
    let low = (handler & 0xFFFF)
        | u64::from(KERNEL_CS) << 16
        | u64::from(ist & 7) << 32
        | 0x8E << 40 // present, DPL 0, 64-bit interrupt gate
        | ((handler >> 16) & 0xFFFF) << 48;
    (low, handler >> 32)
}

/// Load the GDT, TSS and IDT, and set up the protection features. Called
/// once, first thing at boot, with interrupts masked.
pub(crate) fn init() {
    // TSS: IST pointers are the top of each stack; I/O bitmap base past
    // the end (no bitmap).
    for ist in [IST_DOUBLE_FAULT, IST_NMI, IST_MACHINE_CHECK] {
        tss_set_u64(0x24 + 8 * (usize::from(ist) - 1), ist_stack(ist).end);
    }
    TSS.0[25].store(104 << 16, Relaxed);

    let tss = &raw const TSS as u64;
    let limit = 103u64;
    let descriptors = [
        0,
        0x00AF_9A00_0000_FFFF, // 0x08 kernel code, 64-bit
        0x00CF_9200_0000_FFFF, // 0x10 kernel data
        0x00CF_F200_0000_FFFF, // 0x18 user data (DPL 3)
        0x00AF_FA00_0000_FFFF, // 0x20 user code, 64-bit (DPL 3)
        (limit & 0xFFFF)
            | (tss & 0xFF_FFFF) << 16
            | 0x89 << 40 // present, 64-bit TSS (available)
            | ((limit >> 16) & 0xF) << 48
            | ((tss >> 24) & 0xFF) << 56,
        tss >> 32,
    ];
    for (slot, d) in GDT.0.iter().zip(descriptors) {
        slot.store(d, Relaxed);
    }

    for (vector, &handler) in crate::exceptions::handlers().iter().enumerate() {
        let ist = match vector {
            2 => IST_NMI,
            8 => IST_DOUBLE_FAULT,
            18 => IST_MACHINE_CHECK,
            _ => 0,
        };
        let (low, high) = gate(handler, ist);
        IDT.0[2 * vector].store(low, Relaxed);
        IDT.0[2 * vector + 1].store(high, Relaxed);
    }

    load_gdt();
    load_idt();
    setup_protection();
}

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

#[allow(unsafe_code)]
fn load_gdt() {
    let gdtr = Pointer {
        limit: (core::mem::size_of::<Gdt>() - 1) as u16,
        base: &raw const GDT as u64,
    };
    // SAFETY: GDT holds valid descriptors (filled in by `init` above) and
    // is a static, so it outlives the CPU's use of it. The selectors loaded
    // are its kernel code and data descriptors, which match the ones the
    // loader's GDT had, so the code and stack keep running unchanged.
    unsafe {
        asm!(
            "lgdt [{gdtr}]",
            "push {cs}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {ds:x}",
            "mov es, {ds:x}",
            "mov ss, {ds:x}",
            "mov fs, {ds:x}",
            "mov gs, {ds:x}",
            gdtr = in(reg) &raw const gdtr,
            cs = in(reg) u64::from(KERNEL_CS),
            ds = in(reg) KERNEL_DS,
            tmp = out(reg) _,
            options(preserves_flags),
        );
    }
    // SAFETY: TSS_SELECTOR is the available 64-bit TSS descriptor just
    // loaded, describing the static TSS; `ltr` marks it busy.
    unsafe {
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nostack, preserves_flags));
    }
}

#[allow(unsafe_code)]
fn load_idt() {
    let idtr = Pointer {
        limit: (core::mem::size_of::<Idt>() - 1) as u16,
        base: &raw const IDT as u64,
    };
    // SAFETY: IDT is a static holding gates to the exception stubs, which
    // follow the interrupt-frame convention `exceptions.rs` documents;
    // vectors 32-255 are not present, and interrupts stay masked.
    unsafe {
        asm!("lidt [{0}]", in(reg) &raw const idtr, options(readonly, nostack, preserves_flags));
    }
}

#[allow(unsafe_code)]
fn read_cr0() -> u64 {
    let v: u64;
    // SAFETY: reading CR0 has no side effects.
    unsafe { asm!("mov {}, cr0", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

#[allow(unsafe_code)]
fn read_cr4() -> u64 {
    let v: u64;
    // SAFETY: reading CR4 has no side effects.
    unsafe { asm!("mov {}, cr4", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// Read CR2, the faulting address of the last page fault.
#[allow(unsafe_code)]
pub(crate) fn read_cr2() -> u64 {
    let v: u64;
    // SAFETY: reading CR2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

#[allow(unsafe_code)]
fn read_efer() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: EFER (MSR 0xC0000080) exists on every long-mode CPU, and
    // reading it has no side effects.
    unsafe {
        asm!("rdmsr", in("ecx") 0xC000_0080u32, out("eax") lo, out("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
    u64::from(lo) | u64::from(hi) << 32
}

#[allow(unsafe_code)]
fn write_cr4(v: u64) {
    // SAFETY: the callers only set SMEP, SMAP and UMIP, and only when CPUID
    // reports them. The kernel has no user mappings yet, so SMEP and SMAP
    // cannot fault kernel code; KOS-303 adds STAC/CLAC around user accesses.
    // UMIP restricts only code outside ring 0.
    unsafe { asm!("mov cr4, {}", in(reg) v, options(nostack, preserves_flags)) };
}

fn setup_protection() {
    const CR0_WP: u64 = 1 << 16;
    const EFER_NXE: u64 = 1 << 11;
    NX.store(read_efer() & EFER_NXE != 0, Relaxed);
    WP.store(read_cr0() & CR0_WP != 0, Relaxed);
    let supported = supported_cr4();
    if supported != 0 {
        write_cr4(read_cr4() | supported);
    }
    let cr4 = enabled_cr4();
    SMEP.store(cr4 & CR4_SMEP != 0, Relaxed);
    SMAP.store(cr4 & CR4_SMAP != 0, Relaxed);
    UMIP.store(cr4 & CR4_UMIP != 0, Relaxed);
}
