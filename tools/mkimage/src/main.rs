//! fzkml-mkimage: one deterministic disk image for both boot paths
//! (KOS-105, ADR 0004 "Disk layout").
//!
//! fzkml-mkimage --loader-efi FILE --kernel FILE
//!               [--initrd FILE | --file NAME=PATH ...]
//!               [--cmdline FILE] [--bios-stage1 FILE --bios-stage2 FILE]
//!               [--esp-mib N] --out IMAGE [--manifest FILE]
//!
//! The image is a GPT disk with 512-byte sectors:
//!
//! - LBA 0: protective MBR. Bytes 0–439 hold BIOS stage 1 when one is
//!   given (its stage-2 LBA field patched in), and are zero otherwise;
//! - partition 1, LBA 2048–4095: BIOS boot partition. Its first sector is
//!   the boot map; BIOS stage 2, when given, follows it at LBA 2049;
//! - partition 2, from LBA 8192: the FAT32 EFI System Partition, labelled
//!   `FZKML`, holding `\EFI\BOOT\BOOTX64.EFI`, `\FZKML\KERNEL.ELF` and,
//!   when given, `\FZKML\INITRD.IMG` and `\FZKML\CMDLINE.TXT`;
//!   `--file` makes the initramfs: a cpio archive of the files given, under
//!   the names given (KOS-308), which `--initramfs-out` also writes to a
//!   file. `--initrd` takes one as it is;
//! - 1 MiB after the ESP, ending with the backup GPT.
//!
//! The same inputs always give the same bytes: GUIDs, the volume ID,
//! timestamps and file order are fixed, and the manifest records digests,
//! sizes and positions but no paths or times. Exit status: 0 ok, 1 error,
//! 2 usage error.

mod fat32;
mod gpt;
mod initramfs;

use std::process::ExitCode;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use gpt::{Guid, Partition, SECTOR};

const BIOS_BOOT_FIRST: u64 = 2048;
const BIOS_BOOT_LAST: u64 = 4095;
const ESP_FIRST: u64 = 8192;
/// Sectors after the ESP: room for the backup GPT, and alignment.
const TAIL_SECTORS: u64 = 2048;
const DEFAULT_ESP_MIB: u64 = 128;
const MAX_CMDLINE: usize = 4096;
/// Stage 1: at most the MBR's 440 code bytes, with `FZKST1` at offset 2
/// and the stage-2 LBA (u64) at offset 8 (`boot/bios/src/stage1.s`).
const STAGE1_MAX: usize = 440;
const STAGE1_MARKER: &[u8] = b"FZKST1";
const STAGE2_LBA: u64 = BIOS_BOOT_FIRST + 1;
/// ADR 0004: stage 2 is loaded at 0x10000-0x6FFFF, 384 KiB.
const STAGE2_MAX_SECTORS: u64 = 768;

// Fixed identifiers (ADR 0004: "fixed GUIDs"). Every FZKML image has the
// same ones, so two FZKML disks in one machine have equal GUIDs; the A/B
// layout (KOS-703) is where that changes.
const DISK_GUID: Guid = Guid("465A4B4D-4C00-4000-8000-000000000001");
const BIOS_BOOT_GUID: Guid = Guid("465A4B4D-4C00-4000-8000-000000000002");
const ESP_GUID: Guid = Guid("465A4B4D-4C00-4000-8000-000000000003");
const BIOS_BOOT_TYPE: Guid = Guid("21686148-6449-6E6F-744E-656564454649");
const ESP_TYPE: Guid = Guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
const VOLUME_ID: u32 = 0x4C4D_4B5A; // "ZKML" little-endian
const VOLUME_LABEL: [u8; 11] = *b"FZKML      ";

const LOADER_PATH: &str = "EFI/BOOT/BOOTX64.EFI";
const KERNEL_PATH: &str = "FZKML/KERNEL.ELF";
const INITRD_PATH: &str = "FZKML/INITRD.IMG";
const CMDLINE_PATH: &str = "FZKML/CMDLINE.TXT";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Err(e) => {
            eprintln!("fzkml-mkimage: {e}");
            eprintln!(
                "usage: fzkml-mkimage --loader-efi FILE --kernel FILE [--initrd FILE | --file NAME=PATH ...] \
                 [--cmdline FILE] [--bios-stage1 FILE --bios-stage2 FILE] [--esp-mib N] \
                 --out IMAGE [--manifest FILE]"
            );
            ExitCode::from(2)
        }
        Ok(opts) => match run(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("fzkml-mkimage: {e}");
                ExitCode::from(1)
            }
        },
    }
}

