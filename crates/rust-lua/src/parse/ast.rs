//! The abstract syntax tree produced by the [parser](super::parse).
//!
//! The tree covers the complete Lua 5.5.1 grammar (manual §9). It keeps what
//! the compiler needs and nothing more: names and strings are bytes, numerals
//! are already converted, and nodes carry line numbers but no columns.
//!
//! # Lines
//!
//! Each line field stores the line the reference parser (`lparser.c`) uses at
//! that point, so the compiler can reproduce the reference line information
//! and report its own errors at the same lines. The documentation of each
//! field names the reference expression it mirrors. Two expressions occur
//! everywhere:
//!
//! - `ls->linenumber`: the lexer's current line, which is the line of the
//!   current token unless a look-ahead token has been read.
//! - `ls->lastline`: the line of the last consumed token, set by `luaX_next`.
//!   Errors raised like `luaK_semerror` are reported at this line.
//!
//! Most instructions get the line `ls->lastline` has when they are emitted
//! (`luaK_code`). So besides the explicit lines (operators, calls,
//! statements), the tree stores `ls->lastline` after every token at which
//! the reference emits code: literals, closing brackets, separators, the
//! end of each block, and a few more. A field named `end_line` is the
//! `ls->lastline` after the closing token of its node. The compiler (#6)
//! keeps its own `lastline`, sets it from these fields while it walks the
//! tree in source order, and so reproduces the reference lines. The table
//! in the module documentation of `compile` lists where each line comes
//! from.
//!
//! # Bounded depth
//!
//! Every recursive walk over the tree (dropping it, printing it, compiling
//! it) needs one Rust stack frame or more per nesting level. The parser
//! limits nesting to 200 levels (`C stack overflow`, like `LUAI_MAXCCALLS`),
//! but two constructs are unbounded in valid Lua and do not count toward that
//! limit, because the reference parses them in a loop:
//!
//! - left-associative operator chains, such as `1 + 1 + … + 1`, and
//! - suffix chains, such as `a.b.c…` or `f()()…`.
//!
//! A boxed binary tree for these would be as deep as the chain is long and
//! would overflow the Rust stack. So the tree stores them flat:
//! [`Expr::Binary`] holds the first operand and a list of `(operator, line,
//! operand)` pairs, which is the left fold the reference `subexpr` loop builds,
//! and [`Expr::Suffixed`] holds the primary expression and a list of
//! [`Suffix`]es. Every other kind of nesting (parentheses, unary and
//! right-associative operators, tables, functions, blocks) passes through the
//! parser's depth guard.
//!
//! **For the compiler (#6):** walk `Binary::rest` and `Suffixed::suffixes` in a
//! loop, never by recursion over the list. Then a recursive walk of everything
//! else stays within the 200-level budget.

use alloc::boxed::Box;
use alloc::vec::Vec;

/// A block: a list of statements, optionally ended by a `return` statement.
///
/// Empty statements (`;`) are not kept.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    /// The statements, in source order.
    pub stats: Vec<Stat>,
    /// The final `return` statement, if any.
    pub ret: Option<Return>,
    /// `ls->lastline` when `statlist` returns: the line of the block's last
    /// token, or of the token before the block if it is empty. The
    /// reference closes the block's scope (`leaveblock`, which may emit
    /// `OP_CLOSE`) and emits the jumps after it at this line. For the main
    /// chunk it is the line of the final `OP_RETURN`.
    pub end_line: u32,
}

/// A list of expressions separated by commas (`explist`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExpList {
    /// The expressions, in source order. Empty only where the grammar
    /// allows no expression (`return`, `f()`, or a declaration without
    /// `=`).
    pub exprs: Vec<Expr>,
    /// For each comma, `ls->lastline` right after it was skipped: the line
    /// of the comma. `commas[i]` follows `exprs[i]`, so there is one comma
    /// less than there are expressions. `explist` puts each expression but
    /// the last into its register (`luaK_exp2nextreg`) at this line.
    pub commas: Vec<u32>,
}

impl ExpList {
    /// A list of one expression, such as the argument of `f"s"` or `f{…}`.
    pub fn single(expr: Expr) -> Self {
        ExpList {
            exprs: alloc::vec![expr],
            commas: Vec::new(),
        }
    }

