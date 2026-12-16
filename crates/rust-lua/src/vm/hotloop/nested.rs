//! Folding of nested numeric `for` loops over table array parts (#139).
//!
//! Recognizes an integer numeric `for` loop (the *outer* loop) whose body is
//! the setup of one inner integer numeric `for` loop followed by that inner
//! loop, where the inner body is one of #123's contiguous array plans
//! (`FastPlan` in [`array`](super::array)). At the outer loop's first backedge,
//! the end of its first iteration, the remaining `P` outer iterations run at
//! once in closed form:
//!
//! - **Overwrite** (`ConstFill`, `AffineFill`): every pass stores
//!   `t[i] = v(i, r)` over the same range and nothing in the loop reads `t`, so
//!   only the last pass is executed.
//! - **Affine read-modify-write** (`AffineRmw`, integers only): pass `k` maps
//!   each element `x -> m * x + c_k`. The `P` maps compose to one map
//!   `x -> A * x + B` in `Z / 2^64 Z`, a ring, so the composition is exact.
//! - **Read sum** (`ReadSum`, integers only): every pass adds the same sum `S`,
//!   so the accumulator becomes `acc +/- P * S`, exact in `Z / 2^64 Z`.
//!
//! Lua 5.5.1 has no equivalent. The result is the state `luaV_execute`
//! (`lvm.c`) reaches after the outer loop's last `OP_FORLOOP`: the control
//! registers that `forprep` and `OP_FORLOOP` leave, the setup registers, and
//! the temporaries of the last inner iteration.
//!
//! # Shapes
//!
//! The outer body must be exactly:
//!
//! 1. setup: `LOADI`, integer `LOADK`, or `MOVE` from a register the outer loop
//!    never writes. It loads the inner loop's initial value, limit and step,
//!    and possibly other registers, so every pass covers the same range;
//! 2. the inner `OP_FORPREP`, the inner body, and the inner `OP_FORLOOP`,
//!    directly followed by the outer `OP_FORLOOP`.
//!
//! The inner body may read the outer control variable as the value or the
//! offset of a fill, or as the addend of a read-modify-write, but not as a
//! multiplier or as the table. Floats in multipliers and addends are not
//! folded (float arithmetic is not associative).
//!
//! # Side exits and interrupts
//!
//! Every guard runs before the first table write. A failed guard returns
//! [`ExecOutcome::Reject`] with registers and tables untouched, and the
//! interpreter runs the next pass as before. The validation reads, the read
//! sum and the composition of the read-modify-write maps check `interrupt`
//! every [`BATCH_LIMIT`] steps and give up without changes when it is set.
//!
//! The commit pass is not interruptible: halfway through it, the table matches
//! no interpreter state. Folding is therefore limited to inner ranges of at
//! most [`FOLD_MAX_ELEMS`] elements, so an interrupt waits at most one such
//! pass (owner decision on #139, 2026-12-08). Larger loops run pass by pass.
//!
//! # Hotness
//!
//! An outer loop is recognized at its first backedge rather than after
//! [`HOT_THRESHOLD`](super::HOT_THRESHOLD) backedges (`on_backedge_with_env`),
//! because each of its iterations already ran a whole inner loop.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::Ordering;

use crate::atomics::AtomicBool;
use crate::compile::opcodes::{OpCode, arg_a, arg_b, arg_bx, arg_sbx, get_opcode};
use crate::heap::{Gc, Heap};
use crate::table::{ArrayView, ArrayViewMut, Table};
use crate::value::Value;

use super::array::{self, FastPlan, FillValSrc, InvariantSrc, ScalarSrc, USE_READ, USE_WRITE};
use super::{
    BATCH_LIMIT, BackedgeEnv, BackedgeKind, ExecCtx, ExecOutcome, LoopKernel, RecognizeCtx,
};

/// Largest inner range, in elements, that is folded. The commit pass over it
/// runs without interrupt checks (about 1 ms for 2^20 elements).
pub(super) const FOLD_MAX_ELEMS: u64 = 1 << 20;

/// Most setup instructions before the inner `OP_FORPREP`.
const MAX_SETUP: usize = 8;

/// One setup instruction of the outer body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupOp {
    /// `LOADI` or `LOADK` of an integer constant.
    LoadInt { dst: u8, val: i64 },
    /// `MOVE` from a register the outer loop never writes.
    Move { dst: u8, src: u8 },
}

impl SetupOp {
    fn dst(self) -> u8 {
        match self {
            Self::LoadInt { dst, .. } | Self::Move { dst, .. } => dst,
        }
    }
}

/// Cached kernel for a nested numeric `for` loop over a table array part.
///
/// Contains no GC handles or [`Value`]s, so prototype tracing needs no changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NestedKernel {
    /// `OP_FORLOOP` control block of the outer loop.
    outer_base: u8,
    /// `OP_FORLOOP` control block of the inner loop.
    inner_base: u8,
    /// The instruction after the outer `OP_FORLOOP`.
    exit_pc: u32,
    /// Setup of the outer body, in order (distinct destinations).
    setup: Box<[SetupOp]>,
    /// The inner body's plan: `ConstFill`, `AffineFill`, `AffineRmw` or
    /// `ReadSum`.
    plan: FastPlan,
}

