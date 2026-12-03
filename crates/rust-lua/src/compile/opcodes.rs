//! The Lua 5.5 instruction set (`lopcodes.h` and `lopcodes.c`).
//!
//! An instruction is a `u32`. The opcode is in the low 7 bits, and the
//! operands follow in one of six formats:
//!
//! ```text
//!         3 3 2 2 2 2 2 2 2 2 2 2 1 1 1 1 1 1 1 1 1 1 0 0 0 0 0 0 0 0 0 0
//!         1 0 9 8 7 6 5 4 3 2 1 0 9 8 7 6 5 4 3 2 1 0 9 8 7 6 5 4 3 2 1 0
//! iABC          C(8)     |      B(8)     |k|     A(8)      |   Op(7)     |
//! ivABC         vC(10)     |     vB(6)   |k|     A(8)      |   Op(7)     |
//! iABx                Bx(17)               |     A(8)      |   Op(7)     |
//! iAsBx              sBx (signed)(17)      |     A(8)      |   Op(7)     |
//! iAx                           Ax(25)                     |   Op(7)     |
//! isJ                           sJ (signed)(25)            |   Op(7)     |
//! ```
//!
//! A signed operand is stored in excess K: the stored unsigned value minus
//! K, where K is half the maximum unsigned value, rounded down
//! ([`OFFSET_SBX`], [`OFFSET_SJ`], [`OFFSET_SC`]).
//!
//! The constructors (`create_*`) and setters take the operand values as they
//! are stored, like the reference macros; the getters of signed operands
//! (`arg_sb`, `arg_sc`, `arg_sbx`, `arg_sj`) remove the excess. Values that
//! do not fit are truncated to the field, as in the reference.
//!
//! `docs/bytecode.md` describes every opcode.

use super::proto::Instruction;

/// The instruction formats (`enum OpMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpMode {
    /// `A B C k`
    IABC,
    /// `A vB vC k`
    IvABC,
    /// `A Bx`
    IABx,
    /// `A sBx`
    IAsBx,
    /// `Ax`
    IAx,
    /// `sJ`
    IsJ,
}

/// Size of the `C` operand in bits (`SIZE_C`).
pub const SIZE_C: u32 = 8;
/// Size of the `vC` operand in bits (`SIZE_vC`).
pub const SIZE_VC: u32 = 10;
/// Size of the `B` operand in bits (`SIZE_B`).
pub const SIZE_B: u32 = 8;
/// Size of the `vB` operand in bits (`SIZE_vB`).
pub const SIZE_VB: u32 = 6;
/// Size of the `Bx` operand in bits (`SIZE_Bx`).
pub const SIZE_BX: u32 = SIZE_C + SIZE_B + 1;
/// Size of the `A` operand in bits (`SIZE_A`).
pub const SIZE_A: u32 = 8;
/// Size of the `Ax` operand in bits (`SIZE_Ax`).
pub const SIZE_AX: u32 = SIZE_BX + SIZE_A;
/// Size of the `sJ` operand in bits (`SIZE_sJ`).
pub const SIZE_SJ: u32 = SIZE_BX + SIZE_A;
/// Size of the opcode in bits (`SIZE_OP`).
pub const SIZE_OP: u32 = 7;

/// Position of the opcode (`POS_OP`).
pub const POS_OP: u32 = 0;
/// Position of `A` (`POS_A`).
pub const POS_A: u32 = POS_OP + SIZE_OP;
/// Position of the `k` bit (`POS_k`).
pub const POS_K: u32 = POS_A + SIZE_A;
/// Position of `B` (`POS_B`).
pub const POS_B: u32 = POS_K + 1;
/// Position of `vB` (`POS_vB`).
pub const POS_VB: u32 = POS_K + 1;
/// Position of `C` (`POS_C`).
pub const POS_C: u32 = POS_B + SIZE_B;
/// Position of `vC` (`POS_vC`).
pub const POS_VC: u32 = POS_VB + SIZE_VB;
/// Position of `Bx` and `sBx` (`POS_Bx`).
pub const POS_BX: u32 = POS_K;
/// Position of `Ax` (`POS_Ax`).
pub const POS_AX: u32 = POS_A;
/// Position of `sJ` (`POS_sJ`).
pub const POS_SJ: u32 = POS_A;

