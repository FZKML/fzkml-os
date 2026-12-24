//! The first process, for the kernel's tests (KOS-308). It checks what ADR
//! 0008 promises `init` and exits with 42, or with the number of the check
//! that failed. With `init=<what>` on the kernel command line it then does
//! something that must fault instead.
#![no_std]
#![no_main]

use core::arch::{asm, naked_asm};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_abi::{
    ABI_VERSION, CapEntry, EntropyState, Error, ObjectType, Right, START_FLAG_ENTROPY_TEST,
    START_FLAG_INIT, START_MAGIC, StartInfoHeader, Syscall, slot,
};

/// The first 32 bytes of the test configuration (KOS-311), as Python's `hmac`
/// has them too.
const TEST_OUTPUT: [u8; 32] = [
    0xea, 0x41, 0xf6, 0x13, 0xc0, 0x7b, 0xb6, 0x18, 0xdd, 0xfe, 0x4a, 0x7e, 0x63, 0xed, 0xa8, 0x93,
    0x6c, 0xb4, 0x5b, 0x0c, 0xce, 0xa8, 0x3d, 0xd7, 0xd2, 0xae, 0xd9, 0x8a, 0x12, 0x42, 0x4d, 0xe7,
];

/// In `.data` and `.bss`.
static DATA: AtomicU64 = AtomicU64::new(0x1234_5678);
static ZEROED: [AtomicU64; 1024] = [const { AtomicU64::new(0) }; 1024];

/// Hand over the registers at entry: RDI, RSP, and all others joined.
#[allow(unsafe_code)]
// SAFETY: the only symbol of this name.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "sysv64" fn _start() -> ! {
    naked_asm!(
        "or rax, rbx",
        "or rax, rcx",
        "or rax, rdx",
        "or rax, rsi",
        "or rax, rbp",
        "or rax, r8",
        "or rax, r9",
        "or rax, r10",
        "or rax, r11",
        "or rax, r12",
        "or rax, r13",
        "or rax, r14",
        "or rax, r15",
        "mov rdx, rax",
        "mov rsi, rsp",
        "jmp {main}",
        main = sym main,
    )
}

