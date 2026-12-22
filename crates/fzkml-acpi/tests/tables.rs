//! Tables built by hand, laid out in one buffer the way firmware lays them
//! out in memory, and every rejection the reader reports.

use fzkml_acpi::fuzz::SliceMemory;
use fzkml_acpi::{Error, Override, Polarity, Trigger, hpet, madt, parse_rsdp, root, table};

/// Where the tables sit; the same base `fuzz::run` uses.
const BASE: u64 = 0x1000;

fn fix_sum(b: &mut [u8], at: usize) {
    b[at] = 0;
    let s = b.iter().fold(0u8, |a, &x| a.wrapping_add(x));
    b[at] = 0u8.wrapping_sub(s);
}

fn rsdp(revision: u8, rsdt: u32, xsdt: u64) -> Vec<u8> {
    let mut b = vec![0u8; 36];
    b[..8].copy_from_slice(b"RSD PTR ");
    b[9..15].copy_from_slice(b"FZKML ");
    b[15] = revision;
    b[16..20].copy_from_slice(&rsdt.to_le_bytes());
    b[20..24].copy_from_slice(&36u32.to_le_bytes());
    b[24..32].copy_from_slice(&xsdt.to_le_bytes());
    fix_sum(&mut b[..20], 8);
    fix_sum(&mut b, 32);
    if revision == 0 {
        b.truncate(20);
    }
    b
}

fn sdt(sig: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 36];
    b[..4].copy_from_slice(sig);
    b[4..8].copy_from_slice(&((36 + body.len()) as u32).to_le_bytes());
    b[8] = 1;
    b[10..16].copy_from_slice(b"FZKML ");
    b.extend_from_slice(body);
    fix_sum(&mut b, 9);
    b
}

/// A MADT like QEMU's q35: one CPU, one I/O APIC, IRQ 0 on GSI 2, and
/// level-triggered active-high overrides for 5, 9, 10, 11.
fn qemu_madt() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0xFEE0_0000u32.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes()); // PCAT_COMPAT
    body.extend_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]); // LAPIC 0, enabled
    body.extend_from_slice(&[0, 8, 1, 1, 0, 0, 0, 0]); // LAPIC 1, disabled
    let mut ioapic = vec![1, 12, 0, 0];
    ioapic.extend_from_slice(&0xFEC0_0000u32.to_le_bytes());
    ioapic.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&ioapic);
    let iso = |irq: u8, gsi: u32, flags: u16| {
        let mut e = vec![2, 10, 0, irq];
        e.extend_from_slice(&gsi.to_le_bytes());
        e.extend_from_slice(&flags.to_le_bytes());
        e
    };
    body.extend_from_slice(&iso(0, 2, 0));
    for irq in [5, 9, 10, 11] {
        body.extend_from_slice(&iso(irq, u32::from(irq), 0x0D));
    }
    body.extend_from_slice(&[4, 6, 0xFF, 0, 0, 1]); // LAPIC NMI, ignored
    sdt(b"APIC", &body)
}

fn hpet_table(addr: u64) -> Vec<u8> {
    let mut body = vec![0u8; 20];
    body[0..4].copy_from_slice(&0x8086_A201u32.to_le_bytes());
    body[4] = 0; // memory space
    body[5] = 64;
    body[8..16].copy_from_slice(&addr.to_le_bytes());
    body[16] = 0;
    body[17..19].copy_from_slice(&0x80u16.to_le_bytes());
    sdt(b"HPET", &body)
}

