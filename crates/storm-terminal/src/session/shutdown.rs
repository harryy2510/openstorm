use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
use polling::{Event, PollMode, Poller};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};

/// Alacritty sends SIGHUP and blocks on the shell before releasing the master.
/// A shell that ignores SIGHUP can keep that reader and the terminal alive.
pub(super) struct SessionPty(Pty);

impl SessionPty {
    pub(super) fn new(pty: Pty) -> Self {
        Self(pty)
    }
}

impl Drop for SessionPty {
    fn drop(&mut self) {
        let pid = Pid::from_child(self.0.child());
        let probe = || {
            // Leave the child waitable for Pty::drop. Only signal while the
            // PID belongs to our child, even if the event loop already reaped it.
            rustix::io::retry_on_intr(|| {
                waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                )
            })
        };
        if !matches!(probe(), Ok(None)) || kill_process(pid, Signal::HUP).is_err() {
            return;
        }

        // This runs during PTY owner teardown, with the I/O loop already stopped.
        let deadline = Instant::now() + Duration::from_millis(150);
        loop {
            match probe() {
                Ok(None) if Instant::now() >= deadline => {
                    let _ = kill_process(pid, Signal::KILL);
                    return;
                }
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                _ => return,
            }
        }
    }
}

impl EventedReadWrite for SessionPty {
    type Reader = <Pty as EventedReadWrite>::Reader;
    type Writer = <Pty as EventedReadWrite>::Writer;

    #[allow(unsafe_code)]
    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        // SAFETY: The caller ensures the wrapped PTY outlives its registration.
        unsafe { self.0.register(poll, interest, mode) }
    }

    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        self.0.reregister(poll, interest, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.0.deregister(poll)
    }

    fn reader(&mut self) -> &mut Self::Reader {
        self.0.reader()
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.0.writer()
    }
}

impl EventedPty for SessionPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.0.next_child_event()
    }
}

impl OnResize for SessionPty {
    fn on_resize(&mut self, size: WindowSize) {
        self.0.on_resize(size);
    }
}
