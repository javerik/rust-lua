//! Compile-time limits and stack depth (#34).
//!
//! Every test runs in a thread with a 2 MiB stack, like
//! `parse/tests/limits.rs`, so the tests also check that compiling the
//! deepest trees the parser accepts and very long flat chains fits that stack
//! in a debug build. The expected messages are those of `lua5.5` (5.5.1) for
//! the same sources; errors the compiler reports lack the `near` part (see
//! the [module documentation](crate::compile#known-deviations)), while the
//! parser reports the local-variable limit exactly.

extern crate std;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::super::compile;
use super::{CHUNK, Lexer, listing, parse};

const STACK: usize = 2 << 20;

/// Runs `f` in a thread with a 2 MiB stack.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// Whether `src` parses.
fn parses(src: &str) -> bool {
    parse(Lexer::new(src.as_bytes(), CHUNK)).is_ok()
}

/// Parses and compiles `src` on a small stack, prints the listing and drops
/// everything. Returns the error message (`chunk:line: message`), or `None`
/// on success.
fn try_compile(src: String) -> Option<String> {
    on_small_stack(move || {
        let block = match parse(Lexer::new(src.as_bytes(), CHUNK)) {
            Ok(block) => block,
            Err(err) => return Some(err.to_string()),
        };
        match compile(&block, CHUNK) {
            Ok(proto) => {
                assert!(!listing(&proto).is_empty());
                None
            }
            Err(err) => Some(err.to_string()),
        }
    })
}

