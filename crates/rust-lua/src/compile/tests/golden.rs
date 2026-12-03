//! The conformance corpus (#34): larger programs taken from the Lua 5.5.1
//! test suite, whose listings equal the output of `luac5.5 -l -l -p`,
//! including the line column.
//!
//! Each program is one or more ranges of lines of one test file, compiled as
//! a chunk of its own, so its lines count from the start of the excerpt.
//! Where an excerpt needs them, it starts with the file's `global <const> *`
//! and the `<const>` locals it uses. The
//! line-hook snippets of `db.lua:120-200` are compiled one by one, like the
//! `load` in that test does. Together with
//! [`limits::loadkx_source`](super::limits::loadkx_source) the corpus uses
//! every opcode, which [`corpus_uses_every_opcode`] checks.
//!
//! # Regenerating
//!
//! The test suite is in `target/lua-tests/lua-5.5.1-tests` after
//! `cargo xtask lua-tests`. For a program from `code.lua`, lines 4, 12-28
//! and 172-213, for example:
//!
//! ```sh
//! sed -n '4p;12,28p;172,213p' target/lua-tests/lua-5.5.1-tests/code.lua \
//!     | luac5.5 -l -l -p - | sed -E …
//! ```
//!
//! where `sed -E …` is the address filter of the [test module](super).
//!
//! The installed `luac5.5` reserves `global`, as the test suite expects.
//!
//! # Deviations
//!
//! None in this corpus. When the corpus was assembled, every file of the
//! 5.5.1 test suite was compiled as a whole and its listing compared with
//! `luac5.5` (`all.lua` and `main.lua` without their `#!` line, which
//! `luaL_loadfile` skips before parsing): all 34 files matched, lines
//! included. The known differences of the compiler are in its error messages
//! (see the [module documentation](crate::compile#known-deviations)).

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use super::super::compile;
use super::super::opcodes::{NUM_OPCODES, OpCode, get_opcode};
use super::super::proto::Proto;
use super::{CHUNK, Lexer, assert_listing, parse};

/// A corpus program: its source and the listing `luac5.5` gives for it.
pub(super) struct Program {
    /// The source. The newline after the opening quote is not part of it.
    src: &'static str,
    /// The expected listing, which starts with an empty line like the
    /// output of `luac`.
    listing: &'static str,
}

impl Program {
    pub(super) fn src(&self) -> &'static str {
        self.src.strip_prefix('\n').unwrap_or(self.src)
    }
}

#[track_caller]
fn assert_program(program: &Program) {
    assert_listing(program.src(), program.listing);
}

/// The whole corpus, for [`corpus_uses_every_opcode`].
pub(super) const CORPUS: &[&Program] = &[
    &CLOSURE_LOOPS,
    &CLOSURE_FOR,
    &CONSTRUCTS_PRIO,
    &CALLS_DECLS,
    &VARARG_NAMED,
    &NEXTVAR_CHECK,
    &LOCALS_TBC,
    &GOTO_TBC,
    &BITWISE_OPS,
    &BITWISE_SHIFTS,
    &MATH_IDIV,
    &CODE_CONSTANTS,
    &CODE_ACCESS,
    &CODE_COMPARE,
    &CODE_FOLDING,
    &CODE_IMMEDIATE,
    &DB_METAMETHODS,
    &DB_BREAKS,
];

#[test]
fn closure_loops() {
    assert_program(&CLOSURE_LOOPS);
}

#[test]
fn closure_for() {
    assert_program(&CLOSURE_FOR);
}

#[test]
fn constructs_prio() {
    assert_program(&CONSTRUCTS_PRIO);
}

#[test]
fn calls_decls() {
    assert_program(&CALLS_DECLS);
}

#[test]
fn vararg_named() {
    assert_program(&VARARG_NAMED);
}

#[test]
fn nextvar_check() {
    assert_program(&NEXTVAR_CHECK);
}

#[test]
fn locals_tbc() {
    assert_program(&LOCALS_TBC);
}

#[test]
fn goto_tbc() {
    assert_program(&GOTO_TBC);
}

#[test]
fn bitwise_ops() {
    assert_program(&BITWISE_OPS);
}

#[test]
fn bitwise_shifts() {
    assert_program(&BITWISE_SHIFTS);
}

#[test]
fn math_idiv() {
    assert_program(&MATH_IDIV);
}

#[test]
fn code_constants() {
    assert_program(&CODE_CONSTANTS);
}

#[test]
fn code_access() {
    assert_program(&CODE_ACCESS);
}

#[test]
fn code_compare() {
    assert_program(&CODE_COMPARE);
}

#[test]
fn code_folding() {
    assert_program(&CODE_FOLDING);
}

#[test]
fn code_immediate() {
    assert_program(&CODE_IMMEDIATE);
}

#[test]
fn db_metamethods() {
    assert_program(&DB_METAMETHODS);
}

#[test]
fn db_breaks() {
    assert_program(&DB_BREAKS);
}

