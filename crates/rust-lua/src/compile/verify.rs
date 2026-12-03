//! The bytecode verifier: the checks every function of a binary chunk
//! passes before it reaches the VM.
//!
//! The VM trusts the shape of the code it runs, as the reference does: it
//! indexes registers, constants, upvalues and nested functions with the
//! operands of instructions, follows jumps, and relies on the conventions
//! of the compiler (a test is followed by a jump, an arithmetic instruction
//! by its metamethod fallback, an instruction that uses the stack top by
//! one that sets it, …). Code from the compiler always has that shape; a
//! binary chunk can contain anything, and `load` accepts one from untrusted
//! code. The reference does not check (`luai_verifycode` is empty), so a
//! malformed chunk can crash it. Here [`verify`] rejects every chunk that
//! breaks one of the rules below, and the VM can run whatever passes
//! without panicking or breaking its invariants. The rules are those the
//! compiler follows, so any chunk of `lua5.5` or `luac5.5` passes.
//!
//! Per function:
//!
//! - **Header.** Only the flags `PF_VAHID` and `PF_VATAB`, not both;
//!   `numparams` fits in the registers (and leaves one for the vararg
//!   parameter of a vararg function).
//! - **Opcodes.** Every instruction has a valid opcode; the code ends with
//!   a return. A vararg function starts with `OP_VARARGPREP`, which appears
//!   nowhere else; `OP_VARARG` and `OP_GETVARG` only in vararg functions.
//! - **Operands.** Registers (including the ranges of calls, returns,
//!   `OP_LOADNIL`, `OP_CONCAT`, `OP_SETLIST`, loops, …) are below
//!   `maxstacksize`; constant, upvalue and nested-function indices are in
//!   range; field names are string constants; metamethod events are
//!   arithmetic ones; table sizes are no larger than the code can fill.
//! - **Control flow.** Every jump and skip lands inside the code, never on
//!   an `OP_EXTRAARG`; tests are followed by `OP_JMP`, arithmetic
//!   instructions by `OP_MMBIN*` (and those come only after arithmetic
//!   instructions); `OP_LOADKX`, `OP_NEWTABLE` and `OP_SETLIST` with `k`
//!   are followed by `OP_EXTRAARG`, which nothing else precedes.
//! - **Stack top.** An instruction that uses the top set by the previous
//!   one (`B` = 0 in calls and returns, `vB` = 0 in `OP_SETLIST`) follows
//!   one that sets it, for a register range that starts at or below it,
//!   and is not a jump target.
//! - **Returns.** `C` of `OP_RETURN` and `OP_TAILCALL` restores the frame
//!   of hidden varargs exactly; a function that can leave open upvalues or
//!   to-be-closed variables (it creates closures over its registers, or
//!   has `OP_TBC` or `OP_TFORPREP`) closes them on every return.
//! - **Upvalues.** The descriptors of a nested function refer to registers
//!   or upvalues that its parent has.
//! - **Debug information.** Line information is absent or has one entry
//!   per instruction, with absolute lines exactly where it says, and
//!   non-negative lines; local variables live inside the code, and no more
//!   of them are active at once than there are registers.

use alloc::vec;

use super::opcodes::{
    MAXARG_VC, OpCode, TagMethod, arg_a, arg_ax, arg_b, arg_bx, arg_c, arg_k, arg_sj, arg_vb,
    arg_vc,
};
use super::proto::{ABSLINEINFO, Constant, Instruction, PF_VAHID, PF_VATAB, Proto};

/// The number of list items one `OP_SETLIST` stores at most
/// (`LFIELDS_PER_FLUSH`).
const LFIELDS_PER_FLUSH: u64 = 50;

/// The result of a check: the reason for rejecting a chunk.
type VResult = Result<(), &'static str>;

/// Checks the main function `f` of a binary chunk and its nested
/// functions. The error is the reason, for the message `bad binary format
/// (reason)`.
pub(crate) fn verify(f: &Proto) -> VResult {
    function(f, None)
}