/// RSDP at BASE, then the root table, then the given tables, each 16-byte
/// aligned. Returns the memory and each table's address.
fn layout(revision: u8, tables: &[Vec<u8>]) -> (Vec<u8>, Vec<u64>) {
    let align = |n: usize| n.div_ceil(16) * 16;
    let entry = if revision == 0 { 4 } else { 8 };
    let root_at = 64usize;
    let root_len = 36 + entry * tables.len();
    let mut addrs = Vec::new();
    let mut at = align(root_at + root_len);
    for t in tables {
        addrs.push(BASE + at as u64);
        at = align(at + t.len());
    }
    let mut body = Vec::new();
    for &a in &addrs {
        if entry == 4 {
            body.extend_from_slice(&(a as u32).to_le_bytes());
        } else {
            body.extend_from_slice(&a.to_le_bytes());
        }
    }
    let root_tab = sdt(if entry == 4 { b"RSDT" } else { b"XSDT" }, &body);
    let r = if revision == 0 {
        rsdp(0, (BASE + root_at as u64) as u32, 0)
    } else {
        rsdp(2, 0, BASE + root_at as u64)
    };
    let mut mem = vec![0u8; at];
    mem[..r.len()].copy_from_slice(&r);
    mem[root_at..root_at + root_tab.len()].copy_from_slice(&root_tab);
    for (t, &a) in tables.iter().zip(&addrs) {
        let o = (a - BASE) as usize;
        mem[o..o + t.len()].copy_from_slice(t);
    }
    (mem, addrs)
}

#[test]
fn finds_madt_and_hpet_through_xsdt_and_rsdt() {
    for revision in [0, 2] {
        let (bytes, _) = layout(revision, &[hpet_table(0xFED0_0000), qemu_madt()]);
        let mut mem = SliceMemory {
            base: BASE,
            bytes: &bytes,
        };
        let r = parse_rsdp(&bytes[..36]).unwrap();
        assert_eq!(r.revision, revision);
        let root = root(&mut mem, &r).unwrap();
        assert_eq!(root.entries(), 2);
        let m = root.find(&mut mem, b"APIC").unwrap().unwrap();
        let info = madt(&mut mem, &m).unwrap();
        assert_eq!(info.local_apic_phys, 0xFEE0_0000);
        assert!(info.pcat_compat);
        assert_eq!(info.processors, 1);
        assert_eq!(info.io_apics().len(), 1);
        assert_eq!(info.io_apics()[0].phys, 0xFEC0_0000);
        assert_eq!(info.overrides().len(), 5);
        assert_eq!(info.isa_irq(0).gsi, 2);
        assert_eq!(
            info.isa_irq(4),
            Override {
                source: 4,
                gsi: 4,
                polarity: Polarity::ActiveHigh,
                trigger: Trigger::Edge
            }
        );
        assert_eq!(info.isa_irq(9).trigger, Trigger::Level);
        assert_eq!(info.isa_irq(9).polarity, Polarity::ActiveHigh);
        let (a, pin) = info.io_apic_for(4).unwrap();
        assert_eq!((a.id, pin), (0, 4));
        let h = root.find(&mut mem, b"HPET").unwrap().unwrap();
        assert_eq!(hpet(&mut mem, &h).unwrap().phys, 0xFED0_0000);
        assert_eq!(root.find(&mut mem, b"FACP").unwrap(), None);
    }
}

#[test]
fn rsdp_rejections() {
    let good = rsdp(2, 0, 0x1000);
    assert!(parse_rsdp(&good).is_ok());
    assert_eq!(
        parse_rsdp(&good[..19]),
        Err(Error::BadRsdp("shorter than 20 bytes"))
    );
    let mut b = good.clone();
    b[0] = b'X';
    assert!(matches!(parse_rsdp(&b), Err(Error::BadRsdp(_))));
    let mut b = good.clone();
    b[16] ^= 1;
    assert_eq!(
        parse_rsdp(&b),
        Err(Error::BadRsdp(
            "checksum over the first 20 bytes is not zero"
        ))
    );
    let mut b = good.clone();
    b[30] ^= 1;
    assert_eq!(
        parse_rsdp(&b),
        Err(Error::BadRsdp("extended checksum is not zero"))
    );
    assert_eq!(
        parse_rsdp(&good[..30]),
        Err(Error::BadRsdp("revision 2 but shorter than 36 bytes"))
    );
    let v1 = rsdp(0, 0x1000, 0);
    assert_eq!(v1.len(), 20);
    assert_eq!(parse_rsdp(&v1).unwrap().xsdt, 0);
}

