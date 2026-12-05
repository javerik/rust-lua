//! The core of the code generator (`lcode.c`): expression descriptors,
//! emitting instructions with their lines, the constant table, register
//! allocation, jump lists and the discharge of expressions into registers.
//!
//! The operators (`luaK_prefix`, `luaK_infix`, `luaK_posfix` and their
//! helpers) are in `ops.rs`.

use alloc::rc::Rc;

use super::opcodes::{
    MAX_FSTACK, MAXARG_AX, MAXARG_B, MAXARG_BX, MAXARG_C, MAXARG_SJ, MAXARG_VC, MAXINDEXRK, NO_REG,
    OFFSET_SBX, OFFSET_SC, OFFSET_SJ, OpCode, OpMode, arg_a, arg_b, arg_k, arg_sj, create_abck,
    create_abx, create_ax, create_sj, create_vabck, get_opcode, set_arg_a, set_arg_c, set_arg_k,
    set_arg_sj, set_opcode,
};
use super::proto::{
    ABSLINEINFO, AbsLineInfo, Constant, Instruction, LIMLINEDIFF, MAXIWTHABS, PF_VAHID, PF_VATAB,
};
use super::{CResult, Compiler};
use crate::number::{F2I, Number, float_to_int};

/// The end of a jump list (`NO_JUMP`). It is invalid both as an absolute
/// address and as a list link (it would link an entry to itself).
pub(super) const NO_JUMP: i32 = -1;

/// "All results" for calls and returns (`LUA_MULTRET`).
pub(super) const MULTRET: i32 = -1;

/// The longest string the reference interns as a short string
/// (`LUAI_MAXSHORTLEN`). Only short strings can be `RK` keys of
/// `OP_GETFIELD` and friends.
const MAXSHORTLEN: usize = 40;

/// A compile-time value: a constant expression, or the value of a `<const>`
/// variable (the `TValue` of the reference).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum KValue<'a> {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a [u8]),
    /// Owned decoded string stored in `Compiler::owned_strings[id]`.
    OwnedStr(u32),
}

/// A key of the constant cache (`fs->kcache`, a table in the reference).
///
/// `nil` and `0.0` cannot be keys of the reference table; it uses the table
/// itself and the function state as their keys, which are unique per
/// function, like [`Nil`](KCacheKey::Nil) and
/// [`FloatZero`](KCacheKey::FloatZero) here. Other floats are keyed by a
/// value close to them that is never an integer (see `numberk`), stored as
/// its bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KCacheKey<'a> {
    Nil,
    Bool(bool),
    Int(i64),
    FloatZero,
    Float(u64),
    Str(&'a [u8]),
    /// Owned decoded string stored in `Compiler::owned_strings[id]`.
    OwnedStr(u32),
}

/// The kinds of expressions and variables (`expkind`), with their payloads
/// (the `u` union of `expdesc`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ExpKind<'a> {
    /// The last expression of an empty list (`VVOID`).
    Void,
    /// `nil` (`VNIL`).
    Nil,
    /// `true` (`VTRUE`).
    True,
    /// `false` (`VFALSE`).
    False,
    /// A constant in `k`, with its index (`VK`).
    K(u32),
    /// A float constant (`VKFLT`).
    KFlt(f64),
    /// An integer constant (`VKINT`).
    KInt(i64),
    /// A string constant (`VKSTR`).
    KStr(&'a [u8]),
    /// An owned decoded string constant (`VKSTR`), indexed into
    /// `Compiler::owned_strings`.
    KStrOwned(u32),
    /// A value in a fixed register (`VNONRELOC`).
    NonReloc(u32),
    /// A local variable: its register and its index among the function's
    /// active variables (`VLOCAL`).
    Local { ridx: u32, vidx: u32 },
    /// The named vararg parameter (`VVARGVAR`), like [`Local`](Self::Local).
    VargVar { ridx: u32, vidx: u32 },
    /// A global variable (`VGLOBAL`). The payload is the absolute index of
    /// its declaration in the active variables; while searching, -1 means
    /// that the implicit `global *` is in force and -2 that a `global`
    /// declaration ended it (see `searchvar`).
    Global(i32),
    /// An upvalue, with its index (`VUPVAL`).
    Upval(u32),
    /// A compile-time `<const>`, with the absolute index of its declaration
    /// (`VCONST`).
    Const(u32),
    /// `t[k]` with the table and the key in registers (`VINDEXED`).
    Indexed(Ind),
    /// `t[k]` where `t` is the vararg parameter (`VVARGIND`).
    VargInd(Ind),
    /// `t[k]` where `t` is an upvalue and `k` a short string constant
    /// (`VINDEXUP`).
    IndexUp(Ind),
    /// `t[k]` with `k` an integer constant that fits `C` (`VINDEXI`).
    IndexI(Ind),
    /// `t[k]` with `k` a short string constant (`VINDEXSTR`).
    IndexStr(Ind),
    /// A comparison or test, with the position of its jump (`VJMP`).
    Jmp(i32),
    /// A value that can go into any register, with the position of the
    /// instruction that computes it (`VRELOC`).
    Reloc(i32),
    /// A function call, with the position of `OP_CALL` (`VCALL`).
    Call(i32),
    /// `...`, with the position of `OP_VARARG` (`VVARARG`).
    Vararg(i32),
}

/// The operands of an indexed expression (`u.ind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Ind {
    /// The table: a register, or an upvalue for `IndexUp` (`t`).
    pub(super) t: u32,
    /// The key: a register, a constant index, or the integer (`idx`).
    pub(super) idx: u32,
    /// Whether this is a read-only global (`ro`).
    pub(super) ro: bool,
    /// The index of the key in `k` if it is a string, or -1 (`keystr`).
    pub(super) keystr: i32,
}

/// An expression descriptor (`expdesc`): a possibly delayed expression and
/// the jump lists that also produce its value (from `and`/`or`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ExpDesc<'a> {
    pub(super) k: ExpKind<'a>,
    /// Patch list of "exit when true" (`t`).
    pub(super) t: i32,
    /// Patch list of "exit when false" (`f`).
    pub(super) f: i32,
}

impl<'a> ExpDesc<'a> {
    /// An expression of kind `k` without jumps (`init_exp`).
    pub(super) fn new(k: ExpKind<'a>) -> Self {
        ExpDesc {
            k,
            t: NO_JUMP,
            f: NO_JUMP,
        }
    }

    /// Whether the expression has jump lists (`hasjumps`).
    pub(super) fn has_jumps(&self) -> bool {
        self.t != self.f
    }

    /// The register of a [`NonReloc`](ExpKind::NonReloc) expression, or
    /// the position of the instruction of a [`Reloc`](ExpKind::Reloc),
    /// [`Jmp`](ExpKind::Jmp), [`Call`](ExpKind::Call) or
    /// [`Vararg`](ExpKind::Vararg) one, or the index of a [`K`](ExpKind::K)
    /// (`u.info`).
    pub(super) fn info(&self) -> i32 {
        match self.k {
            ExpKind::NonReloc(r) | ExpKind::K(r) => r as i32,
            ExpKind::Jmp(pc) | ExpKind::Reloc(pc) | ExpKind::Call(pc) | ExpKind::Vararg(pc) => pc,
            k => unreachable!("expression {k:?} has no info"),
        }
    }

