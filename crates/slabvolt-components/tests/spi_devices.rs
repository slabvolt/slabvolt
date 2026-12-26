//! B3 SPI protocol models: SpiSlavePhy (all 4 modes), SD card (SPI mode),
//! and ST7735 TFT framebuffer, verified against SpiBus and SpiSlavePhy.

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiEvent, SpiMode, SpiTarget};
use slabvolt_components::spi::sd_card::SdCardCore;
use slabvolt_components::spi::st7735::{St7735Core, cmd};
use slabvolt_components::spi::{SpiBus, SpiSlavePhy};

/// Reference SPI device that echoes each received byte XOR 0x5A.
struct XorTarget;

impl SpiTarget for XorTarget {
    fn transfer(&mut self, mosi: u8) -> u8 {
        mosi ^ 0x5A
    }
}

#[test]
fn spi_slave_phy_works_in_all_four_modes_and_bit_orders() {
    let tx = [0x9Fu8, 0x00, 0xA5, 0x3C];
    for mode in [SpiMode::Mode0, SpiMode::Mode1, SpiMode::Mode2, SpiMode::Mode3] {
        let cpol = matches!(mode, SpiMode::Mode2 | SpiMode::Mode3);
        let cpha = matches!(mode, SpiMode::Mode1 | SpiMode::Mode3);
        for order in [SpiBitOrder::MsbFirst, SpiBitOrder::LsbFirst] {
            let mut target = XorTarget;
            let mut phy = SpiSlavePhy::new(mode, order, CsPolarity::ActiveLow);
            // Assert CS (low)
            phy.set_cs(false, &mut target);
            let mut rx = Vec::new();
            for &byte in &tx {
                let mut got = 0u8;
                for bit_i in 0..8 {
                    let shift = match order {
                        SpiBitOrder::MsbFirst => 7 - bit_i,
                        SpiBitOrder::LsbFirst => bit_i,
                    };
                    let mosi_bit = (byte >> shift) & 1 != 0;
                    if !cpha {
                        phy.set_mosi(mosi_bit);
                        phy.set_sck(!cpol, &mut target); // leading (sample)
                        let miso_bit = phy.miso();
                        if miso_bit {
                            got |= 1u8 << shift;
                        }
                        phy.set_sck(cpol, &mut target); // trailing
                    } else {
                        phy.set_sck(!cpol, &mut target); // leading
                        phy.set_mosi(mosi_bit);
                        phy.set_sck(cpol, &mut target); // trailing (sample)
                        let miso_bit = phy.miso();
                        if miso_bit {
                            got |= 1u8 << shift;
                        }
                    }
                }
                rx.push(got);
            }
            phy.set_cs(true, &mut target);
            // MISO lags MOSI by 1 byte on full-duplex shift register (first byte is idle 0xFF)
            assert_eq!(
                rx[1..],
                tx[..tx.len() - 1].iter().map(|b| b ^ 0x5A).collect::<Vec<_>>(),
                "mode={mode:?} order={order:?}"
            );
        }
    }
}

fn sd_send_cmd(bus: &mut SpiBus<SdCardCore>, cmd: u8, arg: u32, crc: u8) -> u8 {
    let frame = [
        0x40 | cmd,
        (arg >> 24) as u8,
        (arg >> 16) as u8,
        (arg >> 8) as u8,
        arg as u8,
        crc,
    ];
    bus.transfer(&frame);
    for _ in 0..8 {
        let r = bus.transfer(&[0xFF])[0];
        if r != 0xFF {
            return r;
        }
    }
    0xFF
}

