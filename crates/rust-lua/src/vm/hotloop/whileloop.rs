//! Recognizer and executor for `while` and `repeat ... until` loops (#124).
//!
//! Accepts single-entry loops closed by a backward `OP_JMP` (`BackedgeKind::Jump`,
//! covering both standalone `OP_JMP` backedges of `while` loops and conditional
//! backward `OP_JMP` backedges of `repeat ... until` loops).
//!
//! Supported body and condition opcodes:
//! - All straight-line arithmetic, load, move, bitwise, and shift opcodes from
//!   #127 (`MOVE`, `LOADI`, `LOADF`, `LOADK`, `ADD`, `SUB`, `MUL`, `DIV`, `IDIV`,
//!   `MOD`, `POW`, `UNM`, `ADDI`, `ADDK`, `SUBK`, `MULK`, `DIVK`, `IDIVK`,
//!   `MODK`, `POWK`, `BAND`, `BOR`, `BXOR`, `SHL`, `SHR`, `BNOT`, `BANDK`,
//!   `BORK`, `BXORK`, `SHLI`, `SHRI`, and their required `MMBIN*` companions).
//! - Boolean/nil ops (`LOADFALSE`, `LFALSESKIP`, `LOADTRUE`, `LOADNIL`, `NOT`).
//! - All comparison and test opcodes (`LT`, `LE`, `EQ`, `LTI`, `LEI`, `GTI`,
//!   `GEI`, `EQI`, `EQK`, `TEST`) paired with `OP_JMP`, plus forward internal
//!   branches (`if`/`elseif`/`else`, `goto continue`), forward exit jumps
//!   (`break`, `while` exit, `repeat` exit), and jump-threaded backedges to the
//!   same single loop header.
//!
//! Semantics match Lua 5.5.1 (`lvm.c`: `luaV_execute`, `luaV_lessthan`,
//! `luaV_lessequal`, `luaV_equalobj`, `LTnum`, `LEnum`, `LTintfloat`,
//! `LEintfloat`, `LTfloatint`, `LEfloatint`, `l_intfitsf`, `luaV_idiv`,
//! `luaV_mod`, `luaV_modf`, `luaV_shiftl`, `luaO_rawarith`), reusing the exact
//! helpers in [`crate::number`].
//!
//! # Execution tiers
//!
//! 1. **Counted integer affine closed form (`WhilePlanBody::IntCountedAffine`)**:
//!    straight-line pure-integer `while`/`repeat` loops with one constant-step
//!    induction variable tested against a loop-invariant integer bound and
//!    independent wrapping linear accumulations `acc += c_i * idx + c_0`.
//!    Advances up to [`BATCH_LIMIT`] iterations in O(1) wrapping 64-bit
//!    arithmetic whenever signed `i64` wrap-around cannot occur across the batch.
//! 2. **Counted integer modular linear recurrence (`WhilePlanBody::IntModRecurrence`)**:
//!    straight-line pure-integer `while`/`repeat` loops with one constant-step
//!    induction counter, one modular linear state `x = (x * mul + add) % M`
//!    (`M > 0`), and an optional accumulator `sum = sum +/- extract(x)`. Uses
//!    exact constant-divisor reduction (bitmask for `2^k`, Mersenne folding for
//!    `2^k - 1` with `20 <= k <= 31`, and exact 63-bit reciprocal multiply for
//!    all other `M >= 3`) in tight native registers.
//! 3. **General monomorphic basic-block CFG (`WhilePlanBody::General`)**:
//!    arbitrary forward-DAG + single-header-backedge loops over unboxed
//!    `[i64; 32]`, `[f64; 32]`, and `[bool; 32]` slot arrays, with exact
//!    dirty-register tracking, fast constant-divisor division/modulo, exact
//!    int/float/NaN comparisons, and per-iteration snapshot/rollback for fallible
//!    ops (`//0`, `%0`, `F2IExact`).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;

use crate::compile::opcodes::{
    OpCode, arg_a, arg_b, arg_bx, arg_c, arg_k, arg_sb, arg_sbx, arg_sc, arg_sj, get_opcode,
};
use crate::number::{
    F2I, Number, float_to_int, floor, fmod, idiv, imod, num_eq, num_le, num_lt, pow, shiftl, shiftr,
};
use crate::value::Value;

use super::{BATCH_LIMIT, BackedgeKind, ExecCtx, ExecOutcome, LoopKernel, RecognizeCtx};

/// Maximum bytecode length (`loop_end - loop_start`) considered for recognition.
const MAX_LOOP_CODE: usize = 128;

/// Maximum number of basic blocks in a recognized loop CFG.
const MAX_BLOCKS: usize = 32;

/// Maximum number of decoded body operations across all reachable blocks.
const MAX_RAW_OPS: usize = 64;

/// Maximum number of compiled typed IR operations across all blocks.
const MAX_TYPED_OPS: usize = 128;

/// Number of unboxed scratch slots per type (power of two for mask elision).
const MAX_SLOTS: usize = 32;
const SLOT_MASK: usize = MAX_SLOTS - 1;

/// Exact IEEE 754 `f64` bit pattern wrapper so descriptors derive `Eq` and
/// preserve `-0.0` and NaN payloads verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FloatBits(u64);

impl FloatBits {
    #[inline(always)]
    fn from_f64(v: f64) -> Self {
        Self(v.to_bits())
    }

    #[inline(always)]
    fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

/// Runtime primitive subtype tracked for each register in a compiled plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum RegTy {
    Int = 0,
    Float = 1,
    Bool = 2,
    Nil = 3,
}

impl RegTy {
    #[inline(always)]
    fn from_u64(v: u64) -> Self {
        match v & 3 {
            0 => Self::Int,
            1 => Self::Float,
            2 => Self::Bool,
            _ => Self::Nil,
        }
    }
}

/// Unboxed primitive constant (holds no GC handles or [`Value`]s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstVal {
    Int(i64),
    Float(FloatBits),
    Bool(bool),
    Nil,
}

impl ConstVal {
    fn from_value(v: Value) -> Option<Self> {
        match v {
            Value::Integer(n) => Some(Self::Int(n)),
            Value::Float(f) => Some(Self::Float(FloatBits::from_f64(f))),
            Value::Boolean(b) => Some(Self::Bool(b)),
            Value::Nil => Some(Self::Nil),
            _ => None,
        }
    }
}

/// Binary arithmetic or bitwise operator decoded from Lua 5.5 bytecode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum BinArithOp {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
}

impl BinArithOp {
    #[inline(always)]
    fn is_bitwise(self) -> bool {
        matches!(
            self,
            Self::BAnd | Self::BOr | Self::BXor | Self::Shl | Self::Shr
        )
    }

    #[inline(always)]
    fn is_always_float(self) -> bool {
        matches!(self, Self::Div | Self::Pow)
    }
}

/// One decoded, untyped straight-line operation inside a basic block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawOp {
    Move {
        dst: u8,
        src: u8,
    },
    LoadInt {
        dst: u8,
        val: i64,
    },
    LoadFloat {
        dst: u8,
        val: FloatBits,
    },
    LoadBool {
        dst: u8,
        val: bool,
    },
    LoadNil {
        dst: u8,
    },
    Not {
        dst: u8,
        src: u8,
    },
    BinRR {
        op: BinArithOp,
        dst: u8,
        lhs: u8,
        rhs: u8,
    },
    BinRI {
        op: BinArithOp,
        dst: u8,
        lhs: u8,
        rhs: i64,
    },
    BinRF {
        op: BinArithOp,
        dst: u8,
        lhs: u8,
        rhs: FloatBits,
    },
    /// `OP_SHLI`: `R[dst] = lhs << R[rhs]`.
    ShlIR {
        dst: u8,
        lhs: i64,
        rhs: u8,
    },
    Unm {
        dst: u8,
        src: u8,
    },
    BNot {
        dst: u8,
        src: u8,
    },
}

/// Untyped comparison/test condition decoded from a Lua 5.5 test opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawCond {
    Lt { lhs: u8, rhs: u8 },
    Le { lhs: u8, rhs: u8 },
    Eq { lhs: u8, rhs: u8 },
    LtI { lhs: u8, imm: i64 },
    LeI { lhs: u8, imm: i64 },
    GtI { lhs: u8, imm: i64 },
    GeI { lhs: u8, imm: i64 },
    EqI { lhs: u8, imm: i64 },
    EqK { lhs: u8, val: ConstVal },
    Test { reg: u8 },
}

/// CFG edge target (internal forward block, backedge to `loop_start`, or exact
/// exit bytecode PC outside the loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Block(u16),
    Backedge,
    Exit(u32),
}

/// Untyped terminator of a [`RawBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawTerm {
    Jump(Target),
    Cond {
        cond: RawCond,
        if_true: Target,
        if_false: Target,
    },
}

/// One decoded basic block of the loop CFG (in forward topological order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawBlock {
    ops_start: u16,
    ops_len: u16,
    term: RawTerm,
}

// ---------------------------------------------------------------------------
// Fast exact constant-divisor integer division and floored modulo
//
// Proof for `ConstDiv::Magic` (all non-power-of-two `d` in `3..=i64::MAX`,
// all `a: i64` with `a >= 0`):
//   Let `l = (d as u64).ilog2()` so `2^l < d < 2^(l + 1)` and `1 <= l <= 62`.
//   Let `magic = floor(2^(64 + l) / d) + 1`.
//   Since `d >= 2^l + 1`, `2^(64 + l) / d <= 2^64 - 3`, so `magic < 2^64` fits
//   in `u64`. Write `magic * d = 2^(64 + l) + r` with `1 <= r <= d - 1`.
//   For any `u = a as u64 <= 2^63 - 1`, write `u = q * d + rem` (`0 <= rem < d`).
//   Then `u * magic / 2^(64 + l) = q + (rem * 2^(64 + l) + u * r) / (d * 2^(64 + l))`.
//   Because `u * r <= (2^63 - 1) * (d - 1) < 2^63 * 2^(l + 1) = 2^(64 + l)`,
//   the fractional part is strictly in `[0, 1)`, so
//   `((u as u128 * magic as u128) >> (64 + l)) as i64 == q = a / d` and
//   `a - q * d == a % d` (identical to Lua's floored `idiv`/`imod` for `a >= 0`).
//   Negative `a < 0` falls back to `crate::number::idiv`/`imod`.
//
// Proof for `ConstDiv::Mersenne` (`d = 2^k - 1` with `20 <= k <= 31`):
//   Let `m = d as u64`, `limit = (m + 1) * m = 2^k * (2^k - 1) < 2^62 < 2^63`.
//   For any `a: i64` with `(a as u64) < limit`: `a >= 0`, `hi = (a as u64) >> k < m`,
//   `lo = (a as u64) & m <= m`, and `a = hi * (m + 1) + lo = hi * m + (hi + lo)`.
//   Since `0 <= hi + lo <= 2 * m - 1`, `s = hi + lo; if s >= m { s - m } else { s }`
//   is the unique remainder in `0..m` (bit-identical to `imod(a, d)`), and
//   `hi + u64::from(s >= m)` is bit-identical to `idiv(a, d)`.

/// Precomputed exact constant-divisor integer divider for non-zero `d: i64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstDiv {
    /// `d == 1`: `idiv(a, 1) = a`, `imod(a, 1) = 0`.
    One,
    /// `d == 2^shift` (`1 <= shift <= 62`): exact for ALL `a: i64`.
    Pow2 { shift: u8, mask: i64 },
    /// `d == 2^shift - 1` (`20 <= shift <= 31`): fast Mersenne folding for
    /// `0 <= a < (d + 1) * d`, exact fallback outside.
    Mersenne { shift: u8, m: u64, limit: u64 },
    /// Any other `d >= 3`: exact 63-bit unsigned reciprocal for `a >= 0`,
    /// exact `idiv`/`imod` fallback for `a < 0`.
    Magic { d: i64, magic: u64, shift: u8 },
    /// Negative divisor `d < 0`: delegates to `crate::number::idiv`/`imod`.
    Negative { d: i64 },
}

impl ConstDiv {
    /// Builds an exact divider for non-zero `d`. Returns `None` if `d == 0`.
    fn new(d: i64) -> Option<Self> {
        if d == 0 {
            return None;
        }
        if d < 0 {
            return Some(Self::Negative { d });
        }
        if d == 1 {
            return Some(Self::One);
        }
        let u = d as u64;
        if u.is_power_of_two() {
            let shift = u.trailing_zeros() as u8;
            return Some(Self::Pow2 { shift, mask: d - 1 });
        }
        if (u + 1).is_power_of_two() {
            let shift = (u + 1).trailing_zeros() as u8;
            if (20..=31).contains(&shift) {
                let limit = (u + 1) * u;
                return Some(Self::Mersenne { shift, m: u, limit });
            }
        }
        let l = u.ilog2() as u8;
        let shift = 64 + l;
        let magic = (((1u128 << shift) / u128::from(u)) + 1) as u64;
        Some(Self::Magic { d, magic, shift })
    }

    /// Exact Lua 5.5 floored integer remainder (`luaV_mod`), bit-identical for
    /// every `a: i64`.
    #[inline(always)]
    fn imod_exact(self, a: i64) -> i64 {
        match self {
            Self::One => 0,
            Self::Pow2 { mask, .. } => a & mask,
            Self::Mersenne { shift, m, limit } => {
                let u = a as u64;
                if u < limit {
                    let s = (u & m) + (u >> shift);
                    (if s >= m { s - m } else { s }) as i64
                } else {
                    imod(a, m as i64).unwrap_or(0)
                }
            }
            Self::Magic { d, magic, shift } => {
                if a >= 0 {
                    let q = ((u128::from(a as u64) * u128::from(magic)) >> shift) as i64;
                    a - q * d
                } else {
                    imod(a, d).unwrap_or(0)
                }
            }
            Self::Negative { d } => imod(a, d).unwrap_or(0),
        }
    }

    /// Exact Lua 5.5 floored integer division (`luaV_idiv`), bit-identical for
    /// every `a: i64`.
    #[inline(always)]
    fn idiv_exact(self, a: i64) -> i64 {
        match self {
            Self::One => a,
            Self::Pow2 { shift, .. } => a >> shift,
            Self::Mersenne { shift, m, limit } => {
                let u = a as u64;
                if u < limit {
                    let q = u >> shift;
                    let s = (u & m) + q;
                    (q + u64::from(s >= m)) as i64
                } else {
                    idiv(a, m as i64).unwrap_or(0)
                }
            }
            Self::Magic { d, magic, shift } => {
                if a >= 0 {
                    ((u128::from(a as u64) * u128::from(magic)) >> shift) as i64
                } else {
                    idiv(a, d).unwrap_or(0)
                }
            }
            Self::Negative { d } => idiv(a, d).unwrap_or(0),
        }
    }
}

// ---------------------------------------------------------------------------
// Compiled monomorphic register-IR operations & comparisons

/// Compact monomorphic register-IR opcode operating on `[i64; 32]`,
/// `[f64; 32]`, and `[bool; 32]` scratch arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum WOpKind {
    // Integer-producing ops
    MoveI,
    LoadI,
    AddII,
    SubII,
    MulII,
    IDivII,
    ModII,
    BAndII,
    BOrII,
    BXorII,
    ShlII,
    ShrII,
    AddIC,
    SubIC,
    MulIC,
    /// Constant non-zero integer division via `const_divs[rhs]`.
    IDivConst,
    /// Constant non-zero integer modulo via `const_divs[rhs]`.
    ModConst,
    /// Constant zero division/modulo (always triggers side exit).
    FailDivZero,
    BAndIC,
    BOrIC,
    BXorIC,
    ShlIC,
    ShrIC,
    ShlCI,
    UnmI,
    BNotI,
    F2IExact,
    // Float-producing ops
    MoveF,
    LoadF,
    I2F,
    AddFF,
    SubFF,
    MulFF,
    DivFF,
    IDivFF,
    ModFF,
    PowFF,
    AddFC,
    SubFC,
    MulFC,
    DivFC,
    IDivFC,
    ModFC,
    PowFC,
    UnmF,
    // Boolean-producing ops
    MoveB,
    LoadB,
    NotB,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WOp {
    kind: WOpKind,
    dst: u8,
    lhs: u8,
    rhs: u8,
    imm: u64,
}

impl WOp {
    #[inline(always)]
    const fn rr(kind: WOpKind, dst: u8, lhs: u8, rhs: u8) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs,
            imm: 0,
        }
    }

    #[inline(always)]
    const fn unary(kind: WOpKind, dst: u8, src: u8) -> Self {
        Self {
            kind,
            dst,
            lhs: src,
            rhs: 0,
            imm: 0,
        }
    }

    #[inline(always)]
    const fn ri(kind: WOpKind, dst: u8, lhs: u8, val: i64) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs: 0,
            imm: val as u64,
        }
    }

    #[inline(always)]
    const fn rf(kind: WOpKind, dst: u8, lhs: u8, val: FloatBits) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs: 0,
            imm: val.0,
        }
    }
}

/// Monomorphic comparison/test evaluated at a block terminator.
///
/// Mixed integer/float comparisons delegate to [`num_lt`], [`num_le`], and
/// [`num_eq`] (`LTnum`, `LEnum`, `luaV_equalobj`, `l_intfitsf`) including NaN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Const(bool),
    TestB(u8),
    NotB(u8),
    EqII(u8, u8),
    EqFF(u8, u8),
    EqIF(u8, u8),
    EqBB(u8, u8),
    EqIC(u8, i64),
    EqFC(u8, FloatBits),
    EqFIConst(u8, i64),
    LtII(u8, u8),
    LeII(u8, u8),
    LtFF(u8, u8),
    LeFF(u8, u8),
    LtIF(u8, u8),
    LeIF(u8, u8),
    LtFI(u8, u8),
    LeFI(u8, u8),
    LtIC(u8, i64),
    LeIC(u8, i64),
    GtIC(u8, i64),
    GeIC(u8, i64),
    LtFC(u8, FloatBits),
    LeFC(u8, FloatBits),
    GtFC(u8, FloatBits),
    GeFC(u8, FloatBits),
}

impl CmpOp {
    #[inline(always)]
    fn eval(
        self,
        i_slots: &[i64; MAX_SLOTS],
        f_slots: &[f64; MAX_SLOTS],
        b_slots: &[bool; MAX_SLOTS],
    ) -> bool {
        match self {
            Self::Const(b) => b,
            Self::TestB(s) => b_slots[usize::from(s) & SLOT_MASK],
            Self::NotB(s) => !b_slots[usize::from(s) & SLOT_MASK],
            Self::EqII(a, b) => {
                i_slots[usize::from(a) & SLOT_MASK] == i_slots[usize::from(b) & SLOT_MASK]
            }
            Self::EqFF(a, b) => {
                f_slots[usize::from(a) & SLOT_MASK] == f_slots[usize::from(b) & SLOT_MASK]
            }
            Self::EqIF(a, b) => num_eq(
                Number::Int(i_slots[usize::from(a) & SLOT_MASK]),
                Number::Float(f_slots[usize::from(b) & SLOT_MASK]),
            ),
            Self::EqBB(a, b) => {
                b_slots[usize::from(a) & SLOT_MASK] == b_slots[usize::from(b) & SLOT_MASK]
            }
            Self::EqIC(a, c) => i_slots[usize::from(a) & SLOT_MASK] == c,
            Self::EqFC(a, c) => f_slots[usize::from(a) & SLOT_MASK] == c.get(),
            Self::EqFIConst(a, c) => num_eq(
                Number::Float(f_slots[usize::from(a) & SLOT_MASK]),
                Number::Int(c),
            ),
            Self::LtII(a, b) => {
                i_slots[usize::from(a) & SLOT_MASK] < i_slots[usize::from(b) & SLOT_MASK]
            }
            Self::LeII(a, b) => {
                i_slots[usize::from(a) & SLOT_MASK] <= i_slots[usize::from(b) & SLOT_MASK]
            }
            Self::LtFF(a, b) => {
                f_slots[usize::from(a) & SLOT_MASK] < f_slots[usize::from(b) & SLOT_MASK]
            }
            Self::LeFF(a, b) => {
                f_slots[usize::from(a) & SLOT_MASK] <= f_slots[usize::from(b) & SLOT_MASK]
            }
            Self::LtIF(a, b) => num_lt(
                Number::Int(i_slots[usize::from(a) & SLOT_MASK]),
                Number::Float(f_slots[usize::from(b) & SLOT_MASK]),
            ),
            Self::LeIF(a, b) => num_le(
                Number::Int(i_slots[usize::from(a) & SLOT_MASK]),
                Number::Float(f_slots[usize::from(b) & SLOT_MASK]),
            ),
            Self::LtFI(a, b) => num_lt(
                Number::Float(f_slots[usize::from(a) & SLOT_MASK]),
                Number::Int(i_slots[usize::from(b) & SLOT_MASK]),
            ),
            Self::LeFI(a, b) => num_le(
                Number::Float(f_slots[usize::from(a) & SLOT_MASK]),
                Number::Int(i_slots[usize::from(b) & SLOT_MASK]),
            ),
            Self::LtIC(a, c) => i_slots[usize::from(a) & SLOT_MASK] < c,
            Self::LeIC(a, c) => i_slots[usize::from(a) & SLOT_MASK] <= c,
            Self::GtIC(a, c) => i_slots[usize::from(a) & SLOT_MASK] > c,
            Self::GeIC(a, c) => i_slots[usize::from(a) & SLOT_MASK] >= c,
            Self::LtFC(a, c) => f_slots[usize::from(a) & SLOT_MASK] < c.get(),
            Self::LeFC(a, c) => f_slots[usize::from(a) & SLOT_MASK] <= c.get(),
            Self::GtFC(a, c) => f_slots[usize::from(a) & SLOT_MASK] > c.get(),
            Self::GeFC(a, c) => f_slots[usize::from(a) & SLOT_MASK] >= c.get(),
        }
    }
}