    /// Whether the expression is a call or `...` (`hasmultret`).
    pub(super) fn has_multret(&self) -> bool {
        matches!(self.k, ExpKind::Call(_) | ExpKind::Vararg(_))
    }

    /// Whether the expression is a variable (`vkisvar`).
    pub(super) fn is_var(&self) -> bool {
        matches!(
            self.k,
            ExpKind::Local { .. }
                | ExpKind::VargVar { .. }
                | ExpKind::Global(_)
                | ExpKind::Upval(_)
                | ExpKind::Const(_)
                | ExpKind::Indexed(_)
                | ExpKind::VargInd(_)
                | ExpKind::IndexUp(_)
                | ExpKind::IndexI(_)
                | ExpKind::IndexStr(_)
        )
    }

    /// Whether the expression is an indexed variable (`vkisindexed`).
    pub(super) fn is_indexed(&self) -> bool {
        matches!(
            self.k,
            ExpKind::Indexed(_)
                | ExpKind::VargInd(_)
                | ExpKind::IndexUp(_)
                | ExpKind::IndexI(_)
                | ExpKind::IndexStr(_)
        )
    }
}

/// Whether `i` fits an `sC` operand (`fitsC`).
pub(super) fn fits_c(i: i64) -> bool {
    (i as u64).wrapping_add(OFFSET_SC as u64) <= u64::from(MAXARG_C)
}

/// Whether `i` fits an `sBx` operand (`fitsBx`).
fn fits_bx(i: i64) -> bool {
    -i64::from(OFFSET_SBX) <= i && i <= i64::from(MAXARG_BX) - i64::from(OFFSET_SBX)
}

/// Whether `e` is a literal integer (`isKint`).
pub(super) fn is_kint(e: &ExpDesc<'_>) -> bool {
    matches!(e.k, ExpKind::KInt(_)) && !e.has_jumps()
}

/// Whether `e` is a literal integer that fits a `C` operand (`isCint`).
fn is_cint(e: &ExpDesc<'_>) -> bool {
    match e.k {
        ExpKind::KInt(i) => !e.has_jumps() && (i as u64) <= u64::from(MAXARG_C),
        _ => false,
    }
}

/// The numeric value of `e`, if it is a numeral (`tonumeral`).
pub(super) fn tonumeral(e: &ExpDesc<'_>) -> Option<Number> {
    if e.has_jumps() {
        return None;
    }
    match e.k {
        ExpKind::KInt(i) => Some(Number::Int(i)),
        ExpKind::KFlt(f) => Some(Number::Float(f)),
        _ => None,
    }
}

/// The expression for the constant value `v` (`const2exp`).
fn const2exp<'a>(v: KValue<'a>) -> ExpKind<'a> {
    match v {
        KValue::Int(i) => ExpKind::KInt(i),
        KValue::Float(f) => ExpKind::KFlt(f),
        KValue::Bool(false) => ExpKind::False,
        KValue::Bool(true) => ExpKind::True,
        KValue::Nil => ExpKind::Nil,
        KValue::Str(s) => ExpKind::KStr(s),
        KValue::OwnedStr(id) => ExpKind::KStrOwned(id),
    }
}

/// The last instruction of a jump chain starting at `i`, skipping jumps to
/// jumps, at most 100 of them (`finaltarget`).
fn finaltarget(code: &[Instruction], mut i: usize) -> usize {
    for _ in 0..100 {
        let pc = code[i];
        if get_opcode(pc) != OpCode::Jmp {
            break;
        }
        i = (i as i64 + i64::from(arg_sj(pc)) + 1) as usize;
    }
    i
}

impl<'a> Compiler<'a> {
    // -----------------------------------------------------------------------
    // Emitting

    /// The position of the next instruction (`fs->pc`).
    pub(super) fn pc(&self) -> i32 {
        self.fs().f.code.len() as i32
    }

    /// The instruction at `pc`.
    pub(super) fn instruction(&mut self, pc: i32) -> &mut Instruction {
        &mut self.fs_mut().f.code[pc as usize]
    }

    /// Emits `i` with the line [`lastline`](Compiler::lastline) and returns
    /// its position (`luaK_code`).
    #[inline]
    pub(super) fn code(&mut self, i: Instruction) -> i32 {
        let line = self.lastline;
        let fs = self.fs_mut();
        let pc = fs.f.code.len() as i32;
        fs.f.code.push(i);
        Self::save_line_info_fs(fs, line, pc);
        pc
    }

    /// Saves the line of the instruction at `pc` (`savelineinfo`): as the
    /// difference from the previous line if that is small and fewer than
    /// [`MAXIWTHABS`] instructions follow the last absolute line, else as an
    /// absolute line.
    #[inline]
    fn save_line_info_fs(fs: &mut super::FuncState<'a>, line: u32, pc: i32) {
        let line = line as i32;
        let mut linedif = line - fs.previousline;
        let counted = u32::from(fs.iwthabs) >= MAXIWTHABS;
        fs.iwthabs = fs.iwthabs.wrapping_add(1);
        if linedif.abs() >= LIMLINEDIFF || counted {
            fs.f.abslineinfo.push(AbsLineInfo { pc, line });
            linedif = i32::from(ABSLINEINFO);
            fs.iwthabs = 1; // restart the counter
        }
        fs.f.lineinfo.push(linedif as i8);
        fs.previousline = line;
    }

    /// Removes the line information of the last instruction
    /// (`removelastlineinfo`). After removing an absolute line, the next
    /// line is absolute too.
    fn remove_last_line_info(&mut self) {
        let fs = self.fs_mut();
        let delta = fs.f.lineinfo.pop().expect("no instruction");
        if delta != ABSLINEINFO {
            fs.previousline -= i32::from(delta);
            fs.iwthabs = fs.iwthabs.wrapping_sub(1);
        } else {
            fs.f.abslineinfo.pop();
            fs.iwthabs = (MAXIWTHABS + 1) as u8; // force an absolute line next
        }
    }

    /// Emits an `iABC` instruction (`luaK_codeABCk`).
    #[inline]
    pub(super) fn code_abck(&mut self, o: OpCode, a: u32, b: u32, c: u32, k: u32) -> i32 {
        debug_assert_eq!(o.mode(), OpMode::IABC);
        debug_assert!(a <= MAX_FSTACK && b <= MAXARG_B && c <= MAXARG_C && k <= 1);
        self.code(create_abck(o, a, b, c, k))
    }

    /// Emits an `iABC` instruction with `k = 0` (`luaK_codeABC`).
    #[inline]
    pub(super) fn code_abc(&mut self, o: OpCode, a: u32, b: u32, c: u32) -> i32 {
        self.code_abck(o, a, b, c, 0)
    }

