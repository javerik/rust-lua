//! Operators: the operator half of `lcode.c` (`luaK_prefix`, `luaK_infix`,
//! `luaK_posfix`, the instructions with constant and immediate operands,
//! `OP_MMBIN*`, comparisons, `and`/`or`, concatenation and constant
//! folding).

use core::mem::swap;

use super::code::{ExpDesc, ExpKind, fits_c, is_kint, tonumeral};
use super::opcodes::{OpCode, TagMethod, arg_a, arg_b, get_opcode, int2sc, set_arg_a, set_arg_b};
use super::{CResult, Compiler};
use crate::number::{ArithOp, F2I, Number, float_to_int, raw_arith};
use crate::parse::ast::{BinOp, UnOp};

/// The operation that folds `op`, for the operators that can be folded
/// (`foldbinop`, and `opr + LUA_OPADD`).
fn fold_op(op: BinOp) -> Option<ArithOp> {
    Some(match op {
        BinOp::Add => ArithOp::Add,
        BinOp::Sub => ArithOp::Sub,
        BinOp::Mul => ArithOp::Mul,
        BinOp::Mod => ArithOp::Mod,
        BinOp::Pow => ArithOp::Pow,
        BinOp::Div => ArithOp::Div,
        BinOp::IDiv => ArithOp::IDiv,
        BinOp::BAnd => ArithOp::BAnd,
        BinOp::BOr => ArithOp::BOr,
        BinOp::BXor => ArithOp::BXor,
        BinOp::Shl => ArithOp::Shl,
        BinOp::Shr => ArithOp::Shr,
        _ => return None,
    })
}

/// The register-register instruction of an arithmetic or bitwise operator
/// (`binopr2op(opr, OPR_ADD, OP_ADD)`).
fn arith_opcode(op: BinOp) -> OpCode {
    match op {
        BinOp::Add => OpCode::Add,
        BinOp::Sub => OpCode::Sub,
        BinOp::Mul => OpCode::Mul,
        BinOp::Mod => OpCode::Mod,
        BinOp::Pow => OpCode::Pow,
        BinOp::Div => OpCode::Div,
        BinOp::IDiv => OpCode::IDiv,
        BinOp::BAnd => OpCode::BAnd,
        BinOp::BOr => OpCode::BOr,
        BinOp::BXor => OpCode::BXor,
        BinOp::Shl => OpCode::Shl,
        BinOp::Shr => OpCode::Shr,
        _ => unreachable!("{op:?} is not an arithmetic operator"),
    }
}

/// The instruction with a constant operand of an arithmetic or bitwise
/// operator (`binopr2op(opr, OPR_ADD, OP_ADDK)`). Shifts have none.
fn arith_k_opcode(op: BinOp) -> OpCode {
    match op {
        BinOp::Add => OpCode::AddK,
        BinOp::Sub => OpCode::SubK,
        BinOp::Mul => OpCode::MulK,
        BinOp::Mod => OpCode::ModK,
        BinOp::Pow => OpCode::PowK,
        BinOp::Div => OpCode::DivK,
        BinOp::IDiv => OpCode::IDivK,
        BinOp::BAnd => OpCode::BAndK,
        BinOp::BOr => OpCode::BOrK,
        BinOp::BXor => OpCode::BXorK,
        _ => unreachable!("{op:?} has no constant variant"),
    }
}

/// The metamethod event of an arithmetic or bitwise operator
/// (`binopr2TM`).
fn binop_tm(op: BinOp) -> TagMethod {
    match op {
        BinOp::Add => TagMethod::Add,
        BinOp::Sub => TagMethod::Sub,
        BinOp::Mul => TagMethod::Mul,
        BinOp::Mod => TagMethod::Mod,
        BinOp::Pow => TagMethod::Pow,
        BinOp::Div => TagMethod::Div,
        BinOp::IDiv => TagMethod::IDiv,
        BinOp::BAnd => TagMethod::BAnd,
        BinOp::BOr => TagMethod::BOr,
        BinOp::BXor => TagMethod::BXor,
        BinOp::Shl => TagMethod::Shl,
        BinOp::Shr => TagMethod::Shr,
        _ => unreachable!("{op:?} has no arithmetic metamethod"),
    }
}

