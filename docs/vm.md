# The virtual machine

The VM (`crates/rust-lua/src/vm/`) runs the bytecode of the compiler (see [bytecode.md](bytecode.md))
with the semantics of Lua 5.5. It is a port of the reference implementation, function by function:
each ported function names its reference counterpart in its rustdoc, and its behaviour, limits and
error messages are those of Lua 5.5.1 (the installed `lua5.5` is the authority).

The VM is crate-internal (`pub(crate)`). The embedding API (#9) wraps it and the standard libraries
(#10–#15) are registered on it. Coroutines and the `coroutine` library (#8), the base and package
libraries (#10), the `string` library (#11), the `table`, `math` and `utf8` libraries (#12) and the
debug library with its hooks (#15) are part of it.

## Structure

| File | What | Reference |
|---|---|---|
| `mod.rs` | `State` (global state and the running thread), loading a prototype (`State::load`, sharing equal string constants of one chunk as `luaX_newstring` and `lundump.c` do), the entry point (`State::call_function`), registering Rust functions | `lua_newstate`, `lua_load`, `luaT_eventname` |
| `gc.rs` | Collector safe points, roots, full collections, mode changes, finalizer calls (`GCTM`) and closing the state | `luaC_checkGC`, `luaC_fullgc`, `luaC_changemode`, `GCTM`, `luaC_freeallobjects` |
| `stack.rs` | Stack growth, shrinking and limits | `luaD_growstack`, `luaD_reallocstack`, `luaD_shrinkstack`, `luaD_checkstack` |
| `call.rs` | Calls, tail calls and returns, `__call`, varargs and vararg tables | `luaD_precall`, `luaD_pretailcall`, `luaD_poscall`, `moveresults`, `luaD_call`, `tryfuncTM`, `luaT_adjustvarargs`, `luaT_getvararg(s)`, `createvarargtab` |
| `execute.rs` | The interpreter loop, closures, numeric `for` loops | `luaV_execute`, `pushclosure`, `forprep`, `forlimit`, `floatforloop` |
| `ops.rs` | Comparison, equality, length and concatenation | `luaV_lessthan`, `luaV_lessequal`, `luaV_equalobj`, `luaV_objlen`, `luaV_concat`, `l_strcmp` |
| `meta.rs` | Metamethod lookup and calls, `__index`/`__newindex` chains | `luaT_gettmbyobj`, `luaT_trybinTM`, `luaT_callorderTM`, `luaT_tryconcatTM`, `luaV_finishget`, `luaV_finishset` |
| `close.rs` | Upvalues and to-be-closed variables | `luaF_findupval`, `luaF_closeupval`, `luaF_newtbcupval`, `luaF_close`, `prepcallclosemth` |
| `debug.rs` | Positions, error messages with variable descriptions, function names, frame information and tracebacks, for the running thread or any other (`&Thread`) | `luaG_typeerror`, `luaG_callerror`, `luaG_forerror`, `luaG_concaterror`, `luaG_opinterror`, `luaG_tointerror`, `luaG_ordererror`, `luaG_runerror`, `getobjname`, `funcnamefromcode`, `funcnamefromcall`, `getfuncname`, `lua_getstack`, `luaL_traceback` |
| `hook.rs` | Debug hooks: call, return, tail call, line and count events, and the interrupt flag | `luaD_hook`, `luaD_hookcall`, `rethook`, `luaG_tracecall`, `luaG_traceexec`, `lstop` of `lua.c` |
| `dblib.rs` | The `debug` library | `ldblib.c`, `lua_getinfo`, `luaG_findlocal`, `lua_getlocal`, `lua_setlocal`, `lua_getupvalue`, `lua_setupvalue`, `lua_upvalueid`, `lua_upvaluejoin`, `lua_sethook` |
| `error.rs` | `LuaError`, protected calls, message handlers, continuations, finishing interrupted opcodes | `luaD_throw`, `luaD_pcall`, `luaD_closeprotected`, `luaG_errormsg`, `lua_callk`, `lua_pcallk`, `unroll`, `finishCcall`, `luaV_finishOp` |
| `coroutine.rs` | Switching the running thread, resuming and closing coroutines | `lua_resume`, `resume`, `precover`, `lua_closethread`, `luaE_resetthread`, `lua_newthread`, `lua_isyieldable`, `auxresume`, `auxstatus` |
| `corolib.rs` | The `coroutine` library | `lcorolib.c` |
| `strlib/mod.rs` | The `string` library: the string metatable, the arithmetic coercion metamethods and the basic functions (`byte`, `char`, `len`, `lower`, `rep`, `reverse`, `sub`, `upper`); patterns are implemented in `strlib/pattern.rs` (#47), binary `pack`, `packsize` and `unpack` are in `strlib/pack.rs` (#49), `format` is in `strlib/format.rs` (#48) and `dump` is in `strlib/dump.rs` (#50) | `lstrlib.c` |
| `strlib/format.rs` | `string.format`: conversion validation, field padding, quoted literals and `luaL_tolstring` integration; core-only integer/decimal/hexadecimal float formatting lives in `number/format.rs` | `str_format`, `getformat`, `checkformat`, `addliteral`, `addquoted`, `quotefloat`, `lua_number2strx` |
| `strlib/pattern.rs` | Patterns: the backtracking matcher over byte slices (errors out of band, depth counted against `MAXCCALLS`), `find`, `match`, `gmatch` (state in four upvalues) and `gsub` | `match`, `singlematch`, `matchbalance`, `max_expand`, `min_expand`, `start_capture`, `end_capture`, `match_capture`, `classend`, `matchbracketclass`, `match_class`, `str_find_aux`, `gmatch_aux`, `add_s`, `add_value`, `str_gsub` |
| `tablib.rs` | The `table` library: `concat`, `create`, `insert`, `move`, `pack`, `remove`, `sort` and `unpack`, with element access through `__index`/`__newindex` and lengths through `__len`; values held while Lua code runs stay on the stack | `ltablib.c`: `checktab`, `aux_getn`, `tinsert`, `tremove`, `tmove`, `tconcat`, `tpack`, `tunpack`, `sort`, `auxsort`, `partition`, `choosePivot` |
| `mathlib.rs` | The `math` library and its xoshiro256** generator (state in a userdata upvalue of `random` and `randomseed`); float functions from the C library with `std` and from the `libm` crate without it | `lmathlib.c`: `math_*`, `nextrand`, `I2d`, `project`, `setseed`, `setrandfunc` |
| `utf8lib.rs` | The `utf8` library: `char`, `charpattern`, `codes`, `codepoint`, `len`, `offset`, strict and `lax` decoding | `lutf8lib.c`: `utf8_decode`, `u_posrelat`, `utflen`, `codepoint`, `utfchar`, `byteoffset`, `iter_aux`, `iter_codes` |
| `iolib.rs` | The `io` library (`std` only): `FILE*` userdata whose payload is a stream with C stdio's buffering (`setvbuf` modes, glibc's line buffering, read-ahead given back before writes and seeks), files, pipes (`io.popen` through `/bin/sh -c`) and the standard streams, which share `print`'s output, the warning output and `debug.debug`'s input, any of which can be a callback (`Lua::set_stdout`, `set_stderr`, `set_stdin`), with the output of `os.execute` and `io.popen(cmd, "w")` then captured by `Capture` (#63); `__gc`/`__close` close a file and `Drop` flushes one nobody closed; `io_files` lists the open files for `fflush(NULL)` | `liolib.c`: `io_*`, `f_*`, `g_read`, `read_number`, `read_line`, `g_write`, `aux_lines`, `io_readline`, `aux_close`, `createmeta`, `createstdfile`; `luaL_fileresult`, `luaL_execresult` |
| `oslib.rs` | The `os` library (`std` only): a C-locale `strftime`, `gmtime`, `localtime` and `mktime` (glibc's handling of `isdst`, gaps, folds and out-of-range seconds) with the local zone's offsets from the `jiff` crate; processes, files, the environment and `os.exit` (flushing every file, `close_state` with `close = true`) | `loslib.c`: `os_*`, `getfield`, `setallfields`, `checkoption`; glibc `strftime`, `__mktime_internal` |
| `baselib.rs` | The base library: `assert`, `collectgarbage`, `dofile`, `getmetatable`, `ipairs`, `load`, `loadfile`, `next`, `pairs`, `raw*`, `select`, `setmetatable`, `tonumber`, `tostring`, `type`, `warn`, `_G`, `_VERSION` | `lbaselib.c` |
| `loadlib.rs` | The package library: `require`, `package` (`path`, `cpath`, `loaded`, `preload`, `searchers`, `searchpath`, `config`, `loadlib`) | `loadlib.c` |
| `lauxlib.rs` | Shared `lauxlib.c` parts: argument checks, number conversions, metafields, `luaL_tolstring`, element access and lengths with metamethods, subtables, `luaL_requiref` helpers, warnings, seeds, userdata with payloads and user values and metatables registered by name | `luaL_check*`, `luaL_opt*`, `lua_tonumberx`, `lua_tointegerx`, `lua_seti`, `luaL_len`, `luaL_makeseed`, `luaL_getmetafield`, `luaL_tolstring`, `luaL_getsubtable`, `lua_warning`, `lua_newuserdatauv`, `luaL_newmetatable`, `luaL_setmetatable`, `luaL_testudata`, `luaL_checkudata`, `lua_getiuservalue`, `lua_setiuservalue` |
| `chunkload.rs` | Loading chunks for `load`/`loadfile` and the Lua searcher: text and binary chunks by their first byte, the `mode` check; only files (`loadfile`, `dofile`, the Lua searcher) skip a BOM and a `#` first line (`compile::prepare_file_source`), `load` of a string or a reader does not | `luaL_loadbufferx`, `luaL_loadfilex`, `lua_load` with a reader, `f_parser`, `checkmode` |
| `stats.rs` | The opcode execution histogram of the `opcode-stats` feature (`OpcodeStats`: per-opcode and per-pair counters, see [Opcode statistics](#opcode-statistics)) | none |
| `builtins.rs` | The primitives `print`, `assert`, `pcall`, `xpcall`, `error`, and the `lauxlib.c` error helpers | `luaB_print`, `luaB_pcall`, `luaB_xpcall`, `luaB_error`, `luaB_assert`, `luaL_error`, `luaL_argerror`, `luaL_typeerror` |

The number arithmetic (`luaO_rawarith`, `luaV_idiv`, `luaV_mod`, shifts, `luai_numpow`) lives in
`number::arith`, the data model (values, tables, strings, the heap and the collector) in `value/`,
`table/` and `heap/`.

## Execution model

- **State.** `State` holds the global state (heap, registry with the globals table, interned
  metamethod names, per-type metatables, output sink) and the running `Thread` (its value stack,
  `CallInfo` frames, C-call counts and message handler). Every stack position is an index, so growing
  the stack invalidates nothing.
- **Lua calls do not use the Rust stack.** A call from Lua to Lua pushes a `CallInfo` and continues in
  the same run of `State::execute` (`startfunc`), and a return pops it and continues with the caller
  (`returning`). Tail calls reuse the frame. Deep Lua recursion therefore ends in the Lua error
  `stack overflow` when the stack would exceed `LUAI_MAXSTACK` slots, never in a Rust crash.
- **Re-entry is counted.** Metamethods, iterators of generic `for` loops and Rust functions that call
  Lua re-enter `execute` through `State::call`, which counts the nesting in `n_ccalls` against
  `LUAI_MAXCCALLS` (200), as the reference counts C calls: past the limit the error is
  `C stack overflow`, and while handling it `error in error handling`. This bounds the Rust stack:
  the depth tests (`vm/tests/depth.rs`) run every limit on a 2 MiB thread in a debug build.
- **Errors are `Result`s.** The reference raises errors with `longjmp`. Here every fallible function
  returns `Result<_, LuaError>`, and an error propagates with `?` up to the nearest protected call
  (`State::pcall_raw`, `luaD_pcall`), which closes upvalues and pending to-be-closed variables,
  unwinds the frames and restores the top, the C-call counts and the message handler. Any value can
  be an error object. A message handler (`xpcall`) runs at the point of the error, before anything
  is unwound, so tracebacks see the whole stack.
- **Continuations and `finish_op`.** A yield is a `LuaError` with `Status::Yield`; protected
  calls let it pass without unwinding, so all frames stay on the thread. A Rust function that calls
  Lua and must survive a yield passes a `Continuation` to `State::call_k`/`State::pcall_k` (like
  `lua_callk`/`lua_pcallk`); without one it uses `State::call_noyield`, and a yield inside is
  `attempt to yield across a C-call boundary`. On resume, `State::resume_yielded` and `State::unroll`
  finish the frames from the top: a Lua frame first completes the opcode a metamethod call
  interrupted (`State::finish_op`, `luaV_finishOp`), a Rust frame runs its continuation
  (`finishCcall`). An error after a resume finds the frame of the interrupted `pcall_k` (`findpcall`)
  and is finished there.
- **Coroutines.** Each coroutine is a `Thread` heap object with its own stack, frames, C-call counts
  and message handler. The running thread lives in `State::thread`, outside the heap; a resume swaps
  it with the coroutine's heap object, and back when the coroutine yields, returns or dies
  (`vm/coroutine.rs`). The coroutine runs on top of the Rust stack of its resumer and continues its
  `n_ccalls`, so a too deep chain of resumes is a `C stack overflow`, as in the reference. A yield
  unwinds the Rust stack up to the resume as described above; the next resume finishes the frames
  with `State::resume_yielded`. An unrecovered error kills the coroutine but leaves its frames and
  pending to-be-closed variables, which `coroutine.close` (or the `wrap` function that raised it)
  closes with `lua_closethread`'s semantics. A coroutine that closes itself unwinds to its resume
  with `Status::CloseSelf`, which protected calls let pass like a yield. The main thread can never
  yield (`attempt to yield from outside a coroutine`).
- **To-be-closed variables** are kept as pending slots on the thread, in increasing order, and closed
  in reverse order on block exit, `break`, `goto`, `return` and errors. A slot is removed before its
  `__close` runs, so an error or a yield inside it does not close it twice; an error in `__close`
  replaces the original error and closing continues.

## Garbage collection

The collector of `heap/gc/` is a port of `lgc.c`, organised by the reference's phases (`GcState`:
`Propagate`, `EnterAtomic`, `Atomic`, `SwpAllGc`, `SwpFinObj`, `SwpToBeFnz`, `SwpEnd`, `CallFin`,
`Pause`). It has the reference's two modes (`GcKind`): incremental, and generational (below). A
state starts incremental, as `lua_newstate` does; the standalone `lua.c` switches to generational
(`lua_gc(L, LUA_GCGEN)`) before it runs a script, which the CLI (#16) does by running
`collectgarbage("generational")` after opening the libraries, and the VM tests do. In incremental
mode
`Heap::step` (`luaC_step` → `incstep`) advances the collector in
bounded steps between safe points, spending a budget derived from `stepmul`, `stepsize` and `pause`
(`luaE_setdebt`, `setpause`), one gray object per propagate step and `GCSWEEPMAX` (20) slots per
sweep step; the atomic phase is indivisible. `Heap::full_gc` (`luaC_fullgc` → `fullinc`) finishes a
cycle a step left unfinished (abandoning it with a sweep if it is still marking) and then runs a
whole one. Objects carry one of two whites
(`currentwhite`/`otherwhite`); `atomic` flips the current white, so an object a cycle did not reach
is dead in the other white and the sweep frees it. New objects are allocated in the current white
(`luaC_newobj`), so a running sweep never frees them. Dead short strings leave the intern table in
`atomic`, before the white flips, so `new_string` never finds one and needs no resurrection
(`internshrstr`).

| File | What | Reference |
|---|---|---|
| `heap/gc/mod.rs` | The driver: phases, the collector's data in `Heap` (two whites, gray and gray-again worklists, debt and marked bytes, the GC parameters, weak and finalizer lists, the interned `__mode` and `__gc`), marking, `full_gc`, `atomic`, sweep | `luaC_fullgc`, `restartcollection`, `propagatemark`, `atomic`, `sweepstep`, `luaE_setdebt`, `luaO_codeparam` |
| `heap/gc/weak.rs` | Weak tables and ephemerons (manual §2.5.4): `TableMode` from a raw `__mode`, the strong, weak-value and ephemeron traversals, ephemeron convergence, clearing by keys and by values | `getmode`, `traversetable`, `traverseweakvalue`, `traverseephemeron`, `convergeephemerons`, `clearbykeys`, `clearbyvalues`, `iscleared` |
| `heap/gc/finalize.rs` | Objects with `__gc`: marking for finalization, setting them apart, the list of objects waiting for their finalizer | `luaC_checkfinalizer`, `separatetobefnz`, `markbeingfnz`, `udata2finalize` |
| `heap/gc/incremental.rs` | Bounded steps, debt pacing and write barriers | `singlestep`, `incstep`, `luaC_step`, `setpause`, `luaC_barrier`, `luaC_barrierback` |
| `heap/gc/generational.rs` | Generational mode: `GcKind`, minor collections, entering and leaving minor mode, the shifts between minor and major collections | `youngcollection`, `sweepgen`, `sweep2old`, `markold`, `correctgraylists`, `finishgencycle`, `atomic2gen`, `entergen`, `minor2inc`, `setminordebt`, `checkminormajor`, `checkmajorminor`, `luaC_runtilstate` |
| `vm/gc.rs` | The VM side: safe points, roots, finalizer calls (`call_one_finalizer`), full collections per mode, mode changes, `close_state` | `luaC_checkGC`, `luaC_fullgc`, `fullgen`, `fullinc`, `luaC_changemode`, `GCTM`, `callallpendingfinalizers`, `luaC_freeallobjects` |

`atomic` calls the hooks in the reference order: re-mark the roots and propagate, converge
ephemerons, clear weak values, separate and resurrect objects with finalizers, propagate, converge
again, clear weak keys, clear the weak values of the tables found since; then dead short strings leave
the intern table. Each hook's rustdoc describes what it receives.

Weak tables (`weak.rs`) read `__mode` raw from the metatable at every traversal, so changing it
later counts. Any string mode counts, up to its first `\0`. Strings are values, not objects, for
weak tables (`iscleared`): they are never removed. A removed entry keeps its key as a dead key, so
`next` can continue from it. A weak table traversed during propagation goes onto `grayagain`
(`lgc.c` does the same), so the atomic phase traverses it again after the mutator has run between
two steps; only then does it reach the `weak`, `ephemeron` or `all_weak` list.

Every store of a value into a heap object goes through a `Heap` method that calls a write barrier
(`table_set`, `table_set_int`, `set_metatable`, `set_user_value`, `set_rust_upvalue`, `upvalue_set`,
`close_upvalue`, and `join_upvalue` for `debug.upvaluejoin`, which stores an upvalue object).
`Heap::get_mut` only hands out threads, which need no barrier, so a store cannot bypass one.
`setmetatable` calls `Heap::check_finalizer` after the store. The barriers keep the tri-colour
invariant while marking and between minor collections: `luaC_barrier` marks a white value stored
into a black object (upvalues, metatables) and makes it `Old0` if the object is old; in the sweep of
an incremental cycle it turns the object white instead, so it fires once. `luaC_barrierback` turns a
black table, or a userdata that received a user value (as `lua_setiuservalue`), gray again and
queues it on `grayagain`, which `atomic` traces after the roots (saving the list first, as the
reference does, so what the atomic phase queues again is not traced twice); an old one becomes
`Touched1`.

### Generational mode

`heap/gc/generational.rs` ports the generational part of `lgc.c` (manual §2.5.2). Every arena slot
has an age next to its colour (`Age`: `New`, `Survival`, `Old0`, `Old1`, `Old`, `Touched1`,
`Touched2`, as `G_*` of `lgc.h`); the incremental sweep resets it to `New`, like `sweeplist`.
`collectgarbage("generational")` runs `entergen`: the current cycle runs to its end (calling the
finalizers it reaches), then a new one runs through the atomic phase and `atomic2gen` makes every
survivor old and black, threads gray on `grayagain` (their stacks have no barrier, so every minor
collection traverses them again). A step in minor mode is a young collection (`youngcollection`):
`markold` re-marks the black `Old1` objects, `atomic` traces the young and touched objects, the
sweep frees dead young objects and advances every age, and `correctgraylists` keeps `Touched1`
objects (now `Touched2`) and threads on `grayagain` for the next one. After the collection the VM
calls all pending finalizers (`finishgencycle`). When the bytes that became old reach `minormajor`%
of those in use after the last major collection the collector shifts to major collections
(`minor2inc`, `GcKind::GenMajor`), which are incremental cycles; the atomic step of one returns to
minor mode when it frees more than `majorminor`% of the bytes added since the last
(`checkmajorminor`). A minor collection waits until the heap grows by `minormul`% (`setminordebt`).
`collectgarbage()` in minor mode is `fullgen`, in major mode a full incremental cycle that stays in
major mode, and `collectgarbage("incremental")` and closing the state run `minor2inc`.

The arenas have no age-ordered lists, so the pointers into them are mapped as follows:

- `sweepgen` walks every slot of every arena. The age transition is the identity for old objects
  (`Old`, `Touched1`, `Touched2`), and an old object is never white in a minor collection, so the
  extra visits change nothing. Tracing, the expensive part, still visits only young and touched
  objects; the sweep costs one pass over the slots per minor collection.
- `firstold1` is the flag `GcData::has_old1` (the last minor collection made some object `Old1`);
  `markold` then scans the arenas for `Old1` objects. The finalizer lists share the arenas, so one
  scan covers `allgc`, `finobj` and `tobefnz`.
- The `weak`, `allweak` and `ephemeron` lists are vectors of tables, which `correctgraylists`
  coalesces into `grayagain`.
- Open upvalues turn black in `sweep2old` instead of staying gray: an open upvalue refers only to
  its thread (its value is on the thread's stack, which is traversed), and closing it goes through
  the forward barrier, which needs a black upvalue.

- **Safe points** (`luaC_checkGC`, `State::check_gc`): `OP_NEWTABLE`, `OP_CONCAT`, `OP_CLOSURE`,
  creating a vararg table, calling a Rust function (like Lua 5.4), and building an error message.
  Each one steps the collector if the debt is not positive (`luaC_condGC`). While objects wait for
  their finalizer the collector stays in `GcState::CallFin`; a step there ends early and the VM calls
  one finalizer (`GCTM`). A full collection first calls the finalizers left from the previous cycle
  and then all of its own, and ends in pause like `fullinc`, so the next stepped cycle starts a new
  collection (#60). While a finalizer runs, collection is stopped (`GCSTPGC`, a flag separate
  from `collectgarbage("stop")`) and every `collectgarbage` option fails, as `lua_gc` returns -1;
  while the state closes the same holds and no new object is marked for finalization (`GCSTPCLS`).
- **Closing the state** (`lua_close` → `close_state`, `State::close_state`; from `os.exit(…, true)`,
  `Lua::close`/`Drop` and the end of the CLI). In order: the main thread becomes the running one
  (`os.exit` in a coroutine closes the main thread, not the coroutine); its message handler is
  dropped (`resetCI`); its open upvalues and pending to-be-closed variables are closed with a `nil`
  error (`luaD_closeprotected(L, 1, LUA_OK)`), where a `__close` error becomes the error argument of
  the next one and the last one is dropped without a warning; then `luaC_freeallobjects` stops the
  collector (`GCSTPCLS`), returns to incremental mode, sets every object with a finalizer apart,
  reachable or not, and calls all pending finalizers. The frames stay on the stack instead of being
  dropped by `resetCI`, as nothing returns into them. A finalizer or `__close` that calls
  `os.exit(…, true)` starts a nested close that runs the same sequence, like a nested `lua_close`:
  it closes the variables of the frames running then and calls the finalizers still pending before
  the process exits. Only a close that ran to its end makes later calls do nothing (#56).
- **Accounting** (`luaM_realloc_`): every allocation, every free, every table that grows or shrinks
  and the stack, frames, open upvalues and to-be-closed slots of the running thread update the byte
  estimate and the debt. The running thread lives outside the heap, so `State::with_roots` counts
  its buffers at each safe point; moving a thread in or out of a heap slot transfers the count.
  `collectgarbage("count")` reads the estimate and the debt is exact within it.
- **Roots**: the registry (with the globals table and the main thread), the running thread (its stack
  up to the highest frame top, and its open upvalues), the threads waiting in a resume
  (`State::resumers`), the interned metamethod names, the per-type metatables, the per-`TypeId`
  public userdata metatables (`State::userdata_metatables`, #96), and `State::rust_roots` for values
  that Rust code holds. The heap marks its own names and the objects waiting for their finalizer.
  Suspended coroutines are reachable like any other value; the collector marks the whole stack of a
  thread in the heap.
- Before a collection the dead part of the running stack, everything above its top, is cleared, so
  it keeps nothing alive (as `traversethread` does in the atomic phase); a pending to-be-closed slot
  is kept. Every safe point sets the top to the limit of the live values first, so the registers of
  a Lua frame above it are dead, as in the reference, which weak tables can observe. After a
  collection the stack shrinks (`stackinuse`). A thread clears its dead part when it stops running.
- Between an error and its protected call the error object is held only in Rust, so the unwinding code
  runs no safe point, and the object is pushed on the stack before any handler or `__close` runs.
- Tests start every snippet in generational mode, like `lua.c`, and run it four times: normally,
  with `gc_stress` (a full collection at every safe point, which finds missing roots), with
  `gc_step_stress` (a minor collection at every safe point, which finds missing generational
  barriers), and in incremental mode with `gc_step_stress` (exactly one bounded step at every safe
  point, which finds missing incremental barriers). A missing root or barrier then shows up as a
  stale handle: the VM turns a `StaleHandle` into the internal error
  `stale handle (interpreter bug)` instead of panicking. The heap-level tests in `heap/gc/tests.rs`
  interleave mutation with bounded steps for every store site. The tests of the GC tracks go into
  `vm/tests/gc_weak.rs` (#41), `gc_finalize.rs` (#42), `gc_incremental.rs` (#43) and
  `gc_generational.rs` (#44).

## Limits

| Limit | Value | Error |
|---|---|---|
| Heap memory (`LuaBuilder::memory_limit`) | Optional soft limit on `Heap::total_bytes` (unlimited by default) | `not enough memory` (`Status::Memory` / `ErrorKind::Memory`, no message handler, no traceback) |
| Lua stack (`LUAI_MAXSTACK`) | 1 000 000 slots by default; configurable in `40..=1_000_000` via `LuaBuilder::max_lua_stack` | `stack overflow` (with 200 extra slots to handle it) |
| Nested Rust-level calls (`LUAI_MAXCCALLS`), resumes included | 200 by default; configurable in `20..=200` via `LuaBuilder::max_c_calls` | `C stack overflow`, then `error in error handling` (10% headroom, `limit + limit / 10`) |
| `__index`/`__newindex` chain (`MAXTAGLOOP`) | 2000 lookups | `'__index' chain too long; possible loop` |
| `__call` chain | 15 metamethods | `'__call' chain too long` |
| Traceback | first 10 and last 11 levels | `...\t(skipping N levels)` |
| Pattern recursion (`MAXCCALLS` of `lstrlib.c`) | 200 nested matcher calls by default (follows `LuaBuilder::max_c_calls`) | `pattern too complex` |
| Pattern captures (`LUA_MAXCAPTURES`) | 32 | `too many captures` |
| Parser and binary-chunk nesting (`parse::MAX_LEVELS`, `undump::MAX_NESTING`) | 200 levels by default (follows `LuaBuilder::max_c_calls`; standalone `parse_with_limit`/`undump_with_limit`) | `C stack overflow` / `bad binary format (too many nested functions)` |
| `table.create` sizes | `INT_MAX` for each part; a hash part of at most 2^30 nodes (`MAXHSIZE`) | `out of range`, `table overflow` |
| `table.unpack` results | fewer than `INT_MAX`, within the stack limit | `too many results to unpack` |
| `table.sort` array | fewer than `INT_MAX` elements | `array too big` |

## Known deviations from the reference

These follow from what is not implemented yet, not from different semantics. Each is closed by a
later issue.

- **Addresses are handle identities.** `tostring` of a table, function, userdata or thread prints
  `type: 0x` and 14 hex digits built from the object's heap slot, kind and generation, not a memory
  address. Like an address, it is unique while the object lives. `string.format("%p", value)` uses
  the same identity (also for strings), or `(null)` for values without a pointer.
- **Binary chunks are verified.** `load` and friends read binary chunks in the reference format
  (see `docs/bytecode.md`), and reject what the compiler could not have produced with `bad binary
  format (reason)`, where the reference would run it and possibly crash. A verified but hostile
  chunk can still raise `invalid OP_SETLIST (no table)`, `to-be-closed variable out of order` or
  `tail call with a pending to-be-closed variable` at run time. Function nesting in a chunk is
  limited to 200. Dumps are little-endian on every host.
- **`load` reads a text chunk from a reader eagerly.** The pieces a reader returns are collected
  until it returns `nil` or an empty string and compiled once, instead of being fed to the parser
  as it reads. A reader that never ends therefore loops, where the reference can stop at a syntax
  error. Binary chunks are read only as far as needed, as in the reference.
- **No C modules.** `package.loadlib` returns `nil`, `dynamic libraries not enabled; check your
  Lua installation` and `"absent"`, as a reference build without dynamic-library support does
  (`DLMSG`), and the C searchers report the same message when they find a candidate file.
- **`table.create` allocates eagerly.** The reference reserves the array part without touching
  most of it, so `table.create(2^31 - 1)` succeeds on a system that overcommits memory. Here the
  parts are filled when they are created; a size the allocator refuses is `not enough memory`,
  and a size it grants but the system cannot back can exhaust memory.
- **Seeds.** `luaL_makeseed` mixes the time with an address. With `std`, `math.randomseed()` and
  the initial seed come from a randomly keyed hasher instead; without `std`, which has no source
  of randomness, from the state's hash seed and its memory in use, so they repeat between runs.
- **`math` without `std`.** The `libm` crate's functions can differ from glibc's in the last bit
  of an inexact result (`sin`, `exp`, `log`, `^`, …); `frexp`, `ldexp`, `fmod`, `floor`, `ceil`
  and `sqrt` are exact either way.
- **Pacing is close, not byte-identical.** The debt, `pause`, `stepmul`, `stepsize`, `minormul`,
  `majorminor`, `minormajor` and the `luaO_codeparam` encoding are the reference's, and
  `collectgarbage("param")` returns the same values, but the objects are Rust structs of different
  sizes. `stepsize` defaults to `200 * sizeof(Table)` of this crate, and `collectgarbage("count")`
  counts this heap. The exact moment an object is freed, and when generational mode shifts between
  minor and major collections, can therefore differ. This is observable only through weak tables and
  `__gc` finalizers, and only before an explicit `collectgarbage()`: an entry may disappear, or a
  finalizer may run, at a different time than in the reference. A step calls at most one finalizer,
  where the reference's `GCScallfin` calls as many as the step's work budget allows.
- **Light userdata are upvalue identities.** The only light userdata is what `debug.upvalueid`
  returns: an identity built from the upvalue's handle (or from a Rust function and the index), printed
  like an address. Equal upvalues give equal values, as in the reference.
- **`debug.debug` reads `State::debug_input`**, standard input with the `std` feature (a line of at
  most 249 bytes, as `fgets` reads it). Without `std` and without `Lua::set_stdin` there is no input
  and it returns at once.
- **Redirected standard streams have no C `FILE` under them** (#63). With `Lua::set_stdout` or
  `set_stderr`, a child process of `os.execute` or `io.popen(cmd, "w")` writes to a pipe that helper
  threads read, and its output reaches the callback on the Lua thread: during `os.execute`, and for
  a `"w"` pipe when Lua writes to, flushes or closes it, so it can arrive later than on a shared
  terminal. Once the process has ended, a silence of 50 ms ends the capture, so a background
  process that keeps the pipe open loses the rest of its output instead of holding up the call. A
  pipe dropped without finalizers (never through `Lua::close` or dropping a `Lua`) loses its
  unread output. With `set_stdin` the input of `os.execute`'s process is null. The callback's end
  of input is permanent, like a C stream's until `clearerr`. `io.popen(cmd, "r")` is not affected.
- **Only the debug library's hooks.** There is no C API, so `debug.gethook` never returns
  `"external hook"`. The embedding API's `InterruptHandle` is not a hook of a thread: it does not
  replace or clear the hooks `debug.sethook` set, where `lua.c`'s `lstop` does.
- **The CLI installs one Ctrl-C handler for the process.** It interrupts only while a chunk runs
  (the equivalent of the `setsignal(SIGINT, laction)` around each `docall`); a second Ctrl-C during
  the same chunk requests another interrupt instead of terminating the process as `lua.c`'s reset
  to `SIG_DFL` does, and at the prompt the line editor abandons the line.
- **Optional libraries and compiler (#97).** The base library is always compiled in; the other
  `no_std` libraries are gated by `lib-package`, `lib-coroutine`, `lib-string`, `lib-table`,
  `lib-math`, `lib-utf8`, `lib-debug` (aggregate `libs`), and `io`/`os` by `std`. A `StdLib`
  variant whose feature is disabled is a no-op in `Lua::open_libs`. Debug hooks (`vm/hook.rs`) and
  `InterruptHandle` work without `lib-debug`. Without the `compiler` feature, `lex`, `parse` and
  the code generator are omitted while `Proto`, `opcodes`, `dump` and `undump` remain so
  precompiled binary chunks still run; text chunks fail with `ErrorKind::Syntax`.
- **`io` and `os` exist only with `std`.** Without it, `StdLib::Io` and `StdLib::Os` open nothing.
  The standard streams cannot be seeked (`Illegal seek`, also when redirected to a file) and their
  `setvbuf` changes nothing. `io.popen` and `os.execute` use `std::process::Command` with
  `/bin/sh -c` (`cmd /C` on Windows).
- **`os` works in the C locale.** `os.setlocale` knows only `C` (`"C"`, `"POSIX"` and `""` give
  `"C"`, other locales `fail`); `os.date` formats like glibc's `strftime` in the C locale.
  `os.clock` is the CPU time of the running thread on Linux and the time since first use elsewhere.
  Local time comes from the `jiff` crate (`TZ`, `/etc/localtime`, the zoneinfo database): after
  the year 9999 the zone's rule for the future applies, before -9999 its earliest offset, and a
  zone given as a POSIX rule has daylight saving time also before 1970, where glibc has none.
- **Soft memory limit vs. real allocator failures.** `LuaBuilder::memory_limit` (#95) enforces a
  soft limit against the `Heap::total_bytes` estimate (exposed via `Lua::used_memory`): checked in
  `check_gc`, `grow_stack`, table creation/resizing and string building before large allocations.
  When the limit would be exceeded, an emergency full collection runs without calling `__gc`
  finalizers (`g->gcemergency`), and if usage is still over the limit the VM raises
  `Status::Memory` (`LUA_ERRMEM`) with the preallocated `not enough memory` string (`memerrmsg`),
  skipping any message handler and producing no traceback (`ErrorKind::Memory`). Because the limit
  applies to an estimate (arena slab growth and small allocations between checks are not included),
  real memory usage can overshoot transiently by a bounded margin, and a real failure of Rust's
  global allocator elsewhere still aborts the process. The speculative fast paths (the threaded
  VM's 256-slot register window, kept across collections; fast `OP_NEWTABLE`, `OP_SETLIST`,
  `OP_CLOSURE` and coroutine resume) also run under a limit: they first ask `has_headroom`
  whether their growth fits, and otherwise leave the work to the slow path. So they never collect
  or fail themselves, and an emergency collection still gives the window back (#111).

## Debug hooks

Each thread has its own hook state (`HookState` on `Thread`: whether a hook is set, the mask, the
count, `oldpc`, the transferred values, and whether a hook is running), and a new coroutine inherits
the mask and count but not the hook function (`lua_newthread`), which `debug.sethook` keeps in the
registry's weak-keyed `_HOOKKEY` table. `vm/hook.rs` dispatches the events as the reference does:

- **Call** events at the start of a Lua function (`luaG_tracecall`, at `OP_VARARGPREP` for a vararg
  function, `tail call` after a tail call) and before a Rust function runs (`precallC`); **return**
  events in `poscall` (`rethook`, which also sets `oldpc` for the caller). `OP_RETURN0`/`OP_RETURN1`
  go through `poscall` when the thread has a hook.
- **Line** and **count** events before an instruction (`luaG_traceexec`): a count event every
  `count` instructions, and a line event when the instruction is on another line than the one at
  `oldpc` or a jump went back.
- The hook runs above the whole frame of the hooked function with `CIST_HOOKED` set, so its function
  is named `hook '?'` and `debug.getinfo(2, "r")` reports the transferred values; no other hook runs
  meanwhile (`allowhook`, restored by protected calls), and it runs through `call_noyield`, so it is
  counted against `LUAI_MAXCCALLS` and cannot yield.
- **Cost without hooks.** The interpreter loop keeps a local `trap` and tests only it before each
  instruction. It is refreshed (`State::hook_trap`: a line or count mask, or a pending interrupt)
  where the reference runs `updatetrap`: when a frame starts or continues, after jumps and loops, and
  after instructions that call other code. A call and a return test the hook mask once.
- **Interrupts.** `State::interrupt` is the atomic flag of the embedding API's `InterruptHandle`. The
  `trap` refresh reads it, and the next instruction of Lua code fails with `interrupted!` and the
  position of the interrupted function's caller, as `lstop` of `lua.c` raises it (`luaL_error` from a
  count hook). It waits while a hook runs.
- **Atomics without instructions.** `State::interrupt` needs an `AtomicBool` and the state shares it
  through an `Arc`; targets such as `riscv32imc-unknown-none-elf` (the ESP32-C3) have neither
  `core::sync::atomic::AtomicBool` nor `alloc::sync::Arc` (`target_has_atomic = "ptr"` is unset).
  `crate::atomics` re-exports `portable_atomic::AtomicBool` and `portable_atomic_util::Arc` there,
  built with `portable-atomic/unsafe-assume-single-core`: the operations disable interrupts with the
  privileged `csrrci` instruction on the `mstatus` register, without the `critical-section` crate.
  The code therefore assumes a single core in a privileged mode (the assumption the `esp-hal` crates
  make). Nothing else in the VM changes; on targets with atomics the standard types are used
  (`crates/rust-lua/src/atomics.rs`, #91).

## Opcode statistics

The `opcode-stats` Cargo feature (off by default; it works with and without `std`) adds an
`OpcodeStats` to `State`: one `u64` counter per opcode and one per pair (previous opcode, opcode),
85 + 85 × 85 counters, the pairs boxed. `State::execute` counts each instruction right after
decoding it, before running it, so an instruction that raises an error counts too, and an
instruction that another one consumes (`EXTRAARG`, the `JMP` after a test that is not taken, the
`MMBIN` after an arithmetic opcode that succeeded) does not. All coroutines and re-entries share the
state's counters, and a pair spans calls, returns, coroutine switches and metamethods. Without the
feature the field and the counting line are `cfg`'d out: the release build's `execute` compiles to
the same machine code as without the feature's code. With it, the counting is an extra call in
`execute`'s loop, which `vm/tests/depth.rs` checks still fits a 2 MiB thread (`cargo xtask ci test`
runs the histogram's tests, its doctests and the depth tests with the feature on).

Embedders read a snapshot with `Lua::opcode_stats()` (`count`, `pair`, `total`, and `opcodes`/`pairs`
sorted by count, with opcode names as `luac5.5 -l` spells them) and clear it with
`Lua::reset_opcode_stats()`. The CLI has a passthrough feature: built with
`cargo build --release -p rust-lua-cli --features opcode-stats` and run with
`RUST_LUA_OPCODE_STATS=<path>`, it writes the counts as JSON to `<path>` when it exits normally (not
on `os.exit`): the total, every executed opcode sorted by count and the 50 most frequent pairs.

## Tests

The VM tests (`crates/rust-lua/src/vm/tests/`) are differential: a Lua snippet runs with the base and
package libraries, the `coroutine` library and test versions of `assert` and `setmetatable`, and its
output and error are compared with what `lua5.5 -` prints for the same source. The expected strings
were generated once and are embedded in the tests, so CI needs no `lua5.5`. Every snippet also runs
with `gc_stress`.

- `foundation.rs`, `ops.rs`, `meta.rs`, `errors.rs`, `close.rs`: the cases of each part of the VM.
  `errors.rs` also runs snippets the way the standalone interpreter does (with a traceback), and tests
  continuations with the `interrupt` function, a yield of a coroutine that the runner resumes.
- `coroutine.rs`: every function of the `coroutine` library, yields across `pcall`, `xpcall`,
  metamethods and `for` iterators, errors in coroutines and `wrap`, `coroutine.close` with pending
  to-be-closed variables, coroutines closing themselves, and the reference error messages.
- `baselib.rs`: every function of the base library, `_G`, `_VERSION`, the argument-error messages,
  `__tostring`/`__name`/`__pairs`/`__metatable`, `load` with strings and reader functions, and
  `loadfile`/`dofile` on temporary files. Warnings are checked on a buffer.
- `userdata.rs`: userdata built with the `lauxlib.rs` helpers by test-only types: registered
  metatables and `__name`, the `luaL_checkudata` messages (compared with what `lua5.5` gives for its
  `FILE*` userdata), user values as `debug.getuservalue`/`setuservalue` see them, a payload that
  grows (the byte estimate must still match a recount), and a payload that is dropped only after its
  userdata's finalizer ran and the userdata was collected.
- `dblib.rs`: every function of the debug library, hooks (event order, lines, counts, transferred
  values, errors in hooks, hooks per thread and in coroutines, including the hook trace of
  `coroutine.lua`), the frames of suspended and dead coroutines, and interrupts set before or while
  Lua code runs, in loops, calls, coroutines and hooks. The bottom `[C]: in ?` of `lua.c`'s tracebacks
  (its `pmain`) is not in the expected output, since the harness calls the chunk from the base frame.
- `strlib_pattern.rs`: `find`, `match`, `gmatch` and `gsub` (classes in the C locale, sets,
  quantifiers, anchors, captures, back-references, `%b`, `%f`, `init` and `plain`, empty matches,
  string/table/function replacements and the `n` limit), every pattern and replacement error, a
  replacement function that tries to yield, and the pattern sections of the official `pm.lua`
  (`vm/tests/pm.lua`, with stand-ins for `utf8.charpattern` and `table.remove`).
- `strlib_format.rs`: every `string.format` conversion, flags, widths and precisions, quoted
  literal round trips, embedded zeros, pointer identity, `__tostring`/`__name`, argument and
  specification errors and yield rejection. A deterministic 300-value corpus checks 27 float
  formats against a checksum produced by `lua5.5`, including precision 99 and huge fixed-point
  output. Like the reference, `%F` is not a supported conversion.
  Recursive `__tostring` through bare/modified `%s` and `%q` also runs on a 2 MiB stack;
  the non-re-entrant `luaL_tolstring` fallback is separate so its formatting temporaries
  do not remain on the stack during metamethod calls, including on the Rust 1.85 MSRV.
- `loadlib.rs`: `package` fields, `searchpath`, `require` from `package.preload` and from module
  files, the not-found message, searcher and loader errors, and `package.loadlib`.
- `conformance.rs`: excerpts of the Lua 5.5.1 test suite (`calls.lua`, `closure.lua`, `events.lua`,
  `errors.lua`, `locals.lua`, `vararg.lua`, `goto.lua`, `constructs.lua`, `coroutine.lua`, and the
  arithmetic of `math.lua` and `strings.lua`), adapted to use no library functions besides
  `coroutine` and `debug`. Each test names its source lines.
- `depth.rs`: a million tail calls, recursion up to `stack overflow`, nesting of `pcall` and
  metamethods and resumes up to `C stack overflow` (also with every kind of hook set),
  `__index`/`__newindex` chains at their limit, and the deepest patterns (also at the top of a chain
  of nested `gsub` replacement functions), on a 2 MiB thread.
