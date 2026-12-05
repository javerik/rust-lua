//! Expressions (`expr`, `subexpr`, `simpleexp`, `primaryexp`,
//! `suffixedexp`, `explist`, `funcargs`, `constructor` and `body` in
//! `lparser.c`).
//!
//! The operators themselves are in `ops.rs`.

use super::code::{ExpDesc, ExpKind, MULTRET};
use super::opcodes::{MAX_FSTACK, MAXARG_AX, MAXARG_VC, OpCode};
use super::proto::VarKind;
use super::{CResult, Compiler};
use crate::parse::ast::{ExpList, Expr, Field, FuncBody, Name, Suffix, Table, VarargParam};

impl<'a> Compiler<'a> {
    /// Compiles expression `e` into `v` (`expr`, which is `subexpr(ls, v,
    /// 0)`).
    ///
    /// The tree already encodes the operator priorities of `subexpr`: a
    /// binary chain is the left fold of one `subexpr` loop, and its operands
    /// are the nested calls. So each operator is prepared (`luaK_infix`)
    /// after its first operand and finished (`luaK_posfix`) after its
    /// second one, in the reference order. Chains are walked in a loop.
    pub(super) fn expr(&mut self, e: &'a Expr, v: &mut ExpDesc<'a>) -> CResult {
        match e {
            Expr::Nil { line } => self.literal(*line, v, ExpKind::Nil),
            Expr::True { line } => self.literal(*line, v, ExpKind::True),
            Expr::False { line } => self.literal(*line, v, ExpKind::False),
            Expr::Int { value, line } => self.literal(*line, v, ExpKind::KInt(*value)),
            Expr::Float { value, line } => self.literal(*line, v, ExpKind::KFlt(*value)),
            Expr::String { value, line } => self.literal(*line, v, ExpKind::KStr(value)),
            Expr::Vararg { line, code_line } => {
                // The parser has checked that the function is vararg.
                self.lastline = *code_line;
                let numparams = u32::from(self.fs().f.numparams);
                let pc = self.code_abc(OpCode::Vararg, 0, numparams, 1);
                *v = ExpDesc::new(ExpKind::Vararg(pc));
                self.lastline = *line;
            }
            Expr::Table(table) => self.constructor(table, v)?,
            Expr::Function(body) => self.body(body, v)?,
            Expr::Name(name) => self.singlevar(name, v)?,
            Expr::Paren { expr, end_line } => {
                // `primaryexp`: the value is discharged after the `)`.
                self.expr(expr, v)?;
                self.lastline = *end_line;
                self.dischargevars(v);
            }
            Expr::Suffixed { primary, suffixes } => self.suffixedexp(primary, suffixes, v)?,
            Expr::Unary { op, operand, line } => {
                self.expr(operand, v)?;
                self.prefix(*op, v, *line)?;
            }
            Expr::Binary { first, rest } => {
                self.expr(first, v)?;
                for (op, line, operand) in rest {
                    self.lastline = *line; // after the operator
                    self.infix(*op, v)?;
                    let mut v2 = ExpDesc::new(ExpKind::Void);
                    self.expr(operand, &mut v2)?;
                    self.posfix(*op, v, &mut v2, *line)?;
                }
            }
        }
        Ok(())
    }

    /// A literal of kind `k` read at `line` (the literal cases of
    /// `simpleexp`).
    fn literal(&mut self, line: u32, v: &mut ExpDesc<'a>, k: ExpKind<'a>) {
        *v = ExpDesc::new(k);
        self.lastline = line;
    }

    /// Compiles the expressions of `list` and returns how many there are
    /// (`explist`). All but the last are put into consecutive registers;
    /// the last one is left in `v`.
    pub(super) fn explist(&mut self, list: &'a ExpList, v: &mut ExpDesc<'a>) -> CResult<u32> {
        let (first, rest) = list.exprs.split_first().expect("empty expression list");
        self.expr(first, v)?;
        for (expr, &comma) in rest.iter().zip(&list.commas) {
            self.lastline = comma;
            self.exp2nextreg(v)?;
            self.expr(expr, v)?;
        }
        Ok(list.exprs.len() as u32)
    }

