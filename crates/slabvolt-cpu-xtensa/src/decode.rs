//! Little-endian Xtensa LX6 instruction decoder (24-bit core + 16-bit Code Density).

/// Signed 4-bit branch-immediate lookup table (`BEQI`, `BNEI`, `BLTI`, `BGEI`).
pub const B4CONST: [i32; 16] = [-1, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];

/// Unsigned 4-bit branch-immediate lookup table (`BLTUI`, `BGEUI`).
pub const B4CONSTU: [u32; 16] = [32768, 65536, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];

/// A decoded Xtensa LX6 instruction and its byte length (2 or 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedInstr {
    /// Decoded instruction variant.
    pub instr: Instr,
    /// Encoded length in bytes (`2` for `.N` Code Density, `3` for core ISA).
    pub len: u8,
}

/// Decoded Xtensa LX6 instructions.
#[allow(missing_docs)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instr {
    // --- ALU & bitwise ---
    Add { r: u8, s: u8, t: u8 },
    Addx2 { r: u8, s: u8, t: u8 },
    Addx4 { r: u8, s: u8, t: u8 },
    Addx8 { r: u8, s: u8, t: u8 },
    Sub { r: u8, s: u8, t: u8 },
    Subx2 { r: u8, s: u8, t: u8 },
    Subx4 { r: u8, s: u8, t: u8 },
    Subx8 { r: u8, s: u8, t: u8 },
    Addi { t: u8, s: u8, imm: i8 },
    Addmi { t: u8, s: u8, imm: i8 },
    And { r: u8, s: u8, t: u8 },
    Or { r: u8, s: u8, t: u8 },
    Xor { r: u8, s: u8, t: u8 },
    Neg { r: u8, t: u8 },
    Abs { r: u8, t: u8 },
    Min { r: u8, s: u8, t: u8 },
    Max { r: u8, s: u8, t: u8 },
    Minu { r: u8, s: u8, t: u8 },
    Maxu { r: u8, s: u8, t: u8 },
    Movi { t: u8, imm: i16 },
    Moveqz { r: u8, s: u8, t: u8 },
    Movnez { r: u8, s: u8, t: u8 },
    Movltz { r: u8, s: u8, t: u8 },
    Movgez { r: u8, s: u8, t: u8 },
    Sext { r: u8, s: u8, bit: u8 },
    Clamps { r: u8, s: u8, bit: u8 },
    Extui { r: u8, t: u8, shift: u8, mask_bits: u8 },
    Nsau { t: u8, s: u8 },
    Nsa { t: u8, s: u8 },
    Mull { r: u8, s: u8, t: u8 },
    Muluh { r: u8, s: u8, t: u8 },
    Mulsh { r: u8, s: u8, t: u8 },
    Mul16u { r: u8, s: u8, t: u8 },
    Mul16s { r: u8, s: u8, t: u8 },
    Quou { r: u8, s: u8, t: u8 },
    Quos { r: u8, s: u8, t: u8 },
    Remu { r: u8, s: u8, t: u8 },
    Rems { r: u8, s: u8, t: u8 },

    // --- Shifts ---
    Ssr { s: u8 },
    Ssl { s: u8 },
    Ssa8l { s: u8 },
    Ssa8b { s: u8 },
    Ssai { imm: u8 },
    Sll { r: u8, s: u8 },
    Srl { r: u8, t: u8 },
    Sra { r: u8, t: u8 },
    Src { r: u8, s: u8, t: u8 },
    Slli { r: u8, s: u8, sa: u8 },
    Srli { r: u8, t: u8, sa: u8 },
    Srai { r: u8, t: u8, sa: u8 },

    // --- Load / Store ---
    L8ui { t: u8, s: u8, offset: u32 },
    L16si { t: u8, s: u8, offset: u32 },
    L16ui { t: u8, s: u8, offset: u32 },
    L32i { t: u8, s: u8, offset: u32 },
    L32r { t: u8, imm16: u16 },
    S8i { t: u8, s: u8, offset: u32 },
    S16i { t: u8, s: u8, offset: u32 },
    S32i { t: u8, s: u8, offset: u32 },
    S32c1i { t: u8, s: u8, offset: u32 },

    // --- Control flow & Branches ---
    J { offset: i32 },
    Jx { s: u8 },
    Call0 { offset: i32 },
    Call4 { offset: i32 },
    Call8 { offset: i32 },
    Call12 { offset: i32 },
    Callx0 { s: u8 },
    Callx4 { s: u8 },
    Callx8 { s: u8 },
    Callx12 { s: u8 },
    Entry { s: u8, frame_size: u32 },
    Ret,
    Retw,
    Beq { s: u8, t: u8, offset: i32 },
    Bne { s: u8, t: u8, offset: i32 },
    Blt { s: u8, t: u8, offset: i32 },
    Bge { s: u8, t: u8, offset: i32 },
    Bltu { s: u8, t: u8, offset: i32 },
    Bgeu { s: u8, t: u8, offset: i32 },
    Beqi { s: u8, imm: i32, offset: i32 },
    Bnei { s: u8, imm: i32, offset: i32 },
    Blti { s: u8, imm: i32, offset: i32 },
    Bgei { s: u8, imm: i32, offset: i32 },
    Bltui { s: u8, imm: u32, offset: i32 },
    Bgeui { s: u8, imm: u32, offset: i32 },
    Beqz { s: u8, offset: i32 },
    Bnez { s: u8, offset: i32 },
    Bltz { s: u8, offset: i32 },
    Bgez { s: u8, offset: i32 },
    Ball { s: u8, t: u8, offset: i32 },
    Bany { s: u8, t: u8, offset: i32 },
    Bnall { s: u8, t: u8, offset: i32 },
    Bnone { s: u8, t: u8, offset: i32 },
    Bbc { s: u8, t: u8, offset: i32 },
    Bbs { s: u8, t: u8, offset: i32 },
    Bbci { s: u8, bit: u8, offset: i32 },
    Bbsi { s: u8, bit: u8, offset: i32 },

    // --- Zero-overhead loops ---
    Loop { s: u8, offset: u32 },
    Loopnez { s: u8, offset: u32 },
    Loopgtz { s: u8, offset: u32 },

    // --- 16-bit Code Density (.N) ---
    AddN { r: u8, s: u8, t: u8 },
    AddiN { r: u8, s: u8, imm: i8 },
    MovN { t: u8, s: u8 },
    MoviN { s: u8, imm: i8 },
    L32iN { t: u8, s: u8, offset: u32 },
    S32iN { t: u8, s: u8, offset: u32 },
    BeqzN { s: u8, offset: u32 },
    BnezN { s: u8, offset: u32 },
    RetN,
    RetwN,
    NopN,
    IllN,
    BreakN { s: u8 },

    // --- Special / System / Sync ---
    Rsr { t: u8, sr: u8 },
    Wsr { t: u8, sr: u8 },
    Xsr { t: u8, sr: u8 },
    Rsil { t: u8, level: u8 },
    Rfe,
    Rfi { level: u8 },
    Rfwo,
    Rfwu,
    Rotw { imm: i8 },
    Memw,
    Isync,
    Dsync,
    Rsync,
    Esync,
    Extw,
    Excw,
    Nop,
    Waiti { level: u8 },
    Break { s: u8, t: u8 },
    Syscall,
    Ill,
}

