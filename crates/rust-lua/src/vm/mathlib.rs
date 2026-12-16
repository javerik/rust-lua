//! The `math` library (`lmathlib.c`, manual §6.7), with the reference's
//! pseudo-random generator (xoshiro256**).
//!
//! The float functions are the C library's with the `std` feature (the
//! `f64` methods call it), so the results are those of `lua5.5`. `core`
//! has no `sin`, `exp`, `log`, …, so without `std` they come from the
//! `libm` crate, a port of musl's math library; an inexact result can then
//! differ from glibc's in the last bit. `frexp` and `ldexp` are exact, and
//! `std` has neither, so both builds take them from `libm`.
//!
//! Like Lua 5.5 built without `LUA_COMPAT_MATHLIB`, there is no `atan2`,
//! `cosh`, `sinh`, `tanh`, `pow` or `log10`.

use alloc::boxed::Box;

use super::{LuaError, State};
use crate::heap::Gc;
use crate::number::{F2I, float_to_int};
use crate::table::Table;
use crate::value::{FastFn, Payload, RustFn, Value};

/// The functions of the library (`mathlib`), in the reference order; the
/// placeholders `random`, `randomseed`, `pi`, `huge`, `maxinteger` and
/// `mininteger` are set by [`open`].
const FUNCS: [(&str, RustFn); 23] = [
    ("abs", abs),
    ("acos", acos),
    ("asin", asin),
    ("atan", atan),
    ("ceil", ceil),
    ("cos", cos),
    ("deg", deg),
    ("exp", exp),
    ("tointeger", tointeger),
    ("floor", floor),
    ("fmod", fmod),
    ("frexp", frexp),
    ("ult", ult),
    ("ldexp", ldexp),
    ("log", log),
    ("max", max),
    ("min", min),
    ("modf", modf),
    ("rad", rad),
    ("sin", sin),
    ("sqrt", sqrt),
    ("tan", tan),
    ("type", type_),
];

/// Opens the `math` library (`luaopen_math`, `luaL_requiref`): the
/// functions, the constants and the random functions with their state.
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots. A
    // live table and string keys: none of this can fail.
    let Ok(lib) = state.new_lib_table(&FUNCS) else {
        return;
    };
    // The functions `OP_CALL` may run in place ([`call_fast`], #149).
    for (name, kind) in [
        ("sqrt", FastFn::Sqrt),
        ("abs", FastFn::Abs),
        ("floor", FastFn::Floor),
        ("ceil", FastFn::Ceil),
    ] {
        if let Ok(f) = state.raw_get_str(lib, name) {
            state.mark_fast(f, kind);
        }
    }
    let _ = state.raw_set_str(lib, "pi", Value::Float(core::f64::consts::PI));
    let _ = state.raw_set_str(lib, "huge", Value::Float(f64::INFINITY));
    let _ = state.raw_set_str(lib, "maxinteger", Value::Integer(i64::MAX));
    let _ = state.raw_set_str(lib, "mininteger", Value::Integer(i64::MIN));
    setrandfunc(state, lib);
    let _ = state.set_global("math", Value::Table(lib));
    let _ = state.set_loaded("math", Value::Table(lib));
}

// ---------------------------------------------------------------------------
// The float functions of the C library (`l_mathop`)
// ---------------------------------------------------------------------------

