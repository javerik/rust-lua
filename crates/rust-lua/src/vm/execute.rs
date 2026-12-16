//! The interpreter loop (`luaV_execute`), closures (`pushclosure`) and
//! numeric `for` loops (`forprep`, `forlimit`, `floatforloop`).
//!
//! The loop keeps the running frame (its index, its first register and
//! its closure) and `pc` in locals. Before each instruction it stores `pc` in
//! the frame (`savedpc`), so errors and tracebacks always see the current
//! instruction. A call of a Lua function pushes a frame and continues the
//! loop with it (`startfunc`); a return pops it and continues with the
//! caller (`returning`), unless the frame was started by [`State::call`]
//! (`CIST_FRESH`), which returns from `execute`.
//!
//! Operations try the raw case inline, as the reference does. When that
//! does not apply, they call `ops.rs` or `meta.rs`, with the top set to the
//! frame's top first (`Protect`), so a metamethod call (#36) cannot
//! overwrite registers.
//!
//! Debug hooks (#15, `hook.rs`): a local `trap`, as in the reference, is
//! the only test before an instruction when no hook is set. It is set when
//! the running thread has a line or count hook or an interrupt is pending,
//! and refreshed when a frame starts or continues, after jumps and after
//! instructions that call other code (`updatetrap`). Then
//! `State::trace_exec` runs the line and count events; call events run
//! when a frame starts (`State::trace_call`) or at `OP_VARARGPREP`, and
//! return events in `poscall`.

use alloc::rc::Rc;
use alloc::vec::Vec;
#[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
use core::sync::atomic::Ordering;

use super::debug::{as_number, to_integer_ns};
use super::meta::int_operands;
#[cfg(not(feature = "opcode-stats"))]
use super::stack::{EXTRA_STACK, FAST_WINDOW_STACK_LEN};
use super::{LuaError, State, ValueRef};
#[cfg(not(feature = "opcode-stats"))]
use crate::atomics::AtomicBool;
use crate::compile::opcodes::{
    MAXARG_VC, OpCode, TagMethod, arg_a, arg_ax, arg_b, arg_bx, arg_c, arg_k, arg_sb, arg_sbx,
    arg_sc, arg_sj, arg_vb, arg_vc, op,
};
use crate::heap::{Gc, StaleHandle};
#[cfg(not(feature = "opcode-stats"))]
use crate::heap::{GcRef, Heap};
use crate::number::{
    ArithError, ArithOp, F2I, Number, float_arith, float_to_int, int_arith, shiftl,
    str_to_num_coerce,
};
#[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
use crate::number::{floor, fmod, idiv, imod};
use crate::table::{Table, TableError};
#[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
use crate::value::CallInfo;
use crate::value::{ConstHash, LuaFunction, LuaProto, ProtoData, Upvalue, Value, cist};
#[cfg(not(feature = "opcode-stats"))]
use crate::value::{FastFn, LuaString, RustFunction, Thread};

/// Number of entries in the per-state direct-mapped prototype cache.
pub(super) const PROTO_CACHE_SIZE: usize = 64;
pub(super) const PROTO_CACHE_MASK: usize = PROTO_CACHE_SIZE - 1;
// `State::proto_cache_filled` has one bit per slot.
const _: () = assert!(PROTO_CACHE_SIZE <= u64::BITS as usize);

/// Backward jumps of the switch interpreter after which a thread without
/// the threaded register window grows it (#118, `grow_window_at_backjump`):
/// enough that coroutines running only short loops keep small stacks, few
/// enough that a long loop leaves the switch loop at once.
#[cfg(not(feature = "opcode-stats"))]
const WINDOW_AFTER_BACKJUMPS: u32 = 64;

/// Cached prototype metadata keyed by [`Gc<LuaProto>`] so all closures
/// sharing a prototype (e.g. factory closures or composed chains) hit the
/// same cache entry.
pub(super) type CachedProto = (Gc<LuaProto>, Rc<ProtoData>);

/// Number of entries in the per-state direct-mapped closure cache (#148).
#[cfg(not(feature = "opcode-stats"))]
pub(crate) const CLOSURE_CACHE_SIZE: usize = 128;
// `State::closure_cache_filled` has one bit per slot.
#[cfg(not(feature = "opcode-stats"))]
const _: () = assert!(CLOSURE_CACHE_SIZE <= u128::BITS as usize);
#[cfg(not(feature = "opcode-stats"))]
pub(super) const CLOSURE_CACHE_MASK: usize = CLOSURE_CACHE_SIZE - 1;

/// Cached closure metadata keyed by [`Gc<LuaFunction>`] so calls, tail calls
/// and returns between different closures skip the heap arena lookup, upvalue
/// unpacking and prototype cache lookup (#148).
#[cfg(not(feature = "opcode-stats"))]
#[derive(Debug, Clone)]
#[repr(align(64))]
pub(crate) struct CachedClosure {
    pub(super) cl: Gc<LuaFunction>,
    pub(super) proto: Gc<LuaProto>,
    pub(super) data: Rc<ProtoData>,
    pub(super) uv0: Option<Gc<Upvalue>>,
    pub(super) uv1: Option<Gc<Upvalue>>,
    pub(super) numparams: u8,
    pub(super) maxstacksize: u8,
}

/// Whether `v` is false in a condition (`l_isfalse`).
#[inline]
pub(crate) fn is_false(v: Value) -> bool {
    matches!(v, Value::Nil | Value::Boolean(false))
}

/// Computes the remaining iteration count for an integer numeric `for` loop
/// (`forprep` in `lvm.c`), or `None` if the loop is skipped. Caller must
/// ensure `step != 0`.
#[inline(always)]
pub(super) fn for_prep_int(init: i64, limit: i64, step: i64) -> Option<u64> {
    debug_assert_ne!(step, 0);
    if step > 0 {
        if init > limit {
            return None;
        }
        let count = (limit as u64).wrapping_sub(init as u64);
        Some(if step == 1 {
            count
        } else {
            count / step as u64
        })
    } else {
        if init < limit {
            return None;
        }
        // `step + 1` avoids negating the minimum integer.
        Some((init as u64).wrapping_sub(limit as u64) / ((-(step + 1)) as u64 + 1))
    }
}

/// A number as a float, without string coercion (`tonumberns`).
#[inline]
fn to_float_ns(v: Value) -> Option<f64> {
    match v {
        Value::Float(f) => Some(f),
        Value::Integer(i) => Some(i as f64),
        _ => None,
    }
}

/// Defines the fast paths of an arithmetic opcode and its constant form
/// (`op_arith` and `op_arithK`): `$rr` for two registers, `$rk` for a register
/// and `K[C]`. `$int` computes the result of two integers and `$op` is the
/// float operator. They return `false` for operands that are not numbers.
macro_rules! arith_ops {
    ($rr:ident, $rk:ident, |$x:ident, $y:ident| $int:expr, $op:tt) => {
        #[cfg_attr(not(debug_assertions), inline(always))]
        fn $rr(&mut self, base: usize, i: u32) -> bool {
            let ra = base + arg_a(i) as usize;
            let rb = base + arg_b(i) as usize;
            let rc = base + arg_c(i) as usize;
            let stack = &mut self.thread.stack;
            let Some(&v1) = stack.get(rb) else {
                return false;
            };
            let Some(&v2) = stack.get(rc) else {
                return false;
            };
            let r = match v1 {
                Value::Integer($x) => match v2 {
                    Value::Integer($y) => $int,
                    Value::Float($y) => Value::Float($x as f64 $op $y),
                    _ => return false,
                },
                Value::Float($x) => match v2 {
                    Value::Float($y) => Value::Float($x $op $y),
                    Value::Integer($y) => Value::Float($x $op $y as f64),
                    _ => return false,
                },
                _ => return false,
            };
            let Some(dst) = stack.get_mut(ra) else {
                return false;
            };
            *dst = r;
            true
        }

        #[cfg_attr(not(debug_assertions), inline(always))]
        fn $rk(&mut self, base: usize, k: &[Value], i: u32) -> bool {
            let c = arg_c(i) as usize;
            let ra = base + arg_a(i) as usize;
            let rb = base + arg_b(i) as usize;
            let stack = &mut self.thread.stack;
            let Some(&v2) = k.get(c) else {
                return false;
            };
            let Some(&v1) = stack.get(rb) else {
                return false;
            };
            let r = match v2 {
                Value::Integer($y) => match v1 {
                    Value::Integer($x) => $int,
                    Value::Float($x) => Value::Float($x $op $y as f64),
                    _ => return false,
                },
                Value::Float($y) => match v1 {
                    Value::Float($x) => Value::Float($x $op $y),
                    Value::Integer($x) => Value::Float($x as f64 $op $y),
                    _ => return false,
                },
                _ => return false,
            };
            let Some(dst) = stack.get_mut(ra) else {
                return false;
            };
            *dst = r;
            true
        }
    };
}

impl State {
    /// The runtime error of an integer operation (`luaV_idiv`, `luaV_mod`).
    #[cold]
    pub(crate) fn arith_error(&mut self, e: ArithError) -> LuaError {
        match e {
            ArithError::IDivByZero => self.runerror("attempt to divide by zero"),
            ArithError::ModByZero => self.runerror("attempt to perform 'n%0'"),
            ArithError::NoInteger => self.runerror("number has no integer representation"),
        }
    }

    /// The runtime error of an integer operation in frame `f`.
    #[cold]
    fn frame_arith_error(&mut self, f: &Frame, e: ArithError) -> LuaError {
        self.thread.frames[f.ci].savedpc = f.pc as u32;
        self.arith_error(e)
    }

    /// Saves `f.pc` and sets the top to the top of frame `f.ci` before an
    /// operation that can call functions or raise errors (`savestate` in
    /// `Protect`).
    #[inline]
    fn save_state(&mut self, f: &Frame) {
        let th = &mut *self.thread;
        let frame = &mut th.frames[f.ci];
        frame.savedpc = f.pc as u32;
        th.top = frame.top;
    }

    /// A new closure of the prototype `p` in register slot `ra`, inside the
    /// closure `encl` whose frame starts at `base` (`pushclosure`).
    fn push_closure(
        &mut self,
        p: Gc<LuaProto>,
        encl: Gc<LuaFunction>,
        base: usize,
        ra: usize,
    ) -> Result<(), LuaError> {
        let data = self.heap.get(p)?.data.clone();
        let upvals = match data.proto.upvalues.len() {
            0 => crate::value::Upvals::Inline0,
            1 => {
                let desc = &data.proto.upvalues[0];
                let idx = usize::from(desc.idx);
                let uv = if desc.instack {
                    self.find_upval(base + idx)
                } else {
                    self.heap.get(encl)?.upvals[idx]
                };
                crate::value::Upvals::Inline1([uv])
            }
            2 => {
                let desc0 = &data.proto.upvalues[0];
                let desc1 = &data.proto.upvalues[1];
                let idx0 = usize::from(desc0.idx);
                let idx1 = usize::from(desc1.idx);
                let (uv0, uv1) = if !desc0.instack && !desc1.instack {
                    let encl_fn = self.heap.get(encl)?;
                    (encl_fn.upvals[idx0], encl_fn.upvals[idx1])
                } else {
                    let uv0 = if desc0.instack {
                        self.find_upval(base + idx0)
                    } else {
                        self.heap.get(encl)?.upvals[idx0]
                    };
                    let uv1 = if desc1.instack {
                        self.find_upval(base + idx1)
                    } else {
                        self.heap.get(encl)?.upvals[idx1]
                    };
                    (uv0, uv1)
                };
                crate::value::Upvals::Inline2([uv0, uv1])
            }
            n => {
                let mut upvals = Vec::with_capacity(n);
                if data.proto.upvalues.iter().all(|d| !d.instack) {
                    let encl_fn = self.heap.get(encl)?;
                    for desc in &data.proto.upvalues {
                        upvals.push(encl_fn.upvals[usize::from(desc.idx)]);
                    }
                } else {
                    for desc in &data.proto.upvalues {
                        let idx = usize::from(desc.idx);
                        let uv = if desc.instack {
                            self.find_upval(base + idx)
                        } else {
                            self.heap.get(encl)?.upvals[idx]
                        };
                        upvals.push(uv);
                    }
                }
                crate::value::Upvals::Heap(upvals.into_boxed_slice())
            }
        };
        let f = self.heap.alloc(LuaFunction {
            proto: p,
            data,
            upvals,
        });
        self.thread.stack[ra] = Value::LuaFunction(f);
        Ok(())
    }

    /// A number as a float, with string coercion (`tonumber`).
    fn to_number(&self, v: Value) -> Result<Option<f64>, LuaError> {
        Ok(match v {
            Value::String(s) => match str_to_num_coerce(self.heap.get(s)?.as_bytes()) {
                Some(Number::Int(i)) => Some(i as f64),
                Some(Number::Float(f)) => Some(f),
                None => None,
            },
            _ => to_float_ns(v),
        })
    }

    /// A value as an integer, rounding floats by `mode`, with string
    /// coercion (`luaV_tointeger`).
    fn to_integer(&self, v: Value, mode: F2I) -> Result<Option<i64>, LuaError> {
        let n = match v {
            Value::String(s) => str_to_num_coerce(self.heap.get(s)?.as_bytes()),
            _ => as_number(v),
        };
        Ok(match n {
            Some(Number::Int(i)) => Some(i),
            Some(Number::Float(f)) => float_to_int(f, mode),
            None => None,
        })
    }

    /// The integer limit of an integer `for` loop with initial value `init`
    /// and step `step`, or `None` if the loop must not run (`forlimit`). A
    /// float limit is rounded towards the inside of the loop, and one
    /// outside the integer range is clipped.
    fn for_limit(&mut self, init: i64, lim: Value, step: i64) -> Result<Option<i64>, LuaError> {
        let mode = if step < 0 { F2I::Ceil } else { F2I::Floor };
        let limit = match self.to_integer(lim, mode)? {
            Some(limit) => limit,
            None => {
                let Some(flim) = self.to_number(lim)? else {
                    return Err(self.forerror(lim, "limit"));
                };
                // A float out of the integer range.
                if 0.0 < flim {
                    if step < 0 {
                        return Ok(None); // the initial value must be less
                    }
                    i64::MAX
                } else {
                    if step > 0 {
                        return Ok(None); // the initial value must be greater
                    }
                    i64::MIN
                }
            }
        };
        let skip = if step > 0 { init > limit } else { init < limit };
        Ok((!skip).then_some(limit))
    }

    /// Prepares a numeric `for` loop whose initial value, limit and step
    /// are in `ra`, `ra + 1` and `ra + 2` (`forprep`). Returns whether to
    /// skip the loop. Afterwards an integer loop has the iteration count,
    /// the step and the control variable there; a float loop has the limit,
    /// the step and the control variable.
    fn for_prep(&mut self, ra: usize) -> Result<bool, LuaError> {
        let pinit = self.thread.stack[ra];
        let plimit = self.thread.stack[ra + 1];
        let pstep = self.thread.stack[ra + 2];
        if let (Value::Integer(init), Value::Integer(step)) = (pinit, pstep) {
            if step == 0 {
                return Err(self.runerror("'for' step is zero"));
            }
            let Some(limit) = self.for_limit(init, plimit, step)? else {
                return Ok(true);
            };
            let Some(count) = for_prep_int(init, limit, step) else {
                return Ok(true);
            };
            let stack = &mut self.thread.stack;
            stack[ra] = Value::Integer(count as i64);
            stack[ra + 1] = Value::Integer(step);
            stack[ra + 2] = Value::Integer(init);
        } else {
            let Some(limit) = self.to_number(plimit)? else {
                return Err(self.forerror(plimit, "limit"));
            };
            let Some(step) = self.to_number(pstep)? else {
                return Err(self.forerror(pstep, "step"));
            };
            let Some(init) = self.to_number(pinit)? else {
                return Err(self.forerror(pinit, "initial value"));
            };
            if step == 0.0 {
                return Err(self.runerror("'for' step is zero"));
            }
            if if 0.0 < step {
                limit < init
            } else {
                init < limit
            } {
                return Ok(true);
            }
            let stack = &mut self.thread.stack;
            stack[ra] = Value::Float(limit);
            stack[ra + 1] = Value::Float(step);
            stack[ra + 2] = Value::Float(init);
        }
        Ok(false)
    }

    /// A step of a float `for` loop; whether the loop continues
    /// (`floatforloop`).
    fn float_for_loop(&mut self, ra: usize) -> bool {
        let stack = &mut self.thread.stack;
        let (Value::Float(limit), Value::Float(step), Value::Float(idx)) =
            (stack[ra], stack[ra + 1], stack[ra + 2])
        else {
            return false;
        };
        let idx = idx + step;
        if if 0.0 < step {
            idx <= limit
        } else {
            limit <= idx
        } {
            stack[ra + 2] = Value::Float(idx);
            true
        } else {
            false
        }
    }

