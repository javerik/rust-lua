//! Integer and float arithmetic with the reference semantics
//! (`luaO_rawarith`, `intarith` and `numarith` in `lobject.c`, and
//! `luaV_idiv`, `luaV_mod`, `luaV_modf` and `luaV_shiftl` in `lvm.c`).
//!
//! Integer operations wrap around on overflow. Integer division and modulo
//! by zero are errors; float division by zero follows IEEE 754. The
//! compiler folds constants with these functions, and the VM (#7) uses them
//! for its arithmetic instructions.
//!
//! [`pow`] is the C library's `pow` with the `std` feature, like in the
//! reference. `core` has no `pow`, so without `std` it is `libm::pow`, the
//! pure-Rust port of musl's. Its results are correctly rounded in nearly
//! all cases and exact when the exact value is representable (for example
//! `2^53` or `3^4`), so they can differ from glibc's in the last bit of an
//! inexact result.

use super::convert::{F2I, float_to_int, floor};
use super::parse::Number;

/// An arithmetic or bitwise operator, in the order of the reference
/// (`LUA_OPADD` … `LUA_OPBNOT`). [`Unm`](ArithOp::Unm) and
/// [`BNot`](ArithOp::BNot) are unary; they ignore their second operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArithOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `%`
    Mod,
    /// `^`
    Pow,
    /// `/`
    Div,
    /// `//`
    IDiv,
    /// `&`
    BAnd,
    /// `|`
    BOr,
    /// `~`
    BXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// unary `-`
    Unm,
    /// unary `~`
    BNot,
}

impl ArithOp {
    /// Whether the operator works on integers only (the bitwise ones).
    pub(crate) fn is_bitwise(self) -> bool {
        matches!(
            self,
            ArithOp::BAnd
                | ArithOp::BOr
                | ArithOp::BXor
                | ArithOp::Shl
                | ArithOp::Shr
                | ArithOp::BNot
        )
    }
}

/// Why an operation on numbers has no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArithError {
    /// A bitwise operation on a float without an exact integer value
    /// (`number has no integer representation`).
    NoInteger,
    /// Integer `//` by zero (`attempt to perform 'n//0'`).
    IDivByZero,
    /// Integer `%` by zero (`attempt to perform 'n%%0'`).
    ModByZero,
}

/// Number of bits in an integer (`NBITS`).
const NBITS: i64 = i64::BITS as i64;

/// Integer floor division (`luaV_idiv`). `None` if `n` is zero.
#[inline]
pub(crate) fn idiv(m: i64, n: i64) -> Option<i64> {
    match n {
        0 => None,
        // `m // -1` is `-m`, which wraps for the minimum integer.
        -1 => Some(m.wrapping_neg()),
        _ => {
            let q = m / n; // truncates toward zero
            // round toward minus infinity when the quotient is negative and
            // not exact
            if (m ^ n) < 0 && m % n != 0 {
                Some(q - 1)
            } else {
                Some(q)
            }
        }
    }
}

/// Integer modulo, with the sign of the divisor (`luaV_mod`). `None` if
/// `n` is zero.
#[inline]
pub(crate) fn imod(m: i64, n: i64) -> Option<i64> {
    match n {
        0 => None,
        // avoids the overflow of the minimum integer `% -1`
        -1 => Some(0),
        _ => {
            let r = m % n;
            if r != 0 && (r ^ n) < 0 {
                Some(r + n) // the result has the sign of the divisor
            } else {
                Some(r)
            }
        }
    }
}

/// Float modulo, with the sign of the divisor (`luaV_modf`).
pub(crate) fn fmod(m: f64, n: f64) -> f64 {
    let r = m % n; // C `fmod`
    if if r > 0.0 { n < 0.0 } else { r < 0.0 && n > 0.0 } {
        r + n
    } else {
        r
    }
}

/// `x << y`, a logical shift; a negative `y` shifts right, and shifts by
/// 64 or more bits give zero (`luaV_shiftl`).
#[inline]
pub(crate) fn shiftl(x: i64, y: i64) -> i64 {
    if y < 0 {
        if y <= -NBITS {
            0
        } else {
            ((x as u64) >> -y) as i64
        }
    } else if y >= NBITS {
        0
    } else {
        ((x as u64) << y) as i64
    }
}

/// `x >> y` (`luaV_shiftr`).
#[inline]
pub(crate) fn shiftr(x: i64, y: i64) -> i64 {
    shiftl(x, y.wrapping_neg())
}