/// The C library's math functions: the `f64` methods with `std`, the
/// `libm` crate without it.
mod m {
    #[cfg(feature = "std")]
    mod imp {
        pub(crate) fn floor(x: f64) -> f64 {
            x.floor()
        }
        pub(crate) fn ceil(x: f64) -> f64 {
            x.ceil()
        }
        pub(crate) fn sqrt(x: f64) -> f64 {
            x.sqrt()
        }
        pub(crate) fn sin(x: f64) -> f64 {
            x.sin()
        }
        pub(crate) fn cos(x: f64) -> f64 {
            x.cos()
        }
        pub(crate) fn tan(x: f64) -> f64 {
            x.tan()
        }
        pub(crate) fn asin(x: f64) -> f64 {
            x.asin()
        }
        pub(crate) fn acos(x: f64) -> f64 {
            x.acos()
        }
        pub(crate) fn atan2(y: f64, x: f64) -> f64 {
            y.atan2(x)
        }
        pub(crate) fn exp(x: f64) -> f64 {
            x.exp()
        }
        pub(crate) fn log(x: f64) -> f64 {
            x.ln()
        }
        pub(crate) fn log2(x: f64) -> f64 {
            x.log2()
        }
        pub(crate) fn log10(x: f64) -> f64 {
            x.log10()
        }
    }

    #[cfg(not(feature = "std"))]
    mod imp {
        pub(crate) use libm::{
            acos, asin, atan2, ceil, cos, exp, floor, log, log2, log10, sin, sqrt, tan,
        };
    }

    pub(super) use imp::*;
    // Exact operations, which `std` does not have.
    pub(super) use libm::{frexp, ldexp};
}

// ---------------------------------------------------------------------------
// The functions
// ---------------------------------------------------------------------------

/// Pushes a float result.
#[inline]
fn push_float(state: &mut State, f: f64) -> Result<usize, LuaError> {
    state.push(Value::Float(f))?;
    Ok(1)
}

/// Pushes `d` as an integer if it has an integer value that fits, else as
/// a float (`pushnumint`, `lua_numbertointeger`).
fn pushnumint(state: &mut State, d: f64) -> Result<(), LuaError> {
    state.push(match float_to_int(d, F2I::Exact) {
        Some(n) => Value::Integer(n),
        None => Value::Float(d),
    })
}

/// `math.sqrt`, `math.abs`, `math.floor` or `math.ceil` (`kind`) of a
/// number `v`, run in place by `OP_CALL` (#149): the same results as
/// [`sqrt`], [`abs`], [`floor`] and [`ceil`]; `None` for any other argument,
/// which the general call then reports.
#[inline(always)]
pub(super) fn call_fast(kind: FastFn, v: Value) -> Option<Value> {
    let nint = |d: f64| match float_to_int(d, F2I::Exact) {
        Some(n) => Value::Integer(n),
        None => Value::Float(d),
    };
    Some(match (kind, v) {
        (FastFn::Sqrt, Value::Float(x)) => Value::Float(m::sqrt(x)),
        #[allow(clippy::cast_precision_loss)]
        (FastFn::Sqrt, Value::Integer(n)) => Value::Float(m::sqrt(n as f64)),
        (FastFn::Abs, Value::Integer(n)) => Value::Integer(n.wrapping_abs()),
        (FastFn::Abs, Value::Float(x)) => Value::Float(x.abs()),
        (FastFn::Floor | FastFn::Ceil, Value::Integer(_)) => v,
        (FastFn::Floor, Value::Float(x)) => nint(m::floor(x)),
        (FastFn::Ceil, Value::Float(x)) => nint(m::ceil(x)),
        _ => return None,
    })
}

/// `math.abs(x)` (`math_abs`): integers stay integers (wrapping at the
/// minimum).
fn abs(state: &mut State) -> Result<usize, LuaError> {
    if let Value::Integer(n) = state.arg(1) {
        state.push(Value::Integer(n.wrapping_abs()))?;
        return Ok(1);
    }
    let x = state.check_number(1)?;
    push_float(state, x.abs())
}

/// `math.sin(x)` (`math_sin`).
fn sin(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::sin(x))
}

/// `math.cos(x)` (`math_cos`).
fn cos(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::cos(x))
}

/// `math.tan(x)` (`math_tan`).
fn tan(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::tan(x))
}

/// `math.asin(x)` (`math_asin`).
fn asin(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::asin(x))
}

/// `math.acos(x)` (`math_acos`).
fn acos(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::acos(x))
}