    /// The value in register `r` of the frame starting at `base`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn reg(&self, base: usize, r: u32) -> Value {
        self.thread.stack[base + r as usize]
    }

    /// Sets register `r` of the frame starting at `base`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn set_reg(&mut self, base: usize, r: u32, v: Value) {
        self.thread.stack[base + r as usize] = v;
    }

    /// `RK(C)`: constant `C` if `k` is set, else register `C`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn rkc(&self, base: usize, k: &[Value], i: u32) -> Value {
        if arg_k(i) != 0 {
            k[arg_c(i) as usize]
        } else {
            self.thread.stack[base + arg_c(i) as usize]
        }
    }

    /// The cached handle of upvalue `n` of the running closure, unless
    /// `debug.upvaluejoin` ran since the frame was set up: a join can happen
    /// inside any metamethod or hook.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn cached_upval(&self, f: &Frame, n: u32) -> Option<Gc<Upvalue>> {
        if self.heap.upval_epoch != f.uv_epoch {
            return None;
        }
        match n {
            0 => f.uv0,
            1 => f.uv1,
            _ => None,
        }
    }

    /// Upvalue `n` of the running closure.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn upval(&self, f: &Frame, n: u32) -> Result<Gc<Upvalue>, StaleHandle> {
        if let Some(uv) = self.cached_upval(f, n) {
            return Ok(uv);
        }
        Ok(self.heap.get(f.cl)?.upvals[n as usize])
    }

    /// `OP_GETUPVAL`: `R[A] := UpValue[B]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_get_upval(&mut self, f: &Frame, i: u32) -> Result<(), LuaError> {
        let b = arg_b(i);
        let uv = self.cached_upval(f, b);
        let uv = match uv {
            Some(uv) => uv,
            None => self.heap.get(f.cl)?.upvals[b as usize],
        };
        let v = match *self.heap.get(uv)? {
            Upvalue::Closed(v) => v,
            Upvalue::Open { thread, index } => {
                if thread == self.thread_ref {
                    self.thread.stack[index]
                } else {
                    self.heap.get(thread)?.stack[index]
                }
            }
        };
        let ra = f.base + arg_a(i) as usize;
        self.thread.stack[ra] = v;
        Ok(())
    }

    /// `OP_SETUPVAL`: `UpValue[B] := R[A]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_set_upval(&mut self, f: &Frame, i: u32) -> Result<(), LuaError> {
        let b = arg_b(i);
        let uv = self.cached_upval(f, b);
        let uv = match uv {
            Some(uv) => uv,
            None => self.heap.get(f.cl)?.upvals[b as usize],
        };
        let v = self.thread.stack[f.base + arg_a(i) as usize];
        self.upval_set(uv, v)?;
        Ok(())
    }

    /// `OP_GETTABUP`: `R[A] := UpValue[B][K[C]:shortstring]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_get_tab_up(
        &mut self,
        f: &Frame,
        k: &[Value],
        kh: &[ConstHash],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b, c) = (arg_a(i), arg_b(i), arg_c(i) as usize);
        let t = self.upval_get(self.upval(f, b)?)?;
        let hash_info = kh[c];
        if let Value::Table(h) = t {
            let v = match hash_info {
                Some((s, hash)) => self.heap.table_get_short_str(h, s, hash)?,
                None => self.heap.table_get(h, k[c])?,
            };
            if !v.is_nil() {
                self.set_reg(f.base, a, v);
                return Ok(());
            }
        }
        self.save_state(f);
        let (key, hash) = match hash_info {
            Some((s, hash)) => (Value::String(s), Some(hash)),
            None => (k[c], None),
        };
        let v = self.finish_get(t, ValueRef::Upvalue(b as usize), key, hash)?;
        self.set_reg(f.base, a, v);
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_GETFIELD`: `R[A] := R[B][K[C]:shortstring]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_get_field(
        &mut self,
        f: &Frame,
        k: &[Value],
        kh: &[ConstHash],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b, c) = (arg_a(i), arg_b(i), arg_c(i) as usize);
        let rb = f.base + b as usize;
        let t = self.thread.stack[rb];
        let hash_info = kh[c];
        if let Value::Table(h) = t {
            let v = match hash_info {
                Some((s, hash)) => self.heap.table_get_short_str(h, s, hash)?,
                None => self.heap.table_get(h, k[c])?,
            };
            if !v.is_nil() {
                let ra = f.base + a as usize;
                if let Some(slot) = self.thread.stack.get_mut(ra) {
                    *slot = v;
                } else {
                    self.set_reg(f.base, a, v);
                }
                return Ok(());
            }
        }
        self.save_state(f);
        let (key, hash) = match hash_info {
            Some((s, hash)) => (Value::String(s), Some(hash)),
            None => (k[c], None),
        };
        let v = self.finish_get(t, ValueRef::Stack(f.base + b as usize), key, hash)?;
        self.set_reg(f.base, a, v);
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_SELF`: `R[A+1] := R[B]; R[A] := R[B][K[C]:shortstring]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_self(
        &mut self,
        f: &Frame,
        k: &[Value],
        kh: &[ConstHash],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b, c) = (arg_a(i), arg_b(i), arg_c(i) as usize);
        let rb = f.base + b as usize;
        let t = self.thread.stack[rb];
        self.set_reg(f.base, a + 1, t);
        let hash_info = kh[c];
        if let Value::Table(h) = t {
            let v = match hash_info {
                Some((s, hash)) => self.heap.table_get_short_str(h, s, hash)?,
                None => self.heap.table_get(h, k[c])?,
            };
            if !v.is_nil() {
                let ra = f.base + a as usize;
                if let Some(slot) = self.thread.stack.get_mut(ra) {
                    *slot = v;
                } else {
                    self.set_reg(f.base, a, v);
                }
                return Ok(());
            }
        }
        self.save_state(f);
        let (key, hash) = match hash_info {
            Some((s, hash)) => (Value::String(s), Some(hash)),
            None => (k[c], None),
        };
        let v = self.finish_get(t, ValueRef::Stack(f.base + b as usize), key, hash)?;
        self.set_reg(f.base, a, v);
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_GETI`: `R[A] := R[B][C]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_get_i(&mut self, f: &Frame, i: u32, trap: &mut bool) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), arg_b(i));
        let key = i64::from(arg_c(i));
        let rb = f.base + b as usize;
        let t = self.thread.stack[rb];
        if let Value::Table(h) = t {
            let v = self.heap.table_get_int(h, key)?;
            if !v.is_nil() {
                let ra = f.base + a as usize;
                if let Some(slot) = self.thread.stack.get_mut(ra) {
                    *slot = v;
                } else {
                    self.thread.stack[ra] = v;
                }
                return Ok(());
            }
        }
        self.save_state(f);
        let v = self.finish_get(
            t,
            ValueRef::Stack(f.base + b as usize),
            Value::Integer(key),
            None,
        )?;
        self.thread.stack[f.base + a as usize] = v;
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_GETTABLE`: `R[A] := R[B][R[C]]`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_get_table(&mut self, f: &Frame, i: u32, trap: &mut bool) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), arg_b(i));
        let rb = f.base + b as usize;
        let rc = f.base + arg_c(i) as usize;
        let (t, key) = if let (Some(&t), Some(&key)) =
            (self.thread.stack.get(rb), self.thread.stack.get(rc))
        {
            (t, key)
        } else {
            (self.thread.stack[rb], self.thread.stack[rc])
        };
        if let Value::Table(h) = t {
            let v = match key {
                Value::Integer(k) => self.heap.table_get_int(h, k)?,
                _ => self.heap.table_get(h, key)?,
            };
            if !v.is_nil() {
                let ra = f.base + a as usize;
                if let Some(slot) = self.thread.stack.get_mut(ra) {
                    *slot = v;
                } else {
                    self.thread.stack[ra] = v;
                }
                return Ok(());
            }
        }
        self.save_state(f);
        let v = self.finish_get(t, ValueRef::Stack(f.base + b as usize), key, None)?;
        self.thread.stack[f.base + a as usize] = v;
        *trap = self.hook_trap();
        Ok(())
    }

    /// Handles a `TableError` from a fast table store in `execute`: on
    /// `NoMemory`, runs an emergency collection and retries `retry`; if the
    /// retry still hits the memory limit, raises [`Status::Memory`].
    #[cold]
    fn fast_set_error(
        &mut self,
        f: &Frame,
        err: TableError,
        trap: &mut bool,
        retry: impl FnOnce(&mut Self) -> Result<bool, TableError>,
    ) -> Result<bool, LuaError> {
        match err {
            TableError::NoMemory => {
                self.save_state(f);
                self.emergency_gc();
                *trap = self.hook_trap();
                match retry(self) {
                    Ok(done) => Ok(done),
                    Err(TableError::NoMemory) => Err(self.memory_error()),
                    Err(TableError::Stale) => Err(LuaError::stale()),
                    Err(e) => Err(self.runerror(e.message())),
                }
            }
            TableError::Stale => Err(LuaError::stale()),
            e => Err(self.runerror(e.message())),
        }
    }

    /// `OP_SETTABUP`: `UpValue[A][K[B]:shortstring] := RK(C)`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_set_tab_up(
        &mut self,
        f: &Frame,
        k: &[Value],
        kh: &[ConstHash],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), arg_b(i) as usize);
        let v = self.rkc(f.base, k, i);
        let t = self.upval_get(self.upval(f, a)?)?;
        let hash_info = kh[b];
        if let Value::Table(h) = t {
            let res = match hash_info {
                Some((s, hash)) => self.heap.table_fast_set_short_str(h, s, hash, v),
                None => self.heap.table_fast_set(h, k[b], v),
            };
            let done = match res {
                Ok(done) => done,
                Err(e) => self.fast_set_error(f, e, trap, |s| match hash_info {
                    Some((str_h, hash)) => s.heap.table_fast_set_short_str(h, str_h, hash, v),
                    None => s.heap.table_fast_set(h, k[b], v),
                })?,
            };
            if done {
                return Ok(());
            }
        }
        self.save_state(f);
        let (key, hash) = match hash_info {
            Some((s, hash)) => (Value::String(s), Some(hash)),
            None => (k[b], None),
        };
        self.finish_set(t, ValueRef::Upvalue(a as usize), key, v, hash)?;
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_SETFIELD`: `R[A][K[B]:shortstring] := RK(C)`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_set_field(
        &mut self,
        f: &Frame,
        k: &[Value],
        kh: &[ConstHash],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), arg_b(i) as usize);
        let v = self.rkc(f.base, k, i);
        let ra = f.base + a as usize;
        let t = self.thread.stack[ra];
        let hash_info = kh[b];
        if let Value::Table(h) = t {
            let res = match hash_info {
                Some((s, hash)) => self.heap.table_fast_set_short_str(h, s, hash, v),
                None => self.heap.table_fast_set(h, k[b], v),
            };
            let done = match res {
                Ok(done) => done,
                Err(e) => self.fast_set_error(f, e, trap, |s| match hash_info {
                    Some((str_h, hash)) => s.heap.table_fast_set_short_str(h, str_h, hash, v),
                    None => s.heap.table_fast_set(h, k[b], v),
                })?,
            };
            if done {
                return Ok(());
            }
        }
        self.save_state(f);
        let (key, hash) = match hash_info {
            Some((s, hash)) => (Value::String(s), Some(hash)),
            None => (k[b], None),
        };
        self.finish_set(t, ValueRef::Stack(f.base + a as usize), key, v, hash)?;
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_SETI`: `R[A][B] := RK(C)`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_set_i(
        &mut self,
        f: &Frame,
        k: &[Value],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), i64::from(arg_b(i)));
        let v = self.rkc(f.base, k, i);
        let ra = f.base + a as usize;
        let t = self.thread.stack[ra];
        if let Value::Table(h) = t {
            let done = match self.heap.table_fast_set_int(h, b, v) {
                Ok(done) => done,
                Err(e) => {
                    self.fast_set_error(f, e, trap, |s| s.heap.table_fast_set_int(h, b, v))?
                }
            };
            if done {
                return Ok(());
            }
        }
        self.save_state(f);
        self.finish_set(
            t,
            ValueRef::Stack(f.base + a as usize),
            Value::Integer(b),
            v,
            None,
        )?;
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_SETTABLE`: `R[A][R[B]] := RK(C)`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_set_table(
        &mut self,
        f: &Frame,
        k: &[Value],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let (a, b) = (arg_a(i), arg_b(i));
        let v = self.rkc(f.base, k, i);
        let ra = f.base + a as usize;
        let rb = f.base + b as usize;
        let (t, key) = if let (Some(&t), Some(&key)) =
            (self.thread.stack.get(ra), self.thread.stack.get(rb))
        {
            (t, key)
        } else {
            (self.reg(f.base, a), self.reg(f.base, b))
        };
        if let Value::Table(h) = t {
            let res = match key {
                Value::Integer(k) => self.heap.table_fast_set_int(h, k, v),
                _ => self.heap.table_fast_set(h, key, v),
            };
            let done = match res {
                Ok(done) => done,
                Err(e) => self.fast_set_error(f, e, trap, |s| match key {
                    Value::Integer(k) => s.heap.table_fast_set_int(h, k, v),
                    _ => s.heap.table_fast_set(h, key, v),
                })?,
            };
            if done {
                return Ok(());
            }
        }
        self.save_state(f);
        self.finish_set(t, ValueRef::Stack(f.base + a as usize), key, v, None)?;
        *trap = self.hook_trap();
        Ok(())
    }

    /// The arithmetic opcodes with two registers (`OP_ADD`, `OP_SUB`, ...,
    /// `op_arith`). The operator `aop` is a literal at every call site, so
    /// in release builds, where this is inlined into the interpreter loop,
    /// the operator match of [`int_arith`]/[`float_arith`] folds away and
    /// the integer and float cases need no dispatch. Debug builds keep it a
    /// call, so the frame of `execute` stays small (`vm/tests/depth.rs`).
    ///
    /// When the operation is done, advances `f.pc` to skip the following
    /// `OP_MMBIN*`; otherwise that instruction tries the metamethod.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_arith_rr(&mut self, f: &mut Frame, i: u32, aop: ArithOp) -> Result<(), LuaError> {
        let v1 = self.reg(f.base, arg_b(i));
        let v2 = self.reg(f.base, arg_c(i));
        f.pc += usize::from(self.arith_raw(f, arg_a(i), aop, v1, v2)?);
        Ok(())
    }

    /// The arithmetic opcodes with a constant (`OP_ADDK`, ..., `op_arithK`);
    /// see [`op_arith_rr`](Self::op_arith_rr).
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_arith_rk(
        &mut self,
        f: &mut Frame,
        k: &[Value],
        i: u32,
        aop: ArithOp,
    ) -> Result<(), LuaError> {
        let v1 = self.reg(f.base, arg_b(i));
        let v2 = k[arg_c(i) as usize];
        f.pc += usize::from(self.arith_raw(f, arg_a(i), aop, v1, v2)?);
        Ok(())
    }

    /// `OP_ADDI`: register plus the signed immediate `C`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_addi(&mut self, base: usize, i: u32) -> bool {
        let imm = arg_sc(i);
        let ra = base + arg_a(i) as usize;
        let rb = base + arg_b(i) as usize;
        let stack = &mut self.thread.stack;
        let Some(&v) = stack.get(rb) else {
            return false;
        };
        let r = match v {
            Value::Integer(x) => Value::Integer(x.wrapping_add(i64::from(imm))),
            Value::Float(x) => Value::Float(x + f64::from(imm)),
            _ => return false,
        };
        let Some(dst) = stack.get_mut(ra) else {
            return false;
        };
        *dst = r;
        true
    }

    arith_ops!(op_add, op_add_k, |x, y| Value::Integer(x.wrapping_add(y)), +);
    arith_ops!(op_sub, op_sub_k, |x, y| Value::Integer(x.wrapping_sub(y)), -);
    arith_ops!(op_mul, op_mul_k, |x, y| Value::Integer(x.wrapping_mul(y)), *);
    arith_ops!(op_div, op_div_k, |x, y| Value::Float(x as f64 / y as f64), /);

    /// The bitwise opcodes with two registers (`OP_BAND`, ..., `op_bitwise`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_bitwise_rr(&mut self, base: usize, i: u32, aop: ArithOp) -> bool {
        let v2 = self.reg(base, arg_c(i));
        self.op_bitwise(base, i, aop, v2)
    }

    /// The bitwise opcodes with a constant (`OP_BANDK`, ..., `op_bitwiseK`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_bitwise_rk(&mut self, base: usize, k: &[Value], i: u32, aop: ArithOp) -> bool {
        let v2 = k[arg_c(i) as usize];
        self.op_bitwise(base, i, aop, v2)
    }

    /// The bitwise opcodes with two registers or a constant (`OP_BAND`, ...,
    /// `OP_BANDK`, ..., `op_bitwise`, `op_bitwiseK`): integers, or floats
    /// with an exact integer value.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_bitwise(&mut self, base: usize, i: u32, aop: ArithOp, v2: Value) -> bool {
        let v1 = self.reg(base, arg_b(i));
        let (x, y) = match (v1, v2) {
            (Value::Integer(x), Value::Integer(y)) => (x, y),
            _ => match int_operands(v1, v2) {
                Some(xy) => xy,
                None => return false,
            },
        };
        // Bitwise operators never fail.
        let r = int_arith(aop, x, y).unwrap_or_default();
        self.set_reg(base, arg_a(i), Value::Integer(r));
        true
    }

    /// `OP_SHLI` (`sC << R[B]`) and `OP_SHRI` (`R[B] >> sC`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_shift_imm(&mut self, base: usize, i: u32, op: OpCode) -> bool {
        let Some(x) = to_integer_ns(self.reg(base, arg_b(i))) else {
            return false;
        };
        let ic = i64::from(arg_sc(i));
        let r = if op == OpCode::ShlI {
            shiftl(ic, x)
        } else {
            shiftl(x, -ic)
        };
        self.set_reg(base, arg_a(i), Value::Integer(r));
        true
    }

    /// The raw part of an arithmetic operation storing into register `a`:
    /// integers for two integers (except `/` and `^`), floats for two
    /// floats, inline; anything else in [`arith_mixed`](Self::arith_mixed).
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn arith_raw(
        &mut self,
        f: &Frame,
        a: u32,
        aop: ArithOp,
        v1: Value,
        v2: Value,
    ) -> Result<bool, LuaError> {
        let r = match (v1, v2) {
            (Value::Integer(x), Value::Integer(y))
                if !matches!(aop, ArithOp::Pow | ArithOp::Div) =>
            {
                match int_arith(aop, x, y) {
                    Ok(r) => Value::Integer(r),
                    Err(e) => return Err(self.frame_arith_error(f, e)),
                }
            }
            (Value::Float(x), Value::Float(y)) => Value::Float(float_arith(aop, x, y)),
            _ => return Ok(self.arith_mixed(f.base, a, aop, v1, v2)),
        };
        self.set_reg(f.base, a, r);
        Ok(true)
    }

    /// The rest of [`arith_raw`](Self::arith_raw): a float result for two
    /// numbers of which one is a float, or two integers under `/` or `^`;
    /// `false` if an operand is not a number. Inlined in release builds
    /// too: mixed integer/float operands are common in numeric code.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn arith_mixed(&mut self, base: usize, a: u32, aop: ArithOp, v1: Value, v2: Value) -> bool {
        match (to_float_ns(v1), to_float_ns(v2)) {
            (Some(x), Some(y)) => {
                self.set_reg(base, a, Value::Float(float_arith(aop, x, y)));
                true
            }
            _ => false,
        }
    }

    /// `OP_MMBIN`, `OP_MMBINI` and `OP_MMBINK`: the metamethod of the
    /// arithmetic instruction `prev` before it, whose result register gets
    /// the result.
    fn op_mmbin(
        &mut self,
        f: &Frame,
        k: &[Value],
        i: u32,
        op: OpCode,
        prev: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let a = arg_a(i);
        let tm = TagMethod::ALL[arg_c(i) as usize];
        let p1 = (self.reg(f.base, a), ValueRef::Stack(f.base + a as usize));
        self.save_state(f);
        let v = match op {
            OpCode::MmBin => {
                let b = arg_b(i);
                let p2 = (self.reg(f.base, b), ValueRef::Stack(f.base + b as usize));
                self.try_bin_tm(p1, p2, tm)?
            }
            _ => {
                let imm = if op == OpCode::MmBinI {
                    Value::Integer(i64::from(arg_sb(i)))
                } else {
                    k[arg_b(i) as usize]
                };
                let flip = arg_k(i) != 0;
                self.try_bin_assoc_tm(p1, (imm, ValueRef::Other), flip, tm)?
            }
        };
        self.set_reg(f.base, arg_a(prev), v);
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_UNM`, `OP_BNOT`, `OP_NOT` and `OP_LEN`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_unary(&mut self, f: &Frame, i: u32, op: OpCode, trap: &mut bool) -> Result<(), LuaError> {
        let b = arg_b(i);
        let v = self.reg(f.base, b);
        let p = (v, ValueRef::Stack(f.base + b as usize));
        let (r, slow) = match (op, v) {
            (OpCode::Not, _) => (Value::Boolean(is_false(v)), false),
            (OpCode::Unm, Value::Integer(x)) => (Value::Integer(x.wrapping_neg()), false),
            (OpCode::Unm, Value::Float(x)) => (Value::Float(-x), false),
            (OpCode::Unm, _) => {
                self.save_state(f);
                (self.try_bin_tm(p, p, TagMethod::Unm)?, true)
            }
            (OpCode::BNot, _) => match to_integer_ns(v) {
                Some(x) => (Value::Integer(!x), false),
                None => {
                    self.save_state(f);
                    (self.try_bin_tm(p, p, TagMethod::BNot)?, true)
                }
            },
            (OpCode::Len, Value::String(s)) => {
                (Value::Integer(self.heap.get(s)?.len() as i64), false)
            }
            _ => {
                // `OP_LEN`
                self.save_state(f);
                (self.obj_len(v, p.1)?, true)
            }
        };
        self.set_reg(f.base, arg_a(i), r);
        if slow {
            *trap = self.hook_trap();
        }
        Ok(())
    }

    /// A conditional jump (`docondjump`): skip the next instruction (a
    /// jump) if `cond` is not `k`, else do it.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn do_cond_jump(&self, pc: &mut usize, code: &[u32], i: u32, cond: bool) -> bool {
        if cond != (arg_k(i) != 0) {
            *pc += 1;
        } else {
            let ni = code[*pc];
            *pc = pc.wrapping_add_signed(arg_sj(ni) as isize + 1);
        }
        self.hook_trap()
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_cond_i(
        &mut self,
        f: &mut Frame,
        code: &[u32],
        i: u32,
        op: OpCode,
        x: Value,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let im = arg_sb(i);
        let cond = match op {
            OpCode::EqI => match x {
                Value::Integer(x) => x == i64::from(im),
                Value::Float(x) => x == f64::from(im),
                _ => false,
            },
            OpCode::LtI => match x {
                Value::Integer(x) => x < i64::from(im),
                Value::Float(x) => x < f64::from(im),
                _ => {
                    self.save_state(f);
                    let c = self.call_order_i_tm(x, im, false, arg_c(i) != 0, TagMethod::Lt)?;
                    *trap = self.do_cond_jump(&mut f.pc, code, i, c);
                    return Ok(());
                }
            },
            OpCode::LeI => match x {
                Value::Integer(x) => x <= i64::from(im),
                Value::Float(x) => x <= f64::from(im),
                _ => {
                    self.save_state(f);
                    let c = self.call_order_i_tm(x, im, false, arg_c(i) != 0, TagMethod::Le)?;
                    *trap = self.do_cond_jump(&mut f.pc, code, i, c);
                    return Ok(());
                }
            },
            OpCode::GtI => match x {
                Value::Integer(x) => x > i64::from(im),
                Value::Float(x) => x > f64::from(im),
                _ => {
                    self.save_state(f);
                    let c = self.call_order_i_tm(x, im, true, arg_c(i) != 0, TagMethod::Lt)?;
                    *trap = self.do_cond_jump(&mut f.pc, code, i, c);
                    return Ok(());
                }
            },
            _ => match x {
                Value::Integer(x) => x >= i64::from(im),
                Value::Float(x) => x >= f64::from(im),
                _ => {
                    self.save_state(f);
                    let c = self.call_order_i_tm(x, im, true, arg_c(i) != 0, TagMethod::Le)?;
                    *trap = self.do_cond_jump(&mut f.pc, code, i, c);
                    return Ok(());
                }
            },
        };
        *trap = self.do_cond_jump(&mut f.pc, code, i, cond);
        Ok(())
    }

    /// The condition of a test or comparison opcode (`OP_EQ` … `OP_GEI`,
    /// `OP_TEST`), followed by `docondjump`.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_cond(
        &mut self,
        f: &mut Frame,
        k: &[Value],
        code: &[u32],
        i: u32,
        op: OpCode,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let x = self.thread.stack[f.base + arg_a(i) as usize];
        let cond = match op {
            OpCode::Test => !is_false(x),
            OpCode::Eq => {
                self.save_state(f);
                self.equal_obj(x, self.thread.stack[f.base + arg_b(i) as usize])?
            }
            // Constants are basic values, which have no `__eq`.
            OpCode::EqK => self.heap.raw_equal(x, k[arg_b(i) as usize])?,
            OpCode::Lt | OpCode::Le => {
                let y = self.thread.stack[f.base + arg_b(i) as usize];
                match (x, y) {
                    (Value::Integer(x), Value::Integer(y)) => {
                        if op == OpCode::Lt {
                            x < y
                        } else {
                            x <= y
                        }
                    }
                    (Value::Float(x), Value::Float(y)) => {
                        if op == OpCode::Lt {
                            x < y
                        } else {
                            x <= y
                        }
                    }
                    _ => {
                        self.save_state(f);
                        if op == OpCode::Lt {
                            self.less_than(x, y)?
                        } else {
                            self.less_equal(x, y)?
                        }
                    }
                }
            }
            _ => unreachable!(),
        };
        *trap = self.do_cond_jump(&mut f.pc, code, i, cond);
        Ok(())
    }

    /// `OP_NEWTABLE`, with its extra argument in `code[f.pc]`.
    fn op_newtable(
        &mut self,
        f: &mut Frame,
        code: &[u32],
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let mut b = arg_vb(i) as usize; // log2(hash size) + 1
        let mut c = arg_vc(i) as usize; // array size
        if b > 0 {
            b = 1 << (b - 1);
        }
        if arg_k(i) != 0 {
            c += arg_ax(code[f.pc]) as usize * (MAXARG_VC as usize + 1);
        }
        let needed = Table::layout_bytes(c, b)
            .and_then(|bytes| bytes.checked_add(core::mem::size_of::<Table>()))
            .ok_or_else(|| self.memory_error())?;
        self.check_memory(needed)?;
        let t = self.heap.alloc_table(c, b);
        self.set_reg(f.base, arg_a(i), Value::Table(t));
        self.thread.frames[f.ci].savedpc = f.pc as u32;
        self.thread.top = f.base + arg_a(i) as usize + 1;
        self.check_gc()?;
        f.pc += 1; // skip the extra argument
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_SETLIST`, with the following instruction in `code[f.pc]`, which
    /// is its extra argument if `k` is set.
    fn op_setlist(&mut self, f: &mut Frame, code: &[u32], i: u32) -> Result<(), LuaError> {
        let ra = f.base + arg_a(i) as usize;
        let mut n = arg_vb(i) as usize;
        let mut last = arg_vc(i) as usize;
        let Value::Table(h) = self.thread.stack[ra] else {
            // The compiler always puts the constructor's table there; a
            // binary chunk may not, and the verifier does not follow
            // values.
            self.save_state(f);
            return Err(self.runerror("invalid OP_SETLIST (no table)"));
        };
        if n == 0 {
            self.thread.frames[f.ci].savedpc = f.pc as u32;
            n = self.thread.top - ra - 1; // up to the top
        } else {
            self.save_state(f);
        }
        last += n;
        if arg_k(i) != 0 {
            last += arg_ax(code[f.pc]) as usize * (MAXARG_VC as usize + 1);
        }
        let res = {
            let values = self.thread.stack.get(ra + 1..ra + 1 + n).unwrap_or(&[]);
            self.heap.table_set_list(h, last, values)
        };
        match res {
            Ok(()) => {}
            Err(TableError::NoMemory) => {
                self.emergency_gc();
                let values = self.thread.stack.get(ra + 1..ra + 1 + n).unwrap_or(&[]);
                match self.heap.table_set_list(h, last, values) {
                    Ok(()) => {}
                    Err(TableError::NoMemory) => return Err(self.memory_error()),
                    Err(TableError::Stale) => return Err(LuaError::stale()),
                    Err(e) => return Err(self.runerror(e.message())),
                }
            }
            Err(TableError::Stale) => return Err(LuaError::stale()),
            Err(e) => return Err(self.runerror(e.message())),
        }
        if arg_k(i) != 0 {
            f.pc += 1; // skip the extra argument
        }
        Ok(())
    }

    /// `OP_CONCAT`, `OP_CLOSE`, `OP_TBC`, `OP_CLOSURE`, `OP_VARARG`,
    /// `OP_GETVARG`, `OP_ERRNNIL` and `OP_TFORCALL`.
    fn op_misc(
        &mut self,
        f: &Frame,
        data: &ProtoData,
        i: u32,
        op: OpCode,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let a = arg_a(i);
        let ra = f.base + a as usize;
        self.thread.frames[f.ci].savedpc = f.pc as u32;
        match op {
            OpCode::Concat => {
                let n = arg_b(i) as usize; // number of values
                self.thread.top = ra + n;
                self.concat(n)?;
                // `luaV_concat` leaves the top after the result.
                self.check_gc()?;
            }
            OpCode::Close => {
                self.save_state(f);
                self.close(ra, None)?;
            }
            OpCode::Tbc => {
                self.save_state(f);
                self.new_tbc_upval(ra)?;
            }
            OpCode::Closure => {
                let p = data.protos[arg_bx(i) as usize];
                self.push_closure(p, f.cl, f.base, ra)?;
                self.thread.top = ra + 1;
                self.check_gc()?;
            }
            OpCode::Vararg => {
                let wanted = arg_c(i) as i32 - 1; // -1: all
                let vatab = (arg_k(i) != 0).then_some(arg_b(i) as usize);
                self.get_varargs(f.ci, ra, wanted, vatab)?;
            }
            OpCode::GetVarg => {
                let key = self.reg(f.base, arg_c(i));
                let v = self.get_vararg(f.ci, key)?;
                self.set_reg(f.base, a, v);
            }
            OpCode::ErrNNil => {
                if !self.thread.stack[ra].is_nil() {
                    let bx = arg_bx(i) as usize;
                    let name = (bx > 0).then(|| data.constants[bx - 1]);
                    self.save_state(f);
                    return Err(self.errnnil(name));
                }
            }
            OpCode::TForCall => {
                // `ra`: iterator, `ra + 1`: state, `ra + 2`: closing
                // variable, `ra + 3`: control variable. The call starts at
                // `ra + 3` and its first result is the new control variable.
                let stack = &mut self.thread.stack;
                stack[ra + 5] = stack[ra + 3];
                stack[ra + 4] = stack[ra + 1];
                stack[ra + 3] = stack[ra];
                self.thread.top = ra + 6;
                self.call(ra + 3, arg_c(i) as i32)?;
            }
            _ => unreachable!("{op:?} is not handled by op_misc"),
        }
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_FORLOOP`: whether the loop continues.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_forloop(&mut self, base: usize, i: u32) -> bool {
        let ra = base + arg_a(i) as usize;
        let stack = &mut self.thread.stack;
        if let Some(slice) = stack.get_mut(ra..ra + 3) {
            if let Value::Integer(count) = slice[0] {
                if let Value::Integer(step) = slice[1] {
                    if let Value::Integer(idx) = slice[2] {
                        if count as u64 == 0 {
                            return false;
                        }
                        slice[0] = Value::Integer((count as u64 - 1) as i64);
                        slice[2] = Value::Integer(idx.wrapping_add(step));
                        return true;
                    }
                }
            }
        }
        self.float_for_loop(ra)
    }

    /// `OP_FORPREP`: prepares a numeric `for` loop.
    fn op_forprep(&mut self, f: &mut Frame, i: u32, trap: &mut bool) -> Result<(), LuaError> {
        self.save_state(f);
        if self.for_prep(f.base + arg_a(i) as usize)? {
            f.pc += arg_bx(i) as usize + 1; // skip the loop
        }
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_TFORCALL`: calls the iterator, then, while a line or count hook
    /// is set, runs the following `OP_TFORLOOP` itself (`l_tforcall`,
    /// `goto l_tforloop` in `lvm.c`). Neither goes through
    /// `luaG_traceexec` then, so count hooks see one instruction per generic
    /// `for` step (#132). After a yield in the
    /// iterator, `finish_op` completes the call and the loop fetches
    /// `OP_TFORLOOP` normally, as `luaV_execute` does after `luaV_finishOp`.
    fn op_tforcall(
        &mut self,
        f: &mut Frame,
        data: &ProtoData,
        i: u32,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        self.op_misc(f, data, i, OpCode::TForCall, trap)?;
        // Only a line or count hook can see the skipped check; without one,
        // the threaded interpreter runs the `OP_TFORLOOP` with its `jit`
        // backedge trap. Verified binary chunks may follow the call with
        // another instruction, which is then fetched normally too.
        let i = data.proto.code[f.pc];
        if !self.line_or_count_hooked() || (i & 0x7f) as u8 != op::TForLoop {
            return Ok(());
        }
        f.pc += 1;
        #[cfg(feature = "opcode-stats")]
        self.opcode_stats.record(OpCode::TForLoop);
        if !self.reg(f.base, arg_a(i) + 3).is_nil() {
            f.pc -= arg_bx(i) as usize; // continue the loop
        }
        Ok(())
    }

    /// `OP_TFORPREP`: prepares a generic `for` loop.
    fn op_tforprep(&mut self, f: &mut Frame, i: u32, trap: &mut bool) -> Result<(), LuaError> {
        // Swap the control and the closing variables, and
        // mark the closing variable as to-be-closed.
        let ra = f.base + arg_a(i) as usize;
        self.thread.stack.swap(ra + 2, ra + 3);
        self.save_state(f);
        self.new_tbc_upval(ra + 2)?;
        f.pc += arg_bx(i) as usize; // to the `OP_TFORCALL`
        *trap = self.hook_trap();
        Ok(())
    }

    /// `OP_VARARGPREP`: prepares a vararg function's frame.
    fn op_varargprep(
        &mut self,
        f: &mut Frame,
        data: &ProtoData,
        trap: &mut bool,
    ) -> Result<(), LuaError> {
        let ci = f.ci;
        self.thread.frames[ci].savedpc = f.pc as u32;
        self.adjust_varargs(ci, data)?;
        // The frame has a new base after the adjustment.
        f.base = self.thread.frames[ci].func + 1;
        if self.thread.hooks.mask != 0 {
            self.hook_call(ci, usize::from(data.proto.numparams))?;
            // The next instruction is seen as a new line.
            self.thread.hooks.oldpc = 1;
        }
        *trap = self.hook_trap();
        Ok(())
    }

    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_call_self(
        &mut self,
        f: &mut Frame,
        ra: usize,
        fsize: usize,
        nfixparams: usize,
        i: u32,
    ) -> Result<usize, LuaError> {
        self.check_stack(fsize)?;
        let th = &mut *self.thread;
        let narg = th.top - ra - 1;
        let nresults = arg_c(i) as i32 - 1;
        th.push_frame(crate::value::CallInfo::lua(ra, ra + 1 + fsize, nresults, 0));
        if narg < nfixparams {
            let missing = nfixparams - narg;
            th.stack[th.top..th.top + missing].fill(Value::Nil);
            th.top += missing;
        }
        let new_ci = f.ci + 1;
        f.ci = new_ci;
        f.base = ra + 1;
        f.pc = 0;
        Ok(new_ci)
    }

    /// `OP_TAILCALL`. Returns `None` if the callee is a Lua function that
    /// now runs in the frame, else whether the finished frame was fresh.
    fn op_tailcall(&mut self, f: &Frame, i: u32) -> Result<Option<bool>, LuaError> {
        self.thread.frames[f.ci].savedpc = f.pc as u32;
        let ra = f.base + arg_a(i) as usize;
        let mut b = arg_b(i) as usize; // number of arguments + 1
        let nparams1 = arg_c(i) as usize;
        // How far `func` moved for hidden varargs.
        let delta = if nparams1 != 0 {
            self.thread.frames[f.ci].nextraargs as usize + nparams1
        } else {
            0
        };
        if b != 0 {
            self.thread.top = ra + b;
        } else {
            b = self.thread.top - ra;
        }
        if self.thread.tbc.last().is_some_and(|&slot| slot >= f.base) {
            // The compiler emits no tail call with pending to-be-closed
            // variables; a binary chunk may, and the frame would go away
            // without closing them.
            self.save_state(f);
            return Err(self.runerror("tail call with a pending to-be-closed variable"));
        }
        if arg_k(i) != 0 {
            // Close the upvalues of this call.
            self.close_upvals(f.base)?;
        }
        match self.pretailcall(f.ci, ra, b, delta)? {
            None => Ok(None),
            Some(n) => {
                // A Rust function: finish the caller.
                self.thread.frames[f.ci].func -= delta;
                let fresh = self.thread.frames[f.ci].status & cist::FRESH != 0;
                self.poscall(f.ci, n)?;
                Ok(Some(fresh))
            }
        }
    }

    /// Finishes an `OP_RETURN0`/`OP_RETURN1` that the fast VM handed back
    /// (a frame started by [`State::call`], or pending continuations) without
    /// loading the frame's prototype for the slow loop: `Some(fresh)` if it
    /// returned, `None` for any other instruction. A Lua function called
    /// from Rust (a `table.sort` comparator, a metamethod) ends here on
    /// every call (#111).
    #[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
    #[inline(never)]
    fn fast_exit_return(&mut self, f: &Frame, i: u32) -> Result<Option<bool>, LuaError> {
        let op = match (i & 0x7f) as u8 {
            op::Return1 => OpCode::Return1,
            op::Return0 => OpCode::Return0,
            _ => return Ok(None),
        };
        if self.thread.hooks.mask != 0 {
            return Ok(None);
        }
        self.op_return(f, i, op).map(Some)
    }

    /// `OP_RETURN`, `OP_RETURN0` and `OP_RETURN1`. Returns whether the
    /// finished frame was fresh.
    #[cfg_attr(not(debug_assertions), inline(always))]
    fn op_return(&mut self, f: &Frame, i: u32, op: OpCode) -> Result<bool, LuaError> {
        let frame = &self.thread.frames[f.ci];
        let func = frame.func;
        let nres = frame.nresults;
        let fresh = frame.status & cist::FRESH != 0;
        let ra = f.base + arg_a(i) as usize;
        match op {
            OpCode::Return1 if self.thread.hooks.mask == 0 => {
                // `OP_RETURN1`: do the `poscall` here; its function has no
                // hidden varargs and nothing to close.
                let th = &mut *self.thread;
                th.frames.truncate(f.ci);
                th.clear_cont_from(f.ci);
                if nres == 0 {
                    th.top = func;
                } else {
                    th.stack[func] = th.stack[ra];
                    if nres <= 1 {
                        th.top = func + 1;
                    } else {
                        let end = func + nres as usize;
                        th.stack[func + 1..end].fill(Value::Nil);
                        th.top = end;
                    }
                }
            }
            OpCode::Return0 if self.thread.hooks.mask == 0 => {
                // `OP_RETURN0`: do the `poscall` here; its function has no
                // hidden varargs and nothing to close.
                let th = &mut *self.thread;
                th.frames.truncate(f.ci);
                th.clear_cont_from(f.ci);
                if nres <= 0 {
                    th.top = func;
                } else {
                    let end = func + nres as usize;
                    th.stack[func..end].fill(Value::Nil);
                    th.top = end;
                }
            }
            OpCode::Return => {
                let (top, nextraargs) = (frame.top, frame.nextraargs);
                self.thread.frames[f.ci].savedpc = f.pc as u32;
                let nparams1 = arg_c(i) as usize;
                let n = match arg_b(i) {
                    0 => self.thread.top - ra, // up to the top
                    b => b as usize - 1,
                };
                if arg_k(i) != 0 {
                    // There may be open upvalues or to-be-closed variables.
                    self.thread.frames[f.ci].nres = n as u32;
                    self.thread.top = self.thread.top.max(top);
                    self.close(f.base, None)?;
                }
                if nparams1 != 0 {
                    // A vararg function: restore `func`.
                    self.thread.frames[f.ci].func -= nextraargs as usize + nparams1;
                }
                self.thread.top = ra + n;
                self.poscall(f.ci, n)?;
            }
            _ => {
                // With hooks, through `poscall` (no hurry).
                self.thread.frames[f.ci].savedpc = f.pc as u32;
                let n = usize::from(op == OpCode::Return1);
                self.thread.top = ra + n;
                self.poscall(f.ci, n)?;
            }
        }
        Ok(fresh)
    }

    /// Runs one slice of [`exec_fast`] if the frame qualifies (unhooked,
    /// non-trapped, matching upvalue epoch, 256-slot window available).
    /// Kept out-of-line in debug builds so `FastCtx` and stack-growth
    /// temporaries do not bloat `State::execute`'s recursive stack frame
    /// (`vm/tests/depth.rs`).
    #[cfg(not(feature = "opcode-stats"))]
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[cfg_attr(debug_assertions, inline(never))]
    fn run_fast_step(&mut self, f: &mut Frame, trap: bool) -> Option<FastExit> {
        if trap || self.thread.hooks.mask != 0 || self.heap.upval_epoch != f.uv_epoch {
            return None;
        }
        if f.base + 256 > self.thread.stack.len() {
            if (self.thread_ref == self.main_thread || self.thread.stack.len() >= 64)
                && f.base + 256 <= self.max_lua_stack + EXTRA_STACK
            {
                self.grow_fast_window(f.base);
            }
            if f.base + 256 > self.thread.stack.len() {
                return None;
            }
        }
        #[cfg(test)]
        let no_gc_stress = !self.gc_stress && !self.gc_step_stress;
        #[cfg(not(test))]
        let no_gc_stress = true;
        let th = &mut *self.thread;
        let tbc_empty = th.tbc.is_empty();
        let cont_empty = th.continuations.is_empty();
        let fast_stack_limit = th.stack.len().saturating_sub(260);
        let mut ctx = FastCtx {
            open_upvals: &mut th.open_upvals,
            thread_ref: self.thread_ref,
            interrupt: &self.interrupt,
            proto_cache: &self.proto_cache,
            closure_cache: &self.closure_cache,
            fast_stack_limit,
            tm_index: (
                self.tm_names[TagMethod::Index as usize],
                self.tm_hashes[TagMethod::Index as usize],
            ),
            fast_fns: &self.fast_fns,
            n_ccalls: &mut th.n_ccalls,
            tm_floor: &mut th.tm_floor,
            errfunc: &mut th.errfunc,
            pcall_nny: th.nny,
            tbc_empty,
            cont_empty,
            no_gc_stress,
            #[cfg(not(debug_assertions))]
            exit: FastExit::ReloadFrame,
        };
        #[cfg(not(debug_assertions))]
        {
            super::threaded::exec_threaded(
                &mut self.heap,
                &mut th.stack,
                &mut th.frames,
                &mut th.top,
                f,
                &mut ctx,
            );
            Some(ctx.exit)
        }
        #[cfg(debug_assertions)]
        Some(exec_fast(
            &mut self.heap,
            &mut th.stack,
            &mut th.frames,
            &mut th.top,
            f,
            &mut ctx,
        ))
    }

    /// Runs [`exec_threaded`](super::threaded::exec_threaded) directly when
    /// the caller has already verified `hooks.mask == 0`, `upval_epoch ==
    /// f.uv_epoch`, `!trap`, and `f.base + 256 <= stack.len()` (after a flat
    /// coroutine switch, #162).
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(always)]
    fn run_threaded_direct(&mut self, f: &mut Frame) -> FastExit {
        #[cfg(test)]
        let no_gc_stress = !self.gc_stress && !self.gc_step_stress;
        #[cfg(not(test))]
        let no_gc_stress = true;
        let th = &mut *self.thread;
        let tbc_empty = th.tbc.is_empty();
        let cont_empty = th.continuations.is_empty();
        let fast_stack_limit = th.stack.len().saturating_sub(260);
        let mut ctx = FastCtx {
            open_upvals: &mut th.open_upvals,
            thread_ref: self.thread_ref,
            interrupt: &self.interrupt,
            proto_cache: &self.proto_cache,
            closure_cache: &self.closure_cache,
            fast_stack_limit,
            tm_index: (
                self.tm_names[TagMethod::Index as usize],
                self.tm_hashes[TagMethod::Index as usize],
            ),
            fast_fns: &self.fast_fns,
            n_ccalls: &mut th.n_ccalls,
            tm_floor: &mut th.tm_floor,
            errfunc: &mut th.errfunc,
            pcall_nny: th.nny,
            tbc_empty,
            cont_empty,
            no_gc_stress,
            exit: FastExit::ReloadFrame,
        };
        super::threaded::exec_threaded(
            &mut self.heap,
            &mut th.stack,
            &mut th.frames,
            &mut th.top,
            f,
            &mut ctx,
        );
        ctx.exit
    }

    /// Starts the Lua function at `func`, called from Rust with the
    /// arguments up to the top, in the threaded interpreter without going
    /// through [`precall`](Self::precall) and [`execute`](Self::execute)
    /// (#116). It applies to a closure of [`State::closure_cache`] (its
    /// second miss caches it for the next call) while no hook or interrupt
    /// is set and the frame's 256-slot register window and
    /// stack fit, and then returns `Ok(true)`: the frame is pushed as by
    /// `precall` (marked `FRESH`) and run. A return of at most one result
    /// ends inside the threaded interpreter (`FastExit::FreshReturn`); any
    /// other exit goes to `execute` as its pending exit. `Ok(false)` changes
    /// nothing, and the caller takes the general path.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(super) fn call_lua_fresh(&mut self, func: usize, nresults: i32) -> Result<bool, LuaError> {
        let Value::LuaFunction(cl) = self.thread.stack[func] else {
            return Ok(false);
        };
        let slot = cl.index() as usize & CLOSURE_CACHE_MASK;
        let Some(cc) = self.closure_cache[slot].as_ref().filter(|cc| cc.cl == cl) else {
            // A function called only from Rust is never cached by `OP_CALL`.
            // Cache it on its second miss: a function called once (a
            // coroutine body, a `pcall` of a new closure) costs a store.
            if self.fresh_miss[slot] == Some(cl) {
                self.cache_closure(cl);
            } else {
                self.fresh_miss[slot] = Some(cl);
            }
            return Ok(false);
        };
        let th = &mut *self.thread;
        let base = func + 1;
        let fsize = usize::from(cc.maxstacksize);
        if th.hooks.mask != 0
            || self.interrupt.load(core::sync::atomic::Ordering::Relaxed)
            || base + 256 > th.stack.len()
            || th.stack.len() <= th.top + fsize + EXTRA_STACK
        {
            return Ok(false);
        }
        let nfixparams = usize::from(cc.numparams);
        let narg = th.top - base;
        th.push_frame(super::CallInfo::lua(
            func,
            base + fsize,
            nresults,
            cist::FRESH,
        ));
        if narg < nfixparams {
            let missing = nfixparams - narg;
            th.stack[th.top..th.top + missing].fill(Value::Nil);
            th.top += missing;
        }
        let mut f = Frame {
            ci: th.frames.len() - 1,
            base,
            pc: 0,
            cl,
            proto: cc.proto,
            uv0: cc.uv0,
            uv1: cc.uv1,
            uv_epoch: self.heap.upval_epoch,
        };
        #[cfg(test)]
        let no_gc_stress = !self.gc_stress && !self.gc_step_stress;
        #[cfg(not(test))]
        let no_gc_stress = true;
        let mut ctx = FastCtx {
            open_upvals: &mut th.open_upvals,
            thread_ref: self.thread_ref,
            interrupt: &self.interrupt,
            proto_cache: &self.proto_cache,
            closure_cache: &self.closure_cache,
            fast_stack_limit: th.stack.len().saturating_sub(260),
            tm_index: (
                self.tm_names[TagMethod::Index as usize],
                self.tm_hashes[TagMethod::Index as usize],
            ),
            fast_fns: &self.fast_fns,
            n_ccalls: &mut th.n_ccalls,
            tm_floor: &mut th.tm_floor,
            errfunc: &mut th.errfunc,
            pcall_nny: th.nny,
            tbc_empty: th.tbc.is_empty(),
            cont_empty: th.continuations.is_empty(),
            no_gc_stress,
            exit: FastExit::ReloadFrame,
        };
        super::threaded::exec_threaded_fresh(
            &mut self.heap,
            &mut th.stack,
            &mut th.frames,
            &mut th.top,
            &mut f,
            &mut ctx,
            &cc.data,
        );
        let exit = ctx.exit;
        if !matches!(exit, FastExit::FreshReturn) {
            self.execute_exit(&(f, exit))?;
        }
        Ok(true)
    }

    /// The rest of a run that [`call_lua_fresh`](Self::call_lua_fresh)
    /// started in the threaded interpreter, from `pending`, its first exit
    /// other than a fresh return. The run's `FRESH` frame, the one
    /// `call_lua_fresh` pushed, is found here rather than kept across the
    /// run, which cost every call from Rust a spilled register: the frames
    /// above it are the ones the run pushed before the exit. Out of line:
    /// most calls from Rust return without such an exit.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(never)]
    fn execute_exit(&mut self, pending: &(Frame, FastExit)) -> Result<(), LuaError> {
        let ci = pending.0.ci;
        let frames = &self.thread.frames;
        let base = (0..=ci)
            .rev()
            .find(|&c| frames[c].status & cist::FRESH != 0)
            .unwrap_or(0);
        self.execute_protected(base, ci, Some(pending))
    }

    /// Grows the stack so the frame at `base` has the threaded VM's 256-slot
    /// register window, unless that would exceed the memory limit (#111):
    /// the growth is speculative, so it never collects or fails, and the
    /// frame then runs in the switch VM. Out of line: it runs once per
    /// window, not per instruction.
    #[cfg(not(feature = "opcode-stats"))]
    #[inline(never)]
    fn grow_fast_window(&mut self, base: usize) {
        let len = self.thread.stack.len();
        let target = if base <= 8 {
            FAST_WINDOW_STACK_LEN
        } else {
            (base + 512).max(len + (len >> 1))
        };
        let grow_to = target.min(self.max_lua_stack + EXTRA_STACK);
        let extra = grow_to.saturating_sub(self.thread.stack.capacity()) * size_of::<Value>();
        if !self.has_headroom(extra) {
            return;
        }
        self.thread.stack.reserve_exact(grow_to - len);
        self.thread.stack.resize(grow_to, Value::Nil);
        self.thread.refresh_extra_bytes();
        self.heap.sync_running_thread(&self.thread);
    }

    /// Counts a backward jump of the switch loop (`OP_JMP` back,
    /// `OP_FORLOOP`, `OP_TFORLOOP`) on a stack without the threaded register
    /// window, and grows the window once the thread has taken
    /// [`WINDOW_AFTER_BACKJUMPS`] of them: the loop then runs in the threaded
    /// interpreter (and reaches the `jit` backedge trap) from its next
    /// iteration on. `run_fast_step` grows the window only on the main
    /// thread or a stack of at least 64 slots, and a fresh coroutine's
    /// stack is smaller, so without this loops inside coroutines never left
    /// the switch loop (#118). The threshold keeps coroutines that run no
    /// loop or only short ones at their small stacks without waiting for a
    /// collection to shrink them. Under a memory limit the growth stays
    /// speculative (`grow_fast_window`).
    #[cfg_attr(not(debug_assertions), inline(always))]
    #[cfg_attr(debug_assertions, inline(never))]
    fn grow_window_at_backjump(&mut self, base: usize) {
        #[cfg(not(feature = "opcode-stats"))]
        if base + 256 > self.thread.stack.len() {
            self.count_slow_backjump(base);
        }
        #[cfg(feature = "opcode-stats")]
        let _ = base;
    }

    /// The counting part of [`grow_window_at_backjump`](Self::grow_window_at_backjump).
    #[cfg(not(feature = "opcode-stats"))]
    #[inline(never)]
    fn count_slow_backjump(&mut self, base: usize) {
        let n = self.thread.slow_backjumps.saturating_add(1);
        self.thread.slow_backjumps = n;
        if n >= WINDOW_AFTER_BACKJUMPS && base + 256 <= self.max_lua_stack + EXTRA_STACK {
            self.grow_fast_window(base);
        }
    }

    /// Loads the active Lua frame `ci` and ensures its prototype is in
    /// `proto_cache`. Kept out-of-line in debug builds so `State::execute`'s
    /// frame stays small under 2 MiB stack depth tests.
    #[cfg_attr(debug_assertions, inline(never))]
    fn load_frame(&mut self, ci: usize, cached_epoch: &mut u32) -> Result<Frame, LuaError> {
        let (func_slot, savedpc) = {
            let frame = &self.thread.frames[ci];
            (frame.func, frame.savedpc as usize)
        };
        let Value::LuaFunction(cl) = self.thread.stack[func_slot] else {
            unreachable!("execute on a frame without a Lua function")
        };
        if self.heap.upval_epoch != *cached_epoch {
            *cached_epoch = self.heap.upval_epoch;
        }
        let (proto, uv0, uv1) = {
            let func = self.heap.get(cl)?;
            let (uv0, uv1) = func.upvals.first_two();
            (func.proto, uv0, uv1)
        };
        let cache_idx = proto.index() as usize & PROTO_CACHE_MASK;
        let cache_match =
            matches!(&self.proto_cache[cache_idx], Some((cached_p, _)) if *cached_p == proto);
        if !cache_match {
            let func = self.heap.get(cl)?;
            #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
            func.data.hotloops.classify_backedges(&func.data.proto.code);
            self.proto_cache[cache_idx] = Some((proto, func.data.clone()));
            self.proto_cache_filled |= 1u64 << cache_idx;
        }
        Ok(Frame {
            ci,
            base: func_slot + 1,
            pc: savedpc,
            cl,
            proto,
            uv0,
            uv1,
            uv_epoch: *cached_epoch,
        })
    }

    /// Clears [`State::closure_cache`] after `debug.upvaluejoin` mutates
    /// upvalues.
    #[cfg(not(feature = "opcode-stats"))]
    #[cold]
    #[inline(never)]
    pub(crate) fn clear_closure_cache(&mut self) {
        self.clear_closure_slots();
    }

    /// Empties the populated [`State::closure_cache`] slots, as recorded in
    /// [`State::closure_cache_filled`].
    #[cfg(not(feature = "opcode-stats"))]
    #[inline]
    pub(crate) fn clear_closure_slots(&mut self) {
        let mut filled = core::mem::take(&mut self.closure_cache_filled);
        while filled != 0 {
            self.closure_cache[filled.trailing_zeros() as usize] = None;
            filled &= filled - 1;
        }
    }

    /// Inserts the Lua closure at frame `ci` into [`State::closure_cache`].
    #[cfg(not(feature = "opcode-stats"))]
    #[cold]
    #[inline(never)]
    fn cache_frame_closure(&mut self, ci: usize) {
        if let Some(frame) = self.thread.frames.get(ci) {
            if let Some(&Value::LuaFunction(cl)) = self.thread.stack.get(frame.func) {
                self.cache_closure(cl);
            }
        }
    }

    /// Inserts `cl` into [`State::closure_cache`] if not already cached.
    #[cfg(not(feature = "opcode-stats"))]
    #[cold]
    #[inline(never)]
    fn cache_closure(&mut self, cl: Gc<LuaFunction>) {
        let idx = cl.index() as usize & CLOSURE_CACHE_MASK;
        if matches!(&self.closure_cache[idx], Some(cc) if cc.cl == cl) {
            return;
        }
        if let Ok(lf) = self.heap.get(cl) {
            let proto = lf.proto;
            let (uv0, uv1) = lf.upvals.first_two();
            #[cfg(feature = "jit")]
            lf.data.hotloops.classify_backedges(&lf.data.proto.code);
            let numparams = lf.data.proto.numparams;
            let maxstacksize = lf.data.proto.maxstacksize;
            let data = lf.data.clone();
            self.closure_cache[idx] = Some(CachedClosure {
                cl,
                proto,
                data,
                uv0,
                uv1,
                numparams,
                maxstacksize,
            });
            self.closure_cache_filled |= 1u128 << idx;
        }
    }

    /// Fetches `ProtoData` for `(cl, proto)` via `proto_cache`.
    #[cfg_attr(debug_assertions, inline(never))]
    fn fetch_proto_data(
        &mut self,
        cl: Gc<LuaFunction>,
        proto: Gc<LuaProto>,
    ) -> Result<Rc<ProtoData>, LuaError> {
        let cidx = proto.index() as usize & PROTO_CACHE_MASK;
        if let Some((cp, d)) = &self.proto_cache[cidx] {
            if *cp == proto {
                return Ok(d.clone());
            }
        }
        let rc = self.heap.get(cl)?.data.clone();
        #[cfg(all(feature = "jit", not(feature = "opcode-stats")))]
        rc.hotloops.classify_backedges(&rc.proto.code);
        self.proto_cache[cidx] = Some((proto, rc.clone()));
        self.proto_cache_filled |= 1u64 << cidx;
        Ok(rc)
    }

    /// Runs Lua functions, starting with frame `ci`, until a frame started
    /// by [`State::call`] returns (`luaV_execute`).
    ///
    /// The bodies of most opcodes are separate methods. This keeps the
    /// frame of `execute` small in unoptimized builds, where every local
    /// of every arm would get its own stack slot: the C-call limit
    /// ([`LUAI_MAXCCALLS`](super::LUAI_MAXCCALLS)) nests `execute`, and the
    /// nesting must fit the stack of a thread.
    #[inline(always)]
    pub(crate) fn execute(&mut self, ci: usize) -> Result<(), LuaError> {
        #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
        {
            self.execute_protected(ci, ci, None)
        }
        #[cfg(any(debug_assertions, feature = "opcode-stats"))]
        {
            self.execute_from(ci)
        }
    }

    /// [`execute_from`](Self::execute_from) `ci`, recovering from the errors
    /// inside the protected calls that the threaded interpreter runs as
    /// frames of its own (#159, [`cist::PCALLED`]): an error goes to the
    /// topmost such frame above frame `base`, the run's `FRESH` frame
    /// (`luaD_throw` to the innermost `luaD_rawrunprotected`), where
    /// [`recover_pcall_frame`](Self::recover_pcall_frame) returns `false`
    /// and the error object from its `pcall`, and the run goes on with the
    /// `pcall`'s caller. An inner run that returned an error left no such
    /// frame above its own `FRESH` frame, and the frames below `base`
    /// belong to an outer run. A run that continues after a yield
    /// (`unroll`) has none: they are pushed only where nothing can yield.
    /// On the way out of the loop, so a call costs no more than a `?`.
    #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
    #[inline(always)]
    pub(super) fn execute_protected(
        &mut self,
        base: usize,
        mut ci: usize,
        mut pending: Option<&(Frame, FastExit)>,
    ) -> Result<(), LuaError> {
        #[cfg(feature = "lib-coroutine")]
        let resume_base = self.flat_resumes.len();
        loop {
            match self.execute_from(
                ci,
                pending,
                #[cfg(feature = "lib-coroutine")]
                resume_base,
            ) {
                Ok(()) => {
                    #[cfg(feature = "lib-coroutine")]
                    if self.flat_resumes.len() > resume_base {
                        let nres = self.thread.top - 1;
                        match self.finish_flat_return_nres(nres) {
                            Ok(next_ci) => {
                                ci = next_ci;
                                pending = None;
                                continue;
                            }
                            Err(e) => {
                                ci = self.recover_in_run(base, resume_base, e)?;
                                pending = None;
                                continue;
                            }
                        }
                    }
                    return Ok(());
                }
                Err(e) => {
                    #[cfg(feature = "lib-coroutine")]
                    let has_flat = self.flat_resumes.len() > resume_base;
                    #[cfg(not(feature = "lib-coroutine"))]
                    let has_flat = false;
                    if e.passes_protected() && !has_flat {
                        return Err(e);
                    }
                    ci = self.recover_in_run(
                        base,
                        #[cfg(feature = "lib-coroutine")]
                        resume_base,
                        e,
                    )?;
                    pending = None;
                }
            }
        }
    }

    /// Materializes the omitted Rust `CallInfo` frame on a resumer thread `co`
    /// that is waiting in [`State::flat_resumes`] (#162), so `debug.traceback`,
    /// `debug.getinfo`, and `debug.getlocal`/`setlocal` see the exact same
    /// `[C]` frame as the general path.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    pub(crate) fn materialize_flat_frame(&mut self, co: Gc<Thread>) {
        for flat in &mut self.flat_resumes {
            let idx = flat.resumer_idx as usize;
            if self.resumers.get(idx) == Some(&co) && !flat.frame_pushed() {
                if let Ok(th) = self.heap.get_mut(co) {
                    let func = flat.func as usize;
                    let first = func + 1 + usize::from(flat.is_resume());
                    th.push_frame(crate::value::CallInfo::rust(
                        func,
                        first,
                        i32::from(flat.nresults),
                        cist::C,
                    ));
                    flat.flags |= FLAT_FRAME_PUSHED;
                }
            }
        }
    }

    /// Attempts a flat coroutine switch inside [`execute_from`](Self::execute_from)
    /// (#162, `lua_resume`, `auxresume`, `luaB_auxwrap`). Swaps `f` with the
    /// target's parked frame in place when resuming a yielded coroutine.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn try_flat_resume(
        &mut self,
        f: &mut Frame,
        co: Gc<Thread>,
        func: usize,
        first: usize,
        narg: usize,
        nresults: i32,
        flags: u8,
    ) -> Result<Option<crate::heap::FlatResumeStart>, LuaError> {
        let is_tfor = flags & FLAT_TFOR != 0;
        let extra_c = u32::from(is_tfor);
        if co == self.thread_ref || self.thread.n_ccalls + 1 + extra_c >= self.max_c_calls {
            return Ok(None);
        }
        let ci_resumer = f.ci;
        #[cfg(test)]
        let gc_due = self.gc_stress
            || self.gc_step_stress
            || self.heap.should_collect()
            || self.heap.memory_limit().is_some();
        #[cfg(not(test))]
        let gc_due = self.heap.should_collect() || self.heap.memory_limit().is_some();
        let mut frame_pushed = false;
        if gc_due {
            self.thread.top = first + narg;
            if is_tfor {
                self.thread.n_ccalls += 1;
            }
            self.thread
                .push_frame(crate::value::CallInfo::rust(func, first, nresults, cist::C));
            self.check_gc()?;
            if self.thread.hooks.mask != 0 {
                self.thread.frames.pop();
                if is_tfor {
                    self.thread.n_ccalls -= 1;
                }
                return Ok(None);
            }
            frame_pushed = true;
        } else if is_tfor {
            self.thread.n_ccalls += 1;
        }
        let n_ccalls = self.thread.n_ccalls;
        let start = self.heap.switch_thread_flat_resume(
            self.thread_ref,
            co,
            &mut self.thread,
            f,
            first,
            narg,
            n_ccalls,
            self.max_lua_stack,
        )?;
        match start {
            crate::heap::FlatResumeStart::Fallback => {
                if frame_pushed {
                    self.thread.frames.pop();
                }
                if is_tfor {
                    self.thread.n_ccalls -= 1;
                }
                Ok(None)
            }
            start => {
                let resumer_idx = self.resumers.len() as u32;
                self.resumers.push(self.thread_ref);
                self.thread_ref = co;
                self.flat_resumes.push(FlatResume {
                    func: func as u32,
                    ci: ci_resumer as u32,
                    resumer_idx,
                    nresults: nresults as i16,
                    flags: flags | if frame_pushed { FLAT_FRAME_PUSHED } else { 0 },
                });
                Ok(Some(start))
            }
        }
    }

    /// Cold path for [`Heap::switch_thread_flat_yield`] /
    /// [`Heap::switch_thread_flat_return`] when the resumer has hooks enabled
    /// or its stack overflowed (`"too many results to resume"`).
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[cold]
    #[inline(never)]
    fn finish_flat_return_slow(
        &mut self,
        flat: FlatResume,
        co: Gc<Thread>,
        nres: usize,
        outcome: crate::heap::FlatReturnOutcome,
    ) -> Result<(), LuaError> {
        let resumer_ci = flat.ci as usize;
        match outcome {
            crate::heap::FlatReturnOutcome::DoneReload => {
                if flat.frame_pushed() {
                    self.thread.frames.pop();
                }
                if flat.is_tfor() {
                    self.thread.n_ccalls -= 1;
                }
                Ok(())
            }
            crate::heap::FlatReturnOutcome::NeedPoscall => {
                if !flat.frame_pushed() {
                    let func = flat.func as usize;
                    let first = func + 1 + usize::from(flat.is_resume());
                    self.thread.push_frame(crate::value::CallInfo::rust(
                        func,
                        first,
                        i32::from(flat.nresults),
                        cist::C,
                    ));
                }
                if flat.is_resume() {
                    let first = self.thread.top - nres;
                    self.thread.stack[first - 1] = Value::Boolean(true);
                    self.poscall(resumer_ci + 1, nres + 1)?;
                } else {
                    self.poscall(resumer_ci + 1, nres)?;
                }
                if flat.is_tfor() {
                    self.thread.n_ccalls -= 1;
                }
                Ok(())
            }
            crate::heap::FlatReturnOutcome::Overflow => {
                self.heap.get_mut(co)?.clear_dead();
                if !flat.frame_pushed() {
                    let func = flat.func as usize;
                    let first = func + 1 + usize::from(flat.is_resume());
                    self.thread.push_frame(crate::value::CallInfo::rust(
                        func,
                        first,
                        i32::from(flat.nresults),
                        cist::C,
                    ));
                }
                let msg = self.heap.new_string(b"too many results to resume");
                self.push(Value::String(msg))?;
                if flat.is_resume() {
                    let first = self.thread.top - 1;
                    self.thread.stack[first - 1] = Value::Boolean(false);
                    self.poscall(resumer_ci + 1, 2)?;
                    Ok(())
                } else {
                    Err(super::corolib::finish_aux_wrap_error(self, co)?)
                }
            }
            crate::heap::FlatReturnOutcome::Done => unreachable!(),
        }
    }

    /// Pops one [`FlatResume`] boundary and delivers `nres` values from the
    /// running coroutine to its resumer, returning the resumer's frame index.
    #[cfg(all(
        not(debug_assertions),
        not(feature = "opcode-stats"),
        feature = "lib-coroutine"
    ))]
    #[inline(never)]
    pub(super) fn finish_flat_return_nres(&mut self, nres: usize) -> Result<usize, LuaError> {
        let flat = self.flat_resumes.pop().expect("flat resume boundary");
        let co = self.thread_ref;
        let prev = self.resumers.pop().expect("resumer exists");
        let outcome = self.heap.switch_thread_flat_return(
            co,
            prev,
            &mut self.thread,
            nres,
            flat.func as usize,
            i32::from(flat.nresults),
            flat.is_resume(),
            self.max_lua_stack,
        )?;
        self.thread_ref = prev;
        if outcome == crate::heap::FlatReturnOutcome::DoneReload {
            if flat.frame_pushed() {
                self.thread.frames.pop();
            }
            if flat.is_tfor() {
                self.thread.n_ccalls -= 1;
            }
            return Ok(flat.ci as usize);
        }
        self.finish_flat_return_slow(flat, co, nres, outcome)?;
        Ok(flat.ci as usize)
    }

    /// The body of [`execute`](Self::execute). In release builds `pending`
    /// is a frame that [`call_lua_fresh`](Self::call_lua_fresh) ran in the
    /// threaded interpreter, with the exit it ended with other than a fresh
    /// return: the loop starts by handling that exit, as if `run_fast_step`
    /// had returned it. It is a reference so that the usual `None` costs a
    /// null test per frame and per fast step, not a copy (#116).
    fn execute_from(
        &mut self,
        mut ci: usize,
        #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))] mut pending: Option<&(
            Frame,
            FastExit,
        )>,
        #[cfg(all(
            not(debug_assertions),
            not(feature = "opcode-stats"),
            feature = "lib-coroutine"
        ))]
        resume_base: usize,
    ) -> Result<(), LuaError> {
        #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
        let mut cached_epoch = match pending {
            Some((f, _)) => f.uv_epoch,
            None => self.heap.upval_epoch,
        };
        #[cfg(any(debug_assertions, feature = "opcode-stats"))]
        let mut cached_epoch = self.heap.upval_epoch;
        let mut slow_data: Option<(Gc<LuaProto>, Rc<ProtoData>)> = None;
        'frame: loop {
            // `startfunc` and `returning`. A pending exit belongs to the first
            // frame and its first fast step, which follow without a `continue`.
            #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
            let mut f = match pending {
                Some((f, _)) => *f,
                None => self.load_frame(ci, &mut cached_epoch)?,
            };
            #[cfg(any(debug_assertions, feature = "opcode-stats"))]
            let mut f = self.load_frame(ci, &mut cached_epoch)?;
            // Hooks or an interrupt (`trap`, `luaG_tracecall`).
            let mut trap = self.hook_trap();
            if self.thread.hooks.mask != 0 && !self.trace_call(ci)? {
                trap = false; // until `OP_VARARGPREP` refreshes it
            }
            loop {
                #[cfg(all(not(debug_assertions), not(feature = "opcode-stats")))]
                let exit = match pending.take() {
                    Some((_, exit)) => Some(*exit),
                    None => self.run_fast_step(&mut f, trap),
                };
                #[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
                let exit = self.run_fast_step(&mut f, trap);
                #[cfg(not(feature = "opcode-stats"))]
                #[cfg_attr(
                    any(debug_assertions, not(feature = "lib-coroutine")),
                    allow(unused_mut, clippy::never_loop)
                )]
                let slow_i = if let Some(mut exit) = exit {
                    loop {
                        ci = f.ci;
                        match exit {
                            FastExit::ReloadFrame => {
                                self.thread.frames[ci].savedpc = f.pc as u32;
                                self.cache_frame_closure(ci);
                                continue 'frame;
                            }
                            FastExit::Trap => {
                                trap = true;
                                break None;
                            }
                            FastExit::Stale => return Err(LuaError::stale()),
                            #[cfg(all(not(debug_assertions), feature = "lib-coroutine"))]
                            FastExit::CoResume(call_i, rh) => {
                                let ra = f.base + arg_a(call_i) as usize;
                                let b = arg_b(call_i) as usize;
                                let nresults = arg_c(call_i) as i32 - 1;
                                self.thread.frames[ci].savedpc = f.pc as u32;
                                let mut resumed = None;
                                if b >= 2 {
                                    if let Value::Thread(co) = self.thread.stack[ra + 1] {
                                        resumed = self.try_flat_resume(
                                            &mut f,
                                            co,
                                            ra,
                                            ra + 2,
                                            b - 2,
                                            nresults,
                                            FLAT_RESUME,
                                        )?;
                                    }
                                }
                                match resumed {
                                    Some(crate::heap::FlatResumeStart::Yielded) => {
                                        cached_epoch = f.uv_epoch;
                                    }
                                    Some(crate::heap::FlatResumeStart::Fresh) => {
                                        ci = 1;
                                        continue 'frame;
                                    }
                                    _ => {
                                        self.thread.top = ra + b;
                                        self.precall_rust_fast(rh, ra, nresults, 0)?;
                                        if self.heap.upval_epoch != cached_epoch {
                                            continue 'frame;
                                        }
                                        trap = self.hook_trap();
                                        break None;
                                    }
                                }
                            }
                            FastExit::RustCall(call_i, rh) => {
                                let ra = f.base + arg_a(call_i) as usize;
                                let b = arg_b(call_i) as usize;
                                let nresults = arg_c(call_i) as i32 - 1;
                                self.thread.frames[ci].savedpc = f.pc as u32;
                                #[cfg(all(not(debug_assertions), feature = "lib-coroutine"))]
                                {
                                    let (rf, has_closure, wrap_co) = {
                                        let function = self.heap.get(rh)?;
                                        let wrap_co = if core::ptr::fn_addr_eq(
                                            function.func,
                                            super::corolib::aux_wrap as crate::value::RustFn,
                                        ) {
                                            match function.upvalues {
                                                crate::value::RustUpvals::Inline1(
                                                    [Value::Thread(co)],
                                                ) => Some(co),
                                                _ => None,
                                            }
                                        } else {
                                            None
                                        };
                                        (function.func, function.closure.is_some(), wrap_co)
                                    };
                                    let resumed = match wrap_co {
                                        Some(co) => self.try_flat_resume(
                                            &mut f,
                                            co,
                                            ra,
                                            ra + 1,
                                            b - 1,
                                            nresults,
                                            0,
                                        )?,
                                        None => None,
                                    };
                                    match resumed {
                                        Some(crate::heap::FlatResumeStart::Yielded) => {
                                            cached_epoch = f.uv_epoch;
                                        }
                                        Some(crate::heap::FlatResumeStart::Fresh) => {
                                            ci = 1;
                                            continue 'frame;
                                        }
                                        _ => {
                                            self.thread.top = ra + b;
                                            self.precall_rust_resolved(
                                                rh,
                                                rf,
                                                has_closure,
                                                ra,
                                                nresults,
                                                0,
                                            )?;
                                            if self.heap.upval_epoch != cached_epoch {
                                                continue 'frame;
                                            }
                                            trap = self.hook_trap();
                                            break None;
                                        }
                                    }
                                }
                                #[cfg(any(debug_assertions, not(feature = "lib-coroutine")))]
                                {
                                    self.thread.top = ra + b;
                                    self.precall_rust_fast(rh, ra, nresults, 0)?;
                                    if self.heap.upval_epoch != cached_epoch {
                                        continue 'frame;
                                    }
                                    trap = self.hook_trap();
                                    break None;
                                }
                            }
                            FastExit::TForRustCall(tf_i, rh) => {
                                let ra = f.base + arg_a(tf_i) as usize;
                                let nresults = arg_c(tf_i) as i32;
                                self.thread.frames[ci].savedpc = f.pc as u32;
                                #[cfg(all(not(debug_assertions), feature = "lib-coroutine"))]
                                {
                                    let (rf, has_closure, wrap_co) = {
                                        let function = self.heap.get(rh)?;
                                        let wrap_co = if core::ptr::fn_addr_eq(
                                            function.func,
                                            super::corolib::aux_wrap as crate::value::RustFn,
                                        ) {
                                            match function.upvalues {
                                                crate::value::RustUpvals::Inline1(
                                                    [Value::Thread(co)],
                                                ) => Some(co),
                                                _ => None,
                                            }
                                        } else {
                                            None
                                        };
                                        (function.func, function.closure.is_some(), wrap_co)
                                    };
                                    let resumed = match wrap_co {
                                        Some(co) => self.try_flat_resume(
                                            &mut f,
                                            co,
                                            ra + 3,
                                            ra + 4,
                                            2,
                                            nresults,
                                            FLAT_TFOR,
                                        )?,
                                        None => None,
                                    };
                                    match resumed {
                                        Some(crate::heap::FlatResumeStart::Yielded) => {
                                            cached_epoch = f.uv_epoch;
                                        }
                                        Some(crate::heap::FlatResumeStart::Fresh) => {
                                            ci = 1;
                                            continue 'frame;
                                        }
                                        _ => {
                                            self.thread.top = ra + 6;
                                            self.thread.n_ccalls += 1;
                                            if self.thread.n_ccalls >= self.max_c_calls {
                                                self.check_stack(0)?;
                                                self.check_cstack()?;
                                            }
                                            self.precall_rust_resolved(
                                                rh,
                                                rf,
                                                has_closure,
                                                ra + 3,
                                                nresults,
                                                0,
                                            )?;
                                            self.thread.n_ccalls -= 1;
                                            if self.heap.upval_epoch != cached_epoch {
                                                continue 'frame;
                                            }
                                            trap = self.hook_trap();
                                            break None;
                                        }
                                    }
                                }
                                #[cfg(any(debug_assertions, not(feature = "lib-coroutine")))]
                                {
                                    self.thread.top = ra + 6;
                                    self.thread.n_ccalls += 1;
                                    if self.thread.n_ccalls >= self.max_c_calls {
                                        self.check_stack(0)?;
                                        self.check_cstack()?;
                                    }
                                    self.precall_rust_fast(rh, ra + 3, nresults, 0)?;
                                    self.thread.n_ccalls -= 1;
                                    if self.heap.upval_epoch != cached_epoch {
                                        continue 'frame;
                                    }
                                    trap = self.hook_trap();
                                    break None;
                                }
                            }
                            #[cfg(not(debug_assertions))]
                            FastExit::TailRustCall(tc_i) => {
                                self.thread.frames[ci].savedpc = f.pc as u32;
                                let ra = f.base + arg_a(tc_i) as usize;
                                let b = arg_b(tc_i) as usize;
                                self.thread.top = ra + b;
                                let n = self.precall_rust(ra, -1, 0)?;
                                let status = self.thread.frames[ci].status;
                                self.poscall(ci, n)?;
                                if status & cist::FRESH != 0 {
                                    return Ok(());
                                }
                                ci -= 1;
                                if status & cist::TMRES != 0 {
                                    self.finish_tm_return(ci)?;
                                }
                                if status & cist::PCALLED != 0 {
                                    self.finish_pcall_frame(ci)?;
                                    ci -= 1;
                                }
                                continue 'frame;
                            }
                            #[cfg(not(debug_assertions))]
                            FastExit::SlowOp(si) => break Some(si),
                            // The threaded VM finishes fresh returns itself
                            // (`FastExit::FreshReturn`); `exec_fast` bails.
                            #[cfg(debug_assertions)]
                            FastExit::SlowOp(si) => match self.fast_exit_return(&f, si)? {
                                Some(true) => return Ok(()),
                                Some(false) => {
                                    ci -= 1;
                                    continue 'frame;
                                }
                                None => break Some(si),
                            },
                            #[cfg(not(debug_assertions))]
                            FastExit::FreshReturn => {
                                #[cfg(feature = "lib-coroutine")]
                                if self.flat_resumes.len() > resume_base {
                                    let nres = self.thread.top - 1;
                                    ci = self.finish_flat_return_nres(nres)?;
                                    continue 'frame;
                                }
                                return Ok(());
                            }
                            // The safe point of the Rust call (`precall_rust_fast`),
                            // then the yield `op_yield` prepared (#161).
                            #[cfg(not(debug_assertions))]
                            FastExit::Yield(nres) => {
                                #[cfg(test)]
                                let gc_due = self.gc_stress
                                    || self.gc_step_stress
                                    || self.heap.should_collect()
                                    || self.heap.memory_limit().is_some();
                                #[cfg(not(test))]
                                let gc_due = self.heap.should_collect()
                                    || self.heap.memory_limit().is_some();
                                if gc_due {
                                    self.check_gc()?;
                                }
                                #[cfg(feature = "lib-coroutine")]
                                if self.flat_resumes.len() > resume_base {
                                    let nres = nres as usize;
                                    self.thread.status = crate::value::ThreadStatus::Yield;
                                    let flat =
                                        self.flat_resumes.pop().expect("flat resume boundary");
                                    let co = self.thread_ref;
                                    let prev = self.resumers.pop().expect("resumer exists");
                                    let outcome = self.heap.switch_thread_flat_yield(
                                        co,
                                        prev,
                                        &mut self.thread,
                                        &mut f,
                                        nres,
                                        flat.func as usize,
                                        i32::from(flat.nresults),
                                        flat.is_resume(),
                                        self.max_lua_stack,
                                    )?;
                                    self.thread_ref = prev;
                                    if outcome == crate::heap::FlatReturnOutcome::Done {
                                        if flat.flags & (FLAT_TFOR | FLAT_FRAME_PUSHED) != 0 {
                                            if flat.frame_pushed() {
                                                self.thread.frames.pop();
                                            }
                                            if flat.is_tfor() {
                                                self.thread.n_ccalls -= 1;
                                            }
                                        }
                                        if self.heap.upval_epoch == f.uv_epoch {
                                            cached_epoch = f.uv_epoch;
                                        } else {
                                            ci = flat.ci as usize;
                                            continue 'frame;
                                        }
                                    } else {
                                        self.finish_flat_return_slow(flat, co, nres, outcome)?;
                                        ci = flat.ci as usize;
                                        continue 'frame;
                                    }
                                } else {
                                    if self.thread.frames.len() == 3 {
                                        self.thread.parked = Some(f);
                                    }
                                    return Err(LuaError {
                                        status: super::error::Status::Yield,
                                    });
                                }
                                #[cfg(not(feature = "lib-coroutine"))]
                                {
                                    let _ = nres;
                                    if self.thread.frames.len() == 3 {
                                        self.thread.parked = Some(f);
                                    }
                                    return Err(LuaError {
                                        status: super::error::Status::Yield,
                                    });
                                }
                            }
                            #[cfg(not(debug_assertions))]
                            FastExit::Resume => break None,
                            #[cfg(not(debug_assertions))]
                            FastExit::WindowSwitch => {
                                unreachable!("WindowSwitch is handled inside exec_threaded")
                            }
                        }
                        #[cfg(all(not(debug_assertions), feature = "lib-coroutine"))]
                        {
                            if !self.interrupt.load(core::sync::atomic::Ordering::Relaxed) {
                                exit = self.run_threaded_direct(&mut f);
                                continue;
                            }
                            ci = f.ci;
                            trap = true;
                            break None;
                        }
                    }
                } else {
                    None
                };
                #[cfg(not(feature = "opcode-stats"))]
                if slow_i.is_none()
                    && !trap
                    && self.thread.hooks.mask == 0
                    && f.base + 256 <= self.thread.stack.len()
                    && self.heap.upval_epoch == f.uv_epoch
                {
                    continue;
                }
                #[cfg(feature = "opcode-stats")]
                let slow_i: Option<u32> = None;

                let data: &ProtoData = {
                    if !matches!(&slow_data, Some((p, _)) if *p == f.proto) {
                        let rc = self.fetch_proto_data(f.cl, f.proto)?;
                        slow_data = Some((f.proto, rc));
                    }
                    slow_data.as_ref().unwrap().1.as_ref()
                };
                let code = &data.proto.code[..];
                let k = &data.constants[..];
                let kh = &data.const_hashes[..];
                let i = match slow_i {
                    Some(si) => si,
                    None => {
                        if trap {
                            trap = self.trace_exec(ci, f.pc, code)?;
                        }
                        let fetched = code[f.pc];
                        f.pc += 1;
                        fetched
                    }
                };
                let opcode = (i & 0x7f) as u8;
                #[cfg(feature = "opcode-stats")]
                self.opcode_stats.record(OpCode::ALL[opcode as usize]);
                match opcode {
                    op::Move => {
                        let ra = f.base + arg_a(i) as usize;
                        let rb = f.base + arg_b(i) as usize;
                        self.thread.stack[ra] = self.thread.stack[rb];
                        continue;
                    }
                    op::LoadI => {
                        self.thread.stack[f.base + arg_a(i) as usize] =
                            Value::Integer(i64::from(arg_sbx(i)));
                        continue;
                    }
                    op::LoadF => {
                        self.thread.stack[f.base + arg_a(i) as usize] =
                            Value::Float(f64::from(arg_sbx(i)));
                        continue;
                    }
                    op::LoadK => {
                        self.thread.stack[f.base + arg_a(i) as usize] = k[arg_bx(i) as usize];
                        continue;
                    }
                    op::LoadKX => {
                        self.thread.stack[f.base + arg_a(i) as usize] =
                            k[arg_ax(code[f.pc]) as usize];
                        f.pc += 1;
                        continue;
                    }
                    op::LoadFalse => {
                        self.thread.stack[f.base + arg_a(i) as usize] = Value::Boolean(false);
                        continue;
                    }
                    op::LFalseSkip => {
                        self.thread.stack[f.base + arg_a(i) as usize] = Value::Boolean(false);
                        f.pc += 1;
                        continue;
                    }
                    op::LoadTrue => {
                        self.thread.stack[f.base + arg_a(i) as usize] = Value::Boolean(true);
                        continue;
                    }
                    op::LoadNil => {
                        let first = f.base + arg_a(i) as usize;
                        let last = first + arg_b(i) as usize;
                        self.thread.stack[first..=last].fill(Value::Nil);
                        continue;
                    }
                    op::GetUpval => self.op_get_upval(&f, i),
                    op::SetUpval => self.op_set_upval(&f, i),
                    op::GetTabUp => self.op_get_tab_up(&f, k, kh, i, &mut trap),
                    op::GetField => self.op_get_field(&f, k, kh, i, &mut trap),
                    op::OpSelf => self.op_self(&f, k, kh, i, &mut trap),
                    op::GetI => self.op_get_i(&f, i, &mut trap),
                    op::GetTable => self.op_get_table(&f, i, &mut trap),
                    op::SetTabUp => self.op_set_tab_up(&f, k, kh, i, &mut trap),
                    op::SetField => self.op_set_field(&f, k, kh, i, &mut trap),
                    op::SetI => self.op_set_i(&f, k, i, &mut trap),
                    op::SetTable => self.op_set_table(&f, k, i, &mut trap),
                    op::NewTable => self.op_newtable(&mut f, code, i, &mut trap),
                    // Arithmetic and bitwise opcodes: when done, skip the
                    // following `OP_MMBIN*`; else that tries the metamethod.
                    op::AddI => {
                        f.pc += usize::from(self.op_addi(f.base, i));
                        continue;
                    }
                    op::Add => {
                        f.pc += usize::from(self.op_add(f.base, i));
                        continue;
                    }
                    op::Sub => {
                        f.pc += usize::from(self.op_sub(f.base, i));
                        continue;
                    }
                    op::Mul => {
                        f.pc += usize::from(self.op_mul(f.base, i));
                        continue;
                    }
                    op::Mod => self.op_arith_rr(&mut f, i, ArithOp::Mod),
                    op::Pow => self.op_arith_rr(&mut f, i, ArithOp::Pow),
                    op::Div => {
                        f.pc += usize::from(self.op_div(f.base, i));
                        continue;
                    }
                    op::IDiv => self.op_arith_rr(&mut f, i, ArithOp::IDiv),
                    op::AddK => {
                        f.pc += usize::from(self.op_add_k(f.base, k, i));
                        continue;
                    }
                    op::SubK => {
                        f.pc += usize::from(self.op_sub_k(f.base, k, i));
                        continue;
                    }
                    op::MulK => {
                        f.pc += usize::from(self.op_mul_k(f.base, k, i));
                        continue;
                    }
                    op::ModK => self.op_arith_rk(&mut f, k, i, ArithOp::Mod),
                    op::PowK => self.op_arith_rk(&mut f, k, i, ArithOp::Pow),
                    op::DivK => {
                        f.pc += usize::from(self.op_div_k(f.base, k, i));
                        continue;
                    }
                    op::IDivK => self.op_arith_rk(&mut f, k, i, ArithOp::IDiv),
                    op::BAnd => {
                        f.pc += usize::from(self.op_bitwise_rr(f.base, i, ArithOp::BAnd));
                        continue;
                    }
                    op::BOr => {
                        f.pc += usize::from(self.op_bitwise_rr(f.base, i, ArithOp::BOr));
                        continue;
                    }
                    op::BXor => {
                        f.pc += usize::from(self.op_bitwise_rr(f.base, i, ArithOp::BXor));
                        continue;
                    }
                    op::Shl => {
                        f.pc += usize::from(self.op_bitwise_rr(f.base, i, ArithOp::Shl));
                        continue;
                    }
                    op::Shr => {
                        f.pc += usize::from(self.op_bitwise_rr(f.base, i, ArithOp::Shr));
                        continue;
                    }
                    op::BAndK => {
                        f.pc += usize::from(self.op_bitwise_rk(f.base, k, i, ArithOp::BAnd));
                        continue;
                    }
                    op::BOrK => {
                        f.pc += usize::from(self.op_bitwise_rk(f.base, k, i, ArithOp::BOr));
                        continue;
                    }
                    op::BXorK => {
                        f.pc += usize::from(self.op_bitwise_rk(f.base, k, i, ArithOp::BXor));
                        continue;
                    }
                    op::ShlI => {
                        f.pc += usize::from(self.op_shift_imm(f.base, i, OpCode::ShlI));
                        continue;
                    }
                    op::ShrI => {
                        f.pc += usize::from(self.op_shift_imm(f.base, i, OpCode::ShrI));
                        continue;
                    }
                    op::MmBin => self.op_mmbin(&f, k, i, OpCode::MmBin, code[f.pc - 2], &mut trap),
                    op::MmBinI => {
                        self.op_mmbin(&f, k, i, OpCode::MmBinI, code[f.pc - 2], &mut trap)
                    }
                    op::MmBinK => {
                        self.op_mmbin(&f, k, i, OpCode::MmBinK, code[f.pc - 2], &mut trap)
                    }
                    op::Not => {
                        let v = self.reg(f.base, arg_b(i));
                        self.set_reg(f.base, arg_a(i), Value::Boolean(is_false(v)));
                        continue;
                    }
                    op::Unm => self.op_unary(&f, i, OpCode::Unm, &mut trap),
                    op::BNot => self.op_unary(&f, i, OpCode::BNot, &mut trap),
                    op::Len => self.op_unary(&f, i, OpCode::Len, &mut trap),
                    op::Concat => self.op_misc(&f, data, i, OpCode::Concat, &mut trap),
                    op::Close => self.op_misc(&f, data, i, OpCode::Close, &mut trap),
                    op::Tbc => self.op_misc(&f, data, i, OpCode::Tbc, &mut trap),
                    op::Closure => self.op_misc(&f, data, i, OpCode::Closure, &mut trap),
                    op::Vararg => self.op_misc(&f, data, i, OpCode::Vararg, &mut trap),
                    op::GetVarg => self.op_misc(&f, data, i, OpCode::GetVarg, &mut trap),
                    op::ErrNNil => self.op_misc(&f, data, i, OpCode::ErrNNil, &mut trap),
                    op::TForCall => self.op_tforcall(&mut f, data, i, &mut trap),
                    op::Jmp => {
                        let sj = arg_sj(i);
                        f.pc = f.pc.wrapping_add_signed(sj as isize);
                        if sj < 0 {
                            self.grow_window_at_backjump(f.base);
                        }
                        // Lets an interrupt stop a tight loop (`dojump`).
                        trap = self.hook_trap();
                        continue;
                    }
                    op::Test => {
                        let cond = !is_false(self.reg(f.base, arg_a(i)));
                        trap = self.do_cond_jump(&mut f.pc, code, i, cond);
                        continue;
                    }
                    op::Eq => self.op_cond(&mut f, k, code, i, OpCode::Eq, &mut trap),
                    op::Lt => self.op_cond(&mut f, k, code, i, OpCode::Lt, &mut trap),
                    op::Le => self.op_cond(&mut f, k, code, i, OpCode::Le, &mut trap),
                    op::EqK => self.op_cond(&mut f, k, code, i, OpCode::EqK, &mut trap),
                    op::EqI => {
                        let x = self.thread.stack[f.base + arg_a(i) as usize];
                        self.op_cond_i(&mut f, code, i, OpCode::EqI, x, &mut trap)
                    }
                    op::LtI => {
                        let x = self.thread.stack[f.base + arg_a(i) as usize];
                        self.op_cond_i(&mut f, code, i, OpCode::LtI, x, &mut trap)
                    }
                    op::LeI => {
                        let x = self.thread.stack[f.base + arg_a(i) as usize];
                        self.op_cond_i(&mut f, code, i, OpCode::LeI, x, &mut trap)
                    }
                    op::GtI => {
                        let x = self.thread.stack[f.base + arg_a(i) as usize];
                        self.op_cond_i(&mut f, code, i, OpCode::GtI, x, &mut trap)
                    }
                    op::GeI => {
                        let x = self.thread.stack[f.base + arg_a(i) as usize];
                        self.op_cond_i(&mut f, code, i, OpCode::GeI, x, &mut trap)
                    }
                    op::TestSet => {
                        let rb = self.reg(f.base, arg_b(i));
                        let cond = !is_false(rb);
                        if cond == (arg_k(i) != 0) {
                            self.set_reg(f.base, arg_a(i), rb);
                        }
                        trap = self.do_cond_jump(&mut f.pc, code, i, cond);
                        continue;
                    }
                    op::Call => {
                        self.thread.frames[ci].savedpc = f.pc as u32;
                        let ra = f.base + arg_a(i) as usize;
                        let b = arg_b(i) as usize;
                        if b != 0 {
                            self.thread.top = ra + b; // the top marks the arguments
                        } // else the previous instruction set the top
                        let target = self.thread.stack[ra];
                        if self.thread.hooks.mask == 0 {
                            if matches!(target, Value::LuaFunction(cl) if cl == f.cl) {
                                let fsize = usize::from(data.proto.maxstacksize);
                                let nfixparams = usize::from(data.proto.numparams);
                                ci = self.op_call_self(&mut f, ra, fsize, nfixparams, i)?;
                                continue;
                            }
                            if let Value::LuaFunction(target_cl) = target {
                                if self.heap.upval_epoch == cached_epoch {
                                    if let Ok(lf) = self.heap.get(target_cl) {
                                        let target_proto = lf.proto;
                                        let (uv0, uv1) = lf.upvals.first_two();
                                        let target_idx =
                                            target_proto.index() as usize & PROTO_CACHE_MASK;
                                        if let Some((cached_p, target_data)) =
                                            &self.proto_cache[target_idx]
                                        {
                                            if *cached_p == target_proto {
                                                let fsize =
                                                    usize::from(target_data.proto.maxstacksize);
                                                let nfixparams =
                                                    usize::from(target_data.proto.numparams);
                                                ci = self.op_call_self(
                                                    &mut f, ra, fsize, nfixparams, i,
                                                )?;
                                                f.cl = target_cl;
                                                f.proto = target_proto;
                                                f.uv0 = uv0;
                                                f.uv1 = uv1;
                                                #[cfg(not(feature = "opcode-stats"))]
                                                self.cache_closure(target_cl);
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(new) = self.precall(ra, arg_c(i) as i32 - 1)? {
                            ci = new; // a Lua function: run it in this loop
                            #[cfg(not(feature = "opcode-stats"))]
                            self.cache_frame_closure(ci);
                            continue 'frame;
                        }
                        if self.heap.upval_epoch != cached_epoch {
                            continue 'frame;
                        }
                        trap = self.hook_trap(); // a Rust call; nothing else to do
                        continue;
                    }
                    op::TailCall => {
                        let status = self.thread.frames[f.ci].status;
                        match self.op_tailcall(&f, i)? {
                            None => {
                                #[cfg(not(feature = "opcode-stats"))]
                                self.cache_frame_closure(ci);
                                continue 'frame; // run the callee in this frame
                            }
                            Some(true) => return Ok(()),
                            Some(false) => {
                                ci -= 1; // continue with the caller
                                if status & cist::TMRES != 0 {
                                    self.finish_tm_return(ci)?;
                                }
                                if status & cist::PCALLED != 0 {
                                    self.finish_pcall_frame(ci)?;
                                    ci -= 1;
                                }
                                continue 'frame;
                            }
                        }
                    }
                    op::Return | op::Return0 | op::Return1 => {
                        let op = match opcode {
                            op::Return0 => OpCode::Return0,
                            op::Return1 => OpCode::Return1,
                            _ => OpCode::Return,
                        };
                        let status = self.thread.frames[f.ci].status;
                        if self.op_return(&f, i, op)? {
                            #[cfg(all(
                                not(debug_assertions),
                                not(feature = "opcode-stats"),
                                feature = "lib-coroutine"
                            ))]
                            if self.flat_resumes.len() > resume_base {
                                let nres = self.thread.top - 1;
                                ci = self.finish_flat_return_nres(nres)?;
                                continue 'frame;
                            }
                            return Ok(());
                        }
                        ci -= 1;
                        if status & cist::TMRES != 0 {
                            self.finish_tm_return(ci)?;
                        }
                        if status & cist::PCALLED != 0 {
                            self.finish_pcall_frame(ci)?;
                            ci -= 1;
                        }
                        let caller_frame = &self.thread.frames[ci];
                        let caller_func = caller_frame.func;
                        let caller_pc = caller_frame.savedpc as usize;
                        if self.heap.upval_epoch == cached_epoch {
                            let caller_val = self.thread.stack[caller_func];
                            if matches!(caller_val, Value::LuaFunction(cl) if cl == f.cl) {
                                f.ci = ci;
                                f.base = caller_func + 1;
                                f.pc = caller_pc;
                                continue;
                            }
                            if let Value::LuaFunction(caller_cl) = caller_val {
                                if let Ok(lf) = self.heap.get(caller_cl) {
                                    let caller_proto = lf.proto;
                                    let (uv0, uv1) = lf.upvals.first_two();
                                    let caller_idx =
                                        caller_proto.index() as usize & PROTO_CACHE_MASK;
                                    if matches!(
                                        &self.proto_cache[caller_idx],
                                        Some((cached_p, _)) if *cached_p == caller_proto
                                    ) {
                                        f.ci = ci;
                                        f.base = caller_func + 1;
                                        f.pc = caller_pc;
                                        f.cl = caller_cl;
                                        f.proto = caller_proto;
                                        f.uv0 = uv0;
                                        f.uv1 = uv1;
                                        #[cfg(not(feature = "opcode-stats"))]
                                        self.cache_closure(caller_cl);
                                        continue;
                                    }
                                }
                            }
                        }
                        continue 'frame;
                    }
                    op::ForLoop => {
                        if self.op_forloop(f.base, i) {
                            f.pc -= arg_bx(i) as usize; // jump back
                            self.grow_window_at_backjump(f.base);
                        }
                        trap = self.hook_trap(); // allows an interrupt to break the loop
                        continue;
                    }
                    op::ForPrep => self.op_forprep(&mut f, i, &mut trap),
                    op::TForPrep => {
                        self.op_tforprep(&mut f, i, &mut trap)?;
                        // `goto l_tforcall`: no hook check for the `OP_TFORCALL`.
                        // Without a line or count hook the check is invisible,
                        // and the threaded interpreter runs the `OP_TFORCALL`
                        // (Rust iterators without the slow path) and the
                        // `OP_TFORLOOP` (with the `jit` backedge trap). Verified
                        // binary chunks may jump elsewhere; then the next
                        // instruction is fetched normally too.
                        let i = code[f.pc];
                        if !self.line_or_count_hooked() || (i & 0x7f) as u8 != op::TForCall {
                            continue;
                        }
                        f.pc += 1;
                        #[cfg(feature = "opcode-stats")]
                        self.opcode_stats.record(OpCode::TForCall);
                        self.op_tforcall(&mut f, data, i, &mut trap)
                    }
                    op::TForLoop => {
                        if !self.reg(f.base, arg_a(i) + 3).is_nil() {
                            f.pc -= arg_bx(i) as usize; // continue the loop
                            self.grow_window_at_backjump(f.base);
                        }
                        trap = self.hook_trap();
                        continue;
                    }
                    op::SetList => self.op_setlist(&mut f, code, i),
                    op::VarargPrep => self.op_varargprep(&mut f, data, &mut trap),
                    op::ExtraArg => unreachable!("OP_EXTRAARG is never executed"),
                    _ => unreachable!("invalid opcode {opcode}"),
                }?;
            }
        }
    }
}