#[derive(Debug, Default)]
struct Options {
    loader_efi: String,
    kernel: String,
    initrd: Option<String>,
    /// Name in the initramfs, and path.
    files: Vec<(String, String)>,
    initramfs_out: Option<String>,
    cmdline: Option<String>,
    bios_stage1: Option<String>,
    bios_stage2: Option<String>,
    esp_mib: u64,
    out: String,
    manifest: Option<String>,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        esp_mib: DEFAULT_ESP_MIB,
        ..Default::default()
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?
            .clone();
        if flag != "--file" && !seen.insert(flag.clone()) {
            return Err(format!("{flag} given more than once"));
        }
        match flag.as_str() {
            "--loader-efi" => o.loader_efi = value,
            "--kernel" => o.kernel = value,
            "--initrd" => o.initrd = Some(value),
            "--file" => {
                let (name, path) = value
                    .split_once('=')
                    .ok_or_else(|| format!("--file {value}: want NAME=PATH"))?;
                o.files.push((name.into(), path.into()));
            }
            "--initramfs-out" => o.initramfs_out = Some(value),
            "--cmdline" => o.cmdline = Some(value),
            "--bios-stage1" => o.bios_stage1 = Some(value),
            "--bios-stage2" => o.bios_stage2 = Some(value),
            "--esp-mib" => {
                o.esp_mib = value
                    .parse()
                    .map_err(|_| format!("--esp-mib: not a number: {value}"))?
            }
            "--out" => o.out = value,
            "--manifest" => o.manifest = Some(value),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    for (name, v) in [
        ("--loader-efi", &o.loader_efi),
        ("--kernel", &o.kernel),
        ("--out", &o.out),
    ] {
        if v.is_empty() {
            return Err(format!("{name} is required"));
        }
    }
    if o.bios_stage1.is_some() != o.bios_stage2.is_some() {
        return Err("--bios-stage1 and --bios-stage2 go together".into());
    }
    if o.initrd.is_some() && !o.files.is_empty() {
        return Err("give either --initrd or --file".into());
    }
    if o.initramfs_out.is_some() && o.files.is_empty() {
        return Err("--initramfs-out needs --file".into());
    }
    Ok(o)
}

/// Read an input, refusing one larger than `cap` bytes before reading it:
/// no input can be bigger than the ESP that must hold it, so an oversized
/// or mistaken path fails at once instead of being loaded into memory.
fn read(path: &str, cap: u64) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("{path}: {e}"))?
        .len();
    if len > cap {
        return Err(format!("{path}: {len} bytes, more than the {cap} allowed"));
    }
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn digest(data: &[u8]) -> Value {
    json!({ "bytes": data.len(), "sha256": sha256_hex(data) })
}

/// The inputs, checked; the image and manifest for them.
struct Built {
    image: Vec<u8>,
    manifest: Value,
}

struct Inputs {
    loader_efi: Vec<u8>,
    kernel: Vec<u8>,
    initrd: Option<Vec<u8>>,
    /// What `--file` put into it.
    files: Vec<(String, Vec<u8>)>,
    cmdline: Option<Vec<u8>>,
    /// Stage 1 and stage 2, or neither.
    bios: Option<(Vec<u8>, Vec<u8>)>,
    esp_mib: u64,
}