    /// The number of expressions.
    pub fn len(&self) -> usize {
        self.exprs.len()
    }

    /// Whether the list has no expressions.
    pub fn is_empty(&self) -> bool {
        self.exprs.is_empty()
    }
}

/// A `return` statement: `return [explist] [';']`.
#[derive(Debug, Clone, PartialEq)]
pub struct Return {
    /// The returned values, possibly none.
    pub values: ExpList,
    /// The line of `return`: `line` in `statement()` (`ls->linenumber` at the
    /// statement's first token).
    pub line: u32,
}

/// A name (identifier) with the line it was read on.
#[derive(Debug, Clone, PartialEq)]
pub struct Name {
    /// The name's bytes.
    pub name: Vec<u8>,
    /// `ls->lastline` right after `str_checkname` consumed the name: the line
    /// of the name token. The reference reports errors about a variable (for
    /// example `variable 'x' not declared`) at this line.
    pub line: u32,
}

/// A variable attribute: `<const>` or `<close>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attrib {
    /// `<const>`: a read-only variable.
    Const,
    /// `<close>`: a to-be-closed variable. Only valid for `local`.
    Close,
}

/// A declared name with its postfixed attribute, as in `x <const>`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttribName {
    /// The declared name.
    pub name: Name,
    /// The attribute written after the name, if any. It overrides the
    /// statement's prefixed attribute.
    pub attrib: Option<Attrib>,
    /// `ls->lastline` after the name and its attribute: the line of the
    /// attribute's `>`, or the name's line. For the last name of a `local`
    /// statement without `=`, the reference emits the `OP_LOADNIL` (and
    /// `OP_TBC`) at this line.
    pub end_line: u32,
}

impl AttribName {
    /// The attribute that applies to this name: its own, or else the
    /// statement's prefixed attribute `prefix` (`getvarattribute(ls, defkind)`).
    pub fn effective(&self, prefix: Option<Attrib>) -> Option<Attrib> {
        self.attrib.or(prefix)
    }
}

/// The name of a `function` statement: `a.b.c` or `a.b.c:m`.
#[derive(Debug, Clone, PartialEq)]
pub struct FuncName {
    /// The variable and the fields after it: `a`, `b`, `c` in `a.b.c:m`.
    /// Never empty.
    pub path: Vec<Name>,
    /// The method name after `:`, if any. A method gets an implicit `self`
    /// parameter.
    pub method: Option<Name>,
}