/// `u32` opcode constants for [`exec_fast`] so matching `i & 0x7f` stays 32-bit
/// and avoids an extra 8-bit truncation/mask pair in the dispatch header.
#[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
mod op32 {
    use crate::compile::opcodes::op;
    pub const MOVE: u32 = op::Move as u32;
    pub const LOADI: u32 = op::LoadI as u32;
    pub const LOADF: u32 = op::LoadF as u32;
    pub const LOADK: u32 = op::LoadK as u32;
    pub const LOADKX: u32 = op::LoadKX as u32;
    pub const LOADFALSE: u32 = op::LoadFalse as u32;
    pub const LFALSESKIP: u32 = op::LFalseSkip as u32;
    pub const LOADTRUE: u32 = op::LoadTrue as u32;
    pub const LOADNIL: u32 = op::LoadNil as u32;
    pub const GETUPVAL: u32 = op::GetUpval as u32;
    pub const SETUPVAL: u32 = op::SetUpval as u32;
    pub const GETTABUP: u32 = op::GetTabUp as u32;
    pub const GETTABLE: u32 = op::GetTable as u32;
    pub const GETI: u32 = op::GetI as u32;
    pub const GETFIELD: u32 = op::GetField as u32;
    pub const SETTABUP: u32 = op::SetTabUp as u32;
    pub const SETTABLE: u32 = op::SetTable as u32;
    pub const SETI: u32 = op::SetI as u32;
    pub const SETFIELD: u32 = op::SetField as u32;
    pub const NEWTABLE: u32 = op::NewTable as u32;
    pub const OPSELF: u32 = op::OpSelf as u32;
    pub const ADDI: u32 = op::AddI as u32;
    pub const ADDK: u32 = op::AddK as u32;
    pub const SUBK: u32 = op::SubK as u32;
    pub const MULK: u32 = op::MulK as u32;
    pub const MODK: u32 = op::ModK as u32;
    pub const DIVK: u32 = op::DivK as u32;
    pub const IDIVK: u32 = op::IDivK as u32;
    pub const BANDK: u32 = op::BAndK as u32;
    pub const BORK: u32 = op::BOrK as u32;
    pub const BXORK: u32 = op::BXorK as u32;
    pub const SHLI: u32 = op::ShlI as u32;
    pub const SHRI: u32 = op::ShrI as u32;
    pub const ADD: u32 = op::Add as u32;
    pub const SUB: u32 = op::Sub as u32;
    pub const MUL: u32 = op::Mul as u32;
    pub const MOD: u32 = op::Mod as u32;
    pub const DIV: u32 = op::Div as u32;
    pub const IDIV: u32 = op::IDiv as u32;
    pub const BAND: u32 = op::BAnd as u32;
    pub const BOR: u32 = op::BOr as u32;
    pub const BXOR: u32 = op::BXor as u32;
    pub const SHL: u32 = op::Shl as u32;
    pub const SHR: u32 = op::Shr as u32;
    pub const UNM: u32 = op::Unm as u32;
    pub const BNOT: u32 = op::BNot as u32;
    pub const NOT: u32 = op::Not as u32;
    pub const LEN: u32 = op::Len as u32;
    pub const JMP: u32 = op::Jmp as u32;
    pub const EQ: u32 = op::Eq as u32;
    pub const LT: u32 = op::Lt as u32;
    pub const LE: u32 = op::Le as u32;
    pub const EQK: u32 = op::EqK as u32;
    pub const EQI: u32 = op::EqI as u32;
    pub const LTI: u32 = op::LtI as u32;
    pub const LEI: u32 = op::LeI as u32;
    pub const GTI: u32 = op::GtI as u32;
    pub const GEI: u32 = op::GeI as u32;
    pub const TEST: u32 = op::Test as u32;
    pub const TESTSET: u32 = op::TestSet as u32;
    pub const CALL: u32 = op::Call as u32;
    pub const TAILCALL: u32 = op::TailCall as u32;
    pub const RETURN: u32 = op::Return as u32;
    pub const RETURN0: u32 = op::Return0 as u32;
    pub const RETURN1: u32 = op::Return1 as u32;
    pub const FORLOOP: u32 = op::ForLoop as u32;
    pub const TFORCALL: u32 = op::TForCall as u32;
    pub const TFORLOOP: u32 = op::TForLoop as u32;
    pub const SETLIST: u32 = op::SetList as u32;
    pub const CLOSURE: u32 = op::Closure as u32;
}

