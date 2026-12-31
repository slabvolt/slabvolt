//! Parallel ROM (`rust:parallel-rom`, W27C512-12) and SRAM (`rust:sram`, HM62256).

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange, NetId};

/// Power-up state policy for volatile digital storage (SRAM and 74HC574).
///
/// Real SRAM and 74HC574 flip-flops do not clear themselves on power-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerUpState {
    /// Every uninitialized bit starts as [`Logic::Unknown`].
    Unknown,
    /// Deterministically pseudo-random initial bytes derived from `seed`.
    Seeded(u64),
}

/// SplitMix64 step for deterministic non-zero power-up seeding.
pub(crate) const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Pin bundle for [`ParallelRom`] (W27C512: 16 address lines, 8 data outputs, active-low `/CE` and `/OE`).
#[derive(Debug, Clone, Copy)]
pub struct ParallelRomPins {
    /// Address bus A0..A15 (LSB first).
    pub a: [NetId; 16],
    /// Data output drivers Q0..Q7 (LSB first).
    pub q_drv: [DriverId; 8],
    /// Active-low chip enable (`/CE`).
    pub ce: NetId,
    /// Active-low output enable (`/OE`).
    pub oe: NetId,
}

/// Parallel EEPROM/ROM model (Winbond W27C512-12 default timings).
///
/// Timings from Winbond W27C512 datasheet §12 Read Operation AC Characteristics:
/// `t_acc = t_ce = 120 ns`, `t_oe = 55 ns`, `t_df = 30 ns` (also used for `/CE` high float).
pub struct ParallelRom {
    name: String,
    pins: ParallelRomPins,
    image: Vec<u8>,
    t_acc: SimTime,
    t_oe: SimTime,
    t_df: SimTime,
    ce_low_at: SimTime,
    oe_low_at: SimTime,
    addr_changed_at: SimTime,
}

impl ParallelRom {
    /// Construct a W27C512-12 (120 ns speed grade) ROM loaded with `image`.
    /// Unfilled addresses above `image.len()` read as `0xFF` (erased EEPROM).
    #[must_use]
    pub fn w27c512_12(name: impl Into<String>, pins: ParallelRomPins, image: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            pins,
            image,
            t_acc: SimTime::from_ns(120),
            t_oe: SimTime::from_ns(55),
            t_df: SimTime::from_ns(30),
            ce_low_at: SimTime::ZERO,
            oe_low_at: SimTime::ZERO,
            addr_changed_at: SimTime::ZERO,
        }
    }

    fn update(&self, ctx: &mut DigitalCtx<'_>, delay: SimTime) {
        let ce_low = ctx.read(self.pins.ce).is_low();
        let oe_low = ctx.read(self.pins.oe).is_low();
        if !ce_low || !oe_low {
            ctx.tristate_bus_after(&self.pins.q_drv, self.t_df);
            return;
        }
        match ctx.read_bus(&self.pins.a) {
            Some(addr) => {
                let byte = self.image.get(addr as usize).copied().unwrap_or(0xFF);
                ctx.drive_byte_after(&self.pins.q_drv, byte, delay);
            }
            None => {
                for &drv in &self.pins.q_drv {
                    ctx.drive_after(drv, Logic::Unknown, delay);
                }
            }
        }
    }
}

impl DigitalDevice for ParallelRom {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        self.update(ctx, self.t_acc);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        let now = ctx.now();
        if change.net == self.pins.ce && change.next.is_low() {
            self.ce_low_at = now;
        } else if change.net == self.pins.oe && change.next.is_low() {
            self.oe_low_at = now;
        } else if self.pins.a.contains(&change.net) {
            self.addr_changed_at = now;
        }
        let ready_ps = (self.ce_low_at.0 + self.t_acc.0)
            .max(self.oe_low_at.0 + self.t_oe.0)
            .max(self.addr_changed_at.0 + self.t_acc.0);
        let delay = SimTime(ready_ps.saturating_sub(now.0));
        self.update(ctx, delay);
    }
}