/// Terminator of a [`CompiledBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockTerm {
    Jump(Target),
    Cond {
        cmp: CmpOp,
        if_true: Target,
        if_false: Target,
    },
}

/// One compiled monomorphic basic block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompiledBlock {
    ops_start: u16,
    ops_len: u16,
    /// Bitmask over `writebacks` indices written by this block.
    write_mask: u32,
    term: BlockTerm,
}

/// Entry binding from a Lua register into an unboxed scratch slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LiveInSlot {
    reg: u8,
    ty: RegTy,
    slot: u8,
}

/// Exit writeback from an unboxed scratch slot back into a Lua register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Writeback {
    reg: u8,
    ty: RegTy,
    slot: u8,
}

// ---------------------------------------------------------------------------
// Specialized Tier 1 & Tier 2 descriptors

/// Canonical continue condition `idx <op> lim` for counted integer loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntOrd {
    Lt,
    Le,
    Gt,
    Ge,
}

impl IntOrd {
    #[inline(always)]
    fn eval(self, idx: i64, lim: i64) -> bool {
        match self {
            Self::Lt => idx < lim,
            Self::Le => idx <= lim,
            Self::Gt => idx > lim,
            Self::Ge => idx >= lim,
        }
    }

    #[inline(always)]
    fn swap(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
        }
    }

    #[inline(always)]
    fn invert(self) -> Self {
        match self {
            Self::Lt => Self::Ge,
            Self::Le => Self::Gt,
            Self::Gt => Self::Le,
            Self::Ge => Self::Lt,
        }
    }
}

/// Source of the loop-invariant integer limit in a counted `while`/`repeat` loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntLimSrc {
    Const(i64),
    ISlot(u8),
}

impl IntLimSrc {
    #[inline(always)]
    fn eval(self, i_slots: &[i64; MAX_SLOTS]) -> i64 {
        match self {
            Self::Const(v) => v,
            Self::ISlot(s) => i_slots[usize::from(s) & SLOT_MASK],
        }
    }
}

/// Counted loop control descriptor shared by Tier 1 and Tier 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntCountCtrl {
    idx_slot: u8,
    idx_wb_bit: u32,
    step: i64,
    ord: IntOrd,
    lim: IntLimSrc,
    is_post_test: bool,
    exit_pc: u32,
    /// For pre-tested loops whose header block runs invariant setup ops (e.g.
    /// `LOADK` of the limit) before the exit test.
    has_header_ops: bool,
}

/// One wrapping linear accumulator `i_slots[slot] += c_i * idx + c_0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntAffineAcc {
    slot: u8,
    wb_bit: u32,
    c_i: i64,
    c_0: i64,
}

/// Tier 1: O(1) wrapping integer affine reduction for counted `while`/`repeat`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IntCountedAffinePlan {
    ctrl: IntCountCtrl,
    accs: Box<[IntAffineAcc]>,
    has_extra_writes: bool,
}

/// Extraction applied to the modular state before accumulating into `sum`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateExtract {
    Identity,
    Mod(ConstDiv),
    BitAnd(i64),
    Shr(i64),
}

impl StateExtract {
    #[inline(always)]
    fn apply(self, x: i64) -> i64 {
        match self {
            Self::Identity => x,
            Self::Mod(cd) => cd.imod_exact(x),
            Self::BitAnd(mask) => x & mask,
            Self::Shr(sh) => shiftr(x, sh),
        }
    }
}

/// Tier 2: Counted modular linear recurrence `x = (x * mul + add) % mod_m`
/// with optional `sum = sum +/- extract(x)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntModRecurrencePlan {
    ctrl: IntCountCtrl,
    state_slot: u8,
    state_wb_bit: u32,
    mul: i64,
    add: i64,
    mod_m: ConstDiv,
    /// Optional accumulator `(acc_slot, acc_wb_bit, extract, sub_acc, use_updated_state)`.
    acc: Option<(u8, u32, StateExtract, bool, bool)>,
    has_extra_writes: bool,
}

/// General CFG execution payload (also retained as fallback for Tier 1 / Tier 2).
#[derive(Debug, Clone, PartialEq, Eq)]
struct GeneralCfg {
    blocks: Box<[CompiledBlock]>,
    ops: Box<[WOp]>,
    const_divs: Box<[ConstDiv]>,
    can_fail: bool,
}

impl GeneralCfg {
    fn heap_bytes(&self) -> usize {
        self.blocks.len() * size_of::<CompiledBlock>()
            + self.ops.len() * size_of::<WOp>()
            + self.const_divs.len() * size_of::<ConstDiv>()
    }
}

/// Specialized or general execution body for a [`CompiledWhilePlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum WhilePlanBody {
    IntCountedAffine {
        plan: IntCountedAffinePlan,
        fallback: GeneralCfg,
    },
    IntModRecurrence {
        plan: IntModRecurrencePlan,
        fallback: GeneralCfg,
    },
    General(GeneralCfg),
}

impl WhilePlanBody {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::IntCountedAffine { plan, fallback } => {
                plan.accs.len() * size_of::<IntAffineAcc>() + fallback.heap_bytes()
            }
            Self::IntModRecurrence { fallback, .. } | Self::General(fallback) => {
                fallback.heap_bytes()
            }
        }
    }
}

/// A flow-sensitively typed execution plan for one `live_in_sig` type signature.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompiledWhilePlan {
    /// 2 bits per live-in register (`RegTy as u64`).
    live_in_sig: u64,
    live_in_slots: Box<[LiveInSlot]>,
    writebacks: Box<[Writeback]>,
    n_i_slots: u8,
    n_f_slots: u8,
    n_b_slots: u8,
    body: WhilePlanBody,
}

impl CompiledWhilePlan {
    fn heap_bytes(&self) -> usize {
        self.live_in_slots.len() * size_of::<LiveInSlot>()
            + self.writebacks.len() * size_of::<Writeback>()
            + self.body.heap_bytes()
    }
}

/// Cached kernel for a recognized `while` or `repeat ... until` loop (#124).
///
/// Holds no GC handles or [`Value`]s; all constants are unboxed at recognition
/// time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WhileKernel {
    raw_blocks: Box<[RawBlock]>,
    raw_ops: Box<[RawOp]>,
    live_ins: Box<[u8]>,
    written_regs: Box<[u8]>,
    primary: Option<CompiledWhilePlan>,
    secondary: Option<CompiledWhilePlan>,
}

impl WhileKernel {
    /// Bytes owned on the Rust heap outside `WhileKernel` itself, for
    /// `ProtoData::heap_bytes` accounting.
    pub(super) fn heap_bytes(&self) -> usize {
        self.raw_blocks.len() * size_of::<RawBlock>()
            + self.raw_ops.len() * size_of::<RawOp>()
            + self.live_ins.len() * size_of::<u8>()
            + self.written_regs.len() * size_of::<u8>()
            + self
                .primary
                .as_ref()
                .map_or(0, CompiledWhilePlan::heap_bytes)
            + self
                .secondary
                .as_ref()
                .map_or(0, CompiledWhilePlan::heap_bytes)
    }
}

// ---------------------------------------------------------------------------
// Recognition (runs once per hot backward JMP at HOT_THRESHOLD)

/// Recognizes single-entry `while` and `repeat ... until` loops closed by a
/// backward `OP_JMP` (`BackedgeKind::Jump`).
pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    if ctx.kind != BackedgeKind::Jump {
        return None;
    }
    let loop_start = ctx.loop_start;
    let backedge_pc = ctx.backedge_pc;
    if backedge_pc == 0 || loop_start >= backedge_pc || backedge_pc > ctx.code.len() {
        return None;
    }

    // Check if Lua jump-threaded multiple branches of the same loop (e.g.
    // `if ... then ... elseif ... then ... end` at the end of a `while` loop,
    // as in `bench/loops.lua`, or `goto continue`) into backward `OP_JMP`s
    // targeting `loop_start`. Try extending `loop_end` to the furthest backward
    // `OP_JMP` targeting `loop_start` within `MAX_LOOP_CODE`; if extending hits
    // an unsupported op (such as an outer `repeat` loop containing a call), fall
    // back cleanly to `ctx.backedge_pc`.
    let scan_limit = (loop_start + MAX_LOOP_CODE).min(ctx.code.len());
    let mut extended_end = backedge_pc;
    for (idx, &ins) in ctx
        .code
        .iter()
        .enumerate()
        .take(scan_limit)
        .skip(backedge_pc)
    {
        if get_opcode(ins) == OpCode::Jmp {
            let sj = arg_sj(ins);
            if sj < 0 && (idx + 1).checked_add_signed(sj as isize) == Some(loop_start) {
                extended_end = idx + 1;
            }
        }
    }

    let decoded = if extended_end > backedge_pc {
        try_decode_region(ctx.code, ctx.constants, loop_start, extended_end)
            .or_else(|| try_decode_region(ctx.code, ctx.constants, loop_start, backedge_pc))
    } else {
        try_decode_region(ctx.code, ctx.constants, loop_start, backedge_pc)
    }?;

    let (raw_blocks, raw_ops) = decoded;
    let (live_ins, written_regs) = analyze_cfg_regs(&raw_blocks, &raw_ops);
    if live_ins.len() > MAX_SLOTS || written_regs.len() > MAX_SLOTS {
        return None;
    }

    let primary_sig = infer_preferred_sig(&raw_blocks, &raw_ops, &live_ins, false);
    let primary = compile_while_plan(&raw_blocks, &raw_ops, &live_ins, &written_regs, primary_sig);

    let alt_sig = infer_preferred_sig(&raw_blocks, &raw_ops, &live_ins, true);
    let secondary = if alt_sig != primary_sig {
        compile_while_plan(&raw_blocks, &raw_ops, &live_ins, &written_regs, alt_sig)
    } else {
        None
    };

    if primary.is_none() && secondary.is_none() && live_ins.is_empty() {
        return None;
    }

    Some(LoopKernel::While(Box::new(WhileKernel {
        raw_blocks: raw_blocks.into_boxed_slice(),
        raw_ops: raw_ops.into_boxed_slice(),
        live_ins: live_ins.into_boxed_slice(),
        written_regs: written_regs.into_boxed_slice(),
        primary,
        secondary,
    })))
}

/// Verifies that no instruction outside `[loop_start, loop_end)` in `code` can
/// enter the interior `(loop_start + 1)..loop_end`.
fn is_single_entry(code: &[u32], loop_start: usize, loop_end: usize) -> bool {
    let interior = (loop_start + 1)..loop_end;
    for (idx, &ins) in code.iter().enumerate() {
        if idx >= loop_start && idx < loop_end {
            continue;
        }
        let op = get_opcode(ins);
        let pc = idx + 1;
        match op {
            OpCode::Jmp => {
                if let Some(t) = pc.checked_add_signed(arg_sj(ins) as isize) {
                    if interior.contains(&t) {
                        return false;
                    }
                }
            }
            OpCode::ForPrep => {
                if let Some(t) = pc.checked_add(arg_bx(ins) as usize + 1) {
                    if interior.contains(&t) {
                        return false;
                    }
                }
            }
            OpCode::TForPrep => {
                if let Some(t) = pc.checked_add(arg_bx(ins) as usize) {
                    if interior.contains(&t) {
                        return false;
                    }
                }
            }
            OpCode::ForLoop | OpCode::TForLoop => {
                if let Some(t) = pc.checked_sub(arg_bx(ins) as usize) {
                    if interior.contains(&t) {
                        return false;
                    }
                }
            }
            OpCode::Eq
            | OpCode::Lt
            | OpCode::Le
            | OpCode::EqK
            | OpCode::EqI
            | OpCode::LtI
            | OpCode::LeI
            | OpCode::GtI
            | OpCode::GeI
            | OpCode::Test
            | OpCode::TestSet
            | OpCode::LFalseSkip
            | OpCode::LoadKX
            | OpCode::NewTable
            | OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Mod
            | OpCode::Pow
            | OpCode::Div
            | OpCode::IDiv
            | OpCode::BAnd
            | OpCode::BOr
            | OpCode::BXor
            | OpCode::Shl
            | OpCode::Shr
            | OpCode::AddI
            | OpCode::AddK
            | OpCode::SubK
            | OpCode::MulK
            | OpCode::ModK
            | OpCode::PowK
            | OpCode::DivK
            | OpCode::IDivK
            | OpCode::BAndK
            | OpCode::BOrK
            | OpCode::BXorK
            | OpCode::ShlI
            | OpCode::ShrI => {
                // Skipping the paired instruction at `idx + 1` lands at `idx + 2`.
                if interior.contains(&(idx + 2)) {
                    return false;
                }
            }
            OpCode::SetList if arg_k(ins) != 0 && interior.contains(&(idx + 2)) => {
                return false;
            }
            _ => {}
        }
    }
    true
}

