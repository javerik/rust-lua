//! Nesting limits, the local-variable limit and long inputs (#29, #59).
//!
//! Every test runs in a thread with a 2 MiB stack, so they also check that
//! the parser, the printer and dropping the tree stay within that stack in a
//! debug build: nesting is limited to 200 levels (`C stack overflow`), and
//! long chains are stored flat (see [`ast`](crate::parse::ast)).

extern crate std;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::*;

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

/// Parses `src`, prints it and drops the tree. Returns the error message,
/// or `None` on success.
fn try_parse(src: String) -> Option<String> {
    on_small_stack(move || match parse(Lexer::new(src.as_bytes(), b"=t")) {
        Ok(block) => {
            let printed = print(&block);
            assert!(!printed.is_empty() || src.trim().is_empty());
            drop(block);
            None
        }
        Err(err) => Some(err.to_string()),
    })
}

/// `testrep` in `errors.lua:713-726`: `init .. rep:rep(n) .. close ..
/// repc:rep(n)`.
fn gencode(init: &str, rep: &str, close: &str, repc: &str, n: usize) -> String {
    format!("{init}{}{close}{}", rep.repeat(n), repc.repeat(n))
}

/// The `testrep` shapes of `errors.lua:728-741` whose 500-level form fails
/// in the parser.
const NESTING: &[(&str, &str, &str, &str)] = &[
    ("local a; a", ",a", "= 1", ",1"),
    ("local a; a=", "{", "0", "}"),
    ("return ", "(", "2", ")"),
    (
        "local function a (x) return x end; return ",
        "a(",
        "2.2",
        ")",
    ),
    ("", "do ", "", " end"),
    ("", "while a do ", "", " end"),
    ("local a; ", "if a then else ", "", " end"),
    ("", "function foo () ", "", " end"),
    ("local a = ''; return ", "a..", "'a'", ""),
    ("local a = 1; return ", "a^", "a", ""),
    // Not in `errors.lua`, but also nested by the reference.
    ("return ", "- ", "x", ""),
    ("return ", "not ", "x", ""),
    ("x = ", "a:m(", "", ")"),
];

/// The `local` shapes of `errors.lua:728-730`. Their 500-level form parses;
/// the compiler reports too many registers, like `lua5.5`
/// (`compile/tests/limits.rs`).
const LOCALS: &[(&str, &str, &str, &str)] = &[
    ("local a", ",a", ";", ""),
    ("local a", ",a", "= 1", ",1"),
    ("local a", ",a", "= f()", ""),
];

#[test]
fn hundred_levels_parse() {
    for &(init, rep, close, repc) in NESTING.iter().chain(LOCALS) {
        let src = gencode(init, rep, close, repc, 100);
        assert_eq!(try_parse(src), None, "{init:?} {rep:?}");
    }
}

#[test]
fn five_hundred_levels_overflow() {
    for &(init, rep, close, repc) in NESTING {
        let src = gencode(init, rep, close, repc, 500);
        assert_eq!(
            try_parse(src).as_deref(),
            Some("C stack overflow"),
            "{init:?} {rep:?}"
        );
    }
}

#[test]
fn functions_in_arguments_count_two_levels() {
    // Each `f(function() … end)` is a statement and an expression, so it
    // takes two levels. `lua5.5` parses 98 of them and fails at 99.
    let shape = |n| gencode("", "f(function() ", "", " end)", n);
    assert_eq!(try_parse(shape(98)), None);
    assert_eq!(try_parse(shape(100)).as_deref(), Some("C stack overflow"));
}

#[test]
fn long_local_lists_parse() {
    for &(init, rep, close, repc) in LOCALS {
        let src = gencode(init, rep, close, repc, 500);
        assert_eq!(try_parse(src), None, "{init:?} {rep:?}");
    }
}

// ---------------------------------------------------------------------------
// Local variables (`errors.lua:769-777`)

/// `errors.lua:769-777`: 201 locals in a function on line 2, with no `end`.
/// The reference raises the limit while parsing (`adjustlocalvars`), before
/// it misses the `end`; the parser must report the same message, line and
/// token.
#[test]
fn local_variable_limit_before_a_syntax_error() {
    let mut src = String::from("\nfunction foo ()\n  local ");
    for j in 1..=200 {
        src.push_str(&format!("a{j}, "));
    }
    src.push_str("b\n");
    assert_eq!(
        try_parse(src).as_deref(),
        Some("t:4: too many local variables (limit is 200) in function at line 2 near <eof>")
    );
}

