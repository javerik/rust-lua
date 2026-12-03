//! Statements and blocks (`statlist`, `statement` and the statement rules
//! in `lparser.c`).

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::MAX_REGS;
use super::Parser;
use super::ast::{
    Attrib, AttribName, Block, ExpList, Expr, FuncName, GlobalDecl, IfClause, Name, Return, Stat,
    Suffix,
};
use crate::lex::{SyntaxError, Token};

impl Parser<'_> {
    /// `block` (`statlist` in the reference): statements up to a token that
    /// ends a block (`else`, `elseif`, `end`, `until` or the end of the
    /// chunk). A `return` statement must be the last one. Variables declared
    /// in the block go out of scope at its end (`leaveblock`).
    pub(super) fn block(&mut self) -> Result<Block, SyntaxError> {
        let nvarstack = self.func.nvarstack;
        let block = self.stat_list()?;
        self.func.nvarstack = nvarstack;
        Ok(block)
    }

    /// `statlist`: the statements of a block, up to the token that ends it,
    /// without closing the block's scope.
    fn stat_list(&mut self) -> Result<Block, SyntaxError> {
        let mut block = Block::default();
        while !self.block_follow(true) {
            if self.is(&Token::Return) {
                self.statement(&mut block)?;
                break; // 'return' must be the last statement
            }
            self.statement(&mut block)?;
        }
        block.end_line = self.lastline;
        Ok(block)
    }

    /// Whether the current token ends a block (`block_follow`). `until` ends
    /// one only if `with_until` is set.
    pub(super) fn block_follow(&self, with_until: bool) -> bool {
        match self.token {
            Token::Else | Token::Elseif | Token::End | Token::Eof => true,
            Token::Until => with_until,
            _ => false,
        }
    }

    /// `statement`: parses one statement and adds it to `block`. An empty
    /// statement adds nothing, and `return` sets [`Block::ret`]. A label may
    /// add the statements that follow it, as the reference `labelstat` parses
    /// them.
    pub(super) fn statement(&mut self, block: &mut Block) -> Result<(), SyntaxError> {
        let line = self.lexer.line();
        self.enter_level()?;
        let global_decl = match &self.token {
            Token::Name(name) if name == b"global" => self.global_follows()?,
            _ => false,
        };
        // Each rule adds its statement to `block` itself, so this frame,
        // which is on the recursion path of every nested statement, holds no
        // `Stat` temporaries. That keeps a nesting level small in debug
        // builds (see `Parser::enter_level`).
        match self.token {
            Token::Semi => self.next()?,
            Token::If => self.if_stat(line, block)?,
            Token::While => self.while_stat(line, block)?,
            Token::Do => self.do_stat(line, block)?,
            Token::For => self.for_stat(line, block)?,
            Token::Repeat => self.repeat_stat(line, block)?,
            Token::Function => self.func_stat(line, block)?,
            Token::Local => {
                self.next()?;
                if self.test_next(&Token::Function)? {
                    self.local_func(line, block)?;
                } else {
                    self.local_stat(line, block)?;
                }
            }
            Token::Global => self.global_stat_func(line, block)?,
            Token::DbColon => self.label_stat(line, block)?,
            Token::Return => self.ret_stat(line, block)?,
            Token::Break => self.break_stat(line, block)?,
            Token::Goto => self.goto_stat(line, block)?,
            _ if global_decl => self.global_stat_func(line, block)?,
            _ => self.expr_stat(line, block)?,
        }
        self.leave_level();
        Ok(())
    }

    /// For a current token that is the name `global`: whether the next token
    /// makes it a declaration (`<`, a name, `*` or `function`), as the
    /// reference decides when `global` is not reserved (`LUA_COMPAT_GLOBAL`).
    fn global_follows(&mut self) -> Result<bool, SyntaxError> {
        Ok(matches!(
            self.lookahead()?,
            Token::Lt | Token::Name(_) | Token::Star | Token::Function
        ))
    }

    /// `ifstat`: `if cond then block {elseif cond then block} [else block] end`.
    fn if_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let mut clauses = vec![self.test_then_block()?];
        while self.is(&Token::Elseif) {
            clauses.push(self.test_then_block()?);
        }
        let else_block = if self.test_next(&Token::Else)? {
            Some(self.block()?)
        } else {
            None
        };
        self.check_match(&Token::End, &Token::If, line)?;
        out.stats.push(Stat::If {
            clauses,
            else_block,
            line,
        });
        Ok(())
    }

    /// `test_then_block`: `(if | elseif) cond then block`.
    fn test_then_block(&mut self) -> Result<IfClause, SyntaxError> {
        self.next()?; // skip 'if' or 'elseif'
        let cond = self.expr()?;
        self.check_next(&Token::Then)?;
        let block = self.block()?;
        Ok(IfClause { cond, block })
    }

    /// `DO block END`, with the current token being `do`.
    fn do_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'do'
        let block = self.block()?;
        self.check_match(&Token::End, &Token::Do, line)?;
        out.stats.push(Stat::Do { block, line });
        Ok(())
    }

    /// Parses a loop's block, in which `break` is allowed
    /// (`enterblock(fs, bl, 1)`).
    fn loop_block(&mut self) -> Result<Block, SyntaxError> {
        self.func.loops += 1;
        let block = self.block();
        self.func.loops -= 1;
        block
    }

    /// `whilestat`: `while cond do block end`.
    fn while_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'while'
        let cond = self.expr()?;
        self.check_next(&Token::Do)?;
        let block = self.loop_block()?;
        self.check_match(&Token::End, &Token::While, line)?;
        out.stats.push(Stat::While { cond, block, line });
        Ok(())
    }

    /// `repeatstat`: `repeat block until cond`. `break` in `cond` can only
    /// occur inside a function there, so only the block counts as a loop.
    /// The block's variables stay in scope for `cond`.
    fn repeat_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'repeat'
        let nvarstack = self.func.nvarstack;
        self.func.loops += 1;
        let parsed = self.repeat_body(line);
        self.func.loops -= 1;
        self.func.nvarstack = nvarstack;
        let (block, cond) = parsed?;
        out.stats.push(Stat::Repeat { block, cond, line });
        Ok(())
    }

    /// The body and the condition of a `repeat` statement, in the scope of
    /// the body.
    fn repeat_body(&mut self, line: u32) -> Result<(Block, Expr), SyntaxError> {
        let block = self.stat_list()?;
        self.check_match(&Token::Until, &Token::Repeat, line)?;
        let cond = self.expr()?;
        Ok((block, cond))
    }

    /// `forstat`: `for (fornum | forlist) end`. The loop's control variables
    /// go out of scope at the `end` (`forstat`'s own block).
    fn for_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let nvarstack = self.func.nvarstack;
        self.next()?; // skip 'for'
        let var = self.str_checkname()?;
        match self.token {
            Token::Assign => self.for_num(var, line, out)?,
            Token::Comma | Token::In => self.for_list(var, line, out)?,
            _ => return Err(self.syntax_error(b"'=' or 'in' expected")),
        }
        self.check_match(&Token::End, &Token::For, line)?;
        if let Some(Stat::GenericFor { end_line, .. }) = out.stats.last_mut() {
            *end_line = self.lastline;
        }
        self.func.nvarstack = nvarstack;
        Ok(())
    }

    /// `fornum`: `name = exp, exp [, exp] do block`.
    fn for_num(&mut self, var: Name, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.check_next(&Token::Assign)?;
        let start = self.expr()?;
        self.check_next(&Token::Comma)?;
        let limit = self.expr()?;
        let step = if self.test_next(&Token::Comma)? {
            Some(self.expr()?)
        } else {
            None
        };
        // `fornum` starts the scope of the two internal variables after the
        // expressions, and `forbody` that of the control variable after
        // `do`.
        self.adjust_locals(2)?;
        self.check_next(&Token::Do)?;
        let do_line = self.lastline;
        self.adjust_locals(1)?;
        let block = self.loop_block()?;
        out.stats.push(Stat::NumericFor {
            var,
            start,
            limit,
            step,
            do_line,
            block,
            line,
        });
        Ok(())
    }

    /// `forlist`: `name {, name} in explist do block`.
    fn for_list(&mut self, first: Name, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let mut names = vec![first];
        while self.test_next(&Token::Comma)? {
            names.push(self.str_checkname()?);
        }
        self.check_next(&Token::In)?;
        let exprs_line = self.lexer.line();
        let exprs = self.exprlist()?;
        // `forlist` starts the scope of the three internal variables after
        // the expressions, and `forbody` that of the declared variables
        // after `do`.
        self.adjust_locals(3)?;
        self.check_next(&Token::Do)?;
        let do_line = self.lastline;
        self.adjust_locals(names.len() as u32)?;
        let block = self.loop_block()?;
        out.stats.push(Stat::GenericFor {
            names,
            exprs,
            exprs_line,
            do_line,
            block,
            // Set by `for_stat` after the closing `end`.
            end_line: 0,
            line,
        });
        Ok(())
    }

    /// `funcstat`: `function funcname body`, where `funcname` is
    /// `name {'.' name} [':' name]`.
    fn func_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'function'
        let mut path = vec![self.str_checkname()?];
        while self.test_next(&Token::Dot)? {
            path.push(self.str_checkname()?);
        }
        let method = if self.test_next(&Token::Colon)? {
            Some(self.str_checkname()?)
        } else {
            None
        };
        let body = Box::new(self.body(method.is_some(), line)?);
        out.stats.push(Stat::Function {
            name: FuncName { path, method },
            body,
            line,
        });
        Ok(())
    }

    /// `localfunc`: `local function name body`, after `function`.
    fn local_func(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let name = self.str_checkname()?;
        // `localfunc` enters the variable's scope before the body.
        self.adjust_locals(1)?;
        let body = Box::new(self.body(false, self.lexer.line())?);
        out.stats.push(Stat::LocalFunction { name, body, line });
        Ok(())
    }

    /// `getvarattribute`: an optional `<name>`, which must be `const` or
    /// `close`.
    fn attribute(&mut self) -> Result<Option<Attrib>, SyntaxError> {
        if !self.test_next(&Token::Lt)? {
            return Ok(None);
        }
        let name = self.str_checkname()?;
        self.check_next(&Token::Gt)?;
        match name.name.as_slice() {
            b"const" => Ok(Some(Attrib::Const)),
            b"close" => Ok(Some(Attrib::Close)),
            other => {
                let mut msg = b"unknown attribute '".to_vec();
                msg.extend_from_slice(other);
                msg.push(b'\'');
                Err(self.sem_error(&msg))
            }
        }
    }

    /// `localstat`: `local [attrib] name [attrib] {, name [attrib]} [= explist]`,
    /// after `local`.
    fn local_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let attrib = self.attribute()?;
        let mut names = Vec::new();
        let mut has_close = false;
        loop {
            let name = self.str_checkname()?;
            let own = self.attribute()?;
            if own.or(attrib) == Some(Attrib::Close) {
                if has_close {
                    return Err(self.sem_error(b"multiple to-be-closed variables in local list"));
                }
                has_close = true;
            }
            names.push(AttribName {
                name,
                attrib: own,
                end_line: self.lastline,
            });
            if !self.test_next(&Token::Comma)? {
                break;
            }
        }
        let values = if self.test_next(&Token::Assign)? {
            self.exprlist()?
        } else {
            ExpList::default()
        };
        // `localstat` starts the scope of the declared variables after the
        // values, at the current token. Its last variable becomes a
        // compile-time constant when it is `<const>` and has a value for
        // each name (`luaK_exp2const`); such a variable takes no register,
        // but the parser cannot fold constants, so it always leaves that one
        // out of the count. The count is therefore a lower bound, never
        // higher than the reference's.
        let last = names.last().expect("a local list has a name");
        let maybe_constant =
            last.attrib.or(attrib) == Some(Attrib::Const) && values.len() == names.len();
        let counted = names.len() as u32 - u32::from(maybe_constant);
        // `adjust_assign` runs before `adjustlocalvars`. When it needs more
        // than `MAX_REGS` registers, the reference reports the register
        // limit first, and the compiler still does.
        if self.func.nvarstack + names.len() as u32 <= MAX_REGS
            && self.func.nvarstack + values.len() as u32 <= MAX_REGS
        {
            self.adjust_locals(counted)?;
        } else {
            self.func.nvarstack += counted;
        }
        out.stats.push(Stat::Local {
            attrib,
            names,
            values,
            line,
        });
        Ok(())
    }

    /// `getglobalattribute`: like [`attribute`](Self::attribute), but
    /// `<close>` is an error.
    fn global_attribute(&mut self) -> Result<Option<Attrib>, SyntaxError> {
        let attrib = self.attribute()?;
        if attrib == Some(Attrib::Close) {
            return Err(self.sem_error(b"global variables cannot be to-be-closed"));
        }
        Ok(attrib)
    }

    /// `globalstatfunc`: `global function name body` or `global` declarations,
    /// with the current token being `global`.
    fn global_stat_func(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'global'
        if self.test_next(&Token::Function)? {
            let name = self.str_checkname()?;
            let body = Box::new(self.body(false, self.lexer.line())?);
            out.stats.push(Stat::GlobalFunction { name, body, line });
            return Ok(());
        }
        let attrib = self.global_attribute()?;
        let decl = if self.test_next(&Token::Star)? {
            GlobalDecl::All
        } else {
            self.global_names()?
        };
        out.stats.push(Stat::Global { attrib, decl, line });
        Ok(())
    }

    /// `globalnames`: `name [attrib] {, name [attrib]} [= explist]`.
    fn global_names(&mut self) -> Result<GlobalDecl, SyntaxError> {
        let mut names = Vec::new();
        loop {
            let name = self.str_checkname()?;
            let attrib = self.global_attribute()?;
            names.push(AttribName {
                name,
                attrib,
                end_line: self.lastline,
            });
            if !self.test_next(&Token::Comma)? {
                break;
            }
        }
        let mut values = ExpList::default();
        let mut assign_line = 0;
        let mut values_line = 0;
        if self.test_next(&Token::Assign)? {
            assign_line = self.lastline;
            values_line = self.lexer.line();
            // `initglobal` recurses, and enters a level, once per name before
            // it reads the values.
            for _ in 0..names.len() {
                self.enter_level()?;
            }
            values = self.exprlist()?;
            for _ in 0..names.len() {
                self.leave_level();
            }
        }
        Ok(GlobalDecl::Names {
            names,
            values,
            assign_line,
            values_line,
        })
    }

    /// `labelstat`: `:: name ::`, with the current token being the first
    /// `::`. Like the reference, it also parses the empty statements and
    /// labels that follow, as nested statements; they are added after this
    /// label.
    fn label_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip '::'
        let name = self.str_checkname()?;
        self.check_next(&Token::DbColon)?;
        let index = out.stats.len();
        out.stats.push(Stat::Label {
            name,
            end_line: 0,
            line,
        });
        while self.is(&Token::Semi) || self.is(&Token::DbColon) {
            self.statement(out)?;
        }
        if let Stat::Label { end_line, .. } = &mut out.stats[index] {
            *end_line = self.lastline;
        }
        Ok(())
    }

    /// `retstat`: `return [explist] [';']`.
    fn ret_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'return'
        let values = if self.block_follow(true) || self.is(&Token::Semi) {
            ExpList::default()
        } else {
            self.exprlist()?
        };
        self.test_next(&Token::Semi)?;
        out.ret = Some(Return { values, line });
        Ok(())
    }

    /// `breakstat`: `break`, which must be inside a loop of this function.
    fn break_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        if self.func.loops == 0 {
            return Err(self.syntax_error(b"break outside loop"));
        }
        self.next()?; // skip 'break'
        out.stats.push(Stat::Break { line });
        Ok(())
    }

    /// `goto name`.
    fn goto_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        self.next()?; // skip 'goto'
        let name = self.str_checkname()?;
        out.stats.push(Stat::Goto { name, line });
        Ok(())
    }

    /// `exprstat`: a function call or an assignment (`restassign`).
    fn expr_stat(&mut self, line: u32, out: &mut Block) -> Result<(), SyntaxError> {
        let first = self.suffixed_exp()?;
        if !(self.is(&Token::Assign) || self.is(&Token::Comma)) {
            if !is_call(&first) {
                return Err(self.syntax_error(b"syntax error"));
            }
            out.stats.push(Stat::Call { call: first, line });
            return Ok(());
        }
        self.check_assignable(&first)?;
        let mut targets = vec![first];
        // `restassign` recurses, and enters a level, once per extra target.
        while self.test_next(&Token::Comma)? {
            let target = self.suffixed_exp()?;
            self.enter_level()?;
            self.check_assignable(&target)?;
            targets.push(target);
        }
        self.check_next(&Token::Assign)?;
        let values = self.exprlist()?;
        for _ in 1..targets.len() {
            self.leave_level();
        }
        out.stats.push(Stat::Assign {
            targets,
            values,
            line,
        });
        Ok(())
    }

    /// Fails with `syntax error` unless `expr` can be assigned to (`vkisvar`
    /// in `restassign`): a name, or a suffixed expression ending in a field
    /// or an index.
    fn check_assignable(&self, expr: &Expr) -> Result<(), SyntaxError> {
        let ok = match expr {
            Expr::Name(_) => true,
            Expr::Suffixed { suffixes, .. } => {
                matches!(
                    suffixes.last(),
                    Some(Suffix::Field(_) | Suffix::Index { .. })
                )
            }
            _ => false,
        };
        if ok {
            Ok(())
        } else {
            Err(self.syntax_error(b"syntax error"))
        }
    }
}

/// Whether `expr` is a call (`VCALL`): a suffixed expression ending in a call
/// or method call.
fn is_call(expr: &Expr) -> bool {
    match expr {
        Expr::Suffixed { suffixes, .. } => {
            matches!(
                suffixes.last(),
                Some(Suffix::Call { .. } | Suffix::Method { .. })
            )
        }
        _ => false,
    }
}
