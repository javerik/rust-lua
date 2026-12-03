//! Tests for the parser core and the printer (#26): token handling, error
//! helpers, the depth guard, the entry point, and printer output for
//! hand-built trees.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::*;
use crate::lex::{Lexer, Token};
use crate::parse::ast::*;

fn tok_name(s: &str) -> Token {
    Token::Name(s.as_bytes().to_vec())
}

// ---------------------------------------------------------------------------
// Token handling

#[test]
fn next_tracks_lastline() {
    let mut p = parser("a\nb\n\nc");
    assert_eq!(p.token, tok_name("a"));
    p.next().unwrap();
    assert_eq!(p.token, tok_name("b"));
    assert_eq!(p.lastline, 1, "line of 'a'");
    p.next().unwrap();
    assert_eq!(p.token, tok_name("c"));
    assert_eq!(p.lastline, 2, "line of 'b'");
    p.next().unwrap();
    assert_eq!(p.token, Token::Eof);
    assert_eq!(p.lastline, 4, "line of 'c'");
}

#[test]
fn lookahead_keeps_current_token() {
    let mut p = parser("a b c");
    assert_eq!(p.lookahead().unwrap(), &tok_name("b"));
    assert_eq!(p.token, tok_name("a"));
    p.next().unwrap();
    assert_eq!(p.token, tok_name("b"));
    assert!(p.ahead.is_none());
    p.next().unwrap();
    assert_eq!(p.token, tok_name("c"));
}

#[test]
fn lookahead_moves_line_and_near_text() {
    // As in the reference, an error after a look-ahead is reported at the
    // look-ahead token's line, and `near` shows the text last lexed.
    let mut p = parser("a\n's'");
    p.lookahead().unwrap();
    assert_eq!(message(&p.syntax_error(b"msg")), "t:2: msg near ''s''");
    // Consuming the current token after a look-ahead records the lexer's
    // line, which is already the look-ahead token's line.
    p.next().unwrap();
    assert_eq!(p.lastline, 2);
}

#[test]
fn test_next_skips_only_a_match() {
    let mut p = parser("( )");
    assert!(!p.test_next(&Token::RParen).unwrap());
    assert_eq!(p.token, Token::LParen);
    assert!(p.test_next(&Token::LParen).unwrap());
    assert_eq!(p.token, Token::RParen);
}

#[test]
fn token_kinds_ignore_data() {
    let p = parser("x");
    assert!(p.is(&Token::Name(Vec::new())));
    assert!(!p.is(&Token::String(b"x".to_vec())));
    let p = parser("5");
    assert!(p.is(&Token::Int(0)));
    assert!(!p.is(&Token::Float(5.0)));
    let p = parser("@");
    assert!(p.is(&Token::Other(b'@')));
    assert!(!p.is(&Token::Other(b'$')));
}

#[test]
fn check_and_check_next() {
    let mut p = parser("= x");
    p.check(&Token::Assign).unwrap();
    assert_eq!(p.token, Token::Assign);
    p.check_next(&Token::Assign).unwrap();
    assert_eq!(p.token, tok_name("x"));
    let err = p.check(&Token::Assign).unwrap_err();
    assert_eq!(message(&err), "t:1: '=' expected near 'x'");
    assert_eq!(err.line(), 1);
}

#[test]
fn error_expected_near_eof() {
    let p = parser("");
    assert_eq!(
        message(&p.check(&Token::End).unwrap_err()),
        "t:1: 'end' expected near <eof>"
    );
}

#[test]
fn check_match_skips_closing_token() {
    let mut p = parser(")");
    p.check_match(&Token::RParen, &Token::LParen, 1).unwrap();
    assert_eq!(p.token, Token::Eof);
}

#[test]
fn check_match_on_same_line() {
    let mut p = parser("x");
    assert_eq!(
        message(
            &p.check_match(&Token::RParen, &Token::LParen, 1)
                .unwrap_err()
        ),
        "t:1: ')' expected near 'x'"
    );
}

