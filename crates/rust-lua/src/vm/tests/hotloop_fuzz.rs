//! Random differential testing of the `jit` hot-loop tier (#126).
//!
//! A deterministic generator writes random Lua programs whose loops cover
//! every accelerated shape: numeric `for` loops with arithmetic bodies
//! (#127), numeric `for` loops over table array parts (#123), nested numeric
//! `for` loops over array parts (#139), `while` and `repeat ... until` loops
//! (#124), and generic `for` loops over `ipairs`, `pairs` and `next` (#125). The programs include integer wrap-around,
//! float NaN, infinities and signed zeros, integer/float mixes and type
//! changes between calls, `//` and `%` by zero and by constant divisors
//! (negative, `math.mininteger`, powers of two, large odd), out-of-array
//! indices, holes and borders, metatables (`__index`, `__newindex`, `__len`)
//! set between calls, `break` and `goto continue`, traversal of tables that
//! the loop body modifies, and count hooks. Every loop is bounded.
//!
//! Each program runs twice in one process with the same string hash seed:
//! once with the hot-loop tier switched off (`Heap::hotloops_off`, the plain
//! interpreter) and once with it on. Output, error message and the exact
//! byte accounting must agree. A fixed-seed subset runs in
//! `cargo xtask ci test` (through the `jit` libtest run); the ignored
//! [`random_hot_loops_long_run`] runs any number of programs and, with
//! `RUST_LUA_HOTLOOP_FUZZ_LUA` set, also compares portable programs (no
//! dependence on hash order) with a reference `lua5.5`:
//!
//! ```sh
//! RUST_LUA_HOTLOOP_FUZZ=2000 RUST_LUA_HOTLOOP_FUZZ_SEED=1000 \
//! RUST_LUA_HOTLOOP_FUZZ_LUA=/usr/bin/lua5.5 \
//!   cargo test -p rust-lua --features jit --release --lib -- --ignored random_hot_loops
//! ```

use alloc::format;
use alloc::string::String;

use super::{GcMode, Output, State, open_libs};
use crate::heap::HeapConfig;
use crate::value::Value;

/// Programs checked by the fixed-seed CI test.
const CI_CASES: u64 = 300;

/// `splitmix64`: small, deterministic and good enough for test generation.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// `true` with probability `percent` / 100.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len())]
    }

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

const INTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "2",
    "3",
    "7",
    "-5",
    "100",
    "1000003",
    "math.maxinteger",
    "math.mininteger",
    "(1 << 62)",
    "-(1 << 31)",
];
const FLOATS: &[&str] = &[
    "0.5", "-0.0", "1.25", "3.0", "-2.5", "0.1", "1e300", "-1e-300", "(1/0)", "(-1/0)", "(0/0)",
];
const ARITH: &[&str] = &["+", "-", "*", "+", "-", "*", "/", "//", "%", "^"];
const BITWISE: &[&str] = &["&", "|", "~", "<<", ">>"];
/// Constant divisors for `//` and `%` (#124's `ConstDiv`).
const DIVISORS: &[&str] = &[
    "1",
    "-1",
    "2",
    "16",
    "-8",
    "3",
    "7",
    "-13",
    "1000003",
    "2147483647",
    "math.maxinteger",
    "math.mininteger",
];
/// Loop trip counts around `HOT_THRESHOLD` (64) and `BATCH_LIMIT` (4096).
const TRIPS: &[i64] = &[0, 1, 5, 63, 64, 65, 200, 1000, 4097, 6000];
/// Trip counts for the debug-build CI subset: still past `HOT_THRESHOLD`.
const TRIPS_SMALL: &[i64] = &[0, 1, 5, 63, 64, 65, 100, 130];

struct Gen {
    rng: Rng,
    src: String,
    /// Avoid output that depends on hash order, so `lua5.5` (with its own
    /// random seed) prints the same.
    portable: bool,
    /// Use [`TRIPS_SMALL`] (CI in a debug build) instead of [`TRIPS`].
    small: bool,
}

impl Gen {
    fn trips(&mut self) -> i64 {
        let trips = if self.small { TRIPS_SMALL } else { TRIPS };
        trips[self.rng.below(trips.len())]
    }

    fn line(&mut self, s: &str) {
        self.src.push_str(s);
        self.src.push('\n');
    }

    fn constant(&mut self) -> String {
        if self.rng.chance(70) {
            String::from(self.rng.pick(INTS))
        } else {
            String::from(self.rng.pick(FLOATS))
        }
    }

