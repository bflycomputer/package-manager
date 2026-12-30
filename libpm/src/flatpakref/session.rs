//! The caller's side of the conversation on standard input.
//!
//! Every line is tagged with the question that was open when its first byte was read, and only
//! a line tagged with the current question answers it. A question is opened under the same lock
//! that guards reading, after taking in everything already waiting, so that nothing sent before
//! the question can answer it.
use std::{
    os::fd::{AsFd, AsRawFd},
    sync::{mpsc, Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use libflatpak::gio::{self, prelude::CancellableExt};
use nix::{
    errno::Errno,
    poll::{poll, PollFd, PollFlags, PollTimeout},
};
use serde_json::Value;

use super::{emit, Failure};

#[derive(serde::Deserialize)]
struct Message {
    command: String,
    sha256: Option<String>,
}

/// All the input one run takes. The protocol needs a few hundred bytes.
const INPUT_LIMIT: usize = 64 * 1024;

/// A line and the question it was tagged with. `None` is a line that is not a command.
type Line = (u64, Option<Message>);

struct Input {
    /// Dropped at the end of input.
    send: Option<mpsc::Sender<Line>>,
    cancel: gio::Cancellable,
    sha256: String,
    /// The open question; 0 before the first.
    question: u64,
    /// Whether the open question is the final confirmation.
    confirming: bool,
    /// Set as the confirmation is read, so that closing right after it cannot cancel.
    installing: bool,
    partial: Vec<u8>,
    partial_question: u64,
    received: usize,
    /// The limit was passed before the final confirmation.
    flooded: bool,
}

fn readable(timeout: PollTimeout) -> bool {
    let stdin = std::io::stdin();
    let mut fds = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
    match poll(&mut fds, timeout) {
        Ok(ready) => ready > 0,
        Err(Errno::EINTR) => false,
        // Reading then reports what is wrong.
        Err(_) => true,
    }
}

impl Input {
    /// Takes in one chunk if one is waiting, without blocking. False when there is none.
    fn pull(&mut self) -> bool {
        if self.send.is_none() || !readable(PollTimeout::ZERO) {
            return false;
        }
        let mut chunk = [0; 4096];
        match nix::unistd::read(std::io::stdin().as_raw_fd(), &mut chunk) {
            Ok(0) => self.close(),
            Ok(length) => {
                let taken = length.min(INPUT_LIMIT - self.received);
                self.received += taken;
                for &byte in &chunk[..taken] {
                    if self.partial.is_empty() {
                        self.partial_question = self.question;
                    }
                    if byte == b'\n' {
                        self.line();
                    } else {
                        self.partial.push(byte);
                    }
                }
                if taken < length {
                    // Stop reading. A confirmed install carries on; anything else ends here.
                    if !self.installing {
                        self.flooded = true;
                        self.cancel.cancel();
                    }
                    self.send = None;
                    return false;
                }
            }
            Err(Errno::EINTR | Errno::EAGAIN) => return false,
            Err(_) => self.close(),
        }
        true
    }

    fn line(&mut self) {
        let message = serde_json::from_slice::<Message>(&std::mem::take(&mut self.partial)).ok();
        if let Some(m) = &message {
            if m.command == "cancel" {
                self.cancel.cancel();
            }
            if self.confirming
                && self.partial_question == self.question
                && m.command == "confirm"
                && m.sha256.as_deref() == Some(&self.sha256)
            {
                self.installing = true;
            }
        }
        if let Some(send) = &self.send {
            let _ = send.send((self.partial_question, message));
        }
    }

    /// Closing the input aborts only before the final confirmation.
    fn close(&mut self) {
        if !self.partial.is_empty() {
            self.line();
        }
        if !self.installing {
            self.cancel.cancel();
        }
        self.send = None;
    }
}

fn locked(input: &Mutex<Input>) -> MutexGuard<'_, Input> {
    input.lock().unwrap_or_else(|e| e.into_inner())
}

/// Read on its own thread so that cancel works mid-download.
pub(super) struct Session {
    input: Arc<Mutex<Input>>,
    messages: mpsc::Receiver<Line>,
    pub cancel: gio::Cancellable,
    pub timeout: Duration,
    pub sha256: String,
}

impl Session {
    pub fn start(sha256: String, timeout: Duration) -> Self {
        let (send, messages) = mpsc::channel();
        let cancel = gio::Cancellable::new();
        let input = Arc::new(Mutex::new(Input {
            send: Some(send),
            cancel: cancel.clone(),
            sha256: sha256.clone(),
            question: 0,
            confirming: false,
            installing: false,
            partial: Vec::new(),
            partial_question: 0,
            received: 0,
            flooded: false,
        }));
        let reader = input.clone();
        std::thread::spawn(move || loop {
            readable(PollTimeout::NONE);
            let mut input = locked(&reader);
            input.pull();
            let ended = input.send.is_none();
            drop(input);
            if ended {
                break;
            }
            delay_input();
        });
        Self {
            input,
            messages,
            cancel,
            timeout,
            sha256,
        }
    }

    /// Why the run failed, if it was the amount of input.
    pub fn overflow(&self) -> Option<Failure> {
        locked(&self.input)
            .flooded
            .then(|| Failure::new("usage", "too much input; nothing was installed"))
    }

    /// Emits `question` and waits for `yes` or `no`, each bound to the reviewed file.
    /// Anything sent before the question is discarded. True means `yes`.
    pub fn ask(&self, question: Value, yes: &str, no: Option<&str>) -> Result<bool, Failure> {
        let cancelled = || {
            self.overflow()
                .unwrap_or_else(|| Failure::new("cancelled", "cancelled before installing"))
        };
        let current = {
            let mut input = locked(&self.input);
            while input.pull() {}
            if self.cancel.is_cancelled() {
                // `overflow` takes this lock again.
                drop(input);
                return Err(cancelled());
            }
            input.question += 1;
            input.confirming = yes == "confirm";
            emit(question);
            input.question
        };
        let deadline = Instant::now().checked_add(self.timeout);
        let message = loop {
            let left = deadline.map_or(self.timeout, |d| {
                d.saturating_duration_since(Instant::now())
            });
            match self.messages.recv_timeout(left) {
                Ok((_, Some(m))) if m.command == "cancel" => return Err(cancelled()),
                Ok((asked, message)) if asked == current => break message,
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(Failure::new(
                        "timeout",
                        "no answer in time; nothing was installed",
                    ))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(cancelled()),
            }
        };
        let Some(message) = message else {
            return Err(Failure::new("usage", "a command is not valid JSON"));
        };
        if Some(message.command.as_str()) == no {
            return Ok(false);
        }
        if message.command != yes {
            return Err(Failure::new(
                "usage",
                format!("expected {yes}, got {}", message.command),
            ));
        }
        if message.sha256.as_deref() != Some(self.sha256.as_str()) {
            return Err(Failure::new(
                "file_changed",
                "the confirmation is for a different file",
            ));
        }
        Ok(true)
    }
}

/// Stops the input thread between reads, so that tests can leave a command unread in the pipe.
#[cfg(feature = "flatpakref-test-seam")]
fn delay_input() {
    if let Some(ms) = std::env::var("POND_PM_TEST_INPUT_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

#[cfg(not(feature = "flatpakref-test-seam"))]
fn delay_input() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Driven by tests/flatpakref through this process's standard input and output.
    #[test]
    #[ignore]
    fn asks_two_questions_on_standard_input() {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
        crate::flatpakref::reserve_stdout().unwrap();
        let session = Session::start("digest".into(), Duration::from_secs(5));
        for (name, yes, no) in [
            ("first", "allow", Some("deny")),
            ("second", "confirm", None),
        ] {
            let answer = session.ask(serde_json::json!({ "event": name }), yes, no);
            emit(serde_json::json!({
                "event": "answer",
                "yes": answer.as_ref().ok(),
                "code": answer.as_ref().err().map(|f| f.code),
            }));
            if answer.is_err() {
                break;
            }
        }
    }
}
