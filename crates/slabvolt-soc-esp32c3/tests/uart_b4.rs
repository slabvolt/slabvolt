//! B4 Complete UART tests: UART1, baud mismatch framing error + IRQ,
//! parity error + IRQ, RTS/CTS hardware flow control, XON/XOFF software
//! flow control, RS-485 half-duplex direction control, and line settings.

use slabvolt_core::SimTime;
use slabvolt_soc_esp32c3::bus::SocBus;
use slabvolt_soc_esp32c3::map;
use slabvolt_soc_esp32c3::uart::{APB_HZ, BRK_DET, FRM_ERR, PARITY_ERR, TX_DONE, Uart, reg};

fn uart_at_baud(baud: u32) -> Uart {
    let mut u = Uart::new();
    // SCLK_SEL = 1 (APB 80 MHz), SCLK_DIV_NUM = 0
    u.write(reg::CLK_CONF, (1 << 20) | (1 << 22)).unwrap();
    let div = APB_HZ as u32 / baud;
    u.write(reg::CLKDIV, div & 0xfff).unwrap();
    u.set_tx_line(true);
    u
}

#[test]
fn baud_mismatch_115200_into_9600_raises_framing_error_and_irq() {
    let mut tx = uart_at_baud(115_200);
    let mut rx = uart_at_baud(9_600);
    rx.write(reg::INT_ENA, FRM_ERR).unwrap();

    tx.queue_tx(SimTime::from_us(10), b'U', APB_HZ);
    tx.queue_tx(SimTime::from_us(10), b'A', APB_HZ);
    tx.advance(SimTime::from_ms(5), APB_HZ);
    let edges = tx.take_tx_edges();
    assert!(!edges.is_empty());

    for e in edges {
        rx.feed_rx_pin(e.at, e.level, APB_HZ);
    }
    rx.flush_rx_pin(APB_HZ);

    assert_ne!(rx.read(reg::INT_RAW).unwrap() & FRM_ERR, 0, "expected FRM_ERR");
    assert!(rx.irq(), "FRM_ERR interrupt should assert IRQ");
}

#[test]
fn matching_8e1_decodes_cleanly_and_wrong_parity_raises_parity_err() {
    let mut tx = uart_at_baud(115_200);
    let mut rx = uart_at_baud(115_200);
    // 8E1: BIT_NUM=3 (8 bits), PARITY_EN=1, PARITY=0 (even), STOP=1
    let conf0_8e1 = (3 << 2) | (1 << 4) | (1 << 1);
    tx.write(reg::CONF0, conf0_8e1).unwrap();
    rx.write(reg::CONF0, conf0_8e1).unwrap();
    rx.write(reg::INT_ENA, PARITY_ERR).unwrap();

    tx.queue_tx(SimTime::from_us(10), b'Z', APB_HZ);
    tx.advance(SimTime::from_ms(1), APB_HZ);
    for e in tx.take_tx_edges() {
        rx.feed_rx_pin(e.at, e.level, APB_HZ);
    }
    rx.flush_rx_pin(APB_HZ);
    assert_eq!(rx.pop_rx(), b'Z');
    assert_eq!(rx.read(reg::INT_RAW).unwrap() & PARITY_ERR, 0);

    // Now switch RX to odd parity (8O1) -> same TX frame must trigger PARITY_ERR
    rx.write(reg::CONF0, conf0_8e1 | 1).unwrap();
    tx.queue_tx(SimTime::from_ms(2), b'Z', APB_HZ);
    tx.advance(SimTime::from_ms(3), APB_HZ);
    for e in tx.take_tx_edges() {
        rx.feed_rx_pin(e.at, e.level, APB_HZ);
    }
    rx.flush_rx_pin(APB_HZ);
    assert_ne!(rx.read(reg::INT_RAW).unwrap() & PARITY_ERR, 0);
    assert!(rx.irq());
}

#[test]
fn rts_cts_and_xon_xoff_pause_and_resume_tx() {
    let mut u = uart_at_baud(115_200);
    // Enable hardware TX flow control (CONF0.TX_FLOW_EN = bit 15)
    u.write(reg::CONF0, u.read(reg::CONF0).unwrap() | (1 << 15)).unwrap();
    u.set_cts(true, SimTime::ZERO, APB_HZ);
    u.queue_tx(SimTime::from_us(10), b'A', APB_HZ);
    u.advance(SimTime::from_ms(1), APB_HZ);
    assert!(u.take_tx_edges().is_empty(), "CTS high must pause TX");
    assert_eq!((u.read(reg::STATUS).unwrap() >> 16) & 0x3ff, 1, "byte stays in TX FIFO");

    // Lower CTS -> TX resumes and drains
    u.set_cts(false, SimTime::from_ms(2), APB_HZ);
    u.advance(SimTime::from_ms(3), APB_HZ);
    assert!(!u.take_tx_edges().is_empty(), "CTS low must resume TX");
    assert_ne!(u.read(reg::INT_RAW).unwrap() & TX_DONE, 0);

    // Software XON/XOFF flow control
    let mut sw = uart_at_baud(115_200);
    sw.write(reg::FLOW_CONF, 1).unwrap(); // SW_FLOW_CON_EN
    sw.push_rx(&[0x13]); // XOFF
    sw.queue_tx(SimTime::from_us(10), b'B', APB_HZ);
    sw.advance(SimTime::from_ms(1), APB_HZ);
    assert!(sw.take_tx_edges().is_empty(), "XOFF must pause TX");
    sw.push_rx(&[0x11]); // XON
    sw.advance(SimTime::from_ms(2), APB_HZ);
    assert!(!sw.take_tx_edges().is_empty(), "XON must resume TX");
}

#[test]
fn rs485_direction_control_and_uart1_address_and_line_settings() {
    let mut u = uart_at_baud(115_200);
    u.write(reg::RS485_CONF, 1).unwrap(); // RS485_EN
    assert!(!u.rts_high(), "idle RS-485 DE low");
    u.queue_tx(SimTime::from_us(10), b'R', APB_HZ);
    u.advance(SimTime::from_us(20), APB_HZ);
    assert!(u.rts_high(), "active RS-485 DE high during TX");
    u.advance(SimTime::from_ms(2), APB_HZ);
    assert!(!u.rts_high(), "RS-485 DE returns low after TX");

    let ls = u.line_settings(APB_HZ).expect("valid line settings");
    assert!((ls.baud - 115_200.0).abs() < 500.0);
    assert_eq!(ls.data_bits, 8);
    assert_eq!(ls.parity, None);
    assert!((ls.stop_bits - 1.0).abs() < 1e-9);

    // UART1 at 0x6001_0000 is independent from UART0
    let mut bus = SocBus::new();
    bus.uart1.push_rx(b"1");
    assert_eq!(bus.uart1.read(reg::STATUS).unwrap() & 0x3ff, 1);
    assert_eq!(bus.uart0.read(reg::STATUS).unwrap() & 0x3ff, 0);
    assert_eq!(map::UART1_BASE, 0x6001_0000);
    let _ = BRK_DET;
}
