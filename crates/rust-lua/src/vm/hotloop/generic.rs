//! Recognizer and executor for generic `for` loops over `ipairs`, `pairs` and
//! `next` (`BackedgeKind::TFor`, #125).
//!
//! Accepts straight-line `OP_TFORCALL` / `OP_TFORLOOP` loop bodies built from
//! the union of the arithmetic/bitwise opcodes of #127 and the table-array
//! opcodes of #123 (`MOVE`, `LOADI`, `LOADF`, `LOADTRUE`, `LOADFALSE`, `LOADK`,
//! `GETUPVAL`, arithmetic/bitwise/shift ops with `MMBIN*`, `UNM`, `BNOT`,
//! `GETI`, `SETI`, `GETTABLE`, `SETTABLE`, `LEN`), as well as empty bodies.
//!
//! Semantics match `luaV_execute` (`OP_TFORCALL`/`OP_TFORLOOP`), `ipairsaux`,
//! `luaB_next`, `luaH_next`, `findindex`, `luaH_getint`, `luaH_getn`,
//! `luaO_rawarith`, `luaV_idiv`, `luaV_mod`, `luaV_modf`, `luaV_shiftl`,
//! `luai_numpow`, `luai_numidiv`, and `luaC_barrierback` in Lua 5.5.1
//! (`lvm.c`, `lbaselib.c`, `ltable.c`, `lgc.c`).
//!
//! # Side-exit and safety contract
//!
//! - **Iterator identity guard**: only accelerates when `regs[base]` matches
//!   the base library's `ipairs` iterator (`ipairs_aux`) or `next` by
//!   generational [`Gc`] handle identity, and `regs[base + 1]` is a
//!   [`Value::Table`]. Any custom iterator (including any `__pairs` metamethod
//!   that returns a custom iterator) or non-table state side-exits immediately.
//! - **Plain table guards**: for `ipairs`, the iterated table must have no
//!   `__index` metamethod. In the body, read tables must have no `__index`,
//!   written tables must have no `__newindex`, and `LEN` tables must have no
//!   `__len`.
//! - **Traversal order & modifications**: `ipairs` walks `1, 2, ...` through
//!   `Table::array_view()` and stops at the first `nil` (or side-exits to
//!   `TFORCALL` if traversal continues into the hash part or wraps `i64::MAX`).
//!   `pairs`/`next` locates the exact starting slot via
//!   [`Heap::table_next_position`] (`findindex` of `luaH_next`), then walks
//!   `Table::array_view()` and `Table::hash_nodes()` in `luaH_next` order. Any
//!   invalid key (`invalid key to 'next'`) or table modification that the guard
//!   cannot prove harmless (non-integer key, out-of-bounds key, `nil` write,
//!   or inserting into an absent slot of a table being traversed by
//!   `pairs`/`next`) rolls back the current iteration and side-exits so the
//!   interpreter executes it with exact Lua 5.5 semantics.
//! - **GC barriers & bounded interrupts**: table writes go through
//!   [`Heap::table_set_array_slot`] (`luaC_barrierback`). Every fast and
//!   general loop checks `ctx.interrupt` at least once per [`BATCH_LIMIT`]
//!   (4096) iterations or scanned hash nodes.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use crate::compile::opcodes::{
    OpCode, TagMethod, arg_a, arg_b, arg_bx, arg_c, arg_k, arg_sbx, arg_sc, get_opcode,
};
use crate::heap::{Gc, Heap};
use crate::number::{F2I, float_to_int, floor, fmod, idiv, imod, pow, shiftl, shiftr};
use crate::table::{ArrayView, Node, Table, int_key_index};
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
const USE_READ: u8 = 1 << 0;
const USE_WRITE: u8 = 1 << 1;
const USE_LEN: u8 = 1 << 2;

/// Exact IEEE 754 `f64` bit pattern wrapper so kernel descriptors derive `Eq`.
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

/// Which built-in base-library iterator is driving the loop at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IterKind {
    Ipairs,
    Next,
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

/// Loop-invariant source of a table value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InvariantSrc {
    Reg(u8),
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

/// One decoded straight-line instruction from a generic `for` body.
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
    GetUpval {
        dst: u8,
        uv_idx: u8,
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
    GetIInv {
        dst: u8,
        inv_tbl: u8,
        key_idx: u8,
    },
    GetIDyn {
        dst: u8,
        tbl_slot: u8,
        key_idx: u8,
    },
    SetIInv {
        inv_tbl: u8,
        key_idx: u8,
        val: SlotValSrc,
    },
    SetIDyn {
        tbl_slot: u8,
        key_idx: u8,
        val: SlotValSrc,
    },
    GetTableInv {
        dst: u8,
        inv_tbl: u8,
        key_slot: u8,
    },
    GetTableDyn {
        dst: u8,
        tbl_slot: u8,
        key_slot: u8,
    },
    SetTableInv {
        inv_tbl: u8,
        key_slot: u8,
        val: SlotValSrc,
    },
    SetTableDyn {
        tbl_slot: u8,
        key_slot: u8,
        val: SlotValSrc,
    },
    LenInv {
        dst: u8,
        len_idx: u8,
    },
}

/// Loop-invariant table entry resolved and metatable-guarded once per batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InvTableSpec {
    src: InvariantSrc,
    uses: u8,
}

/// Loop-invariant `LEN` specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LenSpec {
    inv_tbl: u8,
    may_alias_write: bool,
}

/// Specialized fast-path plan for the most common generic `for` reductions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FastPlan {
    /// Empty body (`for k, v in pairs(t) do end`).
    NoOp,
    /// `acc = acc +/- v` (e.g. `for _, v in pairs(t) do sum = sum + v end`).
    SumVal { acc: u8, is_sub: bool },
    /// `acc = acc +/- k` (e.g. `for k in pairs(t) do sum = sum + k end`).
    SumKey { acc: u8, is_sub: bool },
    /// `tmp = acc +/- a; acc = tmp +/- b` where `{a, b} = {k, v}`
    /// (e.g. `for i, v in ipairs(a) do sum = sum + i + v end`,
    /// `for k, v in next, t do sum = sum + k + v end`).
    SumKeyVal {
        acc: u8,
        tmp: Option<u8>,
        k_first: bool,
        sub_k: bool,
        sub_v: bool,
    },
    /// General `[Value; MAX_SLOTS]` IR executor.
    None,
}

/// Compiled general register-IR body supporting all #127 and #123 opcodes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GeneralBody {
    ops: Box<[IrOp]>,
    /// Number of active scratch slots (`<= MAX_SLOTS`).
    slot_count: u8,
    /// Scratch slot for `base + 3` (`k`), if referenced.
    key_slot: Option<u8>,
    /// Scratch slot for `base + 4` (`v`), if referenced and `n_vars >= 2`.
    val_slot: Option<u8>,
    /// Extra loop-variable slots (`base + 5 .. base + 3 + n_vars`) referenced by
    /// the body; reset to `Value::Nil` before every iteration.
    extra_var_slots: Box<[u8]>,
    /// `(slot_idx, lua_reg)` for every non-loop-var live-in register loaded at
    /// batch entry.
    live_in: Box<[(u8, u8)]>,
    /// `(slot_idx, lua_reg)` for every written register outside `base..base+3+n_vars`.
    write_back_outer: Box<[(u8, u8)]>,
    /// `(slot_idx, lua_reg)` for written loop-variable registers inside
    /// `base + 4 .. base + 3 + n_vars` (written back only when exiting to `TFORCALL`).
    write_back_vars: Box<[(u8, u8)]>,
    /// Closure upvalue indices loaded once at batch entry.
    upvals: Box<[u8]>,
    /// Loop-invariant tables guarded once at batch entry.
    inv_tables: Box<[InvTableSpec]>,
    /// `LEN` targets (hoisted when unaliased with writes).
    lens: Box<[LenSpec]>,
}

impl GeneralBody {
    fn heap_bytes(&self) -> usize {
        self.ops.len() * size_of::<IrOp>()
            + self.extra_var_slots.len() * size_of::<u8>()
            + self.live_in.len() * size_of::<(u8, u8)>()
            + self.write_back_outer.len() * size_of::<(u8, u8)>()
            + self.write_back_vars.len() * size_of::<(u8, u8)>()
            + self.upvals.len() * size_of::<u8>()
            + self.inv_tables.len() * size_of::<InvTableSpec>()
            + self.lens.len() * size_of::<LenSpec>()
    }
}

/// Cached kernel for a hot generic `for` loop (`OP_TFORCALL` / `OP_TFORLOOP`).
///
/// Holds no GC handles or `Value`s, so `LuaProto::trace` needs no changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GenericKernel {
    /// Base register `A` of `OP_TFORCALL` / `OP_TFORLOOP` (`<= 250`).
    base: u8,
    /// Number of loop variables `C` from `OP_TFORCALL` (`>= 1`, `base + 3 + n_vars <= 256`).
    n_vars: u8,
    /// PC immediately after `OP_TFORLOOP` (the loop exit target, e.g. `OP_CLOSE`).
    /// `OP_TFORCALL` sits at `backedge_pc - 2`.
    backedge_pc: u32,
    /// Fast specialized plan when the body matches a common reduction shape.
    fast: FastPlan,
    /// Full general IR fallback (handles every recognized opcode and dynamic type
    /// transitions).
    general: GeneralBody,
}

impl GenericKernel {
    pub(super) fn heap_bytes(&self) -> usize {
        self.general.heap_bytes()
    }
}

// ---------------------------------------------------------------------------
// Bit-set helpers over 256 Lua registers

#[inline(always)]
fn bit_set(bits: &mut [u64; 4], r: u8) {
    bits[usize::from(r >> 6)] |= 1u64 << (r & 63);
}

#[inline(always)]
fn bit_has(bits: &[u64; 4], r: u8) -> bool {
    (bits[usize::from(r >> 6)] & (1u64 << (r & 63))) != 0
}

// ---------------------------------------------------------------------------
// Recognition (`BackedgeKind::TFor`)

/// Recognizes generic `for` loop bodies driven by `OP_TFORCALL` / `OP_TFORLOOP`.
pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    if ctx.kind != BackedgeKind::TFor {
        return None;
    }
    if ctx.backedge_pc < ctx.loop_start + 2 || ctx.backedge_pc > ctx.code.len() {
        return None;
    }
    if get_opcode(ctx.instr) != OpCode::TForLoop {
        return None;
    }
    let base = arg_a(ctx.instr) as u8;
    if base > 250 {
        return None;
    }
    let tforcall = ctx.code[ctx.backedge_pc - 2];
    if get_opcode(tforcall) != OpCode::TForCall || arg_a(tforcall) as u8 != base {
        return None;
    }
    let n_vars = arg_c(tforcall) as u8;
    if n_vars == 0 || usize::from(base) + 3 + usize::from(n_vars) > 256 {
        return None;
    }
    let backedge_pc = u32::try_from(ctx.backedge_pc).ok()?;

    let body = &ctx.code[ctx.loop_start..ctx.backedge_pc - 2];
    let (raw_ops, n_writes) = decode_body(body, ctx.constants, base)?;
    if raw_ops.len() > MAX_BODY_OPS || n_writes > MAX_WRITES {
        return None;
    }

    let kernel = build_kernel(base, n_vars, backedge_pc, &raw_ops)?;
    Some(LoopKernel::Generic(Box::new(kernel)))
}

