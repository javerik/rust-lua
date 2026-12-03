//! Syntax analysis: Lua 5.5 source to an [abstract syntax tree](ast).
//!
//! This is a recursive-descent port of the reference parser (`lparser.c`),
//! with the same structure, so syntax errors have the reference messages,
//! lines and `near` text. Unlike the reference, it builds a tree instead of
//! generating code; name resolution and code generation are left to the
//! compiler.
//!
//! # Coverage
//!
//! The parser accepts the complete Lua 5.5.1 grammar (manual §9), including
//! `local` and `global` attributes before and after names, every form of
//! `global` declaration, and the named vararg parameter `...t`. With the
//! default [`Lexer`], `global` is a declaration only if the next token is
//! `<`, a name, `*` or `function`, as in the reference build; with
//! [`Lexer::global_reserved`] it is a reserved word.
//!
//! Besides syntax errors, the parser reports the checks the reference makes
//! while parsing: `unknown attribute`, `multiple to-be-closed variables in
//! local list`, `global variables cannot be to-be-closed`, `break outside
//! loop`, `...` outside a vararg function, and the limit of 200 local
//! variables per function. It counts a lower bound of the local variables (a
//! last `<const>` variable that may be a compile-time constant takes no
//! register) and leaves the check to the compiler when the reference's
//! register limit would fire first, so it never fails where the reference
//! does not; the compiler keeps the same check as a backstop. Name
//! resolution, `goto` and label checks, `<const>` assignments and the other
//! register limits are left to the compiler.
//!
//! # Lines
//!
//! Nodes carry line numbers, no columns. Each line field stores the line the
//! reference uses at that point (for example the operator line of a binary
//! operation, or `linedefined` of a function), and documents the reference
//! expression it mirrors. See [`ast`].
//!
//! # Nesting
//!
//! Nesting is limited to 200 levels, like `LUAI_MAXCCALLS` in the reference.
//! Deeper input fails with the error `C stack overflow` instead of overflowing
//! the Rust stack. Long left-associative operator chains and suffix chains
//! (`a.b.c…`, `f()()…`) do not count, and the tree stores them flat, so
//! every recursive walk over it stays within the same depth. See [`ast`].
//! 200 levels fit in a 2 MiB stack, also in a debug build.
//!
//! This module is an internal compiler stage. Its API is not stable yet.

pub mod ast;
mod expr;
mod print;
mod stat;

#[cfg(test)]
mod tests;

use core::mem;

use alloc::vec::Vec;

use crate::lex::{Lexer, SyntaxError, Token, push_decimal};
use ast::{Block, Name};

pub use print::print;

/// Default maximum nesting depth (`LUAI_MAXCCALLS`).
pub const MAX_LEVELS: usize = 200;
/// Maximum number of register variables per function (`MAXVARS` in
/// `lparser.c`, the `MAXVARS` of the compiler).
const MAX_VARS: u32 = 200;
/// Maximum number of registers per function (`MAX_FSTACK` in `lopcodes.h`,
/// used by `luaK_checkstack`). The parser only uses it to leave the
/// local-variable check to the compiler when the reference's register check
/// fires first.
const MAX_REGS: u32 = 255;

/// Parses a chunk into its main [`Block`], with the default nesting limit
/// ([`MAX_LEVELS`]).
///
/// The lexer decides the chunk name used in messages and whether `global` is
/// a reserved word (see [`Lexer::global_reserved`]).
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::parse;
///
/// let block = parse::parse(Lexer::new(b"", b"=example")).unwrap();
/// assert!(block.stats.is_empty() && block.ret.is_none());
/// ```
pub fn parse(lexer: Lexer<'_>) -> Result<Block, SyntaxError> {
    parse_with_limit(lexer, MAX_LEVELS)
}

/// Like [`parse`], with a custom maximum nesting depth (`max_levels`)
/// instead of [`MAX_LEVELS`].
///
/// Deeper input fails with `C stack overflow`.
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::parse;
///
/// let deep = format!("return {}1{}", "(".repeat(25), ")".repeat(25));
/// let err = parse::parse_with_limit(Lexer::new(deep.as_bytes(), b"=x"), 20).unwrap_err();
/// assert_eq!(err.message(), b"C stack overflow");
/// ```
pub fn parse_with_limit(lexer: Lexer<'_>, max_levels: usize) -> Result<Block, SyntaxError> {
    // `mainfunc` in the reference: the main function is always vararg.
    let mut parser = Parser::with_limit(lexer, u32::try_from(max_levels).unwrap_or(u32::MAX));
    parser.func.vararg = true;
    parser.next()?;
    let block = parser.block()?;
    parser.check(&Token::Eof)?;
    Ok(block)
}

