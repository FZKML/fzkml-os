//! Protective MBR and GPT (UEFI 2.10, section 5), written into a disk image
//! buffer. 512-byte logical sectors only (ADR 0004).

pub(crate) const SECTOR: usize = 512;
const ENTRY_COUNT: usize = 128;
const ENTRY_SIZE: usize = 128;
/// Sectors taken by the partition entry array.
pub(crate) const ENTRY_SECTORS: u64 = (ENTRY_COUNT * ENTRY_SIZE / SECTOR) as u64;

/// A GUID in its text form, e.g. `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Guid(pub(crate) &'static str);

impl Guid {
    /// The on-disk encoding: the first three fields little-endian, the last
    /// two as written.
    pub(crate) fn bytes(self) -> [u8; 16] {
        let hex: Vec<u8> = self
            .0
            .split('-')
            .flat_map(|g| {
                (0..g.len())
                    .step_by(2)
                    .map(move |i| u8::from_str_radix(&g[i..i + 2], 16).expect("GUID hex"))
            })
            .collect();
        assert_eq!(hex.len(), 16, "GUID {}", self.0);
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&[hex[3], hex[2], hex[1], hex[0]]);
        out[4..6].copy_from_slice(&[hex[5], hex[4]]);
        out[6..8].copy_from_slice(&[hex[7], hex[6]]);
        out[8..16].copy_from_slice(&hex[8..16]);
        out
    }
}

/// One partition: inclusive LBA range.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Partition {
    pub(crate) type_guid: Guid,
    pub(crate) unique_guid: Guid,
    pub(crate) first_lba: u64,
    pub(crate) last_lba: u64,
    pub(crate) name: &'static str,
}

/// CRC-32 as GPT uses it (IEEE 802.3, reflected, init and final XOR
/// `0xFFFFFFFF`).
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Write the protective MBR's partition table and signature into sector 0.
/// Bytes 0–439 (BIOS stage 1) are left as they are.
pub(crate) fn write_protective_mbr(disk: &mut [u8]) {
    let total = (disk.len() / SECTOR) as u64;
    let e = &mut disk[446..462];
    e.fill(0);
    e[0] = 0x00; // not bootable, as the UEFI specification requires
    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]); // CHS of LBA 1
    e[4] = 0xEE;
    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    e[8..12].copy_from_slice(&1u32.to_le_bytes());
    let size = u32::try_from(total - 1).unwrap_or(u32::MAX);
    e[12..16].copy_from_slice(&size.to_le_bytes());
    disk[510] = 0x55;
    disk[511] = 0xAA;
}

/// Write the primary and backup GPT headers and entry arrays.
pub(crate) fn write_gpt(disk: &mut [u8], disk_guid: Guid, parts: &[Partition]) {
    let total = (disk.len() / SECTOR) as u64;
    let last = total - 1;
    let first_usable = 2 + ENTRY_SECTORS;
    let last_usable = last - 1 - ENTRY_SECTORS;

    let mut entries = vec![0u8; ENTRY_COUNT * ENTRY_SIZE];
    for (i, p) in parts.iter().enumerate() {
        assert!(
            p.first_lba >= first_usable && p.last_lba <= last_usable && p.first_lba <= p.last_lba
        );
        let e = &mut entries[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE];
        e[0..16].copy_from_slice(&p.type_guid.bytes());
        e[16..32].copy_from_slice(&p.unique_guid.bytes());
        e[32..40].copy_from_slice(&p.first_lba.to_le_bytes());
        e[40..48].copy_from_slice(&p.last_lba.to_le_bytes());
        // Attributes (48..56): none.
        for (j, u) in p.name.encode_utf16().take(36).enumerate() {
            e[56 + 2 * j..58 + 2 * j].copy_from_slice(&u.to_le_bytes());
        }
    }
    let entries_crc = crc32(&entries);

    let header = |current: u64, backup: u64, entries_lba: u64| {
        let mut h = [0u8; 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        // 16..20 CRC, 20..24 reserved
        h[24..32].copy_from_slice(&current.to_le_bytes());
        h[32..40].copy_from_slice(&backup.to_le_bytes());
        h[40..48].copy_from_slice(&first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&disk_guid.bytes());
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&(ENTRY_COUNT as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let crc = crc32(&h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    };

    let at = |lba: u64| lba as usize * SECTOR;
    let backup_entries = last - ENTRY_SECTORS;
    disk[at(2)..at(2) + entries.len()].copy_from_slice(&entries);
    disk[at(backup_entries)..at(backup_entries) + entries.len()].copy_from_slice(&entries);
    let primary = header(1, last, 2);
    let backup = header(last, 1, backup_entries);
    disk[at(1)..at(1) + SECTOR].fill(0);
    disk[at(1)..at(1) + 92].copy_from_slice(&primary);
    disk[at(last)..at(last) + SECTOR].fill(0);
    disk[at(last)..at(last) + 92].copy_from_slice(&backup);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn guid_encoding() {
        // The ESP type GUID as it appears on disk.
        assert_eq!(
            Guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B").bytes(),
            [
                0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
                0xC9, 0x3B
            ]
        );
    }
}
