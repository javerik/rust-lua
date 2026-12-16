//! The error type of the embedding API.

use alloc::string::{String, ToString};
use core::fmt;

#[cfg(feature = "compiler")]
use crate::lex::SyntaxError;
use crate::vm::{LuaError, State, Status};

/// What kind of error a [`Error`] is.
///
/// ```
/// use rust_lua::{ErrorKind, Lua};
///
/// let mut lua = Lua::new();
/// let error = lua.exec("this is not Lua").unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::Syntax);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The chunk could not be parsed or compiled.
    Syntax,
    /// A Lua runtime error. [`Error::traceback`] has the stack traceback.
    Runtime,
    /// The interpreter could not allocate memory (`LUA_ERRMEM`).
    ///
    /// Produced when a state's configured
    /// [`LuaBuilder::memory_limit`](crate::LuaBuilder::memory_limit) is
    /// exceeded (after an emergency garbage collection without finalizers)
    /// or when a fallible allocation such as `string.rep`, `string.pack`
    /// or `table.create` is refused. Its message is `not enough memory`,
    /// no message handler runs, and [`Error::traceback`] is `None`.
    ///
    /// Because the limit tracks an estimate of Lua heap bytes with bounded
    /// overshoot (measured up to ~2.0x the configured limit during table/string
    /// growth on `riscv32imc-unknown-none-elf`; see `docs/embedded.md`), a
    /// real failure of Rust's global allocator elsewhere still aborts the
    /// process.
    Memory,
    /// A value could not be converted, or a value from another [`Lua`]
    /// state was used.
    ///
    /// [`Lua`]: crate::Lua
    Conversion,
    /// Reading a chunk from a file failed.
    Io,
    /// An internal interpreter invariant failed (a stale handle, which is
    /// an interpreter bug). The state can still be used.
    Internal,
}

/// An error of the embedding API.
///
/// It implements [`core::error::Error`] and [`Display`](fmt::Display). A
/// runtime error carries the message of the error object and a traceback of
/// the Lua stack.
///
/// ```
/// use rust_lua::{ErrorKind, Lua};
///
/// let mut lua = Lua::new();
/// let error = lua.exec("local t; return t.x").unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::Runtime);
/// assert_eq!(error.message(), "string:1: attempt to index a nil value (local 't')");
/// assert!(error.traceback().unwrap().starts_with("stack traceback:"));
/// ```
#[derive(Debug, Clone)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    traceback: Option<String>,
}