/// State of the function being parsed (the parts of `FuncState` that the
/// parser needs). `body` saves it, starts a fresh one for the nested
/// function, and restores it afterwards.
#[derive(Debug, Default)]
struct FuncCtx {
    /// Whether the function has a vararg parameter, so `...` is allowed
    /// (`isvararg(fs->f)`).
    vararg: bool,
    /// Number of loops enclosing the current statement in this function.
    /// `break` is valid only if it is not zero (`bl->isloop`).
    loops: u32,
    /// The function's `linedefined` (`f->linedefined`): the line of its
    /// `function` keyword, or 0 for the main function.
    line: u32,
    /// The number of registers holding the function's active variables
    /// (`luaY_nvarstack`). Globals and compile-time constants take none. The
    /// parser leaves out a last `<const>` variable that may be a
    /// compile-time constant, so this is never higher than the reference's
    /// level.
    nvarstack: u32,
}

/// The parser state (`LexState` in the reference).
///
/// Expressions are parsed in `expr.rs` and statements in `stat.rs`; this file
/// holds the token handling and error helpers they share.
struct Parser<'a> {
    lexer: Lexer<'a>,
    /// The current token (`ls->t`).
    token: Token,
    /// The look-ahead token, if one was read (`ls->lookahead`).
    ahead: Option<Token>,
    /// The line of the last consumed token (`ls->lastline`).
    lastline: u32,
    /// The current nesting depth (`L->nCcalls` in the reference).
    level: u32,
    /// Maximum nesting depth ([`MAX_LEVELS`] by default).
    max_levels: u32,
    /// The function being parsed.
    func: FuncCtx,
}

impl<'a> Parser<'a> {
    /// Creates a parser with the default nesting limit. Call
    /// [`next`](Self::next) to read the first token.
    #[cfg(test)]
    fn new(lexer: Lexer<'a>) -> Self {
        Self::with_limit(lexer, MAX_LEVELS as u32)
    }

    /// Creates a parser with a custom nesting limit. Call
    /// [`next`](Self::next) to read the first token.
    fn with_limit(lexer: Lexer<'a>, max_levels: u32) -> Self {
        Parser {
            lexer,
            token: Token::Eof,
            ahead: None,
            lastline: 1,
            level: 0,
            max_levels,
            func: FuncCtx::default(),
        }
    }

    /// Moves to the next token (`luaX_next`), using the look-ahead token if
    /// there is one.
    fn next(&mut self) -> Result<(), SyntaxError> {
        self.lastline = self.lexer.line();
        self.token = match self.ahead.take() {
            Some(token) => token,
            None => self.lexer.next_token()?,
        };
        Ok(())
    }

    /// Reads the token after the current one without consuming the current
    /// one (`luaX_lookahead`). There must not be a look-ahead token already.
    ///
    /// As in the reference, this advances the lexer's line and changes the
    /// text that errors show after `near` for names, strings and numerals.
    fn lookahead(&mut self) -> Result<&Token, SyntaxError> {
        debug_assert!(self.ahead.is_none(), "two look-ahead tokens");
        let token = self.lexer.next_token()?;
        Ok(self.ahead.insert(token))
    }

    /// Whether the current token is of the same kind as `token`. Data in
    /// names, strings and numerals is ignored, so `Token::Name(Vec::new())`
    /// matches any name.
    fn is(&self, token: &Token) -> bool {
        same_kind(&self.token, token)
    }