/// Whether `e` is a literal integer that fits an `sC` operand (`isSCint`).
fn is_sc_int(e: &ExpDesc<'_>) -> bool {
    matches!(e.k, ExpKind::KInt(i) if !e.has_jumps() && fits_c(i))
}

/// The encoded `sB`/`sC` operand for `e`, if it is a literal integer, or a
/// float with an integral value, that fits one (`isSCnumber`). `isfloat` is
/// set when `e` is such a float, even if it does not fit, like in the
/// reference.
fn is_sc_number(e: &ExpDesc<'_>, isfloat: &mut bool) -> Option<u32> {
    let i = match e.k {
        ExpKind::KInt(i) => i,
        ExpKind::KFlt(f) => {
            let i = float_to_int(f, F2I::Exact)?;
            *isfloat = true;
            i
        }
        _ => return None, // not a number
    };
    if !e.has_jumps() && fits_c(i) {
        Some(int2sc(i as i32))
    } else {
        None
    }
}

/// Whether folding `op` over `v1` and `v2` is safe: bitwise operations
/// need operands with exact integer values, and divisions a divisor other
/// than zero (`validop`).
fn validop(op: ArithOp, v1: Number, v2: Number) -> bool {
    match op {
        ArithOp::BAnd
        | ArithOp::BOr
        | ArithOp::BXor
        | ArithOp::Shl
        | ArithOp::Shr
        | ArithOp::BNot => {
            crate::number::to_integer(v1).is_some() && crate::number::to_integer(v2).is_some()
        }
        ArithOp::Div | ArithOp::IDiv | ArithOp::Mod => match v2 {
            Number::Int(i) => i != 0,
            Number::Float(f) => f != 0.0,
        },
        _ => true,
    }
}

/// Folds `op` over the constants `e1` and `e2` into `e1`, if both are
/// numerals and the operation is safe (`constfolding`). Results that are
/// NaN or zero floats are not folded, so `-0.0` never becomes a constant.
fn constfolding(op: ArithOp, e1: &mut ExpDesc<'_>, e2: &ExpDesc<'_>) -> bool {
    let (Some(v1), Some(v2)) = (tonumeral(e1), tonumeral(e2)) else {
        return false; // non-numeric operands
    };
    if !validop(op, v1, v2) {
        return false; // not safe to fold
    }
    match raw_arith(op, v1, v2) {
        Ok(Number::Int(i)) => e1.k = ExpKind::KInt(i),
        Ok(Number::Float(n)) => {
            if n.is_nan() || n == 0.0 {
                return false;
            }
            e1.k = ExpKind::KFlt(n);
        }
        Err(_) => unreachable!("validop let an invalid operation through"),
    }
    true
}

impl<'a> Compiler<'a> {
    /// Applies the unary operator `op` to `e`; `line` is the operator's line
    /// (`luaK_prefix`).
    pub(super) fn prefix(&mut self, op: UnOp, e: &mut ExpDesc<'a>, line: u32) -> CResult {
        // the fake second operand of the folded unary operations
        let ef = ExpDesc::new(ExpKind::KInt(0));
        self.dischargevars(e);
        match op {
            UnOp::Minus | UnOp::BNot => {
                let (fold, opcode) = match op {
                    UnOp::Minus => (ArithOp::Unm, OpCode::Unm),
                    _ => (ArithOp::BNot, OpCode::BNot),
                };
                if !constfolding(fold, e, &ef) {
                    self.codeunexpval(opcode, e, line)?;
                }
            }
            UnOp::Len => self.codeunexpval(OpCode::Len, e, line)?,
            UnOp::Not => self.codenot(e)?,
        }
        Ok(())
    }