/// Largest `A` (`MAXARG_A`).
pub const MAXARG_A: u32 = (1 << SIZE_A) - 1;
/// Largest `B` (`MAXARG_B`).
pub const MAXARG_B: u32 = (1 << SIZE_B) - 1;
/// Largest `vB` (`MAXARG_vB`).
pub const MAXARG_VB: u32 = (1 << SIZE_VB) - 1;
/// Largest `C` (`MAXARG_C`).
pub const MAXARG_C: u32 = (1 << SIZE_C) - 1;
/// Largest `vC` (`MAXARG_vC`).
pub const MAXARG_VC: u32 = (1 << SIZE_VC) - 1;
/// Largest `Bx` (`MAXARG_Bx`).
pub const MAXARG_BX: u32 = (1 << SIZE_BX) - 1;
/// Largest `Ax` (`MAXARG_Ax`).
pub const MAXARG_AX: u32 = (1 << SIZE_AX) - 1;
/// Largest stored `sJ` (`MAXARG_sJ`).
pub const MAXARG_SJ: u32 = (1 << SIZE_SJ) - 1;
/// Excess of `sBx` (`OFFSET_sBx`).
pub const OFFSET_SBX: i32 = (MAXARG_BX >> 1) as i32;
/// Excess of `sJ` (`OFFSET_sJ`).
pub const OFFSET_SJ: i32 = (MAXARG_SJ >> 1) as i32;
/// Excess of `sB` and `sC` (`OFFSET_sC`).
pub const OFFSET_SC: i32 = (MAXARG_C >> 1) as i32;

/// Largest constant index in an `RK` operand (`MAXINDEXRK`).
pub const MAXINDEXRK: u32 = MAXARG_B;
/// Maximum stack size of a function (`MAX_FSTACK`). The highest valid
/// register is one less.
pub const MAX_FSTACK: u32 = MAXARG_A;
/// An invalid register, one more than the last valid one (`NO_REG`).
pub const NO_REG: u32 = MAX_FSTACK;

/// The stored form of a signed `sB`/`sC` operand (`int2sC`).
pub const fn int2sc(i: i32) -> u32 {
    (i + OFFSET_SC) as u32
}

/// The value of a stored `sB`/`sC` operand (`sC2int`).
pub const fn sc2int(i: u32) -> i32 {
    i as i32 - OFFSET_SC
}

/// A mask with `n` one bits at position `p` (`MASK1`).
const fn mask1(n: u32, p: u32) -> u32 {
    (!(!0u32 << n)) << p
}

/// Stores `v` into the field of `size` bits at `pos` (`setarg`).
#[inline]
fn setarg(i: &mut Instruction, v: u32, pos: u32, size: u32) {
    *i = (*i & !mask1(size, pos)) | ((v << pos) & mask1(size, pos));
}

/// The opcode of `i` (`GET_OPCODE`).
///
/// # Panics
///
/// If the opcode field holds no valid opcode. The compiler never produces
/// such an instruction.
#[inline(always)]
pub fn get_opcode(i: Instruction) -> OpCode {
    let op = (i & 0x7f) as usize;
    if op < NUM_OPCODES {
        OpCode::ALL[op]
    } else {
        panic!("invalid opcode")
    }
}

/// Replaces the opcode of `i` (`SET_OPCODE`).
#[inline]
pub fn set_opcode(i: &mut Instruction, op: OpCode) {
    setarg(i, op as u32, POS_OP, SIZE_OP);
}

/// `A` (`GETARG_A`).
#[inline(always)]
pub const fn arg_a(i: Instruction) -> u32 {
    (i >> POS_A) & MAXARG_A
}

/// `B` (`GETARG_B`).
#[inline(always)]
pub const fn arg_b(i: Instruction) -> u32 {
    (i >> POS_B) & MAXARG_B
}

/// `vB` (`GETARG_vB`).
#[inline(always)]
pub const fn arg_vb(i: Instruction) -> u32 {
    (i >> POS_VB) & MAXARG_VB
}

/// `sB`: `B` as a signed value (`GETARG_sB`).
#[inline(always)]
pub const fn arg_sb(i: Instruction) -> i32 {
    arg_b(i) as i32 - OFFSET_SC
}

/// `C` (`GETARG_C`).
#[inline(always)]
pub const fn arg_c(i: Instruction) -> u32 {
    i >> POS_C
}

/// `vC` (`GETARG_vC`).
#[inline(always)]
pub const fn arg_vc(i: Instruction) -> u32 {
    (i >> POS_VC) & MAXARG_VC
}

/// `sC`: `C` as a signed value (`GETARG_sC`).
#[inline(always)]
pub const fn arg_sc(i: Instruction) -> i32 {
    (i >> POS_C) as i32 - OFFSET_SC
}

/// The `k` bit, 0 or 1 (`GETARG_k`).
#[inline(always)]
pub const fn arg_k(i: Instruction) -> u32 {
    (i >> POS_K) & 1
}

/// `Bx` (`GETARG_Bx`).
#[inline(always)]
pub const fn arg_bx(i: Instruction) -> u32 {
    i >> POS_BX
}

/// `sBx`: `Bx` as a signed value (`GETARG_sBx`).
#[inline(always)]
pub const fn arg_sbx(i: Instruction) -> i32 {
    arg_bx(i) as i32 - OFFSET_SBX
}

/// `Ax` (`GETARG_Ax`).
#[inline(always)]
pub const fn arg_ax(i: Instruction) -> u32 {
    i >> POS_AX
}

/// `sJ`: the signed jump offset (`GETARG_sJ`).
#[inline(always)]
pub const fn arg_sj(i: Instruction) -> i32 {
    (i >> POS_SJ) as i32 - OFFSET_SJ
}

