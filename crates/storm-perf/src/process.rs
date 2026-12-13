//! CPU time and resident memory of another process, read the way each OS offers without
//! unsafe code: `/proc` on Linux, `ps` elsewhere (macOS `ps` prints CPU time to the hundredth
//! of a second).

use std::io;
use std::process::Command;
use std::time::Duration;

/// The user plus system CPU time `pid` has used so far.
pub fn cpu_time(pid: u32) -> io::Result<Duration> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let ticks = proc_stat_ticks(&stat).ok_or_else(|| invalid(&stat))?;
        Ok(Duration::from_secs_f64(ticks as f64 / clock_ticks()?))
    } else {
        let out = ps(pid, "time=")?;
        parse_cpu_time(&out).ok_or_else(|| invalid(&out))
    }
}

/// The resident memory of `pid`, in bytes.
pub fn rss_bytes(pid: u32) -> io::Result<u64> {
    if cfg!(target_os = "linux") {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        status_rss_kib(&status)
            .map(|kib| kib * 1024)
            .ok_or_else(|| invalid(&status))
    } else {
        let out = ps(pid, "rss=")?;
        out.trim()
            .parse::<u64>()
            .map(|kib| kib * 1024)
            .map_err(|_| invalid(&out))
    }
}

fn ps(pid: u32, format: &str) -> io::Result<String> {
    let out = Command::new("ps")
        .args(["-o", format, "-p", &pid.to_string()])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("ps found no process {pid}")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn invalid(text: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unexpected process info: {}", text.trim()),
    )
}

/// Clock ticks per second, the unit of `/proc/<pid>/stat` times.
fn clock_ticks() -> io::Result<f64> {
    let out = Command::new("getconf").arg("CLK_TCK").output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .map_err(|_| io::Error::other("getconf CLK_TCK gave no number"))
}

/// utime plus stime from a `/proc/<pid>/stat` line, in clock ticks. The process name may hold
/// spaces and parentheses, so fields are counted after its last `)`.
pub fn proc_stat_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the name: state is field 3 of the line, utime 14 and stime 15.
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(utime + stime)
}

/// `VmRSS` from `/proc/<pid>/status`, in KiB.
pub fn status_rss_kib(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// A `ps -o time=` value: `[[dd-]hh:]mm:ss[.ff]`.
pub fn parse_cpu_time(text: &str) -> Option<Duration> {
    let text = text.trim();
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<f64>().ok()?, clock),
        None => (0., text),
    };
    let mut seconds = 0.;
    for part in clock.split(':') {
        seconds = seconds * 60. + part.parse::<f64>().ok()?;
    }
    Some(Duration::from_secs_f64(days * 86_400. + seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_times_are_read_after_the_name() {
        let stat = "4242 (open storm (x)) S 1 4242 4242 0 -1 4194560 3000 0 0 0 125 37 0 0 20 0 9 0 100 0 0";
        assert_eq!(proc_stat_ticks(stat), Some(162));
        assert_eq!(proc_stat_ticks("garbage"), None);
    }

    #[test]
    fn status_rss_is_read_in_kib() {
        let status = "Name:\topenstorm\nVmPeak:\t  900 kB\nVmRSS:\t   81234 kB\nThreads:\t9\n";
        assert_eq!(status_rss_kib(status), Some(81_234));
        assert_eq!(status_rss_kib("Name:\tx\n"), None);
    }

    #[test]
    fn ps_cpu_times_parse_in_every_shape() {
        let secs = |text| parse_cpu_time(text).map(|d| d.as_secs_f64());
        assert_eq!(secs("0:00.12"), Some(0.12));
        assert_eq!(secs(" 1:02.50\n"), Some(62.5));
        assert_eq!(secs("01:00:01"), Some(3601.));
        assert_eq!(secs("2-00:00:00"), Some(172_800.));
        assert_eq!(secs("x"), None);
    }

    #[test]
    fn this_process_has_cpu_time_and_memory() {
        let pid = std::process::id();
        let rss = rss_bytes(pid).expect("our own memory is readable");
        assert!(rss > 1024 * 1024, "rss {rss}");
        cpu_time(pid).expect("our own CPU time is readable");
    }
}
