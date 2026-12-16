//! The full-screen interface of `rust-lua --tui` (#18).
//!
//! The interface is a small terminal application on top of ratatui and crossterm:
//!
//! - [`terminal`] enters raw mode and the alternate screen and restores everything on every
//!   exit path, including panics;
//! - [`input`] reads terminal events on a background thread and turns Ctrl-C into an interrupt
//!   while a chunk runs;
//! - [`editor`] is the multi-line buffer with highlighting and the shared history;
//! - [`output`] captures standard output and error into the scrollable output pane;
//! - [`app`] is the state machine and renders the panes.
//!
//! Lua and drawing stay on the main thread (`Lua` is `!Send`). The output sink captures the
//! output buffer and a weak handle to the UI so it can redraw at most every ~50 ms while a long
//! chunk prints, without borrowing the UI across a Lua call.

mod app;
mod editor;
mod input;
mod inspector;
mod output;
mod stdin;
mod terminal;

use std::cell::RefCell;
use std::io;
use std::process::ExitCode;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use rust_lua::{InterruptHandle, Lua};

use crate::run::{self, Interrupts, Startup};
use crate::session::{HistoryFile, Messages};

use self::app::{Action, App};
use self::input::{Input, Received};
use self::output::{OutputBuffer, Style as OutputStyle};
use self::stdin::StdinOutcome;
use self::terminal::TuiTerminal;

/// How often the input thread and the main loop wake up without an event.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// The minimum interval between two redraws from the output sink while a chunk runs.
const REDRAW_INTERVAL: Duration = Duration::from_millis(50);

/// The shared UI: the app state and the real terminal. The output sinks only hold a `Weak` to
/// it, so they may append output and ask for a redraw while Lua runs without keeping it alive.
struct Ui {
    app: App,
    terminal: TuiTerminal,
    last_redraw: Instant,
}

impl Ui {
    fn draw(&mut self) -> io::Result<()> {
        let Ui {
            app,
            terminal,
            last_redraw,
        } = self;
        terminal.draw(|frame| app.draw(frame))?;
        *last_redraw = Instant::now();
        Ok(())
    }

    fn draw_if_due(&mut self) -> io::Result<()> {
        if self.last_redraw.elapsed() >= REDRAW_INTERVAL {
            self.draw()
        } else {
            Ok(())
        }
    }
}

/// Errors and warnings of `session` for the full-screen interface: written to the shared
/// output buffer in red, with a redraw if one is due.
struct UiMessages {
    output: Rc<RefCell<OutputBuffer>>,
    ui: Weak<RefCell<Ui>>,
}

impl UiMessages {
    fn new(output: Rc<RefCell<OutputBuffer>>, ui: Weak<RefCell<Ui>>) -> UiMessages {
        UiMessages { output, ui }
    }

    fn push(&self, message: &str) {
        self.output
            .borrow_mut()
            .push_message(OutputStyle::Error, message);
        if let Some(ui) = self.ui.upgrade()
            && let Ok(mut ui) = ui.try_borrow_mut()
        {
            let _ = ui.draw_if_due();
        }
    }
}

impl Messages for UiMessages {
    fn error(&mut self, message: &str) {
        self.push(message);
    }

    fn warning(&mut self, message: &str) {
        self.push(message);
    }
}

/// Runs the interface on the terminal until the user leaves it, and returns the exit code.
pub fn run(lua: &mut Lua, interrupts: &Interrupts, startup: &Startup<'_>) -> ExitCode {
    let terminal = match TuiTerminal::enter() {
        Ok(terminal) => terminal,
        Err(error) => {
            eprintln!("{}: {error}", startup.progname());
            return ExitCode::FAILURE;
        }
    };

    let output = Rc::new(RefCell::new(OutputBuffer::new()));
    let input = Input::spawn(lua.interrupt_handle());
    let app = App::new(output.clone(), HistoryFile::locate(), Some(input), lua);
    let ui = Rc::new(RefCell::new(Ui {
        app,
        terminal,
        last_redraw: Instant::now(),
    }));
    let weak = Rc::downgrade(&ui);

    let stdout_output = output.clone();
    let stdout_ui = Weak::clone(&weak);
    lua.set_stdout(move |bytes| {
        stdout_output
            .borrow_mut()
            .push_bytes(OutputStyle::Normal, bytes);
        if let Some(ui) = stdout_ui.upgrade()
            && let Ok(mut ui) = ui.try_borrow_mut()
        {
            let _ = ui.draw_if_due();
        }
    });
    let stderr_output = output.clone();
    let stderr_ui = Weak::clone(&weak);
    lua.set_stderr(move |bytes| {
        stderr_output
            .borrow_mut()
            .push_bytes(OutputStyle::Error, bytes);
        if let Some(ui) = stderr_ui.upgrade()
            && let Ok(mut ui) = ui.try_borrow_mut()
        {
            let _ = ui.draw_if_due();
        }
    });

    let exit_code = run_ui(&ui, lua, interrupts, startup, &output);
    if let Ok(mut ui) = ui.try_borrow_mut() {
        ui.app.stop();
        ui.terminal.restore();
    }
    exit_code
}

