# luallaby and the Lua 5.5.1 test suite

luallaby 0.1.0 ran the official Lua 5.5.1 test suite with the harness of rust-lua's required
`lua-tests` CI job, on 2026-12-16:

```sh
cargo xtask lua-tests --lua <path to luallaby>   # luallaby 0.1.0
cargo xtask lua-tests --release                  # rust-lua 2.1.0
cargo xtask lua-tests --lua /usr/bin/lua5.4      # Lua 5.4.9, for scale
```

Every top-level file of the suite runs in its own process, with a time limit of 300 s, and passes
when the interpreter exits successfully; `all.lua`, the suite's own driver, runs last. All three
interpreters got the same [skip list](../../tests/lua-5.5/skip.txt): two helper modules and
`heavy.lua` do not run, and the few lines that need the suite's C libraries are blanked. luallaby
implements Lua 5.4, so the reference Lua 5.4.9 shows what the same suite does to any 5.4
interpreter.

| Interpreter | Passed | Failed | Skipped |
|---|---:|---:|---:|
| rust-lua 2.1.0 | **31** | 0 | 3 |
| luallaby 0.1.0 | **5** | 26 | 3 |
| Lua 5.4.9 (reference C, Lua 5.4) | **6** | 25 | 3 |

A file stops at its first error, so a failed file shows only that error: most of luallaby's stop
within the first lines, at Lua 5.5 syntax, and test nothing else. These results show which
Lua 5.5 features luallaby lacks, not how well it implements Lua 5.4; its README says it passes the
Lua 5.4.6 test suite, which this comparison did not check.

## Why luallaby fails

| Cause | Files |
|---|---:|
| `global` declarations (Lua 5.5), in the file or in a helper module it loads | 17 |
| Named vararg parameters, `function f (a, ...t)` (Lua 5.5) | 2 |
| Library additions of Lua 5.5: `collectgarbage("param")`, `table.create` | 2 |
| Behaviour changes of Lua 5.5: `error()` without a value, `LUA_PATH_5_5`, `string.pack` sizes | 3 |
| **Deviation from Lua 5.4**: `collectgarbage("step")` without a size raises an error | 2 |

The last row is the only one that Lua 5.4.9 passes: `collectgarbage("step")` takes an optional
size in Lua 5.4 and 5.5, while luallaby fails with `bad argument #2 to 'collectgarbage' (value
expected)`.

## Per file

| File | rust-lua | luallaby | Lua 5.4.9 | Where luallaby stops | Cause |
|---|:-:|:-:|:-:|---|---|
| `all.lua` | pass | fail | fail | `all.lua:5`: `global <const> *` | `global` |
| `api.lua` | pass | pass | pass | | |
| `attrib.lua` | pass | pass | fail¹ | | |
| `big.lua` | pass | pass | pass | | |
| `bitwise.lua` | pass | fail | fail | `bwcoercion.lua:7` (loaded by `require`): `global none` | `global` |
| `calls.lua` | pass | fail | fail | `calls.lua:4`: `global <const> *` | `global` |
| `closure.lua` | pass | fail | fail | `closure.lua:4`: `global <const> *` | `global` |
| `code.lua` | pass | fail | fail | `code.lua:4`: `global <const> *` | `global` |
| `constructs.lua` | pass | pass | pass | | |
| `coroutine.lua` | pass | fail | fail | `coroutine.lua:292`: `global <const> coroutine, string, os` | `global` |
| `cstack.lua` | pass | fail | fail | `tracegc.lua:14` (loaded by `require`): `global none` | `global` |
| `db.lua` | pass | fail | fail | `db.lua:353`: `global collectgarbage` | `global` |
| `errors.lua` | pass | fail | fail | `errors.lua:49`: `error()` must raise `"<no error object>"`; luallaby raises `nil`, as Lua 5.4 does | 5.5 behaviour |
| `events.lua` | pass | fail | pass | `events.lua:400`: `collectgarbage("step")` | **luallaby** |
| `files.lua` | pass | fail | fail | `files.lua:4`: `global <const> *` | `global` |
| `gc.lua` | pass | fail | fail | `gc.lua:31`: `collectgarbage("param", "pause", 100)`: invalid option `'param'` | 5.5 library |
| `gengc.lua` | pass | fail | pass | `gengc.lua:27`: `collectgarbage("step")` | **luallaby** |
| `goto.lua` | pass | fail | fail | `goto.lua:4`: `global <const> *` | `global` |
| `literals.lua` | pass | fail | fail | `literals.lua:6`: `global <const> *` | `global` |
| `locals.lua` | pass | fail | fail | `locals.lua:4`: `global <const> *` | `global` |
| `main.lua` | pass | fail | fail | `main.lua:144`: with `LUA_PATH_5_5=y LUA_PATH=x`, `package.path` must be `y`; luallaby reads `LUA_PATH_5_4` and prints `x` | 5.5 behaviour |
| `math.lua` | pass | fail | fail | `math.lua:9`: `global none` | `global` |
| `memerr.lua` | pass | fail | fail | `memerr.lua:129`: `local function pack (...t)` | named vararg |
| `nextvar.lua` | pass | fail | fail | `nextvar.lua:4`: `global <const> *` | `global` |
| `pm.lua` | pass | fail | fail | `pm.lua:9`: `global <const> *` | `global` |
| `sort.lua` | pass | fail | fail | `sort.lua:20`: `table.create` is `nil` | 5.5 library |
| `strings.lua` | pass | fail | fail | `strings.lua:6`: `global <const> *` | `global` |
| `tpack.lua` | pass | fail | fail | `tpack.lua:143`: a `string.pack` result too long for a size must fail with `result too long`; luallaby fails with `string expected, got nil` | 5.5 behaviour² |
| `utf8.lua` | pass | fail | fail | `utf8.lua:6`: `global <const> *` | `global` |
| `vararg.lua` | pass | fail | fail | `vararg.lua:6`: `local function f (a, ...t)` | named vararg |
| `verybig.lua` | pass | pass | pass | | |
| `bwcoercion.lua` | skip | skip | skip | | helper module |
| `heavy.lua` | skip | skip | skip | | manual stress test |
| `tracegc.lua` | skip | skip | skip | | helper module |

¹ `attrib.lua:272` expects `package.loadlib` to report `"absent"` when the suite's C test
libraries cannot be loaded. rust-lua and luallaby cannot load C code and report `"absent"`;
Lua 5.4.9 can, does not find the libraries (the harness does not build them), and reports
`"open"`. This is the test machine, not the language.

² These size checks are new in the Lua 5.5 suite; Lua 5.4.9 already stops two lines earlier, at
`tpack.lua:141`: its size parser stops partway through `c9223372036854775798` and rejects the rest
(`invalid format option '6'`).
