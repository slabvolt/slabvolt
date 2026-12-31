//! Grant Searle 32K-RAM compatible Z80 breadboard wired on [`DigitalKernel`].
//!
//! Decode table:
//! - `0x0000..0x7FFF`: U2 W27C512 ROM (`/CE = A15 OR /MREQ`, U4.g1; ROM A15 tied low)
//! - `0x8000..0xFFFF`: U3 HM62256 SRAM (`/CS = (NOT A15) OR /MREQ`, U5.g1 + U4.g2)
//! - I/O write `0x00..0x7F`: U7 74HC574 LED latch (`CLK = (/IORQ OR /WR) OR A7`, U4.g3 + U4.g4)
//! - I/O `0x80/0x81`: U6 HD63B50P ACIA (`E = NOT /IORQ`, `CS0 = /M1`, `CS1 = A7`, `/CS2 = A6`, `RS = A0`, `R/W = /WR`)

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalKernel, DigitalWarning, Logic, NetId, WeakPull};

use crate::{
    ClockOscillator, DigitalInverter, DigitalOrGate, HCT04_TPD, HCT32_TPD, Hc574, Hc574Pins, Mc6850Acia, Mc6850Pins,
    ParallelRom, ParallelRomPins, PowerUpState, Sram, SramPins, UartHeader, UartHeaderPins, UartHost, Z80Cpu, Z80Pins,
};

/// Configuration for [`Z80Breadboard`].
#[derive(Debug, Clone, Copy)]
pub struct Z80BreadboardConfig {
    /// CPU system clock (`X1`, default 3.6864 MHz).
    pub cpu_clock_hz: f64,
    /// ACIA RXCLK/TXCLK (`X2`, default 921.6 kHz, within the 1.5 MHz datasheet maximum).
    pub acia_clock_hz: f64,
    /// SRAM power-up state (unknown or deterministically seeded; never zero-cleared).
    pub sram_power_up: PowerUpState,
    /// 74HC574 LED latch power-up state (unknown or deterministically seeded).
    pub latch_power_up: PowerUpState,
    /// Whether the 10 kΩ pull-up resistor on `rxd` is fitted.
    pub rxd_pull_up: bool,
}

impl Default for Z80BreadboardConfig {
    fn default() -> Self {
        Self {
            cpu_clock_hz: 3_686_400.0,
            acia_clock_hz: 921_600.0,
            sram_power_up: PowerUpState::Seeded(0x51AB_7017),
            latch_power_up: PowerUpState::Unknown,
            rxd_pull_up: true,
        }
    }
}

/// Complete Grant Searle Z80 breadboard digital simulation.
pub struct Z80Breadboard {
    kernel: DigitalKernel,
    uart: UartHost,
    led_nets: [NetId; 8],
}

