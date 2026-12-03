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

use super::debug::{as_number, to_integer_ns};
use super::meta::int_operands;
use super::{LuaError, State, ValueRef};
use crate::compile::opcodes::{
    MAXARG_VC, OpCode, TagMethod, arg_a, arg_ax, arg_b, arg_bx, arg_c, arg_k, arg_sb, arg_sbx,
    arg_sc, arg_sj, arg_vb, arg_vc, op,
};
use crate::heap::{Gc, StaleHandle};
use crate::number::{
    ArithError, ArithOp, F2I, Number, float_arith, float_to_int, int_arith, shiftl,
    str_to_num_coerce,
};
use crate::table::{Table, TableError};
use crate::value::{ConstHash, LuaFunction, LuaProto, ProtoData, Upvalue, Value, cist};

/// Whether `v` is false in a condition (`l_isfalse`).
#[inline]
pub(crate) fn is_false(v: Value) -> bool {
    matches!(v, Value::Nil | Value::Boolean(false))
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

type CachedFunc = (
    Gc<LuaFunction>,
    Rc<ProtoData>,
    Option<Gc<Upvalue>>,
    Option<Gc<Upvalue>>,
);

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
        self.thread.frames[f.ci].savedpc = f.pc;
        self.arith_error(e)
    }

    /// Saves `f.pc` and sets the top to the top of frame `f.ci` before an
    /// operation that can call functions or raise errors (`savestate` in
    /// `Protect`).
    #[inline]
    fn save_state(&mut self, f: &Frame) {
        let frame = &mut self.thread.frames[f.ci];
        frame.savedpc = f.pc;
        self.thread.top = frame.top;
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
            let count = if step > 0 {
                let count = (limit as u64).wrapping_sub(init as u64);
                if step == 1 {
                    count
                } else {
                    count / step as u64
                }
            } else {
                // `step + 1` avoids negating the minimum integer.
                (init as u64).wrapping_sub(limit as u64) / ((-(step + 1)) as u64 + 1)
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
        let t = self.heap.alloc(Table::with_capacity(c, b));
        self.set_reg(f.base, arg_a(i), Value::Table(t));
        self.thread.frames[f.ci].savedpc = f.pc;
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
            self.thread.frames[f.ci].savedpc = f.pc;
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
        self.thread.frames[f.ci].savedpc = f.pc;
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
        self.thread.frames[ci].savedpc = f.pc;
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
        data: &ProtoData,
        i: u32,
    ) -> Result<usize, LuaError> {
        let fsize = usize::from(data.proto.maxstacksize);
        let nfixparams = usize::from(data.proto.numparams);
        self.check_stack(fsize)?;
        let th = &mut self.thread;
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
        self.thread.frames[f.ci].savedpc = f.pc;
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
                let th = &mut self.thread;
                th.frames.truncate(f.ci);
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
                let th = &mut self.thread;
                th.frames.truncate(f.ci);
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
                self.thread.frames[f.ci].savedpc = f.pc;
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
                self.thread.frames[f.ci].savedpc = f.pc;
                let n = usize::from(op == OpCode::Return1);
                self.thread.top = ra + n;
                self.poscall(f.ci, n)?;
            }
        }
        Ok(fresh)
    }

    /// Runs Lua functions, starting with frame `ci`, until a frame started
    /// by [`State::call`] returns (`luaV_execute`).
    ///
    /// The bodies of most opcodes are separate methods. This keeps the
    /// frame of `execute` small in unoptimized builds, where every local
    /// of every arm would get its own stack slot: the C-call limit
    /// ([`LUAI_MAXCCALLS`](super::LUAI_MAXCCALLS)) nests `execute`, and the
    /// nesting must fit the stack of a thread.
    pub(crate) fn execute(&mut self, mut ci: usize) -> Result<(), LuaError> {
        const CACHE_SIZE: usize = 4;
        const CACHE_MASK: usize = CACHE_SIZE - 1;
        const INIT_CACHE: Option<CachedFunc> = None;
        let mut proto_cache: [Option<CachedFunc>; CACHE_SIZE] = [INIT_CACHE; CACHE_SIZE];
        let mut cached_epoch = self.heap.upval_epoch;
        'frame: loop {
            // `startfunc` and `returning`.
            let (func_slot, savedpc) = {
                let frame = &self.thread.frames[ci];
                (frame.func, frame.savedpc)
            };
            let Value::LuaFunction(cl) = self.thread.stack[func_slot] else {
                unreachable!("execute on a frame without a Lua function")
            };
            let cache_idx = cl.index() as usize & CACHE_MASK;
            if self.heap.upval_epoch != cached_epoch {
                cached_epoch = self.heap.upval_epoch;
                proto_cache = [INIT_CACHE; CACHE_SIZE];
            }
            let cache_match =
                matches!(&proto_cache[cache_idx], Some((cached_cl, _, _, _)) if *cached_cl == cl);
            if !cache_match {
                let func = self.heap.get(cl)?;
                let (uv0, uv1) = match &func.upvals {
                    crate::value::Upvals::Inline0 => (None, None),
                    crate::value::Upvals::Inline1([uv]) => (Some(*uv), None),
                    crate::value::Upvals::Inline2([uv0, uv1]) => (Some(*uv0), Some(*uv1)),
                    crate::value::Upvals::Heap(s) => (s.first().copied(), s.get(1).copied()),
                };
                proto_cache[cache_idx] = Some((cl, func.data.clone(), uv0, uv1));
            }
            let Some((_, init_data, uv0, uv1)) = &proto_cache[cache_idx] else {
                unreachable!()
            };
            let mut data = init_data;
            let mut code = &data.proto.code[..];
            let mut k = &data.constants[..];
            let mut kh = &data.const_hashes[..];
            let mut f = Frame {
                ci,
                base: func_slot + 1,
                pc: savedpc,
                cl,
                uv0: *uv0,
                uv1: *uv1,
                uv_epoch: cached_epoch,
            };
            // Hooks or an interrupt (`trap`, `luaG_tracecall`).
            let mut trap = self.hook_trap();
            if self.thread.hooks.mask != 0 && !self.trace_call(ci)? {
                trap = false; // until `OP_VARARGPREP` refreshes it
            }
            loop {
                if trap {
                    trap = self.trace_exec(ci, f.pc, code)?;
                }
                let i = code[f.pc];
                f.pc += 1;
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
                    op::MmBin | op::MmBinI | op::MmBinK => self.op_mmbin(
                        &f,
                        k,
                        i,
                        OpCode::ALL[opcode as usize],
                        code[f.pc - 2],
                        &mut trap,
                    ),
                    op::Not => {
                        let v = self.reg(f.base, arg_b(i));
                        self.set_reg(f.base, arg_a(i), Value::Boolean(is_false(v)));
                        continue;
                    }
                    op::Unm => self.op_unary(&f, i, OpCode::Unm, &mut trap),
                    op::BNot => self.op_unary(&f, i, OpCode::BNot, &mut trap),
                    op::Len => self.op_unary(&f, i, OpCode::Len, &mut trap),
                    op::Concat
                    | op::Close
                    | op::Tbc
                    | op::Closure
                    | op::Vararg
                    | op::GetVarg
                    | op::ErrNNil
                    | op::TForCall => {
                        self.op_misc(&f, data, i, OpCode::ALL[opcode as usize], &mut trap)
                    }
                    op::Jmp => {
                        f.pc = f.pc.wrapping_add_signed(arg_sj(i) as isize);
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
                        self.thread.frames[ci].savedpc = f.pc;
                        let ra = f.base + arg_a(i) as usize;
                        let b = arg_b(i) as usize;
                        if b != 0 {
                            self.thread.top = ra + b; // the top marks the arguments
                        } // else the previous instruction set the top
                        let target = self.thread.stack[ra];
                        if self.thread.hooks.mask == 0 {
                            if matches!(target, Value::LuaFunction(cl) if cl == f.cl) {
                                ci = self.op_call_self(&mut f, ra, data, i)?;
                                continue;
                            }
                            if let Value::LuaFunction(target_cl) = target {
                                if self.heap.upval_epoch == cached_epoch {
                                    let target_idx = target_cl.index() as usize & CACHE_MASK;
                                    if let Some((cached_cl, target_data, uv0, uv1)) =
                                        &proto_cache[target_idx]
                                    {
                                        if *cached_cl == target_cl {
                                            ci = self.op_call_self(&mut f, ra, target_data, i)?;
                                            f.cl = target_cl;
                                            f.uv0 = *uv0;
                                            f.uv1 = *uv1;
                                            data = target_data;
                                            code = &data.proto.code[..];
                                            k = &data.constants[..];
                                            kh = &data.const_hashes[..];
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(new) = self.precall(ra, arg_c(i) as i32 - 1)? {
                            ci = new; // a Lua function: run it in this loop
                            continue 'frame;
                        }
                        if self.heap.upval_epoch != cached_epoch {
                            continue 'frame;
                        }
                        trap = self.hook_trap(); // a Rust call; nothing else to do
                        continue;
                    }
                    op::TailCall => match self.op_tailcall(&f, i)? {
                        None => continue 'frame, // run the callee in this frame
                        Some(true) => return Ok(()),
                        Some(false) => {
                            ci -= 1; // continue with the caller
                            continue 'frame;
                        }
                    },
                    op::Return | op::Return0 | op::Return1 => {
                        let op = OpCode::ALL[opcode as usize];
                        if self.op_return(&f, i, op)? {
                            return Ok(());
                        }
                        ci -= 1;
                        let caller_frame = &self.thread.frames[ci];
                        let caller_func = caller_frame.func;
                        let caller_pc = caller_frame.savedpc;
                        if self.heap.upval_epoch == cached_epoch {
                            let caller_val = self.thread.stack[caller_func];
                            if matches!(caller_val, Value::LuaFunction(cl) if cl == f.cl) {
                                f.ci = ci;
                                f.base = caller_func + 1;
                                f.pc = caller_pc;
                                continue;
                            }
                            if let Value::LuaFunction(caller_cl) = caller_val {
                                let caller_idx = caller_cl.index() as usize & CACHE_MASK;
                                if let Some((cached_cl, caller_data, uv0, uv1)) =
                                    &proto_cache[caller_idx]
                                {
                                    if *cached_cl == caller_cl {
                                        f.ci = ci;
                                        f.base = caller_func + 1;
                                        f.pc = caller_pc;
                                        f.cl = caller_cl;
                                        f.uv0 = *uv0;
                                        f.uv1 = *uv1;
                                        data = caller_data;
                                        code = &data.proto.code[..];
                                        k = &data.constants[..];
                                        kh = &data.const_hashes[..];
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
                        }
                        trap = self.hook_trap(); // allows an interrupt to break the loop
                        continue;
                    }
                    op::ForPrep => self.op_forprep(&mut f, i, &mut trap),
                    op::TForPrep => self.op_tforprep(&mut f, i, &mut trap),
                    op::TForLoop => {
                        if !self.reg(f.base, arg_a(i) + 3).is_nil() {
                            f.pc -= arg_bx(i) as usize; // continue the loop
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

/// The running frame, as the opcode methods need it.
#[derive(Debug, Clone, Copy)]
struct Frame {
    /// The frame's index.
    ci: usize,
    /// The first register.
    base: usize,
    /// The next instruction index (`savedpc`).
    pc: usize,
    /// The running closure.
    cl: Gc<LuaFunction>,
    /// Cached `upvals[0]` of `cl`.
    uv0: Option<Gc<Upvalue>>,
    /// Cached `upvals[1]` of `cl`.
    uv1: Option<Gc<Upvalue>>,
    /// The value of `Heap::upval_epoch` for which `uv0` and `uv1` are valid.
    uv_epoch: u32,
}
