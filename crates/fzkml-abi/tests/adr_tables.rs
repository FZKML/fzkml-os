//! ADR 0008's and ADR 0007's tables against this crate (KOS-302, open
//! question A10). A difference in either direction fails: a changed number
//! or name, a missing row and an extra row. The second test changes the ADR
//! text itself and requires every change to be noticed.

use std::fmt::Debug;
use std::mem::{offset_of, size_of};

use fzkml_abi::{
    ABI_VERSION, CapEntry, EXIT_WORDS, EntropyState, Error, ExitCause, FAULT_CAUSE_EXCEPTION,
    FAULT_WORDS, IpcBuffer, ObjectType, ProcessState, ReportLabel, Right, StartInfoHeader, Syscall,
    slot,
};

const ADR_0007: &str = include_str!("../../../docs/adr/0007-capabilities.md");
const ADR_0008: &str = include_str!("../../../docs/adr/0008-process-and-ipc-abi.md");

type Check = Result<(), String>;

/// The cells of the first table after the one line that starts with
/// `heading`, without the header row.
fn table<'a>(adr: &'a str, heading: &str) -> Result<Vec<Vec<&'a str>>, String> {
    let mut found = adr
        .lines()
        .enumerate()
        .filter(|(_, l)| l.starts_with(heading));
    let (at, _) = found.next().ok_or(format!("no line starts {heading:?}"))?;
    if found.next().is_some() {
        return Err(format!("two lines start {heading:?}"));
    }
    let rows: Vec<Vec<&str>> = adr
        .lines()
        .skip(at + 1)
        .skip_while(|l| !l.starts_with('|'))
        .take_while(|l| l.starts_with('|'))
        .map(|l| l.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    if rows.len() < 3 || !rows[1].iter().all(|c| c.trim_matches('-').is_empty()) {
        return Err(format!("{heading:?}: no table"));
    }
    Ok(rows[2..].to_vec())
}

fn number(cell: &str) -> Result<u64, String> {
    let cell = cell.trim_matches('`');
    match cell.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => cell.parse(),
    }
    .map_err(|_| format!("not a number: {cell:?}"))
}

fn same<T: PartialEq + Debug>(what: &str, adr: T, code: T) -> Check {
    if adr == code {
        Ok(())
    } else {
        Err(format!("{what}: the ADR says {adr:?}, the crate {code:?}"))
    }
}

