//! Recognizer and executor for numeric `for` integer and float arithmetic loops (#127).
//!
//! Accepts straight-line numeric `for` bodies (`BackedgeKind::ForInt` and
//! `BackedgeKind::ForFloat`) built from `MOVE`, `LOADI`, `LOADF`, `LOADK`
//! (numeric constants), `ADD`, `SUB`, `MUL`, `DIV`, `IDIV`, `MOD`, `POW`,
//! `UNM`, the `*I`/`*K` forms, the bitwise ops (`BAND`, `BOR`, `BXOR`, `SHL`,
//! `SHR`, `BNOT`, `BANDK`, `BORK`, `BXORK`, `SHLI`, `SHRI`), and their
//! `MMBIN`/`MMBINI`/`MMBINK` companions.
//!
//! Semantics match `luaV_execute`, `luaO_rawarith`, `luaV_idiv`, `luaV_mod`,
//! `luaV_modf`, `luaV_shiftl`, `luai_numpow`, `luai_numidiv`, `forlimit` and
//! `floatforloop` in Lua 5.5.1 (`lvm.c` / `lobject.c`), reusing the helpers in
//! [`crate::number`].
//!
//! # Execution tiers
//!
//! At recognition time (`HOT_THRESHOLD`), the bytecode body is decoded once
//! into [`RawOp`]s (with constants unboxed into plain `i64`/`u64` bits so the
//! kernel holds no GC values or handles) and flow-sensitively compiled into up
//! to two pre-typed [`CompiledPlan`]s over compact unboxed `i64`/`f64` slot
//! arrays:
//!
//! 1. **Integer affine closed form (`PlanBody::IntAffine`)** — exact wrapping
//!    `Z / 2^64 Z` closed form for arbitrary straight-line integer linear
//!    accumulations over the loop index, executing `batch - 1` iterations in
//!    O(1) plus 1 general iteration when non-accumulator temporaries exist.
//! 2. **Float affine accumulation (`PlanBody::FloatAffine`)** — exact-dyadic
//!    O(1) path when every intermediate IEEE 754 operation in the batch is
//!    dynamically proven to have zero rounding error (bit-identical to
//!    sequential `f64`), falling back to a tight native sequential `f64` loop
//!    with no reassociation and no FMA contraction.
//! 3. **Float rational/series accumulation (`PlanBody::FloatRational`)** —
//!    4×-unrolled division pipeline with strictly left-to-right sequential
//!    IEEE 754 accumulation (no reassociation, no FMA).
//! 4. **General unboxed register IR (`PlanBody::General`)** — compact 16-byte
//!    monomorphic [`TypedOp`]s over `[i64; 32]` / `[f64; 32]` slot arrays, with
//!    an infallible fast loop and a snapshot-rollback fallible loop for
//!    integer `//`/`%` by zero and float-to-integer conversion failures.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;

use crate::compile::opcodes::{OpCode, arg_a, arg_b, arg_bx, arg_c, arg_sbx, arg_sc, get_opcode};
use crate::number::{F2I, float_to_int, floor, fmod, idiv, imod, pow, shiftl, shiftr};
use crate::value::Value;

use super::{BATCH_LIMIT, BackedgeKind, ExecCtx, ExecOutcome, LoopKernel, RecognizeCtx};

/// Maximum number of decoded arithmetic instructions in a recognized loop body
/// (excluding `MMBIN*` companions).
const MAX_BODY_OPS: usize = 64;

/// Maximum number of typed IR instructions emitted for a loop body (including
/// `I2F` / `F2IExact` conversions).
const MAX_TYPED_OPS: usize = 128;

/// Number of unboxed `i64` and `f64` scratch slots available to a compiled plan.
/// Must be a power of two so `slot & SLOT_MASK` elides bounds checks safely.
const MAX_SLOTS: usize = 32;
const SLOT_MASK: usize = MAX_SLOTS - 1;

/// Exact IEEE 754 `f64` bit pattern wrapper so kernel descriptors derive
/// `PartialEq` and `Eq` and preserve `-0.0` and NaN payloads verbatim.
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

/// Runtime numeric subtype of a register slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum RegTy {
    Int = 0,
    Float = 1,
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

/// One decoded, untyped straight-line operation from a numeric `for` body.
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
    /// `OP_SHLI`: `R[dst] = lhs << R[rhs]` (`sC << R[B]`).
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

/// Compact monomorphic register-IR opcode operating on unboxed `[i64; 32]` and
/// `[f64; 32]` scratch arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum TypedOpKind {
    // Integer-producing ops (write to `i_slots[dst]`)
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
    IDivIC,
    ModIC,
    BAndIC,
    BOrIC,
    BXorIC,
    ShlIC,
    ShrIC,
    ShlCI,
    UnmI,
    BNotI,
    F2IExact,
    // Float-producing ops (write to `f_slots[dst]`)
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
}

/// One 16-byte monomorphic operation in a [`CompiledPlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TypedOp {
    kind: TypedOpKind,
    dst: u8,
    lhs: u8,
    rhs: u8,
    imm: u64,
}

impl TypedOp {
    #[inline(always)]
    const fn rr(kind: TypedOpKind, dst: u8, lhs: u8, rhs: u8) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs,
            imm: 0,
        }
    }

    #[inline(always)]
    const fn unary(kind: TypedOpKind, dst: u8, src: u8) -> Self {
        Self {
            kind,
            dst,
            lhs: src,
            rhs: 0,
            imm: 0,
        }
    }

    #[inline(always)]
    const fn ri(kind: TypedOpKind, dst: u8, lhs: u8, val: i64) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs: 0,
            imm: val as u64,
        }
    }

    #[inline(always)]
    const fn rf(kind: TypedOpKind, dst: u8, lhs: u8, val: FloatBits) -> Self {
        Self {
            kind,
            dst,
            lhs,
            rhs: 0,
            imm: val.0,
        }
    }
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

/// One integer affine accumulator `i_slots[slot] += c_i * idx + c_0` (wrapping mod 2^64).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntAffineAcc {
    slot: u8,
    c_i: i64,
    c_0: i64,
}

/// Closed-form integer affine reduction plan.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IntAffinePlan {
    accs: Box<[IntAffineAcc]>,
    has_extra_writes: bool,
}

/// Source of a loop-invariant `f64` operand in specialized float kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatSrc {
    Const(FloatBits),
    FSlot(u8),
    ISlot(u8),
}

impl FloatSrc {
    #[inline(always)]
    fn eval(self, i_slots: &[i64; MAX_SLOTS], f_slots: &[f64; MAX_SLOTS]) -> f64 {
        match self {
            Self::Const(bits) => bits.get(),
            Self::FSlot(s) => f_slots[usize::from(s) & SLOT_MASK],
            Self::ISlot(s) => i_slots[usize::from(s) & SLOT_MASK] as f64,
        }
    }
}

/// Specialized float affine accumulation `s = s +/- ((idx * a) +/- b)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FloatAffinePlan {
    acc_slot: u8,
    mul_a: Option<FloatSrc>,
    add_b: Option<(FloatSrc, bool)>,
    sub_acc: bool,
    has_extra_writes: bool,
}

/// Specialized float rational/series accumulation `s = s +/- num / ((idx * a) +/- b)`
/// with optional alternating `num = -num`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FloatRationalPlan {
    acc_slot: u8,
    num_src: FloatSrc,
    flip_num_slot: Option<u8>,
    mul_a: Option<FloatSrc>,
    add_b: Option<(FloatSrc, bool)>,
    sub_acc: bool,
    has_extra_writes: bool,
}

/// Specialized or general execution body for a [`CompiledPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum PlanBody {
    IntAffine {
        affine: IntAffinePlan,
        fallback_ops: Box<[TypedOp]>,
    },
    FloatAffine {
        affine: FloatAffinePlan,
        fallback_ops: Box<[TypedOp]>,
    },
    FloatRational {
        rat: FloatRationalPlan,
        fallback_ops: Box<[TypedOp]>,
    },
    General {
        ops: Box<[TypedOp]>,
        can_fail: bool,
    },
}

impl PlanBody {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::IntAffine {
                affine,
                fallback_ops,
            } => {
                affine.accs.len() * size_of::<IntAffineAcc>()
                    + fallback_ops.len() * size_of::<TypedOp>()
            }
            Self::FloatAffine { fallback_ops, .. } | Self::FloatRational { fallback_ops, .. } => {
                fallback_ops.len() * size_of::<TypedOp>()
            }
            Self::General { ops, .. } => ops.len() * size_of::<TypedOp>(),
        }
    }
}

/// A flow-sensitively typed execution plan for one live-in type signature.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompiledPlan {
    /// Bitmask over `ArithKernel::live_ins`: bit `j` is `1` for `Float`, `0` for `Int`.
    live_in_is_float: u32,
    live_in_slots: Box<[LiveInSlot]>,
    writebacks: Box<[Writeback]>,
    n_i_slots: u8,
    n_f_slots: u8,
    body: PlanBody,
}

impl CompiledPlan {
    fn heap_bytes(&self) -> usize {
        self.live_in_slots.len() * size_of::<LiveInSlot>()
            + self.writebacks.len() * size_of::<Writeback>()
            + self.body.heap_bytes()
    }
}

/// Cached kernel for a recognized straight-line arithmetic numeric `for` loop.
///
/// Holds no GC handles or [`Value`]s; all constants are unboxed at recognition
/// time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArithKernel {
    base: u8,
    is_float_loop: bool,
    raw_ops: Box<[RawOp]>,
    live_ins: Box<[u8]>,
    written_regs: Box<[u8]>,
    primary: Option<CompiledPlan>,
    secondary: Option<CompiledPlan>,
}

impl ArithKernel {
    /// Bytes owned on the Rust heap outside `ArithKernel` itself, for
    /// `ProtoData::heap_bytes` accounting.
    pub(super) fn heap_bytes(&self) -> usize {
        self.raw_ops.len() * size_of::<RawOp>()
            + self.live_ins.len() * size_of::<u8>()
            + self.written_regs.len() * size_of::<u8>()
            + self.primary.as_ref().map_or(0, CompiledPlan::heap_bytes)
            + self.secondary.as_ref().map_or(0, CompiledPlan::heap_bytes)
    }
}

// ---------------------------------------------------------------------------
// Recognition (runs once per hot backedge at HOT_THRESHOLD)

/// Recognizes straight-line numeric `for` integer and float arithmetic loops
/// (`BackedgeKind::ForInt` and `BackedgeKind::ForFloat`).
pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    let is_float_loop = match ctx.kind {
        BackedgeKind::ForInt => false,
        BackedgeKind::ForFloat => true,
        _ => return None,
    };
    let base = arg_a(ctx.instr) as u8;
    if base > 253 {
        return None;
    }
    if ctx.backedge_pc == 0
        || ctx.loop_start >= ctx.backedge_pc - 1
        || ctx.backedge_pc > ctx.code.len()
    {
        return None;
    }
    let body = &ctx.code[ctx.loop_start..ctx.backedge_pc - 1];
    let raw_ops = decode_body(body, ctx.constants, base)?;
    if raw_ops.is_empty() || raw_ops.len() > MAX_BODY_OPS {
        return None;
    }

    let idx_reg = base + 2;
    let (live_ins, written_regs) = analyze_regs(&raw_ops, idx_reg);
    if live_ins.len() >= MAX_SLOTS {
        return None;
    }

    // Infer preferred entry types for live-in registers from static bytecode cues.
    let primary_mask = infer_preferred_mask(&raw_ops, is_float_loop, idx_reg, &live_ins);
    let primary = compile_plan(
        &raw_ops,
        is_float_loop,
        idx_reg,
        &live_ins,
        &written_regs,
        primary_mask,
    );

    // Build a secondary plan for the opposite unconstrained type preference
    // (e.g. a `ForInt` loop called with float accumulators, or `ForFloat` with
    // integer accumulators).
    let alt_mask = infer_alternate_mask(&raw_ops, is_float_loop, idx_reg, &live_ins, primary_mask);
    let secondary = if alt_mask != primary_mask {
        compile_plan(
            &raw_ops,
            is_float_loop,
            idx_reg,
            &live_ins,
            &written_regs,
            alt_mask,
        )
    } else {
        None
    };

    // If neither plan compiled (e.g. exceeded slot/op limits), still keep the
    // kernel only if at least one plan compiled OR a mixed combination could
    // compile at runtime; check slot feasibility with a quick sanity cap.
    if primary.is_none() && secondary.is_none() && live_ins.len() <= 1 {
        return None;
    }

    Some(LoopKernel::Arith(Box::new(ArithKernel {
        base,
        is_float_loop,
        raw_ops: raw_ops.into_boxed_slice(),
        live_ins: live_ins.into_boxed_slice(),
        written_regs: written_regs.into_boxed_slice(),
        primary,
        secondary,
    })))
}

/// Decodes `body` into [`RawOp`]s, verifying every opcode, `MMBIN*` companion,
/// numeric constant, and control-register constraint.
fn decode_body(body: &[u32], constants: &[Value], base: u8) -> Option<Vec<RawOp>> {
    let mut ops = Vec::with_capacity(body.len());
    let mut pc = 0usize;
    let is_ctrl_write = |r: u8| r >= base && r <= base + 2;
    let is_hidden_ctrl_read = |r: u8| r == base || r == base + 1;

    while pc < body.len() {
        let ins = body[pc];
        let op = get_opcode(ins);
        let a = arg_a(ins) as u8;

        let raw = match op {
            OpCode::Move => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                pc += 1;
                RawOp::Move { dst: a, src: b }
            }
            OpCode::LoadI => {
                if is_ctrl_write(a) {
                    return None;
                }
                pc += 1;
                RawOp::LoadInt {
                    dst: a,
                    val: i64::from(arg_sbx(ins)),
                }
            }
            OpCode::LoadF => {
                if is_ctrl_write(a) {
                    return None;
                }
                pc += 1;
                RawOp::LoadFloat {
                    dst: a,
                    val: FloatBits::from_f64(f64::from(arg_sbx(ins))),
                }
            }
            OpCode::LoadK => {
                if is_ctrl_write(a) {
                    return None;
                }
                let bx = arg_bx(ins) as usize;
                let k = *constants.get(bx)?;
                pc += 1;
                match k {
                    Value::Integer(n) => RawOp::LoadInt { dst: a, val: n },
                    Value::Float(f) => RawOp::LoadFloat {
                        dst: a,
                        val: FloatBits::from_f64(f),
                    },
                    _ => return None,
                }
            }
            OpCode::AddI => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                if pc + 1 >= body.len() || get_opcode(body[pc + 1]) != OpCode::MmBinI {
                    return None;
                }
                pc += 2;
                RawOp::BinRI {
                    op: BinArithOp::Add,
                    dst: a,
                    lhs: b,
                    rhs: i64::from(arg_sc(ins)),
                }
            }
            OpCode::ShlI => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                if pc + 1 >= body.len() || get_opcode(body[pc + 1]) != OpCode::MmBinI {
                    return None;
                }
                pc += 2;
                RawOp::ShlIR {
                    dst: a,
                    lhs: i64::from(arg_sc(ins)),
                    rhs: b,
                }
            }
            OpCode::ShrI => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                if pc + 1 >= body.len() || get_opcode(body[pc + 1]) != OpCode::MmBinI {
                    return None;
                }
                pc += 2;
                RawOp::BinRI {
                    op: BinArithOp::Shr,
                    dst: a,
                    lhs: b,
                    rhs: i64::from(arg_sc(ins)),
                }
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
                let c = arg_c(ins) as usize;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                if pc + 1 >= body.len() || get_opcode(body[pc + 1]) != OpCode::MmBinK {
                    return None;
                }
                let k = *constants.get(c)?;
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
                pc += 2;
                match k {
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
                }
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
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) || is_hidden_ctrl_read(c) {
                    return None;
                }
                if pc + 1 >= body.len() || get_opcode(body[pc + 1]) != OpCode::MmBin {
                    return None;
                }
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
                pc += 2;
                RawOp::BinRR {
                    op: bop,
                    dst: a,
                    lhs: b,
                    rhs: c,
                }
            }
            OpCode::Unm => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                pc += 1;
                RawOp::Unm { dst: a, src: b }
            }
            OpCode::BNot => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                pc += 1;
                RawOp::BNot { dst: a, src: b }
            }
            _ => return None,
        };
        ops.push(raw);
    }

    Some(ops)
}