/// An operation on two integers (`intarith`).
#[inline]
pub(crate) fn int_arith(op: ArithOp, a: i64, b: i64) -> Result<i64, ArithError> {
    Ok(match op {
        ArithOp::Add => a.wrapping_add(b),
        ArithOp::Sub => a.wrapping_sub(b),
        ArithOp::Mul => a.wrapping_mul(b),
        ArithOp::Mod => imod(a, b).ok_or(ArithError::ModByZero)?,
        ArithOp::IDiv => idiv(a, b).ok_or(ArithError::IDivByZero)?,
        ArithOp::BAnd => a & b,
        ArithOp::BOr => a | b,
        ArithOp::BXor => a ^ b,
        ArithOp::Shl => shiftl(a, b),
        ArithOp::Shr => shiftr(a, b),
        ArithOp::Unm => a.wrapping_neg(),
        ArithOp::BNot => !a,
        ArithOp::Pow | ArithOp::Div => unreachable!("{op:?} is a float operation"),
    })
}

/// An operation on two floats (`numarith`).
#[inline]
pub(crate) fn float_arith(op: ArithOp, a: f64, b: f64) -> f64 {
    match op {
        ArithOp::Add => a + b,
        ArithOp::Sub => a - b,
        ArithOp::Mul => a * b,
        ArithOp::Div => a / b,
        ArithOp::Pow => pow(a, b),
        ArithOp::IDiv => floor(a / b),
        ArithOp::Unm => -a,
        ArithOp::Mod => fmod(a, b),
        _ => unreachable!("{op:?} is an integer operation"),
    }
}

/// The value of a number as a float (`tonumberns` for numbers).
fn to_float(n: Number) -> f64 {
    match n {
        Number::Int(i) => i as f64,
        Number::Float(f) => f,
    }
}

/// The value of a number as an integer, if it has an exact one
/// (`luaV_tointegerns` with `LUA_FLOORN2I`, which is `F2Ieq`).
pub(crate) fn to_integer(n: Number) -> Option<i64> {
    match n {
        Number::Int(i) => Some(i),
        Number::Float(f) => float_to_int(f, F2I::Exact),
    }
}

/// An operation on two numbers (`luaO_rawarith` without string coercion):
/// bitwise operations convert both operands to integers, `/` and `^`
/// operate on floats, and the others operate on integers if both operands
/// are integers and on floats otherwise.
pub(crate) fn raw_arith(op: ArithOp, a: Number, b: Number) -> Result<Number, ArithError> {
    if op.is_bitwise() {
        let (Some(i1), Some(i2)) = (to_integer(a), to_integer(b)) else {
            return Err(ArithError::NoInteger);
        };
        return int_arith(op, i1, i2).map(Number::Int);
    }
    match (op, a, b) {
        (ArithOp::Div | ArithOp::Pow, _, _) => {
            Ok(Number::Float(float_arith(op, to_float(a), to_float(b))))
        }
        (_, Number::Int(i1), Number::Int(i2)) => int_arith(op, i1, i2).map(Number::Int),
        _ => Ok(Number::Float(float_arith(op, to_float(a), to_float(b)))),
    }
}

// ---------------------------------------------------------------------------
// pow

