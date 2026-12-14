//! A FAT32 volume written in one pass (Microsoft FAT specification, "FAT:
//! General Overview of On-Disk Format" 1.03). Only what ADR 0004 needs:
//!
//! - 8.3 upper-case names, no long file names;
//! - every directory and file in contiguous clusters, directories first,
//!   then files in the order given;
//! - fixed timestamps (1980-01-01 00:00:00) and a fixed volume ID.
//!
//! Contiguity is what lets the BIOS loader read files by LBA from the boot
//! map without parsing FAT.

use crate::gpt::SECTOR;

const RESERVED_SECTORS: u32 = 32;
const FAT_COUNT: u32 = 2;
const MIN_CLUSTERS: u64 = 65_525;
const MAX_CLUSTERS: u64 = 0x0FFF_FFF5;
const END_OF_CHAIN: u32 = 0x0FFF_FFFF;
/// 1980-01-01, the FAT epoch: (year-1980) << 9 | month << 5 | day.
const FIXED_DATE: u16 = (1 << 5) | 1;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;

/// Where a file's bytes ended up, relative to the start of the volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    /// Path from the root, `/`-separated, e.g. `FZKML/KERNEL.ELF`.
    pub(crate) path: String,
    /// First sector of the file's data; 0 for an empty file.
    pub(crate) first_sector: u64,
    pub(crate) bytes: u64,
}

/// Volume geometry, for the manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub(crate) sectors_per_cluster: u32,
    pub(crate) fat_sectors: u32,
    pub(crate) clusters: u64,
    pub(crate) data_start_sector: u64,
}