    /// `not e`, with constant folding (`codenot`).
    fn codenot(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        match e.k {
            ExpKind::Nil | ExpKind::False => e.k = ExpKind::True, // true == not nil == not false
            ExpKind::K(_)
            | ExpKind::KFlt(_)
            | ExpKind::KInt(_)
            | ExpKind::KStr(_)
            | ExpKind::KStrOwned(_)
            | ExpKind::True => e.k = ExpKind::False, // false == not "x" == not 0.5 == not 1 == not true
            ExpKind::Jmp(_) => self.negatecondition(e),
            ExpKind::Reloc(_) | ExpKind::NonReloc(_) => {
                self.discharge2anyreg(e)?;
                self.freeexp(e);
                e.k = ExpKind::Reloc(self.code_abc(OpCode::Not, 0, e.info() as u32, 0));
            }
            k => unreachable!("cannot negate {k:?}"),
        }
        // interchange the true and false lists
        swap(&mut e.t, &mut e.f);
        self.removevalues(e.f); // values are useless when negated
        self.removevalues(e.t);
        Ok(())
    }

    /// A unary operator that produces a value (all but `not`), with the
    /// result left relocatable in `e` (`codeunexpval`).
    fn codeunexpval(&mut self, op: OpCode, e: &mut ExpDesc<'a>, line: u32) -> CResult {
        let r = self.exp2anyreg(e)?; // the operators work on registers only
        self.freeexp(e);
        e.k = ExpKind::Reloc(self.code_abc(op, 0, r, 0));
        self.fixline(line);
        Ok(())
    }

    /// Prepares the first operand `v` of binary operator `op`, before the
    /// second one is compiled (`luaK_infix`).
    pub(super) fn infix(&mut self, op: BinOp, v: &mut ExpDesc<'a>) -> CResult {
        self.dischargevars(v);
        match op {
            BinOp::And => self.goiftrue(v)?, // go ahead only if 'v' is true
            BinOp::Or => self.goiffalse(v)?, // go ahead only if 'v' is false
            BinOp::Concat => self.exp2nextreg(v)?, // the operand must be on the stack
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::IDiv
            | BinOp::Mod
            | BinOp::Pow
            | BinOp::BAnd
            | BinOp::BOr
            | BinOp::BXor
            | BinOp::Shl
            | BinOp::Shr => {
                // keep a numeral, which may be folded or become an
                // immediate operand
                if tonumeral(v).is_none() {
                    self.exp2anyreg(v)?;
                }
            }
            BinOp::Eq | BinOp::Ne => {
                // keep a numeral, which may become an immediate operand
                if tonumeral(v).is_none() {
                    self.exp2rk(v)?;
                }
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                // keep a numeral, which may become an immediate operand
                if is_sc_number(v, &mut false).is_none() {
                    self.exp2anyreg(v)?;
                }
            }
        }
        Ok(())
    }

