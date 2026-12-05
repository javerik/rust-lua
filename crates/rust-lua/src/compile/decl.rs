//! Declarations: `local` (`localstat` and `adjust_assign`), `global` and
//! `global function` (`globalstat`, `globalfunc` and their helpers in
//! `lparser.c`).

use alloc::vec::Vec;

use super::code::{ExpDesc, ExpKind};
use super::opcodes::OpCode;
use super::proto::VarKind;
use super::{CResult, Compiler};
use crate::parse::ast::{Attrib, AttribName, ExpList, FuncBody, GlobalDecl, Name};

impl<'a> Compiler<'a> {
    /// `local [attrib] name [attrib] {, name [attrib]} [= explist]`, after
    /// `local` (`localstat`).
    pub(super) fn localstat(
        &mut self,
        attrib: Option<Attrib>,
        names: &'a [AttribName],
        values: &'a ExpList,
    ) -> CResult {
        let mut toclose = None;
        let mut lastidx = 0;
        for name in names {
            self.lastline = name.end_line;
            let kind = match name.effective(attrib) {
                None => VarKind::Reg,
                Some(Attrib::Const) => VarKind::Const,
                Some(Attrib::Close) => VarKind::ToClose,
            };
            lastidx = self.new_varkind(Some(&name.name.name), kind)?;
            if kind == VarKind::ToClose {
                toclose = Some(lastidx);
            }
        }
        let nvars = names.len() as u32;
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = if values.is_empty() {
            0
        } else {
            self.explist(values, &mut e)?
        };
        // Only the last initializer remains an expression descriptor. Like
        // the reference, only its matching final <const> can avoid a register.
        let constant = if nvars == nexps && self.getlocalvardesc(lastidx).kind == VarKind::Const {
            self.exp2const(&e)
        } else {
            None
        };
        if let Some(k) = constant {
            let var = self.getlocalvardesc(lastidx);
            var.kind = VarKind::CompileTimeConst;
            var.k = k;
            self.adjustlocalvars(nvars - 1)?;
            self.fs_mut().nactvar += 1;
        } else {
            self.adjust_assign(nvars, nexps, &mut e)?;
            self.adjustlocalvars(nvars)?;
        }
        self.checktoclose(toclose);
        Ok(())
    }

    /// Registers the to-be-closed local at variable `level`, if any
    /// (`checktoclose`). `reglevel` skips globals and compile-time constants.
    pub(super) fn checktoclose(&mut self, level: Option<u32>) {
        if let Some(level) = level {
            self.marktobeclosed();
            self.code_abc(OpCode::Tbc, self.reglevel(level), 0, 0);
        }
    }

    /// Adjusts the `nexps` values of an expression list, whose last
    /// expression is `e`, to `nvars` values (`adjust_assign`): a last call
    /// or `...` provides the missing ones, otherwise they are nil; extra
    /// values are dropped.
    pub(super) fn adjust_assign(&mut self, nvars: u32, nexps: u32, e: &mut ExpDesc<'a>) -> CResult {
        let needed = nvars as i32 - nexps as i32; // extra values needed
        self.checkstack(needed)?;
        if e.has_multret() {
            let extra = (needed + 1).max(0); // the last expression itself counts
            self.setreturns(e, extra)?;
        } else {
            if e.k != ExpKind::Void {
                self.exp2nextreg(e)?; // close the last expression
            }
            if needed > 0 {
                let freereg = self.fs().freereg;
                self.nil(freereg, needed as u32); // complete with nils
            }
        }
        if needed > 0 {
            self.reserveregs(needed) // registers for the extra values
        } else {
            let fs = self.fs_mut();
            fs.freereg = (fs.freereg as i32 + needed) as u32; // remove the extra values
            Ok(())
        }
    }

    /// `global [attrib] *` or `global [attrib] name [attrib] {, …} [=
    /// explist]`, after `global` (`globalstat`); `line` is the statement's
    /// line.
    pub(super) fn globalstat(
        &mut self,
        attrib: Option<Attrib>,
        decl: &'a GlobalDecl,
        _line: u32,
    ) -> CResult {
        let kind = |attrib| match attrib {
            Some(Attrib::Const) => VarKind::GlobalConst,
            None => VarKind::Global,
            Some(Attrib::Close) => unreachable!("global <close> rejected by parser"),
        };
        match decl {
            GlobalDecl::All => {
                self.new_varkind(None, kind(attrib))?;
                self.fs_mut().nactvar += 1;
            }
            GlobalDecl::Names {
                names,
                values,
                assign_line,
                values_line,
            } => {
                for name in names {
                    self.lastline = name.end_line;
                    self.new_varkind(Some(&name.name.name), kind(name.effective(attrib)))?;
                }
                if !values.is_empty() {
                    self.lastline = *assign_line;
                    self.initglobal(names, values, *values_line)?;
                }
                // Global declarations have scope descriptors, but no registers
                // or local debug information. Activate them after initialization.
                self.fs_mut().nactvar += names.len() as u32;
            }
        }
        Ok(())
    }

    /// Builds global targets, reads the initializers, then checks and stores
    /// in reverse order (`initglobal`). The reference's recursion is a vector
    /// here, preserving register allocation without growing the Rust stack.
    fn initglobal(&mut self, names: &'a [AttribName], values: &'a ExpList, line: u32) -> CResult {
        let mut targets = Vec::with_capacity(names.len());
        for name in names {
            let mut var = ExpDesc::new(ExpKind::Void);
            self.buildglobal(&name.name.name, &mut var)?;
            targets.push(var);
        }
        let mut e = ExpDesc::new(ExpKind::Void);
        let nexps = self.explist(values, &mut e)?;
        self.adjust_assign(names.len() as u32, nexps, &mut e)?;
        for (name, var) in names.iter().zip(&targets).rev() {
            self.checkglobal(&name.name.name, line)?;
            let mut top = ExpDesc::new(ExpKind::NonReloc(self.fs().freereg - 1));
            self.storevar(var, &mut top)?;
        }
        Ok(())
    }

    /// Checks the current environment entry before a global is initialized
    /// (`checkglobal`), independently of its pending store target.
    pub(super) fn checkglobal(&mut self, name: &'a [u8], line: u32) -> CResult {
        let mut var = ExpDesc::new(ExpKind::Void);
        self.buildglobal(name, &mut var)?;
        let k = match var.k {
            ExpKind::IndexUp(ind)
            | ExpKind::IndexStr(ind)
            | ExpKind::Indexed(ind)
            | ExpKind::VargInd(ind) => ind.keystr,
            _ => unreachable!("global target must be indexed"),
        };
        self.codecheckglobal(&mut var, k as i32, line)
    }

    /// `global function name body`, after `global function` (`globalfunc`);
    /// `line` is the statement's line.
    pub(super) fn globalfunc(&mut self, name: &'a Name, body: &'a FuncBody, line: u32) -> CResult {
        self.lastline = name.line;
        self.new_varkind(Some(&name.name), VarKind::Global)?;
        self.fs_mut().nactvar += 1;
        let mut var = ExpDesc::new(ExpKind::Void);
        self.buildglobal(&name.name, &mut var)?;
        let mut b = ExpDesc::new(ExpKind::Void);
        self.body(body, &mut b)?;
        self.checkglobal(&name.name, line)?;
        self.storevar(&var, &mut b)?;
        self.fixline(line);
        Ok(())
    }
}
