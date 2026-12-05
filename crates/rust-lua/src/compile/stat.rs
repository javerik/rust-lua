//! Statements and blocks (`statlist`, `block`, `statement` and the
//! statement rules of `lparser.c`, except the declarations in `decl.rs`).
//!
//! Declarations are delegated to `decl.rs`; labels are resolved by
//! `label.rs` when their block ends.

use alloc::vec::Vec;

use super::code::{ExpDesc, ExpKind, MULTRET, NO_JUMP};
use super::opcodes::{MAXARG_BX, OpCode, set_arg_bx, set_arg_c, set_opcode};
use super::proto::VarKind;
use super::{BREAK, CResult, Compiler};
use crate::parse::ast::{Block, ExpList, Expr, FuncBody, FuncName, IfClause, Name, Return, Stat};

impl<'a> Compiler<'a> {
    /// Compiles the statements of `block` in the current block (`statlist`)
    /// and moves [`lastline`](Compiler::lastline) to the block's end.
    pub(super) fn statlist(&mut self, block: &'a Block) -> CResult {
        self.statlist_until(block, false)
    }

    /// `labelstat` consumes a run of no-op labels recursively, creating
    /// them in reverse order. `until` keeps end labels inside repeat locals.
    fn statlist_until(&mut self, block: &'a Block, until: bool) -> CResult {
        let mut i = 0;
        while i < block.stats.len() {
            if matches!(block.stats[i], Stat::Label { .. }) {
                let first = i;
                while i < block.stats.len() && matches!(block.stats[i], Stat::Label { .. }) {
                    i += 1;
                }
                let last = i == block.stats.len() && block.ret.is_none() && !until;
                for stat in block.stats[first..i].iter().rev() {
                    if let Stat::Label {
                        name,
                        line,
                        end_line,
                    } = stat
                    {
                        self.lastline = *end_line;
                        self.checkrepeated(&name.name)?;
                        self.createlabel(&name.name, *line, last)?;
                    }
                }
            } else {
                self.statement(&block.stats[i])?;
                i += 1;
            }
        }
        if let Some(ret) = &block.ret {
            self.retstat(ret)?;
            self.free_statement_registers();
        }
        self.lastline = block.end_line;
        Ok(())
    }

    /// Compiles `block` as a block of its own (`block`).
    pub(super) fn block(&mut self, block: &'a Block) -> CResult {
        self.enterblock(0);
        self.statlist(block)?;
        self.leaveblock()
    }

    /// Compiles one statement (`statement`).
    pub(super) fn statement(&mut self, stat: &'a Stat) -> CResult {
        match stat {
            Stat::Do { block, line } => {
                self.lastline = *line; // after `do`
                self.block(block)?;
            }
            Stat::Local {
                attrib,
                names,
                values,
                line,
            } => {
                self.lastline = *line; // after `local`
                self.localstat(*attrib, names, values)?;
            }
            Stat::Global { attrib, decl, line } => self.globalstat(*attrib, decl, *line)?,
            Stat::GlobalFunction { name, body, line } => self.globalfunc(name, body, *line)?,
            Stat::Call { call, .. } => {
                let mut e = ExpDesc::new(ExpKind::Void);
                self.expr(call, &mut e)?;
                let ExpKind::Call(pc) = e.k else {
                    unreachable!("call statement")
                };
                set_arg_c(self.instruction(pc), 1); // no results
            }
            Stat::Assign {
                targets, values, ..
            } => self.restassign(targets, values)?,
            Stat::While { cond, block, line } => self.whilestat(cond, block, *line)?,
            Stat::Repeat { block, cond, line } => self.repeatstat(block, cond, *line)?,
            Stat::If {
                clauses,
                else_block,
                ..
            } => self.ifstat(clauses, else_block.as_ref())?,
            Stat::NumericFor {
                var,
                start,
                limit,
                step,
                do_line,
                block,
                line,
            } => {
                self.enterblock(1);
                self.lastline = var.line;
                let base = self.fs().freereg;
                self.new_localvar(b"(for state)")?;
                self.new_localvar(b"(for state)")?;
                self.new_varkind(Some(&var.name), VarKind::Const)?;
                self.exp1(start)?;
                self.exp1(limit)?;
                if let Some(step) = step {
                    self.exp1(step)?;
                } else {
                    let reg = self.fs().freereg;
                    self.int(reg, 1)?;
                    self.reserveregs(1)?;
                }
                self.adjustlocalvars(2)?;
                self.lastline = *do_line;
                self.forbody(base, *line, 1, false, block)?;
                self.leaveblock()?;
            }
            Stat::GenericFor {
                names,
                exprs,
                exprs_line,
                do_line,
                block,
                end_line,
                ..
            } => {
                self.forlist(names, exprs, *exprs_line, *do_line, block, *end_line)?;
            }
            Stat::Function { name, body, line } => self.funcstat(name, body, *line)?,
            Stat::LocalFunction { name, body, .. } => self.localfunc(name, body)?,
            Stat::Label {
                name,
                line,
                end_line,
            } => {
                self.lastline = *end_line;
                self.checkrepeated(&name.name)?;
                self.createlabel(&name.name, *line, false)?;
            }
            Stat::Goto { name, line } => {
                self.lastline = name.line;
                self.newgotoentry(&name.name, *line)?;
            }
            Stat::Break { line } => {
                self.lastline = *line;
                self.breakstat(*line)?;
            }
        }
        self.free_statement_registers();
        Ok(())
    }

