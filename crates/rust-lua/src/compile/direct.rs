//! Single-pass direct compiler from Lua source bytes to [`Proto`]
//! (`luaY_parser` in `lparser.c`).
//!
//! Used by [`super::compile_chunk`] (the runtime path of `load`, `loadfile`,
//! `dofile`, `require`, and the CLI) to avoid constructing and dropping an
//! intermediate AST and per-token `Vec<u8>` allocations. It drives [`Lexer`]
//! via [`RawToken`] and emits bytecode directly through [`Compiler`], matching
//! `lparser.c` token-for-token and instruction-for-instruction.

use alloc::vec;
use alloc::vec::Vec;

use super::code::{ExpDesc, ExpKind, MULTRET, NO_JUMP};
use super::expr::{ConsControl, MAX_CNST};
use super::opcodes::{OpCode, set_arg_c, set_opcode};
use super::proto::{UpvalDesc, VarKind};
use super::{CResult, Compiler, ENV, Proto};
use crate::lex::{Lexer, RawToken, SyntaxError, push_decimal};
use crate::parse::ast::{Attrib, BinOp, UnOp};

/// Priority of unary operators (`UNARY_PRIORITY`).
const UNARY_PRIORITY: u8 = 12;

/// Compiles `source` directly into its main [`Proto`] in a single pass
/// (`luaY_parser`).
pub(super) fn compile_direct(
    source: &[u8],
    name: &[u8],
    max_levels: usize,
) -> Result<Proto, SyntaxError> {
    let mut dc = DirectCompiler {
        lexer: Lexer::new(source, name),
        token: RawToken::Eof,
        ahead: None,
        compiler: Compiler::new(name),
        level: 0,
        max_levels: u32::try_from(max_levels).unwrap_or(u32::MAX),
    };
    dc.mainfunc()
}

/// Combined parser and code generator (`LexState` + `FuncState` chain).
struct DirectCompiler<'a> {
    lexer: Lexer<'a>,
    /// Current token (`ls->t`).
    token: RawToken<'a>,
    /// One-token look-ahead buffer (`ls->lookahead`).
    ahead: Option<RawToken<'a>>,
    /// Bytecode emitter and function/block/variable state.
    compiler: Compiler<'a>,
    /// Current syntactic nesting depth (`L->nCcalls`).
    level: u32,
    /// Maximum nesting depth (`LUAI_MAXCCALLS`).
    max_levels: u32,
}

impl<'a> DirectCompiler<'a> {
    // -----------------------------------------------------------------------
    // Token handling and errors

    /// Advances to the next token (`luaX_next`).
    #[inline]
    fn next(&mut self) -> CResult {
        self.compiler.lastline = self.lexer.line();
        self.token = match self.ahead.take() {
            Some(token) => token,
            None => self.lexer.next_raw_token()?,
        };
        Ok(())
    }