/// Sets `A` (`SETARG_A`).
pub fn set_arg_a(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_A, SIZE_A);
}

/// Sets `B` (`SETARG_B`).
pub fn set_arg_b(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_B, SIZE_B);
}

/// Sets `vB` (`SETARG_vB`).
pub fn set_arg_vb(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_VB, SIZE_VB);
}

/// Sets `C` (`SETARG_C`).
pub fn set_arg_c(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_C, SIZE_C);
}

/// Sets `vC` (`SETARG_vC`).
pub fn set_arg_vc(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_VC, SIZE_VC);
}

/// Sets the `k` bit (`SETARG_k`).
pub fn set_arg_k(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_K, 1);
}

/// Sets `Bx` (`SETARG_Bx`).
pub fn set_arg_bx(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_BX, SIZE_BX);
}

/// Sets `sBx` from a signed value (`SETARG_sBx`).
pub fn set_arg_sbx(i: &mut Instruction, v: i32) {
    set_arg_bx(i, (v + OFFSET_SBX) as u32);
}

/// Sets `Ax` (`SETARG_Ax`).
pub fn set_arg_ax(i: &mut Instruction, v: u32) {
    setarg(i, v, POS_AX, SIZE_AX);
}

/// Sets `sJ` from a signed value (`SETARG_sJ`).
pub fn set_arg_sj(i: &mut Instruction, v: i32) {
    setarg(i, (v + OFFSET_SJ) as u32, POS_SJ, SIZE_SJ);
}

/// An `iABC` instruction (`CREATE_ABCk`).
pub const fn create_abck(op: OpCode, a: u32, b: u32, c: u32, k: u32) -> Instruction {
    ((op as u32) << POS_OP) | (a << POS_A) | (b << POS_B) | (c << POS_C) | (k << POS_K)
}

/// An `ivABC` instruction (`CREATE_vABCk`).
pub const fn create_vabck(op: OpCode, a: u32, b: u32, c: u32, k: u32) -> Instruction {
    ((op as u32) << POS_OP) | (a << POS_A) | (b << POS_VB) | (c << POS_VC) | (k << POS_K)
}

/// An `iABx` or `iAsBx` instruction with the stored `Bx` (`CREATE_ABx`).
pub const fn create_abx(op: OpCode, a: u32, bx: u32) -> Instruction {
    ((op as u32) << POS_OP) | (a << POS_A) | (bx << POS_BX)
}

/// An `iAx` instruction (`CREATE_Ax`).
pub const fn create_ax(op: OpCode, ax: u32) -> Instruction {
    ((op as u32) << POS_OP) | (ax << POS_AX)
}

/// An `isJ` instruction with the stored `sJ` (`CREATE_sJ`).
pub const fn create_sj(op: OpCode, j: u32, k: u32) -> Instruction {
    ((op as u32) << POS_OP) | (j << POS_SJ) | (k << POS_K)
}

