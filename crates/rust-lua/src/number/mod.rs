// Conversions and formatting (#5) are not used outside their tests until the
// table (#23) and VM (#7) work, hence the `allow`s on those lines.
#[allow(dead_code)]
mod convert;
// Shared by the compiler's constant folding and the VM (#7), which also needs
// the parts the compiler does not use.
#[allow(dead_code)]
mod arith;
#[allow(dead_code)]
mod format;
mod parse;

#[allow(unused_imports)]
pub(crate) use arith::{
    ArithError, ArithOp, float_arith, fmod, idiv, imod, int_arith, pow, raw_arith, shiftl, shiftr,
    to_integer,
};
#[allow(unused_imports)]
pub(crate) use convert::{
    F2I, float_to_int, floor, int_fits_float, num_eq, num_le, num_lt, str_to_num_coerce,
};
#[allow(unused_imports)]
pub(crate) use format::{
    PrintfOptions, push_float, push_g, push_integer, push_number, push_printf_float,
    push_printf_integer,
};
pub(crate) use parse::{Number, is_space, str_to_number};
