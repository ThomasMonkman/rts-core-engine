//! Moho's Lua 5.0 instruction set.
//!
//! Moho's VM has 39 opcodes, not stock 5.0's 35: four bitwise ones (`BAND`,
//! `BOR`, `BSHL`, `BSHR`) sit between `DIV` and `POW`, which moves every
//! opcode after them. The order is the binary's own opcode-name table
//! (`luaP_opnames` in `SupremeCommander.exe`: `MOVE`, `LOADK`, ... `CLOSURE`).
//! The encoding is stock 5.0's: OP in the low 6 bits, then C (9), B (9) and
//! A (8); `Bx` is B and C together, `sBx` is `Bx - 131071`, and an RK
//! operand of 250 or more is constant `x - 250`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Move,
    LoadK,
    LoadBool,
    LoadNil,
    GetUpval,
    GetGlobal,
    GetTable,
    SetGlobal,
    SetUpval,
    SetTable,
    NewTable,
    /// `SELF`.
    Method,
    Add,
    Sub,
    Mul,
    Div,
    BAnd,
    BOr,
    BShl,
    BShr,
    Pow,
    Unm,
    Not,
    Concat,
    Jmp,
    Eq,
    Lt,
    Le,
    Test,
    Call,
    TailCall,
    Return,
    ForLoop,
    TForLoop,
    TForPrep,
    SetList,
    SetListO,
    Close,
    Closure,
}

const OPS: [Op; 39] = [
    Op::Move,
    Op::LoadK,
    Op::LoadBool,
    Op::LoadNil,
    Op::GetUpval,
    Op::GetGlobal,
    Op::GetTable,
    Op::SetGlobal,
    Op::SetUpval,
    Op::SetTable,
    Op::NewTable,
    Op::Method,
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Div,
    Op::BAnd,
    Op::BOr,
    Op::BShl,
    Op::BShr,
    Op::Pow,
    Op::Unm,
    Op::Not,
    Op::Concat,
    Op::Jmp,
    Op::Eq,
    Op::Lt,
    Op::Le,
    Op::Test,
    Op::Call,
    Op::TailCall,
    Op::Return,
    Op::ForLoop,
    Op::TForLoop,
    Op::TForPrep,
    Op::SetList,
    Op::SetListO,
    Op::Close,
    Op::Closure,
];

/// An RK operand at or above this is a constant index plus `MAXSTACK`.
pub const MAXSTACK: u32 = 250;
const MAXARG_SBX: i32 = (1 << 17) - 1;
/// Array items a `SETLIST` flushes at most (5.0's `LFIELDS_PER_FLUSH`).
pub const FIELDS_PER_FLUSH: u32 = 32;

#[derive(Clone, Copy, Debug)]
pub struct Instr {
    pub op: Op,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

impl Instr {
    pub fn decode(word: u32) -> Option<Instr> {
        let op = *OPS.get((word & 0x3f) as usize)?;
        Some(Instr { op, a: word >> 24, b: (word >> 15) & 0x1ff, c: (word >> 6) & 0x1ff })
    }

    pub fn bx(&self) -> u32 {
        (self.b << 9) | self.c
    }

    pub fn sbx(&self) -> i32 {
        self.bx() as i32 - MAXARG_SBX
    }
}

impl std::fmt::Display for Instr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.op {
            Op::LoadK | Op::GetGlobal | Op::SetGlobal | Op::Closure | Op::SetList | Op::SetListO => write!(f, "{:?} {} {}", self.op, self.a, self.bx()),
            Op::Jmp | Op::ForLoop | Op::TForPrep => write!(f, "{:?} {} {}", self.op, self.a, self.sbx()),
            _ => write!(f, "{:?} {} {} {}", self.op, self.a, self.b, self.c),
        }
    }
}