/// Reason the fast interpreter returned to [`State::execute`].
#[cfg(not(feature = "opcode-stats"))]
#[derive(Clone, Copy)]
pub(super) enum FastExit {
    ReloadFrame,
    Trap,
    Stale,
    RustCall(u32, Gc<RustFunction>),
    #[cfg(all(not(debug_assertions), feature = "lib-coroutine"))]
    CoResume(u32, Gc<RustFunction>),
    TForRustCall(u32, Gc<RustFunction>),
    #[cfg(not(debug_assertions))]
    TailRustCall(u32),
    SlowOp(u32),
    /// Internal signal from threaded `OP_CALL`/`OP_RETURN*` handlers to re-split
    /// the 256-slot register window at the updated `vm.base`.
    #[cfg(not(debug_assertions))]
    WindowSwitch,
    /// A frame started by `State::call` returned inside the threaded VM,
    /// results in place: `execute` is done.
    #[cfg(not(debug_assertions))]
    FreshReturn,
    /// `coroutine.yield` (#161): its frame is pushed and its count of
    /// yielded values carried directly; `execute` raises or delivers the yield.
    #[cfg(not(debug_assertions))]
    Yield(u32),
    /// Not an exit: the pending state with which a resume starts the
    /// frame the threaded interpreter parked at its yield (#161).
    #[cfg(not(debug_assertions))]
    Resume,
}