/// Checks `f`, whose enclosing function is `parent` (none for the main
/// function). The recursion follows the nesting of functions, which the
/// loader limits.
fn function(f: &Proto, parent: Option<&Proto>) -> VResult {
    header(f)?;
    if let Some(parent) = parent {
        upvalues(f, parent)?;
    }
    code(f)?;
    lines(f)?;
    locals(f)?;
    for p in &f.protos {
        function(p, Some(f))?;
    }
    Ok(())
}

/// `true` or the error `msg`.
fn ensure(cond: bool, msg: &'static str) -> VResult {
    if cond { Ok(()) } else { Err(msg) }
}

/// The flags and the parameters.
fn header(f: &Proto) -> VResult {
    ensure(
        f.flag & !(PF_VAHID | PF_VATAB) == 0,
        "invalid function flags",
    )?;
    ensure(f.flag != PF_VAHID | PF_VATAB, "invalid function flags")?;
    // A vararg function also has its vararg parameter in a register.
    let needed = usize::from(f.numparams) + usize::from(f.is_vararg());
    ensure(needed <= usize::from(f.maxstacksize), "too many parameters")
}

/// The upvalue descriptors of a nested function.
fn upvalues(f: &Proto, parent: &Proto) -> VResult {
    for up in &f.upvalues {
        let limit = if up.instack {
            usize::from(parent.maxstacksize)
        } else {
            parent.upvalues.len()
        };
        ensure(usize::from(up.idx) < limit, "invalid upvalue descriptor")?;
    }
    Ok(())
}

/// The opcode of an instruction, if it is valid.
fn opcode(i: Instruction) -> Option<OpCode> {
    OpCode::from_u8((i & 0x7f) as u8)
}

/// Whether `op` is an arithmetic or bitwise instruction, which an
/// `OP_MMBIN*` follows.
fn is_arith(op: OpCode) -> bool {
    (OpCode::AddI..=OpCode::Shr).contains(&op)
}

/// Whether `i` sets the stack top for the next instruction (`isOT`).
fn sets_top(i: Instruction) -> bool {
    match opcode(i) {
        Some(OpCode::TailCall) => true,
        Some(OpCode::Call | OpCode::Vararg) => arg_c(i) == 0,
        _ => false,
    }
}

/// Whether `i` uses the stack top set by the previous instruction
/// (`isIT`).
fn uses_top(i: Instruction) -> bool {
    match opcode(i) {
        Some(OpCode::SetList) => arg_vb(i) == 0,
        Some(OpCode::Call | OpCode::TailCall | OpCode::Return) => arg_b(i) == 0,
        _ => false,
    }
}

/// The checks of one function's code.
struct Code<'a> {
    f: &'a Proto,
    /// `maxstacksize`
    ms: u64,
    /// Where each jump or skip lands; plain fall-through does not count.
    targets: vec::Vec<bool>,
}

