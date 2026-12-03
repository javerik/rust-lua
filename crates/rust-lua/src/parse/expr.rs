//! Expressions and function bodies (`subexpr`, `simpleexp`, `suffixedexp`,
//! `primaryexp`, `funcargs`, `constructor`, `body` and `parlist` in
//! `lparser.c`).

use core::mem;

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::ast::{
    BinOp, Block, ExpList, Expr, Field, FuncBody, Name, Suffix, Table, UnOp, VarargParam,
};
use super::{FuncCtx, Parser};
use crate::lex::{SyntaxError, Token};

/// Priority of unary operators (`UNARY_PRIORITY`).
const UNARY_PRIORITY: u8 = 12;

impl Parser<'_> {
    /// `expr`: a full expression (`subexpr(ls, v, 0)`).
    pub(super) fn expr(&mut self) -> Result<Expr, SyntaxError> {
        self.subexpr(0).map(|(expr, _)| expr)
    }

    /// `explist`: one or more expressions separated by `,`.
    pub(super) fn exprlist(&mut self) -> Result<ExpList, SyntaxError> {
        let mut list = ExpList::single(self.expr()?);
        while self.test_next(&Token::Comma)? {
            list.commas.push(self.lastline);
            list.exprs.push(self.expr()?);
        }
        Ok(list)
    }

    /// `subexpr`: `(simpleexp | unop subexpr) { binop subexpr }`, where each
    /// `binop` has a left priority higher than `limit`. Returns the
    /// expression and the first binary operator it did not consume.
    ///
    /// The operators consumed by this call form a left fold, stored flat in
    /// [`Expr::Binary`]. Operands that bind tighter, and right-associative
    /// chains, come from the recursive call and nest.
    fn subexpr(&mut self, limit: u8) -> Result<(Expr, Option<BinOp>), SyntaxError> {
        self.enter_level()?;
        let first = match unary_op(&self.token) {
            Some(op) => {
                let line = self.lexer.line();
                self.next()?; // skip the operator
                let (operand, _) = self.subexpr(UNARY_PRIORITY)?;
                Expr::Unary {
                    op,
                    operand: Box::new(operand),
                    line,
                }
            }
            None => self.simple_exp()?,
        };
        let mut rest = Vec::new();
        let mut next_op = binary_op(&self.token);
        while let Some(op) = next_op {
            let (left, right) = priority(op);
            if left <= limit {
                break;
            }
            let line = self.lexer.line();
            self.next()?; // skip the operator
            let (operand, untreated) = self.subexpr(right)?;
            rest.push((op, line, operand));
            next_op = untreated;
        }
        self.leave_level();
        let expr = if rest.is_empty() {
            first
        } else {
            Expr::Binary {
                first: Box::new(first),
                rest,
            }
        };
        Ok((expr, next_op))
    }

    /// `simpleexp`: a literal, `...`, a constructor, a function, or a
    /// suffixed expression.
    ///
    /// Literals and `...` get their lines after the token is skipped (see
    /// [`Expr`]); `...` also keeps the line before it.
    fn simple_exp(&mut self) -> Result<Expr, SyntaxError> {
        // The line is filled in after the token is skipped.
        let mut expr = match &mut self.token {
            Token::Float(f) => Expr::Float { value: *f, line: 0 },
            Token::Int(i) => Expr::Int { value: *i, line: 0 },
            Token::String(s) => Expr::String {
                value: mem::take(s),
                line: 0,
            },
            Token::Nil => Expr::Nil { line: 0 },
            Token::True => Expr::True { line: 0 },
            Token::False => Expr::False { line: 0 },
            Token::Dots => {
                if !self.func.vararg {
                    return Err(self.syntax_error(b"cannot use '...' outside a vararg function"));
                }
                Expr::Vararg {
                    line: 0,
                    code_line: self.lastline,
                }
            }
            Token::LBrace => return Ok(Expr::Table(Box::new(self.constructor()?))),
            Token::Function => {
                self.next()?;
                let line = self.lexer.line();
                return Ok(Expr::Function(Box::new(self.body(false, line)?)));
            }
            _ => return self.suffixed_exp(),
        };
        self.next()?;
        match &mut expr {
            Expr::Float { line, .. }
            | Expr::Int { line, .. }
            | Expr::String { line, .. }
            | Expr::Nil { line }
            | Expr::True { line }
            | Expr::False { line }
            | Expr::Vararg { line, .. } => *line = self.lastline,
            _ => unreachable!("not a literal"),
        }
        Ok(expr)
    }

    /// `primaryexp`: a name or `( expr )`.
    fn primary_exp(&mut self) -> Result<Expr, SyntaxError> {
        match self.token {
            Token::LParen => {
                let line = self.lexer.line();
                self.next()?;
                let expr = self.expr()?;
                self.check_match(&Token::RParen, &Token::LParen, line)?;
                Ok(Expr::Paren {
                    expr: Box::new(expr),
                    end_line: self.lastline,
                })
            }
            Token::Name(_) => Ok(Expr::Name(self.str_checkname()?)),
            _ => Err(self.syntax_error(b"unexpected symbol")),
        }
    }

    /// `suffixedexp`: a primary expression (a name or a parenthesized
    /// expression) followed by any number of `.name`, `[exp]`, `:name args`
    /// and call suffixes. Fails with `unexpected symbol` if the current
    /// token cannot start one.
    pub(super) fn suffixed_exp(&mut self) -> Result<Expr, SyntaxError> {
        let primary = self.primary_exp()?;
        let mut suffixes = Vec::new();
        loop {
            match self.token {
                Token::Dot => {
                    self.next()?;
                    suffixes.push(Suffix::Field(self.str_checkname()?));
                }
                Token::LBracket => {
                    let key = self.yindex()?;
                    suffixes.push(Suffix::Index {
                        key,
                        end_line: self.lastline,
                    });
                }
                Token::Colon => {
                    self.next()?;
                    let name = self.str_checkname()?;
                    let (args, line) = self.funcargs()?;
                    suffixes.push(Suffix::Method {
                        name,
                        args,
                        line,
                        end_line: self.lastline,
                    });
                }
                Token::LParen | Token::String(_) | Token::LBrace => {
                    let (args, line) = self.funcargs()?;
                    suffixes.push(Suffix::Call {
                        args,
                        line,
                        end_line: self.lastline,
                    });
                }
                _ => break,
            }
        }
        Ok(if suffixes.is_empty() {
            primary
        } else {
            Expr::Suffixed {
                primary: Box::new(primary),
                suffixes,
            }
        })
    }

    /// `yindex`: `[ expr ]`, with the current token being `[`.
    fn yindex(&mut self) -> Result<Expr, SyntaxError> {
        self.next()?; // skip '['
        let expr = self.expr()?;
        self.check_next(&Token::RBracket)?;
        Ok(expr)
    }

    /// `funcargs`: `( [explist] )`, a constructor, or a string. Returns the
    /// arguments and the call line (`ls->linenumber` at the first token).
    fn funcargs(&mut self) -> Result<(ExpList, u32), SyntaxError> {
        let line = self.lexer.line();
        let args = match &mut self.token {
            Token::LParen => {
                self.next()?;
                let args = if self.is(&Token::RParen) {
                    ExpList::default()
                } else {
                    self.exprlist()?
                };
                self.check_match(&Token::RParen, &Token::LParen, line)?;
                args
            }
            Token::LBrace => ExpList::single(Expr::Table(Box::new(self.constructor()?))),
            Token::String(s) => {
                let value = mem::take(s);
                self.next()?;
                ExpList::single(Expr::String {
                    value,
                    line: self.lastline,
                })
            }
            _ => return Err(self.syntax_error(b"function arguments expected")),
        };
        Ok((args, line))
    }

    /// `constructor`: `{ [field {sep field} [sep]] }` with `sep` being `,`
    /// or `;`.
    fn constructor(&mut self) -> Result<Table, SyntaxError> {
        let line = self.lexer.line();
        let code_line = self.lastline;
        self.check_next(&Token::LBrace)?;
        let mut fields = Vec::new();
        let mut seps = Vec::new();
        while !self.is(&Token::RBrace) {
            fields.push(self.field()?);
            if !(self.test_next(&Token::Comma)? || self.test_next(&Token::Semi)?) {
                break;
            }
            seps.push(self.lastline);
        }
        self.check_match(&Token::RBrace, &Token::LBrace, line)?;
        Ok(Table {
            fields,
            seps,
            line,
            code_line,
            end_line: self.lastline,
        })
    }

    /// `field`: `name = exp`, `[exp] = exp`, or a positional `exp`. A name
    /// starts a named field only if `=` follows (one token of look-ahead).
    fn field(&mut self) -> Result<Field, SyntaxError> {
        let named = match self.token {
            Token::Name(_) => matches!(self.lookahead()?, Token::Assign),
            _ => false,
        };
        match self.token {
            _ if named => {
                let name = self.str_checkname()?;
                self.check_next(&Token::Assign)?;
                let assign_line = self.lastline;
                let value = self.expr()?;
                Ok(Field::Named {
                    name,
                    value,
                    assign_line,
                })
            }
            Token::LBracket => {
                let key = self.yindex()?;
                self.check_next(&Token::Assign)?;
                let assign_line = self.lastline;
                let value = self.expr()?;
                Ok(Field::Bracketed {
                    key,
                    value,
                    assign_line,
                })
            }
            _ => Ok(Field::Positional(self.expr()?)),
        }
    }

    /// `body`: `( parlist ) block end`, with the current token being `(`.
    /// `line` becomes the body's `linedefined` (see [`FuncBody::line`]).
    /// `is_method` adds the implicit `self` parameter.
    pub(super) fn body(&mut self, is_method: bool, line: u32) -> Result<FuncBody, SyntaxError> {
        // `body` opens the new function before it reads the parameter list
        // (`open_func`), so the parameters count against its own limit.
        let outer = mem::replace(
            &mut self.func,
            FuncCtx {
                line,
                ..FuncCtx::default()
            },
        );
        let parsed = self.func_body(is_method);
        self.func = outer;
        let (params, vararg, block) = parsed?;
        let last_line = self.lexer.line();
        self.check_match(&Token::End, &Token::Function, line)?;
        Ok(FuncBody {
            params,
            vararg,
            is_method,
            block,
            line,
            last_line,
        })
    }

    /// The parameter list and block of a function, in its own [`FuncCtx`]
    /// (`parlist`, `statlist`, and the implicit `self` of `body`).
    fn func_body(
        &mut self,
        is_method: bool,
    ) -> Result<(Vec<Name>, Option<VarargParam>, Block), SyntaxError> {
        self.check_next(&Token::LParen)?;
        if is_method {
            // `self` is the first parameter (`new_localvarliteral`).
            self.adjust_locals(1)?;
        }
        let (params, vararg) = self.parlist()?;
        // `parlist` starts the scope of the parameters and of the vararg
        // parameter at the `)`, after the whole list.
        self.adjust_locals(params.len() as u32)?;
        if vararg.is_some() {
            self.adjust_locals(1)?;
        }
        self.func.vararg = vararg.is_some();
        self.check_next(&Token::RParen)?;
        let block = self.block()?;
        Ok((params, vararg, block))
    }

    /// `parlist`: `[ {NAME ','} (NAME | '...' [NAME]) ]`. The vararg
    /// parameter must be the last one.
    fn parlist(&mut self) -> Result<(Vec<Name>, Option<VarargParam>), SyntaxError> {
        let mut params = Vec::new();
        let mut vararg = None;
        if self.is(&Token::RParen) {
            return Ok((params, vararg));
        }
        loop {
            match self.token {
                Token::Name(_) => params.push(self.str_checkname()?),
                Token::Dots => {
                    self.next()?;
                    vararg = Some(if self.is(&Token::Name(Vec::new())) {
                        VarargParam::Named(self.str_checkname()?)
                    } else {
                        VarargParam::Anonymous {
                            line: self.lastline,
                        }
                    });
                    break;
                }
                _ => return Err(self.syntax_error(b"<name> or '...' expected")),
            }
            if !self.test_next(&Token::Comma)? {
                break;
            }
        }
        Ok((params, vararg))
    }
}

