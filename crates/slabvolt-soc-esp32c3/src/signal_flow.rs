//! Live signal-flow route derivation (G2) and memory/hex snapshot with sampled
//! access heat (G3) for the ESP32-C3 SoC.
//!
//! Every route is derived directly from the live peripheral and IO MUX/GPIO
//! matrix register state of [`Esp32c3`], never hard-coded to a demo. Memory
//! access heat is computed by comparing 64-bit page digests at UI snapshot
//! boundaries rather than hooking [`slabvolt_cpu_riscv::Bus::read`] or
//! [`slabvolt_cpu_riscv::Bus::write`], keeping the hart hot path untouched.

use std::collections::BTreeSet;

use slabvolt_cpu_riscv::{compressed, decode};

use crate::cache;
use crate::gpio::{self, GPIO_COUNT, io_mux, pin_reg};
use crate::intmatrix::{self, SOURCE_COUNT};
use crate::ledc;
use crate::map;
use crate::saradc;
use crate::soc::Esp32c3;
use crate::uart;

/// SRAM heat page size (4 KiB -> 100 pages across 400 KiB SRAM).
pub const SRAM_HEAT_PAGE: usize = 4096;
/// Flash heat page size (64 KiB -> 64 pages across 4 MiB flash, matching MMU pages).
pub const FLASH_HEAT_PAGE: usize = 65536;
/// RTC fast memory heat page size (4 KiB -> 2 pages across 8 KiB RTC fast).
pub const RTC_HEAT_PAGE: usize = 4096;
/// Heat decay multiplier applied per snapshot frame.
const HEAT_DECAY: f32 = 0.88;

/// Logical block in the ESP32-C3 chip view diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockId {
    /// External GPIO0..21 pads.
    Pads,
    /// IO MUX (direct function 0 vs GPIO matrix function 1, pulls, drive).
    IoMux,
    /// GPIO matrix (`OUT_SEL` / `IN_SEL`).
    GpioMatrix,
    /// GPIO controller (`GPIO_OUT`, `GPIO_IN`, pin interrupts).
    Gpio,
    /// LED PWM controller (LEDC).
    Ledc,
    /// SAR ADC (fixed analog pads GPIO0..5).
    SarAdc,
    /// UART0 controller.
    Uart0,
    /// UART1 controller.
    Uart1,
    /// I2C0 controller.
    I2c0,
    /// GPSPI2 controller.
    Spi2,
    /// Timer groups TIMG0/TIMG1.
    Timg,
    /// System timer (SYSTIMER).
    Systimer,
    /// Interrupt matrix & CPU interrupt controller.
    IntMatrix,
    /// APB peripheral bus.
    ApbBus,
    /// RV32IMC CPU hart.
    Cpu,
    /// Instruction cache & 128-entry MMU.
    CacheMmu,
    /// Internal 400 KiB SRAM (IRAM/DRAM).
    Sram,
    /// Internal 384 KiB mask ROM.
    Rom,
    /// 8 KiB RTC fast memory.
    RtcFast,
    /// External 4 MiB SPI NOR flash.
    SpiFlash,
    /// Unmodelled GDMA block (shown muted).
    Dma,
    /// Unmodelled I2S block (shown muted).
    I2s,
    /// Unmodelled TWAI/CAN block (shown muted).
    Twai,
    /// Unmodelled temperature sensor block (shown muted).
    TempSensor,
    /// Unmodelled Wi-Fi / BLE radio block (shown muted).
    Wireless,
}

impl BlockId {
    /// Stable diagram identifier string matching the TOML chip diagram.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pads => "pads",
            Self::IoMux => "io_mux",
            Self::GpioMatrix => "gpio_matrix",
            Self::Gpio => "gpio",
            Self::Ledc => "ledc",
            Self::SarAdc => "saradc",
            Self::Uart0 => "uart0",
            Self::Uart1 => "uart1",
            Self::I2c0 => "i2c0",
            Self::Spi2 => "spi2",
            Self::Timg => "timg",
            Self::Systimer => "systimer",
            Self::IntMatrix => "intmatrix",
            Self::ApbBus => "apb_bus",
            Self::Cpu => "cpu",
            Self::CacheMmu => "cache_mmu",
            Self::Sram => "sram",
            Self::Rom => "rom",
            Self::RtcFast => "rtc_fast",
            Self::SpiFlash => "spi_flash",
            Self::Dma => "dma",
            Self::I2s => "i2s",
            Self::Twai => "twai",
            Self::TempSensor => "temp_sensor",
            Self::Wireless => "wireless",
        }
    }

    /// Parse a diagram block identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "pads" => Self::Pads,
            "io_mux" => Self::IoMux,
            "gpio_matrix" => Self::GpioMatrix,
            "gpio" => Self::Gpio,
            "ledc" => Self::Ledc,
            "saradc" => Self::SarAdc,
            "uart0" => Self::Uart0,
            "uart1" => Self::Uart1,
            "i2c0" => Self::I2c0,
            "spi2" => Self::Spi2,
            "timg" => Self::Timg,
            "systimer" => Self::Systimer,
            "intmatrix" => Self::IntMatrix,
            "apb_bus" => Self::ApbBus,
            "cpu" => Self::Cpu,
            "cache_mmu" => Self::CacheMmu,
            "sram" => Self::Sram,
            "rom" => Self::Rom,
            "rtc_fast" => Self::RtcFast,
            "spi_flash" => Self::SpiFlash,
            "dma" => Self::Dma,
            "i2s" => Self::I2s,
            "twai" => Self::Twai,
            "temp_sensor" => Self::TempSensor,
            "wireless" => Self::Wireless,
            _ => return None,
        })
    }

    /// Whether this block is modelled in `slabvolt-soc-esp32c3`.
    #[must_use]
    pub const fn is_modelled(self) -> bool {
        !matches!(
            self,
            Self::Dma | Self::I2s | Self::Twai | Self::TempSensor | Self::Wireless
        )
    }
}