#[inline]
const fn sign_extend(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

/// Returns `true` if the first byte `b0` begins a 16-bit Code Density instruction.
#[must_use]
pub const fn is_narrow(b0: u8) -> bool {
    (b0 & 0x08) != 0
}

/// Decode a little-endian Xtensa LX6 instruction from its first 3 bytes.
///
/// When `bytes[0] & 0x08 != 0`, only `bytes[0..2]` are inspected (16-bit Code
/// Density instruction, `len == 2`). Otherwise all 3 bytes are decoded (24-bit
/// core instruction, `len == 3`).
#[must_use]
pub fn decode(bytes: [u8; 3]) -> DecodedInstr {
    if is_narrow(bytes[0]) {
        let w = u16::from_le_bytes([bytes[0], bytes[1]]);
        return DecodedInstr {
            instr: decode16(w),
            len: 2,
        };
    }
    let w = u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16);
    DecodedInstr {
        instr: decode24(w),
        len: 3,
    }
}

fn decode16(w: u16) -> Instr {
    let op0 = (w & 0xF) as u8;
    let t = ((w >> 4) & 0xF) as u8;
    let s = ((w >> 8) & 0xF) as u8;
    let r = ((w >> 12) & 0xF) as u8;

    match op0 {
        8 => Instr::L32iN {
            t,
            s,
            offset: u32::from(r) << 2,
        },
        9 => Instr::S32iN {
            t,
            s,
            offset: u32::from(r) << 2,
        },
        10 => Instr::AddN { r, s, t },
        11 => Instr::AddiN {
            r,
            s,
            imm: if t == 0 { -1 } else { t as i8 },
        },
        12 => {
            if (t & 0x8) == 0 {
                let raw = ((t & 0x7) << 4) | r;
                let imm = if raw >= 96 { (raw as i16 - 128) as i8 } else { raw as i8 };
                Instr::MoviN { s, imm }
            } else {
                let offset = u32::from(((t & 0x3) << 4) | r);
                if (t & 0x4) == 0 {
                    Instr::BeqzN { s, offset }
                } else {
                    Instr::BnezN { s, offset }
                }
            }
        }
        13 => match r {
            0 => Instr::MovN { t, s },
            15 => match t {
                0 if s == 0 => Instr::RetN,
                1 if s == 0 => Instr::RetwN,
                2 => Instr::BreakN { s },
                3 if s == 0 => Instr::NopN,
                6 if s == 0 => Instr::IllN,
                _ => Instr::IllN,
            },
            _ => Instr::IllN,
        },
        _ => Instr::IllN,
    }
}