    /// Finishes binary operator `op` over `e1` and `e2`, leaving the result
    /// in `e1`; `line` is the operator's line (`luaK_posfix`).
    pub(super) fn posfix(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        line: u32,
    ) -> CResult {
        self.dischargevars(e2);
        if let Some(fold) = fold_op(op) {
            if constfolding(fold, e1, e2) {
                return Ok(()); // done by folding
            }
        }
        match op {
            BinOp::And => {
                debug_assert_eq!(e1.t, super::code::NO_JUMP); // closed by 'infix'
                let mut f = e2.f;
                self.concat(&mut f, e1.f)?;
                e2.f = f;
                *e1 = *e2;
            }
            BinOp::Or => {
                debug_assert_eq!(e1.f, super::code::NO_JUMP); // closed by 'infix'
                let mut t = e2.t;
                self.concat(&mut t, e1.t)?;
                e2.t = t;
                *e1 = *e2;
            }
            BinOp::Concat => {
                // e1 .. e2
                self.exp2nextreg(e2)?;
                self.codeconcat(e1, e2, line);
            }
            BinOp::Add | BinOp::Mul => self.codecommutative(op, e1, e2, line)?,
            BinOp::Sub => {
                // coded as (r1 + -I) if possible
                if !self.finishbinexpneg(e1, e2, OpCode::AddI, line, TagMethod::Sub)? {
                    self.codearith(op, e1, e2, false, line)?;
                }
            }
            BinOp::Div | BinOp::IDiv | BinOp::Mod | BinOp::Pow => {
                self.codearith(op, e1, e2, false, line)?;
            }
            BinOp::BAnd | BinOp::BOr | BinOp::BXor => self.codebitwise(op, e1, e2, line)?,
            BinOp::Shl => {
                if is_sc_int(e1) {
                    swap(e1, e2);
                    self.codebini(OpCode::ShlI, e1, e2, true, line, TagMethod::Shl)?; // I << r2
                } else if self.finishbinexpneg(e1, e2, OpCode::ShrI, line, TagMethod::Shl)? {
                    // coded as (r1 >> -I)
                } else {
                    self.codebinexpval(op, e1, e2, line)?; // two registers
                }
            }
            BinOp::Shr => {
                if is_sc_int(e2) {
                    self.codebini(OpCode::ShrI, e1, e2, false, line, TagMethod::Shr)?; // r1 >> I
                } else {
                    self.codebinexpval(op, e1, e2, line)?; // two registers
                }
            }
            BinOp::Eq | BinOp::Ne => self.codeeq(op, e1, e2)?,
            BinOp::Gt | BinOp::Ge => {
                // '(a > b)' <=> '(b < a)';  '(a >= b)' <=> '(b <= a)'
                swap(e1, e2);
                let op = if op == BinOp::Gt {
                    BinOp::Lt
                } else {
                    BinOp::Le
                };
                self.codeorder(op, e1, e2)?;
            }
            BinOp::Lt | BinOp::Le => self.codeorder(op, e1, e2)?,
        }
        Ok(())
    }

    /// Emits a binary operator that produces a value (all but `and`, `or`
    /// and the comparisons) and the `OP_MMBIN*` after it, with the result
    /// left relocatable in `e1` (`finishbinexpval`).
    #[allow(clippy::too_many_arguments)]
    fn finishbinexpval(
        &mut self,
        e1: &mut ExpDesc<'a>,
        e2: &ExpDesc<'a>,
        op: OpCode,
        v2: u32,
        flip: bool,
        line: u32,
        mmop: OpCode,
        event: TagMethod,
    ) -> CResult {
        let v1 = self.exp2anyreg(e1)?;
        let pc = self.code_abck(op, 0, v1, v2, 0);
        self.freeexps(e1, e2);
        e1.k = ExpKind::Reloc(pc); // all those operations are relocatable
        self.fixline(line);
        self.code_abck(mmop, v1, v2, event as u32, u32::from(flip)); // metamethod
        self.fixline(line);
        Ok(())
    }

    /// A binary operator over two registers (`codebinexpval`).
    fn codebinexpval(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        line: u32,
    ) -> CResult {
        let v2 = self.exp2anyreg(e2)?; // make sure 'e2' is in a register
        // 'e1' must already be in a register or be a constant
        debug_assert!(matches!(
            e1.k,
            ExpKind::Nil
                | ExpKind::True
                | ExpKind::False
                | ExpKind::K(_)
                | ExpKind::KFlt(_)
                | ExpKind::KInt(_)
                | ExpKind::KStr(_)
                | ExpKind::KStrOwned(_)
                | ExpKind::NonReloc(_)
                | ExpKind::Reloc(_)
        ));
        let opcode = arith_opcode(op);
        self.finishbinexpval(e1, e2, opcode, v2, false, line, OpCode::MmBin, binop_tm(op))
    }

