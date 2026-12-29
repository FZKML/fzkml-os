//! A polled 16550 UART on COM1 and `kprintln!`, which never allocates.
//!
//! The loader may have initialised COM1; the kernel reprograms it anyway
//! (ADR 0003, "Machine state at entry"): 115200 baud, 8 data bits, no
//! parity, one stop bit, FIFOs on, interrupts off.

use fzkml_sync::{SpinLock, SpinLockGuard};

use crate::arch::{inb, outb};

const COM1: u16 = 0x3F8;
const DATA: u16 = COM1;
const INT_ENABLE: u16 = COM1 + 1;
const FIFO_CTRL: u16 = COM1 + 2;
const LINE_CTRL: u16 = COM1 + 3;
const MODEM_CTRL: u16 = COM1 + 4;
const LINE_STATUS: u16 = COM1 + 5;
const LSR_THR_EMPTY: u8 = 1 << 5;
/// Give up on a byte after this many polls, so a missing UART cannot hang
/// the kernel before it reports anything else.
const MAX_POLLS: u32 = 100_000;

/// Program COM1. Safe to call more than once.
pub(crate) fn init() {
    outb(INT_ENABLE, 0x00); // no UART interrupts
    outb(LINE_CTRL, 0x80); // DLAB on
    outb(DATA, 0x01); // divisor low: 115200 baud
    outb(INT_ENABLE, 0x00); // divisor high
    outb(LINE_CTRL, 0x03); // DLAB off; 8N1
    outb(FIFO_CTRL, 0xC7); // FIFOs on and cleared, 14-byte threshold
    outb(MODEM_CTRL, 0x03); // DTR, RTS
}

const INT_ID: u16 = COM1 + 2;
/// MCR OUT2: on PC hardware, gates the UART's interrupt line.
#[cfg(feature = "qemu-test")]
const MCR_OUT2: u8 = 1 << 3;
/// IER: transmitter holding register empty.
#[cfg(feature = "qemu-test")]
const IER_THR_EMPTY: u8 = 1 << 1;

/// Ask COM1 for a "transmitter empty" interrupt (KOS-206). The holding
/// register is empty when nothing is being sent, so the UART raises it at
/// once; [`ack_interrupt`] turns it off again.
#[cfg(feature = "qemu-test")]
pub(crate) fn request_tx_interrupt() {
    outb(MODEM_CTRL, 0x03 | MCR_OUT2);
    outb(INT_ENABLE, IER_THR_EMPTY);
}

/// Acknowledge a COM1 interrupt and turn UART interrupts off again.
pub(crate) fn ack_interrupt() {
    let _ = inb(INT_ID);
    outb(INT_ENABLE, 0);
}

fn write_byte(b: u8) {
    let mut polls = 0;
    while inb(LINE_STATUS) & LSR_THR_EMPTY == 0 && polls < MAX_POLLS {
        core::hint::spin_loop();
        polls += 1;
    }
    outb(DATA, b);
}

/// COM1 as a `core::fmt::Write` sink. `\n` is sent as `\r\n`.
#[derive(Debug)]
pub(crate) struct Serial;

impl core::fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                write_byte(b'\r');
            }
            write_byte(b);
        }
        Ok(())
    }
}

// lock-order: 90. The last one: anything may print while it holds a lock.
// Only ever tried, never waited for, so printing cannot deadlock.
static LINE: SpinLock<()> = SpinLock::new(());

/// Keeps a line in one piece: the thread that prints it is not preempted
/// while it holds this. `None` when the lock is taken, which on one CPU means
/// a handler interrupted a line; it prints all the same.
pub(crate) fn line() -> Option<SpinLockGuard<'static, ()>> {
    LINE.try_lock()
}

/// Print a line to COM1 and, once it is on, the framebuffer console
/// (KOS-108). Never allocates; formatting errors are ignored. The format is a
/// literal and each argument an expression: the unsafe audit refuses `tt`
/// fragments (docs/UNSAFE-POLICY.md), so named arguments (`x = 1`) are not
/// taken; capture the variable in the string instead (`{x}`).
#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::kprintln!("")
    };
    ($fmt:literal $(, $arg:expr)* $(,)?) => {{
        use core::fmt::Write as _;
        let _line = $crate::serial::line();
        let _ = writeln!($crate::serial::Serial, $fmt $(, $arg)*);
        if $crate::fb::active() {
            let _ = writeln!($crate::fb::Console, $fmt $(, $arg)*);
        }
    }};
}
