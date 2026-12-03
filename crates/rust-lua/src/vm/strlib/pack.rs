//! Binary packing functions of the string library (`lstrlib.c`):
//! `getoption`, `getdetails`, `packint`, `unpackint`, `copywithendian`,
//! `str_pack`, `str_packsize`, and `str_unpack`.

use alloc::format;
use alloc::vec::Vec;

use super::{LuaError, State};
use crate::number::{Number, str_to_num_coerce};
use crate::value::{LuaString, Value};

const MAX_INT_SIZE: usize = 16;
const MAX_SIZE: usize = i64::MAX as usize;
const LUA_INTEGER_SIZE: usize = core::mem::size_of::<i64>();
const LUA_NUMBER_SIZE: usize = core::mem::size_of::<f64>();
const INT_SIZE: usize = core::mem::size_of::<i32>();
const LONG_SIZE: usize = if cfg!(target_pointer_width = "64") {
    8
} else {
    4
};
const SIZE_T_SIZE: usize = core::mem::size_of::<usize>();
// Lua's `offsetof(struct cD, u)` default for `!` on the reference 64-bit
// target. The `Xop` option retains `op`'s full alignment up to this limit.
const MAX_ALIGN: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OptionKind {
    Signed,
    Unsigned,
    Float,
    LuaNumber,
    Double,
    FixedString,
    LengthString,
    ZeroString,
    Padding,
    AlignPadding,
    Noop,
}

#[derive(Clone, Copy)]
struct Header {
    little_endian: bool,
    max_align: usize,
}

impl Header {
    fn new() -> Self {
        Self {
            little_endian: cfg!(target_endian = "little"),
            max_align: 1,
        }
    }
}

/// `string.pack(fmt, v1, ...)` (`str_pack`).
pub(super) fn pack(state: &mut State) -> Result<usize, LuaError> {
    let format = checked_format(state, 1)?;
    let mut header = Header::new();
    let mut cursor = 0;
    let mut argument = 1;
    let mut total_size = 0usize;
    let mut output = Vec::new();

    while cursor < format.len() {
        let (kind, size, padding) =
            get_details(state, &mut header, total_size, &format, &mut cursor)?;
        let Some(step_size) = size.checked_add(padding) else {
            return Err(state.arg_error(argument, b"result too long"));
        };
        if step_size > MAX_SIZE.saturating_sub(total_size) {
            return Err(state.arg_error(argument, b"result too long"));
        }
        total_size += step_size;
        reserve(state, &mut output, padding)?;
        output.resize(output.len() + padding, 0);

        argument += 1;
        match kind {
            OptionKind::Signed | OptionKind::Unsigned => {
                let value = state.check_integer(argument)?;
                check_integer_fit(state, argument, value, size, kind == OptionKind::Signed)?;
                pack_integer(
                    state,
                    &mut output,
                    value as u64,
                    size,
                    header.little_endian,
                    value < 0 && kind == OptionKind::Signed,
                )?;
            }
            OptionKind::Float | OptionKind::LuaNumber | OptionKind::Double => {
                let value = check_number(state, argument)?.as_float();
                match kind {
                    OptionKind::Float => {
                        let bytes =
                            copy_with_endian((value as f32).to_ne_bytes(), header.little_endian);
                        append(state, &mut output, &bytes)?;
                    }
                    OptionKind::LuaNumber | OptionKind::Double => {
                        let bytes = copy_with_endian(value.to_ne_bytes(), header.little_endian);
                        append(state, &mut output, &bytes)?;
                    }
                    _ => unreachable!(),
                }
            }
            OptionKind::FixedString => {
                let value = state.check_string(argument)?;
                if value.len() > size {
                    return Err(state.arg_error(argument, b"string longer than given size"));
                }
                append(state, &mut output, &value)?;
                append_zeros(state, &mut output, size - value.len())?;
            }
            OptionKind::LengthString => {
                let value = state.check_string(argument)?;
                if size < LUA_INTEGER_SIZE && (value.len() as u64) >= (1u64 << (size * 8)) {
                    return Err(
                        state.arg_error(argument, b"string length does not fit in given size")
                    );
                }
                pack_integer(
                    state,
                    &mut output,
                    value.len() as u64,
                    size,
                    header.little_endian,
                    false,
                )?;
                if value.len() > MAX_SIZE.saturating_sub(total_size) {
                    return Err(state.arg_error(argument, b"result too long"));
                }
                total_size += value.len();
                append(state, &mut output, &value)?;
            }
            OptionKind::ZeroString => {
                let value = state.check_string(argument)?;
                if value.contains(&0) {
                    return Err(state.arg_error(argument, b"string contains zeros"));
                }
                let extra = value.len().saturating_add(1);
                if extra > MAX_SIZE.saturating_sub(total_size) {
                    return Err(state.arg_error(argument, b"result too long"));
                }
                total_size += extra;
                append(state, &mut output, &value)?;
                append(state, &mut output, &[0])?;
            }
            OptionKind::Padding => append(state, &mut output, &[0])?,
            OptionKind::AlignPadding | OptionKind::Noop => argument -= 1,
        }
    }

    let result = state.string_value(&output);
    state.push(result)?;
    Ok(1)
}

