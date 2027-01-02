//! A polled 16550 UART on COM1, the kernel log and `kprintln!`, which never
//! allocates.
//!
//! The loader may have initialised COM1; the kernel reprograms it anyway
//! (ADR 0003, "Machine state at entry"): 115200 baud, 8 data bits, no
//! parity, one stop bit, FIFOs on, interrupts off.

use core::fmt::Write as _;

use fzkml_klog::{PastEnd, Ring, User};
use fzkml_sync::{SpinLock, SpinLockGuard};

use crate::arch::{inb, outb};
use crate::{fb, kprintln, sched};

/// The registers of COM1. Some ports are another register when read, or while
/// DLAB is set.
#[derive(Clone, Copy, Debug)]
#[repr(u16)]
enum Uart {
    /// Data; with DLAB, the divisor's low byte.
    Data = 0x3F8,
    /// Interrupt enable; with DLAB, the divisor's high byte.
    IntEnable = 0x3F9,
    /// Written: FIFO control. Read: interrupt identification.
    FifoCtrlOrIntId = 0x3FA,
    LineCtrl = 0x3FB,
    ModemCtrl = 0x3FC,
    LineStatus = 0x3FD,
}

impl Uart {
    #[allow(unsafe_code)]
    fn write(self, value: u8) {
        // SAFETY: a 16550 sends and receives bytes and raises an IRQ. It
        // never accesses memory, whatever is written to it.
        unsafe { outb(self as u16, value) }
    }

    #[allow(unsafe_code)]
    fn read(self) -> u8 {
        // SAFETY: as in `write`. A read clears at most a received byte, an
        // error or an interrupt of the UART.
        unsafe { inb(self as u16) }
    }
}

const LSR_THR_EMPTY: u8 = 1 << 5;
/// Give up on a byte after this many polls, so a missing UART cannot hang
/// the kernel before it reports anything else.
const MAX_POLLS: u32 = 100_000;

/// Program COM1. Safe to call more than once.
pub(crate) fn init() {
    Uart::IntEnable.write(0x00); // no UART interrupts
    Uart::LineCtrl.write(0x80); // DLAB on
    Uart::Data.write(0x01); // divisor low: 115200 baud
    Uart::IntEnable.write(0x00); // divisor high
    Uart::LineCtrl.write(0x03); // DLAB off; 8N1
    Uart::FifoCtrlOrIntId.write(0xC7); // FIFOs on and cleared, 14-byte threshold
    Uart::ModemCtrl.write(0x03); // DTR, RTS
}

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
    Uart::ModemCtrl.write(0x03 | MCR_OUT2);
    Uart::IntEnable.write(IER_THR_EMPTY);
}

/// Acknowledge a COM1 interrupt and turn UART interrupts off again.
pub(crate) fn ack_interrupt() {
    let _ = Uart::FifoCtrlOrIntId.read();
    Uart::IntEnable.write(0);
}

fn write_byte(b: u8) {
    let mut polls = 0;
    while Uart::LineStatus.read() & LSR_THR_EMPTY == 0 && polls < MAX_POLLS {
        core::hint::spin_loop();
        polls += 1;
    }
    Uart::Data.write(b);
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
/// The kernel log (ADR 0008). Held while a line is printed.
static LINE: SpinLock<Ring> = SpinLock::new(Ring::new());

/// Where a line goes: to COM1, to the framebuffer console once it is on
/// (KOS-108), and into the log.
pub(crate) struct Line {
    /// Keeps the line in one piece: the thread that prints it is not
    /// preempted while it holds this. `None` when the lock is taken, which
    /// on one CPU means a handler or a panic interrupted a line. It prints
    /// all the same, but not into the log.
    log: Option<SpinLockGuard<'static, Ring>>,
}

pub(crate) fn line() -> Line {
    let log = LINE.try_lock();
    if log.is_none() {
        // The interrupted line may be a program's. What follows is the
        // kernel's, and must not look like the rest of it.
        let _ = Serial.write_str("\n");
        if fb::active() {
            let _ = fb::Console.write_str("\n");
        }
    }
    Line { log }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let _ = Serial.write_str(s);
        if fb::active() {
            let _ = fb::Console.write_str(s);
        }
        match &mut self.log {
            Some(log) => log.write_str(s),
            None => Ok(()),
        }
    }
}

/// Print a program's record (`log_write`).
pub(crate) fn log_write(record: &[u8]) {
    kprintln!("{}", User(record));
    // An interrupt during the line could not switch. Without this, a program
    // that logs without a pause is preempted only if one comes between two
    // records.
    sched::resched();
}

/// Copy the log at `cursor` into `out` (`log_read`).
pub(crate) fn log_read(cursor: u64, out: &mut [u8]) -> Result<(usize, u64), PastEnd> {
    let read = LINE.lock().read(cursor, out);
    sched::resched(); // as in `log_write`
    read
}

/// Print a line to COM1, the framebuffer console and the kernel log. Never
/// allocates; formatting errors are ignored. The format is a literal and each
/// argument an expression: the unsafe audit refuses `tt` fragments
/// (docs/UNSAFE-POLICY.md), so named arguments (`x = 1`) are not taken;
/// capture the variable in the string instead (`{x}`).
#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::kprintln!("")
    };
    ($fmt:literal $(, $arg:expr)* $(,)?) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::serial::line(), $fmt $(, $arg)*);
    }};
}