    fn operand(&mut self, vars: &[&str]) -> String {
        if self.rng.chance(70) {
            String::from(self.rng.pick(vars))
        } else {
            self.constant()
        }
    }

    /// A random arithmetic/bitwise expression over `vars`.
    fn expr(&mut self, vars: &[&str]) -> String {
        let a = self.operand(vars);
        match self.rng.below(10) {
            0 => format!("-({a})"), // `--5` would be a comment
            1 if self.rng.chance(40) => format!("~({a})"),
            2 => {
                let d = self.rng.pick(DIVISORS);
                let op = self.rng.pick(&["//", "%"]);
                format!("{a} {op} {d}")
            }
            3 if self.rng.chance(50) => {
                let b = self.operand(vars);
                let op = self.rng.pick(BITWISE);
                format!("{a} {op} {b}")
            }
            _ => {
                let b = self.operand(vars);
                let op = self.rng.pick(ARITH);
                format!("{a} {op} {b}")
            }
        }
    }

    /// Wraps the calls of `run` in an optional count hook.
    fn calls(&mut self, tag: &str, call: &str, results: &str, between: &[String]) {
        // Portable programs draw count hooks too: rust-lua counts generic
        // `for` steps like `lvm.c` since #132.
        let hook = self.rng.chance(12);
        if hook {
            let count = self.rng.pick(&["1", "7", "100", "1000"]);
            self.line("local hc = 0");
            self.line(&format!(
                "debug.sethook(function() hc = hc + 1 end, \"\", {count})"
            ));
        }
        let reps = self.rng.range(1, 4);
        self.line(&format!("for r = 1, {reps} do"));
        self.line(&format!("  local ok, {results} = pcall({call})"));
        let fs: String = results.split(", ").map(|r| format!(", F({r})")).collect();
        self.line(&format!("  print(\"{tag}\", r, ok{fs})"));
        if !between.is_empty() {
            self.line("  if r == 1 then");
            for b in between {
                self.line(&format!("    {b}"));
            }
            self.line("  end");
        }
        self.line("end");
        if hook {
            self.line("debug.sethook()");
            self.line("print(\"hooks\", hc)");
        }
    }

    /// Numeric `for` with a straight-line arithmetic body (#127).
    fn numeric_for(&mut self) {
        let float = self.rng.chance(30);
        let (start, stop, step) = if float {
            let step = self.rng.pick(&["0.25", "0.5", "-0.5", "1.5"]);
            let trips = self.trips();
            if step.starts_with('-') {
                (String::from("0.5"), format!("{}.5", -trips / 2), step)
            } else {
                (String::from("0.5"), format!("{}.5", trips / 2), step)
            }
        } else {
            let step = self.rng.pick(&["1", "1", "2", "-1", "-3", "7"]);
            let trips = self.trips();
            let start = self.rng.range(-5, 5);
            let s: i64 = step.parse().unwrap_or(1);
            (format!("{start}"), format!("{}", start + trips * s), step)
        };
        let vars = ["a", "b", "c", "i"];
        let (ia, ib, ic) = (self.constant(), self.constant(), self.constant());
        self.line("do");
        self.line("local function run(a, b, c)");
        self.line(&format!("  for i = {start}, {stop}, {step} do"));
        for _ in 0..self.rng.range(1, 4) {
            let dst = self.rng.pick(&["a", "b", "c"]);
            let e = self.expr(&vars);
            self.line(&format!("    {dst} = {e}"));
        }
        self.line("  end");
        self.line("  return a, b, c");
        self.line("end");
        // A type change between calls: the entry guards must notice.
        let between = if self.rng.chance(30) {
            alloc::vec![format!("ia = {}", self.constant())]
        } else {
            alloc::vec![]
        };
        self.line(&format!("local ia, ib, ic = {ia}, {ib}, {ic}"));
        self.calls("nf", "run, ia, ib, ic", "x, y, z", &between);
        self.line("end");
    }

    /// Fills table `name` with `n` array elements in a random style.
    fn fill_array(&mut self, name: &str, n: i64) {
        self.line(&format!("local {name} = {{}}"));
        match self.rng.below(4) {
            0 => self.line(&format!("for i = 1, {n} do {name}[i] = i end")),
            1 => self.line(&format!(
                "for i = 1, {n} do {name}[i] = (i % 5 == 0) and (i + 0.5) or i end"
            )),
            2 => self.line(&format!("for i = 1, {n} do {name}[i] = -i * 3 end")),
            _ => self.line(&format!("for i = 1, {n} do {name}[i] = i * 0.25 end")),
        }
    }