    /// A binary operator with an immediate integer operand `e2`
    /// (`codebini`).
    fn codebini(
        &mut self,
        op: OpCode,
        e1: &mut ExpDesc<'a>,
        e2: &ExpDesc<'a>,
        flip: bool,
        line: u32,
        event: TagMethod,
    ) -> CResult {
        let ExpKind::KInt(i) = e2.k else {
            unreachable!("immediate operand is not an integer");
        };
        let v2 = int2sc(i as i32); // immediate operand
        self.finishbinexpval(e1, e2, op, v2, flip, line, OpCode::MmBinI, event)
    }

    /// A binary operator with a constant operand `e2` (`codebinK`).
    fn codebink(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &ExpDesc<'a>,
        flip: bool,
        line: u32,
    ) -> CResult {
        let v2 = e2.info() as u32; // K index
        let opcode = arith_k_opcode(op);
        self.finishbinexpval(e1, e2, opcode, v2, flip, line, OpCode::MmBinK, binop_tm(op))
    }

    /// Tries to code a binary operator with the negated immediate operand
    /// `e2`; the metamethod still gets the original value
    /// (`finishbinexpneg`).
    fn finishbinexpneg(
        &mut self,
        e1: &mut ExpDesc<'a>,
        e2: &ExpDesc<'a>,
        op: OpCode,
        line: u32,
        event: TagMethod,
    ) -> CResult<bool> {
        if !is_kint(e2) {
            return Ok(false); // not an integer constant
        }
        let ExpKind::KInt(i2) = e2.k else {
            unreachable!()
        };
        if !(fits_c(i2) && fits_c(i2.wrapping_neg())) {
            return Ok(false); // not in the proper range
        }
        let v2 = i2 as i32;
        self.finishbinexpval(e1, e2, op, int2sc(-v2), false, line, OpCode::MmBinI, event)?;
        // correct the metamethod argument
        let pc = self.pc() - 1;
        set_arg_b(self.instruction(pc), int2sc(v2));
        Ok(true)
    }

    /// A binary operator without a constant operand; `flip` tells that the
    /// operands were swapped (`codebinNoK`).
    fn codebinnok(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        flip: bool,
        line: u32,
    ) -> CResult {
        if flip {
            swap(e1, e2); // back to the original order
        }
        self.codebinexpval(op, e1, e2, line) // use the standard operators
    }

    /// An arithmetic operator, with a constant operand if `e2` is a numeral
    /// whose constant index fits (`codearith`).
    fn codearith(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        flip: bool,
        line: u32,
    ) -> CResult {
        if tonumeral(e2).is_some() && self.exp2k(e2)? {
            self.codebink(op, e1, e2, flip, line) // K operand
        } else {
            self.codebinnok(op, e1, e2, flip, line) // neither immediate nor K
        }
    }

    /// `+` or `*`: a numeral first operand is swapped to the second place,
    /// to use an immediate or constant operand (`codecommutative`).
    fn codecommutative(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        line: u32,
    ) -> CResult {
        let mut flip = false;
        if tonumeral(e1).is_some() {
            swap(e1, e2); // change the order
            flip = true;
        }
        if op == BinOp::Add && is_sc_int(e2) {
            self.codebini(OpCode::AddI, e1, e2, flip, line, TagMethod::Add) // immediate operand
        } else {
            self.codearith(op, e1, e2, flip, line)
        }
    }

    /// `&`, `|` or `~`, which are commutative: an integer constant goes to
    /// the second place, as a constant operand (`codebitwise`).
    fn codebitwise(
        &mut self,
        op: BinOp,
        e1: &mut ExpDesc<'a>,
        e2: &mut ExpDesc<'a>,
        line: u32,
    ) -> CResult {
        let mut flip = false;
        if let ExpKind::KInt(_) = e1.k {
            swap(e1, e2); // 'e2' will be the constant operand
            flip = true;
        }
        if matches!(e2.k, ExpKind::KInt(_)) && self.exp2k(e2)? {
            self.codebink(op, e1, e2, flip, line) // K operand
        } else {
            self.codebinnok(op, e1, e2, flip, line) // no constants
        }
    }

