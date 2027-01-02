//! Interrupt dispatch (KOS-206): count every interrupt by vector,
//! acknowledge the device, and signal end of interrupt.
//!
//! Handlers run with interrupts masked (the IDT holds interrupt gates) on
//! the interrupted stack, and must not print: `kprintln!` polls the UART
//! the interrupted code may be in the middle of using.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::apic::{self, ISA_BASE, PIC_BASE, SPURIOUS_VECTOR};
use crate::{sched, serial};

/// ISA IRQ of COM1.
pub(crate) const COM1_IRQ: u8 = 4;

static COUNTS: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];

/// Interrupts taken on `vector` so far.
#[cfg(feature = "qemu-test")]
pub(crate) fn count(vector: u8) -> u64 {
    COUNTS[usize::from(vector)].load(Relaxed)
}

/// Called by the common stub for vectors 32 to 255.
pub(crate) fn handle(vector: u8) {
    COUNTS[usize::from(vector)].fetch_add(1, Relaxed);
    match vector {
        // Raised by software in one test, so there is nothing to acknowledge.
        #[cfg(feature = "qemu-test")]
        crate::ktest::HANDLER_VECTOR => crate::ktest::in_handler(),
        // Spurious interrupts from the masked 8259s and from the local
        // APIC take no end of interrupt.
        v if (PIC_BASE..PIC_BASE + 16).contains(&v) => {}
        SPURIOUS_VECTOR => {}
        v if v == ISA_BASE + COM1_IRQ => {
            serial::ack_interrupt();
            apic::eoi();
        }
        apic::TIMER_VECTOR => {
            sched::tick();
            apic::eoi();
        }
        _ => apic::eoi(),
    }
}

/// Enable interrupts on this CPU.
#[allow(unsafe_code)]
pub(crate) fn enable() {
    // SAFETY: the IDT has a gate for every vector, so any interrupt that
    // arrives is handled. No `nomem`: a compiler barrier, so accesses made
    // with interrupts masked cannot move after it.
    unsafe { core::arch::asm!("sti", options(nostack)) };
}

/// Mask interrupts on this CPU.
#[allow(unsafe_code)]
pub(crate) fn disable() {
    // SAFETY: masking interrupts cannot break any invariant. No `nomem`: a
    // compiler barrier, so accesses that need interrupts masked cannot move
    // before it.
    unsafe { core::arch::asm!("cli", options(nostack)) };
}

/// Wait for the next interrupt.
#[allow(unsafe_code)]
pub(crate) fn wait() {
    // SAFETY: `sti; hlt` takes the interrupt that ends the halt (the `sti`
    // shadow covers the `hlt`), and leaves interrupts enabled. No `nomem`:
    // the handler writes memory, which the caller may read next.
    unsafe { core::arch::asm!("sti", "hlt", options(nostack)) };
}