impl Error {
    /// A runtime error with `message`, for a Rust function to return to
    /// Lua. Lua adds the position of the caller and the traceback.
    ///
    /// ```
    /// use rust_lua::{Error, ErrorKind, Lua};
    ///
    /// let mut lua = Lua::new();
    /// let fail = lua.create_function(|()| Err::<(), _>(Error::runtime("not today")));
    /// lua.set_global("fail", fail).unwrap();
    /// let error = lua.exec("fail()").unwrap_err();
    /// assert_eq!(error.kind(), ErrorKind::Runtime);
    /// assert!(error.message().ends_with("not today"));
    /// ```
    pub fn runtime(message: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Runtime,
            message: message.into(),
            traceback: None,
        }
    }

    /// What kind of error this is.
    ///
    /// ```
    /// use rust_lua::{ErrorKind, Lua};
    ///
    /// let mut lua = Lua::new();
    /// assert_eq!(lua.exec("local").unwrap_err().kind(), ErrorKind::Syntax);
    /// ```
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The error message, without the traceback.
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let error = lua.exec("local t; return t.x").unwrap_err();
    /// assert_eq!(error.message(), "string:1: attempt to index a nil value (local 't')");
    /// ```
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The traceback of a runtime error, starting with
    /// `stack traceback:`. It is `None` for other kinds of errors, and for
    /// runtime errors raised without a Lua stack (such as a failed table
    /// operation).
    ///
    /// ```
    /// use rust_lua::Lua;
    ///
    /// let mut lua = Lua::new();
    /// let error = lua.exec("local t; return t.x").unwrap_err();
    /// assert!(error.traceback().unwrap().starts_with("stack traceback:"));
    /// ```
    pub fn traceback(&self) -> Option<&str> {
        self.traceback.as_deref()
    }

    /// A conversion error.
    pub(crate) fn conversion(message: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Conversion,
            message: message.into(),
            traceback: None,
        }
    }

    /// A syntax error from the lexer, parser or compiler.
    #[cfg(feature = "compiler")]
    pub(crate) fn from_syntax(error: SyntaxError) -> Error {
        Error {
            kind: ErrorKind::Syntax,
            message: String::from_utf8_lossy(error.message()).into_owned(),
            traceback: None,
        }
    }

    /// A load failure other than a syntax error, such as a malformed
    /// binary chunk; `lua_load` reports both as `LUA_ERRSYNTAX`.
    pub(crate) fn from_load_message(message: &[u8]) -> Error {
        Error {
            kind: ErrorKind::Syntax,
            message: String::from_utf8_lossy(message).into_owned(),
            traceback: None,
        }
    }

    /// An error while reading a file, with the message of the reference's
    /// `errfile` (`cannot <what> <name>: <reason>`). Rust appends
    /// ` (os error N)` to its messages, which the reference does not print.
    #[cfg(feature = "std")]
    pub(crate) fn from_file(what: &str, name: &str, error: &std::io::Error) -> Error {
        let text = error.to_string();
        let reason = text.split(" (os error").next().unwrap_or(&text);
        Error {
            kind: ErrorKind::Io,
            message: alloc::format!("cannot {what} {name}: {reason}"),
            traceback: None,
        }
    }

    /// A runtime error from the VM, with the message and the traceback that
    /// the message handler of [`State::call_function_traced`] captured.
    pub(crate) fn from_lua(state: &mut State, error: LuaError) -> Error {
        let kind = match error.status {
            Status::Internal => ErrorKind::Internal,
            Status::Memory => ErrorKind::Memory,
            Status::Runtime | Status::ErrorHandling | Status::Yield | Status::CloseSelf => {
                ErrorKind::Runtime
            }
        };
        let full = String::from_utf8_lossy(&state.error_message(&error)).into_owned();
        match full.find("\nstack traceback:") {
            Some(start) => Error {
                kind,
                message: full[..start].to_string(),
                traceback: Some(full[start + 1..].to_string()),
            },
            None => Error {
                kind,
                message: full,
                traceback: None,
            },
        }
    }

    /// Turns this error into a Lua error inside a Rust function registered
    /// by the embedding API, so the Lua code sees its message as the error
    /// object (and gets a position and a traceback).
    pub(crate) fn into_lua_error(self, state: &mut State) -> LuaError {
        state.l_error(self.message.as_bytes())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(traceback) = &self.traceback {
            f.write_str("\n")?;
            f.write_str(traceback)?;
        }
        Ok(())
    }
}