/// `math.atan(y [, x])` (`math_atan`): the arc tangent of `y/x` in the
/// right quadrant; `x` defaults to 1.
fn atan(state: &mut State) -> Result<usize, LuaError> {
    let y = state.check_number(1)?;
    let x = state.opt_number(2, 1.0)?;
    push_float(state, m::atan2(y, x))
}

/// `math.tointeger(x)` (`math_toint`): `x` as an integer if it has an
/// integer value (numeric strings included), else `fail`.
fn tointeger(state: &mut State) -> Result<usize, LuaError> {
    let v = state.arg(1);
    match state.tointegerx(v)? {
        Some(n) => state.push(Value::Integer(n))?,
        None => {
            state.check_any(1)?;
            state.push(Value::Nil)?; // `luaL_pushfail`
        }
    }
    Ok(1)
}

/// `math.floor(x)` (`math_floor`): integers are their own floor; a float
/// result that fits is an integer.
fn floor(state: &mut State) -> Result<usize, LuaError> {
    if let v @ Value::Integer(_) = state.arg(1) {
        state.push(v)?;
    } else {
        let d = m::floor(state.check_number(1)?);
        pushnumint(state, d)?;
    }
    Ok(1)
}

/// `math.ceil(x)` (`math_ceil`): integers are their own ceiling; a float
/// result that fits is an integer.
fn ceil(state: &mut State) -> Result<usize, LuaError> {
    if let v @ Value::Integer(_) = state.arg(1) {
        state.push(v)?;
    } else {
        let d = m::ceil(state.check_number(1)?);
        pushnumint(state, d)?;
    }
    Ok(1)
}

/// `math.fmod(x, y)` (`math_fmod`): the remainder of `x/y` rounded towards
/// zero; for integers a zero `y` is an error.
fn fmod(state: &mut State) -> Result<usize, LuaError> {
    if let (Value::Integer(a), Value::Integer(d)) = (state.arg(1), state.arg(2)) {
        // The special cases -1 and 0.
        let r = if (d as u64).wrapping_add(1) <= 1 {
            if d == 0 {
                return Err(state.arg_error(2, b"zero"));
            }
            0 // avoids the overflow of `mininteger % -1`
        } else {
            a % d
        };
        state.push(Value::Integer(r))?;
        return Ok(1);
    }
    let a = state.check_number(1)?;
    let b = state.check_number(2)?;
    // `%` of `f64` is C's `fmod`, an exact operation.
    push_float(state, a % b)
}

/// `math.modf(x)` (`math_modf`): the integral part (rounded towards zero,
/// as an integer when it fits a float result) and the fractional part.
fn modf(state: &mut State) -> Result<usize, LuaError> {
    if let v @ Value::Integer(_) = state.arg(1) {
        state.push(v)?;
        state.push(Value::Float(0.0))?; // no fractional part
        return Ok(2);
    }
    let n = state.check_number(1)?;
    let ip = if n < 0.0 { m::ceil(n) } else { m::floor(n) };
    pushnumint(state, ip)?;
    // The test is needed for infinities.
    state.push(Value::Float(if n == ip { 0.0 } else { n - ip }))?;
    Ok(2)
}

/// `math.sqrt(x)` (`math_sqrt`).
#[inline]
fn sqrt(state: &mut State) -> Result<usize, LuaError> {
    if let Value::Float(x) = state.arg(1) {
        let th = &mut *state.thread;
        let top = th.top;
        th.stack[top] = Value::Float(m::sqrt(x));
        th.top = top + 1;
        return Ok(1);
    }
    let x = state.check_number(1)?;
    push_float(state, m::sqrt(x))
}

/// `math.ult(m, n)` (`math_ult`): whether `m < n` as unsigned integers.
fn ult(state: &mut State) -> Result<usize, LuaError> {
    let a = state.check_integer(1)?;
    let b = state.check_integer(2)?;
    state.push(Value::Boolean((a as u64) < (b as u64)))?;
    Ok(1)
}

