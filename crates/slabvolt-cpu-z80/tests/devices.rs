//! Unit and timing tests for Z80 breadboard digital companion devices.

use slabvolt_core::SimTime;
use slabvolt_cpu_z80::{
    ACIA_MAX_CLOCK_HZ, ClockOscillator, Hc574, Hc574Pins, Mc6850Acia, Mc6850Pins, ParallelRom, ParallelRomPins,
    PowerUpState, Sram, SramPins,
};
use slabvolt_digital::{DigitalKernel, Logic, WeakPull};

#[test]
fn hc574_powers_up_unknown_not_cleared_and_captures_on_rising_edge() {
    let mut k = DigitalKernel::new();
    let clk = k.add_net("clk");
    let oe = k.add_net("oe");
    let d = std::array::from_fn(|i| k.add_net(&format!("d{i}")));
    let q = std::array::from_fn(|i| k.add_net(&format!("q{i}")));

    let d_clk = k.add_driver(clk);
    let d_oe = k.add_driver(oe);
    let d_in = d.map(|n| k.add_driver(n));
    let q_drv = q.map(|n| k.add_driver(n));

    let mut watches = vec![clk, oe];
    watches.extend(d);
    k.add_device(
        Box::new(Hc574::new("U7", Hc574Pins { clk, oe, d, q_drv }, PowerUpState::Unknown)),
        &watches,
    );

    k.drive_at(d_clk, Logic::Low, SimTime::ZERO);
    k.drive_at(d_oe, Logic::Low, SimTime::ZERO);
    k.initialize();
    k.run_until(SimTime::from_ns(50));

    // Must power up Unknown, NOT cleared to Low.
    for &net in &q {
        assert_eq!(k.net_value(net), Logic::Unknown);
    }

    // Present 0xA5 on D0..D7 and clock rising edge.
    for (bit, &drv) in d_in.iter().enumerate() {
        k.drive_at(drv, Logic::from_bool((0xA5 >> bit) & 1 != 0), SimTime::from_ns(60));
    }
    k.drive_at(d_clk, Logic::High, SimTime::from_ns(80));
    k.run_until(SimTime::from_ns(120));

    let mut got = 0u8;
    for (bit, &net) in q.iter().enumerate() {
        if k.net_value(net).as_bool().expect("Q bit should be driven") {
            got |= 1 << bit;
        }
    }
    assert_eq!(got, 0xA5);
}

#[test]
fn sram_powers_up_unknown_and_seeded_modes_work() {
    let mut k = DigitalKernel::new();
    let cs = k.add_net("cs");
    let oe = k.add_net("oe");
    let we = k.add_net("we");
    let a = std::array::from_fn(|i| k.add_net(&format!("a{i}")));
    let d = std::array::from_fn(|i| k.add_net(&format!("d{i}")));

    let d_cs = k.add_driver(cs);
    let d_oe = k.add_driver(oe);
    let d_we = k.add_driver(we);
    let a_drv = a.map(|n| k.add_driver(n));
    let d_ext = d.map(|n| k.add_driver(n));
    let d_ram = d.map(|n| k.add_driver(n));

    let mut watches = vec![cs, oe, we];
    watches.extend(a);
    watches.extend(d);
    k.add_device(
        Box::new(Sram::new(
            "U3",
            SramPins {
                a,
                d,
                d_drv: d_ram,
                cs,
                oe,
                we,
            },
            PowerUpState::Unknown,
        )),
        &watches,
    );

    for &drv in &a_drv {
        k.drive_at(drv, Logic::Low, SimTime::ZERO);
    }
    k.drive_at(d_cs, Logic::Low, SimTime::ZERO);
    k.drive_at(d_oe, Logic::Low, SimTime::ZERO);
    k.drive_at(d_we, Logic::High, SimTime::ZERO);
    k.initialize();
    k.run_until(SimTime::from_ns(120));

    // Unwritten cell reads Unknown.
    assert_eq!(k.net_value(d[0]), Logic::Unknown);

    // Write 0x5A to address 0.
    k.drive_at(d_oe, Logic::High, SimTime::from_ns(150));
    for (bit, &drv) in d_ext.iter().enumerate() {
        k.drive_at(drv, Logic::from_bool((0x5A >> bit) & 1 != 0), SimTime::from_ns(180));
    }
    k.drive_at(d_we, Logic::Low, SimTime::from_ns(200));
    k.drive_at(d_we, Logic::High, SimTime::from_ns(280));
    for &drv in &d_ext {
        k.drive_at(drv, Logic::HighZ, SimTime::from_ns(300));
    }
    k.drive_at(d_oe, Logic::Low, SimTime::from_ns(320));
    k.run_until(SimTime::from_ns(450));

    let mut got = 0u8;
    for (bit, &net) in d.iter().enumerate() {
        if k.net_value(net).as_bool().expect("written SRAM byte should be valid") {
            got |= 1 << bit;
        }
    }
    assert_eq!(got, 0x5A);
}