impl NestedKernel {
    /// Bytes owned on the Rust heap outside `NestedKernel` itself.
    pub(super) fn heap_bytes(&self) -> usize {
        self.setup.len() * size_of::<SetupOp>()
    }
}

// ---------------------------------------------------------------------------
// Recognition

/// Recognizes a nested numeric `for` loop at the outer loop's integer
/// `OP_FORLOOP` backedge.
pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel> {
    if ctx.kind != BackedgeKind::ForInt {
        return None;
    }
    let code = ctx.code;
    let exit_pc = ctx.backedge_pc;
    if exit_pc < 2 || exit_pc > code.len() || ctx.loop_start >= exit_pc - 1 {
        return None;
    }
    // The inner `OP_FORLOOP` directly precedes the outer one.
    let inner_loop_pc = exit_pc - 2;
    let inner_loop = code[inner_loop_pc];
    if get_opcode(inner_loop) != OpCode::ForLoop {
        return None;
    }
    let outer_base = arg_a(ctx.instr) as u8;
    let inner_base = arg_a(inner_loop) as u8;
    if outer_base > 253 || inner_base > 253 {
        return None;
    }
    // `OP_FORLOOP` jumps back to `pc + 1 - Bx`; `OP_FORPREP` precedes that
    // target and skips to the instruction after the inner `OP_FORLOOP`.
    let inner_start = (inner_loop_pc + 1).checked_sub(arg_bx(inner_loop) as usize)?;
    if inner_start <= ctx.loop_start || inner_start >= inner_loop_pc {
        return None;
    }
    let prep_pc = inner_start - 1;
    let prep = code[prep_pc];
    if get_opcode(prep) != OpCode::ForPrep
        || arg_a(prep) as u8 != inner_base
        || prep_pc + 2 + arg_bx(prep) as usize != inner_loop_pc + 1
    {
        return None;
    }

    let outer_ctrl = |r: u8| r >= outer_base && r <= outer_base + 2;
    let inner_ctrl = |r: u8| r >= inner_base && r <= inner_base + 2;
    if (inner_base..=inner_base + 2).any(outer_ctrl) {
        return None;
    }

    let inner = array::recognize_kernel(&RecognizeCtx {
        kind: BackedgeKind::ForInt,
        code,
        constants: ctx.constants,
        backedge_pc: inner_loop_pc + 1,
        loop_start: inner_start,
        instr: inner_loop,
    })?;
    if (outer_base..=outer_base + 2).any(|r| inner.writes_reg(r)) {
        return None;
    }
    // An inner loop with only the general IR runs slower than the
    // interpreter (#157), folded or not.
    if inner.fast_plan() == FastPlan::GeneralOnly {
        return None;
    }

    // Setup: constants, and registers the outer loop never writes.
    let setup_code = &code[ctx.loop_start..prep_pc];
    if setup_code.len() > MAX_SETUP {
        return None;
    }
    let mut setup: Vec<SetupOp> = Vec::with_capacity(setup_code.len());
    for &ins in setup_code {
        let a = arg_a(ins) as u8;
        let op = match get_opcode(ins) {
            OpCode::LoadI => SetupOp::LoadInt {
                dst: a,
                val: i64::from(arg_sbx(ins)),
            },
            OpCode::LoadK => match ctx.constants.get(arg_bx(ins) as usize)? {
                Value::Integer(n) => SetupOp::LoadInt { dst: a, val: *n },
                _ => return None,
            },
            OpCode::Move => SetupOp::Move {
                dst: a,
                src: arg_b(ins) as u8,
            },
            _ => return None,
        };
        // A register the inner body writes would not be pass-invariant (a
        // reset accumulator, for example).
        if outer_ctrl(a) || inner.writes_reg(a) || setup.iter().any(|s| s.dst() == a) {
            return None;
        }
        setup.push(op);
    }
    if !(inner_base..=inner_base + 2).all(|r| setup.iter().any(|s| s.dst() == r)) {
        return None;
    }
    for s in &setup {
        if let SetupOp::Move { src, .. } = *s {
            if outer_ctrl(src)
                || inner_ctrl(src)
                || inner.writes_reg(src)
                || setup.iter().any(|t| t.dst() == src)
            {
                return None;
            }
        }
    }

    // The inner plan may read the outer control variable only where a fold
    // stays exact; the hidden count and step registers never.
    let outer_idx = outer_base + 2;
    let hidden = |r: u8| r == outer_base || r == outer_base + 1;
    let tbl_ok = |t: InvariantSrc| match t {
        InvariantSrc::Reg(r) => !outer_ctrl(r),
        InvariantSrc::Upval(_) => true,
    };
    let scalar_ok = |s: ScalarSrc, outer_idx_ok: bool| match s {
        ScalarSrc::Int(_) | ScalarSrc::Upval(_) => true,
        ScalarSrc::Float(_) => false,
        ScalarSrc::Reg(r) => !hidden(r) && (outer_idx_ok || r != outer_idx),
    };
    let plan = inner.fast_plan();
    let foldable = match plan {
        FastPlan::ConstFill { tbl, val, .. } => {
            tbl_ok(tbl) && !matches!(val, FillValSrc::Reg(r) if hidden(r))
        }
        FastPlan::AffineFill { tbl, c_i, c_0, .. } => {
            tbl_ok(tbl) && scalar_ok(c_i, true) && scalar_ok(c_0, true)
        }
        FastPlan::AffineRmw { tbl, mul, add, .. } => {
            tbl_ok(tbl)
                && mul.is_none_or(|m| scalar_ok(m, false))
                && add.is_none_or(|(c, _)| scalar_ok(c, true))
        }
        FastPlan::ReadSum { tbl, acc_reg, .. } => tbl_ok(tbl) && !outer_ctrl(acc_reg),
        FastPlan::GeneralOnly => false,
    };
    if !foldable {
        return None;
    }

    Some(LoopKernel::Nested(Box::new(NestedKernel {
        outer_base,
        inner_base,
        exit_pc: u32::try_from(exit_pc).ok()?,
        setup: setup.into_boxed_slice(),
        plan,
    })))
}