/// `string.packsize(fmt)` (`str_packsize`).
pub(super) fn packsize(state: &mut State) -> Result<usize, LuaError> {
    let format = checked_format(state, 1)?;
    let mut header = Header::new();
    let mut cursor = 0;
    let mut total_size = 0usize;

    while cursor < format.len() {
        let (kind, size, padding) =
            get_details(state, &mut header, total_size, &format, &mut cursor)?;
        if matches!(kind, OptionKind::LengthString | OptionKind::ZeroString) {
            return Err(state.arg_error(1, b"variable-length format"));
        }
        let Some(step_size) = size.checked_add(padding) else {
            return Err(state.arg_error(1, b"format result too large"));
        };
        if step_size > MAX_SIZE.saturating_sub(total_size) {
            return Err(state.arg_error(1, b"format result too large"));
        }
        total_size += step_size;
    }

    state.push(Value::Integer(total_size as i64))?;
    Ok(1)
}

/// `string.unpack(fmt, s [, init])` (`str_unpack`).
pub(super) fn unpack(state: &mut State) -> Result<usize, LuaError> {
    let format = checked_format(state, 1)?;
    let data = state.check_string(2)?;
    let init = state.opt_integer(3, 1)?;
    let mut position = relative_position(init, data.len());
    if position > data.len() {
        return Err(state.arg_error(3, b"initial position out of string"));
    }

    let mut header = Header::new();
    let mut cursor = 0;
    let mut results = 0usize;
    while cursor < format.len() {
        let (kind, size, padding) =
            get_details(state, &mut header, position, &format, &mut cursor)?;
        let Some(required) = size.checked_add(padding) else {
            return Err(state.arg_error(2, b"data string too short"));
        };
        if required > data.len() - position {
            return Err(state.arg_error(2, b"data string too short"));
        }
        position += padding;
        state.check_stack(2)?;

        match kind {
            OptionKind::Signed | OptionKind::Unsigned => {
                let value = unpack_integer(
                    state,
                    &data[position..position + size],
                    size,
                    header.little_endian,
                    kind == OptionKind::Signed,
                )?;
                state.push(Value::Integer(value))?;
                results += 1;
            }
            OptionKind::Float => {
                let bytes: [u8; 4] = data[position..position + size]
                    .try_into()
                    .expect("float option has the native float size");
                let bytes = copy_with_endian(bytes, header.little_endian);
                state.push(Value::Float(f32::from_ne_bytes(bytes) as f64))?;
                results += 1;
            }
            OptionKind::LuaNumber | OptionKind::Double => {
                let bytes: [u8; 8] = data[position..position + size]
                    .try_into()
                    .expect("number option has the native double size");
                let bytes = copy_with_endian(bytes, header.little_endian);
                state.push(Value::Float(f64::from_ne_bytes(bytes)))?;
                results += 1;
            }
            OptionKind::FixedString => {
                let value = state.string_value(&data[position..position + size]);
                state.push(value)?;
                results += 1;
            }
            OptionKind::LengthString => {
                let length = unpack_integer(
                    state,
                    &data[position..position + size],
                    size,
                    header.little_endian,
                    false,
                )? as u64;
                let available = data.len() - position - size;
                if length > available as u64 {
                    return Err(state.arg_error(2, b"data string too short"));
                }
                let length = length as usize;
                let value = state.string_value(&data[position + size..position + size + length]);
                state.push(value)?;
                position += length;
                results += 1;
            }
            OptionKind::ZeroString => {
                let Some(length) = data[position..].iter().position(|&byte| byte == 0) else {
                    return Err(state.arg_error(2, b"unfinished string for format 'z'"));
                };
                let value = state.string_value(&data[position..position + length]);
                state.push(value)?;
                position += length + 1;
                results += 1;
            }
            OptionKind::Padding | OptionKind::AlignPadding | OptionKind::Noop => {}
        }
        position += size;
    }

    state.push(Value::Integer((position + 1) as i64))?;
    Ok(results + 1)
}

fn checked_format(state: &mut State, argument: usize) -> Result<Vec<u8>, LuaError> {
    let mut format = state.check_string(argument)?;
    if let Some(end) = format.iter().position(|&byte| byte == 0) {
        format.truncate(end);
    }
    Ok(format)
}