/// Category of a derived signal route (used for colour-coded chip view highlights).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteKind {
    /// Peripheral or GPIO digital output path.
    DigitalOutput,
    /// Digital input path from pad into GPIO or a peripheral.
    DigitalInput,
    /// Fixed analog pad into SAR ADC (no GPIO matrix hop).
    AnalogInput,
    /// Interrupt source through the interrupt matrix into the CPU.
    Interrupt,
    /// Memory / flash cache path.
    MemoryBus,
}

/// One hop in a derived [`SignalRoute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteHop {
    /// Block traversed by this hop.
    pub block: BlockId,
    /// Short label for the hop.
    pub label: String,
    /// Register or signal detail for the hop.
    pub detail: String,
}

/// One decoded register field backing a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedField {
    /// Register or field name (e.g. `OUT_SEL`, `MCU_SEL`).
    pub name: String,
    /// Formatted value.
    pub value: String,
    /// Short explanation of the decoded state.
    pub note: String,
}

/// One live signal route derived from the ESP32-C3 register state.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalRoute {
    /// Stable identifier for focusing/selection.
    pub id: String,
    /// Associated GPIO pin number, if this route touches a pad.
    pub pin: Option<u8>,
    /// Route category for colour coding.
    pub kind: RouteKind,
    /// Ordered hops from source to destination.
    pub hops: Vec<RouteHop>,
    /// Current digital level, if applicable.
    pub level: Option<bool>,
    /// Current analog voltage in volts, if applicable.
    pub analog_v: Option<f64>,
    /// Human-readable one-line summary of the route.
    pub summary: String,
    /// Read-only decoded register fields that produced this route.
    pub fields: Vec<DecodedField>,
}

/// Live state of one mapped interrupt source in the interrupt matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptActivity {
    /// Interrupt source number (0..62).
    pub source: u8,
    /// Human-readable source name.
    pub name: String,
    /// Mapped CPU interrupt line (1..31).
    pub cpu_line: u8,
    /// Whether the source is currently pending.
    pub pending: bool,
    /// Whether the mapped CPU line is enabled.
    pub enabled: bool,
    /// Configured CPU line priority (0..15).
    pub priority: u8,
}

/// Full chip-view snapshot derived from [`Esp32c3`] registers.
#[derive(Debug, Clone, PartialEq)]
pub struct ChipFlowSnapshot {
    /// Active signal routes.
    pub routes: Vec<SignalRoute>,
    /// Mapped interrupt sources.
    pub interrupts: Vec<InterruptActivity>,
    /// Count of distinct unmodelled peripheral addresses accessed by firmware.
    pub unmodelled_accesses: usize,
    /// Distinct blocks currently participating in at least one active route.
    pub active_blocks: Vec<BlockId>,
    /// Current CPU program counter.
    pub cpu_pc: u32,
    /// Current CPU stack pointer (`x2`).
    pub cpu_sp: u32,
}

/// Human-readable name for a modelled ESP32-C3 interrupt source.
#[must_use]
pub fn interrupt_source_name(src: u8) -> &'static str {
    match src {
        intmatrix::source::GPIO => "GPIO_INTR",
        intmatrix::source::GPIO_NMI => "GPIO_NMI",
        intmatrix::source::SPI2 => "SPI2_INTR",
        intmatrix::source::UART0 => "UART0_INTR",
        intmatrix::source::UART1 => "UART1_INTR",
        intmatrix::source::LEDC => "LEDC_INTR",
        intmatrix::source::RTC_CORE => "RTC_CORE_INTR",
        intmatrix::source::I2C_EXT0 => "I2C_EXT0_INTR",
        intmatrix::source::TG0_T0 => "TG0_T0_INTR",
        intmatrix::source::TG0_WDT => "TG0_WDT_INTR",
        intmatrix::source::TG1_T0 => "TG1_T0_INTR",
        intmatrix::source::TG1_WDT => "TG1_WDT_INTR",
        intmatrix::source::SYSTIMER_TARGET0 => "SYSTIMER_T0",
        intmatrix::source::SYSTIMER_TARGET1 => "SYSTIMER_T1",
        intmatrix::source::SYSTIMER_TARGET2 => "SYSTIMER_T2",
        intmatrix::source::APB_ADC => "APB_ADC_INTR",
        intmatrix::source::FROM_CPU_INTR0 => "CPU_INTR0",
        intmatrix::source::FROM_CPU_INTR1 => "CPU_INTR1",
        intmatrix::source::FROM_CPU_INTR2 => "CPU_INTR2",
        intmatrix::source::FROM_CPU_INTR3 => "CPU_INTR3",
        _ => "INTR_SRC",
    }
}

