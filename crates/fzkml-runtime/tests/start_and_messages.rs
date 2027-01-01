//! StartInfo parsing and messages, against ADR 0008.
use fzkml_abi::{
    CapEntry, IpcBuffer, MAX_ARGS, MAX_CAPS, MAX_START_INFO, MAX_WORDS, MSG_FLAG_CALL,
    MSG_FLAG_KERNEL, ObjectType, Right, START_MAGIC, StartInfoHeader, TRANSFER_COPY, TRANSFER_MOVE,
};
use fzkml_runtime::Slot;
use fzkml_runtime::ipc::{Message, Report, TooLong, Transfer};
use fzkml_runtime::start::{StartError, StartInfo};
use zerocopy::{FromZeros, IntoBytes};

const ENTRY: CapEntry = CapEntry {
    slot: 16,
    object_type: ObjectType::Endpoint as u32,
    rights: Right::Send.bit(),
    role: 9,
    base: 0,
    length: 0,
};

fn header(caps: usize, args: usize) -> StartInfoHeader {
    StartInfoHeader {
        magic: START_MAGIC,
        abi_version: 0,
        total_size: (64 + 32 * caps + args) as u32,
        flags: 0,
        table_slots: 32,
        ipc_buffer_virt: 0x20_0000,
        stack_virt: 0x30_0000,
        stack_size: 0x1_0000,
        caps_off: 64,
        caps_count: caps as u32,
        args_off: (64 + 32 * caps) as u32,
        args_len: args as u32,
    }
}

/// Parse these parts, 8-aligned.
fn parse(h: StartInfoHeader, caps: &[CapEntry], args: &[u8]) -> Result<(), StartError> {
    let bytes = [h.as_bytes(), caps.as_bytes(), args].concat();
    let mut words = vec![0u64; bytes.len().div_ceil(8)];
    words.as_mut_bytes()[..bytes.len()].copy_from_slice(&bytes);
    let info = StartInfo::parse(&words.as_bytes()[..bytes.len()])?;
    assert_eq!(info.caps(), caps);
    assert_eq!(info.args(), args);
    Ok(())
}

#[test]
fn start_info_is_read() {
    let second = CapEntry {
        slot: 17,
        role: 4,
        ..ENTRY
    };
    let h = header(2, 5);
    assert_eq!(parse(h, &[ENTRY, second], b"hello"), Ok(()));
    let bytes = [h.as_bytes(), [ENTRY, second].as_bytes(), b"hello\0\0\0"].concat();
    let words: Vec<u64> = bytes
        .chunks(8)
        .map(|c| u64::from_ne_bytes(c.try_into().unwrap()))
        .collect();
    let info = StartInfo::parse(words.as_bytes()).unwrap();
    assert_eq!(info.find(ObjectType::Endpoint, 4), Some(Slot(17)));
    assert_eq!(info.find(ObjectType::Endpoint, 5), None);
    assert_eq!(info.find(ObjectType::KernelLog, 4), None);
    assert!(info.has(Slot(16)) && !info.has(Slot(18)));
}

