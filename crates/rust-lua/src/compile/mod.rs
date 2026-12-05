//! The bytecode compiler: an [AST](crate::parse::ast) to function
//! [prototypes](proto::Proto) in the Lua 5.5 instruction set.
//!
//! This is a port of the code generation in `lparser.c` and `lcode.c`,
//! function by function, so register allocation, constant indices, jump
//! shapes and lines are those of the reference, and [`listing()`] prints the
//! same text as `luac5.5 -l -l` (without addresses). Walking the tree
//! replaces the token stream: where the reference parses a construct and
//! emits code for it at the same time, the compiler visits the node and
//! calls the same functions in the same order. Each ported function names
//! its reference counterpart in its documentation.
//!
//! The entry point is [`compile`]. This module is an internal compiler
//! stage; its API is not stable yet.
//!
//! # Structure
//!
//! - `mod.rs`: the entry point, the compiler state (`Compiler`), function
//!   states (`FuncState`), blocks (`BlockCnt`, `enterblock`,
//!   `leaveblock`), `open_func`, `close_func` and `mainfunc`.
//! - [`opcodes`]: opcodes, instruction encoding and the mode table.
//! - [`proto`]: [`Proto`] and its parts.
//! - [`listing`](mod@listing): the `luac -l -l` printer.
//! - [`dump`] and [`undump`]: binary chunks (`ldump.c`, `lundump.c`).
//! - `verify.rs`: the checks of loaded binary chunks.
//! - `code.rs`: the core of `lcode.c` (expression descriptors, emitting,
//!   constants, registers, jump lists, discharging).
//! - `var.rs`: variable declarations and name resolution.
//! - `ops.rs`: operators and constant folding.
//! - `expr.rs`: expressions, constructors, calls and function bodies.
//! - `stat.rs`: statements other than declarations.
//! - `label.rs`: goto and label machinery.
//! - `decl.rs`: `local`, `global` and `global function`.
//!
//! # Lines
//!
//! The reference gives a new instruction the line of the last token it
//! consumed (`ls->lastline` in `luaK_code`), except where it fixes the line
//! explicitly (`luaK_fixline`). The compiler keeps the same
//! `lastline` and sets it from the lines the parser
//! stored in the tree, in source order, at the points where the reference
//! consumes those tokens. Errors raised like `luaK_semerror` use it, too.
//!
//! Where each line comes from:
//!
//! | Construct | Line | Source in the AST |
//! |---|---|---|
//! | `nil`, `true`, `false`, numerals, strings | the literal (a long string: where it ends) | `Expr::Nil { line }` … `Expr::String { line, .. }` |
//! | name (variable, field, method, label, attribute) | the name | `Name::line` |
//! | `...` | the token before it, for `OP_VARARG`; then `...` itself | `Expr::Vararg { code_line, line }` |
//! | `( e )` | `)`, where `e` is discharged | `Expr::Paren::end_line` |
//! | `t[k]` | `]`, where the index is built | `Suffix::Index::end_line` |
//! | `f(args)`, `o:m(args)` | the call instruction: the token starting the arguments (fixed); the last argument: the closing token | `Suffix::Call::line`, `end_line` |
//! | `{ … }` | `OP_NEWTABLE`: the token before `{`; separators; `=` of record fields; `}` for the last list items | `Table::code_line`, `seps`, `Field::*::assign_line`, `Table::end_line` |
//! | unary operator | the operator instruction (fixed) | `Expr::Unary::line` |
//! | binary operator | the first operand is prepared at the operator (`luaK_infix`); the operator instruction (fixed) | `Expr::Binary::rest` lines |
//! | expression lists | each expression but the last is put into its register at the following comma | `ExpList::commas` |
//! | `function … end` | `OP_CLOSURE` and the final return: `end`; `linedefined`, `lastlinedefined` | `FuncBody::last_line`, `line` |
//! | vararg parameter | `OP_VARARGPREP`: `...` or its name | `VarargParam` |
//! | main chunk | `OP_VARARGPREP`: line 1; the final return: the last token | `Block::end_line` |
//! | end of a block | `OP_CLOSE` of `leaveblock`, the jumps after a block | `Block::end_line` |
//! | `local` without values | `OP_LOADNIL`, `OP_TBC`: the end of the last name | `AttribName::end_line` |
//! | `return` | without values: `return` | `Return::line` |
//! | `break`, `goto` | the jump: `break` / the label name | `Stat::Break::line`, `Name::line` |
//! | `while`, `if` | the condition's jumps: its last token; jumps after blocks: the block's end | lines of the condition, `Block::end_line` |
//! | `repeat` | the condition and the `OP_CLOSE` around it: the condition's last token | lines of the condition |
//! | numeric `for` | `OP_FORPREP`: `do`; `OP_FORLOOP`: the statement (fixed) | `Stat::NumericFor::do_line`, `line` |
//! | generic `for` | `OP_TFORPREP`: `do`; `OP_TFORCALL`, `OP_TFORLOOP`: the expressions (fixed); `OP_CLOSE`: `end` | `Stat::GenericFor::do_line`, `exprs_line`, `end_line` |
//! | `function a.b:c` | the store: the statement (fixed) | `Stat::Function::line` |
//! | `global` with values | building the variables: `=`; the checks: the values (fixed) | `GlobalDecl::Names::assign_line`, `values_line` |
//! | `global function` | the check and the store: the statement (fixed) | `Stat::GlobalFunction::line` |
//! | repeated label | the error: after the run of labels and `;` | `Stat::Label::end_line` |
//!
//! "Fixed" lines come from explicit line fields; all others are
//! `lastline` at the time of emission.
//!
//! # Coverage
//!
//! The compiler handles all of Lua 5.5: every statement and expression,
//! `local` with `<const>` and `<close>`, `global` declarations, goto and
//! labels, and every opcode of the instruction set. For each file of the
//! Lua 5.5.1 test suite, [`listing()`] prints the same text as
//! `luac5.5 -l -l -p`, including the line column: instructions, constants,
//! locals with their ranges, upvalues and nested functions. The tests
//! (`compile/tests/`) compare listings for single constructs and for a
//! corpus of excerpts of the test suite (`golden.rs`), the compile errors
//! of the reference, and the limits below (`limits.rs`). The expected
//! listings were generated with `luac5.5` and are part of the test source,
//! so the tests do not need it.
//!
//! The limits are those of the reference (see `docs/bytecode.md`): 200
//! local variables, 255 upvalues and 255 registers per function, and 255
//! constants in an `RK` operand. Constants past `MAXARG_Bx` are loaded
//! with `OP_LOADKX`, and constructors with large arrays use `OP_EXTRAARG`.
//! Compiling is recursive only where the tree is nested, which the parser
//! limits to 200 levels; operator and suffix chains are compiled in loops.
//! The deepest tree and long chains compile on a 2 MiB stack in a debug
//! build.
//!
//! # Known deviations
//!
//! The generated code and the debug information match the reference. The
//! differences are in some compile errors, because the compiler runs after
//! the parser instead of during parsing:
//!
//! - **Limit errors other than local variables have no `near` part and use
//!   `lastline`.** The reference reports `too many … (limit is N) in …`
//!   (`errorlimit`) and `control structure too long` at the line of the
//!   current token, followed by `near <token>`. The compiler no longer has
//!   the token stream, so it reports them at the line of the last token the
//!   reference consumed, without `near`. For example, 256 upvalues used on
//!   one line and an `end` on the next give `stdin:6: too many upvalues
//!   (limit is 255) in function at line 5 near 'end'` in `luac5.5`, and
//!   `stdin:5: too many upvalues (limit is 255) in function at line 5`
//!   here. The message itself is the same, and the test suite only matches
//!   parts of it. `too many local variables` is exact: the parser checks it
//!   too, at the reference's point and token (see [`parse`](crate::parse)),
//!   and the compiler keeps the check as a backstop.
//! - **Error order.** The whole chunk is parsed first, so a syntax error
//!   anywhere is reported before a compile error earlier in the source.
//!   The reference reports whichever comes first. The local-variable limit
//!   is the exception: the parser checks it (see [`parse`](crate::parse)),
//!   so a later syntax error no longer hides it.
//! - **Array limits.** Where the reference grows an array past its limit
//!   (`luaM_growvector`: `too many constants`, `functions`, `labels/gotos`,
//!   `variable declarations`), it raises a runtime error without a
//!   position. The compiler returns the bare message
//!   `too many … (limit is N)` as well.
//! - **Powers without `std`.** Constant folding of `^` uses the C library's
//!   `pow`, like the reference, when the `std` feature is on, and
//!   `libm::pow` (a port of musl's) without it. The two can differ in the
//!   last bit of an inexact result (see `number::pow`).
//!
//! Line information is stored in the reference's compressed encoding
//! (`lineinfo` and `abslineinfo`, see [`Proto::line`]), so that
//! [`dump`](dump::dump) writes the same bytes as `lua5.5`.

