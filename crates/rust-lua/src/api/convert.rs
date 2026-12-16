//! Conversions between Rust types and Lua values (`IntoLua`/`FromLua`), and
//! between Rust tuples and multiple Lua values
//! (`IntoLuaMulti`/`FromLuaMulti`).

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::number::{F2I, Number, float_to_int, push_number};

use super::error::Error;
use super::{AnyUserData, Function, Table, Thread, Value};

/// A Rust type that converts into a Lua value.
///
/// It is implemented for the primitives (including every integer width),
/// `String`, `&str`, `Vec<u8>`, `&[u8]`, `Option`, [`Table`], [`Function`],
/// [`AnyUserData`] and [`Value`].
///
/// ```
/// use rust_lua::{IntoLua, Value};
///
/// assert_eq!(42i32.into_lua().unwrap(), Value::Integer(42));
/// assert_eq!("hi".into_lua().unwrap().as_str(), Some("hi"));
/// assert_eq!(None::<i64>.into_lua().unwrap(), Value::Nil);
/// ```
pub trait IntoLua {
    /// Converts `self` into a Lua value.
    fn into_lua(self) -> Result<Value, Error>;
}

/// A Rust type that converts from a Lua value.
///
/// It is implemented for the primitives (including every integer width),
/// `String`, `Vec<u8>`, `Option`, [`Table`], [`Function`], [`AnyUserData`]
/// and [`Value`].
/// A value of the wrong type, an integer out of range, or a string that is
/// not UTF-8 when converting to `String` is an
/// [`ErrorKind::Conversion`](crate::ErrorKind::Conversion) error.
///
/// ```
/// use rust_lua::{FromLua, Value};
///
/// assert_eq!(i64::from_lua(Value::Integer(7)).unwrap(), 7);
/// assert!(f64::from_lua(Value::Integer(7)).is_ok());
/// assert!(bool::from_lua(Value::Integer(7)).is_err());
/// ```
pub trait FromLua: Sized {
    /// Converts `value` into `Self`.
    fn from_lua(value: Value) -> Result<Self, Error>;
}

/// A Rust type that converts into several Lua values (the arguments of a
/// call or the results of a Rust function).
///
/// It is implemented for `()`, every [`IntoLua`] type (as one value), and
/// tuples of up to eight [`IntoLua`] types.
///
/// ```
/// use rust_lua::IntoLuaMulti;
///
/// let values = (1, "two").into_lua_multi().unwrap();
/// assert_eq!(values.len(), 2);
/// ```
pub trait IntoLuaMulti {
    /// Converts `self` into Lua values.
    fn into_lua_multi(self) -> Result<Vec<Value>, Error>;
}

/// A Rust type that converts from several Lua values (the results of a
/// call).
///
/// It is implemented for `()`, every [`FromLua`] type (the first value),
/// and tuples of up to eight [`FromLua`] types.
///
/// ```
/// use rust_lua::{FromLuaMulti, Value};
///
/// let values = vec![Value::Integer(1), Value::String(vec![b'x'].into())];
/// let (n, s) = <(i64, String)>::from_lua_multi(values).unwrap();
/// assert_eq!((n, s.as_str()), (1, "x"));
/// ```
pub trait FromLuaMulti: Sized {
    /// Converts `values` into `Self`.
    fn from_lua_multi(values: Vec<Value>) -> Result<Self, Error>;
}

// ----------------------------------------------------------------------
// IntoLua/FromLua for primitives and containers
// ----------------------------------------------------------------------

macro_rules! impl_signed {
    ($($ty:ty),* $(,)?) => {$(
        impl IntoLua for $ty {
            fn into_lua(self) -> Result<Value, Error> {
                Ok(Value::Integer(self as i64))
            }
        }

        impl FromLua for $ty {
            fn from_lua(value: Value) -> Result<Self, Error> {
                let number = as_i64(&value).ok_or_else(|| {
                    Error::conversion(alloc::format!(
                        "expected an integer, got {}",
                        value.type_name()
                    ))
                })?;
                <$ty>::try_from(number).map_err(|_| {
                    Error::conversion(alloc::format!("integer {number} is out of range"))
                })
            }
        }
    )*};
}

