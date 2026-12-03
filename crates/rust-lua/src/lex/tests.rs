use super::*;
use alloc::string::String;
use alloc::vec;

/// All tokens of `src` (chunk name `=t`), up to and excluding `Eof`.
fn tokens(src: &[u8]) -> Vec<Token> {
    tokens_with(Lexer::new(src, b"=t"))
}

fn tokens_with(mut lexer: Lexer<'_>) -> Vec<Token> {
    let mut out = Vec::new();
    loop {
        match lexer.next_token() {
            Ok(Token::Eof) => return out,
            Ok(token) => out.push(token),
            Err(err) => panic!("unexpected error: {err}"),
        }
    }
}

fn one(src: &[u8]) -> Token {
    let tokens = tokens(src);
    assert_eq!(tokens.len(), 1, "{tokens:?}");
    tokens.into_iter().next().unwrap()
}

fn string(src: &[u8]) -> Vec<u8> {
    match one(src) {
        Token::String(s) => s,
        other => panic!("expected a string, got {other:?}"),
    }
}

/// The error message for `src`, lexing every token.
fn error(src: &[u8]) -> String {
    let mut lexer = Lexer::new(src, b"=t");
    loop {
        match lexer.next_token() {
            Ok(Token::Eof) => panic!("no error in {:?}", String::from_utf8_lossy(src)),
            Ok(_) => {}
            Err(err) => return String::from_utf8(err.message().to_vec()).unwrap(),
        }
    }
}

fn name(s: &str) -> Token {
    Token::Name(s.as_bytes().to_vec())
}

#[test]
fn keywords() {
    use Token::*;
    assert_eq!(
        tokens(
            b"and break do else elseif end false for function goto if in \
              local nil not or repeat return then true until while"
        ),
        vec![
            And, Break, Do, Else, Elseif, End, False, For, Function, Goto, If, In, Local, Nil, Not,
            Or, Repeat, Return, Then, True, Until, While,
        ]
    );
}

#[test]
fn global_is_a_name_unless_reserved() {
    assert_eq!(tokens(b"global x"), vec![name("global"), name("x")]);
    let lexer = Lexer::new(b"global x", b"=t").global_reserved(true);
    assert_eq!(tokens_with(lexer), vec![Token::Global, name("x")]);
}

#[test]
fn names() {
    assert_eq!(
        tokens(b"_ x1 _ENV andy And end_ \xc3"),
        vec![
            name("_"),
            name("x1"),
            name("_ENV"),
            name("andy"),
            name("And"),
            name("end_"),
            Token::Other(0xc3),
        ]
    );
}

#[test]
fn symbols() {
    use Token::*;
    assert_eq!(
        tokens(b"+ - * / // % ^ # & ~ | << >> == ~= <= >= < > = ( ) { } [ ] :: ; : , . .. ..."),
        vec![
            Plus, Minus, Star, Slash, IDiv, Percent, Caret, Hash, Amp, Tilde, Pipe, Shl, Shr, Eq,
            Ne, Le, Ge, Lt, Gt, Assign, LParen, RParen, LBrace, RBrace, LBracket, RBracket,
            DbColon, Semi, Colon, Comma, Dot, Concat, Dots,
        ]
    );
    // Longest match without spaces.
    assert_eq!(
        tokens(b"a.b..c...d"),
        vec![
            name("a"),
            Dot,
            name("b"),
            Concat,
            name("c"),
            Dots,
            name("d"),
        ]
    );
    assert_eq!(
        tokens(b"<<=>>=~=="),
        vec![Shl, Assign, Shr, Assign, Ne, Assign]
    );
    assert_eq!(tokens(b"///:::"), vec![IDiv, Slash, DbColon, Colon]);
    assert_eq!(tokens(b"....."), vec![Dots, Concat]);
}

#[test]
fn unknown_bytes() {
    assert_eq!(
        tokens(b"@ $ ! ` ?"),
        vec![
            Token::Other(b'@'),
            Token::Other(b'$'),
            Token::Other(b'!'),
            Token::Other(b'`'),
            Token::Other(b'?'),
        ]
    );
    assert_eq!(tokens(b"\x01\x00"), vec![Token::Other(1), Token::Other(0)]);
}