/// Derive a complete [`ChipFlowSnapshot`] from the live registers of `soc`.
#[must_use]
pub fn chip_flow_snapshot(soc: &Esp32c3) -> ChipFlowSnapshot {
    let mut routes = Vec::new();
    let mut active = BTreeSet::new();
    active.insert(BlockId::Cpu);

    let enable_reg = soc.bus.gpio.read(gpio::reg::ENABLE).unwrap_or(0);
    let out_reg = soc.bus.gpio.read(gpio::reg::OUT).unwrap_or(0);
    let in_reg = soc.bus.gpio.read(gpio::reg::IN).unwrap_or(0);
    let pcpu_int = soc.bus.gpio.read(gpio::reg::PCPU_INT).unwrap_or(0);
    let pcpu_nmi = soc.bus.gpio.read(gpio::reg::PCPU_NMI_INT).unwrap_or(0);
    let gpio_status = soc.bus.gpio.read(gpio::reg::STATUS).unwrap_or(0);
    let uart0_baud = soc.bus.uart0.baud(uart::APB_HZ);
    let uart1_baud = soc.bus.uart1.baud(uart::APB_HZ);

    for pin in 0..GPIO_COUNT {
        let pin_u8 = pin as u8;
        let mux = soc.bus.gpio.io_mux_read(4 + 4 * pin as u32).unwrap_or(0);
        let mcu_sel = (mux >> io_mux::MCU_SEL_SHIFT) & 0x7;
        let fun_ie = mux & io_mux::FUN_IE != 0;
        let fun_wpu = mux & io_mux::FUN_WPU != 0;
        let fun_wpd = mux & io_mux::FUN_WPD != 0;
        let fun_drv = (mux >> io_mux::FUN_DRV_SHIFT) & 0x3;

        let out_sel_reg = soc
            .bus
            .gpio
            .read(gpio::reg::FUNC_OUT_SEL + 4 * pin as u32)
            .unwrap_or(gpio::SIG_GPIO_OUT);
        let out_sig = out_sel_reg & 0xff;
        let inv_sel = out_sel_reg & (1 << 8) != 0;
        let oen_sel = out_sel_reg & (1 << 9) != 0;
        let oen_inv = out_sel_reg & (1 << 10) != 0;

        let pin_out = soc.bus.gpio.pin_out(pin);
        let pin_in_level = (in_reg >> pin) & 1 != 0;
        let pin_cfg = soc.bus.gpio.read(gpio::reg::PIN + 4 * pin as u32).unwrap_or(0);
        let int_type = (pin_cfg >> pin_reg::INT_TYPE_SHIFT) & 0x7;
        let int_ena = (pin_cfg >> pin_reg::INT_ENA_SHIFT) & 0x1f;

        let mut base_fields = vec![
            DecodedField {
                name: "MCU_SEL".to_owned(),
                value: format!("{mcu_sel}"),
                note: if mcu_sel == 1 {
                    "GPIO matrix".to_owned()
                } else if mcu_sel == 0 {
                    "Direct IO MUX function 0".to_owned()
                } else {
                    format!("IO MUX function {mcu_sel}")
                },
            },
            DecodedField {
                name: "IO_MUX".to_owned(),
                value: format!(
                    "IE={} WPU={} WPD={} DRV={}",
                    u8::from(fun_ie),
                    u8::from(fun_wpu),
                    u8::from(fun_wpd),
                    fun_drv
                ),
                note: "Pad input enable, pulls (~45 kΩ) and drive strength".to_owned(),
            },
        ];

        if mcu_sel == 0 && pin == gpio::U0TXD_PIN {
            let mut fields = base_fields.clone();
            if let Some(b) = uart0_baud {
                fields.push(DecodedField {
                    name: "UART0_BAUD".to_owned(),
                    value: format!("{b:.0} baud"),
                    note: "APB clock divider".to_owned(),
                });
            }
            routes.push(SignalRoute {
                id: format!("gpio{pin}_uart0_tx"),
                pin: Some(pin_u8),
                kind: RouteKind::DigitalOutput,
                hops: vec![
                    RouteHop {
                        block: BlockId::Uart0,
                        label: "UART0 TX".to_owned(),
                        detail: uart0_baud.map_or_else(|| "default".to_owned(), |b| format!("{b:.0} baud")),
                    },
                    RouteHop {
                        block: BlockId::IoMux,
                        label: "IO MUX fn0".to_owned(),
                        detail: "MCU_SEL=0 (U0TXD)".to_owned(),
                    },
                    RouteHop {
                        block: BlockId::Pads,
                        label: format!("GPIO{pin}"),
                        detail: "Direct TX pad".to_owned(),
                    },
                ],
                level: Some(soc.bus.uart0.tx_line()),
                analog_v: None,
                summary: format!("UART0 TX -> IO MUX fn0 -> GPIO{pin}"),
                fields,
            });
        } else if mcu_sel == 0 && pin == gpio::U0RXD_PIN && fun_ie {
            let mut fields = base_fields.clone();
            if let Some(b) = uart0_baud {
                fields.push(DecodedField {
                    name: "UART0_BAUD".to_owned(),
                    value: format!("{b:.0} baud"),
                    note: "APB clock divider".to_owned(),
                });
            }
            routes.push(SignalRoute {
                id: format!("gpio{pin}_uart0_rx"),
                pin: Some(pin_u8),
                kind: RouteKind::DigitalInput,
                hops: vec![
                    RouteHop {
                        block: BlockId::Pads,
                        label: format!("GPIO{pin}"),
                        detail: "Direct RX pad".to_owned(),
                    },
                    RouteHop {
                        block: BlockId::IoMux,
                        label: "IO MUX fn0".to_owned(),
                        detail: "MCU_SEL=0 (U0RXD)".to_owned(),
                    },
                    RouteHop {
                        block: BlockId::Uart0,
                        label: "UART0 RX".to_owned(),
                        detail: uart0_baud.map_or_else(|| "default".to_owned(), |b| format!("{b:.0} baud")),
                    },
                ],
                level: Some(pin_in_level),
                analog_v: None,
                summary: format!("GPIO{pin} -> IO MUX fn0 -> UART0 RX"),
                fields,
            });
        } else if mcu_sel == 1 {
            let gpio_oe = (enable_reg >> pin) & 1 != 0;
            let driven = pin_out.level.is_some() || gpio_oe || (!oen_sel && out_sig != gpio::SIG_GPIO_OUT);
            if driven {
                let (src_block, src_label, sig_note, extra_fields) =
                    decode_output_signal(soc, out_sig, out_reg, pin, uart0_baud, uart1_baud);
                let mut fields = base_fields.clone();
                fields.push(DecodedField {
                    name: "OUT_SEL".to_owned(),
                    value: format!("{out_sig} ({sig_note})"),
                    note: format!(
                        "INV={} OEN_SEL={} OEN_INV={}",
                        u8::from(inv_sel),
                        u8::from(oen_sel),
                        u8::from(oen_inv)
                    ),
                });
                fields.extend(extra_fields);

                let hops = vec![
                    RouteHop {
                        block: src_block,
                        label: src_label.clone(),
                        detail: sig_note.clone(),
                    },
                    RouteHop {
                        block: BlockId::GpioMatrix,
                        label: format!("Matrix sig {out_sig}"),
                        detail: if inv_sel {
                            format!("OUT_SEL={out_sig} (inverted)")
                        } else {
                            format!("OUT_SEL={out_sig}")
                        },
                    },
                    RouteHop {
                        block: BlockId::IoMux,
                        label: "IO MUX fn1".to_owned(),
                        detail: format!("MCU_SEL=1 DRV={fun_drv}"),
                    },
                    RouteHop {
                        block: BlockId::Pads,
                        label: format!("GPIO{pin}"),
                        detail: match pin_out.level {
                            Some(true) => "HIGH".to_owned(),
                            Some(false) => "LOW".to_owned(),
                            None => "Hi-Z".to_owned(),
                        },
                    },
                ];
                routes.push(SignalRoute {
                    id: format!("gpio{pin}_out"),
                    pin: Some(pin_u8),
                    kind: RouteKind::DigitalOutput,
                    hops,
                    level: pin_out.level,
                    analog_v: None,
                    summary: format!("{src_label} -> Matrix sig {out_sig} -> IO MUX -> GPIO{pin}"),
                    fields,
                });
            }

            if fun_ie && (!driven || int_ena != 0) {
                let mut fields = base_fields.clone();
                fields.push(DecodedField {
                    name: "GPIO_IN".to_owned(),
                    value: if pin_in_level { "1 (HIGH)" } else { "0 (LOW)" }.to_owned(),
                    note: "Sampled pad input gated by FUN_IE".to_owned(),
                });
                routes.push(SignalRoute {
                    id: format!("gpio{pin}_in"),
                    pin: Some(pin_u8),
                    kind: RouteKind::DigitalInput,
                    hops: vec![
                        RouteHop {
                            block: BlockId::Pads,
                            label: format!("GPIO{pin}"),
                            detail: if pin_in_level { "HIGH" } else { "LOW" }.to_owned(),
                        },
                        RouteHop {
                            block: BlockId::IoMux,
                            label: "IO MUX".to_owned(),
                            detail: "FUN_IE=1".to_owned(),
                        },
                        RouteHop {
                            block: BlockId::Gpio,
                            label: "GPIO_IN".to_owned(),
                            detail: format!("bit {pin} = {}", u8::from(pin_in_level)),
                        },
                    ],
                    level: Some(pin_in_level),
                    analog_v: None,
                    summary: format!("GPIO{pin} -> IO MUX -> GPIO_IN"),
                    fields,
                });
            }

            let irq_pending = ((pcpu_int | pcpu_nmi | gpio_status) >> pin) & 1 != 0;
            if int_ena != 0 || irq_pending {
                let src = if int_ena & 0b10 != 0 && int_ena & 0b01 == 0 {
                    intmatrix::source::GPIO_NMI
                } else {
                    intmatrix::source::GPIO
                };
                let cpu_line = soc.bus.intmatrix.route(src);
                let mut fields = std::mem::take(&mut base_fields);
                fields.push(DecodedField {
                    name: "INT_TYPE".to_owned(),
                    value: format!("{int_type} ({})", gpio_int_type_name(int_type)),
                    note: format!("INT_ENA=0x{int_ena:x}"),
                });
                fields.push(DecodedField {
                    name: "INTMATRIX".to_owned(),
                    value: if cpu_line != 0 {
                        format!("src {src} -> CPU line {cpu_line}")
                    } else {
                        format!("src {src} (unmapped)")
                    },
                    note: if irq_pending {
                        "Interrupt pending".to_owned()
                    } else {
                        "Armed".to_owned()
                    },
                });
                routes.push(SignalRoute {
                    id: format!("gpio{pin}_irq"),
                    pin: Some(pin_u8),
                    kind: RouteKind::Interrupt,
                    hops: vec![
                        RouteHop {
                            block: BlockId::Pads,
                            label: format!("GPIO{pin}"),
                            detail: gpio_int_type_name(int_type).to_owned(),
                        },
                        RouteHop {
                            block: BlockId::Gpio,
                            label: format!("GPIO IRQ (src {src})"),
                            detail: if irq_pending { "PENDING" } else { "armed" }.to_owned(),
                        },
                        RouteHop {
                            block: BlockId::IntMatrix,
                            label: format!("IntMatrix line {cpu_line}"),
                            detail: format!("src {src} -> CPU line {cpu_line}"),
                        },
                        RouteHop {
                            block: BlockId::Cpu,
                            label: "CPU".to_owned(),
                            detail: format!("mtvec line {cpu_line}"),
                        },
                    ],
                    level: Some(irq_pending),
                    analog_v: None,
                    summary: format!("GPIO{pin} -> GPIO IRQ (src {src}) -> CPU line {cpu_line}"),
                    fields,
                });
            }
        }
    }

    // Fixed analog SAR ADC routes (GPIO0..4 -> ADC1 ch0..4, GPIO5 -> ADC2 ch0).
    let onetime = soc.bus.saradc.read(saradc::reg::ONETIME_SAMPLE).unwrap_or(0);
    let adc1_en = onetime & saradc::onetime::ADC1 != 0;
    let adc2_en = onetime & saradc::onetime::ADC2 != 0;
    let adc_ch = (onetime >> saradc::onetime::CHANNEL_SHIFT) & 0xf;
    let adc_atten = ((onetime >> saradc::onetime::ATTEN_SHIFT) & 0x3) as usize;
    let adc1_data = soc.bus.saradc.read(saradc::reg::SAR1DATA_STATUS).unwrap_or(0) & 0xfff;
    let adc2_data = soc.bus.saradc.read(saradc::reg::SAR2DATA_STATUS).unwrap_or(0) & 0xfff;

    if adc1_en || adc2_en {
        let unit = usize::from(adc2_en && !adc1_en);
        if let Some(pad) = saradc::pad(unit, adc_ch) {
            let unit_num = unit + 1;
            let raw = if unit == 0 { adc1_data } else { adc2_data } as u16;
            let cal_mv = saradc::calibrated_mv(raw, adc_atten, soc.bus.saradc.cal_code(adc_atten));
            let volts = f64::from(cal_mv) / 1000.0;
            routes.push(SignalRoute {
                id: format!("gpio{pad}_adc{unit_num}_ch{adc_ch}"),
                pin: Some(pad),
                kind: RouteKind::AnalogInput,
                hops: vec![
                    RouteHop {
                        block: BlockId::Pads,
                        label: format!("GPIO{pad} (analog)"),
                        detail: "Fixed analog pad (no GPIO matrix)".to_owned(),
                    },
                    RouteHop {
                        block: BlockId::SarAdc,
                        label: format!("ADC{unit_num} ch{adc_ch}"),
                        detail: format!("atten={adc_atten} raw={raw} ({cal_mv} mV)"),
                    },
                    RouteHop {
                        block: BlockId::ApbBus,
                        label: "APB_SARADC".to_owned(),
                        detail: format!("SAR{unit_num}DATA_STATUS"),
                    },
                    RouteHop {
                        block: BlockId::Cpu,
                        label: "CPU".to_owned(),
                        detail: "APB read".to_owned(),
                    },
                ],
                level: None,
                analog_v: Some(volts),
                summary: format!("GPIO{pad} pad -> ADC{unit_num} ch{adc_ch} -> APB -> CPU ({cal_mv} mV)"),
                fields: vec![
                    DecodedField {
                        name: "ADC_UNIT".to_owned(),
                        value: format!("ADC{unit_num} ch{adc_ch}"),
                        note: format!("Fixed analog pad GPIO{pad}"),
                    },
                    DecodedField {
                        name: "ATTEN".to_owned(),
                        value: format!("{adc_atten}"),
                        note: match adc_atten {
                            0 => "0 dB".to_owned(),
                            1 => "2.5 dB".to_owned(),
                            2 => "6 dB".to_owned(),
                            _ => "11 dB".to_owned(),
                        },
                    },
                    DecodedField {
                        name: "RESULT".to_owned(),
                        value: format!("{raw} ({cal_mv} mV)"),
                        note: "eFuse-calibrated 12-bit code".to_owned(),
                    },
                ],
            });
        }
    }

    let sources_mask = soc.bus.intmatrix.sources();
    let cpu_int_ena = soc.bus.intmatrix.read(intmatrix::reg::CPU_INT_ENABLE).unwrap_or(0);
    let mut interrupts = Vec::new();
    for src in 0..SOURCE_COUNT as u8 {
        let line = soc.bus.intmatrix.route(src);
        let pending = (sources_mask >> src) & 1 != 0;
        if line != 0 || pending {
            let enabled = line != 0 && (cpu_int_ena >> line) & 1 != 0;
            let pri = if line != 0 {
                soc.bus
                    .intmatrix
                    .read(intmatrix::reg::CPU_INT_PRI_0 + u32::from(line) * 4)
                    .unwrap_or(0) as u8
            } else {
                0
            };
            interrupts.push(InterruptActivity {
                source: src,
                name: interrupt_source_name(src).to_owned(),
                cpu_line: line,
                pending,
                enabled,
                priority: pri,
            });
            if pending {
                active.insert(BlockId::IntMatrix);
            }
        }
    }

    let mapped_pages = (0..cache::MMU_ENTRIES)
        .filter(|&i| soc.bus.cache.entry(i) & cache::MMU_INVALID == 0)
        .count();
    if mapped_pages > 0 {
        active.insert(BlockId::CacheMmu);
        active.insert(BlockId::SpiFlash);
    }
    active.insert(BlockId::Sram);
    if soc.rom_loaded() {
        active.insert(BlockId::Rom);
    }

    for r in &routes {
        for h in &r.hops {
            active.insert(h.block);
        }
    }

    ChipFlowSnapshot {
        routes,
        interrupts,
        unmodelled_accesses: soc.bus.unmodelled().len(),
        active_blocks: active.into_iter().collect(),
        cpu_pc: soc.hart.pc(),
        cpu_sp: soc.hart.reg(2),
    }
}

