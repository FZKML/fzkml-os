//! Interrupt controllers (KOS-206): the legacy 8259 pair is remapped and
//! masked, the local APIC runs in x2APIC mode when the CPU has it and in
//! xAPIC mode otherwise, and the I/O APICs from the MADT route ISA IRQs.
//!
//! Vectors:
//!
//! | Vector | Use |
//! |---|---|
//! | 0x00–0x1F | CPU exceptions (`exceptions.rs`) |
//! | 0x20–0x2F | The masked 8259s, remapped here so their spurious IRQs never look like exceptions |
//! | 0x30–0x3F | ISA IRQ *n* at 0x30 + *n*, through an I/O APIC |
//! | 0x40 | Local APIC timer |
//! | 0xFE | Local APIC error |
//! | 0xFF | Local APIC spurious |
//!
//! Every I/O APIC pin starts masked; [`route_isa`] unmasks one. Interrupts
//! are delivered to the bootstrap processor in physical destination mode.

// Parts of this are for the in-kernel tests and for drivers to come.
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

use fzkml_acpi::{ApicInfo, MAX_IO_APICS, Polarity, Trigger};

use crate::arch::{inb, outb};
use crate::devmap;

pub(crate) const PIC_BASE: u8 = 0x20;
pub(crate) const ISA_BASE: u8 = 0x30;
pub(crate) const TIMER_VECTOR: u8 = 0x40;
pub(crate) const ERROR_VECTOR: u8 = 0xFE;
pub(crate) const SPURIOUS_VECTOR: u8 = 0xFF;

/// The local APIC registers the kernel reads, as xAPIC MMIO offsets. In x2APIC
/// mode register `r` is MSR 0x800 + r / 16.
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
enum ReadReg {
    Id = 0x20,
    Version = 0x30,
    TimerCurrent = 0x390,
}

/// The local APIC registers the kernel writes, as in [`ReadReg`].
#[derive(Clone, Copy, Debug)]
#[repr(u32)]
enum WriteReg {
    Tpr = 0x80,
    Eoi = 0xB0,
    Spurious = 0xF0,
    Esr = 0x280,
    LvtTimer = 0x320,
    LvtLint0 = 0x350,
    LvtLint1 = 0x360,
    LvtError = 0x370,
    TimerInitial = 0x380,
    TimerDivide = 0x3E0,
}

impl WriteReg {
    /// The bits the kernel may set. In x2APIC mode, setting a reserved one
    /// faults, as does anything but 0 in the EOI and error status registers.
    const fn allowed(self) -> u32 {
        match self {
            Self::Eoi | Self::Esr => 0,
            Self::Tpr => 0xFF,
            // Vector, and the APIC's enable bit.
            Self::Spurious => 0x1FF,
            // Vector and mask.
            Self::LvtLint0 | Self::LvtLint1 | Self::LvtError => LVT_MASKED | 0xFF,
            Self::LvtTimer => LVT_MASKED | LVT_PERIODIC | 0xFF,
            Self::TimerInitial => u32::MAX,
            Self::TimerDivide => 0b1011,
        }
    }
}

/// The MSR of the register at xAPIC offset `reg`, in x2APIC mode.
const fn x2apic_msr(reg: u32) -> u32 {
    0x800 + reg / 16
}

const LVT_MASKED: u32 = 1 << 16;
const LVT_PERIODIC: u32 = 1 << 17;

const MSR_APIC_BASE: u32 = 0x1B;
const APIC_BASE_ENABLE: u64 = 1 << 11;
const APIC_BASE_X2: u64 = 1 << 10;

/// Divide configuration value for divide-by-16.
const DIVIDE_16: u32 = 0x3;

static X2APIC: AtomicBool = AtomicBool::new(false);
static LAPIC_VIRT: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// I/O APICs: register window, first GSI, number of pins.
static IOAPIC_VIRT: [AtomicU64; MAX_IO_APICS] = [const { AtomicU64::new(0) }; MAX_IO_APICS];
static IOAPIC_GSI_BASE: [AtomicU32; MAX_IO_APICS] = [const { AtomicU32::new(0) }; MAX_IO_APICS];
static IOAPIC_PINS: [AtomicU32; MAX_IO_APICS] = [const { AtomicU32::new(0) }; MAX_IO_APICS];
static IOAPIC_COUNT: AtomicU8 = AtomicU8::new(0);
/// ISA IRQ routes from the MADT: GSI | polarity bit 32 | trigger bit 33.
static ISA_ROUTE: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