fn run(o: &Options) -> Result<(), String> {
    check_esp_mib(o.esp_mib)?;
    let esp_bytes = o.esp_mib * 1024 * 1024;
    let files = o
        .files
        .iter()
        .map(|(name, path)| Ok((name.clone(), read(path, esp_bytes)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let made = (!files.is_empty())
        .then(|| initramfs::build(&files))
        .transpose()?;
    if let (Some(path), Some(archive)) = (&o.initramfs_out, &made) {
        std::fs::write(path, archive).map_err(|e| format!("{path}: {e}"))?;
    }
    let inputs = Inputs {
        loader_efi: read(&o.loader_efi, esp_bytes)?,
        kernel: read(&o.kernel, esp_bytes)?,
        initrd: o
            .initrd
            .as_deref()
            .map(|p| read(p, esp_bytes))
            .transpose()?
            .or(made),
        files,
        // One byte over the limit still reaches build(), which names it.
        cmdline: o
            .cmdline
            .as_deref()
            .map(|p| read(p, MAX_CMDLINE as u64 + 1))
            .transpose()?,
        // Likewise for the BIOS stages: build() reports the exact limit.
        bios: match (&o.bios_stage1, &o.bios_stage2) {
            (Some(a), Some(b)) => Some((
                read(a, STAGE1_MAX as u64 + 1)?,
                read(b, STAGE2_MAX_SECTORS * SECTOR as u64 + 1)?,
            )),
            _ => None,
        },
        esp_mib: o.esp_mib,
    };
    let built = build(&inputs)?;
    std::fs::write(&o.out, &built.image).map_err(|e| format!("{}: {e}", o.out))?;
    let text = serde_json::to_string_pretty(&built.manifest).map_err(|e| e.to_string())? + "\n";
    if let Some(m) = &o.manifest {
        std::fs::write(m, &text).map_err(|e| format!("{m}: {e}"))?;
    }
    println!(
        "{}: {} bytes, sha256 {}",
        o.out,
        built.image.len(),
        built.manifest["image"]["sha256"].as_str().unwrap_or("?")
    );
    Ok(())
}

fn check_esp_mib(esp_mib: u64) -> Result<(), String> {
    if esp_mib == 0 || esp_mib > 64 * 1024 {
        return Err("--esp-mib must be 1 to 65536".into());
    }
    Ok(())
}

fn build(i: &Inputs) -> Result<Built, String> {
    // Light sanity checks; the loaders do the real validation.
    if !i.loader_efi.starts_with(b"MZ") {
        return Err("--loader-efi: not a PE image (no MZ header)".into());
    }
    if !i.kernel.starts_with(b"\x7fELF") {
        return Err("--kernel: not an ELF file".into());
    }
    if let Some(c) = &i.cmdline {
        if c.len() > MAX_CMDLINE {
            return Err(format!(
                "--cmdline: {} bytes, more than {MAX_CMDLINE}",
                c.len()
            ));
        }
        std::str::from_utf8(c).map_err(|_| "--cmdline: not UTF-8".to_string())?;
    }
    let stage2_sectors = match &i.bios {
        None => 0,
        Some((s1, s2)) => {
            if s1.len() > STAGE1_MAX || s1.len() < 16 || &s1[2..8] != STAGE1_MARKER {
                return Err(format!(
                    "--bios-stage1: not a stage 1 (at most {STAGE1_MAX} bytes, FZKST1 at offset 2)"
                ));
            }
            let sectors = (s2.len() as u64).div_ceil(SECTOR as u64);
            if sectors == 0 || sectors > STAGE2_MAX_SECTORS {
                return Err(format!(
                    "--bios-stage2: {} bytes; must be 1 to {STAGE2_MAX_SECTORS} sectors",
                    s2.len()
                ));
            }
            sectors
        }
    };
    check_esp_mib(i.esp_mib)?;

    let esp_sectors = i.esp_mib * 1024 * 1024 / SECTOR as u64;
    let esp_last = ESP_FIRST + esp_sectors - 1;
    let total = ESP_FIRST + esp_sectors + TAIL_SECTORS;

    let mut files: Vec<(&str, &[u8])> =
        vec![(LOADER_PATH, &i.loader_efi), (KERNEL_PATH, &i.kernel)];
    if let Some(d) = &i.initrd {
        files.push((INITRD_PATH, d));
    }
    if let Some(d) = &i.cmdline {
        files.push((CMDLINE_PATH, d));
    }
    let (esp, placed, geometry) = fat32::build(
        esp_sectors,
        ESP_FIRST as u32,
        VOLUME_LABEL,
        VOLUME_ID,
        &files,
    )?;

    let mut disk = vec![0u8; total as usize * SECTOR];
    let at = |lba: u64| lba as usize * SECTOR;
    disk[at(ESP_FIRST)..at(ESP_FIRST) + esp.len()].copy_from_slice(&esp);

    // Boot map (ADR 0004 "Boot map"), first sector of the BIOS boot partition.
    let lba_of = |path: &str| placed.iter().find(|p| p.path == path);
    let mut map = [0u8; SECTOR];
    map[0..8].copy_from_slice(b"FZKBMAP1");
    map[8..12].copy_from_slice(&1u32.to_le_bytes());
    map[12..16].copy_from_slice(&(stage2_sectors as u32).to_le_bytes());
    for (k, path) in [KERNEL_PATH, INITRD_PATH, CMDLINE_PATH]
        .into_iter()
        .enumerate()
    {
        let rec = &mut map[16 + k * 48..16 + (k + 1) * 48];
        if let Some(p) = lba_of(path).filter(|p| p.bytes > 0) {
            let lba = ESP_FIRST + p.first_sector;
            let data = &disk[at(lba)..at(lba) + p.bytes as usize];
            rec[0..8].copy_from_slice(&lba.to_le_bytes());
            rec[8..16].copy_from_slice(&p.bytes.to_le_bytes());
            rec[16..48].copy_from_slice(&Sha256::digest(data));
        }
    }
    disk[at(BIOS_BOOT_FIRST)..at(BIOS_BOOT_FIRST) + SECTOR].copy_from_slice(&map);

    if let Some((s1, s2)) = &i.bios {
        disk[at(STAGE2_LBA)..at(STAGE2_LBA) + s2.len()].copy_from_slice(s2);
        disk[..s1.len()].copy_from_slice(s1);
        disk[8..16].copy_from_slice(&STAGE2_LBA.to_le_bytes());
    }
    gpt::write_protective_mbr(&mut disk);
    gpt::write_gpt(
        &mut disk,
        DISK_GUID,
        &[
            Partition {
                type_guid: BIOS_BOOT_TYPE,
                unique_guid: BIOS_BOOT_GUID,
                first_lba: BIOS_BOOT_FIRST,
                last_lba: BIOS_BOOT_LAST,
                name: "BIOS boot",
            },
            Partition {
                type_guid: ESP_TYPE,
                unique_guid: ESP_GUID,
                first_lba: ESP_FIRST,
                last_lba: esp_last,
                name: "EFI System",
            },
        ],
    );

    let file_entries: Vec<Value> = placed
        .iter()
        .map(|p| {
            let lba = if p.bytes == 0 {
                0
            } else {
                ESP_FIRST + p.first_sector
            };
            let data = &disk[at(lba)..at(lba) + p.bytes as usize];
            json!({
                "path": format!("\\{}", p.path.replace('/', "\\")),
                "first_lba": lba,
                "bytes": p.bytes,
                "sha256": sha256_hex(data),
            })
        })
        .collect();

    let manifest = json!({
        "schema": "fzkml-mkimage-manifest/1",
        "mkimage": concat!("fzkml-mkimage ", env!("CARGO_PKG_VERSION")),
        "image": {
            "bytes": disk.len(),
            "sectors": total,
            "sector_size": SECTOR,
            "sha256": sha256_hex(&disk),
        },
        "inputs": {
            "loader_efi": digest(&i.loader_efi),
            "kernel": digest(&i.kernel),
            "initrd": i.initrd.as_deref().map(digest),
            "cmdline": i.cmdline.as_deref().map(digest),
            "bios_stage1": i.bios.as_ref().map(|b| digest(&b.0)),
            "bios_stage2": i.bios.as_ref().map(|b| digest(&b.1)),
        },
        "initramfs": i
            .files
            .iter()
            .map(|(name, data)| (name.clone(), digest(data)))
            .collect::<serde_json::Map<_, _>>(),
        "layout": {
            "disk_guid": DISK_GUID.0,
            "bios_boot": {
                "first_lba": BIOS_BOOT_FIRST,
                "last_lba": BIOS_BOOT_LAST,
                "guid": BIOS_BOOT_GUID.0,
                "stage2_lba": if stage2_sectors == 0 { 0 } else { STAGE2_LBA },
                "stage2_sectors": stage2_sectors,
            },
            "esp": {
                "first_lba": ESP_FIRST,
                "last_lba": esp_last,
                "guid": ESP_GUID.0,
                "label": "FZKML",
                "sectors_per_cluster": geometry.sectors_per_cluster,
                "fat_sectors": geometry.fat_sectors,
                "clusters": geometry.clusters,
            },
        },
        "files": file_entries,
        "boot_map": { "lba": BIOS_BOOT_FIRST, "sha256": sha256_hex(&map) },
    });
    Ok(Built {
        image: disk,
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> Inputs {
        let mut loader = b"MZ".to_vec();
        loader.resize(5000, 0x90);
        let mut kernel = b"\x7fELF".to_vec();
        kernel.extend((0..20_000u32).map(|i| i as u8));
        Inputs {
            loader_efi: loader,
            kernel,
            initrd: Some(vec![7u8; 1234]),
            files: Vec::new(),
            cmdline: Some(b"console=ttyS0".to_vec()),
            bios: None,
            esp_mib: 64,
        }
    }

    fn u64_at(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
    }

    #[test]
    fn same_inputs_same_bytes() {
        let a = build(&inputs()).unwrap();
        let b = build(&inputs()).unwrap();
        assert_eq!(a.image, b.image);
        assert_eq!(a.manifest, b.manifest);
        let mut other = inputs();
        other.kernel.push(0);
        assert_ne!(build(&other).unwrap().image, a.image);
    }

    #[test]
    fn manifest_positions_hold_the_file_bytes() {
        let i = inputs();
        let b = build(&i).unwrap();
        for (path, data) in [
            ("\\EFI\\BOOT\\BOOTX64.EFI", &i.loader_efi),
            ("\\FZKML\\KERNEL.ELF", &i.kernel),
            ("\\FZKML\\INITRD.IMG", i.initrd.as_ref().unwrap()),
            ("\\FZKML\\CMDLINE.TXT", i.cmdline.as_ref().unwrap()),
        ] {
            let f = b.manifest["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["path"] == path)
                .unwrap();
            let lba = f["first_lba"].as_u64().unwrap() as usize;
            assert_eq!(
                &b.image[lba * 512..lba * 512 + data.len()],
                &data[..],
                "{path}"
            );
            assert_eq!(f["sha256"], sha256_hex(data));
        }
    }

    #[test]
    fn boot_map_points_at_the_kernel() {
        let i = inputs();
        let b = build(&i).unwrap();
        let m = &b.image[2048 * 512..2049 * 512];
        assert_eq!(&m[0..8], b"FZKBMAP1");
        let lba = u64_at(m, 16) as usize;
        let len = u64_at(m, 24) as usize;
        assert_eq!(len, i.kernel.len());
        assert_eq!(&b.image[lba * 512..lba * 512 + len], &i.kernel[..]);
        assert_eq!(&m[32..64], &Sha256::digest(&i.kernel)[..]);
        assert!(m[160..].iter().all(|&x| x == 0));
    }

    #[test]
    fn absent_files_have_zero_records() {
        let mut i = inputs();
        i.initrd = None;
        i.cmdline = None;
        let b = build(&i).unwrap();
        let m = &b.image[2048 * 512..2049 * 512];
        assert!(m[64..160].iter().all(|&x| x == 0));
        assert!(b.manifest["inputs"]["initrd"].is_null());
    }

    #[test]
    fn gpt_headers_and_partitions() {
        let b = build(&inputs()).unwrap();
        let img = &b.image;
        let total = img.len() / 512;
        assert_eq!(&img[510..512], &[0x55, 0xAA]);
        assert_eq!(img[446 + 4], 0xEE);
        assert!(img[..440].iter().all(|&x| x == 0));
        for (hdr_lba, current, backup) in [(1, 1, total - 1), (total - 1, total - 1, 1)] {
            let h = &img[hdr_lba * 512..hdr_lba * 512 + 92];
            assert_eq!(&h[0..8], b"EFI PART");
            let mut z = h.to_vec();
            z[16..20].fill(0);
            assert_eq!(
                u32::from_le_bytes(h[16..20].try_into().unwrap()),
                gpt::crc32(&z)
            );
            assert_eq!(u64_at(h, 24) as usize, current);
            assert_eq!(u64_at(h, 32) as usize, backup);
            let entries_lba = u64_at(h, 72) as usize;
            let entries = &img[entries_lba * 512..entries_lba * 512 + 128 * 128];
            assert_eq!(
                u32::from_le_bytes(h[88..92].try_into().unwrap()),
                gpt::crc32(entries)
            );
            assert_eq!(&entries[0..16], &BIOS_BOOT_TYPE.bytes());
            assert_eq!(u64_at(entries, 32), 2048);
            assert_eq!(&entries[128..144], &ESP_TYPE.bytes());
            assert_eq!(u64_at(entries, 128 + 32), 8192);
        }
    }

    fn with_bios() -> Inputs {
        let mut s1 = vec![0xEB, 0x0E];
        s1.extend_from_slice(b"FZKST1");
        s1.resize(300, 0xF4);
        let s2: Vec<u8> = (0..1500u32).map(|i| (i * 7) as u8).collect();
        Inputs {
            bios: Some((s1, s2)),
            ..inputs()
        }
    }

    #[test]
    fn bios_stages_are_placed_and_patched() {
        let i = with_bios();
        let (s1, s2) = i.bios.clone().unwrap();
        let b = build(&i).unwrap();
        let img = &b.image;
        assert_eq!(&img[..8], &s1[..8]);
        assert_eq!(u64_at(img, 8), 2049);
        assert_eq!(&img[16..300], &s1[16..]);
        assert!(img[300..440].iter().all(|&x| x == 0));
        assert_eq!(&img[510..512], &[0x55, 0xAA]);
        assert_eq!(&img[2049 * 512..2049 * 512 + s2.len()], &s2[..]);
        let m = &img[2048 * 512..2049 * 512];
        assert_eq!(u32::from_le_bytes(m[12..16].try_into().unwrap()), 3);
        assert_eq!(b.manifest["layout"]["bios_boot"]["stage2_sectors"], 3);
        assert_eq!(b.manifest["layout"]["bios_boot"]["stage2_lba"], 2049);
        assert_eq!(b.manifest["inputs"]["bios_stage2"]["bytes"], 1500);
    }

    #[test]
    fn bios_stage_checks() {
        let mut i = with_bios();
        i.bios.as_mut().unwrap().0[3] = b'X';
        assert!(build(&i).is_err());
        let mut i = with_bios();
        i.bios.as_mut().unwrap().0.resize(441, 0);
        assert!(build(&i).is_err());
        let mut i = with_bios();
        i.bios.as_mut().unwrap().1 = vec![1; 768 * 512 + 1];
        assert!(build(&i).is_err());
        let mut i = with_bios();
        i.bios.as_mut().unwrap().1.clear();
        assert!(build(&i).is_err());
        let args: Vec<String> = [
            "--loader-efi",
            "a",
            "--kernel",
            "b",
            "--out",
            "c",
            "--bios-stage1",
            "d",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn input_checks() {
        let mut i = inputs();
        i.loader_efi[0] = b'X';
        assert!(build(&i).is_err());
        let mut i = inputs();
        i.cmdline = Some(vec![b'a'; 4097]);
        assert!(build(&i).is_err());
        let mut i = inputs();
        i.cmdline = Some(vec![0xFF]);
        assert!(build(&i).is_err());
        let mut i = inputs();
        i.esp_mib = 16; // too few clusters for FAT32
        assert!(build(&i).is_err());
    }

    #[test]
    fn oversized_inputs() {
        // A kernel that does not fit the ESP.
        let mut i = inputs();
        i.kernel.resize(65 * 1024 * 1024, 0);
        assert_eq!(
            build(&i).err().as_deref(),
            Some("ESP is full; raise its size")
        );
        // An ESP size outside 1 to 65536 MiB.
        for mib in [0, 64 * 1024 + 1] {
            let mut i = inputs();
            i.esp_mib = mib;
            assert_eq!(
                build(&i).err().as_deref(),
                Some("--esp-mib must be 1 to 65536")
            );
        }
        // A command line one byte over the limit.
        let mut i = inputs();
        i.cmdline = Some(vec![b'a'; MAX_CMDLINE + 1]);
        assert!(build(&i).err().unwrap().contains("more than 4096"));
        // An input file larger than its cap is refused before it is read.
        let dir = std::env::temp_dir().join(format!("mkimage-oversize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("big");
        std::fs::File::create(&f)
            .unwrap()
            .set_len(1024 * 1024 + 1)
            .unwrap();
        let p = f.to_str().unwrap();
        assert!(
            read(p, 1024 * 1024)
                .unwrap_err()
                .contains("more than the 1048576 allowed")
        );
        assert_eq!(read(p, 1024 * 1024 + 1).unwrap().len(), 1024 * 1024 + 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn arguments() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(a(&["--loader-efi", "l", "--kernel", "k", "--out", "o"]).is_ok());
        assert!(a(&["--kernel", "k", "--out", "o"]).is_err());
        assert!(
            a(&[
                "--loader-efi",
                "l",
                "--loader-efi",
                "l",
                "--kernel",
                "k",
                "--out",
                "o"
            ])
            .is_err()
        );
        assert!(a(&["--loader-efi"]).is_err());
        assert!(a(&["--bogus", "x"]).is_err());
    }
}