    /// Emits an `ivABC` instruction (`luaK_codevABCk`).
    #[inline]
    pub(super) fn code_vabck(&mut self, o: OpCode, a: u32, b: u32, c: u32, k: u32) -> i32 {
        debug_assert_eq!(o.mode(), OpMode::IvABC);
        self.code(create_vabck(o, a, b, c, k))
    }

    /// Emits an `iABx` instruction (`luaK_codeABx`).
    #[inline]
    pub(super) fn code_abx(&mut self, o: OpCode, a: u32, bx: u32) -> i32 {
        debug_assert_eq!(o.mode(), OpMode::IABx);
        debug_assert!(bx <= MAXARG_BX);
        self.code(create_abx(o, a, bx))
    }

    /// Emits an `iAsBx` instruction (`codeAsBx`).
    #[inline]
    fn code_asbx(&mut self, o: OpCode, a: u32, sbx: i32) -> i32 {
        debug_assert_eq!(o.mode(), OpMode::IAsBx);
        self.code(create_abx(o, a, (sbx + OFFSET_SBX) as u32))
    }

    /// Emits an `isJ` instruction (`codesJ`).
    #[inline]
    fn code_sj(&mut self, o: OpCode, sj: i32, k: u32) -> i32 {
        debug_assert_eq!(o.mode(), OpMode::IsJ);
        self.code(create_sj(o, (sj + OFFSET_SJ) as u32, k))
    }

    /// Emits an `OP_EXTRAARG` (`codeextraarg`).
    #[inline]
    pub(super) fn code_extraarg(&mut self, a: u32) -> i32 {
        debug_assert!(a <= MAXARG_AX);
        self.code(create_ax(OpCode::ExtraArg, a))
    }

    /// Emits a load of constant `k` into `reg`: `OP_LOADK`, or `OP_LOADKX`
    /// with an `OP_EXTRAARG` if `k` does not fit `Bx` (`luaK_codek`).
    #[inline]
    fn code_k(&mut self, reg: u32, k: u32) -> i32 {
        if k <= MAXARG_BX {
            self.code_abx(OpCode::LoadK, reg, k)
        } else {
            let p = self.code_abx(OpCode::LoadKX, reg, 0);
            self.code_extraarg(k);
            p
        }
    }

    /// Changes the line of the last instruction (`luaK_fixline`).
    pub(super) fn fixline(&mut self, line: u32) {
        self.remove_last_line_info();
        let fs = self.fs_mut();
        let pc = fs.f.code.len() as i32 - 1;
        Self::save_line_info_fs(fs, line, pc);
    }

    /// Removes the last instruction (`removelastinstruction`).
    fn remove_last_instruction(&mut self) {
        self.remove_last_line_info();
        self.fs_mut().f.code.pop();
    }

    /// The previous instruction, unless a jump target may lie between it and
    /// the current position (`previousinstruction`). The reference returns
    /// an invalid instruction instead of `None`.
    pub(super) fn previous_instruction(&mut self) -> Option<&mut Instruction> {
        let fs = self.fs_mut();
        let pc = fs.f.code.len() as i32;
        if pc > fs.lasttarget {
            fs.f.code.last_mut()
        } else {
            None
        }
    }

    /// Sets `n` registers from `from` to nil, merging with a previous
    /// `OP_LOADNIL` if the ranges connect (`luaK_nil`).
    pub(super) fn nil(&mut self, from: u32, n: u32) {
        let mut from = from;
        let mut l = from + n - 1; // last register to set nil
        if let Some(previous) = self.previous_instruction() {
            if get_opcode(*previous) == OpCode::LoadNil {
                let pfrom = arg_a(*previous);
                let pl = pfrom + arg_b(*previous);
                if (pfrom <= from && from <= pl + 1) || (from <= pfrom && pfrom <= l + 1) {
                    from = from.min(pfrom);
                    l = l.max(pl);
                    set_arg_a(previous, from);
                    super::opcodes::set_arg_b(previous, l - from);
                    return;
                }
            }
        }
        self.code_abc(OpCode::LoadNil, from, n - 1, 0);
    }

    // -----------------------------------------------------------------------
    // Jumps

    /// The destination of the jump at `pc`, or [`NO_JUMP`] at the end of a
    /// list (`getjump`).
    fn getjump(&self, pc: i32) -> i32 {
        let offset = arg_sj(self.fs().f.code[pc as usize]);
        if offset == NO_JUMP {
            NO_JUMP
        } else {
            pc + 1 + offset
        }
    }

    /// Makes the jump at `pc` go to `dest` (`fixjump`).
    fn fixjump(&mut self, pc: i32, dest: i32) -> CResult {
        debug_assert!(dest != NO_JUMP);
        let offset = dest - (pc + 1);
        if !(-OFFSET_SJ <= offset && offset <= MAXARG_SJ as i32 - OFFSET_SJ) {
            return Err(self.sem_error(b"control structure too long"));
        }
        let jmp = self.instruction(pc);
        debug_assert_eq!(get_opcode(*jmp), OpCode::Jmp);
        set_arg_sj(jmp, offset);
        Ok(())
    }

    /// Appends jump list `l2` to jump list `l1` (`luaK_concat`).
    pub(super) fn concat(&mut self, l1: &mut i32, l2: i32) -> CResult {
        if l2 == NO_JUMP {
            return Ok(());
        }
        if *l1 == NO_JUMP {
            *l1 = l2;
            return Ok(());
        }
        let mut list = *l1;
        loop {
            let next = self.getjump(list);
            if next == NO_JUMP {
                break;
            }
            list = next;
        }
        self.fixjump(list, l2)
    }

    /// Emits a jump to be patched later and returns its position
    /// (`luaK_jump`).
    pub(super) fn jump(&mut self) -> i32 {
        self.code_sj(OpCode::Jmp, NO_JUMP, 0)
    }

    /// Emits the return of `nret` values from register `first`; `nret` may be
    /// [`MULTRET`] (`luaK_ret`).
    pub(super) fn ret(&mut self, first: u32, nret: i32) -> CResult {
        let op = match nret {
            0 => OpCode::Return0,
            1 => OpCode::Return1,
            _ => OpCode::Return,
        };
        let b = (nret + 1) as u32;
        self.check_limit(b, MAXARG_B, "returns")?;
        self.code_abc(op, first, b, 0);
        Ok(())
    }

    /// Emits a test or comparison followed by a jump, and returns the jump's
    /// position (`condjump`).
    pub(super) fn condjump(&mut self, op: OpCode, a: u32, b: u32, c: u32, k: u32) -> i32 {
        self.code_abck(op, a, b, c, k);
        self.jump()
    }

    /// Marks the current position as a jump target and returns it
    /// (`luaK_getlabel`).
    pub(super) fn getlabel(&mut self) -> i32 {
        let pc = self.pc();
        self.fs_mut().lasttarget = pc;
        pc
    }