#[test]
fn table_rejections() {
    let mut t = qemu_madt();
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    assert!(table(&mut mem, BASE, Some(b"APIC")).is_ok());
    let err = table(&mut mem, BASE, Some(b"HPET")).unwrap_err();
    assert!(matches!(
        err,
        Error::BadTable {
            why: "unexpected signature",
            ..
        }
    ));
    // Checksum.
    t[40] ^= 1;
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    let err = table(&mut mem, BASE, None).unwrap_err();
    assert!(matches!(
        err,
        Error::BadTable {
            why: "checksum is not zero",
            ..
        }
    ));
    // Length past the readable memory.
    let mut t = qemu_madt();
    t[4..8].copy_from_slice(&4096u32.to_le_bytes());
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    assert!(matches!(
        table(&mut mem, BASE, None),
        Err(Error::Unreadable(_))
    ));
    // Length below the header and over the cap.
    for len in [35u32, (1 << 20) + 1] {
        let mut t = qemu_madt();
        t[4..8].copy_from_slice(&len.to_le_bytes());
        let mut mem = SliceMemory {
            base: BASE,
            bytes: &t,
        };
        assert!(matches!(
            table(&mut mem, BASE, None),
            Err(Error::BadTable { .. })
        ));
    }
}

fn madt_with(entries: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0xFEE0_0000u32.to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    for e in entries {
        body.extend_from_slice(e);
    }
    sdt(b"APIC", &body)
}

fn madt_err(entries: &[&[u8]]) -> Error {
    let t = madt_with(entries);
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    let tab = table(&mut mem, BASE, Some(b"APIC")).unwrap();
    madt(&mut mem, &tab).unwrap_err()
}

#[test]
fn madt_rejections() {
    let why = |e: Error| match e {
        Error::BadTable { why, .. } => why,
        Error::TooMany(w) => w,
        e => panic!("{e:?}"),
    };
    assert_eq!(why(madt_err(&[&[0, 1]])), "entry shorter than its header");
    assert_eq!(
        why(madt_err(&[&[0, 9, 0, 0, 1, 0, 0, 0]])),
        "entry runs past the end"
    );
    assert_eq!(why(madt_err(&[&[0]])), "entry header runs past the end");
    assert_eq!(
        why(madt_err(&[&[1, 4, 0, 0]])),
        "entry shorter than its type requires"
    );
    assert_eq!(
        why(madt_err(&[&[2, 10, 1, 4, 4, 0, 0, 0, 0, 0]])),
        "interrupt source override for a bus other than ISA"
    );
    assert_eq!(
        why(madt_err(&[&[2, 10, 0, 16, 4, 0, 0, 0, 0, 0]])),
        "interrupt source override for an IRQ above 15"
    );
    assert_eq!(
        why(madt_err(&[&[2, 10, 0, 4, 4, 0, 0, 0, 2, 0]])),
        "reserved polarity in an interrupt source override"
    );
    assert_eq!(
        why(madt_err(&[
            &[2, 10, 0, 4, 4, 0, 0, 0, 0, 0],
            &[2, 10, 0, 4, 5, 0, 0, 0, 0, 0]
        ])),
        "two interrupt source overrides for one IRQ"
    );
    let io = [1u8, 12, 0, 0, 0, 0, 0xC0, 0xFE, 0, 0, 0, 0];
    let nine: Vec<&[u8]> = (0..9).map(|_| &io[..]).collect();
    assert_eq!(why(madt_err(&nine)), "I/O APICs in the MADT");
    assert_eq!(
        why(madt_err(&[&[1, 12, 0, 0, 0x10, 0, 0xC0, 0xFE, 0, 0, 0, 0]])),
        "I/O APIC address is zero or not page aligned"
    );
    // Address override, then a zero address.
    let t = madt_with(&[&[5, 12, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]]);
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    let tab = table(&mut mem, BASE, None).unwrap();
    assert_eq!(madt(&mut mem, &tab).unwrap().local_apic_phys, 1 << 32);
    assert_eq!(
        why(madt_err(&[&[5, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]])),
        "local APIC address is zero"
    );
    // x2APIC entries count as processors.
    let t = madt_with(&[&[9, 16, 0, 0, 7, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]]);
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &t,
    };
    let tab = table(&mut mem, BASE, None).unwrap();
    assert_eq!(madt(&mut mem, &tab).unwrap().processors, 1);
}