/// Tight, unhooked inner dispatch loop operating on a 256-slot `[Value; 256]`
/// register window split-borrowed from `stack`.
///
/// Every register index (`u8`, `0..=255`) accesses `regs` with zero bounds
/// checks, zero `base +` additions, and zero `stack.ptr`/`stack.len` reloads.
/// Cold paths (metamethods, Rust calls, allocations, errors, hooks) return
/// `FastExit::SlowOp(i)` so their machinery stays out of this loop's register
/// allocation and instruction cache footprint.
#[cfg(not(feature = "opcode-stats"))]
pub(super) struct FastCtx<'a> {
    pub(super) open_upvals: &'a mut Vec<(usize, Gc<Upvalue>)>,
    pub(super) thread_ref: Gc<Thread>,
    pub(super) interrupt: &'a AtomicBool,
    pub(super) proto_cache: &'a [Option<CachedProto>; PROTO_CACHE_SIZE],
    pub(super) closure_cache: &'a [Option<CachedClosure>; CLOSURE_CACHE_SIZE],
    pub(super) fast_stack_limit: usize,
    pub(super) tm_index: (Gc<LuaString>, u32),
    /// [`State::fast_fns`], the built-ins `OP_CALL` may run in place.
    pub(super) fast_fns: &'a super::FastFns,
    /// The running thread's `n_ccalls`, which a metamethod frame the
    /// threaded interpreter pushes counts in (#150).
    pub(super) n_ccalls: &'a mut u32,
    /// The running thread's `tm_floor` (#150).
    pub(super) tm_floor: &'a mut usize,
    /// The running thread's message handler slot, which a protected call
    /// the threaded interpreter pushes sets and restores (#159).
    pub(super) errfunc: &'a mut usize,
    /// The running thread's `nny`: `pcall` and `xpcall` run as frames of the
    /// threaded interpreter only where it is not 0, where nothing can yield,
    /// so that those frames never outlive a yield (#159).
    pub(super) pcall_nny: u32,
    pub(super) tbc_empty: bool,
    pub(super) cont_empty: bool,
    pub(super) no_gc_stress: bool,
    #[cfg(not(debug_assertions))]
    pub(super) exit: FastExit,
}