#[test]
fn integers() {
    assert_eq!(one(b"0"), Token::Int(0));
    assert_eq!(one(b"42"), Token::Int(42));
    assert_eq!(one(b"9223372036854775807"), Token::Int(i64::MAX));
    assert_eq!(one(b"0xff"), Token::Int(255));
    assert_eq!(one(b"0XA"), Token::Int(10));
    assert_eq!(one(b"0x7fffffffffffffff"), Token::Int(i64::MAX));
    // Hexadecimal integers wrap around.
    assert_eq!(one(b"0xffffffffffffffff"), Token::Int(-1));
    assert_eq!(one(b"0x10000000000000000"), Token::Int(0));
    // A minus sign is a separate token.
    assert_eq!(tokens(b"-1"), vec![Token::Minus, Token::Int(1)]);
    assert_eq!(
        tokens(b"3-4"),
        vec![Token::Int(3), Token::Minus, Token::Int(4)]
    );
    assert_eq!(
        tokens(b"0xe+1"),
        vec![Token::Int(14), Token::Plus, Token::Int(1)]
    );
}

#[test]
#[allow(clippy::approx_constant)] // 3.1416 etc. are the examples of manual §3.1
fn floats() {
    assert_eq!(one(b"3.0"), Token::Float(3.0));
    assert_eq!(one(b"3.1416"), Token::Float(3.1416));
    assert_eq!(one(b"314.16e-2"), Token::Float(3.1416));
    assert_eq!(one(b"0.31416E1"), Token::Float(3.1416));
    assert_eq!(one(b"34e1"), Token::Float(340.0));
    assert_eq!(one(b".5"), Token::Float(0.5));
    assert_eq!(one(b"5."), Token::Float(5.0));
    assert_eq!(one(b"1e+2"), Token::Float(100.0));
    assert_eq!(one(b"1e400"), Token::Float(f64::INFINITY));
    // Decimal integers that overflow become floats.
    assert_eq!(
        one(b"9223372036854775808"),
        Token::Float(9223372036854775808.0)
    );
    // Hexadecimal floats.
    assert_eq!(one(b"0x0.1E"), Token::Float(0.1171875));
    assert_eq!(one(b"0xA23p-4"), Token::Float(162.1875));
    assert_eq!(
        one(b"0X1.921FB54442D18P+1"),
        Token::Float(core::f64::consts::PI)
    );
    assert_eq!(one(b"0x.8"), Token::Float(0.5));
    assert_eq!(one(b"0x1p-1074"), Token::Float(5e-324));
}