    /// Numeric `for` over table array parts (#123).
    fn array_for(&mut self) {
        let n = self.trips().max(1);
        self.line("do");
        self.fill_array("t", n);
        self.fill_array("u", n);
        let (lo, hi) = if self.rng.chance(20) {
            (1, n + self.rng.range(1, 3)) // reads past the border
        } else if self.rng.chance(10) {
            (0, n) // key 0 lives in the hash part
        } else {
            (1, n)
        };
        let down = self.rng.chance(15);
        self.line("local function run(s)");
        if down {
            self.line(&format!("  for i = {hi}, {lo}, -1 do"));
        } else {
            self.line(&format!("  for i = {lo}, {hi} do"));
        }
        for _ in 0..self.rng.range(1, 3) {
            let stmt = match self.rng.below(7) {
                0 | 1 => String::from("s = s + t[i]"),
                2 => format!(
                    "t[i] = t[i] * {} + 1",
                    self.rng.pick(&["2", "-1", "3", "0.5"])
                ),
                3 => format!("t[i] = {}", self.expr(&["s", "i"])),
                4 => String::from("u[i] = t[i]"),
                5 => String::from("s = s + #t"),
                _ => format!("s = s ~ (i {} 1)", self.rng.pick(&["+", "*"])),
            };
            self.line(&format!("    {stmt}"));
        }
        self.line("  end");
        self.line("  return s");
        self.line("end");
        let k = self.rng.range(1, n);
        let between = match self.rng.below(8) {
            0 => alloc::vec![String::from(
                "setmetatable(t, {__index = function() return 1 end})"
            )],
            1 => alloc::vec![String::from(
                "setmetatable(t, {__newindex = function(tt, kk, vv) rawset(tt, kk, vv) end})"
            )],
            2 => alloc::vec![String::from(
                "setmetatable(t, {__len = function() return 3 end})"
            )],
            3 => alloc::vec![format!("t[{k}] = nil")],
            4 => alloc::vec![format!("t[{k}] = 0.5")],
            5 => alloc::vec![String::from("t[#t + 1] = 1")],
            _ => alloc::vec![],
        };
        self.calls("ar", "run, 0", "s", &between);
        self.line(&format!("print(\"t\", dumpi(t, {}))", n + 2));
        self.line(&format!("print(\"u\", dumpi(u, {n}))"));
        self.line("end");
    }

    /// Nested numeric `for` loops over a table array part, the shapes #139
    /// folds: an outer loop around one inner array loop.
    fn nested_for(&mut self) {
        let n = self.trips().max(1);
        self.line("do");
        self.fill_array("t", n);
        let (lo, hi) = if self.rng.chance(15) {
            (1, n + self.rng.range(1, 3)) // past the border
        } else if self.rng.chance(10) {
            (0, n) // key 0 lives in the hash part
        } else {
            (1, n)
        };
        let outer = self.rng.range(0, 6);
        let (o_start, o_stop, o_step) = match self.rng.below(3) {
            0 => (1, outer, 1),
            1 => (2 * outer, 1, -2),
            _ => (-3, outer * 3 - 3, 3),
        };
        self.line("local function run(s, k)");
        self.line(&format!("  for o = {o_start}, {o_stop}, {o_step} do"));
        if self.rng.chance(15) {
            self.line(&format!("    for i = {hi}, {lo}, -1 do"));
        } else {
            self.line(&format!("    for i = {lo}, {hi} do"));
        }
        let stmt = match self.rng.below(8) {
            0 => String::from("s = s + t[i]"),
            1 => String::from("s = s - t[i]"),
            2 => String::from(self.rng.pick(&[
                "t[i] = i + o",
                "t[i] = o",
                "t[i] = 3 * i - o",
                "t[i] = k",
                "t[i] = o - i",
            ])),
            3 => String::from("t[i] = t[i] + o"),
            4 => format!(
                "t[i] = t[i] * {} + {}",
                self.rng.pick(&["2", "-1", "3", "k", "0.5"]),
                self.rng.pick(&["o", "1", "k"])
            ),
            5 => String::from("t[i] = t[i] - k"),
            6 => String::from("t[i] = t[i] * -7 + o"),
            _ => String::from("t[i] = t[i] * 2"),
        };
        self.line(&format!("      {stmt}"));
        self.line("    end");
        self.line("  end");
        self.line("  return s");
        self.line("end");
        let k = self.rng.range(1, n);
        let between = match self.rng.below(7) {
            0 => alloc::vec![String::from(
                "setmetatable(t, {__index = function() return 1 end})"
            )],
            1 => alloc::vec![String::from(
                "setmetatable(t, {__newindex = function(tt, kk, vv) rawset(tt, kk, vv) end})"
            )],
            2 => alloc::vec![format!("t[{k}] = nil")],
            3 => alloc::vec![format!("t[{k}] = 0.5")],
            4 => alloc::vec![format!("t[{k}] = \"{k}\"")],
            _ => alloc::vec![],
        };
        let arg = self.constant();
        self.calls("ns", &format!("run, 0, {arg}"), "s", &between);
        self.line(&format!("print(\"t\", dumpi(t, {}))", n + 2));
        self.line("end");
    }

