use super::{Class, Class::*, highlight};

/// The highlighted tokens of `source` as `(text, class)` pairs.
fn tokens(source: &str) -> Vec<(&str, Class)> {
    highlight(source)
        .into_iter()
        .map(|(range, class)| (&source[range], class))
        .collect()
}

/// Asserts that `source` is a single token of class `class`.
fn assert_one(source: &str, class: Class) {
    assert_eq!(tokens(source), [(source, class)], "{source:?}");
}

/// Checks the guarantees of [`highlight`] on `source`: the ranges are
/// non-empty, sorted, disjoint, inside the source and on char boundaries, and
/// only whitespace is left uncovered.
fn check_ranges(source: &str) {
    let mut covered = 0;
    for (range, class) in highlight(source) {
        assert!(
            covered <= range.start && range.start < range.end && range.end <= source.len(),
            "{source:?}: {range:?} ({class:?}) after {covered}"
        );
        assert!(
            source.is_char_boundary(range.start) && source.is_char_boundary(range.end),
            "{source:?}: {range:?} ({class:?}) splits a character"
        );
        let gap = &source.as_bytes()[covered..range.start];
        assert!(
            gap.iter().all(|&c| super::is_space(c)),
            "{source:?}: {gap:?} before {range:?} is not covered"
        );
        covered = range.end;
    }
    let tail = &source.as_bytes()[covered..];
    assert!(
        tail.iter().all(|&c| super::is_space(c)),
        "{source:?}: {tail:?} at the end is not covered"
    );
}

#[test]
fn empty_and_blank_sources_have_no_tokens() {
    assert_eq!(tokens(""), []);
    assert_eq!(tokens(" \t\r\n\x0b\x0c\n\r"), []);
}

#[test]
fn keywords() {
    for word in super::KEYWORDS {
        assert_one(word, Keyword);
    }
    assert_eq!(
        tokens("if x then return end"),
        [
            ("if", Keyword),
            ("x", Identifier),
            ("then", Keyword),
            ("return", Keyword),
            ("end", Keyword),
        ]
    );
    // Case matters, and a keyword inside a longer name is a name.
    for name in ["If", "END", "endx", "_end", "end1", "goto_"] {
        assert_one(name, Identifier);
    }
}

#[test]
fn global_is_a_keyword_where_it_declares() {
    for source in [
        "global x",
        "global x, y = 1, 2",
        "global<const> x",
        "global <close> x",
        "global *",
        "global<const> *",
        "global function f() end",
        "global global",
        "global --[[ comment ]] x",
    ] {
        assert_eq!(tokens(source)[0], ("global", Keyword), "{source:?}");
    }
    for source in [
        "global",
        "global = 1",
        "local global = 1",
        "print(global)",
        "global.x = 1",
        "global(1)",
        "global end",
        "global 'x'",
    ] {
        let found = tokens(source);
        let global = found.iter().find(|t| t.0 == "global").unwrap();
        assert_eq!(global.1, Identifier, "{source:?}");
    }
}

#[test]
fn standard_globals() {
    for name in super::STD_GLOBALS {
        assert_one(name, StdGlobal);
    }
    assert_eq!(
        tokens("print(string.format('%d', #arg))"),
        [
            ("print", StdGlobal),
            ("(", Operator),
            ("string", StdGlobal),
            (".", Operator),
            ("format", Identifier),
            ("(", Operator),
            ("'%d'", String),
            (",", Operator),
            ("#", Operator),
            ("arg", Identifier),
            (")", Operator),
            (")", Operator),
        ]
    );
}

#[test]
fn fields_and_methods_are_not_standard_globals() {
    assert_eq!(
        tokens("t.print, obj:type(), t . --[[c]] next"),
        [
            ("t", Identifier),
            (".", Operator),
            ("print", Identifier),
            (",", Operator),
            ("obj", Identifier),
            (":", Operator),
            ("type", Identifier),
            ("(", Operator),
            (")", Operator),
            (",", Operator),
            ("t", Identifier),
            (".", Operator),
            ("--[[c]]", Comment),
            ("next", Identifier),
        ]
    );
    // Only a single `.` or `:` selects a field.
    assert_eq!(
        tokens("s..print ::pairs::"),
        [
            ("s", Identifier),
            ("..", Operator),
            ("print", StdGlobal),
            ("::", Operator),
            ("pairs", StdGlobal),
            ("::", Operator),
        ]
    );
}