/// Like [`try_compile`], for a source that must compile; returns its
/// filtered listing: the lines that contain one of `keep`.
#[track_caller]
fn filtered_listing(src: String, keep: &'static [&'static str]) -> String {
    on_small_stack(move || {
        let block = parse(Lexer::new(src.as_bytes(), CHUNK)).expect("parses");
        let proto = compile(&block, CHUNK).expect("compiles");
        let mut out = String::new();
        for line in listing(&proto).split('\n') {
            if keep.iter().any(|k| line.contains(k)) {
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    })
}

// ---------------------------------------------------------------------------
// `testrep` (`errors.lua:713-741`)

/// `testrep`'s `gencode`: `init .. rep:rep(n) .. close .. repc:rep(n)`.
fn gencode(init: &str, rep: &str, close: &str, repc: &str, n: usize) -> String {
    format!("{init}{}{close}{}", rep.repeat(n), repc.repeat(n))
}

/// The `testrep` shapes of `errors.lua:728-741`, with the message `lua5.5`
/// gives for 500 levels. The `local` shapes run out of registers in the
/// compiler (they have 501 values); the others are too deep for the parser.
const TESTREP: &[(&str, &str, &str, &str, &str)] = &[
    ("local a", ",a", ";", "", REGISTERS),
    ("local a", ",a", "= 1", ",1", REGISTERS),
    ("local a", ",a", "= f()", "", REGISTERS),
    ("local a; a", ",a", "= 1", ",1", OVERFLOW),
    ("local a; a=", "{", "0", "}", OVERFLOW),
    ("return ", "(", "2", ")", OVERFLOW),
    (
        "local function a (x) return x end; return ",
        "a(",
        "2.2",
        ")",
        OVERFLOW,
    ),
    ("", "do ", "", " end", OVERFLOW),
    ("", "while a do ", "", " end", OVERFLOW),
    ("local a; ", "if a then else ", "", " end", OVERFLOW),
    ("", "function foo () ", "", " end", OVERFLOW),
    ("local a = ''; return ", "a..", "'a'", "", OVERFLOW),
    ("local a = 1; return ", "a^", "a", "", OVERFLOW),
];

const REGISTERS: &str = "stdin:1: too many registers (limit is 255) in main function";
const OVERFLOW: &str = "C stack overflow";

#[test]
fn testrep_hundred_levels_compile() {
    for &(init, rep, close, repc, _) in TESTREP {
        let src = gencode(init, rep, close, repc, 100);
        assert_eq!(try_compile(src), None, "{init:?} {rep:?}");
    }
}

#[test]
fn testrep_five_hundred_levels_fail() {
    for &(init, rep, close, repc, expected) in TESTREP {
        let msg = try_compile(gencode(init, rep, close, repc, 500));
        let msg = msg.unwrap_or_else(|| panic!("{init:?} {rep:?} compiled"));
        // The condition of `testrep`, and the reference message.
        assert!(
            msg.contains("too many") || msg.contains("overflow"),
            "{msg}"
        );
        assert_eq!(msg, expected, "{init:?} {rep:?}");
    }
}

/// `errors.lua:743`: 261 arguments.
#[test]
fn too_many_registers_for_arguments() {
    let src = format!("a = f(x{})", ",x".repeat(260));
    assert_eq!(try_compile(src).as_deref(), Some(REGISTERS));
}

// ---------------------------------------------------------------------------
// Upvalues and local variables (`errors.lua:746-778`)

/// `errors.lua:748-766`: `fooC` needs 256 upvalues. `lua5.5` reports
/// `stdin:6: … near 'end'`, the line of the token after the last upvalue;
/// we report the line of that upvalue (a known deviation). The test suite
/// only checks for `line 5`, the function's line.
#[test]
fn too_many_upvalues() {
    let mut src = String::from("local function fooA ()\n  local ");
    for j in 1..=127 {
        src.push_str(&format!("a{j}, "));
    }
    src.push_str("b,c\nlocal function fooB ()\n  local ");
    for j in 1..=127 {
        src.push_str(&format!("b{j}, "));
    }
    src.push_str("b\nfunction fooC () return b+c");
    for j in 1..=127 {
        src.push_str(&format!("+a{j}+b{j}"));
    }
    src.push_str("\nend  end end");
    assert_eq!(
        try_compile(src).as_deref(),
        Some("stdin:5: too many upvalues (limit is 255) in function at line 5")
    );
}

/// `errors.lua:769-776`: 201 locals in a function on line 2. The reference
/// raises the limit error while parsing, before it reaches the missing
/// `end`, and so does the parser: with the `end` it reports the `end`, and
/// without it `<eof>`, both at line 4.
#[test]
fn too_many_local_variables_in_function() {
    let mut src = String::from("\nfunction foo ()\n  local ");
    for j in 1..=200 {
        src.push_str(&format!("a{j}, "));
    }
    src.push_str("b\n");
    let unterminated = src.clone();
    src.push_str("end\n");
    assert_eq!(
        try_compile(src).as_deref(),
        Some("stdin:4: too many local variables (limit is 200) in function at line 2 near 'end'")
    );
    assert_eq!(
        try_compile(unterminated).as_deref(),
        Some("stdin:4: too many local variables (limit is 200) in function at line 2 near <eof>")
    );
}

/// 201 locals in the main function, which `lua5.5` reports at their line.
#[test]
fn too_many_local_variables_in_main() {
    let src = format!(
        "local a1{}",
        (2..=201).map(|j| format!(", a{j}")).collect::<String>()
    );
    assert_eq!(
        try_compile(src).as_deref(),
        Some("stdin:1: too many local variables (limit is 200) in main function near <eof>")
    );
}

/// 200 locals are allowed, in the main function and in a nested one.
#[test]
fn local_variable_limit_allows_200() {
    let names = (1..=200)
        .map(|j| format!("a{j}"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(try_compile(format!("local {names}")), None);
    assert_eq!(
        try_compile(format!("function foo () local {names} end")),
        None
    );
}

/// `adjust_assign` reserves the registers of a `local` list before
/// `adjustlocalvars` checks the local-variable limit, so a list that needs
/// more than `MAXREGS` registers fails with the register limit (the compiler
/// reports it). 255 locals still fit the register stack and fail with the
/// local-variable limit in the parser.
#[test]
fn local_lists_past_the_register_limit() {
    let names = |n: usize| {
        (1..=n)
            .map(|j| format!("a{j}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    assert_eq!(
        try_compile(format!("local {}", names(255))).as_deref(),
        Some("stdin:1: too many local variables (limit is 200) in main function near <eof>")
    );
    assert_eq!(
        try_compile(format!("local {}", names(256))).as_deref(),
        Some("stdin:1: too many registers (limit is 255) in main function")
    );
}

/// Locals of nested functions and of finished blocks do not count, and a
/// last `<const>` local with a value for each name may be a compile-time
/// constant and is not counted either.
#[test]
fn local_variable_limit_counts_scopes() {
    let names = (1..=200)
        .map(|j| format!("a{j}"))
        .collect::<Vec<_>>()
        .join(", ");
    let nested =
        format!("local function f () local {names} end\nlocal function g () local {names} end");
    assert_eq!(try_compile(nested), None);
    let blocks = format!("do local {names} end\ndo local {names} end");
    assert_eq!(try_compile(blocks), None);
    // 201 `<const>` variables with constant values: the last one is a
    // compile-time constant, so the function stays at 200 registers.
    let consts = |n: usize| {
        let names = (1..=n)
            .map(|j| format!("c{j} <const>"))
            .collect::<Vec<_>>()
            .join(", ");
        let values = (0..n).map(|_| "1").collect::<Vec<_>>().join(", ");
        format!("local {names} = {values}")
    };
    assert_eq!(try_compile(consts(201)), None);
    // One more variable is over the limit.
    assert_eq!(
        try_compile(consts(202)).as_deref(),
        Some("stdin:1: too many local variables (limit is 200) in main function near <eof>")
    );
}

// ---------------------------------------------------------------------------
// Constants

/// A program with `MAXARG_BX + 3` constants: the last two do not fit the
/// `Bx` operand of `OP_LOADK`, so they are loaded with `OP_LOADKX` and an
/// `OP_EXTRAARG` (`luaK_codek`). The golden corpus uses it for `OP_LOADKX`.
pub(super) fn loadkx_source() -> String {
    let mut src = String::from("local a\n");
    for i in 0..super::super::opcodes::MAXARG_BX + 3 {
        src.push_str(&format!("a = {i}.5\n"));
    }
    src
}

/// The `OP_LOADKX` lines of the listing of [`loadkx_source`] equal those of
/// `luac5.5 -l -l -p`.
#[test]
fn constants_past_maxarg_bx_use_loadkx() {
    assert_eq!(
        filtered_listing(
            loadkx_source(),
            &["main <", "params", "LOADKX", "EXTRAARG", "constants ("]
        ),
        "main <stdin:0,0> (131079 instructions)
0+ params, 2 slots, 1 upvalue, 1 local, 131074 constants, 0 functions
\t131075\t[131074]\tLOADKX   \t0\t; 131072.5
\t131076\t[131074]\tEXTRAARG \t131072
\t131077\t[131075]\tLOADKX   \t0\t; 131073.5
\t131078\t[131075]\tEXTRAARG \t131073
constants (131074):
"
    );
}

// ---------------------------------------------------------------------------
// Stack depth

/// More nesting constructs, with the result `lua5.5` gives at the deepest
/// nesting it parses: nested method calls run out of registers (two per
/// call).
const MORE_NESTING: &[(&str, &str, &str, &str, Option<&str>)] = &[
    ("return ", "- ", "x", "", None),
    ("return ", "not ", "x", "", None),
    ("x = ", "a:m(", "", ")", Some(REGISTERS)),
    ("", "f(function() ", "", " end)", None),
    ("local t = ...; return ", "t[", "1", "]", None),
    ("return ", "{x = ", "1", "}", None),
    ("", "repeat local x ", "", " until x", None),
    ("local a; ", "if a then ", "", " end", None),
];

/// A `for` loop declares three register variables: the two `(for state)`
/// ones and the control variable (a generic loop also declares the named
/// variables). The parser's local-variable limit therefore stops numeric
/// loops at 66 nested levels and generic loops at 50, long before the
/// nesting limit of 200, with the reference's message and token.
#[test]
fn for_loops_hit_the_local_limit_first() {
    let numeric = |n| gencode("", "for i = 1, 2 do ", "", " end", n);
    let generic = |n| gencode("", "for k in next, t do ", "", " end", n);
    assert_eq!(try_compile(numeric(66)), None);
    assert_eq!(
        try_compile(numeric(67)).as_deref(),
        Some("stdin:1: too many local variables (limit is 200) in main function near 'end'")
    );
    assert_eq!(try_compile(generic(50)), None);
    assert_eq!(
        try_compile(generic(51)).as_deref(),
        Some("stdin:1: too many local variables (limit is 200) in main function near 'do'")
    );
}

/// The deepest nesting the parser accepts (200 levels, counting statements
/// and expressions) compiles on a 2 MiB stack, or fails with the limit error
/// of the reference, for each `testrep` shape that is limited by depth and
/// for the other nesting constructs.
#[test]
fn deepest_nesting_compiles() {
    let shapes = TESTREP
        .iter()
        .filter(|&&(.., expected)| expected == OVERFLOW)
        .map(|&(init, rep, close, repc, _)| (init, rep, close, repc, None))
        .chain(MORE_NESTING.iter().copied());
    for (init, rep, close, repc, expected) in shapes {
        let n = (1..=200)
            .rev()
            .find(|&n| parses(&gencode(init, rep, close, repc, n)))
            .unwrap();
        // 98 for functions in arguments, which take two levels each.
        assert!(n >= 98, "{init:?} {rep:?} ×{n}");
        let src = gencode(init, rep, close, repc, n);
        assert_eq!(
            try_compile(src).as_deref(),
            expected,
            "{init:?} {rep:?} ×{n}"
        );
    }
}

/// Long operator and suffix chains are flat in the tree and compiled in
/// loops, so 100 000 operands, suffixes or statements compile on a 2 MiB
/// stack. `and` and `or` chains have 10 000 operands: each operand walks the
/// jump list to its end (`luaK_concat`), which is quadratic in the reference
/// too.
#[test]
fn long_flat_chains_compile() {
    const N: usize = 100_000;
    const N_JUMPS: usize = 10_000;
    let chains = [
        format!("x = 1{}", " + 1".repeat(N)),
        format!("local a = ...; x = a{}", " + a".repeat(N)),
        format!("local a = ...; x = a{}", " and a".repeat(N_JUMPS)),
        format!("local a = ...; x = a{}", " or a".repeat(N_JUMPS)),
        format!("local a = ...; if a{} then x = 1 end", " == a".repeat(N)),
        format!("x = a{}", ".x".repeat(N)),
        format!("x = a{}", "[1]".repeat(N)),
        format!("f{}", "()".repeat(N)),
        format!("a{}", ":m()".repeat(N)),
        "x = 1\n".repeat(N),
        "local x = 1\n".repeat(150) + &"x = x + 1\n".repeat(N),
    ];
    for src in chains {
        let start: String = src.chars().take(24).collect();
        assert_eq!(try_compile(src), None, "{start:?}");
    }
}

// ---------------------------------------------------------------------------
// Jumps

/// A `for` loop whose body is longer than `MAXARG_Bx` instructions cannot
/// encode its `FORPREP`/`TFORPREP` jump (`fixforjump`). Each `a = 1` is one
/// instruction; the generic loop also has its `TFORCALL`, so it reaches the
/// limit one statement earlier. `lua5.5` reports the error at the line of
/// the closing `end`, with `near 'end'`; we report the line of the last
/// statement (the known deviation of limit errors).
#[test]
fn control_structure_too_long() {
    let looped = |head: &str, n: usize| format!("local a\n{head}\n{}end\n", "a = 1\n".repeat(n));
    let numeric = "for i = 1, 2 do";
    let generic = "for k in next, a do";
    assert_eq!(try_compile(looped(numeric, 131_070)), None);
    assert_eq!(
        try_compile(looped(numeric, 131_071)).as_deref(),
        Some("stdin:131073: control structure too long")
    );
    assert_eq!(try_compile(looped(generic, 131_069)), None);
    assert_eq!(
        try_compile(looped(generic, 131_070)).as_deref(),
        Some("stdin:131072: control structure too long")
    );
}

/// Each `local` in a block adds an entry to the function's debug
/// information, which block scopes do not reuse. More than `SHRT_MAX`
/// (32767) of them fail while compiling, as `luaM_growvector` does in the
/// reference.
#[test]
fn too_many_local_debug_variables() {
    let src = "do local a end\n".repeat(32_768);
    assert_eq!(
        try_compile(src).as_deref(),
        Some("too many local variables (limit is 32767)")
    );
}