fn gpio_int_type_name(t: u32) -> &'static str {
    match t {
        0 => "disabled",
        1 => "rising edge",
        2 => "falling edge",
        3 => "any edge",
        4 => "low level",
        5 => "high level",
        _ => "reserved",
    }
}

fn decode_output_signal(
    soc: &Esp32c3,
    sig: u32,
    out_reg: u32,
    pin: usize,
    uart0_baud: Option<f64>,
    uart1_baud: Option<f64>,
) -> (BlockId, String, String, Vec<DecodedField>) {
    if sig == gpio::SIG_GPIO_OUT {
        let lvl = (out_reg >> pin) & 1 != 0;
        return (
            BlockId::Gpio,
            "GPIO_OUT".to_owned(),
            format!("GPIO_OUT[{pin}]={}", u8::from(lvl)),
            vec![DecodedField {
                name: "GPIO_OUT".to_owned(),
                value: if lvl { "1 (HIGH)" } else { "0 (LOW)" }.to_owned(),
                note: "Direct CPU GPIO output register".to_owned(),
            }],
        );
    }
    if (45..=50).contains(&sig) {
        let ch = (sig - 45) as usize;
        let conf0 = soc
            .bus
            .ledc
            .read(ledc::reg::CH_CONF0 + (ch as u32) * ledc::reg::CH_STRIDE)
            .unwrap_or(0);
        let timer = conf0 & 0x3;
        let sig_en = (conf0 >> 2) & 1 != 0;
        let duty_r = soc
            .bus
            .ledc
            .read(ledc::reg::CH_DUTY_R + (ch as u32) * ledc::reg::CH_STRIDE)
            .unwrap_or(0);
        let timer_conf = soc.bus.ledc.read(ledc::reg::TIMER_CONF + timer * 8).unwrap_or(0);
        let duty_res = timer_conf & 0xf;
        let max_duty = 1u32.checked_shl(duty_res).unwrap_or(1).max(1);
        let pct = (f64::from(duty_r >> 4) / f64::from(max_duty) * 100.0).clamp(0.0, 100.0);
        return (
            BlockId::Ledc,
            format!("LEDC ch{ch}"),
            format!("LEDC_LS_SIG_OUT{ch} (sig {sig})"),
            vec![
                DecodedField {
                    name: "LEDC_CH".to_owned(),
                    value: format!("ch{ch} -> timer{timer} (sig_en={})", u8::from(sig_en)),
                    note: format!("resolution={duty_res}-bit"),
                },
                DecodedField {
                    name: "LEDC_DUTY".to_owned(),
                    value: format!("{} / {} ({pct:.1}%)", duty_r >> 4, max_duty),
                    note: "Current hardware duty".to_owned(),
                },
            ],
        );
    }
    if sig == gpio::U0TXD_OUT as u32 || sig == gpio::U0RTS_OUT as u32 {
        let mut extra = Vec::new();
        if let Some(b) = uart0_baud {
            extra.push(DecodedField {
                name: "UART0_BAUD".to_owned(),
                value: format!("{b:.0} baud"),
                note: "Remapped via GPIO matrix".to_owned(),
            });
        }
        return (
            BlockId::Uart0,
            "UART0".to_owned(),
            format!("U0TXD/RTS (sig {sig})"),
            extra,
        );
    }
    if sig == gpio::U1TXD_OUT as u32 || sig == gpio::U1RTS_OUT as u32 {
        let mut extra = Vec::new();
        if let Some(b) = uart1_baud {
            extra.push(DecodedField {
                name: "UART1_BAUD".to_owned(),
                value: format!("{b:.0} baud"),
                note: "Remapped via GPIO matrix".to_owned(),
            });
        }
        return (
            BlockId::Uart1,
            "UART1".to_owned(),
            format!("U1TXD/RTS (sig {sig})"),
            extra,
        );
    }
    if sig == 53 || sig == 54 {
        return (
            BlockId::I2c0,
            "I2C0".to_owned(),
            format!("I2C0 {} (sig {sig})", if sig == 53 { "SCL" } else { "SDA" }),
            Vec::new(),
        );
    }
    if matches!(sig, 63..=65 | 68..=70) {
        return (
            BlockId::Spi2,
            "GPSPI2".to_owned(),
            format!("FSPI sig {sig}"),
            Vec::new(),
        );
    }
    (
        BlockId::GpioMatrix,
        format!("Matrix sig {sig}"),
        format!("Unmodelled peripheral signal {sig}"),
        Vec::new(),
    )
}

