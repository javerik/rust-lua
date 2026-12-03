# Bytecode

The compiler (`rust_lua::compile`) turns a chunk into function prototypes
in a register-based bytecode. The bytecode is the instruction set of Lua
5.5.1 (`lopcodes.h`), and the code generation is a port of `lcode.c` and
`lparser.c`, so register allocation, constants, jumps and line information
are those of the reference. `compile::listing` prints a prototype like
`luac5.5 -l -l`, without memory addresses, and the tests compare these
listings with the output of `luac5.5`.

Binary chunks follow the reference too: `compile::dump` writes, byte for
byte, what `string.dump` and `luac5.5` write, and `compile::undump` reads
them back through a verifier (see [Binary chunks](#binary-chunks)).

## Instruction format

An instruction is a `u32`. The opcode is in the low 7 bits; the operands
follow in one of six formats:

```text
        3 3 2 2 2 2 2 2 2 2 2 2 1 1 1 1 1 1 1 1 1 1 0 0 0 0 0 0 0 0 0 0
        1 0 9 8 7 6 5 4 3 2 1 0 9 8 7 6 5 4 3 2 1 0 9 8 7 6 5 4 3 2 1 0
iABC          C(8)     |      B(8)     |k|     A(8)      |   Op(7)     |
ivABC         vC(10)     |     vB(6)   |k|     A(8)      |   Op(7)     |
iABx                Bx(17)               |     A(8)      |   Op(7)     |
iAsBx              sBx (signed)(17)      |     A(8)      |   Op(7)     |
iAx                           Ax(25)                     |   Op(7)     |
isJ                           sJ (signed)(25)            |   Op(7)     |
```

| Operand | Bits | Position | Range |
|---|---|---|---|
| `Op` | 7 | 0 | 0–84 |
| `A` | 8 | 7 | 0–255 |
| `k` | 1 | 15 | 0–1 |
| `B` | 8 | 16 | 0–255 |
| `C` | 8 | 24 | 0–255 |
| `vB` | 6 | 16 | 0–63 |
| `vC` | 10 | 22 | 0–1023 |
| `Bx` | 17 | 15 | 0–131071 |
| `sBx` | 17 | 15 | -65535–65536 |
| `Ax` | 25 | 7 | 0–33554431 |
| `sJ` | 25 | 7 | -16777215–16777216 |
| `sB`, `sC` | 8 | as `B`, `C` | -127–128 |

A signed operand is stored in excess K: the stored unsigned value minus K,
where K is half the largest unsigned value, rounded down (65535 for `sBx`,
16777215 for `sJ`, 127 for `sB` and `sC`). In `isJ` instructions the
position of `k` lies inside `sJ`; the compiler always emits jumps with
`k = 0`.

In the table below, `R[x]` is register `x`, `K[x]` constant `x`,
`UpValue[x]` upvalue `x`, and `RK(x)` is `K[x]` if `k` is set and `R[x]`
otherwise. `K[x]:shortstring` is a string constant of at most 40 bytes, and
a constant index in an `RK` operand is at most 255 (`MAXINDEXRK`). A
function has at most 255 registers (`MAX_FSTACK`).

## Opcodes

The flags are the mode table of `lopcodes.c`, which the VM (#7) and the
debug library need:

- **A**: the instruction sets register `A` (`testAMode`).
- **T**: the instruction is a test; the next instruction is a jump
  (`testTMode`).
- **IT**: the instruction uses the stack top set by the previous instruction,
  when `B` is 0 (`testITMode`; `SETLIST` when `vB` is 0, and
  `VARARGPREP` always).
- **OT**: the instruction sets the stack top for the next instruction, when
  `C` is 0 (`luaP_isOT`; `TAILCALL` always).
- **MM**: the instruction calls a metamethod (`testMMMode`).

| # | Opcode | Format | Operands | Effect | Flags |
|---|---|---|---|---|---|
| 0 | `MOVE` | iABC | `A B` | `R[A] := R[B]` | A |
| 1 | `LOADI` | iAsBx | `A sBx` | `R[A] := sBx` | A |
| 2 | `LOADF` | iAsBx | `A sBx` | `R[A] := (float)sBx` | A |
| 3 | `LOADK` | iABx | `A Bx` | `R[A] := K[Bx]` | A |
| 4 | `LOADKX` | iABx | `A` | `R[A] := K[extra arg]` | A |
| 5 | `LOADFALSE` | iABC | `A` | `R[A] := false` | A |
| 6 | `LFALSESKIP` | iABC | `A` | `R[A] := false; pc++` | A |
| 7 | `LOADTRUE` | iABC | `A` | `R[A] := true` | A |
| 8 | `LOADNIL` | iABC | `A B` | `R[A], R[A+1], ..., R[A+B] := nil` | A |
| 9 | `GETUPVAL` | iABC | `A B` | `R[A] := UpValue[B]` | A |
| 10 | `SETUPVAL` | iABC | `A B` | `UpValue[B] := R[A]` |  |
| 11 | `GETTABUP` | iABC | `A B C` | `R[A] := UpValue[B][K[C]:shortstring]` | A |
| 12 | `GETTABLE` | iABC | `A B C` | `R[A] := R[B][R[C]]` | A |
| 13 | `GETI` | iABC | `A B C` | `R[A] := R[B][C]` | A |
| 14 | `GETFIELD` | iABC | `A B C` | `R[A] := R[B][K[C]:shortstring]` | A |
| 15 | `SETTABUP` | iABC | `A B C` | `UpValue[A][K[B]:shortstring] := RK(C)` |  |
| 16 | `SETTABLE` | iABC | `A B C` | `R[A][R[B]] := RK(C)` |  |
| 17 | `SETI` | iABC | `A B C` | `R[A][B] := RK(C)` |  |
| 18 | `SETFIELD` | iABC | `A B C` | `R[A][K[B]:shortstring] := RK(C)` |  |
| 19 | `NEWTABLE` | ivABC | `A vB vC k` | `R[A] := {}` | A |
| 20 | `SELF` | iABC | `A B C` | `R[A+1] := R[B]; R[A] := R[B][K[C]:shortstring]` | A |
| 21 | `ADDI` | iABC | `A B sC` | `R[A] := R[B] + sC` | A |
| 22 | `ADDK` | iABC | `A B C` | `R[A] := R[B] + K[C]:number` | A |
| 23 | `SUBK` | iABC | `A B C` | `R[A] := R[B] - K[C]:number` | A |
| 24 | `MULK` | iABC | `A B C` | `R[A] := R[B] * K[C]:number` | A |
| 25 | `MODK` | iABC | `A B C` | `R[A] := R[B] % K[C]:number` | A |
| 26 | `POWK` | iABC | `A B C` | `R[A] := R[B] ^ K[C]:number` | A |
| 27 | `DIVK` | iABC | `A B C` | `R[A] := R[B] / K[C]:number` | A |
| 28 | `IDIVK` | iABC | `A B C` | `R[A] := R[B] // K[C]:number` | A |
| 29 | `BANDK` | iABC | `A B C` | `R[A] := R[B] & K[C]:integer` | A |
| 30 | `BORK` | iABC | `A B C` | `R[A] := R[B] \| K[C]:integer` | A |
| 31 | `BXORK` | iABC | `A B C` | `R[A] := R[B] ~ K[C]:integer` | A |
| 32 | `SHLI` | iABC | `A B sC` | `R[A] := sC << R[B]` | A |
| 33 | `SHRI` | iABC | `A B sC` | `R[A] := R[B] >> sC` | A |
| 34 | `ADD` | iABC | `A B C` | `R[A] := R[B] + R[C]` | A |
| 35 | `SUB` | iABC | `A B C` | `R[A] := R[B] - R[C]` | A |
| 36 | `MUL` | iABC | `A B C` | `R[A] := R[B] * R[C]` | A |
| 37 | `MOD` | iABC | `A B C` | `R[A] := R[B] % R[C]` | A |
| 38 | `POW` | iABC | `A B C` | `R[A] := R[B] ^ R[C]` | A |
| 39 | `DIV` | iABC | `A B C` | `R[A] := R[B] / R[C]` | A |
| 40 | `IDIV` | iABC | `A B C` | `R[A] := R[B] // R[C]` | A |
| 41 | `BAND` | iABC | `A B C` | `R[A] := R[B] & R[C]` | A |
| 42 | `BOR` | iABC | `A B C` | `R[A] := R[B] \| R[C]` | A |
| 43 | `BXOR` | iABC | `A B C` | `R[A] := R[B] ~ R[C]` | A |
| 44 | `SHL` | iABC | `A B C` | `R[A] := R[B] << R[C]` | A |
| 45 | `SHR` | iABC | `A B C` | `R[A] := R[B] >> R[C]` | A |
| 46 | `MMBIN` | iABC | `A B C` | call metamethod `C` over `R[A]` and `R[B]` | MM |
| 47 | `MMBINI` | iABC | `A sB C k` | call metamethod `C` over `R[A]` and `sB` | MM |
| 48 | `MMBINK` | iABC | `A B C k` | call metamethod `C` over `R[A]` and `K[B]` | MM |
| 49 | `UNM` | iABC | `A B` | `R[A] := -R[B]` | A |
| 50 | `BNOT` | iABC | `A B` | `R[A] := ~R[B]` | A |
| 51 | `NOT` | iABC | `A B` | `R[A] := not R[B]` | A |
| 52 | `LEN` | iABC | `A B` | `R[A] := #R[B]` (length operator) | A |
| 53 | `CONCAT` | iABC | `A B` | `R[A] := R[A].. ... ..R[A + B - 1]` | A |
| 54 | `CLOSE` | iABC | `A` | close all upvalues `>= R[A]` |  |
| 55 | `TBC` | iABC | `A` | mark variable `A` "to be closed" |  |
| 56 | `JMP` | isJ | `sJ` | `pc += sJ` |  |
| 57 | `EQ` | iABC | `A B k` | `if ((R[A] == R[B]) ~= k) then pc++` | T |
| 58 | `LT` | iABC | `A B k` | `if ((R[A] < R[B]) ~= k) then pc++` | T |
| 59 | `LE` | iABC | `A B k` | `if ((R[A] <= R[B]) ~= k) then pc++` | T |
| 60 | `EQK` | iABC | `A B k` | `if ((R[A] == K[B]) ~= k) then pc++` | T |
| 61 | `EQI` | iABC | `A sB k` | `if ((R[A] == sB) ~= k) then pc++` | T |
| 62 | `LTI` | iABC | `A sB k` | `if ((R[A] < sB) ~= k) then pc++` | T |
| 63 | `LEI` | iABC | `A sB k` | `if ((R[A] <= sB) ~= k) then pc++` | T |
| 64 | `GTI` | iABC | `A sB k` | `if ((R[A] > sB) ~= k) then pc++` | T |
| 65 | `GEI` | iABC | `A sB k` | `if ((R[A] >= sB) ~= k) then pc++` | T |
| 66 | `TEST` | iABC | `A k` | `if (not R[A] == k) then pc++` | T |
| 67 | `TESTSET` | iABC | `A B k` | `if (not R[B] == k) then pc++ else R[A] := R[B]` | A T |
| 68 | `CALL` | iABC | `A B C` | `R[A], ... ,R[A+C-2] := R[A](R[A+1], ... ,R[A+B-1])` | A IT OT |
| 69 | `TAILCALL` | iABC | `A B C k` | `return R[A](R[A+1], ... ,R[A+B-1])` | A IT OT |
| 70 | `RETURN` | iABC | `A B C k` | `return R[A], ... ,R[A+B-2]` | IT |
| 71 | `RETURN0` | iABC |  | `return` |  |
| 72 | `RETURN1` | iABC | `A` | `return R[A]` |  |
| 73 | `FORLOOP` | iABx | `A Bx` | update counters; if the loop continues then `pc -= Bx` | A |
| 74 | `FORPREP` | iABx | `A Bx` | check values and prepare counters; if not to run then `pc += Bx + 1` | A |
| 75 | `TFORPREP` | iABx | `A Bx` | create an upvalue for `R[A + 3]`; `pc += Bx` |  |
| 76 | `TFORCALL` | iABC | `A C` | `R[A+4], ... ,R[A+3+C] := R[A](R[A+1], R[A+2])` |  |
| 77 | `TFORLOOP` | iABx | `A Bx` | `if R[A+2] ~= nil then { R[A] = R[A+2]; pc -= Bx }` | A |
| 78 | `SETLIST` | ivABC | `A vB vC k` | `R[A][vC+i] := R[A+i], 1 <= i <= vB` | IT |
| 79 | `CLOSURE` | iABx | `A Bx` | `R[A] := closure(KPROTO[Bx])` | A |
| 80 | `VARARG` | iABC | `A B C k` | `R[A], ..., R[A+C-2] = varargs` | A OT |
| 81 | `GETVARG` | iABC | `A B C` | `R[A] := R[B][R[C]]`, where `R[B]` is the vararg parameter | A |
| 82 | `ERRNNIL` | iABx | `A Bx` | raise an error if `R[A] ~= nil` (`K[Bx - 1]` is the global name) |  |
| 83 | `VARARGPREP` | iABC |  | adjust the varargs |  |
| 84 | `EXTRAARG` | iAx | `Ax` | extra (larger) argument for the previous opcode |  |

## Notes

These follow the notes in `lopcodes.h`.

- `LFALSESKIP` converts a condition to a boolean, in code equivalent to
  `not cond ? false : true`: it loads `false` and skips the next
  instruction, which loads `true`.
- Each arithmetic and bitwise instruction is followed by `MMBIN`,
  `MMBINI` or `MMBINK`. If the operation succeeds, it skips that
  instruction; otherwise the next instruction calls the metamethod. Its `C`
  is the event (`__add`, …, in the order of `TMS` in `ltm.h`). In
  `MMBINI` and `MMBINK`, `k` means that the operands were swapped (the
  constant is the first operand).
- `TESTSET` is used in short-circuit expressions that need both a jump and
  a value, such as `a = b or c`.
- In `CALL`, `B = 0` passes the values up to the stack top as arguments,
  and `C = 0` sets the top to the last result, so the next open instruction
  (`CALL`, `RETURN`, `SETLIST`) can use it. Otherwise `B - 1` is the
  number of arguments and `C - 1` the number of results.
- In `VARARG`, `C = 0` produces all varargs and sets the top, like
  `CALL`; otherwise `C - 1` values. `k` means that the function has a
  vararg table, which is in `R[B]`.
- In `RETURN`, `B = 0` returns the values up to the top; otherwise
  `B - 1` values.
- In `RETURN` and `TAILCALL`, `k` means that the function has upvalues
  or to-be-closed variables that may need to be closed. `C > 0` means that
  the function has hidden vararg arguments, so its frame must be corrected
  before returning; then `C - 1` is its number of fixed parameters.
- `LOADKX` and `NEWTABLE` are always followed by `EXTRAARG`.
- In `NEWTABLE`, `vB` is the base-2 logarithm of the hash size (always a
  power of 2) plus one, or 0 for size 0. The array size is `vC`, or
  `EXTRAARG * 1024 + vC` if `k` is set.
- In `SETLIST`, `vB = 0` stores the values up to the top; otherwise `vB`
  values. If `k` is set, the first index is `EXTRAARG * 1024 + vC`.
  (`luac` prints `EXTRAARG * 256 + C` in the comment of such a
  `SETLIST`, and so does our listing.)
- In `ERRNNIL`, `Bx = 0` means that the index of the global's name does
  not fit `Bx`, so the name is not available for the error message.
- In comparisons, `k` is the result that the test accepts. All comparisons
  and tests are followed by a jump, which they skip when the test fails. In
  comparisons with an immediate operand, `C` tells whether the original
  operand was a float, which matters for metamethods.
- `JMP` jumps to `pc + 1 + sJ`. `FORPREP` exits to `pc + Bx + 2`,
  `FORLOOP` and `TFORLOOP` jump back to `pc - Bx + 1`, and `TFORPREP`
  jumps to `pc + Bx + 1` (positions counted from 0).

## Prototypes

`compile::proto::Proto` is plain data. It does not refer to the runtime heap
(#5), so the VM (#7) turns its constants into values when a chunk is loaded,
and `string.dump` (#50) serializes it as it is.

| Field | Reference | Content |
|---|---|---|
| `code` | `code` | the instructions |
| `lineinfo` | `lineinfo` | the line of each instruction, relative to the previous one (see below); empty when stripped |
| `abslineinfo` | `abslineinfo` | absolute lines, every 128 instructions at least and after large jumps |
| `constants` | `k` | the constants |
| `protos` | `p` | the functions defined in this one |
| `upvalues` | `upvalues` | upvalue descriptors |
| `locvars` | `locvars` | debug information about locals |
| `numparams` | `numparams` | fixed parameters, including the `self` of a method |
| `flag` | `flag` | `PF_VAHID` (1): hidden vararg arguments; `PF_VATAB` (2): a vararg table |
| `maxstacksize` | `maxstacksize` | registers needed, at least 2 |
| `linedefined` | `linedefined` | first line of the definition; 0 for the main chunk |
| `lastlinedefined` | `lastlinedefined` | last line of the definition; 0 for the main chunk |
| `source` | `source` | the chunk name, shared by all prototypes of a chunk; `None` when stripped |

A function is vararg if either flag is set. A function that uses its named
vararg parameter as a value, or assigns to it, gets a real vararg table
(`PF_VATAB`); otherwise the extra arguments stay hidden (`PF_VAHID`).

- A constant (`Constant`) is `Nil`, `Bool`, `Int` (`i64`), `Float`
  (`f64`) or `Str` (shared bytes, `Rc<[u8]>`). Integers and floats with the
  same value are different constants.
- An upvalue descriptor (`UpvalDesc`) has the upvalue's `name` (`None` when
  stripped), `instack`
  (whether it refers to a register of the enclosing function, or else to one
  of its upvalues), that register or upvalue index `idx`, and the `kind`
  of the variable it refers to (`VarKind`), so that assignments to
  read-only upvalues can be rejected. The main function has one upvalue,
  `_ENV`.
- A local's debug information (`LocVar`) has its `name` and the range of
  instructions where it is active: from `startpc` up to, but excluding,
  `endpc`. Compile-time constants have none.

Lines are stored as the reference stores them, so that dumps are
identical: `lineinfo` holds, per instruction, the difference from the line
of the previous instruction (from `linedefined` for the first), or
`ABSLINEINFO` (-128) when the line is in `abslineinfo` as a `(pc, line)`
pair. An absolute line is used when the difference does not fit a signed
byte (|d| ≥ 128) or 128 instructions followed the last absolute line
(`MAXIWTHABS`). The compiler ports `savelineinfo`, `removelastlineinfo` and
`luaK_fixline`, including the quirk that the line saved after removing an
absolute one is absolute too. `Proto::line(pc)` decodes a line
(`luaG_getfuncline`) and `Proto::changed_line` is `changedline` of the line
hook.

## Limits

The compiler has the limits of the reference. Exceeding one is a compile
error; the message is the reference's, without its `near` part (see the
known deviations in the `compile` module documentation).

| Limit | Value | Error |
|---|---|---|
| local variables in registers per function; globals and compile-time constants do not count (`MAXVARS`) | 200 | `too many local variables (limit is 200) in main function` / `in function at line N` |
| upvalues per function (`MAXUPVAL`) | 255 | `too many upvalues (limit is 255) in …` |
| registers per function (`MAX_FSTACK`) | 255 | `too many registers (limit is 255) in …` |
| values of a `return` (`MAXARG_B`) | 255 | `too many returns (limit is 255) in …` |
| results of a call or `...` (`MAXARG_C`) | 254 | `too many multiple results (limit is 255) in …` |
| jump offset (`sJ`) | -16777215 to 16777216 | `control structure too long` |
| constant index in an `RK` operand (`MAXINDEXRK`) | 255 | none: the constant goes into a register |
| constant index in `LOADK` (`MAXARG_Bx`) | 131071 | none: `LOADKX` and `EXTRAARG` are used |
| constants per function (`MAXARG_Ax`) | 33554431 | `too many constants (limit is 33554431)` |
| functions defined in one function (`MAXARG_Bx`) | 131071 | `too many functions (limit is 131071)` |
| pending gotos and labels, variable declarations (`SHRT_MAX`) | 32767 | `too many labels/gotos (limit is 32767)`, … |
| items in a constructor | 1073741823 | `too many items in a constructor (limit is …) in …` |

The parser limits nesting to 200 levels (`C stack overflow`), so
compiling, which recurses only into nested constructs, fits a small stack.

## Listings and conformance

`compile::listing` prints a prototype in the format of `luac -l -l`
(`PrintFunction` in `luac.c`), without the memory addresses: a header
with the source, lines, size, parameters, registers, upvalues, locals,
constants and functions; one line per instruction with its index, `[line]`,
name, operands and the `;` comment of `luac`; then the constants, locals
(with `startpc + 1` and `endpc + 1`) and upvalues (with `instack` and
`idx`), and the nested functions in order. Floats are printed with
`%.15g`, like `LUA_NUMBER_FMT` in 5.5.1.

The compiler tests compare these listings with `luac5.5` (Lua 5.5.1) for
single constructs, for a corpus of excerpts of the 5.5.1 test suite that
uses every opcode, and for the line-hook snippets of `db.lua`. Every file
of the 5.5.1 test suite was also compiled as a whole, with a listing
equal to that of `luac5.5`, lines included. The expected listings and how
to regenerate them are in `crates/rust-lua/src/compile/tests/`.

## Binary chunks

`compile::dump::dump(&proto, strip)` writes a binary chunk (`ldump.c`);
`compile::undump::undump(bytes, chunkname)` and `undump_from` (for a chunk
that arrives in pieces from a reader) read one (`lundump.c`). `string.dump`,
`load`, `loadfile`, `dofile` and the Lua searcher use them. Every file of
the 5.5.1 test suite dumps to the same bytes as `lua5.5` (plain and
stripped), and every `luac5.5` output loads and dumps back unchanged.

### Format

The format is that of `lua5.5` on a little-endian machine with a 32-bit
`int`, 64-bit integers and doubles. These are fixed: the dump is
little-endian on any host, and chunks of other configurations are rejected
with the reference messages.

| Part | Content |
|---|---|
| signature | `\x1bLua` |
| version, format | `0x55`, `0` |
| `LUAC_DATA` | `\x19\x93\r\n\x1a\n` |
| `int` | size `4`, then `-0x5678` |
| instruction | size `4`, then `0x12345678` |
| Lua integer | size `8`, then `-0x5678` |
| Lua number | size `8`, then `-370.5` |
| upvalues | one byte: the number of upvalues of the main function |
| main function | see below |

Sizes and counts are varints: 7 bits per byte, the most significant group
first, the high bit set on every byte but the last. Lua integers are
varints of `2x` (`x ≥ 0`) or `-2x - 1` (`x < 0`). Floats are 8 raw bytes.
Instructions and `abslineinfo` entries are raw 4-byte words, padded with
zeros to a multiple of 4 from the start of the chunk.

A function is: `linedefined`, `lastlinedefined` (varints), `numparams`,
`flag`, `maxstacksize` (bytes); the code (count, padding, words); the
constants (count, then per constant its type tag — `0x00` nil, `0x01`
false, `0x11` true, `0x03` integer, `0x13` float, `0x04` short string (up
to 40 bytes), `0x14` long string — and its value); the upvalues (count,
then `instack`, `idx`, `kind` bytes each); the nested functions (count,
then each function); the source (a string); and the debug information:
`lineinfo` (count, bytes), `abslineinfo` (count, padding, pairs of words),
locals (count, then name, `startpc`, `endpc`), and upvalue names (count:
0 or the number of upvalues, then the names).

A string is written once: its length plus one, its bytes and a NUL. Every
later use of an equal string is `0` and its number (from 1, in order of
first appearance). `0, 0` is no string (`NULL`). With `strip`, the source,
the line information, the locals and the upvalue names are left out (counts
of 0, and `NULL` sources).

### Loading

`undump` reports the reference errors as `name: bad binary format
(reason)`, where `name` is the chunk name without `@` or `=`, or `binary
string` if the chunk name is the chunk itself: `truncated chunk`, `not a
binary chunk`, `version mismatch`, `format mismatch`, `corrupted chunk`
(also when the number of upvalues does not match), `int size mismatch`,
`int format mismatch` (and so on for `instruction`, `Lua integer`, `Lua
number`), `integer overflow`, `invalid string index`, `invalid constant`,
`bad format for constant string`. Trailing bytes are ignored. In addition:

| Limit | Value | Error |
|---|---|---|
| nesting of functions | 200 | `too many nested functions` |
| upvalue kinds | 0–6 (`VarKind`) | `invalid upvalue kind` |
| names of locals | present | `bad format for local variable name` |

The loader allocates only for bytes it has read, so a huge size in a short
chunk fails with the error of the bytes that follow (as in `lua5.5`, which
allocates first), and a chunk from a reader is read only as far as it is
needed. Strings a chunk uses more than once are shared.

### The verifier

The VM relies on the conventions of the compiler; the reference does not
check binary chunks (`luai_verifycode` is empty) and can crash on a
malformed one. Here every function of a loaded chunk is checked first
(`compile/verify.rs`), and a violation is a load error `bad binary format
(reason)`:

- Flags are only `PF_VAHID` and `PF_VATAB`, not both; `numparams` (plus
  one for the vararg parameter) fits in `maxstacksize`.
- Every opcode is valid; the code is not empty and ends with a return. A
  vararg function starts with `VARARGPREP`, which appears nowhere else and
  is never a jump target; `VARARG` and `GETVARG` appear only in vararg
  functions.
- Every register operand, and every register range (calls, returns,
  `LOADNIL`, `CONCAT` with `B ≥ 2`, `SELF`, `SETLIST`, the numeric and
  generic `for`, `TFORCALL` with its 3 call slots), is below
  `maxstacksize`; constant, upvalue and function indices exist; field names
  (`GETTABUP`, `GETFIELD`, `SELF`, `SETTABUP`, `SETFIELD`) are string
  constants; `MMBIN*` events are `__add` … `__shr`; `NEWTABLE` asks for no
  more array items than its function's `SETLIST`s can store (50 each) and a
  hash part at most twice its record stores.
- Jumps and skips land inside the code and never on `EXTRAARG`. Tests are
  followed by `JMP`, arithmetic instructions by `MMBIN*`, which follow only
  arithmetic instructions. `LOADKX`, `NEWTABLE` and `SETLIST` with `k` are
  followed by `EXTRAARG`, and nothing else precedes one.
- An instruction that uses the stack top (`B = 0` in `CALL`, `TAILCALL`,
  `RETURN`; `vB = 0` in `SETLIST`) follows one that sets it (`CALL` or
  `VARARG` with `C = 0`, `TAILCALL`) at or above its register (above, but
  for `RETURN`), and is not a jump target.
- `C` of `RETURN` and `TAILCALL` is `numparams + 1` with hidden varargs and
  0 otherwise; `RETURN0`/`RETURN1` do not appear then. A function that can
  leave open upvalues or to-be-closed variables (a nested function captures
  one of its registers, or it has `TBC` or `TFORPREP`) has `k` set on every
  `RETURN` and `TAILCALL` and no `RETURN0`/`RETURN1`.
- The upvalue descriptors of a nested function refer to registers or
  upvalues of its parent.
- Line information is absent or has one entry per instruction, with
  absolute entries exactly where it is marked and lines from 0 to
  `i32::MAX`. Locals lie inside the code, and at most `maxstacksize` are
  active at any instruction.

Every chunk of `lua5.5` and `luac5.5` passes. What the verifier cannot see
(values, the order in which the code runs) the VM checks at run time with
errors no compiled code can raise: `invalid OP_SETLIST (no table)`,
`to-be-closed variable out of order` and `tail call with a pending
to-be-closed variable`. The tests run every mutation of some dumps that the
verifier accepts.
