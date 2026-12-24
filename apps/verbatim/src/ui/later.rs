//! Work that can take longer than a frame: a file on a network drive that doesn't answer, or
//! another program. It runs on a thread of its own, and the window goes on meanwhile.
//!
//! The rule for everything in this folder, and for the pages of an extension: what is asked of a disk that could be a slow one, of
//! another program or of the network goes through here. The test below knows the exceptions.
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

/// The thread ended without a result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("It stopped unexpectedly")
    }
}

impl std::error::Error for Stopped {}

pub struct Later<T> {
    result: Receiver<T>,
    /// Came while the window still waited for it.
    at_once: Option<Result<T, Stopped>>,
}

impl<T: Send + 'static> Later<T> {
    /// For what someone just asked for. A disk in this PC answers before anyone sees that it
    /// was not there at once, so nothing flickers.
    pub fn start(work: impl FnOnce() -> T + Send + 'static) -> Self {
        Self::run(Duration::from_millis(25), work)
    }

    /// For what the app looks at by itself now and then: never holds up a frame.
    pub fn look(work: impl FnOnce() -> T + Send + 'static) -> Self {
        Self::run(Duration::ZERO, work)
    }

    /// Never waits for it, also in a test.
    #[cfg(test)]
    pub fn look_apart(work: impl FnOnce() -> T + Send + 'static) -> Self {
        let before = PATIENCE.replace(Some(Duration::ZERO));
        let later = Self::look(work);
        PATIENCE.set(before);
        later
    }

    /// Waits this long before it goes on without the result.
    pub fn patient(patience: Duration, work: impl FnOnce() -> T + Send + 'static) -> Self {
        Self::run(patience, work)
    }

    fn run(patience: Duration, work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (send, result) = channel();
        // Without a thread `send` is gone, and with it the hope for a result.
        let _ = std::thread::Builder::new().name("later".into()).spawn(move || {
            let _ = send.send(work());
        });
        let at_once = match result.recv_timeout(patience_here(patience)) {
            Ok(done) => Some(Ok(done)),
            Err(RecvTimeoutError::Disconnected) => Some(Err(Stopped)),
            Err(RecvTimeoutError::Timeout) => None,
        };
        Self { result, at_once }
    }

    /// The result, once it is there. Ask again in a later frame until then.
    pub fn poll(&mut self) -> Option<Result<T, Stopped>> {
        self.at_once.take().or_else(|| match self.result.try_recv() {
            Ok(done) => Some(Ok(done)),
            Err(TryRecvError::Disconnected) => Some(Err(Stopped)),
            Err(TryRecvError::Empty) => None,
        })
    }
}

/// How soon to look again for a result.
pub const SOON: Duration = Duration::from_millis(50);

/// Takes a result that is there. Otherwise the window looks again soon, also when nobody moves
/// the mouse.
pub fn arrived<T: Send + 'static>(waiting: &mut Option<Later<T>>, ctx: &egui::Context) -> Option<Result<T, Stopped>> {
    let done = waiting.as_mut()?.poll();
    if done.is_some() {
        *waiting = None;
    } else {
        ctx.request_repaint_after(SOON);
    }
    done
}

thread_local! {
    static PATIENCE: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// Tests see what a fast disk gives in the same frame, however busy the PC is that runs them.
/// Those about slow ones say how long the window waits.
pub fn patience_here(in_the_app: Duration) -> Duration {
    if crate::this_pc::is_the_app() {
        in_the_app
    } else {
        PATIENCE.get().unwrap_or(Duration::from_secs(30))
    }
}

/// For tests: from now on the window of this thread waits this long, or as usual in tests.
#[doc(hidden)]
pub fn wait_only(patience: Option<Duration>) {
    PATIENCE.set(patience);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_comes_once_and_a_thread_that_dies_is_noticed() {
        let mut quick = Later::start(|| 7);
        assert_eq!(quick.poll(), Some(Ok(7)));
        // Never a second time. The thread may take a moment to end.
        assert_ne!(quick.poll(), Some(Ok(7)));
        let mut dies = Later::<i32>::start(|| panic!("on purpose"));
        assert_eq!(dies.poll(), Some(Err(Stopped)));

        wait_only(Some(Duration::ZERO));
        let (go, wait) = channel();
        let mut slow = Later::start(move || wait.recv().unwrap());
        assert_eq!(slow.poll(), None);
        go.send(3).unwrap();
        while slow.at_once.is_none() {
            slow.at_once = slow.poll();
        }
        assert_eq!(slow.poll(), Some(Ok(3)));
    }
}