    /// Frees the registers of a finished statement (the end of
    /// `statement`).
    pub(super) fn free_statement_registers(&mut self) {
        let nvarstack = self.nvarstack();
        let fs = self.fs_mut();
        debug_assert!(
            u32::from(fs.f.maxstacksize) >= fs.freereg && fs.freereg >= nvarstack,
            "registers out of balance"
        );
        fs.freereg = nvarstack;
    }

    /// `return [explist] [';']` (`retstat`). A single call in tail position
    /// becomes a tail call, unless a to-be-closed variable is in scope.
    fn retstat(&mut self, ret: &'a Return) -> CResult {
        self.lastline = ret.line; // after `return`
        let mut first = self.nvarstack(); // the first register returned
        let nret = if ret.values.is_empty() {
            0
        } else {
            let mut e = ExpDesc::new(ExpKind::Void);
            let n = self.explist(&ret.values, &mut e)?;
            if e.has_multret() {
                self.setmultret(&mut e)?;
                if let ExpKind::Call(pc) = e.k {
                    let insidetbc = self.fs().blocks.last().is_some_and(|bl| bl.insidetbc);
                    if n == 1 && !insidetbc {
                        set_opcode(self.instruction(pc), OpCode::TailCall);
                        debug_assert_eq!(
                            super::opcodes::arg_a(*self.instruction(pc)),
                            self.nvarstack()
                        );
                    }
                }
                MULTRET // return all values
            } else if n == 1 {
                first = self.exp2anyreg(&mut e)?; // can use the original register
                1
            } else {
                self.exp2nextreg(&mut e)?; // the values go to the top of the stack
                debug_assert_eq!(n, self.fs().freereg - first);
                n as i32
            }
        };
        self.ret(first, nret)
    }
}

impl<'a> Compiler<'a> {
    /// Multiple assignment (`restassign`), with iterative traversal of the
    /// left-hand side and reverse stores, as in the recursive reference.
    fn restassign(&mut self, targets: &'a [Expr], values: &'a ExpList) -> CResult {
        let mut vars = Vec::with_capacity(targets.len());
        for target in targets {
            let mut v = ExpDesc::new(ExpKind::Void);
            self.expr(target, &mut v)?;
            debug_assert!(v.is_var());
            if !v.is_indexed() {
                self.check_conflict(&mut vars, &v)?;
            }
            self.check_readonly(&mut v)?;
            vars.push(v);
        }
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = self.explist(values, &mut e)?;
        if nexps == vars.len() as u32 {
            self.setoneret(&mut e);
            self.storevar(&vars.pop().expect("assignment target"), &mut e)?;
        } else {
            self.adjust_assign(vars.len() as u32, nexps, &mut e)?;
        }
        for var in vars.iter().rev() {
            let mut e = ExpDesc::new(ExpKind::NonReloc(self.fs().freereg - 1));
            self.storevar(var, &mut e)?;
        }
        Ok(())
    }