#[test]
fn identifiers() {
    for name in [
        "x",
        "_",
        "_ENV",
        "self",
        "camelCase",
        "snake_case_2",
        "arg",
        "Print",
    ] {
        assert_one(name, Identifier);
    }
    assert_eq!(
        tokens("a1.b2"),
        [("a1", Identifier), (".", Operator), ("b2", Identifier)]
    );
}

#[test]
fn short_strings() {
    for source in [
        r#""""#,
        "''",
        r#""hello""#,
        r#""it's""#,
        r#""a 'quoted' word""#,
        r#"'a "quoted" word'"#,
        r#""escaped \" quote""#,
        r#"'escaped \' quote'"#,
        r#""\\""#,
        r#""\a\b\f\n\r\t\v\x41\65\u{20AC}""#,
        // A `\` before a line break continues the string on the next line,
        // whatever the line break.
        "\"one\\\ntwo\"",
        "\"one\\\r\ntwo\"",
        "\"one\\\n\rtwo\"",
        "\"one\\\rtwo\"",
        // `\z` skips the whitespace after it, line breaks included.
        "\"one\\z  \n\r\n   two\"",
        "'naïve, €, 😀'",
        // Escapes are not checked: the reference rejects these, but they
        // stay part of the string.
        r#""\q\x\u{zz}\999""#,
    ] {
        assert_one(source, String);
    }
    assert_eq!(
        tokens("x = \"a\"..'b'"),
        [
            ("x", Identifier),
            ("=", Operator),
            ("\"a\"", String),
            ("..", Operator),
            ("'b'", String),
        ]
    );
}

#[test]
fn unterminated_short_strings_end_at_their_line_break() {
    // At the end of the input, the string runs to the end.
    for source in ["\"", "'abc", "\"abc\\", "\"abc\\\"", "'abc\\z  ", "\"€"] {
        assert_one(source, String);
    }
    // At an unescaped line break (where the reference reports `unfinished
    // string`), it stops and the next line is tokenized normally.
    for line_break in ["\n", "\r", "\r\n", "\n\r"] {
        let source = format!("x = \"abc{line_break}y = 'd'");
        assert_eq!(
            tokens(&source),
            [
                ("x", Identifier),
                ("=", Operator),
                ("\"abc", String),
                ("y", Identifier),
                ("=", Operator),
                ("'d'", String),
            ],
            "{source:?}"
        );
    }
    // Escaped line breaks don't end it.
    assert_eq!(
        tokens("'a\\\nb\nc"),
        [("'a\\\nb", String), ("c", Identifier)]
    );
}

#[test]
fn long_strings() {
    for source in [
        "[[]]",
        "[[hello]]",
        "[[\nfirst line\nsecond line]]",
        "[=[a]]b]=]",
        "[==[ ]] ]=] ]===] ]==]",
        "[[\"quotes\" and 'quotes' and \\ ]]",
        "[[-- not a comment]]",
        "[===[\u{20AC}]===]",
    ] {
        assert_one(source, LongString);
    }
    assert_eq!(
        tokens("s = [==[x]=]]==] .. t"),
        [
            ("s", Identifier),
            ("=", Operator),
            ("[==[x]=]]==]", LongString),
            ("..", Operator),
            ("t", Identifier),
        ]
    );
}

#[test]
fn unterminated_long_strings_run_to_the_end() {
    for source in [
        "[[",
        "[[abc",
        "[[abc\ndef = 1\n",
        "[=[abc]]",
        "[==[abc]=]]",
        "[==[abc]==",
        "[==[abc]",
    ] {
        assert_one(source, LongString);
    }
}

#[test]
fn invalid_long_brackets() {
    // `[` and `=` without the second `[`: `invalid long string delimiter`.
    assert_eq!(tokens("[= x"), [("[=", Error), ("x", Identifier)]);
    assert_eq!(tokens("[=="), [("[==", Error)]);
    assert_eq!(tokens("[==]"), [("[==", Error), ("]", Operator)]);
    // A lone `[` is an operator.
    assert_eq!(
        tokens("t[1]"),
        [
            ("t", Identifier),
            ("[", Operator),
            ("1", Number),
            ("]", Operator),
        ]
    );
    assert_eq!(
        tokens("t[ [[k]] ]"),
        [
            ("t", Identifier),
            ("[", Operator),
            ("[[k]]", LongString),
            ("]", Operator),
        ]
    );
}