    /// Skips the current token if it is `token` (`testnext`).
    fn test_next(&mut self, token: &Token) -> Result<bool, SyntaxError> {
        if self.is(token) {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Fails unless the current token is `token` (`check`).
    fn check(&self, token: &Token) -> Result<(), SyntaxError> {
        if self.is(token) {
            Ok(())
        } else {
            Err(self.error_expected(token))
        }
    }

    /// Checks that the current token is `token` and skips it (`checknext`).
    fn check_next(&mut self, token: &Token) -> Result<(), SyntaxError> {
        self.check(token)?;
        self.next()
    }

    /// Skips the current token if it is `what`, which closes `who` opened at
    /// line `line` (`check_match`). Otherwise fails with `'what' expected`
    /// if `who` is on the current line, or with `'what' expected (to close
    /// 'who' at line N)` if not.
    fn check_match(&mut self, what: &Token, who: &Token, line: u32) -> Result<(), SyntaxError> {
        if self.test_next(what)? {
            return Ok(());
        }
        if line == self.lexer.line() {
            return Err(self.error_expected(what));
        }
        let mut msg = what.describe();
        msg.extend_from_slice(b" expected (to close ");
        msg.extend_from_slice(&who.describe());
        msg.extend_from_slice(b" at line ");
        push_decimal(&mut msg, line);
        msg.push(b')');
        Err(self.syntax_error(&msg))
    }

    /// Reads a name and skips it (`str_checkname`). The name's line is the
    /// line of the name token (`ls->lastline` afterwards).
    fn str_checkname(&mut self) -> Result<Name, SyntaxError> {
        let Token::Name(name) = &mut self.token else {
            return Err(self.error_expected(&Token::Name(Vec::new())));
        };
        let name = mem::take(name);
        self.next()?;
        Ok(Name {
            name,
            line: self.lastline,
        })
    }

    /// `'token' expected near …` (`error_expected`).
    fn error_expected(&self, token: &Token) -> SyntaxError {
        let mut msg = token.describe();
        msg.extend_from_slice(b" expected");
        self.syntax_error(&msg)
    }

    /// `chunk:line: msg near <current token>` (`luaX_syntaxerror`).
    fn syntax_error(&self, msg: &[u8]) -> SyntaxError {
        self.lexer.syntax_error(msg, Some(&self.token))
    }

    /// `chunk:line: msg` without `near`, at the line of the last consumed
    /// token (`luaK_semerror`).
    fn sem_error(&self, msg: &[u8]) -> SyntaxError {
        self.lexer.error_at(self.lastline, msg)
    }

    /// `too many <what> (limit is <limit>) in <function>` (`errorlimit`),
    /// reported at the current line with the current token after `near`
    /// (`luaX_syntaxerror`).
    fn error_limit(&self, limit: u32, what: &str) -> SyntaxError {
        let mut msg = Vec::from(b"too many ".as_slice());
        msg.extend_from_slice(what.as_bytes());
        msg.extend_from_slice(b" (limit is ");
        push_decimal(&mut msg, limit);
        msg.extend_from_slice(b") in ");
        if self.func.line == 0 {
            msg.extend_from_slice(b"main function");
        } else {
            msg.extend_from_slice(b"function at line ");
            push_decimal(&mut msg, self.func.line);
        }
        self.syntax_error(&msg)
    }

    /// Starts the scope of the last `n` variables (`adjustlocalvars`): each
    /// takes the next register, and the function may not have more than
    /// [`MAX_VARS`] of them.
    fn adjust_locals(&mut self, n: u32) -> Result<(), SyntaxError> {
        self.func.nvarstack += n;
        if self.func.nvarstack > MAX_VARS {
            return Err(self.error_limit(MAX_VARS, "local variables"));
        }
        Ok(())
    }

    /// Enters a nesting level (`enterlevel`). Fails with the bare message
    /// `C stack overflow` when the depth reaches `max_levels`. Every
    /// successful call must be paired with [`leave_level`](Self::leave_level).
    fn enter_level(&mut self) -> Result<(), SyntaxError> {
        self.level += 1;
        if self.level >= self.max_levels {
            return Err(SyntaxError::bare(b"C stack overflow", self.lexer.line()));
        }
        Ok(())
    }

    /// Leaves a nesting level (`leavelevel`).
    fn leave_level(&mut self) {
        self.level -= 1;
    }
}

/// Whether `a` and `b` are the same kind of token. Names, strings and
/// numerals match regardless of their data; [`Token::Other`] compares its
/// byte.
fn same_kind(a: &Token, b: &Token) -> bool {
    match (a, b) {
        (Token::Other(x), Token::Other(y)) => x == y,
        _ => mem::discriminant(a) == mem::discriminant(b),
    }
}