    /// A primary expression (a name or a parenthesized expression) followed
    /// by suffixes (`suffixedexp`).
    fn suffixedexp(
        &mut self,
        primary: &'a Expr,
        suffixes: &'a [Suffix],
        v: &mut ExpDesc<'a>,
    ) -> CResult {
        self.expr(primary, v)?;
        for suffix in suffixes {
            match suffix {
                Suffix::Field(name) => self.fieldsel(v, name)?,
                Suffix::Index { key, end_line } => {
                    self.exp2anyregup(v)?;
                    let mut k = ExpDesc::new(ExpKind::Void);
                    self.yindex(key, &mut k)?;
                    self.lastline = *end_line; // after the `]`
                    self.indexed(v, &mut k)?;
                }
                Suffix::Method {
                    name,
                    args,
                    line,
                    end_line,
                } => {
                    self.lastline = name.line;
                    let mut key = ExpDesc::new(ExpKind::KStr(&name.name));
                    self.self_(v, &mut key)?;
                    self.funcargs(v, args, *line, *end_line)?;
                }
                Suffix::Call {
                    args,
                    line,
                    end_line,
                } => {
                    self.exp2nextreg(v)?;
                    self.funcargs(v, args, *line, *end_line)?;
                }
            }
        }
        Ok(())
    }

    /// `v.name` or `v:name` (`fieldsel`). The prefix is put into a register
    /// before the `.` or `:` is skipped.
    pub(super) fn fieldsel(&mut self, v: &mut ExpDesc<'a>, name: &'a Name) -> CResult {
        self.exp2anyregup(v)?;
        self.lastline = name.line;
        let mut key = ExpDesc::new(ExpKind::KStr(&name.name));
        self.indexed(v, &mut key)
    }

    /// The key of `[key]`, as a value or a constant (`yindex`); the caller
    /// sets the line of the `]`.
    pub(super) fn yindex(&mut self, key: &'a Expr, v: &mut ExpDesc<'a>) -> CResult {
        self.expr(key, v)?;
        self.exp2val(v)
    }

    /// The arguments of a call and the `OP_CALL` for function `f`, which is
    /// in its base register; `line` is the call line and `end_line` the line
    /// after the arguments (`funcargs`).
    ///
    /// `f{…}` and `f"s"` have a single argument in the tree and compile like
    /// `f({…})` and `f("s")`, which is what the reference does, too.
    pub(super) fn funcargs(
        &mut self,
        f: &mut ExpDesc<'a>,
        args: &'a ExpList,
        line: u32,
        end_line: u32,
    ) -> CResult {
        let mut a = ExpDesc::new(ExpKind::Void); // an empty argument list
        if !args.exprs.is_empty() {
            self.explist(args, &mut a)?;
            if a.has_multret() {
                self.setmultret(&mut a)?;
            }
        }
        self.lastline = end_line; // after the arguments
        let ExpKind::NonReloc(base) = f.k else {
            unreachable!("the called function is not in a register");
        };
        let nparams = if a.has_multret() {
            MULTRET // an open call
        } else {
            if a.k != ExpKind::Void {
                self.exp2nextreg(&mut a)?; // close the last argument
            }
            (self.fs().freereg - (base + 1)) as i32
        };
        *f = ExpDesc::new(ExpKind::Call(self.code_abc(
            OpCode::Call,
            base,
            (nparams + 1) as u32,
            2,
        )));
        self.fixline(line);
        // the call removes the function and the arguments and leaves one
        // result (unless changed later)
        self.fs_mut().freereg = base + 1;
        Ok(())
    }

    /// The most values a constructor keeps in registers before it stores
    /// them with `OP_SETLIST`, depending on the free registers
    /// (`maxtostore`).
    pub(super) fn maxtostore(&self) -> u32 {
        let numfreeregs = MAX_FSTACK - self.fs().freereg;
        if numfreeregs >= 160 {
            numfreeregs / 5 // "lots" of registers: use up to 1/5 of them
        } else if numfreeregs >= 80 {
            10 // still "enough" registers: one 'SETLIST' for each 10 values
        } else {
            1 // save registers for potential more nesting
        }
    }

