//! Function prototypes: the compiler's output (`Proto` in `lobject.h`).
//!
//! A [`Proto`] is plain data that does not use the heap of the runtime
//! (#5): constants hold their own bytes, nested prototypes are owned, and
//! nothing refers to a Lua state. The VM (#7) turns the constants into
//! values when a chunk is loaded, and `string.dump` (#50) serializes a
//! `Proto` as it is ([`dump`](super::dump)).
//!
//! Line information is kept in the reference's compressed form
//! (`lineinfo` and `abslineinfo`, see [`Proto::line`]), so a dump has the
//! same bytes as one of `lua5.5`. A stripped binary chunk has no line
//! information, no source and no names of locals and upvalues.

use alloc::rc::Rc;
use alloc::vec::Vec;

/// An encoded instruction (`Instruction`). See [`opcodes`](super::opcodes).
pub type Instruction = u32;

/// The function has hidden vararg arguments (`PF_VAHID`).
pub const PF_VAHID: u8 = 1;
/// The function has a vararg table (`PF_VATAB`).
pub const PF_VATAB: u8 = 2;

/// Marks an entry of [`Proto::lineinfo`] whose line is in
/// [`Proto::abslineinfo`] (`ABSLINEINFO`).
pub const ABSLINEINFO: i8 = -0x80;
/// The largest line difference that fits an entry of [`Proto::lineinfo`],
/// plus one (`LIMLINEDIFF`).
pub const LIMLINEDIFF: i32 = 0x80;
/// The maximum number of instructions between two entries of
/// [`Proto::abslineinfo`] (`MAXIWTHABS`).
pub const MAXIWTHABS: u32 = 128;

/// The absolute line of instruction `pc` (`AbsLineInfo`): an entry of
/// [`Proto::abslineinfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbsLineInfo {
    /// The instruction.
    pub pc: i32,
    /// Its line.
    pub line: i32,
}

/// A function prototype.
#[derive(Debug, Clone, PartialEq)]
pub struct Proto {
    /// The instructions.
    pub code: Vec<Instruction>,
    /// The line of each instruction, as the difference from the line of
    /// the previous one (from [`linedefined`](Self::linedefined) for the
    /// first), or [`ABSLINEINFO`] if the line is in
    /// [`abslineinfo`](Self::abslineinfo) (`lineinfo`). Empty if there is
    /// no line information (a stripped binary chunk); otherwise one entry
    /// per instruction.
    pub lineinfo: Vec<i8>,
    /// The absolute lines of the instructions marked [`ABSLINEINFO`], in
    /// order (`abslineinfo`).
    pub abslineinfo: Vec<AbsLineInfo>,
    /// The constants (`k`).
    pub constants: Vec<Constant>,
    /// The prototypes of the functions defined in this one (`p`).
    pub protos: Vec<Proto>,
    /// The upvalue descriptors.
    pub upvalues: Vec<UpvalDesc>,
    /// Debug information about the local variables (`locvars`).
    pub locvars: Vec<LocVar>,
    /// The number of fixed parameters (`numparams`), including the implicit
    /// `self` of a method.
    pub numparams: u8,
    /// [`PF_VAHID`] and [`PF_VATAB`] (`flag`).
    pub flag: u8,
    /// The number of registers the function needs (`maxstacksize`).
    pub maxstacksize: u8,
    /// The line where the definition starts, 0 for the main chunk
    /// (`linedefined`).
    pub linedefined: u32,
    /// The line where the definition ends, 0 for the main chunk
    /// (`lastlinedefined`).
    pub lastlinedefined: u32,
    /// The chunk name, as given to the compiler (`source`), shared by all
    /// prototypes of a chunk. `None` in a stripped binary chunk.
    pub source: Option<Rc<[u8]>>,
}

impl Proto {
    /// An empty prototype for a function of `source` (`luaF_newproto`).
    pub fn new(source: Option<Rc<[u8]>>) -> Self {
        Proto {
            code: Vec::with_capacity(32),
            lineinfo: Vec::with_capacity(32),
            abslineinfo: Vec::new(),
            constants: Vec::with_capacity(8),
            protos: Vec::new(),
            upvalues: Vec::new(),
            locvars: Vec::new(),
            numparams: 0,
            flag: 0,
            maxstacksize: 0,
            linedefined: 0,
            lastlinedefined: 0,
            source,
        }
    }

    /// Whether the function is vararg (`isvararg`).
    pub fn is_vararg(&self) -> bool {
        self.flag & (PF_VAHID | PF_VATAB) != 0
    }

    /// The source, or `=?` for a stripped chunk, as the debug interface
    /// reports it (`funcinfo`).
    pub fn source_name(&self) -> &[u8] {
        self.source.as_deref().unwrap_or(b"=?")
    }

    /// Whether the prototype has line information: it was not stripped.
    pub fn has_line_info(&self) -> bool {
        !self.lineinfo.is_empty()
    }

