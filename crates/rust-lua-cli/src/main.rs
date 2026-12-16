//! `rust-lua`: the command-line interpreter and REPL of rust-lua.
//!
//! It follows the standalone interpreter of the reference (`lua.c`):
//! `rust-lua [options] [script [args]]` runs `LUA_INIT`, the `-e`/`-l`
//! arguments and the script, then enters the REPL with `-i` (or when there
//! is nothing else to run and standard input is a terminal). See
//! [`run`] for the port of `pmain`, [`session`] for the REPL logic of `doREPL` and [`repl`]
//! for its plain front end. With the `tui` feature, `rust-lua --tui` runs the same in the
//! full-screen interface ([`tui`]).

use std::process::ExitCode;

mod args;
// The TUI editor uses it; the binary without the `tui` feature does not.
#[cfg_attr(
    all(not(feature = "tui"), not(test)),
    expect(dead_code, reason = "used by the TUI editor")
)]
mod highlight;
mod memlimit;
mod repl;
mod run;
mod session;
#[cfg(feature = "opcode-stats")]
mod stats;
#[cfg(feature = "tui")]
mod tui;

fn main() -> ExitCode {
    run::main()
}