/// `math.log(x [, base])` (`math_log`): the natural logarithm, or the one
/// in `base` (with the C library's `log2` and `log10` for 2 and 10).
fn log(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    let res = if state.arg(2).is_nil() {
        m::log(x)
    } else {
        let base = state.check_number(2)?;
        if base == 2.0 {
            m::log2(x)
        } else if base == 10.0 {
            m::log10(x)
        } else {
            m::log(x) / m::log(base)
        }
    };
    push_float(state, res)
}

/// `math.exp(x)` (`math_exp`).
fn exp(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, m::exp(x))
}

/// `math.deg(x)` (`math_deg`): radians to degrees.
fn deg(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, x * (180.0 / core::f64::consts::PI))
}

/// `math.rad(x)` (`math_rad`): degrees to radians.
fn rad(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    push_float(state, x * (core::f64::consts::PI / 180.0))
}

/// `math.frexp(x)` (`math_frexp`): `m` and `e` with `x = m * 2^e` and
/// `0.5 <= |m| < 1`.
fn frexp(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    let (mantissa, e) = m::frexp(x);
    state.push(Value::Float(mantissa))?;
    state.push(Value::Integer(i64::from(e)))?;
    Ok(2)
}

/// `math.ldexp(m, e)` (`math_ldexp`): `m * 2^e`. Like the reference's
/// cast to `int`, `e` keeps its low 32 bits.
fn ldexp(state: &mut State) -> Result<usize, LuaError> {
    let x = state.check_number(1)?;
    let e = state.check_integer(2)? as i32;
    push_float(state, m::ldexp(x, e))
}

/// `math.min(x, ...)` (`math_min`): the minimum by `<`, metamethods
/// included.
fn min(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    if n < 1 {
        return Err(state.arg_error(1, b"value expected"));
    }
    let mut imin = 1;
    for i in 2..=n {
        if state.less_than(state.arg(i), state.arg(imin))? {
            imin = i;
        }
    }
    let v = state.arg(imin);
    state.push(v)?;
    Ok(1)
}

/// `math.max(x, ...)` (`math_max`): the maximum by `<`, metamethods
/// included.
fn max(state: &mut State) -> Result<usize, LuaError> {
    let n = state.arg_count();
    if n < 1 {
        return Err(state.arg_error(1, b"value expected"));
    }
    let mut imax = 1;
    for i in 2..=n {
        if state.less_than(state.arg(imax), state.arg(i))? {
            imax = i;
        }
    }
    let v = state.arg(imax);
    state.push(v)?;
    Ok(1)
}

/// `math.type(x)` (`math_type`): `"integer"`, `"float"`, or `fail` for a
/// value that is not a number.
fn type_(state: &mut State) -> Result<usize, LuaError> {
    let v = match state.arg(1) {
        Value::Integer(_) => state.string_value(b"integer"),
        Value::Float(_) => state.string_value(b"float"),
        _ => {
            state.check_any(1)?;
            Value::Nil // `luaL_pushfail`
        }
    };
    state.push(v)?;
    Ok(1)
}

// ---------------------------------------------------------------------------
// The pseudo-random generator, xoshiro256**
// ---------------------------------------------------------------------------

/// The state of the generator (`RanState`), the payload of the userdata
/// that is the upvalue of `random` and `randomseed`.
#[derive(Debug, Clone, Copy)]
struct RanState([u64; 4]);

impl Payload for RanState {}

/// The next value of the generator (`nextrand`).
fn nextrand(state: &mut [u64; 4]) -> u64 {
    let state0 = state[0];
    let state1 = state[1];
    let state2 = state[2] ^ state0;
    let state3 = state[3] ^ state1;
    let res = state1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
    state[0] = state0 ^ state3;
    state[1] = state1 ^ state2;
    state[2] = state2 ^ (state1 << 17);
    state[3] = state3.rotate_left(45);
    res
}