/// Column 1 is the number and column 2 the name in backticks.
fn numbered(adr: &str, heading: &str, code: Vec<(u64, &str)>) -> Check {
    let rows = table(adr, heading)?
        .iter()
        .map(|r| {
            let name = r[1].strip_prefix('`').and_then(|n| n.strip_suffix('`'));
            Ok((number(r[0])?, name.ok_or(format!("no name in {r:?}"))?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    same(heading, rows, code)
}

/// Offset, size and field name of a layout.
fn fields(adr: &str, heading: &str, code: &[(usize, usize, &str)]) -> Check {
    let rows = table(adr, heading)?
        .iter()
        .map(|r| {
            Ok((
                number(r[0])? as usize,
                number(r[1])? as usize,
                r[2].trim_matches('`'),
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    same(heading, &rows[..], code)
}

/// A layout from its fields' offsets. The types have no padding (zerocopy
/// rejects any), so each field ends where the next one starts.
fn layout<'a>(total: usize, offsets: &[(usize, &'a str)]) -> Vec<(usize, usize, &'a str)> {
    let ends = offsets[1..].iter().map(|(at, _)| *at).chain([total]);
    offsets
        .iter()
        .zip(ends)
        .map(|((at, name), end)| (*at, end - at, *name))
        .collect()
}

/// How many of the `;`-separated parts of a cell are `a0 ...`, `a1 ...` in
/// order (or `r0`, `r1`). Notes after a `;` that name no register are
/// rejected, so the count cannot silently miss one.
fn registers(cell: &str, letter: char) -> Result<usize, String> {
    if cell == "—" || cell == "Does not return" {
        return Ok(0);
    }
    let parts: Vec<&str> = cell.split(';').map(str::trim).collect();
    for (i, p) in parts.iter().enumerate() {
        if !p.starts_with(&format!("{letter}{i} ")) {
            return Err(format!("expected {letter}{i} in {cell:?}"));
        }
    }
    Ok(parts.len())
}

fn check(adr7: &str, adr8: &str) -> Check {
    numbered(
        adr8,
        "## Syscall numbers",
        Syscall::ALL.iter().map(|v| (v.code(), v.name())).collect(),
    )?;
    for r in table(adr8, "## Syscall numbers")? {
        let call = Syscall::from_code(number(r[0])?).ok_or("unknown syscall")?;
        same(
            &format!("{} arguments", call.name()),
            registers(r[2], 'a')?,
            call.arg_count(),
        )?;
        same(
            &format!("{} results", call.name()),
            registers(r[3], 'r')?,
            call.result_count(),
        )?;
    }
    numbered(
        adr8,
        "## Error codes",
        Error::ALL.iter().map(|v| (v.code(), v.name())).collect(),
    )?;
    numbered(
        adr8,
        "## Process lifecycle",
        ProcessState::ALL
            .iter()
            .map(|v| (v.code(), v.name()))
            .collect(),
    )?;
    numbered(
        adr8,
        "**Report labels:**",
        ReportLabel::ALL
            .iter()
            .map(|v| (v.code(), v.name()))
            .collect(),
    )?;
    numbered(
        adr8,
        "**Exit causes:**",
        ExitCause::ALL
            .iter()
            .map(|v| (v.code(), v.name()))
            .collect(),
    )?;
    numbered(
        adr8,
        "**Entropy states**",
        EntropyState::ALL
            .iter()
            .map(|v| (v.code(), v.name()))
            .collect(),
    )?;
    numbered(
        adr7,
        "## Kernel objects",
        ObjectType::ALL
            .iter()
            .map(|v| (u64::from(v.code()), v.name()))
            .collect(),
    )?;
    numbered(
        adr7,
        "## Rights mask",
        Right::ALL
            .iter()
            .map(|v| (u64::from(v.code()), v.name()))
            .collect(),
    )?;

    let matrix = table(adr7, "**Which rights mean something for which type.**")?
        .iter()
        .map(|r| {
            let rights = Right::ALL
                .iter()
                .zip(&r[1..])
                .filter(|(_, c)| **c == "✓")
                .fold(0, |mask, (right, _)| mask | right.bit());
            (r[0].trim_matches('`'), r.len() - 1, rights)
        })
        .collect::<Vec<_>>();
    let code = ObjectType::ALL
        .iter()
        .map(|t| (t.name(), Right::ALL.len(), t.defined_rights()))
        .collect();
    same("rights per type", matrix, code)?;
    let header = adr7
        .lines()
        .find(|l| l.starts_with("| Type | `READ`"))
        .ok_or("no rights matrix header")?;
    let names: String = Right::ALL
        .iter()
        .map(|r| format!(" `{}` |", r.name()))
        .collect();
    same(
        "rights matrix header",
        header.to_owned(),
        format!("| Type |{names}"),
    )?;

    fields(
        adr8,
        "### The IPC buffer",
        &layout(
            size_of::<IpcBuffer>(),
            &[
                (offset_of!(IpcBuffer, label), "label"),
                (offset_of!(IpcBuffer, word_count), "word_count"),
                (offset_of!(IpcBuffer, cap_count), "cap_count"),
                (offset_of!(IpcBuffer, caps), "caps"),
                (offset_of!(IpcBuffer, recv_slots), "recv_slots"),
                (offset_of!(IpcBuffer, badge), "badge"),
                (offset_of!(IpcBuffer, flags), "flags"),
                (offset_of!(IpcBuffer, reserved0), "reserved0"),
                (offset_of!(IpcBuffer, reserved1), "reserved1"),
                (offset_of!(IpcBuffer, data), "data"),
                (offset_of!(IpcBuffer, user), "user"),
            ],
        ),
    )?;
    fields(
        adr8,
        "**Header (64 bytes):**",
        &layout(
            size_of::<StartInfoHeader>(),
            &[
                (offset_of!(StartInfoHeader, magic), "magic"),
                (offset_of!(StartInfoHeader, abi_version), "abi_version"),
                (offset_of!(StartInfoHeader, total_size), "total_size"),
                (offset_of!(StartInfoHeader, flags), "flags"),
                (offset_of!(StartInfoHeader, table_slots), "table_slots"),
                (
                    offset_of!(StartInfoHeader, ipc_buffer_virt),
                    "ipc_buffer_virt",
                ),
                (offset_of!(StartInfoHeader, stack_virt), "stack_virt"),
                (offset_of!(StartInfoHeader, stack_size), "stack_size"),
                (offset_of!(StartInfoHeader, caps_off), "caps_off"),
                (offset_of!(StartInfoHeader, caps_count), "caps_count"),
                (offset_of!(StartInfoHeader, args_off), "args_off"),
                (offset_of!(StartInfoHeader, args_len), "args_len"),
            ],
        ),
    )?;
    fields(
        adr8,
        "**Capability entry (32 bytes)**",
        &layout(
            size_of::<CapEntry>(),
            &[
                (offset_of!(CapEntry, slot), "slot"),
                (offset_of!(CapEntry, object_type), "type"),
                (offset_of!(CapEntry, rights), "rights"),
                (offset_of!(CapEntry, role), "role"),
                (offset_of!(CapEntry, base), "base"),
                (offset_of!(CapEntry, length), "length"),
            ],
        ),
    )?;

    let slots: Vec<_> = table(adr8, "**Well-known slots.**")?
        .iter()
        .map(|r| (r[0], r[1]))
        .collect();
    let reserved = format!("{}–{}", slot::SUPERVISOR + 1, slot::FIRST_DESCRIBED - 1);
    let described = format!("{} onwards", slot::FIRST_DESCRIBED);
    let known = [
        (slot::NONE.to_string(), "Always empty"),
        (slot::PROCESS.to_string(), "The process's own `Process`"),
        (slot::ADDRESS_SPACE.to_string(), "Its own `AddressSpace`"),
        (slot::THREAD.to_string(), "Its first `Thread`"),
        (slot::LOG.to_string(), "`KernelLog`"),
        (
            slot::SUPERVISOR.to_string(),
            "An endpoint to its supervisor",
        ),
        (reserved, "Reserved"),
        (described, "Everything else"),
    ];
    same("well-known slots", slots.len(), known.len())?;
    for ((number, contents), (want, starts)) in slots.iter().zip(&known) {
        if number != want || !contents.starts_with(starts) {
            return Err(format!(
                "slot {number} {contents:?}: want {want} {starts:?}"
            ));
        }
    }

    // Values the ADR gives in a sentence or a cell rather than a table of
    // their own.
    let phrases = [
        format!("**FAULT data words** (`word_count` = {FAULT_WORDS}):"),
        format!("**EXIT data words** (`word_count` = {EXIT_WORDS}):"),
        format!("| 0 | Cause: `{FAULT_CAUSE_EXCEPTION}` = CPU exception"),
        format!("| `abi_version` | `u32` | `{ABI_VERSION}` in v0 |"),
        format!(
            "ASCII `{}`",
            std::str::from_utf8(&fzkml_abi::START_MAGIC).unwrap()
        ),
        format!(
            "`word_count` above {} or `cap_count` above {}\n",
            fzkml_abi::MAX_WORDS,
            fzkml_abi::MAX_CAPS
        ),
        format!(
            "with mode `{}` copy or `{}` move",
            fzkml_abi::TRANSFER_COPY,
            fzkml_abi::TRANSFER_MOVE
        ),
        format!(
            "Bit {} `KERNEL`: a kernel report. Bit {} `CALL`:",
            fzkml_abi::MSG_FLAG_KERNEL.trailing_zeros(),
            fzkml_abi::MSG_FLAG_CALL.trailing_zeros()
        ),
        format!(
            "Bit {} `INIT`: this process is `init`. Bit {} `ENTROPY_TEST`:",
            fzkml_abi::START_FLAG_INIT.trailing_zeros(),
            fzkml_abi::START_FLAG_ENTROPY_TEST.trailing_zeros()
        ),
        format!(
            "plus bit {} set if the original",
            fzkml_abi::IDENTIFY_ORIGINAL.trailing_zeros()
        ),
        format!(
            "access (`READ` {}, `WRITE` {}, `EXECUTE` {})",
            Right::Read.bit(),
            Right::Write.bit(),
            Right::Execute.bit()
        ),
        format!(
            "Header, entries and arguments; ≤ {} |",
            fzkml_abi::MAX_START_INFO
        ),
        format!("Their length, ≤ {} |", fzkml_abi::MAX_ARGS),
        format!(
            "Numbers 0–{} are the v0 space.",
            fzkml_abi::SYSCALL_SPACE - 1
        ),
        format!("{} syscalls are defined.", Syscall::ALL.len()),
        format!(
            "a0 log slot; a1 buffer address; a2 length, at most {} |",
            fzkml_abi::MAX_LOG_RECORD
        ),
        format!("at most {} bytes in\n  one call", fzkml_abi::MAX_LOG_READ),
        format!(
            "a0 buffer address; a1 length, at most {} |",
            fzkml_abi::MAX_ENTROPY
        ),
    ];
    for p in &phrases {
        if adr8.matches(p.as_str()).count() != 1 {
            return Err(format!("ADR 0008 does not say, exactly once: {p:?}"));
        }
    }
    Ok(())
}

#[test]
fn crate_matches_the_adrs() {
    if let Err(e) = check(ADR_0007, ADR_0008) {
        panic!("{e}");
    }
}

/// Every table row of the contract, changed one at a time.
#[test]
fn every_changed_row_is_noticed() {
    let tables = [
        (8, "## Syscall numbers"),
        (8, "## Error codes"),
        (8, "## Process lifecycle"),
        (8, "**Report labels:**"),
        (8, "**Exit causes:**"),
        (8, "**Entropy states**"),
        (8, "### The IPC buffer"),
        (8, "**Header (64 bytes):**"),
        (8, "**Capability entry (32 bytes)**"),
        (8, "**Well-known slots.**"),
        (7, "## Kernel objects"),
        (7, "## Rights mask"),
        (7, "**Which rights mean something for which type.**"),
    ];
    let mut changes = 0;
    for (which, heading) in tables {
        let adr = if which == 7 { ADR_0007 } else { ADR_0008 };
        let lines: Vec<&str> = adr.lines().collect();
        let start = lines.iter().position(|l| l.starts_with(heading)).unwrap();
        let head = start
            + lines[start..]
                .iter()
                .position(|l| l.starts_with('|'))
                .unwrap();
        let rows = lines[head..]
            .iter()
            .take_while(|l| l.starts_with('|'))
            .count();
        for i in head + 2..head + rows {
            let row = lines[i];
            let first = row.split('|').nth(1).unwrap();
            let renumbered = row.replacen(first, " 99 ", 1);
            let renamed = row.replacen('`', "`x", 1);
            let mut variants = vec![vec![renumbered], vec![], vec![row.to_owned(); 2]];
            if row.contains('`') && !heading.contains("slots") {
                variants.push(vec![renamed]);
            }
            for v in variants {
                let mut text: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
                text.splice(i..=i, v);
                let text = text.join("\n") + "\n";
                let result = if which == 7 {
                    check(&text, ADR_0008)
                } else {
                    check(ADR_0007, &text)
                };
                assert!(result.is_err(), "not noticed: {heading}: {row}");
                changes += 1;
            }
        }
    }
    // One right added to and one removed from the matrix, and one argument
    // more and one result fewer in the syscall table.
    for (which, old, new) in [
        (7, "| `AddressSpace` | | |", "| `AddressSpace` | ✓ | |"),
        (
            7,
            "| `Irq` | | | | | | | ✓ | ✓ | |",
            "| `Irq` | | | | | | | ✓ | | |",
        ),
        (
            8,
            "| `irq_ack` | a0 IRQ slot |",
            "| `irq_ack` | a0 IRQ slot; a1 flags |",
        ),
        (
            8,
            "| r0 bytes written; r1 next cursor |",
            "| r0 bytes written |",
        ),
    ] {
        let adr = if which == 7 { ADR_0007 } else { ADR_0008 };
        assert_eq!(adr.matches(old).count(), 1, "{old}");
        let text = adr.replace(old, new);
        let result = if which == 7 {
            check(&text, ADR_0008)
        } else {
            check(ADR_0007, &text)
        };
        assert!(result.is_err(), "not noticed: {old} -> {new}");
        changes += 1;
    }
    assert!(changes > 300, "only {changes} changes tried");
}

#[test]
fn lookups_agree() {
    for s in Syscall::ALL {
        assert_eq!(Syscall::from_code(s.code()), Some(*s));
        assert!(s.code() < fzkml_abi::SYSCALL_SPACE);
    }
    assert_eq!(Syscall::from_code(0), None);
    assert_eq!(Syscall::from_code(7), None);
    assert_eq!(Error::from_code(25), None);
    assert_eq!(ObjectType::from_code(0), None);
    assert_eq!(ExitCause::from_code(1), Some(ExitCause::Exited));
    assert_eq!(ExitCause::from_code(4), None);
}
