//! Tokens produced by the [`Lexer`](super::Lexer).

use alloc::vec::Vec;

/// A Lua token.
///
/// Names and strings hold bytes, because Lua strings need not be UTF-8.
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    // Reserved words.
    And,
    Break,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    /// `global`. Only produced when the lexer reserves it (see
    /// [`Lexer::global_reserved`](super::Lexer::global_reserved)); otherwise
    /// `global` is a [`Token::Name`].
    Global,
    Goto,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,

    // Symbols with more than one character.
    /// `//`
    IDiv,
    /// `..`
    Concat,
    /// `...`
    Dots,
    /// `==`
    Eq,
    /// `>=`
    Ge,
    /// `<=`
    Le,
    /// `~=`
    Ne,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `::`
    DbColon,

    // Single-character symbols.
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `^`
    Caret,
    /// `#`
    Hash,
    /// `&`
    Amp,
    /// `~`
    Tilde,
    /// `|`
    Pipe,
    /// `<`
    Lt,
    /// `>`
    Gt,
    /// `=`
    Assign,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `;`
    Semi,
    /// `:`
    Colon,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// Any other byte. The lexer does not reject unknown characters; the
    /// parser reports them (`unexpected symbol near '@'`).
    Other(u8),

    /// End of the chunk.
    Eof,
    /// A float numeral.
    Float(f64),
    /// An integer numeral.
    Int(i64),
    /// A name (identifier).
    Name(Vec<u8>),
    /// A string literal, with escapes already decoded.
    String(Vec<u8>),
}

impl Token {
    /// The fixed spelling of a reserved word or symbol, or `None` for
    /// [`Other`](Token::Other), [`Eof`](Token::Eof), numerals, names and strings.
    pub fn spelling(&self) -> Option<&'static str> {
        use Token::*;
        Some(match self {
            And => "and",
            Break => "break",
            Do => "do",
            Else => "else",
            Elseif => "elseif",
            End => "end",
            False => "false",
            For => "for",
            Function => "function",
            Global => "global",
            Goto => "goto",
            If => "if",
            In => "in",
            Local => "local",
            Nil => "nil",
            Not => "not",
            Or => "or",
            Repeat => "repeat",
            Return => "return",
            Then => "then",
            True => "true",
            Until => "until",
            While => "while",
            IDiv => "//",
            Concat => "..",
            Dots => "...",
            Eq => "==",
            Ge => ">=",
            Le => "<=",
            Ne => "~=",
            Shl => "<<",
            Shr => ">>",
            DbColon => "::",
            Plus => "+",
            Minus => "-",
            Star => "*",
            Slash => "/",
            Percent => "%",
            Caret => "^",
            Hash => "#",
            Amp => "&",
            Tilde => "~",
            Pipe => "|",
            Lt => "<",
            Gt => ">",
            Assign => "=",
            LParen => "(",
            RParen => ")",
            LBrace => "{",
            RBrace => "}",
            LBracket => "[",
            RBracket => "]",
            Semi => ";",
            Colon => ":",
            Comma => ",",
            Dot => ".",
            Other(_) | Eof | Float(_) | Int(_) | Name(_) | String(_) => return None,
        })
    }

    /// Describes the token kind for messages, like `luaX_token2str`:
    /// `'and'`, `'+'`, `'<\1>'` for a control character, and the unquoted
    /// `<eof>`, `<number>`, `<integer>`, `<name>` or `<string>`.
    pub fn describe(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Token::Other(c) => {
                out.push(b'\'');
                if (0x20..0x7f).contains(c) {
                    out.push(*c);
                } else {
                    out.extend_from_slice(b"<\\");
                    push_decimal(&mut out, u32::from(*c));
                    out.push(b'>');
                }
                out.push(b'\'');
            }
            Token::Eof => out.extend_from_slice(b"<eof>"),
            Token::Float(_) => out.extend_from_slice(b"<number>"),
            Token::Int(_) => out.extend_from_slice(b"<integer>"),
            Token::Name(_) => out.extend_from_slice(b"<name>"),
            Token::String(_) => out.extend_from_slice(b"<string>"),
            fixed => {
                let spelling = fixed.spelling().unwrap_or_default();
                out.push(b'\'');
                out.extend_from_slice(spelling.as_bytes());
                out.push(b'\'');
            }
        }
        out
    }
}

pub(crate) fn push_decimal(out: &mut Vec<u8>, mut n: u32) {
    let mut digits = [0u8; 10];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend(digits[..len].iter().rev());
}

