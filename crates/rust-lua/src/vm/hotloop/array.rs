//! Recognizer and executor for numeric `for` loops over table array parts (#123).
//!
//! Accepts straight-line integer numeric `for` bodies (`BackedgeKind::ForInt`)
//! combining arithmetic/bitwise operations with `GETI`, `SETI`, `GETTABLE`,
//! `SETTABLE` (integer key register), `GETUPVAL`/`MOVE` of tables, and `LEN`
//! of loop-invariant tables.
//!
//! Semantics match `luaV_execute`, `luaH_getint`, `luaH_getn`, `luaO_rawarith`,
//! `luaV_idiv`, `luaV_mod`, `luaV_modf`, `luaV_shiftl`, `luai_numpow`,
//! `luai_numidiv`, and `luaC_barrierback` in Lua 5.5.1 (`lvm.c`, `ltable.c`,
//! `lgc.c`).
//!
//! # Side-exit and safety contract
//!
//! - **Metatable guards**: read tables have no metatable or no `__index`;
//!   write tables have no metatable or no `__newindex`; `LEN` tables have no
//!   metatable or no `__len`. Any table whose metatable carries the relevant
//!   metamethod side-exits before that iteration.
//! - **Array bounds & layout guards**: every `GETI`/`SETI`/`GETTABLE`/`SETTABLE`
//!   key must be an integer inside `1..=table.array_size()`. Keys outside the
//!   array part (including keys that would trigger a resize), non-integer keys,
//!   and any write of `nil` side-exit before that iteration.
//! - **GC barriers**: every table store of a collectable value applies the
//!   backward barrier (`Heap::table_set_array_slot` / `Heap::table_array_batch_mut`),
//!   preserving both incremental and generational GC invariants.
//! - **Whole-iteration commit**: specialized fast tiers validate all element
//!   tags before mutating a chunk, and the general IR snapshots scratch slots
//!   and rolls back any table writes of a failing iteration via a stack-local
//!   undo log (zero heap allocation).
//!
//! # Execution tiers
//!
//! 1. **`FastPlan::ReadSum`** — contiguous slice accumulation `acc = acc +/- t[i]`
//!    for `step == +/- 1`. Integer accumulators use 4×-unrolled wrapping
//!    `Z / 2^64 Z` addition (provably bit-identical because `(Z / 2^64 Z, +)` is
//!    an abelian group). Float accumulators run strictly left-to-right with zero
//!    reassociation.
//! 2. **`FastPlan::AffineFill`** — contiguous slice fills `t[i] = const` or
//!    `t[i] = c_i * i + c_0` for `step == +/- 1` (4×-unrolled for integer affine
//!    fills, `slice.fill` for constant fills, with GC barrier when storing a
//!    collectable constant).
//! 3. **`FastPlan::AffineRmw`** — contiguous in-place read-modify-write
//!    `t[i] = t[i] * mul + add` (and `t[i] = t[i] +/- add`) for `step == +/- 1`.
//!    Integer RMW unrolls 4× and mutates the `i64` payload in place without
//!    rewriting tags or running GC barriers.
//! 4. **`General`** — compact `[Value; 32]` register-IR executor supporting
//!    arbitrary recognized combinations of arithmetic, bitwise ops, `GETI`,
//!    `SETI`, `GETTABLE`, `SETTABLE`, `GETUPVAL`, `MOVE`, `LEN`, multiple
//!    tables, aliasing, and dynamic tables, with exact rollback on mid-iteration
//!    side-exit (it saves only `ArrayKernel::restore`'s slots per iteration).
//!    It runs only as the fallback of the three plans above (a guard they
//!    check per batch fails, or `step` is not +/- 1): a loop with no
//!    specialized plan is not compiled, because the general IR runs it
//!    slower than the threaded interpreter (#157, `docs/hot-loops.md`).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;

use crate::compile::opcodes::{
    OpCode, TagMethod, arg_a, arg_b, arg_bx, arg_c, arg_k, arg_sbx, arg_sc, get_opcode,
};
use crate::heap::{Gc, Heap};
use crate::number::{F2I, float_to_int, floor, fmod, idiv, imod, pow, shiftl, shiftr};
use crate::table::{SlotMut, Table, int_key_index};
use crate::value::{Upvalue, Value};

use super::{
    BATCH_LIMIT, BackedgeEnv, BackedgeKind, ExecCtx, ExecOutcome, LoopKernel, RecognizeCtx,
};

/// Maximum number of decoded body operations (excluding `MMBIN*` companions).
const MAX_BODY_OPS: usize = 64;

/// Maximum number of distinct Lua registers mapped into the scratch array.
/// Power of two so `slot & SLOT_MASK` eliminates bounds checks safely.
const MAX_SLOTS: usize = 32;
const SLOT_MASK: usize = MAX_SLOTS - 1;

/// Maximum number of distinct upvalues referenced in one recognized body.
const MAX_UPVALS: usize = 16;

/// Maximum number of distinct loop-invariant tables tracked at batch entry.
const MAX_INV_TABLES: usize = 16;

/// Maximum number of table writes (`SETI`/`SETTABLE`) in one iteration (bounds
/// the stack-local undo log).
const MAX_WRITES: usize = 16;

/// Maximum number of `LEN` operations in one recognized body.
const MAX_LENS: usize = 16;

/// Bit flags describing how a loop-invariant table is used in the body.
pub(super) const USE_READ: u8 = 1 << 0;
pub(super) const USE_WRITE: u8 = 1 << 1;
const USE_LEN: u8 = 1 << 2;

/// Exact IEEE 754 `f64` bit pattern wrapper so kernel descriptors derive `Eq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FloatBits(u64);

impl FloatBits {
    #[inline(always)]
    fn from_f64(v: f64) -> Self {
        Self(v.to_bits())
    }

    #[inline(always)]
    pub(super) fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

/// Binary arithmetic or bitwise operator decoded from Lua 5.5 bytecode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum BinOp {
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

/// Loop-invariant source of a table (or scalar) value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InvariantSrc {
    /// Live-in register that is never written anywhere in the loop body (and `!= idx_reg`).
    Reg(u8),
    /// Closure upvalue index (loaded via `GETUPVAL`, possibly copied via `MOVE`).
    Upval(u8),
}

/// RHS value source for `SETI` / `SETTABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValSrc {
    Reg(u8),
    Const(u8),
}

/// Compact RHS value source using mapped scratch slot indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotValSrc {
    Slot(u8),
    Const(u8),
}

/// One decoded straight-line instruction from a numeric `for` table-array body.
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
    LoadConst {
        dst: u8,
        k_idx: u16,
    },
    GetUpval {
        dst: u8,
        uv: u8,
    },
    BinRR {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: u8,
    },
    BinRI {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: i64,
    },
    BinRF {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: FloatBits,
    },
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
    GetI {
        dst: u8,
        tbl: u8,
        key: u8,
    },
    SetI {
        tbl: u8,
        key: u8,
        val: ValSrc,
    },
    GetTable {
        dst: u8,
        tbl: u8,
        key_reg: u8,
    },
    SetTable {
        tbl: u8,
        key_reg: u8,
        val: ValSrc,
    },
    Len {
        dst: u8,
        tbl: u8,
    },
}

/// One compiled operation in the general `[Value; MAX_SLOTS]` register IR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IrOp {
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
    LoadConst {
        dst: u8,
        k_idx: u16,
    },
    LoadUpval {
        dst: u8,
        uv_slot: u8,
    },
    BinRR {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: u8,
    },
    BinRI {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: i64,
    },
    BinRF {
        op: BinOp,
        dst: u8,
        lhs: u8,
        rhs: FloatBits,
    },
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
    GetI {
        dst: u8,
        tbl_slot: u8,
        inv_tbl: u8,
        key: u8,
    },
    SetI {
        tbl_slot: u8,
        inv_tbl: u8,
        key: u8,
        val: SlotValSrc,
    },
    GetTable {
        dst: u8,
        tbl_slot: u8,
        inv_tbl: u8,
        key_slot: u8,
    },
    SetTable {
        tbl_slot: u8,
        inv_tbl: u8,
        key_slot: u8,
        val: SlotValSrc,
    },
    Len {
        dst: u8,
        len_idx: u8,
    },
}

impl IrOp {
    /// The slot the op writes, if any.
    fn dst(self) -> Option<u8> {
        match self {
            IrOp::Move { dst, .. }
            | IrOp::LoadInt { dst, .. }
            | IrOp::LoadFloat { dst, .. }
            | IrOp::LoadBool { dst, .. }
            | IrOp::LoadConst { dst, .. }
            | IrOp::LoadUpval { dst, .. }
            | IrOp::BinRR { dst, .. }
            | IrOp::BinRI { dst, .. }
            | IrOp::BinRF { dst, .. }
            | IrOp::ShlIR { dst, .. }
            | IrOp::Unm { dst, .. }
            | IrOp::BNot { dst, .. }
            | IrOp::GetI { dst, .. }
            | IrOp::GetTable { dst, .. }
            | IrOp::Len { dst, .. } => Some(dst),
            IrOp::SetI { .. } | IrOp::SetTable { .. } => None,
        }
    }

    /// Whether `exec_general` can stop the iteration at this op (a type,
    /// table or metatable guard, or a constant index out of range). Moves and
    /// the other loads never fail.
    fn can_fail(self) -> bool {
        !matches!(
            self,
            IrOp::Move { .. }
                | IrOp::LoadInt { .. }
                | IrOp::LoadFloat { .. }
                | IrOp::LoadBool { .. }
                | IrOp::LoadUpval { .. }
        )
    }
}

/// The slots `ArrayKernel::restore` holds for `ops`.
fn restore_slots(ops: &[IrOp]) -> Box<[u8]> {
    let last_fallible = ops.iter().rposition(|op| op.can_fail()).unwrap_or(0);
    let mut out: Vec<u8> = Vec::new();
    for op in &ops[..last_fallible] {
        if let Some(dst) = op.dst() {
            if !out.contains(&dst) {
                out.push(dst);
            }
        }
    }
    out.into_boxed_slice()
}

/// Sentinel for `inv_tbl` when a table operand is not statically invariant.
const DYNAMIC_TBL: u8 = u8::MAX;

/// Entry/exit mapping between a Lua register and a compact scratch slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegSlot {
    reg: u8,
    slot: u8,
}

/// Loop-invariant table validated once per batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InvTableSpec {
    src: InvariantSrc,
    uses: u8,
}

/// Loop-invariant numeric operand for specialized fast tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScalarSrc {
    Int(i64),
    Float(FloatBits),
    Reg(u8),
    Upval(u8),
}

/// Constant/invariant fill value source for [`FastPlan::ConstFill`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FillValSrc {
    Int(i64),
    Float(FloatBits),
    Bool(bool),
    Const(u16),
    Reg(u8),
    Upval(u8),
}

/// Specialized fast execution plan for common contiguous array kernels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FastPlan {
    /// `acc = acc +/- t[i]` (with optional `GETUPVAL`/`MOVE` of `t`).
    ReadSum {
        tbl: InvariantSrc,
        acc_reg: u8,
        tmp_reg: u8,
        extra_tbl_reg: Option<u8>,
        is_sub: bool,
    },
    /// `t[i] = val` (loop-invariant constant or register value).
    ConstFill {
        tbl: InvariantSrc,
        val: FillValSrc,
        val_reg: Option<u8>,
        extra_tbl_reg: Option<u8>,
    },
    /// `t[i] = c_i * i + c_0` (integer affine fill; falls back to general on float/overflow mismatch).
    AffineFill {
        tbl: InvariantSrc,
        c_i: ScalarSrc,
        c_0: ScalarSrc,
        c_0_neg: bool,
        val_reg: Option<u8>,
        extra_tbl_reg: Option<u8>,
        /// Temporary holding `c_i * i` when it differs from `val_reg`
        /// (`t[i] = k * i + c` compiled to two instructions).
        mul_reg: Option<u8>,
    },
    /// `t[i] = t[i] * mul + add` (or `t[i] +/- add`, or `t[i] * mul`).
    AffineRmw {
        tbl: InvariantSrc,
        mul: Option<ScalarSrc>,
        add: Option<(ScalarSrc, bool)>,
        read_reg: u8,
        mul_reg: Option<u8>,
        write_reg: u8,
        extra_tbl_reg: Option<u8>,
    },
    /// General register-IR executor only.
    GeneralOnly,
}