/// Defines [`OpCode`], its names and its mode table in one list, in the
/// order of `lopcodes.h` (`ORDER OP`).
macro_rules! opcodes {
    ($($(#[$doc:meta])* $op:ident = $name:literal, opmode($mm:literal, $ot:literal, $it:literal, $t:literal, $a:literal, $mode:ident);)*) => {
        /// The opcodes (`enum OpCode`), in the reference order. The
        /// documentation of each one gives its operands and effect, as in
        /// `lopcodes.h`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        pub enum OpCode {
            $($(#[$doc])* $op,)*
        }

        impl OpCode {
            /// Every opcode, in order.
            pub const ALL: [OpCode; NUM_OPCODES] = [$(OpCode::$op),*];

            /// The opcode with number `n`, if there is one.
            #[inline(always)]
            pub const fn from_u8(n: u8) -> Option<OpCode> {
                let idx = n as usize;
                if idx < NUM_OPCODES {
                    Some(OpCode::ALL[idx])
                } else {
                    None
                }
            }

            /// The opcode's name in listings (`opnames` in `lopnames.h`).
            pub fn name(self) -> &'static str {
                match self {
                    $(OpCode::$op => $name,)*
                }
            }
        }

        /// The number of opcodes (`NUM_OPCODES`).
        pub const NUM_OPCODES: usize = [$($name),*].len();

        /// Numerical opcode constants for fast integer matching in the VM dispatch loop.
        #[allow(non_upper_case_globals)]
        pub mod op {
            $(pub const $op: u8 = super::OpCode::$op as u8;)*
        }

        /// The mode table (`luaP_opmodes`).
        static OPMODES: [u8; NUM_OPCODES] = [$(opmode($mm, $ot, $it, $t, $a, OpMode::$mode)),*];
    };
}

/// Encodes the properties of an opcode (`opmode` in `lopcodes.c`): bits
/// 0-2 hold the format, bit 3 says that the instruction sets register `A`,
/// bit 4 that it is a test (the next instruction is a jump), bit 5 that it
/// uses the stack top set by the previous instruction, bit 6 that it sets
/// the stack top, and bit 7 that it calls a metamethod.
const fn opmode(mm: u8, ot: u8, it: u8, t: u8, a: u8, mode: OpMode) -> u8 {
    (mm << 7) | (ot << 6) | (it << 5) | (t << 4) | (a << 3) | mode as u8
}

opcodes! {
    /// `A B`: `R[A] := R[B]`
    Move = "MOVE", opmode(0, 0, 0, 0, 1, IABC);
    /// `A sBx`: `R[A] := sBx`
    LoadI = "LOADI", opmode(0, 0, 0, 0, 1, IAsBx);
    /// `A sBx`: `R[A] := (float)sBx`
    LoadF = "LOADF", opmode(0, 0, 0, 0, 1, IAsBx);
    /// `A Bx`: `R[A] := K[Bx]`
    LoadK = "LOADK", opmode(0, 0, 0, 0, 1, IABx);
    /// `A`: `R[A] := K[extra arg]`
    LoadKX = "LOADKX", opmode(0, 0, 0, 0, 1, IABx);
    /// `A`: `R[A] := false`
    LoadFalse = "LOADFALSE", opmode(0, 0, 0, 0, 1, IABC);
    /// `A`: `R[A] := false; pc++`
    LFalseSkip = "LFALSESKIP", opmode(0, 0, 0, 0, 1, IABC);
    /// `A`: `R[A] := true`
    LoadTrue = "LOADTRUE", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A], R[A+1], ..., R[A+B] := nil`
    LoadNil = "LOADNIL", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A] := UpValue[B]`
    GetUpval = "GETUPVAL", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `UpValue[B] := R[A]`
    SetUpval = "SETUPVAL", opmode(0, 0, 0, 0, 0, IABC);
    /// `A B C`: `R[A] := UpValue[B][K[C]:shortstring]`
    GetTabUp = "GETTABUP", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B][R[C]]`
    GetTable = "GETTABLE", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B][C]`
    GetI = "GETI", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B][K[C]:shortstring]`
    GetField = "GETFIELD", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `UpValue[A][K[B]:shortstring] := RK(C)`
    SetTabUp = "SETTABUP", opmode(0, 0, 0, 0, 0, IABC);
    /// `A B C`: `R[A][R[B]] := RK(C)`
    SetTable = "SETTABLE", opmode(0, 0, 0, 0, 0, IABC);
    /// `A B C`: `R[A][B] := RK(C)`
    SetI = "SETI", opmode(0, 0, 0, 0, 0, IABC);
    /// `A B C`: `R[A][K[B]:shortstring] := RK(C)`
    SetField = "SETFIELD", opmode(0, 0, 0, 0, 0, IABC);
    /// `A vB vC k`: `R[A] := {}`
    NewTable = "NEWTABLE", opmode(0, 0, 0, 0, 1, IvABC);
    /// `A B C`: `R[A+1] := R[B]; R[A] := R[B][K[C]:shortstring]`
    OpSelf = "SELF", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B sC`: `R[A] := R[B] + sC`
    AddI = "ADDI", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] + K[C]:number`
    AddK = "ADDK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] - K[C]:number`
    SubK = "SUBK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] * K[C]:number`
    MulK = "MULK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] % K[C]:number`
    ModK = "MODK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] ^ K[C]:number`
    PowK = "POWK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] / K[C]:number`
    DivK = "DIVK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] // K[C]:number`
    IDivK = "IDIVK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] & K[C]:integer`
    BAndK = "BANDK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] | K[C]:integer`
    BOrK = "BORK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] ~ K[C]:integer`
    BXorK = "BXORK", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B sC`: `R[A] := sC << R[B]`
    ShlI = "SHLI", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B sC`: `R[A] := R[B] >> sC`
    ShrI = "SHRI", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] + R[C]`
    Add = "ADD", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] - R[C]`
    Sub = "SUB", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] * R[C]`
    Mul = "MUL", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] % R[C]`
    Mod = "MOD", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] ^ R[C]`
    Pow = "POW", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] / R[C]`
    Div = "DIV", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] // R[C]`
    IDiv = "IDIV", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] & R[C]`
    BAnd = "BAND", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] | R[C]`
    BOr = "BOR", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] ~ R[C]`
    BXor = "BXOR", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] << R[C]`
    Shl = "SHL", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B] >> R[C]`
    Shr = "SHR", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B C`: call metamethod `C` over `R[A]` and `R[B]`
    MmBin = "MMBIN", opmode(1, 0, 0, 0, 0, IABC);
    /// `A sB C k`: call metamethod `C` over `R[A]` and `sB`
    MmBinI = "MMBINI", opmode(1, 0, 0, 0, 0, IABC);
    /// `A B C k`: call metamethod `C` over `R[A]` and `K[B]`
    MmBinK = "MMBINK", opmode(1, 0, 0, 0, 0, IABC);
    /// `A B`: `R[A] := -R[B]`
    Unm = "UNM", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A] := ~R[B]`
    BNot = "BNOT", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A] := not R[B]`
    Not = "NOT", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A] := #R[B]` (length operator)
    Len = "LEN", opmode(0, 0, 0, 0, 1, IABC);
    /// `A B`: `R[A] := R[A].. ... ..R[A + B - 1]`
    Concat = "CONCAT", opmode(0, 0, 0, 0, 1, IABC);
    /// `A`: close all upvalues `>= R[A]`
    Close = "CLOSE", opmode(0, 0, 0, 0, 0, IABC);
    /// `A`: mark variable `A` "to be closed"
    Tbc = "TBC", opmode(0, 0, 0, 0, 0, IABC);
    /// `sJ`: `pc += sJ`
    Jmp = "JMP", opmode(0, 0, 0, 0, 0, IsJ);
    /// `A B k`: `if ((R[A] == R[B]) ~= k) then pc++`
    Eq = "EQ", opmode(0, 0, 0, 1, 0, IABC);
    /// `A B k`: `if ((R[A] < R[B]) ~= k) then pc++`
    Lt = "LT", opmode(0, 0, 0, 1, 0, IABC);
    /// `A B k`: `if ((R[A] <= R[B]) ~= k) then pc++`
    Le = "LE", opmode(0, 0, 0, 1, 0, IABC);
    /// `A B k`: `if ((R[A] == K[B]) ~= k) then pc++`
    EqK = "EQK", opmode(0, 0, 0, 1, 0, IABC);
    /// `A sB k`: `if ((R[A] == sB) ~= k) then pc++`
    EqI = "EQI", opmode(0, 0, 0, 1, 0, IABC);
    /// `A sB k`: `if ((R[A] < sB) ~= k) then pc++`
    LtI = "LTI", opmode(0, 0, 0, 1, 0, IABC);
    /// `A sB k`: `if ((R[A] <= sB) ~= k) then pc++`
    LeI = "LEI", opmode(0, 0, 0, 1, 0, IABC);
    /// `A sB k`: `if ((R[A] > sB) ~= k) then pc++`
    GtI = "GTI", opmode(0, 0, 0, 1, 0, IABC);
    /// `A sB k`: `if ((R[A] >= sB) ~= k) then pc++`
    GeI = "GEI", opmode(0, 0, 0, 1, 0, IABC);
    /// `A k`: `if (not R[A] == k) then pc++`
    Test = "TEST", opmode(0, 0, 0, 1, 0, IABC);
    /// `A B k`: `if (not R[B] == k) then pc++ else R[A] := R[B]`
    TestSet = "TESTSET", opmode(0, 0, 0, 1, 1, IABC);
    /// `A B C`: `R[A], ... ,R[A+C-2] := R[A](R[A+1], ... ,R[A+B-1])`
    Call = "CALL", opmode(0, 1, 1, 0, 1, IABC);
    /// `A B C k`: `return R[A](R[A+1], ... ,R[A+B-1])`
    TailCall = "TAILCALL", opmode(0, 1, 1, 0, 1, IABC);
    /// `A B C k`: `return R[A], ... ,R[A+B-2]`
    Return = "RETURN", opmode(0, 0, 1, 0, 0, IABC);
    /// `return`
    Return0 = "RETURN0", opmode(0, 0, 0, 0, 0, IABC);
    /// `A`: `return R[A]`
    Return1 = "RETURN1", opmode(0, 0, 0, 0, 0, IABC);
    /// `A Bx`: update counters; if the loop continues then `pc -= Bx`
    ForLoop = "FORLOOP", opmode(0, 0, 0, 0, 1, IABx);
    /// `A Bx`: check values and prepare counters; if not to run then
    /// `pc += Bx + 1`
    ForPrep = "FORPREP", opmode(0, 0, 0, 0, 1, IABx);
    /// `A Bx`: create an upvalue for `R[A + 3]`; `pc += Bx`
    TForPrep = "TFORPREP", opmode(0, 0, 0, 0, 0, IABx);
    /// `A C`: `R[A+4], ... ,R[A+3+C] := R[A](R[A+1], R[A+2])`
    TForCall = "TFORCALL", opmode(0, 0, 0, 0, 0, IABC);
    /// `A Bx`: `if R[A+2] ~= nil then { R[A] = R[A+2]; pc -= Bx }`
    TForLoop = "TFORLOOP", opmode(0, 0, 0, 0, 1, IABx);
    /// `A vB vC k`: `R[A][vC+i] := R[A+i], 1 <= i <= vB`
    SetList = "SETLIST", opmode(0, 0, 1, 0, 0, IvABC);
    /// `A Bx`: `R[A] := closure(KPROTO[Bx])`
    Closure = "CLOSURE", opmode(0, 0, 0, 0, 1, IABx);
    /// `A B C k`: `R[A], ..., R[A+C-2] = varargs`
    Vararg = "VARARG", opmode(0, 1, 0, 0, 1, IABC);
    /// `A B C`: `R[A] := R[B][R[C]]`, where `R[B]` is the vararg parameter
    GetVarg = "GETVARG", opmode(0, 0, 0, 0, 1, IABC);
    /// `A Bx`: raise an error if `R[A] ~= nil` (`K[Bx - 1]` is the global
    /// name)
    ErrNNil = "ERRNNIL", opmode(0, 0, 0, 0, 0, IABx);
    /// adjust the varargs
    VarargPrep = "VARARGPREP", opmode(0, 0, 0, 0, 0, IABC);
    /// `Ax`: extra (larger) argument for the previous opcode
    ExtraArg = "EXTRAARG", opmode(0, 0, 0, 0, 0, IAx);
}