impl Z80Breadboard {
    /// Build and initialize the breadboard with `rom_image` loaded into U2 (W27C512-12).
    #[must_use]
    pub fn new(rom_image: Vec<u8>, cfg: Z80BreadboardConfig) -> Self {
        let mut k = DigitalKernel::new();

        // Rails / constant ties
        let gnd = k.add_net("gnd");
        let vcc = k.add_net("vcc");
        let d_gnd = k.add_driver(gnd);
        let d_vcc = k.add_driver(vcc);
        k.drive_at(d_gnd, Logic::Low, SimTime::ZERO);
        k.drive_at(d_vcc, Logic::High, SimTime::ZERO);

        // Clocks and reset
        let clk = k.add_net("clk");
        let acia_clk = k.add_net("acia_clk");
        let reset = k.add_net("reset");
        let int = k.add_net_with_pull("int", WeakPull::PullUp); // R2 4.7 kΩ pull-up
        let d_reset = k.add_driver(reset);
        // Hold /RESET low for 10 µs (fast digital power-on reset pulse), then release high.
        k.drive_at(d_reset, Logic::Low, SimTime::ZERO);
        k.drive_at(d_reset, Logic::High, SimTime::from_us(10));

        // Buses
        let a: [NetId; 16] = std::array::from_fn(|i| k.add_net(&format!("a{i}")));
        let d: [NetId; 8] = std::array::from_fn(|i| k.add_net(&format!("d{i}")));
        let led_nets: [NetId; 8] = std::array::from_fn(|i| k.add_net(&format!("led{i}")));

        // Z80 control signals
        let m1 = k.add_net("m1");
        let mreq = k.add_net("mreq");
        let iorq = k.add_net("iorq");
        let rd = k.add_net("rd");
        let wr = k.add_net("wr");
        let rfsh = k.add_net("rfsh");
        let halt = k.add_net("halt");

        // Decode glue nets
        let not_a15 = k.add_net("not_a15");
        let rom_ce = k.add_net("rom_ce");
        let ram_cs = k.add_net("ram_cs");
        let iorq_or_wr = k.add_net("iorq_or_wr");
        let latch_clk = k.add_net("latch_clk");
        let acia_e = k.add_net("acia_e");

        // UART nets
        let txd = k.add_net("txd");
        let rxd = k.add_net_with_pull(
            "rxd",
            if cfg.rxd_pull_up {
                WeakPull::PullUp
            } else {
                WeakPull::None
            },
        );

        // X1: 3.6864 MHz CPU clock; X2: ACIA data clock (default 921.6 kHz <= 1.5 MHz)
        let clk_drv = k.add_driver(clk);
        let acia_clk_drv = k.add_driver(acia_clk);
        k.add_device(Box::new(ClockOscillator::new("X1", clk_drv, cfg.cpu_clock_hz)), &[]);
        k.add_device(
            Box::new(ClockOscillator::new("X2", acia_clk_drv, cfg.acia_clock_hz)),
            &[],
        );

        // U5: 74HCT04 inverters (g1: NOT A15, g2: E = NOT /IORQ)
        let not_a15_drv = k.add_driver(not_a15);
        let acia_e_drv = k.add_driver(acia_e);
        k.add_device(
            Box::new(DigitalInverter::new("U5.g1", a[15], not_a15_drv, HCT04_TPD)),
            &[a[15]],
        );
        k.add_device(
            Box::new(DigitalInverter::new("U5.g2", iorq, acia_e_drv, HCT04_TPD)),
            &[iorq],
        );

        // U4: 74HCT32 quad 2-input OR gates
        let rom_ce_drv = k.add_driver(rom_ce);
        let ram_cs_drv = k.add_driver(ram_cs);
        let iorq_or_wr_drv = k.add_driver(iorq_or_wr);
        let latch_clk_drv = k.add_driver(latch_clk);
        k.add_device(
            Box::new(DigitalOrGate::new("U4.g1", a[15], mreq, rom_ce_drv, HCT32_TPD)),
            &[a[15], mreq],
        );
        k.add_device(
            Box::new(DigitalOrGate::new("U4.g2", not_a15, mreq, ram_cs_drv, HCT32_TPD)),
            &[not_a15, mreq],
        );
        k.add_device(
            Box::new(DigitalOrGate::new("U4.g3", iorq, wr, iorq_or_wr_drv, HCT32_TPD)),
            &[iorq, wr],
        );
        k.add_device(
            Box::new(DigitalOrGate::new("U4.g4", iorq_or_wr, a[7], latch_clk_drv, HCT32_TPD)),
            &[iorq_or_wr, a[7]],
        );

        // U1: Z84C0008PEC Z80 CPU
        let z80_pins = Z80Pins {
            clk,
            reset,
            int,
            nmi: vcc,
            wait: vcc,
            a_drv: a.map(|n| k.add_driver(n)),
            d,
            d_drv: d.map(|n| k.add_driver(n)),
            m1_drv: k.add_driver(m1),
            mreq_drv: k.add_driver(mreq),
            iorq_drv: k.add_driver(iorq),
            rd_drv: k.add_driver(rd),
            wr_drv: k.add_driver(wr),
            rfsh_drv: k.add_driver(rfsh),
            halt_drv: k.add_driver(halt),
        };
        k.add_device(Box::new(Z80Cpu::new("U1", z80_pins)), &[clk, vcc]);

        // U2: W27C512-12 ROM (pin 1 A15 tied to GND -> lower 32 KB)
        let mut rom_a = [gnd; 16];
        rom_a[..15].copy_from_slice(&a[..15]);
        let rom_q_drv = d.map(|n| k.add_driver(n));
        let mut rom_watches = vec![rom_ce, rd];
        rom_watches.extend(&a[..15]);
        k.add_device(
            Box::new(ParallelRom::w27c512_12(
                "U2",
                ParallelRomPins {
                    a: rom_a,
                    q_drv: rom_q_drv,
                    ce: rom_ce,
                    oe: rd,
                },
                rom_image,
            )),
            &rom_watches,
        );

        // U3: HM62256 32 KB SRAM (powers up unknown or seeded)
        let ram_a: [NetId; 15] = std::array::from_fn(|i| a[i]);
        let ram_d_drv = d.map(|n| k.add_driver(n));
        let mut ram_watches = vec![ram_cs, rd, wr];
        ram_watches.extend(ram_a);
        ram_watches.extend(d);
        k.add_device(
            Box::new(Sram::new(
                "U3",
                SramPins {
                    a: ram_a,
                    d,
                    d_drv: ram_d_drv,
                    cs: ram_cs,
                    oe: rd,
                    we: wr,
                },
                cfg.sram_power_up,
            )),
            &ram_watches,
        );

        // U7: 74HC574 octal D-type flip-flop driving LEDs (OE tied low)
        let latch_q_drv = led_nets.map(|n| k.add_driver(n));
        let mut latch_watches = vec![latch_clk, gnd];
        latch_watches.extend(d);
        k.add_device(
            Box::new(Hc574::new(
                "U7",
                Hc574Pins {
                    clk: latch_clk,
                    oe: gnd,
                    d,
                    q_drv: latch_q_drv,
                },
                cfg.latch_power_up,
            )),
            &latch_watches,
        );

        // U6: HD63B50P 6850 ACIA (I/O 0x80/0x81)
        let acia_pins = Mc6850Pins {
            e: acia_e,
            cs0: m1,
            cs1: a[7],
            cs2: a[6],
            rs: a[0],
            rw: wr,
            d,
            d_drv: d.map(|n| k.add_driver(n)),
            txclk: acia_clk,
            rxclk: acia_clk,
            txdata_drv: k.add_driver(txd),
            rxdata: rxd,
            irq_drv: k.add_driver(int),
            cts: gnd,
            dcd: gnd,
        };
        k.add_device(Box::new(Mc6850Acia::new("U6", acia_pins)), &[acia_e, wr, acia_clk, rxd]);

        // J1: 1x3 UART header + host serial monitor at acia_clock_hz / 16 baud (57600 baud at 921.6 kHz)
        let baud = (cfg.acia_clock_hz / 16.0).round().max(1.0) as u32;
        let uart = UartHost::new();
        let rxd_drv = k.add_driver(rxd);
        k.add_device(
            Box::new(UartHeader::new(
                "J1",
                UartHeaderPins { txd, rxd_drv },
                baud,
                uart.clone(),
            )),
            &[txd],
        );

        k.initialize();
        Self {
            kernel: k,
            uart,
            led_nets,
        }
    }

    /// Advance the breadboard simulation to `limit`.
    pub fn run_until(&mut self, limit: SimTime) {
        self.kernel.run_until(limit);
    }

    /// Host-side UART handle (read board TX, inject board RX).
    #[must_use]
    pub fn uart(&self) -> &UartHost {
        &self.uart
    }

    /// Current 8-bit value on the 74HC574 LED outputs (`Q0..Q7`), or `None` if any bit is unknown/HighZ.
    #[must_use]
    pub fn led_latch_byte(&self) -> Option<u8> {
        let mut out = 0u8;
        for (bit, &net) in self.led_nets.iter().enumerate() {
            if self.kernel.net_value(net).as_bool()? {
                out |= 1 << bit;
            }
        }
        Some(out)
    }

    /// Warnings recorded by digital devices (clock limits, floating RXD, R/W hold).
    #[must_use]
    pub fn warnings(&self) -> &[DigitalWarning] {
        self.kernel.warnings()
    }

    /// Direct read-only access to the underlying [`DigitalKernel`].
    #[must_use]
    pub fn kernel(&self) -> &DigitalKernel {
        &self.kernel
    }
}
