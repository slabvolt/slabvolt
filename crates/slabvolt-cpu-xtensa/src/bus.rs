//! Memory and bus interface between the Xtensa LX6 hart and the SoC.

/// Why the hart is accessing memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessKind {
    /// Instruction fetch.
    Fetch,
    /// Data load.
    Load,
    /// Data store.
    Store,
    /// Atomic compare-and-swap (`S32C1I`).
    Atomic,
}

/// A failed bus access (unmapped address or device refusal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError {
    /// Faulting byte address.
    pub addr: u32,
}

impl core::fmt::Display for BusError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "bus error at 0x{:08x}", self.addr)
    }
}

impl std::error::Error for BusError {}

/// Memory interface provided by the SoC or test harness to [`crate::XtensaHart`].
pub trait Bus {
    /// Read an 8-bit byte at `addr`.
    fn read8(&mut self, addr: u32, kind: AccessKind) -> Result<u8, BusError>;

    /// Write an 8-bit byte at `addr`.
    fn write8(&mut self, addr: u32, value: u8, kind: AccessKind) -> Result<(), BusError>;

    /// Read a little-endian 16-bit halfword at `addr`.
    fn read16(&mut self, addr: u32, kind: AccessKind) -> Result<u16, BusError> {
        let lo = u16::from(self.read8(addr, kind)?);
        let hi = u16::from(self.read8(addr.wrapping_add(1), kind)?);
        Ok(lo | (hi << 8))
    }

    /// Read a little-endian 32-bit word at `addr`.
    fn read32(&mut self, addr: u32, kind: AccessKind) -> Result<u32, BusError> {
        let b0 = u32::from(self.read8(addr, kind)?);
        let b1 = u32::from(self.read8(addr.wrapping_add(1), kind)?);
        let b2 = u32::from(self.read8(addr.wrapping_add(2), kind)?);
        let b3 = u32::from(self.read8(addr.wrapping_add(3), kind)?);
        Ok(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24))
    }

    /// Write a little-endian 16-bit halfword at `addr`.
    fn write16(&mut self, addr: u32, value: u16, kind: AccessKind) -> Result<(), BusError> {
        self.write8(addr, value as u8, kind)?;
        self.write8(addr.wrapping_add(1), (value >> 8) as u8, kind)
    }

    /// Write a little-endian 32-bit word at `addr`.
    fn write32(&mut self, addr: u32, value: u32, kind: AccessKind) -> Result<(), BusError> {
        self.write8(addr, value as u8, kind)?;
        self.write8(addr.wrapping_add(1), (value >> 8) as u8, kind)?;
        self.write8(addr.wrapping_add(2), (value >> 16) as u8, kind)?;
        self.write8(addr.wrapping_add(3), (value >> 24) as u8, kind)
    }

    /// Fetch one instruction byte at `addr`.
    fn fetch8(&mut self, addr: u32) -> Result<u8, BusError> {
        self.read8(addr, AccessKind::Fetch)
    }
}

/// Simple flat RAM region for unit tests and standalone programs.
#[derive(Debug, Clone)]
pub struct FlatBus {
    base: u32,
    mem: Vec<u8>,
}

impl FlatBus {
    /// Allocate `size` zero-initialized bytes mapped starting at `base`.
    #[must_use]
    pub fn new(base: u32, size: usize) -> Self {
        Self {
            base,
            mem: vec![0; size],
        }
    }

    /// Base address of this memory region.
    #[must_use]
    pub const fn base(&self) -> u32 {
        self.base
    }

    /// Size of this memory region in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mem.len()
    }

    /// Returns `true` if the memory region has zero length.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mem.is_empty()
    }

    /// Load a slice of bytes at `addr`.
    pub fn load_bytes(&mut self, addr: u32, data: &[u8]) -> Result<(), BusError> {
        let off = self.offset(addr)?;
        if off.checked_add(data.len()).is_none_or(|end| end > self.mem.len()) {
            return Err(BusError { addr });
        }
        self.mem[off..off + data.len()].copy_from_slice(data);
        Ok(())
    }

    /// Write a little-endian 32-bit word directly into RAM.
    pub fn store_u32(&mut self, addr: u32, value: u32) -> Result<(), BusError> {
        self.load_bytes(addr, &value.to_le_bytes())
    }

    /// Read a little-endian 32-bit word directly from RAM.
    pub fn load_u32(&self, addr: u32) -> Result<u32, BusError> {
        let off = self.offset(addr)?;
        if off.checked_add(4).is_none_or(|end| end > self.mem.len()) {
            return Err(BusError { addr });
        }
        Ok(u32::from_le_bytes([
            self.mem[off],
            self.mem[off + 1],
            self.mem[off + 2],
            self.mem[off + 3],
        ]))
    }

    fn offset(&self, addr: u32) -> Result<usize, BusError> {
        let rel = addr.checked_sub(self.base).ok_or(BusError { addr })? as usize;
        if rel >= self.mem.len() {
            return Err(BusError { addr });
        }
        Ok(rel)
    }
}

impl Bus for FlatBus {
    fn read8(&mut self, addr: u32, _kind: AccessKind) -> Result<u8, BusError> {
        let off = self.offset(addr)?;
        Ok(self.mem[off])
    }

    fn write8(&mut self, addr: u32, value: u8, _kind: AccessKind) -> Result<(), BusError> {
        let off = self.offset(addr)?;
        self.mem[off] = value;
        Ok(())
    }
}
