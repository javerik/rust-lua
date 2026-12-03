//! Conversions and exact comparisons between Lua's number subtypes.
//!
//! Ports of the reference functions in `lvm.c` (`luaV_flttointns`,
//! `LTintfloat`, `LEintfloat`, `LTfloatint`, `LEfloatint`, `luaV_equalobj`)
//! and `l_strton` (string→number coercion, manual §3.4.3). Integer/float
//! comparisons are exact: an integer is never rounded to a float when that
//! would change the result. Only `core` is used (no `std` float functions).

use super::parse::{Number, str_to_number};

/// How [`float_to_int`] treats a float with a fractional part (`F2Imod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum F2I {
    /// Fail: only integral values convert (`F2Ieq`).
    Exact,
    /// Round down (`F2Ifloor`).
    Floor,
    /// Round up (`F2Iceil`).
    Ceil,
}

/// 2^63 as a float: the first float above the integer range.
const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

/// 2^52: every float with at least this magnitude is integral.
const TWO_POW_52: f64 = 4_503_599_627_370_496.0;

/// Number of bits in a float's significand, plus one (`NBM` in `llimits.h`).
const NBM: u32 = f64::MANTISSA_DIGITS;

/// The largest integral float not above `f` (C `floor`). NaN and the
/// infinities are returned unchanged, and `-0.0` stays `-0.0`.
pub(crate) fn floor(f: f64) -> f64 {
    // Large values, NaN and the infinities are already integral (or never).
    if !(f > -TWO_POW_52 && f < TWO_POW_52) || f == 0.0 {
        return f;
    }
    // The magnitude is below 2^52, so it fits in an `i64` and the cast
    // truncates toward zero.
    let t = f as i64 as f64;
    if t > f { t - 1.0 } else { t }
}

/// Whether the integer converts to a float exactly (`l_intfitsf`): its
/// magnitude is at most 2^53.
pub(crate) fn int_fits_float(i: i64) -> bool {
    i.unsigned_abs() <= 1 << NBM
}

/// Converts a float to an integer (`luaV_flttointns`). Returns `None` if the
/// rounded value is outside the integer range, if `f` is NaN, or if `mode` is
/// [`F2I::Exact`] and `f` has a fractional part.
pub(crate) fn float_to_int(f: f64, mode: F2I) -> Option<i64> {
    let mut fl = floor(f);
    if f != fl {
        match mode {
            F2I::Exact => return None,
            F2I::Floor => {}
            F2I::Ceil => fl += 1.0,
        }
    }
    // `lua_numbertointeger`: the range [-2^63, 2^63). NaN fails both tests.
    if (-TWO_POW_63..TWO_POW_63).contains(&fl) {
        Some(fl as i64)
    } else {
        None
    }
}

/// `i < f` (`LTintfloat`).
fn lt_int_float(i: i64, f: f64) -> bool {
    if int_fits_float(i) {
        (i as f64) < f
    } else {
        // i < f <=> i < ceil(f)
        match float_to_int(f, F2I::Ceil) {
            Some(fi) => i < fi,
            // `f` is out of the integer range or NaN.
            None => f > 0.0,
        }
    }
}

/// `i <= f` (`LEintfloat`).
fn le_int_float(i: i64, f: f64) -> bool {
    if int_fits_float(i) {
        (i as f64) <= f
    } else {
        // i <= f <=> i <= floor(f)
        match float_to_int(f, F2I::Floor) {
            Some(fi) => i <= fi,
            None => f > 0.0,
        }
    }
}

/// `f < i` (`LTfloatint`).
fn lt_float_int(f: f64, i: i64) -> bool {
    if int_fits_float(i) {
        f < i as f64
    } else {
        // f < i <=> floor(f) < i
        match float_to_int(f, F2I::Floor) {
            Some(fi) => fi < i,
            None => f < 0.0,
        }
    }
}