    /// An order comparison (`<` or `<=`), with an immediate operand if
    /// either side fits one (`codeorder`).
    fn codeorder(&mut self, op: BinOp, e1: &mut ExpDesc<'a>, e2: &mut ExpDesc<'a>) -> CResult {
        let mut isfloat = false;
        let lt = op == BinOp::Lt;
        let (r1, r2, opcode);
        if let Some(im) = is_sc_number(e2, &mut isfloat) {
            // use an immediate operand
            r1 = self.exp2anyreg(e1)?;
            r2 = im;
            opcode = if lt { OpCode::LtI } else { OpCode::LeI };
        } else if let Some(im) = is_sc_number(e1, &mut isfloat) {
            // transform (A < B) to (B > A) and (A <= B) to (B >= A)
            r1 = self.exp2anyreg(e2)?;
            r2 = im;
            opcode = if lt { OpCode::GtI } else { OpCode::GeI };
        } else {
            // the regular case: compare two registers
            r1 = self.exp2anyreg(e1)?;
            r2 = self.exp2anyreg(e2)?;
            opcode = if lt { OpCode::Lt } else { OpCode::Le };
        }
        self.freeexps(e1, e2);
        e1.k = ExpKind::Jmp(self.condjump(opcode, r1, r2, u32::from(isfloat), 1));
        Ok(())
    }

    /// `==` or `~=`; `e1` was already made a register or a constant by
    /// [`infix`](Self::infix) (`codeeq`).
    fn codeeq(&mut self, op: BinOp, e1: &mut ExpDesc<'a>, e2: &mut ExpDesc<'a>) -> CResult {
        let mut isfloat = false; // not needed here, but kept for symmetry
        if !matches!(e1.k, ExpKind::NonReloc(_)) {
            debug_assert!(matches!(
                e1.k,
                ExpKind::K(_) | ExpKind::KInt(_) | ExpKind::KFlt(_)
            ));
            swap(e1, e2);
        }
        let r1 = self.exp2anyreg(e1)?; // the first expression must be in a register
        let (opcode, r2);
        if let Some(im) = is_sc_number(e2, &mut isfloat) {
            opcode = OpCode::EqI;
            r2 = im; // immediate operand
        } else if self.exp2rk(e2)? {
            opcode = OpCode::EqK;
            r2 = e2.info() as u32; // constant index
        } else {
            opcode = OpCode::Eq; // compare two registers
            r2 = self.exp2anyreg(e2)?;
        }
        self.freeexps(e1, e2);
        let k = u32::from(op == BinOp::Eq);
        e1.k = ExpKind::Jmp(self.condjump(opcode, r1, r2, u32::from(isfloat), k));
        Ok(())
    }

    /// The `OP_CONCAT` for `e1 .. e2`, both in consecutive registers. If
    /// `e2` is a concatenation itself (`..` is right associative), both are
    /// merged into one instruction (`codeconcat`).
    fn codeconcat(&mut self, e1: &ExpDesc<'a>, e2: &ExpDesc<'a>, line: u32) {
        let prev = self.previous_instruction().copied();
        match prev {
            Some(ie2) if get_opcode(ie2) == OpCode::Concat => {
                // 'e2' is a concatenation
                let n = arg_b(ie2); // the number of elements concatenated in 'e2'
                debug_assert_eq!(e1.info() as u32 + 1, arg_a(ie2));
                self.freeexp(e2);
                let pc = self.pc() - 1;
                let i = self.instruction(pc);
                set_arg_a(i, e1.info() as u32); // correct the first element ('e1')
                set_arg_b(i, n + 1); // concatenate one more element
            }
            _ => {
                // 'e2' is not a concatenation
                self.code_abc(OpCode::Concat, e1.info() as u32, 2, 0); // a new concat
                self.freeexp(e2);
                self.fixline(line);
            }
        }
    }
}
