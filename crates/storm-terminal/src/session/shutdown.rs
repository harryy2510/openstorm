use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty};
use polling::{Event, PollMode, Poller};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process, waitid};
use signal_hook::{SigId, consts, low_level};

// Alacritty 0.26 tty/unix.rs reserves 0 for I/O and 1 for child events.
// Its loop drains messages before dispatching any of these events.
const CHILD: usize = 1;
const SHUTDOWN: usize = 2;

pub(super) struct Close(UnixStream);

impl Drop for Close {
    fn drop(&mut self) {
        // A concurrent fork can still hold a copy of this endpoint. Publish
        // EOF immediately, independently of when that child execs or exits.
        let _ = self.0.shutdown(std::net::Shutdown::Write);
    }
}

struct ChildSignals {
    read: UnixStream,
    id: SigId,
}

impl Drop for ChildSignals {
    fn drop(&mut self) {
        low_level::unregister(self.id);
    }
}

pub(super) struct SessionPty {
    pty: Pty,
    signals: ChildSignals,
    shutdown: UnixStream,
    registered: Option<Arc<Poller>>,
}

impl SessionPty {
    pub(super) fn open(options: &Options, size: WindowSize) -> io::Result<(Self, Close)> {
        let (shutdown, close) = UnixStream::pair()?;
        let (read, write) = UnixStream::pair()?;
        read.set_nonblocking(true)?;
        // Subscribe before spawning, including for a shell that exits immediately.
        let id = low_level::pipe::register(consts::SIGCHLD, write)?;
        let signals = ChildSignals { read, id };
        let pty = tty::new(options, size, 0)?;
        Ok((
            Self {
                pty,
                signals,
                shutdown,
                registered: None,
            },
            Close(close),
        ))
    }

    fn pid(&self) -> Pid {
        Pid::from_child(self.pty.child())
    }

    fn probe(&self) -> rustix::io::Result<Option<WaitIdStatus>> {
        rustix::io::retry_on_intr(|| {
            waitid(
                WaitId::Pid(self.pid()),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            )
        })
    }
}

impl Drop for SessionPty {
    fn drop(&mut self) {
        // A panic during I/O can bypass the loop's normal deregistration.
        if let Some(poll) = self.registered.take() {
            let _ = self.deregister(&poll);
        }
        let pid = self.pid();
        if !matches!(self.probe(), Ok(None)) {
            return;
        }

        // Alacritty waits before closing the master. On Darwin a session
        // leader can itself be waiting in ttywait for us to empty the queue,
        // even after SIGKILL. Keep servicing it until exit is observable.
        let _ = kill_process(pid, Signal::HUP);
        let deadline = Instant::now() + Duration::from_millis(150);
        let mut killed = false;
        let timeout = Timespec::try_from(Duration::from_millis(5)).unwrap();
        while matches!(self.probe(), Ok(None)) {
            if !killed && Instant::now() >= deadline {
                killed = kill_process(pid, Signal::KILL).is_ok();
            }

            // A stopped output queue (Ctrl-S) cannot be read on Darwin.
            #[cfg(target_os = "macos")]
            {
                use rustix::termios::{QueueSelector, tcflush};
                let _ = tcflush(self.pty.file(), QueueSelector::OFlush);
            }
            // One nonblocking read per probe so a noisy writer cannot
            // postpone escalation. Output is discarded only on teardown.
            if matches!(self.pty.file().read(&mut [0; 8192]), Ok(n) if n > 0) {
                continue;
            }

            // Wake on SIGCHLD or check again for late output from the shell.
            let mut signals = [PollFd::new(&self.signals.read, PollFlags::IN)];
            if matches!(poll(&mut signals, Some(&timeout)), Ok(1)) {
                let _ = self.signals.read.read(&mut [0; 128]);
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
        self.registered = Some(poll.clone());
        let child = Event::readable(CHILD);
        let shutdown = Event::readable(SHUTDOWN);
        // SAFETY: Self owns all sources. Remove partial registrations on
        // error, all three on loop exit, and any still active on unwind.
        let result = unsafe {
            poll.add_with_mode(self.pty.file(), interest, mode)
                .and_then(|()| poll.add_with_mode(&self.signals.read, child, mode))
                .and_then(|()| poll.add_with_mode(&self.shutdown, shutdown, mode))
        };
        if result.is_err() {
            let _ = self.deregister(poll);
        }
        result
    }

    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        interest: Event,
        mode: PollMode,
    ) -> io::Result<()> {
        poll.modify_with_mode(self.pty.file(), interest, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.registered = None;
        poll.delete(self.pty.file())
            .and(poll.delete(&self.signals.read))
            .and(poll.delete(&self.shutdown))
    }

    fn reader(&mut self) -> &mut Self::Reader {
        self.pty.reader()
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.pty.writer()
    }
}

impl EventedPty for SessionPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        // Alacritty calls try_wait here but unconditionally signals the PID in
        // Pty::drop. Keep it reserved until that final HUP and wait instead.
        let _ = self.signals.read.read(&mut [0; 128]).ok()?;
        let status = self.probe().ok()??;
        let raw = match status.exit_status() {
            Some(code) => code << 8,
            None => status.terminating_signal()? | if status.dumped() { 0x80 } else { 0 },
        };
        Some(ChildEvent::Exited(Some(ExitStatus::from_raw(raw))))
    }
}