/// Decodes `body` into [`RawOp`]s, checking control-register invariants,
/// `MMBIN*` companions, and constant-pool bounds.
fn decode_body(body: &[u32], constants: &[Value], base: u8) -> Option<(Vec<RawOp>, usize)> {
    let mut ops = Vec::with_capacity(body.len());
    let mut pc = 0usize;
    let mut n_writes = 0usize;
    // Hidden iterator/state/close slots (`base..=base + 2`) may be neither read
    // nor written. `base + 3` (the `const` control variable `k`) may be read
    // but never written.
    let is_hidden_ctrl = |r: u8| r >= base && r <= base + 2;
    let is_ctrl_write = |r: u8| r >= base && r <= base + 3;

    while pc < body.len() {
        let ins = body[pc];
        let op = get_opcode(ins);
        let a = arg_a(ins) as u8;

        let raw = match op {
            OpCode::Move => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) || is_hidden_ctrl(c) {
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
                    return None;
                }
                pc += 1;
                RawOp::Unm { dst: a, src: b }
            }
            OpCode::BNot => {
                let b = arg_b(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
                    return None;
                }
                pc += 1;
                RawOp::BNot { dst: a, src: b }
            }
            OpCode::GetI => {
                let b = arg_b(ins) as u8;
                let c = arg_c(ins) as u8;
                if is_ctrl_write(a) || is_hidden_ctrl(b) || c == 0 {
                    return None;
                }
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
                if is_hidden_ctrl(a) || b == 0 {
                    return None;
                }
                let val = if is_k {
                    let k = *constants.get(usize::from(c))?;
                    if k.is_nil() {
                        return None;
                    }
                    ValSrc::Const(c)
                } else {
                    if is_hidden_ctrl(c) {
                        return None;
                    }
                    ValSrc::Reg(c)
                };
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) || is_hidden_ctrl(c) {
                    return None;
                }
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
                if is_hidden_ctrl(a) || is_hidden_ctrl(b) {
                    return None;
                }
                let val = if is_k {
                    let k = *constants.get(usize::from(c))?;
                    if k.is_nil() {
                        return None;
                    }
                    ValSrc::Const(c)
                } else {
                    if is_hidden_ctrl(c) {
                        return None;
                    }
                    ValSrc::Reg(c)
                };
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
                if is_ctrl_write(a) || is_hidden_ctrl(b) {
                    return None;
                }
                pc += 1;
                RawOp::Len { dst: a, tbl: b }
            }
            _ => return None,
        };
        ops.push(raw);
    }

    Some((ops, n_writes))
}

/// Compiles decoded `raw_ops` into a [`GenericKernel`].
fn build_kernel(
    base: u8,
    n_vars: u8,
    backedge_pc: u32,
    raw_ops: &[RawOp],
) -> Option<GenericKernel> {
    let key_reg = base + 3;
    let val_reg = (n_vars >= 2).then_some(base + 4);
    let var_end = (usize::from(base) + 3 + usize::from(n_vars)) as u16;
    let is_loop_var = |r: u8| u16::from(r) >= u16::from(key_reg) && u16::from(r) < var_end;

    // Pass 1: register liveness and referenced registers.
    let mut written = [0u64; 4];
    let mut live_in = [0u64; 4];
    let mut referenced = [0u64; 4];

    for &op in raw_ops {
        let mut mark_read = |r: u8| {
            bit_set(&mut referenced, r);
            if !is_loop_var(r) && !bit_has(&written, r) {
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
        if let Some(d) = dst_written {
            bit_set(&mut referenced, d);
            bit_set(&mut written, d);
        }
    }

    // Map each referenced Lua register to a compact scratch slot (`0..MAX_SLOTS`).
    let mut reg_to_slot = [u8::MAX; 256];
    let mut slot_count = 0usize;
    let mut live_in_vec = Vec::new();
    let mut wb_outer_vec = Vec::new();
    let mut wb_vars_vec = Vec::new();
    let mut extra_var_slots_vec = Vec::new();

    for r in 0u16..256 {
        let r_u8 = r as u8;
        if !bit_has(&referenced, r_u8) {
            continue;
        }
        if slot_count >= MAX_SLOTS {
            return None;
        }
        let s = slot_count as u8;
        reg_to_slot[usize::from(r_u8)] = s;
        slot_count += 1;
        if bit_has(&live_in, r_u8) {
            live_in_vec.push((s, r_u8));
        }
        if bit_has(&written, r_u8) {
            if is_loop_var(r_u8) {
                wb_vars_vec.push((s, r_u8));
            } else {
                wb_outer_vec.push((s, r_u8));
            }
        }
        if r >= u16::from(base) + 5 && r < var_end {
            extra_var_slots_vec.push(s);
        }
    }

    let key_slot =
        (reg_to_slot[usize::from(key_reg)] != u8::MAX).then(|| reg_to_slot[usize::from(key_reg)]);
    let val_slot = val_reg.and_then(|vr| {
        let s = reg_to_slot[usize::from(vr)];
        (s != u8::MAX).then_some(s)
    });

    // Pass 2: track loop-invariant origins (registers never written and not
    // loop variables, plus upvalues loaded by `GETUPVAL` and copied by `MOVE`).
    let mut inv_origin: [Option<InvariantSrc>; 256] = [None; 256];
    for r in 0u16..256 {
        let r_u8 = r as u8;
        if !is_loop_var(r_u8) && !bit_has(&written, r_u8) {
            inv_origin[usize::from(r_u8)] = Some(InvariantSrc::Reg(r_u8));
        }
    }

    let mut upvals_vec: Vec<u8> = Vec::new();
    let mut inv_tables_vec: Vec<InvTableSpec> = Vec::new();
    let mut lens_vec: Vec<LenSpec> = Vec::new();
    let mut ir_ops = Vec::with_capacity(raw_ops.len());
    let mut has_writes = false;

    let add_upval = |upvals: &mut Vec<u8>, uv: u8| -> Option<u8> {
        if let Some(pos) = upvals.iter().position(|&u| u == uv) {
            return Some(pos as u8);
        }
        if upvals.len() >= MAX_UPVALS {
            return None;
        }
        let idx = upvals.len() as u8;
        upvals.push(uv);
        Some(idx)
    };

    let add_inv_table =
        |tables: &mut Vec<InvTableSpec>, src: InvariantSrc, use_flag: u8| -> Option<u8> {
            if let Some(pos) = tables.iter().position(|t| t.src == src) {
                tables[pos].uses |= use_flag;
                return Some(pos as u8);
            }
            if tables.len() >= MAX_INV_TABLES {
                return None;
            }
            let idx = tables.len() as u8;
            tables.push(InvTableSpec {
                src,
                uses: use_flag,
            });
            Some(idx)
        };

    let mut op_inv_src: Vec<Option<InvariantSrc>> = Vec::with_capacity(raw_ops.len());
    for &op in raw_ops {
        let src_here = match op {
            RawOp::GetI { tbl, .. }
            | RawOp::SetI { tbl, .. }
            | RawOp::GetTable { tbl, .. }
            | RawOp::SetTable { tbl, .. }
            | RawOp::Len { tbl, .. } => inv_origin[usize::from(tbl)],
            _ => None,
        };
        op_inv_src.push(src_here);

        match op {
            RawOp::GetUpval { dst, uv } => {
                inv_origin[usize::from(dst)] = Some(InvariantSrc::Upval(uv));
            }
            RawOp::Move { dst, src } => {
                inv_origin[usize::from(dst)] = inv_origin[usize::from(src)];
            }
            RawOp::LoadInt { dst, .. }
            | RawOp::LoadFloat { dst, .. }
            | RawOp::LoadBool { dst, .. }
            | RawOp::LoadConst { dst, .. }
            | RawOp::BinRR { dst, .. }
            | RawOp::BinRI { dst, .. }
            | RawOp::BinRF { dst, .. }
            | RawOp::ShlIR { dst, .. }
            | RawOp::Unm { dst, .. }
            | RawOp::BNot { dst, .. }
            | RawOp::GetI { dst, .. }
            | RawOp::GetTable { dst, .. }
            | RawOp::Len { dst, .. } => {
                inv_origin[usize::from(dst)] = None;
            }
            RawOp::SetI { .. } | RawOp::SetTable { .. } => {
                has_writes = true;
            }
        }
    }

    // Pass 3: lower `raw_ops` into compact `IrOp`s.
    for (op_idx, &op) in raw_ops.iter().enumerate() {
        let map = |r: u8| reg_to_slot[usize::from(r)];
        let map_val = |v: ValSrc| match v {
            ValSrc::Reg(r) => SlotValSrc::Slot(map(r)),
            ValSrc::Const(c) => SlotValSrc::Const(c),
        };
        let ir = match op {
            RawOp::Move { dst, src } => IrOp::Move {
                dst: map(dst),
                src: map(src),
            },
            RawOp::LoadInt { dst, val } => IrOp::LoadInt { dst: map(dst), val },
            RawOp::LoadFloat { dst, val } => IrOp::LoadFloat { dst: map(dst), val },
            RawOp::LoadBool { dst, val } => IrOp::LoadBool { dst: map(dst), val },
            RawOp::LoadConst { dst, k_idx } => IrOp::LoadConst {
                dst: map(dst),
                k_idx,
            },
            RawOp::GetUpval { dst, uv } => {
                let uv_idx = add_upval(&mut upvals_vec, uv)?;
                IrOp::GetUpval {
                    dst: map(dst),
                    uv_idx,
                }
            }
            RawOp::BinRR { op, dst, lhs, rhs } => IrOp::BinRR {
                op,
                dst: map(dst),
                lhs: map(lhs),
                rhs: map(rhs),
            },
            RawOp::BinRI { op, dst, lhs, rhs } => IrOp::BinRI {
                op,
                dst: map(dst),
                lhs: map(lhs),
                rhs,
            },
            RawOp::BinRF { op, dst, lhs, rhs } => IrOp::BinRF {
                op,
                dst: map(dst),
                lhs: map(lhs),
                rhs,
            },
            RawOp::ShlIR { dst, lhs, rhs } => IrOp::ShlIR {
                dst: map(dst),
                lhs,
                rhs: map(rhs),
            },
            RawOp::Unm { dst, src } => IrOp::Unm {
                dst: map(dst),
                src: map(src),
            },
            RawOp::BNot { dst, src } => IrOp::BNot {
                dst: map(dst),
                src: map(src),
            },
            RawOp::GetI { dst, tbl, key } => {
                let key_idx = key - 1;
                if let Some(src) = op_inv_src[op_idx] {
                    let inv_tbl = add_inv_table(&mut inv_tables_vec, src, USE_READ)?;
                    IrOp::GetIInv {
                        dst: map(dst),
                        inv_tbl,
                        key_idx,
                    }
                } else {
                    IrOp::GetIDyn {
                        dst: map(dst),
                        tbl_slot: map(tbl),
                        key_idx,
                    }
                }
            }
            RawOp::SetI { tbl, key, val } => {
                let key_idx = key - 1;
                let val = map_val(val);
                if let Some(src) = op_inv_src[op_idx] {
                    let inv_tbl = add_inv_table(&mut inv_tables_vec, src, USE_WRITE)?;
                    IrOp::SetIInv {
                        inv_tbl,
                        key_idx,
                        val,
                    }
                } else {
                    IrOp::SetIDyn {
                        tbl_slot: map(tbl),
                        key_idx,
                        val,
                    }
                }
            }
            RawOp::GetTable { dst, tbl, key_reg } => {
                if let Some(src) = op_inv_src[op_idx] {
                    let inv_tbl = add_inv_table(&mut inv_tables_vec, src, USE_READ)?;
                    IrOp::GetTableInv {
                        dst: map(dst),
                        inv_tbl,
                        key_slot: map(key_reg),
                    }
                } else {
                    IrOp::GetTableDyn {
                        dst: map(dst),
                        tbl_slot: map(tbl),
                        key_slot: map(key_reg),
                    }
                }
            }
            RawOp::SetTable { tbl, key_reg, val } => {
                let val = map_val(val);
                if let Some(src) = op_inv_src[op_idx] {
                    let inv_tbl = add_inv_table(&mut inv_tables_vec, src, USE_WRITE)?;
                    IrOp::SetTableInv {
                        inv_tbl,
                        key_slot: map(key_reg),
                        val,
                    }
                } else {
                    IrOp::SetTableDyn {
                        tbl_slot: map(tbl),
                        key_slot: map(key_reg),
                        val,
                    }
                }
            }
            RawOp::Len { dst, tbl: _ } => {
                let src = op_inv_src[op_idx]?;
                let inv_tbl = add_inv_table(&mut inv_tables_vec, src, USE_LEN)?;
                if lens_vec.len() >= MAX_LENS {
                    return None;
                }
                let len_idx = lens_vec.len() as u8;
                lens_vec.push(LenSpec {
                    inv_tbl,
                    may_alias_write: has_writes,
                });
                IrOp::LenInv {
                    dst: map(dst),
                    len_idx,
                }
            }
        };
        ir_ops.push(ir);
    }

    let fast = match_fast_plan(base, n_vars, raw_ops);

    let general = GeneralBody {
        ops: ir_ops.into_boxed_slice(),
        slot_count: slot_count as u8,
        key_slot,
        val_slot,
        extra_var_slots: extra_var_slots_vec.into_boxed_slice(),
        live_in: live_in_vec.into_boxed_slice(),
        write_back_outer: wb_outer_vec.into_boxed_slice(),
        write_back_vars: wb_vars_vec.into_boxed_slice(),
        upvals: upvals_vec.into_boxed_slice(),
        inv_tables: inv_tables_vec.into_boxed_slice(),
        lens: lens_vec.into_boxed_slice(),
    };

    Some(GenericKernel {
        base,
        n_vars,
        backedge_pc,
        fast,
        general,
    })
}

/// Detects specialized fast-path reduction bodies (`NoOp`, `SumVal`, `SumKey`,
/// `SumKeyVal`).
fn match_fast_plan(base: u8, n_vars: u8, raw_ops: &[RawOp]) -> FastPlan {
    let key_reg = base + 3;
    let val_reg = (n_vars >= 2).then_some(base + 4);
    let var_end = (usize::from(base) + 3 + usize::from(n_vars)) as u16;
    let is_outer = |r: u8| r < base || u16::from(r) >= var_end;

    match raw_ops {
        [] => FastPlan::NoOp,
        [RawOp::BinRR { op, dst, lhs, rhs }] if is_outer(*dst) => {
            let acc = *dst;
            if let Some(vr) = val_reg {
                match op {
                    BinOp::Add if (*lhs == acc && *rhs == vr) || (*lhs == vr && *rhs == acc) => {
                        return FastPlan::SumVal { acc, is_sub: false };
                    }
                    BinOp::Sub if *lhs == acc && *rhs == vr => {
                        return FastPlan::SumVal { acc, is_sub: true };
                    }
                    _ => {}
                }
            }
            match op {
                BinOp::Add
                    if (*lhs == acc && *rhs == key_reg) || (*lhs == key_reg && *rhs == acc) =>
                {
                    FastPlan::SumKey { acc, is_sub: false }
                }
                BinOp::Sub if *lhs == acc && *rhs == key_reg => {
                    FastPlan::SumKey { acc, is_sub: true }
                }
                _ => FastPlan::None,
            }
        }
        [
            RawOp::BinRR {
                op: op1,
                dst: d1,
                lhs: l1,
                rhs: r1,
            },
            RawOp::BinRR {
                op: op2,
                dst: d2,
                lhs: l2,
                rhs: r2,
            },
        ] => {
            let Some(vr) = val_reg else {
                return FastPlan::None;
            };
            let acc = *d2;
            if !is_outer(acc) || !is_outer(*d1) {
                return FastPlan::None;
            }
            let tmp = (*d1 != acc).then_some(*d1);
            // Case 1: `d1 = acc +/- key_reg; acc = d1 +/- vr`
            let k_first_step1 = match op1 {
                BinOp::Add if (*l1 == acc && *r1 == key_reg) || (*l1 == key_reg && *r1 == acc) => {
                    Some(false)
                }
                BinOp::Sub if *l1 == acc && *r1 == key_reg => Some(true),
                _ => None,
            };
            if let Some(sub_k) = k_first_step1 {
                let step2 = match op2 {
                    BinOp::Add if (*l2 == *d1 && *r2 == vr) || (*l2 == vr && *r2 == *d1) => {
                        Some(false)
                    }
                    BinOp::Sub if *l2 == *d1 && *r2 == vr => Some(true),
                    _ => None,
                };
                if let Some(sub_v) = step2 {
                    return FastPlan::SumKeyVal {
                        acc,
                        tmp,
                        k_first: true,
                        sub_k,
                        sub_v,
                    };
                }
            }
            // Case 2: `d1 = acc +/- vr; acc = d1 +/- key_reg`
            let v_first_step1 = match op1 {
                BinOp::Add if (*l1 == acc && *r1 == vr) || (*l1 == vr && *r1 == acc) => Some(false),
                BinOp::Sub if *l1 == acc && *r1 == vr => Some(true),
                _ => None,
            };
            if let Some(sub_v) = v_first_step1 {
                let step2 = match op2 {
                    BinOp::Add
                        if (*l2 == *d1 && *r2 == key_reg) || (*l2 == key_reg && *r2 == *d1) =>
                    {
                        Some(false)
                    }
                    BinOp::Sub if *l2 == *d1 && *r2 == key_reg => Some(true),
                    _ => None,
                };
                if let Some(sub_k) = step2 {
                    return FastPlan::SumKeyVal {
                        acc,
                        tmp,
                        k_first: false,
                        sub_k,
                        sub_v,
                    };
                }
            }
            FastPlan::None
        }
        _ => FastPlan::None,
    }
}

// ---------------------------------------------------------------------------
// Runtime guards & environment helpers (no allocations, no GC safe points)

#[inline]
fn read_invariant_upval(heap: &Heap, env: Option<&BackedgeEnv<'_>>, uv_idx: u8) -> Option<Value> {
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
                env.below.get(index).copied()
            } else {
                heap.get(thread).ok()?.stack.get(index).copied()
            }
        }
    }
}