    /// Peeks at the next token without consuming the current one
    /// (`luaX_lookahead`).
    #[inline]
    fn lookahead(&mut self) -> CResult<RawToken<'a>> {
        debug_assert!(self.ahead.is_none(), "two look-ahead tokens");
        let token = self.lexer.next_raw_token()?;
        self.ahead = Some(token);
        Ok(token)
    }

    /// Skips the current token if it equals `expected` (`testnext`).
    #[inline]
    fn test_next(&mut self, expected: RawToken<'static>) -> CResult<bool> {
        if self.token == expected {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Fails unless the current token equals `expected` (`check`).
    #[inline]
    fn check(&self, expected: RawToken<'static>) -> CResult {
        if self.token == expected {
            Ok(())
        } else {
            Err(self.error_expected(expected))
        }
    }

    /// Checks that the current token equals `expected` and consumes it
    /// (`checknext`).
    #[inline]
    fn check_next(&mut self, expected: RawToken<'static>) -> CResult {
        self.check(expected)?;
        self.next()
    }

    /// Checks for a closing delimiter matching `who` opened at `line`
    /// (`check_match`).
    #[inline]
    fn check_match(
        &mut self,
        what: RawToken<'static>,
        who: RawToken<'static>,
        line: u32,
    ) -> CResult {
        if self.test_next(what)? {
            return Ok(());
        }
        Err(self.error_match(what, who, line))
    }

    #[cold]
    fn error_match(
        &self,
        what: RawToken<'static>,
        who: RawToken<'static>,
        line: u32,
    ) -> SyntaxError {
        if line == self.lexer.line() {
            return self.error_expected(what);
        }
        let mut msg = what.describe();
        msg.extend_from_slice(b" expected (to close ");
        msg.extend_from_slice(&who.describe());
        msg.extend_from_slice(b" at line ");
        push_decimal(&mut msg, line);
        msg.push(b')');
        self.syntax_error(&msg)
    }

    /// Reads an identifier and consumes it (`str_checkname`).
    #[inline]
    fn str_checkname(&mut self) -> CResult<&'a [u8]> {
        let RawToken::Name(name) = self.token else {
            return Err(self.error_expected(RawToken::Name(b"")));
        };
        self.next()?;
        Ok(name)
    }

    #[cold]
    fn error_expected(&self, token: RawToken<'static>) -> SyntaxError {
        let mut msg = token.describe();
        msg.extend_from_slice(b" expected");
        self.syntax_error(&msg)
    }

    #[cold]
    fn syntax_error(&self, msg: &[u8]) -> SyntaxError {
        self.lexer.syntax_error_raw(msg, Some(self.token))
    }

    #[cold]
    fn sem_error(&self, msg: &[u8]) -> SyntaxError {
        self.compiler.sem_error(msg)
    }

    /// Enters a syntactic nesting level (`enterlevel`).
    #[inline]
    fn enter_level(&mut self) -> CResult {
        self.level += 1;
        if self.level >= self.max_levels {
            return Err(self.stack_overflow());
        }
        Ok(())
    }

    #[cold]
    fn stack_overflow(&self) -> SyntaxError {
        SyntaxError::bare(b"C stack overflow", self.lexer.line())
    }

    /// Leaves a syntactic nesting level (`leavelevel`).
    #[inline]
    fn leave_level(&mut self) {
        self.level -= 1;
    }

    // -----------------------------------------------------------------------
    // Entry point and blocks

    /// Compiles the main chunk function (`mainfunc`).
    fn mainfunc(&mut self) -> CResult<Proto> {
        self.compiler.open_func(0);
        self.compiler.setvararg(); // the main function is always vararg
        self.compiler.allocupvalue(0)?;
        self.compiler.fs_mut().f.upvalues.push(UpvalDesc {
            name: Some(ENV.into()),
            instack: true,
            idx: 0,
            kind: VarKind::Reg,
        });
        self.next()?; // read first token
        self.statlist()?; // parse main body
        self.check(RawToken::Eof)?;
        let main = self.compiler.close_func()?;
        debug_assert!(self.compiler.funcs.is_empty() && self.compiler.actvar.is_empty());
        debug_assert!(self.compiler.gotos.is_empty() && self.compiler.labels.is_empty());
        Ok(main)
    }

    /// Whether the current token ends a block (`block_follow`).
    #[inline]
    fn block_follow(&self, with_until: bool) -> bool {
        match self.token {
            RawToken::Else | RawToken::Elseif | RawToken::End | RawToken::Eof => true,
            RawToken::Until => with_until,
            _ => false,
        }
    }

    /// `statlist`: statements up to the token that ends the block.
    fn statlist(&mut self) -> CResult {
        while !self.block_follow(true) {
            if self.token == RawToken::Return {
                self.statement()?;
                return Ok(()); // 'return' must be last statement
            }
            self.statement()?;
        }
        Ok(())
    }

    /// `block`: a scoped sequence of statements.
    fn block(&mut self) -> CResult {
        self.compiler.enterblock(0);
        self.statlist()?;
        self.compiler.leaveblock()
    }

    // -----------------------------------------------------------------------
    // Statements

    /// Compiles one statement (`statement`).
    fn statement(&mut self) -> CResult {
        let line = self.lexer.line();
        self.enter_level()?;
        let global_decl = match self.token {
            RawToken::Name(name) if name == b"global" => self.global_follows()?,
            _ => false,
        };
        match self.token {
            RawToken::Semi => self.next()?,
            RawToken::If => self.ifstat(line)?,
            RawToken::While => self.whilestat(line)?,
            RawToken::Do => {
                self.next()?;
                self.block()?;
                self.check_match(RawToken::End, RawToken::Do, line)?;
            }
            RawToken::For => self.forstat(line)?,
            RawToken::Repeat => self.repeatstat(line)?,
            RawToken::Function => self.funcstat(line)?,
            RawToken::Local => {
                self.next()?;
                if self.test_next(RawToken::Function)? {
                    self.localfunc()?;
                } else {
                    self.localstat()?;
                }
            }
            RawToken::Global => self.globalstatfunc(line)?,
            RawToken::DbColon => self.labelstat(line)?,
            RawToken::Return => self.retstat()?,
            RawToken::Break => self.breakstat(line)?,
            RawToken::Goto => self.gotostat(line)?,
            _ if global_decl => self.globalstatfunc(line)?,
            _ => self.exprstat()?,
        }
        self.compiler.free_statement_registers();
        self.leave_level();
        Ok(())
    }

    /// Whether `global` (as a non-reserved name) starts a declaration.
    #[inline]
    fn global_follows(&mut self) -> CResult<bool> {
        Ok(matches!(
            self.lookahead()?,
            RawToken::Lt | RawToken::Name(_) | RawToken::Star | RawToken::Function
        ))
    }

    /// `ifstat`: `if cond then block {elseif cond then block} [else block] end`.
    fn ifstat(&mut self, line: u32) -> CResult {
        let mut escapelist = NO_JUMP;
        self.test_then_block(&mut escapelist)?;
        while self.token == RawToken::Elseif {
            self.test_then_block(&mut escapelist)?;
        }
        if self.test_next(RawToken::Else)? {
            self.block()?;
        }
        self.check_match(RawToken::End, RawToken::If, line)?;
        self.compiler.patchtohere(escapelist)
    }

    /// `test_then_block`: `(if | elseif) cond then block`.
    fn test_then_block(&mut self, escapelist: &mut i32) -> CResult {
        self.next()?; // skip IF or ELSEIF
        let condexit = self.cond()?;
        self.check_next(RawToken::Then)?;
        self.block()?;
        if matches!(self.token, RawToken::Else | RawToken::Elseif) {
            let j = self.compiler.jump();
            self.compiler.concat(escapelist, j)?;
        }
        self.compiler.patchtohere(condexit)
    }

    /// Condition expression, returning its false jump list (`cond`).
    fn cond(&mut self) -> CResult<i32> {
        let mut v = ExpDesc::new(ExpKind::Void);
        self.expr(&mut v)?;
        if v.k == ExpKind::Nil {
            v.k = ExpKind::False;
        }
        self.compiler.goiftrue(&mut v)?;
        Ok(v.f)
    }

    /// `whilestat`: `while cond do block end`.
    fn whilestat(&mut self, line: u32) -> CResult {
        self.next()?; // skip WHILE
        let whileinit = self.compiler.getlabel();
        let condexit = self.cond()?;
        self.compiler.enterblock(1);
        self.check_next(RawToken::Do)?;
        self.block()?;
        let back = self.compiler.jump();
        self.compiler.patchlist(back, whileinit)?;
        self.check_match(RawToken::End, RawToken::While, line)?;
        self.compiler.leaveblock()?;
        self.compiler.patchtohere(condexit)
    }

    /// `repeatstat`: `repeat block until cond`.
    fn repeatstat(&mut self, line: u32) -> CResult {
        let repeat_init = self.compiler.getlabel();
        self.compiler.enterblock(1); // loop block
        self.compiler.enterblock(0); // scope block
        self.next()?; // skip REPEAT
        self.statlist()?;
        self.check_match(RawToken::Until, RawToken::Repeat, line)?;
        let mut condexit = self.cond()?;
        let scope = *self.compiler.fs().blocks.last().expect("repeat scope");
        if scope.upval {
            let exit = self.compiler.jump();
            self.compiler.patchtohere(condexit)?;
            let level = self.compiler.reglevel(scope.nactvar);
            self.compiler.code_abc(OpCode::Close, level, 0, 0);
            condexit = self.compiler.jump();
            self.compiler.patchtohere(exit)?;
        }
        self.compiler.patchlist(condexit, repeat_init)?;
        self.compiler.leaveblock()?; // finish scope
        self.compiler.leaveblock() // finish loop
    }

    /// `forstat`: `for (fornum | forlist) end`.
    fn forstat(&mut self, line: u32) -> CResult {
        self.compiler.enterblock(1); // scope for loop and control variables
        self.next()?; // skip 'for'
        let varname = self.str_checkname()?;
        match self.token {
            RawToken::Assign => self.fornum(varname, line)?,
            RawToken::Comma | RawToken::In => self.forlist(varname)?,
            _ => return Err(self.syntax_error(b"'=' or 'in' expected")),
        }
        self.check_match(RawToken::End, RawToken::For, line)?;
        self.compiler.leaveblock()
    }

    /// `fornum`: `name = exp, exp [, exp] forbody`.
    fn fornum(&mut self, varname: &'a [u8], line: u32) -> CResult {
        let base = self.compiler.fs().freereg;
        self.compiler.new_localvar(b"(for state)")?;
        self.compiler.new_localvar(b"(for state)")?;
        self.compiler.new_varkind(Some(varname), VarKind::Const)?;
        self.check_next(RawToken::Assign)?;
        self.exp1()?; // initial value
        self.check_next(RawToken::Comma)?;
        self.exp1()?; // limit
        if self.test_next(RawToken::Comma)? {
            self.exp1()?; // optional step
        } else {
            let reg = self.compiler.fs().freereg;
            self.compiler.int(reg, 1)?;
            self.compiler.reserveregs(1)?;
        }
        self.compiler.adjustlocalvars(2)?; // start scope for internal variables
        self.forbody(base, line, 1, false)
    }

    /// `forlist`: `name {, name} in explist forbody`.
    fn forlist(&mut self, indexname: &'a [u8]) -> CResult {
        let base = self.compiler.fs().freereg;
        for _ in 0..3 {
            self.compiler.new_localvar(b"(for state)")?;
        }
        self.compiler.new_varkind(Some(indexname), VarKind::Const)?;
        let mut nvars = 1u32;
        while self.test_next(RawToken::Comma)? {
            let name = self.str_checkname()?;
            self.compiler.new_localvar(name)?;
            nvars += 1;
        }
        self.check_next(RawToken::In)?;
        let line = self.lexer.line();
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = self.explist(&mut e)?;
        self.compiler.adjust_assign(4, nexps, &mut e)?;
        self.compiler.adjustlocalvars(3)?;
        self.compiler.marktobeclosed();
        self.compiler.checkstack(2)?;
        self.forbody(base, line, nvars, true)
    }

    /// Shared numeric/generic loop body (`forbody`).
    fn forbody(&mut self, base: u32, line: u32, nvars: u32, isgen: bool) -> CResult {
        self.check_next(RawToken::Do)?;
        let prep = self.compiler.code_abx(
            if isgen {
                OpCode::TForPrep
            } else {
                OpCode::ForPrep
            },
            base,
            0,
        );
        self.compiler.fs_mut().freereg -= 1;
        self.compiler.enterblock(0);
        self.compiler.adjustlocalvars(nvars)?;
        self.compiler.reserveregs(nvars as i32)?;
        self.block()?;
        self.compiler.leaveblock()?;
        let target = self.compiler.getlabel();
        self.compiler.fixforjump(prep, target, false)?;
        if isgen {
            self.compiler.code_abc(OpCode::TForCall, base, 0, nvars);
            self.compiler.fixline(line);
        }
        let endfor = self.compiler.code_abx(
            if isgen {
                OpCode::TForLoop
            } else {
                OpCode::ForLoop
            },
            base,
            0,
        );
        self.compiler.fixforjump(endfor, prep + 1, true)?;
        self.compiler.fixline(line);
        Ok(())
    }

    /// `funcstat`: `function funcname body`.
    fn funcstat(&mut self, line: u32) -> CResult {
        self.next()?; // skip 'function'
        let mut v = ExpDesc::new(ExpKind::Void);
        let ismethod = self.funcname(&mut v)?;
        self.compiler.check_readonly(&mut v)?;
        let mut b = ExpDesc::new(ExpKind::Void);
        self.body(&mut b, ismethod, line)?;
        self.compiler.storevar(&v, &mut b)?;
        self.compiler.fixline(line);
        Ok(())
    }

    /// `funcname`: `name {'.' name} [':' name]`.
    fn funcname(&mut self, v: &mut ExpDesc<'a>) -> CResult<bool> {
        let name = self.str_checkname()?;
        self.compiler.buildvar(name, v)?;
        while self.token == RawToken::Dot {
            self.fieldsel(v)?;
        }
        if self.token == RawToken::Colon {
            self.fieldsel(v)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// `localfunc`: `local function name body`, after `function`.
    fn localfunc(&mut self) -> CResult {
        let vidx = self.compiler.fs().nactvar;
        let name = self.str_checkname()?;
        self.compiler.new_localvar(name)?;
        self.compiler.adjustlocalvars(1)?;
        let mut b = ExpDesc::new(ExpKind::Void);
        let line = self.lexer.line();
        self.body(&mut b, false, line)?;
        let pc = self.compiler.pc() as u32;
        self.compiler
            .localdebuginfo(vidx)
            .expect("local function debug info")
            .startpc = pc;
        Ok(())
    }

    /// `getvarattribute`: optional `<const>` or `<close>`.
    fn attribute(&mut self) -> CResult<Option<Attrib>> {
        if !self.test_next(RawToken::Lt)? {
            return Ok(None);
        }
        let name = self.str_checkname()?;
        self.check_next(RawToken::Gt)?;
        match name {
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

    /// `localstat`: `local [attrib] name [attrib] {, name [attrib]} [= explist]`.
    fn localstat(&mut self) -> CResult {
        let prefix_attrib = self.attribute()?;
        let mut nvars = 0u32;
        let mut toclose = None;
        let mut lastidx;
        loop {
            let name = self.str_checkname()?;
            let own = self.attribute()?;
            let kind = match own.or(prefix_attrib) {
                None => VarKind::Reg,
                Some(Attrib::Const) => VarKind::Const,
                Some(Attrib::Close) => {
                    if toclose.is_some() {
                        return Err(
                            self.sem_error(b"multiple to-be-closed variables in local list")
                        );
                    }
                    VarKind::ToClose
                }
            };
            lastidx = self.compiler.new_varkind(Some(name), kind)?;
            if kind == VarKind::ToClose {
                toclose = Some(lastidx);
            }
            nvars += 1;
            if !self.test_next(RawToken::Comma)? {
                break;
            }
        }
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = if self.test_next(RawToken::Assign)? {
            self.explist(&mut e)?
        } else {
            0
        };
        let constant =
            if nvars == nexps && self.compiler.getlocalvardesc(lastidx).kind == VarKind::Const {
                self.compiler.exp2const(&e)
            } else {
                None
            };
        if let Some(k) = constant {
            let var = self.compiler.getlocalvardesc(lastidx);
            var.kind = VarKind::CompileTimeConst;
            var.k = k;
            self.compiler.adjustlocalvars(nvars - 1)?;
            self.compiler.fs_mut().nactvar += 1;
        } else {
            self.compiler.adjust_assign(nvars, nexps, &mut e)?;
            self.compiler.adjustlocalvars(nvars)?;
        }
        self.compiler.checktoclose(toclose);
        Ok(())
    }

    /// `getglobalattribute`: `<const>` only (`<close>` is rejected).
    fn global_attribute(&mut self) -> CResult<Option<Attrib>> {
        let attrib = self.attribute()?;
        if attrib == Some(Attrib::Close) {
            return Err(self.sem_error(b"global variables cannot be to-be-closed"));
        }
        Ok(attrib)
    }

    /// `globalstatfunc`: `global function name body` or `global` declarations.
    fn globalstatfunc(&mut self, line: u32) -> CResult {
        self.next()?; // skip 'global'
        if self.test_next(RawToken::Function)? {
            let name = self.str_checkname()?;
            self.compiler.new_varkind(Some(name), VarKind::Global)?;
            self.compiler.fs_mut().nactvar += 1;
            let mut var = ExpDesc::new(ExpKind::Void);
            self.compiler.buildglobal(name, &mut var)?;
            let mut b = ExpDesc::new(ExpKind::Void);
            let body_line = self.lexer.line();
            self.body(&mut b, false, body_line)?;
            self.compiler.checkglobal(name, line)?;
            self.compiler.storevar(&var, &mut b)?;
            self.compiler.fixline(line);
            return Ok(());
        }
        let prefix_attrib = self.global_attribute()?;
        let to_kind = |attrib| match attrib {
            Some(Attrib::Const) => VarKind::GlobalConst,
            None => VarKind::Global,
            Some(Attrib::Close) => unreachable!("global <close> rejected"),
        };
        if self.test_next(RawToken::Star)? {
            self.compiler.new_varkind(None, to_kind(prefix_attrib))?;
            self.compiler.fs_mut().nactvar += 1;
            return Ok(());
        }
        let mut names = Vec::new();
        loop {
            let name = self.str_checkname()?;
            let own = self.global_attribute()?;
            self.compiler
                .new_varkind(Some(name), to_kind(own.or(prefix_attrib)))?;
            names.push(name);
            if !self.test_next(RawToken::Comma)? {
                break;
            }
        }
        if self.test_next(RawToken::Assign)? {
            let values_line = self.lexer.line();
            let mut targets = Vec::with_capacity(names.len());
            for &name in &names {
                self.enter_level()?;
                let mut var = ExpDesc::new(ExpKind::Void);
                self.compiler.buildglobal(name, &mut var)?;
                targets.push(var);
            }
            let mut e = ExpDesc::new(ExpKind::Void);
            let nexps = self.explist(&mut e)?;
            for _ in 0..names.len() {
                self.leave_level();
            }
            self.compiler
                .adjust_assign(names.len() as u32, nexps, &mut e)?;
            for (&name, var) in names.iter().zip(&targets).rev() {
                self.compiler.checkglobal(name, values_line)?;
                let mut top = ExpDesc::new(ExpKind::NonReloc(self.compiler.fs().freereg - 1));
                self.compiler.storevar(var, &mut top)?;
            }
        }
        self.compiler.fs_mut().nactvar += names.len() as u32;
        Ok(())
    }

    /// `labelstat`: `:: name ::`, plus trailing `;` and labels in reverse.
    fn labelstat(&mut self, line: u32) -> CResult {
        self.next()?; // skip '::'
        let name = self.str_checkname()?;
        self.check_next(RawToken::DbColon)?;
        while matches!(self.token, RawToken::Semi | RawToken::DbColon) {
            self.statement()?;
        }
        self.compiler.checkrepeated(name)?;
        self.compiler
            .createlabel(name, line, self.block_follow(false))
    }

    /// `retstat`: `return [explist] [';']`.
    fn retstat(&mut self) -> CResult {
        self.next()?; // skip 'return'
        let mut first = self.compiler.nvarstack();
        let nret = if self.block_follow(true) || self.token == RawToken::Semi {
            0
        } else {
            let mut e = ExpDesc::new(ExpKind::Void);
            let n = self.explist(&mut e)?;
            if e.has_multret() {
                self.compiler.setmultret(&mut e)?;
                if let ExpKind::Call(pc) = e.k {
                    let insidetbc = self
                        .compiler
                        .fs()
                        .blocks
                        .last()
                        .is_some_and(|bl| bl.insidetbc);
                    if n == 1 && !insidetbc {
                        set_opcode(self.compiler.instruction(pc), OpCode::TailCall);
                        debug_assert_eq!(
                            super::opcodes::arg_a(*self.compiler.instruction(pc)),
                            self.compiler.nvarstack()
                        );
                    }
                }
                MULTRET
            } else if n == 1 {
                first = self.compiler.exp2anyreg(&mut e)?;
                1
            } else {
                self.compiler.exp2nextreg(&mut e)?;
                debug_assert_eq!(n, self.compiler.fs().freereg - first);
                n as i32
            }
        };
        self.compiler.ret(first, nret)?;
        self.test_next(RawToken::Semi)?;
        Ok(())
    }

    /// `breakstat`: `break`.
    fn breakstat(&mut self, line: u32) -> CResult {
        if !self.compiler.fs().blocks.iter().any(|bl| bl.isloop != 0) {
            return Err(self.syntax_error(b"break outside loop"));
        }
        self.next()?; // skip 'break'
        self.compiler.breakstat(line)
    }

    /// `gotostat`: `goto name`.
    fn gotostat(&mut self, line: u32) -> CResult {
        self.next()?; // skip 'goto'
        let name = self.str_checkname()?;
        self.compiler.newgotoentry(name, line)
    }

    /// `exprstat`: function call statement or assignment (`restassign`).
    fn exprstat(&mut self) -> CResult {
        let mut v = ExpDesc::new(ExpKind::Void);
        self.suffixedexp(&mut v)?;
        if self.token == RawToken::Assign {
            // Fast path: single-target assignment (zero heap allocations).
            if !v.is_var() {
                return Err(self.syntax_error(b"syntax error"));
            }
            self.compiler.check_readonly(&mut v)?;
            self.next()?; // skip '='
            let mut e = ExpDesc::new(ExpKind::Void);
            let nexps = self.explist(&mut e)?;
            if nexps == 1 {
                self.compiler.setoneret(&mut e);
                self.compiler.storevar(&v, &mut e)?;
            } else {
                self.compiler.adjust_assign(1, nexps, &mut e)?;
                let mut top = ExpDesc::new(ExpKind::NonReloc(self.compiler.fs().freereg - 1));
                self.compiler.storevar(&v, &mut top)?;
            }
            Ok(())
        } else if self.token == RawToken::Comma {
            if !v.is_var() {
                return Err(self.syntax_error(b"syntax error"));
            }
            self.compiler.check_readonly(&mut v)?;
            let mut vars = vec![v];
            while self.test_next(RawToken::Comma)? {
                let mut next_v = ExpDesc::new(ExpKind::Void);
                self.suffixedexp(&mut next_v)?;
                self.enter_level()?;
                if !next_v.is_var() {
                    return Err(self.syntax_error(b"syntax error"));
                }
                if !next_v.is_indexed() {
                    self.compiler.check_conflict(&mut vars, &next_v)?;
                }
                self.compiler.check_readonly(&mut next_v)?;
                vars.push(next_v);
            }
            self.check_next(RawToken::Assign)?;
            let mut e = ExpDesc::new(ExpKind::Void);
            let nexps = self.explist(&mut e)?;
            for _ in 1..vars.len() {
                self.leave_level();
            }
            if nexps == vars.len() as u32 {
                self.compiler.setoneret(&mut e);
                self.compiler
                    .storevar(&vars.pop().expect("assignment target"), &mut e)?;
            } else {
                self.compiler
                    .adjust_assign(vars.len() as u32, nexps, &mut e)?;
            }
            for var in vars.iter().rev() {
                let mut top = ExpDesc::new(ExpKind::NonReloc(self.compiler.fs().freereg - 1));
                self.compiler.storevar(var, &mut top)?;
            }
            Ok(())
        } else if let ExpKind::Call(pc) = v.k {
            set_arg_c(self.compiler.instruction(pc), 1); // call statement uses no results
            Ok(())
        } else {
            Err(self.syntax_error(b"syntax error"))
        }
    }

    // -----------------------------------------------------------------------
    // Expressions

    /// Evaluates a single expression into the next register (`exp1`).
    fn exp1(&mut self) -> CResult {
        let mut e = ExpDesc::new(ExpKind::Void);
        self.expr(&mut e)?;
        self.compiler.exp2nextreg(&mut e)
    }

    /// `expr`: full expression (`subexpr(v, 0)`).
    #[inline]
    fn expr(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        self.subexpr(v, 0)?;
        Ok(())
    }

    /// `explist`: one or more expressions separated by `,`.
    fn explist(&mut self, v: &mut ExpDesc<'a>) -> CResult<u32> {
        let mut n = 1u32;
        self.expr(v)?;
        while self.test_next(RawToken::Comma)? {
            self.compiler.exp2nextreg(v)?;
            self.expr(v)?;
            n += 1;
        }
        Ok(n)
    }

    /// `subexpr`: `(simpleexp | unop subexpr) { binop subexpr }`.
    fn subexpr(&mut self, v: &mut ExpDesc<'a>, limit: u8) -> CResult<Option<BinOp>> {
        self.enter_level()?;
        if let Some(uop) = unary_op(self.token) {
            let line = self.lexer.line();
            self.next()?; // skip operator
            self.subexpr(v, UNARY_PRIORITY)?;
            self.compiler.prefix(uop, v, line)?;
        } else {
            self.simpleexp(v)?;
        }
        let mut op = binary_op(self.token);
        while let Some(bop) = op {
            let (left, right) = priority(bop);
            if left <= limit {
                break;
            }
            let line = self.lexer.line();
            self.next()?; // skip operator
            self.compiler.infix(bop, v)?;
            let mut v2 = ExpDesc::new(ExpKind::Void);
            let nextop = self.subexpr(&mut v2, right)?;
            self.compiler.posfix(bop, v, &mut v2, line)?;
            op = nextop;
        }
        self.leave_level();
        Ok(op)
    }

    /// `simpleexp`: literal, `...`, table constructor, function, or suffixed expression.
    fn simpleexp(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        match self.token {
            RawToken::Float(f) => *v = ExpDesc::new(ExpKind::KFlt(f)),
            RawToken::Int(i) => *v = ExpDesc::new(ExpKind::KInt(i)),
            RawToken::StrBorrowed(s) => *v = ExpDesc::new(ExpKind::KStr(s)),
            RawToken::StrOwned(trim) => {
                let id = self.compiler.intern_owned_str(self.lexer.decoded_str(trim));
                *v = ExpDesc::new(ExpKind::KStrOwned(id));
            }
            RawToken::Nil => *v = ExpDesc::new(ExpKind::Nil),
            RawToken::True => *v = ExpDesc::new(ExpKind::True),
            RawToken::False => *v = ExpDesc::new(ExpKind::False),
            RawToken::Dots => {
                if !self.compiler.fs().f.is_vararg() {
                    return Err(self.syntax_error(b"cannot use '...' outside a vararg function"));
                }
                let numparams = u32::from(self.compiler.fs().f.numparams);
                let pc = self.compiler.code_abc(OpCode::Vararg, 0, numparams, 1);
                *v = ExpDesc::new(ExpKind::Vararg(pc));
            }
            RawToken::LBrace => return self.constructor(v),
            RawToken::Function => {
                self.next()?;
                let line = self.lexer.line();
                return self.body(v, false, line);
            }
            _ => return self.suffixedexp(v),
        }
        self.next()
    }

    /// `primaryexp`: a name or `( expr )`.
    fn primaryexp(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        match self.token {
            RawToken::LParen => {
                let line = self.lexer.line();
                self.next()?;
                self.expr(v)?;
                self.check_match(RawToken::RParen, RawToken::LParen, line)?;
                self.compiler.dischargevars(v);
                Ok(())
            }
            RawToken::Name(name) => {
                self.next()?;
                self.compiler.buildvar(name, v)
            }
            _ => Err(self.syntax_error(b"unexpected symbol")),
        }
    }

    /// `suffixedexp`: `primaryexp { '.' NAME | '[' exp ']' | ':' NAME funcargs | funcargs }`.
    fn suffixedexp(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        self.primaryexp(v)?;
        loop {
            match self.token {
                RawToken::Dot => self.fieldsel(v)?,
                RawToken::LBracket => {
                    self.compiler.exp2anyregup(v)?;
                    let mut key = ExpDesc::new(ExpKind::Void);
                    self.yindex(&mut key)?;
                    self.compiler.indexed(v, &mut key)?;
                }
                RawToken::Colon => {
                    self.next()?; // skip ':'
                    let name = self.str_checkname()?;
                    let mut key = ExpDesc::new(ExpKind::KStr(name));
                    self.compiler.self_(v, &mut key)?;
                    self.funcargs(v)?;
                }
                RawToken::LParen
                | RawToken::StrBorrowed(_)
                | RawToken::StrOwned(_)
                | RawToken::LBrace => {
                    self.compiler.exp2nextreg(v)?;
                    self.funcargs(v)?;
                }
                _ => return Ok(()),
            }
        }
    }

    /// `fieldsel`: `['.' | ':'] NAME`.
    fn fieldsel(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        self.compiler.exp2anyregup(v)?;
        self.next()?; // skip '.' or ':'
        let name = self.str_checkname()?;
        let mut key = ExpDesc::new(ExpKind::KStr(name));
        self.compiler.indexed(v, &mut key)
    }

    /// `yindex`: `'[' expr ']'`.
    fn yindex(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        self.next()?; // skip '['
        self.expr(v)?;
        self.compiler.exp2val(v)?;
        self.check_next(RawToken::RBracket)
    }

    /// `funcargs`: `'(' [explist] ')' | constructor | STRING`.
    fn funcargs(&mut self, f: &mut ExpDesc<'a>) -> CResult {
        let line = self.lexer.line();
        let mut args = ExpDesc::new(ExpKind::Void);
        match self.token {
            RawToken::LParen => {
                self.next()?;
                if self.token != RawToken::RParen {
                    self.explist(&mut args)?;
                    if args.has_multret() {
                        self.compiler.setmultret(&mut args)?;
                    }
                }
                self.check_match(RawToken::RParen, RawToken::LParen, line)?;
            }
            RawToken::LBrace => self.constructor(&mut args)?,
            RawToken::StrBorrowed(s) => {
                args = ExpDesc::new(ExpKind::KStr(s));
                self.next()?;
            }
            RawToken::StrOwned(trim) => {
                let id = self.compiler.intern_owned_str(self.lexer.decoded_str(trim));
                args = ExpDesc::new(ExpKind::KStrOwned(id));
                self.next()?;
            }
            _ => return Err(self.syntax_error(b"function arguments expected")),
        }
        let ExpKind::NonReloc(base) = f.k else {
            unreachable!("the called function is not in a register");
        };
        let nparams = if args.has_multret() {
            MULTRET
        } else {
            if args.k != ExpKind::Void {
                self.compiler.exp2nextreg(&mut args)?;
            }
            (self.compiler.fs().freereg - (base + 1)) as i32
        };
        *f = ExpDesc::new(ExpKind::Call(self.compiler.code_abc(
            OpCode::Call,
            base,
            (nparams + 1) as u32,
            2,
        )));
        self.compiler.fixline(line);
        self.compiler.fs_mut().freereg = base + 1;
        Ok(())
    }

    /// `constructor`: `'{' [ field { sep field } [sep] ] '}'`.
    fn constructor(&mut self, t: &mut ExpDesc<'a>) -> CResult {
        let line = self.lexer.line();
        let pc = self.compiler.code_vabck(OpCode::NewTable, 0, 0, 0, 0);
        self.compiler.code(0); // space for extra arg
        let treg = self.compiler.fs().freereg;
        *t = ExpDesc::new(ExpKind::NonReloc(treg));
        self.compiler.reserveregs(1)?;
        let mut cc = ConsControl {
            v: ExpDesc::new(ExpKind::Void),
            treg,
            nh: 0,
            na: 0,
            tostore: 0,
            maxtostore: 0,
        };
        self.check_next(RawToken::LBrace)?;
        cc.maxtostore = self.compiler.maxtostore();
        while self.token != RawToken::RBrace {
            if cc.v.k != ExpKind::Void {
                self.compiler.closelistfield(&mut cc)?;
            }
            self.field(&mut cc)?;
            self.compiler.check_limit(
                cc.tostore + cc.na + cc.nh,
                MAX_CNST,
                "items in a constructor",
            )?;
            if !(self.test_next(RawToken::Comma)? || self.test_next(RawToken::Semi)?) {
                break;
            }
        }
        self.check_match(RawToken::RBrace, RawToken::LBrace, line)?;
        self.compiler.lastlistfield(&mut cc)?;
        self.compiler.settablesize(pc, treg, cc.na, cc.nh);
        Ok(())
    }

    /// `field`: `listfield | recfield`.
    fn field(&mut self, cc: &mut ConsControl<'a>) -> CResult {
        let reg = self.compiler.fs().freereg;
        let named = match self.token {
            RawToken::Name(_) => self.lookahead()? == RawToken::Assign,
            _ => false,
        };
        let mut key = if named {
            let name = self.str_checkname()?;
            ExpDesc::new(ExpKind::KStr(name))
        } else if self.token == RawToken::LBracket {
            let mut k = ExpDesc::new(ExpKind::Void);
            self.yindex(&mut k)?;
            k
        } else {
            self.expr(&mut cc.v)?;
            cc.tostore += 1;
            return Ok(());
        };
        cc.nh += 1;
        self.check_next(RawToken::Assign)?;
        let mut tab = ExpDesc::new(ExpKind::NonReloc(cc.treg));
        self.compiler.indexed(&mut tab, &mut key)?;
        let mut val = ExpDesc::new(ExpKind::Void);
        self.expr(&mut val)?;
        self.compiler.storevar(&tab, &mut val)?;
        self.compiler.fs_mut().freereg = reg;
        Ok(())
    }

    /// `body`: `'(' parlist ')' block 'end'`.
    fn body(&mut self, e: &mut ExpDesc<'a>, ismethod: bool, line: u32) -> CResult {
        self.compiler.check_addprototype()?;
        self.compiler.open_func(line);
        self.check_next(RawToken::LParen)?;
        if ismethod {
            self.compiler.new_localvar(b"self")?;
            self.compiler.adjustlocalvars(1)?;
        }
        self.parlist()?;
        self.check_next(RawToken::RParen)?;
        self.statlist()?;
        self.compiler.fs_mut().f.lastlinedefined = self.lexer.line();
        self.check_match(RawToken::End, RawToken::Function, line)?;
        self.compiler.codeclosure(e)?;
        let f = self.compiler.close_func()?;
        self.compiler.fs_mut().f.protos.push(f);
        Ok(())
    }

    /// `parlist`: `[ {NAME ','} (NAME | '...' [NAME]) ]`.
    fn parlist(&mut self) -> CResult {
        let mut nparams = 0u32;
        let mut isvararg = false;
        if self.token != RawToken::RParen {
            loop {
                match self.token {
                    RawToken::Name(name) => {
                        self.next()?;
                        self.compiler.new_localvar(name)?;
                        nparams += 1;
                    }
                    RawToken::Dots => {
                        self.next()?;
                        isvararg = true;
                        if let RawToken::Name(name) = self.token {
                            self.next()?;
                            self.compiler.new_varkind(Some(name), VarKind::VaVar)?;
                        } else {
                            self.compiler.new_localvar(b"(vararg table)")?;
                        }
                        break;
                    }
                    _ => return Err(self.syntax_error(b"<name> or '...' expected")),
                }
                if !self.test_next(RawToken::Comma)? {
                    break;
                }
            }
        }
        self.compiler.adjustlocalvars(nparams)?;
        let nactvar = self.compiler.fs().nactvar;
        self.compiler.fs_mut().f.numparams = nactvar as u8;
        if isvararg {
            self.compiler.setvararg();
            self.compiler.adjustlocalvars(1)?;
        }
        let nactvar = self.compiler.fs().nactvar;
        self.compiler.reserveregs(nactvar as i32)
    }
}

#[inline]
fn unary_op(token: RawToken<'_>) -> Option<UnOp> {
    Some(match token {
        RawToken::Not => UnOp::Not,
        RawToken::Minus => UnOp::Minus,
        RawToken::Tilde => UnOp::BNot,
        RawToken::Hash => UnOp::Len,
        _ => return None,
    })
}

#[inline]
fn binary_op(token: RawToken<'_>) -> Option<BinOp> {
    Some(match token {
        RawToken::Plus => BinOp::Add,
        RawToken::Minus => BinOp::Sub,
        RawToken::Star => BinOp::Mul,
        RawToken::Percent => BinOp::Mod,
        RawToken::Caret => BinOp::Pow,
        RawToken::Slash => BinOp::Div,
        RawToken::IDiv => BinOp::IDiv,
        RawToken::Amp => BinOp::BAnd,
        RawToken::Pipe => BinOp::BOr,
        RawToken::Tilde => BinOp::BXor,
        RawToken::Shl => BinOp::Shl,
        RawToken::Shr => BinOp::Shr,
        RawToken::Concat => BinOp::Concat,
        RawToken::Ne => BinOp::Ne,
        RawToken::Eq => BinOp::Eq,
        RawToken::Lt => BinOp::Lt,
        RawToken::Le => BinOp::Le,
        RawToken::Gt => BinOp::Gt,
        RawToken::Ge => BinOp::Ge,
        RawToken::And => BinOp::And,
        RawToken::Or => BinOp::Or,
        _ => return None,
    })
}

#[inline]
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