fn decode24(w: u32) -> Instr {
    let op0 = (w & 0xF) as u8;
    let t = ((w >> 4) & 0xF) as u8;
    let s = ((w >> 8) & 0xF) as u8;
    let r = ((w >> 12) & 0xF) as u8;
    let op1 = ((w >> 16) & 0xF) as u8;
    let op2 = ((w >> 20) & 0xF) as u8;
    let imm8 = ((w >> 16) & 0xFF) as u8;

    match op0 {
        0 => decode_qrst(r, s, t, op1, op2),
        1 => Instr::L32r {
            t,
            imm16: ((w >> 8) & 0xFFFF) as u16,
        },
        2 => decode_lsai(r, s, t, imm8),
        5 => {
            let n = (w >> 4) & 0x3;
            let offset = sign_extend((w >> 6) & 0x3_FFFF, 18);
            match n {
                0 => Instr::Call0 { offset },
                1 => Instr::Call4 { offset },
                2 => Instr::Call8 { offset },
                3 => Instr::Call12 { offset },
                _ => unreachable!(),
            }
        }
        6 => decode_si(w, r, s, imm8),
        7 => decode_b(r, s, t, imm8),
        _ => Instr::Ill,
    }
}

fn decode_qrst(r: u8, s: u8, t: u8, op1: u8, op2: u8) -> Instr {
    match op1 {
        0 => match op2 {
            0 => decode_st0(r, s, t),
            1 => Instr::And { r, s, t },
            2 => Instr::Or { r, s, t },
            3 => Instr::Xor { r, s, t },
            4 => decode_st1(r, s, t),
            6 => match s {
                0 => Instr::Neg { r, t },
                1 => Instr::Abs { r, t },
                _ => Instr::Ill,
            },
            8 => Instr::Add { r, s, t },
            9 => Instr::Addx2 { r, s, t },
            10 => Instr::Addx4 { r, s, t },
            11 => Instr::Addx8 { r, s, t },
            12 => Instr::Sub { r, s, t },
            13 => Instr::Subx2 { r, s, t },
            14 => Instr::Subx4 { r, s, t },
            15 => Instr::Subx8 { r, s, t },
            _ => Instr::Ill,
        },
        1 => match op2 {
            0 | 1 => {
                let sh = ((op2 & 1) << 4) | t;
                if sh == 0 {
                    Instr::Ill
                } else {
                    Instr::Slli { r, s, sa: 32 - sh }
                }
            }
            2 | 3 => Instr::Srai {
                r,
                t,
                sa: ((op2 & 1) << 4) | s,
            },
            4 => Instr::Srli { r, t, sa: s },
            6 => Instr::Xsr { t, sr: (r << 4) | s },
            8 => Instr::Src { r, s, t },
            9 => Instr::Srl { r, t },
            10 => Instr::Sll { r, s },
            11 => Instr::Sra { r, t },
            12 => Instr::Mul16u { r, s, t },
            13 => Instr::Mul16s { r, s, t },
            _ => Instr::Ill,
        },
        2 => match op2 {
            8 => Instr::Mull { r, s, t },
            10 => Instr::Muluh { r, s, t },
            11 => Instr::Mulsh { r, s, t },
            12 => Instr::Quou { r, s, t },
            13 => Instr::Quos { r, s, t },
            14 => Instr::Remu { r, s, t },
            15 => Instr::Rems { r, s, t },
            _ => Instr::Ill,
        },
        3 => match op2 {
            0 => Instr::Rsr { t, sr: (r << 4) | s },
            1 => Instr::Wsr { t, sr: (r << 4) | s },
            2 => Instr::Sext { r, s, bit: t + 7 },
            3 => Instr::Clamps { r, s, bit: t + 7 },
            4 => Instr::Min { r, s, t },
            5 => Instr::Max { r, s, t },
            6 => Instr::Minu { r, s, t },
            7 => Instr::Maxu { r, s, t },
            8 => Instr::Moveqz { r, s, t },
            9 => Instr::Movnez { r, s, t },
            10 => Instr::Movltz { r, s, t },
            11 => Instr::Movgez { r, s, t },
            _ => Instr::Ill,
        },
        4 | 5 => Instr::Extui {
            r,
            t,
            shift: ((op1 & 1) << 4) | s,
            mask_bits: op2 + 1,
        },
        _ => Instr::Ill,
    }
}

