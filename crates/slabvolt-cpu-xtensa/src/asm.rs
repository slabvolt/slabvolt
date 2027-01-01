//! Mini-assembler for little-endian Xtensa LX6 24-bit and 16-bit instructions.
//!
//! Used by unit and integration tests (and callers constructing small test
//! programs) to emit verified little-endian Xtensa LX6 machine code without
//! requiring an external toolchain.

/// Encode a 24-bit instruction word into 3 little-endian bytes.
#[must_use]
pub const fn emit24(w: u32) -> [u8; 3] {
    [(w & 0xFF) as u8, ((w >> 8) & 0xFF) as u8, ((w >> 16) & 0xFF) as u8]
}

/// Encode a 16-bit instruction word into 2 little-endian bytes.
#[must_use]
pub const fn emit16(w: u16) -> [u8; 2] {
    [(w & 0xFF) as u8, ((w >> 8) & 0xFF) as u8]
}

const fn qrst(op2: u8, op1: u8, r: u8, s: u8, t: u8) -> [u8; 3] {
    emit24(
        ((op2 as u32 & 0xF) << 20)
            | ((op1 as u32 & 0xF) << 16)
            | ((r as u32 & 0xF) << 12)
            | ((s as u32 & 0xF) << 8)
            | ((t as u32 & 0xF) << 4),
    )
}

const fn lsai(r: u8, s: u8, t: u8, imm8: u8) -> [u8; 3] {
    emit24(((imm8 as u32) << 16) | ((r as u32 & 0xF) << 12) | ((s as u32 & 0xF) << 8) | ((t as u32 & 0xF) << 4) | 2)
}

const fn branch_b(r: u8, s: u8, t: u8, offset: i8) -> [u8; 3] {
    emit24(
        ((offset as u8 as u32) << 16)
            | ((r as u32 & 0xF) << 12)
            | ((s as u32 & 0xF) << 8)
            | ((t as u32 & 0xF) << 4)
            | 7,
    )
}

// --- ALU & bitwise ---

