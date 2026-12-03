//! Number→string conversion as the reference does it (`tostringbuff` in
//! `lobject.c`): integers with `%lld`; floats with `%.15g` (`LUA_NUMBER_FMT`),
//! or `%.17g` (`LUA_NUMBER_FMT_N`) when the shorter form does not read back
//! as the same float, plus `.0` when the result would look like an integer.
//!
//! Without `std` there is no `printf`, so [`push_g`] implements C's `%g` on
//! top of `core`'s correctly rounded exponent formatting (`{:.*e}`), which
//! gives the same digits as glibc. `string.format` (#11) can build its `%g`
//! on [`push_g`].

use alloc::format;
use alloc::vec::Vec;

use super::parse::Number;

/// Significant digits of `tostring` for floats (`LUA_NUMBER_FMT` `"%.15g"`):
/// the most digits for which every decimal numeral reads back unchanged.
const FLOAT_DIGITS: usize = 15;

/// Significant digits when [`FLOAT_DIGITS`] are not enough for the float to
/// read back exactly (`LUA_NUMBER_FMT_N` `"%.17g"`).
const FLOAT_DIGITS_EXACT: usize = 17;

/// Appends the decimal form of `i` (`%lld`).
pub(crate) fn push_integer(buf: &mut Vec<u8>, i: i64) {
    let mut digits = [0u8; 20];
    let mut n = i.unsigned_abs();
    let mut pos = digits.len();
    loop {
        pos -= 1;
        digits[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if i < 0 {
        buf.push(b'-');
    }
    buf.extend_from_slice(&digits[pos..]);
}

/// Appends `f` as `tostring` shows it: `%.15g`, or `%.17g` if that does not
/// read back as `f`, then `.0` if the result looks like an integer (`1.0`,
/// `-0.0`, but `1e+15` and `inf` unchanged).
pub(crate) fn push_float(buf: &mut Vec<u8>, f: f64) {
    let start = buf.len();
    push_g(buf, f, FLOAT_DIGITS);
    if f.is_finite() && !reads_back_as(&buf[start..], f) {
        buf.truncate(start);
        push_g(buf, f, FLOAT_DIGITS_EXACT);
    }
    if buf[start..]
        .iter()
        .all(|&c| c == b'-' || c.is_ascii_digit())
    {
        buf.extend_from_slice(b".0");
    }
}

/// Appends `n` as `tostring` shows it.
pub(crate) fn push_number(buf: &mut Vec<u8>, n: Number) {
    match n {
        Number::Int(i) => push_integer(buf, i),
        Number::Float(f) => push_float(buf, f),
    }
}

/// Appends `f` formatted like C's `%.<precision>g` (no flags, no width).
///
/// A precision of 0 means 1. The value is rounded to `precision` significant
/// digits. With the decimal exponent `x` of the rounded value, `-4 <= x <
/// precision` uses fixed notation, anything else exponent notation with at
/// least two exponent digits. Trailing zeros and a trailing decimal point
/// are removed. The sign comes from the sign bit, so `-0.0` gives `-0` and a
/// NaN with the sign bit set gives `-nan`, as glibc prints them.
pub(crate) fn push_g(buf: &mut Vec<u8>, f: f64, precision: usize) {
    if f.is_sign_negative() {
        buf.push(b'-');
    }
    if f.is_nan() {
        buf.extend_from_slice(b"nan");
        return;
    }
    if f.is_infinite() {
        buf.extend_from_slice(b"inf");
        return;
    }
    let precision = precision.max(1);
    let abs = f64::from_bits(f.to_bits() & !(1 << 63));
    let (digits, exp) = decimal_digits(abs, precision);
    if exp < -4 || exp >= precision as i64 {
        // Exponent notation: d.ddde+XX
        buf.push(digits[0]);
        push_fraction(buf, &digits[1..]);
        buf.push(b'e');
        buf.push(if exp < 0 { b'-' } else { b'+' });
        let e = exp.unsigned_abs();
        if e < 10 {
            buf.push(b'0');
        }
        push_integer(buf, e as i64);
    } else if exp >= 0 {
        // Fixed notation with an integer part of exp + 1 digits.
        let int_len = exp as usize + 1;
        buf.extend_from_slice(&digits[..int_len]);
        push_fraction(buf, &digits[int_len..]);
    } else {
        // Fixed notation below 1: 0.000ddd
        buf.push(b'0');
        let mut frac = Vec::with_capacity(digits.len() + 4);
        frac.resize(exp.unsigned_abs() as usize - 1, b'0');
        frac.extend_from_slice(&digits);
        push_fraction(buf, &frac);
    }
}

/// Whether the `%g` output `s` converts back to `f` (`lua_str2number`, which
/// is `strtod`; `core`'s parser is correctly rounded as well).
fn reads_back_as(s: &[u8], f: f64) -> bool {
    core::str::from_utf8(s)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .is_some_and(|back| back == f)
}

/// Appends `.` and the fraction digits, without trailing zeros; nothing if
/// no digits are left.
fn push_fraction(buf: &mut Vec<u8>, frac: &[u8]) {
    let len = frac.iter().rposition(|&d| d != b'0').map_or(0, |p| p + 1);
    if len > 0 {
        buf.push(b'.');
        buf.extend_from_slice(&frac[..len]);
    }
}

/// The first `count` significant decimal digits of the finite, non-negative
/// `f`, correctly rounded (ties to even, like glibc), and the decimal
/// exponent of the first digit. Zero gives `count` zeros and exponent 0.
fn decimal_digits(f: f64, count: usize) -> (Vec<u8>, i64) {
    // `core` formats exactly: "d.ddde-5" (or "de3" for one digit).
    let s = format!("{:.*e}", count - 1, f);
    let (mantissa, exp) = s
        .split_once('e')
        .expect("exponent formatting always has an 'e'");
    let exp = exp
        .parse()
        .expect("exponent formatting gives a decimal exponent");
    let digits = mantissa.bytes().filter(|&c| c != b'.').collect();
    (digits, exp)
}

/// Flags, field width and precision accepted by `checkformat` (`lstrlib.c`).
#[derive(Clone, Copy, Default)]
pub(crate) struct PrintfOptions {
    pub left: bool,
    pub plus: bool,
    pub space: bool,
    pub alternate: bool,
    pub zero: bool,
    pub width: usize,
    pub precision: Option<usize>,
}

impl PrintfOptions {
    /// Append an already formatted field, implementing printf's field padding.
    /// `prefix` counts the sign/base prefix before numeric zero padding.
    pub(crate) fn push_field(self, out: &mut Vec<u8>, field: &[u8], prefix: usize) {
        let padding = self.width.saturating_sub(field.len());
        if self.left {
            out.extend_from_slice(field);
            out.resize(out.len() + padding, b' ');
        } else if self.zero {
            out.extend_from_slice(&field[..prefix]);
            out.resize(out.len() + padding, b'0');
            out.extend_from_slice(&field[prefix..]);
        } else {
            out.resize(out.len() + padding, b' ');
            out.extend_from_slice(field);
        }
    }
}

/// Integer conversions used by `str_format` and `addliteral` (`lstrlib.c`),
/// equivalent to printf's signed/unsigned 64-bit conversions.
pub(crate) fn push_printf_integer(out: &mut Vec<u8>, n: i64, conv: u8, mut opt: PrintfOptions) {
    let signed = matches!(conv, b'd' | b'i');
    let radix = match conv {
        b'o' => 8,
        b'x' | b'X' => 16,
        _ => 10,
    };
    let mut magnitude = if signed { n.unsigned_abs() } else { n as u64 };
    let alphabet = if conv == b'X' {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut digits = [0; 64];
    let mut start = digits.len();
    if magnitude != 0 || opt.precision != Some(0) {
        loop {
            start -= 1;
            digits[start] = alphabet[(magnitude % radix) as usize];
            magnitude /= radix;
            if magnitude == 0 {
                break;
            }
        }
    }
    let mut field = Vec::new();
    if signed {
        if n < 0 {
            field.push(b'-');
        } else if opt.plus {
            field.push(b'+');
        } else if opt.space {
            field.push(b' ');
        }
    }
    if opt.alternate && radix == 16 && n != 0 {
        field.extend_from_slice(if conv == b'X' { b"0X" } else { b"0x" });
    }
    let prefix = field.len();
    let mut count = opt.precision.unwrap_or(1).max(digits.len() - start);
    if opt.alternate && radix == 8 && (start == digits.len() || digits[start] != b'0') {
        count = count.max(digits.len() - start + 1);
    }
    field.resize(field.len() + count - (digits.len() - start), b'0');
    field.extend_from_slice(&digits[start..]);
    if opt.precision.is_some() {
        opt.zero = false;
    }
    opt.push_field(out, &field, prefix);
}

/// Float conversions of `str_format` / `lua_number2strx` (`lstrlib.c`).
/// Decimal rounding comes from core's exact formatter; hexadecimal rounding
/// operates directly on the IEEE significand (nearest, ties to even).
pub(crate) fn push_printf_float(out: &mut Vec<u8>, f: f64, conv: u8, mut opt: PrintfOptions) {
    let mut field = Vec::new();
    if f.is_sign_negative() {
        field.push(b'-');
    } else if opt.plus {
        field.push(b'+');
    } else if opt.space {
        field.push(b' ');
    }
    let mut prefix = field.len();
    let abs = f64::from_bits(f.to_bits() & !(1 << 63));
    if !f.is_finite() {
        field.extend_from_slice(if f.is_nan() { b"nan" } else { b"inf" });
        opt.zero = false;
    } else {
        let precision = opt.precision.unwrap_or(6);
        match conv.to_ascii_lowercase() {
            b'a' => {
                push_hex_float(&mut field, abs, opt.precision, opt.alternate);
                prefix += 2;
            }
            b'f' => {
                field.extend_from_slice(format!("{abs:.precision$}").as_bytes());
                if precision == 0 && opt.alternate {
                    field.push(b'.');
                }
            }
            b'e' => {
                let (digits, exp) = decimal_digits(abs, precision + 1);
                field.push(digits[0]);
                if precision > 0 || opt.alternate {
                    field.push(b'.');
                }
                field.extend_from_slice(&digits[1..]);
                push_exponent(&mut field, b'e', exp, true);
            }
            b'g' if !opt.alternate => push_g(&mut field, abs, precision),
            b'g' => {
                let precision = precision.max(1);
                let (digits, exp) = decimal_digits(abs, precision);
                if exp < -4 || exp >= precision as i64 {
                    field.push(digits[0]);
                    field.push(b'.');
                    field.extend_from_slice(&digits[1..]);
                    push_exponent(&mut field, b'e', exp, true);
                } else if exp >= 0 {
                    let len = exp as usize + 1;
                    field.extend_from_slice(&digits[..len]);
                    field.push(b'.');
                    field.extend_from_slice(&digits[len..]);
                } else {
                    field.extend_from_slice(b"0.");
                    field.resize(field.len() + exp.unsigned_abs() as usize - 1, b'0');
                    field.extend_from_slice(&digits);
                }
            }
            _ => unreachable!("validated float conversion"),
        }
    }
    if conv.is_ascii_uppercase() {
        field.make_ascii_uppercase();
    }
    opt.push_field(out, &field, prefix);
}

fn push_exponent(out: &mut Vec<u8>, marker: u8, exp: i64, two_digits: bool) {
    out.push(marker);
    out.push(if exp < 0 { b'-' } else { b'+' });
    if two_digits && exp.unsigned_abs() < 10 {
        out.push(b'0');
    }
    push_integer(out, exp.unsigned_abs() as i64);
}

/// glibc `%a`: subnormals retain exponent -1022 and a leading zero;
/// rounding may produce a leading 2 without changing the exponent.
fn push_hex_float(out: &mut Vec<u8>, f: f64, precision: Option<usize>, alternate: bool) {
    let bits = f.to_bits();
    let biased = (bits >> 52) as i64;
    let mut significand = bits & ((1 << 52) - 1);
    let exp = if biased != 0 {
        significand |= 1 << 52;
        biased - 1023
    } else if significand == 0 {
        0
    } else {
        -1022
    };
    let count = precision.unwrap_or(13);
    if count < 13 {
        let shift = 52 - count * 4;
        let discarded = significand & ((1 << shift) - 1);
        let half = 1 << (shift - 1);
        significand >>= shift;
        if discarded > half || (discarded == half && significand & 1 != 0) {
            significand += 1;
        }
        significand <<= shift;
    }
    out.extend_from_slice(b"0x");
    out.push(b'0' + (significand >> 52) as u8);
    let mut fraction = Vec::new();
    for i in 0..count {
        let nibble = if i < 13 {
            (significand >> (48 - 4 * i)) & 15
        } else {
            0
        };
        fraction.push(b"0123456789abcdef"[nibble as usize]);
    }
    if precision.is_none() {
        while fraction.last() == Some(&b'0') {
            fraction.pop();
        }
    }
    if !fraction.is_empty() || alternate {
        out.push(b'.');
    }
    out.extend_from_slice(&fraction);
    push_exponent(out, b'p', exp, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    fn int(i: i64) -> String {
        let mut buf = Vec::new();
        push_integer(&mut buf, i);
        String::from_utf8(buf).unwrap()
    }

    fn float(f: f64) -> String {
        let mut buf = Vec::new();
        push_float(&mut buf, f);
        String::from_utf8(buf).unwrap()
    }

    fn g(f: f64, precision: usize) -> String {
        let mut buf = Vec::new();
        push_g(&mut buf, f, precision);
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn integers() {
        assert_eq!(int(0), "0");
        assert_eq!(int(7), "7");
        assert_eq!(int(-42), "-42");
        assert_eq!(int(1_000_000), "1000000");
        assert_eq!(int(i64::MAX), "9223372036854775807");
        assert_eq!(int(i64::MIN), "-9223372036854775808");
    }

    #[test]
    fn floats_like_tostring() {
        // Expected strings are the output of the reference `lua5.5`.
        let cases: &[(f64, &str)] = &[
            (1.0, "1.0"),
            (-1.0, "-1.0"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (-2.25, "-2.25"),
            (100.0, "100.0"),
            (1.23456789012345, "1.23456789012345"),
            (core::f64::consts::PI, "3.1415926535897931"),
            (1e14, "100000000000000.0"),
            (1e15, "1e+15"),
            (1e16, "1e+16"),
            (123456789012.0, "123456789012.0"),
            (12345678901234.0, "12345678901234.0"),
            (123456789012345.6, "123456789012345.59"),
            (1e100, "1e+100"),
            (-1e100, "-1e+100"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1.5e-7, "1.5e-07"),
            (1e308, "1e+308"),
            (5e-324, "4.94065645841247e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (9_223_372_036_854_775_808.0, "9.2233720368547758e+18"),
            (-9_223_372_036_854_775_808.0, "-9.2233720368547758e+18"),
            (9_007_199_254_740_992.0, "9007199254740992.0"),
            (9_007_199_254_740_992.0 / 1e3, "9007199254740.9922"),
            (1.0 / 3.0, "0.33333333333333331"),
            (2.0 / 3.0, "0.66666666666666663"),
            (0.1 + 0.2, "0.30000000000000004"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
        ];
        for &(f, expected) in cases {
            assert_eq!(float(f), expected, "{f:e}");
        }
    }

    #[test]
    fn nan_sign_comes_from_the_sign_bit() {
        let nan = f64::NAN;
        let pos = f64::from_bits(nan.to_bits() & !(1 << 63));
        let neg = f64::from_bits(nan.to_bits() | (1 << 63));
        assert_eq!(float(pos), "nan");
        assert_eq!(float(neg), "-nan");
        // 0/0 has the sign bit set on x86, where the reference prints "-nan".
        // `-f64::NAN` is the same bit pattern.
        assert_eq!(float(-pos), "-nan");
    }

    #[test]
    fn floats_read_back_exactly() {
        // `tostring(x)` reads back as `x` for every finite float.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..10_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let f = f64::from_bits(state);
            if !f.is_finite() {
                continue;
            }
            let s = float(f);
            assert_eq!(s.parse::<f64>().unwrap(), f, "{s}");
        }
    }

    #[test]
    fn short_numerals_print_like_themselves() {
        // Like math.lua in the 5.5 test suite: 5-digit numerals with a
        // decimal point keep their form.
        for s in ["1.2345", "12.345", "123.45", "1234.5", "0.1234", "9.9999"] {
            assert_eq!(float(s.parse().unwrap()), s);
        }
    }

    #[test]
    fn numbers() {
        let mut buf = Vec::new();
        push_number(&mut buf, Number::Int(3));
        buf.push(b' ');
        push_number(&mut buf, Number::Float(3.0));
        assert_eq!(buf, b"3 3.0");
    }

    #[test]
    fn g_precisions() {
        assert_eq!(g(0.5, 0), "0.5");
        assert_eq!(g(1234567.0, 6), "1.23457e+06");
        assert_eq!(g(100000.0, 6), "100000");
        assert_eq!(g(1e6, 6), "1e+06");
        assert_eq!(g(0.0001, 6), "0.0001");
        assert_eq!(g(0.00001234, 3), "1.23e-05");
        assert_eq!(g(123.456, 1), "1e+02");
        assert_eq!(g(123.456, 2), "1.2e+02");
        assert_eq!(g(123.456, 3), "123");
        assert_eq!(g(123.456, 4), "123.5");
        assert_eq!(g(-0.0, 6), "-0");
        assert_eq!(g(0.0, 3), "0");
        assert_eq!(g(1e-300, 17), "1e-300");
        assert_eq!(g(core::f64::consts::PI, 14), "3.1415926535898");
        assert_eq!(g(0.1, 17), "0.10000000000000001");
        assert_eq!(g(0.1, 20), "0.10000000000000000555");
    }

    #[test]
    fn g_rounding_can_change_the_exponent() {
        // 9.99999 rounds to 10.0 with 3 digits, so the exponent becomes 1.
        assert_eq!(g(9.99999, 3), "10");
        assert_eq!(g(99999.5, 5), "1e+05");
        assert_eq!(g(0.000099999, 2), "0.0001");
    }

    #[test]
    fn g_rounds_ties_to_even() {
        // Exact ties in binary round to even, like glibc.
        assert_eq!(g(2.5, 1), "2");
        assert_eq!(g(3.5, 1), "4");
        assert_eq!(g(0.125, 2), "0.12");
        assert_eq!(g(0.375, 2), "0.38");
        // 123456789012345 is exact; the 15th digit is a tie.
        assert_eq!(g(123456789012345.0, 14), "1.2345678901234e+14");
    }

    #[test]
    fn g_three_digit_exponents() {
        assert_eq!(g(1e-100, 3), "1e-100");
        assert_eq!(g(1.5e200, 14), "1.5e+200");
    }

    fn printf_float(f: f64, conv: u8, precision: Option<usize>, alternate: bool) -> String {
        let mut out = Vec::new();
        push_printf_float(
            &mut out,
            f,
            conv,
            PrintfOptions {
                precision,
                alternate,
                ..PrintfOptions::default()
            },
        );
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn printf_decimal_rounding_and_alternate_form() {
        // Expected strings from `lua5.5`'s string.format (glibc).
        for (f, conv, precision, alternate, expected) in [
            (2.5, b'f', Some(0), false, "2"),
            (3.5, b'f', Some(0), true, "4."),
            (-0.0, b'f', Some(2), false, "-0.00"),
            (0.125, b'e', Some(1), false, "1.2e-01"),
            (9.999, b'E', Some(2), false, "1.00E+01"),
            (1.0, b'e', Some(0), true, "1.e+00"),
            (0.0001, b'g', Some(6), true, "0.000100000"),
            (100.0, b'g', Some(6), true, "100.000"),
            (1e6, b'G', Some(6), true, "1.00000E+06"),
            (1.0, b'g', Some(0), true, "1."),
            (f64::INFINITY, b'E', None, false, "INF"),
            (
                f64::from_bits(0xfff8_0000_0000_0000),
                b'a',
                None,
                false,
                "-nan",
            ),
        ] {
            assert_eq!(printf_float(f, conv, precision, alternate), expected);
        }
        assert_eq!(
            printf_float(0.1, b'f', Some(99), false),
            "0.100000000000000005551115123125782702118158340454101562500000000000000000000000000000000000000000000"
        );
        let max = printf_float(f64::MAX, b'f', Some(99), false);
        assert_eq!(max.len(), 409);
        assert!(max.starts_with(
            "179769313486231570814527423731704356798070567525844996598917476803157260"
        ));
        assert!(max.ends_with(&alloc::format!(".{:0<99}", "")));
    }

    #[test]
    fn printf_hex_ties_subnormals_and_precision() {
        for (f, precision, expected) in [
            (0.0, None, "0x0p+0"),
            (-0.0, None, "-0x0p+0"),
            (f64::from_bits(1), None, "0x0.0000000000001p-1022"),
            (f64::MIN_POSITIVE, None, "0x1p-1022"),
            (f64::from_bits((1 << 52) - 1), Some(0), "0x1p-1022"),
            (1.5, Some(0), "0x2p+0"),
            (1.03125, Some(1), "0x1.0p+0"),
            (1.09375, Some(1), "0x1.2p+0"),
            (1.96875, Some(1), "0x2.0p+0"),
            (0.1, Some(20), "0x1.999999999999a0000000p-4"),
        ] {
            assert_eq!(printf_float(f, b'a', precision, false), expected);
        }
        assert_eq!(printf_float(1.0, b'A', Some(0), true), "0X1.P+0");
    }

    #[test]
    fn printf_numeric_padding() {
        let mut out = Vec::new();
        let opt = PrintfOptions {
            plus: true,
            zero: true,
            width: 12,
            precision: Some(0),
            ..PrintfOptions::default()
        };
        push_printf_float(&mut out, 1.5, b'a', opt);
        assert_eq!(out, b"+0x000002p+0");
        out.clear();
        push_printf_float(&mut out, f64::INFINITY, b'f', opt);
        assert_eq!(out, b"        +inf");
        out.clear();
        push_printf_float(&mut out, 1.5, b'f', PrintfOptions { left: true, ..opt });
        assert_eq!(out, b"+2          ");
    }

    #[test]
    fn printf_integer_precision_and_prefixes() {
        for (n, conv, precision, alternate, expected) in [
            (0, b'd', Some(0), false, ""),
            (0, b'x', Some(0), true, ""),
            (0, b'o', Some(0), true, "0"),
            (42, b'o', Some(5), true, "00052"),
            (-1, b'u', None, false, "18446744073709551615"),
            (-1, b'x', None, true, "0xffffffffffffffff"),
            (i64::MIN, b'd', None, false, "-9223372036854775808"),
        ] {
            let mut out = Vec::new();
            push_printf_integer(
                &mut out,
                n,
                conv,
                PrintfOptions {
                    precision,
                    alternate,
                    ..PrintfOptions::default()
                },
            );
            assert_eq!(out, expected.as_bytes());
        }
        let mut out = Vec::new();
        let opt = PrintfOptions {
            zero: true,
            alternate: true,
            width: 8,
            ..PrintfOptions::default()
        };
        push_printf_integer(&mut out, 42, b'X', opt);
        assert_eq!(out, b"0X00002A");
        out.clear();
        push_printf_integer(
            &mut out,
            -42,
            b'd',
            PrintfOptions {
                precision: Some(4),
                ..opt
            },
        );
        assert_eq!(out, b"   -0042");
    }

    #[test]
    #[should_panic(expected = "validated float conversion")]
    fn an_invalid_float_conversion_panics() {
        let mut out = Vec::new();
        push_printf_float(&mut out, 1.0, b'q', PrintfOptions::default());
    }
}