/// Validates and decodes `[loop_start, loop_end)` into a forward-DAG basic-block
/// CFG with backedges targeting `loop_start` and at least one exit `>= loop_end`.
fn try_decode_region(
    code: &[u32],
    constants: &[Value],
    loop_start: usize,
    loop_end: usize,
) -> Option<(Vec<RawBlock>, Vec<RawOp>)> {
    let len = loop_end.checked_sub(loop_start)?;
    if !(2..=MAX_LOOP_CODE).contains(&len) || loop_end > code.len() {
        return None;
    }
    // The closing instruction must be a backward JMP targeting `loop_start`.
    let last_ins = code[loop_end - 1];
    if get_opcode(last_ins) != OpCode::Jmp {
        return None;
    }
    let last_sj = arg_sj(last_ins);
    if last_sj >= 0 || loop_end.checked_add_signed(last_sj as isize) != Some(loop_start) {
        return None;
    }
    if !is_single_entry(code, loop_start, loop_end) {
        return None;
    }

    // Pass 1: discover reachable instructions, companion slots (`MMBIN*` /
    // paired `JMP`), and basic-block leader PCs in one linear forward pass.
    // Every internal branch must go strictly forward (`target > pc`) or back to
    // `loop_start`, so a linear pass visits every reachable PC in topological order.
    let mut reachable = [false; MAX_LOOP_CODE];
    let mut is_leader = [false; MAX_LOOP_CODE];
    let mut is_companion = [false; MAX_LOOP_CODE];
    reachable[0] = true;
    is_leader[0] = true;

    let mut has_backedge = false;
    let mut has_exit = false;

    let mut classify_target = |pc_after: usize, target: usize| -> Option<Target> {
        if target == loop_start {
            has_backedge = true;
            Some(Target::Backedge)
        } else if target >= loop_end && target <= code.len() {
            has_exit = true;
            Some(Target::Exit(u32::try_from(target).ok()?))
        } else if target >= pc_after && target < loop_end {
            Some(Target::Block((target - loop_start) as u16))
        } else {
            // Backward jump to `target != loop_start` (nested loop or outer backedge)
            // or self-loop (`target < pc_after`): reject.
            None
        }
    };

    let mut rel = 0usize;
    while rel < len {
        if !reachable[rel] {
            rel += 1;
            continue;
        }
        if is_companion[rel] {
            return None;
        }
        let abs_pc = loop_start + rel;
        let ins = code[abs_pc];
        let op = get_opcode(ins);

        match op {
            OpCode::Move
            | OpCode::LoadI
            | OpCode::LoadF
            | OpCode::LoadFalse
            | OpCode::LoadTrue
            | OpCode::Unm
            | OpCode::BNot
            | OpCode::Not => {
                if rel + 1 >= len {
                    return None;
                }
                reachable[rel + 1] = true;
                rel += 1;
            }
            OpCode::LoadNil => {
                let a = arg_a(ins) as usize;
                let b = arg_b(ins) as usize;
                if a + b >= 256 || rel + 1 >= len {
                    return None;
                }
                reachable[rel + 1] = true;
                rel += 1;
            }
            OpCode::LoadK => {
                let bx = arg_bx(ins) as usize;
                ConstVal::from_value(*constants.get(bx)?)?;
                if rel + 1 >= len {
                    return None;
                }
                reachable[rel + 1] = true;
                rel += 1;
            }
            OpCode::LFalseSkip => {
                let target_pc = abs_pc + 2;
                let t = classify_target(abs_pc + 1, target_pc)?;
                if let Target::Block(r) = t {
                    reachable[usize::from(r)] = true;
                    is_leader[usize::from(r)] = true;
                }
                rel += 1;
            }
            OpCode::AddI | OpCode::ShlI | OpCode::ShrI => {
                if rel + 2 >= len || get_opcode(code[abs_pc + 1]) != OpCode::MmBinI {
                    return None;
                }
                if reachable[rel + 1] {
                    return None;
                }
                is_companion[rel + 1] = true;
                reachable[rel + 2] = true;
                rel += 2;
            }
            OpCode::AddK
            | OpCode::SubK
            | OpCode::MulK
            | OpCode::ModK
            | OpCode::PowK
            | OpCode::DivK
            | OpCode::IDivK
            | OpCode::BAndK
            | OpCode::BOrK
            | OpCode::BXorK => {
                if rel + 2 >= len || get_opcode(code[abs_pc + 1]) != OpCode::MmBinK {
                    return None;
                }
                let k = *constants.get(arg_c(ins) as usize)?;
                if !matches!(k, Value::Integer(_) | Value::Float(_)) {
                    return None;
                }
                if reachable[rel + 1] {
                    return None;
                }
                is_companion[rel + 1] = true;
                reachable[rel + 2] = true;
                rel += 2;
            }
            OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Mod
            | OpCode::Pow
            | OpCode::Div
            | OpCode::IDiv
            | OpCode::BAnd
            | OpCode::BOr
            | OpCode::BXor
            | OpCode::Shl
            | OpCode::Shr => {
                if rel + 2 >= len || get_opcode(code[abs_pc + 1]) != OpCode::MmBin {
                    return None;
                }
                if reachable[rel + 1] {
                    return None;
                }
                is_companion[rel + 1] = true;
                reachable[rel + 2] = true;
                rel += 2;
            }
            OpCode::Jmp => {
                let target_pc = (abs_pc + 1).checked_add_signed(arg_sj(ins) as isize)?;
                let t = classify_target(abs_pc + 1, target_pc)?;
                if let Target::Block(r) = t {
                    reachable[usize::from(r)] = true;
                    is_leader[usize::from(r)] = true;
                }
                rel += 1;
            }
            OpCode::Lt
            | OpCode::Le
            | OpCode::Eq
            | OpCode::LtI
            | OpCode::LeI
            | OpCode::GtI
            | OpCode::GeI
            | OpCode::EqI
            | OpCode::EqK
            | OpCode::Test => {
                if op == OpCode::EqK {
                    ConstVal::from_value(*constants.get(arg_b(ins) as usize)?)?;
                }
                if rel + 1 >= len || get_opcode(code[abs_pc + 1]) != OpCode::Jmp {
                    return None;
                }
                if reachable[rel + 1] {
                    return None;
                }
                is_companion[rel + 1] = true;
                let jmp_ins = code[abs_pc + 1];
                let skip_pc = abs_pc + 2;
                let jump_pc = (abs_pc + 2).checked_add_signed(arg_sj(jmp_ins) as isize)?;
                let t_skip = classify_target(abs_pc + 2, skip_pc)?;
                let t_jump = classify_target(abs_pc + 2, jump_pc)?;
                if let Target::Block(r) = t_skip {
                    reachable[usize::from(r)] = true;
                    is_leader[usize::from(r)] = true;
                }
                if let Target::Block(r) = t_jump {
                    reachable[usize::from(r)] = true;
                    is_leader[usize::from(r)] = true;
                }
                rel += 2;
            }
            _ => return None,
        }
    }

    if !has_backedge || !has_exit {
        return None;
    }

    // Assign compact block IDs to every reachable leader PC in ascending order.
    let mut rel_to_block = [u16::MAX; MAX_LOOP_CODE];
    let mut block_leaders = [0usize; MAX_BLOCKS];
    let mut n_blocks = 0usize;
    for r in 0..len {
        if reachable[r] && is_leader[r] {
            if is_companion[r] || n_blocks >= MAX_BLOCKS {
                return None;
            }
            rel_to_block[r] = n_blocks as u16;
            block_leaders[n_blocks] = r;
            n_blocks += 1;
        }
    }
    if n_blocks == 0 {
        return None;
    }

    let resolve_target = |pc_after: usize, target: usize| -> Option<Target> {
        if target == loop_start {
            Some(Target::Backedge)
        } else if target >= loop_end && target <= code.len() {
            Some(Target::Exit(u32::try_from(target).ok()?))
        } else if target >= pc_after && target < loop_end {
            let b = rel_to_block[target - loop_start];
            if b == u16::MAX {
                return None;
            }
            Some(Target::Block(b))
        } else {
            None
        }
    };

    // Pass 2: emit basic blocks and their decoded `RawOp`s.
    let mut raw_blocks = Vec::with_capacity(n_blocks);
    let mut raw_ops = Vec::with_capacity(len);

    for &start_rel in &block_leaders[..n_blocks] {
        let ops_start = raw_ops.len();
        let mut r = start_rel;
        let term = loop {
            if r > start_rel && is_leader[r] {
                let next_b = rel_to_block[r];
                debug_assert_ne!(next_b, u16::MAX);
                break RawTerm::Jump(Target::Block(next_b));
            }
            let abs_pc = loop_start + r;
            let ins = code[abs_pc];
            let op = get_opcode(ins);
            let a = arg_a(ins) as u8;

            match op {
                OpCode::Move => {
                    raw_ops.push(RawOp::Move {
                        dst: a,
                        src: arg_b(ins) as u8,
                    });
                    r += 1;
                }
                OpCode::LoadI => {
                    raw_ops.push(RawOp::LoadInt {
                        dst: a,
                        val: i64::from(arg_sbx(ins)),
                    });
                    r += 1;
                }
                OpCode::LoadF => {
                    raw_ops.push(RawOp::LoadFloat {
                        dst: a,
                        val: FloatBits::from_f64(f64::from(arg_sbx(ins))),
                    });
                    r += 1;
                }
                OpCode::LoadK => {
                    let cv = ConstVal::from_value(constants[arg_bx(ins) as usize])?;
                    let rop = match cv {
                        ConstVal::Int(val) => RawOp::LoadInt { dst: a, val },
                        ConstVal::Float(val) => RawOp::LoadFloat { dst: a, val },
                        ConstVal::Bool(val) => RawOp::LoadBool { dst: a, val },
                        ConstVal::Nil => RawOp::LoadNil { dst: a },
                    };
                    raw_ops.push(rop);
                    r += 1;
                }
                OpCode::LoadFalse => {
                    raw_ops.push(RawOp::LoadBool { dst: a, val: false });
                    r += 1;
                }
                OpCode::LoadTrue => {
                    raw_ops.push(RawOp::LoadBool { dst: a, val: true });
                    r += 1;
                }
                OpCode::LoadNil => {
                    let b = arg_b(ins) as u8;
                    for k in 0..=b {
                        raw_ops.push(RawOp::LoadNil { dst: a + k });
                    }
                    r += 1;
                }
                OpCode::Not => {
                    raw_ops.push(RawOp::Not {
                        dst: a,
                        src: arg_b(ins) as u8,
                    });
                    r += 1;
                }
                OpCode::LFalseSkip => {
                    raw_ops.push(RawOp::LoadBool { dst: a, val: false });
                    let t = resolve_target(abs_pc + 1, abs_pc + 2)?;
                    break RawTerm::Jump(t);
                }
                OpCode::Unm => {
                    raw_ops.push(RawOp::Unm {
                        dst: a,
                        src: arg_b(ins) as u8,
                    });
                    r += 1;
                }
                OpCode::BNot => {
                    raw_ops.push(RawOp::BNot {
                        dst: a,
                        src: arg_b(ins) as u8,
                    });
                    r += 1;
                }
                OpCode::AddI => {
                    raw_ops.push(RawOp::BinRI {
                        op: BinArithOp::Add,
                        dst: a,
                        lhs: arg_b(ins) as u8,
                        rhs: i64::from(arg_sc(ins)),
                    });
                    r += 2;
                }
                OpCode::ShlI => {
                    raw_ops.push(RawOp::ShlIR {
                        dst: a,
                        lhs: i64::from(arg_sc(ins)),
                        rhs: arg_b(ins) as u8,
                    });
                    r += 2;
                }
                OpCode::ShrI => {
                    raw_ops.push(RawOp::BinRI {
                        op: BinArithOp::Shr,
                        dst: a,
                        lhs: arg_b(ins) as u8,
                        rhs: i64::from(arg_sc(ins)),
                    });
                    r += 2;
                }
                OpCode::AddK
                | OpCode::SubK
                | OpCode::MulK
                | OpCode::ModK
                | OpCode::PowK
                | OpCode::DivK
                | OpCode::IDivK
                | OpCode::BAndK
                | OpCode::BOrK
                | OpCode::BXorK => {
                    let b = arg_b(ins) as u8;
                    let bop = match op {
                        OpCode::AddK => BinArithOp::Add,
                        OpCode::SubK => BinArithOp::Sub,
                        OpCode::MulK => BinArithOp::Mul,
                        OpCode::ModK => BinArithOp::Mod,
                        OpCode::PowK => BinArithOp::Pow,
                        OpCode::DivK => BinArithOp::Div,
                        OpCode::IDivK => BinArithOp::IDiv,
                        OpCode::BAndK => BinArithOp::BAnd,
                        OpCode::BOrK => BinArithOp::BOr,
                        OpCode::BXorK => BinArithOp::BXor,
                        _ => unreachable!(),
                    };
                    let rop = match constants[arg_c(ins) as usize] {
                        Value::Integer(n) => RawOp::BinRI {
                            op: bop,
                            dst: a,
                            lhs: b,
                            rhs: n,
                        },
                        Value::Float(f) => RawOp::BinRF {
                            op: bop,
                            dst: a,
                            lhs: b,
                            rhs: FloatBits::from_f64(f),
                        },
                        _ => return None,
                    };
                    raw_ops.push(rop);
                    r += 2;
                }
                OpCode::Add
                | OpCode::Sub
                | OpCode::Mul
                | OpCode::Mod
                | OpCode::Pow
                | OpCode::Div
                | OpCode::IDiv
                | OpCode::BAnd
                | OpCode::BOr
                | OpCode::BXor
                | OpCode::Shl
                | OpCode::Shr => {
                    let bop = match op {
                        OpCode::Add => BinArithOp::Add,
                        OpCode::Sub => BinArithOp::Sub,
                        OpCode::Mul => BinArithOp::Mul,
                        OpCode::Mod => BinArithOp::Mod,
                        OpCode::Pow => BinArithOp::Pow,
                        OpCode::Div => BinArithOp::Div,
                        OpCode::IDiv => BinArithOp::IDiv,
                        OpCode::BAnd => BinArithOp::BAnd,
                        OpCode::BOr => BinArithOp::BOr,
                        OpCode::BXor => BinArithOp::BXor,
                        OpCode::Shl => BinArithOp::Shl,
                        OpCode::Shr => BinArithOp::Shr,
                        _ => unreachable!(),
                    };
                    raw_ops.push(RawOp::BinRR {
                        op: bop,
                        dst: a,
                        lhs: arg_b(ins) as u8,
                        rhs: arg_c(ins) as u8,
                    });
                    r += 2;
                }
                OpCode::Jmp => {
                    let target_pc = (abs_pc + 1).checked_add_signed(arg_sj(ins) as isize)?;
                    let t = resolve_target(abs_pc + 1, target_pc)?;
                    break RawTerm::Jump(t);
                }
                OpCode::Lt
                | OpCode::Le
                | OpCode::Eq
                | OpCode::LtI
                | OpCode::LeI
                | OpCode::GtI
                | OpCode::GeI
                | OpCode::EqI
                | OpCode::EqK
                | OpCode::Test => {
                    let cond = match op {
                        OpCode::Lt => RawCond::Lt {
                            lhs: a,
                            rhs: arg_b(ins) as u8,
                        },
                        OpCode::Le => RawCond::Le {
                            lhs: a,
                            rhs: arg_b(ins) as u8,
                        },
                        OpCode::Eq => RawCond::Eq {
                            lhs: a,
                            rhs: arg_b(ins) as u8,
                        },
                        OpCode::LtI => RawCond::LtI {
                            lhs: a,
                            imm: i64::from(arg_sb(ins)),
                        },
                        OpCode::LeI => RawCond::LeI {
                            lhs: a,
                            imm: i64::from(arg_sb(ins)),
                        },
                        OpCode::GtI => RawCond::GtI {
                            lhs: a,
                            imm: i64::from(arg_sb(ins)),
                        },
                        OpCode::GeI => RawCond::GeI {
                            lhs: a,
                            imm: i64::from(arg_sb(ins)),
                        },
                        OpCode::EqI => RawCond::EqI {
                            lhs: a,
                            imm: i64::from(arg_sb(ins)),
                        },
                        OpCode::EqK => RawCond::EqK {
                            lhs: a,
                            val: ConstVal::from_value(constants[arg_b(ins) as usize])?,
                        },
                        OpCode::Test => RawCond::Test { reg: a },
                        _ => unreachable!(),
                    };
                    let jmp_ins = code[abs_pc + 1];
                    let skip_t = resolve_target(abs_pc + 2, abs_pc + 2)?;
                    let jump_pc = (abs_pc + 2).checked_add_signed(arg_sj(jmp_ins) as isize)?;
                    let jump_t = resolve_target(abs_pc + 2, jump_pc)?;
                    // Lua 5.5 semantics (`cond_dispatch` / `do_cond_jump`):
                    //   if cond != (k != 0) { skip JMP } else { take JMP }
                    let (if_true, if_false) = if arg_k(ins) != 0 {
                        (jump_t, skip_t)
                    } else {
                        (skip_t, jump_t)
                    };
                    break RawTerm::Cond {
                        cond,
                        if_true,
                        if_false,
                    };
                }
                _ => return None,
            }
            if raw_ops.len() > MAX_RAW_OPS {
                return None;
            }
        };
        let ops_len = raw_ops.len() - ops_start;
        raw_blocks.push(RawBlock {
            ops_start: ops_start as u16,
            ops_len: ops_len as u16,
            term,
        });
    }

    Some((raw_blocks, raw_ops))
}

#[inline(always)]
fn bit_set(bits: &mut [u64; 4], r: u8) {
    bits[usize::from(r >> 6)] |= 1u64 << (r & 63);
}

#[inline(always)]
fn bit_has(bits: &[u64; 4], r: u8) -> bool {
    (bits[usize::from(r >> 6)] & (1u64 << (r & 63))) != 0
}

#[inline(always)]
fn bit_and(dst: &mut [u64; 4], src: &[u64; 4]) {
    for i in 0..4 {
        dst[i] &= src[i];
    }
}

/// Computes sorted `live_ins` (registers read on some path before being defined)
/// and sorted `written_regs` (registers written by at least one block) via
/// forward must-def dataflow on the topological DAG.
fn analyze_cfg_regs(blocks: &[RawBlock], ops: &[RawOp]) -> (Vec<u8>, Vec<u8>) {
    let n = blocks.len();
    let mut must_def = [[0u64; 4]; MAX_BLOCKS];
    let mut reached = [false; MAX_BLOCKS];
    reached[0] = true;

    let mut live_in = [0u64; 4];
    let mut written = [0u64; 4];

    for b in 0..n {
        if !reached[b] {
            continue;
        }
        let mut def = must_def[b];
        let blk = blocks[b];
        let slice = &ops[usize::from(blk.ops_start)..usize::from(blk.ops_start + blk.ops_len)];
        for &op in slice {
            let mut mark_read = |r: u8| {
                if !bit_has(&def, r) {
                    bit_set(&mut live_in, r);
                }
            };
            let dst = match op {
                RawOp::Move { dst, src }
                | RawOp::Unm { dst, src }
                | RawOp::BNot { dst, src }
                | RawOp::Not { dst, src } => {
                    mark_read(src);
                    dst
                }
                RawOp::LoadInt { dst, .. }
                | RawOp::LoadFloat { dst, .. }
                | RawOp::LoadBool { dst, .. }
                | RawOp::LoadNil { dst } => dst,
                RawOp::BinRR { dst, lhs, rhs, .. } => {
                    mark_read(lhs);
                    mark_read(rhs);
                    dst
                }
                RawOp::BinRI { dst, lhs, .. } | RawOp::BinRF { dst, lhs, .. } => {
                    mark_read(lhs);
                    dst
                }
                RawOp::ShlIR { dst, rhs, .. } => {
                    mark_read(rhs);
                    dst
                }
            };
            bit_set(&mut def, dst);
            bit_set(&mut written, dst);
        }

        let mut mark_cond_read = |r: u8| {
            if !bit_has(&def, r) {
                bit_set(&mut live_in, r);
            }
        };
        let mut propagate = |t: Target| {
            if let Target::Block(s) = t {
                let s = usize::from(s);
                if !reached[s] {
                    reached[s] = true;
                    must_def[s] = def;
                } else {
                    bit_and(&mut must_def[s], &def);
                }
            }
        };
        match blk.term {
            RawTerm::Jump(t) => propagate(t),
            RawTerm::Cond {
                cond,
                if_true,
                if_false,
            } => {
                match cond {
                    RawCond::Lt { lhs, rhs }
                    | RawCond::Le { lhs, rhs }
                    | RawCond::Eq { lhs, rhs } => {
                        mark_cond_read(lhs);
                        mark_cond_read(rhs);
                    }
                    RawCond::LtI { lhs, .. }
                    | RawCond::LeI { lhs, .. }
                    | RawCond::GtI { lhs, .. }
                    | RawCond::GeI { lhs, .. }
                    | RawCond::EqI { lhs, .. }
                    | RawCond::EqK { lhs, .. } => mark_cond_read(lhs),
                    RawCond::Test { reg } => mark_cond_read(reg),
                }
                propagate(if_true);
                propagate(if_false);
            }
        }
    }

    let mut live_ins = Vec::new();
    let mut written_regs = Vec::new();
    for r in 0..=255u8 {
        if bit_has(&live_in, r) {
            live_ins.push(r);
        }
        if bit_has(&written, r) {
            written_regs.push(r);
        }
    }
    (live_ins, written_regs)
}

/// Infers a likely steady-state `live_in_sig` (defaulting unconstrained numeric
/// live-ins to `Int` when `prefer_float == false`, or `Float` when `true`, and
/// `Bool` for registers tested by `Test`/`Not` without arithmetic uses).
fn infer_preferred_sig(
    blocks: &[RawBlock],
    ops: &[RawOp],
    live_ins: &[u8],
    prefer_float: bool,
) -> u64 {
    let mut used_in_arith = [0u64; 4];
    let mut used_in_float = [0u64; 4];
    let mut used_in_bitwise = [0u64; 4];
    let mut used_in_bool = [0u64; 4];
    let mut written_float = [0u64; 4];
    let mut written_bool = [0u64; 4];

    for &op in ops {
        match op {
            RawOp::LoadFloat { dst, .. } => bit_set(&mut written_float, dst),
            RawOp::LoadBool { dst, .. } => bit_set(&mut written_bool, dst),
            RawOp::Not { dst, src } => {
                bit_set(&mut used_in_bool, src);
                bit_set(&mut written_bool, dst);
            }
            RawOp::BNot { src, .. } => bit_set(&mut used_in_bitwise, src),
            RawOp::ShlIR { rhs, .. } => bit_set(&mut used_in_bitwise, rhs),
            RawOp::BinRI { op, lhs, dst, .. } => {
                bit_set(&mut used_in_arith, lhs);
                if op.is_bitwise() {
                    bit_set(&mut used_in_bitwise, lhs);
                } else if op.is_always_float() {
                    bit_set(&mut used_in_float, lhs);
                    bit_set(&mut written_float, dst);
                }
            }
            RawOp::BinRF { op, lhs, dst, .. } => {
                bit_set(&mut used_in_arith, lhs);
                if op.is_bitwise() {
                    bit_set(&mut used_in_bitwise, lhs);
                } else {
                    bit_set(&mut used_in_float, lhs);
                    bit_set(&mut written_float, dst);
                }
            }
            RawOp::BinRR { op, lhs, rhs, dst } => {
                bit_set(&mut used_in_arith, lhs);
                bit_set(&mut used_in_arith, rhs);
                if op.is_bitwise() {
                    bit_set(&mut used_in_bitwise, lhs);
                    bit_set(&mut used_in_bitwise, rhs);
                } else if op.is_always_float() {
                    bit_set(&mut used_in_float, lhs);
                    bit_set(&mut used_in_float, rhs);
                    bit_set(&mut written_float, dst);
                }
            }
            RawOp::Unm { src, .. } => bit_set(&mut used_in_arith, src),
            RawOp::Move { .. } | RawOp::LoadInt { .. } | RawOp::LoadNil { .. } => {}
        }
    }
    for blk in blocks {
        if let RawTerm::Cond { cond, .. } = blk.term {
            match cond {
                RawCond::Test { reg } => bit_set(&mut used_in_bool, reg),
                RawCond::EqK {
                    lhs,
                    val: ConstVal::Bool(_),
                } => bit_set(&mut used_in_bool, lhs),
                RawCond::EqK {
                    lhs,
                    val: ConstVal::Float(_),
                } => bit_set(&mut used_in_float, lhs),
                RawCond::Lt { lhs, rhs } | RawCond::Le { lhs, rhs } => {
                    bit_set(&mut used_in_arith, lhs);
                    bit_set(&mut used_in_arith, rhs);
                }
                RawCond::LtI { lhs, .. }
                | RawCond::LeI { lhs, .. }
                | RawCond::GtI { lhs, .. }
                | RawCond::GeI { lhs, .. } => bit_set(&mut used_in_arith, lhs),
                _ => {}
            }
        }
    }

    let mut sig = 0u64;
    for (j, &r) in live_ins.iter().enumerate() {
        let ty = if (bit_has(&used_in_bool, r) || bit_has(&written_bool, r))
            && !bit_has(&used_in_arith, r)
            && !bit_has(&used_in_bitwise, r)
        {
            RegTy::Bool
        } else if bit_has(&written_float, r)
            || (bit_has(&used_in_float, r) && !bit_has(&used_in_bitwise, r))
        {
            RegTy::Float
        } else if bit_has(&used_in_bitwise, r) {
            RegTy::Int
        } else if prefer_float {
            RegTy::Float
        } else {
            RegTy::Int
        };
        sig |= (ty as u64) << (2 * j);
    }
    sig
}

// ---------------------------------------------------------------------------
// Flow-sensitive CFG typed compilation (zero-allocation stack variant + boxed)

/// Fixed-capacity stack-allocated compiled CFG plan for unmatched runtime type
/// combinations (guarantees zero heap allocation during execution).
struct StackWhilePlan {
    live_in_slots: [LiveInSlot; MAX_SLOTS],
    n_live_ins: usize,
    writebacks: [Writeback; MAX_SLOTS],
    n_writebacks: usize,
    blocks: [CompiledBlock; MAX_BLOCKS],
    n_blocks: usize,
    ops: [WOp; MAX_TYPED_OPS],
    n_ops: usize,
    const_divs: [ConstDiv; MAX_RAW_OPS],
    n_const_divs: usize,
    n_i_slots: u8,
    n_f_slots: u8,
    n_b_slots: u8,
    can_fail: bool,
}