#[test]
fn sd_card_spi_mode_initializes_reads_and_writes_sectors() {
    let mut image = vec![0u8; 4 * 512];
    image[512..512 + 12].copy_from_slice(b"SLABVOLT_FAT");
    image[510] = 0x55;
    image[511] = 0xAA;

    let mut bus = SpiBus::new(SdCardCore::from_bytes(image));
    bus.select();
    // CMD0 -> idle (0x01)
    assert_eq!(sd_send_cmd(&mut bus, 0, 0, 0x95), 0x01);
    // CMD8 -> R7 (0x01 + 4 bytes echoing 0x1AA)
    assert_eq!(sd_send_cmd(&mut bus, 8, 0x0000_01AA, 0x87), 0x01);
    let r7 = bus.transfer(&[0xFF; 4]);
    assert_eq!(&r7[2..4], &[0x01, 0xAA]);
    // CMD55 + ACMD41 -> ready (0x00)
    assert_eq!(sd_send_cmd(&mut bus, 55, 0, 0x65), 0x01);
    assert_eq!(sd_send_cmd(&mut bus, 41, 0x4000_0000, 0x77), 0x00);
    // CMD58 -> OCR with power-up + CCS (SDHC)
    assert_eq!(sd_send_cmd(&mut bus, 58, 0, 0xFD), 0x00);
    let ocr = bus.transfer(&[0xFF; 4]);
    assert_eq!(ocr[0] & 0xC0, 0xC0);

    // CMD17: read sector 1
    assert_eq!(sd_send_cmd(&mut bus, 17, 1, 0xFF), 0x00);
    let token = (0..8).map(|_| bus.transfer(&[0xFF])[0]).find(|&b| b != 0xFF);
    assert_eq!(token, Some(0xFE));
    let sec1 = bus.transfer(&[0xFF; 512]);
    let _crc = bus.transfer(&[0xFF; 2]);
    assert_eq!(&sec1[..12], b"SLABVOLT_FAT");

    // CMD24: write sector 2 and read it back
    assert_eq!(sd_send_cmd(&mut bus, 24, 2, 0xFF), 0x00);
    let mut payload = vec![0x42u8; 512];
    payload[..8].copy_from_slice(b"HELLO_SD");
    bus.transfer(&[0xFE]);
    bus.transfer(&payload);
    bus.transfer(&[0xFF, 0xFF]); // dummy CRC
    let resp = bus.transfer(&[0xFF])[0];
    assert_eq!(resp & 0x1F, 0x05, "data accepted token");

    assert_eq!(sd_send_cmd(&mut bus, 17, 2, 0xFF), 0x00);
    let token2 = (0..8).map(|_| bus.transfer(&[0xFF])[0]).find(|&b| b != 0xFF);
    assert_eq!(token2, Some(0xFE));
    let sec2 = bus.transfer(&[0xFF; 512]);
    let _crc2 = bus.transfer(&[0xFF; 2]);
    assert_eq!(&sec2[..8], b"HELLO_SD");
    assert_eq!(sec2[511], 0x42);
    bus.deselect();
    assert!(bus.events().iter().any(|e| matches!(e, SpiEvent::Select)));
}

#[test]
fn st7735_draws_rgb565_pixels_into_framebuffer() {
    let mut tft = St7735Core::new(128, 160);
    let send_cmd = |tft: &mut St7735Core, c: u8, args: &[u8]| {
        tft.select();
        tft.set_dc(false);
        tft.transfer(c);
        tft.set_dc(true);
        for &a in args {
            tft.transfer(a);
        }
        tft.deselect();
    };

    send_cmd(&mut tft, cmd::SWRESET, &[]);
    send_cmd(&mut tft, cmd::SLPOUT, &[]);
    send_cmd(&mut tft, cmd::COLMOD, &[0x05]); // 16-bit RGB565
    send_cmd(&mut tft, cmd::DISPON, &[]);
    assert!(tft.display_on());

    // Set 2x2 window at (10, 20)..=(11, 21)
    send_cmd(&mut tft, cmd::CASET, &[0x00, 10, 0x00, 11]);
    send_cmd(&mut tft, cmd::RASET, &[0x00, 20, 0x00, 21]);
    // RGB565: red=0xF800, green=0x07E0, blue=0x001F, white=0xFFFF
    send_cmd(&mut tft, cmd::RAMWR, &[0xF8, 0x00, 0x07, 0xE0, 0x00, 0x1F, 0xFF, 0xFF]);
    assert_eq!(tft.pixel_rgb888(10, 20), Some([255, 0, 0]));
    assert_eq!(tft.pixel_rgb888(11, 20), Some([0, 255, 0]));
    assert_eq!(tft.pixel_rgb888(10, 21), Some([0, 0, 255]));
    assert_eq!(tft.pixel_rgb888(11, 21), Some([255, 255, 255]));
}