    /// The line of instruction `pc`, or `None` if there is no line
    /// information (`luaG_getfuncline`). The line is the one of the
    /// closest instruction before `pc` with an absolute line (or
    /// [`linedefined`](Self::linedefined)), plus the differences up to
    /// `pc`. Malformed line information gives `None`, never a panic.
    ///
    /// ```
    /// use rust_lua::lex::Lexer;
    /// use rust_lua::{compile, parse};
    ///
    /// let block = parse::parse(Lexer::new(b"local a = 1\nreturn a", b"=x")).unwrap();
    /// let main = compile::compile(&block, b"=x").unwrap();
    /// // VARARGPREP, LOADI, RETURN1, RETURN
    /// let lines: Vec<_> = (0..main.code.len()).map(|pc| main.line(pc)).collect();
    /// assert_eq!(lines, [Some(1), Some(1), Some(2), Some(2)]);
    /// ```
    pub fn line(&self, pc: usize) -> Option<u32> {
        if !self.has_line_info() {
            return None;
        }
        // `getbaseline`: the last absolute line at or before `pc`. A binary
        // search instead of the reference's estimate, which assumes
        // well-formed data.
        let i = self
            .abslineinfo
            .partition_point(|abs| i64::from(abs.pc) <= pc as i64);
        let (basepc, mut line) = match i.checked_sub(1) {
            None => (0, i64::from(self.linedefined)),
            Some(i) => {
                let abs = self.abslineinfo[i];
                (usize::try_from(abs.pc).ok()? + 1, i64::from(abs.line))
            }
        };
        for &delta in self.lineinfo.get(basepc..=pc)? {
            line += i64::from(delta);
        }
        u32::try_from(line).ok()
    }

    /// Whether instruction `newpc` is on another line than `oldpc`, which
    /// comes before it (`changedline`). Without line information, lines
    /// never change.
    pub fn changed_line(&self, oldpc: usize, newpc: usize) -> bool {
        if !self.has_line_info() {
            return false;
        }
        if newpc.wrapping_sub(oldpc) < (MAXIWTHABS / 2) as usize {
            // Close together: add the differences, unless an absolute line
            // is in the way.
            let mut delta = 0i32;
            for pc in oldpc + 1..=newpc {
                match self.lineinfo.get(pc) {
                    Some(&d) if d != ABSLINEINFO => delta += i32::from(d),
                    _ => return self.line(oldpc) != self.line(newpc),
                }
            }
            return delta != 0;
        }
        self.line(oldpc) != self.line(newpc)
    }
}

/// A constant (an entry of `k`). Strings are byte strings, as in Lua.
/// Strings are shared (`Rc`), as a binary chunk can use one string many
/// times.
#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<[u8]>),
}

/// The kind of a variable (the `VDKREG` … `GDKCONST` constants in
/// `lparser.h`). Upvalue descriptors keep the kind of the variable they
/// refer to, so assignments to read-only upvalues can be rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum VarKind {
    /// A regular local (`VDKREG`).
    Reg = 0,
    /// A `<const>` local (`RDKCONST`).
    Const = 1,
    /// A named vararg parameter (`RDKVAVAR`).
    VaVar = 2,
    /// A to-be-closed local (`RDKTOCLOSE`).
    ToClose = 3,
    /// A `<const>` local with a compile-time constant value (`RDKCTC`).
    CompileTimeConst = 4,
    /// A declared global (`GDKREG`).
    Global = 5,
    /// A `<const>` global (`GDKCONST`).
    GlobalConst = 6,
}

impl VarKind {
    /// The kind with number `n` (as stored in a binary chunk), if there is
    /// one.
    pub fn from_u8(n: u8) -> Option<VarKind> {
        Some(match n {
            0 => VarKind::Reg,
            1 => VarKind::Const,
            2 => VarKind::VaVar,
            3 => VarKind::ToClose,
            4 => VarKind::CompileTimeConst,
            5 => VarKind::Global,
            6 => VarKind::GlobalConst,
            _ => return None,
        })
    }

    /// Whether a variable of this kind lives in a register (`varinreg`).
    pub fn in_reg(self) -> bool {
        self <= VarKind::ToClose
    }

    /// Whether this is a global declaration (`varglobal`).
    pub fn is_global(self) -> bool {
        self >= VarKind::Global
    }
}

/// An upvalue descriptor (`Upvaldesc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpvalDesc {
    /// The upvalue's name; `None` in a stripped binary chunk.
    pub name: Option<Rc<[u8]>>,
    /// Whether it is in a register of the enclosing function (`instack`);
    /// otherwise it is an upvalue of the enclosing function.
    pub instack: bool,
    /// The register or upvalue index in the enclosing function (`idx`).
    pub idx: u8,
    /// The kind of the variable it refers to (`kind`).
    pub kind: VarKind,
}

/// Debug information about a local variable (`LocVar`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocVar {
    /// The variable's name.
    pub name: Rc<[u8]>,
    /// The first instruction where the variable is active (`startpc`).
    pub startpc: u32,
    /// The first instruction where the variable is dead (`endpc`).
    pub endpc: u32,
}