/// A statement other than `return` (see [`Block::ret`]).
///
/// Every variant has a `line`: `line` in `statement()`, which is
/// `ls->linenumber` when the current token is the statement's first token.
/// The reference uses it in `check_match` for the closing keyword and as the
/// line of the code for `for` loops and `function` statements.
#[derive(Debug, Clone, PartialEq)]
pub enum Stat {
    /// A function call used as a statement. `call` is an [`Expr::Suffixed`]
    /// whose last suffix is a [`Suffix::Call`] or [`Suffix::Method`].
    Call { call: Expr, line: u32 },
    /// `targets = values`. Each target is an [`Expr::Name`] or an
    /// [`Expr::Suffixed`] whose last suffix is a [`Suffix::Field`] or
    /// [`Suffix::Index`].
    Assign {
        targets: Vec<Expr>,
        values: ExpList,
        line: u32,
    },
    /// `do block end`
    Do { block: Block, line: u32 },
    /// `while cond do block end`
    While { cond: Expr, block: Block, line: u32 },
    /// `repeat block until cond`. `cond` is in the scope of the block.
    Repeat { block: Block, cond: Expr, line: u32 },
    /// `if c1 then b1 {elseif cn then bn} [else block] end`
    If {
        /// The `if` clause followed by the `elseif` clauses. Never empty.
        clauses: Vec<IfClause>,
        /// The `else` block, if any.
        else_block: Option<Block>,
        line: u32,
    },
    /// `for var = start, limit [, step] do block end`
    NumericFor {
        var: Name,
        start: Expr,
        limit: Expr,
        step: Option<Expr>,
        /// `ls->lastline` after `do`: the line of `do`. The reference emits
        /// `OP_FORPREP` at this line.
        do_line: u32,
        block: Block,
        line: u32,
    },
    /// `for n1, n2, … in exprs do block end`
    GenericFor {
        /// The loop variables. Never empty.
        names: Vec<Name>,
        /// The expressions after `in`. Never empty.
        exprs: ExpList,
        /// `line` in `forlist()`: `ls->linenumber` right after `in` was
        /// skipped, normally the line of the first expression. The reference
        /// gives the iterator call (`OP_TFORCALL`) and
        /// the loop instruction this line.
        exprs_line: u32,
        /// `ls->lastline` after `do`: the line of `do`. The reference emits
        /// `OP_TFORPREP` at this line.
        do_line: u32,
        block: Block,
        /// `ls->lastline` after the closing `end`: its line. The loop's
        /// scope holds the to-be-closed state variable, so the reference
        /// emits an `OP_CLOSE` at this line when it leaves the scope.
        end_line: u32,
        line: u32,
    },
    /// `function a.b.c:m body`. The body's `line` is the statement's line.
    Function {
        name: FuncName,
        body: Box<FuncBody>,
        line: u32,
    },
    /// `local function name body`
    LocalFunction {
        name: Name,
        body: Box<FuncBody>,
        line: u32,
    },
    /// `local [<attrib>] n1 [<attrib>], … [= values]`
    Local {
        /// The prefixed attribute, as in `local <const> a, b`.
        attrib: Option<Attrib>,
        /// The declared names. Never empty.
        names: Vec<AttribName>,
        /// The initial values; empty if there is no `=`.
        values: ExpList,
        line: u32,
    },
    /// `global [<attrib>] *` or `global [<attrib>] n1 [<attrib>], … [= values]`.
    /// Attributes are never [`Attrib::Close`]; the parser rejects it.
    Global {
        /// The prefixed attribute, as in `global <const> *`.
        attrib: Option<Attrib>,
        decl: GlobalDecl,
        line: u32,
    },
    /// `global function name body`
    GlobalFunction {
        name: Name,
        body: Box<FuncBody>,
        line: u32,
    },
    /// `::name::`
    Label {
        name: Name,
        /// `ls->lastline` after the label and the empty statements and
        /// labels that directly follow it, which the reference `labelstat`
        /// skips before it checks for a repeated label (`label 'x' already
        /// defined on line N` is reported at this line).
        end_line: u32,
        line: u32,
    },
    /// `goto name`
    Goto { name: Name, line: u32 },
    /// `break`. The parser has checked that it is inside a loop.
    Break { line: u32 },
}

impl Stat {
    /// The statement's line (see [`Stat`]).
    pub fn line(&self) -> u32 {
        match self {
            Stat::Call { line, .. }
            | Stat::Assign { line, .. }
            | Stat::Do { line, .. }
            | Stat::While { line, .. }
            | Stat::Repeat { line, .. }
            | Stat::If { line, .. }
            | Stat::NumericFor { line, .. }
            | Stat::GenericFor { line, .. }
            | Stat::Function { line, .. }
            | Stat::LocalFunction { line, .. }
            | Stat::Local { line, .. }
            | Stat::Global { line, .. }
            | Stat::GlobalFunction { line, .. }
            | Stat::Label { line, .. }
            | Stat::Goto { line, .. }
            | Stat::Break { line } => *line,
        }
    }
}

/// One `if` or `elseif` clause: `cond then block`.
#[derive(Debug, Clone, PartialEq)]
pub struct IfClause {
    pub cond: Expr,
    pub block: Block,
}

/// What a `global` statement declares.
#[derive(Debug, Clone, PartialEq)]
pub enum GlobalDecl {
    /// `global *`: every name not declared otherwise.
    All,
    /// `global n1 [<attrib>], … [= values]`
    Names {
        /// The declared names. Never empty.
        names: Vec<AttribName>,
        /// The initial values; empty if there is no `=`.
        values: ExpList,
        /// `ls->lastline` after `=`: the line of `=`. The reference builds
        /// the variables (`buildglobal` in `initglobal`) at this line, before
        /// it reads the values. Only meaningful if `values` is not empty; 0
        /// otherwise.
        assign_line: u32,
        /// `ls->linenumber` right after `=` was skipped, normally the line of
        /// the first value (the `line` that `globalnames()` passes to `initglobal` and `checkglobal`). Only
        /// meaningful if `values` is not empty; 0 otherwise.
        values_line: u32,
    },
}

