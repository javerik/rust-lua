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
| `threaded.rs` | Direct-threaded tail-call fast interpreter for release builds (`not(debug_assertions)`, `not(feature = "opcode-stats")`) | `luaV_execute` |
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
| `hotloop/` | Opt-in safe Rust hot-loop tier (`jit` feature): per-loop hotness counting, per-prototype cache (`ProtoLoopCache`), register-IR kernels (`LoopKernel`), executor (`execute_kernel`), and shape recognizer modules (`arith.rs`, `array.rs`, `nested.rs`, `whileloop.rs`, `generic.rs`) | none |
| `builtins.rs` | The primitives `print`, `assert`, `pcall`, `xpcall`, `error`, and the `lauxlib.c` error helpers | `luaB_print`, `luaB_pcall`, `luaB_xpcall`, `luaB_error`, `luaB_assert`, `luaL_error`, `luaL_argerror`, `luaL_typeerror` |

The number arithmetic (`luaO_rawarith`, `luaV_idiv`, `luaV_mod`, shifts, `luai_numpow`) lives in
`number::arith`, the data model (values, tables, strings, the heap and the collector) in `value/`,
`table/` and `heap/`. Code outside `table/` reaches a table's array part only through
`table/array.rs` (#135): the views `ArrayView` and `ArrayViewMut` and the `Table::array_*`
methods copy values in and out. The array allocation holds one eight-byte payload and one tag
byte per slot (#136). Payloads occupy the front of the block. The collector scans the tag suffix
and visits the payloads of collectable slots. A zero tag represents nil.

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
  yield (`attempt to yield from outside a coroutine`). In release builds without `opcode-stats`,
  simple resumes and yields switch threads inside one run of `State::execute_from` (#162; see
  [Flat coroutine switches](#flat-coroutine-switches-162)).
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
  (`State::resumers`), the per-type metatables, the per-`TypeId` public userdata metatables
  (`State::userdata_metatables`, #96), and `State::rust_roots` for values that Rust code holds.
  Strings the state keeps for its whole life (the metamethod names, the type names, the
  memory-error message and the collector's `__mode`/`__gc` names) are fixed objects (`Color::Fixed`,
  `Heap::fix_string`, `luaC_fix`, #151): always old, off the young list, never marked and never
  swept in either incremental or generational mode, while remaining interned for `new_string`. The
  heap also marks the objects waiting for their finalizer. Suspended coroutines are reachable like
  any other value; the collector marks the whole stack of a thread in the heap.
- Before a collection the dead part of the running stack, everything above its top, is cleared, so
  it keeps nothing alive (as `traversethread` does in the atomic phase); a pending to-be-closed slot
  is kept. Every safe point sets the top to the limit of the live values first, so the registers of
  a Lua frame above it are dead, as in the reference, which weak tables can observe. After a
  collection, and after a protected call catches an error, the stack shrinks (`stackinuse`). The
  running thread keeps the threaded interpreter's 264-slot register window
  (`Thread::shrink_stack_keeping_window`), except under memory pressure (#144); after a caught
  error it also keeps 256 slots above the ones in use, the window of the next frame
  (`Thread::shrink_stack_after_error`, #159), so an error caught in a loop no longer shrinks the
  stack below the window that the loop's next call grows back. A thread clears its dead part when
  it stops running.
- The threaded interpreter needs its 256-slot register window above a frame's base
  (`run_fast_step`). The main thread, and any stack that already has 64 slots, grows to it on the
  first fast-path step. A fresh coroutine's stack is smaller, so a coroutine grows to the window only
  after its frames took 64 backward jumps (`OP_JMP` back, `OP_FORLOOP`, `OP_TFORLOOP`) in the switch
  interpreter (`grow_window_at_backjump`, `ThreadInner::slow_backjumps`, #118); from the next
  iteration on its loop runs threaded and reaches the `jit` backedge trap. Every non-emergency
  collection shrinks suspended coroutines' stacks during the atomic traversal
  (`traversethread` → `luaD_shrinkstack`, #154), in both incremental and generational modes, while
  the running thread keeps its 264-slot register window; a resumed coroutine regrows its window when
  it next needs it (`try_prep_fast_yield_resume`, `grow_fast_window`). Measured with
  `collectgarbage("count")` after two full collections over 10,000 suspended coroutines: 10,179 KiB
  when each ran a short function or a 3-iteration loop, and 10,804 KiB when each ran a 100-iteration
  loop (was 44,397 KiB before #154; `lua5.5`: 10,944 KiB for both). Lua 5.5.1 shrinks in the
  propagate traversals and clears the dead part in the atomic one; here both happen in the atomic
  traversal, which visits every thread. Unlike `precallC`, whose frame keeps `LUA_MINSTACK` slots
  above its arguments, the frame of a yield without a continuation (`State::yield_k`, `op_yield`)
  ends at its values: the resume pops it (`poscall`), and the headroom, which `live_len` counts,
  would leave each shrunk stack 18% larger than a short function's. Unlike `traversethread`, the
  traversal skips a thread that ran since the previous atomic phase (`ThreadInner::ran_since_gc`,
  set when a thread switch puts it back into its arena slot): the resumer of the running coroutine
  and an active generator would grow their register window back right after each shrink, and in
  `bench/coroutines.lua` those allocations doubled the collections (50,004 to 100,004 atomic phases,
  4% more instructions). A coroutine that stays suspended for a whole cycle shrinks at the next one.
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
  `oldpc` or a jump went back. As in `lvm.c`, `OP_TFORPREP` runs the following `OP_TFORCALL`
  (`goto l_tforcall`) and `OP_TFORCALL` the following `OP_TFORLOOP` (`goto l_tforloop`) without
  this check, so a generic `for` step counts as one instruction (#132). The slow loop does so only
  while a line or count hook is set. Without one, the threaded interpreter runs both instructions:
  its `OP_TFORCALL` calls Rust iterators directly, and its `OP_TFORLOOP` polls the `jit` backedge
  trap.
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

## Direct-threaded release interpreter (`vm/threaded.rs`)

In release builds without `opcode-stats` (`not(debug_assertions)` and `not(feature = "opcode-stats")`),
`State::execute` enters `vm/threaded.rs::exec_threaded`, where each opcode handler has a uniform
6-register signature and finishes by tail-calling `dispatch` (`HANDLERS[(next_i & 0x7f) as usize]`).
Because Rust does not guarantee tail-call elimination, every handler and `#[cold]` slow path that
calls `dispatch` must lower to a sibling indirect tail jump (`jmp *HANDLERS(,%rax,8)`), never a
`call *` that leaves a frame on the native stack until `exec_threaded` returns.

`op_geti`, `op_gettable` and their slow paths read integer keys with `Table::array_get_int_with`
and `Table::get_int_with` (#135), whose closure stores the value straight into the register.
The lookup reconstructs the register value from its array tag and payload.

`op_forprep` (#145) prepares a numeric `for` loop whose initial value, limit and step are all
integers (`forprep`), with the iteration count from `for_prep_int`, which `State::for_prep` shares.
A float loop, a float or non-numeric limit, a zero step and non-numeric operands leave through
`FastExit::SlowOp` for `State::op_forprep`, which raises the errors. With `jit` the handler leaves
`backedge_trap` alone. #142's prototype-switch rules keep it at the running prototype's
`trap_flag` or at the always-safe `HOTLOOP_WATCH`. A prototype becomes quiet only one way
(`all_negative` is never cleared), and a sealed loop, which silences the trap until its exit, cannot
contain an `OP_FORPREP`.

Calls, tail calls and returns between different Lua closures (#148) use a 128-entry direct-mapped
`State::closure_cache` (`CachedClosure`, 64-byte aligned, keyed by `Gc<LuaFunction>`) that caches
each closure's prototype handle, `Rc<ProtoData>`, first two upvalue handles, `numparams` and
`maxstacksize`. `FastState` caches the active `(cl, proto, uv0, uv1)` directly instead of
indirecting through `Frame`, flushing them back on exit only when `cl` changed and the exit is not
`FastExit::FreshReturn`. `op_call` handles self-calls inline and leaves other Lua callees to
`op_call_other`, which starts with a `closure_cache` hit (checking `frames.len() <
frames.capacity()` immediately before `Vec::push` so the growth path drops out),
`op_tailcall` handles `narg <= 2` `closure_cache` hits inline without a `memmove` spill and leaves
misses and `narg > 2` to `#[cold] op_tailcall_slow`, and `finish_return_other_caller` restores
cached callers without hitting the heap arena or `proto_cache`.
A cache miss into an empty slot (or 1 in 64 collisions) exits to `State::execute` to populate the
slot (also running `ProtoLoopCache::classify_backedges` with `jit`); other collisions fall back to
`Heap::get` and `proto_cache` without leaving `exec_threaded`. The cache is cleared on garbage
collection (`with_roots`) and immediately on `debug.upvaluejoin`. Both caches record their populated
slots in a bit mask (`closure_cache_filled`, `proto_cache_filled`), so a collector step empties only
those slots instead of all 192 (#151); the step's root lists are kept in `State::gc_extra_roots` and
`gc_thread_roots` instead of being allocated each time.

A Lua function called from Rust (a `table.sort` comparator, a `gsub` replacement function, a
metamethod, a `pcall` body) enters the threaded interpreter directly (#116): `State::call` first
tries `State::call_lua_fresh`, which applies to a closure of `closure_cache` while no hook or
interrupt is set and the frame's 256-slot register window and stack are in place. It pushes the
`CallInfo` as `precall` does (marked `FRESH`, missing parameters set to nil) and runs
`threaded::exec_threaded_fresh` with the cached prototype data, inlined into `State::call`, so
neither `precall`, `execute`'s large frame, `load_frame` nor the `proto_cache` lookup runs. A return
of at most one result ends in `return_fresh_or_bail` (`FastExit::FreshReturn`) as before. Any
other exit goes to `execute_from` as a pending exit: its loop starts by handling that exit as if
`run_fast_step` had returned it, with the frame and upvalue epoch the entry used, so no
instruction runs twice. A function called only from Rust never passes `OP_CALL`, so a cache miss
caches it (`cache_closure`) and takes the general path once. The entry exists only in release
builds without `opcode-stats`, like the threaded interpreter itself; `vm/tests/rust_calls.rs`
covers each kind of exit, and CI runs it in release (`cargo xtask ci test`, run `release`).

Leaf built-ins run in place from `OP_CALL` (#149), like LuaJIT's fast functions: `type`,
`rawequal`, `rawlen`, `rawget`, `setmetatable` on a table without a metatable,
`coroutine.create` and `coroutine.wrap` (with `lib-coroutine`, #151), and
`math.sqrt`/`abs`/`floor`/`ceil` (with `lib-math`). The library that makes one records it with
`State::mark_fast` in `State::fast_fns` (`FastFns`), a 128-entry table indexed by the function's
arena index. `op_call`'s Rust branch finds it with a bounds check and a handle compare, without
reading the heap, and a collected function's handle no longer matches; a built-in past the table
takes the general call. `op_call_fast` then runs `execute::call_fast_op`: for a fixed argument
count (`B != 0`) and fixed results (`C != 0`), `call_fast` computes the result from the
registers, or returns `None` for anything but the common case (a missing or wrongly typed
argument, a table that already has a metatable, a collector step due or insufficient memory
headroom for `coroutine.create`/`wrap`, a stale handle), and the call leaves through
`FastExit::RustCall` as before, so the general call raises the error with the same message and
traceback. None calls Lua or yields, so no `CallInfo` or stack check is needed;
`coroutine.create` and `coroutine.wrap` allocate only when `no_gc_stress`, `heap.debt() > bytes`
and `heap.has_headroom(bytes)` (like `op_newtable`), so they never skip a collector step or a
memory-limit check; hooks keep the fast interpreters off, so call hooks still see every call. The
debug-build `exec_fast` uses the same functions. `type` returns the interned names in
`FastFns::type_names`, which the base library's `type` uses too. `vm/tests/fast_fns.rs` compares
results, fallback errors, `__gc` registration, call hooks and yields with `lua5.5`.

Lua metamethods reached from the threaded interpreter run as its own frames (#150), where the slow
loop calls them through `State::call` (`luaT_callTMres`): `op_mmbin` (`OP_MMBIN`, `OP_MMBINI`,
`OP_MMBINK` with a table first operand; the flipped forms and other types take the slow loop) and
`op_compare_tables` (`OP_EQ`, `OP_LT`, `OP_LE` of two tables; two different tables without `__eq`
are unequal at once). They look the metamethod up as `State::get_tm` does (`table_tm`, with the
metamethod names in `FastFns::tm`) and, for a closure of `closure_cache` with at most two
parameters, `push_tm_frame` puts the function and its two operands at the running frame's top (as
`luaT_callTMres` uses `L->top`), sets the caller's `savedpc` and pushes a frame that wants one
result, marked `cist::TMRES`. The frame records in its `nres` what its return does: store the
result into a register of the caller (`TM_FIN_STORE`, the arithmetic instruction's `A`) or take it
as the condition of the comparison (`TM_FIN_COND` with its `k`), skipping the jump when they
differ. `OP_RETURN0`/`OP_RETURN1` of such a frame do that in `return_tm`; every other return of
one (the generic `OP_RETURN`, a tail call into a Rust function, a return with hooks) goes through
the slow loop, which calls `State::finish_tm_return` and so `State::finish_op` after `poscall`.
The push counts in the thread's `n_ccalls` like `luaD_call` (decremented on return;
`FastCtx::n_ccalls`, limit `FastFns::max_c_calls`), so unbounded metamethod recursion still ends
in `C stack overflow` at the same depth: within one of the limit the slow loop takes the call and
raises it. A resume restarts the count from its resumer's, as Lua 5.5.1 does, so frames that
survived the yield must no longer uncount: a resume sets `ThreadInner::tm_floor` to the frame count,
a metamethod frame pushed below it lowers it (every frame above was popped by then), and only
frames at or above it uncount. `TMRES` shares its bit with `cist::RECST_MASK`, which only Rust
frames use.
Errors unwind such frames like any other (a protected call restores `n_ccalls`), tracebacks name
them `metamethod 'add'` from the caller's instruction, and hooks keep the threaded interpreter
off. Debug builds keep calling metamethods from the slow loop. `vm/tests/metamethod_frames.rs`
covers each kind, errors, hooks set inside a metamethod, yields and the count. In the same change
a tail call of a built-in that runs in place (`return setmetatable(o, mt)`, #149) returns its
result as `OP_RETURN1` instead of leaving through `FastExit::TailRustCall`.

`pcall` and `xpcall` of a Lua function run as frames of the threaded interpreter (#159), where
nothing can yield (`FastCtx::pcall_nny`, the thread's `nny`, is not 0), so in a yieldable coroutine
the general call runs as before and no such frame outlives a yield. `op_call`
finds them among the built-ins that run in place (`FastFn::PCall`, `FastFn::XPCall`), and
`op_pcall` pushes the frames that `luaB_pcall`, `lua_pcallk` and `luaD_call` would: the built-in's
Rust frame, whose `savedpc`, `nextraargs` and `nres` keep the `n_ccalls`, `nny` and `errfunc` to
restore (the `old_*` of `State::pcall_k`), and above it the callee's Lua frame, marked
`cist::PCALLED`, with `true` in the slot below the function (for `xpcall`, `msgh` and `true`
above `f`) and `errfunc` set to `msgh`. The push counts in `n_ccalls` like `luaD_call`. The callee
is a closure of `closure_cache`, or a closure not cached whose prototype is in the prototype cache
(`pcall(function() ... end)` makes a new closure on every call); every 64th such miss takes the
general call, which caches the closure. `OP_RETURN0`/`OP_RETURN1` of a `PCALLED` frame complete
the call in `return_pcall` (`true` and the results in the built-in's slots, the counts restored)
without leaving the run; every other return of one goes through the slow loop, which finishes the
built-in's frame too (`State::finish_pcall_frame`). Errors still return `Err`, so there is no
second result path: in release builds `State::execute_protected` wraps `execute_from`, and on an
error other than a yield `State::recover_in_run` takes the topmost `PCALLED` frame of the run
(`State::execute_exit` finds the run's `FRESH` frame for a run that `call_lua_fresh` started),
searching up from the
run's `FRESH` frame to the next one (frames above it belong to runs nested in this one, which each
recovered at their own frames). `State::recover_pcall_frame` then does what `luaD_pcall` does after
`luaD_rawrunprotected` fails: closes upvalues and to-be-closed variables down to the frame
(`close_protected`, whose own errors replace the error object), restores `n_ccalls`, `nny` and
`errfunc` (`in_hook`, Lua's `allowhook`, is already what it was at the push: a hook call clears it
again on an error), shrinks the stack, and returns `false` and the error object to the caller of `pcall`,
where the run goes on. `xpcall`'s handler already ran when the error was raised, as in
`luaG_errormsg`. A yield or a closing coroutine passes through (`LuaError::passes_protected`).
Tracebacks and `debug.getinfo` see the same levels as before (`[C]: in global 'pcall'`); hooks
keep the threaded interpreter off. Debug builds take the general call. `vm/tests/pcall_frames.rs`
covers results, errors, message handlers, to-be-closed variables, the C-call limit, yields,
tracebacks and hooks, each snippet run twice so that its protected calls run as frames the second
time; CI runs it in release (`cargo xtask ci test`, runs `release` and `release-jit`).

Yields of a coroutine and the resumes after them take shortcuts in the threaded interpreter
(#161). `coroutine.yield` is among the built-ins `op_call` finds (`FastFn::Yield`): where the
running coroutine may yield (`FastCtx::pcall_nny`, its `nny`, is 0) and no frame has a
continuation, `op_yield` pushes the frame of the call as `precall_rust_fast` would, records the
number of values it yields in the frame's `nres` (as `yield_k` does, `lua_yield`), and ends the run
with `FastExit::Yield`. `execute_from` runs the call's safe point (`check_gc`), parks the run's
`Frame` in the thread (`ThreadInner::parked`), and returns the yield without calling the function.
The frame needs only `LUA_MINSTACK` and the extra slots above its arguments, not the room of
another register window (`FastCtx::fast_stack_limit`): a suspended coroutine's stack is little more
than one window. Every resume takes the parked frame. When the coroutine has the shape that
`try_prep_fast_yield_resume` resumes directly (its body in frame 1, suspended by `OP_CALL` of
`coroutine.yield`) and frame 1 still runs the parked closure, the instruction need not be checked,
and the resume starts `State::execute_protected` from the parked frame (`State::execute_parked`,
pending state `FastExit::Resume`) instead of loading it (`load_frame`); after
`debug.upvaluejoin`, which leaves the frame's cached upvalues stale (the upvalue epoch changed), it
loads it. `reset_thread` and the thread pool drop a parked frame. Anything else takes the general
call and `State::resume_yielded` as before: the main thread and a yield across a Rust call (both
errors), a continuation, a frame above the body. Hooks keep the threaded interpreter off, so a
hooked coroutine never parks, and `debug.setlocal` changes only stack slots, which the frame does
not cache. Debug builds take the general call. `vm/tests/coroutine_frames.rs` covers values, the
general paths, errors, closing, and debug changes to parked coroutines; CI runs the coroutine tests
in release (`cargo xtask ci test`, runs `release` and `release-jit`).

### Flat coroutine switches (#162)

In release builds without `opcode-stats`, `State::execute_from` switches coroutine threads inside
the same run instead of calling `State::resume` and starting a nested `execute_protected` /
`execute_from` loop. `FastCtx` and `FastState` in `vm/threaded.rs` gain no fields, so calls from
Rust into Lua (`call_lua_fresh`, `table.sort`, callbacks) pay nothing for it.

- **Thread swap on resume, wrap and generic `for` exits.** `coroutine.resume` is registered as
  `FastFn::CoResume` (bailing directly from `op_call` to `FastExit::CoResume`), and `coroutine.wrap`
  closures (`aux_wrap`) are identified on `FastExit::RustCall` and `FastExit::TForRustCall` by their
  function pointer from the single `Heap::get` lookup. When the call is simple — hooks off in both
  threads (`hooks.mask == 0`), `co != self.thread_ref`, `n_ccalls` below the limit, arguments fit,
  and the target is either a not-yet-started coroutine with a Lua function body or a yielded
  coroutine whose frame 1 is parked from #161 (`ThreadInner::parked`, `frames.len() == 3`, no
  continuations, valid upvalue epoch and register window) — `execute_from` checks `check_gc` if due
  or under a memory limit, pushes a 16-byte `FlatResume` boundary onto `State::flat_resumes`, parks
  the resumer's `Frame` in its `ThreadInner::parked`, swaps threads and moves arguments directly
  into the coroutine's target slots (`Heap::switch_thread_flat_resume`, updating `State::resumers`,
  `thread_ref`, `ran_since_gc`, byte accounting, `n_ccalls`, `nny = 0` and `tm_floor`), and
  continues the same `execute_from` loop directly via `run_threaded_direct` (for parked resumes) or
  frame 1 (for fresh starts). The resumer's `CallInfo::rust` is omitted on the hot path and
  materialized lazily (`State::materialize_flat_frame`) if `debug` inspects the resumer or if an
  error, hook return, or overflow unwinds through it.
- **Resume-boundary records, yields, returns and errors.** Each `FlatResume` records the call's
  function slot `func`, the resumer's Lua frame index `ci`, its index in `State::resumers`
  (`resumer_idx`), its wanted result count `nresults`, and bit flags (`FLAT_RESUME`, `FLAT_TFOR`,
  `FLAT_FRAME_PUSHED`). `State::execute_protected` saves `resume_base = self.flat_resumes.len()`
  on entry, so nested runs never touch an outer run's boundaries.
  - On `FastExit::Yield(nres)` while `flat_resumes.len() > resume_base`, `execute_from` runs
    `check_gc` if due, marks the coroutine `ThreadStatus::Yield`, pops `FlatResume`, and swaps back
    (`Heap::switch_thread_flat_yield`), parking the coroutine's frame (when `frames.len() == 3`),
    restoring the resumer's parked `Frame` in place, and delivering the `nres` yielded values
    directly to `flat.func` (`true, ...` for `resume`, the values for `wrap`, respecting
    `nresults`/`MULTRET` and `"too many results to resume"`), then continuing directly via
    `run_threaded_direct` (or reloading if `upval_epoch` or `hooks.mask` changed).
  - On a normal return from the coroutine's body (`FastExit::FreshReturn`, `op::Return*`,
    `op::TailCall`, `FastExit::TailRustCall`), the coroutine ends with `ThreadStatus::Ok` and
    `top == 1` (dead), and the results are delivered the same way.
  - On a general yield (`Err(Status::Yield)`), `Status::CloseSelf`, or any error while
    `flat_resumes.len() > resume_base`, `State::recover_in_run` catches it at the topmost
    `FlatResume` before checking `PCALLED` frames (a flat-entered coroutine has `nny == 0`, so it
    has no `PCALLED` frames of its own). General yields deliver their values and resume the
    resumer; `CloseSelf` delivers 0 values or its `__close` error; errors kill the coroutine with
    the error object on its stack (`run_resume`'s error branch), switch back with `keep = 1`, and
    either return `false, err` (`coroutine.resume`) or close the coroutine's to-be-closed variables
    and re-raise the error in the resumer with the `where_(1)` prefix for strings (`aux_wrap`),
    which then loops in `recover_in_run` so any enclosing `PCALLED` frame or outer `FlatResume`
    catches it. When `flat_resumes.len() == resume_base`, errors and yields take the existing path
    without extra work.
- **`n_ccalls` / `LUAI_MAXCCALLS`.** Each flat resume sets the coroutine's `n_ccalls` to the
  resumer's `n_ccalls + 1` (identical to `run_resume`). When `n_ccalls + 1 >= max_c_calls` (or
  `+ 2` for `OP_TFORCALL`), the call takes the general path so `State::resume` and `State::call`
  produce Lua 5.5.1's exact `C stack overflow` / `error in error handling` limits and messages for
  nested coroutines (`cstack.lua`).
- **What keeps the general path.** Hooks enabled in either thread (`hooks.mask != 0`), continuations
  (`pcall` yields, `call_k`/`pcall_k`), yields from nested runs or deeper frames (frame count != 3
  or no parked frame), Rust function bodies, open arguments (`B == 0`), tail calls, dead/running/
  non-suspended coroutines, argument-check and stack-overflow errors, `coroutine.close`, `debug`
  functions on suspended threads, and debug or `opcode-stats` builds all use the existing general
  path unchanged.

### Slow-path tail-call audit (#128)

Auditing every `rust_lua::vm::threaded::*` function in the release CLI binaries (both default and
`--features jit`, `rustc 1.99.1`, x86-64 Linux, `objdump -d --no-show-raw-insn -C`) found two
`#[cold]` slow paths where LLVM emitted a non-tail `call *(%r10,%rax,8)` instead of `jmp *`:

- **`op_setupval_slow`**: `Heap::upvalue_set` returns `Result<Option<(Gc<Thread>, usize)>, StaleHandle>`
  via a stack slot whose address was merged across branches (`lea`/`mov %rsp`), while `dispatch` was
  invoked inside the `match` arms before that temporary's lifetime ended. Every slow-path write
  (open upvalue on the current or another thread, closed collectable upvalue, or upvalue index >= 2)
  leaked ~88 bytes per iteration, aborting a hot loop after ~90k iterations on an 8 MiB stack.
- **`op_gettable_slow`**: the non-integer key branch passed stack addresses (`sret` result and `&key`)
  to `Table::get` and invoked `dispatch` inside the `match` arms, leaking ~136 bytes per iteration.

Both slow paths now split their body into a `#[cold] #[inline(never)]` leaf helper
(`setupval_slow_inner`, `gettable_slow_inner`) returning a register-sized status (`bool` /
`SlowStatus`). The outer `op_setupval_slow` and `op_gettable_slow` wrappers hold no stack allocas
and end in a single sibling `jmp *(%r11,%rax,8)` on success or `ret` via `bail` on exit.

Audit of every `#[cold]` slow path in `vm/threaded.rs` after #128 (zero non-tail `dispatch` calls
across all 88 functions in the default release binary and 94 functions in the `--features jit`
release binary):

| Function | Feature | Work / calls | Verified exit(s) |
|---|---|---|---|
| `bail_trap` | `not(jit)` | `bail` only (never calls `dispatch`) | `ret` |
| `op_getupval_slow` | all | inline `read_upval` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_setupval_slow` | all | calls leaf `setupval_slow_inner` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_gettabup_slow` | all | inline `read_upval` + `get_short_str_ref` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_getfield_mt` | all | merged with `op_self_mt` by LLVM ICF (`op_getfield` tail-`jmp`s to `op_self_mt`) | `jmp *(%r11,%rax,8)`, `ret` |
| `op_self_mt` | all | calls `fast_index_chain` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_geti_slow` | all | calls `Table::get_int_hash_ref` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_gettable_slow` | all | calls leaf `gettable_slow_inner` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_setfield_slow` | all | calls `Table::insert_absent`, `Heap::barrier_back_slow` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_seti_slow` | all | calls `Table::fast_set_int_fallback`, `Heap::barrier_back_slow` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_settable_slow` | all | calls `Heap::table_fast_set`, `Table::fast_set_int_fallback`, `Heap::barrier_back_slow` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_forloop_float` | all | no calls; tail-`jmp`s to `bail_trap` / `op_forloop_float_trap` | `jmp *(%r11,%rax,8)`, tail `jmp`, `ret` |
| `op_backedge_slow::<0,1,3>` | `jit` | calls leaf `backedge_slow_inner` -> `hotloop::on_backedge_with_env` | `jmp *(%r11,%rax,8)`, `ret` |
| `op_jmp_trap` | `jit` | tail-`jmp`s to `op_backedge_slow::<3>` | `jmp *(%r11,%rax,8)`, tail `jmp`, `ret` |
| `op_forloop_int_trap` | `jit` | tail-`jmp`s to `op_backedge_slow::<0>` | `jmp *(%r11,%rax,8)`, tail `jmp`, `ret` |
| `op_forloop_float_trap` | `jit` | tail-`jmp`s to `op_backedge_slow::<1>` | `jmp *(%r11,%rax,8)`, tail `jmp`, `ret` |
| `op_tforloop_trap` | `jit` | calls `hotloop::on_backedge` | `jmp *(%r11,%rax,8)`, `ret` |

## Hot-loop tier (`jit`)

The opt-in `jit` Cargo feature (`vm/hotloop/`) compiles hot Lua loops into safe Rust
register-IR kernels (`LoopKernel`) executed in bounded batches with zero `unsafe` code
and full `no_std` (including `riscv32imc-unknown-none-elf`) support. See
[hot-loops.md](hot-loops.md) for benchmarks and design measurements.

### Architecture

- **Hotness counting and per-prototype cache.** Each `ProtoData` owns a `ProtoLoopCache`
  (compiled out when `jit` is disabled or `opcode-stats` is enabled). Its inline probe tracks
  the first hot backedge without allocating; additional loops in the same prototype promote
  lazily to a heap-backed `LoopTable` whose bytes are accounted in `ProtoData::heap_bytes()`
  and guarded by `Heap::has_headroom()` so memory limits stay exact. Because the cache lives
  on `ProtoData` itself and holds no GC handles or `Value`s, reloading a chunk or collecting
  an old prototype can never run another prototype's cached kernel, and `LuaProto::trace`
  needs no changes.
- **Recognition threshold and negative caching.** A backedge counts up to `HOT_THRESHOLD`
  (64) before recognition runs once. An integer `OP_FORLOOP` is also offered to the nested-loop
  recognizer (`nested.rs`, #139) at its first backedge, because each iteration of an outer loop
  already ran a whole inner loop; if that fails it keeps counting. Unrecognized loops are cached as `LoopState::Negative`
  and never re-analyzed. Once every backedge in a prototype is cached negative (or while
  running inside a sealed straight-line negative loop), the threaded VM points its single
  `FastState::backedge_trap` flag directly at `ctx.interrupt`, so subsequent iterations pay
  only the normal interrupt poll. When a prototype's first loop turns negative,
  `others_statically_negative` runs the recognizers once over its other `OP_FORLOOP` and
  backward `OP_JMP` backedges (recognition depends only on the bytecode); if none compiles,
  the prototype is all-negative at once instead of after each loop has been counted (#142).
- **Re-arming the trap on prototype switches (#142).** Nothing reads `backedge_trap` while a
  prototype without `OP_FORLOOP` or backward `OP_JMP` runs; `ProtoLoopCache::classify_backedges`
  records this when the prototype enters `proto_cache`. A call re-arms the trap only if the
  callee has such a backedge, a return only if the returning function has one, and a tail call
  if either has. A return or tail call from a function with such a backedge into one without
  sets `HOTLOOP_WATCH`, so the trap is always the running prototype's own flag, `HOTLOOP_WATCH`,
  or (in a prototype without such backedges) what its nearest caller with one needs. The
  backedge trap handlers silence a `HOTLOOP_WATCH` trap again in a quiet prototype.
- **Backedge hooks.** Both the threaded release interpreter (`vm/threaded.rs`) and the
  general fast interpreter (`vm/execute.rs::exec_fast`) hook all four loop backedge shapes:
  integer `OP_FORLOOP` (`BackedgeKind::ForInt`), float `OP_FORLOOP` (`BackedgeKind::ForFloat`),
  `OP_TFORLOOP` (`BackedgeKind::TFor`), and backward `OP_JMP` (`BackedgeKind::Jump`, covering
  both `while` and conditional `repeat ... until` backedges).
- **Demotion of rejecting kernels (#125).** Some guards can only fail at run time, such as a
  generic `for` whose iterator turns out not to be `next`/`ipairs`. A kernel whose entry guard
  fails before touching any register returns `ExecOutcome::Reject`; after `REJECT_LIMIT` (64)
  consecutive rejects `on_backedge_with_env` turns the loop into `LoopState::Negative` exactly
  like a statically rejected one and releases the kernel's bytes (`Heap::account_free`).
- **Array parts through views (#135, #137).** Kernels never index an array part as a slice.
  They read it through `Table::array_view()` (`ArrayView`: `at`, `get`, `range`, `iter`,
  `chunks`) and write it inside `Heap::table_array_batch_mut` through `ArrayViewMut` (`fill`,
  `range_mut`, `iter_mut` with `SlotMut`), so only `table/array.rs` knows the layout. The bulk
  kernels use runs found by scanning only the tag bytes, 16 per block (#137): `int_prefix`/
  `int_suffix` give an `IntRun` of integer payloads (`sum`, `first`, `last`), `int_or_nil_prefix`
  an `IntOrNilRun` in `next` order (`sum_values`, `sum_keys`, nil payloads ignored),
  `non_nil_prefix` and `live_key_sum` serve `ipairs` and `next` over keys, and
  `int_prefix_mut`/`int_suffix_mut` give an `IntRunMut` whose `map` rewrites only cells.
  `set_int_sequence` writes an affine integer sequence as one tag fill plus the cells.
- **Bypass guarantees.** Debug hooks always execute in the slow loop (`State::execute`),
  never entering `exec_fast`/`exec_threaded`, and `opcode-stats` disables the `jit` tier at
  compile time (`#[cfg(all(feature = "jit", not(feature = "opcode-stats")))]`).

### Side-exit and commit contract

Every kernel executed by `vm/hotloop/mod.rs::execute_kernel` MUST obey five invariants
(enforced by unit tests in `vm/hotloop/mod.rs` and differential VM tests in
`vm/tests/hotloop.rs`):

1. **Whole iterations only.** Each iteration validates every dynamic guard (register tags,
   array bounds, metatable absence, divisor/overflow preconditions) before committing any
   observable register or table writes. If a guard fails before or during an iteration,
   none of that iteration's writes are visible on exit.
2. **Exact interpreter resume state.** On return, registers and the returned `ExecOutcome`
   (`Continue` to take the normal backedge target, or `JumpTo(pc)` for an explicit PC) leave
   the VM at the exact instruction and state regular interpretation would have reached after
   the committed iterations. `Reject` (entry guard failed, nothing committed) behaves as
   `Continue` for the interpreter and never leaves `on_backedge_with_env`.
3. **No GC safe points.** Kernels receive `ExecCtx` (never `&mut State`), cannot re-enter
   Lua, cannot invoke metamethods or finalizers, and never trigger garbage collection.
4. **No allocations during execution.** Kernels never allocate on the Lua `Heap` or the
   Rust heap during `execute_kernel`. (One-time `LoopTable` growth during recognition
   happens outside kernel execution and is accounted in `ProtoData::heap_bytes()`.)
5. **Bounded interrupt latency.** Kernels check `ctx.interrupt.load(Ordering::Relaxed)`
   before starting a batch and at least once per `BATCH_LIMIT` (4096) iterations; when set,
   they return without starting another batch so the backedge bails immediately to
   `FastExit::Trap`. The one exception is the commit pass of a folded nested loop (#139):
   halfway through it the table matches no interpreter state, so it runs without checks. It
   is capped at `FOLD_MAX_ELEMS` (2^20) elements, about 1 ms; the validation and summing
   passes and the composition of the per-pass maps before it still check every `BATCH_LIMIT`
   steps and give up without changes (owner decision, 2026-12-08).

### Coverage

| Loop shape | Accelerated bodies | Falls back to the interpreter on |
|---|---|---|
| Numeric `for`, integer or float (#127) | straight-line `MOVE`, `LOAD*`, arithmetic, bitwise and shift ops | non-number operands, integer `//0`/`%0`, failed float-to-integer conversion |
| Numeric `for` over table array parts (#123) | the above plus `GETI`, `SETI`, `GETTABLE`/`SETTABLE` with integer keys, `GETUPVAL`, `LEN` | metatables with `__index`/`__newindex`/`__len`, keys outside the array part, `nil` writes |
| `while` and `repeat ... until` (#124) | #127 bodies, `LT`/`LE`/`EQ` and immediate/constant forms, `TEST`, `break`, `goto continue` | anything outside the single-entry loop, non-number comparisons |
| Generic `for` over `ipairs`, `pairs`, `next` (#125) | #127 and #123 bodies, or empty | any other iterator (including `__pairs` results), metatables, inserts into the traversed table, `nil` writes, invalid `next` keys |
| Integer numeric `for` around one inner integer `for` over an array part (#139) | setup of constants and loop-invariant registers, then an inner body that is a #123 fill, integer read-modify-write or integer sum; the remaining passes run at once in closed form | floats or holes in the range, metatables with `__index`/`__newindex`, keys outside the array part, inner step other than ±1, inner ranges above 2^20 elements, setup that depends on the outer loop |

Every fallback is a side exit under the contract above: the interpreter continues at the exact
PC with the exact registers. Loops with calls, closures, string operations, concatenation or
upvalue writes are not recognized and always run in the interpreter.

### Recognizer modules

Recognition dispatches by `BackedgeKind` to five disjoint shape modules so follow-up issues
can land independently:

| Module | `BackedgeKind` | Status / issue |
|---|---|---|
| `vm/hotloop/arith.rs` | `ForInt`, `ForFloat` | Implemented in #127 (straight-line integer, float & bitwise arithmetic `for` loops) |
| `vm/hotloop/array.rs` | `ForInt` | Implemented in #123 (table array read/write/RMW, `GETI`/`SETI`/`GETTABLE`/`SETTABLE`/`GETUPVAL`/`MOVE`/`LEN`) |
| `vm/hotloop/nested.rs` | `ForInt` | Implemented in #139 (folds an outer loop around one inner #123 array loop: last pass only for fills, composed affine maps for integer read-modify-write, `acc + P * sum` for integer sums; recognized at the outer loop's first backedge) |
| `vm/hotloop/whileloop.rs` | `Jump` | Implemented in #124 (`while` and `repeat ... until` loops with arithmetic, comparisons, `break`, `goto continue`) |
| `vm/hotloop/generic.rs` | `TFor` | Implemented in #125 (`ipairs`, `pairs`, `next` over plain tables by iterator handle identity, `luaH_next` order, #127/#123 bodies; loops whose entry guard keeps rejecting are demoted) |

Each module exposes `pub(super) fn recognize(ctx: &RecognizeCtx<'_>) -> Option<LoopKernel>`.
`arith.rs` emits `LoopKernel::Arith`, which validates live-in types at entry and executes up to
`BATCH_LIMIT` complete iterations over unboxed `i64`/`f64` slot arrays (with exact wrapping
closed forms for integer affine reductions, provably zero-rounding dyadic folding or sequential
native `f64` for float affine loops, 4×-unrolled pipelined division with strictly left-to-right
IEEE 754 accumulation for rational series, and a general monomorphic register-IR executor with
per-iteration snapshot/rollback for integer `//`/`%` by zero and float-to-integer failures).
`whileloop.rs` emits `LoopKernel::While`, which validates single-entry backward-`JMP` loops
(including conditional `repeat ... until` backedges, forward `break` exits, `goto continue`,
and jump-threaded branches to the same loop header), evaluates all ten comparison/test opcodes
using `crate::number`'s exact `num_lt`/`num_le`/`num_eq` (`LTnum`/`LEnum`/`l_intfitsf`,
including NaN), and executes bounded batches via counted integer affine closed form, native
modular linear recurrence (with exact bitmask/Mersenne/reciprocal constant division), or a
monomorphic basic-block CFG executor with dirty-register writeback masks and snapshot/rollback,
returning `ExecOutcome::JumpTo(exit_pc)` on exit or `ExecOutcome::Continue` at `loop_start`.

`array.rs` emits `LoopKernel::Array`, which guards metatable absence (or absence of
`__index`/`__newindex`/`__len` via `Heap::find_short_str` + `Table::fast_tm`), array-part bounds,
non-nil writes, and invariant upvalues, and executes up to `BATCH_LIMIT` complete iterations via
contiguous slice fast paths (`ReadSum`, `ConstFill`, `AffineFill`, `AffineRmw`) or a general
`[Value; 32]` register-IR executor with stack-local undo-log rollback and `luaC_barrierback`
write barriers (`Heap::table_set_array_slot` / `Heap::table_array_batch_mut`).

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
  `__index`/`__newindex` chains at their limit, the deepest patterns (also at the top of a chain
  of nested `gsub` replacement functions), and 100k-iteration loops through threaded slow paths
  (`op_setupval_slow` and `op_gettable_slow`, #128), on a 2 MiB thread.
- `hotloop.rs`, `hotloop_arith.rs`, `hotloop_array.rs`, `hotloop_while.rs`, `hotloop_generic.rs`,
  `hotloop_nested.rs`: differential snippets for each loop shape of the `jit` tier (#122–#125,
  #139); without `jit` they check the interpreter alone.
- `hotloop_fuzz.rs` (`jit` only, #126): a deterministic generator of random programs covering
  every accelerated loop shape, wrap-around, NaN/±0/infinities, type changes and metatables
  between calls, constant divisors, `break`/`goto continue`, traversal of modified tables and
  count hooks. Each program runs with the hot-loop tier off (the test-only `Heap::hotloops_off`)
  and on, with the same string hash seed, and output, error and byte accounting must match.
  300 small programs run in `cargo xtask ci test`; the ignored `random_hot_loops_long_run` runs
  any number (`RUST_LUA_HOTLOOP_FUZZ`, `RUST_LUA_HOTLOOP_FUZZ_SEED`) and also compares
  hash-order-independent programs with a reference Lua (`RUST_LUA_HOTLOOP_FUZZ_LUA`).
