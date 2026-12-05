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
    FastCtx, FastExit, Frame, PROTO_CACHE_MASK, fast_close_upvals, fast_closure, fast_index_chain,
    is_false,
};
use super::meta::int_operands;
use crate::compile::opcodes::{arg_ax, arg_sb, arg_sbx, arg_sc, arg_sj, arg_vb, arg_vc, op};
use crate::heap::Heap;
use crate::number::{floor, fmod, idiv, imod, shiftl};
use crate::table::Table;
use crate::value::{CallInfo, ConstHash, ProtoData, Upvalue, Value, cist};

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
    ctx: &'a mut FastCtx<'b>,
    ci: usize,
    base: usize,
    pc: usize,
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
    t[op::TForCall as usize] = op_tforcall;
    t[op::TForLoop as usize] = op_tforloop;
    t[op::SetList as usize] = op_setlist;
    t[op::Closure as usize] = op_closure;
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
    let cur_data: &ProtoData = init_data;
    let ci = f.ci;
    let base = f.base;
    let pc = f.pc;
    let mut state = FastState {
        heap,
        k: &cur_data.constants[..],
        kh: &cur_data.const_hashes[..],
        code: &cur_data.proto.code[..],
        frames,
        top,
        f,
        cur_data,
        ctx,
        ci,
        base,
        pc,
        exit: FastExit::WindowSwitch,
    };

    loop {
        let base = state.base;
        let (below, from_base) = stack.split_at_mut(base);
        let Some((regs, _)) = from_base.split_first_chunk_mut::<256>() else {
            state.f.ci = state.ci;
            state.f.base = base;
            state.f.pc = state.pc;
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
        0 => s.f.uv0,
        1 => s.f.uv1,
        _ => None,
    };
    let uv = match uv {
        Some(uv) => uv,
        None => *s.heap.get(s.f.cl).ok()?.upvals.get(idx)?,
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
        s.f.uv0
    } else if b == 1 {
        s.f.uv1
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
        vm.s.f.uv0
    } else if b == 1 {
        vm.s.f.uv1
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

#[cold]
#[inline(never)]
fn op_setupval_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let uv = match b {
        0 => vm.s.f.uv0,
        1 => vm.s.f.uv1,
        _ => None,
    };
    let uv = match uv {
        Some(uv) => uv,
        None => match vm.s.heap.get(vm.s.f.cl) {
            Ok(cl) => cl.upvals[b],
            Err(_) => return bail(vm, pc, FastExit::Stale),
        },
    };
    let v = regs[a];
    match vm.s.heap.upvalue_set(uv, v) {
        Ok(None) => dispatch(regs, code, pc, vm),
        Ok(Some((thread, index))) => {
            if thread == vm.s.ctx.thread_ref {
                if let Some(slot) = vm.below.get_mut(index) {
                    *slot = v;
                } else {
                    regs[(index - vm.below.len()) & 0xff] = v;
                }
            } else {
                match vm.s.heap.get_mut(thread) {
                    Ok(th) => th.stack[index] = v,
                    Err(_) => return bail(vm, pc, FastExit::Stale),
                }
            }
            dispatch(regs, code, pc, vm)
        }
        Err(_) => bail(vm, pc, FastExit::Stale),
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
        if let Some(uv) = st.f.uv0 {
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
            if let Some(&v) = table.array_get_int_ref(key) {
                regs[a] = v;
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
                if let Some(&v) = table.get_int_ref(key) {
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
            if let Some(&v) = table.array_get_int_ref(key) {
                regs[((i >> 7) & 0xff) as usize] = v;
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    op_gettable_slow(regs, code, pc, i, vm)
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
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if let Value::Table(h) = regs[b] {
        if let Value::Integer(key) = regs[c] {
            match vm.s.heap.get(h) {
                Ok(table) => {
                    if let Some(&v) = table.get_int_ref(key) {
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
        } else {
            let key = regs[c];
            match vm.s.heap.table_get(h, key) {
                Ok(v) if !v.is_nil() => {
                    regs[a] = v;
                    return dispatch(regs, code, pc, vm);
                }
                Ok(_) => {
                    if let Ok(table) = vm.s.heap.get(h) {
                        if table.metatable().is_none() {
                            regs[a] = Value::Nil;
                            return dispatch(regs, code, pc, vm);
                        }
                    }
                }
                Err(_) => return bail(vm, pc, FastExit::Stale),
            }
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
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
    op_seti_slow(regs, code, pc, i, vm)
}

#[cold]
#[inline(never)]
fn op_seti_slow(
    regs: &mut [Value; 256],
    code: &[u32],
    pc: usize,
    i: u32,
    vm: &mut FastVm<'_, '_, '_>,
) {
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
    let next_pc = match (regs[b], regs[c]) {
        (Value::Integer(x), Value::Integer(y)) => {
            let Some(r) = imod(x, y) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            regs[a] = Value::Integer(r);
            pc + 1
        }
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
    let next_pc = match (v2, regs[b]) {
        (Value::Integer(y), Value::Integer(x)) => {
            let Some(r) = imod(x, y) else {
                return bail(vm, pc, FastExit::SlowOp(i));
            };
            regs[a] = Value::Integer(r);
            pc + 1
        }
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
        if sj < 0 && vm.s.ctx.interrupt.load(Ordering::Relaxed) {
            return bail(vm, dst, FastExit::Trap);
        }
        dst
    };
    dispatch(regs, code, next_pc, vm)
}

fn op_jmp(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let sj = arg_sj(i);
    let next_pc = pc.wrapping_add_signed(sj as isize);
    if sj < 0 && vm.s.ctx.interrupt.load(Ordering::Relaxed) {
        return bail(vm, next_pc, FastExit::Trap);
    }
    dispatch(regs, code, next_pc, vm)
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
        (Value::Table(_), Value::Table(_))
        | (Value::Userdata(_), Value::Userdata(_))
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

fn op_eqk(regs: &mut [Value; 256], code: &[u32], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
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
                    if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
                        return bail(vm, next_pc, FastExit::Trap);
                    }
                    return dispatch(regs, code, next_pc, vm);
                }
                return dispatch(regs, code, pc, vm);
            }
        }
    }
    op_forloop_float(regs, code, pc, i, vm)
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
                if vm.s.ctx.interrupt.load(Ordering::Relaxed) {
                    return bail(vm, next_pc, FastExit::Trap);
                }
                return dispatch(regs, code, next_pc, vm);
            }
            return dispatch(regs, code, pc, vm);
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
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
            return dispatch(regs, code, next_pc, vm);
        }
        return dispatch(regs, code, pc, vm);
    }
    bail(vm, pc, FastExit::SlowOp(i))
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
        let est = core::mem::size_of::<Table>() + c * core::mem::size_of::<Value>() + b * 32;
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
                if target_cl == s.f.cl {
                    let ra = s.base + a;
                    let new_base = ra + 1;
                    let narg = b - 1;
                    let arg_top = ra + b;
                    let cur_nfixparams = usize::from(s.cur_data.proto.numparams);
                    if narg >= cur_nfixparams
                        && arg_top <= s.ctx.fast_stack_limit
                        && s.frames.len() < s.frames.capacity()
                    {
                        if let Some(cur_frame) = s.frames.get_mut(s.ci) {
                            cur_frame.savedpc = pc as u32;
                            let cur_fsize = usize::from(s.cur_data.proto.maxstacksize);
                            let nresults = (i >> 24) as i32 - 1;
                            s.frames
                                .push(CallInfo::lua(ra, new_base + cur_fsize, nresults, 0));
                            *s.top = arg_top;
                            s.ci += 1;
                            s.base = new_base;
                            s.pc = 0;
                            return;
                        }
                    }
                    return bail(vm, pc, FastExit::SlowOp(i));
                }
                return op_call_other(regs, code, pc, i, vm);
            }
            Value::RustFunction(rh) => {
                return bail(vm, pc, FastExit::RustCall(i, rh));
            }
            _ => {}
        }
    }
    bail(vm, pc, FastExit::SlowOp(i))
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
        if let Ok(lf) = s.heap.get(target_cl) {
            let target_proto = lf.proto;
            let (u0, u1) = lf.upvals.first_two();
            let td: Option<&ProtoData> = if target_proto == s.f.proto {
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
                    && s.frames.len() < s.frames.capacity()
                {
                    if let Some(cur_frame) = s.frames.get_mut(s.ci) {
                        cur_frame.savedpc = pc as u32;
                        let nresults = (i >> 24) as i32 - 1;
                        s.frames
                            .push(CallInfo::lua(ra, new_base + fsize, nresults, 0));
                        *s.top = arg_top;
                        s.ci += 1;
                        s.base = new_base;
                        s.pc = 0;
                        s.f.cl = target_cl;
                        s.f.uv0 = u0;
                        s.f.uv1 = u1;
                        if target_proto != s.f.proto {
                            s.f.proto = target_proto;
                            s.cur_data = td;
                            s.code = &td.proto.code[..];
                            s.k = &td.constants[..];
                            s.kh = &td.const_hashes[..];
                        }
                        return;
                    }
                }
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
        if b != 0 && a + b <= 256 {
            match regs[a] {
                Value::LuaFunction(target_cl) => {
                    let narg = b - 1;
                    let switched = if target_cl == s.f.cl {
                        Some((s.f.proto, s.cur_data, s.f.uv0, s.f.uv1))
                    } else if let Ok(lf) = s.heap.get(target_cl) {
                        let target_proto = lf.proto;
                        let (u0, u1) = lf.upvals.first_two();
                        if target_proto == s.f.proto {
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
                            let new_code = if target_cl != s.f.cl {
                                s.f.cl = target_cl;
                                s.f.uv0 = u0;
                                s.f.uv1 = u1;
                                if target_proto != s.f.proto {
                                    s.f.proto = target_proto;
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
                Value::RustFunction(_) if b_raw != 0 && s.ctx.cont_empty => {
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
    if matches!(caller_val, Value::LuaFunction(ccl) if ccl == s.f.cl) {
        s.base = caller_func + 1;
        s.pc = caller_pc;
        return;
    }
    finish_return_other_caller(vm, caller_func, caller_pc, caller_val)
}

#[inline(never)]
fn finish_return_other_caller(
    vm: &mut FastVm<'_, '_, '_>,
    caller_func: usize,
    caller_pc: usize,
    caller_val: Value,
) {
    let s = &mut *vm.s;
    if let Value::LuaFunction(caller_cl) = caller_val {
        if let Ok(lf) = s.heap.get(caller_cl) {
            let caller_proto = lf.proto;
            let (u0, u1) = lf.upvals.first_two();
            if caller_proto == s.f.proto {
                s.base = caller_func + 1;
                s.pc = caller_pc;
                s.f.cl = caller_cl;
                s.f.uv0 = u0;
                s.f.uv1 = u1;
                return;
            }
            let pidx = caller_proto.index() as usize & PROTO_CACHE_MASK;
            if let Some((cp, cdata)) = &s.ctx.proto_cache[pidx] {
                if *cp == caller_proto {
                    s.base = caller_func + 1;
                    s.pc = caller_pc;
                    s.f.cl = caller_cl;
                    s.f.proto = caller_proto;
                    s.f.uv0 = u0;
                    s.f.uv1 = u1;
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
    if frame.status & cist::FRESH != 0 || !s.ctx.cont_empty {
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
#[inline(never)]
fn return_fresh_or_bail(regs: &[Value; 256], pc: usize, i: u32, vm: &mut FastVm<'_, '_, '_>) {
    let s = &mut *vm.s;
    let Some(&frame) = s.frames.get(s.ci) else {
        return bail(vm, pc, FastExit::SlowOp(i));
    };
    if !s.ctx.cont_empty || frame.status & cist::FRESH == 0 || frame.nresults > 1 {
        return bail(vm, pc, FastExit::SlowOp(i));
    }
    let func = frame.func;
    let nres = frame.nresults;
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
    if frame.status & cist::FRESH != 0 || !s.ctx.cont_empty {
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
        || frame.status & cist::FRESH != 0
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