#[inline(always)]
fn bit_set(bits: &mut [u64; 4], r: u8) {
    bits[usize::from(r >> 6)] |= 1u64 << (r & 63);
}

#[inline(always)]
fn bit_has(bits: &[u64; 4], r: u8) -> bool {
    (bits[usize::from(r >> 6)] & (1u64 << (r & 63))) != 0
}

/// Computes sorted `live_ins` (read before written, excluding `idx_reg`) and
/// sorted `written_regs`.
fn analyze_regs(ops: &[RawOp], idx_reg: u8) -> (Vec<u8>, Vec<u8>) {
    let mut written = [0u64; 4];
    let mut live_in = [0u64; 4];

    for &op in ops {
        let mut mark_read = |r: u8| {
            if r != idx_reg && !bit_has(&written, r) {
                bit_set(&mut live_in, r);
            }
        };
        let dst = match op {
            RawOp::Move { dst, src } | RawOp::Unm { dst, src } | RawOp::BNot { dst, src } => {
                mark_read(src);
                dst
            }
            RawOp::LoadInt { dst, .. } | RawOp::LoadFloat { dst, .. } => dst,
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
        bit_set(&mut written, dst);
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

/// Infers a likely steady-state `live_in_is_float` bitmask by propagating
/// forced types (e.g. `DIV`/`POW`/float `*K` -> `Float`, bitwise -> `Int`)
/// and preferring `Float` for unconstrained registers consumed by float ops.
fn infer_preferred_mask(ops: &[RawOp], is_float_loop: bool, idx_reg: u8, live_ins: &[u8]) -> u32 {
    let mut mask = if is_float_loop && !live_ins.is_empty() {
        (1u32 << live_ins.len()) - 1
    } else {
        0u32
    };

    // Fixed-point propagation of forced exit types onto live-in registers.
    for _ in 0..=live_ins.len() + 2 {
        let mut ty: [Option<RegTy>; 256] = [None; 256];
        ty[usize::from(idx_reg)] = Some(if is_float_loop {
            RegTy::Float
        } else {
            RegTy::Int
        });
        for (j, &r) in live_ins.iter().enumerate() {
            ty[usize::from(r)] = Some(if (mask >> j) & 1 != 0 {
                RegTy::Float
            } else {
                RegTy::Int
            });
        }
        let mut used_in_float = [0u64; 4];
        let mut used_in_bitwise = [0u64; 4];
        for &op in ops {
            let (dst, out_ty) = match op {
                RawOp::Move { dst, src } | RawOp::Unm { dst, src } => {
                    (dst, ty[usize::from(src)].unwrap_or(RegTy::Int))
                }
                RawOp::BNot { dst, src } => {
                    bit_set(&mut used_in_bitwise, src);
                    (dst, RegTy::Int)
                }
                RawOp::LoadInt { dst, .. } => (dst, RegTy::Int),
                RawOp::LoadFloat { dst, .. } => (dst, RegTy::Float),
                RawOp::ShlIR { dst, rhs, .. } => {
                    bit_set(&mut used_in_bitwise, rhs);
                    (dst, RegTy::Int)
                }
                RawOp::BinRI { op, dst, lhs, .. } => {
                    let lt = ty[usize::from(lhs)].unwrap_or(RegTy::Int);
                    let ot = if op.is_bitwise() {
                        bit_set(&mut used_in_bitwise, lhs);
                        RegTy::Int
                    } else if op.is_always_float() || lt == RegTy::Float {
                        bit_set(&mut used_in_float, lhs);
                        RegTy::Float
                    } else {
                        RegTy::Int
                    };
                    (dst, ot)
                }
                RawOp::BinRF { op, dst, lhs, .. } => {
                    let ot = if op.is_bitwise() {
                        bit_set(&mut used_in_bitwise, lhs);
                        RegTy::Int
                    } else {
                        bit_set(&mut used_in_float, lhs);
                        RegTy::Float
                    };
                    (dst, ot)
                }
                RawOp::BinRR { op, dst, lhs, rhs } => {
                    let lt = ty[usize::from(lhs)].unwrap_or(RegTy::Int);
                    let rt = ty[usize::from(rhs)].unwrap_or(RegTy::Int);
                    let ot = if op.is_bitwise() {
                        bit_set(&mut used_in_bitwise, lhs);
                        bit_set(&mut used_in_bitwise, rhs);
                        RegTy::Int
                    } else if op.is_always_float() || lt == RegTy::Float || rt == RegTy::Float {
                        bit_set(&mut used_in_float, lhs);
                        bit_set(&mut used_in_float, rhs);
                        RegTy::Float
                    } else {
                        RegTy::Int
                    };
                    (dst, ot)
                }
            };
            ty[usize::from(dst)] = Some(out_ty);
        }
        let mut next_mask = mask;
        for (j, &r) in live_ins.iter().enumerate() {
            match ty[usize::from(r)] {
                Some(RegTy::Float) => next_mask |= 1u32 << j,
                Some(RegTy::Int) => {
                    // If `r` was never forced back to Int (only read in float ops
                    // like `DIV` and negated via `UNM`), prefer Float!
                    if bit_has(&used_in_float, r) && !bit_has(&used_in_bitwise, r) {
                        next_mask |= 1u32 << j;
                    } else {
                        next_mask &= !(1u32 << j);
                    }
                }
                None => {}
            }
        }
        if next_mask == mask {
            break;
        }
        mask = next_mask;
    }
    mask
}

/// Computes an alternate steady-state mask by flipping the initial default for
/// unconstrained live-ins.
fn infer_alternate_mask(
    ops: &[RawOp],
    is_float_loop: bool,
    idx_reg: u8,
    live_ins: &[u8],
    primary_mask: u32,
) -> u32 {
    if live_ins.is_empty() {
        return primary_mask;
    }
    let all_ones = if live_ins.len() == 32 {
        u32::MAX
    } else {
        (1u32 << live_ins.len()) - 1
    };
    let mut mask = all_ones ^ primary_mask;
    // Stabilize forced exit types starting from the flipped guess.
    for _ in 0..=live_ins.len() + 2 {
        let mut ty: [Option<RegTy>; 256] = [None; 256];
        ty[usize::from(idx_reg)] = Some(if is_float_loop {
            RegTy::Float
        } else {
            RegTy::Int
        });
        for (j, &r) in live_ins.iter().enumerate() {
            ty[usize::from(r)] = Some(if (mask >> j) & 1 != 0 {
                RegTy::Float
            } else {
                RegTy::Int
            });
        }
        for &op in ops {
            let (dst, out_ty) = match op {
                RawOp::Move { dst, src } | RawOp::Unm { dst, src } => {
                    (dst, ty[usize::from(src)].unwrap_or(RegTy::Int))
                }
                RawOp::BNot { dst, .. } | RawOp::LoadInt { dst, .. } | RawOp::ShlIR { dst, .. } => {
                    (dst, RegTy::Int)
                }
                RawOp::LoadFloat { dst, .. } => (dst, RegTy::Float),
                RawOp::BinRI { op, dst, lhs, .. } => {
                    let lt = ty[usize::from(lhs)].unwrap_or(RegTy::Int);
                    let ot = if op.is_bitwise() {
                        RegTy::Int
                    } else if op.is_always_float() || lt == RegTy::Float {
                        RegTy::Float
                    } else {
                        RegTy::Int
                    };
                    (dst, ot)
                }
                RawOp::BinRF { op, dst, .. } => (
                    dst,
                    if op.is_bitwise() {
                        RegTy::Int
                    } else {
                        RegTy::Float
                    },
                ),
                RawOp::BinRR { op, dst, lhs, rhs } => {
                    let lt = ty[usize::from(lhs)].unwrap_or(RegTy::Int);
                    let rt = ty[usize::from(rhs)].unwrap_or(RegTy::Int);
                    let ot = if op.is_bitwise() {
                        RegTy::Int
                    } else if op.is_always_float() || lt == RegTy::Float || rt == RegTy::Float {
                        RegTy::Float
                    } else {
                        RegTy::Int
                    };
                    (dst, ot)
                }
            };
            ty[usize::from(dst)] = Some(out_ty);
        }
        let mut next_mask = mask;
        for (j, &r) in live_ins.iter().enumerate() {
            match ty[usize::from(r)] {
                Some(RegTy::Float) => next_mask |= 1u32 << j,
                Some(RegTy::Int) => next_mask &= !(1u32 << j),
                None => {}
            }
        }
        if next_mask == mask {
            break;
        }
        mask = next_mask;
    }
    mask
}

// ---------------------------------------------------------------------------
// Flow-sensitive typed compilation (zero-allocation stack variant + boxed variant)

/// Fixed-capacity stack-allocated plan used when a runtime live-in type
/// combination matches neither `primary` nor `secondary`, keeping execution
/// strictly allocation-free.
struct StackPlan {
    live_in_slots: [LiveInSlot; MAX_SLOTS],
    n_live_ins: usize,
    writebacks: [Writeback; MAX_SLOTS],
    n_writebacks: usize,
    ops: [TypedOp; MAX_TYPED_OPS],
    n_ops: usize,
    n_i_slots: u8,
    n_f_slots: u8,
    can_fail: bool,
}

/// Flow-sensitively compiles `raw_ops` for `live_in_is_float` into a
/// stack-allocated [`StackPlan`]. Returns `None` if entry types are not stable
/// across iterations, if a bitwise constant cannot convert to an integer, or
/// if scratch-slot / op limits are exceeded.
fn compile_stack_plan(
    raw_ops: &[RawOp],
    is_float_loop: bool,
    idx_reg: u8,
    live_ins: &[u8],
    written_regs: &[u8],
    live_in_is_float: u32,
) -> Option<StackPlan> {
    if live_ins.len() > MAX_SLOTS || written_regs.len() > MAX_SLOTS {
        return None;
    }

    let mut reg_ty: [Option<RegTy>; 256] = [None; 256];
    let mut i_slot_of: [u8; 256] = [0xff; 256];
    let mut f_slot_of: [u8; 256] = [0xff; 256];
    let mut n_i: u8 = 0;
    let mut n_f: u8 = 0;

    // Reserve two scratch slots at the top only when needed (allocated lazily).
    let mut scratch_i1: Option<u8> = None;
    let mut scratch_i2: Option<u8> = None;
    let mut scratch_f1: Option<u8> = None;
    let mut scratch_f2: Option<u8> = None;

    let alloc_i = |n_i: &mut u8| -> Option<u8> {
        if usize::from(*n_i) >= MAX_SLOTS {
            return None;
        }
        let s = *n_i;
        *n_i += 1;
        Some(s)
    };
    let alloc_f = |n_f: &mut u8| -> Option<u8> {
        if usize::from(*n_f) >= MAX_SLOTS {
            return None;
        }
        let s = *n_f;
        *n_f += 1;
        Some(s)
    };
    let get_or_alloc_i = |r: u8, map: &mut [u8; 256], n_i: &mut u8| -> Option<u8> {
        let cur = map[usize::from(r)];
        if cur != 0xff {
            return Some(cur);
        }
        let s = alloc_i(n_i)?;
        map[usize::from(r)] = s;
        Some(s)
    };
    let get_or_alloc_f = |r: u8, map: &mut [u8; 256], n_f: &mut u8| -> Option<u8> {
        let cur = map[usize::from(r)];
        if cur != 0xff {
            return Some(cur);
        }
        let s = alloc_f(n_f)?;
        map[usize::from(r)] = s;
        Some(s)
    };

    // Slot 0 is always the loop index (`i_slots[0]` for ForInt, `f_slots[0]` for ForFloat).
    if is_float_loop {
        reg_ty[usize::from(idx_reg)] = Some(RegTy::Float);
        f_slot_of[usize::from(idx_reg)] = alloc_f(&mut n_f)?;
    } else {
        reg_ty[usize::from(idx_reg)] = Some(RegTy::Int);
        i_slot_of[usize::from(idx_reg)] = alloc_i(&mut n_i)?;
    }

    let mut live_in_slots = [LiveInSlot {
        reg: 0,
        ty: RegTy::Int,
        slot: 0,
    }; MAX_SLOTS];
    for (j, &r) in live_ins.iter().enumerate() {
        let is_f = (live_in_is_float >> j) & 1 != 0;
        let (ty, slot) = if is_f {
            (RegTy::Float, get_or_alloc_f(r, &mut f_slot_of, &mut n_f)?)
        } else {
            (RegTy::Int, get_or_alloc_i(r, &mut i_slot_of, &mut n_i)?)
        };
        reg_ty[usize::from(r)] = Some(ty);
        live_in_slots[j] = LiveInSlot { reg: r, ty, slot };
    }

    let mut ops = [TypedOp::unary(TypedOpKind::MoveI, 0, 0); MAX_TYPED_OPS];
    let mut n_ops = 0usize;
    let mut can_fail = false;

    let mut push_op = |op: TypedOp| -> Option<()> {
        if n_ops >= MAX_TYPED_OPS {
            return None;
        }
        ops[n_ops] = op;
        n_ops += 1;
        Some(())
    };

    for &raw in raw_ops {
        match raw {
            RawOp::Move { dst, src } => match reg_ty[usize::from(src)]? {
                RegTy::Int => {
                    let s = i_slot_of[usize::from(src)];
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    push_op(TypedOp::unary(TypedOpKind::MoveI, d, s))?;
                }
                RegTy::Float => {
                    let s = f_slot_of[usize::from(src)];
                    let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Float);
                    push_op(TypedOp::unary(TypedOpKind::MoveF, d, s))?;
                }
            },
            RawOp::LoadInt { dst, val } => {
                let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                reg_ty[usize::from(dst)] = Some(RegTy::Int);
                push_op(TypedOp::ri(TypedOpKind::LoadI, d, 0, val))?;
            }
            RawOp::LoadFloat { dst, val } => {
                let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                reg_ty[usize::from(dst)] = Some(RegTy::Float);
                push_op(TypedOp::rf(TypedOpKind::LoadF, d, 0, val))?;
            }
            RawOp::Unm { dst, src } => match reg_ty[usize::from(src)]? {
                RegTy::Int => {
                    let s = i_slot_of[usize::from(src)];
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    push_op(TypedOp::unary(TypedOpKind::UnmI, d, s))?;
                }
                RegTy::Float => {
                    let s = f_slot_of[usize::from(src)];
                    let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Float);
                    push_op(TypedOp::unary(TypedOpKind::UnmF, d, s))?;
                }
            },
            RawOp::BNot { dst, src } => {
                let s = match reg_ty[usize::from(src)]? {
                    RegTy::Int => i_slot_of[usize::from(src)],
                    RegTy::Float => {
                        let fs = f_slot_of[usize::from(src)];
                        let ti = match scratch_i1 {
                            Some(t) => t,
                            None => {
                                let t = alloc_i(&mut n_i)?;
                                scratch_i1 = Some(t);
                                t
                            }
                        };
                        can_fail = true;
                        push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                        ti
                    }
                };
                let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                reg_ty[usize::from(dst)] = Some(RegTy::Int);
                push_op(TypedOp::unary(TypedOpKind::BNotI, d, s))?;
            }
            RawOp::ShlIR { dst, lhs, rhs } => {
                let rs = match reg_ty[usize::from(rhs)]? {
                    RegTy::Int => i_slot_of[usize::from(rhs)],
                    RegTy::Float => {
                        let fs = f_slot_of[usize::from(rhs)];
                        let ti = match scratch_i1 {
                            Some(t) => t,
                            None => {
                                let t = alloc_i(&mut n_i)?;
                                scratch_i1 = Some(t);
                                t
                            }
                        };
                        can_fail = true;
                        push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                        ti
                    }
                };
                let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                reg_ty[usize::from(dst)] = Some(RegTy::Int);
                push_op(TypedOp::ri(TypedOpKind::ShlCI, d, rs, lhs))?;
            }
            RawOp::BinRI { op, dst, lhs, rhs } => {
                let lt = reg_ty[usize::from(lhs)]?;
                if op.is_bitwise() {
                    let ls = match lt {
                        RegTy::Int => i_slot_of[usize::from(lhs)],
                        RegTy::Float => {
                            let fs = f_slot_of[usize::from(lhs)];
                            let ti = match scratch_i1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_i(&mut n_i)?;
                                    scratch_i1 = Some(t);
                                    t
                                }
                            };
                            can_fail = true;
                            push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                            ti
                        }
                    };
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    let kind = match op {
                        BinArithOp::BAnd => TypedOpKind::BAndIC,
                        BinArithOp::BOr => TypedOpKind::BOrIC,
                        BinArithOp::BXor => TypedOpKind::BXorIC,
                        BinArithOp::Shl => TypedOpKind::ShlIC,
                        BinArithOp::Shr => TypedOpKind::ShrIC,
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::ri(kind, d, ls, rhs))?;
                } else if lt == RegTy::Int && !op.is_always_float() {
                    let ls = i_slot_of[usize::from(lhs)];
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    let kind = match op {
                        BinArithOp::Add => TypedOpKind::AddIC,
                        BinArithOp::Sub => TypedOpKind::SubIC,
                        BinArithOp::Mul => TypedOpKind::MulIC,
                        BinArithOp::IDiv => {
                            if rhs == 0 {
                                can_fail = true;
                            }
                            TypedOpKind::IDivIC
                        }
                        BinArithOp::Mod => {
                            if rhs == 0 {
                                can_fail = true;
                            }
                            TypedOpKind::ModIC
                        }
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::ri(kind, d, ls, rhs))?;
                } else {
                    let ls = match lt {
                        RegTy::Float => f_slot_of[usize::from(lhs)],
                        RegTy::Int => {
                            let is = i_slot_of[usize::from(lhs)];
                            let tf = match scratch_f1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_f(&mut n_f)?;
                                    scratch_f1 = Some(t);
                                    t
                                }
                            };
                            push_op(TypedOp::unary(TypedOpKind::I2F, tf, is))?;
                            tf
                        }
                    };
                    let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Float);
                    let kind = float_const_kind(op);
                    push_op(TypedOp::rf(kind, d, ls, FloatBits::from_f64(rhs as f64)))?;
                }
            }
            RawOp::BinRF { op, dst, lhs, rhs } => {
                let lt = reg_ty[usize::from(lhs)]?;
                if op.is_bitwise() {
                    // Constant must have an exact integer representation, else side-exit.
                    let rhs_i = float_to_int(rhs.get(), F2I::Exact)?;
                    let ls = match lt {
                        RegTy::Int => i_slot_of[usize::from(lhs)],
                        RegTy::Float => {
                            let fs = f_slot_of[usize::from(lhs)];
                            let ti = match scratch_i1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_i(&mut n_i)?;
                                    scratch_i1 = Some(t);
                                    t
                                }
                            };
                            can_fail = true;
                            push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                            ti
                        }
                    };
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    let kind = match op {
                        BinArithOp::BAnd => TypedOpKind::BAndIC,
                        BinArithOp::BOr => TypedOpKind::BOrIC,
                        BinArithOp::BXor => TypedOpKind::BXorIC,
                        BinArithOp::Shl => TypedOpKind::ShlIC,
                        BinArithOp::Shr => TypedOpKind::ShrIC,
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::ri(kind, d, ls, rhs_i))?;
                } else {
                    let ls = match lt {
                        RegTy::Float => f_slot_of[usize::from(lhs)],
                        RegTy::Int => {
                            let is = i_slot_of[usize::from(lhs)];
                            let tf = match scratch_f1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_f(&mut n_f)?;
                                    scratch_f1 = Some(t);
                                    t
                                }
                            };
                            push_op(TypedOp::unary(TypedOpKind::I2F, tf, is))?;
                            tf
                        }
                    };
                    let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Float);
                    push_op(TypedOp::rf(float_const_kind(op), d, ls, rhs))?;
                }
            }
            RawOp::BinRR { op, dst, lhs, rhs } => {
                let lt = reg_ty[usize::from(lhs)]?;
                let rt = reg_ty[usize::from(rhs)]?;
                if op.is_bitwise() {
                    let ls = match lt {
                        RegTy::Int => i_slot_of[usize::from(lhs)],
                        RegTy::Float => {
                            let fs = f_slot_of[usize::from(lhs)];
                            let ti = match scratch_i1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_i(&mut n_i)?;
                                    scratch_i1 = Some(t);
                                    t
                                }
                            };
                            can_fail = true;
                            push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                            ti
                        }
                    };
                    let rs = match rt {
                        RegTy::Int => i_slot_of[usize::from(rhs)],
                        RegTy::Float => {
                            let fs = f_slot_of[usize::from(rhs)];
                            let ti = match scratch_i2 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_i(&mut n_i)?;
                                    scratch_i2 = Some(t);
                                    t
                                }
                            };
                            can_fail = true;
                            push_op(TypedOp::unary(TypedOpKind::F2IExact, ti, fs))?;
                            ti
                        }
                    };
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    let kind = match op {
                        BinArithOp::BAnd => TypedOpKind::BAndII,
                        BinArithOp::BOr => TypedOpKind::BOrII,
                        BinArithOp::BXor => TypedOpKind::BXorII,
                        BinArithOp::Shl => TypedOpKind::ShlII,
                        BinArithOp::Shr => TypedOpKind::ShrII,
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::rr(kind, d, ls, rs))?;
                } else if lt == RegTy::Int && rt == RegTy::Int && !op.is_always_float() {
                    let ls = i_slot_of[usize::from(lhs)];
                    let rs = i_slot_of[usize::from(rhs)];
                    let d = get_or_alloc_i(dst, &mut i_slot_of, &mut n_i)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Int);
                    let kind = match op {
                        BinArithOp::Add => TypedOpKind::AddII,
                        BinArithOp::Sub => TypedOpKind::SubII,
                        BinArithOp::Mul => TypedOpKind::MulII,
                        BinArithOp::IDiv => {
                            can_fail = true;
                            TypedOpKind::IDivII
                        }
                        BinArithOp::Mod => {
                            can_fail = true;
                            TypedOpKind::ModII
                        }
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::rr(kind, d, ls, rs))?;
                } else {
                    let ls = match lt {
                        RegTy::Float => f_slot_of[usize::from(lhs)],
                        RegTy::Int => {
                            let is = i_slot_of[usize::from(lhs)];
                            let tf = match scratch_f1 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_f(&mut n_f)?;
                                    scratch_f1 = Some(t);
                                    t
                                }
                            };
                            push_op(TypedOp::unary(TypedOpKind::I2F, tf, is))?;
                            tf
                        }
                    };
                    let rs = match rt {
                        RegTy::Float => f_slot_of[usize::from(rhs)],
                        RegTy::Int => {
                            let is = i_slot_of[usize::from(rhs)];
                            let tf = match scratch_f2 {
                                Some(t) => t,
                                None => {
                                    let t = alloc_f(&mut n_f)?;
                                    scratch_f2 = Some(t);
                                    t
                                }
                            };
                            push_op(TypedOp::unary(TypedOpKind::I2F, tf, is))?;
                            tf
                        }
                    };
                    let d = get_or_alloc_f(dst, &mut f_slot_of, &mut n_f)?;
                    reg_ty[usize::from(dst)] = Some(RegTy::Float);
                    let kind = match op {
                        BinArithOp::Add => TypedOpKind::AddFF,
                        BinArithOp::Sub => TypedOpKind::SubFF,
                        BinArithOp::Mul => TypedOpKind::MulFF,
                        BinArithOp::Div => TypedOpKind::DivFF,
                        BinArithOp::IDiv => TypedOpKind::IDivFF,
                        BinArithOp::Mod => TypedOpKind::ModFF,
                        BinArithOp::Pow => TypedOpKind::PowFF,
                        _ => unreachable!(),
                    };
                    push_op(TypedOp::rr(kind, d, ls, rs))?;
                }
            }
        }
    }

    // Verify steady-state loop-carried type stability for every live-in register.
    for li in live_in_slots.iter().take(live_ins.len()) {
        if reg_ty[usize::from(li.reg)] != Some(li.ty) {
            return None;
        }
    }

    let mut writebacks = [Writeback {
        reg: 0,
        ty: RegTy::Int,
        slot: 0,
    }; MAX_SLOTS];
    for (j, &r) in written_regs.iter().enumerate() {
        let ty = reg_ty[usize::from(r)]?;
        let slot = match ty {
            RegTy::Int => i_slot_of[usize::from(r)],
            RegTy::Float => f_slot_of[usize::from(r)],
        };
        writebacks[j] = Writeback { reg: r, ty, slot };
    }

    Some(StackPlan {
        live_in_slots,
        n_live_ins: live_ins.len(),
        writebacks,
        n_writebacks: written_regs.len(),
        ops,
        n_ops,
        n_i_slots: n_i,
        n_f_slots: n_f,
        can_fail,
    })
}