/// `getdetails`: classify an option and compute its required alignment.
fn get_details(
    state: &mut State,
    header: &mut Header,
    total_size: usize,
    format: &[u8],
    cursor: &mut usize,
) -> Result<(OptionKind, usize, usize), LuaError> {
    let (kind, size) = get_option(state, header, format, cursor)?;
    let mut align = size;
    if kind == OptionKind::AlignPadding {
        if *cursor >= format.len() {
            return Err(state.arg_error(1, b"invalid next option for option 'X'"));
        }
        let (next_kind, next_size) = get_option(state, header, format, cursor)?;
        align = next_size;
        if next_kind == OptionKind::FixedString || align == 0 {
            return Err(state.arg_error(1, b"invalid next option for option 'X'"));
        }
    }

    if align <= 1 || kind == OptionKind::FixedString {
        return Ok((kind, size, 0));
    }
    align = align.min(header.max_align);
    if !align.is_power_of_two() {
        return Err(state.arg_error(1, b"format asks for alignment not power of 2"));
    }
    let padding = (align - (total_size & (align - 1))) & (align - 1);
    Ok((kind, size, padding))
}

/// `getoption`: consume and classify one format directive, updating the
/// format's endianness or maximum alignment when needed.
fn get_option(
    state: &mut State,
    header: &mut Header,
    format: &[u8],
    cursor: &mut usize,
) -> Result<(OptionKind, usize), LuaError> {
    let option = format[*cursor];
    *cursor += 1;
    let (kind, size) = match option {
        b'b' => (OptionKind::Signed, 1),
        b'B' => (OptionKind::Unsigned, 1),
        b'h' => (OptionKind::Signed, 2),
        b'H' => (OptionKind::Unsigned, 2),
        b'l' => (OptionKind::Signed, LONG_SIZE),
        b'L' => (OptionKind::Unsigned, LONG_SIZE),
        b'j' => (OptionKind::Signed, LUA_INTEGER_SIZE),
        b'J' => (OptionKind::Unsigned, LUA_INTEGER_SIZE),
        b'T' => (OptionKind::Unsigned, SIZE_T_SIZE),
        b'f' => (OptionKind::Float, core::mem::size_of::<f32>()),
        b'n' => (OptionKind::LuaNumber, LUA_NUMBER_SIZE),
        b'd' => (OptionKind::Double, core::mem::size_of::<f64>()),
        b'i' => (
            OptionKind::Signed,
            get_limited_size(state, format, cursor, INT_SIZE)?,
        ),
        b'I' => (
            OptionKind::Unsigned,
            get_limited_size(state, format, cursor, INT_SIZE)?,
        ),
        b's' => (
            OptionKind::LengthString,
            get_limited_size(state, format, cursor, SIZE_T_SIZE)?,
        ),
        b'c' => {
            let size = get_number(format, cursor, usize::MAX);
            if size == usize::MAX {
                return Err(state.l_error(b"missing size for format option 'c'"));
            }
            (OptionKind::FixedString, size)
        }
        b'z' => (OptionKind::ZeroString, 0),
        b'x' => (OptionKind::Padding, 1),
        b'X' => (OptionKind::AlignPadding, 0),
        b' ' => (OptionKind::Noop, 0),
        b'<' => {
            header.little_endian = true;
            (OptionKind::Noop, 0)
        }
        b'>' => {
            header.little_endian = false;
            (OptionKind::Noop, 0)
        }
        b'=' => {
            header.little_endian = cfg!(target_endian = "little");
            (OptionKind::Noop, 0)
        }
        b'!' => {
            header.max_align = get_limited_size(state, format, cursor, MAX_ALIGN)?;
            (OptionKind::Noop, 0)
        }
        other => {
            let mut message = b"invalid format option '".to_vec();
            message.push(other);
            message.push(b'\'');
            return Err(state.l_error(&message));
        }
    };
    Ok((kind, size))
}

fn get_limited_size(
    state: &mut State,
    format: &[u8],
    cursor: &mut usize,
    default: usize,
) -> Result<usize, LuaError> {
    let size = get_number(format, cursor, default);
    if size == 0 || size > MAX_INT_SIZE {
        return Err(state.l_error(
            format!("integral size ({size}) out of limits [1,{MAX_INT_SIZE}]").as_bytes(),
        ));
    }
    Ok(size)
}

fn get_number(format: &[u8], cursor: &mut usize, default: usize) -> usize {
    if !format.get(*cursor).is_some_and(u8::is_ascii_digit) {
        return default;
    }
    let mut number = 0usize;
    loop {
        let digit = (format[*cursor] - b'0') as usize;
        number = number * 10 + digit;
        *cursor += 1;
        if !format.get(*cursor).is_some_and(u8::is_ascii_digit) || number > (MAX_SIZE - 9) / 10 {
            return number;
        }
    }
}