#[cfg(feature = "compiler")]
mod code;
#[cfg(feature = "compiler")]
mod decl;
#[cfg(feature = "compiler")]
mod direct;
pub mod dump;
#[cfg(feature = "compiler")]
mod expr;
#[cfg(feature = "compiler")]
mod kcache;
#[cfg(feature = "compiler")]
mod label;
#[cfg(feature = "compiler")]
pub mod listing;
pub mod opcodes;
#[cfg(feature = "compiler")]
mod ops;
pub mod proto;
#[cfg(feature = "compiler")]
mod stat;
pub mod undump;
#[cfg(feature = "compiler")]
mod var;
mod verify;

#[cfg(all(test, feature = "compiler"))]
mod tests;

#[cfg(feature = "compiler")]
use alloc::rc::Rc;
use alloc::vec::Vec;

#[cfg(feature = "compiler")]
use crate::chunkid::chunk_id;
#[cfg(feature = "compiler")]
use crate::lex::{SyntaxError, push_decimal};
#[cfg(feature = "compiler")]
use crate::parse::ast::Block;
#[cfg(feature = "compiler")]
use code::KValue;
#[cfg(feature = "compiler")]
use opcodes::OpCode;
#[cfg(feature = "compiler")]
use proto::{PF_VAHID, UpvalDesc, VarKind};