    /// A table constructor into `t` (`constructor`).
    pub(super) fn constructor(&mut self, table: &'a Table, t: &mut ExpDesc<'a>) -> CResult {
        self.lastline = table.code_line; // before the `{`
        let pc = self.code_vabck(OpCode::NewTable, 0, 0, 0, 0);
        self.code(0); // space for the extra argument
        let treg = self.fs().freereg;
        *t = ExpDesc::new(ExpKind::NonReloc(treg)); // the table will be at the stack top
        self.reserveregs(1)?;
        let mut cc = ConsControl {
            v: ExpDesc::new(ExpKind::Void), // no value (yet)
            treg,
            nh: 0,
            na: 0,
            tostore: 0,
            maxtostore: 0,
        };
        self.lastline = table.line; // after the `{`
        cc.maxtostore = self.maxtostore();
        for (i, field) in table.fields.iter().enumerate() {
            if cc.v.k != ExpKind::Void {
                self.closelistfield(&mut cc)?; // close the previous list item
            }
            self.field(field, &mut cc)?;
            self.check_limit(
                cc.tostore + cc.na + cc.nh,
                MAX_CNST,
                "items in a constructor",
            )?;
            if let Some(&sep) = table.seps.get(i) {
                self.lastline = sep; // after the separator
            }
        }
        self.lastline = table.end_line; // after the `}`
        self.lastlistfield(&mut cc)?;
        self.settablesize(pc, treg, cc.na, cc.nh);
        Ok(())
    }

    /// A field of a constructor (`field`, `listfield` and `recfield`).
    fn field(&mut self, field: &'a Field, cc: &mut ConsControl<'a>) -> CResult {
        // `recfield` frees the registers it uses afterwards, including the
        // one of a key such as `[{}]`, so the level is taken before the key.
        let reg = self.fs().freereg;
        let (mut key, value, assign_line) = match field {
            Field::Positional(value) => {
                self.expr(value, &mut cc.v)?;
                cc.tostore += 1;
                return Ok(());
            }
            Field::Named {
                name,
                value,
                assign_line,
            } => {
                self.lastline = name.line;
                (ExpDesc::new(ExpKind::KStr(&name.name)), value, *assign_line)
            }
            Field::Bracketed {
                key,
                value,
                assign_line,
            } => {
                let mut k = ExpDesc::new(ExpKind::Void);
                self.yindex(key, &mut k)?;
                (k, value, *assign_line)
            }
        };
        cc.nh += 1;
        self.lastline = assign_line; // after the `=`
        let mut tab = ExpDesc::new(ExpKind::NonReloc(cc.treg));
        self.indexed(&mut tab, &mut key)?;
        let mut val = ExpDesc::new(ExpKind::Void);
        self.expr(value, &mut val)?;
        self.storevar(&tab, &mut val)?;
        self.fs_mut().freereg = reg;
        Ok(())
    }

    /// Puts the pending list item into its register, and stores the pending
    /// items when there are enough of them (`closelistfield`).
    pub(super) fn closelistfield(&mut self, cc: &mut ConsControl<'a>) -> CResult {
        debug_assert!(cc.tostore > 0);
        self.exp2nextreg(&mut cc.v)?;
        cc.v.k = ExpKind::Void;
        if cc.tostore >= cc.maxtostore {
            self.setlist(cc.treg, cc.na, cc.tostore as i32); // flush
            cc.na += cc.tostore;
            cc.tostore = 0; // no more items pending
        }
        Ok(())
    }

    /// Stores the remaining list items; a call or `...` as the last item
    /// stores all its values (`lastlistfield`).
    pub(super) fn lastlistfield(&mut self, cc: &mut ConsControl<'a>) -> CResult {
        if cc.tostore == 0 {
            return Ok(());
        }
        if cc.v.has_multret() {
            self.setmultret(&mut cc.v)?;
            self.setlist(cc.treg, cc.na, MULTRET);
            // do not count the last expression (unknown number of elements)
            cc.na += cc.tostore - 1;
        } else {
            if cc.v.k != ExpKind::Void {
                self.exp2nextreg(&mut cc.v)?;
            }
            self.setlist(cc.treg, cc.na, cc.tostore as i32);
            cc.na += cc.tostore;
        }
        Ok(())
    }