/// `f <= i` (`LEfloatint`).
fn le_float_int(f: f64, i: i64) -> bool {
    if int_fits_float(i) {
        f <= i as f64
    } else {
        // f <= i <=> ceil(f) <= i
        match float_to_int(f, F2I::Ceil) {
            Some(fi) => fi <= i,
            None => f < 0.0,
        }
    }
}

/// Exact numeric equality (`luaV_equalobj` for numbers): an integer and a
/// float are equal if the float is integral and has the same value.
pub(crate) fn num_eq(a: Number, b: Number) -> bool {
    match (a, b) {
        (Number::Int(x), Number::Int(y)) => x == y,
        (Number::Float(x), Number::Float(y)) => x == y,
        (Number::Int(i), Number::Float(f)) | (Number::Float(f), Number::Int(i)) => {
            float_to_int(f, F2I::Exact) == Some(i)
        }
    }
}

/// Exact `a < b` (`LTnum`).
pub(crate) fn num_lt(a: Number, b: Number) -> bool {
    match (a, b) {
        (Number::Int(x), Number::Int(y)) => x < y,
        (Number::Float(x), Number::Float(y)) => x < y,
        (Number::Int(i), Number::Float(f)) => lt_int_float(i, f),
        (Number::Float(f), Number::Int(i)) => lt_float_int(f, i),
    }
}

/// Exact `a <= b` (`LEnum`).
pub(crate) fn num_le(a: Number, b: Number) -> bool {
    match (a, b) {
        (Number::Int(x), Number::Int(y)) => x <= y,
        (Number::Float(x), Number::Float(y)) => x <= y,
        (Number::Int(i), Number::Float(f)) => le_int_float(i, f),
        (Number::Float(f), Number::Int(i)) => le_float_int(f, i),
    }
}