    /// Saves a local/upvalue used by earlier indexed targets before it is
    /// overwritten (`check_conflict`).
    pub(super) fn check_conflict(&mut self, vars: &mut [ExpDesc<'a>], v: &ExpDesc<'a>) -> CResult {
        let extra = self.fs().freereg;
        let mut conflict = false;
        for lhs in vars.iter_mut().rev() {
            match &mut lhs.k {
                ExpKind::IndexUp(ind) => {
                    if v.k == ExpKind::Upval(ind.t) {
                        conflict = true;
                        ind.t = extra;
                        lhs.k = ExpKind::IndexStr(*ind);
                    }
                }
                ExpKind::Indexed(ind)
                | ExpKind::VargInd(ind)
                | ExpKind::IndexStr(ind)
                | ExpKind::IndexI(ind) => {
                    if let ExpKind::Local { ridx, .. } = v.k {
                        if ind.t == ridx {
                            conflict = true;
                            ind.t = extra;
                        }
                    }
                }
                _ => {}
            }
            if let (ExpKind::Indexed(ind), ExpKind::Local { ridx, .. }) = (&mut lhs.k, v.k) {
                if ind.idx == ridx {
                    conflict = true;
                    ind.idx = extra;
                }
            }
        }
        if conflict {
            match v.k {
                ExpKind::Local { ridx, .. } => {
                    self.code_abc(OpCode::Move, extra, ridx, 0);
                }
                ExpKind::Upval(idx) => {
                    self.code_abc(OpCode::GetUpval, extra, idx, 0);
                }
                _ => unreachable!("conflicting variable"),
            }
            self.reserveregs(1)?;
        }
        Ok(())
    }

    /// Condition's false jump list (`cond`).
    fn cond(&mut self, cond: &'a Expr) -> CResult<i32> {
        let mut e = ExpDesc::new(ExpKind::Void);
        self.expr(cond, &mut e)?;
        if e.k == ExpKind::Nil {
            e.k = ExpKind::False;
        }
        self.goiftrue(&mut e)?;
        Ok(e.f)
    }

    /// `while cond do block end` (`whilestat`).
    fn whilestat(&mut self, cond: &'a Expr, block: &'a Block, line: u32) -> CResult {
        self.lastline = line;
        let start = self.getlabel();
        let exit = self.cond(cond)?;
        self.enterblock(1);
        self.block(block)?;
        let back = self.jump();
        self.patchlist(back, start)?;
        self.leaveblock()?;
        self.patchtohere(exit)
    }

    /// `repeat block until cond`, testing inside the locals' scope and
    /// closing upvalues on both paths (`repeatstat`).
    fn repeatstat(&mut self, block: &'a Block, cond: &'a Expr, line: u32) -> CResult {
        let start = self.getlabel();
        self.enterblock(1);
        self.enterblock(0);
        self.lastline = line;
        self.statlist_until(block, true)?;
        let mut repeat = self.cond(cond)?;
        let scope = *self.fs().blocks.last().expect("repeat scope");
        if scope.upval {
            let exit = self.jump();
            self.patchtohere(repeat)?;
            self.code_abc(OpCode::Close, self.reglevel(scope.nactvar), 0, 0);
            repeat = self.jump();
            self.patchtohere(exit)?;
        }
        self.patchlist(repeat, start)?;
        self.leaveblock()?;
        self.leaveblock()
    }

    /// `ifstat` and `test_then_block`: false lists enter the next clause,
    /// escape lists skip the remaining clauses.
    fn ifstat(&mut self, clauses: &'a [IfClause], otherwise: Option<&'a Block>) -> CResult {
        let mut escape = NO_JUMP;
        for (i, clause) in clauses.iter().enumerate() {
            let exit = self.cond(&clause.cond)?;
            self.block(&clause.block)?;
            if i + 1 < clauses.len() || otherwise.is_some() {
                let jump = self.jump();
                self.concat(&mut escape, jump)?;
            }
            self.patchtohere(exit)?;
        }
        if let Some(block) = otherwise {
            self.block(block)?;
        }
        self.patchtohere(escape)
    }

    /// Puts a single expression at the stack top (`exp1`).
    fn exp1(&mut self, expr: &'a Expr) -> CResult {
        let mut e = ExpDesc::new(ExpKind::Void);
        self.expr(expr, &mut e)?;
        self.exp2nextreg(&mut e)
    }

    /// Patches the unsigned offset of a for-loop instruction (`fixforjump`).
    pub(super) fn fixforjump(&mut self, pc: i32, dest: i32, back: bool) -> CResult {
        let offset = if back { pc + 1 - dest } else { dest - (pc + 1) };
        if offset < 0 || offset as u32 > MAXARG_BX {
            return Err(self.sem_error(b"control structure too long"));
        }
        set_arg_bx(self.instruction(pc), offset as u32);
        Ok(())
    }

    /// The shared numeric/generic loop body (`forbody`).
    fn forbody(
        &mut self,
        base: u32,
        line: u32,
        nvars: u32,
        generic: bool,
        block: &'a Block,
    ) -> CResult {
        let prep = self.code_abx(
            if generic {
                OpCode::TForPrep
            } else {
                OpCode::ForPrep
            },
            base,
            0,
        );
        self.fs_mut().freereg -= 1;
        self.enterblock(0);
        self.adjustlocalvars(nvars)?;
        self.reserveregs(nvars as i32)?;
        self.block(block)?;
        self.leaveblock()?;
        let target = self.getlabel();
        self.fixforjump(prep, target, false)?;
        if generic {
            self.code_abc(OpCode::TForCall, base, 0, nvars);
            self.fixline(line);
        }
        let end = self.code_abx(
            if generic {
                OpCode::TForLoop
            } else {
                OpCode::ForLoop
            },
            base,
            0,
        );
        self.fixforjump(end, prep + 1, true)?;
        self.fixline(line);
        Ok(())
    }

    /// Generic `for` (`forlist`, `forstat`), including its implicit closing
    /// slot. Only the first named variable is the read-only control variable.
    fn forlist(
        &mut self,
        names: &'a [Name],
        exprs: &'a ExpList,
        line: u32,
        do_line: u32,
        block: &'a Block,
        end_line: u32,
    ) -> CResult {
        self.enterblock(1);
        self.lastline = names[0].line;
        let base = self.fs().freereg;
        for _ in 0..3 {
            self.new_localvar(b"(for state)")?;
        }
        self.new_varkind(Some(&names[0].name), VarKind::Const)?;
        for name in &names[1..] {
            self.lastline = name.line;
            self.new_localvar(&name.name)?;
        }
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = self.explist(exprs, &mut e)?;
        self.adjust_assign(4, nexps, &mut e)?;
        self.adjustlocalvars(3)?;
        self.marktobeclosed();
        self.checkstack(2)?;
        self.lastline = do_line;
        self.forbody(base, line, names.len() as u32, true, block)?;
        self.lastline = end_line;
        self.leaveblock()
    }

    /// Named function definition (`funcname`, `funcstat`).
    fn funcstat(&mut self, name: &'a FuncName, body: &'a FuncBody, line: u32) -> CResult {
        let mut var = ExpDesc::new(ExpKind::Void);
        self.singlevar(&name.path[0], &mut var)?;
        for field in name.path[1..].iter().chain(name.method.iter()) {
            self.fieldsel(&mut var, field)?;
        }
        self.check_readonly(&mut var)?;
        let mut closure = ExpDesc::new(ExpKind::Void);
        self.body(body, &mut closure)?;
        self.storevar(&var, &mut closure)?;
        self.fixline(line);
        Ok(())
    }

    /// Recursive local function; its debug scope starts after the closure
    /// instruction (`localfunc`).
    fn localfunc(&mut self, name: &'a Name, body: &'a FuncBody) -> CResult {
        let vidx = self.fs().nactvar;
        self.lastline = name.line;
        self.new_localvar(&name.name)?;
        self.adjustlocalvars(1)?;
        let mut e = ExpDesc::new(ExpKind::Void);
        self.body(body, &mut e)?;
        let pc = self.pc() as u32;
        self.localdebuginfo(vidx)
            .expect("local function debug info")
            .startpc = pc;
        Ok(())
    }

    /// `breakstat`: marks the nearest loop and emits a goto to its exit.
    pub(super) fn breakstat(&mut self, line: u32) -> CResult {
        let bl = self
            .fs_mut()
            .blocks
            .iter_mut()
            .rev()
            .find(|bl| bl.isloop != 0)
            .expect("parser checked break");
        bl.isloop = 2;
        self.newgotoentry(BREAK, line)
    }
}
