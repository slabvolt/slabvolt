//! Classic ESP32 (Xtensa LX6) firmware image validation and segment extraction.

use crate::soc::Esp32Error;

const ESP_IMAGE_MAGIC: u8 = 0xE9;
const ESP32_CHIP_ID: u16 = 0x0000;
const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELF_CLASS_32: u8 = 1;
const ELF_DATA_LSB: u8 = 1;
const EM_XTENSA: u16 = 94;
const PT_LOAD: u32 = 1;

/// Format of a validated classic ESP32 firmware image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Esp32ImageKind {
    /// Espressif ROM/bootloader `.bin` image (magic `0xE9`, chip ID `0x0000`).
    EspBinary,
    /// Little-endian 32-bit Xtensa ELF (`EM_XTENSA = 94`).
    XtensaElf,
}

/// One loadable memory segment extracted from an [`Esp32Image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadSegment {
    /// Target physical/virtual load address in the classic ESP32 address space.
    pub addr: u32,
    /// Initialised bytes to copy at `addr`.
    pub data: Vec<u8>,
    /// Total memory footprint (`>= data.len()`; excess bytes are zero-filled BSS).
    pub mem_len: usize,
}

/// Validated classic ESP32 firmware image ready for the native SoC or QEMU sidecar.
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

    /// Extract all loadable segments for the native classic ESP32 SoC.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::InvalidImage`] if program/segment headers are truncated or out of bounds.
    pub fn segments(&self) -> Result<Vec<LoadSegment>, Esp32Error> {
        match self.kind {
            Esp32ImageKind::XtensaElf => parse_elf_segments(&self.bytes),
            Esp32ImageKind::EspBinary => parse_esp_bin_segments(&self.bytes),
        }
    }
}

fn parse_elf_segments(bytes: &[u8]) -> Result<Vec<LoadSegment>, Esp32Error> {
    if bytes.len() < 52 {
        return Err(Esp32Error::InvalidImage("truncated ELF header".into()));
    }
    let phoff = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]) as usize;
    let phentsize = u16::from_le_bytes([bytes[42], bytes[43]]) as usize;
    let phnum = u16::from_le_bytes([bytes[44], bytes[45]]) as usize;
    if phnum > 0 && phentsize < 32 {
        return Err(Esp32Error::InvalidImage(format!(
            "invalid ELF program header size {phentsize}"
        )));
    }
    let mut out = Vec::with_capacity(phnum);
    for i in 0..phnum {
        let base = phoff
            .checked_add(
                i.checked_mul(phentsize)
                    .ok_or_else(|| Esp32Error::InvalidImage("ELF phoff overflow".into()))?,
            )
            .ok_or_else(|| Esp32Error::InvalidImage("ELF phoff overflow".into()))?;
        let end = base
            .checked_add(32)
            .ok_or_else(|| Esp32Error::InvalidImage("ELF phdr overflow".into()))?;
        if end > bytes.len() {
            return Err(Esp32Error::InvalidImage("truncated ELF program header table".into()));
        }
        let p_type = u32::from_le_bytes([bytes[base], bytes[base + 1], bytes[base + 2], bytes[base + 3]]);
        if p_type != PT_LOAD {
            continue;
        }
        let p_offset =
            u32::from_le_bytes([bytes[base + 4], bytes[base + 5], bytes[base + 6], bytes[base + 7]]) as usize;
        let p_vaddr = u32::from_le_bytes([bytes[base + 8], bytes[base + 9], bytes[base + 10], bytes[base + 11]]);
        let p_paddr = u32::from_le_bytes([bytes[base + 12], bytes[base + 13], bytes[base + 14], bytes[base + 15]]);
        let p_filesz =
            u32::from_le_bytes([bytes[base + 16], bytes[base + 17], bytes[base + 18], bytes[base + 19]]) as usize;
        let p_memsz =
            u32::from_le_bytes([bytes[base + 20], bytes[base + 21], bytes[base + 22], bytes[base + 23]]) as usize;
        if p_memsz == 0 && p_filesz == 0 {
            continue;
        }
        let data_end = p_offset
            .checked_add(p_filesz)
            .ok_or_else(|| Esp32Error::InvalidImage("ELF segment size overflow".into()))?;
        if data_end > bytes.len() {
            return Err(Esp32Error::InvalidImage("truncated ELF PT_LOAD segment".into()));
        }
        let addr = if p_paddr != 0 { p_paddr } else { p_vaddr };
        out.push(LoadSegment {
            addr,
            data: bytes[p_offset..data_end].to_vec(),
            mem_len: p_memsz.max(p_filesz),
        });
    }
    Ok(out)
}

fn parse_esp_bin_segments(bytes: &[u8]) -> Result<Vec<LoadSegment>, Esp32Error> {
    if bytes.len() < 24 {
        return Err(Esp32Error::InvalidImage("truncated ESP32 image header".into()));
    }
    let seg_count = usize::from(bytes[1]);
    let mut pos = 24usize;
    let mut out = Vec::with_capacity(seg_count);
    for idx in 0..seg_count {
        let hdr_end = pos
            .checked_add(8)
            .ok_or_else(|| Esp32Error::InvalidImage("ESP32 segment header overflow".into()))?;
        if hdr_end > bytes.len() {
            return Err(Esp32Error::InvalidImage(format!(
                "truncated ESP32 image: missing header for segment {idx} of {seg_count}"
            )));
        }
        let load_addr = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        let data_len = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos = hdr_end;
        let seg_end = pos
            .checked_add(data_len)
            .ok_or_else(|| Esp32Error::InvalidImage("ESP32 segment length overflow".into()))?;
        if seg_end > bytes.len() {
            return Err(Esp32Error::InvalidImage(format!(
                "truncated ESP32 image: segment {idx} needs {data_len} bytes at offset {pos}"
            )));
        }
        out.push(LoadSegment {
            addr: load_addr,
            data: bytes[pos..seg_end].to_vec(),
            mem_len: data_len,
        });
        pos = seg_end;
    }
    Ok(out)
}