/// Category of an ESP32-C3 memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryRegionKind {
    /// Internal 400 KiB SRAM (IRAM/DRAM alias).
    Sram,
    /// Internal 384 KiB mask ROM (only readable when fetched).
    Rom,
    /// Instruction flash window through the cache MMU (8 MiB).
    FlashWindowIrom,
    /// Data flash window through the cache MMU (8 MiB).
    FlashWindowDrom,
    /// External 4 MiB SPI NOR flash chip (raw flash offsets).
    SpiFlashRaw,
    /// 8 KiB RTC fast memory.
    RtcFast,
    /// Peripheral register space.
    Peripherals,
}

/// Summary of one address-space region in the ESP32-C3 memory map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRegionInfo {
    /// Region display name.
    pub name: String,
    /// Base address (or flash offset 0 for raw SPI flash).
    pub base: u32,
    /// Region size in bytes.
    pub size: u32,
    /// Region category.
    pub kind: MemoryRegionKind,
    /// Whether bytes are available to inspect (false for unfetched ROM).
    pub available: bool,
    /// Short note (e.g. ICache slice, MMU count, or ROM fetch instructions).
    pub note: String,
}

/// One entry in the 128-entry ESP32-C3 cache MMU table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmuEntryInfo {
    /// Entry index (0..128).
    pub index: usize,
    /// IROM window base address for this 64 KiB page.
    pub irom_addr: u32,
    /// DROM window base address for this 64 KiB page.
    pub drom_addr: u32,
    /// Target 64 KiB flash byte offset, if valid.
    pub flash_offset: Option<u32>,
    /// Whether the entry is marked valid.
    pub valid: bool,
}