#[cfg(feature = "compiler")]
pub use listing::listing;
pub use proto::Proto;

/// Error message returned when loading a text chunk without the `compiler`
/// Cargo feature.
#[cfg(not(feature = "compiler"))]
pub(crate) const NO_COMPILER_MSG: &[u8] =
    b"cannot load text chunk: the 'compiler' feature is disabled";

/// The result of compiler functions that can fail.
#[cfg(feature = "compiler")]
type CResult<T = ()> = Result<T, SyntaxError>;

/// Maximum number of local variables per function (`MAXVARS`).
#[cfg(feature = "compiler")]
const MAXVARS: u32 = 200;
/// Maximum number of upvalues per function (`MAXUPVAL`).
#[cfg(feature = "compiler")]
const MAXUPVAL: u32 = 255;
/// Limit of the reference's `short` counters (`SHRT_MAX`), used for the
/// sizes of some compiler arrays.
#[cfg(feature = "compiler")]
const SHRT_MAX: usize = 32767;
/// The name of the environment upvalue (`LUA_ENV`).
#[cfg(feature = "compiler")]
const ENV: &[u8] = b"_ENV";
/// The name of the implicit label of `break` (`ls->brkn`).
#[cfg(feature = "compiler")]
const BREAK: &[u8] = b"break";

/// Compiles a parsed chunk into its main function.
///
/// `chunkname` is the chunk's source name as in `load` (`=name`, `@file`,
/// or the chunk text). It becomes [`Proto::source`] and names the chunk in
/// error messages, which have the reference format `chunk:line: message`.
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return 1", b"=example")).unwrap();
/// let main = compile::compile(&block, b"=example").unwrap();
/// // VARARGPREP, LOADI, RETURN (1 value), final RETURN
/// assert_eq!(main.code.len(), 4);
/// ```
#[cfg(feature = "compiler")]
pub fn compile(block: &Block, chunkname: &[u8]) -> Result<Proto, SyntaxError> {
    let mut compiler = Compiler::new(chunkname);
    compiler.mainfunc(block)
}