macro_rules! impl_unsigned {
    ($($ty:ty),* $(,)?) => {$(
        impl IntoLua for $ty {
            fn into_lua(self) -> Result<Value, Error> {
                let number = i64::try_from(self).map_err(|_| {
                    Error::conversion(alloc::format!("integer {self} is out of range"))
                })?;
                Ok(Value::Integer(number))
            }
        }

        impl FromLua for $ty {
            fn from_lua(value: Value) -> Result<Self, Error> {
                let number = as_i64(&value).ok_or_else(|| {
                    Error::conversion(alloc::format!(
                        "expected an integer, got {}",
                        value.type_name()
                    ))
                })?;
                <$ty>::try_from(number).map_err(|_| {
                    Error::conversion(alloc::format!("integer {number} is out of range"))
                })
            }
        }
    )*};
}

impl_signed!(i8, i16, i32, i64, isize);
impl_unsigned!(u8, u16, u32, u64, usize);

/// `value` as an integer, accepting floats with an exact integer value.
fn as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(number) => Some(*number),
        Value::Float(number) => float_to_int(*number, F2I::Exact),
        _ => None,
    }
}

impl IntoLua for bool {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Boolean(self))
    }
}

impl FromLua for bool {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Boolean(value) => Ok(value),
            value => Err(Error::conversion(alloc::format!(
                "expected a boolean, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for f64 {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Float(self))
    }
}

impl FromLua for f64 {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Integer(number) => Ok(number as f64),
            Value::Float(number) => Ok(number),
            value => Err(Error::conversion(alloc::format!(
                "expected a number, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for f32 {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Float(f64::from(self)))
    }
}

impl FromLua for f32 {
    fn from_lua(value: Value) -> Result<Self, Error> {
        f64::from_lua(value).map(|number| number as f32)
    }
}

impl IntoLua for &str {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::String(Rc::from(self.as_bytes())))
    }
}

impl IntoLua for String {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::String(Rc::from(self.into_bytes())))
    }
}

impl IntoLua for &String {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::String(Rc::from(self.as_bytes())))
    }
}

impl IntoLua for &[u8] {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::String(Rc::from(self)))
    }
}

impl IntoLua for Vec<u8> {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::String(Rc::from(self)))
    }
}

impl FromLua for String {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => String::from_utf8(bytes.to_vec())
                .map_err(|_| Error::conversion("the string is not valid UTF-8")),
            Value::Integer(number) => Ok(alloc::format!("{number}")),
            Value::Float(number) => {
                let mut buf = Vec::new();
                push_number(&mut buf, Number::Float(number));
                Ok(String::from_utf8_lossy(&buf).into_owned())
            }
            value => Err(Error::conversion(alloc::format!(
                "expected a string, got {}",
                value.type_name()
            ))),
        }
    }
}

impl FromLua for Vec<u8> {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => Ok(bytes.to_vec()),
            value => Err(Error::conversion(alloc::format!(
                "expected a string, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for () {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Nil)
    }
}

impl FromLua for () {
    fn from_lua(_value: Value) -> Result<Self, Error> {
        Ok(())
    }
}

impl<T: IntoLua> IntoLua for Option<T> {
    fn into_lua(self) -> Result<Value, Error> {
        match self {
            Some(value) => value.into_lua(),
            None => Ok(Value::Nil),
        }
    }
}

impl<T: FromLua> FromLua for Option<T> {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Nil => Ok(None),
            value => T::from_lua(value).map(Some),
        }
    }
}

impl IntoLua for Value {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(self)
    }
}

impl FromLua for Value {
    fn from_lua(value: Value) -> Result<Self, Error> {
        Ok(value)
    }
}

impl IntoLua for &Value {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(self.clone())
    }
}

impl IntoLua for Table {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Table(self))
    }
}

impl IntoLua for &Table {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Table(self.clone()))
    }
}

impl FromLua for Table {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Table(table) => Ok(table),
            value => Err(Error::conversion(alloc::format!(
                "expected a table, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for Function {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Function(self))
    }
}

impl IntoLua for &Function {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Function(self.clone()))
    }
}

impl FromLua for Function {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Function(function) => Ok(function),
            value => Err(Error::conversion(alloc::format!(
                "expected a function, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for AnyUserData {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Userdata(self))
    }
}

impl IntoLua for &AnyUserData {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Userdata(self.clone()))
    }
}

impl FromLua for AnyUserData {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Userdata(userdata) => Ok(userdata),
            value => Err(Error::conversion(alloc::format!(
                "expected a userdata, got {}",
                value.type_name()
            ))),
        }
    }
}

impl IntoLua for Thread {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Thread(self))
    }
}

impl IntoLua for &Thread {
    fn into_lua(self) -> Result<Value, Error> {
        Ok(Value::Thread(self.clone()))
    }
}