#[test]
fn comments() {
    for source in [
        "--",
        "-- a comment",
        "---",
        "--x = 1",
        "--[[]]",
        "--[[ long\ncomment ]]",
        "--[==[ ]] ]=] ]==]",
        // Not a long bracket: a short comment.
        "--[ x",
        "--[= x",
        "--[==",
        "-- ünïcödé 😀",
        "--[[ ünïcödé\n😀 ]]",
    ] {
        assert_one(source, Comment);
    }
    for line_break in ["\n", "\r", "\r\n"] {
        let source = format!("x -- note{line_break}y");
        assert_eq!(
            tokens(&source),
            [("x", Identifier), ("-- note", Comment), ("y", Identifier)],
            "{source:?}"
        );
    }
    assert_eq!(tokens("--[=x\ny"), [("--[=x", Comment), ("y", Identifier)]);
    assert_eq!(
        tokens("a --[[ b\n c ]] d"),
        [
            ("a", Identifier),
            ("--[[ b\n c ]]", Comment),
            ("d", Identifier)
        ]
    );
    assert_eq!(
        tokens("a - -b"),
        [
            ("a", Identifier),
            ("-", Operator),
            ("-", Operator),
            ("b", Identifier),
        ]
    );
}

#[test]
fn unterminated_long_comments_run_to_the_end() {
    for source in [
        "--[[",
        "--[[ abc",
        "--[[ abc\nx = 1\n",
        "--[=[ abc ]] ",
        "--[==[ abc ]=]",
        "--[==[ abc ]==",
    ] {
        assert_one(source, Comment);
    }
}

#[test]
fn numerals() {
    // Every numeral here loads with `lua5.5` (`load('return ' .. n)`).
    for source in [
        "0",
        "3",
        "345",
        "08",
        "0xff",
        "0XBEBADA",
        "0xA",
        "0x7fffffffffffffffff",
        "9223372036854775808",
        "3.0",
        "3.1416",
        "314.16e-2",
        "0.31416E1",
        "34e1",
        "1e+5",
        "5.",
        ".5",
        "1.e5",
        ".5e-3",
        "0x0.1E",
        "0xA23p-4",
        "0X1.921FB54442D18P+1",
        "0x1p4",
        "0x1P+4",
        "0x.8p1",
        "0x1.",
        "0xA.8P-1",
        "0x.1",
    ] {
        assert_one(source, Number);
    }
}

#[test]
fn malformed_numerals_are_errors() {
    // `lua5.5` reports `malformed number near '<numeral>'` for each one.
    for source in [
        "3e", "3e+", "3e-", "1E", "0x", "0X", "0x1p", "0x1p+", "0x.", "0x.p1", "3abc", "1..2",
        "1.2.3", "0x1g", "3f", "08x", "1e5x", "0x1p4p", "1ee", ".5.",
    ] {
        assert_one(source, Error);
    }
    // The numeral stops where `read_numeral` stops, after at most one
    // letter, and the rest is tokenized normally.
    assert_eq!(tokens("3e+xy"), [("3e+x", Error), ("y", Identifier)]);
    assert_eq!(tokens("1xy"), [("1x", Error), ("y", Identifier)]);
}

#[test]
fn numerals_next_to_other_tokens() {
    assert_eq!(
        tokens("-1+2*.5"),
        [
            ("-", Operator),
            ("1", Number),
            ("+", Operator),
            ("2", Number),
            ("*", Operator),
            (".5", Number),
        ]
    );
    assert_eq!(
        tokens("a..1 .. 2"),
        [
            ("a", Identifier),
            ("..", Operator),
            ("1", Number),
            ("..", Operator),
            ("2", Number),
        ]
    );
    assert_eq!(
        tokens("t[1]=0x10;"),
        [
            ("t", Identifier),
            ("[", Operator),
            ("1", Number),
            ("]", Operator),
            ("=", Operator),
            ("0x10", Number),
            (";", Operator),
        ]
    );
}