#[inline(always)]
fn float_const_kind(op: BinArithOp) -> TypedOpKind {
    match op {
        BinArithOp::Add => TypedOpKind::AddFC,
        BinArithOp::Sub => TypedOpKind::SubFC,
        BinArithOp::Mul => TypedOpKind::MulFC,
        BinArithOp::Div => TypedOpKind::DivFC,
        BinArithOp::IDiv => TypedOpKind::IDivFC,
        BinArithOp::Mod => TypedOpKind::ModFC,
        BinArithOp::Pow => TypedOpKind::PowFC,
        _ => unreachable!(),
    }
}

/// Compiles `raw_ops` into a heap-backed [`CompiledPlan`], attempting
/// specialized Tier 1 / Tier 2 shapes before falling back to [`PlanBody::General`].
fn compile_plan(
    raw_ops: &[RawOp],
    is_float_loop: bool,
    idx_reg: u8,
    live_ins: &[u8],
    written_regs: &[u8],
    live_in_is_float: u32,
) -> Option<CompiledPlan> {
    let sp = compile_stack_plan(
        raw_ops,
        is_float_loop,
        idx_reg,
        live_ins,
        written_regs,
        live_in_is_float,
    )?;
    let ops_slice = &sp.ops[..sp.n_ops];
    let live_in_slice = &sp.live_in_slots[..sp.n_live_ins];
    let wb_slice = &sp.writebacks[..sp.n_writebacks];

    let body = if !sp.can_fail {
        if let Some(affine) =
            try_analyze_int_affine(ops_slice, is_float_loop, live_in_slice, wb_slice)
        {
            PlanBody::IntAffine {
                affine,
                fallback_ops: Box::from(ops_slice),
            }
        } else if let Some(affine) =
            try_analyze_float_affine(ops_slice, is_float_loop, live_in_slice, wb_slice)
        {
            PlanBody::FloatAffine {
                affine,
                fallback_ops: Box::from(ops_slice),
            }
        } else if let Some(rat) =
            try_analyze_float_rational(ops_slice, is_float_loop, live_in_slice, wb_slice)
        {
            PlanBody::FloatRational {
                rat,
                fallback_ops: Box::from(ops_slice),
            }
        } else {
            PlanBody::General {
                ops: Box::from(ops_slice),
                can_fail: false,
            }
        }
    } else {
        PlanBody::General {
            ops: Box::from(ops_slice),
            can_fail: true,
        }
    };

    Some(CompiledPlan {
        live_in_is_float,
        live_in_slots: Box::from(live_in_slice),
        writebacks: Box::from(wb_slice),
        n_i_slots: sp.n_i_slots,
        n_f_slots: sp.n_f_slots,
        body,
    })
}

// ---------------------------------------------------------------------------
// Tier 1 / Tier 2 symbolic shape analyzers

/// Symbolic value in `Z / 2^64 Z` for integer affine reduction analysis.
#[derive(Clone, Copy)]
enum SymInt {
    /// `c_i * idx + c_0`
    Affine { c_i: i64, c_0: i64 },
    /// `i_slots[acc_slot] + c_i * idx + c_0`
    AccPlus { acc_slot: u8, c_i: i64, c_0: i64 },
}