/// `ADD r, s, t`
#[must_use]
pub const fn add(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(8, 0, r, s, t)
}
/// `ADDX2 r, s, t`
#[must_use]
pub const fn addx2(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(9, 0, r, s, t)
}
/// `ADDX4 r, s, t`
#[must_use]
pub const fn addx4(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(10, 0, r, s, t)
}
/// `ADDX8 r, s, t`
#[must_use]
pub const fn addx8(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(11, 0, r, s, t)
}
/// `SUB r, s, t`
#[must_use]
pub const fn sub(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(12, 0, r, s, t)
}
/// `SUBX2 r, s, t`
#[must_use]
pub const fn subx2(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(13, 0, r, s, t)
}
/// `SUBX4 r, s, t`
#[must_use]
pub const fn subx4(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(14, 0, r, s, t)
}
/// `SUBX8 r, s, t`
#[must_use]
pub const fn subx8(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(15, 0, r, s, t)
}
/// `ADDI t, s, imm8`
#[must_use]
pub const fn addi(t: u8, s: u8, imm: i8) -> [u8; 3] {
    lsai(12, s, t, imm as u8)
}
/// `ADDMI t, s, imm8` (scaled by 256)
#[must_use]
pub const fn addmi(t: u8, s: u8, imm: i8) -> [u8; 3] {
    lsai(13, s, t, imm as u8)
}
/// `AND r, s, t`
#[must_use]
pub const fn and(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(1, 0, r, s, t)
}
/// `OR r, s, t`
#[must_use]
pub const fn or(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(2, 0, r, s, t)
}
/// `XOR r, s, t`
#[must_use]
pub const fn xor(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(3, 0, r, s, t)
}
/// `NEG r, t`
#[must_use]
pub const fn neg(r: u8, t: u8) -> [u8; 3] {
    qrst(6, 0, r, 0, t)
}
/// `ABS r, t`
#[must_use]
pub const fn abs(r: u8, t: u8) -> [u8; 3] {
    qrst(6, 0, r, 1, t)
}
/// `MIN r, s, t`
#[must_use]
pub const fn min(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(4, 3, r, s, t)
}
/// `MAX r, s, t`
#[must_use]
pub const fn max(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(5, 3, r, s, t)
}
/// `MINU r, s, t`
#[must_use]
pub const fn minu(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(6, 3, r, s, t)
}
/// `MAXU r, s, t`
#[must_use]
pub const fn maxu(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(7, 3, r, s, t)
}
/// `MOVI t, imm12` (`-2048..=2047`)
#[must_use]
pub const fn movi(t: u8, imm: i16) -> [u8; 3] {
    let u = (imm as u16) & 0x0FFF;
    lsai(10, ((u >> 8) & 0xF) as u8, t, (u & 0xFF) as u8)
}
/// `MOVEQZ r, s, t`
#[must_use]
pub const fn moveqz(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(8, 3, r, s, t)
}
/// `MOVNEZ r, s, t`
#[must_use]
pub const fn movnez(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(9, 3, r, s, t)
}
/// `MOVLTZ r, s, t`
#[must_use]
pub const fn movltz(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(10, 3, r, s, t)
}
/// `MOVGEZ r, s, t`
#[must_use]
pub const fn movgez(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(11, 3, r, s, t)
}
/// `SEXT r, s, bit` (`bit` in `7..=22`)
#[must_use]
pub const fn sext(r: u8, s: u8, bit: u8) -> [u8; 3] {
    qrst(2, 3, r, s, bit.saturating_sub(7) & 0xF)
}
/// `EXTUI r, t, shift, mask_bits` (`shift` in `0..=31`, `mask_bits` in `1..=16`)
#[must_use]
pub const fn extui(r: u8, t: u8, shift: u8, mask_bits: u8) -> [u8; 3] {
    qrst(
        mask_bits.saturating_sub(1) & 0xF,
        4 | ((shift >> 4) & 1),
        r,
        shift & 0xF,
        t,
    )
}
/// `NSA t, s`
#[must_use]
pub const fn nsa(t: u8, s: u8) -> [u8; 3] {
    qrst(4, 0, 14, s, t)
}
/// `NSAU t, s`
#[must_use]
pub const fn nsau(t: u8, s: u8) -> [u8; 3] {
    qrst(4, 0, 15, s, t)
}
/// `MULL r, s, t`
#[must_use]
pub const fn mull(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(8, 2, r, s, t)
}
/// `MULUH r, s, t`
#[must_use]
pub const fn muluh(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(10, 2, r, s, t)
}
/// `MULSH r, s, t`
#[must_use]
pub const fn mulsh(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(11, 2, r, s, t)
}
/// `MUL16U r, s, t`
#[must_use]
pub const fn mul16u(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(12, 1, r, s, t)
}
/// `MUL16S r, s, t`
#[must_use]
pub const fn mul16s(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(13, 1, r, s, t)
}
/// `QUOU r, s, t`
#[must_use]
pub const fn quou(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(12, 2, r, s, t)
}
/// `QUOS r, s, t`
#[must_use]
pub const fn quos(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(13, 2, r, s, t)
}
/// `REMU r, s, t`
#[must_use]
pub const fn remu(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(14, 2, r, s, t)
}
/// `REMS r, s, t`
#[must_use]
pub const fn rems(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(15, 2, r, s, t)
}

// --- Shifts ---

/// `SSR s`
#[must_use]
pub const fn ssr(s: u8) -> [u8; 3] {
    qrst(4, 0, 0, s, 0)
}
/// `SSL s`
#[must_use]
pub const fn ssl(s: u8) -> [u8; 3] {
    qrst(4, 0, 1, s, 0)
}
/// `SSA8L s`
#[must_use]
pub const fn ssa8l(s: u8) -> [u8; 3] {
    qrst(4, 0, 2, s, 0)
}
/// `SSA8B s`
#[must_use]
pub const fn ssa8b(s: u8) -> [u8; 3] {
    qrst(4, 0, 3, s, 0)
}
/// `SSAI imm5`
#[must_use]
pub const fn ssai(imm: u8) -> [u8; 3] {
    qrst(4, 0, 4, imm & 0xF, (imm >> 4) & 1)
}
/// `SLL r, s`
#[must_use]
pub const fn sll(r: u8, s: u8) -> [u8; 3] {
    qrst(10, 1, r, s, 0)
}
/// `SRL r, t`
#[must_use]
pub const fn srl(r: u8, t: u8) -> [u8; 3] {
    qrst(9, 1, r, 0, t)
}
/// `SRA r, t`
#[must_use]
pub const fn sra(r: u8, t: u8) -> [u8; 3] {
    qrst(11, 1, r, 0, t)
}
/// `SRC r, s, t`
#[must_use]
pub const fn src(r: u8, s: u8, t: u8) -> [u8; 3] {
    qrst(8, 1, r, s, t)
}
/// `SLLI r, s, sa` (`sa` in `1..=31`)
#[must_use]
pub const fn slli(r: u8, s: u8, sa: u8) -> [u8; 3] {
    let sh = 32 - (sa & 0x1F);
    qrst((sh >> 4) & 1, 1, r, s, sh & 0xF)
}
/// `SRLI r, t, sa` (`sa` in `0..=15`)
#[must_use]
pub const fn srli(r: u8, t: u8, sa: u8) -> [u8; 3] {
    qrst(4, 1, r, sa & 0xF, t)
}
/// `SRAI r, t, sa` (`sa` in `0..=31`)
#[must_use]
pub const fn srai(r: u8, t: u8, sa: u8) -> [u8; 3] {
    qrst(2 | ((sa >> 4) & 1), 1, r, sa & 0xF, t)
}

