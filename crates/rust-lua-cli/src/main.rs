//! `rust-lua`: the command-line interpreter and REPL of rust-lua.
//!
//! It follows the standalone interpreter of the reference (`lua.c`):
//! `rust-lua [options] [script [args]]` runs `LUA_INIT`, the `-e`/`-l`
//! arguments and the script, then enters the REPL with `-i` (or when there
//! is nothing else to run and standard input is a terminal). See
//! [`run`] for the port of `pmain` and [`repl`] for `doREPL`.

use std::process::ExitCode;

mod args;
mod memlimit;
mod repl;
mod run;
#[cfg(feature = "opcode-stats")]
mod stats;

fn main() -> ExitCode {
    run::main()
}
