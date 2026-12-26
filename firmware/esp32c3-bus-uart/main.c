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

#define UART1_BASE      0x60010000u
#define UART1_FIFO      (UART1_BASE + 0x00u)
#define UART1_INT_RAW   (UART1_BASE + 0x04u)
#define UART1_INT_CLR   (UART1_BASE + 0x10u)
#define UART1_CLKDIV    (UART1_BASE + 0x14u)
#define UART1_RS485     (UART1_BASE + 0x44u)
#define UART1_CLK_CONF  (UART1_BASE + 0x78u)

void main(void) {
    /* U1TXD_OUT (9) -> GPIO4, U1RTS_OUT / RS-485 DE (10) -> GPIO7 */
    REG(GPIO_OUT_SEL(4)) = 9u;
    REG(GPIO_OUT_SEL(7)) = 10u;

    /* 115200 baud (40 MHz XTAL / 1, div = 347 + 3/16), RS-485 DE enabled */
    REG(UART1_CLK_CONF) = 0x03700000u;
    REG(UART1_CLKDIV) = (3u << 20) | 347u;
    REG(UART1_RS485) = 1u;
    REG(UART1_INT_CLR) = 0xFFFFFFFFu;

    const char *msg = "slabvolt uart1\n";
    for (const char *p = msg; *p; ++p) {
        REG(UART1_FIFO) = (uint32_t)(uint8_t)(*p);
    }
    while ((REG(UART1_INT_RAW) & (1u << 14)) == 0u) {
    }
    uart0_puts("UART1 TX DONE\n");
}