/// A function body: `(params) block end`.
#[derive(Debug, Clone, PartialEq)]
pub struct FuncBody {
    /// The named parameters, without the implicit `self` of a method.
    pub params: Vec<Name>,
    /// The vararg parameter `...` or `...name`, if any.
    pub vararg: Option<VarargParam>,
    /// Whether the function is a method (`function a:m()`), which has an
    /// implicit first parameter `self`.
    pub is_method: bool,
    pub block: Block,
    /// `linedefined`: the `line` argument of `body()`. That is the
    /// statement's line for a `function` statement, `ls->linenumber` right
    /// after `function` was skipped for a function expression, and
    /// `ls->linenumber` right after the name was consumed for `local
    /// function` and `global function`. In the last two cases that is
    /// normally the line of the `(` that follows. `'end' expected (to close 'function' at line
    /// N)` refers to this line.
    pub line: u32,
    /// `lastlinedefined`: `ls->linenumber` when the current token is the
    /// closing `end`.
    pub last_line: u32,
}

/// The vararg parameter of a function.
///
/// The reference emits `OP_VARARGPREP` at the line of the last token of the
/// parameter: the `line` of `...`, or the line of the name.
#[derive(Debug, Clone, PartialEq)]
pub enum VarargParam {
    /// `...`: the extra arguments are hidden.
    Anonymous {
        /// `ls->lastline` after `...`: its line.
        line: u32,
    },
    /// `...name`: the extra arguments are also available as the table `name`.
    Named(Name),
}

/// A table constructor: `{ fields }`.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// The fields, in source order.
    pub fields: Vec<Field>,
    /// For each separator (`,` or `;`), `ls->lastline` right after it was
    /// skipped: its line. `seps[i]` follows `fields[i]`; a trailing
    /// separator gives as many separators as fields. When a positional
    /// field is followed by another field, the reference puts it into its
    /// register (`closelistfield`) at this line.
    pub seps: Vec<u32>,
    /// `line` in `constructor()`: `ls->linenumber` when the current token is
    /// `{`. `'}' expected (to close '{' at line N)` refers to this line.
    pub line: u32,
    /// `ls->lastline` when the current token is `{`: normally the line of
    /// the token before it. The reference emits `OP_NEWTABLE` and its
    /// `OP_EXTRAARG` at this line, before it skips the `{`.
    pub code_line: u32,
    /// `ls->lastline` after the closing `}`: its line. The reference stores
    /// the last positional fields (`lastlistfield`) at this line.
    pub end_line: u32,
}

/// A field of a table constructor.
#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    /// `value`: stored at the next integer index.
    Positional(Expr),
    /// `name = value`
    Named {
        name: Name,
        value: Expr,
        /// `ls->lastline` after `=`: its line. The reference builds the
        /// indexed target (`luaK_indexed` in `recfield`) at this line.
        assign_line: u32,
    },
    /// `[key] = value`
    Bracketed {
        key: Expr,
        value: Expr,
        /// As for [`Field::Named`].
        assign_line: u32,
    },
}

