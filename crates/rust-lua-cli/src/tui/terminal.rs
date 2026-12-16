//! The real terminal of the full-screen interface: raw mode, the alternate screen and the
//! restore guard that puts everything back on every exit path.
//!
//! Entering raw mode and the alternate screen is undone by [`RestoreGuard`] on `Drop`, so a
//! normal return, an error return and an unwind all restore the terminal. A panic hook is
//! installed before raw mode is enabled, because the default hook prints the panic message to
//! the alternate screen; it restores the terminal first and then calls the previous hook.

use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{Frame, Terminal};

/// Set when a panic hook has been installed, so a second run does not chain hooks forever.
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Runs `restore` once, when explicitly restored or dropped, including during an unwind.
///
/// The test in this module checks the unwind path. The real terminal uses it around raw mode
/// and the alternate screen.
pub struct RestoreGuard {
    restored: bool,
    restore: Box<dyn FnMut()>,
}

impl RestoreGuard {
    /// A guard that runs `restore` at most once.
    pub fn new(restore: impl FnMut() + 'static) -> RestoreGuard {
        RestoreGuard {
            restored: false,
            restore: Box::new(restore),
        }
    }

    /// Restores now, if that has not happened yet.
    pub fn restore(&mut self) {
        if !self.restored {
            self.restored = true;
            (self.restore)();
        }
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Undoes raw mode, mouse capture, bracketed paste, the alternate screen and the hidden
/// cursor. Safe to call more than once.
fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
}

/// Installs the panic hook that restores the terminal before the previous hook prints.
fn install_panic_hook() {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
}

/// The terminal of the running interface.
pub struct TuiTerminal {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    guard: Option<RestoreGuard>,
}

impl TuiTerminal {
    /// Installs the panic hook, enables raw mode, enters the alternate screen and turns on
    /// mouse capture and bracketed paste. Any failure restores what was already changed.
    pub fn enter() -> io::Result<TuiTerminal> {
        install_panic_hook();
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        ) {
            restore_terminal();
            return Err(error);
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(terminal) => terminal,
            Err(error) => {
                restore_terminal();
                return Err(error);
            }
        };
        Ok(TuiTerminal {
            terminal,
            guard: Some(RestoreGuard::new(restore_terminal)),
        })
    }

    /// Draws one frame. The terminal is resized first if its size changed.
    pub fn draw(&mut self, draw: impl FnOnce(&mut Frame)) -> io::Result<()> {
        self.terminal.autoresize()?;
        self.terminal.draw(draw)?;
        Ok(())
    }

    /// Restores the terminal now rather than on drop.
    pub fn restore(&mut self) {
        if let Some(mut guard) = self.guard.take() {
            guard.restore();
        }
    }
}

impl Drop for TuiTerminal {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn restore_guard_runs_once_on_unwind() {
        let calls = Arc::new(AtomicUsize::new(0));
        let restored = Arc::clone(&calls);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = RestoreGuard::new(move || {
                restored.fetch_add(1, Ordering::SeqCst);
            });
            panic!("unwind through the guard");
        }));
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn restore_guard_runs_once_when_restored_twice() {
        let calls = Arc::new(AtomicUsize::new(0));
        let restored = Arc::clone(&calls);
        let mut guard = RestoreGuard::new(move || {
            restored.fetch_add(1, Ordering::SeqCst);
        });
        guard.restore();
        guard.restore();
        drop(guard);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