#[inline(always)]
fn float_const_kind(op: BinArithOp) -> WOpKind {
    match op {
        BinArithOp::Add => WOpKind::AddFC,
        BinArithOp::Sub => WOpKind::SubFC,
        BinArithOp::Mul => WOpKind::MulFC,
        BinArithOp::Div => WOpKind::DivFC,
        BinArithOp::IDiv => WOpKind::IDivFC,
        BinArithOp::Mod => WOpKind::ModFC,
        BinArithOp::Pow => WOpKind::PowFC,
        _ => unreachable!(),
    }
}

/// Flow-sensitively compiles `(raw_blocks, raw_ops)` for `live_in_sig` into a
/// stack-allocated [`StackWhilePlan`]. Returns `None` if any operand has an
/// invalid type, if live-in types are not steady-state stable on every backedge,
/// if any written register has conflicting exit types across paths, or if
/// slot/op limits are exceeded.
fn compile_stack_plan(
    raw_blocks: &[RawBlock],
    raw_ops: &[RawOp],
    live_ins: &[u8],
    written_regs: &[u8],
    live_in_sig: u64,
) -> Option<StackWhilePlan> {
    if raw_blocks.is_empty()
        || raw_blocks.len() > MAX_BLOCKS
        || live_ins.len() > MAX_SLOTS
        || written_regs.len() > MAX_SLOTS
    {
        return None;
    }

    let mut i_slot_of = [0xffu8; 256];
    let mut f_slot_of = [0xffu8; 256];
    let mut b_slot_of = [0xffu8; 256];
    let mut n_i = 0u8;
    let mut n_f = 0u8;
    let mut n_b = 0u8;

    let mut scratch_i1: Option<u8> = None;
    let mut scratch_i2: Option<u8> = None;
    let mut scratch_f1: Option<u8> = None;
    let mut scratch_f2: Option<u8> = None;

    let alloc_slot = |n: &mut u8| -> Option<u8> {
        if usize::from(*n) >= MAX_SLOTS {
            return None;
        }
        let s = *n;
        *n += 1;
        Some(s)
    };
    let get_or_alloc = |r: u8, map: &mut [u8; 256], n: &mut u8| -> Option<u8> {
        let cur = map[usize::from(r)];
        if cur != 0xff {
            return Some(cur);
        }
        let s = alloc_slot(n)?;
        map[usize::from(r)] = s;
        Some(s)
    };

    // Map each written register to its index in `0..written_regs.len()`.
    let mut wb_idx_of = [0xffu8; 256];
    for (j, &r) in written_regs.iter().enumerate() {
        wb_idx_of[usize::from(r)] = j as u8;
    }

    let mut live_in_slots = [LiveInSlot {
        reg: 0,
        ty: RegTy::Int,
        slot: 0,
    }; MAX_SLOTS];
    let mut in_ty = [[None::<RegTy>; 256]; MAX_BLOCKS];
    let mut in_may_written = [[0u64; 4]; MAX_BLOCKS];
    let mut in_reached = [false; MAX_BLOCKS];
    in_reached[0] = true;

    for (j, &r) in live_ins.iter().enumerate() {
        let ty = RegTy::from_u64(live_in_sig >> (2 * j));
        let slot = match ty {
            RegTy::Int => get_or_alloc(r, &mut i_slot_of, &mut n_i)?,
            RegTy::Float => get_or_alloc(r, &mut f_slot_of, &mut n_f)?,
            RegTy::Bool => get_or_alloc(r, &mut b_slot_of, &mut n_b)?,
            RegTy::Nil => 0,
        };
        in_ty[0][usize::from(r)] = Some(ty);
        live_in_slots[j] = LiveInSlot { reg: r, ty, slot };
    }

    let mut blocks = [CompiledBlock {
        ops_start: 0,
        ops_len: 0,
        write_mask: 0,
        term: BlockTerm::Jump(Target::Backedge),
    }; MAX_BLOCKS];
    let mut ops = [WOp::unary(WOpKind::MoveI, 0, 0); MAX_TYPED_OPS];
    let mut n_ops = 0usize;
    let mut const_divs = [ConstDiv::One; MAX_RAW_OPS];
    let mut n_const_divs = 0usize;
    let mut can_fail = false;

    // Consistent exit/backedge writeback type for each written register.
    let mut wb_ty = [None::<RegTy>; MAX_SLOTS];
    // Track per-block `(wb_idx, ty)` written so we can compute exact `write_mask`
    // after `wb_ty` is finalized across all exits/backedges.
    let mut block_writes_by_ty = [[0u32; 4]; MAX_BLOCKS];

    let push_op_fn = |ops: &mut [WOp; MAX_TYPED_OPS], n_ops: &mut usize, op: WOp| -> Option<()> {
        if *n_ops >= MAX_TYPED_OPS {
            return None;
        }
        ops[*n_ops] = op;
        *n_ops += 1;
        Some(())
    };
    let mut push_const_div = |cd: ConstDiv| -> Option<u8> {
        for (idx, existing) in const_divs.iter().enumerate().take(n_const_divs) {
            if *existing == cd {
                return Some(idx as u8);
            }
        }
        if n_const_divs >= MAX_RAW_OPS {
            return None;
        }
        let idx = n_const_divs as u8;
        const_divs[n_const_divs] = cd;
        n_const_divs += 1;
        Some(idx)
    };

    for b in 0..raw_blocks.len() {
        if !in_reached[b] {
            return None;
        }
        let mut reg_ty = in_ty[b];
        let mut may_written = in_may_written[b];
        let ops_start = n_ops;
        let blk = raw_blocks[b];
        let raw_slice =
            &raw_ops[usize::from(blk.ops_start)..usize::from(blk.ops_start + blk.ops_len)];

        {
            let mut push_op = |op: WOp| push_op_fn(&mut ops, &mut n_ops, op);
            for &raw in raw_slice {
                let (dst, out_ty) = match raw {
                    RawOp::Move { dst, src } => match reg_ty[usize::from(src)]? {
                        RegTy::Int => {
                            let s = i_slot_of[usize::from(src)];
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            push_op(WOp::unary(WOpKind::MoveI, d, s))?;
                            (dst, RegTy::Int)
                        }
                        RegTy::Float => {
                            let s = f_slot_of[usize::from(src)];
                            let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                            push_op(WOp::unary(WOpKind::MoveF, d, s))?;
                            (dst, RegTy::Float)
                        }
                        RegTy::Bool => {
                            let s = b_slot_of[usize::from(src)];
                            let d = get_or_alloc(dst, &mut b_slot_of, &mut n_b)?;
                            push_op(WOp::unary(WOpKind::MoveB, d, s))?;
                            (dst, RegTy::Bool)
                        }
                        RegTy::Nil => (dst, RegTy::Nil),
                    },
                    RawOp::LoadInt { dst, val } => {
                        let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                        push_op(WOp::ri(WOpKind::LoadI, d, 0, val))?;
                        (dst, RegTy::Int)
                    }
                    RawOp::LoadFloat { dst, val } => {
                        let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                        push_op(WOp::rf(WOpKind::LoadF, d, 0, val))?;
                        (dst, RegTy::Float)
                    }
                    RawOp::LoadBool { dst, val } => {
                        let d = get_or_alloc(dst, &mut b_slot_of, &mut n_b)?;
                        push_op(WOp::ri(WOpKind::LoadB, d, 0, i64::from(val)))?;
                        (dst, RegTy::Bool)
                    }
                    RawOp::LoadNil { dst } => (dst, RegTy::Nil),
                    RawOp::Not { dst, src } => {
                        let d = get_or_alloc(dst, &mut b_slot_of, &mut n_b)?;
                        match reg_ty[usize::from(src)]? {
                            RegTy::Bool => {
                                let s = b_slot_of[usize::from(src)];
                                push_op(WOp::unary(WOpKind::NotB, d, s))?;
                            }
                            RegTy::Nil => {
                                push_op(WOp::ri(WOpKind::LoadB, d, 0, 1))?;
                            }
                            RegTy::Int | RegTy::Float => {
                                // Numbers (including 0 and NaN) are always truthy in Lua.
                                push_op(WOp::ri(WOpKind::LoadB, d, 0, 0))?;
                            }
                        }
                        (dst, RegTy::Bool)
                    }
                    RawOp::Unm { dst, src } => match reg_ty[usize::from(src)]? {
                        RegTy::Int => {
                            let s = i_slot_of[usize::from(src)];
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            push_op(WOp::unary(WOpKind::UnmI, d, s))?;
                            (dst, RegTy::Int)
                        }
                        RegTy::Float => {
                            let s = f_slot_of[usize::from(src)];
                            let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                            push_op(WOp::unary(WOpKind::UnmF, d, s))?;
                            (dst, RegTy::Float)
                        }
                        RegTy::Bool | RegTy::Nil => return None,
                    },
                    RawOp::BNot { dst, src } => {
                        let s = match reg_ty[usize::from(src)]? {
                            RegTy::Int => i_slot_of[usize::from(src)],
                            RegTy::Float => {
                                let fs = f_slot_of[usize::from(src)];
                                let ti = match scratch_i1 {
                                    Some(t) => t,
                                    None => {
                                        let t = alloc_slot(&mut n_i)?;
                                        scratch_i1 = Some(t);
                                        t
                                    }
                                };
                                can_fail = true;
                                push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                ti
                            }
                            RegTy::Bool | RegTy::Nil => return None,
                        };
                        let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                        push_op(WOp::unary(WOpKind::BNotI, d, s))?;
                        (dst, RegTy::Int)
                    }
                    RawOp::ShlIR { dst, lhs, rhs } => {
                        let rs = match reg_ty[usize::from(rhs)]? {
                            RegTy::Int => i_slot_of[usize::from(rhs)],
                            RegTy::Float => {
                                let fs = f_slot_of[usize::from(rhs)];
                                let ti = match scratch_i1 {
                                    Some(t) => t,
                                    None => {
                                        let t = alloc_slot(&mut n_i)?;
                                        scratch_i1 = Some(t);
                                        t
                                    }
                                };
                                can_fail = true;
                                push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                ti
                            }
                            RegTy::Bool | RegTy::Nil => return None,
                        };
                        let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                        push_op(WOp::ri(WOpKind::ShlCI, d, rs, lhs))?;
                        (dst, RegTy::Int)
                    }
                    RawOp::BinRI { op, dst, lhs, rhs } => {
                        let lt = reg_ty[usize::from(lhs)]?;
                        if matches!(lt, RegTy::Bool | RegTy::Nil) {
                            return None;
                        }
                        if op.is_bitwise() {
                            let ls = match lt {
                                RegTy::Int => i_slot_of[usize::from(lhs)],
                                RegTy::Float => {
                                    let fs = f_slot_of[usize::from(lhs)];
                                    let ti = match scratch_i1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_i)?;
                                            scratch_i1 = Some(t);
                                            t
                                        }
                                    };
                                    can_fail = true;
                                    push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                    ti
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            let kind = match op {
                                BinArithOp::BAnd => WOpKind::BAndIC,
                                BinArithOp::BOr => WOpKind::BOrIC,
                                BinArithOp::BXor => WOpKind::BXorIC,
                                BinArithOp::Shl => WOpKind::ShlIC,
                                BinArithOp::Shr => WOpKind::ShrIC,
                                _ => unreachable!(),
                            };
                            push_op(WOp::ri(kind, d, ls, rhs))?;
                            (dst, RegTy::Int)
                        } else if lt == RegTy::Int && !op.is_always_float() {
                            let ls = i_slot_of[usize::from(lhs)];
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            match op {
                                BinArithOp::Add => push_op(WOp::ri(WOpKind::AddIC, d, ls, rhs))?,
                                BinArithOp::Sub => push_op(WOp::ri(WOpKind::SubIC, d, ls, rhs))?,
                                BinArithOp::Mul => push_op(WOp::ri(WOpKind::MulIC, d, ls, rhs))?,
                                BinArithOp::IDiv => match ConstDiv::new(rhs) {
                                    Some(cd) => {
                                        let idx = push_const_div(cd)?;
                                        push_op(WOp::rr(WOpKind::IDivConst, d, ls, idx))?;
                                    }
                                    None => {
                                        can_fail = true;
                                        push_op(WOp::unary(WOpKind::FailDivZero, d, ls))?;
                                    }
                                },
                                BinArithOp::Mod => match ConstDiv::new(rhs) {
                                    Some(cd) => {
                                        let idx = push_const_div(cd)?;
                                        push_op(WOp::rr(WOpKind::ModConst, d, ls, idx))?;
                                    }
                                    None => {
                                        can_fail = true;
                                        push_op(WOp::unary(WOpKind::FailDivZero, d, ls))?;
                                    }
                                },
                                _ => unreachable!(),
                            }
                            (dst, RegTy::Int)
                        } else {
                            let ls = match lt {
                                RegTy::Float => f_slot_of[usize::from(lhs)],
                                RegTy::Int => {
                                    let is = i_slot_of[usize::from(lhs)];
                                    let tf = match scratch_f1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_f)?;
                                            scratch_f1 = Some(t);
                                            t
                                        }
                                    };
                                    push_op(WOp::unary(WOpKind::I2F, tf, is))?;
                                    tf
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                            push_op(WOp::rf(
                                float_const_kind(op),
                                d,
                                ls,
                                FloatBits::from_f64(rhs as f64),
                            ))?;
                            (dst, RegTy::Float)
                        }
                    }
                    RawOp::BinRF { op, dst, lhs, rhs } => {
                        let lt = reg_ty[usize::from(lhs)]?;
                        if matches!(lt, RegTy::Bool | RegTy::Nil) {
                            return None;
                        }
                        if op.is_bitwise() {
                            let rhs_i = float_to_int(rhs.get(), F2I::Exact)?;
                            let ls = match lt {
                                RegTy::Int => i_slot_of[usize::from(lhs)],
                                RegTy::Float => {
                                    let fs = f_slot_of[usize::from(lhs)];
                                    let ti = match scratch_i1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_i)?;
                                            scratch_i1 = Some(t);
                                            t
                                        }
                                    };
                                    can_fail = true;
                                    push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                    ti
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            let kind = match op {
                                BinArithOp::BAnd => WOpKind::BAndIC,
                                BinArithOp::BOr => WOpKind::BOrIC,
                                BinArithOp::BXor => WOpKind::BXorIC,
                                BinArithOp::Shl => WOpKind::ShlIC,
                                BinArithOp::Shr => WOpKind::ShrIC,
                                _ => unreachable!(),
                            };
                            push_op(WOp::ri(kind, d, ls, rhs_i))?;
                            (dst, RegTy::Int)
                        } else {
                            let ls = match lt {
                                RegTy::Float => f_slot_of[usize::from(lhs)],
                                RegTy::Int => {
                                    let is = i_slot_of[usize::from(lhs)];
                                    let tf = match scratch_f1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_f)?;
                                            scratch_f1 = Some(t);
                                            t
                                        }
                                    };
                                    push_op(WOp::unary(WOpKind::I2F, tf, is))?;
                                    tf
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                            push_op(WOp::rf(float_const_kind(op), d, ls, rhs))?;
                            (dst, RegTy::Float)
                        }
                    }
                    RawOp::BinRR { op, dst, lhs, rhs } => {
                        let lt = reg_ty[usize::from(lhs)]?;
                        let rt = reg_ty[usize::from(rhs)]?;
                        if matches!(lt, RegTy::Bool | RegTy::Nil)
                            || matches!(rt, RegTy::Bool | RegTy::Nil)
                        {
                            return None;
                        }
                        if op.is_bitwise() {
                            let ls = match lt {
                                RegTy::Int => i_slot_of[usize::from(lhs)],
                                RegTy::Float => {
                                    let fs = f_slot_of[usize::from(lhs)];
                                    let ti = match scratch_i1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_i)?;
                                            scratch_i1 = Some(t);
                                            t
                                        }
                                    };
                                    can_fail = true;
                                    push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                    ti
                                }
                                _ => unreachable!(),
                            };
                            let rs = match rt {
                                RegTy::Int => i_slot_of[usize::from(rhs)],
                                RegTy::Float => {
                                    let fs = f_slot_of[usize::from(rhs)];
                                    let ti = match scratch_i2 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_i)?;
                                            scratch_i2 = Some(t);
                                            t
                                        }
                                    };
                                    can_fail = true;
                                    push_op(WOp::unary(WOpKind::F2IExact, ti, fs))?;
                                    ti
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            let kind = match op {
                                BinArithOp::BAnd => WOpKind::BAndII,
                                BinArithOp::BOr => WOpKind::BOrII,
                                BinArithOp::BXor => WOpKind::BXorII,
                                BinArithOp::Shl => WOpKind::ShlII,
                                BinArithOp::Shr => WOpKind::ShrII,
                                _ => unreachable!(),
                            };
                            push_op(WOp::rr(kind, d, ls, rs))?;
                            (dst, RegTy::Int)
                        } else if lt == RegTy::Int && rt == RegTy::Int && !op.is_always_float() {
                            let ls = i_slot_of[usize::from(lhs)];
                            let rs = i_slot_of[usize::from(rhs)];
                            let d = get_or_alloc(dst, &mut i_slot_of, &mut n_i)?;
                            let kind = match op {
                                BinArithOp::Add => WOpKind::AddII,
                                BinArithOp::Sub => WOpKind::SubII,
                                BinArithOp::Mul => WOpKind::MulII,
                                BinArithOp::IDiv => {
                                    can_fail = true;
                                    WOpKind::IDivII
                                }
                                BinArithOp::Mod => {
                                    can_fail = true;
                                    WOpKind::ModII
                                }
                                _ => unreachable!(),
                            };
                            push_op(WOp::rr(kind, d, ls, rs))?;
                            (dst, RegTy::Int)
                        } else {
                            let ls = match lt {
                                RegTy::Float => f_slot_of[usize::from(lhs)],
                                RegTy::Int => {
                                    let is = i_slot_of[usize::from(lhs)];
                                    let tf = match scratch_f1 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_f)?;
                                            scratch_f1 = Some(t);
                                            t
                                        }
                                    };
                                    push_op(WOp::unary(WOpKind::I2F, tf, is))?;
                                    tf
                                }
                                _ => unreachable!(),
                            };
                            let rs = match rt {
                                RegTy::Float => f_slot_of[usize::from(rhs)],
                                RegTy::Int => {
                                    let is = i_slot_of[usize::from(rhs)];
                                    let tf = match scratch_f2 {
                                        Some(t) => t,
                                        None => {
                                            let t = alloc_slot(&mut n_f)?;
                                            scratch_f2 = Some(t);
                                            t
                                        }
                                    };
                                    push_op(WOp::unary(WOpKind::I2F, tf, is))?;
                                    tf
                                }
                                _ => unreachable!(),
                            };
                            let d = get_or_alloc(dst, &mut f_slot_of, &mut n_f)?;
                            let kind = match op {
                                BinArithOp::Add => WOpKind::AddFF,
                                BinArithOp::Sub => WOpKind::SubFF,
                                BinArithOp::Mul => WOpKind::MulFF,
                                BinArithOp::Div => WOpKind::DivFF,
                                BinArithOp::IDiv => WOpKind::IDivFF,
                                BinArithOp::Mod => WOpKind::ModFF,
                                BinArithOp::Pow => WOpKind::PowFF,
                                _ => unreachable!(),
                            };
                            push_op(WOp::rr(kind, d, ls, rs))?;
                            (dst, RegTy::Float)
                        }
                    }
                };

                reg_ty[usize::from(dst)] = Some(out_ty);
                bit_set(&mut may_written, dst);
                let w_idx = wb_idx_of[usize::from(dst)];
                debug_assert_ne!(w_idx, 0xff);
                block_writes_by_ty[b][out_ty as usize] |= 1u32 << w_idx;
            }
        }

        // Compile terminator condition and propagate state along outgoing edges.
        let term = match blk.term {
            RawTerm::Jump(t) => BlockTerm::Jump(t),
            RawTerm::Cond {
                cond,
                if_true,
                if_false,
            } => {
                let cmp = compile_cond(cond, &reg_ty, &i_slot_of, &f_slot_of, &b_slot_of)?;
                BlockTerm::Cond {
                    cmp,
                    if_true,
                    if_false,
                }
            }
        };

        let mut check_edge = |t: Target| -> Option<()> {
            match t {
                Target::Block(s) => {
                    let s = usize::from(s);
                    if !in_reached[s] {
                        in_reached[s] = true;
                        in_ty[s] = reg_ty;
                        in_may_written[s] = may_written;
                    } else {
                        for r in 0..256 {
                            if in_ty[s][r] != reg_ty[r] {
                                in_ty[s][r] = None;
                            }
                        }
                        for w in 0..4 {
                            in_may_written[s][w] |= may_written[w];
                        }
                    }
                }
                Target::Backedge => {
                    // Steady-state type stability for every live-in register.
                    for li in live_in_slots.iter().take(live_ins.len()) {
                        if reg_ty[usize::from(li.reg)] != Some(li.ty) {
                            return None;
                        }
                    }
                    // Writeback type consistency for all registers written on this path.
                    for (j, &r) in written_regs.iter().enumerate() {
                        if bit_has(&may_written, r) {
                            let cur = reg_ty[usize::from(r)]?;
                            match wb_ty[j] {
                                None => wb_ty[j] = Some(cur),
                                Some(prev) if prev == cur => {}
                                Some(_) => return None,
                            }
                        }
                    }
                }
                Target::Exit(_) => {
                    // Writeback type consistency for all registers written on this path.
                    for (j, &r) in written_regs.iter().enumerate() {
                        if bit_has(&may_written, r) {
                            let cur = reg_ty[usize::from(r)]?;
                            match wb_ty[j] {
                                None => wb_ty[j] = Some(cur),
                                Some(prev) if prev == cur => {}
                                Some(_) => return None,
                            }
                        }
                    }
                }
            }
            Some(())
        };

        match term {
            BlockTerm::Jump(t) => check_edge(t)?,
            BlockTerm::Cond {
                if_true, if_false, ..
            } => {
                check_edge(if_true)?;
                check_edge(if_false)?;
            }
        }

        blocks[b] = CompiledBlock {
            ops_start: ops_start as u16,
            ops_len: (n_ops - ops_start) as u16,
            write_mask: 0,
            term,
        };
    }

    // Finalize writebacks and per-block `write_mask` (only mark writes whose
    // type matches the register's consistent exit `wb_ty`).
    let mut writebacks = [Writeback {
        reg: 0,
        ty: RegTy::Int,
        slot: 0,
    }; MAX_SLOTS];
    for (j, &r) in written_regs.iter().enumerate() {
        let ty = wb_ty[j]?;
        let slot = match ty {
            RegTy::Int => i_slot_of[usize::from(r)],
            RegTy::Float => f_slot_of[usize::from(r)],
            RegTy::Bool => b_slot_of[usize::from(r)],
            RegTy::Nil => 0,
        };
        writebacks[j] = Writeback { reg: r, ty, slot };
        let bit = 1u32 << j;
        for b in 0..raw_blocks.len() {
            if (block_writes_by_ty[b][ty as usize] & bit) != 0 {
                blocks[b].write_mask |= bit;
            }
        }
    }

    Some(StackWhilePlan {
        live_in_slots,
        n_live_ins: live_ins.len(),
        writebacks,
        n_writebacks: written_regs.len(),
        blocks,
        n_blocks: raw_blocks.len(),
        ops,
        n_ops,
        const_divs,
        n_const_divs,
        n_i_slots: n_i,
        n_f_slots: n_f,
        n_b_slots: n_b,
        can_fail,
    })
}

