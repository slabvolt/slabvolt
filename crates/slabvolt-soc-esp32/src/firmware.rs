//! Classic ESP32 (Xtensa LX6) firmware image validation.

use crate::soc::Esp32Error;

const ESP_IMAGE_MAGIC: u8 = 0xE9;
const ESP32_CHIP_ID: u16 = 0x0000;
const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELF_CLASS_32: u8 = 1;
const ELF_DATA_LSB: u8 = 1;
const EM_XTENSA: u16 = 94;

/// Format of a validated classic ESP32 firmware image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Esp32ImageKind {
    /// Espressif ROM/bootloader `.bin` image (magic `0xE9`, chip ID `0x0000`).
    EspBinary,
    /// Little-endian 32-bit Xtensa ELF (`EM_XTENSA = 94`).
    XtensaElf,
}

/// Validated classic ESP32 firmware image ready for the QEMU sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Esp32Image {
    kind: Esp32ImageKind,
    entry_point: u32,
    bytes: Vec<u8>,
}

impl Esp32Image {
    /// Parse and validate a classic ESP32 `.bin` image or Xtensa ELF32 file.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::InvalidImage`] if the bytes are neither a classic ESP32
    /// ROM binary image nor a little-endian Xtensa ELF32 image.
    pub fn parse(bytes: &[u8]) -> Result<Self, Esp32Error> {
        if bytes.len() >= 52 && bytes[0..4] == ELF_MAGIC {
            if bytes[4] != ELF_CLASS_32 || bytes[5] != ELF_DATA_LSB {
                return Err(Esp32Error::InvalidImage(
                    "expected 32-bit little-endian ELF for classic ESP32".into(),
                ));
            }
            let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
            if machine != EM_XTENSA {
                return Err(Esp32Error::InvalidImage(format!(
                    "expected Xtensa ELF (e_machine={EM_XTENSA}), got e_machine={machine}"
                )));
            }
            let entry_point = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
            return Ok(Self {
                kind: Esp32ImageKind::XtensaElf,
                entry_point,
                bytes: bytes.to_vec(),
            });
        }

        if bytes.len() >= 24 && bytes[0] == ESP_IMAGE_MAGIC {
            let chip_id = u16::from_le_bytes([bytes[12], bytes[13]]);
            if chip_id != ESP32_CHIP_ID {
                return Err(Esp32Error::InvalidImage(format!(
                    "expected classic ESP32 chip_id 0x{ESP32_CHIP_ID:04x}, got 0x{chip_id:04x}"
                )));
            }
            let entry_point = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            return Ok(Self {
                kind: Esp32ImageKind::EspBinary,
                entry_point,
                bytes: bytes.to_vec(),
            });
        }

        Err(Esp32Error::InvalidImage(
            "unrecognised firmware header (expected ESP32 0xE9 image or Xtensa ELF32)".into(),
        ))
    }

    /// Detected firmware format.
    #[must_use]
    pub const fn kind(&self) -> Esp32ImageKind {
        self.kind
    }

    /// Entry-point address recorded in the image header.
    #[must_use]
    pub const fn entry_point(&self) -> u32 {
        self.entry_point
    }

    /// Raw image bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}
