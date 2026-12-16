//! Direct-threaded tail-call fast interpreter (`luaV_execute`) for release
//! builds.
//!
//! Each bytecode opcode is a standalone handler function with an identical
//! 6-register signature (`regs`, `code.ptr`, `code.len`, `pc`, `i`, `vm`) and
//! `()` return type (avoiding any hidden `sret` pointer). At the end of every
//! handler, [`dispatch`] tail-calls `HANDLERS[(next_i & 0x7f) as usize](...)`,
//! which LLVM lowers to an indirect sibling tail jump (`jmp *HANDLERS(,%rax,8)`):
//!
//! - Every opcode gets its own branch-target-buffer (BTB) predictor entry,
//!   matching the computed-goto (`ljumptab.h`) dispatch of reference Lua.
//! - Each small handler has all GP and XMM registers to itself, with cold
//!   slow paths split into tail-called `#[cold]` helpers so hot handlers avoid
//!   callee-saved register saves.
//! - Register-window switches (`OP_CALL`, `OP_RETURN*`) return to the tiny
//!   outer loop in [`exec_threaded`], which keeps persistent [`FastState`]
//!   intact across calls and only re-splits `stack` at `state.base`.
//!
//! Only compiled when `not(debug_assertions)` (tail-call elimination is not
//! guaranteed in unoptimized debug builds, which use [`super::execute::exec_fast`]
//! instead) and `not(feature = "opcode-stats")`.

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::debug::to_integer_ns;
use super::execute::{
    CLOSURE_CACHE_MASK, FastCtx, FastExit, Frame, PROTO_CACHE_MASK, fast_close_upvals,
    fast_closure, fast_index_chain, for_prep_int, is_false,
};
use super::meta::int_operands;
use crate::atomics::AtomicBool;
use crate::compile::opcodes::{
    TagMethod, arg_ax, arg_sb, arg_sbx, arg_sc, arg_sj, arg_vb, arg_vc, op,
};
use crate::heap::{Gc, Heap};
use crate::number::{floor, fmod, idiv, imod, shiftl};
use crate::table::Table;
use crate::value::{
    CallInfo, ConstHash, FastFn, LuaFunction, LuaProto, ProtoData, Upvalue, Value, cist,
};

/// Persistent execution state initialized once per [`exec_threaded`] call and
/// mutated in place across `OP_CALL` / `OP_RETURN*` window switches.
struct FastState<'a, 'b> {
    heap: &'a mut Heap,
    k: &'b [Value],
    kh: &'b [ConstHash],
    code: &'b [u32],
    frames: &'a mut Vec<CallInfo>,
    top: &'a mut usize,
    f: &'a mut Frame,
    cur_data: &'b ProtoData,
    /// Flag polled at every `OP_FORLOOP` and backward `OP_JMP` (`OP_TFORLOOP`
    /// polls `ctx.interrupt` itself). Without `jit` this always points to
    /// `ctx.interrupt`. With `jit` it points to `HOTLOOP_WATCH` while the
    /// active loop/prototype needs hotness counting or kernel dispatch, and
    /// switches directly to `ctx.interrupt` once the loop (or entire
    /// prototype) is cached negative. Calls, returns and tail calls re-arm it
    /// only as `ProtoLoopCache::rearms_trap` describes (#142).
    backedge_trap: &'b AtomicBool,
    ctx: &'a mut FastCtx<'b>,
    ci: usize,
    base: usize,
    pc: usize,
    cl: Gc<LuaFunction>,
    proto: Gc<LuaProto>,
    uv0: Option<Gc<Upvalue>>,
    uv1: Option<Gc<Upvalue>>,
    cache_misses: u32,
    exit: FastExit,
}

/// Tiny 3-word per-window wrapper passed as the 6th register argument (`%r9`)
/// to every opcode handler. Only `below` changes on a window switch.
struct FastVm<'a, 'b, 'c> {
    s: &'a mut FastState<'b, 'c>,
    below: &'a mut [Value],
}

type Handler =
    fn(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>);

/// Builds the 128-entry direct-threaded handler table at compile time.
/// Every 7-bit opcode (`i & 0x7f`) indexes into this table with zero bounds
/// check; unspecialized or invalid opcodes fall through to [`op_slow`].
const HANDLERS: [Handler; 128] = {
    let mut t: [Handler; 128] = [op_slow; 128];
    t[op::Move as usize] = op_move;
    t[op::LoadI as usize] = op_loadi;
    t[op::LoadF as usize] = op_loadf;
    t[op::LoadK as usize] = op_loadk;
    t[op::LoadKX as usize] = op_loadkx;
    t[op::LoadFalse as usize] = op_loadfalse;
    t[op::LFalseSkip as usize] = op_lfalseskip;
    t[op::LoadTrue as usize] = op_loadtrue;
    t[op::LoadNil as usize] = op_loadnil;
    t[op::GetUpval as usize] = op_getupval;
    t[op::SetUpval as usize] = op_setupval;
    t[op::GetTabUp as usize] = op_gettabup;
    t[op::GetTable as usize] = op_gettable;
    t[op::GetI as usize] = op_geti;
    t[op::GetField as usize] = op_getfield;
    t[op::SetTabUp as usize] = op_settabup;
    t[op::SetTable as usize] = op_settable;
    t[op::SetI as usize] = op_seti;
    t[op::SetField as usize] = op_setfield;
    t[op::NewTable as usize] = op_newtable;
    t[op::OpSelf as usize] = op_self;
    t[op::AddI as usize] = op_addi;
    t[op::AddK as usize] = op_addk;
    t[op::SubK as usize] = op_subk;
    t[op::MulK as usize] = op_mulk;
    t[op::ModK as usize] = op_modk;
    t[op::DivK as usize] = op_divk;
    t[op::IDivK as usize] = op_idivk;
    t[op::BAndK as usize] = op_bandk;
    t[op::BOrK as usize] = op_bork;
    t[op::BXorK as usize] = op_bxork;
    t[op::ShlI as usize] = op_shli;
    t[op::ShrI as usize] = op_shri;
    t[op::Add as usize] = op_add;
    t[op::Sub as usize] = op_sub;
    t[op::Mul as usize] = op_mul;
    t[op::Mod as usize] = op_mod;
    t[op::Div as usize] = op_div;
    t[op::IDiv as usize] = op_idiv;
    t[op::BAnd as usize] = op_band;
    t[op::BOr as usize] = op_bor;
    t[op::BXor as usize] = op_bxor;
    t[op::Shl as usize] = op_shl;
    t[op::Shr as usize] = op_shr;
    t[op::Unm as usize] = op_unm;
    t[op::BNot as usize] = op_bnot;
    t[op::Not as usize] = op_not;
    t[op::Len as usize] = op_len;
    t[op::Jmp as usize] = op_jmp;
    t[op::Eq as usize] = op_eq;
    t[op::Lt as usize] = op_lt;
    t[op::Le as usize] = op_le;
    t[op::EqK as usize] = op_eqk;
    t[op::EqI as usize] = op_eqi;
    t[op::LtI as usize] = op_lti;
    t[op::LeI as usize] = op_lei;
    t[op::GtI as usize] = op_gti;
    t[op::GeI as usize] = op_gei;
    t[op::Test as usize] = op_test;
    t[op::TestSet as usize] = op_testset;
    t[op::Call as usize] = op_call;
    t[op::TailCall as usize] = op_tailcall;
    t[op::Return as usize] = op_return;
    t[op::Return0 as usize] = op_return0;
    t[op::Return1 as usize] = op_return1;
    t[op::ForLoop as usize] = op_forloop;
    t[op::ForPrep as usize] = op_forprep;
    t[op::TForCall as usize] = op_tforcall;
    t[op::TForLoop as usize] = op_tforloop;
    t[op::SetList as usize] = op_setlist;
    t[op::Closure as usize] = op_closure;
    t[op::MmBin as usize] = op_mmbin;
    t[op::MmBinI as usize] = op_mmbin;
    t[op::MmBinK as usize] = op_mmbin;
    t
};

/// Fetches the next instruction and tail-calls its handler.
#[inline(always)]
fn dispatch(regs: &mut [Value; 256], code: &[u32], pc: usize, vm: &mut FastVm<'_, '_, '_>) {
    let Some(&next_i) = code.get(pc) else {
        vm.s.exit = FastExit::Stale;
        return;
    };
    HANDLERS[(next_i & 0x7f) as usize](regs, code, pc + 1, next_i, vm)
}

/// Flushes `(ci, base, pc)` back into `vm.s.f` and exits the fast interpreter.
#[inline(always)]
fn bail(vm: &mut FastVm<'_, '_, '_>, pc: usize, exit: FastExit) {
    let s = &mut *vm.s;
    s.f.ci = s.ci;
    s.f.base = s.base;
    s.f.pc = pc;
    s.exit = exit;
}

#[cfg(not(feature = "jit"))]
#[cold]
#[inline(never)]
fn bail_trap(
    _regs: &mut [Value; 256],
    _code: &[u32],
    next_pc: usize,
    _i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    bail(vm, next_pc, FastExit::Trap)
}

/// Entry point of the direct-threaded fast interpreter. Writes the exit reason
/// into `ctx.exit` so the call needs no hidden `sret` return pointer.
#[inline(never)]
pub(super) fn exec_threaded(
    heap: &mut Heap,
    stack: &mut [Value],
    frames: &mut Vec<CallInfo>,
    top: &mut usize,
    f: &mut Frame,
    ctx: &mut FastCtx<'_>,
) {
    let init_idx = f.proto.index() as usize & PROTO_CACHE_MASK;
    let Some((init_p, init_data)) = &ctx.proto_cache[init_idx] else {
        ctx.exit = FastExit::ReloadFrame;
        return;
    };
    if *init_p != f.proto {
        ctx.exit = FastExit::ReloadFrame;
        return;
    }
    #[cfg(feature = "jit")]
    let trap = init_data.hotloops.entry_trap_flag(ctx.interrupt);
    #[cfg(not(feature = "jit"))]
    let trap = ctx.interrupt;
    run_threaded(heap, stack, frames, top, f, ctx, init_data, trap);
}

/// [`exec_threaded`] for a frame that [`State::call`](super::State::call)
/// has just pushed for a closure of `closure_cache`, whose prototype data
/// `data` comes with it: no `proto_cache` lookup (#116). Inlined into
/// `State::call`, so a call from Rust saves and restores registers once.
#[inline(always)]
pub(super) fn exec_threaded_fresh<'c>(
    heap: &mut Heap,
    stack: &mut [Value],
    frames: &mut Vec<CallInfo>,
    top: &mut usize,
    f: &mut Frame,
    ctx: &mut FastCtx<'c>,
    data: &'c ProtoData,
) {
    #[cfg(feature = "jit")]
    let trap = data.hotloops.fresh_trap_flag(ctx.interrupt);
    #[cfg(not(feature = "jit"))]
    let trap = ctx.interrupt;
    run_threaded(heap, stack, frames, top, f, ctx, data, trap);
}

/// The body of [`exec_threaded`] and [`exec_threaded_fresh`].
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn run_threaded<'c>(
    heap: &mut Heap,
    stack: &mut [Value],
    frames: &mut Vec<CallInfo>,
    top: &mut usize,
    f: &mut Frame,
    ctx: &mut FastCtx<'c>,
    cur_data: &'c ProtoData,
    backedge_trap: &'c AtomicBool,
) {
    let ci = f.ci;
    let base = f.base;
    let pc = f.pc;
    let cl = f.cl;
    let proto = f.proto;
    let uv0 = f.uv0;
    let uv1 = f.uv1;
    let mut state = FastState {
        heap,
        k: &cur_data.constants[..],
        kh: &cur_data.const_hashes[..],
        code: &cur_data.proto.code[..],
        frames,
        top,
        f,
        cur_data,
        backedge_trap,
        ctx,
        ci,
        base,
        pc,
        cl,
        proto,
        uv0,
        uv1,
        cache_misses: 0,
        exit: FastExit::WindowSwitch,
    };

    loop {
        let base = state.base;
        let (below, from_base) = stack.split_at_mut(base);
        let Some((regs, _)) = from_base.split_first_chunk_mut::<256>() else {
            state.f.ci = state.ci;
            state.f.base = base;
            state.f.pc = state.pc;
            state.f.cl = state.cl;
            state.f.proto = state.proto;
            state.f.uv0 = state.uv0;
            state.f.uv1 = state.uv1;
            state.ctx.exit = FastExit::ReloadFrame;
            return;
        };
        let code = state.code;
        let pc = state.pc;
        let mut vm = FastVm {
            s: &mut state,
            below,
        };
        dispatch(regs, code, pc, &mut vm);
        if !matches!(state.exit, FastExit::WindowSwitch) {
            if !matches!(state.exit, FastExit::FreshReturn) && state.cl != state.f.cl {
                state.f.cl = state.cl;
                state.f.proto = state.proto;
                state.f.uv0 = state.uv0;
                state.f.uv1 = state.uv1;
            }
            state.ctx.exit = state.exit;
            return;
        }
    }
}