fn compile_cond(
    cond: RawCond,
    reg_ty: &[Option<RegTy>; 256],
    i_slot_of: &[u8; 256],
    f_slot_of: &[u8; 256],
    b_slot_of: &[u8; 256],
) -> Option<CmpOp> {
    match cond {
        RawCond::Test { reg } => Some(match reg_ty[usize::from(reg)]? {
            RegTy::Bool => CmpOp::TestB(b_slot_of[usize::from(reg)]),
            RegTy::Nil => CmpOp::Const(false),
            RegTy::Int | RegTy::Float => CmpOp::Const(true),
        }),
        RawCond::Lt { lhs, rhs } => match (reg_ty[usize::from(lhs)]?, reg_ty[usize::from(rhs)]?) {
            (RegTy::Int, RegTy::Int) => Some(CmpOp::LtII(
                i_slot_of[usize::from(lhs)],
                i_slot_of[usize::from(rhs)],
            )),
            (RegTy::Float, RegTy::Float) => Some(CmpOp::LtFF(
                f_slot_of[usize::from(lhs)],
                f_slot_of[usize::from(rhs)],
            )),
            (RegTy::Int, RegTy::Float) => Some(CmpOp::LtIF(
                i_slot_of[usize::from(lhs)],
                f_slot_of[usize::from(rhs)],
            )),
            (RegTy::Float, RegTy::Int) => Some(CmpOp::LtFI(
                f_slot_of[usize::from(lhs)],
                i_slot_of[usize::from(rhs)],
            )),
            _ => None,
        },
        RawCond::Le { lhs, rhs } => match (reg_ty[usize::from(lhs)]?, reg_ty[usize::from(rhs)]?) {
            (RegTy::Int, RegTy::Int) => Some(CmpOp::LeII(
                i_slot_of[usize::from(lhs)],
                i_slot_of[usize::from(rhs)],
            )),
            (RegTy::Float, RegTy::Float) => Some(CmpOp::LeFF(
                f_slot_of[usize::from(lhs)],
                f_slot_of[usize::from(rhs)],
            )),
            (RegTy::Int, RegTy::Float) => Some(CmpOp::LeIF(
                i_slot_of[usize::from(lhs)],
                f_slot_of[usize::from(rhs)],
            )),
            (RegTy::Float, RegTy::Int) => Some(CmpOp::LeFI(
                f_slot_of[usize::from(lhs)],
                i_slot_of[usize::from(rhs)],
            )),
            _ => None,
        },
        RawCond::Eq { lhs, rhs } => Some(
            match (reg_ty[usize::from(lhs)]?, reg_ty[usize::from(rhs)]?) {
                (RegTy::Int, RegTy::Int) => {
                    CmpOp::EqII(i_slot_of[usize::from(lhs)], i_slot_of[usize::from(rhs)])
                }
                (RegTy::Float, RegTy::Float) => {
                    CmpOp::EqFF(f_slot_of[usize::from(lhs)], f_slot_of[usize::from(rhs)])
                }
                (RegTy::Int, RegTy::Float) => {
                    CmpOp::EqIF(i_slot_of[usize::from(lhs)], f_slot_of[usize::from(rhs)])
                }
                (RegTy::Float, RegTy::Int) => {
                    CmpOp::EqIF(i_slot_of[usize::from(rhs)], f_slot_of[usize::from(lhs)])
                }
                (RegTy::Bool, RegTy::Bool) => {
                    CmpOp::EqBB(b_slot_of[usize::from(lhs)], b_slot_of[usize::from(rhs)])
                }
                (RegTy::Nil, RegTy::Nil) => CmpOp::Const(true),
                // Primitive types of different kinds are never equal in Lua (no `__eq`).
                _ => CmpOp::Const(false),
            },
        ),
        RawCond::LtI { lhs, imm } => match reg_ty[usize::from(lhs)]? {
            RegTy::Int => Some(CmpOp::LtIC(i_slot_of[usize::from(lhs)], imm)),
            RegTy::Float => Some(CmpOp::LtFC(
                f_slot_of[usize::from(lhs)],
                FloatBits::from_f64(imm as f64),
            )),
            _ => None,
        },
        RawCond::LeI { lhs, imm } => match reg_ty[usize::from(lhs)]? {
            RegTy::Int => Some(CmpOp::LeIC(i_slot_of[usize::from(lhs)], imm)),
            RegTy::Float => Some(CmpOp::LeFC(
                f_slot_of[usize::from(lhs)],
                FloatBits::from_f64(imm as f64),
            )),
            _ => None,
        },
        RawCond::GtI { lhs, imm } => match reg_ty[usize::from(lhs)]? {
            RegTy::Int => Some(CmpOp::GtIC(i_slot_of[usize::from(lhs)], imm)),
            RegTy::Float => Some(CmpOp::GtFC(
                f_slot_of[usize::from(lhs)],
                FloatBits::from_f64(imm as f64),
            )),
            _ => None,
        },
        RawCond::GeI { lhs, imm } => match reg_ty[usize::from(lhs)]? {
            RegTy::Int => Some(CmpOp::GeIC(i_slot_of[usize::from(lhs)], imm)),
            RegTy::Float => Some(CmpOp::GeFC(
                f_slot_of[usize::from(lhs)],
                FloatBits::from_f64(imm as f64),
            )),
            _ => None,
        },
        RawCond::EqI { lhs, imm } => Some(match reg_ty[usize::from(lhs)]? {
            RegTy::Int => CmpOp::EqIC(i_slot_of[usize::from(lhs)], imm),
            RegTy::Float => {
                CmpOp::EqFC(f_slot_of[usize::from(lhs)], FloatBits::from_f64(imm as f64))
            }
            RegTy::Bool | RegTy::Nil => CmpOp::Const(false),
        }),
        RawCond::EqK { lhs, val } => Some(match (reg_ty[usize::from(lhs)]?, val) {
            (RegTy::Int, ConstVal::Int(n)) => CmpOp::EqIC(i_slot_of[usize::from(lhs)], n),
            (RegTy::Int, ConstVal::Float(f)) => match float_to_int(f.get(), F2I::Exact) {
                Some(n) => CmpOp::EqIC(i_slot_of[usize::from(lhs)], n),
                None => CmpOp::Const(false),
            },
            (RegTy::Float, ConstVal::Float(f)) => CmpOp::EqFC(f_slot_of[usize::from(lhs)], f),
            (RegTy::Float, ConstVal::Int(n)) => CmpOp::EqFIConst(f_slot_of[usize::from(lhs)], n),
            (RegTy::Bool, ConstVal::Bool(true)) => CmpOp::TestB(b_slot_of[usize::from(lhs)]),
            (RegTy::Bool, ConstVal::Bool(false)) => CmpOp::NotB(b_slot_of[usize::from(lhs)]),
            (RegTy::Nil, ConstVal::Nil) => CmpOp::Const(true),
            _ => CmpOp::Const(false),
        }),
    }
}

/// Compiles into a heap-backed [`CompiledWhilePlan`], attempting Tier 1 and
/// Tier 2 specializations before falling back to [`WhilePlanBody::General`].
fn compile_while_plan(
    raw_blocks: &[RawBlock],
    raw_ops: &[RawOp],
    live_ins: &[u8],
    written_regs: &[u8],
    live_in_sig: u64,
) -> Option<CompiledWhilePlan> {
    let sp = compile_stack_plan(raw_blocks, raw_ops, live_ins, written_regs, live_in_sig)?;
    let blocks_slice = &sp.blocks[..sp.n_blocks];
    let ops_slice = &sp.ops[..sp.n_ops];
    let const_divs_slice = &sp.const_divs[..sp.n_const_divs];
    let live_in_slice = &sp.live_in_slots[..sp.n_live_ins];
    let wb_slice = &sp.writebacks[..sp.n_writebacks];

    let fallback = GeneralCfg {
        blocks: Box::from(blocks_slice),
        ops: Box::from(ops_slice),
        const_divs: Box::from(const_divs_slice),
        can_fail: sp.can_fail,
    };

    let body = if !sp.can_fail {
        if let Some(plan) =
            try_analyze_int_counted_affine(blocks_slice, ops_slice, live_in_slice, wb_slice)
        {
            WhilePlanBody::IntCountedAffine { plan, fallback }
        } else if let Some(plan) = try_analyze_int_mod_recurrence(
            blocks_slice,
            ops_slice,
            const_divs_slice,
            live_in_slice,
            wb_slice,
        ) {
            WhilePlanBody::IntModRecurrence { plan, fallback }
        } else {
            WhilePlanBody::General(fallback)
        }
    } else {
        WhilePlanBody::General(fallback)
    };

    Some(CompiledWhilePlan {
        live_in_sig,
        live_in_slots: Box::from(live_in_slice),
        writebacks: Box::from(wb_slice),
        n_i_slots: sp.n_i_slots,
        n_f_slots: sp.n_f_slots,
        n_b_slots: sp.n_b_slots,
        body,
    })
}

// ---------------------------------------------------------------------------
// Tier 1 & Tier 2 shape analyzers (straight-line pure-integer counted loops)

/// Extracts the common straight-line pure-integer counted-loop skeleton:
/// either a 2-block `while` (`Block 0` = optional invariant header ops + exit
/// test, `Block 1` = body + `Jump(Backedge)`) or a 1-block `repeat`
/// (`Block 0` = body + exit test to `Exit`/`Backedge`).
struct StraightCountedView<'a> {
    body_ops: &'a [WOp],
    cmp: CmpOp,
    /// `true` if `cmp == true` means CONTINUE; `false` if `cmp == false` means CONTINUE.
    continue_on_true: bool,
    exit_pc: u32,
    is_post_test: bool,
    header_const_slots: [Option<i64>; MAX_SLOTS],
    has_header_ops: bool,
}

fn extract_straight_counted_view<'a>(
    blocks: &[CompiledBlock],
    ops: &'a [WOp],
) -> Option<StraightCountedView<'a>> {
    if blocks.len() == 1 {
        let b0 = blocks[0];
        let BlockTerm::Cond {
            cmp,
            if_true,
            if_false,
        } = b0.term
        else {
            return None;
        };
        let (continue_on_true, exit_pc) = match (if_true, if_false) {
            (Target::Backedge, Target::Exit(ep)) => (true, ep),
            (Target::Exit(ep), Target::Backedge) => (false, ep),
            _ => return None,
        };
        let body_ops = &ops[usize::from(b0.ops_start)..usize::from(b0.ops_start + b0.ops_len)];
        let mut const_slots = [None; MAX_SLOTS];
        for &bop in body_ops {
            let d = usize::from(bop.dst) & SLOT_MASK;
            if bop.kind == WOpKind::LoadI {
                const_slots[d] = Some(bop.imm as i64);
            } else {
                const_slots[d] = None;
            }
        }
        return Some(StraightCountedView {
            body_ops,
            cmp,
            continue_on_true,
            exit_pc,
            is_post_test: true,
            header_const_slots: const_slots,
            has_header_ops: false,
        });
    }

    if blocks.len() == 2 {
        let b0 = blocks[0];
        let b1 = blocks[1];
        if b1.term != BlockTerm::Jump(Target::Backedge) {
            return None;
        }
        let BlockTerm::Cond {
            cmp,
            if_true,
            if_false,
        } = b0.term
        else {
            return None;
        };
        let (continue_on_true, exit_pc) = match (if_true, if_false) {
            (Target::Block(1), Target::Exit(ep)) => (true, ep),
            (Target::Exit(ep), Target::Block(1)) => (false, ep),
            _ => return None,
        };
        // Header block may only load integer constants (e.g. `LOADK 4 5000000`
        // emitted inside the `while` test header for large limits).
        let header_ops = &ops[usize::from(b0.ops_start)..usize::from(b0.ops_start + b0.ops_len)];
        let mut header_const_slots = [None; MAX_SLOTS];
        for &hop in header_ops {
            if hop.kind != WOpKind::LoadI {
                return None;
            }
            header_const_slots[usize::from(hop.dst) & SLOT_MASK] = Some(hop.imm as i64);
        }
        let body_ops = &ops[usize::from(b1.ops_start)..usize::from(b1.ops_start + b1.ops_len)];
        return Some(StraightCountedView {
            body_ops,
            cmp,
            continue_on_true,
            exit_pc,
            is_post_test: false,
            header_const_slots,
            has_header_ops: !header_ops.is_empty(),
        });
    }

    None
}

/// Extracts `(idx_slot, ord, lim)` from `cmp` where `idx_slot` is a mutable
/// integer slot and `lim` is a loop-invariant integer constant or unmodified
/// live-in integer slot.
fn match_counted_cmp(
    cmp: CmpOp,
    continue_on_true: bool,
    mutable_i_mask: u32,
    immutable_live_in_i_mask: u32,
    const_slots: &[Option<i64>; MAX_SLOTS],
) -> Option<(u8, IntOrd, IntLimSrc)> {
    let lim_for = |slot: u8| -> Option<IntLimSrc> {
        if let Some(c) = const_slots[usize::from(slot) & SLOT_MASK] {
            Some(IntLimSrc::Const(c))
        } else if (immutable_live_in_i_mask >> slot) & 1 != 0 {
            Some(IntLimSrc::ISlot(slot))
        } else {
            None
        }
    };
    let (idx_slot, mut ord, lim) = match cmp {
        CmpOp::LtII(a, b) | CmpOp::LeII(a, b) => {
            let base_ord = if matches!(cmp, CmpOp::LtII(..)) {
                IntOrd::Lt
            } else {
                IntOrd::Le
            };
            let a_mut = (mutable_i_mask >> a) & 1 != 0;
            let b_mut = (mutable_i_mask >> b) & 1 != 0;
            if a_mut && !b_mut {
                (a, base_ord, lim_for(b)?)
            } else if b_mut && !a_mut {
                (b, base_ord.swap(), lim_for(a)?)
            } else {
                return None;
            }
        }
        CmpOp::LtIC(a, c) if (mutable_i_mask >> a) & 1 != 0 => (a, IntOrd::Lt, IntLimSrc::Const(c)),
        CmpOp::LeIC(a, c) if (mutable_i_mask >> a) & 1 != 0 => (a, IntOrd::Le, IntLimSrc::Const(c)),
        CmpOp::GtIC(a, c) if (mutable_i_mask >> a) & 1 != 0 => (a, IntOrd::Gt, IntLimSrc::Const(c)),
        CmpOp::GeIC(a, c) if (mutable_i_mask >> a) & 1 != 0 => (a, IntOrd::Ge, IntLimSrc::Const(c)),
        _ => return None,
    };
    if !continue_on_true {
        ord = ord.invert();
    }
    Some((idx_slot, ord, lim))
}

#[derive(Clone, Copy)]
enum SymInt {
    /// `c_i * idx + c_0`
    Affine { c_i: i64, c_0: i64 },
    /// `i_slots[acc_slot] + c_i * idx + c_0`
    AccPlus { acc_slot: u8, c_i: i64, c_0: i64 },
}

fn sym_int_add(a: SymInt, b: SymInt) -> Option<SymInt> {
    match (a, b) {
        (SymInt::Affine { c_i: a1, c_0: b1 }, SymInt::Affine { c_i: a2, c_0: b2 }) => {
            Some(SymInt::Affine {
                c_i: a1.wrapping_add(a2),
                c_0: b1.wrapping_add(b2),
            })
        }
        (
            SymInt::AccPlus {
                acc_slot,
                c_i: a1,
                c_0: b1,
            },
            SymInt::Affine { c_i: a2, c_0: b2 },
        )
        | (
            SymInt::Affine { c_i: a2, c_0: b2 },
            SymInt::AccPlus {
                acc_slot,
                c_i: a1,
                c_0: b1,
            },
        ) => Some(SymInt::AccPlus {
            acc_slot,
            c_i: a1.wrapping_add(a2),
            c_0: b1.wrapping_add(b2),
        }),
        _ => None,
    }
}

fn sym_int_sub(a: SymInt, b: SymInt) -> Option<SymInt> {
    match (a, b) {
        (SymInt::Affine { c_i: a1, c_0: b1 }, SymInt::Affine { c_i: a2, c_0: b2 }) => {
            Some(SymInt::Affine {
                c_i: a1.wrapping_sub(a2),
                c_0: b1.wrapping_sub(b2),
            })
        }
        (
            SymInt::AccPlus {
                acc_slot,
                c_i: a1,
                c_0: b1,
            },
            SymInt::Affine { c_i: a2, c_0: b2 },
        ) => Some(SymInt::AccPlus {
            acc_slot,
            c_i: a1.wrapping_sub(a2),
            c_0: b1.wrapping_sub(b2),
        }),
        _ => None,
    }
}

fn sym_int_mul(a: SymInt, b: SymInt) -> Option<SymInt> {
    match (a, b) {
        (SymInt::Affine { c_i: 0, c_0: k }, SymInt::Affine { c_i, c_0 })
        | (SymInt::Affine { c_i, c_0 }, SymInt::Affine { c_i: 0, c_0: k }) => {
            Some(SymInt::Affine {
                c_i: c_i.wrapping_mul(k),
                c_0: c_0.wrapping_mul(k),
            })
        }
        _ => None,
    }
}