/// `x^y` (`luai_numpow`, which is C `pow` except for `x*x` when `y` is 2;
/// `pow` does the same).
pub(crate) fn pow(x: f64, y: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.powf(y)
    }
    #[cfg(not(feature = "std"))]
    {
        libm::pow(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_division_rounds_down() {
        assert_eq!(idiv(7, 2), Some(3));
        assert_eq!(idiv(-7, 2), Some(-4));
        assert_eq!(idiv(7, -2), Some(-4));
        assert_eq!(idiv(-7, -2), Some(3));
        assert_eq!(idiv(6, -3), Some(-2));
        assert_eq!(idiv(1, 0), None);
        assert_eq!(idiv(i64::MIN, -1), Some(i64::MIN)); // wraps around
        assert_eq!(idiv(i64::MIN, 1), Some(i64::MIN));
    }

    #[test]
    fn integer_modulo_has_the_sign_of_the_divisor() {
        assert_eq!(imod(7, 3), Some(1));
        assert_eq!(imod(-7, 3), Some(2));
        assert_eq!(imod(7, -3), Some(-2));
        assert_eq!(imod(-7, -3), Some(-1));
        assert_eq!(imod(6, -3), Some(0));
        assert_eq!(imod(1, 0), None);
        assert_eq!(imod(i64::MIN, -1), Some(0));
        assert_eq!(imod(i64::MIN, i64::MAX), Some(i64::MAX - 1));
    }

    #[test]
    fn float_modulo_has_the_sign_of_the_divisor() {
        assert_eq!(fmod(5.5, 2.0), 1.5);
        assert_eq!(fmod(-5.5, 2.0), 0.5);
        assert_eq!(fmod(5.5, -2.0), -0.5);
        assert_eq!(fmod(-5.5, -2.0), -1.5);
        assert_eq!(fmod(-1.0, 1.0), 0.0);
        assert!(fmod(1.0, 0.0).is_nan());
        assert!(fmod(f64::INFINITY, 1.0).is_nan());
        assert_eq!(fmod(1.0, f64::INFINITY), 1.0);
        assert_eq!(fmod(-1.0, f64::INFINITY), f64::INFINITY);
        // the sign of a zero result is kept
        assert!(fmod(-4.0, 2.0).is_sign_negative());
        assert!(fmod(4.0, -2.0).is_sign_positive());
    }

    #[test]
    fn shifts_are_logical_and_saturate() {
        assert_eq!(shiftl(1, 3), 8);
        assert_eq!(shiftl(1, 63), i64::MIN);
        assert_eq!(shiftl(1, 64), 0);
        assert_eq!(shiftl(-1, -1), i64::MAX); // logical, not arithmetic
        assert_eq!(shiftl(-1, -64), 0);
        assert_eq!(shiftl(5, i64::MIN), 0);
        assert_eq!(shiftr(16, 2), 4);
        assert_eq!(shiftr(16, -2), 64);
        assert_eq!(shiftr(-1, 63), 1);
        assert_eq!(shiftr(1, i64::MIN), 0); // -i64::MIN wraps to itself
    }

    #[test]
    fn integer_operations_wrap_around() {
        assert_eq!(int_arith(ArithOp::Add, i64::MAX, 1), Ok(i64::MIN));
        assert_eq!(int_arith(ArithOp::Sub, i64::MIN, 1), Ok(i64::MAX));
        assert_eq!(int_arith(ArithOp::Mul, i64::MAX, 2), Ok(-2));
        assert_eq!(int_arith(ArithOp::Unm, i64::MIN, 0), Ok(i64::MIN));
        assert_eq!(int_arith(ArithOp::BNot, 0, 0), Ok(-1));
        assert_eq!(int_arith(ArithOp::IDiv, 1, 0), Err(ArithError::IDivByZero));
        assert_eq!(int_arith(ArithOp::Mod, 1, 0), Err(ArithError::ModByZero));
    }

    #[test]
    #[should_panic(expected = "is a float operation")]
    fn integer_pow_is_invalid() {
        let _ = int_arith(ArithOp::Pow, 1, 2);
    }

    #[test]
    #[should_panic(expected = "is an integer operation")]
    fn float_bitand_is_invalid() {
        let _ = float_arith(ArithOp::BAnd, 1.0, 2.0);
    }

    #[test]
    fn raw_arith_picks_the_subtype() {
        use Number::{Float, Int};
        let f = |op, a, b| raw_arith(op, a, b);
        assert_eq!(f(ArithOp::Add, Int(1), Int(2)), Ok(Int(3)));
        assert_eq!(f(ArithOp::Add, Int(1), Float(2.0)), Ok(Float(3.0)));
        assert_eq!(f(ArithOp::Div, Int(1), Int(2)), Ok(Float(0.5)));
        assert_eq!(f(ArithOp::Pow, Int(2), Int(10)), Ok(Float(1024.0)));
        assert_eq!(f(ArithOp::IDiv, Float(7.0), Int(2)), Ok(Float(3.0)));
        assert_eq!(f(ArithOp::IDiv, Int(7), Int(2)), Ok(Int(3)));
        assert_eq!(f(ArithOp::Mod, Float(-1.0), Int(3)), Ok(Float(2.0)));
        assert_eq!(f(ArithOp::BAnd, Float(3.0), Int(1)), Ok(Int(1)));
        assert_eq!(
            f(ArithOp::BAnd, Float(1.5), Int(1)),
            Err(ArithError::NoInteger)
        );
        assert_eq!(
            f(ArithOp::Shl, Float(9223372036854775808.0), Int(1)),
            Err(ArithError::NoInteger)
        );
        assert_eq!(
            f(ArithOp::IDiv, Int(1), Int(0)),
            Err(ArithError::IDivByZero)
        );
        assert_eq!(
            f(ArithOp::IDiv, Float(1.0), Int(0)),
            Ok(Float(f64::INFINITY))
        );
        assert_eq!(f(ArithOp::Unm, Float(0.0), Int(0)), Ok(Float(-0.0)));
        assert!(matches!(f(ArithOp::Mod, Float(1.0), Int(0)), Ok(Float(n)) if n.is_nan()));
    }

    #[test]
    fn pow_exact_results() {
        pow_exact_results_of(pow);
        pow_exact_results_of(libm::pow);
    }

    #[test]
    fn pow_special_values() {
        pow_special_values_of(pow);
        pow_special_values_of(libm::pow);
    }

    fn pow_exact_results_of(pow: fn(f64, f64) -> f64) {
        assert_eq!(pow(2.0, 53.0), 9007199254740992.0);
        assert_eq!(pow(2.0, -1074.0), f64::from_bits(1)); // smallest subnormal
        assert_eq!(pow(2.0, 1023.0), f64::from_bits(0x7fe0_0000_0000_0000));
        assert_eq!(pow(2.0, 1024.0), f64::INFINITY);
        assert_eq!(pow(2.0, -1075.0), 0.0);
        assert_eq!(pow(3.0, 4.0), 81.0);
        assert_eq!(pow(10.0, 15.0), 1e15);
        assert_eq!(pow(-2.0, 3.0), -8.0);
        assert_eq!(pow(-2.0, 2.0), 4.0);
        assert_eq!(pow(4.0, 0.5), 2.0);
        assert_eq!(pow(0.5, -2.0), 4.0);
        assert_eq!(pow(7.0, -1.0), 1.0 / 7.0);
    }

    fn pow_special_values_of(pow: fn(f64, f64) -> f64) {
        let inf = f64::INFINITY;
        assert_eq!(pow(f64::NAN, 0.0), 1.0);
        assert_eq!(pow(1.0, f64::NAN), 1.0);
        assert!(pow(f64::NAN, 1.5).is_nan());
        assert!(pow(2.0, f64::NAN).is_nan());
        assert!(pow(-2.0, 0.5).is_nan());
        assert_eq!(pow(-1.0, inf), 1.0);
        assert_eq!(pow(2.0, inf), inf);
        assert_eq!(pow(2.0, -inf), 0.0);
        assert_eq!(pow(0.5, inf), 0.0);
        assert_eq!(pow(0.5, -inf), inf);
        assert_eq!(pow(0.0, -1.0), inf);
        assert_eq!(pow(-0.0, -1.0), -inf);
        assert_eq!(pow(-0.0, -2.0), inf);
        assert!(pow(-0.0, 3.0).is_sign_negative());
        assert!(pow(-0.0, 2.0).is_sign_positive());
        assert!(pow(-0.0, 0.5).is_sign_positive());
        assert_eq!(pow(-inf, 3.0), -inf);
        assert_eq!(pow(-inf, -3.0), 0.0);
        assert_eq!(pow(inf, 0.5), inf);
        assert_eq!(pow(10.0, 400.0), inf);
        assert_eq!(pow(-10.0, 401.0), -inf);
        assert_eq!(pow(10.0, -400.0), 0.0);
        assert_eq!(pow(1.0000001, 1e20), inf);
        assert_eq!(pow(0.9999999, 1e20), 0.0);
    }

    /// Compares `libm::pow`, the `no_std` path, with the C library on a
    /// grid of arguments: within one unit in the last place.
    #[cfg(feature = "std")]
    #[test]
    fn libm_pow_agrees_with_the_c_library() {
        let ulps = |a: f64, b: f64| (a.to_bits() as i64 - b.to_bits() as i64).unsigned_abs();
        let mut x = 1e-310;
        while x < 1e300 {
            for y in [
                -1074.5f64, -300.25, -17.0, -3.0, -2.5, -1.5, -0.5, 0.1, 0.25, 0.5, 1.5, 2.5, 3.0,
                7.0, 10.0, 31.7, 100.0, 1e6, 1e10,
            ] {
                for (x, y) in [(x, y), (-x, y.trunc())] {
                    let ours = libm::pow(x, y);
                    let c = x.powf(y);
                    assert!(ulps(ours, c) <= 1, "pow({x:e}, {y}) = {ours:e}, libm {c:e}");
                }
            }
            x *= 1.7;
        }
    }
}