    /// `while` and `repeat ... until` loops (#124).
    fn while_loop(&mut self) {
        let trips = self.trips();
        let limit = match self.rng.below(5) {
            0 => format!("{trips}.5"),
            1 if self.rng.chance(30) => String::from("(0/0)"),
            _ => format!("{trips}"),
        };
        let step = self.rng.pick(&["1", "1", "2", "0.5", "3"]);
        let vars = ["s", "i"];
        self.line("do");
        self.line("local function run(n, s)");
        let i0 = self.rng.range(-3, 3);
        self.line(&format!("  local i = {i0}"));
        match self.rng.below(4) {
            0 => {
                // `not (i >= n)` needs `n == n`: it never ends on a NaN limit.
                let cond = self
                    .rng
                    .pick(&["i < n", "i <= n", "n > i", "n == n and not (i >= n)"]);
                self.line(&format!("  while {cond} do"));
                let e = self.expr(&vars);
                self.line(&format!("    s = {e}"));
                if self.rng.chance(30) {
                    let lim = self.rng.pick(&["1000", "100000", "1e9"]);
                    self.line(&format!("    if s > {lim} then break end"));
                }
                self.line(&format!("    i = i + {step}"));
                self.line("  end");
            }
            1 => {
                self.line("  repeat");
                let e = self.expr(&vars);
                self.line(&format!("    s = {e}"));
                self.line(&format!("    i = i + {step}"));
                let cond = self.rng.pick(&["i >= n", "i > n", "not (i < n)"]);
                // `i ~= i` stops a NaN limit on the first pass.
                self.line(&format!("  until {cond} or n ~= n"));
            }
            2 => {
                self.line("  while i < n do");
                self.line("    i = i + 1");
                let m = self.rng.pick(&["2", "3", "7"]);
                self.line(&format!("    if i % {m} == 0 then goto continue end"));
                let e = self.expr(&vars);
                self.line(&format!("    s = {e}"));
                self.line("    ::continue::");
                self.line("  end");
            }
            _ => {
                // A modular recurrence with a constant divisor.
                let d = self.rng.pick(DIVISORS);
                let mul = self.rng.pick(&["3", "31", "-7", "1103515245"]);
                let op = self.rng.pick(&["%", "//"]);
                self.line("  while i < n do");
                self.line(&format!("    s = (s * {mul} + i) {op} {d}"));
                self.line("    i = i + 1");
                self.line("  end");
            }
        }
        self.line("  return i, s");
        self.line("end");
        let s0 = self.constant();
        let between = if self.rng.chance(25) {
            alloc::vec![format!(
                "lim = {}",
                self.rng.pick(&["100.5", "70", "(0/0)", "-1"])
            )]
        } else {
            alloc::vec![]
        };
        self.line(&format!("local lim = {limit}"));
        self.calls("wl", &format!("run, lim, {s0}"), "i, s", &between);
        self.line("end");
    }

