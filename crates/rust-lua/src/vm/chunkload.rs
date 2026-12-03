//! Loading chunks for the standard libraries (#10): `luaL_loadbufferx`,
//! `luaL_loadfilex` and the generic reader of `load` (`lua_load` with a
//! reader function).
//!
//! A chunk is binary if it starts with the signature byte `\x1b`
//! (`f_parser`): it is read by the [binary loader](crate::compile::undump),
//! which verifies it, and otherwise compiled as text. The `mode` of `load`
//! and `loadfile` says which kinds are allowed (`checkmode`).

#[cfg(feature = "std")]
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::debug::as_number;
use super::{LuaError, State};
#[cfg(not(feature = "compiler"))]
use crate::compile::NO_COMPILER_MSG;
#[cfg(feature = "compiler")]
use crate::compile::compile_chunk;
use crate::compile::undump::{undump_from_with_limit, undump_with_limit};
use crate::compile::{Proto, is_binary, prepare_file_source};
use crate::heap::Gc;
use crate::number::push_number;
use crate::value::{LuaFunction, Value};

/// The result of loading a chunk: the function, or the error message that
/// `load`/`loadfile` return with `nil`.
pub(super) type LoadResult = Result<Gc<LuaFunction>, Vec<u8>>;

/// Undumps or compiles `chunk`, whichever it is, if `mode` allows that kind
/// (`f_parser`), bounding nesting to `max_levels`. The error is the message
/// of the failure.
pub(super) fn parse_chunk(
    chunk: &[u8],
    name: &[u8],
    mode: &[u8],
    max_levels: usize,
) -> Result<Proto, Vec<u8>> {
    if is_binary(chunk.first()) {
        check_mode(mode, "binary")?;
        undump_with_limit(chunk, name, max_levels).map_err(|e| e.message().to_vec())
    } else {
        check_mode(mode, "text")?;
        #[cfg(feature = "compiler")]
        {
            compile_chunk(chunk, name, max_levels).map_err(|e| e.message().to_vec())
        }
        #[cfg(not(feature = "compiler"))]
        {
            Err(NO_COMPILER_MSG.to_vec())
        }
    }
}

/// Checks that `mode` allows a chunk of `kind` (`binary` or `text`), with
/// the reference message otherwise (`checkmode`).
pub(super) fn check_mode(mode: &[u8], kind: &str) -> Result<(), Vec<u8>> {
    if mode.contains(&kind.as_bytes()[0]) {
        return Ok(());
    }
    let mut msg = b"attempt to load a ".to_vec();
    msg.extend_from_slice(kind.as_bytes());
    msg.extend_from_slice(b" chunk (mode is '");
    msg.extend_from_slice(mode);
    msg.extend_from_slice(b"')");
    Err(msg)
}

impl State {
    /// Loads a chunk from memory (`luaL_loadbufferx` with `mode`): a binary
    /// chunk is undumped and verified, a text chunk compiled. `name` is the
    /// chunk source name in the reference format.
    pub(super) fn load_buffer(&mut self, chunk: &[u8], name: &[u8], mode: &[u8]) -> LoadResult {
        let proto = parse_chunk(chunk, name, mode, self.max_c_calls as usize)?;
        Ok(self.load(proto))
    }

    /// Loads a file (or standard input when `name` is `None`) like
    /// `luaL_loadfilex`: an optional BOM and a `#` first line are skipped,
    /// and what follows is a binary or a text chunk. Without the `std`
    /// feature there is no file system, and the result is the reference's
    /// "cannot open" failure.
    pub(super) fn load_file(&mut self, name: Option<&[u8]>, mode: &[u8]) -> LoadResult {
        let (chunkname, bytes) = read_file(name)?;
        let chunk = prepare_file_source(&bytes);
        self.load_buffer(&chunk, &chunkname, mode)
    }

    /// Loads a chunk from a reader function (`lua_load` with the
    /// `generic_reader` of `lbaselib.c`). The reader is called for the
    /// pieces of the chunk until it returns `nil` or an empty string; a
    /// string (or number) is the next piece. The first byte decides whether
    /// the chunk is binary, and the mode is checked as soon as it is known.
    /// A binary chunk is read only as far as the loader needs, as in the
    /// reference; a text chunk up to its end. An error raised by the
    /// reader, or a reader result that is neither a string nor `nil`,
    /// becomes a load failure message, as in the reference.
    ///
    /// The outer `Err` is a Lua error that is not a load failure (a stack
    /// overflow).
    pub(super) fn load_reader(
        &mut self,
        reader: Value,
        name: &[u8],
        mode: &[u8],
    ) -> Result<LoadResult, LuaError> {
        let mut source = Vec::new();
        match self.read_piece(reader)? {
            Err(msg) => return Ok(Err(msg)),
            Ok(None) => {}
            Ok(Some(piece)) => source = piece,
        }
        if is_binary(source.first()) {
            if let Err(msg) = check_mode(mode, "binary") {
                return Ok(Err(msg));
            }
            // A reader failure: a message, or a Lua error.
            let max_nesting = self.max_c_calls as usize;
            let result = undump_from_with_limit(&source, name, max_nesting, || {
                match self.read_piece(reader) {
                    Ok(Ok(piece)) => Ok(piece),
                    Ok(Err(msg)) => Err(Ok(msg)),
                    Err(e) => Err(Err(e)),
                }
            });
            return match result {
                Ok(Ok(proto)) => Ok(Ok(self.load(proto))),
                Ok(Err(e)) => Ok(Err(e.message().to_vec())),
                Err(Ok(msg)) => Ok(Err(msg)),
                Err(Err(e)) => Err(e),
            };
        }
        if let Err(msg) = check_mode(mode, "text") {
            return Ok(Err(msg));
        }
        #[cfg(not(feature = "compiler"))]
        {
            return Ok(Err(NO_COMPILER_MSG.to_vec()));
        }
        #[cfg(feature = "compiler")]
        {
            if !source.is_empty() {
                loop {
                    match self.read_piece(reader)? {
                        Err(msg) => return Ok(Err(msg)),
                        Ok(None) => break,
                        Ok(Some(piece)) => source.extend_from_slice(&piece),
                    }
                }
            }
            Ok(self.load_buffer(&source, name, mode))
        }
    }