// --- Load / Store ---

/// `L8UI t, s, imm8`
#[must_use]
pub const fn l8ui(t: u8, s: u8, imm8: u8) -> [u8; 3] {
    lsai(0, s, t, imm8)
}
/// `L16UI t, s, offset` (byte offset must be even, `0..=510`)
#[must_use]
pub const fn l16ui(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(1, s, t, (offset >> 1) as u8)
}
/// `L16SI t, s, offset` (byte offset must be even, `0..=510`)
#[must_use]
pub const fn l16si(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(9, s, t, (offset >> 1) as u8)
}
/// `L32I t, s, offset` (byte offset must be multiple of 4, `0..=1020`)
#[must_use]
pub const fn l32i(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(2, s, t, (offset >> 2) as u8)
}
/// `L32R t, imm16`
#[must_use]
pub const fn l32r(t: u8, imm16: u16) -> [u8; 3] {
    emit24(((imm16 as u32) << 8) | ((t as u32 & 0xF) << 4) | 1)
}
/// `L32R t` targeting `lit_addr` from instruction address `pc` (PC-relative mode).
#[must_use]
pub const fn l32r_pc(t: u8, pc: u32, lit_addr: u32) -> [u8; 3] {
    let base = pc.wrapping_add(3) & !3;
    let diff = lit_addr.wrapping_sub(base);
    l32r(t, ((diff >> 2) & 0xFFFF) as u16)
}
/// `S8I t, s, imm8`
#[must_use]
pub const fn s8i(t: u8, s: u8, imm8: u8) -> [u8; 3] {
    lsai(4, s, t, imm8)
}
/// `S16I t, s, offset` (byte offset must be even, `0..=510`)
#[must_use]
pub const fn s16i(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(5, s, t, (offset >> 1) as u8)
}
/// `S32I t, s, offset` (byte offset must be multiple of 4, `0..=1020`)
#[must_use]
pub const fn s32i(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(6, s, t, (offset >> 2) as u8)
}
/// `S32C1I t, s, offset` (byte offset must be multiple of 4, `0..=1020`)
#[must_use]
pub const fn s32c1i(t: u8, s: u8, offset: u16) -> [u8; 3] {
    lsai(14, s, t, (offset >> 2) as u8)
}

// --- Control flow & Branches ---

/// `J offset18` (target = `pc + offset + 4`)
#[must_use]
pub const fn j(offset: i32) -> [u8; 3] {
    emit24((((offset as u32) & 0x3_FFFF) << 6) | 6)
}
/// `JX s`
#[must_use]
pub const fn jx(s: u8) -> [u8; 3] {
    qrst(0, 0, 0, s, 10)
}

const fn calln(n: u32, offset: i32) -> [u8; 3] {
    emit24((((offset as u32) & 0x3_FFFF) << 6) | ((n & 3) << 4) | 5)
}
/// `CALL0 offset18`
#[must_use]
pub const fn call0(offset: i32) -> [u8; 3] {
    calln(0, offset)
}
/// `CALL4 offset18`
#[must_use]
pub const fn call4(offset: i32) -> [u8; 3] {
    calln(1, offset)
}
/// `CALL8 offset18`
#[must_use]
pub const fn call8(offset: i32) -> [u8; 3] {
    calln(2, offset)
}
/// `CALL12 offset18`
#[must_use]
pub const fn call12(offset: i32) -> [u8; 3] {
    calln(3, offset)
}
/// `CALLX0 s`
#[must_use]
pub const fn callx0(s: u8) -> [u8; 3] {
    qrst(0, 0, 0, s, 12)
}
/// `CALLX4 s`
#[must_use]
pub const fn callx4(s: u8) -> [u8; 3] {
    qrst(0, 0, 0, s, 13)
}
/// `CALLX8 s`
#[must_use]
pub const fn callx8(s: u8) -> [u8; 3] {
    qrst(0, 0, 0, s, 14)
}
/// `CALLX12 s`
#[must_use]
pub const fn callx12(s: u8) -> [u8; 3] {
    qrst(0, 0, 0, s, 15)
}