#[test]
fn operators_and_punctuation() {
    let all = "+ - * / // % ^ # & ~ | << >> == ~= <= >= < > = ( ) { } [ ] :: ; : , . .. ...";
    for operator in all.split(' ') {
        assert_one(operator, Operator);
    }
    // The longest operator wins, as in `llex`.
    assert_eq!(
        tokens("a<=b>>c//d~=e....f"),
        [
            ("a", Identifier),
            ("<=", Operator),
            ("b", Identifier),
            (">>", Operator),
            ("c", Identifier),
            ("//", Operator),
            ("d", Identifier),
            ("~=", Operator),
            ("e", Identifier),
            ("...", Operator),
            (".", Operator),
            ("f", Identifier),
        ]
    );
}

#[test]
fn stray_characters_are_errors() {
    for source in [
        "$", "@", "!", "?", "`", "\\", "\0", "\x01", "\x7f", "é", "€", "😀",
    ] {
        assert_one(source, Error);
    }
    // One error per character, and tokenizing goes on.
    assert_eq!(
        tokens("x = é€ + y!"),
        [
            ("x", Identifier),
            ("=", Operator),
            ("é", Error),
            ("€", Error),
            ("+", Operator),
            ("y", Identifier),
            ("!", Error),
        ]
    );
    // Letters outside ASCII don't start or continue a name.
    assert_eq!(
        tokens("naïve"),
        [("na", Identifier), ("ï", Error), ("ve", Identifier)]
    );
}

/// A program with every kind of token, in valid Lua 5.5.
const PROGRAM: &str = r#"#!not a shebang in a chunk
-- Every kind of token.
global *
local t <const> = { 1, 2.5, 0x10, 0x1p4, 1e3, "two", 'three', [[four]], [==[five]==] }
global<const> VERSION = _VERSION
global function show(...)
  for i = 1, select('#', ...) do
    local v = select(i, ...)
    io.write(tostring(v), i < select('#', ...) and "\t" or "\n")
  end
end
--[[ a long
comment ]]
local s = "esc\"aped\\ \z
           string" .. 'x' .. #t // 2 % 3 ^ 4 & 5 | 6 ~ 7 << 1 >> 1
if s ~= nil and not (1 >= 2) or 3 <= 4 then goto done end
::done:: show(t[1], s:upper(), math.pi, -t[2], ~0)
"#;

#[test]
fn every_prefix_of_a_program_keeps_the_guarantees() {
    // The editor highlights the input after each keystroke.
    for (end, _) in PROGRAM.char_indices() {
        check_ranges(&PROGRAM[..end]);
    }
    check_ranges(PROGRAM);
}

#[test]
fn a_valid_program_has_no_errors() {
    let program = PROGRAM.split_once('\n').unwrap().1;
    let errors: Vec<_> = tokens(program)
        .into_iter()
        .filter(|t| t.1 == Error)
        .collect();
    assert_eq!(errors, []);
}

#[test]
fn token_count_matches_the_library_lexer() {
    // Without the first line, which `load` rejects (`#` and `!`).
    let program = PROGRAM.split_once('\n').unwrap().1;
    let mut lexer = rust_lua::lex::Lexer::new(program.as_bytes(), b"=program");
    let mut count = 0;
    while lexer.next_token().unwrap() != rust_lua::lex::Token::Eof {
        count += 1;
    }
    let ours = highlight(program).iter().filter(|t| t.1 != Comment).count();
    assert_eq!(ours, count);
}

/// A xorshift generator, so the random inputs are the same on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn random_inputs_keep_the_guarantees() {
    // Fragments that open, close or break tokens, so random sequences hit
    // the unterminated and malformed cases.
    const FRAGMENTS: [&str; 46] = [
        "[", "]", "[[", "]]", "[=", "=[", "]=", "=]", "=", "-", "--", "--[", "\"", "'", "\\",
        "\\z", "\n", "\r", " ", "\t", "x", "_", "print", "global", "end", ".", "..", ":", "0", "1",
        "0x", "e", "p", "+", ".5", "f", "<", "*", "$", "\0", "é", "€", "😀", "\u{301}", "~", "/",
    ];
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..20_000 {
        let len = rng.below(24);
        let source: std::string::String = (0..len)
            .map(|_| FRAGMENTS[rng.below(FRAGMENTS.len())])
            .collect();
        check_ranges(&source);
    }
}
