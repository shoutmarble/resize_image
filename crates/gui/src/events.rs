//! Process-wide event queue for tray and single-instance IPC.
//!
//! iced subscriptions can restart when windows open or close. The queue lives
//! for the whole process so a restarted subscription still sees later events.

use crate::tray::TrayEvent;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// Events that should reach the iced update loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    Show,
    ResizeCopied,
    SettingsChanged,
    Quit,
}

static QUEUE: OnceLock<Mutex<VecDeque<ShellEvent>>> = OnceLock::new();

fn queue() -> &'static Mutex<VecDeque<ShellEvent>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Pushes an event for the GUI subscription to pick up.
pub fn push(event: ShellEvent) {
    if let Ok(mut queue) = queue().lock() {
        queue.push_back(event);
    }
}

/// Pops the next queued event, if any.
pub fn pop() -> Option<ShellEvent> {
    queue().lock().ok().and_then(|mut queue| queue.pop_front())
}

/// Forwards tray and second-instance notifications into the process queue.
pub fn start_pumps(tray_events: Option<Receiver<TrayEvent>>, show_requests: Option<Receiver<()>>) {
    thread::Builder::new()
        .name("wasmffmpeg-events".into())
        .spawn(move || {
            loop {
                if let Some(rx) = tray_events.as_ref() {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(TrayEvent::Show) => push(ShellEvent::Show),
                        Ok(TrayEvent::ResizeCopied) => push(ShellEvent::ResizeCopied),
                        Ok(TrayEvent::SettingsChanged) => push(ShellEvent::SettingsChanged),
                        Ok(TrayEvent::Quit) => push(ShellEvent::Quit),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            // Keep serving instance requests even if the tray stops.
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                } else {
                    thread::sleep(Duration::from_millis(50));
                }

                if let Some(rx) = show_requests.as_ref() {
                    while rx.try_recv().is_ok() {
                        push(ShellEvent::Show);
                    }
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_survives_multiple_pops() {
        push(ShellEvent::Show);
        push(ShellEvent::Quit);
        assert_eq!(pop(), Some(ShellEvent::Show));
        assert_eq!(pop(), Some(ShellEvent::Quit));
        assert_eq!(pop(), None);
    }
}