// ---------------------------------------------------------------------------
// Execution

/// Why a fold did not commit.
enum Abort {
    /// A guard failed: run the next pass in the interpreter.
    Reject,
    /// `interrupt` is set: give up without changes so the backedge traps.
    Interrupted,
}

/// The passes and ranges of one fold, read from the registers at the outer
/// backedge.
struct Fold {
    /// Outer passes still to run, including the one about to start (`>= 2`).
    passes: u64,
    /// The outer control variable of the first remaining pass.
    first_r: i64,
    /// The outer step.
    outer_step: i64,
    /// The outer control variable of the last pass.
    last_r: i64,
    /// The last inner control value (the last element in iteration order).
    last_i: i64,
    /// 0-based array slice `start..end` that every pass covers.
    start: usize,
    end: usize,
    /// Offset of `last_i`'s element in that slice.
    last_off: usize,
}

impl Fold {
    /// The value of a scalar operand during the pass whose outer control
    /// variable is `r`; `None` unless it is an integer.
    fn int_scalar(
        src: ScalarSrc,
        outer_idx: u8,
        r: i64,
        regs: &[Value; 256],
        heap: &Heap,
        env: Option<&BackedgeEnv<'_>>,
    ) -> Option<i64> {
        if src == ScalarSrc::Reg(outer_idx) {
            return Some(r);
        }
        match array::resolve_scalar(src, regs, heap, env)? {
            Value::Integer(n) => Some(n),
            _ => None,
        }
    }
}

#[inline]
fn interrupted(interrupt: &AtomicBool) -> bool {
    interrupt.load(Ordering::Relaxed)
}