#[inline]
fn resolve_invariant_table(
    src: InvariantSrc,
    regs: &[Value; 256],
    heap: &Heap,
    env: Option<&BackedgeEnv<'_>>,
) -> Option<Gc<Table>> {
    let val = match src {
        InvariantSrc::Reg(r) => regs[usize::from(r)],
        InvariantSrc::Upval(uv) => read_invariant_upval(heap, env, uv)?,
    };
    match val {
        Value::Table(h) => Some(h),
        _ => None,
    }
}

/// Returns `true` if `table` has no metatable, or its metatable lacks all
/// metamethods required by `uses` (`USE_READ` -> `__index`, `USE_WRITE` ->
/// `__newindex`, `USE_LEN` -> `__len`).
#[inline]
fn guard_table_mt(heap: &Heap, h: Gc<Table>, uses: u8) -> bool {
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

// ---------------------------------------------------------------------------
// Register-exit helpers

/// Writes terminating `nil` loop variables into `regs[base + 3 .. base + 3 + n_vars]`
/// matching `OP_TFORCALL` + `moveresults` when `ipairs_aux` / `next` ends.
#[inline(always)]
fn write_nil_vars(regs: &mut [Value; 256], base: usize, n_vars: usize) {
    regs[base + 3..base + 3 + n_vars].fill(Value::Nil);
}

/// Writes `(k, v, nil...)` into `regs[base + 3 .. base + 3 + n_vars]` for
/// resuming at `loop_start` (`ExecOutcome::Continue`) or `tforcall_pc`
/// (`ExecOutcome::JumpTo(tforcall_pc)`).
#[inline(always)]
fn write_kv_vars(regs: &mut [Value; 256], base: usize, n_vars: usize, k: Value, v: Value) {
    regs[base + 3] = k;
    if n_vars >= 2 {
        regs[base + 4] = v;
    }
    if n_vars > 2 {
        regs[base + 5..base + 3 + n_vars].fill(Value::Nil);
    }
}

/// Exact wrapping sum `first + (first + 1) + ... + (first + count - 1)` in
/// `Z / 2^64 Z`.
#[inline(always)]
fn sum_consecutive_i64(first: i64, count: usize) -> i64 {
    let c = count as u64;
    let tri = c.wrapping_mul(c.wrapping_sub(1)) >> 1;
    (first as u64).wrapping_mul(c).wrapping_add(tri) as i64
}

#[inline(always)]
fn add_or_sub_i64(acc: i64, delta: i64, is_sub: bool) -> i64 {
    if is_sub {
        acc.wrapping_sub(delta)
    } else {
        acc.wrapping_add(delta)
    }
}

#[inline(always)]
fn add_or_sub_f64(acc: f64, delta: f64, is_sub: bool) -> f64 {
    if is_sub { acc - delta } else { acc + delta }
}

/// Reconstructs the exact `tmp` register value after the final wrapping `i64`
/// iteration `(last_k, last_v)` producing `final_sum`.
#[inline(always)]
fn reconstruct_tmp_i64(
    final_sum: i64,
    last_k: i64,
    last_v: i64,
    k_first: bool,
    sub_k: bool,
    sub_v: bool,
) -> i64 {
    if k_first {
        if sub_v {
            final_sum.wrapping_add(last_v)
        } else {
            final_sum.wrapping_sub(last_v)
        }
    } else if sub_k {
        final_sum.wrapping_add(last_k)
    } else {
        final_sum.wrapping_sub(last_k)
    }
}

#[inline(always)]
fn as_f64(v: Value) -> Option<f64> {
    match v {
        Value::Float(f) => Some(f),
        Value::Integer(i) => Some(i as f64),
        _ => None,
    }
}

/// Finds the last live `(key, value)` entry in `nodes[node_start..node_end]`
/// or `arr[arr_start..arr_end]`, falling back to `(k0, v0)`.
#[allow(clippy::too_many_arguments)]
#[inline]
fn find_last_live(
    arr: ArrayView<'_>,
    arr_start: usize,
    arr_end: usize,
    nodes: &[Node],
    node_start: usize,
    node_end: usize,
    k0: Value,
    v0: Value,
) -> (Value, Value) {
    if node_end > node_start {
        for n in nodes[node_start..node_end].iter().rev() {
            let v = n.value();
            if !v.is_nil() {
                return (n.key(), v);
            }
        }
    }
    if arr_end > arr_start {
        for i in (arr_start..arr_end).rev() {
            let v = arr.at(i);
            if !v.is_nil() {
                return (Value::Integer(i as i64 + 1), v);
            }
        }
    }
    (k0, v0)
}

// ---------------------------------------------------------------------------
// Execution entry point

/// Executes a cached [`GenericKernel`] under the side-exit contract.
pub(super) fn execute(
    kernel: &GenericKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
) -> ExecOutcome {
    let base = usize::from(kernel.base);
    let n_vars = usize::from(kernel.n_vars);
    // Entry guards that fail without touching a register return `Reject`, so
    // the framework demotes loops that never run over `next`/`ipairs` (for
    // example, a coroutine generator) instead of paying the guard forever.
    if base > 250 || base + 3 + n_vars > 256 {
        return ExecOutcome::Reject;
    }
    // The loop is ending (`OP_TFORLOOP` falls through on `nil`): not a reject.
    if ctx.regs[base + 3].is_nil() {
        return ExecOutcome::Continue;
    }

    // Iterator identity guard: exact generational `Gc<RustFunction>` match
    // against the base library's `ipairs_aux` or `next`.
    let Value::RustFunction(iter_h) = ctx.regs[base] else {
        return ExecOutcome::Reject;
    };
    let iter_kind = if ctx.heap.base_ipairs_aux() == Some(iter_h) {
        IterKind::Ipairs
    } else if ctx.heap.base_next() == Some(iter_h) {
        IterKind::Next
    } else {
        return ExecOutcome::Reject;
    };

    let Value::Table(iter_tbl) = ctx.regs[base + 1] else {
        return ExecOutcome::Reject;
    };

    // `ipairs_aux` calls `lua_geti` (honours `__index`); require no `__index`.
    if iter_kind == IterKind::Ipairs && !guard_table_mt(ctx.heap, iter_tbl, USE_READ) {
        return ExecOutcome::Reject;
    }

    let exit_pc = kernel.backedge_pc as usize;
    let tforcall_pc = exit_pc - 2;

    match kernel.fast {
        FastPlan::NoOp => {
            if let Some(outcome) = exec_noop(ctx, iter_kind, iter_tbl, base, n_vars, exit_pc) {
                return outcome;
            }
        }
        FastPlan::SumVal { acc, is_sub } => {
            if let Some(outcome) =
                exec_sum_val(ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc, is_sub)
            {
                return outcome;
            }
        }
        FastPlan::SumKey { acc, is_sub } => {
            if let Some(outcome) =
                exec_sum_key(ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc, is_sub)
            {
                return outcome;
            }
        }
        FastPlan::SumKeyVal {
            acc,
            tmp,
            k_first,
            sub_k,
            sub_v,
        } => {
            if let Some(outcome) = exec_sum_key_val(
                ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc, tmp, k_first, sub_k, sub_v,
            ) {
                return outcome;
            }
        }
        FastPlan::None => {}
    }

    exec_general(kernel, ctx, env, iter_kind, iter_tbl, tforcall_pc, exit_pc)
}

// ---------------------------------------------------------------------------
// FastPlan::NoOp

fn exec_noop(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
) -> Option<ExecOutcome> {
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let v0 = if n_vars >= 2 {
        ctx.regs[base + 4]
    } else {
        Value::Nil
    };

    match iter_kind {
        IterKind::Ipairs => {
            let Value::Integer(i0) = k0 else {
                return Some(ExecOutcome::Continue);
            };
            if i0 < 1 {
                return Some(ExecOutcome::Continue);
            }
            if i0 == i64::MAX {
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(i0).unwrap_or(arr.len());
            let mut last_k = i0;
            let mut last_v = v0;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                let live = arr.range(idx..chunk_end).non_nil_prefix();
                if idx + live < chunk_end {
                    write_nil_vars(ctx.regs, base, n_vars);
                    return Some(ExecOutcome::JumpTo(exit_pc));
                }
                idx = chunk_end;
                last_k = idx as i64;
                last_v = arr.at(idx - 1);
            }
            let next_k = last_k.wrapping_add(1);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let mut arr_idx = start_pos.min(arr.len());
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(arr, start_pos, arr_idx, nodes, 0, 0, k0, v0);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                arr_idx = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        start_pos.min(arr.len()),
                        arr.len(),
                        nodes,
                        node_start,
                        node_idx,
                        k0,
                        v0,
                    );
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                node_idx = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
            }

            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

// ---------------------------------------------------------------------------
// FastPlan::SumVal (`acc = acc +/- v`)

#[allow(clippy::too_many_arguments)]
fn exec_sum_val(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_reg: u8,
    is_sub: bool,
) -> Option<ExecOutcome> {
    let acc_idx = usize::from(acc_reg);
    match ctx.regs[acc_idx] {
        Value::Integer(sum0) => exec_sum_val_int(
            ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc_idx, sum0, is_sub,
        ),
        Value::Float(sum0) => exec_sum_val_float(
            ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc_idx, sum0, is_sub,
        ),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sum_val_int(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_idx: usize,
    sum0: i64,
    is_sub: bool,
) -> Option<ExecOutcome> {
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let Value::Integer(v0) = ctx.regs[base + 4] else {
        return None;
    };

    match iter_kind {
        IterKind::Ipairs => {
            let Value::Integer(i0) = k0 else {
                return Some(ExecOutcome::Continue);
            };
            if i0 < 1 {
                return Some(ExecOutcome::Continue);
            }
            let mut sum = add_or_sub_i64(sum0, v0, is_sub);
            if i0 == i64::MAX {
                ctx.regs[acc_idx] = Value::Integer(sum);
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(i0).unwrap_or(arr.len());
            let mut last_k = i0;
            let mut last_v = v0;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(
                        ctx.regs,
                        base,
                        n_vars,
                        Value::Integer(last_k),
                        Value::Integer(last_v),
                    );
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                let run = arr.range(idx..chunk_end).int_prefix();
                if let Some(v) = run.last() {
                    sum = add_or_sub_i64(sum, run.sum(), is_sub);
                    idx += run.len();
                    last_k = idx as i64;
                    last_v = v;
                }
                while idx < chunk_end {
                    match arr.at(idx) {
                        Value::Integer(v) => {
                            sum = add_or_sub_i64(sum, v, is_sub);
                            idx += 1;
                            last_k = idx as i64;
                            last_v = v;
                        }
                        Value::Nil => {
                            ctx.regs[acc_idx] = Value::Integer(sum);
                            write_nil_vars(ctx.regs, base, n_vars);
                            return Some(ExecOutcome::JumpTo(exit_pc));
                        }
                        other => {
                            ctx.regs[acc_idx] = Value::Integer(sum);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(idx as i64 + 1),
                                other,
                            );
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }
            let next_k = last_k.wrapping_add(1);
            ctx.regs[acc_idx] = Value::Integer(sum);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(
                    ctx.regs,
                    base,
                    n_vars,
                    Value::Integer(last_k),
                    Value::Integer(last_v),
                );
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let mut sum = add_or_sub_i64(sum0, v0, is_sub);
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let arr_start = start_pos.min(arr.len());
            let mut arr_idx = arr_start;
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        arr_start,
                        arr_idx,
                        nodes,
                        0,
                        0,
                        k0,
                        Value::Integer(v0),
                    );
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
                let run = arr.range(arr_idx..chunk_end).int_or_nil_prefix();
                sum = add_or_sub_i64(sum, run.sum_values(), is_sub);
                arr_idx += run.len();
                while arr_idx < chunk_end {
                    match arr.at(arr_idx) {
                        Value::Nil => arr_idx += 1,
                        Value::Integer(v) => {
                            sum = add_or_sub_i64(sum, v, is_sub);
                            arr_idx += 1;
                        }
                        other => {
                            ctx.regs[acc_idx] = Value::Integer(sum);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(arr_idx as i64 + 1),
                                other,
                            );
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        arr_start,
                        arr.len(),
                        nodes,
                        node_start,
                        node_idx,
                        k0,
                        Value::Integer(v0),
                    );
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
                let (delta, done) = scan_nodes_val_sum(&nodes[node_idx..chunk_end]);
                if done > 0 {
                    sum = add_or_sub_i64(sum, delta, is_sub);
                    node_idx += done;
                }
                while node_idx < chunk_end {
                    let n = nodes[node_idx];
                    match n.value() {
                        Value::Nil => node_idx += 1,
                        Value::Integer(v) => {
                            sum = add_or_sub_i64(sum, v, is_sub);
                            node_idx += 1;
                        }
                        other => {
                            ctx.regs[acc_idx] = Value::Integer(sum);
                            write_kv_vars(ctx.regs, base, n_vars, n.key(), other);
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }

            ctx.regs[acc_idx] = Value::Integer(sum);
            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sum_val_float(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_idx: usize,
    sum0: f64,
    is_sub: bool,
) -> Option<ExecOutcome> {
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let v0_raw = ctx.regs[base + 4];
    let v0 = as_f64(v0_raw)?;

    match iter_kind {
        IterKind::Ipairs => {
            let Value::Integer(i0) = k0 else {
                return Some(ExecOutcome::Continue);
            };
            if i0 < 1 {
                return Some(ExecOutcome::Continue);
            }
            let mut sum = add_or_sub_f64(sum0, v0, is_sub);
            if i0 == i64::MAX {
                ctx.regs[acc_idx] = Value::Float(sum);
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(i0).unwrap_or(arr.len());
            let mut last_k = i0;
            let mut last_v = v0_raw;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    ctx.regs[acc_idx] = Value::Float(sum);
                    write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                while idx < chunk_end {
                    let val = arr.at(idx);
                    if val.is_nil() {
                        ctx.regs[acc_idx] = Value::Float(sum);
                        write_nil_vars(ctx.regs, base, n_vars);
                        return Some(ExecOutcome::JumpTo(exit_pc));
                    }
                    let Some(vf) = as_f64(val) else {
                        ctx.regs[acc_idx] = Value::Float(sum);
                        write_kv_vars(ctx.regs, base, n_vars, Value::Integer(idx as i64 + 1), val);
                        return Some(ExecOutcome::Continue);
                    };
                    sum = add_or_sub_f64(sum, vf, is_sub);
                    idx += 1;
                    last_k = idx as i64;
                    last_v = val;
                }
            }
            let next_k = last_k.wrapping_add(1);
            ctx.regs[acc_idx] = Value::Float(sum);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let mut sum = add_or_sub_f64(sum0, v0, is_sub);
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let arr_start = start_pos.min(arr.len());
            let mut arr_idx = arr_start;
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(arr, arr_start, arr_idx, nodes, 0, 0, k0, v0_raw);
                    ctx.regs[acc_idx] = Value::Float(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
                while arr_idx < chunk_end {
                    let val = arr.at(arr_idx);
                    if !val.is_nil() {
                        let Some(vf) = as_f64(val) else {
                            ctx.regs[acc_idx] = Value::Float(sum);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(arr_idx as i64 + 1),
                                val,
                            );
                            return Some(ExecOutcome::Continue);
                        };
                        sum = add_or_sub_f64(sum, vf, is_sub);
                    }
                    arr_idx += 1;
                }
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        arr_start,
                        arr.len(),
                        nodes,
                        node_start,
                        node_idx,
                        k0,
                        v0_raw,
                    );
                    ctx.regs[acc_idx] = Value::Float(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
                while node_idx < chunk_end {
                    let n = nodes[node_idx];
                    let val = n.value();
                    if !val.is_nil() {
                        let Some(vf) = as_f64(val) else {
                            ctx.regs[acc_idx] = Value::Float(sum);
                            write_kv_vars(ctx.regs, base, n_vars, n.key(), val);
                            return Some(ExecOutcome::Continue);
                        };
                        sum = add_or_sub_f64(sum, vf, is_sub);
                    }
                    node_idx += 1;
                }
            }

            ctx.regs[acc_idx] = Value::Float(sum);
            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

// ---------------------------------------------------------------------------
// FastPlan::SumKey (`acc = acc +/- k`)

#[allow(clippy::too_many_arguments)]
fn exec_sum_key(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_reg: u8,
    is_sub: bool,
) -> Option<ExecOutcome> {
    let acc_idx = usize::from(acc_reg);
    let Value::Integer(sum0) = ctx.regs[acc_idx] else {
        return None;
    };
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let v0 = if n_vars >= 2 {
        ctx.regs[base + 4]
    } else {
        Value::Nil
    };
    let Value::Integer(k0_int) = k0 else {
        return None;
    };

    match iter_kind {
        IterKind::Ipairs => {
            if k0_int < 1 {
                return Some(ExecOutcome::Continue);
            }
            let mut sum = add_or_sub_i64(sum0, k0_int, is_sub);
            if k0_int == i64::MAX {
                ctx.regs[acc_idx] = Value::Integer(sum);
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(k0_int).unwrap_or(arr.len());
            let mut last_k = k0_int;
            let mut last_v = v0;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                let live = arr.range(idx..chunk_end).non_nil_prefix();
                if live > 0 {
                    let delta = sum_consecutive_i64(idx as i64 + 1, live);
                    sum = add_or_sub_i64(sum, delta, is_sub);
                }
                if idx + live < chunk_end {
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_nil_vars(ctx.regs, base, n_vars);
                    return Some(ExecOutcome::JumpTo(exit_pc));
                }
                idx = chunk_end;
                last_k = idx as i64;
                last_v = arr.at(idx - 1);
            }
            let next_k = last_k.wrapping_add(1);
            ctx.regs[acc_idx] = Value::Integer(sum);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let mut sum = add_or_sub_i64(sum0, k0_int, is_sub);
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let arr_start = start_pos.min(arr.len());
            let mut arr_idx = arr_start;
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(arr, arr_start, arr_idx, nodes, 0, 0, k0, v0);
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
                let keys = arr
                    .range(arr_idx..chunk_end)
                    .live_key_sum(arr_idx as i64 + 1);
                sum = add_or_sub_i64(sum, keys, is_sub);
                arr_idx = chunk_end;
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        arr_start,
                        arr.len(),
                        nodes,
                        node_start,
                        node_idx,
                        k0,
                        v0,
                    );
                    ctx.regs[acc_idx] = Value::Integer(sum);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
                let slice = &nodes[node_idx..chunk_end];
                let mut s0 = 0i64;
                let mut s1 = 0i64;
                let mut s2 = 0i64;
                let mut s3 = 0i64;
                let mut done = 0usize;
                for c in slice.chunks_exact(4) {
                    let (x0, ok0) = node_key_int_or_nil(c[0]);
                    let (x1, ok1) = node_key_int_or_nil(c[1]);
                    let (x2, ok2) = node_key_int_or_nil(c[2]);
                    let (x3, ok3) = node_key_int_or_nil(c[3]);
                    if (ok0 | ok1 | ok2 | ok3) != 0 {
                        break;
                    }
                    s0 = s0.wrapping_add(x0);
                    s1 = s1.wrapping_add(x1);
                    s2 = s2.wrapping_add(x2);
                    s3 = s3.wrapping_add(x3);
                    done += 4;
                }
                if done > 0 {
                    let total = s0.wrapping_add(s1).wrapping_add(s2).wrapping_add(s3);
                    sum = add_or_sub_i64(sum, total, is_sub);
                    node_idx += done;
                }
                while node_idx < chunk_end {
                    let n = nodes[node_idx];
                    let val = n.value();
                    if !val.is_nil() {
                        let Some(ki) = n.int_key() else {
                            ctx.regs[acc_idx] = Value::Integer(sum);
                            write_kv_vars(ctx.regs, base, n_vars, n.key(), val);
                            return Some(ExecOutcome::Continue);
                        };
                        sum = add_or_sub_i64(sum, ki, is_sub);
                    }
                    node_idx += 1;
                }
            }

            ctx.regs[acc_idx] = Value::Integer(sum);
            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

// ---------------------------------------------------------------------------
// FastPlan::SumKeyVal (`tmp = acc +/- k; acc = tmp +/- v` or vice versa)

#[allow(clippy::too_many_arguments)]
fn exec_sum_key_val(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_reg: u8,
    tmp_reg: Option<u8>,
    k_first: bool,
    sub_k: bool,
    sub_v: bool,
) -> Option<ExecOutcome> {
    let acc_idx = usize::from(acc_reg);
    match ctx.regs[acc_idx] {
        Value::Integer(sum0) => exec_sum_key_val_int(
            ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc_idx, sum0, tmp_reg, k_first,
            sub_k, sub_v,
        ),
        Value::Float(sum0) => exec_sum_key_val_float(
            ctx, iter_kind, iter_tbl, base, n_vars, exit_pc, acc_idx, sum0, tmp_reg, k_first,
            sub_k, sub_v,
        ),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sum_key_val_int(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_idx: usize,
    sum0: i64,
    tmp_reg: Option<u8>,
    k_first: bool,
    sub_k: bool,
    sub_v: bool,
) -> Option<ExecOutcome> {
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let (Value::Integer(k0_int), Value::Integer(v0)) = (k0, ctx.regs[base + 4]) else {
        return None;
    };

    let commit_regs = |regs: &mut [Value; 256], sum: i64, last_k: i64, last_v: i64| {
        regs[acc_idx] = Value::Integer(sum);
        if let Some(tr) = tmp_reg {
            regs[usize::from(tr)] = Value::Integer(reconstruct_tmp_i64(
                sum, last_k, last_v, k_first, sub_k, sub_v,
            ));
        }
    };

    match iter_kind {
        IterKind::Ipairs => {
            if k0_int < 1 {
                return Some(ExecOutcome::Continue);
            }
            let mut sum = add_or_sub_i64(add_or_sub_i64(sum0, k0_int, sub_k), v0, sub_v);
            if k0_int == i64::MAX {
                commit_regs(ctx.regs, sum, k0_int, v0);
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(k0_int).unwrap_or(arr.len());
            let mut last_k = k0_int;
            let mut last_v = v0;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    commit_regs(ctx.regs, sum, last_k, last_v);
                    write_kv_vars(
                        ctx.regs,
                        base,
                        n_vars,
                        Value::Integer(last_k),
                        Value::Integer(last_v),
                    );
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                let run = arr.range(idx..chunk_end).int_prefix();
                if let Some(v) = run.last() {
                    let sum_k = sum_consecutive_i64(idx as i64 + 1, run.len());
                    sum = add_or_sub_i64(add_or_sub_i64(sum, sum_k, sub_k), run.sum(), sub_v);
                    idx += run.len();
                    last_k = idx as i64;
                    last_v = v;
                }
                while idx < chunk_end {
                    match arr.at(idx) {
                        Value::Integer(v) => {
                            let k = idx as i64 + 1;
                            sum = add_or_sub_i64(add_or_sub_i64(sum, k, sub_k), v, sub_v);
                            idx += 1;
                            last_k = k;
                            last_v = v;
                        }
                        Value::Nil => {
                            commit_regs(ctx.regs, sum, last_k, last_v);
                            write_nil_vars(ctx.regs, base, n_vars);
                            return Some(ExecOutcome::JumpTo(exit_pc));
                        }
                        other => {
                            commit_regs(ctx.regs, sum, last_k, last_v);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(idx as i64 + 1),
                                other,
                            );
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }
            let next_k = last_k.wrapping_add(1);
            commit_regs(ctx.regs, sum, last_k, last_v);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(
                    ctx.regs,
                    base,
                    n_vars,
                    Value::Integer(last_k),
                    Value::Integer(last_v),
                );
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let mut sum = add_or_sub_i64(add_or_sub_i64(sum0, k0_int, sub_k), v0, sub_v);
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let commit_last = |regs: &mut [Value; 256],
                               sum: i64,
                               arr_start: usize,
                               arr_end: usize,
                               node_start: usize,
                               node_end: usize|
             -> (Value, Value) {
                let (lk, lv) = find_last_live(
                    arr,
                    arr_start,
                    arr_end,
                    nodes,
                    node_start,
                    node_end,
                    k0,
                    Value::Integer(v0),
                );
                let (Value::Integer(lki), Value::Integer(lvi)) = (lk, lv) else {
                    unreachable!("all committed entries were integers")
                };
                commit_regs(regs, sum, lki, lvi);
                (lk, lv)
            };

            let arr_start = start_pos.min(arr.len());
            let mut arr_idx = arr_start;
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = commit_last(ctx.regs, sum, arr_start, arr_idx, 0, 0);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
                let run = arr.range(arr_idx..chunk_end).int_or_nil_prefix();
                if run.len() > 0 {
                    let sum_k = run.sum_keys(arr_idx as i64 + 1);
                    sum =
                        add_or_sub_i64(add_or_sub_i64(sum, sum_k, sub_k), run.sum_values(), sub_v);
                    arr_idx += run.len();
                }
                while arr_idx < chunk_end {
                    match arr.at(arr_idx) {
                        Value::Nil => arr_idx += 1,
                        Value::Integer(v) => {
                            let k = arr_idx as i64 + 1;
                            sum = add_or_sub_i64(add_or_sub_i64(sum, k, sub_k), v, sub_v);
                            arr_idx += 1;
                        }
                        other => {
                            commit_last(ctx.regs, sum, arr_start, arr_idx, 0, 0);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(arr_idx as i64 + 1),
                                other,
                            );
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) =
                        commit_last(ctx.regs, sum, arr_start, arr.len(), node_start, node_idx);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
                let slice = &nodes[node_idx..chunk_end];
                let (delta, done) = if !sub_k && !sub_v {
                    scan_nodes_kv_sum::<false, false>(slice)
                } else if !sub_k && sub_v {
                    scan_nodes_kv_sum::<false, true>(slice)
                } else if sub_k && !sub_v {
                    scan_nodes_kv_sum::<true, false>(slice)
                } else {
                    scan_nodes_kv_sum::<true, true>(slice)
                };
                if done > 0 {
                    sum = sum.wrapping_add(delta);
                    node_idx += done;
                }
                while node_idx < chunk_end {
                    let n = nodes[node_idx];
                    match n.value() {
                        Value::Nil => node_idx += 1,
                        Value::Integer(v) => {
                            let Some(ki) = n.int_key() else {
                                commit_last(
                                    ctx.regs,
                                    sum,
                                    arr_start,
                                    arr.len(),
                                    node_start,
                                    node_idx,
                                );
                                write_kv_vars(ctx.regs, base, n_vars, n.key(), Value::Integer(v));
                                return Some(ExecOutcome::Continue);
                            };
                            sum = add_or_sub_i64(add_or_sub_i64(sum, ki, sub_k), v, sub_v);
                            node_idx += 1;
                        }
                        other => {
                            commit_last(ctx.regs, sum, arr_start, arr.len(), node_start, node_idx);
                            write_kv_vars(ctx.regs, base, n_vars, n.key(), other);
                            return Some(ExecOutcome::Continue);
                        }
                    }
                }
            }

            commit_last(ctx.regs, sum, arr_start, arr.len(), node_start, nodes.len());
            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_sum_key_val_float(
    ctx: &mut ExecCtx<'_>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    base: usize,
    n_vars: usize,
    exit_pc: usize,
    acc_idx: usize,
    sum0: f64,
    tmp_reg: Option<u8>,
    k_first: bool,
    sub_k: bool,
    sub_v: bool,
) -> Option<ExecOutcome> {
    let tforcall_pc = exit_pc - 2;
    let k0 = ctx.regs[base + 3];
    let v0_raw = ctx.regs[base + 4];
    let kf0 = as_f64(k0)?;
    let vf0 = as_f64(v0_raw)?;

    let step_f64 = |sum: f64, kf: f64, vf: f64| -> (f64, f64) {
        if k_first {
            let t = add_or_sub_f64(sum, kf, sub_k);
            (t, add_or_sub_f64(t, vf, sub_v))
        } else {
            let t = add_or_sub_f64(sum, vf, sub_v);
            (t, add_or_sub_f64(t, kf, sub_k))
        }
    };
    let commit = |regs: &mut [Value; 256], sum: f64, last_tmp: f64| {
        regs[acc_idx] = Value::Float(sum);
        if let Some(tr) = tmp_reg {
            regs[usize::from(tr)] = Value::Float(last_tmp);
        }
    };

    match iter_kind {
        IterKind::Ipairs => {
            let Value::Integer(i0) = k0 else {
                return Some(ExecOutcome::Continue);
            };
            if i0 < 1 {
                return Some(ExecOutcome::Continue);
            }
            let (mut last_tmp, mut sum) = step_f64(sum0, kf0, vf0);
            if i0 == i64::MAX {
                commit(ctx.regs, sum, last_tmp);
                return Some(ExecOutcome::JumpTo(tforcall_pc));
            }
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let mut idx = usize::try_from(i0).unwrap_or(arr.len());
            let mut last_k = i0;
            let mut last_v = v0_raw;

            while idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    commit(ctx.regs, sum, last_tmp);
                    write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (idx + BATCH_LIMIT as usize).min(arr.len());
                while idx < chunk_end {
                    let val = arr.at(idx);
                    if val.is_nil() {
                        commit(ctx.regs, sum, last_tmp);
                        write_nil_vars(ctx.regs, base, n_vars);
                        return Some(ExecOutcome::JumpTo(exit_pc));
                    }
                    let Some(vf) = as_f64(val) else {
                        commit(ctx.regs, sum, last_tmp);
                        write_kv_vars(ctx.regs, base, n_vars, Value::Integer(idx as i64 + 1), val);
                        return Some(ExecOutcome::Continue);
                    };
                    let k = idx as i64 + 1;
                    let (t, s) = step_f64(sum, k as f64, vf);
                    last_tmp = t;
                    sum = s;
                    idx += 1;
                    last_k = k;
                    last_v = val;
                }
            }
            let next_k = last_k.wrapping_add(1);
            commit(ctx.regs, sum, last_tmp);
            if next_k >= 1 && (tbl.hash_size() == 0 || tbl.get_int(next_k).is_nil()) {
                write_nil_vars(ctx.regs, base, n_vars);
                Some(ExecOutcome::JumpTo(exit_pc))
            } else {
                write_kv_vars(ctx.regs, base, n_vars, Value::Integer(last_k), last_v);
                Some(ExecOutcome::JumpTo(tforcall_pc))
            }
        }
        IterKind::Next => {
            let Ok(start_pos) = ctx.heap.table_next_position(iter_tbl, k0) else {
                return Some(ExecOutcome::Continue);
            };
            let (mut last_tmp, mut sum) = step_f64(sum0, kf0, vf0);
            let tbl = ctx.heap.get(iter_tbl).ok()?;
            let arr = tbl.array_view();
            let nodes = tbl.hash_nodes();

            let arr_start = start_pos.min(arr.len());
            let mut arr_idx = arr_start;
            while arr_idx < arr.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(arr, arr_start, arr_idx, nodes, 0, 0, k0, v0_raw);
                    commit(ctx.regs, sum, last_tmp);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (arr_idx + BATCH_LIMIT as usize).min(arr.len());
                while arr_idx < chunk_end {
                    let val = arr.at(arr_idx);
                    if !val.is_nil() {
                        let Some(vf) = as_f64(val) else {
                            commit(ctx.regs, sum, last_tmp);
                            write_kv_vars(
                                ctx.regs,
                                base,
                                n_vars,
                                Value::Integer(arr_idx as i64 + 1),
                                val,
                            );
                            return Some(ExecOutcome::Continue);
                        };
                        let (t, s) = step_f64(sum, (arr_idx as i64 + 1) as f64, vf);
                        last_tmp = t;
                        sum = s;
                    }
                    arr_idx += 1;
                }
            }

            let node_start = start_pos.saturating_sub(arr.len());
            let mut node_idx = node_start;
            while node_idx < nodes.len() {
                if ctx.interrupt.load(Ordering::Relaxed) {
                    let (lk, lv) = find_last_live(
                        arr,
                        arr_start,
                        arr.len(),
                        nodes,
                        node_start,
                        node_idx,
                        k0,
                        v0_raw,
                    );
                    commit(ctx.regs, sum, last_tmp);
                    write_kv_vars(ctx.regs, base, n_vars, lk, lv);
                    return Some(ExecOutcome::JumpTo(tforcall_pc));
                }
                let chunk_end = (node_idx + BATCH_LIMIT as usize).min(nodes.len());
                while node_idx < chunk_end {
                    let n = nodes[node_idx];
                    let val = n.value();
                    if !val.is_nil() {
                        let key = n.key();
                        let (Some(kf), Some(vf)) = (as_f64(key), as_f64(val)) else {
                            commit(ctx.regs, sum, last_tmp);
                            write_kv_vars(ctx.regs, base, n_vars, key, val);
                            return Some(ExecOutcome::Continue);
                        };
                        let (t, s) = step_f64(sum, kf, vf);
                        last_tmp = t;
                        sum = s;
                    }
                    node_idx += 1;
                }
            }

            commit(ctx.regs, sum, last_tmp);
            write_nil_vars(ctx.regs, base, n_vars);
            Some(ExecOutcome::JumpTo(exit_pc))
        }
    }
}

/// Branchless check returning `(v, 0)` for `Value::Integer(v)`, `(0, 0)` for
/// `Value::Nil`, and `(0, 1)` for any other value.
///
/// Uses bitwise `|` rather than a 3-way `match` so LLVM lowers the Nil-vs-Int
/// check on hash nodes to `cmov` instead of unpredictable data-dependent
/// branches.
#[inline(always)]
fn val_int_or_nil(v: Value) -> (i64, u8) {
    let ok = matches!(v, Value::Integer(_) | Value::Nil);
    let n = match v {
        Value::Integer(x) => x,
        _ => 0,
    };
    (n, u8::from(!ok))
}

/// Branchless check for `SumKey` hash scan: returns `(k, 0)` for a live
/// integer-keyed node, `(0, 0)` for a free/dead node, and `(0, 1)` for a live
/// non-integer-keyed node.
#[inline(always)]
fn node_key_int_or_nil(n: Node) -> (i64, u8) {
    let is_nil = n.value().is_nil();
    let (k, k_int) = match n.int_key() {
        Some(x) => (x, true),
        None => (0, false),
    };
    let ok = is_nil | k_int;
    let out = if is_nil { 0 } else { k };
    (out, u8::from(!ok))
}

/// 4×-unrolled leaf hash-node scan for `SumVal` (`sum +/- v`).
///
/// Kept out-of-line so LLVM has all GP registers available and emits
/// branchless `cmov` for Nil-vs-Int nodes on randomized hash tables.
#[inline(never)]
fn scan_nodes_val_sum(slice: &[Node]) -> (i64, usize) {
    let mut s0 = 0i64;
    let mut s1 = 0i64;
    let mut s2 = 0i64;
    let mut s3 = 0i64;
    let mut done = 0usize;
    for c in slice.chunks_exact(4) {
        let v0 = c[0].value();
        let v1 = c[1].value();
        let v2 = c[2].value();
        let v3 = c[3].value();
        if !(matches!(v0, Value::Integer(_) | Value::Nil)
            & matches!(v1, Value::Integer(_) | Value::Nil)
            & matches!(v2, Value::Integer(_) | Value::Nil)
            & matches!(v3, Value::Integer(_) | Value::Nil))
        {
            break;
        }
        let x0 = match v0 {
            Value::Integer(x) => x,
            _ => 0,
        };
        let x1 = match v1 {
            Value::Integer(x) => x,
            _ => 0,
        };
        let x2 = match v2 {
            Value::Integer(x) => x,
            _ => 0,
        };
        let x3 = match v3 {
            Value::Integer(x) => x,
            _ => 0,
        };
        s0 = s0.wrapping_add(x0);
        s1 = s1.wrapping_add(x1);
        s2 = s2.wrapping_add(x2);
        s3 = s3.wrapping_add(x3);
        done += 4;
    }
    (s0.wrapping_add(s1).wrapping_add(s2).wrapping_add(s3), done)
}

/// 4×-unrolled leaf hash-node scan for `SumKeyVal` (`sum +/- k +/- v`).
#[inline(never)]
fn scan_nodes_kv_sum<const SUB_K: bool, const SUB_V: bool>(slice: &[Node]) -> (i64, usize) {
    let mut s0 = 0i64;
    let mut s1 = 0i64;
    let mut s2 = 0i64;
    let mut s3 = 0i64;
    let mut done = 0usize;

    #[inline(always)]
    fn one<const SK: bool, const SV: bool>(n: Node) -> (i64, u8) {
        match n.value() {
            Value::Nil => (0, 0),
            Value::Integer(v) => match n.int_key() {
                Some(k) => {
                    let dk = if SK { k.wrapping_neg() } else { k };
                    let dv = if SV { v.wrapping_neg() } else { v };
                    (dk.wrapping_add(dv), 0)
                }
                None => (0, 1),
            },
            _ => (0, 1),
        }
    }

    for c in slice.chunks_exact(4) {
        let (d0, ok0) = one::<SUB_K, SUB_V>(c[0]);
        let (d1, ok1) = one::<SUB_K, SUB_V>(c[1]);
        let (d2, ok2) = one::<SUB_K, SUB_V>(c[2]);
        let (d3, ok3) = one::<SUB_K, SUB_V>(c[3]);
        if (ok0 | ok1 | ok2 | ok3) != 0 {
            break;
        }
        s0 = s0.wrapping_add(d0);
        s1 = s1.wrapping_add(d1);
        s2 = s2.wrapping_add(d2);
        s3 = s3.wrapping_add(d3);
        done += 4;
    }
    (s0.wrapping_add(s1).wrapping_add(s2).wrapping_add(s3), done)
}

// ---------------------------------------------------------------------------
// General `[Value; MAX_SLOTS]` IR executor

/// Executes the general register-IR body supporting all #127 and #123 opcodes,
/// with whole-iteration commit, stack-local undo-log rollback, and
/// `luaC_barrierback` write barriers.
fn exec_general(
    kernel: &GenericKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    tforcall_pc: usize,
    exit_pc: usize,
) -> ExecOutcome {
    let base = usize::from(kernel.base);
    let n_vars = usize::from(kernel.n_vars);
    let body = &kernel.general;

    // Validate iterator starting position before mutating any state.
    let mut k_cur = ctx.regs[base + 3];
    let mut v_cur = if n_vars >= 2 {
        ctx.regs[base + 4]
    } else {
        Value::Nil
    };

    let mut next_cursor: usize = match iter_kind {
        IterKind::Ipairs => {
            let Value::Integer(i0) = k_cur else {
                return ExecOutcome::Continue;
            };
            if i0 < 1 {
                return ExecOutcome::Continue;
            }
            0
        }
        IterKind::Next => {
            let Ok(pos) = ctx.heap.table_next_position(iter_tbl, k_cur) else {
                return ExecOutcome::Continue;
            };
            pos
        }
    };

    // Resolve loop-invariant upvalues.
    let mut upval_vals = [Value::Nil; MAX_UPVALS];
    for (idx, &uv) in body.upvals.iter().enumerate() {
        let Some(v) = read_invariant_upval(ctx.heap, env, uv) else {
            return ExecOutcome::Continue;
        };
        upval_vals[idx] = v;
    }

    // Resolve and metatable-guard loop-invariant tables.
    let mut inv_tbls: [Option<Gc<Table>>; MAX_INV_TABLES] = [None; MAX_INV_TABLES];
    for (idx, spec) in body.inv_tables.iter().enumerate() {
        let Some(h) = resolve_invariant_table(spec.src, ctx.regs, ctx.heap, env) else {
            return ExecOutcome::Continue;
        };
        if !guard_table_mt(ctx.heap, h, spec.uses) {
            return ExecOutcome::Continue;
        }
        inv_tbls[idx] = Some(h);
    }

    // Hoist unaliased `LEN` results once at batch entry.
    let mut cached_lens = [0i64; MAX_LENS];
    for (idx, spec) in body.lens.iter().enumerate() {
        if !spec.may_alias_write {
            let Some(h) = inv_tbls[usize::from(spec.inv_tbl)] else {
                return ExecOutcome::Continue;
            };
            let Ok(len) = ctx.heap.table_len(h) else {
                return ExecOutcome::Continue;
            };
            cached_lens[idx] = len;
        }
    }

    // Load live-in registers into compact scratch array.
    let mut slots = [Value::Nil; MAX_SLOTS];
    for &(slot, reg) in &body.live_in {
        slots[usize::from(slot) & SLOT_MASK] = ctx.regs[usize::from(reg)];
    }

    let slot_count = usize::from(body.slot_count);
    let mut snap = [Value::Nil; MAX_SLOTS];
    let mut undo: [(Option<Gc<Table>>, usize, Value); MAX_WRITES] =
        [(None, 0, Value::Nil); MAX_WRITES];

    let mut committed = 0u64;

    let write_back_outer = |regs: &mut [Value; 256], slots: &[Value; MAX_SLOTS]| {
        for &(slot, reg) in &body.write_back_outer {
            regs[usize::from(reg)] = slots[usize::from(slot) & SLOT_MASK];
        }
    };
    let write_back_vars = |regs: &mut [Value; 256], slots: &[Value; MAX_SLOTS]| {
        for &(slot, reg) in &body.write_back_vars {
            regs[usize::from(reg)] = slots[usize::from(slot) & SLOT_MASK];
        }
    };

    while committed < BATCH_LIMIT {
        // Snapshot committed slots before executing this iteration.
        snap[..slot_count].copy_from_slice(&slots[..slot_count]);
        let mut undo_len = 0usize;

        // Bind current loop variables into scratch slots.
        if let Some(ks) = body.key_slot {
            slots[usize::from(ks) & SLOT_MASK] = k_cur;
        }
        if let Some(vs) = body.val_slot {
            slots[usize::from(vs) & SLOT_MASK] = v_cur;
        }
        for &es in &body.extra_var_slots {
            slots[usize::from(es) & SLOT_MASK] = Value::Nil;
        }

        let mut ok = true;
        for &op in &body.ops {
            let step_ok = match op {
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
                IrOp::GetUpval { dst, uv_idx } => {
                    slots[usize::from(dst) & SLOT_MASK] = upval_vals[usize::from(uv_idx)];
                    true
                }
                IrOp::BinRR { op, dst, lhs, rhs } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    let b = slots[usize::from(rhs) & SLOT_MASK];
                    if let Some(res) = eval_binop(op, a, b) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::BinRI { op, dst, lhs, rhs } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    if let Some(res) = eval_binop(op, a, Value::Integer(rhs)) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::BinRF { op, dst, lhs, rhs } => {
                    let a = slots[usize::from(lhs) & SLOT_MASK];
                    if let Some(res) = eval_binop(op, a, Value::Float(rhs.get())) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
                        true
                    } else {
                        false
                    }
                }
                IrOp::ShlIR { dst, lhs, rhs } => {
                    let b = slots[usize::from(rhs) & SLOT_MASK];
                    if let Some(res) = eval_binop(BinOp::Shl, Value::Integer(lhs), b) {
                        slots[usize::from(dst) & SLOT_MASK] = res;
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
                    if let Some(n) = to_lua_int(slots[usize::from(src) & SLOT_MASK]) {
                        slots[usize::from(dst) & SLOT_MASK] = Value::Integer(!n);
                        true
                    } else {
                        false
                    }
                }
                IrOp::GetIInv {
                    dst,
                    inv_tbl,
                    key_idx,
                } => {
                    if let Some(h) = inv_tbls[usize::from(inv_tbl)] {
                        if let Ok(tbl) = ctx.heap.get(h) {
                            if let Some(v) = tbl.array_view().get(usize::from(key_idx)) {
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
                IrOp::GetIDyn {
                    dst,
                    tbl_slot,
                    key_idx,
                } => {
                    if let Value::Table(h) = slots[usize::from(tbl_slot) & SLOT_MASK] {
                        if guard_table_mt(ctx.heap, h, USE_READ) {
                            if let Ok(tbl) = ctx.heap.get(h) {
                                if let Some(v) = tbl.array_view().get(usize::from(key_idx)) {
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
                IrOp::GetTableInv {
                    dst,
                    inv_tbl,
                    key_slot,
                } => {
                    if let (Some(h), Value::Integer(k)) = (
                        inv_tbls[usize::from(inv_tbl)],
                        slots[usize::from(key_slot) & SLOT_MASK],
                    ) {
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
                }
                IrOp::GetTableDyn {
                    dst,
                    tbl_slot,
                    key_slot,
                } => {
                    if let (Value::Table(h), Value::Integer(k)) = (
                        slots[usize::from(tbl_slot) & SLOT_MASK],
                        slots[usize::from(key_slot) & SLOT_MASK],
                    ) {
                        if guard_table_mt(ctx.heap, h, USE_READ) {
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
                IrOp::SetIInv {
                    inv_tbl,
                    key_idx,
                    val,
                } => {
                    if let Some(h) = inv_tbls[usize::from(inv_tbl)] {
                        let v = resolve_slot_val(val, &slots, ctx.constants);
                        exec_array_write(
                            ctx.heap,
                            h,
                            usize::from(key_idx),
                            v,
                            iter_kind,
                            iter_tbl,
                            &mut undo,
                            &mut undo_len,
                        )
                    } else {
                        false
                    }
                }
                IrOp::SetIDyn {
                    tbl_slot,
                    key_idx,
                    val,
                } => {
                    if let Value::Table(h) = slots[usize::from(tbl_slot) & SLOT_MASK] {
                        if guard_table_mt(ctx.heap, h, USE_WRITE) {
                            let v = resolve_slot_val(val, &slots, ctx.constants);
                            exec_array_write(
                                ctx.heap,
                                h,
                                usize::from(key_idx),
                                v,
                                iter_kind,
                                iter_tbl,
                                &mut undo,
                                &mut undo_len,
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::SetTableInv {
                    inv_tbl,
                    key_slot,
                    val,
                } => {
                    if let (Some(h), Value::Integer(k)) = (
                        inv_tbls[usize::from(inv_tbl)],
                        slots[usize::from(key_slot) & SLOT_MASK],
                    ) {
                        let idx = int_key_index(k);
                        let v = resolve_slot_val(val, &slots, ctx.constants);
                        exec_array_write(
                            ctx.heap,
                            h,
                            idx,
                            v,
                            iter_kind,
                            iter_tbl,
                            &mut undo,
                            &mut undo_len,
                        )
                    } else {
                        false
                    }
                }
                IrOp::SetTableDyn {
                    tbl_slot,
                    key_slot,
                    val,
                } => {
                    if let (Value::Table(h), Value::Integer(k)) = (
                        slots[usize::from(tbl_slot) & SLOT_MASK],
                        slots[usize::from(key_slot) & SLOT_MASK],
                    ) {
                        if guard_table_mt(ctx.heap, h, USE_WRITE) {
                            let idx = int_key_index(k);
                            let v = resolve_slot_val(val, &slots, ctx.constants);
                            exec_array_write(
                                ctx.heap,
                                h,
                                idx,
                                v,
                                iter_kind,
                                iter_tbl,
                                &mut undo,
                                &mut undo_len,
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                IrOp::LenInv { dst, len_idx } => {
                    let spec = body.lens[usize::from(len_idx)];
                    if !spec.may_alias_write {
                        slots[usize::from(dst) & SLOT_MASK] =
                            Value::Integer(cached_lens[usize::from(len_idx)]);
                        true
                    } else if let Some(h) = inv_tbls[usize::from(spec.inv_tbl)] {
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
            if !step_ok {
                ok = false;
                break;
            }
        }

        if !ok {
            // Roll back table writes of the failed iteration in reverse order.
            for i in (0..undo_len).rev() {
                if let (Some(h), idx, old) = undo[i] {
                    let _ = ctx.heap.table_set_array_slot(h, idx, old);
                }
            }
            // Restore committed slots from snapshot.
            slots[..slot_count].copy_from_slice(&snap[..slot_count]);
            if committed > 0 {
                write_back_outer(ctx.regs, &slots);
                write_kv_vars(ctx.regs, base, n_vars, k_cur, v_cur);
            }
            return ExecOutcome::Continue;
        }

        // Iteration succeeded.
        committed += 1;
        let last_k = k_cur;
        let last_v = v_cur;

        // Advance iterator against live table state.
        match iter_kind {
            IterKind::Ipairs => {
                let Value::Integer(cur_i) = k_cur else {
                    unreachable!("ipairs key is always integer")
                };
                if cur_i == i64::MAX {
                    write_back_outer(ctx.regs, &slots);
                    write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                    write_back_vars(ctx.regs, &slots);
                    return ExecOutcome::JumpTo(tforcall_pc);
                }
                let next_i = cur_i + 1;
                let Ok(tbl) = ctx.heap.get(iter_tbl) else {
                    write_back_outer(ctx.regs, &slots);
                    write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                    write_back_vars(ctx.regs, &slots);
                    return ExecOutcome::JumpTo(tforcall_pc);
                };
                let arr = tbl.array_view();
                if let Ok(idx) = usize::try_from(cur_i) {
                    if let Some(val) = arr.get(idx) {
                        if val.is_nil() {
                            write_back_outer(ctx.regs, &slots);
                            write_nil_vars(ctx.regs, base, n_vars);
                            return ExecOutcome::JumpTo(exit_pc);
                        }
                        k_cur = Value::Integer(next_i);
                        v_cur = val;
                        continue;
                    }
                }
                // Past end of array part: check whether hash part continues `ipairs`.
                if tbl.hash_size() == 0 || tbl.get_int(next_i).is_nil() {
                    write_back_outer(ctx.regs, &slots);
                    write_nil_vars(ctx.regs, base, n_vars);
                    return ExecOutcome::JumpTo(exit_pc);
                }
                write_back_outer(ctx.regs, &slots);
                write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                write_back_vars(ctx.regs, &slots);
                return ExecOutcome::JumpTo(tforcall_pc);
            }
            IterKind::Next => {
                let Ok(tbl) = ctx.heap.get(iter_tbl) else {
                    write_back_outer(ctx.regs, &slots);
                    write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                    write_back_vars(ctx.regs, &slots);
                    return ExecOutcome::JumpTo(tforcall_pc);
                };
                let arr = tbl.array_view();
                let nodes = tbl.hash_nodes();

                let mut found: Option<(Value, Value)> = None;
                let mut scanned = 0usize;
                if next_cursor < arr.len() {
                    for (i, val) in arr.iter().enumerate().skip(next_cursor) {
                        if !val.is_nil() {
                            next_cursor = i + 1;
                            found = Some((Value::Integer(i as i64 + 1), val));
                            break;
                        }
                        scanned += 1;
                        if scanned >= BATCH_LIMIT as usize && ctx.interrupt.load(Ordering::Relaxed)
                        {
                            write_back_outer(ctx.regs, &slots);
                            write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                            write_back_vars(ctx.regs, &slots);
                            return ExecOutcome::JumpTo(tforcall_pc);
                        }
                    }
                    if found.is_none() {
                        next_cursor = arr.len();
                    }
                }
                if found.is_none() {
                    let node_start = next_cursor.saturating_sub(arr.len());
                    for (ni, n) in nodes.iter().enumerate().skip(node_start) {
                        let val = n.value();
                        if !val.is_nil() {
                            next_cursor = arr.len() + ni + 1;
                            found = Some((n.key(), val));
                            break;
                        }
                        scanned += 1;
                        if scanned >= BATCH_LIMIT as usize {
                            scanned = 0;
                            if ctx.interrupt.load(Ordering::Relaxed) {
                                write_back_outer(ctx.regs, &slots);
                                write_kv_vars(ctx.regs, base, n_vars, last_k, last_v);
                                write_back_vars(ctx.regs, &slots);
                                return ExecOutcome::JumpTo(tforcall_pc);
                            }
                        }
                    }
                }

                match found {
                    Some((nk, nv)) => {
                        k_cur = nk;
                        v_cur = nv;
                    }
                    None => {
                        write_back_outer(ctx.regs, &slots);
                        write_nil_vars(ctx.regs, base, n_vars);
                        return ExecOutcome::JumpTo(exit_pc);
                    }
                }
            }
        }
    }

    // Batch limit reached: commit and resume at `loop_start` with the next `(k_cur, v_cur)`.
    write_back_outer(ctx.regs, &slots);
    write_kv_vars(ctx.regs, base, n_vars, k_cur, v_cur);
    ExecOutcome::Continue
}

#[inline(always)]
fn resolve_slot_val(src: SlotValSrc, slots: &[Value; MAX_SLOTS], constants: &[Value]) -> Value {
    match src {
        SlotValSrc::Slot(s) => slots[usize::from(s) & SLOT_MASK],
        SlotValSrc::Const(c) => constants.get(usize::from(c)).copied().unwrap_or(Value::Nil),
    }
}

/// Performs a guarded in-bounds array write with undo logging and
/// `luaC_barrierback`.
///
/// Rejects `nil` writes, out-of-bounds indices, and (when modifying the table
/// currently being traversed by `pairs`/`next`) writes into absent (`nil`)
/// array slots so traversal structure is never altered without side-exiting.
#[allow(clippy::too_many_arguments)]
#[inline]
fn exec_array_write(
    heap: &mut Heap,
    target: Gc<Table>,
    idx: usize,
    val: Value,
    iter_kind: IterKind,
    iter_tbl: Gc<Table>,
    undo: &mut [(Option<Gc<Table>>, usize, Value); MAX_WRITES],
    undo_len: &mut usize,
) -> bool {
    if val.is_nil() || *undo_len >= MAX_WRITES {
        return false;
    }
    if iter_kind == IterKind::Next && target == iter_tbl {
        let Ok(tbl) = heap.get(target) else {
            return false;
        };
        let Some(cur) = tbl.array_view().get(idx) else {
            return false;
        };
        if cur.is_nil() {
            return false;
        }
    }
    match heap.table_set_array_slot(target, idx, val) {
        Ok(Some(old)) => {
            undo[*undo_len] = (Some(target), idx, old);
            *undo_len += 1;
            true
        }
        _ => false,
    }
}

/// Exact Lua 5.5 float-to-integer conversion for bitwise/shift operands (`F2I::Exact`).
#[inline(always)]
fn to_lua_int(v: Value) -> Option<i64> {
    match v {
        Value::Integer(n) => Some(n),
        Value::Float(f) => float_to_int(f, F2I::Exact),
        _ => None,
    }
}

/// Evaluates a binary arithmetic/bitwise op with exact Lua 5.5 semantics
/// (`luaO_rawarith`), returning `None` on non-number operands, integer `//0` or
/// `%0`, or failed float-to-integer conversions.
#[inline]
fn eval_binop(op: BinOp, a: Value, b: Value) -> Option<Value> {
    match op {
        BinOp::Add => match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => Some(Value::Integer(x.wrapping_add(y))),
            _ => Some(Value::Float(as_f64(a)? + as_f64(b)?)),
        },
        BinOp::Sub => match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => Some(Value::Integer(x.wrapping_sub(y))),
            _ => Some(Value::Float(as_f64(a)? - as_f64(b)?)),
        },
        BinOp::Mul => match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => Some(Value::Integer(x.wrapping_mul(y))),
            _ => Some(Value::Float(as_f64(a)? * as_f64(b)?)),
        },
        BinOp::Div => Some(Value::Float(as_f64(a)? / as_f64(b)?)),
        BinOp::Pow => Some(Value::Float(pow(as_f64(a)?, as_f64(b)?))),
        BinOp::IDiv => match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => Some(Value::Integer(idiv(x, y)?)),
            _ => Some(Value::Float(floor(as_f64(a)? / as_f64(b)?))),
        },
        BinOp::Mod => match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => Some(Value::Integer(imod(x, y)?)),
            _ => Some(Value::Float(fmod(as_f64(a)?, as_f64(b)?))),
        },
        BinOp::BAnd => Some(Value::Integer(to_lua_int(a)? & to_lua_int(b)?)),
        BinOp::BOr => Some(Value::Integer(to_lua_int(a)? | to_lua_int(b)?)),
        BinOp::BXor => Some(Value::Integer(to_lua_int(a)? ^ to_lua_int(b)?)),
        BinOp::Shl => Some(Value::Integer(shiftl(to_lua_int(a)?, to_lua_int(b)?))),
        BinOp::Shr => Some(Value::Integer(shiftr(to_lua_int(a)?, to_lua_int(b)?))),
    }
}

// ---------------------------------------------------------------------------
// Unit tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomics::AtomicBool;
    use crate::compile::opcodes::{create_abck, create_abx};
    use crate::value::RustFunction;

    fn make_tfor_ctx<'a>(
        code: &'a [u32],
        constants: &'a [Value],
        loop_start: usize,
    ) -> RecognizeCtx<'a> {
        let backedge_pc = code.len();
        RecognizeCtx {
            kind: BackedgeKind::TFor,
            code,
            constants,
            backedge_pc,
            loop_start,
            instr: code[backedge_pc - 1],
        }
    }

    #[test]
    fn recognizes_fast_plans_and_rejects_malformed_loops() {
        // `for _, v in pairs(t) do sum = sum + v end` (base = 6, n_vars = 2, acc = 2)
        let code_val = alloc::vec![
            create_abck(OpCode::Add, 2, 2, 10, 0),
            create_abck(OpCode::MmBin, 2, 10, TagMethod::Add as u32, 0),
            create_abck(OpCode::TForCall, 6, 0, 2, 0),
            create_abx(OpCode::TForLoop, 6, 4),
        ];
        let Some(LoopKernel::Generic(k)) = recognize(&make_tfor_ctx(&code_val, &[], 0)) else {
            panic!("expected GenericKernel");
        };
        assert_eq!(
            k.fast,
            FastPlan::SumVal {
                acc: 2,
                is_sub: false
            }
        );

        // `for i, v in ipairs(a) do sum = sum + i + v end`
        let code_kv = alloc::vec![
            create_abck(OpCode::Add, 11, 2, 9, 0),
            create_abck(OpCode::MmBin, 2, 9, TagMethod::Add as u32, 0),
            create_abck(OpCode::Add, 2, 11, 10, 0),
            create_abck(OpCode::MmBin, 11, 10, TagMethod::Add as u32, 0),
            create_abck(OpCode::TForCall, 6, 0, 2, 0),
            create_abx(OpCode::TForLoop, 6, 6),
        ];
        let Some(LoopKernel::Generic(k)) = recognize(&make_tfor_ctx(&code_kv, &[], 0)) else {
            panic!("expected GenericKernel");
        };
        assert_eq!(
            k.fast,
            FastPlan::SumKeyVal {
                acc: 2,
                tmp: Some(11),
                k_first: true,
                sub_k: false,
                sub_v: false,
            }
        );

        // Reject missing TForCall before TForLoop.
        let bad_missing_call = alloc::vec![
            create_abck(OpCode::Move, 0, 4, 0, 0),
            create_abx(OpCode::TForLoop, 1, 2),
        ];
        assert!(recognize(&make_tfor_ctx(&bad_missing_call, &[], 0)).is_none());

        // Reject write to hidden control slot or const key slot (`base..=base + 3`).
        for bad_dst in 6..=9 {
            let bad_write = alloc::vec![
                create_abck(OpCode::Move, bad_dst, 10, 0, 0),
                create_abck(OpCode::TForCall, 6, 0, 2, 0),
                create_abx(OpCode::TForLoop, 6, 3),
            ];
            assert!(recognize(&make_tfor_ctx(&bad_write, &[], 0)).is_none());
        }

        // Reject read of hidden control slots (`base..=base + 2`).
        for bad_src in 6..=8 {
            let bad_read = alloc::vec![
                create_abck(OpCode::Move, 2, bad_src, 0, 0),
                create_abck(OpCode::TForCall, 6, 0, 2, 0),
                create_abx(OpCode::TForLoop, 6, 3),
            ];
            assert!(recognize(&make_tfor_ctx(&bad_read, &[], 0)).is_none());
        }
    }

    #[test]
    fn non_builtin_iterator_side_exits_without_mutation() {
        let code = alloc::vec![
            create_abck(OpCode::Add, 2, 2, 10, 0),
            create_abck(OpCode::MmBin, 2, 10, TagMethod::Add as u32, 0),
            create_abck(OpCode::TForCall, 6, 0, 2, 0),
            create_abx(OpCode::TForLoop, 6, 4),
        ];
        let Some(LoopKernel::Generic(kernel)) = recognize(&make_tfor_ctx(&code, &[], 0)) else {
            panic!("expected GenericKernel");
        };

        let mut heap = Heap::default();
        let next_h = heap.alloc(RustFunction::default());
        let aux_h = heap.alloc(RustFunction::default());
        let custom_h = heap.alloc(RustFunction::default());
        heap.set_base_iterators(Some(next_h), Some(aux_h));

        let tbl = heap.alloc(Table::with_capacity(4, 0));
        for i in 1..=4i64 {
            let _ = heap.table_set_int(tbl, i, Value::Integer(i * 10));
        }

        let interrupt = AtomicBool::new(false);
        let mut regs = [Value::Nil; 256];
        regs[2] = Value::Integer(0);
        regs[6] = Value::RustFunction(custom_h); // NOT next or ipairs_aux
        regs[7] = Value::Table(tbl);
        regs[9] = Value::Integer(1);
        regs[10] = Value::Integer(10);

        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        let out = execute(&kernel, &mut ctx, None);
        assert_eq!(out, ExecOutcome::Reject);
        assert!(matches!(regs[2], Value::Integer(0)));
        assert!(matches!(regs[9], Value::Integer(1)));
        assert!(matches!(regs[10], Value::Integer(10)));
    }

    #[test]
    fn ipairs_and_next_sum_key_val_match_exact_register_state() {
        let code = alloc::vec![
            create_abck(OpCode::Add, 11, 2, 9, 0),
            create_abck(OpCode::MmBin, 2, 9, TagMethod::Add as u32, 0),
            create_abck(OpCode::Add, 2, 11, 10, 0),
            create_abck(OpCode::MmBin, 11, 10, TagMethod::Add as u32, 0),
            create_abck(OpCode::TForCall, 6, 0, 2, 0),
            create_abx(OpCode::TForLoop, 6, 6),
        ];
        let Some(LoopKernel::Generic(kernel)) = recognize(&make_tfor_ctx(&code, &[], 0)) else {
            panic!("expected GenericKernel");
        };

        let mut heap = Heap::default();
        let next_h = heap.alloc(RustFunction::default());
        let aux_h = heap.alloc(RustFunction::default());
        heap.set_base_iterators(Some(next_h), Some(aux_h));

        // Table with array 1..=10, hole at 11, extra key 12 (only visible to `next`).
        let tbl = heap.alloc(Table::with_capacity(16, 0));
        for i in 1..=10i64 {
            let _ = heap.table_set_int(tbl, i, Value::Integer(i * 3));
        }
        let _ = heap.table_set_int(tbl, 12, Value::Integer(100));

        let interrupt = AtomicBool::new(false);

        // 1) ipairs stops at hole 11: sum = sum_{i=1..10} (i + 3*i) = 4 * 55 = 220.
        // Last iteration i=10, v=30 => tmp = 220 - 30 = 190.
        let mut regs = [Value::Nil; 256];
        regs[2] = Value::Integer(0);
        regs[6] = Value::RustFunction(aux_h);
        regs[7] = Value::Table(tbl);
        regs[9] = Value::Integer(1);
        regs[10] = Value::Integer(3);
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute(&kernel, &mut ctx, None), ExecOutcome::JumpTo(6));
        assert!(matches!(regs[2], Value::Integer(220)));
        assert!(matches!(regs[11], Value::Integer(190)));
        assert!(regs[9].is_nil() && regs[10].is_nil());

        // 2) next skips hole 11 and visits 12: sum = 220 + 12 + 100 = 332.
        // Last iteration k=12, v=100 => tmp = 332 - 100 = 232.
        let mut regs = [Value::Nil; 256];
        regs[2] = Value::Integer(0);
        regs[6] = Value::RustFunction(next_h);
        regs[7] = Value::Table(tbl);
        regs[9] = Value::Integer(1);
        regs[10] = Value::Integer(3);
        let mut ctx = ExecCtx {
            regs: &mut regs,
            constants: &[],
            heap: &mut heap,
            interrupt: &interrupt,
        };
        assert_eq!(execute(&kernel, &mut ctx, None), ExecOutcome::JumpTo(6));
        assert!(matches!(regs[2], Value::Integer(332)));
        assert!(matches!(regs[11], Value::Integer(232)));
        assert!(regs[9].is_nil() && regs[10].is_nil());
    }
}