/// Compiles a text chunk as it is (`luaL_loadbufferx` on text) with the
/// parser nesting limit `max_levels`. `name` is the chunk source name in
/// the reference format (`=literal`, `@file`, or the text itself).
///
/// This is the loading path of the standard libraries (#10): `load`,
/// `loadfile` and the Lua searcher of `require` all go through it. Only
/// files skip a `#` first line, which [`prepare_file_source`] does before.
#[cfg(feature = "compiler")]
pub(crate) fn compile_chunk(
    source: &[u8],
    name: &[u8],
    max_levels: usize,
) -> Result<Proto, SyntaxError> {
    direct::compile_direct(source, name, max_levels)
}

/// Whether a chunk that starts with `first` is binary: its first byte is
/// the signature byte `\x1b` (`f_parser`).
pub(crate) fn is_binary(first: Option<&u8>) -> bool {
    first == Some(&dump::LUA_SIGNATURE[0])
}

/// Prepares the contents of a file for loading as `luaL_loadfilex` does:
/// an optional UTF-8 BOM is stripped and a `#` first line skipped
/// (`skipBOM` and `skipcomment` in `lauxlib.c`). For a text chunk a newline
/// replaces the skipped line, so the following lines keep their numbers; a
/// binary chunk starts right after it.
pub(crate) fn prepare_file_source(bytes: &[u8]) -> Vec<u8> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    if bytes.first() == Some(&b'#') {
        let rest = match bytes.iter().position(|&byte| byte == b'\n') {
            Some(newline) => &bytes[newline + 1..],
            None => &[][..],
        };
        if is_binary(rest.first()) {
            return rest.to_vec();
        }
        let mut out = Vec::with_capacity(rest.len() + 1);
        out.push(b'\n');
        out.extend_from_slice(rest);
        out
    } else {
        bytes.to_vec()
    }
}

/// Fast 32-bit filter tag for variable names: `(len << 8) | first_byte`.
/// Stored inline in [`Vardesc`] so [`Compiler::searchvar`] rejects
/// non-matching locals without dereferencing their heap byte buffers.
#[cfg(feature = "compiler")]
#[inline(always)]
pub(super) fn name_tag(name: &[u8]) -> u32 {
    ((name.len() as u32) << 8) | u32::from(name.first().copied().unwrap_or(0))
}

/// A variable declaration (`Vardesc`).
#[cfg(feature = "compiler")]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Vardesc<'a> {
    /// The variable's kind.
    kind: VarKind,
    /// The register holding the variable, if it is in one (`ridx`).
    ridx: u32,
    /// The variable's index in [`Proto::locvars`], if it is in a register
    /// (`pidx`).
    pidx: u32,
    /// Inline length + first-byte tag of `name` (`0` for `global *`).
    name_tag: u32,
    /// The name; `None` for the collective declaration `global *`.
    name: Option<&'a [u8]>,
    /// The value of a compile-time constant (`k`).
    k: KValue<'a>,
}

/// A pending `goto` or an active label (`Labeldesc`).
#[cfg(feature = "compiler")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LabelDesc<'a> {
    /// The label's name.
    name: &'a [u8],
    /// The position in the code (`pc`).
    pc: i32,
    /// The line where it appeared (`line`).
    line: u32,
    /// The number of active variables at that position (`nactvar`).
    nactvar: u32,
    /// Whether a `goto` escapes upvalues and needs an `OP_CLOSE` (`close`).
    close: bool,
}

/// A block (`BlockCnt`).
#[cfg(feature = "compiler")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlockCnt {
    /// The index of the first label of this block (`firstlabel`).
    firstlabel: usize,
    /// The index of the first pending `goto` of this block (`firstgoto`).
    firstgoto: usize,
    /// The number of active declarations at block entry (`nactvar`).
    nactvar: u32,
    /// Whether some variable of the block is an upvalue or to be closed
    /// (`upval`).
    upval: bool,
    /// 1 if the block is a loop, 2 if it also has pending breaks
    /// (`isloop`).
    isloop: u8,
    /// Whether the block is inside the scope of a to-be-closed variable
    /// (`insidetbc`).
    insidetbc: bool,
}