/// String→number coercion (`l_strton`, manual §3.4.3): the whole string must
/// be a numeral, with optional surrounding whitespace and sign.
///
/// This is the same parser the lexer uses ([`str_to_number`]), so `tonumber`
/// and numerals in source code agree. The reference stops at the first `\0`
/// of the C string and then fails because the length does not match; here
/// `\0` is neither a space nor a digit, so such strings fail as well.
pub(crate) fn str_to_num_coerce(s: &[u8]) -> Option<Number> {
    str_to_number(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Number::{Float, Int};

    const MAXI: i64 = i64::MAX;
    const MINI: i64 = i64::MIN;
    const TWO_POW_53: f64 = 9_007_199_254_740_992.0;

    #[test]
    fn floor_values() {
        assert_eq!(floor(1.5), 1.0);
        assert_eq!(floor(-1.5), -2.0);
        assert_eq!(floor(-0.5), -1.0);
        assert_eq!(floor(2.0), 2.0);
        assert_eq!(floor(-2.0), -2.0);
        assert_eq!(floor(0.25), 0.0);
        assert!(floor(-0.0).is_sign_negative());
        assert_eq!(floor(1e300), 1e300);
        assert_eq!(floor(f64::INFINITY), f64::INFINITY);
        assert_eq!(floor(f64::NEG_INFINITY), f64::NEG_INFINITY);
        assert!(floor(f64::NAN).is_nan());
        // Just below 2^52, with a fractional part.
        assert_eq!(floor(TWO_POW_52 - 0.5), TWO_POW_52 - 1.0);
        assert_eq!(floor(-TWO_POW_52 + 0.5), -TWO_POW_52);
    }

    #[test]
    fn float_to_int_modes() {
        assert_eq!(float_to_int(3.0, F2I::Exact), Some(3));
        assert_eq!(float_to_int(-0.0, F2I::Exact), Some(0));
        assert_eq!(float_to_int(3.5, F2I::Exact), None);
        assert_eq!(float_to_int(3.5, F2I::Floor), Some(3));
        assert_eq!(float_to_int(3.5, F2I::Ceil), Some(4));
        assert_eq!(float_to_int(-3.5, F2I::Floor), Some(-4));
        assert_eq!(float_to_int(-3.5, F2I::Ceil), Some(-3));
        assert_eq!(float_to_int(-0.5, F2I::Ceil), Some(0));
    }

    #[test]
    fn float_to_int_range() {
        assert_eq!(float_to_int(-TWO_POW_63, F2I::Exact), Some(MINI));
        assert_eq!(float_to_int(TWO_POW_63, F2I::Exact), None);
        assert_eq!(float_to_int(TWO_POW_63, F2I::Floor), None);
        // The largest float below 2^63.
        let below = f64::from_bits(TWO_POW_63.to_bits() - 1);
        assert_eq!(
            float_to_int(below, F2I::Exact),
            Some(9_223_372_036_854_774_784)
        );
        assert_eq!(
            float_to_int(f64::from_bits((-TWO_POW_63).to_bits() + 1), F2I::Exact),
            None
        );
        assert_eq!(float_to_int(f64::INFINITY, F2I::Floor), None);
        assert_eq!(float_to_int(f64::NEG_INFINITY, F2I::Ceil), None);
        assert_eq!(float_to_int(f64::NAN, F2I::Floor), None);
        assert_eq!(float_to_int(f64::NAN, F2I::Exact), None);
    }

    #[test]
    fn float_to_int_beyond_range_negative() {
        // -2^63 - 2048 is the float below -2^63.
        let below = f64::from_bits((-TWO_POW_63).to_bits() + 1);
        assert!(below < -TWO_POW_63);
        assert_eq!(float_to_int(below, F2I::Ceil), None);
    }

    #[test]
    fn int_fits_float_edges() {
        assert!(int_fits_float(0));
        assert!(int_fits_float(1 << 53));
        assert!(int_fits_float(-(1 << 53)));
        assert!(!int_fits_float((1 << 53) + 1));
        assert!(!int_fits_float(-(1 << 53) - 1));
        assert!(!int_fits_float(MAXI));
        assert!(!int_fits_float(MINI));
    }

    #[test]
    fn equality_is_exact() {
        // Same-subtype equality.
        assert!(num_eq(Int(3), Int(3)));
        assert!(!num_eq(Int(3), Int(4)));
        assert!(num_eq(Float(1.5), Float(1.5)));
        assert!(!num_eq(Float(1.5), Float(1.25)));
        // (1 << 53) + 1 == 2^53 is false.
        assert!(!num_eq(Int((1 << 53) + 1), Float(TWO_POW_53)));
        assert!(num_eq(Int(1 << 53), Float(TWO_POW_53)));
        // math.maxinteger + 0.0 == math.maxinteger is false.
        assert!(!num_eq(Float(MAXI as f64), Int(MAXI)));
        assert!(num_eq(Float(-TWO_POW_63), Int(MINI)));
        assert!(num_eq(Int(1), Float(1.0)));
        assert!(num_eq(Int(0), Float(-0.0)));
        assert!(!num_eq(Int(1), Float(1.5)));
        assert!(!num_eq(Int(0), Float(f64::NAN)));
        assert!(!num_eq(Float(f64::NAN), Float(f64::NAN)));
        assert!(num_eq(Float(0.0), Float(-0.0)));
        assert!(!num_eq(Int(MAXI), Float(f64::INFINITY)));
    }

    #[test]
    fn less_than_int_float() {
        // math.maxinteger < 2^63 is true.
        assert!(num_lt(Int(MAXI), Float(TWO_POW_63)));
        assert!(num_le(Int(MAXI), Float(TWO_POW_63)));
        assert!(!num_lt(Float(TWO_POW_63), Int(MAXI)));
        assert!(!num_le(Float(TWO_POW_63), Int(MAXI)));
        // math.mininteger == -2^63.
        assert!(!num_lt(Int(MINI), Float(-TWO_POW_63)));
        assert!(num_le(Int(MINI), Float(-TWO_POW_63)));
        assert!(!num_lt(Float(-TWO_POW_63), Int(MINI)));
        assert!(num_le(Float(-TWO_POW_63), Int(MINI)));
        // 2^53 + 1 rounds to 2^53 as a float, but the comparison is exact.
        assert!(num_lt(Float(TWO_POW_53), Int((1 << 53) + 1)));
        assert!(!num_le(Int((1 << 53) + 1), Float(TWO_POW_53)));
        assert!(num_lt(Int(-(1 << 53) - 1), Float(-TWO_POW_53)));
    }

    #[test]
    fn less_than_large_ints_with_fractions() {
        let i = (1 << 60) + 1;
        let f = (1u64 << 60) as f64 + 256.0; // representable, above i
        assert!(num_lt(Int(i), Float(f)));
        assert!(num_le(Int(i), Float(f)));
        assert!(!num_lt(Float(f), Int(i)));
        assert!(num_lt(Float(-f), Int(-i)));
        assert!(num_le(Float(-f), Int(-i)));
        assert!(!num_le(Int(-i), Float(-f)));
    }

    #[test]
    fn comparisons_with_infinities_and_nan() {
        for i in [0, 1, MAXI, MINI, 1 << 53, (1 << 53) + 1] {
            assert!(num_lt(Int(i), Float(f64::INFINITY)), "{i}");
            assert!(num_le(Int(i), Float(f64::INFINITY)), "{i}");
            assert!(num_lt(Float(f64::NEG_INFINITY), Int(i)), "{i}");
            assert!(num_le(Float(f64::NEG_INFINITY), Int(i)), "{i}");
            assert!(!num_lt(Float(f64::INFINITY), Int(i)), "{i}");
            assert!(!num_lt(Int(i), Float(f64::NEG_INFINITY)), "{i}");
            // NaN compares false with everything.
            assert!(!num_lt(Int(i), Float(f64::NAN)), "{i}");
            assert!(!num_le(Int(i), Float(f64::NAN)), "{i}");
            assert!(!num_lt(Float(f64::NAN), Int(i)), "{i}");
            assert!(!num_le(Float(f64::NAN), Int(i)), "{i}");
            assert!(!num_eq(Int(i), Float(f64::NAN)), "{i}");
        }
        assert!(!num_lt(Float(f64::NAN), Float(f64::NAN)));
        assert!(!num_le(Float(f64::NAN), Float(1.0)));
    }

    #[test]
    fn same_subtype_comparisons() {
        assert!(num_lt(Int(1), Int(2)));
        assert!(!num_lt(Int(2), Int(2)));
        assert!(num_le(Int(2), Int(2)));
        assert!(num_lt(Float(1.0), Float(1.5)));
        assert!(num_le(Float(-0.0), Float(0.0)));
        assert!(!num_lt(Float(-0.0), Float(0.0)));
        assert!(num_lt(Int(1), Float(1.5)));
        assert!(num_le(Float(1.0), Int(1)));
        assert!(!num_lt(Float(1.0), Int(1)));
    }

    #[test]
    fn string_coercion() {
        assert_eq!(str_to_num_coerce(b" 10 "), Some(Int(10)));
        assert_eq!(str_to_num_coerce(b"0x10"), Some(Int(16)));
        assert_eq!(str_to_num_coerce(b"1e1"), Some(Float(10.0)));
        assert_eq!(str_to_num_coerce(b"0x1p4"), Some(Float(16.0)));
        assert_eq!(str_to_num_coerce(b"\t-7\n"), Some(Int(-7)));
        assert_eq!(str_to_num_coerce(b"10 x"), None);
        assert_eq!(str_to_num_coerce(b""), None);
        assert_eq!(str_to_num_coerce(b"  "), None);
        assert_eq!(str_to_num_coerce(b"1\0"), None);
        assert_eq!(str_to_num_coerce(b"inf"), None);
        assert_eq!(str_to_num_coerce(b"nan"), None);
    }
}