/// Tier 1 analyzer: recognizes counted pure-integer affine `while`/`repeat`
/// loops where `idx' = idx + step` (`step != 0`) and every other mutable live-in
/// is an independent wrapping accumulation `acc' = acc + c_i * idx + c_0`.
fn try_analyze_int_counted_affine(
    blocks: &[CompiledBlock],
    ops: &[WOp],
    live_ins: &[LiveInSlot],
    writebacks: &[Writeback],
) -> Option<IntCountedAffinePlan> {
    let view = extract_straight_counted_view(blocks, ops)?;

    let mut written_i_mask = 0u32;
    let mut wb_bit_for_i_slot = [0u32; MAX_SLOTS];
    for (j, wb) in writebacks.iter().enumerate() {
        if wb.ty != RegTy::Int {
            return None;
        }
        written_i_mask |= 1u32 << wb.slot;
        wb_bit_for_i_slot[usize::from(wb.slot) & SLOT_MASK] |= 1u32 << j;
    }

    let mut mutable_i_mask = 0u32;
    let mut immutable_live_in_i_mask = 0u32;
    for li in live_ins {
        if li.ty != RegTy::Int {
            return None;
        }
        if (written_i_mask >> li.slot) & 1 != 0 {
            mutable_i_mask |= 1u32 << li.slot;
        } else {
            immutable_live_in_i_mask |= 1u32 << li.slot;
        }
    }

    let (idx_slot, ord, lim) = match_counted_cmp(
        view.cmp,
        view.continue_on_true,
        mutable_i_mask,
        immutable_live_in_i_mask,
        &view.header_const_slots,
    )?;

    let mut sym: [Option<SymInt>; MAX_SLOTS] = [None; MAX_SLOTS];
    sym[usize::from(idx_slot)] = Some(SymInt::Affine { c_i: 1, c_0: 0 });
    let mut acc_slots = Vec::new();
    for li in live_ins {
        if li.slot == idx_slot {
            continue;
        }
        if (mutable_i_mask >> li.slot) & 1 != 0 {
            sym[usize::from(li.slot)] = Some(SymInt::AccPlus {
                acc_slot: li.slot,
                c_i: 0,
                c_0: 0,
            });
            acc_slots.push(li.slot);
        }
    }

    for &op in view.body_ops {
        let d = usize::from(op.dst);
        let l = usize::from(op.lhs);
        let r = usize::from(op.rhs);
        let next = match op.kind {
            WOpKind::MoveI => sym[l]?,
            WOpKind::LoadI => SymInt::Affine {
                c_i: 0,
                c_0: op.imm as i64,
            },
            WOpKind::UnmI => match sym[l]? {
                SymInt::Affine { c_i, c_0 } => SymInt::Affine {
                    c_i: c_i.wrapping_neg(),
                    c_0: c_0.wrapping_neg(),
                },
                SymInt::AccPlus { .. } => return None,
            },
            WOpKind::AddII => sym_int_add(sym[l]?, sym[r]?)?,
            WOpKind::SubII => sym_int_sub(sym[l]?, sym[r]?)?,
            WOpKind::MulII => sym_int_mul(sym[l]?, sym[r]?)?,
            WOpKind::AddIC => sym_int_add(
                sym[l]?,
                SymInt::Affine {
                    c_i: 0,
                    c_0: op.imm as i64,
                },
            )?,
            WOpKind::SubIC => sym_int_sub(
                sym[l]?,
                SymInt::Affine {
                    c_i: 0,
                    c_0: op.imm as i64,
                },
            )?,
            WOpKind::MulIC => sym_int_mul(
                sym[l]?,
                SymInt::Affine {
                    c_i: 0,
                    c_0: op.imm as i64,
                },
            )?,
            _ => return None,
        };
        sym[d] = Some(next);
    }

    // `idx_slot` must advance by a non-zero constant step (`1 * idx + step`).
    let Some(SymInt::Affine { c_i: 1, c_0: step }) = sym[usize::from(idx_slot)] else {
        return None;
    };
    if step == 0 {
        return None;
    }

    let mut accs = Vec::with_capacity(acc_slots.len());
    let mut main_mask = 1u32 << idx_slot;
    for slot in acc_slots {
        let Some(SymInt::AccPlus { acc_slot, c_i, c_0 }) = sym[usize::from(slot)] else {
            return None;
        };
        if acc_slot != slot {
            return None;
        }
        accs.push(IntAffineAcc {
            slot,
            wb_bit: wb_bit_for_i_slot[usize::from(slot) & SLOT_MASK],
            c_i,
            c_0,
        });
        main_mask |= 1u32 << slot;
    }

    let has_extra_writes = (written_i_mask & !main_mask) != 0;
    Some(IntCountedAffinePlan {
        ctrl: IntCountCtrl {
            idx_slot,
            idx_wb_bit: wb_bit_for_i_slot[usize::from(idx_slot) & SLOT_MASK],
            step,
            ord,
            lim,
            is_post_test: view.is_post_test,
            exit_pc: view.exit_pc,
            has_header_ops: view.has_header_ops,
        },
        accs: accs.into_boxed_slice(),
        has_extra_writes,
    })
}

/// Symbolic value for Tier 2 modular linear recurrence recognition.
#[derive(Clone, Copy)]
enum SymRec {
    /// Induction counter `idx + delta`.
    Idx(i64),
    /// Initial modular state `x_0` (before update).
    StatePre,
    /// `x_0 * mul + add` (before `% M`).
    StateAffine { mul: i64, add: i64 },
    /// Updated modular state `x_1 = (x_0 * mul + add) % M`.
    StatePost { mul: i64, add: i64, mod_m: ConstDiv },
    /// Extracted term `extract(x_0 or x_1)`.
    Extracted {
        extract: StateExtract,
        use_updated: bool,
    },
    /// Initial accumulator `acc_0`.
    AccPre,
    /// Updated accumulator `acc_0 +/- extract(x_0 or x_1)`.
    AccPost {
        extract: StateExtract,
        sub_acc: bool,
        use_updated: bool,
    },
}