/// Recognizes pure-integer `ForInt` bodies where every mutable live-in slot is
/// an independent wrapping linear accumulation `acc += c_i * idx + c_0`.
fn try_analyze_int_affine(
    ops: &[TypedOp],
    is_float_loop: bool,
    live_ins: &[LiveInSlot],
    writebacks: &[Writeback],
) -> Option<IntAffinePlan> {
    if is_float_loop {
        return None;
    }
    let mut written_i_mask = 0u32;
    for wb in writebacks {
        if wb.ty != RegTy::Int {
            return None;
        }
        written_i_mask |= 1u32 << wb.slot;
    }

    let mut sym: [Option<SymInt>; MAX_SLOTS] = [None; MAX_SLOTS];
    sym[0] = Some(SymInt::Affine { c_i: 1, c_0: 0 }); // loop index
    let mut mutable_live_slots = Vec::new();
    for li in live_ins {
        if li.ty != RegTy::Int {
            return None;
        }
        if (written_i_mask >> li.slot) & 1 != 0 {
            sym[usize::from(li.slot)] = Some(SymInt::AccPlus {
                acc_slot: li.slot,
                c_i: 0,
                c_0: 0,
            });
            mutable_live_slots.push(li.slot);
        } else {
            // Loop-invariant integer registers aren't folded into pure constants.
            return None;
        }
    }
    if mutable_live_slots.is_empty() {
        return None;
    }

    for &op in ops {
        let d = usize::from(op.dst);
        let l = usize::from(op.lhs);
        let r = usize::from(op.rhs);
        let next = match op.kind {
            TypedOpKind::MoveI => sym[l]?,
            TypedOpKind::LoadI => SymInt::Affine {
                c_i: 0,
                c_0: op.imm as i64,
            },
            TypedOpKind::UnmI => match sym[l]? {
                SymInt::Affine { c_i, c_0 } => SymInt::Affine {
                    c_i: c_i.wrapping_neg(),
                    c_0: c_0.wrapping_neg(),
                },
                SymInt::AccPlus { .. } => return None,
            },
            TypedOpKind::AddII => sym_int_add(sym[l]?, sym[r]?)?,
            TypedOpKind::SubII => sym_int_sub(sym[l]?, sym[r]?)?,
            TypedOpKind::MulII => sym_int_mul(sym[l]?, sym[r]?)?,
            TypedOpKind::AddIC => sym_int_add(
                sym[l]?,
                SymInt::Affine {
                    c_i: 0,
                    c_0: op.imm as i64,
                },
            )?,
            TypedOpKind::SubIC => sym_int_sub(
                sym[l]?,
                SymInt::Affine {
                    c_i: 0,
                    c_0: op.imm as i64,
                },
            )?,
            TypedOpKind::MulIC => sym_int_mul(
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

    let mut accs = Vec::with_capacity(mutable_live_slots.len());
    let mut acc_mask = 0u32;
    for slot in mutable_live_slots {
        let Some(SymInt::AccPlus { acc_slot, c_i, c_0 }) = sym[usize::from(slot)] else {
            return None;
        };
        if acc_slot != slot {
            return None;
        }
        accs.push(IntAffineAcc { slot, c_i, c_0 });
        acc_mask |= 1u32 << slot;
    }

    let has_extra_writes = (written_i_mask & !acc_mask) != 0;
    Some(IntAffinePlan {
        accs: accs.into_boxed_slice(),
        has_extra_writes,
    })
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

/// Symbolic float expression for [`FloatAffinePlan`] and [`FloatRationalPlan`].
#[derive(Clone, Copy)]
enum SymF {
    /// Loop index as `f64` (`f_slots[0]` for `ForFloat`, `i_slots[0] as f64` for `ForInt`).
    Idx,
    /// Loop-invariant float value.
    Inv(FloatSrc),
    /// `idx * a`
    IdxMul {
        a: FloatSrc,
    },
    /// `(idx * a?) +/- b`
    AffineTerm {
        a: Option<FloatSrc>,
        b: FloatSrc,
        sub_b: bool,
    },
    /// The single float accumulator `s` before update.
    Acc,
    /// `s +/- term` (affine term).
    AccAffine {
        mul_a: Option<FloatSrc>,
        add_b: Option<(FloatSrc, bool)>,
        sub_acc: bool,
    },
    /// `num / denom` where `denom` is `idx`, `idx * a`, or `(idx * a?) +/- b`.
    RatTerm {
        num: FloatSrc,
        mul_a: Option<FloatSrc>,
        add_b: Option<(FloatSrc, bool)>,
    },
    /// `s +/- num / denom`.
    AccRat {
        num: FloatSrc,
        mul_a: Option<FloatSrc>,
        add_b: Option<(FloatSrc, bool)>,
        sub_acc: bool,
    },
    /// Alternating float register `num` (initially `NumInit(slot)`, becomes `NumNeg(slot)` after `UNM`).
    NumInit(u8),
    NumNeg(u8),
}

type FloatAffineParts = (Option<FloatSrc>, Option<(FloatSrc, bool)>);

fn sym_f_as_affine_term(s: SymF) -> Option<FloatAffineParts> {
    match s {
        SymF::Idx => Some((None, None)),
        SymF::IdxMul { a } => Some((Some(a), None)),
        SymF::AffineTerm { a, b, sub_b } => Some((a, Some((b, sub_b)))),
        _ => None,
    }
}

fn sym_f_step_bin(op: TypedOpKind, lhs: SymF, rhs: SymF) -> Option<SymF> {
    match op {
        TypedOpKind::MulFF | TypedOpKind::MulFC => match (lhs, rhs) {
            (SymF::Idx, SymF::Inv(a)) | (SymF::Inv(a), SymF::Idx) => Some(SymF::IdxMul { a }),
            _ => None,
        },
        TypedOpKind::AddFF | TypedOpKind::AddFC => match (lhs, rhs) {
            (SymF::Idx, SymF::Inv(b)) | (SymF::Inv(b), SymF::Idx) => Some(SymF::AffineTerm {
                a: None,
                b,
                sub_b: false,
            }),
            (SymF::IdxMul { a }, SymF::Inv(b)) | (SymF::Inv(b), SymF::IdxMul { a }) => {
                Some(SymF::AffineTerm {
                    a: Some(a),
                    b,
                    sub_b: false,
                })
            }
            (SymF::Acc, other) | (other, SymF::Acc) => {
                if let Some((mul_a, add_b)) = sym_f_as_affine_term(other) {
                    Some(SymF::AccAffine {
                        mul_a,
                        add_b,
                        sub_acc: false,
                    })
                } else if let SymF::RatTerm { num, mul_a, add_b } = other {
                    Some(SymF::AccRat {
                        num,
                        mul_a,
                        add_b,
                        sub_acc: false,
                    })
                } else {
                    None
                }
            }
            _ => None,
        },
        TypedOpKind::SubFF | TypedOpKind::SubFC => match (lhs, rhs) {
            (SymF::Idx, SymF::Inv(b)) => Some(SymF::AffineTerm {
                a: None,
                b,
                sub_b: true,
            }),
            (SymF::IdxMul { a }, SymF::Inv(b)) => Some(SymF::AffineTerm {
                a: Some(a),
                b,
                sub_b: true,
            }),
            (SymF::Acc, other) => {
                if let Some((mul_a, add_b)) = sym_f_as_affine_term(other) {
                    Some(SymF::AccAffine {
                        mul_a,
                        add_b,
                        sub_acc: true,
                    })
                } else if let SymF::RatTerm { num, mul_a, add_b } = other {
                    Some(SymF::AccRat {
                        num,
                        mul_a,
                        add_b,
                        sub_acc: true,
                    })
                } else {
                    None
                }
            }
            _ => None,
        },
        TypedOpKind::DivFF | TypedOpKind::DivFC => {
            let num = match lhs {
                SymF::Inv(src) => src,
                SymF::NumInit(slot) => FloatSrc::FSlot(slot),
                _ => return None,
            };
            let (mul_a, add_b) = sym_f_as_affine_term(rhs)?;
            Some(SymF::RatTerm { num, mul_a, add_b })
        }
        _ => None,
    }
}

/// Recognizes single-accumulator float affine bodies `s = s +/- ((idx * a) +/- b)`.
fn try_analyze_float_affine(
    ops: &[TypedOp],
    is_float_loop: bool,
    live_ins: &[LiveInSlot],
    writebacks: &[Writeback],
) -> Option<FloatAffinePlan> {
    let mut written_i_mask = 0u32;
    let mut written_f_mask = 0u32;
    for wb in writebacks {
        match wb.ty {
            RegTy::Int => written_i_mask |= 1u32 << wb.slot,
            RegTy::Float => written_f_mask |= 1u32 << wb.slot,
        }
    }
    // Must not mutate any integer live-in, and must have exactly 1 mutable float live-in.
    let mut acc_slot: Option<u8> = None;
    let mut sym_f: [Option<SymF>; MAX_SLOTS] = [None; MAX_SLOTS];
    if is_float_loop {
        sym_f[0] = Some(SymF::Idx);
    }
    for li in live_ins {
        let is_written = match li.ty {
            RegTy::Int => (written_i_mask >> li.slot) & 1 != 0,
            RegTy::Float => (written_f_mask >> li.slot) & 1 != 0,
        };
        if is_written {
            if li.ty != RegTy::Float || acc_slot.is_some() {
                return None;
            }
            acc_slot = Some(li.slot);
            sym_f[usize::from(li.slot)] = Some(SymF::Acc);
        } else if li.ty == RegTy::Float {
            sym_f[usize::from(li.slot)] = Some(SymF::Inv(FloatSrc::FSlot(li.slot)));
        }
    }
    let acc_slot = acc_slot?;

    for &op in ops {
        let d = usize::from(op.dst);
        let l = usize::from(op.lhs);
        let r = usize::from(op.rhs);
        let next = match op.kind {
            TypedOpKind::I2F => {
                if !is_float_loop && op.lhs == 0 {
                    SymF::Idx
                } else if (written_i_mask >> op.lhs) & 1 == 0 {
                    SymF::Inv(FloatSrc::ISlot(op.lhs))
                } else {
                    return None;
                }
            }
            TypedOpKind::MoveF => sym_f[l]?,
            TypedOpKind::LoadF => SymF::Inv(FloatSrc::Const(FloatBits(op.imm))),
            TypedOpKind::AddFF | TypedOpKind::SubFF | TypedOpKind::MulFF => {
                sym_f_step_bin(op.kind, sym_f[l]?, sym_f[r]?)?
            }
            TypedOpKind::AddFC | TypedOpKind::SubFC | TypedOpKind::MulFC => sym_f_step_bin(
                op.kind,
                sym_f[l]?,
                SymF::Inv(FloatSrc::Const(FloatBits(op.imm))),
            )?,
            _ => return None,
        };
        sym_f[d] = Some(next);
    }

    let Some(SymF::AccAffine {
        mul_a,
        add_b,
        sub_acc,
    }) = sym_f[usize::from(acc_slot)]
    else {
        return None;
    };
    let has_extra_writes = written_i_mask != 0 || (written_f_mask & !(1u32 << acc_slot)) != 0;
    Some(FloatAffinePlan {
        acc_slot,
        mul_a,
        add_b,
        sub_acc,
        has_extra_writes,
    })
}

/// Recognizes single-accumulator float rational/series bodies
/// `s = s +/- num / ((idx * a) +/- b)` with optional `num = -num`.
fn try_analyze_float_rational(
    ops: &[TypedOp],
    is_float_loop: bool,
    live_ins: &[LiveInSlot],
    writebacks: &[Writeback],
) -> Option<FloatRationalPlan> {
    let mut written_i_mask = 0u32;
    let mut written_f_mask = 0u32;
    for wb in writebacks {
        match wb.ty {
            RegTy::Int => written_i_mask |= 1u32 << wb.slot,
            RegTy::Float => written_f_mask |= 1u32 << wb.slot,
        }
    }

    let mut mutable_floats = Vec::new();
    for li in live_ins {
        let is_written = match li.ty {
            RegTy::Int => (written_i_mask >> li.slot) & 1 != 0,
            RegTy::Float => (written_f_mask >> li.slot) & 1 != 0,
        };
        if is_written {
            if li.ty != RegTy::Float {
                return None;
            }
            mutable_floats.push(li.slot);
        }
    }
    if mutable_floats.is_empty() || mutable_floats.len() > 2 {
        return None;
    }

    // Try each candidate `(acc_slot, flip_num_slot)` assignment (at most 2).
    let candidates: [(u8, Option<u8>); 2] = if mutable_floats.len() == 1 {
        [(mutable_floats[0], None), (mutable_floats[0], None)]
    } else {
        [
            (mutable_floats[0], Some(mutable_floats[1])),
            (mutable_floats[1], Some(mutable_floats[0])),
        ]
    };
    let n_cand = if mutable_floats.len() == 1 { 1 } else { 2 };

    for &(acc_slot, flip_num_slot) in &candidates[..n_cand] {
        if let Some(plan) = try_analyze_float_rational_with(
            ops,
            is_float_loop,
            live_ins,
            written_i_mask,
            written_f_mask,
            acc_slot,
            flip_num_slot,
        ) {
            return Some(plan);
        }
    }
    None
}

fn try_analyze_float_rational_with(
    ops: &[TypedOp],
    is_float_loop: bool,
    live_ins: &[LiveInSlot],
    written_i_mask: u32,
    written_f_mask: u32,
    acc_slot: u8,
    flip_num_slot: Option<u8>,
) -> Option<FloatRationalPlan> {
    let mut sym_f: [Option<SymF>; MAX_SLOTS] = [None; MAX_SLOTS];
    if is_float_loop {
        sym_f[0] = Some(SymF::Idx);
    }
    for li in live_ins {
        if li.ty == RegTy::Float {
            if li.slot == acc_slot {
                sym_f[usize::from(li.slot)] = Some(SymF::Acc);
            } else if Some(li.slot) == flip_num_slot {
                sym_f[usize::from(li.slot)] = Some(SymF::NumInit(li.slot));
            } else {
                sym_f[usize::from(li.slot)] = Some(SymF::Inv(FloatSrc::FSlot(li.slot)));
            }
        }
    }

    for &op in ops {
        let d = usize::from(op.dst);
        let l = usize::from(op.lhs);
        let r = usize::from(op.rhs);
        let next = match op.kind {
            TypedOpKind::I2F => {
                if !is_float_loop && op.lhs == 0 {
                    SymF::Idx
                } else if (written_i_mask >> op.lhs) & 1 == 0 {
                    SymF::Inv(FloatSrc::ISlot(op.lhs))
                } else {
                    return None;
                }
            }
            TypedOpKind::MoveF => sym_f[l]?,
            TypedOpKind::LoadF => SymF::Inv(FloatSrc::Const(FloatBits(op.imm))),
            TypedOpKind::UnmF => match sym_f[l]? {
                SymF::NumInit(slot) if Some(slot) == flip_num_slot => SymF::NumNeg(slot),
                _ => return None,
            },
            TypedOpKind::AddFF | TypedOpKind::SubFF | TypedOpKind::MulFF | TypedOpKind::DivFF => {
                sym_f_step_bin(op.kind, sym_f[l]?, sym_f[r]?)?
            }
            TypedOpKind::AddFC | TypedOpKind::SubFC | TypedOpKind::MulFC | TypedOpKind::DivFC => {
                sym_f_step_bin(
                    op.kind,
                    sym_f[l]?,
                    SymF::Inv(FloatSrc::Const(FloatBits(op.imm))),
                )?
            }
            _ => return None,
        };
        sym_f[d] = Some(next);
    }

    let Some(SymF::AccRat {
        num,
        mul_a,
        add_b,
        sub_acc,
    }) = sym_f[usize::from(acc_slot)]
    else {
        return None;
    };
    if let Some(ns) = flip_num_slot {
        if !matches!(sym_f[usize::from(ns)], Some(SymF::NumNeg(s)) if s == ns) {
            return None;
        }
        if num != FloatSrc::FSlot(ns) {
            return None;
        }
    }
    let mut main_f_mask = 1u32 << acc_slot;
    if let Some(ns) = flip_num_slot {
        main_f_mask |= 1u32 << ns;
    }
    let has_extra_writes = written_i_mask != 0 || (written_f_mask & !main_f_mask) != 0;
    Some(FloatRationalPlan {
        acc_slot,
        num_src: num,
        flip_num_slot,
        mul_a,
        add_b,
        sub_acc,
        has_extra_writes,
    })
}

// ---------------------------------------------------------------------------
// Execution (side-exit contract: whole iterations only, zero allocations,
// zero GC safe points, bounded interrupt latency via BATCH_LIMIT)

/// Executes a cached [`ArithKernel`] for up to [`BATCH_LIMIT`] complete
/// iterations.
pub(super) fn execute(kernel: &ArithKernel, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    let base = usize::from(kernel.base);
    if base > 253 {
        return ExecOutcome::Continue;
    }

    // Validate entry types of every live-in register and build the live-in
    // float bitmask in one pass. Any non-number side-exits immediately with
    // zero register mutations.
    let mut mask = 0u32;
    for (j, &r) in kernel.live_ins.iter().enumerate() {
        match ctx.regs[usize::from(r)] {
            Value::Integer(_) => {}
            Value::Float(_) => mask |= 1u32 << j,
            _ => return ExecOutcome::Continue,
        }
    }

    // Fast path: match pre-compiled primary or secondary plan.
    if let Some(plan) = &kernel.primary {
        if plan.live_in_is_float == mask {
            return exec_compiled_plan(kernel, plan, ctx);
        }
    }
    if let Some(plan) = &kernel.secondary {
        if plan.live_in_is_float == mask {
            return exec_compiled_plan(kernel, plan, ctx);
        }
    }

    // Slow fallback: compile a stack-local General plan with zero heap allocation.
    let Some(sp) = compile_stack_plan(
        &kernel.raw_ops,
        kernel.is_float_loop,
        kernel.base + 2,
        &kernel.live_ins,
        &kernel.written_regs,
        mask,
    ) else {
        return ExecOutcome::Continue;
    };
    exec_stack_plan(kernel, &sp, ctx)
}

#[inline(always)]
fn load_live_ins(
    live_in_slots: &[LiveInSlot],
    regs: &[Value; 256],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
) {
    for &li in live_in_slots {
        match (li.ty, regs[usize::from(li.reg)]) {
            (RegTy::Int, Value::Integer(v)) => {
                i_slots[usize::from(li.slot) & SLOT_MASK] = v;
            }
            (RegTy::Float, Value::Float(v)) => {
                f_slots[usize::from(li.slot) & SLOT_MASK] = v;
            }
            _ => unreachable!("live-in types validated at kernel entry"),
        }
    }
}

#[inline(always)]
fn store_writebacks(
    writebacks: &[Writeback],
    regs: &mut [Value; 256],
    i_slots: &[i64; MAX_SLOTS],
    f_slots: &[f64; MAX_SLOTS],
) {
    for &wb in writebacks {
        regs[usize::from(wb.reg)] = match wb.ty {
            RegTy::Int => Value::Integer(i_slots[usize::from(wb.slot) & SLOT_MASK]),
            RegTy::Float => Value::Float(f_slots[usize::from(wb.slot) & SLOT_MASK]),
        };
    }
}

#[inline(always)]
fn float_continues(next: f64, limit: f64, step: f64) -> bool {
    if 0.0 < step {
        next <= limit
    } else {
        limit <= next
    }
}

fn exec_compiled_plan(
    kernel: &ArithKernel,
    plan: &CompiledPlan,
    ctx: &mut ExecCtx<'_>,
) -> ExecOutcome {
    let base = usize::from(kernel.base);
    let mut i_slots = [0i64; MAX_SLOTS];
    let mut f_slots = [0.0f64; MAX_SLOTS];

    if !kernel.is_float_loop {
        let (Value::Integer(count), Value::Integer(step), Value::Integer(index)) =
            (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
        else {
            return ExecOutcome::Continue;
        };
        let remaining = count as u64;
        if remaining == 0 {
            return ExecOutcome::Continue;
        }
        let batch = remaining.min(BATCH_LIMIT);
        i_slots[0] = index;
        load_live_ins(&plan.live_in_slots, ctx.regs, &mut i_slots, &mut f_slots);

        let (committed, next_idx) = match &plan.body {
            PlanBody::IntAffine {
                affine,
                fallback_ops,
            } => exec_int_affine(
                affine,
                fallback_ops,
                &mut i_slots,
                &mut f_slots,
                index,
                step,
                batch,
            ),
            PlanBody::FloatAffine {
                affine,
                fallback_ops,
            } => exec_float_affine_for_int(
                affine,
                fallback_ops,
                &mut i_slots,
                &mut f_slots,
                index,
                step,
                batch,
            ),
            PlanBody::FloatRational { rat, fallback_ops } => exec_float_rational_for_int(
                rat,
                fallback_ops,
                &mut i_slots,
                &mut f_slots,
                index,
                step,
                batch,
            ),
            PlanBody::General {
                ops,
                can_fail: false,
            } => {
                let next = exec_general_for_int_infallible(
                    ops,
                    &mut i_slots,
                    &mut f_slots,
                    index,
                    step,
                    batch,
                );
                (batch, next)
            }
            PlanBody::General {
                ops,
                can_fail: true,
            } => exec_general_for_int_fallible(
                ops,
                &mut i_slots,
                &mut f_slots,
                plan.n_i_slots,
                plan.n_f_slots,
                index,
                step,
                batch,
            ),
        };

        if committed > 0 {
            store_writebacks(&plan.writebacks, ctx.regs, &i_slots, &f_slots);
            ctx.regs[base] = Value::Integer((remaining - committed) as i64);
            ctx.regs[base + 2] = Value::Integer(next_idx);
        }
        ExecOutcome::Continue
    } else {
        let (Value::Float(limit), Value::Float(step), Value::Float(index)) =
            (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
        else {
            return ExecOutcome::Continue;
        };
        f_slots[0] = index;
        load_live_ins(&plan.live_in_slots, ctx.regs, &mut i_slots, &mut f_slots);

        let (committed, next_idx) = match &plan.body {
            PlanBody::IntAffine { .. } => unreachable!("IntAffine is only built for ForInt"),
            PlanBody::FloatAffine {
                affine,
                fallback_ops,
            } => exec_float_affine_for_float(
                affine,
                fallback_ops,
                &mut i_slots,
                &mut f_slots,
                index,
                limit,
                step,
            ),
            PlanBody::FloatRational { rat, fallback_ops } => exec_float_rational_for_float(
                rat,
                fallback_ops,
                &mut i_slots,
                &mut f_slots,
                index,
                limit,
                step,
            ),
            PlanBody::General {
                ops,
                can_fail: false,
            } => exec_general_for_float_infallible(
                ops,
                &mut i_slots,
                &mut f_slots,
                index,
                limit,
                step,
            ),
            PlanBody::General {
                ops,
                can_fail: true,
            } => exec_general_for_float_fallible(
                ops,
                &mut i_slots,
                &mut f_slots,
                plan.n_i_slots,
                plan.n_f_slots,
                index,
                limit,
                step,
            ),
        };

        if committed > 0 {
            store_writebacks(&plan.writebacks, ctx.regs, &i_slots, &f_slots);
            ctx.regs[base + 2] = Value::Float(next_idx);
        }
        ExecOutcome::Continue
    }
}

fn exec_stack_plan(kernel: &ArithKernel, sp: &StackPlan, ctx: &mut ExecCtx<'_>) -> ExecOutcome {
    let base = usize::from(kernel.base);
    let mut i_slots = [0i64; MAX_SLOTS];
    let mut f_slots = [0.0f64; MAX_SLOTS];
    let ops = &sp.ops[..sp.n_ops];

    if !kernel.is_float_loop {
        let (Value::Integer(count), Value::Integer(step), Value::Integer(index)) =
            (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
        else {
            return ExecOutcome::Continue;
        };
        let remaining = count as u64;
        if remaining == 0 {
            return ExecOutcome::Continue;
        }
        let batch = remaining.min(BATCH_LIMIT);
        i_slots[0] = index;
        load_live_ins(
            &sp.live_in_slots[..sp.n_live_ins],
            ctx.regs,
            &mut i_slots,
            &mut f_slots,
        );
        let (committed, next_idx) = if sp.can_fail {
            exec_general_for_int_fallible(
                ops,
                &mut i_slots,
                &mut f_slots,
                sp.n_i_slots,
                sp.n_f_slots,
                index,
                step,
                batch,
            )
        } else {
            (
                batch,
                exec_general_for_int_infallible(
                    ops,
                    &mut i_slots,
                    &mut f_slots,
                    index,
                    step,
                    batch,
                ),
            )
        };
        if committed > 0 {
            store_writebacks(
                &sp.writebacks[..sp.n_writebacks],
                ctx.regs,
                &i_slots,
                &f_slots,
            );
            ctx.regs[base] = Value::Integer((remaining - committed) as i64);
            ctx.regs[base + 2] = Value::Integer(next_idx);
        }
    } else {
        let (Value::Float(limit), Value::Float(step), Value::Float(index)) =
            (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
        else {
            return ExecOutcome::Continue;
        };
        f_slots[0] = index;
        load_live_ins(
            &sp.live_in_slots[..sp.n_live_ins],
            ctx.regs,
            &mut i_slots,
            &mut f_slots,
        );
        let (committed, next_idx) = if sp.can_fail {
            exec_general_for_float_fallible(
                ops,
                &mut i_slots,
                &mut f_slots,
                sp.n_i_slots,
                sp.n_f_slots,
                index,
                limit,
                step,
            )
        } else {
            exec_general_for_float_infallible(ops, &mut i_slots, &mut f_slots, index, limit, step)
        };
        if committed > 0 {
            store_writebacks(
                &sp.writebacks[..sp.n_writebacks],
                ctx.regs,
                &i_slots,
                &f_slots,
            );
            ctx.regs[base + 2] = Value::Float(next_idx);
        }
    }
    ExecOutcome::Continue
}

// ---------------------------------------------------------------------------
// Tier 1: O(1) wrapping integer affine reduction

fn exec_int_affine(
    affine: &IntAffinePlan,
    fallback_ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: i64,
    step: i64,
    batch: u64,
) -> (u64, i64) {
    let n = if affine.has_extra_writes {
        batch - 1
    } else {
        batch
    };
    let mut cur_idx = index;
    if n > 0 {
        let tri = if n & 1 == 0 {
            (n >> 1).wrapping_mul(n.wrapping_sub(1))
        } else {
            n.wrapping_mul((n.wrapping_sub(1)) >> 1)
        } as i64;
        let n_i = n as i64;
        for acc in &affine.accs {
            let base_term = acc.c_i.wrapping_mul(cur_idx).wrapping_add(acc.c_0);
            let delta = n_i
                .wrapping_mul(base_term)
                .wrapping_add(acc.c_i.wrapping_mul(step).wrapping_mul(tri));
            let s = usize::from(acc.slot) & SLOT_MASK;
            i_slots[s] = i_slots[s].wrapping_add(delta);
        }
        cur_idx = cur_idx.wrapping_add(step.wrapping_mul(n_i));
    }
    if affine.has_extra_writes {
        i_slots[0] = cur_idx;
        exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
        cur_idx = cur_idx.wrapping_add(step);
    }
    (batch, cur_idx)
}

// ---------------------------------------------------------------------------
// Tier 1/2: Float affine accumulation (exact-dyadic O(1) + sequential native f64)

/// Decomposes a finite IEEE 754 `f64` into `(mantissa, exp)` such that
/// `v == (mantissa as f64) * 2^exp` with `|mantissa| < 2^53` and `mantissa`
/// odd (or `(0, 0)` for `+0.0`). Returns `None` for `-0.0`, subnormals, Inf,
/// and NaN.
#[inline(always)]
fn decompose_dyadic_poszero(v: f64) -> Option<(i64, i32)> {
    let bits = v.to_bits();
    if bits == 0 {
        return Some((0, 0));
    }
    if bits == (1u64 << 63) {
        // `-0.0`: defer to sequential IEEE 754 path to preserve signed-zero rules.
        return None;
    }
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    if exp_bits == 0 || exp_bits == 0x7ff {
        // Subnormal, Inf, or NaN.
        return None;
    }
    let frac = bits & ((1u64 << 52) - 1);
    let mant = (1u64 << 52) | frac;
    let tz = mant.trailing_zeros();
    let mag = (mant >> tz) as i64;
    let signed = if (bits >> 63) != 0 { -mag } else { mag };
    let exp = (exp_bits - 1023) - (52 - tz as i32);
    Some((signed, exp))
}

#[inline(always)]
fn pow2_f64(exp: i32) -> f64 {
    debug_assert!((-1022..=1023).contains(&exp));
    f64::from_bits(((exp + 1023) as u64) << 52)
}

/// Attempts exact-dyadic O(1) evaluation of `n` steps of:
/// `term_t = (x_t * a?) +/- b?; s = s +/- term_t; x_{t+1} = x_t + step`
/// Returns `Some((s_final, x_final))` ONLY when every intermediate IEEE 754
/// `f64` value in all `n` iterations is mathematically proven to incur zero
/// rounding error and never produce `-0.0`.
fn try_exact_dyadic_float_affine(
    s0: f64,
    x0: f64,
    step: f64,
    n: u64,
    a: Option<f64>,
    b: Option<(f64, bool)>,
    sub_acc: bool,
) -> Option<(f64, f64)> {
    const EXACT_LIMIT: i128 = 1i128 << 53;
    if n == 0 {
        return Some((s0, x0));
    }

    let (mx0, ex0) = decompose_dyadic_poszero(x0)?;
    let (ms, es) = decompose_dyadic_poszero(step)?;
    let (ma, ea) = match a {
        Some(av) => decompose_dyadic_poszero(av)?,
        None => (1, 0),
    };
    let (mb, eb) = match b {
        Some((bv, sub_b)) => {
            let (m, e) = decompose_dyadic_poszero(bv)?;
            (if sub_b { -m } else { m }, e)
        }
        None => (0, 0),
    };
    let (ms0, es0) = decompose_dyadic_poszero(s0)?;

    // Step 1: exact `x_t` progression on common exponent `e_x`.
    let e_x = match (mx0 != 0, ms != 0) {
        (true, true) => ex0.min(es),
        (true, false) => ex0,
        (false, true) => es,
        (false, false) => 0,
    };
    if !(-900..=900).contains(&e_x) {
        return None;
    }
    let sh_x0 = if mx0 == 0 { 0 } else { ex0 - e_x };
    let sh_s = if ms == 0 { 0 } else { es - e_x };
    if sh_x0 > 53 || sh_s > 53 {
        return None;
    }
    let x0_i = (mx0 as i128) << sh_x0;
    let step_i = (ms as i128) << sh_s;
    let n_i = n as i128;
    let x_end_i = x0_i + n_i * step_i;
    let x_last_i = x0_i + (n_i - 1) * step_i;
    if x0_i.abs() > EXACT_LIMIT || x_end_i.abs() > EXACT_LIMIT {
        return None;
    }

    // Step 2: exact product `p_t = x_t * a` at exponent `e_p = e_x + ea`.
    let e_p = if ma == 0 { 0 } else { e_x + ea };
    if !(-900..=900).contains(&e_p) {
        return None;
    }
    let p0_i = x0_i * (ma as i128);
    let dp_i = step_i * (ma as i128);
    let p_last_i = x_last_i * (ma as i128);
    if p0_i.abs() > EXACT_LIMIT || p_last_i.abs() > EXACT_LIMIT || dp_i.abs() > (EXACT_LIMIT << 1) {
        return None;
    }

    // Step 3: common exponent `e_all` for `p_t`, `b`, and `s_t`.
    let mut e_all: Option<i32> = None;
    let mut include_exp = |nonzero: bool, e: i32| {
        if nonzero {
            e_all = Some(match e_all {
                Some(cur) => cur.min(e),
                None => e,
            });
        }
    };
    include_exp(p0_i != 0 || dp_i != 0, e_p);
    include_exp(mb != 0, eb);
    include_exp(ms0 != 0, es0);
    let e_all = e_all.unwrap_or(0);
    if !(-900..=900).contains(&e_all) {
        return None;
    }

    let sh_p = if p0_i == 0 && dp_i == 0 {
        0
    } else {
        e_p - e_all
    };
    let sh_b = if mb == 0 { 0 } else { eb - e_all };
    let sh_s0 = if ms0 == 0 { 0 } else { es0 - e_all };
    if sh_p > 53 || sh_b > 53 || sh_s0 > 53 {
        return None;
    }

    let p0_s = p0_i.checked_shl(sh_p as u32)?;
    let dp_s = dp_i.checked_shl(sh_p as u32)?;
    let b_s = (mb as i128).checked_shl(sh_b as u32)?;
    let s0_s = (ms0 as i128).checked_shl(sh_s0 as u32)?;

    // Step 4: verify every `term_t` and every intermediate `s_t` fits in exact 53-bit significand.
    let t0_s = p0_s.checked_add(b_s)?;
    let t_last_s = t0_s.checked_add((n_i - 1).checked_mul(dp_s)?)?;
    let max_t = t0_s.abs().max(t_last_s.abs());
    if max_t > EXACT_LIMIT {
        return None;
    }
    let max_s = s0_s.abs().checked_add(n_i.checked_mul(max_t)?)?;
    if max_s > EXACT_LIMIT {
        return None;
    }

    // Exact closed-form sum in `i128`!
    let tri = n_i * (n_i - 1) / 2;
    let sum_t = n_i.checked_mul(t0_s)?.checked_add(tri.checked_mul(dp_s)?)?;
    let s_final_s = if sub_acc {
        s0_s.checked_sub(sum_t)?
    } else {
        s0_s.checked_add(sum_t)?
    };

    // Guard against `-0.0` ambiguity when final sum or x is zero.
    if s_final_s == 0 || (a.is_some_and(|av| av < 0.0) && (x0_i == 0 || x_last_i == 0)) {
        return None;
    }

    let s_final = (s_final_s as f64) * pow2_f64(e_all);
    let x_final = (x_end_i as f64) * pow2_f64(e_x);
    Some((s_final, x_final))
}

/// Estimates how many exact dyadic `ForFloat` steps `n <= BATCH_LIMIT` satisfy
/// `float_continues(x_n, limit, step)` without looping.
fn estimate_exact_float_steps(x0: f64, limit: f64, step: f64) -> Option<u64> {
    if !x0.is_finite() || !step.is_finite() || step == 0.0 || limit.is_nan() {
        return None;
    }
    if !float_continues(x0 + step, limit, step) {
        return Some(0);
    }
    let (mx0, ex0) = decompose_dyadic_poszero(x0)?;
    let (ms, es) = decompose_dyadic_poszero(step)?;
    let e_x = if mx0 != 0 { ex0.min(es) } else { es };
    if !(-900..=900).contains(&e_x) {
        return None;
    }
    let sh_x0 = if mx0 == 0 { 0 } else { ex0 - e_x };
    let sh_s = es - e_x;
    if sh_x0 > 53 || sh_s > 53 {
        return None;
    }
    let x0_i = (mx0 as i128) << sh_x0;
    let step_i = (ms as i128) << sh_s;

    let mut n = if limit.is_infinite() {
        BATCH_LIMIT
    } else {
        let est = (limit - x0) / step;
        if !est.is_finite() || est < 0.0 {
            return None;
        }
        if est >= BATCH_LIMIT as f64 {
            BATCH_LIMIT
        } else {
            est as u64
        }
    };
    if n == 0 {
        return Some(0);
    }
    // Verify `x_n` is exact in `f64` and satisfies `float_continues(x_n, limit, step)`.
    loop {
        let xn_i = x0_i + (n as i128) * step_i;
        if xn_i.abs() > (1i128 << 53) {
            return None;
        }
        let xn = (xn_i as f64) * pow2_f64(e_x);
        if float_continues(xn, limit, step) {
            return Some(n);
        }
        if n <= 1 {
            return Some(0);
        }
        n -= 1;
    }
}

fn exec_float_affine_for_float(
    affine: &FloatAffinePlan,
    fallback_ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: f64,
    limit: f64,
    step: f64,
) -> (u64, f64) {
    let a = affine.mul_a.map(|src| src.eval(i_slots, f_slots));
    let b = affine
        .add_b
        .map(|(src, sub_b)| (src.eval(i_slots, f_slots), sub_b));
    let acc_idx = usize::from(affine.acc_slot) & SLOT_MASK;
    let s0 = f_slots[acc_idx];

    // Fast path: provably zero-rounding exact-dyadic O(1) evaluation.
    if let Some(batch) = estimate_exact_float_steps(index, limit, step) {
        if batch == 0 {
            return (0, index);
        }
        let n_fast = if affine.has_extra_writes {
            batch - 1
        } else {
            batch
        };
        if let Some((s_mid, x_mid)) =
            try_exact_dyadic_float_affine(s0, index, step, n_fast, a, b, affine.sub_acc)
        {
            f_slots[acc_idx] = s_mid;
            let mut cur_x = x_mid;
            if affine.has_extra_writes {
                f_slots[0] = cur_x;
                exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
                cur_x += step;
            }
            return (batch, cur_x);
        }
    }

    // Exact sequential IEEE 754 `f64` loop (zero reassociation, zero FMA).
    let mut s = s0;
    let mut cur_x = index;
    let mut prev_x = index;
    let mut prev_s = s0;
    let mut committed = 0u64;
    for _ in 0..BATCH_LIMIT {
        let next_x = cur_x + step;
        if !float_continues(next_x, limit, step) {
            break;
        }
        prev_x = cur_x;
        prev_s = s;
        let mut t = cur_x;
        if let Some(av) = a {
            t *= av;
        }
        if let Some((bv, sub_b)) = b {
            t = if sub_b { t - bv } else { t + bv };
        }
        s = if affine.sub_acc { s - t } else { s + t };
        cur_x = next_x;
        committed += 1;
    }
    if committed > 0 {
        if affine.has_extra_writes {
            f_slots[0] = prev_x;
            f_slots[acc_idx] = prev_s;
            exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
        } else {
            f_slots[acc_idx] = s;
        }
    }
    (committed, cur_x)
}

fn exec_float_affine_for_int(
    affine: &FloatAffinePlan,
    fallback_ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: i64,
    step: i64,
    batch: u64,
) -> (u64, i64) {
    let a = affine.mul_a.map(|src| src.eval(i_slots, f_slots));
    let b = affine
        .add_b
        .map(|(src, sub_b)| (src.eval(i_slots, f_slots), sub_b));
    let acc_idx = usize::from(affine.acc_slot) & SLOT_MASK;
    let s0 = f_slots[acc_idx];

    let n_fast = if affine.has_extra_writes {
        batch - 1
    } else {
        batch
    };

    // Check if integer index stays within exact `f64` range (|i| <= 2^53) without wrapping.
    if n_fast > 0 {
        let end_i = (index as i128) + (n_fast as i128) * (step as i128);
        if (index as i128).abs() <= (1i128 << 53)
            && end_i.abs() <= (1i128 << 53)
            && (step as i128).abs() <= (1i128 << 53)
        {
            if let Some((s_mid, _)) = try_exact_dyadic_float_affine(
                s0,
                index as f64,
                step as f64,
                n_fast,
                a,
                b,
                affine.sub_acc,
            ) {
                f_slots[acc_idx] = s_mid;
                let mut cur_i = index.wrapping_add(step.wrapping_mul(n_fast as i64));
                if affine.has_extra_writes {
                    i_slots[0] = cur_i;
                    exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
                    cur_i = cur_i.wrapping_add(step);
                }
                return (batch, cur_i);
            }
        }
    }

    // Sequential native `f64` loop.
    let mut s = s0;
    let mut cur_i = index;
    for _ in 0..n_fast {
        let mut t = cur_i as f64;
        if let Some(av) = a {
            t *= av;
        }
        if let Some((bv, sub_b)) = b {
            t = if sub_b { t - bv } else { t + bv };
        }
        s = if affine.sub_acc { s - t } else { s + t };
        cur_i = cur_i.wrapping_add(step);
    }
    f_slots[acc_idx] = s;
    if affine.has_extra_writes {
        i_slots[0] = cur_i;
        exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
        cur_i = cur_i.wrapping_add(step);
    }
    (batch, cur_i)
}

// ---------------------------------------------------------------------------
// Tier 2: 4x-unrolled float rational/series accumulation (strictly left-to-right)

#[inline(always)]
fn eval_denom_step(x: f64, a: Option<f64>, b: Option<(f64, bool)>) -> f64 {
    let mut d = x;
    if let Some(av) = a {
        d *= av;
    }
    if let Some((bv, sub_b)) = b {
        d = if sub_b { d - bv } else { d + bv };
    }
    d
}

fn exec_float_rational_for_int(
    rat: &FloatRationalPlan,
    fallback_ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: i64,
    step: i64,
    batch: u64,
) -> (u64, i64) {
    let a = rat.mul_a.map(|src| src.eval(i_slots, f_slots));
    let b = rat
        .add_b
        .map(|(src, sub_b)| (src.eval(i_slots, f_slots), sub_b));
    let acc_idx = usize::from(rat.acc_slot) & SLOT_MASK;
    let mut s = f_slots[acc_idx];
    let mut num = rat.num_src.eval(i_slots, f_slots);
    let flip = rat.flip_num_slot.is_some();
    let sub_acc = rat.sub_acc;

    let n_fast = if rat.has_extra_writes {
        batch - 1
    } else {
        batch
    };
    let mut cur_i = index;
    let chunks = n_fast / 4;
    let rem = n_fast % 4;

    for _ in 0..chunks {
        let i0 = cur_i;
        let i1 = i0.wrapping_add(step);
        let i2 = i1.wrapping_add(step);
        let i3 = i2.wrapping_add(step);
        cur_i = i3.wrapping_add(step);

        let d0 = eval_denom_step(i0 as f64, a, b);
        let d1 = eval_denom_step(i1 as f64, a, b);
        let d2 = eval_denom_step(i2 as f64, a, b);
        let d3 = eval_denom_step(i3 as f64, a, b);

        let n0 = num;
        let n1 = if flip { -n0 } else { n0 };
        let n2 = if flip { -n1 } else { n1 };
        let n3 = if flip { -n2 } else { n2 };
        if flip {
            num = -n3;
        }

        let t0 = n0 / d0;
        let t1 = n1 / d1;
        let t2 = n2 / d2;
        let t3 = n3 / d3;

        // Strictly left-to-right IEEE 754 accumulation — zero reassociation.
        if sub_acc {
            s = (((s - t0) - t1) - t2) - t3;
        } else {
            s = (((s + t0) + t1) + t2) + t3;
        }
    }

    for _ in 0..rem {
        let d = eval_denom_step(cur_i as f64, a, b);
        let t = num / d;
        s = if sub_acc { s - t } else { s + t };
        if flip {
            num = -num;
        }
        cur_i = cur_i.wrapping_add(step);
    }

    f_slots[acc_idx] = s;
    if let Some(ns) = rat.flip_num_slot {
        f_slots[usize::from(ns) & SLOT_MASK] = num;
    }
    if rat.has_extra_writes {
        i_slots[0] = cur_i;
        exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
        cur_i = cur_i.wrapping_add(step);
    }
    (batch, cur_i)
}

fn exec_float_rational_for_float(
    rat: &FloatRationalPlan,
    fallback_ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: f64,
    limit: f64,
    step: f64,
) -> (u64, f64) {
    let a = rat.mul_a.map(|src| src.eval(i_slots, f_slots));
    let b = rat
        .add_b
        .map(|(src, sub_b)| (src.eval(i_slots, f_slots), sub_b));
    let acc_idx = usize::from(rat.acc_slot) & SLOT_MASK;
    let mut s = f_slots[acc_idx];
    let mut num = rat.num_src.eval(i_slots, f_slots);
    let flip = rat.flip_num_slot.is_some();
    let sub_acc = rat.sub_acc;

    let mut cur_x = index;
    let mut prev_x = index;
    let mut prev_s = s;
    let mut prev_num = num;
    let mut committed = 0u64;

    while committed + 4 <= BATCH_LIMIT {
        let x1 = cur_x + step;
        let x2 = x1 + step;
        let x3 = x2 + step;
        let x4 = x3 + step;
        if !(float_continues(x1, limit, step)
            && float_continues(x2, limit, step)
            && float_continues(x3, limit, step)
            && float_continues(x4, limit, step))
        {
            break;
        }
        let d0 = eval_denom_step(cur_x, a, b);
        let d1 = eval_denom_step(x1, a, b);
        let d2 = eval_denom_step(x2, a, b);
        let d3 = eval_denom_step(x3, a, b);

        let n0 = num;
        let n1 = if flip { -n0 } else { n0 };
        let n2 = if flip { -n1 } else { n1 };
        let n3 = if flip { -n2 } else { n2 };

        let t0 = n0 / d0;
        let t1 = n1 / d1;
        let t2 = n2 / d2;
        let t3 = n3 / d3;

        let s_before_last = if sub_acc {
            ((s - t0) - t1) - t2
        } else {
            ((s + t0) + t1) + t2
        };
        prev_x = x3;
        prev_s = s_before_last;
        prev_num = n3;
        s = if sub_acc {
            s_before_last - t3
        } else {
            s_before_last + t3
        };
        if flip {
            num = -n3;
        }
        cur_x = x4;
        committed += 4;
    }

    while committed < BATCH_LIMIT {
        let next_x = cur_x + step;
        if !float_continues(next_x, limit, step) {
            break;
        }
        prev_x = cur_x;
        prev_s = s;
        prev_num = num;
        let d = eval_denom_step(cur_x, a, b);
        let t = num / d;
        s = if sub_acc { s - t } else { s + t };
        if flip {
            num = -num;
        }
        cur_x = next_x;
        committed += 1;
    }

    if committed > 0 {
        if rat.has_extra_writes {
            f_slots[0] = prev_x;
            f_slots[acc_idx] = prev_s;
            if let Some(ns) = rat.flip_num_slot {
                f_slots[usize::from(ns) & SLOT_MASK] = prev_num;
            }
            exec_ops_infallible_once(fallback_ops, i_slots, f_slots);
        } else {
            f_slots[acc_idx] = s;
            if let Some(ns) = rat.flip_num_slot {
                f_slots[usize::from(ns) & SLOT_MASK] = num;
            }
        }
    }
    (committed, cur_x)
}

// ---------------------------------------------------------------------------
// Tier 3: General unboxed register-IR executor (infallible + fallible)

/// Executes `ops` once out-of-line for the final-iteration temporary-register
/// writeback of specialized Tier 1/2 plans, avoiding inlining the full opcode
/// switch into every specialized branch of [`exec_compiled_plan`].
#[inline(never)]
fn exec_ops_infallible_once(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
) {
    exec_ops_infallible(ops, i_slots, f_slots);
}

#[inline(always)]
fn exec_ops_infallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
) {
    for &op in ops {
        let d = usize::from(op.dst) & SLOT_MASK;
        let l = usize::from(op.lhs) & SLOT_MASK;
        let r = usize::from(op.rhs) & SLOT_MASK;
        match op.kind {
            TypedOpKind::MoveI => i_slots[d] = i_slots[l],
            TypedOpKind::LoadI => i_slots[d] = op.imm as i64,
            TypedOpKind::AddII => i_slots[d] = i_slots[l].wrapping_add(i_slots[r]),
            TypedOpKind::SubII => i_slots[d] = i_slots[l].wrapping_sub(i_slots[r]),
            TypedOpKind::MulII => i_slots[d] = i_slots[l].wrapping_mul(i_slots[r]),
            TypedOpKind::BAndII => i_slots[d] = i_slots[l] & i_slots[r],
            TypedOpKind::BOrII => i_slots[d] = i_slots[l] | i_slots[r],
            TypedOpKind::BXorII => i_slots[d] = i_slots[l] ^ i_slots[r],
            TypedOpKind::ShlII => i_slots[d] = shiftl(i_slots[l], i_slots[r]),
            TypedOpKind::ShrII => i_slots[d] = shiftr(i_slots[l], i_slots[r]),
            TypedOpKind::AddIC => i_slots[d] = i_slots[l].wrapping_add(op.imm as i64),
            TypedOpKind::SubIC => i_slots[d] = i_slots[l].wrapping_sub(op.imm as i64),
            TypedOpKind::MulIC => i_slots[d] = i_slots[l].wrapping_mul(op.imm as i64),
            TypedOpKind::IDivIC => {
                // Non-zero constant guaranteed when `can_fail == false`.
                i_slots[d] = idiv(i_slots[l], op.imm as i64).unwrap_or(0);
            }
            TypedOpKind::ModIC => {
                i_slots[d] = imod(i_slots[l], op.imm as i64).unwrap_or(0);
            }
            TypedOpKind::BAndIC => i_slots[d] = i_slots[l] & (op.imm as i64),
            TypedOpKind::BOrIC => i_slots[d] = i_slots[l] | (op.imm as i64),
            TypedOpKind::BXorIC => i_slots[d] = i_slots[l] ^ (op.imm as i64),
            TypedOpKind::ShlIC => i_slots[d] = shiftl(i_slots[l], op.imm as i64),
            TypedOpKind::ShrIC => i_slots[d] = shiftr(i_slots[l], op.imm as i64),
            TypedOpKind::ShlCI => i_slots[d] = shiftl(op.imm as i64, i_slots[l]),
            TypedOpKind::UnmI => i_slots[d] = i_slots[l].wrapping_neg(),
            TypedOpKind::BNotI => i_slots[d] = !i_slots[l],
            TypedOpKind::MoveF => f_slots[d] = f_slots[l],
            TypedOpKind::LoadF => f_slots[d] = f64::from_bits(op.imm),
            TypedOpKind::I2F => f_slots[d] = i_slots[l] as f64,
            TypedOpKind::AddFF => f_slots[d] = f_slots[l] + f_slots[r],
            TypedOpKind::SubFF => f_slots[d] = f_slots[l] - f_slots[r],
            TypedOpKind::MulFF => f_slots[d] = f_slots[l] * f_slots[r],
            TypedOpKind::DivFF => f_slots[d] = f_slots[l] / f_slots[r],
            TypedOpKind::IDivFF => f_slots[d] = floor(f_slots[l] / f_slots[r]),
            TypedOpKind::ModFF => f_slots[d] = fmod(f_slots[l], f_slots[r]),
            TypedOpKind::PowFF => f_slots[d] = pow(f_slots[l], f_slots[r]),
            TypedOpKind::AddFC => f_slots[d] = f_slots[l] + f64::from_bits(op.imm),
            TypedOpKind::SubFC => f_slots[d] = f_slots[l] - f64::from_bits(op.imm),
            TypedOpKind::MulFC => f_slots[d] = f_slots[l] * f64::from_bits(op.imm),
            TypedOpKind::DivFC => f_slots[d] = f_slots[l] / f64::from_bits(op.imm),
            TypedOpKind::IDivFC => f_slots[d] = floor(f_slots[l] / f64::from_bits(op.imm)),
            TypedOpKind::ModFC => f_slots[d] = fmod(f_slots[l], f64::from_bits(op.imm)),
            TypedOpKind::PowFC => f_slots[d] = pow(f_slots[l], f64::from_bits(op.imm)),
            TypedOpKind::UnmF => f_slots[d] = -f_slots[l],
            TypedOpKind::IDivII | TypedOpKind::ModII | TypedOpKind::F2IExact => {
                unreachable!("fallible op in infallible plan")
            }
        }
    }
}

/// Runs one iteration of `ops`; returns `false` if a fallible op (`IDiv`, `Mod`
/// by zero, or `F2IExact` failure) triggers a side exit.
#[inline(always)]
fn exec_ops_fallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
) -> bool {
    for &op in ops {
        let d = usize::from(op.dst) & SLOT_MASK;
        let l = usize::from(op.lhs) & SLOT_MASK;
        let r = usize::from(op.rhs) & SLOT_MASK;
        match op.kind {
            TypedOpKind::MoveI => i_slots[d] = i_slots[l],
            TypedOpKind::LoadI => i_slots[d] = op.imm as i64,
            TypedOpKind::AddII => i_slots[d] = i_slots[l].wrapping_add(i_slots[r]),
            TypedOpKind::SubII => i_slots[d] = i_slots[l].wrapping_sub(i_slots[r]),
            TypedOpKind::MulII => i_slots[d] = i_slots[l].wrapping_mul(i_slots[r]),
            TypedOpKind::IDivII => {
                let Some(v) = idiv(i_slots[l], i_slots[r]) else {
                    return false;
                };
                i_slots[d] = v;
            }
            TypedOpKind::ModII => {
                let Some(v) = imod(i_slots[l], i_slots[r]) else {
                    return false;
                };
                i_slots[d] = v;
            }
            TypedOpKind::BAndII => i_slots[d] = i_slots[l] & i_slots[r],
            TypedOpKind::BOrII => i_slots[d] = i_slots[l] | i_slots[r],
            TypedOpKind::BXorII => i_slots[d] = i_slots[l] ^ i_slots[r],
            TypedOpKind::ShlII => i_slots[d] = shiftl(i_slots[l], i_slots[r]),
            TypedOpKind::ShrII => i_slots[d] = shiftr(i_slots[l], i_slots[r]),
            TypedOpKind::AddIC => i_slots[d] = i_slots[l].wrapping_add(op.imm as i64),
            TypedOpKind::SubIC => i_slots[d] = i_slots[l].wrapping_sub(op.imm as i64),
            TypedOpKind::MulIC => i_slots[d] = i_slots[l].wrapping_mul(op.imm as i64),
            TypedOpKind::IDivIC => {
                let Some(v) = idiv(i_slots[l], op.imm as i64) else {
                    return false;
                };
                i_slots[d] = v;
            }
            TypedOpKind::ModIC => {
                let Some(v) = imod(i_slots[l], op.imm as i64) else {
                    return false;
                };
                i_slots[d] = v;
            }
            TypedOpKind::BAndIC => i_slots[d] = i_slots[l] & (op.imm as i64),
            TypedOpKind::BOrIC => i_slots[d] = i_slots[l] | (op.imm as i64),
            TypedOpKind::BXorIC => i_slots[d] = i_slots[l] ^ (op.imm as i64),
            TypedOpKind::ShlIC => i_slots[d] = shiftl(i_slots[l], op.imm as i64),
            TypedOpKind::ShrIC => i_slots[d] = shiftr(i_slots[l], op.imm as i64),
            TypedOpKind::ShlCI => i_slots[d] = shiftl(op.imm as i64, i_slots[l]),
            TypedOpKind::UnmI => i_slots[d] = i_slots[l].wrapping_neg(),
            TypedOpKind::BNotI => i_slots[d] = !i_slots[l],
            TypedOpKind::F2IExact => {
                let Some(v) = float_to_int(f_slots[l], F2I::Exact) else {
                    return false;
                };
                i_slots[d] = v;
            }
            TypedOpKind::MoveF => f_slots[d] = f_slots[l],
            TypedOpKind::LoadF => f_slots[d] = f64::from_bits(op.imm),
            TypedOpKind::I2F => f_slots[d] = i_slots[l] as f64,
            TypedOpKind::AddFF => f_slots[d] = f_slots[l] + f_slots[r],
            TypedOpKind::SubFF => f_slots[d] = f_slots[l] - f_slots[r],
            TypedOpKind::MulFF => f_slots[d] = f_slots[l] * f_slots[r],
            TypedOpKind::DivFF => f_slots[d] = f_slots[l] / f_slots[r],
            TypedOpKind::IDivFF => f_slots[d] = floor(f_slots[l] / f_slots[r]),
            TypedOpKind::ModFF => f_slots[d] = fmod(f_slots[l], f_slots[r]),
            TypedOpKind::PowFF => f_slots[d] = pow(f_slots[l], f_slots[r]),
            TypedOpKind::AddFC => f_slots[d] = f_slots[l] + f64::from_bits(op.imm),
            TypedOpKind::SubFC => f_slots[d] = f_slots[l] - f64::from_bits(op.imm),
            TypedOpKind::MulFC => f_slots[d] = f_slots[l] * f64::from_bits(op.imm),
            TypedOpKind::DivFC => f_slots[d] = f_slots[l] / f64::from_bits(op.imm),
            TypedOpKind::IDivFC => f_slots[d] = floor(f_slots[l] / f64::from_bits(op.imm)),
            TypedOpKind::ModFC => f_slots[d] = fmod(f_slots[l], f64::from_bits(op.imm)),
            TypedOpKind::PowFC => f_slots[d] = pow(f_slots[l], f64::from_bits(op.imm)),
            TypedOpKind::UnmF => f_slots[d] = -f_slots[l],
        }
    }
    true
}

fn exec_general_for_int_infallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: i64,
    step: i64,
    batch: u64,
) -> i64 {
    let mut cur_idx = index;
    for _ in 0..batch {
        i_slots[0] = cur_idx;
        exec_ops_infallible(ops, i_slots, f_slots);
        cur_idx = cur_idx.wrapping_add(step);
    }
    cur_idx
}

#[allow(clippy::too_many_arguments)]
fn exec_general_for_int_fallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    n_i: u8,
    n_f: u8,
    index: i64,
    step: i64,
    batch: u64,
) -> (u64, i64) {
    let ni = usize::from(n_i).min(MAX_SLOTS);
    let nf = usize::from(n_f).min(MAX_SLOTS);
    let mut saved_i = [0i64; MAX_SLOTS];
    let mut saved_f = [0.0f64; MAX_SLOTS];
    let mut cur_idx = index;
    let mut committed = 0u64;

    for _ in 0..batch {
        i_slots[0] = cur_idx;
        saved_i[..ni].copy_from_slice(&i_slots[..ni]);
        saved_f[..nf].copy_from_slice(&f_slots[..nf]);
        if !exec_ops_fallible(ops, i_slots, f_slots) {
            i_slots[..ni].copy_from_slice(&saved_i[..ni]);
            f_slots[..nf].copy_from_slice(&saved_f[..nf]);
            return (committed, cur_idx);
        }
        cur_idx = cur_idx.wrapping_add(step);
        committed += 1;
    }
    (committed, cur_idx)
}

fn exec_general_for_float_infallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    index: f64,
    limit: f64,
    step: f64,
) -> (u64, f64) {
    let mut cur_x = index;
    let mut committed = 0u64;
    for _ in 0..BATCH_LIMIT {
        let next_x = cur_x + step;
        if !float_continues(next_x, limit, step) {
            break;
        }
        f_slots[0] = cur_x;
        exec_ops_infallible(ops, i_slots, f_slots);
        cur_x = next_x;
        committed += 1;
    }
    (committed, cur_x)
}

#[allow(clippy::too_many_arguments)]
fn exec_general_for_float_fallible(
    ops: &[TypedOp],
    i_slots: &mut [i64; MAX_SLOTS],
    f_slots: &mut [f64; MAX_SLOTS],
    n_i: u8,
    n_f: u8,
    index: f64,
    limit: f64,
    step: f64,
) -> (u64, f64) {
    let ni = usize::from(n_i).min(MAX_SLOTS);
    let nf = usize::from(n_f).min(MAX_SLOTS);
    let mut saved_i = [0i64; MAX_SLOTS];
    let mut saved_f = [0.0f64; MAX_SLOTS];
    let mut cur_x = index;
    let mut committed = 0u64;

    for _ in 0..BATCH_LIMIT {
        let next_x = cur_x + step;
        if !float_continues(next_x, limit, step) {
            break;
        }
        f_slots[0] = cur_x;
        saved_i[..ni].copy_from_slice(&i_slots[..ni]);
        saved_f[..nf].copy_from_slice(&f_slots[..nf]);
        if !exec_ops_fallible(ops, i_slots, f_slots) {
            i_slots[..ni].copy_from_slice(&saved_i[..ni]);
            f_slots[..nf].copy_from_slice(&saved_f[..nf]);
            return (committed, cur_x);
        }
        cur_x = next_x;
        committed += 1;
    }
    (committed, cur_x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomics::AtomicBool;
    use crate::compile::opcodes::{OFFSET_SBX, TagMethod, create_abck, create_abx, int2sc};
    use crate::heap::Heap;
    use crate::vm::hotloop::execute_kernel;

    fn make_ctx<'a>(
        kind: BackedgeKind,
        code: &'a [u32],
        constants: &'a [Value],
    ) -> RecognizeCtx<'a> {
        RecognizeCtx {
            kind,
            code,
            constants,
            backedge_pc: code.len(),
            loop_start: 0,
            instr: *code.last().unwrap(),
        }
    }

    #[test]
    fn recognizes_every_supported_opcode_for_int_and_float_loops() {
        let consts = [Value::Integer(7), Value::Float(2.5), Value::Integer(3)];
        let backedge = |len: usize| create_abx(OpCode::ForLoop, 10, len as u32);
        let mm = |op: OpCode, tm: TagMethod| create_abck(op, 0, 1, tm as u32, 0);

        let bodies: &[(&str, Vec<u32>)] = &[
            ("MOVE", alloc::vec![create_abck(OpCode::Move, 0, 12, 0, 0)]),
            (
                "LOADI",
                alloc::vec![create_abx(OpCode::LoadI, 0, (42 + OFFSET_SBX) as u32)],
            ),
            (
                "LOADF",
                alloc::vec![create_abx(OpCode::LoadF, 0, (-5 + OFFSET_SBX) as u32)],
            ),
            ("LOADK_int", alloc::vec![create_abx(OpCode::LoadK, 0, 0)]),
            ("LOADK_flt", alloc::vec![create_abx(OpCode::LoadK, 0, 1)]),
            (
                "ADD",
                alloc::vec![
                    create_abck(OpCode::Add, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Add)
                ],
            ),
            (
                "SUB",
                alloc::vec![
                    create_abck(OpCode::Sub, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Sub)
                ],
            ),
            (
                "MUL",
                alloc::vec![
                    create_abck(OpCode::Mul, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Mul)
                ],
            ),
            (
                "DIV",
                alloc::vec![
                    create_abck(OpCode::Div, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Div)
                ],
            ),
            (
                "IDIV",
                alloc::vec![
                    create_abck(OpCode::IDiv, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::IDiv)
                ],
            ),
            (
                "MOD",
                alloc::vec![
                    create_abck(OpCode::Mod, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Mod)
                ],
            ),
            (
                "POW",
                alloc::vec![
                    create_abck(OpCode::Pow, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Pow)
                ],
            ),
            (
                "BAND",
                alloc::vec![
                    create_abck(OpCode::BAnd, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::BAnd)
                ],
            ),
            (
                "BOR",
                alloc::vec![
                    create_abck(OpCode::BOr, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::BOr)
                ],
            ),
            (
                "BXOR",
                alloc::vec![
                    create_abck(OpCode::BXor, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::BXor)
                ],
            ),
            (
                "SHL",
                alloc::vec![
                    create_abck(OpCode::Shl, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Shl)
                ],
            ),
            (
                "SHR",
                alloc::vec![
                    create_abck(OpCode::Shr, 0, 0, 12, 0),
                    mm(OpCode::MmBin, TagMethod::Shr)
                ],
            ),
            (
                "ADDI",
                alloc::vec![
                    create_abck(OpCode::AddI, 0, 12, int2sc(-3), 0),
                    mm(OpCode::MmBinI, TagMethod::Add)
                ],
            ),
            (
                "SHLI",
                alloc::vec![
                    create_abck(OpCode::ShlI, 0, 12, int2sc(1), 0),
                    mm(OpCode::MmBinI, TagMethod::Shl)
                ],
            ),
            (
                "SHRI",
                alloc::vec![
                    create_abck(OpCode::ShrI, 0, 12, int2sc(2), 0),
                    mm(OpCode::MmBinI, TagMethod::Shr)
                ],
            ),
            (
                "ADDK",
                alloc::vec![
                    create_abck(OpCode::AddK, 0, 12, 0, 0),
                    mm(OpCode::MmBinK, TagMethod::Add)
                ],
            ),
            (
                "SUBK",
                alloc::vec![
                    create_abck(OpCode::SubK, 0, 12, 1, 0),
                    mm(OpCode::MmBinK, TagMethod::Sub)
                ],
            ),
            (
                "MULK",
                alloc::vec![
                    create_abck(OpCode::MulK, 0, 12, 1, 0),
                    mm(OpCode::MmBinK, TagMethod::Mul)
                ],
            ),
            (
                "MODK",
                alloc::vec![
                    create_abck(OpCode::ModK, 0, 12, 2, 0),
                    mm(OpCode::MmBinK, TagMethod::Mod)
                ],
            ),
            (
                "POWK",
                alloc::vec![
                    create_abck(OpCode::PowK, 0, 12, 1, 0),
                    mm(OpCode::MmBinK, TagMethod::Pow)
                ],
            ),
            (
                "DIVK",
                alloc::vec![
                    create_abck(OpCode::DivK, 0, 12, 1, 0),
                    mm(OpCode::MmBinK, TagMethod::Div)
                ],
            ),
            (
                "IDIVK",
                alloc::vec![
                    create_abck(OpCode::IDivK, 0, 12, 2, 0),
                    mm(OpCode::MmBinK, TagMethod::IDiv)
                ],
            ),
            (
                "BANDK",
                alloc::vec![
                    create_abck(OpCode::BAndK, 0, 12, 0, 0),
                    mm(OpCode::MmBinK, TagMethod::BAnd)
                ],
            ),
            (
                "BORK",
                alloc::vec![
                    create_abck(OpCode::BOrK, 0, 12, 0, 0),
                    mm(OpCode::MmBinK, TagMethod::BOr)
                ],
            ),
            (
                "BXORK",
                alloc::vec![
                    create_abck(OpCode::BXorK, 0, 12, 0, 0),
                    mm(OpCode::MmBinK, TagMethod::BXor)
                ],
            ),
            ("UNM", alloc::vec![create_abck(OpCode::Unm, 0, 12, 0, 0)]),
            ("BNOT", alloc::vec![create_abck(OpCode::BNot, 0, 12, 0, 0)]),
        ];

        for (name, body) in bodies {
            let mut code = body.clone();
            code.push(backedge(code.len() + 1));
            for kind in [BackedgeKind::ForInt, BackedgeKind::ForFloat] {
                let ctx = make_ctx(kind, &code, &consts);
                assert!(
                    matches!(recognize(&ctx), Some(LoopKernel::Arith(_))),
                    "expected {name} to be recognized for {kind:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_invalid_bodies_and_control_register_accesses() {
        let consts = [Value::Boolean(true), Value::Nil];
        let backedge = |len: usize| create_abx(OpCode::ForLoop, 2, len as u32);

        // Non-numeric LOADK
        let code = alloc::vec![create_abx(OpCode::LoadK, 0, 0), backedge(2)];
        assert!(recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).is_none());

        // Missing MMBIN companion
        let code = alloc::vec![create_abck(OpCode::Add, 0, 0, 4, 0), backedge(2)];
        assert!(recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).is_none());

        // Wrong MMBIN companion (MmBinI instead of MmBin)
        let code = alloc::vec![
            create_abck(OpCode::Add, 0, 0, 4, 0),
            create_abck(OpCode::MmBinI, 0, 4, TagMethod::Add as u32, 0),
            backedge(3),
        ];
        assert!(recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).is_none());

        // Writing to control registers (base=2, base+1=3, base+2=4)
        for dst in [2u32, 3, 4] {
            let code = alloc::vec![
                create_abx(OpCode::LoadI, dst, OFFSET_SBX as u32),
                backedge(2)
            ];
            assert!(recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).is_none());
        }

        // Reading hidden control registers (base=2, base+1=3)
        for src in [2u32, 3] {
            let code = alloc::vec![create_abck(OpCode::Move, 0, src, 0, 0), backedge(2)];
            assert!(recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).is_none());
        }

        // Wrong BackedgeKind
        let code = alloc::vec![create_abck(OpCode::Move, 0, 4, 0, 0), backedge(2)];
        assert!(recognize(&make_ctx(BackedgeKind::TFor, &code, &consts)).is_none());
        assert!(recognize(&make_ctx(BackedgeKind::Jump, &code, &consts)).is_none());
    }

    #[test]
    fn mid_batch_idiv_and_f2i_side_exits_commit_whole_iterations_only() {
        // r0 = r0 + (100 // (5 - i))
        // For i = 1..4: d = 4, 3, 2, 1 -> quotients 25, 33, 50, 100 (sum = 208).
        // At i = 5: d = 0 -> must side-exit BEFORE committing i = 5!
        let consts = [Value::Integer(5), Value::Integer(100)];
        let backedge = create_abx(OpCode::ForLoop, 1, 9);
        let code = alloc::vec![
            create_abx(OpCode::LoadK, 4, 0),      // r4 = 5
            create_abck(OpCode::Sub, 4, 4, 3, 0), // r4 = 5 - i
            create_abck(OpCode::MmBin, 4, 3, TagMethod::Sub as u32, 0),
            create_abx(OpCode::LoadK, 5, 1),       // r5 = 100
            create_abck(OpCode::IDiv, 5, 5, 4, 0), // r5 = 100 // r4
            create_abck(OpCode::MmBin, 5, 4, TagMethod::IDiv as u32, 0),
            create_abck(OpCode::Add, 0, 0, 5, 0), // r0 = r0 + r5
            create_abck(OpCode::MmBin, 0, 5, TagMethod::Add as u32, 0),
            backedge,
        ];
        let kernel = recognize(&make_ctx(BackedgeKind::ForInt, &code, &consts)).unwrap();
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Integer(0);
        regs[1] = Value::Integer(10); // remaining
        regs[2] = Value::Integer(1); // step
        regs[3] = Value::Integer(1); // start i = 1
        let before = heap.total_bytes();
        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &consts,
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ectx), ExecOutcome::Continue);
        assert_eq!(heap.total_bytes(), before);
        // 4 iterations (i = 1..=4) committed; halted at i = 5 with remaining = 6.
        assert!(matches!(regs[0], Value::Integer(208)));
        assert!(matches!(regs[1], Value::Integer(6)));
        assert!(matches!(regs[3], Value::Integer(5)));
        // Re-running at i = 5 fails on iteration 0 and leaves every register untouched!
        let snapshot = regs;
        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &consts,
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ectx), ExecOutcome::Continue);
        assert_eq!(regs[0].to_bits_for_test(), snapshot[0].to_bits_for_test());
        assert_eq!(regs[1].to_bits_for_test(), snapshot[1].to_bits_for_test());
        assert_eq!(regs[3].to_bits_for_test(), snapshot[3].to_bits_for_test());
    }

    trait ValueTestExt {
        fn to_bits_for_test(self) -> (u8, u64);
    }
    impl ValueTestExt for Value {
        fn to_bits_for_test(self) -> (u8, u64) {
            match self {
                Value::Integer(n) => (1, n as u64),
                Value::Float(f) => (2, f.to_bits()),
                Value::Nil => (0, 0),
                _ => (3, 0),
            }
        }
    }

    #[test]
    fn exact_dyadic_matches_sequential_ieee754_bit_for_bit() {
        for &(s0, x0, step, n, a, b, sub_acc) in &[
            (
                0.0,
                1.0,
                1.0,
                4096u64,
                Some(0.25),
                Some((1.5, false)),
                false,
            ),
            (
                10.5,
                100.0,
                -0.5,
                200,
                Some(0.125),
                Some((0.25, true)),
                true,
            ),
            (0.0, 1.0, 0.25, 1000, None, Some((2.0, false)), false),
            (5.0, -50.0, 1.0, 100, Some(2.0), None, false),
        ] {
            let (s_fast, x_fast) = try_exact_dyadic_float_affine(s0, x0, step, n, a, b, sub_acc)
                .expect("expected exact dyadic path to succeed");
            let mut s_seq = s0;
            let mut x_seq = x0;
            for _ in 0..n {
                let mut t = x_seq;
                if let Some(av) = a {
                    t *= av;
                }
                if let Some((bv, sub_b)) = b {
                    t = if sub_b { t - bv } else { t + bv };
                }
                s_seq = if sub_acc { s_seq - t } else { s_seq + t };
                x_seq += step;
            }
            assert_eq!(s_fast.to_bits(), s_seq.to_bits());
            assert_eq!(x_fast.to_bits(), x_seq.to_bits());
        }

        // Cases that MUST decline exact dyadic folding and use sequential IEEE 754:
        // 1. `-0.0` input
        assert!(try_exact_dyadic_float_affine(-0.0, 1.0, 1.0, 10, None, None, false).is_none());
        // 2. Non-dyadic `0.1` over large batch (rounding occurs)
        assert!(
            try_exact_dyadic_float_affine(
                0.0,
                1.0,
                1.0,
                1000,
                Some(0.1),
                Some((0.3, false)),
                false
            )
            .is_none()
        );
        // 3. Magnitude exceeding 2^53 (9.0072e15)
        assert!(
            try_exact_dyadic_float_affine(9.01e15, 1.0, 1.0, 4096, Some(1.0), None, false)
                .is_none()
        );
    }
}