impl Code<'_> {
    /// Register `r` exists.
    fn reg(&self, r: u32) -> VResult {
        ensure(u64::from(r) < self.ms, "register out of range")
    }

    /// The `n` registers from `first` exist.
    fn regs(&self, first: u32, n: u32) -> VResult {
        ensure(
            u64::from(first) + u64::from(n) <= self.ms,
            "register out of range",
        )
    }

    /// Constant `k` exists.
    fn k(&self, k: u32) -> VResult {
        ensure(
            (k as usize) < self.f.constants.len(),
            "constant index out of range",
        )
    }

    /// Constant `k` is a string (a field name).
    fn kstr(&self, k: u32) -> VResult {
        self.k(k)?;
        ensure(
            matches!(self.f.constants[k as usize], Constant::Str(_)),
            "field name is not a string",
        )
    }

    /// `RK(C)`: a constant if `k` is set, else a register.
    fn rkc(&self, i: Instruction) -> VResult {
        if arg_k(i) != 0 {
            self.k(arg_c(i))
        } else {
            self.reg(arg_c(i))
        }
    }

    /// Upvalue `u` exists.
    fn upval(&self, u: u32) -> VResult {
        ensure(
            (u as usize) < self.f.upvalues.len(),
            "upvalue index out of range",
        )
    }

    /// The instruction at `pc`, if there is one.
    fn at(&self, pc: i64) -> Option<Instruction> {
        usize::try_from(pc)
            .ok()
            .and_then(|pc| self.f.code.get(pc))
            .copied()
    }

    /// A jump or skip to `target`: inside the code, not on an extra
    /// argument.
    fn jump(&mut self, target: i64) -> VResult {
        match self.at(target) {
            Some(i) if opcode(i) != Some(OpCode::ExtraArg) => {
                self.targets[target as usize] = true;
                Ok(())
            }
            Some(_) => Err("jump to an extra argument"),
            None => Err("jump out of the code"),
        }
    }

    /// The instruction after `pc` has opcode `op`.
    fn next_is(&self, pc: i64, ops: &[OpCode], msg: &'static str) -> VResult {
        let next = self.at(pc + 1).and_then(opcode);
        ensure(next.is_some_and(|op| ops.contains(&op)), msg)
    }

    /// `C` of `OP_RETURN` and `OP_TAILCALL`: the number of parameters plus
    /// one with hidden varargs, which the frame moved by that much plus the
    /// extra arguments; otherwise 0.
    fn nparams1(&self, i: Instruction) -> VResult {
        let expected = if self.f.flag & PF_VAHID != 0 {
            u32::from(self.f.numparams) + 1
        } else {
            0
        };
        ensure(arg_c(i) == expected, "invalid return of a vararg function")
    }
}