impl FromLua for Thread {
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Thread(thread) => Ok(thread),
            value => Err(Error::conversion(alloc::format!(
                "expected a thread, got {}",
                value.type_name()
            ))),
        }
    }
}

// ----------------------------------------------------------------------
// IntoLuaMulti/FromLuaMulti
// ----------------------------------------------------------------------

impl IntoLuaMulti for () {
    fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
        Ok(Vec::new())
    }
}

impl FromLuaMulti for () {
    fn from_lua_multi(_values: Vec<Value>) -> Result<Self, Error> {
        Ok(())
    }
}

impl IntoLuaMulti for Vec<Value> {
    fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
        Ok(self)
    }
}

impl IntoLuaMulti for &[Value] {
    fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
        Ok(self.to_vec())
    }
}

impl FromLuaMulti for Vec<Value> {
    fn from_lua_multi(values: Vec<Value>) -> Result<Self, Error> {
        Ok(values)
    }
}

macro_rules! impl_single_multi {
    ($($ty:ty),* $(,)?) => {$(
        impl IntoLuaMulti for $ty {
            fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
                Ok(alloc::vec![self.into_lua()?])
            }
        }

        impl FromLuaMulti for $ty {
            fn from_lua_multi(values: Vec<Value>) -> Result<Self, Error> {
                Self::from_lua(values.into_iter().next().unwrap_or(Value::Nil))
            }
        }
    )*};
}

impl_single_multi!(
    bool,
    i8,
    i16,
    i32,
    i64,
    isize,
    u8,
    u16,
    u32,
    u64,
    usize,
    f32,
    f64,
    String,
    Vec<u8>,
    Table,
    Function,
    AnyUserData,
    Value,
);

impl<T: IntoLua> IntoLuaMulti for Option<T> {
    fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
        Ok(alloc::vec![self.into_lua()?])
    }
}

impl<T: FromLua> FromLuaMulti for Option<T> {
    fn from_lua_multi(values: Vec<Value>) -> Result<Self, Error> {
        Self::from_lua(values.into_iter().next().unwrap_or(Value::Nil))
    }
}

macro_rules! impl_tuple {
    ($($index:tt : $ty:ident),+ $(,)?) => {
        impl<$($ty: FromLua),+> FromLuaMulti for ($($ty,)+) {
            fn from_lua_multi(values: Vec<Value>) -> Result<Self, Error> {
                let mut values = values.into_iter();
                Ok(($(
                    $ty::from_lua(values.next().unwrap_or(Value::Nil))?,
                )+))
            }
        }

        impl<$($ty: IntoLua),+> IntoLuaMulti for ($($ty,)+) {
            fn into_lua_multi(self) -> Result<Vec<Value>, Error> {
                Ok(alloc::vec![$(self.$index.into_lua()?),+])
            }
        }
    };
}