/// Executes a cached [`NestedKernel`] at the outer loop's backedge: commits
/// every remaining outer pass and resumes after the outer `OP_FORLOOP`, or
/// changes nothing.
pub(super) fn execute(
    kernel: &NestedKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
) -> ExecOutcome {
    let ob = usize::from(kernel.outer_base);
    let ib = usize::from(kernel.inner_base);
    let (Value::Integer(count), Value::Integer(outer_step), Value::Integer(first_r)) =
        (ctx.regs[ob], ctx.regs[ob + 1], ctx.regs[ob + 2])
    else {
        return ExecOutcome::Reject;
    };
    // `OP_FORLOOP` already counted this backedge and advanced the control
    // variable: `count` more backedges follow the pass that starts now.
    let Some(passes) = (count as u64).checked_add(1) else {
        return ExecOutcome::Reject;
    };
    if passes < 2 {
        return ExecOutcome::Continue;
    }
    let last_r = first_r.wrapping_add(outer_step.wrapping_mul((passes - 1) as i64));

    // The setup's values are the same in every pass.
    let mut setup_vals = [Value::Nil; MAX_SETUP];
    for (slot, op) in setup_vals.iter_mut().zip(kernel.setup.iter()) {
        *slot = match *op {
            SetupOp::LoadInt { val, .. } => Value::Integer(val),
            SetupOp::Move { src, .. } => ctx.regs[usize::from(src)],
        };
    }
    let setup_val = |r: u8| {
        kernel
            .setup
            .iter()
            .position(|s| s.dst() == r)
            .map(|i| setup_vals[i])
    };
    let inner_base = kernel.inner_base;
    let (Some(Value::Integer(init)), Some(Value::Integer(limit)), Some(Value::Integer(inner_step))) = (
        setup_val(inner_base),
        setup_val(inner_base + 1),
        setup_val(inner_base + 2),
    ) else {
        return ExecOutcome::Reject;
    };
    // `forprep` with integer operands; the contiguous plans need step +/- 1.
    let span = match inner_step {
        1 if init <= limit => limit.wrapping_sub(init) as u64,
        -1 if init >= limit => init.wrapping_sub(limit) as u64,
        _ => return ExecOutcome::Reject,
    };
    if span >= FOLD_MAX_ELEMS {
        return ExecOutcome::Reject;
    }
    let last_i = init.wrapping_add(inner_step.wrapping_mul(span as i64));
    let (lo, hi) = if inner_step == 1 {
        (init, last_i)
    } else {
        (last_i, init)
    };

    let (tbl, uses) = match kernel.plan {
        FastPlan::ConstFill { tbl, .. } | FastPlan::AffineFill { tbl, .. } => (tbl, USE_WRITE),
        FastPlan::AffineRmw { tbl, .. } => (tbl, USE_READ | USE_WRITE),
        FastPlan::ReadSum { tbl, .. } => (tbl, USE_READ),
        FastPlan::GeneralOnly => return ExecOutcome::Reject,
    };
    let Some(h) = array::resolve_invariant_table(tbl, ctx.regs, ctx.heap, env) else {
        return ExecOutcome::Reject;
    };
    if !array::guard_table_mt(ctx.heap, h, uses, env) {
        return ExecOutcome::Reject;
    }
    let Ok(array_len) = ctx.heap.get(h).map(Table::array_size) else {
        return ExecOutcome::Reject;
    };
    // Every key must be in the array part: `1 <= lo <= hi <= array_len`.
    if lo < 1 || hi as u64 > array_len as u64 {
        return ExecOutcome::Reject;
    }
    let fold = Fold {
        passes,
        first_r,
        outer_step,
        last_r,
        last_i,
        start: (lo - 1) as usize,
        end: hi as usize,
        last_off: (last_i - lo) as usize,
    };

    let outcome = match kernel.plan {
        FastPlan::ConstFill {
            val,
            val_reg,
            extra_tbl_reg,
            ..
        } => fold_const_fill(kernel, ctx, env, &fold, h, val, val_reg, extra_tbl_reg),
        FastPlan::AffineFill {
            c_i,
            c_0,
            c_0_neg,
            val_reg,
            extra_tbl_reg,
            mul_reg,
            ..
        } => fold_affine_fill(
            kernel,
            ctx,
            env,
            &fold,
            h,
            (c_i, c_0, c_0_neg),
            val_reg,
            mul_reg,
            extra_tbl_reg,
        ),
        FastPlan::AffineRmw {
            mul,
            add,
            read_reg,
            mul_reg,
            write_reg,
            extra_tbl_reg,
            ..
        } => fold_affine_rmw(
            kernel,
            ctx,
            env,
            &fold,
            h,
            (mul, add),
            (read_reg, mul_reg, write_reg),
            extra_tbl_reg,
        ),
        FastPlan::ReadSum {
            acc_reg,
            tmp_reg,
            extra_tbl_reg,
            is_sub,
            ..
        } => fold_read_sum(ctx, &fold, h, acc_reg, tmp_reg, extra_tbl_reg, is_sub),
        FastPlan::GeneralOnly => Err(Abort::Reject),
    };
    match outcome {
        Ok(()) => {}
        Err(Abort::Reject) => return ExecOutcome::Reject,
        Err(Abort::Interrupted) => return ExecOutcome::Continue,
    }

    // Registers as the interpreter leaves them after the outer loop: the
    // setup, the inner loop's exhausted control block (`forprep` stores
    // count, step and control variable), and the outer one.
    for (op, &v) in kernel.setup.iter().zip(setup_vals.iter()) {
        ctx.regs[usize::from(op.dst())] = v;
    }
    ctx.regs[ib] = Value::Integer(0);
    ctx.regs[ib + 1] = Value::Integer(inner_step);
    ctx.regs[ib + 2] = Value::Integer(fold.last_i);
    ctx.regs[ob] = Value::Integer(0);
    ctx.regs[ob + 2] = Value::Integer(fold.last_r);
    ExecOutcome::JumpTo(kernel.exit_pc as usize)
}

/// Overwrite with a constant or loop-invariant value: executes the last pass.
#[allow(clippy::too_many_arguments)]
fn fold_const_fill(
    kernel: &NestedKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    fold: &Fold,
    h: Gc<Table>,
    val: FillValSrc,
    val_reg: Option<u8>,
    extra_tbl_reg: Option<u8>,
) -> Result<(), Abort> {
    let outer_idx = kernel.outer_base + 2;
    let val = match val {
        FillValSrc::Int(n) => Value::Integer(n),
        FillValSrc::Float(f) => Value::Float(f.get()),
        FillValSrc::Bool(b) => Value::Boolean(b),
        FillValSrc::Const(k) => *ctx.constants.get(usize::from(k)).ok_or(Abort::Reject)?,
        FillValSrc::Reg(r) if r == outer_idx => Value::Integer(fold.last_r),
        FillValSrc::Reg(r) => ctx.regs[usize::from(r)],
        FillValSrc::Upval(uv) => {
            array::read_invariant_upval(ctx.heap, env, uv).ok_or(Abort::Reject)?
        }
    };
    if val.is_nil() {
        return Err(Abort::Reject);
    }
    let is_coll = val.gc_ref().is_some();
    ctx.heap
        .table_array_batch_mut(h, fold.start, fold.end, is_coll, |mut slice| {
            slice.fill(val);
        })
        .map_err(|_| Abort::Reject)?;
    if let Some(r) = val_reg {
        ctx.regs[usize::from(r)] = val;
    }
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Ok(())
}