impl OpCode {
    /// The instruction format (`getOpMode`).
    pub fn mode(self) -> OpMode {
        match OPMODES[self as usize] & 7 {
            0 => OpMode::IABC,
            1 => OpMode::IvABC,
            2 => OpMode::IABx,
            3 => OpMode::IAsBx,
            4 => OpMode::IAx,
            _ => OpMode::IsJ,
        }
    }

    /// Whether the instruction sets register `A` (`testAMode`).
    pub fn test_a_mode(self) -> bool {
        OPMODES[self as usize] & (1 << 3) != 0
    }

    /// Whether the instruction is a test, so the next one is a jump
    /// (`testTMode`).
    pub fn test_t_mode(self) -> bool {
        OPMODES[self as usize] & (1 << 4) != 0
    }

    /// Whether the instruction uses the stack top set by the previous
    /// instruction, when its `B` is 0 (`testITMode`).
    pub fn test_it_mode(self) -> bool {
        OPMODES[self as usize] & (1 << 5) != 0
    }

    /// Whether the instruction sets the stack top for the next one, when
    /// its `C` is 0 (bit 6 of the mode, used by `luaP_isOT`).
    pub fn test_ot_mode(self) -> bool {
        OPMODES[self as usize] & (1 << 6) != 0
    }

    /// Whether the instruction calls a metamethod (`testMMMode`).
    pub fn test_mm_mode(self) -> bool {
        OPMODES[self as usize] & (1 << 7) != 0
    }
}