/// Cached kernel for a recognized numeric `for` loop over table array parts.
///
/// Contains no GC handles or [`Value`]s so prototype tracing needs no changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArrayKernel {
    base: u8,
    idx_slot: u8,
    n_slots: u8,
    needs_undo: bool,
    has_dynamic_write: bool,
    fast: FastPlan,
    live_ins: Box<[RegSlot]>,
    writebacks: Box<[RegSlot]>,
    /// Slots `exec_general` saves at the start of each iteration and puts
    /// back when an op fails part-way through it (#157): those written by an
    /// op before the last op that can fail. A slot written only by that op
    /// or later is never changed by a failed iteration, and slots no op
    /// writes never change at all, so neither needs saving.
    restore: Box<[u8]>,
    used_upvals: Box<[u8]>,
    inv_tables: Box<[InvTableSpec]>,
    len_inv_indices: Box<[u8]>,
    ops: Box<[IrOp]>,
}

impl ArrayKernel {
    /// The specialized plan the kernel runs before its general IR (#139's
    /// nested-loop folding reads it).
    pub(super) fn fast_plan(&self) -> FastPlan {
        self.fast
    }

    /// Whether the loop body writes register `reg` (#139).
    pub(super) fn writes_reg(&self, reg: u8) -> bool {
        self.writebacks.iter().any(|w| w.reg == reg)
    }

    /// Bytes owned on the Rust heap outside `ArrayKernel` itself, for
    /// `ProtoData::heap_bytes` accounting.
    pub(super) fn heap_bytes(&self) -> usize {
        self.live_ins.len() * size_of::<RegSlot>()
            + self.writebacks.len() * size_of::<RegSlot>()
            + self.restore.len() * size_of::<u8>()
            + self.used_upvals.len() * size_of::<u8>()
            + self.inv_tables.len() * size_of::<InvTableSpec>()
            + self.len_inv_indices.len() * size_of::<u8>()
            + self.ops.len() * size_of::<IrOp>()
    }
}

// ---------------------------------------------------------------------------
// Recognition (runs once per hot backedge at HOT_THRESHOLD)

#[inline(always)]
fn bit_set(bits: &mut [u64; 4], r: u8) {
    bits[usize::from(r >> 6)] |= 1u64 << (r & 63);
}

#[inline(always)]
fn bit_has(bits: &[u64; 4], r: u8) -> bool {
    (bits[usize::from(r >> 6)] & (1u64 << (r & 63))) != 0
}

/// Recognizes straight-line integer numeric `for` loops reading, writing, or
/// updating table array elements (`BackedgeKind::ForInt`).
///
/// A loop with no specialized plan ([`FastPlan::GeneralOnly`]) is not
/// compiled (#157): the general IR runs every measured shape 1-12% slower
/// than the threaded interpreter, see `docs/hot-loops.md`. Its loop then
/// falls through to the other recognizers or turns negative.
pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    let kernel = recognize_kernel(ctx)?;
    if kernel.fast == FastPlan::GeneralOnly {
        return None;
    }
    Some(LoopKernel::Array(Box::new(kernel)))
}

/// [`recognize`] without boxing the result, for the inner loop of a nested
/// loop (#139).
pub(super) fn recognize_kernel(ctx: &RecognizeCtx<'_>) -> Option<ArrayKernel> {
    if ctx.kind != BackedgeKind::ForInt {
        return None;
    }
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
    let (raw_ops, has_table_op, n_writes) = decode_body(body, ctx.constants, base)?;
    if !has_table_op || raw_ops.is_empty() || raw_ops.len() > MAX_BODY_OPS || n_writes > MAX_WRITES
    {
        return None;
    }

    let idx_reg = base + 2;
    build_kernel(base, idx_reg, &raw_ops, ctx.constants)
}

/// Decodes `body` into [`RawOp`]s, checking control-register invariants,
/// `MMBIN*` companions, and constant-pool bounds.
fn decode_body(body: &[u32], constants: &[Value], base: u8) -> Option<(Vec<RawOp>, bool, usize)> {
    let mut ops = Vec::with_capacity(body.len());
    let mut pc = 0usize;
    let mut has_table_op = false;
    let mut n_writes = 0usize;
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
            OpCode::LoadTrue => {
                if is_ctrl_write(a) {
                    return None;
                }
                pc += 1;
                RawOp::LoadBool { dst: a, val: true }
            }
            OpCode::LoadFalse => {
                if is_ctrl_write(a) {
                    return None;
                }
                pc += 1;
                RawOp::LoadBool { dst: a, val: false }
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
                    Value::Boolean(b) => RawOp::LoadBool { dst: a, val: b },
                    _ => {
                        let k_idx = u16::try_from(bx).ok()?;
                        RawOp::LoadConst { dst: a, k_idx }
                    }
                }
            }
            OpCode::GetUpval => {
                if is_ctrl_write(a) {
                    return None;
                }
                let b = arg_b(ins) as u8;
                pc += 1;
                RawOp::GetUpval { dst: a, uv: b }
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
                    op: BinOp::Add,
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
                    op: BinOp::Shr,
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
                    OpCode::AddK => BinOp::Add,
                    OpCode::SubK => BinOp::Sub,
                    OpCode::MulK => BinOp::Mul,
                    OpCode::ModK => BinOp::Mod,
                    OpCode::PowK => BinOp::Pow,
                    OpCode::DivK => BinOp::Div,
                    OpCode::IDivK => BinOp::IDiv,
                    OpCode::BAndK => BinOp::BAnd,
                    OpCode::BOrK => BinOp::BOr,
                    OpCode::BXorK => BinOp::BXor,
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
                    OpCode::Add => BinOp::Add,
                    OpCode::Sub => BinOp::Sub,
                    OpCode::Mul => BinOp::Mul,
                    OpCode::Mod => BinOp::Mod,
                    OpCode::Pow => BinOp::Pow,
                    OpCode::Div => BinOp::Div,
                    OpCode::IDiv => BinOp::IDiv,
                    OpCode::BAnd => BinOp::BAnd,
                    OpCode::BOr => BinOp::BOr,
                    OpCode::BXor => BinOp::BXor,
                    OpCode::Shl => BinOp::Shl,
                    OpCode::Shr => BinOp::Shr,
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
            OpCode::GetI => {
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) || c == 0 {
                    return None;
                }
                has_table_op = true;
                pc += 1;
                RawOp::GetI {
                    dst: a,
                    tbl: b,
                    key: c,
                }
            }
            OpCode::SetI => {
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                let is_k = arg_k(ins) != 0;
                if is_hidden_ctrl_read(a) || b == 0 {
                    return None;
                }
                let val = if is_k {
                    let k = *constants.get(usize::from(c))?;
                    if k.is_nil() {
                        // Writing constant nil always side-exits; cache negative.
                        return None;
                    }
                    ValSrc::Const(c)
                } else {
                    if is_hidden_ctrl_read(c) {
                        return None;
                    }
                    ValSrc::Reg(c)
                };
                has_table_op = true;
                n_writes += 1;
                pc += 1;
                RawOp::SetI {
                    tbl: a,
                    key: b,
                    val,
                }
            }
            OpCode::GetTable => {
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) || is_hidden_ctrl_read(c) {
                    return None;
                }
                has_table_op = true;
                pc += 1;
                RawOp::GetTable {
                    dst: a,
                    tbl: b,
                    key_reg: c,
                }
            }
            OpCode::SetTable => {
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                let is_k = arg_k(ins) != 0;
                if is_hidden_ctrl_read(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                let val = if is_k {
                    let k = *constants.get(usize::from(c))?;
                    if k.is_nil() {
                        // Writing constant nil always side-exits; cache negative.
                        return None;
                    }
                    ValSrc::Const(c)
                } else {
                    if is_hidden_ctrl_read(c) {
                        return None;
                    }
                    ValSrc::Reg(c)
                };
                has_table_op = true;
                n_writes += 1;
                pc += 1;
                RawOp::SetTable {
                    tbl: a,
                    key_reg: b,
                    val,
                }
            }
            OpCode::Len => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl_read(b) {
                    return None;
                }
                has_table_op = true;
                pc += 1;
                RawOp::Len { dst: a, tbl: b }
            }
            _ => return None,
        };
        ops.push(raw);
    }

    Some((ops, has_table_op, n_writes))
}