    /// The position of the instruction that controls the jump at `pc`: its
    /// test, or the jump itself if it is unconditional (`getjumpcontrol`).
    fn getjumpcontrol(&self, pc: i32) -> i32 {
        let code = &self.fs().f.code;
        if pc >= 1 && get_opcode(code[pc as usize - 1]).test_t_mode() {
            pc - 1
        } else {
            pc
        }
    }

    /// Patches the destination register of the `OP_TESTSET` that controls
    /// the jump at `node`, or turns it into an `OP_TEST` if `reg` is
    /// [`NO_REG`] or already holds the value. Returns false if the
    /// instruction is not an `OP_TESTSET` (`patchtestreg`).
    fn patchtestreg(&mut self, node: i32, reg: u32) -> bool {
        let pc = self.getjumpcontrol(node);
        let i = self.instruction(pc);
        if get_opcode(*i) != OpCode::TestSet {
            return false;
        }
        if reg != NO_REG && reg != arg_b(*i) {
            set_arg_a(i, reg);
        } else {
            *i = create_abck(OpCode::Test, arg_b(*i), 0, 0, arg_k(*i));
        }
        true
    }

    /// Makes no test of the list produce a value (`removevalues`).
    pub(super) fn removevalues(&mut self, mut list: i32) {
        while list != NO_JUMP {
            self.patchtestreg(list, NO_REG);
            list = self.getjump(list);
        }
    }

    /// Patches a jump list: tests that produce values jump to `vtarget` and
    /// put their values into `reg`; the other jumps go to `dtarget`
    /// (`patchlistaux`).
    fn patchlistaux(&mut self, mut list: i32, vtarget: i32, reg: u32, dtarget: i32) -> CResult {
        while list != NO_JUMP {
            let next = self.getjump(list);
            if self.patchtestreg(list, reg) {
                self.fixjump(list, vtarget)?;
            } else {
                self.fixjump(list, dtarget)?;
            }
            list = next;
        }
        Ok(())
    }

    /// Makes all jumps of `list` go to `target`, which must already be
    /// coded (`luaK_patchlist`).
    pub(super) fn patchlist(&mut self, list: i32, target: i32) -> CResult {
        debug_assert!(target <= self.pc());
        self.patchlistaux(list, target, NO_REG, target)
    }

    /// Makes all jumps of `list` go to the current position, marked as a
    /// jump target (`luaK_patchtohere`).
    pub(super) fn patchtohere(&mut self, list: i32) -> CResult {
        let hr = self.getlabel();
        self.patchlist(list, hr)
    }

    // -----------------------------------------------------------------------
    // Registers

    /// Makes sure that `n` more registers fit, keeping track of the maximum
    /// stack size (`luaK_checkstack`).
    pub(super) fn checkstack(&mut self, n: i32) -> CResult {
        let newstack = self.fs().freereg as i32 + n;
        if newstack > i32::from(self.fs().f.maxstacksize) {
            self.check_limit(newstack as u32, MAX_FSTACK, "registers")?;
            self.fs_mut().f.maxstacksize = newstack as u8;
        }
        Ok(())
    }

    /// Reserves `n` registers (`luaK_reserveregs`).
    pub(super) fn reserveregs(&mut self, n: i32) -> CResult {
        self.checkstack(n)?;
        let fs = self.fs_mut();
        fs.freereg = (fs.freereg as i32 + n) as u32;
        Ok(())
    }

    /// Frees register `reg` unless it holds a local variable (`freereg`).
    pub(super) fn freereg(&mut self, reg: u32) {
        if reg >= self.nvarstack() {
            let fs = self.fs_mut();
            fs.freereg -= 1;
            debug_assert_eq!(reg, fs.freereg);
        }
    }

    /// Frees two registers in the right order (`freeregs`).
    fn freeregs(&mut self, r1: u32, r2: u32) {
        if r1 > r2 {
            self.freereg(r1);
            self.freereg(r2);
        } else {
            self.freereg(r2);
            self.freereg(r1);
        }
    }

    /// Frees the register of `e`, if it has one (`freeexp`).
    pub(super) fn freeexp(&mut self, e: &ExpDesc<'a>) {
        if let ExpKind::NonReloc(r) = e.k {
            self.freereg(r);
        }
    }

