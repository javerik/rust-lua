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
    /// Returns the reserved word spelled `name`, including `global`.
    #[inline]
    pub(crate) fn keyword(name: &[u8]) -> Option<Token> {
        Some(match name.len() {
            2 => match name {
                b"do" => Token::Do,
                b"if" => Token::If,
                b"in" => Token::In,
                b"or" => Token::Or,
                _ => return None,
            },
            3 => match name {
                b"and" => Token::And,
                b"end" => Token::End,
                b"for" => Token::For,
                b"nil" => Token::Nil,
                b"not" => Token::Not,
                _ => return None,
            },
            4 => match name {
                b"else" => Token::Else,
                b"goto" => Token::Goto,
                b"then" => Token::Then,
                b"true" => Token::True,
                _ => return None,
            },
            5 => match name {
                b"break" => Token::Break,
                b"false" => Token::False,
                b"local" => Token::Local,
                b"until" => Token::Until,
                b"while" => Token::While,
                _ => return None,
            },
            6 => match name {
                b"elseif" => Token::Elseif,
                b"global" => Token::Global,
                b"repeat" => Token::Repeat,
                b"return" => Token::Return,
                _ => return None,
            },
            8 if name == b"function" => Token::Function,
            _ => return None,
        })
    }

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
