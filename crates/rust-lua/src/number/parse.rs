//! Conversion of numerals to Lua numbers (`luaO_str2num` in the reference).
//!
//! This only uses `core`. Decimal floats go through `core`'s correctly rounded
//! `f64` parser. Hexadecimal floats use our own correctly rounded conversion,
//! because `core` does not parse them. This matches the reference interpreter,
//! which uses C99 `strtod` for both.

/// A Lua number: an integer or a float subtype.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Number {
    Int(i64),
    Float(f64),
}

/// `lisspace` in the reference (C `isspace` in the "C" locale).
pub(crate) fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Converts a numeral to a number, like `luaO_str2num`.
///
/// Leading and trailing spaces and a sign are accepted. The numeral is tried
/// as an integer first. A decimal integer that does not fit in an `i64` becomes
/// a float, and a hexadecimal integer wraps around. `inf` and `nan` are
/// rejected. Returns `None` if `s` is not a valid numeral.
pub(crate) fn str_to_number(s: &[u8]) -> Option<Number> {
    let start = s.iter().position(|&c| !is_space(c))?;
    let end = s.iter().rposition(|&c| !is_space(c))? + 1;
    let s = &s[start..end];
    if let Some(i) = str_to_int(s) {
        return Some(Number::Int(i));
    }
    str_to_float(s).map(Number::Float)
}

/// Splits off an optional sign. Returns `true` for a minus sign.
fn split_sign(s: &[u8]) -> (bool, &[u8]) {
    match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    }
}

fn hex_prefix(s: &[u8]) -> Option<&[u8]> {
    match s {
        [b'0', b'x' | b'X', rest @ ..] => Some(rest),
        _ => None,
    }
}

/// `l_str2int`: `s` has no surrounding spaces.
fn str_to_int(s: &[u8]) -> Option<i64> {
    let (neg, s) = split_sign(s);
    let mut a: u64 = 0;
    if let Some(digits) = hex_prefix(s) {
        if digits.is_empty() {
            return None;
        }
        for &c in digits {
            let d = hex_value(c)?;
            a = a.wrapping_mul(16).wrapping_add(u64::from(d));
        }
    } else {
        if s.is_empty() {
            return None;
        }
        // The magnitude may reach 2^63 only for a negative number.
        let max = if neg { 1u64 << 63 } else { i64::MAX as u64 };
        for &c in s {
            if !c.is_ascii_digit() {
                return None;
            }
            a = a
                .checked_mul(10)
                .and_then(|a| a.checked_add(u64::from(c - b'0')))
                .filter(|&a| a <= max)?;
        }
    }
    let a = if neg { a.wrapping_neg() } else { a };
    Some(a as i64)
}

/// `l_str2d`: `s` has no surrounding spaces.
fn str_to_float(s: &[u8]) -> Option<f64> {
    // Like the reference, the first of `. x X n N` decides the mode.
    match s.iter().find(|c| b".xXnN".contains(c)) {
        Some(b'n' | b'N') => None,
        Some(b'x' | b'X') => {
            let (neg, rest) = split_sign(s);
            let value = hex_to_float(hex_prefix(rest)?)?;
            Some(if neg { -value } else { value })
        }
        _ => core::str::from_utf8(s).ok()?.parse::<f64>().ok(),
    }
}

/// Number of significant hex digits kept exactly (60 bits). Further digits
/// only matter as a "sticky" bit for rounding.
const MAX_HEX_DIGITS: u32 = 15;