/// The binary digits of the mantissa of a float (`FIGS`).
const FIGS: u32 = f64::MANTISSA_DIGITS;

/// A random value as a float in `[0, 1)`, from its `FIGS` high bits
/// (`I2d`).
fn i2d(x: u64) -> f64 {
    // 2^-FIGS
    let scale = 0.5 / (1u64 << (FIGS - 1)) as f64;
    ((x >> (64 - FIGS)) as i64) as f64 * scale
}

/// Projects the random integer `ran` into `[0, n]` (`project`): `ran` is
/// masked to the smallest Mersenne number `lim >= n`, and new random
/// values are drawn until the result is not above `n`, so the projection
/// is uniform.
fn project(mut ran: u64, n: u64, state: &mut [u64; 4]) -> u64 {
    let mut lim = n;
    // Spread the '1' bits of `lim` to the right until it is a Mersenne
    // number.
    let mut sh = 1;
    while lim & lim.wrapping_add(1) != 0 {
        lim |= lim >> sh;
        sh *= 2;
    }
    loop {
        ran &= lim;
        if ran <= n {
            return ran;
        }
        ran = nextrand(state);
    }
}

/// Runs `f` on the generator state in the userdata upvalue of the running
/// function.
fn with_ranstate<R>(state: &mut State, f: impl FnOnce(&mut [u64; 4]) -> R) -> Result<R, LuaError> {
    let Value::Userdata(u) = state.rust_upvalue(0)? else {
        unreachable!("the upvalue of the random functions is their state")
    };
    Ok(state
        .userdata_payload_mut::<RanState, R>(u, |s| f(&mut s.0))?
        .expect("the payload of the random state is a `RanState`"))
}

/// `math.random([m [, n]])` (`math_random`): a float in `[0, 1)`, an
/// integer in `[1, m]` or `[m, n]`, or with `m` 0 an integer with all bits
/// random.
fn random(state: &mut State) -> Result<usize, LuaError> {
    let rv = with_ranstate(state, nextrand)?;
    let (low, up) = match state.arg_count() {
        0 => return push_float(state, i2d(rv)),
        1 => {
            let up = state.check_integer(1)?;
            if up == 0 {
                // A single 0: a full random integer.
                state.push(Value::Integer(rv as i64))?;
                return Ok(1);
            }
            (1, up)
        }
        2 => (state.check_integer(1)?, state.check_integer(2)?),
        _ => return Err(state.l_error(b"wrong number of arguments")),
    };
    // A random integer in `[low, up]`.
    if low > up {
        return Err(state.arg_error(1, b"interval is empty"));
    }
    // Project into `[0, up - low]`.
    let n = (up as u64).wrapping_sub(low as u64);
    let p = with_ranstate(state, |s| project(rv, n, s))?;
    state.push(Value::Integer(p.wrapping_add(low as u64) as i64))?;
    Ok(1)
}

/// The generator state for the seed `n1`, `n2` (`setseed`).
fn seeded(n1: u64, n2: u64) -> [u64; 4] {
    let mut s = [n1, 0xff, n2, 0]; // 0xff avoids a zero state
    for _ in 0..16 {
        nextrand(&mut s); // discard the initial values to "spread" the seed
    }
    s
}

/// `math.randomseed([x [, y]])` (`math_randomseed`): seeds the generator
/// with `x` and `y` (default 0), or "randomly" without arguments; returns
/// the two seed components.
fn randomseed(state: &mut State) -> Result<usize, LuaError> {
    let (n1, n2) = if state.arg_missing(1) {
        let n1 = u64::from(state.make_seed());
        // In case the seed is not that random...
        let n2 = with_ranstate(state, nextrand)?;
        (n1, n2)
    } else {
        let n1 = state.check_integer(1)? as u64;
        let n2 = state.opt_integer(2, 0)? as u64;
        (n1, n2)
    };
    with_ranstate(state, |s| *s = seeded(n1, n2))?;
    state.push(Value::Integer(n1 as i64))?;
    state.push(Value::Integer(n2 as i64))?;
    Ok(2)
}