/// Out-of-line fast path for table `__index` metatable chains inside the fast
/// interpreter. Walks up to 8 table-to-table `__index` hops without leaving
/// the fast loop.
#[cfg(not(feature = "opcode-stats"))]
#[inline(never)]
pub(super) fn fast_index_chain(
    heap: &Heap,
    mut mt_h: Gc<Table>,
    s: Gc<LuaString>,
    hash: u32,
    tm_index: (Gc<LuaString>, u32),
) -> Option<Value> {
    let flag = 1 << (TagMethod::Index as u8);
    for _ in 0..8 {
        let mt = heap.get(mt_h).ok()?;
        let tm = mt.fast_tm(tm_index.0, tm_index.1, flag);
        let Value::Table(target_h) = tm else {
            return tm.is_nil().then_some(Value::Nil);
        };
        let target = heap.get(target_h).ok()?;
        let v = target.get_short_str(s, hash);
        if !v.is_nil() {
            return Some(v);
        }
        match target.metatable() {
            Some(next_mt) => mt_h = next_mt,
            None => return Some(Value::Nil),
        }
    }
    None
}

/// Out-of-line helper for `OP_CLOSURE` inside `exec_fast` so closure
/// construction doesn't add register pressure to the hot dispatch loop.
#[cfg(not(feature = "opcode-stats"))]
#[inline(never)]
pub(super) fn fast_closure(
    heap: &mut Heap,
    open_upvals: &mut Vec<(usize, Gc<Upvalue>)>,
    thread_ref: Gc<Thread>,
    cur_data: &ProtoData,
    f: &Frame,
    base: usize,
    i: u32,
) -> Option<Value> {
    // At most the closure and two new open upvalues (`nups <= 2` below).
    const MAX_BYTES: usize = size_of::<LuaFunction>() + 2 * size_of::<Upvalue>();
    // No collection due and room under the memory limit: the slow path's
    // `check_gc` (and its `check_memory(0)`) would pass (#111).
    if heap.debt() <= 256 || !heap.has_headroom(MAX_BYTES) {
        return None;
    }
    let bx = (i >> 15) as usize;
    let child_p = cur_data.protos[bx];
    let proto_obj = heap.get(child_p).ok()?;
    let nups = proto_obj.data.proto.upvalues.len();
    if nups > 2 || (nups > 0 && open_upvals.len() + nups > open_upvals.capacity()) {
        return None;
    }
    let child_data = proto_obj.data.clone();
    let mut resolve_uv = |desc: &crate::compile::proto::UpvalDesc| -> Option<Gc<Upvalue>> {
        let idx = usize::from(desc.idx);
        if desc.instack {
            let level = base + idx;
            let mut pos = open_upvals.len();
            while pos > 0 {
                let (slot, uv) = open_upvals[pos - 1];
                if slot == level {
                    return Some(uv);
                }
                if slot < level {
                    break;
                }
                pos -= 1;
            }
            let uv = heap.alloc(Upvalue::Open {
                thread: thread_ref,
                index: level,
            });
            if pos == open_upvals.len() {
                open_upvals.push((level, uv));
            } else {
                open_upvals.insert(pos, (level, uv));
            }
            Some(uv)
        } else {
            match idx {
                0 => f.uv0,
                1 => f.uv1,
                _ => heap.get(f.cl).ok().map(|cl| cl.upvals[idx]),
            }
        }
    };
    let upvals = match nups {
        0 => crate::value::Upvals::Inline0,
        1 => crate::value::Upvals::Inline1([resolve_uv(&child_data.proto.upvalues[0])?]),
        2 => crate::value::Upvals::Inline2([
            resolve_uv(&child_data.proto.upvalues[0])?,
            resolve_uv(&child_data.proto.upvalues[1])?,
        ]),
        _ => return None,
    };
    let cl = heap.alloc(LuaFunction {
        proto: child_p,
        data: child_data,
        upvals,
    });
    Some(Value::LuaFunction(cl))
}

/// Out-of-line helper for closing open upvalues on `OP_RETURN k=1` inside
/// `exec_fast`.
#[cfg(not(feature = "opcode-stats"))]
#[inline(never)]
pub(super) fn fast_close_upvals(
    heap: &mut Heap,
    open_upvals: &mut Vec<(usize, Gc<Upvalue>)>,
    regs: &[Value; 256],
    base: usize,
) -> Option<bool> {
    while let Some(&(slot, uv)) = open_upvals.last() {
        if slot < base {
            break;
        }
        let off = slot - base;
        if off >= 256 {
            return None; // fall back to SlowOp
        }
        open_upvals.pop();
        if heap.close_upvalue(uv, regs[off]).is_err() {
            return Some(false); // stale
        }
    }
    Some(true)
}