/// Lightweight ELF/ROM symbol summary for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEntry {
    /// Symbol name.
    pub name: String,
    /// Start address.
    pub addr: u32,
    /// Size in bytes (may be 0 for labels).
    pub size: u32,
}

/// Snapshot of the ESP32-C3 memory map, visible hex window, and sampled heat.
#[derive(Debug, Clone, PartialEq)]
pub struct MemorySnapshot {
    /// Whether the real mask ROM has been fetched and loaded.
    pub rom_loaded: bool,
    /// Current CPU program counter.
    pub pc: u32,
    /// Current CPU stack pointer (`x2`).
    pub sp: u32,
    /// Disassembled instruction at `pc`, if readable without side effects.
    pub pc_disasm: Option<String>,
    /// Symbol covering `pc`, if known.
    pub pc_symbol: Option<String>,
    /// Symbol covering `sp`, if known.
    pub sp_symbol: Option<String>,
    /// All known symbols from loaded ELF/ROM images.
    pub symbols: Vec<SymbolEntry>,
    /// Memory regions in the C3 address map.
    pub regions: Vec<MemoryRegionInfo>,
    /// Active (valid) MMU entries.
    pub mmu_entries: Vec<MmuEntryInfo>,
    /// Whether the visible window is showing raw `SpiFlash` offsets.
    pub viewing_raw_flash: bool,
    /// Base address (or flash offset) of `window_bytes`.
    pub window_base: u32,
    /// Bytes read without side effects via `peek` (empty if unavailable).
    pub window_bytes: Vec<u8>,
    /// Translated `SpiFlash` offset for `window_base`, when viewing IROM/DROM.
    pub window_flash_offset: Option<u32>,
    /// Per-byte write heat (0.0..=1.0) for `window_bytes`.
    pub window_byte_heat: Vec<f32>,
    /// Per-4 KiB-page write heat (0.0..=1.0) for internal SRAM.
    pub sram_page_heat: Vec<f32>,
    /// Per-64 KiB-page write heat (0.0..=1.0) for external SPI flash.
    pub flash_page_heat: Vec<f32>,
    /// Per-4 KiB-page write heat (0.0..=1.0) for RTC fast memory.
    pub rtc_page_heat: Vec<f32>,
}

/// Sampled memory access heat tracker.
///
/// Compares 64-bit FNV-1a page hashes between UI snapshots without installing
/// any hook on [`slabvolt_cpu_riscv::Bus::read`] or [`slabvolt_cpu_riscv::Bus::write`].
#[derive(Debug, Clone, Default)]
pub struct MemoryHeatTracker {
    sram_hashes: Vec<u64>,
    sram_heat: Vec<f32>,
    flash_hashes: Vec<u64>,
    flash_heat: Vec<f32>,
    rtc_hashes: Vec<u64>,
    rtc_heat: Vec<f32>,
    last_window_key: Option<(bool, u32)>,
    last_window_bytes: Vec<u8>,
    window_heat: Vec<f32>,
}