/// Read an MSR.
///
/// # Safety
///
/// The CPU must have `msr` (reading one it does not have faults), and reading
/// it must not change what the CPU does with memory.
#[allow(unsafe_code)]
pub(crate) unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: the instruction touches no memory, and the caller vouches for
    // the MSR.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi,
             options(nomem, nostack, preserves_flags));
    }
    u64::from(lo) | u64::from(hi) << 32
}

/// Write an MSR.
///
/// # Safety
///
/// The CPU must have `msr` and accept `value` (anything else faults). MSRs
/// decide how memory is mapped and cached, where the kernel is entered and
/// more: with the new value, every assumption the kernel makes must still
/// hold.
#[allow(unsafe_code)]
pub(crate) unsafe fn wrmsr(msr: u32, value: u64) {
    // SAFETY: the caller vouches for what the MSR does with the value. No
    // `nomem`: it may change how memory is accessed.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
             options(nostack, preserves_flags));
    }
}

#[allow(unsafe_code)]
fn mmio_read(addr: u64) -> u32 {
    // SAFETY: `addr` is a 4-byte aligned register in a local APIC or I/O
    // APIC page that `devmap::map` mapped uncached; reading it has no side
    // effects on these registers.
    unsafe { (addr as *const u32).read_volatile() }
}

#[allow(unsafe_code)]
fn mmio_write(addr: u64, value: u32) {
    // SAFETY: as in `mmio_read`; the callers write only the registers this
    // module programs.
    unsafe { (addr as *mut u32).write_volatile(value) }
}

#[allow(unsafe_code)]
fn lapic_read(reg: ReadReg) -> u32 {
    if X2APIC.load(Relaxed) {
        // SAFETY: x2APIC mode is on, so the CPU has these MSRs. All three can
        // be read, without side effects.
        unsafe { rdmsr(x2apic_msr(reg as u32)) as u32 }
    } else {
        mmio_read(LAPIC_VIRT.load(Relaxed) + reg as u64)
    }
}

#[allow(unsafe_code)]
fn lapic_write(reg: WriteReg, value: u32) {
    assert!(
        value & !reg.allowed() == 0,
        "{value:#x} sets reserved bits of {reg:?}"
    );
    if X2APIC.load(Relaxed) {
        // SAFETY: x2APIC mode is on, so the CPU has these MSRs. All of
        // `WriteReg` can be written, and `value` sets no reserved bit (checked
        // above). They change only which interrupts this CPU takes, and when.
        unsafe { wrmsr(x2apic_msr(reg as u32), u64::from(value)) };
    } else {
        mmio_write(LAPIC_VIRT.load(Relaxed) + reg as u64, value);
    }
}

fn ioapic_read(virt: u64, index: u32) -> u32 {
    mmio_write(virt, index);
    mmio_read(virt + 0x10)
}

fn ioapic_write(virt: u64, index: u32, value: u32) {
    mmio_write(virt, index);
    mmio_write(virt + 0x10, value);
}

/// The ports of the 8259 interrupt controllers.
#[derive(Clone, Copy, Debug)]
#[repr(u16)]
enum Pic {
    MasterCommand = 0x20,
    MasterData = 0x21,
    SlaveCommand = 0xA0,
    SlaveData = 0xA1,
}

impl Pic {
    #[allow(unsafe_code)]
    fn write(self, value: u8) {
        // SAFETY: the 8259s only pass on interrupts, and never access memory.
        unsafe { outb(self as u16, value) }
    }

    #[allow(unsafe_code)]
    fn read(self) -> u8 {
        // SAFETY: as in `write`.
        unsafe { inb(self as u16) }
    }
}