/// The state of a function being compiled (`FuncState`).
///
/// The reference counters `pc`, `nk`, `np`, `nups` and `ndebugvars` are the
/// lengths of the vectors in [`f`](Self::f). The reference adds a nested
/// prototype to `p` when it starts compiling it; here it is added when it
/// is finished, so while it is being compiled, its index is the length of
/// the parent's `protos`.
#[cfg(feature = "compiler")]
#[derive(Debug)]
struct FuncState<'a> {
    /// The prototype being built (`f`).
    f: Proto,
    /// The active blocks, innermost last (the `bl` chain).
    blocks: Vec<BlockCnt>,
    /// Cache of constant indices for reusing constants (`kcache`).
    kcache: kcache::KCache<'a>,
    /// The target of the last jump label (`lasttarget`).
    lasttarget: i32,
    /// The index of the first local variable in [`Compiler::actvar`]
    /// (`firstlocal`).
    firstlocal: usize,
    /// The index of the first label in [`Compiler::labels`]
    /// (`firstlabel`).
    firstlabel: usize,
    /// The number of active variable declarations (`nactvar`).
    nactvar: u32,
    /// The first free register (`freereg`).
    freereg: u32,
    /// Whether the function needs to close upvalues when returning
    /// (`needclose`).
    needclose: bool,
    /// The line of the last instruction with line information
    /// (`previousline`).
    previousline: i32,
    /// The number of instructions since the last absolute line
    /// (`iwthabs`).
    iwthabs: u8,
    /// Cached upvalue index of `_ENV` when no local/global `_ENV` declaration
    /// exists in the chunk.
    env_upval: Option<u32>,
}

/// The compiler state: the parts of the reference `LexState` and `Dyndata`
/// that code generation needs.
#[cfg(feature = "compiler")]
struct Compiler<'a> {
    /// The chunk name, formatted for messages.
    chunk: Vec<u8>,
    /// The chunk name, as it goes into every prototype.
    source: Rc<[u8]>,
    /// The line of the last token the reference would have consumed at this
    /// point (`ls->lastline`). See the module documentation.
    lastline: u32,
    /// The functions being compiled, innermost last (the `fs` chain).
    funcs: Vec<FuncState<'a>>,
    /// All active variable declarations (`dyd->actvar`).
    actvar: Vec<Vardesc<'a>>,
    /// The pending gotos (`dyd->gt`).
    gotos: Vec<LabelDesc<'a>>,
    /// The active labels (`dyd->label`).
    labels: Vec<LabelDesc<'a>>,
    /// Whether any declaration of `_ENV` or a `global` declaration has been
    /// seen; while false, `_ENV` is guaranteed to be `main`'s upvalue 0.
    has_env_decl: bool,
    /// Recycled `blocks` vectors from closed functions.
    free_blocks: Vec<Vec<BlockCnt>>,
    /// Recycled `KCache` tables from closed functions.
    free_kcache: Vec<kcache::KCache<'a>>,
    /// Owned decoded strings (escaped short strings and long strings) used by
    /// the single-pass compiler (`direct.rs`).
    owned_strings: Vec<Rc<[u8]>>,
}

#[cfg(feature = "compiler")]
impl<'a> Compiler<'a> {
    fn new(chunkname: &[u8]) -> Self {
        Compiler {
            chunk: chunk_id(chunkname),
            source: Rc::from(chunkname),
            lastline: 1,
            funcs: Vec::with_capacity(4),
            actvar: Vec::with_capacity(32),
            gotos: Vec::new(),
            labels: Vec::new(),
            has_env_decl: false,
            free_blocks: Vec::new(),
            free_kcache: Vec::new(),
            owned_strings: Vec::new(),
        }
    }