impl MemoryHeatTracker {
    /// Create a fresh tracker with no baseline yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn update_pages(bytes: &[u8], page_size: usize, hashes: &mut Vec<u64>, heat: &mut Vec<f32>) {
        let count = bytes.len().div_ceil(page_size);
        let first_sample = hashes.len() != count;
        if first_sample {
            hashes.resize(count, 0);
            heat.resize(count, 0.0);
        }
        for i in 0..count {
            let start = i * page_size;
            let end = (start + page_size).min(bytes.len());
            let h = fnv1a_64(&bytes[start..end]);
            if first_sample {
                hashes[i] = h;
                heat[i] = 0.0;
            } else if hashes[i] != h {
                hashes[i] = h;
                heat[i] = 1.0;
            } else {
                heat[i] = if heat[i] > 0.02 { heat[i] * HEAT_DECAY } else { 0.0 };
            }
        }
    }

    fn update_window(&mut self, raw_flash: bool, base: u32, bytes: &[u8]) {
        let key = (raw_flash, base);
        if self.last_window_key != Some(key) || self.last_window_bytes.len() != bytes.len() {
            self.last_window_key = Some(key);
            self.last_window_bytes = bytes.to_vec();
            self.window_heat = vec![0.0; bytes.len()];
            return;
        }
        for (i, (&now, prev)) in bytes.iter().zip(self.last_window_bytes.iter_mut()).enumerate() {
            if now != *prev {
                *prev = now;
                self.window_heat[i] = 1.0;
            } else {
                let h = self.window_heat[i];
                self.window_heat[i] = if h > 0.02 { h * HEAT_DECAY } else { 0.0 };
            }
        }
    }
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let (chunks, remainder) = data.as_chunks::<8>();
    for chunk in chunks {
        hash ^= u64::from_le_bytes(*chunk);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for &b in remainder {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Disassemble one RV32IMC instruction at `addr` using side-effect-free `peek`.
#[must_use]
pub fn disassemble_peek(soc: &Esp32c3, addr: u32) -> Option<String> {
    if (map::within(map::IROM_INTERNAL, addr, 2) || map::within(map::DROM_INTERNAL, addr, 2)) && !soc.rom_loaded() {
        return None;
    }
    let lo_bytes = soc.bus.peek(addr, 2)?;
    let lo = u16::from_le_bytes([lo_bytes[0], lo_bytes[1]]);
    if lo & 0b11 != 0b11 {
        let word = compressed::expand(lo)?;
        let instr = decode(word)?;
        Some(format!("{instr} (0x{lo:04x})"))
    } else {
        let word_bytes = soc.bus.peek(addr, 4)?;
        let word = u32::from_le_bytes([word_bytes[0], word_bytes[1], word_bytes[2], word_bytes[3]]);
        let instr = decode(word)?;
        Some(format!("{instr} (0x{word:08x})"))
    }
}

/// Take a side-effect-free [`MemorySnapshot`] of the C3 address space centred
/// on `window_base` (`window_len` bytes) and update sampled page/window heat.
#[must_use]
pub fn memory_snapshot(
    soc: &Esp32c3,
    window_base: u32,
    window_len: usize,
    heat: &mut MemoryHeatTracker,
) -> MemorySnapshot {
    memory_snapshot_inner(soc, false, window_base, window_len, heat)
}

/// Take a side-effect-free [`MemorySnapshot`] with the hex window reading raw
/// external `SpiFlash` bytes starting at `flash_offset`.
#[must_use]
pub fn memory_snapshot_flash(
    soc: &Esp32c3,
    flash_offset: u32,
    window_len: usize,
    heat: &mut MemoryHeatTracker,
) -> MemorySnapshot {
    memory_snapshot_inner(soc, true, flash_offset, window_len, heat)
}

fn memory_snapshot_inner(
    soc: &Esp32c3,
    raw_flash: bool,
    window_base: u32,
    window_len: usize,
    heat: &mut MemoryHeatTracker,
) -> MemorySnapshot {
    let rom_loaded = soc.rom_loaded();
    let pc = soc.hart.pc();
    let sp = soc.hart.reg(2);

    MemoryHeatTracker::update_pages(
        soc.bus.sram_bytes(),
        SRAM_HEAT_PAGE,
        &mut heat.sram_hashes,
        &mut heat.sram_heat,
    );
    MemoryHeatTracker::update_pages(
        soc.bus.flash.bytes(),
        FLASH_HEAT_PAGE,
        &mut heat.flash_hashes,
        &mut heat.flash_heat,
    );
    MemoryHeatTracker::update_pages(
        soc.bus.rtc_bytes(),
        RTC_HEAT_PAGE,
        &mut heat.rtc_hashes,
        &mut heat.rtc_heat,
    );

    let mut mmu_entries = Vec::new();
    for idx in 0..cache::MMU_ENTRIES {
        let e = soc.bus.cache.entry(idx);
        let valid = e & cache::MMU_INVALID == 0;
        if valid {
            let page = e & cache::MMU_PAGE_MASK;
            let off = (idx as u32) * cache::PAGE;
            mmu_entries.push(MmuEntryInfo {
                index: idx,
                irom_addr: map::IROM_FLASH.0 + off,
                drom_addr: map::DROM_FLASH.0 + off,
                flash_offset: Some(page * cache::PAGE),
                valid: true,
            });
        }
    }

    let mapped_count = mmu_entries.len();
    let regions = vec![
        MemoryRegionInfo {
            name: "Internal SRAM (DRAM)".to_owned(),
            base: map::DRAM.0,
            size: map::DRAM.1,
            kind: MemoryRegionKind::Sram,
            available: true,
            note: "400 KiB (first 16 KiB ICache; IRAM alias at 0x4037_c000)".to_owned(),
        },
        MemoryRegionInfo {
            name: "Internal SRAM (IRAM)".to_owned(),
            base: map::IRAM.0,
            size: map::IRAM.1,
            kind: MemoryRegionKind::Sram,
            available: true,
            note: "Instruction-bus alias of SRAM (first 16 KiB ICache)".to_owned(),
        },
        MemoryRegionInfo {
            name: "Internal Mask ROM".to_owned(),
            base: map::IROM_INTERNAL.0,
            size: map::IROM_INTERNAL.1,
            kind: MemoryRegionKind::Rom,
            available: rom_loaded,
            note: if rom_loaded {
                "384 KiB fetched mask ROM (ROM0 + ROM1)".to_owned()
            } else {
                "ROM not fetched — run scripts/fetch-esp-rom-elfs.sh (or .ps1)".to_owned()
            },
        },
        MemoryRegionInfo {
            name: "Flash Window (IROM)".to_owned(),
            base: map::IROM_FLASH.0,
            size: map::IROM_FLASH.1,
            kind: MemoryRegionKind::FlashWindowIrom,
            available: mapped_count > 0,
            note: format!("8 MiB instruction window ({mapped_count} MMU pages mapped)"),
        },
        MemoryRegionInfo {
            name: "Flash Window (DROM)".to_owned(),
            base: map::DROM_FLASH.0,
            size: map::DROM_FLASH.1,
            kind: MemoryRegionKind::FlashWindowDrom,
            available: mapped_count > 0,
            note: format!("8 MiB data window ({mapped_count} MMU pages mapped)"),
        },
        MemoryRegionInfo {
            name: "External SPI Flash".to_owned(),
            base: 0,
            size: soc.bus.flash.size() as u32,
            kind: MemoryRegionKind::SpiFlashRaw,
            available: true,
            note: format!("{} KiB external SPI NOR", soc.bus.flash.size() / 1024),
        },
        MemoryRegionInfo {
            name: "RTC Fast Memory".to_owned(),
            base: map::RTC_FAST.0,
            size: map::RTC_FAST.1,
            kind: MemoryRegionKind::RtcFast,
            available: true,
            note: "8 KiB retained across deep sleep".to_owned(),
        },
        MemoryRegionInfo {
            name: "Peripherals".to_owned(),
            base: map::PERIPHERALS.0,
            size: map::PERIPHERALS.1,
            kind: MemoryRegionKind::Peripherals,
            available: true,
            note: "Modelled register blocks (read-only peek)".to_owned(),
        },
    ];

    let mut window_flash_offset = None;
    let window_bytes = if raw_flash {
        let start = (window_base as usize).min(soc.bus.flash.size());
        let end = start.saturating_add(window_len).min(soc.bus.flash.size());
        window_flash_offset = Some(window_base);
        soc.bus.flash.bytes()[start..end].to_vec()
    } else if (map::within(map::IROM_INTERNAL, window_base, 1) || map::within(map::DROM_INTERNAL, window_base, 1))
        && !rom_loaded
    {
        Vec::new()
    } else if map::within(map::PERIPHERALS, window_base, 1) {
        peek_peripheral_bytes(soc, window_base, window_len)
    } else {
        if map::within(map::IROM_FLASH, window_base, 1) || map::within(map::DROM_FLASH, window_base, 1) {
            window_flash_offset = soc.bus.mmu_lookup(window_base);
        }
        peek_range(soc, window_base, window_len)
    };

    heat.update_window(raw_flash, window_base, &window_bytes);

    let symbols: Vec<SymbolEntry> = soc
        .symbols()
        .iter()
        .map(|s| SymbolEntry {
            name: s.name.clone(),
            addr: s.value,
            size: s.size,
        })
        .collect();

    let pc_symbol = soc.symbol_at(pc).map(|(name, off)| {
        if off == 0 {
            name.to_owned()
        } else {
            format!("{name}+0x{off:x}")
        }
    });
    let sp_symbol = soc.symbol_at(sp).map(|(name, off)| {
        if off == 0 {
            name.to_owned()
        } else {
            format!("{name}+0x{off:x}")
        }
    });

    MemorySnapshot {
        rom_loaded,
        pc,
        sp,
        pc_disasm: disassemble_peek(soc, pc),
        pc_symbol,
        sp_symbol,
        symbols,
        regions,
        mmu_entries,
        viewing_raw_flash: raw_flash,
        window_base,
        window_bytes,
        window_flash_offset,
        window_byte_heat: heat.window_heat.clone(),
        sram_page_heat: heat.sram_heat.clone(),
        flash_page_heat: heat.flash_heat.clone(),
        rtc_page_heat: heat.rtc_heat.clone(),
    }
}

fn peek_range(soc: &Esp32c3, base: u32, len: usize) -> Vec<u8> {
    if let Some(slice) = soc.bus.peek(base, len) {
        return slice.to_vec();
    }
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let Some(addr) = base.checked_add(i as u32) else {
            break;
        };
        if let Some(b) = soc.bus.peek(addr, 1) {
            out.push(b[0]);
        } else {
            break;
        }
    }
    out
}

fn peek_peripheral_bytes(soc: &Esp32c3, base: u32, len: usize) -> Vec<u8> {
    let aligned_start = base & !3;
    let words = len.div_ceil(4);
    let mut out = Vec::with_capacity(words * 4);
    for w in 0..words {
        let addr = aligned_start.wrapping_add((w * 4) as u32);
        let val = peek_peripheral_word(soc, addr).unwrap_or(0);
        out.extend_from_slice(&val.to_le_bytes());
    }
    let skip = (base - aligned_start) as usize;
    out.into_iter().skip(skip).take(len).collect()
}

/// Side-effect-free read of a modelled peripheral word.
#[must_use]
pub fn peek_peripheral_word(soc: &Esp32c3, addr: u32) -> Option<u32> {
    let block = addr & !(map::BLOCK - 1);
    let off = addr & (map::BLOCK - 1);
    match block {
        map::GPIO_BASE => soc.bus.gpio.read(off),
        map::IO_MUX_BASE => soc.bus.gpio.io_mux_read(off),
        map::LEDC_BASE => soc.bus.ledc.read(off),
        map::APB_SARADC_BASE => soc.bus.saradc.read(off),
        map::UART0_BASE => soc.bus.uart0.read(off),
        map::UART1_BASE => soc.bus.uart1.read(off),
        map::INTERRUPT_BASE => soc.bus.intmatrix.read(off),
        map::MMU_TABLE_BASE => {
            let idx = (off / 4) as usize;
            (idx < cache::MMU_ENTRIES).then(|| soc.bus.cache.entry(idx))
        }
        _ => None,
    }
}