/// Validate a path component as an 8.3 name and return its 11-byte form.
pub(crate) fn short_name(name: &str) -> Result<[u8; 11], String> {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    let ok = |s: &str, max: usize| {
        s.len() <= max
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    };
    if base.is_empty() || name.ends_with('.') || !ok(base, 8) || !ok(ext, 3) {
        return Err(format!("{name}: not an upper-case 8.3 name"));
    }
    let mut out = [b' '; 11];
    out[..base.len()].copy_from_slice(base.as_bytes());
    out[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    Ok(out)
}

fn geometry(sectors: u64) -> Result<Geometry, String> {
    // Microsoft's FAT32 cluster-size table.
    let spc: u32 = match sectors {
        0..=532_480 => 1,
        532_481..=16_777_216 => 8,
        16_777_217..=33_554_432 => 16,
        33_554_433..=67_108_864 => 32,
        _ => 64,
    };
    if sectors > u64::from(u32::MAX) {
        return Err("volume too large for FAT32".into());
    }
    let mut fat_sectors: u64 = 1;
    loop {
        let data = sectors
            .checked_sub(u64::from(RESERVED_SECTORS) + u64::from(FAT_COUNT) * fat_sectors)
            .ok_or("volume too small")?;
        let clusters = data / u64::from(spc);
        let need = ((clusters + 2) * 4).div_ceil(SECTOR as u64);
        if need <= fat_sectors {
            if !(MIN_CLUSTERS..=MAX_CLUSTERS).contains(&clusters) {
                return Err(format!(
                    "{clusters} clusters: FAT32 needs {MIN_CLUSTERS} to {MAX_CLUSTERS}; \
                     change the ESP size"
                ));
            }
            return Ok(Geometry {
                sectors_per_cluster: spc,
                fat_sectors: fat_sectors as u32,
                clusters,
                data_start_sector: u64::from(RESERVED_SECTORS) + u64::from(FAT_COUNT) * fat_sectors,
            });
        }
        fat_sectors = need;
    }
}

struct Dir {
    parent: Option<usize>,
    /// (short name, attribute, child dir index or file index)
    entries: Vec<([u8; 11], u8, Child)>,
    first_cluster: u32,
}

#[derive(Clone, Copy)]
enum Child {
    Dir(usize),
    File(usize),
}

/// Lay out a FAT32 volume of `sectors` sectors holding `files`, each
/// `(path, bytes)` with `/`-separated 8.3 components. Returns the volume
/// and where each file went, in input order.
pub(crate) fn build(
    sectors: u64,
    hidden_sectors: u32,
    label: [u8; 11],
    volume_id: u32,
    files: &[(&str, &[u8])],
) -> Result<(Vec<u8>, Vec<Placement>, Geometry), String> {
    let g = geometry(sectors)?;
    let cluster_bytes = g.sectors_per_cluster as usize * SECTOR;

    // Directory tree, in order of first appearance.
    let mut dirs = vec![Dir {
        parent: None,
        entries: vec![],
        first_cluster: 0,
    }];
    for (fi, (path, _)) in files.iter().enumerate() {
        let parts: Vec<&str> = path.split('/').collect();
        let mut cur = 0usize;
        for (i, part) in parts.iter().enumerate() {
            let name = short_name(part)?;
            let last = i == parts.len() - 1;
            let existing = dirs[cur].entries.iter().find(|e| e.0 == name).map(|e| e.2);
            match (existing, last) {
                (Some(_), true) => return Err(format!("{path}: given twice")),
                (Some(Child::File(_)), false) => {
                    return Err(format!("{path}: a file is in the way"));
                }
                (Some(Child::Dir(d)), false) => cur = d,
                (None, true) => dirs[cur]
                    .entries
                    .push((name, ATTR_ARCHIVE, Child::File(fi))),
                (None, false) => {
                    let d = dirs.len();
                    dirs.push(Dir {
                        parent: Some(cur),
                        entries: vec![],
                        first_cluster: 0,
                    });
                    dirs[cur]
                        .entries
                        .push((name, ATTR_DIRECTORY, Child::Dir(d)));
                    cur = d;
                }
            }
        }
    }

    // Allocate: directories, then files, each contiguous.
    let mut fat = vec![0u32; g.clusters as usize + 2];
    fat[0] = 0x0FFF_FFF8; // media byte F8
    fat[1] = END_OF_CHAIN;
    let mut next: u64 = 2;
    let mut alloc = |bytes: usize, fat: &mut Vec<u32>| -> Result<u32, String> {
        if bytes == 0 {
            return Ok(0);
        }
        let n = bytes.div_ceil(cluster_bytes) as u64;
        if next + n > g.clusters + 2 {
            return Err("ESP is full; raise its size".into());
        }
        let first = next as u32;
        for c in next..next + n {
            fat[c as usize] = if c + 1 == next + n {
                END_OF_CHAIN
            } else {
                c as u32 + 1
            };
        }
        next += n;
        Ok(first)
    };
    for (d, dir) in dirs.iter_mut().enumerate() {
        // Root: volume label + entries. Others: ".", ".." + entries.
        let count = dir.entries.len() + if d == 0 { 1 } else { 2 };
        dir.first_cluster = alloc(count * 32, &mut fat)?;
    }
    let mut file_clusters = Vec::new();
    for (_, data) in files {
        file_clusters.push(alloc(data.len(), &mut fat)?);
    }
    let used = next - 2;

    let mut vol = vec![0u8; sectors as usize * SECTOR];
    let sector_of = |cluster: u32| {
        g.data_start_sector + u64::from(cluster - 2) * u64::from(g.sectors_per_cluster)
    };

    // Directory contents.
    let entry = |name: [u8; 11], attr: u8, cluster: u32, size: u32| {
        let mut e = [0u8; 32];
        e[0..11].copy_from_slice(&name);
        e[11] = attr;
        e[16..18].copy_from_slice(&FIXED_DATE.to_le_bytes()); // creation date
        e[18..20].copy_from_slice(&FIXED_DATE.to_le_bytes()); // access date
        e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        e[24..26].copy_from_slice(&FIXED_DATE.to_le_bytes()); // write date
        e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    };
    for d in &dirs {
        let mut raw: Vec<[u8; 32]> = Vec::new();
        match d.parent {
            None => raw.push(entry(label, ATTR_VOLUME_ID, 0, 0)),
            Some(p) => {
                raw.push(entry(*b".          ", ATTR_DIRECTORY, d.first_cluster, 0));
                // ".." points at cluster 0 when the parent is the root.
                let pc = if p == 0 { 0 } else { dirs[p].first_cluster };
                raw.push(entry(*b"..         ", ATTR_DIRECTORY, pc, 0));
            }
        }
        for (name, attr, child) in &d.entries {
            raw.push(match child {
                Child::Dir(c) => entry(*name, *attr, dirs[*c].first_cluster, 0),
                Child::File(f) => {
                    let size = u32::try_from(files[*f].1.len())
                        .map_err(|_| format!("{}: larger than 4 GiB", files[*f].0))?;
                    entry(*name, *attr, file_clusters[*f], size)
                }
            });
        }
        let at = sector_of(d.first_cluster) as usize * SECTOR;
        for (i, e) in raw.iter().enumerate() {
            vol[at + i * 32..at + (i + 1) * 32].copy_from_slice(e);
        }
    }

    // File data.
    let mut placements = Vec::new();
    for ((path, data), &c) in files.iter().zip(&file_clusters) {
        let first_sector = if c == 0 { 0 } else { sector_of(c) };
        let at = first_sector as usize * SECTOR;
        vol[at..at + data.len()].copy_from_slice(data);
        placements.push(Placement {
            path: path.to_string(),
            first_sector,
            bytes: data.len() as u64,
        });
    }

    // FATs.
    for copy in 0..FAT_COUNT {
        let at = (RESERVED_SECTORS + copy * g.fat_sectors) as usize * SECTOR;
        for (i, v) in fat.iter().enumerate() {
            vol[at + i * 4..at + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }

    // Boot sector, FSInfo, and their backups at sector 6.
    let mut bs = [0u8; SECTOR];
    bs[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"FZKML   ");
    bs[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    bs[13] = g.sectors_per_cluster as u8;
    bs[14..16].copy_from_slice(&(RESERVED_SECTORS as u16).to_le_bytes());
    bs[16] = FAT_COUNT as u8;
    bs[21] = 0xF8;
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[28..32].copy_from_slice(&hidden_sectors.to_le_bytes());
    bs[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    bs[36..40].copy_from_slice(&g.fat_sectors.to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes()); // root cluster (allocated first)
    bs[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo sector
    bs[50..52].copy_from_slice(&6u16.to_le_bytes()); // backup boot sector
    bs[64] = 0x80;
    bs[66] = 0x29;
    bs[67..71].copy_from_slice(&volume_id.to_le_bytes());
    bs[71..82].copy_from_slice(&label);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xAA;

    let mut fsinfo = [0u8; SECTOR];
    fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsinfo[488..492].copy_from_slice(&((g.clusters - used) as u32).to_le_bytes());
    fsinfo[492..496].copy_from_slice(&(next as u32).to_le_bytes());
    fsinfo[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());

    let mut third = [0u8; SECTOR];
    third[510] = 0x55;
    third[511] = 0xAA;

    for base in [0usize, 6] {
        vol[base * SECTOR..(base + 1) * SECTOR].copy_from_slice(&bs);
        vol[(base + 1) * SECTOR..(base + 2) * SECTOR].copy_from_slice(&fsinfo);
        vol[(base + 2) * SECTOR..(base + 3) * SECTOR].copy_from_slice(&third);
    }
    Ok((vol, placements, g))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn short_names() {
        assert_eq!(&short_name("BOOTX64.EFI").unwrap(), b"BOOTX64 EFI");
        assert_eq!(&short_name("EFI").unwrap(), b"EFI        ");
        for bad in [
            "bootx64.efi",
            "TOOLONGNAME.EFI",
            "A.TOOL",
            "",
            ".EFI",
            "A.B.C",
            "A B",
        ] {
            assert!(short_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn geometry_for_the_default_esp() {
        let g = geometry(262_144).unwrap();
        assert_eq!(g.sectors_per_cluster, 1);
        assert!(g.clusters >= MIN_CLUSTERS);
        // FAT holds every cluster plus the two reserved entries.
        assert!(u64::from(g.fat_sectors) * 512 / 4 >= g.clusters + 2);
        assert!(geometry(40_000).is_err());
    }

    #[test]
    fn files_are_contiguous_and_chained() {
        let a = vec![0xAAu8; 3000];
        let b = vec![0xBBu8; 513];
        let (vol, placed, g) = build(
            262_144,
            8192,
            *b"FZKML      ",
            1,
            &[
                ("EFI/BOOT/BOOTX64.EFI", &a),
                ("FZKML/KERNEL.ELF", &b),
                ("FZKML/EMPTY.TXT", &[]),
            ],
        )
        .unwrap();
        for (p, data) in placed.iter().zip([&a[..], &b[..]]) {
            let at = p.first_sector as usize * 512;
            assert_eq!(&vol[at..at + data.len()], data, "{}", p.path);
            // Walk the FAT chain: contiguous, then end of chain.
            let fat = 32 * 512;
            let mut c = ((p.first_sector - g.data_start_sector) / u64::from(g.sectors_per_cluster))
                as u32
                + 2;
            let n = data.len().div_ceil(512 * g.sectors_per_cluster as usize);
            for _ in 1..n {
                let nxt = u32_at(&vol, fat + c as usize * 4);
                assert_eq!(nxt, c + 1);
                c = nxt;
            }
            assert_eq!(u32_at(&vol, fat + c as usize * 4), END_OF_CHAIN);
        }
        assert_eq!(placed[2].first_sector, 0);
        // Second FAT is identical to the first.
        let f = g.fat_sectors as usize * 512;
        assert_eq!(
            vol[32 * 512..32 * 512 + f],
            vol[32 * 512 + f..32 * 512 + 2 * f]
        );
        // Boot sector and its backup agree.
        assert_eq!(vol[0..512], vol[6 * 512..7 * 512]);
    }
}