fn decode_st0(r: u8, s: u8, t: u8) -> Instr {
    match r {
        0 => match t {
            0 if s == 0 => Instr::Ill,
            8 if s == 0 => Instr::Ret,
            9 if s == 0 => Instr::Retw,
            10 => Instr::Jx { s },
            12 => Instr::Callx0 { s },
            13 => Instr::Callx4 { s },
            14 => Instr::Callx8 { s },
            15 => Instr::Callx12 { s },
            _ => Instr::Ill,
        },
        2 if s == 0 => match t {
            0 => Instr::Isync,
            1 => Instr::Rsync,
            2 => Instr::Esync,
            3 => Instr::Dsync,
            8 => Instr::Excw,
            12 => Instr::Memw,
            13 => Instr::Extw,
            15 => Instr::Nop,
            _ => Instr::Ill,
        },
        3 => match t {
            0 if s == 0 => Instr::Rfe,
            1 => Instr::Rfi { level: s },
            4 if s == 0 => Instr::Rfwo,
            5 if s == 0 => Instr::Rfwu,
            _ => Instr::Ill,
        },
        4 => Instr::Break { s, t },
        5 if s == 0 && t == 0 => Instr::Syscall,
        6 => Instr::Rsil { t, level: s },
        7 if t == 0 => Instr::Waiti { level: s },
        _ => Instr::Ill,
    }
}

fn decode_st1(r: u8, s: u8, t: u8) -> Instr {
    match r {
        0 if t == 0 => Instr::Ssr { s },
        1 if t == 0 => Instr::Ssl { s },
        2 if t == 0 => Instr::Ssa8l { s },
        3 if t == 0 => Instr::Ssa8b { s },
        4 if (t & 0xE) == 0 => Instr::Ssai {
            imm: ((t & 1) << 4) | s,
        },
        8 if s == 0 => Instr::Rotw {
            imm: sign_extend(u32::from(t), 4) as i8,
        },
        14 => Instr::Nsa { t, s },
        15 => Instr::Nsau { t, s },
        _ => Instr::Ill,
    }
}