/// Overwrite with `c_i * i + c_0`, where `c_i` and `c_0` may be the outer
/// control variable: executes the last pass.
#[allow(clippy::too_many_arguments)]
fn fold_affine_fill(
    kernel: &NestedKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    fold: &Fold,
    h: Gc<Table>,
    (c_i, c_0, c_0_neg): (ScalarSrc, ScalarSrc, bool),
    val_reg: Option<u8>,
    mul_reg: Option<u8>,
    extra_tbl_reg: Option<u8>,
) -> Result<(), Abort> {
    let outer_idx = kernel.outer_base + 2;
    let scalar = |s| Fold::int_scalar(s, outer_idx, fold.last_r, ctx.regs, ctx.heap, env);
    let c_i = scalar(c_i).ok_or(Abort::Reject)?;
    let c_0 = scalar(c_0).ok_or(Abort::Reject)?;
    let c_0 = if c_0_neg { c_0.wrapping_neg() } else { c_0 };
    // The element at 0-based index `start` has key `start + 1`.
    let first_key = fold.start as i64 + 1;
    let first = c_i.wrapping_mul(first_key).wrapping_add(c_0);
    ctx.heap
        .table_array_batch_mut(h, fold.start, fold.end, false, |mut slice| {
            slice.set_int_sequence(first, c_i);
        })
        .map_err(|_| Abort::Reject)?;
    let product = c_i.wrapping_mul(fold.last_i);
    if let Some(r) = mul_reg {
        ctx.regs[usize::from(r)] = Value::Integer(product);
    }
    if let Some(r) = val_reg {
        ctx.regs[usize::from(r)] = Value::Integer(product.wrapping_add(c_0));
    }
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Ok(())
}

/// Checks that every element of `slice` is an integer, checking `interrupt`
/// every [`BATCH_LIMIT`] elements. Reads only the tag bytes.
fn validate_integers(interrupt: &AtomicBool, slice: ArrayView<'_>) -> Result<(), Abort> {
    for chunk in slice.chunks(BATCH_LIMIT as usize) {
        if interrupted(interrupt) {
            return Err(Abort::Interrupted);
        }
        if chunk.int_prefix().len() != chunk.len() {
            return Err(Abort::Reject);
        }
    }
    Ok(())
}

/// Integer `t[i] = t[i] * m + c_r`: composes the remaining passes into one
/// affine map per element.
#[allow(clippy::too_many_arguments)]
fn fold_affine_rmw(
    kernel: &NestedKernel,
    ctx: &mut ExecCtx<'_>,
    env: Option<&BackedgeEnv<'_>>,
    fold: &Fold,
    h: Gc<Table>,
    (mul, add): (Option<ScalarSrc>, Option<(ScalarSrc, bool)>),
    (read_reg, mul_reg, write_reg): (u8, Option<u8>, u8),
    extra_tbl_reg: Option<u8>,
) -> Result<(), Abort> {
    let outer_idx = kernel.outer_base + 2;
    let scalar = |s| Fold::int_scalar(s, outer_idx, fold.first_r, ctx.regs, ctx.heap, env);
    let m = match mul {
        Some(s) => scalar(s).ok_or(Abort::Reject)?,
        None => 1,
    };
    // The addend of each pass: a constant, or +/- the outer control variable.
    let (add_const, add_outer, add_neg) = match add {
        None => (0, false, false),
        Some((ScalarSrc::Reg(r), neg)) if r == outer_idx => (0, true, neg),
        Some((s, neg)) => {
            let c = scalar(s).ok_or(Abort::Reject)?;
            (if neg { c.wrapping_neg() } else { c }, false, false)
        }
    };

    let x_last = {
        let tbl = ctx.heap.get(h).map_err(|_| Abort::Reject)?;
        let slice = tbl.array_view().range(fold.start..fold.end);
        validate_integers(ctx.interrupt, slice)?;
        match slice.at(fold.last_off) {
            Value::Integer(x) => x,
            _ => return Err(Abort::Reject),
        }
    };

    // Pass `k` maps `x -> m * x + c_k`; after it, `x = a * x0 + b`. Keep the
    // map before the last pass for the last iteration's temporaries.
    let (mut a, mut b) = (1i64, 0i64);
    let (mut a_prev, mut b_prev) = (1i64, 0i64);
    let mut r = fold.first_r;
    for k in 0..fold.passes {
        if k % BATCH_LIMIT == BATCH_LIMIT - 1 && interrupted(ctx.interrupt) {
            return Err(Abort::Interrupted);
        }
        let c = if add_outer {
            if add_neg { r.wrapping_neg() } else { r }
        } else {
            add_const
        };
        a_prev = a;
        b_prev = b;
        a = a.wrapping_mul(m);
        b = b.wrapping_mul(m).wrapping_add(c);
        r = r.wrapping_add(fold.outer_step);
    }

    ctx.heap
        .table_array_batch_mut(h, fold.start, fold.end, false, |slice| {
            apply_affine(slice, a, b);
        })
        .map_err(|_| Abort::Reject)?;

    let before = a_prev.wrapping_mul(x_last).wrapping_add(b_prev);
    if read_reg != write_reg {
        ctx.regs[usize::from(read_reg)] = Value::Integer(before);
    }
    if let Some(r) = mul_reg {
        ctx.regs[usize::from(r)] = Value::Integer(before.wrapping_mul(m));
    }
    ctx.regs[usize::from(write_reg)] = Value::Integer(a.wrapping_mul(x_last).wrapping_add(b));
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Ok(())
}