    /// A function body, leaving the closure in `e` (`body`).
    /// [`FuncBody::is_method`] adds `self`, and [`FuncBody::line`] is the
    /// `linedefined`.
    pub(super) fn body(&mut self, body: &'a FuncBody, e: &mut ExpDesc<'a>) -> CResult {
        self.check_addprototype()?;
        self.open_func(body.line);
        if body.is_method {
            self.new_localvar(b"self")?; // create the 'self' parameter
            self.adjustlocalvars(1)?;
        }
        self.parlist(body)?;
        self.statlist(&body.block)?;
        self.fs_mut().f.lastlinedefined = body.last_line;
        self.lastline = body.last_line; // after the `end`
        self.codeclosure(e)?;
        let f = self.close_func()?;
        self.fs_mut().f.protos.push(f);
        Ok(())
    }

    /// The parameters of a function (`parlist`): the named ones, then the
    /// vararg parameter, which is `(vararg table)` if it has no name.
    fn parlist(&mut self, body: &'a FuncBody) -> CResult {
        for param in &body.params {
            self.lastline = param.line;
            self.new_localvar(&param.name)?;
        }
        match &body.vararg {
            None => {}
            Some(VarargParam::Anonymous { line }) => {
                self.lastline = *line;
                self.new_localvar(b"(vararg table)")?;
            }
            Some(VarargParam::Named(name)) => {
                self.lastline = name.line;
                self.new_varkind(Some(&name.name), VarKind::VaVar)?;
            }
        }
        self.adjustlocalvars(body.params.len() as u32)?;
        let nactvar = self.fs().nactvar;
        self.fs_mut().f.numparams = nactvar as u8;
        if body.vararg.is_some() {
            self.setvararg(); // declared vararg
            self.adjustlocalvars(1)?; // the vararg parameter
        }
        // reserve registers for the parameters (and the vararg parameter)
        let nactvar = self.fs().nactvar;
        self.reserveregs(nactvar as i32)
    }

    /// Emits the `OP_CLOSURE` of the function being finished into its parent
    /// and puts the closure into the parent's next register
    /// (`codeclosure`). The function is a nested prototype of the parent with
    /// the index of the parent's current number of nested prototypes.
    pub(super) fn codeclosure(&mut self, v: &mut ExpDesc<'a>) -> CResult {
        let child = self.funcs.pop().expect("no function to close");
        let np = self.fs().f.protos.len() as u32;
        *v = ExpDesc::new(ExpKind::Reloc(self.code_abx(OpCode::Closure, 0, np)));
        let result = self.exp2nextreg(v); // fix it at the last register
        self.funcs.push(child);
        result
    }
}

/// The state of a table constructor (`ConsControl`).
pub(super) struct ConsControl<'a> {
    /// The last list item read (`v`).
    pub(super) v: ExpDesc<'a>,
    /// The register of the table (`t->u.info`).
    pub(super) treg: u32,
    /// The number of record fields (`nh`).
    pub(super) nh: u32,
    /// The number of list items already stored (`na`).
    pub(super) na: u32,
    /// The number of list items waiting to be stored (`tostore`).
    pub(super) tostore: u32,
    /// The most list items that may wait (`maxtostore`).
    pub(super) maxtostore: u32,
}

/// The most items a constructor may have (`MAX_CNST`): `INT_MAX/2`, which
/// keeps the counters, the `extra` operands of `OP_NEWTABLE` and
/// `OP_SETLIST`, and the multiple results of the last item from
/// overflowing.
pub(super) const MAX_CNST: u32 = (i32::MAX / 2) as u32;
const _: () = assert!(MAX_CNST / (MAXARG_VC + 1) <= MAXARG_AX);