impl OnResize for SessionPty {
    fn on_resize(&mut self, size: WindowSize) {
        self.pty.on_resize(size);
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use alacritty_terminal::tty::Shell;
    use polling::Events;

    use super::*;
    use crate::session::tests::{INITIAL, await_condition};

    fn open(script: &str) -> (SessionPty, Close) {
        let shell = Shell::new("/bin/sh".into(), vec!["-c".into(), script.into()]);
        let options = Options {
            shell: Some(shell),
            ..Options::default()
        };
        SessionPty::open(&options, INITIAL.into()).unwrap()
    }

    #[allow(unsafe_code)]
    fn register(pty: &mut SessionPty, poll: &Arc<Poller>) {
        // SAFETY: Each test deregisters before dropping the PTY. Its Drop
        // also deregisters on unwind.
        unsafe { pty.register(poll, Event::readable(0), PollMode::Level) }.unwrap();
    }

    fn await_key(poll: &Poller, key: usize, expected: &str) {
        let mut events = Events::new();
        await_condition(expected, || {
            events.clear();
            poll.wait(&mut events, Some(Duration::ZERO)).unwrap();
            events.iter().any(|event| event.key == key)
        });
    }

    fn assert_reaped(pid: Pid) {
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
        let error = waitid(WaitId::Pid(pid), flags).err();
        assert_eq!(error, Some(rustix::io::Errno::CHILD));
    }

    #[test]
    fn close_wakes_a_silent_reader_before_or_after_registration_without_notify() {
        for close_first in [true, false] {
            let (mut pty, close) = open("read ignored");
            let pid = pty.pid();
            let poll = Arc::new(Poller::new().unwrap());
            let _inherited_writer = close.0.try_clone().unwrap();
            if close_first {
                drop(close);
                register(&mut pty, &poll);
            } else {
                register(&mut pty, &poll);
                drop(close);
            }
            // Model a failed notify after enqueue. Unrelated SIGCHLD or PTY
            // readiness must not be enough to satisfy this assertion.
            await_key(&poll, SHUTDOWN, "shutdown descriptor");
            pty.deregister(&poll).unwrap();
            drop(pty);
            assert_reaped(pid);
        }
    }

    #[test]
    fn closing_with_unread_output_drains_and_reaps_the_shell() {
        for trap in ["", "printf final"] {
            let script = format!("trap '{trap}' HUP; printf pending; read first; read second");
            let (mut pty, _close) = open(&script);
            let pid = pty.pid();
            let poll = Arc::new(Poller::new().unwrap());
            register(&mut pty, &poll);
            // Leave all output queued, as when Shutdown wins over PTY input.
            await_key(&poll, 0, "unread shell output");
            pty.deregister(&poll).unwrap();
            let mut master = pty.pty.file().try_clone().unwrap();
            let worker = std::thread::spawn(move || drop(pty));
            await_condition("shutdown with queued output", || worker.is_finished());
            worker.join().unwrap();
            assert_reaped(pid);
            // A closed PTY can return EOF or EIO. Neither may hide unread data.
            assert!(!matches!(master.read(&mut [0; 1]), Ok(1)));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn closing_with_stopped_output_flushes_and_reaps_the_shell() {
        use std::io::Write;

        use rustix::termios::{InputModes, SpecialCodeIndex, tcgetattr};

        // Setting attributes on the Darwin master can discard pending output.
        // Configure the slave before printing and keep it open until teardown.
        let script = "trap '' HUP; stty ixon stop '^S' && printf pending; read x";
        let (mut pty, _close) = open(script);
        let pid = pty.pid();
        let poll = Arc::new(Poller::new().unwrap());
        register(&mut pty, &poll);
        await_key(&poll, 0, "shell marker");
        let mut first = [0];
        pty.pty.file().read_exact(&mut first).unwrap();
        assert_eq!(first, *b"p");
        await_key(&poll, 0, "remaining queued output");
        pty.deregister(&poll).unwrap();

        let mut master = pty.pty.file();
        let attrs = tcgetattr(master).unwrap();
        assert!(attrs.input_modes.contains(InputModes::IXON));
        let stop = attrs.special_codes[SpecialCodeIndex::VSTOP];
        assert_eq!(stop, 0x13);
        master.write_all(&[stop]).unwrap();
        let error = master.read(&mut [0; 1]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

        // Never send VSTART. A read-only drain cannot empty this queue.
        let worker = std::thread::spawn(move || drop(pty));
        await_condition("shutdown with stopped output", || worker.is_finished());
        worker.join().unwrap();
        assert_reaped(pid);
    }

    #[test]
    fn early_child_exit_keeps_the_pid_reserved_until_pty_drop() {
        let (mut pty, _close) = open("exit 37");
        let pid = pty.pid();
        await_condition("early exit", || pty.probe().unwrap().is_some());
        let poll = Arc::new(Poller::new().unwrap());
        register(&mut pty, &poll);
        await_key(&poll, CHILD, "child readiness");
        let Some(ChildEvent::Exited(Some(status))) = pty.next_child_event() else {
            panic!("missing shell exit");
        };
        assert_eq!(status.code(), Some(37));
        assert_eq!(pty.probe().unwrap().unwrap().exit_status(), Some(37));
        pty.deregister(&poll).unwrap();
        drop(pty);
        assert_reaped(pid);
    }

    #[test]
    fn another_child_exiting_does_not_end_the_shell() {
        let (mut pty, _close) = open("read ignored");
        let poll = Arc::new(Poller::new().unwrap());
        register(&mut pty, &poll);
        let status = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .status()
            .unwrap();
        assert!(status.success());
        await_key(&poll, CHILD, "another child to wake the reader");
        assert_eq!(pty.next_child_event(), None);
        assert!(pty.probe().unwrap().is_none());
        pty.deregister(&poll).unwrap();
    }
}