/// Converts the part after `0x` of a hexadecimal float, rounding to nearest
/// with ties to even (as C99 `strtod` does).
fn hex_to_float(s: &[u8]) -> Option<f64> {
    let mut mantissa: u64 = 0;
    let mut digits = 0u32; // significant digits stored in `mantissa`
    let mut any_digit = false;
    let mut sticky = false; // a non-zero digit was dropped
    let mut exp: i64 = 0; // binary exponent of the last stored digit
    let mut seen_dot = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'.' {
            if seen_dot {
                return None;
            }
            seen_dot = true;
        } else if let Some(d) = hex_value(c) {
            any_digit = true;
            if mantissa == 0 && d == 0 {
                // Leading zero: only its position matters.
                if seen_dot {
                    exp -= 4;
                }
            } else if digits < MAX_HEX_DIGITS {
                mantissa = mantissa * 16 + u64::from(d);
                digits += 1;
                if seen_dot {
                    exp -= 4;
                }
            } else {
                sticky |= d != 0;
                if !seen_dot {
                    exp = exp.saturating_add(4);
                }
            }
        } else {
            break;
        }
        i += 1;
    }
    if !any_digit {
        return None;
    }
    if i < s.len() {
        // Only an exponent may follow: [pP][+-]?digits
        if !matches!(s[i], b'p' | b'P') {
            return None;
        }
        let (neg, digits) = split_sign(&s[i + 1..]);
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let mut e: i64 = 0;
        for &c in digits {
            // Saturate: anything this large overflows or underflows anyway.
            e = (e * 10 + i64::from(c - b'0')).min(1 << 40);
        }
        exp = exp.saturating_add(if neg { -e } else { e });
    }
    Some(compose_float(mantissa, exp, sticky))
}