impl core::error::Error for Error {}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::Lua;
    use crate::value::Value as RawValue;
    use crate::vm::STALE_MESSAGE;

    #[test]
    fn constructors_set_kind_message_and_traceback() {
        let error = Error::runtime("boom");
        assert_eq!(error.kind(), ErrorKind::Runtime);
        assert_eq!(error.message(), "boom");
        assert_eq!(error.traceback(), None);

        let error = Error::conversion("bad value");
        assert_eq!(error.kind(), ErrorKind::Conversion);
        assert_eq!(error.message(), "bad value");
        assert_eq!(error.traceback(), None);

        #[cfg(feature = "compiler")]
        {
            let syntax = SyntaxError::new(b"chunk", 2, b"unexpected symbol", None);
            let error = Error::from_syntax(syntax);
            assert_eq!(error.kind(), ErrorKind::Syntax);
            assert_eq!(error.message(), "chunk:2: unexpected symbol");
            assert_eq!(error.traceback(), None);
        }

        let error = Error::from_load_message(b"bad binary chunk");
        assert_eq!(error.kind(), ErrorKind::Syntax);
        assert_eq!(error.message(), "bad binary chunk");
        assert_eq!(error.traceback(), None);

        let error = Error::from_load_message(b"bad \xff chunk");
        assert_eq!(error.message(), "bad \u{FFFD} chunk");
    }

    #[test]
    fn from_lua_maps_every_status() {
        let mut lua = Lua::new();

        for status in [Status::Runtime, Status::ErrorHandling] {
            let object = RawValue::String(lua.state.heap.new_string(b"plain error"));
            let lua_error = lua.state.error_with_status(status, object);
            let error = Error::from_lua(&mut lua.state, lua_error);
            assert_eq!(error.kind(), ErrorKind::Runtime);
            assert_eq!(error.message(), "plain error");
            assert_eq!(error.traceback(), None);
        }

        for status in [Status::Yield, Status::CloseSelf] {
            let lua_error = lua.state.error_with_status(status, RawValue::Nil);
            let error = Error::from_lua(&mut lua.state, lua_error);
            assert_eq!(error.kind(), ErrorKind::Runtime);
            assert_eq!(error.message(), "(error object is a nil value)");
        }

        let error = Error::from_lua(&mut lua.state, LuaError::stale());
        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.message(), STALE_MESSAGE);
        assert_eq!(error.traceback(), None);

        let mem_error = lua.state.memory_error();
        let error = Error::from_lua(&mut lua.state, mem_error);
        assert_eq!(error.kind(), ErrorKind::Memory);
        assert_eq!(error.message(), "not enough memory");
        assert_eq!(error.traceback(), None);
    }

    #[test]
    fn from_lua_splits_the_traceback_off_the_message() {
        let mut lua = Lua::new();
        let object = RawValue::String(
            lua.state
                .heap
                .new_string(b"oops\nstack traceback:\n\tmain chunk"),
        );
        let lua_error = lua.state.runtime_error(object);
        let error = Error::from_lua(&mut lua.state, lua_error);
        assert_eq!(error.kind(), ErrorKind::Runtime);
        assert_eq!(error.message(), "oops");
        assert_eq!(error.traceback(), Some("stack traceback:\n\tmain chunk"));
    }

    #[test]
    fn display_shows_the_message_and_any_traceback() {
        let error = Error::runtime("boom");
        assert_eq!(error.to_string(), "boom");

        let mut lua = Lua::new();
        let object = RawValue::String(
            lua.state
                .heap
                .new_string(b"oops\nstack traceback:\n\tmain chunk"),
        );
        let lua_error = lua.state.runtime_error(object);
        let error = Error::from_lua(&mut lua.state, lua_error);
        assert_eq!(error.to_string(), "oops\nstack traceback:\n\tmain chunk");
        assert!(core::error::Error::source(&error).is_none());
    }

    #[test]
    fn into_lua_error_carries_the_message_as_the_error_object() {
        let mut lua = Lua::new();
        let lua_error = Error::runtime("from rust").into_lua_error(&mut lua.state);
        assert_eq!(lua_error.status, Status::Runtime);
        assert_eq!(lua.state.error_message(&lua_error), b"from rust");
    }

    #[cfg(feature = "std")]
    #[test]
    fn file_errors_trim_the_os_error_suffix() {
        let error = std::io::Error::new(std::io::ErrorKind::NotFound, "missing (os error 2)");
        let error = Error::from_file("open", "script.lua", &error);
        assert_eq!(error.kind(), ErrorKind::Io);
        assert_eq!(error.message(), "cannot open script.lua: missing");
        assert_eq!(error.traceback(), None);

        let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let error = Error::from_file("read", "other.lua", &error);
        assert_eq!(error.kind(), ErrorKind::Io);
        assert_eq!(error.message(), "cannot read other.lua: denied");
    }
}