    /// Calls the reader of `load` for the next piece of a chunk
    /// (`generic_reader`): `None` at the end (`nil` or an empty string),
    /// else the piece; the inner `Err` is a load failure message.
    fn read_piece(&mut self, reader: Value) -> Result<Result<Option<Vec<u8>>, Vec<u8>>, LuaError> {
        let top = self.thread.top;
        self.check_stack(2)?;
        self.thread.stack[top] = reader;
        self.thread.top = top + 1;
        // The reader is called from C, so it cannot yield (`lua_call`).
        if let Err(e) = self.pcall_raw(top, 0, |s| s.call_noyield(top, 1)) {
            self.thread.top = top;
            return Ok(Err(self.error_message(&e)));
        }
        let value = self.thread.stack[top];
        self.thread.top = top;
        Ok(match value {
            Value::Nil => Ok(None),
            Value::String(s) => {
                let piece = self.heap.get(s)?.as_bytes();
                // An empty string also ends the chunk.
                Ok((!piece.is_empty()).then(|| piece.to_vec()))
            }
            v => match as_number(v) {
                // `lua_isstring` accepts numbers, which `lua_tolstring`
                // converts.
                Some(n) => {
                    let mut piece = Vec::new();
                    push_number(&mut piece, n);
                    Ok(Some(piece))
                }
                None => {
                    let mut msg = self.where_(1);
                    msg.extend_from_slice(b"reader function must return a string");
                    Err(msg)
                }
            },
        })
    }
}

/// Reads a file, or standard input, and returns its chunk name and bytes.
/// Errors use the reference's `errfile` messages.
#[cfg(feature = "std")]
fn read_file(name: Option<&[u8]>) -> Result<(Vec<u8>, Vec<u8>), Vec<u8>> {
    use std::io::Read;

    match name {
        None => {
            let mut bytes = Vec::new();
            match std::io::stdin().read_to_end(&mut bytes) {
                Ok(_) => Ok((b"=stdin".to_vec(), bytes)),
                Err(e) => Err(cannot(b"read", b"stdin", &e)),
            }
        }
        Some(name) => {
            let path = String::from_utf8_lossy(name).into_owned();
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let mut chunkname = b"@".to_vec();
                    chunkname.extend_from_slice(name);
                    Ok((chunkname, bytes))
                }
                Err(e) => Err(cannot(b"open", name, &e)),
            }
        }
    }
}

/// Without `std` there is no file system: every file fails to open.
#[cfg(not(feature = "std"))]
fn read_file(name: Option<&[u8]>) -> Result<(Vec<u8>, Vec<u8>), Vec<u8>> {
    let mut msg = b"cannot open ".to_vec();
    msg.extend_from_slice(name.unwrap_or(b"stdin"));
    msg.extend_from_slice(b": no file system");
    Err(msg)
}

/// `cannot <what> <name>: <strerror>` (`errfile`).
#[cfg(feature = "std")]
fn cannot(what: &[u8], name: &[u8], error: &std::io::Error) -> Vec<u8> {
    let mut msg = b"cannot ".to_vec();
    msg.extend_from_slice(what);
    msg.push(b' ');
    msg.extend_from_slice(name);
    msg.extend_from_slice(b": ");
    let text = error.to_string();
    // Rust appends " (os error N)"; the reference prints only strerror.
    match text.split(" (os error").next() {
        Some(text) => msg.extend_from_slice(text.as_bytes()),
        None => msg.extend_from_slice(text.as_bytes()),
    }
    msg
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::State;

    /// A file name with an interior NUL fails with a non-OS error, so the
    /// `cannot` message has no `(os error N)` suffix. The reference's
    /// `fopen` truncates the name, so this branch cannot be compared with
    /// `lua5.5` and is checked here.
    #[test]
    fn a_non_os_error_has_no_os_suffix() {
        let mut state = State::default();
        let Err(msg) = state.load_file(Some(b"a\0b"), b"bt") else {
            panic!("a NUL in the file name is not a readable file");
        };
        let msg = alloc::string::String::from_utf8_lossy(&msg);
        assert!(msg.starts_with("cannot open a\0b: "), "{msg}");
        assert!(!msg.contains("(os error"), "{msg}");
    }
}