/// Replaces every integer `x` in `slice` with `a * x + b` (wrapping). The
/// caller has checked that every element is an integer, so the run covers the
/// whole slice and only the cells change.
#[inline(always)]
fn apply_affine(mut slice: ArrayViewMut<'_>, a: i64, b: i64) {
    let mut run = slice.int_prefix_mut();
    if a == 1 {
        run.map(|v| v.wrapping_add(b));
    } else {
        run.map(|v| v.wrapping_mul(a).wrapping_add(b));
    }
}

/// Integer `acc = acc +/- t[i]`: every pass adds the same sum.
fn fold_read_sum(
    ctx: &mut ExecCtx<'_>,
    fold: &Fold,
    h: Gc<Table>,
    acc_reg: u8,
    tmp_reg: u8,
    extra_tbl_reg: Option<u8>,
    is_sub: bool,
) -> Result<(), Abort> {
    let Value::Integer(acc) = ctx.regs[usize::from(acc_reg)] else {
        return Err(Abort::Reject);
    };
    let (sum, last) = {
        let tbl = ctx.heap.get(h).map_err(|_| Abort::Reject)?;
        let slice = tbl.array_view().range(fold.start..fold.end);
        let mut sum = 0i64;
        for chunk in slice.chunks(BATCH_LIMIT as usize) {
            if interrupted(ctx.interrupt) {
                return Err(Abort::Interrupted);
            }
            let run = chunk.int_prefix();
            if run.len() != chunk.len() {
                return Err(Abort::Reject);
            }
            sum = sum.wrapping_add(run.sum());
        }
        (sum, slice.at(fold.last_off))
    };
    let total = (fold.passes as i64).wrapping_mul(sum);
    let acc = if is_sub {
        acc.wrapping_sub(total)
    } else {
        acc.wrapping_add(total)
    };
    ctx.regs[usize::from(acc_reg)] = Value::Integer(acc);
    ctx.regs[usize::from(tmp_reg)] = last;
    if let Some(r) = extra_tbl_reg {
        ctx.regs[usize::from(r)] = Value::Table(h);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Proto;
    use crate::compile::opcodes::{OFFSET_SBX, create_abck, create_abx};
    use crate::value::ProtoData;
    use alloc::string::String;
    use alloc::{format, vec};

    /// `Value` has no `PartialEq` (raw equality needs the heap); compare
    /// the debug forms, which show the tag and the payload.
    fn d(values: &[Value]) -> Vec<String> {
        values.iter().map(|v| format!("{v:?}")).collect()
    }

    use super::super::{ExecOutcome, on_backedge, pack_kind_instr, unpack_outcome};

    fn loadi(a: u32, v: i32) -> u32 {
        create_abx(OpCode::LoadI, a, (v + OFFSET_SBX) as u32)
    }

    fn abc(op: OpCode, a: u32, b: u32, c: u32) -> u32 {
        create_abck(op, a, b, c, 0)
    }

    /// `for r = .. do for i = 1, n do <body> end end` with `n` in r0, the
    /// table in r1, the outer block at r2 and the inner block at r5 (as
    /// `luac5.5` compiles `bench/jit/array_write.lua`). Returns the code, the
    /// inner loop start and the outer exit pc.
    fn nested_code(body: &[u32]) -> (Vec<u32>, usize, usize) {
        let mut code = vec![loadi(5, 1), abc(OpCode::Move, 6, 0, 0), loadi(7, 1)];
        let len = body.len() as u32;
        code.push(create_abx(OpCode::ForPrep, 5, len));
        code.extend_from_slice(body);
        code.push(create_abx(OpCode::ForLoop, 5, len + 1));
        let outer = code.len() as u32;
        code.push(create_abx(OpCode::ForLoop, 2, outer + 1));
        code.push(abc(OpCode::Return0, 0, 0, 0));
        (code, 4, outer as usize + 1)
    }

    fn proto_data(code: Vec<u32>) -> ProtoData {
        let mut proto = Proto::new(None);
        proto.code = code;
        ProtoData::new(proto, Box::new([]), Box::new([]), Box::new([]))
    }

    fn backedge(
        data: &ProtoData,
        loop_start: usize,
        instr: u32,
        regs: &mut [Value; 256],
        heap: &mut Heap,
        interrupt: &AtomicBool,
    ) -> ExecOutcome {
        unpack_outcome(on_backedge(
            data,
            pack_kind_instr(BackedgeKind::ForInt, instr),
            loop_start,
            regs,
            heap,
            interrupt,
        ))
    }

    /// The registers at the first outer backedge of `for r = 1, passes`
    /// after an inner pass over `1..=n` that left `tmp` in r8.
    fn regs_after_first_pass(h: Gc<Table>, n: i64, passes: i64, tmp: Value) -> [Value; 256] {
        let mut regs = [Value::Nil; 256];
        regs[0] = Value::Integer(n);
        regs[1] = Value::Table(h);
        // Outer block: `OP_FORLOOP` already counted the first backedge.
        regs[2] = Value::Integer(passes - 2);
        regs[3] = Value::Integer(1);
        regs[4] = Value::Integer(2);
        // Exhausted inner block and the last iteration's temporary.
        regs[5] = Value::Integer(0);
        regs[6] = Value::Integer(1);
        regs[7] = Value::Integer(n);
        regs[8] = tmp;
        regs
    }

    fn table_with(heap: &mut Heap, values: impl Iterator<Item = Value>) -> Gc<Table> {
        let values: Vec<Value> = values.collect();
        let h = heap.alloc_table(values.len(), 0);
        for (i, v) in values.into_iter().enumerate() {
            heap.table_set_array_slot(h, i, v).unwrap();
        }
        h
    }

    fn array(heap: &Heap, h: Gc<Table>) -> Vec<Value> {
        heap.get(h).unwrap().array_view().iter().collect()
    }

    /// Runs the inner backedge once (as the first pass does) and then the
    /// first outer backedge.
    fn run_first_outer_backedge(
        code: &[u32],
        regs: &mut [Value; 256],
        heap: &mut Heap,
        interrupt: &AtomicBool,
    ) -> (ExecOutcome, ProtoData) {
        let data = proto_data(code.to_vec());
        let inner = code[code.len() - 3];
        let outer = code[code.len() - 2];
        let mut scratch = *regs;
        scratch[5] = Value::Integer(5);
        assert_eq!(
            backedge(&data, 4, inner, &mut scratch, heap, interrupt),
            ExecOutcome::Continue
        );
        let outcome = backedge(&data, 0, outer, regs, heap, interrupt);
        (outcome, data)
    }

    #[test]
    fn overwrite_folds_at_the_first_outer_backedge() {
        // for r = 1, 5 do for i = 1, n do a[i] = i + r end end
        let (code, _, exit_pc) = nested_code(&[
            abc(OpCode::Add, 8, 7, 4),
            abc(OpCode::MmBin, 7, 4, 6),
            abc(OpCode::SetTable, 1, 7, 8),
        ]);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let n = 100;
        let h = table_with(&mut heap, (1..=n).map(|i| Value::Integer(i + 1)));
        let mut regs = regs_after_first_pass(h, n, 5, Value::Integer(n + 1));
        let (outcome, data) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::JumpTo(exit_pc));
        assert_eq!(data.hotloops.compiled_loops(), 1);
        let expected: Vec<Value> = (1..=n).map(|i| Value::Integer(i + 5)).collect();
        assert_eq!(d(&array(&heap, h)), d(&expected));
        let expected_regs = [0, 1, 5, 0, 1, n, n + 5].map(Value::Integer);
        assert_eq!(d(&regs[2..9]), d(&expected_regs));
    }

    #[test]
    fn rmw_and_read_sum_fold_exactly_with_wrapping() {
        // for r = 1, 4 do for i = 1, n do a[i] = a[i] * 3 + r end end
        let (code, _, exit_pc) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            create_abck(OpCode::MulK, 8, 8, 0, 0),
            abc(OpCode::MmBinK, 8, 0, 8),
            abc(OpCode::Add, 8, 8, 4),
            abc(OpCode::MmBin, 8, 4, 6),
            abc(OpCode::SetTable, 1, 7, 8),
        ]);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let n = 9;
        let start = |i: i64| i64::MAX - i;
        let pass = |x: i64, r: i64| x.wrapping_mul(3).wrapping_add(r);
        let h = table_with(
            &mut heap,
            (1..=n).map(|i| Value::Integer(pass(start(i), 1))),
        );
        let mut regs = regs_after_first_pass(h, n, 4, Value::Integer(pass(start(n), 1)));
        let mut data = proto_data(code.clone());
        data.constants = Box::new([Value::Integer(3)]);
        let inner = code[code.len() - 3];
        let outer = code[code.len() - 2];
        let mut scratch = regs;
        scratch[5] = Value::Integer(5);
        backedge(&data, 4, inner, &mut scratch, &mut heap, &interrupt);
        assert_eq!(
            backedge(&data, 0, outer, &mut regs, &mut heap, &interrupt),
            ExecOutcome::JumpTo(exit_pc)
        );
        let fin = |i: i64| (1..=4).fold(start(i), pass);
        let expected: Vec<Value> = (1..=n).map(|i| Value::Integer(fin(i))).collect();
        assert_eq!(d(&array(&heap, h)), d(&expected));
        // The last iteration (r = 4, i = n) read the value after r = 3.
        let before = (1..=3).fold(start(n), pass);
        assert_eq!(d(&[regs[8]]), d(&[Value::Integer(fin(n))]));
        assert_eq!(d(&[regs[4]]), d(&[Value::Integer(4)]));
        assert_ne!(before, fin(n));

        // local s = 0; for r = 1, 7 do for i = 1, n do s = s + a[i] end end
        // (s in r9, so the shape keeps r8 as the read temporary).
        let (code, _, exit_pc) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::Add, 9, 9, 8),
            abc(OpCode::MmBin, 9, 8, 6),
        ]);
        let h = table_with(&mut heap, (1..=n).map(|i| Value::Integer(i64::MAX / 2 + i)));
        let sum = (1..=n).fold(0i64, |s, i| s.wrapping_add(i64::MAX / 2 + i));
        let mut regs = regs_after_first_pass(h, n, 7, Value::Integer(i64::MAX / 2 + n));
        regs[9] = Value::Integer(sum);
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::JumpTo(exit_pc));
        assert_eq!(d(&[regs[9]]), d(&[Value::Integer(sum.wrapping_mul(7))]));
        assert_eq!(d(&[regs[8]]), d(&[Value::Integer(i64::MAX / 2 + n)]));
    }

    #[test]
    fn failed_guards_change_nothing() {
        // RMW over a float element: rejected before any write.
        let (code, _, _) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::Add, 8, 8, 4),
            abc(OpCode::MmBin, 8, 4, 6),
            abc(OpCode::SetTable, 1, 7, 8),
        ]);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let n = 50;
        let h = table_with(
            &mut heap,
            (1..=n).map(|i| {
                if i == 30 {
                    Value::Float(0.5)
                } else {
                    Value::Integer(i)
                }
            }),
        );
        let before = array(&heap, h);
        let mut regs = regs_after_first_pass(h, n, 10, Value::Integer(n));
        let saved = regs;
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::Continue);
        assert_eq!(d(&array(&heap, h)), d(&before));
        assert_eq!(d(&regs), d(&saved));

        // The inner range runs past the array part: rejected.
        let h = table_with(&mut heap, (1..=n).map(Value::Integer));
        let before = array(&heap, h);
        let mut regs = regs_after_first_pass(h, n + 1, 10, Value::Integer(n));
        let saved = regs;
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::Continue);
        assert_eq!(d(&array(&heap, h)), d(&before));
        assert_eq!(d(&regs), d(&saved));

        // A pending interrupt stops the fold before anything changes.
        let mut regs = regs_after_first_pass(h, n, 10, Value::Integer(n));
        let saved = regs;
        let interrupt = AtomicBool::new(true);
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::Continue);
        assert_eq!(d(&array(&heap, h)), d(&before));
        assert_eq!(d(&regs), d(&saved));
    }

    #[test]
    fn inner_ranges_above_the_cap_run_pass_by_pass() {
        let (code, _, exit_pc) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::Add, 8, 8, 4),
            abc(OpCode::MmBin, 8, 4, 6),
            abc(OpCode::SetTable, 1, 7, 8),
        ]);
        let mut heap = Heap::default();
        let interrupt = AtomicBool::new(false);
        let cap = FOLD_MAX_ELEMS as i64;
        let h = table_with(&mut heap, (1..=cap + 1).map(Value::Integer));
        let mut regs = regs_after_first_pass(h, cap + 1, 3, Value::Integer(cap + 1));
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::Continue);
        assert_eq!(d(&[regs[4]]), d(&[Value::Integer(2)]));
        let mut regs = regs_after_first_pass(h, cap, 3, Value::Integer(cap));
        let (outcome, _) = run_first_outer_backedge(&code, &mut regs, &mut heap, &interrupt);
        assert_eq!(outcome, ExecOutcome::JumpTo(exit_pc));
        let arr = array(&heap, h);
        assert_eq!(d(&arr[..1]), d(&[Value::Integer(1 + 2 + 3)]));
        assert_eq!(d(&arr[cap as usize..]), d(&[Value::Integer(cap + 1)]));
    }

    fn recognizes(code: &[u32]) -> bool {
        let outer = code.len() - 2;
        recognize(&RecognizeCtx {
            kind: BackedgeKind::ForInt,
            code,
            constants: &[],
            backedge_pc: outer + 1,
            loop_start: 0,
            instr: code[outer],
        })
        .is_some()
    }

    #[test]
    fn recognizer_rejects_unfoldable_shapes() {
        let fill = [
            abc(OpCode::Add, 8, 7, 4),
            abc(OpCode::MmBin, 7, 4, 6),
            abc(OpCode::SetTable, 1, 7, 8),
        ];
        let (code, _, _) = nested_code(&fill);
        assert!(recognizes(&code));

        // The inner range depends on the outer control variable.
        let mut moved = code.clone();
        moved[0] = abc(OpCode::Move, 5, 4, 0);
        assert!(!recognizes(&moved));

        // The outer control variable as a multiplier.
        let (code, _, _) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::Mul, 8, 8, 4),
            abc(OpCode::MmBin, 8, 4, 8),
            abc(OpCode::SetTable, 1, 7, 8),
        ]);
        assert!(!recognizes(&code));

        // The setup resets the accumulator: `s = 0` inside the outer loop.
        let (mut code, _, _) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::Add, 9, 9, 8),
            abc(OpCode::MmBin, 9, 8, 6),
        ]);
        assert!(recognizes(&code));
        code.insert(0, loadi(9, 0));
        let last = code.len() - 2;
        code[last] = create_abx(OpCode::ForLoop, 2, last as u32 + 1);
        assert!(!recognizes(&code));

        // Something between the two `OP_FORLOOP`s, or a general body.
        let (mut code, _, _) = nested_code(&fill);
        let outer = code.len() - 2;
        code.insert(outer, abc(OpCode::Move, 9, 0, 0));
        code[outer + 1] = create_abx(OpCode::ForLoop, 2, outer as u32 + 2);
        assert!(!recognizes(&code));
        let (code, _, _) = nested_code(&[
            abc(OpCode::GetTable, 8, 1, 7),
            abc(OpCode::SetTable, 1, 7, 8),
            abc(OpCode::Add, 9, 9, 8),
            abc(OpCode::MmBin, 9, 8, 6),
        ]);
        assert!(!recognizes(&code));
    }
}