/// Analyzes register liveness, invariant table origins, and specialized fast
/// plans, compiling `raw_ops` into an [`ArrayKernel`].
fn build_kernel(
    base: u8,
    idx_reg: u8,
    raw_ops: &[RawOp],
    constants: &[Value],
) -> Option<ArrayKernel> {
    // Pass 1: find all written registers and live-in registers.
    let mut written = [0u64; 4];
    let mut live_in = [0u64; 4];
    let mut referenced = [0u64; 4];
    bit_set(&mut referenced, idx_reg);

    for &op in raw_ops {
        let mut mark_read = |r: u8| {
            bit_set(&mut referenced, r);
            if r != idx_reg && !bit_has(&written, r) {
                bit_set(&mut live_in, r);
            }
        };
        let dst_written: Option<u8> = match op {
            RawOp::Move { dst, src }
            | RawOp::Unm { dst, src }
            | RawOp::BNot { dst, src }
            | RawOp::Len { dst, tbl: src } => {
                mark_read(src);
                Some(dst)
            }
            RawOp::LoadInt { dst, .. }
            | RawOp::LoadFloat { dst, .. }
            | RawOp::LoadBool { dst, .. }
            | RawOp::LoadConst { dst, .. }
            | RawOp::GetUpval { dst, .. } => Some(dst),
            RawOp::BinRR { dst, lhs, rhs, .. } => {
                mark_read(lhs);
                mark_read(rhs);
                Some(dst)
            }
            RawOp::BinRI { dst, lhs, .. } | RawOp::BinRF { dst, lhs, .. } => {
                mark_read(lhs);
                Some(dst)
            }
            RawOp::ShlIR { dst, rhs, .. } => {
                mark_read(rhs);
                Some(dst)
            }
            RawOp::GetI { dst, tbl, .. } => {
                mark_read(tbl);
                Some(dst)
            }
            RawOp::GetTable { dst, tbl, key_reg } => {
                mark_read(tbl);
                mark_read(key_reg);
                Some(dst)
            }
            RawOp::SetI { tbl, val, .. } => {
                mark_read(tbl);
                if let ValSrc::Reg(r) = val {
                    mark_read(r);
                }
                None
            }
            RawOp::SetTable { tbl, key_reg, val } => {
                mark_read(tbl);
                mark_read(key_reg);
                if let ValSrc::Reg(r) = val {
                    mark_read(r);
                }
                None
            }
        };
        if let Some(dst) = dst_written {
            bit_set(&mut referenced, dst);
            bit_set(&mut written, dst);
        }
    }

    // Assign compact scratch slots 0..n_slots for all referenced registers.
    let mut reg_to_slot = [u8::MAX; 256];
    let mut n_slots = 0u8;
    let mut live_ins = Vec::new();
    let mut writebacks = Vec::new();
    for r in 0..=255u8 {
        if bit_has(&referenced, r) {
            if usize::from(n_slots) >= MAX_SLOTS {
                return None;
            }
            let slot = n_slots;
            n_slots += 1;
            reg_to_slot[usize::from(r)] = slot;
            if bit_has(&live_in, r) {
                live_ins.push(RegSlot { reg: r, slot });
            }
            if bit_has(&written, r) {
                writebacks.push(RegSlot { reg: r, slot });
            }
        }
    }
    let idx_slot = reg_to_slot[usize::from(idx_reg)];

    // Pass 2: track static loop-invariant origins, collect upvalues, invariant
    // tables, LEN sites, and emit compact IrOps.
    let mut origin: [Option<InvariantSrc>; 256] = [None; 256];
    for r in 0..=255u8 {
        if r != idx_reg && !bit_has(&written, r) {
            origin[usize::from(r)] = Some(InvariantSrc::Reg(r));
        }
    }

    let mut used_upvals: Vec<u8> = Vec::new();
    let mut inv_tables: Vec<InvTableSpec> = Vec::new();
    let mut len_inv_indices: Vec<u8> = Vec::new();
    let mut ir_ops: Vec<IrOp> = Vec::with_capacity(raw_ops.len());
    let mut has_dynamic_write = false;
    let mut seen_write = false;
    let mut needs_undo = false;

    let add_upval = |list: &mut Vec<u8>, uv: u8| -> Option<u8> {
        if let Some(pos) = list.iter().position(|&x| x == uv) {
            return Some(pos as u8);
        }
        if list.len() >= MAX_UPVALS {
            return None;
        }
        let pos = list.len() as u8;
        list.push(uv);
        Some(pos)
    };

    let add_inv_table =
        |list: &mut Vec<InvTableSpec>, src: InvariantSrc, use_flag: u8| -> Option<u8> {
            if let Some(pos) = list.iter().position(|s| s.src == src) {
                list[pos].uses |= use_flag;
                return Some(pos as u8);
            }
            if list.len() >= MAX_INV_TABLES {
                return None;
            }
            let pos = list.len() as u8;
            list.push(InvTableSpec {
                src,
                uses: use_flag,
            });
            Some(pos)
        };

    for &op in raw_ops {
        let slot = |r: u8| reg_to_slot[usize::from(r)];
        let val_src = |v: ValSrc| match v {
            ValSrc::Reg(r) => SlotValSrc::Slot(slot(r)),
            ValSrc::Const(c) => SlotValSrc::Const(c),
        };
        let is_fallible = !matches!(
            op,
            RawOp::Move { .. }
                | RawOp::LoadInt { .. }
                | RawOp::LoadFloat { .. }
                | RawOp::LoadBool { .. }
                | RawOp::LoadConst { .. }
                | RawOp::GetUpval { .. }
        );
        if seen_write && is_fallible {
            needs_undo = true;
        }

        let ir = match op {
            RawOp::Move { dst, src } => {
                origin[usize::from(dst)] = origin[usize::from(src)];
                IrOp::Move {
                    dst: slot(dst),
                    src: slot(src),
                }
            }
            RawOp::LoadInt { dst, val } => {
                origin[usize::from(dst)] = None;
                IrOp::LoadInt {
                    dst: slot(dst),
                    val,
                }
            }
            RawOp::LoadFloat { dst, val } => {
                origin[usize::from(dst)] = None;
                IrOp::LoadFloat {
                    dst: slot(dst),
                    val,
                }
            }
            RawOp::LoadBool { dst, val } => {
                origin[usize::from(dst)] = None;
                IrOp::LoadBool {
                    dst: slot(dst),
                    val,
                }
            }
            RawOp::LoadConst { dst, k_idx } => {
                origin[usize::from(dst)] = None;
                IrOp::LoadConst {
                    dst: slot(dst),
                    k_idx,
                }
            }
            RawOp::GetUpval { dst, uv } => {
                let uv_slot = add_upval(&mut used_upvals, uv)?;
                origin[usize::from(dst)] = Some(InvariantSrc::Upval(uv));
                IrOp::LoadUpval {
                    dst: slot(dst),
                    uv_slot,
                }
            }
            RawOp::BinRR {
                op: bop,
                dst,
                lhs,
                rhs,
            } => {
                origin[usize::from(dst)] = None;
                IrOp::BinRR {
                    op: bop,
                    dst: slot(dst),
                    lhs: slot(lhs),
                    rhs: slot(rhs),
                }
            }
            RawOp::BinRI {
                op: bop,
                dst,
                lhs,
                rhs,
            } => {
                origin[usize::from(dst)] = None;
                IrOp::BinRI {
                    op: bop,
                    dst: slot(dst),
                    lhs: slot(lhs),
                    rhs,
                }
            }
            RawOp::BinRF {
                op: bop,
                dst,
                lhs,
                rhs,
            } => {
                origin[usize::from(dst)] = None;
                IrOp::BinRF {
                    op: bop,
                    dst: slot(dst),
                    lhs: slot(lhs),
                    rhs,
                }
            }
            RawOp::ShlIR { dst, lhs, rhs } => {
                origin[usize::from(dst)] = None;
                IrOp::ShlIR {
                    dst: slot(dst),
                    lhs,
                    rhs: slot(rhs),
                }
            }
            RawOp::Unm { dst, src } => {
                origin[usize::from(dst)] = None;
                IrOp::Unm {
                    dst: slot(dst),
                    src: slot(src),
                }
            }
            RawOp::BNot { dst, src } => {
                origin[usize::from(dst)] = None;
                IrOp::BNot {
                    dst: slot(dst),
                    src: slot(src),
                }
            }
            RawOp::GetI { dst, tbl, key } => {
                let inv_tbl = match origin[usize::from(tbl)] {
                    Some(src) => add_inv_table(&mut inv_tables, src, USE_READ)?,
                    None => DYNAMIC_TBL,
                };
                origin[usize::from(dst)] = None;
                IrOp::GetI {
                    dst: slot(dst),
                    tbl_slot: slot(tbl),
                    inv_tbl,
                    key,
                }
            }
            RawOp::GetTable { dst, tbl, key_reg } => {
                let inv_tbl = match origin[usize::from(tbl)] {
                    Some(src) => add_inv_table(&mut inv_tables, src, USE_READ)?,
                    None => DYNAMIC_TBL,
                };
                origin[usize::from(dst)] = None;
                IrOp::GetTable {
                    dst: slot(dst),
                    tbl_slot: slot(tbl),
                    inv_tbl,
                    key_slot: slot(key_reg),
                }
            }
            RawOp::SetI { tbl, key, val } => {
                let inv_tbl = match origin[usize::from(tbl)] {
                    Some(src) => add_inv_table(&mut inv_tables, src, USE_WRITE)?,
                    None => {
                        has_dynamic_write = true;
                        DYNAMIC_TBL
                    }
                };
                seen_write = true;
                IrOp::SetI {
                    tbl_slot: slot(tbl),
                    inv_tbl,
                    key,
                    val: val_src(val),
                }
            }
            RawOp::SetTable { tbl, key_reg, val } => {
                let inv_tbl = match origin[usize::from(tbl)] {
                    Some(src) => add_inv_table(&mut inv_tables, src, USE_WRITE)?,
                    None => {
                        has_dynamic_write = true;
                        DYNAMIC_TBL
                    }
                };
                seen_write = true;
                IrOp::SetTable {
                    tbl_slot: slot(tbl),
                    inv_tbl,
                    key_slot: slot(key_reg),
                    val: val_src(val),
                }
            }
            RawOp::Len { dst, tbl } => {
                // Acceptance criterion: `LEN` of a loop-invariant table only.
                let src = origin[usize::from(tbl)]?;
                let inv_idx = add_inv_table(&mut inv_tables, src, USE_LEN)?;
                if len_inv_indices.len() >= MAX_LENS {
                    return None;
                }
                let len_idx = len_inv_indices.len() as u8;
                len_inv_indices.push(inv_idx);
                origin[usize::from(dst)] = None;
                IrOp::Len {
                    dst: slot(dst),
                    len_idx,
                }
            }
        };
        ir_ops.push(ir);
    }

    let fast = detect_fast_plan(raw_ops, idx_reg, &written, constants);
    let restore = restore_slots(&ir_ops);

    Some(ArrayKernel {
        base,
        idx_slot,
        n_slots,
        needs_undo,
        has_dynamic_write,
        fast,
        live_ins: live_ins.into_boxed_slice(),
        writebacks: writebacks.into_boxed_slice(),
        restore,
        used_upvals: used_upvals.into_boxed_slice(),
        inv_tables: inv_tables.into_boxed_slice(),
        len_inv_indices: len_inv_indices.into_boxed_slice(),
        ops: ir_ops.into_boxed_slice(),
    })
}

/// Attempts to recognize one of the specialized contiguous array fast plans.
fn detect_fast_plan(
    raw_ops: &[RawOp],
    idx_reg: u8,
    written: &[u64; 4],
    constants: &[Value],
) -> FastPlan {
    if let Some(p) = try_match_read_sum(raw_ops, idx_reg, written) {
        return p;
    }
    if let Some(p) = try_match_fill(raw_ops, idx_reg, written, constants) {
        return p;
    }
    if let Some(p) = try_match_rmw(raw_ops, idx_reg, written) {
        return p;
    }
    FastPlan::GeneralOnly
}

/// Checks whether a register holds an invariant table before `op_idx` (either
/// unwritten live-in or loaded via `GETUPVAL`/`MOVE` at the start of the body).
fn resolve_leading_tbl(
    ops: &[RawOp],
    idx_reg: u8,
    written: &[u64; 4],
) -> Option<(usize, Option<(u8, InvariantSrc)>)> {
    match ops.first().copied() {
        Some(RawOp::GetUpval { dst, uv }) => Some((1, Some((dst, InvariantSrc::Upval(uv))))),
        Some(RawOp::Move { dst, src }) if src != idx_reg && !bit_has(written, src) => {
            Some((1, Some((dst, InvariantSrc::Reg(src)))))
        }
        _ => Some((0, None)),
    }
}

fn match_tbl_origin(
    tbl_reg: u8,
    loaded: Option<(u8, InvariantSrc)>,
    idx_reg: u8,
    written: &[u64; 4],
) -> Option<(InvariantSrc, Option<u8>)> {
    if let Some((dst, src)) = loaded {
        if dst == tbl_reg {
            return Some((src, Some(dst)));
        }
        return None;
    }
    if tbl_reg != idx_reg && !bit_has(written, tbl_reg) {
        return Some((InvariantSrc::Reg(tbl_reg), None));
    }
    None
}

/// Recognizes `[GETUPVAL/MOVE]? ; GETTABLE tmp, tbl, idx ; ADD/SUB acc, acc, tmp`.
fn try_match_read_sum(raw_ops: &[RawOp], idx_reg: u8, written: &[u64; 4]) -> Option<FastPlan> {
    let (start, loaded) = resolve_leading_tbl(raw_ops, idx_reg, written)?;
    let rest = &raw_ops[start..];
    if rest.len() != 2 {
        return None;
    }
    let RawOp::GetTable {
        dst: tmp_reg,
        tbl: tbl_reg,
        key_reg,
    } = rest[0]
    else {
        return None;
    };
    if key_reg != idx_reg {
        return None;
    }
    let (tbl, loaded_dst) = match_tbl_origin(tbl_reg, loaded, idx_reg, written)?;
    let (acc_reg, is_sub) = match rest[1] {
        RawOp::BinRR {
            op: BinOp::Add,
            dst,
            lhs,
            rhs,
        } if (lhs == dst && rhs == tmp_reg) || (rhs == dst && lhs == tmp_reg) => (dst, false),
        RawOp::BinRR {
            op: BinOp::Sub,
            dst,
            lhs,
            rhs,
        } if lhs == dst && rhs == tmp_reg => (dst, true),
        _ => return None,
    };
    if acc_reg == tmp_reg || acc_reg == idx_reg {
        return None;
    }
    let extra_tbl_reg = loaded_dst.filter(|&r| r != tmp_reg && r != acc_reg);
    Some(FastPlan::ReadSum {
        tbl,
        acc_reg,
        tmp_reg,
        extra_tbl_reg,
        is_sub,
    })
}