/// Whether `i` sets the stack top for the next instruction, that is, it
/// results in multiple values (`luaP_isOT`).
pub fn is_ot(i: Instruction) -> bool {
    let op = get_opcode(i);
    op == OpCode::TailCall || (op.test_ot_mode() && arg_c(i) == 0)
}

/// Whether `i` uses the stack top: `OP_VARARGPREP`, and instructions that use
/// the multiple values the previous one produced (`luaP_isIT`).
pub fn is_it(i: Instruction) -> bool {
    match get_opcode(i) {
        OpCode::SetList => arg_vb(i) == 0,
        OpCode::VarargPrep => true,
        op => op.test_it_mode() && arg_b(i) == 0,
    }
}

/// The metamethod events, in the reference order (`TMS` in `ltm.h`). The `C`
/// operand of `OP_MMBIN`, `OP_MMBINI` and `OP_MMBINK` is one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TagMethod {
    Index,
    NewIndex,
    Gc,
    Mode,
    Len,
    Eq,
    Add,
    Sub,
    Mul,
    Mod,
    Pow,
    Div,
    IDiv,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
    Unm,
    BNot,
    Lt,
    Le,
    Concat,
    Call,
    Close,
}

impl TagMethod {
    /// Every event, in order.
    pub const ALL: [TagMethod; 25] = [
        TagMethod::Index,
        TagMethod::NewIndex,
        TagMethod::Gc,
        TagMethod::Mode,
        TagMethod::Len,
        TagMethod::Eq,
        TagMethod::Add,
        TagMethod::Sub,
        TagMethod::Mul,
        TagMethod::Mod,
        TagMethod::Pow,
        TagMethod::Div,
        TagMethod::IDiv,
        TagMethod::BAnd,
        TagMethod::BOr,
        TagMethod::BXor,
        TagMethod::Shl,
        TagMethod::Shr,
        TagMethod::Unm,
        TagMethod::BNot,
        TagMethod::Lt,
        TagMethod::Le,
        TagMethod::Concat,
        TagMethod::Call,
        TagMethod::Close,
    ];

    /// The event with number `n`, if there is one.
    pub fn from_u8(n: u8) -> Option<TagMethod> {
        TagMethod::ALL.get(usize::from(n)).copied()
    }