/// An expression.
#[derive(Debug, Clone, PartialEq)]
///
/// The `line` of a literal is `ls->lastline` after the literal was consumed:
/// the line of the literal, or for a long string, the line it ends on. The
/// reference loads a constant into a register when the consumer of the
/// expression discharges it, which is often right after the literal.
pub enum Expr {
    /// `nil`
    Nil { line: u32 },
    /// `true`
    True { line: u32 },
    /// `false`
    False { line: u32 },
    /// An integer numeral.
    Int { value: i64, line: u32 },
    /// A float numeral.
    Float { value: f64, line: u32 },
    /// A string literal, with escapes decoded.
    String { value: Vec<u8>, line: u32 },
    /// `...`. The parser has checked that the function is vararg.
    Vararg {
        /// `ls->lastline` after `...`: its line.
        line: u32,
        /// `ls->lastline` when the current token is `...`: normally the
        /// line of the token before it. The reference emits `OP_VARARG` at
        /// this line, before it skips the `...`.
        code_line: u32,
    },
    /// `function body`
    Function(Box<FuncBody>),
    /// A table constructor.
    Table(Box<Table>),
    /// A variable.
    Name(Name),
    /// `( expr )`. Kept because it truncates a call or `...` to one value.
    Paren {
        expr: Box<Expr>,
        /// `ls->lastline` after `)`: its line. The reference discharges the
        /// inner expression (`luaK_dischargevars` in `primaryexp`) at this
        /// line.
        end_line: u32,
    },
    /// A primary expression followed by suffixes: `a.b[c]:m(d)(e)`.
    ///
    /// `primary` is an [`Expr::Name`] or an [`Expr::Paren`], and `suffixes` is
    /// never empty. A name or parenthesized expression without suffixes is
    /// stored as itself, not as `Suffixed`. See the module documentation for
    /// why the suffixes are a list.
    Suffixed {
        primary: Box<Expr>,
        suffixes: Vec<Suffix>,
    },
    /// A unary operation.
    Unary {
        op: UnOp,
        operand: Box<Expr>,
        /// `line` in `subexpr()`: `ls->linenumber` when the current token is
        /// the operator (passed to `luaK_prefix`).
        line: u32,
    },
    /// A chain of binary operations, evaluated as a left fold:
    /// `first op1 e1 op2 e2` is `(first op1 e1) op2 e2`.
    ///
    /// Each pair is `(operator, line, operand)`, where `line` is `line` in
    /// `subexpr()`: `ls->linenumber` when the current token is the operator
    /// (passed to `luaK_posfix`). Operands that bind tighter than the
    /// operator, or right-associative chains, are nested `Binary` operands:
    /// `a + b * c` is `a, [(+, b * c)]` and `a .. b .. c` is
    /// `a, [(.., b .. c)]`. `rest` is never empty.
    Binary {
        first: Box<Expr>,
        rest: Vec<(BinOp, u32, Expr)>,
    },
}

/// A suffix of an [`Expr::Suffixed`].
#[derive(Debug, Clone, PartialEq)]
pub enum Suffix {
    /// `.name`
    Field(Name),
    /// `[key]`
    Index {
        key: Expr,
        /// `ls->lastline` after `]`: its line. The reference builds the
        /// indexed expression (`luaK_indexed`) at this line.
        end_line: u32,
    },
    /// `:name args`
    Method {
        name: Name,
        /// The arguments (see [`Suffix::Call`]).
        args: ExpList,
        /// As for [`Suffix::Call`].
        line: u32,
        /// As for [`Suffix::Call`].
        end_line: u32,
    },
    /// A call: `(args)`, `{fields}` or `"string"`.
    Call {
        /// The arguments. `f{…}` and `f"s"` give a single [`Expr::Table`]
        /// or [`Expr::String`] argument, which the compiler treats exactly
        /// like `f({…})` and `f("s")`.
        args: ExpList,
        /// `line` in `funcargs()`: `ls->linenumber` when the current token
        /// starts the arguments. The reference gives the call instruction
        /// this line (`luaK_fixline`), and `')' expected (to close '(' at
        /// line N)` refers to it.
        line: u32,
        /// `ls->lastline` after the arguments: the line of `)`, of the
        /// table's `}`, or of the string. The reference puts the last
        /// argument into its register at this line.
        end_line: u32,
    },
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    /// `-`
    Minus,
    /// `~`
    BNot,
    /// `not`
    Not,
    /// `#`
    Len,
}

impl UnOp {
    /// The operator as written in Lua.
    pub fn symbol(self) -> &'static str {
        match self {
            UnOp::Minus => "-",
            UnOp::BNot => "~",
            UnOp::Not => "not",
            UnOp::Len => "#",
        }
    }
}

/// A binary operator, in the order of the reference `BinOpr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `%`
    Mod,
    /// `^`
    Pow,
    /// `/`
    Div,
    /// `//`
    IDiv,
    /// `&`
    BAnd,
    /// `|`
    BOr,
    /// `~`
    BXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `..`
    Concat,
    /// `==`
    Eq,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `~=`
    Ne,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `and`
    And,
    /// `or`
    Or,
}

impl BinOp {
    /// The operator as written in Lua.
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Mod => "%",
            BinOp::Pow => "^",
            BinOp::Div => "/",
            BinOp::IDiv => "//",
            BinOp::BAnd => "&",
            BinOp::BOr => "|",
            BinOp::BXor => "~",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Concat => "..",
            BinOp::Eq => "==",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Ne => "~=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "and",
            BinOp::Or => "or",
        }
    }
}