impl_tuple!(0: A);
impl_tuple!(0: A, 1: B);
impl_tuple!(0: A, 1: B, 2: C);
impl_tuple!(0: A, 1: B, 2: C, 3: D);
impl_tuple!(0: A, 1: B, 2: C, 3: D, 4: E);
impl_tuple!(0: A, 1: B, 2: C, 3: D, 4: E, 5: F);
impl_tuple!(0: A, 1: B, 2: C, 3: D, 4: E, 5: F, 6: G);
impl_tuple!(0: A, 1: B, 2: C, 3: D, 4: E, 5: F, 6: G, 7: H);

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;
    use crate::{ErrorKind, Lua};

    macro_rules! check_signed {
        ($ty:ty, $value:expr, $out_of_range:expr) => {{
            let value: $ty = $value;
            assert_eq!(value.into_lua().unwrap(), Value::Integer(value as i64));
            assert_eq!(
                <$ty>::from_lua(Value::Integer(value as i64)).unwrap(),
                value
            );
            let error = <$ty>::from_lua(Value::Integer($out_of_range)).unwrap_err();
            assert_eq!(
                error.message(),
                format!("integer {} is out of range", $out_of_range)
            );
        }};
    }

    #[test]
    fn signed_integers_convert_and_reject_out_of_range_values() {
        check_signed!(i8, -7, 128);
        check_signed!(i16, -300, 40_000);
        check_signed!(i32, -70_000, i64::from(i32::MAX) + 1);
        // i64 and isize (on 64-bit) accept every integer value, so only
        // their success path can be exercised.
        assert_eq!(i64::MIN.into_lua().unwrap(), Value::Integer(i64::MIN));
        assert_eq!(i64::from_lua(Value::Integer(i64::MAX)).unwrap(), i64::MAX);
        assert_eq!(
            (-1_000_000isize).into_lua().unwrap(),
            Value::Integer(-1_000_000)
        );
        assert_eq!(
            isize::from_lua(Value::Integer(1_000_000)).unwrap(),
            1_000_000
        );
    }

    macro_rules! check_unsigned {
        ($ty:ty, $value:expr, $out_of_range:expr) => {{
            let value: $ty = $value;
            assert_eq!(value.into_lua().unwrap(), Value::Integer(value as i64));
            assert_eq!(
                <$ty>::from_lua(Value::Integer(value as i64)).unwrap(),
                value
            );
            let error = <$ty>::from_lua(Value::Integer($out_of_range)).unwrap_err();
            assert_eq!(
                error.message(),
                format!("integer {} is out of range", $out_of_range)
            );
        }};
    }

    #[test]
    fn unsigned_integers_convert_and_reject_out_of_range_values() {
        check_unsigned!(u8, 200, 256);
        check_unsigned!(u16, 60_000, 65_536);
        check_unsigned!(u32, 4_000_000_000, i64::from(u32::MAX) + 1);
        check_unsigned!(u64, 42, -1);
        check_unsigned!(usize, 42, -1);
        let error = u64::MAX.into_lua().unwrap_err();
        assert_eq!(
            error.message(),
            "integer 18446744073709551615 is out of range"
        );
        let error = u8::from_lua(Value::Boolean(true)).unwrap_err();
        assert_eq!(error.message(), "expected an integer, got boolean");
    }

    #[test]
    fn integers_and_floats_convert_between_each_other() {
        assert_eq!(3i64.into_lua().unwrap(), Value::Integer(3));
        assert_eq!(i64::from_lua(Value::Float(3.0)).unwrap(), 3);
        assert_eq!(u8::from_lua(Value::Float(255.0)).unwrap(), 255);
        let error = i64::from_lua(Value::Float(3.5)).unwrap_err();
        assert_eq!(error.message(), "expected an integer, got number");
        let error = i64::from_lua(Value::Float(1e20)).unwrap_err();
        assert_eq!(error.message(), "expected an integer, got number");
        let error = i64::from_lua(Value::String(Rc::from(&b"1"[..]))).unwrap_err();
        assert_eq!(error.message(), "expected an integer, got string");

        assert_eq!(1.5f64.into_lua().unwrap(), Value::Float(1.5));
        assert_eq!(f64::from_lua(Value::Integer(2)).unwrap(), 2.0);
        assert_eq!(f64::from_lua(Value::Float(2.5)).unwrap(), 2.5);
        assert_eq!(2.5f32.into_lua().unwrap(), Value::Float(2.5));
        assert_eq!(f32::from_lua(Value::Integer(2)).unwrap(), 2.0);
        assert_eq!(f32::from_lua(Value::Float(2.5)).unwrap(), 2.5);
        let error = f64::from_lua(Value::Boolean(true)).unwrap_err();
        assert_eq!(error.message(), "expected a number, got boolean");
        let error = f32::from_lua(Value::Nil).unwrap_err();
        assert_eq!(error.message(), "expected a number, got nil");
    }

    #[test]
    fn booleans_convert_only_from_booleans() {
        assert_eq!(true.into_lua().unwrap(), Value::Boolean(true));
        assert_eq!(false.into_lua().unwrap(), Value::Boolean(false));
        assert!(!bool::from_lua(Value::Boolean(false)).unwrap());
        assert!(bool::from_lua(Value::Boolean(true)).unwrap());
        let error = bool::from_lua(Value::Integer(1)).unwrap_err();
        assert_eq!(error.message(), "expected a boolean, got number");
    }

    #[test]
    fn strings_and_byte_strings_convert() {
        assert_eq!(
            "hi".into_lua().unwrap(),
            Value::String(Rc::from(&b"hi"[..]))
        );
        let owned = String::from("owned");
        assert_eq!(
            owned.clone().into_lua().unwrap(),
            Value::String(Rc::from(&b"owned"[..]))
        );
        assert_eq!(
            (&owned).into_lua().unwrap(),
            Value::String(Rc::from(&b"owned"[..]))
        );
        assert_eq!(
            (&b"raw"[..]).into_lua().unwrap(),
            Value::String(Rc::from(&b"raw"[..]))
        );
        assert_eq!(
            Vec::from(&b"vec"[..]).into_lua().unwrap(),
            Value::String(Rc::from(&b"vec"[..]))
        );

        assert_eq!(
            String::from_lua(Value::String(Rc::from(&b"text"[..]))).unwrap(),
            "text"
        );
        assert_eq!(String::from_lua(Value::Integer(42)).unwrap(), "42");
        assert_eq!(String::from_lua(Value::Float(2.5)).unwrap(), "2.5");
        let error = String::from_lua(Value::String(Rc::from(&b"\xff"[..]))).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conversion);
        assert_eq!(error.message(), "the string is not valid UTF-8");
        let error = String::from_lua(Value::Nil).unwrap_err();
        assert_eq!(error.message(), "expected a string, got nil");

        assert_eq!(
            Vec::<u8>::from_lua(Value::String(Rc::from(&b"bytes"[..]))).unwrap(),
            b"bytes"
        );
        let error = Vec::<u8>::from_lua(Value::Integer(1)).unwrap_err();
        assert_eq!(error.message(), "expected a string, got number");
    }

    #[test]
    fn unit_options_values_tables_and_functions_convert() {
        assert_eq!(().into_lua().unwrap(), Value::Nil);
        let () = <()>::from_lua(Value::Integer(1)).unwrap();

        assert_eq!(Some(5i64).into_lua().unwrap(), Value::Integer(5));
        assert_eq!(None::<i64>.into_lua().unwrap(), Value::Nil);
        assert_eq!(Option::<i64>::from_lua(Value::Nil).unwrap(), None);
        assert_eq!(Option::<i64>::from_lua(Value::Integer(5)).unwrap(), Some(5));
        let error = Option::<i64>::from_lua(Value::Boolean(true)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conversion);

        let value = Value::Integer(1);
        assert_eq!(value.clone().into_lua().unwrap(), value);
        assert_eq!((&value).into_lua().unwrap(), value);
        assert_eq!(Value::from_lua(value.clone()).unwrap(), value);

        let mut lua = Lua::new();
        let table = lua.create_table();
        assert!(matches!(table.clone().into_lua().unwrap(), Value::Table(_)));
        assert!(matches!((&table).into_lua().unwrap(), Value::Table(_)));
        assert!(
            Table::from_lua(Value::Table(table.clone()))
                .unwrap()
                .equals(&table)
        );
        let error = Table::from_lua(Value::Nil).unwrap_err();
        assert_eq!(error.message(), "expected a table, got nil");

        let function = lua.create_function(|()| Ok(1i64));
        assert!(matches!(
            function.clone().into_lua().unwrap(),
            Value::Function(_)
        ));
        assert!(matches!(
            (&function).into_lua().unwrap(),
            Value::Function(_)
        ));
        let back = Function::from_lua(Value::Function(function.clone())).unwrap();
        assert_eq!(Value::Function(back), Value::Function(function.clone()));
        let error = Function::from_lua(Value::Integer(1)).unwrap_err();
        assert_eq!(error.message(), "expected a function, got number");

        struct Dummy;
        impl crate::UserData for Dummy {}
        let ud = lua.create_userdata(Dummy);
        assert!(matches!(ud.clone().into_lua().unwrap(), Value::Userdata(_)));
        assert!(matches!((&ud).into_lua().unwrap(), Value::Userdata(_)));
        let back = AnyUserData::from_lua(Value::Userdata(ud.clone())).unwrap();
        assert!(back.equals(&ud));
        let error = AnyUserData::from_lua(Value::Integer(1)).unwrap_err();
        assert_eq!(error.message(), "expected a userdata, got number");
    }

    #[test]
    fn multi_value_conversions_cover_every_type() {
        assert!(<()>::into_lua_multi(()).unwrap().is_empty());
        assert!(<()>::from_lua_multi(alloc::vec![Value::Nil]).is_ok());

        let values = alloc::vec![Value::Integer(1), Value::Integer(2)];
        assert_eq!(values.clone().into_lua_multi().unwrap(), values);
        assert_eq!(
            Vec::<Value>::from_lua_multi(values.clone()).unwrap(),
            values
        );
        assert_eq!(
            (&values[..]).into_lua_multi().unwrap(),
            alloc::vec![Value::Integer(1), Value::Integer(2)]
        );

        macro_rules! check_single_multi {
            ($ty:ty, $value:expr) => {{
                let value: $ty = $value;
                let expected = value.clone().into_lua().unwrap();
                let values = value.into_lua_multi().unwrap();
                assert_eq!(values, alloc::vec![expected.clone()]);
                let decoded = <$ty>::from_lua_multi(values).unwrap();
                assert_eq!(decoded.into_lua().unwrap(), expected);
            }};
        }

        check_single_multi!(bool, true);
        check_single_multi!(i8, -1);
        check_single_multi!(i16, -2);
        check_single_multi!(i32, -3);
        check_single_multi!(i64, -4);
        check_single_multi!(isize, -5);
        check_single_multi!(u8, 1);
        check_single_multi!(u16, 2);
        check_single_multi!(u32, 3);
        check_single_multi!(u64, 4);
        check_single_multi!(usize, 5);
        check_single_multi!(f32, 1.5);
        check_single_multi!(f64, 2.5);
        check_single_multi!(String, String::from("text"));
        check_single_multi!(Vec<u8>, Vec::from(&b"bytes"[..]));
        check_single_multi!(Value, Value::Float(3.5));

        let mut lua = Lua::new();
        let table = lua.create_table();
        check_single_multi!(Table, table.clone());
        let function = lua.create_function(|()| Ok(1i64));
        check_single_multi!(Function, function.clone());
        struct MultiDummy;
        impl crate::UserData for MultiDummy {}
        let ud = lua.create_userdata(MultiDummy);
        check_single_multi!(AnyUserData, ud.clone());

        assert_eq!(
            Some(3i64).into_lua_multi().unwrap(),
            alloc::vec![Value::Integer(3)]
        );
        assert_eq!(
            None::<i64>.into_lua_multi().unwrap(),
            alloc::vec![Value::Nil]
        );
        assert_eq!(
            Option::<i64>::from_lua_multi(alloc::vec![Value::Nil]).unwrap(),
            None
        );
        assert_eq!(
            Option::<i64>::from_lua_multi(alloc::vec![Value::Integer(3)]).unwrap(),
            Some(3)
        );
        assert_eq!(Option::<i64>::from_lua_multi(Vec::new()).unwrap(), None);

        let error = u64::MAX.into_lua_multi().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conversion);
        let error = <u64>::from_lua_multi(alloc::vec![Value::Integer(-1)]).unwrap_err();
        assert_eq!(error.message(), "integer -1 is out of range");
        let error = <bool>::from_lua_multi(alloc::vec![Value::Integer(1)]).unwrap_err();
        assert_eq!(error.message(), "expected a boolean, got number");
    }

    macro_rules! check_tuple {
        ($ty:ty, $input:expr, $expected:expr) => {{
            let values = $input.into_lua_multi().unwrap();
            let expected: $ty = $expected;
            let decoded = <$ty>::from_lua_multi(values).unwrap();
            assert_eq!(decoded, expected);
        }};
    }

    #[test]
    fn tuples_convert_up_to_eight_values() {
        check_tuple!((i64,), (1i64,), (1i64,));
        check_tuple!((i64, i64), (1i64, 2i64), (1i64, 2i64));
        check_tuple!((i64, i64, i64), (1i64, 2i64, 3i64), (1i64, 2i64, 3i64));
        check_tuple!(
            (i64, i64, i64, i64),
            (1i64, 2i64, 3i64, 4i64),
            (1i64, 2i64, 3i64, 4i64)
        );
        check_tuple!(
            (i64, i64, i64, i64, i64),
            (1i64, 2i64, 3i64, 4i64, 5i64),
            (1i64, 2i64, 3i64, 4i64, 5i64)
        );
        check_tuple!(
            (i64, i64, i64, i64, i64, i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64)
        );
        check_tuple!(
            (i64, i64, i64, i64, i64, i64, i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64)
        );
        check_tuple!(
            (i64, i64, i64, i64, i64, i64, i64, i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64, 8i64),
            (1i64, 2i64, 3i64, 4i64, 5i64, 6i64, 7i64, 8i64)
        );

        let error = (1i64, u64::MAX).into_lua_multi().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conversion);
        let error =
            <(i64, bool)>::from_lua_multi(alloc::vec![Value::Integer(1), Value::Integer(2)])
                .unwrap_err();
        assert_eq!(error.message(), "expected a boolean, got number");
        let error = <(i64, i64)>::from_lua_multi(alloc::vec![Value::Integer(1)]).unwrap_err();
        assert_eq!(error.message(), "expected an integer, got nil");
    }
}
