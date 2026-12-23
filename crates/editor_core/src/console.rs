//! What the editor has to say, where it can be read.
//!
//! `say!` and `complain!` send messages to the terminal and keep them here. A frontend's
//! output pane reads what was said so far with [`lines`] and hears each new line through
//! the listener it sets with [`set_listener`].

use std::cell::RefCell;
use std::collections::VecDeque;

/// The maximum number of retained output lines.
pub const KEPT: usize = 500;

thread_local! {
    /// The lines said so far, and who to tell about the next one.
    static LOG: RefCell<Log> = const { RefCell::new(Log::new()) };
}

/// Told of each line as it is said.
type Listener = Box<dyn Fn(Kind, &str)>;

/// What has been said, and who is listening.
struct Log {
    /// The lines, oldest first.
    lines: VecDeque<(Kind, String)>,
    /// Counts the changes to `lines`.
    revision: u64,
    /// The frontend's pane, once there is one.
    listener: Option<Listener>,
}

impl Log {
    const fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            revision: 0,
            listener: None,
        }
    }
}

/// What kind of line it is, which is what decides how it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something that happened.
    Said,
    /// Something that did not.
    Complaint,
}

/// Says something, in the console and on standard output.
///
/// Takes the arguments `println!` does.
#[macro_export]
macro_rules! say {
    ($($argument:tt)*) => {{
        let line = format!($($argument)*);
        $crate::console::to_terminal($crate::console::Kind::Said, &line);
        $crate::console::record_said(line);
    }};
}

/// Complains about something, in the console and on standard error.
#[macro_export]
macro_rules! complain {
    ($($argument:tt)*) => {{
        let line = format!($($argument)*);
        $crate::console::to_terminal($crate::console::Kind::Complaint, &line);
        $crate::console::record_complaint(line);
    }};
}

/// Whether standard output carries a protocol rather than text for a person.
static OUTPUT_RESERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sends what `say!` prints to standard error from now on. For a server that answers on
/// standard output, where any other line would break the protocol.
pub fn reserve_output() {
    OUTPUT_RESERVED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Prints a line, if there is a terminal to print it on. A closed one is no error: the
/// line is kept here either way. Called by `say!` and `complain!`.
pub fn to_terminal(kind: Kind, line: &str) {
    // The test harness only captures the macros.
    #[cfg(test)]
    match kind {
        Kind::Said => println!("{line}"),
        Kind::Complaint => eprintln!("{line}"),
    }
    #[cfg(not(test))]
    {
        use std::io::Write;
        let _ = if kind == Kind::Said && !OUTPUT_RESERVED.load(std::sync::atomic::Ordering::Relaxed)
        {
            writeln!(std::io::stdout(), "{line}")
        } else {
            writeln!(std::io::stderr(), "{line}")
        };
    }
}

/// Keeps a line that something happened. Called by `say!`.
pub fn record_said(line: String) {
    record(Kind::Said, line);
}

/// Keeps a line that something did not. Called by `complain!`.
pub fn record_complaint(line: String) {
    record(Kind::Complaint, line);
}

fn record(kind: Kind, line: String) {
    // The listener is taken out while it runs, so a pane that says something while
    // showing a line does not find the log already borrowed.
    let listener = LOG.with(|log| {
        let mut log = log.borrow_mut();
        if log.lines.len() >= KEPT {
            log.lines.pop_front();
        }
        log.revision += 1;
        if let Some(listener) = log.listener.take() {
            log.lines.push_back((kind, line.clone()));
            Some((listener, line))
        } else {
            log.lines.push_back((kind, line));
            None
        }
    });
    if let Some((listener, line)) = listener {
        struct Restore(Option<Listener>);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = LOG.try_with(|cell| {
                    if let Ok(mut log) = cell.try_borrow_mut() {
                        if log.listener.is_none() {
                            log.listener = self.0.take();
                        }
                    }
                });
            }
        }
        let guard = Restore(Some(listener));
        guard.0.as_ref().unwrap()(kind, &line);
    }
}

/// Every line kept so far, oldest first.
pub fn lines() -> Vec<(Kind, String)> {
    LOG.with(|log| log.borrow().lines.iter().cloned().collect())
}

/// Changes whenever [`lines`] would, so a pane copies them only then.
pub fn revision() -> u64 {
    LOG.with(|log| log.borrow().revision)
}

/// Takes the complaints out of this thread's log, oldest first. A worker hands them to
/// the thread that has a pane to show them in.
pub(crate) fn take_complaints() -> Vec<String> {
    LOG.with(|log| {
        let mut log = log.borrow_mut();
        let (complaints, rest) = std::mem::take(&mut log.lines)
            .into_iter()
            .partition(|(kind, _)| *kind == Kind::Complaint);
        log.lines = rest;
        log.revision += 1;
        VecDeque::into_iter(complaints)
            .map(|(_, line)| line)
            .collect()
    })
}

/// The most recent messages, newest first, for export error reports.
pub fn recent_text(count: usize) -> String {
    LOG.with(|log| {
        let log = log.borrow();
        let recent = log.lines.iter().rev().take(count);
        let capacity = recent.clone().map(|(_, line)| line.len()).sum::<usize>()
            + recent.len().saturating_sub(1);
        let mut text = String::with_capacity(capacity);
        for (i, (_, line)) in recent.enumerate() {
            if i != 0 {
                text.push('\n');
            }
            text.push_str(line);
        }
        text
    })
}

/// Only the line in the status strip, without copying the entire history.
pub fn last_line() -> Option<(Kind, String)> {
    LOG.with(|log| log.borrow().lines.back().cloned())
}

/// Hands each new line to `listener` as well as keeping it.
pub fn set_listener(listener: impl Fn(Kind, &str) + 'static) {
    LOG.with(|log| log.borrow_mut().listener = Some(Box::new(listener)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_before_there_is_a_panel_is_kept_for_it() {
        record_said("something happened".to_string());
        assert!(lines()
            .iter()
            .any(|(kind, line)| *kind == Kind::Said && line == "something happened"));
    }

    #[test]
    fn only_so_many_lines_are_kept() {
        for line in 0..(KEPT + 50) {
            record_said(format!("line {line}"));
        }
        let kept = lines();
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept[0], (Kind::Said, "line 50".into()));
        assert_eq!(last_line(), kept.last().cloned());
    }

    #[test]
    fn a_listener_hears_new_lines() {
        let heard = std::rc::Rc::new(RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&heard);
        set_listener(move |kind, line| sink.borrow_mut().push((kind, line.to_string())));
        record_complaint("it broke".into());
        assert_eq!(
            heard.borrow().as_slice(),
            &[(Kind::Complaint, "it broke".to_string())]
        );
    }
}

#[test]
fn listener_survives_unwinding() {
    use std::{panic::catch_unwind, rc::Rc};
    let n = Rc::new(std::cell::Cell::new(0));
    let copy = n.clone();
    crate::console::set_listener(move |_, _| {
        let x = copy.get();
        copy.set(x + 1);
        if x == 0 {
            panic!("intentional listener unwind")
        }
    });
    assert!(catch_unwind(|| crate::console::record_said("one".into())).is_err());
    crate::console::record_said("two".into());
    assert_eq!(n.get(), 2);
}

#[test]
fn recent_text_keeps_empty_lines_and_stops_at_the_limit() {
    record_said("older".into());
    record_said("štětec".into());
    record_said(String::new());
    assert_eq!(recent_text(0), "");
    assert_eq!(recent_text(2), "\nštětec");
}