    /// The metamethod's name, such as `__add` (`luaT_eventname`).
    pub fn name(self) -> &'static str {
        match self {
            TagMethod::Index => "__index",
            TagMethod::NewIndex => "__newindex",
            TagMethod::Gc => "__gc",
            TagMethod::Mode => "__mode",
            TagMethod::Len => "__len",
            TagMethod::Eq => "__eq",
            TagMethod::Add => "__add",
            TagMethod::Sub => "__sub",
            TagMethod::Mul => "__mul",
            TagMethod::Mod => "__mod",
            TagMethod::Pow => "__pow",
            TagMethod::Div => "__div",
            TagMethod::IDiv => "__idiv",
            TagMethod::BAnd => "__band",
            TagMethod::BOr => "__bor",
            TagMethod::BXor => "__bxor",
            TagMethod::Shl => "__shl",
            TagMethod::Shr => "__shr",
            TagMethod::Unm => "__unm",
            TagMethod::BNot => "__bnot",
            TagMethod::Lt => "__lt",
            TagMethod::Le => "__le",
            TagMethod::Concat => "__concat",
            TagMethod::Call => "__call",
            TagMethod::Close => "__close",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcode_order_and_count() {
        assert_eq!(NUM_OPCODES, 85);
        assert_eq!(OpCode::Move as u8, 0);
        assert_eq!(OpCode::NewTable as u8, 19);
        assert_eq!(OpCode::MmBin as u8, 46);
        assert_eq!(OpCode::Jmp as u8, 56);
        assert_eq!(OpCode::Call as u8, 68);
        assert_eq!(OpCode::ExtraArg as u8, 84);
        for (n, op) in OpCode::ALL.iter().enumerate() {
            assert_eq!(*op as usize, n);
            assert_eq!(OpCode::from_u8(n as u8), Some(*op));
        }
        assert_eq!(OpCode::from_u8(85), None);
        assert_eq!(OpCode::LFalseSkip.name(), "LFALSESKIP");
        assert_eq!(OpCode::OpSelf.name(), "SELF");
        assert_eq!(OpCode::VarargPrep.name(), "VARARGPREP");
    }

    #[test]
    fn limits() {
        assert_eq!(MAXARG_A, 255);
        assert_eq!(MAXARG_B, 255);
        assert_eq!(MAXARG_C, 255);
        assert_eq!(MAXARG_VB, 63);
        assert_eq!(MAXARG_VC, 1023);
        assert_eq!(MAXARG_BX, (1 << 17) - 1);
        assert_eq!(MAXARG_AX, (1 << 25) - 1);
        assert_eq!(MAXARG_SJ, (1 << 25) - 1);
        assert_eq!(OFFSET_SBX, 65535);
        assert_eq!(OFFSET_SJ, 16_777_215);
        assert_eq!(OFFSET_SC, 127);
        assert_eq!(NO_REG, 255);
    }

    #[test]
    fn abc_round_trip() {
        for (a, b, c, k) in [
            (0, 0, 0, 0),
            (MAXARG_A, MAXARG_B, MAXARG_C, 1),
            (1, 2, 3, 0),
        ] {
            let i = create_abck(OpCode::SetTable, a, b, c, k);
            assert_eq!(get_opcode(i), OpCode::SetTable);
            assert_eq!((arg_a(i), arg_b(i), arg_c(i), arg_k(i)), (a, b, c, k));
        }
        let i = create_abck(OpCode::EqI, 0, int2sc(-127), int2sc(128), 1);
        assert_eq!((arg_sb(i), arg_sc(i)), (-127, 128));
    }

    #[test]
    fn vabc_round_trip() {
        for (a, b, c, k) in [(0, 0, 0, 0), (MAXARG_A, MAXARG_VB, MAXARG_VC, 1)] {
            let i = create_vabck(OpCode::NewTable, a, b, c, k);
            assert_eq!(get_opcode(i), OpCode::NewTable);
            assert_eq!((arg_a(i), arg_vb(i), arg_vc(i), arg_k(i)), (a, b, c, k));
        }
    }

    #[test]
    fn bx_round_trip() {
        for (a, bx) in [(0, 0), (MAXARG_A, MAXARG_BX)] {
            let i = create_abx(OpCode::LoadK, a, bx);
            assert_eq!(get_opcode(i), OpCode::LoadK);
            assert_eq!((arg_a(i), arg_bx(i)), (a, bx));
        }
        for sbx in [-OFFSET_SBX, 0, MAXARG_BX as i32 - OFFSET_SBX] {
            let i = create_abx(OpCode::LoadI, 7, (sbx + OFFSET_SBX) as u32);
            assert_eq!((arg_a(i), arg_sbx(i)), (7, sbx));
            let mut j = create_abx(OpCode::LoadI, 7, 0);
            set_arg_sbx(&mut j, sbx);
            assert_eq!(i, j);
        }
    }

    #[test]
    fn ax_and_sj_round_trip() {
        for ax in [0, MAXARG_AX] {
            let i = create_ax(OpCode::ExtraArg, ax);
            assert_eq!(get_opcode(i), OpCode::ExtraArg);
            assert_eq!(arg_ax(i), ax);
        }
        // The `k` bit lies inside `sJ`; the reference only creates jumps with
        // `k = 0`.
        for sj in [-OFFSET_SJ, -1, 0, MAXARG_SJ as i32 - OFFSET_SJ] {
            let i = create_sj(OpCode::Jmp, (sj + OFFSET_SJ) as u32, 0);
            assert_eq!(get_opcode(i), OpCode::Jmp);
            assert_eq!(arg_sj(i), sj);
            let mut j = create_sj(OpCode::Jmp, 0, 0);
            set_arg_sj(&mut j, sj);
            assert_eq!(i, j);
        }
    }

    #[test]
    fn setters_touch_only_their_field() {
        let mut i = create_abck(OpCode::Call, 1, 2, 3, 0);
        set_arg_a(&mut i, MAXARG_A);
        set_arg_b(&mut i, 0);
        set_arg_c(&mut i, MAXARG_C);
        set_arg_k(&mut i, 1);
        assert_eq!(get_opcode(i), OpCode::Call);
        assert_eq!(
            (arg_a(i), arg_b(i), arg_c(i), arg_k(i)),
            (MAXARG_A, 0, MAXARG_C, 1)
        );
        set_opcode(&mut i, OpCode::TailCall);
        assert_eq!(get_opcode(i), OpCode::TailCall);
        assert_eq!(
            (arg_a(i), arg_b(i), arg_c(i), arg_k(i)),
            (MAXARG_A, 0, MAXARG_C, 1)
        );
        let mut v = create_vabck(OpCode::SetList, 3, 1, 2, 0);
        set_arg_vb(&mut v, MAXARG_VB);
        set_arg_vc(&mut v, MAXARG_VC);
        assert_eq!((arg_a(v), arg_vb(v), arg_vc(v)), (3, MAXARG_VB, MAXARG_VC));
        let mut x = create_abx(OpCode::ForLoop, 4, 0);
        set_arg_bx(&mut x, MAXARG_BX);
        assert_eq!((arg_a(x), arg_bx(x)), (4, MAXARG_BX));
        let mut e = create_ax(OpCode::ExtraArg, 0);
        set_arg_ax(&mut e, 12345);
        assert_eq!(arg_ax(e), 12345);
    }

    #[test]
    fn mode_table() {
        assert_eq!(OpCode::NewTable.mode(), OpMode::IvABC);
        assert_eq!(OpCode::LoadI.mode(), OpMode::IAsBx);
        assert_eq!(OpCode::LoadKX.mode(), OpMode::IABx);
        assert_eq!(OpCode::Jmp.mode(), OpMode::IsJ);
        assert_eq!(OpCode::ExtraArg.mode(), OpMode::IAx);
        assert!(OpCode::TestSet.test_t_mode() && OpCode::TestSet.test_a_mode());
        assert!(OpCode::Test.test_t_mode() && !OpCode::Test.test_a_mode());
        assert!(!OpCode::SetUpval.test_a_mode());
        assert!(OpCode::MmBinK.test_mm_mode() && !OpCode::Add.test_mm_mode());
        assert!(OpCode::Call.test_it_mode() && OpCode::Call.test_ot_mode());
        assert!(OpCode::Return.test_it_mode() && !OpCode::Return.test_ot_mode());
        assert!(OpCode::Vararg.test_ot_mode() && !OpCode::Vararg.test_it_mode());
        let modes = OpCode::ALL.iter().filter(|op| op.test_t_mode()).count();
        assert_eq!(modes, 11);
    }

    #[test]
    fn open_instructions() {
        assert!(is_ot(create_abck(OpCode::Call, 0, 1, 0, 0)));
        assert!(!is_ot(create_abck(OpCode::Call, 0, 1, 2, 0)));
        assert!(is_ot(create_abck(OpCode::TailCall, 0, 1, 2, 0)));
        assert!(is_ot(create_abck(OpCode::Vararg, 0, 0, 0, 0)));
        assert!(is_it(create_abck(OpCode::Return, 0, 0, 1, 0)));
        assert!(!is_it(create_abck(OpCode::Return, 0, 2, 1, 0)));
        assert!(is_it(create_vabck(OpCode::SetList, 0, 0, 1, 0)));
        assert!(is_it(create_abck(OpCode::VarargPrep, 0, 0, 0, 0)));
    }

    #[test]
    fn tag_methods() {
        assert_eq!(TagMethod::Add as u8, 6);
        assert_eq!(TagMethod::Close as u8, 24);
        assert_eq!(TagMethod::from_u8(11).map(TagMethod::name), Some("__div"));
        assert_eq!(TagMethod::from_u8(25), None);
    }

    #[test]
    fn every_tag_method_has_a_name() {
        for method in TagMethod::ALL {
            assert!(method.name().starts_with("__"), "{method:?}");
        }
        assert_eq!(TagMethod::Index.name(), "__index");
        assert_eq!(TagMethod::Close.name(), "__close");
    }

    #[test]
    fn signed_operands_and_opmodes() {
        for i in -OFFSET_SC..=OFFSET_SC {
            assert_eq!(sc2int(int2sc(i)), i);
        }
        assert_eq!(opmode(0, 0, 0, 0, 0, OpMode::IABC), 0);
        assert_eq!(opmode(1, 1, 1, 1, 1, OpMode::IABC), 0xf8);
        assert_eq!(opmode(0, 0, 0, 0, 0, OpMode::IsJ), OpMode::IsJ as u8);
        assert_eq!(opmode(1, 0, 1, 0, 1, OpMode::IvABC), 0xa8 | 1);
    }

    #[test]
    #[should_panic(expected = "invalid opcode")]
    fn an_invalid_opcode_panics() {
        let _ = get_opcode(NUM_OPCODES as u32);
    }
}
