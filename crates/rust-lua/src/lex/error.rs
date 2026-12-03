//! Syntax errors in the reference format.

use alloc::vec::Vec;
use core::fmt;

use super::token::push_decimal;

/// A syntax error, reported as `chunkname:line: message near 'token'`.
///
/// Lua messages are byte strings, so [`message`](SyntaxError::message) returns
/// bytes. [`Display`](fmt::Display) shows them with invalid UTF-8 replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    message: Vec<u8>,
    line: u32,
}

impl SyntaxError {
    /// Builds the message `chunk:line: msg` or `chunk:line: msg near token`,
    /// where `chunk` is already formatted (see `luaO_chunkid`) and `near` is
    /// already quoted.
    pub(crate) fn new(chunk: &[u8], line: u32, msg: &[u8], near: Option<&[u8]>) -> Self {
        let mut message = Vec::with_capacity(chunk.len() + msg.len() + 32);
        message.extend_from_slice(chunk);
        message.push(b':');
        push_decimal(&mut message, line);
        message.extend_from_slice(b": ");
        message.extend_from_slice(msg);
        if let Some(near) = near {
            message.extend_from_slice(b" near ");
            message.extend_from_slice(near);
        }
        SyntaxError { message, line }
    }

    /// Builds an error whose message is exactly `msg`, without the
    /// `chunk:line:` prefix. The reference reports `C stack overflow` this way
    /// (`luaE_checkcstack`). `line` is only kept for [`line`](Self::line).
    pub(crate) fn bare(msg: &[u8], line: u32) -> Self {
        SyntaxError {
            message: msg.to_vec(),
            line,
        }
    }

    /// The full message, as the reference implementation reports it.
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// The line the error was found on.
    pub fn line(&self) -> u32 {
        self.line
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.message.utf8_chunks() {
            f.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

impl core::error::Error for SyntaxError {}