fn op_slow(
    _regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_move(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    regs[a] = regs[b];
    dispatch(regs, code, pc, vm)
}

fn op_loadi(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    regs[((i >> 7) & 0xff) as usize] = Value::Integer(i64::from(arg_sbx(i)));
    dispatch(regs, code, pc, vm)
}

fn op_loadf(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    regs[((i >> 7) & 0xff) as usize] = Value::Float(f64::from(arg_sbx(i)));
    dispatch(regs, code, pc, vm)
}

fn op_loadk(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    if let Some(&v) = vm.s.k.get((i >> 15) as usize) {
        regs[((i >> 7) & 0xff) as usize] = v;
        return dispatch(regs, code, pc, vm);
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_loadkx(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    if let Some(&extra) = code.get(pc) {
        if let Some(&v) = vm.s.k.get(arg_ax(extra) as usize) {
            regs[((i >> 7) & 0xff) as usize] = v;
            return dispatch(regs, code, pc + 1, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_loadfalse(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(false);
    dispatch(regs, code, pc, vm)
}

fn op_lfalseskip(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(false);
    dispatch(regs, code, pc + 1, vm)
}

fn op_loadtrue(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(true);
    dispatch(regs, code, pc, vm)
}

fn op_loadnil(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    if a + b < 256 {
        regs[a..=a + b].fill(Value::Nil);
        return dispatch(regs, code, pc, vm);
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[inline(always)]
fn read_upval(regs: &[Value; 256], vm: &FastVm<'_, '_, '_>, idx: usize) -> Option<Value> {
    let s = &*vm.s;
    let uv = match idx {
        0 => s.uv0,
        1 => s.uv1,
        _ => None,
    };
    let uv = match uv {
        Some(uv) => uv,
        None => *s.heap.get(s.cl).ok()?.upvals.get(idx)?,
    };
    match *s.heap.get(uv).ok()? {
        Upvalue::Closed(v) => Some(v),
        Upvalue::Open { thread, index } => {
            if thread == s.ctx.thread_ref {
                if let Some(&v) = vm.below.get(index) {
                    Some(v)
                } else {
                    Some(regs[(index - vm.below.len()) & 0xff])
                }
            } else {
                s.heap.get(thread).ok()?.stack.get(index).copied()
            }
        }
    }
}

fn op_getupval(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b = ((i >> 16) & 0xff) as usize;
    let s = &*vm.s;
    let uv = if b == 0 {
        s.uv0
    } else if b == 1 {
        s.uv1
    } else {
        None
    };
    if let Some(uv) = uv {
        if let Ok(up) = s.heap.get(uv) {
            match *up {
                Upvalue::Closed(v) => {
                    regs[((i >> 7) & 0xff) as usize] = v;
                    return dispatch(regs, code, pc, vm);
                }
                Upvalue::Open { thread, index } if thread == s.ctx.thread_ref => {
                    if let Some(&v) = vm.below.get(index) {
                        regs[((i >> 7) & 0xff) as usize] = v;
                        return dispatch(regs, code, pc, vm);
                    }
                }
                _ => {}
            }
        }
    }
    op_getupval_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_getupval_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let Some(v) = read_upval(regs, vm, b) else {
        return bail(vm, pc, FastExit::Stale);
    };
    regs[a] = v;
    dispatch(regs, code, pc, vm)
}

fn op_setupval(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b = ((i >> 16) & 0xff) as usize;
    let uv = if b == 0 {
        vm.s.uv0
    } else if b == 1 {
        vm.s.uv1
    } else {
        None
    };
    if let Some(uv) = uv {
        let v = regs[((i >> 7) & 0xff) as usize];
        if vm.s.heap.upvalue_set_closed_nocoll(uv, v) {
            return dispatch(regs, code, pc, vm);
        }
    }
    op_setupval_slow(regs, code, pc, i, vm)
}

/// Result of a cold slow-path helper whose work is split out of its
/// tail-dispatching wrapper so the wrapper holds no stack allocas across
/// [`dispatch`].
#[derive(Clone, Copy)]
enum SlowStatus {
    Done,
    SlowOp,
    Stale,
}

#[cold]
#[inline(never)]
fn setupval_slow_inner(regs: &mut [Value; 256], i: u32, vm: &mut FastVm<'_, '_, '_>) -> bool {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let uv = match b {
        0 => vm.s.uv0,
        1 => vm.s.uv1,
        _ => None,
    };
    let uv = match uv {
        Some(uv) => uv,
        None => match vm.s.heap.get(vm.s.cl) {
            Ok(cl) => match cl.upvals.get(b) {
                Some(&uv) => uv,
                None => return false,
            },
            Err(_) => return false,
        },
    };
    let v = regs[a];
    match vm.s.heap.upvalue_set(uv, v) {
        Ok(None) => true,
        Ok(Some((thread, index))) => {
            if thread == vm.s.ctx.thread_ref {
                if let Some(slot) = vm.below.get_mut(index) {
                    *slot = v;
                } else {
                    regs[(index - vm.below.len()) & 0xff] = v;
                }
                true
            } else {
                match vm.s.heap.get_mut(thread) {
                    Ok(th) => match th.stack.get_mut(index) {
                        Some(slot) => {
                            *slot = v;
                            true
                        }
                        None => false,
                    },
                    Err(_) => false,
                }
            }
        }
        Err(_) => false,
    }
}

#[cold]
#[inline(never)]
fn op_setupval_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    if setupval_slow_inner(regs, i, vm) {
        dispatch(regs, code, pc, vm)
    } else {
        bail(vm, pc, FastExit::Stale)
    }
}

fn op_gettabup(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b = ((i >> 16) & 0xff) as usize;
    if b == 0 {
        let st = &*vm.s;
        if let Some(uv) = st.uv0 {
            if let Ok(&Upvalue::Closed(Value::Table(h))) = st.heap.get(uv) {
                let c = (i >> 24) as usize;
                if let Some(&Some((s, hash))) = st.kh.get(c) {
                    if let Ok(table) = st.heap.get(h) {
                        if let Some(&v) = table.get_short_str_ref(s, hash) {
                            regs[((i >> 7) & 0xff) as usize] = v;
                            return dispatch(regs, code, pc, vm);
                        }
                        if table.metatable().is_none() {
                            regs[((i >> 7) & 0xff) as usize] = Value::Nil;
                            return dispatch(regs, code, pc, vm);
                        }
                    }
                }
            }
        }
    }
    op_gettabup_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_gettabup_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let Some(t) = read_upval(regs, vm, b) else {
        return bail(vm, pc, FastExit::Stale);
    };
    if let Value::Table(h) = t {
        if let Some(&Some((s, hash))) = vm.s.kh.get(c) {
            match vm.s.heap.get(h) {
                Ok(table) => {
                    if let Some(&v) = table.get_short_str_ref(s, hash) {
                        regs[a] = v;
                        return dispatch(regs, code, pc, vm);
                    }
                    if table.metatable().is_none() {
                        regs[a] = Value::Nil;
                        return dispatch(regs, code, pc, vm);
                    }
                }
                Err(_) => return bail(vm, pc, FastExit::Stale),
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_getfield(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[b] {
        let st = &*vm.s;
        if let Some(&Some((s, hash))) = st.kh.get(c) {
            if let Ok(table) = st.heap.get(h) {
                if let Some(&v) = table.get_short_str_ref(s, hash) {
                    regs[a] = v;
                    return dispatch(regs, code, pc, vm);
                }
                if table.metatable().is_none() {
                    regs[a] = Value::Nil;
                    return dispatch(regs, code, pc, vm);
                }
                return op_getfield_mt(regs, code, pc, i, vm);
            }
            return bail(vm, pc, FastExit::Stale);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[cold]
#[inline(never)]
fn op_getfield_mt(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[b] {
        let st = &*vm.s;
        if let Some(&Some((s, hash))) = st.kh.get(c) {
            if let Ok(table) = st.heap.get(h) {
                if let Some(mt_h) = table.metatable() {
                    if let Some(v) = fast_index_chain(st.heap, mt_h, s, hash, st.ctx.tm_index) {
                        regs[a] = v;
                        return dispatch(regs, code, pc, vm);
                    }
                }
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_self(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if a < 255 {
        let t = regs[b];
        regs[a + 1] = t;
        if let Value::Table(h) = t {
            let st = &*vm.s;
            if let Some(&Some((s, hash))) = st.kh.get(c) {
                if let Ok(table) = st.heap.get(h) {
                    if let Some(&v) = table.get_short_str_ref(s, hash) {
                        regs[a] = v;
                        return dispatch(regs, code, pc, vm);
                    }
                    if table.metatable().is_none() {
                        regs[a] = Value::Nil;
                        return dispatch(regs, code, pc, vm);
                    }
                    return op_self_mt(regs, code, pc, i, vm);
                }
                return bail(vm, pc, FastExit::Stale);
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[cold]
#[inline(never)]
fn op_self_mt(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[b] {
        let st = &*vm.s;
        if let Some(&Some((s, hash))) = st.kh.get(c) {
            if let Ok(table) = st.heap.get(h) {
                if let Some(mt_h) = table.metatable() {
                    if let Some(v) = fast_index_chain(st.heap, mt_h, s, hash, st.ctx.tm_index) {
                        regs[a] = v;
                        return dispatch(regs, code, pc, vm);
                    }
                }
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_geti(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let key = i64::from(i >> 24);
    if let Value::Table(h) = regs[b] {
        if let Ok(table) = vm.s.heap.get(h) {
            if table.array_get_int_with(key, |v| regs[a] = v) {
                return dispatch(regs, code, pc, vm);
            }
            return op_geti_slow(regs, code, pc, i, vm);
        }
        return bail(vm, pc, FastExit::Stale);
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[cold]
#[inline(never)]
fn op_geti_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let key = i64::from(i >> 24);
    if let Value::Table(h) = regs[b] {
        match vm.s.heap.get(h) {
            Ok(table) => {
                if table.get_int_with(key, |v| regs[a] = v) {
                    return dispatch(regs, code, pc, vm);
                }
                if table.metatable().is_none() {
                    regs[a] = Value::Nil;
                    return dispatch(regs, code, pc, vm);
                }
            }
            Err(_) => return bail(vm, pc, FastExit::Stale),
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_gettable(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let (Value::Table(h), Value::Integer(key)) = (regs[b], regs[c]) {
        if let Ok(table) = vm.s.heap.get(h) {
            if table.array_get_int_with(key, |v| regs[((i >> 7) & 0xff) as usize] = v) {
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    op_gettable_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn gettable_slow_inner(regs: &mut [Value; 256], i: u32, vm: &mut FastVm<'_, '_, '_>) -> SlowStatus {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[b] {
        if let Value::Integer(key) = regs[c] {
            match vm.s.heap.get(h) {
                Ok(table) => {
                    if table.get_int_with(key, |v| regs[a] = v) {
                        return SlowStatus::Done;
                    }
                    if table.metatable().is_none() {
                        regs[a] = Value::Nil;
                        return SlowStatus::Done;
                    }
                }
                Err(_) => return SlowStatus::Stale,
            }
        } else {
            let key = regs[c];
            match vm.s.heap.table_get(h, key) {
                Ok(v) if !v.is_nil() => {
                    regs[a] = v;
                    return SlowStatus::Done;
                }
                Ok(_) => {
                    if let Ok(table) = vm.s.heap.get(h) {
                        if table.metatable().is_none() {
                            regs[a] = Value::Nil;
                            return SlowStatus::Done;
                        }
                    }
                }
                Err(_) => return SlowStatus::Stale,
            }
        }
    }
    SlowStatus::SlowOp
}

#[cold]
#[inline(never)]
fn op_gettable_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    match gettable_slow_inner(regs, i, vm) {
        SlowStatus::Done => dispatch(regs, code, pc, vm),
        SlowStatus::Stale => bail(vm, pc, FastExit::Stale),
        SlowStatus::SlowOp => bail(vm, pc, FastExit::SlowOp(i)),
    }
}

fn op_setfield(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[a] {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        if let Some(&Some((s, hash))) = vm.s.kh.get(b) {
            if vm.s.heap.table_set_fast_short_str_nobarrier(h, s, hash, v) {
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    op_setfield_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_setfield_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[a] {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        if let Some(&Some((s, hash))) = vm.s.kh.get(b) {
            if let Ok(true) = vm.s.heap.table_fast_set_short_str(h, s, hash, v) {
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_settabup(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let v = if (i & (1 << 15)) != 0 {
        let Some(&kv) = vm.s.k.get(c) else {
            return bail(vm, pc, FastExit::SlowOp(i));
        };
        kv
    } else {
        regs[c]
    };
    let Some(t) = read_upval(regs, vm, a) else {
        return bail(vm, pc, FastExit::Stale);
    };
    if let Value::Table(h) = t {
        if let Some(&Some((s, hash))) = vm.s.kh.get(b) {
            if let Ok(true) = vm.s.heap.table_fast_set_short_str(h, s, hash, v) {
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_seti(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = i64::from((i >> 16) & 0xff);
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[a] {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        if vm.s.heap.table_set_existing_array_nocoll(h, b, v) {
            return dispatch(regs, code, pc, vm);
        }
    }
    op_seti_slow(regs, code, pc, 0, vm)
}

/// [`op_seti`] past the in-place store. Re-reads its instruction
/// (`code[pc - 1]`), so `op_seti` need not keep `i` live (#156).
#[cold]
#[inline(never)]
fn op_seti_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    _i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let i = code[pc - 1];
    let a = ((i >> 7) & 0xff) as usize;
    let b = i64::from((i >> 16) & 0xff);
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[a] {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        if let Ok(true) = vm.s.heap.table_fast_set_int(h, b, v) {
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_settable(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let (Value::Table(h), Value::Integer(key)) = (regs[a], regs[b]) {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        if vm.s.heap.table_set_existing_array_nocoll(h, key, v) {
            return dispatch(regs, code, pc, vm);
        }
    }
    op_settable_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_settable_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[a] {
        let v = if (i & (1 << 15)) != 0 {
            let Some(&kv) = vm.s.k.get(c) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            kv
        } else {
            regs[c]
        };
        let res = match regs[b] {
            Value::Integer(key) => vm.s.heap.table_fast_set_int(h, key, v),
            key => vm.s.heap.table_fast_set(h, key, v),
        };
        if let Ok(true) = res {
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_addi(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let imm = arg_sc(i);
    let next_pc = match regs[b] {
        Value::Integer(x) => {
            regs[a] = Value::Integer(x.wrapping_add(i64::from(imm)));
            pc + 1
        }
        Value::Float(x) => {
            regs[a] = Value::Float(x + f64::from(imm));
            pc + 1
        }
        _ => pc,
    };
    dispatch(regs, code, next_pc, vm)
}

macro_rules! def_arith_rr {
    ($name:ident, |$x:ident, $y:ident| $int:expr, $op:tt) => {
        fn $name(
            regs: &mut [Value; 256],
            code: &[u32],
            pc: usize,
            i: u32,
            vm: &mut FastVm<'_, '_, '_>,
        ) {
            let a = ((i >> 7) & 0xff) as usize;
            let b = ((i >> 16) & 0xff) as usize;
            let c = (i >> 24) as usize;
            let next_pc = match (regs[b], regs[c]) {
                (Value::Integer($x), Value::Integer($y)) => {
                    regs[a] = $int;
                    pc + 1
                }
                (Value::Float($x), Value::Float($y)) => {
                    regs[a] = Value::Float($x $op $y);
                    pc + 1
                }
                (Value::Integer($x), Value::Float($y)) => {
                    regs[a] = Value::Float($x as f64 $op $y);
                    pc + 1
                }
                (Value::Float($x), Value::Integer($y)) => {
                    regs[a] = Value::Float($x $op $y as f64);
                    pc + 1
                }
                _ => pc,
            };
            dispatch(regs, code, next_pc, vm)
        }
    };
}

macro_rules! def_arith_rk {
    ($name:ident, |$x:ident, $y:ident| $int:expr, $op:tt) => {
        fn $name(
            regs: &mut [Value; 256],
            code: &[u32],
            pc: usize,
            i: u32,
            vm: &mut FastVm<'_, '_, '_>,
        ) {
            let a = ((i >> 7) & 0xff) as usize;
            let b = ((i >> 16) & 0xff) as usize;
            let c = (i >> 24) as usize;
            let next_pc = if let Some(&v2) = vm.s.k.get(c) {
                match (v2, regs[b]) {
                    (Value::Integer($y), Value::Integer($x)) => {
                        regs[a] = $int;
                        pc + 1
                    }
                    (Value::Float($y), Value::Float($x)) => {
                        regs[a] = Value::Float($x $op $y);
                        pc + 1
                    }
                    (Value::Float($y), Value::Integer($x)) => {
                        regs[a] = Value::Float($x as f64 $op $y);
                        pc + 1
                    }
                    (Value::Integer($y), Value::Float($x)) => {
                        regs[a] = Value::Float($x $op $y as f64);
                        pc + 1
                    }
                    _ => pc,
                }
            } else {
                pc
            };
            dispatch(regs, code, next_pc, vm)
        }
    };
}

def_arith_rr!(op_add, |x, y| Value::Integer(x.wrapping_add(y)), +);
def_arith_rr!(op_sub, |x, y| Value::Integer(x.wrapping_sub(y)), -);
def_arith_rr!(op_mul, |x, y| Value::Integer(x.wrapping_mul(y)), *);
def_arith_rr!(op_div, |x, y| Value::Float(x as f64 / y as f64), /);
def_arith_rk!(op_addk, |x, y| Value::Integer(x.wrapping_add(y)), +);
def_arith_rk!(op_subk, |x, y| Value::Integer(x.wrapping_sub(y)), -);
def_arith_rk!(op_mulk, |x, y| Value::Integer(x.wrapping_mul(y)), *);
def_arith_rk!(op_divk, |x, y| Value::Float(x as f64 / y as f64), /);

fn op_idiv(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let next_pc = match (regs[b], regs[c]) {
        (Value::Integer(x), Value::Integer(y)) => {
            let Some(r) = idiv(x, y) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            regs[a] = Value::Integer(r);
            pc + 1
        }
        (Value::Float(x), Value::Float(y)) => {
            regs[a] = Value::Float(floor(x / y));
            pc + 1
        }
        (Value::Integer(x), Value::Float(y)) => {
            regs[a] = Value::Float(floor(x as f64 / y));
            pc + 1
        }
        (Value::Float(x), Value::Integer(y)) => {
            regs[a] = Value::Float(floor(x / y as f64));
            pc + 1
        }
        _ => pc,
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_idivk(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let Some(&v2) = vm.s.k.get(c) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let next_pc = match (v2, regs[b]) {
        (Value::Integer(y), Value::Integer(x)) => {
            let Some(r) = idiv(x, y) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            regs[a] = Value::Integer(r);
            pc + 1
        }
        (Value::Float(y), Value::Float(x)) => {
            regs[a] = Value::Float(floor(x / y));
            pc + 1
        }
        (Value::Float(y), Value::Integer(x)) => {
            regs[a] = Value::Float(floor(x as f64 / y));
            pc + 1
        }
        (Value::Integer(y), Value::Float(x)) => {
            regs[a] = Value::Float(floor(x / y as f64));
            pc + 1
        }
        _ => pc,
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_mod(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
        let Some(r) = imod(x, y) else {
            return bail(vm, pc, FastExit::SlowOp(i));
        };
        regs[a] = Value::Integer(r);
        return dispatch(regs, code, pc + 1, vm);
    }
    op_mod_float(regs, code, pc, i, vm)
}

/// The float cases of [`op_mod`], out of line like [`op_modk_float`].
#[inline(never)]
fn op_mod_float(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let next_pc = match (regs[b], regs[c]) {
        (Value::Float(x), Value::Float(y)) => {
            regs[a] = Value::Float(fmod(x, y));
            pc + 1
        }
        (Value::Integer(x), Value::Float(y)) => {
            regs[a] = Value::Float(fmod(x as f64, y));
            pc + 1
        }
        (Value::Float(x), Value::Integer(y)) => {
            regs[a] = Value::Float(fmod(x, y as f64));
            pc + 1
        }
        _ => pc,
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_modk(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let Some(&v2) = vm.s.k.get(c) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if let (Value::Integer(y), Value::Integer(x)) = (v2, regs[b]) {
        let Some(r) = imod(x, y) else {
            return bail(vm, pc, FastExit::SlowOp(i));
        };
        regs[a] = Value::Integer(r);
        return dispatch(regs, code, pc + 1, vm);
    }
    op_modk_float(regs, code, pc, i, vm)
}

/// The float cases of [`op_modk`]. `fmod` is a call, and with it inline
/// every integer `OP_MODK` saved and restored the callee-saved registers
/// (#152). Same signature as a handler, so both calls stay tail calls.
#[inline(never)]
fn op_modk_float(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    let Some(&v2) = vm.s.k.get(c) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let next_pc = match (v2, regs[b]) {
        (Value::Float(y), Value::Float(x)) => {
            regs[a] = Value::Float(fmod(x, y));
            pc + 1
        }
        (Value::Float(y), Value::Integer(x)) => {
            regs[a] = Value::Float(fmod(x as f64, y));
            pc + 1
        }
        (Value::Integer(y), Value::Float(x)) => {
            regs[a] = Value::Float(fmod(x, y as f64));
            pc + 1
        }
        _ => pc,
    };
    dispatch(regs, code, next_pc, vm)
}

macro_rules! def_bitwise_rr {
    ($name:ident, |$x:ident, $y:ident| $body:expr) => {
        fn $name(
            regs: &mut [Value; 256],
            code: &[u32],
            pc: usize,
            i: u32,
            vm: &mut FastVm<'_, '_, '_>,
        ) {
            let a = ((i >> 7) & 0xff) as usize;
            let b = ((i >> 16) & 0xff) as usize;
            let c = (i >> 24) as usize;
            let next_pc = if let (Value::Integer($x), Value::Integer($y)) = (regs[b], regs[c]) {
                regs[a] = Value::Integer($body);
                pc + 1
            } else if let Some(($x, $y)) = int_operands(regs[b], regs[c]) {
                regs[a] = Value::Integer($body);
                pc + 1
            } else {
                pc
            };
            dispatch(regs, code, next_pc, vm)
        }
    };
}

macro_rules! def_bitwise_rk {
    ($name:ident, |$x:ident, $y:ident| $body:expr) => {
        fn $name(
            regs: &mut [Value; 256],
            code: &[u32],
            pc: usize,
            i: u32,
            vm: &mut FastVm<'_, '_, '_>,
        ) {
            let a = ((i >> 7) & 0xff) as usize;
            let b = ((i >> 16) & 0xff) as usize;
            let c = (i >> 24) as usize;
            let next_pc = if let Some(&kc) = vm.s.k.get(c) {
                if let (Value::Integer($x), Value::Integer($y)) = (regs[b], kc) {
                    regs[a] = Value::Integer($body);
                    pc + 1
                } else if let Some(($x, $y)) = int_operands(regs[b], kc) {
                    regs[a] = Value::Integer($body);
                    pc + 1
                } else {
                    pc
                }
            } else {
                pc
            };
            dispatch(regs, code, next_pc, vm)
        }
    };
}

def_bitwise_rr!(op_band, |x, y| x & y);
def_bitwise_rr!(op_bor, |x, y| x | y);
def_bitwise_rr!(op_bxor, |x, y| x ^ y);
def_bitwise_rr!(op_shl, |x, y| shiftl(x, y));
def_bitwise_rr!(op_shr, |x, y| shiftl(x, y.wrapping_neg()));
def_bitwise_rk!(op_bandk, |x, y| x & y);
def_bitwise_rk!(op_bork, |x, y| x | y);
def_bitwise_rk!(op_bxork, |x, y| x ^ y);

fn op_shli(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let next_pc = if let Some(x) = to_integer_ns(regs[b]) {
        regs[a] = Value::Integer(shiftl(i64::from(arg_sc(i)), x));
        pc + 1
    } else {
        pc
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_shri(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let next_pc = if let Some(x) = to_integer_ns(regs[b]) {
        regs[a] = Value::Integer(shiftl(x, -i64::from(arg_sc(i))));
        pc + 1
    } else {
        pc
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_not(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    regs[a] = Value::Boolean(is_false(regs[b]));
    dispatch(regs, code, pc, vm)
}

fn op_unm(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    match regs[b] {
        Value::Integer(x) => regs[a] = Value::Integer(x.wrapping_neg()),
        Value::Float(x) => regs[a] = Value::Float(-x),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    }
    dispatch(regs, code, pc, vm)
}

fn op_bnot(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let Some(x) = to_integer_ns(regs[b]) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    regs[a] = Value::Integer(!x);
    dispatch(regs, code, pc, vm)
}

fn op_len(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    // Strings and a table without metatable whose border is at its length
    // hint inline; border searches and the rest out of line (#156).
    let b = ((i >> 16) & 0xff) as usize;
    let len = match regs[b] {
        Value::Table(h) => match vm.s.heap.get(h) {
            Ok(t) if t.metatable().is_none() => t.len_at_hint(),
            _ => None,
        },
        Value::String(s) => vm.s.heap.get(s).ok().map(|s| s.len() as i64),
        _ => None,
    };
    if let Some(len) = len {
        regs[((i >> 7) & 0xff) as usize] = Value::Integer(len);
        return dispatch(regs, code, pc, vm);
    }
    op_len_rest(regs, code, pc, i, vm)
}

/// [`op_len`] past the length-hint case (#156).
#[inline(never)]
fn op_len_rest(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    match regs[b] {
        Value::String(s) => match vm.s.heap.get(s) {
            Ok(s) => {
                regs[a] = Value::Integer(s.len() as i64);
                dispatch(regs, code, pc, vm)
            }
            Err(_) => bail(vm, pc, FastExit::Stale),
        },
        Value::Table(h) => match vm.s.heap.get(h) {
            Ok(t) if t.metatable().is_none() => match vm.s.heap.table_len(h) {
                Ok(len) => {
                    regs[a] = Value::Integer(len);
                    dispatch(regs, code, pc, vm)
                }
                Err(_) => bail(vm, pc, FastExit::Stale),
            },
            Ok(_) => bail(vm, pc, FastExit::SlowOp(i)),
            Err(_) => bail(vm, pc, FastExit::Stale),
        },
        _ => bail(vm, pc, FastExit::SlowOp(i)),
    }
}

#[inline(always)]
fn cond_dispatch(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
    cond: bool,
) {
    let next_pc = if cond != ((i & (1 << 15)) != 0) {
        pc + 1
    } else {
        let Some(&ni) = code.get(pc) else {
            vm.s.exit = FastExit::Stale;
            return;
        };
        let sj = arg_sj(ni);
        let dst = pc.wrapping_add_signed(sj as isize + 1);
        if sj < 0 && vm.s.backedge_trap.load(Ordering::Relaxed) {
            #[cfg(feature = "jit")]
            return op_jmp_trap(regs, code, dst, ni, vm);
            #[cfg(not(feature = "jit"))]
            return bail_trap(regs, code, dst, ni, vm);
        }
        dst
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_jmp(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let sj = arg_sj(i);
    let next_pc = pc.wrapping_add_signed(sj as isize);
    if sj < 0 && vm.s.backedge_trap.load(Ordering::Relaxed) {
        #[cfg(feature = "jit")]
        return op_jmp_trap(regs, code, next_pc, i, vm);
        #[cfg(not(feature = "jit"))]
        return bail_trap(regs, code, next_pc, i, vm);
    }
    dispatch(regs, code, next_pc, vm)
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn backedge_slow_inner<const KIND: u8>(
    regs: &mut [Value; 256],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) -> u64 {
    let kind = super::hotloop::BackedgeKind::from_u8(KIND);
    let s = &mut *vm.s;
    let env = super::hotloop::BackedgeEnv {
        cl: s.cl,
        uv0: s.uv0,
        uv1: s.uv1,
        thread_ref: s.ctx.thread_ref,
        below: vm.below,
    };
    super::hotloop::on_backedge_with_env(
        s.cur_data,
        super::hotloop::pack_kind_instr(kind, i),
        next_pc,
        regs,
        s.heap,
        s.ctx.interrupt,
        Some(&env),
    )
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn op_backedge_slow<const KIND: u8>(
    regs: &mut [Value; 256],
    code: &[u32],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let packed = backedge_slow_inner::<KIND>(regs, next_pc, i, vm);
    if super::hotloop::unpack_silence(packed) {
        let s = &mut *vm.s;
        s.backedge_trap = s.ctx.interrupt;
    }
    let dst = match super::hotloop::unpack_outcome(packed) {
        super::hotloop::ExecOutcome::Continue | super::hotloop::ExecOutcome::Reject => next_pc,
        super::hotloop::ExecOutcome::JumpTo(target) => target,
    };
    if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
        return bail(vm, dst, FastExit::Trap);
    }
    dispatch(regs, code, dst, vm)
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn op_jmp_trap(
    regs: &mut [Value; 256],
    code: &[u32],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
        return bail(vm, next_pc, FastExit::Trap);
    }
    if vm
        .s
        .cur_data
        .hotloops
        .check_negative_skip(next_pc, super::hotloop::BackedgeKind::Jump)
        != 0
    {
        if vm.s.cur_data.hotloops.is_quiet() {
            let s = &mut *vm.s;
            s.backedge_trap = s.ctx.interrupt;
        }
        return dispatch(regs, code, next_pc, vm);
    }
    op_backedge_slow::<{ super::hotloop::BackedgeKind::Jump as u8 }>(regs, code, next_pc, i, vm)
}

fn op_test(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let cond = !is_false(regs[((i >> 7) & 0xff) as usize]);
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_testset(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let rb = regs[b];
    let cond = !is_false(rb);
    if cond == ((i & (1 << 15)) != 0) {
        regs[a] = rb;
    }
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_eqi(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let im = arg_sb(i);
    let cond = match regs[a] {
        Value::Integer(x) => x == i64::from(im),
        Value::Float(x) => x == f64::from(im),
        _ => false,
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_lti(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let im = arg_sb(i);
    let cond = match regs[a] {
        Value::Integer(x) => x < i64::from(im),
        Value::Float(x) => x < f64::from(im),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_lei(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let im = arg_sb(i);
    let cond = match regs[a] {
        Value::Integer(x) => x <= i64::from(im),
        Value::Float(x) => x <= f64::from(im),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_gti(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let im = arg_sb(i);
    let cond = match regs[a] {
        Value::Integer(x) => x > i64::from(im),
        Value::Float(x) => x > f64::from(im),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_gei(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let im = arg_sb(i);
    let cond = match regs[a] {
        Value::Integer(x) => x >= i64::from(im),
        Value::Float(x) => x >= f64::from(im),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_lt(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let cond = match (regs[a], regs[b]) {
        (Value::Integer(x), Value::Integer(y)) => x < y,
        (Value::Float(x), Value::Float(y)) => x < y,
        (Value::Table(_), Value::Table(_)) => return op_compare_tables(regs, code, pc, i, vm),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_le(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let cond = match (regs[a], regs[b]) {
        (Value::Integer(x), Value::Integer(y)) => x <= y,
        (Value::Float(x), Value::Float(y)) => x <= y,
        (Value::Table(_), Value::Table(_)) => return op_compare_tables(regs, code, pc, i, vm),
        _ => return bail(vm, pc, FastExit::SlowOp(i)),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

fn op_eq(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let cond = match (regs[a], regs[b]) {
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Boolean(x), Value::Boolean(y)) => x == y,
        (Value::Nil, Value::Nil) => true,
        (Value::Table(x), Value::Table(y)) if x == y => true,
        (Value::String(x), Value::String(y)) if x == y => true,
        (Value::Table(_), Value::Table(_)) => return op_compare_tables(regs, code, pc, i, vm),
        (Value::Userdata(_), Value::Userdata(_))
        | (Value::String(_), Value::String(_))
        | (Value::Integer(_), Value::Float(_))
        | (Value::Float(_), Value::Integer(_)) => {
            return bail(vm, pc, FastExit::SlowOp(i));
        }
        (Value::LuaFunction(x), Value::LuaFunction(y)) => x == y,
        (Value::RustFunction(x), Value::RustFunction(y)) => x == y,
        (Value::Thread(x), Value::Thread(y)) => x == y,
        (Value::LightUserdata(x), Value::LightUserdata(y)) => x == y,
        _ => false,
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

/// What the return of a metamethod frame (#150, [`cist::TMRES`]) does to
/// its caller, recorded in the frame's `nres` by [`push_tm_frame`]: store
/// the result in the caller's register (the low byte)...
const TM_FIN_STORE: u32 = 1 << 8;
/// ... or take it as the condition of a comparison whose `k` is the low
/// bit: skip the jump after it when they differ (`luaV_finishOp`).
const TM_FIN_COND: u32 = 2 << 8;

/// The metamethod `event` of table `t`, as `State::get_tm` finds it: the
/// metatable's absent-flags cache for `__index` ..= `__eq`, a raw lookup for
/// the others. `None` for a stale handle.
#[inline(always)]
fn table_tm(
    heap: &Heap,
    fast_fns: &super::FastFns,
    t: Gc<Table>,
    event: TagMethod,
) -> Option<Value> {
    let Some(mt) = heap.get(t).ok()?.metatable() else {
        return Some(Value::Nil);
    };
    let mt = heap.get(mt).ok()?;
    let (name, hash) = fast_fns.tm[event as usize];
    Some(if (event as u8) <= (TagMethod::Eq as u8) {
        mt.fast_tm(name, hash, 1 << (event as u8))
    } else {
        mt.get_short_str(name, hash)
    })
}

/// The metamethod of a binary event on `p1` and `p2`, both tables or a
/// table first (`luaT_trybinTM`'s lookup): `p1`'s, else `p2`'s. `None` when
/// the slow loop must decide (another type first, a stale handle).
#[inline(always)]
fn bin_tm(
    heap: &Heap,
    fast_fns: &super::FastFns,
    p1: Value,
    p2: Value,
    event: TagMethod,
) -> Option<Value> {
    let Value::Table(t1) = p1 else {
        return None;
    };
    let tm = table_tm(heap, fast_fns, t1, event)?;
    if !tm.is_nil() {
        return Some(tm);
    }
    match p2 {
        Value::Table(t2) => table_tm(heap, fast_fns, t2, event),
        _ => None,
    }
}

/// Pushes a frame that runs the Lua metamethod `tm` on `p1` and `p2` for
/// the running frame's instruction, instead of calling it through
/// `State::call` from the slow loop (`luaT_callTMres`, #150). The frame
/// starts at the running frame's top, as `luaT_callTMres` puts it at
/// `L->top`, counts in `n_ccalls` like `luaD_call`, wants one result, and
/// records in `nres` what its return does (`fin`, `TM_FIN_*`). `false`,
/// with nothing changed, when it cannot: `tm` is not a closure of the
/// closure cache or has more than two parameters, the window, the stack or
/// the frame vector has no room, or the C-call limit is near (the slow loop
/// then raises `C stack overflow` at the same depth).
#[inline(always)]
fn push_tm_frame(
    regs: &mut [Value; 256],
    pc: usize,
    vm: &mut FastVm<'_, '_, '_>,
    tm: Value,
    p1: Value,
    p2: Value,
    fin: u32,
) -> bool {
    let Value::LuaFunction(target_cl) = tm else {
        return false;
    };
    let s = &mut *vm.s;
    let cache = s.ctx.closure_cache;
    let Some(cc) = &cache[target_cl.index() as usize & CLOSURE_CACHE_MASK] else {
        return false;
    };
    let len = s.frames.len();
    let Some(&caller) = s.frames.get(s.ci) else {
        return false;
    };
    let func = caller.top;
    let off = func.wrapping_sub(s.base);
    if cc.cl != target_cl
        || cc.numparams > 2
        || off > 256 - 3
        || func + 3 > s.ctx.fast_stack_limit
        || s.ci + 1 != len
        || len >= s.frames.capacity()
        || *s.ctx.n_ccalls + 1 >= s.ctx.fast_fns.max_c_calls
    {
        return false;
    }
    regs[off] = tm;
    regs[off + 1] = p1;
    regs[off + 2] = p2;
    let new_base = func + 1;
    let mut frame = CallInfo::lua(
        func,
        new_base + usize::from(cc.maxstacksize),
        1,
        cist::TMRES,
    );
    frame.nres = fin;
    if len < *s.ctx.tm_floor {
        *s.ctx.tm_floor = len;
    }
    s.frames.push(frame);
    if let Some(cur_frame) = s.frames.get_mut(s.ci) {
        cur_frame.savedpc = pc as u32;
    }
    *s.ctx.n_ccalls += 1;
    *s.top = func + 3;
    s.ci += 1;
    s.base = new_base;
    s.pc = 0;
    s.cl = target_cl;
    s.uv0 = cc.uv0;
    s.uv1 = cc.uv1;
    if cc.proto != s.proto {
        let td: &ProtoData = &cc.data;
        s.proto = cc.proto;
        s.cur_data = td;
        #[cfg(feature = "jit")]
        if td.hotloops.rearms_trap() {
            s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
        }
        s.code = &td.proto.code[..];
        s.k = &td.constants[..];
        s.kh = &td.const_hashes[..];
    }
    true
}

/// `OP_EQ`, `OP_LT` or `OP_LE` of two tables (`luaV_equalobj`,
/// `luaT_callorderTM`): a Lua metamethod runs as a frame of the threaded
/// interpreter (#150). Two different tables without `__eq` are unequal;
/// anything else (no `__lt`/`__le`, a Rust metamethod) takes the slow loop.
#[inline(never)]
fn op_compare_tables(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let (p1, p2) = (regs[a], regs[b]);
    let event = match (i & 0x7f) as u8 {
        op::Eq => TagMethod::Eq,
        op::Lt => TagMethod::Lt,
        _ => TagMethod::Le,
    };
    let Some(tm) = bin_tm(vm.s.heap, vm.s.ctx.fast_fns, p1, p2, event) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if tm.is_nil() && event == TagMethod::Eq {
        return cond_dispatch(regs, code, pc, i, vm, false);
    }
    let k = (i >> 15) & 1;
    if push_tm_frame(regs, pc, vm, tm, p1, p2, TM_FIN_COND | k) {
        return;
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

/// `OP_MMBIN`, `OP_MMBINI` and `OP_MMBINK` with a table first operand
/// (`luaT_trybinTM`): a Lua metamethod runs as a frame of the threaded
/// interpreter whose return stores the result in the arithmetic
/// instruction's register (#150). Anything else takes the slow loop, which
/// raises the errors.
#[inline(never)]
fn op_mmbin(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let flip = (i >> 15) & 1 != 0;
    let p2 = match (i & 0x7f) as u8 {
        op::MmBin => regs[b],
        _ if flip => return bail(vm, pc, FastExit::SlowOp(i)),
        op::MmBinI => Value::Integer(i64::from(arg_sb(i))),
        _ => match vm.s.k.get(b) {
            Some(&kb) => kb,
            None => return bail(vm, pc, FastExit::SlowOp(i)),
        },
    };
    let p1 = regs[a];
    let event = TagMethod::ALL[(i >> 24) as usize % TagMethod::ALL.len()];
    let (Some(&prev), Some(tm)) = (
        code.get(pc.wrapping_sub(2)),
        bin_tm(vm.s.heap, vm.s.ctx.fast_fns, p1, p2, event),
    ) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if push_tm_frame(
        regs,
        pc,
        vm,
        tm,
        p1,
        p2,
        TM_FIN_STORE | ((prev >> 7) & 0xff),
    ) {
        return;
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

/// `OP_RETURN0`/`OP_RETURN1` of a metamethod frame (#150): uncounts it,
/// completes the caller's instruction as the frame's `nres` says
/// (`luaV_finishOp`), and continues the caller.
#[inline(never)]
fn return_tm(regs: &[Value; 256], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let s = &mut *vm.s;
    let Some(&frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let fin = frame.nres;
    if s.ci == 0 || !matches!(fin & !0xff, TM_FIN_STORE | TM_FIN_COND) {
        return bail(vm, pc, FastExit::SlowOp(i));
    }
    let value = if (i & 0x7f) as u8 == op::Return1 {
        regs[((i >> 7) & 0xff) as usize]
    } else {
        Value::Nil
    };
    s.frames.truncate(s.ci);
    if s.ci >= *s.ctx.tm_floor {
        *s.ctx.n_ccalls -= 1;
    }
    *s.top = frame.func;
    let Some(caller) = s.frames.get_mut(s.ci - 1) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if fin & !0xff == TM_FIN_STORE {
        if let Some(dst) = vm.below.get_mut(caller.func + 1 + (fin & 0xff) as usize) {
            *dst = value;
        }
    } else if !matches!(value, Value::Nil | Value::Boolean(false)) != (fin & 1 != 0) {
        caller.savedpc += 1; // the condition failed: skip the jump
    }
    finish_return_switch(vm)
}

fn op_eqk(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let Some(&kb) = vm.s.k.get(b) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    // Numbers, nil, booleans and identical handles inline; two different
    // string handles (a long string compares its contents) and the other
    // types out of line, so the common case saves few registers (#156).
    let cond = match (regs[a], kb) {
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Nil, Value::Nil) => true,
        (Value::Boolean(x), Value::Boolean(y)) => x == y,
        (Value::String(x), Value::String(y)) if x == y => true,
        (Value::Nil | Value::Boolean(_) | Value::Integer(_), Value::String(_))
        | (Value::String(_), Value::Nil | Value::Boolean(_) | Value::Integer(_)) => false,
        _ => return op_eqk_rest(regs, code, pc, i, vm),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

/// [`op_eqk`] for the operand pairs it does not decide inline (#156).
#[inline(never)]
fn op_eqk_rest(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let Some(&kb) = vm.s.k.get(b) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let cond = match vm.s.heap.raw_equal(regs[a], kb) {
        Ok(c) => c,
        Err(_) => return bail(vm, pc, FastExit::Stale),
    };
    cond_dispatch(regs, code, pc, i, vm, cond)
}

/// `OP_FORPREP`: integer numeric `for` loop entry (`forprep` in `lvm.c`).
/// Float loops, float-limit conversions (`forlimit`), zero steps and
/// non-numeric operands bail to `State::op_forprep`.
///
/// With `jit`, `backedge_trap` is already valid by #142's prototype-switch
/// invariant (every prototype with `OP_FORPREP` also polls the trap at its
/// `OP_FORLOOP`, and a sealed loop cannot contain `OP_FORPREP`), so no
/// re-arm is needed here (#145).
fn op_forprep(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    if a <= 253 {
        if let (Value::Integer(init), Value::Integer(limit), Value::Integer(step)) =
            (regs[a], regs[a + 1], regs[a + 2])
        {
            if step != 0 {
                if let Some(count) = for_prep_int(init, limit, step) {
                    regs[a] = Value::Integer(count as i64);
                    regs[a + 1] = Value::Integer(step);
                    regs[a + 2] = Value::Integer(init);
                    return dispatch(regs, code, pc, vm);
                }
                return dispatch(regs, code, pc + (i >> 15) as usize + 1, vm);
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_forloop(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    if a <= 253 {
        if let Value::Integer(count) = regs[a] {
            if let (Value::Integer(step), Value::Integer(idx)) = (regs[a + 1], regs[a + 2]) {
                if count != 0 {
                    regs[a] = Value::Integer((count as u64 - 1) as i64);
                    regs[a + 2] = Value::Integer(idx.wrapping_add(step));
                    let next_pc = pc - (i >> 15) as usize;
                    if vm.s.backedge_trap.load(Ordering::Relaxed) {
                        #[cfg(feature = "jit")]
                        return op_forloop_int_trap(regs, code, next_pc, i, vm);
                        #[cfg(not(feature = "jit"))]
                        return bail_trap(regs, code, next_pc, i, vm);
                    }
                    return dispatch(regs, code, next_pc, vm);
                }
                #[cfg(feature = "jit")]
                {
                    let s = &mut *vm.s;
                    s.backedge_trap = s.cur_data.hotloops.exit_trap_flag(s.ctx.interrupt);
                }
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    op_forloop_float(regs, code, pc, i, vm)
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn op_forloop_int_trap(
    regs: &mut [Value; 256],
    code: &[u32],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
        return bail(vm, next_pc, FastExit::Trap);
    }
    let skip =
        vm.s.cur_data
            .hotloops
            .check_negative_skip(next_pc, super::hotloop::BackedgeKind::ForInt);
    if skip != 0 {
        // A sealed loop (`skip == 2` sets `QUIET_SEALED`) or a quiet prototype
        // the trap reached armed (#142) silences it again.
        if vm.s.cur_data.hotloops.is_quiet() {
            let s = &mut *vm.s;
            s.backedge_trap = s.ctx.interrupt;
        }
        return dispatch(regs, code, next_pc, vm);
    }
    op_backedge_slow::<{ super::hotloop::BackedgeKind::ForInt as u8 }>(regs, code, next_pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_forloop_float(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    if a <= 253 {
        if let (Value::Float(limit), Value::Float(step), Value::Float(idx)) =
            (regs[a], regs[a + 1], regs[a + 2])
        {
            let next = idx + step;
            if if 0.0 < step {
                next <= limit
            } else {
                limit <= next
            } {
                regs[a + 2] = Value::Float(next);
                let next_pc = pc - (i >> 15) as usize;
                if vm.s.backedge_trap.load(Ordering::Relaxed) {
                    #[cfg(feature = "jit")]
                    return op_forloop_float_trap(regs, code, next_pc, i, vm);
                    #[cfg(not(feature = "jit"))]
                    return bail_trap(regs, code, next_pc, i, vm);
                }
                return dispatch(regs, code, next_pc, vm);
            }
            #[cfg(feature = "jit")]
            {
                let s = &mut *vm.s;
                s.backedge_trap = s.cur_data.hotloops.exit_trap_flag(s.ctx.interrupt);
            }
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn op_forloop_float_trap(
    regs: &mut [Value; 256],
    code: &[u32],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
        return bail(vm, next_pc, FastExit::Trap);
    }
    let skip =
        vm.s.cur_data
            .hotloops
            .check_negative_skip(next_pc, super::hotloop::BackedgeKind::ForFloat);
    if skip != 0 {
        // A sealed loop (`skip == 2` sets `in_sealed`) or a quiet prototype
        // the trap reached armed (#142) silences it again.
        if vm.s.cur_data.hotloops.is_quiet() {
            let s = &mut *vm.s;
            s.backedge_trap = s.ctx.interrupt;
        }
        return dispatch(regs, code, next_pc, vm);
    }
    op_backedge_slow::<{ super::hotloop::BackedgeKind::ForFloat as u8 }>(regs, code, next_pc, i, vm)
}

fn op_tforcall(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    if a <= 250 {
        if let Value::RustFunction(rh) = regs[a] {
            regs[a + 5] = regs[a + 3];
            regs[a + 4] = regs[a + 1];
            regs[a + 3] = regs[a];
            return bail(vm, pc, FastExit::TForRustCall(i, rh));
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_tforloop(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    if a <= 252 {
        if !regs[a + 3].is_nil() {
            let next_pc = pc - (i >> 15) as usize;
            if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
                return bail(vm, next_pc, FastExit::Trap);
            }
            #[cfg(feature = "jit")]
            if !vm.s.cur_data.hotloops.skip_tfor(next_pc) {
                return op_tforloop_trap(regs, code, next_pc, i, vm);
            }
            return dispatch(regs, code, next_pc, vm);
        }
        return dispatch(regs, code, pc, vm);
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[cfg(feature = "jit")]
#[cold]
#[inline(never)]
fn op_tforloop_trap(
    regs: &mut [Value; 256],
    code: &[u32],
    next_pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    op_backedge_slow::<{ super::hotloop::BackedgeKind::TFor as u8 }>(regs, code, next_pc, i, vm)
}

fn op_newtable(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let s = &mut *vm.s;
    if s.ctx.no_gc_stress && (i & (1 << 15)) == 0 {
        let mut b = arg_vb(i) as usize;
        let c = arg_vc(i) as usize;
        if b > 0 {
            b = 1 << (b - 1);
        }
        let est = Table::newtable_bytes(c, b);
        // No collection due and room under the memory limit: the slow path's
        // `check_memory`/`check_gc` would both pass (#111).
        if s.heap.debt() > est as i64 && s.heap.has_headroom(est) {
            let t = s.heap.alloc_table(c, b);
            regs[((i >> 7) & 0xff) as usize] = Value::Table(t);
            return dispatch(regs, code, pc + 1, vm); // skip EXTRAARG
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_setlist(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let n = arg_vb(i) as usize;
    // `table_set_list` keeps to the memory limit itself; on `NoMemory` the
    // slow path retries after an emergency collection.
    if n != 0 && (i & (1 << 15)) == 0 {
        let a = ((i >> 7) & 0xff) as usize;
        if a + n < 256 {
            if let Value::Table(h) = regs[a] {
                let last = arg_vc(i) as usize + n;
                if vm
                    .s
                    .heap
                    .table_set_list(h, last, &regs[a + 1..a + 1 + n])
                    .is_ok()
                {
                    return dispatch(regs, code, pc, vm);
                }
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_closure(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let s = &mut *vm.s;
    if s.ctx.no_gc_stress {
        s.f.cl = s.cl;
        s.f.proto = s.proto;
        s.f.uv0 = s.uv0;
        s.f.uv1 = s.uv1;
        if let Some(cl_val) = fast_closure(
            s.heap,
            s.ctx.open_upvals,
            s.ctx.thread_ref,
            s.cur_data,
            s.f,
            s.base,
            i,
        ) {
            regs[((i >> 7) & 0xff) as usize] = cl_val;
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_call(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    if b != 0 {
        match regs[a] {
            Value::LuaFunction(target_cl) => {
                let s = &mut *vm.s;
                if target_cl == s.cl {
                    let ra = s.base + a;
                    let new_base = ra + 1;
                    let narg = b - 1;
                    let arg_top = ra + b;
                    let cur_nfixparams = usize::from(s.cur_data.proto.numparams);
                    let frames = &mut *s.frames;
                    let len = frames.len();
                    if narg >= cur_nfixparams
                        && arg_top <= s.ctx.fast_stack_limit
                        && s.ci < len
                        && len < frames.capacity()
                    {
                        let cur_fsize = usize::from(s.cur_data.proto.maxstacksize);
                        let nresults = (i >> 24) as i32 - 1;
                        frames.push(CallInfo::lua(ra, new_base + cur_fsize, nresults, 0));
                        if let Some(cur_frame) = frames.get_mut(s.ci) {
                            cur_frame.savedpc = pc as u32;
                        }
                        *s.top = arg_top;
                        s.ci += 1;
                        s.base = new_base;
                        s.pc = 0;
                        return;
                    }
                    return bail(vm, pc, FastExit::SlowOp(i));
                }
                return op_call_other(regs, code, pc, i, vm);
            }
            Value::RustFunction(rh) => {
                // A handle compare, so that an ordinary Rust function leaves
                // almost as cheaply as before; built-ins run in place, and
                // `pcall` and `xpcall` push their frames here (#159).
                return match super::execute::fast_fn_of(vm.s.ctx.fast_fns, rh) {
                    None => bail(vm, pc, FastExit::RustCall(i, rh)),
                    #[cfg(feature = "lib-coroutine")]
                    Some(FastFn::CoResume) => bail(vm, pc, FastExit::CoResume(i, rh)),
                    Some(FastFn::PCall) => op_pcall::<false>(regs, code, pc, i, vm),
                    Some(FastFn::XPCall) => op_pcall::<true>(regs, code, pc, i, vm),
                    #[cfg(feature = "lib-coroutine")]
                    Some(FastFn::Yield) => op_yield(regs, code, pc, i, vm),
                    Some(_) => op_call_fast(regs, code, pc, i, vm),
                };
            }
            _ => {}
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

/// `OP_CALL` of a built-in that may run in place
/// ([`call_fast_op`](super::execute::call_fast_op), #149); when its
/// arguments are not the common case, the call leaves for the slow loop.
#[inline(never)]
fn op_call_fast(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let Value::RustFunction(rh) = regs[((i >> 7) & 0xff) as usize] else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let s = &mut *vm.s;
    if let Some(kind) = super::execute::fast_fn_of(s.ctx.fast_fns, rh) {
        if super::execute::call_fast_op(s.heap, s.ctx.fast_fns, kind, regs, i, s.ctx.no_gc_stress) {
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::RustCall(i, rh))
}

/// `OP_CALL` of `pcall` (`XP` false) or `xpcall` (`XP` true) of a Lua
/// closure of the closure cache (#159): pushes the frames that
/// `State::pcall_k` would, without leaving the threaded interpreter. Below,
/// the Rust frame of `pcall` with `true` inserted before the function (for
/// `xpcall`, `f, msgh, true, f, args`, as `luaB_xpcall` arranges them);
/// above it, the function's frame with [`cist::PCALLED`], wanting all
/// results. The call counts in `n_ccalls` as `State::call`'s does, and the
/// message handler becomes `msgh`'s slot, or none for `pcall`. The `pcall`
/// frame keeps in its `savedpc`, `nextraargs` and `nres`, which a Rust
/// frame does not use, the `n_ccalls`, `nny` and `errfunc` that its return
/// ([`return_pcall`], `State::finish_pcall_frame`) or an error
/// (`State::recover_pcall_frame`) restores. Missing arguments become nil.
///
/// It applies only where nothing can yield
/// ([`FastCtx::pcall_nny`]), so these frames never outlive a yield. Anything
/// else (another function, no room in the window, the stack or the frame
/// vector, the C-call limit near, `xpcall` without a function handler)
/// takes the general call, which also reports the errors.
#[inline(never)]
fn op_pcall<const XP: bool>(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let xp = usize::from(XP);
    let Value::RustFunction(rh) = regs[a] else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let s = &mut *vm.s;
    let nny = s.ctx.pcall_nny;
    // `pcall(f, args)` has `b - 2` arguments for `f`, `xpcall(f, msgh, args)`
    // `b - 3`; `true` goes to `true_off`, `f` above it, then the arguments.
    let true_off = a + 1 + 2 * xp;
    let func_off = true_off + 1;
    let first_arg = a + 2 + xp;
    if nny == 0 || b < 2 + xp || func_off >= 256 {
        return bail(vm, pc, FastExit::RustCall(i, rh));
    }
    let nargs = b - 2 - xp;
    let Value::LuaFunction(target_cl) = regs[a + 1] else {
        return bail(vm, pc, FastExit::RustCall(i, rh));
    };
    if XP && !matches!(regs[a + 2], Value::LuaFunction(_) | Value::RustFunction(_)) {
        return bail(vm, pc, FastExit::RustCall(i, rh));
    }
    let cache = s.ctx.closure_cache;
    let callee = match &cache[target_cl.index() as usize & CLOSURE_CACHE_MASK] {
        Some(cc) if cc.cl == target_cl => PcallCallee {
            proto: cc.proto,
            data: &cc.data,
            uv0: cc.uv0,
            uv1: cc.uv1,
            numparams: cc.numparams,
            maxstacksize: cc.maxstacksize,
        },
        // A closure that is not cached runs from its prototype's entry, but
        // every 64th miss of a run takes the general call, which caches the
        // closure on its second miss (`State::call_lua_fresh`): a closure
        // called again and again ends up in the cache, a new one on every
        // call, as `pcall(function() ... end)` makes, does not need to.
        _ => {
            let misses = s.cache_misses;
            s.cache_misses = misses.wrapping_add(1);
            match pcall_callee_by_proto(s.heap, s.ctx.proto_cache, target_cl) {
                Some(callee) if misses & 63 != 63 => callee,
                _ => return bail(vm, pc, FastExit::RustCall(i, rh)),
            }
        }
    };
    let missing = usize::from(callee.numparams).saturating_sub(nargs);
    let arg_top_off = func_off + 1 + nargs + missing;
    let len = s.frames.len();
    if arg_top_off > 256
        || s.base + arg_top_off > s.ctx.fast_stack_limit
        || s.ci + 1 != len
        || len + 2 > s.frames.capacity()
        || *s.ctx.n_ccalls + 1 >= s.ctx.fast_fns.max_c_calls
    {
        return bail(vm, pc, FastExit::RustCall(i, rh));
    }
    // The arguments move up by one slot, two for `xpcall`; usually there
    // are few, so a loop beats `copy_within`'s `memmove`.
    let mut j = a + b;
    while j > first_arg {
        j -= 1;
        regs[j + 1 + xp] = regs[j];
    }
    regs[func_off] = Value::LuaFunction(target_cl);
    regs[true_off] = Value::Boolean(true);
    regs[func_off + 1 + nargs..arg_top_off].fill(Value::Nil);
    let ra = s.base + a;
    let func = s.base + func_off;
    let new_base = func + 1;
    let mut pframe = CallInfo::rust(
        ra,
        ra + b + super::stack::LUA_MINSTACK,
        (i >> 24) as i32 - 1,
        cist::C,
    );
    pframe.savedpc = *s.ctx.n_ccalls;
    pframe.nextraargs = nny;
    pframe.nres = *s.ctx.errfunc as u32;
    s.frames.push(pframe);
    s.frames.push(CallInfo::lua(
        func,
        new_base + usize::from(callee.maxstacksize),
        -1,
        cist::PCALLED,
    ));
    if let Some(cur_frame) = s.frames.get_mut(s.ci) {
        cur_frame.savedpc = pc as u32;
    }
    *s.ctx.n_ccalls += 1;
    *s.ctx.errfunc = if XP { ra + 2 } else { 0 };
    *s.top = s.base + arg_top_off;
    s.ci += 2;
    s.base = new_base;
    s.pc = 0;
    s.cl = target_cl;
    s.uv0 = callee.uv0;
    s.uv1 = callee.uv1;
    if callee.proto != s.proto {
        let td = callee.data;
        s.proto = callee.proto;
        s.cur_data = td;
        #[cfg(feature = "jit")]
        if td.hotloops.rearms_trap() {
            s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
        }
        s.code = &td.proto.code[..];
        s.k = &td.constants[..];
        s.kh = &td.const_hashes[..];
    }
}

/// `OP_CALL` `i` (`B != 0`) of `coroutine.yield` (#161): where the running
/// coroutine may yield ([`FastCtx::pcall_nny`] is 0) and no frame has a
/// continuation, pushes the frame of the call as
/// [`precall_rust_fast`](super::State::precall_rust_fast) does, records the
/// number of values it yields, as `yield_k` does (`lua_yield`), and leaves
/// with [`FastExit::Yield`], which raises the yield without calling the
/// function. Anything else (the main thread, a yield across a Rust call, a
/// continuation, little stack) takes the general call, which also reports
/// the errors.
#[cfg(feature = "lib-coroutine")]
#[inline(never)]
fn op_yield(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let Value::RustFunction(rh) = regs[a] else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let s = &mut *vm.s;
    let ra = s.base + a;
    let arg_top = ra + b;
    let len = s.frames.len();
    // A Rust frame needs `LUA_MINSTACK` slots above its arguments and the
    // extra ones (`precall_rust_fast`), and the window ends at most at the
    // end of the stack. A suspended coroutine's stack is little more than
    // one window, so `fast_stack_limit`, which keeps room for another one,
    // would refuse most yields.
    if s.ctx.pcall_nny != 0
        || !s.ctx.cont_empty
        || a + b + super::stack::LUA_MINSTACK + super::stack::EXTRA_STACK >= 256
        || s.ci + 1 != len
        || len >= s.frames.capacity()
    {
        return bail(vm, pc, FastExit::RustCall(i, rh));
    }
    let mut yframe = CallInfo::rust(ra, arg_top, (i >> 24) as i32 - 1, cist::C);
    yframe.nres = (b - 1) as u32;
    s.frames.push(yframe);
    if let Some(cur_frame) = s.frames.get_mut(s.ci) {
        cur_frame.savedpc = pc as u32;
    }
    *s.top = arg_top;
    bail(vm, pc, FastExit::Yield((b - 1) as u32));
}

#[inline(never)]
fn op_call_other(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    if let Value::LuaFunction(target_cl) = regs[a] {
        let s = &mut *vm.s;
        let cidx = target_cl.index() as usize & CLOSURE_CACHE_MASK;
        if let Some(cc) = &s.ctx.closure_cache[cidx] {
            let ra = s.base + a;
            let arg_top = ra + b;
            let frames = &mut *s.frames;
            let len = frames.len();
            if cc.cl == target_cl
                && b > usize::from(cc.numparams)
                && arg_top <= s.ctx.fast_stack_limit
                && s.ci < len
                && len < frames.capacity()
            {
                let new_base = ra + 1;
                let nresults = (i >> 24) as i32 - 1;
                frames.push(CallInfo::lua(
                    ra,
                    new_base + usize::from(cc.maxstacksize),
                    nresults,
                    0,
                ));
                if let Some(cur_frame) = frames.get_mut(s.ci) {
                    cur_frame.savedpc = pc as u32;
                }
                *s.top = arg_top;
                s.ci += 1;
                s.base = new_base;
                s.pc = 0;
                s.cl = target_cl;
                s.uv0 = cc.uv0;
                s.uv1 = cc.uv1;
                if cc.proto != s.proto {
                    let td: &ProtoData = &cc.data;
                    s.proto = cc.proto;
                    s.cur_data = td;
                    #[cfg(feature = "jit")]
                    if td.hotloops.rearms_trap() {
                        s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
                    }
                    s.code = &td.proto.code[..];
                    s.k = &td.constants[..];
                    s.kh = &td.const_hashes[..];
                }
                return;
            }
        }
        return op_call_other_miss(regs, pc, i, vm, target_cl);
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[inline(never)]
fn op_call_other_miss(
    _regs: &mut [Value; 256],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
    target_cl: Gc<LuaFunction>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let s = &mut *vm.s;
    let misses = s.cache_misses;
    s.cache_misses = misses.wrapping_add(1);
    if (misses & 63) == 63 {
        return bail(vm, pc, FastExit::SlowOp(i));
    }
    if let Ok(lf) = s.heap.get(target_cl) {
        let target_proto = lf.proto;
        let (u0, u1) = lf.upvals.first_two();
        let td: Option<&ProtoData> = if target_proto == s.proto {
            Some(s.cur_data)
        } else {
            let pidx = target_proto.index() as usize & PROTO_CACHE_MASK;
            match &s.ctx.proto_cache[pidx] {
                Some((cp, td)) if *cp == target_proto => Some(td),
                _ => None,
            }
        };
        if let Some(td) = td {
            let ra = s.base + a;
            let new_base = ra + 1;
            let narg = b - 1;
            let arg_top = ra + b;
            let fsize = usize::from(td.proto.maxstacksize);
            let nfixparams = usize::from(td.proto.numparams);
            if narg >= nfixparams
                && arg_top <= s.ctx.fast_stack_limit
                && s.ci < s.frames.len()
                && s.frames.len() < s.frames.capacity()
            {
                let nresults = (i >> 24) as i32 - 1;
                s.frames
                    .push(CallInfo::lua(ra, new_base + fsize, nresults, 0));
                if let Some(cur_frame) = s.frames.get_mut(s.ci) {
                    cur_frame.savedpc = pc as u32;
                }
                *s.top = arg_top;
                s.ci += 1;
                s.base = new_base;
                s.pc = 0;
                s.cl = target_cl;
                s.uv0 = u0;
                s.uv1 = u1;
                if target_proto != s.proto {
                    s.proto = target_proto;
                    s.cur_data = td;
                    #[cfg(feature = "jit")]
                    if td.hotloops.rearms_trap() {
                        s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
                    }
                    s.code = &td.proto.code[..];
                    s.k = &td.constants[..];
                    s.kh = &td.const_hashes[..];
                }
                return;
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

fn op_tailcall(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b_raw = ((i >> 16) & 0xff) as usize;
    let s = &mut *vm.s;
    if (i >> 24) == 0 && (i & (1 << 15)) == 0 && s.ctx.tbc_empty && s.base <= s.ctx.fast_stack_limit
    {
        let a = ((i >> 7) & 0xff) as usize;
        let b = if b_raw == 0 {
            s.top.saturating_sub(s.base + a)
        } else {
            b_raw
        };
        if b != 0 && b <= 3 && a + b <= 256 {
            if let Value::LuaFunction(target_cl) = regs[a] {
                let cidx = target_cl.index() as usize & CLOSURE_CACHE_MASK;
                if let Some(cc) = &s.ctx.closure_cache[cidx] {
                    let narg = b - 1;
                    if cc.cl == target_cl && narg >= usize::from(cc.numparams) {
                        let Some(frame) = s.frames.get_mut(s.ci) else {
                            return bail(vm, pc, FastExit::SlowOp(i));
                        };
                        let func = frame.func;
                        let Some(dst) = vm.below.get_mut(func) else {
                            return bail(vm, pc, FastExit::SlowOp(i));
                        };
                        *dst = regs[a];
                        if narg == 1 {
                            regs[0] = regs[(a + 1) & 0xff];
                        } else if narg == 2 {
                            let v0 = regs[(a + 1) & 0xff];
                            let v1 = regs[(a + 2) & 0xff];
                            regs[0] = v0;
                            regs[1] = v1;
                        }
                        frame.top = s.base + usize::from(cc.maxstacksize);
                        frame.savedpc = 0;
                        frame.nextraargs = 0;
                        frame.status |= cist::TAIL;
                        *s.top = func + b;
                        s.cl = target_cl;
                        s.uv0 = cc.uv0;
                        s.uv1 = cc.uv1;
                        let new_code = if cc.proto != s.proto {
                            let td: &ProtoData = &cc.data;
                            // The tail-called function returns to
                            // this frame's caller, so it needs the
                            // trap as a return from here sets it.
                            #[cfg(feature = "jit")]
                            if td.hotloops.rearms_trap() || s.cur_data.hotloops.rearms_trap() {
                                s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
                            }
                            s.proto = cc.proto;
                            s.cur_data = td;
                            s.code = &td.proto.code[..];
                            s.k = &td.constants[..];
                            s.kh = &td.const_hashes[..];
                            s.code
                        } else {
                            code
                        };
                        if s.ctx.interrupt.load(Ordering::Relaxed) {
                            return bail(vm, 0, FastExit::Trap);
                        }
                        return dispatch(regs, new_code, 0, vm);
                    }
                }
            }
        }
    }
    op_tailcall_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_tailcall_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b_raw = ((i >> 16) & 0xff) as usize;
    let s = &mut *vm.s;
    if (i >> 24) == 0 && (i & (1 << 15)) == 0 && s.ctx.tbc_empty && s.base <= s.ctx.fast_stack_limit
    {
        let a = ((i >> 7) & 0xff) as usize;
        let b = if b_raw == 0 {
            s.top.saturating_sub(s.base + a)
        } else {
            b_raw
        };
        if b != 0 && a + b <= 256 {
            match regs[a] {
                Value::LuaFunction(target_cl) => {
                    let narg = b - 1;
                    if target_cl != s.cl {
                        let misses = s.cache_misses;
                        s.cache_misses = misses.wrapping_add(1);
                        if (misses & 63) == 63 {
                            return bail(vm, pc, FastExit::SlowOp(i));
                        }
                    }
                    let switched = if target_cl == s.cl {
                        Some((s.proto, s.cur_data, s.uv0, s.uv1))
                    } else if let Ok(lf) = s.heap.get(target_cl) {
                        let target_proto = lf.proto;
                        let (u0, u1) = lf.upvals.first_two();
                        if target_proto == s.proto {
                            Some((target_proto, s.cur_data, u0, u1))
                        } else {
                            let pidx = target_proto.index() as usize & PROTO_CACHE_MASK;
                            match &s.ctx.proto_cache[pidx] {
                                Some((cp, td)) if *cp == target_proto => {
                                    Some((target_proto, td.as_ref(), u0, u1))
                                }
                                _ => None,
                            }
                        }
                    } else {
                        None
                    };
                    if let Some((target_proto, td, u0, u1)) = switched {
                        let fsize = usize::from(td.proto.maxstacksize);
                        let nfixparams = usize::from(td.proto.numparams);
                        if narg >= nfixparams {
                            let Some(frame) = s.frames.get_mut(s.ci) else {
                                return bail(vm, pc, FastExit::SlowOp(i));
                            };
                            let func = frame.func;
                            if let Some(dst) = vm.below.get_mut(func) {
                                *dst = regs[a];
                            } else {
                                return bail(vm, pc, FastExit::SlowOp(i));
                            }
                            if narg == 1 {
                                regs[0] = regs[a + 1];
                            } else if narg == 2 {
                                let v0 = regs[a + 1];
                                let v1 = regs[a + 2];
                                regs[0] = v0;
                                regs[1] = v1;
                            } else if narg > 2 {
                                regs.copy_within(a + 1..a + b, 0);
                            }
                            frame.top = s.base + fsize;
                            frame.savedpc = 0;
                            frame.nextraargs = 0;
                            frame.status |= cist::TAIL;
                            *s.top = func + b;
                            let new_code = if target_cl != s.cl {
                                s.cl = target_cl;
                                s.uv0 = u0;
                                s.uv1 = u1;
                                if target_proto != s.proto {
                                    #[cfg(feature = "jit")]
                                    if td.hotloops.rearms_trap()
                                        || s.cur_data.hotloops.rearms_trap()
                                    {
                                        s.backedge_trap = td.hotloops.trap_flag(s.ctx.interrupt);
                                    }
                                    s.proto = target_proto;
                                    s.cur_data = td;
                                    s.code = &td.proto.code[..];
                                    s.k = &td.constants[..];
                                    s.kh = &td.const_hashes[..];
                                    s.code
                                } else {
                                    code
                                }
                            } else {
                                code
                            };
                            if s.ctx.interrupt.load(Ordering::Relaxed) {
                                return bail(vm, 0, FastExit::Trap);
                            }
                            return dispatch(regs, new_code, 0, vm);
                        }
                    }
                }
                Value::RustFunction(rh) if b_raw != 0 && s.ctx.cont_empty => {
                    // A built-in that runs in place (#149, `return
                    // setmetatable(o, mt)`) returns its result as
                    // `OP_RETURN1` would (#150). The slow loop runs that
                    // instruction itself if `op_return1` bails.
                    if let Some(kind) = super::execute::fast_fn_of(s.ctx.fast_fns, rh) {
                        let args = &regs[a + 1..a + b];
                        let names = &s.ctx.fast_fns.type_names;
                        if let Some(v) =
                            super::execute::call_fast(s.heap, names, kind, args, s.ctx.no_gc_stress)
                        {
                            regs[a] = v;
                            let ret = u32::from(op::Return1) | ((a as u32) << 7);
                            return op_return1(regs, code, pc, ret, vm);
                        }
                    }
                    return bail(vm, pc, FastExit::TailRustCall(i));
                }
                _ => {}
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

#[inline(always)]
fn finish_return_switch(vm: &mut FastVm<'_, '_, '_>) {
    let s = &mut *vm.s;
    s.ci -= 1;
    let Some(&caller) = s.frames.get(s.ci) else {
        s.exit = FastExit::ReloadFrame;
        return;
    };
    let caller_func = caller.func;
    let caller_pc = caller.savedpc as usize;
    let Some(&caller_val) = vm.below.get(caller_func) else {
        s.f.ci = s.ci;
        s.f.base = caller_func + 1;
        s.f.pc = caller_pc;
        s.exit = FastExit::ReloadFrame;
        return;
    };
    if let Value::LuaFunction(caller_cl) = caller_val {
        if caller_cl == s.cl {
            s.base = caller_func + 1;
            s.pc = caller_pc;
            return;
        }
        return finish_return_other_caller(vm, caller_func, caller_pc, caller_cl);
    }
    s.f.ci = s.ci;
    s.f.base = caller_func + 1;
    s.f.pc = caller_pc;
    s.exit = FastExit::ReloadFrame;
}

#[inline(never)]
fn finish_return_other_caller(
    vm: &mut FastVm<'_, '_, '_>,
    caller_func: usize,
    caller_pc: usize,
    caller_cl: Gc<LuaFunction>,
) {
    let s = &mut *vm.s;
    let cidx = caller_cl.index() as usize & CLOSURE_CACHE_MASK;
    if let Some(cc) = &s.ctx.closure_cache[cidx] {
        if cc.cl == caller_cl {
            s.base = caller_func + 1;
            s.pc = caller_pc;
            s.cl = caller_cl;
            s.uv0 = cc.uv0;
            s.uv1 = cc.uv1;
            if cc.proto != s.proto {
                let cdata: &ProtoData = &cc.data;
                s.proto = cc.proto;
                // A returning function without trap-polled backedges
                // leaves the trap as it is: what this caller needs, or
                // `HOTLOOP_WATCH` (`ProtoLoopCache::rearms_trap`, #142).
                #[cfg(feature = "jit")]
                if s.cur_data.hotloops.rearms_trap() {
                    s.backedge_trap = cdata.hotloops.trap_flag(s.ctx.interrupt);
                }
                s.cur_data = cdata;
                s.code = &cdata.proto.code[..];
                s.k = &cdata.constants[..];
                s.kh = &cdata.const_hashes[..];
            }
            return;
        }
    }
    finish_return_miss(vm, caller_func, caller_pc, caller_cl)
}

#[cold]
#[inline(never)]
fn finish_return_miss(
    vm: &mut FastVm<'_, '_, '_>,
    caller_func: usize,
    caller_pc: usize,
    caller_cl: Gc<LuaFunction>,
) {
    let s = &mut *vm.s;
    let misses = s.cache_misses;
    s.cache_misses = misses.wrapping_add(1);
    if (misses & 63) != 63 {
        if let Ok(lf) = s.heap.get(caller_cl) {
            let caller_proto = lf.proto;
            let (u0, u1) = lf.upvals.first_two();
            if caller_proto == s.proto {
                s.base = caller_func + 1;
                s.pc = caller_pc;
                s.cl = caller_cl;
                s.uv0 = u0;
                s.uv1 = u1;
                return;
            }
            let pidx = caller_proto.index() as usize & PROTO_CACHE_MASK;
            if let Some((cp, cdata)) = &s.ctx.proto_cache[pidx] {
                if *cp == caller_proto {
                    s.base = caller_func + 1;
                    s.pc = caller_pc;
                    s.cl = caller_cl;
                    s.proto = caller_proto;
                    s.uv0 = u0;
                    s.uv1 = u1;
                    // A returning function without trap-polled backedges
                    // leaves the trap as it is: what this caller needs, or
                    // `HOTLOOP_WATCH` (`ProtoLoopCache::rearms_trap`, #142).
                    #[cfg(feature = "jit")]
                    if s.cur_data.hotloops.rearms_trap() {
                        s.backedge_trap = cdata.hotloops.trap_flag(s.ctx.interrupt);
                    }
                    s.cur_data = cdata;
                    s.code = &cdata.proto.code[..];
                    s.k = &cdata.constants[..];
                    s.kh = &cdata.const_hashes[..];
                    return;
                }
            }
        }
    }
    s.f.ci = s.ci;
    s.f.base = caller_func + 1;
    s.f.pc = caller_pc;
    s.exit = FastExit::ReloadFrame;
}

/// The function a protected call of [`op_pcall`] runs (#159).
struct PcallCallee<'b> {
    proto: Gc<LuaProto>,
    data: &'b ProtoData,
    uv0: Option<Gc<Upvalue>>,
    uv1: Option<Gc<Upvalue>>,
    numparams: u8,
    maxstacksize: u8,
}

/// [`PcallCallee`] for a closure that is not in the closure cache, from its
/// prototype's entry in the prototype cache: a new closure of a function
/// that ran before. `None` for a prototype that is not cached or a stale
/// handle.
#[inline(never)]
fn pcall_callee_by_proto<'b>(
    heap: &Heap,
    proto_cache: &'b [Option<super::execute::CachedProto>; super::execute::PROTO_CACHE_SIZE],
    target: Gc<LuaFunction>,
) -> Option<PcallCallee<'b>> {
    let lf = heap.get(target).ok()?;
    let proto = lf.proto;
    let (uv0, uv1) = lf.upvals.first_two();
    match &proto_cache[proto.index() as usize & PROTO_CACHE_MASK] {
        Some((cp, data)) if *cp == proto => Some(PcallCallee {
            proto,
            data,
            uv0,
            uv1,
            numparams: data.proto.numparams,
            maxstacksize: data.proto.maxstacksize,
        }),
        _ => None,
    }
}

fn op_return1(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let s = &mut *vm.s;
    let Some(&frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if frame.status & (cist::FRESH | cist::TMRES | cist::PCALLED) != 0 || !s.ctx.cont_empty {
        return return_fresh_or_bail(regs, pc, i, vm);
    }
    let func = frame.func;
    let nres = frame.nresults;
    s.frames.truncate(s.ci);
    let val = regs[((i >> 7) & 0xff) as usize];
    if nres == 1 {
        if let Some(dst) = vm.below.get_mut(func) {
            *dst = val;
            *s.top = func + 1;
        }
    } else if nres == 0 {
        *s.top = func;
    } else {
        if let Some(dst) = vm.below.get_mut(func) {
            *dst = val;
        }
        if nres < 0 {
            *s.top = func + 1;
        } else {
            let fill_n = (nres as usize) - 1;
            if fill_n <= 256 {
                regs[..fill_n].fill(Value::Nil);
            }
            *s.top = func + nres as usize;
        }
    }
    finish_return_switch(vm)
}

/// `OP_RETURN0`/`OP_RETURN1` of a frame that
/// [`State::call`](super::State::call) started, or with pending
/// continuations. A fresh frame with at most one wanted result returns here
/// and ends the threaded VM with [`FastExit::FreshReturn`], so `execute`
/// returns at once instead of redoing the return in the slow loop (#111): a
/// Lua function called from Rust, like a `table.sort` comparator, returns
/// this way on every call. Everything else goes to the slow loop. Out of
/// line so the Lua-to-Lua return paths keep their 2.0.1 code.
/// The other returns that reach [`return_fresh_or_bail`]: a metamethod frame
/// (#150) completes its caller's instruction, a protected call's frame
/// (#159) finishes the `pcall`, anything else takes the slow loop. Out of
/// line so the fresh return keeps its registers.
#[inline(never)]
fn return_tm_or_bail(regs: &[Value; 256], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let s = &*vm.s;
    let status = s.frames.get(s.ci).map_or(0, |f| f.status);
    if s.ctx.cont_empty {
        if status & cist::TMRES != 0 {
            return return_tm(regs, pc, i, vm);
        }
        if status & cist::PCALLED != 0 {
            return return_pcall(regs, pc, i, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
}

/// `OP_RETURN0`/`OP_RETURN1` of a protected call's frame (#159,
/// [`cist::PCALLED`]): `pcall` returns `true` and the result to its caller
/// (`finishpcall`, `luaD_poscall`), with the `n_ccalls` and `errfunc` its
/// frame kept restored, and the caller continues. A caller that wants so
/// many results that they reach the returning frame's registers takes the
/// slow loop, which finishes the `pcall` frame with `State::finish_pcall_frame`.
#[inline(never)]
fn return_pcall(regs: &[Value; 256], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let s = &mut *vm.s;
    let Some(&pframe) = s.frames.get(s.ci.wrapping_sub(1)) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    let one = (i & 0x7f) as u8 == op::Return1;
    let dst = pframe.func;
    let count = match pframe.nresults {
        n if n < 0 => 1 + usize::from(one),
        n => n as usize,
    };
    if s.ci < 2 || dst + count > s.base {
        return bail(vm, pc, FastExit::SlowOp(i));
    }
    if count > 0 {
        let Some(out) = vm.below.get_mut(dst..dst + count) else {
            return bail(vm, pc, FastExit::SlowOp(i));
        };
        out[0] = Value::Boolean(true);
        if let Some((second, rest)) = out[1..].split_first_mut() {
            *second = if one {
                regs[((i >> 7) & 0xff) as usize]
            } else {
                Value::Nil
            };
            rest.fill(Value::Nil);
        }
    }
    *s.top = dst + count;
    s.frames.truncate(s.ci - 1);
    s.ci -= 1;
    *s.ctx.n_ccalls = pframe.savedpc;
    *s.ctx.errfunc = pframe.nres as usize;
    finish_return_switch(vm)
}

#[inline(never)]
fn return_fresh_or_bail(regs: &[Value; 256], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let s = &mut *vm.s;
    let Some(frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if !s.ctx.cont_empty || frame.status & cist::FRESH == 0 || frame.nresults > 1 {
        return return_tm_or_bail(regs, pc, i, vm);
    }
    let (func, nres) = (frame.func, frame.nresults);
    s.frames.truncate(s.ci);
    // `OP_RETURN1` returns its register A, `OP_RETURN0` nothing; the caller
    // wants all results (-1), none, or one (padded with nil).
    let value = ((i & 0x7f) as u8 == op::Return1).then(|| regs[((i >> 7) & 0xff) as usize]);
    match (value, nres) {
        (None, ..=0) | (Some(_), 0) => *s.top = func,
        (value, _) => {
            if let Some(dst) = vm.below.get_mut(func) {
                *dst = value.unwrap_or(Value::Nil);
            }
            *s.top = func + 1;
        }
    }
    s.f.ci = s.ci;
    s.exit = FastExit::FreshReturn;
}

fn op_return0(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let s = &mut *vm.s;
    let Some(&frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if frame.status & (cist::FRESH | cist::TMRES | cist::PCALLED) != 0 || !s.ctx.cont_empty {
        return return_fresh_or_bail(regs, pc, i, vm);
    }
    let func = frame.func;
    let nres = frame.nresults;
    s.frames.truncate(s.ci);
    if nres <= 0 {
        *s.top = func;
    } else {
        if let Some(dst) = vm.below.get_mut(func) {
            *dst = Value::Nil;
        }
        let fill_n = (nres as usize) - 1;
        if fill_n > 0 && fill_n <= 256 {
            regs[..fill_n].fill(Value::Nil);
        }
        *s.top = func + nres as usize;
    }
    finish_return_switch(vm)
}

fn op_return(
    regs: &mut [Value; 256],
    _code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let b_raw = ((i >> 16) & 0xff) as usize;
    let s = &mut *vm.s;
    let Some(&frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if (i >> 24) != 0
        || !s.ctx.tbc_empty
        || (b_raw != 1 && b_raw != 2)
        || frame.status & (cist::FRESH | cist::TMRES | cist::PCALLED) != 0
        || !s.ctx.cont_empty
    {
        return bail(vm, pc, FastExit::SlowOp(i));
    }
    if (i & (1 << 15)) != 0 {
        match fast_close_upvals(s.heap, s.ctx.open_upvals, regs, s.base) {
            Some(true) => {}
            Some(false) => return bail(vm, pc, FastExit::Stale),
            None => return bail(vm, pc, FastExit::SlowOp(i)),
        }
    }
    let func = frame.func;
    let nres = frame.nresults;
    s.frames.truncate(s.ci);
    if b_raw == 2 {
        let val = regs[((i >> 7) & 0xff) as usize];
        if nres == 1 {
            if let Some(dst) = vm.below.get_mut(func) {
                *dst = val;
                *s.top = func + 1;
            }
        } else if nres == 0 {
            *s.top = func;
        } else {
            if let Some(dst) = vm.below.get_mut(func) {
                *dst = val;
            }
            if nres < 0 {
                *s.top = func + 1;
            } else {
                let fill_n = (nres as usize) - 1;
                if fill_n <= 256 {
                    regs[..fill_n].fill(Value::Nil);
                }
                *s.top = func + nres as usize;
            }
        }
    } else if nres <= 0 {
        *s.top = func;
    } else {
        if let Some(dst) = vm.below.get_mut(func) {
            *dst = Value::Nil;
        }
        let fill_n = (nres as usize) - 1;
        if fill_n > 0 && fill_n <= 256 {
            regs[..fill_n].fill(Value::Nil);
        }
        *s.top = func + nres as usize;
    }
    finish_return_switch(vm)
}