#[test]
fn acia_warns_when_clock_exceeds_1_5_mhz_spec() {
    assert_eq!(ACIA_MAX_CLOCK_HZ, 1_500_000.0);
    let mut k = DigitalKernel::new();
    let clk = k.add_net("txclk");
    let clk_drv = k.add_driver(clk);
    let e = k.add_net("e");
    let cs0 = k.add_net("cs0");
    let cs1 = k.add_net("cs1");
    let cs2 = k.add_net("cs2");
    let rs = k.add_net("rs");
    let rw = k.add_net("rw");
    let rxd = k.add_net_with_pull("rxd", WeakPull::PullUp);
    let txd = k.add_net("txd");
    let irq = k.add_net_with_pull("irq", WeakPull::PullUp);
    let cts = k.add_net("cts");
    let dcd = k.add_net("dcd");
    let d = std::array::from_fn(|i| k.add_net(&format!("d{i}")));
    let d_drv = d.map(|n| k.add_driver(n));
    let txd_drv = k.add_driver(txd);
    let irq_drv = k.add_driver(irq);

    // Drive TXCLK/RXCLK at 3.6864 MHz (out of spec: > 1.5 MHz).
    k.add_device(Box::new(ClockOscillator::new("X_BAD", clk_drv, 3_686_400.0)), &[]);
    k.add_device(
        Box::new(Mc6850Acia::new(
            "U6",
            Mc6850Pins {
                e,
                cs0,
                cs1,
                cs2,
                rs,
                rw,
                d,
                d_drv,
                txclk: clk,
                rxclk: clk,
                txdata_drv: txd_drv,
                rxdata: rxd,
                irq_drv,
                cts,
                dcd,
            },
        )),
        &[e, rw, clk, rxd],
    );
    k.initialize();
    k.run_until(SimTime::from_us(2));

    assert!(
        k.warnings().iter().any(|w| w.message.contains("1.5 MHz")),
        "expected ACIA clock spec warning, got {:?}",
        k.warnings()
    );
}

#[test]
fn rom_w27c512_respects_access_and_float_timings() {
    let mut k = DigitalKernel::new();
    let ce = k.add_net("ce");
    let oe = k.add_net("oe");
    let a = std::array::from_fn(|i| k.add_net(&format!("a{i}")));
    let q = std::array::from_fn(|i| k.add_net(&format!("q{i}")));
    let d_ce = k.add_driver(ce);
    let d_oe = k.add_driver(oe);
    let a_drv = a.map(|n| k.add_driver(n));
    let q_drv = q.map(|n| k.add_driver(n));

    let mut watches = vec![ce, oe];
    watches.extend(a);
    k.add_device(
        Box::new(ParallelRom::w27c512_12(
            "U2",
            ParallelRomPins { a, q_drv, ce, oe },
            vec![0xC3, 0x10, 0x00],
        )),
        &watches,
    );

    for &drv in &a_drv {
        k.drive_at(drv, Logic::Low, SimTime::ZERO);
    }
    k.drive_at(d_ce, Logic::High, SimTime::ZERO);
    k.drive_at(d_oe, Logic::High, SimTime::ZERO);
    k.initialize();
    k.run_until(SimTime::from_ns(50));
    assert_eq!(k.net_value(q[0]), Logic::HighZ);

    // Assert /CE and /OE at t = 100 ns -> valid after tACC/tCE = 120 ns (at t = 220 ns).
    k.drive_at(d_ce, Logic::Low, SimTime::from_ns(100));
    k.drive_at(d_oe, Logic::Low, SimTime::from_ns(100));
    k.run_until(SimTime::from_ns(200));
    assert_eq!(k.net_value(q[0]), Logic::HighZ);
    k.run_until(SimTime::from_ns(225));
    assert_eq!(k.net_value(q[0]), Logic::High); // 0xC3 bit 0 = 1
    assert_eq!(k.net_value(q[2]), Logic::Low); // 0xC3 bit 2 = 0

    // Deassert /OE at t = 300 ns -> HighZ after tDF = 30 ns (at t = 330 ns).
    k.drive_at(d_oe, Logic::High, SimTime::from_ns(300));
    k.run_until(SimTime::from_ns(335));
    assert_eq!(k.net_value(q[0]), Logic::HighZ);
}

#[test]
fn acia_rejects_floating_rxd_and_warns_instead_of_faking_idle_high() {
    let mut k = DigitalKernel::new();
    let clk = k.add_net("clk");
    let clk_drv = k.add_driver(clk);
    let e = k.add_net("e");
    let cs0 = k.add_net("cs0");
    let cs1 = k.add_net("cs1");
    let cs2 = k.add_net("cs2");
    let rs = k.add_net("rs");
    let rw = k.add_net("rw");
    // Deliberately floating RXD (WeakPull::None).
    let rxd = k.add_net("rxd_floating");
    let txd = k.add_net("txd");
    let irq = k.add_net_with_pull("irq", WeakPull::PullUp);
    let cts = k.add_net("cts");
    let dcd = k.add_net("dcd");
    let d = std::array::from_fn(|i| k.add_net(&format!("d{i}")));
    let d_drv = d.map(|n| k.add_driver(n));
    let txd_drv = k.add_driver(txd);
    let irq_drv = k.add_driver(irq);

    k.add_device(Box::new(ClockOscillator::new("X2", clk_drv, 921_600.0)), &[]);
    k.add_device(
        Box::new(Mc6850Acia::new(
            "U6",
            Mc6850Pins {
                e,
                cs0,
                cs1,
                cs2,
                rs,
                rw,
                d,
                d_drv,
                txclk: clk,
                rxclk: clk,
                txdata_drv: txd_drv,
                rxdata: rxd,
                irq_drv,
                cts,
                dcd,
            },
        )),
        &[e, rw, clk, rxd],
    );
    k.initialize();
    k.run_until(SimTime::from_us(5));

    assert_eq!(k.net_value(rxd), Logic::HighZ);
    assert!(
        k.warnings().iter().any(|w| w.message.contains("RXDATA is floating")),
        "expected floating RXDATA warning, got {:?}",
        k.warnings()
    );
}