/// Zero-allocation borrowed token produced by [`super::Lexer::next_raw_token`].
///
/// Identifiers and unescaped short strings borrow directly from the source
/// slice. Escaped short strings and long strings store their delimiter trim
/// width in [`RawToken::StrOwned`] and keep their decoded bytes in the lexer's
/// scratch buffer until the next lexer call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RawToken<'a> {
    And,
    Break,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    Global,
    Goto,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,
    IDiv,
    Concat,
    Dots,
    Eq,
    Ge,
    Le,
    Ne,
    Shl,
    Shr,
    DbColon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Hash,
    Amp,
    Tilde,
    Pipe,
    Lt,
    Gt,
    Assign,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Colon,
    Comma,
    Dot,
    Other(u8),
    Eof,
    Float(f64),
    Int(i64),
    Name(&'a [u8]),
    StrBorrowed(&'a [u8]),
    /// Decoded string stored in `Lexer::buf[trim..buf.len() - trim]`.
    StrOwned(usize),
}

impl<'a> RawToken<'a> {
    #[inline]
    pub(crate) fn keyword(name: &[u8]) -> Option<RawToken<'a>> {
        Some(match name.len() {
            2 => match name {
                b"do" => RawToken::Do,
                b"if" => RawToken::If,
                b"in" => RawToken::In,
                b"or" => RawToken::Or,
                _ => return None,
            },
            3 => match name {
                b"and" => RawToken::And,
                b"end" => RawToken::End,
                b"for" => RawToken::For,
                b"nil" => RawToken::Nil,
                b"not" => RawToken::Not,
                _ => return None,
            },
            4 => match name {
                b"else" => RawToken::Else,
                b"goto" => RawToken::Goto,
                b"then" => RawToken::Then,
                b"true" => RawToken::True,
                _ => return None,
            },
            5 => match name {
                b"break" => RawToken::Break,
                b"false" => RawToken::False,
                b"local" => RawToken::Local,
                b"until" => RawToken::Until,
                b"while" => RawToken::While,
                _ => return None,
            },
            6 => match name {
                b"elseif" => RawToken::Elseif,
                b"global" => RawToken::Global,
                b"repeat" => RawToken::Repeat,
                b"return" => RawToken::Return,
                _ => return None,
            },
            8 if name == b"function" => RawToken::Function,
            _ => return None,
        })
    }

    /// Converts to an owned [`Token`], using `decoded` for [`RawToken::StrOwned`].
    #[inline]
    pub(crate) fn into_token(self, buf: &[u8]) -> Token {
        match self {
            RawToken::And => Token::And,
            RawToken::Break => Token::Break,
            RawToken::Do => Token::Do,
            RawToken::Else => Token::Else,
            RawToken::Elseif => Token::Elseif,
            RawToken::End => Token::End,
            RawToken::False => Token::False,
            RawToken::For => Token::For,
            RawToken::Function => Token::Function,
            RawToken::Global => Token::Global,
            RawToken::Goto => Token::Goto,
            RawToken::If => Token::If,
            RawToken::In => Token::In,
            RawToken::Local => Token::Local,
            RawToken::Nil => Token::Nil,
            RawToken::Not => Token::Not,
            RawToken::Or => Token::Or,
            RawToken::Repeat => Token::Repeat,
            RawToken::Return => Token::Return,
            RawToken::Then => Token::Then,
            RawToken::True => Token::True,
            RawToken::Until => Token::Until,
            RawToken::While => Token::While,
            RawToken::IDiv => Token::IDiv,
            RawToken::Concat => Token::Concat,
            RawToken::Dots => Token::Dots,
            RawToken::Eq => Token::Eq,
            RawToken::Ge => Token::Ge,
            RawToken::Le => Token::Le,
            RawToken::Ne => Token::Ne,
            RawToken::Shl => Token::Shl,
            RawToken::Shr => Token::Shr,
            RawToken::DbColon => Token::DbColon,
            RawToken::Plus => Token::Plus,
            RawToken::Minus => Token::Minus,
            RawToken::Star => Token::Star,
            RawToken::Slash => Token::Slash,
            RawToken::Percent => Token::Percent,
            RawToken::Caret => Token::Caret,
            RawToken::Hash => Token::Hash,
            RawToken::Amp => Token::Amp,
            RawToken::Tilde => Token::Tilde,
            RawToken::Pipe => Token::Pipe,
            RawToken::Lt => Token::Lt,
            RawToken::Gt => Token::Gt,
            RawToken::Assign => Token::Assign,
            RawToken::LParen => Token::LParen,
            RawToken::RParen => Token::RParen,
            RawToken::LBrace => Token::LBrace,
            RawToken::RBrace => Token::RBrace,
            RawToken::LBracket => Token::LBracket,
            RawToken::RBracket => Token::RBracket,
            RawToken::Semi => Token::Semi,
            RawToken::Colon => Token::Colon,
            RawToken::Comma => Token::Comma,
            RawToken::Dot => Token::Dot,
            RawToken::Other(c) => Token::Other(c),
            RawToken::Eof => Token::Eof,
            RawToken::Float(f) => Token::Float(f),
            RawToken::Int(i) => Token::Int(i),
            RawToken::Name(s) => Token::Name(s.to_vec()),
            RawToken::StrBorrowed(s) => Token::String(s.to_vec()),
            RawToken::StrOwned(trim) => Token::String(buf[trim..buf.len() - trim].to_vec()),
        }
    }

    /// Describes the token kind for error messages (`luaX_token2str`).
    #[cold]
    pub(crate) fn describe(self) -> Vec<u8> {
        match self {
            RawToken::Name(_) => b"<name>".to_vec(),
            RawToken::StrBorrowed(_) | RawToken::StrOwned(_) => b"<string>".to_vec(),
            other => other.into_token(&[]).describe(),
        }
    }
}