/// The instructions of `f`.
fn code(f: &Proto) -> VResult {
    let len = f.code.len();
    ensure(len > 0, "function without code")?;
    let last = opcode(f.code[len - 1]);
    ensure(
        matches!(
            last,
            Some(OpCode::Return | OpCode::Return0 | OpCode::Return1)
        ),
        "missing final return",
    )?;
    // Whether returns must close upvalues and to-be-closed variables (the
    // compiler's `needclose`).
    let captures = f
        .protos
        .iter()
        .any(|p| p.upvalues.iter().any(|up| up.instack));
    let needclose = captures
        || f.code
            .iter()
            .any(|&i| matches!(opcode(i), Some(OpCode::Tbc | OpCode::TForPrep)));
    // How many items the constructors of the function can store, which
    // bounds the sizes `OP_NEWTABLE` asks for.
    let mut setlists: u64 = 0;
    let mut stores: u64 = 0;
    for &i in &f.code {
        match opcode(i) {
            Some(OpCode::SetList) => setlists += 1,
            Some(OpCode::SetField | OpCode::SetTable | OpCode::SetI) => stores += 1,
            _ => {}
        }
    }
    let mut c = Code {
        f,
        ms: u64::from(f.maxstacksize),
        targets: vec![false; len],
    };
    for (pc, &i) in f.code.iter().enumerate() {
        let p = pc as i64;
        let Some(op) = opcode(i) else {
            return Err("invalid opcode");
        };
        let (a, b, cc) = (arg_a(i), arg_b(i), arg_c(i));
        // The previous instruction, for the pairs that need one.
        let prev = pc.checked_sub(1).map(|pc| f.code[pc]);
        if op == OpCode::VarargPrep {
            ensure(pc == 0 && f.is_vararg(), "misplaced OP_VARARGPREP")?;
        } else if pc == 0 {
            ensure(!f.is_vararg(), "vararg function without OP_VARARGPREP")?;
        }
        if uses_top(i) {
            // The previous instruction set the top at or above its own
            // register range.
            let Some(prev) = prev.filter(|&prev| sets_top(prev)) else {
                return Err("open stack top without a producer");
            };
            let minimum = if op == OpCode::Return { a } else { a + 1 };
            ensure(arg_a(prev) >= minimum, "open stack top below its use")?;
        }
        if op == OpCode::ExtraArg {
            let ok = prev.is_some_and(|prev| match opcode(prev) {
                Some(OpCode::LoadKX | OpCode::NewTable) => true,
                Some(OpCode::SetList) => arg_k(prev) != 0,
                _ => false,
            });
            ensure(ok, "misplaced OP_EXTRAARG")?;
            continue;
        }
        if matches!(op, OpCode::MmBin | OpCode::MmBinI | OpCode::MmBinK) {
            ensure(
                prev.and_then(opcode).is_some_and(is_arith),
                "OP_MMBIN without an arithmetic instruction",
            )?;
            ensure(
                (TagMethod::Add as u32..=TagMethod::Shr as u32).contains(&cc),
                "invalid metamethod event",
            )?;
        }
        if is_arith(op) {
            c.next_is(
                p,
                &[OpCode::MmBin, OpCode::MmBinI, OpCode::MmBinK],
                "arithmetic instruction without OP_MMBIN",
            )?;
        }
        if op.test_t_mode() {
            c.next_is(p, &[OpCode::Jmp], "test without a jump")?;
        }
        let mut falls_through = true;
        match op {
            OpCode::Move => {
                c.reg(a)?;
                c.reg(b)?;
            }
            OpCode::LoadI
            | OpCode::LoadF
            | OpCode::LoadFalse
            | OpCode::LoadTrue
            | OpCode::Close
            | OpCode::Tbc
            | OpCode::Test
            | OpCode::EqI
            | OpCode::LtI
            | OpCode::LeI
            | OpCode::GtI
            | OpCode::GeI
            | OpCode::Return1 => c.reg(a)?,
            OpCode::LFalseSkip => {
                c.reg(a)?;
                c.jump(p + 2)?;
            }
            OpCode::LoadK => {
                c.reg(a)?;
                c.k(arg_bx(i))?;
            }
            OpCode::LoadKX => {
                c.reg(a)?;
                c.next_is(p, &[OpCode::ExtraArg], "OP_LOADKX without OP_EXTRAARG")?;
                c.k(arg_ax(f.code[pc + 1]))?;
                falls_through = false;
                c.jump(p + 2)?;
            }
            OpCode::LoadNil => c.regs(a, b + 1)?,
            OpCode::GetUpval | OpCode::SetUpval => {
                c.reg(a)?;
                c.upval(b)?;
            }
            OpCode::GetTabUp => {
                c.reg(a)?;
                c.upval(b)?;
                c.kstr(cc)?;
            }
            OpCode::GetTable
            | OpCode::Eq
            | OpCode::Lt
            | OpCode::Le
            | OpCode::TestSet
            | OpCode::Unm
            | OpCode::BNot
            | OpCode::Not
            | OpCode::Len => {
                c.reg(a)?;
                c.reg(b)?;
                if op == OpCode::GetTable {
                    c.reg(cc)?;
                }
            }
            OpCode::GetI | OpCode::AddI | OpCode::ShlI | OpCode::ShrI => {
                c.reg(a)?;
                c.reg(b)?;
            }
            OpCode::GetField => {
                c.reg(a)?;
                c.reg(b)?;
                c.kstr(cc)?;
            }
            OpCode::OpSelf => {
                c.regs(a, 2)?;
                c.reg(b)?;
                c.kstr(cc)?;
            }
            OpCode::SetTabUp => {
                c.upval(a)?;
                c.kstr(b)?;
                c.rkc(i)?;
            }
            OpCode::SetTable => {
                c.reg(a)?;
                c.reg(b)?;
                c.rkc(i)?;
            }
            OpCode::SetI => {
                c.reg(a)?;
                c.rkc(i)?;
            }
            OpCode::SetField => {
                c.reg(a)?;
                c.kstr(b)?;
                c.rkc(i)?;
            }
            OpCode::NewTable => {
                c.reg(a)?;
                c.next_is(p, &[OpCode::ExtraArg], "OP_NEWTABLE without OP_EXTRAARG")?;
                let vb = arg_vb(i);
                let mut asize = u64::from(arg_vc(i));
                if arg_k(i) != 0 {
                    asize += u64::from(arg_ax(f.code[pc + 1])) * (u64::from(MAXARG_VC) + 1);
                }
                let hsize = if vb > 0 { 1u64 << (vb - 1) } else { 0 };
                ensure(
                    asize <= setlists * LFIELDS_PER_FLUSH && hsize <= 2 * stores,
                    "table size out of range",
                )?;
                falls_through = false;
                c.jump(p + 2)?;
            }
            OpCode::AddK
            | OpCode::SubK
            | OpCode::MulK
            | OpCode::ModK
            | OpCode::PowK
            | OpCode::DivK
            | OpCode::IDivK
            | OpCode::BAndK
            | OpCode::BOrK
            | OpCode::BXorK => {
                c.reg(a)?;
                c.reg(b)?;
                c.k(cc)?;
            }
            OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Mod
            | OpCode::Pow
            | OpCode::Div
            | OpCode::IDiv
            | OpCode::BAnd
            | OpCode::BOr
            | OpCode::BXor
            | OpCode::Shl
            | OpCode::Shr => {
                c.reg(a)?;
                c.reg(b)?;
                c.reg(cc)?;
            }
            OpCode::MmBin => {
                c.reg(a)?;
                c.reg(b)?;
            }
            OpCode::MmBinI => c.reg(a)?,
            OpCode::MmBinK => {
                c.reg(a)?;
                c.k(b)?;
            }
            OpCode::Concat => {
                ensure(b >= 2, "invalid OP_CONCAT")?;
                c.regs(a, b)?;
            }
            OpCode::Jmp => {
                falls_through = false;
                c.jump(p + 1 + i64::from(arg_sj(i)))?;
            }
            OpCode::EqK => {
                c.reg(a)?;
                c.k(b)?;
            }
            OpCode::Call => {
                c.reg(a)?;
                if b > 0 {
                    c.regs(a, b)?; // the function and its arguments
                }
                if cc > 1 {
                    c.regs(a, cc - 1)?; // the results
                }
            }
            OpCode::TailCall => {
                c.reg(a)?;
                if b > 0 {
                    c.regs(a, b)?;
                }
                c.nparams1(i)?;
                ensure(!needclose || arg_k(i) != 0, "missing close in a return")?;
                falls_through = false;
            }
            OpCode::Return => {
                if b > 0 {
                    c.regs(a, b - 1)?; // the results
                } else {
                    c.reg(a)?;
                }
                c.nparams1(i)?;
                ensure(!needclose || arg_k(i) != 0, "missing close in a return")?;
                falls_through = false;
            }
            OpCode::Return0 => {
                falls_through = false;
            }
            OpCode::ForLoop => {
                c.regs(a, 3)?;
                c.jump(p + 1 - i64::from(arg_bx(i)))?;
            }
            OpCode::ForPrep => {
                c.regs(a, 3)?;
                c.jump(p + 2 + i64::from(arg_bx(i)))?;
            }
            OpCode::TForPrep => {
                c.regs(a, 4)?;
                falls_through = false;
                c.jump(p + 1 + i64::from(arg_bx(i)))?;
            }
            OpCode::TForCall => {
                // The call uses three registers above the four of the loop.
                c.regs(a, 6)?;
                c.regs(a + 3, cc)?;
            }
            OpCode::TForLoop => {
                c.regs(a, 4)?;
                c.jump(p + 1 - i64::from(arg_bx(i)))?;
            }
            OpCode::SetList => {
                c.regs(a, arg_vb(i) + 1)?;
                if arg_k(i) != 0 {
                    c.next_is(p, &[OpCode::ExtraArg], "OP_SETLIST without OP_EXTRAARG")?;
                    falls_through = false;
                    c.jump(p + 2)?;
                }
            }
            OpCode::Closure => {
                c.reg(a)?;
                ensure(
                    (arg_bx(i) as usize) < f.protos.len(),
                    "function index out of range",
                )?;
            }
            OpCode::Vararg => {
                ensure(f.is_vararg(), "OP_VARARG in a fixed function")?;
                c.reg(a)?;
                if cc > 1 {
                    c.regs(a, cc - 1)?;
                }
                if arg_k(i) != 0 {
                    c.reg(b)?; // the vararg table
                }
            }
            OpCode::GetVarg => {
                ensure(f.is_vararg(), "OP_GETVARG in a fixed function")?;
                c.reg(a)?;
                c.reg(b)?;
                c.reg(cc)?;
            }
            OpCode::ErrNNil => {
                c.reg(a)?;
                let bx = arg_bx(i);
                if bx > 0 {
                    c.k(bx - 1)?;
                }
            }
            OpCode::VarargPrep | OpCode::ExtraArg => {}
        }
        if matches!(op, OpCode::Return0 | OpCode::Return1) {
            // These do not restore a frame of hidden varargs or close.
            ensure(
                f.flag & PF_VAHID == 0 && !needclose,
                "missing close in a return",
            )?;
        }
        if op.test_t_mode() || is_arith(op) {
            // The next instruction (the jump or the metamethod fallback) is
            // skipped.
            c.jump(p + 2)?;
        }
        if falls_through {
            // The last instruction is a return, so this is in the code.
            c.jump_fallthrough(p + 1)?;
        }
    }
    // An instruction that uses the stack top must not be reached from
    // anywhere but the instruction that set it, and `OP_VARARGPREP` runs
    // only once.
    for (pc, &i) in f.code.iter().enumerate() {
        if c.targets[pc] && (uses_top(i) || opcode(i) == Some(OpCode::VarargPrep)) {
            return Err("jump to an instruction that uses the stack top");
        }
    }
    Ok(())
}