fn decode_lsai(r: u8, s: u8, t: u8, imm8: u8) -> Instr {
    match r {
        0 => Instr::L8ui {
            t,
            s,
            offset: u32::from(imm8),
        },
        1 => Instr::L16ui {
            t,
            s,
            offset: u32::from(imm8) << 1,
        },
        2 => Instr::L32i {
            t,
            s,
            offset: u32::from(imm8) << 2,
        },
        4 => Instr::S8i {
            t,
            s,
            offset: u32::from(imm8),
        },
        5 => Instr::S16i {
            t,
            s,
            offset: u32::from(imm8) << 1,
        },
        6 => Instr::S32i {
            t,
            s,
            offset: u32::from(imm8) << 2,
        },
        9 => Instr::L16si {
            t,
            s,
            offset: u32::from(imm8) << 1,
        },
        10 => {
            let imm12 = (u32::from(s) << 8) | u32::from(imm8);
            Instr::Movi {
                t,
                imm: sign_extend(imm12, 12) as i16,
            }
        }
        12 => Instr::Addi { t, s, imm: imm8 as i8 },
        13 => Instr::Addmi { t, s, imm: imm8 as i8 },
        14 => Instr::S32c1i {
            t,
            s,
            offset: u32::from(imm8) << 2,
        },
        _ => Instr::Ill,
    }
}

fn decode_si(w: u32, r: u8, s: u8, imm8: u8) -> Instr {
    let n = (w >> 4) & 0x3;
    let m = (w >> 6) & 0x3;
    match n {
        0 => Instr::J {
            offset: sign_extend((w >> 6) & 0x3_FFFF, 18),
        },
        1 => {
            let offset = sign_extend((w >> 12) & 0xFFF, 12);
            match m {
                0 => Instr::Beqz { s, offset },
                1 => Instr::Bnez { s, offset },
                2 => Instr::Bltz { s, offset },
                3 => Instr::Bgez { s, offset },
                _ => unreachable!(),
            }
        }
        2 => {
            let offset = i32::from(imm8 as i8);
            let imm = B4CONST[usize::from(r)];
            match m {
                0 => Instr::Beqi { s, imm, offset },
                1 => Instr::Bnei { s, imm, offset },
                2 => Instr::Blti { s, imm, offset },
                3 => Instr::Bgei { s, imm, offset },
                _ => unreachable!(),
            }
        }
        3 => match m {
            0 => Instr::Entry {
                s,
                frame_size: ((w >> 12) & 0xFFF) << 3,
            },
            1 => match r {
                8 => Instr::Loop {
                    s,
                    offset: u32::from(imm8),
                },
                9 => Instr::Loopnez {
                    s,
                    offset: u32::from(imm8),
                },
                10 => Instr::Loopgtz {
                    s,
                    offset: u32::from(imm8),
                },
                _ => Instr::Ill,
            },
            2 => Instr::Bltui {
                s,
                imm: B4CONSTU[usize::from(r)],
                offset: i32::from(imm8 as i8),
            },
            3 => Instr::Bgeui {
                s,
                imm: B4CONSTU[usize::from(r)],
                offset: i32::from(imm8 as i8),
            },
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

fn decode_b(r: u8, s: u8, t: u8, imm8: u8) -> Instr {
    let offset = i32::from(imm8 as i8);
    match r {
        0 => Instr::Bnone { s, t, offset },
        1 => Instr::Beq { s, t, offset },
        2 => Instr::Blt { s, t, offset },
        3 => Instr::Bltu { s, t, offset },
        4 => Instr::Ball { s, t, offset },
        5 => Instr::Bbc { s, t, offset },
        6 | 7 => Instr::Bbci {
            s,
            bit: ((r & 1) << 4) | t,
            offset,
        },
        8 => Instr::Bany { s, t, offset },
        9 => Instr::Bne { s, t, offset },
        10 => Instr::Bge { s, t, offset },
        11 => Instr::Bgeu { s, t, offset },
        12 => Instr::Bnall { s, t, offset },
        13 => Instr::Bbs { s, t, offset },
        14 | 15 => Instr::Bbsi {
            s,
            bit: ((r & 1) << 4) | t,
            offset,
        },
        _ => unreachable!(),
    }
}