/// Pin bundle for [`Sram`] (HM62256: 15 address lines = 32 KB, 8-bit bidirectional data bus).
#[derive(Debug, Clone, Copy)]
pub struct SramPins {
    /// Address bus A0..A14 (LSB first).
    pub a: [NetId; 15],
    /// Data bus nets D0..D7 (LSB first).
    pub d: [NetId; 8],
    /// Data bus output drivers D0..D7 (LSB first).
    pub d_drv: [DriverId; 8],
    /// Active-low chip select (`/CS`).
    pub cs: NetId,
    /// Active-low output enable (`/OE`).
    pub oe: NetId,
    /// Active-low write enable (`/WE`).
    pub we: NetId,
}

/// 32 KB asynchronous static RAM (Hitachi HM62256LP-70).
///
/// Powers up according to [`PowerUpState`] — never silently cleared to zero.
pub struct Sram {
    name: String,
    pins: SramPins,
    cells: Vec<Option<u8>>,
    t_aa: SimTime,
    t_oe: SimTime,
    t_hz: SimTime,
}

impl Sram {
    /// Construct a 32 KB HM62256 SRAM with the given [`PowerUpState`].
    #[must_use]
    pub fn new(name: impl Into<String>, pins: SramPins, power_up: PowerUpState) -> Self {
        let cells = match power_up {
            PowerUpState::Unknown => vec![None; 32 * 1024],
            PowerUpState::Seeded(seed) => {
                let mut state = seed ^ 0x5A5A_A5A5_1357_9BDF;
                (0..32 * 1024)
                    .map(|_| {
                        state = splitmix64(state);
                        Some((state & 0xFF) as u8)
                    })
                    .collect()
            }
        };
        Self {
            name: name.into(),
            pins,
            cells,
            t_aa: SimTime::from_ns(70),
            t_oe: SimTime::from_ns(35),
            t_hz: SimTime::from_ns(25),
        }
    }

    /// Inspect the stored byte at `addr` (`0..32768`), or `None` if still unknown.
    #[must_use]
    pub fn peek(&self, addr: u16) -> Option<u8> {
        self.cells.get(addr as usize).copied().flatten()
    }

    fn drive_read(&self, ctx: &mut DigitalCtx<'_>, delay: SimTime) {
        match ctx.read_bus(&self.pins.a) {
            Some(addr) => match self.cells[addr as usize] {
                Some(byte) => ctx.drive_byte_after(&self.pins.d_drv, byte, delay),
                None => {
                    for &drv in &self.pins.d_drv {
                        ctx.drive_after(drv, Logic::Unknown, delay);
                    }
                }
            },
            None => {
                for &drv in &self.pins.d_drv {
                    ctx.drive_after(drv, Logic::Unknown, delay);
                }
            }
        }
    }
}

impl DigitalDevice for Sram {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        if ctx.read(self.pins.cs).is_low() && ctx.read(self.pins.oe).is_low() && ctx.read(self.pins.we).is_high() {
            self.drive_read(ctx, self.t_aa);
        } else {
            ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
        }
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        let cs_low = ctx.read(self.pins.cs).is_low();
        let oe_low = ctx.read(self.pins.oe).is_low();
        let we_low = ctx.read(self.pins.we).is_low();

        // Latch write on rising edge of /WE (while /CS low) or rising edge of /CS (while /WE low).
        let write_end = (change.net == self.pins.we && change.is_rising() && cs_low)
            || (change.net == self.pins.cs && change.is_rising() && we_low);
        if write_end && let Some(addr) = ctx.read_bus(&self.pins.a) {
            self.cells[addr as usize] = ctx.read_byte(&self.pins.d);
        }

        // Write cycle immediately tri-states SRAM outputs.
        if cs_low && we_low {
            ctx.tristate_bus_after(&self.pins.d_drv, self.t_hz);
            return;
        }

        if cs_low && oe_low && ctx.read(self.pins.we).is_high() {
            let delay = if change.net == self.pins.oe && change.is_falling() {
                self.t_oe
            } else {
                self.t_aa
            };
            self.drive_read(ctx, delay);
        } else {
            ctx.tristate_bus_after(&self.pins.d_drv, self.t_hz);
        }
    }
}
