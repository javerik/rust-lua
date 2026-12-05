//! Variable declarations and name resolution (the variable functions of
//! `lparser.c`): local variables and their debug information, upvalues
//! across any nesting depth, globals through `_ENV`, and the check for
//! read-only variables.
//!
//! Variables are referred to by their index among the active variables of
//! their function (`vidx`, relative to
//! [`FuncState::firstlocal`](super::FuncState::firstlocal)), or by
//! their absolute index in [`Compiler::actvar`] where noted.

use alloc::rc::Rc;
use alloc::vec::Vec;

use super::code::{ExpDesc, ExpKind, Ind, KValue};
use super::proto::{Constant, LocVar, PF_VATAB, UpvalDesc, VarKind};
use super::{CResult, Compiler, ENV, MAXUPVAL, MAXVARS, SHRT_MAX, Vardesc};
use crate::parse::ast::Name;

impl<'a> Compiler<'a> {
    /// Declares a variable `name` of `kind` (`None` for `global *`) and
    /// returns its index in the function (`new_varkind`). It becomes active
    /// with [`adjustlocalvars`](Self::adjustlocalvars).
    pub(super) fn new_varkind(&mut self, name: Option<&'a [u8]>, kind: VarKind) -> CResult<u32> {
        self.check_grow(self.actvar.len() + 1, SHRT_MAX, "variable declarations")?;
        let tag = match name {
            Some(n) => {
                if kind.is_global() || n == ENV {
                    self.has_env_decl = true;
                }
                super::name_tag(n)
            }
            None => {
                self.has_env_decl = true;
                0
            }
        };
        self.actvar.push(Vardesc {
            kind,
            ridx: 0,
            pidx: 0,
            name_tag: tag,
            name,
            k: KValue::Nil,
        });
        Ok((self.actvar.len() - 1 - self.fs().firstlocal) as u32)
    }

    /// Declares a regular local variable (`new_localvar`).
    pub(super) fn new_localvar(&mut self, name: &'a [u8]) -> CResult<u32> {
        self.new_varkind(Some(name), VarKind::Reg)
    }

