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

#define I2C0_BASE       0x60013000u
#define I2C_SCL_LOW     (I2C0_BASE + 0x00u)
#define I2C_CTR         (I2C0_BASE + 0x04u)
#define I2C_DATA        (I2C0_BASE + 0x1cu)
#define I2C_INT_RAW     (I2C0_BASE + 0x20u)
#define I2C_INT_CLR     (I2C0_BASE + 0x24u)
#define I2C_SDA_HOLD    (I2C0_BASE + 0x30u)
#define I2C_SDA_SAMPLE  (I2C0_BASE + 0x34u)
#define I2C_SCL_HIGH    (I2C0_BASE + 0x38u)
#define I2C_SCL_ST_HOLD (I2C0_BASE + 0x40u)
#define I2C_SCL_RS_SET  (I2C0_BASE + 0x44u)
#define I2C_SCL_SP_HOLD (I2C0_BASE + 0x48u)
#define I2C_SCL_SP_SET  (I2C0_BASE + 0x4cu)
#define I2C_CLK_CONF    (I2C0_BASE + 0x54u)
#define I2C_COMD(n)     (I2C0_BASE + 0x58u + 4u * (n))

#define I2C_OP_RSTART   (6u << 11)
#define I2C_OP_WRITE    (1u << 11)
#define I2C_OP_READ     (3u << 11)
#define I2C_OP_STOP     (2u << 11)

void main(void) {
    /* GPIO6 = SDA (sig 54), GPIO7 = SCL (sig 53), open-drain + input enabled */
    REG(IO_MUX_GPIO(6)) = (1u << 12) | (1u << 9) | (2u << 10);
    REG(IO_MUX_GPIO(7)) = (1u << 12) | (1u << 9) | (2u << 10);
    REG(GPIO_PIN(6)) = (1u << 2);
    REG(GPIO_PIN(7)) = (1u << 2);
    REG(GPIO_OUT_SEL(6)) = 54u;
    REG(GPIO_OUT_SEL(7)) = 53u;
    REG(GPIO_IN_SEL(54)) = (1u << 6) | 6u;
    REG(GPIO_IN_SEL(53)) = (1u << 6) | 7u;

    /* 40 MHz XTAL / 1, ~400 kHz fast-mode timing */
    REG(I2C_CLK_CONF) = (1u << 21);
    REG(I2C_SCL_LOW) = 49u;
    REG(I2C_SCL_HIGH) = 35u;
    REG(I2C_SDA_HOLD) = 12u;
    REG(I2C_SDA_SAMPLE) = 12u;
    REG(I2C_SCL_ST_HOLD) = 24u;
    REG(I2C_SCL_RS_SET) = 24u;
    REG(I2C_SCL_SP_HOLD) = 24u;
    REG(I2C_SCL_SP_SET) = 24u;
    /* Master mode, SDA/SCL force out, CONF_UPGATE */
    REG(I2C_CTR) = (1u << 0) | (1u << 1) | (1u << 4) | (1u << 11);

    /* Write register address 0x75 (WHO_AM_I) to MPU-6050 at 0x68, repeated-start read 1 byte */
    REG(I2C_INT_CLR) = 0xFFFFFFFFu;
    REG(I2C_DATA) = (0x68u << 1) | 0u;
    REG(I2C_DATA) = 0x75u;
    REG(I2C_DATA) = (0x68u << 1) | 1u;
    REG(I2C_COMD(0)) = I2C_OP_RSTART;
    REG(I2C_COMD(1)) = I2C_OP_WRITE | (1u << 8) | 2u;
    REG(I2C_COMD(2)) = I2C_OP_RSTART;
    REG(I2C_COMD(3)) = I2C_OP_WRITE | (1u << 8) | 1u;
    REG(I2C_COMD(4)) = I2C_OP_READ | (1u << 10) | 1u;
    REG(I2C_COMD(5)) = I2C_OP_STOP;
    REG(I2C_CTR) = (1u << 0) | (1u << 1) | (1u << 4) | (1u << 5);

    while ((REG(I2C_INT_RAW) & ((1u << 7) | (1u << 10))) == 0u) {
    }
    uint8_t who = (uint8_t)(REG(I2C_DATA) & 0xFFu);
    uart0_puts("MPU6050 WHO_AM_I=0x");
    uart0_hex8(who);
    uart0_putc('\n');
}
