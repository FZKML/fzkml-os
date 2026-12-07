//! A 512-byte BIOS boot-sector test stub, hand-assembled.
//!
//! It prints its message to COM1, then writes `exit_value` to the
//! `isa-debug-exit` port and halts. With `hang`, it halts without writing,
//! which lets the harness test its own timeout path.
//!
//! The firmware loads the sector at 0000:7c00 in real mode.

/// Size the image is padded to. SeaBIOS cannot read a disk of one sector.
pub(crate) const IMAGE_BYTES: usize = 1 << 20;

/// Offset of the `mov si, imm16` immediate inside `CODE`.
const SI_IMM: usize = 7;
/// Offset of the `mov al, imm8` immediate (the exit value).
const EXIT_IMM: usize = 0x15;
/// Offset of the two-byte `out 0xf4, al` instruction.
const OUT_EXIT: usize = 0x16;

#[rustfmt::skip]
const CODE: [u8; 0x1b] = [
    0xfa,             // 00 cli
    0xfc,             // 01 cld
    0x31, 0xc0,       // 02 xor ax, ax
    0x8e, 0xd8,       // 04 mov ds, ax
    0xbe, 0x00, 0x00, // 06 mov si, <message address>        (patched)
    0xba, 0xf8, 0x03, // 09 mov dx, 0x3f8                   COM1
    0xac,             // 0c lodsb                           next: al = [si++]
    0x84, 0xc0,       // 0d test al, al
    0x74, 0x03,       // 0f jz done                         -> 0x14
    0xee,             // 11 out dx, al
    0xeb, 0xf8,       // 12 jmp next                        -> 0x0c
    0xb0, 0x00,       // 14 mov al, <exit value>            (patched)  done:
    0xe6, 0xf4,       // 16 out 0xf4, al                    isa-debug-exit
    0xf4,             // 18 hlt                             halt:
    0xeb, 0xfd,       // 19 jmp halt                        -> 0x18
];

/// Builds the padded disk image.
pub(crate) fn image(message: &str, exit_value: u8, hang: bool) -> Result<Vec<u8>, String> {
    if message.bytes().any(|b| b == 0) {
        return Err("message must not contain NUL".into());
    }
    let mut sector = CODE.to_vec();
    let address = 0x7c00 + CODE.len() as u16;
    sector[SI_IMM..SI_IMM + 2].copy_from_slice(&address.to_le_bytes());
    sector[EXIT_IMM] = exit_value;
    if hang {
        // Replace `out 0xf4, al` with two NOPs.
        sector[OUT_EXIT..OUT_EXIT + 2].copy_from_slice(&[0x90, 0x90]);
    }
    sector.extend_from_slice(message.as_bytes());
    sector.push(0);
    if sector.len() > 510 {
        return Err(format!(
            "message too long: sector would be {} bytes",
            sector.len()
        ));
    }
    sector.resize(510, 0);
    sector.extend_from_slice(&[0x55, 0xaa]);
    sector.resize(IMAGE_BYTES, 0);
    Ok(sector)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        let img = image("hi", 0x10, false).unwrap();
        assert_eq!(img.len(), IMAGE_BYTES);
        assert_eq!(&img[510..512], &[0x55, 0xaa]);
        assert_eq!(&img[SI_IMM..SI_IMM + 2], &(0x7c1b_u16).to_le_bytes());
        assert_eq!(img[EXIT_IMM], 0x10);
        assert_eq!(&img[OUT_EXIT..OUT_EXIT + 2], &[0xe6, 0xf4]);
        assert_eq!(&img[0x1b..0x1e], b"hi\0");
    }

    #[test]
    fn hang_removes_exit() {
        let img = image("hi", 0x10, true).unwrap();
        assert_eq!(&img[OUT_EXIT..OUT_EXIT + 2], &[0x90, 0x90]);
    }

    #[test]
    fn rejects_long_or_nul_message() {
        assert!(image(&"x".repeat(500), 0x10, false).is_err());
        assert!(image("a\0b", 0x10, false).is_err());
    }
}