/// Recognizes contiguous array fills:
/// - `t[i] = const` / `t[i] = inv_reg` (`ConstFill`)
/// - `t[i] = i`, `t[i] = i +/- r`, `t[i] = k * i +/- c` (`AffineFill`)
fn try_match_fill(
    raw_ops: &[RawOp],
    idx_reg: u8,
    written: &[u64; 4],
    constants: &[Value],
) -> Option<FastPlan> {
    let (start, loaded) = resolve_leading_tbl(raw_ops, idx_reg, written)?;
    let rest = &raw_ops[start..];
    if rest.is_empty() || rest.len() > 3 {
        return None;
    }
    let RawOp::SetTable {
        tbl: tbl_reg,
        key_reg,
        val,
    } = *rest.last()?
    else {
        return None;
    };
    if key_reg != idx_reg {
        return None;
    }
    let (tbl, loaded_dst) = match_tbl_origin(tbl_reg, loaded, idx_reg, written)?;
    let compute = &rest[..rest.len() - 1];

    // Case 1: direct `SETTABLE tbl, idx, ValSrc` (zero compute ops).
    if compute.is_empty() {
        return match val {
            ValSrc::Const(c) => {
                let k = *constants.get(usize::from(c))?;
                let fill_val = match k {
                    Value::Integer(n) => FillValSrc::Int(n),
                    Value::Float(f) => FillValSrc::Float(FloatBits::from_f64(f)),
                    Value::Boolean(b) => FillValSrc::Bool(b),
                    Value::Nil => return None,
                    _ => FillValSrc::Const(u16::from(c)),
                };
                Some(FastPlan::ConstFill {
                    tbl,
                    val: fill_val,
                    val_reg: None,
                    extra_tbl_reg: loaded_dst,
                })
            }
            ValSrc::Reg(r) if r == idx_reg => Some(FastPlan::AffineFill {
                tbl,
                c_i: ScalarSrc::Int(1),
                c_0: ScalarSrc::Int(0),
                c_0_neg: false,
                val_reg: None,
                extra_tbl_reg: loaded_dst,
                mul_reg: None,
            }),
            ValSrc::Reg(r) if !bit_has(written, r) => Some(FastPlan::ConstFill {
                tbl,
                val: FillValSrc::Reg(r),
                val_reg: None,
                extra_tbl_reg: loaded_dst,
            }),
            _ => None,
        };
    }

    let ValSrc::Reg(val_reg) = val else {
        return None;
    };
    if loaded_dst == Some(val_reg) {
        return None;
    }

    let inv_scalar = |r: u8| -> Option<ScalarSrc> {
        if r != idx_reg && !bit_has(written, r) {
            Some(ScalarSrc::Reg(r))
        } else {
            None
        }
    };

    // Case 2: 1 compute op into `val_reg`.
    if compute.len() == 1 {
        match compute[0] {
            RawOp::LoadInt { dst, val } if dst == val_reg => {
                return Some(FastPlan::ConstFill {
                    tbl,
                    val: FillValSrc::Int(val),
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                });
            }
            RawOp::LoadFloat { dst, val } if dst == val_reg => {
                return Some(FastPlan::ConstFill {
                    tbl,
                    val: FillValSrc::Float(val),
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                });
            }
            RawOp::LoadBool { dst, val } if dst == val_reg => {
                return Some(FastPlan::ConstFill {
                    tbl,
                    val: FillValSrc::Bool(val),
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                });
            }
            RawOp::LoadConst { dst, k_idx } if dst == val_reg => {
                let k = *constants.get(usize::from(k_idx))?;
                if k.is_nil() {
                    return None;
                }
                return Some(FastPlan::ConstFill {
                    tbl,
                    val: FillValSrc::Const(k_idx),
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                });
            }
            RawOp::GetUpval { dst, uv } if dst == val_reg => {
                return Some(FastPlan::ConstFill {
                    tbl,
                    val: FillValSrc::Upval(uv),
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                });
            }
            RawOp::Move { dst, src } if dst == val_reg => {
                if src == idx_reg {
                    return Some(FastPlan::AffineFill {
                        tbl,
                        c_i: ScalarSrc::Int(1),
                        c_0: ScalarSrc::Int(0),
                        c_0_neg: false,
                        val_reg: Some(val_reg),
                        extra_tbl_reg: loaded_dst,
                        mul_reg: None,
                    });
                }
                if !bit_has(written, src) {
                    return Some(FastPlan::ConstFill {
                        tbl,
                        val: FillValSrc::Reg(src),
                        val_reg: Some(val_reg),
                        extra_tbl_reg: loaded_dst,
                    });
                }
            }
            RawOp::Unm { dst, src } if dst == val_reg && src == idx_reg => {
                return Some(FastPlan::AffineFill {
                    tbl,
                    c_i: ScalarSrc::Int(-1),
                    c_0: ScalarSrc::Int(0),
                    c_0_neg: false,
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                    mul_reg: None,
                });
            }
            RawOp::BinRI {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == idx_reg => {
                return Some(FastPlan::AffineFill {
                    tbl,
                    c_i: ScalarSrc::Int(1),
                    c_0: ScalarSrc::Int(rhs),
                    c_0_neg: false,
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                    mul_reg: None,
                });
            }
            RawOp::BinRI {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == idx_reg => {
                return Some(FastPlan::AffineFill {
                    tbl,
                    c_i: ScalarSrc::Int(1),
                    c_0: ScalarSrc::Int(rhs),
                    c_0_neg: true,
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                    mul_reg: None,
                });
            }
            RawOp::BinRI {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == idx_reg => {
                return Some(FastPlan::AffineFill {
                    tbl,
                    c_i: ScalarSrc::Int(rhs),
                    c_0: ScalarSrc::Int(0),
                    c_0_neg: false,
                    val_reg: Some(val_reg),
                    extra_tbl_reg: loaded_dst,
                    mul_reg: None,
                });
            }
            RawOp::BinRR {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if dst == val_reg => {
                let other = if lhs == idx_reg {
                    inv_scalar(rhs)
                } else if rhs == idx_reg {
                    inv_scalar(lhs)
                } else {
                    None
                };
                if let Some(c_0) = other {
                    return Some(FastPlan::AffineFill {
                        tbl,
                        c_i: ScalarSrc::Int(1),
                        c_0,
                        c_0_neg: false,
                        val_reg: Some(val_reg),
                        extra_tbl_reg: loaded_dst,
                        mul_reg: None,
                    });
                }
            }
            RawOp::BinRR {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if dst == val_reg => {
                if lhs == idx_reg {
                    if let Some(c_0) = inv_scalar(rhs) {
                        return Some(FastPlan::AffineFill {
                            tbl,
                            c_i: ScalarSrc::Int(1),
                            c_0,
                            c_0_neg: true,
                            val_reg: Some(val_reg),
                            extra_tbl_reg: loaded_dst,
                            mul_reg: None,
                        });
                    }
                } else if rhs == idx_reg {
                    if let Some(c_0) = inv_scalar(lhs) {
                        return Some(FastPlan::AffineFill {
                            tbl,
                            c_i: ScalarSrc::Int(-1),
                            c_0,
                            c_0_neg: false,
                            val_reg: Some(val_reg),
                            extra_tbl_reg: loaded_dst,
                            mul_reg: None,
                        });
                    }
                }
            }
            RawOp::BinRR {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if dst == val_reg => {
                let other = if lhs == idx_reg {
                    inv_scalar(rhs)
                } else if rhs == idx_reg {
                    inv_scalar(lhs)
                } else {
                    None
                };
                if let Some(c_i) = other {
                    return Some(FastPlan::AffineFill {
                        tbl,
                        c_i,
                        c_0: ScalarSrc::Int(0),
                        c_0_neg: false,
                        val_reg: Some(val_reg),
                        extra_tbl_reg: loaded_dst,
                        mul_reg: None,
                    });
                }
            }
            _ => {}
        }
        return None;
    }

    // Case 3: 2 compute ops: `mul_dst = k * idx` then `val_reg = mul_dst +/- c`.
    if compute.len() == 2 {
        let (mul_dst, c_i) = match compute[0] {
            RawOp::BinRI {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if lhs == idx_reg => (dst, ScalarSrc::Int(rhs)),
            RawOp::BinRR {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if lhs == idx_reg => (dst, inv_scalar(rhs)?),
            RawOp::BinRR {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if rhs == idx_reg => (dst, inv_scalar(lhs)?),
            _ => return None,
        };
        if loaded_dst == Some(mul_dst) {
            return None;
        }
        let (c_0, c_0_neg) = match compute[1] {
            RawOp::BinRI {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == mul_dst => (ScalarSrc::Int(rhs), false),
            RawOp::BinRI {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == mul_dst => (ScalarSrc::Int(rhs), true),
            RawOp::BinRR {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == mul_dst => (inv_scalar(rhs)?, false),
            RawOp::BinRR {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && rhs == mul_dst => (inv_scalar(lhs)?, false),
            RawOp::BinRR {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if dst == val_reg && lhs == mul_dst => (inv_scalar(rhs)?, true),
            _ => return None,
        };
        return Some(FastPlan::AffineFill {
            tbl,
            c_i,
            c_0,
            c_0_neg,
            val_reg: Some(val_reg),
            extra_tbl_reg: loaded_dst,
            mul_reg: (mul_dst != val_reg).then_some(mul_dst),
        });
    }

    None
}

/// Recognizes contiguous in-place read-modify-write `t[i] = t[i] * mul +/- add`
/// (including `t[i] = t[i] +/- add` and `t[i] = t[i] * mul`), supporting both
/// local and upvalue tables.
fn try_match_rmw(raw_ops: &[RawOp], idx_reg: u8, written: &[u64; 4]) -> Option<FastPlan> {
    let (start, loaded1) = resolve_leading_tbl(raw_ops, idx_reg, written)?;
    let rest = &raw_ops[start..];
    if rest.len() < 3 || rest.len() > 5 {
        return None;
    }

    // Step 1: `GETTABLE read_reg, tbl1, idx_reg`.
    let RawOp::GetTable {
        dst: read_reg,
        tbl: tbl1_reg,
        key_reg: k1,
    } = rest[0]
    else {
        return None;
    };
    if k1 != idx_reg {
        return None;
    }
    let (tbl, loaded1_dst) = match_tbl_origin(tbl1_reg, loaded1, idx_reg, written)?;

    // Step 2: trailing `SETTABLE tbl2, idx_reg, Reg(write_reg)`, optionally preceded
    // by a second `GETUPVAL`/`MOVE` loading the same invariant table.
    let RawOp::SetTable {
        tbl: tbl2_reg,
        key_reg: k2,
        val: ValSrc::Reg(write_reg),
    } = *rest.last()?
    else {
        return None;
    };
    if k2 != idx_reg {
        return None;
    }

    let mut arith_end = rest.len() - 1;
    let mut loaded2_dst: Option<u8> = None;
    if arith_end >= 2 {
        match rest[arith_end - 1] {
            RawOp::GetUpval { dst, uv } if dst == tbl2_reg && InvariantSrc::Upval(uv) == tbl => {
                loaded2_dst = Some(dst);
                arith_end -= 1;
            }
            RawOp::Move { dst, src }
                if dst == tbl2_reg
                    && src != idx_reg
                    && !bit_has(written, src)
                    && InvariantSrc::Reg(src) == tbl =>
            {
                loaded2_dst = Some(dst);
                arith_end -= 1;
            }
            _ => {}
        }
    }
    // Verify `tbl2_reg` refers to the same invariant table `tbl`.
    if loaded2_dst.is_none() {
        let same = match tbl {
            InvariantSrc::Reg(r) => {
                tbl2_reg == r || (loaded1_dst == Some(tbl2_reg) && tbl2_reg != read_reg)
            }
            InvariantSrc::Upval(_) => loaded1_dst == Some(tbl2_reg) && tbl2_reg != read_reg,
        };
        if !same {
            return None;
        }
    }

    let arith = &rest[1..arith_end];
    if arith.is_empty() || arith.len() > 2 {
        return None;
    }

    let inv_scalar = |r: u8| -> Option<ScalarSrc> {
        if r != idx_reg && !bit_has(written, r) {
            Some(ScalarSrc::Reg(r))
        } else {
            None
        }
    };

    let mut mul: Option<ScalarSrc> = None;
    let mut add: Option<(ScalarSrc, bool)> = None;
    let mut mul_reg: Option<u8> = None;
    let mut cur_reg = read_reg;

    let mut idx = 0;
    if arith.len() == 2
        || matches!(
            arith[0],
            RawOp::BinRR { op: BinOp::Mul, .. }
                | RawOp::BinRI { op: BinOp::Mul, .. }
                | RawOp::BinRF { op: BinOp::Mul, .. }
        )
    {
        let (dst, m) = match arith[0] {
            RawOp::BinRI {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Int(rhs)),
            RawOp::BinRF {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Float(rhs)),
            RawOp::BinRR {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, inv_scalar(rhs)?),
            RawOp::BinRR {
                op: BinOp::Mul,
                dst,
                lhs,
                rhs,
            } if rhs == cur_reg => (dst, inv_scalar(lhs)?),
            _ => return None,
        };
        mul = Some(m);
        cur_reg = dst;
        if arith.len() == 2 && dst != read_reg && dst != write_reg {
            mul_reg = Some(dst);
        }
        idx = 1;
    }

    if idx < arith.len() {
        let (dst, a_src, is_sub) = match arith[idx] {
            RawOp::BinRI {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Int(rhs), false),
            RawOp::BinRI {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Int(rhs), true),
            RawOp::BinRF {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Float(rhs), false),
            RawOp::BinRF {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, ScalarSrc::Float(rhs), true),
            RawOp::BinRR {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, inv_scalar(rhs)?, false),
            RawOp::BinRR {
                op: BinOp::Add,
                dst,
                lhs,
                rhs,
            } if rhs == cur_reg => (dst, inv_scalar(lhs)?, false),
            RawOp::BinRR {
                op: BinOp::Sub,
                dst,
                lhs,
                rhs,
            } if lhs == cur_reg => (dst, inv_scalar(rhs)?, true),
            _ => return None,
        };
        add = Some((a_src, is_sub));
        cur_reg = dst;
    }

    if cur_reg != write_reg {
        return None;
    }

    // Track at most one surviving table-load register that was not overwritten.
    let mut extra_tbl_reg = None;
    for r in [loaded1_dst, loaded2_dst].into_iter().flatten() {
        if r != read_reg && r != write_reg && Some(r) != mul_reg {
            if let Some(prev) = extra_tbl_reg {
                if prev != r {
                    return None;
                }
            }
            extra_tbl_reg = Some(r);
        }
    }

    Some(FastPlan::AffineRmw {
        tbl,
        mul,
        add,
        read_reg,
        mul_reg,
        write_reg,
        extra_tbl_reg,
    })
}

// ---------------------------------------------------------------------------
// Runtime guards & environment helpers (no allocations, no GC safe points)

/// Reads a closure upvalue that is guaranteed invariant across the current
/// batch (rejects open upvalues pointing into the current frame's registers).
#[inline]
pub(super) fn read_invariant_upval(
    heap: &Heap,
    env: Option<&BackedgeEnv<'_>>,
    uv_idx: u8,
) -> Option<Value> {
    let env = env?;
    let idx = usize::from(uv_idx);
    let uv = match idx {
        0 => env.uv0,
        1 => env.uv1,
        _ => None,
    };
    let uv = match uv {
        Some(uv) => uv,
        None => *heap.get(env.cl).ok()?.upvals.get(idx)?,
    };
    match *heap.get(uv).ok()? {
        Upvalue::Closed(v) => Some(v),
        Upvalue::Open { thread, index } => {
            if thread == env.thread_ref {
                // Only slots strictly below the active register window are
                // provably invariant across this frame's register writes.
                env.below.get(index).copied()
            } else {
                heap.get(thread).ok()?.stack.get(index).copied()
            }
        }
    }
}

#[inline]
fn resolve_invariant_src(
    src: InvariantSrc,
    regs: &[Value; 256],
    heap: &Heap,
    env: Option<&BackedgeEnv<'_>>,
) -> Option<Value> {
    match src {
        InvariantSrc::Reg(r) => Some(regs[usize::from(r)]),
        InvariantSrc::Upval(uv) => read_invariant_upval(heap, env, uv),
    }
}

#[inline]
pub(super) fn resolve_invariant_table(
    src: InvariantSrc,
    regs: &[Value; 256],
    heap: &Heap,
    env: Option<&BackedgeEnv<'_>>,
) -> Option<Gc<Table>> {
    match resolve_invariant_src(src, regs, heap, env)? {
        Value::Table(h) => Some(h),
        _ => None,
    }
}

/// Returns `true` if `table` has no metatable, or its metatable lacks all
/// metamethods required by `uses` (`USE_READ` -> `__index`, `USE_WRITE` ->
/// `__newindex`, `USE_LEN` -> `__len`).
#[inline]
pub(super) fn guard_table_mt(
    heap: &Heap,
    h: Gc<Table>,
    uses: u8,
    _env: Option<&BackedgeEnv<'_>>,
) -> bool {
    let Ok(tbl) = heap.get(h) else {
        return false;
    };
    let Some(mt_h) = tbl.metatable() else {
        return true;
    };
    guard_table_mt_slow(heap, mt_h, uses)
}

#[cold]
#[inline(never)]
fn guard_table_mt_slow(heap: &Heap, mt_h: Gc<Table>, uses: u8) -> bool {
    let Ok(mt) = heap.get(mt_h) else {
        return false;
    };
    if uses & USE_READ != 0 {
        let bit = 1u8 << (TagMethod::Index as u8);
        if !mt.has_no_tm(bit) {
            if let Some((s, hash)) = heap.find_short_str(b"__index") {
                if !mt.fast_tm(s, hash, bit).is_nil() {
                    return false;
                }
            }
        }
    }
    if uses & USE_WRITE != 0 {
        let bit = 1u8 << (TagMethod::NewIndex as u8);
        if !mt.has_no_tm(bit) {
            if let Some((s, hash)) = heap.find_short_str(b"__newindex") {
                if !mt.fast_tm(s, hash, bit).is_nil() {
                    return false;
                }
            }
        }
    }
    if uses & USE_LEN != 0 {
        let bit = 1u8 << (TagMethod::Len as u8);
        if !mt.has_no_tm(bit) {
            if let Some((s, hash)) = heap.find_short_str(b"__len") {
                if !mt.fast_tm(s, hash, bit).is_nil() {
                    return false;
                }
            }
        }
    }
    true
}

/// Computes the 0-based contiguous slice range `(start, end, count)` for a
/// `step == +/- 1` numeric `for` batch starting at 1-based Lua index `i0`.
/// Returns `None` if `i0` itself is outside `1..=array_len`.
#[inline(always)]
fn contiguous_slice_range(
    i0: i64,
    step: i64,
    batch: usize,
    array_len: usize,
) -> Option<(usize, usize, usize)> {
    let idx0 = int_key_index(i0);
    if idx0 >= array_len {
        return None;
    }
    if step == 1 {
        let avail = array_len - idx0;
        let n = batch.min(avail);
        Some((idx0, idx0 + n, n))
    } else if step == -1 {
        let avail = idx0 + 1;
        let n = batch.min(avail);
        let start = idx0 + 1 - n;
        Some((start, idx0 + 1, n))
    } else {
        None
    }
}

#[inline]
pub(super) fn resolve_scalar(
    src: ScalarSrc,
    regs: &[Value; 256],
    heap: &Heap,
    env: Option<&BackedgeEnv<'_>>,
) -> Option<Value> {
    match src {
        ScalarSrc::Int(n) => Some(Value::Integer(n)),
        ScalarSrc::Float(f) => Some(Value::Float(f.get())),
        ScalarSrc::Reg(r) => Some(regs[usize::from(r)]),
        ScalarSrc::Upval(uv) => read_invariant_upval(heap, env, uv),
    }
}

// ---------------------------------------------------------------------------
// Execution entry point

/// Executes a cached [`ArrayKernel`] under the side-exit contract.
pub(super) fn execute(
    kernel: &ArrayKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
) -> ExecOutcome {
    let base = usize::from(kernel.base);
    if base > 253 {
        return ExecOutcome::Continue;
    }
    let (Value::Integer(count), Value::Integer(step), Value::Integer(index)) =
        (ctx.regs[base], ctx.regs[base + 1], ctx.regs[base + 2])
    else {
        return ExecOutcome::Continue;
    };
    let remaining = count as u64;
    if remaining == 0 {
        return ExecOutcome::Continue;
    }
    let batch = remaining.min(BATCH_LIMIT) as usize;

    match kernel.fast {
        FastPlan::ReadSum {
            tbl,
            acc_reg,
            tmp_reg,
            extra_tbl_reg,
            is_sub,
        } if step == 1 || step == -1 => {
            if let Some(done) = exec_read_sum(
                ctx,
                env,
                tbl,
                acc_reg,
                tmp_reg,
                extra_tbl_reg,
                is_sub,
                index,
                step,
                batch,
            ) {
                if done > 0 {
                    ctx.regs[base] = Value::Integer((remaining - done as u64) as i64);
                    ctx.regs[base + 2] =
                        Value::Integer(index.wrapping_add(step.wrapping_mul(done as i64)));
                }
                return ExecOutcome::Continue;
            }
        }
        FastPlan::ConstFill {
            tbl,
            val,
            val_reg,
            extra_tbl_reg,
        } if step == 1 || step == -1 => {
            if let Some(done) = exec_const_fill(
                ctx,
                env,
                tbl,
                val,
                val_reg,
                extra_tbl_reg,
                index,
                step,
                batch,
            ) {
                if done > 0 {
                    ctx.regs[base] = Value::Integer((remaining - done as u64) as i64);
                    ctx.regs[base + 2] =
                        Value::Integer(index.wrapping_add(step.wrapping_mul(done as i64)));
                }
                return ExecOutcome::Continue;
            }
        }
        FastPlan::AffineFill {
            tbl,
            c_i,
            c_0,
            c_0_neg,
            val_reg,
            extra_tbl_reg,
            mul_reg,
        } if step == 1 || step == -1 => {
            if let Some(done) = exec_affine_fill(
                kernel,
                ctx,
                env,
                tbl,
                c_i,
                c_0,
                c_0_neg,
                val_reg,
                extra_tbl_reg,
                mul_reg.is_some(),
                index,
                step,
                batch,
            ) {
                if done > 0 {
                    ctx.regs[base] = Value::Integer((remaining - done as u64) as i64);
                    ctx.regs[base + 2] =
                        Value::Integer(index.wrapping_add(step.wrapping_mul(done as i64)));
                }
                return ExecOutcome::Continue;
            }
        }
        FastPlan::AffineRmw {
            tbl,
            mul,
            add,
            read_reg,
            mul_reg,
            write_reg,
            extra_tbl_reg,
        } if step == 1 || step == -1 => {
            if let Some(done) = exec_affine_rmw(
                ctx,
                env,
                tbl,
                mul,
                add,
                read_reg,
                mul_reg,
                write_reg,
                extra_tbl_reg,
                index,
                step,
                batch,
            ) {
                if done > 0 {
                    ctx.regs[base] = Value::Integer((remaining - done as u64) as i64);
                    ctx.regs[base + 2] =
                        Value::Integer(index.wrapping_add(step.wrapping_mul(done as i64)));
                }
                return ExecOutcome::Continue;
            }
        }
        _ => {}
    }

    let done = exec_general(kernel, ctx, env, index, step, batch);
    if done > 0 {
        ctx.regs[base] = Value::Integer((remaining - done as u64) as i64);
        ctx.regs[base + 2] = Value::Integer(index.wrapping_add(step.wrapping_mul(done as i64)));
    }
    ExecOutcome::Continue
}

// ---------------------------------------------------------------------------
// Fast Tier 1: Contiguous array sum/sub reduction (`acc = acc +/- t[i]`)

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn exec_read_sum(
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    tbl_src: InvariantSrc,
    acc_reg: u8,
    tmp_reg: u8,
    extra_tbl_reg: Option<u8>,
    is_sub: bool,
    i0: i64,
    step: i64,
    batch: usize,
) -> Option<usize> {
    let h = resolve_invariant_table(tbl_src, ctx.regs, ctx.heap, env)?;
    if !guard_table_mt(ctx.heap, h, USE_READ, env) {
        return None;
    }
    let arr = ctx.heap.get(h).ok()?.array_view();
    let (start, end, n) = contiguous_slice_range(i0, step, batch, arr.len())?;
    let slice = arr.range(start..end);

    match ctx.regs[usize::from(acc_reg)] {
        Value::Integer(acc_i) => {
            // The run of integer tags in iteration order: from the start, or
            // from the end for a descending `step == -1`. Its sum is
            // order-independent (wrapping addition), and the element read
            // last is the run's far end.
            let (run, last) = if step == 1 {
                let run = slice.int_prefix();
                (run, run.last())
            } else {
                let run = slice.int_suffix();
                (run, run.first())
            };
            // An empty run: the first element might be a Float (promoting
            // the integer accumulator); fall back to `General` / interpreter.
            let last = last?;
            let done = run.len();
            let total = run.sum();
            let final_acc = if is_sub {
                acc_i.wrapping_sub(total)
            } else {
                acc_i.wrapping_add(total)
            };
            ctx.regs[usize::from(acc_reg)] = Value::Integer(final_acc);
            ctx.regs[usize::from(tmp_reg)] = Value::Integer(last);
            if let Some(r) = extra_tbl_reg {
                ctx.regs[usize::from(r)] = Value::Table(h);
            }
            Some(done)
        }
        Value::Float(mut acc_f) => {
            // Strictly sequential left-to-right IEEE 754 accumulation (no reassociation).
            let mut done = 0usize;
            if step == 1 {
                for val in slice.iter() {
                    let v = match val {
                        Value::Float(f) => f,
                        Value::Integer(i) => i as f64,
                        _ => break,
                    };
                    acc_f = if is_sub { acc_f - v } else { acc_f + v };
                    done += 1;
                }
            } else {
                for val in slice.iter().rev() {
                    let v = match val {
                        Value::Float(f) => f,
                        Value::Integer(i) => i as f64,
                        _ => break,
                    };
                    acc_f = if is_sub { acc_f - v } else { acc_f + v };
                    done += 1;
                }
            }
            if done == 0 {
                return Some(0);
            }
            let last_elem = if step == 1 {
                slice.at(done - 1)
            } else {
                slice.at(n - done)
            };
            ctx.regs[usize::from(acc_reg)] = Value::Float(acc_f);
            ctx.regs[usize::from(tmp_reg)] = last_elem;
            if let Some(r) = extra_tbl_reg {
                ctx.regs[usize::from(r)] = Value::Table(h);
            }
            Some(done)
        }
        _ => Some(0),
    }
}

// ---------------------------------------------------------------------------
// Fast Tier 2: Contiguous array constant & affine fills (`t[i] = c_i * i + c_0`)

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn exec_const_fill(
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    tbl_src: InvariantSrc,
    val_src: FillValSrc,
    val_reg: Option<u8>,
    extra_tbl_reg: Option<u8>,
    i0: i64,
    step: i64,
    batch: usize,
) -> Option<usize> {
    let h = resolve_invariant_table(tbl_src, ctx.regs, ctx.heap, env)?;
    if !guard_table_mt(ctx.heap, h, USE_WRITE, env) {
        return None;
    }
    let val = match val_src {
        FillValSrc::Int(n) => Value::Integer(n),
        FillValSrc::Float(f) => Value::Float(f.get()),
        FillValSrc::Bool(b) => Value::Boolean(b),
        FillValSrc::Const(k) => *ctx.constants.get(usize::from(k))?,
        FillValSrc::Reg(r) => ctx.regs[usize::from(r)],
        FillValSrc::Upval(uv) => read_invariant_upval(ctx.heap, env, uv)?,
    };
    if val.is_nil() {
        // Never write nil inside a kernel (may shrink border).
        return Some(0);
    }
    let arr_len = ctx.heap.get(h).ok()?.array_size();
    let (start, end, n) = contiguous_slice_range(i0, step, batch, arr_len)?;
    let is_coll = val.gc_ref().is_some();
    ctx.heap
        .table_array_batch_mut(h, start, end, is_coll, |mut slice| {
            slice.fill(val);
        })
        .ok()?;
    if let Some(r) = val_reg {
        ctx.regs[usize::from(r)] = val;
    }
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Some(n)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn exec_affine_fill(
    kernel: &ArrayKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    tbl_src: InvariantSrc,
    c_i_src: ScalarSrc,
    c_0_src: ScalarSrc,
    c_0_neg: bool,
    val_reg: Option<u8>,
    extra_tbl_reg: Option<u8>,
    has_extra_writes: bool,
    i0: i64,
    step: i64,
    batch: usize,
) -> Option<usize> {
    let h = resolve_invariant_table(tbl_src, ctx.regs, ctx.heap, env)?;
    if !guard_table_mt(ctx.heap, h, USE_WRITE, env) {
        return None;
    }
    let Value::Integer(c_i) = resolve_scalar(c_i_src, ctx.regs, ctx.heap, env)? else {
        return None;
    };
    let Value::Integer(c_0_raw) = resolve_scalar(c_0_src, ctx.regs, ctx.heap, env)? else {
        return None;
    };
    let c_0 = if c_0_neg {
        c_0_raw.wrapping_neg()
    } else {
        c_0_raw
    };

    let arr_len = ctx.heap.get(h).ok()?.array_size();
    let (start, end, n) = contiguous_slice_range(i0, step, batch, arr_len)?;
    let fast_n = if has_extra_writes {
        if n <= 1 {
            return None;
        }
        n - 1
    } else {
        n
    };

    let (fast_start, fast_end) = if step == 1 {
        (start, start + fast_n)
    } else {
        (end - fast_n, end)
    };

    let cur = c_i.wrapping_mul(i0).wrapping_add(c_0);
    let delta = c_i.wrapping_mul(step);
    let last_val = cur.wrapping_add(delta.wrapping_mul((fast_n - 1) as i64));

    // In slot order the values run from the iteration's first value
    // (ascending) or its last value (descending), `c_i` apart.
    let first = if step == 1 { cur } else { last_val };
    ctx.heap
        .table_array_batch_mut(h, fast_start, fast_end, false, move |mut slice| {
            slice.set_int_sequence(first, c_i);
        })
        .ok()?;

    if has_extra_writes {
        // Execute the 1 final iteration through `exec_general` so every
        // intermediate temporary register matches the interpreter bit-for-bit.
        let tail_i = i0.wrapping_add(step.wrapping_mul(fast_n as i64));
        let tail_done = exec_general(kernel, ctx, env, tail_i, step, 1);
        return Some(fast_n + tail_done);
    }

    if let Some(r) = val_reg {
        ctx.regs[usize::from(r)] = Value::Integer(last_val);
    }
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Some(fast_n)
}

// ---------------------------------------------------------------------------
// Fast Tier 3: Contiguous in-place RMW (`t[i] = t[i] * mul +/- add`)

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn exec_affine_rmw(
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    tbl_src: InvariantSrc,
    mul_src: Option<ScalarSrc>,
    add_src: Option<(ScalarSrc, bool)>,
    read_reg: u8,
    mul_reg: Option<u8>,
    write_reg: u8,
    extra_tbl_reg: Option<u8>,
    i0: i64,
    step: i64,
    batch: usize,
) -> Option<usize> {
    let h = resolve_invariant_table(tbl_src, ctx.regs, ctx.heap, env)?;
    if !guard_table_mt(ctx.heap, h, USE_READ | USE_WRITE, env) {
        return None;
    }

    let mul_val = match mul_src {
        Some(s) => Some(resolve_scalar(s, ctx.regs, ctx.heap, env)?),
        None => None,
    };
    let add_val = match add_src {
        Some((s, neg)) => Some((resolve_scalar(s, ctx.regs, ctx.heap, env)?, neg)),
        None => None,
    };

    // Determine whether the arithmetic is pure integer or float.
    let is_int = mul_val.is_none_or(|v| matches!(v, Value::Integer(_)))
        && add_val.is_none_or(|(v, _)| matches!(v, Value::Integer(_)));
    let is_num = mul_val.is_none_or(|v| matches!(v, Value::Integer(_) | Value::Float(_)))
        && add_val.is_none_or(|(v, _)| matches!(v, Value::Integer(_) | Value::Float(_)));
    if !is_num {
        return Some(0);
    }

    let arr_len = ctx.heap.get(h).ok()?.array_size();
    let (start, end, n) = contiguous_slice_range(i0, step, batch, arr_len)?;

    if is_int {
        let mul_i = match mul_val {
            Some(Value::Integer(m)) => m,
            None => 1,
            _ => unreachable!(),
        };
        let add_i = match add_val {
            Some((Value::Integer(a), false)) => a,
            Some((Value::Integer(a), true)) => a.wrapping_neg(),
            None => 0,
            _ => unreachable!(),
        };
        let has_mul = mul_val.is_some();

        let (done, last_read, last_written) = ctx
            .heap
            .table_array_batch_mut(h, start, end, false, move |mut slice| {
                // The run of integer tags in iteration order; the element
                // updated last is its far end. Elements are independent, so
                // the run updates in slot order.
                let mut run = if step == 1 {
                    slice.int_prefix_mut()
                } else {
                    slice.int_suffix_mut()
                };
                let done = run.len();
                if done == 0 {
                    return (0, 0, 0);
                }
                let last_read = run.get(if step == 1 { done - 1 } else { 0 });
                // Separate loops keep `has_mul` out of the element loop.
                if has_mul {
                    run.map(|v| v.wrapping_mul(mul_i).wrapping_add(add_i));
                } else {
                    run.map(|v| v.wrapping_add(add_i));
                }
                let last_written = if has_mul {
                    last_read.wrapping_mul(mul_i).wrapping_add(add_i)
                } else {
                    last_read.wrapping_add(add_i)
                };
                (done, last_read, last_written)
            })
            .ok()?;

        if done == 0 {
            // Leading element may be a Float (promoting int op -> float);
            // let `General` handle mixed int/float elements.
            return None;
        }
        if read_reg != write_reg {
            ctx.regs[usize::from(read_reg)] = Value::Integer(last_read);
        }
        if let Some(mr) = mul_reg {
            ctx.regs[usize::from(mr)] = Value::Integer(last_read.wrapping_mul(mul_i));
        }
        ctx.regs[usize::from(write_reg)] = Value::Integer(last_written);
        if let Some(r) = extra_tbl_reg {
            ctx.regs[usize::from(r)] = Value::Table(h);
        }
        return Some(done);
    }

    // Float RMW path: `t[i] = t[i] * mul_f +/- add_f`.
    // Exact Lua 5.5 rounding: separate multiply and add/sub (no FMA contraction).
    let mul_f = mul_val.map(|v| match v {
        Value::Float(f) => f,
        Value::Integer(i) => i as f64,
        _ => unreachable!(),
    });
    let add_f = add_val.map(|(v, is_sub)| {
        let f = match v {
            Value::Float(f) => f,
            Value::Integer(i) => i as f64,
            _ => unreachable!(),
        };
        (f, is_sub)
    });

    let (done, last_read_val, last_mul_val, last_written) = ctx
        .heap
        .table_array_batch_mut(h, start, end, false, |mut slice| {
            let mut done = 0usize;
            let mut last_read_val = Value::Nil;
            let mut last_mul_val = Value::Nil;
            let mut last_written = 0.0f64;

            let mut step_slot = |mut slot: SlotMut<'_>| -> bool {
                let raw = slot.get();
                let x = match raw {
                    Value::Float(f) => f,
                    Value::Integer(i) => i as f64,
                    _ => return false,
                };
                // Preserve exact intermediate type if `mul_val` is Integer and `raw` is Integer!
                let after_mul_val = match (mul_val, mul_f) {
                    (Some(Value::Integer(mi)), _) => match raw {
                        Value::Integer(ri) => Value::Integer(ri.wrapping_mul(mi)),
                        _ => Value::Float(x * (mi as f64)),
                    },
                    (Some(_), Some(mf)) => Value::Float(x * mf),
                    _ => raw,
                };
                let cur_f = match after_mul_val {
                    Value::Float(f) => f,
                    Value::Integer(i) => i as f64,
                    _ => unreachable!(),
                };
                let next = match add_f {
                    Some((af, false)) => cur_f + af,
                    Some((af, true)) => cur_f - af,
                    None => cur_f,
                };
                slot.set(Value::Float(next));
                last_read_val = raw;
                last_mul_val = after_mul_val;
                last_written = next;
                done += 1;
                true
            };

            if step == 1 {
                for slot in slice.iter_mut() {
                    if !step_slot(slot) {
                        break;
                    }
                }
            } else {
                for slot in slice.iter_mut().rev() {
                    if !step_slot(slot) {
                        break;
                    }
                }
            }
            (done, last_read_val, last_mul_val, last_written)
        })
        .ok()?;

    let _ = n;
    if done == 0 {
        return Some(0);
    }
    if read_reg != write_reg {
        ctx.regs[usize::from(read_reg)] = last_read_val;
    }
    if let Some(mr) = mul_reg {
        ctx.regs[usize::from(mr)] = last_mul_val;
    }
    ctx.regs[usize::from(write_reg)] = Value::Float(last_written);
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Some(done)
}

// ---------------------------------------------------------------------------
// Fast Tier 4: General array + arithmetic register-IR executor

#[inline(always)]
fn eval_bin_op(op: BinOp, lhs: Value, rhs: Value) -> Option<Value> {
    match op {
        BinOp::Add => match (lhs, rhs) {
            (Value::Integer(a), Value::Integer(b)) => Some(Value::Integer(a.wrapping_add(b))),
            (Value::Float(a), Value::Float(b)) => Some(Value::Float(a + b)),
            (Value::Integer(a), Value::Float(b)) => Some(Value::Float(a as f64 + b)),
            (Value::Float(a), Value::Integer(b)) => Some(Value::Float(a + b as f64)),
            _ => None,
        },
        BinOp::Sub => match (lhs, rhs) {
            (Value::Integer(a), Value::Integer(b)) => Some(Value::Integer(a.wrapping_sub(b))),
            (Value::Float(a), Value::Float(b)) => Some(Value::Float(a - b)),
            (Value::Integer(a), Value::Float(b)) => Some(Value::Float(a as f64 - b)),
            (Value::Float(a), Value::Integer(b)) => Some(Value::Float(a - b as f64)),
            _ => None,
        },
        BinOp::Mul => match (lhs, rhs) {
            (Value::Integer(a), Value::Integer(b)) => Some(Value::Integer(a.wrapping_mul(b))),
            (Value::Float(a), Value::Float(b)) => Some(Value::Float(a * b)),
            (Value::Integer(a), Value::Float(b)) => Some(Value::Float(a as f64 * b)),
            (Value::Float(a), Value::Integer(b)) => Some(Value::Float(a * b as f64)),
            _ => None,
        },
        BinOp::Div => {
            let a = to_f64(lhs)?;
            let b = to_f64(rhs)?;
            Some(Value::Float(a / b))
        }
        BinOp::Pow => {
            let a = to_f64(lhs)?;
            let b = to_f64(rhs)?;
            Some(Value::Float(pow(a, b)))
        }
        BinOp::IDiv => match (lhs, rhs) {
            (Value::Integer(a), Value::Integer(b)) => idiv(a, b).map(Value::Integer),
            _ => {
                let a = to_f64(lhs)?;
                let b = to_f64(rhs)?;
                Some(Value::Float(floor(a / b)))
            }
        },
        BinOp::Mod => match (lhs, rhs) {
            (Value::Integer(a), Value::Integer(b)) => imod(a, b).map(Value::Integer),
            _ => {
                let a = to_f64(lhs)?;
                let b = to_f64(rhs)?;
                Some(Value::Float(fmod(a, b)))
            }
        },
        BinOp::BAnd => Some(Value::Integer(to_int_exact(lhs)? & to_int_exact(rhs)?)),
        BinOp::BOr => Some(Value::Integer(to_int_exact(lhs)? | to_int_exact(rhs)?)),
        BinOp::BXor => Some(Value::Integer(to_int_exact(lhs)? ^ to_int_exact(rhs)?)),
        BinOp::Shl => Some(Value::Integer(shiftl(
            to_int_exact(lhs)?,
            to_int_exact(rhs)?,
        ))),
        BinOp::Shr => Some(Value::Integer(shiftr(
            to_int_exact(lhs)?,
            to_int_exact(rhs)?,
        ))),
    }
}

#[inline(always)]
fn to_f64(v: Value) -> Option<f64> {
    match v {
        Value::Float(f) => Some(f),
        Value::Integer(i) => Some(i as f64),
        _ => None,
    }
}

#[inline(always)]
fn to_int_exact(v: Value) -> Option<i64> {
    match v {
        Value::Integer(i) => Some(i),
        Value::Float(f) => float_to_int(f, F2I::Exact),
        _ => None,
    }
}

fn exec_general(
    kernel: &ArrayKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    i0: i64,
    step: i64,
    batch: usize,
) -> usize {
    // 1. Resolve all upvalues referenced by `GETUPVAL` (invariant across batch).
    let mut upval_vals = [Value::Nil; MAX_UPVALS];
    for (slot, &uv) in kernel.used_upvals.iter().enumerate() {
        let Some(v) = read_invariant_upval(ctx.heap, env, uv) else {
            return 0;
        };
        upval_vals[slot] = v;
    }

    // 2. Validate all statically-known loop-invariant tables once per batch.
    let mut inv_handles: [Option<Gc<Table>>; MAX_INV_TABLES] = [None; MAX_INV_TABLES];
    for (idx, spec) in kernel.inv_tables.iter().enumerate() {
        let Some(h) = resolve_invariant_table(spec.src, ctx.regs, ctx.heap, env) else {
            return 0;
        };
        if !guard_table_mt(ctx.heap, h, spec.uses, env) {
            return 0;
        }
        inv_handles[idx] = Some(h);
    }

    // 3. Precompute `#t` for every `LEN` whose table is NOT aliased with any
    //    table written in this loop.
    let mut cached_lens: [Option<i64>; MAX_LENS] = [None; MAX_LENS];
    let mut len_handles: [Option<Gc<Table>>; MAX_LENS] = [None; MAX_LENS];
    for (len_idx, &inv_idx) in kernel.len_inv_indices.iter().enumerate() {
        let Some(h) = inv_handles[usize::from(inv_idx)] else {
            return 0;
        };
        len_handles[len_idx] = Some(h);
        let aliased_with_write = kernel.has_dynamic_write
            || kernel
                .inv_tables
                .iter()
                .enumerate()
                .any(|(j, s)| (s.uses & USE_WRITE) != 0 && inv_handles[j] == Some(h));
        if !aliased_with_write {
            let Ok(len) = ctx.heap.table_len(h) else {
                return 0;
            };
            cached_lens[len_idx] = Some(len);
        }
    }

    // 4. Load live-in registers into compact scratch slots.
    let mut slots = [Value::Nil; MAX_SLOTS];
    for &ls in &kernel.live_ins {
        slots[usize::from(ls.slot) & SLOT_MASK] = ctx.regs[usize::from(ls.reg)];
    }

    let mut saved = [Value::Nil; MAX_SLOTS];
    let mut undo: [Option<(Gc<Table>, usize, Value)>; MAX_WRITES] = [None; MAX_WRITES];
    let idx_slot = usize::from(kernel.idx_slot) & SLOT_MASK;
    let needs_undo = kernel.needs_undo;
    let mut cur_index = i0;
    let mut done = 0usize;

    'batch: for _ in 0..batch {
        for &s in &*kernel.restore {
            saved[usize::from(s) & SLOT_MASK] = slots[usize::from(s) & SLOT_MASK];
        }
        let mut n_undo = 0usize;
        slots[idx_slot] = Value::Integer(cur_index);

        for &op in &kernel.ops {
            let ok = match op {
                IrOp::Move { dst, src } => {
                    slots[usize::from(dst) & SLOT_MASK] = slots[usize::from(src) & SLOT_MASK];
                    true
                }
                IrOp::LoadInt { dst, val } => {
                    slots[usize::from(dst) & SLOT_MASK] = Value::Integer(val);
                    true
                }
                IrOp::LoadFloat { dst, val } => {
                    slots[usize::from(dst) & SLOT_MASK] = Value::Float(val.get());
                    true
                }
                IrOp::LoadBool { dst, val } => {
                    slots[usize::from(dst) & SLOT_MASK] = Value::Boolean(val);
                    true
                }
                IrOp::LoadConst { dst, k_idx } => {
                    if let Some(&v) = ctx.constants.get(usize::from(k_idx)) {
                        slots[usize::from(dst) & SLOT_MASK] = v;
                        true
                    } else {
                        false
                    }
                }
                IrOp::LoadUpval { dst, uv_slot } => {
                    slots[usize::from(dst) & SLOT_MASK] = upval_vals[usize::from(uv_slot)];
                    true
                }
                IrOp::BinRR {
                    op: bop,
                    dst,
                    lhs,
                    rhs,
                } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    let b = slots[usize::from(rhs) & SLOT_MASK];
                    if let Some(res) = eval_bin_op(bop, a, b) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::BinRI {
                    op: bop,
                    dst,
                    lhs,
                    rhs,
                } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    if let Some(res) = eval_bin_op(bop, a, Value::Integer(rhs)) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::BinRF {
                    op: bop,
                    dst,
                    lhs,
                    rhs,
                } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    if let Some(res) = eval_bin_op(bop, a, Value::Float(rhs.get())) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::ShlIR { dst, lhs, rhs } => {
                    let b = slots[usize::from(rhs) & SLOT_MASK];
                    if let Some(ri) = to_int_exact(b) {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Integer(shiftl(lhs, ri));
                        true
                    } else {
                        false
                    }
                }
                IrOp::Unm { dst, src } => match slots[usize::from(src) & SLOT_MASK] {
                    Value::Integer(n) => {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Integer(n.wrapping_neg());
                        true
                    }
                    Value::Float(f) => {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Float(-f);
                        true
                    }
                    _ => false,
                },
                IrOp::BNot { dst, src } => {
                    if let Some(n) = to_int_exact(slots[usize::from(src) & SLOT_MASK]) {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Integer(!n);
                        true
                    } else {
                        false
                    }
                }
                IrOp::GetI {
                    dst,
                    tbl_slot,
                    inv_tbl,
                    key,
                } => {
                    let h = if inv_tbl != DYNAMIC_TBL {
                        inv_handles[usize::from(inv_tbl)]
                    } else {
                        match slots[usize::from(tbl_slot) & SLOT_MASK] {
                            Value::Table(h) if guard_table_mt(ctx.heap, h, USE_READ, env) => {
                                Some(h)
                            }
                            _ => None,
                        }
                    };
                    if let Some(h) = h {
                        let idx = usize::from(key) - 1;
                        if let Ok(tbl) = ctx.heap.get(h) {
                            if let Some(v) = tbl.array_view().get(idx) {
                                slots[usize::from(dst) & SLOT_MASK] = v;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::GetTable {
                    dst,
                    tbl_slot,
                    inv_tbl,
                    key_slot,
                } => {
                    if let Value::Integer(k) = slots[usize::from(key_slot) & SLOT_MASK] {
                        let h = if inv_tbl != DYNAMIC_TBL {
                            inv_handles[usize::from(inv_tbl)]
                        } else {
                            match slots[usize::from(tbl_slot) & SLOT_MASK] {
                                Value::Table(h) if guard_table_mt(ctx.heap, h, USE_READ, env) => {
                                    Some(h)
                                }
                                _ => None,
                            }
                        };
                        if let Some(h) = h {
                            let idx = int_key_index(k);
                            if let Ok(tbl) = ctx.heap.get(h) {
                                if let Some(v) = tbl.array_view().get(idx) {
                                    slots[usize::from(dst) & SLOT_MASK] = v;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::SetI {
                    tbl_slot,
                    inv_tbl,
                    key,
                    val,
                } => {
                    let v = match val {
                        SlotValSrc::Slot(s) => Some(slots[usize::from(s) & SLOT_MASK]),
                        SlotValSrc::Const(c) => ctx.constants.get(usize::from(c)).copied(),
                    };
                    if let Some(v) = v.filter(|v| !v.is_nil()) {
                        let h = if inv_tbl != DYNAMIC_TBL {
                            inv_handles[usize::from(inv_tbl)]
                        } else {
                            match slots[usize::from(tbl_slot) & SLOT_MASK] {
                                Value::Table(h) if guard_table_mt(ctx.heap, h, USE_WRITE, env) => {
                                    Some(h)
                                }
                                _ => None,
                            }
                        };
                        if let Some(h) = h {
                            let idx = usize::from(key) - 1;
                            match ctx.heap.table_set_array_slot(h, idx, v) {
                                Ok(Some(old)) => {
                                    if needs_undo {
                                        undo[n_undo] = Some((h, idx, old));
                                        n_undo += 1;
                                    }
                                    true
                                }
                                _ => false,
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::SetTable {
                    tbl_slot,
                    inv_tbl,
                    key_slot,
                    val,
                } => {
                    if let Value::Integer(k) = slots[usize::from(key_slot) & SLOT_MASK] {
                        let v = match val {
                            SlotValSrc::Slot(s) => Some(slots[usize::from(s) & SLOT_MASK]),
                            SlotValSrc::Const(c) => ctx.constants.get(usize::from(c)).copied(),
                        };
                        if let Some(v) = v.filter(|v| !v.is_nil()) {
                            let h = if inv_tbl != DYNAMIC_TBL {
                                inv_handles[usize::from(inv_tbl)]
                            } else {
                                match slots[usize::from(tbl_slot) & SLOT_MASK] {
                                    Value::Table(h)
                                        if guard_table_mt(ctx.heap, h, USE_WRITE, env) =>
                                    {
                                        Some(h)
                                    }
                                    _ => None,
                                }
                            };
                            if let Some(h) = h {
                                let idx = int_key_index(k);
                                match ctx.heap.table_set_array_slot(h, idx, v) {
                                    Ok(Some(old)) => {
                                        if needs_undo {
                                            undo[n_undo] = Some((h, idx, old));
                                            n_undo += 1;
                                        }
                                        true
                                    }
                                    _ => false,
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::Len { dst, len_idx } => {
                    let li = usize::from(len_idx);
                    if let Some(len) = cached_lens[li] {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Integer(len);
                        true
                    } else if let Some(h) = len_handles[li] {
                        if let Ok(len) = ctx.heap.table_len(h) {
                            slots[usize::from(dst) & SLOT_MASK] = Value::Integer(len);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            };

            if !ok {
                for &s in &*kernel.restore {
                    slots[usize::from(s) & SLOT_MASK] = saved[usize::from(s) & SLOT_MASK];
                }
                while n_undo > 0 {
                    n_undo -= 1;
                    if let Some((h, idx, old)) = undo[n_undo] {
                        let _ = ctx.heap.table_set_array_slot(h, idx, old);
                    }
                }
                break 'batch;
            }
        }

        done += 1;
        cur_index = cur_index.wrapping_add(step);
    }

    if done > 0 {
        for &wb in &kernel.writebacks {
            ctx.regs[usize::from(wb.reg)] = slots[usize::from(wb.slot) & SLOT_MASK];
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomics::AtomicBool;
    use crate::compile::opcodes::{create_abck, create_abx};
    use crate::table::Table;
    use crate::vm::hotloop::execute_kernel;
    use alloc::vec;

    fn ctx_for<'a>(code: &'a [u32], constants: &'a [Value]) -> RecognizeCtx<'a> {
        RecognizeCtx {
            kind: BackedgeKind::ForInt,
            code,
            constants,
            backedge_pc: code.len(),
            loop_start: 0,
            instr: *code.last().unwrap(),
        }
    }

    #[test]
    fn recognizes_fast_plans_and_rejects_invalid_shapes() {
        let backedge = create_abx(OpCode::ForLoop, 2, 4);
        // ReadSum: r0 = r0 + r1[r4] (base = 2, idx = 4)
        let read_sum = [
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::Add, 0, 0, 5, 0),
            create_abck(OpCode::MmBin, 0, 5, 6, 0),
            backedge,
        ];
        let Some(LoopKernel::Array(k)) = recognize(&ctx_for(&read_sum, &[])) else {
            panic!("expected ArrayKernel for ReadSum");
        };
        assert!(matches!(k.fast, FastPlan::ReadSum { is_sub: false, .. }));

        // ConstFill: r1[r4] = 0 (const 0)
        let fill_k = [
            create_abck(OpCode::SetTable, 1, 4, 0, 1),
            create_abx(OpCode::ForLoop, 2, 2),
        ];
        let consts_zero = [Value::Integer(0)];
        let Some(LoopKernel::Array(k)) = recognize(&ctx_for(&fill_k, &consts_zero)) else {
            panic!("expected ArrayKernel for ConstFill");
        };
        assert!(matches!(k.fast, FastPlan::ConstFill { .. }));

        // AffineFill: r5 = r4 + r0; r1[r4] = r5
        let affine_fill = [
            create_abck(OpCode::Add, 5, 4, 0, 0),
            create_abck(OpCode::MmBin, 4, 0, 6, 0),
            create_abck(OpCode::SetTable, 1, 4, 5, 0),
            create_abx(OpCode::ForLoop, 2, 4),
        ];
        let Some(LoopKernel::Array(k)) = recognize(&ctx_for(&affine_fill, &[])) else {
            panic!("expected ArrayKernel for AffineFill");
        };
        assert!(matches!(k.fast, FastPlan::AffineFill { .. }));

        // AffineRmw: r5 = r1[r4]; r5 = r5 + r0; r1[r4] = r5
        let affine_rmw = [
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::Add, 5, 5, 0, 0),
            create_abck(OpCode::MmBin, 5, 0, 6, 0),
            create_abck(OpCode::SetTable, 1, 4, 5, 0),
            create_abx(OpCode::ForLoop, 2, 5),
        ];
        let Some(LoopKernel::Array(k)) = recognize(&ctx_for(&affine_rmw, &[])) else {
            panic!("expected ArrayKernel for AffineRmw");
        };
        assert!(matches!(k.fast, FastPlan::AffineRmw { .. }));

        // Rejects: LEN on loop index (non-invariant), constant nil write, key 0, ForFloat, pure arith.
        let len_idx = [
            create_abck(OpCode::Len, 0, 4, 0, 0),
            create_abx(OpCode::ForLoop, 2, 2),
        ];
        assert!(recognize(&ctx_for(&len_idx, &[])).is_none());

        let nil_write = [
            create_abck(OpCode::SetTable, 1, 4, 0, 1),
            create_abx(OpCode::ForLoop, 2, 2),
        ];
        assert!(recognize(&ctx_for(&nil_write, &[Value::Nil])).is_none());

        let zero_geti = [
            create_abck(OpCode::GetI, 0, 1, 0, 0),
            create_abx(OpCode::ForLoop, 2, 2),
        ];
        assert!(recognize(&ctx_for(&zero_geti, &[])).is_none());

        let pure_arith = [
            create_abck(OpCode::Move, 0, 4, 0, 0),
            create_abx(OpCode::ForLoop, 2, 2),
        ];
        assert!(recognize(&ctx_for(&pure_arith, &[])).is_none());

        let mut float_ctx = ctx_for(&read_sum, &[]);
        float_ctx.kind = BackedgeKind::ForFloat;
        assert!(recognize(&float_ctx).is_none());
    }

    #[test]
    fn multi_write_undo_rolls_back_failing_iteration_atomically() {
        // Loop body (base = 2, idx = 4):
        //   r0[r4] = r4          (write #1 into table a)
        //   r5 = r1[r4]          (read from table b)
        //   r6 = r4 // r5        (fails when b[i] == 0!)
        //   r1[r4] = r6          (write #2 into table b)
        let code = [
            create_abck(OpCode::SetTable, 0, 4, 4, 0),
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::IDiv, 6, 4, 5, 0),
            create_abck(OpCode::MmBin, 4, 5, 12, 0),
            create_abck(OpCode::SetTable, 1, 4, 6, 0),
            create_abx(OpCode::ForLoop, 2, 6),
        ];
        // General-only: built directly, as `recognize` no longer compiles it (#157).
        let kernel = LoopKernel::Array(Box::new(
            recognize_kernel(&ctx_for(&code, &[])).expect("recognized"),
        ));
        let mut heap = Heap::default();
        let ta = heap.alloc(Table::with_capacity(10, 0));
        let tb = heap.alloc(Table::with_capacity(10, 0));
        for k in 1..=10i64 {
            heap.table_set_int(ta, k, Value::Integer(999)).unwrap();
            // b[4] == 0 triggers div-by-zero on iteration i = 4!
            let bv = if k == 4 { 0 } else { 1 };
            heap.table_set_int(tb, k, Value::Integer(bv)).unwrap();
        }
        let before_bytes = heap.total_bytes();
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Table(ta);
        regs[1] = Value::Table(tb);
        // Start at i = 1 with 9 remaining backedges (batch = 9, i = 1..=9).
        regs[2] = Value::Integer(9);
        regs[3] = Value::Integer(1);
        regs[4] = Value::Integer(1);

        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ectx), ExecOutcome::Continue);
        // Zero Lua heap allocations during execution.
        assert_eq!(heap.total_bytes(), before_bytes);
        // Iterations i = 1, 2, 3 committed; stopped cleanly BEFORE i = 4.
        assert!(matches!(regs[2], Value::Integer(6)));
        assert!(matches!(regs[4], Value::Integer(4)));
        assert!(matches!(
            heap.table_get_int(ta, 1).unwrap(),
            Value::Integer(1)
        ));
        assert!(matches!(
            heap.table_get_int(ta, 2).unwrap(),
            Value::Integer(2)
        ));
        assert!(matches!(
            heap.table_get_int(ta, 3).unwrap(),
            Value::Integer(3)
        ));
        // CRITICAL: write #1 of failing iteration i = 4 was rolled back to 999!
        assert!(matches!(
            heap.table_get_int(ta, 4).unwrap(),
            Value::Integer(999)
        ));
        assert!(matches!(
            heap.table_get_int(tb, 3).unwrap(),
            Value::Integer(3)
        ));
        assert!(matches!(
            heap.table_get_int(tb, 4).unwrap(),
            Value::Integer(0)
        ));
        // Scratch regs hold the exact values from iteration i = 3.
        assert!(matches!(regs[5], Value::Integer(1)));
        assert!(matches!(regs[6], Value::Integer(3)));
    }

    #[test]
    fn nil_write_and_oob_side_exit_before_mutation() {
        // Loop body (base = 2, idx = 4): r0[r4] = r1[r4]
        let code = [
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::SetTable, 0, 4, 5, 0),
            create_abx(OpCode::ForLoop, 2, 3),
        ];
        // General-only: built directly, as `recognize` no longer compiles it (#157).
        let kernel = LoopKernel::Array(Box::new(
            recognize_kernel(&ctx_for(&code, &[])).expect("recognized"),
        ));
        let mut heap = Heap::default();
        let dst = heap.alloc(Table::with_capacity(8, 0));
        let src = heap.alloc(Table::with_capacity(8, 0));
        for k in 1..=8i64 {
            heap.table_set_int(dst, k, Value::Integer(77)).unwrap();
            let v = if k == 5 {
                Value::Nil
            } else {
                Value::Integer(k * 10)
            };
            heap.table_set_int(src, k, v).unwrap();
        }
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Table(dst);
        regs[1] = Value::Table(src);
        regs[2] = Value::Integer(7);
        regs[3] = Value::Integer(1);
        regs[4] = Value::Integer(1);

        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ectx), ExecOutcome::Continue);
        // Committed i = 1..=4, stopped before nil write at i = 5!
        assert!(matches!(regs[2], Value::Integer(3)));
        assert!(matches!(regs[4], Value::Integer(5)));
        assert!(matches!(
            heap.table_get_int(dst, 4).unwrap(),
            Value::Integer(40)
        ));
        assert!(matches!(
            heap.table_get_int(dst, 5).unwrap(),
            Value::Integer(77)
        ));
        assert!(matches!(regs[5], Value::Integer(40)));
    }

    #[test]
    fn fast_plan_read_sum_commits_partial_batch_before_non_integer() {
        let code = [
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::Add, 0, 0, 5, 0),
            create_abck(OpCode::MmBin, 0, 5, 6, 0),
            create_abx(OpCode::ForLoop, 2, 4),
        ];
        let kernel = recognize(&ctx_for(&code, &[])).expect("recognized");
        let mut heap = Heap::default();
        let arr = heap.alloc(Table::with_capacity(10, 0));
        for k in 1..=10i64 {
            let v = if k == 7 {
                Value::Boolean(false)
            } else {
                Value::Integer(k)
            };
            heap.table_set_int(arr, k, v).unwrap();
        }
        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Integer(0);
        regs[1] = Value::Table(arr);
        regs[2] = Value::Integer(9);
        regs[3] = Value::Integer(1);
        regs[4] = Value::Integer(1);

        let mut ectx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute_kernel(&kernel, &mut ectx), ExecOutcome::Continue);
        // Committed i = 1..=6 (sum = 21), stopped before boolean at i = 7!
        assert!(matches!(regs[0], Value::Integer(21)));
        assert!(matches!(regs[2], Value::Integer(3)));
        assert!(matches!(regs[4], Value::Integer(7)));
        assert!(matches!(regs[5], Value::Integer(6)));
    }

    #[test]
    fn array_kernel_heap_bytes_is_nonzero_and_consistent() {
        let code = vec![
            create_abck(OpCode::GetTable, 5, 1, 4, 0),
            create_abck(OpCode::Add, 0, 0, 5, 0),
            create_abck(OpCode::MmBin, 0, 5, 6, 0),
            create_abx(OpCode::ForLoop, 2, 4),
        ];
        let Some(LoopKernel::Array(k)) = recognize(&ctx_for(&code, &[])) else {
            panic!("expected ArrayKernel");
        };
        assert!(k.heap_bytes() > 0);
    }
}
