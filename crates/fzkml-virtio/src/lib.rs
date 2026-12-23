//! VirtIO over PCI (KOS-404, KOS-502): the modern transport, the split queue and the
//! block and network devices, as VirtIO 1.2 describes them.
//!
//! The driver reaches its device and its DMA memory only through
//! [`Platform`], so the same code runs against QEMU's device from a host test
//! and, later, in a user-space driver process.
//!
//! **The device is not trusted to be correct.** Every index, identifier and
//! length it writes is checked before use, every wait is bounded, and after
//! the first answer that makes no sense the device is not used again. That
//! protects the driver process only: without an IOMMU, a device that is told
//! an address, or invents one, can still reach all of memory (ADR 0009).
#![no_std]

pub mod block;
pub mod fuzz;
pub mod fuzz_net;
pub mod net;
pub mod queue;
pub mod transport;

/// What a driver process has: its device's registers, one DMA buffer, and
/// time.
///
/// Offsets are always inside the BAR as measured, and inside the buffer; an
/// implementation may panic on any other.
pub trait Platform {
    /// Read a register of 1, 2 or 4 bytes. A device that is gone reads as all
    /// ones on real hardware.
    fn read(&mut self, bar: u8, offset: u64, bytes: u8) -> u32;
    /// Write a register of 1, 2 or 4 bytes. Everything written to the DMA
    /// buffer before is visible to the device first.
    fn write(&mut self, bar: u8, offset: u64, bytes: u8, value: u32);

    /// The buffer's address as the device sees it. At least 16-aligned.
    fn dma_address(&self) -> u64;
    fn dma_len(&self) -> usize;
    fn dma_read(&mut self, offset: usize, out: &mut [u8]);
    fn dma_write(&mut self, offset: usize, bytes: &[u8]);
    /// Read an index the device publishes, with acquire ordering: what the
    /// device wrote before it is visible to every later `dma_read`.
    fn dma_load(&mut self, offset: usize) -> u16;
    /// Publish an index to the device, with release ordering: every earlier
    /// `dma_write` is visible to the device before it.
    fn dma_store(&mut self, offset: usize, value: u16);

    /// Let some time pass, or wait for the device's interrupt if the driver
    /// was started with one. It may return early: whatever is waited for is
    /// looked at again. `attempt` counts from 0 for each thing waited for;
    /// `false` means that its time is up.
    fn wait(&mut self, attempt: u32) -> bool;
}

/// Why a device could not be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Reading its configuration space failed.
    Pci(fzkml_pci::Error),
    /// A VirtIO structure is missing, too short or outside its BAR.
    Structure,
    /// The device did not reset in time.
    Reset,
    /// It is older than VirtIO 1.0, or refused the features asked for.
    Features,
    /// A queue is missing or too small, or the DMA buffer is.
    Queue,
    /// The device does not take the interrupt vector.
    Interrupt,
    /// Its configuration holds a value that makes no sense, or never settles.
    Configuration,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Pci(e) => write!(f, "PCI: {e}"),
            Error::Structure => write!(f, "a VirtIO structure is missing or not valid"),
            Error::Reset => write!(f, "the device does not reset"),
            Error::Features => write!(f, "the device does not accept the features needed"),
            Error::Queue => write!(f, "no queue of the size needed"),
            Error::Interrupt => write!(f, "the device does not take the interrupt vector"),
            Error::Configuration => write!(f, "the device configuration is not valid"),
        }
    }
}