#[test]
fn check_match_on_other_line() {
    let mut p = parser("\n\nx");
    assert_eq!(
        message(&p.check_match(&Token::End, &Token::Function, 1).unwrap_err()),
        "t:3: 'end' expected (to close 'function' at line 1) near 'x'"
    );
    let mut p = parser("\n");
    assert_eq!(
        message(
            &p.check_match(&Token::RBrace, &Token::LBrace, 1)
                .unwrap_err()
        ),
        "t:2: '}' expected (to close '{' at line 1) near <eof>"
    );
}

#[test]
fn str_checkname_reads_name_and_line() {
    let mut p = parser("\nfoo =");
    let name = p.str_checkname().unwrap();
    assert_eq!(name.name, b"foo");
    assert_eq!(name.line, 2);
    assert_eq!(p.token, Token::Assign);
    assert_eq!(
        message(&p.str_checkname().unwrap_err()),
        "t:2: <name> expected near '='"
    );
}

#[test]
fn sem_error_uses_last_line_without_near() {
    let mut p = parser("a\nb");
    p.next().unwrap();
    let err = p.sem_error(b"unknown attribute 'x'");
    assert_eq!(message(&err), "t:1: unknown attribute 'x'");
    assert_eq!(err.line(), 1);
}

#[test]
fn depth_guard_fails_at_200_levels() {
    let mut p = parser("");
    for _ in 0..199 {
        p.enter_level().unwrap();
    }
    p.leave_level();
    p.enter_level().unwrap();
    let err = p.enter_level().unwrap_err();
    assert_eq!(message(&err), "C stack overflow");
}

// ---------------------------------------------------------------------------
// Entry point

#[test]
fn empty_chunk() {
    assert_eq!(parse_ok(""), "end @1\n");
    assert_eq!(parse_ok("-- comment\n--[[ long\ncomment ]]"), "end @1\n");
}

#[test]
fn chunk_must_end_at_eof() {
    assert_eq!(parse_err("end"), "t:1: <eof> expected near 'end'");
    assert_eq!(parse_err("\nuntil"), "t:2: <eof> expected near 'until'");
    assert_eq!(parse_err("else"), "t:1: <eof> expected near 'else'");
}

#[test]
fn lexer_errors_pass_through() {
    assert_eq!(parse_err("\"abc"), "t:1: unfinished string near <eof>");
}

// ---------------------------------------------------------------------------
// AST helpers

#[test]
fn effective_attribute() {
    let plain = attrib_name("a", 1, None);
    let close = attrib_name("b", 1, Some(Attrib::Close));
    assert_eq!(plain.effective(None), None);
    assert_eq!(plain.effective(Some(Attrib::Const)), Some(Attrib::Const));
    assert_eq!(close.effective(Some(Attrib::Const)), Some(Attrib::Close));
}

#[test]
fn operator_symbols_match_tokens() {
    use BinOp::*;
    let binops = [
        (Add, Token::Plus),
        (Sub, Token::Minus),
        (Mul, Token::Star),
        (Mod, Token::Percent),
        (Pow, Token::Caret),
        (Div, Token::Slash),
        (IDiv, Token::IDiv),
        (BAnd, Token::Amp),
        (BOr, Token::Pipe),
        (BXor, Token::Tilde),
        (Shl, Token::Shl),
        (Shr, Token::Shr),
        (Concat, Token::Concat),
        (Eq, Token::Eq),
        (Lt, Token::Lt),
        (Le, Token::Le),
        (Ne, Token::Ne),
        (Gt, Token::Gt),
        (Ge, Token::Ge),
        (And, Token::And),
        (Or, Token::Or),
    ];
    for (op, token) in binops {
        assert_eq!(Some(op.symbol()), token.spelling(), "{op:?}");
    }
    let unops = [
        (UnOp::Minus, Token::Minus),
        (UnOp::BNot, Token::Tilde),
        (UnOp::Not, Token::Not),
        (UnOp::Len, Token::Hash),
    ];
    for (op, token) in unops {
        assert_eq!(Some(op.symbol()), token.spelling(), "{op:?}");
    }
}