#[test]
fn short_strings() {
    assert_eq!(string(br#""hello""#), b"hello");
    assert_eq!(string(b"'it'"), b"it");
    assert_eq!(string(br#"'say "hi"'"#), br#"say "hi""#);
    assert_eq!(string(br#""""#), b"");
    assert_eq!(string(b"\"\xff\x00\x80\""), b"\xff\x00\x80");
}

#[test]
fn escapes() {
    assert_eq!(string(br#""\a\b\f\n\r\t\v""#), b"\x07\x08\x0c\n\r\t\x0b");
    assert_eq!(string(br#""\\ \" \'""#), br#"\ " '"#);
    assert_eq!(string(br#""\x41\x6a\xFF\x00""#), b"Aj\xff\x00");
    assert_eq!(string(br#""\65\066\0067\0\255""#), b"AB\x067\x00\xff");
    assert_eq!(
        string(br#""\u{41}\u{e9}\u{20AC}\u{10FFFF}""#),
        "Aé€\u{10FFFF}".as_bytes()
    );
    assert_eq!(string(br#""\u{0000041}""#), b"A");
    // Values up to 2^31 - 1 use the original (up to 6-byte) UTF-8 encoding.
    assert_eq!(string(br#""\u{D800}""#), b"\xed\xa0\x80");
    assert_eq!(string(br#""\u{110000}""#), b"\xf4\x90\x80\x80");
    assert_eq!(string(br#""\u{3FFFFFF}""#), b"\xfb\xbf\xbf\xbf\xbf");
    assert_eq!(string(br#""\u{7FFFFFFF}""#), b"\xfd\xbf\xbf\xbf\xbf\xbf");
    // An escaped line break is a "\n" in the string.
    assert_eq!(string(b"\"a\\\nb\\\r\nc\\\rd\""), b"a\nb\nc\nd");
    // \z skips the following white space, including line breaks.
    assert_eq!(string(b"\"a\\z  \n\t\x0b\x0c\r\n  b\\z\""), b"ab");
}

#[test]
fn long_strings() {
    assert_eq!(string(b"[[abc]]"), b"abc");
    assert_eq!(string(b"[==[a]]b]=]c]==]"), b"a]]b]=]c");
    assert_eq!(string(b"[[\\n\"']]"), b"\\n\"'");
    // A first line break is skipped, others become "\n".
    assert_eq!(string(b"[[\nx\r\ny\n\rz\r]]"), b"x\ny\nz\n");
    assert_eq!(string(b"[=[\r\n\r\n]=]"), b"\n");
    assert_eq!(string(b"[[]]"), b"");
    assert_eq!(
        tokens(b"[ [=[x]=] ["),
        vec![
            Token::LBracket,
            Token::String(b"x".to_vec()),
            Token::LBracket
        ]
    );
}

#[test]
fn comments() {
    assert_eq!(tokens(b"-- comment"), vec![]);
    assert_eq!(tokens(b"a -- comment\nb"), vec![name("a"), name("b")]);
    assert_eq!(
        tokens(b"a --[[ long\ncomment ]] b"),
        vec![name("a"), name("b")]
    );
    assert_eq!(
        tokens(b"a --[==[ ]] ]=] \n ]==] b"),
        vec![name("a"), name("b")]
    );
    // `--[` without a valid long bracket starts a short comment.
    assert_eq!(
        tokens(b"a --[= x\nb --[x\nc"),
        vec![name("a"), name("b"), name("c")]
    );
    assert_eq!(
        tokens(b"a - - b"),
        vec![name("a"), Token::Minus, Token::Minus, name("b")]
    );
}

#[test]
fn line_numbers() {
    let mut lexer = Lexer::new(b"a\nb\rc\r\nd\n\re\n\nf\r\rg", b"=t");
    let mut lines = Vec::new();
    while let Token::Name(_) = lexer.next_token().unwrap() {
        lines.push(lexer.line());
    }
    assert_eq!(lines, [1, 2, 3, 4, 5, 7, 9]);

    // Line breaks inside strings and comments count too.
    let mut lexer = Lexer::new(b"[[\na\nb]] --[[\n\n]] '\\\n' \"\\z\n\n\" x", b"=t");
    for expected in [3, 6, 8] {
        lexer.next_token().unwrap();
        assert_eq!(lexer.line(), expected);
    }
    assert_eq!(lexer.next_token(), Ok(name("x")));
    assert_eq!(lexer.line(), 8);
}

#[test]
fn eof_repeats() {
    let mut lexer = Lexer::new(b"x", b"=t");
    assert_eq!(lexer.next_token(), Ok(name("x")));
    assert_eq!(lexer.next_token(), Ok(Token::Eof));
    assert_eq!(lexer.next_token(), Ok(Token::Eof));
}

#[test]
fn string_errors() {
    // Messages checked against the reference lua 5.5.1 (`load(src, "=t")`).
    for (src, msg) in [
        (&b"return \"abc"[..], "t:1: unfinished string near <eof>"),
        (
            b"return \"abc\ndef\"",
            "t:1: unfinished string near '\"abc'",
        ),
        (
            b"return \"abc\rdef\"",
            "t:1: unfinished string near '\"abc'",
        ),
        (b"return 'abc", "t:1: unfinished string near <eof>"),
        (b"return \"\\", "t:1: unfinished string near <eof>"),
        (
            b"return \"a\\qb\"",
            "t:1: invalid escape sequence near '\"a\\q'",
        ),
        (
            b"return \"\\xZZ\"",
            "t:1: hexadecimal digit expected near '\"\\xZ'",
        ),
        (
            b"return \"\\x5\"",
            "t:1: hexadecimal digit expected near '\"\\x5\"'",
        ),
        (
            b"return \"\\x",
            "t:1: hexadecimal digit expected near '\"\\x'",
        ),
        (
            b"return \"\\u{110000000}\"",
            "t:1: UTF-8 value too large near '\"\\u{110000000'",
        ),
        (
            b"return \"\\u{7FFFFFFF}\" .. \"\\u{800000000}\"",
            "t:1: UTF-8 value too large near '\"\\u{80000000'",
        ),
        (b"return \"\\u123\"", "t:1: missing '{' near '\"\\u1'"),
        (b"return \"\\u{12\"", "t:1: missing '}' near '\"\\u{12\"'"),
        (b"return \"\\u{12", "t:1: missing '}' near '\"\\u{12'"),
        (
            b"return \"\\u{}\"",
            "t:1: hexadecimal digit expected near '\"\\u{}'",
        ),
        (
            b"return \"\\256\"",
            "t:1: decimal escape too large near '\"\\256\"'",
        ),
        (
            b"return \"\\999\"",
            "t:1: decimal escape too large near '\"\\999\"'",
        ),
        // The text ends at a NUL byte, as in the reference.
        (
            b"return \"a\0b\\q\"",
            "t:1: invalid escape sequence near '\"a'",
        ),
        (
            b"x = \"a\\z  \n\n  b\nreturn \"",
            "t:3: unfinished string near '\"ab'",
        ),
    ] {
        assert_eq!(error(src), msg, "{:?}", String::from_utf8_lossy(src));
    }
}

#[test]
fn long_bracket_errors() {
    for (src, msg) in [
        (
            &b"return [==[abc"[..],
            "t:1: unfinished long string (starting at line 1) near <eof>",
        ),
        (
            b"x = 1\nreturn [[abc\n\ndef",
            "t:4: unfinished long string (starting at line 2) near <eof>",
        ),
        (
            b"--[[ abc",
            "t:1: unfinished long comment (starting at line 1) near <eof>",
        ),
        (
            b"--[==[ abc\n]] ]=]",
            "t:2: unfinished long comment (starting at line 1) near <eof>",
        ),
        (
            b"return [=abc",
            "t:1: invalid long string delimiter near '[='",
        ),
        (
            b"return [==",
            "t:1: invalid long string delimiter near '[=='",
        ),
    ] {
        assert_eq!(error(src), msg, "{:?}", String::from_utf8_lossy(src));
    }
}

#[test]
fn number_errors() {
    for (src, msg) in [
        (&b"return 3x"[..], "t:1: malformed number near '3x'"),
        (b"return 0x", "t:1: malformed number near '0x'"),
        (b"return 1e", "t:1: malformed number near '1e'"),
        (b"return 1e+", "t:1: malformed number near '1e+'"),
        (b"return 1..2", "t:1: malformed number near '1..2'"),
        (b"return 0xep-", "t:1: malformed number near '0xep-'"),
        (b"return 3.4.5", "t:1: malformed number near '3.4.5'"),
        (b"return 0x1p", "t:1: malformed number near '0x1p'"),
        (b"return 08z", "t:1: malformed number near '08z'"),
        (b"return .5a", "t:1: malformed number near '.5a'"),
    ] {
        assert_eq!(error(src), msg, "{:?}", String::from_utf8_lossy(src));
    }
}

#[test]
fn error_line_numbers() {
    for (src, msg) in [
        (
            &b"x = 1\n\r\nreturn \"a"[..],
            "t:3: unfinished string near <eof>",
        ),
        (
            b"x = 1\r\n\rreturn \"a",
            "t:3: unfinished string near <eof>",
        ),
        (
            b"x = 1\r\r\n\nreturn \"a",
            "t:4: unfinished string near <eof>",
        ),
        (
            b"x = 1\n\n\r\rreturn \"a",
            "t:4: unfinished string near <eof>",
        ),
        (
            b"x = \"a\\\nb\"\nreturn \"",
            "t:3: unfinished string near <eof>",
        ),
        (
            b"x = [[\n\n]]\nreturn \"",
            "t:4: unfinished string near <eof>",
        ),
        (
            b"x = 1 -- comment\nreturn \"",
            "t:2: unfinished string near <eof>",
        ),
    ] {
        assert_eq!(error(src), msg, "{:?}", String::from_utf8_lossy(src));
    }
}

#[test]
fn too_many_lines() {
    let mut lexer = Lexer::new(b"\n\nx", b"=t");
    lexer.line = MAX_LINES - 1;
    let err = lexer.next_token().unwrap_err();
    assert_eq!(err.message(), b"t:2147483647: chunk has too many lines");
    assert_eq!(err.line(), MAX_LINES);
}

#[test]
fn chunk_names_in_errors() {
    let err = Lexer::new(b"\"", b"@dir/file.lua")
        .next_token()
        .unwrap_err();
    assert_eq!(
        err.message(),
        b"dir/file.lua:1: unfinished string near <eof>"
    );
    let mut lexer = Lexer::new(b"x = \"", b"x = \"");
    lexer.next_token().unwrap();
    lexer.next_token().unwrap();
    let err = lexer.next_token().unwrap_err();
    assert_eq!(
        err.message(),
        b"[string \"x = \"\"]:1: unfinished string near <eof>"
    );
    assert_eq!(
        alloc::format!("{err}"),
        "[string \"x = \"\"]:1: unfinished string near <eof>"
    );
}

#[test]
fn syntax_errors_for_the_parser() {
    let mut lexer = Lexer::new(b"x 'a\\tb' 1.50 + @ \x01", b"=t");
    let mut near = Vec::new();
    loop {
        let token = lexer.next_token().unwrap();
        near.push(String::from_utf8(lexer.near(&token)).unwrap());
        if token == Token::Eof {
            break;
        }
    }
    assert_eq!(
        near,
        [
            "'x'", "''a\tb''", "'1.50'", "'+'", "'@'", "'<\\1>'", "<eof>"
        ]
    );

    let mut lexer = Lexer::new(b"\n  local", b"=t");
    let token = lexer.next_token().unwrap();
    let err = lexer.syntax_error(b"unexpected symbol", Some(&token));
    assert_eq!(err.message(), b"t:2: unexpected symbol near 'local'");
    let err = lexer.syntax_error(b"some message", None);
    assert_eq!(err.message(), b"t:2: some message");
}

#[test]
fn describe_token_kinds() {
    assert_eq!(Token::Name(Vec::new()).describe(), b"<name>");
    assert_eq!(Token::String(Vec::new()).describe(), b"<string>");
    assert_eq!(Token::Int(0).describe(), b"<integer>");
    assert_eq!(Token::Float(0.0).describe(), b"<number>");
    assert_eq!(Token::Eof.describe(), b"<eof>");
    assert_eq!(Token::Global.describe(), b"'global'");
    assert_eq!(Token::DbColon.describe(), b"'::'");
    assert_eq!(Token::Other(0x7f).describe(), b"'<\\127>'");
}

#[test]
fn spelling_of_fixed_tokens() {
    assert_eq!(Token::False.spelling(), Some("false"));
    assert_eq!(Token::Goto.spelling(), Some("goto"));
    assert_eq!(Token::Nil.spelling(), Some("nil"));
    assert_eq!(Token::True.spelling(), Some("true"));
    assert_eq!(Token::LBracket.spelling(), Some("["));
    assert_eq!(Token::RBracket.spelling(), Some("]"));
    // Tokens that carry no fixed spelling.
    for token in [
        Token::Other(b'@'),
        Token::Eof,
        Token::Float(1.0),
        Token::Int(1),
        Token::Name(Vec::new()),
        Token::String(Vec::new()),
    ] {
        assert_eq!(token.spelling(), None, "{token:?}");
    }
}

#[test]
fn token_text_and_invalid_utf8_display() {
    let mut lexer = Lexer::new(b"x 1.50 's'", b"=t");
    assert_eq!(lexer.token_text(), b"");
    lexer.next_token().unwrap();
    assert_eq!(lexer.token_text(), b"x");
    lexer.next_token().unwrap();
    assert_eq!(lexer.token_text(), b"1.50");
    lexer.next_token().unwrap();
    assert_eq!(lexer.token_text(), b"'s'");

    // `Display` replaces invalid UTF-8 in the message with U+FFFD.
    let err = SyntaxError::new(b"t", 2, b"bad \xff", None);
    assert_eq!(alloc::format!("{err}"), "t:2: bad \u{FFFD}");
}