/// `getunopr`
fn unary_op(token: &Token) -> Option<UnOp> {
    Some(match token {
        Token::Not => UnOp::Not,
        Token::Minus => UnOp::Minus,
        Token::Tilde => UnOp::BNot,
        Token::Hash => UnOp::Len,
        _ => return None,
    })
}

/// `getbinopr`
fn binary_op(token: &Token) -> Option<BinOp> {
    Some(match token {
        Token::Plus => BinOp::Add,
        Token::Minus => BinOp::Sub,
        Token::Star => BinOp::Mul,
        Token::Percent => BinOp::Mod,
        Token::Caret => BinOp::Pow,
        Token::Slash => BinOp::Div,
        Token::IDiv => BinOp::IDiv,
        Token::Amp => BinOp::BAnd,
        Token::Pipe => BinOp::BOr,
        Token::Tilde => BinOp::BXor,
        Token::Shl => BinOp::Shl,
        Token::Shr => BinOp::Shr,
        Token::Concat => BinOp::Concat,
        Token::Ne => BinOp::Ne,
        Token::Eq => BinOp::Eq,
        Token::Lt => BinOp::Lt,
        Token::Le => BinOp::Le,
        Token::Gt => BinOp::Gt,
        Token::Ge => BinOp::Ge,
        Token::And => BinOp::And,
        Token::Or => BinOp::Or,
        _ => return None,
    })
}

/// The left and right priority of a binary operator (`priority` at
/// `lparser.c:1357`). A right priority lower than the left one makes the
/// operator right-associative.
fn priority(op: BinOp) -> (u8, u8) {
    match op {
        BinOp::Add | BinOp::Sub => (10, 10),
        BinOp::Mul | BinOp::Mod | BinOp::Div | BinOp::IDiv => (11, 11),
        BinOp::Pow => (14, 13),
        BinOp::BAnd => (6, 6),
        BinOp::BOr => (4, 4),
        BinOp::BXor => (5, 5),
        BinOp::Shl | BinOp::Shr => (7, 7),
        BinOp::Concat => (9, 8),
        BinOp::Eq | BinOp::Lt | BinOp::Le | BinOp::Ne | BinOp::Gt | BinOp::Ge => (3, 3),
        BinOp::And => (2, 2),
        BinOp::Or => (1, 1),
    }
}
