//! Reads moho's precompiled chunks: Lua 5.0's `lundump` format with moho's
//! sizes.
//!
//! The header is fixed, so it's matched byte for byte:
//!
//! ```text
//! 1b 4c 75 61   ESC "Lua"
//! 05 01 01      moho's version / format bytes (stock 5.0 has 0x50, then the
//!               endianness byte; moho's chunks have one byte more, and only
//!               ever these values: little-endian)
//! 04 04 04      sizeof int, size_t, Instruction
//! 06 08 09 09   bits of OP, A, B, C
//! 04            sizeof lua_Number: moho's Lua uses `float`
//! 3b af ef 4b   the test number 31415926.0 as an f32
//! ```
//!
//! Then the main function, laid out as in 5.0's `LoadFunction`: source name,
//! line defined, upvalue / parameter / vararg / stack counts, line info,
//! locals (name and pc range), upvalue names, constants (nil, number,
//! string), nested functions, code. Anything else is rejected.

/// The header moho writes, through the test number.
pub const HEADER: [u8; 19] = [
    0x1b, b'L', b'u', b'a', 0x05, 0x01, 0x01, 0x04, 0x04, 0x04, 0x06, 0x08, 0x09, 0x09, 0x04, 0x3b, 0xaf, 0xef, 0x4b,
];

/// A constant in a function's constant table.
#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Nil,
    Number(f32),
    String(Vec<u8>),
}

/// A local variable's debug info: it lives in `startpc..endpc`.
#[derive(Clone, Debug)]
pub struct LocVar {
    pub name: Vec<u8>,
    pub startpc: usize,
    pub endpc: usize,
}

/// One function prototype.
#[derive(Clone, Debug, Default)]
pub struct Proto {
    pub source: Option<Vec<u8>>,
    pub line_defined: u32,
    pub nups: u8,
    pub numparams: u8,
    pub is_vararg: bool,
    pub maxstacksize: u8,
    pub lineinfo: Vec<u32>,
    pub locvars: Vec<LocVar>,
    pub upvalues: Vec<Vec<u8>>,
    pub constants: Vec<Constant>,
    pub protos: Vec<Proto>,
    pub code: Vec<u32>,
}

impl Proto {
    /// The source line of instruction `pc`, if there's line info.
    pub fn line(&self, pc: usize) -> Option<u32> {
        self.lineinfo.get(pc).copied()
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.bytes.len()).ok_or("unexpected end of chunk")?;
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A non-negative `int` (5.0's `LoadInt` rejects negatives).
    fn int(&mut self) -> Result<usize, String> {
        let v = self.u32()?;
        if v > i32::MAX as u32 {
            return Err("bad integer in chunk".into());
        }
        Ok(v as usize)
    }

    /// A count of items still to read, each at least `min` bytes: rejects
    /// counts the rest of the chunk can't hold before allocating for them.
    fn count(&mut self, min: usize) -> Result<usize, String> {
        let n = self.int()?;
        if n.saturating_mul(min) > self.bytes.len() - self.pos {
            return Err("count past the end of the chunk".into());
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<Option<Vec<u8>>, String> {
        let n = self.u32()? as usize;
        if n == 0 {
            return Ok(None);
        }
        let s = self.take(n)?;
        // The length counts the trailing NUL.
        Ok(Some(s[..n - 1].to_vec()))
    }

    fn function(&mut self, depth: usize, parent: Option<&[u8]>) -> Result<Proto, String> {
        if depth > 200 {
            return Err("functions nested too deeply".into());
        }
        // A nested function's source is its parent's.
        let source = self.string()?.or_else(|| parent.map(<[u8]>::to_vec));
        let line_defined = self.int()? as u32;
        let nups = self.byte()?;
        let numparams = self.byte()?;
        let is_vararg = self.byte()? != 0;
        let maxstacksize = self.byte()?;
        let n = self.count(4)?;
        let lineinfo = (0..n).map(|_| self.int().map(|l| l as u32)).collect::<Result<Vec<_>, _>>()?;
        let n = self.count(12)?;
        let mut locvars = Vec::with_capacity(n);
        for _ in 0..n {
            let name = self.string()?.unwrap_or_default();
            let startpc = self.int()?;
            let endpc = self.int()?;
            locvars.push(LocVar { name, startpc, endpc });
        }
        let n = self.count(4)?;
        if n != 0 && n != nups as usize {
            return Err(format!("bad upvalue count: {n} names for {nups} upvalues"));
        }
        let upvalues = (0..n).map(|_| self.string().map(Option::unwrap_or_default)).collect::<Result<Vec<_>, _>>()?;
        let n = self.count(1)?;
        let mut constants = Vec::with_capacity(n);
        for _ in 0..n {
            constants.push(match self.byte()? {
                0 => Constant::Nil,
                3 => Constant::Number(f32::from_le_bytes(self.take(4)?.try_into().unwrap())),
                4 => Constant::String(self.string()?.unwrap_or_default()),
                t => return Err(format!("bad constant type {t}")),
            });
        }
        let n = self.count(1)?;
        let protos = (0..n).map(|_| self.function(depth + 1, source.as_deref())).collect::<Result<Vec<_>, _>>()?;
        let n = self.count(4)?;
        let code = (0..n).map(|_| self.u32()).collect::<Result<Vec<_>, _>>()?;
        if code.is_empty() {
            return Err("function with no code".into());
        }
        if !lineinfo.is_empty() && lineinfo.len() != code.len() {
            return Err("line info doesn't match the code".into());
        }
        Ok(Proto { source, line_defined, nups, numparams, is_vararg, maxstacksize, lineinfo, locvars, upvalues, constants, protos, code })
    }
}

/// Parses a chunk into its main function. Bytes after the main function are
/// ignored, as moho's loader ignores them (a script hook appended to a
/// precompiled file never runs in the real game).
pub fn undump(bytes: &[u8]) -> Result<Proto, String> {
    if !bytes.starts_with(&HEADER) {
        let got: Vec<String> = bytes.iter().take(HEADER.len()).map(|b| format!("{b:02x}")).collect();
        return Err(format!("not a moho Lua 5.0 chunk (header {})", got.join(" ")));
    }
    let mut r = Reader { bytes, pos: HEADER.len() };
    r.function(0, None)
}