/// `ENTRY s, frame_size` (`frame_size` must be a multiple of 8, up to 32760).
#[must_use]
pub const fn entry(s: u8, frame_size: u32) -> [u8; 3] {
    let imm12 = (frame_size >> 3) & 0xFFF;
    emit24((imm12 << 12) | ((s as u32 & 0xF) << 8) | (3 << 4) | 6)
}
/// `RET`
#[must_use]
pub const fn ret() -> [u8; 3] {
    qrst(0, 0, 0, 0, 8)
}
/// `RETW`
#[must_use]
pub const fn retw() -> [u8; 3] {
    qrst(0, 0, 0, 0, 9)
}

/// `BNONE s, t, offset`
#[must_use]
pub const fn bnone(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(0, s, t, offset)
}
/// `BEQ s, t, offset`
#[must_use]
pub const fn beq(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(1, s, t, offset)
}
/// `BLT s, t, offset`
#[must_use]
pub const fn blt(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(2, s, t, offset)
}
/// `BLTU s, t, offset`
#[must_use]
pub const fn bltu(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(3, s, t, offset)
}
/// `BALL s, t, offset`
#[must_use]
pub const fn ball(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(4, s, t, offset)
}
/// `BBC s, t, offset`
#[must_use]
pub const fn bbc(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(5, s, t, offset)
}
/// `BBCI s, bit, offset`
#[must_use]
pub const fn bbci(s: u8, bit: u8, offset: i8) -> [u8; 3] {
    branch_b(6 | ((bit >> 4) & 1), s, bit & 0xF, offset)
}
/// `BANY s, t, offset`
#[must_use]
pub const fn bany(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(8, s, t, offset)
}
/// `BNE s, t, offset`
#[must_use]
pub const fn bne(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(9, s, t, offset)
}
/// `BGE s, t, offset`
#[must_use]
pub const fn bge(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(10, s, t, offset)
}
/// `BGEU s, t, offset`
#[must_use]
pub const fn bgeu(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(11, s, t, offset)
}
/// `BNALL s, t, offset`
#[must_use]
pub const fn bnall(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(12, s, t, offset)
}
/// `BBS s, t, offset`
#[must_use]
pub const fn bbs(s: u8, t: u8, offset: i8) -> [u8; 3] {
    branch_b(13, s, t, offset)
}
/// `BBSI s, bit, offset`
#[must_use]
pub const fn bbsi(s: u8, bit: u8, offset: i8) -> [u8; 3] {
    branch_b(14 | ((bit >> 4) & 1), s, bit & 0xF, offset)
}

const fn branch_z(m: u32, s: u8, offset: i16) -> [u8; 3] {
    emit24((((offset as u32) & 0xFFF) << 12) | ((s as u32 & 0xF) << 8) | ((m & 3) << 6) | (1 << 4) | 6)
}
/// `BEQZ s, offset12`
#[must_use]
pub const fn beqz(s: u8, offset: i16) -> [u8; 3] {
    branch_z(0, s, offset)
}
/// `BNEZ s, offset12`
#[must_use]
pub const fn bnez(s: u8, offset: i16) -> [u8; 3] {
    branch_z(1, s, offset)
}
/// `BLTZ s, offset12`
#[must_use]
pub const fn bltz(s: u8, offset: i16) -> [u8; 3] {
    branch_z(2, s, offset)
}
/// `BGEZ s, offset12`
#[must_use]
pub const fn bgez(s: u8, offset: i16) -> [u8; 3] {
    branch_z(3, s, offset)
}

const fn branch_bi0(m: u32, s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    emit24(
        ((offset as u8 as u32) << 16)
            | ((b4idx as u32 & 0xF) << 12)
            | ((s as u32 & 0xF) << 8)
            | ((m & 3) << 6)
            | (2 << 4)
            | 6,
    )
}
/// `BEQI s, b4const_idx, offset`
#[must_use]
pub const fn beqi(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi0(0, s, b4idx, offset)
}
/// `BNEI s, b4const_idx, offset`
#[must_use]
pub const fn bnei(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi0(1, s, b4idx, offset)
}
/// `BLTI s, b4const_idx, offset`
#[must_use]
pub const fn blti(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi0(2, s, b4idx, offset)
}
/// `BGEI s, b4const_idx, offset`
#[must_use]
pub const fn bgei(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi0(3, s, b4idx, offset)
}

