/* SPDX-License-Identifier: AGPL-3.0-or-later */
#include <stdint.h>

#define REG(addr) (*(volatile uint32_t *)(uintptr_t)(addr))

#define UART0_FIFO      0x60000000u
#define GPIO_BASE       0x60004000u
#define GPIO_PIN(n)     (GPIO_BASE + 0x74u + 4u * (n))
#define GPIO_IN_SEL(s)  (GPIO_BASE + 0x154u + 4u * (s))
#define GPIO_OUT_SEL(n) (GPIO_BASE + 0x554u + 4u * (n))
#define IO_MUX_GPIO(n)  (0x60009000u + 4u + 4u * (n))

static void uart0_putc(char c) {
    REG(UART0_FIFO) = (uint32_t)(uint8_t)c;
}

static void uart0_puts(const char *s) {
    while (*s) uart0_putc(*s++);
}

static void uart0_hex8(uint8_t v) {
    static const char hex[] = "0123456789abcdef";
    uart0_putc(hex[(v >> 4) & 0xf]);
    uart0_putc(hex[v & 0xf]);
}

__attribute__((naked, section(".text.entry")))
void _start(void) {
    __asm__ volatile(
        "li sp, 0x3fcc0000\n"
        "call main\n"
        "1: wfi\n"
        "j 1b\n"
    );
}

#define SPI2_BASE       0x60024000u
#define SPI2_CMD        (SPI2_BASE + 0x00u)
#define SPI2_USER       (SPI2_BASE + 0x10u)
#define SPI2_MS_DLEN    (SPI2_BASE + 0x1cu)
#define SPI2_MISC       (SPI2_BASE + 0x20u)
#define SPI2_W0         (SPI2_BASE + 0x98u)
#define SPI2_W1         (SPI2_BASE + 0x9cu)
#define SPI2_W2         (SPI2_BASE + 0xa0u)

void main(void) {
    /* SCK=GPIO6 (63), MOSI=GPIO7 (65), MISO=GPIO2 (64), CS0=GPIO10 (68) */
    REG(GPIO_OUT_SEL(6)) = 63u;
    REG(GPIO_OUT_SEL(7)) = 65u;
    REG(GPIO_OUT_SEL(10)) = 68u;
    REG(GPIO_IN_SEL(64)) = (1u << 6) | 2u;
    REG(IO_MUX_GPIO(2)) = (1u << 12) | (1u << 9) | (2u << 10);

    /* SD CMD0 (40 00 00 00 00 95) + 3 dummy 0xFF bytes */
    REG(SPI2_W0) = 0x00000040u;
    REG(SPI2_W1) = 0xFFFF9500u;
    REG(SPI2_W2) = 0x000000FFu;
    REG(SPI2_MS_DLEN) = (9u * 8u) - 1u;
    REG(SPI2_USER) = (1u << 27) | (1u << 28) | (1u << 0);
    REG(SPI2_MISC) = 0x3Eu; /* CS0 enabled */
    REG(SPI2_CMD) = (1u << 24);

    while ((REG(SPI2_CMD) & (1u << 24)) != 0u) {
    }
    uint32_t w1 = REG(SPI2_W1);
    uint32_t w2 = REG(SPI2_W2);
    uint8_t r1 = (uint8_t)((w1 >> 24) & 0xFFu);
    if (r1 == 0xFFu) r1 = (uint8_t)(w2 & 0xFFu);
    uart0_puts("SD CMD0 R1=0x");
    uart0_hex8(r1);
    uart0_putc('\n');
}