#[test]
fn statement_lines() {
    assert_eq!(Stat::Break { line: 7 }.line(), 7);
    let stat = Stat::Goto {
        name: nm("x", 3),
        line: 2,
    };
    assert_eq!(stat.line(), 2);
}

#[test]
fn every_statement_kind_reports_its_line() {
    // One statement of every kind, one per line, in this order.
    let src = "f()\n\
               a = 1\n\
               do end\n\
               while x do break end\n\
               repeat until x\n\
               if x then end\n\
               for i = 1, 2 do end\n\
               for k in next, t do end\n\
               function a:b() end\n\
               local function lf() end\n\
               local x\n\
               global y\n\
               global function gf() end\n\
               ::lab::\n\
               goto lab\n";
    let block = crate::parse::parse(Lexer::new(src.as_bytes(), b"=t")).unwrap();
    let lines: Vec<u32> = block.stats.iter().map(Stat::line).collect();
    assert_eq!(lines, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    // `break` is a statement of the loop body, not of the chunk.
    let Stat::While { block, .. } = &block.stats[3] else {
        panic!("expected a while statement");
    };
    assert_eq!(block.stats[0].line(), 4);
}

// ---------------------------------------------------------------------------
// Printer

fn nm(s: &str, line: u32) -> Name {
    Name {
        name: s.as_bytes().to_vec(),
        line,
    }
}

fn var(s: &str, line: u32) -> Expr {
    Expr::Name(nm(s, line))
}

fn int(value: i64, line: u32) -> Expr {
    Expr::Int { value, line }
}

/// A name with an attribute, ending on the name's line.
fn attrib_name(s: &str, line: u32, attrib: Option<Attrib>) -> AttribName {
    AttribName {
        name: nm(s, line),
        attrib,
        end_line: line,
    }
}

/// An expression list whose commas are on `line`.
fn list(exprs: Vec<Expr>, line: u32) -> ExpList {
    let commas = vec![line; exprs.len().saturating_sub(1)];
    ExpList { exprs, commas }
}

fn stats(stats: Vec<Stat>, end_line: u32) -> Block {
    Block {
        stats,
        ret: None,
        end_line,
    }
}

fn empty(end_line: u32) -> Block {
    stats(vec![], end_line)
}

fn func(
    params: &[&str],
    vararg: Option<VarargParam>,
    is_method: bool,
    block: Block,
    lines: (u32, u32),
) -> Box<FuncBody> {
    Box::new(FuncBody {
        params: params.iter().map(|p| nm(p, lines.0)).collect(),
        vararg,
        is_method,
        block,
        line: lines.0,
        last_line: lines.1,
    })
}

fn call(f: Expr, args: Vec<Expr>, line: u32, end_line: u32) -> Expr {
    Expr::Suffixed {
        primary: Box::new(f),
        suffixes: vec![Suffix::Call {
            args: list(args, line),
            line,
            end_line,
        }],
    }
}

#[test]
fn print_statements() {
    let block = Block {
        stats: vec![
            Stat::Local {
                attrib: Some(Attrib::Const),
                names: vec![
                    attrib_name("a", 1, None),
                    AttribName {
                        name: nm("b", 1),
                        attrib: Some(Attrib::Close),
                        end_line: 2,
                    },
                ],
                values: list(vec![int(1, 2)], 2),
                line: 1,
            },
            Stat::Local {
                attrib: None,
                names: vec![attrib_name("c", 2, None)],
                values: ExpList::default(),
                line: 2,
            },
            Stat::LocalFunction {
                name: nm("f", 2),
                body: func(
                    &["x"],
                    Some(VarargParam::Anonymous { line: 3 }),
                    false,
                    Block {
                        stats: vec![],
                        ret: Some(Return {
                            values: list(
                                vec![Expr::Vararg {
                                    line: 3,
                                    code_line: 2,
                                }],
                                3,
                            ),
                            line: 3,
                        }),
                        end_line: 3,
                    },
                    (2, 4),
                ),
                line: 2,
            },
            Stat::Function {
                name: FuncName {
                    path: vec![nm("a", 5), nm("b", 5)],
                    method: Some(nm("c", 5)),
                },
                body: func(&["y"], None, true, empty(5), (5, 5)),
                line: 5,
            },
            Stat::Global {
                attrib: Some(Attrib::Const),
                decl: GlobalDecl::All,
                line: 6,
            },
            Stat::Global {
                attrib: None,
                decl: GlobalDecl::Names {
                    names: vec![
                        attrib_name("g", 6, None),
                        attrib_name("h", 6, Some(Attrib::Const)),
                    ],
                    values: list(vec![int(2, 7)], 7),
                    assign_line: 6,
                    values_line: 7,
                },
                line: 6,
            },
            Stat::Global {
                attrib: None,
                decl: GlobalDecl::Names {
                    names: vec![attrib_name("k", 8, None)],
                    values: ExpList::default(),
                    assign_line: 0,
                    values_line: 0,
                },
                line: 8,
            },
            Stat::GlobalFunction {
                name: nm("gf", 9),
                body: func(
                    &[],
                    Some(VarargParam::Named(nm("t", 9))),
                    false,
                    empty(9),
                    (9, 9),
                ),
                line: 9,
            },
            Stat::Assign {
                targets: vec![
                    var("x", 10),
                    Expr::Suffixed {
                        primary: Box::new(var("t", 10)),
                        suffixes: vec![
                            Suffix::Field(nm("k", 10)),
                            Suffix::Index {
                                key: int(1, 10),
                                end_line: 10,
                            },
                        ],
                    },
                ],
                values: ExpList {
                    exprs: vec![int(1, 10), int(2, 11)],
                    commas: vec![11],
                },
                line: 10,
            },
            Stat::Call {
                call: call(
                    var("print", 11),
                    vec![Expr::String {
                        value: b"hi".to_vec(),
                        line: 11,
                    }],
                    11,
                    11,
                ),
                line: 11,
            },
            Stat::Do {
                block: stats(
                    vec![Stat::Goto {
                        name: nm("done", 12),
                        line: 12,
                    }],
                    12,
                ),
                line: 12,
            },
            Stat::While {
                cond: Expr::True { line: 13 },
                block: stats(vec![Stat::Break { line: 13 }], 13),
                line: 13,
            },
            Stat::Repeat {
                block: stats(vec![Stat::Break { line: 14 }], 14),
                cond: Expr::False { line: 14 },
                line: 14,
            },
            Stat::If {
                clauses: vec![
                    IfClause {
                        cond: var("a", 15),
                        block: stats(
                            vec![Stat::Goto {
                                name: nm("skip", 15),
                                line: 15,
                            }],
                            15,
                        ),
                    },
                    IfClause {
                        cond: var("b", 16),
                        block: empty(16),
                    },
                ],
                else_block: Some(stats(
                    vec![Stat::Label {
                        name: nm("skip", 17),
                        end_line: 17,
                        line: 17,
                    }],
                    17,
                )),
                line: 15,
            },
            Stat::NumericFor {
                var: nm("i", 18),
                start: int(1, 18),
                limit: int(10, 18),
                step: Some(int(2, 18)),
                do_line: 18,
                block: empty(18),
                line: 18,
            },
            Stat::NumericFor {
                var: nm("j", 19),
                start: int(1, 19),
                limit: int(3, 19),
                step: None,
                do_line: 20,
                block: empty(20),
                line: 19,
            },
            Stat::GenericFor {
                names: vec![nm("k", 20), nm("v", 20)],
                exprs: list(vec![call(var("pairs", 21), vec![var("t", 21)], 21, 21)], 21),
                exprs_line: 21,
                do_line: 21,
                block: empty(21),
                end_line: 22,
                line: 20,
            },
            Stat::Label {
                name: nm("done", 22),
                end_line: 23,
                line: 22,
            },
        ],
        ret: Some(Return {
            values: ExpList::default(),
            line: 23,
        }),
        end_line: 23,
    };
    let expected = "\
local @1 <const> a @1, b <close> @2
  =
    int 1 @2
local @2 c @2
local function @2 f
  function @2..4 (x, ... @3)
    return @3
      ... @3 code @2
    end @3
function @5 a.b:c
  function @5..5 (self, y)
    end @5
global @6 <const> *
global @6 g @6, h <const> @6
  = @6 values @7
    int 2 @7
global @8 k @8
global function @9 gf
  function @9..9 (...t @9)
    end @9
assign @10
  name x @10
  suffixed
    name t @10
    .k
    [] end @10
      int 1 @10
  =
    int 1 @10
    , @11
    int 2 @11
call @11
  suffixed
    name print @11
    call @11 end @11
      string \"hi\" @11
do @12
  goto @12 done
  end @12
while @13
  true @13
  do
    break @13
    end @13
repeat @14
  break @14
  end @14
  until
    false @14
if @15
  name a @15
  then
    goto @15 skip
    end @15
  elseif
  name b @16
  then
    end @16
  else
    label @17 skip end @17
    end @17
for @18 i =
  int 1 @18
  int 10 @18
  int 2 @18
  do @18
    end @18
for @19 j =
  int 1 @19
  int 3 @19
  do @20
    end @20
for @20 k, v in @21 end @22
  suffixed
    name pairs @21
    call @21 end @21
      name t @21
  do @21
    end @21
label @22 done end @23
return @23
end @23
";
    assert_eq!(print(&block), expected);
}

#[test]
fn print_expressions() {
    let block = Block {
        stats: vec![],
        ret: Some(Return {
            values: list(
                vec![
                    Expr::Nil { line: 1 },
                    Expr::True { line: 1 },
                    Expr::False { line: 1 },
                    int(42, 1),
                    Expr::Float {
                        value: 1.5,
                        line: 1,
                    },
                    Expr::Float {
                        value: 1e100,
                        line: 2,
                    },
                    Expr::Vararg {
                        line: 2,
                        code_line: 1,
                    },
                    Expr::Function(func(&[], None, false, empty(2), (1, 2))),
                    Expr::Table(Box::new(Table {
                        fields: vec![
                            Field::Positional(int(1, 3)),
                            Field::Named {
                                name: nm("x", 3),
                                value: int(2, 3),
                                assign_line: 3,
                            },
                            Field::Bracketed {
                                key: Expr::String {
                                    value: b"k".to_vec(),
                                    line: 3,
                                },
                                value: Expr::True { line: 4 },
                                assign_line: 4,
                            },
                        ],
                        seps: vec![3, 3, 4],
                        line: 3,
                        code_line: 2,
                        end_line: 4,
                    })),
                    Expr::Paren {
                        expr: Box::new(call(var("f", 4), vec![], 4, 4)),
                        end_line: 5,
                    },
                    Expr::Suffixed {
                        primary: Box::new(Expr::Paren {
                            expr: Box::new(var("a", 5)),
                            end_line: 5,
                        }),
                        suffixes: vec![
                            Suffix::Method {
                                name: nm("m", 5),
                                args: list(
                                    vec![
                                        int(1, 5),
                                        Expr::Table(Box::new(Table {
                                            fields: vec![],
                                            seps: vec![],
                                            line: 5,
                                            code_line: 5,
                                            end_line: 5,
                                        })),
                                    ],
                                    5,
                                ),
                                line: 5,
                                end_line: 6,
                            },
                            Suffix::Index {
                                key: var("k", 6),
                                end_line: 6,
                            },
                            Suffix::Field(nm("z", 6)),
                        ],
                    },
                    Expr::Unary {
                        op: UnOp::Minus,
                        operand: Box::new(Expr::Unary {
                            op: UnOp::Not,
                            operand: Box::new(var("x", 6)),
                            line: 6,
                        }),
                        line: 6,
                    },
                    Expr::Unary {
                        op: UnOp::BNot,
                        operand: Box::new(Expr::Unary {
                            op: UnOp::Len,
                            operand: Box::new(var("y", 6)),
                            line: 6,
                        }),
                        line: 6,
                    },
                    Expr::Binary {
                        first: Box::new(var("a", 7)),
                        rest: vec![
                            (BinOp::Add, 7, var("b", 7)),
                            (
                                BinOp::Sub,
                                8,
                                Expr::Binary {
                                    first: Box::new(var("c", 8)),
                                    rest: vec![(BinOp::Pow, 8, var("d", 8))],
                                },
                            ),
                        ],
                    },
                ],
                1,
            ),
            line: 1,
        }),
        end_line: 8,
    };
    let expected = "\
return @1
  nil @1
  , @1
  true @1
  , @1
  false @1
  , @1
  int 42 @1
  , @1
  float 1.5 @1
  , @1
  float 1e100 @2
  , @1
  ... @2 code @1
  , @1
  function @1..2 ()
    end @2
  , @1
  table @3 code @2 end @4
    int 1 @3
    sep @3
    field x = @3
      int 2 @3
    sep @3
    field [] = @4
      string \"k\" @3
      true @4
    sep @4
  , @1
  paren end @5
    suffixed
      name f @4
      call @4 end @4
  , @1
  suffixed
    paren end @5
      name a @5
    :m call @5 end @6
      int 1 @5
      , @5
      table @5 code @5 end @5
    [] end @6
      name k @6
    .z
  , @1
  unary - @6
    unary not @6
      name x @6
  , @1
  unary ~ @6
    unary # @6
      name y @6
  , @1
  binary
    name a @7
    + @7
      name b @7
    - @8
      binary
        name c @8
        ^ @8
          name d @8
end @8
";
    assert_eq!(print(&block), expected);
}

#[test]
fn print_escapes_bytes() {
    let block = Block {
        stats: vec![],
        ret: Some(Return {
            values: list(
                vec![
                    Expr::String {
                        value: b"a\"b\\c\n\r\t\x00\x7f\xff~ ".to_vec(),
                        line: 1,
                    },
                    Expr::String {
                        value: Vec::new(),
                        line: 1,
                    },
                ],
                1,
            ),
            line: 1,
        }),
        end_line: 1,
    };
    assert_eq!(
        print(&block),
        "return @1\n  string \"a\\\"b\\\\c\\n\\r\\t\\x00\\x7f\\xff~ \" @1\n  , @1\n  \
         string \"\" @1\nend @1\n"
    );
}

#[test]
fn print_floats() {
    let floats = [
        0.0,
        -0.0,
        3.0,
        0.1,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let block = Block {
        stats: vec![],
        ret: Some(Return {
            values: ExpList {
                exprs: floats
                    .iter()
                    .map(|&value| Expr::Float { value, line: 1 })
                    .collect(),
                commas: Vec::new(),
            },
            line: 1,
        }),
        end_line: 1,
    };
    assert_eq!(
        print(&block),
        "return @1\n  float 0.0 @1\n  float -0.0 @1\n  float 3.0 @1\n  float 0.1 @1\n  \
         float inf @1\n  float -inf @1\n  float NaN @1\nend @1\n"
    );
}