    /// The declaration of variable `vidx` of the current function
    /// (`getlocalvardesc`).
    pub(super) fn getlocalvardesc(&mut self, vidx: u32) -> &mut Vardesc<'a> {
        let first = self.fs().firstlocal;
        &mut self.actvar[first + vidx as usize]
    }

    /// The declaration of variable `vidx` of function `fsi`.
    fn vardesc_in(&self, fsi: usize, vidx: u32) -> &Vardesc<'a> {
        &self.actvar[self.funcs[fsi].firstlocal + vidx as usize]
    }

    /// The first register above the variables below level `nvar`: one more
    /// than the register of the highest variable below `nvar` that is in a
    /// register (`reglevel`).
    pub(super) fn reglevel(&self, nvar: u32) -> u32 {
        let fsi = self.funcs.len() - 1;
        (0..nvar)
            .rev()
            .map(|v| self.vardesc_in(fsi, v))
            .find(|vd| vd.kind.in_reg())
            .map_or(0, |vd| vd.ridx + 1)
    }

    /// The number of registers holding the current function's variables
    /// (`luaY_nvarstack`).
    pub(super) fn nvarstack(&self) -> u32 {
        self.reglevel(self.fs().nactvar)
    }

    /// The debug information of variable `vidx`, if it has one; constants
    /// have none (`localdebuginfo`).
    pub(super) fn localdebuginfo(&mut self, vidx: u32) -> Option<&mut LocVar> {
        let vd = *self.getlocalvardesc(vidx);
        if !vd.kind.in_reg() {
            return None;
        }
        let locvars = &mut self.fs_mut().f.locvars;
        debug_assert!((vd.pidx as usize) < locvars.len());
        locvars.get_mut(vd.pidx as usize)
    }

    /// Fails if `e` is a read-only variable; an assignment to an index of
    /// the vararg parameter makes the function use a real vararg table
    /// (`check_readonly`).
    pub(super) fn check_readonly(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        let ro_global = |c: &Self, ind: Ind| -> Option<Vec<u8>> {
            if !ind.ro {
                return None;
            }
            match &c.fs().f.constants[ind.keystr as usize] {
                Constant::Str(name) => Some(name.to_vec()),
                k => unreachable!("global name {k:?}"),
            }
        };
        let varname: Option<Vec<u8>> = match e.k {
            ExpKind::Const(info) => self.actvar[info as usize].name.map(<[u8]>::to_vec),
            ExpKind::Local { vidx, .. } | ExpKind::VargVar { vidx, .. } => {
                let vd = *self.getlocalvardesc(vidx);
                if vd.kind != VarKind::Reg {
                    vd.name.map(<[u8]>::to_vec)
                } else {
                    None
                }
            }
            ExpKind::Upval(idx) => {
                let up = &self.fs().f.upvalues[idx as usize];
                (up.kind != VarKind::Reg).then(|| up.name.as_deref().unwrap_or_default().to_vec())
            }
            ExpKind::VargInd(ind) => {
                self.fs_mut().f.flag |= PF_VATAB; // the function needs a vararg table
                e.k = ExpKind::Indexed(ind);
                ro_global(self, ind)
            }
            ExpKind::IndexUp(ind) | ExpKind::IndexStr(ind) | ExpKind::Indexed(ind) => {
                ro_global(self, ind)
            }
            _ => {
                debug_assert!(matches!(e.k, ExpKind::IndexI(_)));
                None // an integer index cannot be read-only
            }
        };
        match varname {
            Some(name) => {
                let mut msg = Vec::from(b"attempt to assign to const variable '".as_slice());
                msg.extend_from_slice(&name);
                msg.push(b'\'');
                Err(self.sem_error(&msg))
            }
            None => Ok(()),
        }
    }

    /// Starts the scope of the last `nvars` declared variables
    /// (`adjustlocalvars`).
    pub(super) fn adjustlocalvars(&mut self, nvars: u32) -> CResult {
        let mut reglevel = self.nvarstack();
        for _ in 0..nvars {
            let vidx = self.fs().nactvar;
            self.fs_mut().nactvar += 1;
            let name = self.getlocalvardesc(vidx).name;
            let pidx = self.registerlocalvar(name.expect("local without a name"))?;
            let var = self.getlocalvardesc(vidx);
            var.ridx = reglevel;
            var.pidx = pidx;
            reglevel += 1;
            self.check_limit(reglevel, MAXVARS, "local variables")?;
        }
        Ok(())
    }

    /// Adds debug information for a variable that starts here
    /// (`registerlocalvar`).
    pub(super) fn registerlocalvar(&mut self, name: &'a [u8]) -> CResult<u32> {
        let n = self.fs().f.locvars.len();
        self.check_grow(n, SHRT_MAX, "local variables")?;
        let startpc = self.pc() as u32;
        self.fs_mut().f.locvars.push(LocVar {
            name: Rc::from(name),
            startpc,
            endpc: 0,
        });
        Ok(n as u32)
    }

    /// Ends the scope of the variables above level `tolevel`, recording
    /// where their debug information ends (`removevars`).
    pub(super) fn removevars(&mut self, tolevel: u32) {
        let pc = self.pc() as u32;
        let nactvar = self.fs().nactvar;
        for vidx in (tolevel..nactvar).rev() {
            if let Some(var) = self.localdebuginfo(vidx) {
                var.endpc = pc;
            }
        }
        let len = self.actvar.len() - (nactvar - tolevel) as usize;
        self.actvar.truncate(len);
        self.fs_mut().nactvar = tolevel;
    }

    /// The index of the upvalue `name` of function `fsi`, if it has one
    /// (`searchupvalue`).
    #[inline]
    fn searchupvalue(&self, fsi: usize, name: &[u8]) -> Option<u32> {
        let n_len = name.len();
        let first_byte = name.first().copied();
        for (i, up) in self.funcs[fsi].f.upvalues.iter().enumerate() {
            if let Some(uname) = &up.name {
                if uname.len() == n_len
                    && uname.first().copied() == first_byte
                    && uname.as_ref() == name
                {
                    return Some(i as u32);
                }
            }
        }
        None
    }

    /// Checks that function `fsi` can have another upvalue (the limit of
    /// `allocupvalue`).
    pub(super) fn allocupvalue(&self, fsi: usize) -> CResult {
        let nups = self.funcs[fsi].f.upvalues.len() as u32;
        if nups + 1 > MAXUPVAL {
            return Err(self.error_limit_in(fsi, MAXUPVAL, "upvalues"));
        }
        Ok(())
    }

    /// Adds the upvalue `name` to function `fsi` for `v`, a local or an
    /// upvalue of the enclosing function, and returns its index
    /// (`newupvalue`).
    fn newupvalue(&mut self, fsi: usize, name: &'a [u8], v: &ExpDesc<'a>) -> CResult<u32> {
        self.allocupvalue(fsi)?;
        let prev = fsi - 1;
        let up = match v.k {
            ExpKind::Local { ridx, vidx } => {
                let vd = self.vardesc_in(prev, vidx);
                debug_assert_eq!(vd.name, Some(name));
                UpvalDesc {
                    name: Some(Rc::from(name)),
                    instack: true,
                    idx: ridx as u8,
                    kind: vd.kind,
                }
            }
            ExpKind::Upval(info) => {
                let outer = &self.funcs[prev].f.upvalues[info as usize];
                debug_assert_eq!(outer.name.as_deref(), Some(name));
                UpvalDesc {
                    name: Some(Rc::from(name)),
                    instack: false,
                    idx: info as u8,
                    kind: outer.kind,
                }
            }
            k => unreachable!("upvalue for {k:?}"),
        };
        let upvalues = &mut self.funcs[fsi].f.upvalues;
        upvalues.push(up);
        Ok(upvalues.len() as u32 - 1)
    }

    /// Looks for an active variable `n` in function `fsi` and sets `var` to
    /// it (`searchvar`). Returns whether it was found.
    ///
    /// While searching, `var` is a [`Global`](ExpKind::Global) whose payload
    /// tracks the `global` declarations passed: -1 while the implicit
    /// `global *` is in force, -2 once a `global` declaration of other
    /// names ended it, or the absolute index of the innermost collective
    /// declaration (`global *`).
    #[inline]
    fn searchvar(&self, fsi: usize, n: &'a [u8], var: &mut ExpDesc<'a>) -> bool {
        let fs = &self.funcs[fsi];
        let first = fs.firstlocal;
        let actvars = &self.actvar[first..first + fs.nactvar as usize];
        let tag = super::name_tag(n);
        for (i, vd) in actvars.iter().enumerate().rev() {
            let abs = (first + i) as i32;
            if vd.name_tag == tag {
                if let Some(vname) = vd.name {
                    if vname == n {
                        if vd.kind.is_global() {
                            *var = ExpDesc::new(ExpKind::Global(abs));
                            return true;
                        }
                        *var = if vd.kind == VarKind::CompileTimeConst {
                            ExpDesc::new(ExpKind::Const(abs as u32))
                        } else if vd.kind == VarKind::VaVar {
                            ExpDesc::new(ExpKind::VargVar {
                                ridx: vd.ridx,
                                vidx: i as u32,
                            })
                        } else {
                            ExpDesc::new(ExpKind::Local {
                                ridx: vd.ridx,
                                vidx: i as u32,
                            })
                        };
                        return true;
                    }
                }
            }
            if vd.kind.is_global() {
                let ExpKind::Global(info) = &mut var.k else {
                    unreachable!("searching from a non-global");
                };
                match vd.name {
                    // a collective declaration: the first one counts
                    None => {
                        if *info < 0 {
                            *info = abs;
                        }
                    }
                    // another declaration ends the implicit `global *`
                    Some(_) => {
                        if *info == -1 {
                            *info = -2;
                        }
                    }
                }
            }
        }
        false
    }

    /// Marks the block of function `fsi` where the variable at `level` was
    /// declared, so it closes its upvalues (`markupval`).
    fn markupval(&mut self, fsi: usize, level: u32) {
        let fs = &mut self.funcs[fsi];
        let bl = fs
            .blocks
            .iter_mut()
            .rev()
            .find(|bl| bl.nactvar <= level)
            .expect("variable outside of all blocks");
        bl.upval = true;
        fs.needclose = true;
    }

    /// Marks the current block as having a to-be-closed variable
    /// (`marktobeclosed`).
    pub(super) fn marktobeclosed(&mut self) {
        let fs = self.fs_mut();
        let bl = fs.blocks.last_mut().expect("no block");
        bl.upval = true;
        bl.insidetbc = true;
        fs.needclose = true;
    }

    /// Resolves `n` in function `fsi`: a variable there, or else an upvalue,
    /// which is added to every function between `fsi` and the one that
    /// declares the variable. `var` stays a [`Global`](ExpKind::Global) if
    /// `n` is no variable at any level (`singlevaraux`). `base` is set for
    /// the function where the name is used.
    #[inline]
    fn singlevaraux(
        &mut self,
        fsi: usize,
        n: &'a [u8],
        var: &mut ExpDesc<'a>,
        base: bool,
    ) -> CResult {
        if self.searchvar(fsi, n, var) {
            if !base {
                if let ExpKind::VargVar { .. } = var.k {
                    self.vapar2local(fsi, var); // the vararg parameter becomes a local
                }
                if let ExpKind::Local { vidx, .. } = var.k {
                    self.markupval(fsi, vidx); // it will be used as an upvalue
                }
            }
            return Ok(());
        }
        // not found at this level; try upvalues
        let idx = match self.searchupvalue(fsi, n) {
            Some(idx) => idx,
            None => {
                if fsi > 0 {
                    self.singlevaraux(fsi - 1, n, var, false)?; // try upper levels
                }
                match var.k {
                    ExpKind::Local { .. } | ExpKind::Upval(_) => self.newupvalue(fsi, n, var)?,
                    // a global or a constant: nothing to do at this level
                    _ => return Ok(()),
                }
            }
        };
        *var = ExpDesc::new(ExpKind::Upval(idx));
        Ok(())
    }

    /// Makes `var` the global `varname`: `_ENV[varname]` (`buildglobal`).
    pub(super) fn buildglobal(&mut self, varname: &'a [u8], var: &mut ExpDesc<'a>) -> CResult {
        let fsi = self.funcs.len() - 1;
        if !self.has_env_decl {
            if fsi == 0 {
                *var = ExpDesc::new(ExpKind::Upval(0));
            } else if let Some(idx) = self.funcs[fsi].env_upval {
                *var = ExpDesc::new(ExpKind::Upval(idx));
            } else {
                *var = ExpDesc::new(ExpKind::Global(-1));
                self.singlevaraux(fsi, ENV, var, true)?;
                if let ExpKind::Upval(idx) = var.k {
                    self.funcs[fsi].env_upval = Some(idx);
                }
            }
            let mut key = ExpDesc::new(ExpKind::KStr(varname));
            return self.indexed(var, &mut key);
        }
        *var = ExpDesc::new(ExpKind::Global(-1)); // global by default
        self.singlevaraux(fsi, ENV, var, true)?; // get the environment variable
        if let ExpKind::Global(_) = var.k {
            let mut msg = Vec::from(b"_ENV is global when accessing variable '".as_slice());
            msg.extend_from_slice(varname);
            msg.push(b'\'');
            return Err(self.sem_error(&msg));
        }
        self.exp2anyregup(var)?; // _ENV could be a constant
        let mut key = ExpDesc::new(ExpKind::KStr(varname)); // the key is the name
        self.indexed(var, &mut key) // 'var' represents _ENV[varname]
    }

    /// Resolves `varname` as a local, an upvalue or a global (`buildvar`).
    pub(super) fn buildvar(&mut self, varname: &'a [u8], var: &mut ExpDesc<'a>) -> CResult {
        *var = ExpDesc::new(ExpKind::Global(-1)); // global by default
        let fsi = self.funcs.len() - 1;
        self.singlevaraux(fsi, varname, var, true)?;
        if let ExpKind::Global(info) = var.k {
            // a global by default in the scope of a global declaration?
            if info == -2 {
                let mut msg = Vec::from(b"variable '".as_slice());
                msg.extend_from_slice(varname);
                msg.extend_from_slice(b"' not declared");
                return Err(self.sem_error(&msg));
            }
            self.buildglobal(varname, var)?;
            if info != -1 && self.actvar[info as usize].kind == VarKind::GlobalConst {
                if let ExpKind::IndexUp(ind)
                | ExpKind::IndexStr(ind)
                | ExpKind::Indexed(ind)
                | ExpKind::VargInd(ind) = &mut var.k
                {
                    ind.ro = true; // a read-only global
                }
            } else {
                debug_assert!(info == -1 || self.actvar[info as usize].kind == VarKind::Global);
            }
        }
        Ok(())
    }

    /// Resolves the variable `name`, after its token (`singlevar`).
    pub(super) fn singlevar(&mut self, name: &'a Name, var: &mut ExpDesc<'a>) -> CResult {
        self.lastline = name.line;
        self.buildvar(&name.name, var)
    }
}