#[test]
fn hpet_rejections() {
    for (addr, ok) in [(0xFED0_0000u64, true), (0, false), (0xFED0_0010, false)] {
        let t = hpet_table(addr);
        let mut mem = SliceMemory {
            base: BASE,
            bytes: &t,
        };
        let tab = table(&mut mem, BASE, None).unwrap();
        assert_eq!(hpet(&mut mem, &tab).is_ok(), ok, "{addr:#x}");
    }
}

#[test]
fn bad_root_entry_is_skipped() {
    // An XSDT whose first APIC entry has a bad checksum: find goes on to
    // the second.
    let mut broken = qemu_madt();
    broken[20] ^= 1;
    let (bytes, _) = layout(2, &[broken, qemu_madt()]);
    let mut mem = SliceMemory {
        base: BASE,
        bytes: &bytes,
    };
    let r = parse_rsdp(&bytes[..36]).unwrap();
    let root = root(&mut mem, &r).unwrap();
    let (_, addrs) = layout(2, &[qemu_madt(), qemu_madt()]);
    let t = root.find(&mut mem, b"APIC").unwrap().unwrap();
    assert_eq!(t.phys, addrs[1]);
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The fuzz target's body over seeded mutations, on the host. Half the
/// mutants get their checksums repaired, so the mutations reach the
/// parsers behind the checksum checks. `FZKML_PROPTEST_CASES` scales it.
#[test]
fn fuzz_target_holds_on_mutated_tables() {
    let per_seed: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    let seeds = [
        layout(2, &[hpet_table(0xFED0_0000), qemu_madt()]),
        layout(0, &[qemu_madt()]),
    ];
    let mut rng = Rng(0xAC91);
    for (seed, addrs) in &seeds {
        fzkml_acpi::fuzz::run(seed);
        fzkml_acpi::fuzz::run(&qemu_madt());
        for _ in 0..per_seed {
            let mut v = seed.clone();
            for _ in 0..1 + rng.below(4) {
                let i = rng.below(v.len() as u64) as usize;
                v[i] = rng.next() as u8;
            }
            if rng.below(2) == 0 {
                for &a in addrs {
                    let o = (a - BASE) as usize;
                    let len = u32::from_le_bytes(v[o + 4..o + 8].try_into().unwrap()) as usize;
                    if (36..=v.len() - o).contains(&len) {
                        fix_sum(&mut v[o..o + len], 9);
                    }
                }
            }
            fzkml_acpi::fuzz::run(&v);
        }
    }
}

/// The fuzz target's seeds in tests/corpus are these builders' output.
/// `FZKML_BLESS=1` rewrites them.
#[test]
fn corpus_seeds_are_current() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let seeds = [
        (
            "xsdt-madt-hpet.bin",
            layout(2, &[hpet_table(0xFED0_0000), qemu_madt()]).0,
        ),
        ("rsdt-madt.bin", layout(0, &[qemu_madt()]).0),
        ("madt.bin", qemu_madt()),
    ];
    for (name, bytes) in seeds {
        let path = dir.join(name);
        if std::env::var_os("FZKML_BLESS").is_some() {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &bytes).unwrap();
        }
        let on_disk = std::fs::read(&path).unwrap_or_default();
        assert!(
            on_disk == bytes,
            "{name} is stale; rerun with FZKML_BLESS=1"
        );
    }
}