    /// Frees the registers of `e1` and `e2` in the right order (`freeexps`).
    pub(super) fn freeexps(&mut self, e1: &ExpDesc<'a>, e2: &ExpDesc<'a>) {
        let reg = |e: &ExpDesc<'a>| match e.k {
            ExpKind::NonReloc(r) => r as i64,
            _ => -1,
        };
        let (r1, r2) = (reg(e1), reg(e2));
        if r1 > r2 {
            if r1 >= 0 {
                self.freereg(r1 as u32);
            }
            if r2 >= 0 {
                self.freereg(r2 as u32);
            }
        } else {
            if r2 >= 0 {
                self.freereg(r2 as u32);
            }
            if r1 >= 0 {
                self.freereg(r1 as u32);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Constants

    /// Adds `v` to the constants and returns its index (`addk`).
    fn addk(&mut self, v: Constant) -> CResult<u32> {
        let nk = self.fs().f.constants.len();
        self.check_grow(nk, MAXARG_AX as usize, "constants")?;
        self.fs_mut().f.constants.push(v);
        Ok(nk as u32)
    }

    /// The index of the constant cached under `key`, or of the new constant
    /// produced by `make_v` (`k2proto`).
    #[inline]
    fn k2proto(&mut self, key: KCacheKey<'a>, make_v: impl FnOnce() -> Constant) -> CResult<u32> {
        let h = super::kcache::hash_key(&key, &self.owned_strings);
        if let Some(k) = self.fs().kcache.get_hashed(h, &key, &self.owned_strings) {
            return Ok(k);
        }
        let k = self.addk(make_v())?;
        let owned = &self.owned_strings;
        self.funcs
            .last_mut()
            .expect("no function is being compiled")
            .kcache
            .insert_hashed(h, key, k, owned);
        Ok(k)
    }

    /// The index of string constant `s` (`stringK`).
    pub(super) fn string_k(&mut self, s: &'a [u8]) -> CResult<u32> {
        self.k2proto(KCacheKey::Str(s), || Constant::Str(Rc::from(s)))
    }

    /// The index of an owned decoded string constant in
    /// `self.owned_strings[id]` (`stringK`).
    pub(super) fn string_k_owned(&mut self, id: u32) -> CResult<u32> {
        let key = KCacheKey::OwnedStr(id);
        let h = super::kcache::hash_key(&key, &self.owned_strings);
        if let Some(k) = self.fs().kcache.get_hashed(h, &key, &self.owned_strings) {
            return Ok(k);
        }
        let rc = Rc::clone(&self.owned_strings[id as usize]);
        let k = self.addk(Constant::Str(rc))?;
        let owned = &self.owned_strings;
        self.funcs
            .last_mut()
            .expect("no function is being compiled")
            .kcache
            .insert_hashed(h, key, k, owned);
        Ok(k)
    }

    /// The index of integer constant `n` (`luaK_intK`).
    fn int_k(&mut self, n: i64) -> CResult<u32> {
        self.k2proto(KCacheKey::Int(n), || Constant::Int(n))
    }

    /// The index of float constant `r` (`luaK_numberK`).
    ///
    /// Floats with integral values must not share the cache keys of
    /// integers, so the key is `r` plus its smallest significant
    /// power-of-two fraction (2^-52 relative). That key can still be an
    /// integer (above 2^53) or collide with another float; then the constant
    /// is added again instead of reused, as in the reference.
    pub(super) fn number_k(&mut self, r: f64) -> CResult<u32> {
        if r == 0.0 {
            return self.k2proto(KCacheKey::FloatZero, || Constant::Float(r));
        }
        let q = f64::EPSILON; // 2^-52: `ldexp(1.0, -l_floatatt(MANT_DIG) + 1)`
        let k = r * (1.0 + q);
        if float_to_int(k, F2I::Exact).is_none() {
            let n = self.k2proto(KCacheKey::Float(k.to_bits()), || Constant::Float(r))?;
            if matches!(self.fs().f.constants[n as usize], Constant::Float(v) if v == r) {
                return Ok(n);
            }
        }
        self.addk(Constant::Float(r))
    }

    /// The index of `false` (`boolF`).
    fn bool_f(&mut self) -> CResult<u32> {
        self.k2proto(KCacheKey::Bool(false), || Constant::Bool(false))
    }

    /// The index of `true` (`boolT`).
    fn bool_t(&mut self) -> CResult<u32> {
        self.k2proto(KCacheKey::Bool(true), || Constant::Bool(true))
    }

    /// The index of `nil` (`nilK`).
    fn nil_k(&mut self) -> CResult<u32> {
        self.k2proto(KCacheKey::Nil, || Constant::Nil)
    }

    /// Loads integer `i` into `reg` (`luaK_int`).
    pub(super) fn int(&mut self, reg: u32, i: i64) -> CResult {
        if fits_bx(i) {
            self.code_asbx(OpCode::LoadI, reg, i as i32);
        } else {
            let k = self.int_k(i)?;
            self.code_k(reg, k);
        }
        Ok(())
    }

    /// Loads float `f` into `reg` (`luaK_float`).
    fn float(&mut self, reg: u32, f: f64) -> CResult {
        match float_to_int(f, F2I::Exact) {
            Some(fi) if fits_bx(fi) => {
                self.code_asbx(OpCode::LoadF, reg, fi as i32);
            }
            _ => {
                let k = self.number_k(f)?;
                self.code_k(reg, k);
            }
        }
        Ok(())
    }

    /// The value of `e`, if it is a constant (`luaK_exp2const`).
    pub(super) fn exp2const(&self, e: &ExpDesc<'a>) -> Option<KValue<'a>> {
        if e.has_jumps() {
            return None;
        }
        match e.k {
            ExpKind::False => Some(KValue::Bool(false)),
            ExpKind::True => Some(KValue::Bool(true)),
            ExpKind::Nil => Some(KValue::Nil),
            ExpKind::KStr(s) => Some(KValue::Str(s)),
            ExpKind::KStrOwned(id) => Some(KValue::OwnedStr(id)),
            ExpKind::Const(info) => Some(self.actvar[info as usize].k),
            _ => tonumeral(e).map(|n| match n {
                Number::Int(i) => KValue::Int(i),
                Number::Float(f) => KValue::Float(f),
            }),
        }
    }

    /// Whether `e` is a short string constant that fits an `RK` operand
    /// (`isKstr`).
    pub(super) fn is_kstr(&self, e: &ExpDesc<'a>) -> bool {
        match e.k {
            ExpKind::K(info) => {
                !e.has_jumps()
                    && info <= MAXINDEXRK
                    && matches!(&self.fs().f.constants[info as usize],
                                Constant::Str(s) if s.len() <= MAXSHORTLEN)
            }
            _ => false,
        }
    }

    /// Emits the check of `OP_ERRNNIL` that global `var` is still nil
    /// before it is initialized; `k` is the index of its name in the
    /// constants (`luaK_codecheckglobal`).
    pub(super) fn codecheckglobal(&mut self, var: &mut ExpDesc<'a>, k: i32, line: u32) -> CResult {
        self.exp2anyreg(var)?;
        self.fixline(line);
        let k = if k >= MAXARG_BX as i32 { 0 } else { k + 1 };
        self.code_abx(OpCode::ErrNNil, var.info() as u32, k as u32);
        self.fixline(line);
        self.freeexp(var);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Discharging

    /// Makes call or vararg expression `e` return `nresults` values, which
    /// may be [`MULTRET`] (`luaK_setreturns`).
    pub(super) fn setreturns(&mut self, e: &mut ExpDesc<'a>, nresults: i32) -> CResult {
        self.check_limit((nresults + 1) as u32, MAXARG_C, "multiple results")?;
        let freereg = self.fs().freereg;
        let pc = e.info();
        let i = self.instruction(pc);
        set_arg_c(i, (nresults + 1) as u32);
        if let ExpKind::Vararg(_) = e.k {
            set_arg_a(i, freereg);
            self.reserveregs(1)?;
        } else {
            debug_assert!(matches!(e.k, ExpKind::Call(_)));
        }
        Ok(())
    }

    /// Makes a call or vararg expression return all values
    /// (`luaK_setmultret`).
    pub(super) fn setmultret(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        self.setreturns(e, MULTRET)
    }

    /// Turns a string constant into a `K` expression and returns its index
    /// (`str2K`).
    fn str2k(&mut self, e: &mut ExpDesc<'a>) -> CResult<u32> {
        let k = match e.k {
            ExpKind::KStr(s) => self.string_k(s)?,
            ExpKind::KStrOwned(id) => self.string_k_owned(id)?,
            _ => unreachable!("not a string constant"),
        };
        e.k = ExpKind::K(k);
        Ok(k)
    }

    /// Makes a call or vararg expression return one value
    /// (`luaK_setoneret`). A call's value is in its base register; a vararg
    /// value can go anywhere.
    pub(super) fn setoneret(&mut self, e: &mut ExpDesc<'a>) {
        match e.k {
            ExpKind::Call(pc) => {
                let i = *self.instruction(pc);
                debug_assert_eq!(super::opcodes::arg_c(i), 2);
                e.k = ExpKind::NonReloc(arg_a(i));
            }
            ExpKind::Vararg(pc) => {
                set_arg_c(self.instruction(pc), 2);
                e.k = ExpKind::Reloc(pc);
            }
            _ => {}
        }
    }

    /// Turns the vararg parameter of function `fsi` into a regular local,
    /// because the function needs a real vararg table (`luaK_vapar2local`).
    pub(super) fn vapar2local(&mut self, fsi: usize, e: &mut ExpDesc<'a>) {
        self.funcs[fsi].f.flag |= PF_VATAB;
        if let ExpKind::VargVar { ridx, vidx } = e.k {
            e.k = ExpKind::Local { ridx, vidx };
        }
    }

    /// Makes sure that `e` is not a variable or a `<const>`; it may still
    /// have jump lists (`luaK_dischargevars`).
    #[inline]
    pub(super) fn dischargevars(&mut self, e: &mut ExpDesc<'a>) {
        match e.k {
            ExpKind::Const(info) => e.k = const2exp(self.actvar[info as usize].k),
            ExpKind::VargVar { ridx, .. } => {
                let fsi = self.funcs.len() - 1;
                self.vapar2local(fsi, e);
                e.k = ExpKind::NonReloc(ridx);
            }
            ExpKind::Local { ridx, .. } => e.k = ExpKind::NonReloc(ridx),
            ExpKind::Upval(idx) => {
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetUpval, 0, idx, 0));
            }
            ExpKind::IndexUp(ind) => {
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetTabUp, 0, ind.t, ind.idx));
            }
            ExpKind::IndexI(ind) => {
                self.freereg(ind.t);
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetI, 0, ind.t, ind.idx));
            }
            ExpKind::IndexStr(ind) => {
                self.freereg(ind.t);
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetField, 0, ind.t, ind.idx));
            }
            ExpKind::Indexed(ind) => {
                self.freeregs(ind.t, ind.idx);
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetTable, 0, ind.t, ind.idx));
            }
            ExpKind::VargInd(ind) => {
                self.freeregs(ind.t, ind.idx);
                e.k = ExpKind::Reloc(self.code_abc(OpCode::GetVarg, 0, ind.t, ind.idx));
            }
            ExpKind::Vararg(_) | ExpKind::Call(_) => self.setoneret(e),
            _ => {}
        }
    }

    /// Puts the value of `e` into register `reg`, making it a `NonReloc`
    /// expression; it may still have jump lists (`discharge2reg`).
    #[inline]
    fn discharge2reg(&mut self, e: &mut ExpDesc<'a>, reg: u32) -> CResult {
        self.dischargevars(e);
        match e.k {
            ExpKind::Nil => self.nil(reg, 1),
            ExpKind::False => {
                self.code_abc(OpCode::LoadFalse, reg, 0, 0);
            }
            ExpKind::True => {
                self.code_abc(OpCode::LoadTrue, reg, 0, 0);
            }
            ExpKind::KStr(_) | ExpKind::KStrOwned(_) => {
                let k = self.str2k(e)?;
                self.code_k(reg, k);
            }
            ExpKind::K(k) => {
                self.code_k(reg, k);
            }
            ExpKind::KFlt(f) => self.float(reg, f)?,
            ExpKind::KInt(i) => self.int(reg, i)?,
            ExpKind::Reloc(pc) => set_arg_a(self.instruction(pc), reg),
            ExpKind::NonReloc(r) => {
                if reg != r {
                    self.code_abc(OpCode::Move, reg, r, 0);
                }
            }
            _ => {
                debug_assert!(matches!(e.k, ExpKind::Jmp(_)));
                return Ok(()); // nothing to do
            }
        }
        e.k = ExpKind::NonReloc(reg);
        Ok(())
    }

    /// Puts the value of `e` into some register (`discharge2anyreg`).
    #[inline]
    pub(super) fn discharge2anyreg(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        if !matches!(e.k, ExpKind::NonReloc(_)) {
            self.reserveregs(1)?;
            let reg = self.fs().freereg - 1;
            self.discharge2reg(e, reg)?;
        }
        Ok(())
    }

    /// Emits a boolean load that may be a jump target (`code_loadbool`).
    fn code_loadbool(&mut self, a: u32, op: OpCode) -> i32 {
        self.getlabel();
        self.code_abc(op, a, 0, 0)
    }

    /// Whether a jump of `list` does not produce a value, or produces an
    /// inverted one (`need_value`).
    fn need_value(&self, mut list: i32) -> bool {
        while list != NO_JUMP {
            let i = self.fs().f.code[self.getjumpcontrol(list) as usize];
            if get_opcode(i) != OpCode::TestSet {
                return true;
            }
            list = self.getjump(list);
        }
        false
    }

    /// Puts the final value of `e`, including the values of its jump lists,
    /// into register `reg` (`exp2reg`).
    #[inline]
    fn exp2reg(&mut self, e: &mut ExpDesc<'a>, reg: u32) -> CResult {
        self.discharge2reg(e, reg)?;
        if let ExpKind::Jmp(pc) = e.k {
            let mut t = e.t;
            self.concat(&mut t, pc)?; // put this jump in 't' list
            e.t = t;
        }
        if e.has_jumps() {
            let mut p_f = NO_JUMP; // position of an eventual LOAD false
            let mut p_t = NO_JUMP; // position of an eventual LOAD true
            if self.need_value(e.t) || self.need_value(e.f) {
                let fj = if let ExpKind::Jmp(_) = e.k {
                    NO_JUMP
                } else {
                    self.jump()
                };
                p_f = self.code_loadbool(reg, OpCode::LFalseSkip);
                p_t = self.code_loadbool(reg, OpCode::LoadTrue);
                // jump around these booleans if 'e' is not a test
                self.patchtohere(fj)?;
            }
            let final_ = self.getlabel(); // position after the whole expression
            self.patchlistaux(e.f, final_, reg, p_f)?;
            self.patchlistaux(e.t, final_, reg, p_t)?;
        }
        e.f = NO_JUMP;
        e.t = NO_JUMP;
        e.k = ExpKind::NonReloc(reg);
        Ok(())
    }

    /// Puts the final value of `e` into the next free register
    /// (`luaK_exp2nextreg`).
    #[inline]
    pub(super) fn exp2nextreg(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        self.dischargevars(e);
        self.freeexp(e);
        self.reserveregs(1)?;
        let reg = self.fs().freereg - 1;
        self.exp2reg(e, reg)
    }

    /// Puts the final value of `e` into some register and returns it
    /// (`luaK_exp2anyreg`).
    #[inline]
    pub(super) fn exp2anyreg(&mut self, e: &mut ExpDesc<'a>) -> CResult<u32> {
        self.dischargevars(e);
        if let ExpKind::NonReloc(reg) = e.k {
            if !e.has_jumps() {
                return Ok(reg); // already in a register
            }
            if reg >= self.nvarstack() {
                // not a local: put the final result into it
                self.exp2reg(e, reg)?;
                return Ok(reg);
            }
            // A local cannot hold the values of the jumps: use the next
            // register, below.
        }
        self.exp2nextreg(e)?;
        Ok(e.info() as u32)
    }

    /// Puts the final value of `e` into a register, unless it is an upvalue
    /// or the vararg parameter (`luaK_exp2anyregup`).
    pub(super) fn exp2anyregup(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        if !matches!(e.k, ExpKind::Upval(_) | ExpKind::VargVar { .. }) || e.has_jumps() {
            self.exp2anyreg(e)?;
        }
        Ok(())
    }

    /// Puts the final value of `e` into a register, unless it is a constant
    /// (`luaK_exp2val`).
    pub(super) fn exp2val(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        if matches!(e.k, ExpKind::Jmp(_)) || e.has_jumps() {
            self.exp2anyreg(e)?;
        } else {
            self.dischargevars(e);
        }
        Ok(())
    }

    /// Tries to make `e` a `K` expression with an index that fits an `RK`
    /// operand (`luaK_exp2K`). The constant is added even if its index does
    /// not fit.
    pub(super) fn exp2k(&mut self, e: &mut ExpDesc<'a>) -> CResult<bool> {
        if !e.has_jumps() {
            let info = match e.k {
                ExpKind::True => self.bool_t()?,
                ExpKind::False => self.bool_f()?,
                ExpKind::Nil => self.nil_k()?,
                ExpKind::KInt(i) => self.int_k(i)?,
                ExpKind::KFlt(f) => self.number_k(f)?,
                ExpKind::KStr(s) => self.string_k(s)?,
                ExpKind::KStrOwned(id) => self.string_k_owned(id)?,
                ExpKind::K(info) => info,
                _ => return Ok(false), // not a constant
            };
            if info <= MAXINDEXRK {
                e.k = ExpKind::K(info);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Makes `e` a register or a constant that fits an `RK` operand; returns
    /// whether it is a constant (`exp2RK`).
    pub(super) fn exp2rk(&mut self, e: &mut ExpDesc<'a>) -> CResult<bool> {
        if self.exp2k(e)? {
            Ok(true)
        } else {
            self.exp2anyreg(e)?;
            Ok(false)
        }
    }

    /// Emits `o A B RK(ec)` (`codeABRK`).
    fn code_abrk(&mut self, o: OpCode, a: u32, b: u32, ec: &mut ExpDesc<'a>) -> CResult {
        let k = self.exp2rk(ec)?;
        self.code_abck(o, a, b, ec.info() as u32, u32::from(k));
        Ok(())
    }

    /// Stores the value of `ex` into variable `var` (`luaK_storevar`).
    pub(super) fn storevar(&mut self, var: &ExpDesc<'a>, ex: &mut ExpDesc<'a>) -> CResult {
        match var.k {
            ExpKind::Local { ridx, .. } => {
                self.freeexp(ex);
                return self.exp2reg(ex, ridx); // compute 'ex' into the right place
            }
            ExpKind::Upval(idx) => {
                let e = self.exp2anyreg(ex)?;
                self.code_abc(OpCode::SetUpval, e, idx, 0);
            }
            ExpKind::IndexUp(ind) => self.code_abrk(OpCode::SetTabUp, ind.t, ind.idx, ex)?,
            ExpKind::IndexI(ind) => self.code_abrk(OpCode::SetI, ind.t, ind.idx, ex)?,
            ExpKind::IndexStr(ind) => self.code_abrk(OpCode::SetField, ind.t, ind.idx, ex)?,
            ExpKind::VargInd(ind) => {
                self.fs_mut().f.flag |= PF_VATAB; // the function needs a vararg table
                self.code_abrk(OpCode::SetTable, ind.t, ind.idx, ex)?;
            }
            ExpKind::Indexed(ind) => self.code_abrk(OpCode::SetTable, ind.t, ind.idx, ex)?,
            k => unreachable!("cannot store into {k:?}"),
        }
        self.freeexp(ex);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Conditions

    /// Negates the comparison `e` (`negatecondition`).
    pub(super) fn negatecondition(&mut self, e: &ExpDesc<'a>) {
        let pc = self.getjumpcontrol(e.info());
        let i = self.instruction(pc);
        debug_assert!(
            get_opcode(*i).test_t_mode()
                && get_opcode(*i) != OpCode::TestSet
                && get_opcode(*i) != OpCode::Test
        );
        let k = arg_k(*i) ^ 1;
        set_arg_k(i, k);
    }

    /// Emits a jump taken if `e` is `cond`, and returns its position. A
    /// `not` just before is removed and the condition inverted
    /// (`jumponcond`).
    fn jumponcond(&mut self, e: &mut ExpDesc<'a>, cond: bool) -> CResult<i32> {
        if let ExpKind::Reloc(pc) = e.k {
            let ie = *self.instruction(pc);
            if get_opcode(ie) == OpCode::Not {
                self.remove_last_instruction(); // remove the previous OP_NOT
                return Ok(self.condjump(OpCode::Test, arg_b(ie), 0, 0, u32::from(!cond)));
            }
        }
        self.discharge2anyreg(e)?;
        self.freeexp(e);
        Ok(self.condjump(OpCode::TestSet, NO_REG, e.info() as u32, 0, u32::from(cond)))
    }

    /// Emits code that falls through if `e` is true and jumps otherwise
    /// (`luaK_goiftrue`).
    pub(super) fn goiftrue(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        self.dischargevars(e);
        let pc = match e.k {
            ExpKind::Jmp(pc) => {
                self.negatecondition(e); // jump when it is false
                pc
            }
            ExpKind::K(_)
            | ExpKind::KFlt(_)
            | ExpKind::KInt(_)
            | ExpKind::KStr(_)
            | ExpKind::KStrOwned(_)
            | ExpKind::True => NO_JUMP, // always true; do nothing
            _ => self.jumponcond(e, false)?, // jump when false
        };
        let mut f = e.f;
        self.concat(&mut f, pc)?; // insert the new jump into the false list
        e.f = f;
        self.patchtohere(e.t)?; // the true list jumps to here (falls through)
        e.t = NO_JUMP;
        Ok(())
    }

    /// Emits code that falls through if `e` is false and jumps otherwise
    /// (`luaK_goiffalse`).
    pub(super) fn goiffalse(&mut self, e: &mut ExpDesc<'a>) -> CResult {
        self.dischargevars(e);
        let pc = match e.k {
            ExpKind::Jmp(pc) => pc,                   // already jumps if true
            ExpKind::Nil | ExpKind::False => NO_JUMP, // always false; do nothing
            _ => self.jumponcond(e, true)?,           // jump if true
        };
        let mut t = e.t;
        self.concat(&mut t, pc)?; // insert the new jump into the 't' list
        e.t = t;
        self.patchtohere(e.f)?; // the false list jumps to here (falls through)
        e.f = NO_JUMP;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Indexing

    /// Turns `e` into `e.key(e,`: the method and the receiver in two
    /// consecutive registers (`luaK_self`).
    pub(super) fn self_(&mut self, e: &mut ExpDesc<'a>, key: &mut ExpDesc<'a>) -> CResult {
        self.exp2anyreg(e)?;
        let ereg = e.info() as u32; // the register with the receiver
        self.freeexp(e);
        let base = self.fs().freereg; // base register for OP_SELF
        e.k = ExpKind::NonReloc(base);
        self.reserveregs(2)?; // method and 'self' produced by OP_SELF
        let ExpKind::KStr(name) = key.k else {
            unreachable!("method name is not a string");
        };
        // is the method name a short string in a valid K index?
        if name.len() <= MAXSHORTLEN && self.exp2k(key)? {
            self.code_abck(OpCode::OpSelf, base, ereg, key.info() as u32, 0);
        } else {
            // cannot use OP_SELF: use MOVE + GETTABLE
            self.exp2anyreg(key)?; // put the method name into a register
            self.code_abc(OpCode::Move, base + 1, ereg, 0); // copy 'self' to base + 1
            self.code_abc(OpCode::GetTable, base, ereg, key.info() as u32);
        }
        self.freeexp(key);
        Ok(())
    }

    /// Turns `t` into the indexed expression `t[k]` (`luaK_indexed`). `t`
    /// must already be in a register or an upvalue, or be the vararg
    /// parameter. An upvalue can only be indexed by a short string constant.
    pub(super) fn indexed(&mut self, t: &mut ExpDesc<'a>, k: &mut ExpDesc<'a>) -> CResult {
        let mut keystr = -1;
        if matches!(k.k, ExpKind::KStr(_) | ExpKind::KStrOwned(_)) {
            keystr = self.str2k(k)? as i32;
        }
        debug_assert!(
            !t.has_jumps()
                && matches!(
                    t.k,
                    ExpKind::Local { .. }
                        | ExpKind::VargVar { .. }
                        | ExpKind::NonReloc(_)
                        | ExpKind::Upval(_)
                )
        );
        if matches!(t.k, ExpKind::Upval(_)) && !self.is_kstr(k) {
            self.exp2anyreg(t)?; // an upvalue indexed by a non-'Kstr': put it in a register
        }
        let ind = |t, idx| Ind {
            t,
            idx,
            ro: false,
            keystr,
        };
        t.k = match t.k {
            ExpKind::Upval(up) => {
                debug_assert!(self.is_kstr(k));
                ExpKind::IndexUp(ind(up, k.info() as u32)) // literal short string
            }
            ExpKind::VargVar { ridx, .. } => {
                let kreg = self.exp2anyreg(k)?; // put the key in some register
                debug_assert_eq!(ridx, u32::from(self.fs().f.numparams));
                ExpKind::VargInd(ind(ridx, kreg))
            }
            ExpKind::Local { ridx: treg, .. } | ExpKind::NonReloc(treg) => {
                if self.is_kstr(k) {
                    ExpKind::IndexStr(ind(treg, k.info() as u32)) // literal short string
                } else if is_cint(k) {
                    let ExpKind::KInt(i) = k.k else {
                        unreachable!()
                    };
                    ExpKind::IndexI(ind(treg, i as u32))
                } else {
                    ExpKind::Indexed(ind(treg, self.exp2anyreg(k)?)) // register
                }
            }
            kind => unreachable!("cannot index {kind:?}"),
        };
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Tables

    /// Fills in the `OP_NEWTABLE` at `pc` and its `OP_EXTRAARG` with the
    /// table's register and sizes (`luaK_settablesize`).
    pub(super) fn settablesize(&mut self, pc: i32, ra: u32, asize: u32, hsize: u32) {
        let extra = asize / (MAXARG_VC + 1); // higher bits of the array size
        let rc = asize % (MAXARG_VC + 1); // lower bits of the array size
        let k = u32::from(extra > 0); // whether it needs the extra argument
        let hsize = if hsize != 0 { ceil_log2(hsize) + 1 } else { 0 };
        *self.instruction(pc) = create_vabck(OpCode::NewTable, ra, hsize, rc, k);
        *self.instruction(pc + 1) = create_ax(OpCode::ExtraArg, extra);
    }

    /// Emits an `OP_SETLIST` that stores `tostore` values (or all up to the
    /// stack top, for [`MULTRET`]) from the registers after `base` into the
    /// table in `base`; `nelems` is the table's size plus those values
    /// (`luaK_setlist`).
    pub(super) fn setlist(&mut self, base: u32, nelems: u32, tostore: i32) {
        debug_assert!(tostore != 0);
        let tostore = if tostore == MULTRET {
            0
        } else {
            tostore as u32
        };
        if nelems <= MAXARG_VC {
            self.code_vabck(OpCode::SetList, base, tostore, nelems, 0);
        } else {
            let extra = nelems / (MAXARG_VC + 1);
            self.code_vabck(OpCode::SetList, base, tostore, nelems % (MAXARG_VC + 1), 1);
            self.code_extraarg(extra);
        }
        self.fs_mut().freereg = base + 1; // free the registers with the values
    }

    // -----------------------------------------------------------------------
    // Final pass

    /// The final pass over the code of a function (`luaK_finish`): returns
    /// that must close upvalues or correct a vararg frame become
    /// `OP_RETURN` with `k` and `C` set, vararg accesses use the vararg
    /// table if there is one, and jumps to jumps go to the final target.
    pub(super) fn finish(&mut self) -> CResult {
        let needclose = self.fs().needclose;
        {
            let f = &mut self.fs_mut().f;
            if f.flag & PF_VATAB != 0 {
                f.flag &= !PF_VAHID; // with a vararg table, no hidden arguments
            }
        }
        let numparams = u32::from(self.fs().f.numparams);
        for i in 0..self.fs().f.code.len() {
            let f = &mut self.fs_mut().f;
            let vahid = f.flag & PF_VAHID != 0;
            let vatab = f.flag & PF_VATAB != 0;
            let pc = &mut f.code[i];
            match get_opcode(*pc) {
                op @ (OpCode::Return0 | OpCode::Return1 | OpCode::Return | OpCode::TailCall) => {
                    if matches!(op, OpCode::Return0 | OpCode::Return1) {
                        if !(needclose || vahid) {
                            continue; // no extra work
                        }
                        // use OP_RETURN to do the extra work
                        set_opcode(pc, OpCode::Return);
                    }
                    if needclose {
                        set_arg_k(pc, 1); // it needs to close
                    }
                    if vahid {
                        set_arg_c(pc, numparams + 1); // it uses hidden arguments
                    }
                }
                OpCode::GetVarg => {
                    if vatab {
                        set_opcode(pc, OpCode::GetTable); // get the vararg from the table
                    }
                }
                OpCode::Vararg => {
                    if vatab {
                        set_arg_k(pc, 1); // get the varargs from the table
                    }
                }
                OpCode::Jmp => {
                    // jump directly to the final target
                    let target = finaltarget(&f.code, i);
                    self.fixjump(i as i32, target as i32)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// `ceil(log2(x))` for `x >= 1` (`luaO_ceillog2`).
fn ceil_log2(x: u32) -> u32 {
    debug_assert!(x > 0);
    32 - (x - 1).leading_zeros()
}