/// Tier 2 analyzer: recognizes counted pure-integer modular linear recurrences
/// `x = (x * mul + add) % M` with optional `sum = sum +/- extract(x)`.
fn try_analyze_int_mod_recurrence(
    blocks: &[CompiledBlock],
    ops: &[WOp],
    const_divs: &[ConstDiv],
    live_ins: &[LiveInSlot],
    writebacks: &[Writeback],
) -> Option<IntModRecurrencePlan> {
    let view = extract_straight_counted_view(blocks, ops)?;

    let mut written_i_mask = 0u32;
    let mut wb_bit_for_i_slot = [0u32; MAX_SLOTS];
    for (j, wb) in writebacks.iter().enumerate() {
        if wb.ty != RegTy::Int {
            return None;
        }
        written_i_mask |= 1u32 << wb.slot;
        wb_bit_for_i_slot[usize::from(wb.slot) & SLOT_MASK] |= 1u32 << j;
    }

    let mut mutable_i_mask = 0u32;
    let mut immutable_live_in_i_mask = 0u32;
    let mut mutable_slots = Vec::new();
    for li in live_ins {
        if li.ty != RegTy::Int {
            return None;
        }
        if (written_i_mask >> li.slot) & 1 != 0 {
            mutable_i_mask |= 1u32 << li.slot;
            mutable_slots.push(li.slot);
        } else {
            immutable_live_in_i_mask |= 1u32 << li.slot;
        }
    }

    let (idx_slot, ord, lim) = match_counted_cmp(
        view.cmp,
        view.continue_on_true,
        mutable_i_mask,
        immutable_live_in_i_mask,
        &view.header_const_slots,
    )?;

    // Mutable slots besides `idx_slot`: 1 (state only) or 2 (state + acc).
    let mut others = Vec::new();
    for s in mutable_slots {
        if s != idx_slot {
            others.push(s);
        }
    }
    if others.is_empty() || others.len() > 2 {
        return None;
    }

    let candidates: [(u8, Option<u8>); 2] = if others.len() == 1 {
        [(others[0], None), (others[0], None)]
    } else {
        [(others[0], Some(others[1])), (others[1], Some(others[0]))]
    };
    let n_cand = if others.len() == 1 { 1 } else { 2 };

    for &(state_slot, acc_slot) in &candidates[..n_cand] {
        if let Some(plan) = try_analyze_int_mod_recurrence_with(
            &view,
            const_divs,
            written_i_mask,
            &wb_bit_for_i_slot,
            idx_slot,
            ord,
            lim,
            state_slot,
            acc_slot,
        ) {
            return Some(plan);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn try_analyze_int_mod_recurrence_with(
    view: &StraightCountedView<'_>,
    const_divs: &[ConstDiv],
    written_i_mask: u32,
    wb_bit_for_i_slot: &[u32; MAX_SLOTS],
    idx_slot: u8,
    ord: IntOrd,
    lim: IntLimSrc,
    state_slot: u8,
    acc_slot: Option<u8>,
) -> Option<IntModRecurrencePlan> {
    let mut sym = [None::<SymRec>; MAX_SLOTS];
    sym[usize::from(idx_slot)] = Some(SymRec::Idx(0));
    sym[usize::from(state_slot)] = Some(SymRec::StatePre);
    if let Some(a) = acc_slot {
        sym[usize::from(a)] = Some(SymRec::AccPre);
    }

    for &op in view.body_ops {
        let d = usize::from(op.dst);
        let l = usize::from(op.lhs);
        let r = usize::from(op.rhs);
        if op.kind == WOpKind::LoadI {
            if op.dst == idx_slot || op.dst == state_slot || Some(op.dst) == acc_slot {
                return None;
            }
            sym[d] = None;
            continue;
        }
        let next = match op.kind {
            WOpKind::MoveI => sym[l]?,
            WOpKind::AddIC => match sym[l]? {
                SymRec::Idx(delta) => SymRec::Idx(delta.wrapping_add(op.imm as i64)),
                SymRec::StatePre => SymRec::StateAffine {
                    mul: 1,
                    add: op.imm as i64,
                },
                SymRec::StateAffine { mul, add } => SymRec::StateAffine {
                    mul,
                    add: add.wrapping_add(op.imm as i64),
                },
                _ => return None,
            },
            WOpKind::SubIC => match sym[l]? {
                SymRec::Idx(delta) => SymRec::Idx(delta.wrapping_sub(op.imm as i64)),
                SymRec::StatePre => SymRec::StateAffine {
                    mul: 1,
                    add: (op.imm as i64).wrapping_neg(),
                },
                SymRec::StateAffine { mul, add } => SymRec::StateAffine {
                    mul,
                    add: add.wrapping_sub(op.imm as i64),
                },
                _ => return None,
            },
            WOpKind::MulIC => match sym[l]? {
                SymRec::StatePre => SymRec::StateAffine {
                    mul: op.imm as i64,
                    add: 0,
                },
                SymRec::StateAffine { mul, add } => SymRec::StateAffine {
                    mul: mul.wrapping_mul(op.imm as i64),
                    add: add.wrapping_mul(op.imm as i64),
                },
                _ => return None,
            },
            WOpKind::ModConst => {
                let cd = *const_divs.get(r)?;
                match sym[l]? {
                    SymRec::StateAffine { mul, add } => SymRec::StatePost {
                        mul,
                        add,
                        mod_m: cd,
                    },
                    SymRec::StatePre => SymRec::Extracted {
                        extract: StateExtract::Mod(cd),
                        use_updated: false,
                    },
                    SymRec::StatePost { .. } => SymRec::Extracted {
                        extract: StateExtract::Mod(cd),
                        use_updated: true,
                    },
                    _ => return None,
                }
            }
            WOpKind::BAndIC => match sym[l]? {
                SymRec::StatePre => SymRec::Extracted {
                    extract: StateExtract::BitAnd(op.imm as i64),
                    use_updated: false,
                },
                SymRec::StatePost { .. } => SymRec::Extracted {
                    extract: StateExtract::BitAnd(op.imm as i64),
                    use_updated: true,
                },
                _ => return None,
            },
            WOpKind::ShrIC => match sym[l]? {
                SymRec::StatePre => SymRec::Extracted {
                    extract: StateExtract::Shr(op.imm as i64),
                    use_updated: false,
                },
                SymRec::StatePost { .. } => SymRec::Extracted {
                    extract: StateExtract::Shr(op.imm as i64),
                    use_updated: true,
                },
                _ => return None,
            },
            WOpKind::AddII => match (sym[l]?, sym[r]?) {
                (
                    SymRec::AccPre,
                    SymRec::Extracted {
                        extract,
                        use_updated,
                    },
                )
                | (
                    SymRec::Extracted {
                        extract,
                        use_updated,
                    },
                    SymRec::AccPre,
                ) => SymRec::AccPost {
                    extract,
                    sub_acc: false,
                    use_updated,
                },
                (SymRec::AccPre, SymRec::StatePre) | (SymRec::StatePre, SymRec::AccPre) => {
                    SymRec::AccPost {
                        extract: StateExtract::Identity,
                        sub_acc: false,
                        use_updated: false,
                    }
                }
                (SymRec::AccPre, SymRec::StatePost { .. })
                | (SymRec::StatePost { .. }, SymRec::AccPre) => SymRec::AccPost {
                    extract: StateExtract::Identity,
                    sub_acc: false,
                    use_updated: true,
                },
                _ => return None,
            },
            WOpKind::SubII => match (sym[l]?, sym[r]?) {
                (
                    SymRec::AccPre,
                    SymRec::Extracted {
                        extract,
                        use_updated,
                    },
                ) => SymRec::AccPost {
                    extract,
                    sub_acc: true,
                    use_updated,
                },
                (SymRec::AccPre, SymRec::StatePre) => SymRec::AccPost {
                    extract: StateExtract::Identity,
                    sub_acc: true,
                    use_updated: false,
                },
                (SymRec::AccPre, SymRec::StatePost { .. }) => SymRec::AccPost {
                    extract: StateExtract::Identity,
                    sub_acc: true,
                    use_updated: true,
                },
                _ => return None,
            },
            _ => return None,
        };
        sym[d] = Some(next);
    }

    let Some(SymRec::Idx(step)) = sym[usize::from(idx_slot)] else {
        return None;
    };
    if step == 0 {
        return None;
    }
    let Some(SymRec::StatePost { mul, add, mod_m }) = sym[usize::from(state_slot)] else {
        return None;
    };

    let mut main_mask = (1u32 << idx_slot) | (1u32 << state_slot);
    let acc = match acc_slot {
        None => None,
        Some(a) => {
            let Some(SymRec::AccPost {
                extract,
                sub_acc,
                use_updated,
            }) = sym[usize::from(a)]
            else {
                return None;
            };
            main_mask |= 1u32 << a;
            Some((
                a,
                wb_bit_for_i_slot[usize::from(a) & SLOT_MASK],
                extract,
                sub_acc,
                use_updated,
            ))
        }
    };

    let has_extra_writes = (written_i_mask & !main_mask) != 0;
    Some(IntModRecurrencePlan {
        ctrl: IntCountCtrl {
            idx_slot,
            idx_wb_bit: wb_bit_for_i_slot[usize::from(idx_slot) & SLOT_MASK],
            step,
            ord,
            lim,
            is_post_test: view.is_post_test,
            exit_pc: view.exit_pc,
            has_header_ops: view.has_header_ops,
        },
        state_slot,
        state_wb_bit: wb_bit_for_i_slot[usize::from(state_slot) & SLOT_MASK],
        mul,
        add,
        mod_m,
        acc,
        has_extra_writes,
    })
}

// ---------------------------------------------------------------------------
// Execution (side-exit contract: whole iterations only, exact PC, zero
// allocations, zero GC safe points, bounded interrupt latency via BATCH_LIMIT)

/// Executes a cached [`WhileKernel`] for up to [`BATCH_LIMIT`] complete
/// iterations, returning [`ExecOutcome::JumpTo`] on loop exit or
/// [`ExecOutcome::Continue`] on batch end / side exit.
pub(super) fn execute(kernel: &WhileKernel, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    // Validate entry tags of every live-in register in one pass. Any non-primitive
    // side-exits immediately with zero register writes.
    let mut sig = 0u64;
    for (j, &r) in kernel.live_ins.iter().enumerate() {
        let tag: u64 = match ctx.regs[usize::from(r)] {
            Value::Integer(_) => RegTy::Int as u64,
            Value::Float(_) => RegTy::Float as u64,
            Value::Boolean(_) => RegTy::Bool as u64,
            Value::Nil => RegTy::Nil as u64,
            _ => return ExecOutcome::Continue,
        };
        sig |= tag << (2 * j);
    }

    if let Some(plan) = &kernel.primary {
        if plan.live_in_sig == sig {
            return exec_compiled_plan(plan, ctx);
        }
    }
    if let Some(plan) = &kernel.secondary {
        if plan.live_in_sig == sig {
            return exec_compiled_plan(plan, ctx);
        }
    }

    // Slow fallback: compile a stack-local General plan with zero heap allocation.
    let Some(sp) = compile_stack_plan(
        &kernel.raw_blocks,
        &kernel.raw_ops,
        &kernel.live_ins,
        &kernel.written_regs,
        sig,
    ) else {
        return ExecOutcome::Continue;
    };
    exec_stack_plan(&sp, ctx)
}

#[inline(always)]
fn load_live_ins(
    live_in_slots: &[LiveInSlot],
    regs: &[Value; 256],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) {
    for &li in live_in_slots {
        match (li.ty, regs[usize::from(li.reg)]) {
            (RegTy::Int, Value::Integer(v)) => {
                i_slots[usize::from(li.slot) & SLOT_MASK] = v;
            }
            (RegTy::Float, Value::Float(v)) => {
                f_slots[usize::from(li.slot) & SLOT_MASK] = v;
            }
            (RegTy::Bool, Value::Boolean(v)) => {
                b_slots[usize::from(li.slot) & SLOT_MASK] = v;
            }
            (RegTy::Nil, Value::Nil) => {}
            _ => unreachable!("live-in types validated at kernel entry"),
        }
    }
}

#[inline(always)]
fn store_dirty_writebacks(
    writebacks: &[Writeback],
    dirty: u32,
    regs: &mut [Value; 256],
    i_slots: &[i64; MAX_SLOTS],
    f_slots: &[f64; MAX_SLOTS],
    b_slots: &[bool; MAX_SLOTS],
) {
    if dirty == 0 {
        return;
    }
    let mut mask = dirty;
    while mask != 0 {
        let j = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        if let Some(&wb) = writebacks.get(j) {
            regs[usize::from(wb.reg)] = match wb.ty {
                RegTy::Int => Value::Integer(i_slots[usize::from(wb.slot) & SLOT_MASK]),
                RegTy::Float => Value::Float(f_slots[usize::from(wb.slot) & SLOT_MASK]),
                RegTy::Bool => Value::Boolean(b_slots[usize::from(wb.slot) & SLOT_MASK]),
                RegTy::Nil => Value::Nil,
            };
        }
    }
}

fn exec_compiled_plan(plan: &CompiledWhilePlan, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    let mut i_slots = [0i64; MAX_SLOTS];
    let mut f_slots = [0.0f64; MAX_SLOTS];
    let mut b_slots = [false; MAX_SLOTS];
    load_live_ins(
        &plan.live_in_slots,
        ctx.regs,
        &mut i_slots,
        &mut f_slots,
        &mut b_slots,
    );

    let (dirty, exit_pc) = match &plan.body {
        WhilePlanBody::IntCountedAffine {
            plan: affine,
            fallback,
        } => exec_int_counted_affine(affine, fallback, &mut i_slots, &mut f_slots, &mut b_slots),
        WhilePlanBody::IntModRecurrence {
            plan: rec,
            fallback,
        } => exec_int_mod_recurrence(rec, fallback, &mut i_slots, &mut f_slots, &mut b_slots),
        WhilePlanBody::General(cfg) => {
            if cfg.can_fail {
                exec_cfg_fallible(
                    &cfg.blocks,
                    &cfg.ops,
                    &cfg.const_divs,
                    &mut i_slots,
                    &mut f_slots,
                    &mut b_slots,
                    plan.n_i_slots,
                    plan.n_f_slots,
                    plan.n_b_slots,
                )
            } else {
                exec_cfg_infallible(
                    &cfg.blocks,
                    &cfg.ops,
                    &cfg.const_divs,
                    &mut i_slots,
                    &mut f_slots,
                    &mut b_slots,
                )
            }
        }
    };

    store_dirty_writebacks(
        &plan.writebacks,
        dirty,
        ctx.regs,
        &i_slots,
        &f_slots,
        &b_slots,
    );
    match exit_pc {
        Some(pc) => ExecOutcome::JumpTo(pc as usize),
        None => ExecOutcome::Continue,
    }
}

fn exec_stack_plan(sp: &StackWhilePlan, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    let mut i_slots = [0i64; MAX_SLOTS];
    let mut f_slots = [0.0f64; MAX_SLOTS];
    let mut b_slots = [false; MAX_SLOTS];
    load_live_ins(
        &sp.live_in_slots[..sp.n_live_ins],
        ctx.regs,
        &mut i_slots,
        &mut f_slots,
        &mut b_slots,
    );
    let blocks = &sp.blocks[..sp.n_blocks];
    let ops = &sp.ops[..sp.n_ops];
    let const_divs = &sp.const_divs[..sp.n_const_divs];

    let (dirty, exit_pc) = if sp.can_fail {
        exec_cfg_fallible(
            blocks,
            ops,
            const_divs,
            &mut i_slots,
            &mut f_slots,
            &mut b_slots,
            sp.n_i_slots,
            sp.n_f_slots,
            sp.n_b_slots,
        )
    } else {
        exec_cfg_infallible(
            blocks,
            ops,
            const_divs,
            &mut i_slots,
            &mut f_slots,
            &mut b_slots,
        )
    };

    store_dirty_writebacks(
        &sp.writebacks[..sp.n_writebacks],
        dirty,
        ctx.regs,
        &i_slots,
        &f_slots,
        &b_slots,
    );
    match exit_pc {
        Some(pc) => ExecOutcome::JumpTo(pc as usize),
        None => ExecOutcome::Continue,
    }
}

// ---------------------------------------------------------------------------
// Exact no-wrap trip-count calculation for Tier 1 & Tier 2

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountedBatch {
    /// Pre-test failed immediately (0 body iterations; run header ops & exit).
    ExitNow,
    /// Execute `count` iterations (`1 <= count <= BATCH_LIMIT`); if `exits`,
    /// the loop terminates right after iteration `count` at `exit_pc`.
    Run { count: u64, exits: bool },
    /// The very next `idx + step` wraps signed `i64`; delegate to general CFG.
    Fallback,
}

/// Computes the exact number of iterations `1 <= count <= BATCH_LIMIT` that can
/// run without `idx + t * step` wrapping signed `i64`.
fn compute_counted_batch(ctrl: &IntCountCtrl, idx0: i64, lim: i64) -> CountedBatch {
    let step = ctrl.step;
    let no_wrap: u128 = if step > 0 {
        ((i64::MAX as i128) - (idx0 as i128)) as u128 / (step as u128)
    } else {
        ((idx0 as i128) - (i64::MIN as i128)) as u128 / u128::from(step.unsigned_abs())
    };

    if !ctrl.is_post_test {
        if !ctrl.ord.eval(idx0, lim) {
            return CountedBatch::ExitNow;
        }
        if no_wrap == 0 {
            return CountedBatch::Fallback;
        }
        let iters_to_exit: Option<u128> = match (step > 0, ctrl.ord) {
            (true, IntOrd::Lt) => {
                let dist = ((lim as i128) - 1 - (idx0 as i128)) as u128;
                Some(dist / (step as u128) + 1)
            }
            (true, IntOrd::Le) => {
                let dist = ((lim as i128) - (idx0 as i128)) as u128;
                Some(dist / (step as u128) + 1)
            }
            (false, IntOrd::Gt) => {
                let dist = ((idx0 as i128) - ((lim as i128) + 1)) as u128;
                Some(dist / u128::from(step.unsigned_abs()) + 1)
            }
            (false, IntOrd::Ge) => {
                let dist = ((idx0 as i128) - (lim as i128)) as u128;
                Some(dist / u128::from(step.unsigned_abs()) + 1)
            }
            _ => None,
        };
        match iters_to_exit {
            Some(ite) if ite <= no_wrap => {
                if ite <= u128::from(BATCH_LIMIT) {
                    CountedBatch::Run {
                        count: ite as u64,
                        exits: true,
                    }
                } else {
                    CountedBatch::Run {
                        count: BATCH_LIMIT,
                        exits: false,
                    }
                }
            }
            _ => CountedBatch::Run {
                count: no_wrap.min(u128::from(BATCH_LIMIT)) as u64,
                exits: false,
            },
        }
    } else {
        // Post-tested (`repeat ... until`): body runs first, updating `idx1 = idx0 + step`.
        let Some(idx1) = idx0.checked_add(step) else {
            return CountedBatch::Fallback;
        };
        if !ctrl.ord.eval(idx1, lim) {
            return CountedBatch::Run {
                count: 1,
                exits: true,
            };
        }
        let k_first_fail: Option<u128> = match (step > 0, ctrl.ord) {
            (true, IntOrd::Lt) => {
                let dist = ((lim as i128) - 1 - (idx1 as i128)) as u128;
                Some(2 + dist / (step as u128))
            }
            (true, IntOrd::Le) => {
                let dist = ((lim as i128) - (idx1 as i128)) as u128;
                Some(2 + dist / (step as u128))
            }
            (false, IntOrd::Gt) => {
                let dist = ((idx1 as i128) - ((lim as i128) + 1)) as u128;
                Some(2 + dist / u128::from(step.unsigned_abs()))
            }
            (false, IntOrd::Ge) => {
                let dist = ((idx1 as i128) - (lim as i128)) as u128;
                Some(2 + dist / u128::from(step.unsigned_abs()))
            }
            _ => None,
        };
        match k_first_fail {
            Some(kff) if kff <= no_wrap => {
                if kff <= u128::from(BATCH_LIMIT) {
                    CountedBatch::Run {
                        count: kff as u64,
                        exits: true,
                    }
                } else {
                    CountedBatch::Run {
                        count: BATCH_LIMIT,
                        exits: false,
                    }
                }
            }
            _ => CountedBatch::Run {
                count: no_wrap.min(u128::from(BATCH_LIMIT)) as u64,
                exits: false,
            },
        }
    }
}

/// Runs block 0's header ops once (for pre-tested `while` loops that load a
/// constant into a temporary register before evaluating the failing exit test).
#[inline(never)]
fn run_header_block_once(
    fallback: &GeneralCfg,
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> u32 {
    let b0 = fallback.blocks[0];
    let slice = &fallback.ops[usize::from(b0.ops_start)..usize::from(b0.ops_start + b0.ops_len)];
    exec_ops_infallible(slice, &fallback.const_divs, i_slots, f_slots, b_slots);
    b0.write_mask
}

/// Runs the body block once out of line to materialize final temporary register
/// values on the last iteration of a specialized Tier 1 / Tier 2 batch.
#[inline(never)]
fn run_body_block_once(
    fallback: &GeneralCfg,
    is_post_test: bool,
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> u32 {
    let blk = fallback.blocks[usize::from(!is_post_test)];
    let slice = &fallback.ops[usize::from(blk.ops_start)..usize::from(blk.ops_start + blk.ops_len)];
    exec_ops_infallible(slice, &fallback.const_divs, i_slots, f_slots, b_slots);
    blk.write_mask
}

// ---------------------------------------------------------------------------
// Tier 1: O(1) wrapping integer affine reduction

fn exec_int_counted_affine(
    plan: &IntCountedAffinePlan,
    fallback: &GeneralCfg,
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> (u32, Option<u32>) {
    let idx_slot = usize::from(plan.ctrl.idx_slot) & SLOT_MASK;
    let idx0 = i_slots[idx_slot];
    let lim = plan.ctrl.lim.eval(i_slots);

    match compute_counted_batch(&plan.ctrl, idx0, lim) {
        CountedBatch::ExitNow => {
            let dirty = if plan.ctrl.has_header_ops {
                run_header_block_once(fallback, i_slots, f_slots, b_slots)
            } else {
                0
            };
            (dirty, Some(plan.ctrl.exit_pc))
        }
        CountedBatch::Fallback => exec_cfg_infallible(
            &fallback.blocks,
            &fallback.ops,
            &fallback.const_divs,
            i_slots,
            f_slots,
            b_slots,
        ),
        CountedBatch::Run { count, exits } => {
            let n_fast = if plan.has_extra_writes {
                count - 1
            } else {
                count
            };
            let mut dirty = 0u32;
            let mut cur_idx = idx0;
            let step = plan.ctrl.step;

            if n_fast > 0 {
                let tri = if n_fast & 1 == 0 {
                    (n_fast >> 1).wrapping_mul(n_fast.wrapping_sub(1))
                } else {
                    n_fast.wrapping_mul((n_fast.wrapping_sub(1)) >> 1)
                } as i64;
                let n_i = n_fast as i64;
                for acc in &plan.accs {
                    let base_term = acc.c_i.wrapping_mul(cur_idx).wrapping_add(acc.c_0);
                    let delta = n_i
                        .wrapping_mul(base_term)
                        .wrapping_add(acc.c_i.wrapping_mul(step).wrapping_mul(tri));
                    let s = usize::from(acc.slot) & SLOT_MASK;
                    i_slots[s] = i_slots[s].wrapping_add(delta);
                    dirty |= acc.wb_bit;
                }
                cur_idx = cur_idx.wrapping_add(step.wrapping_mul(n_i));
                i_slots[idx_slot] = cur_idx;
                dirty |= plan.ctrl.idx_wb_bit;
            }

            if plan.ctrl.has_header_ops {
                dirty |= run_header_block_once(fallback, i_slots, f_slots, b_slots);
            }
            if plan.has_extra_writes {
                dirty |= run_body_block_once(
                    fallback,
                    plan.ctrl.is_post_test,
                    i_slots,
                    f_slots,
                    b_slots,
                );
            }
            (dirty, exits.then_some(plan.ctrl.exit_pc))
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 2: Counted integer modular linear recurrence in native registers

fn exec_int_mod_recurrence(
    plan: &IntModRecurrencePlan,
    fallback: &GeneralCfg,
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> (u32, Option<u32>) {
    let idx_slot = usize::from(plan.ctrl.idx_slot) & SLOT_MASK;
    let idx0 = i_slots[idx_slot];
    let lim = plan.ctrl.lim.eval(i_slots);

    match compute_counted_batch(&plan.ctrl, idx0, lim) {
        CountedBatch::ExitNow => {
            let dirty = if plan.ctrl.has_header_ops {
                run_header_block_once(fallback, i_slots, f_slots, b_slots)
            } else {
                0
            };
            (dirty, Some(plan.ctrl.exit_pc))
        }
        CountedBatch::Fallback => exec_cfg_infallible(
            &fallback.blocks,
            &fallback.ops,
            &fallback.const_divs,
            i_slots,
            f_slots,
            b_slots,
        ),
        CountedBatch::Run { count, exits } => {
            let n_fast = if plan.has_extra_writes {
                count - 1
            } else {
                count
            };
            let mut dirty = 0u32;

            if n_fast > 0 {
                let state_idx = usize::from(plan.state_slot) & SLOT_MASK;
                let mut x = i_slots[state_idx];
                let mul = plan.mul;
                let add = plan.add;
                let mod_m = plan.mod_m;

                match plan.acc {
                    None => {
                        for _ in 0..n_fast {
                            let p = x.wrapping_mul(mul).wrapping_add(add);
                            x = mod_m.imod_exact(p);
                        }
                    }
                    Some((acc_slot, acc_wb_bit, extract, sub_acc, use_updated)) => {
                        let acc_idx = usize::from(acc_slot) & SLOT_MASK;
                        let mut acc = i_slots[acc_idx];
                        // Specialize outer dispatch on `(mod_m, extract, sub_acc, use_updated)`
                        // so the inner loop has zero enum branches on the hot path.
                        match (mod_m, extract, sub_acc, use_updated) {
                            (
                                ConstDiv::Mersenne { shift, m, limit },
                                StateExtract::Mod(ConstDiv::Pow2 { mask, .. }),
                                false,
                                true,
                            ) => {
                                for _ in 0..n_fast {
                                    let p = x.wrapping_mul(mul).wrapping_add(add);
                                    let u = p as u64;
                                    x = if u < limit {
                                        let s = (u & m) + (u >> shift);
                                        (if s >= m { s - m } else { s }) as i64
                                    } else {
                                        imod(p, m as i64).unwrap_or(0)
                                    };
                                    acc = acc.wrapping_add(x & mask);
                                }
                            }
                            (
                                ConstDiv::Magic { d, magic, shift },
                                StateExtract::Mod(ConstDiv::Pow2 { mask, .. }),
                                false,
                                true,
                            ) => {
                                for _ in 0..n_fast {
                                    let p = x.wrapping_mul(mul).wrapping_add(add);
                                    x = if p >= 0 {
                                        let q = ((u128::from(p as u64) * u128::from(magic))
                                            >> shift)
                                            as i64;
                                        p - q * d
                                    } else {
                                        imod(p, d).unwrap_or(0)
                                    };
                                    acc = acc.wrapping_add(x & mask);
                                }
                            }
                            _ => {
                                for _ in 0..n_fast {
                                    let prev = x;
                                    let p = x.wrapping_mul(mul).wrapping_add(add);
                                    x = mod_m.imod_exact(p);
                                    let src = if use_updated { x } else { prev };
                                    let term = extract.apply(src);
                                    acc = if sub_acc {
                                        acc.wrapping_sub(term)
                                    } else {
                                        acc.wrapping_add(term)
                                    };
                                }
                            }
                        }
                        i_slots[acc_idx] = acc;
                        dirty |= acc_wb_bit;
                    }
                }

                i_slots[state_idx] = x;
                i_slots[idx_slot] = idx0.wrapping_add(plan.ctrl.step.wrapping_mul(n_fast as i64));
                dirty |= plan.state_wb_bit | plan.ctrl.idx_wb_bit;
            }

            if plan.ctrl.has_header_ops {
                dirty |= run_header_block_once(fallback, i_slots, f_slots, b_slots);
            }
            if plan.has_extra_writes {
                dirty |= run_body_block_once(
                    fallback,
                    plan.ctrl.is_post_test,
                    i_slots,
                    f_slots,
                    b_slots,
                );
            }
            (dirty, exits.then_some(plan.ctrl.exit_pc))
        }
    }
}

// ---------------------------------------------------------------------------
// Tier 3: General monomorphic basic-block CFG executor (infallible + fallible)

#[inline(always)]
fn exec_ops_infallible(
    ops: &[WOp],
    const_divs: &[ConstDiv],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) {
    for &op in ops {
        let d = usize::from(op.dst) & SLOT_MASK;
        let l = usize::from(op.lhs) & SLOT_MASK;
        let r = usize::from(op.rhs) & SLOT_MASK;
        match op.kind {
            WOpKind::MoveI => i_slots[d] = i_slots[l],
            WOpKind::LoadI => i_slots[d] = op.imm as i64,
            WOpKind::AddII => i_slots[d] = i_slots[l].wrapping_add(i_slots[r]),
            WOpKind::SubII => i_slots[d] = i_slots[l].wrapping_sub(i_slots[r]),
            WOpKind::MulII => i_slots[d] = i_slots[l].wrapping_mul(i_slots[r]),
            WOpKind::BAndII => i_slots[d] = i_slots[l] & i_slots[r],
            WOpKind::BOrII => i_slots[d] = i_slots[l] | i_slots[r],
            WOpKind::BXorII => i_slots[d] = i_slots[l] ^ i_slots[r],
            WOpKind::ShlII => i_slots[d] = shiftl(i_slots[l], i_slots[r]),
            WOpKind::ShrII => i_slots[d] = shiftr(i_slots[l], i_slots[r]),
            WOpKind::AddIC => i_slots[d] = i_slots[l].wrapping_add(op.imm as i64),
            WOpKind::SubIC => i_slots[d] = i_slots[l].wrapping_sub(op.imm as i64),
            WOpKind::MulIC => i_slots[d] = i_slots[l].wrapping_mul(op.imm as i64),
            WOpKind::IDivConst => {
                if let Some(&cd) = const_divs.get(usize::from(op.rhs)) {
                    i_slots[d] = cd.idiv_exact(i_slots[l]);
                }
            }
            WOpKind::ModConst => {
                if let Some(&cd) = const_divs.get(usize::from(op.rhs)) {
                    i_slots[d] = cd.imod_exact(i_slots[l]);
                }
            }
            WOpKind::BAndIC => i_slots[d] = i_slots[l] & (op.imm as i64),
            WOpKind::BOrIC => i_slots[d] = i_slots[l] | (op.imm as i64),
            WOpKind::BXorIC => i_slots[d] = i_slots[l] ^ (op.imm as i64),
            WOpKind::ShlIC => i_slots[d] = shiftl(i_slots[l], op.imm as i64),
            WOpKind::ShrIC => i_slots[d] = shiftr(i_slots[l], op.imm as i64),
            WOpKind::ShlCI => i_slots[d] = shiftl(op.imm as i64, i_slots[l]),
            WOpKind::UnmI => i_slots[d] = i_slots[l].wrapping_neg(),
            WOpKind::BNotI => i_slots[d] = !i_slots[l],
            WOpKind::MoveF => f_slots[d] = f_slots[l],
            WOpKind::LoadF => f_slots[d] = f64::from_bits(op.imm),
            WOpKind::I2F => f_slots[d] = i_slots[l] as f64,
            WOpKind::AddFF => f_slots[d] = f_slots[l] + f_slots[r],
            WOpKind::SubFF => f_slots[d] = f_slots[l] - f_slots[r],
            WOpKind::MulFF => f_slots[d] = f_slots[l] * f_slots[r],
            WOpKind::DivFF => f_slots[d] = f_slots[l] / f_slots[r],
            WOpKind::IDivFF => f_slots[d] = floor(f_slots[l] / f_slots[r]),
            WOpKind::ModFF => f_slots[d] = fmod(f_slots[l], f_slots[r]),
            WOpKind::PowFF => f_slots[d] = pow(f_slots[l], f_slots[r]),
            WOpKind::AddFC => f_slots[d] = f_slots[l] + f64::from_bits(op.imm),
            WOpKind::SubFC => f_slots[d] = f_slots[l] - f64::from_bits(op.imm),
            WOpKind::MulFC => f_slots[d] = f_slots[l] * f64::from_bits(op.imm),
            WOpKind::DivFC => f_slots[d] = f_slots[l] / f64::from_bits(op.imm),
            WOpKind::IDivFC => f_slots[d] = floor(f_slots[l] / f64::from_bits(op.imm)),
            WOpKind::ModFC => f_slots[d] = fmod(f_slots[l], f64::from_bits(op.imm)),
            WOpKind::PowFC => f_slots[d] = pow(f_slots[l], f64::from_bits(op.imm)),
            WOpKind::UnmF => f_slots[d] = -f_slots[l],
            WOpKind::MoveB => b_slots[d] = b_slots[l],
            WOpKind::LoadB => b_slots[d] = op.imm != 0,
            WOpKind::NotB => b_slots[d] = !b_slots[l],
            WOpKind::IDivII | WOpKind::ModII | WOpKind::F2IExact | WOpKind::FailDivZero => {
                unreachable!("fallible op in infallible plan")
            }
        }
    }
}

#[inline(always)]
fn exec_ops_fallible(
    ops: &[WOp],
    const_divs: &[ConstDiv],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> bool {
    for &op in ops {
        let d = usize::from(op.dst) & SLOT_MASK;
        let l = usize::from(op.lhs) & SLOT_MASK;
        let r = usize::from(op.rhs) & SLOT_MASK;
        match op.kind {
            WOpKind::MoveI => i_slots[d] = i_slots[l],
            WOpKind::LoadI => i_slots[d] = op.imm as i64,
            WOpKind::AddII => i_slots[d] = i_slots[l].wrapping_add(i_slots[r]),
            WOpKind::SubII => i_slots[d] = i_slots[l].wrapping_sub(i_slots[r]),
            WOpKind::MulII => i_slots[d] = i_slots[l].wrapping_mul(i_slots[r]),
            WOpKind::IDivII => match idiv(i_slots[l], i_slots[r]) {
                Some(v) => i_slots[d] = v,
                None => return false,
            },
            WOpKind::ModII => match imod(i_slots[l], i_slots[r]) {
                Some(v) => i_slots[d] = v,
                None => return false,
            },
            WOpKind::BAndII => i_slots[d] = i_slots[l] & i_slots[r],
            WOpKind::BOrII => i_slots[d] = i_slots[l] | i_slots[r],
            WOpKind::BXorII => i_slots[d] = i_slots[l] ^ i_slots[r],
            WOpKind::ShlII => i_slots[d] = shiftl(i_slots[l], i_slots[r]),
            WOpKind::ShrII => i_slots[d] = shiftr(i_slots[l], i_slots[r]),
            WOpKind::AddIC => i_slots[d] = i_slots[l].wrapping_add(op.imm as i64),
            WOpKind::SubIC => i_slots[d] = i_slots[l].wrapping_sub(op.imm as i64),
            WOpKind::MulIC => i_slots[d] = i_slots[l].wrapping_mul(op.imm as i64),
            WOpKind::IDivConst => {
                if let Some(&cd) = const_divs.get(usize::from(op.rhs)) {
                    i_slots[d] = cd.idiv_exact(i_slots[l]);
                }
            }
            WOpKind::ModConst => {
                if let Some(&cd) = const_divs.get(usize::from(op.rhs)) {
                    i_slots[d] = cd.imod_exact(i_slots[l]);
                }
            }
            WOpKind::FailDivZero => return false,
            WOpKind::BAndIC => i_slots[d] = i_slots[l] & (op.imm as i64),
            WOpKind::BOrIC => i_slots[d] = i_slots[l] | (op.imm as i64),
            WOpKind::BXorIC => i_slots[d] = i_slots[l] ^ (op.imm as i64),
            WOpKind::ShlIC => i_slots[d] = shiftl(i_slots[l], op.imm as i64),
            WOpKind::ShrIC => i_slots[d] = shiftr(i_slots[l], op.imm as i64),
            WOpKind::ShlCI => i_slots[d] = shiftl(op.imm as i64, i_slots[l]),
            WOpKind::UnmI => i_slots[d] = i_slots[l].wrapping_neg(),
            WOpKind::BNotI => i_slots[d] = !i_slots[l],
            WOpKind::F2IExact => match float_to_int(f_slots[l], F2I::Exact) {
                Some(v) => i_slots[d] = v,
                None => return false,
            },
            WOpKind::MoveF => f_slots[d] = f_slots[l],
            WOpKind::LoadF => f_slots[d] = f64::from_bits(op.imm),
            WOpKind::I2F => f_slots[d] = i_slots[l] as f64,
            WOpKind::AddFF => f_slots[d] = f_slots[l] + f_slots[r],
            WOpKind::SubFF => f_slots[d] = f_slots[l] - f_slots[r],
            WOpKind::MulFF => f_slots[d] = f_slots[l] * f_slots[r],
            WOpKind::DivFF => f_slots[d] = f_slots[l] / f_slots[r],
            WOpKind::IDivFF => f_slots[d] = floor(f_slots[l] / f_slots[r]),
            WOpKind::ModFF => f_slots[d] = fmod(f_slots[l], f_slots[r]),
            WOpKind::PowFF => f_slots[d] = pow(f_slots[l], f_slots[r]),
            WOpKind::AddFC => f_slots[d] = f_slots[l] + f64::from_bits(op.imm),
            WOpKind::SubFC => f_slots[d] = f_slots[l] - f64::from_bits(op.imm),
            WOpKind::MulFC => f_slots[d] = f_slots[l] * f64::from_bits(op.imm),
            WOpKind::DivFC => f_slots[d] = f_slots[l] / f64::from_bits(op.imm),
            WOpKind::IDivFC => f_slots[d] = floor(f_slots[l] / f64::from_bits(op.imm)),
            WOpKind::ModFC => f_slots[d] = fmod(f_slots[l], f64::from_bits(op.imm)),
            WOpKind::PowFC => f_slots[d] = pow(f_slots[l], f64::from_bits(op.imm)),
            WOpKind::UnmF => f_slots[d] = -f_slots[l],
            WOpKind::MoveB => b_slots[d] = b_slots[l],
            WOpKind::LoadB => b_slots[d] = op.imm != 0,
            WOpKind::NotB => b_slots[d] = !b_slots[l],
        }
    }
    true
}

fn exec_cfg_infallible(
    blocks: &[CompiledBlock],
    ops: &[WOp],
    const_divs: &[ConstDiv],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
) -> (u32, Option<u32>) {
    let mut dirty = 0u32;
    let mut backedges = 0u64;
    let mut cur = 0usize;

    loop {
        let blk = blocks[cur];
        let slice = &ops[usize::from(blk.ops_start)..usize::from(blk.ops_start + blk.ops_len)];
        exec_ops_infallible(slice, const_divs, i_slots, f_slots, b_slots);
        dirty |= blk.write_mask;

        let target = match blk.term {
            BlockTerm::Jump(t) => t,
            BlockTerm::Cond {
                cmp,
                if_true,
                if_false,
            } => {
                if cmp.eval(i_slots, f_slots, b_slots) {
                    if_true
                } else {
                    if_false
                }
            }
        };

        match target {
            Target::Block(next) => cur = usize::from(next),
            Target::Backedge => {
                backedges += 1;
                if backedges >= BATCH_LIMIT {
                    return (dirty, None);
                }
                cur = 0;
            }
            Target::Exit(pc) => return (dirty, Some(pc)),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_cfg_fallible(
    blocks: &[CompiledBlock],
    ops: &[WOp],
    const_divs: &[ConstDiv],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    b_slots: &mut [bool; MAX_SLOTS],
    n_i: u8,
    n_f: u8,
    n_b: u8,
) -> (u32, Option<u32>) {
    let ni = usize::from(n_i).min(MAX_SLOTS);
    let nf = usize::from(n_f).min(MAX_SLOTS);
    let nb = usize::from(n_b).min(MAX_SLOTS);
    let mut snap_i = [0i64; MAX_SLOTS];
    let mut snap_f = [0.0f64; MAX_SLOTS];
    let mut snap_b = [false; MAX_SLOTS];

    let mut dirty = 0u32;
    let mut backedges = 0u64;

    loop {
        // Snapshot at `loop_start` so any mid-iteration failure rolls back the
        // entire faulting iteration cleanly.
        snap_i[..ni].copy_from_slice(&i_slots[..ni]);
        snap_f[..nf].copy_from_slice(&f_slots[..nf]);
        snap_b[..nb].copy_from_slice(&b_slots[..nb]);
        let snap_dirty = dirty;

        let mut cur = 0usize;
        loop {
            let blk = blocks[cur];
            let slice = &ops[usize::from(blk.ops_start)..usize::from(blk.ops_start + blk.ops_len)];
            if !exec_ops_fallible(slice, const_divs, i_slots, f_slots, b_slots) {
                // Roll back the faulting iteration and resume at `loop_start`.
                i_slots[..ni].copy_from_slice(&snap_i[..ni]);
                f_slots[..nf].copy_from_slice(&snap_f[..nf]);
                b_slots[..nb].copy_from_slice(&snap_b[..nb]);
                return (snap_dirty, None);
            }
            dirty |= blk.write_mask;

            let target = match blk.term {
                BlockTerm::Jump(t) => t,
                BlockTerm::Cond {
                    cmp,
                    if_true,
                    if_false,
                } => {
                    if cmp.eval(i_slots, f_slots, b_slots) {
                        if_true
                    } else {
                        if_false
                    }
                }
            };

            match target {
                Target::Block(next) => cur = usize::from(next),
                Target::Backedge => {
                    backedges += 1;
                    if backedges >= BATCH_LIMIT {
                        return (dirty, None);
                    }
                    break;
                }
                Target::Exit(pc) => return (dirty, Some(pc)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "compiler")]
    use crate::atomics::AtomicBool;
    #[cfg(feature = "compiler")]
    use crate::compile::compile;
    #[cfg(feature = "compiler")]
    use crate::compile::opcodes::{OFFSET_SJ, create_abck, create_sj};
    #[cfg(feature = "compiler")]
    use crate::compile::proto::Constant;
    #[cfg(feature = "compiler")]
    use crate::heap::Heap;
    #[cfg(feature = "compiler")]
    use crate::lex::Lexer;
    #[cfg(feature = "compiler")]
    use crate::parse::parse;
    #[cfg(feature = "compiler")]
    use crate::value::ProtoData;

    #[cfg(feature = "compiler")]
    fn compile_chunk(src: &str) -> ProtoData {
        let block = parse(Lexer::new(src.as_bytes(), b"=test")).expect("parse");
        let proto = compile(&block, b"=test").expect("compile");
        let constants = proto
            .constants
            .iter()
            .map(|c| match c {
                Constant::Nil => Value::Nil,
                Constant::Bool(b) => Value::Boolean(*b),
                Constant::Int(n) => Value::Integer(*n),
                Constant::Float(f) => Value::Float(*f),
                Constant::Str(_) => Value::Nil,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        ProtoData::new(proto, constants, Box::new([]), Box::new([]))
    }

    /// Finds the first backward `OP_JMP` in `code` and builds a [`RecognizeCtx`] for it.
    #[cfg(feature = "compiler")]
    fn first_jump_ctx(data: &ProtoData) -> RecognizeCtx<'_> {
        let code = &data.proto.code[..];
        for (idx, &ins) in code.iter().enumerate() {
            if get_opcode(ins) == OpCode::Jmp {
                let sj = arg_sj(ins);
                if sj < 0 {
                    let backedge_pc = idx + 1;
                    let loop_start = backedge_pc.checked_add_signed(sj as isize).unwrap();
                    return RecognizeCtx {
                        kind: BackedgeKind::Jump,
                        code,
                        constants: &data.constants,
                        backedge_pc,
                        loop_start,
                        instr: ins,
                    };
                }
            }
        }
        panic!("no backward JMP found in bytecode");
    }

    #[test]
    fn const_div_matches_lua_idiv_and_imod_across_all_variants() {
        assert!(ConstDiv::new(0).is_none());
        let divisors = [
            1i64,
            2,
            3,
            4,
            5,
            7,
            11,
            16,
            97,
            256,
            10007,
            (1 << 20) - 1,
            (1 << 31) - 1,
            1_000_000_007,
            1 << 62,
            i64::MAX,
            -1,
            -2,
            -3,
            -7,
            i64::MIN,
        ];
        let mut dividends = alloc::vec![
            0i64,
            1,
            -1,
            2,
            -2,
            3,
            -3,
            255,
            256,
            257,
            -255,
            -256,
            -257,
            (1 << 31) - 2,
            (1 << 31) - 1,
            1 << 31,
            ((1i64 << 31) - 1) * 16807,
            ((1i64 << 31) - 1) * ((1i64 << 31) - 1),
            i64::MAX - 2,
            i64::MAX - 1,
            i64::MAX,
            i64::MIN + 2,
            i64::MIN + 1,
            i64::MIN,
        ];
        // Add boundaries around each divisor.
        for &d in &divisors {
            for delta in [-2i64, -1, 0, 1, 2] {
                dividends.push(d.wrapping_add(delta));
                dividends.push(d.wrapping_neg().wrapping_add(delta));
            }
        }
        for &d in &divisors {
            let cd = ConstDiv::new(d).expect("non-zero");
            for &a in &dividends {
                assert_eq!(
                    cd.imod_exact(a),
                    imod(a, d).unwrap(),
                    "imod mismatch for {a} % {d} ({cd:?})"
                );
                assert_eq!(
                    cd.idiv_exact(a),
                    idiv(a, d).unwrap(),
                    "idiv mismatch for {a} // {d} ({cd:?})"
                );
            }
        }
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn recognizes_tier1_tier2_tier3_and_rejects_unsupported_shapes() {
        // Tier 1: while_loop.lua shape -> IntCountedAffine
        let d_while = compile_chunk(
            "local i, n, s = 1, 10000, 0\nwhile i <= n do s = s + i; i = i + 1 end\nreturn s",
        );
        let LoopKernel::While(k_while) = recognize(&first_jump_ctx(&d_while)).expect("while")
        else {
            panic!("expected While kernel");
        };
        assert!(matches!(
            k_while.primary.as_ref().map(|p| &p.body),
            Some(WhilePlanBody::IntCountedAffine { .. })
        ));

        // Tier 2: repeat_loop.lua shape -> IntModRecurrence
        let d_repeat = compile_chunk(
            "local x, s, i, n = 1, 0, 0, 6000\nrepeat x = (x * 16807) % 2147483647; s = s + (x % 256); i = i + 1 until i >= n\nreturn s, x",
        );
        let LoopKernel::While(k_repeat) = recognize(&first_jump_ctx(&d_repeat)).expect("repeat")
        else {
            panic!("expected While kernel");
        };
        assert!(matches!(
            k_repeat.primary.as_ref().map(|p| &p.body),
            Some(WhilePlanBody::IntModRecurrence { .. })
        ));

        // Tier 3: bench/loops.lua second loop (multi-branch jump-threaded while) -> General
        let d_loops2 = compile_chunk(
            "local w, i = 0, 0\nwhile i < 5000 do i = i + 1; if i % 3 == 0 then w = w + 1 elseif i % 5 == 0 then w = w - 1 end end\nreturn w",
        );
        let LoopKernel::While(k_loops2) = recognize(&first_jump_ctx(&d_loops2)).expect("loops2")
        else {
            panic!("expected While kernel");
        };
        assert!(matches!(
            k_loops2.primary.as_ref().map(|p| &p.body),
            Some(WhilePlanBody::General(_))
        ));

        // Reject: call in condition
        let d_call = compile_chunk("local function f() return false end\nwhile f() do end");
        assert!(recognize(&first_jump_ctx(&d_call)).is_none());

        // Reject: reachable CLOSE (captured local in repeat)
        let d_close = compile_chunk(
            "local i, f = 0, nil\nrepeat local x = i; if i == 5 then f = function() return x end end; i = i + 1 until x >= 100",
        );
        assert!(recognize(&first_jump_ctx(&d_close)).is_none());

        // Reject: multi-entry loop (external JMP into middle of loop)
        let jmp_into_mid = create_sj(OpCode::Jmp, (OFFSET_SJ + 2) as u32, 0);
        let exit_jmp = create_sj(OpCode::Jmp, (OFFSET_SJ + 2) as u32, 0);
        let back_jmp = create_sj(OpCode::Jmp, (OFFSET_SJ - 4) as u32, 0);
        let multi_entry = [
            jmp_into_mid,                             // 0: jumps to 3 (interior!)
            create_abck(OpCode::Lt, 0, 1, 0, 0),      // 1: loop_start
            exit_jmp,                                 // 2: exit to 5
            create_abck(OpCode::Move, 0, 0, 0, 0),    // 3: interior target
            back_jmp,                                 // 4: back to 1
            create_abck(OpCode::Return0, 0, 0, 0, 0), // 5: exit
        ];
        let ctx_multi = RecognizeCtx {
            kind: BackedgeKind::Jump,
            code: &multi_entry,
            constants: &[],
            backedge_pc: 5,
            loop_start: 1,
            instr: back_jmp,
        };
        assert!(recognize(&ctx_multi).is_none());

        // Reject: pure infinite loop with no exit
        let inf_jmp = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let inf_code = [create_abck(OpCode::Move, 0, 0, 0, 0), inf_jmp];
        let ctx_inf = RecognizeCtx {
            kind: BackedgeKind::Jump,
            code: &inf_code,
            constants: &[],
            backedge_pc: 2,
            loop_start: 0,
            instr: inf_jmp,
        };
        assert!(recognize(&ctx_inf).is_none());

        // Reject: nested inner backedge inside outer loop
        let inner_back = create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0);
        let outer_exit = create_sj(OpCode::Jmp, (OFFSET_SJ + 3) as u32, 0);
        let outer_back = create_sj(OpCode::Jmp, (OFFSET_SJ - 5) as u32, 0);
        let nested_code = [
            create_abck(OpCode::Lt, 0, 1, 0, 0),      // 0: outer loop_start
            outer_exit,                               // 1: exit to 5
            create_abck(OpCode::Lt, 2, 3, 0, 0),      // 2: inner loop_start
            inner_back,                               // 3: inner backedge to 2 (!= 0)
            outer_back,                               // 4: outer backedge to 0
            create_abck(OpCode::Return0, 0, 0, 0, 0), // 5: exit
        ];
        let ctx_outer = RecognizeCtx {
            kind: BackedgeKind::Jump,
            code: &nested_code,
            constants: &[],
            backedge_pc: 5,
            loop_start: 0,
            instr: outer_back,
        };
        assert!(recognize(&ctx_outer).is_none());
    }

    #[cfg(feature = "compiler")]
    #[test]
    fn side_exit_commits_whole_iterations_and_exact_pc_without_allocating() {
        // Loop with mid-batch integer division by zero:
        // local i, s = ...; while i <= 10000 do local d = 50 - i; s = s + (1000 // d); i = i + 1 end
        let data = compile_chunk(
            "local i, s = 1, 0\nwhile i <= 10000 do\n  local d = 50 - i\n  s = s + (1000 // d)\n  i = i + 1\nend\nreturn i, s",
        );
        let rctx = first_jump_ctx(&data);
        let kernel = recognize(&rctx).expect("should recognize fallible while loop");

        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Integer(1); // i
        regs[1] = Value::Integer(0); // s
        let before_bytes = heap.total_bytes();

        // Interrupt set -> returns Continue with zero mutations.
        interrupt.store(true, core::sync::atomic::Ordering::Relaxed);
        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &data.constants,
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(
            super::super::execute_kernel(&kernel, &mut ectx),
            ExecOutcome::Continue
        );
        assert!(matches!(regs[0], Value::Integer(1)));
        assert!(matches!(regs[1], Value::Integer(0)));
        assert_eq!(heap.total_bytes(), before_bytes);

        // Clear interrupt -> commits i = 1..=49 and rolls back i = 50 cleanly at loop_start!
        interrupt.store(false, core::sync::atomic::Ordering::Relaxed);
        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &data.constants,
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(
            super::super::execute_kernel(&kernel, &mut ectx),
            ExecOutcome::Continue
        );
        assert_eq!(heap.total_bytes(), before_bytes);
        let expected_s: i64 = (1..50).map(|i| 1000 / (50 - i)).sum();
        assert!(matches!(regs[0], Value::Integer(50)));
        assert!(matches!(regs[1], Value::Integer(v) if v == expected_s));
    }

    #[test]
    fn cmp_op_matches_lua55_int_float_and_nan() {
        let mut i_slots = [0i64; MAX_SLOTS];
        let mut f_slots = [0.0f64; MAX_SLOTS];
        let b_slots = [false; MAX_SLOTS];

        let big = 1i64 << 53;
        let ints = [i64::MIN, -(big + 1), -big, -1, 0, 1, big, big + 1, i64::MAX];
        let floats = [
            f64::NEG_INFINITY,
            -9_223_372_036_854_775_808.0,
            -(big as f64),
            -1.5,
            -0.0,
            0.0,
            1.5,
            big as f64,
            9_223_372_036_854_775_808.0,
            f64::INFINITY,
            f64::NAN,
        ];

        for &iv in &ints {
            i_slots[0] = iv;
            for &fv in &floats {
                f_slots[0] = fv;
                assert_eq!(
                    CmpOp::LtIF(0, 0).eval(&i_slots, &f_slots, &b_slots),
                    num_lt(Number::Int(iv), Number::Float(fv)),
                    "LtIF({iv}, {fv})"
                );
                assert_eq!(
                    CmpOp::LeIF(0, 0).eval(&i_slots, &f_slots, &b_slots),
                    num_le(Number::Int(iv), Number::Float(fv)),
                    "LeIF({iv}, {fv})"
                );
                assert_eq!(
                    CmpOp::LtFI(0, 0).eval(&i_slots, &f_slots, &b_slots),
                    num_lt(Number::Float(fv), Number::Int(iv)),
                    "LtFI({fv}, {iv})"
                );
                assert_eq!(
                    CmpOp::LeFI(0, 0).eval(&i_slots, &f_slots, &b_slots),
                    num_le(Number::Float(fv), Number::Int(iv)),
                    "LeFI({fv}, {iv})"
                );
                assert_eq!(
                    CmpOp::EqIF(0, 0).eval(&i_slots, &f_slots, &b_slots),
                    num_eq(Number::Int(iv), Number::Float(fv)),
                    "EqIF({iv}, {fv})"
                );
                assert_eq!(
                    CmpOp::EqFIConst(0, iv).eval(&i_slots, &f_slots, &b_slots),
                    num_eq(Number::Float(fv), Number::Int(iv)),
                    "EqFIConst({fv}, {iv})"
                );
            }
        }
    }
}