/// 200 locals are allowed; 201 are not, in the main function and in a
/// nested one.
#[test]
fn local_variable_limit() {
    let names = |n: usize| {
        (1..=n)
            .map(|j| format!("a{j}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    assert_eq!(try_parse(format!("local {}", names(200))), None);
    assert_eq!(
        try_parse(format!("local {}", names(201))).as_deref(),
        Some("t:1: too many local variables (limit is 200) in main function near <eof>")
    );
    assert_eq!(
        try_parse(format!("function foo () local {} end", names(200))),
        None
    );
    assert_eq!(
        try_parse(format!("function foo () local {} end", names(201))).as_deref(),
        Some("t:1: too many local variables (limit is 200) in function at line 1 near 'end'")
    );
}

/// Locals of nested functions and of finished blocks do not count. A last
/// `<const>` variable that may be a compile-time constant is not counted
/// either, so the parser never fails where the compiler does not.
#[test]
fn local_variable_limit_counts_scopes() {
    let names = |n: usize| {
        (1..=n)
            .map(|j| format!("a{j}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let nested = format!(
        "local function f () local {} end\nlocal function g () local {} end",
        names(200),
        names(200)
    );
    assert_eq!(try_parse(nested), None);
    let blocks = format!("do local {} end\ndo local {} end", names(200), names(200));
    assert_eq!(try_parse(blocks), None);
    // 201 `<const>` variables with constant values: the last one may be a
    // compile-time constant, so the parser stays at 200.
    let consts = (1..=201)
        .map(|j| format!("c{j} <const>"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = (0..201).map(|_| "1").collect::<Vec<_>>().join(", ");
    assert_eq!(try_parse(format!("local {consts} = {values}")), None);
}

#[test]
fn just_below_the_limit() {
    // The deepest nesting that parses: `return` counts one statement level
    // and each parenthesis one expression level.
    let ok = gencode("return ", "(", "x", ")", 197);
    assert_eq!(try_parse(ok), None);
    let too_deep = gencode("return ", "(", "x", ")", 198);
    assert_eq!(try_parse(too_deep).as_deref(), Some("C stack overflow"));
}

#[test]
fn custom_nesting_limit() {
    let ok = gencode("return ", "(", "x", ")", 17);
    assert!(
        crate::parse::parse_with_limit(Lexer::new(ok.as_bytes(), b"=t"), 20).is_ok(),
        "17 parens fit within limit 20"
    );
    let too_deep = gencode("return ", "(", "x", ")", 18);
    let err =
        crate::parse::parse_with_limit(Lexer::new(too_deep.as_bytes(), b"=t"), 20).unwrap_err();
    assert_eq!(err.message(), b"C stack overflow");

    let zero_err = crate::parse::parse_with_limit(Lexer::new(b"return 1", b"=t"), 0).unwrap_err();
    assert_eq!(zero_err.message(), b"C stack overflow");
}

#[test]
fn long_flat_chains() {
    const N: usize = 100_000;
    let sum = format!("x = 1{}", " + 1".repeat(N));
    let fields = format!("x = a{}", ".x".repeat(N));
    let calls = format!("f{}", "()".repeat(N));
    let mut stats = String::new();
    for _ in 0..N {
        stats.push_str("x = 1\n");
    }
    for src in [sum, fields, calls, stats] {
        let start: String = src.chars().take(12).collect();
        assert_eq!(try_parse(src), None, "{start:?}");
    }
}

#[test]
fn long_flat_chain_shape() {
    // A `+` chain is one `Binary` node with all operands as children, so the
    // printed tree stays three levels deep however long the chain is.
    let printed = on_small_stack(|| {
        let src = format!("return 1{}", " + 1".repeat(1000));
        print(&parse(Lexer::new(src.as_bytes(), b"=t")).unwrap())
    });
    let max_indent = printed
        .lines()
        .map(|l| l.len() - l.trim_start().len())
        .max();
    assert_eq!(max_indent, Some(6), "{printed}");
}