    /// Generic `for` over `ipairs`, `pairs` and `next` (#125).
    fn generic_for(&mut self) {
        let n = self.trips();
        self.line("do");
        self.line("local t = {}");
        let style = self.rng.below(4);
        let float_vals = !self.portable && self.rng.chance(30);
        let val = if float_vals { "i + 0.25" } else { "i" };
        match style {
            0 => self.line(&format!("for i = 1, {n} do t[i] = {val} end")),
            1 => self.line(&format!(
                "for i = 1, {n} do if i % 7 ~= 0 then t[i] = {val} end end"
            )),
            2 => self.line(&format!("for i = 1, {n} do t[\"k\" .. i] = {val} end")),
            _ => {
                self.line(&format!("for i = 1, {} do t[i] = {val} end", n / 2));
                self.line(&format!(
                    "for i = 1, {} do t[i * 17 + {n}] = {val} end",
                    n / 2
                ));
                self.line(&format!(
                    "for i = 1, {} do t[\"m\" .. i] = {val} end",
                    n / 4
                ));
            }
        }
        let iter = self
            .rng
            .pick(&["ipairs(t)", "pairs(t)", "next, t", "next, t, nil"]);
        self.line("local o = {}");
        self.line("for i = 1, 64 do o[i] = 0 end");
        self.line("local function run()");
        self.line("  local acc, cnt = 0, 0");
        self.line(&format!("  for k, v in {iter} do"));
        for _ in 0..self.rng.range(0, 4) {
            let stmt = match self.rng.below(9) {
                0 | 1 => String::from("acc = acc + v"),
                2 => String::from("cnt = cnt + 1"),
                // Mixing `~` and `+` depends on the traversal order.
                3 if !self.portable => String::from("acc = acc ~ (cnt + 1)"),
                4 => String::from("t[k] = v + 1"), // existing key: allowed
                5 => String::from("o[cnt % 64 + 1] = o[cnt % 64 + 1] + 1"),
                6 if !self.portable => String::from("o[1] = v"), // order dependent
                7 if !self.portable => {
                    format!("if cnt > {} then break end", self.rng.range(5, 300))
                }
                8 => String::from("acc = acc + #o"),
                _ => String::from("cnt = cnt + 2"),
            };
            self.line(&format!("    {stmt}"));
        }
        self.line("  end");
        self.line("  return acc, cnt");
        self.line("end");
        let between = match self.rng.below(6) {
            // Fills only small holes, so `ipairs` still ends.
            0 => alloc::vec![String::from(
                "setmetatable(t, {__index = function(_, k) if math.type(k) == 'integer' and k < 50 then return 0 end end})"
            )],
            1 => alloc::vec![String::from("t[1] = nil")],
            2 => alloc::vec![String::from("t.extra = 5")],
            _ => alloc::vec![],
        };
        self.calls("gf", "run", "acc, cnt", &between);
        self.line("print(\"t\", dumpk(t))");
        self.line("print(\"o\", dumpi(o, 64))");
        self.line("end");
    }

    fn program(seed: u64, portable: bool, small: bool) -> String {
        let mut g = Gen {
            rng: Rng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ 0x1234_5678),
            src: String::new(),
            portable,
            small,
        };
        g.line(PRELUDE);
        for _ in 0..g.rng.range(2, 4) {
            match g.rng.below(5) {
                0 => g.numeric_for(),
                1 => g.array_for(),
                2 => g.while_loop(),
                3 => g.nested_for(),
                _ => g.generic_for(),
            }
        }
        g.src
    }
}

/// Formatting helpers: exact floats (`%.17g`, NaN without its sign), tables
/// by type, and table dumps that do not depend on hash order.
const PRELUDE: &str = r#"local function F(x)
  if math.type(x) == "float" then
    if x ~= x then return "nan" end
    return string.format("%.17g", x)
  elseif type(x) == "table" then return "tbl"
  end
  return tostring(x)