impl Code<'_> {
    /// Plain fall-through to `target`: inside the code, not on an extra
    /// argument; not a jump target.
    fn jump_fallthrough(&mut self, target: i64) -> VResult {
        match self.at(target).map(opcode) {
            Some(Some(OpCode::ExtraArg)) => Err("jump to an extra argument"),
            Some(_) => Ok(()),
            None => Err("jump out of the code"),
        }
    }
}

/// The line information.
fn lines(f: &Proto) -> VResult {
    if f.lineinfo.is_empty() {
        return ensure(f.abslineinfo.is_empty(), "invalid line information");
    }
    ensure(f.lineinfo.len() == f.code.len(), "invalid line information")?;
    let mut abs = f.abslineinfo.iter();
    let mut line = i64::from(f.linedefined);
    for (pc, &delta) in f.lineinfo.iter().enumerate() {
        if delta == ABSLINEINFO {
            match abs.next() {
                Some(entry) if entry.pc as i64 == pc as i64 => line = i64::from(entry.line),
                _ => return Err("invalid line information"),
            }
        } else {
            line += i64::from(delta);
        }
        ensure(
            (0..=i64::from(i32::MAX)).contains(&line),
            "invalid line information",
        )?;
    }
    ensure(abs.next().is_none(), "invalid line information")
}

/// The local variables: inside the code, and at most `maxstacksize` active
/// at any instruction, as the debug interface maps the `n`th active local
/// to register `n - 1`.
fn locals(f: &Proto) -> VResult {
    let len = f.code.len();
    // The change in the number of active locals at each instruction.
    let mut delta = vec![0i64; len + 1];
    for var in &f.locvars {
        let (start, end) = (var.startpc as usize, var.endpc as usize);
        ensure(start <= end && end <= len, "invalid local variable")?;
        delta[start] += 1;
        delta[end] -= 1;
    }
    let mut active = 0;
    for d in delta {
        active += d;
        ensure(
            active <= i64::from(f.maxstacksize),
            "too many active local variables",
        )?;
    }
    Ok(())
}