#[test]
fn bad_start_info_is_refused() {
    type Change = fn(&mut StartInfoHeader);
    let cases: [(Change, StartError); 17] = [
        (|h| h.magic[7] = b'X', StartError::Magic),
        (|h| h.abi_version = 1, StartError::Version),
        (|h| h.total_size = 63, StartError::Size),
        (
            |h| h.total_size = MAX_START_INFO as u32 + 1,
            StartError::Size,
        ),
        (|h| h.total_size += 1, StartError::Truncated),
        (|h| h.flags = 4, StartError::Flags),
        (|h| h.ipc_buffer_virt = 0, StartError::Address),
        (|h| h.ipc_buffer_virt += 8, StartError::Address),
        (|h| h.stack_size = u64::MAX, StartError::Address),
        (|h| h.caps_off = 32, StartError::Entries),
        (|h| h.caps_off += 4, StartError::Entries),
        (|h| h.caps_count = u32::MAX, StartError::Entries),
        (|h| h.caps_off = u32::MAX, StartError::Entries),
        (|h| h.table_slots = 16, StartError::Entry),
        (|h| h.args_off = 0, StartError::Args),
        (|h| h.args_len += 1, StartError::Args),
        (|h| h.args_len = MAX_ARGS as u32 + 1, StartError::Args),
    ];
    for (i, (change, want)) in cases.into_iter().enumerate() {
        let mut h = header(1, 8);
        change(&mut h);
        assert_eq!(parse(h, &[ENTRY], b"8 bytes!"), Err(want), "case {i}");
    }
    let entries: [fn(&mut CapEntry); 4] = [
        |c| c.slot = 0,
        |c| c.object_type = 0,
        |c| c.object_type = 11,
        |c| c.rights = Right::Create.bit(),
    ];
    for change in entries {
        let mut c = ENTRY;
        change(&mut c);
        assert_eq!(parse(header(1, 0), &[c], b""), Err(StartError::Entry));
    }
    let twice = parse(header(2, 0), &[ENTRY, ENTRY], b"");
    assert_eq!(twice, Err(StartError::Entry));
    assert_eq!(
        StartInfo::parse(&[]).map(|_| ()),
        Err(StartError::Truncated)
    );
}

#[test]
fn messages_go_through_a_buffer() {
    let words: Vec<u64> = (0..MAX_WORDS as u64).collect();
    let mut m = Message::new(5, &words).unwrap();
    for (i, how) in [
        Transfer::Copy,
        Transfer::Move,
        Transfer::Copy,
        Transfer::Copy,
    ]
    .into_iter()
    .enumerate()
    {
        m.attach(Slot(20 + i as u32), how).unwrap();
    }
    assert_eq!(m.attach(Slot(1), Transfer::Copy), Err(TooLong));
    assert!(Message::new(5, &[0; MAX_WORDS + 1]).is_err());

    let mut b = IpcBuffer::new_zeroed();
    b.recv_slots = [7; MAX_CAPS];
    m.store(&mut b);
    assert_eq!((b.label, b.word_count, b.cap_count), (5, 64, 4));
    assert_eq!((b.caps[0].slot, b.caps[0].mode), (20, TRANSFER_COPY));
    assert_eq!(b.caps[1].mode, TRANSFER_MOVE);
    assert_eq!(b.recv_slots, [7; MAX_CAPS], "the offer stays");

    b.badge = 3;
    b.flags = MSG_FLAG_CALL;
    let got = Message::load(&b);
    assert_eq!((got.label(), got.words(), got.badge()), (5, &words[..], 3));
    assert!(got.wants_reply() && got.report().is_none());
    assert_eq!(got.caps().next(), Some(Slot(20)));

    // Counts the kernel never writes do not reach past the arrays.
    (b.word_count, b.cap_count) = (u32::MAX, u32::MAX);
    let got = Message::load(&b);
    assert_eq!(
        (got.words().len(), got.caps().count()),
        (MAX_WORDS, MAX_CAPS)
    );
}

#[test]
fn reports_only_come_from_the_kernel() {
    let mut b = IpcBuffer::new_zeroed();
    let mut read = |label, words: &[u64], flags| {
        Message::new(label, words).unwrap().store(&mut b);
        b.flags = flags;
        Message::load(&b).report()
    };
    let exit = Report::Exit {
        cause: fzkml_abi::ExitCause::Exited,
        status: 101,
    };
    assert_eq!(read(2, &[1, 101], MSG_FLAG_KERNEL), Some(exit));
    assert_eq!(read(2, &[1, 101], 0), None, "from a process");
    assert_eq!(read(2, &[4, 0], MSG_FLAG_KERNEL), None, "unknown cause");
    assert_eq!(read(2, &[1], MSG_FLAG_KERNEL), None, "too short");
    assert_eq!(read(3, &[1, 1], MSG_FLAG_KERNEL), None, "unknown label");
    let fault = [1, 14, 4, 0x1000, 0, 0];
    assert_eq!(read(1, &fault, MSG_FLAG_KERNEL), Some(Report::Fault(fault)));
}