/// Remap the 8259 pair to 0x20–0x2F and mask every line.
fn disable_pic() {
    // ICW1: edge, cascade, ICW4 follows.
    Pic::MasterCommand.write(0x11);
    Pic::SlaveCommand.write(0x11);
    // ICW2: vector bases.
    Pic::MasterData.write(PIC_BASE);
    Pic::SlaveData.write(PIC_BASE + 8);
    // ICW3: slave on IRQ 2.
    Pic::MasterData.write(0x04);
    Pic::SlaveData.write(0x02);
    // ICW4: 8086 mode.
    Pic::MasterData.write(0x01);
    Pic::SlaveData.write(0x01);
    // OCW1: mask all.
    Pic::MasterData.write(0xFF);
    Pic::SlaveData.write(0xFF);
}

/// What [`init`] set up, for the boot log.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Summary {
    pub(crate) x2apic: bool,
    pub(crate) id: u32,
    pub(crate) version: u32,
    pub(crate) io_apics: u8,
    pub(crate) pins: u32,
}

/// Mask the 8259s, enable the local APIC and mask every I/O APIC pin.
/// Called once at boot with interrupts masked.
#[allow(unsafe_code)]
pub(crate) fn init(madt: &ApicInfo) -> Result<Summary, &'static str> {
    let leaf1 = __cpuid(1);
    if leaf1.edx & (1 << 9) == 0 {
        return Err("CPU has no local APIC");
    }
    // Disable the PIC even when the MADT says there is none: writing to
    // absent ports does nothing.
    disable_pic();
    let _ = Pic::MasterData.read();

    let x2 = leaf1.ecx & (1 << 21) != 0;
    // SAFETY: a CPU with a local APIC (checked above) has this MSR. Reading it
    // has no side effects.
    let base = unsafe { rdmsr(MSR_APIC_BASE) };
    let base_phys = base & 0x000F_FFFF_FFFF_F000;
    if !x2 && base_phys != madt.local_apic_phys {
        return Err("APIC base MSR and MADT disagree on the local APIC address");
    }
    // SAFETY: turns on the APIC where it already is; the address bits are
    // those just read.
    unsafe { wrmsr(MSR_APIC_BASE, base | APIC_BASE_ENABLE) };
    if x2 {
        // SAFETY: as above, and CPUID reports x2APIC. Going there from xAPIC
        // mode, or staying in it, is allowed.
        unsafe { wrmsr(MSR_APIC_BASE, base | APIC_BASE_ENABLE | APIC_BASE_X2) };
    } else {
        LAPIC_VIRT.store(devmap::map(base_phys, 4096)?, Relaxed);
    }
    X2APIC.store(x2, Relaxed);

    lapic_write(WriteReg::Tpr, 0);
    lapic_write(WriteReg::LvtTimer, LVT_MASKED | u32::from(TIMER_VECTOR));
    lapic_write(WriteReg::LvtLint0, LVT_MASKED);
    lapic_write(WriteReg::LvtLint1, LVT_MASKED);
    lapic_write(WriteReg::LvtError, u32::from(ERROR_VECTOR));
    // Writing the ESR latches the current errors; this clears them.
    lapic_write(WriteReg::Esr, 0);
    lapic_write(WriteReg::Esr, 0);
    lapic_write(WriteReg::Spurious, 0x100 | u32::from(SPURIOUS_VECTOR));
    lapic_write(WriteReg::Eoi, 0);

    let mut pins = 0;
    for (i, a) in madt.io_apics().iter().enumerate() {
        let virt = devmap::map(u64::from(a.phys), 4096)?;
        let n = ((ioapic_read(virt, 1) >> 16) & 0xFF) + 1;
        for pin in 0..n {
            ioapic_write(virt, 0x10 + 2 * pin, LVT_MASKED);
            ioapic_write(virt, 0x11 + 2 * pin, 0);
        }
        IOAPIC_VIRT[i].store(virt, Relaxed);
        IOAPIC_GSI_BASE[i].store(a.gsi_base, Relaxed);
        IOAPIC_PINS[i].store(n, Relaxed);
        pins += n;
    }
    IOAPIC_COUNT.store(madt.io_apics().len() as u8, Relaxed);
    for irq in 0..16u8 {
        let o = madt.isa_irq(irq);
        let low = o.polarity == Polarity::ActiveLow;
        let level = o.trigger == Trigger::Level;
        ISA_ROUTE[usize::from(irq)].store(
            u64::from(o.gsi) | u64::from(low) << 32 | u64::from(level) << 33,
            Relaxed,
        );
    }
    READY.store(true, Relaxed);
    Ok(Summary {
        x2apic: x2,
        id: id(),
        version: lapic_read(ReadReg::Version) & 0xFF,
        io_apics: madt.io_apics().len() as u8,
        pins,
    })
}