/// Registers `random` and `randomseed` in `lib` with their shared state, a
/// userdata seeded "randomly" (`setrandfunc`).
fn setrandfunc(state: &mut State, lib: Gc<Table>) {
    let s = seeded(u64::from(state.make_seed()), 0);
    let u = state.new_userdata(Some(Box::new(RanState(s))), 0);
    for (name, func) in [("random", random as RustFn), ("randomseed", randomseed)] {
        let f = state.new_rust_function(func, alloc::vec![Value::Userdata(u)]);
        let _ = state.raw_set_str(lib, name, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first values of the reference generator for `randomseed(42)`:
    /// `math.random(0)` three times in `lua5.5`.
    #[test]
    fn xoshiro_matches_the_reference() {
        let mut s = seeded(42, 0);
        let got: [i64; 3] = core::array::from_fn(|_| nextrand(&mut s) as i64);
        assert_eq!(got, XOSHIRO_42);
    }

    /// `printf 'math.randomseed(42) print(math.random(0), math.random(0),
    /// math.random(0))' | lua5.5 -`
    const XOSHIRO_42: [i64; 3] = [
        -1276290044721465627,
        8333941968102511665,
        -8358531260401861301,
    ];

    #[test]
    fn project_stays_in_range() {
        let mut s = [1, 2, 3, 4];
        for n in [0, 1, 2, 3, 7, 8, 100, u64::MAX >> 1, u64::MAX] {
            for _ in 0..50 {
                let r = nextrand(&mut s);
                assert!(project(r, n, &mut s) <= n);
            }
        }
    }

    /// The `libm` functions of the `no_std` build agree with the C library
    /// of the `std` build within one unit in the last place.
    #[cfg(feature = "std")]
    #[test]
    fn libm_agrees_with_the_c_library() {
        let ulps = |a: f64, b: f64| {
            if a.is_nan() && b.is_nan() {
                0
            } else {
                (a.to_bits() as i64 - b.to_bits() as i64).unsigned_abs()
            }
        };
        type F = fn(f64) -> f64;
        let unary: [(&str, F, F); 12] = [
            ("floor", libm::floor, f64::floor),
            ("ceil", libm::ceil, f64::ceil),
            ("sqrt", libm::sqrt, f64::sqrt),
            ("sin", libm::sin, f64::sin),
            ("cos", libm::cos, f64::cos),
            ("tan", libm::tan, f64::tan),
            ("asin", libm::asin, f64::asin),
            ("acos", libm::acos, f64::acos),
            ("exp", libm::exp, f64::exp),
            ("log", libm::log, f64::ln),
            ("log2", libm::log2, f64::log2),
            ("log10", libm::log10, f64::log10),
        ];
        let mut args = alloc::vec![0.0, -0.0, f64::INFINITY, -f64::INFINITY, f64::NAN];
        let mut x = 1e-300;
        while x < 1e300 {
            args.extend([x, -x, 1.0 / x, x + 0.5]);
            x *= 3.7;
        }
        for (name, ours, c) in unary {
            for &x in &args {
                let (a, b) = (ours(x), c(x));
                assert!(ulps(a, b) <= 1, "{name}({x:e}) = {a:e}, C {b:e}");
            }
        }
        for &y in &args {
            for &x in &args[..20] {
                let (a, b) = (libm::atan2(y, x), y.atan2(x));
                assert!(ulps(a, b) <= 1, "atan2({y:e}, {x:e}) = {a:e}, C {b:e}");
            }
        }
    }

    #[test]
    fn floats_are_in_the_unit_interval() {
        assert_eq!(i2d(0), 0.0);
        assert!(i2d(u64::MAX) < 1.0);
        assert_eq!(i2d(1 << 63), 0.5);
    }
}