end
local function dumpi(t, n)
  local o = {}
  for i = 1, n do o[#o + 1] = F(rawget(t, i)) end
  return table.concat(o, ",")
end
local function dumpk(t)
  local ks = {}
  for k in next, t do ks[#ks + 1] = k end
  table.sort(ks, function(a, b)
    local ta, tb = type(a), type(b)
    if ta ~= tb then return ta < tb end
    return a < b
  end)
  local o = {}
  for _, k in ipairs(ks) do o[#o + 1] = F(k) .. "=" .. F(rawget(t, k)) end
  return table.concat(o, ",")
end"#;

/// Runs `src` once and returns its output and error, checking the byte
/// accounting like `run_mode`.
fn run(src: &str, seed: u64, jit: bool, mode: GcMode) -> (String, Option<String>) {
    let mut state = State {
        output: Output::Buffer(alloc::vec::Vec::new()),
        ..State::new(HeapConfig { seed: Some(seed) })
    };
    state.heap.hotloops_off = !jit;
    mode.apply(&mut state);
    open_libs(&mut state);
    let f = super::load(&mut state, src);
    let result = state.call_function(Value::LuaFunction(f), &[]);
    let error = result
        .err()
        .map(|e| String::from_utf8_lossy(&state.error_message(&e)).into_owned());
    state.heap.sync_running_thread(&state.thread);
    assert_eq!(
        state.heap.total_bytes(),
        state.heap.recount_bytes() + crate::heap::HeapObject::extra_bytes(&state.thread),
        "byte accounting drifted (jit = {jit}, {mode:?}) for:\n{src}"
    );
    let Output::Buffer(buf) = &state.output else {
        unreachable!("the output was set to a buffer")
    };
    (String::from_utf8_lossy(buf).into_owned(), error)
}

/// Checks one generated program: interpreter vs. hot-loop tier.
fn check_case(case: u64, portable: bool, small: bool) -> String {
    let src = Gen::program(case, portable, small);
    // Most cases run with the normal collector; every eighth small one also
    // with a collection at every safe point (missing roots, barriers).
    let modes: &[GcMode] = if small && case % 8 == 0 {
        &[GcMode::Normal, GcMode::Stress]
    } else {
        &[GcMode::Normal]
    };
    for &mode in modes {
        let plain = run(&src, case, false, mode);
        let tiered = run(&src, case, true, mode);
        assert_eq!(
            plain, tiered,
            "hot-loop tier differs from the interpreter (case {case}, {mode:?}) for:\n{src}"
        );
    }
    src
}

#[test]
fn random_hot_loops_match_the_interpreter() {
    for case in 0..CI_CASES {
        check_case(case, case % 2 == 0, true);
    }
}

#[test]
fn generator_is_deterministic_and_covers_every_shape() {
    let mut all = String::new();
    for case in 0..CI_CASES {
        let a = Gen::program(case, false, false);
        assert_eq!(a, Gen::program(case, false, false));
        all.push_str(&a);
    }
    for needle in [
        "for i = ",        // numeric for (#127, #123)
        "s = s + t[i]",    // array read (#123)
        "for o = ",        // nested loops (#139)
        "while ",          // while (#124)
        "repeat",          // repeat (#124)
        "goto continue",   // continue (#124)
        "ipairs(t)",       // generic for (#125)
        "pairs(t)",        // generic for (#125)
        "next, t",         // generic for (#125)
        "setmetatable(t",  // metatables between calls
        "debug.sethook",   // count hooks
        "math.mininteger", // wrap-around
        "(0/0)",           // NaN
    ] {
        assert!(
            all.contains(needle),
            "no generated program contains {needle:?}"
        );
    }
}

/// Long run: `RUST_LUA_HOTLOOP_FUZZ` programs from `RUST_LUA_HOTLOOP_FUZZ_SEED`
/// (default 1000); with `RUST_LUA_HOTLOOP_FUZZ_LUA`, portable programs are also
/// compared with that `lua5.5` (`lua5.5 -`, chunk name `stdin`).
#[cfg(feature = "std")]
#[test]
#[ignore = "long run; see the module docs"]
fn random_hot_loops_long_run() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let count: u64 = std::env::var("RUST_LUA_HOTLOOP_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let start: u64 = std::env::var("RUST_LUA_HOTLOOP_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let lua = std::env::var("RUST_LUA_HOTLOOP_FUZZ_LUA").ok();
    for case in start..start + count {
        std::eprintln!("case {case}");
        if std::env::var_os("RUST_LUA_HOTLOOP_FUZZ_PRINT").is_some() {
            std::eprintln!(
                "{}",
                Gen::program(case, lua.is_some() || case % 2 == 0, false)
            );
        }
        let portable = lua.is_some() || case % 2 == 0;
        let src = check_case(case, portable, false);
        let Some(lua) = &lua else { continue };
        let mut child = Command::new(lua)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run the reference Lua");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(src.as_bytes())
            .expect("write the program");
        let out = child.wait_with_output().expect("reference Lua output");
        let expected_out = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let expected_err = stderr
            .lines()
            .next()
            .map(|l| String::from(l.split_once(": ").map_or(l, |(_, rest)| rest)));
        let (got_out, got_err) = run(&src, case, true, GcMode::Normal);
        assert_eq!(
            (got_out, got_err),
            (expected_out, expected_err),
            "hot-loop tier differs from {lua} (case {case}) for:\n{src}"
        );
    }
}