/// Rounds `mantissa * 2^exp` (plus a little more if `sticky`) to the nearest
/// `f64`, ties to even. `mantissa` has at most 60 significant bits.
fn compose_float(mantissa: u64, exp: i64, sticky: bool) -> f64 {
    if mantissa == 0 {
        return 0.0;
    }
    let bits = i64::from(64 - mantissa.leading_zeros());
    // The value lies in [2^top, 2^(top + 1)).
    let top = exp.saturating_add(bits - 1);
    if top > 1023 {
        return f64::INFINITY;
    }
    // Number of significant bits the result can hold (fewer for subnormals).
    let precision = if top >= -1022 { 53 } else { top + 1075 };
    if precision < 0 {
        return 0.0; // below half of the smallest subnormal
    }
    let shift = bits - precision; // low bits of `mantissa` to round away
    let mut kept = if shift <= 0 {
        mantissa << -shift
    } else {
        let dropped = mantissa & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let kept = mantissa >> shift;
        let round_up = dropped > half || (dropped == half && (sticky || kept & 1 == 1));
        kept + u64::from(round_up)
    };
    if precision == 53 || top >= -1022 {
        let mut top = top;
        if kept == 1 << 53 {
            kept >>= 1;
            top += 1;
            if top > 1023 {
                return f64::INFINITY;
            }
        }
        let biased = (top + 1023) as u64;
        f64::from_bits((biased << 52) | (kept & ((1 << 52) - 1)))
    } else {
        // Subnormal: the raw bits are the significand. A carry into bit 52
        // yields the smallest normal number, which is also correct.
        f64::from_bits(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str) -> Option<Number> {
        str_to_number(s.as_bytes())
    }

    fn float(s: &str) -> f64 {
        match num(s) {
            Some(Number::Float(f)) => f,
            other => panic!("{s}: expected a float, got {other:?}"),
        }
    }

    fn int(s: &str) -> i64 {
        match num(s) {
            Some(Number::Int(i)) => i,
            other => panic!("{s}: expected an integer, got {other:?}"),
        }
    }

    #[test]
    fn decimal_integers() {
        assert_eq!(int("0"), 0);
        assert_eq!(int("  42\t\n"), 42);
        assert_eq!(int("-17"), -17);
        assert_eq!(int("+5"), 5);
        assert_eq!(int("9223372036854775807"), i64::MAX);
        assert_eq!(int("-9223372036854775808"), i64::MIN);
    }

    #[test]
    fn overflowing_decimal_integers_become_floats() {
        assert_eq!(float("9223372036854775808"), 9223372036854775808.0);
        assert_eq!(float("-9223372036854775809"), -9223372036854775809.0);
        assert_eq!(
            float("123456789012345678901234567890"),
            1.2345678901234568e29
        );
    }

    #[test]
    fn hex_integers_wrap_around() {
        assert_eq!(int("0x10"), 16);
        assert_eq!(int("0XfF"), 255);
        assert_eq!(int("0x7fffffffffffffff"), i64::MAX);
        assert_eq!(int("0xffffffffffffffff"), -1);
        assert_eq!(int("0x10000000000000000"), 0);
        assert_eq!(int("0xffffffffffffffffff"), -1);
        assert_eq!(int("-0x1"), -1);
    }

    #[test]
    fn decimal_floats() {
        assert_eq!(float("1.5"), 1.5);
        assert_eq!(float(".5"), 0.5);
        assert_eq!(float("5."), 5.0);
        assert_eq!(float("1e2"), 100.0);
        assert_eq!(float("1E+2"), 100.0);
        assert_eq!(float("2.5e-3"), 0.0025);
        assert_eq!(float(" -3.0 "), -3.0);
        assert_eq!(float("1e400"), f64::INFINITY);
        assert_eq!(float("0.1"), 0.1);
    }

    #[test]
    fn hex_floats() {
        assert_eq!(float("0x1p4"), 16.0);
        assert_eq!(float("0x.1p4"), 1.0);
        assert_eq!(float("0xA.8p0"), 10.5);
        assert_eq!(float("0x.8"), 0.5);
        assert_eq!(float("0x8."), 8.0);
        assert_eq!(float("0x1P-2"), 0.25);
        assert_eq!(float("-0x1p+1"), -2.0);
        assert_eq!(float("0x0.0001p16"), 1.0);
        assert_eq!(float("0x0p0"), 0.0);
        assert_eq!(float("0x1p1024"), f64::INFINITY);
        assert_eq!(float("0x1.fffffffffffffp1023"), f64::MAX);
        assert_eq!(float("0x1p99999999999999999999"), f64::INFINITY);
        assert_eq!(float("0x1p-99999999999999999999"), 0.0);
    }

    #[test]
    fn hex_floats_round_like_strtod() {
        // Values checked against the reference lua 5.5.1 (glibc strtod).
        assert_eq!(float("0x1.00000000000008p0"), 1.0); // tie, to even
        assert!(float("0x1.000000000000080000001p0") > 1.0); // sticky bit
        assert_eq!(float("0x1.00000000000018p0"), 1.0 + 2.0 * f64::EPSILON); // tie, to even
        assert_eq!(float("0xffffffffffffffffffffffffp0"), 7.922816251426434e28);
        assert_eq!(float("0x1p-1074"), 5e-324);
        assert_eq!(float("0x1p-1075"), 0.0); // tie, to even (zero)
        assert_eq!(float("0x1.8p-1074"), 1e-323); // tie, to even
        assert_eq!(float("0x3p-1076"), 5e-324);
        assert_eq!(float("0x1.0000000000001p-1075"), 5e-324);
        assert_eq!(float("0x1p-1022"), f64::MIN_POSITIVE);
        assert_eq!(float("0x0.fffffffffffff8p-1022"), f64::MIN_POSITIVE); // carry
        assert_eq!(float("0x1.fffffffffffff8p1023"), f64::INFINITY); // carry
    }

    #[test]
    fn invalid_numerals() {
        for s in [
            "", "  ", "-", "0x", "0x.", "0xp1", "1e", "1e+", "1.2.3", "0x1p", "0x1p+", "0x1.2.3",
            "inf", "nan", "-inf", "1n", "3-4", "0xg", "1 2", "- 1", "--1", "1x", "0x1q", ".",
        ] {
            assert_eq!(num(s), None, "{s:?}");
        }
    }
}