const fn branch_bi1(m: u32, s: u8, r: u8, imm8: u8) -> [u8; 3] {
    emit24(((imm8 as u32) << 16) | ((r as u32 & 0xF) << 12) | ((s as u32 & 0xF) << 8) | ((m & 3) << 6) | (3 << 4) | 6)
}
/// `BLTUI s, b4constu_idx, offset`
#[must_use]
pub const fn bltui(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi1(2, s, b4idx, offset as u8)
}
/// `BGEUI s, b4constu_idx, offset`
#[must_use]
pub const fn bgeui(s: u8, b4idx: u8, offset: i8) -> [u8; 3] {
    branch_bi1(3, s, b4idx, offset as u8)
}

// --- Zero-overhead loops ---

/// `LOOP s, offset` (`LEND = pc + offset + 4`)
#[must_use]
pub const fn loop_inst(s: u8, offset: u8) -> [u8; 3] {
    branch_bi1(1, s, 8, offset)
}
/// `LOOPNEZ s, offset`
#[must_use]
pub const fn loopnez(s: u8, offset: u8) -> [u8; 3] {
    branch_bi1(1, s, 9, offset)
}
/// `LOOPGTZ s, offset`
#[must_use]
pub const fn loopgtz(s: u8, offset: u8) -> [u8; 3] {
    branch_bi1(1, s, 10, offset)
}

// --- 16-bit Code Density (.N) ---

/// `L32I.N t, s, offset` (multiple of 4, `0..=60`)
#[must_use]
pub const fn l32i_n(t: u8, s: u8, offset: u8) -> [u8; 2] {
    emit16((((offset as u16 >> 2) & 0xF) << 12) | ((s as u16 & 0xF) << 8) | ((t as u16 & 0xF) << 4) | 8)
}
/// `S32I.N t, s, offset` (multiple of 4, `0..=60`)
#[must_use]
pub const fn s32i_n(t: u8, s: u8, offset: u8) -> [u8; 2] {
    emit16((((offset as u16 >> 2) & 0xF) << 12) | ((s as u16 & 0xF) << 8) | ((t as u16 & 0xF) << 4) | 9)
}
/// `ADD.N r, s, t`
#[must_use]
pub const fn add_n(r: u8, s: u8, t: u8) -> [u8; 2] {
    emit16(((r as u16 & 0xF) << 12) | ((s as u16 & 0xF) << 8) | ((t as u16 & 0xF) << 4) | 10)
}
/// `ADDI.N r, s, imm` (`imm` is `-1` or `1..=15`)
#[must_use]
pub const fn addi_n(r: u8, s: u8, imm: i8) -> [u8; 2] {
    let t = if imm == -1 { 0 } else { (imm as u16) & 0xF };
    emit16(((r as u16 & 0xF) << 12) | ((s as u16 & 0xF) << 8) | (t << 4) | 11)
}
/// `MOVI.N s, imm` (`-32..=95`)
#[must_use]
pub const fn movi_n(s: u8, imm: i8) -> [u8; 2] {
    let raw = if imm < 0 { (imm as i16 + 128) as u16 } else { imm as u16 } & 0x7F;
    let r = raw & 0xF;
    let t = (raw >> 4) & 0x7;
    emit16((r << 12) | ((s as u16 & 0xF) << 8) | (t << 4) | 12)
}
/// `BEQZ.N s, offset6` (`0..=63`)
#[must_use]
pub const fn beqz_n(s: u8, offset: u8) -> [u8; 2] {
    let r = (offset as u16) & 0xF;
    let t = 0x8 | (((offset as u16) >> 4) & 0x3);
    emit16((r << 12) | ((s as u16 & 0xF) << 8) | (t << 4) | 12)
}
/// `BNEZ.N s, offset6` (`0..=63`)
#[must_use]
pub const fn bnez_n(s: u8, offset: u8) -> [u8; 2] {
    let r = (offset as u16) & 0xF;
    let t = 0xC | (((offset as u16) >> 4) & 0x3);
    emit16((r << 12) | ((s as u16 & 0xF) << 8) | (t << 4) | 12)
}
/// `MOV.N t, s`
#[must_use]
pub const fn mov_n(t: u8, s: u8) -> [u8; 2] {
    emit16(((s as u16 & 0xF) << 8) | ((t as u16 & 0xF) << 4) | 13)
}
/// `RET.N`
#[must_use]
pub const fn ret_n() -> [u8; 2] {
    emit16(0xF00D)
}
/// `RETW.N`
#[must_use]
pub const fn retw_n() -> [u8; 2] {
    emit16(0xF01D)
}
/// `BREAK.N s`
#[must_use]
pub const fn break_n(s: u8) -> [u8; 2] {
    emit16(0xF02D | ((s as u16 & 0xF) << 8))
}
/// `NOP.N`
#[must_use]
pub const fn nop_n() -> [u8; 2] {
    emit16(0xF03D)
}
/// `ILL.N`
#[must_use]
pub const fn ill_n() -> [u8; 2] {
    emit16(0xF06D)
}