fn check_integer_fit(
    state: &mut State,
    argument: usize,
    value: i64,
    size: usize,
    signed: bool,
) -> Result<(), LuaError> {
    let bits = size * 8;
    if size < LUA_INTEGER_SIZE {
        if signed {
            let limit = 1i128 << (bits - 1);
            if (value as i128) < -limit || (value as i128) >= limit {
                return Err(state.arg_error(argument, b"integer overflow"));
            }
        } else if (value as u64) >= (1u64 << bits) {
            return Err(state.arg_error(argument, b"unsigned overflow"));
        }
    }
    Ok(())
}

/// `packint`: write a Lua integer in the selected byte order, extending its
/// sign when the requested representation is wider than the integer type.
fn pack_integer(
    state: &mut State,
    output: &mut Vec<u8>,
    value: u64,
    size: usize,
    little_endian: bool,
    sign_extend: bool,
) -> Result<(), LuaError> {
    reserve(state, output, size)?;
    let start = output.len();
    output.resize(start + size, 0);
    for byte_index in 0..size {
        let byte = if byte_index < LUA_INTEGER_SIZE {
            (value >> (byte_index * 8)) as u8
        } else if sign_extend {
            0xff
        } else {
            0
        };
        let destination = if little_endian {
            start + byte_index
        } else {
            start + size - byte_index - 1
        };
        output[destination] = byte;
    }
    Ok(())
}

/// `unpackint`: decode an integer, sign-extending short values and checking
/// that extra bytes of wide values are a valid extension.
fn unpack_integer(
    state: &mut State,
    bytes: &[u8],
    size: usize,
    little_endian: bool,
    signed: bool,
) -> Result<i64, LuaError> {
    let limit = size.min(LUA_INTEGER_SIZE);
    let mut value = 0u64;
    for index in (0..limit).rev() {
        let source = if little_endian {
            index
        } else {
            size - index - 1
        };
        value = (value << 8) | bytes[source] as u64;
    }

    if size < LUA_INTEGER_SIZE {
        if signed {
            let sign_bit = 1u64 << (size * 8 - 1);
            value = (value ^ sign_bit).wrapping_sub(sign_bit);
        }
    } else if size > LUA_INTEGER_SIZE {
        let extension = if signed && (value as i64) < 0 {
            0xff
        } else {
            0
        };
        for index in limit..size {
            let source = if little_endian {
                index
            } else {
                size - index - 1
            };
            if bytes[source] != extension {
                return Err(state.l_error(
                    format!("{size}-byte integer does not fit into Lua Integer").as_bytes(),
                ));
            }
        }
    }
    Ok(value as i64)
}

fn check_number(state: &mut State, argument: usize) -> Result<Number, LuaError> {
    match state.arg(argument) {
        Value::Integer(value) => Ok(Number::Int(value)),
        Value::Float(value) => Ok(Number::Float(value)),
        Value::String(value) => {
            let bytes = state.heap.get(value)?.as_bytes();
            str_to_num_coerce(bytes).ok_or_else(|| state.type_error(argument, "number"))
        }
        _ => Err(state.type_error(argument, "number")),
    }
}

/// `copywithendian`: copy a native float representation in the requested
/// byte order (or restore it from that order into native representation).
fn copy_with_endian<const N: usize>(mut bytes: [u8; N], little_endian: bool) -> [u8; N] {
    if little_endian != cfg!(target_endian = "little") {
        bytes.reverse();
    }
    bytes
}

impl Number {
    fn as_float(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
        }
    }
}

fn relative_position(position: i64, length: usize) -> usize {
    if position > 0 {
        position as usize - 1
    } else if position == 0 {
        0
    } else {
        let relative = length as i128 + position as i128;
        if relative < 0 { 0 } else { relative as usize }
    }
}

fn reserve(state: &mut State, output: &mut Vec<u8>, extra: usize) -> Result<(), LuaError> {
    let needed = core::mem::size_of::<LuaString>()
        .saturating_add(output.len())
        .saturating_add(extra);
    state.check_memory(needed)?;
    output.try_reserve(extra).map_err(|_| state.memory_error())
}

fn append(state: &mut State, output: &mut Vec<u8>, bytes: &[u8]) -> Result<(), LuaError> {
    reserve(state, output, bytes.len())?;
    output.extend_from_slice(bytes);
    Ok(())
}

fn append_zeros(state: &mut State, output: &mut Vec<u8>, count: usize) -> Result<(), LuaError> {
    reserve(state, output, count)?;
    output.resize(output.len() + count, 0);
    Ok(())
}
