//! Interruptible parent ends of LSP and DAP stdio pipes.

use std::{
    io::{self, PipeReader, Read, Write},
    os::fd::AsFd,
    process::{Child, Command, Stdio},
};

use rustix::{
    event::{PollFd, PollFlags, poll},
    io::{ioctl_fionbio, retry_on_intr},
};

/// Blocking child stdio with a common wakeup for the two parent workers.
pub struct Transport {
    pub child: Child,
    pub stdin: Pipe<io::PipeWriter>,
    pub stdout: Pipe<PipeReader>,
    pub shutdown: io::PipeWriter,
}

pub fn spawn(command: &mut Command) -> io::Result<Transport> {
    let (input, stdin) = io::pipe()?;
    let (stdout, output) = io::pipe()?;
    let (stop, shutdown) = io::pipe()?;
    let stdin = Pipe::new(stdin, stop.try_clone()?)?;
    let stdout = Pipe::new(stdout, stop)?;
    let child = command.stdin(input).stdout(output).spawn();
    // A caller can retain Command past the child's exit, keeping both peers alive.
    command.stdin(Stdio::null()).stdout(Stdio::null());
    Ok(Transport {
        child: child?,
        stdin,
        stdout,
        shutdown,
    })
}

/// Wake both workers before either join, even with inherited copies of all pipes.
pub fn interrupt(shutdown: &mut io::PipeWriter) {
    let _ = shutdown.write_all(&[1]);
}

pub struct Pipe<T> {
    data: T,
    stop: PipeReader,
}

#[cfg(test)]
impl<T: AsFd> AsFd for Pipe<T> {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.data.as_fd()
    }
}

impl<T: AsFd> Pipe<T> {
    fn new(data: T, stop: PipeReader) -> io::Result<Self> {
        ioctl_fionbio(&data, true)?;
        Ok(Self { data, stop })
    }

    fn transfer<R>(
        &mut self,
        events: PollFlags,
        mut operation: impl FnMut(&mut T) -> io::Result<R>,
    ) -> io::Result<R> {
        loop {
            let mut fds = [
                PollFd::new(&self.stop, PollFlags::IN),
                PollFd::new(&self.data, events),
            ];
            retry_on_intr(|| poll(&mut fds, None))?;
            // Leave the byte readable for the other worker and any later flush.
            if !fds[0].revents().is_empty() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            // Readiness does not guarantee room for a whole frame.
            match operation(&mut self.data) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                result => return result,
            }
        }
    }
}

impl<T: AsFd + Read> Read for Pipe<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(PollFlags::IN, |data| data.read(buf))
    }
}

impl Write for Pipe<io::PipeWriter> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(PollFlags::OUT, |data| data.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.data.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread, time::Duration};

    use rustix::fs::{OFlags, fcntl_getfl};

    use super::*;

    #[test]
    fn stop_interrupts_empty_read_and_full_write_with_all_peers_open() {
        let (stop, mut signal) = io::pipe().unwrap();
        let (input, _held_writer) = io::pipe().unwrap();
        let (_held_reader, output) = io::pipe().unwrap();
        let mut reader = Pipe::new(input, stop.try_clone().unwrap()).unwrap();
        let mut writer = Pipe::new(output, stop).unwrap();
        let flags = fcntl_getfl(&writer.data).unwrap();
        assert!(flags.contains(OFlags::NONBLOCK));
        loop {
            match writer.data.write(&[0; 4096]) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                result => assert!(result.unwrap() > 0),
            }
        }
        let (done, results) = mpsc::channel();
        let read = done.clone();
        let a = thread::spawn(move || read.send(reader.read_exact(&mut [0])).unwrap());
        let b = thread::spawn(move || done.send(writer.write_all(&[0; 4096])).unwrap());
        signal.write_all(&[1]).unwrap();
        for _ in 0..2 {
            let result = results.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        }
        a.join().unwrap();
        b.join().unwrap();
    }
}