    /// Interns a decoded owned string (from an escaped or long string literal)
    /// and returns its index for [`code::ExpKind::KStrOwned`].
    #[inline]
    pub(super) fn intern_owned_str(&mut self, bytes: &[u8]) -> u32 {
        let id = self.owned_strings.len() as u32;
        self.owned_strings.push(Rc::from(bytes));
        id
    }

    /// The function being compiled (`ls->fs`).
    fn fs(&self) -> &FuncState<'a> {
        self.funcs.last().expect("no function is being compiled")
    }

    /// The function being compiled (`ls->fs`).
    fn fs_mut(&mut self) -> &mut FuncState<'a> {
        self.funcs
            .last_mut()
            .expect("no function is being compiled")
    }

    // -----------------------------------------------------------------------
    // Errors

    /// A compile error at [`lastline`](Self::lastline), without `near`
    /// (`luaK_semerror`).
    fn sem_error(&self, msg: &[u8]) -> SyntaxError {
        SyntaxError::new(&self.chunk, self.lastline, msg, None)
    }

    /// `too many <what> (limit is <limit>) in main function` or `… in
    /// function at line N`, for the current function (`errorlimit`).
    ///
    /// The reference raises it as a syntax error at the current line, with
    /// the current token after `near`. The compiler runs after parsing and
    /// knows neither, so it reports the error at [`lastline`](Self::lastline)
    /// without `near`.
    fn error_limit(&self, limit: u32, what: &str) -> SyntaxError {
        self.error_limit_in(self.funcs.len() - 1, limit, what)
    }

    /// [`error_limit`](Self::error_limit) for function `fsi`.
    fn error_limit_in(&self, fsi: usize, limit: u32, what: &str) -> SyntaxError {
        let mut msg = Vec::from(b"too many ".as_slice());
        msg.extend_from_slice(what.as_bytes());
        msg.extend_from_slice(b" (limit is ");
        push_decimal(&mut msg, limit);
        msg.extend_from_slice(b") in ");
        let line = self.funcs[fsi].f.linedefined;
        if line == 0 {
            msg.extend_from_slice(b"main function");
        } else {
            msg.extend_from_slice(b"function at line ");
            push_decimal(&mut msg, line);
        }
        self.sem_error(&msg)
    }

    /// Fails with [`error_limit`](Self::error_limit) if `v > l`
    /// (`luaY_checklimit`).
    fn check_limit(&self, v: u32, l: u32, what: &str) -> CResult {
        if v > l {
            Err(self.error_limit(l, what))
        } else {
            Ok(())
        }
    }

    /// Fails when an array of the reference that holds `len` entries cannot
    /// grow past `limit` (`luaM_growvector`). The reference raises
    /// `too many <what> (limit is <limit>)` as a runtime error, without a
    /// position.
    fn check_grow(&self, len: usize, limit: usize, what: &str) -> CResult {
        if len < limit {
            return Ok(());
        }
        let mut msg = Vec::from(b"too many ".as_slice());
        msg.extend_from_slice(what.as_bytes());
        msg.extend_from_slice(b" (limit is ");
        push_decimal(&mut msg, limit as u32);
        msg.push(b')');
        Err(SyntaxError::bare(&msg, self.lastline))
    }

    // -----------------------------------------------------------------------
    // Blocks

    /// Starts a block; `isloop` is 1 for the block of a loop (`enterblock`).
    fn enterblock(&mut self, isloop: u8) {
        let firstlabel = self.labels.len();
        let firstgoto = self.gotos.len();
        let fs = self.fs_mut();
        let insidetbc = fs.blocks.last().is_some_and(|bl| bl.insidetbc);
        let bl = BlockCnt {
            firstlabel,
            firstgoto,
            nactvar: fs.nactvar,
            upval: false,
            isloop,
            insidetbc,
        };
        fs.blocks.push(bl);
        debug_assert_eq!(self.fs().freereg, self.nvarstack());
    }

    /// Ends the innermost block (`leaveblock`): closes its upvalues, frees
    /// its registers and variables, and resolves its gotos (`label.rs`).
    fn leaveblock(&mut self) -> CResult {
        let bl = *self.fs().blocks.last().expect("no block to leave");
        let has_previous = self.fs().blocks.len() > 1;
        let stklevel = self.reglevel(bl.nactvar);
        if has_previous && bl.upval {
            self.code_abc(OpCode::Close, stklevel, 0, 0);
        }
        self.fs_mut().freereg = stklevel;
        if bl.isloop == 2 {
            self.createlabel(BREAK, 0, false)?;
        }
        // Unlike the reference's backing array, removevars truncates the
        // descriptors. Goto resolution still needs their names and register
        // levels, so resolve before removing them. The implicit break label
        // uses bl.nactvar, just as it would after removevars.
        self.solvegotos(&bl)?;
        self.removevars(bl.nactvar);
        debug_assert_eq!(bl.nactvar, self.fs().nactvar);
        if !has_previous && bl.firstgoto < self.gotos.len() {
            return Err(self.undefgoto(bl.firstgoto));
        }
        self.fs_mut().blocks.pop();
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Functions

    /// Starts compiling a function defined at `linedefined` (`open_func`),
    /// including its outermost block.
    ///
    /// For a nested function, the caller checks the limit on functions
    /// first (`addprototype`).
    fn open_func(&mut self, linedefined: u32) {
        let mut f = Proto::new(Some(Rc::clone(&self.source)));
        f.linedefined = linedefined;
        f.maxstacksize = 2; // registers 0/1 are always valid
        let blocks = self
            .free_blocks
            .pop()
            .unwrap_or_else(|| Vec::with_capacity(4));
        let kcache = self.free_kcache.pop().unwrap_or_default();
        self.funcs.push(FuncState {
            f,
            blocks,
            kcache,
            lasttarget: 0,
            firstlocal: self.actvar.len(),
            firstlabel: self.labels.len(),
            nactvar: 0,
            freereg: 0,
            needclose: false,
            previousline: linedefined as i32,
            iwthabs: 0,
            env_upval: None,
        });
        self.enterblock(0);
    }

    /// Checks that the current function can have another nested function
    /// (the limit of `addprototype`).
    fn check_addprototype(&self) -> CResult {
        let np = self.fs().f.protos.len();
        self.check_grow(np, opcodes::MAXARG_BX as usize, "functions")
    }

    /// Finishes the current function (`close_func`): emits the final return
    /// at [`lastline`](Self::lastline), leaves the outermost block and runs
    /// the final pass. Returns the prototype; for a nested function, the
    /// caller adds it to the parent's [`Proto::protos`].
    fn close_func(&mut self) -> CResult<Proto> {
        let first = self.nvarstack();
        self.ret(first, 0)?;
        self.leaveblock()?;
        debug_assert!(self.fs().blocks.is_empty());
        self.finish()?;
        let mut fs = self.funcs.pop().expect("no function to close");
        if self.free_blocks.len() < 8 {
            fs.blocks.clear();
            self.free_blocks.push(fs.blocks);
        }
        if self.free_kcache.len() < 8 {
            fs.kcache.clear();
            self.free_kcache.push(fs.kcache);
        }
        Ok(fs.f)
    }

    /// Marks the current function as vararg and emits `OP_VARARGPREP`
    /// (`setvararg`).
    fn setvararg(&mut self) {
        self.fs_mut().f.flag |= PF_VAHID; // by default, hidden vararg arguments
        self.code_abc(OpCode::VarargPrep, 0, 0, 0);
    }

    /// Compiles the main function, a vararg function with the upvalue
    /// `_ENV` (`mainfunc`).
    fn mainfunc(&mut self, block: &'a Block) -> CResult<Proto> {
        self.open_func(0);
        self.setvararg(); // the main function is always vararg
        self.allocupvalue(0)?;
        self.fs_mut().f.upvalues.push(UpvalDesc {
            name: Some(ENV.into()),
            instack: true,
            idx: 0,
            kind: VarKind::Reg,
        });
        self.statlist(block)?;
        let main = self.close_func()?;
        debug_assert!(self.funcs.is_empty() && self.actvar.is_empty());
        debug_assert!(self.gotos.is_empty() && self.labels.is_empty());
        Ok(main)
    }
}