fn run_ui(
    ui: &Rc<RefCell<Ui>>,
    lua: &mut Lua,
    interrupts: &Interrupts,
    startup: &Startup<'_>,
    output: &Rc<RefCell<OutputBuffer>>,
) -> ExitCode {
    {
        let Ok(mut ui_ref) = ui.try_borrow_mut() else {
            return ExitCode::FAILURE;
        };
        ui_ref
            .app
            .output
            .borrow_mut()
            .push_message(OutputStyle::Normal, &run::version_line());
        if let Err(error) = ui_ref.draw() {
            eprintln!("rust-lua: cannot draw the interface: {error}");
            return ExitCode::FAILURE;
        }
    }

    {
        let Ok(mut ui_ref) = ui.try_borrow_mut() else {
            return ExitCode::FAILURE;
        };
        ui_ref.app.start_evaluation();
        if let Err(error) = ui_ref.draw() {
            eprintln!("rust-lua: cannot draw the interface: {error}");
            return ExitCode::FAILURE;
        }
    }
    install_stdin(lua, Rc::downgrade(ui));
    let mut messages = UiMessages::new(output.clone(), Rc::downgrade(ui));
    let startup_error = match startup.run(lua, interrupts) {
        Ok(()) => None,
        Err(error) => {
            let message = run::message(startup.progname(), &error);
            messages.error(&message);
            Some(message)
        }
    };
    {
        let Ok(mut ui_ref) = ui.try_borrow_mut() else {
            return ExitCode::FAILURE;
        };
        ui_ref.app.finish_evaluation(lua, startup_error);
        if let Err(error) = ui_ref.draw() {
            eprintln!("rust-lua: cannot draw the interface: {error}");
            return ExitCode::FAILURE;
        }
    }

    loop {
        let received = {
            let Ok(ui_ref) = ui.try_borrow_mut() else {
                return ExitCode::FAILURE;
            };
            ui_ref.app.next_event(POLL_INTERVAL)
        };
        let event = match received {
            Received::Event(event) => event,
            Received::Timeout => continue,
            Received::Closed => break,
        };
        let action = {
            let Ok(mut ui_ref) = ui.try_borrow_mut() else {
                return ExitCode::FAILURE;
            };
            let action = ui_ref.app.handle_event(event, lua);
            if !matches!(action, Action::Evaluate(_) | Action::Quit)
                && let Err(error) = ui_ref.draw()
            {
                eprintln!("rust-lua: cannot draw the interface: {error}");
                return ExitCode::FAILURE;
            }
            action
        };
        match action {
            Action::None => {}
            Action::Quit => break,
            Action::Evaluate(function) => {
                {
                    let Ok(mut ui_ref) = ui.try_borrow_mut() else {
                        return ExitCode::FAILURE;
                    };
                    ui_ref.app.start_evaluation();
                    if let Err(error) = ui_ref.draw() {
                        eprintln!("rust-lua: cannot draw the interface: {error}");
                        return ExitCode::FAILURE;
                    }
                }
                install_stdin(lua, Rc::downgrade(ui));
                let mut messages = UiMessages::new(output.clone(), Rc::downgrade(ui));
                let error = crate::session::run(lua, interrupts, &function, &mut messages);
                {
                    let Ok(mut ui_ref) = ui.try_borrow_mut() else {
                        return ExitCode::FAILURE;
                    };
                    ui_ref.app.finish_evaluation(lua, error);
                    if let Err(error) = ui_ref.draw() {
                        eprintln!("rust-lua: cannot draw the interface: {error}");
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
    }
    ExitCode::SUCCESS
}

/// Installs the Lua standard-input callback for the interface, resetting the end-of-input
/// state of a previous evaluation (`Lua::set_stdin` resets its callback's EOF).
fn install_stdin(lua: &mut Lua, ui: Weak<RefCell<Ui>>) {
    let interrupts = lua.interrupt_handle();
    lua.set_stdin(move || read_stdin_line(&ui, &interrupts));
}

/// The blocking `stdin>` prompt run inside the Lua input callback: switches the editor to
/// prompt mode, waits for events from the input thread and redraws, and returns the submitted
/// line (with `\n`) or `None` at Ctrl-D/Ctrl-C. It never touches the Lua state.
fn read_stdin_line(ui: &Weak<RefCell<Ui>>, interrupts: &InterruptHandle) -> Option<Vec<u8>> {
    let ui = ui.upgrade()?;
    {
        let Ok(mut ui_ref) = ui.try_borrow_mut() else {
            return None;
        };
        ui_ref.app.begin_stdin_prompt();
        let _ = ui_ref.draw();
    }
    let outcome = loop {
        if interrupts.is_pending() {
            break StdinOutcome::Eof;
        }
        let received = {
            let Ok(ui_ref) = ui.try_borrow() else {
                break StdinOutcome::Eof;
            };
            ui_ref.app.next_event(POLL_INTERVAL)
        };
        match received {
            Received::Timeout => {
                if let Ok(mut ui_ref) = ui.try_borrow_mut() {
                    let _ = ui_ref.draw_if_due();
                }
            }
            Received::Closed => break StdinOutcome::Eof,
            Received::Event(event) => {
                let Ok(mut ui_ref) = ui.try_borrow_mut() else {
                    break StdinOutcome::Eof;
                };
                let outcome = ui_ref.app.handle_stdin_event(event);
                let _ = ui_ref.draw();
                if !matches!(outcome, StdinOutcome::Continue) {
                    break outcome;
                }
            }
        }
    };
    {
        if let Ok(mut ui_ref) = ui.try_borrow_mut() {
            ui_ref.app.end_stdin_prompt();
            let _ = ui_ref.draw();
        }
    }
    match outcome {
        StdinOutcome::Line(line) => Some(line),
        StdinOutcome::Eof | StdinOutcome::Continue => None,
    }
}