/// The line-hook snippets of `db.lua:120-200`. Each one is the source given
/// to `test`, after the newline that starts a long string, and its line
/// events are in the comment. The events are a runtime matter (#15); the
/// line column below is what they are computed from.
const DB_LINE_HOOKS: &[(&str, &str)] = &[
    // Line events {2,4,7}.
    (
        "if
math.sin(1)
then
  a=1
else
  a=2
end
",
        "
main <stdin:0,0> (11 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 5 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"math\"
\t3\t[2]\tGETFIELD \t0 0 1\t; \"sin\"
\t4\t[2]\tLOADI    \t1 1
\t5\t[2]\tCALL     \t0 2 2\t; 1 in 1 out
\t6\t[2]\tTEST     \t0 0
\t7\t[2]\tJMP      \t2\t; to 10
\t8\t[4]\tSETTABUP \t0 2 3k\t; _ENV \"a\" 1
\t9\t[4]\tJMP      \t1\t; to 11
\t10\t[6]\tSETTABUP \t0 2 4k\t; _ENV \"a\" 2
\t11\t[7]\tRETURN   \t0 1 1\t; 0 out
constants (5):
\t0\tS\t\"math\"
\t1\tS\t\"sin\"
\t2\tS\t\"a\"
\t3\tI\t1
\t4\tI\t2
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {2, 3, 2, 4, 5, 6}.
    (
        "local function foo()
end
foo()
A = 1
A = 2
A = 3
",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 4 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tCLOSURE  \t0 0
\t3\t[3]\tMOVE     \t1 0
\t4\t[3]\tCALL     \t1 1 1\t; 0 in 0 out
\t5\t[4]\tSETTABUP \t0 0 1k\t; _ENV \"A\" 1
\t6\t[5]\tSETTABUP \t0 0 2k\t; _ENV \"A\" 2
\t7\t[6]\tSETTABUP \t0 0 3k\t; _ENV \"A\" 3
\t8\t[6]\tRETURN   \t1 1 1\t; 0 out
constants (4):
\t0\tS\t\"A\"
\t1\tI\t1
\t2\tI\t2
\t3\tI\t3
locals (1):
\t0\tfoo\t3\t9
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,2> (1 instruction)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[2]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):
",
    ),
    // Line events {2,5,6}.
    (
        "--
if nil then
  a=1
else
  a=2
end
",
        "
main <stdin:0,0> (8 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 3 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tLOADFALSE\t0
\t3\t[2]\tTEST     \t0 0
\t4\t[2]\tJMP      \t2\t; to 7
\t5\t[3]\tSETTABUP \t0 0 1k\t; _ENV \"a\" 1
\t6\t[3]\tJMP      \t1\t; to 8
\t7\t[5]\tSETTABUP \t0 0 2k\t; _ENV \"a\" 2
\t8\t[6]\tRETURN   \t0 1 1\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tI\t1
\t2\tI\t2
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,3,4,3,4}.
    (
        "a=1
repeat
  a=a+1
until a==3
",
        "
main <stdin:0,0> (10 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"a\" 1
\t3\t[3]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t4\t[3]\tADDI     \t0 0 1
\t5\t[3]\tMMBINI   \t0 1 6 0\t; __add
\t6\t[3]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t7\t[4]\tGETTABUP \t0 0 0\t; _ENV \"a\"
\t8\t[4]\tEQI      \t0 3 0
\t9\t[4]\tJMP      \t-7\t; to 3
\t10\t[4]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tI\t1
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {2}.
    (
        " do
  return
end
",
        "
main <stdin:0,0> (3 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tRETURN   \t0 1 1\t; 0 out
\t3\t[3]\tRETURN   \t0 1 1\t; 0 out
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,2,3,4,3,4,3,4,3,5}.
    (
        "local a
a=1
while a<=3 do
  a=a+1
end
",
        "
main <stdin:0,0> (9 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADNIL  \t0 0\t; 1 out
\t3\t[2]\tLOADI    \t0 1
\t4\t[3]\tLEI      \t0 3 0
\t5\t[3]\tJMP      \t3\t; to 9
\t6\t[4]\tADDI     \t0 0 1
\t7\t[4]\tMMBINI   \t0 1 6 0\t; __add
\t8\t[4]\tJMP      \t-5\t; to 4
\t9\t[5]\tRETURN   \t1 1 1\t; 0 out
constants (0):
locals (1):
\t0\ta\t3\t10
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,2,3,6}.
    (
        "while math.sin(1) do
  if math.sin(1)
  then break
  end
end
a=1",
        "
main <stdin:0,0> (18 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"math\"
\t3\t[1]\tGETFIELD \t0 0 1\t; \"sin\"
\t4\t[1]\tLOADI    \t1 1
\t5\t[1]\tCALL     \t0 2 2\t; 1 in 1 out
\t6\t[1]\tTEST     \t0 0
\t7\t[1]\tJMP      \t9\t; to 17
\t8\t[2]\tGETTABUP \t0 0 0\t; _ENV \"math\"
\t9\t[2]\tGETFIELD \t0 0 1\t; \"sin\"
\t10\t[2]\tLOADI    \t1 1
\t11\t[2]\tCALL     \t0 2 2\t; 1 in 1 out
\t12\t[2]\tTEST     \t0 0
\t13\t[2]\tJMP      \t-12\t; to 2
\t14\t[3]\tJMP      \t2\t; to 17
\t15\t[3]\tCLOSE    \t0
\t16\t[4]\tJMP      \t-15\t; to 2
\t17\t[6]\tSETTABUP \t0 2 3k\t; _ENV \"a\" 1
\t18\t[6]\tRETURN   \t0 1 1\t; 0 out
constants (4):
\t0\tS\t\"math\"
\t1\tS\t\"sin\"
\t2\tS\t\"a\"
\t3\tI\t1
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,2,1,2,1,2,1,3}.
    (
        "for i=1,3 do
  a=i
end
",
        "
main <stdin:0,0> (8 instructions)
0+ params, 3 slots, 1 upvalue, 3 locals, 1 constant, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 3
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tFORPREP  \t0 1\t; exit to 8
\t6\t[2]\tSETTABUP \t0 0 2\t; _ENV \"a\"
\t7\t[1]\tFORLOOP  \t0 2\t; to 6
\t8\t[3]\tRETURN   \t0 1 1\t; 0 out
constants (1):
\t0\tS\t\"a\"
locals (3):
\t0\t(for state)\t5\t8
\t1\t(for state)\t5\t8
\t2\ti\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,2,1,2,1,3}.
    (
        "for i,v in pairs{'a','b'} do
  a=tostring(i) .. v
end
",
        "
main <stdin:0,0> (19 instructions)
0+ params, 7 slots, 1 upvalue, 5 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"pairs\"
\t3\t[1]\tNEWTABLE \t1 0 2\t; 2
\t4\t[1]\tEXTRAARG \t0
\t5\t[1]\tLOADK    \t2 1\t; \"a\"
\t6\t[1]\tLOADK    \t3 2\t; \"b\"
\t7\t[1]\tSETLIST  \t1 2 0
\t8\t[1]\tCALL     \t0 2 5\t; 1 in 4 out
\t9\t[1]\tTFORPREP \t0 6\t; to 16
\t10\t[2]\tGETTABUP \t5 0 3\t; _ENV \"tostring\"
\t11\t[2]\tMOVE     \t6 3
\t12\t[2]\tCALL     \t5 2 2\t; 1 in 1 out
\t13\t[2]\tMOVE     \t6 4
\t14\t[2]\tCONCAT   \t5 2
\t15\t[2]\tSETTABUP \t0 1 5\t; _ENV \"a\"
\t16\t[1]\tTFORCALL \t0 2
\t17\t[1]\tTFORLOOP \t0 8\t; to 10
\t18\t[3]\tCLOSE    \t0
\t19\t[3]\tRETURN   \t0 1 1k\t; 0 out
constants (4):
\t0\tS\t\"pairs\"
\t1\tS\t\"a\"
\t2\tS\t\"b\"
\t3\tS\t\"tostring\"
locals (5):
\t0\t(for state)\t9\t19
\t1\t(for state)\t9\t19
\t2\t(for state)\t9\t19
\t3\ti\t10\t16
\t4\tv\t10\t16
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
    // Line events {1,1,1,1}.
    (
        "for i=1,4 do a=1 end",
        "
main <stdin:0,0> (8 instructions)
0+ params, 3 slots, 1 upvalue, 3 locals, 2 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tLOADI    \t0 1
\t3\t[1]\tLOADI    \t1 4
\t4\t[1]\tLOADI    \t2 1
\t5\t[1]\tFORPREP  \t0 1\t; exit to 8
\t6\t[1]\tSETTABUP \t0 0 1k\t; _ENV \"a\" 1
\t7\t[1]\tFORLOOP  \t0 2\t; to 6
\t8\t[1]\tRETURN   \t0 1 1\t; 0 out
constants (2):
\t0\tS\t\"a\"
\t1\tI\t1
locals (3):
\t0\t(for state)\t5\t8
\t1\t(for state)\t5\t8
\t2\ti\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0
",
    ),
];

#[test]
fn db_line_hooks() {
    for &(src, listing) in DB_LINE_HOOKS {
        assert_listing(src, listing);
    }
}

/// Adds the opcodes of `proto` and its nested functions to `used`.
fn collect_opcodes(proto: &Proto, used: &mut BTreeSet<OpCode>) {
    for &i in &proto.code {
        used.insert(get_opcode(i));
    }
    for p in &proto.protos {
        collect_opcodes(p, used);
    }
}

/// Every opcode of the instruction set appears in the corpus.
#[test]
fn corpus_uses_every_opcode() {
    let loadkx = super::limits::loadkx_source();
    let sources = CORPUS
        .iter()
        .map(|p| p.src())
        .chain(DB_LINE_HOOKS.iter().map(|&(src, _)| src))
        .chain([loadkx.as_str()]);
    let mut used = BTreeSet::new();
    for src in sources {
        let block = parse(Lexer::new(src.as_bytes(), CHUNK)).expect("corpus parses");
        let proto = compile(&block, CHUNK).expect("corpus compiles");
        collect_opcodes(&proto, &mut used);
    }
    let missing: Vec<&str> = OpCode::ALL
        .iter()
        .filter(|op| !used.contains(op))
        .map(|op| op.name())
        .collect();
    assert!(missing.is_empty(), "opcodes not in the corpus: {missing:?}");
    assert_eq!(used.len(), NUM_OPCODES);
}

/// Closures created in nested loops and blocks, upvalues of upvalues, and a `while` loop that concatenates (the start of the closure tests).
///
/// From `closure.lua`, lines 7-52.
const CLOSURE_LOOPS: Program = Program {
    src: r"

do  -- bug in 5.4.7
  _ENV[true] = 10
  local function aux () return _ENV[1 < 2] end
  assert(aux() == 10)
  _ENV[true] = nil
end


local A,B = 0,{g=10}
local function f(x)
  local a = {}
  for i=1,1000 do
    local y = 0
    do
      a[i] = function () B.g = B.g+1; y = y+x; return y+A end
    end
  end
  local dummy = function () return a[A] end
  collectgarbage()
  A = 1; assert(dummy() == a[1]); A = 0;
  assert(a[1]() == x)
  assert(a[3]() == x)
  collectgarbage()
  assert(B.g == 12)
  return a
end

local a = f(10)
-- force a GC in this level
local x = {[1] = {}}   -- to detect a GC
setmetatable(x, {__mode = 'kv'})
while x[1] do   -- repeat until GC
  local a = A..A..A..A  -- create garbage
  A = A+1
end
assert(a[1]() == 20+A)
assert(a[1]() == 30+A)
assert(a[2]() == 10+A)
collectgarbage()
assert(a[2]() == 20+A)
assert(a[2]() == 30+A)
assert(a[3]() == 20+A)
assert(a[8]() == 10+A)
assert(getmetatable(x).__mode == 'kv')
assert(B.g == 19)
",
    listing: "
main <stdin:0,0> (136 instructions)
0+ params, 9 slots, 1 upvalue, 7 locals, 9 constants, 2 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[3]\tGETUPVAL \t0 0\t; _ENV
\t3\t[3]\tLOADTRUE \t1
\t4\t[3]\tSETTABLE \t0 1 0k\t; 10
\t5\t[4]\tCLOSURE  \t0 0
\t6\t[5]\tGETTABUP \t1 0 1\t; _ENV \"assert\"
\t7\t[5]\tMOVE     \t2 0
\t8\t[5]\tCALL     \t2 1 2\t; 0 in 1 out
\t9\t[5]\tEQI      \t2 10 1
\t10\t[5]\tJMP      \t1\t; to 12
\t11\t[5]\tLFALSESKIP\t2
\t12\t[5]\tLOADTRUE \t2
\t13\t[5]\tCALL     \t1 2 1\t; 1 in 0 out
\t14\t[6]\tGETUPVAL \t1 0\t; _ENV
\t15\t[6]\tLOADTRUE \t2
\t16\t[6]\tSETTABLE \t1 2 2k\t; nil
\t17\t[10]\tLOADI    \t0 0
\t18\t[10]\tNEWTABLE \t1 1 0\t; 0
\t19\t[10]\tEXTRAARG \t0
\t20\t[10]\tSETFIELD \t1 3 0k\t; \"g\" 10
\t21\t[27]\tCLOSURE  \t2 1
\t22\t[29]\tMOVE     \t3 2
\t23\t[29]\tLOADI    \t4 10
\t24\t[29]\tCALL     \t3 2 2\t; 1 in 1 out
\t25\t[31]\tNEWTABLE \t4 1 0\t; 0
\t26\t[31]\tEXTRAARG \t0
\t27\t[31]\tNEWTABLE \t5 0 0\t; 0
\t28\t[31]\tEXTRAARG \t0
\t29\t[31]\tSETI     \t4 1 5
\t30\t[32]\tGETTABUP \t5 0 4\t; _ENV \"setmetatable\"
\t31\t[32]\tMOVE     \t6 4
\t32\t[32]\tNEWTABLE \t7 1 0\t; 0
\t33\t[32]\tEXTRAARG \t0
\t34\t[32]\tSETFIELD \t7 5 6k\t; \"__mode\" \"kv\"
\t35\t[32]\tCALL     \t5 3 1\t; 2 in 0 out
\t36\t[33]\tGETI     \t5 4 1
\t37\t[33]\tTEST     \t5 0
\t38\t[33]\tJMP      \t8\t; to 47
\t39\t[34]\tMOVE     \t5 0
\t40\t[34]\tMOVE     \t6 0
\t41\t[34]\tMOVE     \t7 0
\t42\t[34]\tMOVE     \t8 0
\t43\t[34]\tCONCAT   \t5 4
\t44\t[35]\tADDI     \t0 0 1
\t45\t[35]\tMMBINI   \t0 1 6 0\t; __add
\t46\t[35]\tJMP      \t-11\t; to 36
\t47\t[37]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t48\t[37]\tGETI     \t6 3 1
\t49\t[37]\tCALL     \t6 1 2\t; 0 in 1 out
\t50\t[37]\tADDI     \t7 0 20
\t51\t[37]\tMMBINI   \t0 20 6 1\t; __add flip
\t52\t[37]\tEQ       \t6 7 1
\t53\t[37]\tJMP      \t1\t; to 55
\t54\t[37]\tLFALSESKIP\t6
\t55\t[37]\tLOADTRUE \t6
\t56\t[37]\tCALL     \t5 2 1\t; 1 in 0 out
\t57\t[38]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t58\t[38]\tGETI     \t6 3 1
\t59\t[38]\tCALL     \t6 1 2\t; 0 in 1 out
\t60\t[38]\tADDI     \t7 0 30
\t61\t[38]\tMMBINI   \t0 30 6 1\t; __add flip
\t62\t[38]\tEQ       \t6 7 1
\t63\t[38]\tJMP      \t1\t; to 65
\t64\t[38]\tLFALSESKIP\t6
\t65\t[38]\tLOADTRUE \t6
\t66\t[38]\tCALL     \t5 2 1\t; 1 in 0 out
\t67\t[39]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t68\t[39]\tGETI     \t6 3 2
\t69\t[39]\tCALL     \t6 1 2\t; 0 in 1 out
\t70\t[39]\tADDI     \t7 0 10
\t71\t[39]\tMMBINI   \t0 10 6 1\t; __add flip
\t72\t[39]\tEQ       \t6 7 1
\t73\t[39]\tJMP      \t1\t; to 75
\t74\t[39]\tLFALSESKIP\t6
\t75\t[39]\tLOADTRUE \t6
\t76\t[39]\tCALL     \t5 2 1\t; 1 in 0 out
\t77\t[40]\tGETTABUP \t5 0 7\t; _ENV \"collectgarbage\"
\t78\t[40]\tCALL     \t5 1 1\t; 0 in 0 out
\t79\t[41]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t80\t[41]\tGETI     \t6 3 2
\t81\t[41]\tCALL     \t6 1 2\t; 0 in 1 out
\t82\t[41]\tADDI     \t7 0 20
\t83\t[41]\tMMBINI   \t0 20 6 1\t; __add flip
\t84\t[41]\tEQ       \t6 7 1
\t85\t[41]\tJMP      \t1\t; to 87
\t86\t[41]\tLFALSESKIP\t6
\t87\t[41]\tLOADTRUE \t6
\t88\t[41]\tCALL     \t5 2 1\t; 1 in 0 out
\t89\t[42]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t90\t[42]\tGETI     \t6 3 2
\t91\t[42]\tCALL     \t6 1 2\t; 0 in 1 out
\t92\t[42]\tADDI     \t7 0 30
\t93\t[42]\tMMBINI   \t0 30 6 1\t; __add flip
\t94\t[42]\tEQ       \t6 7 1
\t95\t[42]\tJMP      \t1\t; to 97
\t96\t[42]\tLFALSESKIP\t6
\t97\t[42]\tLOADTRUE \t6
\t98\t[42]\tCALL     \t5 2 1\t; 1 in 0 out
\t99\t[43]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t100\t[43]\tGETI     \t6 3 3
\t101\t[43]\tCALL     \t6 1 2\t; 0 in 1 out
\t102\t[43]\tADDI     \t7 0 20
\t103\t[43]\tMMBINI   \t0 20 6 1\t; __add flip
\t104\t[43]\tEQ       \t6 7 1
\t105\t[43]\tJMP      \t1\t; to 107
\t106\t[43]\tLFALSESKIP\t6
\t107\t[43]\tLOADTRUE \t6
\t108\t[43]\tCALL     \t5 2 1\t; 1 in 0 out
\t109\t[44]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t110\t[44]\tGETI     \t6 3 8
\t111\t[44]\tCALL     \t6 1 2\t; 0 in 1 out
\t112\t[44]\tADDI     \t7 0 10
\t113\t[44]\tMMBINI   \t0 10 6 1\t; __add flip
\t114\t[44]\tEQ       \t6 7 1
\t115\t[44]\tJMP      \t1\t; to 117
\t116\t[44]\tLFALSESKIP\t6
\t117\t[44]\tLOADTRUE \t6
\t118\t[44]\tCALL     \t5 2 1\t; 1 in 0 out
\t119\t[45]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t120\t[45]\tGETTABUP \t6 0 8\t; _ENV \"getmetatable\"
\t121\t[45]\tMOVE     \t7 4
\t122\t[45]\tCALL     \t6 2 2\t; 1 in 1 out
\t123\t[45]\tGETFIELD \t6 6 5\t; \"__mode\"
\t124\t[45]\tEQK      \t6 6 1\t; \"kv\"
\t125\t[45]\tJMP      \t1\t; to 127
\t126\t[45]\tLFALSESKIP\t6
\t127\t[45]\tLOADTRUE \t6
\t128\t[45]\tCALL     \t5 2 1\t; 1 in 0 out
\t129\t[46]\tGETTABUP \t5 0 1\t; _ENV \"assert\"
\t130\t[46]\tGETFIELD \t6 1 3\t; \"g\"
\t131\t[46]\tEQI      \t6 19 1
\t132\t[46]\tJMP      \t1\t; to 134
\t133\t[46]\tLFALSESKIP\t6
\t134\t[46]\tLOADTRUE \t6
\t135\t[46]\tCALL     \t5 2 1\t; 1 in 0 out
\t136\t[46]\tRETURN   \t5 1 1k\t; 0 out
constants (9):
\t0\tI\t10
\t1\tS\t\"assert\"
\t2\tN\tnil
\t3\tS\t\"g\"
\t4\tS\t\"setmetatable\"
\t5\tS\t\"__mode\"
\t6\tS\t\"kv\"
\t7\tS\t\"collectgarbage\"
\t8\tS\t\"getmetatable\"
locals (7):
\t0\taux\t6\t17
\t1\tA\t21\t137
\t2\tB\t21\t137
\t3\tf\t22\t137
\t4\ta\t25\t137
\t5\tx\t30\t137
\t6\ta\t44\t46
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:4,4> (9 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[4]\tLOADI    \t0 1
\t2\t[4]\tLTI      \t0 2 1
\t3\t[4]\tJMP      \t1\t; to 5
\t4\t[4]\tLFALSESKIP\t0
\t5\t[4]\tLOADTRUE \t0
\t6\t[4]\tGETUPVAL \t1 0\t; _ENV
\t7\t[4]\tGETTABLE \t0 1 0
\t8\t[4]\tRETURN1  \t0
\t9\t[4]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:11,27> (54 instructions)
1 param, 7 slots, 3 upvalues, 7 locals, 3 constants, 2 functions
\t1\t[12]\tNEWTABLE \t1 0 0\t; 0
\t2\t[12]\tEXTRAARG \t0
\t3\t[13]\tLOADI    \t2 1
\t4\t[13]\tLOADI    \t3 1000
\t5\t[13]\tLOADI    \t4 1
\t6\t[13]\tFORPREP  \t2 4\t; exit to 12
\t7\t[14]\tLOADI    \t5 0
\t8\t[16]\tCLOSURE  \t6 0
\t9\t[16]\tSETTABLE \t1 4 6
\t10\t[17]\tCLOSE    \t5
\t11\t[13]\tFORLOOP  \t2 5\t; to 7
\t12\t[19]\tCLOSURE  \t2 1
\t13\t[20]\tGETTABUP \t3 2 0\t; _ENV \"collectgarbage\"
\t14\t[20]\tCALL     \t3 1 1\t; 0 in 0 out
\t15\t[21]\tLOADI    \t3 1
\t16\t[21]\tSETUPVAL \t3 1\t; A
\t17\t[21]\tGETTABUP \t3 2 1\t; _ENV \"assert\"
\t18\t[21]\tMOVE     \t4 2
\t19\t[21]\tCALL     \t4 1 2\t; 0 in 1 out
\t20\t[21]\tGETI     \t5 1 1
\t21\t[21]\tEQ       \t4 5 1
\t22\t[21]\tJMP      \t1\t; to 24
\t23\t[21]\tLFALSESKIP\t4
\t24\t[21]\tLOADTRUE \t4
\t25\t[21]\tCALL     \t3 2 1\t; 1 in 0 out
\t26\t[21]\tLOADI    \t3 0
\t27\t[21]\tSETUPVAL \t3 1\t; A
\t28\t[22]\tGETTABUP \t3 2 1\t; _ENV \"assert\"
\t29\t[22]\tGETI     \t4 1 1
\t30\t[22]\tCALL     \t4 1 2\t; 0 in 1 out
\t31\t[22]\tEQ       \t4 0 1
\t32\t[22]\tJMP      \t1\t; to 34
\t33\t[22]\tLFALSESKIP\t4
\t34\t[22]\tLOADTRUE \t4
\t35\t[22]\tCALL     \t3 2 1\t; 1 in 0 out
\t36\t[23]\tGETTABUP \t3 2 1\t; _ENV \"assert\"
\t37\t[23]\tGETI     \t4 1 3
\t38\t[23]\tCALL     \t4 1 2\t; 0 in 1 out
\t39\t[23]\tEQ       \t4 0 1
\t40\t[23]\tJMP      \t1\t; to 42
\t41\t[23]\tLFALSESKIP\t4
\t42\t[23]\tLOADTRUE \t4
\t43\t[23]\tCALL     \t3 2 1\t; 1 in 0 out
\t44\t[24]\tGETTABUP \t3 2 0\t; _ENV \"collectgarbage\"
\t45\t[24]\tCALL     \t3 1 1\t; 0 in 0 out
\t46\t[25]\tGETTABUP \t3 2 1\t; _ENV \"assert\"
\t47\t[25]\tGETTABUP \t4 0 2\t; B \"g\"
\t48\t[25]\tEQI      \t4 12 1
\t49\t[25]\tJMP      \t1\t; to 51
\t50\t[25]\tLFALSESKIP\t4
\t51\t[25]\tLOADTRUE \t4
\t52\t[25]\tCALL     \t3 2 1\t; 1 in 0 out
\t53\t[26]\tRETURN   \t1 2 0k\t; 1 out
\t54\t[27]\tRETURN   \t3 1 0k\t; 0 out
constants (3):
\t0\tS\t\"collectgarbage\"
\t1\tS\t\"assert\"
\t2\tS\t\"g\"
locals (7):
\t0\tx\t1\t55
\t1\ta\t3\t55
\t2\t(for state)\t6\t12
\t3\t(for state)\t6\t12
\t4\ti\t7\t11
\t5\ty\t8\t11
\t6\tdummy\t13\t55
upvalues (3):
\t0\tB\t1\t1
\t1\tA\t1\t0
\t2\t_ENV\t0\t0

function <stdin:16,16> (15 instructions)
0 params, 2 slots, 4 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[16]\tGETTABUP \t0 0 0\t; B \"g\"
\t2\t[16]\tADDI     \t0 0 1
\t3\t[16]\tMMBINI   \t0 1 6 0\t; __add
\t4\t[16]\tSETTABUP \t0 0 0\t; B \"g\"
\t5\t[16]\tGETUPVAL \t0 1\t; y
\t6\t[16]\tGETUPVAL \t1 2\t; x
\t7\t[16]\tADD      \t0 0 1
\t8\t[16]\tMMBIN    \t0 1 6\t; __add
\t9\t[16]\tSETUPVAL \t0 1\t; y
\t10\t[16]\tGETUPVAL \t0 1\t; y
\t11\t[16]\tGETUPVAL \t1 3\t; A
\t12\t[16]\tADD      \t0 0 1
\t13\t[16]\tMMBIN    \t0 1 6\t; __add
\t14\t[16]\tRETURN1  \t0
\t15\t[16]\tRETURN0  \t
constants (1):
\t0\tS\t\"g\"
locals (0):
upvalues (4):
\t0\tB\t0\t0
\t1\ty\t1\t5
\t2\tx\t1\t0
\t3\tA\t0\t1

function <stdin:19,19> (5 instructions)
0 params, 2 slots, 2 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[19]\tGETUPVAL \t1 1\t; A
\t2\t[19]\tGETUPVAL \t0 0\t; a
\t3\t[19]\tGETTABLE \t0 0 1
\t4\t[19]\tRETURN1  \t0
\t5\t[19]\tRETURN0  \t
constants (0):
locals (0):
upvalues (2):
\t0\ta\t1\t1
\t1\tA\t0\t1
",
};

/// Closures over `for` control variables and over the globals table, with `break` out of a loop that has captured locals.
///
/// From `closure.lua`, lines 55-80.
const CLOSURE_FOR: Program = Program {
    src: r"
-- testing equality
a = {}

for i = 1, 5 do  a[i] = function (x) return i + a + _ENV end  end
assert(a[3] ~= a[4] and a[4] ~= a[5])

do
  local a = function (x)  return math.sin(_ENV[x])  end
  local function f()
    return a
  end
  assert(f() == f())
end


-- testing closures with 'for' control variable
a = {}
for i=1,10 do
  a[i] = function () return i end
  if i == 3 then break end
end
assert(a[4] == undef)
assert(a[2]() == 2)
assert(a[3]() == 3)

a = {}
",
    listing: "
main <stdin:0,0> (89 instructions)
0+ params, 5 slots, 1 upvalue, 8 locals, 3 constants, 4 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tNEWTABLE \t0 0 0\t; 0
\t3\t[2]\tEXTRAARG \t0
\t4\t[2]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t5\t[4]\tLOADI    \t0 1
\t6\t[4]\tLOADI    \t1 5
\t7\t[4]\tLOADI    \t2 1
\t8\t[4]\tFORPREP  \t0 4\t; exit to 14
\t9\t[4]\tGETTABUP \t3 0 0\t; _ENV \"a\"
\t10\t[4]\tCLOSURE  \t4 0
\t11\t[4]\tSETTABLE \t3 2 4
\t12\t[4]\tCLOSE    \t2
\t13\t[4]\tFORLOOP  \t0 5\t; to 9
\t14\t[5]\tGETTABUP \t0 0 1\t; _ENV \"assert\"
\t15\t[5]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t16\t[5]\tGETI     \t1 1 3
\t17\t[5]\tGETTABUP \t2 0 0\t; _ENV \"a\"
\t18\t[5]\tGETI     \t2 2 4
\t19\t[5]\tEQ       \t1 2 1
\t20\t[5]\tJMP      \t6\t; to 27
\t21\t[5]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t22\t[5]\tGETI     \t1 1 4
\t23\t[5]\tGETTABUP \t2 0 0\t; _ENV \"a\"
\t24\t[5]\tGETI     \t2 2 5
\t25\t[5]\tEQ       \t1 2 0
\t26\t[5]\tJMP      \t1\t; to 28
\t27\t[5]\tLFALSESKIP\t1
\t28\t[5]\tLOADTRUE \t1
\t29\t[5]\tCALL     \t0 2 1\t; 1 in 0 out
\t30\t[8]\tCLOSURE  \t0 1
\t31\t[11]\tCLOSURE  \t1 2
\t32\t[12]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t33\t[12]\tMOVE     \t3 1
\t34\t[12]\tCALL     \t3 1 2\t; 0 in 1 out
\t35\t[12]\tMOVE     \t4 1
\t36\t[12]\tCALL     \t4 1 2\t; 0 in 1 out
\t37\t[12]\tEQ       \t3 4 1
\t38\t[12]\tJMP      \t1\t; to 40
\t39\t[12]\tLFALSESKIP\t3
\t40\t[12]\tLOADTRUE \t3
\t41\t[12]\tCALL     \t2 2 1\t; 1 in 0 out
\t42\t[12]\tCLOSE    \t0
\t43\t[17]\tNEWTABLE \t0 0 0\t; 0
\t44\t[17]\tEXTRAARG \t0
\t45\t[17]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t46\t[18]\tLOADI    \t0 1
\t47\t[18]\tLOADI    \t1 10
\t48\t[18]\tLOADI    \t2 1
\t49\t[18]\tFORPREP  \t0 8\t; exit to 59
\t50\t[19]\tGETTABUP \t3 0 0\t; _ENV \"a\"
\t51\t[19]\tCLOSURE  \t4 3
\t52\t[19]\tSETTABLE \t3 2 4
\t53\t[20]\tEQI      \t2 3 0
\t54\t[20]\tJMP      \t2\t; to 57
\t55\t[20]\tCLOSE    \t0
\t56\t[20]\tJMP      \t2\t; to 59
\t57\t[20]\tCLOSE    \t2
\t58\t[18]\tFORLOOP  \t0 9\t; to 50
\t59\t[22]\tGETTABUP \t0 0 1\t; _ENV \"assert\"
\t60\t[22]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t61\t[22]\tGETI     \t1 1 4
\t62\t[22]\tGETTABUP \t2 0 2\t; _ENV \"undef\"
\t63\t[22]\tEQ       \t1 2 1
\t64\t[22]\tJMP      \t1\t; to 66
\t65\t[22]\tLFALSESKIP\t1
\t66\t[22]\tLOADTRUE \t1
\t67\t[22]\tCALL     \t0 2 1\t; 1 in 0 out
\t68\t[23]\tGETTABUP \t0 0 1\t; _ENV \"assert\"
\t69\t[23]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t70\t[23]\tGETI     \t1 1 2
\t71\t[23]\tCALL     \t1 1 2\t; 0 in 1 out
\t72\t[23]\tEQI      \t1 2 1
\t73\t[23]\tJMP      \t1\t; to 75
\t74\t[23]\tLFALSESKIP\t1
\t75\t[23]\tLOADTRUE \t1
\t76\t[23]\tCALL     \t0 2 1\t; 1 in 0 out
\t77\t[24]\tGETTABUP \t0 0 1\t; _ENV \"assert\"
\t78\t[24]\tGETTABUP \t1 0 0\t; _ENV \"a\"
\t79\t[24]\tGETI     \t1 1 3
\t80\t[24]\tCALL     \t1 1 2\t; 0 in 1 out
\t81\t[24]\tEQI      \t1 3 1
\t82\t[24]\tJMP      \t1\t; to 84
\t83\t[24]\tLFALSESKIP\t1
\t84\t[24]\tLOADTRUE \t1
\t85\t[24]\tCALL     \t0 2 1\t; 1 in 0 out
\t86\t[26]\tNEWTABLE \t0 0 0\t; 0
\t87\t[26]\tEXTRAARG \t0
\t88\t[26]\tSETTABUP \t0 0 0\t; _ENV \"a\"
\t89\t[26]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"a\"
\t1\tS\t\"assert\"
\t2\tS\t\"undef\"
locals (8):
\t0\t(for state)\t8\t14
\t1\t(for state)\t8\t14
\t2\ti\t9\t13
\t3\ta\t31\t43
\t4\tf\t32\t43
\t5\t(for state)\t49\t59
\t6\t(for state)\t49\t59
\t7\ti\t50\t58
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:4,4> (9 instructions)
1 param, 3 slots, 2 upvalues, 1 local, 1 constant, 0 functions
\t1\t[4]\tGETUPVAL \t1 0\t; i
\t2\t[4]\tGETTABUP \t2 1 0\t; _ENV \"a\"
\t3\t[4]\tADD      \t1 1 2
\t4\t[4]\tMMBIN    \t1 2 6\t; __add
\t5\t[4]\tGETUPVAL \t2 1\t; _ENV
\t6\t[4]\tADD      \t1 1 2
\t7\t[4]\tMMBIN    \t1 2 6\t; __add
\t8\t[4]\tRETURN1  \t1
\t9\t[4]\tRETURN0  \t
constants (1):
\t0\tS\t\"a\"
locals (1):
\t0\tx\t1\t10
upvalues (2):
\t0\ti\t1\t2
\t1\t_ENV\t0\t0

function <stdin:8,8> (7 instructions)
1 param, 3 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[8]\tGETTABUP \t1 0 0\t; _ENV \"math\"
\t2\t[8]\tGETFIELD \t1 1 1\t; \"sin\"
\t3\t[8]\tGETUPVAL \t2 0\t; _ENV
\t4\t[8]\tGETTABLE \t2 2 0
\t5\t[8]\tTAILCALL \t1 2 0\t; 1 in
\t6\t[8]\tRETURN   \t1 0 0\t; all out
\t7\t[8]\tRETURN0  \t
constants (2):
\t0\tS\t\"math\"
\t1\tS\t\"sin\"
locals (1):
\t0\tx\t1\t8
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:9,11> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[10]\tGETUPVAL \t0 0\t; a
\t2\t[10]\tRETURN1  \t0
\t3\t[11]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\ta\t1\t0

function <stdin:19,19> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[19]\tGETUPVAL \t0 0\t; i
\t2\t[19]\tRETURN1  \t0
\t3\t[19]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\ti\t1\t2
",
};

/// Operator priorities and short-circuit expressions: folded and unfolded arithmetic, bitwise operators, comparisons, `and`/`or` chains and concatenation.
///
/// From `constructs.lua`, lines 24-48.
const CONSTRUCTS_PRIO: Program = Program {
    src: r#"
-- testing priorities

assert(2^3^2 == 2^(3^2));
assert(2^3*4 == (2^3)*4);
assert(2.0^-2 == 1/4 and -2^- -2 == - - -4);
assert(not nil and 2 and not(2>3 or 3<2));
assert(-3-1-5 == 0+0-9);
assert(-2^2 == -4 and (-2)^2 == 4 and 2*2-3-1 == 0);
assert(-3%5 == 2 and -3+5 == 2)
assert(2*1+3/3 == 3 and 1+2 .. 3*1 == "33");
assert(not(2+1 > 3*1) and "a".."b" > "a");

assert(0xF0 | 0xCC ~ 0xAA & 0xFD == 0xF4)
assert(0xFD & 0xAA ~ 0xCC | 0xF0 == 0xF4)
assert(0xF0 & 0x0F + 1 == 0x10)

assert(3^4//2^3//5 == 2)

assert(-3+4*5//2^3^2//9+4%10/3 == (-3)+(((4*5)//(2^(3^2)))//9)+((4%10)/3))

assert(not ((true or false) and nil))
assert(      true or false  and nil)

-- old bug
assert((((1 or false) and true) or false) == true)
"#,
    listing: "
main <stdin:0,0> (180 instructions)
0+ params, 3 slots, 1 upvalue, 0 locals, 10 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[3]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t3\t[3]\tLOADF    \t1 512
\t4\t[3]\tEQK      \t1 1 1\t; 512.0
\t5\t[3]\tJMP      \t1\t; to 7
\t6\t[3]\tLFALSESKIP\t1
\t7\t[3]\tLOADTRUE \t1
\t8\t[3]\tCALL     \t0 2 1\t; 1 in 0 out
\t9\t[4]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t10\t[4]\tLOADF    \t1 32
\t11\t[4]\tEQI      \t1 32 1
\t12\t[4]\tJMP      \t1\t; to 14
\t13\t[4]\tLFALSESKIP\t1
\t14\t[4]\tLOADTRUE \t1
\t15\t[4]\tCALL     \t0 2 1\t; 1 in 0 out
\t16\t[5]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t17\t[5]\tLOADK    \t1 2\t; 0.25
\t18\t[5]\tEQK      \t1 2 0\t; 0.25
\t19\t[5]\tJMP      \t3\t; to 23
\t20\t[5]\tLOADI    \t1 -4
\t21\t[5]\tEQI      \t1 -4 1
\t22\t[5]\tJMP      \t1\t; to 24
\t23\t[5]\tLFALSESKIP\t1
\t24\t[5]\tLOADTRUE \t1
\t25\t[5]\tCALL     \t0 2 1\t; 1 in 0 out
\t26\t[6]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t27\t[6]\tLOADI    \t1 3
\t28\t[6]\tLTI      \t1 2 1
\t29\t[6]\tJMP      \t3\t; to 33
\t30\t[6]\tLOADI    \t1 3
\t31\t[6]\tLTI      \t1 2 0
\t32\t[6]\tJMP      \t1\t; to 34
\t33\t[6]\tLFALSESKIP\t1
\t34\t[6]\tLOADTRUE \t1
\t35\t[6]\tCALL     \t0 2 1\t; 1 in 0 out
\t36\t[7]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t37\t[7]\tLOADI    \t1 -9
\t38\t[7]\tEQI      \t1 -9 1
\t39\t[7]\tJMP      \t1\t; to 41
\t40\t[7]\tLFALSESKIP\t1
\t41\t[7]\tLOADTRUE \t1
\t42\t[7]\tCALL     \t0 2 1\t; 1 in 0 out
\t43\t[8]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t44\t[8]\tLOADI    \t1 -4
\t45\t[8]\tEQI      \t1 -4 0
\t46\t[8]\tJMP      \t6\t; to 53
\t47\t[8]\tLOADI    \t1 4
\t48\t[8]\tEQI      \t1 4 0
\t49\t[8]\tJMP      \t3\t; to 53
\t50\t[8]\tLOADI    \t1 0
\t51\t[8]\tEQI      \t1 0 1
\t52\t[8]\tJMP      \t1\t; to 54
\t53\t[8]\tLFALSESKIP\t1
\t54\t[8]\tLOADTRUE \t1
\t55\t[8]\tCALL     \t0 2 1\t; 1 in 0 out
\t56\t[9]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t57\t[9]\tLOADI    \t1 2
\t58\t[9]\tEQI      \t1 2 0
\t59\t[9]\tJMP      \t3\t; to 63
\t60\t[9]\tLOADI    \t1 2
\t61\t[9]\tEQI      \t1 2 1
\t62\t[9]\tJMP      \t1\t; to 64
\t63\t[9]\tLFALSESKIP\t1
\t64\t[9]\tLOADTRUE \t1
\t65\t[9]\tCALL     \t0 2 1\t; 1 in 0 out
\t66\t[10]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t67\t[10]\tLOADI    \t1 3
\t68\t[10]\tEQI      \t1 3 0
\t69\t[10]\tJMP      \t5\t; to 75
\t70\t[10]\tLOADI    \t1 3
\t71\t[10]\tLOADI    \t2 3
\t72\t[10]\tCONCAT   \t1 2
\t73\t[10]\tEQK      \t1 3 1\t; \"33\"
\t74\t[10]\tJMP      \t1\t; to 76
\t75\t[10]\tLFALSESKIP\t1
\t76\t[10]\tLOADTRUE \t1
\t77\t[10]\tCALL     \t0 2 1\t; 1 in 0 out
\t78\t[11]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t79\t[11]\tLOADI    \t1 3
\t80\t[11]\tLTI      \t1 3 1
\t81\t[11]\tJMP      \t6\t; to 88
\t82\t[11]\tLOADK    \t1 4\t; \"a\"
\t83\t[11]\tLOADK    \t2 5\t; \"b\"
\t84\t[11]\tCONCAT   \t1 2
\t85\t[11]\tLOADK    \t2 4\t; \"a\"
\t86\t[11]\tLT       \t2 1 1
\t87\t[11]\tJMP      \t1\t; to 89
\t88\t[11]\tLFALSESKIP\t1
\t89\t[11]\tLOADTRUE \t1
\t90\t[11]\tCALL     \t0 2 1\t; 1 in 0 out
\t91\t[13]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t92\t[13]\tLOADI    \t1 244
\t93\t[13]\tEQK      \t1 6 1\t; 244
\t94\t[13]\tJMP      \t1\t; to 96
\t95\t[13]\tLFALSESKIP\t1
\t96\t[13]\tLOADTRUE \t1
\t97\t[13]\tCALL     \t0 2 1\t; 1 in 0 out
\t98\t[14]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t99\t[14]\tLOADI    \t1 244
\t100\t[14]\tEQK      \t1 6 1\t; 244
\t101\t[14]\tJMP      \t1\t; to 103
\t102\t[14]\tLFALSESKIP\t1
\t103\t[14]\tLOADTRUE \t1
\t104\t[14]\tCALL     \t0 2 1\t; 1 in 0 out
\t105\t[15]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t106\t[15]\tLOADI    \t1 16
\t107\t[15]\tEQI      \t1 16 1
\t108\t[15]\tJMP      \t1\t; to 110
\t109\t[15]\tLFALSESKIP\t1
\t110\t[15]\tLOADTRUE \t1
\t111\t[15]\tCALL     \t0 2 1\t; 1 in 0 out
\t112\t[17]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t113\t[17]\tLOADI    \t1 2
\t114\t[17]\tEQI      \t1 2 1
\t115\t[17]\tJMP      \t1\t; to 117
\t116\t[17]\tLFALSESKIP\t1
\t117\t[17]\tLOADTRUE \t1
\t118\t[17]\tCALL     \t0 2 1\t; 1 in 0 out
\t119\t[19]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t120\t[19]\tLOADI    \t1 20
\t121\t[19]\tIDIVK    \t1 1 1\t; 512.0
\t122\t[19]\tMMBINK   \t1 1 12 0\t; __idiv 512.0
\t123\t[19]\tIDIVK    \t1 1 7\t; 9
\t124\t[19]\tMMBINK   \t1 7 12 0\t; __idiv 9
\t125\t[19]\tADDI     \t1 1 -3
\t126\t[19]\tMMBINI   \t1 -3 6 1\t; __add flip
\t127\t[19]\tADDK     \t1 1 8\t; 1.33333333333333
\t128\t[19]\tMMBINK   \t1 8 6 0\t; __add 1.33333333333333
\t129\t[19]\tLOADI    \t2 20
\t130\t[19]\tIDIVK    \t2 2 1\t; 512.0
\t131\t[19]\tMMBINK   \t2 1 12 0\t; __idiv 512.0
\t132\t[19]\tIDIVK    \t2 2 7\t; 9
\t133\t[19]\tMMBINK   \t2 7 12 0\t; __idiv 9
\t134\t[19]\tADDI     \t2 2 -3
\t135\t[19]\tMMBINI   \t2 -3 6 1\t; __add flip
\t136\t[19]\tADDK     \t2 2 8\t; 1.33333333333333
\t137\t[19]\tMMBINK   \t2 8 6 0\t; __add 1.33333333333333
\t138\t[19]\tEQ       \t1 2 1
\t139\t[19]\tJMP      \t1\t; to 141
\t140\t[19]\tLFALSESKIP\t1
\t141\t[19]\tLOADTRUE \t1
\t142\t[19]\tCALL     \t0 2 1\t; 1 in 0 out
\t143\t[21]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t144\t[21]\tLOADTRUE \t1
\t145\t[21]\tTEST     \t1 1
\t146\t[21]\tJMP      \t3\t; to 150
\t147\t[21]\tLOADFALSE\t1
\t148\t[21]\tTEST     \t1 0
\t149\t[21]\tJMP      \t3\t; to 153
\t150\t[21]\tLOADTRUE \t1
\t151\t[21]\tJMP      \t2\t; to 154
\t152\t[21]\tLFALSESKIP\t1
\t153\t[21]\tLOADTRUE \t1
\t154\t[21]\tCALL     \t0 2 1\t; 1 in 0 out
\t155\t[22]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t156\t[22]\tLOADTRUE \t1
\t157\t[22]\tTEST     \t1 1
\t158\t[22]\tJMP      \t4\t; to 163
\t159\t[22]\tLOADFALSE\t1
\t160\t[22]\tTEST     \t1 0
\t161\t[22]\tJMP      \t1\t; to 163
\t162\t[22]\tLOADNIL  \t1 0\t; 1 out
\t163\t[22]\tCALL     \t0 2 1\t; 1 in 0 out
\t164\t[25]\tGETTABUP \t0 0 0\t; _ENV \"assert\"
\t165\t[25]\tLOADI    \t1 1
\t166\t[25]\tTEST     \t1 1
\t167\t[25]\tJMP      \t3\t; to 171
\t168\t[25]\tLOADFALSE\t1
\t169\t[25]\tTEST     \t1 0
\t170\t[25]\tJMP      \t3\t; to 174
\t171\t[25]\tLOADTRUE \t1
\t172\t[25]\tTEST     \t1 1
\t173\t[25]\tJMP      \t1\t; to 175
\t174\t[25]\tLOADFALSE\t1
\t175\t[25]\tEQK      \t1 9 1\t; true
\t176\t[25]\tJMP      \t1\t; to 178
\t177\t[25]\tLFALSESKIP\t1
\t178\t[25]\tLOADTRUE \t1
\t179\t[25]\tCALL     \t0 2 1\t; 1 in 0 out
\t180\t[25]\tRETURN   \t0 1 1\t; 0 out
constants (10):
\t0\tS\t\"assert\"
\t1\tF\t512.0
\t2\tF\t0.25
\t3\tS\t\"33\"
\t4\tS\t\"a\"
\t5\tS\t\"b\"
\t6\tI\t244
\t7\tI\t9
\t8\tF\t1.33333333333333
\t9\tB\ttrue
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0
",
};

/// Recursive local functions, `global` with an initializer (`OP_ERRNNIL`), method definitions and calls (`OP_SELF`), and nested function names. The `global <const> *` of the file's line 4 is kept.
///
/// From `calls.lua`, lines 4, 26-63.
const CALLS_DECLS: Program = Program {
    src: r#"
global <const> *
-- testing local-function recursion
global fact = false
do
  local res = 1
  local function fact (n)
    if n==0 then return res
    else return n*fact(n-1)
    end
  end
  assert(fact(5) == 120)
end
assert(fact == false)
fact = nil

-- testing declarations
local a = {i = 10}
local self = 20
function a:x (x) return x+self.i end
function a.y (x) return x+self end

assert(a:x(1)+10 == a.y(1))

a.t = {i=-100}
a["t"].x = function (self, a,b) return self.i+a+b end

assert(a.t:x(2,3) == -95)

do
  local a = {x=0}
  function a:add (x) self.x, a.y = self.x+x, 20; return self end
  assert(a:add(10):add(20):add(30).x == 60 and a.y == 20)
end

local a = {b={c={}}}

function a.b.c.f1 (x) return x+1 end
function a.b.c:f2 (x,y) self[x] = y end
assert(a.b.c.f1(4) == 5)
"#,
    listing: "
main <stdin:0,0> (118 instructions)
0+ params, 7 slots, 1 upvalue, 6 locals, 16 constants, 7 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[3]\tLOADFALSE\t0
\t3\t[3]\tGETTABUP \t1 0 0\t; _ENV \"fact\"
\t4\t[3]\tERRNNIL  \t1 1\t; \"fact\"
\t5\t[3]\tSETTABUP \t0 0 0\t; _ENV \"fact\"
\t6\t[5]\tLOADI    \t0 1
\t7\t[10]\tCLOSURE  \t1 0
\t8\t[11]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t9\t[11]\tMOVE     \t3 1
\t10\t[11]\tLOADI    \t4 5
\t11\t[11]\tCALL     \t3 2 2\t; 1 in 1 out
\t12\t[11]\tEQI      \t3 120 1
\t13\t[11]\tJMP      \t1\t; to 15
\t14\t[11]\tLFALSESKIP\t3
\t15\t[11]\tLOADTRUE \t3
\t16\t[11]\tCALL     \t2 2 1\t; 1 in 0 out
\t17\t[11]\tCLOSE    \t0
\t18\t[13]\tGETTABUP \t0 0 1\t; _ENV \"assert\"
\t19\t[13]\tGETTABUP \t1 0 0\t; _ENV \"fact\"
\t20\t[13]\tEQK      \t1 2 1\t; false
\t21\t[13]\tJMP      \t1\t; to 23
\t22\t[13]\tLFALSESKIP\t1
\t23\t[13]\tLOADTRUE \t1
\t24\t[13]\tCALL     \t0 2 1\t; 1 in 0 out
\t25\t[14]\tSETTABUP \t0 0 3k\t; _ENV \"fact\" nil
\t26\t[17]\tNEWTABLE \t0 1 0\t; 0
\t27\t[17]\tEXTRAARG \t0
\t28\t[17]\tSETFIELD \t0 4 5k\t; \"i\" 10
\t29\t[18]\tLOADI    \t1 20
\t30\t[19]\tCLOSURE  \t2 1
\t31\t[19]\tSETFIELD \t0 6 2\t; \"x\"
\t32\t[20]\tCLOSURE  \t2 2
\t33\t[20]\tSETFIELD \t0 7 2\t; \"y\"
\t34\t[22]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t35\t[22]\tSELF     \t3 0 6
\t36\t[22]\tLOADI    \t5 1
\t37\t[22]\tCALL     \t3 3 2\t; 2 in 1 out
\t38\t[22]\tADDI     \t3 3 10
\t39\t[22]\tMMBINI   \t3 10 6 0\t; __add
\t40\t[22]\tGETFIELD \t4 0 7\t; \"y\"
\t41\t[22]\tLOADI    \t5 1
\t42\t[22]\tCALL     \t4 2 2\t; 1 in 1 out
\t43\t[22]\tEQ       \t3 4 1
\t44\t[22]\tJMP      \t1\t; to 46
\t45\t[22]\tLFALSESKIP\t3
\t46\t[22]\tLOADTRUE \t3
\t47\t[22]\tCALL     \t2 2 1\t; 1 in 0 out
\t48\t[24]\tNEWTABLE \t2 1 0\t; 0
\t49\t[24]\tEXTRAARG \t0
\t50\t[24]\tSETFIELD \t2 4 9k\t; \"i\" -100
\t51\t[24]\tSETFIELD \t0 8 2\t; \"t\"
\t52\t[25]\tGETFIELD \t2 0 8\t; \"t\"
\t53\t[25]\tCLOSURE  \t3 3
\t54\t[25]\tSETFIELD \t2 6 3\t; \"x\"
\t55\t[27]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t56\t[27]\tGETFIELD \t3 0 8\t; \"t\"
\t57\t[27]\tSELF     \t3 3 6
\t58\t[27]\tLOADI    \t5 2
\t59\t[27]\tLOADI    \t6 3
\t60\t[27]\tCALL     \t3 4 2\t; 3 in 1 out
\t61\t[27]\tEQI      \t3 -95 1
\t62\t[27]\tJMP      \t1\t; to 64
\t63\t[27]\tLFALSESKIP\t3
\t64\t[27]\tLOADTRUE \t3
\t65\t[27]\tCALL     \t2 2 1\t; 1 in 0 out
\t66\t[30]\tNEWTABLE \t2 1 0\t; 0
\t67\t[30]\tEXTRAARG \t0
\t68\t[30]\tSETFIELD \t2 6 10k\t; \"x\" 0
\t69\t[31]\tCLOSURE  \t3 4
\t70\t[31]\tSETFIELD \t2 11 3\t; \"add\"
\t71\t[32]\tGETTABUP \t3 0 1\t; _ENV \"assert\"
\t72\t[32]\tSELF     \t4 2 11
\t73\t[32]\tLOADI    \t6 10
\t74\t[32]\tCALL     \t4 3 2\t; 2 in 1 out
\t75\t[32]\tSELF     \t4 4 11
\t76\t[32]\tLOADI    \t6 20
\t77\t[32]\tCALL     \t4 3 2\t; 2 in 1 out
\t78\t[32]\tSELF     \t4 4 11
\t79\t[32]\tLOADI    \t6 30
\t80\t[32]\tCALL     \t4 3 2\t; 2 in 1 out
\t81\t[32]\tGETFIELD \t4 4 6\t; \"x\"
\t82\t[32]\tEQI      \t4 60 0
\t83\t[32]\tJMP      \t3\t; to 87
\t84\t[32]\tGETFIELD \t4 2 7\t; \"y\"
\t85\t[32]\tEQI      \t4 20 1
\t86\t[32]\tJMP      \t1\t; to 88
\t87\t[32]\tLFALSESKIP\t4
\t88\t[32]\tLOADTRUE \t4
\t89\t[32]\tCALL     \t3 2 1\t; 1 in 0 out
\t90\t[32]\tCLOSE    \t2
\t91\t[35]\tNEWTABLE \t2 1 0\t; 0
\t92\t[35]\tEXTRAARG \t0
\t93\t[35]\tNEWTABLE \t3 1 0\t; 0
\t94\t[35]\tEXTRAARG \t0
\t95\t[35]\tNEWTABLE \t4 0 0\t; 0
\t96\t[35]\tEXTRAARG \t0
\t97\t[35]\tSETFIELD \t3 13 4\t; \"c\"
\t98\t[35]\tSETFIELD \t2 12 3\t; \"b\"
\t99\t[37]\tGETFIELD \t3 2 12\t; \"b\"
\t100\t[37]\tGETFIELD \t3 3 13\t; \"c\"
\t101\t[37]\tCLOSURE  \t4 5
\t102\t[37]\tSETFIELD \t3 14 4\t; \"f1\"
\t103\t[38]\tGETFIELD \t3 2 12\t; \"b\"
\t104\t[38]\tGETFIELD \t3 3 13\t; \"c\"
\t105\t[38]\tCLOSURE  \t4 6
\t106\t[38]\tSETFIELD \t3 15 4\t; \"f2\"
\t107\t[39]\tGETTABUP \t3 0 1\t; _ENV \"assert\"
\t108\t[39]\tGETFIELD \t4 2 12\t; \"b\"
\t109\t[39]\tGETFIELD \t4 4 13\t; \"c\"
\t110\t[39]\tGETFIELD \t4 4 14\t; \"f1\"
\t111\t[39]\tLOADI    \t5 4
\t112\t[39]\tCALL     \t4 2 2\t; 1 in 1 out
\t113\t[39]\tEQI      \t4 5 1
\t114\t[39]\tJMP      \t1\t; to 116
\t115\t[39]\tLFALSESKIP\t4
\t116\t[39]\tLOADTRUE \t4
\t117\t[39]\tCALL     \t3 2 1\t; 1 in 0 out
\t118\t[39]\tRETURN   \t3 1 1k\t; 0 out
constants (16):
\t0\tS\t\"fact\"
\t1\tS\t\"assert\"
\t2\tB\tfalse
\t3\tN\tnil
\t4\tS\t\"i\"
\t5\tI\t10
\t6\tS\t\"x\"
\t7\tS\t\"y\"
\t8\tS\t\"t\"
\t9\tI\t-100
\t10\tI\t0
\t11\tS\t\"add\"
\t12\tS\t\"b\"
\t13\tS\t\"c\"
\t14\tS\t\"f1\"
\t15\tS\t\"f2\"
locals (6):
\t0\tres\t7\t18
\t1\tfact\t8\t18
\t2\ta\t29\t119
\t3\tself\t30\t119
\t4\ta\t69\t91
\t5\ta\t99\t119
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:6,10> (13 instructions)
1 param, 3 slots, 2 upvalues, 1 local, 0 constants, 0 functions
\t1\t[7]\tEQI      \t0 0 0
\t2\t[7]\tJMP      \t3\t; to 6
\t3\t[7]\tGETUPVAL \t1 0\t; res
\t4\t[7]\tRETURN1  \t1
\t5\t[7]\tJMP      \t7\t; to 13
\t6\t[8]\tGETUPVAL \t1 1\t; fact
\t7\t[8]\tADDI     \t2 0 -1
\t8\t[8]\tMMBINI   \t0 1 7 0\t; __sub
\t9\t[8]\tCALL     \t1 2 2\t; 1 in 1 out
\t10\t[8]\tMUL      \t1 0 1
\t11\t[8]\tMMBIN    \t0 1 8\t; __mul
\t12\t[8]\tRETURN1  \t1
\t13\t[10]\tRETURN0  \t
constants (0):
locals (1):
\t0\tn\t1\t14
upvalues (2):
\t0\tres\t1\t0
\t1\tfact\t1\t1

function <stdin:19,19> (5 instructions)
2 params, 3 slots, 0 upvalues, 2 locals, 1 constant, 0 functions
\t1\t[19]\tGETFIELD \t2 0 0\t; \"i\"
\t2\t[19]\tADD      \t2 1 2
\t3\t[19]\tMMBIN    \t1 2 6\t; __add
\t4\t[19]\tRETURN1  \t2
\t5\t[19]\tRETURN0  \t
constants (1):
\t0\tS\t\"i\"
locals (2):
\t0\tself\t1\t6
\t1\tx\t1\t6
upvalues (0):

function <stdin:20,20> (5 instructions)
1 param, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[20]\tGETUPVAL \t1 0\t; self
\t2\t[20]\tADD      \t1 0 1
\t3\t[20]\tMMBIN    \t0 1 6\t; __add
\t4\t[20]\tRETURN1  \t1
\t5\t[20]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t6
upvalues (1):
\t0\tself\t1\t1

function <stdin:25,25> (7 instructions)
3 params, 4 slots, 0 upvalues, 3 locals, 1 constant, 0 functions
\t1\t[25]\tGETFIELD \t3 0 0\t; \"i\"
\t2\t[25]\tADD      \t3 3 1
\t3\t[25]\tMMBIN    \t3 1 6\t; __add
\t4\t[25]\tADD      \t3 3 2
\t5\t[25]\tMMBIN    \t3 2 6\t; __add
\t6\t[25]\tRETURN1  \t3
\t7\t[25]\tRETURN0  \t
constants (1):
\t0\tS\t\"i\"
locals (3):
\t0\tself\t1\t8
\t1\ta\t1\t8
\t2\tb\t1\t8
upvalues (0):

function <stdin:31,31> (7 instructions)
2 params, 3 slots, 1 upvalue, 2 locals, 3 constants, 0 functions
\t1\t[31]\tGETFIELD \t2 0 0\t; \"x\"
\t2\t[31]\tADD      \t2 2 1
\t3\t[31]\tMMBIN    \t2 1 6\t; __add
\t4\t[31]\tSETTABUP \t0 1 2k\t; a \"y\" 20
\t5\t[31]\tSETFIELD \t0 0 2\t; \"x\"
\t6\t[31]\tRETURN1  \t0
\t7\t[31]\tRETURN0  \t
constants (3):
\t0\tS\t\"x\"
\t1\tS\t\"y\"
\t2\tI\t20
locals (2):
\t0\tself\t1\t8
\t1\tx\t1\t8
upvalues (1):
\t0\ta\t1\t2

function <stdin:37,37> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[37]\tADDI     \t1 0 1
\t2\t[37]\tMMBINI   \t0 1 6 0\t; __add
\t3\t[37]\tRETURN1  \t1
\t4\t[37]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:38,38> (2 instructions)
3 params, 3 slots, 0 upvalues, 3 locals, 0 constants, 0 functions
\t1\t[38]\tSETTABLE \t0 1 2
\t2\t[38]\tRETURN0  \t
constants (0):
locals (3):
\t0\tself\t1\t3
\t1\tx\t1\t3
\t2\ty\t1\t3
upvalues (0):
",
};

/// Named vararg parameters (`...t`, `OP_GETVARG`), `select('#', ...)`, table constructors with `...` and multiple results.
///
/// From `vararg.lua`, lines 6-26.
const VARARG_NAMED: Program = Program {
    src: r"
local function f (a, ...t)
  local x = {n = select('#', ...), ...}
  assert(x.n == t.n)
  for i = 1, x.n do
    assert(a[i] == x[i] and x[i] == t[i])
  end
  return x.n
end

local function c12 (...)
  assert(arg == _G.arg)    -- no local 'arg'
  local x = {...}; x.n = #x
  local res = (x.n==2 and x[1] == 1 and x[2] == 2)
  if res then res = 55 end
  return res, 2
end

local function vararg (... t) return t end

local call = function (f, args) return f(table.unpack(args, 1, args.n)) end

",
    listing: "
main <stdin:0,0> (6 instructions)
0+ params, 4 slots, 1 upvalue, 4 locals, 0 constants, 4 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[8]\tCLOSURE  \t0 0
\t3\t[16]\tCLOSURE  \t1 1
\t4\t[18]\tCLOSURE  \t2 2
\t5\t[20]\tCLOSURE  \t3 3
\t6\t[20]\tRETURN   \t4 1 1\t; 0 out
constants (0):
locals (4):
\t0\tf\t3\t7
\t1\tc12\t4\t7
\t2\tvararg\t5\t7
\t3\tcall\t6\t7
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,8> (39 instructions)
1+ param, 9 slots, 1 upvalue, 6 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tNEWTABLE \t2 1 0\t; 0
\t3\t[2]\tEXTRAARG \t0
\t4\t[2]\tGETTABUP \t3 0 1\t; _ENV \"select\"
\t5\t[2]\tLOADK    \t4 2\t; \"#\"
\t6\t[2]\tVARARG   \t5 1 0\t; all out
\t7\t[2]\tCALL     \t3 0 2\t; all in 1 out
\t8\t[2]\tSETFIELD \t2 0 3\t; \"n\"
\t9\t[2]\tVARARG   \t3 1 0\t; all out
\t10\t[2]\tSETLIST  \t2 0 0
\t11\t[3]\tGETTABUP \t3 0 3\t; _ENV \"assert\"
\t12\t[3]\tGETFIELD \t4 2 0\t; \"n\"
\t13\t[3]\tLOADK    \t5 0\t; \"n\"
\t14\t[3]\tGETVARG  \t5 1 5
\t15\t[3]\tEQ       \t4 5 1
\t16\t[3]\tJMP      \t1\t; to 18
\t17\t[3]\tLFALSESKIP\t4
\t18\t[3]\tLOADTRUE \t4
\t19\t[3]\tCALL     \t3 2 1\t; 1 in 0 out
\t20\t[4]\tLOADI    \t3 1
\t21\t[4]\tGETFIELD \t4 2 0\t; \"n\"
\t22\t[4]\tLOADI    \t5 1
\t23\t[4]\tFORPREP  \t3 12\t; exit to 37
\t24\t[5]\tGETTABUP \t6 0 3\t; _ENV \"assert\"
\t25\t[5]\tGETTABLE \t7 0 5
\t26\t[5]\tGETTABLE \t8 2 5
\t27\t[5]\tEQ       \t7 8 0
\t28\t[5]\tJMP      \t4\t; to 33
\t29\t[5]\tGETTABLE \t7 2 5
\t30\t[5]\tGETVARG  \t8 1 5
\t31\t[5]\tEQ       \t7 8 1
\t32\t[5]\tJMP      \t1\t; to 34
\t33\t[5]\tLFALSESKIP\t7
\t34\t[5]\tLOADTRUE \t7
\t35\t[5]\tCALL     \t6 2 1\t; 1 in 0 out
\t36\t[4]\tFORLOOP  \t3 13\t; to 24
\t37\t[7]\tGETFIELD \t3 2 0\t; \"n\"
\t38\t[7]\tRETURN   \t3 2 2\t; 1 out
\t39\t[8]\tRETURN   \t3 1 2\t; 0 out
constants (4):
\t0\tS\t\"n\"
\t1\tS\t\"select\"
\t2\tS\t\"#\"
\t3\tS\t\"assert\"
locals (6):
\t0\ta\t1\t40
\t1\tt\t2\t40
\t2\tx\t11\t40
\t3\t(for state)\t23\t37
\t4\t(for state)\t23\t37
\t5\ti\t24\t36
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:10,16> (34 instructions)
0+ params, 5 slots, 1 upvalue, 3 locals, 4 constants, 0 functions
\t1\t[10]\tVARARGPREP\t0
\t2\t[11]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t3\t[11]\tGETTABUP \t2 0 1\t; _ENV \"arg\"
\t4\t[11]\tGETTABUP \t3 0 2\t; _ENV \"_G\"
\t5\t[11]\tGETFIELD \t3 3 1\t; \"arg\"
\t6\t[11]\tEQ       \t2 3 1
\t7\t[11]\tJMP      \t1\t; to 9
\t8\t[11]\tLFALSESKIP\t2
\t9\t[11]\tLOADTRUE \t2
\t10\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t11\t[12]\tNEWTABLE \t1 0 0\t; 0
\t12\t[12]\tEXTRAARG \t0
\t13\t[12]\tVARARG   \t2 0 0\t; all out
\t14\t[12]\tSETLIST  \t1 0 0
\t15\t[12]\tLEN      \t2 1
\t16\t[12]\tSETFIELD \t1 3 2\t; \"n\"
\t17\t[13]\tGETFIELD \t2 1 3\t; \"n\"
\t18\t[13]\tEQI      \t2 2 0
\t19\t[13]\tJMP      \t6\t; to 26
\t20\t[13]\tGETI     \t2 1 1
\t21\t[13]\tEQI      \t2 1 0
\t22\t[13]\tJMP      \t3\t; to 26
\t23\t[13]\tGETI     \t2 1 2
\t24\t[13]\tEQI      \t2 2 1
\t25\t[13]\tJMP      \t1\t; to 27
\t26\t[13]\tLFALSESKIP\t2
\t27\t[13]\tLOADTRUE \t2
\t28\t[14]\tTEST     \t2 0
\t29\t[14]\tJMP      \t1\t; to 31
\t30\t[14]\tLOADI    \t2 55
\t31\t[15]\tMOVE     \t3 2
\t32\t[15]\tLOADI    \t4 2
\t33\t[15]\tRETURN   \t3 3 1\t; 2 out
\t34\t[16]\tRETURN   \t3 1 1\t; 0 out
constants (4):
\t0\tS\t\"assert\"
\t1\tS\t\"arg\"
\t2\tS\t\"_G\"
\t3\tS\t\"n\"
locals (3):
\t0\t(vararg table)\t2\t35
\t1\tx\t15\t35
\t2\tres\t28\t35
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:18,18> (3 instructions)
0+ params, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[18]\tVARARGPREP\t0
\t2\t[18]\tRETURN1  \t0
\t3\t[18]\tRETURN0  \t
constants (0):
locals (1):
\t0\tt\t2\t4
upvalues (0):

function <stdin:20,20> (10 instructions)
2 params, 7 slots, 1 upvalue, 2 locals, 3 constants, 0 functions
\t1\t[20]\tMOVE     \t2 0
\t2\t[20]\tGETTABUP \t3 0 0\t; _ENV \"table\"
\t3\t[20]\tGETFIELD \t3 3 1\t; \"unpack\"
\t4\t[20]\tMOVE     \t4 1
\t5\t[20]\tLOADI    \t5 1
\t6\t[20]\tGETFIELD \t6 1 2\t; \"n\"
\t7\t[20]\tCALL     \t3 4 0\t; 3 in all out
\t8\t[20]\tTAILCALL \t2 0 0\t; -1 in
\t9\t[20]\tRETURN   \t2 0 0\t; all out
\t10\t[20]\tRETURN0  \t
constants (3):
\t0\tS\t\"table\"
\t1\tS\t\"unpack\"
\t2\tS\t\"n\"
locals (2):
\t0\tf\t1\t11
\t1\targs\t1\t11
upvalues (1):
\t0\t_ENV\t0\t0
",
};

/// Table helpers and constructors of all sizes, `pairs` loops and the length operator.
///
/// From `nextvar.lua`, lines 28-92.
const NEXTVAR_CHECK: Program = Program {
    src: r#"
local function countentries (t)
  local e = 0
  for _ in pairs(t) do e = e + 1 end
  return e
end
----------------------------------------------------------------


local function check (t, na, nh)
  if not T then return end
  local a, h = T.querytab(t)
  if a ~= na or h ~= nh then
    print(na, nh, a, h)
    assert(nil)
  end
end


local a = {}

-- make sure table has lots of space in hash part
for i=1,100 do a[i.."+"] = true end
for i=1,100 do a[i.."+"] = undef end
-- fill hash part with numeric indices testing size operator
for i=1,100 do
  a[i] = true
  assert(#a == i)
end


do   -- rehash moving elements from array to hash
  local a = {}
  for i = 1, 100 do a[i] = i end
  check(a, 128, 0)

  for i = 5, 95 do a[i] = nil end
  check(a, 128, 0)

  a[129] = 1     -- force a re-hash
  check(a, 4, 8)   -- keys larger than 4 go to the hash part

  for i = 1, 4 do assert(a[i] == i) end
  for i = 5, 95 do assert(a[i] == nil) end
  for i = 96, 100 do assert(a[i] == i) end
  assert(a[129] == 1)
end


do    -- growing hash part keeping array part
  local a = table.create(1000)
  check(a, 1000, 0)
  a.x = 10
  check(a, 1000, 1)   -- array part keeps its elements
end


do   -- "growing" length of a prebuilt table
  local N = 100
  local a = table.create(N)
  for i = 1, N do
    a[#a + 1] = true
    assert(#a == i)
  end
  check(a, N, 0)
end
"#,
    listing: "
main <stdin:0,0> (152 instructions)
0+ params, 10 slots, 1 upvalue, 34 locals, 10 constants, 2 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[5]\tCLOSURE  \t0 0
\t3\t[16]\tCLOSURE  \t1 1
\t4\t[19]\tNEWTABLE \t2 0 0\t; 0
\t5\t[19]\tEXTRAARG \t0
\t6\t[22]\tLOADI    \t3 1
\t7\t[22]\tLOADI    \t4 100
\t8\t[22]\tLOADI    \t5 1
\t9\t[22]\tFORPREP  \t3 4\t; exit to 15
\t10\t[22]\tMOVE     \t6 5
\t11\t[22]\tLOADK    \t7 0\t; \"+\"
\t12\t[22]\tCONCAT   \t6 2
\t13\t[22]\tSETTABLE \t2 6 1k\t; true
\t14\t[22]\tFORLOOP  \t3 5\t; to 10
\t15\t[23]\tLOADI    \t3 1
\t16\t[23]\tLOADI    \t4 100
\t17\t[23]\tLOADI    \t5 1
\t18\t[23]\tFORPREP  \t3 5\t; exit to 25
\t19\t[23]\tMOVE     \t6 5
\t20\t[23]\tLOADK    \t7 0\t; \"+\"
\t21\t[23]\tCONCAT   \t6 2
\t22\t[23]\tGETTABUP \t7 0 2\t; _ENV \"undef\"
\t23\t[23]\tSETTABLE \t2 6 7
\t24\t[23]\tFORLOOP  \t3 6\t; to 19
\t25\t[25]\tLOADI    \t3 1
\t26\t[25]\tLOADI    \t4 100
\t27\t[25]\tLOADI    \t5 1
\t28\t[25]\tFORPREP  \t3 8\t; exit to 38
\t29\t[26]\tSETTABLE \t2 5 1k\t; true
\t30\t[27]\tGETTABUP \t6 0 3\t; _ENV \"assert\"
\t31\t[27]\tLEN      \t7 2
\t32\t[27]\tEQ       \t7 5 1
\t33\t[27]\tJMP      \t1\t; to 35
\t34\t[27]\tLFALSESKIP\t7
\t35\t[27]\tLOADTRUE \t7
\t36\t[27]\tCALL     \t6 2 1\t; 1 in 0 out
\t37\t[25]\tFORLOOP  \t3 9\t; to 29
\t38\t[32]\tNEWTABLE \t3 0 0\t; 0
\t39\t[32]\tEXTRAARG \t0
\t40\t[33]\tLOADI    \t4 1
\t41\t[33]\tLOADI    \t5 100
\t42\t[33]\tLOADI    \t6 1
\t43\t[33]\tFORPREP  \t4 1\t; exit to 46
\t44\t[33]\tSETTABLE \t3 6 6
\t45\t[33]\tFORLOOP  \t4 2\t; to 44
\t46\t[34]\tMOVE     \t4 1
\t47\t[34]\tMOVE     \t5 3
\t48\t[34]\tLOADI    \t6 128
\t49\t[34]\tLOADI    \t7 0
\t50\t[34]\tCALL     \t4 4 1\t; 3 in 0 out
\t51\t[36]\tLOADI    \t4 5
\t52\t[36]\tLOADI    \t5 95
\t53\t[36]\tLOADI    \t6 1
\t54\t[36]\tFORPREP  \t4 1\t; exit to 57
\t55\t[36]\tSETTABLE \t3 6 4k\t; nil
\t56\t[36]\tFORLOOP  \t4 2\t; to 55
\t57\t[37]\tMOVE     \t4 1
\t58\t[37]\tMOVE     \t5 3
\t59\t[37]\tLOADI    \t6 128
\t60\t[37]\tLOADI    \t7 0
\t61\t[37]\tCALL     \t4 4 1\t; 3 in 0 out
\t62\t[39]\tSETI     \t3 129 5k\t; 1
\t63\t[40]\tMOVE     \t4 1
\t64\t[40]\tMOVE     \t5 3
\t65\t[40]\tLOADI    \t6 4
\t66\t[40]\tLOADI    \t7 8
\t67\t[40]\tCALL     \t4 4 1\t; 3 in 0 out
\t68\t[42]\tLOADI    \t4 1
\t69\t[42]\tLOADI    \t5 4
\t70\t[42]\tLOADI    \t6 1
\t71\t[42]\tFORPREP  \t4 7\t; exit to 80
\t72\t[42]\tGETTABUP \t7 0 3\t; _ENV \"assert\"
\t73\t[42]\tGETTABLE \t8 3 6
\t74\t[42]\tEQ       \t8 6 1
\t75\t[42]\tJMP      \t1\t; to 77
\t76\t[42]\tLFALSESKIP\t8
\t77\t[42]\tLOADTRUE \t8
\t78\t[42]\tCALL     \t7 2 1\t; 1 in 0 out
\t79\t[42]\tFORLOOP  \t4 8\t; to 72
\t80\t[43]\tLOADI    \t4 5
\t81\t[43]\tLOADI    \t5 95
\t82\t[43]\tLOADI    \t6 1
\t83\t[43]\tFORPREP  \t4 7\t; exit to 92
\t84\t[43]\tGETTABUP \t7 0 3\t; _ENV \"assert\"
\t85\t[43]\tGETTABLE \t8 3 6
\t86\t[43]\tEQK      \t8 4 1\t; nil
\t87\t[43]\tJMP      \t1\t; to 89
\t88\t[43]\tLFALSESKIP\t8
\t89\t[43]\tLOADTRUE \t8
\t90\t[43]\tCALL     \t7 2 1\t; 1 in 0 out
\t91\t[43]\tFORLOOP  \t4 8\t; to 84
\t92\t[44]\tLOADI    \t4 96
\t93\t[44]\tLOADI    \t5 100
\t94\t[44]\tLOADI    \t6 1
\t95\t[44]\tFORPREP  \t4 7\t; exit to 104
\t96\t[44]\tGETTABUP \t7 0 3\t; _ENV \"assert\"
\t97\t[44]\tGETTABLE \t8 3 6
\t98\t[44]\tEQ       \t8 6 1
\t99\t[44]\tJMP      \t1\t; to 101
\t100\t[44]\tLFALSESKIP\t8
\t101\t[44]\tLOADTRUE \t8
\t102\t[44]\tCALL     \t7 2 1\t; 1 in 0 out
\t103\t[44]\tFORLOOP  \t4 8\t; to 96
\t104\t[45]\tGETTABUP \t4 0 3\t; _ENV \"assert\"
\t105\t[45]\tGETI     \t5 3 129
\t106\t[45]\tEQI      \t5 1 1
\t107\t[45]\tJMP      \t1\t; to 109
\t108\t[45]\tLFALSESKIP\t5
\t109\t[45]\tLOADTRUE \t5
\t110\t[45]\tCALL     \t4 2 1\t; 1 in 0 out
\t111\t[50]\tGETTABUP \t3 0 6\t; _ENV \"table\"
\t112\t[50]\tGETFIELD \t3 3 7\t; \"create\"
\t113\t[50]\tLOADI    \t4 1000
\t114\t[50]\tCALL     \t3 2 2\t; 1 in 1 out
\t115\t[51]\tMOVE     \t4 1
\t116\t[51]\tMOVE     \t5 3
\t117\t[51]\tLOADI    \t6 1000
\t118\t[51]\tLOADI    \t7 0
\t119\t[51]\tCALL     \t4 4 1\t; 3 in 0 out
\t120\t[52]\tSETFIELD \t3 8 9k\t; \"x\" 10
\t121\t[53]\tMOVE     \t4 1
\t122\t[53]\tMOVE     \t5 3
\t123\t[53]\tLOADI    \t6 1000
\t124\t[53]\tLOADI    \t7 1
\t125\t[53]\tCALL     \t4 4 1\t; 3 in 0 out
\t126\t[58]\tLOADI    \t3 100
\t127\t[59]\tGETTABUP \t4 0 6\t; _ENV \"table\"
\t128\t[59]\tGETFIELD \t4 4 7\t; \"create\"
\t129\t[59]\tMOVE     \t5 3
\t130\t[59]\tCALL     \t4 2 2\t; 1 in 1 out
\t131\t[60]\tLOADI    \t5 1
\t132\t[60]\tMOVE     \t6 3
\t133\t[60]\tLOADI    \t7 1
\t134\t[60]\tFORPREP  \t5 11\t; exit to 147
\t135\t[61]\tLEN      \t8 4
\t136\t[61]\tADDI     \t8 8 1
\t137\t[61]\tMMBINI   \t8 1 6 0\t; __add
\t138\t[61]\tSETTABLE \t4 8 1k\t; true
\t139\t[62]\tGETTABUP \t8 0 3\t; _ENV \"assert\"
\t140\t[62]\tLEN      \t9 4
\t141\t[62]\tEQ       \t9 7 1
\t142\t[62]\tJMP      \t1\t; to 144
\t143\t[62]\tLFALSESKIP\t9
\t144\t[62]\tLOADTRUE \t9
\t145\t[62]\tCALL     \t8 2 1\t; 1 in 0 out
\t146\t[60]\tFORLOOP  \t5 12\t; to 135
\t147\t[64]\tMOVE     \t5 1
\t148\t[64]\tMOVE     \t6 4
\t149\t[64]\tMOVE     \t7 3
\t150\t[64]\tLOADI    \t8 0
\t151\t[64]\tCALL     \t5 4 1\t; 3 in 0 out
\t152\t[65]\tRETURN   \t3 1 1\t; 0 out
constants (10):
\t0\tS\t\"+\"
\t1\tB\ttrue
\t2\tS\t\"undef\"
\t3\tS\t\"assert\"
\t4\tN\tnil
\t5\tI\t1
\t6\tS\t\"table\"
\t7\tS\t\"create\"
\t8\tS\t\"x\"
\t9\tI\t10
locals (34):
\t0\tcountentries\t3\t153
\t1\tcheck\t4\t153
\t2\ta\t6\t153
\t3\t(for state)\t9\t15
\t4\t(for state)\t9\t15
\t5\ti\t10\t14
\t6\t(for state)\t18\t25
\t7\t(for state)\t18\t25
\t8\ti\t19\t24
\t9\t(for state)\t28\t38
\t10\t(for state)\t28\t38
\t11\ti\t29\t37
\t12\ta\t40\t111
\t13\t(for state)\t43\t46
\t14\t(for state)\t43\t46
\t15\ti\t44\t45
\t16\t(for state)\t54\t57
\t17\t(for state)\t54\t57
\t18\ti\t55\t56
\t19\t(for state)\t71\t80
\t20\t(for state)\t71\t80
\t21\ti\t72\t79
\t22\t(for state)\t83\t92
\t23\t(for state)\t83\t92
\t24\ti\t84\t91
\t25\t(for state)\t95\t104
\t26\t(for state)\t95\t104
\t27\ti\t96\t103
\t28\ta\t115\t126
\t29\tN\t127\t152
\t30\ta\t131\t152
\t31\t(for state)\t134\t147
\t32\t(for state)\t134\t147
\t33\ti\t135\t146
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:1,5> (12 instructions)
1 param, 8 slots, 1 upvalue, 6 locals, 1 constant, 0 functions
\t1\t[2]\tLOADI    \t1 0
\t2\t[3]\tGETTABUP \t2 0 0\t; _ENV \"pairs\"
\t3\t[3]\tMOVE     \t3 0
\t4\t[3]\tCALL     \t2 2 5\t; 1 in 4 out
\t5\t[3]\tTFORPREP \t2 2\t; to 8
\t6\t[3]\tADDI     \t1 1 1
\t7\t[3]\tMMBINI   \t1 1 6 0\t; __add
\t8\t[3]\tTFORCALL \t2 1
\t9\t[3]\tTFORLOOP \t2 4\t; to 6
\t10\t[3]\tCLOSE    \t2
\t11\t[4]\tRETURN   \t1 2 0k\t; 1 out
\t12\t[5]\tRETURN   \t2 1 0k\t; 0 out
constants (1):
\t0\tS\t\"pairs\"
locals (6):
\t0\tt\t1\t13
\t1\te\t2\t13
\t2\t(for state)\t5\t11
\t3\t(for state)\t5\t11
\t4\t(for state)\t5\t11
\t5\t_\t6\t8
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:9,16> (22 instructions)
3 params, 10 slots, 1 upvalue, 5 locals, 4 constants, 0 functions
\t1\t[10]\tGETTABUP \t3 0 0\t; _ENV \"T\"
\t2\t[10]\tTEST     \t3 1
\t3\t[10]\tJMP      \t1\t; to 5
\t4\t[10]\tRETURN0  \t
\t5\t[11]\tGETTABUP \t3 0 0\t; _ENV \"T\"
\t6\t[11]\tGETFIELD \t3 3 1\t; \"querytab\"
\t7\t[11]\tMOVE     \t4 0
\t8\t[11]\tCALL     \t3 2 3\t; 1 in 2 out
\t9\t[12]\tEQ       \t3 1 0
\t10\t[12]\tJMP      \t2\t; to 13
\t11\t[12]\tEQ       \t4 2 1
\t12\t[12]\tJMP      \t9\t; to 22
\t13\t[13]\tGETTABUP \t5 0 2\t; _ENV \"print\"
\t14\t[13]\tMOVE     \t6 1
\t15\t[13]\tMOVE     \t7 2
\t16\t[13]\tMOVE     \t8 3
\t17\t[13]\tMOVE     \t9 4
\t18\t[13]\tCALL     \t5 5 1\t; 4 in 0 out
\t19\t[14]\tGETTABUP \t5 0 3\t; _ENV \"assert\"
\t20\t[14]\tLOADNIL  \t6 0\t; 1 out
\t21\t[14]\tCALL     \t5 2 1\t; 1 in 0 out
\t22\t[16]\tRETURN0  \t
constants (4):
\t0\tS\t\"T\"
\t1\tS\t\"querytab\"
\t2\tS\t\"print\"
\t3\tS\t\"assert\"
locals (5):
\t0\tt\t1\t23
\t1\tna\t1\t23
\t2\tnh\t1\t23
\t3\ta\t9\t23
\t4\th\t9\t23
upvalues (1):
\t0\t_ENV\t0\t0
",
};

/// To-be-closed variables in a coroutine: `<close>` locals in nested blocks (`OP_TBC`, `OP_CLOSE`).
///
/// From `locals.lua`, lines 1031-1052.
const LOCALS_TBC: Program = Program {
    src: r"
do
  -- an error in a wrapped coroutine closes variables
  local x = false
  local y = false
  local co = coroutine.wrap(function ()
    local xv <close> = func2close(function () x = true end)
    do
      local yv <close> = func2close(function () y = true end)
      coroutine.yield(100)   -- yield doesn't close variable
    end
    coroutine.yield(200)   -- yield doesn't close variable
    error(23)              -- error does
  end)

  local b = co()
  assert(b == 100 and not x and not y)
  b = co()
  assert(b == 200 and not x and y)
  local a, b = pcall(co)
  assert(not a and b == 23 and x and y)
end

",
    listing: "
main <stdin:0,0> (49 instructions)
0+ params, 8 slots, 1 upvalue, 6 locals, 5 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[3]\tLOADFALSE\t0
\t3\t[4]\tLOADFALSE\t1
\t4\t[5]\tGETTABUP \t2 0 0\t; _ENV \"coroutine\"
\t5\t[5]\tGETFIELD \t2 2 1\t; \"wrap\"
\t6\t[13]\tCLOSURE  \t3 0
\t7\t[5]\tCALL     \t2 2 2\t; 1 in 1 out
\t8\t[15]\tMOVE     \t3 2
\t9\t[15]\tCALL     \t3 1 2\t; 0 in 1 out
\t10\t[16]\tGETTABUP \t4 0 2\t; _ENV \"assert\"
\t11\t[16]\tEQI      \t3 100 0
\t12\t[16]\tJMP      \t4\t; to 17
\t13\t[16]\tTEST     \t0 1
\t14\t[16]\tJMP      \t2\t; to 17
\t15\t[16]\tNOT      \t5 1
\t16\t[16]\tJMP      \t2\t; to 19
\t17\t[16]\tLFALSESKIP\t5
\t18\t[16]\tLOADTRUE \t5
\t19\t[16]\tCALL     \t4 2 1\t; 1 in 0 out
\t20\t[17]\tMOVE     \t4 2
\t21\t[17]\tCALL     \t4 1 2\t; 0 in 1 out
\t22\t[17]\tMOVE     \t3 4
\t23\t[18]\tGETTABUP \t4 0 2\t; _ENV \"assert\"
\t24\t[18]\tEQK      \t3 3 0\t; 200
\t25\t[18]\tJMP      \t4\t; to 30
\t26\t[18]\tTEST     \t0 1
\t27\t[18]\tJMP      \t2\t; to 30
\t28\t[18]\tMOVE     \t5 1
\t29\t[18]\tJMP      \t2\t; to 32
\t30\t[18]\tLFALSESKIP\t5
\t31\t[18]\tLOADTRUE \t5
\t32\t[18]\tCALL     \t4 2 1\t; 1 in 0 out
\t33\t[19]\tGETTABUP \t4 0 4\t; _ENV \"pcall\"
\t34\t[19]\tMOVE     \t5 2
\t35\t[19]\tCALL     \t4 2 3\t; 1 in 2 out
\t36\t[20]\tGETTABUP \t6 0 2\t; _ENV \"assert\"
\t37\t[20]\tTEST     \t4 1
\t38\t[20]\tJMP      \t6\t; to 45
\t39\t[20]\tEQI      \t5 23 0
\t40\t[20]\tJMP      \t4\t; to 45
\t41\t[20]\tTESTSET  \t7 0 0
\t42\t[20]\tJMP      \t4\t; to 47
\t43\t[20]\tMOVE     \t7 1
\t44\t[20]\tJMP      \t2\t; to 47
\t45\t[20]\tLFALSESKIP\t7
\t46\t[20]\tLOADTRUE \t7
\t47\t[20]\tCALL     \t6 2 1\t; 1 in 0 out
\t48\t[20]\tCLOSE    \t0
\t49\t[21]\tRETURN   \t0 1 1k\t; 0 out
constants (5):
\t0\tS\t\"coroutine\"
\t1\tS\t\"wrap\"
\t2\tS\t\"assert\"
\t3\tI\t200
\t4\tS\t\"pcall\"
locals (6):
\t0\tx\t3\t49
\t1\ty\t4\t49
\t2\tco\t8\t49
\t3\tb\t10\t49
\t4\ta\t36\t49
\t5\tb\t36\t49
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:5,13> (21 instructions)
0 params, 4 slots, 3 upvalues, 2 locals, 4 constants, 2 functions
\t1\t[6]\tGETTABUP \t0 0 0\t; _ENV \"func2close\"
\t2\t[6]\tCLOSURE  \t1 0
\t3\t[6]\tCALL     \t0 2 2\t; 1 in 1 out
\t4\t[6]\tTBC      \t0
\t5\t[8]\tGETTABUP \t1 0 0\t; _ENV \"func2close\"
\t6\t[8]\tCLOSURE  \t2 1
\t7\t[8]\tCALL     \t1 2 2\t; 1 in 1 out
\t8\t[8]\tTBC      \t1
\t9\t[9]\tGETTABUP \t2 0 1\t; _ENV \"coroutine\"
\t10\t[9]\tGETFIELD \t2 2 2\t; \"yield\"
\t11\t[9]\tLOADI    \t3 100
\t12\t[9]\tCALL     \t2 2 1\t; 1 in 0 out
\t13\t[9]\tCLOSE    \t1
\t14\t[11]\tGETTABUP \t1 0 1\t; _ENV \"coroutine\"
\t15\t[11]\tGETFIELD \t1 1 2\t; \"yield\"
\t16\t[11]\tLOADI    \t2 200
\t17\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t18\t[12]\tGETTABUP \t1 0 3\t; _ENV \"error\"
\t19\t[12]\tLOADI    \t2 23
\t20\t[12]\tCALL     \t1 2 1\t; 1 in 0 out
\t21\t[13]\tRETURN   \t1 1 0k\t; 0 out
constants (4):
\t0\tS\t\"func2close\"
\t1\tS\t\"coroutine\"
\t2\tS\t\"yield\"
\t3\tS\t\"error\"
locals (2):
\t0\txv\t4\t22
\t1\tyv\t8\t14
upvalues (3):
\t0\t_ENV\t0\t0
\t1\tx\t1\t0
\t2\ty\t1\t1

function <stdin:6,6> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[6]\tLOADTRUE \t0
\t2\t[6]\tSETUPVAL \t0 0\t; x
\t3\t[6]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\tx\t0\t1

function <stdin:8,8> (3 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 0 constants, 0 functions
\t1\t[8]\tLOADTRUE \t0
\t2\t[8]\tSETUPVAL \t0 0\t; y
\t3\t[8]\tRETURN0  \t
constants (0):
locals (0):
upvalues (1):
\t0\ty\t0\t2
",
};

/// `goto` around a to-be-closed variable, under `global *`: labels before and after the `<close>` local, and backward jumps.
///
/// From `goto.lua`, lines 262-289.
const GOTO_TBC: Program = Program {
    src: r#"
do   -- test goto's around to-be-closed variable

  global *

  -- set 'var' and return an object that will reset 'var' when
  -- it goes out of scope
  local function newobj (var)
    _ENV[var] = true
    return setmetatable({}, {__close = function ()
      _ENV[var] = nil
    end})
  end

  goto L1

  ::L4:: assert(not varX); goto L5   -- varX dead here

  ::L1::
  local varX <close> = newobj("X")
  assert(varX); goto L2   -- varX alive here

  ::L3::
  assert(varX); goto L4   -- varX alive here

  ::L2:: assert(varX); goto L3  -- varX alive here

  ::L5::   -- return
end
"#,
    listing: "
main <stdin:0,0> (31 instructions)
0+ params, 4 slots, 1 upvalue, 2 locals, 3 constants, 1 function
\t1\t[1]\tVARARGPREP\t0
\t2\t[12]\tCLOSURE  \t0 0
\t3\t[14]\tJMP      \t7\t; to 11
\t4\t[14]\tCLOSE    \t0
\t5\t[16]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t6\t[16]\tGETTABUP \t2 0 1\t; _ENV \"varX\"
\t7\t[16]\tNOT      \t2 2
\t8\t[16]\tCALL     \t1 2 1\t; 1 in 0 out
\t9\t[16]\tCLOSE    \t0
\t10\t[16]\tJMP      \t19\t; to 30
\t11\t[19]\tMOVE     \t1 0
\t12\t[19]\tLOADK    \t2 2\t; \"X\"
\t13\t[19]\tCALL     \t1 2 2\t; 1 in 1 out
\t14\t[19]\tTBC      \t1
\t15\t[20]\tGETTABUP \t2 0 0\t; _ENV \"assert\"
\t16\t[20]\tMOVE     \t3 1
\t17\t[20]\tCALL     \t2 2 1\t; 1 in 0 out
\t18\t[20]\tJMP      \t6\t; to 25
\t19\t[20]\tCLOSE    \t0
\t20\t[23]\tGETTABUP \t2 0 0\t; _ENV \"assert\"
\t21\t[23]\tMOVE     \t3 1
\t22\t[23]\tCALL     \t2 2 1\t; 1 in 0 out
\t23\t[23]\tCLOSE    \t1
\t24\t[23]\tJMP      \t-20\t; to 5
\t25\t[25]\tGETTABUP \t2 0 0\t; _ENV \"assert\"
\t26\t[25]\tMOVE     \t3 1
\t27\t[25]\tCALL     \t2 2 1\t; 1 in 0 out
\t28\t[25]\tJMP      \t-9\t; to 20
\t29\t[25]\tCLOSE    \t0
\t30\t[27]\tCLOSE    \t0
\t31\t[28]\tRETURN   \t0 1 1k\t; 0 out
constants (3):
\t0\tS\t\"assert\"
\t1\tS\t\"varX\"
\t2\tS\t\"X\"
locals (2):
\t0\tnewobj\t3\t31
\t1\tvarX\t14\t31
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:7,12> (12 instructions)
1 param, 5 slots, 1 upvalue, 1 local, 3 constants, 1 function
\t1\t[8]\tGETUPVAL \t1 0\t; _ENV
\t2\t[8]\tSETTABLE \t1 0 0k\t; true
\t3\t[9]\tGETTABUP \t1 0 1\t; _ENV \"setmetatable\"
\t4\t[9]\tNEWTABLE \t2 0 0\t; 0
\t5\t[9]\tEXTRAARG \t0
\t6\t[9]\tNEWTABLE \t3 1 0\t; 0
\t7\t[9]\tEXTRAARG \t0
\t8\t[11]\tCLOSURE  \t4 0
\t9\t[11]\tSETFIELD \t3 2 4\t; \"__close\"
\t10\t[9]\tTAILCALL \t1 3 0k\t; 2 in
\t11\t[11]\tRETURN   \t1 0 0k\t; all out
\t12\t[12]\tRETURN   \t1 1 0k\t; 0 out
constants (3):
\t0\tB\ttrue
\t1\tS\t\"setmetatable\"
\t2\tS\t\"__close\"
locals (1):
\t0\tvar\t1\t13
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:9,11> (4 instructions)
0 params, 2 slots, 2 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[10]\tGETUPVAL \t1 1\t; var
\t2\t[10]\tGETUPVAL \t0 0\t; _ENV
\t3\t[10]\tSETTABLE \t0 1 0k\t; nil
\t4\t[11]\tRETURN0  \t
constants (1):
\t0\tN\tnil
locals (0):
upvalues (2):
\t0\t_ENV\t0\t0
\t1\tvar\t1\t0
",
};

/// Bitwise operators on registers, integer and float constants, and strings.
///
/// From `bitwise.lua`, lines 8-31.
const BITWISE_OPS: Program = Program {
    src: r#"
local numbits = string.packsize('j') * 8

assert(~0 == -1)

assert((1 << (numbits - 1)) == math.mininteger)

-- basic tests for bitwise operators;
-- use variables to avoid constant folding
local a, b, c, d
a = 0xFFFFFFFFFFFFFFFF
assert(a == -1 and a & -1 == a and a & 35 == 35)
a = 0xF0F0F0F0F0F0F0F0
assert(a | -1 == -1)
assert(a ~ a == 0 and a ~ 0 == a and a ~ ~a == -1)
assert(a >> 4 == ~a)
a = 0xF0; b = 0xCC; c = 0xAA; d = 0xFD
assert(a | b ~ c & d == 0xF4)

a = 0xF0.0; b = 0xCC.0; c = "0xAA.0"; d = "0xFD.0"
assert(a | b ~ c & d == 0xF4)

a = 0xF0000000; b = 0xCC000000;
c = 0xAA000000; d = 0xFD000000
assert(a | b ~ c & d == 0xF4000000)
"#,
    listing: "
main <stdin:0,0> (126 instructions)
0+ params, 8 slots, 1 upvalue, 5 locals, 19 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"string\"
\t3\t[1]\tGETFIELD \t0 0 1\t; \"packsize\"
\t4\t[1]\tLOADK    \t1 2\t; \"j\"
\t5\t[1]\tCALL     \t0 2 2\t; 1 in 1 out
\t6\t[1]\tMULK     \t0 0 3\t; 8
\t7\t[1]\tMMBINK   \t0 3 8 0\t; __mul 8
\t8\t[3]\tGETTABUP \t1 0 4\t; _ENV \"assert\"
\t9\t[3]\tLOADI    \t2 -1
\t10\t[3]\tEQI      \t2 -1 1
\t11\t[3]\tJMP      \t1\t; to 13
\t12\t[3]\tLFALSESKIP\t2
\t13\t[3]\tLOADTRUE \t2
\t14\t[3]\tCALL     \t1 2 1\t; 1 in 0 out
\t15\t[5]\tGETTABUP \t1 0 4\t; _ENV \"assert\"
\t16\t[5]\tADDI     \t2 0 -1
\t17\t[5]\tMMBINI   \t0 1 7 0\t; __sub
\t18\t[5]\tSHLI     \t2 2 1
\t19\t[5]\tMMBINI   \t2 1 16 1\t; __shl flip
\t20\t[5]\tGETTABUP \t3 0 5\t; _ENV \"math\"
\t21\t[5]\tGETFIELD \t3 3 6\t; \"mininteger\"
\t22\t[5]\tEQ       \t2 3 1
\t23\t[5]\tJMP      \t1\t; to 25
\t24\t[5]\tLFALSESKIP\t2
\t25\t[5]\tLOADTRUE \t2
\t26\t[5]\tCALL     \t1 2 1\t; 1 in 0 out
\t27\t[9]\tLOADNIL  \t1 3\t; 4 out
\t28\t[10]\tLOADI    \t1 -1
\t29\t[11]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t30\t[11]\tEQI      \t1 -1 0
\t31\t[11]\tJMP      \t8\t; to 40
\t32\t[11]\tBANDK    \t6 1 7\t; -1
\t33\t[11]\tMMBINK   \t1 7 13 0\t; __band -1
\t34\t[11]\tEQ       \t6 1 0
\t35\t[11]\tJMP      \t4\t; to 40
\t36\t[11]\tBANDK    \t6 1 8\t; 35
\t37\t[11]\tMMBINK   \t1 8 13 0\t; __band 35
\t38\t[11]\tEQI      \t6 35 1
\t39\t[11]\tJMP      \t1\t; to 41
\t40\t[11]\tLFALSESKIP\t6
\t41\t[11]\tLOADTRUE \t6
\t42\t[11]\tCALL     \t5 2 1\t; 1 in 0 out
\t43\t[12]\tLOADK    \t1 9\t; -1085102592571150096
\t44\t[13]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t45\t[13]\tBORK     \t6 1 7\t; -1
\t46\t[13]\tMMBINK   \t1 7 14 0\t; __bor -1
\t47\t[13]\tEQI      \t6 -1 1
\t48\t[13]\tJMP      \t1\t; to 50
\t49\t[13]\tLFALSESKIP\t6
\t50\t[13]\tLOADTRUE \t6
\t51\t[13]\tCALL     \t5 2 1\t; 1 in 0 out
\t52\t[14]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t53\t[14]\tBXOR     \t6 1 1
\t54\t[14]\tMMBIN    \t1 1 15\t; __bxor
\t55\t[14]\tEQI      \t6 0 0
\t56\t[14]\tJMP      \t9\t; to 66
\t57\t[14]\tBXORK    \t6 1 10\t; 0
\t58\t[14]\tMMBINK   \t1 10 15 0\t; __bxor 0
\t59\t[14]\tEQ       \t6 1 0
\t60\t[14]\tJMP      \t5\t; to 66
\t61\t[14]\tBNOT     \t6 1
\t62\t[14]\tBXOR     \t6 1 6
\t63\t[14]\tMMBIN    \t1 6 15\t; __bxor
\t64\t[14]\tEQI      \t6 -1 1
\t65\t[14]\tJMP      \t1\t; to 67
\t66\t[14]\tLFALSESKIP\t6
\t67\t[14]\tLOADTRUE \t6
\t68\t[14]\tCALL     \t5 2 1\t; 1 in 0 out
\t69\t[15]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t70\t[15]\tSHRI     \t6 1 4
\t71\t[15]\tMMBINI   \t1 4 17 0\t; __shr
\t72\t[15]\tBNOT     \t7 1
\t73\t[15]\tEQ       \t6 7 1
\t74\t[15]\tJMP      \t1\t; to 76
\t75\t[15]\tLFALSESKIP\t6
\t76\t[15]\tLOADTRUE \t6
\t77\t[15]\tCALL     \t5 2 1\t; 1 in 0 out
\t78\t[16]\tLOADI    \t1 240
\t79\t[16]\tLOADI    \t2 204
\t80\t[16]\tLOADI    \t3 170
\t81\t[16]\tLOADI    \t4 253
\t82\t[17]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t83\t[17]\tBAND     \t6 3 4
\t84\t[17]\tMMBIN    \t3 4 13\t; __band
\t85\t[17]\tBXOR     \t6 2 6
\t86\t[17]\tMMBIN    \t2 6 15\t; __bxor
\t87\t[17]\tBOR      \t6 1 6
\t88\t[17]\tMMBIN    \t1 6 14\t; __bor
\t89\t[17]\tEQK      \t6 11 1\t; 244
\t90\t[17]\tJMP      \t1\t; to 92
\t91\t[17]\tLFALSESKIP\t6
\t92\t[17]\tLOADTRUE \t6
\t93\t[17]\tCALL     \t5 2 1\t; 1 in 0 out
\t94\t[19]\tLOADF    \t1 240
\t95\t[19]\tLOADF    \t2 204
\t96\t[19]\tLOADK    \t3 12\t; \"0xAA.0\"
\t97\t[19]\tLOADK    \t4 13\t; \"0xFD.0\"
\t98\t[20]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t99\t[20]\tBAND     \t6 3 4
\t100\t[20]\tMMBIN    \t3 4 13\t; __band
\t101\t[20]\tBXOR     \t6 2 6
\t102\t[20]\tMMBIN    \t2 6 15\t; __bxor
\t103\t[20]\tBOR      \t6 1 6
\t104\t[20]\tMMBIN    \t1 6 14\t; __bor
\t105\t[20]\tEQK      \t6 11 1\t; 244
\t106\t[20]\tJMP      \t1\t; to 108
\t107\t[20]\tLFALSESKIP\t6
\t108\t[20]\tLOADTRUE \t6
\t109\t[20]\tCALL     \t5 2 1\t; 1 in 0 out
\t110\t[22]\tLOADK    \t1 14\t; 4026531840
\t111\t[22]\tLOADK    \t2 15\t; 3422552064
\t112\t[23]\tLOADK    \t3 16\t; 2852126720
\t113\t[23]\tLOADK    \t4 17\t; 4244635648
\t114\t[24]\tGETTABUP \t5 0 4\t; _ENV \"assert\"
\t115\t[24]\tBAND     \t6 3 4
\t116\t[24]\tMMBIN    \t3 4 13\t; __band
\t117\t[24]\tBXOR     \t6 2 6
\t118\t[24]\tMMBIN    \t2 6 15\t; __bxor
\t119\t[24]\tBOR      \t6 1 6
\t120\t[24]\tMMBIN    \t1 6 14\t; __bor
\t121\t[24]\tEQK      \t6 18 1\t; 4093640704
\t122\t[24]\tJMP      \t1\t; to 124
\t123\t[24]\tLFALSESKIP\t6
\t124\t[24]\tLOADTRUE \t6
\t125\t[24]\tCALL     \t5 2 1\t; 1 in 0 out
\t126\t[24]\tRETURN   \t5 1 1\t; 0 out
constants (19):
\t0\tS\t\"string\"
\t1\tS\t\"packsize\"
\t2\tS\t\"j\"
\t3\tI\t8
\t4\tS\t\"assert\"
\t5\tS\t\"math\"
\t6\tS\t\"mininteger\"
\t7\tI\t-1
\t8\tI\t35
\t9\tI\t-1085102592571150096
\t10\tI\t0
\t11\tI\t244
\t12\tS\t\"0xAA.0\"
\t13\tS\t\"0xFD.0\"
\t14\tI\t4026531840
\t15\tI\t3422552064
\t16\tI\t2852126720
\t17\tI\t4244635648
\t18\tI\t4093640704
locals (5):
\t0\tnumbits\t8\t127
\t1\ta\t28\t127
\t2\tb\t28\t127
\t3\tc\t28\t127
\t4\td\t28\t127
upvalues (1):
\t0\t_ENV\t1\t0
",
};

/// The `bit32` emulation: shifts by registers (`OP_SHL`, `OP_SHR`) and immediates, `<=` with an immediate (`OP_LEI`).
///
/// From `bitwise.lua`, lines 150-170.
const BITWISE_SHIFTS: Program = Program {
    src: r"

function bit.btest (...)
  return bit.band(...) ~= 0
end

function bit.lshift (a, b)
  return ((a & 0xFFFFFFFF) << b) & 0xFFFFFFFF
end

function bit.rshift (a, b)
  return ((a & 0xFFFFFFFF) >> b) & 0xFFFFFFFF
end

function bit.arshift (a, b)
  a = a & 0xFFFFFFFF
  if b <= 0 or (a & 0x80000000) == 0 then
    return (a >> b) & 0xFFFFFFFF
  else
    return ((a >> b) | ~(0xFFFFFFFF >> b)) & 0xFFFFFFFF
  end
end
",
    listing: "
main <stdin:0,0> (14 instructions)
0+ params, 2 slots, 1 upvalue, 0 locals, 5 constants, 4 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"bit\"
\t3\t[4]\tCLOSURE  \t1 0
\t4\t[2]\tSETFIELD \t0 1 1\t; \"btest\"
\t5\t[6]\tGETTABUP \t0 0 0\t; _ENV \"bit\"
\t6\t[8]\tCLOSURE  \t1 1
\t7\t[6]\tSETFIELD \t0 2 1\t; \"lshift\"
\t8\t[10]\tGETTABUP \t0 0 0\t; _ENV \"bit\"
\t9\t[12]\tCLOSURE  \t1 2
\t10\t[10]\tSETFIELD \t0 3 1\t; \"rshift\"
\t11\t[14]\tGETTABUP \t0 0 0\t; _ENV \"bit\"
\t12\t[21]\tCLOSURE  \t1 3
\t13\t[14]\tSETFIELD \t0 4 1\t; \"arshift\"
\t14\t[21]\tRETURN   \t0 1 1\t; 0 out
constants (5):
\t0\tS\t\"bit\"
\t1\tS\t\"btest\"
\t2\tS\t\"lshift\"
\t3\tS\t\"rshift\"
\t4\tS\t\"arshift\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:2,4> (11 instructions)
0+ params, 3 slots, 1 upvalue, 1 local, 2 constants, 0 functions
\t1\t[2]\tVARARGPREP\t0
\t2\t[3]\tGETTABUP \t1 0 0\t; _ENV \"bit\"
\t3\t[3]\tGETFIELD \t1 1 1\t; \"band\"
\t4\t[3]\tVARARG   \t2 0 0\t; all out
\t5\t[3]\tCALL     \t1 0 2\t; all in 1 out
\t6\t[3]\tEQI      \t1 0 0
\t7\t[3]\tJMP      \t1\t; to 9
\t8\t[3]\tLFALSESKIP\t1
\t9\t[3]\tLOADTRUE \t1
\t10\t[3]\tRETURN   \t1 2 1\t; 1 out
\t11\t[4]\tRETURN   \t1 1 1\t; 0 out
constants (2):
\t0\tS\t\"bit\"
\t1\tS\t\"band\"
locals (1):
\t0\t(vararg table)\t2\t12
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:6,8> (8 instructions)
2 params, 3 slots, 0 upvalues, 2 locals, 1 constant, 0 functions
\t1\t[7]\tBANDK    \t2 0 0\t; 4294967295
\t2\t[7]\tMMBINK   \t0 0 13 0\t; __band 4294967295
\t3\t[7]\tSHL      \t2 2 1
\t4\t[7]\tMMBIN    \t2 1 16\t; __shl
\t5\t[7]\tBANDK    \t2 2 0\t; 4294967295
\t6\t[7]\tMMBINK   \t2 0 13 0\t; __band 4294967295
\t7\t[7]\tRETURN1  \t2
\t8\t[8]\tRETURN0  \t
constants (1):
\t0\tI\t4294967295
locals (2):
\t0\ta\t1\t9
\t1\tb\t1\t9
upvalues (0):

function <stdin:10,12> (8 instructions)
2 params, 3 slots, 0 upvalues, 2 locals, 1 constant, 0 functions
\t1\t[11]\tBANDK    \t2 0 0\t; 4294967295
\t2\t[11]\tMMBINK   \t0 0 13 0\t; __band 4294967295
\t3\t[11]\tSHR      \t2 2 1
\t4\t[11]\tMMBIN    \t2 1 17\t; __shr
\t5\t[11]\tBANDK    \t2 2 0\t; 4294967295
\t6\t[11]\tMMBINK   \t2 0 13 0\t; __band 4294967295
\t7\t[11]\tRETURN1  \t2
\t8\t[12]\tRETURN0  \t
constants (1):
\t0\tI\t4294967295
locals (2):
\t0\ta\t1\t9
\t1\tb\t1\t9
upvalues (0):

function <stdin:14,21> (26 instructions)
2 params, 4 slots, 0 upvalues, 2 locals, 2 constants, 0 functions
\t1\t[15]\tBANDK    \t0 0 0\t; 4294967295
\t2\t[15]\tMMBINK   \t0 0 13 0\t; __band 4294967295
\t3\t[16]\tLEI      \t1 0 1
\t4\t[16]\tJMP      \t4\t; to 9
\t5\t[16]\tBANDK    \t2 0 1\t; 2147483648
\t6\t[16]\tMMBINK   \t0 1 13 0\t; __band 2147483648
\t7\t[16]\tEQI      \t2 0 0
\t8\t[16]\tJMP      \t6\t; to 15
\t9\t[17]\tSHR      \t2 0 1
\t10\t[17]\tMMBIN    \t0 1 17\t; __shr
\t11\t[17]\tBANDK    \t2 2 0\t; 4294967295
\t12\t[17]\tMMBINK   \t2 0 13 0\t; __band 4294967295
\t13\t[17]\tRETURN1  \t2
\t14\t[17]\tJMP      \t11\t; to 26
\t15\t[19]\tSHR      \t2 0 1
\t16\t[19]\tMMBIN    \t0 1 17\t; __shr
\t17\t[19]\tLOADK    \t3 0\t; 4294967295
\t18\t[19]\tSHR      \t3 3 1
\t19\t[19]\tMMBIN    \t3 1 17\t; __shr
\t20\t[19]\tBNOT     \t3 3
\t21\t[19]\tBOR      \t2 2 3
\t22\t[19]\tMMBIN    \t2 3 14\t; __bor
\t23\t[19]\tBANDK    \t2 2 0\t; 4294967295
\t24\t[19]\tMMBINK   \t2 0 13 0\t; __band 4294967295
\t25\t[19]\tRETURN1  \t2
\t26\t[21]\tRETURN0  \t
constants (2):
\t0\tI\t4294967295
\t1\tI\t2147483648
locals (2):
\t0\ta\t1\t27
\t1\tb\t1\t27
upvalues (0):
",
};

/// Floor division (`OP_IDIV`) in four nested generic `for` loops.
///
/// From `math.lua`, lines 143-155.
const MATH_IDIV: Program = Program {
    src: r"

for _, i in pairs{-16, -15, -3, -2, -1, 0, 1, 2, 3, 15} do
  for _, j in pairs{-16, -15, -3, -2, -1, 1, 2, 3, 15} do
    for _, ti in pairs{0, 0.0} do     -- try 'i' as integer and as float
      for _, tj in pairs{0, 0.0} do   -- try 'j' as integer and as float
        local x = i + ti
        local y = j + tj
          assert(i//j == math.floor(i/j))
      end
    end
  end
end

",
    listing: "
main <stdin:0,0> (78 instructions)
0+ params, 26 slots, 1 upvalue, 22 locals, 4 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[2]\tGETTABUP \t0 0 0\t; _ENV \"pairs\"
\t3\t[2]\tNEWTABLE \t1 0 10\t; 10
\t4\t[2]\tEXTRAARG \t0
\t5\t[2]\tLOADI    \t2 -16
\t6\t[2]\tLOADI    \t3 -15
\t7\t[2]\tLOADI    \t4 -3
\t8\t[2]\tLOADI    \t5 -2
\t9\t[2]\tLOADI    \t6 -1
\t10\t[2]\tLOADI    \t7 0
\t11\t[2]\tLOADI    \t8 1
\t12\t[2]\tLOADI    \t9 2
\t13\t[2]\tLOADI    \t10 3
\t14\t[2]\tLOADI    \t11 15
\t15\t[2]\tSETLIST  \t1 10 0
\t16\t[2]\tCALL     \t0 2 5\t; 1 in 4 out
\t17\t[2]\tTFORPREP \t0 57\t; to 75
\t18\t[3]\tGETTABUP \t5 0 0\t; _ENV \"pairs\"
\t19\t[3]\tNEWTABLE \t6 0 9\t; 9
\t20\t[3]\tEXTRAARG \t0
\t21\t[3]\tLOADI    \t7 -16
\t22\t[3]\tLOADI    \t8 -15
\t23\t[3]\tLOADI    \t9 -3
\t24\t[3]\tLOADI    \t10 -2
\t25\t[3]\tLOADI    \t11 -1
\t26\t[3]\tLOADI    \t12 1
\t27\t[3]\tLOADI    \t13 2
\t28\t[3]\tLOADI    \t14 3
\t29\t[3]\tLOADI    \t15 15
\t30\t[3]\tSETLIST  \t6 9 0
\t31\t[3]\tCALL     \t5 2 5\t; 1 in 4 out
\t32\t[3]\tTFORPREP \t5 39\t; to 72
\t33\t[4]\tGETTABUP \t10 0 0\t; _ENV \"pairs\"
\t34\t[4]\tNEWTABLE \t11 0 2\t; 2
\t35\t[4]\tEXTRAARG \t0
\t36\t[4]\tLOADI    \t12 0
\t37\t[4]\tLOADF    \t13 0
\t38\t[4]\tSETLIST  \t11 2 0
\t39\t[4]\tCALL     \t10 2 5\t; 1 in 4 out
\t40\t[4]\tTFORPREP \t10 28\t; to 69
\t41\t[5]\tGETTABUP \t15 0 0\t; _ENV \"pairs\"
\t42\t[5]\tNEWTABLE \t16 0 2\t; 2
\t43\t[5]\tEXTRAARG \t0
\t44\t[5]\tLOADI    \t17 0
\t45\t[5]\tLOADF    \t18 0
\t46\t[5]\tSETLIST  \t16 2 0
\t47\t[5]\tCALL     \t15 2 5\t; 1 in 4 out
\t48\t[5]\tTFORPREP \t15 17\t; to 66
\t49\t[6]\tADD      \t20 4 14
\t50\t[6]\tMMBIN    \t4 14 6\t; __add
\t51\t[7]\tADD      \t21 9 19
\t52\t[7]\tMMBIN    \t9 19 6\t; __add
\t53\t[8]\tGETTABUP \t22 0 1\t; _ENV \"assert\"
\t54\t[8]\tIDIV     \t23 4 9
\t55\t[8]\tMMBIN    \t4 9 12\t; __idiv
\t56\t[8]\tGETTABUP \t24 0 2\t; _ENV \"math\"
\t57\t[8]\tGETFIELD \t24 24 3\t; \"floor\"
\t58\t[8]\tDIV      \t25 4 9
\t59\t[8]\tMMBIN    \t4 9 11\t; __div
\t60\t[8]\tCALL     \t24 2 2\t; 1 in 1 out
\t61\t[8]\tEQ       \t23 24 1
\t62\t[8]\tJMP      \t1\t; to 64
\t63\t[8]\tLFALSESKIP\t23
\t64\t[8]\tLOADTRUE \t23
\t65\t[8]\tCALL     \t22 2 1\t; 1 in 0 out
\t66\t[5]\tTFORCALL \t15 2
\t67\t[5]\tTFORLOOP \t15 19\t; to 49
\t68\t[9]\tCLOSE    \t15
\t69\t[4]\tTFORCALL \t10 2
\t70\t[4]\tTFORLOOP \t10 30\t; to 41
\t71\t[10]\tCLOSE    \t10
\t72\t[3]\tTFORCALL \t5 2
\t73\t[3]\tTFORLOOP \t5 41\t; to 33
\t74\t[11]\tCLOSE    \t5
\t75\t[2]\tTFORCALL \t0 2
\t76\t[2]\tTFORLOOP \t0 59\t; to 18
\t77\t[12]\tCLOSE    \t0
\t78\t[12]\tRETURN   \t0 1 1k\t; 0 out
constants (4):
\t0\tS\t\"pairs\"
\t1\tS\t\"assert\"
\t2\tS\t\"math\"
\t3\tS\t\"floor\"
locals (22):
\t0\t(for state)\t17\t78
\t1\t(for state)\t17\t78
\t2\t(for state)\t17\t78
\t3\t_\t18\t75
\t4\ti\t18\t75
\t5\t(for state)\t32\t75
\t6\t(for state)\t32\t75
\t7\t(for state)\t32\t75
\t8\t_\t33\t72
\t9\tj\t33\t72
\t10\t(for state)\t40\t72
\t11\t(for state)\t40\t72
\t12\t(for state)\t40\t72
\t13\t_\t41\t69
\t14\tti\t41\t69
\t15\t(for state)\t48\t69
\t16\t(for state)\t48\t69
\t17\t(for state)\t48\t69
\t18\t_\t49\t66
\t19\ttj\t49\t66
\t20\tx\t51\t66
\t21\ty\t53\t66
upvalues (1):
\t0\t_ENV\t1\t0
",
};

/// Constant propagation through `<const>` locals and the reuse of entries in the constant table. The `global <const> *` of the file's line 4 is kept.
///
/// From `code.lua`, lines 4, 12-57.
const CODE_CONSTANTS: Program = Program {
    src: r#"
global <const> *
-- to test constant propagation
local k0aux <const> = 0
local k0 <const> = k0aux
local k1 <const> = 1
local k3 <const> = 3
local k6 <const> = k3 + (k3 << k0)
local kFF0 <const> = 0xFF0
local k3_78 <const> = 3.78
local x, k3_78_4 <const> = 10, k3_78 / 4
assert(x == 10)

local kx <const> = "x"

local kTrue <const> = true
local kFalse <const> = false

local kNil <const> = nil

-- this code gave an error for the code checker
do
  local function f (a)
  for k,v,w in a do end
  end
end


-- testing reuse in constant table
local function checkKlist (func, list)
  local k = T.listk(func)
  assert(#k == #list)
  for i = 1, #k do
    assert(k[i] == list[i] and math.type(k[i]) == math.type(list[i]))
  end
end

local function foo ()
  local a
  a = k3;
  a = 0; a = 0.0; a = -7 + 7
  a = k3_78/4; a = k3_78_4
  a = -k3_78/4; a = k3_78/4; a = -3.78/4
  a = -3.79/4; a = 0.0; a = -0;
  a = k3; a = 3.0; a = 3; a = 3.0
end

checkKlist(foo, {3.78/4, -3.78/4, -3.79/4})
"#,
    listing: "
main <stdin:0,0> (21 instructions)
0+ params, 9 slots, 1 upvalue, 4 locals, 4 constants, 3 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[10]\tLOADI    \t0 10
\t3\t[11]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t4\t[11]\tEQI      \t0 10 1
\t5\t[11]\tJMP      \t1\t; to 7
\t6\t[11]\tLFALSESKIP\t2
\t7\t[11]\tLOADTRUE \t2
\t8\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t9\t[24]\tCLOSURE  \t1 0
\t10\t[35]\tCLOSURE  \t1 1
\t11\t[45]\tCLOSURE  \t2 2
\t12\t[47]\tMOVE     \t3 1
\t13\t[47]\tMOVE     \t4 2
\t14\t[47]\tNEWTABLE \t5 0 3\t; 3
\t15\t[47]\tEXTRAARG \t0
\t16\t[47]\tLOADK    \t6 1\t; 0.945
\t17\t[47]\tLOADK    \t7 2\t; -0.945
\t18\t[47]\tLOADK    \t8 3\t; -0.9475
\t19\t[47]\tSETLIST  \t5 3 0
\t20\t[47]\tCALL     \t3 3 1\t; 2 in 0 out
\t21\t[47]\tRETURN   \t3 1 1\t; 0 out
constants (4):
\t0\tS\t\"assert\"
\t1\tF\t0.945
\t2\tF\t-0.945
\t3\tF\t-0.9475
locals (4):
\t0\tx\t3\t22
\t1\tf\t10\t10
\t2\tcheckKlist\t11\t22
\t3\tfoo\t12\t22
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:22,24> (7 instructions)
1 param, 7 slots, 0 upvalues, 7 locals, 0 constants, 0 functions
\t1\t[23]\tMOVE     \t1 0
\t2\t[23]\tLOADNIL  \t2 2\t; 3 out
\t3\t[23]\tTFORPREP \t1 0\t; to 4
\t4\t[23]\tTFORCALL \t1 3
\t5\t[23]\tTFORLOOP \t1 2\t; to 4
\t6\t[23]\tCLOSE    \t1
\t7\t[24]\tRETURN   \t1 1 0k\t; 0 out
constants (0):
locals (7):
\t0\ta\t1\t8
\t1\t(for state)\t3\t7
\t2\t(for state)\t3\t7
\t3\t(for state)\t3\t7
\t4\tk\t4\t4
\t5\tv\t4\t4
\t6\tw\t4\t4
upvalues (0):

function <stdin:29,35> (36 instructions)
2 params, 10 slots, 1 upvalue, 6 locals, 5 constants, 0 functions
\t1\t[30]\tGETTABUP \t2 0 0\t; _ENV \"T\"
\t2\t[30]\tGETFIELD \t2 2 1\t; \"listk\"
\t3\t[30]\tMOVE     \t3 0
\t4\t[30]\tCALL     \t2 2 2\t; 1 in 1 out
\t5\t[31]\tGETTABUP \t3 0 2\t; _ENV \"assert\"
\t6\t[31]\tLEN      \t4 2
\t7\t[31]\tLEN      \t5 1
\t8\t[31]\tEQ       \t4 5 1
\t9\t[31]\tJMP      \t1\t; to 11
\t10\t[31]\tLFALSESKIP\t4
\t11\t[31]\tLOADTRUE \t4
\t12\t[31]\tCALL     \t3 2 1\t; 1 in 0 out
\t13\t[32]\tLOADI    \t3 1
\t14\t[32]\tLEN      \t4 2
\t15\t[32]\tLOADI    \t5 1
\t16\t[32]\tFORPREP  \t3 18\t; exit to 36
\t17\t[33]\tGETTABUP \t6 0 2\t; _ENV \"assert\"
\t18\t[33]\tGETTABLE \t7 2 5
\t19\t[33]\tGETTABLE \t8 1 5
\t20\t[33]\tEQ       \t7 8 0
\t21\t[33]\tJMP      \t10\t; to 32
\t22\t[33]\tGETTABUP \t7 0 3\t; _ENV \"math\"
\t23\t[33]\tGETFIELD \t7 7 4\t; \"type\"
\t24\t[33]\tGETTABLE \t8 2 5
\t25\t[33]\tCALL     \t7 2 2\t; 1 in 1 out
\t26\t[33]\tGETTABUP \t8 0 3\t; _ENV \"math\"
\t27\t[33]\tGETFIELD \t8 8 4\t; \"type\"
\t28\t[33]\tGETTABLE \t9 1 5
\t29\t[33]\tCALL     \t8 2 2\t; 1 in 1 out
\t30\t[33]\tEQ       \t7 8 1
\t31\t[33]\tJMP      \t1\t; to 33
\t32\t[33]\tLFALSESKIP\t7
\t33\t[33]\tLOADTRUE \t7
\t34\t[33]\tCALL     \t6 2 1\t; 1 in 0 out
\t35\t[32]\tFORLOOP  \t3 19\t; to 17
\t36\t[35]\tRETURN0  \t
constants (5):
\t0\tS\t\"T\"
\t1\tS\t\"listk\"
\t2\tS\t\"assert\"
\t3\tS\t\"math\"
\t4\tS\t\"type\"
locals (6):
\t0\tfunc\t1\t37
\t1\tlist\t1\t37
\t2\tk\t5\t37
\t3\t(for state)\t16\t36
\t4\t(for state)\t16\t36
\t5\ti\t17\t35
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:37,45> (18 instructions)
0 params, 2 slots, 0 upvalues, 1 local, 3 constants, 0 functions
\t1\t[38]\tLOADNIL  \t0 0\t; 1 out
\t2\t[39]\tLOADI    \t0 3
\t3\t[40]\tLOADI    \t0 0
\t4\t[40]\tLOADF    \t0 0
\t5\t[40]\tLOADI    \t0 0
\t6\t[41]\tLOADK    \t0 0\t; 0.945
\t7\t[41]\tLOADK    \t0 0\t; 0.945
\t8\t[42]\tLOADK    \t0 1\t; -0.945
\t9\t[42]\tLOADK    \t0 0\t; 0.945
\t10\t[42]\tLOADK    \t0 1\t; -0.945
\t11\t[43]\tLOADK    \t0 2\t; -0.9475
\t12\t[43]\tLOADF    \t0 0
\t13\t[43]\tLOADI    \t0 0
\t14\t[44]\tLOADI    \t0 3
\t15\t[44]\tLOADF    \t0 3
\t16\t[44]\tLOADI    \t0 3
\t17\t[44]\tLOADF    \t0 3
\t18\t[45]\tRETURN0  \t
constants (3):
\t0\tF\t0.945
\t1\tF\t-0.945
\t2\tF\t-0.9475
locals (1):
\t0\ta\t2\t19
upvalues (0):
",
};

/// Direct access to locals and constants, `not not` folding and table indexes that do or do not fit an operand.
///
/// From `code.lua`, lines 4, 12-28, 172-213.
const CODE_ACCESS: Program = Program {
    src: r#"
global <const> *
-- to test constant propagation
local k0aux <const> = 0
local k0 <const> = k0aux
local k1 <const> = 1
local k3 <const> = 3
local k6 <const> = k3 + (k3 << k0)
local kFF0 <const> = 0xFF0
local k3_78 <const> = 3.78
local x, k3_78_4 <const> = 10, k3_78 / 4
assert(x == 10)

local kx <const> = "x"

local kTrue <const> = true
local kFalse <const> = false

local kNil <const> = nil
-- concat optimization
check(function (a,b,c,d) return a..b..c..d end,
  'MOVE', 'MOVE', 'MOVE', 'MOVE', 'CONCAT', 'RETURN1')

-- not
check(function () return not not nil end, 'LOADFALSE', 'RETURN1')
check(function () return not not kFalse end, 'LOADFALSE', 'RETURN1')
check(function () return not not true end, 'LOADTRUE', 'RETURN1')
check(function () return not not k3 end, 'LOADTRUE', 'RETURN1')

-- direct access to locals
check(function ()
  local a,b,c,d
  a = b*a
  c.x, a[b] = -((a + d/b - a[b]) ^ a.x), b
end,
  'LOADNIL',
  'MUL', 'MMBIN',
  'DIV', 'MMBIN', 'ADD', 'MMBIN', 'GETTABLE', 'SUB', 'MMBIN',
  'GETFIELD', 'POW', 'MMBIN', 'UNM', 'SETTABLE', 'SETFIELD', 'RETURN0')


-- direct access to constants
check(function ()
  local a,b
  local c = kNil
  a[kx] = 3.2
  a.x = b
  a[b] = 'x'
end,
  'LOADNIL', 'SETFIELD', 'SETFIELD', 'SETTABLE', 'RETURN0')

-- "get/set table" with numeric indices
check(function (a)
  local k255 <const> = 255
  a[1] = a[100]
  a[k255] = a[256]
  a[256] = 5
end,
  'GETI', 'SETI',
  'LOADI', 'GETTABLE', 'SETI',
  'LOADI', 'SETTABLE',  'RETURN0')
"#,
    listing: "
main <stdin:0,0> (77 instructions)
0+ params, 20 slots, 1 upvalue, 1 local, 23 constants, 8 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[10]\tLOADI    \t0 10
\t3\t[11]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t4\t[11]\tEQI      \t0 10 1
\t5\t[11]\tJMP      \t1\t; to 7
\t6\t[11]\tLFALSESKIP\t2
\t7\t[11]\tLOADTRUE \t2
\t8\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t9\t[20]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t10\t[20]\tCLOSURE  \t2 0
\t11\t[21]\tLOADK    \t3 2\t; \"MOVE\"
\t12\t[21]\tLOADK    \t4 2\t; \"MOVE\"
\t13\t[21]\tLOADK    \t5 2\t; \"MOVE\"
\t14\t[21]\tLOADK    \t6 2\t; \"MOVE\"
\t15\t[21]\tLOADK    \t7 3\t; \"CONCAT\"
\t16\t[21]\tLOADK    \t8 4\t; \"RETURN1\"
\t17\t[20]\tCALL     \t1 8 1\t; 7 in 0 out
\t18\t[24]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t19\t[24]\tCLOSURE  \t2 1
\t20\t[24]\tLOADK    \t3 5\t; \"LOADFALSE\"
\t21\t[24]\tLOADK    \t4 4\t; \"RETURN1\"
\t22\t[24]\tCALL     \t1 4 1\t; 3 in 0 out
\t23\t[25]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t24\t[25]\tCLOSURE  \t2 2
\t25\t[25]\tLOADK    \t3 5\t; \"LOADFALSE\"
\t26\t[25]\tLOADK    \t4 4\t; \"RETURN1\"
\t27\t[25]\tCALL     \t1 4 1\t; 3 in 0 out
\t28\t[26]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t29\t[26]\tCLOSURE  \t2 3
\t30\t[26]\tLOADK    \t3 6\t; \"LOADTRUE\"
\t31\t[26]\tLOADK    \t4 4\t; \"RETURN1\"
\t32\t[26]\tCALL     \t1 4 1\t; 3 in 0 out
\t33\t[27]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t34\t[27]\tCLOSURE  \t2 4
\t35\t[27]\tLOADK    \t3 6\t; \"LOADTRUE\"
\t36\t[27]\tLOADK    \t4 4\t; \"RETURN1\"
\t37\t[27]\tCALL     \t1 4 1\t; 3 in 0 out
\t38\t[30]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t39\t[34]\tCLOSURE  \t2 5
\t40\t[35]\tLOADK    \t3 7\t; \"LOADNIL\"
\t41\t[36]\tLOADK    \t4 8\t; \"MUL\"
\t42\t[36]\tLOADK    \t5 9\t; \"MMBIN\"
\t43\t[37]\tLOADK    \t6 10\t; \"DIV\"
\t44\t[37]\tLOADK    \t7 9\t; \"MMBIN\"
\t45\t[37]\tLOADK    \t8 11\t; \"ADD\"
\t46\t[37]\tLOADK    \t9 9\t; \"MMBIN\"
\t47\t[37]\tLOADK    \t10 12\t; \"GETTABLE\"
\t48\t[37]\tLOADK    \t11 13\t; \"SUB\"
\t49\t[37]\tLOADK    \t12 9\t; \"MMBIN\"
\t50\t[38]\tLOADK    \t13 14\t; \"GETFIELD\"
\t51\t[38]\tLOADK    \t14 15\t; \"POW\"
\t52\t[38]\tLOADK    \t15 9\t; \"MMBIN\"
\t53\t[38]\tLOADK    \t16 16\t; \"UNM\"
\t54\t[38]\tLOADK    \t17 17\t; \"SETTABLE\"
\t55\t[38]\tLOADK    \t18 18\t; \"SETFIELD\"
\t56\t[38]\tLOADK    \t19 19\t; \"RETURN0\"
\t57\t[30]\tCALL     \t1 19 1\t; 18 in 0 out
\t58\t[42]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t59\t[48]\tCLOSURE  \t2 6
\t60\t[49]\tLOADK    \t3 7\t; \"LOADNIL\"
\t61\t[49]\tLOADK    \t4 18\t; \"SETFIELD\"
\t62\t[49]\tLOADK    \t5 18\t; \"SETFIELD\"
\t63\t[49]\tLOADK    \t6 17\t; \"SETTABLE\"
\t64\t[49]\tLOADK    \t7 19\t; \"RETURN0\"
\t65\t[42]\tCALL     \t1 7 1\t; 6 in 0 out
\t66\t[52]\tGETTABUP \t1 0 1\t; _ENV \"check\"
\t67\t[57]\tCLOSURE  \t2 7
\t68\t[58]\tLOADK    \t3 20\t; \"GETI\"
\t69\t[58]\tLOADK    \t4 21\t; \"SETI\"
\t70\t[59]\tLOADK    \t5 22\t; \"LOADI\"
\t71\t[59]\tLOADK    \t6 12\t; \"GETTABLE\"
\t72\t[59]\tLOADK    \t7 21\t; \"SETI\"
\t73\t[60]\tLOADK    \t8 22\t; \"LOADI\"
\t74\t[60]\tLOADK    \t9 17\t; \"SETTABLE\"
\t75\t[60]\tLOADK    \t10 19\t; \"RETURN0\"
\t76\t[52]\tCALL     \t1 10 1\t; 9 in 0 out
\t77\t[60]\tRETURN   \t1 1 1\t; 0 out
constants (23):
\t0\tS\t\"assert\"
\t1\tS\t\"check\"
\t2\tS\t\"MOVE\"
\t3\tS\t\"CONCAT\"
\t4\tS\t\"RETURN1\"
\t5\tS\t\"LOADFALSE\"
\t6\tS\t\"LOADTRUE\"
\t7\tS\t\"LOADNIL\"
\t8\tS\t\"MUL\"
\t9\tS\t\"MMBIN\"
\t10\tS\t\"DIV\"
\t11\tS\t\"ADD\"
\t12\tS\t\"GETTABLE\"
\t13\tS\t\"SUB\"
\t14\tS\t\"GETFIELD\"
\t15\tS\t\"POW\"
\t16\tS\t\"UNM\"
\t17\tS\t\"SETTABLE\"
\t18\tS\t\"SETFIELD\"
\t19\tS\t\"RETURN0\"
\t20\tS\t\"GETI\"
\t21\tS\t\"SETI\"
\t22\tS\t\"LOADI\"
locals (1):
\t0\tx\t3\t78
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:20,20> (7 instructions)
4 params, 8 slots, 0 upvalues, 4 locals, 0 constants, 0 functions
\t1\t[20]\tMOVE     \t4 0
\t2\t[20]\tMOVE     \t5 1
\t3\t[20]\tMOVE     \t6 2
\t4\t[20]\tMOVE     \t7 3
\t5\t[20]\tCONCAT   \t4 4
\t6\t[20]\tRETURN1  \t4
\t7\t[20]\tRETURN0  \t
constants (0):
locals (4):
\t0\ta\t1\t8
\t1\tb\t1\t8
\t2\tc\t1\t8
\t3\td\t1\t8
upvalues (0):

function <stdin:24,24> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[24]\tLOADFALSE\t0
\t2\t[24]\tRETURN1  \t0
\t3\t[24]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:25,25> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[25]\tLOADFALSE\t0
\t2\t[25]\tRETURN1  \t0
\t3\t[25]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:26,26> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[26]\tLOADTRUE \t0
\t2\t[26]\tRETURN1  \t0
\t3\t[26]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:27,27> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[27]\tLOADTRUE \t0
\t2\t[27]\tRETURN1  \t0
\t3\t[27]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:30,34> (17 instructions)
0 params, 6 slots, 0 upvalues, 4 locals, 1 constant, 0 functions
\t1\t[31]\tLOADNIL  \t0 3\t; 4 out
\t2\t[32]\tMUL      \t0 1 0
\t3\t[32]\tMMBIN    \t1 0 8\t; __mul
\t4\t[33]\tDIV      \t4 3 1
\t5\t[33]\tMMBIN    \t3 1 11\t; __div
\t6\t[33]\tADD      \t4 0 4
\t7\t[33]\tMMBIN    \t0 4 6\t; __add
\t8\t[33]\tGETTABLE \t5 0 1
\t9\t[33]\tSUB      \t4 4 5
\t10\t[33]\tMMBIN    \t4 5 7\t; __sub
\t11\t[33]\tGETFIELD \t5 0 0\t; \"x\"
\t12\t[33]\tPOW      \t4 4 5
\t13\t[33]\tMMBIN    \t4 5 10\t; __pow
\t14\t[33]\tUNM      \t4 4
\t15\t[33]\tSETTABLE \t0 1 1
\t16\t[33]\tSETFIELD \t2 0 4\t; \"x\"
\t17\t[34]\tRETURN0  \t
constants (1):
\t0\tS\t\"x\"
locals (4):
\t0\ta\t2\t18
\t1\tb\t2\t18
\t2\tc\t2\t18
\t3\td\t2\t18
upvalues (0):

function <stdin:42,48> (5 instructions)
0 params, 3 slots, 0 upvalues, 3 locals, 2 constants, 0 functions
\t1\t[43]\tLOADNIL  \t0 2\t; 3 out
\t2\t[45]\tSETFIELD \t0 0 1k\t; \"x\" 3.2
\t3\t[46]\tSETFIELD \t0 0 1\t; \"x\"
\t4\t[47]\tSETTABLE \t0 1 0k\t; \"x\"
\t5\t[48]\tRETURN0  \t
constants (2):
\t0\tS\t\"x\"
\t1\tF\t3.2
locals (3):
\t0\ta\t2\t6
\t1\tb\t2\t6
\t2\tc\t2\t6
upvalues (0):

function <stdin:52,57> (8 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[54]\tGETI     \t1 0 100
\t2\t[54]\tSETI     \t0 1 1
\t3\t[55]\tLOADI    \t1 256
\t4\t[55]\tGETTABLE \t1 0 1
\t5\t[55]\tSETI     \t0 255 1
\t6\t[56]\tLOADI    \t1 256
\t7\t[56]\tSETTABLE \t0 1 0k\t; 5
\t8\t[57]\tRETURN0  \t
constants (1):
\t0\tI\t5
locals (1):
\t0\ta\t1\t9
upvalues (0):
",
};

/// Comparisons with immediate and constant operands (`OP_EQI`, `OP_LTI`, `OP_GTI`, `OP_GEI`, ...).
///
/// From `code.lua`, lines 4, 246-270.
const CODE_COMPARE: Program = Program {
    src: r"
global <const> *
-- comparisons

checkR(function (a) if -10 <= a then return 2 end end, -10, 2,
  'GEI', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if 128.0 > a then return 2 end end, 129, nil,
  'LTI', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if -127.0 < a then return 2 end end, -127, nil,
  'GTI', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if 10 < a then return 2 end end, 11, 2,
  'GTI', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if 129 < a then return 2 end end, 130, 2,
  'LOADI', 'LT', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if a >= 23.0 then return 2 end end, 25, 2,
  'GEI', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if a >= 23.1 then return 2 end end, 0, nil,
  'LOADK', 'LE', 'JMP', 'LOADI', 'RETURN1')

checkR(function (a) if a > 2300.0 then return 2 end end, 0, nil,
  'LOADF', 'LT', 'JMP', 'LOADI', 'RETURN1')
",
    listing: "
main <stdin:0,0> (77 instructions)
0+ params, 9 slots, 1 upvalue, 0 locals, 11 constants, 8 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[4]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t3\t[4]\tCLOSURE  \t1 0
\t4\t[4]\tLOADI    \t2 -10
\t5\t[4]\tLOADI    \t3 2
\t6\t[5]\tLOADK    \t4 1\t; \"GEI\"
\t7\t[5]\tLOADK    \t5 2\t; \"JMP\"
\t8\t[5]\tLOADK    \t6 3\t; \"LOADI\"
\t9\t[5]\tLOADK    \t7 4\t; \"RETURN1\"
\t10\t[4]\tCALL     \t0 8 1\t; 7 in 0 out
\t11\t[7]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t12\t[7]\tCLOSURE  \t1 1
\t13\t[7]\tLOADI    \t2 129
\t14\t[7]\tLOADNIL  \t3 0\t; 1 out
\t15\t[8]\tLOADK    \t4 5\t; \"LTI\"
\t16\t[8]\tLOADK    \t5 2\t; \"JMP\"
\t17\t[8]\tLOADK    \t6 3\t; \"LOADI\"
\t18\t[8]\tLOADK    \t7 4\t; \"RETURN1\"
\t19\t[7]\tCALL     \t0 8 1\t; 7 in 0 out
\t20\t[10]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t21\t[10]\tCLOSURE  \t1 2
\t22\t[10]\tLOADI    \t2 -127
\t23\t[10]\tLOADNIL  \t3 0\t; 1 out
\t24\t[11]\tLOADK    \t4 6\t; \"GTI\"
\t25\t[11]\tLOADK    \t5 2\t; \"JMP\"
\t26\t[11]\tLOADK    \t6 3\t; \"LOADI\"
\t27\t[11]\tLOADK    \t7 4\t; \"RETURN1\"
\t28\t[10]\tCALL     \t0 8 1\t; 7 in 0 out
\t29\t[13]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t30\t[13]\tCLOSURE  \t1 3
\t31\t[13]\tLOADI    \t2 11
\t32\t[13]\tLOADI    \t3 2
\t33\t[14]\tLOADK    \t4 6\t; \"GTI\"
\t34\t[14]\tLOADK    \t5 2\t; \"JMP\"
\t35\t[14]\tLOADK    \t6 3\t; \"LOADI\"
\t36\t[14]\tLOADK    \t7 4\t; \"RETURN1\"
\t37\t[13]\tCALL     \t0 8 1\t; 7 in 0 out
\t38\t[16]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t39\t[16]\tCLOSURE  \t1 4
\t40\t[16]\tLOADI    \t2 130
\t41\t[16]\tLOADI    \t3 2
\t42\t[17]\tLOADK    \t4 3\t; \"LOADI\"
\t43\t[17]\tLOADK    \t5 7\t; \"LT\"
\t44\t[17]\tLOADK    \t6 2\t; \"JMP\"
\t45\t[17]\tLOADK    \t7 3\t; \"LOADI\"
\t46\t[17]\tLOADK    \t8 4\t; \"RETURN1\"
\t47\t[16]\tCALL     \t0 9 1\t; 8 in 0 out
\t48\t[19]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t49\t[19]\tCLOSURE  \t1 5
\t50\t[19]\tLOADI    \t2 25
\t51\t[19]\tLOADI    \t3 2
\t52\t[20]\tLOADK    \t4 1\t; \"GEI\"
\t53\t[20]\tLOADK    \t5 2\t; \"JMP\"
\t54\t[20]\tLOADK    \t6 3\t; \"LOADI\"
\t55\t[20]\tLOADK    \t7 4\t; \"RETURN1\"
\t56\t[19]\tCALL     \t0 8 1\t; 7 in 0 out
\t57\t[22]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t58\t[22]\tCLOSURE  \t1 6
\t59\t[22]\tLOADI    \t2 0
\t60\t[22]\tLOADNIL  \t3 0\t; 1 out
\t61\t[23]\tLOADK    \t4 8\t; \"LOADK\"
\t62\t[23]\tLOADK    \t5 9\t; \"LE\"
\t63\t[23]\tLOADK    \t6 2\t; \"JMP\"
\t64\t[23]\tLOADK    \t7 3\t; \"LOADI\"
\t65\t[23]\tLOADK    \t8 4\t; \"RETURN1\"
\t66\t[22]\tCALL     \t0 9 1\t; 8 in 0 out
\t67\t[25]\tGETTABUP \t0 0 0\t; _ENV \"checkR\"
\t68\t[25]\tCLOSURE  \t1 7
\t69\t[25]\tLOADI    \t2 0
\t70\t[25]\tLOADNIL  \t3 0\t; 1 out
\t71\t[26]\tLOADK    \t4 10\t; \"LOADF\"
\t72\t[26]\tLOADK    \t5 7\t; \"LT\"
\t73\t[26]\tLOADK    \t6 2\t; \"JMP\"
\t74\t[26]\tLOADK    \t7 3\t; \"LOADI\"
\t75\t[26]\tLOADK    \t8 4\t; \"RETURN1\"
\t76\t[25]\tCALL     \t0 9 1\t; 8 in 0 out
\t77\t[26]\tRETURN   \t0 1 1\t; 0 out
constants (11):
\t0\tS\t\"checkR\"
\t1\tS\t\"GEI\"
\t2\tS\t\"JMP\"
\t3\tS\t\"LOADI\"
\t4\tS\t\"RETURN1\"
\t5\tS\t\"LTI\"
\t6\tS\t\"GTI\"
\t7\tS\t\"LT\"
\t8\tS\t\"LOADK\"
\t9\tS\t\"LE\"
\t10\tS\t\"LOADF\"
locals (0):
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:4,4> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[4]\tGEI      \t0 -10 0
\t2\t[4]\tJMP      \t2\t; to 5
\t3\t[4]\tLOADI    \t1 2
\t4\t[4]\tRETURN1  \t1
\t5\t[4]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):

function <stdin:7,7> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[7]\tLTI      \t0 128 0
\t2\t[7]\tJMP      \t2\t; to 5
\t3\t[7]\tLOADI    \t1 2
\t4\t[7]\tRETURN1  \t1
\t5\t[7]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):

function <stdin:10,10> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[10]\tGTI      \t0 -127 0
\t2\t[10]\tJMP      \t2\t; to 5
\t3\t[10]\tLOADI    \t1 2
\t4\t[10]\tRETURN1  \t1
\t5\t[10]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):

function <stdin:13,13> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[13]\tGTI      \t0 10 0
\t2\t[13]\tJMP      \t2\t; to 5
\t3\t[13]\tLOADI    \t1 2
\t4\t[13]\tRETURN1  \t1
\t5\t[13]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):

function <stdin:16,16> (6 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[16]\tLOADI    \t1 129
\t2\t[16]\tLT       \t1 0 0
\t3\t[16]\tJMP      \t2\t; to 6
\t4\t[16]\tLOADI    \t1 2
\t5\t[16]\tRETURN1  \t1
\t6\t[16]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t7
upvalues (0):

function <stdin:19,19> (5 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[19]\tGEI      \t0 23 0
\t2\t[19]\tJMP      \t2\t; to 5
\t3\t[19]\tLOADI    \t1 2
\t4\t[19]\tRETURN1  \t1
\t5\t[19]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t6
upvalues (0):

function <stdin:22,22> (6 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[22]\tLOADK    \t1 0\t; 23.1
\t2\t[22]\tLE       \t1 0 0
\t3\t[22]\tJMP      \t2\t; to 6
\t4\t[22]\tLOADI    \t1 2
\t5\t[22]\tRETURN1  \t1
\t6\t[22]\tRETURN0  \t
constants (1):
\t0\tF\t23.1
locals (1):
\t0\ta\t1\t7
upvalues (0):

function <stdin:25,25> (6 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[25]\tLOADF    \t1 2300
\t2\t[25]\tLT       \t1 0 0
\t3\t[25]\tJMP      \t2\t; to 6
\t4\t[25]\tLOADI    \t1 2
\t5\t[25]\tRETURN1  \t1
\t6\t[25]\tRETURN0  \t
constants (0):
locals (1):
\t0\ta\t1\t7
upvalues (0):
",
};

/// Constant folding of arithmetic and bitwise operators, including the cases the reference refuses to fold.
///
/// From `code.lua`, lines 4, 12-28, 273-305.
const CODE_FOLDING: Program = Program {
    src: r#"
global <const> *
-- to test constant propagation
local k0aux <const> = 0
local k0 <const> = k0aux
local k1 <const> = 1
local k3 <const> = 3
local k6 <const> = k3 + (k3 << k0)
local kFF0 <const> = 0xFF0
local k3_78 <const> = 3.78
local x, k3_78_4 <const> = 10, k3_78 / 4
assert(x == 10)

local kx <const> = "x"

local kTrue <const> = true
local kFalse <const> = false

local kNil <const> = nil
-- constant folding
local function checkK (func, val)
  check(func, 'LOADK', 'RETURN1')
  checkKlist(func, {val})
  assert(func() == val)
end

local function checkI (func, val)
  check(func, 'LOADI', 'RETURN1')
  checkKlist(func, {})
  assert(func() == val)
end

local function checkF (func, val)
  check(func, 'LOADF', 'RETURN1')
  checkKlist(func, {})
  assert(func() == val)
end

checkF(function () return 0.0 end, 0.0)
checkI(function () return k0 end, 0)
checkI(function () return -k0//1 end, 0)
checkK(function () return 3^-1 end, 1/3)
checkK(function () return (1 + 1)^(50 + 50) end, 2^100)
checkK(function () return (-2)^(31 - 2) end, -0x20000000 + 0.0)
checkF(function () return (-k3^0 + 5) // 3.0 end, 1.0)
checkI(function () return -k3 % 5 end, 2)
checkF(function () return -((2.0^8 + -(-1)) % 8)/2 * 4 - 3 end, -5.0)
checkF(function () return -((2^8 + -(-1)) % 8)//2 * 4 - 3 end, -7.0)
checkI(function () return 0xF0.0 | 0xCC.0 ~ 0xAA & 0xFD end, 0xF4)
checkI(function () return ~(~kFF0 | kFF0) end, 0)
checkI(function () return ~~-1024.0 end, -1024)
checkI(function () return ((100 << k6) << -4) >> 2 end, 100)
"#,
    listing: "
main <stdin:0,0> (68 instructions)
0+ params, 7 slots, 1 upvalue, 4 locals, 4 constants, 17 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[10]\tLOADI    \t0 10
\t3\t[11]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t4\t[11]\tEQI      \t0 10 1
\t5\t[11]\tJMP      \t1\t; to 7
\t6\t[11]\tLFALSESKIP\t2
\t7\t[11]\tLOADTRUE \t2
\t8\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t9\t[24]\tCLOSURE  \t1 0
\t10\t[30]\tCLOSURE  \t2 1
\t11\t[36]\tCLOSURE  \t3 2
\t12\t[38]\tMOVE     \t4 3
\t13\t[38]\tCLOSURE  \t5 3
\t14\t[38]\tLOADF    \t6 0
\t15\t[38]\tCALL     \t4 3 1\t; 2 in 0 out
\t16\t[39]\tMOVE     \t4 2
\t17\t[39]\tCLOSURE  \t5 4
\t18\t[39]\tLOADI    \t6 0
\t19\t[39]\tCALL     \t4 3 1\t; 2 in 0 out
\t20\t[40]\tMOVE     \t4 2
\t21\t[40]\tCLOSURE  \t5 5
\t22\t[40]\tLOADI    \t6 0
\t23\t[40]\tCALL     \t4 3 1\t; 2 in 0 out
\t24\t[41]\tMOVE     \t4 1
\t25\t[41]\tCLOSURE  \t5 6
\t26\t[41]\tLOADK    \t6 1\t; 0.333333333333333
\t27\t[41]\tCALL     \t4 3 1\t; 2 in 0 out
\t28\t[42]\tMOVE     \t4 1
\t29\t[42]\tCLOSURE  \t5 7
\t30\t[42]\tLOADK    \t6 2\t; 1.26765060022823e+30
\t31\t[42]\tCALL     \t4 3 1\t; 2 in 0 out
\t32\t[43]\tMOVE     \t4 1
\t33\t[43]\tCLOSURE  \t5 8
\t34\t[43]\tLOADK    \t6 3\t; -536870912.0
\t35\t[43]\tCALL     \t4 3 1\t; 2 in 0 out
\t36\t[44]\tMOVE     \t4 3
\t37\t[44]\tCLOSURE  \t5 9
\t38\t[44]\tLOADF    \t6 1
\t39\t[44]\tCALL     \t4 3 1\t; 2 in 0 out
\t40\t[45]\tMOVE     \t4 2
\t41\t[45]\tCLOSURE  \t5 10
\t42\t[45]\tLOADI    \t6 2
\t43\t[45]\tCALL     \t4 3 1\t; 2 in 0 out
\t44\t[46]\tMOVE     \t4 3
\t45\t[46]\tCLOSURE  \t5 11
\t46\t[46]\tLOADF    \t6 -5
\t47\t[46]\tCALL     \t4 3 1\t; 2 in 0 out
\t48\t[47]\tMOVE     \t4 3
\t49\t[47]\tCLOSURE  \t5 12
\t50\t[47]\tLOADF    \t6 -7
\t51\t[47]\tCALL     \t4 3 1\t; 2 in 0 out
\t52\t[48]\tMOVE     \t4 2
\t53\t[48]\tCLOSURE  \t5 13
\t54\t[48]\tLOADI    \t6 244
\t55\t[48]\tCALL     \t4 3 1\t; 2 in 0 out
\t56\t[49]\tMOVE     \t4 2
\t57\t[49]\tCLOSURE  \t5 14
\t58\t[49]\tLOADI    \t6 0
\t59\t[49]\tCALL     \t4 3 1\t; 2 in 0 out
\t60\t[50]\tMOVE     \t4 2
\t61\t[50]\tCLOSURE  \t5 15
\t62\t[50]\tLOADI    \t6 -1024
\t63\t[50]\tCALL     \t4 3 1\t; 2 in 0 out
\t64\t[51]\tMOVE     \t4 2
\t65\t[51]\tCLOSURE  \t5 16
\t66\t[51]\tLOADI    \t6 100
\t67\t[51]\tCALL     \t4 3 1\t; 2 in 0 out
\t68\t[51]\tRETURN   \t4 1 1\t; 0 out
constants (4):
\t0\tS\t\"assert\"
\t1\tF\t0.333333333333333
\t2\tF\t1.26765060022823e+30
\t3\tF\t-536870912.0
locals (4):
\t0\tx\t3\t69
\t1\tcheckK\t10\t69
\t2\tcheckI\t11\t69
\t3\tcheckF\t12\t69
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:20,24> (21 instructions)
2 params, 6 slots, 1 upvalue, 2 locals, 5 constants, 0 functions
\t1\t[21]\tGETTABUP \t2 0 0\t; _ENV \"check\"
\t2\t[21]\tMOVE     \t3 0
\t3\t[21]\tLOADK    \t4 1\t; \"LOADK\"
\t4\t[21]\tLOADK    \t5 2\t; \"RETURN1\"
\t5\t[21]\tCALL     \t2 4 1\t; 3 in 0 out
\t6\t[22]\tGETTABUP \t2 0 3\t; _ENV \"checkKlist\"
\t7\t[22]\tMOVE     \t3 0
\t8\t[22]\tNEWTABLE \t4 0 1\t; 1
\t9\t[22]\tEXTRAARG \t0
\t10\t[22]\tMOVE     \t5 1
\t11\t[22]\tSETLIST  \t4 1 0
\t12\t[22]\tCALL     \t2 3 1\t; 2 in 0 out
\t13\t[23]\tGETTABUP \t2 0 4\t; _ENV \"assert\"
\t14\t[23]\tMOVE     \t3 0
\t15\t[23]\tCALL     \t3 1 2\t; 0 in 1 out
\t16\t[23]\tEQ       \t3 1 1
\t17\t[23]\tJMP      \t1\t; to 19
\t18\t[23]\tLFALSESKIP\t3
\t19\t[23]\tLOADTRUE \t3
\t20\t[23]\tCALL     \t2 2 1\t; 1 in 0 out
\t21\t[24]\tRETURN0  \t
constants (5):
\t0\tS\t\"check\"
\t1\tS\t\"LOADK\"
\t2\tS\t\"RETURN1\"
\t3\tS\t\"checkKlist\"
\t4\tS\t\"assert\"
locals (2):
\t0\tfunc\t1\t22
\t1\tval\t1\t22
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:26,30> (19 instructions)
2 params, 6 slots, 1 upvalue, 2 locals, 5 constants, 0 functions
\t1\t[27]\tGETTABUP \t2 0 0\t; _ENV \"check\"
\t2\t[27]\tMOVE     \t3 0
\t3\t[27]\tLOADK    \t4 1\t; \"LOADI\"
\t4\t[27]\tLOADK    \t5 2\t; \"RETURN1\"
\t5\t[27]\tCALL     \t2 4 1\t; 3 in 0 out
\t6\t[28]\tGETTABUP \t2 0 3\t; _ENV \"checkKlist\"
\t7\t[28]\tMOVE     \t3 0
\t8\t[28]\tNEWTABLE \t4 0 0\t; 0
\t9\t[28]\tEXTRAARG \t0
\t10\t[28]\tCALL     \t2 3 1\t; 2 in 0 out
\t11\t[29]\tGETTABUP \t2 0 4\t; _ENV \"assert\"
\t12\t[29]\tMOVE     \t3 0
\t13\t[29]\tCALL     \t3 1 2\t; 0 in 1 out
\t14\t[29]\tEQ       \t3 1 1
\t15\t[29]\tJMP      \t1\t; to 17
\t16\t[29]\tLFALSESKIP\t3
\t17\t[29]\tLOADTRUE \t3
\t18\t[29]\tCALL     \t2 2 1\t; 1 in 0 out
\t19\t[30]\tRETURN0  \t
constants (5):
\t0\tS\t\"check\"
\t1\tS\t\"LOADI\"
\t2\tS\t\"RETURN1\"
\t3\tS\t\"checkKlist\"
\t4\tS\t\"assert\"
locals (2):
\t0\tfunc\t1\t20
\t1\tval\t1\t20
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:32,36> (19 instructions)
2 params, 6 slots, 1 upvalue, 2 locals, 5 constants, 0 functions
\t1\t[33]\tGETTABUP \t2 0 0\t; _ENV \"check\"
\t2\t[33]\tMOVE     \t3 0
\t3\t[33]\tLOADK    \t4 1\t; \"LOADF\"
\t4\t[33]\tLOADK    \t5 2\t; \"RETURN1\"
\t5\t[33]\tCALL     \t2 4 1\t; 3 in 0 out
\t6\t[34]\tGETTABUP \t2 0 3\t; _ENV \"checkKlist\"
\t7\t[34]\tMOVE     \t3 0
\t8\t[34]\tNEWTABLE \t4 0 0\t; 0
\t9\t[34]\tEXTRAARG \t0
\t10\t[34]\tCALL     \t2 3 1\t; 2 in 0 out
\t11\t[35]\tGETTABUP \t2 0 4\t; _ENV \"assert\"
\t12\t[35]\tMOVE     \t3 0
\t13\t[35]\tCALL     \t3 1 2\t; 0 in 1 out
\t14\t[35]\tEQ       \t3 1 1
\t15\t[35]\tJMP      \t1\t; to 17
\t16\t[35]\tLFALSESKIP\t3
\t17\t[35]\tLOADTRUE \t3
\t18\t[35]\tCALL     \t2 2 1\t; 1 in 0 out
\t19\t[36]\tRETURN0  \t
constants (5):
\t0\tS\t\"check\"
\t1\tS\t\"LOADF\"
\t2\tS\t\"RETURN1\"
\t3\tS\t\"checkKlist\"
\t4\tS\t\"assert\"
locals (2):
\t0\tfunc\t1\t20
\t1\tval\t1\t20
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:38,38> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[38]\tLOADF    \t0 0
\t2\t[38]\tRETURN1  \t0
\t3\t[38]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:39,39> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[39]\tLOADI    \t0 0
\t2\t[39]\tRETURN1  \t0
\t3\t[39]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:40,40> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[40]\tLOADI    \t0 0
\t2\t[40]\tRETURN1  \t0
\t3\t[40]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:41,41> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[41]\tLOADK    \t0 0\t; 0.333333333333333
\t2\t[41]\tRETURN1  \t0
\t3\t[41]\tRETURN0  \t
constants (1):
\t0\tF\t0.333333333333333
locals (0):
upvalues (0):

function <stdin:42,42> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[42]\tLOADK    \t0 0\t; 1.26765060022823e+30
\t2\t[42]\tRETURN1  \t0
\t3\t[42]\tRETURN0  \t
constants (1):
\t0\tF\t1.26765060022823e+30
locals (0):
upvalues (0):

function <stdin:43,43> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 1 constant, 0 functions
\t1\t[43]\tLOADK    \t0 0\t; -536870912.0
\t2\t[43]\tRETURN1  \t0
\t3\t[43]\tRETURN0  \t
constants (1):
\t0\tF\t-536870912.0
locals (0):
upvalues (0):

function <stdin:44,44> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[44]\tLOADF    \t0 1
\t2\t[44]\tRETURN1  \t0
\t3\t[44]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:45,45> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[45]\tLOADI    \t0 2
\t2\t[45]\tRETURN1  \t0
\t3\t[45]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:46,46> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[46]\tLOADF    \t0 -5
\t2\t[46]\tRETURN1  \t0
\t3\t[46]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:47,47> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[47]\tLOADF    \t0 -7
\t2\t[47]\tRETURN1  \t0
\t3\t[47]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:48,48> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[48]\tLOADI    \t0 244
\t2\t[48]\tRETURN1  \t0
\t3\t[48]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:49,49> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[49]\tLOADI    \t0 0
\t2\t[49]\tRETURN1  \t0
\t3\t[49]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:50,50> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[50]\tLOADI    \t0 -1024
\t2\t[50]\tRETURN1  \t0
\t3\t[50]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):

function <stdin:51,51> (3 instructions)
0 params, 2 slots, 0 upvalues, 0 locals, 0 constants, 0 functions
\t1\t[51]\tLOADI    \t0 100
\t2\t[51]\tRETURN1  \t0
\t3\t[51]\tRETURN0  \t
constants (0):
locals (0):
upvalues (0):
",
};

/// Immediate operands of arithmetic, shifts and bitwise operators (`OP_ADDI`, `OP_SHLI`, `OP_SHRI`, `OP_BANDK`, ...).
///
/// From `code.lua`, lines 4, 12-28, 324-337.
const CODE_IMMEDIATE: Program = Program {
    src: r#"
global <const> *
-- to test constant propagation
local k0aux <const> = 0
local k0 <const> = k0aux
local k1 <const> = 1
local k3 <const> = 3
local k6 <const> = k3 + (k3 << k0)
local kFF0 <const> = 0xFF0
local k3_78 <const> = 3.78
local x, k3_78_4 <const> = 10, k3_78 / 4
assert(x == 10)

local kx <const> = "x"

local kTrue <const> = true
local kFalse <const> = false

local kNil <const> = nil
-- immediate operands
checkR(function (x) return x + k1 end, 10, 11, 'ADDI', 'MMBINI', 'RETURN1')
checkR(function (x) return x - 127 end, 10, -117, 'ADDI', 'MMBINI', 'RETURN1')
checkR(function (x) return 128 + x end, 0.0, 128.0,
         'ADDI', 'MMBINI', 'RETURN1')
checkR(function (x) return x * -127 end, -1.0, 127.0,
         'MULK', 'MMBINK', 'RETURN1')
checkR(function (x) return 20 * x end, 2, 40, 'MULK', 'MMBINK', 'RETURN1')
checkR(function (x) return x ^ -2 end, 2, 0.25, 'POWK', 'MMBINK', 'RETURN1')
checkR(function (x) return x / 40 end, 40, 1.0, 'DIVK', 'MMBINK', 'RETURN1')
checkR(function (x) return x // 1 end, 10.0, 10.0,
         'IDIVK', 'MMBINK', 'RETURN1')
checkR(function (x) return x % (100 - 10) end, 91, 1,
         'MODK', 'MMBINK', 'RETURN1')
"#,
    listing: "
main <stdin:0,0> (81 instructions)
0+ params, 8 slots, 1 upvalue, 1 local, 12 constants, 9 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[10]\tLOADI    \t0 10
\t3\t[11]\tGETTABUP \t1 0 0\t; _ENV \"assert\"
\t4\t[11]\tEQI      \t0 10 1
\t5\t[11]\tJMP      \t1\t; to 7
\t6\t[11]\tLFALSESKIP\t2
\t7\t[11]\tLOADTRUE \t2
\t8\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t9\t[20]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t10\t[20]\tCLOSURE  \t2 0
\t11\t[20]\tLOADI    \t3 10
\t12\t[20]\tLOADI    \t4 11
\t13\t[20]\tLOADK    \t5 2\t; \"ADDI\"
\t14\t[20]\tLOADK    \t6 3\t; \"MMBINI\"
\t15\t[20]\tLOADK    \t7 4\t; \"RETURN1\"
\t16\t[20]\tCALL     \t1 7 1\t; 6 in 0 out
\t17\t[21]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t18\t[21]\tCLOSURE  \t2 1
\t19\t[21]\tLOADI    \t3 10
\t20\t[21]\tLOADI    \t4 -117
\t21\t[21]\tLOADK    \t5 2\t; \"ADDI\"
\t22\t[21]\tLOADK    \t6 3\t; \"MMBINI\"
\t23\t[21]\tLOADK    \t7 4\t; \"RETURN1\"
\t24\t[21]\tCALL     \t1 7 1\t; 6 in 0 out
\t25\t[22]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t26\t[22]\tCLOSURE  \t2 2
\t27\t[22]\tLOADF    \t3 0
\t28\t[22]\tLOADF    \t4 128
\t29\t[23]\tLOADK    \t5 2\t; \"ADDI\"
\t30\t[23]\tLOADK    \t6 3\t; \"MMBINI\"
\t31\t[23]\tLOADK    \t7 4\t; \"RETURN1\"
\t32\t[22]\tCALL     \t1 7 1\t; 6 in 0 out
\t33\t[24]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t34\t[24]\tCLOSURE  \t2 3
\t35\t[24]\tLOADF    \t3 -1
\t36\t[24]\tLOADF    \t4 127
\t37\t[25]\tLOADK    \t5 5\t; \"MULK\"
\t38\t[25]\tLOADK    \t6 6\t; \"MMBINK\"
\t39\t[25]\tLOADK    \t7 4\t; \"RETURN1\"
\t40\t[24]\tCALL     \t1 7 1\t; 6 in 0 out
\t41\t[26]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t42\t[26]\tCLOSURE  \t2 4
\t43\t[26]\tLOADI    \t3 2
\t44\t[26]\tLOADI    \t4 40
\t45\t[26]\tLOADK    \t5 5\t; \"MULK\"
\t46\t[26]\tLOADK    \t6 6\t; \"MMBINK\"
\t47\t[26]\tLOADK    \t7 4\t; \"RETURN1\"
\t48\t[26]\tCALL     \t1 7 1\t; 6 in 0 out
\t49\t[27]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t50\t[27]\tCLOSURE  \t2 5
\t51\t[27]\tLOADI    \t3 2
\t52\t[27]\tLOADK    \t4 7\t; 0.25
\t53\t[27]\tLOADK    \t5 8\t; \"POWK\"
\t54\t[27]\tLOADK    \t6 6\t; \"MMBINK\"
\t55\t[27]\tLOADK    \t7 4\t; \"RETURN1\"
\t56\t[27]\tCALL     \t1 7 1\t; 6 in 0 out
\t57\t[28]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t58\t[28]\tCLOSURE  \t2 6
\t59\t[28]\tLOADI    \t3 40
\t60\t[28]\tLOADF    \t4 1
\t61\t[28]\tLOADK    \t5 9\t; \"DIVK\"
\t62\t[28]\tLOADK    \t6 6\t; \"MMBINK\"
\t63\t[28]\tLOADK    \t7 4\t; \"RETURN1\"
\t64\t[28]\tCALL     \t1 7 1\t; 6 in 0 out
\t65\t[29]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t66\t[29]\tCLOSURE  \t2 7
\t67\t[29]\tLOADF    \t3 10
\t68\t[29]\tLOADF    \t4 10
\t69\t[30]\tLOADK    \t5 10\t; \"IDIVK\"
\t70\t[30]\tLOADK    \t6 6\t; \"MMBINK\"
\t71\t[30]\tLOADK    \t7 4\t; \"RETURN1\"
\t72\t[29]\tCALL     \t1 7 1\t; 6 in 0 out
\t73\t[31]\tGETTABUP \t1 0 1\t; _ENV \"checkR\"
\t74\t[31]\tCLOSURE  \t2 8
\t75\t[31]\tLOADI    \t3 91
\t76\t[31]\tLOADI    \t4 1
\t77\t[32]\tLOADK    \t5 11\t; \"MODK\"
\t78\t[32]\tLOADK    \t6 6\t; \"MMBINK\"
\t79\t[32]\tLOADK    \t7 4\t; \"RETURN1\"
\t80\t[31]\tCALL     \t1 7 1\t; 6 in 0 out
\t81\t[32]\tRETURN   \t1 1 1\t; 0 out
constants (12):
\t0\tS\t\"assert\"
\t1\tS\t\"checkR\"
\t2\tS\t\"ADDI\"
\t3\tS\t\"MMBINI\"
\t4\tS\t\"RETURN1\"
\t5\tS\t\"MULK\"
\t6\tS\t\"MMBINK\"
\t7\tF\t0.25
\t8\tS\t\"POWK\"
\t9\tS\t\"DIVK\"
\t10\tS\t\"IDIVK\"
\t11\tS\t\"MODK\"
locals (1):
\t0\tx\t3\t82
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:20,20> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[20]\tADDI     \t1 0 1
\t2\t[20]\tMMBINI   \t0 1 6 0\t; __add
\t3\t[20]\tRETURN1  \t1
\t4\t[20]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:21,21> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[21]\tADDI     \t1 0 -127
\t2\t[21]\tMMBINI   \t0 127 7 0\t; __sub
\t3\t[21]\tRETURN1  \t1
\t4\t[21]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:22,22> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 0 constants, 0 functions
\t1\t[22]\tADDI     \t1 0 128
\t2\t[22]\tMMBINI   \t0 128 6 1\t; __add flip
\t3\t[22]\tRETURN1  \t1
\t4\t[22]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:24,24> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[24]\tMULK     \t1 0 0\t; -127
\t2\t[24]\tMMBINK   \t0 0 8 0\t; __mul -127
\t3\t[24]\tRETURN1  \t1
\t4\t[24]\tRETURN0  \t
constants (1):
\t0\tI\t-127
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:26,26> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[26]\tMULK     \t1 0 0\t; 20
\t2\t[26]\tMMBINK   \t0 0 8 1\t; __mul 20 flip
\t3\t[26]\tRETURN1  \t1
\t4\t[26]\tRETURN0  \t
constants (1):
\t0\tI\t20
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:27,27> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[27]\tPOWK     \t1 0 0\t; -2
\t2\t[27]\tMMBINK   \t0 0 10 0\t; __pow -2
\t3\t[27]\tRETURN1  \t1
\t4\t[27]\tRETURN0  \t
constants (1):
\t0\tI\t-2
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:28,28> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[28]\tDIVK     \t1 0 0\t; 40
\t2\t[28]\tMMBINK   \t0 0 11 0\t; __div 40
\t3\t[28]\tRETURN1  \t1
\t4\t[28]\tRETURN0  \t
constants (1):
\t0\tI\t40
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:29,29> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[29]\tIDIVK    \t1 0 0\t; 1
\t2\t[29]\tMMBINK   \t0 0 12 0\t; __idiv 1
\t3\t[29]\tRETURN1  \t1
\t4\t[29]\tRETURN0  \t
constants (1):
\t0\tI\t1
locals (1):
\t0\tx\t1\t5
upvalues (0):

function <stdin:31,31> (4 instructions)
1 param, 2 slots, 0 upvalues, 1 local, 1 constant, 0 functions
\t1\t[31]\tMODK     \t1 0 0\t; 90
\t2\t[31]\tMMBINK   \t0 0 9 0\t; __mod 90
\t3\t[31]\tRETURN1  \t1
\t4\t[31]\tRETURN0  \t
constants (1):
\t0\tI\t90
locals (1):
\t0\tx\t1\t5
upvalues (0):
",
};

/// Every binary and unary metamethod event: `OP_MMBIN`, `OP_MMBINI` and `OP_MMBINK` after each arithmetic and bitwise operator, and `OP_LEN`, `OP_UNM`, `OP_BNOT` and `OP_CONCAT`.
///
/// From `db.lua`, lines 882-905.
const DB_METAMETHODS: Program = Program {
    src: r#"
setmetatable(a, {
  __index = f; __add = f; __div = f; __mod = f; __concat = f; __pow = f;
  __mul = f; __idiv = f; __unm = f; __len = f; __sub = f;
  __shl = f; __shr = f; __bor = f; __bxor = f;
  __eq = f; __le = f; __lt = f; __unm = f; __len = f; __band = f;
  __bnot = f;
})

local b = setmetatable({}, getmetatable(a))

assert(a[3] == "index" and a^3 == "pow" and a..a == "concat")
assert(a/3 == "div" and 3%a == "mod")
assert(a+3 == "add" and 3-a == "sub" and a*3 == "mul" and
       -a == "unm" and #a == "len" and a&3 == "band")
assert(a + 30000 == "add" and a - 3.0 == "sub" and a * 3.0 == "mul" and
       -a == "unm" and #a == "len" and a & 3 == "band")
assert(a|3 == "bor" and 3~a == "bxor" and a<<3 == "shl" and a>>1 == "shr")
assert (a==b and a.op == "eq")
assert (a>=b and a.op == "le")
assert ("x">=a and a.op == "le")
assert (a>b and a.op == "lt")
assert (a>10 and a.op == "lt")
assert(~a == "bnot")

"#,
    listing: "
main <stdin:0,0> (244 instructions)
0+ params, 4 slots, 1 upvalue, 1 local, 49 constants, 0 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[1]\tGETTABUP \t0 0 0\t; _ENV \"setmetatable\"
\t3\t[1]\tGETTABUP \t1 0 1\t; _ENV \"a\"
\t4\t[1]\tNEWTABLE \t2 6 0\t; 0
\t5\t[1]\tEXTRAARG \t0
\t6\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t7\t[2]\tSETFIELD \t2 2 3\t; \"__index\"
\t8\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t9\t[2]\tSETFIELD \t2 4 3\t; \"__add\"
\t10\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t11\t[2]\tSETFIELD \t2 5 3\t; \"__div\"
\t12\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t13\t[2]\tSETFIELD \t2 6 3\t; \"__mod\"
\t14\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t15\t[2]\tSETFIELD \t2 7 3\t; \"__concat\"
\t16\t[2]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t17\t[2]\tSETFIELD \t2 8 3\t; \"__pow\"
\t18\t[3]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t19\t[3]\tSETFIELD \t2 9 3\t; \"__mul\"
\t20\t[3]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t21\t[3]\tSETFIELD \t2 10 3\t; \"__idiv\"
\t22\t[3]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t23\t[3]\tSETFIELD \t2 11 3\t; \"__unm\"
\t24\t[3]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t25\t[3]\tSETFIELD \t2 12 3\t; \"__len\"
\t26\t[3]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t27\t[3]\tSETFIELD \t2 13 3\t; \"__sub\"
\t28\t[4]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t29\t[4]\tSETFIELD \t2 14 3\t; \"__shl\"
\t30\t[4]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t31\t[4]\tSETFIELD \t2 15 3\t; \"__shr\"
\t32\t[4]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t33\t[4]\tSETFIELD \t2 16 3\t; \"__bor\"
\t34\t[4]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t35\t[4]\tSETFIELD \t2 17 3\t; \"__bxor\"
\t36\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t37\t[5]\tSETFIELD \t2 18 3\t; \"__eq\"
\t38\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t39\t[5]\tSETFIELD \t2 19 3\t; \"__le\"
\t40\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t41\t[5]\tSETFIELD \t2 20 3\t; \"__lt\"
\t42\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t43\t[5]\tSETFIELD \t2 11 3\t; \"__unm\"
\t44\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t45\t[5]\tSETFIELD \t2 12 3\t; \"__len\"
\t46\t[5]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t47\t[5]\tSETFIELD \t2 21 3\t; \"__band\"
\t48\t[6]\tGETTABUP \t3 0 3\t; _ENV \"f\"
\t49\t[6]\tSETFIELD \t2 22 3\t; \"__bnot\"
\t50\t[1]\tCALL     \t0 3 1\t; 2 in 0 out
\t51\t[9]\tGETTABUP \t0 0 0\t; _ENV \"setmetatable\"
\t52\t[9]\tNEWTABLE \t1 0 0\t; 0
\t53\t[9]\tEXTRAARG \t0
\t54\t[9]\tGETTABUP \t2 0 23\t; _ENV \"getmetatable\"
\t55\t[9]\tGETTABUP \t3 0 1\t; _ENV \"a\"
\t56\t[9]\tCALL     \t2 2 0\t; 1 in all out
\t57\t[9]\tCALL     \t0 0 2\t; all in 1 out
\t58\t[11]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t59\t[11]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t60\t[11]\tGETI     \t2 2 3
\t61\t[11]\tEQK      \t2 25 0\t; \"index\"
\t62\t[11]\tJMP      \t10\t; to 73
\t63\t[11]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t64\t[11]\tPOWK     \t2 2 26\t; 3
\t65\t[11]\tMMBINK   \t2 26 10 0\t; __pow 3
\t66\t[11]\tEQK      \t2 27 0\t; \"pow\"
\t67\t[11]\tJMP      \t5\t; to 73
\t68\t[11]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t69\t[11]\tGETTABUP \t3 0 1\t; _ENV \"a\"
\t70\t[11]\tCONCAT   \t2 2
\t71\t[11]\tEQK      \t2 28 1\t; \"concat\"
\t72\t[11]\tJMP      \t1\t; to 74
\t73\t[11]\tLFALSESKIP\t2
\t74\t[11]\tLOADTRUE \t2
\t75\t[11]\tCALL     \t1 2 1\t; 1 in 0 out
\t76\t[12]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t77\t[12]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t78\t[12]\tDIVK     \t2 2 26\t; 3
\t79\t[12]\tMMBINK   \t2 26 11 0\t; __div 3
\t80\t[12]\tEQK      \t2 29 0\t; \"div\"
\t81\t[12]\tJMP      \t6\t; to 88
\t82\t[12]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t83\t[12]\tLOADI    \t3 3
\t84\t[12]\tMOD      \t2 3 2
\t85\t[12]\tMMBIN    \t3 2 9\t; __mod
\t86\t[12]\tEQK      \t2 30 1\t; \"mod\"
\t87\t[12]\tJMP      \t1\t; to 89
\t88\t[12]\tLFALSESKIP\t2
\t89\t[12]\tLOADTRUE \t2
\t90\t[12]\tCALL     \t1 2 1\t; 1 in 0 out
\t91\t[13]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t92\t[13]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t93\t[13]\tADDI     \t2 2 3
\t94\t[13]\tMMBINI   \t2 3 6 0\t; __add
\t95\t[13]\tEQK      \t2 31 0\t; \"add\"
\t96\t[13]\tJMP      \t24\t; to 121
\t97\t[13]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t98\t[13]\tLOADI    \t3 3
\t99\t[13]\tSUB      \t2 3 2
\t100\t[13]\tMMBIN    \t3 2 7\t; __sub
\t101\t[13]\tEQK      \t2 32 0\t; \"sub\"
\t102\t[13]\tJMP      \t18\t; to 121
\t103\t[13]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t104\t[13]\tMULK     \t2 2 26\t; 3
\t105\t[13]\tMMBINK   \t2 26 8 0\t; __mul 3
\t106\t[13]\tEQK      \t2 33 0\t; \"mul\"
\t107\t[13]\tJMP      \t13\t; to 121
\t108\t[14]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t109\t[14]\tUNM      \t2 2
\t110\t[14]\tEQK      \t2 34 0\t; \"unm\"
\t111\t[14]\tJMP      \t9\t; to 121
\t112\t[14]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t113\t[14]\tLEN      \t2 2
\t114\t[14]\tEQK      \t2 35 0\t; \"len\"
\t115\t[14]\tJMP      \t5\t; to 121
\t116\t[14]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t117\t[14]\tBANDK    \t2 2 26\t; 3
\t118\t[14]\tMMBINK   \t2 26 13 0\t; __band 3
\t119\t[14]\tEQK      \t2 36 1\t; \"band\"
\t120\t[14]\tJMP      \t1\t; to 122
\t121\t[14]\tLFALSESKIP\t2
\t122\t[14]\tLOADTRUE \t2
\t123\t[13]\tCALL     \t1 2 1\t; 1 in 0 out
\t124\t[15]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t125\t[15]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t126\t[15]\tADDK     \t2 2 37\t; 30000
\t127\t[15]\tMMBINK   \t2 37 6 0\t; __add 30000
\t128\t[15]\tEQK      \t2 31 0\t; \"add\"
\t129\t[15]\tJMP      \t23\t; to 153
\t130\t[15]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t131\t[15]\tSUBK     \t2 2 38\t; 3.0
\t132\t[15]\tMMBINK   \t2 38 7 0\t; __sub 3.0
\t133\t[15]\tEQK      \t2 32 0\t; \"sub\"
\t134\t[15]\tJMP      \t18\t; to 153
\t135\t[15]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t136\t[15]\tMULK     \t2 2 38\t; 3.0
\t137\t[15]\tMMBINK   \t2 38 8 0\t; __mul 3.0
\t138\t[15]\tEQK      \t2 33 0\t; \"mul\"
\t139\t[15]\tJMP      \t13\t; to 153
\t140\t[16]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t141\t[16]\tUNM      \t2 2
\t142\t[16]\tEQK      \t2 34 0\t; \"unm\"
\t143\t[16]\tJMP      \t9\t; to 153
\t144\t[16]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t145\t[16]\tLEN      \t2 2
\t146\t[16]\tEQK      \t2 35 0\t; \"len\"
\t147\t[16]\tJMP      \t5\t; to 153
\t148\t[16]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t149\t[16]\tBANDK    \t2 2 26\t; 3
\t150\t[16]\tMMBINK   \t2 26 13 0\t; __band 3
\t151\t[16]\tEQK      \t2 36 1\t; \"band\"
\t152\t[16]\tJMP      \t1\t; to 154
\t153\t[16]\tLFALSESKIP\t2
\t154\t[16]\tLOADTRUE \t2
\t155\t[15]\tCALL     \t1 2 1\t; 1 in 0 out
\t156\t[17]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t157\t[17]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t158\t[17]\tBORK     \t2 2 26\t; 3
\t159\t[17]\tMMBINK   \t2 26 14 0\t; __bor 3
\t160\t[17]\tEQK      \t2 39 0\t; \"bor\"
\t161\t[17]\tJMP      \t15\t; to 177
\t162\t[17]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t163\t[17]\tBXORK    \t2 2 26\t; 3
\t164\t[17]\tMMBINK   \t2 26 15 1\t; __bxor 3 flip
\t165\t[17]\tEQK      \t2 40 0\t; \"bxor\"
\t166\t[17]\tJMP      \t10\t; to 177
\t167\t[17]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t168\t[17]\tSHRI     \t2 2 -3
\t169\t[17]\tMMBINI   \t2 3 16 0\t; __shl
\t170\t[17]\tEQK      \t2 41 0\t; \"shl\"
\t171\t[17]\tJMP      \t5\t; to 177
\t172\t[17]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t173\t[17]\tSHRI     \t2 2 1
\t174\t[17]\tMMBINI   \t2 1 17 0\t; __shr
\t175\t[17]\tEQK      \t2 42 1\t; \"shr\"
\t176\t[17]\tJMP      \t1\t; to 178
\t177\t[17]\tLFALSESKIP\t2
\t178\t[17]\tLOADTRUE \t2
\t179\t[17]\tCALL     \t1 2 1\t; 1 in 0 out
\t180\t[18]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t181\t[18]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t182\t[18]\tEQ       \t2 0 0
\t183\t[18]\tJMP      \t4\t; to 188
\t184\t[18]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t185\t[18]\tGETFIELD \t2 2 43\t; \"op\"
\t186\t[18]\tEQK      \t2 44 1\t; \"eq\"
\t187\t[18]\tJMP      \t1\t; to 189
\t188\t[18]\tLFALSESKIP\t2
\t189\t[18]\tLOADTRUE \t2
\t190\t[18]\tCALL     \t1 2 1\t; 1 in 0 out
\t191\t[19]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t192\t[19]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t193\t[19]\tLE       \t0 2 0
\t194\t[19]\tJMP      \t4\t; to 199
\t195\t[19]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t196\t[19]\tGETFIELD \t2 2 43\t; \"op\"
\t197\t[19]\tEQK      \t2 45 1\t; \"le\"
\t198\t[19]\tJMP      \t1\t; to 200
\t199\t[19]\tLFALSESKIP\t2
\t200\t[19]\tLOADTRUE \t2
\t201\t[19]\tCALL     \t1 2 1\t; 1 in 0 out
\t202\t[20]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t203\t[20]\tLOADK    \t2 46\t; \"x\"
\t204\t[20]\tGETTABUP \t3 0 1\t; _ENV \"a\"
\t205\t[20]\tLE       \t3 2 0
\t206\t[20]\tJMP      \t4\t; to 211
\t207\t[20]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t208\t[20]\tGETFIELD \t2 2 43\t; \"op\"
\t209\t[20]\tEQK      \t2 45 1\t; \"le\"
\t210\t[20]\tJMP      \t1\t; to 212
\t211\t[20]\tLFALSESKIP\t2
\t212\t[20]\tLOADTRUE \t2
\t213\t[20]\tCALL     \t1 2 1\t; 1 in 0 out
\t214\t[21]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t215\t[21]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t216\t[21]\tLT       \t0 2 0
\t217\t[21]\tJMP      \t4\t; to 222
\t218\t[21]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t219\t[21]\tGETFIELD \t2 2 43\t; \"op\"
\t220\t[21]\tEQK      \t2 47 1\t; \"lt\"
\t221\t[21]\tJMP      \t1\t; to 223
\t222\t[21]\tLFALSESKIP\t2
\t223\t[21]\tLOADTRUE \t2
\t224\t[21]\tCALL     \t1 2 1\t; 1 in 0 out
\t225\t[22]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t226\t[22]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t227\t[22]\tGTI      \t2 10 0
\t228\t[22]\tJMP      \t4\t; to 233
\t229\t[22]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t230\t[22]\tGETFIELD \t2 2 43\t; \"op\"
\t231\t[22]\tEQK      \t2 47 1\t; \"lt\"
\t232\t[22]\tJMP      \t1\t; to 234
\t233\t[22]\tLFALSESKIP\t2
\t234\t[22]\tLOADTRUE \t2
\t235\t[22]\tCALL     \t1 2 1\t; 1 in 0 out
\t236\t[23]\tGETTABUP \t1 0 24\t; _ENV \"assert\"
\t237\t[23]\tGETTABUP \t2 0 1\t; _ENV \"a\"
\t238\t[23]\tBNOT     \t2 2
\t239\t[23]\tEQK      \t2 48 1\t; \"bnot\"
\t240\t[23]\tJMP      \t1\t; to 242
\t241\t[23]\tLFALSESKIP\t2
\t242\t[23]\tLOADTRUE \t2
\t243\t[23]\tCALL     \t1 2 1\t; 1 in 0 out
\t244\t[23]\tRETURN   \t1 1 1\t; 0 out
constants (49):
\t0\tS\t\"setmetatable\"
\t1\tS\t\"a\"
\t2\tS\t\"__index\"
\t3\tS\t\"f\"
\t4\tS\t\"__add\"
\t5\tS\t\"__div\"
\t6\tS\t\"__mod\"
\t7\tS\t\"__concat\"
\t8\tS\t\"__pow\"
\t9\tS\t\"__mul\"
\t10\tS\t\"__idiv\"
\t11\tS\t\"__unm\"
\t12\tS\t\"__len\"
\t13\tS\t\"__sub\"
\t14\tS\t\"__shl\"
\t15\tS\t\"__shr\"
\t16\tS\t\"__bor\"
\t17\tS\t\"__bxor\"
\t18\tS\t\"__eq\"
\t19\tS\t\"__le\"
\t20\tS\t\"__lt\"
\t21\tS\t\"__band\"
\t22\tS\t\"__bnot\"
\t23\tS\t\"getmetatable\"
\t24\tS\t\"assert\"
\t25\tS\t\"index\"
\t26\tI\t3
\t27\tS\t\"pow\"
\t28\tS\t\"concat\"
\t29\tS\t\"div\"
\t30\tS\t\"mod\"
\t31\tS\t\"add\"
\t32\tS\t\"sub\"
\t33\tS\t\"mul\"
\t34\tS\t\"unm\"
\t35\tS\t\"len\"
\t36\tS\t\"band\"
\t37\tI\t30000
\t38\tF\t3.0
\t39\tS\t\"bor\"
\t40\tS\t\"bxor\"
\t41\tS\t\"shl\"
\t42\tS\t\"shr\"
\t43\tS\t\"op\"
\t44\tS\t\"eq\"
\t45\tS\t\"le\"
\t46\tS\t\"x\"
\t47\tS\t\"lt\"
\t48\tS\t\"bnot\"
locals (1):
\t0\tb\t58\t245
upvalues (1):
\t0\t_ENV\t1\t0
",
};

/// `break` in different conditions, inside a `repeat` loop: the line column of these jumps is what the line hooks of `db.lua` observe.
///
/// From `db.lua`, lines 86-122.
const DB_BREAKS: Program = Program {
    src: r#"


repeat
  local g = {x = function ()
    local a = debug.getinfo(2)
    assert(a.name == 'f' and a.namewhat == 'local')
    a = debug.getinfo(1)
    assert(a.name == 'x' and a.namewhat == 'field')
    return 'xixi'
  end}
  local f = function () return 1+1 and (not 1 or g.x()) end
  assert(f() == 'xixi')
  g = debug.getinfo(f)
  assert(g.what == "Lua" and g.func == f and g.namewhat == "" and not g.name)

  function f (x, name)   -- local!
    name = name or 'f'
    local a = debug.getinfo(1)
    assert(a.name == name and a.namewhat == 'local')
    return x
  end

  -- breaks in different conditions
  if 3>4 then break end; f()
  if 3<4 then a=1 else break end; f()
  while 1 do local x=10; break end; f()
  local b = 1
  if 3>4 then return math.sin(1) end; f()
  a = 3<4; f()
  a = 3<4 or 1; f()
  repeat local x=20; if 4>3 then f() else break end; f() until 1
  g = {}
  f(g).x = f(2) and f(10)+f(9)
  assert(g.x == f(19))
  function g(x) if not x then return 3 end return (x('a', 'x')) end
  assert(g(f) == 'a')
until 1
"#,
    listing: "
main <stdin:0,0> (145 instructions)
0+ params, 7 slots, 1 upvalue, 5 locals, 15 constants, 4 functions
\t1\t[1]\tVARARGPREP\t0
\t2\t[4]\tNEWTABLE \t0 1 0\t; 0
\t3\t[4]\tEXTRAARG \t0
\t4\t[10]\tCLOSURE  \t1 0
\t5\t[10]\tSETFIELD \t0 0 1\t; \"x\"
\t6\t[11]\tCLOSURE  \t1 1
\t7\t[12]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t8\t[12]\tMOVE     \t3 1
\t9\t[12]\tCALL     \t3 1 2\t; 0 in 1 out
\t10\t[12]\tEQK      \t3 2 1\t; \"xixi\"
\t11\t[12]\tJMP      \t1\t; to 13
\t12\t[12]\tLFALSESKIP\t3
\t13\t[12]\tLOADTRUE \t3
\t14\t[12]\tCALL     \t2 2 1\t; 1 in 0 out
\t15\t[13]\tGETTABUP \t2 0 3\t; _ENV \"debug\"
\t16\t[13]\tGETFIELD \t2 2 4\t; \"getinfo\"
\t17\t[13]\tMOVE     \t3 1
\t18\t[13]\tCALL     \t2 2 2\t; 1 in 1 out
\t19\t[13]\tMOVE     \t0 2
\t20\t[14]\tGETTABUP \t2 0 1\t; _ENV \"assert\"
\t21\t[14]\tGETFIELD \t3 0 5\t; \"what\"
\t22\t[14]\tEQK      \t3 6 0\t; \"Lua\"
\t23\t[14]\tJMP      \t9\t; to 33
\t24\t[14]\tGETFIELD \t3 0 7\t; \"func\"
\t25\t[14]\tEQ       \t3 1 0
\t26\t[14]\tJMP      \t6\t; to 33
\t27\t[14]\tGETFIELD \t3 0 8\t; \"namewhat\"
\t28\t[14]\tEQK      \t3 9 0\t; \"\"
\t29\t[14]\tJMP      \t3\t; to 33
\t30\t[14]\tGETFIELD \t3 0 10\t; \"name\"
\t31\t[14]\tNOT      \t3 3
\t32\t[14]\tJMP      \t2\t; to 35
\t33\t[14]\tLFALSESKIP\t3
\t34\t[14]\tLOADTRUE \t3
\t35\t[14]\tCALL     \t2 2 1\t; 1 in 0 out
\t36\t[21]\tCLOSURE  \t2 2
\t37\t[16]\tMOVE     \t1 2
\t38\t[24]\tLOADI    \t2 4
\t39\t[24]\tLTI      \t2 3 0
\t40\t[24]\tJMP      \t2\t; to 43
\t41\t[24]\tCLOSE    \t0
\t42\t[24]\tJMP      \t102\t; to 145
\t43\t[24]\tMOVE     \t2 1
\t44\t[24]\tCALL     \t2 1 1\t; 0 in 0 out
\t45\t[25]\tLOADI    \t2 3
\t46\t[25]\tLTI      \t2 4 0
\t47\t[25]\tJMP      \t2\t; to 50
\t48\t[25]\tSETTABUP \t0 11 12k\t; _ENV \"a\" 1
\t49\t[25]\tJMP      \t2\t; to 52
\t50\t[25]\tCLOSE    \t0
\t51\t[25]\tJMP      \t93\t; to 145
\t52\t[25]\tMOVE     \t2 1
\t53\t[25]\tCALL     \t2 1 1\t; 0 in 0 out
\t54\t[26]\tLOADI    \t2 10
\t55\t[26]\tJMP      \t2\t; to 58
\t56\t[26]\tCLOSE    \t0
\t57\t[26]\tJMP      \t-4\t; to 54
\t58\t[26]\tMOVE     \t2 1
\t59\t[26]\tCALL     \t2 1 1\t; 0 in 0 out
\t60\t[27]\tLOADI    \t2 1
\t61\t[28]\tLOADI    \t3 4
\t62\t[28]\tLTI      \t3 3 0
\t63\t[28]\tJMP      \t5\t; to 69
\t64\t[28]\tGETTABUP \t3 0 13\t; _ENV \"math\"
\t65\t[28]\tGETFIELD \t3 3 14\t; \"sin\"
\t66\t[28]\tLOADI    \t4 1
\t67\t[28]\tTAILCALL \t3 2 1k\t; 1 in
\t68\t[28]\tRETURN   \t3 0 1k\t; all out
\t69\t[28]\tMOVE     \t3 1
\t70\t[28]\tCALL     \t3 1 1\t; 0 in 0 out
\t71\t[29]\tLOADI    \t3 3
\t72\t[29]\tLTI      \t3 4 1
\t73\t[29]\tJMP      \t1\t; to 75
\t74\t[29]\tLFALSESKIP\t3
\t75\t[29]\tLOADTRUE \t3
\t76\t[29]\tSETTABUP \t0 11 3\t; _ENV \"a\"
\t77\t[29]\tMOVE     \t3 1
\t78\t[29]\tCALL     \t3 1 1\t; 0 in 0 out
\t79\t[30]\tLOADI    \t3 3
\t80\t[30]\tLTI      \t3 4 1
\t81\t[30]\tJMP      \t3\t; to 85
\t82\t[30]\tLOADI    \t3 1
\t83\t[30]\tJMP      \t2\t; to 86
\t84\t[30]\tLFALSESKIP\t3
\t85\t[30]\tLOADTRUE \t3
\t86\t[30]\tSETTABUP \t0 11 3\t; _ENV \"a\"
\t87\t[30]\tMOVE     \t3 1
\t88\t[30]\tCALL     \t3 1 1\t; 0 in 0 out
\t89\t[31]\tLOADI    \t3 20
\t90\t[31]\tLOADI    \t4 3
\t91\t[31]\tLTI      \t4 4 0
\t92\t[31]\tJMP      \t7\t; to 100
\t93\t[31]\tMOVE     \t4 1
\t94\t[31]\tCALL     \t4 1 1\t; 0 in 0 out
\t95\t[31]\tJMP      \t2\t; to 98
\t96\t[31]\tJMP      \t3\t; to 100
\t97\t[31]\tCLOSE    \t0
\t98\t[31]\tMOVE     \t4 1
\t99\t[31]\tCALL     \t4 1 1\t; 0 in 0 out
\t100\t[32]\tNEWTABLE \t3 0 0\t; 0
\t101\t[32]\tEXTRAARG \t0
\t102\t[32]\tMOVE     \t0 3
\t103\t[33]\tMOVE     \t3 1
\t104\t[33]\tMOVE     \t4 0
\t105\t[33]\tCALL     \t3 2 2\t; 1 in 1 out
\t106\t[33]\tMOVE     \t4 1
\t107\t[33]\tLOADI    \t5 2
\t108\t[33]\tCALL     \t4 2 2\t; 1 in 1 out
\t109\t[33]\tTEST     \t4 0
\t110\t[33]\tJMP      \t8\t; to 119
\t111\t[33]\tMOVE     \t4 1
\t112\t[33]\tLOADI    \t5 10
\t113\t[33]\tCALL     \t4 2 2\t; 1 in 1 out
\t114\t[33]\tMOVE     \t5 1
\t115\t[33]\tLOADI    \t6 9
\t116\t[33]\tCALL     \t5 2 2\t; 1 in 1 out
\t117\t[33]\tADD      \t4 4 5
\t118\t[33]\tMMBIN    \t4 5 6\t; __add
\t119\t[33]\tSETFIELD \t3 0 4\t; \"x\"
\t120\t[34]\tGETTABUP \t3 0 1\t; _ENV \"assert\"
\t121\t[34]\tGETFIELD \t4 0 0\t; \"x\"
\t122\t[34]\tMOVE     \t5 1
\t123\t[34]\tLOADI    \t6 19
\t124\t[34]\tCALL     \t5 2 2\t; 1 in 1 out
\t125\t[34]\tEQ       \t4 5 1
\t126\t[34]\tJMP      \t1\t; to 128
\t127\t[34]\tLFALSESKIP\t4
\t128\t[34]\tLOADTRUE \t4
\t129\t[34]\tCALL     \t3 2 1\t; 1 in 0 out
\t130\t[35]\tCLOSURE  \t3 3
\t131\t[35]\tMOVE     \t0 3
\t132\t[36]\tGETTABUP \t3 0 1\t; _ENV \"assert\"
\t133\t[36]\tMOVE     \t4 0
\t134\t[36]\tMOVE     \t5 1
\t135\t[36]\tCALL     \t4 2 2\t; 1 in 1 out
\t136\t[36]\tEQK      \t4 11 1\t; \"a\"
\t137\t[36]\tJMP      \t1\t; to 139
\t138\t[36]\tLFALSESKIP\t4
\t139\t[36]\tLOADTRUE \t4
\t140\t[36]\tCALL     \t3 2 1\t; 1 in 0 out
\t141\t[37]\tJMP      \t2\t; to 144
\t142\t[37]\tCLOSE    \t0
\t143\t[37]\tJMP      \t-142\t; to 2
\t144\t[37]\tCLOSE    \t0
\t145\t[37]\tRETURN   \t0 1 1k\t; 0 out
constants (15):
\t0\tS\t\"x\"
\t1\tS\t\"assert\"
\t2\tS\t\"xixi\"
\t3\tS\t\"debug\"
\t4\tS\t\"getinfo\"
\t5\tS\t\"what\"
\t6\tS\t\"Lua\"
\t7\tS\t\"func\"
\t8\tS\t\"namewhat\"
\t9\tS\t\"\"
\t10\tS\t\"name\"
\t11\tS\t\"a\"
\t12\tI\t1
\t13\tS\t\"math\"
\t14\tS\t\"sin\"
locals (5):
\t0\tg\t6\t145
\t1\tf\t7\t145
\t2\tx\t55\t57
\t3\tb\t61\t145
\t4\tx\t90\t100
upvalues (1):
\t0\t_ENV\t1\t0

function <stdin:4,10> (32 instructions)
0 params, 3 slots, 1 upvalue, 1 local, 10 constants, 0 functions
\t1\t[5]\tGETTABUP \t0 0 0\t; _ENV \"debug\"
\t2\t[5]\tGETFIELD \t0 0 1\t; \"getinfo\"
\t3\t[5]\tLOADI    \t1 2
\t4\t[5]\tCALL     \t0 2 2\t; 1 in 1 out
\t5\t[6]\tGETTABUP \t1 0 2\t; _ENV \"assert\"
\t6\t[6]\tGETFIELD \t2 0 3\t; \"name\"
\t7\t[6]\tEQK      \t2 4 0\t; \"f\"
\t8\t[6]\tJMP      \t3\t; to 12
\t9\t[6]\tGETFIELD \t2 0 5\t; \"namewhat\"
\t10\t[6]\tEQK      \t2 6 1\t; \"local\"
\t11\t[6]\tJMP      \t1\t; to 13
\t12\t[6]\tLFALSESKIP\t2
\t13\t[6]\tLOADTRUE \t2
\t14\t[6]\tCALL     \t1 2 1\t; 1 in 0 out
\t15\t[7]\tGETTABUP \t1 0 0\t; _ENV \"debug\"
\t16\t[7]\tGETFIELD \t1 1 1\t; \"getinfo\"
\t17\t[7]\tLOADI    \t2 1
\t18\t[7]\tCALL     \t1 2 2\t; 1 in 1 out
\t19\t[7]\tMOVE     \t0 1
\t20\t[8]\tGETTABUP \t1 0 2\t; _ENV \"assert\"
\t21\t[8]\tGETFIELD \t2 0 3\t; \"name\"
\t22\t[8]\tEQK      \t2 7 0\t; \"x\"
\t23\t[8]\tJMP      \t3\t; to 27
\t24\t[8]\tGETFIELD \t2 0 5\t; \"namewhat\"
\t25\t[8]\tEQK      \t2 8 1\t; \"field\"
\t26\t[8]\tJMP      \t1\t; to 28
\t27\t[8]\tLFALSESKIP\t2
\t28\t[8]\tLOADTRUE \t2
\t29\t[8]\tCALL     \t1 2 1\t; 1 in 0 out
\t30\t[9]\tLOADK    \t1 9\t; \"xixi\"
\t31\t[9]\tRETURN1  \t1
\t32\t[10]\tRETURN0  \t
constants (10):
\t0\tS\t\"debug\"
\t1\tS\t\"getinfo\"
\t2\tS\t\"assert\"
\t3\tS\t\"name\"
\t4\tS\t\"f\"
\t5\tS\t\"namewhat\"
\t6\tS\t\"local\"
\t7\tS\t\"x\"
\t8\tS\t\"field\"
\t9\tS\t\"xixi\"
locals (1):
\t0\ta\t5\t33
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:11,11> (4 instructions)
0 params, 2 slots, 1 upvalue, 0 locals, 1 constant, 0 functions
\t1\t[11]\tGETTABUP \t0 0 0\t; g \"x\"
\t2\t[11]\tCALL     \t0 1 2\t; 0 in 1 out
\t3\t[11]\tRETURN1  \t0
\t4\t[11]\tRETURN0  \t
constants (1):
\t0\tS\t\"x\"
locals (0):
upvalues (1):
\t0\tg\t1\t0

function <stdin:16,21> (19 instructions)
2 params, 5 slots, 1 upvalue, 3 locals, 7 constants, 0 functions
\t1\t[17]\tTEST     \t1 1
\t2\t[17]\tJMP      \t1\t; to 4
\t3\t[17]\tLOADK    \t1 0\t; \"f\"
\t4\t[18]\tGETTABUP \t2 0 1\t; _ENV \"debug\"
\t5\t[18]\tGETFIELD \t2 2 2\t; \"getinfo\"
\t6\t[18]\tLOADI    \t3 1
\t7\t[18]\tCALL     \t2 2 2\t; 1 in 1 out
\t8\t[19]\tGETTABUP \t3 0 3\t; _ENV \"assert\"
\t9\t[19]\tGETFIELD \t4 2 4\t; \"name\"
\t10\t[19]\tEQ       \t4 1 0
\t11\t[19]\tJMP      \t3\t; to 15
\t12\t[19]\tGETFIELD \t4 2 5\t; \"namewhat\"
\t13\t[19]\tEQK      \t4 6 1\t; \"local\"
\t14\t[19]\tJMP      \t1\t; to 16
\t15\t[19]\tLFALSESKIP\t4
\t16\t[19]\tLOADTRUE \t4
\t17\t[19]\tCALL     \t3 2 1\t; 1 in 0 out
\t18\t[20]\tRETURN1  \t0
\t19\t[21]\tRETURN0  \t
constants (7):
\t0\tS\t\"f\"
\t1\tS\t\"debug\"
\t2\tS\t\"getinfo\"
\t3\tS\t\"assert\"
\t4\tS\t\"name\"
\t5\tS\t\"namewhat\"
\t6\tS\t\"local\"
locals (3):
\t0\tx\t1\t20
\t1\tname\t1\t20
\t2\ta\t8\t20
upvalues (1):
\t0\t_ENV\t0\t0

function <stdin:35,35> (10 instructions)
1 param, 4 slots, 0 upvalues, 1 local, 2 constants, 0 functions
\t1\t[35]\tTEST     \t0 1
\t2\t[35]\tJMP      \t2\t; to 5
\t3\t[35]\tLOADI    \t1 3
\t4\t[35]\tRETURN1  \t1
\t5\t[35]\tMOVE     \t1 0
\t6\t[35]\tLOADK    \t2 0\t; \"a\"
\t7\t[35]\tLOADK    \t3 1\t; \"x\"
\t8\t[35]\tCALL     \t1 3 2\t; 2 in 1 out
\t9\t[35]\tRETURN1  \t1
\t10\t[35]\tRETURN0  \t
constants (2):
\t0\tS\t\"a\"
\t1\tS\t\"x\"
locals (1):
\t0\tx\t1\t11
upvalues (0):
",
};
