//! The unsafe floor: the `syscall` instruction, the entry point, the IPC
//! buffer and the panic handler.

use core::ptr::NonNull;

use fzkml_abi::{Error, IpcBuffer, Syscall};

/// Make a system call (ADR 0008, "Syscall convention").
///
/// # Safety
///
/// The kernel protects itself and other processes from any arguments. The
/// caller makes sure that this call, with these ones, leaves the memory and
/// the threads of this process as Rust assumes them to be.
#[allow(unsafe_code)]
pub(crate) unsafe fn syscall(call: Syscall, args: [u64; 6]) -> Result<[u64; 4], Error> {
    let status: u64;
    let [mut r0, mut r1, mut r2, mut r3, a4, a5] = args;
    // Reads and writes the registers listed, and memory as the call does. RCX
    // and R11 are lost to the instruction itself.
    // SAFETY: as the caller promises.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") call.code() => status,
            inlateout("rdi") r0,
            inlateout("rsi") r1,
            inlateout("rdx") r2,
            inlateout("r10") r3,
            inlateout("r8") a4 => _,
            inlateout("r9") a5 => _,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    match Error::from_code(status) {
        Some(Error::Ok) => Ok([r0, r1, r2, r3]),
        Some(e) => Err(e),
        // Not a status of this ABI version.
        None => Err(Error::InvalidSyscall),
    }
}

/// The IPC buffer of the thread that holds this. The kernel writes it during
/// IPC calls, so no reference to it lives across one.
#[derive(Debug)]
pub(crate) struct Buffer(NonNull<IpcBuffer>);

impl Buffer {
    /// # Safety
    ///
    /// `at` is the calling thread's IPC buffer: mapped for reading and writing
    /// for as long as the thread runs, and used by nothing else. The result
    /// stays with this thread.
    #[allow(unsafe_code)]
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) unsafe fn new(at: NonNull<IpcBuffer>) -> Buffer {
        Buffer(at)
    }

    #[allow(unsafe_code)]
    pub(crate) fn with<R>(&mut self, f: impl FnOnce(&mut IpcBuffer) -> R) -> R {
        // SAFETY: `new`'s caller promised the memory is valid and only used
        // through this value, which is borrowed for as long as the reference
        // lives. `f` cannot make an IPC call: that needs the same value.
        f(unsafe { self.0.as_mut() })
    }
}

#[cfg(target_os = "none")]
mod entry {
    use core::ptr::NonNull;

    use fzkml_abi::{IpcBuffer, ObjectType, Right, START_FLAG_INIT, StartInfoHeader};

    use super::Buffer;
    use crate::ipc::Ipc;
    use crate::log::Log;
    use crate::memory::Memory;
    use crate::spawn::{self, Spawner};
    use crate::start::{Stack, StartError, StartInfo, total_size};
    use crate::{BAD_START_STATUS, Context, Main, PANIC_STATUS, slots, sys};

    // Both sides are Rust, built by the same compiler: `service!` gives the
    // static this type, and `user.ld` checks that there is one of its size.
    #[allow(unsafe_code, improper_ctypes)]
    unsafe extern "C" {
        /// Where `user.ld` puts the one static `service!` defines.
        static __fzkml_service: Main;
    }

    /// The first instruction of the process (ADR 0008, "Machine state at user
    /// entry"): the stack is as after a call.
    ///
    /// # Safety
    ///
    /// Only the kernel starts the first thread here, once, with the address of
    /// StartInfo in RDI.
    #[allow(unsafe_code)]
    #[unsafe(no_mangle)]
    unsafe extern "sysv64" fn _start(start: *const StartInfoHeader) -> ! {
        // SAFETY: passed on.
        let start = unsafe { read_start(start) };
        let status = match start {
            Ok(start) => run(start),
            Err(_) => BAD_START_STATUS,
        };
        sys::proc_exit(status)
    }

    /// # Safety
    ///
    /// `start` is null or a StartInfo area: mapped, read-only and unchanging
    /// for as long as the process runs, as long as its header says.
    #[allow(unsafe_code)]
    unsafe fn read_start(start: *const StartInfoHeader) -> Result<StartInfo<'static>, StartError> {
        if !start.is_aligned() {
            return Err(StartError::Address);
        }
        // SAFETY: aligned, and a header is readable there, or it is null.
        let header = unsafe { start.as_ref() }.ok_or(StartError::Address)?;
        let len = total_size(header)?;
        // SAFETY: the area is that long, by the caller's promise.
        let bytes = unsafe { core::slice::from_raw_parts(start.cast::<u8>(), len) };
        StartInfo::parse(bytes)
    }

    #[allow(unsafe_code)]
    fn run(start: StartInfo<'static>) -> u64 {
        let at = start.header().ipc_buffer_virt as *mut IpcBuffer;
        let at = NonNull::new(at).expect("checked by parse");
        // SAFETY: the creator maps it there for the first thread, which is
        // this one, and `run` is called once.
        let buffer = unsafe { Buffer::new(at) };
        let log = start
            .caps()
            .iter()
            .find(|c| c.slot == slots::LOG.0)
            .filter(|c| c.object_type == ObjectType::KernelLog.code())
            .filter(|c| c.rights & Right::Write.bit() != 0)
            .map(|_| slots::LOG);
        let init = start.header().flags & START_FLAG_INIT != 0;
        // SAFETY: a creator sets this flag for `init` only, whose slot 16 has
        // the initramfs. ADR 0008: nobody gets `WRITE` for it.
        let initramfs = init.then(|| unsafe { spawn::map_archive() });
        // SAFETY: `user.ld` puts one static there, `service!`'s, which is a
        // `Main`, and refuses to link without it.
        let main = unsafe { __fzkml_service };
        main(Context {
            start,
            ipc: Ipc::new(buffer),
            log: Log::new(log),
            stack: Stack::of(start.header()),
            memory: Memory::new(start.caps()),
            spawner: Spawner::new(),
            initramfs: initramfs.and_then(Result::ok),
        })
    }

    /// Say why, if this process may log, and end with a status that tells the
    /// supervisor: it arrives there in the kernel's EXIT report.
    #[panic_handler]
    fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
        // Without the capability this fails, and nothing is written.
        Log::new(Some(slots::LOG)).record(format_args!("panic: {info}"));
        sys::proc_exit(PANIC_STATUS)
    }
}
