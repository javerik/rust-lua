//! The input thread of the full-screen interface.
//!
//! Lua is not [`Send`](std::marker::Send), so the state and the drawing stay on the main
//! thread. A small background thread reads crossterm events and puts them in a channel for
//! the main loop. While a chunk runs the main loop is inside Lua and cannot read the channel,
//! so the thread watches a shared `running` flag: Ctrl-C then calls
//! [`InterruptHandle::interrupt`] directly, and when idle it is delivered as an ordinary key
//! event so the app can clear the editor.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rust_lua::InterruptHandle;

/// How long the input thread waits for an event before checking its stop flag.
const POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// What came from the input thread during a bounded wait.
pub enum Received {
    /// A terminal event.
    Event(Event),
    /// Nothing arrived within the timeout.
    Timeout,
    /// The input thread has ended.
    Closed,
}

/// The event channel and the thread that feeds it.
pub struct Input {
    receiver: Receiver<Event>,
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Starts the input thread for the state behind `interrupts`.
    ///
    /// The thread ends when [`Input::stop`] is called or when reading terminal events fails.
    pub fn spawn(interrupts: InterruptHandle) -> Input {
        let (sender, receiver) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_running = Arc::clone(&running);
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("rust-lua-tui-input".to_string())
            .spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match event::poll(POLL_TIMEOUT) {
                        Ok(true) => match event::read() {
                            Ok(event) => {
                                if let Event::Key(key) = &event
                                    && key.kind == KeyEventKind::Release
                                {
                                    continue;
                                }
                                let running = thread_running.load(Ordering::Relaxed);
                                if let Some(event) = route_event(event, running, &interrupts)
                                    && sender.send(event).is_err()
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        },
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
            })
            .expect("cannot start the TUI input thread");
        Input {
            receiver,
            running,
            stop,
            thread: Some(thread),
        }
    }

    /// An input value without a thread, with a sender for synthetic events.
    #[cfg(test)]
    pub fn headless() -> (Input, mpsc::Sender<Event>, Arc<AtomicBool>) {
        let (sender, receiver) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(false));
        (
            Input {
                receiver,
                running: Arc::clone(&running),
                stop: Arc::new(AtomicBool::new(false)),
                thread: None,
            },
            sender,
            running,
        )
    }

    /// Waits at most `timeout` for the next terminal event.
    pub fn recv_timeout(&self, timeout: Duration) -> Received {
        match self.receiver.recv_timeout(timeout) {
            Ok(event) => Received::Event(event),
            Err(RecvTimeoutError::Timeout) => Received::Timeout,
            Err(RecvTimeoutError::Disconnected) => Received::Closed,
        }
    }

    /// Records whether a chunk is running: Ctrl-C is an interrupt while it is, and a key
    /// event while it is not.
    pub fn set_running(&self, running: bool) {
        self.running.store(running, Ordering::Relaxed);
    }

    /// Stops the input thread and waits for it to end.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether `key` is Ctrl-C.
pub fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
}

/// Routes one terminal event while a chunk is (`running`) or is not running.
///
/// Ctrl-C while a chunk runs calls `interrupts.interrupt()` and is still delivered, so a
/// waiting `stdin>` prompt wakes up and returns to Lua, which then reports `interrupted!`.
/// Every other event is returned for the main loop or the prompt.
///
pub fn route_event(event: Event, running: bool, interrupts: &InterruptHandle) -> Option<Event> {
    if running
        && let Event::Key(key) = &event
        && is_ctrl_c(key)
    {
        interrupts.interrupt();
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_lua::Lua;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn ctrl_c_interrupts_a_running_chunk_and_reaches_the_app_when_idle() {
        let lua = Lua::new();
        let interrupts = lua.interrupt_handle();
        let ctrl_c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);

        assert!(matches!(
            route_event(ctrl_c.clone(), true, &interrupts),
            Some(Event::Key(_))
        ));
        assert!(interrupts.is_pending());

        let idle = route_event(ctrl_c, false, &interrupts);
        assert!(matches!(idle, Some(Event::Key(_))));
    }

    #[test]
    fn other_keys_are_always_delivered() {
        let lua = Lua::new();
        let interrupts = lua.interrupt_handle();
        let event = key(KeyCode::Char('x'), KeyModifiers::empty());
        assert!(route_event(event.clone(), true, &interrupts).is_some());
        assert!(route_event(event, false, &interrupts).is_some());
    }

    #[test]
    fn headless_input_tracks_the_running_flag_and_sends_events() {
        let (input, sender, running) = Input::headless();
        assert!(!running.load(Ordering::Relaxed));
        input.set_running(true);
        assert!(running.load(Ordering::Relaxed));
        sender
            .send(key(KeyCode::Char('x'), KeyModifiers::empty()))
            .unwrap();
        assert!(matches!(
            input.recv_timeout(Duration::from_millis(10)),
            Received::Event(Event::Key(_))
        ));
        drop(sender);
        assert!(matches!(
            input.recv_timeout(Duration::from_millis(1)),
            Received::Closed
        ));
    }
}