/// Whether [`init`] succeeded.
pub(crate) fn ready() -> bool {
    READY.load(Relaxed)
}

/// This CPU's local APIC ID.
pub(crate) fn id() -> u32 {
    let raw = lapic_read(ReadReg::Id);
    if X2APIC.load(Relaxed) { raw } else { raw >> 24 }
}

/// Signal end of interrupt to the local APIC.
pub(crate) fn eoi() {
    lapic_write(WriteReg::Eoi, 0);
}

/// The I/O APIC register window and pin for `gsi`.
fn pin_for(gsi: u32) -> Option<(u64, u32)> {
    (0..usize::from(IOAPIC_COUNT.load(Relaxed))).find_map(|i| {
        let base = IOAPIC_GSI_BASE[i].load(Relaxed);
        let pins = IOAPIC_PINS[i].load(Relaxed);
        (gsi >= base && gsi - base < pins).then(|| (IOAPIC_VIRT[i].load(Relaxed), gsi - base))
    })
}

/// Route ISA IRQ `irq` to vector `ISA_BASE + irq` on this CPU, with the
/// MADT's polarity and trigger mode, and unmask it. Returns the GSI.
pub(crate) fn route_isa(irq: u8) -> Result<u32, &'static str> {
    if !ready() || irq >= 16 {
        return Err("no I/O APIC route");
    }
    let r = ISA_ROUTE[usize::from(irq)].load(Relaxed);
    let gsi = r as u32;
    let (virt, pin) = pin_for(gsi).ok_or("no I/O APIC has that GSI")?;
    let low =
        u32::from(ISA_BASE + irq) | (((r >> 32) & 1) as u32) << 13 | (((r >> 33) & 1) as u32) << 15;
    // Destination first, then the unmasked low half.
    ioapic_write(virt, 0x11 + 2 * pin, (id() & 0xFF) << 24);
    ioapic_write(virt, 0x10 + 2 * pin, low);
    Ok(gsi)
}

/// Mask ISA IRQ `irq` again.
pub(crate) fn mask_isa(irq: u8) {
    if irq >= 16 {
        return;
    }
    let gsi = ISA_ROUTE[usize::from(irq)].load(Relaxed) as u32;
    if let Some((virt, pin)) = pin_for(gsi) {
        let low = ioapic_read(virt, 0x10 + 2 * pin);
        ioapic_write(virt, 0x10 + 2 * pin, low | LVT_MASKED);
    }
}

/// Start the timer counting down from `count` (divide by 16), masked: for
/// calibration, read [`timer_current`] later.
pub(crate) fn timer_start_masked(count: u32) {
    lapic_write(WriteReg::TimerDivide, DIVIDE_16);
    lapic_write(WriteReg::LvtTimer, LVT_MASKED | u32::from(TIMER_VECTOR));
    lapic_write(WriteReg::TimerInitial, count);
}

/// The timer's current count.
pub(crate) fn timer_current() -> u32 {
    lapic_read(ReadReg::TimerCurrent)
}

/// Fire [`TIMER_VECTOR`] every `count` timer ticks (divide by 16).
pub(crate) fn timer_periodic(count: u32) {
    lapic_write(WriteReg::TimerDivide, DIVIDE_16);
    lapic_write(WriteReg::LvtTimer, LVT_PERIODIC | u32::from(TIMER_VECTOR));
    lapic_write(WriteReg::TimerInitial, count);
}

/// Stop the timer and mask its LVT entry.
pub(crate) fn timer_stop() {
    lapic_write(WriteReg::LvtTimer, LVT_MASKED | u32::from(TIMER_VECTOR));
    lapic_write(WriteReg::TimerInitial, 0);
}