#[cfg(all(debug_assertions, not(feature = "opcode-stats")))]
#[inline(never)]
fn exec_fast(
    heap: &mut Heap,
    stack: &mut [Value],
    frames: &mut Vec<CallInfo>,
    top: &mut usize,
    f: &mut Frame,
    ctx: &mut FastCtx<'_>,
) -> FastExit {
    let mut ci = f.ci;
    let mut base = f.base;
    let mut pc = f.pc;
    let init_idx = f.proto.index() as usize & PROTO_CACHE_MASK;
    let Some((init_p, init_data)) = &ctx.proto_cache[init_idx] else {
        return FastExit::ReloadFrame;
    };
    if *init_p != f.proto {
        return FastExit::ReloadFrame;
    }
    let mut cur_data = init_data;
    let mut code = &cur_data.proto.code[..];

    macro_rules! fast_arith_rr {
        ($regs:expr, $pc:expr, $i:expr, |$x:ident, $y:ident| $int:expr, $op:tt) => {{
            let a = (($i >> 7) & 0xff) as usize;
            let b = (($i >> 16) & 0xff) as usize;
            let c = ($i >> 24) as usize;
            match ($regs[b], $regs[c]) {
                (Value::Integer($x), Value::Integer($y)) => {
                    $regs[a] = $int;
                    $pc += 1;
                }
                (Value::Float($x), Value::Float($y)) => {
                    $regs[a] = Value::Float($x $op $y);
                    $pc += 1;
                }
                (Value::Integer($x), Value::Float($y)) => {
                    $regs[a] = Value::Float($x as f64 $op $y);
                    $pc += 1;
                }
                (Value::Float($x), Value::Integer($y)) => {
                    $regs[a] = Value::Float($x $op $y as f64);
                    $pc += 1;
                }
                _ => {}
            }
        }};
    }

    macro_rules! fast_arith_rk {
        ($regs:expr, $k:expr, $pc:expr, $i:expr, |$x:ident, $y:ident| $int:expr, $op:tt) => {{
            let a = (($i >> 7) & 0xff) as usize;
            let b = (($i >> 16) & 0xff) as usize;
            let c = ($i >> 24) as usize;
            if let Some(&v2) = $k.get(c) {
                match (v2, $regs[b]) {
                    (Value::Integer($y), Value::Integer($x)) => {
                        $regs[a] = $int;
                        $pc += 1;
                    }
                    (Value::Float($y), Value::Float($x)) => {
                        $regs[a] = Value::Float($x $op $y);
                        $pc += 1;
                    }
                    (Value::Float($y), Value::Integer($x)) => {
                        $regs[a] = Value::Float($x as f64 $op $y);
                        $pc += 1;
                    }
                    (Value::Integer($y), Value::Float($x)) => {
                        $regs[a] = Value::Float($x $op $y as f64);
                        $pc += 1;
                    }
                    _ => {}
                }
            }
        }};
    }

    macro_rules! fast_cond_jump {
        ($regs:expr, $code:expr, $pc:expr, $i:expr, $cond:expr) => {{
            if $cond != (($i & (1 << 15)) != 0) {
                $pc += 1;
            } else {
                let ni = $code[$pc];
                let sj = arg_sj(ni);
                $pc = $pc.wrapping_add_signed(sj as isize + 1);
                if sj < 0 {
                    if ctx.interrupt.load(Ordering::Relaxed) {
                        f.ci = ci;
                        f.base = base;
                        f.pc = $pc;
                        return FastExit::Trap;
                    }
                    #[cfg(feature = "jit")]
                    if !cur_data
                        .hotloops
                        .should_skip($pc, super::hotloop::BackedgeKind::Jump)
                    {
                        if let super::hotloop::ExecOutcome::JumpTo(target) =
                            super::hotloop::unpack_outcome(super::hotloop::on_backedge(
                                cur_data,
                                super::hotloop::pack_kind_instr(
                                    super::hotloop::BackedgeKind::Jump,
                                    ni,
                                ),
                                $pc,
                                $regs,
                                heap,
                                ctx.interrupt,
                            ))
                        {
                            $pc = target;
                            if ctx.interrupt.load(Ordering::Relaxed) {
                                f.ci = ci;
                                f.base = base;
                                f.pc = $pc;
                                return FastExit::Trap;
                            }
                        }
                    }
                }
            }
        }};
    }

    'window: loop {
        let (below, from_base) = stack.split_at_mut(base);
        let Some((regs, _)) = from_base.split_first_chunk_mut::<256>() else {
            f.ci = ci;
            f.base = base;
            f.pc = pc;
            return FastExit::ReloadFrame;
        };
        loop {
            let i = code[pc];
            pc += 1;
            match i & 0x7f {
                op32::MOVE => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    regs[a] = regs[b];
                }
                op32::LOADI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    regs[a] = Value::Integer(i64::from(arg_sbx(i)));
                }
                op32::LOADF => {
                    let a = ((i >> 7) & 0xff) as usize;
                    regs[a] = Value::Float(f64::from(arg_sbx(i)));
                }
                op32::LOADK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    regs[a] = cur_data.constants[(i >> 15) as usize];
                }
                op32::LOADKX => {
                    let a = ((i >> 7) & 0xff) as usize;
                    regs[a] = cur_data.constants[arg_ax(code[pc]) as usize];
                    pc += 1;
                }
                op32::LOADFALSE => {
                    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(false);
                }
                op32::LFALSESKIP => {
                    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(false);
                    pc += 1;
                }
                op32::LOADTRUE => {
                    regs[((i >> 7) & 0xff) as usize] = Value::Boolean(true);
                }
                op32::LOADNIL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    if a + b < 256 {
                        regs[a..=a + b].fill(Value::Nil);
                    } else {
                        f.ci = ci;
                        f.base = base;
                        f.pc = pc;
                        return FastExit::SlowOp(i);
                    }
                }
                op32::GETUPVAL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let uv = match b {
                        0 => f.uv0,
                        1 => f.uv1,
                        _ => None,
                    };
                    let uv = match uv {
                        Some(uv) => uv,
                        None => match heap.get(f.cl) {
                            Ok(cl) => cl.upvals[b],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                    };
                    let v = match heap.get(uv) {
                        Ok(&Upvalue::Closed(v)) => v,
                        Ok(&Upvalue::Open { thread, index }) => {
                            if thread == ctx.thread_ref {
                                if index < below.len() {
                                    below[index]
                                } else {
                                    regs[(index - below.len()) & 0xff]
                                }
                            } else {
                                match heap.get(thread) {
                                    Ok(th) => th.stack[index],
                                    Err(_) => {
                                        f.ci = ci;
                                        f.base = base;
                                        f.pc = pc;
                                        return FastExit::Stale;
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Stale;
                        }
                    };
                    regs[a] = v;
                }
                op32::SETUPVAL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let uv = match b {
                        0 => f.uv0,
                        1 => f.uv1,
                        _ => None,
                    };
                    let uv = match uv {
                        Some(uv) => uv,
                        None => match heap.get(f.cl) {
                            Ok(cl) => cl.upvals[b],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                    };
                    let v = regs[a];
                    match heap.upvalue_set(uv, v) {
                        Ok(None) => {}
                        Ok(Some((thread, index))) => {
                            if thread == ctx.thread_ref {
                                if index < below.len() {
                                    below[index] = v;
                                } else {
                                    regs[(index - below.len()) & 0xff] = v;
                                }
                            } else {
                                match heap.get_mut(thread) {
                                    Ok(th) => th.stack[index] = v,
                                    Err(_) => {
                                        f.ci = ci;
                                        f.base = base;
                                        f.pc = pc;
                                        return FastExit::Stale;
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Stale;
                        }
                    }
                }
                op32::GETTABUP => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    let uv = match b {
                        0 => f.uv0,
                        1 => f.uv1,
                        _ => None,
                    };
                    let uv = match uv {
                        Some(uv) => uv,
                        None => match heap.get(f.cl) {
                            Ok(cl) => cl.upvals[b],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                    };
                    let t = match heap.get(uv) {
                        Ok(&Upvalue::Closed(v)) => v,
                        Ok(&Upvalue::Open { thread, index }) if thread == ctx.thread_ref => {
                            if index < below.len() {
                                below[index]
                            } else {
                                regs[(index - below.len()) & 0xff]
                            }
                        }
                        Ok(&Upvalue::Open { thread, index }) => match heap.get(thread) {
                            Ok(th) => th.stack[index],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                        Err(_) => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Stale;
                        }
                    };
                    if let Value::Table(h) = t {
                        if let Some(&Some((s, hash))) = cur_data.const_hashes.get(c) {
                            match heap.get(h) {
                                Ok(table) => {
                                    let v = table.get_short_str(s, hash);
                                    if !v.is_nil() {
                                        regs[a] = v;
                                        continue;
                                    }
                                    if table.metatable().is_none() {
                                        regs[a] = Value::Nil;
                                        continue;
                                    }
                                }
                                Err(_) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::GETFIELD => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let Value::Table(h) = regs[b] {
                        if let Some(&Some((s, hash))) = cur_data.const_hashes.get(c) {
                            match heap.get(h) {
                                Ok(table) => {
                                    let v = table.get_short_str(s, hash);
                                    if !v.is_nil() {
                                        regs[a] = v;
                                        continue;
                                    }
                                    match table.metatable() {
                                        None => {
                                            regs[a] = Value::Nil;
                                            continue;
                                        }
                                        Some(mt_h) => {
                                            if let Some(v) =
                                                fast_index_chain(heap, mt_h, s, hash, ctx.tm_index)
                                            {
                                                regs[a] = v;
                                                continue;
                                            }
                                        }
                                    }
                                }
                                Err(_) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::OPSELF => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if a < 255 {
                        let t = regs[b];
                        regs[a + 1] = t;
                        if let Value::Table(h) = t {
                            if let Some(&Some((s, hash))) = cur_data.const_hashes.get(c) {
                                match heap.get(h) {
                                    Ok(table) => {
                                        let v = table.get_short_str(s, hash);
                                        if !v.is_nil() {
                                            regs[a] = v;
                                            continue;
                                        }
                                        match table.metatable() {
                                            None => {
                                                regs[a] = Value::Nil;
                                                continue;
                                            }
                                            Some(mt_h) => {
                                                if let Some(v) = fast_index_chain(
                                                    heap,
                                                    mt_h,
                                                    s,
                                                    hash,
                                                    ctx.tm_index,
                                                ) {
                                                    regs[a] = v;
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                    Err(_) => {
                                        f.ci = ci;
                                        f.base = base;
                                        f.pc = pc;
                                        return FastExit::Stale;
                                    }
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::GETI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let key = i64::from(i >> 24);
                    if let Value::Table(h) = regs[b] {
                        match heap.get(h) {
                            Ok(table) => {
                                let v = table.get_int(key);
                                if !v.is_nil() {
                                    regs[a] = v;
                                    continue;
                                }
                                if table.metatable().is_none() {
                                    regs[a] = Value::Nil;
                                    continue;
                                }
                            }
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::GETTABLE => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let Value::Table(h) = regs[b] {
                        if let Value::Integer(key) = regs[c] {
                            match heap.get(h) {
                                Ok(table) => {
                                    let v = table.get_int(key);
                                    if !v.is_nil() {
                                        regs[a] = v;
                                        continue;
                                    }
                                    if table.metatable().is_none() {
                                        regs[a] = Value::Nil;
                                        continue;
                                    }
                                }
                                Err(_) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                            }
                        } else {
                            let key = regs[c];
                            match heap.table_get(h, key) {
                                Ok(v) if !v.is_nil() => {
                                    regs[a] = v;
                                    continue;
                                }
                                Ok(_) => {
                                    if let Ok(table) = heap.get(h) {
                                        if table.metatable().is_none() {
                                            regs[a] = Value::Nil;
                                            continue;
                                        }
                                    }
                                }
                                Err(_) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::SETFIELD => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let Value::Table(h) = regs[a] {
                        let v = if (i & (1 << 15)) != 0 {
                            cur_data.constants[c]
                        } else {
                            regs[c]
                        };
                        if let Some(&Some((s, hash))) = cur_data.const_hashes.get(b) {
                            if let Ok(true) = heap.table_fast_set_short_str(h, s, hash, v) {
                                continue;
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::SETTABUP => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    let v = if (i & (1 << 15)) != 0 {
                        cur_data.constants[c]
                    } else {
                        regs[c]
                    };
                    let uv = match a {
                        0 => f.uv0,
                        1 => f.uv1,
                        _ => None,
                    };
                    let uv = match uv {
                        Some(uv) => uv,
                        None => match heap.get(f.cl) {
                            Ok(cl) => cl.upvals[a],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                    };
                    let t = match heap.get(uv) {
                        Ok(&Upvalue::Closed(t)) => t,
                        Ok(&Upvalue::Open { thread, index }) if thread == ctx.thread_ref => {
                            if index < below.len() {
                                below[index]
                            } else {
                                regs[(index - below.len()) & 0xff]
                            }
                        }
                        Ok(&Upvalue::Open { thread, index }) => match heap.get(thread) {
                            Ok(th) => th.stack[index],
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                        Err(_) => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Stale;
                        }
                    };
                    if let Value::Table(h) = t {
                        if let Some(&Some((s, hash))) = cur_data.const_hashes.get(b) {
                            if let Ok(true) = heap.table_fast_set_short_str(h, s, hash, v) {
                                continue;
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::SETI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = i64::from((i >> 16) & 0xff);
                    let c = (i >> 24) as usize;
                    if let Value::Table(h) = regs[a] {
                        let v = if (i & (1 << 15)) != 0 {
                            cur_data.constants[c]
                        } else {
                            regs[c]
                        };
                        if let Ok(true) = heap.table_fast_set_int(h, b, v) {
                            continue;
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::SETTABLE => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let Value::Table(h) = regs[a] {
                        let v = if (i & (1 << 15)) != 0 {
                            cur_data.constants[c]
                        } else {
                            regs[c]
                        };
                        let res = match regs[b] {
                            Value::Integer(key) => heap.table_fast_set_int(h, key, v),
                            key => heap.table_fast_set(h, key, v),
                        };
                        if let Ok(true) = res {
                            continue;
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::ADDI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let imm = arg_sc(i);
                    match regs[b] {
                        Value::Integer(x) => {
                            regs[a] = Value::Integer(x.wrapping_add(i64::from(imm)));
                            pc += 1;
                        }
                        Value::Float(x) => {
                            regs[a] = Value::Float(x + f64::from(imm));
                            pc += 1;
                        }
                        _ => {}
                    }
                }
                op32::ADD => {
                    fast_arith_rr!(regs, pc, i, |x, y| Value::Integer(x.wrapping_add(y)), +)
                }
                op32::SUB => {
                    fast_arith_rr!(regs, pc, i, |x, y| Value::Integer(x.wrapping_sub(y)), -)
                }
                op32::MUL => {
                    fast_arith_rr!(regs, pc, i, |x, y| Value::Integer(x.wrapping_mul(y)), *)
                }
                op32::DIV => {
                    fast_arith_rr!(regs, pc, i, |x, y| Value::Float(x as f64 / y as f64), /)
                }
                op32::ADDK => {
                    fast_arith_rk!(
                        regs,
                        cur_data.constants,
                        pc,
                        i,
                        |x, y| Value::Integer(x.wrapping_add(y)),
                        +
                    )
                }
                op32::SUBK => {
                    fast_arith_rk!(
                        regs,
                        cur_data.constants,
                        pc,
                        i,
                        |x, y| Value::Integer(x.wrapping_sub(y)),
                        -
                    )
                }
                op32::MULK => {
                    fast_arith_rk!(
                        regs,
                        cur_data.constants,
                        pc,
                        i,
                        |x, y| Value::Integer(x.wrapping_mul(y)),
                        *
                    )
                }
                op32::DIVK => {
                    fast_arith_rk!(
                        regs,
                        cur_data.constants,
                        pc,
                        i,
                        |x, y| Value::Float(x as f64 / y as f64),
                        /
                    )
                }
                op32::IDIV => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    match (regs[b], regs[c]) {
                        (Value::Integer(x), Value::Integer(y)) => {
                            if let Some(r) = idiv(x, y) {
                                regs[a] = Value::Integer(r);
                                pc += 1;
                            } else {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::SlowOp(i);
                            }
                        }
                        (Value::Float(x), Value::Float(y)) => {
                            regs[a] = Value::Float(floor(x / y));
                            pc += 1;
                        }
                        (Value::Integer(x), Value::Float(y)) => {
                            regs[a] = Value::Float(floor(x as f64 / y));
                            pc += 1;
                        }
                        (Value::Float(x), Value::Integer(y)) => {
                            regs[a] = Value::Float(floor(x / y as f64));
                            pc += 1;
                        }
                        _ => {}
                    }
                }
                op32::IDIVK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    match (cur_data.constants[c], regs[b]) {
                        (Value::Integer(y), Value::Integer(x)) => {
                            if let Some(r) = idiv(x, y) {
                                regs[a] = Value::Integer(r);
                                pc += 1;
                            } else {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::SlowOp(i);
                            }
                        }
                        (Value::Float(y), Value::Float(x)) => {
                            regs[a] = Value::Float(floor(x / y));
                            pc += 1;
                        }
                        (Value::Float(y), Value::Integer(x)) => {
                            regs[a] = Value::Float(floor(x as f64 / y));
                            pc += 1;
                        }
                        (Value::Integer(y), Value::Float(x)) => {
                            regs[a] = Value::Float(floor(x / y as f64));
                            pc += 1;
                        }
                        _ => {}
                    }
                }
                op32::MOD => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    match (regs[b], regs[c]) {
                        (Value::Integer(x), Value::Integer(y)) => {
                            if let Some(r) = imod(x, y) {
                                regs[a] = Value::Integer(r);
                                pc += 1;
                            } else {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::SlowOp(i);
                            }
                        }
                        (Value::Float(x), Value::Float(y)) => {
                            regs[a] = Value::Float(fmod(x, y));
                            pc += 1;
                        }
                        (Value::Integer(x), Value::Float(y)) => {
                            regs[a] = Value::Float(fmod(x as f64, y));
                            pc += 1;
                        }
                        (Value::Float(x), Value::Integer(y)) => {
                            regs[a] = Value::Float(fmod(x, y as f64));
                            pc += 1;
                        }
                        _ => {}
                    }
                }
                op32::MODK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    match (cur_data.constants[c], regs[b]) {
                        (Value::Integer(y), Value::Integer(x)) => {
                            if let Some(r) = imod(x, y) {
                                regs[a] = Value::Integer(r);
                                pc += 1;
                            } else {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::SlowOp(i);
                            }
                        }
                        (Value::Float(y), Value::Float(x)) => {
                            regs[a] = Value::Float(fmod(x, y));
                            pc += 1;
                        }
                        (Value::Float(y), Value::Integer(x)) => {
                            regs[a] = Value::Float(fmod(x as f64, y));
                            pc += 1;
                        }
                        (Value::Integer(y), Value::Float(x)) => {
                            regs[a] = Value::Float(fmod(x, y as f64));
                            pc += 1;
                        }
                        _ => {}
                    }
                }
                op32::BAND => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
                        regs[a] = Value::Integer(x & y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], regs[c]) {
                        regs[a] = Value::Integer(x & y);
                        pc += 1;
                    }
                }
                op32::BOR => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
                        regs[a] = Value::Integer(x | y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], regs[c]) {
                        regs[a] = Value::Integer(x | y);
                        pc += 1;
                    }
                }
                op32::BXOR => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
                        regs[a] = Value::Integer(x ^ y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], regs[c]) {
                        regs[a] = Value::Integer(x ^ y);
                        pc += 1;
                    }
                }
                op32::BANDK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    let kc = cur_data.constants[c];
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], kc) {
                        regs[a] = Value::Integer(x & y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], kc) {
                        regs[a] = Value::Integer(x & y);
                        pc += 1;
                    }
                }
                op32::BORK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    let kc = cur_data.constants[c];
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], kc) {
                        regs[a] = Value::Integer(x | y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], kc) {
                        regs[a] = Value::Integer(x | y);
                        pc += 1;
                    }
                }
                op32::BXORK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    let kc = cur_data.constants[c];
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], kc) {
                        regs[a] = Value::Integer(x ^ y);
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], kc) {
                        regs[a] = Value::Integer(x ^ y);
                        pc += 1;
                    }
                }
                op32::SHL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
                        regs[a] = Value::Integer(shiftl(x, y));
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], regs[c]) {
                        regs[a] = Value::Integer(shiftl(x, y));
                        pc += 1;
                    }
                }
                op32::SHR => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let c = (i >> 24) as usize;
                    if let (Value::Integer(x), Value::Integer(y)) = (regs[b], regs[c]) {
                        regs[a] = Value::Integer(shiftl(x, y.wrapping_neg()));
                        pc += 1;
                    } else if let Some((x, y)) = int_operands(regs[b], regs[c]) {
                        regs[a] = Value::Integer(shiftl(x, y.wrapping_neg()));
                        pc += 1;
                    }
                }
                op32::SHLI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    if let Some(x) = to_integer_ns(regs[b]) {
                        regs[a] = Value::Integer(shiftl(i64::from(arg_sc(i)), x));
                        pc += 1;
                    }
                }
                op32::SHRI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    if let Some(x) = to_integer_ns(regs[b]) {
                        regs[a] = Value::Integer(shiftl(x, -i64::from(arg_sc(i))));
                        pc += 1;
                    }
                }
                op32::NOT => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    regs[a] = Value::Boolean(is_false(regs[b]));
                }
                op32::UNM => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    match regs[b] {
                        Value::Integer(x) => regs[a] = Value::Integer(x.wrapping_neg()),
                        Value::Float(x) => regs[a] = Value::Float(-x),
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    }
                }
                op32::BNOT => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    if let Some(x) = to_integer_ns(regs[b]) {
                        regs[a] = Value::Integer(!x);
                    } else {
                        f.ci = ci;
                        f.base = base;
                        f.pc = pc;
                        return FastExit::SlowOp(i);
                    }
                }
                op32::LEN => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    match regs[b] {
                        Value::String(s) => match heap.get(s) {
                            Ok(s) => regs[a] = Value::Integer(s.len() as i64),
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                        Value::Table(h) => match heap.get(h) {
                            Ok(t) if t.metatable().is_none() => match heap.table_len(h) {
                                Ok(len) => regs[a] = Value::Integer(len),
                                Err(_) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                            },
                            Ok(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::SlowOp(i);
                            }
                            Err(_) => {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Stale;
                            }
                        },
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    }
                }
                op32::JMP => {
                    let sj = arg_sj(i);
                    pc = pc.wrapping_add_signed(sj as isize);
                    if sj < 0 {
                        if ctx.interrupt.load(Ordering::Relaxed) {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Trap;
                        }
                        #[cfg(feature = "jit")]
                        if !cur_data
                            .hotloops
                            .should_skip(pc, super::hotloop::BackedgeKind::Jump)
                        {
                            if let super::hotloop::ExecOutcome::JumpTo(target) =
                                super::hotloop::unpack_outcome(super::hotloop::on_backedge(
                                    cur_data,
                                    super::hotloop::pack_kind_instr(
                                        super::hotloop::BackedgeKind::Jump,
                                        i,
                                    ),
                                    pc,
                                    regs,
                                    heap,
                                    ctx.interrupt,
                                ))
                            {
                                pc = target;
                                if ctx.interrupt.load(Ordering::Relaxed) {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Trap;
                                }
                            }
                        }
                    }
                }
                op32::TEST => {
                    let cond = !is_false(regs[((i >> 7) & 0xff) as usize]);
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::TESTSET => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let rb = regs[b];
                    let cond = !is_false(rb);
                    if cond == ((i & (1 << 15)) != 0) {
                        regs[a] = rb;
                    }
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::EQI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let im = arg_sb(i);
                    let cond = match regs[a] {
                        Value::Integer(x) => x == i64::from(im),
                        Value::Float(x) => x == f64::from(im),
                        _ => false,
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::LTI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let im = arg_sb(i);
                    let cond = match regs[a] {
                        Value::Integer(x) => x < i64::from(im),
                        Value::Float(x) => x < f64::from(im),
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::LEI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let im = arg_sb(i);
                    let cond = match regs[a] {
                        Value::Integer(x) => x <= i64::from(im),
                        Value::Float(x) => x <= f64::from(im),
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::GTI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let im = arg_sb(i);
                    let cond = match regs[a] {
                        Value::Integer(x) => x > i64::from(im),
                        Value::Float(x) => x > f64::from(im),
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::GEI => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let im = arg_sb(i);
                    let cond = match regs[a] {
                        Value::Integer(x) => x >= i64::from(im),
                        Value::Float(x) => x >= f64::from(im),
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::LT => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let cond = match (regs[a], regs[b]) {
                        (Value::Integer(x), Value::Integer(y)) => x < y,
                        (Value::Float(x), Value::Float(y)) => x < y,
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::LE => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let cond = match (regs[a], regs[b]) {
                        (Value::Integer(x), Value::Integer(y)) => x <= y,
                        (Value::Float(x), Value::Float(y)) => x <= y,
                        _ => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::EQ => {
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
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                        (Value::LuaFunction(x), Value::LuaFunction(y)) => x == y,
                        (Value::RustFunction(x), Value::RustFunction(y)) => x == y,
                        (Value::Thread(x), Value::Thread(y)) => x == y,
                        (Value::LightUserdata(x), Value::LightUserdata(y)) => x == y,
                        _ => false,
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::EQK => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    let cond = match heap.raw_equal(regs[a], cur_data.constants[b]) {
                        Ok(c) => c,
                        Err(_) => {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::Stale;
                        }
                    };
                    fast_cond_jump!(regs, code, pc, i, cond);
                }
                op32::FORLOOP => {
                    let a = ((i >> 7) & 0xff) as usize;
                    if a <= 253 {
                        match (regs[a], regs[a + 1], regs[a + 2]) {
                            (Value::Integer(count), Value::Integer(step), Value::Integer(idx)) => {
                                if count != 0 {
                                    regs[a] = Value::Integer((count as u64 - 1) as i64);
                                    regs[a + 2] = Value::Integer(idx.wrapping_add(step));
                                    pc -= (i >> 15) as usize;
                                    if ctx.interrupt.load(Ordering::Relaxed) {
                                        f.ci = ci;
                                        f.base = base;
                                        f.pc = pc;
                                        return FastExit::Trap;
                                    }
                                    #[cfg(feature = "jit")]
                                    if !cur_data
                                        .hotloops
                                        .should_skip(pc, super::hotloop::BackedgeKind::ForInt)
                                    {
                                        let env = super::hotloop::BackedgeEnv {
                                            cl: f.cl,
                                            uv0: f.uv0,
                                            uv1: f.uv1,
                                            thread_ref: ctx.thread_ref,
                                            below,
                                        };
                                        if let super::hotloop::ExecOutcome::JumpTo(dst) =
                                            super::hotloop::unpack_outcome(
                                                super::hotloop::on_backedge_with_env(
                                                    cur_data,
                                                    super::hotloop::pack_kind_instr(
                                                        super::hotloop::BackedgeKind::ForInt,
                                                        i,
                                                    ),
                                                    pc,
                                                    regs,
                                                    heap,
                                                    ctx.interrupt,
                                                    Some(&env),
                                                ),
                                            )
                                        {
                                            pc = dst;
                                            if ctx.interrupt.load(Ordering::Relaxed) {
                                                f.ci = ci;
                                                f.base = base;
                                                f.pc = pc;
                                                return FastExit::Trap;
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
                            (Value::Float(limit), Value::Float(step), Value::Float(idx)) => {
                                let next = idx + step;
                                if if 0.0 < step {
                                    next <= limit
                                } else {
                                    limit <= next
                                } {
                                    regs[a + 2] = Value::Float(next);
                                    pc -= (i >> 15) as usize;
                                    if ctx.interrupt.load(Ordering::Relaxed) {
                                        f.ci = ci;
                                        f.base = base;
                                        f.pc = pc;
                                        return FastExit::Trap;
                                    }
                                    #[cfg(feature = "jit")]
                                    if !cur_data
                                        .hotloops
                                        .should_skip(pc, super::hotloop::BackedgeKind::ForFloat)
                                    {
                                        if let super::hotloop::ExecOutcome::JumpTo(dst) =
                                            super::hotloop::unpack_outcome(
                                                super::hotloop::on_backedge(
                                                    cur_data,
                                                    super::hotloop::pack_kind_instr(
                                                        super::hotloop::BackedgeKind::ForFloat,
                                                        i,
                                                    ),
                                                    pc,
                                                    regs,
                                                    heap,
                                                    ctx.interrupt,
                                                ),
                                            )
                                        {
                                            pc = dst;
                                            if ctx.interrupt.load(Ordering::Relaxed) {
                                                f.ci = ci;
                                                f.base = base;
                                                f.pc = pc;
                                                return FastExit::Trap;
                                            }
                                        }
                                    }
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::TFORCALL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    if a <= 250 {
                        if let Value::RustFunction(rh) = regs[a] {
                            regs[a + 5] = regs[a + 3];
                            regs[a + 4] = regs[a + 1];
                            regs[a + 3] = regs[a];
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::TForRustCall(i, rh);
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::TFORLOOP => {
                    let a = ((i >> 7) & 0xff) as usize;
                    if a <= 252 {
                        if !regs[a + 3].is_nil() {
                            pc -= (i >> 15) as usize;
                            if ctx.interrupt.load(Ordering::Relaxed) {
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::Trap;
                            }
                            #[cfg(feature = "jit")]
                            if !cur_data
                                .hotloops
                                .should_skip(pc, super::hotloop::BackedgeKind::TFor)
                            {
                                let env = super::hotloop::BackedgeEnv {
                                    cl: f.cl,
                                    uv0: f.uv0,
                                    uv1: f.uv1,
                                    thread_ref: ctx.thread_ref,
                                    below,
                                };
                                if let super::hotloop::ExecOutcome::JumpTo(dst) =
                                    super::hotloop::unpack_outcome(
                                        super::hotloop::on_backedge_with_env(
                                            cur_data,
                                            super::hotloop::pack_kind_instr(
                                                super::hotloop::BackedgeKind::TFor,
                                                i,
                                            ),
                                            pc,
                                            regs,
                                            heap,
                                            ctx.interrupt,
                                            Some(&env),
                                        ),
                                    )
                                {
                                    pc = dst;
                                }
                                if ctx.interrupt.load(Ordering::Relaxed) {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Trap;
                                }
                            }
                        }
                        continue;
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::NEWTABLE => {
                    if ctx.no_gc_stress && (i & (1 << 15)) == 0 {
                        let mut b = arg_vb(i) as usize;
                        let c = arg_vc(i) as usize;
                        if b > 0 {
                            b = 1 << (b - 1);
                        }
                        let est = Table::newtable_bytes(c, b);
                        // No collection due and room under the memory limit:
                        // the slow path's `check_memory`/`check_gc` would
                        // both pass (#111).
                        if heap.debt() > est as i64 && heap.has_headroom(est) {
                            let t = heap.alloc_table(c, b);
                            regs[((i >> 7) & 0xff) as usize] = Value::Table(t);
                            pc += 1; // skip EXTRAARG
                            continue;
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::SETLIST => {
                    let n = arg_vb(i) as usize;
                    // `table_set_list` keeps to the memory limit itself; on
                    // `NoMemory` the slow path retries after an emergency
                    // collection.
                    if n != 0 && (i & (1 << 15)) == 0 {
                        let a = ((i >> 7) & 0xff) as usize;
                        if a + n < 256 {
                            if let Value::Table(h) = regs[a] {
                                let last = arg_vc(i) as usize + n;
                                if heap
                                    .table_set_list(h, last, &regs[a + 1..a + 1 + n])
                                    .is_ok()
                                {
                                    continue;
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::CLOSURE => {
                    if ctx.no_gc_stress {
                        if let Some(cl_val) = fast_closure(
                            heap,
                            ctx.open_upvals,
                            ctx.thread_ref,
                            cur_data,
                            f,
                            base,
                            i,
                        ) {
                            regs[((i >> 7) & 0xff) as usize] = cl_val;
                            continue;
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::CALL => {
                    let a = ((i >> 7) & 0xff) as usize;
                    let b = ((i >> 16) & 0xff) as usize;
                    if b != 0 {
                        match regs[a] {
                            Value::LuaFunction(target_cl) => {
                                let ra = base + a;
                                let new_base = ra + 1;
                                let narg = b - 1;
                                let arg_top = ra + b;
                                if target_cl == f.cl {
                                    let cur_nfixparams = usize::from(cur_data.proto.numparams);
                                    if narg >= cur_nfixparams
                                        && arg_top <= ctx.fast_stack_limit
                                        && frames.len() < frames.capacity()
                                    {
                                        let cur_fsize = usize::from(cur_data.proto.maxstacksize);
                                        frames[ci].savedpc = pc as u32;
                                        let nresults = (i >> 24) as i32 - 1;
                                        frames.push(CallInfo::lua(
                                            ra,
                                            new_base + cur_fsize,
                                            nresults,
                                            0,
                                        ));
                                        *top = arg_top;
                                        ci += 1;
                                        base = new_base;
                                        pc = 0;
                                        continue 'window;
                                    }
                                } else if let Ok(lf) = heap.get(target_cl) {
                                    let target_proto = lf.proto;
                                    let (u0, u1) = lf.upvals.first_two();
                                    let td = if target_proto == f.proto {
                                        Some(cur_data)
                                    } else {
                                        let pidx = target_proto.index() as usize & PROTO_CACHE_MASK;
                                        match &ctx.proto_cache[pidx] {
                                            Some((cp, td)) if *cp == target_proto => Some(td),
                                            _ => None,
                                        }
                                    };
                                    if let Some(td) = td {
                                        let fsize = usize::from(td.proto.maxstacksize);
                                        let nfixparams = usize::from(td.proto.numparams);
                                        if narg >= nfixparams
                                            && arg_top <= ctx.fast_stack_limit
                                            && frames.len() < frames.capacity()
                                        {
                                            frames[ci].savedpc = pc as u32;
                                            let nresults = (i >> 24) as i32 - 1;
                                            frames.push(CallInfo::lua(
                                                ra,
                                                new_base + fsize,
                                                nresults,
                                                0,
                                            ));
                                            *top = arg_top;
                                            ci += 1;
                                            base = new_base;
                                            pc = 0;
                                            f.cl = target_cl;
                                            f.uv0 = u0;
                                            f.uv1 = u1;
                                            if target_proto != f.proto {
                                                f.proto = target_proto;
                                                cur_data = td;
                                                code = &cur_data.proto.code[..];
                                            }
                                            continue 'window;
                                        }
                                    }
                                }
                            }
                            Value::RustFunction(rh) => {
                                if let Some(kind) = fast_fn_of(ctx.fast_fns, rh) {
                                    if call_fast_op(
                                        heap,
                                        ctx.fast_fns,
                                        kind,
                                        regs,
                                        i,
                                        ctx.no_gc_stress,
                                    ) {
                                        continue;
                                    }
                                }
                                f.ci = ci;
                                f.base = base;
                                f.pc = pc;
                                return FastExit::RustCall(i, rh);
                            }
                            _ => {}
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                op32::TAILCALL => {
                    let b_raw = ((i >> 16) & 0xff) as usize;
                    if (i >> 24) == 0
                        && (i & (1 << 15)) == 0
                        && ctx.tbc_empty
                        && base <= ctx.fast_stack_limit
                    {
                        let a = ((i >> 7) & 0xff) as usize;
                        let b = if b_raw == 0 {
                            top.saturating_sub(base + a)
                        } else {
                            b_raw
                        };
                        if b != 0 && a + b <= 256 {
                            if let Value::LuaFunction(target_cl) = regs[a] {
                                let narg = b - 1;
                                let switched = if target_cl == f.cl {
                                    Some((f.proto, cur_data, f.uv0, f.uv1))
                                } else if let Ok(lf) = heap.get(target_cl) {
                                    let target_proto = lf.proto;
                                    let (u0, u1) = lf.upvals.first_two();
                                    if target_proto == f.proto {
                                        Some((target_proto, cur_data, u0, u1))
                                    } else {
                                        let pidx = target_proto.index() as usize & PROTO_CACHE_MASK;
                                        match &ctx.proto_cache[pidx] {
                                            Some((cp, td)) if *cp == target_proto => {
                                                Some((target_proto, td, u0, u1))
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
                                        let func = frames[ci].func;
                                        below[func] = regs[a];
                                        if narg > 0 {
                                            regs.copy_within(a + 1..a + b, 0);
                                        }
                                        let frame = &mut frames[ci];
                                        frame.top = base + fsize;
                                        frame.savedpc = 0;
                                        frame.nextraargs = 0;
                                        frame.status |= cist::TAIL;
                                        *top = func + b;
                                        pc = 0;
                                        if target_cl != f.cl {
                                            f.cl = target_cl;
                                            f.uv0 = u0;
                                            f.uv1 = u1;
                                            if target_proto != f.proto {
                                                f.proto = target_proto;
                                                cur_data = td;
                                                code = &cur_data.proto.code[..];
                                            }
                                        }
                                        if ctx.interrupt.load(Ordering::Relaxed) {
                                            f.ci = ci;
                                            f.base = base;
                                            f.pc = 0;
                                            return FastExit::Trap;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
                opcode @ (op32::RETURN | op32::RETURN1 | op32::RETURN0) => {
                    let frame_status = frames[ci].status;
                    let is_ret1 = if opcode == op32::RETURN1 {
                        true
                    } else if opcode == op32::RETURN0 {
                        false
                    } else {
                        let b_raw = ((i >> 16) & 0xff) as usize;
                        if (i >> 24) != 0 || !ctx.tbc_empty || (b_raw != 1 && b_raw != 2) {
                            f.ci = ci;
                            f.base = base;
                            f.pc = pc;
                            return FastExit::SlowOp(i);
                        }
                        if (i & (1 << 15)) != 0 {
                            match fast_close_upvals(heap, ctx.open_upvals, regs, base) {
                                Some(true) => {}
                                Some(false) => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::Stale;
                                }
                                None => {
                                    f.ci = ci;
                                    f.base = base;
                                    f.pc = pc;
                                    return FastExit::SlowOp(i);
                                }
                            }
                        }
                        b_raw == 2
                    };
                    if frame_status & cist::FRESH != 0 || !ctx.cont_empty {
                        f.ci = ci;
                        f.base = base;
                        f.pc = pc;
                        return FastExit::SlowOp(i);
                    }
                    let func = frames[ci].func;
                    let nres = frames[ci].nresults;
                    frames.truncate(ci);
                    if is_ret1 {
                        let val = regs[((i >> 7) & 0xff) as usize];
                        if nres == 1 {
                            below[func] = val;
                            *top = func + 1;
                        } else if nres == 0 {
                            *top = func;
                        } else {
                            below[func] = val;
                            if nres < 0 {
                                *top = func + 1;
                            } else {
                                let fill_n = (nres as usize) - 1;
                                regs[..fill_n].fill(Value::Nil);
                                *top = func + nres as usize;
                            }
                        }
                    } else if nres <= 0 {
                        *top = func;
                    } else {
                        below[func] = Value::Nil;
                        let fill_n = (nres as usize) - 1;
                        if fill_n > 0 {
                            regs[..fill_n].fill(Value::Nil);
                        }
                        *top = func + nres as usize;
                    }
                    ci -= 1;
                    let caller_func = frames[ci].func;
                    let caller_pc = frames[ci].savedpc as usize;
                    let caller_val = below[caller_func];
                    if matches!(caller_val, Value::LuaFunction(ccl) if ccl == f.cl) {
                        base = caller_func + 1;
                        pc = caller_pc;
                        continue 'window;
                    }
                    if let Value::LuaFunction(caller_cl) = caller_val {
                        if let Ok(lf) = heap.get(caller_cl) {
                            let caller_proto = lf.proto;
                            let (u0, u1) = lf.upvals.first_two();
                            if caller_proto == f.proto {
                                base = caller_func + 1;
                                pc = caller_pc;
                                f.cl = caller_cl;
                                f.uv0 = u0;
                                f.uv1 = u1;
                                continue 'window;
                            }
                            let pidx = caller_proto.index() as usize & PROTO_CACHE_MASK;
                            if let Some((cp, cdata)) = &ctx.proto_cache[pidx] {
                                if *cp == caller_proto {
                                    base = caller_func + 1;
                                    pc = caller_pc;
                                    f.cl = caller_cl;
                                    f.proto = caller_proto;
                                    f.uv0 = u0;
                                    f.uv1 = u1;
                                    cur_data = cdata;
                                    code = &cur_data.proto.code[..];
                                    continue 'window;
                                }
                            }
                        }
                    }
                    f.ci = ci;
                    f.base = caller_func + 1;
                    f.pc = caller_pc;
                    return FastExit::ReloadFrame;
                }
                _ => {
                    f.ci = ci;
                    f.base = base;
                    f.pc = pc;
                    return FastExit::SlowOp(i);
                }
            }
        }
    }
}

/// Runs the built-in `kind` on `args` in place (#149, #151): `Some(result)` in
/// its common case, `None` when the general call must run it (a missing or
/// wrongly typed argument, a table that already has a metatable, a collector
/// step due or memory limit reached for `coroutine.create`/`wrap`, a stale
/// handle). None calls Lua or yields, so a call frame and hooks (which keep
/// the fast interpreters off) are not needed.
#[cfg(not(feature = "opcode-stats"))]
#[inline(always)]
pub(super) fn call_fast(
    heap: &mut Heap,
    type_names: &[Gc<LuaString>; 8],
    kind: FastFn,
    args: &[Value],
    no_gc_stress: bool,
) -> Option<Value> {
    match (kind, args) {
        (FastFn::Type, [v, ..]) => Some(Value::String(type_names[v.type_index()])),
        (FastFn::RawEqual, [a, b, ..]) => heap.raw_equal(*a, *b).ok().map(Value::Boolean),
        (FastFn::RawLen, [Value::Table(t), ..]) => heap.table_len(*t).ok().map(Value::Integer),
        (FastFn::RawLen, [Value::String(s), ..]) => {
            let len = heap.get(*s).ok()?.len();
            Some(Value::Integer(i64::try_from(len).unwrap_or(i64::MAX)))
        }
        (FastFn::RawGet, [Value::Table(t), key, ..]) => heap.table_get(*t, *key).ok(),
        (FastFn::SetMetatable, [Value::Table(t), Value::Table(mt), ..]) => {
            if heap.get(*t).ok()?.metatable().is_some() {
                return None;
            }
            heap.set_metatable_table(*t, Some(*mt)).ok()?;
            heap.check_finalizer(GcRef::Table(*t), Some(*mt));
            Some(Value::Table(*t))
        }
        #[cfg(feature = "lib-coroutine")]
        (FastFn::CoCreate | FastFn::CoWrap, [f, ..]) => {
            super::corolib::call_fast(heap, kind, *f, no_gc_stress)
        }
        #[cfg(feature = "lib-math")]
        (FastFn::Sqrt | FastFn::Abs | FastFn::Floor | FastFn::Ceil, [v, ..]) => {
            super::mathlib::call_fast(kind, *v)
        }
        _ => {
            let _ = no_gc_stress;
            None
        }
    }
}

/// The built-in `rh` is, if `OP_CALL` may run it in place.
#[cfg(not(feature = "opcode-stats"))]
#[inline(always)]
pub(super) fn fast_fn_of(fast_fns: &super::FastFns, rh: Gc<RustFunction>) -> Option<FastFn> {
    match fast_fns.slots.get(rh.index() as usize) {
        Some(Some((h, kind))) if *h == rh => Some(*kind),
        _ => None,
    }
}

/// Runs `OP_CALL` `i` (`A B C`, `B != 0`, `C != 0`) of a built-in in place
/// on the register window: [`call_fast`] on the arguments, then the
/// results into `R[A]..R[A+C-2]`. `false` leaves everything unchanged.
#[cfg(not(feature = "opcode-stats"))]
#[inline]
pub(super) fn call_fast_op(
    heap: &mut Heap,
    fast_fns: &super::FastFns,
    kind: FastFn,
    regs: &mut [Value; 256],
    i: u32,
    no_gc_stress: bool,
) -> bool {
    let a = ((i >> 7) & 0xff) as usize;
    let b = ((i >> 16) & 0xff) as usize;
    let c = (i >> 24) as usize;
    if c == 0 || b == 0 || a + b.max(c - 1) > 256 {
        return false;
    }
    let Some(v) = call_fast(
        heap,
        &fast_fns.type_names,
        kind,
        &regs[a + 1..a + b],
        no_gc_stress,
    ) else {
        return false;
    };
    if c >= 2 {
        regs[a] = v;
        regs[a + 1..a + c - 1].fill(Value::Nil);
    }
    true
}

/// The running frame, as the opcode methods need it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    /// The frame's index.
    pub(super) ci: usize,
    /// The first register.
    pub(crate) base: usize,
    /// The next instruction index (`savedpc`).
    pub(super) pc: usize,
    /// The running closure.
    pub(crate) cl: Gc<LuaFunction>,
    /// The running prototype (cache key in `proto_cache`).
    pub(super) proto: Gc<LuaProto>,
    /// Cached `upvals[0]` of `cl`.
    pub(super) uv0: Option<Gc<Upvalue>>,
    /// Cached `upvals[1]` of `cl`.
    pub(super) uv1: Option<Gc<Upvalue>>,
    /// The value of `Heap::upval_epoch` for which `uv0` and `uv1` are valid.
    pub(crate) uv_epoch: u32,
}

#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
const FLAT_RESUME: u8 = 1;
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
const FLAT_TFOR: u8 = 2;
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
const FLAT_FRAME_PUSHED: u8 = 4;

/// Resume boundary pushed onto [`State::flat_resumes`](super::State::flat_resumes)
/// when [`State::execute_from`] switches directly into a coroutine (#162).
#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FlatResume {
    /// Call's function slot in the resumer's stack (`ra` for `OP_CALL`,
    /// `ra + 3` for `OP_TFORCALL`).
    pub(crate) func: u32,
    /// Resumer's Lua frame index.
    pub(crate) ci: u32,
    /// Index of the resumer in [`State::resumers`](super::State::resumers)
    /// (for lazy `CallInfo::rust` materialization in `dblib`).
    pub(crate) resumer_idx: u32,
    /// Wanted results (`arg_c - 1` for `OP_CALL`, `arg_c` for `OP_TFORCALL`;
    /// `-1` for `MULTRET`).
    pub(crate) nresults: i16,
    /// Bit flags: `FLAT_RESUME`, `FLAT_TFOR`, `FLAT_FRAME_PUSHED`.
    pub(crate) flags: u8,
}

#[cfg(all(
    not(debug_assertions),
    not(feature = "opcode-stats"),
    feature = "lib-coroutine"
))]
impl FlatResume {
    #[inline(always)]
    pub(crate) fn is_resume(self) -> bool {
        self.flags & FLAT_RESUME != 0
    }

    #[inline(always)]
    pub(crate) fn is_tfor(self) -> bool {
        self.flags & FLAT_TFOR != 0
    }

    #[inline(always)]
    pub(crate) fn frame_pushed(self) -> bool {
        self.flags & FLAT_FRAME_PUSHED != 0
    }
}