/// A system call: the status, and the results.
#[allow(unsafe_code)]
fn call(nr: Syscall, a: [u64; 6]) -> (u64, [u64; 4]) {
    let mut status = nr.code();
    let mut r = [a[0], a[1], a[2], a[3]];
    // SAFETY: as ADR 0008 says, it changes only these registers. What it does
    // to this process's memory, `main` answers for.
    unsafe {
        asm!(
            "syscall",
            inout("rax") status,
            inout("rdi") r[0],
            inout("rsi") r[1],
            inout("rdx") r[2],
            inout("r10") r[3],
            in("r8") a[4],
            in("r9") a[5],
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    (status, r)
}

fn exit(status: u64) -> ! {
    call(Syscall::ProcExit, [status, 0, 0, 0, 0, 0]);
    loop {
        core::hint::spin_loop();
    }
}

fn entropy_state() -> EntropyState {
    let (status, r) = call(Syscall::EntropyStatus, [0; 6]);
    match EntropyState::from_code(r[0]) {
        Some(state) if status == 0 => state,
        _ => exit(98),
    }
}

/// What `entropy_get` returned, and what it left in the buffer.
fn entropy_get() -> (u64, [u8; 32]) {
    let mut out = [0xAA; 32];
    let at = (&raw mut out) as u64;
    let status = call(Syscall::EntropyGet, [at, 32, 0, 0, 0, 0]).0;
    (status, out)
}

/// Exit with `number` unless `ok`.
fn check(number: u64, ok: bool) {
    if !ok {
        exit(number);
    }
}

#[allow(unsafe_code)]
fn word(at: u64) -> u64 {
    // SAFETY: the callers name aligned memory that is mapped for reading,
    // or mean to fault.
    unsafe { (at as *const u64).read_volatile() }
}

/// Write where that must fault.
#[allow(unsafe_code)]
fn overwrite(at: u64) {
    // SAFETY: if it does not fault, the test has failed, and all that follows
    // is to exit and say so.
    unsafe { (at as *mut u64).write_volatile(0) };
}

#[allow(unsafe_code)]
extern "sysv64" fn main(start: *const StartInfoHeader, rsp: u64, others: u64) -> ! {
    check(1, others == 0);
    check(2, rsp % 16 == 8 && word(rsp) == 0);
    // SAFETY: the kernel says that StartInfo is here, and nothing changes it.
    let h = unsafe { &*start };
    check(3, h.magic == START_MAGIC && h.abi_version == ABI_VERSION);
    let entropy = entropy_state();
    let test = entropy == EntropyState::TestDeterministic;
    let flags = START_FLAG_INIT | if test { START_FLAG_ENTROPY_TEST } else { 0 };
    check(4, h.flags == flags);
    check(
        5,
        h.stack_virt + h.stack_size == rsp + 8 && h.stack_size == 64 << 10,
    );
    // The whole stack is there.
    check(6, word(h.stack_virt) == 0);
    check(
        7,
        h.caps_off == 64
            && h.args_off == 64 + 32 * h.caps_count
            && h.total_size == h.args_off + h.args_len,
    );
    check(8, DATA.fetch_add(1, Relaxed) == 0x1234_5678);
    check(9, ZEROED.iter().all(|w| w.load(Relaxed) == 0));
    ZEROED[1023].store(1, Relaxed);

    let bytes = start.cast::<u8>();
    // SAFETY: inside StartInfo, as checked in 7; aligned to 8.
    let caps = unsafe {
        core::slice::from_raw_parts(
            bytes.wrapping_add(h.caps_off as usize).cast::<CapEntry>(),
            h.caps_count as usize,
        )
    };
    // Every slot holds what the entries say, and nothing if they do not.
    let mut region = 0;
    for slot in 0..h.table_slots {
        let (status, r) = call(Syscall::CapIdentify, [slot.into(), 0, 0, 0, 0, 0]);
        let entry = caps.iter().find(|c| c.slot == slot);
        let same = match entry {
            Some(c) => status == 0 && r[0] == c.object_type.into() && r[1] == c.rights.into(),
            None => status == Error::EmptySlot.code(),
        };
        check(1000 + u64::from(slot), same);
        if slot == slot::FIRST_DESCRIBED {
            region = r[3];
        }
    }
    // ADR 0008, "What `init` receives from the kernel".
    let [read, write, copy] = [Right::Read, Right::Write, Right::Copy].map(Right::bit);
    let [create, control] = [Right::Create, Right::Control].map(Right::bit);
    let expected = [
        (slot::PROCESS, ObjectType::Process, create | copy),
        (
            slot::ADDRESS_SPACE,
            ObjectType::AddressSpace,
            control | copy,
        ),
        (slot::THREAD, ObjectType::Thread, control | copy),
        (slot::LOG, ObjectType::KernelLog, read | write | copy),
        (slot::FIRST_DESCRIBED, ObjectType::MemoryRegion, read | copy),
    ];
    check(
        10,
        caps.iter()
            .map(|c| (c.slot, c.object_type, c.rights))
            .eq(expected.map(|(s, t, r)| (s, t as u32, r))),
    );
    let past = call(Syscall::CapIdentify, [h.table_slots.into(), 0, 0, 0, 0, 0]);
    check(11, past.0 == Error::InvalidSlot.code());

    // The initramfs, to be read only.
    let at = 0x1000_0000;
    let map = |access: u32| {
        let a = [
            slot::ADDRESS_SPACE.into(),
            slot::FIRST_DESCRIBED.into(),
            at,
            0,
            region,
            access.into(),
        ];
        call(Syscall::AsMap, a).0
    };
    check(12, map(read | write) == Error::InsufficientRights.code());
    check(13, map(read) == 0);
    // SAFETY: just mapped, `region` pages of it, and nobody writes to them.
    let archive = unsafe { core::slice::from_raw_parts(at as *const u8, region as usize * 4096) };
    // This also takes what follows the archive in its last page, which must
    // be zeros and not what the loader left there.
    let files = fzkml_cpio::parse(archive);
    check(14, files.is_ok_and(|a| a.get("init").is_some()));
    // It can pay for memory of its own.
    let own = 17;
    let kind = ObjectType::MemoryRegion as u64;
    let made = call(
        Syscall::ObjCreate,
        [slot::PROCESS.into(), kind, own, 256, 0, 0],
    );
    check(15, made.0 == 0);

    // SAFETY: inside StartInfo, as checked in 7.
    let args = unsafe {
        core::slice::from_raw_parts(bytes.wrapping_add(h.args_off as usize), h.args_len as usize)
    };
    let wants = |what: &[u8]| args.windows(what.len()).any(|w| w == what);
    let random = [entropy_get(), entropy_get()];
    let ok = match entropy {
        EntropyState::Ready => {
            random.iter().all(|r| r.0 == 0 && r.1 != [0xAA; 32]) && random[0].1 != random[1].1
        }
        // The first that anybody asked for.
        EntropyState::TestDeterministic => random[0] == (0, TEST_OUTPUT),
        // Nothing, rather than something weak.
        EntropyState::NotReady | EntropyState::Unavailable => {
            random == [(Error::NotReady.code(), [0xAA; 32]); 2]
        }
    };
    check(16, ok && entropy_state() == entropy);
    if wants(b"init=entropy") {
        // For long enough that timer interrupts come during calls: together
        // they need the most of the kernel's stack.
        for _ in 0..500 {
            check(17, entropy_get().0 == random[0].0);
        }
        exit(200 + entropy.code());
    } else if wants(b"init=null") {
        word(0);
    } else if wants(b"init=guard") {
        word(h.stack_virt - 8);
    } else if wants(b"init=start") {
        overwrite(start as u64);
    } else if wants(b"init=text") {
        overwrite(_start as *const () as u64);
    }
    exit(42)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    exit(99)
}
