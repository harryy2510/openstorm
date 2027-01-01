use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

const TRACE: &str = "OPENSTORM_STARTUP_RECORD";
const TICKET: &str = "OPENSTORM_STARTUP_TICKET";

struct Record {
    path: PathBuf,
    file: File,
    bytes: Vec<u8>,
}

fn absent(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

fn identity(meta: &fs::Metadata) -> io::Result<(u64, u64)> {
    check(meta.is_file() && meta.nlink() == 1 && (1..=256).contains(&meta.len()))?;
    Ok((meta.dev(), meta.ino()))
}

impl Record {
    fn open(path: &Path) -> io::Result<Self> {
        let expected = identity(&path.symlink_metadata()?)?;
        // O_NOFOLLOW | O_NONBLOCK also cover replacement between stat and open.
        #[cfg(target_os = "macos")]
        let flags = 0x100 | 4;
        #[cfg(target_os = "linux")]
        let flags = 0x20000 | 2048;
        let file = File::options().read(true).custom_flags(flags).open(path)?;
        check(identity(&file.metadata()?)? == expected)?;
        let mut bytes = vec![];
        (&file).take(257).read_to_end(&mut bytes)?;
        check(bytes.len() <= 256 && bytes.ends_with(b"\n")
            && !bytes[..bytes.len()-1].contains(&b'\n') && bytes.is_ascii())?;
        Ok(Self { path: path.into(), file, bytes })
    }
}

// Hold the original descriptors across the other sessions so inode reuse
// cannot disguise a later replacement, even with identical contents.
fn verify_dir(j: &Journal) -> io::Result<()> {
    let dir = j.work.join("traces");
    check(dir.canonicalize()? == dir)?;
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let saved = j.traces.iter().find(|r| r.path == path)
            .ok_or_else(|| io::Error::other("unexpected startup record"))?;
        let current = Record::open(&path)?;
        check(identity(&current.file.metadata()?)? == identity(&saved.file.metadata()?)?
            && current.bytes == saved.bytes)?;
        count += 1;
    }
    check(count == j.traces.len())
}

fn ns(value: Duration) -> io::Result<u64> {
    value.as_nanos().try_into().map_err(io::Error::other)
}

fn collect(run: &Run, path: &Path, ticket: u64) -> io::Result<(Value, Record)> {
    let stamps = run.startup.as_ref().ok_or_else(|| io::Error::other("missing stamps"))?;
    let [Some((r1, a1)), Some((r2, a2))] = stamps.marks else {
        return Err(io::Error::other("missing startup marker"));
    };
    #[cfg(test)]
    super::startup_reader_preflight::release(path, a2)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let part = path.with_extension("json.part");
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "startup record"));
        }
        if !absent(path)? && absent(&part)? { break; }
        std::thread::sleep(Duration::from_millis(1));
    }
    let record = Record::open(path)?;
    let app: [u64; 11] = serde_json::from_slice(&record.bytes).map_err(io::Error::other)?;
    check(app[..4] == [1, ticket, u64::from(run.pid()), 0] && app[3..].is_sorted())?;
    let mut phases = json!({});
    for (name, at) in storm_perf::session::PHASES.into_iter().zip(stamps.phases) {
        phases[name] = json!(ns(at.ok_or_else(|| io::Error::other("missing phase"))?)?);
    }
    Ok((json!({"version":1, "ticket":ticket, "app":app, "phases_ns":phases,
        "reader_ns":[ns(r1)?, ns(r2)?], "receipt_ns":[ns(a1)?, ns(a2)?]}), record))
}