// --- Special / System / Sync ---

/// `RSR t, sr`
#[must_use]
pub const fn rsr(t: u8, sr: u8) -> [u8; 3] {
    qrst(0, 3, sr >> 4, sr & 0xF, t)
}
/// `WSR t, sr`
#[must_use]
pub const fn wsr(t: u8, sr: u8) -> [u8; 3] {
    qrst(1, 3, sr >> 4, sr & 0xF, t)
}
/// `XSR t, sr`
#[must_use]
pub const fn xsr(t: u8, sr: u8) -> [u8; 3] {
    qrst(6, 1, sr >> 4, sr & 0xF, t)
}
/// `RSIL t, level`
#[must_use]
pub const fn rsil(t: u8, level: u8) -> [u8; 3] {
    qrst(0, 0, 6, level & 0xF, t)
}
/// `RFE`
#[must_use]
pub const fn rfe() -> [u8; 3] {
    qrst(0, 0, 3, 0, 0)
}
/// `RFWO`
#[must_use]
pub const fn rfwo() -> [u8; 3] {
    qrst(0, 0, 3, 0, 4)
}
/// `RFWU`
#[must_use]
pub const fn rfwu() -> [u8; 3] {
    qrst(0, 0, 3, 0, 5)
}
/// `ROTW imm4` (`-8..=7`)
#[must_use]
pub const fn rotw(imm: i8) -> [u8; 3] {
    qrst(4, 0, 8, 0, (imm as u8) & 0xF)
}
/// `ISYNC`
#[must_use]
pub const fn isync() -> [u8; 3] {
    qrst(0, 0, 2, 0, 0)
}
/// `RSYNC`
#[must_use]
pub const fn rsync() -> [u8; 3] {
    qrst(0, 0, 2, 0, 1)
}
/// `ESYNC`
#[must_use]
pub const fn esync() -> [u8; 3] {
    qrst(0, 0, 2, 0, 2)
}
/// `DSYNC`
#[must_use]
pub const fn dsync() -> [u8; 3] {
    qrst(0, 0, 2, 0, 3)
}
/// `CLAMPS ar, as, bit` (`bit` in `7..=22`)
#[must_use]
pub const fn clamps(r: u8, s: u8, bit: u8) -> [u8; 3] {
    qrst(3, 3, r, s, bit.saturating_sub(7) & 0xF)
}
/// `RFI level` (`level` in `1..=7`)
#[must_use]
pub const fn rfi(level: u8) -> [u8; 3] {
    qrst(0, 0, 3, level & 0xF, 1)
}
/// `EXCW`
#[must_use]
pub const fn excw() -> [u8; 3] {
    qrst(0, 0, 2, 0, 8)
}
/// `MEMW`
#[must_use]
pub const fn memw() -> [u8; 3] {
    qrst(0, 0, 2, 0, 12)
}
/// `EXTW`
#[must_use]
pub const fn extw() -> [u8; 3] {
    qrst(0, 0, 2, 0, 13)
}
/// `NOP`
#[must_use]
pub const fn nop() -> [u8; 3] {
    qrst(0, 0, 2, 0, 15)
}
/// `WAITI level`
#[must_use]
pub const fn waiti(level: u8) -> [u8; 3] {
    qrst(0, 0, 7, level & 0xF, 0)
}
/// `BREAK s, t`
#[must_use]
pub const fn break_inst(s: u8, t: u8) -> [u8; 3] {
    qrst(0, 0, 4, s, t)
}
/// `SYSCALL`
#[must_use]
pub const fn syscall() -> [u8; 3] {
    qrst(0, 0, 5, 0, 0)
}
/// `ILL`
#[must_use]
pub const fn ill() -> [u8; 3] {
    qrst(0, 0, 0, 0, 0)
}
